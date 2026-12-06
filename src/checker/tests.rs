//! Tests de `checker` (movimiento puro; usar `git log --follow`).

use super::*;

/// Lexea, parsea y verifica un fuente completo.
fn check_src(src: &str) -> Result<(), TypeError> {
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    check(&mut prog)
}

#[test]
fn extern_fn_arity_is_bounded_by_the_ffi_catalog() {
    // Paridad de motores: un extern por encima de MAX_ARITY se rechaza en COMPILACIÓN (antes
    // compilaba en el nativo y caía en runtime solo en la VM). El límite exacto (6) sí pasa.
    let ok = check_src(
        "extern \"c\" { fn six(a: int, b: int, c: int, d: int, e: int, f: int) -> int; }\nfn main() -> int { 0 }",
    );
    assert!(ok.is_ok(), "aridad 6 está en el catálogo: {ok:?}");
    let err = check_src(
        "extern \"c\" { fn seven(a: int, b: int, c: int, d: int, e: int, f: int, g: int) -> int; }\nfn main() -> int { 0 }",
    )
    .expect_err("aridad 7 excede el catálogo");
    assert!(
        err.msg.contains("has 7 parameters; the FFI supports arity 0..=6"),
        "mensaje con el límite: {}", err.msg
    );
}

/// M45: etiquetas de `member_completion` sobre una fuente que YA lleva el centinela.
fn members(src: &str) -> Vec<String> {
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let (mut prog, _) = crate::parser::parse_all(tokens);
    member_completion(&mut prog).into_iter().map(|m| m.label).collect()
}

/// M52: recolecta los nombres de callee (Ident) de todas las llamadas del programa verificado.
fn call_targets(src: &str) -> Vec<String> {
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    check(&mut prog).expect("check ok");
    fn walk_block(b: &Block, acc: &mut Vec<String>) {
        for s in &b.statements {
            match &s.kind {
                StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } | StmtKind::Expr(value) => {
                    walk_expr(value, acc)
                }
                StmtKind::Assign { target, value } => {
                    walk_expr(target, acc);
                    walk_expr(value, acc);
                }
                StmtKind::Return { value: Some(v) } => walk_expr(v, acc),
                StmtKind::For { body, .. } => walk_block(body, acc),
                _ => {}
            }
        }
        if let Some(t) = &b.tail {
            walk_expr(t, acc);
        }
    }
    fn walk_expr(e: &Expr, acc: &mut Vec<String>) {
        match &e.kind {
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(n) = &callee.kind {
                    acc.push(n.clone());
                }
                walk_expr(callee, acc);
                for a in args {
                    walk_expr(a, acc);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                walk_expr(left, acc);
                walk_expr(right, acc);
            }
            ExprKind::While { cond, body, .. } => {
                walk_expr(cond, acc);
                walk_block(body, acc);
            }
            ExprKind::Block(b) => walk_block(b, acc),
            ExprKind::If { cond, then_branch, else_branch } => {
                walk_expr(cond, acc);
                walk_block(then_branch, acc);
                if let Some(e2) = else_branch {
                    walk_expr(e2, acc);
                }
            }
            _ => {}
        }
    }
    // Solo `main`: el prelude contiene los cuerpos forwarder (que llaman `__x` legítimamente).
    let mut acc = Vec::new();
    for f in prog.functions.iter().filter(|f| f.name == "main") {
        walk_block(&f.body, &mut acc);
    }
    acc
}

#[test]
fn inline_forwarders_lower_push_and_len_to_builtin() {
    // M52: `a.push(i)` / `a.len()` (métodos de trait forwarder de M48.4) deben quedar
    // reescritos a la llamada al builtin (`__push`/`__len`), no al método manglado.
    let targets =
        call_targets("fn main() -> int {\n  var a: [int] = [];\n  a.push(1);\n  a.len()\n}");
    assert!(targets.iter().any(|t| t == "__push"), "push inlineado: {targets:?}");
    assert!(targets.iter().any(|t| t == "__len"), "len inlineado: {targets:?}");
    assert!(!targets.iter().any(|t| t.ends_with("#push") || t.ends_with("#len")),
        "sin calls al forwarder: {targets:?}");
}

#[test]
fn inline_forwarders_respects_a_shadowing_local() {
    // M52 (guarda de sonoridad): si el programa liga una variable `__push`, el inlining hacia
    // ese nombre se desactiva (el compilador resuelve local antes que builtin) y la llamada
    // sigue yendo al método manglado. `__len` no está ligado → sí se inlinea.
    let targets = call_targets(
        "fn main() -> int {\n  let __push = 5;\n  var a: [int] = [];\n  a.push(__push);\n  a.len()\n}",
    );
    assert!(!targets.iter().any(|t| t == "__push"), "push NO inlineado: {targets:?}");
    assert!(targets.iter().any(|t| t.ends_with("#push")), "va al forwarder: {targets:?}");
    assert!(targets.iter().any(|t| t == "__len"), "len sí inlineado: {targets:?}");
}

#[test]
fn hover_of_associated_function() {
    // M48.1/LSP: hover sobre el nombre asociado (`new`/`bounded`) → su firma del registro.
    let src = "fn main() -> int {\n  let m: Map<string, int> = Map.new();\n  m.len()\n}";
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    let idx = semantic_index(&mut prog);
    assert!(idx.hovers.iter().any(|h| h.line == 2 && h.text == "Map.new() -> Map<K, V>"),
        "hover de Map.new: {:?}", idx.hovers.iter().filter(|h| h.line == 2).map(|h| &h.text).collect::<Vec<_>>());
}

#[test]
fn trait_len_for_builtin_types() {
    // M48.4a: el trait `Len` (prelude) se implementa para string/[T]/Map/bytes → `.len()` despacha
    // por trait; funciona con un bound `T: Len` y con un tipo de usuario que lo implemente.
    assert!(check_src("fn main() -> int { \"hello\".len() + [1,2,3].len() + \"a\".to_bytes().len() }").is_ok());
    assert!(check_src("fn f<T: Len>(x: T) -> int { x.len() }\nfn main() -> int { f([1,2]) + f(\"ab\") }").is_ok());
    assert!(check_src("fn main() -> int { let m: Map<int, int> = [1: 2]; m.len() }").is_ok());
    // Un tipo del usuario puede implementar Len y usarse con el bound.
    assert!(check_src(
        "struct P { d: [int] }\nimpl Len for P { fn len(self) -> int { self.d.len() } }\n\
         fn f<T: Len>(x: T) -> int { x.len() }\nfn main() -> int { f(P { d: [1,2,3] }) }").is_ok());
    // Un tipo SIN Len no satisface el bound.
    let e = check_src("struct Q { x: int }\nfn f<T: Len>(x: T) -> int { x.len() }\nfn main() -> int { f(Q { x: 1 }) }").unwrap_err();
    assert!(format!("{e}").contains("Len"), "Q no implementa Len: {e}");
}

#[test]
fn traits_strops_bytesops() {
    // M48.4d: los métodos de string/bytes despachan por trait (StrOps/BytesOps).
    assert!(check_src(
        "fn main() -> int { let s = \"hello\"; \
         s.trim().split(\",\").len() + s.to_upper().len() + s.substring(0, 2).len() \
         + s.to_bytes().sub_bytes(0, 1).len() + s.chars().len() }").is_ok());
    // to_upper sobre un no-string → error.
    let e = check_src("fn main() -> int { (42).to_upper().len() }").unwrap_err();
    assert!(!format!("{e}").is_empty(), "int no has to_upper: {e}");
}

#[test]
fn trait_mapops() {
    // M48.4c: insert/contains_key/keys/values como métodos del trait MapOps.
    assert!(check_src(
        "fn main() -> int { let m: Map<int, int> = [1: 10]; m.insert(2, 20); \
         m.keys().len() + m.values()[0] + (if (m.contains_key(1)) { 1 } else { 0 }) }").is_ok());
    // clave del tipo equivocado → error.
    let e = check_src("fn main() { let m: Map<int, int> = [:]; m.insert(\"x\", 1); }").unwrap_err();
    assert!(format!("{e}").contains("clave") || format!("{e}").contains("int"), "{e}");
}

#[test]
fn traits_push_reverse_contains() {
    // M48.4b: los tres traits despachan como método; extensibles a tipos de usuario.
    assert!(check_src("fn main() -> int { var a = [1,2]; a.push(3); a.reverse().len() }").is_ok());
    assert!(check_src("fn ok(b: bool) -> int { if (b) { 1 } else { 0 } }\nfn main() -> int { ok([1,2,3].contains(2)) + ok(\"hello\".contains(\"la\")) }").is_ok());
    // Un tipo del usuario implementa Push<int>/Contains<int>.
    assert!(check_src(
        "struct C { d: [int] }\nimpl Push<int> for C { fn push(self, x: int) { self.d.push(x) } }\n\
         fn main() { let c = C { d: [] }; c.push(5); }").is_ok());
    // contains con el tipo de elemento equivocado → error.
    let e = check_src("fn main() -> int { if ([1,2,3].contains(\"x\")) { 1 } else { 0 } }").unwrap_err();
    assert!(format!("{e}").contains("string") || format!("{e}").contains("contains"), "{e}");
}

#[test]
fn impl_for_builtin_ty_must_be_generic() {
    // M48.4a: `impl X for [int]` (no plenamente genérico) se rechaza, como `impl X for Caja<int>`.
    let e = check_src("trait X { fn m(self) -> int; }\nimpl X for [int] { fn m(self) -> int { 0 } }\nfn main() -> int { 0 }").unwrap_err();
    assert!(format!("{e}").contains("distinct type parameters") || format!("{e}").contains("expects 1 type parameter"), "{e}");
}

#[test]
fn redefine_builtin_is_error() {
    // M48.3: un builtin del núcleo (print/to_string/panic…) no puede redefinirse como función libre.
    for name in ["print", "to_string", "panic"] {
        let src = format!("fn {name}(x: int) -> int {{ x }}\nfn main() -> int {{ 0 }}");
        let e = check_src(&src).unwrap_err();
        assert!(format!("{e}").contains(&format!("'{name}' is a language builtin")),
            "redefine {name}: {e}");
    }
    // M48.4e: los builtins de contenedor RETIRADOS (len/push/… → ahora métodos de trait) dejaron el
    // namespace libre → una función libre con ese nombre YA es legal (el footgun no dispara).
    for name in ["len", "push", "insert", "keys", "reverse", "contains", "split", "chars"] {
        let src = format!("fn {name}(x: int) -> int {{ x }}\nfn main() -> int {{ {name}(1) }}");
        assert!(check_src(&src).is_ok(), "'{name}' as a free function must now compile");
    }
    // Una función del PRELUDE (map/filter/fold/sort) SÍ puede redefinirse (override).
    assert!(check_src("fn map(x: int) -> int { x + 1 }\nfn main() -> int { map(5) }").is_ok());
    assert!(check_src("fn sort(x: int) -> int { x }\nfn main() -> int { sort(3) }").is_ok());
    // Y un nombre normal, obviamente, es válido.
    assert!(check_src("fn fold(x: int) -> int { x * 2 }\nfn main() -> int { fold(2) }").is_ok());
}

#[test]
fn map_literal() {
    // M48.2: `[k: v]` infiere `Map<K,V>`; `[:]` lo fija el esperado.
    assert!(check_src("fn main() -> int { let m = [1: \"a\", 2: \"b\"]; m.len() }").is_ok());
    assert!(check_src("fn main() { let m: Map<string, int> = [:]; }").is_ok());
    assert!(check_src("fn main() { let m: Map<int, string> = [1: \"a\"]; }").is_ok());
    // `[:]` sin anotar → error de "anota el tipo".
    let e = check_src("fn main() -> int { let m = [:]; 0 }").unwrap_err();
    assert!(format!("{e}").contains("cannot infer the type of [:]"), "{e}");
    // Claves/valores heterogéneos → error.
    let k = check_src("fn main() -> int { let m = [1: \"a\", \"b\": \"c\"]; 0 }").unwrap_err();
    assert!(format!("{k}").contains("the Map keys must be of the same type"), "{k}");
    let v = check_src("fn main() -> int { let m = [1: \"a\", 2: 3]; 0 }").unwrap_err();
    assert!(format!("{v}").contains("the Map values must be of the same type"), "{v}");
    // Clave no hashable (float) → error.
    let f = check_src("fn main() -> int { let m = [1.5: \"a\"]; 0 }").unwrap_err();
    assert!(format!("{f}").contains("Map key"), "{f}");
    // Contra un esperado que no es Map → error de tipos del `let`.
    assert!(check_src("fn main() { let xs: [int] = [1: 2]; }").is_err());
}

#[test]
fn associated_functions_of_ty() {
    // M48.1: `Map.new()`/`Channel.new()`/`Channel.bounded(n)` — el tipo lo fija el esperado.
    assert!(check_src("fn main() -> int { let m: Map<string, int> = Map.new(); m.len() }").is_ok());
    assert!(check_src("fn main() { let c: Channel<int> = Channel.new(); }").is_ok());
    assert!(check_src("fn main() { let c: Channel<int> = Channel.bounded(2); }").is_ok());
    // Sin tipo esperado → error de "anota el tipo".
    let e = check_src("fn main() -> int { let m = Map.new(); 0 }").unwrap_err();
    assert!(format!("{e}").contains("cannot infer the type of 'Map.new'"), "{e}");
    // Aridad: `Map.new` no recibe argumentos; `Channel.bounded` exige uno.
    let a = check_src("fn main() { let m: Map<int, int> = Map.new(1); }").unwrap_err();
    assert!(format!("{a}").contains("expects 0 argument(s)"), "{a}");
    // El argumento de `bounded` debe ser int.
    let b = check_src("fn main() { let c: Channel<int> = Channel.bounded(\"x\"); }").unwrap_err();
    assert!(format!("{b}").contains("must be int"), "{b}");
    // El tipo esperado debe casar la familia (Map.new no produce un Channel).
    let f = check_src("fn main() { let c: Channel<int> = Map.new(); }").unwrap_err();
    assert!(format!("{f}").contains("produces a Map"), "{f}");
}

#[test]
fn member_completion_fields_methods_y_builtins() {
    // Struct: campos + método de trait + UFCS del usuario; kinds correctos.
    let src = "struct P { x: int, y: int }\ntrait Ver { fn see(self) -> int; }\nimpl Ver for P { fn see(self) -> int { self.x } }\nfn fold(p: P) -> int { p.x }\nfn main() -> int { let p = P { x: 1, y: 2 }; p.__raycomplete__; 0 }\n";
    let m = members(src);
    for expected in ["x", "y", "see", "fold"] {
        assert!(m.contains(&expected.to_string()), "falta '{expected}': {m:?}");
    }
    // string: builtins de string, sin funciones de E/S sobre una ruta string.
    let s = members("fn main() -> int { let s = \"h\"; s.__raycomplete__; 0 }");
    assert!(s.contains(&"trim".to_string()) && s.contains(&"split".to_string()), "{s:?}");
    assert!(!s.contains(&"read_file".to_string()), "sin E/S about string: {s:?}");
    // array: builtins + orden superior del prelude.
    let a = members("fn main() -> int { let xs = [1,2,3]; xs.__raycomplete__; 0 }");
    for expected in ["len", "push", "map", "filter", "fold", "sort"] {
        assert!(a.contains(&expected.to_string()), "array falta '{expected}': {a:?}");
    }
    // receptor sin tipo conocido → sin miembros (sin pánico).
    assert!(members("fn main() -> int { unknown.__raycomplete__; 0 }").is_empty());
}

#[test]
fn written_unit_resolves_in_type_position() {
    // SPEC §3 (ago 2026): `unit` es escribible en posición de tipo. No hay token de tipo para él
    // (llega como `Struct("unit")`): lo resuelven `resolve_type`/`ensure_type`, como Map/Channel.
    check_src("fn side() -> unit { print(1); } fn main() -> int { side(); 0 }").expect("fn -> unit");
    check_src("fn main() -> int { let f: fn() -> unit = fn() { print(1); }; f(); 0 }")
        .expect("fn-type con unit");
    check_src("extern \"c\" { fn free(p: ptr) -> unit; } fn main() -> int { 0 }")
        .expect("extern -> unit (el caso que motivó el arreglo)");
    // Con argumentos de tipo NO es unit: cae al arm general como tipo desconocido.
    err_contains("fn f() -> unit<int> { } fn main() -> int { 0 }", "unknown type: 'unit'");
    // Como parámetro de una extern sigue sin ser marshalable (mismo mensaje de siempre).
    err_contains(
        "extern \"c\" { fn bad(x: unit) -> int; } fn main() -> int { 0 }",
        "is not FFI-marshalable",
    );
}

#[test]
fn paren_concat_position_collision_does_not_flatten_the_outer_chain() {
    // V2, colisión de posición (ago 2026): los paréntesis son transparentes en posición, así que
    // `("a" + "b").len() + 3` daba al `+` exterior (int) la MISMA (línea, col) que el interior de
    // strings registrado para ConcatN → la VM reventaba con "the checker guarantees strings".
    // El sitio colisionado se des-registra (la cadena interior pierde la superinstrucción; la
    // cadena de Add resultante es correcta igualmente).
    check_src("fn main() -> int { (\"a\" + \"b\").len() + 3 }").expect("int exterior");
    check_src("fn main() -> int { let b = (\"x\" + \"y\").to_bytes() + b\"z\"; b.len() }")
        .expect("bytes exterior");
}

/// Atajo: ¿el mensaje de error contiene esta subcadena?
#[test]
fn not_on_an_integer_points_to_bitwise_not() {
    // M188: `!v` sobre un entero sugiere `~` (el rodeo `v ^ 0xFFFFFFFF` nacía de no saber que existe).
    err_contains(
        "fn main() -> int { let x: u32 = 5 as u32; let y = !x; 0 }",
        "'!' requires bool, not u32 (for a bitwise NOT use '~')",
    );
    err_contains("fn main() -> int { let y = !3; 0 }", "'!' requires bool, not int (for a bitwise NOT use '~')");
    // Sobre otros tipos la pista no aplica.
    err_contains("fn main() -> int { let y = !\"s\"; 0 }", "'!' requires bool, not string");
}

#[test]
fn wide_and_suffixed_literals_and_int_shift_counts() {
    // M192 (B1): un literal amplio es u64 sin contexto; con sufijo, ese ancho; el tipo esperado
    // sigue coercionando los literales sin sufijo.
    check_src("fn main() -> int { let all: u64 = 0xFFFFFFFFFFFFFFFF; let k = 18446744073709551615; let b = 255u8; let m: u32 = 0xFFu32; if (all == k) { 0 } else { 1 } }")
        .expect("literales amplios y con sufijo");
    err_contains("fn main() -> int { let x: int = 0xFFFFFFFFFFFFFFFF; 0 }", "'x' is declared as int but initialized with u64");
    err_contains("fn main() -> int { let x: u32 = 1u8; 0 }", "the literal 1u8 is u8 but u32 is expected");
    err_contains("fn main() -> int { let x: u8 = 0xFFFFFFFFFFFFFFFF; 0 }", "the literal 18446744073709551615 does not fit in u8");
    // B2: la cuenta de un desplazamiento es `int` (variable o expresión), sin `as u32`.
    check_src("fn rotl(v: u32, n: int) -> u32 { (v << n) | (v >> (32 - n)) } fn main() -> int { let r: u32 = rotl(1 as u32, 3); 0 }")
        .expect("cuenta int");
    check_src("fn main() -> int { let v: u64 = 1 as u64; let n = 3; let w: u64 = v << n; let z: u64 = (v >> (n + 1)) + 1; 0 }")
        .expect("cuenta int en contexto esperado u64");
    err_contains("fn main() -> int { let v: u32 = 1 as u32; let w: u8 = 1 as u8; let y = v << w; 0 }", "requires int operands, not u32 and u8");
    // B3: `from` es un identificador fuera de la cabecera de un ítem.
    check_src("fn slice(bits: [int], from: int, to: int) -> [int] { let from = from + 1; bits } fn main() -> int { 0 }")
        .expect("from como parámetro y variable");
}

#[test]
fn break_and_continue_are_loop_statements() {
    // M191: válidos en la espina de sentencias del cuerpo de un bucle; divergen (la rama que
    // rompe cede el tipo).
    check_src("fn main() -> int { var i = 0; while (i < 5) { i = i + 1; if (i == 2) { continue; } if (i == 4) { break; } } i }")
        .expect("break/continue en if dentro de while");
    check_src("fn main() -> int { var t = 0; for k in 0..3 { let v: int = match (Option.Some(k)) { Option.Some(n) => n, Option.None => { break; } }; t = t + v; } t }")
        .expect("break en un brazo de match como valor de let");
    check_src("fn main() -> int { var i = 0; while (i < 3) { i = i + 1; let w = if (i == 2) { continue; } else { i }; } 0 }")
        .expect("continue en una rama de if como valor de let");
    err_contains("fn main() -> int { break; 0 }", "'break' outside a loop");
    err_contains("fn main() -> int { if (true) { continue; } 0 }", "'continue' outside a loop");
    err_contains("fn main() -> int { while (true) { let f = fn() { break; }; } 0 }", "'break' outside a loop");
    err_contains("fn main() -> int { while (true) { print({ break; 1 }); } 0 }", "'break' must be a statement of the loop body");
    err_contains("fn main() -> int { while (true) { let x = 1 + { continue; }; } 0 }", "'continue' must be a statement of the loop body");
    err_contains("fn main() -> int { while (true) { let xs = [{ break; 1 }]; } 0 }", "'break' must be a statement of the loop body");
}

fn err_contains(src: &str, needle: &str) {
    let e = check_src(src).expect_err("debería fallar la verificación");
    assert!(
        e.msg.contains(needle),
        "mensaje '{}' no contiene '{}'",
        e.msg,
        needle
    );
}

#[test]
fn assigning_to_tuple_position_is_error() {
    // M34 (SPEC §5): las posiciones de tupla son de solo lectura. Antes esto era
    // un ICE (pasaba el checker sin bajarse y reventaba ambos motores).
    err_contains(
        "fn main() -> int { var t = (1, 2); t.0 = 9; t.0 }",
        "a tuple position is not assignable",
    );
    // La lectura y la desestructuración siguen funcionando.
    check_src("fn main() -> int { let t = (1, 2); let (a, b) = t; a + b + t.0 }")
        .expect("leer y desestructurar es válido");
}

    #[test]
fn check_all_accumulates_per_function() {
    // M33c: un error por cuerpo, todos reportados; el primero idéntico al fail-fast.
    let src = "fn f() -> int { 1 + true }\nfn g() -> int { \"x\" * 2 }\nfn main() -> int { f() + g() }";
    let toks = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(toks).expect("parse ok");
    let mut prog2 = prog.clone();
    let errs = check_all(&mut prog2);
    assert_eq!(errs.len(), 2, "{errs:?}");
    assert!(errs[0].msg.contains("int and bool"), "{}", errs[0].msg);
    assert!(errs[1].msg.contains("string and int"), "{}", errs[1].msg);
    let solo = check(&mut prog).unwrap_err();
    assert_eq!(errs[0], solo, "el primer error must ser byte-idéntico (oráculos)");
}

#[test]
fn check_all_with_broken_early_pass_gives_one_error() {
    // Un error de la pre-pasada (función duplicada) es fail-fast → exactamente uno,
    // aunque haya además errores de cuerpo más abajo.
    let src = "fn f() -> int { 0 }\nfn f() -> int { 1 }\nfn g() -> int { 1 + true }\nfn main() -> int { 0 }";
    let toks = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(toks).expect("parse ok");
    let errs = check_all(&mut prog);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].msg.contains("declared twice"), "{}", errs[0].msg);
    // Y un tipo desconocido en una FIRMA se valida en la fase de cuerpos → acumula
    // junto a los demás (mejor: más errores de una tacada).
    let src = "fn f(a: NoExiste) -> int { 0 }\nfn g() -> int { 1 + true }\nfn main() -> int { 0 }";
    let toks = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(toks).expect("parse ok");
    let errs = check_all(&mut prog);
    assert_eq!(errs.len(), 2, "{errs:?}");
}

/// Fuzz (CI, oct 2026): en `check_all` un tipo DESCONOCIDO en una firma se acumula y el chequeo
/// sigue; un acceso o una asignación de campo (y un patrón de struct) sobre un valor de ese tipo
/// daba la ICE «the struct 'ui.FileDialogOptions' is not in the checker table». Ahora es un error
/// más de la lista.
#[test]
fn a_field_access_on_an_undeclared_struct_type_is_an_error_not_an_ice() {
    let src = "fn text_files() -> ui.FileDialogOptions { ui.file_options() }\n\
               fn main() { var o = text_files(); o.title = \"x\"; print(o.title); }";
    let toks = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(toks).expect("parse ok");
    let errs = check_all(&mut prog);
    assert!(!errs.is_empty());
    assert!(errs.iter().all(|e| e.msg.contains("not declared") || e.msg.contains("unknown")), "{errs:?}");
}

    #[test]
fn type_error_underlines_the_whole_expression() {
    // M33a-2: la extensión del error sale de la tabla de spans del parser.
    let e = check_src("fn main() -> int { let x = 1 + true; x }").unwrap_err();
    assert!(e.msg.contains("requires both operands"), "{}", e.msg);
    assert_eq!(e.len, "1 + true".chars().count(), "underscores la expresión entera");
    // Un argumento de tipo equivocado subraya el argumento (pasa por expression()).
    let e = check_src("fn f(a: int) -> int { a }\nfn main() -> int { f(\"dos\") }").unwrap_err();
    assert!(e.msg.contains("expected int"), "{}", e.msg);
    assert_eq!(e.len, "\"dos\"".chars().count());
}

// M9.4: bounds en parámetros de tipo de struct/enum (verificados en la construcción).
const BOUND_PRELUDE: &str = r#"
trait Show2 { fn see(self) -> string; }
struct P { n: int }
impl Show2 for P { fn see(self) -> string { "P" } }
struct Q { n: int }
"#;

#[test]
fn bound_struct_ok_con_impl() {
    let src = format!("{}struct Box<T: Show2> {{ v: T }}\nfn main() -> int {{ let c = Box {{ v: P {{ n: 1 }} }}; c.v.see(); 0 }}\n", BOUND_PRELUDE);
    check_src(&src).expect("P implementa Show2");
}

#[test]
fn bound_struct_fails_without_impl() {
    let src = format!("{}struct Box<T: Show2> {{ v: T }}\nfn main() -> int {{ let c = Box {{ v: Q {{ n: 1 }} }}; 0 }}\n", BOUND_PRELUDE);
    err_contains(&src, "requires that 'T' be 'Show2'");
}

#[test]
fn bound_struct_propagates_a_function_generic() {
    // Construir Box<U> exige que U lleve el bound: sin él, error; con él, OK.
    let bad = format!("{}struct Box<T: Show2> {{ v: T }}\nfn env<U>(x: U) -> Box<U> {{ Box {{ v: x }} }}\nfn main() -> int {{ 0 }}\n", BOUND_PRELUDE);
    err_contains(&bad, "requires that 'T' be 'Show2'");
    let good = format!("{}struct Box<T: Show2> {{ v: T }}\nfn env<U: Show2>(x: U) -> Box<U> {{ Box {{ v: x }} }}\nfn main() -> int {{ 0 }}\n", BOUND_PRELUDE);
    check_src(&good).expect("con U: Show2 la propagación se satisface");
}

#[test]
fn bound_enum_fails_without_impl() {
    let src = format!("{}enum Opt<T: Show2> {{ Nada, Algo(T) }}\nfn main() -> int {{ let x = Opt.Algo(Q {{ n: 1 }}); 0 }}\n", BOUND_PRELUDE);
    err_contains(&src, "requires that 'T' be 'Show2'");
}

#[test]
fn bound_struct_nonexistent_trait_is_error() {
    err_contains("struct Box<T: NoExiste> { v: T }\nfn main() -> int { 0 }\n", "trait 'NoExiste' not declared");
}

#[test]
fn fib_is_valid() {
    let src = r#"
fn fib(n: int) -> int {
if (n < 2) { n } else { fib(n - 1) + fib(n - 2) }
}
fn main() -> int {
var i: int = 0;
while (i < 10) {
    print(fib(i));
    i = i + 1;
}
0
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn mixed_arithmetic_fails() {
    err_contains("fn main() -> int { 1 + true }", "requires both operands");
    err_contains("fn main() { let x: float = 1 + 2.0; }", "requires both operands");
}

#[test]
fn condition_must_be_bool() {
    err_contains("fn main() { if (1) { } }", "if condition must be bool");
    err_contains("fn main() { while (1) { } }", "while condition must be bool");
}

#[test]
fn ramas_del_if_same_ty() {
    err_contains(
        "fn main() -> int { if (true) { 1 } else { true } }",
        "if branches have different types",
    );
}

#[test]
fn if_without_else_must_be_unit() {
    err_contains("fn main() { if (true) { 5 } }", "without else has type unit");
}

#[test]
fn assigning_to_let_fails_but_to_var_ok() {
    err_contains(
        "fn main() { let x: int = 0; x = 1; }",
        "it is immutable",
    );
    assert!(check_src("fn main() { var x: int = 0; x = 1; }").is_ok());
}

#[test]
fn undeclared_variable() {
    err_contains("fn main() -> int { x }", "not declared");
    err_contains("fn main() { y = 1; }", "not declared");
}

#[test]
fn declaration_ty_must_match() {
    err_contains("fn main() { let x: int = true; }", "initialized with bool");
}

#[test]
fn return_val_incorrect() {
    err_contains("fn f() -> int { true } fn main() {}", "produces bool");
    err_contains("fn g() -> int { return true; } fn main() {}", "returning bool");
}

#[test]
fn early_return_without_final_value_is_valid() {
    // Gracias al análisis de divergencia, esto es válido aunque no tenga
    // expresión final: todos los caminos retornan.
    let src = r#"
fn sign(x: int) -> int {
if (x < 0) { return -1; } else { return 1; }
}
fn main() -> int { sign(3) }
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn calls_validan_arity_y_types() {
    err_contains(
        "fn add(a: int, b: int) -> int { a + b } fn main() -> int { add(1) }",
        "expects 2 argument",
    );
    err_contains(
        "fn add(a: int, b: int) -> int { a + b } fn main() -> int { add(1, true) }",
        "expected int, got bool",
    );
    err_contains("fn main() -> int { desconocida() }", "not declared");
}

#[test]
fn print_builtin() {
    assert!(check_src("fn main() { print(42); print(\"hello\"); print(true); }").is_ok());
    err_contains("fn main() { print(); }", "expects 1 argument");
    err_contains("fn main() { print(1, 2); }", "expects 1 argument");
    // takeit #178: `min(a, b)` es el error de aridad del terminal de iteradores, con la pista de math.min.
    err_contains(
        "fn main() -> int { min(3, 5) }",
        "'min' expects 1 argument(s), received 2 (min is the iterator terminal; for the smaller of two values use math.min after import std/math)",
    );
    err_contains("fn main() -> int { max(3, 5) }", "for the larger of two values use math.max");
}

/// raysql #303: `remove` sobre un arreglo nombra `remove_at`/`insert_at`; y los dos tipan.
#[test]
fn remove_on_an_array_points_to_remove_at_and_insert_at() {
    err_contains(
        "fn main() { var xs = [1, 2]; xs.remove(0); }",
        "argument 1 of 'remove': expected Map<K, V>, got [int] (arrays have no remove(key): remove_at(xs, i) removes by index and insert_at(xs, i, x) inserts)",
    );
    assert!(check_src("fn main() -> int { var xs = [1, 2]; xs.insert_at(0, 9); let v: int = xs.remove_at(2); insert_at(xs, xs.len(), v); remove_at(xs, 0) }").is_ok());
    err_contains("fn main() { var xs = [1, 2]; xs.insert_at(0, \"a\"); }", "argument 3 of 'insert_at': 'T' cannot be int and string at the same time");
}

#[test]
fn main_is_mandatory_and_well_formed() {
    err_contains("fn other() -> int { 0 }", "missing entry function 'main'");
    err_contains("fn main(x: int) -> int { x }", "must not take parameters");
    err_contains("fn main() -> bool { true }", "must return int or unit");
}

#[test]
fn shadowing_en_block_internal() {
    // Una variable interior puede tapar a una exterior con otro tipo.
    let src = r#"
fn main() -> int {
let x: int = 1;
{ let x: bool = true; print(x); }
x
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn function_not_declared_twice() {
    err_contains("fn f() {} fn f() {} fn main() {}", "declared twice");
}

// ----- M3.1: arreglos -----

#[test]
fn arrays_valid_vals() {
    assert!(check_src("fn main() -> int { let a: [int] = [1, 2, 3]; a[0] }").is_ok());
    assert!(check_src("fn main() -> int { let a: [int] = []; a.push(1); a.len() }").is_ok());
    assert!(check_src("fn main() { var a: [int] = [1]; a[0] = 9; }").is_ok());
    // Arreglos anidados.
    assert!(check_src("fn main() -> int { let m: [[int]] = [[1, 2], [3, 4]]; m[1][0] }").is_ok());
}

#[test]
fn array_type_errors() {
    err_contains("fn main() -> int { let a: [int] = [1, true]; a[0] }", "must be int");
    err_contains("fn main() -> int { let a: [int] = [1]; a[true] }", "index must be int");
    err_contains("fn main() -> int { let x: int = 5; x[0] }", "not an array");
    err_contains("fn main() { let x: int = []; }", "cannot infer");
    err_contains("fn main() -> int { let a: [int] = [1]; a[0] = true; a[0] }", "is assigned bool");
    err_contains("fn main() -> int { 5.len() }", "no field or function 'len' applicable to int");
    err_contains("fn main() { let a: [int] = [1]; a.push(true); }", "'T' cannot be int and bool at the same time");
}

// ----- M3.2: structs -----

#[test]
fn structs_valid_vals() {
    assert!(check_src("struct P { x: int, y: int } fn main() -> int { let p: P = P { x: 1, y: 2 }; p.x + p.y }").is_ok());
    assert!(check_src("struct P { x: int } fn main() { var p: P = P { x: 1 }; p.x = 9; }").is_ok());
    // Campos en otro orden: válido.
    assert!(check_src("struct P { x: int, y: int } fn main() -> int { let p: P = P { y: 2, x: 1 }; p.x }").is_ok());
    // Structs anidados y como parámetro.
    assert!(check_src(
        "struct P { x: int } struct L { a: P, b: P }
         fn f(l: L) -> int { l.a.x } fn main() -> int { f(L { a: P { x: 1 }, b: P { x: 2 } }) }"
    ).is_ok());
}

#[test]
fn structs_errors() {
    err_contains("fn main() { let p: Foo = Foo { x: 1 }; }", "not declared");
    err_contains("struct P { x: int } fn main() -> int { let p: P = P { x: true }; p.x }", "expected int");
    err_contains("struct P { x: int, y: int } fn main() -> int { let p: P = P { x: 1 }; p.x }", "missing field");
    err_contains("struct P { x: int } fn main() -> int { let p: P = P { x: 1, z: 2 }; p.x }", "has no field");
    err_contains("struct P { x: int } fn main() -> int { let p: P = P { x: 1 }; p.y }", "has no field");
    err_contains("struct P { x: int } fn main() -> int { let n: int = 5; n.x }", "not a struct");
    err_contains("struct P {} struct P {} fn main() {}", "declared twice");
}

// ----- M4.1: funciones de primera clase -----

#[test]
fn functions_first_class_validas() {
    // Anónima en variable, con su tipo función.
    assert!(check_src("fn main() -> int { let f: fn(int) -> int = fn(x: int) -> int { x + 1 }; f(2) }").is_ok());
    // De orden superior: recibe y aplica una función.
    assert!(check_src(
        "fn apply(f: fn(int) -> int, x: int) -> int { f(x) }
         fn main() -> int { apply(fn(n: int) -> int { n * n }, 3) }"
    ).is_ok());
    // Un nombre de función es un valor de tipo función.
    assert!(check_src(
        "fn inc(n: int) -> int { n + 1 }
         fn main() -> int { let g: fn(int) -> int = inc; g(4) }"
    ).is_ok());
    // Devolver una función.
    assert!(check_src(
        "fn dame() -> fn(int) -> int { fn(n: int) -> int { n } }
         fn main() -> int { let f: fn(int) -> int = dame(); f(5) }"
    ).is_ok());
    // Sin argumentos y retorno unit.
    assert!(check_src("fn main() { let f: fn() = fn() { print(1); }; f() }").is_ok());
}

#[test]
fn functions_first_class_errors() {
    // Tipo de la anónima no coincide con la anotación.
    err_contains(
        "fn main() { let f: fn(int) -> int = fn(x: bool) -> int { 0 }; }",
        "initialized with",
    );
    // Aridad incorrecta en una llamada indirecta.
    err_contains(
        "fn main() -> int { let f: fn(int) -> int = fn(x: int) -> int { x }; f(1, 2) }",
        "expects 1 argument",
    );
    // Tipo de argumento incorrecto en una llamada indirecta.
    err_contains(
        "fn main() -> int { let f: fn(int) -> int = fn(x: int) -> int { x }; f(true) }",
        "expected int, got bool",
    );
    // Llamar a algo que no es función.
    err_contains("fn main() -> int { let x: int = 3; x(1) }", "not a function");
    // El cuerpo de la anónima no respeta su tipo de retorno.
    err_contains(
        "fn main() { let f: fn() -> int = fn() -> int { true }; }",
        "produces bool",
    );
}

// ----- M4.2: closures (captura de entorno) -----

#[test]
fn closures_capture_the_environment() {
    // Captura de un `let` externo (lectura).
    assert!(check_src(
        "fn main() -> int { let b: int = 10; let f: fn(int) -> int = fn(x: int) -> int { x + b }; f(1) }"
    ).is_ok());
    // Captura de un `var` externo y su mutación.
    assert!(check_src(
        "fn counter() -> fn() -> int { var n: int = 0; fn() -> int { n = n + 1; n } }
         fn main() -> int { let c: fn() -> int = counter(); c() }"
    ).is_ok());
    // Captura transitiva (dos niveles).
    assert!(check_src(
        "fn adder(x: int) -> fn(int) -> int { fn(y: int) -> int { x + y } }
         fn main() -> int { let add5: fn(int) -> int = adder(5); add5(10) }"
    ).is_ok());
}

#[test]
fn closure_cannot_reassign_a_captured_let() {
    // Capturar no reata: asignar a un `let` externo sigue siendo error.
    err_contains(
        "fn main() { let b: int = 1; let f: fn() = fn() { b = 2; }; f() }",
        "it is immutable",
    );
}

#[test]
fn functions_no_son_comparables() {
    err_contains(
        "fn inc(n: int) -> int { n } fn main() -> int { if (inc == inc) { 1 } else { 0 } }",
        "same comparable type",
    );
}

// ----- M5.1: enums (tipos suma) y construcción -----

#[test]
fn enum_construction_validates() {
    let src = r#"
enum Shape { Circulo(float), Rect(float, float), Punto }
fn area(f: Shape) -> Shape { f }
fn main() {
let a: Shape = Shape.Circulo(2.0);
let b: Shape = Shape.Rect(3.0, 4.0);
let c: Shape = Shape.Punto;
print(a); print(b); print(c); print(area(a));
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn recursive_enum_is_valid() {
    // Un enum puede portar su propio tipo: el norte de M5 (listas, árboles).
    let src = r#"
enum List { Cons(int, List), Nil }
fn main() { let xs: List = List.Cons(1, List.Cons(2, List.Nil)); print(xs); }
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn enum_variant_nonexistent() {
    err_contains("enum E { A, B } fn main() { let x: E = E.C; print(x); }", "has no variant 'C'");
}

#[test]
fn enum_arity_incorrect() {
    err_contains("enum E { A(int) } fn main() { let x: E = E.A(1, 2); print(x); }", "expects 1 argument");
}

#[test]
fn enum_payload_type_incorrect() {
    err_contains("enum E { A(int) } fn main() { let x: E = E.A(true); print(x); }", "expected int, got bool");
}

#[test]
fn enum_is_comparable_structurally() {
    // M270 (raystream [11]): un enum se compara con `==` como un struct (misma variante y payload).
    check_src("enum E { A, B } fn main() -> int { let x: E = E.A; if (x == E.B) { 1 } else { 0 } }")
        .expect("== entre enums");
    check_src("enum E { A(int), B } fn main() -> int { if (E.A(1) != E.B) { 1 } else { 0 } }")
        .expect("!= entre enums con payload");
    err_contains(
        "enum E { A } enum F { B } fn main() -> int { if (E.A == F.B) { 1 } else { 0 } }",
        "same comparable type",
    );
}

#[test]
fn enum_and_struct_cannot_share_a_name() {
    err_contains("enum E { A } struct E { x: int } fn main() {}", "cannot also be a struct");
}

#[test]
fn enum_variant_repeated() {
    err_contains("enum E { A, A } fn main() {}", "variant 'A' repeated");
}

#[test]
fn enum_declared_twice() {
    err_contains("enum E { A } enum E { B } fn main() {}", "declared twice");
}

#[test]
fn enum_as_unknown_ty() {
    // Anotar con un nombre que no es ni struct ni enum.
    err_contains("fn main() { let x: NoExiste = 1; print(x); }", "not declared");
}

// ----- M5.2: match y exhaustividad -----

#[test]
fn exhaustive_match_is_valid() {
    let src = r#"
enum List { Cons(int, List), Nil }
fn sum(xs: List) -> int {
match (xs) {
    List.Cons(h, t) => h + sum(t),
    List.Nil => 0,
}
}
fn main() -> int { sum(List.Cons(1, List.Nil)) }
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn match_with_wildcard_is_exhaustive() {
    let src = "enum E { A, B, C } fn f(e: E) -> int { match (e) { E.A => 1, _ => 0 } } fn main() {}";
    assert!(check_src(src).is_ok());
}

#[test]
fn match_no_exhaustive() {
    err_contains(
        "enum E { A, B, C } fn f(e: E) -> int { match (e) { E.A => 1, E.B => 2 } } fn main() {}",
        "non-exhaustive",
    );
}

#[test]
fn match_arms_of_different_types() {
    err_contains(
        "enum E { A, B } fn f(e: E) -> int { match (e) { E.A => 1, E.B => true } } fn main() {}",
        "different types",
    );
}

#[test]
fn match_variant_repeated() {
    err_contains(
        "enum E { A, B } fn f(e: E) -> int { match (e) { E.A => 1, E.A => 2, E.B => 3 } } fn main() {}",
        "is already covered",
    );
}

#[test]
fn match_branch_unreachable_after_catchall() {
    err_contains(
        "enum E { A, B } fn f(e: E) -> int { match (e) { other => 0, E.A => 1 } } fn main() {}",
        "unreachable",
    );
}

#[test]
fn match_binding_arity_incorrect() {
    err_contains(
        "enum E { A(int) } fn f(e: E) -> int { match (e) { E.A => 1 } } fn main() {}",
        "binds 0 value(s), but the variant has 1",
    );
}

#[test]
fn match_about_no_enum() {
    // M310: un `match` sobre int/string/char/bool/tupla/struct es válido (patrones literales y
    // de tupla); lo que sigue sin admitirse es un escrutinio sin estructura (fn, unit, canal…).
    assert!(check_src("fn f(n: int) -> int { match (n) { _ => 0 } } fn main() {}").is_ok());
    err_contains(
        "fn f(g: fn() -> int) -> int { match (g) { _ => 0 } } fn main() {}",
        "match requires an enum",
    );
}

#[test]
fn match_pattern_from_other_enum() {
    err_contains(
        "enum E { A } enum F { B } fn f(e: E) -> int { match (e) { F.B => 1, _ => 0 } } fn main() {}",
        "is of enum 'F'",
    );
}

#[test]
fn match_binds_payload_for_the_body() {
    // El binding del payload debe estar disponible (y bien tipado) en el cuerpo.
    let src = "enum Box { Con(int), Vacia } fn val(c: Box) -> int { match (c) { Box.Con(n) => n + 1, Box.Vacia => 0 } } fn main() {}";
    assert!(check_src(src).is_ok());
}

// ----- M6.1: funciones genéricas e inferencia -----

#[test]
fn generic_identity_y_usage() {
    let src = r#"
fn identity<T>(x: T) -> T { x }
fn main() -> int {
let a: int = identity(5);
let b: bool = identity(true);
if (b) { a } else { 0 }
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn generic_infers_from_several_arguments() {
    // [T] y fn(T)->U determinan T y U a la vez.
    let src = r#"
fn apply<T, U>(f: fn(T) -> U, x: T) -> U { f(x) }
fn double(n: int) -> int { n * 2 }
fn main() -> int { apply(double, 21) }
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn generic_t_inconsistent() {
    err_contains(
        "fn par<T>(a: T, b: T) -> T { a } fn main() -> int { par(1, true) }",
        "cannot be int and bool",
    );
}

#[test]
fn generic_t_not_inferable() {
    err_contains(
        "fn empty<T>() -> int { 0 } fn main() -> int { empty() }",
        "could not infer the type parameter 'T'",
    );
}

/// M204 (feedback 18 de ray-remote): un brazo cuyo constructor no determina sus parámetros de tipo
/// (`Result.Err(e)`) toma el tipo que fijan los demás brazos — antes o después de él. Si ninguno lo
/// fija, el error sigue siendo el de inferencia.
#[test]
fn match_arms_infer_enum_type_params_from_each_other() {
    let ok_fwd = "fn f() -> Result<int, string> { Result.Ok(1) }\nfn g() -> Result<int, string> { let s = match (f()) { Result.Ok(_) => f(), Result.Err(e) => Result.Err(e) }; s }\nfn main() -> int { 0 }";
    assert!(check_src(ok_fwd).is_ok(), "{:?}", check_src(ok_fwd));
    let ok_bwd = "fn f() -> Result<int, string> { Result.Ok(1) }\nfn g() -> Result<int, string> { let s = match (f()) { Result.Err(e) => Result.Err(e), Result.Ok(_) => f() }; s }\nfn main() -> int { 0 }";
    assert!(check_src(ok_bwd).is_ok(), "{:?}", check_src(ok_bwd));
    err_contains(
        "fn f() -> Result<int, string> { Result.Ok(1) }\nfn main() -> int { let s = match (f()) { Result.Ok(_) => Result.Err(\"a\"), Result.Err(e) => Result.Err(e) }; 0 }",
        "could not infer the type parameter 'T'",
    );
    // Los brazos siguen teniendo que converger: el tipo esperado no tapa un desajuste real.
    err_contains(
        "fn f() -> Result<int, string> { Result.Ok(1) }\nfn main() -> int { let s = match (f()) { Result.Ok(_) => f(), Result.Err(e) => 1 }; 0 }",
        "the match arms produce different types",
    );
}

/// M205 (feedback 24 de ray-remote): `(x >> b) & 1 == 1` es `& (1 == 1)` por precedencia; el error
/// lo dice y sugiere los paréntesis. Sin comparación a la derecha, el mensaje es el de siempre.
#[test]
fn bitwise_and_with_a_comparison_hints_the_parentheses() {
    err_contains(
        "fn main() -> int { let x = 5; let b = 1; if ((x >> b) & 1 == 1) { print(1); } 0 }",
        "requires int operands, not int and bool ('==' binds tighter than '&': did you mean `(a & b) == c`?)",
    );
    let e = check_src("fn main() -> int { let x = 5; let t = true; let y = x & t; 0 }").expect_err("bool a la derecha");
    assert!(!e.msg.contains("did you mean"), "{}", e.msg);
}

/// M214 (ray-sublime #17): el argumento de una llamada genérica toma como tipo esperado el parámetro
/// ya sustituido — `out.push(Option.None)` con `out: [Option<string>]` infiere `T` del receptor; lo
/// mismo `contains`, `insert` de `Map` y una función de usuario genérica. Sin nada que fije `T`,
/// el error de inferencia se conserva.
#[test]
fn generic_call_arguments_take_the_solved_parameter_as_expected_type() {
    let ok = "fn first<T>(xs: [T], x: T) -> T { x }\nfn main() -> int {\n    var out: [Option<string>] = [];\n    out.push(Option.None);\n    let _c = out.contains(Option.None);\n    var m: Map<string, Option<int>> = Map.new();\n    m.insert(\"a\", Option.None);\n    let _f = first([Option.Some(1)], Option.None);\n    0\n}";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains(
        "fn main() -> int { let xs = [Option.None]; 0 }",
        "could not infer the type parameter 'T'",
    );
}

/// M220 (ray-sublime #13): `return e` como expresión en un brazo de `match`/`else` diverge y cede el
/// tipo; el valor devuelto sigue chequeándose contra el tipo de retorno de la función.
#[test]
fn return_as_expression_diverges_in_arms_and_else() {
    let ok = "fn f(o: Option<int>) -> int { let v = match (o) { Option.Some(x) => x, Option.None => return 0 - 1 }; v * 2 }\nfn g(b: bool) -> string { let s = if (b) { \"y\" } else { return \"n\" }; s + \"!\" }\nfn main() -> int { f(Option.Some(1)) }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains(
        "fn f(o: Option<int>) -> int { match (o) { Option.Some(x) => x, Option.None => return \"no\" } }\nfn main() -> int { 0 }",
        "returning string but the function declares return type int",
    );
}

/// M300 (IDEAS §97 #2): `break`/`continue` como expresión divergen igual que con llaves, y fuera
/// de la espina de sentencias del bucle siguen siendo el error de M191.
#[test]
fn break_and_continue_as_expressions_diverge_in_arms() {
    let ok = "fn f(xs: [Result<int, string>]) -> int { var t = 0; for r in xs { let v = match (r) { Result.Ok(v) => v, Result.Err(_) => break }; let w = if (v < 0) { continue } else { v }; t = t + w; } t }\nfn main() -> int { f([]) }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains("fn main() -> int { while (true) { print(1 + break); } 0 }", "'break' must be a statement of the loop body");
    err_contains("fn main() -> int { let x = match (Option.Some(1)) { Option.Some(v) => v, Option.None => continue }; x }", "'continue' outside a loop");
}

/// ray-surf #565: una cola tras una sentencia que diverge (`exit(…);`, `return`, `panic`) se
/// comprueba contra el tipo declarado; el nativo la emite y rustc la rechazaba.
#[test]
fn a_tail_after_a_diverging_statement_is_still_type_checked() {
    err_contains("fn f(n: int) -> Result<int, string> {\n    exit(n);\n    n\n}\nfn main() {}", "declares return type Result<int, string>, but its body produces int");
    err_contains("fn f(n: int) -> string {\n    return \"a\";\n    n\n}\nfn main() {}", "declares return type string, but its body produces int");
    err_contains("fn f(n: int) {\n    panic(\"x\");\n    n\n}\nfn main() {}", "declares no return (unit), but its body produces int");
    // Lo mismo dentro de la rama de un `if`, del brazo de un `match` y de un bloque anidado.
    err_contains("fn f(n: int) -> string {\n    if (n > 0) {\n        exit(1);\n        n\n    } else {\n        \"a\"\n    }\n}\nfn main() {}", "int");
    err_contains("fn f(o: Option<string>) -> string {\n    match (o) {\n        Option.Some(s) => s,\n        Option.None => {\n            exit(2);\n            5\n        },\n    }\n}\nfn main() {}", "int");
    err_contains("fn f(n: int) -> string {\n    let s: string = {\n        panic(\"x\");\n        n\n    };\n    s\n}\nfn main() {}", "int");
    // Sin cola, con una cola del tipo declarado o con una cola que también diverge, sigue valiendo.
    for src in [
        "fn f(n: int) -> string {\n    if (n > 0) {\n        exit(1);\n    } else {\n        \"a\"\n    }\n}\nfn main() {}",
        "fn f(o: Option<string>) -> string {\n    match (o) {\n        Option.Some(s) => s,\n        Option.None => {\n            exit(2);\n        },\n    }\n}\nfn main() {}",
        "fn f(n: int) -> Result<int, string> {\n    exit(n);\n}\nfn main() {}",
        "fn f(n: int) -> Result<int, string> {\n    exit(n);\n    Result.Ok(n)\n}\nfn main() {}",
        "fn f(n: int) -> int {\n    if (n > 0) { return 1; }\n    panic(\"x\")\n}\nfn main() {}",
    ] {
        assert!(check_src(src).is_ok(), "{src}: {:?}", check_src(src));
    }
}

/// M301 (IDEAS §97 #3): `while (true)` sin `break` propio diverge (una función `-> Result` puede
/// terminar en él); con un `break` del propio bucle, no; un `break` de un bucle anidado no cuenta.
#[test]
fn an_infinite_while_without_break_diverges() {
    let ok = "fn f() -> Result<string, string> { while (true) { return Result.Ok(\"x\"); } }\nfn g() -> int { while (true) { while (true) { break; } return 1; } }\nfn main() -> int { 0 }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains(
        "fn f() -> Result<string, string> { while (true) { if (true) { break; } } }\nfn main() -> int { 0 }",
        "declares return type Result<string, string>, but its body produces unit",
    );
    err_contains(
        "fn f(c: bool) -> int { while (c) { return 1; } }\nfn main() -> int { 0 }",
        "declares return type int, but its body produces unit",
    );
}

/// M302 (IDEAS §97 #5): una tupla satisface `Eq`/`Show` por composición (`assert_eq` sobre tuplas);
/// otros traits siguen sin implementación.
#[test]
fn tuples_satisfy_eq_and_show_bounds() {
    let ok = "fn f() -> (string, int) { (\"h\", 81) }\nfn main() -> int { assert_eq(f(), (\"h\", 81)); assert_eq((1, (2.5, true)), (1, (2.5, true))); 0 }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains(
        "fn main() -> int { let xs = sort([(1, 2), (0, 1)]); xs.len() }",
        "(int, int) cannot implement the trait 'Ord'",
    );
}

/// M303 (IDEAS §97 #6): sin anotación, la otra rama del `if` fija `T` de `Option.None`/`[]`.
#[test]
fn if_branches_infer_each_other_without_an_expected_type() {
    let ok = "fn main() -> int { let o = if (true) { Option.Some(1) } else { Option.None }; let p = if (true) { Option.None } else { Option.Some(\"s\") }; let xs = if (true) { [] } else { [1, 2] }; match (o) { Option.Some(v) => v + xs.len() + match (p) { Option.Some(s) => s.len(), Option.None => 0 }, Option.None => 0 } }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains("fn main() -> int { let o = if (true) { Option.None } else { Option.None }; 0 }", "could not infer the type parameter 'T'");
    err_contains("fn main() -> int { let o = if (true) { Option.Some(1) } else { 2 }; 0 }", "the if branches have different types: Option<int> and int");
}

/// M384 (ray-elements #133): `[] + xs` — el vacío toma el tipo del otro operando de `+`, en
/// cualquier orden y con o sin anotación del `let`; dos vacíos siguen sin poder inferirse.
#[test]
fn an_empty_array_concatenated_takes_the_type_of_the_other_operand() {
    let ok = "fn main() -> int { let entries: [string] = [\"a\", \"b\"]; let q: [string] = [] + entries; let r = entries + []; let s = [] + entries; q.len() + r.len() + s.len() }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains("fn main() -> int { let q = [] + []; q.len() }", "cannot infer the type of []");
    err_contains("fn main() -> int { let q = [] + 1; 0 }", "cannot infer the type of []");
}

/// M384 (ray-elements #137): una tupla recibe el tipo esperado elemento a elemento — así el
/// `Option.None` de `("error", Option.None)` toma `Option<string>` del otro brazo del `match`, del
/// tipo de retorno o de la anotación del `let`.
#[test]
fn a_tuple_propagates_the_expected_type_to_its_elements() {
    let arms = "fn f(r: Result<int, string>) -> int { let t = match (r) { Result.Ok(v) => (\"ok\", Option.Some(v)), Result.Err(e) => (\"error\", Option.None) }; match (t) { (_, Option.Some(v)) => v, (_, Option.None) => 0 } }\nfn main() -> int { f(Result.Ok(1)) }";
    assert!(check_src(arms).is_ok(), "{:?}", check_src(arms));
    let first_arm = "fn f(r: Result<int, string>) -> int { let t = match (r) { Result.Err(e) => (\"error\", Option.None), Result.Ok(v) => (\"ok\", Option.Some(v)) }; match (t) { (_, Option.Some(v)) => v, (_, Option.None) => 0 } }\nfn main() -> int { f(Result.Ok(1)) }";
    assert!(check_src(first_arm).is_ok(), "{:?}", check_src(first_arm));
    let ret = "fn g(ok: bool) -> Option<(string, Option<string>)> { Option.Some(if (ok) { (\"ok\", Option.Some(\"t\")) } else { (\"error\", Option.None) }) }\nfn main() -> int { match (g(true)) { Option.Some(_) => 0, Option.None => 1 } }";
    assert!(check_src(ret).is_ok(), "{:?}", check_src(ret));
    let annotated = "fn main() -> int { let t: (string, Option<int>) = (\"a\", Option.None); match (t) { (_, Option.None) => 0, (_, Option.Some(v)) => v } }";
    assert!(check_src(annotated).is_ok(), "{:?}", check_src(annotated));
    err_contains("fn main() -> int { let t: (string, Option<int>) = (\"a\", Option.Some(\"s\")); 0 }", "cannot be int and string");
    err_contains("fn main() -> int { let t = (\"a\", Option.None); 0 }", "could not infer the type parameter 'T'");
}

/// M307 (IDEAS §97 #7): una constante puede ser una tupla, un arreglo de tuplas o referir a
/// constantes declaradas antes; una llamada o una constante declarada después siguen sin valer.
#[test]
fn constants_accept_tuples_and_earlier_constants() {
    let ok = "const ID_A: int = 1;\nconst ID_B: int = 2;\nconst IDS: [int] = [ID_A, ID_B];\nconst TABLE: [(int, string)] = [(ID_A, \"a\"), (2, \"b\")];\nconst NEG: [int] = [0 - 0, -1];\nfn main() -> int { let (i, s) = TABLE[0]; i + IDS.len() + s.len() }";
    let r = check_src(ok.replace("0 - 0", "0").as_str());
    assert!(r.is_ok(), "{r:?}");
    // M345: una referencia hacia ADELANTE se pliega (punto fijo); un ciclo, no.
    assert!(check_src("const X: [int] = [Y];\nconst Y: int = 1;\nfn main() -> int { 0 }").is_ok());
    err_contains("const X: int = Y;\nconst Y: int = X;\nfn main() -> int { 0 }", "must be a constant expression");
    err_contains("const X: int = len(\"a\");\nfn main() -> int { 0 }", "must be a constant expression");
    err_contains("const T: (int, string) = (1, 2);\nfn main() -> int { 0 }", "constant 'T' is declared as (int, string) but its value is (int, int)");
}

/// M308 (IDEAS §97 #4): `break etiqueta`/`continue etiqueta` apuntan a un bucle etiquetado de la
/// misma función; una etiqueta desconocida o de fuera de una closure es error; un `break etiqueta`
/// desde un bucle interior cuenta como salida del exterior para la divergencia (M301).
#[test]
fn loop_labels_are_checked_and_count_for_divergence() {
    let ok = "fn f(xs: [[int]]) -> int { var n = 0; rows: for r in xs { for x in r { if (x < 0) { continue rows; } if (x == 0) { break rows; } n = n + x; } } n }\nfn g() -> int { outer: while (true) { while (true) { break; } return 1; } }\nfn main() -> int { f([]) + g() }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains("fn main() -> int { while (true) { break nope; } 0 }", "unknown loop label 'nope' for 'break'");
    err_contains("fn main() -> int { a: while (true) { let f = fn() { break a; }; f(); } 0 }", "'break' outside a loop");
    err_contains(
        "fn f() -> int { outer: while (true) { while (true) { break outer; } } }\nfn main() -> int { f() }",
        "declares return type int, but its body produces unit",
    );
}

/// M221 (ray-sublime #14): `@derive(Clone)` genera `clone(self) -> Self` en structs y enums no
/// genéricos; en genéricos sigue siendo error, como los demás derives.
#[test]
fn derive_clone_on_struct_and_enum() {
    let ok = "@derive(Clone)\nstruct F { a: int, xs: [int] }\n@derive(Clone)\nenum M { P, T(int, string) }\nfn main() -> int { let f = F { a: 1, xs: [] }; let g = f.clone(); let m = M.T(1, \"s\").clone(); g.a + match (m) { M.P => 0, M.T(n, _) => n } }";
    assert!(check_src(ok).is_ok(), "{:?}", check_src(ok));
    err_contains("@derive(Clone)\nstruct B<T> { v: T }\nfn main() -> int { 0 }", "cannot derive for the generic type");
    err_contains("@derive(Copy)\nstruct F { a: int }\nfn main() -> int { 0 }", "cannot derive 'Copy'");
}

#[test]
fn generic_as_value_is_error() {
    err_contains(
        "fn id<T>(x: T) -> T { x } fn main() -> int { let f: fn(int) -> int = id; f(3) }",
        "generic function 'id' as a value",
    );
}

#[test]
fn generic_cannot_compare_a_type_parameter() {
    err_contains(
        "fn ig<T>(a: T, b: T) -> bool { a == b } fn main() {}",
        "same comparable type",
    );
}

#[test]
fn repeated_ty_parameter() {
    err_contains("fn f<T, T>(x: T) -> T { x } fn main() {}", "type parameter 'T' repeated");
}

#[test]
fn unknown_type_is_not_a_parameter() {
    err_contains("fn f(x: Desconocido) -> int { 0 } fn main() {}", "'Desconocido' not declared");
}

// ----- M6.2: tipos genéricos del usuario y chequeo bidireccional -----

#[test]
fn generic_enum_construction_and_match() {
    let src = r#"
enum Box<T> { Llena(T), Vacia }
fn val(c: Box<int>, def: int) -> int {
match (c) { Box.Llena(v) => v, Box.Vacia => def }
}
fn main() -> int {
let a: Box<int> = Box.Llena(7);   // T=int del argumento
let b: Box<int> = Box.Vacia;       // T=int del tipo esperado
val(a, 0) + val(b, 35)
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn generic_struct_field_substituted() {
    let src = r#"
struct Par<A, B> { primero: A, second: B }
fn main() -> int {
let p: Par<int, bool> = Par { primero: 10, second: true };
if (p.second) { p.primero } else { 0 }
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn generic_ty_argument_mismatch() {
    err_contains(
        "enum Box<T> { Llena(T), Vacia } fn main() { let b: Box<bool> = Box.Llena(7); print(b); }",
        "cannot be bool and int",
    );
}

#[test]
fn generic_type_args_arity() {
    err_contains(
        "enum Box<T> { Llena(T), Vacia } fn main() { let b: Box<int, bool> = Box.Vacia; print(b); }",
        "expects 1 type argument(s)",
    );
}

#[test]
fn builtin_type_collision_names_the_shadowing() {
    // Dogfood raydesk: `struct Task` compila, pero usar `Task` como TIPO resuelve al builtin
    // genérico y el error de aridad no orientaba — ahora nombra la colisión y sugiere renombrar.
    err_contains(
        "struct Task { id: int } fn take(t: Task) -> int { t.id } fn main() { print(take(Task { id: 1 })); }",
        "'Task' is a builtin type (Task<T>) and shadows your struct",
    );
    err_contains(
        "struct Map { id: int } fn take(m: Map) -> int { m.id } fn main() { print(take(Map { id: 1 })); }",
        "'Map' is a builtin type (Map<K, V>) and shadows your struct",
    );
}

#[test]
fn generic_empty_not_inferable_without_context() {
    // Sin tipo esperado ni argumentos, T queda sin determinar.
    err_contains(
        "enum Box<T> { Llena(T), Vacia } fn main() { print(Box.Vacia); }",
        "could not infer",
    );
}

#[test]
fn repeated_enum_ty_parameter() {
    err_contains("enum E<T, T> { A(T) } fn main() {}", "type parameter 'T' repeated");
}

#[test]
fn empty_array_adopts_the_expected_ty() {
    // El chequeo bidireccional arregla la aspereza histórica del [] vacío.
    assert!(check_src("fn main() -> int { let xs: [int] = []; xs.len() }").is_ok());
}

// ----- M6.3: Option/Result (prelude) y el operador ? -----

#[test]
fn prelude_option_result_available() {
    // Sin declararlos, Option y Result existen (vienen del prelude).
    let src = r#"
fn f() -> Result<int, string> { Result.Ok(1) }
fn g() -> Option<int> { Option.None }
fn main() {}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn try_result_y_option_valid_vals() {
    let src = r#"
fn d(a: int, b: int) -> Result<int, string> {
if (b == 0) { Result.Err("cero") } else { Result.Ok(a / b) }
}
fn calc(x: int, y: int) -> Result<int, string> {
let q: int = d(x, y)?;
Result.Ok(q + 1)
}
fn raw(xs: [int]) -> Option<int> { if (xs.len() == 0) { Option.None } else { Option.Some(xs[0]) } }
fn first(xs: [int]) -> Option<int> {
let v: int = raw(xs)?;
Option.Some(v)
}
fn main() {}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn try_requires_result_or_option() {
    err_contains(
        "fn f() -> Result<int, string> { let x: int = 5?; Result.Ok(x) } fn main() {}",
        "requires a Result or an Option",
    );
}

#[test]
fn try_function_must_return_compatible_type() {
    err_contains(
        "fn d() -> Result<int, string> { Result.Ok(1) } fn g() -> int { let x: int = d()?; x } fn main() {}",
        "requires the function to return Result",
    );
}

#[test]
fn try_result_with_different_e() {
    err_contains(
        "fn d() -> Result<int, string> { Result.Ok(1) } fn f() -> Result<int, bool> { let x: int = d()?; Result.Ok(x) } fn main() {}",
        "Result<_, string>",
    );
}

// ----- UFCS (M7.1) -----

#[test]
fn ufcs_free_function_as_method() {
    // recv.f(args) ≡ f(recv, args). Builtin (len) y función del usuario (suma).
    let src = r#"
fn sum(a: int, b: int) -> int { a + b }
fn main() -> int {
let xs: [int] = [1, 2, 3];
let n: int = xs.len();      // len(xs)
let v: int = 10;
v.sum(n)                    // suma(10, 3)
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn ufcs_non_field_uses_free_function() {
    // 'doble' no es campo de Point: se resuelve como UFCS doble(p).
    let src = r#"
struct Point { x: int, y: int }
fn double(p: Point) -> int { (p.x + p.y) * 2 }
fn main() -> int {
let p: Point = Point { x: 3, y: 4 };
p.double()
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn ufcs_field_function_wins_over_free_function() {
    // 'op' ES un campo (de tipo función): c.op(x) llama al campo, no es UFCS, aunque
    // exista una función libre 'op' homónima con otra firma.
    let src = r#"
fn op(a: int, b: int) -> int { a - b }
struct Box { op: fn(int) -> int }
fn main() -> int {
let c: Box = Box { op: fn(x: int) -> int { x + 1 } };
c.op(41)                     // (c.op)(41) = 42, NO op(c, 41)
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn ufcs_chained() {
    let src = r#"
fn double(x: int) -> int { x * 2 }
fn inc(x: int) -> int { x + 1 }
fn main() -> int {
let v: int = 5;
v.double().inc().double()      // doble(inc(doble(5)))
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn ufcs_method_nonexistent() {
    err_contains(
        "fn main() -> int { let v: int = 5; v.frobnicate() }",
        "no field or function 'frobnicate' applicable to int",
    );
}

#[test]
fn ufcs_receiver_type_incorrect() {
    // El receptor se inserta como primer argumento: si su tipo no encaja, error.
    err_contains(
        "fn double(x: int) -> int { x * 2 } fn main() -> int { let b: bool = true; b.double() }",
        "expected int, got bool",
    );
}

#[test]
fn ufcs_generic_infers_from_receptor() {
    // El receptor cuenta para la inferencia de genéricos (M6) como cualquier arg.
    let src = r#"
fn first<T>(xs: [T]) -> T { xs[0] }
fn main() -> int {
let xs: [int] = [7, 8, 9];
xs.first()                 // first(xs) con T = int
}
"#;
    assert!(check_src(src).is_ok());
}

// ----- M7.3: stdlib (prelude de orden superior: map/filter/fold) -----

#[test]
fn prelude_map_filter_fold_type_check() {
    // Disponibles sin declararlas; se infieren los genéricos en cada uso.
    let src = r#"
fn double(x: int) -> int { x * 2 }
fn par(x: int) -> bool { x % 2 == 0 }
fn sum(a: int, b: int) -> int { a + b }
fn main() -> int {
let xs: [int] = [1, 2, 3, 4];
let ys: [int] = xs.map(double).filter(par);
ys.fold(0, sum)
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn prelude_fold_to_different_ty() {
    // fold<T, A>: el acumulador A puede diferir del elemento T (aquí bool).
    let src = r#"
fn main() -> int {
let xs: [int] = [2, 4, 6];
let all: bool = xs.fold(true, fn(acc: bool, x: int) -> bool { acc && (x % 2 == 0) });
if (all) { 1 } else { 0 }
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn prelude_map_requires_compatible_function() {
    // map<T,U>(xs:[T], f:fn(T)->U): una f con dominio incompatible hace que el
    // parámetro de tipo T se exija int (por xs) y bool (por f) a la vez: error.
    err_contains(
        "fn f(b: bool) -> int { 1 } fn main() -> int { let xs: [int] = [1]; let ys: [int] = xs.map(f); ys[0] }",
        "cannot be int and bool",
    );
}

#[test]
fn prelude_user_can_redefine() {
    // Si el usuario define 'map', el del prelude se omite (override).
    let src = r#"
fn map(x: int) -> int { x + 1 }
fn main() -> int { map(41) }
"#;
    assert!(check_src(src).is_ok());
}

// ----- M8.1: inferencia local (let/var sin anotación) -----

#[test]
fn infers_primitives_and_compounds() {
    let src = r#"
struct Point { x: int, y: int }
enum Box<T> { Llena(T), Vacia }
fn main() -> int {
let x = 3;                      // int
let f = 2.5;                    // float
let b = x > 1;                  // bool
let s = "hello";                 // string
let xs = [10, 20, 30];          // [int]
let p = Point { x: 7, y: 6 };   // Point
let c = Box.Llena(5);          // Box<int> (genéricos M6)
let cv = p.x + p.y;             // int, del campo inferido
let inside = match (c) { Box.Llena(v) => v, Box.Vacia => 0 };  // int
x + xs[0] + cv + inside
}
"#;
    assert!(check_src(src).is_ok());
}

#[test]
fn inferred_variable_keeps_its_ty() {
    // Una inferida como int no puede luego usarse como bool.
    err_contains(
        "fn main() -> int { let x = 3; if (x) { 0 } else { 1 } }",
        "if condition must be bool",
    );
}

#[test]
fn inferred_var_is_mutable_and_typed() {
    // 'var t = 0' infiere int y es mutable; asignarle bool falla.
    assert!(check_src("fn main() -> int { var t = 0; t = t + 1; t }").is_ok());
    err_contains(
        "fn main() -> int { var t = 0; t = true; t }",
        "is int but is assigned bool",
    );
}

#[test]
fn inferred_let_stays_immutable() {
    // La inferencia no cambia la mutabilidad: un 'let' inferido no se puede reasignar.
    err_contains(
        "fn main() -> int { let x = 3; x = 4; x }",
        "immutable",
    );
}

#[test]
fn inference_does_not_apply_to_the_indeterminate() {
    // Sin anotación, '[]' no se puede inferir: pide la anotación.
    err_contains(
        "fn main() -> int { let xs = []; xs.len() }",
        "cannot infer the type of []",
    );
}

#[test]
fn annotation_follows_validandose() {
    // Con anotación, un inicializador incompatible sigue siendo error.
    err_contains(
        "fn main() -> int { let x: int = true; x }",
        "initialized with bool",
    );
}

// ----- M9.1: traits -----

#[test]
fn trait_e_impl_valid_vals() {
    check_src(r#"
        trait Showable { fn show(self) -> string; }
        struct Point { x: int, y: int }
        impl Showable for Point { fn show(self) -> string { "p" } }
        fn main() -> int { let p = Point { x: 1, y: 2 }; print(p.show()); 0 }
    "#).expect("trait/impl válidos");
}

#[test]
fn trait_for_enum_and_primitive() {
    check_src(r#"
        trait Value { fn value(self) -> int; }
        enum Coin { Cara, Cruz }
        impl Value for Coin { fn value(self) -> int { match (self) { Coin.Cara => 1, Coin.Cruz => 0 } } }
        impl Value for int { fn value(self) -> int { self } }
        fn main() -> int { Coin.Cara.value() + 5.value() }
    "#).expect("impl para enum y primitivo");
}

#[test]
fn self_en_return_val_y_method_internal() {
    check_src(r#"
        trait P { fn add(self, o: Point) -> Point; fn double(self) -> Self; }
        struct Point { x: int, y: int }
        impl P for Point {
            fn add(self, o: Point) -> Point { Point { x: self.x + o.x, y: self.y + o.y } }
            fn double(self) -> Self { self.add(self) }
        }
        fn main() -> int { let p = Point { x: 1, y: 2 }; let q = p.double(); q.x }
    "#).expect("Self en return_val y self.method() internal");
}

#[test]
fn field_wins_over_trait_method() {
    // Un campo función del struct tiene prioridad sobre un método de trait homónimo.
    check_src(r#"
        trait T { fn f(self) -> int; }
        struct S { f: fn() -> int, x: int }
        impl T for S { fn f(self) -> int { self.x } }
        fn cero() -> int { 0 }
        fn main() -> int { let s = S { f: cero, x: 9 }; s.f() }
    "#).expect("el campo 'f' gana: se invoca el valor del campo, no el método");
}

#[test]
fn impl_does_not_cover_all_methods() {
    err_contains(
        r#"trait T { fn a(self) -> int; fn b(self) -> int; }
           struct S { x: int }
           impl T for S { fn a(self) -> int { self.x } }
           fn main() -> int { 0 }"#,
        "does not implement method 'b'",
    );
}

#[test]
fn impl_with_different_signature() {
    err_contains(
        r#"trait T { fn a(self) -> int; }
           struct S { x: int }
           impl T for S { fn a(self) -> bool { true } }
           fn main() -> int { 0 }"#,
        "returns bool, but the trait requires int",
    );
}

#[test]
fn method_ambiguous_between_two_traits() {
    err_contains(
        r#"trait A { fn f(self) -> int; }
           trait B { fn f(self) -> int; }
           struct S { x: int }
           impl A for S { fn f(self) -> int { 1 } }
           impl B for S { fn f(self) -> int { 2 } }
           fn main() -> int { 0 }"#,
        "ambiguo",
    );
}

#[test]
fn impl_of_nonexistent_trait() {
    err_contains(
        r#"struct S { x: int }
           impl NoExiste for S { fn f(self) -> int { 1 } }
           fn main() -> int { 0 }"#,
        "trait 'NoExiste' not declared",
    );
}

#[test]
fn concrete_impl_over_generic_ty_is_error() {
    // `impl T for Box` sin declarar los parámetros de tipo: M9.2b pide `impl<A> T for
    // Box<A>`. El error guía hacia esa forma.
    err_contains(
        r#"trait T { fn f(self) -> int; }
           struct Box<A> { v: A }
           impl T for Box { fn f(self) -> int { 1 } }
           fn main() -> int { 0 }"#,
        "is generic: declare its parameters in the impl",
    );
}

#[test]
fn semantic_index_hover_of_variable() {
    // M10.2b: el índice registra el tipo de un uso de identificador.
    let src = "fn main() -> int {\n  let x = 5;\n  x\n}";
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    let idx = semantic_index(&mut prog);
    let h = idx.hovers.iter().find(|h| h.line == 3 && h.col == 3).expect("hover de x");
    assert_eq!(h.text, "x: int");
    assert_eq!(h.len, 1);
    // Y registra su definición (el `let` de la línea 2).
    let d = idx.defs.iter().find(|d| d.line == 3 && d.col == 3).expect("def de x");
    assert_eq!((d.def_line, d.def_col), (2, 3));
}

#[test]
fn semantic_index_hover_of_ty() {
    // M10.2f: el índice registra el uso de un nombre de tipo en un literal de struct y la
    // construcción de un enum, con su posición de declaración (ir-a-definición).
    let src = "struct Point { x: int }\nenum Color { Rojo }\nfn main() -> int {\n  let p = Point { x: 1 };\n  let c = Color.Rojo;\n  p.x\n}";
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    let idx = semantic_index(&mut prog);
    // Hover del nombre `Point` en el literal (línea 4, col 11).
    let h = idx.hovers.iter().find(|h| h.line == 4 && h.col == 11).expect("hover de Point");
    assert_eq!(h.text, "struct Point");
    // Def → la declaración del struct (línea 1).
    let d = idx.defs.iter().find(|d| d.line == 4 && d.col == 11).expect("def de Point");
    assert_eq!(d.def_line, 1);
    // Hover del enum `Color` en la construcción (línea 5).
    let he = idx.hovers.iter().find(|h| h.line == 5 && h.text == "enum Color").expect("hover de Color");
    assert_eq!(he.line, 5);
    // Hover de la **variante** `Rojo` (tras el `.`): su firma. `Color.Rojo` no tiene payload.
    let hv = idx.hovers.iter().find(|h| h.line == 5 && h.text == "Color.Rojo").expect("hover de Rojo");
    assert!(hv.col > he.col, "la variant va after el enum: {} vs {}", hv.col, he.col);
}

#[test]
fn semantic_index_hover_in_interpolation() {
    // El `to_string(e)` sintético de `${e}` comparte posición con `e`; su hover NO debe taparlo.
    // Hover sobre `area` dentro de `${area(3.0)}` → la función, nunca `to_string`.
    let src = "fn area(r: float) -> float { r * r }\nfn main() {\n  print(\"x: ${area(3.0)}\");\n}";
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    let idx = semantic_index(&mut prog);
    // En la línea 3, NINGÚN hover debe ser de `to_string` (el wrapper sintético se omite).
    assert!(!idx.hovers.iter().any(|h| h.line == 3 && h.text.starts_with("to_string:")),
        "el to_string sintético no registra hover");
    // Y `area` sí tiene su hover de función.
    assert!(idx.hovers.iter().any(|h| h.line == 3 && h.text == "area: fn(float) -> float"),
        "hover de area en la interpolación");
}

#[test]
fn semantic_index_hover_in_string_ufcs() {
    // En una cadena `v.doble().inc().doble()` todos los eslabones comparten la posición del
    // receptor: las dos `.doble()` colisionaban en `field_name_pos` y la primera perdía su hover.
    // Ahora se registran ambas posiciones.
    let src = "fn double(x: int) -> int { x * 2 }\nfn inc(x: int) -> int { x + 1 }\nfn main() -> int {\n  let v: int = 5;\n  v.double().inc().double()\n}";
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    let idx = semantic_index(&mut prog);
    // Los dos `doble` de la línea 5 tienen hover en posiciones distintas.
    let cols: Vec<usize> = idx.hovers.iter()
        .filter(|h| h.line == 5 && h.text == "double: fn(int) -> int").map(|h| h.col).collect();
    assert!(cols.len() >= 2, "ambas `.double()` con hover: {cols:?}");
    assert!(cols[0] != cols[1], "en columnas distintas: {cols:?}");
}

#[test]
fn semantic_index_hover_in_match() {
    // M10.2f: dentro de un `match` el índice registra el escrutinio, el enum y la variante del
    // patrón, y los bindings que liga (tanto en el patrón como en el cuerpo).
    let src = "enum Shape { Circulo(float), Punto }\nfn area(f: Shape) -> float {\n  match (f) {\n    Shape.Circulo(r) => r,\n    Shape.Punto => 0.0,\n  }\n}\nfn main() -> int { 0 }";
    let tokens = crate::lexer::lex(src).expect("lex ok");
    let mut prog = crate::parser::parse(tokens).expect("parse ok");
    let idx = semantic_index(&mut prog);
    // Enum y variante en el patrón (línea 4).
    assert!(idx.hovers.iter().any(|h| h.line == 4 && h.text == "enum Shape"), "hover enum en patrón");
    assert!(idx.hovers.iter().any(|h| h.line == 4 && h.text == "Shape.Circulo(float)"), "hover variant en patrón");
    // Binding `r` del patrón → su tipo.
    assert!(idx.hovers.iter().any(|h| h.line == 4 && h.text == "r: float"), "hover binding en patrón");
}

#[test]
fn impl_generic_valid() {
    // M9.2b-1: `impl<A> T for Box<A>` con un método que no usa A.
    assert!(check_src(
        r#"trait T { fn f(self) -> int; }
           struct Box<A> { v: A }
           impl<A> T for Box<A> { fn f(self) -> int { 1 } }
           fn main() -> int { let c = Box { v: 9 }; c.f() }"#,
    ).is_ok());
}

#[test]
fn generic_impl_malformed_target_is_error() {
    // El objetivo de un impl genérico debe ser `Box<A>` con sus propios parámetros.
    err_contains(
        r#"trait T { fn f(self) -> int; }
           struct Box<A> { v: A }
           impl<A> T for Box<int> { fn f(self) -> int { 1 } }
           fn main() -> int { 0 }"#,
        "must apply to 'Box<A>'",
    );
}

#[test]
fn self_outside_impl_is_error() {
    err_contains(
        "fn f(x: Self) -> int { 1 } fn main() -> int { 0 }",
        "'Self' is only valid inside a trait or impl",
    );
}

#[test]
fn nonexistent_method_is_not_field_or_function() {
    err_contains(
        r#"struct S { x: int }
           fn main() -> int { let s = S { x: 1 }; s.noexiste() }"#,
        "no field or function",
    );
}

// ----- M9.2: bounds de genéricos -----

#[test]
fn concrete_bound_and_forwarding() {
    check_src(r#"
        trait Value { fn value(self) -> int; }
        struct Point { x: int }
        impl Value for Point { fn value(self) -> int { self.x } }
        impl Value for int { fn value(self) -> int { self } }
        fn double<T: Value>(x: T) -> int { x.value() + x.value() }
        fn forward<T: Value>(x: T) -> int { double(x) }
        fn main() -> int {
            let p = Point { x: 5 };
            double(p) + double(9) + forward(p)
        }
    "#).expect("bound concreto + reenvío");
}

#[test]
fn bounds_multiples() {
    check_src(r#"
        trait A { fn a(self) -> int; }
        trait B { fn b(self) -> int; }
        struct S { x: int }
        impl A for S { fn a(self) -> int { self.x } }
        impl B for S { fn b(self) -> int { self.x } }
        fn usar<T: A + B>(x: T) -> int { x.a() + x.b() }
        fn main() -> int { let s = S { x: 1 }; usar(s) }
    "#).expect("T: A + B");
}

#[test]
fn bound_ty_does_not_implement() {
    err_contains(
        r#"trait Value { fn value(self) -> int; }
           struct Point { x: int }
           fn usar<T: Value>(x: T) -> int { x.value() }
           fn main() -> int { let p = Point { x: 1 }; usar(p) }"#,
        "Point does not implement 'Value'",
    );
}

#[test]
fn bound_method_outside_del_trait() {
    err_contains(
        r#"trait Value { fn value(self) -> int; }
           fn usar<T: Value>(x: T) -> int { x.other() }
           fn main() -> int { 0 }"#,
        "no field or function 'other'",
    );
}

#[test]
fn forwarding_without_bound_is_error() {
    err_contains(
        r#"trait Value { fn value(self) -> int; }
           fn usar<T: Value>(x: T) -> int { x.value() }
           fn forwarder<U>(y: U) -> int { usar(y) }
           fn main() -> int { 0 }"#,
        "is not bounded by 'Value'",
    );
}

#[test]
fn bound_a_trait_nonexistent() {
    err_contains(
        "fn usar<T: NoExiste>(x: T) -> int { 0 } fn main() -> int { 0 }",
        "trait 'NoExiste' not declared",
    );
}

// ----- M9.3a: métodos por defecto -----

#[test]
fn default_method_inherited_and_overridden() {
    check_src(r#"
        trait Value {
            fn base(self) -> int;
            fn double(self) -> int { self.base() + self.base() }
        }
        struct A { n: int }
        impl Value for A { fn base(self) -> int { self.n } }
        struct B { n: int }
        impl Value for B { fn base(self) -> int { self.n } fn double(self) -> int { 0 } }
        fn main() -> int {
            let a = A { n: 1 };
            let b = B { n: 2 };
            a.double() + b.double()
        }
    "#).expect("default heredado por A, redefinido por B");
}

#[test]
fn required_method_without_default_stays_mandatory() {
    err_contains(
        r#"trait T { fn req(self) -> int; fn opt(self) -> int { 0 } }
           struct S { x: int }
           impl T for S { fn opt(self) -> int { self.x } }
           fn main() -> int { 0 }"#,
        "does not implement method 'req'",
    );
}

#[test]
fn default_method_via_bound() {
    check_src(r#"
        trait Greeting {
            fn name(self) -> int;
            fn double(self) -> int { self.name() + self.name() }
        }
        struct P { v: int }
        impl Greeting for P { fn name(self) -> int { self.v } }
        fn usar<T: Greeting>(x: T) -> int { x.double() }
        fn main() -> int { let p = P { v: 1 }; usar(p) }
    "#).expect("default invocado vía bound");
}

// ----- M9.3b: trait objects -----

#[test]
fn trait_object_coercion_y_dispatch() {
    check_src(r#"
        trait Shape { fn area(self) -> int; }
        struct Square { lado: int }
        impl Shape for Square { fn area(self) -> int { self.lado * self.lado } }
        struct Rect { ancho: int, alto: int }
        impl Shape for Rect { fn area(self) -> int { self.ancho * self.alto } }
        fn total(xs: [dyn Shape]) -> int {
            var s = 0; var i = 0;
            while (i < xs.len()) { s = s + xs[i].area(); i = i + 1; }
            s
        }
        fn main() -> int {
            let fs: [dyn Shape] = [Square { lado: 2 }, Rect { ancho: 3, alto: 4 }];
            total(fs)
        }
    "#).expect("array heterogéneo de trait objects + dispatch");
}

#[test]
fn trait_object_ty_does_not_implement() {
    err_contains(
        r#"trait Shape { fn area(self) -> int; }
           struct P { x: int }
           fn main() -> int { let f: dyn Shape = P { x: 1 }; 0 }"#,
        "does not implement 'Shape'",
    );
}

#[test]
fn trait_object_object_safety() {
    err_contains(
        r#"trait Clone { fn copy(self) -> Self; }
           struct P { x: int }
           impl Clone for P { fn copy(self) -> Self { P { x: self.x } } }
           fn usar(p: dyn Clone) -> int { let q = p.copy(); 0 }
           fn main() -> int { 0 }"#,
        "uses 'Self': it is not callable on 'dyn Clone'",
    );
}

#[test]
fn dyn_of_nonexistent_trait() {
    err_contains(
        "fn f(x: dyn NoExiste) -> int { 0 } fn main() -> int { 0 }",
        "trait 'NoExiste' not declared",
    );
}

// ----- M10.1: anotaciones -----

#[test]
fn test_valid() {
    check_src(r#"
        @test
        fn ok() -> bool { 1 + 1 == 2 }
        fn main() -> int { 0 }
    "#).expect("@test con signature () -> bool");
}

#[test]
fn test_signature_incorrect() {
    err_contains(
        "@test fn malo() -> int { 1 } fn main() -> int { 0 }",
        "must return bool",
    );
}

#[test]
fn test_with_parameters() {
    err_contains(
        "@test fn malo(x: int) -> bool { true } fn main() -> int { 0 }",
        "must not take parameters",
    );
}

#[test]
fn unknown_annotation() {
    err_contains(
        "@magia fn f() -> bool { true } fn main() -> int { 0 }",
        "unknown annotation: '@magia'",
    );
}

#[test]
fn test_annotation_on_struct_is_error() {
    err_contains(
        "@test struct S { x: int } fn main() -> int { 0 }",
        "'@test' is only allowed on functions",
    );
}

#[test]
fn derive_eq_struct_y_enum() {
    check_src(r#"
        @derive(Eq)
        struct Point { x: int, y: int }
        @derive(Eq)
        enum Color { Rojo, Verde, Azul }
        @derive(Eq)
        enum Form { Circulo(int), Rect(int, int) }
        fn main() -> int {
            let p = Point { x: 1, y: 2 };
            let c = Color.Rojo;
            let f = Form.Rect(1, 2);
            if (p.eq(p)) { 0 } else { 1 }
        }
    "#).expect("@derive(Eq) para struct y enum (unit y con payload)");
}

#[test]
fn derive_eq_compone_con_bound() {
    check_src(r#"
        @derive(Eq)
        enum Color { Rojo, Verde }
        fn equal<T: Eq>(a: T, b: T) -> bool { a.eq(b) }
        fn main() -> int { if (equal(Color.Rojo, Color.Rojo)) { 0 } else { 1 } }
    "#).expect("un type derivado satisface el bound T: Eq");
}

#[test]
fn derive_trait_not_supported() {
    err_contains(
        "@derive(Ord) struct P { x: int } fn main() -> int { 0 }",
        "cannot derive 'Ord'",
    );
}

#[test]
fn derive_on_generic_type_is_error() {
    err_contains(
        "@derive(Eq) struct Box<T> { v: T } fn main() -> int { 0 }",
        "generic type",
    );
}

#[test]
fn derive_show_struct_y_enum() {
    check_src(r#"
        @derive(Show)
        struct Point { x: int, y: int }
        @derive(Show)
        enum Color { Rojo, RGB(int, int, int) }
        @derive(Show)
        struct Label { name: string, location: Point, color: Color }
        fn main() -> int {
            let e = Label { name: "o", location: Point { x: 1, y: 2 }, color: Color.Rojo };
            print(e.show());
            0
        }
    "#).expect("@derive(Show) para struct, enum y struct nested");
}

#[test]
fn derive_eq_and_show_together() {
    check_src(r#"
        @derive(Eq, Show)
        struct P { x: int }
        fn main() -> int { if (P { x: 1 }.eq(P { x: 1 })) { 0 } else { 1 } }
    "#).expect("@derive(Eq, Show) genera ambos impls");
}

#[test]
fn derive_show_unsupported_field_is_error() {
    // M274: un campo arreglo (incluso anidado) se deriva vía `impl<T: Show> Show for [T]`.
    check_src("@derive(Show) struct S { xs: [int], m: [[string]] } fn main() -> int { 0 }")
        .expect("arrays de Show se derivan");
    err_contains(
        "@derive(Show) struct S { f: fn(int) -> int } fn main() -> int { 0 }",
        "cannot derive Show for a field of type fn(int) -> int",
    );
}

/// M299 (findings 1.27.11 #12): un struct de la raíz (sin módulo) al que le falta un campo no lleva
/// sugerencia de constructor; el caso con módulo (`ui.MenuItem` → `ui.item(...)`) va por el loader
/// en `tests/ui_cli.rs`.
#[test]
fn missing_field_of_a_root_struct_has_no_constructor_hint() {
    let e = check_src("struct P { x: int, y: int } fn main() -> int { let p: P = P { x: 1 }; p.x }").expect_err("falta y");
    assert!(e.msg.contains("missing field 'y' in the literal of 'P'") && !e.msg.contains("constructor"), "{}", e.msg);
}

/// M310 (findings #44/#53): patrones de tupla y literales; exhaustividad por matriz (anidada).
#[test]
fn tuple_and_literal_patterns_exhaustiveness() {
    // Tupla de bools cubierta por literales.
    assert!(check_src("fn f(t: (bool, bool)) -> int { match (t) { (true, true) => 1, (true, false) => 2, (false, _) => 0 } }\nfn main() {}").is_ok());
    err_contains(
        "fn f(t: (bool, bool)) -> int { match (t) { (true, true) => 1, (false, _) => 0 } }\nfn main() {}",
        "non-exhaustive match on (bool, bool): some nested cases are not covered",
    );
    // Literales de int/string: hace falta un comodín.
    err_contains("fn f(n: int) -> int { match (n) { 0 => 1, 1 => 2 } }\nfn main() {}", "non-exhaustive match on int");
    assert!(check_src("fn f(s: string) -> int { match (s) { \"a\" => 1, _ => 0 } }\nfn main() {}").is_ok());
    // Anidado: `Some(Some(_))` + `None` no cubre `Some(None)`; con él, sí (sin comodín).
    err_contains(
        "fn f(o: Option<Option<int>>) -> int { match (o) { Option.Some(Option.Some(_)) => 1, Option.None => 0 } }\nfn main() {}",
        "non-exhaustive match on Option<Option<int>>",
    );
    assert!(check_src("fn f(o: Option<Option<int>>) -> int { match (o) { Option.Some(Option.Some(_)) => 1, Option.Some(Option.None) => 2, Option.None => 0 } }\nfn main() {}").is_ok());
    // Literal con tipo equivocado y tupla de aridad distinta.
    err_contains("fn f(n: int) -> int { match (n) { \"a\" => 1, _ => 0 } }\nfn main() {}", "the literal pattern is string, but the value here is int");
    err_contains("fn f(t: (int, int)) -> int { match (t) { (a, b, c) => 1 } }\nfn main() {}", "the pattern is a tuple of 3 element(s), but the value here is a tuple of 2");
    // Los bindings de una tupla reciben el tipo de su posición.
    assert!(check_src("fn f(t: (int, string)) -> string { match (t) { (n, s) => s + n.to_string() } }\nfn main() {}").is_ok());
}

/// M315 (findings #70): un builtin como VALOR donde se espera un tipo función.
#[test]
fn builtins_as_function_values() {
    assert!(check_src("fn main() { let xs = [1, 2]; let ss: [string] = xs.map(to_string); print(ss.len()); }").is_ok());
    assert!(check_src("fn main() { let f: fn(int) -> string = to_string; print(f(1)); }").is_ok());
    assert!(check_src("fn apply(f: fn(char) -> int, c: char) -> int { f(c) }\nfn main() { print(apply(char_code, 'a')); }").is_ok());
    // Un tipo que el builtin no acepta, un retorno que no cuadra y el uso sin tipo esperado.
    err_contains("fn main() { let ps = [[1]]; print(ps.map(to_string)); }", "the builtin 'to_string' cannot be used as a value of type fn([int]) -> U");
    // rayfocus #459: un struct sin `Show` ya se convierte (la forma por defecto, como `print`).
    assert!(check_src("struct P { x: int }\nfn main() { let ps = [P { x: 1 }]; print(ps.map(to_string)); }").is_ok());
    err_contains("fn main() { let f: fn(int) -> int = to_string; }", "'f' is declared as fn(int) -> int but initialized with fn(int) -> string");
    err_contains("fn main() { let g = to_string; }", "name 'to_string' not declared (the builtin 'to_string' can be a value only where a function type is expected");
    // Una variable local con el nombre del builtin gana (no es el builtin).
    assert!(check_src("fn main() { let to_string = fn(x: int) -> int { x }; let f: fn(int) -> int = to_string; print(f(1)); }").is_ok());
}

/// M311 (findings #54): alias de tipo — expansión en firmas, campos, genéricos y cadenas; errores.
#[test]
fn type_aliases_expand_and_are_validated() {
    assert!(check_src("type Id = int;\ntype Ids = [Id];\ntype Pair<T> = (T, T);\ntype Res<T> = Result<T, string>;\ntype Lookup<K, V> = Map<K, V>;\nstruct U { id: Id, tags: Ids }\nfn swap<T>(p: Pair<T>) -> Pair<T> { (p.1, p.0) }\nfn f(m: Lookup<string, Id>) -> Res<Ids> { Result.Ok([m.len()]) }\nfn main() { let u = U { id: 1, tags: [2] }; let p: Pair<Id> = (u.id, u.tags[0]); print(swap(p).0); let h: fn(Id) -> Id = fn(x: Id) -> Id { x + 1 }; print(h(1)); }").is_ok());
    // Un alias es el tipo: `Id` e `int` son intercambiables; un alias de tupla casa con la tupla.
    assert!(check_src("type Id = int;\nfn g(x: int) -> Id { x }\nfn main() { let a: Id = g(1); let b: int = a; print(b); }").is_ok());
    err_contains("type A = [B];\ntype B = A;\nfn main() {}", "type alias 'A' refers to itself (through 'A' -> 'B' -> 'A')");
    err_contains("type A = int;\nstruct A { x: int }\nfn main() {}", "'A' is already a type; it cannot also be a type alias");
    err_contains("type P<T> = (T, T);\nfn f(p: P<int, int>) {}\nfn main() {}", "'P' expects 1 type argument(s), got 2");
    err_contains("type P<T> = (T, T);\ntype P<U> = U;\nfn main() {}", "type alias 'P' declared twice");
    err_contains("type Q = Nope;\nfn main() {}", "unknown type: 'Nope' not declared");
    err_contains("type Id = int;\nfn main() { let s: Id = \"x\"; }", "'s' is declared as int but initialized with string");
}

/// M310 (findings #52): `dyn Trait` como tipo de campo de struct (el trait se declara después).
#[test]
fn dyn_trait_field_in_struct() {
    assert!(check_src("struct H { g: dyn G }\ntrait G { fn hi(self) -> string; }\nstruct P { x: int }\nimpl G for P { fn hi(self) -> string { \"p\" } }\nfn main() { let h = H { g: P { x: 1 } }; print(h.g.hi()); }").is_ok());
    err_contains("struct H { g: dyn Nope }\nfn main() {}", "trait 'Nope' not declared");
}


/// M316 (findings #86): `f() == Option.None` toma `T` del otro operando, en cualquier orden y
/// también con `!=` y `Result.Err(...)`; los operandos incompatibles siguen con su mensaje.
#[test]
fn equality_against_a_bare_none_infers_from_the_other_operand() {
    check_src("fn f() -> Option<int> { Option.None }\nfn main() -> int { if (f() == Option.None) { 1 } else { 0 } }").expect("== None");
    check_src("fn f() -> Option<int> { Option.None }\nfn main() -> int { if (Option.None != f()) { 1 } else { 0 } }").expect("None != f()");
    check_src("fn main() -> int { let r: Result<int, string> = Result.Ok(1); if (r == Result.Err(\"x\")) { 1 } else { 0 } }").expect("== Err");
    err_contains("fn main() -> int { if (3 == Option.None) { 1 } else { 0 } }", "could not infer");
    err_contains("fn main() -> int { if (3 == \"a\") { 1 } else { 0 } }", "requires both operands of the same comparable type");
}

/// M316 (findings #89): un método de un trait de la stdlib implementado para el primitivo receptor
/// dice qué importar; un método inexistente, no.
#[test]
fn a_std_trait_method_on_a_primitive_hints_the_import() {
    err_contains(
        "fn main() -> int { print(\"a\".to_json()); 0 }",
        "no field or function 'to_json' applicable to string (the trait 'ToJson' in std/json declares it; add `import std/json;`)",
    );
    let e = check_src("fn main() -> int { 5.frobnicate() }").unwrap_err();
    assert!(!e.msg.contains("declares it"), "{}", e.msg);
}

/// M396 (rayplay #165): un tipo desconocido en un campo señala el CAMPO (línea y columna del tipo),
/// no la cabecera del struct; igual el «shadows your struct» de `Channel`, y la variante de un enum.
#[test]
fn unknown_field_type_points_at_the_field_not_the_struct_header() {
    let e = check_src("pub struct S {\n    a: int,\n    b: [Nope],\n}\nfn main() { }").unwrap_err();
    assert!(e.msg.contains("unknown type: 'Nope' not declared"), "{}", e.msg);
    assert_eq!((e.line, e.col), (3, 8), "{}", e.msg);
    let e = check_src("struct Channel { x: int, }\nstruct Stream {\n    name: string,\n    state: [Channel],\n}\nfn main() { }").unwrap_err();
    assert!(e.msg.contains("'Channel' is a builtin type"), "{}", e.msg);
    assert_eq!((e.line, e.col), (4, 12), "{}", e.msg);
    let e = check_src("enum E {\n    A,\n    B(Nope),\n}\nfn main() { }").unwrap_err();
    assert!(e.msg.contains("'Nope' not declared"), "{}", e.msg);
    assert_eq!(e.line, 3, "{}", e.msg);
}

