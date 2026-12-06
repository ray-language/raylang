//! Auxiliares libres del checker (movimiento puro; usar `git log --follow`).
//!
//! Helpers puros sin estado: comparabilidad/hashabilidad de tipos, `subst`/`unify` (la
//! inferencia por unificación de M6), y clasificación de divergencia (`block_diverges`/
//! `expr_diverges`, M13.2a/M13.3b: un brazo que termina en `return`/`panic` cede el tipo).

use super::*;

// ----- Auxiliares libres -----

/// ¿Pueden compararse con == / != valores de este tipo? (Compuestos: estructural.)
/// Las funciones **no** son comparables (no tienen identidad estructural); un
/// arreglo lo es solo si su elemento lo es.
/// ¿Es `t` un tipo válido como **clave** de un `Map` (M13.1)? Primitivos hashables
/// (int/string/char/bool/**bytes**; **no** float — no es hashable de forma fiable), o un parámetro de
/// tipo genérico (la restricción real se comprueba al instanciarlo con un tipo concreto).
pub(super) fn is_hashable_key(t: &Type) -> bool {
    // `bytes` (diferido de M16): secuencia inmutable de octetos → Hash/Eq/Ord fiables, como un string.
    matches!(t, Type::Int | Type::String | Type::Char | Type::Bool | Type::Bytes | Type::Var(_))
}

/// ¿Es `t` un primitivo clave de `Map`? (Sin los parámetros de tipo ni los tipos de usuario.)
pub(super) fn is_primitive_key(t: &Type) -> bool {
    matches!(t, Type::Int | Type::String | Type::Char | Type::Bool | Type::Bytes)
}

/// El nombre del trait marcador de las claves de `Map` (#356), declarado en el prelude.
pub(super) const MAP_KEY_TRAIT: &str = "MapKey";

/// ¿Es `e` un valor válido para una constante (M27.5)? Un literal, o un literal numérico negado (`-5`).
pub(super) fn is_const_literal(e: &Expr, known: &HashMap<String, Type>) -> bool {
    match &e.kind {
        ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_)
        | ExprKind::Char(_) | ExprKind::Bytes(_) => true,
        ExprKind::Unary { op: UnaryOp::Neg, expr } => {
            matches!(expr.kind, ExprKind::Int(..) | ExprKind::Float(_))
        }
        // M274 (raystream [15]): un ARREGLO de literales (anidable) también es constante. Semántica
        // de literal inyectado: cada uso evalúa el arreglo de nuevo (sin estado compartido que un
        // alias pudiera mutar); en un bucle caliente se iza a un local.
        // M307 (IDEAS §97 #7): también una TUPLA de constantes (`[(1, "a"), (2, "b")]`, la tabla
        // de pares) y una REFERENCIA a otra constante declarada antes (`[ID_A, ID_B]`): en los tres
        // motores la constante es su expresión inyectada, así que el nombre se resuelve en el uso.
        ExprKind::ArrayLit(elems) | ExprKind::TupleLit(elems) => elems.iter().all(|x| is_const_literal(x, known)),
        ExprKind::Ident(name) => known.contains_key(name),
        _ => false,
    }
}

pub(super) fn is_comparable(t: &Type) -> bool {
    match t {
        // M16.1a: `bytes` se compara con `==` (igualdad estructural de octetos).
        // M28.3: los enteros sin signo con tamaño se comparan con `==`.
        Type::Int | Type::Float | Type::Bool | Type::String | Type::Char | Type::Bytes | Type::UInt(_) | Type::Struct(_, _) => true,
        // M41.4b: un `ptr` se compara con == por identidad (misma dirección foránea).
        Type::Ptr => true,
        Type::Array(elem) => is_comparable(elem),
        // M27.1: una tupla es comparable con == si todos sus elementos lo son (igualdad posición a posición).
        Type::Tuple(ts) => ts.iter().all(is_comparable),
        // M270 (raystream [11]): un enum se compara con `==` (igualdad estructural: misma variante y
        // mismo payload), como un struct — ambos motores ya lo hacían en `values_equal`.
        Type::Enum(_, _) => true,
        // Un Map (M13.1) no se compara con == por ahora; se consulta.
        Type::Map(_, _) => false,
        // Los enums (M5) no se comparan con ==: pueden ser recursivos y portar
        // funciones; se consumen por `match`. (Un `@derive(Eq)` futuro lo abriría.)
        // Un parámetro de tipo (M6) es opaco: podría ser una función o un enum, así
        // que no se puede comparar dentro de código genérico.
        // `Self` (M9) no debería llegar aquí (se sustituye por el tipo concreto), pero
        // como tipo abstracto no es comparable. Un trait object (M9.3b) tampoco.
        // Un canal (M12.1) no se compara con == (se comunica, no se inspecciona). Una Task (M12.3) tampoco.
        Type::Unit | Type::Fn(_, _) | Type::Var(_) | Type::SelfType | Type::Dyn(_) | Type::Channel(_) | Type::Task(_) => false,
    }
}

/// ¿El tipo contiene algún parámetro de tipo `Var` sin resolver? (M6.2: si lo tiene,
/// no sirve como tipo "esperado" concreto.)
pub(super) fn type_has_var(t: &Type) -> bool {
    match t {
        Type::Var(_) => true,
        Type::Array(e) => type_has_var(e),
        Type::Map(k, v) => type_has_var(k) || type_has_var(v),
        Type::Channel(t) => type_has_var(t),
        Type::Task(t) => type_has_var(t),
        Type::Fn(ps, r) => ps.iter().any(type_has_var) || type_has_var(r),
        Type::Struct(_, args) | Type::Enum(_, args) => args.iter().any(type_has_var),
        // Una tupla con una incógnita dentro también la tiene: sin esto, el campo
        // `Map<(A, int), V>` de un struct genérico se comprobaba contra `(A, int)` sin resolver.
        Type::Tuple(ts) => ts.iter().any(type_has_var),
        _ => false,
    }
}

/// ¿`t` menciona algún `Var` que NO sea un parámetro de tipo del ámbito (`scope`)? Los del ámbito
/// son rígidos — tipos opacos, no incógnitas de la inferencia.
pub(super) fn type_has_var_outside(t: &Type, scope: &HashSet<String>) -> bool {
    match t {
        Type::Var(n) => !scope.contains(n),
        Type::Array(e) | Type::Channel(e) | Type::Task(e) => type_has_var_outside(e, scope),
        Type::Map(k, v) => type_has_var_outside(k, scope) || type_has_var_outside(v, scope),
        Type::Fn(ps, r) => ps.iter().any(|p| type_has_var_outside(p, scope)) || type_has_var_outside(r, scope),
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) => args.iter().any(|a| type_has_var_outside(a, scope)),
        _ => false,
    }
}

/// ¿Todos los `Var` de `t` (el tipo de un parámetro, tal como lo declara la firma) están ya ligados
/// en `sigma`? Es la pregunta correcta para «¿queda algo por inferir aquí?»: mirar el tipo ya
/// sustituido no distingue una incógnita de un parámetro ligado a un `Var` rígido del llamador.
pub(super) fn type_vars_bound(t: &Type, sigma: &HashMap<String, Type>) -> bool {
    match t {
        Type::Var(n) => sigma.contains_key(n),
        Type::Array(e) | Type::Channel(e) | Type::Task(e) => type_vars_bound(e, sigma),
        Type::Map(k, v) => type_vars_bound(k, sigma) && type_vars_bound(v, sigma),
        Type::Fn(ps, r) => ps.iter().all(|p| type_vars_bound(p, sigma)) && type_vars_bound(r, sigma),
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Tuple(args) => args.iter().all(|a| type_vars_bound(a, sigma)),
        _ => true,
    }
}

/// Siembra `σ` a partir del tipo esperado (M6.2): si se espera `Nombre<a, b, ...>` con
/// la aridad correcta, liga cada parámetro de tipo con su argumento esperado. Así
/// `Caja.Vacia` con tipo esperado `Caja<int>` fija `T = int`.
/// Higiene de la inferencia de construcción (M40.2e): renombra los parámetros de tipo del tipo
/// construido a nombres frescos (`$ctor$i`, ilegales para el usuario) para que **no colisionen con
/// parámetros de tipo rígidos del ámbito**. Sin esto, `fn f<T>() -> Option<(int, T)> { Option.Some(
/// (0, x)) }` confunde el `T` de `Option` con el `T` de `f` y liga `T := (int, T)` (occurs-check
/// falso). Devuelve `(tparams frescos, tipos con los params renombrados)` en el mismo orden (los
/// argumentos de tipo resultantes siguen la posición, así que los bounds usan los nombres originales).
pub(super) fn freshen_ctor_params(tparams: &[String], types: &[Type], in_scope: &HashSet<String>) -> (Vec<String>, Vec<Type>) {
    // Solo se renombran los parámetros que **colisionan** con un parámetro de tipo del ámbito; sin
    // colisión no se toca nada, así los mensajes de error conservan los nombres originales (`'A'`).
    if !tparams.iter().any(|t| in_scope.contains(t)) {
        return (tparams.to_vec(), types.to_vec());
    }
    let mut ren: HashMap<String, Type> = HashMap::new();
    let fresh: Vec<String> = tparams.iter().enumerate().map(|(i, t)| {
        if in_scope.contains(t) {
            let f = format!("$ctor${}", i);
            ren.insert(t.clone(), Type::Var(f.clone()));
            f
        } else {
            t.clone()
        }
    }).collect();
    let types = types.iter().map(|t| subst(t, &ren)).collect();
    (fresh, types)
}

pub(super) fn seed_sigma_from_expected(expected: Option<&Type>, name: &str, tparams: &[String]) -> HashMap<String, Type> {
    let mut sigma = HashMap::new();
    if let Some(Type::Struct(en, eargs) | Type::Enum(en, eargs)) = expected {
        if en == name && eargs.len() == tparams.len() {
            for (tp, ea) in tparams.iter().zip(eargs) {
                sigma.insert(tp.clone(), ea.clone());
            }
        }
    }
    sigma
}

/// **Sustitución** (M6): reemplaza cada `Var(n)` por `σ[n]`, recursivamente. Es cómo
/// se instancia un tipo genérico una vez inferidos sus parámetros: `subst([U], {U↦int})
/// = [int]`.
pub(super) fn subst(ty: &Type, sigma: &HashMap<String, Type>) -> Type {
    match ty {
        Type::Var(n) => sigma.get(n).cloned().unwrap_or_else(|| ty.clone()),
        Type::Array(e) => Type::Array(Box::new(subst(e, sigma))),
        Type::Map(k, v) => Type::Map(Box::new(subst(k, sigma)), Box::new(subst(v, sigma))),
        Type::Channel(t) => Type::Channel(Box::new(subst(t, sigma))),
        Type::Task(t) => Type::Task(Box::new(subst(t, sigma))),
        Type::Fn(ps, r) => Type::Fn(
            ps.iter().map(|p| subst(p, sigma)).collect(),
            Box::new(subst(r, sigma)),
        ),
        Type::Tuple(ts) => Type::Tuple(ts.iter().map(|t| subst(t, sigma)).collect()),
        // Tipos nominales: sustituir sus argumentos de tipo (M6.2).
        Type::Struct(n, args) => Type::Struct(n.clone(), args.iter().map(|a| subst(a, sigma)).collect()),
        Type::Enum(n, args) => Type::Enum(n.clone(), args.iter().map(|a| subst(a, sigma)).collect()),
        // Primitivos: nada que sustituir.
        other => other.clone(),
    }
}

/// **Unificación** (M6), asimétrica: `param` viene de la firma de la función llamada
/// (sus `Var` son las **incógnitas** a inferir); `arg` viene del contexto del llamador
/// (sus `Var`, si los hay, son **rígidos**/opacos). Liga las incógnitas en `σ` y exige
/// consistencia; cualquier desacuerdo es un error con su razón.
pub(super) fn unify(param: &Type, arg: &Type, sigma: &mut HashMap<String, Type>) -> Result<(), String> {
    // Incógnita del lado de la firma: ligarla (o exigir que coincida con lo ya ligado).
    if let Type::Var(n) = param {
        if let Some(prev) = sigma.get(n) {
            if prev != arg {
                return Err(format!("'{}' cannot be {} and {} at the same time", n, prev, arg));
            }
        } else {
            sigma.insert(n.clone(), arg.clone());
        }
        return Ok(());
    }
    match (param, arg) {
        (Type::Array(a), Type::Array(b)) => unify(a, b, sigma),
        (Type::Map(k1, v1), Type::Map(k2, v2)) => {
            unify(k1, k2, sigma)?;
            unify(v1, v2, sigma)
        }
        (Type::Channel(a), Type::Channel(b)) => unify(a, b, sigma),
        (Type::Task(a), Type::Task(b)) => unify(a, b, sigma),
        (Type::Fn(p1, r1), Type::Fn(p2, r2)) => {
            if p1.len() != p2.len() {
                return Err(format!("expected {}, got {}", param, arg));
            }
            for (a, b) in p1.iter().zip(p2) {
                unify(a, b, sigma)?;
            }
            unify(r1, r2, sigma)
        }
        // Tuplas (M27.1): misma aridad y unificar posición a posición (habilita genéricos sobre
        // tuplas, p. ej. `Iter<(int, T)>` de `enumerate`).
        (Type::Tuple(t1), Type::Tuple(t2)) if t1.len() == t2.len() => {
            for (a, b) in t1.iter().zip(t2) {
                unify(a, b, sigma)?;
            }
            Ok(())
        }
        // Tipos nominales: mismo nombre y unificar sus argumentos de tipo (M6.2), p.
        // ej. `Caja<T>` contra `Caja<int>` liga `T = int`.
        (Type::Struct(n1, a1), Type::Struct(n2, a2)) | (Type::Enum(n1, a1), Type::Enum(n2, a2))
            if n1 == n2 && a1.len() == a2.len() =>
        {
            for (a, b) in a1.iter().zip(a2) {
                unify(a, b, sigma)?;
            }
            Ok(())
        }
        // Resto (primitivos, Var rígido del llamador): igualdad exacta.
        _ if param == arg => Ok(()),
        _ => Err(format!("expected {}, got {}", param, arg)),
    }
}

pub(super) fn bin_op_str(op: BinaryOp) -> &'static str {
    use BinaryOp::*;
    match op {
        Add => "+", Sub => "-", Mul => "*", Div => "/", Rem => "%",
        Eq => "==", Ne => "!=", Lt => "<", Le => "<=", Gt => ">", Ge => ">=",
        And => "&&", Or => "||",
        BitAnd => "&", BitOr => "|", BitXor => "^", Shl => "<<", Shr => ">>",
    }
}

/// Análisis de divergencia: ¿todos los caminos de este bloque terminan en `return`?
/// Es una aproximación *conservadora* (sólida): si dice `true`, es seguro que el
/// bloque siempre retorna; si dice `false`, puede que sí o que no. Eso basta para
/// permitir omitir la expresión final cuando el cuerpo ya retorna por todas partes.
///
/// ray-surf #565: un bloque con expresión final vale lo que ella, también tras una sentencia que
/// diverge (`{ exit(1); n }`): si la cola no diverge, el bloque tiene su tipo y se comprueba
/// como cualquier otro. Divergir dispensa de PRODUCIR un valor, no de que el valor que sí se
/// escribe sea del tipo esperado: el backend nativo emite esa cola, y rustc la tipa.
pub(super) fn block_diverges(block: &Block) -> bool {
    match &block.tail {
        Some(t) => expr_diverges(t),
        None => block.statements.iter().any(stmt_diverges),
    }
}

/// M192: el texto de un literal entero para los mensajes (sin signo si lleva sufijo o es amplio).
pub(super) fn literal_text(n: i64, radix: crate::token::Radix) -> String {
    match (radix.suffix, radix.wide) {
        (Some(w), _) => format!("{}u{}", n as u64, w),
        (None, true) => (n as u64).to_string(),
        (None, false) => n.to_string(),
    }
}

/// ¿Es `e` una forma-con-bloque (`if`/`while`/`match`/bloque)? Son las únicas expresiones que
/// dejan pasar la "espina de sentencias" de un bucle a lo que contienen (M191).
pub(super) fn is_block_form(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::If { .. } | ExprKind::While { .. } | ExprKind::Match { .. } | ExprKind::Block(_))
}

pub(super) fn stmt_diverges(stmt: &Stmt) -> bool {
    match &stmt.kind {
        // M191: `break`/`continue` abandonan el bloque igual que `return` (ceden el tipo).
        StmtKind::Return { .. } | StmtKind::Break { .. } | StmtKind::Continue { .. } => true,
        StmtKind::Expr(e) => expr_diverges(e),
        _ => false,
    }
}

/// ¿El patrón es **irrefutable** (casa siempre, sin importar el valor)? Un `_`/binding, o un patrón
/// de struct cuyos campos son todos irrefutables (`Punto { x, y }`). Una variante es **refutable**
/// (solo casa una de las variantes). Se usa para la exhaustividad conservadora (M40.1c/1d): una
/// variante de primer nivel cubre solo si sus sub-patrones son irrefutables.
pub(super) fn is_irrefutable(p: &Pattern) -> bool {
    match &p.kind {
        PatternKind::Wildcard | PatternKind::Binding(_) => true,
        PatternKind::Struct { fields, .. } => fields.iter().all(|(_, f)| is_irrefutable(f)),
        // M310: una tupla es irrefutable si lo son todas sus posiciones; un literal nunca.
        PatternKind::Tuple(subs) => subs.iter().all(is_irrefutable),
        PatternKind::Variant { .. } | PatternKind::Literal(_) => false,
    }
}

pub(super) fn expr_diverges(expr: &Expr) -> bool {
    match &expr.kind {
        // Un if diverge solo si AMBAS ramas divergen (si falta el else, puede caer).
        ExprKind::If { then_branch, else_branch: Some(els), .. } => {
            block_diverges(then_branch) && expr_diverges(els)
        }
        ExprKind::Block(b) => block_diverges(b),
        // Un match diverge si TODOS sus brazos divergen (el checker garantiza que es
        // exhaustivo, así que siempre se toma alguno).
        ExprKind::Match { arms, .. } => !arms.is_empty() && arms.iter().all(|a| expr_diverges(&a.body)),
        // `panic(...)` (M13.2a) nunca retorna: una rama que termina en panic diverge, así que
        // `match (x) { Some(v) => v, None => panic("imposible") }` cuadra de tipo. `panic` gana
        // siempre sobre cualquier homónimo (un builtin no se tapa), así que el chequeo por nombre
        // es seguro.
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Ident(n) if n == "panic" || n == "exit"),
        // M301 (IDEAS §97 #3): `while (true)` sin un `break` PROPIO nunca termina normalmente —
        // solo sale por `return` (o no sale). Las apps ponían un `Result.Err("unreachable")`
        // muerto tras el bucle. Un `break` de un bucle anidado no cuenta; `continue` tampoco.
        ExprKind::While { cond, body, label } => {
            matches!(cond.kind, ExprKind::Bool(true)) && !loop_breaks(body, label.as_deref())
        }
        _ => false,
    }
}

/// ¿Hay un `break` que salga de ESTE bucle en `body`? Solo se miran las posiciones donde el
/// checker admite `break` (la espina de sentencias: bloques, ramas de `if`, brazos de `match` y
/// valores de `let`/asignación/`return`); una closure corta la búsqueda. Un bucle anidado es
/// dueño de sus `break` sin etiqueta, pero un `break etiqueta` (M308) dentro de él sí sale de
/// este bucle si `etiqueta` es la suya.
pub(super) fn loop_breaks(body: &Block, label: Option<&str>) -> bool {
    loop_breaks_in(body, label, 0)
}

fn loop_breaks_in(body: &Block, label: Option<&str>, depth: usize) -> bool {
    body.statements.iter().any(|s| stmt_breaks(s, label, depth))
        || body.tail.as_ref().is_some_and(|t| expr_breaks(t, label, depth))
}

fn stmt_breaks(stmt: &Stmt, label: Option<&str>, depth: usize) -> bool {
    match &stmt.kind {
        StmtKind::Break { label: None } => depth == 0,
        StmtKind::Break { label: Some(l) } => label == Some(l.as_str()),
        StmtKind::Continue { .. } => false,
        StmtKind::For { body, .. } => label.is_some() && loop_breaks_in(body, label, depth + 1),
        StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } | StmtKind::Assign { value, .. } => expr_breaks(value, label, depth),
        StmtKind::Return { value } => value.as_ref().is_some_and(|v| expr_breaks(v, label, depth)),
        StmtKind::Expr(e) => expr_breaks(e, label, depth),
    }
}

fn expr_breaks(expr: &Expr, label: Option<&str>, depth: usize) -> bool {
    match &expr.kind {
        ExprKind::Block(b) => loop_breaks_in(b, label, depth),
        ExprKind::If { cond, then_branch, else_branch } => {
            expr_breaks(cond, label, depth)
                || loop_breaks_in(then_branch, label, depth)
                || else_branch.as_ref().is_some_and(|e| expr_breaks(e, label, depth))
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_breaks(scrutinee, label, depth) || arms.iter().any(|a| expr_breaks(&a.body, label, depth))
        }
        // Un bucle anidado: solo un `break etiqueta` que apunte a ESTE bucle cuenta.
        ExprKind::While { body, .. } => label.is_some() && loop_breaks_in(body, label, depth + 1),
        // Una closure corta el ámbito (M191). Cualquier otra forma no admite `break` dentro
        // (error de M191), así que no hay nada que buscar.
        _ => false,
    }
}

// ----- M345 (rayauth R16): plegado de constantes -----

/// Pliega el valor de cada `const` de nivel superior (M345, rayauth R16): `8 * 3600 * 1000`,
/// `-LIMIT`, `"v" + MAJOR`, `ops::VERSION`… se reducen a su literal ANTES de la verificación, en
/// orden de declaración (una constante solo ve las declaradas antes, como `is_const_literal`). Lo
/// que no se puede plegar se deja tal cual y lo juzga `is_const_literal` después. Los tres motores
/// siguen viendo un literal inyectado; el plegado es puro front-end. Errores con posición: división
/// por cero y desbordamiento en una constante entera.
pub(super) fn fold_consts(program: &mut Program) -> Result<(), TypeError> {
    // Punto fijo: en el programa FUSIONADO las constantes de un módulo importado pueden venir
    // después de las que las usan (`const W: string = "v" + ops.VERSION;`), así que se repite
    // mientras alguna se pliegue. Un ciclo simplemente no se pliega (y lo rechaza el checker).
    let mut table: HashMap<String, Expr> = HashMap::new();
    for c in &program.consts {
        if is_scalar_literal(&c.value) {
            table.insert(c.name.clone(), c.value.clone());
        }
    }
    loop {
        let mut changed = false;
        for c in &mut program.consts {
            if table.contains_key(&c.name) {
                continue;
            }
            if let Some(v) = fold_const_expr(&c.value, &table).map_err(|msg| TypeError {
                msg: format!("constant '{}': {}", c.name, msg),
                line: c.value.line,
                col: c.value.col,
                len: 1,
            })? {
                c.value = v;
                if is_scalar_literal(&c.value) {
                    table.insert(c.name.clone(), c.value.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(());
        }
    }
}

fn is_scalar_literal(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Char(_))
}

/// `Some(literal)` si `e` se pliega entero a un literal escalar (o a un arreglo/tupla con sus
/// elementos plegados); `None` si no es plegable (se deja al checker). `Err` en una operación
/// entera inválida.
fn fold_const_expr(e: &Expr, table: &HashMap<String, Expr>) -> Result<Option<Expr>, String> {
    use crate::token::Radix;
    let at = |kind: ExprKind| Expr { kind, line: e.line, col: e.col };
    Ok(match &e.kind {
        ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Char(_) => Some(e.clone()),
        ExprKind::Ident(n) => table.get(n).map(|lit| at(lit.kind.clone())),
        ExprKind::Unary { op, expr } => match (op, fold_const_expr(expr, table)?) {
            (UnaryOp::Neg, Some(Expr { kind: ExprKind::Int(v, _), .. })) => {
                Some(at(ExprKind::Int(v.checked_neg().ok_or("integer overflow")?, Radix::DEC)))
            }
            (UnaryOp::Neg, Some(Expr { kind: ExprKind::Float(v), .. })) => Some(at(ExprKind::Float(-v))),
            (UnaryOp::Not, Some(Expr { kind: ExprKind::Bool(b), .. })) => Some(at(ExprKind::Bool(!b))),
            (UnaryOp::BitNot, Some(Expr { kind: ExprKind::Int(v, _), .. })) => Some(at(ExprKind::Int(!v, Radix::DEC))),
            _ => None,
        },
        ExprKind::Binary { op, left, right } => {
            let (Some(l), Some(r)) = (fold_const_expr(left, table)?, fold_const_expr(right, table)?) else {
                return Ok(None);
            };
            match (&l.kind, &r.kind) {
                (ExprKind::Int(a, _), ExprKind::Int(b, _)) => {
                    let v = match op {
                        BinaryOp::Add => a.checked_add(*b).ok_or("integer overflow")?,
                        BinaryOp::Sub => a.checked_sub(*b).ok_or("integer overflow")?,
                        BinaryOp::Mul => a.checked_mul(*b).ok_or("integer overflow")?,
                        BinaryOp::Div => {
                            if *b == 0 { return Err("integer division by zero".into()); }
                            a.checked_div(*b).ok_or("integer overflow")?
                        }
                        BinaryOp::Rem => {
                            if *b == 0 { return Err("integer division by zero".into()); }
                            a.checked_rem(*b).ok_or("integer overflow")?
                        }
                        BinaryOp::BitAnd => a & b,
                        BinaryOp::BitOr => a | b,
                        BinaryOp::BitXor => a ^ b,
                        BinaryOp::Shl => a.checked_shl(u32::try_from(*b).map_err(|_| "shift out of range")?).ok_or("shift out of range")?,
                        BinaryOp::Shr => a.checked_shr(u32::try_from(*b).map_err(|_| "shift out of range")?).ok_or("shift out of range")?,
                        _ => return Ok(None),
                    };
                    Some(at(ExprKind::Int(v, Radix::DEC)))
                }
                (ExprKind::Float(a), ExprKind::Float(b)) => {
                    let v = match op {
                        BinaryOp::Add => a + b,
                        BinaryOp::Sub => a - b,
                        BinaryOp::Mul => a * b,
                        BinaryOp::Div => a / b,
                        BinaryOp::Rem => a % b,
                        _ => return Ok(None),
                    };
                    Some(at(ExprKind::Float(v)))
                }
                (ExprKind::Str(a), ExprKind::Str(b)) if matches!(op, BinaryOp::Add) => {
                    Some(at(ExprKind::Str(format!("{a}{b}"))))
                }
                _ => None,
            }
        }
        // Arreglos y tuplas de constantes: se pliegan los elementos que se dejen; el literal
        // compuesto sigue siendo una expresión inyectada (M274/M307).
        ExprKind::ArrayLit(elems) | ExprKind::TupleLit(elems) => {
            let mut folded = Vec::with_capacity(elems.len());
            for el in elems {
                folded.push(fold_const_expr(el, table)?.unwrap_or_else(|| el.clone()));
            }
            Some(at(match &e.kind {
                ExprKind::ArrayLit(_) => ExprKind::ArrayLit(folded),
                _ => ExprKind::TupleLit(folded),
            }))
        }
        _ => None,
    })
}
