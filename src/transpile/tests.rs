//! Tests de `transpile` (movimiento puro; usar `git log --follow`).


/// **Guardia de la triple implementación (H11).** Cada builtin vive en 4 sitios (checker, VM,
/// intérprete, y ESTE backend nativo). Sin esta lista, un builtin nuevo añadido a los otros tres caía
/// en nativo en `emit_stub`/`Err("… no soportada")` **sin que ningún test lo detectara**. El test
/// `todos_los_builtins_estan_clasificados_para_nativo` exige que `builtins::names()` == esta lista: al
/// añadir un builtin a la tabla `BUILTINS`, el test FALLA hasta que se decide conscientemente su soporte
/// nativo (implementarlo en `emit_call`/`type_of`, o marcarlo stubbeado en `NATIVE_STUBBED_BUILTINS`).
/// No es la *implementación* (eso son las ramas de `emit_call`), sino el **checklist** que la obliga.
///
/// ⚠️ **Lo que este checklist NO prueba**: que el brazo exista. Un nombre puede estar aquí, fuera de
/// STUBBED, y no tener rama en `emit_call`/`type_of` — le pasó a `__reverse`/`__pop`/`__position`, que
/// figuraban como soportados y fallaban con "not supported in the native backend". La prueba de que un
/// brazo existe es EJECUTARLO: los tests de abajo (nivel transpilación) y
/// `cli_cli::build_native_covers_the_array_math_and_fs_surface` (nivel binario, nativo ≡ VM).
const NATIVE_TRACKED_BUILTINS: &[&str] = &[
    // Primitivos de string/bytes/map/arreglo (interceptados en emit_call por su nombre pelado).
    "__chars", "__concat", "__contains", "__contains_key", "__ends_with", "__from_utf8", "__get_or", "__index_of", "__last_index_of",
    "__sort_prim", "__index_of_or", "__last_index_of_or", "__parse_int_or",
    "__insert", "__keys", "__len", "__map_get", "__map_remove", "__pop", "__position", "__push",
    "__array_remove_at", "__array_insert_at",
    "__repeat", "__replace", "__reverse", "__split", "__starts_with", "__sub_bytes", "__substring",
    "__bytes_index_of", "__bytes_starts_with",
    "__to_bytes", "__to_lower", "__to_upper", "__trim", "__values", "__char_from_code",
    // Math (interceptados vía `std::math::*` en el sitio del wrapper).
    "__acos", "__asin", "__atan", "__atan2", "__ceil", "__cos", "__exp", "__floor", "__float_bits",
    "__float_from_bits", "__float32_bits", "__float32_from_bits", "__format_float", "__ln", "__log10", "__log2", "__pow", "__round", "__sin", "__sqrt", "__tan",
    "__trunc", "__sinh", "__cosh", "__tanh", "__asinh", "__acosh", "__atanh", "__unicode_normalize",
    // I/O de archivos + parse (interceptados vía `std::fs::*` / builtins públicos).
    "__append_file", "__append_file_bytes", "__copy_file", "__env", "__exists", "__file_size",
    "__is_dir", "__is_file", "__list_dir", "__make_temp_dir", "__mkdir", "__mtime", "__open", "__parse_float", "__parse_int",
    "__base64_decode", "__base64_decode_bytes", "__base64_encode",
    "__read_file", "__read_file_bytes", "__read_line", "__read_line_handle", "__read_bytes_handle",
    "__remove_all", "__seek_handle", "__temp_dir", "__write_bytes_handle", "__sync_handle", "__sync_data_handle", "__try_lock_handle", "__unlock_handle", "__stat", "__real_path", "__symlink", "__read_link", "__set_mtime", "__create_mode", "__mkdir_mode", "__chmod", "__watch", "__watch_next", "__remove_dir",
    "__remove_file", "__rename", "__write_file", "__write_file_bytes", "__write_handle",
    "__stdout_write", "__stderr_write", "__stdout_write_bytes", "__stdout_flush",
    "__stdin_read", "__stdin_read_timeout",
    "__signal_listen", "__term_is_tty", "__term_size", "__term_size_px", "__term_raw_on", "__term_raw_off",
    "__audio_open", "__audio_played", "__audio_write", "__audio_drain", "__audio_flush", "__audio_read", "__midi_op", "__midi_read", "__midi_write",
    // Reloj + PRNG (interceptados vía `std::time::*` / `std::random::*`).
    "__local_offset", "__monotonic", "__monotonic_nanos", "__now", "__random", "__random_int", "__random_seed", "__sleep",
    // FFI (interceptado vía `std::ffi::errno` → helper `__ray_ffi_errno`).
    "__ffi_errno", "__ffi_lib_available", "__ffi_null", "__ffi_offset", "__ffi_addr", "__ffi_read",
    // Sockets TCP/UDP (interceptados vía `std::net::*`).
    "__local_port", "__socket_read", "__socket_read_bytes", "__socket_set_keepalive", "__socket_set_buffer", "__socket_set_nodelay", "__socket_set_read_timeout", "__socket_set_write_timeout", "__socket_shutdown_write",
    "__peer_addr", "__socket_write", "__socket_write_bytes", "__tcp_accept", "__tcp_connect", "__tcp_connect_timeout", "__tcp_listen",
    "__udp_bind", "__udp_recv_from", "__udp_send_to",
    // Cripto/TLS/SQLite (interceptados → `ray_runtime::*`, features bajo demanda).
    "__chacha20poly1305_open", "__chacha20poly1305_seal", "__crypto_random_bytes",
    "__ed25519_public_key", "__ed25519_sign", "__ed25519_verify", "__hasher_clone", "__hasher_final", "__hasher_new", "__hasher_update", "__hmac_sha256", "__hmac", "__pk_op", "__qr_matrix", "__sha1", "__charset_op",
    "__md5", "__sha256", "__sha512", "__sqlite_exec", "__sqlite_exec_opt", "__sqlite_open", "__sqlite_query", "__sqlite_query_columns", "__sqlite_query_nulls", "__tls_accept",
    "__tls_connect", "__tls_connect_h2", "__tls_connect_opts", "__tls_peer_cert", "__tls_peer_chain", "__tls_upgrade", "__tls_upgrade_insecure", "__tls_accept_alpn", "__tls_alpn",
    // M114: acuerdo de claves X25519 + HKDF + comparación en tiempo constante.
    "__constant_time_eq", "__hkdf_sha256", "__x25519_public_key", "__x25519_shared_secret",
    "__pbkdf2_hmac_sha256", // M290
    // Concurrencia + canales + varios públicos (ramas de emit_call). Las funciones ASOCIADAS `Map.new`/
    // `Channel.new`/`Channel.bounded` (tabla ASSOC, no `names()`) se manejan antes del match; no van aquí.
    "__recv", "add_to", "args", "bytes_concat", "chars_to_string", "bytes_of", "char_code", "__char_is", "close", "eprint", "join",
    "exit", "panic", "print", "scope", "spawn_isolated", "select", "__select_timeout", "try_recv", "try_send", "send", "signals", "spawn", "to_string",
    // M365: actor por worker (emit_call: __ray_spawn_local, __ray_worker_id, __ray_worker_count).
    "spawn_local", "worker_id", "worker_count",
    "__bigint_op", "__deflate_op",
    // M266: llavero del sistema.
    "__keychain",
    // H21-N2: `__task_failed` (el primitivo tras `try_join`) YA está portado (sobre `wait()` de N1).
    "__task_failed",
    // M97.2: `__try_call` (el primitivo tras `try_call`) → `catch_unwind` en el MISMO hilo.
    "__try_call",
    // M100: `__run` (procesos del SO, IDEAS §53.8) → `__ray_run` (ray_runtime::process, fase 1b).
    "__run",
    // M100 v2: los primitivos del streaming (IDEAS §53.9) → helpers __ray_proc_* (fase 2c).
    "__proc_spawn", "__proc_read", "__proc_write", "__proc_try_wait", "__proc_kill",
    // M237: pseudo-terminal.
    "__proc_spawn_pty", "__proc_resize",
    // M264: pid y hang-up.
    "__proc_pid", "__proc_hangup",
    // M246: lanzamiento desacoplado y relanzamiento.
    "__proc_spawn_detached", "__self_command", "__self_pid",
    // M458: std/locale.
    "__preferred_languages",
    // M247: identidad de la app horneada.
    "__app_info",
    // M263: la URL del dev server del frontend (literal vacío en el nativo).
    "__ui_frontend_url",
    // M146: std/ui (ventana + webview) → helpers __ray_ui_* (PR del backend nativo).
    "__ui_open", "__ui_open_with", "__ui_eval_js", "__ui_next_event",
    // M225: reply/reply_json con el escape nativo.
    "__ui_reply",
    // M226: montajes del esquema ray://.
    "__ui_mount", "__ui_mount_bytes",
    // M229: foco.
    "__ui_focus",
    // M257: operaciones de ventana por nombre.
    "__ui_window",
    // M239: barra de título en caliente.
    "__ui_set_titlebar",
    // M327: fondo bajo la página en caliente.
    "__ui_set_background",
    // M235: escritorio y portapapeles; `platform` es un literal del target.
    "__ui_desktop", "__ui_clipboard", "platform", "arch",
    // M236: menús con posición y estado por tag.
    "__ui_menu_at", "__ui_set_menu_item", "__ui_replace_menu",
    // M232: regex.onig (dialecto Oniguruma en ray_runtime).
    "__onig_compile", "__onig_search",
    // M148: menús + diálogos de archivo.
    "__ui_menu", "__ui_app_menu", "__ui_set_about", "__ui_dialog",
    // M258: diálogo de archivo con opciones y diálogo de mensaje.
    "__ui_dialog_with", "__ui_message",
    // M259: menú contextual.
    "__ui_popup_menu",
    // M147: std/embed (assets del proyecto) → tabla __RAY_EMBED horneada + helpers __ray_embed_*.
    "__embed_read", "__embed_list",
    // M234: raíz en disco de los embebidos (siempre "" en el nativo).
    "__embed_root",
];

/// Subconjunto de `NATIVE_TRACKED_BUILTINS` que el backend nativo NO soporta: su uso cae en un stub que
/// panica o en un error de transpilación (documenta la cobertura sin sobre-afirmar). Vacío desde
/// H21-N2 (`__task_failed`/`try_join` se portaron sobre la contención de fallos de N1; los `__ui_*`
/// de M146 pasaron por aquí un PR y ya tienen backend).
const NATIVE_STUBBED_BUILTINS: &[&str] = &[];

use super::transpile;

/// El primer temporal numerado `<prefix><N>` que aparece en el `ray_main` del Rust generado
/// (p. ej. `__rt_sp3`): los contadores dependen de lo que el prelude emite antes.
fn temp_prefix(rust: &str, prefix: &str) -> String {
    let main_i = rust.find("fn ray_main(").unwrap_or(0);
    let body = &rust[main_i..];
    let at = body.find(prefix).unwrap_or_else(|| panic!("no hay temporal {prefix} en ray_main: {rust}"));
    let digits: String = body[at + prefix.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
    format!("{prefix}{digits}")
}

fn transpile_src(src: &str) -> String {
    let tokens = crate::lexer::lex(src).expect("lex");
    let mut prog = crate::parser::parse(tokens).expect("parse");
    crate::checker::check(&mut prog).expect("check");
    transpile(&prog).expect("transpile").source
}

/// M384 (ray-elements #133/#137): `[] + xs` toma el tipo del otro operando también en nativo (antes
/// «empty array literal without an annotation»), y una tupla con `Option.None` dentro de un brazo
/// de `match` transpila (el checker ya le dio el tipo del otro brazo).
#[test]
fn empty_array_concat_and_tuples_with_none_transpile() {
    let rs = transpile_src("fn main() -> int { let entries: [string] = [\"a\"]; let q: [string] = [] + entries; let r = [] + entries; q.len() + r.len() }");
    // Con un operando `[]` el resultado es una copia del otro, sin `extend` (nov 2026: `xs + []`
    // dejaba un `Vec::new()` sin tipo y rustc daba E0283).
    assert!(rs.contains("let __rt_v = entries.clone().borrow().clone(); Rc::new(std::cell::RefCell::new(__rt_v))"), "{rs}");
    assert!(!rs.contains("__rt_v.extend("), "{rs}");
    let rs = transpile_src("fn main() -> int { let xs: [int] = [1]; let a = xs + []; let b = xs + [2]; a.len() + b.len() }");
    assert!(rs.contains("__rt_v.extend("), "{rs}");
    let rs = transpile_src("fn f(r: Result<int, string>) -> int { let t = match (r) { Result.Ok(v) => (\"ok\", Option.Some(v)), Result.Err(e) => (\"error\", Option.None) }; match (t) { (_, Option.Some(v)) => v, (_, Option.None) => 0 } }\nfn main() -> int { f(Result.Ok(1)) }");
    assert!(rs.contains("fn f("), "{rs}");
}

/// M388 (rayplay #156): el extremo de un `for` sobre rango se evalúa a un temporal antes del
/// bucle — `for i in 0..s.len() { s[i] = 0; }` ya no retiene el `borrow()` de `s` durante el cuerpo
/// (en Rust los temporales del iterador de un `for` viven todo el bucle).
#[test]
fn for_range_bounds_are_evaluated_before_the_loop() {
    let rs = transpile_src("fn zero(s: [int]) -> unit { for i in 0..s.len() { s[i] = 0; } }\nfn main() -> int { var xs: [int] = [1, 2, 3]; zero(xs); for i in 0..xs.len() { xs.push(i); } xs.len() }");
    assert!(rs.contains("let __rt_hi: i64 = "), "{rs}");
    assert!(!rs.contains("for i in ("), "{rs}");
}

/// M391 (rayplay #157): un const arreglo de escalares tiene su `NAME__shared()` (thread_local) y
/// lo usan `C[i]`, `C.len()` y `C.contains(x)`; `let t = C;` y un const de structs no.
#[test]
fn scalar_const_arrays_are_read_from_a_shared_thread_local() {
    let rs = transpile_src("const TAB: [int] = [1, 2, 3];\nconst PS: [(int, int)] = [(1, 2)];\nfn main() -> int { let t = TAB; t.push(4); let (a, _) = PS[0]; TAB[0] + TAB.len() + t.len() + (if (TAB.contains(2)) { 1 } else { 0 }) + a }");
    assert!(rs.contains("fn TAB__shared()"), "{rs}");
    assert!(rs.contains("TAB__shared(); let __rt_i"), "{rs}");
    assert!(rs.contains("TAB__shared().borrow().len()"), "{rs}");
    assert!(rs.contains("TAB__shared().borrow().iter().any"), "{rs}");
    assert!(rs.contains("let t = TAB();"), "{rs}");
    assert!(!rs.contains("fn PS__shared()"), "{rs}");
}

/// M392 (raykv #155): con fibras, `fs.sync` corre en el pool bloqueante sobre un `try_clone` del
/// descriptor (la fibra aparca, el worker sigue); sin fibras, la llamada directa de siempre.
/// `sync_data` no cambia en ninguno de los dos modos.
#[test]
fn fs_sync_runs_in_the_blocking_pool_under_fibers() {
    // `import std/fs` necesita el loader (como el test de std/ffi).
    let dir = std::env::temp_dir().join(format!("ray_fs_sync_pool_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let src = "import std/fs;\nfn main() -> int { let h = fs.open(\"x.log\", \"w\").expect(\"open\"); let _ = fs.sync(h); let _ = fs.sync_data(h); 0 }\n";
    std::fs::write(dir.join("main.ray"), src).unwrap();
    let loaded = match crate::loader::load(&dir.join("main.ray")) { Ok(l) => l, Err(e) => panic!("no se pudo cargar std/fs: {}", e.message) };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let with = super::transpile_full(&prog, &[], false, true).expect("transpile").source;
    assert!(with.contains("f.try_clone()") && with.contains("ray_runtime::fibers::run_blocking(move || f.sync_all())"), "{with}");
    assert!(!with.contains("run_blocking(move || __ray_fsync_data"), "{with}");
    let without = super::transpile_full(&prog, &[], false, false).expect("transpile").source;
    assert!(without.contains("f.sync_all().map(|_| 0i64)") && !without.contains("run_blocking"), "{without}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// H11 — Guardia de la triple implementación. Cada builtin de la tabla `BUILTINS` debe estar
/// clasificado para el backend nativo (`NATIVE_TRACKED_BUILTINS`): así un builtin nuevo añadido a
/// checker/VM/intérprete no puede caer en nativo en un stub silencioso sin que este test lo cace.
#[test]
fn all_builtins_are_classified_for_native() {
    use std::collections::BTreeSet;
    let table: BTreeSet<&str> = crate::builtins::names().collect();
    let classified: BTreeSet<&str> = NATIVE_TRACKED_BUILTINS.iter().copied().collect();

    // (1) Todo builtin de la tabla está clasificado. Si esto falla: añadiste un builtin — impleméntalo
    //     en `emit_call`/`type_of` (o, si el backend nativo no lo soportará, márcalo stubbeado) y
    //     añade su nombre a `NATIVE_TRACKED_BUILTINS` en src/transpile/tests.rs.
    let unclassified: Vec<&str> = table.difference(&classified).copied().collect();
    assert!(
        unclassified.is_empty(),
        "builtins de BUILTINS sin clasificar para el backend nativo: {unclassified:?}\n\
         → decidí su soporte nativo y añádelos a NATIVE_TRACKED_BUILTINS (marca stubbeados los que no soporte)."
    );
    // (2) Sin entradas obsoletas (un builtin que se quitó de la tabla pero quedó en la lista).
    let stale: Vec<&str> = classified.difference(&table).copied().collect();
    assert!(
        stale.is_empty(),
        "entradas obsoletas en NATIVE_TRACKED_BUILTINS (ya no están en BUILTINS): {stale:?}"
    );
    // (3) Los stubbeados son un subconjunto de los clasificados (coherencia interna).
    for s in NATIVE_STUBBED_BUILTINS {
        assert!(classified.contains(s), "'{s}' está en STUBBED pero no en TRACKED");
    }
}

#[test]
fn transpiles_recursive_fib() {
    let rust = transpile_src(
        "fn fib(n: int) -> int { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }\n\
         fn main() { print(fib(10)); }",
    );
    assert!(rust.contains("fn fib(mut n: i64) -> i64"), "{}", rust);
    // H6: la resta de int baja al helper CHECKED (overflow → runtime error, como la VM).
    // Los args van IZADOS a temporales (clase RefCell-en-args, ago 2026).
    assert!(rust.contains("let __rt_a0 = __ray_sub(n, 1i64); fib(__rt_a0)"), "{}", rust);
    assert!(rust.contains("let __rt_a0 = 10i64; fib(__rt_a0) }.ray_show()"), "{}", rust);
}

#[test]
fn transpiles_for_range_loop() {
    let rust = transpile_src(
        "fn main() { var acc: int = 0; for i in 0..100 { acc = acc + i; } print(acc); }",
    );
    // M388: los extremos van a temporales antes del bucle (ver `for_range_bounds_are_evaluated_before_the_loop`).
    assert!(rust.contains("let __rt_lo: i64 = 0i64; let __rt_hi: i64 = 100i64; for i in __rt_lo..__rt_hi"), "{}", rust);
    assert!(rust.contains("let mut acc: i64 = 0i64"), "{}", rust); // anotación emitida (pina inferencia)
}

/// N6b: un `for` de rango con cuerpo puro-escalar IZA los `borrow()` de los arreglos que indexa
/// (un guard por arreglo antes del loop; dentro se indexa el guard, sin RefCell por elemento).
#[test]
fn hoists_borrows_out_of_pure_scalar_range_loops() {
    let rust = transpile_src(
        "fn dot(a: [float], b: [float], n: int) -> float {\n\
             var s = 0.0;\n\
             for k in 0..n { s = s + a[k] * b[k]; }\n\
             s\n\
         }\n\
         fn main() { print(dot([1.0, 2.0], [3.0, 4.0], 2) as int); }",
    );
    assert!(rust.contains("let __rt_bh_0 = a.borrow();"), "{}", rust);
    assert!(rust.contains("let __rt_bh_1 = b.borrow();"), "{}", rust);
    assert!(rust.contains("__rt_bh_0[__ray_idx(k, __rt_bh_0.len(), \""), "{}", rust);
    // los extremos del rango van a temporales ANTES de crear los guards (orden de efectos)
    assert!(rust.contains("let __rt_lo: i64 = 0i64; let __rt_hi: i64 = n;"), "{}", rust);
    // y dentro del cuerpo NO queda ningún borrow por elemento
    assert!(!rust.contains("a.borrow()[k"), "{}", rust);
}

/// N6b (negativo): cualquier cosa fuera del recorte puro-escalar — una llamada, una mutación de
/// arreglo (`push`), un string — desactiva el hoist: izar un préstamo por encima de un posible
/// `borrow_mut` convertiría código válido en pánico.
#[test]
fn does_not_hoist_when_the_body_calls_or_mutates() {
    // llamada a función de usuario en el cuerpo → sin hoist
    let call = transpile_src(
        "fn f(x: int) -> int { x }\n\
         fn main() {\n\
             let a = [1, 2, 3];\n\
             var s = 0;\n\
             for k in 0..3 { s = s + f(a[k]); }\n\
             print(s);\n\
         }",
    );
    assert!(!call.contains("__rt_bh_"), "{}", call);
    // mutación de un arreglo (push) en el cuerpo → sin hoist
    let push = transpile_src(
        "fn main() {\n\
             let a = [1, 2, 3];\n\
             var out: [int] = [];\n\
             for k in 0..3 { out.push(a[k]); }\n\
             print(out.len());\n\
         }",
    );
    assert!(!push.contains("__rt_bh_"), "{}", push);
    // arreglo de elemento NO escalar (strings) → sin hoist (fuera del recorte v1)
    let strings = transpile_src(
        "fn main() {\n\
             let a = [\"x\", \"y\"];\n\
             var n = 0;\n\
             for k in 0..2 { n = n + a[k].len(); }\n\
             print(n);\n\
         }",
    );
    assert!(!strings.contains("__rt_bh_"), "{}", strings);
}

/// N-D1/N-D2: `parse_int(s.substring(a, b))` e `index_of(s.substring(a, b), aguja)` se fusionan —
/// el camino ASCII trabaja sobre el slice sin materializar el `Rc<str>` intermedio. Y `parse_int`
/// TRIMEA (paridad con la VM: `parse_int(" 42 ")` es `Some(42)` en ambos motores).
#[test]
fn fuses_substring_into_parse_int_and_index_of() {
    let rust = transpile_src(
        "fn main() {\n\
             let s = \"id=42;x\";\n\
             print(parse_int(s.substring(3, 5)).unwrap_or(0));\n\
             print(index_of(s.substring(3, s.len()), \";\").unwrap_or(0));\n\
         }",
    );
    assert!(rust.contains("__rt_fs"), "{}", rust); // la fusión disparó
    assert!(rust.contains(".trim().parse::<i64>()"), "{}", rust); // y trimea, como la VM
    // el argumento fusionado no materializa la subcadena en el camino ASCII
    assert!(rust.contains("__rt_fs[__rt_lo..__rt_hi]"), "{}", rust);
}

/// ray-sublime #315 (M439): la lectura de un campo cierra su guard en un bloque propio
/// (`({ s.borrow().p.clone() })`), así que un argumento posterior que muta el mismo struct no
/// encuentra el `RefCell` prestado — en las llamadas interceptadas de la stdlib, en UFCS y en
/// cualquier otra expresión (un `+`, un builtin). `write_file_bytes` evalúa sus dos argumentos una sola vez.
#[test]
fn field_reads_close_their_borrow_guard_before_the_next_argument() {
    // `import std/fs` necesita el loader (como el test de fs.sync).
    let dir = std::env::temp_dir().join(format!("ray_field_guard_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let src = "import std/fs;\n\
         struct S { p: string }\n\
         fn data(s: S) -> bytes { s.p = \"q\"; \"x\".to_bytes() }\n\
         fn main() {\n\
             let s = S { p: \"a\" };\n\
             let _ = fs.write_file_bytes(s.p, data(s));\n\
         }\n";
    std::fs::write(dir.join("main.ray"), src).unwrap();
    let loaded = match crate::loader::load(&dir.join("main.ray")) { Ok(l) => l, Err(e) => panic!("no se pudo cargar std/fs: {}", e.message) };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let rust = super::transpile_full(&prog, &[], false, true).expect("transpile").source;
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(rust.matches("let __rt_p = ({ s.borrow().p.clone() }); let __rt_d = { let __rt_a0 = s.clone(); data(__rt_a0) }; match std::fs::write(&*__rt_p, &*__rt_d)").count(), 1, "el campo en su bloque y los args una vez: {rust}");
}

/// N-D4b: `let f = s.split(sep)` consumido SOLO por `f[const]` → extracción en una pasada, sin
/// materializar el `Vec<Rc<str>>`; el pánico OOB replica el del indexado de Vec.
#[test]
fn fuses_split_consumed_by_constant_indexes() {
    let rust = transpile_src(
        "fn main() {\n\
             let f = \"a b c d\".split(\" \");\n\
             print(f[1]);\n\
             print(f[3]);\n\
         }",
    );
    // El número del temporal (`match_temp`) depende de cuántos `match`/fusiones lo preceden,
    // prelude incluido: se lee del propio Rust generado en vez de fijarlo.
    let sp = temp_prefix(&rust, "__rt_sp");
    assert!(rust.contains(&format!("{sp}_len")), "{}", rust);
    assert!(rust.contains(&format!("__ray_index_err(1i64, {sp}_len as usize, \"")), "OOB con el texto de la VM: {}", rust);
    assert!(!rust.contains("__ray_split(&"), "{}", rust); // el Vec intermedio no se emite
}

/// N-D4b (negativo): un uso NO const-index (iterarlo, pasarlo, `len`, índice variable) o un `var`
/// desactivan la fusión y el split se materializa como siempre.
#[test]
fn does_not_fuse_split_with_escaping_uses() {
    // se itera Y se indexa → materializado (solo iterarlo es la fusión N-D4c de M433, probada aparte)
    let iterated = transpile_src(
        "fn main() {\n\
             let f = \"a b\".split(\" \");\n\
             for w in f { print(w); }\n\
             print(f[0]);\n\
         }",
    );
    assert!(iterated.contains("__ray_split(&"), "{}", iterated);
    assert!(!iterated.contains("_len, __rt_sp"), "{}", iterated);
    // índice variable → materializado
    let dynamic = transpile_src(
        "fn main() {\n\
             let f = \"a b\".split(\" \");\n\
             var i = 0;\n\
             print(f[i]);\n\
         }",
    );
    assert!(dynamic.contains("__ray_split(&"), "{}", dynamic);
}

/// N-D4a: `for w in s.split(sep)` (inline) itera el iterador de split directo, sin el Vec.
#[test]
fn iterates_inline_split_without_materializing() {
    let rust = transpile_src(
        "fn main() {\n\
             var n = 0;\n\
             for w in \"a bb\".split(\" \") { n = n + w.len(); }\n\
             print(n);\n\
         }",
    );
    assert!(rust.contains("__rt_sps.split(&*__rt_spsep)"), "{}", rust);
    assert!(!rust.contains("__ray_split(&"), "{}", rust);
}

/// N6a: la lectura `a[i]` sobre una variable local no-celda toma el préstamo directo
/// (`a.borrow()`), sin el `Rc::clone` intermedio que solo movía refcounts.
/// M222 (ray-sublime, 1.11.0): dos funciones con nombre como valor en las ramas de un `if` — cada
/// ítem de función tiene su propio tipo en Rust, así que el valor se emite con la coerción explícita
/// `Rc::new(f) as Rc<dyn Fn(…) -> …>`; antes rustc fallaba con E0308.
/// M212 + M270 (CI 1181 tras 1.27.1): un tipo con `impl Ord` de usuario cuyos campos admiten
/// `PartialEq` lo DERIVA (igualdad estructural, la de la VM) y el bloque de `Ord` no emite un segundo
/// `impl PartialEq` manual (E0119 en rustc). Un tipo con campo función no lo deriva y sí lo recibe
/// del bloque de `Ord`.
#[test]
fn user_ord_does_not_duplicate_a_derived_partial_eq() {
    let rust = transpile_src(
        "struct Range { lo: int, hi: int }\n\
         impl Ord for Range { fn less(self, other: Range) -> bool { self.lo < other.lo } }\n\
         struct Keyed { key: int, f: fn(int) -> int }\n\
         impl Ord for Keyed { fn less(self, other: Keyed) -> bool { self.key < other.key } }\n\
         fn main() {\n    let r = sort([Range { lo: 2, hi: 3 }, Range { lo: 1, hi: 9 }]);\n    print(r[0].lo);\n}",
    );
    assert!(rust.contains("#[derive(Clone, PartialEq)]\nstruct Range"), "{rust}");
    assert!(!rust.contains("impl PartialEq for Range"), "{rust}");
    assert!(rust.contains("impl Ord for Range"), "{rust}");
    assert!(rust.contains("#[derive(Clone)]\nstruct Keyed"), "{rust}");
    assert!(rust.contains("impl PartialEq for Keyed"), "{rust}");
}

/// M280 (raystream [21]): `sort(a)` sobre un `[T]` GENÉRICO ordena por el diccionario `T#Ord#less`
/// (`__ray_sort_by`) en vez de exigir `Ord` de Rust a `T` (`__ray_sort<T: Ord>`), que f64 no cumple.
/// Sin esto, bastaba `import std/sort;` (sort_desc/dedup) para tumbar el build nativo. La firma
/// emitida NO lleva `+ Ord`: el harness diferencial instancia `<T: Ord>` con float.
#[test]
fn sort_on_a_generic_array_goes_through_the_less_dictionary() {
    let rust = transpile_src(
        "fn smallest<T: Ord>(a: [T]) -> [T] { sort(a) }\nfn main() {\n    print(smallest([3, 1, 2])[0]);\n    print(smallest([2.5, 1.5])[0]);\n}",
    );
    // El diccionario del bound es un genérico monomorfizado (`__D1: Fn`); para `__ray_sort_by` se
    // envuelve en el `Rc<dyn Fn>` que espera.
    assert!(rust.contains("fn smallest<T: Clone + RayShow + 'static + __RaySendConv, __D1: Fn(T, T) -> bool + Clone + 'static>("), "{rust}");
    assert!(rust.contains("__ray_sort_by(&"), "{rust}");
    assert!(rust.contains("&(Rc::new(T_HH_Ord_HH_less.clone()) as Rc<dyn Fn(T, T) -> bool>))"), "{rust}");
    assert!(!rust.contains("+ Ord>"), "{rust}");
}

/// M287 (ray-sublime §102): un subpatrón de enum de USUARIO anidado (`Some(Json.JBool(on))`) no se
/// puede destructurar en un patrón de Rust (el payload es `Rc<E>`): se sustituye por un temporal, se
/// comprueba con `matches!` en la guarda del brazo y se recupera con `let … else` al entrar. Las
/// guardas `if` de raylang van por la misma guarda de Rust, con los bindings ya clonados.
#[test]
fn nested_user_enum_patterns_and_guards_lower_to_rust_guards() {
    let rust = transpile_src(
        "enum J { B(bool), S(string), N }\nfn f(v: Option<J>) -> bool {\n    match (v) {\n        Option.Some(J.B(on)) if on => true,\n        Option.Some(J.S(w)) => w == \"auto\",\n        _ => false,\n    }\n}\nfn main() {\n    print(f(Option.Some(J.B(true))));\n}",
    );
    assert!(rust.contains("Some(__rt_p0) if matches!(&**__rt_p0, J::B(_)) && {"), "{rust}");
    assert!(rust.contains("let J::B(on) = &**__rt_p0 else { unreachable!() };"), "{rust}");
    assert!(rust.contains("Some(__rt_p0) if matches!(&**__rt_p0, J::S(_)) => {"), "{rust}");
    assert!(rust.contains("let J::S(w) = &**__rt_p0 else { unreachable!() };"), "{rust}");
}

#[test]
fn named_function_values_are_cast_to_their_dyn_type() {
    let rust = transpile_src(
        "fn left(n: int) -> int { n - 1 }\nfn right(n: int) -> int { n + 1 }\nfn main() {\n    let f = if (true) { right } else { left };\n    print(f(1));\n}",
    );
    assert!(rust.contains("(Rc::new(right) as Rc<dyn Fn(i64) -> i64>)"), "{rust}");
    assert!(rust.contains("(Rc::new(left) as Rc<dyn Fn(i64) -> i64>)"), "{rust}");
}

#[test]
fn indexed_reads_borrow_without_cloning_the_rc() {
    let rust = transpile_src(
        "fn main() {\n\
             let a = [10, 20];\n\
             var i = 0;\n\
             while (i < 2) { print(a[i]); i = i + 1; }\n\
         }",
    );
    assert!(rust.contains("let __rt_b = a.borrow(); __rt_b[__ray_idx(__rt_i, __rt_b.len(), \""), "{}", rust);
    assert!(!rust.contains("a.clone().borrow()"), "{}", rust);
}

#[test]
fn transpiles_string_concat_and_clone() {
    let rust = transpile_src(
        "fn greet(name: string) -> string { \"hi \" + name }\n\
         fn main() -> int { let g = greet(\"bob\"); print(g); g.len() }",
    );
    // string → Rc<str>; concat vía write! sobre el buffer por hilo reservado (N4, M432); el `g` heap se clona al leer.
    assert!(rust.contains("fn greet(mut name: Rc<str>) -> Rc<str>"), "{}", rust);
    assert!(rust.contains("__rt_s.reserve("), "{}", rust);
    assert!(rust.contains("write!(__rt_s, "), "{}", rust);
    assert!(rust.contains("Rc::<str>::from(&**__rt_s)"), "{}", rust);
    assert!(rust.contains("g.clone()"), "{}", rust);
}

#[test]
fn transpiles_array_split_join() {
    let rust = transpile_src(
        "fn main() -> int { var xs: [string] = []; xs.push(\"a\"); \
         let parts = \"a,b,c\".split(\",\"); parts.join(\"-\").len() }",
    );
    assert!(rust.contains("Rc<std::cell::RefCell<Vec<Rc<str>>>>"), "{}", rust);
    assert!(rust.contains(".borrow_mut().push("), "{}", rust);
    assert!(rust.contains("__ray_split(&"), "{}", rust);
    assert!(rust.contains("__ray_join(&"), "{}", rust);
}

#[test]
fn transpiles_map_add_to_get() {
    let rust = transpile_src(
        "fn main() -> int { var m: Map<string, int> = Map.new(); m.add_to(\"a\", 1); \
         m.add_to(\"a\", 2); m.get(\"a\").unwrap_or(0) }",
    );
    assert!(rust.contains("HashMap"), "{}", rust);
    assert!(rust.contains(".entry("), "{}", rust);
    assert!(rust.contains(".or_insert(0i64) += "), "{}", rust);
    assert!(rust.contains(".get(\"a\")") && rust.contains(".unwrap_or("), "la clave literal se consulta como &str: {}", rust);
}

#[test]
fn transpiles_struct_and_enum_match() {
    let rust = transpile_src(
        "struct P { x: int, y: int }\n\
         enum Shape { Circle(float), Dot }\n\
         fn area(s: Shape) -> float { match (s) { Shape.Circle(r) => r * r, Shape.Dot => 0.0 } }\n\
         fn main() -> int { let p = P { x: 1, y: 2 }; print(area(Shape.Circle(2.0))); p.x }",
    );
    assert!(rust.contains("struct P {"), "{}", rust);
    assert!(rust.contains("enum Shape {"), "{}", rust);
    assert!(rust.contains("Rc::new(std::cell::RefCell::new(P {"), "{}", rust);
    // `Shape` solo lleva escalares: enum de valor (`Copy`, sin `Rc`).
    assert!(rust.contains("__RayVal::new(Shape::Circle(2.0f64))") && rust.contains("#[derive(Clone, Copy, PartialEq)]\nenum Shape {"), "{}", rust);
    assert!(rust.contains("match &*") && rust.contains("Shape::Circle(r)"), "{}", rust);
    assert!(rust.contains("RayShow for Rc<std::cell::RefCell<P>>"), "{}", rust);
}

#[test]
fn transpiles_option_match_and_try() {
    let rust = transpile_src(
        "fn f(s: string) -> Option<int> { let n = parse_int(s)?; Option.Some(n + 1) }\n\
         fn main() -> int { match (f(\"7\")) { Option.Some(v) => v, Option.None => 0 } }",
    );
    // Option → nativo de Rust: firma Option<i64>, Some(...), `?`, y match con Some/None (sin Rc).
    assert!(rust.contains("-> Option<i64>"), "{}", rust);
    assert!(rust.contains(".parse::<i64>().ok())?"), "{}", rust);
    assert!(rust.contains("Some(") && rust.contains("None"), "{}", rust);
    assert!(rust.contains("match &") && !rust.contains("Option::"), "{}", rust);
}

#[test]
fn transpiles_closures_and_map() {
    let rust = transpile_src(
        "fn apply(f: fn(int) -> int, x: int) -> int { f(x) }\n\
         fn main() -> int { \
           let sq: fn(int) -> int = fn(n: int) -> int { n * n }; \
           let xs = [1, 2, 3]; let ys = xs.map(fn(x: int) -> int { x + 1 }); \
           apply(sq, 4) + ys.len() }",
    );
    assert!(rust.contains("Rc<dyn Fn(i64) -> i64>"), "{}", rust); // función-valor
    assert!(rust.contains("Rc::new(move |n: i64| -> i64"), "{}", rust); // anónima → closure move
    assert!(rust.contains(".iter().map(|__rt_x| __rt_f(__rt_x.clone()))"), "{}", rust); // map → iterador
}

#[test]
fn transpiles_generic_functions() {
    let rust = transpile_src(
        "fn id<T>(x: T) -> T { x }\n\
         fn apply<T, U>(f: fn(T) -> U, x: T) -> U { f(x) }\n\
         fn neg(b: bool) -> bool { !b }\n\
         fn main() -> int { let a: int = id(5); print(apply(neg, false)); a }",
    );
    assert!(rust.contains("fn id<T: Clone + RayShow + 'static + __RaySendConv>(mut x: T) -> T"), "{}", rust);
    assert!(rust.contains("fn apply<T:") && rust.contains("U:"), "{}", rust);
    assert!(rust.contains("(Rc::new(neg) as Rc<dyn Fn(bool) -> bool>)"), "{}", rust); // función como valor → Rc::new(fn) as dyn (M222)
}

#[test]
fn transpiles_generic_types() {
    let rust = transpile_src(
        "struct Par<A, B> { a: A, b: B }\n\
         enum Box<T> { Llena(T), Vacia }\n\
         fn extract(c: Box<int>) -> int { match (c) { Box.Llena(v) => v, Box.Vacia => 0 } }\n\
         fn main() -> int { let p = Par { a: 1, b: true }; extract(Box.Llena(9)) }",
    );
    assert!(rust.contains("struct Par<A: Clone"), "{}", rust);
    // `Box` es un tipo de Rust que el código generado usa: el del usuario sale con sufijo.
    assert!(rust.contains("enum Box_<T: Clone"), "{}", rust);
    assert!(rust.contains("Box_::Llena(v)"), "{}", rust); // match de enum genérico
    assert!(rust.contains("Rc::new(Box_::Llena(9i64))"), "{}", rust);
}

#[test]
fn transpiles_static_trait_dispatch() {
    let rust = transpile_src(
        "trait Value { fn value(self) -> int; }\n\
         struct P { x: int }\n\
         impl Value for P { fn value(self) -> int { self.x } }\n\
         fn main() -> int { let p = P { x: 7 }; p.value() }",
    );
    // El método de trait se baja a una función manglada `P#value` → `P_HH_value` (erasure, M9).
    assert!(rust.contains("fn P_HH_value(mut __self: Rc<std::cell::RefCell<P>>) -> i64"), "{}", rust);
    assert!(rust.contains("P_HH_value("), "{}", rust);
    // Trait propio RayShow para el `Show` de raylang (Display no sirve con Rc<RefCell>).
    assert!(rust.contains("trait RayShow"), "{}", rust);
}

#[test]
fn transpiles_tuples() {
    let rust = transpile_src(
        "fn divmod(a: int, b: int) -> (int, int) { (a / b, a % b) }\n\
         fn main() -> int { let d = divmod(17, 5); let (q, r) = divmod(23, 4); d.0 + q + r }",
    );
    assert!(rust.contains("-> (i64, i64,)"), "{}", rust); // tupla nativa de Rust
    assert!(rust.contains("let (q, r) = "), "{}", rust); // desestructuración
    assert!(rust.contains(".0"), "{}", rust); // acceso por índice de tupla
}

#[test]
fn transpiles_dyn_trait_objects() {
    let rust = transpile_src(
        "trait Shape { fn area(self) -> int; }\n\
         struct Cuad { lado: int }\n\
         impl Shape for Cuad { fn area(self) -> int { self.lado * self.lado } }\n\
         fn total(f: dyn Shape) -> int { f.area() }\n\
         fn main() -> int { total(Cuad { lado: 3 }) }",
    );
    // dyn → struct de closures que capturan el concreto (sin Box<dyn Any>, sin data).
    assert!(rust.contains("struct __dyn_Shape"), "{}", rust);
    assert!(rust.contains("area: Rc<dyn Fn() -> i64>"), "{}", rust);
    assert!(rust.contains("let __rt_c = "), "{}", rust); // captura del concreto en la coerción
    assert!(rust.contains(".borrow().area.clone(); __rt_cl("), "{}", rust); // despacho dinámico (clon izado)
}

#[test]
fn transpiles_bytes() {
    // bytes → Rc<[u8]>; literal b"..."; to_bytes/sub_bytes/from_utf8; render en hex (como la VM).
    let rust = transpile_src(
        "fn main() -> int { let b = \"Hi\".to_bytes(); let l = b\"xy\"; \
         print(to_string(b)); print(to_string(l)); print(to_string(b.sub_bytes(0, 1))); b.len() }",
    );
    assert!(rust.contains("Rc<[u8]>"), "tipo bytes: {}", rust);
    assert!(rust.contains(".as_bytes()"), "to_bytes → as_bytes: {}", rust);
    assert!(rust.contains("Rc::<[u8]>::from(vec!["), "literal de bytes: {}", rust);
    assert!(rust.contains("impl RayShow for Rc<[u8]>"), "render hex: {}", rust);
    assert!(rust.contains("{:02x}"), "hex minúsculas: {}", rust);
}

#[test]
fn var_captured_and_mutated_by_closure_goes_in_a_cell() {
    // B1: una `var` capturada+mutada por una closure (patrón contador) vive en `Rc<RefCell<T>>`; se
    // lee con `.borrow()`, se escribe con `.borrow_mut()`, y la closure captura un clon del Rc.
    let rust = transpile_src(
        "fn counter() -> fn() -> int { var n: int = 0; fn() -> int { n = n + 1; n } }\n\
         fn main() { let c = counter(); print(c()); }",
    );
    assert!(rust.contains("let n: Rc<std::cell::RefCell<i64>> = Rc::new(std::cell::RefCell::new("), "n es una celda con su anotación (§101 #15): {}", rust);
    assert!(rust.contains("*n.borrow_mut() ="), "escritura por borrow_mut: {}", rust);
    assert!(rust.contains("n.borrow().clone()"), "lectura por borrow: {}", rust);
    assert!(rust.contains("let n = n.clone();"), "pre-clon al capturar: {}", rust);
}

#[test]
fn var_uncaptured_mutable_stays_plain_local() {
    // Una `var` mutada pero NO capturada por ninguna closure NO va en celda (sin coste): `let mut`.
    let rust = transpile_src("fn main() { var x: int = 0; x = x + 1; print(x); }");
    assert!(rust.contains("let mut x: i64 = 0i64;"), "x es local normal: {}", rust);
    assert!(!rust.contains("let x = Rc::new(std::cell::RefCell"), "x NO va en celda: {}", rust);
}

#[test]
fn a_pattern_binding_named_like_a_cell_var_of_another_arm_is_not_a_cell() {
    // M298 (findings 1.27.11 #1): `var addr` capturada en un brazo y un binding `addr` de patrón
    // capturado por una closure en OTRO brazo comparten nombre; la celda es léxica (manda la
    // declaración más interna): el binding se lee pelado, no con `.borrow()` (antes E0599 sobre Rc<str>).
    let rust = transpile_src(
        "enum Msg { Down(int), Dial(string) }\n\
         fn main() -> int {\n\
             for m in [Msg.Down(1), Msg.Dial(\"b:2\")] {\n\
                 match (m) {\n\
                     Msg.Down(id) => { var addr = \"\"; let g = fn() { addr = \"a:1\"; }; g(); print(addr); },\n\
                     Msg.Dial(addr) => { let f = fn() { print(addr); }; f(); },\n\
                 }\n\
             }\n\
             0\n\
         }",
    );
    assert!(rust.contains("let addr = Rc::new(std::cell::RefCell::new("), "la var del primer brazo es celda: {}", rust);
    assert!(rust.contains("({ addr.borrow().clone() })"), "lectura de la celda (en su bloque, M439): {}", rust);
    // El binding del segundo brazo se lee sin `.borrow()`: exactamente UNA lectura por borrow (la del
    // primer brazo) y ninguna `addr.borrow()` dentro de la closure `f`.
    let f_body = rust.split("let f = ").nth(1).expect("closure f");
    let f_head = &f_body[..f_body.find("f()").unwrap_or(f_body.len())];
    assert!(!f_head.contains("addr.borrow()"), "el binding de patron no es celda: {}", f_head);
}

/// M309 (findings #59): capturar en un `spawn` un valor cuyo tipo guarda funciones es error de
/// TRANSPILACIÓN (antes compilaba y panicaba solo en nativo, en ejecución).
#[test]
fn a_spawn_capture_holding_functions_is_a_transpile_error() {
    let src = "struct Router { routes: Map<string, fn(int) -> int> }\n\
               fn main() { let r = Router { routes: Map.new() }; spawn(fn() { let n = r.routes.len(); print(n); }); }";
    let tokens = crate::lexer::lex(src).expect("lex");
    let mut prog = crate::parser::parse(tokens).expect("parse");
    crate::checker::check(&mut prog).expect("check");
    let err = transpile(&prog).err().expect("debe fallar al transpilar");
    assert!(err.contains("'r' (type Router) holds function values and cannot be captured by a 'spawn' closure"), "{err}");
}

/// M309 (findings #60): un param fn MARCADO (cruza un spawn) usado como VALOR se coerciona al
/// `Rc<dyn Fn>` del tipo raylang — antes E0308 «found type parameter __F1».
#[test]
fn a_marked_fn_param_used_as_a_value_is_coerced_to_dyn() {
    let rust = transpile_src(
        "fn keep(m: Map<string, fn(int) -> int>, f: fn(int) -> int) { m.insert(\"k\", f); }\n\
         fn serve(h: fn(int) -> int) { spawn(fn() { let m: Map<string, fn(int) -> int> = Map.new(); keep(m, h); }); }\n\
         fn main() { serve(fn(x: int) -> int { x + 1 }); }",
    );
    // Dentro de `keep`, `f` (marcado por punto fijo) va al mapa coercionado…
    assert!(rust.contains("(Rc::new(f.clone()) as Rc<dyn Fn(i64) -> i64>)"), "{rust}");
    // …pero el REENVÍO marcado→marcado (`keep(m, h)`) pasa el genérico tal cual: un `Rc<dyn Fn>` ni
    // es `Fn` ni es `Send` (el CI lo cazó con tres E0277 sobre serve → loop → handle → spawn).
    assert!(rust.contains("let __rt_a1 = h.clone(); keep(__rt_a0, __rt_a1)"), "{rust}");
    assert!(!rust.contains("(Rc::new(h.clone())"), "{rust}");
}

#[test]
fn ffi_emits_extern_c_and_wrapper_with_marshalling() {
    // FFI (M41): `extern "m" { fn sqrt(x: float) -> float; }` → una decl `extern "C"` del símbolo C
    // (`__ffi_sqrt` con `#[link_name]`, bajo `#[link(name = "m")]`) + un wrapper que llama en `unsafe`.
    let rust = transpile_src(
        "extern \"m\" { fn sqrt(x: float) -> float; }\n\
         fn main() { print(sqrt(2.0)); }",
    );
    assert!(rust.contains("#[cfg_attr(not(windows), link(name = \"m\"))]"), "link a libm (fuera de Windows: M182): {}", rust);
    assert!(rust.contains("#[link_name = \"sqrt\"]"), "link_name del símbolo: {}", rust);
    assert!(rust.contains("fn __ffi_sqrt(__a0: f64) -> f64"), "decl extern C: {}", rust);
    assert!(rust.contains("unsafe { __ffi_sqrt("), "wrapper llama en unsafe: {}", rust);
}

/// Como `transpile_src`, pero en modo `--fibers` (scheduler M:N de ray-runtime).
fn transpile_src_fibers(src: &str) -> String {
    let tokens = crate::lexer::lex(src).expect("lex");
    let mut prog = crate::parser::parse(tokens).expect("parse");
    crate::checker::check(&mut prog).expect("check");
    super::transpile_full(&prog, &[], false, true).expect("transpile").source
}

#[test]
fn ffi_blocking_extern_offloads_to_the_blocking_pool_under_fibers() {
    // `extern "c" blocking { … }` con fibras: el wrapper NO llama en el sitio — descarga a
    // `run_blocking` (pool bloqueante) y la fibra aparca. El closure cruza al pool como Send: el
    // puntero del CString del argumento `string` viaja como usize (el dueño vive en el marco), y el
    // retorno `Option<string>` se copia a Vec DENTRO del closure (la validación UTF-8 queda fuera).
    let rust = transpile_src_fibers(
        "extern \"c\" blocking { fn getenv(name: string) -> Option<string>; }\n\
         fn main() { print(0); }",
    );
    assert!(rust.contains("ray_runtime::fibers::run_blocking(move ||"), "descarga al pool: {}", rust);
    assert!(rust.contains(".as_ptr() as usize"), "captura Send del puntero: {}", rust);
    assert!(rust.contains(".to_bytes().to_vec()"), "la copia hasta el NUL va dentro del closure: {}", rust);
}

#[test]
fn ffi_blocking_extern_calls_directly_without_fibers() {
    // Sin `--fibers` no hay worker M:N que proteger: `blocking` degrada a la llamada directa.
    let rust = transpile_src(
        "extern \"c\" blocking { fn getenv(name: string) -> Option<string>; }\n\
         fn main() { print(0); }",
    );
    assert!(!rust.contains("run_blocking"), "sin fibras, llamada directa: {}", rust);
    assert!(rust.contains("unsafe { __ffi_getenv("), "wrapper directo: {}", rust);
}

#[test]
fn ffi_with_fibers_raises_the_default_fiber_stack() {
    // FFI × fibras: el C asume pilas grandes → con externs, el main emitido fija 1 MiB de default
    // (RAY_FIBER_STACK_KIB del usuario sigue ganando). Sin externs, o sin fibras, no se emite.
    let with_externs = transpile_src_fibers(
        "extern \"m\" { fn sqrt(x: float) -> float; }\n\
         fn main() { print(sqrt(2.0)); }",
    );
    assert!(with_externs.contains("set_default_fiber_stack_kib(1024)"), "externs+fibras fijan 1 MiB: {}", with_externs);
    let without_externs = transpile_src_fibers("fn main() { print(0); }");
    assert!(!without_externs.contains("set_default_fiber_stack_kib"), "sin externs no se toca: {}", without_externs);
    let without_fibers = transpile_src(
        "extern \"m\" { fn sqrt(x: float) -> float; }\n\
         fn main() { print(sqrt(2.0)); }",
    );
    assert!(!without_fibers.contains("set_default_fiber_stack_kib"), "sin fibras no hay pila de fibra: {}", without_fibers);
}

#[test]
fn ffi_errno_emits_the_thread_errno_helper() {
    // std/ffi.errno → __ray_ffi_errno() (lectura del errno del hilo), y el helper solo se anexa si
    // el programa lo usa. `import std/ffi` necesita el loader (como el test de sockets).
    let dir = std::env::temp_dir().join(format!("ray_ffi_errno_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let src = "import std/ffi;\nfn main() -> int { print(ffi.errno()); 0 }\n";
    std::fs::write(dir.join("main.ray"), src).unwrap();
    let loaded = match crate::loader::load(&dir.join("main.ray")) {
        Ok(l) => l,
        Err(_) => panic!("no se pudo cargar el programa de std/ffi"),
    };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let with = transpile(&prog).expect("transpile").source;
    assert!(with.contains("__ray_ffi_errno()"), "call site interceptado: {}", with);
    assert!(with.contains("fn __ray_ffi_errno() -> i64"), "helper emitido: {}", with);
    let without = transpile_src("fn main() { print(0); }");
    assert!(!without.contains("__ray_ffi_errno"), "sin uso no se emite: {}", without);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extern_platform_names_become_cfg_attr_links_and_library_available_emits_its_helper() {
    // M417 (rayffi #215): un `cfg_attr(target_os = …, link(name = …))` por plataforma nombrada y el
    // nombre general bajo `not(any(…))`; `ffi.library_available` → helper `__ray_ffi_lib_available`.
    let dir = std::env::temp_dir().join(format!("ray_ffi_platform_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let src = "import std/ffi;\nextern \"z\" windows \"zlib1\" { fn zlibVersion() -> Option<string>; }\n\
               extern \"m\" { fn sqrt(x: float) -> float; }\n\
               fn main() -> int { print(ffi.library_available(\"z\")); print(sqrt(4.0)); 0 }\n";
    std::fs::write(dir.join("main.ray"), src).unwrap();
    let loaded = match crate::loader::load(&dir.join("main.ray")) {
        Ok(l) => l,
        Err(_) => panic!("no se pudo cargar el programa de std/ffi"),
    };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let rust = transpile(&prog).expect("transpile").source;
    assert!(rust.contains("#[cfg_attr(target_os = \"windows\", link(name = \"zlib1\"))]"), "{rust}");
    assert!(rust.contains("#[cfg_attr(not(any(target_os = \"windows\")), link(name = \"z\"))]"), "{rust}");
    assert!(rust.contains("#[cfg_attr(not(windows), link(name = \"m\"))]"), "{rust}");
    assert!(rust.contains("__ray_ffi_lib_available(&"), "{rust}");
    assert!(rust.contains("fn __ray_ffi_lib_available(lib: &str) -> bool"), "{rust}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ffi_int_return_is_a_32_bit_c_int() {
    // El retorno `int` de una extern es C `int` (32 bits, sign-extendido), NO `long`: declararlo i64
    // rompería el ABI (el EOF -1 de `fgetc` se vería positivo). Debe ir por `c_int` + `as i64`.
    let rust = transpile_src(
        "extern \"c\" { fn fgetc(s: ptr) -> int; }\n\
         fn main() { print(0); }",
    );
    assert!(rust.contains("-> std::os::raw::c_int;"), "retorno c_int: {}", rust);
    assert!(rust.contains("__rt_r as i64"), "sign-extiende a i64: {}", rust);
    // libc no lleva #[link] (ya enlazada).
    assert!(!rust.contains("#[link(name = \"c\")]"), "libc implícita: {}", rust);
}

#[test]
fn for_over_user_iterator_lowers_to_a_loop_with_next() {
    // B2: `for x in it` sobre un `impl Iterator<T>` de usuario baja a un `loop` que llama `next(it)`
    // hasta `None`, ligando cada `Some(x)`. El iterador se liga a `__rt_it` una vez (estado persistente).
    let rust = transpile_src(
        "struct R { a: int, b: int }\n\
         impl Iterator<int> for R { fn next(self) -> Option<int> { if (self.a >= self.b) { Option.None } else { let v: int = self.a; self.a = self.a + 1; Option.Some(v) } } }\n\
         fn r(a: int, b: int) -> R { R { a: a, b: b } }\n\
         fn main() { for n in r(1, 4) { print(n); } }",
    );
    assert!(rust.contains("let __rt_it = "), "liga el iterador a __rt_it: {}", rust);
    assert!(rust.contains("(__rt_it.clone()) { Some("), "loop match next(__rt_it): {}", rust);
    assert!(rust.contains("None => break"), "corta en None: {}", rust);
}

#[test]
fn for_over_enumerate_destructures_the_tuple() {
    // `for (i, x) in it.enumerate()`: `next` da `Option<(int, T)>`; el `T` se resuelve unificando el
    // tipo del iterador con el `self` de `next` a TRAVÉS de la cadena de adaptadores (unify/subst_type
    // recurren en structs genéricos y tuplas). Baja a `match … { Some((i, x)) => …, None => break }`.
    let rust = transpile_src(
        "fn main() { for (i, x) in [10, 20].iter().enumerate() { print(i); print(x); } }",
    );
    assert!(rust.contains("{ Some((") && rust.contains(")) => "), "destructura la tupla: {}", rust);
}

#[test]
fn function_field_call_unwraps_it() {
    // Llamar un campo de tipo función (`self.step()`, como en `Iter#next`) → el clon del campo se
    // IZA a `__rt_cl` (cierra el guard del borrow antes de llamar; clase RefCell-en-args).
    let rust = transpile_src(
        "struct Box { f: fn() -> int }\n\
         fn call(c: Box) -> int { c.f() }\n\
         fn main() { print(call(Box { f: fn() -> int { 7 } })); }",
    );
    assert!(rust.contains(".borrow().f.clone(); __rt_cl("), "llama el campo-closure: {}", rust);
}

#[test]
fn an_untranspilable_function_becomes_a_panicking_stub() {
    // Una función no-main cuyo cuerpo cae fuera del subconjunto (aquí un closure guardado en una
    // variable REASIGNABLE que cruza a `spawn` — el de un `let` se reconstruye en la fibra, #584; el patrón de struct que usaba este test se soporta desde
    // rayhotel #489, la guarda desde M287 y el canal de struct desde H21-N5a) se emite como STUB que panica, con su firma → el programa COMPILA; si el flujo real
    // no la llama, corre igual que la VM. Antes se OMITÍA y una llamada colgante hacía fallar rustc.
    let rust = transpile_src(
        "fn start() -> int { var f = fn() -> int { 3 }; let t = spawn(fn() -> int { f() }); join(t) }\n\
         fn main() -> int { print(42); 0 }",
    );
    assert!(
        rust.contains("fn start() -> i64 { __ray_rt_err("),
        "start es un stub que aborta (runtime error + exit 70, H6): {}",
        rust
    );
    // main y worker SÍ se transpilan normalmente.
    assert!(rust.contains("fn ray_main()"), "main normal: {}", rust);
}

#[test]
fn a_match_arm_with_a_placeholder_does_not_fix_the_type_of_the_match() {
    // M373 (ray-sublime #147): el primer brazo construye `Result.Ok(x)` sin contexto (`E` = hueco) y
    // el segundo llama a una función con el `Result` completo: el tipo del match es el completo, como
    // infiere el checker (y como ya hacía el `if`, M344). Antes el `Err(e) => "err ${e}"` moría con
    // "unknown return type of '__concat'" y `main` caía fuera del subconjunto.
    let rust = transpile_src(
        "fn probe() -> Result<Option<int>, string> { Result.Err(\"no\") }\n\
         fn main() -> int {\n\
             var early: [int] = [];\n\
             let next = match (early.pop()) { Option.Some(v) => Result.Ok(Option.Some(v)), Option.None => probe() };\n\
             match (next) { Result.Ok(Option.Some(v)) => v, Result.Ok(Option.None) => 0, Result.Err(e) => { print(\"err ${e}\"); 1 } }\n\
         }",
    );
    assert!(rust.contains("fn ray_main()"), "main transpila entero: {}", rust);
}

#[test]
fn a_main_outside_the_subset_reports_the_position_of_the_statement() {
    // M373 (ray-sublime #147): el error del subconjunto lleva la posición de la sentencia (o cola)
    // más interna que lo produjo — sin ella había que bisecar `main` a mano.
    let tokens = crate::lexer::lex(
        "struct Pt { x: int }\nenum E { P(Pt) }\nfn main() -> int {\n    let e = E.P(Pt { x: 3 });\n    let n = match (e) { E.P(Pt { x }) => x };\n    n\n}",
    )
    .expect("lex");
    let mut prog = crate::parser::parse(tokens).expect("parse");
    crate::checker::check(&mut prog).expect("check");
    let err = match transpile(&prog) {
        Err(e) => e,
        Ok(_) => panic!("main debía quedar fuera del subconjunto"),
    };
    assert!(err.ends_with("could not infer the type of the match at 5:5"), "{err}");
}

#[test]
fn concat_of_bytes_and_arrays() {
    // `a + b` para bytes → concat de slices en un Rc<[u8]> nuevo; para arreglos → arreglo nuevo con
    // los elementos de ambos. Antes caían al `+` genérico, que Rust rechaza (Rc<[u8]>/Vec no tienen Add).
    let by = transpile_src(
        "fn main() { let a = \"x\".to_bytes(); let b = \"y\".to_bytes(); print(to_string(a + b)); }",
    );
    assert!(by.contains("Rc::<[u8]>::from([&*"), "concat de bytes: {}", by);
    let ar = transpile_src(
        "fn main() { let a = [1, 2]; let b = [3]; let c = a + b; print(c.len()); }",
    );
    assert!(ar.contains(".borrow().clone(); __rt_v.extend("), "concat de arreglos: {}", ar);
}

#[test]
fn string_len_counts_characters() {
    // `len(string)` = nº de CARACTERES (como la VM), no bytes. M223: vía `__ray_char_len`, cuya caché
    // por cadena paga el escaneo ASCII / `chars().count()` UNA vez por cadena (antes, en cada llamada).
    let rust = transpile_src("fn main() { let s = \"ab\"; print(s.len()); }");
    assert!(rust.contains("__ray_char_len(&(s))"), "len de string por la caché: {}", rust);
    assert!(rust.contains("let chars = if ascii { s.len() } else { s.chars().count() };"), "helper por caracteres: {}", rust);
}

/// M231: el inspector del webview solo existe en el binario si el build lo pidió (`--devtools`):
/// con el flag, `main` llama a `ray_runtime::ui::set_devtools(true)`; sin él, no hay llamada y
/// ningún entorno puede encenderlo. Secuencial dentro de UN test: el flag es global del proceso.
#[test]
fn native_devtools_are_baked_only_when_the_build_asks() {
    // `import std/ui` necesita el loader (como el test de std/ffi).
    let dir = std::env::temp_dir().join(format!("ray_devtools_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("main.ray"), "import std/ui;\nfn main() { let _ = ui.open(\"A\", \"http://127.0.0.1:1/\", 320, 200); }\n").unwrap();
    let parse = || {
        // `LoadError` no implementa Debug en todas las plataformas: match, como el test de std/ffi.
        let mut prog = match crate::loader::load(&dir.join("main.ray")) {
            Ok(l) => l.program,
            Err(_) => panic!("no se pudo cargar el programa de std/ui"),
        };
        crate::checker::check(&mut prog).expect("check");
        prog
    };
    crate::transpile::set_native_devtools(true);
    let with = crate::transpile::transpile_entry(&parse(), &[], false, true, &[], false).expect("transpile").source;
    crate::transpile::set_native_devtools(false);
    let without = crate::transpile::transpile_entry(&parse(), &[], false, true, &[], false).expect("transpile").source;
    assert!(with.contains("ray_runtime::ui::set_devtools(true)"), "con --devtools: {with}");
    assert!(!without.contains("set_devtools"), "sin el flag no existe la llamada");
    let _ = std::fs::remove_dir_all(&dir);
}

/// M223 (ray-sublime #12): `s[i]` va por `__ray_char_at` (caché de una entrada por hilo: ASCII →
/// byte directo; UTF-8 → desde la última posición hacia delante o atrás). Fuera de rango conserva el
/// pánico del `unwrap`. Antes era `chars().nth(i)`: cuadrático en un bucle sobre el texto.
#[test]
fn string_index_goes_through_the_char_cache() {
    let rust = transpile_src("fn main() { let s = \"añb\"; print(s[1]); }");
    assert!(rust.contains("__ray_char_at(__rt_s, __rt_i).unwrap_or_else(|| __ray_index_err(__rt_i, __rt_s.chars().count(), \""), "s[i] por la caché, OOB con el texto de la VM: {}", rust);
    assert!(!rust.contains(".chars().nth("), "sin chars().nth: {}", rust);
    assert!(rust.contains("fn __ray_char_at(s: &Rc<str>, i: i64) -> Option<char>"), "helper: {}", rust);
    assert!(rust.contains("Rc::ptr_eq(&e.s, s)"), "identidad por Rc: {}", rust);
}

/// Los extremos de un `for` de rango se evalúan a TEMPORALES antes del bucle (M388): así un extremo
/// que emite un bloque (`len` de string, concatenación, `push`) no se confunde con el cuerpo del
/// `for` de Rust, y el `borrow()` de un `.len()` de arreglo no vive durante el cuerpo.
#[test]
fn hoists_the_bounds_of_a_range_loop() {
    let rust = transpile_src("fn main() { let s = \"abc\"; for i in 0..s.len() { print(s[i]); } }");
    assert!(rust.contains("let __rt_lo: i64 = 0i64; let __rt_hi: i64 = __ray_char_len(&(s)); for i in __rt_lo..__rt_hi"), "extremos en temporales: {}", rust);
}

/// El modo de iteración de un `for … in` lo decide el tipo del CONTENEDOR, no el del elemento:
/// `for c in s` (string) itera `.chars()`, pero un `[char]` va por la vía de arreglo (antes se
/// emitía `.chars()` sobre el `Rc<RefCell<Vec<char>>>` → no compilaba). PERFORMANCE §38: el caso
/// `for c in s.chars()`, con la llamada en el propio `for`, itera los caracteres del string sin
/// materializar el arreglo.
#[test]
fn for_over_a_char_array_iterates_the_array_not_chars() {
    let over_string = transpile_src("fn main() { let s = \"ab\"; for c in s { print(c); } }");
    assert!(over_string.contains(".chars() "), "for sobre string itera chars: {}", over_string);

    let over_array = transpile_src("fn main() { let s = \"ab\"; let cs = s.chars(); for c in cs { print(c); } }");
    assert!(
        over_array.contains("let __rt_n = __rt_it.borrow().len();"),
        "for sobre [char] itera el arreglo por indice: {}",
        over_array
    );
    assert!(
        !over_array.contains(")).chars()"),
        "no se llama .chars() sobre el Vec<char> resultante: {}",
        over_array
    );

    let fused = transpile_src("fn main() { let s = \"ab\"; for c in s.chars() { print(c); } }");
    assert!(fused.contains("{ let __rt_cs = s.clone(); for c in __rt_cs.chars() "), "for sobre s.chars() itera el string: {}", fused);
    assert!(!fused.contains("let __rt_n = __rt_it.borrow().len();"), "sin materializar el [char]: {}", fused);
}

/// Los huecos que el checklist H11 no cazaba: `reverse`/`pop`/`position` figuraban como soportados
/// sin tener brazo. `pop`/`position` producen ya el Option de Rust (el envoltorio del prelude, que
/// traduce el `[]`/`[x]` del primitivo, no se emite) — el mismo patrón que `index_of`.
#[test]
fn transpiles_the_array_builtins_reverse_pop_and_position() {
    let rev = transpile_src("fn main() { let a = [1, 2]; print(a.reverse().len()); }");
    assert!(rev.contains(".borrow().iter().rev().cloned().collect::<Vec<_>>()"), "reverse: {rev}");

    let pop = transpile_src("fn main() { var a = [1, 2]; match (a.pop()) { Option.Some(v) => print(v), Option.None => print(0) } }");
    assert!(pop.contains(".borrow_mut().pop())"), "pop en el sitio → Option: {pop}");

    let pos = transpile_src("fn main() { let a = [1, 2]; match (a.position(2)) { Option.Some(i) => print(i), Option.None => print(-1) } }");
    assert!(pos.contains(".borrow().iter().position(|__e| *__e == __rt_x)"), "position: {pos}");
    assert!(pos.contains(".map(|__i| __i as i64)"), "position devuelve Option<int>: {pos}");
}

// NOTA: `math.atan2`/`float_bits`/`float_from_bits` y `fs.append_file` —los otros huecos del mismo
// lote— NO se prueban aquí: se interceptan por su nombre CALIFICADO (`std::math::…`/`std::fs::…`),
// que solo produce el loader, y `transpile_src` va por lex/parse/check sin loader. Su guardia es
// `cli_cli::build_native_covers_the_array_math_and_fs_surface`, que además compara nativo ≡ VM.

#[test]
fn a_user_function_wins_over_a_prelude_builtin() {
    // Si el usuario define su propio `get_or` (aquí 2 args), NO se descarta como el builtin del prelude
    // (que está en LINE_BASE): se emite y su llamada baja a `get_or(...)` ordinario (override).
    let rust = transpile_src(
        "fn get_or(m: Map<string, int>, k: string) -> int { match (get(m, k)) { Option.Some(v) => v, Option.None => 0 } }\n\
         fn main() { var m: Map<string, int> = Map.new(); m.insert(\"a\", 1); print(get_or(m, \"a\")); }",
    );
    assert!(rust.contains("fn get_or("), "la fn get_or del usuario se emite: {}", rust);
}

#[test]
fn function_field_shows_as_a_placeholder() {
    // Un campo/payload de tipo función se renderiza `<fn>` (como el Display del runtime), no vía
    // `.ray_show()` (que no existe para `Rc<dyn Fn…>`).
    let rust = transpile_src(
        "struct Bx { f: fn(int) -> int, n: int }\n\
         fn main() { print(Bx { f: fn(x: int) -> int { x }, n: 1 }); }",
    );
    assert!(rust.contains("\"<fn>\""), "campo función como <fn>: {}", rust);
}

#[test]
fn emits_rayshow_for_map() {
    // Un enum con una variante que lleva un Map (patrón `Json.JObject(Map<string, Json>)`): el
    // RayShow generado para el enum recurre al del Map. Debe existir el impl de Map (`Map{k: v}`,
    // pares ordenados) o rustc no compila el (posiblemente muerto) RayShow del enum.
    let rust = transpile_src(
        "enum J { JInt(int), JObj(Map<string, J>) }\n\
         fn main() { print(J.JInt(1)); }",
    );
    assert!(
        rust.contains("RayShow for Rc<std::cell::RefCell<__RayMap<K, V>>>"),
        "impl RayShow para Map: {}",
        rust
    );
    assert!(rust.contains("Map{{{}}}"), "formato Map{{…}}: {}", rust);
}

#[test]
fn transpiles_multi_module_mangles_types() {
    // Un proyecto multi-módulo: el loader namespaca los tipos a `modulo::Tipo`. El transpilador debe
    // manglarlos a un identificador Rust válido (`figuras_CC_Rect`), no dejar el `::`; en las cadenas
    // de Display de RayShow debe usar el nombre LOCAL (`Rect`), como la VM.
    let loaded = match crate::loader::load(std::path::Path::new("examples/modulos/main.ray")) {
        Ok(l) => l,
        Err(_) => panic!("no se pudo cargar modulos/main.ray"),
    };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let rust = transpile(&prog).expect("transpile").source;
    assert!(rust.contains("figuras_CC_Rect"), "tipo namespacado manglado: {}", rust);
    // No debe quedar `::` en un IDENTIFICADOR de tipo Rust (struct/enum def, referencia): esos van
    // manglados. (El `::` sí aparece en las cadenas de Display de RayShow, entre comillas.)
    assert!(!rust.contains("struct figuras::"), "def de struct manglada: {}", rust);
    assert!(!rust.contains("RefCell<figuras::"), "referencia de tipo manglada: {}", rust);
    // El render default de `print` (RayShow) usa el nombre COMPLETO namespacado, como la VM.
    assert!(rust.contains("\"figuras::Rect {{"), "Display con nombre completo: {}", rust);
}

#[test]
fn transpiles_std_math() {
    // `import std/math` necesita el loader; cargamos el ejemplo real y comprobamos el mapeo a los
    // métodos de `f64` de Rust (misma impl que la VM → mismo resultado; verificado byte a byte aparte).
    let loaded = match crate::loader::load(std::path::Path::new("examples/basics/matematicas.ray")) {
        Ok(l) => l,
        Err(_) => panic!("no se pudo cargar matematicas.ray"),
    };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let rust = transpile(&prog).expect("transpile").source;
    assert!(rust.contains(").sqrt()"), "{}", rust);
    assert!(rust.contains(").powf("), "{}", rust);
    assert!(rust.contains(").floor()"), "{}", rust);
    assert!(rust.contains(").abs()"), "{}", rust); // ad-hoc int|float
    assert!(rust.contains(").min("), "{}", rust);
    assert!(rust.contains("std::f64::consts::PI"), "{}", rust);
    assert!(rust.contains("std::f64::consts::E"), "{}", rust);
    // No debe emitir los wrappers del módulo (`fn ...sqrt`) ni el primitivo `__sqrt`.
    assert!(!rust.contains("__sqrt"), "{}", rust);
}

#[test]
fn transpiles_contains_and_parse_float() {
    // contains ad-hoc (string subcadena / arreglo pertenencia) + parse_float → Option<float>.
    let rust = transpile_src(
        "fn main() -> int { let ok = \"abc\".contains(\"b\"); let xs: [int] = [1, 2]; \
         let m = xs.contains(2); match (parse_float(\"1.5\")) { Option.Some(f) => { if (ok && m) { 1 } else { 0 } }, Option.None => 0 } }",
    );
    assert!(rust.contains(".contains(\"b\")"), "string contains, la aguja literal como &str: {}", rust);
    assert!(rust.contains(".iter().any(|__e| *__e == __rt_x)"), "array contains: {}", rust);
    assert!(rust.contains(".parse::<f64>().ok()"), "parse_float: {}", rust);
}

#[test]
fn get_or_no_builtin_no_crashea() {
    // Un `get_or` con aridad distinta a 3 (no es el del prelude) NO debe hacer ICE (antes: pánico por
    // eff[2]); debe dar un error de transpilación limpio (cae al fallback).
    let tokens = crate::lexer::lex(
        "fn get_or(m: Map<string, int>, k: string) -> int { m.get_or(k, 0) }\n\
         fn main() { var m: Map<string, int> = Map.new(); m.insert(\"a\", 1); print(get_or(m, \"a\")); }",
    )
    .unwrap();
    let mut prog = crate::parser::parse(tokens).unwrap();
    // Puede ser válido o no en el checker; lo importante es que transpile() no PANIQUE.
    if crate::checker::check(&mut prog).is_ok() {
        let _ = super::transpile(&prog); // no debe hacer panic
    }
}

#[test]
fn transpiles_index_of() {
    // index_of(s, sub) -> Option<int>: índice por CARÁCTER de la subcadena (helper __ray_index_of).
    let rust = transpile_src(
        "fn main() -> int { match (index_of(\"hello\", \"ll\")) { Option.Some(i) => i, Option.None => 0 - 1 } }",
    );
    assert!(rust.contains("__ray_index_of(&*"), "index_of → helper: {}", rust);
    assert!(rust.contains("fn __ray_index_of(s: &str, sub: &str) -> Option<i64>"), "helper por carácter: {}", rust);
}

/// M431: `last_index_of` va al helper `__ray_last_index_of` (rfind en ASCII) y una aguja LITERAL se
/// pasa como `&str` sin `Rc::<str>::from` — también en `index_of`, `index_of_or` y `starts_with`.
#[test]
fn transpiles_last_index_of_and_literal_needles_without_rc() {
    let rust = transpile_src(
        "fn main() -> int { let s = \"a:b:c\"; let n = last_index_of(s, \":\").unwrap_or(0); \
         let m = index_of(s, \":\").unwrap_or(0); let k = index_of(s.substring(1, 5), \":\").unwrap_or(0); \
         let p = match (last_index_of(s, \"b\")) { Option.Some(i) => i, Option.None => 0 }; \
         if (s.starts_with(\"a\")) { n + m + k + p } else { 0 } }",
    );
    // Forma fusionada por el checker (`__last_index_of_or`) y forma suelta (`last_index_of`), ambas al helper.
    assert!(rust.contains("__ray_last_index_of(&s, \":\").unwrap_or(0i64)"), "fusión last_index_of_or: {rust}");
    assert!(rust.contains("__ray_last_index_of(&*s, \"b\")"), "last_index_of suelto → helper con aguja literal &str: {rust}");
    assert!(rust.contains("fn __ray_last_index_of(s: &str, sub: &str) -> Option<i64>"), "helper por carácter: {rust}");
    assert!(rust.contains("__ray_index_of(&s, \":\")"), "index_of con aguja literal &str: {rust}");
    assert!(rust.contains("__ray_index_of(&__rt_fs[__rt_lo..__rt_hi], \":\")"), "index_of fusionado con substring, aguja literal: {rust}");
    assert!(rust.contains(".starts_with(\"a\")"), "starts_with con aguja literal &str: {rust}");
    let main_i = rust.find("fn ray_main(").unwrap();
    assert!(!rust[main_i..].contains("Rc::<str>::from(\":\")"), "ninguna aguja literal asigna un Rc: {rust}");
    // El método de trait `bytes.last_index_of` NO va al helper de &str (regresión cazada por el CI de #600).
    let rust = transpile_src("fn main() -> int { let b = b\"ab\\r\\nab\\r\\n\"; b.last_index_of(b\"\\r\\n\").unwrap_or(0 - 1) }");
    let main_i = rust.find("fn ray_main(").unwrap();
    assert!(rust[main_i..].contains(".rposition(|__w| __w == __rt_n)"), "last_index_of sobre bytes busca la última ventana: {rust}");
    assert!(!rust[main_i..].contains("__ray_last_index_of("), "bytes no pasa por el helper de &str: {rust}");
}

/// M432: `substring(s, a, b).len()` no corta ni asigna (solo el clamp), y la interpolación formatea en
/// el buffer por hilo `__RAY_FMT` y asigna solo el `Rc<str>` final.
#[test]
fn fuses_substring_len_and_interpolates_through_the_thread_buffer() {
    let rust = transpile_src(
        "fn main() -> int { let s = \"hello world\"; let n = s.substring(2, 7).len(); \
         let t = `n=${n} s=${s}`; n + t.len() }",
    );
    assert!(rust.contains("__ray_substring_len(&s.clone(), 2i64, 7i64)"), "substring().len() fusionado: {rust}");
    assert!(!rust.contains("__ray_char_len(&(__ray_substring("), "sin substring materializado para medirlo: {rust}");
    assert!(rust.contains("__RAY_FMT.with(|__rt_b| { let mut __rt_s = __rt_b.borrow_mut(); __rt_s.clear(); __rt_s.reserve("), "template por el buffer: {rust}");
    assert!(rust.contains("let __rt_r = Rc::<str>::from(&**__rt_s); if __rt_s.capacity() > (1 << 20) { __rt_s.clear(); __rt_s.shrink_to(1 << 16); } __rt_r })"), "un solo Rc al final, buffer con tope (vaciado antes de encoger): {rust}");
    let main_i = rust.find("fn ray_main(").unwrap();
    assert!(!rust[main_i..].contains("String::with_capacity("), "ningún String nuevo por template: {rust}");
}

/// N-D4c (M433): `let f = s.split(sep)` consumido SOLO por `for x in f` no materializa el Vec (el `let`
/// deja temporales y el `for` itera el split directo); un segundo uso (`f.len()`) lo desactiva.
#[test]
fn fuses_let_split_consumed_only_by_a_for() {
    let rust = transpile_src(
        "fn main() -> int { let s = \"a,b,c\"; let parts = s.split(\",\"); var n = 0; \
         for p in parts { n = n + p.len(); } n }",
    );
    let k = temp_prefix(&rust, "__rt_spsrc").trim_start_matches("__rt_spsrc").to_string();
    assert!(rust.contains(&format!("let __rt_spsrc{k} = s.clone(); let __rt_spsep{k} = ")), "el let deja temporales: {rust}");
    assert!(rust.contains(&format!("for __rt_spw in __rt_spsrc{k}.split(&*__rt_spsep{k}) {{ let p = Rc::<str>::from(__rt_spw);")), "el for itera el split directo: {rust}");
    let main_i = rust.find("fn ray_main(").unwrap();
    assert!(!rust[main_i..].contains("__ray_split("), "sin Vec materializado: {rust}");
    let rust2 = transpile_src(
        "fn main() -> int { let s = \"a,b,c\"; let parts = s.split(\",\"); var n = parts.len(); \
         for p in parts { n = n + p.len(); } n }",
    );
    let main2 = rust2.find("fn ray_main(").unwrap();
    assert!(rust2[main2..].contains("__ray_split("), "con otro uso, el Vec se materializa: {rust2}");
}

#[test]
fn transpiles_char_code() {
    // char_code(c) -> int (code point); char_from_code(n) -> Option<char>.
    let rust = transpile_src(
        "fn main() -> int { let n = char_code('A'); \
         match (char_from_code(n + 1)) { Option.Some(c) => char_code(c), Option.None => 0 } }",
    );
    assert!(rust.contains("as u32 as i64)"), "char_code → code point: {}", rust);
    assert!(rust.contains("char::from_u32("), "char_from_code → Option<char>: {}", rust);
}

#[test]
fn push_reading_the_same_array_does_not_double_borrow() {
    // `w.push(w[i] + w[j])` (típico en cripto): el valor debe evaluarse a un TEMP antes del borrow_mut,
    // si no el RefCell entra en doble borrow y PANICA en runtime. Regresión de sha256/hmac.
    let rust = transpile_src(
        "fn main() -> int { var w: [int] = [1, 2, 3]; w.push(w[0] + w[2]); w[3] }",
    );
    // el valor se saca a __rt_v antes del borrow_mut().push.
    assert!(rust.contains("{ let __rt_v = "), "push evalúa el valor a un temp: {}", rust);
    assert!(rust.contains(".borrow_mut().push(__rt_v);"), "push del temp: {}", rust);
}

#[test]
fn transpiles_udp() {
    // Primitivos __udp_* (los llaman los wrappers de udp.ray): bind/send → [string]; recv → [bytes].
    let rust = transpile_src(
        "fn main() -> int { let b = __udp_bind(\"127.0.0.1\", 0); \
         let h = match (parse_int(b[1])) { Option.Some(x) => x, Option.None => 0 }; \
         let s = __udp_send_to(h, \"127.0.0.1\", 9999, \"x\".to_bytes()); \
         let r = __udp_recv_from(h); print(to_string(r.len())); 0 }",
    );
    assert!(rust.contains("Udp(std::net::UdpSocket)"), "handle Udp: {}", rust);
    assert!(rust.contains("__ray_udp_bind(&*") && rust.contains("__ray_udp_send_to("), "bind/send: {}", rust);
    assert!(rust.contains("__ray_udp_recv_from("), "recv: {}", rust);
    assert!(rust.contains(".recv_from(&mut buf)"), "recv bloqueante: {}", rust);
}

#[test]
fn transpiles_tcp_sockets() {
    // std::net::{tcp_connect,tcp_listen,tcp_accept,socket_read,socket_write,local_port} → std::net.
    let dir = std::env::temp_dir().join(format!("ray_net_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let src = "import std/net;\n\
         fn main() -> int {\n\
           let l = match (net.tcp_listen(\"127.0.0.1\", 0)) { Result.Ok(h) => h, Result.Err(e) => 0 - 1 };\n\
           let p = net.local_port(l);\n\
           let c = match (net.tcp_accept(l)) { Result.Ok(h) => h, Result.Err(e) => 0 - 1 };\n\
           let m = match (net.socket_read(c)) { Result.Ok(s) => s, Result.Err(e) => \"\" };\n\
           let _ = net.socket_write(c, m); p }\n";
    std::fs::write(dir.join("main.ray"), src).unwrap();
    let loaded = match crate::loader::load(&dir.join("main.ray")) {
        Ok(l) => l,
        Err(_) => panic!("no se pudo cargar el programa de sockets"),
    };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let rust = transpile(&prog).expect("transpile").source;
    // M96b: el registro guarda Arc<TcpStream> (la sección crítica es un Arc::clone, sin dup()).
    assert!(rust.contains("Tcp(std::sync::Arc<std::net::TcpStream>)"), "handle Tcp: {}", rust);
    assert!(rust.contains("__ray_tcp_listen(") && rust.contains("__ray_tcp_accept("), "listen/accept: {}", rust);
    assert!(rust.contains("__ray_socket_read(") && rust.contains("__ray_socket_write("), "read/write: {}", rust);
    assert!(rust.contains("__ray_local_port("), "local_port: {}", rust);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transpiles_time_and_random() {
    // std::time::{now,monotonic,sleep} + std::random::{next,below,seed} (necesitan el loader por el
    // `import`). No deterministas → aquí solo se comprueba la ESTRUCTURA del Rust emitido.
    let dir = std::env::temp_dir().join(format!("ray_tr_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let src = "import std/time;\nimport std/random;\n\
         fn main() -> int { let t = time.now() + time.monotonic() + time.monotonic_nanos() / 1000000; \
         random.seed(1); \
         let r = random.next(); let n = random.below(6); if (r > 0.0) { n + t } else { 0 } }\n";
    std::fs::write(dir.join("main.ray"), src).unwrap();
    let loaded = match crate::loader::load(&dir.join("main.ray")) {
        Ok(l) => l,
        Err(_) => panic!("no se pudo cargar el programa de time/random"),
    };
    let mut prog = loaded.program;
    crate::checker::check(&mut prog).expect("check");
    let rust = transpile(&prog).expect("transpile").source;
    assert!(rust.contains("SystemTime::now()"), "now → SystemTime: {}", rust);
    assert!(rust.contains("__ray_monotonic()"), "monotonic: {}", rust);
    assert!(rust.contains("__ray_monotonic_nanos()"), "monotonic_nanos: {}", rust);
    assert!(rust.contains("__ray_random_f64()") && rust.contains("__ray_random_int("), "random: {}", rust);
    assert!(rust.contains("fn __ray_next_u64()"), "PRNG SplitMix64 emitido: {}", rust);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transpiles_byte_indexing() {
    // b[i] sobre bytes → el octeto como int (Rc<[u8]>, sin borrow; envuelto en () por el `as i64`).
    let rust = transpile_src(
        "fn main() -> int { let b = \"Hi\".to_bytes(); print(to_string(b[0])); b[1] }",
    );
    assert!(rust.contains("__rt_a[__ray_idx(__rt_i, __rt_a.len(), \"1:61\")] as i64 })"), "b[i] → octeto int con paréntesis: {}", rust);
    assert!(!rust.contains("b.clone().borrow()"), "bytes no lleva borrow: {}", rust);
}

#[test]
fn transpiles_more_string_builtins_and_eprint() {
    // eprint (stderr), bytes_of, y el resto de builtins de string (→ métodos de str de Rust).
    let rust = transpile_src(
        "fn main() -> int { eprint(\"e\"); let b = bytes_of([1, 2]); \
         print(\"  x  \".trim().to_upper().to_lower()); \
         print(\"ab\".repeat(2).replace(\"a\", \"z\").substring(0, 3)); \
         if (\"hi\".starts_with(\"h\")) { b.len() } else { 0 } }",
    );
    assert!(rust.contains("eprintln!("), "eprint → eprintln!: {}", rust);
    assert!(rust.contains(".trim()") && rust.contains(".to_uppercase()"), "trim/to_upper: {}", rust);
    assert!(rust.contains(".repeat(") && rust.contains(".replace(&*"), "repeat/replace: {}", rust);
    assert!(rust.contains(".starts_with(&*"), "starts_with: {}", rust);
    assert!(rust.contains("*__rt_x as u8"), "bytes_of: {}", rust);
}

#[test]
fn transpiles_string_channel() {
    // Channel<string>: el elemento viaja como repr SEND (Arc<str>), convertido al borde (send/recv).
    let rust = transpile_src(
        "fn main() -> int { let ch: Channel<string> = Channel.new(); \
         spawn(fn() { send(ch, \"hola\"); close(ch); }); \
         match (recv(ch)) { Option.Some(s) => s.len(), Option.None => 0 } }",
    );
    assert!(rust.contains("__RayChan<std::sync::Arc<str>>"), "canal de Arc<str>: {}", rust);
    assert!(rust.contains("std::sync::Arc::<str>::from(&*"), "send convierte a Arc<str>: {}", rust);
    assert!(rust.contains(".map(|__rt_x| Rc::<str>::from(&*__rt_x))"), "recv convierte de vuelta a Rc<str>: {}", rust);
}

#[test]
fn transpiles_struct_channel() {
    // H21-N5a: un canal de struct cruza como __RaySend (deep copy, semántica M38) — antes era
    // un error ("channel/task of non-Send type").
    let rust = transpile_src(
        "struct P { x: int } fn main() { let ch: Channel<P> = Channel.new(); send(ch, P { x: 1 }); }",
    );
    assert!(rust.contains("__RayChan<__RaySend>"), "el canal lleva la repr Send universal: {}", rust);
    assert!(rust.contains("__to_send_0("), "el send convierte el struct: {}", rust);
}

#[test]
fn trait_method_named_like_builtin_calls_the_impl() {
    // Bug std/kv: un método de trait sobre un tipo de USUARIO cuyo nombre pelado coincide con un
    // builtin de Map (`Store#get`, `Store#keys`) se interceptaba como el builtin (Rust inválido /
    // stub). Debe llamar a la def emitida del impl.
    let rust = transpile_src(
        "struct Store { data: Map<string, int> }\n\
         trait Ops { fn get(self, k: string) -> Option<int>; fn keys(self) -> [string]; }\n\
         impl Ops for Store {\n\
             fn get(self, k: string) -> Option<int> { self.data.get(k) }\n\
             fn keys(self) -> [string] { self.data.keys() }\n\
         }\n\
         fn main() -> int { let m: Map<string, int> = Map.new(); let s = Store { data: m };\n\
             s.get(\"a\"); s.keys().len() }",
    );
    assert!(rust.contains("fn Store_HH_get"), "la def del método se emite: {}", rust);
    assert!(rust.contains("Store_HH_get(__rt_a0"), "el sitio llama al impl, no al builtin de Map: {}", rust);
    assert!(rust.contains("Store_HH_keys(__rt_a0"), "keys va al impl, no a __ray_keys: {}", rust);
}

#[test]
fn channel_field_shows_as_channel_literal() {
    // Bug std/kv: el RayShow generado de un struct/enum con campo/payload `Channel<T>` llamaba
    // `.ray_show()` sobre `__RayChan` (sin impl → E0599). El runtime ahora lo implementa como la
    // VM: `<channel>`/`<task>` (values.rs).
    let rust = transpile_src(
        "struct H { ch: Channel<int> }\n\
         fn main() { let ch: Channel<int> = Channel.new(); let h = H { ch: ch }; print(h); }",
    );
    assert!(rust.contains("impl<T> RayShow for __RayChan<T>"), "impl RayShow del canal: {}", rust);
    assert!(rust.contains("\"<channel>\""), "render <channel> como la VM: {}", rust);
}

#[test]
fn channel_inside_message_crosses_shared() {
    // Patrón actor de std/kv: un canal de reply DENTRO del mensaje que viaja por otro canal. Cruza
    // COMPARTIÉNDOSE (Arc clonado, type-erased en __RaySend::Ch), como la VM comparte el id de canal.
    let rust = transpile_src(
        "enum Msg { Ask(Channel<int>) }\n\
         fn main() { let ch: Channel<Msg> = Channel.new(); let r: Channel<int> = Channel.new();\n\
             send(ch, Msg.Ask(r)); }",
    );
    assert!(rust.contains("__RaySend::Ch("), "el canal entra al árbol Send compartido: {}", rust);
    assert!(rust.contains("downcast_ref::<__RayChan<i64>>"), "from downcastea al canal concreto: {}", rust);
}

#[test]
fn transpiles_std_io_through_the_print_channel() {
    // M107.1: los writes a stdout van por el CANAL del escritor de M96f (orden respecto a `print`);
    // stderr escribe directo (como eprintln); flush espera el drenado del canal.
    // Sobre los PRIMITIVOS (transpile_src no pasa por el loader → sin imports); el wrapper de
    // std/io es raylang normal y lo cubre el e2e de tests/io_cli.rs.
    let src = r#"fn main() -> int {
    let a = __stdout_write("a");
    let b = __stdout_write_bytes(b"x");
    let e = __stderr_write("e");
    let f = __stdout_flush();
    print(a.len() + b.len() + e.len() + f.len());
    0
}
"#;
    let rust = transpile_src(src);
    assert!(rust.contains("__ray_stdout_write("), "write por el canal: {rust}");
    assert!(rust.contains("__ray_flush_prints(); Rc::new"), "flush = drenar el canal: {rust}");
    assert!(rust.contains("std::io::stderr().lock().write_all"), "stderr directo: {rust}");
}

#[test]
fn transpiles_stdin_read_via_the_reactor() {
    // M107.2: la lectura de stdin aparca la FIBRA (poll "¿listo ya?" + wait_readable(0) del
    // reactor); el runtime __ray_stdin_* solo se anexa si el programa lee stdin.
    let src = r#"fn main() -> int {
    let a = __stdin_read(8);
    let b = __stdin_read_timeout(8, 50);
    print(a.len() + b.len());
    0
}
"#;
    let rust = transpile_src_fibers(src);
    assert!(rust.contains("__ray_stdin_read("), "primitivo read: {rust}");
    assert!(rust.contains("__ray_stdin_read_timeout("), "primitivo read_timeout: {rust}");
    // rayhotel #495: la espera pasa por `__ray_fwait_readable`, que aparca en el reactor y es un
    // punto de cancelación.
    assert!(rust.contains("__ray_fwait_readable(0)"), "aparca la fibra en el reactor: {rust}");
    assert!(rust.contains("fn __ray_fwait_readable(fd: i32) { ray_runtime::fibers::wait_readable(fd); __ray_cancel_point(); }"), "{rust}");
    assert!(rust.contains("wait_readable_timeout(0,"), "plazo por el reactor: {rust}");
    // Sin lecturas de stdin, el runtime no se emite.
    let bare = transpile_src("fn main() -> int { 0 }");
    assert!(!bare.contains("__ray_stdin"), "runtime de stdin solo bajo demanda");
}

#[test]
fn transpiles_term_builtins() {
    // M107.3: los primitivos del terminal bajan al runtime __ray_term_* (emitido bajo demanda).
    let src = r#"fn main() -> int {
    let t = __term_is_tty(0);
    let s = __term_size();
    let a = __term_raw_on();
    let b = __term_raw_off();
    print(s.len() + a.len() + b.len());
    print(t);
    0
}
"#;
    let rust = transpile_src(src);
    assert!(rust.contains("__ray_term_is_tty(0"), "is_tty: {rust}");
    assert!(rust.contains("__ray_term_size()"), "size: {rust}");
    assert!(rust.contains("__ray_term_raw(true)"), "raw on: {rust}");
    assert!(rust.contains("__ray_term_raw(false)"), "raw off: {rust}");
    assert!(rust.contains("cfmakeraw"), "el runtime termios se emite: {rust}");
    let bare = transpile_src("fn main() -> int { 0 }");
    assert!(!bare.contains("__ray_term"), "runtime de term solo bajo demanda");
}

#[test]
fn the_emitted_preamble_is_android_aware() {
    // M156: en bionic RLIMIT 8 = NPROC (no NOFILE) y __error no existe — el preámbulo (y el
    // __ray_ffi_errno emitido, cuando se usa) deben llevar any(linux, android).
    let rust = transpile_src("fn main() -> int { 0 }");
    assert!(
        rust.contains("#[cfg(any(target_os = \"linux\", target_os = \"android\"))] const NOFILE: i32 = 7;"),
        "the emitted NOFILE carries any(linux, android):\n{rust}"
    );
}

#[test]
fn transpiles_signals() {
    // signals() -> Channel<int> (M88.1): canal de señales del SO (self-pipe + FFI a libc).
    let rust = transpile_src(
        "fn main() -> int { let sig: Channel<int> = signals(); \
         match (recv(sig)) { Option.Some(n) => n, Option.None => 0 } }",
    );
    assert!(rust.contains("__ray_signals()"), "signals → __ray_signals: {}", rust);
    assert!(rust.contains("fn __ray_signals()"), "runtime de señales emitido: {}", rust);
    assert!(rust.contains("__ray_on_signal"), "handler de señal: {}", rust);
    assert!(rust.contains("signal(15,") && rust.contains("signal(2,"), "instala SIGTERM/SIGINT: {}", rust);
}

#[test]
fn transpiles_select() {
    // select([chs]) -> int (M12.4): índice del primer canal listo (poll del índice menor).
    let rust = transpile_src(
        "fn main() -> int { let a: Channel<int> = Channel.new(); let b: Channel<int> = Channel.new(); \
         let chs: [Channel<int>] = [a, b]; select(chs) }",
    );
    assert!(rust.contains("__ray_select(&"), "select → __ray_select: {}", rust);
    assert!(rust.contains("fn __ray_select<T>"), "runtime de select emitido: {}", rust);
}

#[test]
fn transpiles_structured_concurrency() {
    // Task/join/scope (M12.3): spawn → __ray_spawn (devuelve Task); join(t) → t.join(); scope → __ray_scope.
    let rust = transpile_src(
        "fn sq(n: int) -> int { n * n }\n\
         fn main() -> int { scope(fn() -> int { \
         let a: Task<int> = spawn(fn() -> int { sq(3) }); \
         let b: Task<int> = spawn(fn() -> int { sq(4) }); \
         join(a) + join(b) }) }",
    );
    assert!(rust.contains("__RayTask<i64>"), "Task → __RayTask: {}", rust);
    assert!(rust.contains("__ray_spawn(move ||"), "spawn → __ray_spawn: {}", rust);
    // M356 (raylb L16/L17): el cierre de `scope` corre en línea — sin `move` y con su retorno declarado.
    assert!(rust.contains("__ray_scope(|| -> i64 "), "scope → __ray_scope: {}", rust);
    assert!(rust.contains(".join()"), "join(t) → .join(): {}", rust);
}

#[test]
fn transpiles_csp_concurrency() {
    // spawn + canales (M12.1/M12.2): Channel.new/bounded → __RayChan; send/recv/close; spawn → thread.
    let rust = transpile_src(
        "fn prod(c: Channel<int>) { send(c, 1); close(c); }\n\
         fn main() -> int { let c: Channel<int> = Channel.bounded(2); \
         spawn(fn() { prod(c); }); \
         match (recv(c)) { Option.Some(v) => v, Option.None => 0 } }",
    );
    assert!(rust.contains("__RayChan<i64>"), "canal → __RayChan: {}", rust);
    assert!(rust.contains("__RayChan::make(Some("), "bounded: {}", rust);
    assert!(rust.contains("__ray_spawn(move ||"), "spawn → hilo (vía __ray_spawn): {}", rust);
    assert!(rust.contains(".send("), "send: {}", rust);
    assert!(rust.contains(".recv()"), "recv: {}", rust);
    assert!(rust.contains(".close()"), "close de canal: {}", rust);
    // el canal capturado se clona antes del spawn (Arc bump → el original sigue usable).
    assert!(rust.contains("let c = c.clone();"), "clona el canal antes del spawn: {}", rust);
}

#[test]
fn transpiles_env() {
    // env(name) -> Option<string>: variable de entorno vía std::env::var(...).ok().
    let rust = transpile_src(
        "fn main() -> int { match (env(\"HOME\")) { Option.Some(v) => v.len(), Option.None => 0 } }",
    );
    assert!(rust.contains("std::env::var("), "env → std::env::var: {}", rust);
    assert!(rust.contains(".ok().map(Rc::<str>::from)"), "→ Option<string>: {}", rust);
}

#[test]
fn transpiles_args() {
    // args() → arreglo de string (argv tras el binario); a[i] indexa, a.len() cuenta.
    let rust = transpile_src(
        "fn main() -> int { let a = args(); \
         if (a.len() > 0) { a[0].len() } else { 0 } }",
    );
    assert!(rust.contains("std::env::args().skip(1)"), "{}", rust);
    assert!(rust.contains("Rc::<str>::from(__a)"), "{}", rust);
    // el arreglo se indexa/mide como cualquier `[string]` (borrow).
    assert!(rust.contains(".borrow().len() as i64"), "{}", rust);
}

#[test]
fn transpiles_operator_overloading_and_custom_show() {
    // `a + b` con `impl Add for Vec2` → llamada al método (`Vec2#add`); un `impl Show` CUSTOM se
    // respeta en `.show()` (llama a `Vec2#show`), mientras `print(x)` usaría el render default (RayShow).
    let rust = transpile_src(
        "struct Vec2 { x: int, y: int }\n\
         impl Add for Vec2 { fn add(self, o: Vec2) -> Vec2 { Vec2 { x: self.x + o.x, y: self.y + o.y } } }\n\
         impl Show for Vec2 { fn show(self) -> string { \"(${self.x}, ${self.y})\" } }\n\
         fn main() { let a = Vec2 { x: 1, y: 2 }; let b = Vec2 { x: 3, y: 4 }; print((a + b).show()); }",
    );
    assert!(rust.contains("Vec2_HH_add"), "operator+ → método: {}", rust); // suma vía impl Add
    assert!(rust.contains("Vec2_HH_show"), "impl Show custom emitido y llamado: {}", rust);
    // `.show()` NO debe mapearse a `.ray_show()` (eso daría el render default `Vec2 { x, y }`).
    assert!(rust.contains("fn Vec2_HH_show"), "el impl Show se emite: {}", rust);
}

#[test]
fn transpiles_sized_integers() {
    // u8/u32/u64 → nativos de Rust; literal tipado por contexto (200u8, elementos de [u8]); aritmética
    // envolvente (wrapping_*) entre valores sized para no chocar con el deny de overflow constante de
    // Rust; cast `as uN`/`as int`. Aritmética con vars sized (no literales) → dispara wrapping.
    let rust = transpile_src(
        "fn fnv(data: [u8]) -> u32 { var h: u32 = 2166136261; let p: u32 = 16777619; \
         for b in data { h = (h ^ b as u32) * p; } h }\n\
         fn main() -> int { let a: u8 = 200; let b: u8 = 100; let d: [u8] = [104, 105]; \
         (a + b) as int + fnv(d) as int }",
    );
    // El checker coacciona los literales con un Cast explícito → `(200i64 as u8)`; mi Cast lo emite.
    assert!(rust.contains("let a: u8 = (200i64 as u8)"), "u8 anotado + literal coaccionado: {}", rust);
    assert!(rust.contains("(104i64 as u8)"), "elemento de [u8] coaccionado: {}", rust);
    assert!(rust.contains(".wrapping_add("), "suma envolvente u8: {}", rust);
    assert!(rust.contains(".wrapping_mul("), "mult envolvente u32: {}", rust);
    assert!(rust.contains(" as u32)"), "cast a u32: {}", rust);
    assert!(rust.contains("as i64"), "cast a int: {}", rust);
}

#[test]
fn transpiles_from_conversion() {
    // `?` con From-conversion: el checker baja a un match con temps `$to`/`$te` y una llamada a la
    // conversión `AppError#from#string`. Verificamos que los `$` se manglan y la conversión se emite.
    let rust = transpile_src(
        "enum AppError { Lectura(string), Vacio }\n\
         impl From<string> for AppError { fn convert(o: string) -> AppError { AppError.Lectura(o) } }\n\
         fn read(ok: bool) -> Result<int, string> { if (ok) { Result.Ok(1) } else { Result.Err(\"x\") } }\n\
         fn load(ok: bool) -> Result<int, AppError> { let v = read(ok)?; Result.Ok(v) }\n\
         fn main() -> int { match (load(true)) { Result.Ok(v) => v, Result.Err(_) => 0 } }",
    );
    assert!(rust.contains("AppError_HH_from_HH_string"), "{}", rust); // la conversión se emite
    assert!(!rust.contains('$'), "los temps $ deben manglarse: {}", rust);
}

#[test]
fn transpiles_derive_eq() {
    // @derive(Eq) + bound T: Eq → paso de diccionarios (como los traits de usuario): el impl derivado
    // `Tipo#eq` se emite como función ordinaria, y `x.eq(y)` con x: T acotado llama al dict param.
    let rust = transpile_src(
        "@derive(Eq)\nstruct Punto { x: int, y: int }\n\
         fn equal<T: Eq>(a: T, b: T) -> bool { a.eq(b) }\n\
         fn main() -> int { if (equal(Punto { x: 1, y: 2 }, Punto { x: 1, y: 2 })) { 1 } else { 0 } }",
    );
    // el impl derivado se emite manglado (Punto#eq → Punto_HH_eq), no se salta.
    assert!(rust.contains("Punto_HH_eq"), "{}", rust);
    // la función acotada conserva el param-diccionario y NO se mapea a `==`.
    assert!(rust.contains("T_HH_Eq_HH_eq"), "{}", rust);
    assert!(!rust.contains("a.clone() == b.clone()"), "no debe mapear .eq() a ==: {}", rust);
}

#[test]
fn transpiles_for_over_map() {
    // for (k, v) in map → pares ordenados por clave (helper __ray_pairs), determinista como la VM.
    let rust = transpile_src(
        "fn main() { var m: Map<string, int> = Map.new(); m.insert(\"a\", 1); \
         for (k, v) in m { print(k + \": \" + to_string(v)); } }",
    );
    assert!(rust.contains("fn __ray_pairs<"), "{}", rust);
    assert!(rust.contains("for (k, v) in __ray_pairs(&"), "{}", rust);
}

#[test]
fn rejects_outside_the_subset() {
    // Un closure guardado en una variable REASIGNABLE (`var`) que cruza a `spawn` sigue fuera del
    // subconjunto (el de un `let` se reconstruye dentro de la fibra, ray-sublime #584) → no
    // transpilable. (El patrón de struct que usaba este test se soporta desde rayhotel #489; la
    // guarda de match, desde M287; try_join, el caso original, se portó en H21-N2 — ver abajo.)
    let tokens = crate::lexer::lex(
        "fn main() -> int { var f = fn() -> int { 3 }; let t = spawn(fn() -> int { f() }); join(t) }",
    )
    .unwrap();
    let mut prog = crate::parser::parse(tokens).unwrap();
    crate::checker::check(&mut prog).unwrap();
    assert!(super::transpile(&prog).is_err());
}

#[test]
fn transpiles_try_join() {
    // H21-N2: try_join une SIN re-lanzar (el fallo como valor) → transpila sobre `wait()` (N1).
    let rust = transpile_src(
        "fn main() { let t: Task<int> = spawn(fn() -> int { 1 }); match (try_join(t)) { Result.Ok(v) => print(v), Result.Err(e) => print(0) } }",
    );
    assert!(rust.contains(".wait()"), "try_join baja a wait(): {}", rust);
}

#[test]
fn transpiles_input_io() {
    // input()/read_int() (prelude) → stdin; read_file/write_file/exists (std/fs, cualificados) → std::fs.
    let rust = transpile_src(
        "fn main() -> int { \
         match (input()) { Option.Some(l) => print(l), Option.None => print(\"eof\") } \
         match (read_int()) { Option.Some(n) => n, Option.None => 0 } }",
    );
    assert!(rust.contains("std::io::stdin().read_line("), "input/read_int leen stdin: {}", rust);
    assert!(rust.contains("trim_end_matches"), "quita el salto de línea como la VM: {}", rust);
}

#[test]
fn sorts_float_arrays_without_the_ord_bound() {
    // IDEAS §63: f64 no es `Ord` en Rust → `sort([float])` por __ray_sort rompía el `cargo build`
    // del usuario (E0277). El caso float va por __ray_sort_float (el merge del prelude con `<`,
    // paridad NaN con la VM); los demás tipos siguen en __ray_sort.
    let floats = transpile_src("fn main() { print(sort([3.5, 1.2, 2.7])); }");
    assert!(floats.contains("__ray_sort_float(&"), "float va por el helper propio: {}", floats);
    let ints = transpile_src("fn main() { let s = sort([\"b\", \"a\"]); print(s); }");
    assert!(!ints.contains("__ray_sort_float(&"), "no-float sigue en __ray_sort: {}", ints);
}

#[test]
fn spawn_body_with_return_gets_its_own_boundary() {
    // IDEAS §68: `return;` dentro del literal de spawn fijaba `()` como retorno del closure de
    // hilo y chocaba con la cola de conversión Send (`__RaySend::U` → E0308). El cuerpo se emite
    // como closure inmediatamente invocado: el return retorna de esa frontera y la conversión se
    // aplica al resultado. Cubre unit (tree), string (Arc) y compuesto (tree).
    let unit = transpile_src(
        "fn main() { let t = spawn(fn() { while (true) { return; } }); join(t); }",
    );
    assert!(unit.contains("(|| "), "el cuerpo va en un IIFE: {}", unit);
    assert!(unit.contains("__RaySend::U"), "la conversión Send sigue fuera: {}", unit);
    let s = transpile_src(
        "fn main() { let t = spawn(fn() -> string { if (true) { return \"a\"; } return \"b\"; }); print(join(t)); }",
    );
    assert!(s.contains("Arc::<str>::from(&*(|| "), "string convierte el resultado del IIFE: {}", s);
}

#[test]
fn hoists_composite_literal_args_to_temporaries() {
    // IDEAS §64 — clase RefCell-en-args en LITERALES compuestos: `E.V(b.n, f(b))` (y struct/
    // arreglo/tupla/map) mantenía vivo el guard del borrow() de `b.n` mientras evaluaba `f(b)`;
    // si f muta el struct (borrow_mut), panic "already borrowed" en nativo (la VM evalúa y ya).
    // Con 2+ exprs, cada valor se iza a un `let` (los guards mueren entre args, mismo orden).
    let enum_lit = transpile_src(
        "enum E { V(int, int) }\n\
         fn main() { let e = E.V(1, 2); print(0); }",
    );
    assert!(enum_lit.contains("let __rt_a0"), "variante 2+ args iza: {}", enum_lit);
    let struct_lit = transpile_src(
        "struct P { a: int, b: int }\n\
         fn main() { let p = P { a: 1, b: 2 }; print(p.a); }",
    );
    assert!(struct_lit.contains("let __rt_a0"), "struct 2+ campos iza: {}", struct_lit);
    let arr = transpile_src("fn main() { let a = 1; let b = 2; print([a, b]); }");
    assert!(arr.contains("let __rt_a0"), "arreglo 2+ elems no literales iza: {}", arr);
    // 1 solo elemento: sin izado (no hay arg posterior que pueda chocar con el guard).
    let single = transpile_src("fn main() { print([7]); }");
    assert!(single.contains("vec![7i64]"), "1 elem se emite directo, sin izar: {}", single);
    // M396 (rayplay #164): los literales PUROS no se izan (3000 `let` en un bloque tumbaban a rustc con
    // SIGBUS); en un literal mixto solo se izan los elementos que pueden tomar prestado.
    // Se mira solo el cuerpo de la función (el prelude emitido también iza y usa `__rt_a`).
    let body_of = |code: &str, head: &str| -> String {
        let start = code.find(head).unwrap_or_else(|| panic!("sin `{head}` en: {code}"));
        let rest = &code[start..];
        let end = rest[1..].find("\nfn ").map(|i| i + 1).unwrap_or(rest.len());
        rest[..end].to_string()
    };
    let pure = body_of(&transpile_src("fn main() { print([1, 2, -3]); }"), "fn ray_main");
    assert!(pure.contains("vec![1i64, 2i64, __ray_neg(3i64)]") && !pure.contains("__rt_a"), "literales puros en línea: {}", pure);
    let mixed = body_of(&transpile_src("fn main() { let a = 1; print([a, 2]); }"), "fn ray_main");
    assert!(mixed.contains("let __rt_a0") && !mixed.contains("let __rt_a1") && mixed.contains("vec![__rt_a0, 2i64]"), "mixto: solo se iza el no literal: {}", mixed);
    // M396 (rayplay #168): el const compartido también como ARGUMENTO de un parámetro de solo lectura.
    let shared = body_of(
        &transpile_src("const TAB: [int] = [1, 2, 3];\nfn first(t: [int], i: int) -> int { t[i] }\nfn grow(t: [int]) -> int { t.push(1); t.len() }\nfn main() { print(first(TAB, 0)); print(grow(TAB)); }"),
        "fn ray_main",
    );
    assert!(shared.contains("let __rt_a0 = TAB__shared();"), "const a parámetro de solo lectura: compartido: {}", shared);
    assert!(shared.contains("let __rt_a0 = TAB();"), "const a parámetro que muta: literal fresco: {}", shared);
    let big: Vec<String> = (0..3000).map(|i| i.to_string()).collect();
    let table = body_of(&transpile_src(&format!("fn table() -> [int] {{ [{}] }}\nfn main() {{ print(table().len()); }}", big.join(", "))), "fn table");
    assert!(!table.contains("__rt_a") && table.contains("2999i64"), "3000 enteros sin un solo `let` izado");
}

/// M295: el prólogo de profundidad solo lo emiten las funciones que pueden recurrir (ciclo del
/// grafo de llamadas, incluidos los ciclos a través de valores `fn` y closures) y `main`.
#[test]
fn depth_prologue_only_on_functions_that_can_recurse() {
    let src = "fn leaf(x: int) -> int { x + 1 }\nfn helper(x: int) -> int { leaf(x) * 2 }\nfn fib(n: int) -> int { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }\nfn even(n: int) -> bool { if (n == 0) { true } else { odd(n - 1) } }\nfn odd(n: int) -> bool { if (n == 0) { false } else { even(n - 1) } }\nfn apply(g: fn(int) -> int, n: int) -> int { if (n == 0) { 0 } else { g(n - 1) + 1 } }\nfn via_value(n: int) -> int { apply(via_value, n) }\nfn main() -> int { helper(1) + fib(3) + via_value(2) + (if (even(2)) { 1 } else { 0 }) }\n";
    let tokens = crate::lexer::lex(src).expect("lex");
    let mut prog = crate::parser::parse(tokens).expect("parse");
    crate::checker::check(&mut prog).expect("check");
    let (fns, closures) = super::analysis::depth_checked_fns(&prog);
    for f in ["fib", "even", "odd", "apply", "via_value"] {
        assert!(fns.contains(f), "{f} puede recurrir: {fns:?}");
    }
    for f in ["leaf", "helper", "main"] {
        assert!(!fns.contains(f), "{f} no recurre: {fns:?}");
    }
    // (Las closures del PRELUDE sí pueden estar en ciclo —llaman a valores `fn`—; el conjunto no
    // distingue origen, así que aquí no se afirma nada sobre él.)
    let _ = closures;
    // En el Rust emitido: fib y los recursivos llevan `__ray_enter`; leaf/helper no; main siempre.
    let out = transpile_src(src);
    for f in ["fn fib(", "fn even(", "fn apply(", "fn ray_main("] {
        let i = out.find(f).unwrap_or_else(|| panic!("{f} emitida"));
        assert!(out[i..i + 200].contains("__ray_enter()"), "{f} lleva el prólogo");
    }
    for f in ["fn leaf(", "fn helper("] {
        let i = out.find(f).unwrap_or_else(|| panic!("{f} emitida"));
        assert!(!out[i..i + 120].contains("__ray_enter()"), "{f} NO lleva el prólogo");
    }
    // Las llamadas en cola de un cuerpo con guard lo sueltan antes (`drop(_f)`): odd → even es de cola.
    let i = out.find("fn odd(").unwrap();
    let odd = &out[i..i + 400];
    assert!(odd.contains("drop(_f);") && odd.find("drop(_f);") < odd.find("even("), "tail call suelta el guard antes de llamar: {odd}");
}

/// M295: `--fast` quita el contador de profundidad del todo (código propio y confiado).
#[test]
fn fast_mode_emits_no_depth_prologue() {
    let src = "fn fib(n: int) -> int { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() -> int { fib(5) }\n";
    let tokens = crate::lexer::lex(src).expect("lex");
    let mut prog = crate::parser::parse(tokens).expect("parse");
    crate::checker::check(&mut prog).expect("check");
    let out = super::transpile_with_opts(&prog, &[], true).expect("transpile").source;
    assert!(!out.contains("let _f = __ray_enter()"), "sin prólogos con --fast");
}

/// M430: el prólogo compara contra el `static` `__RAY_LIMIT` (no contra el `OnceLock` de
/// `__ray_max_depth()`), el camino frío diverge y lee el mismo `static`, y `main`/`ray_start`
/// lo rellenan como PRIMERA sentencia — en los dos modelos de concurrencia y en modo lib.
#[test]
fn depth_limit_lives_in_a_static_filled_first_thing_at_startup() {
    let src = "fn fib(n: int) -> int { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() -> int { fib(5) }\n";
    let tokens = crate::lexer::lex(src).expect("lex");
    let mut prog = crate::parser::parse(tokens).expect("parse");
    crate::checker::check(&mut prog).expect("check");
    for (fibers, lib_mode) in [(true, false), (false, false), (true, true)] {
        let out = super::transpile_entry(&prog, &[], false, fibers, &[], lib_mode).expect("transpile").source;
        let enter = out.lines().find(|l| l.contains("fn __ray_enter()")).expect("__ray_enter emitido");
        assert!(enter.contains("__RAY_LIMIT.load(") && !enter.contains("__ray_max_depth()"), "el prólogo compara contra el static: {enter}");
        let cold = out.lines().find(|l| l.contains("fn __ray_depth_overflow(")).expect("camino frío emitido");
        assert!(cold.contains("-> !") && cold.contains("__RAY_LIMIT.load("), "el camino frío diverge y lee el mismo static: {cold}");
        assert!(out.contains("AtomicU32::new(1024)"), "el static arranca en el default, no en 0");
        let entry = if lib_mode { "fn ray_start() -> i32 {\n" } else { "fn main() {\n" };
        let i = out.find(entry).unwrap_or_else(|| panic!("{entry} emitida (fibers={fibers}, lib={lib_mode})"));
        let first = out[i + entry.len()..].lines().next().unwrap().trim();
        assert_eq!(first, "__ray_init_depth_limit();", "primera sentencia de la entrada (fibers={fibers}, lib={lib_mode})");
    }
}

/// M313 (findings #71): genéricos sobre `Channel<Enum<T>>` — el `T` que solo aparece en el retorno
/// va en turbofish desde el tipo esperado, un struct cuyo `T` solo vive en un canal lleva
/// PhantomData, y las conversiones Send de tipos con `T` van por el trait `__RaySendConv`.
#[test]
fn generic_channels_use_turbofish_phantom_and_the_send_trait() {
    let rust = transpile_src(
        "enum Slot<T> { Ready(T), Empty }\nstruct Pool<T> { slots: Channel<Slot<T>>, size: int }\nfn fill<T>(size: int) -> Channel<Slot<T>> { let c: Channel<Slot<T>> = Channel.bounded(size); let e: Slot<T> = Slot.Empty; send(c, e); c }\nfn main() { let c: Channel<Slot<int>> = fill(1); let p: Pool<string> = Pool { slots: fill(1), size: 1 }; let _ = recv(c); print(p.size); }",
    );
    assert!(rust.contains("fill::<i64>(__rt_a0)"), "{rust}");
    assert!(rust.contains("fill::<Rc<str>>(__rt_a0)"), "{rust}");
    assert!(rust.contains("__ray_ph: std::marker::PhantomData<fn() -> (T,)>"), "{rust}");
    assert!(rust.contains("__RaySendConv::__to_send(__rt_a1)") || rust.contains("__RaySendConv::__to_send("), "{rust}");
    assert!(rust.contains("impl<T: Clone + RayShow + 'static + __RaySendConv> __RaySendConv for Rc<Slot<T>>"), "{rust}");
}

/// M311: tras el chequeo el AST no nombra alias (erasure): el transpilador ve los tipos expandidos.
#[test]
fn type_aliases_are_erased_before_transpiling() {
    let rust = transpile_src("type Id = int;\ntype Pair<T> = (T, T);\nstruct U { id: Id }\nfn swap(p: Pair<Id>) -> Pair<Id> { (p.1, p.0) }\nfn main() { let u = U { id: 1 }; let q: Pair<Id> = (u.id, 2); print(swap(q).0.to_string()); }");
    assert!(rust.contains("fn swap(mut p: (i64, i64,)) -> (i64, i64,)"), "{rust}");
    assert!(!rust.contains("Pair") && !rust.contains(" Id"), "{rust}");
}

/// M310: patrones de tupla y literales en nativo — el int/char van como patrón de Rust, el string
/// anidado como prueba diferida `== "lit"`, y un match con guardas de Rust lleva el comodín
/// inalcanzable (la exhaustividad la probó el checker).
#[test]
fn tuple_and_literal_patterns_transpile() {
    let rust = transpile_src(
        "enum S { N(string), C(int) }\nfn f(t: (int, string), o: Option<S>) -> int {\n    let a = match (t) { (0, \"a\") => 1, (n, _) => n };\n    let b = match (o) { Option.Some(S.N(\"x\")) => 1, Option.Some(S.N(_)) => 2, Option.Some(S.C(0)) => 3, Option.Some(S.C(c)) => c, Option.None => 0 };\n    a + b\n}\nfn main() { print(f((0, \"a\"), Option.None)); }",
    );
    assert!(rust.contains("== \"a\""), "{rust}");
    assert!(rust.contains("== \"x\""), "{rust}");
    assert!(rust.contains("S::C(0)"), "{rust}");
    assert!(rust.contains("_ => unreachable!("), "{rust}");
}



/// rayblob #280: `send(ch, Result.Ok(0))` liga el valor con el tipo Rust del canal antes de convertirlo
/// (`Ok(0i64)` suelto no fija `E`: E0282).
#[test]
fn sending_an_enum_literal_annotates_the_channel_type() {
    let rust = transpile_src(
        "fn main() -> int { let ch: Channel<Result<int, string>> = Channel.bounded(1); send(ch, Result.Ok(0)); \
         let oc: Channel<Option<int>> = Channel.bounded(1); send(oc, Option.None); 0 }",
    );
    assert!(rust.contains("let __sv: Result<i64, Rc<str>> = Ok(0i64); match __sv {"), "Result anotado: {rust}");
    assert!(rust.contains("let __sv: Option<i64> = None; match __sv {"), "Option anotado: {rust}");
}

/// rayblob #281: `unwrap` no pasa por `Result::unwrap` de Rust (exige `E: Debug`, que un struct de
/// usuario no deriva) sino por el camino de error con el mensaje del prelude; igual para Option.
#[test]
fn unwrap_does_not_require_debug_on_the_error_type() {
    let rust = transpile_src(
        "struct Fail { code: string, }\n\
         fn half(n: int) -> Result<int, Fail> { if (n % 2 == 0) { Result.Ok(n / 2) } else { Result.Err(Fail { code: \"odd\" }) } }\n\
         fn main() -> int { let o: Option<int> = Option.Some(1); half(4).unwrap() + o.unwrap() }",
    );
    assert!(rust.contains(".unwrap_or_else(|_| __ray_rt_err(\"unwrap of a Result.Err\"))"), "{rust}");
    assert!(rust.contains(".unwrap_or_else(|| __ray_rt_err(\"unwrap of an Option.None\"))"), "{rust}");
    let main_i = rust.find("fn ray_main(").unwrap();
    let main_end = rust[main_i..].find("\n}\n").map(|i| main_i + i).unwrap_or(rust.len());
    assert!(!rust[main_i..main_end].contains(".unwrap()"), "ningún unwrap de Rust en main: {}", &rust[main_i..main_end]);
}

/// rayobs #291: la GUARDA de un brazo no es posición de cola — solo el cuerpo suelta el marco `_f`
/// (soltarlo también en la guarda era E0382 «use of moved value: _f»).
#[test]
fn a_match_guard_is_not_a_tail_call_site() {
    let rust = transpile_src(
        "fn g(p: string) -> int { p.len() }\n\
         fn h(a: int, p: string) -> int { match (a) { 1 if p.starts_with(\"x\") => g(p), _ => 0 } }\n\
         fn main() -> int { h(1, \"xy\") }",
    );
    let start = rust.find("fn h(").expect("fn h");
    let end = rust[start..].find("\nfn ").map(|i| start + i).unwrap_or(rust.len());
    let body = &rust[start..end];
    assert!(!body.contains("drop(_f); p.clone().starts_with"), "la guarda no suelta el marco: {body}");
    assert_eq!(body.matches("std::mem::drop(_f)").count(), 1, "solo la llamada de cola del cuerpo: {body}");
}

/// rayobs #292: un TIPO que menciona `Channel<T>` (campo de struct) trae el runtime de canales aunque
/// el programa no haga ninguna operación de canal (`cannot find type __RayChan`).
#[test]
fn types_that_mention_channels_pull_the_channel_runtime() {
    let rust = transpile_src("struct Box { chs: [Channel<int>], }\nfn main() -> int { let b = Box { chs: [] }; b.chs.len() }");
    assert!(rust.contains("struct __RayChan<T>"), "{rust}");
}

/// raybus #297: `assert`/`assert_eq`/`panic` llevan la posición del usuario (`módulo:línea:col` con las
/// bandas del loader; `línea:col` sin ellas), en una segunda línea `  at …` del error.
#[test]
fn asserts_and_panics_carry_the_user_position() {
    let rust = transpile_src("fn main() { assert(1 == 2); assert_eq(1, 2); panic(\"boom\"); }");
    assert!(rust.contains("__ray_rt_err_at(\"assertion failed\", \"1:13\")"), "{rust}");
    assert!(rust.contains("__ray_rt_err_at(&format!(\"assert_eq failed: {} != {}\", __rt_a.ray_show(), __rt_b.ray_show()), \"1:29\")"), "{rust}");
    assert!(rust.contains("__ray_rt_err_at(&*(__ray_lit(") && rust.contains("), \"1:46\")") && rust.contains("static __RAY_LITS: [&str; "), "{rust}");
    assert!(rust.contains("fn __ray_rt_err_at(msg: &str, at: &str) -> ! { std::panic::panic_any(__RayErr(msg.to_string(), Some(at.to_string()))) }"), "{rust}");
    crate::transpile::set_position_bands(vec![(1, "m".into())]);
    let labeled = transpile_src("fn main() {\n    assert(1 == 2);\n}");
    crate::transpile::set_position_bands(Vec::new());
    assert!(labeled.contains("__ray_rt_err_at(\"assertion failed\", \"m:2:5\")"), "{labeled}");
}

/// raysql #303: `remove_at`/`insert_at` van sobre el `Vec` con los bounds de la indexación (y el índice
/// y el valor se evalúan antes del borrow). `math.format_float` (#299) llega por el wrapper de
/// `std/math`, que este arnés de un solo archivo no resuelve: lo cubren `cli_cli` (surface) y el golden
/// de `findings_batch_cli` en los tres motores.
#[test]
fn remove_at_and_insert_at_are_intercepted() {
    let rust = transpile_src("fn main() -> int { var xs = [1, 2]; xs.insert_at(0, 9); let v = xs.remove_at(1); insert_at(xs, xs.len(), v); remove_at(xs, 0) }");
    assert!(rust.contains(".borrow_mut().insert(__rt_i as usize, __rt_x)"), "{rust}");
    assert!(rust.contains(".borrow_mut().remove(__rt_i as usize)"), "{rust}");
    assert!(rust.contains("index {} out of range (length {})"), "{rust}");
    assert!(!transpile_src("fn main() -> int { 0 }").contains("mod __ray_float_fmt"), "solo si se usa");
    assert!(!transpile_src("fn main() -> int { 0 }").contains("mod __ray_md5"), "md5 solo si se usa");
}

/// Arco de rendimiento (nov 2026): un literal de string no reserva en cada uso — como valor sale
/// de la tabla por hilo (`__ray_lit(i)`, sin repetir entradas) y donde basta el texto va como `&str`.
#[test]
fn string_literals_do_not_allocate_per_use() {
    let rust = transpile_src(
        "fn takes(s: string) -> int { s.len() }\n\
         fn main() -> int { let line = \"alpha\"; var n = takes(\"delta\") + takes(\"delta\"); \
         if (line == \"alpha\") { n = n + 1; } if (\"beta\" != line) { n = n + 1; } n }",
    );
    assert!(!rust.contains("Rc::<str>::from(\"delta\")") && !rust.contains("Rc::<str>::from(\"alpha\")"), "{rust}");
    assert_eq!(rust.matches("\"delta\"").count(), 1, "una sola entrada en la tabla: {rust}");
    assert!(rust.contains("(&*line == \"alpha\")") && rust.contains("(&*line != \"beta\")"), "sin clonar el Rc de la local: {rust}");
    assert!(rust.contains("fn __ray_lit(i: usize) -> Rc<str>"), "{rust}");
}

/// Arco de rendimiento (nov 2026): el diccionario de un bound (`T#Trait#metodo`) es un genérico de
/// Rust — el impl viaja como ítem de función y se inlinea, sin `Rc<dyn Fn>` por llamada. Una
/// función que recurre con un diccionario CONSTRUIDO (recursión polimórfica) sigue por `dyn`.
#[test]
fn bound_dictionaries_are_monomorphized() {
    let rust = transpile_src(
        "trait Sh { fn area(self) -> int; }\nstruct P { x: int }\nimpl Sh for P { fn area(self) -> int { self.x } }\n\
         fn one<T: Sh>(s: T) -> int { s.area() }\nfn two<T: Sh>(s: T) -> int { one(s) + one(s) }\n\
         fn deep<T: Show>(x: T, n: int) -> string { if (n == 0) { x.show() } else { deep([x], n - 1) } }\n\
         fn main() -> int { two(P { x: 2 }) }",
    );
    assert!(rust.contains("fn one<T: Clone + RayShow + 'static + __RaySendConv, __D1: Fn(T) -> i64 + Clone + 'static>(mut s: T, mut T_HH_Sh_HH_area: __D1)"), "{rust}");
    assert!(rust.contains("let __rt_a1 = P_HH_area; two("), "el impl va como ítem de función: {rust}");
    assert!(rust.contains("let __rt_a1 = T_HH_Sh_HH_area.clone(); one("), "el diccionario propio se reenvía: {rust}");
    assert!(rust.contains("mut T_HH_Show_HH_show: Rc<dyn Fn(T) -> Rc<str>>"), "la recursión polimórfica sigue por dyn: {rust}");
}

/// Arco de rendimiento (nov 2026): un enum sin parámetros de tipo cuyos datos son todos escalares
/// (o no lleva datos) es un valor `Copy` (`__RayVal<E>`); con un string, otro enum o recursión
/// sigue compartido por `Rc`.
#[test]
fn scalar_enums_are_values_and_the_rest_stay_shared() {
    let rust = transpile_src(
        "enum Op { Push(int), Add }\nenum Name { Of(string), Anon }\nenum Tree { Leaf(int), Node(Tree, Tree) }\n\
         fn run(o: Op) -> int { match (o) { Op.Push(v) => v, Op.Add => 1 } }\n\
         fn main() -> int { let n = Name.Of(\"x\"); let t = Tree.Leaf(1); run(Op.Push(2)) }",
    );
    assert!(rust.contains("fn run(mut o: __RayVal<Op>) -> i64") && rust.contains("__RayVal::new(Op::Push("), "{rust}");
    assert!(rust.contains("impl RayShow for __RayVal<Op>"), "{rust}");
    assert!(rust.contains("Rc::new(Name::Of(") && rust.contains("Rc::new(Tree::Leaf(") && rust.contains("#[derive(Clone, PartialEq)]\nenum Tree {"), "{rust}");
}

/// Arco de rendimiento (nov 2026): el izado de préstamos cubre control de flujo, escrituras y filas
/// invariantes de un arreglo de arreglos; con escrituras o filas hay una guarda en ejecución y un
/// camino sin izar. Leer o escribir un campo, y `push`, sobre una variable local no clonan su `Rc`.
#[test]
fn loops_hoist_borrows_across_control_flow_stores_and_rows() {
    let rust = transpile_src(
        "struct P { x: int }\n\
         fn main() -> int {\n\
             var a: [int] = [1, 2, 3]; var b: [int] = [0, 0, 0]; var g: [[int]] = [[1, 2], [3, 4]];\n\
             var n = 0;\n\
             for i in 0..3 { if (a[i] > 1) { n = n + a[i]; } }\n\
             for i in 0..3 { b[i] = a[i] + 1; }\n\
             let y = 1;\n\
             for x in 0..2 { g[y][x] = g[y - 1][x] + 1; }\n\
             let p = P { x: 1 }; p.x = p.x + 1; a.push(4);\n\
             n + p.x\n\
         }",
    );
    // solo lectura: sin guarda de alias
    assert!(rust.contains("{\n    let __rt_bh_0 = a.borrow();\n    for i in __rt_lo..__rt_hi"), "{rust}");
    // escritura con dos arreglos: guarda de identidad y camino sin izar
    assert!(rust.contains("if Rc::as_ptr(&b) as *const u8 != Rc::as_ptr(&a) as *const u8 {\n    let mut __rt_bh_0 = b.borrow_mut();\n    let __rt_bh_1 = a.borrow();"), "{rust}");
    assert!(rust.contains(" else { for i in __rt_lo..__rt_hi "), "{rust}");
    // filas: índice que no puede fallar, `None` = sin izar
    assert!(rust.contains("let __rt_row_0 = __ray_row(&g, Some(y));") && rust.contains("__ray_row(&g, Some(y).and_then(|__a: i64| Some(1i64).and_then(|__b: i64| __a.checked_sub(__b))))"), "{rust}");
    assert!(rust.contains("__rt_row_0.is_some() && __rt_row_1.is_some() && Rc::as_ptr(__rt_row_0.as_ref().unwrap()) as *const u8 != Rc::as_ptr(__rt_row_1.as_ref().unwrap()) as *const u8"), "{rust}");
    // variable local: sin `Rc::clone` para un campo ni para `push`
    assert!(rust.contains("{ let __rt_rhs = __ray_add(({ p.borrow().x.clone() }), 1i64); p.borrow_mut().x = __rt_rhs; }"), "{rust}");
    assert!(rust.contains("{ let __rt_v = 4i64; a.borrow_mut().push(__rt_v); }"), "{rust}");
}

/// Una closure literal que es el valor de una rama lleva el cast a su tipo `dyn` (las ramas de un
/// `if`/`match` necesitan un tipo común); una closure suelta en un `let` no lo lleva.
#[test]
fn closure_literals_in_branches_are_cast_to_a_common_type() {
    let rust = transpile_src(
        "fn main() -> int { let k = 1; let f = if (k > 0) { fn(x: int) -> int { x + 1 } } else { fn(x: int) -> int { x * 2 } }; \
         let g = fn(x: int) -> int { x - 1 }; f(g(3)) }",
    );
    assert_eq!(rust.matches(" as Rc<dyn Fn(i64) -> i64>)").count(), 2, "{rust}");
    assert!(rust.contains("let g = Rc::new(move |x: i64| -> i64"), "{rust}");
}

/// IDEAS §123: el indexado nativo lleva la posición de la fuente al camino frío, para que el error
/// fuera de rango diga dónde, como la VM. Lectura, escritura, cadena y bytes.
#[test]
fn an_index_carries_its_source_position_for_the_out_of_range_error() {
    let rust = transpile_src("fn main() -> int {\n    var xs = [1, 2];\n    let s = \"ab\";\n    let b = s.to_bytes();\n    xs[1] = 3;\n    print(s[0]);\n    print(b[0]);\n    xs[0]\n}\n");
    assert!(rust.contains("__rt_b.len(), \"5:5\")"), "escritura: {rust}");
    assert!(rust.contains("__rt_s.chars().count(), \"6:11\")"), "cadena: {rust}");
    assert!(rust.contains("__rt_a.len(), \"7:11\")"), "bytes: {rust}");
    assert!(rust.contains("__rt_b.len(), \"8:5\")"), "lectura: {rust}");
    assert!(rust.contains("fn __ray_index_err(i: i64, len: usize, at: &'static str) -> !"), "{rust}");
}

/// PERFORMANCE §39: la variable de un `for w in s.split(sep)` que solo es clave de `add_to` vive como
/// `&str` (sin `Rc<str>` por vuelta) y el mapa se consulta antes de insertar; cualquier otro uso de
/// la variable devuelve el bucle al camino de siempre.
#[test]
fn borrows_split_token_used_only_as_add_to_key() {
    let rust = transpile_src(
        "fn main() -> int { var m: Map<string, int> = Map.new(); \
         for w in \"a b a\".split(\" \") { m.add_to(w, 1); } m.len() }",
    );
    assert!(rust.contains("let w: &str = __rt_spw;"), "el trozo se presta: {rust}");
    assert!(rust.contains("__rt_g.get_mut(w)"), "se busca antes de insertar: {rust}");
    let rust2 = transpile_src(
        "fn main() -> int { var m: Map<string, int> = Map.new(); var n = 0; \
         for w in \"a b a\".split(\" \") { m.add_to(w, 1); n = n + w.len(); } n }",
    );
    assert!(rust2.contains("let w = Rc::<str>::from(__rt_spw);"), "otro uso: camino de siempre: {rust2}");
}
