//! Compilador de raylang: AST → bytecode (M2, ampliado en M4).
//!
//! Recorre el AST (ya verificado por el checker) y *emite* instrucciones. Es un
//! recorrido en **post-orden**: para un nodo binario, primero compila sus hijos
//! (que dejan sus valores en la pila) y luego emite la operación, que los consume.
//!
//! ## Variables locales (M2.3)
//!
//! Cada variable se asigna a un **slot** dentro del marco de su función. A
//! diferencia de clox (que guarda las locales en la pila de operandos), aquí las
//! locales viven en un arreglo aparte por marco; la pila de operandos solo guarda
//! temporales.
//!
//! ## Closures y upvalues (M4.2)
//!
//! Para compilar funciones anidadas y resolver la **captura de entorno**, el
//! compilador mantiene una **cadena de ámbitos de función** (`scopes`): el último
//! es la función que se compila ahora; los anteriores, sus envolventes. Cuando el
//! cuerpo nombra una variable que no es local suya, se busca como *upvalue* en la
//! función envolvente (o, transitivamente, entre los upvalues de aquélla). Esa
//! resolución —al estilo clox— marca qué locales del marco envolvente deben
//! *boxearse* (vivir en una celda compartida).
//!
//! Como el intérprete, el compilador asume entrada verificada: confía en los tipos
//! y en que toda variable/función existe.

use std::collections::HashMap;

use crate::ast::*;
use crate::bytecode::{
    CastTarget, Chunk, CmpOp, CompiledEnum, CompiledFn, CompiledProgram, CompiledStruct, CompiledVariant,
    OpCode, UpvalueRef, UpvalueSource,
};
use crate::runtime::Value;

/// Mapa de structs para el compilador: nombre → (índice en la tabla, nombres de
/// campo en orden de declaración).
type StructDefs = HashMap<String, (usize, Vec<String>)>;

/// Mapa de enums para el compilador: nombre del enum → (`enum_id`, mapa variante →
/// (`tag`, aridad)). Resuelve un `EnumLit` a los índices que necesita `MakeEnum`.
type EnumDefs = HashMap<String, (usize, HashMap<String, (usize, usize)>)>;

#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub msg: String,
    pub line: usize,
    pub col: usize,
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "error de compilación en {}:{}: {}", self.line, self.col, self.msg)
    }
}

impl std::error::Error for CompileError {}

/// Compila un programa completo a bytecode.
pub fn compile_program(program: &Program) -> Result<CompiledProgram, CompileError> {
    // Pre-pasada: nombre de función → índice (igual que en el checker).
    let mut indices = HashMap::new();
    for (i, f) in program.functions.iter().enumerate() {
        indices.insert(f.name.clone(), i);
    }
    let main = *indices.get("main").expect("the checker guarantees 'main'");

    // Tabla de structs + mapa nombre → (índice, nombres de campo en orden).
    let mut struct_table = Vec::new();
    let mut struct_defs: StructDefs = HashMap::new();
    for (i, s) in program.structs.iter().enumerate() {
        let field_names: Vec<String> = s.fields.iter().map(|(n, _)| n.clone()).collect();
        struct_defs.insert(s.name.clone(), (i, field_names.clone()));
        struct_table.push(CompiledStruct { name: s.name.clone(), fields: field_names });
    }

    // Tabla de enums + mapa nombre → (enum_id, variante → (tag, aridad)). El orden de
    // las variantes fija su tag.
    let mut enum_table = Vec::new();
    let mut enum_defs: EnumDefs = HashMap::new();
    for (ei, e) in program.enums.iter().enumerate() {
        let mut variant_map = HashMap::new();
        let mut variants = Vec::new();
        for (vi, v) in e.variants.iter().enumerate() {
            variant_map.insert(v.name.clone(), (vi, v.payload.len()));
            variants.push(CompiledVariant { name: v.name.clone(), arity: v.payload.len() });
        }
        enum_defs.insert(e.name.clone(), (ei, variant_map));
        enum_table.push(CompiledEnum { name: e.name.clone(), variants });
    }

    // Las funciones nombradas ocupan los índices 0..N; las anónimas, N + id (M4.1).
    // Al compilar el cuerpo de cada nombrada, las fn-exprs anidadas se compilan en
    // línea (recursivamente), así que basta recorrer las nombradas.
    let n_named = program.functions.len();
    let total = n_named + collect_fn_exprs(program).len();

    // M27.5: las constantes de nivel superior. M274: se guarda la EXPRESIÓN (literal o arreglo de
    // literales) y cada uso la compila de nuevo — semántica de literal inyectado: un `const` arreglo
    // da un arreglo fresco por evaluación, sin estado compartido que un alias pudiera mutar.
    let mut consts = HashMap::new();
    for cst in &program.consts {
        consts.insert(cst.name.clone(), cst.value.clone());
    }
    // M391 (rayplay #157): un `const` arreglo de ESCALARES se pliega una vez aquí; sus lecturas
    // (`C[i]`, `C.len()`, `C.contains(x)`) comparten un solo arreglo por fibra en vez de construir
    // los N elementos en cada acceso (2000 elementos × 10 M lecturas: 134 s → 0,5 s). Un uso que
    // pueda mutar o retener el arreglo (`let t = C;`, pasarlo, `C.push`) sigue siendo un literal
    // fresco, así que ningún alias puede alterar lo que leen los demás.
    let mut shared_slots = HashMap::new();
    let mut shared_consts: Vec<Vec<Value>> = Vec::new();
    // M396 (rayplay #168): con algún const compartible, los parámetros `[T]` que ninguna función
    // muta reciben la copia compartida en vez de un literal fresco por llamada.
    let readonly = if program.consts.iter().any(|c| matches!(&c.ty, Type::Array(e) if is_shareable_scalar(e))) {
        crate::readonly::readonly_array_params(program)
    } else {
        std::collections::HashSet::new()
    };
    for cst in &program.consts {
        if let Type::Array(elem) = &cst.ty
            && is_shareable_scalar(elem)
            && let Some(elems) = fold_scalar_array(&cst.value, &consts)
        {
            shared_slots.insert(cst.name.clone(), shared_consts.len());
            shared_consts.push(elems);
        }
    }

    // M41: tabla de funciones externas (FFI) + mapa nombre → índice (para bajar `CallExtern`).
    let mut externs = Vec::new();
    let mut extern_indices = HashMap::new();
    for e in &program.externs {
        if let Some(d) = crate::ffi::desc_of(e) {
            extern_indices.insert(e.name.clone(), externs.len());
            externs.push(d);
        }
    }

    let mut c = Compiler {
        split_for_fused: HashMap::new(),
        field_ids: HashMap::new(),
        field_names: Vec::new(),
        indices: &indices,
        structs: &struct_defs,
        enums: &enum_defs,
        n_named,
        functions: (0..total).map(|_| None).collect(),
        scopes: Vec::new(),
        consts,
        shared_slots,
        readonly,
        shared_consts,
        extern_indices: &extern_indices,
    };
    for (i, f) in program.functions.iter().enumerate() {
        c.compile_function(i, &f.params, &f.body, f.line, f.col, f.name.clone())?;
    }

    let shared_consts = std::mem::take(&mut c.shared_consts);
    let field_names = std::mem::take(&mut c.field_names);
    let (field_same, field_pos) = crate::bytecode::field_positions(&field_names, &struct_table);
    let functions: Vec<CompiledFn> = c.functions.into_iter().map(|o| o.expect("toda función quedó compilada")).collect();
    Ok(CompiledProgram { functions, structs: struct_table, enums: enum_table, main, externs, shared_consts, field_names, field_same, field_pos })
}

/// Compila una expresión suelta a un `Chunk` (sin variables ni llamadas). Se usa
/// en los tests de expresiones puras.
pub fn compile_expr(expr: &Expr) -> Result<Chunk, CompileError> {
    let indices = HashMap::new();
    let structs = HashMap::new();
    let enums = HashMap::new();
    let extern_indices = HashMap::new();
    let mut c = Compiler { split_for_fused: HashMap::new(), field_ids: HashMap::new(), field_names: Vec::new(), indices: &indices, structs: &structs, enums: &enums, n_named: 0, functions: Vec::new(), scopes: Vec::new(), consts: HashMap::new(), shared_slots: HashMap::new(), readonly: std::collections::HashSet::new(), shared_consts: Vec::new(), extern_indices: &extern_indices };
    c.scopes.push(FnScope::new());
    c.emit_expr(expr)?;
    c.emit(OpCode::Return, expr.line, expr.col);
    Ok(c.scopes.pop().unwrap().chunk)
}

/// Una variable local activa: su nombre, su slot y la profundidad de ámbito.
struct Local {
    name: String,
    slot: usize,
    depth: usize,
}

/// Estado de compilación de **una función**: su chunk, sus locales y sus upvalues.
/// M191: los saltos pendientes de un bucle abierto (ver `FnScope::loops`).
#[derive(Default)]
struct LoopCtx {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    /// M308: la etiqueta del bucle (`outer: while`), destino de `break outer`/`continue outer`.
    label: Option<String>,
}

struct FnScope {
    chunk: Chunk,
    locals: Vec<Local>,
    /// Próximo slot libre (crece al declarar, se recupera al cerrar un ámbito).
    next_slot: usize,
    /// Marca de agua: el mayor `next_slot` alcanzado = slots que necesita el marco.
    max_slots: usize,
    scope_depth: usize,
    /// Upvalues de esta función, en el orden en que se descubren.
    upvalues: Vec<UpvalueRef>,
    /// `captured_slots[s] == true` si el slot `s` es capturado por una closure
    /// anidada (debe boxearse). Crece a demanda; se rellena hasta `max_slots`.
    captured_slots: Vec<bool>,
    /// M191: pila de bucles abiertos de ESTA función; cada `break`/`continue` deja su `Jump(0)`
    /// aquí y el bucle lo parchea al cerrarse (`end_loop`) o al llegar al paso (`continue_here`).
    loops: Vec<LoopCtx>,
}

impl FnScope {
    fn new() -> Self {
        FnScope {
            chunk: Chunk::new(),
            locals: Vec::new(),
            next_slot: 0,
            max_slots: 0,
            scope_depth: 0,
            upvalues: Vec::new(),
            captured_slots: Vec::new(),
            loops: Vec::new(),
        }
    }
}

/// El compilador: una pila de ámbitos de función (el último es el que se compila
/// ahora) y la tabla de funciones que va llenando.
struct Compiler<'a> {
    /// M433 (N-D4c en la VM): `let f = s.split(sep)` cuyo ÚNICO uso posterior es `for x in f` → el
    /// `let` deja el string y el separador en dos locales ocultos y el `for` itera con `SplitNext`
    /// sin materializar el arreglo. Nombre → (slot del string, slot del separador).
    split_for_fused: HashMap<String, (usize, usize)>,
    /// M454: nombre de campo → su id (el operando de `GetField`/`SetField`), y los nombres por id.
    field_ids: HashMap<String, usize>,
    field_names: Vec<String>,
    indices: &'a HashMap<String, usize>,
    structs: &'a StructDefs,
    enums: &'a EnumDefs,
    /// Número de funciones nombradas: las anónimas viven en `n_named + id` (M4.1).
    n_named: usize,
    functions: Vec<Option<CompiledFn>>,
    scopes: Vec<FnScope>,
    /// Constantes de nivel superior (M27.5): nombre → su valor. Una referencia se compila a `Constant`.
    consts: HashMap<String, Expr>,
    /// M391: constantes de tipo arreglo de escalares plegadas → su índice en `shared_consts`. Una
    /// LECTURA (`C[i]`, `C.len()`, `C.contains(x)`) se compila a `SharedConst(k)` en vez de
    /// reconstruir el literal.
    shared_slots: HashMap<String, usize>,
    /// M396: `(función, índice)` de los parámetros `[T]` de solo lectura (`readonly::readonly_array_params`).
    readonly: std::collections::HashSet<(String, usize)>,
    shared_consts: Vec<Vec<Value>>,
    /// Funciones externas (M41, FFI): nombre → índice en la tabla `externs` del `CompiledProgram`.
    /// Una llamada a uno de estos nombres se baja a `CallExtern(idx, argc)`.
    extern_indices: &'a HashMap<String, usize>,
}

impl<'a> Compiler<'a> {
    // ----- Compilación de una función -----

    /// Compila una función (nombrada o anónima) y la deposita en `functions[idx]`.
    /// Las fn-exprs anidadas en su cuerpo se compilan en línea (recursivamente).
    fn compile_function(
        &mut self,
        idx: usize,
        params: &[Param],
        body: &Block,
        line: usize,
        col: usize,
        name: String,
    ) -> Result<(), CompileError> {
        self.scopes.push(FnScope::new());
        // Los parámetros son las primeras locales (slots 0..arity).
        for p in params {
            self.declare_local(&p.name);
        }
        // R7: las `run_*` internas de std/regex se despachan al crate `regex` de ray-runtime (el
        // mismo borde que el binario nativo, R5): su cuerpo se compila a `[RegexNative, Return]`.
        // El cuerpo raylang (la Pike VM) solo se compila como fallback — build sin la feature
        // `regex` o con RAYLANG_REGEX_PIKE=1 (A/B y depuración).
        if let Some(op) = self.regex_native_op(&name) {
            self.emit(op, line, col);
            self.emit(OpCode::Return, line, col);
        } else {
            self.emit_block(body)?;
            self.emit(OpCode::Return, line, col);

            // M13.3b: optimización de llamadas en cola. Toda llamada cuya continuación es un `Return`
            // (directo o a través de saltos incondicionales) se convierte en `TailCall`, que reutiliza
            // el marco en vez de apilar uno nuevo → recursión de cola en O(1) marcos.
            optimize_tail_calls(&mut self.cur().chunk);
            // M36.1: superinstrucciones (tras el TCO → no fusiona a través de una llamada).
            fuse_superinstructions(&mut self.cur().chunk);
            fuse_round2(&mut self.cur().chunk); // A4: guardas y aritmética local-const
            fuse_guard_round3(&mut self.cur().chunk); // P0.6: GetLocalConst;CmpJump → guarda en 1 opcode
            fuse_index_round4(&mut self.cur().chunk); // MM2: [GetLocalLocal|GetLocal, Index] → IndexLL/IndexLocal
            fuse_loop_round5(&mut self.cur().chunk); // V9: [AddLocalConst, SetLocal(, Jump)] → IncLocalConst/IncJump
            fuse_operands_round6(&mut self.cur().chunk); // M454: aritmética con operandos direccionados
            fuse_stackless_round7(&mut self.cur().chunk); // M454: match, ligaduras, campos y retornos sin pila
            discard_spawn_results(&mut self.cur().chunk); // M98.1: spawn fire-and-forget sin Task retenida
        }

        let mut scope = self.scopes.pop().expect("acabamos de empujar el ámbito");
        scope.captured_slots.resize(scope.max_slots, false);
        let has_captured = scope.captured_slots.iter().any(|&b| b);
        let consts = CompiledFn::consts_of(&scope.chunk);
        self.functions[idx] = Some(CompiledFn {
            name,
            arity: params.len(),
            num_locals: scope.max_slots,
            captured: scope.captured_slots,
            has_captured,
            upvalues: scope.upvalues,
            chunk: scope.chunk,
            consts,
        });
        Ok(())
    }

    /// R7: si `name` es una de las 7 funciones internas `run_*` de std/regex (la misma lista que
    /// intercepta el transpilador nativo, R5), el opcode que la despacha al crate `regex` — o
    /// `None` para compilar el cuerpo raylang (la Pike VM) normal. Resuelve aquí los índices de
    /// `Option` (del prelude, siempre presente) para que el camino caliente no busque por nombre.
    #[cfg(all(feature = "regex", not(target_arch = "wasm32")))]
    fn regex_native_op(&self, name: &str) -> Option<OpCode> {
        use crate::bytecode::RegexNativeFn as R;
        if std::env::var_os("RAYLANG_REGEX_PIKE").is_some() {
            return None; // escape de A/B y depuración: fuerza la Pike VM interpretada
        }
        let f = match name.strip_prefix("std::regex::run_")? {
            "full" => R::Full,
            "search" => R::Search,
            "find" => R::Find,
            "find_all" => R::FindAll,
            "replace_all" => R::ReplaceAll,
            "captures" => R::Captures,
            "captures_str" => R::CapturesStr,
            _ => return None, // p. ej. run_find_str no existe; cualquier otra run_* va normal
        };
        let (enum_id, variants) = self.enums.get("Option")?;
        let some = variants.get("Some")?.0;
        let none = variants.get("None")?.0;
        Some(OpCode::RegexNative { f, opt: (*enum_id, some, none) })
    }

    #[cfg(not(all(feature = "regex", not(target_arch = "wasm32"))))]
    fn regex_native_op(&self, _name: &str) -> Option<OpCode> {
        None
    }

    // ----- Acceso al ámbito actual -----

    fn cur(&mut self) -> &mut FnScope {
        self.scopes.last_mut().expect("siempre hay un ámbito de función activo")
    }

    /// M454: el id de un nombre de campo (lo interna la primera vez).
    fn field_id(&mut self, name: &str) -> usize {
        if let Some(&id) = self.field_ids.get(name) {
            return id;
        }
        let id = self.field_names.len();
        self.field_names.push(name.to_string());
        self.field_ids.insert(name.to_string(), id);
        id
    }

    fn emit(&mut self, op: OpCode, line: usize, col: usize) -> usize {
        self.cur().chunk.emit(op, line, col)
    }

    // ----- Manejo de slots y ámbitos de bloque -----

    fn declare_local(&mut self, name: &str) -> usize {
        let s = self.cur();
        let slot = s.next_slot;
        s.next_slot += 1;
        if s.next_slot > s.max_slots {
            s.max_slots = s.next_slot;
        }
        let depth = s.scope_depth;
        s.locals.push(Local { name: name.to_string(), slot, depth });
        slot
    }

    /// Resuelve un nombre a un slot local de la **función actual**.
    fn resolve_local(&self, name: &str) -> Option<usize> {
        let s = self.scopes.last().expect("ámbito activo");
        s.locals.iter().rev().find(|l| l.name == name).map(|l| l.slot)
    }

    /// Resuelve un nombre a un slot local de la función en el índice de ámbito dado.
    fn resolve_local_at(&self, scope_idx: usize, name: &str) -> Option<usize> {
        self.scopes[scope_idx].locals.iter().rev().find(|l| l.name == name).map(|l| l.slot)
    }

    /// ¿El nombre es una variable (local de alguna función de la cadena)? Pura, sin
    /// efectos: sirve para decidir entre llamada directa (a una global) e indirecta.
    /// M391: si `e` es el nombre de un const arreglo de escalares (no sombreado por una variable),
    /// emite `SharedConst(k)` y devuelve `true`; si no, no emite nada.
    fn emit_shared_const(&mut self, e: &Expr, line: usize, col: usize) -> bool {
        if let ExprKind::Ident(name) = &e.kind
            && !self.name_is_variable(name)
            && let Some(&k) = self.shared_slots.get(name)
        {
            self.emit(OpCode::SharedConst(k), line, col);
            return true;
        }
        false
    }

    fn name_is_variable(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.locals.iter().any(|l| l.name == name))
    }

    /// Resuelve un nombre como **upvalue** de la función en `depth` (al estilo clox):
    /// lo busca como local de la envolvente (upvalue *local*) o, recursivamente,
    /// entre los upvalues de la envolvente (upvalue *de upvalue*). Devuelve el índice
    /// del upvalue en la función `depth`, y marca como capturado el slot de origen.
    fn resolve_upvalue(&mut self, depth: usize, name: &str) -> Option<usize> {
        if depth == 0 {
            return None; // la función más externa no tiene envolvente
        }
        let enclosing = depth - 1;
        if let Some(slot) = self.resolve_local_at(enclosing, name) {
            self.mark_captured(enclosing, slot);
            return Some(self.add_upvalue(depth, name, UpvalueSource::Local(slot)));
        }
        if let Some(up) = self.resolve_upvalue(enclosing, name) {
            return Some(self.add_upvalue(depth, name, UpvalueSource::Upvalue(up)));
        }
        None
    }

    fn mark_captured(&mut self, scope_idx: usize, slot: usize) {
        let cs = &mut self.scopes[scope_idx].captured_slots;
        if cs.len() <= slot {
            cs.resize(slot + 1, false);
        }
        cs[slot] = true;
    }

    fn add_upvalue(&mut self, depth: usize, name: &str, source: UpvalueSource) -> usize {
        let ups = &mut self.scopes[depth].upvalues;
        if let Some(i) = ups.iter().position(|u| u.source == source) {
            return i; // ya registrado: mismo upvalue
        }
        ups.push(UpvalueRef { name: name.to_string(), source });
        ups.len() - 1
    }

    fn begin_scope(&mut self) -> usize {
        let s = self.cur();
        s.scope_depth += 1;
        s.next_slot
    }

    /// PERFORMANCE §33: la hoja de un árbol aritmético — un local de ESTA función o un literal
    /// numérico. Leerla no tiene efectos, así que puede leerse en el momento de operar.
    fn arith_leaf(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(..) | ExprKind::Float(_) => true,
            ExprKind::Ident(name) => self.resolve_local(name).is_some(),
            _ => false,
        }
    }

    fn arith_node(e: &Expr) -> Option<(crate::bytecode::ArithOp, &Expr, &Expr)> {
        use crate::bytecode::ArithOp;
        let ExprKind::Binary { op, left, right } = &e.kind else { return None };
        let op = match op {
            BinaryOp::Add => ArithOp::Add,
            BinaryOp::Sub => ArithOp::Sub,
            BinaryOp::Mul => ArithOp::Mul,
            BinaryOp::Div => ArithOp::Div,
            BinaryOp::Rem => ArithOp::Rem,
            _ => return None,
        };
        Some((op, left, right))
    }

    /// ¿Un subárbol hecho solo de `+ - * / %` sobre hojas?
    fn arith_subtree(&self, e: &Expr) -> bool {
        self.arith_leaf(e) || Self::arith_node(e).is_some_and(|(_, l, r)| self.arith_subtree(l) && self.arith_subtree(r))
    }

    /// PERFORMANCE §33: ¿`e` es un árbol aritmético puro con al menos un operando que es a su
    /// vez una operación? Esos se bajan a tres direcciones (`emit_arith_tree`); los de una sola
    /// operación ya los funden las rondas de superinstrucciones.
    fn is_arith_tree(&self, e: &Expr) -> bool {
        match Self::arith_node(e) {
            Some((_, l, r)) => {
                self.arith_subtree(l) && self.arith_subtree(r) && (Self::arith_node(l).is_some() || Self::arith_node(r).is_some())
            }
            None => false,
        }
    }

    /// El operando direccionado de una hoja.
    fn arith_src(&mut self, e: &Expr) -> crate::bytecode::Src {
        use crate::bytecode::Src;
        match &e.kind {
            ExprKind::Int(v, _) => Src::Const(self.cur().chunk.add_constant(Value::Int(*v))),
            ExprKind::Float(v) => Src::Const(self.cur().chunk.add_constant(Value::Float(*v))),
            ExprKind::Ident(name) => Src::Local(self.resolve_local(name).expect("hoja local")),
            _ => unreachable!("arith_leaf lo garantiza"),
        }
    }

    /// PERFORMANCE §33: baja un árbol aritmético puro a instrucciones de tres direcciones. Cada
    /// operación interior deja su resultado en un temporal (un slot por encima de los locales
    /// vivos, `temp` = cuántos hay ya ocupados); la raíz lo deja en `dst` o, sin destino, en la
    /// pila. El orden de las operaciones es el de siempre (postorden, izquierda antes que
    /// derecha), así que un error nace en la misma operación y posición.
    fn emit_arith_tree(&mut self, e: &Expr, temp: usize, dst: Option<usize>) {
        use crate::bytecode::Src;
        let (op, left, right) = Self::arith_node(e).expect("is_arith_tree lo garantiza");
        let mut used = temp;
        let mut operand = |c: &mut Self, side: &Expr| {
            if Self::arith_node(side).is_some() {
                let s = c.cur();
                let slot = s.next_slot + used;
                if slot + 1 > s.max_slots {
                    s.max_slots = slot + 1;
                }
                let inner_temp = used;
                used += 1;
                c.emit_arith_tree(side, inner_temp, Some(slot));
                Src::Local(slot)
            } else {
                c.arith_src(side)
            }
        };
        let l = operand(self, left);
        let r = operand(self, right);
        match dst {
            Some(d) => self.emit(OpCode::ArithSet(op, l, r, d), e.line, e.col),
            None => self.emit(OpCode::Arith(op, l, r), e.line, e.col),
        };
    }

    /// Emite un entero constante (para índices/incrementos del `for`).
    fn emit_int(&mut self, n: i64, line: usize, col: usize) {
        let c = self.cur().chunk.add_constant(Value::Int(n));
        self.emit(OpCode::Constant(c), line, col);
    }

    /// Compila el cuerpo de un `for` (M27.2). El escrutinio ya está en un ámbito (`begin_scope`). Casos:
    /// rango `a..b`, y `in` sobre arreglo/string (por índice) o `Map` (por keys/values ordenados).
    /// M433: ¿es `e` la llamada al builtin `split(s, sep)` (también la forma UFCS ya bajada)? Una
    /// función de usuario homónima o una variable `split` lo descartan.
    fn as_split_call<'e>(&self, e: &'e Expr) -> Option<(&'e Expr, &'e Expr)> {
        let ExprKind::Call { callee, args } = &e.kind else { return None };
        let ExprKind::Ident(name) = &callee.kind else { return None };
        // El wrapper `split` del prelude ya llegó bajado al primitivo `__split` (y una llamada UFCS
        // manglada, `string#split`): el nombre pelado es el que cuenta, como en el transpilador.
        let base = name.strip_suffix("#prelude").unwrap_or(name);
        let base = base.rsplit('#').next().unwrap_or(base).trim_start_matches("__");
        if base != "split" || args.len() != 2 || self.indices.contains_key(name.as_str()) || self.name_is_variable(name) {
            return None;
        }
        Some((&args[0], &args[1]))
    }

    /// M433 (N-D4c en la VM): si `s` es `let f = <string>.split(sep);` y el ÚNICO uso posterior de `f`
    /// en el bloque es un `for x in f { … }` (cuyo cuerpo no menciona `f`), emite el string y el
    /// separador a dos locales ocultos y registra `f`; el `for` lo recoge en `emit_for`.
    fn try_fuse_split_let(&mut self, s: &Stmt, rest: &[Stmt], tail: Option<&Expr>) -> Result<Option<String>, CompileError> {
        let StmtKind::Let { name, value, mutable, .. } = &s.kind else { return Ok(None) };
        if *mutable {
            return Ok(None);
        }
        let Some((text, sep)) = self.as_split_call(value) else { return Ok(None) };
        if !crate::ast_uses::split_consumed_only_by_for(name, rest, tail) {
            return Ok(None);
        }
        let slots = self.emit_split_operands(text, sep, s.line, s.col)?;
        self.split_for_fused.insert(name.clone(), slots);
        Ok(Some(name.clone()))
    }

    /// M433: evalúa el string y el separador de un `split` a dos locales ocultos (en ese orden) y
    /// devuelve sus slots; lo comparten el `let` fusionado y el `for x in s.split(sep)` inline.
    fn emit_split_operands(&mut self, text: &Expr, sep: &Expr, line: usize, col: usize) -> Result<(usize, usize), CompileError> {
        self.emit_expr(text)?;
        let text_slot = self.declare_local("$sptext");
        self.emit(OpCode::InitLocal(text_slot), line, col);
        self.emit_expr(sep)?;
        let sep_slot = self.declare_local("$spsep");
        self.emit(OpCode::InitLocal(sep_slot), line, col);
        Ok((text_slot, sep_slot))
    }

    /// M433: el bucle `for x in <split>` con `SplitNext`: `pos` en un local; cada paso empuja el trozo
    /// y el `pos` siguiente, o salta al final al agotarse.
    fn emit_split_for(&mut self, var: &str, text_slot: usize, sep_slot: usize, body: &Block, label: Option<&str>, line: usize, col: usize) -> Result<(), CompileError> {
        self.emit_int(0, line, col);
        let pos_slot = self.declare_local("$sppos");
        self.emit(OpCode::InitLocal(pos_slot), line, col);
        let var_slot = self.declare_local(var);
        let loop_start = self.cur().chunk.code.len();
        let exit = self.emit(OpCode::SplitNext { text: text_slot, sep: sep_slot, pos: pos_slot, target: 0 }, line, col);
        self.emit(OpCode::InitLocal(var_slot), line, col);
        self.begin_loop(label);
        self.emit_block(body)?;
        self.emit(OpCode::Pop, line, col);
        self.continue_here();
        self.emit(OpCode::Jump(loop_start), line, col);
        self.patch_jump(exit);
        self.end_loop();
        Ok(())
    }

    fn emit_for(&mut self, pat: &ForPat, iter: &ForIter, body: &Block, label: Option<&str>, line: usize, col: usize) -> Result<(), CompileError> {
        // Emite: idx (en `idx_slot`) recorre 0..len; cada iteración liga la(s) variable(s) y ejecuta el
        // cuerpo. `bind` genera el código que, dado `idx` en la pila NO, liga la(s) variable(s).
        match iter {
            ForIter::Range { start, end } => {
                let name = match pat { ForPat::Single(n) => n.clone(), _ => unreachable!("checker: un name") };
                self.emit_expr(start)?;
                let i_slot = self.declare_local(&name);
                self.emit(OpCode::InitLocal(i_slot), line, col);
                self.emit_expr(end)?;
                let end_slot = self.declare_local("$end");
                self.emit(OpCode::InitLocal(end_slot), line, col);
                // MM4: si el cuerpo es EXACTAMENTE `s = s + A[k] * B[k];`, emite el kernel
                // DotRange delante del bucle (que sigue completo detrás: es el camino de deopt
                // y el dueño de la semántica de errores). Solo si s/A/B resuelven a locales
                // distintos entre sí y del índice — cualquier otra cosa, bucle normal.
                let dot_at = self.dot_kernel(body, &name, i_slot, end_slot, line, col);
                let loop_start = self.cur().chunk.code.len();
                self.emit(OpCode::GetLocal(i_slot), line, col);
                self.emit(OpCode::GetLocal(end_slot), line, col);
                self.emit(OpCode::Less, line, col);
                let exit = self.emit(OpCode::JumpIfFalse(0), line, col);
                self.emit(OpCode::Pop, line, col);
                self.begin_loop(label);
                self.emit_block(body)?;
                self.emit(OpCode::Pop, line, col);
                self.continue_here();
                // i = i + 1
                self.emit(OpCode::GetLocal(i_slot), line, col);
                self.emit_int(1, line, col);
                self.emit(OpCode::Add, line, col);
                self.emit(OpCode::SetLocal(i_slot), line, col);
                self.emit(OpCode::Jump(loop_start), line, col);
                self.patch_jump(exit);
                self.emit(OpCode::Pop, line, col);
                self.end_loop();
                // MM4: el kernel salta AQUÍ (tras el Pop del bool de la guarda) cuando corre.
                if let Some(at) = dot_at {
                    let after = self.cur().chunk.code.len();
                    if let OpCode::DotRange { exit, .. } = &mut self.cur().chunk.code[at] {
                        *exit = after;
                    }
                }
            }
            ForIter::In(e) => {
                // M433: `for x in f` con `f = s.split(sep)` fusionado, o `for x in s.split(sep)` inline →
                // iterador de split sin materializar el arreglo.
                if let ForPat::Single(var) = pat {
                    let fused = match &e.kind {
                        ExprKind::Ident(n) => self.split_for_fused.get(n).copied(),
                        _ => None,
                    };
                    if let Some((text_slot, sep_slot)) = fused {
                        return self.emit_split_for(var, text_slot, sep_slot, body, label, line, col);
                    }
                    if let Some((text, sep)) = self.as_split_call(e) {
                        let (text_slot, sep_slot) = self.emit_split_operands(text, sep, line, col)?;
                        return self.emit_split_for(var, text_slot, sep_slot, body, label, line, col);
                    }
                }
                // El valor a iterar. Para arreglo/string se recorre por índice; para Map, keys+values.
                self.emit_expr(e)?;
                let is_map = matches!(pat, ForPat::Tuple(_));
                if is_map {
                    // La pila tiene el Map. Duplica-vía-local: guarda el Map y saca keys/values.
                    let map_slot = self.declare_local("$map");
                    self.emit(OpCode::InitLocal(map_slot), line, col);
                    self.emit(OpCode::GetLocal(map_slot), line, col);
                    self.emit(OpCode::MapKeys, line, col);
                    let keys_slot = self.declare_local("$keys");
                    self.emit(OpCode::InitLocal(keys_slot), line, col);
                    self.emit(OpCode::GetLocal(map_slot), line, col);
                    self.emit(OpCode::MapValues, line, col);
                    let vals_slot = self.declare_local("$vals");
                    self.emit(OpCode::InitLocal(vals_slot), line, col);
                    let names = match pat { ForPat::Tuple(ns) => ns.clone(), _ => unreachable!() };
                    let k_slot = names[0].as_ref().map(|n| self.declare_local(n));
                    let v_slot = names[1].as_ref().map(|n| self.declare_local(n));
                    self.emit_counted_loop(keys_slot, body, label, line, col, &mut |c, idx| {
                        if let Some(ks) = k_slot {
                            c.emit(OpCode::GetLocal(keys_slot), line, col);
                            c.emit(OpCode::GetLocal(idx), line, col);
                            c.emit(OpCode::Index, line, col);
                            c.emit(OpCode::InitLocal(ks), line, col);
                        }
                        if let Some(vs) = v_slot {
                            c.emit(OpCode::GetLocal(vals_slot), line, col);
                            c.emit(OpCode::GetLocal(idx), line, col);
                            c.emit(OpCode::Index, line, col);
                            c.emit(OpCode::InitLocal(vs), line, col);
                        }
                    })?;
                } else {
                    let name = match pat { ForPat::Single(n) => n.clone(), _ => unreachable!("checker: un name") };
                    let arr_slot = self.declare_local("$arr");
                    self.emit(OpCode::InitLocal(arr_slot), line, col);
                    let x_slot = self.declare_local(&name);
                    self.emit_counted_loop(arr_slot, body, label, line, col, &mut |c, idx| {
                        c.emit(OpCode::GetLocal(arr_slot), line, col);
                        c.emit(OpCode::GetLocal(idx), line, col);
                        c.emit(OpCode::Index, line, col);
                        c.emit(OpCode::InitLocal(x_slot), line, col);
                    })?;
                }
            }
            // M40.2: iterador de usuario. Evaluamos el iterable una vez (semántica de referencia →
            // `next` muta su estado) y llamamos a `next` hasta que devuelva `None` (tag 1 de Option).
            ForIter::Iter { expr, next_fn } => {
                let &idx = self.indices.get(next_fn).expect("the checker guarantees next");
                self.emit_expr(expr)?;
                let it_slot = self.declare_local("$it");
                self.emit(OpCode::InitLocal(it_slot), line, col);
                let opt_slot = self.declare_local("$opt");
                // Slots de binding según el patrón: un solo nombre, o (M40.2e) una tupla
                // (`enumerate`) que se destructura por posición desde el elemento.
                let (x_slot, tuple_slots): (usize, Vec<Option<usize>>) = match pat {
                    ForPat::Single(n) => (self.declare_local(n), Vec::new()),
                    ForPat::Tuple(names) => {
                        let elem = self.declare_local("$elem");
                        let slots = names.iter().map(|n| n.as_ref().map(|nm| self.declare_local(nm))).collect();
                        (elem, slots)
                    }
                };
                let loop_start = self.cur().chunk.code.len();
                // opt = next(it)
                self.emit(OpCode::GetLocal(it_slot), line, col);
                self.emit(OpCode::Call(idx, 1), line, col);
                self.emit(OpCode::InitLocal(opt_slot), line, col);
                // ¿es Some (tag 0)? Si no (None), salimos.
                self.emit(OpCode::GetLocal(opt_slot), line, col);
                self.emit(OpCode::EnumTagEq(0), line, col);
                let exit = self.emit(OpCode::JumpIfFalse(0), line, col);
                self.emit(OpCode::Pop, line, col); // descartar el bool true
                // x = payload[0] (o la tupla, que luego se destructura)
                self.emit(OpCode::GetLocal(opt_slot), line, col);
                self.emit(OpCode::GetEnumField(0), line, col);
                self.emit(OpCode::InitLocal(x_slot), line, col);
                // M40.2e: destructurar la tupla en sus posiciones (`$elem[i]` → cada nombre).
                for (i, slot) in tuple_slots.iter().enumerate() {
                    if let Some(s) = slot {
                        self.emit(OpCode::GetLocal(x_slot), line, col);
                        self.emit_int(i as i64, line, col);
                        self.emit(OpCode::Index, line, col);
                        self.emit(OpCode::InitLocal(*s), line, col);
                    }
                }
                self.begin_loop(label);
                self.emit_block(body)?;
                self.emit(OpCode::Pop, line, col); // descartar el valor del cuerpo
                self.continue_here();
                self.emit(OpCode::Jump(loop_start), line, col);
                self.patch_jump(exit);
                self.emit(OpCode::Pop, line, col); // descartar el bool false
                self.end_loop();
            }
        }
        Ok(())
    }

    /// MM4: si `body` es exactamente `s = s + A[k] * B[k];` (con `k` = la variable del rango y
    /// s/A/B locales de esta función, distintos entre sí y de `k`), emite el opcode `DotRange`
    /// (con `exit` provisional, parcheado al cerrar el bucle) y devuelve su índice. Si no, `None`.
    fn dot_kernel(
        &mut self,
        body: &Block,
        k: &str,
        k_slot: usize,
        end_slot: usize,
        line: usize,
        col: usize,
    ) -> Option<usize> {
        // La forma sintáctica: una sola sentencia, sin expresión de cola.
        if body.statements.len() != 1 || body.tail.is_some() {
            return None;
        }
        let StmtKind::Assign { target, value } = &body.statements[0].kind else { return None };
        let ExprKind::Ident(s) = &target.kind else { return None };
        let ExprKind::Binary { op: BinaryOp::Add, left, right } = &value.kind else { return None };
        let ExprKind::Ident(s2) = &left.kind else { return None };
        if s2 != s {
            return None;
        }
        let ExprKind::Binary { op: BinaryOp::Mul, left: fa, right: fb } = &right.kind else { return None };
        let (a, ka) = dot_index_shape(fa)?;
        let (b, kb) = dot_index_shape(fb)?;
        if ka != k || kb != k {
            return None;
        }
        // Los cuatro nombres deben ser locales DISTINTOS (un alias con el índice o el acumulador
        // cambiaría la semántica del kernel; el bucle normal lo cubre igual).
        if s == a || s == b || s == k || a == k || b == k {
            return None;
        }
        let acc = self.resolve_local(s)?;
        let a_slot = self.resolve_local(a)?;
        let b_slot = self.resolve_local(b)?;
        let at = self.emit(
            OpCode::DotRange { acc, a: a_slot, b: b_slot, k: k_slot, end: end_slot, exit: 0 },
            line,
            col,
        );
        Some(at)
    }

    /// Emite un bucle `idx: 0..len(arr_slot)` que, en cada iteración, ejecuta `bind` (que liga la(s)
    /// variable(s)), el cuerpo, e incrementa `idx`. Compartido por los casos arreglo/string y Map.
    fn emit_counted_loop(
        &mut self,
        arr_slot: usize,
        body: &Block,
        label: Option<&str>,
        line: usize,
        col: usize,
        bind: &mut dyn FnMut(&mut Self, usize),
    ) -> Result<(), CompileError> {
        self.emit_int(0, line, col);
        let idx_slot = self.declare_local("$idx");
        self.emit(OpCode::InitLocal(idx_slot), line, col);
        self.emit(OpCode::GetLocal(arr_slot), line, col);
        self.emit(OpCode::Len, line, col);
        let len_slot = self.declare_local("$len");
        self.emit(OpCode::InitLocal(len_slot), line, col);
        let loop_start = self.cur().chunk.code.len();
        self.emit(OpCode::GetLocal(idx_slot), line, col);
        self.emit(OpCode::GetLocal(len_slot), line, col);
        self.emit(OpCode::Less, line, col);
        let exit = self.emit(OpCode::JumpIfFalse(0), line, col);
        self.emit(OpCode::Pop, line, col);
        bind(self, idx_slot); // liga la(s) variable(s) de la iteración
        self.begin_loop(label);
        self.emit_block(body)?;
        self.emit(OpCode::Pop, line, col);
        self.continue_here();
        self.emit(OpCode::GetLocal(idx_slot), line, col);
        self.emit_int(1, line, col);
        self.emit(OpCode::Add, line, col);
        self.emit(OpCode::SetLocal(idx_slot), line, col);
        self.emit(OpCode::Jump(loop_start), line, col);
        self.patch_jump(exit);
        self.emit(OpCode::Pop, line, col);
        self.end_loop();
        Ok(())
    }

    fn end_scope(&mut self, saved_slot: usize) {
        let s = self.cur();
        s.scope_depth -= 1;
        let d = s.scope_depth;
        s.locals.retain(|l| l.depth <= d);
        // Recuperamos los slots del ámbito para reutilizarlos. (Las marcas de
        // 'capturado' NO se borran: el slot, si se reusa, sigue boxeado, lo cual es
        // conservador pero correcto.)
        s.next_slot = saved_slot;
    }

    /// Parchea un salto previamente emitido para que apunte al final actual.
    /// M191: abre un bucle (antes de emitir su cuerpo).
    fn begin_loop(&mut self, label: Option<&str>) {
        self.cur().loops.push(LoopCtx { label: label.map(str::to_string), ..LoopCtx::default() });
    }

    /// M308: el índice (en `loops`) del bucle al que apunta un `break`/`continue`: el más interno
    /// sin etiqueta, o el etiquetado así (el checker garantiza que existe).
    fn loop_target(&mut self, label: Option<&str>) -> usize {
        let loops = &self.cur().loops;
        match label {
            None => loops.len().checked_sub(1).expect("the checker keeps break inside a loop"),
            Some(l) => loops.iter().rposition(|c| c.label.as_deref() == Some(l)).expect("the checker validates loop labels"),
        }
    }

    /// M191: el punto al que salta `continue` — justo tras el `Pop` del valor del cuerpo, antes
    /// del paso del bucle (incremento / siguiente `next`) y del salto al inicio.
    fn continue_here(&mut self) {
        let jumps = std::mem::take(&mut self.cur().loops.last_mut().expect("loop open").continues);
        for j in jumps {
            self.patch_jump(j);
        }
    }

    /// M191: cierra el bucle en el punto al que salta `break` — tras el `Pop` de la condición
    /// de salida, con la pila como al entrar.
    fn end_loop(&mut self) {
        let ctx = self.cur().loops.pop().expect("loop open");
        for j in ctx.breaks {
            self.patch_jump(j);
        }
        debug_assert!(ctx.continues.is_empty(), "continue_here must run before end_loop");
    }

    fn patch_jump(&mut self, at: usize) {
        let s = self.cur();
        let target = s.chunk.code.len();
        s.chunk.code[at] = match s.chunk.code[at] {
            OpCode::Jump(_) => OpCode::Jump(target),
            OpCode::JumpIfFalse(_) => OpCode::JumpIfFalse(target),
            OpCode::SplitNext { text, sep, pos, .. } => OpCode::SplitNext { text, sep, pos, target },
            _ => unreachable!("patch_jump about one instrucción what no es salto"),
        };
    }

    // ----- Emisión -----

    fn emit_block(&mut self, block: &Block) -> Result<(), CompileError> {
        let saved = self.begin_scope();
        let mut fused_here: Vec<String> = Vec::new();
        for (i, stmt) in block.statements.iter().enumerate() {
            // M433: `let f = s.split(sep)` consumido SOLO por `for x in f` → sin arreglo.
            if let Some(name) = self.try_fuse_split_let(stmt, &block.statements[i + 1..], block.tail.as_deref())? {
                fused_here.push(name);
                continue;
            }
            self.emit_stmt(stmt)?;
        }
        for name in fused_here {
            self.split_for_fused.remove(&name);
        }
        match &block.tail {
            Some(e) => self.emit_expr(e)?,
            None => {
                self.emit(OpCode::Unit, block.line, block.col);
            }
        }
        self.end_scope(saved);
        Ok(())
    }

    /// Baja un `match` a bytecode (M5.3): guarda el escrutinio en un local temporal y
    /// emite una **cadena de decisión** —probar el tag de cada variante, ligar su
    /// payload, ejecutar el cuerpo y saltar al final—. El valor del brazo que casa
    /// queda en la pila (el `match` es una expresión).
    /// Emite el test + los bindings de un patrón (M40.1c, recursivo) contra el valor guardado en el
    /// local `val_slot`. Cada `EnumTagEq` que puede fallar añade su salto a `to_next` (dejando UN
    /// bool); en runtime el primer fallo salta y deja exactamente un bool → el llamador lo limpia con
    /// un solo `Pop`. Un `Wildcard` no emite nada (siempre casa); un `Binding` liga sin test. Las
    /// posiciones anidadas las baja `emit_subpattern`.
    fn emit_pattern_test(&mut self, pat: &Pattern, val_slot: usize, to_next: &mut Vec<usize>, line: usize, col: usize) -> Result<(), CompileError> {
        match &pat.kind {
            PatternKind::Wildcard => {}
            PatternKind::Binding(name) => {
                self.emit(OpCode::GetLocal(val_slot), line, col);
                let slot = self.declare_local(name);
                self.emit(OpCode::InitLocal(slot), line, col);
            }
            PatternKind::Variant { enum_name, variant, subpatterns } => {
                let (_, vmap) = self.enums.get(enum_name).expect("el checker registró el enum");
                let (tag, _arity) = *vmap.get(variant).expect("el checker validó la variant");
                // ¿Es esta la variante? Si no, al siguiente brazo (dejando el bool).
                self.emit(OpCode::GetLocal(val_slot), line, col);
                self.emit(OpCode::EnumTagEq(tag), line, col);
                to_next.push(self.emit(OpCode::JumpIfFalse(0), line, col));
                self.emit(OpCode::Pop, line, col); // casó → descartar el bool true
                // Cada posición del payload: se extrae a un temporal y se casa recursivamente.
                for (i, sub) in subpatterns.iter().enumerate() {
                    if matches!(sub.kind, PatternKind::Wildcard) {
                        continue; // `_` no liga ni testea → no hace falta extraerlo
                    }
                    self.emit(OpCode::GetLocal(val_slot), line, col);
                    self.emit(OpCode::GetEnumField(i), line, col);
                    self.emit_subpattern(sub, to_next, line, col)?;
                }
            }
            PatternKind::Struct { fields, .. } => {
                // M40.1d: sin tag (un struct siempre casa por tipo, garantizado por el checker); se
                // extrae cada campo listado con `GetField` a un temporal y se casa recursivamente.
                for (fname, fpat) in fields {
                    if matches!(fpat.kind, PatternKind::Wildcard) {
                        continue;
                    }
                    self.emit(OpCode::GetLocal(val_slot), line, col);
                    let id = self.field_id(fname);
                    self.emit(OpCode::GetField(id), line, col);
                    self.emit_subpattern(fpat, to_next, line, col)?;
                }
            }
            // M310: tupla = arreglo en runtime; cada posición se indexa a un temporal y se casa.
            PatternKind::Tuple(subs) => {
                for (i, sub) in subs.iter().enumerate() {
                    if matches!(sub.kind, PatternKind::Wildcard) {
                        continue;
                    }
                    self.emit(OpCode::GetLocal(val_slot), line, col);
                    self.emit_int(i as i64, line, col);
                    self.emit(OpCode::Index, line, col);
                    self.emit_subpattern(sub, to_next, line, col)?;
                }
            }
            // M310: literal = igualdad; si no casa, al siguiente brazo (dejando el bool).
            PatternKind::Literal(e) => {
                self.emit(OpCode::GetLocal(val_slot), line, col);
                self.emit_expr(e)?;
                self.emit(OpCode::Equal, line, col);
                to_next.push(self.emit(OpCode::JumpIfFalse(0), line, col));
                self.emit(OpCode::Pop, line, col);
            }
        }
        Ok(())
    }

    /// El valor de una posición de un patrón está en la cima de la pila: lo guarda en un local y
    /// casa el sub-patrón contra él. M454: un `Binding` ES ese local (antes se extraía a un
    /// temporal `$sub` y se copiaba al nombre: una instrucción y un clon por ligadura); cualquier
    /// otro sub-patrón va a un temporal `$sub` y se recurre.
    fn emit_subpattern(&mut self, sub: &Pattern, to_next: &mut Vec<usize>, line: usize, col: usize) -> Result<(), CompileError> {
        if let PatternKind::Binding(name) = &sub.kind {
            let slot = self.declare_local(name);
            self.emit(OpCode::InitLocal(slot), line, col);
            return Ok(());
        }
        let sub_slot = self.declare_local("$sub");
        self.emit(OpCode::InitLocal(sub_slot), line, col);
        self.emit_pattern_test(sub, sub_slot, to_next, line, col)
    }

    fn emit_match(&mut self, scrutinee: &Expr, arms: &[MatchArm], line: usize, col: usize) -> Result<(), CompileError> {
        // El escrutinio se evalúa UNA vez y se guarda en un local temporal: así se lee
        // su tag y su payload sin reevaluarlo, y queda rooteado para el GC mientras
        // dura el match. El nombre `$match` no es un identificador válido, no choca.
        self.emit_expr(scrutinee)?;
        let saved = self.begin_scope();
        let scrut_slot = self.declare_local("$match");
        self.emit(OpCode::InitLocal(scrut_slot), line, col);

        let mut to_end: Vec<usize> = Vec::new();
        let mut has_catchall = false;

        for arm in arms {
            let (aline, acol) = (arm.line, arm.col);
            // Saltos que van al SIGUIENTE brazo (test de variante fallido, o guarda falsa). Cada uno
            // deja UN bool en la pila; en runtime se toma como mucho uno → un solo `Pop` los limpia.
            let mut to_next: Vec<usize> = Vec::new();
            // Ámbito del brazo (bindings + guarda + cuerpo). `InitLocal` boxea el slot si una closure
            // del cuerpo lo captura. `end_scope` es solo compile-time → saltar por encima es seguro.
            let arm_saved = self.begin_scope();
            // Emite los tests + bindings del patrón (recursivo, M40.1c) contra el valor del escrutinio.
            self.emit_pattern_test(&arm.pattern, scrut_slot, &mut to_next, aline, acol)?;
            // Guarda (M40.1a): si es falsa, al siguiente brazo (dejando su bool). Con los bindings del
            // patrón ya en ámbito. Un brazo con guarda NO es catch-all (puede no casar).
            if let Some(g) = &arm.guard {
                self.emit_expr(g)?;
                to_next.push(self.emit(OpCode::JumpIfFalse(0), aline, acol));
                self.emit(OpCode::Pop, aline, acol); // guarda true
            } else if matches!(arm.pattern.kind, PatternKind::Wildcard | PatternKind::Binding(_)) {
                has_catchall = true;
            }
            self.emit_expr(&arm.body)?;
            self.end_scope(arm_saved);
            to_end.push(self.emit(OpCode::Jump(0), aline, acol));
            // Etiqueta del siguiente brazo: cada salto de `to_next` cae aquí dejando un bool → 1 Pop.
            for j in &to_next {
                self.patch_jump(*j);
            }
            if !to_next.is_empty() {
                self.emit(OpCode::Pop, aline, acol);
            }
        }

        // Sin catch-all, el checker probó que las variantes cubren todo; si aun así no
        // casara ninguna (un bug), el trap lo señala en vez de corromper la pila.
        if !has_catchall {
            self.emit(OpCode::MatchFail, line, col);
        }
        for j in to_end {
            self.patch_jump(j);
        }
        self.end_scope(saved);
        Ok(())
    }

    /// Baja el operador `expr?` a bytecode (M6.3). Guarda el Result/Option en un local
    /// temporal; si su tag es 0 (`Ok`/`Some`) desempaqueta el payload, si no
    /// (`Err`/`None`) **retorna** ese valor de la función. Reusa los opcodes de enum y
    /// el `Return`; no hace falta uno nuevo.
    fn emit_try(&mut self, inner: &Expr, line: usize, col: usize) -> Result<(), CompileError> {
        self.emit_expr(inner)?;
        let saved = self.begin_scope();
        let slot = self.declare_local("$try");
        self.emit(OpCode::InitLocal(slot), line, col);

        // ¿Es el caso de éxito (tag 0)? El prelude declara Ok/Some primero.
        self.emit(OpCode::GetLocal(slot), line, col);
        self.emit(OpCode::EnumTagEq(0), line, col);
        let to_err = self.emit(OpCode::JumpIfFalse(0), line, col);
        // Éxito: desempaquetar el payload[0].
        self.emit(OpCode::Pop, line, col); // descartar el bool true
        self.emit(OpCode::GetLocal(slot), line, col);
        self.emit(OpCode::GetEnumField(0), line, col);
        let to_end = self.emit(OpCode::Jump(0), line, col);
        // Error: retornar el Err/None tal cual desde la función.
        self.patch_jump(to_err);
        self.emit(OpCode::Pop, line, col); // descartar el bool false
        self.emit(OpCode::GetLocal(slot), line, col);
        self.emit(OpCode::Return, line, col);

        self.patch_jump(to_end);
        self.end_scope(saved);
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Stmt) -> Result<(), CompileError> {
        let (line, col) = (stmt.line, stmt.col);
        match &stmt.kind {
            StmtKind::Let { name, value, .. } => {
                // Compilamos el inicializador ANTES de declarar (para que no se vea
                // a sí misma), luego inicializamos su slot (InitLocal estrena celda
                // si el slot está boxeado).
                self.emit_expr(value)?;
                let slot = self.declare_local(name);
                self.emit(OpCode::InitLocal(slot), line, col);
            }
            // M27.1: desestructuración de tupla. La tupla es un arreglo → se guarda en un temp y se
            // liga cada nombre por índice (`$tuple` no es un identificador válido, no choca).
            StmtKind::LetTuple { names, value, .. } => {
                self.emit_expr(value)?;
                let tup_slot = self.declare_local("$tuple");
                self.emit(OpCode::InitLocal(tup_slot), line, col);
                for (i, n) in names.iter().enumerate() {
                    if let Some(name) = n {
                        self.emit(OpCode::GetLocal(tup_slot), line, col);
                        let cidx = self.cur().chunk.add_constant(Value::Int(i as i64));
                        self.emit(OpCode::Constant(cidx), line, col);
                        self.emit(OpCode::Index, line, col);
                        let slot = self.declare_local(name);
                        self.emit(OpCode::InitLocal(slot), line, col);
                    }
                }
            }
            // M27.2: bucle `for`. Se compila a un bucle contado con locales temporales (`$…`, no chocan).
            StmtKind::For { pat, iter, body, label } => {
                let saved = self.begin_scope();
                self.emit_for(pat, iter, body, label.as_deref(), line, col)?;
                self.end_scope(saved);
            }
            StmtKind::Assign { target, value } => match &target.kind {
                // x = e  → a un local, a un upvalue, según resuelva el nombre.
                ExprKind::Ident(name) => {
                    // PERFORMANCE §33: `x = <árbol aritmético>` escribe el resultado en el local
                    // sin pasar por la pila.
                    if let Some(slot) = self.resolve_local(name) {
                        if self.is_arith_tree(value) && const_fold(value).is_none() {
                            self.emit_arith_tree(value, 0, Some(slot));
                            return Ok(());
                        }
                    }
                    self.emit_expr(value)?;
                    if let Some(slot) = self.resolve_local(name) {
                        self.emit(OpCode::SetLocal(slot), line, col);
                    } else {
                        let depth = self.scopes.len() - 1;
                        let up = self.resolve_upvalue(depth, name).expect("el checker garantiza la variable");
                        self.emit(OpCode::SetUpvalue(up), line, col);
                    }
                }
                // a[i] = e  → arreglo, índice, valor, SetIndex (consume los tres).
                ExprKind::Index { array, index } => {
                    self.emit_expr(array)?;
                    self.emit_expr(index)?;
                    self.emit_expr(value)?;
                    self.emit(OpCode::SetIndex, line, col);
                }
                // p.x = e  → struct, valor, SetField.
                ExprKind::Field { object, name } => {
                    self.emit_expr(object)?;
                    self.emit_expr(value)?;
                    let id = self.field_id(name);
                    self.emit(OpCode::SetField(id), line, col);
                }
                _ => unreachable!("the checker guarantees an lvalue"),
            },
            StmtKind::Return { value } => {
                match value {
                    Some(e) => self.emit_expr(e)?,
                    None => {
                        self.emit(OpCode::Unit, line, col);
                    }
                }
                self.emit(OpCode::Return, line, col);
            }
            // M191: un salto con destino pendiente; el bucle lo parchea. La pila de operandos
            // está limpia aquí (el checker solo admite break/continue en la espina de sentencias:
            // cond/escrutinio ya consumidos, locales en el register file), así que basta el Jump.
            StmtKind::Break { label } => {
                let j = self.emit(OpCode::Jump(0), line, col);
                let t = self.loop_target(label.as_deref());
                self.cur().loops[t].breaks.push(j);
            }
            StmtKind::Continue { label } => {
                let j = self.emit(OpCode::Jump(0), line, col);
                let t = self.loop_target(label.as_deref());
                self.cur().loops[t].continues.push(j);
            }
            StmtKind::Expr(e) => {
                self.emit_expr(e)?;
                self.emit(OpCode::Pop, line, col); // su valor se descarta
            }
        }
        Ok(())
    }

    fn emit_expr(&mut self, expr: &Expr) -> Result<(), CompileError> {
        let (line, col) = (expr.line, expr.col);
        // Opt.12: plegado de constantes. Una (sub)expresión hecha solo de literales y
        // operaciones que NO pueden fallar en runtime se evalúa en compilación y se
        // emite como una única constante (`1 + 2` → `3`, `24 * 60 * 60` → `86400`).
        // Lo que puede trapear (división/módulo por cero, overflow del int checked) se
        // deja sin plegar → la semántica es idéntica y el oráculo VM↔intérprete no lo ve.
        if matches!(&expr.kind, ExprKind::Binary { .. } | ExprKind::Unary { .. }) {
            if let Some(v) = const_fold(expr) {
                match v {
                    Value::Bool(true) => self.emit(OpCode::True, line, col),
                    Value::Bool(false) => self.emit(OpCode::False, line, col),
                    v => {
                        let idx = self.cur().chunk.add_constant(v);
                        self.emit(OpCode::Constant(idx), line, col)
                    }
                };
                return Ok(());
            }
        }
        match &expr.kind {
            ExprKind::Int(v, _) => {
                let idx = self.cur().chunk.add_constant(Value::Int(*v));
                self.emit(OpCode::Constant(idx), line, col);
            }
            ExprKind::Float(v) => {
                let idx = self.cur().chunk.add_constant(Value::Float(*v));
                self.emit(OpCode::Constant(idx), line, col);
            }
            ExprKind::Str(s) => {
                let idx = self.cur().chunk.add_constant(Value::Str(s.clone()));
                self.emit(OpCode::Constant(idx), line, col);
            }
            ExprKind::Char(c) => {
                let idx = self.cur().chunk.add_constant(Value::Char(*c));
                self.emit(OpCode::Constant(idx), line, col);
            }
            ExprKind::Bytes(b) => {
                let idx = self.cur().chunk.add_constant(Value::Bytes(std::rc::Rc::new(b.clone())));
                self.emit(OpCode::Constant(idx), line, col);
            }
            ExprKind::Bool(true) => {
                self.emit(OpCode::True, line, col);
            }
            ExprKind::Bool(false) => {
                self.emit(OpCode::False, line, col);
            }

            ExprKind::Ident(name) => {
                if let Some(slot) = self.resolve_local(name) {
                    self.emit(OpCode::GetLocal(slot), line, col);
                } else {
                    let depth = self.scopes.len() - 1;
                    if let Some(up) = self.resolve_upvalue(depth, name) {
                        self.emit(OpCode::GetUpvalue(up), line, col);
                    } else if let Some(e) = self.consts.get(name).cloned() {
                        // M27.5: una constante de nivel superior → su literal, compilado en el sitio
                        // (M274: un arreglo constante se construye de nuevo en cada uso).
                        self.emit_expr(&e)?;
                    } else {
                        // No es variable ni upvalue ni constante: un nombre de función como valor.
                        let idx = *self.indices.get(name).expect("the checker guarantees the name");
                        self.emit(OpCode::Function(idx), line, col);
                    }
                }
            }

            ExprKind::Unary { op, expr: inner } => {
                self.emit_expr(inner)?;
                let opc = match op {
                    UnaryOp::Neg => OpCode::Negate,
                    UnaryOp::Not => OpCode::Not,
                    UnaryOp::BitNot => OpCode::BitNot, // M19.3a
                };
                self.emit(opc, line, col);
            }

            // Lógicos con cortocircuito (JumpIfFalse ojea la condición).
            ExprKind::Binary { op: BinaryOp::And, left, right } => {
                self.emit_expr(left)?;
                let jump = self.emit(OpCode::JumpIfFalse(0), line, col);
                self.emit(OpCode::Pop, line, col);
                self.emit_expr(right)?;
                self.patch_jump(jump);
            }
            ExprKind::Binary { op: BinaryOp::Or, left, right } => {
                self.emit_expr(left)?;
                let to_else = self.emit(OpCode::JumpIfFalse(0), line, col);
                let to_end = self.emit(OpCode::Jump(0), line, col);
                self.patch_jump(to_else);
                self.emit(OpCode::Pop, line, col);
                self.emit_expr(right)?;
                self.patch_jump(to_end);
            }

            ExprKind::Binary { .. } if self.is_arith_tree(expr) => {
                self.emit_arith_tree(expr, 0, None);
            }
            ExprKind::Binary { op, left, right } => {
                self.emit_expr(left)?;
                self.emit_expr(right)?;
                let opc = match op {
                    BinaryOp::Add => OpCode::Add,
                    BinaryOp::Sub => OpCode::Sub,
                    BinaryOp::Mul => OpCode::Mul,
                    BinaryOp::Div => OpCode::Div,
                    BinaryOp::Rem => OpCode::Rem,
                    BinaryOp::Eq => OpCode::Equal,
                    BinaryOp::Ne => OpCode::NotEqual,
                    BinaryOp::Lt => OpCode::Less,
                    BinaryOp::Le => OpCode::LessEqual,
                    BinaryOp::Gt => OpCode::Greater,
                    BinaryOp::Ge => OpCode::GreaterEqual,
                    // Bit a bit (M19.3a).
                    BinaryOp::BitAnd => OpCode::BitAnd,
                    BinaryOp::BitOr => OpCode::BitOr,
                    BinaryOp::BitXor => OpCode::BitXor,
                    BinaryOp::Shl => OpCode::Shl,
                    BinaryOp::Shr => OpCode::Shr,
                    BinaryOp::And | BinaryOp::Or => unreachable!("cubiertos arriba"),
                };
                self.emit(opc, line, col);
            }

            ExprKind::If { cond, then_branch, else_branch } => {
                self.emit_expr(cond)?;
                let to_else = self.emit(OpCode::JumpIfFalse(0), line, col);
                self.emit(OpCode::Pop, line, col);
                self.emit_block(then_branch)?;
                let to_end = self.emit(OpCode::Jump(0), line, col);

                self.patch_jump(to_else);
                self.emit(OpCode::Pop, line, col);
                match else_branch {
                    Some(else_e) => self.emit_expr(else_e)?,
                    None => {
                        self.emit(OpCode::Unit, line, col);
                    }
                }
                self.patch_jump(to_end);
            }

            ExprKind::While { cond, body, label } => {
                let loop_start = self.cur().chunk.code.len();
                self.emit_expr(cond)?;
                let exit = self.emit(OpCode::JumpIfFalse(0), line, col);
                self.emit(OpCode::Pop, line, col); // cond true → descartarla
                self.begin_loop(label.as_deref());
                self.emit_block(body)?;
                self.emit(OpCode::Pop, line, col); // descartar el valor del cuerpo
                self.continue_here();
                self.emit(OpCode::Jump(loop_start), line, col); // salto hacia atrás
                self.patch_jump(exit);
                self.emit(OpCode::Pop, line, col); // cond false → descartarla
                self.end_loop();
                self.emit(OpCode::Unit, line, col); // el while vale unit
            }

            ExprKind::Block(b) => self.emit_block(b)?,

            ExprKind::Match { scrutinee, arms } => self.emit_match(scrutinee, arms, line, col)?,

            ExprKind::Try(inner) => self.emit_try(inner, line, col)?,

            // M27.1: una tupla `(a, b, …)` se compila como un arreglo (erasure).
            ExprKind::ArrayLit(elems) | ExprKind::TupleLit(elems) => {
                for e in elems {
                    self.emit_expr(e)?;
                }
                self.emit(OpCode::MakeArray(elems.len()), line, col);
            }

            // M48.2: literal de Map `[k: v, …]` → `Map.new()` + `insert` por par. Como `MapInsert`
            // consume el handle (deja unit) y no hay `Dup`, se guarda el Map en un local temporal y se
            // recupera al final (mismo patrón que el escrutinio del `match`).
            ExprKind::MapLit(pares) => {
                self.emit(OpCode::MapNew, line, col);
                if pares.is_empty() {
                    // `[:]` — el Map vacío; ya está en la pila.
                } else {
                    let slot = self.declare_local("$maplit");
                    self.emit(OpCode::InitLocal(slot), line, col);
                    for (k, v) in pares {
                        self.emit(OpCode::GetLocal(slot), line, col);
                        self.emit_expr(k)?;
                        self.emit_expr(v)?;
                        self.emit(OpCode::MapInsert, line, col);
                        self.emit(OpCode::Pop, line, col); // insert devuelve unit
                    }
                    self.emit(OpCode::GetLocal(slot), line, col);
                }
            }

            // M27.4: conversión numérica `as`. El destino ya lo normalizó el checker (int/float/char).
            ExprKind::Cast { expr: inner, ty } => {
                self.emit_expr(inner)?;
                let target = match ty {
                    Type::Float => CastTarget::Float,
                    Type::Char => CastTarget::Char,
                    Type::UInt(w) => CastTarget::UInt(*w), // M28.3
                    _ => CastTarget::Int, // Type::Int (el checker solo permite int/float/char/uint)
                };
                self.emit(OpCode::Cast(target), line, col);
            }

            ExprKind::Index { array, index } => {
                // M391: `C[i]` sobre un const arreglo de escalares → el arreglo compartido.
                if !self.emit_shared_const(array, line, col) {
                    self.emit_expr(array)?;
                }
                self.emit_expr(index)?;
                self.emit(OpCode::Index, line, col);
            }

            ExprKind::StructLit { name, fields } => {
                let (idx, field_names) = self.structs.get(name).expect("the checker registered the struct");
                let idx = *idx;
                let field_names = field_names.clone(); // suelta el préstamo de self
                // Emitimos los valores en ORDEN DE DECLARACIÓN (así MakeStruct los
                // empareja con los nombres de campo de la tabla).
                for fname in &field_names {
                    let value_expr = fields
                        .iter()
                        .find(|(n, _)| n == fname)
                        .map(|(_, e)| e)
                        .expect("the checker guarantees the field");
                    self.emit_expr(value_expr)?;
                }
                self.emit(OpCode::MakeStruct(idx), line, col);
            }

            ExprKind::EnumLit { enum_name, variant, args } => {
                let (enum_id, variant_map) = self.enums.get(enum_name).expect("el checker registró el enum");
                let enum_id = *enum_id;
                let (tag, _arity) = *variant_map.get(variant).expect("el checker validó la variant");
                // Emitimos el payload en orden; MakeEnum saca esos valores y arma el enum.
                for a in args {
                    self.emit_expr(a)?;
                }
                self.emit(OpCode::MakeEnum(enum_id, tag), line, col);
            }

            ExprKind::Field { object, name } => {
                // M27.1: un nombre de campo numérico es un acceso a tupla `t.0` → índice del arreglo.
                if let Ok(idx) = name.parse::<i64>() {
                    self.emit_expr(object)?;
                    let cidx = self.cur().chunk.add_constant(Value::Int(idx));
                    self.emit(OpCode::Constant(cidx), line, col);
                    self.emit(OpCode::Index, line, col);
                } else {
                    self.emit_expr(object)?;
                    let id = self.field_id(name);
                    self.emit(OpCode::GetField(id), line, col);
                }
            }

            ExprKind::Func(fe) => {
                // Compilamos la función anónima en línea (en su propio ámbito, que ve
                // a los envolventes para resolver upvalues), y emitimos un Closure si
                // capturó algo, o un Function simple si no.
                let fn_index = self.n_named + fe.id;
                self.compile_function(fn_index, &fe.params, &fe.body, fe.line, fe.col, format!("<fn#{}>", fe.id))?;
                let has_upvalues = !self.functions[fn_index].as_ref().unwrap().upvalues.is_empty();
                if has_upvalues {
                    self.emit(OpCode::Closure(fn_index), line, col);
                } else {
                    self.emit(OpCode::Function(fn_index), line, col);
                }
            }

            ExprKind::Call { callee, args } => self.emit_call(callee, args, line, col)?,
        }
        Ok(())
    }

    /// Emite una llamada. Distingue el camino **directo** (un builtin o una función
    /// global, identificada por nombre y no tapada por una variable) del **indirecto**
    /// (un valor-función en la pila), que usa `CallValue` (M4.1).
    fn emit_call(&mut self, callee: &Expr, args: &[Expr], line: usize, col: usize) -> Result<(), CompileError> {
        // M48.1: función asociada `Tipo.fn(args)` (`Map.new()`, `Channel.new()`, `Channel.bounded(n)`):
        // se empujan los argumentos y se emite el opcode que declara el registro (`MapNew`/`ChannelNew`/
        // `ChannelNewBounded`). No es UFCS (el checker no la baja) → llega como `Call(Field)` intacta.
        if let ExprKind::Field { object, name } = &callee.kind {
            if let ExprKind::Ident(tn) = &object.kind {
                if let Some(assoc) = crate::builtins::assoc_lookup(tn, name) {
                    for arg in args {
                        self.emit_expr(arg)?;
                    }
                    self.emit(assoc.opcode.clone(), line, col);
                    return Ok(());
                }
            }
        }
        if let ExprKind::Ident(name) = &callee.kind {
            // Solo es directo si el nombre NO es una variable (local o upvalue).
            if !self.name_is_variable(name) {
                // M48.1: `Channel.new()`/`Channel.bounded(n)` (antes `channel()`/`channel(n)`) bajan por la
                // rama de funciones asociadas de arriba (`Call(Field)` → `ChannelNew`/`ChannelNewBounded`).
                // M12.3: `scope(body)` se baja a ScopeBegin; body(); ScopeEnd. Se trata aparte porque el
                // cuerpo se llama ENTRE los dos opcodes de scope (para poseer las tareas que lance) — no es
                // un builtin ordinario que reciba sus args en la pila. La llamada al cuerpo NO está en
                // posición de cola (la sigue ScopeEnd), así que el peephole de TCO no la toca.
                if name == "scope" {
                    self.emit(OpCode::ScopeBegin, line, col);
                    self.emit_expr(&args[0])?;        // el cuerpo: un valor-función fn() -> R
                    self.emit(OpCode::CallValue(0), line, col);
                    self.emit(OpCode::ScopeEnd, line, col);
                    return Ok(());
                }
                // M12.3: `join` es ad-hoc polimórfico (string vs Task). El opcode lo decide la ARIDAD:
                // 1 argumento → unir una Task (TaskJoin); 2 → unir un [string] (Join). El checker ya validó
                // los tipos; aquí basta la forma.
                if name == "join" && args.len() == 1 {
                    self.emit_expr(&args[0])?;
                    self.emit(OpCode::TaskJoin, line, col);
                    return Ok(());
                }
                // V2: `__concat(a, b, …)` (generado por el checker al aplanar cadenas de `+` de
                // strings) → `ConcatN(argc)`. Special-case por la aridad VARIABLE (la fila de la
                // tabla lleva un opcode placeholder), como `channel`/`join`.
                if name == "__concat" {
                    for arg in args {
                        self.emit_expr(arg)?;
                    }
                    self.emit(OpCode::ConcatN(args.len()), line, col);
                    return Ok(());
                }
                // Builtin: el opcode lo da el registro único (`src/builtins.rs`).
                if let Some(b) = crate::builtins::lookup(name) {
                    for (i, arg) in args.iter().enumerate() {
                        // M391: `C.len()` / `C.contains(x)` leen el arreglo compartido del const.
                        if i == 0 && matches!(name.as_str(), "len" | "contains") && self.emit_shared_const(arg, line, col) {
                            continue;
                        }
                        self.emit_expr(arg)?;
                    }
                    self.emit(b.opcode.clone(), line, col);
                    return Ok(());
                }
                // M41: función externa (FFI) → CallExtern. Sus argumentos van a la pila como en una
                // llamada ordinaria; la VM los marshala y llama a la librería C.
                if let Some(&idx) = self.extern_indices.get(name) {
                    for arg in args {
                        self.emit_expr(arg)?;
                    }
                    self.emit(OpCode::CallExtern(idx, args.len()), line, col);
                    return Ok(());
                }
                if let Some(&idx) = self.indices.get(name) {
                    for (i, arg) in args.iter().enumerate() {
                        // M396 (rayplay #168): un const arreglo a un parámetro de solo lectura va compartido.
                        if self.readonly.contains(&(name.clone(), i)) && self.emit_shared_const(arg, line, col) {
                            continue;
                        }
                        self.emit_expr(arg)?;
                    }
                    self.emit(OpCode::Call(idx, args.len()), line, col);
                    return Ok(());
                }
            }
        }

        // Indirecto: primero el valor-función, luego los argumentos, luego CallValue.
        self.emit_expr(callee)?;
        for arg in args {
            self.emit_expr(arg)?;
        }
        self.emit(OpCode::CallValue(args.len()), line, col);
        Ok(())
    }
}

/// Optimización de **llamadas en cola** (M13.3b): un *peephole* que convierte cada `Call`/`CallValue`
/// cuya continuación es un `Return` en `TailCall`/`TailCallValue`. Si tras la llamada el control va
/// directo a `Return` —o a saltos incondicionales que acaban en `Return`—, el valor de la llamada se
/// retorna **tal cual**: es una llamada en cola, y reutilizar el marco no cambia el resultado.
///
/// El compilador ya emite ese patrón de forma natural: la rama-else de un `if` cae al `Return` final
/// de la función, una rama-then salta a él, un `return e` lo emite tras `e`. Por eso basta con
/// reconocer el patrón en el bytecode ya generado, sin tocar la emisión.
/// V9 (ronda 5): el CIERRE del bucle contado. Corre tras la ronda 4:
///   - `[AddLocalConst(s, c), SetLocal(s), Jump(t)]` → `IncJump(s, c, t)` — el `i = i + 1;
///     salta a la guarda` de TODO for-range, en una instrucción.
///   - `[AddLocalConst(s, c), SetLocal(s)]` (sin salto detrás) → `IncLocalConst(s, c)` — el
///     incremento a secas (i = i + paso en un `while` manual).
/// Solo si el `SetLocal` escribe el MISMO slot que lee el `AddLocalConst`, y como siempre los
/// opcodes consumidos (i+1, i+2) no pueden ser destino de salto. Mismo esquema de remapeo.
fn fuse_loop_round5(chunk: &mut Chunk) {
    let n = chunk.code.len();
    if n == 0 {
        return;
    }
    let mut is_target = vec![false; n];
    for op in &chunk.code {
        match op {
            OpCode::Jump(t) | OpCode::JumpIfFalse(t) | OpCode::SplitNext { target: t, .. } | OpCode::CmpJump(_, t)
            | OpCode::GetLocalConstCmpJump(_, _, _, t)
            | OpCode::LocalLocalCmpJump(_, _, _, t) => is_target[*t] = true,
            OpCode::DotRange { exit, .. } => is_target[*exit] = true,
            _ => {}
        }
    }
    let mut old_a_new = vec![0usize; n + 1];
    let mut code = Vec::with_capacity(n);
    let mut lines = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        old_a_new[i] = code.len();
        if i + 1 < n && !is_target[i + 1] {
            if let (OpCode::AddLocalConst(s, c), OpCode::SetLocal(s2)) =
                (&chunk.code[i], &chunk.code[i + 1])
            {
                if s == s2 {
                    // ¿Y el salto de vuelta justo detrás? → el cierre entero en una.
                    if i + 2 < n && !is_target[i + 2] {
                        if let OpCode::Jump(t) = &chunk.code[i + 2] {
                            code.push(OpCode::IncJump(*s, *c, *t)); // t en coords viejas
                            lines.push(chunk.lines[i]); // posición del Add (su overflow)
                            i += 3;
                            continue;
                        }
                    }
                    code.push(OpCode::IncLocalConst(*s, *c));
                    lines.push(chunk.lines[i]);
                    i += 2;
                    continue;
                }
            }
        }
        code.push(chunk.code[i].clone());
        lines.push(chunk.lines[i]);
        i += 1;
    }
    old_a_new[n] = code.len();
    for op in &mut code {
        match op {
            OpCode::Jump(t)
            | OpCode::JumpIfFalse(t)
            | OpCode::SplitNext { target: t, .. }
            | OpCode::CmpJump(_, t)
            | OpCode::GetLocalConstCmpJump(_, _, _, t)
            | OpCode::LocalLocalCmpJump(_, _, _, t)
            | OpCode::IncJump(_, _, t) => *t = old_a_new[*t],
            OpCode::DotRange { exit, .. } => *exit = old_a_new[*exit],
            _ => {}
        }
    }
    chunk.code = code;
    chunk.lines = lines;
}

/// **Ronda 6** (M454): aritmética con operandos direccionados. Lo que queda tras las rondas 1–5:
///
///   - `[GetLocalLocal(a, b), op]` → `Arith(op, L a, L b)`
///   - `[GetLocalConst(a, c), op]` → `Arith(op, L a, C c)` (`Mul`/`Div`/`Rem`: `Add`/`Sub` ya son
///     `AddLocalConst`/`SubLocalConst`)
///   - cualquiera de las anteriores, o `AddLocalConst`/`SubLocalConst`, seguida de `SetLocal(d)` →
///     `ArithSet(op, x, y, d)`
///   - `[GetLocal(b) | Constant(c), op]` → `ArithStack(op, L b | C c)` (el izquierdo ya está en la pila)
///
/// con `op` ∈ {`Add`, `Sub`, `Mul`, `Div`, `Rem`}. El orden de lectura de los operandos y el punto
/// donde nace el error (la posición del operador) no cambian. Mismo remapeo de saltos que las demás.
fn fuse_operands_round6(chunk: &mut Chunk) {
    use crate::bytecode::{ArithOp, Src};
    let n = chunk.code.len();
    if n == 0 {
        return;
    }
    let mut is_target = vec![false; n + 1];
    for op in &chunk.code {
        if let Some(t) = jump_target(op) {
            is_target[t] = true;
        }
    }
    let arith = |op: &OpCode| match op {
        OpCode::Add => Some(ArithOp::Add),
        OpCode::Sub => Some(ArithOp::Sub),
        OpCode::Mul => Some(ArithOp::Mul),
        OpCode::Div => Some(ArithOp::Div),
        OpCode::Rem => Some(ArithOp::Rem),
        _ => None,
    };
    let mut old_a_new = vec![0usize; n + 1];
    let mut code = Vec::with_capacity(n);
    let mut lines = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        old_a_new[i] = code.len();
        // (operación, izquierdo, derecho, instrucciones consumidas, índice de la posición a conservar)
        let mut found: Option<(ArithOp, Option<Src>, Src, usize, usize)> = None;
        match &chunk.code[i] {
            OpCode::AddLocalConst(s, c) | OpCode::SubLocalConst(s, c) => {
                let op = if matches!(chunk.code[i], OpCode::AddLocalConst(..)) { ArithOp::Add } else { ArithOp::Sub };
                found = Some((op, Some(Src::Local(*s)), Src::Const(*c), 1, i));
            }
            first if i + 1 < n && !is_target[i + 1] => {
                if let Some(op) = arith(&chunk.code[i + 1]) {
                    found = match first {
                        OpCode::GetLocalLocal(a, b) => Some((op, Some(Src::Local(*a)), Src::Local(*b), 2, i + 1)),
                        OpCode::GetLocalConst(a, c) => Some((op, Some(Src::Local(*a)), Src::Const(*c), 2, i + 1)),
                        OpCode::GetLocal(b) => Some((op, None, Src::Local(*b), 2, i + 1)),
                        OpCode::Constant(c) => Some((op, None, Src::Const(*c), 2, i + 1)),
                        _ => None,
                    };
                }
            }
            _ => {}
        }
        if let Some((op, left, right, used, at)) = found {
            let next = i + used;
            let dst = match (left, chunk.code.get(next)) {
                (Some(_), Some(OpCode::SetLocal(d))) if !is_target[next] => Some(*d),
                _ => None,
            };
            match (left, dst) {
                (Some(l), Some(d)) => {
                    code.push(OpCode::ArithSet(op, l, right, d));
                    lines.push(chunk.lines[at]);
                    i = next + 1;
                    continue;
                }
                (Some(l), None) if used == 2 => {
                    code.push(OpCode::Arith(op, l, right));
                    lines.push(chunk.lines[at]);
                    i = next;
                    continue;
                }
                (None, _) => {
                    code.push(OpCode::ArithStack(op, right));
                    lines.push(chunk.lines[at]);
                    i = next;
                    continue;
                }
                // `AddLocalConst`/`SubLocalConst` sin `SetLocal` detrás: se queda como está.
                _ => {}
            }
        }
        code.push(chunk.code[i].clone());
        lines.push(chunk.lines[i]);
        i += 1;
    }
    old_a_new[n] = code.len();
    for op in &mut code {
        if let Some(t) = jump_target_mut(op) {
            *t = old_a_new[*t];
        }
    }
    chunk.code = code;
    chunk.lines = lines;
}

/// **Ronda 7** (M454): lo que aún pasaba por la pila sin necesidad — los brazos de un `match`
/// sobre enum, las ligaduras, el campo de un local, la guarda con operando direccionado y el
/// retorno de un local:
///
///   - `[GetLocal(s), EnumTagEq(tag), JumpIfFalse(t), Pop]` con `code[t] == Pop` →
///     `LocalTagJump(s, tag, t + 1)` (el bool nunca existe; el salto brinca el `Pop` del otro lado)
///   - `[GetLocal(s), GetEnumField(i), InitLocal(d)]` → `EnumFieldToLocal(s, i, d)`
///   - `[GetLocal(a), InitLocal(b)]` → `CopyLocal(a, b)`
fn fuse_stackless_round7(chunk: &mut Chunk) {
    let n = chunk.code.len();
    if n == 0 {
        return;
    }
    let mut is_target = vec![false; n + 1];
    for op in &chunk.code {
        if let Some(t) = jump_target(op) {
            is_target[t] = true;
        }
    }
    let free = |from: usize, to: usize| (from..=to).all(|k| k < n && !is_target[k]);
    let mut old_a_new = vec![0usize; n + 1];
    let mut code = Vec::with_capacity(n);
    let mut lines = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        old_a_new[i] = code.len();
        // [Unit, Jump(t)] con code[t] == Pop → Jump(t + 1): el `unit` de un brazo o de una rama
        // usada como sentencia nunca llega a existir.
        if free(i + 1, i + 1) {
            if let (OpCode::Unit, OpCode::Jump(t)) = (&chunk.code[i], &chunk.code[i + 1]) {
                if *t > i + 1 && matches!(chunk.code.get(*t), Some(OpCode::Pop)) {
                    code.push(OpCode::Jump(*t + 1));
                    lines.push(chunk.lines[i + 1]);
                    i += 2;
                    continue;
                }
            }
            // [GetLocal(b) | Constant(c), CmpJump(op, t)] → CmpJumpSrc(op, L b | C c, t)
            if let OpCode::CmpJump(op, t) = &chunk.code[i + 1] {
                let src = match &chunk.code[i] {
                    OpCode::GetLocal(b) => Some(crate::bytecode::Src::Local(*b)),
                    OpCode::Constant(c) => Some(crate::bytecode::Src::Const(*c)),
                    _ => None,
                };
                if let Some(src) = src {
                    code.push(OpCode::CmpJumpSrc(*op, src, *t));
                    lines.push(chunk.lines[i + 1]);
                    i += 2;
                    continue;
                }
            }
        }
        if let OpCode::GetLocal(s) = &chunk.code[i] {
            if free(i + 1, i + 1) {
                if let OpCode::GetField(id) = &chunk.code[i + 1] {
                    code.push(OpCode::LocalField(*s, *id));
                    lines.push(chunk.lines[i + 1]);
                    i += 2;
                    continue;
                }
            }
            if free(i + 1, i + 1) && matches!(chunk.code[i + 1], OpCode::Return) {
                code.push(OpCode::ReturnLocal(*s));
                lines.push(chunk.lines[i + 1]);
                i += 2;
                continue;
            }
            if free(i + 1, i + 3) {
                if let (OpCode::EnumTagEq(tag), OpCode::JumpIfFalse(t), OpCode::Pop) = (&chunk.code[i + 1], &chunk.code[i + 2], &chunk.code[i + 3]) {
                    if let Some(OpCode::Pop) = chunk.code.get(*t) {
                        code.push(OpCode::LocalTagJump(*s, *tag, *t + 1)); // coordenadas viejas; se remapea abajo
                        lines.push(chunk.lines[i + 1]);
                        i += 4;
                        continue;
                    }
                }
            }
            if free(i + 1, i + 2) {
                if let (OpCode::GetEnumField(f), OpCode::InitLocal(d)) = (&chunk.code[i + 1], &chunk.code[i + 2]) {
                    code.push(OpCode::EnumFieldToLocal(*s, *f, *d));
                    lines.push(chunk.lines[i + 1]);
                    i += 3;
                    continue;
                }
            }
            if free(i + 1, i + 1) {
                if let OpCode::InitLocal(d) = &chunk.code[i + 1] {
                    code.push(OpCode::CopyLocal(*s, *d));
                    lines.push(chunk.lines[i + 1]);
                    i += 2;
                    continue;
                }
            }
        }
        code.push(chunk.code[i].clone());
        lines.push(chunk.lines[i]);
        i += 1;
    }
    old_a_new[n] = code.len();
    for op in &mut code {
        if let Some(t) = jump_target_mut(op) {
            *t = old_a_new[*t];
        }
    }
    chunk.code = code;
    chunk.lines = lines;
}

/// El destino de salto de una instrucción, si lo tiene. TODA instrucción con destino debe estar
/// aquí y en `jump_target_mut`: las rondas de mirilla marcan con una y remapean con la otra.
fn jump_target(op: &OpCode) -> Option<usize> {
    match op {
        OpCode::Jump(t)
        | OpCode::JumpIfFalse(t)
        | OpCode::SplitNext { target: t, .. }
        | OpCode::CmpJump(_, t)
        | OpCode::GetLocalConstCmpJump(_, _, _, t)
        | OpCode::LocalLocalCmpJump(_, _, _, t)
        | OpCode::IncJump(_, _, t)
        | OpCode::LocalTagJump(_, _, t)
        | OpCode::CmpJumpSrc(_, _, t)
        | OpCode::DotRange { exit: t, .. } => Some(*t),
        _ => None,
    }
}

/// Como `jump_target`, para reescribir el destino.
fn jump_target_mut(op: &mut OpCode) -> Option<&mut usize> {
    match op {
        OpCode::Jump(t)
        | OpCode::JumpIfFalse(t)
        | OpCode::SplitNext { target: t, .. }
        | OpCode::CmpJump(_, t)
        | OpCode::GetLocalConstCmpJump(_, _, _, t)
        | OpCode::LocalLocalCmpJump(_, _, _, t)
        | OpCode::IncJump(_, _, t)
        | OpCode::LocalTagJump(_, _, t)
        | OpCode::CmpJumpSrc(_, _, t)
        | OpCode::DotRange { exit: t, .. } => Some(t),
        _ => None,
    }
}

/// MM4: ¿`e` es `Ident[Ident]`? Devuelve `(arreglo, índice)` por nombre.
fn dot_index_shape(e: &Expr) -> Option<(&str, &str)> {
    let ExprKind::Index { array, index } = &e.kind else { return None };
    let ExprKind::Ident(a) = &array.kind else { return None };
    let ExprKind::Ident(i) = &index.kind else { return None };
    Some((a, i))
}

fn optimize_tail_calls(chunk: &mut Chunk) {
    for i in 0..chunk.code.len() {
        let new = match &chunk.code[i] {
            OpCode::Call(idx, argc) if returns_immediately(chunk, i + 1) => {
                Some(OpCode::TailCall(*idx, *argc))
            }
            OpCode::CallValue(argc) if returns_immediately(chunk, i + 1) => {
                Some(OpCode::TailCallValue(*argc))
            }
            _ => None,
        };
        if let Some(op) = new {
            chunk.code[i] = op;
        }
    }
}

/// ¿La ejecución desde `j` llega a un `Return` sin tocar la pila (solo saltos incondicionales)?
/// Sigue la cadena de `Jump` con un tope de saltos para no ciclar (un `while` salta hacia atrás).
fn returns_immediately(chunk: &Chunk, mut j: usize) -> bool {
    for _ in 0..=chunk.code.len() {
        match chunk.code.get(j) {
            Some(OpCode::Return) => return true,
            Some(OpCode::Jump(t)) => j = *t,
            _ => return false,
        }
    }
    false
}

/// **Superinstrucciones** (M36.1): fusiona pares de opcodes adyacentes muy frecuentes en uno solo, para
/// que el lazo de despacho de la VM haga **una** iteración en vez de dos. El despacho (el `match` gigante +
/// el avance del `ip`) es un coste dominante en una VM de switch; `GetLocal` es el opcode más frecuente y
/// casi siempre carga un operando seguido de otro `GetLocal` o una `Constant`. Fusionamos:
/// - `GetLocal(s); GetLocal(t)` → `GetLocalLocal(s, t)` (operandos de `a op b`).
/// - `GetLocal(s); Constant(c)` → `GetLocalConst(s, c)` (operandos de `x op <literal>`, `i < N`, …).
///
/// Fusionar acorta el vector de código, lo que **desplaza los índices** → hay que **remapear los destinos
/// de salto** (`Jump`/`JumpIfFalse`/`SplitNext`, los opcodes con destino de código). Un par NO se fusiona si su
/// segundo opcode es **destino de un salto** (algo aterrizaría entre medias). Corre tras el TCO (no fusiona
/// a través de una llamada). El resultado es equivalente: mismos empujes, mismos saltos → oráculo intacto.
/// Opt.12: evalúa en COMPILACIÓN una expresión hecha solo de literales `int`/`float`/
/// `bool` y operaciones **totales** (que no pueden fallar en runtime). Devuelve `None`
/// ante cualquier cosa que deba quedar para el runtime: una sub-expresión no literal,
/// división/módulo enteros (el 0 y `MIN/-1` deben trapear con su posición), overflow
/// del `int` checked, y los tipos fuera de alcance (string/uint/char). Cada regla es
/// la MISMA expresión de Rust que ejecuta el fast-path de la VM (y `apply_binary`) →
/// plegar no cambia ningún resultado observable y el oráculo VM↔intérprete no lo ve.
/// M391: los tipos de elemento que un `const` arreglo puede compartir sin riesgo: escalares
/// inmutables, que la VM guarda inline o como `Arc` (ningún handle anidado que un alias pudiera
/// mutar).
pub(crate) fn is_shareable_scalar(t: &Type) -> bool {
    matches!(t, Type::Int | Type::Float | Type::Bool | Type::String | Type::Char | Type::Bytes)
}

/// M391: pliega un literal de arreglo de escalares (o el nombre de otro const que lo sea) a sus
/// elementos ya como valores de la VM. `None` si algún elemento no es plegable (se compila como
/// literal, igual que antes).
fn fold_scalar_array(e: &Expr, consts: &HashMap<String, Expr>) -> Option<Vec<Value>> {
    match &e.kind {
        ExprKind::ArrayLit(elems) => elems.iter().map(|el| fold_scalar(el, consts)).collect(),
        ExprKind::Ident(name) => fold_scalar_array(consts.get(name)?, consts),
        _ => None,
    }
}

fn fold_scalar(e: &Expr, consts: &HashMap<String, Expr>) -> Option<Value> {
    match &e.kind {
        ExprKind::Str(s) => Some(Value::Str(s.clone())),
        ExprKind::Char(c) => Some(Value::Char(*c)),
        ExprKind::Bytes(b) => Some(Value::Bytes(std::rc::Rc::new(b.clone()))),
        ExprKind::Ident(name) => fold_scalar(consts.get(name)?, consts),
        _ => match const_fold(e)? {
            v @ (Value::Int(_) | Value::Float(_) | Value::Bool(_)) => Some(v),
            _ => None,
        },
    }
}

fn const_fold(e: &Expr) -> Option<Value> {
    use Value::{Bool, Float, Int};
    match &e.kind {
        ExprKind::Int(n, _) => Some(Int(*n)),
        ExprKind::Float(f) => Some(Float(*f)),
        ExprKind::Bool(b) => Some(Bool(*b)),
        ExprKind::Unary { op, expr } => match (op, const_fold(expr)?) {
            (UnaryOp::Neg, Int(n)) => n.checked_neg().map(Int),
            (UnaryOp::Neg, Float(f)) => Some(Float(-f)),
            (UnaryOp::Not, Bool(b)) => Some(Bool(!b)),
            (UnaryOp::BitNot, Int(n)) => Some(Int(!n)),
            _ => None,
        },
        ExprKind::Binary { op, left, right } => {
            let (l, r) = (const_fold(left)?, const_fold(right)?);
            match (op, l, r) {
                // Aritmética entera: checked — un overflow NO se pliega (trap de runtime).
                (BinaryOp::Add, Int(a), Int(b)) => a.checked_add(b).map(Int),
                (BinaryOp::Sub, Int(a), Int(b)) => a.checked_sub(b).map(Int),
                (BinaryOp::Mul, Int(a), Int(b)) => a.checked_mul(b).map(Int),
                (BinaryOp::Div, Int(a), Int(b)) if b != 0 => a.checked_div(b).map(Int),
                (BinaryOp::Rem, Int(a), Int(b)) if b != 0 => a.checked_rem(b).map(Int),
                // Bit a bit: totales (mismos `wrapping_*` que ambos motores).
                (BinaryOp::BitAnd, Int(a), Int(b)) => Some(Int(a & b)),
                (BinaryOp::BitOr, Int(a), Int(b)) => Some(Int(a | b)),
                (BinaryOp::BitXor, Int(a), Int(b)) => Some(Int(a ^ b)),
                (BinaryOp::Shl, Int(a), Int(b)) => Some(Int(a.wrapping_shl(b as u32))),
                (BinaryOp::Shr, Int(a), Int(b)) => Some(Int(a.wrapping_shr(b as u32))),
                // Aritmética float: total (IEEE; inf/NaN son valores, no errores).
                (BinaryOp::Add, Float(a), Float(b)) => Some(Float(a + b)),
                (BinaryOp::Sub, Float(a), Float(b)) => Some(Float(a - b)),
                (BinaryOp::Mul, Float(a), Float(b)) => Some(Float(a * b)),
                (BinaryOp::Div, Float(a), Float(b)) => Some(Float(a / b)),
                (BinaryOp::Rem, Float(a), Float(b)) => Some(Float(a % b)),
                // Comparaciones e igualdad.
                (BinaryOp::Lt, Int(a), Int(b)) => Some(Bool(a < b)),
                (BinaryOp::Le, Int(a), Int(b)) => Some(Bool(a <= b)),
                (BinaryOp::Gt, Int(a), Int(b)) => Some(Bool(a > b)),
                (BinaryOp::Ge, Int(a), Int(b)) => Some(Bool(a >= b)),
                (BinaryOp::Eq, Int(a), Int(b)) => Some(Bool(a == b)),
                (BinaryOp::Ne, Int(a), Int(b)) => Some(Bool(a != b)),
                (BinaryOp::Lt, Float(a), Float(b)) => Some(Bool(a < b)),
                (BinaryOp::Le, Float(a), Float(b)) => Some(Bool(a <= b)),
                (BinaryOp::Gt, Float(a), Float(b)) => Some(Bool(a > b)),
                (BinaryOp::Ge, Float(a), Float(b)) => Some(Bool(a >= b)),
                (BinaryOp::Eq, Float(a), Float(b)) => Some(Bool(a == b)),
                (BinaryOp::Ne, Float(a), Float(b)) => Some(Bool(a != b)),
                (BinaryOp::Eq, Bool(a), Bool(b)) => Some(Bool(a == b)),
                (BinaryOp::Ne, Bool(a), Bool(b)) => Some(Bool(a != b)),
                // Lógicos: con ambos lados literales el cortocircuito es irrelevante.
                (BinaryOp::And, Bool(a), Bool(b)) => Some(Bool(a && b)),
                (BinaryOp::Or, Bool(a), Bool(b)) => Some(Bool(a || b)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn fuse_superinstructions(chunk: &mut Chunk) {
    let n = chunk.code.len();
    if n == 0 {
        return;
    }
    // (1) Marca qué índices son destino de algún salto (no se puede fusionar "dentro" de ellos).
    let mut is_target = vec![false; n];
    for op in &chunk.code {
        match op {
            OpCode::Jump(t) | OpCode::JumpIfFalse(t) | OpCode::SplitNext { target: t, .. } => is_target[*t] = true,
            OpCode::DotRange { exit, .. } => is_target[*exit] = true,
            _ => {}
        }
    }
    // (2) Reconstruye el código fusionando pares elegibles; `viejo_a_nuevo[i]` = nueva posición de la
    // instrucción que empezaba en `i`. El segundo opcode de un par fusionado nunca es destino de salto
    // (lo garantiza `es_destino`), así que su entrada en el mapa queda sin usar.
    let mut old_a_new = vec![0usize; n];
    let mut code = Vec::with_capacity(n);
    let mut lines = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        old_a_new[i] = code.len();
        if i + 1 < n && !is_target[i + 1] {
            if let Some(fusion) = match (&chunk.code[i], &chunk.code[i + 1]) {
                (OpCode::GetLocal(s), OpCode::GetLocal(t)) => Some(OpCode::GetLocalLocal(*s, *t)),
                (OpCode::GetLocal(s), OpCode::Constant(c)) => Some(OpCode::GetLocalConst(*s, *c)),
                _ => None,
            } {
                code.push(fusion);
                lines.push(chunk.lines[i]); // la posición del primer opcode del par
                i += 2;
                continue;
            }
        }
        code.push(chunk.code[i].clone());
        lines.push(chunk.lines[i]);
        i += 1;
    }
    // (3) Remapea los destinos de salto a las nuevas posiciones.
    for op in &mut code {
        match op {
            OpCode::Jump(t) | OpCode::JumpIfFalse(t) | OpCode::SplitNext { target: t, .. } => *t = old_a_new[*t],
            OpCode::DotRange { exit, .. } => *exit = old_a_new[*exit],
            _ => {}
        }
    }
    chunk.code = code;
    chunk.lines = lines;
}

/// A4 (ronda 2, elegida por HISTOGRAMA dinámico de pares): fusiones sobre la salida del pase 1.
///   - `[Unit, Pop]` → se ELIMINA (la asignación-como-sentencia empuja unit y lo tira; un salto
///     que caiga en el `Unit` queda bien remapeado a la siguiente instrucción — unit+pop = no-op).
///   - `[Cmp, JumpIfFalse(t), Pop]` con `code[t] == Pop` → `CmpJump(op, t+1)`: la guarda de todo
///     `if`/`while` en UNA instrucción; el bool nunca toca la pila y el salto brinca el Pop del
///     lado else (que sigue existiendo para otros saltos que lo usen).
///   - `[GetLocalConst(s, c), Add|Sub]` → `AddLocalConst`/`SubLocalConst` (el `i + 1`, `n - 1`).
///     La posición registrada es la del Add/Sub (ahí puede nacer el error de desbordamiento).
/// Mismo esquema de remapeo que el pase 1; los índices consumidos no pueden ser destino de salto.
fn fuse_round2(chunk: &mut Chunk) {
    let n = chunk.code.len();
    if n == 0 {
        return;
    }
    let mut is_target = vec![false; n];
    for op in &chunk.code {
        match op {
            OpCode::Jump(t) | OpCode::JumpIfFalse(t) | OpCode::SplitNext { target: t, .. } => is_target[*t] = true,
            OpCode::DotRange { exit, .. } => is_target[*exit] = true,
            _ => {}
        }
    }
    // n+1 entradas: una CmpJump puede apuntar a `t+1 == n` (el Pop era la última instrucción).
    let mut old_a_new = vec![0usize; n + 1];
    let mut code = Vec::with_capacity(n);
    let mut lines = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        old_a_new[i] = code.len();
        // [Cmp, JumpIfFalse(t), Pop] con code[t] == Pop → CmpJump(op, t+1)
        if i + 2 < n && !is_target[i + 1] && !is_target[i + 2] {
            let cmp = match &chunk.code[i] {
                OpCode::Less => Some(CmpOp::Less),
                OpCode::LessEqual => Some(CmpOp::LessEqual),
                OpCode::Greater => Some(CmpOp::Greater),
                OpCode::GreaterEqual => Some(CmpOp::GreaterEqual),
                OpCode::Equal => Some(CmpOp::Equal),
                OpCode::NotEqual => Some(CmpOp::NotEqual),
                _ => None,
            };
            if let (Some(op), OpCode::JumpIfFalse(t), OpCode::Pop) =
                (cmp, &chunk.code[i + 1], &chunk.code[i + 2])
            {
                if matches!(chunk.code.get(*t), Some(OpCode::Pop)) {
                    code.push(OpCode::CmpJump(op, *t + 1)); // en coordenadas VIEJAS; se remapea abajo
                    lines.push(chunk.lines[i]);
                    i += 3;
                    continue;
                }
            }
        }
        if i + 1 < n && !is_target[i + 1] {
            // [GetLocalConst, Add|Sub] → AddLocalConst/SubLocalConst
            if let OpCode::GetLocalConst(s2, c) = &chunk.code[i] {
                let fusion = match &chunk.code[i + 1] {
                    OpCode::Add => Some(OpCode::AddLocalConst(*s2, *c)),
                    OpCode::Sub => Some(OpCode::SubLocalConst(*s2, *c)),
                    _ => None,
                };
                if let Some(f) = fusion {
                    code.push(f);
                    lines.push(chunk.lines[i + 1]); // la posición del Add/Sub (el error nace ahí)
                    i += 2;
                    continue;
                }
            }
            // [Unit, Pop] → nada (unit+pop es un no-op; ver la nota de arriba)
            if matches!(
                (&chunk.code[i], &chunk.code[i + 1]),
                (OpCode::Unit, OpCode::Pop)
            ) {
                i += 2;
                continue;
            }
        }
        code.push(chunk.code[i].clone());
        lines.push(chunk.lines[i]);
        i += 1;
    }
    old_a_new[n] = code.len();
    for op in &mut code {
        match op {
            OpCode::Jump(t) | OpCode::JumpIfFalse(t) | OpCode::SplitNext { target: t, .. } | OpCode::CmpJump(_, t) => {
                *t = old_a_new[*t]
            }
            OpCode::DotRange { exit, .. } => *exit = old_a_new[*exit],
            _ => {}
        }
    }
    chunk.code = code;
    chunk.lines = lines;
}

/// **Superinstrucciones — ronda 3** (P0.6, elegida por histograma dinámico de pares ejecutados). Corre
/// DESPUÉS de `fuse_round2` (que es quien crea `CmpJump`) y fusiona la guarda entera de `if`/`while`
/// sobre `local op const`:
///
///   - `[GetLocalConst(s, c), CmpJump(op, t)]` → `GetLocalConstCmpJump(s, c, op, t)`.
///
/// M98.1: peephole `[Spawn, Pop]` → `[SpawnDiscard, Pop]` — un `spawn(f);` como sentencia descarta el
/// `Task<T>`; sin este pase la entrada del almacén de tareas quedaría retenida para siempre (nadie la
/// consume: la fuga de ~1 KB/tarea de la investigación de memoria). Reemplazo IN SITU (no borra
/// instrucciones → cero remapeo de saltos) y con efecto de pila idéntico (`SpawnDiscard` empuja `unit`
/// y el `Pop` que sigue lo tira) → seguro aunque un salto caiga en el `Pop`.
fn discard_spawn_results(chunk: &mut Chunk) {
    let n = chunk.code.len();
    for i in 0..n.saturating_sub(1) {
        if matches!(chunk.code[i], OpCode::Spawn) && matches!(chunk.code[i + 1], OpCode::Pop) {
            chunk.code[i] = OpCode::SpawnDiscard;
        }
    }
}

/// Es el par MÁS ejecutado en fib/bucles (`n < 2`, `i < N`): en fib(34), 18.5M veces. El `GetLocalConst`
/// SÍ puede ser destino de salto (la vuelta de un `while` apunta al inicio de la condición) → un salto a
/// él remapea a la fusión; solo se exige que el `CmpJump` (i+1) NO sea destino (nada salta a mitad de
/// guarda). Mismo esquema de remapeo que los pases 1 y 2.
fn fuse_guard_round3(chunk: &mut Chunk) {
    let n = chunk.code.len();
    if n == 0 {
        return;
    }
    let mut is_target = vec![false; n];
    for op in &chunk.code {
        match op {
            OpCode::Jump(t) | OpCode::JumpIfFalse(t) | OpCode::SplitNext { target: t, .. } | OpCode::CmpJump(_, t) => is_target[*t] = true,
            OpCode::DotRange { exit, .. } => is_target[*exit] = true,
            _ => {}
        }
    }
    let mut old_a_new = vec![0usize; n + 1];
    let mut code = Vec::with_capacity(n);
    let mut lines = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        old_a_new[i] = code.len();
        // [GetLocalConst(s, c), CmpJump(op, t)] → GetLocalConstCmpJump(s, c, op, t)
        // V9: y la hermana con tope en VARIABLE:
        // [GetLocalLocal(a, b), CmpJump(op, t)] → LocalLocalCmpJump(a, b, op, t)
        if i + 1 < n && !is_target[i + 1] {
            if let OpCode::CmpJump(op, t) = &chunk.code[i + 1] {
                match &chunk.code[i] {
                    OpCode::GetLocalConst(s, c) => {
                        code.push(OpCode::GetLocalConstCmpJump(*s, *c, *op, *t)); // t en coords viejas
                        lines.push(chunk.lines[i + 1]); // posición del CmpJump
                        i += 2;
                        continue;
                    }
                    OpCode::GetLocalLocal(a, b) => {
                        code.push(OpCode::LocalLocalCmpJump(*a, *b, *op, *t)); // t en coords viejas
                        lines.push(chunk.lines[i + 1]);
                        i += 2;
                        continue;
                    }
                    _ => {}
                }
            }
        }
        code.push(chunk.code[i].clone());
        lines.push(chunk.lines[i]);
        i += 1;
    }
    old_a_new[n] = code.len();
    for op in &mut code {
        match op {
            OpCode::Jump(t)
            | OpCode::JumpIfFalse(t)
            | OpCode::SplitNext { target: t, .. }
            | OpCode::CmpJump(_, t)
            | OpCode::GetLocalConstCmpJump(_, _, _, t)
            | OpCode::LocalLocalCmpJump(_, _, _, t)
            | OpCode::IncJump(_, _, t) => *t = old_a_new[*t],
            OpCode::DotRange { exit, .. } => *exit = old_a_new[*exit],
            _ => {}
        }
    }
    chunk.code = code;
    chunk.lines = lines;
}


/// MM2 (ronda 4, bench matrixmul): fusiona la INDEXACIÓN — el patrón dominante de los bucles
/// numéricos sobre arreglos (`a[i]`, `a[i][k]`):
///   - `[GetLocalLocal(s, t), Index]` → `IndexLL(s, t)` (base e índice locales: la forma `a[i]`).
///   - `[GetLocal(t), Index]` → `IndexLocal(t)` (la base ya está en la pila: el segundo nivel de
///     `a[i][k]`, o un `x[k]` cuya base vino de otra expresión).
/// En `s + a[i][k] * b[k][j]` (matrixmul) el bucle interno pasa de ~15 a ~9 despachos. Mismo
/// esquema de remapeo de saltos que las rondas anteriores; un salto que caiga ENTRE los dos
/// opcodes del par anula esa fusión (`is_target`).
fn fuse_index_round4(chunk: &mut Chunk) {
    let n = chunk.code.len();
    if n == 0 {
        return;
    }
    let mut is_target = vec![false; n];
    for op in &chunk.code {
        match op {
            OpCode::Jump(t) | OpCode::JumpIfFalse(t) | OpCode::SplitNext { target: t, .. } | OpCode::CmpJump(_, t)
            | OpCode::GetLocalConstCmpJump(_, _, _, t)
            | OpCode::LocalLocalCmpJump(_, _, _, t) => is_target[*t] = true,
            OpCode::DotRange { exit, .. } => is_target[*exit] = true,
            _ => {}
        }
    }
    let mut old_a_new = vec![0usize; n + 1];
    let mut code = Vec::with_capacity(n);
    let mut lines = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        old_a_new[i] = code.len();
        if i + 1 < n && !is_target[i + 1] && matches!(chunk.code[i + 1], OpCode::Index) {
            match &chunk.code[i] {
                OpCode::GetLocalLocal(s, t) => {
                    code.push(OpCode::IndexLL(*s, *t));
                    lines.push(chunk.lines[i + 1]); // posición del Index (la del error de bounds)
                    i += 2;
                    continue;
                }
                OpCode::GetLocal(t) => {
                    code.push(OpCode::IndexLocal(*t));
                    lines.push(chunk.lines[i + 1]);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        code.push(chunk.code[i].clone());
        lines.push(chunk.lines[i]);
        i += 1;
    }
    old_a_new[n] = code.len();
    for op in &mut code {
        match op {
            OpCode::Jump(t)
            | OpCode::JumpIfFalse(t)
            | OpCode::SplitNext { target: t, .. }
            | OpCode::CmpJump(_, t)
            | OpCode::GetLocalConstCmpJump(_, _, _, t)
            | OpCode::LocalLocalCmpJump(_, _, _, t)
            | OpCode::IncJump(_, _, t) => *t = old_a_new[*t],
            OpCode::DotRange { exit, .. } => *exit = old_a_new[*exit],
            _ => {}
        }
    }
    chunk.code = code;
    chunk.lines = lines;
}
