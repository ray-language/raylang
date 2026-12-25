//! Emisión de llamadas + inferencia de tipos para codegen (movimiento puro; usar
//! `git log --follow`).
//!
//! `emit_call` (el más grande: resuelve builtins/UFCS/traits/genéricos a la llamada Rust
//! correcta) + `type_of` (qué tipo tiene una expresión, para decidir clonado/conversión) +
//! los builtins de E/S por dominio (`emit_fs`/`emit_time`/`emit_random`/`emit_net`/
//! `emit_math`) + la repr SEND (H21-N5: `spawn_captures`, `emit_to_send`/`from_send_expr`,
//! `emit_send_convs`) que convierte valores al cruzar un hilo (spawn/canal/Task).

use super::*;

/// rayfocus #373: lo que responden los primitivos de procesos cuando el subsistema está excluido.
const PROCESS_EXCLUDED: &str = "process: not available in this build (the process subsystem is excluded; it always is on iOS and Android)";

impl Transpiler {
    /// ¿`e` es una función que NO puede tocar ningún arreglo? O una global con nombre y parámetros
    /// escalares, o una función anónima de ARITMÉTICA ESCALAR pura: parámetros escalares y un cuerpo
    /// de una sola expresión hecha de literales, variables escalares, operadores, casts e `if`
    /// con valor: sin llamadas, sin asignaciones, sin índices ni campos. Un closure así NO puede
    /// tocar ningún arreglo, así que `map`/`filter`/`fold` pueden recorrer el receptor con su
    /// iterador prestado (lo que LLVM vectoriza); cualquier otro va por índice sobre el arreglo
    /// vivo, que es lo que hace el prelude. Conservador a propósito: ante la duda, `false`.
    pub(super) fn is_scalar_pure_fn(&self, e: &Expr) -> bool {
        fn scalar(t: &Type) -> bool {
            matches!(t, Type::Int | Type::Float | Type::Bool | Type::Char | Type::UInt(_))
        }
        fn block_ok(t: &Transpiler, f: &crate::ast::FnExpr, b: &crate::ast::Block) -> bool {
            b.statements.is_empty() && b.tail.as_ref().is_some_and(|e| ok(t, f, e))
        }
        fn ok(t: &Transpiler, f: &crate::ast::FnExpr, e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Char(_) => true,
                ExprKind::Ident(n) => f.params.iter().any(|p| p.name == *n) || t.lookup(n).is_some_and(scalar),
                ExprKind::Unary { expr, .. } => ok(t, f, expr),
                ExprKind::Binary { left, right, .. } => ok(t, f, left) && ok(t, f, right),
                ExprKind::Cast { expr, ty } => scalar(ty) && ok(t, f, expr),
                ExprKind::If { cond, then_branch, else_branch: Some(eb) } => ok(t, f, cond) && block_ok(t, f, then_branch) && ok(t, f, eb),
                ExprKind::Block(b) => block_ok(t, f, b),
                _ => false,
            }
        }
        // Una función GLOBAL con nombre y parámetros escalares tampoco puede alcanzar el arreglo:
        // no recibe ninguna referencia y raylang no tiene estado global mutable.
        if let ExprKind::Ident(n) = &e.kind {
            return self.lookup(n).is_none()
                && self.funcs.get(n).is_some_and(|sig| sig.tparams.is_empty() && sig.params.iter().all(|p| scalar(&normalize_type(p))));
        }
        let ExprKind::Func(f) = &e.kind else { return false };
        f.params.iter().all(|p| scalar(&p.ty)) && block_ok(self, f, &f.body)
    }

    /// Nombres de las variables en ámbito cuyo tipo es `Channel`/`Task` (los valores compartibles entre
    /// hilos). Se clonan antes de un `spawn` para que el closure `move` no consuma el original. Dedup:
    /// el nombre más interno (shadowing) gana, y no se repite.
    /// Capturas de HEAP de un closure de `spawn` (H21-N5b): variables libres del cuerpo que son
    /// locales del ámbito envolvente y cuyo tipo debe cruzar por deep copy. Excluye canales/Tasks
    /// (se clonan: son el conducto compartido) y los escalares Copy (el move los copia). Una captura
    /// de tipo FUNCIÓN no puede cruzar (aún, N5c) → error claro en vez del E0277 de rustc.
    #[allow(clippy::type_complexity)]
    pub(super) fn spawn_captures(&mut self, body: &Block) -> Result<(Vec<(String, Type, bool)>, Vec<String>, Vec<(String, FnLet)>), String> {
        let mut ids = std::collections::HashSet::new();
        idents_of_block(body, &mut ids);
        let mut names: Vec<String> = ids.iter().cloned().collect();
        names.sort(); // orden determinista de emisión
        let mut out = Vec::new();
        let mut clones: Vec<String> = Vec::new();
        // ray-sublime #584: las clausuras locales que el cuerpo usa y que se reconstruyen dentro
        // de la fibra. Lo que ELLAS capturan pasa a ser captura del `spawn`: `names` crece.
        let mut rebuilds: Vec<(String, FnLet)> = Vec::new();
        let mut next = 0;
        while next < names.len() {
            let name = names[next].clone();
            next += 1;
            let Some(ty) = self.lookup(&name) else { continue }; // global/función/builtin → no es local
            let ty = ty.clone();
            match normalize_type(&ty) {
                Type::Channel(_) | Type::Task(_) => {}
                // Un escalar `let` es Copy y el `move` lo copia. Un `var` escalar que algún closure
                // captura es una CELDA (`Rc<RefCell<…>>`), que no es `Send` (raymodelgate #593: E0277
                // de rustc): cruza como las demás capturas — su valor de ahora, y dentro una celda
                // nueva, así que la tarea ve la copia del momento del `spawn`, como en la VM.
                Type::Int | Type::Float | Type::Bool | Type::Char | Type::UInt(_) | Type::Unit => {
                    if self.is_cell(&name) {
                        out.push((name, ty, true));
                    }
                }
                // H21-N5c: un param fn MARCADO es un genérico `__F: ... + Send + Sync + Clone` → se
                // pre-clona como los canales (el bound ya garantiza que cruza). Uno NO marcado no
                // debería llegar aquí (el marcado por punto fijo lo habría marcado) — defensivo.
                Type::Fn(..) if self.send_fn_params.contains(&name) => clones.push(name),
                // ray-sublime #584: una clausura local `let f = fn(…) { … };` no se mueve: se
                // vuelve a construir dentro de la fibra, y cruza lo que captura.
                Type::Fn(..) if self.rebuildable_fn(&name).is_some() => {
                    let def = self.rebuildable_fn(&name).unwrap();
                    let mut added: Vec<String> = def.free.iter().filter(|(f, _)| ids.insert(f.clone())).map(|(f, _)| f.clone()).collect();
                    added.sort();
                    names.extend(added);
                    rebuilds.push((name, def));
                }
                Type::Fn(..) => {
                    return Err(format!(
                        "'{}': a function value captured by 'spawn' cannot cross threads in the native backend yet \
                         (define it inside the spawned function, or take it as a function-typed parameter)",
                        name
                    ))
                }
                other => {
                    // M309 (findings #59): un valor cuyo tipo GUARDA funciones (un `Router` con un
                    // `Map<string, fn(...)>`, un adaptador con un campo `fn`) no puede cruzar a
                    // `spawn` en el nativo — antes compilaba y panicaba en ejecución (solo en
                    // nativo; la VM copia el heap sin más). Error de compilación, con el rodeo.
                    if self.type_holds_fn(&other, &mut Vec::new()) {
                        return Err(format!(
                            "'{}' (type {}) holds function values and cannot be captured by a 'spawn' closure in the native backend: build it inside the fiber, or pass plain data and construct it there",
                            name, other
                        ));
                    }
                    let is_cell = self.is_cell(&name);
                    out.push((name, ty, is_cell));
                }
            }
        }
        rebuilds.sort_by_key(|(_, def)| def.seq);
        // Las capturas que llegaron por una clausura reconstruida se emiten en orden estable.
        out.sort_by(|a, b| a.0.cmp(&b.0));
        clones.sort();
        Ok((out, clones, rebuilds))
    }

    /// M309 (findings #59): ¿el tipo contiene un valor-función en alguna posición (campos de struct,
    /// payloads de enum, elementos, valores de Map…)? `seen` corta la recursión de tipos recursivos.
    pub(super) fn type_holds_fn(&self, t: &Type, seen: &mut Vec<String>) -> bool {
        match normalize_type(t) {
            Type::Fn(..) => true,
            Type::Array(e) => self.type_holds_fn(&e, seen),
            Type::Map(k, v) => self.type_holds_fn(&k, seen) || self.type_holds_fn(&v, seen),
            Type::Tuple(ts) => ts.iter().any(|x| self.type_holds_fn(x, seen)),
            Type::Struct(n, args) | Type::Enum(n, args) => {
                if args.iter().any(|a| self.type_holds_fn(a, seen)) {
                    return true;
                }
                if seen.contains(&n) {
                    return false;
                }
                seen.push(n.clone());
                if let Some(fields) = self.struct_fields.get(&n) {
                    return fields.iter().any(|(_, ft)| self.type_holds_fn(ft, seen));
                }
                if let Some(variants) = self.enum_variants.get(&n) {
                    return variants.values().any(|payload| payload.iter().any(|pt| self.type_holds_fn(pt, seen)));
                }
                false
            }
            _ => false,
        }
    }

    /// Emite `e` convertido a la repr SEND de un `Channel<T>`/`Task<T>` (para cruzar el hilo): string→
    /// Arc<str>, bytes→Arc<[u8]> (copia al borde, seguro por ser inmutables); primitivos sin cambio.
    /// H21-N5c: emite UN argumento de llamada; si la posición está MARCADA en el callee (param fn
    /// genérico Send), lo emite en su forma enviable (fn item pelado / closure sin Rc::new).
    /// Emite la llamada a una función de usuario (o closure en ámbito) con los argumentos **izados**
    /// a temporales. La clase RefCell-en-args (ago 2026, la destapó `stream_take(s, s.remaining)` de
    /// net/http): un argumento que lee un campo/índice emite `x.borrow().f.clone()`, y en Rust ese
    /// guard temporal vive hasta el final de la SENTENCIA — es decir, DURANTE la llamada; si el
    /// callee hace `borrow_mut` del mismo objeto, panica con "already borrowed" (la VM lo permite:
    /// evalúa los args y ya). Cada `let` cierra sus temporales → guards muertos al llamar, mismo
    /// orden de evaluación. Sirve a las DOS rutas de llamada de usuario (`shadows_builtin` — mismo
    /// módulo — y el brazo genérico del final, nombres calificados `mod::fn`).
    pub(super) fn emit_user_call_hoisted(&mut self, out: &mut String, name: &str, eff: &[&Expr]) -> Result<(), String> {
        // Una variable LOCAL con el nombre de una función global la tapa (como en el checker):
        // la llamada es a la closure local, sin los genéricos, marcas ni diccionarios de la
        // función homónima. Antes `fn f<T>(…)` en el programa hacía que un `f()` sobre un
        // parámetro `f: fn() -> …` saliera como `f::<…>()` (E0109 en el build del usuario).
        let local = self.lookup(name).is_some();
        let marked = if local { Default::default() } else { self.fn_marks.get(name).cloned().unwrap_or_default() };
        let dicts = if local { Default::default() } else { self.dict_marks.get(name).cloned().unwrap_or_default() };
        let expected = self.expected_ty.take(); // pertenece a ESTA llamada, no a sus argumentos
        let turbofish = if local { String::new() } else { self.generic_turbofish(name, eff, expected.as_ref(), marked.len() + dicts.len())? };
        if eff.is_empty() {
            out.push_str(&mangle(name));
            out.push_str(&turbofish);
            out.push_str("()");
            return Ok(());
        }
        out.push_str("{ ");
        // La firma, las marcas y los parámetros de solo lectura son los de la función GLOBAL:
        // nada de eso aplica a una closure local que la tapa.
        let sig_params: Vec<Type> = if local { Vec::new() } else { self.funcs.get(name).map(|s| s.params.clone()).unwrap_or_default() };
        let callee_tps: std::collections::HashSet<String> =
            if local { Default::default() } else { self.funcs.get(name).map(|s| s.tparams.iter().cloned().collect()).unwrap_or_default() };
        for (i, a) in eff.iter().enumerate() {
            write!(out, "let __rt_a{} = ", i).unwrap();
            // M396 (rayplay #168): un const arreglo de escalares a un parámetro de SOLO LECTURA va
            // compartido (`NAME__shared()`, thread_local): la fibra ejecuta siempre en su worker de
            // origen (fibers.rs, FIJACIÓN), así que el `Rc` nunca cruza hilos.
            if !local && self.readonly_params.contains(&(name.to_string(), i)) && self.emit_shared_const(out, a) {
                out.push_str("; ");
                continue;
            }
            if dicts.contains(&i) {
                let arity = match sig_params.get(i).map(normalize_type) {
                    Some(Type::Fn(ats, _)) => ats.len(),
                    _ => 0,
                };
                self.emit_dict_arg(out, a, arity)?;
                out.push_str("; ");
                continue;
            }
            // M313: el tipo del parámetro es el esperado del argumento (si no menciona genéricos del callee).
            // raysolve #358: los genéricos del callee llegan aquí como `Struct("B")`, no como
            // `Var`: hay que nombrarlos, o `p(empty(), "s")` emitía `empty::<[B]>()` con una `B`
            // que no existe en el llamador. Sin esperado, rustc lo infiere de la llamada.
            let no_marked = !marked.contains(&i);
            match sig_params.get(i) {
                Some(pt) if no_marked && !ty_mentions_tparam(pt, &callee_tps) && matches!(a.kind, ExprKind::Call { .. } | ExprKind::MapLit(_)) => {
                    let pt = pt.clone();
                    self.emit_typed(out, a, &pt)?;
                }
                // Un `[]` para un parámetro GENÉRICO (`glen([], x)` con `fn glen<P>(xs: [P], d: P)`):
                // el literal no se tipa solo, pero los demás argumentos ligan `P`. Con el tipo del
                // parámetro ya sustituido se emite como cualquier `[]` anotado; antes la función
                // entera quedaba fuera del subconjunto nativo («empty array literal without an
                // annotation») aunque el checker la tipa.
                Some(pt) if no_marked && matches!(&a.kind, ExprKind::ArrayLit(es) if es.is_empty()) => {
                    let sig_tps: Vec<String> = callee_tps.iter().cloned().collect();
                    let mut subst: HashMap<String, Type> = HashMap::new();
                    for (p, other) in sig_params.iter().zip(eff.iter()) {
                        if let Ok(at) = self.type_of(other) {
                            unify(&self.classify(p), &self.classify(&at), &sig_tps, &mut subst);
                        }
                    }
                    let closed = subst_type(&self.classify(pt), &subst);
                    if ty_mentions_tparam(&closed, &callee_tps) {
                        self.emit_call_arg(out, a, false)?;
                    } else {
                        self.emit_typed(out, a, &closed)?;
                    }
                }
                _ => self.emit_call_arg(out, a, marked.contains(&i))?,
            }
            out.push_str("; ");
        }
        write!(out, "{}{}(", mangle(name), turbofish).unwrap();
        for i in 0..eff.len() {
            if i > 0 {
                out.push_str(", ");
            }
            write!(out, "__rt_a{}", i).unwrap();
        }
        out.push_str(") }");
        Ok(())
    }

    /// M313: los argumentos de tipo explícitos (`::<A, B>`) de una llamada a una función genérica de
    /// usuario cuando alguno de sus parámetros de tipo NO se deduce de los argumentos (solo aparece en
    /// el retorno) pero sí del tipo esperado. Los genéricos `__F` de los params marcados van como `_`.
    /// Cadena vacía si no hace falta (o no se puede: sin esperado, o sin tipo cerrado).
    fn generic_turbofish(&mut self, name: &str, eff: &[&Expr], expected: Option<&Type>, fn_generics: usize) -> Result<String, String> {
        let Some(sig) = self.funcs.get(name).cloned() else { return Ok(String::new()) };
        if sig.tparams.is_empty() {
            return Ok(String::new());
        }
        let mut subst: HashMap<String, Type> = HashMap::new();
        for (p, a) in sig.params.iter().zip(eff) {
            if let Ok(at) = self.type_of(a) {
                let p = self.classify(p);
                unify(&p, &self.classify(&at), &sig.tparams, &mut subst);
            }
        }
        if sig.tparams.iter().all(|t| subst.contains_key(t)) {
            // rustc los infiere de los argumentos… salvo el que SOLO aparece dentro de un
            // `Channel<…>`: el canal viaja borrado (`__RayChan<__RaySend>`) y su `P` no está en la
            // firma de Rust — `drain(ch)` con `fn drain<P>(ch: Channel<Msg<P>>)` daba E0283.
            let inferable = sig.tparams.iter().all(|t| {
                let one: std::collections::HashSet<String> = std::iter::once(t.clone()).collect();
                sig.params.iter().any(|p| ty_mentions_tparam(&self.classify(p), &one))
            });
            if !sig.keyed && inferable {
                return Ok(String::new());
            }
        } else {
            let Some(exp) = expected else { return Ok(String::new()) };
            // El retorno se clasifica (Channel/Enum) como el esperado; el `T` del callee no está en
            // `self.tparams`, así que queda como `Struct("T")` y `unify` lo trata como variable.
            let ret = self.classify(&sig.ret);
            unify(&ret, &self.classify(exp), &sig.tparams, &mut subst);
            if !sig.tparams.iter().all(|t| subst.contains_key(t)) {
                return Ok(String::new());
            }
        }
        let mut args = Vec::new();
        for t in &sig.tparams {
            let ty = self.classify(&subst[t]);
            // M316 (findings #92): una ligadura que aún menciona los genéricos del CALLEE (no los
            // nuestros) no es un tipo cerrado — sin turbofish, que rustc lo infiera.
            let callee_tps: std::collections::HashSet<String> = sig.tparams.iter().cloned().collect();
            if ty_mentions_tparam(&ty, &callee_tps) && !ty_mentions_tparam(&ty, &self.tparams) {
                return Ok(String::new());
            }
            args.push(rust_ty(&ty, &self.enums, &self.tparams)?);
        }
        for _ in 0..fn_generics {
            args.push("_".into());
        }
        Ok(format!("::<{}>", args.join(", ")))
    }

    /// El argumento de un parámetro DICCIONARIO monomorfizado (`__D: Fn(…) + Clone`). El impl por
    /// nombre va como ítem de función (tamaño cero, inlineable); un diccionario propio se reenvía
    /// clonado; cualquier otro valor función — una closure literal o un `Rc<dyn Fn>`, que no
    /// implementa `Fn` — se envuelve en una closure que lo llama.
    pub(super) fn emit_dict_arg(&mut self, out: &mut String, a: &Expr, arity: usize) -> Result<(), String> {
        match &a.kind {
            ExprKind::Ident(n) if self.dict_params.contains(n) => {
                write!(out, "{}.clone()", mangle(n)).unwrap();
                return Ok(());
            }
            ExprKind::Ident(n) if self.lookup(n).is_none() && !self.dict_marks.contains_key(n) && !self.fn_marks.contains_key(n) && self.funcs.get(n).is_some_and(|s| s.tparams.is_empty()) => {
                out.push_str(&mangle(n));
                return Ok(());
            }
            // Una closure literal NO va por `emit_func_literal(…, false)`: ese modo es el de las
            // closures que cruzan fibras (reconstruye sus capturas desde `__RaySend` dentro del
            // cuerpo) y una captura con el nombre de un parámetro lo pisaba. Va por la vía general.
            _ => {}
        }
        let params: Vec<String> = (0..arity).map(|i| format!("__rt_dp{i}")).collect();
        out.push_str("{ let __rt_d = ");
        self.emit_expr(out, a)?;
        write!(out, "; move |{}| __rt_d({}) }}", params.join(", "), params.join(", ")).unwrap();
        Ok(())
    }

    pub(super) fn emit_call_arg(&mut self, out: &mut String, a: &Expr, marked: bool) -> Result<(), String> {
        if marked {
            match &a.kind {
                ExprKind::Ident(n) if self.funcs.contains_key(n) && self.lookup(n).is_none() => {
                    out.push_str(&mangle(n)); // fn item: Send+Sync+Clone gratis
                    return Ok(());
                }
                ExprKind::Func(fx) => return self.emit_func_literal(out, fx, false),
                // M271 (raystream [5]): un closure GUARDADO EN UNA VARIABLE llega como `Rc<closure>`,
                // que ni es `Fn` ni es Send: rustc lo rechazaba con tres E0277 sobre código generado
                // (`serve_raw(host, port, handler)`). Se dice en raylang, con el nombre: el mismo
                // closure escrito inline en la llamada, una función nombrada, o una fábrica
                // (`serve_raw_with`) sí cruzan. Un param fn marcado de la función actual (reenvío
                // transitivo) sí puede pasar: ya lleva el bound.
                // ray-sublime #584: una clausura local `let f = fn(…) { … };` se emite como si
                // estuviera escrita en la llamada (misma definición, mismas capturas).
                ExprKind::Ident(n) if !self.send_fn_params.contains(n) && self.rebuildable_fn(n).is_some() => {
                    let def = self.rebuildable_fn(n).unwrap();
                    let ExprKind::Func(fx) = &def.value.kind else { unreachable!("fn_lets solo guarda literales de función") };
                    return self.emit_func_literal(out, fx, false);
                }
                ExprKind::Ident(n) if matches!(self.lookup(n), Some(Type::Fn(..))) && !self.send_fn_params.contains(n) => {
                    return Err(format!(
                        "'{n}': a closure stored in a variable cannot be passed here in the native binary (this parameter crosses to other fibers); write the closure inline in the call, name a top-level function, or use a handler factory (e.g. serve_raw_with)"
                    ));
                }
                // Reenvío marcado→marcado (`fn indirecto(h) { corre(h) }`): el genérico `__F` pasa
                // tal cual (clonado, como los canales). Sin este arm, `emit_expr` lo coercionaría al
                // `Rc<dyn Fn>` del tipo raylang (M309, para usos como VALOR), que no es `Send` — el CI
                // lo cazó con tres E0277 sobre el patrón serve → loop → handle → spawn.
                ExprKind::Ident(n) if self.send_fn_params.contains(n) => {
                    write!(out, "{}.clone()", mangle(n)).unwrap();
                    return Ok(());
                }
                // M316 (findings #77): un valor-función CALCULADO (`run(mk(2))`, `serve_on(l,
                // handler(tok))`) también llega como `Rc<dyn Fn>` y rustc lo rechazaba con tres
                // E0277 sin diagnóstico de raylang. Mismo remedio que el closure en variable.
                _ if matches!(self.type_of(a).map(|t| normalize_type(&t)), Ok(Type::Fn(..))) => {
                    return Err(
                        "a function value computed here (e.g. returned by another function) cannot be passed to this parameter in the native binary (it crosses to other fibers); write the closure inline in the call, name a top-level function, or use a handler factory (e.g. serve_raw_with)".into()
                    );
                }
                _ => {}
            }
        }
        self.emit_expr(out, a)
    }

    pub(super) fn emit_to_send(&mut self, out: &mut String, e: &Expr, t: &Type) -> Result<(), String> {
        match normalize_type(t) {
            Type::String => {
                out.push_str("std::sync::Arc::<str>::from(&*");
                self.emit_expr(out, e)?;
                out.push(')');
            }
            Type::Bytes => {
                out.push_str("std::sync::Arc::<[u8]>::from(&*");
                self.emit_expr(out, e)?;
                out.push(')');
            }
            // H21-N5a: los tipos COMPUESTOS cruzan como `__RaySend` (deep copy, semántica M38).
            ty if send_is_tree(&ty) => {
                let mut tmp = String::new();
                self.emit_expr(&mut tmp, e)?;
                let conv = self.to_send_expr(&ty, &tmp)?;
                out.push_str(&conv);
            }
            _ => self.emit_expr(out, e)?,
        }
        Ok(())
    }

    /// Id del conversor con nombre para un tipo NOMINAL concreto (struct/enum de usuario); lo registra
    /// si es nuevo (los cuerpos se generan al final, en `emit_send_convs`).
    pub(super) fn send_conv_id(&mut self, t: &Type) -> Result<usize, String> {
        let key = rust_ty(t, &self.enums, &self.tparams)?;
        if let Some(i) = self.send_convs.iter().position(|(_, k)| *k == key) {
            return Ok(i);
        }
        self.send_convs.push((normalize_type(t), key));
        Ok(self.send_convs.len() - 1)
    }

    /// Expresión Rust que convierte `expr` (repr del PROGRAMA, owned) a `__RaySend` (deep copy).
    pub(super) fn to_send_expr(&mut self, t: &Type, expr: &str) -> Result<String, String> {
        // M313 (findings #71): un tipo que menciona un parámetro de tipo del ítem en curso no tiene
        // conversor numerado (nombraría un `T` de otro ámbito): va por el trait, que rustc monomorfiza.
        if ty_mentions_tparam(&self.classify(t), &self.tparams) {
            if type_has_fn(&self.classify(t)) {
                return Err("a function value cannot cross a thread boundary (spawn capture / channel / Task) in the native backend".into());
            }
            return Ok(format!("__RaySendConv::__to_send({expr})"));
        }
        Ok(match self.classify(t) {
            Type::Int | Type::Ptr => format!("__RaySend::I({expr})"),
            Type::Float => format!("__RaySend::F({expr})"),
            Type::Bool => format!("__RaySend::B({expr})"),
            Type::Char => format!("__RaySend::C({expr})"),
            Type::Unit => format!("{{ let _ = {expr}; __RaySend::U }}"),
            Type::UInt(_) => format!("__RaySend::UI(({expr}) as u64)"),
            Type::String => format!("__RaySend::S(std::sync::Arc::<str>::from(&*({expr})))"),
            Type::Bytes => format!("__RaySend::By(std::sync::Arc::<[u8]>::from(&*({expr})))"),
            Type::Array(el) => {
                let inner = self.to_send_expr(&el, "__sx")?;
                format!(
                    "__RaySend::A(({expr}).borrow().iter().map(|__sr| {{ let __sx = __sr.clone(); {inner} }}).collect())"
                )
            }
            Type::Map(k, v) => {
                // M461: una clave convertida ya es un `__RayKey` (o la clave asociada de un
                // parámetro): cruza por el trait, no por el conversor del tipo de usuario.
                let ik = if key_is_converted(&k) { "__RaySendConv::__to_send(__sk)".to_string() } else { self.to_send_expr(&k, "__sk")? };
                let iv = self.to_send_expr(&v, "__sv")?;
                format!(
                    "__RaySend::M(({expr}).borrow().iter().map(|(__kr, __vr)| {{ let __sk = __kr.clone(); let __sv = __vr.clone(); ({ik}, {iv}) }}).collect())"
                )
            }
            Type::Tuple(ts) => {
                let mut parts = Vec::new();
                for (i, et) in ts.iter().enumerate() {
                    parts.push(self.to_send_expr(et, &format!("__st.{}.clone()", i))?);
                }
                format!("{{ let __st = {expr}; __RaySend::T(vec![{}]) }}", parts.join(", "))
            }
            // Option/Result: repr nativa de Rust → E(0/1, payload) (índices propios; solo han de
            // cuadrar entre to y from, no con la VM).
            // rayblob #280: el valor se liga con su tipo Rust anotado — `send(ch, Result.Ok(0))` emite
            // `Ok(0i64)`, que por sí solo no fija `E` (E0282); el tipo del canal sí lo conoce.
            Type::Enum(n, args) if n == "Option" && args.len() == 1 => {
                let inner = self.to_send_expr(&args[0], "__sx")?;
                let ty = rust_ty(&Type::Enum(n.clone(), args.clone()), &self.enums, &self.tparams)?;
                format!("{{ let __sv: {ty} = {expr}; match __sv {{ Some(__sx) => __RaySend::E(0, vec![{inner}]), None => __RaySend::E(1, vec![]) }} }}")
            }
            Type::Enum(n, args) if n == "Result" && args.len() == 2 => {
                let iok = self.to_send_expr(&args[0], "__sx")?;
                let ierr = self.to_send_expr(&args[1], "__sx")?;
                let ty = rust_ty(&Type::Enum(n.clone(), args.clone()), &self.enums, &self.tparams)?;
                format!("{{ let __sv: {ty} = {expr}; match __sv {{ Ok(__sx) => __RaySend::E(0, vec![{iok}]), Err(__sx) => __RaySend::E(1, vec![{ierr}]) }} }}")
            }
            t @ (Type::Struct(..) | Type::Enum(..)) => {
                let id = self.send_conv_id(&t)?;
                format!("__to_send_{id}({expr})")
            }
            // Canal/tarea: cruzan COMPARTIÉNDOSE (clone del Arc), type-erased en el árbol (el enum
            // `__RaySend` es monomórfico y `__RayChan<T>`/`__RayTask<T>` genéricos). Semántica de la
            // VM (M12): el canal es el conducto entre fibras, no un dato que copiar.
            Type::Channel(_) | Type::Task(_) => {
                format!("__RaySend::Ch(std::sync::Arc::new(({expr}).clone()) as std::sync::Arc<dyn std::any::Any + Send + Sync>)")
            }
            Type::Fn(..) => {
                return Err(
                    "a function value cannot cross a thread boundary (spawn capture / channel / Task) in the native backend"
                        .into(),
                )
            }
            other => return Err(format!("type {:?} cannot cross a thread boundary in the native backend", other)),
        })
    }

    /// Expresión Rust que reconstruye la repr del PROGRAMA desde `expr` (un `__RaySend` owned).
    pub(super) fn from_send_expr(&mut self, t: &Type, expr: &str) -> Result<String, String> {
        let un = "_ => unreachable!()";
        if ty_mentions_tparam(&self.classify(t), &self.tparams) {
            if type_has_fn(&self.classify(t)) {
                return Err("a function value cannot cross a thread boundary (spawn capture / channel / Task) in the native backend".into());
            }
            let rty = rust_ty(t, &self.enums, &self.tparams)?;
            return Ok(format!("<{rty} as __RaySendConv>::__from_send({expr})"));
        }
        Ok(match self.classify(t) {
            Type::Int | Type::Ptr => format!("match {expr} {{ __RaySend::I(__sx) => __sx, {un} }}"),
            Type::Float => format!("match {expr} {{ __RaySend::F(__sx) => __sx, {un} }}"),
            Type::Bool => format!("match {expr} {{ __RaySend::B(__sx) => __sx, {un} }}"),
            Type::Char => format!("match {expr} {{ __RaySend::C(__sx) => __sx, {un} }}"),
            Type::Unit => format!("{{ let _ = {expr}; }}"),
            Type::UInt(_) => {
                let rty = rust_ty(t, &self.enums, &self.tparams)?;
                format!("match {expr} {{ __RaySend::UI(__sx) => __sx as {rty}, {un} }}")
            }
            Type::String => format!("match {expr} {{ __RaySend::S(__sx) => Rc::<str>::from(&*__sx), {un} }}"),
            Type::Bytes => format!("match {expr} {{ __RaySend::By(__sx) => Rc::<[u8]>::from(&*__sx), {un} }}"),
            Type::Array(el) => {
                let inner = self.from_send_expr(&el, "__sx")?;
                format!(
                    "match {expr} {{ __RaySend::A(__sa) => Rc::new(std::cell::RefCell::new(__sa.into_iter().map(|__sx| {inner}).collect::<Vec<_>>())), {un} }}"
                )
            }
            Type::Map(k, v) => {
                let ik = if key_is_converted(&k) { "__RaySendConv::__from_send(__sk)".to_string() } else { self.from_send_expr(&k, "__sk")? };
                let iv = self.from_send_expr(&v, "__sv2")?;
                format!(
                    "match {expr} {{ __RaySend::M(__sm) => Rc::new(std::cell::RefCell::new(__sm.into_iter().map(|(__sk, __sv2)| ({ik}, {iv})).collect::<__RayMap<_, _>>())), {un} }}"
                )
            }
            Type::Tuple(ts) => {
                let mut parts = Vec::new();
                for et in ts.iter() {
                    parts.push(self.from_send_expr(et, "__si.next().unwrap()")?);
                }
                format!(
                    "match {expr} {{ __RaySend::T(__st) => {{ let mut __si = __st.into_iter(); ({},) }}, {un} }}",
                    parts.join(", ")
                )
            }
            Type::Enum(n, args) if n == "Option" && args.len() == 1 => {
                let inner = self.from_send_expr(&args[0], "__sp.remove(0)")?;
                format!(
                    "match {expr} {{ __RaySend::E(0, mut __sp) => Some({inner}), __RaySend::E(_, _) => None, {un} }}"
                )
            }
            Type::Enum(n, args) if n == "Result" && args.len() == 2 => {
                let iok = self.from_send_expr(&args[0], "__sp.remove(0)")?;
                let ierr = self.from_send_expr(&args[1], "__sp.remove(0)")?;
                format!(
                    "match {expr} {{ __RaySend::E(0, mut __sp) => Ok({iok}), __RaySend::E(_, mut __sp) => Err({ierr}), {un} }}"
                )
            }
            t @ (Type::Struct(..) | Type::Enum(..)) => {
                let id = self.send_conv_id(&t)?;
                format!("__from_send_{id}({expr})")
            }
            // Canal/tarea: el árbol trae el Arc type-erased → downcast al genérico concreto y clone
            // (comparte el mismo canal; el `unreachable` está garantizado por el checker: el tipo del
            // elemento del canal es estático).
            ty @ (Type::Channel(_) | Type::Task(_)) => {
                let rty = rust_ty(&ty, &self.enums, &self.tparams)?;
                format!("match {expr} {{ __RaySend::Ch(__sc) => __sc.downcast_ref::<{rty}>().expect(\"channel/task type mismatch across threads\").clone(), {un} }}")
            }
            other => return Err(format!("type {:?} cannot cross a thread boundary in the native backend", other)),
        })
    }

    /// Genera (al final de la transpilación) las fns `__to_send_N`/`__from_send_N` de los tipos
    /// NOMINALES registrados. Worklist: generar un cuerpo puede registrar tipos anidados nuevos.
    /// Un conversor NO generable (p. ej. un struct con campos de tipo función, como la `App` del
    /// framework web) degrada a un STUB que panica — misma filosofía que las funciones: el programa
    /// COMPILA y solo falla en runtime si el flujo real cruza ese valor por un hilo.
    pub(super) fn emit_send_convs(&mut self, out: &mut String) -> Result<(), String> {
        let mut done = 0;
        while done < self.send_convs.len() {
            let (t, _) = self.send_convs[done].clone();
            let id = done;
            done += 1;
            let rty = rust_ty(&t, &self.enums, &self.tparams)?;
            let mut cbuf = String::new();
            if let Err(e) = self.emit_send_conv_one(&mut cbuf, id, &t, &rty) {
                if std::env::var_os("RAYLANG_TRANSPILE_DEBUG").is_some() {
                    eprintln!("[transpile send-stub] {rty} — {e}");
                }
                let msg = format!("value of a type holding functions cannot cross a thread boundary in the native backend ({e}); rebuild it inside the fiber (e.g. web/framework's listen_app)");
                writeln!(
                    out,
                    "#[allow(unused_variables)] fn __to_send_{id}(__sv: {rty}) -> __RaySend {{ panic!(\"{{}}\", {msg:?}) }}"
                )
                .unwrap();
                writeln!(
                    out,
                    "#[allow(unused_variables)] fn __from_send_{id}(__ss: __RaySend) -> {rty} {{ panic!(\"{{}}\", {msg:?}) }}"
                )
                .unwrap();
                continue;
            }
            out.push_str(&cbuf);
        }
        Ok(())
    }

    /// M461 (#356): la conversión a clave de `Map` (`__RayKeyed`) de cada tipo de usuario que
    /// puede serlo: los structs y enums NO genéricos con `@derive(Eq, Hash)` cuyos campos son
    /// claves — la misma regla (y el mismo punto fijo) con la que el checker concede `MapKey`.
    /// `__key` copia el valor a un `__RayKey`; `__unkey` reconstruye uno NUEVO (lo que devuelven
    /// `keys()` y el `for` sobre el mapa). El orden de las variantes es el de declaración: es
    /// el `rank`, igual que el tag de la VM.
    pub(super) fn emit_key_impls(&mut self, out: &mut String, prog: &Program) -> Result<(), String> {
        let derived = |tr: &str| -> std::collections::HashSet<String> {
            prog.impls.iter()
                .filter(|i| i.synthetic && i.trait_name == tr && i.type_params.is_empty())
                .filter_map(|i| match normalize_type(&i.target) {
                    Type::Struct(n, _) | Type::Enum(n, _) => Some(n),
                    _ => None,
                })
                .collect()
        };
        let hash = derived("Hash");
        let mut keys: std::collections::HashSet<String> = derived("Eq").into_iter().filter(|n| hash.contains(n)).collect();
        // La MISMA regla que `Checker::is_key_field` (un cambio va en los dos sitios).
        fn field_ok(t: &Type, keys: &std::collections::HashSet<String>) -> bool {
            match normalize_type(t) {
                Type::Int | Type::String | Type::Char | Type::Bool | Type::Bytes => true,
                Type::Tuple(ts) => ts.iter().all(|t| field_ok(t, keys)),
                Type::Struct(n, args) | Type::Enum(n, args) if n == "Option" && args.len() == 1 => field_ok(&args[0], keys),
                Type::Struct(n, args) | Type::Enum(n, args) => args.is_empty() && keys.contains(&n),
                _ => false,
            }
        }
        loop {
            let dropped: Vec<String> = prog.structs.iter()
                .filter(|s| keys.contains(&s.name) && !(s.type_params.is_empty() && s.fields.iter().all(|(_, t)| field_ok(t, &keys))))
                .map(|s| s.name.clone())
                .chain(prog.enums.iter()
                    .filter(|e| keys.contains(&e.name) && !(e.type_params.is_empty() && e.variants.iter().all(|v| v.payload.iter().all(|t| field_ok(t, &keys)))))
                    .map(|e| e.name.clone()))
                .collect();
            if dropped.is_empty() {
                break;
            }
            for name in dropped {
                keys.remove(&name);
            }
        }
        let field_impl = |rty: &str| format!(
            "impl __RayKeyField for {rty} {{ fn __part(&self) -> __RayKeyPart {{ __RayKeyPart::K(Box::new(__RayKeyed::__key(self))) }} fn __unpart(p: &__RayKeyPart) -> Self {{ match p {{ __RayKeyPart::K(k) => <Self as __RayKeyed>::__unkey(k), _ => unreachable!() }} }} }}"
        );
        for s in prog.structs.iter().filter(|s| keys.contains(&s.name)) {
            let sm = mangle(&s.name);
            let rty = format!("Rc<std::cell::RefCell<{sm}>>");
            let parts: Vec<String> = s.fields.iter().map(|(f, _)| format!("__RayKeyField::__part(&__kb.{})", mangle(f))).collect();
            let fields: Vec<String> = s.fields.iter().enumerate()
                .map(|(i, (f, _))| format!("{}: __RayKeyField::__unpart(&k.fields[{i}])", mangle(f)))
                .collect();
            writeln!(out, "fn __ray_key_show_{sm}(k: &__RayKey) -> String {{ <{rty} as __RayKeyed>::__unkey(k).ray_show() }}").unwrap();
            writeln!(
                out,
                "#[allow(unused_variables)] impl __RayKeyed for {rty} {{ type Key = __RayKey; fn __key(&self) -> __RayKey {{ let __kb = self.borrow(); __RayKey {{ rank: 0, fields: vec![{}], show: __ray_key_show_{sm} }} }} fn __unkey(k: &__RayKey) -> Self {{ Rc::new(std::cell::RefCell::new({sm} {{ {} }})) }} }}",
                parts.join(", "), fields.join(", ")
            ).unwrap();
            writeln!(out, "{}", field_impl(&rty)).unwrap();
        }
        for e in prog.enums.iter().filter(|e| keys.contains(&e.name)) {
            let em = mangle(&e.name);
            let boxed = enum_box(&em);
            let rty = format!("{boxed}<{em}>");
            let mut to_arms = Vec::new();
            let mut from_arms = Vec::new();
            for (rank, v) in e.variants.iter().enumerate() {
                let vm = mangle(&v.name);
                if v.payload.is_empty() {
                    to_arms.push(format!("{em}::{vm} => __RayKey {{ rank: {rank}, fields: vec![], show: __ray_key_show_{em} }}"));
                    from_arms.push(format!("{rank} => {boxed}::new({em}::{vm})"));
                } else {
                    let binds: Vec<String> = (0..v.payload.len()).map(|i| format!("__k{i}")).collect();
                    let parts: Vec<String> = binds.iter().map(|b| format!("__RayKeyField::__part({b})")).collect();
                    let args: Vec<String> = (0..v.payload.len()).map(|i| format!("__RayKeyField::__unpart(&k.fields[{i}])")).collect();
                    to_arms.push(format!("{em}::{vm}({}) => __RayKey {{ rank: {rank}, fields: vec![{}], show: __ray_key_show_{em} }}", binds.join(", "), parts.join(", ")));
                    from_arms.push(format!("{rank} => {boxed}::new({em}::{vm}({}))", args.join(", ")));
                }
            }
            writeln!(out, "fn __ray_key_show_{em}(k: &__RayKey) -> String {{ <{rty} as __RayKeyed>::__unkey(k).ray_show() }}").unwrap();
            writeln!(
                out,
                "impl __RayKeyed for {rty} {{ type Key = __RayKey; fn __key(&self) -> __RayKey {{ match &**self {{ {} }} }} fn __unkey(k: &__RayKey) -> Self {{ match k.rank {{ {}, _ => unreachable!() }} }} }}",
                to_arms.join(", "), from_arms.join(", ")
            ).unwrap();
            writeln!(out, "{}", field_impl(&rty)).unwrap();
        }
        Ok(())
    }

    /// M313: el `impl __RaySendConv` GENÉRICO de cada struct/enum del programa (sobre sus propios
    /// parámetros de tipo), más un impl-stub para cada tipo función que aparece en campos/payloads
    /// (como los `impl RayShow` de `<fn>`). Un tipo que no puede cruzar (campos función, `dyn`)
    /// recibe un impl que panica — misma filosofía que los conversores numerados. Va ANTES de
    /// `emit_send_convs`: los cuerpos pueden registrar conversores de tipos concretos anidados.
    pub(super) fn emit_send_conv_impls(&mut self, out: &mut String, prog: &Program) -> Result<(), String> {
        let stub = |name: &str| format!("value of a type holding functions cannot cross a thread boundary in the native backend (type '{name}'); rebuild it inside the fiber (e.g. web/framework's listen_app)");
        let saved = std::mem::take(&mut self.tparams);
        for s in &prog.structs {
            self.tparams = s.type_params.iter().cloned().collect();
            let gens = generic_decl(&s.type_params, &s.bounds);
            let rty = format!("Rc<std::cell::RefCell<{}{}>>", mangle(&s.name), type_args(&s.type_params));
            let body = (|| -> Result<String, String> {
                // Un `dyn Trait` (struct sintético `__dyn_T`: closures que capturan el valor; sin
                // campo `data` en Rust) nunca cruza hilos.
                if s.name.starts_with("__dyn_") {
                    return Err("dyn".into());
                }
                let mut tos = Vec::new();
                let mut froms = Vec::new();
                for (fname, fty) in &s.fields {
                    tos.push(self.to_send_expr(fty, &format!("__sb.{}.clone()", mangle(fname)))?);
                    froms.push(format!("{}: {}", mangle(fname), self.from_send_expr(fty, "__si.next().unwrap()")?));
                }
                if self.phantom_structs.contains(&s.name) {
                    froms.push("__ray_ph: std::marker::PhantomData".into());
                }
                Ok(format!(
                    "fn __to_send(self) -> __RaySend {{ let __sb = self.borrow(); __RaySend::T(vec![{}]) }} fn __from_send(__ss: __RaySend) -> Self {{ match __ss {{ __RaySend::T(__st) => {{ let mut __si = __st.into_iter(); Rc::new(std::cell::RefCell::new({} {{ {} }})) }}, _ => unreachable!() }} }}",
                    tos.join(", "), mangle(&s.name), froms.join(", ")
                ))
            })();
            let body = body.unwrap_or_else(|_| {
                let msg = stub(&s.name);
                format!("fn __to_send(self) -> __RaySend {{ panic!(\"{{}}\", {msg:?}) }} fn __from_send(__ss: __RaySend) -> Self {{ panic!(\"{{}}\", {msg:?}) }}")
            });
            writeln!(out, "#[allow(unused_variables, unused_mut)] impl{gens} __RaySendConv for {rty} {{ {body} }}").unwrap();
        }
        for e in &prog.enums {
            if e.name == "Option" || e.name == "Result" {
                continue;
            }
            self.tparams = e.type_params.iter().cloned().collect();
            let gens = generic_decl(&e.type_params, &e.bounds);
            let ename = mangle(&e.name);
            let rty = format!("{}<{}{}>", enum_box(&ename), ename, type_args(&e.type_params));
            // Mismo orden de variantes (por nombre) que los conversores numerados: to y from cuadran.
            let mut variants: Vec<&crate::ast::VariantDef> = e.variants.iter().collect();
            variants.sort_by(|a, b| a.name.cmp(&b.name));
            let body = (|| -> Result<String, String> {
                let mut to_arms = Vec::new();
                let mut from_arms = Vec::new();
                for (vi, v) in variants.iter().enumerate() {
                    if v.payload.is_empty() {
                        to_arms.push(format!("{ename}::{} => __RaySend::E({vi}, vec![])", mangle(&v.name)));
                        from_arms.push(format!("({vi}, _) => {}::new({ename}::{})", enum_box(&ename), mangle(&v.name)));
                    } else {
                        let binds: Vec<String> = (0..v.payload.len()).map(|i| format!("__sp{i}")).collect();
                        let mut tos = Vec::new();
                        let mut froms = Vec::new();
                        for (i, pty) in v.payload.iter().enumerate() {
                            tos.push(self.to_send_expr(pty, &format!("__sp{i}.clone()"))?);
                            froms.push(self.from_send_expr(pty, "__si.next().unwrap()")?);
                        }
                        to_arms.push(format!("{ename}::{}({}) => __RaySend::E({vi}, vec![{}])", mangle(&v.name), binds.join(", "), tos.join(", ")));
                        from_arms.push(format!("({vi}, __sp) => {{ let mut __si = __sp.into_iter(); {}::new({ename}::{}({})) }}", enum_box(&ename), mangle(&v.name), froms.join(", ")));
                    }
                }
                Ok(format!(
                    "fn __to_send(self) -> __RaySend {{ match &*self {{ {} }} }} fn __from_send(__ss: __RaySend) -> Self {{ match __ss {{ __RaySend::E(__svi, __sp) => match (__svi, __sp) {{ {}, _ => unreachable!() }}, _ => unreachable!() }} }}",
                    to_arms.join(", "), from_arms.join(", ")
                ))
            })();
            let body = body.unwrap_or_else(|_| {
                let msg = stub(&e.name);
                format!("fn __to_send(self) -> __RaySend {{ panic!(\"{{}}\", {msg:?}) }} fn __from_send(__ss: __RaySend) -> Self {{ panic!(\"{{}}\", {msg:?}) }}")
            });
            writeln!(out, "#[allow(unused_variables, unused_mut)] impl{gens} __RaySendConv for {rty} {{ {body} }}").unwrap();
        }
        self.tparams = saved;
        // Tipos función en campos/payloads: impl-stub (una función no cruza hilos).
        let mut fn_types: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for s in &prog.structs {
            let tps: std::collections::HashSet<String> = s.type_params.iter().cloned().collect();
            for (_, fty) in &s.fields {
                collect_fn_rayshow(fty, &self.enums, &tps, &mut fn_types);
            }
        }
        for e in &prog.enums {
            let tps: std::collections::HashSet<String> = e.type_params.iter().cloned().collect();
            for v in &e.variants {
                for pty in &v.payload {
                    collect_fn_rayshow(pty, &self.enums, &tps, &mut fn_types);
                }
            }
        }
        for ft in &fn_types {
            let msg = "a function value cannot cross a thread boundary (spawn capture / channel / Task) in the native backend";
            writeln!(out, "impl __RaySendConv for {ft} {{ fn __to_send(self) -> __RaySend {{ panic!(\"{{}}\", {msg:?}) }} fn __from_send(__ss: __RaySend) -> Self {{ panic!(\"{{}}\", {msg:?}) }} }}").unwrap();
        }
        Ok(())
    }

    /// El cuerpo de UN par de conversores (`__to_send_id`/`__from_send_id`) para el tipo nominal `t`.
    pub(super) fn emit_send_conv_one(&mut self, out: &mut String, id: usize, t: &Type, rty: &str) -> Result<(), String> {
        {
            match normalize_type(t) {
                Type::Struct(n, args) => {
                    let fields = self
                        .struct_fields
                        .get(&n)
                        .cloned()
                        .ok_or_else(|| format!("unknown struct '{}' in send conversion", n))?;
                    // Sustituye los params de tipo del struct por los args concretos (Caja<int>).
                    let tps = self.struct_tparams.get(&n).cloned().unwrap_or_default();
                    let subst: HashMap<String, Type> =
                        tps.iter().cloned().zip(args.iter().cloned()).collect();
                    let mut tos = Vec::new();
                    let mut froms = Vec::new();
                    for (fname, fty) in &fields {
                        let cty = subst_type(fty, &subst);
                        tos.push(self.to_send_expr(&cty, &format!("__sb.{}.clone()", mangle(fname)))?);
                        froms.push(format!(
                            "{}: {}",
                            mangle(fname),
                            self.from_send_expr(&cty, "__si.next().unwrap()")?
                        ));
                    }
                    writeln!(
                        out,
                        "fn __to_send_{id}(__sv: {rty}) -> __RaySend {{ let __sb = __sv.borrow(); __RaySend::T(vec![{}]) }}",
                        tos.join(", ")
                    )
                    .unwrap();
                    if self.phantom_structs.contains(&n) {
                        froms.push("__ray_ph: std::marker::PhantomData".into());
                    }
                    writeln!(
                        out,
                        "fn __from_send_{id}(__ss: __RaySend) -> {rty} {{ match __ss {{ __RaySend::T(__st) => {{ let mut __si = __st.into_iter(); Rc::new(std::cell::RefCell::new({} {{ {} }})) }}, _ => unreachable!() }} }}",
                        mangle(&n),
                        froms.join(", ")
                    )
                    .unwrap();
                }
                Type::Enum(n, args) => {
                    let variants = self
                        .enum_variants
                        .get(&n)
                        .cloned()
                        .ok_or_else(|| format!("unknown enum '{}' in send conversion", n))?;
                    // Orden DETERMINISTA de variantes (HashMap no lo garantiza): por nombre. Los índices
                    // solo han de cuadrar entre to y from (mismo orden en ambos).
                    let mut vnames: Vec<String> = variants.keys().cloned().collect();
                    vnames.sort();
                    let tps = self.enum_tparams.get(&n).cloned().unwrap_or_default();
                    let subst: HashMap<String, Type> =
                        tps.iter().cloned().zip(args.iter().cloned()).collect();
                    let ename = mangle(&n);
                    let mut to_arms = Vec::new();
                    let mut from_arms = Vec::new();
                    for (vi, vname) in vnames.iter().enumerate() {
                        let payload = &variants[vname];
                        if payload.is_empty() {
                            to_arms.push(format!("{}::{} => __RaySend::E({vi}, vec![])", ename, mangle(vname)));
                            from_arms.push(format!("({vi}, _) => {}::new({}::{})", enum_box(&ename), ename, mangle(vname)));
                        } else {
                            let binds: Vec<String> = (0..payload.len()).map(|i| format!("__sp{i}")).collect();
                            let mut tos = Vec::new();
                            let mut froms = Vec::new();
                            for (i, pty) in payload.iter().enumerate() {
                                let cty = subst_type(pty, &subst);
                                tos.push(self.to_send_expr(&cty, &format!("__sp{i}.clone()"))?);
                                froms.push(self.from_send_expr(&cty, "__si.next().unwrap()")?);
                            }
                            to_arms.push(format!(
                                "{}::{}({}) => __RaySend::E({vi}, vec![{}])",
                                ename,
                                mangle(vname),
                                binds.join(", "),
                                tos.join(", ")
                            ));
                            from_arms.push(format!(
                                "({vi}, __sp) => {{ let mut __si = __sp.into_iter(); {}::new({}::{}({})) }}",
                                enum_box(&ename),
                                ename,
                                mangle(vname),
                                froms.join(", ")
                            ));
                        }
                    }
                    writeln!(
                        out,
                        "fn __to_send_{id}(__sv: {rty}) -> __RaySend {{ match &*__sv {{ {} }} }}",
                        to_arms.join(", ")
                    )
                    .unwrap();
                    writeln!(
                        out,
                        "#[allow(unused_variables)] fn __from_send_{id}(__ss: __RaySend) -> {rty} {{ match __ss {{ __RaySend::E(__svi, __sp) => match (__svi, __sp) {{ {}, _ => unreachable!() }}, _ => unreachable!() }} }}",
                        from_arms.join(", ")
                    )
                    .unwrap();
                }
                other => unreachable!("solo tipos nominales llevan conversor con nombre: {:?}", other),
            }
        }
        Ok(())
    }

    /// `std::math::<fn>(args)` → el método de `f64` de Rust equivalente. Unarias float→float directas;
    /// pow→powf; abs/min/max preservan el tipo (int|float, ambos con esos métodos en Rust).
    /// `std::fs::<fn>(args)` → I/O de archivos con `std::fs`/`std::io` de Rust. Ok/Err como la VM (mensajes
    /// vía `e.to_string()`). No determinista → probado por subproceso (no oráculo). Se cubre la ENTRADA
    /// (read_file) + la salida básica (write_file) + la consulta (exists); el resto → error claro.
    pub(super) fn emit_fs(&mut self, out: &mut String, ffn: &str, eff: &[&Expr]) -> Result<(), String> {
        match ffn {
            // read_file(path) -> Result<string, string>: lee el archivo entero a un string.
            // M433: un solo buffer del tamaño del archivo (helper del preámbulo).
            "read_file" => {
                out.push_str("__ray_read_file(&*");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // write_file(path, content) -> Result<int, string>: escribe (trunca); Ok(0) como la VM.
            "write_file" => {
                out.push_str("(match std::fs::write(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(
                    ".as_bytes()) { Ok(()) => Ok::<i64, Rc<str>>(0i64), \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            // exists(path) -> bool.
            "exists" => {
                out.push_str("std::path::Path::new(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(").exists()");
            }
            // remove_file(path) -> Result<int, string>: borra un archivo; Ok(0) u Err(mensaje).
            "remove_file" => {
                out.push_str("(match std::fs::remove_file(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(
                    ") { Ok(()) => Ok::<i64, Rc<str>>(0i64), Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            // list_dir(path) -> Result<[string], string>: nombres de las entradas, ORDENADOS (como la VM
            // → determinista). El arreglo usa la repr del transpilador (Rc<RefCell<Vec<Rc<str>>>>).
            "list_dir" => {
                out.push_str("(match std::fs::read_dir(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(
                    ") { Ok(__rd) => { \
                     let mut __ns: Vec<Rc<str>> = __rd.filter_map(|__e| __e.ok()) \
                     .map(|__e| Rc::<str>::from(__e.file_name().to_string_lossy().into_owned())).collect(); \
                     __ns.sort(); \
                     Ok::<Rc<std::cell::RefCell<Vec<Rc<str>>>>, Rc<str>>(Rc::new(std::cell::RefCell::new(__ns))) }, \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            // Handles de archivo (M11.8): un registro global (espejo del FileRegistry de la VM). open →
            // Result<int,string>, read_line → Option<string> (bufferizada, sin '\n'), write → Result<int,string>.
            "open" => {
                self.needs_handles = true;
                out.push_str("__ray_open(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "read_line" => {
                self.needs_handles = true;
                out.push_str("__ray_read_line(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "write" => {
                self.needs_handles = true;
                out.push_str("__ray_write(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M113: lectura por trozos (Result<Option<bytes>,string>) + seek (Result<int,string>).
            "read_bytes" => {
                self.needs_handles = true;
                out.push_str("__ray_read_bytes(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "seek" => {
                self.needs_handles = true;
                out.push_str("__ray_seek(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M115.1: escritura binaria (Result<int,string>) + fsync (Result<int,string>).
            "write_bytes" => {
                self.needs_handles = true;
                out.push_str("__ray_write_bytes(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "sync" => {
                self.needs_handles = true;
                out.push_str("__ray_sync(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // M307: fdatasync.
            "sync_data" => {
                self.needs_handles = true;
                out.push_str("__ray_sync_data(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // M115.2: candado consultivo (Result<bool,string>) + unlock (Result<int,string>).
            "try_lock" => {
                self.needs_handles = true;
                out.push_str("__ray_try_lock(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "unlock" => {
                self.needs_handles = true;
                out.push_str("__ray_unlock(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // Operaciones de directorio con resultado unitario → Result<int,string> (Ok(0)/Err(msg)):
            // mkdir (create_dir_all), remove_dir (solo vacío), rename, copy_file (std::fs::copy).
            // M216: temp_dir() -> string (total) y make_temp_dir(prefix) -> Result<string,string>.
            "temp_dir" => {
                // ray-giftcard #556: sin separador final, como la VM.
                out.push_str("Rc::<str>::from(std::env::temp_dir().components().collect::<std::path::PathBuf>().to_string_lossy().as_ref())");
            }
            "make_temp_dir" => {
                out.push_str("__ray_make_temp_dir(&*");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "mkdir" | "remove_dir" | "remove_all" | "rename" | "copy_file" => {
                let (rust_fn, two_args, map_unit) = match ffn {
                    "mkdir" => ("std::fs::create_dir_all", false, false),
                    "remove_dir" => ("std::fs::remove_dir", false, false),
                    // ray-webos #539: también un archivo o un enlace, igual que la VM (`fs_tagged`).
                    "remove_all" => (
                        "(|__p: &str| match std::fs::symlink_metadata(__p) { Ok(__m) if !__m.is_dir() => std::fs::remove_file(__p).or_else(|__e| if __m.file_type().is_symlink() { std::fs::remove_dir(__p) } else { Err(__e) }), _ => std::fs::remove_dir_all(__p) })",
                        false,
                        false,
                    ),
                    "rename" => ("std::fs::rename", true, false),
                    _ => ("std::fs::copy", true, true), // copy devuelve u64 → .map(|_| ())
                };
                write!(out, "(match {}(&*", rust_fn).unwrap();
                self.emit_expr(out, eff[0])?;
                if two_args {
                    out.push_str(", &*");
                    self.emit_expr(out, eff[1])?;
                }
                out.push(')');
                if map_unit {
                    out.push_str(".map(|_| ())");
                }
                out.push_str(
                    " { Ok(()) => Ok::<i64, Rc<str>>(0i64), Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            // is_dir/is_file(path) -> bool (totales, nunca fallan).
            "is_dir" | "is_file" => {
                out.push_str("std::path::Path::new(&*");
                self.emit_expr(out, eff[0])?;
                write!(out, ").{}()", ffn).unwrap();
            }
            // file_size(path) -> Result<int,string>: tamaño en bytes; un directorio es error (mensaje
            // byte-idéntico a la VM: "no es un file").
            "file_size" => {
                out.push_str("(match std::fs::metadata(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(
                    ") { Ok(__md) if __md.is_file() => Ok::<i64, Rc<str>>(__md.len() as i64), \
                     Ok(_) => Err(Rc::<str>::from(\"no es un file\")), \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            // mtime(path) -> Result<int,string>: última modificación en epoch-ms UTC (mensajes
            // byte-idénticos a la VM, incl. "mtime before epoch").
            "mtime" => {
                out.push_str("(match std::fs::metadata(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(
                    ").and_then(|__md| __md.modified()) { \
                     Ok(__t) => match __t.duration_since(std::time::UNIX_EPOCH) { \
                       Ok(__d) => Ok::<i64, Rc<str>>(__d.as_millis() as i64), \
                       Err(_) => Err(Rc::<str>::from(\"mtime before epoch\")) }, \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            // I/O binaria: read_file_bytes -> Result<bytes,string>; write/append_file_bytes -> Result<int,string>.
            "read_file_bytes" => {
                out.push_str("(match std::fs::read(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(
                    ") { Ok(__rt_b) => Ok::<Rc<[u8]>, Rc<str>>(Rc::<[u8]>::from(__rt_b)), \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            "write_file_bytes" => {
                // ray-sublime #315: los dos args a temporales (antes el segundo se emitía DOS veces —
                // una para escribir y otra para el `.len()` del Ok— y el guard del primero vivía
                // durante la evaluación del segundo).
                out.push_str("{ let __rt_p = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_d = ");
                self.emit_expr(out, eff[1])?;
                out.push_str(
                    "; match std::fs::write(&*__rt_p, &*__rt_d) { Ok(()) => Ok::<i64, Rc<str>>(__rt_d.len() as i64), \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) } }",
                );
            }
            // append_file(path, content): añade al final (crea si no existe). Devuelve Ok(nº de
            // CARACTERES escritos) como la VM (`std/fs.ray`: `Result.Ok(content.len())`, y `len` de
            // string cuenta caracteres) — de ahí el mismo fast-path ASCII que el builtin `len`.
            "append_file" => {
                out.push_str("{ let __rt_p = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_c = ");
                self.emit_expr(out, eff[1])?;
                out.push_str(
                    "; (match std::fs::OpenOptions::new().create(true).append(true).open(&*__rt_p)\
                     .and_then(|mut __rt_f| { use std::io::Write; __rt_f.write_all(__rt_c.as_bytes()) }) {\
                     Ok(()) => Ok::<i64, Rc<str>>(if __rt_c.is_ascii() { __rt_c.len() as i64 } \
                     else { __rt_c.chars().count() as i64 }), \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) }) }",
                );
            }
            "append_file_bytes" => {
                out.push_str(
                    "(match std::fs::OpenOptions::new().create(true).append(true).open(&*",
                );
                self.emit_expr(out, eff[0])?;
                out.push_str(").and_then(|mut __rt_f| { use std::io::Write; __rt_f.write_all(&*");
                self.emit_expr(out, eff[1])?;
                out.push_str(") }) { Ok(()) => Ok::<i64, Rc<str>>(");
                self.emit_expr(out, eff[1])?;
                out.push_str(".len() as i64), Err(__e) => Err(Rc::<str>::from(__e.to_string())) })");
            }
            _ => return Err(format!("std::fs::{} is not supported", ffn)),
        }
        Ok(())
    }

    /// `std::time::<fn>`: now/monotonic → int (millis), monotonic_nanos → int (ns), sleep(ms) → duerme.
    /// now/sleep inline; monotonic/monotonic_nanos usan un `Instant` global compartido (helpers
    /// `__ray_monotonic`/`__ray_monotonic_nanos`, activan `needs_time_rng`).
    pub(super) fn emit_time(&mut self, out: &mut String, tfn: &str, eff: &[&Expr]) -> Result<(), String> {
        match tfn {
            "now" => out.push_str(
                "(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|__d| __d.as_millis() as i64).unwrap_or(0))",
            ),
            // M245: `monotonic_millis` es el alias con unidad de `monotonic`.
            "monotonic" | "monotonic_millis" => {
                self.needs_time_rng = true;
                out.push_str("__ray_monotonic()");
            }
            "monotonic_nanos" => {
                self.needs_time_rng = true;
                out.push_str("__ray_monotonic_nanos()");
            }
            // M416 (rayzip #200): el desplazamiento de la zona local del SO (helper con el mismo
            // código que `builtins::local_offset_ms`).
            "local_offset_ms" => {
                self.needs_local_offset = true;
                out.push_str("__ray_local_offset_ms(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "sleep" => {
                // F2 (--fibers): dentro de una fibra, dormir el HILO retendría un worker; se
                // duerme la fibra (timer del reactor). Fuera de fibra (main), duerme el hilo.
                // rayhotel #495: y es un punto de cancelación (`__ray_sleep`, en el runtime).
                out.push_str("__ray_sleep((");
                self.emit_expr(out, eff[0])?;
                out.push_str(").max(0))");
            }
            _ => return Err(format!("std::time::{} is not supported", tfn)),
        }
        Ok(())
    }

    /// `std::random::<fn>`: next() → float [0,1); below(n) → int [0,n); seed(n) fija la semilla. PRNG
    /// SplitMix64 propio (mismo que la VM) con estado global; no determinista → casa por propiedades.
    pub(super) fn emit_random(&mut self, out: &mut String, rfn: &str, eff: &[&Expr]) -> Result<(), String> {
        self.needs_time_rng = true;
        match rfn {
            "next" => out.push_str("__ray_random_f64()"),
            "below" => {
                out.push_str("__ray_random_int(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "seed" => {
                out.push_str("__ray_random_seed(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            _ => return Err(format!("std::random::{} is not supported", rfn)),
        }
        Ok(())
    }

    /// `std::net::<fn>` (sockets TCP) → los helpers `__ray_tcp_*`/`__ray_socket_*` del registro de handles
    /// (activa `needs_net`). connect/listen/accept → Result<int,string>; read → Result<string,string>;
    /// read_bytes → Result<bytes,string>; write/write_bytes → Result<int,string>; local_port → int.
    pub(super) fn emit_net(&mut self, out: &mut String, nfn: &str, eff: &[&Expr]) -> Result<(), String> {
        self.needs_net = true;
        match nfn {
            "tcp_connect" | "tcp_listen" => {
                let f = if nfn == "tcp_connect" { "__ray_tcp_connect" } else { "__ray_tcp_listen" };
                write!(out, "{}(&*", f).unwrap();
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M123: la dirección del peer — intercept a nivel de WRAPPER (como tcp_connect):
            // __ray_peer_addr devuelve el Result nativo directamente.
            "peer_addr" => {
                out.push_str("__ray_peer_addr(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // M122: connect con plazo (host, port, ms) — vencido = "connect timeout".
            "tcp_connect_timeout" => {
                out.push_str("__ray_tcp_connect_timeout(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            // M130: half-close — shutdown(SHUT_WR).
            "shutdown_write" => {
                out.push_str("__ray_shutdown_write(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "tcp_accept" => {
                out.push_str("__ray_tcp_accept(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "socket_read" | "socket_read_bytes" | "local_port" => {
                let f = match nfn {
                    "socket_read" => "__ray_socket_read",
                    "socket_read_bytes" => "__ray_socket_read_bytes",
                    _ => "__ray_local_port",
                };
                write!(out, "{}(", f).unwrap();
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // set_read_timeout(h, ms) -> unit: fija el timeout de lectura del socket (ms<=0 → sin límite).
            "set_read_timeout" => {
                out.push_str("__ray_set_read_timeout(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // set_write_timeout(h, ms) -> unit (raysec #234): el timeout de escritura del socket.
            "set_write_timeout" => {
                out.push_str("__ray_set_write_timeout(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // set_keepalive(h, on) -> unit (M207): SO_KEEPALIVE del socket.
            "set_keepalive" => {
                out.push_str("__ray_set_keepalive(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // set_nodelay(h, on) -> unit (M203): TCP_NODELAY del socket.
            "set_nodelay" => {
                out.push_str("__ray_set_nodelay(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // socket_write(h, s) → escribe los bytes UTF-8 del string; socket_write_bytes(h, data) → los bytes.
            "socket_write" | "socket_write_bytes" => {
                out.push_str("__ray_socket_write(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                if nfn == "socket_write" {
                    self.emit_expr(out, eff[1])?;
                    out.push_str(".as_bytes()");
                } else {
                    out.push_str("&*");
                    self.emit_expr(out, eff[1])?;
                }
                out.push(')');
            }
            _ => return Err(format!("std::net::{} is not supported", nfn)),
        }
        Ok(())
    }

    pub(super) fn emit_math(&mut self, out: &mut String, mfn: &str, eff: &[&Expr]) -> Result<(), String> {
        const UNARY: &[&str] = &[
            "sqrt", "sin", "cos", "tan", "ln", "log10", "log2", "exp", "floor", "ceil", "round", "trunc",
            "asin", "acos", "atan", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh",
        ];
        if UNARY.contains(&mfn) {
            out.push('(');
            self.emit_expr(out, eff[0])?;
            write!(out, ").{}()", mfn).unwrap();
            return Ok(());
        }
        let bin = |m: &str| -> &'static str {
            match m {
                "pow" => "powf",
                _ => "",
            }
        };
        match mfn {
            "pow" | "min" | "max" => {
                out.push('(');
                self.emit_expr(out, eff[0])?;
                let m = if mfn == "pow" { bin("pow") } else { mfn };
                write!(out, ").{}(", m).unwrap();
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "abs" => {
                out.push('(');
                self.emit_expr(out, eff[0])?;
                out.push_str(").abs()");
            }
            // atan2(y, x): el receptor es la ORDENADA (como en la VM, que saca x y luego y).
            "atan2" => {
                out.push('(');
                self.emit_expr(out, eff[0])?;
                out.push_str(").atan2(");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // Reinterpretación bit a bit IEEE-754 (misma impl que la VM: `to_bits`/`from_bits`).
            // raysql #299: `math.format_float(f, mode, precision)` → helper del preámbulo.
            "format_float" => {
                self.needs_format_float = true;
                out.push_str("__ray_format_float(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "float_bits" => {
                // Los paréntesis EXTERNOS son obligatorios: el `as` es la última operación y el sitio
                // de llamada puede encadenar un método (`.ray_show()`), que Rust no admite tras un cast.
                out.push_str("((");
                self.emit_expr(out, eff[0])?;
                out.push_str(").to_bits() as i64)");
            }
            "float32_bits" => {
                out.push_str("(((");
                self.emit_expr(out, eff[0])?;
                out.push_str(") as f32).to_bits() as i64)");
            }
            "float32_from_bits" => {
                out.push_str("(f32::from_bits((");
                self.emit_expr(out, eff[0])?;
                out.push_str(") as u32) as f64)");
            }
            "float_from_bits" => {
                out.push_str("f64::from_bits(");
                self.emit_expr(out, eff[0])?;
                out.push_str(" as u64)");
            }
            _ => return Err(format!("std::math::{} is not supported", mfn)),
        }
        Ok(())
    }

    /// N-D (fusiones): si `e` es una llamada al BUILTIN `want` (no a una función de usuario que lo
    /// sombree), devuelve sus argumentos efectivos (receptor UFCS primero). Reconoce las dos formas
    /// (llamada libre y método) con la MISMA resolución que `emit_call`.
    /// M431: emite una expresión string como `&str`. Un LITERAL va tal cual (`"…"`, un `&'static str`)
    /// — antes era `&*Rc::<str>::from("…")`, una asignación por evaluación (cinco agujas literales en
    /// el bucle de jsondeserialize = 5 ms); lo demás, `&*<expr>`.
    pub(super) fn emit_str_ref(&mut self, out: &mut String, e: &Expr) -> Result<(), String> {
        if let ExprKind::Str(s) = &e.kind {
            write!(out, "{:?}", s).unwrap();
            return Ok(());
        }
        out.push_str("&*");
        self.emit_borrowed(out, e, &[])
    }

    /// PERFORMANCE §35: `e` como operando PRESTADO de un helper del runtime (el emisor acaba de
    /// escribir `&`, `&*` o `&(`). Leer un local clona (`x.clone()`, un incremento y un decremento
    /// del contador del `Rc`), pero para prestarlo durante la llamada basta el propio local. Solo
    /// vale si los operandos que se evalúan DESPUÉS (`later`) no pueden reasignarlo mientras el
    /// préstamo sigue vivo: literales, identificadores y aritmética sobre ellos.
    pub(super) fn emit_borrowed(&mut self, out: &mut String, e: &Expr, later: &[&Expr]) -> Result<(), String> {
        fn pure(e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Char(_) | ExprKind::Ident(_) => true,
                ExprKind::Unary { expr, .. } => pure(expr),
                ExprKind::Binary { left, right, .. } => pure(left) && pure(right),
                _ => false,
            }
        }
        if let ExprKind::Ident(name) = &e.kind {
            if !self.is_cell(name) && later.iter().all(|o| pure(o)) {
                if let Some(ty) = self.lookup(name) {
                    // Un string se presta a un helper; un arreglo, a su propio `borrow()` /
                    // `borrow_mut()` (`xs.len()`, `xs.pop()`).
                    if matches!(normalize_type(ty), Type::String | Type::Array(_)) {
                        out.push_str(&mangle(name));
                        return Ok(());
                    }
                }
            }
        }
        self.emit_expr(out, e)
    }

    /// La clave de una CONSULTA a un Map (`get`/`get_or`/`contains_key`), por referencia. Un literal
    /// de string va como `&str` (el Map de claves `Rc<str>` se consulta por `str`): `m.get("k")` no
    /// crea el string de la clave.
    pub(super) fn emit_map_key_ref(&mut self, out: &mut String, map: &Expr, key: &Expr) -> Result<(), String> {
        if let ExprKind::Str(s) = &key.kind {
            write!(out, "{:?}", s).unwrap();
            return Ok(());
        }
        out.push('&');
        let kty = self.map_key_ty(map);
        self.emit_map_key(out, key, kty.as_ref())
    }

    /// El tipo de la clave del mapa `map`, si se conoce.
    pub(super) fn map_key_ty(&self, map: &Expr) -> Option<Type> {
        match self.type_of(map) {
            Ok(Type::Map(k, _)) => Some(*k),
            _ => None,
        }
    }

    /// La clave de un `Map`, como VALOR. Un tipo de usuario, una tupla, un `Option` o un
    /// parámetro de tipo se convierten a su clave (M461, `__RayKeyed`): una copia, igual que en
    /// la VM. Un primitivo se emite tal cual. `kty` es el tipo de la clave del mapa cuando se
    /// conoce: nombra el tipo de la conversión, porque de la clave convertida rustc no puede
    /// deducirlo (`None` como clave de un `Map<Option<int>, V>`).
    pub(super) fn emit_map_key(&mut self, out: &mut String, key: &Expr, kty: Option<&Type>) -> Result<(), String> {
        let ty = match kty {
            Some(t) => t.clone(),
            None => self.type_of(key)?,
        };
        if !key_is_converted(&ty) {
            return self.emit_expr(out, key);
        }
        match kty {
            Some(t) => write!(out, "<{} as __RayKeyed>::__key(&(", rust_ty(t, &self.enums, &self.tparams)?).unwrap(),
            None => out.push_str("__RayKeyed::__key(&("),
        }
        self.emit_expr(out, key)?;
        out.push_str("))");
        Ok(())
    }

    /// Las claves (o los pares) de un mapa, ordenados: `plain(&m)` con claves primitivas;
    /// `converted::<T, _>(&m)` cuando se guardan convertidas, que reconstruye cada valor.
    pub(super) fn emit_map_listing(&mut self, out: &mut String, map: &Expr, plain: &str, converted: &str) -> Result<(), String> {
        match self.type_of(map)? {
            Type::Map(k, _) if key_is_converted(&k) => {
                write!(out, "{converted}::<{}, _>(&", rust_ty(&k, &self.enums, &self.tparams)?).unwrap();
            }
            _ => write!(out, "{plain}(&").unwrap(),
        }
        self.emit_expr(out, map)?;
        out.push(')');
        Ok(())
    }

    /// El alias `x#prelude` (la función del prelude `x` cuando la raíz define su propia `x`) y si
    /// hay que tratarlo como el builtin/wrapper `x` INTERCEPTADO. Si la función del prelude es
    /// raylang puro y su definición se emite (`try_call`, que solo envuelve a `__try_call`), el
    /// alias es una función más con ese nombre: quitarle el sufijo la confundía con la `x` del
    /// usuario — el tipo de `try_call#prelude(f)` salía el de la `try_call` de la raíz y la función
    /// que la llamaba (un `respond` de `net/grpc_server`) se emitía como stub.
    pub(super) fn split_prelude_alias<'n>(&self, name: &'n str) -> (&'n str, bool) {
        match name.strip_suffix("#prelude") {
            Some(_) if self.funcs.contains_key(name) && !super::names::is_handled_builtin(name) => (name, false),
            Some(base) => (base, true),
            None => (name, false),
        }
    }

    pub(super) fn as_builtin_call<'a>(&self, e: &'a Expr, want: &str) -> Option<Vec<&'a Expr>> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let (name, recv) = resolve_callee(callee).ok()?;
        // M270: el alias `x#prelude` es el builtin `x` aunque exista una `x` del usuario.
        let (name, force_prelude) = self.split_prelude_alias(name);
        if !force_prelude && self.funcs.contains_key(name) {
            return None; // función de usuario homónima: sin fusión
        }
        let method = name.rsplit('#').next().unwrap_or(name).trim_start_matches("__");
        if method != want {
            return None;
        }
        Some(recv.into_iter().chain(args.iter()).collect())
    }

    /// N-D1/N-D2: emite el USO fusionado de un `substring(s, a, b)` que solo se consume (parsear,
    /// buscar) — el camino ASCII trabaja sobre el **slice** `&s[lo..hi]` sin materializar el
    /// `Rc<str>`; el no-ASCII cae en `__ray_substring` (corte por carácter, como hoy). El closure
    /// `use_` recibe el TEXTO del receptor `&str` y emite la operación completa sobre él (se emite
    /// en ambas ramas; en runtime solo corre una). El clamp espeja `__ray_substring` exactamente.
    fn emit_substring_fused<F>(&mut self, out: &mut String, sub: &[&Expr], mut use_: F) -> Result<(), String>
    where
        F: FnMut(&mut Self, &mut String, &str) -> Result<(), String>,
    {
        out.push_str("{ let __rt_fs = ");
        self.emit_expr(out, sub[0])?;
        out.push_str("; let __rt_fa: i64 = ");
        self.emit_expr(out, sub[1])?;
        out.push_str("; let __rt_fb: i64 = ");
        self.emit_expr(out, sub[2])?;
        // rayreq #261: el tramo por la caché de la cadena (sin escanear el string entero).
        out.push_str("; let (__rt_lo, __rt_hi) = __ray_char_range(&__rt_fs, __rt_fa, __rt_fb); ");
        use_(self, out, "&__rt_fs[__rt_lo..__rt_hi]")?;
        out.push_str(" }");
        Ok(())
    }

    /// La comparación `__e` (referencia al elemento) contra `__rt_x` (el buscado) de
    /// `contains`/`position` sobre el arreglo `array`. Con un elemento concreto es el `==` de
    /// Rust. Sobre un `[T]` GENÉRICO no hay `PartialEq` que exigir (#354: E0369 en el build del
    /// usuario): se compara con el diccionario `T#Eq#eq` que la función recibe por su bound,
    /// como `sort` hace con `T#Ord#less`.
    fn elem_equality(&self, array: &Expr, what: &str) -> Result<String, String> {
        let generic = match self.type_of(array)? {
            Type::Array(e) => match *e {
                Type::Var(v) => Some(v),
                Type::Struct(n, args) if args.is_empty() && self.tparams.contains(&n) => Some(n),
                _ => None,
            },
            _ => None,
        };
        let Some(v) = generic else { return Ok("*__e == __rt_x".to_string()) };
        let dict = format!("{v}#Eq#eq");
        if self.dict_params.contains(&dict) || self.lookup(&dict).is_some() {
            Ok(format!("{}(__e.clone(), __rt_x.clone())", mangle(&dict)))
        } else {
            Err(format!(
                "'{what}' on a generic [{v}] needs the bound '{v}: Eq' in the native backend (the comparison goes through its dictionary)"
            ))
        }
    }

    pub(super) fn emit_call(&mut self, out: &mut String, callee: &Expr, args: &[Expr]) -> Result<(), String> {
        // Llamada a una EXPRESIÓN de tipo función (`get(table, k).unwrap()(x)`, `fs[i](x)`,
        // `make(d)(x)`): ni nombre ni método. El valor y los argumentos se izan a temporales, en
        // orden, como en una llamada de usuario (ningún guard vivo durante la llamada).
        if !matches!(callee.kind, ExprKind::Ident(_) | ExprKind::Field { .. }) {
            let Ok(Type::Fn(param_tys, _)) = self.type_of(callee).map(|t| normalize_type(&t)) else {
                return Err("call to an expression that is not a function value is not supported".into());
            };
            self.expected_ty = None;
            out.push_str("{ let __rt_cl = ");
            self.emit_expr(out, callee)?;
            for (i, a) in args.iter().enumerate() {
                write!(out, "; let __rt_c{i} = ").unwrap();
                // Con el tipo del parámetro, como en una llamada con nombre: un `[]` o un literal
                // para un `u32` no se tipan solos.
                match param_tys.get(i) {
                    Some(pt) => self.emit_typed(out, a, pt)?,
                    None => self.emit_expr(out, a)?,
                }
            }
            out.push_str("; __rt_cl(");
            for i in 0..args.len() {
                if i > 0 {
                    out.push_str(", ");
                }
                write!(out, "__rt_c{i}").unwrap();
            }
            out.push_str(") }");
            return Ok(());
        }
        let (name, recv) = resolve_callee(callee)?;
        // M270 (raystream [1]): `x#prelude` llama a la función del PRELUDE `x` aunque la raíz haya
        // definido su propia `x`: se despacha por el nombre base saltando la del usuario.
        let (name, force_prelude) = self.split_prelude_alias(name);
        // M274 (raystream [16]): el `show` de un ARREGLO (`impl<T: Show> Show for [T]` del prelude, al
        // que baja un `@derive(Show)` con campos `[T]`) es el `ray_show` nativo del Vec: misma salida
        // `[a, b]` que la VM (es lo que ya imprime `print`), sin emitir el cuerpo genérico del prelude.
        // #354: el `eq` de un ARREGLO (`impl<T: Eq> Eq for [T]` del prelude), que llega cuando un
        // arreglo es el `P: Eq` de un genérico. Su def no se emite (clave `[]`): se compara aquí
        // elemento a elemento con el diccionario `Eq` del elemento, que añade el checker.
        if name == "[]#eq" {
            let eff: Vec<&Expr> = recv.into_iter().chain(args.iter()).collect();
            let [a, b, dict] = eff.as_slice() else { return Err("[]#eq expects two arrays and the element dictionary".to_string()) };
            out.push_str("{ let __rt_ed = ");
            self.emit_expr(out, dict)?;
            out.push_str("; let __rt_ea = ");
            self.emit_expr(out, a)?;
            out.push_str(".clone(); let __rt_eb = ");
            self.emit_expr(out, b)?;
            out.push_str(".clone(); let (__rt_ea, __rt_eb) = (__rt_ea.borrow(), __rt_eb.borrow()); __rt_ea.len() == __rt_eb.len() && __rt_ea.iter().zip(__rt_eb.iter()).all(|(__x, __y)| __rt_ed(__x.clone(), __y.clone())) }");
            return Ok(());
        }
        if name == "[]#show" {
            let eff: Vec<&Expr> = recv.into_iter().chain(args.iter()).collect();
            let Some(first) = eff.first() else { return Err("[]#show without a receiver".to_string()) };
            // #359: con el diccionario `Show` del elemento a mano (lo añade el checker) se usa ÉL:
            // el `ray_show` del Vec es la forma por defecto e ignoraba un `impl Show` del usuario
            // (`[Plain { n: 4 }]` donde la VM da `[P4]`).
            if let Some(dict) = eff.get(1) {
                out.push_str("{ let __rt_sd = ");
                self.emit_expr(out, dict)?;
                out.push_str("; let __rt_sv = ");
                self.emit_expr(out, first)?;
                out.push_str(".clone(); let __rt_sp: Vec<String> = __rt_sv.borrow().iter().map(|__e| __rt_sd(__e.clone()).to_string()).collect(); Rc::<str>::from(format!(\"[{}]\", __rt_sp.join(\", \"))) }");
                return Ok(());
            }
            out.push_str("Rc::<str>::from(");
            self.emit_expr(out, first)?;
            out.push_str(".ray_show())");
            return Ok(());
        }
        // Despacho dinámico (M9.3b): el checker baja `obj.m(a)` a `(r.m)(r.data, a)` con `r: dyn`. Aquí el
        // campo `m` es una closure que capturó el concreto → `(r.borrow().m.clone())(a)` (se descarta el
        // arg `r.data` que añadió el checker: es `args[0]`).
        if let Some(r) = recv {
            if matches!(self.type_of(r).ok(), Some(Type::Dyn(_))) {
                // El clon del campo-vtable se IZA a un `let` propio: cierra el guard del `borrow()`
                // del receptor ANTES de llamar (si quedara vivo, un `borrow_mut` del mismo objeto
                // dentro del closure panicaría con "already borrowed" — la clase RefCell-en-args).
                out.push_str("{ let __rt_cl = ");
                self.emit_expr(out, r)?;
                write!(out, ".borrow().{}.clone(); __rt_cl(", mangle(name)).unwrap(); // campo-vtable: mismo mangle que 592
                for (i, a) in args.iter().skip(1).enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.emit_expr(out, a)?;
                }
                out.push_str(") }");
                return Ok(());
            }
        }
        // Llamada a un CAMPO-closure: `r.f(args)` donde `f` es un campo de tipo función del struct receptor
        // (p. ej. `self.step()` en `Iter#next`, con `step: fn() -> Option<T>`). Prioridad campo→método (como
        // el checker). Baja a `(r.borrow().f.clone())(args)`; el receptor NO se pasa (el closure no lleva self).
        if let Some(r) = recv {
            let rty = self.type_of(r).ok().map(|t| normalize_type(&t));
            if let Some(Type::Struct(sname, _)) = &rty {
                let is_fn_field = self
                    .struct_fields
                    .get(sname)
                    .and_then(|fs| fs.iter().find(|(fnm, _)| fnm.as_str() == name))
                    .map(|(_, fty)| matches!(normalize_type(fty), Type::Fn(_, _)))
                    .unwrap_or(false);
                if is_fn_field {
                    // Mismo izado que el despacho dyn: el guard del receptor se cierra antes de llamar.
                    out.push_str("{ let __rt_cl = ");
                    self.emit_expr(out, r)?;
                    write!(out, ".borrow().{}.clone(); __rt_cl(", mangle(name)).unwrap(); // campo-función: mismo mangle que 599
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        self.emit_expr(out, a)?;
                    }
                    out.push_str(") }");
                    return Ok(());
                }
            }
        }
        // Argumentos efectivos: el receptor de UFCS (si lo hay) va primero.
        let eff: Vec<&Expr> = recv.into_iter().chain(args.iter()).collect();
        // `std::math::*` (módulo std/math) → los métodos de `f64` de Rust (misma impl que la VM → mismo
        // resultado). abs/min/max son ad-hoc int|float (ambos tienen esos métodos en Rust).
        if let Some(mfn) = name.strip_prefix("std::math::")
            && super::names::math_intercepted(mfn)
        {
            return self.emit_math(out, mfn, &eff);
        }
        // std/ffi (revisión FFI jul 2026): `errno()` → helper emitido que lee el errno del hilo.
        if name == "std::ffi::errno" {
            self.needs_ffi_errno = true;
            out.push_str("__ray_ffi_errno()");
            return Ok(());
        }
        // rayserial #394: un `ptr` es un i64 en nativo → null/is_null/offset/addr son aritmética
        // en línea; `read` copia desde la dirección (mismos mensajes que `ffi::read_ptr`).
        if let Some(pfn) = name.strip_prefix("std::ffi::")
            && matches!(pfn, "null" | "is_null" | "offset" | "addr" | "read")
        {
            match pfn {
                "null" => out.push_str("0i64"),
                "is_null" => {
                    out.push('(');
                    self.emit_expr(out, eff[0])?;
                    out.push_str(" == 0)");
                }
                "offset" => {
                    // NULL no se desplaza (mismo texto que `ffi::offset_ptr`).
                    out.push_str("{ let __rt_p: i64 = ");
                    self.emit_expr(out, eff[0])?;
                    out.push_str("; let __rt_n: i64 = ");
                    self.emit_expr(out, eff[1])?;
                    out.push_str("; if __rt_p == 0 { panic!(\"ffi.offset: the pointer is NULL\") } __rt_p.wrapping_add(__rt_n) }");
                }
                "addr" => {
                    out.push('(');
                    self.emit_expr(out, eff[0])?;
                    out.push_str(" as u64)");
                }
                _ => {
                    out.push_str("{ let __rt_p: i64 = ");
                    self.emit_expr(out, eff[0])?;
                    out.push_str("; let __rt_n: i64 = ");
                    self.emit_expr(out, eff[1])?;
                    out.push_str("; if __rt_n < 0 { panic!(\"ffi.read: the length cannot be negative\") } \
                        else if __rt_n == 0 { Rc::<[u8]>::from(&[][..]) } \
                        else if __rt_p == 0 { panic!(\"ffi.read: the pointer is NULL\") } \
                        else { Rc::<[u8]>::from(unsafe { std::slice::from_raw_parts(std::hint::black_box(__rt_p) as usize as *const u8, __rt_n as usize) }) } }");
                }
            }
            return Ok(());
        }
        // M417 (rayffi #215): `ffi.library_available(lib)` → helper que prueba dlopen/LoadLibrary.
        if name == "std::ffi::library_available" {
            self.needs_ffi_lib_available = true;
            out.push_str("__ray_ffi_lib_available(&");
            self.emit_expr(out, eff[0])?;
            out.push(')');
            return Ok(());
        }
        // R5 (bench regex): las funciones INTERNAS `run_*` de std/regex (reciben el `Prog`, que
        // retiene el patrón FUENTE ya validado por el parser raylang) se ejecutan con el crate
        // `regex` de ray-runtime — la validación y sus errores siguen siendo los de std/regex
        // (paridad byte-idéntica con la VM). `--without regex` desactiva la interceptación y la
        // Pike VM raylang se transpila tal cual: el fallback es la implementación real, sin stubs.
        if let Some(rfn) = name.strip_prefix("std::regex::run_") {
            if !self.exclude.contains("regex")
                && matches!(rfn, "full" | "search" | "find" | "find_all" | "replace_all" | "captures" | "captures_str")
            {
                self.needs_rt_regex = true;
                out.push_str("{ let __rx_p = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rx_b = __rx_p.borrow(); ");
                match rfn {
                    "full" => {
                        out.push_str("ray_runtime::regex::full_match(&*__rx_b.pat, &");
                        self.emit_expr(out, eff[1])?;
                        out.push(')');
                    }
                    "search" => {
                        out.push_str("ray_runtime::regex::search(&*__rx_b.pat, &");
                        self.emit_expr(out, eff[1])?;
                        out.push(')');
                    }
                    "find" => {
                        out.push_str("ray_runtime::regex::find(&*__rx_b.pat, &");
                        self.emit_expr(out, eff[1])?;
                        out.push(')');
                    }
                    "find_all" => {
                        out.push_str("Rc::new(std::cell::RefCell::new(ray_runtime::regex::find_all(&*__rx_b.pat, &");
                        self.emit_expr(out, eff[1])?;
                        out.push_str(").into_iter().map(Rc::<str>::from).collect::<Vec<Rc<str>>>()))");
                    }
                    "replace_all" => {
                        out.push_str("Rc::<str>::from(ray_runtime::regex::replace_all(&*__rx_b.pat, &");
                        self.emit_expr(out, eff[1])?;
                        out.push_str(", &");
                        self.emit_expr(out, eff[2])?;
                        out.push_str("))");
                    }
                    "captures" => {
                        out.push_str("ray_runtime::regex::captures(&*__rx_b.pat, &");
                        self.emit_expr(out, eff[1])?;
                        out.push_str(").map(|__rx_v| Rc::new(std::cell::RefCell::new(__rx_v)))");
                    }
                    "captures_str" => {
                        // R6: rangos de bytes → los Rc<str> se cortan DIRECTO del texto (un alloc
                        // por grupo, sin el Vec<Option<String>> intermedio ni su recopia).
                        out.push_str("{ let __rx_t = ");
                        self.emit_expr(out, eff[1])?;
                        out.push_str("; ray_runtime::regex::captures_byte_ranges(&*__rx_b.pat, &__rx_t).map(|__rx_v| Rc::new(std::cell::RefCell::new(__rx_v.into_iter().map(|__rx_o| __rx_o.map(|(__rx_s, __rx_e)| Rc::<str>::from(&__rx_t[__rx_s..__rx_e]))).collect::<Vec<Option<Rc<str>>>>()))) }");
                    }
                    _ => unreachable!("guarded by the matches! above"),
                }
                out.push_str(" }");
                return Ok(());
            }
        }
        // `std::fs::*` (módulo std/fs) → I/O de archivos con `std::fs`/`std::io` de Rust (Ok/Err como la VM).
        // Excepción M115.3: stat/chmod NO se interceptan aquí — sus wrappers se emiten (el intercept
        // es a nivel de primitivo `__stat`/`__chmod`, abajo), así el struct `Stat` vive en raylang.
        // M235: copy_all es raylang puro sobre is_dir/mkdir/list_dir/copy_file → su cuerpo se emite.
        // M265: real_path/is_within_real se emiten sobre el primitivo `__real_path` (como stat).
        if let Some(ffn) = name.strip_prefix("std::fs::") {
            if !fs_wrapper_emitted(ffn) {
                return self.emit_fs(out, ffn, &eff);
            }
        }
        // `std::time::{now,monotonic,sleep}`/`std::random::{next,below,seed}` → reloj + PRNG de Rust (no
        // deterministas → casan por propiedades). El resto de std/time|random es raylang puro → pasa de largo.
        if let Some(tfn) = name.strip_prefix("std::time::") {
            if matches!(tfn, "now" | "monotonic" | "monotonic_millis" | "monotonic_nanos" | "sleep" | "local_offset_ms") {
                return self.emit_time(out, tfn, &eff);
            }
        }
        if let Some(rfn) = name.strip_prefix("std::random::") {
            if matches!(rfn, "next" | "below" | "seed") {
                return self.emit_random(out, rfn, &eff);
            }
        }
        // `std::net::*` (sockets TCP) → std::net de Rust (registro de handles compartido con archivos).
        if let Some(nfn) = name.strip_prefix("std::net::") {
            if matches!(
                nfn,
                "tcp_connect" | "tcp_connect_timeout" | "tcp_listen" | "tcp_accept" | "peer_addr" | "shutdown_write" | "socket_read" | "socket_read_bytes"
                    | "socket_write" | "socket_write_bytes" | "local_port" | "set_read_timeout" | "set_write_timeout" | "set_nodelay" | "set_keepalive"
            ) {
                return self.emit_net(out, nfn, &eff);
            }
        }
        // Métodos de la stdlib manglados por el checker (`string#len`, `Len` trait…): el método real es
        // lo que va tras el último `#`. Los nombres de usuario no llevan `#` (ilegal) → quedan intactos.
        let method = name.rsplit('#').next().unwrap_or(name).trim_start_matches("__");
        // `Map.new()` (función asociada): un HashMap vacío. El elemento lo infiere Rust del uso/anotación.
        if method == "new" {
            if let Some(o) = recv {
                if matches!(&o.kind, ExprKind::Ident(n) if n == "Map") {
                    out.push_str("Rc::new(std::cell::RefCell::new(__RayMap::default()))");
                    return Ok(());
                }
                // `Channel.new()` (función asociada): canal MPMC no acotado.
                if matches!(&o.kind, ExprKind::Ident(n) if n == "Channel") {
                    self.needs_concurrency = true;
                    out.push_str("__RayChan::make(None)");
                    return Ok(());
                }
            }
        }
        // `Channel.bounded(n)` (función asociada): canal MPMC acotado a `n` (backpressure).
        if method == "bounded" {
            if let Some(o) = recv {
                if matches!(&o.kind, ExprKind::Ident(n) if n == "Channel") {
                    self.needs_concurrency = true;
                    out.push_str("__RayChan::make(Some((");
                    self.emit_expr(out, &args[0])?;
                    out.push_str(") as usize))");
                    return Ok(());
                }
            }
        }
        // H3: un OVERRIDE del usuario gana sobre el builtin homónimo interceptado, como en la VM (M7.3).
        // `self.funcs` solo contiene funciones NO saltadas por `skip_fn_def` = las que el usuario definió y
        // cuya def SÍ se emite (las de prelude se saltan) → su llamada debe ir a esa def, nunca a un builtin.
        // También gana un `let f = fn(){…}` local que sombree el nombre (closure en ámbito). Un nombre con
        // `::`/`#` lo sintetizó el checker (módulo/método) → nunca colisiona con un builtin de nombre pelado.
        // OJO: la regla del override solo vale para funciones del PRELUDE (sort/map/get_or…, escritas en
        // raylang). Un builtin REAL de la tabla `BUILTINS` (print/to_string/`__*`…) NO se tapa: el checker
        // lo RECHAZA en la definición ("is a language builtin and cannot be redefined"), así que
        // `self.funcs` nunca debería traer uno — la guarda `lookup(name).is_none()` es defensiva, por si
        // la tabla crece o esa regla cambia: mantiene al nativo alineado con el compilador de la VM (que
        // emite el opcode del builtin antes de mirar `indices`). Una VARIABLE local sí puede taparlo y
        // gana en ambos motores (el compilador de la VM mira `name_is_variable` primero).
        let shadows_builtin = matches!(self.lookup(name), Some(Type::Fn(_, _)))
            || (!name.contains("::")
                && !name.contains('#')
                && !force_prelude && self.funcs.contains_key(name)
                && crate::builtins::lookup(name).is_none())
            // Un método de TRAIT sobre un tipo de usuario/módulo cuyo nombre pelado coincide con un
            // builtin (`Store#get`, `Store#keys`…): el checker ya lo resolvió al manglado y su def SE
            // EMITE (vive en `funcs`) → llamada ordinaria, nunca la interceptación por `method` (que lo
            // confundiría con el builtin homónimo de Map/string). Las claves CORE (`Option#unwrap_or`,
            // `string#len`…) SÍ se interceptan: sus brazos nativos son la bajada intencional.
            || (name.contains('#')
                && !force_prelude && self.funcs.contains_key(name)
                && !is_core_impl_key(name.split('#').next().unwrap_or("")));
        if shadows_builtin {
            self.emit_user_call_hoisted(out, name, &eff)?;
            return Ok(());
        }
        match method {
            // args() → [string]: los argumentos de línea de comandos tras el binario. La VM devuelve
            // argv tras el `.ray`; el nativo, tras el binario (`skip(1)`) → equivalen. Repr = arreglo.
            // M235: el SO como literal del target de compilación.
            "platform" => {
                out.push_str("Rc::<str>::from(std::env::consts::OS)");
            }
            "arch" => {
                out.push_str("Rc::<str>::from(std::env::consts::ARCH)");
            }
            // M247: la identidad de la app va HORNEADA (no hay ray.toml junto a un binario).
            "app_info" if name.starts_with("__") => {
                let [id, version, key, build] = crate::transpile::native_app_info();
                write!(out, "Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from({id:?}), Rc::<str>::from({version:?}), Rc::<str>::from({key:?}), Rc::<str>::from({build:?})]))").unwrap();
            }
            // M263: un binario nativo nunca apunta a un dev server… salvo un build con `--devtools`
            // (M309, findings #49): entonces honra `RAY_DEV_FRONTEND_URL` si responde (el runtime
            // decide en ejecución; un release sin devtools sigue devolviendo la cadena vacía).
            "ui_frontend_url" if name.starts_with("__") => {
                out.push_str("Rc::<str>::from(__ray_dev_frontend_url())");
            }
            "args" => {
                out.push_str(
                    "Rc::new(std::cell::RefCell::new(std::env::args().skip(1)\
                     .map(|__a| Rc::<str>::from(__a)).collect::<Vec<Rc<str>>>()))",
                );
            }
            "eprint" => {
                // Uniforme vía RayShow (maneja todo tipo, incl. structs/arreglos/genéricos). Sin
                // buffering (a diferencia de `print`, ver más abajo): stderr es tpicamente para
                // errores, baja frecuencia, y se espera visible de inmediato. Va por `__ray_eprint`
                // (no `eprintln!`): un stderr cerrado sigue la convención Unix (exit 141), no un
                // pánico de Rust — el gemelo del writer de stdout.
                if matches!(self.type_of(eff[0])?, Type::Fn(_, _)) {
                    out.push_str("__ray_eprint(\"<fn>\".to_string())"); // una función se muestra como <fn>
                } else {
                    out.push_str("__ray_eprint(");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(".ray_show())");
                }
            }
            "print" => {
                // M96f: bufferizado (ver `__ray_buffered_print`/`__ray_flush_prints`, emitidos siempre
                // en el preámbulo) — bajo impresión concurrente intensiva (p. ej. `log_requests()`),
                // el lock global de `Stdout` en CADA `println!` era el mayor cuello de contención
                // medido (docs/investigacion-p99-framework-web.md §12).
                if matches!(self.type_of(eff[0])?, Type::Fn(_, _)) {
                    out.push_str("__ray_buffered_print(\"<fn>\".to_string())");
                } else {
                    out.push_str("__ray_buffered_print(");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(".ray_show())");
                }
            }
            // UDP: primitivos `__udp_*` (los llaman los wrappers de raylang de udp.ray). Devuelven arreglos
            // etiquetados; recv_from es un arreglo de bytes. Activan `needs_net` (registro de handles).
            "udp_bind" => {
                self.needs_net = true;
                out.push_str("__ray_udp_bind(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "udp_send_to" => {
                self.needs_net = true;
                out.push_str("__ray_udp_send_to(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[3])?;
                out.push(')');
            }
            "udp_recv_from" => {
                self.needs_net = true;
                out.push_str("__ray_udp_recv_from(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // char_code(c) -> int: el code point Unicode del char (paréntesis por el `as`, como bytes[i]).
            "char_code" => {
                out.push('(');
                self.emit_expr(out, eff[0])?;
                out.push_str(" as u32 as i64)");
            }
            // ray-surf #532: __char_is(c, kind) -> bool; las mismas tablas que `builtins::char_is`.
            "char_is" if name.starts_with("__") => {
                out.push_str("{ let __c: char = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; match ");
                self.emit_str_ref(out, eff[1])?;
                out.push_str(" { \"digit\" => __c.is_ascii_digit(), \"alphabetic\" => __c.is_alphabetic(), \"alphanumeric\" => __c.is_alphanumeric(), \"whitespace\" => __c.is_whitespace(), \"uppercase\" => __c.is_uppercase(), \"lowercase\" => __c.is_lowercase(), _ => false } }");
            }
            // char_from_code(n) -> Option<char>: el char del code point (None si inválido, como la VM).
            "char_from_code" => {
                out.push_str("char::from_u32(");
                self.emit_expr(out, eff[0])?;
                out.push_str(" as u32)");
            }
            // bytes_of([int]) -> bytes: construye bytes de un arreglo de octetos (cada 0–255, `as u8`).
            "bytes_of" => {
                // M345 (R12): `bytes_of([])` — el `Vec::new()` vacío necesita su tipo para que rustc
                // infiera el `*__rt_x as u8`.
                let empty = matches!(&eff[0].kind, ExprKind::ArrayLit(es) if es.is_empty());
                if empty {
                    out.push_str("Rc::<[u8]>::from(Vec::<u8>::new())");
                } else {
                    out.push_str("({ Rc::<[u8]>::from(");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(".borrow().iter().map(|__rt_x| *__rt_x as u8).collect::<Vec<u8>>()) })");
                }
            }
            // M395 (raykv #162): bytes_concat([bytes]) -> bytes — una reserva del total y un memcpy por trozo.
            "bytes_concat" => {
                // `bytes_concat([])`: el `Vec::new()` vacío necesita su tipo (como `bytes_of([])`, M345).
                let empty = matches!(&eff[0].kind, ExprKind::ArrayLit(es) if es.is_empty());
                if empty {
                    out.push_str("Rc::<[u8]>::from(Vec::<u8>::new())");
                } else {
                    out.push_str("{ let __rt_p = ");
                    self.emit_expr(out, eff[0])?;
                    out.push_str("; let __rt_p = __rt_p.borrow(); let mut __rt_v: Vec<u8> = Vec::with_capacity(__rt_p.iter().map(|__rt_x| __rt_x.len()).sum()); for __rt_x in __rt_p.iter() { __rt_v.extend_from_slice(__rt_x); } Rc::<[u8]>::from(__rt_v) }");
                }
            }
            // rayreq #261: chars_to_string([char], i, j) -> string — el tramo [i, j) con clamp, O(j − i).
            "chars_to_string" => {
                out.push_str("{ let __rt_c = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_c: std::cell::Ref<Vec<char>> = __rt_c.borrow(); let __rt_n = __rt_c.len() as i64; let __rt_lo = (");
                self.emit_expr(out, eff[1])?;
                out.push_str(").clamp(0, __rt_n); let __rt_hi = (");
                self.emit_expr(out, eff[2])?;
                out.push_str(").clamp(__rt_lo, __rt_n); Rc::<str>::from(__rt_c[__rt_lo as usize..__rt_hi as usize].iter().collect::<String>()) }");
            }
            // Más builtins de string (→ métodos de `str`/`String` de Rust, misma semántica que la VM).
            "trim" => {
                out.push_str("Rc::<str>::from(");
                self.emit_expr(out, eff[0])?;
                out.push_str(".trim())");
            }
            // index_of(s, sub) -> Option<int>: índice por carácter de la subcadena (helper del preámbulo).
            // M245: `b.index_of(needle)` / `b.starts_with(prefix)` sobre bytes (mismo nombre que en
            // string: se ramifica por el tipo del receptor, como `contains`).
            "index_of" | "bytes_index_of" if method == "bytes_index_of" || matches!(self.type_of(eff[0])?, Type::Bytes) => {
                out.push_str("{ let __rt_b: &[u8] = &*");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_n: &[u8] = &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(
                    "; if __rt_n.is_empty() { Some(0i64) } else if __rt_n.len() > __rt_b.len() { None } else { \
                     __rt_b.windows(__rt_n.len()).position(|__w| __w == __rt_n).map(|__i| __i as i64) } }",
                );
            }
            "starts_with" | "bytes_starts_with" if method == "bytes_starts_with" || matches!(self.type_of(eff[0])?, Type::Bytes) => {
                out.push_str("(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(").starts_with(&*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "index_of" => {
                // N-D2: `index_of(s.substring(a, b), aguja)` busca sobre el SLICE, sin materializar
                // la subcadena (`after_name` en el patrón de parsing manual copiaba toda la cola).
                if let Some(sub) = self.as_builtin_call(eff[0], "substring") {
                    let needle = eff[1];
                    return self.emit_substring_fused(out, &sub, |t, out, recv| {
                        write!(out, "__ray_index_of({}, ", recv).unwrap();
                        t.emit_str_ref(out, needle)?;
                        out.push(')');
                        Ok(())
                    });
                }
                out.push_str("__ray_index_of(&*");
                self.emit_borrowed(out, eff[0], &[eff[1]])?;
                out.push_str(", ");
                self.emit_str_ref(out, eff[1])?;
                out.push(')');
            }
            // M431: `b.last_index_of(needle)` sobre bytes (método de trait del prelude): la última
            // ventana igual a la aguja; aguja vacía → `Some(len)`, aguja más larga → `None`.
            "last_index_of" if matches!(self.type_of(eff[0]), Ok(Type::Bytes)) => {
                out.push_str("{ let __rt_b: &[u8] = &*");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_n: &[u8] = &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(
                    "; if __rt_n.is_empty() { Some(__rt_b.len() as i64) } else if __rt_n.len() > __rt_b.len() { None } else { \
                     __rt_b.windows(__rt_n.len()).rposition(|__w| __w == __rt_n).map(|__i| __i as i64) } }",
                );
            }
            // M431: la ÚLTIMA ocurrencia (helper del preámbulo, rfind en ASCII); misma forma que index_of.
            "last_index_of" => {
                out.push_str("__ray_last_index_of(&*");
                self.emit_borrowed(out, eff[0], &[eff[1]])?;
                out.push_str(", ");
                self.emit_str_ref(out, eff[1])?;
                out.push(')');
            }
            // ray-surf #532: sobre un `char` da un `char`: su mayúscula/minúscula si es UN carácter
            // (la de `ß` son dos: se queda como está), igual que el impl del prelude en la VM.
            "to_upper" | "to_lower" if name.starts_with("char#") => {
                let m = if method == "to_upper" { "to_uppercase" } else { "to_lowercase" };
                out.push_str("{ let __c: char = ");
                self.emit_expr(out, eff[0])?;
                write!(out, "; let mut __i = __c.{}(); match (__i.next(), __i.next()) {{ (Some(__u), None) => __u, _ => __c }} }}", m).unwrap();
            }
            "to_upper" | "to_lower" => {
                let m = if method == "to_upper" { "to_uppercase" } else { "to_lowercase" };
                out.push_str("Rc::<str>::from(");
                self.emit_expr(out, eff[0])?;
                write!(out, ".{}())", m).unwrap();
            }
            "starts_with" | "ends_with" => {
                self.emit_expr(out, eff[0])?;
                write!(out, ".{}(", method).unwrap();
                self.emit_str_ref(out, eff[1])?;
                out.push(')');
            }
            // repeat(s, n): n<=0 → "" (como la VM).
            "repeat" => {
                out.push_str("{ let __rt_n = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; if __rt_n <= 0 { Rc::<str>::from(\"\") } else { Rc::<str>::from(");
                self.emit_expr(out, eff[0])?;
                out.push_str(".repeat(__rt_n as usize)) } }");
            }
            "replace" => {
                out.push_str("Rc::<str>::from(");
                self.emit_expr(out, eff[0])?;
                out.push_str(".replace(&*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[2])?;
                out.push_str("))");
            }
            // substring(s, i, j): corte por CARÁCTER con clamp (nunca falla), como la VM.
            "substring" => {
                out.push_str("__ray_substring(&");
                self.emit_borrowed(out, eff[0], &[eff[1], eff[2]])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            // to_string(x) → Rc<str>. Vía show_expr (maneja struct→borrow, arreglo→[…], escalar/enum).
            "to_string" => {
                out.push_str("Rc::<str>::from(");
                self.emit_expr(out, eff[0])?;
                out.push_str(".ray_show())");
            }
            // len(x) → i64. String: nº de CARACTERES; arreglo/map: nº de elementos (vía borrow()).
            "len" => {
                match self.type_of(eff[0])? {
                    Type::Array(_) | Type::Map(_, _) => {
                        // En un BLOQUE: el guard del `.borrow()` es un temporal, y suelto viviría
                        // hasta el final de la sentencia — `xs.len() + grow(xs)` moría con «RefCell
                        // already borrowed» si `grow` hacía push (la VM lo permite). Con edition
                        // 2024 los temporales de la expresión de cola mueren al cerrar el bloque.
                        out.push_str("({ ");
                        // M391: `C.len()` de un const arreglo de escalares lee el compartido.
                        if !self.emit_shared_const(out, eff[0]) {
                            self.emit_borrowed(out, eff[0], &[])?;
                        }
                        out.push_str(".borrow().len() as i64 })");
                    }
                    // string: `len` cuenta CARACTERES, no octetos — clave con UTF-8 multibyte (`más`, `ñ`).
                    // Fast-path ASCII (H19, como la VM en vm.rs:960): para un string ASCII, nº de octetos ==
                    // nº de chars → `.len()` (escaneo `is_ascii` con SIMD) es mucho más rápido que
                    // `.chars().count()` (decodifica char a char). Cierra la brecha O(n²) de `while i < s.len()`.
                    // M223: la longitud sale de la caché por cadena (`__ray_char_len`): el escaneo se
                    // paga UNA vez por cadena, no en cada `while i < s.len()`.
                    Type::String => {
                        // M432: `substring(s, i, j).len()` → solo el clamp por carácter, sin cortar ni asignar
                        // (el `name_val` de jsondeserialize solo se medía: 8,5 ms de 90).
                        if let Some(sub) = self.as_builtin_call(eff[0], "substring") {
                            if sub.len() == 3 && matches!(self.type_of(sub[0])?, Type::String) {
                                out.push_str("__ray_substring_len(&");
                                self.emit_expr(out, sub[0])?;
                                out.push_str(", ");
                                self.emit_expr(out, sub[1])?;
                                out.push_str(", ");
                                self.emit_expr(out, sub[2])?;
                                out.push(')');
                                return Ok(());
                            }
                        }
                        out.push_str("__ray_char_len(&(");
                        self.emit_borrowed(out, eff[0], &[])?;
                        out.push_str("))");
                    }
                    // bytes: `len` es el nº de octetos → `.len()` es correcto.
                    _ => {
                        out.push('(');
                        self.emit_expr(out, eff[0])?;
                        out.push_str(".len() as i64)");
                    }
                }
            }
            // push(a, v) → a.borrow_mut().push(v) (muta en el sitio, devuelve unit).
            "push" => {
                // Orden de la VM: arreglo, luego valor. Ambos a temporales ANTES del borrow_mut: si el
                // valor lee del MISMO arreglo (p. ej. `w.push(w[i] + w[j])`, típico en cripto), evita el
                // doble borrow del RefCell (panic). El receptor también se iza por si borrowea.
                // Receptor = variable local (no celda, sin préstamo izado): leerla no tiene efectos,
                // así que se presta directamente, sin clonar el `Rc` (un sube-y-baja del contador
                // por elemento añadido).
                if let ExprKind::Ident(name) = &eff[0].kind
                    && !self.is_cell(name)
                    && matches!(self.lookup(name), Some(Type::Array(_)))
                    && !self.hoisted_borrows.contains_key(name)
                    // El orden de la VM es arreglo y LUEGO valor: un valor con un bloque dentro
                    // puede reasignar la variable (`xs.push({ xs = [9]; 2 })`) y el elemento iría
                    // al arreglo nuevo (revisión previa a 1.27.96).
                    && !has_inline_block(eff[1])
                {
                    out.push_str("{ let __rt_v = ");
                    self.emit_expr(out, eff[1])?;
                    write!(out, "; {}.borrow_mut().push(__rt_v); }}", mangle(name)).unwrap();
                    return Ok(());
                }
                out.push_str("{ let __rt_arr = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_v = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; __rt_arr.borrow_mut().push(__rt_v); }");
            }
            // chars(s) → [char]: los caracteres del string como arreglo.
            "chars" => {
                out.push_str("Rc::new(std::cell::RefCell::new(");
                self.emit_expr(out, eff[0])?;
                out.push_str(".chars().collect::<Vec<char>>()))");
            }
            // V2: `__concat(a, b, …)` (el checker aplana ahí las cadenas de `+` de strings y la
            // interpolación) → el MISMO `format!` único de `emit_concat` (los operandos llegan ya
            // aplanados; `to_string(x)` se inlinea como `{}`). Antes de V2 este aplanado lo hacía
            // el propio transpilador sobre la cadena de `Add` (`flatten_concat`, que sigue para
            // los `+` no registrados).
            // (el `match` es sobre `method`, que recorta el prefijo `__` → "concat")
            "concat" => {
                self.emit_concat(out, &eff)?;
            }
            // D3: formas fusionadas de `<wrapper>(…).unwrap_or(d)` (las genera el checker). En
            // nativo el Option ya era barato, pero la forma fusionada llega como builtin propio.
            "index_of_or" => {
                // N-D2 sobre la forma D3 (`index_of(sub(…), aguja).unwrap_or(d)` fusionada por el checker).
                if let Some(sub) = self.as_builtin_call(eff[0], "substring") {
                    let (needle, default) = (eff[1], eff[2]);
                    return self.emit_substring_fused(out, &sub, |t, out, recv| {
                        write!(out, "__ray_index_of({}, ", recv).unwrap();
                        t.emit_str_ref(out, needle)?;
                        out.push_str(").unwrap_or(");
                        t.emit_expr(out, default)?;
                        out.push(')');
                        Ok(())
                    });
                }
                out.push_str("__ray_index_of(&");
                self.emit_borrowed(out, eff[0], &[eff[1]])?;
                out.push_str(", ");
                self.emit_str_ref(out, eff[1])?;
                out.push_str(").unwrap_or(");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            // M431: forma fusionada de `last_index_of(…).unwrap_or(d)`.
            "last_index_of_or" => {
                out.push_str("__ray_last_index_of(&");
                self.emit_borrowed(out, eff[0], &[eff[1]])?;
                out.push_str(", ");
                self.emit_str_ref(out, eff[1])?;
                out.push_str(").unwrap_or(");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "parse_int_or" => {
                // N-D1 sobre la forma D3.
                if let Some(sub) = self.as_builtin_call(eff[0], "substring") {
                    let default = eff[1];
                    return self.emit_substring_fused(out, &sub, |t, out, recv| {
                        write!(out, "({}).trim().parse::<i64>().unwrap_or(", recv).unwrap();
                        t.emit_expr(out, default)?;
                        out.push(')');
                        Ok(())
                    });
                }
                out.push('(');
                self.emit_expr(out, eff[0])?;
                out.push_str(".trim().parse::<i64>().unwrap_or(");
                self.emit_expr(out, eff[1])?;
                out.push_str("))");
            }
            // split(s, sep) → [string]; join(a, sep) → string (helpers del preámbulo generado).
            "split" => {
                out.push_str("__ray_split(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // join(t) → t.join() (Task, structured concurrency); join(arr, sep) → __ray_join (string). El
            // `join` es ad-hoc: se distingue por el tipo del primer arg (Task vs arreglo).
            // (M345: sin `?` — `join([], ",")` no tipa su `[]` y aun así es el `join` de strings.)
            "join" if matches!(self.type_of(eff[0]), Ok(Type::Task(_))) => {
                // t.join() da la repr SEND; se convierte de vuelta a la del programa (string/bytes → Rc;
                // compuestos → desde el árbol __RaySend, N5a).
                let elem = match self.type_of(eff[0])? {
                    Type::Task(t) => (*t).clone(),
                    _ => unreachable!("guard garantiza Task"),
                };
                if send_is_tree(&elem) {
                    let mut tmp = String::new();
                    self.emit_expr(&mut tmp, eff[0])?;
                    let conv = self.from_send_expr(&elem, &format!("({tmp}).join()"))?;
                    out.push_str(&conv);
                    return Ok(());
                }
                let (pre, post): (&str, &str) = match normalize_type(&elem) {
                    Type::String => ("Rc::<str>::from(&*", ")"),
                    Type::Bytes => ("Rc::<[u8]>::from(&*", ")"),
                    _ => ("", ""),
                };
                out.push_str(pre);
                self.emit_expr(out, eff[0])?;
                out.push_str(".join()");
                out.push_str(post);
            }
            // try_join(t) → Result<T, string> (H21-N2): une SIN re-lanzar — el fallo de la tarea como
            // VALOR (M56.5). Sobre `wait()` (N1); el Ok se convierte de la repr Send a la del programa,
            // como `join`.
            "try_join" if matches!(self.type_of(eff[0])?, Type::Task(_)) => {
                let elem = match self.type_of(eff[0])? {
                    Type::Task(t) => (*t).clone(),
                    _ => unreachable!("guard garantiza Task"),
                };
                let okconv = if send_is_tree(&elem) {
                    self.from_send_expr(&elem, "__rt_v")?
                } else {
                    match normalize_type(&elem) {
                        Type::String => "Rc::<str>::from(&*__rt_v)".to_string(),
                        Type::Bytes => "Rc::<[u8]>::from(&*__rt_v)".to_string(),
                        _ => "__rt_v".to_string(),
                    }
                };
                out.push_str("match (");
                self.emit_expr(out, eff[0])?;
                write!(out, ").wait_consume() {{ Ok(__rt_v) => Ok({}), Err(__rt_m) => Err(Rc::<str>::from(__rt_m)) }}", okconv).unwrap();
            }
            // M97.2: __try_call(f) → [string] (el primitivo del prelude): [] si `f` volvió bien,
            // [msg] si falló. En nativo es `catch_unwind` en el MISMO hilo — sin `spawn`, que es
            // justo el punto (docs/investigacion-p999-webserver-nativo.md). `__ray_rt_err` ya
            // panica con el payload `__RayErr`, así que no hay nada que cambiar en el lado del
            // error: solo hay que interceptar el unwind antes de que llegue al `main`.
            // `AssertUnwindSafe` es la misma decisión que ya toma el `catch_unwind` de `main`, y el
            // sharp edge (recuperar con estado a medio mutar) está documentado en el prelude.
            // Los paréntesis alrededor del argumento NO son decorativos: una closure emite como un
            // BLOQUE que produce un `Rc<dyn Fn() -> ()>` (`{ let x = x.clone(); Rc::new(move || …) }`),
            // y `bloque()` no es una llamada válida en Rust — hace falta `(bloque)()`.
            // La guarda sobre el nombre COMPLETO es necesaria: `method` ya viene con el prefijo `__`
            // recortado, así que sin ella este brazo taparía también al envoltorio `try_call` del
            // prelude — y ese sí queremos que transpile como raylang normal (es quien arma el
            // `Result`), no que lo reimplemente el backend.
            "try_call" if name == "__try_call" => {
                out.push_str("__ray_try_call(|| (");
                self.emit_expr(out, eff[0])?;
                out.push_str(")())");
            }
            // std/io (M107.1): stdout sin salto va por el CANAL del escritor de M96f
            // (`__ray_stdout_write`, sin '\n'): escribir directo a `std::io::stdout` rompería el
            // orden respecto a `print` (asíncrono). stderr sí escribe directo (como `eprintln!`).
            // El primitivo devuelve el arreglo etiquetado ["ok"]/["err", msg] del contrato de la VM;
            // por el canal el envío no falla (los errores del writer se tragan, como en `print`) →
            // siempre ["ok"]. Guardas por el nombre crudo: solo interceptan el PRIMITIVO `__…`.
            "stdout_write" if name.starts_with("__") => {
                out.push_str("{ __ray_stdout_write((&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(").as_bytes().to_vec()); Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\")])) }");
            }
            "stdout_write_bytes" if name.starts_with("__") => {
                out.push_str("{ __ray_stdout_write((&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(").to_vec()); Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\")])) }");
            }
            "stdout_flush" if name.starts_with("__") => {
                out.push_str(
                    "{ __ray_flush_prints(); Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\")])) }",
                );
            }
            "stderr_write" if name.starts_with("__") => {
                out.push_str("{ use std::io::Write; match std::io::stderr().lock().write_all((&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(
                    ").as_bytes()) { Ok(()) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\")])), \
                     Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(__rt_e.to_string())])) } }",
                );
            }
            // std/io (M107.2): lectura de stdin por bytes (runtime `__ray_stdin_*`, ver runtime.rs).
            // El primitivo produce el arreglo etiquetado del contrato de la VM ([bytes]).
            "stdin_read" if name.starts_with("__") && eff.len() == 1 => {
                self.needs_stdin = true;
                out.push_str("{ let __rt_b = __ray_stdin_read(");
                self.emit_expr(out, eff[0])?;
                out.push_str("); Rc::new(std::cell::RefCell::new(if __rt_b.is_empty() { Vec::<Rc<[u8]>>::new() } else { vec![Rc::<[u8]>::from(__rt_b)] })) }");
            }
            "stdin_read_timeout" if name.starts_with("__") => {
                self.needs_stdin = true;
                out.push_str("{ let __rt_r = __ray_stdin_read_timeout(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str("); Rc::new(std::cell::RefCell::new(match __rt_r { \
                     None => vec![Rc::<[u8]>::from(&b\"timeout\"[..])], \
                     Some(__rt_b) if __rt_b.is_empty() => vec![Rc::<[u8]>::from(&b\"eof\"[..])], \
                     Some(__rt_b) => vec![Rc::<[u8]>::from(&b\"data\"[..]), Rc::<[u8]>::from(__rt_b)] })) }");
            }
            // M357 (raylb L1): una señal extra por `signals()` (runtime `__ray_signal_listen`).
            "signal_listen" if name.starts_with("__") => {
                self.needs_concurrency = true;
                self.needs_signals = true;
                out.push_str("__ray_signal_listen(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // std/term (M107.3): terminal (runtime `__ray_term_*`, ver runtime.rs).
            "term_is_tty" if name.starts_with("__") => {
                self.needs_term = true;
                out.push_str("__ray_term_is_tty(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "term_size_px" if name.starts_with("__") => {
                self.needs_term = true;
                out.push_str("Rc::new(std::cell::RefCell::new(match __ray_term_size_px() { Some((w, h)) => vec![w, h], None => Vec::new() }))");
            }
            "term_size" if name.starts_with("__") => {
                self.needs_term = true;
                out.push_str("Rc::new(std::cell::RefCell::new(match __ray_term_size() { Some((c, r)) => vec![c, r], None => Vec::new() }))");
            }
            "term_raw_on" | "term_raw_off" if name.starts_with("__") => {
                self.needs_term = true;
                let on = if method == "term_raw_on" { "true" } else { "false" };
                write!(out, "Rc::new(std::cell::RefCell::new(match __ray_term_raw({on}) {{ \
                     Ok(()) => vec![Rc::<str>::from(\"ok\")], \
                     Err(__rt_e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(__rt_e)] }}))").unwrap();
            }
            // __task_failed(t) → [string] (el primitivo del prelude): [] si acabó bien, [msg] si falló.
            // El wrapper try_join se intercepta arriba; esto cubre un uso directo del primitivo.
            "__task_failed" => {
                out.push_str("Rc::new(std::cell::RefCell::new(match (");
                self.emit_expr(out, eff[0])?;
                out.push_str(").wait_failed() { None => Vec::<Rc<str>>::new(), Some(__rt_m) => vec![Rc::<str>::from(__rt_m)] }))");
            }
            "join" => {
                out.push_str("__ray_join(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // --- Map ---
            // H4 (la clase completa): igual que en las asignaciones indexadas, la clave/valor/delta
            // pueden LEER el mismo map (`m.insert(k, m.get_or(k,0)+1)`) → van a temporales `__rt_*`
            // ANTES del borrow_mut, en el orden de la VM (map, clave, valor), o el RefCell panica
            // donde la VM funciona.
            "insert" => {
                // devuelve unit → bloque con `;` (HashMap::insert de Rust devuelve Option).
                out.push_str("{ let __rt_m = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_k = ");
                { let kty = self.map_key_ty(eff[0]); self.emit_map_key(out, eff[1], kty.as_ref())?; }
                out.push_str("; let __rt_v = ");
                self.emit_expr(out, eff[2])?;
                out.push_str("; __rt_m.borrow_mut().insert(__rt_k, __rt_v); }");
            }
            // M445 (pepa #323): clear(m) → vacía en el sitio (unit, como `insert`).
            "clear" => {
                out.push_str("{ let __rt_m = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; __rt_m.borrow_mut().clear(); }");
            }
            // add_to(m, k, delta): `*m.entry(k).or_insert(0) += delta` (upsert acumulativo, como la VM).
            "add_to" => {
                let zero = match self.type_of(eff[0])? {
                    Type::Map(_, v) if matches!(*v, Type::Float) => "0.0",
                    _ => "0i64",
                };
                // PERFORMANCE §39: la clave es un trozo prestado de un `split` (`str_slices`): se busca
                // por `&str` y solo se crea el `Rc<str>` si la clave es nueva.
                if let ExprKind::Ident(n) = &eff[1].kind
                    && self.str_slices.contains(n)
                {
                    out.push_str("{ let __rt_m = ");
                    self.emit_expr(out, eff[0])?;
                    out.push_str("; let __rt_d = ");
                    self.emit_expr(out, eff[2])?;
                    let k = mangle(n);
                    write!(out, "; let mut __rt_g = __rt_m.borrow_mut(); if let Some(__rt_v) = __rt_g.get_mut({k}) {{ *__rt_v += __rt_d; }} else {{ __rt_g.insert(Rc::<str>::from({k}), __rt_d); }} }}").unwrap();
                    return Ok(());
                }
                out.push_str("{ let __rt_m = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_k = ");
                { let kty = self.map_key_ty(eff[0]); self.emit_map_key(out, eff[1], kty.as_ref())?; }
                out.push_str("; let __rt_d = ");
                self.emit_expr(out, eff[2])?;
                write!(out, "; *__rt_m.borrow_mut().entry(__rt_k).or_insert({}) += __rt_d; }}", zero)
                    .unwrap();
            }
            // get_or(m, k, default) — el del prelude lleva 3 args; un `get_or` con otra aridad no es este
            // builtin → cae al fallback (evita el pánico por `eff[2]` inexistente).
            "get_or" if eff.len() == 3 => {
                // El default se evalúa ANTES de prestar el mapa (orden de la VM: mapa, clave,
                // default, y luego la búsqueda): un default que lo modifica (`m.get_or(k, put(m))`)
                // chocaba con el préstamo vivo — «RefCell already borrowed».
                // Mapa, clave y default se evalúan en ESE orden (el de la VM) a temporales; solo
                // entonces se presta el mapa.
                out.push_str("{ let __rt_m = ");
                self.emit_expr(out, eff[0])?;
                let literal_key = matches!(eff[1].kind, ExprKind::Str(_));
                if !literal_key {
                    out.push_str("; let __rt_k = ");
                    { let kty = self.map_key_ty(eff[0]); self.emit_map_key(out, eff[1], kty.as_ref())?; }
                }
                out.push_str("; let __rt_d = ");
                self.emit_expr(out, eff[2])?;
                out.push_str("; __rt_m.borrow().get(");
                if literal_key {
                    self.emit_map_key_ref(out, eff[0], eff[1])?;
                } else {
                    out.push_str("&__rt_k");
                }
                out.push_str(").cloned().unwrap_or(__rt_d) }");
            }
            // get(m, k) → Option<V> (Rust). Se usa fusionado con `.unwrap_or(d)` (nativo de Option).
            "get" => {
                // El resultado se liga a un temporal: el préstamo del mapa termina AQUÍ y no al
                // final de la sentencia (`m.get(k).unwrap_or(put(m))` moría con «RefCell already
                // borrowed» cuando el default modificaba el mapa; la VM lo permite).
                out.push_str("{ let __rt_g = ");
                self.emit_expr(out, eff[0])?;
                out.push_str(".borrow().get(");
                self.emit_map_key_ref(out, eff[0], eff[1])?;
                out.push_str(").cloned(); __rt_g }");
            }
            // remove(m, k) → Option<V> (quita y devuelve). Fusionado con unwrap_or. La clave se iza
            // antes del borrow_mut (puede leer el mismo map: `m.remove(m.keys()[0])`).
            "remove" => {
                out.push_str("{ let __rt_m = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_k = ");
                { let kty = self.map_key_ty(eff[0]); self.emit_map_key(out, eff[1], kty.as_ref())?; }
                // el resultado se liga a un temporal: el RefMut de una expr de cola sobreviviría
                // a los locales del bloque (E0597).
                out.push_str("; let __rt_r = __rt_m.borrow_mut().remove(&__rt_k); __rt_r }");
            }
            "contains_key" => {
                // En un bloque, como `len`: el préstamo del mapa termina aquí y no al final de la
                // sentencia (`m.contains_key(k) || put(m, k)`).
                out.push_str("({ ");
                self.emit_expr(out, eff[0])?;
                out.push_str(".borrow().contains_key(");
                self.emit_map_key_ref(out, eff[0], eff[1])?;
                out.push_str(") })");
            }
            "keys" => self.emit_map_listing(out, eff[0], "__ray_keys", "__ray_keys_of")?,
            "values" => {
                out.push_str("__ray_values(&");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // "sort_prim" = `__sort_prim` (V5): solo primitivos (checker) → sort INESTABLE (SN1:
            // idéntico observable, sin el buffer n/2 del estable). El `sort` genérico (tipos de
            // usuario, estabilidad observable) sigue en `__ray_sort` estable.
            "sort" => {
                // IDEAS §63: [float] no puede ir por __ray_sort (f64 no es Ord en Rust → E0277 en
                // el build del usuario). Va por __ray_sort_float: el merge del prelude con `<`,
                // byte-idéntico a la VM incluso con NaN.
                // M280 (raystream [21]): sobre un `[T]` GENÉRICO no hay `Ord` de Rust que exigir (la
                // firma emitida no lleva la cota — y no puede: el harness instancia `<T: Ord>` con
                // float). El orden viene del diccionario `T#Ord#less` que la función ya recibe como
                // param oculto (lowering del checker): `__ray_sort_by` ordena estable con él, como
                // el merge del prelude. Sin esto, `import std/sort;` (sort_desc/dedup) tumbaba el
                // build nativo de cualquier programa con E0277 dentro de la stdlib.
                let elem = match self.type_of(eff[0])? {
                    Type::Array(e) => Some(*e),
                    _ => None,
                };
                // (El tipo de un param `a: [T]` llega como `Var` o como `Struct("T")` sin normalizar:
                // un nombre de tipo en ámbito de `tparams` es el mismo caso.)
                let generic_elem = match &elem {
                    Some(Type::Var(v)) => Some(v.clone()),
                    Some(Type::Struct(n, args)) if args.is_empty() && self.tparams.contains(n) => Some(n.clone()),
                    _ => None,
                };
                match generic_elem.map(Type::Var).or(elem) {
                    Some(Type::Var(v)) => {
                        out.push_str("__ray_sort_by(&");
                        self.emit_expr(out, eff[0])?;
                        // Un diccionario monomorfizado (`__D: Fn`) se envuelve en el `Rc<dyn Fn>` que
                        // espera `__ray_sort_by`: una reserva por ordenación, no por comparación.
                        let dict = format!("{v}#Ord#less");
                        if self.dict_params.contains(&dict) {
                            out.push_str(&format!(", &(Rc::new({}.clone()) as Rc<dyn Fn({v}, {v}) -> bool>))", mangle(&dict)));
                        } else {
                            out.push_str(&format!(", &{})", mangle(&dict)));
                        }
                    }
                    Some(Type::Float) => {
                        out.push_str("__ray_sort_float(&");
                        self.emit_expr(out, eff[0])?;
                        out.push(')');
                    }
                    _ => {
                        out.push_str("__ray_sort(&");
                        self.emit_expr(out, eff[0])?;
                        out.push(')');
                    }
                }
            }
            // reverse(a) -> [T]: copia invertida (no muta), como el opcode `Reverse` de la VM.
            "reverse" => {
                // En un bloque (como `len`): el préstamo del original no sobrevive a la expresión.
                out.push_str("({ Rc::new(std::cell::RefCell::new(");
                self.emit_expr(out, eff[0])?;
                out.push_str(".borrow().iter().rev().cloned().collect::<Vec<_>>())) })");
            }
            // pop(a) -> Option<T>: quita el último EN EL SITIO. El envoltorio del prelude (que traduce
            // el `[]`/`[x]` del primitivo `__pop` a Option) no se emite, así que aquí se produce ya el
            // Option de Rust — igual que `index_of`.
            "pop" => {
                out.push_str("(");
                self.emit_borrowed(out, eff[0], &[])?;
                out.push_str(".borrow_mut().pop())");
            }
            // raysql #303: quitar/insertar por índice con los bounds (y el texto) de la indexación. Los
            // operandos se evalúan en el orden del fuente (receptor, índice, valor), como la VM, y el
            // borrow mutable llega después de los tres (el índice puede leer del mismo arreglo).
            "remove_at" | "array_remove_at" => {
                out.push_str("{ let __rt_a = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_i: i64 = ");
                self.emit_expr(out, eff[1])?;
                // IDEAS §123: con la posición de la llamada, como la indexación (y como la VM).
                let at = crate::transpile::position_label(callee.line, callee.col);
                write!(out, "; let __rt_n = __rt_a.borrow().len() as i64; if __rt_i < 0 || __rt_i >= __rt_n {{ __ray_rt_err_at(&format!(\"index {{}} out of range (length {{}})\", __rt_i, __rt_n), {at:?}) }} let __rt_v = __rt_a.borrow_mut().remove(__rt_i as usize); __rt_v }}").unwrap();
            }
            "insert_at" | "array_insert_at" => {
                out.push_str("{ let __rt_a = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_i: i64 = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; let __rt_x = ");
                self.emit_expr(out, eff[2])?;
                let at = crate::transpile::position_label(callee.line, callee.col);
                write!(out, "; let __rt_n = __rt_a.borrow().len() as i64; if __rt_i < 0 || __rt_i > __rt_n {{ __ray_rt_err_at(&format!(\"index {{}} out of range (length {{}})\", __rt_i, __rt_n), {at:?}) }} __rt_a.borrow_mut().insert(__rt_i as usize, __rt_x) }}").unwrap();
            }
            // position(a, x) -> Option<int>: índice de la 1ª ocurrencia. Igualdad estructural con `==`,
            // como `contains`. El valor buscado se iza ANTES del borrow (puede leer del mismo arreglo).
            "position" => {
                out.push_str("{ let __rt_x = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; ");
                self.emit_expr(out, eff[0])?;
                let same = self.elem_equality(eff[0], "position")?;
                write!(out, ".borrow().iter().position(|__e| {same}).map(|__i| __i as i64) }}").unwrap();
            }
            "sort_prim" => {
                out.push_str("__ray_sort_unstable(&");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // parse_int(s) → Rust Option<i64>. Con `.trim()`: la VM trimea (`__parse_int`,
            // vm/mod.rs) y el nativo no lo hacía — bug de paridad cazado con las fusiones N-D
            // (`parse_int(" 42 ")`: VM Some(42), nativo None). `parse_int_or` ya trimeaba.
            "parse_int" => {
                // N-D1: `parse_int(s.substring(a, b))` parsea el SLICE en sitio, sin el Rc<str>.
                if let Some(sub) = self.as_builtin_call(eff[0], "substring") {
                    return self.emit_substring_fused(out, &sub, |_, out, recv| {
                        write!(out, "({}).trim().parse::<i64>().ok()", recv).unwrap();
                        Ok(())
                    });
                }
                out.push('(');
                self.emit_expr(out, eff[0])?;
                out.push_str(".trim().parse::<i64>().ok())");
            }
            "parse_float" => {
                out.push('(');
                self.emit_expr(out, eff[0])?;
                out.push_str(".trim().parse::<f64>().ok())");
            }
            // contains ad-hoc: string → subcadena; bytes → subsecuencia; arreglo → pertenencia (==).
            "contains" => match self.type_of(eff[0])? {
                Type::String => {
                    self.emit_expr(out, eff[0])?;
                    out.push_str(".contains(");
                    self.emit_str_ref(out, eff[1])?;
                    out.push(')');
                }
                Type::Bytes => {
                    out.push_str("{ let __rt_s = ");
                    self.emit_expr(out, eff[1])?;
                    out.push_str("; __rt_s.is_empty() || ");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(".windows(__rt_s.len().max(1)).any(|__w| __w == &*__rt_s) }");
                }
                Type::Array(_) => {
                    out.push_str("{ let __rt_x = ");
                    self.emit_expr(out, eff[1])?;
                    out.push_str("; ");
                    // M391: `C.contains(x)` de un const arreglo de escalares lee el compartido.
                    if !self.emit_shared_const(out, eff[0]) {
                        self.emit_expr(out, eff[0])?;
                    }
                    let same = self.elem_equality(eff[0], "contains")?;
                    write!(out, ".borrow().iter().any(|__e| {same}) }}").unwrap();
                }
                other => return Err(format!("contains on {:?} is not supported", other)),
            },
            // Bytes: to_bytes(s) codifica un string a UTF-8; from_utf8(b) decodifica (Result); sub_bytes
            // corta [i,j) por octeto con clamp (nunca falla). Repr = Rc<[u8]>.
            "to_bytes" => {
                out.push_str("Rc::<[u8]>::from(");
                self.emit_expr(out, eff[0])?;
                out.push_str(".as_bytes())");
            }
            "from_utf8" => {
                out.push_str("(match std::str::from_utf8(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(
                    ") { Ok(__rt_s) => Ok::<Rc<str>, Rc<str>>(Rc::<str>::from(__rt_s)), \
                     Err(__e) => Err(Rc::<str>::from(__e.to_string())) })",
                );
            }
            "sub_bytes" => {
                out.push_str("{ let __rt_b = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_n = __rt_b.len() as i64; let __rt_lo = (");
                self.emit_expr(out, eff[1])?;
                out.push_str(").clamp(0, __rt_n); let __rt_hi = (");
                self.emit_expr(out, eff[2])?;
                out.push_str(").clamp(__rt_lo, __rt_n); Rc::<[u8]>::from(&__rt_b[__rt_lo as usize..__rt_hi as usize]) }");
            }
            // I/O de ENTRADA (no determinista → sin oráculo; probado por subproceso, como tests/io_cli.rs).
            // `input() -> Option<string>`: una línea de stdin, sin '\n'/'\r' finales (como la VM); None en EOF.
            "input" => {
                out.push_str(
                    "{ let mut __rt_s = String::new(); match std::io::stdin().read_line(&mut __rt_s) \
                     { Ok(0) | Err(_) => None, Ok(_) => Some(Rc::<str>::from(__rt_s.trim_end_matches(['\\n', '\\r']))) } }",
                );
            }
            // `env(name) -> Option<string>`: variable de entorno; None si no está (como la VM).
            "env" => {
                out.push_str("std::env::var(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(").ok().map(Rc::<str>::from)");
            }
            // `read_int() -> Option<int>` = input() + parse_int (composición del prelude).
            "read_int" => {
                out.push_str(
                    "{ let mut __rt_s = String::new(); match std::io::stdin().read_line(&mut __rt_s) \
                     { Ok(0) | Err(_) => None, Ok(_) => __rt_s.trim_end_matches(['\\n', '\\r']).parse::<i64>().ok() } }",
                );
            }
            // `close(h) -> int` (builtin pelado, ad-hoc): un handle de archivo (int) → lo quita del registro
            // y devuelve 0 (el caso de canal es concurrencia, fuera del subconjunto).
            // `close` ad-hoc: un CANAL (concurrencia) → `.close()` (unit); un handle de archivo (int) → 0.
            "close" if matches!(self.type_of(eff[0])?, Type::Channel(_)) => {
                self.emit_expr(out, eff[0])?;
                out.push_str(".close()");
            }
            "close" => {
                self.needs_handles = true;
                out.push_str("__ray_close(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // Canales (concurrencia): send(ch, v) → ch.send(v); recv(ch) → ch.recv() (Option<T>).
            // M190: try_send(ch, v) -> bool — envío no bloqueante; misma conversión a repr SEND que `send`.
            "try_send" => {
                self.needs_concurrency = true;
                let elem = match self.type_of(eff[0])? {
                    Type::Channel(t) => (*t).clone(),
                    other => return Err(format!("try_send on {:?} is not supported", other)),
                };
                self.emit_expr(out, eff[0])?;
                out.push_str(".try_send(");
                self.emit_to_send(out, eff[1], &elem)?;
                out.push(')');
            }
            "send" => {
                // El valor se convierte a la repr SEND del canal (string/bytes → Arc; primitivos igual).
                let elem = match self.type_of(eff[0])? {
                    Type::Channel(t) => (*t).clone(),
                    other => return Err(format!("send on {:?} is not supported", other)),
                };
                self.emit_expr(out, eff[0])?;
                out.push_str(".send(");
                self.emit_to_send(out, eff[1], &elem)?;
                out.push(')');
            }
            "recv" => {
                // recv devuelve Option<repr-send>; se convierte de vuelta a la repr del programa (Rc).
                let elem = match self.type_of(eff[0])? {
                    Type::Channel(t) => (*t).clone(),
                    other => return Err(format!("recv on {:?} is not supported", other)),
                };
                self.emit_expr(out, eff[0])?;
                out.push_str(".recv()");
                if send_is_tree(&elem) {
                    let inner = self.from_send_expr(&elem, "__rt_x")?;
                    write!(out, ".map(|__rt_x| {})", inner).unwrap();
                } else {
                    out.push_str(from_send_map(&elem));
                }
            }
            // M116: try_recv(ch) -> Received<T> — recepción no bloqueante. Mapea el __TryRecv interno
            // (payload en repr SEND) al enum del prelude Received (repr programa): la rama Got convierte
            // el payload igual que recv; Empty/Closed infieren T de la rama Got.
            "try_recv" => {
                self.needs_concurrency = true;
                let elem = match self.type_of(eff[0])? {
                    Type::Channel(t) => (*t).clone(),
                    other => return Err(format!("try_recv on {:?} is not supported", other)),
                };
                out.push_str("{ match ");
                self.emit_expr(out, eff[0])?;
                out.push_str(".try_recv() { __TryRecv::Got(__rt_x) => Rc::new(Received::Got(");
                if send_is_tree(&elem) {
                    out.push_str(&self.from_send_expr(&elem, "__rt_x")?);
                } else {
                    match normalize_type(&elem) {
                        Type::String => out.push_str("Rc::<str>::from(&*__rt_x)"),
                        Type::Bytes => out.push_str("Rc::<[u8]>::from(&*__rt_x)"),
                        _ => out.push_str("__rt_x"),
                    }
                }
                out.push_str(")), __TryRecv::Empty => Rc::new(Received::Empty), __TryRecv::Closed => Rc::new(Received::Closed) } }");
            }
            // signals() -> Channel<int>: canal de señales del SO (SIGTERM/SIGINT), singleton (self-pipe).
            "signals" => {
                self.needs_concurrency = true;
                self.needs_signals = true;
                out.push_str("__ray_signals()");
            }
            "worker_id" => {
                self.needs_concurrency = true;
                out.push_str("__ray_worker_id()");
            }
            "worker_count" => {
                self.needs_concurrency = true;
                out.push_str("__ray_worker_count()");
            }
            // select([chs]) -> int: índice del primer canal listo para recibir (poll del índice menor).
            "select" => {
                self.needs_concurrency = true;
                out.push_str("__ray_select(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(".borrow()[..])");
            }
            // M116.1: select_timeout([chs], ms) -> Option<int>. -1 del helper → None; índice → Some(i).
            "select_timeout" => {
                self.needs_concurrency = true;
                out.push_str("{ let __st_i = __ray_select_timeout(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(".borrow()[..], ");
                self.emit_expr(out, eff[1])?;
                out.push_str("); if __st_i < 0 { None } else { Some(__st_i) } }");
            }
            // spawn(f) → __ray_spawn(move || {...}) → Task<T> (estado compartido, registrado en el scope
            // activo). scope(f) → __ray_scope(move || {...}): corre el cuerpo y une las tareas de dentro. `f`
            // es una función anónima literal `fn(){}` (captura valores Send, p. ej. canales) O el NOMBRE de
            // una función de nivel superior de aridad 0 (`spawn(worker)` → `move || worker()`; sin captura).
            "spawn" | "spawn_isolated" | "spawn_local" | "scope" => {
                self.needs_concurrency = true;
                let is_spawn = method != "scope"; // M296: spawn_isolated se emite como spawn
                let named: Option<String> = match &eff[0].kind {
                    ExprKind::Func(_) => None,
                    ExprKind::Ident(n) if self.funcs.contains_key(n) => {
                        if !self.funcs[n].params.is_empty() {
                            return Err(format!("{} of a function with parameters ('{}')", method, n));
                        }
                        Some(n.clone())
                    }
                    _ => {
                        return Err(format!(
                            "{} only accepts a literal anonymous function or a function name",
                            method
                        ))
                    }
                };
                let ret = match &eff[0].kind {
                    ExprKind::Func(fnexpr) => normalize_type(&fnexpr.return_type),
                    _ => normalize_type(&self.funcs[named.as_ref().unwrap()].ret),
                };
                out.push_str("{ ");
                // El literal captura por `move` los canales/Tasks del ámbito (el CONDUCTO compartido →
                // se CLONAN antes; el closure mueve un clon, el original sigue). Una fn nombrada es
                // top-level y no captura nada.
                let mut captures: Vec<(String, Type, bool)> = Vec::new();
                let mut rebuilds: Vec<(String, FnLet)> = Vec::new();
                if named.is_none() {
                    for name in self.in_scope_channels() {
                        write!(out, "let {n} = {n}.clone(); ", n = mangle(&name)).unwrap();
                    }
                    // H21-N5b (solo spawn: cruza de hilo): las demás capturas de HEAP se convierten a
                    // la repr Send FUERA (deep copy) y se reconstruyen DENTRO — la semántica de heap
                    // aislado de la VM (M38): la mutación no se comparte; los canales son el conducto.
                    if is_spawn {
                        let mut fn_clones: Vec<String> = Vec::new();
                        if let ExprKind::Func(fnexpr) = &eff[0].kind {
                            let (caps, cls, rebuilt) = self.spawn_captures(&fnexpr.body)?;
                            captures = caps;
                            fn_clones = cls;
                            rebuilds = rebuilt;
                        }
                        for n in &fn_clones {
                            write!(out, "let {n} = {n}.clone(); ", n = mangle(n)).unwrap();
                        }
                        for (i, (name, ty, is_cell)) in captures.iter().enumerate() {
                            let src = if *is_cell {
                                format!("{}.borrow().clone()", mangle(name))
                            } else {
                                format!("{}.clone()", mangle(name))
                            };
                            let conv = self.to_send_expr(ty, &src)?;
                            write!(out, "let __snd_{i} = {conv}; ").unwrap();
                        }
                    }
                }
                let runtime = match method {
                    "spawn" => "__ray_spawn",
                    "spawn_isolated" => "__ray_spawn_isolated",
                    "spawn_local" => "__ray_spawn_local",
                    // M357: un scope cuyo cuerpo devuelve `Result` mata a sus procesos hijos si sale por `Err`.
                    _ if matches!(&ret, Type::Enum(n, _) | Type::Struct(n, _) if n == "Result") => "__ray_scope_res",
                    _ => "__ray_scope",
                };
                if is_spawn {
                    write!(out, "{}(move || ", runtime).unwrap();
                } else if matches!(&eff[0].kind, ExprKind::Func(_)) {
                    // M356 (raylb L16/L17): `scope` corre su cuerpo EN LÍNEA, en el hilo actual: el
                    // cierre no necesita `move` (movía las capturas y el código de después ya no podía
                    // usarlas, E0382) y declara su retorno (un `?` dentro dejaba el tipo de error sin
                    // inferir, E0282, salvo que el `let` de fuera lo anotara).
                    write!(out, "{}(|| -> {} ", runtime, rust_ty(&ret, &self.enums, &self.tparams)?).unwrap();
                } else {
                    write!(out, "{}(|| ", runtime).unwrap();
                }
                let inner_block = !captures.is_empty() || !rebuilds.is_empty();
                if inner_block {
                    out.push_str("{ ");
                    for (i, (name, ty, is_cell)) in captures.iter().enumerate() {
                        let conv = self.from_send_expr(ty, &format!("__snd_{i}"))?;
                        if *is_cell {
                            // la var era una CELDA (mutable capturada): se reconstruye como celda local
                            // — la mutación queda AISLADA en la tarea, como en la VM.
                            write!(out, "let {} = Rc::new(std::cell::RefCell::new({conv})); ", mangle(name)).unwrap();
                        } else {
                            write!(out, "let {} = {conv}; ", mangle(name)).unwrap();
                        }
                    }
                    self.emit_fn_rebuilds(out, &rebuilds)?;
                }
                // spawn: el closure corre en OTRO hilo → devuelve la repr SEND (string/bytes → Arc;
                // compuestos → __RaySend); el cuerpo produce la repr del programa, se envuelve. scope
                // corre en el hilo actual → sin conversión.
                let wrap = if is_spawn { ret } else { Type::Unit };
                // El cuerpo del literal se emite AQUÍ (no por `emit_fn_expr`), así que hay que
                // registrar sus celdas a mano: una `var` declarada DENTRO del cuerpo y capturada por
                // una closure aún más interna necesita `Rc<RefCell<_>>`, o el `Rc<closure>` que la
                // envuelve intenta mutar a través de un `Rc` (E0596). Va después de
                // `spawn_captures`, que clasifica las capturas con las celdas del ámbito de FUERA.
                let body_cells = match &eff[0].kind {
                    ExprKind::Func(fnexpr) => self.enter_cells(&fnexpr.body),
                    _ => Vec::new(),
                };
                // IDEAS §68: el cuerpo LITERAL se emite como closure inmediatamente invocado
                // `(|| { … })()` — un `return` del usuario retorna de ESA frontera con el tipo
                // raylang, y la conversión Send se aplica al resultado. Sin la frontera, `return;`
                // fija `()` como retorno del closure de hilo y choca con la cola `__RaySend::U`
                // (E0308); lo mismo pasaba con `return s;` (Rc<str>) frente a la cola Arc<str>.
                if send_is_tree(&wrap) && is_spawn {
                    let mut tmp = String::new();
                    match &eff[0].kind {
                        ExprKind::Func(fnexpr) => {
                            tmp.push_str("(|| ");
                            self.emit_block(&mut tmp, &fnexpr.body)?;
                            tmp.push_str(")()");
                        }
                        _ => write!(tmp, "{}()", mangle(named.as_ref().unwrap())).unwrap(),
                    }
                    let conv = self.to_send_expr(&wrap, "__rt_r")?;
                    write!(out, "{{ let __rt_r = {tmp}; {conv} }}").unwrap();
                } else {
                    let (pre, suf) = match wrap {
                        Type::String => ("std::sync::Arc::<str>::from(&*", ")"),
                        Type::Bytes => ("std::sync::Arc::<[u8]>::from(&*", ")"),
                        _ => ("", ""),
                    };
                    out.push_str(pre);
                    let iife = !pre.is_empty() && matches!(&eff[0].kind, ExprKind::Func(_));
                    if iife {
                        out.push_str("(|| ");
                    }
                    match &eff[0].kind {
                        ExprKind::Func(fnexpr) => self.emit_block(out, &fnexpr.body)?,
                        _ => write!(out, "{}()", mangle(named.as_ref().unwrap())).unwrap(),
                    }
                    if iife {
                        out.push_str(")()");
                    }
                    out.push_str(suf);
                }
                self.exit_cells(body_cells);
                if inner_block {
                    out.push_str(" }");
                }
                out.push_str(") }");
            }
            "unwrap_or" => {
                self.emit_expr(out, eff[0])?;
                out.push_str(".unwrap_or(");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // rayblob #281: `Result::unwrap` de Rust exige `E: Debug` (un struct de usuario no lo
            // deriva) y su panic no es el de la VM; se emite el camino de error con el MISMO mensaje
            // que el prelude (`expect("unwrap of …")`), sin pedirle nada al tipo del error.
            "unwrap" => {
                self.emit_expr(out, eff[0])?;
                match self.type_of(eff[0]) {
                    Ok(Type::Enum(n, _)) if n == "Result" => out.push_str(".unwrap_or_else(|_| __ray_rt_err(\"unwrap of a Result.Err\"))"),
                    Ok(Type::Enum(n, _)) if n == "Option" => out.push_str(".unwrap_or_else(|| __ray_rt_err(\"unwrap of an Option.None\"))"),
                    _ => out.push_str(".unwrap()"),
                }
            }
            // `.less()` (Ord) → `<` nativo. `.eq()`/`.show()` NO se interceptan: fluyen como llamada normal
            // al impl (`Tipo#eq`/`Tipo#show`, que se emiten) o al diccionario del bound — así un `impl Show`
            // CUSTOM (p. ej. `Vec2`) se respeta, mientras `print`/`to_string` siguen con el render default.
            "less" if name.contains('#') => {
                out.push('(');
                self.emit_expr(out, eff[0])?;
                out.push_str(" < ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // H6: panic/assert abortan como la VM — `runtime error: <msg>` + exit 70 (antes: panic de
            // Rust, texto distinto y exit 101).
            // raybus #297: `panic`/`assert*` llevan la posición del usuario (`módulo:L:C`), rotulada en
            // tiempo de transpilación con las bandas del loader — es lo que `ray test` muestra en la VM
            // y lo que faltaba en `ray test --native` para saber QUÉ assert falló.
            "panic" => {
                let at = crate::transpile::position_label(callee.line, callee.col);
                out.push_str("__ray_rt_err_at(&*(");
                self.emit_expr(out, eff[0])?;
                write!(out, "), {:?})", at).unwrap();
            }
            // M130: exit(code) — termina el proceso (flushea salida); diverge como panic.
            "exit" => {
                out.push_str("__ray_exit(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // Aserciones (prelude): mismos MENSAJES que los cuerpos de src/prelude.ray (que la VM ejecuta).
            "assert" => {
                let at = crate::transpile::position_label(callee.line, callee.col);
                out.push_str("if !(");
                self.emit_expr(out, eff[0])?;
                write!(out, ") {{ __ray_rt_err_at(\"assertion failed\", {:?}) }}", at).unwrap();
            }
            // raydata #206: sobre un tipo de usuario, `assert_eq` compara con su `impl Eq` y muestra con
            // su `impl Show` — los diccionarios que el lowering añade como args 3 y 4 — como la VM
            // (el `==` de Rust es el estructural derivado).
            "assert_eq"
                if eff.len() >= 4
                    && matches!(self.classify(&self.type_of(eff[0])?), Type::Struct(ref n, _) | Type::Enum(ref n, _) if n != "Option" && n != "Result") =>
            {
                out.push_str("{ let __rt_a = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_b = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; let __rt_eq = ");
                self.emit_expr(out, eff[2])?;
                out.push_str("; let __rt_sh = ");
                self.emit_expr(out, eff[3])?;
                let at = crate::transpile::position_label(callee.line, callee.col);
                write!(out, "; if !__rt_eq(__rt_a.clone(), __rt_b.clone()) {{ __ray_rt_err_at(&format!(\"assert_eq failed: {{}} != {{}}\", __rt_sh(__rt_a), __rt_sh(__rt_b)), {:?}) }} }}", at).unwrap();
            }
            "assert_eq" => {
                out.push_str("{ let __rt_a = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_b = ");
                self.emit_expr(out, eff[1])?;
                let at = crate::transpile::position_label(callee.line, callee.col);
                write!(out, "; if !(__rt_a == __rt_b) {{ __ray_rt_err_at(&format!(\"assert_eq failed: {{}} != {{}}\", __rt_a.ray_show(), __rt_b.ray_show()), {:?}) }} }}", at).unwrap();
            }
            // Orden superior (prelude map/filter/fold SOBRE ARREGLOS) → iteradores de Rust. `__rt_f` liga la
            // closure una vez; `__rt_x`/`__acc` son los elementos/acumulador. La guarda `!name.contains('#')`
            // distingue la función libre `map`/`filter`/`fold` (sobre `[T]`) del MÉTODO `Iter#map`/… (sobre
            // un iterador de primera clase), que cae al despacho de método ordinario (`_ =>`).
            // Con un closure de aritmética escalar pura (`is_scalar_pure_fn`: no puede tocar ningún
            // arreglo) valen los tres brazos de arriba, con el iterador prestado. El resto va
            // POR ÍNDICE sobre el arreglo VIVO, como el prelude (`while (i < xs.len()) … xs[i]`):
            // el préstamo se suelta antes de llamar al closure. Con `.borrow().iter()` el arreglo
            // quedaba prestado durante TODA la pasada y un closure que lo tocaba (`xs.map(fn(x) {
            // xs.push(…) })`) moría con «RefCell already borrowed»; la VM lo permite y ve lo añadido.
            "map" if !name.contains('#') && self.is_scalar_pure_fn(eff[1]) => {
                // El receptor primero, luego el closure: el orden de la VM (`xs.map(f)` ≡ `map(xs, f)`).
                out.push_str("{ let __rt_s = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_f = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; Rc::new(std::cell::RefCell::new(__rt_s.borrow().iter().map(|__rt_x| __rt_f(__rt_x.clone())).collect::<Vec<_>>())) }");
            }
            "filter" if !name.contains('#') && self.is_scalar_pure_fn(eff[1]) => {
                out.push_str("{ let __rt_s = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_f = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; Rc::new(std::cell::RefCell::new(__rt_s.borrow().iter().cloned().filter(|__rt_x| __rt_f(__rt_x.clone())).collect::<Vec<_>>())) }");
            }
            "fold" if !name.contains('#') && self.is_scalar_pure_fn(eff[2]) => {
                // Receptor, valor inicial y closure, EN ESE ORDEN (el de la VM), cada uno a un
                // temporal antes de prestar el arreglo: el inicial es una expresión cualquiera
                // (`xs.fold(grow(xs), …)`) y dentro del `.borrow()` chocaba.
                out.push_str("{ let __rt_s = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_z = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; let __rt_f = ");
                self.emit_expr(out, eff[2])?;
                out.push_str("; __rt_s.borrow().iter().fold(__rt_z, |__acc, __rt_x| __rt_f(__acc, __rt_x.clone())) }");
            }
            "map" if !name.contains('#') => {
                out.push_str("{ let __rt_s = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_f = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; let mut __rt_o = Vec::with_capacity(__rt_s.borrow().len()); let mut __rt_i = 0usize; loop { let __rt_x = { let __rt_b = __rt_s.borrow(); if __rt_i >= __rt_b.len() { break; } __rt_b[__rt_i].clone() }; __rt_o.push(__rt_f(__rt_x)); __rt_i += 1; } Rc::new(std::cell::RefCell::new(__rt_o)) }");
            }
            "filter" if !name.contains('#') => {
                out.push_str("{ let __rt_s = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_f = ");
                self.emit_expr(out, eff[1])?;
                // El elemento se RELEE tras el predicado (el prelude hace `out.push(xs[i])`).
                // IDEAS §123: el predicado puede acortar el arreglo; el error lleva la posición del `filter`.
                let at = crate::transpile::position_label(callee.line, callee.col);
                write!(out, "; let mut __rt_o = Vec::new(); let mut __rt_i = 0usize; loop {{ let __rt_x = {{ let __rt_b = __rt_s.borrow(); if __rt_i >= __rt_b.len() {{ break; }} __rt_b[__rt_i].clone() }}; if __rt_f(__rt_x) {{ let __rt_b = __rt_s.borrow(); __rt_o.push(__rt_b[__ray_idx(__rt_i as i64, __rt_b.len(), {at:?})].clone()); }} __rt_i += 1; }} Rc::new(std::cell::RefCell::new(__rt_o)) }}").unwrap();
            }
            "fold" if !name.contains('#') => {
                out.push_str("{ let __rt_s = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let mut __acc = ");
                self.emit_expr(out, eff[1])?;
                out.push_str("; let __rt_f = ");
                self.emit_expr(out, eff[2])?;
                out.push_str("; let mut __rt_i = 0usize; loop { let __rt_x = { let __rt_b = __rt_s.borrow(); if __rt_i >= __rt_b.len() { break; } __rt_b[__rt_i].clone() }; __acc = __rt_f(__acc, __rt_x); __rt_i += 1; } __acc }");
            }
            // ray-webos #545: `any`/`all` de arreglo, las funciones libres del prelude (sus
            // definiciones se saltan, como `filter`/`fold`, y no tenían brazo: la función que las
            // usaba caía a stub). El mismo bucle que el prelude: relee el largo en cada vuelta y
            // corta en el primer elemento que decide.
            "any" | "all" if !name.contains('#') => {
                let any = method == "any";
                out.push_str("{ let __rt_s = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; let __rt_f = ");
                self.emit_expr(out, eff[1])?;
                write!(
                    out,
                    "; let mut __rt_r = {init}; let mut __rt_i = 0usize; loop {{ let __rt_x = {{ let __rt_b = __rt_s.borrow(); if __rt_i >= __rt_b.len() {{ break; }} __rt_b[__rt_i].clone() }}; if {neg}__rt_f(__rt_x) {{ __rt_r = {hit}; break; }} __rt_i += 1; }} __rt_r }}",
                    init = !any,
                    neg = if any { "" } else { "!" },
                    hit = any,
                )
                .unwrap();
            }
            // Cripto de producción (M43): los primitivos `__*` se interceptan a `ray_runtime::crypto::*`
            // (el MISMO código que la VM → oráculo byte-idéntico) y activan la feature `crypto` de
            // ray-runtime (→ `build_native` genera un proyecto Cargo). NOTA: `method` ya viene SIN el prefijo
            // `__` (línea ~2399 lo recorta), así que se matchea el nombre pelado con guarda `name` empieza
            // por `__` (no interceptar un método de usuario homónimo). El arg `bytes` es `Rc<[u8]>`; `&expr`
            // deref-coerce a `&[u8]`. Retorno `Vec<u8>` → `Rc<[u8]>`; `Option<Vec<u8>>` → `[bytes]` etiquetado
            // (`Rc<RefCell<Vec<Rc<[u8]>>>>`: vacío/único), que el prelude envuelve en `Option`.
            // M126: hasher incremental — el estado vive en ray_runtime::crypto (el MISMO registro
            // por-proceso que usa la VM: mismos digests por construcción). Arreglos etiquetados,
            // como los wrappers de std/crypto esperan.
            // M253: __deflate_op(op, data, n) -> [bytes] ([r] | []). Con `--without deflate` no hay crate
            // detrás: el sitio emite `[]` y std/deflate/std/inflate caen a su algoritmo en raylang.
            "deflate_op" if name.starts_with("__") => {
                if self.exclude.contains("deflate") {
                    out.push_str("Rc::new(std::cell::RefCell::new(Vec::<Rc<[u8]>>::new()))");
                } else {
                    self.needs_rt_deflate = true;
                    out.push_str("{ match ray_runtime::deflate::op(&");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(", ");
                    self.emit_expr(out, eff[2])?;
                    out.push_str(") { Some(__rt_r) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(__rt_r)])), None => Rc::new(std::cell::RefCell::new(Vec::<Rc<[u8]>>::new())) } }");
                }
            }
            // M347 (rayauth R23): __qr_matrix(text, ecl) -> [string] ([filas] | []). Con `--without qr` el
            // sitio emite `[]` y std/qr devuelve su Err.
            "qr_matrix" if name.starts_with("__") => {
                if self.exclude.contains("qr") {
                    out.push_str("Rc::new(std::cell::RefCell::new(Vec::<Rc<str>>::new()))");
                } else {
                    self.needs_rt_qr = true;
                    out.push_str("{ match ray_runtime::qr::matrix(&");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(") { Some(__rt_r) => Rc::new(std::cell::RefCell::new(__rt_r.into_iter().map(Rc::<str>::from).collect::<Vec<Rc<str>>>())), None => Rc::new(std::cell::RefCell::new(Vec::<Rc<str>>::new())) } }");
                }
            }
            // M195: __bigint_op(op, a, b, c) -> [bytes] (["ok", r] | ["err", msg]). Con `--without
            // bigint` no hay crate detrás: el sitio emite el Err-valor directamente.
            // M347 (rayauth R1): __pk_op(op, a, b, c) -> [bytes] (["ok", r] | ["err", msg]) sobre ring.
            "pk_op" if name.starts_with("__") => {
                if self.exclude.contains("crypto") {
                    out.push_str("Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(&b\"public-key crypto is not available in this build (feature 'crypto')\"[..])]))");
                } else {
                    self.needs_rt_crypto = true;
                    // M348: `rsa_generate` usa num-bigint (feature `bigint`); se enlaza con cualquier uso de
                    // clave pública (es pequeña) salvo `--without bigint`, donde devuelve su Err.
                    if !self.exclude.contains("bigint") {
                        self.needs_rt_bigint = true;
                    }
                    out.push_str("{ match ray_runtime::crypto::pk_op(&");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[2])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[3])?;
                    out.push_str(") { Ok(__rt_r) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(__rt_r)])), Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(__rt_e.into_bytes())])) } }");
                }
            }
            // M446: __charset_op(op, label, data) -> [bytes] (["ok", r] | ["err", msg]); con `--without charset`,
            // el Err-valor del build slim.
            "charset_op" if name.starts_with("__") => {
                if self.exclude.contains("charset") {
                    out.push_str("Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(&b\"charset conversion is not available in this build (feature 'charset')\"[..])]))");
                } else {
                    self.needs_rt_charset = true;
                    out.push_str("{ match ray_runtime::charset::op(&");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[2])?;
                    out.push_str(") { Ok(__rt_r) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(__rt_r)])), Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(__rt_e.into_bytes())])) } }");
                }
            }
            "bigint_op" if name.starts_with("__") => {
                if self.exclude.contains("bigint") {
                    out.push_str("Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(&b\"bigint is not available in this build (feature 'bigint')\"[..])]))");
                } else {
                    self.needs_rt_bigint = true;
                    out.push_str("{ match ray_runtime::bigint::op(&");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[2])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[3])?;
                    out.push_str(") { Ok(__rt_r) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(__rt_r)])), Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(__rt_e.into_bytes())])) } }");
                }
            }
            // M266: __keychain(op, service, account, secret) -> [string]. Con `--without keychain` no hay
            // backend detrás: el sitio emite el Err-valor directamente.
            "keychain" if name.starts_with("__") => {
                if self.exclude.contains("keychain") {
                    out.push_str("Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(\"keychain is not available in this build (feature 'keychain')\")]))");
                } else {
                    self.needs_rt_keychain = true;
                    out.push_str("Rc::new(std::cell::RefCell::new(ray_runtime::keychain::op(&*");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &*");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(", &*");
                    self.emit_expr(out, eff[2])?;
                    out.push_str(", &*");
                    self.emit_expr(out, eff[3])?;
                    out.push_str(").into_iter().map(Rc::<str>::from).collect::<Vec<Rc<str>>>()))");
                }
            }
            "hasher_new" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("{ match ray_runtime::crypto::hasher_new(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(") { Ok(__rt_id) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(__rt_id.to_string())])), Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(__rt_e)])) } }");
            }
            "hasher_update" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("{ match ray_runtime::crypto::hasher_update(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(") { Ok(()) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\")])), Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(__rt_e)])) } }");
            }
            "hasher_final" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("{ match ray_runtime::crypto::hasher_final(");
                self.emit_expr(out, eff[0])?;
                out.push_str(") { Ok(__rt_d) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(__rt_d)])), Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(__rt_e.into_bytes())])) } }");
            }
            "hasher_clone" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("{ match ray_runtime::crypto::hasher_clone(");
                self.emit_expr(out, eff[0])?;
                out.push_str(") { Ok(__rt_id) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(__rt_id.to_string())])), Err(__rt_e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(__rt_e)])) } }");
            }
            // rayblob #282: MD5 en Rust puro pegado al programa (`__ray_md5`): sin ring, sin feature,
            // también con `--without crypto` y en el `rustc` pelado.
            "md5" if name.starts_with("__") => {
                self.needs_md5 = true;
                out.push_str("Rc::<[u8]>::from(__ray_md5::digest(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(").to_vec())");
            }
            "sha256" | "sha512" | "sha1" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                write!(out, "Rc::<[u8]>::from(ray_runtime::crypto::{}(&", method).unwrap();
                self.emit_expr(out, eff[0])?;
                out.push_str("))");
            }
            "hmac_sha256" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("Rc::<[u8]>::from(ray_runtime::crypto::hmac_sha256(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str("))");
            }
            "crypto_random_bytes" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("Rc::<[u8]>::from(ray_runtime::crypto::crypto_random_bytes(");
                self.emit_expr(out, eff[0])?;
                out.push_str("))");
            }
            "ed25519_verify" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("ray_runtime::crypto::ed25519_verify(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            // M114: comparación en tiempo constante — total, como ed25519_verify → bool directo.
            "constant_time_eq" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("ray_runtime::crypto::constant_time_eq(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M114: HKDF-SHA256. Va aparte del brazo de abajo porque su último argumento es un `int`
            // (la longitud), no `bytes`: los tres primeros llevan `&` y el cuarto va por valor.
            "hkdf_sha256" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("{ let __rt_r = ray_runtime::crypto::hkdf_sha256(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &");
                self.emit_expr(out, eff[2])?;
                out.push_str(", ");
                self.emit_expr(out, eff[3])?;
                out.push_str("); Rc::new(std::cell::RefCell::new(match __rt_r { Some(__rt_v) => vec![Rc::<[u8]>::from(__rt_v)], None => Vec::new() })) }");
            }
            // M290: PBKDF2-HMAC-SHA256 — dos `bytes` por referencia y dos `int` por valor.
            "pbkdf2_hmac_sha256" if name.starts_with("__") && !self.exclude.contains("crypto") => {
                self.needs_rt_crypto = true;
                out.push_str("{ let __rt_r = ray_runtime::crypto::pbkdf2_hmac_sha256(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push_str(", ");
                self.emit_expr(out, eff[3])?;
                out.push_str("); Rc::new(std::cell::RefCell::new(match __rt_r { Some(__rt_v) => vec![Rc::<[u8]>::from(__rt_v)], None => Vec::new() })) }");
            }
            "ed25519_public_key" | "ed25519_sign" | "chacha20poly1305_seal" | "chacha20poly1305_open"
            | "x25519_public_key" | "x25519_shared_secret" | "hmac"
                if name.starts_with("__") && !self.exclude.contains("crypto") =>
            {
                self.needs_rt_crypto = true;
                let argc = match method {
                    "ed25519_public_key" | "x25519_public_key" => 1,
                    "ed25519_sign" | "x25519_shared_secret" => 2,
                    "hmac" => 3, // M347: (alg: &str, key, msg) — el `&` sobre un `Rc<str>` deref-coerce a `&str`
                    _ => 4, // chacha seal/open: clave, nonce, aad, dato
                };
                write!(out, "{{ let __rt_r = ray_runtime::crypto::{}(", method).unwrap();
                for i in 0..argc {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push('&');
                    self.emit_expr(out, eff[i])?;
                }
                out.push_str("); Rc::new(std::cell::RefCell::new(match __rt_r { Some(__rt_v) => vec![Rc::<[u8]>::from(__rt_v)], None => Vec::new() })) }");
            }
            // TLS de producción (Paso 1): los primitivos `__tls_*` → helpers `__ray_tls_*` (I/O bloqueante
            // vía ray_runtime::tls) y activan `needs_rt_tls`. Devuelven arreglos ETIQUETADOS (`["ok",h]`/
            // `["err",msg]`) que los wrappers de std/net.ray parsean; se emiten tal cual (sin envolver). El
            // arg string es `Rc<str>`; `&expr` deref-coerce a `&str`. `method` ya viene sin el prefijo `__`.
            "tls_connect" | "tls_connect_h2" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                write!(out, "__ray_{}(&", method).unwrap();
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // raygrpc #387: TLS de cliente con opciones por conexión.
            "tls_connect_opts" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_connect_opts(&");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &");
                self.emit_expr(out, eff[2])?;
                out.push_str(", &");
                self.emit_expr(out, eff[3])?;
                out.push_str(", ");
                self.emit_expr(out, eff[4])?;
                out.push(')');
            }
            // M124: el resumen del certificado del peer → arreglo etiquetado plano (el wrapper de
            // std/net construye el struct PeerCert, patrón stat).
            "tls_peer_cert" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_peer_cert(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "tls_peer_chain" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_peer_chain(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "tls_accept" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_accept_alpn(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &");
                self.emit_expr(out, eff[2])?;
                out.push_str(", \"\")");
            }
            // raygrpc #384: tls_accept anunciando ALPN, y el protocolo negociado.
            "tls_accept_alpn" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_accept_alpn(");
                self.emit_expr(out, eff[0])?;
                for e in &eff[1..4] {
                    out.push_str(", &");
                    self.emit_expr(out, e)?;
                }
                out.push(')');
            }
            "tls_alpn" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_alpn(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // rayreq #250: sin verificar el certificado (mismo helper, otra config).
            "tls_upgrade_insecure" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_upgrade_with(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(", true)");
            }
            "tls_upgrade" if name.starts_with("__") && !self.exclude.contains("tls") => {
                self.needs_rt_tls = true;
                out.push_str("__ray_tls_upgrade(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // SQLite (Paso 2): `__sqlite_*` → helpers `__ray_sqlite_*` (rusqlite en ray-runtime) + activa
            // `needs_rt_sqlite`. Devuelven arreglos etiquetados que los wrappers de db/sqlite.ray parsean.
            // open(path): string→&str. exec/query(h, sql, params): h int, sql `&str`, params `[string]` →
            // se pasa por referencia (`&Rc<RefCell<Vec<Rc<str>>>>`) y el helper lo colecta a Vec<String>.
            "sqlite_open" if name.starts_with("__") && !self.exclude.contains("sqlite") => {
                self.needs_rt_sqlite = true;
                out.push_str("__ray_sqlite_open(&");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // rayreq #248: exec con máscara de NULL.
            "sqlite_exec_opt" if name.starts_with("__") && !self.exclude.contains("sqlite") => {
                self.needs_rt_sqlite = true;
                out.push_str("__ray_sqlite_exec_opt(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &");
                self.emit_expr(out, eff[2])?;
                out.push_str(", &");
                self.emit_expr(out, eff[3])?;
                out.push(')');
            }
            "sqlite_exec" | "sqlite_query" | "sqlite_query_nulls" | "sqlite_query_columns" if name.starts_with("__") && !self.exclude.contains("sqlite") => {
                self.needs_rt_sqlite = true;
                write!(out, "__ray_{}(", method).unwrap();
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            // M115.3: primitivos de metadatos (los llaman los wrappers EMITIDOS fs.stat/fs.chmod).
            // Devuelven el arreglo etiquetado, byte-idéntico a builtins::fs_tagged/chmod_path.
            "stat" if name.starts_with("__") => {
                self.needs_fs_meta = true;
                out.push_str("__ray_stat_prim(&*");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "real_path" if name.starts_with("__") => {
                self.needs_fs_meta = true;
                out.push_str("__ray_real_path_prim(&*");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // M304: `__symlink(target, link)` → el mismo ["ok"]/["err", msg] que `builtins::symlink`.
            "symlink" if name.starts_with("__") => {
                self.needs_fs_meta = true;
                out.push_str("__ray_symlink_prim(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "socket_set_buffer" if name.starts_with("__") => {
                self.needs_net = true;
                out.push_str("__ray_sock_buffer(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "read_link" if name.starts_with("__") => {
                self.needs_fs_meta = true;
                out.push_str("__ray_read_link_prim(&*");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "create_mode" | "mkdir_mode" if name.starts_with("__") => {
                self.needs_fs_meta = true;
                out.push_str(if method == "create_mode" { "__ray_create_mode_prim(&*" } else { "__ray_mkdir_mode_prim(&*" });
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "set_mtime" if name.starts_with("__") => {
                self.needs_fs_meta = true;
                out.push_str("__ray_set_mtime_prim(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "chmod" if name.starts_with("__") => {
                self.needs_fs_meta = true;
                out.push_str("__ray_chmod_prim(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M131: normalización Unicode (ray_runtime::unicode tras la feature `unicode`; los
            // wrappers EMITIDOS text.nfc/nfd/nfkc/nfkd llaman aquí con la forma como literal).
            "unicode_normalize" if name.starts_with("__") && !self.exclude.contains("unicode") => {
                self.needs_rt_unicode = true;
                out.push_str("__ray_unicode_normalize(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M115.4: watch de fs por eventos de kernel (ray_runtime::watch tras la feature
            // `watch`; los wrappers EMITIDOS fs.watch/next_event/next_event_timeout llaman aquí).
            // M145: salida de audio PCM. El write comparte la plomería PipeW de proc_write
            // (mismo despacho, misma espera de escribible) — por eso audio enciende también
            // needs_rt_process: la variante PipeW y __ray_proc_write viven tras ese flag.
            "audio_open" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_audio_open(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[3])?;
                out.push(')');
            }
            // M398: descartar lo encolado sin cerrar.
            "audio_flush" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_audio_flush(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "audio_played" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_audio_played(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "audio_write" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_proc_write(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M464 (std/midi): la primitiva de puertos, y los alias de lectura y escritura de sus
            // handles (un pipe de lectura y uno de escritura, como los de audio). Con
            // `--without audio`, el Err-valor.
            "midi_op" if name.starts_with("__") => {
                if self.exclude.contains("audio") {
                    out.push_str("Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(&b\"this binary was built without audio support, which includes MIDI\"[..])]))");
                } else {
                    self.needs_rt_audio = true;
                    self.needs_rt_process = true;
                    out.push_str("__ray_midi_op(&");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(", ");
                    self.emit_expr(out, eff[2])?;
                    out.push(')');
                }
            }
            "midi_read" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_proc_read(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "midi_write" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_proc_write(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M463: la lectura de una ENTRADA es la de un pipe (`Pipe`): el lector de procesos.
            "audio_read" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_proc_read(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "audio_drain" if name.starts_with("__") && !self.exclude.contains("audio") => {
                self.needs_rt_audio = true;
                self.needs_rt_process = true;
                out.push_str("__ray_audio_drain(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // M146: std/ui — ventana + webview (ray_runtime::ui tras la feature `ui`). El flag
            // además cambia la FORMA del main emitido: el programa corre en un hilo del SO y el
            // hilo 1 queda para el loop de AppKit (ver la emisión de `fn main`).
            // M210/M224: la ventana con opciones (10 argumentos; los dos últimos son strings).
            "ui_open_with" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_open_with(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                for a in &eff[2..8] {
                    out.push_str(", ");
                    self.emit_expr(out, a)?;
                }
                for a in &eff[8..10] {
                    out.push_str(", &*");
                    self.emit_expr(out, a)?;
                }
                out.push_str(", ");
                self.emit_expr(out, eff[10])?; // M230: minimizable
                out.push_str(", &*");
                self.emit_expr(out, eff[11])?; // M260: kind
                out.push_str(", ");
                self.emit_expr(out, eff[12])?; // M260: always_on_top
                out.push_str(", ");
                self.emit_expr(out, eff[13])?; // M260: parent (handle = id en el nativo)
                out.push_str(", &*");
                self.emit_expr(out, eff[14])?; // M327: background
                out.push_str(", &*");
                self.emit_expr(out, eff[15])?; // #245/#270: extra (clave=valor)
                out.push(')');
            }
            "ui_open" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_open(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push_str(", ");
                self.emit_expr(out, eff[3])?;
                out.push(')');
            }
            "ui_eval_js" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_eval_js(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M232: regex.onig — sin fallback raylang: con `--without regex` el build se rechaza.
            "onig_compile" | "onig_search" if name.starts_with("__") => {
                if self.exclude.contains("regex") {
                    return Err("regex.onig (Oniguruma dialect) needs the `regex` runtime feature: drop `regex` from `--without` / `[native] without`".to_string());
                }
                self.needs_rt_regex = true;
                if method == "onig_compile" {
                    out.push_str("__ray_onig_compile(&*");
                    self.emit_expr(out, eff[0])?;
                    out.push(')');
                } else {
                    out.push_str("__ray_onig_search(");
                    self.emit_expr(out, eff[0])?;
                    out.push_str(", &*");
                    self.emit_expr(out, eff[1])?;
                    out.push_str(", ");
                    self.emit_expr(out, eff[2])?;
                    out.push_str(", ");
                    self.emit_expr(out, eff[3])?;
                    out.push(')');
                }
            }
            "ui_desktop" | "ui_clipboard" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str(if method == "ui_desktop" { "__ray_ui_desktop(&*" } else { "__ray_ui_clipboard(&*" });
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_set_background" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_set_background(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_set_titlebar" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_set_titlebar(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_focus" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_focus(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "ui_window" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_window(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "ui_mount" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_mount(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "ui_mount_bytes" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_mount_bytes(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_reply" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_reply(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[2])?;
                out.push_str(", ");
                self.emit_expr(out, eff[3])?;
                out.push(')');
            }
            "ui_next_event" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_next_event(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "ui_dialog_with" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_dialog_with(&*");
                self.emit_expr(out, eff[0])?;
                for e in &eff[1..4] {
                    out.push_str(", &*");
                    self.emit_expr(out, e)?;
                }
                out.push_str(", &");
                self.emit_expr(out, eff[4])?;
                out.push_str(", ");
                self.emit_expr(out, eff[5])?;
                out.push(')');
            }
            "ui_popup_menu" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_popup_menu(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_message" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_message(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[2])?;
                out.push_str(", &");
                self.emit_expr(out, eff[3])?;
                out.push(')');
            }
            "ui_menu" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_menu(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_replace_menu" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_replace_menu(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_menu_at" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_menu_at(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push_str(", &");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "ui_set_menu_item" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_set_menu_item(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "ui_app_menu" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_app_menu(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "ui_set_about" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_set_about(&*");
                self.emit_expr(out, eff[0])?;
                for arg in eff.iter().take(4).skip(1) {
                    out.push_str(", &*");
                    self.emit_expr(out, arg)?;
                }
                out.push(')');
            }
            "ui_dialog" if name.starts_with("__") && !self.exclude.contains("ui") => {
                self.needs_rt_ui = true;
                out.push_str("__ray_ui_dialog(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
                        // M147: std/embed — la tabla horneada (sin feature: helpers inline, vía rustc intacta).
            // M380 (rayplay #151): base64 en Rust — el mismo `b64.rs` del runtime, incluido textualmente.
            "base64_decode" if name.starts_with("__") => {
                self.needs_b64 = true;
                out.push_str("__ray_b64::decode_tagged(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M395 (rayplay #161): el tramo `[from, to)` de unos bytes, sin pasar por string.
            "base64_decode_bytes" if name.starts_with("__") => {
                self.needs_b64 = true;
                out.push_str("__ray_b64::decode_range_tagged(&*");
                self.emit_expr(out, eff[0])?;
                for e in &eff[1..4] {
                    out.push_str(", ");
                    self.emit_expr(out, e)?;
                }
                out.push(')');
            }
            "base64_encode" if name.starts_with("__") => {
                self.needs_b64 = true;
                out.push_str("Rc::<str>::from(__ray_b64::encode(&*");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str("))");
            }
            "embed_read" if name.starts_with("__") => {
                self.needs_embed = true;
                out.push_str("__ray_embed_read(&*");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // M234: en el nativo los assets van horneados → no hay raíz en disco.
            "embed_root" if name.starts_with("__") => {
                // El argumento (el prefijo) se evalúa por sus efectos y se descarta.
                out.push_str("{ let _ = ");
                self.emit_expr(out, eff[0])?;
                out.push_str("; Rc::<str>::from(\"\") }");
            }
            "embed_list" if name.starts_with("__") => {
                self.needs_embed = true;
                out.push_str("__ray_embed_list()");
            }
            "watch" if name.starts_with("__") && !self.exclude.contains("watch") => {
                self.needs_rt_watch = true;
                out.push_str("__ray_watch(&*");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            // M173: con `watch` EXCLUIDO (`--without watch`; hasta M181 también automático en un target Windows), los
            // primitivos devuelven el mismo `Err` de plataforma que la VM en vez de caer al stub
            // que panica: `std/fs` (que trae `fs.watch`) lo importa casi todo programa, y un
            // binario Windows no debe abortar por una función que nunca llama.
            "watch" | "watch_next" if name.starts_with("__") && self.exclude.contains("watch") => {
                out.push_str("{ ");
                for e in &eff {
                    out.push_str("let _ = ");
                    self.emit_expr(out, e)?;
                    out.push_str("; ");
                }
                out.push_str(
                    "Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(\"this binary was built without filesystem watch support (rebuild with the 'watch' feature)\")])) }",
                );
            }
            "watch_next" if name.starts_with("__") && !self.exclude.contains("watch") => {
                self.needs_rt_watch = true;
                out.push_str("__ray_watch_next(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // M100: `__run` (procesos del SO) → `__ray_run` (ray_runtime::process, el MISMO código que
            // la VM) + activa `needs_rt_process`. `--without process` es gating de POLÍTICA: sin
            // interceptar, cae al Err de "no soportado" de abajo. Strings/arreglos por referencia
            // (coerción a &str / &Rc<…>), bytes como `&*` (Rc<[u8]> → &[u8]); los escalares, tal cual.
            "run" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_run(&");
                self.emit_expr(out, eff[0])?;
                for (i, e) in eff.iter().enumerate().skip(1) {
                    out.push_str(match i {
                        1..=3 => ", &",
                        5 => ", &*",
                        _ => ", ",
                    });
                    self.emit_expr(out, e)?;
                }
                out.push(')');
            }
            // M100 v2 (IDEAS §53.9): los primitivos del streaming → __ray_proc_* (mismo gating de
            // política que __run). La firma de __proc_spawn es la de __run sin timeout/max_output.
            "proc_spawn" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_spawn(&");
                self.emit_expr(out, eff[0])?;
                for (i, e) in eff.iter().enumerate().skip(1) {
                    out.push_str(match i {
                        1..=3 => ", &",
                        5 => ", &*",
                        _ => ", ",
                    });
                    self.emit_expr(out, e)?;
                }
                out.push(')');
            }
            // M100 v3: escritura en el stdin de un hijo vivo (`__ray_proc_write` espera a que el
            // pipe sea escribible, como la VM aparcando por interés de escritura).
            // M246: lanzamiento desacoplado (sin handles) y línea de comandos propia.
            "proc_spawn_detached" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_spawn_detached(&");
                self.emit_expr(out, eff[0])?;
                for (i, e) in eff.iter().enumerate().skip(1) {
                    out.push_str(if (1..=3).contains(&i) { ", &" } else { ", " });
                    self.emit_expr(out, e)?;
                }
                out.push(')');
            }
            // M458 (pepa #418): la misma fuente que la VM, pegada como módulo (`__ray_locale`).
            "preferred_languages" if name.starts_with("__") => {
                self.needs_locale = true;
                out.push_str("Rc::new(std::cell::RefCell::new(__ray_locale::preferred_languages().into_iter().map(Rc::<str>::from).collect::<Vec<Rc<str>>>()))");
            }
            "self_pid" if name.starts_with("__") => out.push_str("(std::process::id() as i64)"),
            "self_command" if name.starts_with("__") => {
                // Nativo/bundle: el propio ejecutable. (Bajo `ray run` es la VM quien responde.)
                // raymcp #217: el binario de `ray test --native` añade "test", como `ray test`.
                let test = if super::native_test_mode() { ", Rc::<str>::from(\"test\")" } else { "" };
                write!(
                    out,
                    "Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()){test}]))"
                )
                .unwrap();
            }
            "proc_spawn_pty" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_spawn_pty(&");
                self.emit_expr(out, eff[0])?;
                for (i, e) in eff.iter().enumerate().skip(1) {
                    out.push_str(match i {
                        1..=3 => ", &",
                        _ => ", ",
                    });
                    self.emit_expr(out, e)?;
                }
                out.push(')');
            }
            "proc_resize" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_resize(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push_str(", ");
                self.emit_expr(out, eff[2])?;
                out.push(')');
            }
            "proc_pid" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_pid(");
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "proc_hangup" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_hangup(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "proc_write" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_write(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", &*");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            "proc_read" | "proc_try_wait" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                write!(out, "__ray_{}(", method).unwrap();
                self.emit_expr(out, eff[0])?;
                out.push(')');
            }
            "proc_kill" if name.starts_with("__") && !self.exclude.contains("process") => {
                self.needs_rt_process = true;
                out.push_str("__ray_proc_kill(");
                self.emit_expr(out, eff[0])?;
                out.push_str(", ");
                self.emit_expr(out, eff[1])?;
                out.push(')');
            }
            // rayfocus #373: con `process` excluido (siempre en iOS y Android; `--without process`
            // en escritorio) los primitivos de procesos responden `Err` en tiempo de ejecución en vez
            // de dejar como stub que panica a toda función que los toca: un programa que comparte
            // código entre escritorio y móvil puede importar `std/process` o `std/update` sin
            // `--allow-stubs`. Los argumentos no se evalúan (son campos del `Cmd`, sin efectos).
            "run" | "proc_spawn" | "proc_spawn_detached" | "proc_spawn_pty" | "proc_read" | "proc_try_wait" if name.starts_with("__") => {
                write!(
                    out,
                    "Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(&b\"{PROCESS_EXCLUDED}\"[..])]))"
                )
                .unwrap();
            }
            "proc_write" | "proc_resize" if name.starts_with("__") => {
                write!(out, "Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(\"{PROCESS_EXCLUDED}\")]))").unwrap();
            }
            "proc_kill" | "proc_hangup" if name.starts_with("__") => out.push_str("()"),
            "proc_pid" if name.starts_with("__") => out.push_str("0i64"),
            _ => {
                // Función de usuario, o llamada a un valor-función (closure) en ámbito: `name(args)`.
                let is_closure = matches!(self.lookup(name), Some(Type::Fn(_, _)));
                if !self.funcs.contains_key(name) && !is_closure {
                    return Err(format!("builtin/function '{}' is not supported in the native backend", name));
                }
                // H21-N5c: los args a params MARCADOS del callee (genéricos Send) se emiten en su
                // forma "enviable": fn nombrada → el fn item pelado; closure literal → sin Rc::new;
                // variable → tal cual (si es un param marcado del llamador, su genérico ya es Send).
                self.emit_user_call_hoisted(out, name, &eff)?;
            }
        }
        Ok(())
    }

    /// Inferencia MÍNIMA del tipo de una expresión del subconjunto — solo lo justo para clasificar
    /// heap-vs-escalar y decidir la concatenación de strings. No sustituye al checker (que ya validó).
    pub(super) fn type_of(&self, e: &Expr) -> Result<Type, String> {
        Ok(match &e.kind {
            ExprKind::Int(_, _) => Type::Int,
            ExprKind::Float(_) => Type::Float,
            ExprKind::Bool(_) => Type::Bool,
            ExprKind::Str(_) => Type::String,
            ExprKind::Bytes(_) => Type::Bytes,
            ExprKind::Char(_) => Type::Char,
            ExprKind::Ident(n) if n == "std::math::PI" || n == "std::math::E" => Type::Float,
            ExprKind::Ident(n) => {
                // Bindings de patrón en pie (overlay de `arm_type`): se consulta primero, con clon
                // inmediato (el guard del RefCell no debe sobrevivir a la recursión).
                let probed = self.probe_binds.borrow().iter().rev().find_map(|m| m.get(n).cloned());
                if let Some(t) = probed {
                    t
                } else if let Some(t) = self.lookup(n).or_else(|| self.consts.get(n)) {
                    t.clone()
                } else if let Some(s) = self.funcs.get(n) {
                    // Función como valor → su tipo Fn.
                    Type::Fn(s.params.clone(), Box::new(s.ret.clone()))
                } else if let Some((params, ret)) = self.prelude_values.get(n) {
                    Type::Fn(params.iter().map(|p| normalize_type(&p.ty)).collect(), Box::new(normalize_type(ret)))
                } else {
                    return Err(format!("variable '{}' has no known type", n));
                }
            }
            // Función anónima → su firma declarada (los params van anotados). Habilita que la regla
            // de tabla de `spawn`/`scope` (H16) reciba el `Type::Fn` del literal.
            ExprKind::Func(f) => Type::Fn(
                f.params.iter().map(|p| normalize_type(&p.ty)).collect(),
                Box::new(normalize_type(&f.return_type)),
            ),
            ExprKind::Unary { op, expr } => match op {
                UnaryOp::Not => Type::Bool,
                UnaryOp::BitNot => Type::Int,
                UnaryOp::Neg => self.type_of(expr)?,
            },
            ExprKind::Binary { op, left, right } => match op {
                BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                | BinaryOp::And | BinaryOp::Or => Type::Bool,
                // Aritmética/bitwise/concat: el tipo del operando izquierdo. M384 (ray-elements
                // #133): `[] + xs` — el vacío no tipa solo; lo da el otro operando.
                _ => match &left.kind {
                    ExprKind::ArrayLit(v) if v.is_empty() => self.type_of(right)?,
                    _ => self.type_of(left)?,
                },
            },
            ExprKind::Call { callee, args } => {
                // Llamada a una expresión de tipo función: su tipo es el retorno de esa función.
                if !matches!(callee.kind, ExprKind::Ident(_) | ExprKind::Field { .. }) {
                    return match normalize_type(&self.type_of(callee)?) {
                        Type::Fn(_, r) => Ok(*r),
                        _ => Err("call to an expression that is not a function value is not supported".into()),
                    };
                }
                let (n, recv) = resolve_callee(callee)?;
                // M270 (raystream [1]): `x#prelude` = el builtin/prelude `x`, aunque la raíz defina `x`.
                let (n, force_prelude) = self.split_prelude_alias(n);
                // Despacho dinámico: el tipo es el retorno del método del trait.
                if let Some(r) = recv {
                    if matches!(self.type_of(r).ok(), Some(Type::Dyn(_))) {
                        return Ok(self.trait_method_sigs.get(n).map(|(_, ret)| ret.clone())
                            .ok_or_else(|| format!("unknown dyn method '{}'", n))?);
                    }
                }
                // Llamada a un CAMPO-closure (`b.f(x)`, espejo del branch de emit_call): el tipo es
                // el retorno del campo función del struct receptor.
                if let Some(r) = recv {
                    if let Ok(rt) = self.type_of(r)
                        && let Type::Struct(sname, _) = self.classify(&rt)
                        && let Some(Type::Fn(_, ret)) = self
                            .struct_fields
                            .get(&sname)
                            .and_then(|fs| fs.iter().find(|(fnm, _)| fnm.as_str() == n))
                            .map(|(_, fty)| normalize_type(fty))
                    {
                        // #355: los parámetros de tipo del struct se sustituyen por los del
                        // receptor (`Provider<string>` → `fn(string) -> [(string, int)]`); sin
                        // esto el retorno quedaba en `P` y sus elementos no se podían tipar.
                        let subst = enum_subst(&self.struct_tparams, &sname, &rt);
                        return Ok(self.classify(&subst_type(&ret, &subst)));
                    }
                }
                // `std::math::*`: abs/min/max preservan el tipo del primer arg (int|float); el resto
                // (sqrt/pow/sin/…) → float. Antes de la ruta genérica (su FnSig lleva params-diccionario
                // que no sabríamos tipar: el arg es `int#less`, un impl del prelude que no emitimos).
                if let Some(mfn) = n.strip_prefix("std::math::")
                    && super::names::math_intercepted(mfn)
                {
                    return Ok(match mfn {
                        "abs" | "min" | "max" => self.type_of(args.first().or(recv).ok_or("math without an argument")?)?,
                        "float_bits" | "float32_bits" => Type::Int, // la reinterpretación bit a bit devuelve el patrón como int
                        "format_float" => Type::String,
                        _ => Type::Float,
                    });
                }
                // `std::fs::*`: read_file → Result<string,string>; write_file → Result<int,string>; exists → bool.
                // stat/chmod caen a la ruta genérica (sus wrappers emitidos viven en `funcs`).
                if let Some(ffn) = n.strip_prefix("std::fs::")
                    && !fs_wrapper_emitted(ffn)
                {
                    return Ok(match ffn {
                        "read_file" => Type::Enum("Result".into(), vec![Type::String, Type::String]),
                        "read_file_bytes" => Type::Enum("Result".into(), vec![Type::Bytes, Type::String]),
                        "temp_dir" => Type::String,
                        "make_temp_dir" => Type::Enum("Result".into(), vec![Type::String, Type::String]),
                        "write_file" | "open" | "write" | "remove_file" | "mkdir" | "remove_dir" | "remove_all"
                        | "rename" | "copy_file" | "file_size" | "mtime" | "write_file_bytes"
                        | "append_file_bytes" | "append_file" | "write_bytes" | "sync" | "sync_data" | "unlock" => {
                            Type::Enum("Result".into(), vec![Type::Int, Type::String])
                        }
                        "try_lock" => Type::Enum("Result".into(), vec![Type::Bool, Type::String]),
                        "read_line" => opt_of(Type::String),
                        "read_bytes" => Type::Enum("Result".into(), vec![opt_of(Type::Bytes), Type::String]),
                        "seek" => Type::Enum("Result".into(), vec![Type::Int, Type::String]),
                        "list_dir" => Type::Enum(
                            "Result".into(),
                            vec![Type::Array(Box::new(Type::String)), Type::String],
                        ),
                        "exists" | "is_dir" | "is_file" => Type::Bool,
                        other => return Err(format!("std::fs::{} is not supported", other)),
                    });
                }
                // std::time: now/monotonic → int; sleep → unit. std::random: next → float; below → int;
                // seed → unit.
                // Solo las funciones-primitivo; el resto de std/time|random (raylang puro) → ruta genérica.
                match n {
                    "std::time::now" | "std::time::monotonic" | "std::time::monotonic_millis" | "std::time::monotonic_nanos"
                    | "std::time::local_offset_ms" | "std::random::below" | "std::ffi::errno" => return Ok(Type::Int),
                    "std::time::sleep" | "std::random::seed" => return Ok(Type::Unit),
                    "std::ffi::library_available" | "std::ffi::is_null" => return Ok(Type::Bool),
                    "std::ffi::null" | "std::ffi::offset" => return Ok(Type::Ptr),
                    "std::ffi::addr" => return Ok(Type::UInt(64)),
                    "std::ffi::read" => return Ok(Type::Bytes),
                    "std::random::next" => return Ok(Type::Float),
                    "std::net::local_port" => return Ok(Type::Int),
                    "std::net::set_read_timeout" | "std::net::set_write_timeout" | "std::net::set_nodelay" | "std::net::set_keepalive" => return Ok(Type::Unit),
                    "std::net::tcp_connect" | "std::net::tcp_connect_timeout" | "std::net::tcp_listen" | "std::net::tcp_accept"
                    | "std::net::socket_write" | "std::net::socket_write_bytes" | "std::net::shutdown_write" => {
                        return Ok(Type::Enum("Result".into(), vec![Type::Int, Type::String]))
                    }
                    "std::net::socket_read" | "std::net::peer_addr" => {
                        return Ok(Type::Enum("Result".into(), vec![Type::String, Type::String]))
                    }
                    "std::net::socket_read_bytes" => {
                        return Ok(Type::Enum("Result".into(), vec![Type::Bytes, Type::String]))
                    }
                    _ => {}
                }
                let _ = &args;
                // Como en emit_call: un método de trait sobre un tipo de usuario/módulo cuyo nombre
                // pelado coincide con un builtin (`Store#get`, `Store#keys`…) vive en `funcs` (su def
                // se emite) y gana sobre los brazos manuales por nombre pelado — `method = ""` lo manda
                // directo al brazo `_` (función de usuario). Igual un closure local que sombree el
                // nombre. Las claves CORE (`Option#unwrap_or`…) siguen por sus brazos nativos.
                let user_call = !force_prelude
                    && (matches!(self.lookup(n), Some(Type::Fn(_, _)))
                        || (self.funcs.contains_key(n)
                            && !(n.contains('#') && is_core_impl_key(n.split('#').next().unwrap_or("")))));
                let method = if user_call { "" } else { n.rsplit('#').next().unwrap_or(n).trim_start_matches("__") };
                // Receptor efectivo (UFCS o primer argumento), para métodos cuyo tipo depende de él.
                let recv0 = recv.or_else(|| args.first());
                // H16: el tipo de retorno de un builtin lo aporta su regla `check` de la tabla
                // `BUILTINS` (L1) — un solo lugar de verdad, como checker/VM/intérprete. Se consulta
                // por nombre EXACTO (público `join`/`spawn`/… o primitivo `__sha256`/… tal como llega
                // el sitio) y, para un método manglado `Tipo#m`, por el nombre pelado (`int#to_string`
                // → `to_string`). Guardas: un nombre definido por el USUARIO (override, método de
                // trait: vive en `funcs`) o un closure local en ámbito ganan sobre la tabla; y si la
                // regla no casa (colisión de nombre de método), se sigue por el camino manual. Los
                // WRAPPERS del prelude (get/recv/parse_int/try_join…, que reenvasan `[T]` →
                // Option/Result) no están en la tabla → brazos manuales de abajo.
                if force_prelude || (!self.funcs.contains_key(n) && self.lookup(n).is_none()) {
                    let table_name = if n.contains('#') { method } else { n };
                    if let Some(b) = crate::builtins::lookup(table_name) {
                        let eff: Vec<&Expr> = recv.into_iter().chain(args.iter()).collect();
                        // M345 (rayauth R12): un `[]` en un parámetro de tipo FIJO (`bytes_of([])`,
                        // `join([], ",")`) toma ese tipo, como en el checker (`builtin_fixed_param`).
                        let typed = eff.iter().enumerate().map(|(i, a)| {
                            match (&a.kind, builtin_fixed_param(table_name, i)) {
                                (ExprKind::ArrayLit(es), Some(t)) if es.is_empty() => Ok(t),
                                _ => self.type_of(a),
                            }
                        });
                        if let Ok(ats) = typed.collect::<Result<Vec<_>, _>>()
                            && let Ok(ret) = (b.check)(&ats)
                        {
                            return Ok(self.classify(&ret));
                        }
                    }
                }
                match method {
                    // try_join(t) → Result<T, string> (H21-N2; wrapper sobre `__task_failed`).
                    "try_join" => match recv0.map(|e| self.type_of(e)).transpose()? {
                        Some(Type::Task(t)) => Type::Enum("Result".into(), vec![self.classify(&t), Type::String]),
                        other => return Err(format!("try_join expects a Task, got {:?}", other)),
                    },
                    "show" if n.contains('#') => Type::String,
                    "eq" | "less" if n.contains('#') => Type::Bool,
                    "len" => Type::Int,
                    "parse_int" => opt_of(Type::Int),
                    "parse_float" => opt_of(Type::Float),
                    // Bytes: to_bytes → bytes; sub_bytes → bytes; from_utf8 → Result<string,string>.
                    "chars_to_string" => Type::String, // rayreq #261
                    "to_bytes" | "sub_bytes" | "bytes_of" | "bytes_concat" => Type::Bytes, // M345: `bytes_of` como valor de `let`
                    "from_utf8" => Type::Enum("Result".into(), vec![Type::String, Type::String]),
                    // I/O de entrada del prelude: input → Option<string>; read_int → Option<int>;
                    // env → Option<string> (variable de entorno).
                    "input" | "env" => opt_of(Type::String),
                    "read_int" => opt_of(Type::Int),
                    // recv(ch) → Option<T>: wrapper del prelude sobre `__recv` (que devuelve `[T]`).
                    "recv" => match self.type_of(recv0.ok_or("recv without a channel")?)? {
                        Type::Channel(t) => opt_of(*t),
                        other => return Err(format!("recv on {:?} is not supported", other)),
                    },
                    // M116.1: select_timeout([chs], ms) -> Option<int>.
                    "select_timeout" => opt_of(Type::Int),
                    // M344 (rayauth R28): `let _ = try_send(ch, v)` tipa el valor del envío; sin estas
                    // filas la función entera caía a stub ("unknown return type of 'try_send'").
                    "try_send" => Type::Bool,
                    "send" | "close" => Type::Unit,
                    "try_recv" => match self.type_of(recv0.ok_or("try_recv without a channel")?)? {
                        Type::Channel(t) => Type::Enum("Received".into(), vec![*t]),
                        other => return Err(format!("try_recv on {:?} is not supported", other)),
                    },
                    "push" | "insert" | "assert" | "assert_eq" => Type::Unit,
                    "char_from_code" => opt_of(Type::Char),
                    // Más string builtins como métodos manglados (`string#trim` → "trim"; sus filas de
                    // tabla son los primitivos `__trim`/…, que no reenvasan pero cambian de nombre).
                    // ray-surf #532: `c.to_upper()` de un `char` es un `char`.
                    "to_upper" | "to_lower" if n.starts_with("char#") => Type::Char,
                    "trim" | "to_upper" | "to_lower" | "repeat" | "replace" | "substring" => Type::String,
                    "starts_with" | "ends_with" | "contains" => Type::Bool,
                    "index_of" | "last_index_of" => opt_of(Type::Int), // índice de subcadena → Option<int>

                    "split" => Type::Array(Box::new(Type::String)),
                    "chars" => Type::Array(Box::new(Type::Char)),
                    "contains_key" => Type::Bool,
                    // get_or → V (desenvuelto); get/remove → Option<V> (para match/`?`); keys→[K]; values→[V].
                    "get_or" => match self.type_of(recv0.ok_or("get_or without a receiver")?)? {
                        Type::Map(_, v) => *v,
                        other => return Err(format!("get_or on {:?} is not supported", other)),
                    },
                    "get" | "remove" => match self.type_of(recv0.ok_or("get without a receiver")?)? {
                        Type::Map(_, v) => opt_of(*v),
                        other => return Err(format!("get on {:?} is not supported", other)),
                    },
                    "keys" => match self.type_of(recv0.ok_or("keys without a receiver")?)? {
                        Type::Map(k, _) => Type::Array(k),
                        other => return Err(format!("keys on {:?} is not supported", other)),
                    },
                    "values" => match self.type_of(recv0.ok_or("values without a receiver")?)? {
                        Type::Map(_, v) => Type::Array(v),
                        other => return Err(format!("values on {:?} is not supported", other)),
                    },
                    "sort" => self.type_of(recv0.ok_or("sort without a receiver")?)?,
                    // reverse conserva el tipo del arreglo; pop da Option<T>; position, Option<int>.
                    "reverse" => self.type_of(recv0.ok_or("reverse without a receiver")?)?,
                    "pop" => match self.type_of(recv0.ok_or("pop without a receiver")?)? {
                        Type::Array(elem) => opt_of((*elem).clone()),
                        other => return Err(format!("pop on {:?} is not supported", other)),
                    },
                    "remove_at" => match self.type_of(recv0.ok_or("remove_at without a receiver")?)? {
                        Type::Array(elem) => (*elem).clone(),
                        other => return Err(format!("remove_at on {:?} is not supported", other)),
                    },
                    "insert_at" => Type::Unit,
                    "clear" => Type::Unit, // M445 (pepa #323)
                    "position" => opt_of(Type::Int),
                    // (Cripto/TLS/SQLite/UDP: sus sitios llegan con el nombre primitivo `__sha256`/… y
                    // los tipa la tabla en el fast-path de arriba.)
                    // unwrap_or/unwrap desenvuelven un Option<T>/Result<T,E> → T.
                    "unwrap_or" | "unwrap" => {
                        unwrapped(&self.type_of(recv0.ok_or("unwrap without a receiver")?)?)
                    }
                    // Orden superior: map(xs,f) → [ret(f)]; filter(xs,f) → [elem(xs)]; fold(xs,init,f) → ret(f).
                    // Guarda `!n.contains('#')`: la función libre sobre `[T]`; `Iter#map`/… (método) cae al `_`.
                    "map" if !n.contains('#') => match self.type_of(effargs(recv, args, 1)?)? {
                        Type::Fn(_, r) => Type::Array(r),
                        other => return Err(format!("map with a non-function f {:?}", other)),
                    },
                    "filter" if !n.contains('#') => self.type_of(effargs(recv, args, 0)?)?,
                    // ray-webos #545: `any`/`all` de arreglo.
                    "any" | "all" if !n.contains('#') => Type::Bool,
                    "fold" if !n.contains('#') => match self.type_of(effargs(recv, args, 2)?)? {
                        Type::Fn(_, r) => *r,
                        other => return Err(format!("fold with a non-function f {:?}", other)),
                    },
                    _ => {
                        // Función de usuario (quizá genérica), o llamada a un closure en ámbito —
                        // que tapa a una función global del mismo nombre.
                        if let Some(s) = self.funcs.get(n).filter(|_| self.lookup(n).is_none()) {
                            if s.tparams.is_empty() {
                                normalize_type(&s.ret)
                            } else {
                                // Genérica: unifica los params con los tipos de los args → sustituye el retorno.
                                let (params, ret, tps) = (s.params.clone(), s.ret.clone(), s.tparams.clone());
                                let eff: Vec<&Expr> = recv.into_iter().chain(args.iter()).collect();
                                let mut subst = HashMap::new();
                                for (i, pt) in params.iter().enumerate() {
                                    if let Some(a) = eff.get(i) {
                                        // Un `[]` no se tipa solo: lo ligan los demás argumentos.
                                        if matches!(&a.kind, ExprKind::ArrayLit(es) if es.is_empty()) {
                                            continue;
                                        }
                                        let at = self.type_of(a)?;
                                        unify(pt, &at, &tps, &mut subst);
                                    }
                                }
                                subst_type(&ret, &subst)
                            }
                        } else if let Some(Type::Fn(_, r)) = self.lookup(n) {
                            (**r).clone()
                        } else if let Some(Type::Fn(_, r)) = self.probe_binds.borrow().iter().rev().find_map(|m| m.get(n).cloned()) {
                            // M316: un closure ligado por un `let` de un bloque en posición de argumento
                            // (`print({ let __ps = dict; __ps(x) })`, `lower_print_shows`).
                            (*r).clone()
                        } else if matches!(n, "min" | "max") {
                            // Terminales `min`/`max` de iterador: funciones del prelude con bound
                            // `T: Ord` cuya DEFINICIÓN se salta (is_handled_builtin) y no tiene brazo
                            // en emit_call. (M120 emitió los diccionarios `int#less` — los genéricos
                            // de usuario acotados por Ord ya compilan —, así que soportarlos hoy sería
                            // dejar de saltar sus defs; pendiente.) Se informa como lo que es.
                            return Err(format!(
                                "builtin/function '{}' is not supported in the native backend \
                                 (iterator terminal with an Ord bound)", n));
                        } else {
                            return Err(format!("unknown return type of '{}'", n));
                        }
                    }
                }
            }
            // M316 (findings #78): si la rama `then` no se deja tipar sola (`[]` sin anotación), el
            // tipo lo da la rama `else` — como infiere el checker.
            // M344 (rayauth R19): y si el `then` tipa con un HUECO (`Option.None` → `Option<unit>`,
            // placeholder que debía fijar el contexto), el `else` manda cuando él sí tipa sin huecos:
            // `let c = if (x) { Option.None } else { store.find(id)? }` ⇒ `Option<store::C>`.
            ExprKind::If { then_branch, else_branch, .. } => match &then_branch.tail {
                Some(t) => match self.type_of(t) {
                    Ok(ty) => match else_branch.as_deref() {
                        Some(el) if has_placeholder(&ty) => match self.type_of(el) {
                            Ok(ety) if !has_placeholder(&ety) => ety,
                            _ => ty,
                        },
                        _ => ty,
                    },
                    Err(e) => match else_branch.as_deref() {
                        Some(el) => self.type_of(el)?,
                        None => return Err(e),
                    },
                },
                None => Type::Unit,
            },
            ExprKind::Block(b) => {
                // M120: los `let` del bloque se registran en el overlay ANTES de tipar el tail — un
                // bloque en posición de ARGUMENTO se tipa sin haberse emitido, así que sus locales no
                // están en `scopes`. El caso que lo cazó (harness diferencial): el lowering de un
                // despacho dyn envuelve la llamada en `{ let __dynrecv#N = r; (t.m)(t.data) }`, y
                // `print(x.m())` moría con "unknown return type" al no conocer `__dynrecv#N`.
                self.probe_binds.borrow_mut().push(HashMap::new());
                let result = (|| -> Result<Type, String> {
                    for st in &b.statements {
                        match &st.kind {
                            StmtKind::Let { name, ty, value, .. } => {
                                let t = match ty {
                                    Some(t) => normalize_type(t),
                                    None => self.type_of(value)?,
                                };
                                self.probe_binds.borrow_mut().last_mut().expect("just pushed").insert(name.clone(), t);
                            }
                            StmtKind::LetTuple { names, value, .. } => {
                                if let Type::Tuple(ts) = self.type_of(value)? {
                                    let mut overlay = self.probe_binds.borrow_mut();
                                    let top = overlay.last_mut().expect("just pushed");
                                    for (nm, t) in names.iter().zip(ts) {
                                        if let Some(nm) = nm {
                                            top.insert(nm.clone(), t);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    match &b.tail {
                        Some(t) => self.type_of(t),
                        None => Ok(Type::Unit),
                    }
                })();
                self.probe_binds.borrow_mut().pop();
                result?
            }
            ExprKind::While { .. } => Type::Unit,
            ExprKind::ArrayLit(elems) => {
                // raysolve #358: como el checker, el tipo sale del primer elemento que se tipa solo
                // (`[[], [1]]`: el `[]` toma el de su hermano).
                let first = match elems.first() {
                    Some(e) => self.type_of(e),
                    None => return Err("empty array literal without an annotation".into()),
                };
                let elem = match first {
                    Ok(t) => t,
                    Err(e) => elems[1..].iter().find_map(|x| self.type_of(x).ok()).ok_or(e)?,
                };
                Type::Array(Box::new(elem))
            }
            ExprKind::Index { array, index } => match self.type_of(array)? {
                Type::Array(t) => *t,
                Type::String => Type::Char, // s[i] → char
                Type::Bytes => Type::Int, // b[i] → el octeto como int
                Type::Tuple(ts) => {
                    let i = match &index.kind {
                        ExprKind::Int(n, _) => *n as usize,
                        _ => return Err("non-literal tuple index".into()),
                    };
                    ts.get(i).cloned().ok_or("tuple index out of range")?
                }
                other => return Err(format!("indexing {:?} is not supported", other)),
            },
            ExprKind::TupleLit(elems) => {
                Type::Tuple(elems.iter().map(|e| self.type_of(e)).collect::<Result<_, _>>()?)
            }
            ExprKind::StructLit { name, fields } => {
                // Inferir los ARGS DE TIPO desde los campos (como el checker): unificar cada tipo de campo
                // declarado (con params) contra el tipo del valor → fija los params. Sin esto, un literal
                // genérico daba args vacíos y un acceso anidado (`b.v.v` con `Box<Box<[int]>>`) no podía
                // sustituir el param → "campo desconocido en T" (H9).
                let tparams = self.struct_tparams.get(name).cloned().unwrap_or_default();
                if tparams.is_empty() {
                    Type::Struct(name.clone(), vec![])
                } else {
                    let decl = self.struct_fields.get(name).cloned().unwrap_or_default();
                    let mut subst = HashMap::new();
                    for (fname, fval) in fields {
                        if let Some((_, fty)) = decl.iter().find(|(n, _)| n == fname) {
                            if let Ok(vty) = self.type_of(fval) {
                                unify(&normalize_type(fty), &vty, &tparams, &mut subst);
                            }
                        }
                    }
                    let args = tparams
                        .iter()
                        .map(|p| subst.get(p).cloned().unwrap_or_else(|| Type::Var(p.clone())))
                        .collect();
                    Type::Struct(name.clone(), args)
                }
            }
            ExprKind::EnumLit { enum_name, variant, args } => {
                if enum_name == "Option" {
                    // Some(x) → Option<tipo(x)>; None → Option<Unit> (placeholder; lo fija el contexto).
                    let t = args.first().map(|a| self.type_of(a)).transpose()?.unwrap_or(Type::Unit);
                    opt_of(t)
                } else if enum_name == "Result" {
                    match variant.as_str() {
                        "Ok" => Type::Enum("Result".into(), vec![self.type_of(&args[0])?, Type::Unit]),
                        "Err" => Type::Enum("Result".into(), vec![Type::Unit, self.type_of(&args[0])?]),
                        _ => Type::Enum("Result".into(), vec![Type::Unit, Type::Unit]),
                    }
                } else {
                    // Enum de usuario: inferir los args de tipo desde el payload (análogo a StructLit, H9).
                    let tparams = self.enum_tparams.get(enum_name).cloned().unwrap_or_default();
                    if tparams.is_empty() {
                        Type::Enum(enum_name.clone(), vec![])
                    } else {
                        let payload = self
                            .enum_variants
                            .get(enum_name)
                            .and_then(|vs| vs.get(variant))
                            .cloned()
                            .unwrap_or_default();
                        let mut subst = HashMap::new();
                        for (pty, aval) in payload.iter().zip(args) {
                            if let Ok(vty) = self.type_of(aval) {
                                unify(&normalize_type(pty), &vty, &tparams, &mut subst);
                            }
                        }
                        let targs = tparams
                            .iter()
                            .map(|p| subst.get(p).cloned().unwrap_or_else(|| Type::Var(p.clone())))
                            .collect();
                        Type::Enum(enum_name.clone(), targs)
                    }
                }
            }
            ExprKind::Try(inner) => unwrapped(&self.type_of(inner)?),
            ExprKind::Field { object, name } => {
                let obj_ty = self.type_of(object)?;
                // Tupla: `t.0` → el tipo del i-ésimo elemento.
                if let Type::Tuple(ts) = &obj_ty {
                    let i: usize = name.parse().map_err(|_| "non-numeric tuple field")?;
                    // M316 (findings #76): el elemento se normaliza (`Channel<int>` escrito en una
                    // firma llega como `Struct("Channel")` → `send(s.1, v)` no lo reconocía).
                    return ts.get(i).map(normalize_type).ok_or_else(|| "tuple field out of range".into());
                }
                let sn = match &obj_ty {
                    Type::Struct(n, _) => n.clone(),
                    other => return Err(format!("field access on {:?} is not supported", other)),
                };
                let fty = self
                    .struct_fields
                    .get(&sn)
                    .and_then(|fs| fs.iter().find(|(f, _)| f == name))
                    .ok_or_else(|| format!("unknown field '{}' on {}", name, sn))?
                    .1
                    .clone();
                // Sustituir los params de tipo del struct por los args (`Par<int,bool>` → A=int, B=bool).
                let subst = enum_subst(&self.struct_tparams, &sn, &obj_ty);
                subst_type(&normalize_type(&fty), &subst)
            }
            ExprKind::Match { scrutinee, arms } => {
                // El tipo del match = el de un brazo NO divergente. Su cuerpo puede ser un binding del
                // patrón (`Ok(conn) => conn`), que no está en ámbito para `type_of`; se resuelve desde el
                // tipo del escrutinio + el patrón. Se saltan los brazos que divergen (`Err(e) => { return }`)
                // → su "tipo" (`!`) no debe ganar sobre el real (bug: un `var c = match {...}` con struct no
                // se clonaba al leer → move error).
                let scrut_ty = match self.type_of(scrutinee) {
                    Ok(t) => Some(t),
                    Err(e) => {
                        if std::env::var_os("RAYLANG_TRANSPILE_DEBUG").is_some() {
                            eprintln!("[matchtype] scrutinee err: {e}");
                        }
                        None
                    }
                };
                // M373 (ray-sublime #147): como en el `if` (M344), un brazo que tipa con un HUECO
                // (`Result.Ok(x)` sin contexto → `Result<T, unit>`) no gana sobre otro que tipa
                // completo: `match (o) { Some(v) => Result.Ok(v), None => f() }` toma el `E` de `f`.
                let mut typed = arms.iter().filter_map(|a| self.arm_type(scrut_ty.as_ref(), a));
                let first = typed.next().ok_or("could not infer the type of the match")?;
                if has_placeholder(&first) {
                    typed.find(|t| !has_placeholder(t)).unwrap_or(first)
                } else {
                    first
                }
            }
            ExprKind::Cast { ty, .. } => normalize_type(ty),
            ExprKind::MapLit(pairs) => {
                let (k, v) = pairs.first().ok_or("empty Map literal without an annotation")?;
                Type::Map(Box::new(self.type_of(k)?), Box::new(self.type_of(v)?))
            }
            // (Exhaustivo sobre ExprKind, como emit_expr: una variante nueva rompe la compilación aquí.)
        })
    }

}

/// M345 (rayauth R12): el tipo FIJO del parámetro `i` de un builtin cuya firma no depende de los
/// argumentos — espejo de `builtin_fixed_param` del checker (mismas filas): el contexto que un `[]`
/// necesita para tiparse.
fn builtin_fixed_param(name: &str, i: usize) -> Option<Type> {
    match (name, i) {
        ("bytes_of", 0) => Some(Type::Array(Box::new(Type::Int))),
        ("bytes_concat", 0) => Some(Type::Array(Box::new(Type::Bytes))), // M395
        ("chars_to_string", 0) => Some(Type::Array(Box::new(Type::Char))), // rayreq #261
        ("join", 0) => Some(Type::Array(Box::new(Type::String))),
        _ => None,
    }
}
