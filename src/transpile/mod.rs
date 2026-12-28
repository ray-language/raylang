//! **SPIKE / arco P2.b — transpile a Rust** (codegen nativo; jul 2026).
//!
//! Emite código Rust para un subconjunto creciente de raylang. El checker garantiza el tipado; aquí
//! solo se baja a Rust. Fases: **escalares** (`int`/`float`/`bool`, aritmética, `if`/`while`/`for`-rango,
//! recursión, `print`) → **strings** (`Rc<str>`, concat, `to_string`, `len`) → datos → control → …
//! Todo nodo fuera del subconjunto → `Err` claro (el transpilador es honesto sobre su alcance).
//!
//! **Modelo de valores** (como el intérprete): escalares *unboxed* (`i64`/`f64`/`bool`), tipos de heap
//! envueltos en `Rc` (strings inmutables → `Rc<str>`; arreglos/structs → `Rc<RefCell<…>>`, futuro). La
//! semántica de VALOR de raylang sobre la de MOVIMIENTO de Rust se resuelve **clonando al leer** los
//! valores de heap (para `Rc` es un bump de refcount, O(1)); los escalares son `Copy`. Un entorno de
//! tipos propio (params explícitos + inferencia mínima de los `let`) decide qué clonar.
//!
//! Semántica del spike: aritmética `int` con **wrapping** (operadores nativos; release sin
//! overflow-checks), NO checked como la VM. Fiel para programas sin desbordamiento.

use crate::ast::{
    BinaryOp, Block, Expr, ExprKind, ForIter, ForPat, Function, MatchArm, Pattern, PatternKind, Program,
    Stmt, StmtKind, Type, UnaryOp,
};
use std::collections::HashMap;
use std::fmt::Write;

mod names;
mod analysis;
mod runtime;
mod types;
mod emit;
mod calls;
use names::*;
use analysis::*;
use runtime::*;
use types::*;
use emit::*;

/// ray-sublime #584: una clausura local inmutable, tal como se definió, para reconstruirla dentro
/// de una fibra. `free` son los nombres de su cuerpo que eran locales en ámbito al definirla (sus
/// capturas), cada uno con la profundidad del ámbito que lo declara; `depth` es el ámbito donde
/// vive el `let` y `seq` su orden de declaración.
#[derive(Clone)]
struct FnLet {
    value: Expr,
    ty: Type,
    free: Vec<(String, usize)>,
    depth: usize,
    seq: usize,
}

/// Firma de una función del usuario: params, retorno y sus parámetros de tipo (para inferir las
/// llamadas genéricas por unificación).
#[derive(Clone)]
struct FnSig {
    params: Vec<Type>,
    ret: Type,
    tparams: Vec<String>,
    /// M461: algún parámetro de tipo lleva `MapKey`. Su clave de `Map` es un tipo ASOCIADO
    /// (`<P as __RayKeyed>::Key`), del que rustc no puede deducir `P`: la llamada lleva siempre
    /// sus argumentos de tipo explícitos.
    keyed: bool,
}

struct Transpiler {
    /// PERFORMANCE §39: variables de un `for w in s.split(sep)` que viven como `&str` (un trozo del
    /// string partido, sin crear un `Rc<str>` por vuelta). Solo si el cuerpo las usa únicamente
    /// como clave de `add_to` (`split_token_borrowed`).
    str_slices: std::collections::HashSet<String>,
    funcs: HashMap<String, FnSig>,
    /// rayffi #213: funciones del prelude cuya definición se salta (`skip_fn_def`: las intercepta
    /// `emit_call`) y que se pueden usar como VALOR (`.and_then(parse_int)`). Solo las no genéricas.
    prelude_values: HashMap<String, (Vec<crate::ast::Param>, Type)>,
    /// M295: funciones que emiten el prólogo de profundidad (las que pueden recurrir, por
    /// `analysis::depth_checked_fns`); vacío con `--fast`.
    depth_fns: std::collections::HashSet<String>,
    /// Arco de rendimiento (nov 2026): los literales de string del programa, sin repetir. Un literal
    /// se emite como `__ray_lit(i)`: un `Rc<str>` que el hilo crea UNA vez y luego solo clona (un
    /// incremento de contador), en vez de reservar y copiar el texto en cada uso.
    str_lits: Vec<String>,
    str_lit_index: HashMap<String, usize>,
    /// M295: ids de las closures (`FnExpr::id`) que emiten el prólogo (están en un ciclo de llamadas).
    depth_closures: std::collections::HashSet<usize>,
    /// M295: ¿el cuerpo que se está emitiendo lleva guard `_f`? (para soltarlo en las llamadas de
    /// cola) y las posiciones de esas llamadas en ese cuerpo.
    depth_active: bool,
    tail_sites: std::collections::HashSet<(usize, usize)>,
    /// Pila de ámbitos: nombre de variable → su tipo (para decidir clonado y para la inferencia de `let`).
    scopes: Vec<HashMap<String, Type>>,
    /// Overlay de bindings de patrón para `type_of` (ago 2026): `arm_type` lo empuja mientras tipa el
    /// CUERPO de un brazo, así un cuerpo compuesto que usa el binding (`Code(c) => "exit ${c}"`) se
    /// tipa — antes solo el cuerpo-Ident pelado resolvía y el match entero caía a "could not infer"
    /// (→ la función se emitía como stub). `RefCell` porque `type_of`/`arm_type` son `&self`.
    probe_binds: std::cell::RefCell<Vec<HashMap<String, Type>>>,
    /// Nombres de enum del usuario (para clasificar un `Type::Struct(n)` como struct vs enum).
    enums: std::collections::HashSet<String>,
    /// Campos de cada struct (nombre → tipo), en orden, para inferir el tipo de `p.campo`.
    struct_fields: HashMap<String, Vec<(String, Type)>>,
    /// Parámetros de tipo de cada struct/enum (para sustituir en `Caja<int>`).
    struct_tparams: HashMap<String, Vec<String>>,
    /// M461: structs genéricos con un parámetro `MapKey` — su literal lleva los argumentos de
    /// tipo explícitos (ver `FnSig::keyed`).
    keyed_structs: std::collections::HashSet<String>,
    enum_tparams: HashMap<String, Vec<String>>,
    /// Payload de cada variante de enum (`Enum` → `Variante` → tipos), para los bindings de `match`.
    enum_variants: HashMap<String, HashMap<String, Vec<Type>>>,
    /// Contador para nombres de temporales de escrutinio de `match` (evita colisiones al anidar).
    match_temp: usize,
    /// Marcas H21-N5c: función → índices de sus params de tipo fn que cruzan un spawn (se emiten
    /// como genéricos de Rust con bound Send+Sync).
    fn_marks: HashMap<String, std::collections::HashSet<usize>>,
    /// Nombres de los params marcados de la FUNCIÓN EN CURSO (para las capturas de spawn: se clonan,
    /// no se convierten — su bound ya garantiza Send).
    send_fn_params: std::collections::HashSet<String>,
    /// ray-sublime #584: las clausuras locales `let f = fn(…) { … };` de la función en curso que un
    /// `spawn` puede RECONSTRUIR dentro de la fibra en vez de moverlas (un `Rc<dyn Fn>` no cruza
    /// de hilo). Por nombre, una pila por profundidad de ámbito; ver [`FnLet`] y
    /// `Emitter::rebuildable_fn`.
    fn_lets: HashMap<String, Vec<FnLet>>,
    /// Contador de declaración de `fn_lets` (orden de definición = orden de reconstrucción).
    fn_let_seq: usize,
    /// Arco de rendimiento (nov 2026): función → índices de sus params DICCIONARIO (los ocultos
    /// `T#Trait#metodo` del bound) que se emiten como genérico de Rust `__D{i}: Fn(…) + Clone`:
    /// rustc monomorfiza la llamada al método del trait en vez de reservar un `Rc<dyn Fn>` por
    /// llamada y despachar dinámicamente (`analysis::dict_param_marks`).
    dict_marks: HashMap<String, std::collections::HashSet<usize>>,
    /// Nombres de los params diccionario monomorfizados de la FUNCIÓN EN CURSO.
    dict_params: std::collections::HashSet<String>,
    /// Una closure literal que es el VALOR de una rama (`if`/`else`, brazo de `match`) se emite con
    /// el cast explícito a `Rc<dyn Fn(…)>`: cada closure de Rust tiene su propio tipo, y sin él las
    /// ramas no tienen tipo común (E0308). Activo solo mientras se emiten esas ramas.
    cast_fn_literals: bool,
    /// M313: structs genéricos con campo `__ray_ph: PhantomData` (ver `phantom_structs` al construir).
    phantom_structs: std::collections::HashSet<String>,
    /// M313 (findings #71): el tipo ESPERADO de la expresión en curso (anotación de `let`, campo de un
    /// literal de struct, `return`, argumento de llamada). Lo consume la llamada a una función genérica
    /// cuyos parámetros de tipo no se deducen de los argumentos (aparecen solo en el retorno, como
    /// `fn fill<T>(n: int) -> Channel<Slot<T>>`): rustc no puede inferirlos a través del tipo erasure
    /// del canal (`__RayChan<__RaySend>`), así que se emiten en turbofish (`fill::<i64>(…)`).
    expected_ty: Option<Type>,
    /// M313: tipo de retorno de la función en curso (esperado de un `return`).
    current_ret: Option<Type>,
    /// El cuerpo de la función en emisión (solo para COMPARAR punteros: ¿es este bloque el
    /// cuerpo, y por tanto su cola el valor de retorno?). Nunca se desreferencia.
    fn_body: *const crate::ast::Block,
    /// Conversores Send generados bajo demanda (H21-N5a): (tipo concreto, su rust_ty como clave única).
    /// El índice en el Vec es el id de las fns `__to_send_N`/`__from_send_N`; se emiten al final
    /// (worklist: generar el cuerpo de uno puede registrar otros — tipos anidados).
    send_convs: Vec<(Type, String)>,
    /// Constantes de nivel superior (nombre → tipo). Se bajan a funciones `NAME()` (uniforme para
    /// escalares y strings, que no pueden ser `const` en Rust por el `Rc`); una referencia `NAME` → `NAME()`.
    consts: HashMap<String, Type>,
    /// M396 (rayplay #168): `(función, índice)` de los parámetros `[T]` de solo lectura
    /// (`readonly::readonly_array_params`): un const arreglo compartible pasa a ellos como `NAME__shared()`.
    readonly_params: std::collections::HashSet<(String, usize)>,
    /// Firma de cada método de trait (nombre → (tipos de args SIN `self`, tipo de retorno)). Para bajar
    /// `dyn Trait`: el struct sintetizado `__dyn_T` lleva un campo-closure por método (`Rc<dyn Fn(..)->R>`).
    trait_method_sigs: HashMap<String, (Vec<Type>, Type)>,
    /// Parámetros de tipo de la función genérica en curso (p. ej. `{T, U}`): un `Struct(n)` con `n` aquí
    /// es un tipo VARIABLE → se emite como el genérico `n` de Rust (no como un struct de usuario).
    tparams: std::collections::HashSet<String>,
    /// ¿El programa usa handles de archivo (`open`/`read_line`/`write`/`close`)? Se activa al emitirlos;
    /// si es cierto, se anexa al final el registro global de handles (espejo del `FileRegistry` de la VM).
    needs_handles: bool,
    /// ¿Usa concurrencia (`spawn`/canales)? Si es cierto, se anexa el runtime de canales MPMC.
    needs_concurrency: bool,
    /// ¿Usa `signals()`? Si es cierto, se anexa el runtime de señales del SO (self-pipe + FFI a libc).
    needs_signals: bool,
    /// M107.2: ¿lee stdin por bytes (`__stdin_read`)? Anexa el runtime de stdin (poll+read crudos).
    needs_stdin: bool,
    /// M107.3: ¿usa el terminal (`__term_*`)? Anexa el runtime de termios/ioctl/isatty.
    needs_term: bool,
    /// ¿Usa `std::time::monotonic`/`std::random::*`? Si es cierto, se anexa el PRNG (SplitMix64) + el
    /// reloj monotónico (necesitan estado global; `now`/`sleep` son inline y no lo activan).
    needs_time_rng: bool,
    /// M416: el programa usa `std::time::local_offset_ms` → helper `__ray_local_offset_ms`.
    needs_local_offset: bool,
    /// ¿Usa `std::ffi::errno`? Se anexa el helper `__ray_ffi_errno` (lectura del errno del hilo).
    pub(super) needs_ffi_errno: bool,
    /// M417: ¿usa `std::ffi::library_available`? Se anexa `__ray_ffi_lib_available` (dlopen/LoadLibrary).
    pub(super) needs_ffi_lib_available: bool,
    pub(super) needs_fs_meta: bool,
    /// M115.4: el programa usa fs.watch → feature `watch` de ray-runtime (crate notify).
    pub(super) needs_rt_watch: bool,
    /// M145: salida de audio (ray_runtime::audio; detectado por USO de __audio_*).
    pub(super) needs_rt_audio: bool,
    /// M380: base64 en Rust (`__ray_b64`, el `b64.rs` del runtime incluido textualmente).
    pub(super) needs_b64: bool,
    /// M146: ventana + webview (ray_runtime::ui; detectado por USO de __ui_*). Además de la
    /// feature, cambia la FORMA del main emitido: el programa corre en un hilo del SO con pila
    /// grande y el hilo 1 del proceso queda esperando el loop de AppKit (contrato de std/ui).
    pub(super) needs_rt_ui: bool,
    /// M147: el programa usa std/embed (__embed_*) → se emiten la tabla `__RAY_EMBED` (con los
    /// pares de `embed`, vía include_bytes!) y sus helpers. Sin feature de ray-runtime: la
    /// tabla es inline — un programa solo-embed conserva la vía rustc pelada.
    pub(super) needs_embed: bool,
    /// M147: los pares (clave, ruta absoluta) a hornear (vacío = built sin --embed).
    pub(super) embed: Vec<(String, String)>,
    /// ¿Usa sockets TCP (`std::net::*`)? Comparte el registro de handles con los archivos y añade los ops
    /// de socket (`std::net::TcpStream`/`TcpListener`).
    needs_net: bool,
    /// ¿Usa cripto de producción (`__sha256`/`__hmac_sha256`/`__ed25519_*`/`__chacha20poly1305_*`/…)? Se
    /// interceptan a `ray_runtime::crypto::*` → el binario nativo llama al MISMO código que la VM (ring).
    /// Activa la feature `crypto` de `ray-runtime` → `build_native` genera un proyecto Cargo (no rustc pelado).
    needs_rt_crypto: bool,
    /// raysql #299: emite `__ray_format_float` solo si el programa lo usa.
    needs_format_float: bool,
    /// rayblob #282: emite el módulo MD5 solo si el programa lo usa.
    needs_md5: bool,
    /// M458 (pepa #418): el programa usa `std/locale` → pega `ray-runtime/src/locale.rs`.
    pub(super) needs_locale: bool,
    /// ¿Usa TLS (`__tls_connect`/`__tls_connect_h2`/`__tls_accept`/`__tls_upgrade`)? El binario transpilado
    /// hace I/O TLS **bloqueante** (hilos reales; `ray_runtime::tls::TlsStream` sobre `StreamOwned`). Añade
    /// la variante `Tls` al registro de handles inline y el despacho en `socket_read/write`. Implica
    /// `needs_net` (registro + TcpStream). Activa la feature `tls` de `ray-runtime`.
    needs_rt_tls: bool,
    /// ¿Usa SQLite (`__sqlite_open`/`__sqlite_exec`/`__sqlite_query`)? El binario transpilado guarda cada
    /// conexión (`ray_runtime::sqlite::Conn`) en el registro de handles inline (variante `Sqlite`). I/O
    /// local → se retiene el lock global (como la VM). Activa la feature `sqlite` de `ray-runtime`.
    needs_rt_sqlite: bool,
    /// R5: el programa ejecuta std/regex → feature `regex` de ray-runtime (motor acelerado).
    pub(super) needs_rt_regex: bool,
    pub(super) needs_rt_unicode: bool,
    /// M195: el programa usa `std/bigint` (`__bigint_op`) → feature `bigint` de ray-runtime.
    pub(super) needs_rt_bigint: bool,
    /// M446: el programa usa `std/charset` (`__charset_op`) → feature `charset` de ray-runtime.
    pub(super) needs_rt_charset: bool,
    /// M266: el programa usa `std/keychain` (`__keychain`) → feature `keychain` de ray-runtime.
    pub(super) needs_rt_keychain: bool,
    /// M253: el programa usa `__deflate_op` (std/deflate, std/inflate) → feature `deflate` de ray-runtime.
    pub(super) needs_rt_deflate: bool,
    /// M347: `std/qr` usado → feature `qr` de ray-runtime.
    pub(super) needs_rt_qr: bool,
    /// M100: ¿usa `__run` (procesos del SO)? El helper `__ray_run` llama a `ray_runtime::process`
    /// (el MISMO código que la VM). Activa la feature `process` (sin deps; fuerza la vía Cargo).
    needs_rt_process: bool,
    /// Subsistemas con-crate EXCLUIDOS por `--without` (crypto/tls/sqlite): sus builtins no se interceptan
    /// (caen en stub que panica) → el binario puede usar la vía rápida `rustc`. Ver `transpile_with`.
    exclude: std::collections::HashSet<String>,
    /// F2 (concurrencia nativa): ¿emitir la concurrencia sobre el scheduler de FIBRAS de
    /// `ray_runtime::fibers` (`--fibers`)? Cambia la forma de spawn/sockets/contexto por-tarea;
    /// con `false` (default) se emite el modelo de hilo-por-tarea de siempre, byte-idéntico.
    pub(super) fibers: bool,
    /// Nombres de `var` locales que van en una **celda** `Rc<RefCell<T>>` (B1): capturadas y mutadas por
    /// una closure. Se leen con `.borrow().clone()` y se escriben con `.borrow_mut()`; la closure captura
    /// un clon del `Rc`. Se pueblan al entrar en cada función/closure (con su `cell_vars`) y se quitan al
    /// salir (set plano; el shadowing de una var-celda es una limitación conocida, raro en la práctica).
    cells: std::collections::HashSet<String>,
    /// N6b (arco bench poliglota): arreglos con el **préstamo izado** fuera de un `for` de rango cuyo
    /// cuerpo es puro-escalar (nombre del arreglo → nombre del guard `__rt_bh_N`). Mientras un nombre
    /// está aquí, `a[i]` se emite como `__rt_bh_N[i]` (sin `borrow()` por elemento → LLVM vectoriza).
    /// Solo se puebla dentro de `emit_stmt(For)`; ver `hoistable_arrays` (el análisis conservador).
    hoisted_borrows: HashMap<String, String>,
    /// PERFORMANCE §37: el struct que el cuerpo de un `for x in xs` tiene prestado ENTERO
    /// (`let … __rt_sg = x.borrow_mut()`): sus campos se leen y escriben por la guarda `__rt_sg`.
    struct_guard: Option<String>,
    /// N-D4b: `let f = s.split(sep)` cuyo resto de bloque solo hace `f[const]` → el split se emite
    /// como UNA pasada que extrae solo los campos usados (sin materializar el Vec ni los tokens que
    /// nadie lee). Nombre de la variable → prefijo de los temporales (`__rt_spN`); el análisis
    /// (`split_const_index_uses`) garantiza que todo uso es `f[entero literal]` de lectura.
    fused_splits: HashMap<String, String>,
    /// N-D4c (M433): `let f = s.split(sep)` cuyo ÚNICO uso posterior es `for x in f { … }` → el `let`
    /// solo evalúa `s` y `sep` a temporales (orden de evaluación intacto) y el `for` itera el split
    /// directo como N-D4a, sin materializar el `Vec<Rc<str>>` (8 M de líneas = 640 MB menos).
    /// Nombre de la variable → (temporal del string, temporal del separador).
    split_for_fused: HashMap<String, (String, String)>,
}

/// Clave sintética con la que [`Transpiler::declare_cell`] marca en el ámbito que un nombre se
/// declaró como var-celda (nunca colisiona con un identificador: lleva `\0`).
pub(super) fn cell_key(name: &str) -> String {
    format!("\0cell\0{name}")
}

/// Transpila un programa (ya chequeado) a Rust autocontenido, o un error si usa algo fuera del subconjunto.
/// El resultado de transpilar: el fuente Rust + las **features de `ray-runtime`** que el programa necesita
/// (activadas bajo demanda al interceptar un builtin que envuelve un crate). Vacío → cero deps externas →
/// `build_native` compila con `rustc` pelado (camino rápido); no vacío → genera un proyecto Cargo con
/// `ray-runtime` (esas features) y compila con `cargo`. Ver docs/transpilador-nativo.md §4.5.
pub struct Transpiled {
    pub source: String,
    pub rt_features: Vec<&'static str>,
    /// Funciones cuyo CUERPO cayó fuera del subconjunto → se emitieron como STUB que panica (u omitieron):
    /// `(nombre, motivo)`. El binario COMPILA, pero llamarlas panica. `build_native` lo AVISA al usuario
    /// (antes solo con `RAYLANG_TRANSPILE_DEBUG`) para que el "ok" no oculte una divergencia en runtime (H7).
    pub stubbed: Vec<(String, String)>,
}

/// Transpila sin excluir ningún subsistema (el caso común; lo usan `ray emit-rust` y los tests).
pub fn transpile(prog: &Program) -> Result<Transpiled, String> {
    transpile_with(prog, &[])
}

/// Transpila EXCLUYENDO los subsistemas con-crate dados (`--without crypto,tls,sqlite`): un uso de un
/// subsistema excluido NO se intercepta a `ray_runtime::*` → su función cae en un stub que panica, y el
/// binario compila por la vía rápida (`rustc` pelada) si no queda otro subsistema con-crate. Escape hatch
/// para builds herméticos/cross-compile/policy (docs/transpilador-nativo.md §3.3).
pub fn transpile_with(prog: &Program, exclude: &[String]) -> Result<Transpiled, String> {
    transpile_with_opts(prog, exclude, false)
}

/// Como [`transpile_with`], con opciones. `fast = true` (flag `--fast` de `ray build --native`) emite
/// la aritmética de `int` ENVOLVENTE (wrapping) en vez de checked: renuncia a la paridad de overflow
/// con la VM a cambio del último tramo de rendimiento (medido: ~2× en un bucle de puro int, ~20 % en
/// código de llamadas calientes tipo fib, ~0 en código idiomático con arrays/strings). Div/mod por
/// cero SIGUEN siendo error (Rust los chequea igual; no cuestan nada). Solo cambia el PREÁMBULO
/// (los cuerpos de `__ray_add`/…); los sitios de llamada son idénticos.
pub fn transpile_with_opts(prog: &Program, exclude: &[String], fast: bool) -> Result<Transpiled, String> {
    transpile_full(prog, exclude, fast, false)
}

/// Como [`transpile_with_opts`], con el modo **fibras** (F2 del arco de concurrencia nativa,
/// `ray build --native --fibers`, EXPERIMENTAL): la concurrencia del binario corre sobre el
/// scheduler M:N de `ray_runtime::fibers` (corrutinas corosensei + reactor kqueue/epoll) en vez de
/// hilo-de-SO-por-tarea — los sockets se emiten no-bloqueantes y aparcan la FIBRA, `__ray_spawn`
/// crea fibras, y el contexto por-tarea (cancelación/scopes/try) viaja con la fibra. Ver
/// docs/diseno-concurrencia-nativa.md §5.
pub fn transpile_full(prog: &Program, exclude: &[String], fast: bool, fibers: bool) -> Result<Transpiled, String> {
    transpile_embed(prog, exclude, fast, fibers, &[])
}

/// Como [`transpile_full`], con la tabla de **assets embebidos** (M147, `ray build --native
/// --embed` / `[native] embed`): pares `(clave, ruta absoluta)` que el binario hornea con
/// `include_bytes!` — la clave es la misma que resuelve `std/embed` en la VM (un solo walker,
/// `builtins::embed_walk`). Vacía = el programa puede usar `std/embed` pero cada llamada da Err.
pub fn transpile_embed(prog: &Program, exclude: &[String], fast: bool, fibers: bool, embed: &[(String, String)]) -> Result<Transpiled, String> {
    transpile_entry(prog, exclude, fast, fibers, embed, false)
}

/// Como [`transpile_embed`], con el modo **LIBRERÍA** (§80b, `ray build --native --lib`): en
/// vez de `fn main()` se emite `#[unsafe(no_mangle)] pub extern "C" fn ray_start() -> i32` —
/// el punto de entrada C-llamable de un SHELL (la app iOS generada por `ray bundle --ios`, o
/// el driver del test). ray_start spawna el hilo del programa y RETORNA (no bloquea: el hilo 1
/// es del shell — UIApplicationMain); el fin del programa NO mata al proceso (en móvil el
/// shell vive), y el `exit()` explícito sí (documentado). Sin gate-loop de ui.
/// M231: `ray build --native --devtools` / `ray bundle --devtools` — el binario nace con el inspector
/// del webview encendido. Es una decisión de BUILD: sin el flag la llamada no se emite y ningún
/// entorno puede encenderlo en un release. Se fija desde la CLI (precedente `vm::set_deterministic`).
static NATIVE_DEVTOOLS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_native_devtools(on: bool) {
    NATIVE_DEVTOOLS.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// raymcp #217: el binario de `ray test --native` responde `self_command() == [exe, "test"]` (y por
/// tanto `launch_mode() == "test"`), la misma forma que `ray test` en la VM.
static NATIVE_TEST_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    /// raybus #297: las bandas de líneas de los módulos del programa fusionado (`start_line`, nombre),
    /// para que el nativo rotule los `assert`/`assert_eq`/`panic` con `módulo:línea:columna` del
    /// archivo del usuario (lo que `ray test` muestra en la VM). Las pone el CLI/test runner al cargar;
    /// sin bandas, la etiqueta es la posición fusionada `línea:columna`.
    static POSITION_BANDS: std::cell::RefCell<Vec<(usize, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Fija las bandas de módulo (ordenadas por `start_line`) para rotular posiciones en el nativo.
pub fn set_position_bands(bands: Vec<(usize, String)>) {
    POSITION_BANDS.with(|b| *b.borrow_mut() = bands);
}

/// `módulo:línea_local:col` de una posición del programa fusionado (o `línea:col` sin bandas).
pub(crate) fn position_label(line: usize, col: usize) -> String {
    POSITION_BANDS.with(|b| {
        let b = b.borrow();
        match b.iter().rev().find(|(start, _)| *start <= line) {
            Some((start, name)) => format!("{}:{}:{}", name, line.saturating_sub(*start) + 1, col),
            None => format!("{line}:{col}"),
        }
    })
}

pub fn set_native_test_mode(on: bool) {
    NATIVE_TEST_MODE.store(on, std::sync::atomic::Ordering::SeqCst);
}

pub(crate) fn native_test_mode() -> bool {
    NATIVE_TEST_MODE.load(std::sync::atomic::Ordering::SeqCst)
}

/// M247: `[id, version, public_key, build]` que `ray build --native`/`ray bundle` hornean como
/// literal de `__app_info()` (del `ray.toml` del proyecto); sin fijar, cuatro vacíos (programa
/// suelto).
static NATIVE_APP_INFO: std::sync::Mutex<Option<[String; 4]>> = std::sync::Mutex::new(None);

pub fn set_native_app_info(id: String, version: String, public_key: String, build: u32) {
    *NATIVE_APP_INFO.lock().unwrap() = Some([id, version, public_key, build.to_string()]);
}

pub fn native_app_info() -> [String; 4] {
    NATIVE_APP_INFO.lock().unwrap().clone().unwrap_or_default()
}

pub fn transpile_entry(prog: &Program, exclude: &[String], fast: bool, fibers: bool, embed: &[(String, String)], lib_mode: bool) -> Result<Transpiled, String> {
    // raysolve #357: el diccionario de un método con parámetros de tipo PROPIOS (`map<U>` de
    // `Iterator<T>`) no tiene tipo en Rust (haría falta polimorfismo de rango 2), así que una
    // función acotada por ese trait no se puede emitir. Se dice aquí, con nombres; si no, la
    // firma salía con un tipo que no existe (`U`) y fallaba `rustc`.
    for f in prog.functions.iter().filter(|f| f.line < crate::prelude::LINE_BASE) {
        for p in &f.params {
            let parts: Vec<&str> = p.name.split('#').collect();
            let [_, tr, method] = parts.as_slice() else { continue };
            let generic = prog.traits.iter().any(|t| t.name == *tr
                && t.methods.iter().any(|m| m.name == *method && !m.type_params.is_empty()));
            if generic {
                return Err(format!(
                    "'{}' is bounded by the trait '{}', whose method '{}' has type parameters of its own: that bound is not supported in a native build yet (it runs on the VM); bound by a trait without generic methods, or pass the function it needs as an argument",
                    f.name, tr, method
                ));
            }
        }
    }
    // Índice de firmas de funciones NO genéricas y NO sintéticas (para inferir tipos de llamada).
    let mut funcs = HashMap::new();
    let mut prelude_values = HashMap::new();
    for f in &prog.functions {
        if skip_fn_def(f) {
            if f.line >= crate::prelude::LINE_BASE && f.type_params.is_empty() && !f.name.contains("::") && !f.name.starts_with("__") && !f.name.contains('#') {
                prelude_values.insert(f.name.clone(), (f.params.clone(), f.return_type.clone()));
            }
            continue;
        }
        // Se NORMALIZAN los tipos de la firma (Struct("Map"/"Channel"/"Task"/"Option"/"Result") → su
        // variante propia): el parser deja `Map<K,V>` como `Struct("Map", …)`, y `type_of` de una llamada
        // devuelve el retorno guardado → sin normalizar, `get(mkmap(), k)` veía `Struct("Map")` y fallaba.
        funcs.insert(f.name.clone(), FnSig {
            params: f.params.iter().map(|p| normalize_type(&p.ty)).collect(),
            ret: normalize_type(&f.return_type),
            tparams: f.type_params.clone(),
            keyed: f.bounds.iter().any(|(_, tr)| tr == "MapKey"),
        });
    }
    // Funciones externas (FFI, M41): se registran como funciones ordinarias → una llamada `sqrt(2.0)`
    // resuelve al WRAPPER emitido (que marshala y llama al símbolo C por `extern "C"`).
    for e in &prog.externs {
        funcs.insert(e.name.clone(), FnSig {
            params: e.params.iter().map(|p| normalize_type(&p.ty)).collect(),
            ret: normalize_type(&e.return_type),
            tparams: Vec::new(),
            keyed: false,
        });
    }
    // Enums de USUARIO (incl. genéricos). Option/Result se excluyen: son los nativos de Rust, no se emiten.
    let enums: std::collections::HashSet<String> =
        prog.enums.iter().filter(|e| e.name != "Option" && e.name != "Result").map(|e| e.name.clone()).collect();
    let struct_fields = prog.structs.iter().map(|s| (s.name.clone(), s.fields.clone())).collect();
    let struct_tparams = prog.structs.iter().map(|s| (s.name.clone(), s.type_params.clone())).collect();
    // M313 (findings #71): un struct genérico cuyo `T` solo aparece dentro de un `Channel`/`Task`
    // (erasure: `__RayChan<__RaySend>`) no usaría `T` en Rust (E0392) → lleva un campo PhantomData.
    let phantom_structs: std::collections::HashSet<String> = prog
        .structs
        .iter()
        .filter(|s| {
            s.type_params.iter().any(|tp| {
                let one: std::collections::HashSet<String> = std::iter::once(tp.clone()).collect();
                !s.fields.iter().any(|(_, ft)| rust_ty_mentions_tparam(&normalize_type(ft), &one))
            })
        })
        .map(|s| s.name.clone())
        .collect();
    let enum_variants = prog
        .enums
        .iter()
        .map(|e| {
            (e.name.clone(), e.variants.iter().map(|v| (v.name.clone(), v.payload.clone())).collect())
        })
        .collect();
    let enum_tparams = prog.enums.iter().map(|e| (e.name.clone(), e.type_params.clone())).collect();
    let consts = prog.consts.iter().map(|c| (c.name.clone(), c.ty.clone())).collect();
    // Firmas de los métodos de trait (self excluido) para bajar `dyn Trait`.
    let mut trait_method_sigs = HashMap::new();
    for tr in &prog.traits {
        for m in &tr.methods {
            let args: Vec<Type> = m.params.iter().skip(1).map(|p| p.ty.clone()).collect(); // skip self
            trait_method_sigs.insert(m.name.clone(), (args, m.return_type.clone()));
        }
    }
    set_value_enums(prog);
    let marks = spawn_fn_param_marks(prog);
    let dict_marks = analysis::dict_param_marks(prog, &marks);
    // M295: solo las funciones que pueden recurrir pagan el contador de profundidad; `--fast`
    // (código propio y confiado, como la aritmética envolvente) lo quita del todo.
    let (mut depth_fns, depth_closures) = if fast { Default::default() } else { analysis::depth_checked_fns(prog) };
    if !fast {
        // `main` siempre cuenta (un marco, coste nulo): la recursión directa desde main corta en el
        // mismo marco que la VM.
        depth_fns.insert("main".to_string());
    }
    let mut t = Transpiler {
        str_slices: std::collections::HashSet::new(),
        funcs,
        prelude_values,
        depth_fns,
        str_lits: Vec::new(),
        str_lit_index: HashMap::new(),
        depth_closures,
        depth_active: false,
        tail_sites: std::collections::HashSet::new(),
        scopes: Vec::new(),
        probe_binds: std::cell::RefCell::new(Vec::new()),
        enums,
        struct_fields,
        struct_tparams,
        keyed_structs: prog.structs.iter().filter(|s| s.bounds.iter().any(|(_, tr)| tr == "MapKey")).map(|s| s.name.clone()).collect(),
        enum_variants,
        enum_tparams,
        match_temp: 0,
        fn_marks: marks,
        send_fn_params: std::collections::HashSet::new(),
        fn_lets: HashMap::new(),
        fn_let_seq: 0,
        dict_marks,
        dict_params: std::collections::HashSet::new(),
        cast_fn_literals: false,
        phantom_structs,
        expected_ty: None,
        current_ret: None,
        fn_body: std::ptr::null(),
        send_convs: Vec::new(),
        consts,
        readonly_params: crate::readonly::readonly_array_params(prog),
        trait_method_sigs,
        tparams: std::collections::HashSet::new(),
        needs_handles: false,
        needs_concurrency: false,
        needs_signals: false,
        needs_stdin: false,
        needs_term: false,
        needs_time_rng: false,
        needs_local_offset: false,
        needs_ffi_errno: false,
        needs_ffi_lib_available: false,
        needs_fs_meta: false,
        needs_rt_watch: false,
        needs_rt_audio: false,
        needs_b64: false,
        needs_rt_ui: false,
        needs_embed: false,
        embed: embed.to_vec(),
        needs_net: false,
        needs_rt_crypto: false,
        needs_format_float: false,
        needs_md5: false,
        needs_locale: false,
        needs_rt_bigint: false,
        needs_rt_charset: false,
        needs_rt_keychain: false,
        needs_rt_deflate: false,
        needs_rt_qr: false,
        needs_rt_tls: false,
        needs_rt_sqlite: false,
        needs_rt_regex: false,
        needs_rt_unicode: false,
        needs_rt_process: false,
        exclude: exclude.iter().cloned().collect(),
        cells: std::collections::HashSet::new(),
        hoisted_borrows: HashMap::new(),
        struct_guard: None,
        fused_splits: HashMap::new(),
        split_for_fused: HashMap::new(),
        fibers,
    };

    let mut out = String::new();
    // N2: el hasher de los Map (aHash por defecto, std con `--without ahash`) se decide aquí porque el
    // alias `__RayMap` vive en el preámbulo; la feature se añade a rt_features más abajo, junto a mimalloc.
    let use_ahash = !t.exclude.contains("ahash");
    emit_core_runtime(&mut out, fast, use_ahash, fibers);

    // Definiciones de tipos de usuario (no genéricos). struct → Rust struct; enum → Rust enum. `Clone`
    // para el clon-al-leer y para los payloads. El orden no importa (Rust permite referencias adelantadas).
    // M270 (raystream [11]): `==` sobre un struct/enum de usuario es igualdad estructural en la VM
    // (`values_equal`) y el nativo emitía `a == b` sobre `Rc<RefCell<T>>` sin `PartialEq` → E0369
    // ("binary operation `==` cannot be applied"). Se deriva `PartialEq` en todo tipo cuyos campos
    // lo admiten: sin funciones (`Rc<dyn Fn>`) y sin referencias a tipos que tampoco lo admitan
    // (punto fijo: quitar hasta que nada cambie). Los demás siguen sin `==` nativo.
    let eq_types = eq_derivable_types(prog);
    for s in &prog.structs {
        // (El struct `Iter` del protocolo de iterador del prelude SÍ se emite desde B2: es
        // `{ step: Rc<dyn Fn() -> Option<T>> }`, y `iter`/`range`/`map`/`filter` lo construyen con
        // closures que mutan su cursor capturado — transpilable desde B1.)
        t.tparams = s.type_params.iter().cloned().collect();
        // `dyn Trait` (M9.3b): struct sintetizado `__dyn_T { data, métodos… }`. Aquí, un juego de closures
        // que CAPTURAN el valor concreto (sin `data`, sin Box<dyn Any>): cada campo `Rc<dyn Fn(args)->ret>`.
        if s.name.starts_with("__dyn_") {
            writeln!(out, "#[derive(Clone)]\nstruct {} {{", mangle(&s.name)).unwrap();
            for (fname, _) in &s.fields {
                if fname == "data" {
                    continue; // el valor concreto lo capturan las closures, no se guarda aparte
                }
                let (args, ret) = t
                    .trait_method_sigs
                    .get(fname)
                    .ok_or_else(|| format!("unknown dyn method '{}'", fname))?;
                let atys: Vec<String> =
                    args.iter().map(|a| rust_ty(a, &t.enums, &t.tparams)).collect::<Result<_, _>>()?;
                writeln!(out, "    {}: Rc<dyn Fn({}) -> {}>,", mangle(fname), atys.join(", "), rust_ty(ret, &t.enums, &t.tparams)?).unwrap();
            }
            out.push_str("}\n");
            continue;
        }
        let eq = if eq_types.contains(&s.name) { ", PartialEq" } else { "" };
        writeln!(out, "#[derive(Clone{eq})]\nstruct {}{} {{", mangle(&s.name), generic_decl(&s.type_params, &s.bounds)).unwrap();
        for (fname, fty) in &s.fields {
            // El nombre de campo puede ser palabra reservada de Rust (`type`, `ref`, …): mismo mangle
            // que en literal/acceso/asignación → consistente.
            writeln!(out, "    {}: {},", mangle(fname), rust_ty(fty, &t.enums, &t.tparams)?).unwrap();
        }
        if t.phantom_structs.contains(&s.name) {
            // `fn() -> (T, …)`: Send + Sync + Clone + PartialEq sean cuales sean los `T`.
            writeln!(out, "    __ray_ph: std::marker::PhantomData<fn() -> ({},)>,", s.type_params.join(", ")).unwrap();
        }
        out.push_str("}\n");
    }
    for e in &prog.enums {
        if e.name == "Option" || e.name == "Result" {
            continue; // nativos de Rust
        }
        t.tparams = e.type_params.iter().cloned().collect();
        let eq = if eq_types.contains(&e.name) { ", PartialEq" } else { "" };
        let eq = if is_value_enum(&e.name) { format!(", Copy{eq}") } else { eq.to_string() };
        writeln!(out, "#[derive(Clone{eq})]\nenum {}{} {{", mangle(&e.name), generic_decl(&e.type_params, &e.bounds)).unwrap();
        for v in &e.variants {
            if v.payload.is_empty() {
                writeln!(out, "    {},", mangle(&v.name)).unwrap(); // la variante puede ser keyword de Rust
            } else {
                let tys: Vec<String> =
                    v.payload.iter().map(|t2| rust_ty(t2, &t.enums, &t.tparams)).collect::<Result<_, _>>()?;
                writeln!(out, "    {}({}),", mangle(&v.name), tys.join(", ")).unwrap();
            }
        }
        out.push_str("}\n");
    }
    t.tparams.clear();
    // impls de Display (= el Show de raylang): struct `Name { f: v, … }`, enum `Name.Variant(payload)`.
    t.emit_rayshow_impls(&mut out, prog)?;
    // M212 (ray-sublime #27): un tipo de usuario con `impl Ord` obtiene los impls de Rust
    // (PartialEq/Eq/PartialOrd/Ord) delegando en su `less` — sin ellos `sort([Range])` compilaba
    // en la VM y el nativo fallaba con E0277. Si el tipo ya DERIVA `PartialEq` (M270, igualdad
    // estructural, la misma que `values_equal` en la VM), no se emite el `eq` manual: chocaban
    // (E0119, CI 1181 tras 1.27.1) y además el derivado es el que coincide con la VM.
    t.emit_ord_impls(&mut out, prog, &eq_types);
    // Constantes de nivel superior → funciones `fn NAME() -> T { <literal> }`.
    for c in &prog.consts {
        // `std::math::PI`/`E` se emiten como constantes de `std::f64::consts` en el sitio de uso.
        if c.name == "std::math::PI" || c.name == "std::math::E" {
            continue;
        }
        // La DEFINICIÓN debe usar el mismo `mangle` que el uso (línea ~1605): una constante namespacada
        // de un módulo importado llega como `geo::PI` → `fn geo::PI()` sería Rust inválido.
        write!(out, "fn {}() -> {} {{ ", mangle(&c.name), rust_ty(&c.ty, &t.enums, &t.tparams)?).unwrap();
        t.emit_expr(&mut out, &c.value)?;
        out.push_str(" }\n");
        // M391 (rayplay #157): un const arreglo de escalares tiene además su versión COMPARTIDA, un
        // `thread_local` construido una vez por hilo; las lecturas (`C[i]`, `C.len()`,
        // `C.contains(x)`) la usan en vez de reconstruir el literal (2000 elementos × 10 M lecturas:
        // 2,2 s → 5 ms). Todo otro uso sigue llamando a `NAME()` (un arreglo fresco, como la VM).
        if t.shared_const_name(&c.name).is_some() {
            let ty = rust_ty(&c.ty, &t.enums, &t.tparams)?;
            writeln!(
                out,
                "fn {n}__shared() -> {ty} {{ thread_local! {{ static __RAY_SHARED: {ty} = {n}(); }} __RAY_SHARED.with(|c| c.clone()) }}",
                n = mangle(&c.name)
            )
            .unwrap();
        }
    }
    // Funciones externas (FFI, M41): declaraciones `extern "C"` + wrappers que marshalan.
    t.emit_externs(&mut out, prog)?;
    out.push('\n');

    let mut main_ret_int = false;
    let mut main_seen = false;
    let mut stubbed: Vec<(String, String)> = Vec::new();
    for f in &prog.functions {
        if skip_fn_def(f) {
            continue;
        }
        let rust_name = if f.name == "main" { "ray_main".to_string() } else { mangle(&f.name) };
        let mut fbuf = String::new();
        match t.emit_function(&mut fbuf, &rust_name, f) {
            Ok(()) => {
                out.push_str(&fbuf);
                out.push('\n');
                if f.name == "main" {
                    main_seen = true;
                    main_ret_int = matches!(f.return_type, Type::Int);
                }
            }
            Err(e) => {
                if f.name == "main" {
                    return Err(format!("main is outside the supported subset: {}", e));
                }
                // Una función no-main cuyo CUERPO no transpila se emite como STUB que panica (con su firma):
                // el programa COMPILA y, si el flujo real no la llama, corre igual que la VM. Si ni la firma
                // es representable, se OMITE (última salida; una llamada colgante haría fallar rustc).
                // `RAYLANG_TRANSPILE_DEBUG` reporta qué se convirtió en stub (u omitió) y por qué.
                let mut sbuf = String::new();
                match t.emit_stub(&mut sbuf, &rust_name, f, &e) {
                    Ok(()) => {
                        out.push_str(&sbuf);
                        out.push('\n');
                        stubbed.push((f.name.clone(), e.clone()));
                        if std::env::var_os("RAYLANG_TRANSPILE_DEBUG").is_some() {
                            eprintln!("[transpile stub] {} — {}", f.name, e);
                        }
                    }
                    Err(se) => {
                        stubbed.push((f.name.clone(), format!("{e} (signature: {se})")));
                        if std::env::var_os("RAYLANG_TRANSPILE_DEBUG").is_some() {
                            eprintln!("[transpile skip] {} — cuerpo: {} — firma: {}", f.name, e, se);
                        }
                    }
                }
            }
        }
    }
    if !main_seen {
        return Err("`main` is not in the supported subset".into());
    }

    // H6 + H21-N1: `main` instala el hook (calla los `__RayErr`: su mensaje limpio se imprime aquí,
    // al observarlos) y captura todo unwind → los errores de ejecución propios dan `runtime error:
    // <msg>` + exit 70; los panics RESTANTES de Rust (índice fuera de rango, expects de FFI…) dan
    // exit 70 con el texto de Rust (paridad de código, no de texto, para esa cola).
    if lib_mode {
        out.push_str("/// La entrada C-llamable del shell. Contrato: llamar UNA vez (tras\n");
        out.push_str("/// registrar los handlers de ui, si aplica); retorna 0 con el programa ya\n");
        out.push_str("/// corriendo en su hilo (1 = no se pudo crear el hilo). El fin del programa\n");
        out.push_str("/// no termina el proceso; un `exit()` del programa sí.\n");
        out.push_str("#[unsafe(no_mangle)]\n");
        out.push_str("pub extern \"C\" fn ray_start() -> i32 {\n");
        out.push_str("    __ray_init_depth_limit();\n");
        // M156 (C6): un cdylib/staticlib NO pasa por el shim de main de Rust, que es quien
        // ignora SIGPIPE — sin esto, un write a un socket cerrado mata el proceso del shell.
        out.push_str("    #[cfg(unix)]\n");
        out.push_str("    unsafe {\n");
        out.push_str("        unsafe extern \"C\" { fn signal(s: i32, h: usize) -> usize; }\n");
        out.push_str("        signal(13, 1); // SIGPIPE, SIG_IGN\n");
        out.push_str("    }\n");
    } else {
        out.push_str("fn main() {\n");
        out.push_str("    __ray_init_depth_limit();\n");
    }
    // M430: `__ray_init_depth_limit()` va como PRIMERA sentencia de ambas entradas — publica
    // `RAYLANG_MAX_DEPTH` en el `static` que lee cada prólogo `__ray_enter` (runtime.rs) antes de
    // cualquier hilo, fibra o llamada raylang; el `spawn` posterior da el happens-before.
    // Sube el límite blando de fds al duro (acotado) — espejo de `lib::raise_fd_limit` del host:
    // el default de macOS (256) tumbaba un webserver nativo bajo `wrk -c500` sin culpa del programa.
    out.push_str("    #[cfg(unix)] unsafe {\n");
    out.push_str("        #[repr(C)] struct RL { cur: u64, max: u64 }\n");
    // M156: en bionic (Android) 8 es RLIMIT_NPROC, no NOFILE — el brazo not(linux) subía el
    // límite de PROCESOS en vez del de fds. any(linux, android) → 7.
    out.push_str("        #[cfg(any(target_os = \"linux\", target_os = \"android\"))] const NOFILE: i32 = 7;\n");
    out.push_str("        #[cfg(not(any(target_os = \"linux\", target_os = \"android\")))] const NOFILE: i32 = 8;\n");
    out.push_str("        unsafe extern \"C\" { fn getrlimit(r: i32, l: *mut RL) -> i32; fn setrlimit(r: i32, l: *const RL) -> i32; }\n");
    out.push_str("        let cap: u64 = if cfg!(target_os = \"macos\") { 10240 } else { 65536 };\n");
    out.push_str("        let mut r = RL { cur: 0, max: 0 };\n");
    out.push_str("        if getrlimit(NOFILE, &mut r) == 0 { let o = r.max.min(cap); if o > r.cur { let n = RL { cur: o, max: r.max }; let _ = setrlimit(NOFILE, &n); } }\n");
    out.push_str("    }\n");
    // M231: devtools horneadas solo con `--devtools` y solo si el programa usa std/ui.
    if t.needs_rt_ui && NATIVE_DEVTOOLS.load(std::sync::atomic::Ordering::SeqCst) {
        out.push_str("    ray_runtime::ui::set_devtools(true); // ray build --devtools\n");
    }
    // FFI × fibras: el programa declara externs → el código C correrá sobre pilas de fibra, y el C
    // asume pilas de hilo grandes (los 128 KiB del default pueden quedarse cortos: la página de
    // guarda da un SIGSEGV limpio pero mudo). Default de 1 MiB — reserva VIRTUAL, solo cuestan las
    // páginas tocadas — fijado antes de la primera fibra; `RAY_FIBER_STACK_KIB` siempre gana.
    if fibers && !prog.externs.is_empty() {
        out.push_str("    ray_runtime::fibers::set_default_fiber_stack_kib(1024);\n");
    }
    out.push_str("    let __rt_hook = std::panic::take_hook();\n");
    // M97.2: el hook también calla dentro de un `try_call` — el fallo se va a convertir en valor,
    // así que imprimir "thread panicked at …" sería ruido que la VM no emite.
    // Un pánico que el runtime espera y captura (el nombre de columna no UTF-8 de SQLite) tampoco
    // se imprime: se convierte en un `Err`, como en la VM.
    let expected = if t.needs_rt_sqlite { " && !ray_runtime::sqlite::expecting_panic()" } else { "" };
    writeln!(out, "    std::panic::set_hook(std::boxed::Box::new(move |i| {{ if i.payload().downcast_ref::<__RayErr>().is_none() && !__ray_in_try(){expected} {{ __rt_hook(i); }} }}));").unwrap();
    let mut run_body = String::new();
    run_body.push_str("    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(ray_main)) {\n");
    if lib_mode {
        // Modo lib: el fin del programa NO mata al proceso del shell — se vacía el escritor y
        // el hilo termina. El código de retorno se pierde a propósito (una app no "sale").
        if main_ret_int {
            run_body.push_str("        Ok(code) => { __ray_flush_prints(); let _ = code; },\n");
        } else {
            run_body.push_str("        Ok(_) => { __ray_flush_prints(); },\n");
        }
        run_body.push_str("        Err(e) => {\n");
        run_body.push_str("            if let Some(r) = e.downcast_ref::<__RayErr>() { eprintln!(\"runtime error: {}\", r.0); if let Some(at) = &r.1 { eprintln!(\"  at {at}\"); } }\n");
        run_body.push_str("            __ray_flush_prints();\n");
        run_body.push_str("        }\n");
        run_body.push_str("    }\n");
    } else {
        if main_ret_int {
            run_body.push_str("        Ok(code) => { __ray_flush_prints(); std::process::exit(code as i32) },\n");
        } else {
            run_body.push_str("        Ok(_) => { __ray_flush_prints(); std::process::exit(0) },\n");
        }
        run_body.push_str("        Err(e) => {\n");
        run_body.push_str("            if let Some(r) = e.downcast_ref::<__RayErr>() { eprintln!(\"runtime error: {}\", r.0); if let Some(at) = &r.1 { eprintln!(\"  at {at}\"); } }\n");
        run_body.push_str("            __ray_flush_prints();\n");
        run_body.push_str("            std::process::exit(70)\n");
        run_body.push_str("        }\n");
        run_body.push_str("    }\n");
    }
    let mut lib_closed = false;
    if lib_mode {
        // El programa corre en SU hilo (pila explícita, jamás una fibra — mismas razones que el
        // main de ui); ray_start retorna con él ya lanzado. Jamás panic en un extern "C".
        out.push_str("    match std::thread::Builder::new().stack_size(8 * 1024 * 1024).spawn(move || {\n");
        out.push_str(&run_body);
        out.push_str("    }) {\n");
        out.push_str("        Ok(_) => 0,\n");
        out.push_str("        Err(_) => 1,\n");
        out.push_str("    }\n");
        out.push_str("}\n");
        // M156 (C3): los símbolos con nombre JNI se definen EN ESTE crate (el cdylib mismo) —
        // presencia en la tabla dinámica garantizada sin depender del re-export de no_mangle
        // de rlibs; delegan en ray_runtime::ui (el vtable JNI vive allí). El paquete Java del
        // shell es SIEMPRE org.raylang.shell (nombres estables, independientes del app id).
        out.push_str(concat!(
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn JNI_OnLoad(vm: *mut std::ffi::c_void, _reserved: *mut std::ffi::c_void) -> i32 {\n",
            "    ray_runtime::ui::android_on_load(vm)\n",
            "}\n",
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_start(env: *mut std::ffi::c_void, class: *mut std::ffi::c_void) -> i32 {\n",
            "    ray_runtime::ui::android_init(env, class);\n",
            "    ray_start()\n",
            "}\n",
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_pushEvent(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, kind: *mut std::ffi::c_void, window: i64, tag: *mut std::ffi::c_void) {\n",
            "    ray_runtime::ui::android_push_event(env, kind, window, tag);\n",
            "}\n",
            // M322: `ray://app/…` servido desde el programa (RayScheme.java del shell).
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeOpen(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, url: *mut std::ffi::c_void, method: *mut std::ffi::c_void, range: *mut std::ffi::c_void, if_none_match: *mut std::ffi::c_void) -> i64 {\n",
            "    ray_runtime::ui::android_scheme_open(env, url, method, range, if_none_match)\n",
            "}\n",
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeStatus(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) -> i32 {\n",
            "    ray_runtime::ui::android_scheme_status(h)\n",
            "}\n",
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeHeaders(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) -> *mut std::ffi::c_void {\n",
            "    ray_runtime::ui::android_scheme_headers(env, h)\n",
            "}\n",
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeRead(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) -> *mut std::ffi::c_void {\n",
            "    ray_runtime::ui::android_scheme_read(env, h)\n",
            "}\n",
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeClose(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) {\n",
            "    ray_runtime::ui::android_scheme_close(h)\n",
            "}\n",
            // M382: la respuesta del selector de archivos del shell.
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_pickResult(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, id: i64, paths: *mut std::ffi::c_void, err: *mut std::ffi::c_void) {\n",
            "    ray_runtime::ui::android_pick_result(env, id, paths, err)\n",
            "}\n",
            // M442: la respuesta del shell a una petición genérica (std/notify).
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_requestResult(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, id: i64, value: *mut std::ffi::c_void, err: *mut std::ffi::c_void) {\n",
            "    ray_runtime::ui::android_request_result(env, id, value, err)\n",
            "}\n",
            // M323: el shell declara sus capacidades antes de start().
            "#[cfg(target_os = \"android\")]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_capabilities(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, caps: i32) {\n",
            "    ray_runtime::ui::android_capabilities(caps)\n",
            "}\n",
        ));
        lib_closed = true; // el '}' de ray_start ya se cerró arriba (los wrappers JNI van fuera)
    } else if t.needs_rt_ui {
        // M146 (std/ui): AppKit exige poseer el hilo 1 del proceso. El programa (el cuerpo de
        // arriba, VERBATIM — jamás una fibra: se perdería el payload de pánico y cambiaría
        // `in_fiber()` para todo main) corre en un hilo del SO con pila explícita, y el hilo 1
        // espera el aviso de la primera operación de UI para entrar en `[NSApp run]` (para el
        // resto del proceso; todo camino del programa termina en `process::exit`).
        out.push_str("    let (__ui_tx, __ui_rx) = std::sync::mpsc::channel::<()>();\n");
        out.push_str("    ray_runtime::ui::set_main_thread_waker(std::boxed::Box::new(move || { let _ = __ui_tx.send(()); }));\n");
        out.push_str("    std::thread::Builder::new().stack_size(8 * 1024 * 1024).spawn(move || {\n");
        out.push_str(&run_body);
        out.push_str("    }).expect(\"could not create the program thread\");\n");
        out.push_str("    while __ui_rx.recv().is_ok() {\n");
        // M179: en Windows también hay backend (WebView2); el loop de mensajes corre en el hilo 1.
        out.push_str("        #[cfg(any(unix, windows))]\n");
        out.push_str("        let _ = ray_runtime::ui::run_main_loop();\n");
        out.push_str("    }\n");
    } else if fibers {
        // M329 (findings #107): el programa corre como FIBRA del scheduler (pila reservada de 8 MiB,
        // la misma que tenía como hilo; virtual). Antes `main` era un hilo del SO: cada `recv`
        // lo dormía en una condvar y cada respuesta de un actor costaba una syscall de despertar
        // (~3 µs la ida y vuelta, 1,8 en la VM). El hilo 1 solo espera a que la fibra termine;
        // todo camino de `run_body` acaba en `process::exit`, así que el join es la red de
        // seguridad. Los modos `--lib` y con `std/ui` conservan el hilo (contratos del shell y
        // de AppKit, arriba).
        out.push_str("    let __main_fiber = ray_runtime::fibers::spawn_with_stack(8 * 1024 * 1024, move || {\n");
        out.push_str(&run_body);
        out.push_str("    });\n");
        out.push_str("    let _ = __main_fiber.join();\n");
        out.push_str("    __ray_flush_prints();\n");
        out.push_str("    std::process::exit(0)\n");
    } else {
        out.push_str(&run_body);
    }
    if !lib_closed {
        out.push_str("}\n");
    }
    // M96f: `print` deja de tomar el lock GLOBAL de `Stdout` en cada llamada — bajo impresión
    // concurrente intensiva (p. ej. `log_requests()`) era el mayor cuello de contención medido
    // (docs/investigacion-p99-framework-web.md §12). Diseño: un ÚNICO hilo escritor consume un
    // canal mpsc (std, sin dependencias); cada `print` solo hace `send`, nunca toca stdout
    // directo. **Por qué no un buffer por hilo** (primer intento, revertido): rompía el orden
    // CAUSAL entre hilos sincronizados por `join`/canales — un test lo cazó
    // (`build_native_valores_de_heap_y_funciones_cruzan_los_hilos`: una tarea que imprime y
    // luego el padre que la `join`-ea e imprime después deben verse en ESE orden; con buffers
    // independientes por hilo y flush por tiempo, podían intercalarse distinto). Un solo canal
    // preserva la MISMA garantía que el lock de hoy dan: si el envío A pasa-antes-que el envío B
    // (por una sincronización externa real, como `join`), la cola FIFO los entrega en ese orden;
    // entre hilos sin relación causal, el orden ya era no-determinista antes también (competían
    // por el lock de Stdout en el orden que tocara el scheduler) — nada cambia ahí.
    // `std::process::exit` no corre destructores de ningún hilo → `__ray_flush_prints()` espera
    // (con un tope de 500 ms de salvavidas) a que el escritor haya vaciado TODO lo enviado hasta
    // ese instante, antes de cada uno de los 3 sitios que llaman `std::process::exit`.
    // M107.1 (std/io): `io.write`/`io.write_bytes` van por el MISMO canal (`__ray_stdout_write`,
    // sin '\n'), o su orden respecto a `print` se rompería; el canal lleva BYTES crudos (el `\n`
    // de cada print lo añade el emisor) para que `write_bytes` no pase por UTF-8. `io.flush()` =
    // `__ray_flush_prints()` (espera el drenado; el escritor ya hace flush por lote).
    out.push_str(concat!(
        "static __RAY_PRINT_SENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n",
        "static __RAY_PRINT_WRITTEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n",
        "static __RAY_PRINT_TX: std::sync::OnceLock<std::sync::mpsc::Sender<Vec<u8>>> = std::sync::OnceLock::new();\n",
        "fn __ray_print_tx() -> &'static std::sync::mpsc::Sender<Vec<u8>> {\n",
        "    __RAY_PRINT_TX.get_or_init(|| {\n",
        "        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();\n",
        "        std::thread::spawn(move || {\n",
        "            use std::io::Write;\n",
        "            let mut out = std::io::stdout();\n",
        "            loop {\n",
        "                match rx.recv_timeout(std::time::Duration::from_millis(5)) {\n",
        "                    Ok(chunk) => {\n",
        "                        let mut buf = chunk; let mut n: u64 = 1;\n",
        "                        while let Ok(more) = rx.try_recv() { buf.extend_from_slice(&more); n += 1; }\n",
        "                        // Pipe cerrado (`programa | head`): convención Unix — exit 141 en\n",
        "                        // silencio, no un pánico (el mismo trato que host_print en la VM).\n",
        "                        let r = out.write_all(&buf).and_then(|()| out.flush());\n",
        "                        if let Err(e) = r { if e.kind() == std::io::ErrorKind::BrokenPipe { std::process::exit(141); } }\n",
        "                        __RAY_PRINT_WRITTEN.fetch_add(n, std::sync::atomic::Ordering::Release);\n",
        "                    }\n",
        "                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}\n",
        "                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,\n",
        "                }\n            }\n        });\n",
        "        tx\n    })\n}\n",
        "fn __ray_buffered_print(line: String) {\n",
        "    let mut b = line.into_bytes(); b.push(b'\\n');\n",
        "    __RAY_PRINT_SENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);\n",
        "    let _ = __ray_print_tx().send(b);\n}\n",
        "fn __ray_eprint(line: String) {\n",
        "    use std::io::Write;\n",
        "    let mut e = std::io::stderr().lock();\n",
        "    let r = e.write_all(line.as_bytes()).and_then(|()| e.write_all(b\"\\n\"));\n",
        "    if let Err(err) = r { if err.kind() == std::io::ErrorKind::BrokenPipe { std::process::exit(141); } }\n",
        "}\n",
        "fn __ray_stdout_write(b: Vec<u8>) {\n",
        "    __RAY_PRINT_SENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);\n",
        "    let _ = __ray_print_tx().send(b);\n}\n",
        "fn __ray_flush_prints() {\n",
        "    if __RAY_PRINT_TX.get().is_none() { return; }\n",
        "    let target = __RAY_PRINT_SENT.load(std::sync::atomic::Ordering::Relaxed);\n",
        "    let start = std::time::Instant::now();\n",
        "    while __RAY_PRINT_WRITTEN.load(std::sync::atomic::Ordering::Acquire) < target {\n",
        "        if start.elapsed() > std::time::Duration::from_millis(500) { break; }\n",
        "        std::thread::sleep(std::time::Duration::from_micros(100));\n",
        "    }\n}\n",
    ));
    // H21-N5a: los conversores Send registrados durante la emisión (tipos que cruzan hilos). Worklist:
    // generar uno puede registrar tipos anidados. Va antes de los bloques de runtime (orden top-level
    // libre en Rust; solo importa que TODA la emisión de cuerpos ya pasó).
    t.emit_send_conv_impls(&mut out, prog)?; // M313: antes, porque registra conversores concretos
    t.emit_key_impls(&mut out, prog)?; // M461: claves de `Map` de los tipos de usuario
    t.emit_send_convs(&mut out)?;
    // rayobs #292: el runtime de canales también cuando un TIPO lo menciona (campo de struct, `let`,
    // closure, alias…) sin que haya ninguna OPERACIÓN de canal: se mira lo ya emitido, que es donde
    // `rust_ty` escribió `__RayChan<`/`__RayTask<` — cubre todos los sitios de una vez.
    if !t.needs_concurrency && (out.contains("__RayChan<") || out.contains("__RayTask<")) {
        t.needs_concurrency = true;
    }
    emit_runtime_features(&mut out, &mut t);
    emit_str_lits(&mut out, &t.str_lits);
    // Features de `ray-runtime` a activar (bajo demanda). Vacío → `build_native` usa `rustc` pelado.
    let mut rt_features = Vec::new();
    if t.needs_rt_crypto {
        rt_features.push("crypto");
    }
    if t.needs_rt_tls {
        rt_features.push("tls");
    }
    if t.needs_rt_sqlite {
        rt_features.push("sqlite");
    }
    // R5: motor de regex acelerado (detectado por USO de std/regex, como crypto/tls/sqlite;
    // `--without regex` ya evitó marcar el flag y la Pike VM raylang se transpila tal cual).
    if t.needs_rt_regex {
        rt_features.push("regex");
    }
    // M131: normalización Unicode (detectada por USO del primitivo, como crypto/tls/sqlite).
    if t.needs_rt_unicode {
        rt_features.push("unicode");
    }
    // M195: enteros grandes (detectado por USO de `__bigint_op`; `--without bigint` → Err-valor).
    if t.needs_rt_bigint {
        rt_features.push("bigint");
    }
    // M446: codificaciones heredadas (detectado por USO de `__charset_op`; `--without charset` → Err-valor).
    if t.needs_rt_charset {
        rt_features.push("charset");
    }
    // M266: llavero del sistema (detectado por USO de `__keychain`; `--without keychain` → Err-valor).
    if t.needs_rt_keychain {
        rt_features.push("keychain");
    }
    // M253: DEFLATE acelerado (detectado por USO de `__deflate_op`; `--without deflate` → `[]` y los
    // módulos raylang siguen con su propio algoritmo).
    if t.needs_rt_deflate {
        rt_features.push("deflate");
    }
    // M347: códigos QR (detectado por USO de `__qr_matrix`; `--without qr` → `[]`, std/qr devuelve Err).
    if t.needs_rt_qr {
        rt_features.push("qr");
    }
    // M100: procesos del SO (detectado por USO de `__run`, como crypto/tls/sqlite; `--without
    // process` es gating de POLÍTICA — el builtin cae al Err de "no soportado", no hay crate detrás).
    if t.needs_rt_process {
        rt_features.push("process");
    }
    // M115.4: watch de fs (detectado por USO, como crypto/tls/sqlite; `--without watch` evitó
    // marcar el flag y el primitivo cae al camino no-soportado).
    if t.needs_rt_watch {
        rt_features.push("watch");
    }
    // M145: salida de audio (detectada por USO; `--without audio` evita marcar el flag).
    if t.needs_rt_audio {
        rt_features.push("audio");
    }
    // M146: ventana + webview (detectada por USO; `--without ui` evita marcar el flag).
    // M156 (D3): en modo lib, `ui-shell` va SIEMPRE — los wrappers JNI emitidos para Android
    // referencian ray_runtime::ui aunque el programa no abra ventanas, y el módulo es diminuto
    // y agnóstico de OS (lo usan iOS/Android por cfg y el driver del test T4 en host).
    if lib_mode {
        rt_features.push("ui-shell");
    } else if t.needs_rt_ui {
        rt_features.push("ui");
    }
    // N1 (bench políglota, jul 2026): mimalloc como allocador del binario transpilado, POR DEFECTO. El
    // malloc del sistema (macOS) es lento en churn de strings pequeños: medido wordcount/logparse −40%,
    // jsonserialize −18% (docs/bench-poliglota-optimizacion.md §3). A diferencia de crypto/tls/sqlite no
    // se detecta por uso: siempre on salvo `--without mimalloc` (escape para builds herméticos/cross sin
    // toolchain C/rustc-pelado). El `#[global_allocator]` va en el main GENERADO — una dep no referenciada
    // no se enlaza y el allocador no aplicaría (por eso ray-runtime solo REEXPORTA `MiMalloc`).
    if !t.exclude.contains("mimalloc") {
        out.push_str("#[global_allocator]\nstatic __RAY_ALLOC: ray_runtime::MiMalloc = ray_runtime::MiMalloc;\n");
        rt_features.push("mimalloc");
    }
    // N2: aHash en los Map, por defecto (como mimalloc: siempre-on salvo `--without ahash`). El alias
    // `__RayMap` ya se emitió en el preámbulo; aquí solo se activa la feature que trae el crate.
    if use_ahash {
        rt_features.push("ahash");
    }
    // F2: el scheduler de fibras vive en ray-runtime tras su feature → --fibers fuerza la vía Cargo
    // (una feature no vacía nunca compila por rustc pelado, que no puede traer corosensei).
    if fibers {
        rt_features.push("fibers");
    }
    Ok(Transpiled { source: out, rt_features, stubbed })
}

#[cfg(test)]
mod tests;

/// M270: los structs/enums de usuario para los que se puede derivar `PartialEq` en Rust. Un campo de
/// tipo función lo impide; un campo (o payload) de un tipo que no lo admite, también — de ahí el
/// punto fijo. `Option`/`Result` son nativos de Rust y ya lo implementan; un `Map` o un arreglo lo
/// heredan de sus elementos (`HashMap`/`Vec` bajo `RefCell`/`Rc` implementan `PartialEq` si ellos).
fn eq_derivable_types(prog: &Program) -> std::collections::HashSet<String> {
    use std::collections::HashSet;
    // Los tipos de las DECLARACIONES llegan sin normalizar por el checker (que resuelve en su tabla,
    // no en el AST): `Map<K, V>` es `Struct("Map", [K, V])`, `Channel<T>`/`Task<T>` ídem, y un
    // parámetro de tipo del propio struct/enum es `Struct("T")`. Se reproduce aquí esa lectura
    // (hallazgo 16 de IDEAS §101: `Json` quedaba fuera por su `JObject(Map<string, Json>)`, y con él
    // cualquier `==` sobre un enum de la stdlib con un Map dentro fallaba en rustc con E0369).
    fn type_ok(t: &Type, ok: &HashSet<String>, tparams: &[String]) -> bool {
        match t {
            Type::Fn(_, _) | Type::Dyn(_) | Type::Channel(_) | Type::Task(_) => false,
            Type::Struct(n, args) if n == "Map" && args.len() == 2 => args.iter().all(|a| type_ok(a, ok, tparams)),
            Type::Struct(n, args) if (n == "Channel" || n == "Task") && args.len() == 1 => false,
            Type::Struct(n, args) if n == "unit" && args.is_empty() => true,
            // Un parámetro de tipo: `derive(PartialEq)` añade el bound `T: PartialEq` solo al impl, así
            // que una instancia con un `T` incomparable sigue compilando mientras no se compare.
            Type::Struct(n, args) if args.is_empty() && tparams.contains(n) => true,
            Type::Struct(n, args) => (n == "Option" || n == "Result" || ok.contains(n)) && args.iter().all(|a| type_ok(a, ok, tparams)),
            Type::Enum(n, args) => (n == "Option" || n == "Result" || ok.contains(n)) && args.iter().all(|a| type_ok(a, ok, tparams)),
            Type::Array(e) => type_ok(e, ok, tparams),
            Type::Map(k, v) => type_ok(k, ok, tparams) && type_ok(v, ok, tparams),
            Type::Tuple(ts) => ts.iter().all(|x| type_ok(x, ok, tparams)),
            _ => true,
        }
    }
    let mut ok: HashSet<String> = prog.structs.iter().filter(|s| !s.name.starts_with("__dyn_")).map(|s| s.name.clone())
        .chain(prog.enums.iter().map(|e| e.name.clone()))
        .collect();
    loop {
        let before = ok.len();
        let drop: Vec<String> = prog.structs.iter()
            .filter(|s| ok.contains(&s.name) && !s.fields.iter().all(|(_, t)| type_ok(t, &ok, &s.type_params)))
            .map(|s| s.name.clone())
            .chain(prog.enums.iter()
                .filter(|e| ok.contains(&e.name) && !e.variants.iter().all(|v| v.payload.iter().all(|t| type_ok(t, &ok, &e.type_params))))
                .map(|e| e.name.clone()))
            .collect();
        for d in drop {
            ok.remove(&d);
        }
        if ok.len() == before {
            return ok;
        }
    }
}

/// La tabla de literales de string y su acceso. La tabla por hilo se llena a demanda (un hilo que
/// no toca un literal no lo crea); las fibras no migran de worker, así que el `Rc` cacheado nunca
/// cruza de hilo (lo que viaja por un canal se copia en el borde, como cualquier string).
fn emit_str_lits(out: &mut String, lits: &[String]) {
    use std::fmt::Write;
    write!(out, "\nstatic __RAY_LITS: [&str; {}] = [", lits.len()).unwrap();
    for s in lits {
        write!(out, "{s:?}, ").unwrap();
    }
    out.push_str("];\n");
    writeln!(
        out,
        "thread_local! {{ static __RAY_LIT_TAB: [std::cell::OnceCell<Rc<str>>; {n}] = const {{ [const {{ std::cell::OnceCell::new() }}; {n}] }}; }}\n\
         #[allow(dead_code)] #[inline] fn __ray_lit(i: usize) -> Rc<str> {{ __RAY_LIT_TAB.with(|t| t[i].get_or_init(|| Rc::from(__RAY_LITS[i])).clone()) }}",
        n = lits.len()
    )
    .unwrap();
}
