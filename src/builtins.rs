//! Registro único de los **builtins** del lenguaje (limpieza post-M11, L1).
//!
//! Antes, cada builtin (`print`, `len`, `split`, `args`, …) se repetía en ~4 sitios: el checker
//! (membresía + regla de tipos), el intérprete (despacho) y el compilador (nombre → opcode). Añadir
//! uno obligaba a tocarlos todos y era fácil desincronizarlos. Aquí viven, en **una sola tabla**:
//!
//! - el **nombre** con que se invocan,
//! - el **opcode** que los implementa en la VM (el compilador lo emite),
//! - la **regla de tipado**: valida aridad y tipos de los argumentos ya comprobados y da el tipo
//!   de retorno.
//!
//! Las *implementaciones de ejecución* siguen donde corresponde (el `match` por opcode en la VM y
//! `eval_builtin` en el intérprete): son código específico de cada motor, no metadatos. Pero la
//! membresía, las firmas y el mapeo a opcode —lo duplicado y propenso a desincronizarse— están
//! centralizados aquí. Añadir un builtin "normal" es ahora: una fila en esta tabla + su opcode en
//! la VM + su caso en `eval_builtin`.
//!
//! Nota: cuatro builtins son **ad-hoc polimórficos** y no tendrían una firma raylang ordinaria
//! (`print`/`eprint` aceptan cualquier imprimible; `len` un arreglo *o* string; `to_string`
//! int/float/bool/string). Por eso la regla es una función y no una firma fija: cada uno expresa su
//! propio criterio. Es la razón por la que se eligió esta tabla en Rust frente a un `@builtin fn`.

/// M380: el base64 de `crates/ray-runtime/src/b64.rs` compilado DENTRO de este crate (`#[path]`):
/// la VM y el intérprete no pueden depender de `ray_runtime` en wasm32 (el playground), y el
/// binario nativo incluye el mismo archivo textualmente — una sola fuente de verdad, tres copias
/// compiladas.
#[path = "../crates/ray-runtime/src/b64.rs"]
pub mod b64;

use crate::ast::Type;
use crate::bytecode::{FsOp, FsTest, MathFn, OpCode};

/// Aplica una función matemática unaria `float -> float` (M15.1a). Helper compartido por ambos
/// motores: el resultado es determinista e idéntico en intérprete y VM, así que vive aquí (como
/// `append_to_file`) en vez de duplicarse. El dominio inválido (`sqrt(-1)`, `ln(0)`…) sigue la
/// semántica de `f64` (`NaN`/`-inf`), sin error de runtime.
pub fn apply_mathf(f: MathFn, x: f64) -> f64 {
    match f {
        MathFn::Sqrt => x.sqrt(),
        MathFn::Sin => x.sin(),
        MathFn::Cos => x.cos(),
        MathFn::Tan => x.tan(),
        MathFn::Ln => x.ln(),
        MathFn::Log10 => x.log10(),
        MathFn::Exp => x.exp(),
        MathFn::Floor => x.floor(),
        MathFn::Ceil => x.ceil(),
        MathFn::Round => x.round(),
        // M65.2: trig inversa y compañía (mismos totales IEEE: fuera de dominio → NaN).
        MathFn::Asin => x.asin(),
        MathFn::Acos => x.acos(),
        MathFn::Atan => x.atan(),
        MathFn::Log2 => x.log2(),
        MathFn::Trunc => x.trunc(),
        // ray-daw #616: hiperbólicas (mismos totales IEEE: `acosh(x < 1)` y `atanh(|x| > 1)` → NaN).
        MathFn::Sinh => x.sinh(),
        MathFn::Cosh => x.cosh(),
        MathFn::Tanh => x.tanh(),
        MathFn::Asinh => x.asinh(),
        MathFn::Acosh => x.acosh(),
        MathFn::Atanh => x.atanh(),
    }
}

// --- Reloj y aleatoriedad (M15.1b) ---
//
// Estos builtins NO son deterministas → no entran al oráculo; se prueban por subproceso. Viven aquí
// (helpers compartidos) para que el intérprete y la VM usen el MISMO reloj y el MISMO flujo de RNG.

/// Milisegundos desde la época Unix (reloj de pared). Builtin `now`.
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// El ancla del reloj monótono: un `Instant` fijado en la primera lectura, COMPARTIDO por las
// lecturas en ms y en ns (así `monotonic_nanos()/1_000_000` y `monotonic()` son coherentes).
fn monotonic_start() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
}

/// Milisegundos de un reloj **monótono**: ancla un `Instant` de referencia en la primera llamada y
/// devuelve el tiempo transcurrido desde él. Sirve para medir intervalos. Builtin `monotonic`.
pub fn monotonic_millis() -> i64 {
    monotonic_start().elapsed().as_millis() as i64
}

/// Nanosegundos del mismo reloj monótono (misma ancla que `monotonic_millis` → coherentes entre
/// sí). En `i64` caben ~292 años desde el arranque del proceso. Builtin `monotonic_nanos`.
pub fn monotonic_nanos() -> i64 {
    monotonic_start().elapsed().as_nanos() as i64
}

/// M416 (rayzip #200): el desplazamiento UTC de la zona horaria LOCAL del sistema en el instante
/// `ms` (epoch-ms), en milisegundos y con el DST de esa fecha. Es lo que `std/time` no tenía (su
/// `DateTime` es siempre UTC) y lo que en Windows, sin zoneinfo, es la ÚNICA fuente de hora local:
/// unix pregunta a `localtime_r` (honra `TZ`, `tzset` antes), Windows convierte el instante con
/// `SystemTimeToTzSpecificLocalTime` (la zona activa del sistema, con sus reglas de DST). Un
/// fallo del SO da 0 (UTC). El binario nativo lleva el mismo código (`__ray_local_offset_ms`).
pub fn local_offset_ms(ms: i64) -> i64 {
    local_offset_ms_impl(ms)
}

#[cfg(unix)]
fn local_offset_ms_impl(ms: i64) -> i64 {
    use std::ffi::{c_char, c_int, c_long};
    // El `struct tm` de glibc/musl/bionic/BSD/Darwin: los nueve `int` de C y, detrás,
    // `tm_gmtoff` (long) y `tm_zone` (char*) — el orden es el mismo en todos ellos.
    #[repr(C)]
    struct Tm {
        tm_sec: c_int,
        tm_min: c_int,
        tm_hour: c_int,
        tm_mday: c_int,
        tm_mon: c_int,
        tm_year: c_int,
        tm_wday: c_int,
        tm_yday: c_int,
        tm_isdst: c_int,
        tm_gmtoff: c_long,
        tm_zone: *const c_char,
    }
    unsafe extern "C" {
        fn tzset();
        fn localtime_r(t: *const c_long, tm: *mut Tm) -> *mut Tm;
    }
    let secs = ms.div_euclid(1000) as c_long;
    let mut tm = Tm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: std::ptr::null() };
    // SAFETY: `tzset` relee TZ; `localtime_r` escribe en nuestro `Tm` (layout de `struct tm` de las
    // libc soportadas) y lee un `time_t` propio; ninguna de las dos retiene los punteros.
    let ok = unsafe {
        tzset();
        !localtime_r(&secs, &mut tm).is_null()
    };
    if ok { tm.tm_gmtoff as i64 * 1000 } else { 0 }
}

#[cfg(windows)]
fn local_offset_ms_impl(ms: i64) -> i64 {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime { year: u16, month: u16, dow: u16, day: u16, hour: u16, minute: u16, second: u16, millis: u16 }
    #[repr(C)]
    #[derive(Default)]
    struct FileTime { lo: u32, hi: u32 }
    unsafe extern "system" {
        fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTime) -> i32;
        fn SystemTimeToTzSpecificLocalTime(tz: *const u8, utc: *const SystemTime, local: *mut SystemTime) -> i32;
        fn SystemTimeToFileTime(st: *const SystemTime, ft: *mut FileTime) -> i32;
    }
    // FILETIME: intervalos de 100 ns desde 1601-01-01.
    const EPOCH_DIFF_MS: i64 = 11_644_473_600_000;
    let ft100 = (ms + EPOCH_DIFF_MS).saturating_mul(10_000);
    if ft100 < 0 {
        return 0;
    }
    let ft = FileTime { lo: ft100 as u32, hi: (ft100 >> 32) as u32 };
    let mut utc = SystemTime::default();
    let mut local = SystemTime::default();
    let mut back = FileTime::default();
    // SAFETY: estructuras `repr(C)` propias con el layout de minwinbase.h, vivas durante cada
    // llamada; `tz` nulo = la zona activa del sistema (contrato documentado de la API).
    let ok = unsafe {
        FileTimeToSystemTime(&ft, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
            && SystemTimeToFileTime(&local, &mut back) != 0
    };
    if !ok {
        return 0;
    }
    let local100 = ((back.hi as i64) << 32) | back.lo as i64;
    (local100 - ft100) / 10_000
}

#[cfg(not(any(unix, windows)))]
fn local_offset_ms_impl(_ms: i64) -> i64 {
    0
}

/// Duerme el hilo `ms` milisegundos (`ms<=0` → no duerme). Builtin `sleep`.
///
/// M119: usa la espera PRECISA de `poll(2)` (ver `crate::poll::sleep_ms`), no `thread::sleep` —
/// en macOS este último se pasa varios ms por *timer coalescing* y descuadra el pacing (§72).
pub fn sleep_millis(ms: i64) {
    crate::poll::sleep_ms(ms);
}

/// El estado del PRNG del proceso. `std` no trae generador de aleatorios y la invariante es **cero
/// dependencias de Cargo**, así que llevamos uno propio: **SplitMix64**, sembrado del reloj la
/// primera vez. No es criptográfico (es para simulación/jitter/ids, no para secretos).
fn rng() -> &'static std::sync::Mutex<u64> {
    static R: std::sync::OnceLock<std::sync::Mutex<u64>> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        std::sync::Mutex::new(seed ^ 0x9E37_79B9_7F4A_7C15)
    })
}

/// Avanza el generador y devuelve los siguientes 64 bits (SplitMix64).
fn next_u64() -> u64 {
    let mut state = rng().lock().expect("RNG not poisoned");
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Un `float` aleatorio en `[0, 1)` (53 bits de mantisa). Builtin `random`.
pub fn random_f64() -> f64 {
    (next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

/// Un entero aleatorio en `[0, n)`; `n<=0` → `0` (total, sin error de runtime). Builtin `random_int`.
pub fn random_int(n: i64) -> i64 {
    if n <= 0 {
        return 0;
    }
    (next_u64() % (n as u64)) as i64
}

/// M68.1: fija el estado del PRNG — misma semilla, misma secuencia (SplitMix64 es aritmética
/// entera pura → estable entre plataformas y motores). Primitivo `__random_seed`.
pub fn random_seed(n: i64) {
    *rng().lock().expect("RNG not poisoned") = n as u64;
}

/// Error de tipado de un builtin: `(índice_del_arg, mensaje)`. El índice `None` señala un error
/// general de la llamada (p. ej. aridad); `Some(i)` el argumento culpable (para ubicar el cursor).
pub type BuiltinError = (Option<usize>, String);

/// La regla de tipado de un builtin: de los tipos de los argumentos ya comprobados al tipo del
/// resultado (o un error).
pub type CheckFn = fn(&[Type]) -> Result<Type, BuiltinError>;

/// La especificación de un builtin: cómo se llama, qué opcode lo ejecuta y cómo se tipa.
pub struct Builtin {
    pub name: &'static str,
    pub opcode: OpCode,
    pub check: CheckFn,
}

/// Busca un builtin por nombre.
pub fn lookup(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}

/// ¿`name` nombra un builtin?
pub fn is_builtin(name: &str) -> bool {
    lookup(name).is_some()
}

/// Los nombres de todos los builtins (incluidos los internos `__*`). Lo usa el LSP para autocompletar
/// (filtrando los `__*`, que son primitivos no destinados al usuario).
pub fn names() -> impl Iterator<Item = &'static str> {
    BUILTINS.iter().map(|b| b.name)
}

/// Una función **asociada** a un tipo incorporado (M48.1): `Tipo.fn(args)`, un namespace indexado por
/// el tipo (estilo `Vec::new()` de Rust), en vez de una función libre global. Sustituye a los antiguos
/// `map_new()`/`channel()`. Como el resultado es un tipo genérico **indeterminado** (Map/Channel), su
/// tipo lo fija el contexto esperado (como `[]`/`None`); por eso el **tipado** (result-desde-esperado)
/// vive en el checker y solo la **bajada al opcode** se lee de aquí. La tabla aporta existencia,
/// aridad, opcode y metadatos (doc/firma) para el LSP.
pub struct AssocFn {
    pub type_name: &'static str, // "Map" | "Channel"
    pub fn_name: &'static str,   // "new" | "bounded"
    pub arity: usize,            // nº de argumentos (sin receptor: no hay `self`)
    pub opcode: OpCode,          // el compilador empuja los args y emite este opcode
    pub doc: &'static str,       // hover del LSP
    pub sig: &'static str,       // signature legible: hover / signature help
}

/// Las funciones asociadas a tipos incorporados. `Map.new()`, `Channel.new()`, `Channel.bounded(n)`.
pub const ASSOC_FNS: &[AssocFn] = &[
    AssocFn {
        type_name: "Map", fn_name: "new", arity: 0, opcode: OpCode::MapNew,
        doc: "Creates an empty `Map<K, V>`. The element types are inferred from the expected type (annotate the binding if indeterminate). Keys: int, string, char, bool, bytes, a tuple or `Option` of keys, or a type with `@derive(Eq, Hash)` whose fields are keys.",
        sig: "Map.new() -> Map<K, V>",
    },
    AssocFn {
        type_name: "Channel", fn_name: "new", arity: 0, opcode: OpCode::ChannelNew,
        doc: "Creates an unbounded typed channel (`Channel<T>`); `send` never blocks. The element type is inferred from the expected type. Only runs on the VM.",
        sig: "Channel.new() -> Channel<T>",
    },
    AssocFn {
        type_name: "Channel", fn_name: "bounded", arity: 1, opcode: OpCode::ChannelNewBounded,
        doc: "Creates a bounded channel holding at most `n` values (`0` = synchronous rendezvous); senders block when full. The element type is inferred from the expected type. Only runs on the VM.",
        sig: "Channel.bounded(n: int) -> Channel<T>",
    },
];

/// Busca una función asociada por `(tipo, nombre)`.
pub fn assoc_lookup(type_name: &str, fn_name: &str) -> Option<&'static AssocFn> {
    ASSOC_FNS.iter().find(|a| a.type_name == type_name && a.fn_name == fn_name)
}

/// Las funciones asociadas de un tipo dado (para el completado `Tipo.` del LSP).
pub fn assoc_for_type(type_name: &str) -> impl Iterator<Item = &'static AssocFn> {
    ASSOC_FNS.iter().filter(move |a| a.type_name == type_name)
}

/// ¿El builtin, usado como **método** (`recv.f(...)`), toma argumentos más allá del receptor?
/// (M45b: para el snippet de completion — `push($0)` con args, `len()` sin ellos.) Los builtins son
/// ad-hoc polimórficos y muchos no tienen `signature()`, así que se lista el conjunto **sin args**.
pub fn method_takes_args(name: &str) -> bool {
    const NO_ARGS: &[&str] = &[
        "len", "trim", "chars", "reverse", "keys", "values", "to_upper", "to_lower", "to_string",
        "to_bytes", "clear",
    ];
    !NO_ARGS.contains(&name)
}

/// Builtins invocables como **método** (UFCS `recv.f(...)`) sobre un tipo de la categoría dada,
/// para el completion de miembros del LSP (M45). Los builtins son ad-hoc polimórficos (no tienen
/// una firma raylang uniforme que permita inferir "aplica a este tipo"), así que se listan a mano
/// por categoría. Solo los de **cara al usuario** con receptor claro; las operaciones de orden
/// superior (`map`/`filter`/`fold`/`sort`) y los envoltorios (`pop`/`position`/`get`/`remove`/
/// `index_of`) son funciones del **prelude**, no builtins, y las aporta la enumeración UFCS.
/// Categorías: `string`/`bytes`/`char`/`int`/`float`/`bool`/`array`/`map`. Tras M48.4e-3 varios de
/// estos nombres (len/push/trim/split/…) ya NO son builtins de función libre sino **métodos de los
/// traits del prelude** (`Len`/`Push`/`StrOps`/`MapOps`/…); el test-guardián
/// `methods_for_only_names_real_builtins` verifica que cada nombre sea un builtin O un método
/// conocido con `signature()`.
pub fn methods_for(category: &str) -> &'static [&'static str] {
    match category {
        "string" => &[
            "len", "trim", "split", "contains", "replace", "chars", "starts_with", "ends_with",
            "to_upper", "to_lower", "substring", "repeat", "join", "to_bytes", "to_string",
        ],
        "bytes" => &["len", "sub_bytes", "contains", "to_string"],
        "char" => &[
            "char_code", "to_string", "is_digit", "is_alphabetic", "is_alphanumeric", "is_whitespace",
            "is_uppercase", "is_lowercase",
        ],
        "int" | "float" | "bool" => &["to_string"],
        "array" => &["len", "push", "reverse", "contains", "join"],
        "map" => &["len", "insert", "add_to", "contains_key", "keys", "values", "clear"],
        _ => &[],
    }
}

/// Firma legible de un builtin para el **signature help** del LSP: `(params, retorno)`. Cubre los
/// builtins de cara al usuario con **firma fija**; los ad-hoc polimórficos (int|float, `min`/`max`) se
/// muestran con un tipo representativo. `None` para los que no tienen firma fija sensata (`print`/`len`
/// aceptan cualquier valor) y los internos `__*`. El **hover** no usa esto —se calcula dinámicamente con
/// los tipos de cada llamada—; el signature help sí, porque se pide antes de que la llamada esté completa.
pub fn signature(name: &str) -> Option<(Vec<&'static str>, &'static str)> {
    Some(match name {
        // Matemáticas de un argumento float → float.
        "sqrt" | "sin" | "cos" | "tan" | "ln" | "log10" | "exp" | "floor" | "ceil" | "round" => {
            (vec!["x: float"], "float")
        }
        "pow" => (vec!["base: float", "exp: float"], "float"),
        "abs" => (vec!["x: float"], "float"), // ad-hoc: también int → int
        "pi" | "e" | "random" => (vec![], "float"),
        "now" | "monotonic" | "monotonic_nanos" => (vec![], "int"),
        "sleep" => (vec!["ms: int"], "unit"),
        "random_int" => (vec!["n: int"], "int"),
        "panic" => (vec!["msg: string"], "unit"),
        "exit" => (vec!["code: int"], "unit"),
        // Builtins-método (M46a): firma con el receptor como primer parámetro (el completion de
        // miembros lo recorta para mostrar solo los argumentos). Tipos genéricos como texto de ayuda.
        "len" => (vec!["c"], "int"),
        "trim" => (vec!["s: string"], "string"),
        "split" => (vec!["s: string", "sep: string"], "[string]"),
        "contains" => (vec!["c", "item"], "bool"), // ad-hoc: string (subcadena) o arreglo (pertenencia)
        "replace" => (vec!["s: string", "from: string", "to: string"], "string"),
        "chars" => (vec!["s: string"], "[char]"),
        "starts_with" | "ends_with" => (vec!["s: string", "affix: string"], "bool"),
        "to_upper" | "to_lower" => (vec!["s: string"], "string"),
        "substring" => (vec!["s: string", "i: int", "j: int"], "string"),
        "chars_to_string" => (vec!["cs: [char]", "i: int", "j: int"], "string"),
        "repeat" => (vec!["s: string", "n: int"], "string"),
        "join" => (vec!["a: [string]", "sep: string"], "string"),
        "to_bytes" => (vec!["s: string"], "bytes"),
        "to_string" => (vec!["value"], "string"),
        "sub_bytes" => (vec!["b: bytes", "i: int", "j: int"], "bytes"),
        "char_code" => (vec!["c: char"], "int"),
        "is_digit" | "is_alphabetic" | "is_alphanumeric" | "is_whitespace" | "is_uppercase" | "is_lowercase" => {
            (vec!["c: char"], "bool")
        }
        "signals" => (vec![], "Channel<int>"),
        "push" => (vec!["arr: [T]", "value: T"], "unit"),
        "reverse" => (vec!["arr: [T]"], "[T]"),
        "insert" => (vec!["m: Map<K, V>", "key: K", "value: V"], "unit"),
        "add_to" => (vec!["m: Map<K, V>", "key: K", "delta: V"], "unit"),
        "contains_key" => (vec!["m: Map<K, V>", "key: K"], "bool"),
        "keys" => (vec!["m: Map<K, V>"], "[K]"),
        "values" => (vec!["m: Map<K, V>"], "[V]"),
        "clear" => (vec!["m: Map<K, V>"], "unit"),
        _ => return None,
    })
}

/// Documentación (en inglés, cara al usuario) de un builtin, para el **hover** y el **completion**
/// del LSP. Los builtins viven en esta tabla Rust —no hay fuente raylang donde poner `///`—, así
/// que sus docs son metadatos aquí, como `signature()`. Cubre todos los de cara al usuario; `None`
/// para los primitivos internos `__*`.
pub fn doc(name: &str) -> Option<&'static str> {
    Some(match name {
        // --- Núcleo / salida ---
        "print" => "Prints a value to stdout followed by a newline. Accepts any printable value (int, float, bool, string, char, arrays, structs/enums with Show).",
        "eprint" => "Prints a value to stderr followed by a newline. Same printable values as `print`.",
        "panic" => "Aborts the program with the given message and a non-zero exit code, reporting the call position. Use for unreachable code; prefer `Result`/`Option` for expected failures.",
        "exit" => "Terminates the process immediately with the given exit code, from any fiber (stdout/stderr are flushed first). Unlike `panic` it is not an error: no message, no trace.",
        "to_string" => "Converts an int, float, bool, char or string to its string representation (same formatting as `print`).",
        "len" => "Returns the length of a collection: characters of a string, elements of an array, entries of a Map, or octets of a bytes value.",
        "push" => "Appends a value to the end of an array, in place (arrays have reference semantics).",
        "args" => "Returns the command-line arguments passed to the program (after the file path) as `[string]`.",
        "platform" => "Returns the operating system the program runs on, as Rust names it: `\"macos\"`, `\"linux\"`, `\"windows\"` (and `\"ios\"`, `\"android\"`, … where those apply).",
        "arch" => "Returns the CPU architecture the program runs on, as Rust names it: `\"aarch64\"`, `\"x86_64\"`. With `platform()` it forms the `<platform>-<arch>` key of an update manifest.",
        // --- Strings ---
        "trim" => "Returns a copy of the string with leading and trailing whitespace removed.",
        "split" => "Splits a string by a separator and returns the parts as `[string]`.",
        "contains" => "For strings: whether the substring occurs. For arrays: whether the value is an element (structural equality).",
        "replace" => "Returns a copy of the string with every occurrence of a substring replaced by another.",
        "chars" => "Returns the characters of a string as `[char]`.",
        "char_code" => "Returns the Unicode code point of a char as an int.",
        "is_digit" => "Whether the char is an ASCII digit, `0` to `9`.",
        "is_alphabetic" => "Whether the char is a letter (Unicode `Alphabetic`).",
        "is_alphanumeric" => "Whether the char is a letter or a number (Unicode).",
        "is_whitespace" => "Whether the char is white space (Unicode `White_Space`).",
        "is_uppercase" => "Whether the char is an uppercase letter (Unicode).",
        "is_lowercase" => "Whether the char is a lowercase letter (Unicode).",
        "starts_with" => "Whether the string starts with the given prefix.",
        "ends_with" => "Whether the string ends with the given suffix.",
        "to_upper" => "Returns the string converted to uppercase. On a char: its uppercase form as a char (the char itself when it has none or it takes more than one char).",
        "to_lower" => "Returns the string converted to lowercase. On a char: its lowercase form as a char (the char itself when it has none or it takes more than one char).",
        "substring" => "Returns the substring `[i, j)` by character index. Out-of-range indices are clamped, so it never fails at runtime. Costs like `s[i]`: O(1) on ASCII text, amortized O(1) walking non-ASCII text in order.",
        "repeat" => "Returns the string repeated `n` times (`n <= 0` gives the empty string).",
        "try_join" => "Waits for the task like `join`, but gives its outcome as a value: `Result.Ok(value)`, or `Result.Err(message)` when the task panicked or was cancelled — the caller does not fail with it. Use it when one failed worker must not take the others down.",
        "join" => "With `(array, sep)`: joins a `[string]` into one string using the separator. With `(task)`: blocks until the task finishes and returns its value (re-raises if it failed).",
        "reverse" => "Returns a new array with the elements in reverse order.",
        // --- bytes ---
        "to_bytes" => "Encodes a string as UTF-8 and returns it as `bytes`.",
        "bytes_of" => "Builds a `bytes` value from an `[int]` of octets (each 0–255).",
        "bytes_concat" => "Concatenates a `[bytes]` into one `bytes` value in a single allocation (linear in the total). Use it instead of `+` in a loop, which copies everything accumulated on every call.",
        "chars_to_string" => "Returns the characters `[i, j)` of a `[char]` as a string (out-of-range indices are clamped, like `substring`), in O(j - i): the way back from `chars()`.",
        "sub_bytes" => "Returns the byte slice `[i, j)` by octet index. Out-of-range indices are clamped, so it never fails at runtime.",
        // --- Crypto (via ring) ---
        "sha256" => "Computes the SHA-256 digest of a bytes value; returns 32 bytes.",
        "sha512" => "Computes the SHA-512 digest of a bytes value; returns 64 bytes.",
        "sha1" => "Computes the SHA-1 digest of a bytes value; returns 20 bytes. Legacy algorithm: needed by some protocols (e.g. WebSocket), avoid for new designs.",
        "hmac_sha256" => "Computes the HMAC-SHA-256 of a message with the given key: `hmac_sha256(key: bytes, msg: bytes) -> bytes` (32 bytes).",
        "hmac" => "HMAC with the hash chosen by name (`\"sha1\"`, `\"sha256\"`, `\"sha384\"`, `\"sha512\"`): `hmac(alg: string, key: bytes, msg: bytes) -> Option<bytes>`; `None` for an unknown algorithm. `hmac_sha1`/`hmac_sha384`/`hmac_sha512` are the fixed-hash forms.",
        "ed25519_verify" => "Verifies an Ed25519 signature: `ed25519_verify(pubkey: bytes, msg: bytes, sig: bytes) -> bool`.",
        // --- Map ---
        "insert" => "Inserts or updates a key/value pair in a Map, in place.",
        "add_to" => "Adds `delta` to the value at `key` (or sets it to `delta` if absent), in place — one lookup. For int/float value maps: the counting/accumulation idiom `m.add_to(k, 1)`.",
        "contains_key" => "Whether the Map contains the given key.",
        "keys" => "Returns the keys of a Map as a sorted array (deterministic order).",
        "values" => "Returns the values of a Map, in the same order as `keys()`.",
        "clear" => "Removes every entry of a Map, in place.",
        // --- Matemáticas ---
        "sqrt" => "Square root of a float.",
        "sin" => "Sine of a float (radians).",
        "cos" => "Cosine of a float (radians).",
        "tan" => "Tangent of a float (radians).",
        "ln" => "Natural logarithm (base e) of a float.",
        "log10" => "Base-10 logarithm of a float.",
        "exp" => "e raised to the given float power.",
        "floor" => "Largest integer value not greater than the float, as float.",
        "ceil" => "Smallest integer value not less than the float, as float.",
        "round" => "Nearest integer value to the float, as float (half away from zero).",
        "pow" => "Raises `base` to the power `exp` (floats).",
        "abs" => "Absolute value. Works on int (returns int) and float (returns float).",
        "pi" => "The constant π as a float.",
        "e" => "The constant e (Euler's number) as a float.",
        // --- Tiempo / azar ---
        "now" => "Current wall-clock time in milliseconds since the Unix epoch.",
        "monotonic" => "Monotonic clock reading in milliseconds; use for measuring durations (never goes backwards).",
        "monotonic_nanos" => "Monotonic clock reading in nanoseconds (same origin as `monotonic`); use for measuring sub-millisecond durations.",
        "sleep" => "Suspends the current fiber (or the program) for the given number of milliseconds.",
        "random" => "A pseudo-random float in `[0, 1)`.",
        "random_int" => "A pseudo-random int in `[0, n)`.",
        // --- Concurrencia (VM) ---
        "spawn" => "Starts a new concurrent task (a fiber) running the given closure and returns its `Task<T>` handle. Use `join(task)` to wait for its result. A task that fails (runtime error or panic) and is never joined ends silently and the program goes on: `join` re-raises the failure and `try_join` returns it as `Err`, so join every task whose failure matters (or log it inside the task). VM and native binaries; the interpreter has no fibers. In a native binary the fiber is pinned to the worker chosen at spawn (the least loaded) and never migrates; channel operations that complete without parking yield to ready siblings every 32 operations.",
        "spawn_local" => "Like `spawn`, but in a native binary the task is pinned to the CURRENT scheduler worker: no cross-thread wake-up, it runs when the caller yields (sub-microsecond for short helpers). The building block of per-worker state (one actor per worker, Seastar style: see `worker_id`). In the VM it is a plain `spawn`.",
        "worker_id" => "Index of the scheduler worker running this task (0..worker_count()). Stable for the task's whole life in a native binary (tasks never migrate); in the VM it is the current thread's worker index. Use it to pick per-worker state (one actor per worker).",
        "worker_count" => "Number of scheduler workers (cores, or `RAYLANG_THREADS`).",
        "spawn_isolated" => "Like `spawn`, but the task starts in a fresh handle domain: it cannot use the files, sockets, processes or windows opened by other tasks (they behave as closed), and its own handles are invisible to them. Tasks it spawns (`spawn`, `spawn_local`) inherit its domain and share its handles. Channels DO cross domains: pass one in and talk to the isolated task through it — `let jobs: Channel<string> = Channel.bounded(8); let done: Channel<int> = Channel.bounded(8); let w = spawn_isolated(fn() -> int { while let Option.Some(j) = recv(jobs) { send(done, j.len()); } 0 }); send(jobs, \"abc\"); recv(done); close(jobs); join(w);`. The building block for running plugins or less-trusted code in-process.",
        "scope" => "Runs the closure as a structured-concurrency scope: on return it joins every task spawned inside (`spawn`, `spawn_local` and `spawn_isolated` alike), cancelling siblings and re-raising the first failure. A panic in the body itself cancels the children before it propagates. A cancelled task stops at its next waiting point (a channel, `join`, `time.sleep`, socket or pipe I/O) and never runs past it, not even inside its own `try_call`; a task that never waits runs to its end. The scope does not wait for the cancelled tasks.",
        "send" => "Sends a value into a channel. Blocks if the channel is bounded and full (backpressure). Runtime error on a closed channel (use `try_send` when the receiver may be gone).",
        // M190: las funciones ASOCIADAS (tabla ASSOC) también responden en `ray_doc`/hover — antes
        // `ray_doc "Channel.bounded"` negaba el símbolo y la única fuente era la tabla de REFERENCE.
        "Channel.new" => "Creates an unbounded channel: `send` never blocks. Annotate the element type (`let ch: Channel<int> = Channel.new();`).",
        "Channel.bounded" => "Creates a bounded channel with capacity `cap`: `send` blocks while the queue is full (backpressure); `cap = 0` is a synchronous rendezvous. `close` wakes blocked senders (their `send` fails) and receivers (`recv` yields `None`).",
        "Map.new" => "Creates an empty Map. Annotate the key/value types (`let m: Map<string, int> = Map.new();`).",
        "recv" => "Receives from a channel: blocks while it is empty and open; returns `None` once it is closed and drained.",
        "select" => "Blocks until one of the channels in the array is ready to receive and returns its index (lowest ready index; deterministic). Follow with `recv(chs[i])`.",
        "try_send" => "Sends into a channel WITHOUT blocking: `true` if the value was delivered or queued, `false` if the channel is closed or full. Never fails: the non-panicking counterpart of `send` for producers whose consumer may be gone.",
        "try_recv" => "Receives from a channel WITHOUT blocking: `Received.Got(v)` if a value was ready, `Received.Empty` if the channel is open but empty, `Received.Closed` if it is closed and drained.",
        "signals" => "Returns the process's OS-signal channel (SIGTERM=15, SIGINT=2, SIGWINCH=28 arrive as ints) for graceful shutdown and terminal-resize handling. SIGHUP, SIGQUIT and SIGUSR1/2 keep their OS default unless you ask for them with `process.listen_signal` (std/process). A singleton; composes with `recv`/`select`. Unix only (VM and native binary).",
        "close" => "For a channel: closes it (pending values can still be received; `recv` then yields `None`; a sender blocked on a full channel wakes up and its `send` fails). Idempotent. For a file handle: closes the file. For a socket from `std/net` (a TCP or TLS connection, a listener): closes it (there is no `net.close`). For a window handle from `ui.open` (std/ui): closes the window (the event loop reports `closed`; there is no `ui.close`). For an audio input from `audio.open_input` (std/audio): stops recording (a later `audio.read` on it is an invalid handle). For an audio output from `audio.open` (std/audio): ends the output WITHOUT blocking — what is already queued (up to the latency hint) still plays, ending with a short fade-out (`audio.drain` waits for it; `audio.flush` discards it without closing). To jump or pause without overlap, keep the output open and `flush`.",
        // --- I/O ---
        "__exists" => "Whether a file or directory exists at the given path.",
        "__local_port" => "Returns the local port a listener socket is bound to (useful with port 0 = OS-assigned).",
        _ => return None,
    })
}

/// Añade `contents` al final del archivo `path` (lo crea si no existe). Helper compartido por ambos
/// motores para el primitivo `__append_file` (M11.4b); la *impl* de ejecución no es metadato, pero
/// es idéntica en los dos motores, así que vive aquí para no duplicarse.
pub fn append_to_file(path: &str, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(contents.as_bytes())
}

/// M67: gemelo binario de `append_to_file` (primitivo `__append_file_bytes`).
pub fn append_bytes_to_file(path: &str, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(data)
}

/// M265: la ruta canónica como texto. Windows: `canonicalize` devuelve la forma extendida
/// `\\?\C:\…`; se quita el prefijo para que compare con las rutas que escribe el programa.
/// M304: enlace simbólico `link` → `target` (byte-idéntico al `__ray_symlink_prim` del nativo).
pub fn symlink(target: &str, link: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        // rayzip #198: el kernel no traduce `/` en el destino de un enlace (sí en el resto de rutas):
        // `sub/a.txt` daba un enlace que no se podía seguir (os error 123).
        let target = &target.replace('/', "\\");
        let is_dir = std::path::Path::new(link)
            .parent()
            .map(|d| d.join(target))
            .filter(|p| p.is_dir())
            .is_some()
            || std::path::Path::new(target).is_dir();
        if is_dir { std::os::windows::fs::symlink_dir(target, link) } else { std::os::windows::fs::symlink_file(target, link) }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Err(std::io::Error::other("symlink is not supported on this platform"))
    }
}

/// rayzip #194: fija la fecha de modificación de `path` (archivo o directorio) a `ms` epoch-ms UTC
/// (byte-idéntico al `__ray_set_mtime_prim` del nativo). La de acceso no se toca.
pub fn set_mtime(path: &str, ms: i64) -> std::io::Result<()> {
    let when = if ms >= 0 {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64)
    } else {
        std::time::UNIX_EPOCH - std::time::Duration::from_millis(ms.unsigned_abs())
    };
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES basta para SetFileTime; BACKUP_SEMANTICS deja abrir un directorio.
        std::fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(path)?
    };
    #[cfg(not(windows))]
    let f = std::fs::File::open(path)?;
    f.set_modified(when)
}

pub fn real_path_display(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().into_owned();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if cfg!(windows) => rest.to_string(),
        _ => s,
    }
}

/// M67: las operaciones de fs etiquetadas (mkdir/remove_dir/file_size/rename/copy_file), compartidas
/// por ambos motores. Devuelve el arreglo etiquetado ya montado (`["ok"(, dato)]`/`["err", msg]`) —
/// todas las cargas son strings, así cada motor solo lo convierte a su tipo de valor.
/// M216: crea `<temp_dir>/<prefix><pid>_<n>` (único por proceso y por llamada) y devuelve su ruta.
/// M354 (rayauth R33): el directorio se crea en EXCLUSIVA (`create_dir`, que falla si existe) y con un
/// sufijo aleatorio además del pid y el contador; si existe, se prueba otro nombre. Antes era
/// `create_dir_all` sobre `<prefix><pid>_<n>`: un proceso anterior con el MISMO pid (los pids se
/// reciclan) dejaba su directorio y el nuevo lo recibía con el contenido viejo.
pub fn make_temp_dir(prefix: &str) -> Result<String, String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let clean: String = prefix.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.').collect();
    for _ in 0..64 {
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let salt = temp_dir_salt();
        // La misma forma que `fs.temp_dir()` (sin separadores de más): lo que devuelve empieza por ella.
        let dir = std::env::temp_dir().components().collect::<std::path::PathBuf>().join(format!("{clean}{}_{n}_{salt:08x}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir.to_string_lossy().into_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("make_temp_dir: could not find a free name after 64 attempts".to_string())
}

/// 32 bits de sal para el nombre: del CSPRNG si el build lo trae, si no del reloj (lo que importa es
/// la EXCLUSIVIDAD del `create_dir`; la sal solo evita reintentos).
fn temp_dir_salt() -> u32 {
    let b = crypto_random_bytes(4);
    if b.len() == 4 {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0)
    }
}

/// ray-surf #532: la clase de un carácter, con las tablas Unicode de la std de Rust (las mismas
/// que emite el transpilador, así que VM y nativo coinciden). `digit` es ASCII a propósito: es lo
/// que pide quien valida un número o una etiqueta; un `kind` desconocido es `false`.
pub fn char_is(c: char, kind: &str) -> bool {
    match kind {
        "digit" => c.is_ascii_digit(),
        "alphabetic" => c.is_alphabetic(),
        "alphanumeric" => c.is_alphanumeric(),
        "whitespace" => c.is_whitespace(),
        "uppercase" => c.is_uppercase(),
        "lowercase" => c.is_lowercase(),
        _ => false,
    }
}

pub fn fs_tagged(op: crate::bytecode::FsOp, args: &[String]) -> Vec<String> {
    use crate::bytecode::FsOp;
    let r = match op {
        FsOp::Mkdir => std::fs::create_dir_all(&args[0]),
        // Solo directorios VACÍOS (el borrado recursivo es peligroso → a demanda).
        FsOp::RemoveDir => std::fs::remove_dir(&args[0]),
        // M216: el borrado recursivo, a demanda y con nombre propio (`fs.remove_all`).
        // ray-webos #539: también un archivo suelto o un enlace (sin seguirlo), como `rm -r`.
        FsOp::RemoveAll => match std::fs::symlink_metadata(&args[0]) {
            // Un enlace a carpeta es, en Windows, un directorio para el sistema: `remove_dir`.
            Ok(m) if !m.is_dir() => std::fs::remove_file(&args[0]).or_else(|e| if m.file_type().is_symlink() { std::fs::remove_dir(&args[0]) } else { Err(e) }),
            _ => std::fs::remove_dir_all(&args[0]),
        },
        // M216: el temporal del sistema, total (["ok", ruta]).
        // ray-giftcard #556: sin separador final (`$TMPDIR` de macOS e iOS y `%TEMP%` lo traen);
        // recorrer los componentes lo quita y deja intacta una raíz (`/`, `C:\`).
        FsOp::TempDir => {
            return vec!["ok".to_string(), std::env::temp_dir().components().collect::<std::path::PathBuf>().to_string_lossy().into_owned()];
        }
        // M216: un directorio temporal nuevo y ÚNICO — `<temp>/<prefix><pid>_<n>` con un contador
        // por proceso: dos ejecuciones en paralelo (o dos llamadas seguidas) no colisionan.
        FsOp::MakeTempDir => {
            return match make_temp_dir(&args[0]) {
                Ok(p) => vec!["ok".to_string(), p],
                Err(e) => vec!["err".to_string(), e],
            };
        }
        FsOp::Rename => std::fs::rename(&args[0], &args[1]),
        FsOp::CopyFile => std::fs::copy(&args[0], &args[1]).map(|_| ()),
        // M304: `symlink(target, link)`. En Windows el tipo del enlace se elige por el destino
        // (directorio → symlink_dir); un destino inexistente se enlaza como archivo.
        FsOp::Symlink => symlink(&args[0], &args[1]),
        // rayzip #195: ["ok", destino] — el texto del enlace, sin resolverlo (readlink).
        FsOp::ReadLink => {
            return match std::fs::read_link(&args[0]) {
                Ok(p) => vec!["ok".to_string(), p.to_string_lossy().into_owned()],
                Err(e) => vec!["err".to_string(), e.to_string()],
            };
        }
        FsOp::SetMtime => match args[1].parse::<i64>() {
            Ok(ms) => set_mtime(&args[0], ms),
            Err(_) => Err(std::io::Error::other("set_mtime: the time is not an integer")),
        },
        FsOp::CreateMode => match args[1].parse::<i64>() {
            Ok(mode) => create_with_mode(&args[0], mode),
            Err(_) => Err(std::io::Error::other("write_file_mode: the mode is not an integer")),
        },
        FsOp::MkdirMode => match args[1].parse::<i64>() {
            Ok(mode) => mkdir_with_mode(&args[0], mode),
            Err(_) => Err(std::io::Error::other("mkdir_mode: the mode is not an integer")),
        },
        // M265: ["ok", ruta_real] — `canonicalize` (symlinks seguidos, `.`/`..` resueltos; la ruta
        // debe existir). En Windows se quita el prefijo `\\?\` que añade el kernel para que la
        // ruta sea comparable con lo que el programa escribe.
        FsOp::RealPath => {
            return match std::fs::canonicalize(&args[0]) {
                Ok(p) => vec!["ok".to_string(), real_path_display(&p)],
                Err(e) => vec!["err".to_string(), e.to_string()],
            };
        }
        FsOp::FileSize => {
            // ["ok", tamaño] (como el handle de `__open`); un directorio no tiene tamaño de archivo.
            return match std::fs::metadata(&args[0]) {
                Ok(md) if md.is_file() => vec!["ok".to_string(), md.len().to_string()],
                Ok(_) => vec!["err".to_string(), "no es un file".to_string()],
                Err(e) => vec!["err".to_string(), e.to_string()],
            };
        }
        FsOp::Stat => {
            // ["ok", kind, mode, size, mtime_ms] — metadatos SIN seguir symlinks (lstat): un
            // symlink se DETECTA (kind "symlink") en vez de seguirse a ciegas; los helpers
            // totales (is_dir/is_file/mtime) siguen resolviendo, como siempre. mode = los 12
            // bits de permiso en decimal (0o600 = 384; raylang aún no tiene literales octales).
            return match std::fs::symlink_metadata(&args[0]) {
                Ok(md) => {
                    let ft = md.file_type();
                    let kind = if ft.is_symlink() {
                        "symlink"
                    } else if ft.is_dir() {
                        "dir"
                    } else if ft.is_file() {
                        "file"
                    } else {
                        "other"
                    };
                    #[cfg(unix)]
                    let mode = {
                        use std::os::unix::fs::PermissionsExt;
                        (md.permissions().mode() & 0o7777) as u64
                    };
                    #[cfg(not(unix))]
                    let mode = 0u64;
                    let mtime = match md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
                        Some(d) => d.as_millis().to_string(),
                        None => "0".to_string(),
                    };
                    vec!["ok".to_string(), kind.to_string(), mode.to_string(), md.len().to_string(), mtime]
                }
                Err(e) => vec!["err".to_string(), e.to_string()],
            };
        }
        FsOp::Mtime => {
            // ["ok", epoch_ms] — la última modificación en la MONEDA del tiempo (epoch-ms UTC,
            // como `now()`). Vale para archivos y directorios.
            return match std::fs::metadata(&args[0]).and_then(|md| md.modified()) {
                Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
                    Ok(d) => vec!["ok".to_string(), d.as_millis().to_string()],
                    Err(_) => vec!["err".to_string(), "mtime before epoch".to_string()],
                },
                Err(e) => vec!["err".to_string(), e.to_string()],
            };
        }
    };
    match r {
        Ok(()) => vec!["ok".to_string()],
        Err(e) => vec!["err".to_string(), e.to_string()],
    }
}

/// M67: los tests totales de fs (`is_dir`/`is_file`), compartidos por ambos motores.
pub fn fs_test(t: crate::bytecode::FsTest, path: &str) -> bool {
    use crate::bytecode::FsTest;
    let p = std::path::Path::new(path);
    match t {
        FsTest::IsDir => p.is_dir(),
        FsTest::IsFile => p.is_file(),
    }
}

/// Índice de **carácter** de la primera ocurrencia de `sub` en `s` (M11.7a). Por carácter (no por
/// byte), consistente con `len`/`chars`/`s[i]`. `sub` vacío → `Some(0)`. Helper compartido por ambos
/// motores (`__index_of`).
pub fn char_index_of(s: &str, sub: &str) -> Option<usize> {
    // M431: aguja de UN byte (`":"`, `","`, `"\n"`…) — `str::find(&str)` construye el buscador two-way
    // (`StrSearcher::new`) en cada llamada, lo más caliente del perfil de jsondeserialize; un barrido
    // por bytes gana incluso a `find(char)` (memchr) en líneas cortas, y en cadenas largas memchr
    // (`find(char)`) gana al barrido escalar, así que el tramo decide (`byte_find`). El índice de
    // carácter es el de byte si el PREFIJO es ASCII (solo se mira ese tramo, no toda la cadena).
    if sub.len() == 1 {
        return byte_find(s, sub.as_bytes()[0]).map(|i| char_index_at(s, i));
    }
    // D1 (bench políglota, jsondeserialize): fast-path ASCII — índice de byte == índice de carácter,
    // y `str::find` va acelerado con memchr; el camino general materializaba DOS `Vec<char>` por
    // llamada (medido: VM −14% en jsondeserialize). El caso no-ASCII sigue por el camino por carácter.
    if s.is_ascii() {
        return s.find(sub);
    }
    let chars: Vec<char> = s.chars().collect();
    let sub: Vec<char> = sub.chars().collect();
    if sub.is_empty() {
        return Some(0);
    }
    if sub.len() > chars.len() {
        return None;
    }
    (0..=chars.len() - sub.len()).find(|&i| chars[i..i + sub.len()] == sub[..])
}

/// M458 (pepa #418): los idiomas preferidos del sistema (`std/locale`). La implementación vive en
/// `ray-runtime/src/locale.rs`; en wasm32 el crate no se enlaza y el archivo entra como módulo
/// propio (allí no hay sistema que consultar: lista vacía, o `RAY_LANGUAGES`).
#[cfg(not(target_arch = "wasm32"))]
pub fn preferred_languages() -> Vec<String> {
    ray_runtime::locale::preferred_languages()
}
#[cfg(target_arch = "wasm32")]
#[path = "../crates/ray-runtime/src/locale.rs"]
#[allow(dead_code)]
mod locale_impl;
#[cfg(target_arch = "wasm32")]
pub fn preferred_languages() -> Vec<String> {
    locale_impl::preferred_languages()
}

/// raysql #299: formateo de un float con modo y precisión (`e` | `f` | `g` | `shortest`); la
/// implementación vive en `ray-runtime/src/float_fmt.rs`, la misma que pega el transpilador en el
/// runtime nativo (una sola fuente, byte-idéntica en los tres motores).
#[cfg(not(target_arch = "wasm32"))]
pub fn format_float(f: f64, mode: &str, precision: i64) -> Result<String, String> {
    ray_runtime::float_fmt::format_float(f, mode, precision)
}
#[cfg(target_arch = "wasm32")]
#[path = "../crates/ray-runtime/src/float_fmt.rs"]
mod float_fmt_impl;
#[cfg(target_arch = "wasm32")]
pub fn format_float(f: f64, mode: &str, precision: i64) -> Result<String, String> {
    float_fmt_impl::format_float(f, mode, precision)
}

/// rayblob #282: MD5 de una pasada (16 octetos). La implementación vive en `ray-runtime` (Rust
/// puro, sin ring); el build wasm32 del playground, que no enlaza ese crate, incluye el MISMO
/// archivo por `#[path]`.
#[cfg(not(target_arch = "wasm32"))]
pub fn md5(data: &[u8]) -> Vec<u8> {
    ray_runtime::md5::digest(data).to_vec()
}
#[cfg(target_arch = "wasm32")]
#[path = "../crates/ray-runtime/src/md5.rs"]
mod md5_impl;
#[cfg(target_arch = "wasm32")]
pub fn md5(data: &[u8]) -> Vec<u8> {
    md5_impl::digest(data).to_vec()
}

/// Hasta esta longitud, buscar UN byte por barrido escalar gana a memchr (sin su arranque); por
/// encima, memchr (`str::find(char)`/`rfind(char)`, SIMD) gana al barrido. Un byte suelto en un `&str`
/// válido es siempre ASCII, así que `b as char` es exacto. (Revisión de #600: el barrido solo no
/// escalaba en un `index_of(text, "\n")` sobre cientos de MB.)
const BYTE_SWEEP_MAX: usize = 128;

/// Primera posición (en bytes) del byte ASCII `c` en `hay` (ver `BYTE_SWEEP_MAX`).
#[inline]
pub fn byte_find(hay: &str, c: u8) -> Option<usize> {
    if hay.len() <= BYTE_SWEEP_MAX { hay.as_bytes().iter().position(|&b| b == c) } else { hay.find(c as char) }
}

/// Última posición (en bytes) del byte ASCII `c` en `hay` (ver `BYTE_SWEEP_MAX`).
#[inline]
pub fn byte_rfind(hay: &str, c: u8) -> Option<usize> {
    if hay.len() <= BYTE_SWEEP_MAX { hay.as_bytes().iter().rposition(|&b| b == c) } else { hay.rfind(c as char) }
}

/// Índice de carácter del byte `i` de `s` (que debe caer en un límite de carácter): `i` si el prefijo
/// es ASCII, si no cuenta los caracteres del prefijo.
#[inline]
fn char_index_at(s: &str, i: usize) -> usize {
    if s.as_bytes()[..i].is_ascii() { i } else { s[..i].chars().count() }
}

/// M431: índice de **carácter** de la ÚLTIMA ocurrencia de `sub` en `s`; `sub` vacío → `Some(len)`
/// (lo que daba el prelude). Fast-path ASCII por `rfind` (memrchr); el caso no-ASCII va por carácter.
/// Helper compartido por ambos motores (`__last_index_of`).
pub fn char_last_index_of(s: &str, sub: &str) -> Option<usize> {
    if sub.len() == 1 {
        return byte_rfind(s, sub.as_bytes()[0]).map(|i| char_index_at(s, i));
    }
    if s.is_ascii() {
        return s.rfind(sub);
    }
    let chars: Vec<char> = s.chars().collect();
    let sub: Vec<char> = sub.chars().collect();
    if sub.is_empty() {
        return Some(chars.len());
    }
    if sub.len() > chars.len() {
        return None;
    }
    (0..=chars.len() - sub.len()).rev().find(|&i| chars[i..i + sub.len()] == sub[..])
}

/// Subcadena `[i, j)` por índice de **carácter**, con *clamp* al rango válido (M11.7a): así nunca
/// falla en runtime (un `i`/`j` fuera de rango se recorta; `i > j` → `""`). Helper compartido.
/// M233: el tramo `[i, j)` por CARÁCTER como préstamo cuando el string es ASCII (byte = carácter);
/// `None` si no es ASCII (el llamador cae a `substring_chars`). Mismo clamp que aquella.
pub fn substring_ascii(s: &str, i: i64, j: i64) -> Option<&str> {
    // rayreq #261: basta con que el PREFIJO hasta `j` sea ASCII (ahí carácter = octeto); antes se
    // comprobaba el string entero en cada llamada, O(n) aunque el tramo estuviera al principio.
    let n = s.len() as i64;
    let lo = i.clamp(0, n);
    let hi = j.clamp(lo, n);
    if !s.as_bytes()[..hi as usize].is_ascii() {
        return None;
    }
    Some(&s[lo as usize..hi as usize])
}

/// rayreq #261: el tramo `[i, j)` (con clamp, como `substring`) de una secuencia de `n` caracteres.
pub fn clamp_char_range(n: usize, i: i64, j: i64) -> (usize, usize) {
    let n = n as i64;
    let lo = i.clamp(0, n);
    let hi = j.clamp(lo, n);
    (lo as usize, hi as usize)
}

/// M394 (rayplay #160): el tramo `[i, j)` por CARÁCTER como PRÉSTAMO sea o no ASCII. Antes el camino
/// no-ASCII materializaba el `Vec<char>` del string ENTERO (4 B/carácter) y recogía otro `String`
/// (~6 B/carácter sobre 78 MB: +474 MB y 137 ms por llamada); ahora recorre `char_indices` hasta `j`
/// y devuelve el corte del propio string, que el llamador copia una sola vez. Mismo clamp.
pub fn substring_slice(s: &str, i: i64, j: i64) -> &str {
    if let Some(ascii) = substring_ascii(s, i, j) {
        return ascii;
    }
    let lo = i.max(0) as usize;
    let hi = j.max(0).max(lo as i64) as usize; // hi >= lo → rango vacío si i > j
    let mut start = s.len();
    let mut end = s.len();
    for (k, (at, _)) in s.char_indices().enumerate() {
        if k == lo {
            start = at;
        }
        if k == hi {
            end = at;
            break;
        }
    }
    &s[start..end]
}

pub fn substring_chars(s: &str, i: i64, j: i64) -> String {
    substring_slice(s, i, j).to_string()
}

/// Sub-secuencia `[i, j)` de `bytes` por índice de **octeto**, con *clamp* al rango válido (M19.2): el
/// análogo de `substring_chars` para datos binarios → nunca falla en runtime. Helper compartido por
/// ambos motores (`sub_bytes`). Es lo que permite cortar cabeceras (texto) de cuerpo (binario) en HTTP.
/// M245: índice de octeto de la primera ocurrencia de `needle` en `b` (`Some(0)` si la aguja es
/// vacía), sin asignar. Compartido por los tres motores (el nativo la emite en línea con la misma
/// semántica).
pub fn bytes_index_of(b: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > b.len() {
        return None;
    }
    let first = needle[0];
    let last = b.len() - needle.len();
    let mut i = 0;
    while i <= last {
        match b[i..=last].iter().position(|&x| x == first) {
            Some(k) => {
                let at = i + k;
                if &b[at..at + needle.len()] == needle {
                    return Some(at);
                }
                i = at + 1;
            }
            None => return None,
        }
    }
    None
}

pub fn sub_bytes_octets(b: &[u8], i: i64, j: i64) -> Vec<u8> {
    octet_range(b, i, j).to_vec()
}

/// M395: el tramo `[i, j)` de `b` por octeto como PRÉSTAMO, con el clamp de `sub_bytes` (`i`/`j` fuera
/// de rango se recortan; `i > j` → vacío). Lo que `base64_decode_bytes` decodifica sin copiar.
pub fn octet_range(b: &[u8], i: i64, j: i64) -> &[u8] {
    let n = b.len() as i64;
    let lo = i.clamp(0, n);
    let hi = j.clamp(lo, n); // hi >= lo → rango vacío si i > j
    &b[lo as usize..hi as usize]
}

/// M395 (raykv #162): concatena trozos de bytes en UNA reserva del total (lineal). Helper compartido
/// por la VM y el intérprete (`bytes_concat`); el nativo emite el mismo bucle en línea.
pub fn concat_bytes<'a>(parts: impl Iterator<Item = &'a [u8]> + Clone) -> Vec<u8> {
    let total: usize = parts.clone().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(total);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

/// M395: `__base64_decode_bytes` — el `[bytes]` etiquetado (`ok`/`err`) de decodificar el tramo
/// `[from, to)` de `data`, compartido por VM e intérprete.
pub fn base64_decode_range_tagged(data: &[u8], from: i64, to: i64, url: bool) -> Vec<Vec<u8>> {
    match b64::decode_bytes(octet_range(data, from, to), url) {
        Ok(d) => vec![b"ok".to_vec(), d],
        Err(e) => vec![b"err".to_vec(), e.into_bytes()],
    }
}

// --- Cripto de PRODUCCIÓN vía `ring` (M43) ---
//
// Hashes de tiempo constante y auditados. A diferencia de las implementaciones en raylang puro
// (`examples/web/sha256.ray`, etc.), que se conservan como DEMOSTRACIÓN DEL LENGUAJE, estas son las que
// usa el código de producción (el paquete `net`): un hash sobre la VM interpretada no puede garantizar
// resistencia a canales laterales de temporización, requisito para tocar secretos reales. Helpers
// compartidos por ambos motores → la salida es idéntica (`ring` es determinista) y el oráculo se mantiene.

// M44a — En `wasm32` (el playground web) NO hay `ring` → la cripto no está disponible: el playground
// embarca solo el lenguaje NÚCLEO. Cada función se cfg-parte en su versión nativa (con `ring`) y un stub
// de wasm inofensivo (vacío/`None`/`false`); el *gating por checker* (M44a-4) hará que un programa que use
// cripto/red dé un error de compilación claro en el playground, así que estos stubs no se alcanzan.

/// M68.2: `n` octetos **criptográficamente seguros** (`ring::rand::SystemRandom`, el CSPRNG
/// del SO). Para tokens/salts/nonces — el SplitMix64 de `std/random` se siembra del reloj y
/// es predecible. `n <= 0` → vacío (total).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn crypto_random_bytes(n: i64) -> Vec<u8> { ray_runtime::crypto::crypto_random_bytes(n) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn crypto_random_bytes(_n: i64) -> Vec<u8> { Vec::new() }

/// SHA-256 (32 octetos). El caballo de batalla de HMAC/JWT/firmas.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn sha256(data: &[u8]) -> Vec<u8> { ray_runtime::crypto::sha256(data) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn sha256(_data: &[u8]) -> Vec<u8> { Vec::new() }

/// SHA-512 (64 octetos).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn sha512(data: &[u8]) -> Vec<u8> { ray_runtime::crypto::sha512(data) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn sha512(_data: &[u8]) -> Vec<u8> { Vec::new() }

/// SHA-1 (20 octetos). `ring` lo nombra `..._FOR_LEGACY_USE_ONLY`: roto para seguridad, se expone SOLO
/// para protocolos que aún lo exigen por diseño (p. ej. el accept-key de WebSocket, RFC 6455).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn sha1(data: &[u8]) -> Vec<u8> { ray_runtime::crypto::sha1(data) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn sha1(_data: &[u8]) -> Vec<u8> { Vec::new() }

/// HMAC-SHA256 (32 octetos): MAC con clave, la base de JWT (HS256), SigV4 y muchos esquemas de auth.
/// La verificación honesta se hace **recomputando** el MAC y comparando en tiempo constante — pero eso es
/// responsabilidad de quien compara; aquí solo se produce la etiqueta.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> { ray_runtime::crypto::hmac_sha256(key, msg) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn hmac_sha256(_key: &[u8], _msg: &[u8]) -> Vec<u8> { Vec::new() }
/// M347 (rayauth R3): HMAC con el hash elegido por nombre (`sha1`/`sha256`/`sha384`/`sha512`).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn hmac(alg: &str, key: &[u8], msg: &[u8]) -> Option<Vec<u8>> { ray_runtime::crypto::hmac(alg, key, msg) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn hmac(_alg: &str, _key: &[u8], _msg: &[u8]) -> Option<Vec<u8>> { None }

// --- Ed25519 (firma de curva elíptica, M43.3) ---
//
// La semilla privada es de **exactamente 32 octetos**; `ring` falla si no. Devolvemos `Option` (→ el
// primitivo etiqueta `[]`/`[valor]` y el prelude lo envuelve): un tamaño de semilla malo es un dato
// inválido, no un ICE. `verify` es **total** (nunca falla; da `false` ante clave/firma inválidas).

/// Clave pública (32 octetos) derivada de una semilla de 32 octetos. `None` si la semilla no mide 32.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn ed25519_public_key(seed: &[u8]) -> Option<Vec<u8>> { ray_runtime::crypto::ed25519_public_key(seed) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn ed25519_public_key(_seed: &[u8]) -> Option<Vec<u8>> { None }

/// Firma (64 octetos) de `msg` con la semilla de 32 octetos. `None` si la semilla no mide 32. Ed25519 es
/// **determinista** (RFC 8032: el nonce se deriva por hash) → misma entrada, misma firma → el oráculo vale.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn ed25519_sign(seed: &[u8], msg: &[u8]) -> Option<Vec<u8>> { ray_runtime::crypto::ed25519_sign(seed, msg) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn ed25519_sign(_seed: &[u8], _msg: &[u8]) -> Option<Vec<u8>> { None }

/// Verifica que `sig` es una firma de `msg` bajo `pubkey`. Total: `false` ante cualquier entrada inválida.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn ed25519_verify(pubkey: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    ray_runtime::crypto::ed25519_verify(pubkey, msg, sig)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn ed25519_verify(_pubkey: &[u8], _msg: &[u8], _sig: &[u8]) -> bool { false }

// --- ChaCha20-Poly1305 AEAD (cifrado autenticado, M43.4) ---
//
// La clave son 32 octetos y el nonce 12; `ring` falla si no. `seal` devuelve `texto_cifrado || etiqueta`
// (la etiqueta de 16 octetos va anexada); `open` la verifica y devuelve el texto plano, o `None` si la
// autenticación falla (dato manipulado) o los tamaños no cuadran. Ambos `Option` → primitivo `[bytes]`
// etiquetado + envoltorio en el prelude. Usamos `LessSafeKey` porque el nonce lo aporta quien llama (la
// API "segura" de `ring` gestiona el nonce por secuencia; aquí el primitivo es de más bajo nivel).

/// Cifra y autentica `plaintext` con `key` (32) y `nonce` (12), ligando `aad` (datos autenticados no
/// cifrados). Devuelve `texto_cifrado || etiqueta(16)`; `None` si `key`/`nonce` no miden lo debido.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn chacha20poly1305_seal(key: &[u8], nonce: &[u8], aad: &[u8], plaintext: &[u8]) -> Option<Vec<u8>> {
    ray_runtime::crypto::chacha20poly1305_seal(key, nonce, aad, plaintext)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn chacha20poly1305_seal(_key: &[u8], _nonce: &[u8], _aad: &[u8], _plaintext: &[u8]) -> Option<Vec<u8>> { None }

/// Descifra y verifica `ciphertext_and_tag` (`texto_cifrado || etiqueta`) con `key`/`nonce`/`aad`. Devuelve
/// el texto plano, o `None` si la autenticación falla (manipulación) o los tamaños no cuadran.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn chacha20poly1305_open(key: &[u8], nonce: &[u8], aad: &[u8], ciphertext_and_tag: &[u8]) -> Option<Vec<u8>> {
    ray_runtime::crypto::chacha20poly1305_open(key, nonce, aad, ciphertext_and_tag)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn chacha20poly1305_open(_key: &[u8], _nonce: &[u8], _aad: &[u8], _ciphertext_and_tag: &[u8]) -> Option<Vec<u8>> { None }

// --- Acuerdo de claves X25519 + HKDF (M114) ---
//
// La privada son **exactamente 32 octetos**, como la semilla de Ed25519 → misma forma (`Option`, primitivo
// `[bytes]` etiquetado, envoltorio en std/crypto). Detrás va `x25519-dalek` y no `ring`: ring solo entrega
// claves EFÍMERAS (sin constructor desde octetos), y aquí hacen falta clave persistible y determinismo.

/// Clave pública X25519 (32 octetos) desde una privada de 32. `None` si no mide 32.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn x25519_public_key(secret: &[u8]) -> Option<Vec<u8>> { ray_runtime::crypto::x25519_public_key(secret) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn x25519_public_key(_secret: &[u8]) -> Option<Vec<u8>> { None }

/// Secreto compartido X25519 (32 octetos). `None` si un tamaño no es 32 o si el resultado no es
/// contributorio (pública de orden pequeño → salida toda-ceros). Es el secreto DH CRUDO: pasa por HKDF.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn x25519_shared_secret(secret: &[u8], peer_public: &[u8]) -> Option<Vec<u8>> {
    ray_runtime::crypto::x25519_shared_secret(secret, peer_public)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn x25519_shared_secret(_secret: &[u8], _peer_public: &[u8]) -> Option<Vec<u8>> { None }

/// HKDF-SHA256 (RFC 5869): `len` octetos derivados de `ikm`, ligando `salt` e `info`. `None` fuera de
/// `1..=8160`. Es lo que convierte un secreto DH en claves usables — y lo que las SEPARA por `info`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8], len: i64) -> Option<Vec<u8>> {
    ray_runtime::crypto::hkdf_sha256(salt, ikm, info, len)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn hkdf_sha256(_salt: &[u8], _ikm: &[u8], _info: &[u8], _len: i64) -> Option<Vec<u8>> { None }

/// PBKDF2-HMAC-SHA256 (RFC 8018, M290): derivación LENTA para contraseñas. `None` con `iterations`
/// fuera de `1..=u32::MAX` o `len` fuera de `1..=1024`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: i64, len: i64) -> Option<Vec<u8>> {
    ray_runtime::crypto::pbkdf2_hmac_sha256(password, salt, iterations, len)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn pbkdf2_hmac_sha256(_password: &[u8], _salt: &[u8], _iterations: i64, _len: i64) -> Option<Vec<u8>> { None }

/// Compara dos `bytes` en tiempo constante. Total: `false` ante longitudes distintas.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool { ray_runtime::crypto::constant_time_eq(a, b) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn constant_time_eq(_a: &[u8], _b: &[u8]) -> bool { false }

// --- I/O con buffering: registro de archivos abiertos (M11.8) ---
//
// Un handle de archivo es un `int`: NO hay un nuevo tipo de valor ni se toca el GC. Los archivos
// abiertos viven en un almacén de **proceso** del host (como el de `args`), compartido por ambos
// motores. La lectura es **bufferizada** (`BufReader`), que es el grano fino del *streaming*: abrir
// una vez y leer/escribir por partes sin recargar todo el archivo.

/// Un recurso abierto: un archivo (lectura bufferizada o escritura) o un socket TCP (M15.2). Los
/// sockets reusan **el mismo registro** que los archivos para que `close(h)` (que solo quita del
/// mapa) cierre cualquiera de los dos sin saber de cuál se trata.
enum OpenHandle {
    Reader(std::io::BufReader<std::fs::File>),
    Writer(std::fs::File),
    Tcp(std::net::TcpStream),
    Listener(std::net::TcpListener),
    /// M19.4: una conexión TLS (cliente o servidor, rustls). Guarda la sesión + el socket juntos (la
    /// sesión es una máquina de estados mutable que no se puede clonar, a diferencia de `Tcp`). El
    /// intérprete la usa bloqueante (`rustls::Stream`); la VM, no bloqueante con cesión (M19.4b).
    /// M44a: no existe en `wasm32` (sin `rustls`) → el playground web no tiene TLS.
    #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
    Tls(Box<TlsConn>),
    /// M20.8: un socket UDP (sin conexión). Se enlaza con `udp_bind` y se usa con `udp_send_to`/
    /// `udp_recv_from` (cada datagrama lleva su remitente). En el mismo registro de handles.
    Udp(std::net::UdpSocket),
    /// M53.3: una conexión SQLite embebida (rusqlite). En el mismo registro: `close(h)` la quita del
    /// mapa y el `Drop` de `Connection` cierra la base (statements ya finalizados: nunca escapan del
    /// helper). No existe en `wasm32` (rusqlite compila C) ni sin la feature `sqlite` (M89: build slim).
    #[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
    // `None` mientras una consulta la tiene prestada, fuera del registro (ray-sublime #582).
    Sqlite(Option<ray_runtime::sqlite::Conn>),
    /// M100 v2: el extremo de LECTURA de un pipe de un proceso hijo, ya NO-bloqueante. Las bombas de
    /// `std/process` lo leen con `__socket_read_bytes`: el WouldBlock aparca la fibra en el poller
    /// exactamente como un socket (el `IoParked` de la VM es fd+deadline, nada socket-específico).
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    Pipe(std::fs::File),
    /// M100 v3: el extremo de ESCRITURA del stdin de un hijo VIVO (no-bloqueante), de
    /// `Cmd.stdin_pipe()`. Se escribe con `__proc_write` —que reusa el camino de escritura parcial
    /// de los sockets, así un pipe lleno APARCA la fibra por interés de escritura en vez de girar—
    /// y `close(h)` lo cierra: ese cierre ES el EOF que ve el hijo.
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    PipeW(std::fs::File),
    /// M100 v2: un proceso hijo lanzado con `__proc_spawn`. Vive en el registro (no un pid crudo en
    /// el borde) para que `try_wait`/`kill` operen sobre el `Child` real — sin carreras de reuso de
    /// pid. `close(h)` lo quita del mapa SIN matar ni cosechar (el `Drop` de `Child` no hace nada);
    /// la cosecha es de `__proc_try_wait` y la estructura la pone `std/process` (bombas + wait).
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    Child(ray_runtime::process::ChildProc),
    /// M237: el maestro de un pseudo-terminal (`Cmd.pty(cols, rows)`), para `resize`. `close(h)`
    /// suelta ese dup; el hijo ve el HUP cuando se sueltan también los pipes de lectura/escritura.
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    Pty(ray_runtime::process::Pty),
    /// M115.4: un watch de filesystem vivo (eventos de kernel vía notify, ray-runtime). En el
    /// registro común: `close(h)` lo quita y el `Drop` del watcher detiene sus hilos. La fibra
    /// aparca por el fd de su self-pipe (`FsWatcher::fd`), como un socket.
    #[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
    Watch(ray_runtime::watch::FsWatcher),
    /// M146: una ventana de `std/ui` (el id del registro de ray-runtime). `close(h)` la quita del
    /// mapa y el `Drop` del newtype cierra la ventana — SIEMPRE con despacho asíncrono al hilo
    /// principal (el Drop puede correr en cualquier hilo, p. ej. `close_all_handles` del runner).
    #[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
    Window(UiWindow),
}

/// El id de una ventana viva de `ray_runtime::ui`, con cierre en el `Drop` (ver la variante).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub struct UiWindow(i64);

#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
impl Drop for UiWindow {
    fn drop(&mut self) {
        ray_runtime::ui::close_window(self.0);
    }
}

/// Una conexión TLS: la sesión rustls (cliente **o** servidor, vía el enum unificado `Connection`) +
/// su socket TCP subyacente. M44a: solo en targets no-wasm (usa `rustls`).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
struct TlsConn {
    conn: rustls::Connection,
    sock: std::net::TcpStream,
}

// --- M296: dominios de handles (IDEAS §96 #8, §95 P1) ---
// Cada handle se etiqueta con el DOMINIO del actor que lo creó. `spawn` hereda el dominio del padre
// (así el webserver sigue repartiendo conexiones a fibras hijas); `spawn_isolated` estrena uno. Un
// handle de otro dominio se comporta EXACTAMENTE como uno cerrado ("invalid handle") en todos los
// sitios de acceso, sin tocarlos: el mapa del registro es este tipo, que consulta el dominio actual
// (thread-local que el scheduler de la VM fija al conmutar fibras; el intérprete, sin fibras, vive
// en el dominio 0). `drain` ignora dominios: es el cierre total al salir.
thread_local! {
    static CURRENT_DOMAIN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
static NEXT_DOMAIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// El dominio de handles del actor que corre en este hilo (0 = el principal / sin fibras).
pub fn current_domain() -> u64 {
    CURRENT_DOMAIN.with(|d| d.get())
}

/// Fija el dominio del actor en curso (lo llama el scheduler de la VM al conmutar fibras).
pub fn set_current_domain(d: u64) {
    CURRENT_DOMAIN.with(|c| c.set(d));
}

/// Un dominio nuevo, nunca visto (para `spawn_isolated`).
pub fn fresh_domain() -> u64 {
    NEXT_DOMAIN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// El mapa de handles abiertos, filtrado por dominio: misma API que el `HashMap` que sustituye.
#[derive(Default)]
struct OpenHandles(std::collections::HashMap<i64, (u64, OpenHandle)>);

impl OpenHandles {
    fn get(&self, h: &i64) -> Option<&OpenHandle> {
        let d = current_domain();
        self.0.get(h).filter(|(owner, _)| *owner == d).map(|(_, v)| v)
    }
    fn get_mut(&mut self, h: &i64) -> Option<&mut OpenHandle> {
        let d = current_domain();
        self.0.get_mut(h).filter(|(owner, _)| *owner == d).map(|(_, v)| v)
    }
    fn insert(&mut self, h: i64, v: OpenHandle) -> Option<OpenHandle> {
        self.0.insert(h, (current_domain(), v)).map(|(_, old)| old)
    }
    fn remove(&mut self, h: &i64) -> Option<OpenHandle> {
        self.get(h)?; // solo si es del dominio actual
        self.0.remove(h).map(|(_, v)| v)
    }
    fn drain(&mut self) -> impl Iterator<Item = (i64, OpenHandle)> + '_ {
        self.0.drain().map(|(k, (_, v))| (k, v))
    }
}

/// El registro de archivos abiertos: un contador para los handles y el mapa handle → archivo.
struct FileRegistry {
    next: i64,
    open: OpenHandles,
}

fn registry() -> &'static std::sync::Mutex<FileRegistry> {
    static R: std::sync::OnceLock<std::sync::Mutex<FileRegistry>> = std::sync::OnceLock::new();
    R.get_or_init(|| std::sync::Mutex::new(FileRegistry { next: 1, open: OpenHandles::default() }))
}

/// Abre `path` en el modo dado (`"r"` lectura, `"w"` escritura/trunca, `"a"` añade) y devuelve un
/// handle (M11.8). Compartido por ambos motores (`__open`).
pub fn open_file(path: &str, mode: &str) -> Result<i64, String> {
    let handle = match mode {
        "r" => std::fs::File::open(path).map(|f| OpenHandle::Reader(std::io::BufReader::new(f))),
        "w" => std::fs::File::create(path).map(OpenHandle::Writer),
        "a" => std::fs::OpenOptions::new().create(true).append(true).open(path).map(OpenHandle::Writer),
        _ => return Err(format!("invalid open mode: '{}' (use \"r\", \"w\" or \"a\")", mode)),
    }
    .map_err(|e| e.to_string())?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, handle);
    Ok(id)
}

/// Lee la siguiente línea (sin el `\n`) del handle; `None` en EOF, error o handle no-lector (M11.8).
pub fn read_line_handle(h: i64) -> Option<String> {
    use std::io::BufRead;
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Reader(r)) => {
            let mut line = String::new();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => None,
                Ok(_) => Some(line.trim_end_matches(['\n', '\r']).to_string()),
            }
        }
        _ => None,
    }
}

/// M278: octetos que quedan por leer si el handle es un FICHERO REGULAR (tamaño − posición,
/// contando el búfer del `BufReader`); `None` para tuberías, dispositivos o si el SO no responde.
fn regular_file_remaining(r: &mut std::io::BufReader<std::fs::File>) -> Option<u64> {
    use std::io::Seek;
    let meta = r.get_ref().metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let pos = r.stream_position().ok()?;
    Some(meta.len().saturating_sub(pos))
}

/// M278: lee hasta llenar `n` octetos en `buf` (ya reservado) o hasta EOF; devuelve los leídos.
/// Como `take(n).read_to_end` pero sin realojos: la capacidad no se toca.
fn read_exact_or_eof(r: &mut impl std::io::Read, buf: &mut Vec<u8>, n: usize) -> std::io::Result<usize> {
    let start = buf.len();
    buf.resize(start + n, 0);
    let mut off = 0;
    while off < n {
        match r.read(&mut buf[start + off..start + n]) {
            Ok(0) => break,
            Ok(k) => off += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                buf.truncate(start);
                return Err(e);
            }
        }
    }
    buf.truncate(start + off);
    Ok(off)
}

/// M113: lee hasta `max` octetos del handle (lector) desde su posición actual. `Ok(Some(datos))`
/// —exactamente `max` salvo cerca del final—, `Ok(None)` en EOF, `Err` en error o handle
/// no-lector. Compartido por ambos motores (`__read_bytes_handle`). Se lee con `take` +
/// `read_to_end`: la memoria es lo LEÍDO (un `max` desorbitado no pre-reserva nada) y no hay
/// lecturas cortas de por medio (importa en protocolos de chunks de tamaño fijo).
pub fn read_bytes_handle(h: i64, max: i64) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    if max <= 0 {
        return Err("read_bytes expects max > 0".to_string());
    }
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Reader(r)) => {
            // M278 (raystream [18]/[19]): `Vec::new()` + `read_to_end` crecía DOBLANDO (512 KB de
            // capacidad para un trozo de 256 KB). Sobre un fichero regular se sabe cuánto queda:
            // se reserva EXACTAMENTE `min(max, restante)` y se lee hasta llenar o EOF. El contrato
            // ("memoria acotada por lo leído") se mantiene: un `max` desorbitado reserva lo que
            // queda del fichero, no `max`. Tuberías/dispositivos siguen por el camino de `take`.
            let exact = regular_file_remaining(r).map(|rem| rem.min(max as u64) as usize);
            let mut buf = match exact {
                Some(n) if n > 0 => Vec::with_capacity(n),
                _ => Vec::new(),
            };
            let result = match exact {
                Some(n) if n > 0 => read_exact_or_eof(r, &mut buf, n),
                _ => (&mut *r).take(max as u64).read_to_end(&mut buf),
            };
            match result {
                Ok(0) => Ok(None),
                Ok(_) => Ok(Some(buf)),
                Err(e) => Err(e.to_string()),
            }
        }
        Some(_) => Err("the handle is not a file open for reading".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

/// M113: mueve la posición del handle de archivo (lector o escritor) a `pos` octetos desde el
/// inicio; devuelve la nueva posición. En un lector con buffer, `seek` descarta el buffer
/// (semántica de `BufReader`). (`__seek_handle`.)
pub fn seek_handle(h: i64, pos: i64) -> Result<i64, String> {
    use std::io::Seek;
    if pos < 0 {
        return Err("seek expects pos >= 0".to_string());
    }
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Reader(r)) => {
            r.seek(std::io::SeekFrom::Start(pos as u64)).map(|p| p as i64).map_err(|e| e.to_string())
        }
        Some(OpenHandle::Writer(f)) => {
            f.seek(std::io::SeekFrom::Start(pos as u64)).map(|p| p as i64).map_err(|e| e.to_string())
        }
        Some(_) => Err("the handle is not a file".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

/// Escribe `s` en el handle; `Ok(nº de caracteres)` o `Err(mensaje)` (M11.8).
/// M107.1 (std/io): escribe a stdout SIN salto de línea, por el MISMO lock que `print` (orden
/// consistente al intercalarlos). stdout va line-buffered → sin '\n' los datos pueden quedarse en
/// el buffer hasta `stdout_flush` (o el fin del proceso). En wasm acumula en el buffer del playground.
pub fn stdout_write(s: &str) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::io::Write;
        std::io::stdout().lock().write_all(s.as_bytes()).map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        crate::wasm::push_stdout_raw(s);
        Ok(())
    }
}

/// M107.1 (std/io): como `stdout_write`, a stderr (sin buffer en Rust → visible al instante).
pub fn stderr_write(s: &str) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::io::Write;
        std::io::stderr().lock().write_all(s.as_bytes()).map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        crate::wasm::push_stdout_raw(s); // el playground muestra stdout y stderr juntos
        Ok(())
    }
}

/// M107.1 (std/io): bytes crudos a stdout (secuencias de escape de terminal, salida binaria).
pub fn stdout_write_bytes(b: &[u8]) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::io::Write;
        std::io::stdout().lock().write_all(b).map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        crate::wasm::push_stdout_raw(&String::from_utf8_lossy(b));
        Ok(())
    }
}

/// M107.1 (std/io): vacía el buffer de stdout.
pub fn stdout_flush() -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::io::Write;
        std::io::stdout().lock().flush().map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    Ok(())
}

pub fn write_handle(h: i64, s: &str) -> Result<usize, String> {
    use std::io::Write;
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Writer(f)) => f.write_all(s.as_bytes()).map(|_| s.chars().count()).map_err(|e| e.to_string()),
        Some(OpenHandle::Reader(_)) => Err("the handle is open for reading, not writing".to_string()),
        Some(OpenHandle::Tcp(_)) => Err("the handle is a socket; use socket_write".to_string()),
        Some(OpenHandle::Listener(_)) => Err("the handle is a listening socket, not writable".to_string()),
        #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
        Some(OpenHandle::Tls(_)) => Err("the handle is a TLS connection; use socket_write".to_string()),
        Some(OpenHandle::Udp(_)) => Err("the handle is a UDP socket; use udp_send_to".to_string()),
        #[cfg(not(target_arch = "wasm32"))]
        #[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
        Some(OpenHandle::Sqlite(_)) => Err("the handle is a SQLite connection; use db/sqlite".to_string()),
        // M100 v2: los handles de proceso no son escribibles (el stdin de v2 sigue siendo
        // escribir-y-cerrar en el spawn; un stdin por canal sería v3).
        #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
        Some(OpenHandle::Pipe(_)) => Err("the handle is a child process pipe; read it with socket_read_bytes".to_string()),
        #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
        Some(OpenHandle::PipeW(_)) => Err("the handle is a child's stdin; write it with proc_write".to_string()),
        #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
        Some(OpenHandle::Child(_)) => Err("the handle is a child process; it is not writable".to_string()),
        #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
        Some(OpenHandle::Pty(_)) => Err("the handle is a pty; write its stdin handle with proc_write".to_string()),
        #[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
        Some(OpenHandle::Watch(_)) => Err("the handle is a filesystem watch; it is not writable".to_string()),
        #[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
        Some(OpenHandle::Window(_)) => Err("the handle is a ui window; it is not writable".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

/// Escribe octetos crudos en la posición actual del handle (M115.1). Gemelo binario de
/// `write_handle`; mismos mensajes que el helper nativo `__ray_write_bytes` (paridad).
pub fn write_bytes_handle(h: i64, data: &[u8]) -> Result<usize, String> {
    use std::io::Write;
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Writer(f)) => f.write_all(data).map(|_| data.len()).map_err(|e| e.to_string()),
        Some(OpenHandle::Reader(_)) => Err("the handle is open for reading, not writing".to_string()),
        Some(_) => Err("the handle is not a file open for writing".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

/// M326 (findings #104): en Apple la std de Rust implementa `File::sync_data` con `F_FULLFSYNC`,
/// igual que `sync_all` — así que M307 no abarataba nada (medido: 208 vs 210 ops/s). `fsync(2)` a
/// secas entrega los datos al disco sin forzar el vuelco de la caché de la unidad: lo que la doc de
/// `fs.sync_data` promete. En el resto de plataformas, el `sync_data` de la std (fdatasync).
pub fn fsync_data(f: &std::fs::File) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::unix::io::AsRawFd;
        unsafe extern "C" {
            fn fsync(fd: i32) -> i32;
        }
        // SAFETY: fd válido mientras `f` viva; fsync no toca memoria nuestra.
        if unsafe { fsync(f.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        f.sync_data()
    }
}

/// M307: `fdatasync` — los DATOS a disco sin el vuelco completo (`sync_data` del std: en Linux
/// fdatasync; en macOS fsync sin F_FULLFSYNC, que es lo que hace `sync_all` costar 4–5 ms en APFS).
pub fn sync_data_handle(h: i64) -> Result<(), String> {
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Writer(f)) => fsync_data(f).map_err(|e| e.to_string()),
        Some(OpenHandle::Reader(_)) => Err("the handle is open for reading, not writing".to_string()),
        Some(_) => Err("the handle is not a file open for writing".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

/// Vuelca los búferes y fuerza el archivo a almacenamiento estable — fsync (M115.1). Solo sobre
/// handles de escritura: es la pieza de durabilidad (WAL/AOF); en un lector no tiene sentido.
pub fn sync_handle(h: i64) -> Result<(), String> {
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Writer(f)) => f.sync_all().map_err(|e| e.to_string()),
        Some(OpenHandle::Reader(_)) => Err("the handle is open for reading, not writing".to_string()),
        Some(_) => Err("the handle is not a file open for writing".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

/// Cambia los bits de permiso del archivo — chmod, solo los 12 bits bajos (M115.3). En una
/// plataforma no-unix devuelve error (los permisos POSIX no existen ahí).
pub fn chmod_path(path: &str, mode: i64) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode((mode as u32) & 0o7777))
            .map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Err("chmod is not supported on this platform".to_string())
    }
}

/// ray-sublime #397: el pid del proceso en curso (`std/process` → `self_pid`). En wasm32 no hay
/// procesos (y `std::process::id` aborta allí): 0.
pub fn self_pid() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::process::id() as i64
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

/// raycert #382: deja `path` como un archivo VACÍO con exactamente los bits `mode` — lo crea ya
/// con ellos (`open(2)` con modo: nunca existe con permisos más abiertos) y, si existía, se los
/// fija antes de que nadie escriba el contenido. Byte-idéntico a `__ray_create_mode_prim` del
/// nativo. Fuera de Unix no hay bits de permiso: solo crea/trunca.
pub fn create_with_mode(path: &str, mode: i64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let bits = (mode as u32) & 0o7777;
        let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(bits).open(path)?;
        f.set_permissions(std::fs::Permissions::from_mode(bits))
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        std::fs::File::create(path).map(|_| ())
    }
}

/// raycert #382: `mkdir -p` donde cada carpeta que se CREA nace con los bits `mode` (menos la
/// umask, como `mkdir(2)`); una que ya existía conserva los suyos. Fuera de Unix, `mkdir -p`.
pub fn mkdir_with_mode(path: &str, mode: i64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode((mode as u32) & 0o7777).create(path)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        std::fs::create_dir_all(path)
    }
}

/// Intenta el candado consultivo EXCLUSIVO del archivo sin bloquear — flock (M115.2).
/// `Ok(true)` = adquirido; `Ok(false)` = lo tiene otra open file description (otro proceso u otro
/// handle de este mismo proceso). Consultivo: solo protege frente a procesos que también lo piden.
/// Un lock BLOQUEANTE queda fuera a propósito: bloquearía el hilo entero (todas las fibras).
pub fn try_lock_handle(h: i64) -> Result<bool, String> {
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Writer(f)) => try_lock_file(f),
        Some(OpenHandle::Reader(r)) => try_lock_file(r.get_ref()),
        Some(_) => Err("the handle is not a file".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

fn try_lock_file(f: &std::fs::File) -> Result<bool, String> {
    match f.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
    }
}

/// Suelta el candado consultivo del archivo (M115.2). Sin candado previo también es `Ok` (así se
/// comporta flock); `close(h)` lo suelta igualmente al morir la open file description.
pub fn unlock_handle(h: i64) -> Result<(), String> {
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Writer(f)) => f.unlock().map_err(|e| e.to_string()),
        Some(OpenHandle::Reader(r)) => r.get_ref().unlock().map_err(|e| e.to_string()),
        Some(_) => Err("the handle is not a file".to_string()),
        None => Err(format!("invalid file handle: {}", h)),
    }
}

// --- M115.4: watch de filesystem por eventos de kernel (feature `watch`; slim/wasm → stub). ---
#[cfg(any(not(all(feature = "watch", any(unix, windows))), target_arch = "wasm32"))]
const WATCH_UNAVAILABLE: &str = if cfg!(target_arch = "wasm32") {
    "fs.watch is not available in the web playground (wasm)"
} else {
    "this binary was built without filesystem watch support (rebuild with the 'watch' feature)"
};

#[cfg(any(not(all(feature = "audio", any(unix, windows))), target_arch = "wasm32"))]
const AUDIO_UNAVAILABLE: &str = if cfg!(target_arch = "wasm32") {
    "audio is not available in the web playground (wasm)"
} else {
    "this binary was built without audio support (rebuild with the 'audio' feature)"
};

/// M145: abre una salida PCM y registra su extremo de escritura como PipeW; `Ok(handle)`.
#[cfg(all(feature = "audio", any(unix, windows), not(target_arch = "wasm32")))]
pub fn audio_open(sample_rate: i64, channels: i64, latency_ms: i64, format: &str) -> Result<String, String> {
    // M468 (ray-daw #424): `devices` no abre nada: devuelve el listado de dispositivos (una
    // línea por dispositivo, campos separados por tabuladores) en vez de un handle.
    if format == "devices" {
        return ray_runtime::audio::devices_text();
    }
    // pepa #346: `duck:on` / `duck:off` tampoco abren nada: bajan (o devuelven) el volumen de
    // lo que suena en otras apps.
    if let Some(state) = format.strip_prefix("duck:") {
        return ray_runtime::audio::duck_others(state == "on").map(|_| String::new());
    }
    // ray-daw #612: `rate@<dispositivo>` tampoco abre nada: fija la frecuencia nominal del
    // dispositivo en `sample_rate` Hz y vuelve la que quedó.
    if let Some(device) = format.strip_prefix("rate@") {
        return ray_runtime::audio::set_sample_rate(device, sample_rate).map(|hz| hz.to_string());
    }
    // ray-daw #429: `queued` tampoco abre nada: `sample_rate` trae el handle de una salida y
    // vuelve lo que el programa ha escrito y aún no ha sonado, en ms.
    if format == "queued" {
        let key = match registry().lock().unwrap().open.get(&sample_rate) {
            Some(OpenHandle::PipeW(f)) => audio_key(f),
            _ => return Err("audio: not an open audio output".to_string()),
        };
        return ray_runtime::audio::queued_ms(key).map(|ms| ms.to_string());
    }
    // ray-daw #611: `underruns` tampoco abre nada: `sample_rate` trae el handle de una salida y
    // vuelve las veces que se quedó sin datos.
    if format == "underruns" {
        let key = match registry().lock().unwrap().open.get(&sample_rate) {
            Some(OpenHandle::PipeW(f)) => audio_key(f),
            _ => return Err("audio: not an open audio output".to_string()),
        };
        return ray_runtime::audio::underruns(key).map(|n| n.to_string());
    }
    // ray-daw #475: `latency` tampoco abre nada: `sample_rate` trae el handle de una salida o
    // de una entrada y vuelve la latencia que declara su dispositivo, en ms.
    if format == "latency" {
        let (key, input) = match registry().lock().unwrap().open.get(&sample_rate) {
            Some(OpenHandle::PipeW(f)) => (audio_key(f), false),
            Some(OpenHandle::Pipe(f)) => (audio_key(f), true),
            _ => return Err("audio: not an open audio output or input".to_string()),
        };
        return ray_runtime::audio::device_latency_ms(key, input).map(|ms| ms.to_string());
    }
    // M463 (ray-daw #422): `input:<formato>` abre una ENTRADA. Su handle es el extremo de
    // lectura del pipe (`Pipe`, como el stdout de un hijo): `__audio_read` aparca la fibra hasta
    // que el dispositivo entregue datos, y `close(h)` para la captura.
    if let Some(input_format) = format.strip_prefix("input:") {
        let f = ray_runtime::audio::open_input(sample_rate, channels, latency_ms, input_format)?;
        let mut reg = registry().lock().unwrap();
        let id = reg.next;
        reg.next += 1;
        reg.open.insert(id, OpenHandle::Pipe(f));
        return Ok(id.to_string());
    }
    let f = ray_runtime::audio::open(sample_rate, channels, latency_ms, format)?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::PipeW(f));
    Ok(id.to_string())
}
#[cfg(any(not(all(feature = "audio", any(unix, windows))), target_arch = "wasm32"))]
pub fn audio_open(_sample_rate: i64, _channels: i64, _latency_ms: i64, _format: &str) -> Result<String, String> {
    Err(AUDIO_UNAVAILABLE.to_string())
}

/// M178: la clave de una salida de audio en `ray_runtime::audio` — el fd (unix) o el handle
/// (Windows) del extremo de escritura, como entero.
#[cfg(all(feature = "audio", any(unix, windows), not(target_arch = "wasm32")))]
fn audio_key(f: &std::fs::File) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        f.as_raw_fd() as i64
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        f.as_raw_handle() as i64
    }
}

/// M158 (§79b): la posición REAL de reproducción de la salida `h`, en ms.
#[cfg(all(feature = "audio", any(unix, windows), not(target_arch = "wasm32")))]
pub fn audio_played(h: i64) -> Result<i64, String> {
    let (fd, input) = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::PipeW(f)) => (audio_key(f), false),
        // M463: sobre una entrada es su reloj de captura (`audio.recorded_ms`).
        Some(OpenHandle::Pipe(f)) => (audio_key(f), true),
        _ => return Err("audio: not an open audio output".to_string()),
    };
    if input { ray_runtime::audio::recorded_ms(fd) } else { ray_runtime::audio::played_ms(fd) }
}
#[cfg(any(not(all(feature = "audio", any(unix, windows))), target_arch = "wasm32"))]
pub fn audio_played(_h: i64) -> Result<i64, String> {
    Err(AUDIO_UNAVAILABLE.to_string())
}

/// M145: espera a que todo lo escrito en la salida `h` haya sonado.
#[cfg(all(feature = "audio", any(unix, windows), not(target_arch = "wasm32")))]
pub fn audio_drain(h: i64) -> Result<(), String> {
    let fd = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::PipeW(f)) => audio_key(f),
        _ => return Err("audio: not an open audio output".to_string()),
    };
    ray_runtime::audio::drain(fd)
}
#[cfg(any(not(all(feature = "audio", any(unix, windows))), target_arch = "wasm32"))]
pub fn audio_drain(_h: i64) -> Result<(), String> {
    Err(AUDIO_UNAVAILABLE.to_string())
}

/// M398 (rayplay #166): descarta lo escrito y aún no sonado en la salida `h`, sin cerrarla.
#[cfg(all(feature = "audio", any(unix, windows), not(target_arch = "wasm32")))]
pub fn audio_flush(h: i64) -> Result<(), String> {
    let fd = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::PipeW(f)) => audio_key(f),
        _ => return Err("audio: not an open audio output".to_string()),
    };
    ray_runtime::audio::flush(fd)
}
#[cfg(any(not(all(feature = "audio", any(unix, windows))), target_arch = "wasm32"))]
pub fn audio_flush(_h: i64) -> Result<(), String> {
    Err(AUDIO_UNAVAILABLE.to_string())
}

// --- M146: std/ui — ventana + webview (feature `ui`; slim/wasm → stub). ---
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
const UI_UNAVAILABLE: &str = if cfg!(target_arch = "wasm32") {
    "ui is not available in the web playground (wasm)"
} else {
    "this binary was built without ui support (rebuild with the 'ui' feature)"
};

/// M146: abre una ventana con webview cargando `url` y la registra; `Ok(handle)`. El handle se
/// reserva ANTES de abrir y se pasa al runtime: los eventos nombran a la ventana con el mismo
/// handle que el programa tiene en la mano — sin tabla de traducción.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_open(title: &str, url: &str, width: i64, height: i64) -> Result<i64, String> {
    ui_open_with(title, url, ray_runtime::ui::WindowOptions::simple(width, height))
}
/// M210: `ui.open_with` — la ventana con opciones (mínimo, redimensionable, centrado, autosave).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_open_with(title: &str, url: &str, opts: ray_runtime::ui::WindowOptions) -> Result<i64, String> {
    let id = {
        let mut reg = registry().lock().unwrap();
        let id = reg.next;
        reg.next += 1;
        id
    };
    ray_runtime::ui::open_window_with(id, title, url, &opts)?;
    registry().lock().unwrap().open.insert(id, OpenHandle::Window(UiWindow(id)));
    Ok(id)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_open(_title: &str, _url: &str, _width: i64, _height: i64) -> Result<i64, String> {
    Err(UI_UNAVAILABLE.to_string())
}
/// Los 14 argumentos de `__ui_open_with` (M210, M224, M230, M260), en orden: ancho, alto, mínimo
/// ancho/alto, redimensionable, centrada, autosave, color de la barra de título, minimizable, tipo
/// (`document`/`panel`/`borderless`), siempre encima y ventana dueña (handle raylang; 0 = ninguna).
/// Los motores los pasan tal cual; el handle de la dueña se traduce aquí al id del runtime.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
#[allow(clippy::too_many_arguments)]
pub fn ui_open_with_args(title: &str, url: &str, w: i64, h: i64, min_w: i64, min_h: i64, resizable: bool, center: bool, autosave: &str, titlebar_color: &str, minimizable: bool, kind: &str, always_on_top: bool, parent: i64, background: &str, extra: &str) -> Result<i64, String> {
    let parent = if parent == 0 {
        0
    } else {
        match registry().lock().unwrap().open.get(&parent) {
            Some(OpenHandle::Window(p)) => p.0,
            _ => return Err("ui: the parent is not an open window".to_string()),
        }
    };
    let mut opts = ray_runtime::ui::WindowOptions { width: w, height: h, min_width: min_w, min_height: min_h, resizable, center, autosave: autosave.to_string(), titlebar_color: titlebar_color.to_string(), background: background.to_string(), minimizable, kind: kind.to_string(), always_on_top, parent, place: String::new(), x: 0, y: 0, titlebar: String::new(), menu_bar: String::new(), bridge: String::new(), page_events: false, user_script: String::new(), transparent: false, corner_radius: 0, corners: String::new() };
    ray_runtime::ui::apply_extra(&mut opts, extra)?; // #245/#270
    ui_open_with(title, url, opts)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub fn ui_open_with_args(_title: &str, _url: &str, _w: i64, _h: i64, _min_w: i64, _min_h: i64, _resizable: bool, _center: bool, _autosave: &str, _titlebar_color: &str, _minimizable: bool, _kind: &str, _always_on_top: bool, _parent: i64, _background: &str, _extra: &str) -> Result<i64, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M146: ejecuta JS en la página de la ventana `h`, fire-and-forget.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_eval_js(h: i64, js: &str) -> Result<(), String> {
    // M323 (findings #38): `0` = la ventana del shell móvil (no está en el registro del host);
    // el runtime la resuelve o la rechaza. Mismo trato que el envoltorio nativo emitido.
    let win = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::Window(w)) => w.0,
        _ if h == 0 => 0,
        _ => return Err("ui: not an open window".to_string()),
    };
    ray_runtime::ui::eval_js(win, js)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_eval_js(_h: i64, _js: &str) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M231: devtools del webview — lo fija la CLI (`ray dev`, `ray run --devtools`); nunca el entorno.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn set_ui_devtools(on: bool) {
    ray_runtime::ui::set_devtools(on);
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn set_ui_devtools(_on: bool) {}

/// M234: puerto del hub de live-reload de `ray dev` — lo fija la CLI (`ray run` bajo `ray dev`).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn set_ui_dev_reload(port: u16) {
    ray_runtime::ui::set_dev_reload(port);
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn set_ui_dev_reload(_port: u16) {}

/// M234: la raíz EN DISCO de los assets embebidos cuando el programa corre bajo la toolchain
/// (`ray run`/`ray dev` leen `[native] embed` del proyecto en vivo); `""` sin configuración. El
/// binario nativo lleva los assets horneados y devuelve siempre `""` (ver el transpilador).
pub fn embed_root(prefix: &str) -> String {
    let Some(sources) = embed_config().get() else {
        return String::new();
    };
    let Some(dir) = embed_live_dir(sources, prefix) else {
        return String::new();
    };
    let s = dir.to_string_lossy().into_owned();
    // Windows: `canonicalize` devuelve la forma `\\?\C:\…` (extended-length), que no admite `/` al
    // concatenar en raylang; sin el prefijo, Win32 acepta separadores mixtos y `mount_dir` vuelve a
    // canonicalizar.
    s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
}

/// M235: `platform()` — el SO del proceso ("macos" | "linux" | "windows" | …, el nombre de Rust).
pub fn platform_name() -> &'static str {
    std::env::consts::OS
}

/// M235: `ui.open_path`/`ui.reveal` — el escritorio abre o revela una ruta (sin shell).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_desktop(kind: &str, path: &str) -> Result<String, String> {
    ray_runtime::ui::desktop(kind, path)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_desktop(_kind: &str, _path: &str) -> Result<String, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M235: `ui.clipboard_write`/`ui.clipboard_read` — texto del portapapeles del sistema.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_clipboard(op: &str, text: &str) -> Result<String, String> {
    match op {
        "write" => ray_runtime::ui::clipboard_write(text).map(|_| String::new()),
        "read" => ray_runtime::ui::clipboard_read(),
        other => Err(format!("ui: unknown clipboard op '{other}'")),
    }
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_clipboard(_op: &str, _text: &str) -> Result<String, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M236: `ui.menu_at` / `ui.set_menu_item`.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_menu_at(position: i64, title: &str, items: &[String]) -> Result<(), String> {
    ray_runtime::ui::menu_at(position, title, items)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_menu_at(_position: i64, _title: &str, _items: &[String]) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}
/// M250: `ui.replace_menu`.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_replace_menu(title: &str, items: &[String]) -> Result<(), String> {
    ray_runtime::ui::replace_menu(title, items)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_replace_menu(_title: &str, _items: &[String]) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_set_menu_item(tag: &str, enabled: bool, checked: bool) -> Result<(), String> {
    ray_runtime::ui::set_menu_item(tag, enabled, checked)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_set_menu_item(_tag: &str, _enabled: bool, _checked: bool) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M327: `ui.set_background(h, color)` — el fondo bajo la página en caliente.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_set_background(h: i64, color: &str) -> Result<(), String> {
    let win = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::Window(w)) => w.0,
        _ => return Err("ui: not an open window".to_string()),
    };
    ray_runtime::ui::set_background(win, color)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_set_background(_h: i64, _color: &str) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M239: `ui.set_titlebar_color(h, color)` — la barra de título en caliente.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_set_titlebar(h: i64, color: &str) -> Result<(), String> {
    let win = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::Window(w)) => w.0,
        _ => return Err("ui: not an open window".to_string()),
    };
    ray_runtime::ui::set_titlebar_color(win, color)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_set_titlebar(_h: i64, _color: &str) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M257: `__ui_window(h, op, arg)` — operaciones sobre una ventana abierta por nombre
/// (`set_title`, `set_edited`, `intercept_close`) y la app (`intercept_quit`, `h` ignorado).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_window(h: i64, op: &str, arg: &str) -> Result<(), String> {
    ui_window_value(h, op, arg).map(|_| ())
}

/// `__ui_window` con su valor: `frame` (#245) devuelve `"x,y,ancho,alto"`; las demás, `""`.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_window_value(h: i64, op: &str, arg: &str) -> Result<String, String> {
    // M442 (IDEAS §121): `notify_*` → std/notify (devuelve texto: estado, id, pendientes).
    if op.starts_with("notify_") {
        return ray_runtime::notify::op(op, arg);
    }
    // M448 (IDEAS §122): `alarm_*` → std/alarm (estado, id, pendientes).
    if op.starts_with("alarm_") {
        return ray_runtime::alarm::op(op, arg);
    }
    // ray-daw #453: `recent_*` → los documentos recientes de la app.
    if op.starts_with("recent_") {
        return ray_runtime::ui::recent_op(op, arg);
    }
    // M441 (rayreq #316): `screens` → "x,y,w,h;x,y,w,h" (la principal primero).
    if op == "screens" {
        let list = ray_runtime::ui::screens()?;
        return Ok(list.iter().map(|(x, y, w, h)| format!("{x},{y},{w},{h}")).collect::<Vec<_>>().join(";"));
    }
    if op == "frame" {
        let win = match registry().lock().unwrap().open.get(&h) {
            Some(OpenHandle::Window(w)) => w.0,
            _ => return Err("ui: not an open window".to_string()),
        };
        let (x, y, w, hh) = ray_runtime::ui::window_frame(win)?;
        return Ok(format!("{x},{y},{w},{hh}"));
    }
    // ray-webos #542: `is_fullscreen` — "true"/"false".
    if op == "is_fullscreen" {
        let win = match registry().lock().unwrap().open.get(&h) {
            Some(OpenHandle::Window(w)) => w.0,
            _ => return Err("ui: not an open window".to_string()),
        };
        return ray_runtime::ui::is_fullscreen(win).map(|b| b.to_string());
    }
    // ray-surf #550: `view_window` — la ventana de una vista (su handle es su id).
    if op == "view_window" {
        let view = match registry().lock().unwrap().open.get(&h) {
            Some(OpenHandle::Window(w)) => w.0,
            _ => return Err("ui: not an open view".to_string()),
        };
        return ray_runtime::ui::view_window(view).map(|w| w.to_string());
    }
    // ray-surf #550: `add_view` — una vista dentro de la ventana `h`. Tiene su propio handle, del
    // mismo tipo que el de una ventana: `close(h)`, `eval_js` y `reply` valen para los dos.
    if op == "add_view" {
        let (win, id) = {
            let mut reg = registry().lock().unwrap();
            let win = match reg.open.get(&h) {
                Some(OpenHandle::Window(w)) => w.0,
                _ => return Err("ui: not an open window".to_string()),
            };
            let id = reg.next;
            reg.next += 1;
            (win, id)
        };
        ray_runtime::ui::add_view(id, win, arg)?;
        registry().lock().unwrap().open.insert(id, OpenHandle::Window(UiWindow(id)));
        return Ok(id.to_string());
    }
    ui_window_op(h, op, arg).map(|_| String::new())
}

#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
fn ui_window_op(h: i64, op: &str, arg: &str) -> Result<(), String> {
    if matches!(op, "intercept_quit" | "single_instance" | "notify" | "badge" | "request_attention" | "media_now_playing" | "media_clear" | "media_controls" | "rename_menu" | "set_menu_title") {
        return ray_runtime::ui::window_op(0, op, arg);
    }
    // M441 (rayreq #312): `set_appearance(0, mode)` = toda la app.
    if op == "appearance" && h == 0 {
        return ray_runtime::ui::app_appearance(arg);
    }
    // Los eventos del shell móvil llegan con `window = 0`: el runtime la resuelve (o la rechaza
    // en escritorio), como en `eval_js`.
    if h == 0 && ray_runtime::ui::accepts_shell_window(op) {
        return ray_runtime::ui::window_op(0, op, arg);
    }
    let win = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::Window(w)) => w.0,
        _ => return Err("ui: not an open window".to_string()),
    };
    ray_runtime::ui::window_op(win, op, arg)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_window(_h: i64, _op: &str, _arg: &str) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_window_value(_h: i64, _op: &str, _arg: &str) -> Result<String, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M229: `ui.focus(h)` — trae al frente y da el foco a una ventana ya abierta.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_focus(h: i64) -> Result<(), String> {
    let win = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::Window(w)) => w.0,
        _ => return Err("ui: not an open window".to_string()),
    };
    ray_runtime::ui::focus_window(win)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_focus(_h: i64) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M232: `regex.onig` — compila en la tabla de handles del runtime (fancy-regex, dialecto Oniguruma).
/// Devuelve la respuesta etiquetada que comparten los tres motores: `["ok", id, nombres…]`.
#[cfg(all(feature = "regex", not(target_arch = "wasm32")))]
pub fn onig_compile(pattern: &str) -> Vec<String> {
    match ray_runtime::regex::onig::compile(pattern) {
        Ok((id, names)) => {
            let mut v = vec!["ok".to_string(), id.to_string()];
            v.extend(names);
            v
        }
        Err(e) => vec!["err".to_string(), e],
    }
}
#[cfg(not(all(feature = "regex", not(target_arch = "wasm32"))))]
pub fn onig_compile(_pattern: &str) -> Vec<String> {
    vec!["err".to_string(), ONIG_UNAVAILABLE.to_string()]
}
/// M232: una búsqueda (`anchored`: el match debe empezar en `from`). `[]` sin match; `[-1]` si el
/// motor abandonó por el límite de backtracking (std/regex lo convierte en pánico con nombre).
#[cfg(all(feature = "regex", not(target_arch = "wasm32")))]
pub fn onig_search(id: i64, text: &str, from: i64, anchored: bool) -> Vec<i64> {
    match ray_runtime::regex::onig::search(id, text, from, anchored) {
        Ok(Some(spans)) => spans,
        Ok(None) => Vec::new(),
        Err(_) => vec![-1],
    }
}
#[cfg(not(all(feature = "regex", not(target_arch = "wasm32"))))]
pub fn onig_search(_id: i64, _text: &str, _from: i64, _anchored: bool) -> Vec<i64> {
    vec![-1]
}
#[cfg(not(all(feature = "regex", not(target_arch = "wasm32"))))]
const ONIG_UNAVAILABLE: &str = "regex: onig needs a toolchain built with the `regex` feature";

/// M225: `ui.reply`/`ui.reply_json` — el literal JS se construye en el runtime en una pasada.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_reply(h: i64, id: i64, value: &str, as_json: bool) -> Result<(), String> {
    let win = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::Window(w)) => w.0,
        _ if h == 0 => 0, // M323: la ventana del shell móvil (ver ui_eval_js)
        _ => return Err("ui: not an open window".to_string()),
    };
    ray_runtime::ui::reply(win, id, value, as_json)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_reply(_h: i64, _id: i64, _value: &str, _as_json: bool) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M226: montajes del esquema `ray://app/…` — `kind` = "dir" (source = directorio) o, M369,
/// "importmap" (source = el import map JSON que se inyecta en cada página; `""` lo quita).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_mount(kind: &str, prefix: &str, source: &str) -> Result<(), String> {
    match kind {
        "dir" => ray_runtime::ui::scheme::mount_dir(prefix, source),
        "importmap" => {
            ray_runtime::ui::scheme::set_import_map(source);
            Ok(())
        }
        other => Err(format!("ui: unknown mount kind '{other}'")),
    }
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_mount(_kind: &str, _prefix: &str, _source: &str) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}
/// M226: un archivo en memoria bajo `ray://app/<path>`.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_mount_bytes(path: &str, data: Vec<u8>) -> Result<(), String> {
    ray_runtime::ui::scheme::mount_bytes(path, data)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_mount_bytes(_path: &str, _data: Vec<u8>) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M146: el fd de la cola global de eventos de UI (para el aparcado de la fibra en la VM).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_event_fd() -> Result<i32, String> {
    let fd = ray_runtime::ui::event_fd();
    // M177 (Windows): no hay self-pipe — `-1` es "aparca sin fd" (el respaldo del scheduler la
    // reintenta cada 1 ms, M170), no un error.
    if fd >= 0 || cfg!(windows) { Ok(fd) } else { Err("ui: no event pipe".to_string()) }
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_event_fd() -> Result<i32, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M177: ¿hay un evento de UI en cola? (sin consumirlo). Lo consulta el respaldo sin fd del
/// scheduler para no despertar a ciegas la espera de `next_event_timeout` (que renovaría su plazo).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_has_event() -> bool {
    ray_runtime::ui::has_pending_event()
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_has_event() -> bool {
    false
}

/// M146: el siguiente evento de UI si ya hay uno, sin bloquear: `(kind, handle_de_ventana)`.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_try_next() -> Option<(String, i64, String)> {
    ray_runtime::ui::try_next_event()
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_try_next() -> Option<(String, i64, String)> {
    None
}

// --- M147: std/embed — assets del proyecto ([native] embed en ray.toml). En la VM/intérprete
// se leen EN VIVO del disco (dev-friendly), resueltos contra la raíz del proyecto capturada por
// la CLI al arrancar; el binario nativo con `--embed` los lleva horneados (include_bytes!). El
// espacio de nombres es el MISMO en todos los motores: las claves que produce `embed_walk`. ---

/// Un origen de assets embebidos (M367): la raíz en disco de un proyecto, sus dirs de
/// `[native] embed` y el prefijo bajo el que entran al espacio de claves — `""` para la app
/// (`assets/app.css`), el nombre de la dependencia para un paquete (`ray_ds/assets/index.js`).
/// M369: `flat` mete el CONTENIDO de cada dir directamente bajo el prefijo, sin el nombre del dir
/// — el paquete web de una dependencia (`[web] package = "web"`) entra como
/// `node_modules/@ray-ds/elements/core.js`, la misma ruta que tiene en disco para el editor.
#[derive(Clone, Debug, PartialEq)]
pub struct EmbedSource {
    pub root: std::path::PathBuf,
    pub dirs: Vec<String>,
    pub prefix: String,
    pub flat: bool,
}

/// La config de embed del proceso: los orígenes (la app y cada dependencia con `[native] embed`).
/// La fija la CLI al arrancar (run/test, desde el manifiesto del ENTRY); sin config, std/embed
/// da Err.
fn embed_config() -> &'static std::sync::OnceLock<Vec<EmbedSource>> {
    static CONFIG: std::sync::OnceLock<Vec<EmbedSource>> = std::sync::OnceLock::new();
    &CONFIG
}

/// M247: la arquitectura como la nombra Rust (`aarch64`, `x86_64`).
pub fn arch_name() -> &'static str {
    std::env::consts::ARCH
}

/// M247: `[id, version, public_key, build]` de la app bajo la VM/intérprete — lo fija la CLI desde
/// el `ray.toml` (`[app] id`, `[package] version`, `[app] public_key`, `[app] build`); sin fijar,
/// cuatro vacíos. El número de compilación (ray-giftcard #579) va como texto: el builtin devuelve
/// `[string]`.
static APP_INFO: std::sync::OnceLock<[String; 4]> = std::sync::OnceLock::new();

pub fn set_app_info(id: String, version: String, public_key: String, build: u32) {
    let _ = APP_INFO.set([id, version, public_key, build.to_string()]);
}

pub fn app_info() -> [String; 4] {
    APP_INFO.get().cloned().unwrap_or_default()
}

/// M263: la URL del servidor de desarrollo del frontend (`[frontend] url`) bajo `ray dev` — la
/// fija la CLI desde `RAY_FRONTEND_URL` (que exporta el supervisor); `ui.app_url`/`app://`
/// resuelven contra ella. Vacía = sin frontend en desarrollo (`ray run`, nativo, bundle).
static UI_FRONTEND_URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn set_ui_frontend_url(url: String) {
    let _ = UI_FRONTEND_URL.set(url.trim_end_matches('/').to_string());
}

pub fn ui_frontend_url() -> String {
    if let Some(u) = UI_FRONTEND_URL.get() {
        return u.clone();
    }
    dev_frontend_url_override()
}

/// M309 (findings #49): un build de DESARROLLO (`ray run --devtools`, `ray build --native
/// --devtools`, `ray bundle --devtools`) honra `RAY_DEV_FRONTEND_URL` — la URL del dev server del
/// frontend en OTRA máquina (el Mac, desde el teléfono) — si responde; si no, cae a la build
/// embebida. Un build sin devtools (release) la ignora siempre. Se decide una vez por proceso.
pub fn dev_frontend_url_override() -> String {
    static DEV_URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DEV_URL
        .get_or_init(|| {
            #[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
            let dev = ray_runtime::ui::devtools_enabled();
            #[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
            let dev = false;
            if !dev {
                return String::new();
            }
            let Ok(url) = std::env::var("RAY_DEV_FRONTEND_URL") else { return String::new() };
            let url = url.trim().trim_end_matches('/').to_string();
            if url.is_empty() {
                return String::new();
            }
            if dev_url_reachable(&url) {
                eprintln!("[ui] development frontend: {url} (RAY_DEV_FRONTEND_URL)");
                url
            } else {
                eprintln!("[ui] RAY_DEV_FRONTEND_URL={url} does not answer; using the embedded frontend");
                String::new()
            }
        })
        .clone()
}

/// ¿Responde `host:port` de una URL http(s)? Un `connect` con plazo corto (700 ms); la primera
/// conexión a la red local en iOS puede fallar mientras el sistema pide permiso (se reintenta
/// una vez tras un instante).
pub fn dev_url_reachable(url: &str) -> bool {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")).unwrap_or(url);
    let hostport = rest.split('/').next().unwrap_or("");
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.trim_matches(|c| c == '[' || c == ']'), p.parse::<u16>().unwrap_or(80)),
        None => (hostport, if url.starts_with("https://") { 443 } else { 80 }),
    };
    use std::net::ToSocketAddrs;
    let Ok(mut addrs) = (host, port).to_socket_addrs() else { return false };
    let Some(addr) = addrs.next() else { return false };
    for attempt in 0..2 {
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(700)).is_ok() {
            return true;
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
    false
}

pub fn set_embed_config(sources: Vec<EmbedSource>) {
    let _ = embed_config().set(sources);
}

/// M367: la tabla `(clave, ruta)` de TODOS los orígenes, ordenada por clave: cada dependencia
/// entra bajo su nombre (`<dep>/<dir>/<archivo>`), la app sin prefijo. La comparten la VM
/// (`embed_list`/`embed_read`) y `ray build --native` (la tabla de include_bytes!) → un solo
/// espacio de nombres, idéntico en todos los motores.
pub fn embed_table(sources: &[EmbedSource]) -> Vec<(String, std::path::PathBuf)> {
    let mut out = Vec::new();
    for s in sources {
        for (key, path) in embed_walk(&s.root, &s.dirs) {
            let key = if s.flat {
                // M369: sin el nombre del dir (`web/core.js` → `<prefijo>/core.js`).
                let rest = key.split_once('/').map(|(_, r)| r).unwrap_or(&key);
                format!("{}/{rest}", s.prefix)
            } else if s.prefix.is_empty() {
                key
            } else {
                format!("{}/{key}", s.prefix)
            };
            out.push((key, path));
        }
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// M367: el directorio EN DISCO que contiene exactamente las claves bajo `prefix` (para que
/// `ui.mount_embed` monte en vivo): `assets` → `<raíz>/assets`, `ray_ds/assets/core` →
/// `<raíz de ray_ds>/assets/core`. `None` si el prefijo no cae dentro de un dir embebido de un
/// solo origen (p. ej. `""` con dependencias, o un prefijo parcial): el llamador cae al montaje
/// por bytes, que vale para cualquier clave.
fn embed_live_dir(sources: &[EmbedSource], prefix: &str) -> Option<std::path::PathBuf> {
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        // Toda la raíz de la app, como siempre — solo si no hay más orígenes que la app.
        return match sources {
            [only] if only.prefix.is_empty() => Some(only.root.clone()),
            _ => None,
        };
    }
    for s in sources {
        // El prefijo debe empezar por el del origen (`ray_ds/…`) y seguir con un dir embebido.
        if s.flat {
            // M369: el prefijo del origen ES el dir (su contenido entra sin el nombre del dir).
            let [dir] = s.dirs.as_slice() else { continue };
            let rest = if prefix == s.prefix {
                ""
            } else {
                match prefix.strip_prefix(s.prefix.as_str()).and_then(|r| r.strip_prefix('/')) {
                    Some(r) => r,
                    None => continue,
                }
            };
            let dir = s.root.join(dir.trim_matches('/'));
            return Some(if rest.is_empty() { dir } else { dir.join(rest) });
        }
        let rest = if s.prefix.is_empty() {
            prefix
        } else {
            match prefix.strip_prefix(s.prefix.as_str()).and_then(|r| r.strip_prefix('/')) {
                Some(r) => r,
                None => continue,
            }
        };
        let in_dir = s.dirs.iter().any(|d| {
            let d = d.trim_matches('/');
            rest == d || rest.starts_with(&format!("{d}/"))
        });
        if in_dir {
            return Some(s.root.join(rest));
        }
    }
    None
}

const EMBED_NO_CONFIG: &str =
    "embed: no embedded assets configured (add [native] embed = [\"assets\"] to ray.toml)";

/// Recorre los dirs configurados y devuelve `(clave, ruta absoluta)` ORDENADO lexicográficamente
/// por clave (separador `/`, ocultos excluidos). Lo comparten la VM (membership + listado) y
/// `ray build --native` (la tabla de include_bytes!): un solo walker = un solo espacio de
/// nombres — el orden del listado queda DEFINIDO y la resolución es por string exacto (nunca
/// por el filesystem: un APFS case-insensitive no puede hacer divergir los motores).
pub fn embed_walk(root: &std::path::Path, dirs: &[String]) -> Vec<(String, std::path::PathBuf)> {
    fn visit(base_key: &str, dir: &std::path::Path, out: &mut Vec<(String, std::path::PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue; // ocultos fuera (temporales de guardado, .DS_Store), como el watcher
            }
            let path = e.path();
            let key = format!("{base_key}/{name}");
            if path.is_dir() {
                visit(&key, &path, out);
            } else {
                out.push((key, path));
            }
        }
    }
    let mut out = Vec::new();
    for d in dirs {
        let key = d.trim_matches('/');
        if key.is_empty() {
            continue;
        }
        visit(key, &root.join(key), &mut out);
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// M147: las claves del espacio embed (orden lexicográfico).
pub fn embed_list() -> Result<Vec<String>, String> {
    let sources = embed_config().get().ok_or_else(|| EMBED_NO_CONFIG.to_string())?;
    Ok(embed_table(sources).into_iter().map(|(k, _)| k).collect())
}

/// M147: el contenido de un asset del espacio embed. La ruta se resuelve por membership EXACTO
/// contra el walk (nunca contra el filesystem directo: eso define `..` fuera y mata la deriva
/// de mayúsculas de un filesystem case-insensitive).
pub fn embed_read(path: &str) -> Result<Vec<u8>, String> {
    let sources = embed_config().get().ok_or_else(|| EMBED_NO_CONFIG.to_string())?;
    match embed_table(sources).iter().find(|(k, _)| k == path) {
        Some((_, p)) => {
            std::fs::read(p).map_err(|e| format!("embed: could not read '{path}': {e}"))
        }
        None => Err(format!("embed: no embedded file '{path}'")),
    }
}

/// M148: añade un menú de nivel superior (items codificados "tag\ttitle\tshortcut" — la
/// decodificación y la rama headless viven en ray_runtime::ui, compartidas con el nativo).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_menu(title: &str, items: &[String]) -> Result<(), String> {
    ray_runtime::ui::menu(title, items)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_menu(_title: &str, _items: &[String]) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M155: el contenido del panel About nativo (macOS); "" = omitir el campo.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_set_about(name: &str, version: &str, description: &str, copyright: &str) -> Result<(), String> {
    ray_runtime::ui::set_about(name, version, description, copyright)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_set_about(_name: &str, _version: &str, _description: &str, _copyright: &str) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M151: items en el menú de APLICACIÓN (macOS) + título opcional; misma codificación que
/// `ui_menu` (la decodificación y las ramas por backend viven en ray_runtime::ui).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_app_menu(name: &str, items: &[String]) -> Result<(), String> {
    ray_runtime::ui::app_menu(name, items)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_app_menu(_name: &str, _items: &[String]) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M148: diálogo de archivo MODAL (bloquea el hilo del worker lo que el usuario tarde — la
/// clase sqlite/run, documentada). `Ok(None)` = canceló.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_dialog(kind: &str, arg: &str) -> Result<Option<String>, String> {
    ray_runtime::ui::dialog(kind, arg)
}

/// M258: `__ui_dialog_with(kind, title, dir, suggested, filters, multiple)` — el diálogo de
/// archivo con opciones; `filters` codificados "nombre\text1,ext2". Devuelve las rutas (vacío =
/// canceló).
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_dialog_with(kind: &str, title: &str, dir: &str, suggested: &str, filters: &[String], multiple: bool) -> Result<Vec<String>, String> {
    let opts = ray_runtime::ui::FileDialogOptions {
        title: title.to_string(),
        directory: dir.to_string(),
        suggested: suggested.to_string(),
        filters: filters
            .iter()
            .map(|f| {
                let (name, exts) = f.split_once('\t').unwrap_or((f.as_str(), ""));
                (name.to_string(), exts.split(',').filter(|e| !e.is_empty()).map(|e| e.trim().to_string()).collect())
            })
            .collect(),
        multiple,
    };
    ray_runtime::ui::dialog_with(kind, &opts)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_dialog_with(_kind: &str, _title: &str, _dir: &str, _suggested: &str, _filters: &[String], _multiple: bool) -> Result<Vec<String>, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M259: `__ui_popup_menu(h, items)` — menú contextual en el puntero, sobre la ventana `h`.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_popup_menu(h: i64, items: &[String]) -> Result<(), String> {
    let win = match registry().lock().unwrap().open.get(&h) {
        Some(OpenHandle::Window(w)) => w.0,
        _ if h == 0 => 0, // la ventana del shell móvil: la resuelve el runtime
        _ => return Err("ui: not an open window".to_string()),
    };
    ray_runtime::ui::popup_menu(win, items)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_popup_menu(_h: i64, _items: &[String]) -> Result<(), String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M258: `__ui_message(title, text, style, buttons)` — diálogo de mensaje modal; índice pulsado.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_message(title: &str, text: &str, style: &str, buttons: &[String]) -> Result<usize, String> {
    ray_runtime::ui::message(title, text, style, buttons)
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_message(_title: &str, _text: &str, _style: &str, _buttons: &[String]) -> Result<usize, String> {
    Err(UI_UNAVAILABLE.to_string())
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_dialog(_kind: &str, _arg: &str) -> Result<Option<String>, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// M146: el siguiente evento BLOQUEANDO el hilo (el intérprete). `ms <= 0` = sin plazo;
/// `Ok(None)` = plazo vencido.
#[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
pub fn ui_next_blocking(ms: i64) -> Result<Option<(String, i64, String)>, String> {
    Ok(ray_runtime::ui::next_event_blocking(ms))
}
#[cfg(any(not(all(feature = "ui", any(unix, windows))), target_arch = "wasm32"))]
pub fn ui_next_blocking(_ms: i64) -> Result<Option<(String, i64, String)>, String> {
    Err(UI_UNAVAILABLE.to_string())
}

/// Abre un watch sobre la ruta (directorio → recursivo) y lo registra; `Ok(handle)`.
#[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
pub fn watch_open(path: &str) -> Result<i64, String> {
    let w = ray_runtime::watch::watch(path)?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Watch(w));
    Ok(id)
}
#[cfg(any(not(all(feature = "watch", any(unix, windows))), target_arch = "wasm32"))]
pub fn watch_open(_path: &str) -> Result<i64, String> {
    Err(WATCH_UNAVAILABLE.to_string())
}

/// Recupera el watcher del handle o el error apropiado (factoriza fd/try_next/blocking).
#[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
fn watch_of(reg: &mut FileRegistry, h: i64) -> Result<&ray_runtime::watch::FsWatcher, String> {
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Watch(w)) => Ok(w),
        Some(_) => Err("the handle is not a watch handle".to_string()),
        None => Err(format!("invalid handle: {}", h)),
    }
}

/// El fd por el que aparca la fibra de la VM (self-pipe del watcher).
#[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
pub fn watch_fd(h: i64) -> Result<i32, String> {
    let mut reg = registry().lock().unwrap();
    watch_of(&mut reg, h).map(|w| w.fd())
}
#[cfg(any(not(all(feature = "watch", any(unix, windows))), target_arch = "wasm32"))]
pub fn watch_fd(_h: i64) -> Result<i32, String> {
    Err(WATCH_UNAVAILABLE.to_string())
}

/// El siguiente evento si ya hay uno, sin bloquear: `Ok(Some((kind, path)))` / `Ok(None)`.
#[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
pub fn watch_try_next(h: i64) -> Result<Option<(String, String)>, String> {
    let mut reg = registry().lock().unwrap();
    watch_of(&mut reg, h).map(|w| w.try_next())
}
#[cfg(any(not(all(feature = "watch", any(unix, windows))), target_arch = "wasm32"))]
pub fn watch_try_next(_h: i64) -> Result<Option<(String, String)>, String> {
    Err(WATCH_UNAVAILABLE.to_string())
}

/// El siguiente evento BLOQUEANDO el hilo (el intérprete, oráculo de desarrollo): sondea la cola
/// y espera en la condvar de la cola compartida — nunca retiene el lock del registro mientras
/// espera (M181: la misma espera en unix y Windows; el fd solo lo usan las fibras). `ms <= 0` = sin plazo; `Ok(None)` = plazo vencido.
#[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
pub fn watch_next_blocking(h: i64, ms: i64) -> Result<Option<(String, String)>, String> {
    let deadline = if ms > 0 {
        Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64))
    } else {
        None
    };
    loop {
        let queue = {
            let mut reg = registry().lock().unwrap();
            let w = watch_of(&mut reg, h)?;
            if let Some(ev) = w.try_next() {
                return Ok(Some(ev));
            }
            w.queue()
        };
        let wait = match deadline {
            None => 200, // re-sondea el registro (un close concurrente no debe colgar esto)
            Some(d) => {
                let rem = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64;
                if rem <= 0 {
                    return Ok(None);
                }
                rem.min(200) as i32
            }
        };
        queue.wait(wait as i64);
    }
}
#[cfg(any(not(all(feature = "watch", any(unix, windows))), target_arch = "wasm32"))]
pub fn watch_next_blocking(_h: i64, _ms: i64) -> Result<Option<(String, String)>, String> {
    Err(WATCH_UNAVAILABLE.to_string())
}

/// M181 (Windows): ¿tiene el watch `h` un evento en cola? `None` si `h` no es un watch. Lo consulta
/// el scheduler de la VM antes de despertar una fibra aparcada SIN fd sobre ese handle (como
/// `ui_has_event` para la UI): a ciegas, `next_event_timeout` renovaba su plazo a cada vuelta.
#[cfg(all(feature = "watch", any(unix, windows), not(target_arch = "wasm32")))]
pub fn watch_has_pending(h: i64) -> Option<bool> {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Watch(w)) => Some(w.has_pending()),
        _ => None,
    }
}
#[cfg(any(not(all(feature = "watch", any(unix, windows))), target_arch = "wasm32"))]
pub fn watch_has_pending(_h: i64) -> Option<bool> {
    None
}

/// raystat #222 (Windows): ¿la tubería de un proceso hijo tiene algo que leer (datos o el otro
/// extremo cerrado)? `None` si `h` no es una tubería. Lo consulta el scheduler para despertar una
/// fibra aparcada en ella sin fd: en Windows los pipes no entran en `WSAPoll`, y con un socket
/// aparcado a la vez el poller esperaba por plazos sin volver a mirarlas.
#[cfg(all(windows, not(target_arch = "wasm32")))]
pub fn pipe_has_pending(h: i64) -> Option<bool> {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Pipe(f)) => Some(match ray_runtime::process::pipe_available(f) {
            Ok(n) => n > 0,
            Err(_) => true,
        }),
        _ => None,
    }
}
#[cfg(not(all(windows, not(target_arch = "wasm32"))))]
pub fn pipe_has_pending(_h: i64) -> Option<bool> {
    None
}

/// ¿Sigue `h` en el registro de handles? Una fibra aparcada sin fd en un handle que otra fibra
/// cerró no tiene quién la despierte: el scheduler lo pregunta para devolverla a su error.
pub fn handle_is_open(h: i64) -> bool {
    registry().lock().unwrap().open.get(&h).is_some()
}

/// Cierra el handle (lo quita del registro; el `Drop` del archivo/socket libera el recurso) (M11.8).
pub fn close_handle(h: i64) {
    // ray-surf #550: cerrar una ventana suelta también los handles de sus vistas (cada uno
    // cierra la suya al soltarse, antes que la ventana).
    // Un solo paso por el cerrojo para lo que no es una ventana (archivos, sockets, pipes).
    let removed = registry().lock().unwrap().open.remove(&h);
    #[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
    if let Some(OpenHandle::Window(w)) = &removed {
        for view in ray_runtime::ui::views_of(w.0) {
            let handle = registry().lock().unwrap().open.remove(&view);
            drop(handle);
        }
    }
    drop(removed);
    nonblocking_handles().lock().unwrap().remove(&h); // M170b: higiene (los ids no se reusan)
    // M56.4: limpia el estado de timeout del socket (los ids no se reusan; es solo higiene).
    read_timeouts().lock().unwrap().remove(&h);
    read_expired().lock().unwrap().remove(&h);
    write_timeouts().lock().unwrap().remove(&h);
}

/// M129: cierra TODOS los handles vivos del registro — sockets, LISTENERS, TLS, pipes, watches y
/// archivos (los flock se sueltan al caer la open file description). Lo usa `ray test` al aislar
/// cada `@test`: el runner ya descartaba las fibras, pero los sockets de escucha del SO
/// sobrevivían y el siguiente test los veía aceptar conexiones que nadie atendía (read timeout
/// en vez de connection refused). Los `Child` se sueltan SIN matar (la semántica de `close(h)`:
/// un proceso lanzado a propósito sigue siendo del usuario). El contador de ids no se resetea
/// (los handles no se reusan entre tests).
pub fn close_all_handles() {
    // Drena bajo el lock pero DROPEA fuera: el Drop de un watch detiene hilos y puede tardar.
    let drained: Vec<OpenHandle> = registry().lock().unwrap().open.drain().map(|(_, v)| v).collect();
    drop(drained);
    read_timeouts().lock().unwrap().clear();
    read_expired().lock().unwrap().clear();
}

/// D1 (hot reload móvil): deja el runtime del proceso como recién arrancado, para correr OTRO
/// programa en el mismo proceso tras una parada (`vm::stop::request_stop`) o un fin normal:
/// cierra todos los handles (sockets, listeners, TLS, SQLite, pipes, watches, archivos y las
/// salidas de audio — su alimentador ve el EOF, drena y se retira), resetea la UI
/// (`ui::reset_for_restart`) y vuelve al dominio de handles principal. Las fibras, canales y
/// tareas ya cayeron con la VM. No toca el contador de ids (los handles no se reusan).
pub fn runtime_reset() {
    close_all_handles();
    #[cfg(all(feature = "ui", any(unix, windows), not(target_arch = "wasm32")))]
    ray_runtime::ui::reset_for_restart();
    set_current_domain(0);
}

// M89.2: ¿este binario trae cripto/TLS (ring/rustls)? Los motores y el CLI lo consultan para
// dar un error CLARO (nunca un hash vacío ni una verificación que "pasa" en silencio).
pub fn net_tls_available() -> bool {
    cfg!(all(feature = "net-tls", not(target_arch = "wasm32")))
}

/// El mensaje del stub/guardia, por motivo: el playground web (wasm) o un binario slim (M89.2).
pub const NET_TLS_UNAVAILABLE: &str = if cfg!(target_arch = "wasm32") {
    "crypto/TLS not available in the web playground (wasm)"
} else {
    "this binary was built without crypto/TLS support (rebuild with the 'net-tls' feature)"
};

// --- SQLite embebido (M53.3, vía rusqlite) ---
//
// Como la cripto de M43 (`ring`): territorio donde envolver la librería C a mano (dobles punteros,
// lifetimes de statements, destructores de bind) es peor ingeniería que delegar en el binding maduro.
// El handle es un `int` en el MISMO registro que archivos/sockets → `close(h)` cierra la conexión.
// El ciclo prepare→bind→step→finalize ocurre ENTERO dentro de cada helper (el statement nunca escapa)
// → sin use-after-finalize posible. Las celdas se devuelven como texto (INTEGER/REAL → repr decimal,
// NULL → "", BLOB → hex), consistente con la API `[[string]]` de `db/mysql` y `db/postgres`.
// Nota: a diferencia de los sockets (que clonan el descriptor), la conexión no es clonable. Una
// consulta la toma PRESTADA: sale del registro mientras dura y vuelve al acabar (`with_sqlite`,
// ray-sublime #582). El registro solo se toma para sacarla y para devolverla.

/// Abre (o crea) la base en `path` (`":memory:"` = en memoria) y devuelve un handle (M53.3).
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub fn sqlite_open(path: &str) -> Result<i64, String> {
    // La MISMA conexión que el binario nativo (`ray_runtime::sqlite::Conn`): un solo trato del
    // candado y un solo texto de error (rayhotel #491).
    let conn = ray_runtime::sqlite::open(path)?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Sqlite(Some(conn)));
    Ok(id)
}
// El mensaje del stub distingue el motivo: el playground web (wasm) o un binario slim (M89).
#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
const SQLITE_UNAVAILABLE: &str = if cfg!(target_arch = "wasm32") {
    "SQLite not available in the web playground (wasm)"
} else {
    "this binary was built without SQLite support (rebuild with the 'sqlite' feature)"
};
#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
pub fn sqlite_open(_path: &str) -> Result<i64, String> { Err(SQLITE_UNAVAILABLE.to_string()) }

/// Lo que despierta a quien espera una conexión prestada: se avisa cada vez que una vuelve.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
fn sqlite_returned() -> &'static std::sync::Condvar {
    static C: std::sync::Condvar = std::sync::Condvar::new();
    &C
}

/// Una conexión fuera del registro mientras corre su consulta. Al soltarse —también si la
/// consulta desenrolla— vuelve a su hueco; si entretanto se cerró el handle, se cierra aquí.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
struct SqliteLoan {
    handle: i64,
    conn: Option<ray_runtime::sqlite::Conn>,
}

#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
impl Drop for SqliteLoan {
    fn drop(&mut self) {
        let mut conn = self.conn.take();
        {
            let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(OpenHandle::Sqlite(slot)) = reg.open.get_mut(&self.handle) {
                *slot = conn.take();
            }
        }
        sqlite_returned().notify_all();
        // Handle cerrado durante la consulta: la conexión se cierra ya sin el registro tomado.
        drop(conn);
    }
}

// Los cuatro primitivos devuelven YA los campos de su respuesta etiquetada (`["ok", …]`,
// `["err", msg]`, `["busy", …]`, `["turn"]`): los compone `ray_runtime::sqlite::Conn` para todos
// los motores. Aquí no hay un `Result` que un motor pueda etiquetar a su manera.

/// Toma prestada la conexión `h`, le pide una respuesta etiquetada (o da la del error del
/// handle) y la devuelve. ray-sublime #582: el registro NO queda tomado durante la consulta
/// —antes una consulta larga paraba a todo el que abriera, leyera o cerrara cualquier handle, y
/// todo SQLite iba en serie aunque fueran conexiones distintas—. Quien pide una conexión que
/// otra fibra tiene prestada espera a que vuelva: dos consultas sobre la MISMA conexión siguen
/// yendo una detrás de otra, como siempre.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
fn with_sqlite(h: i64, call: impl FnOnce(&ray_runtime::sqlite::Conn) -> Vec<String>) -> Vec<String> {
    let loan = {
        let mut reg = registry().lock().unwrap();
        loop {
            match reg.open.get_mut(&h) {
                Some(OpenHandle::Sqlite(slot)) => match slot.take() {
                    Some(conn) => break SqliteLoan { handle: h, conn: Some(conn) },
                    None => reg = sqlite_returned().wait(reg).unwrap(),
                },
                Some(_) => return ray_runtime::sqlite::tagged_err("the handle is not a SQLite connection".to_string()),
                None => return ray_runtime::sqlite::tagged_err("invalid or already closed handle".to_string()),
            }
        }
    };
    match &loan.conn {
        Some(conn) => call(conn),
        None => unreachable!("un préstamo recién tomado lleva su conexión"),
    }
}

/// `__sqlite_exec`: una sentencia sin filas (INSERT/UPDATE/DDL/BEGIN/…) con parámetros posicionales
/// (`?1`…) enlazados como texto, o un script entero sin ellos (rayreq #247). M53.3.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub fn sqlite_exec_tagged(h: i64, sql: &str, params: &[String]) -> Vec<String> {
    with_sqlite(h, |conn| conn.exec_tagged(sql, params))
}

/// `__sqlite_exec_opt` (rayreq #248): con parámetros `NULL` — `nulls` lleva una `n` (NULL) o una
/// `v` (valor) por parámetro, como la máscara de `__sqlite_query_nulls`.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub fn sqlite_exec_opt_tagged(h: i64, sql: &str, params: &[String], nulls: &str) -> Vec<String> {
    match sqlite_opt_params(params, nulls) {
        Ok(opt) => with_sqlite(h, |conn| conn.exec_opt_tagged(sql, &opt)),
        Err(e) => ray_runtime::sqlite::tagged_err(e),
    }
}

/// Los parámetros con su máscara `n`/`v` → `Option` (la comparten la VM y el nativo).
pub fn sqlite_opt_params(params: &[String], nulls: &str) -> Result<Vec<Option<String>>, String> {
    if nulls.len() != params.len() {
        return Err("sqlite: the NULL mask does not match the parameters".to_string());
    }
    Ok(params.iter().zip(nulls.bytes()).map(|(p, m)| if m == b'n' { None } else { Some(p.clone()) }).collect())
}

/// `__sqlite_query`: `["ok", ncols, celdas…]` con las celdas aplanadas fila a fila (el envoltorio
/// raylang reconstruye el `[[string]]`). M53.3.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub fn sqlite_query_tagged(h: i64, sql: &str, params: &[String]) -> Vec<String> {
    with_sqlite(h, |conn| conn.query_tagged(sql, params))
}

/// `__sqlite_query_nulls` (M347, rayauth R6): `["ok", ncols, mask, celdas…]` — `mask` lleva una `n`
/// (NULL) o una `v` (valor) por celda.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub fn sqlite_query_nulls_tagged(h: i64, sql: &str, params: &[String]) -> Vec<String> {
    with_sqlite(h, |conn| conn.query_nulls_tagged(sql, params))
}

/// `__sqlite_query_columns` (ray-sublime #581): `["ok", ncols, nombre × ncols, mask, celdas…]` — como
/// `__sqlite_query_nulls` con los nombres de las columnas delante de la máscara.
#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub fn sqlite_query_columns_tagged(h: i64, sql: &str, params: &[String]) -> Vec<String> {
    with_sqlite(h, |conn| conn.query_columns_tagged(sql, params))
}

#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
fn sqlite_unavailable() -> Vec<String> {
    vec!["err".to_string(), SQLITE_UNAVAILABLE.to_string()]
}
#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
pub fn sqlite_exec_tagged(_h: i64, _sql: &str, _params: &[String]) -> Vec<String> { sqlite_unavailable() }
#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
pub fn sqlite_exec_opt_tagged(_h: i64, _sql: &str, _params: &[String], _nulls: &str) -> Vec<String> { sqlite_unavailable() }
#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
pub fn sqlite_query_tagged(_h: i64, _sql: &str, _params: &[String]) -> Vec<String> { sqlite_unavailable() }
#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
pub fn sqlite_query_nulls_tagged(_h: i64, _sql: &str, _params: &[String]) -> Vec<String> { sqlite_unavailable() }
#[cfg(any(not(feature = "sqlite"), target_arch = "wasm32"))]
pub fn sqlite_query_columns_tagged(_h: i64, _sql: &str, _params: &[String]) -> Vec<String> { sqlite_unavailable() }

// --- Cliente TCP (M15.2) ---
//
// Sobre `std::net::TcpStream`, cero deps. El handle es un `int` y vive en el MISMO registro que los
// archivos. Para no retener el `Mutex` del registro durante un I/O **bloqueante**, los helpers de
// lectura/escritura **clonan** el stream (`try_clone` = `dup` del descriptor) y sueltan el lock antes.

/// Conecta a `host:port` (resuelve el nombre vía `std::net`) y devuelve un handle (M15.2).
pub fn tcp_connect(host: &str, port: i64) -> Result<i64, String> {
    let stream = dial_stream(host, port, 0)?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Tcp(stream));
    Ok(id)
}

/// Error estable de un connect que agota su plazo (M122), hermano de `READ_TIMEOUT_MSG`.
pub const CONNECT_TIMEOUT_MSG: &str = "connect timeout";

/// La dirección del peer (`"ip:puerto"`, IPv6 con corchetes) de una conexión TCP o TLS (M123).
/// La pieza que le faltaba a cualquier servidor real: rate-limit por IP, X-Forwarded-For, logs de
/// acceso con origen (hallazgo de raygate, IDEAS §65.1).
pub fn peer_addr(h: i64) -> Result<String, String> {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => s.peer_addr().map(|a| a.to_string()).map_err(|e| e.to_string()),
        #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
        Some(OpenHandle::Tls(tc)) => tc.sock.peer_addr().map(|a| a.to_string()).map_err(|e| e.to_string()),
        Some(_) => Err(format!("handle {} is not a TCP/TLS socket", h)),
        None => Err(format!("invalid handle: {}", h)),
    }
}

/// M131: normalización Unicode (NFC/NFD/NFKC/NFKD) — delega en ray-runtime (mismo código que el
/// binario transpilado → byte-idéntico). Sin la feature `unicode` (build slim), error claro.
/// El playground wasm no embarca ray-runtime → el mismo estilo de error honesto.
pub fn unicode_normalize(s: &str, form: &str) -> Result<String, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        ray_runtime::unicode::normalize(s, form)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, form);
        Err("this binary was built without Unicode normalization support (rebuild with the 'unicode' feature)".to_string())
    }
}

// M126: hasher incremental — el estado vive en `ray_runtime::crypto` (compartido con el
// nativo). El playground wasm no embarca cripto → Err claro (errores como valores). Los dos
// motores llaman ESTOS wrappers (nunca ray_runtime directo) para compilar también a wasm.
#[cfg(not(target_arch = "wasm32"))]
pub fn hasher_new(alg: &str) -> Result<i64, String> {
    ray_runtime::crypto::hasher_new(alg)
}
#[cfg(not(target_arch = "wasm32"))]
pub fn hasher_update(h: i64, chunk: &[u8]) -> Result<(), String> {
    ray_runtime::crypto::hasher_update(h, chunk)
}
#[cfg(not(target_arch = "wasm32"))]
pub fn hasher_final(h: i64) -> Result<Vec<u8>, String> {
    ray_runtime::crypto::hasher_final(h)
}
#[cfg(not(target_arch = "wasm32"))]
pub fn hasher_clone(h: i64) -> Result<i64, String> {
    ray_runtime::crypto::hasher_clone(h)
}
/// M347 (rayauth R1): clave pública (ECDSA P-256, RSA) — ver ray_runtime::crypto::pk_op.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn pk_op(name: &str, a: &[u8], b: &[u8], c: &[u8]) -> Result<Vec<u8>, String> {
    ray_runtime::crypto::pk_op(name, a, b, c)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn pk_op(_name: &str, _a: &[u8], _b: &[u8], _c: &[u8]) -> Result<Vec<u8>, String> {
    Err("public-key crypto is not available in this build (feature 'crypto')".to_string())
}

/// M195: la primitiva de `std/bigint` (magnitudes big-endian en `bytes`; ver ray_runtime::bigint).
#[cfg(all(feature = "bigint", not(target_arch = "wasm32")))]
pub fn bigint_op(name: &str, a: &[u8], b: &[u8], c: &[u8]) -> Result<Vec<u8>, String> {
    ray_runtime::bigint::op(name, a, b, c)
}
#[cfg(any(not(feature = "bigint"), target_arch = "wasm32"))]
pub fn bigint_op(_name: &str, _a: &[u8], _b: &[u8], _c: &[u8]) -> Result<Vec<u8>, String> {
    Err("bigint is not available in this build (feature 'bigint')".to_string())
}

/// M464 (ray-daw #423): la primitiva de `std/midi` (ver `ray_runtime::midi`).
///   - `inputs` / `outputs` → una línea `id\tnombre` por puerto.
///   - `open_input` / `create_input` / `watch` → abren un extremo de LECTURA y lo registran como
///     `Pipe`; devuelven el número de handle (`__midi_read` aparca la fibra; `close(h)` lo suelta).
///   - `open_output` / `create_output` → un extremo de ESCRITURA, registrado como `PipeW`.
#[cfg(all(feature = "audio", any(unix, windows), not(target_arch = "wasm32")))]
pub fn midi_op(op: &str, name: &str, id: i64) -> Result<Vec<u8>, String> {
    use ray_runtime::midi;
    let listing = |ports: Vec<midi::Port>| -> Vec<u8> {
        ports.into_iter().map(|(id, name)| format!("{id}\t{}\n", name.replace(['\t', '\n'], " "))).collect::<String>().into_bytes()
    };
    let register = |handle: OpenHandle| -> Vec<u8> {
        let mut reg = registry().lock().unwrap();
        let id = reg.next;
        reg.next += 1;
        reg.open.insert(id, handle);
        id.to_string().into_bytes()
    };
    match op {
        "inputs" => midi::list(true).map(listing),
        "outputs" => midi::list(false).map(listing),
        "open_input" => midi::open_input(id).map(|f| register(OpenHandle::Pipe(f))),
        "create_input" => midi::create_input(name).map(|f| register(OpenHandle::Pipe(f))),
        "watch" => midi::watch().map(|f| register(OpenHandle::Pipe(f))),
        "open_output" => midi::open_output(id).map(|f| register(OpenHandle::PipeW(f))),
        "create_output" => midi::create_output(name).map(|f| register(OpenHandle::PipeW(f))),
        other => Err(format!("midi: unknown operation '{other}'")),
    }
}
#[cfg(any(not(all(feature = "audio", any(unix, windows))), target_arch = "wasm32"))]
pub fn midi_op(_op: &str, _name: &str, _id: i64) -> Result<Vec<u8>, String> {
    Err(if cfg!(target_arch = "wasm32") {
        "midi is not available in the web playground (wasm)".to_string()
    } else {
        "this binary was built without audio support, which includes MIDI (rebuild with the 'audio' feature)".to_string()
    })
}

/// M446: la primitiva de `std/charset` (ver ray_runtime::charset): decode/encode/labels con las
/// tablas WHATWG. Sin la feature (slim/wasm), `Err` claro.
#[cfg(all(feature = "charset", not(target_arch = "wasm32")))]
pub fn charset_op(op: &str, label: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    ray_runtime::charset::op(op, label, data)
}
#[cfg(any(not(feature = "charset"), target_arch = "wasm32"))]
pub fn charset_op(_op: &str, _label: &str, _data: &[u8]) -> Result<Vec<u8>, String> {
    Err("charset conversion is not available in this build (feature 'charset')".to_string())
}

/// M266: la primitiva de `std/keychain` (ver ray_runtime::keychain): `["ok", …]`/`["none"]`/`["err", msg]`.
#[cfg(all(feature = "keychain", any(unix, windows), not(target_arch = "wasm32")))]
pub fn keychain_op(op: &str, service: &str, account: &str, secret: &str) -> Vec<String> {
    ray_runtime::keychain::op(op, service, account, secret)
}
#[cfg(not(all(feature = "keychain", any(unix, windows), not(target_arch = "wasm32"))))]
pub fn keychain_op(_op: &str, _service: &str, _account: &str, _secret: &str) -> Vec<String> {
    vec!["err".to_string(), "keychain is not available in this build (feature 'keychain')".to_string()]
}

/// M253: la primitiva acelerada de `std/deflate`/`std/inflate` (ver ray_runtime::deflate). `None` = "no
/// disponible en este build": los módulos raylang caen a su propio algoritmo.
#[cfg(all(feature = "deflate", not(target_arch = "wasm32")))]
pub fn deflate_op(name: &str, data: &[u8], n: i64) -> Option<Vec<u8>> {
    ray_runtime::deflate::op(name, data, n)
}
#[cfg(any(not(feature = "deflate"), target_arch = "wasm32"))]
pub fn deflate_op(_name: &str, _data: &[u8], _n: i64) -> Option<Vec<u8>> {
    None
}

/// M347 (rayauth R23): la matriz de un código QR (ver ray_runtime::qr). `None` = texto que no cabe, nivel
/// desconocido, o build sin la feature `qr` (std/qr devuelve `Err`).
#[cfg(all(feature = "qr", not(target_arch = "wasm32")))]
pub fn qr_matrix(text: &str, ecl: &str) -> Option<Vec<String>> {
    ray_runtime::qr::matrix(text, ecl)
}
#[cfg(any(not(feature = "qr"), target_arch = "wasm32"))]
pub fn qr_matrix(_text: &str, _ecl: &str) -> Option<Vec<String>> {
    None
}

#[cfg(target_arch = "wasm32")]
pub fn hasher_new(_alg: &str) -> Result<i64, String> {
    Err("incremental hashing is not available on this platform".to_string())
}
#[cfg(target_arch = "wasm32")]
pub fn hasher_update(_h: i64, _chunk: &[u8]) -> Result<(), String> {
    Err("incremental hashing is not available on this platform".to_string())
}
#[cfg(target_arch = "wasm32")]
pub fn hasher_final(_h: i64) -> Result<Vec<u8>, String> {
    Err("incremental hashing is not available on this platform".to_string())
}
#[cfg(target_arch = "wasm32")]
pub fn hasher_clone(_h: i64) -> Result<i64, String> {
    Err("incremental hashing is not available on this platform".to_string())
}

/// M130: termina el PROCESO con `code`, flusheando stdout/stderr antes (la salida de `print`
/// pendiente no se pierde). Compartido por intérprete y VM; el nativo emite su propio helper.
pub fn process_exit(code: i64) -> ! {
    use std::io::Write;
    crate::vm::profile::report_if_enabled(); // M240: `exit()` no se traga el perfil
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(code as i32)
}

/// Half-close de una conexión TCP (M130): `shutdown(SHUT_WR)` — el peer ve EOF en su lectura,
/// pero este lado SIGUE pudiendo leer hasta el FIN del otro. Es el idiom netcat/HTTP-1.0: "aviso
/// que terminé de escribir y dreno la respuesta". Sobre TLS no aplica (el close_notify viaja con
/// `close`); sobre UDP no hay conexión.
pub fn shutdown_write(h: i64) -> Result<(), String> {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => s.shutdown(std::net::Shutdown::Write).map_err(|e| e.to_string()),
        Some(_) => Err(format!("handle {} is not a TCP socket", h)),
        None => Err(format!("invalid handle: {}", h)),
    }
}

/// El dial TCP sin registrar: con plazo `ms` (error estable `CONNECT_TIMEOUT_MSG`) o, con
/// `ms <= 0`, acotado solo por el SO. Lo comparten los connects bloqueantes y el hilo auxiliar de
/// [`tcp_connect_begin`] (M355), que registra el stream bajo el handle del waker.
fn dial_stream(host: &str, port: i64, ms: i64) -> Result<std::net::TcpStream, String> {
    if ms <= 0 {
        let stream = std::net::TcpStream::connect((host, port as u16)).map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true); // Nagle+delayed-ACK = stalls fijos de 40-100 ms (M96b)
        return Ok(stream);
    }
    // R38 (rayauth, regresión de M355): TODAS las direcciones resueltas, en orden, bajo un único
    // plazo total — `localhost` es `::1` y `127.0.0.1`, y un servidor que solo escucha en IPv4
    // rechaza la primera; `TcpStream::connect` (el camino sin plazo) ya hacía esto. El último error
    // es el que se devuelve; agotar el plazo es «connect timeout».
    use std::net::ToSocketAddrs;
    let addrs: Vec<std::net::SocketAddr> = (host, port as u16).to_socket_addrs().map_err(|e| e.to_string())?.collect();
    if addrs.is_empty() {
        return Err(format!("could not resolve host '{}'", host));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
    let mut last_err = String::new();
    for addr in &addrs {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(CONNECT_TIMEOUT_MSG.to_string());
        }
        match std::net::TcpStream::connect_timeout(addr, left) {
            Ok(s) => {
                let _ = s.set_nodelay(true); // mismo trato que tcp_connect (M96b)
                return Ok(s);
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => {
                last_err = CONNECT_TIMEOUT_MSG.to_string();
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(last_err)
}

/// Como [`tcp_connect`], con PLAZO (M122): un host que no responde al SYN (firewall que descarta,
/// ruta negra) retenía la conexión ~75 s (el timeout del SO); con `ms` el intento falla con el
/// error estable "connect timeout". `ms <= 0` = sin plazo (idéntico a `tcp_connect`). La espera es
/// **acotada pero bloqueante** (`TcpStream::connect_timeout` del std); la resolución del nombre
/// (getaddrinfo) va aparte y no entra en el plazo.
pub fn tcp_connect_timeout(host: &str, port: i64, ms: i64) -> Result<i64, String> {
    let stream = dial_stream(host, port, ms)?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Tcp(stream));
    Ok(id)
}

/// Saca un clon del stream del handle `h` (suelta el lock antes del I/O bloqueante), o un error si
/// el handle no es un socket.
fn socket_clone(h: i64) -> Result<std::net::TcpStream, String> {
    let reg = registry().lock().unwrap();
    let s = match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => s.try_clone().map_err(|e| e.to_string())?,
        Some(_) => return Err(format!("handle {} is not a socket", h)),
        None => return Err(format!("invalid handle: {}", h)),
    };
    // M170b: el clon hereda el modo no bloqueante también en Windows (ver `nonblocking_handles`).
    if is_nonblocking(h) {
        s.set_nonblocking(true).map_err(|e| e.to_string())?;
    }
    Ok(s)
}

/// Hace **una** lectura del socket (hasta 64 KiB) y devuelve lo leído como `string` (UTF-8 *lossy*);
/// `""` indica EOF (el otro extremo cerró). Bloquea hasta que haya datos (M15.2).
pub fn socket_read(h: i64) -> Result<String, String> {
    use std::io::Read;
    // M351: un handle TLS (tls_connect/tls_upgrade) se lee por la bomba TLS, como `socket_read_bytes`
    // — antes `socket_read` (string) decía "handle N is not a socket" tras un STARTTLS.
    if is_tls_handle(h) {
        return socket_read_bytes_blocking(h).map(|b| String::from_utf8_lossy(&b).into_owned());
    }
    let mut stream = socket_clone(h)?;
    let mut buf = [0u8; 65536];
    match stream.read(&mut buf) {
        Ok(n) => Ok(String::from_utf8_lossy(&buf[..n]).into_owned()),
        // M56.4: con SO_RCVTIMEO puesto (motor bloqueante), la espera vencida llega como
        // WouldBlock/TimedOut (según SO) → el mismo mensaje que en la VM.
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
            Err(READ_TIMEOUT_MSG.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Escribe `s` completo en el socket; `Ok(nº de bytes)` o `Err(mensaje)` (M15.2).
///
/// Bucle de escritura manual (no `write_all`) para tolerar sockets **no bloqueantes** (M15.5): en un
/// socket bloqueante `write` nunca da `WouldBlock` y esto equivale a `write_all`; en uno no bloqueante,
/// gira (`yield_now`) hasta poder escribir. La escritura NO es punto de cesión del scheduler (cargas
/// reales —líneas, respuestas cortas— nunca giran; una escritura gigante a un peer que no lee sí).
pub fn socket_write(h: i64, s: &str) -> Result<usize, String> {
    socket_write_raw(h, s.as_bytes())
}

/// Núcleo de la escritura: escribe `bytes` completos en el socket. Tolera sockets no bloqueantes
/// (gira en `WouldBlock`). Lo usan `socket_write` (M15.2) y `socket_write_bytes` (M16.1c).
pub fn socket_write_raw(h: i64, bytes: &[u8]) -> Result<usize, String> {
    use std::io::Write;
    // M19.4: un handle TLS se cifra por la bomba TLS (sobre socket bloqueante, no gira). TCP normal si no.
    if is_tls_handle(h) {
        return tls_write_nb(h, bytes);
    }
    // M100 v3: el stdin de un hijo vivo. Camino del INTÉRPRETE (sin scheduler): gira en WouldBlock
    // hasta colocarlo todo, como el TCP de arriba.
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    if is_child_stdin(h) {
        let mut off = 0;
        while off < bytes.len() {
            match pipe_write_once(h, &bytes[off..]) {
                Ok(0) => std::thread::yield_now(),
                Ok(n) => off += n,
                Err(e) => return Err(e),
            }
        }
        return Ok(bytes.len());
    }
    let mut stream = socket_clone(h)?;
    let mut off = 0;
    // raysec #234: con SO_SNDTIMEO puesto (set_write_timeout) el socket BLOQUEANTE del intérprete
    // vence como WouldBlock/TimedOut; en un socket no bloqueante (la VM no pasa por aquí) WouldBlock
    // es «buffer lleno» y se gira. Se distinguen por el modo del handle.
    // raysec #241: SO_SNDTIMEO es POR LLAMADA, y la primera escritura parcial lo consumía entero
    // (la siguiente volvía a esperar el plazo completo: vencía al doble). El plazo es de la escritura
    // ENTERA, como en la VM: antes de cada `write` se fija a lo que RESTA, y al final se repone.
    let timeout_ms = write_timeouts().lock().unwrap().get(&h).copied().filter(|_| !is_nonblocking(h));
    let deadline = timeout_ms.map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    let result = loop {
        if let Some(d) = deadline {
            let remaining = d.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break Err(WRITE_TIMEOUT_MSG.to_string());
            }
            let _ = stream.set_write_timeout(Some(remaining));
        }
        if off >= bytes.len() {
            break Ok(bytes.len());
        }
        match stream.write(&bytes[off..]) {
            Ok(0) => break Err("the connection closed during the write".to_string()),
            Ok(n) => off += n,
            Err(e) if deadline.is_some() && (e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut) => {
                break Err(WRITE_TIMEOUT_MSG.to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
            Err(e) => break Err(e.to_string()),
        }
    };
    if let Some(ms) = timeout_ms {
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(ms)));
    }
    result
}

/// Escritura **parcial no bloqueante** (VM): escribe lo que quepa en el buffer de envío del socket y
/// devuelve cuántos octetos entraron (`Ok(n)`). `n == bytes.len()` → completa; `n < len` → el buffer se
/// llenó (`WouldBlock`) y el resto (`bytes[n..]`) hay que reintentarlo cuando el socket sea **escribible**
/// (el scheduler aparca la fibra con interés de escritura, M19.4b post — cesión en `socket_write`).
pub fn socket_write_nb(h: i64, bytes: &[u8]) -> Result<usize, String> {
    // M351: handle TLS → la bomba TLS (como `socket_write_bytes`); `socket_write` (string) fallaba
    // con "handle N is not a socket" tras un STARTTLS.
    if is_tls_handle(h) {
        return tls_write_nb(h, bytes);
    }
    socket_write_plain_nb(h, bytes)
}

/// La escritura de `SocketWrite` en la VM: como [`socket_write_nb`], pero un handle TLS da un
/// paso de [`tls_write_step`] (`Ok(None)` = aparcar la fibra por el handshake y repetir).
pub fn socket_write_vm(h: i64, bytes: &[u8], wait: Option<&HandshakeWait>) -> Result<Option<usize>, String> {
    if is_tls_handle(h) {
        return tls_write_step(h, bytes, wait);
    }
    socket_write_plain_nb(h, bytes).map(Some)
}

fn socket_write_plain_nb(h: i64, bytes: &[u8]) -> Result<usize, String> {
    use std::io::Write;
    // M100 v3: stdin de un hijo → escritura parcial sobre el pipe; el resto lo re-intenta la VM
    // tras aparcar la fibra por interés de escritura (`park_write`/`finish_parked_write`, que
    // llaman aquí de nuevo). Mismo contrato que el socket: `Ok(n)` con `n < len` = se llenó.
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    if is_child_stdin(h) {
        let mut off = 0;
        while off < bytes.len() {
            match pipe_write_once(h, &bytes[off..]) {
                Ok(0) => break, // WouldBlock: el pipe está lleno
                Ok(n) => off += n,
                Err(e) => return Err(e),
            }
        }
        return Ok(off);
    }
    let mut stream = socket_clone(h)?;
    let mut off = 0;
    while off < bytes.len() {
        match stream.write(&bytes[off..]) {
            Ok(0) => return Err("the connection closed during the write".to_string()),
            Ok(n) => off += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(off)
}

/// M100 v3: ¿el handle es el stdin (escribible) de un hijo vivo?
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn is_child_stdin(h: i64) -> bool {
    matches!(registry().lock().unwrap().open.get(&h), Some(OpenHandle::PipeW(_)))
}

/// M100 v3: UN intento de escritura sobre el stdin del hijo (fd no-bloqueante). `Ok(0)` = el pipe
/// está lleno (`WouldBlock`); `Err` = el hijo cerró su stdin o murió (EPIPE) — el error que un
/// cliente de sesión (MCP/LSP) necesita ver, no un silencio.
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
fn pipe_write_once(h: i64, bytes: &[u8]) -> Result<usize, String> {
    use std::io::Write;
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::PipeW(f)) => match f.write(bytes) {
            Ok(n) => Ok(n),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted =>
            {
                Ok(0)
            }
            Err(e) => Err(e.to_string()),
        },
        _ => Err(format!("invalid child stdin handle: {}", h)),
    }
}

// --- TLS (M19.4) ---
//
// La ÚNICA parte del runtime con una dependencia externa (`rustls`, decisión §28.4). Una conexión TLS
// (cliente o servidor) vive en el MISMO registro de handles (`OpenHandle::Tls`), así que `close(h)` la
// cierra igual que un socket o un archivo, y `socket_read_bytes`/`socket_write_bytes` la manejan (se
// desvían a los caminos TLS). Dos modos de I/O sobre la MISMA sesión rustls:
//   - **Bloqueante** (intérprete, sin scheduler): `rustls::Stream` sobre el socket bloqueante.
//   - **No bloqueante con cesión** (VM, M19.4b): se conduce la máquina de estados a mano (`read_tls`/
//     `write_tls`/`process_new_packets`) sobre un socket no bloqueante; si haría falta LEER del peer y
//     bloquearía, se devuelve "WouldBlock" y la VM **aparca la fibra** en el fd (como un socket normal).
//     Las escrituras (handshake/datos) caben casi siempre en el buffer de envío del SO; en el raro
//     `WouldBlock` de escritura se gira (`yield_now`), porque el poller de M17 solo notifica lectura.

/// La configuración de cliente TLS (raíces de Mozilla vía `webpki-roots` + `SSL_CERT_FILE`). Verifica
/// el certificado del servidor como un navegador. Se construye una vez y se comparte.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_client_config() -> std::sync::Arc<rustls::ClientConfig> {
    static C: std::sync::OnceLock<std::sync::Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // Igual que curl/OpenSSL: `SSL_CERT_FILE` añade certificados de confianza extra (una CA propia,
        // un proxy corporativo, o —en las pruebas— una CA autofirmada local). Se ignoran los inválidos.
        if let Ok(path) = std::env::var("SSL_CERT_FILE") {
            use rustls::pki_types::pem::PemObject;
            if let Ok(certs) = rustls::pki_types::CertificateDer::pem_file_iter(&path) {
                for cert in certs.flatten() {
                    let _ = roots.add(cert);
                }
            }
        }
        let cfg = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        std::sync::Arc::new(cfg)
    })
    .clone()
}

/// Abre una conexión TLS de cliente a `host:port` (handshake en la primera I/O); el `host` valida el
/// certificado (SNI). Builtin `__tls_connect` (M19.4a).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_connect(host: &str, port: i64) -> Result<i64, String> {
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| format!("invalid server name for TLS: {host}"))?;
    let client = rustls::ClientConnection::new(tls_client_config(), server_name)
        .map_err(|e| e.to_string())?;
    let sock = std::net::TcpStream::connect((host, port as u16)).map_err(|e| e.to_string())?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Tls(Box::new(TlsConn { conn: rustls::Connection::Client(client), sock })));
    Ok(id)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_connect(_host: &str, _port: i64) -> Result<i64, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// M355: la parte SIN red de [`tls_connect`] — valida el nombre del servidor. La VM la llama antes
/// de arrancar el dial aparcado, para dar el mismo error (y en el mismo orden) que el camino bloqueante.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_check_server_name(host: &str) -> Result<(), String> {
    rustls::pki_types::ServerName::try_from(host.to_string())
        .map(|_| ())
        .map_err(|_| format!("invalid server name for TLS: {host}"))
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_check_server_name(_host: &str) -> Result<(), String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// M355: el `host` de un `tls_connect` cuyo dial TCP está en vuelo (por handle del waker); el opcode
/// re-ejecutado lo recoge para subir la sesión TLS sobre el socket recién conectado.
fn pending_tls_hosts() -> &'static std::sync::Mutex<std::collections::HashMap<i64, String>> {
    static P: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, String>>> = std::sync::OnceLock::new();
    P.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}
pub fn set_pending_tls_host(wh: i64, host: &str) {
    pending_tls_hosts().lock().unwrap().insert(wh, host.to_string());
}
pub fn take_pending_tls_host(wh: i64) -> Option<String> {
    pending_tls_hosts().lock().unwrap().remove(&wh)
}

/// Conduce el handshake TLS pendiente de `tc` (acotado a 10 s). En la VM el socket es no
/// bloqueante → WouldBlock espera readiness con el poller; en el intérprete bloquea.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_finish_handshake(tc: &mut TlsConn) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while tc.conn.is_handshaking() {
        match tc.conn.complete_io(&mut tc.sock) {
            Ok(_) => {}
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted =>
            {
                if std::time::Instant::now() >= deadline {
                    return Err("TLS handshake timeout".to_string());
                }
                // La espera de readiness es por fd + poller: unix (poll(2)) y Windows
                // (M174: WSAPoll sobre el SOCKET). Mismo presupuesto de 10 s. Otras
                // plataformas: un sleep corto.
                #[cfg(any(unix, windows))]
                {
                    #[cfg(unix)]
                    let fd = {
                        use std::os::fd::AsRawFd;
                        tc.sock.as_raw_fd()
                    };
                    #[cfg(windows)]
                    let fd = {
                        use std::os::windows::io::AsRawSocket;
                        i32::try_from(tc.sock.as_raw_socket()).unwrap_or(-1)
                    };
                    let (rd, wr): (&[i32], &[i32]) =
                        if tc.conn.wants_write() { (&[], &[fd]) } else { (&[fd], &[]) };
                    let _ = crate::poll::wait(rd, wr, 1000);
                }
                #[cfg(not(any(unix, windows)))]
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(tls_io_err(&e, true)),
        }
    }
    Ok(())
}

/// raygrpc #384: el protocolo ALPN negociado (`net.tls_alpn`); `""` si no se negoció ninguno.
/// Conduce el handshake pendiente como `tls_peer_cert`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_alpn(h: i64) -> Result<String, String> {
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Tls(tc)) => {
            tls_finish_handshake(tc)?;
            Ok(tc.conn.alpn_protocol().map(|p| String::from_utf8_lossy(p).into_owned()).unwrap_or_default())
        }
        Some(_) => Err(format!("handle {} is not a TLS connection", h)),
        None => Err(format!("invalid handle: {}", h)),
    }
}

/// `tls_alpn` para la VM: avanza el handshake SIN esperar. `Ok(None)` = falta que el peer
/// hable; la fibra aparca en el socket y reintenta. `tls_alpn` espera con el candado del
/// registro tomado y el hilo del worker ocupado (hasta 10 s): un cliente que abre TCP y calla
/// habría parado a todas las demás fibras de un servidor que pregunta el protocolo tras cada
/// `tls_accept_alpn`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_alpn_nb(h: i64) -> Result<Option<String>, String> {
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Tls(tc)) => {
            while tc.conn.is_handshaking() {
                match tc.conn.complete_io(&mut tc.sock) {
                    Ok(_) => {}
                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        // Con datos propios por enviar y el búfer del socket lleno (no pasa en
                        // una conexión recién aceptada) no hay lectura que esperar: se conduce.
                        if tc.conn.wants_write() {
                            tls_finish_handshake(tc)?;
                            break;
                        }
                        return Ok(None);
                    }
                    Err(e) => return Err(tls_io_err(&e, true)),
                }
            }
            Ok(Some(tc.conn.alpn_protocol().map(|p| String::from_utf8_lossy(p).into_owned()).unwrap_or_default()))
        }
        Some(_) => Err(format!("handle {} is not a TLS connection", h)),
        None => Err(format!("invalid handle: {}", h)),
    }
}

/// M124: el resumen del certificado del PEER de una conexión TLS — "expira en N días" es EL check
/// que todo operador quiere (raywatch, IDEAS §70.1). `tls_connect` deja el handshake para la
/// primera I/O, así que aquí se CONDUCE si sigue pendiente (acotado a 10 s): en la VM el socket es
/// no bloqueante → WouldBlock espera readiness con el poller; en el intérprete bloquea.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_peer_cert(h: i64) -> Result<ray_runtime::x509::CertSummary, String> {
    ray_runtime::x509::cert_summary(&tls_peer_chain(h)?[0])
}

/// raycert #379: la cadena que presentó el peer, en DER y con la hoja primero
/// (`net.tls_peer_chain`): huellas, clave, extensiones e intermedios quedan al alcance del
/// programa. Conduce el handshake pendiente como `tls_peer_cert`. Nunca devuelve una cadena vacía.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_peer_chain(h: i64) -> Result<Vec<Vec<u8>>, String> {
    let mut reg = registry().lock().unwrap();
    match reg.open.get_mut(&h) {
        Some(OpenHandle::Tls(tc)) => {
            tls_finish_handshake(tc)?;
            tc.conn
                .peer_certificates()
                .map(|c| c.iter().map(|d| d.to_vec()).collect::<Vec<_>>())
                .filter(|c| !c.is_empty())
                .ok_or_else(|| "the peer presented no certificate".to_string())
        }
        Some(_) => Err(format!("handle {} is not a TLS connection", h)),
        None => Err(format!("invalid handle: {}", h)),
    }
}
// El tipo del resumen: el real de ray-runtime; en wasm (que no embarca ray-runtime), un
// espejo local con los mismos campos para que los motores compilen igual.
#[cfg(not(target_arch = "wasm32"))]
pub use ray_runtime::x509::CertSummary;
#[cfg(target_arch = "wasm32")]
pub struct CertSummary {
    pub subject: String,
    pub issuer: String,
    pub not_before_ms: i64,
    pub not_after_ms: i64,
    pub san: Vec<String>,
}

#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_peer_cert(_h: i64) -> Result<CertSummary, String> {
    Err(NET_TLS_UNAVAILABLE.to_string())
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_peer_chain(_h: i64) -> Result<Vec<Vec<u8>>, String> {
    Err(NET_TLS_UNAVAILABLE.to_string())
}

/// M31.2a: conexión TLS de cliente ofreciendo **ALPN `h2`** (HTTP/2). Conecta, **completa el handshake**
/// (bloqueante) y exige que el servidor negocie `h2`; si no, error. Devuelve el handle (reusa el mismo
/// registro/rutas de I/O que `tls_connect`). Builtin `__tls_connect_h2`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_connect_h2(host: &str, port: i64) -> Result<i64, String> {
    // Config propia (la cacheada no lleva ALPN); reusa el mismo almacén de raíces + SSL_CERT_FILE.
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Ok(path) = std::env::var("SSL_CERT_FILE") {
        use rustls::pki_types::pem::PemObject;
        if let Ok(certs) = rustls::pki_types::CertificateDer::pem_file_iter(&path) {
            for cert in certs.flatten() {
                let _ = roots.add(cert);
            }
        }
    }
    let mut cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"h2".to_vec()];

    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| format!("invalid server name for TLS: {host}"))?;
    let mut client = rustls::ClientConnection::new(std::sync::Arc::new(cfg), server_name)
        .map_err(|e| e.to_string())?;
    let mut sock = std::net::TcpStream::connect((host, port as u16)).map_err(|e| e.to_string())?;
    // Handshake bloqueante hasta terminar (para poder consultar el ALPN negociado).
    while client.is_handshaking() {
        client.complete_io(&mut sock).map_err(|e| tls_io_err(&e, true))?;
    }
    match client.alpn_protocol() {
        Some(p) if p == b"h2" => {}
        _ => return Err("the server did not negotiate HTTP/2 (ALPN 'h2')".to_string()),
    }
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Tls(Box::new(TlsConn { conn: rustls::Connection::Client(client), sock })));
    Ok(id)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_connect_h2(_host: &str, _port: i64) -> Result<i64, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// raygrpc #387: conexión TLS de cliente con opciones POR CONEXIÓN — los protocolos ALPN
/// (separados por comas; vacío = sin ALPN), una CA propia en PEM (se confía solo en ella) y el
/// modo sin verificación. Completa el handshake; no exige ningún ALPN (se consulta con
/// `tls_alpn`). Builtin `__tls_connect_opts`; la config la arma `ray_runtime::tls`, la misma que
/// usa el binario nativo.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_connect_opts(host: &str, port: i64, protocols: &str, ca_pem: &str, insecure: bool) -> Result<i64, String> {
    let cfg = ray_runtime::tls::client_config_opts(protocols, ca_pem, insecure)?;
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| format!("invalid server name for TLS: {host}"))?;
    let mut client = rustls::ClientConnection::new(cfg, server_name).map_err(|e| e.to_string())?;
    let mut sock = std::net::TcpStream::connect((host, port as u16)).map_err(|e| e.to_string())?;
    while client.is_handshaking() {
        client.complete_io(&mut sock).map_err(|e| tls_io_err(&e, true))?;
    }
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Tls(Box::new(TlsConn { conn: rustls::Connection::Client(client), sock })));
    Ok(id)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_connect_opts(_host: &str, _port: i64, _protocols: &str, _ca_pem: &str, _insecure: bool) -> Result<i64, String> {
    Err(NET_TLS_UNAVAILABLE.to_string())
}

/// Construye una configuración de servidor TLS a partir de los PEM de la cadena de certificados y la
/// clave privada (M19.4b). Cada servidor puede tener su propio certificado, así que NO se cachea.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_server_config(cert_pem: &str, key_pem: &str, alpn: Vec<Vec<u8>>) -> Result<std::sync::Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::pem::PemObject;
    let certs: Vec<rustls::pki_types::CertificateDer<'static>> =
        rustls::pki_types::CertificateDer::pem_slice_iter(cert_pem.as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("invalid certificate: {e}"))?;
    if certs.is_empty() {
        return Err(ray_runtime::tls::pem_path_hint("certificate", cert_pem).unwrap_or_else(|| "the PEM contains no certificate".to_string()));
    }
    let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| ray_runtime::tls::pem_path_hint("key", key_pem).unwrap_or_else(|| format!("invalid private key: {e}")))?;
    let mut cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    cfg.alpn_protocols = alpn;
    Ok(std::sync::Arc::new(cfg))
}

/// Convierte una conexión TCP ya aceptada (handle `h`, `OpenHandle::Tcp`) en una conexión TLS de
/// **servidor** con el certificado/clave dados (M19.4b). Reusa el MISMO handle (saca el socket del
/// registro y lo reinserta envuelto). El handshake ocurre en la primera I/O. Builtin `__tls_accept`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_accept(h: i64, cert_pem: &str, key_pem: &str) -> Result<i64, String> {
    tls_accept_alpn(h, cert_pem, key_pem, "")
}

/// raygrpc #384: como `tls_accept`, anunciando los protocolos ALPN de `protocols` (separados por
/// comas, en orden de preferencia del servidor; vacío = sin ALPN). Builtin `__tls_accept_alpn`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_accept_alpn(h: i64, cert_pem: &str, key_pem: &str, protocols: &str) -> Result<i64, String> {
    let config = tls_server_config(cert_pem, key_pem, ray_runtime::tls::parse_alpn(protocols)?)?;
    let server = rustls::ServerConnection::new(config).map_err(|e| e.to_string())?;
    let mut reg = registry().lock().unwrap();
    let sock = match reg.open.remove(&h) {
        Some(OpenHandle::Tcp(s)) => s,
        Some(other) => { reg.open.insert(h, other); return Err(format!("handle {h} is not an accepted TCP socket")); }
        None => return Err(format!("invalid handle: {h}")),
    };
    reg.open.insert(h, OpenHandle::Tls(Box::new(TlsConn { conn: rustls::Connection::Server(server), sock })));
    Ok(h)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_accept(_h: i64, _cert_pem: &str, _key_pem: &str) -> Result<i64, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_accept_alpn(_h: i64, _cert_pem: &str, _key_pem: &str, _protocols: &str) -> Result<i64, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_alpn(_h: i64) -> Result<String, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_alpn_nb(_h: i64) -> Result<Option<String>, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// Envuelve un socket TCP plano YA CONECTADO (handle `h`) en una sesión TLS de **cliente** —
/// el simétrico de `tls_accept`, para STARTTLS (Postgres sslRequest, MySQL caching_sha2
/// full-path, SMTP…). Verifica el certificado del servidor contra `host` con la misma config
/// (raíces Mozilla + SSL_CERT_FILE) que `tls_connect`. **Reusa el mismo handle**: el I/O
/// existente se desvía solo a TLS vía `is_tls_handle`; el modo (no) bloqueante del socket se
/// conserva (en la VM ya es no bloqueante → el handshake lo conduce el primer I/O, cediendo).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_upgrade(h: i64, host: &str) -> Result<i64, String> {
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| format!("invalid server name for TLS: {host}"))?;
    let client = rustls::ClientConnection::new(tls_client_config(), server_name)
        .map_err(|e| e.to_string())?;
    let mut reg = registry().lock().unwrap();
    let sock = match reg.open.remove(&h) {
        Some(OpenHandle::Tcp(s)) => s,
        Some(other) => { reg.open.insert(h, other); return Err(format!("handle {h} is not a plain TCP socket")); }
        None => return Err(format!("invalid handle: {h}")),
    };
    reg.open.insert(h, OpenHandle::Tls(Box::new(TlsConn { conn: rustls::Connection::Client(client), sock })));
    Ok(h)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_upgrade(_h: i64, _host: &str) -> Result<i64, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// rayreq #250: `tls_upgrade` SIN verificar el certificado del servidor (autofirmado, caducado, de
/// otro nombre); las firmas del handshake sí se comprueban. Solo para desarrollo: `std/net` lo
/// expone con un nombre que lo dice y `net/http` solo tras `insecure_skip_verify`.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_upgrade_insecure(h: i64, host: &str) -> Result<i64, String> {
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| format!("invalid server name for TLS: {host}"))?;
    let client = rustls::ClientConnection::new(ray_runtime::tls::insecure_client_config(), server_name)
        .map_err(|e| e.to_string())?;
    let mut reg = registry().lock().unwrap();
    let sock = match reg.open.remove(&h) {
        Some(OpenHandle::Tcp(s)) => s,
        Some(other) => { reg.open.insert(h, other); return Err(format!("handle {h} is not a plain TCP socket")); }
        None => return Err(format!("invalid handle: {h}")),
    };
    reg.open.insert(h, OpenHandle::Tls(Box::new(TlsConn { conn: rustls::Connection::Client(client), sock })));
    Ok(h)
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_upgrade_insecure(_h: i64, _host: &str) -> Result<i64, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// ¿El handle `h` es una conexión TLS? Lo consultan los caminos de socket para desviarse al I/O TLS.
/// M44a: en wasm nunca hay handles TLS (no se pueden crear) → siempre `false`, y los caminos TLS de
/// `socket_write_raw`/`socket_read_bytes_blocking`/la VM quedan muertos.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn is_tls_handle(h: i64) -> bool {
    matches!(registry().lock().unwrap().open.get(&h), Some(OpenHandle::Tls(_)))
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn is_tls_handle(_h: i64) -> bool { false }

/// Pone el socket subyacente de una conexión TLS en modo no bloqueante (lo hace la VM tras connect/
/// accept, para que el I/O TLS pueda ceder la fibra). M19.4b.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_set_nonblocking(h: i64) -> Result<(), String> {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tls(tc)) => tc.sock.set_nonblocking(true).map_err(|e| e.to_string()),
        _ => Err(format!("handle {h} is not a TLS connection")),
    }
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_set_nonblocking(_h: i64) -> Result<(), String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// Drena las escrituras TLS pendientes (handshake/datos) al socket no bloqueante. Gira en `WouldBlock`
/// (el buffer de envío rara vez se llena con tramas pequeñas; el poller de M17 solo notifica lectura).
/// M44a: solo no-wasm (toma `&mut TlsConn`, que no existe en wasm).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_flush_writes(tc: &mut TlsConn) -> Result<(), String> {
    tls_flush_writes_timed(tc, false, None)
}

/// Como `tls_flush_writes`; con `blocking_timed` (socket BLOQUEANTE con SO_SNDTIMEO: el intérprete
/// tras `set_write_timeout`, raysec #234) el vencimiento —WouldBlock o TimedOut según el SO— es
/// "write timeout". En la VM el socket es no bloqueante y WouldBlock significa «lleno»: se cede.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
/// `until`: el plazo de escritura de la llamada con el socket NO bloqueante de la VM; si el peer
/// deja de leer y el búfer de envío se llena, el giro corta ahí con "write timeout".
fn tls_flush_writes_timed(tc: &mut TlsConn, blocking_timed: bool, until: Option<std::time::Instant>) -> Result<(), String> {
    while tc.conn.wants_write() {
        match tc.conn.write_tls(&mut tc.sock) {
            Ok(_) => {}
            Err(e) if blocking_timed && (e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut) => {
                return Err(WRITE_TIMEOUT_MSG.to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if until.is_some_and(|d| std::time::Instant::now() >= d) {
                    return Err(WRITE_TIMEOUT_MSG.to_string());
                }
                std::thread::yield_now()
            }
            Err(e) => return Err(tls_io_err(&e, tc.conn.is_handshaking())),
        }
    }
    Ok(())
}

/// Lectura TLS **no bloqueante** (VM, M19.4b): conduce el handshake/transporte y devuelve datos de
/// aplicación. `Ok(Some(data))` = datos (vacío en cierre limpio), `Ok(None)` = bloquearía leyendo del
/// peer (la VM aparca la fibra en el fd), `Err` en fallo de protocolo.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_read_nb(h: i64) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    // M56.4: la espera de esta lectura venció (marcada por el scheduler) → error de timeout.
    if take_read_expired(h) {
        return Err(READ_TIMEOUT_MSG.to_string());
    }
    let mut reg = registry().lock().unwrap();
    let tc = match reg.open.get_mut(&h) {
        Some(OpenHandle::Tls(tc)) => tc,
        _ => return Err(format!("handle {h} is not a TLS connection")),
    };
    loop {
        // 1) Enviar lo pendiente (ServerHello, datos…) antes de esperar al peer; si no, deadlock.
        tls_flush_writes(tc)?;
        // 2) ¿Hay ya texto plano descifrado disponible?
        let mut buf = [0u8; 65536];
        match tc.conn.reader().read(&mut buf) {
            Ok(0) => return Ok(Some(Vec::new())),            // close_notify → EOF limpio
            Ok(n) => return Ok(Some(buf[..n].to_vec())),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {} // no hay texto plano todavía
            // Sin `close_notify`: EOF tras el handshake; error durante él (IDEAS §117).
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return tls_eof(tc),
            Err(e) => return Err(e.to_string()),
        }
        // 3) Necesitamos más registros del peer: leer del socket (no bloqueante).
        match tc.conn.read_tls(&mut tc.sock) {
            Ok(0) => return tls_eof(tc),                      // el peer cerró el TCP
            Ok(_) => {
                tc.conn.process_new_packets().map_err(|e| e.to_string())?;
                // tras procesar puede haber nuevas escrituras (handshake) o texto plano → reitera.
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(None), // aparcar en el fd
            Err(e) => return Err(tls_io_err(&e, tc.conn.is_handshaking())),
        }
    }
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_read_nb(_h: i64) -> Result<Option<Vec<u8>>, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// El peer cerró el TCP sin `close_notify`: EOF limpio si el handshake ya terminó (servidores
/// HTTP con `Connection: close` lo hacen a menudo), error si seguía en curso.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_eof(tc: &TlsConn) -> Result<Option<Vec<u8>>, String> {
    if tc.conn.is_handshaking() { Err(TLS_HANDSHAKE_EOF.to_string()) } else { Ok(Some(Vec::new())) }
}

/// La espera del handshake que conduce una ESCRITURA de la VM. Vive en la FIBRA que escribe
/// (`Fiber::tls_wait`), no en el handle: los instantes son absolutos y se fijan UNA vez, al
/// aparcar por primera vez, así que un peer que gotea octetos no renueva el plazo; y otra fibra
/// que lea del mismo handle no se cruza con ella (la marca de lectura vencida es del handle).
///
/// La misma regla que el binario nativo con fibras (`ray_runtime::tls::TlsStream::
/// write_all_deadlines`): el handshake es esperar al peer, así que lo acota el plazo de lectura;
/// el de escritura es de la llamada entera, así que también. Manda el que venza antes (a plazos
/// iguales, el de lectura) y el error dice cuál.
#[derive(Clone, Copy, Debug)]
pub struct HandshakeWait {
    /// Cuándo vence la espera del handshake. `None` = sin plazos: espera lo que haga falta.
    pub until: Option<std::time::Instant>,
    /// El que manda es el plazo de escritura: vencido, el error es "write timeout".
    pub by_write: bool,
    /// El plazo de escritura de la llamada entera: acota también el envío de los datos.
    pub write_until: Option<std::time::Instant>,
}

impl HandshakeWait {
    pub fn start(h: i64) -> HandshakeWait {
        let now = std::time::Instant::now();
        let at = |ms: Option<u64>| ms.map(|ms| now + std::time::Duration::from_millis(ms));
        let read = at(read_timeouts().lock().unwrap().get(&h).copied());
        let write_until = at(write_timeouts().lock().unwrap().get(&h).copied());
        let by_write = match (read, write_until) {
            (Some(r), Some(w)) => w < r,
            (None, Some(_)) => true,
            _ => false,
        };
        HandshakeWait { until: if by_write { write_until } else { read }, by_write, write_until }
    }

    /// El error de la espera vencida, o `None` si aún no venció.
    pub fn expired(&self) -> Option<String> {
        if self.until.is_some_and(|d| std::time::Instant::now() >= d) {
            Some(if self.by_write { WRITE_TIMEOUT_MSG } else { READ_TIMEOUT_MSG }.to_string())
        } else {
            None
        }
    }
}

/// Avanza SIN esperar el handshake TLS pendiente de `tc`. `Ok(true)` = terminado; `Ok(false)` =
/// falta que el peer hable.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_handshake_advance(tc: &mut TlsConn) -> Result<bool, String> {
    while tc.conn.is_handshaking() {
        // Enviar lo propio (ClientHello, Finished…) antes de esperar al peer; si no, deadlock.
        tls_flush_writes(tc)?;
        if !tc.conn.is_handshaking() {
            break;
        }
        match tc.conn.read_tls(&mut tc.sock) {
            Ok(0) => return Err(TLS_HANDSHAKE_EOF.to_string()),
            Ok(_) => {
                if let Err(e) = tc.conn.process_new_packets() {
                    // La alerta fatal que rustls deja en cola (certificado, protocolo) se envía
                    // antes de devolver el error, como hace `complete_io` en los otros motores.
                    let _ = tc.conn.write_tls(&mut tc.sock);
                    return Err(e.to_string());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(tls_io_err(&e, true)),
        }
    }
    Ok(true)
}

/// El mismo paso con el socket BLOQUEANTE del intérprete: conduce el handshake pendiente hasta
/// terminarlo. Sus plazos son los del socket, y por tanto POR OPERACIÓN (se renuevan en cada
/// `recv`), no un límite absoluto de la llamada como en la VM: lo mismo que el binario nativo
/// sin fibras. SO_SNDTIMEO no acota el `recv` del handshake, así que
/// si el plazo de escritura es el único o el menor se le presta al socket como plazo de lectura
/// mientras dura (la regla de `ray_runtime::tls::TlsStream::write_all_deadlines` sin fibras).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_handshake_blocking(tc: &mut TlsConn) -> Result<(), String> {
    let read = tc.sock.read_timeout().ok().flatten();
    let write = tc.sock.write_timeout().ok().flatten();
    let lent = match (read, write) {
        (None, Some(_)) => true,
        (Some(r), Some(w)) => w < r,
        _ => false,
    };
    if lent {
        let _ = tc.sock.set_read_timeout(write);
    }
    let mut outcome = Ok(());
    while tc.conn.is_handshaking() {
        match tc.conn.complete_io(&mut tc.sock) {
            Ok(_) => {}
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                outcome = Err(if lent { WRITE_TIMEOUT_MSG } else { READ_TIMEOUT_MSG }.to_string());
                break;
            }
            Err(e) => {
                outcome = Err(tls_io_err(&e, true));
                break;
            }
        }
    }
    if lent {
        let _ = tc.sock.set_read_timeout(read);
    }
    outcome
}

/// Escritura TLS **no bloqueante** (VM, M19.4b): cifra `bytes` y los drena al socket. Las escrituras
/// rara vez bloquean (tramas pequeñas); se completan en el sitio (girando en el raro `WouldBlock`).
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_write_nb(h: i64, bytes: &[u8]) -> Result<usize, String> {
    match tls_write_step(h, bytes, None)? {
        Some(n) => Ok(n),
        None => {
            // Quien llama por aquí no puede aparcar una fibra (la VM aparca desde sus opcodes
            // con `tls_write_step`): el handshake se conduce en el sitio, con su tope de 10 s.
            {
                let mut reg = registry().lock().unwrap();
                match reg.open.get_mut(&h) {
                    Some(OpenHandle::Tls(tc)) => tls_finish_handshake(tc)?,
                    _ => return Err(format!("handle {h} is not a TLS connection")),
                }
            }
            tls_write_step(h, bytes, None)?.ok_or_else(|| TLS_HANDSHAKE_EOF.to_string())
        }
    }
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_write_nb(_h: i64, _bytes: &[u8]) -> Result<usize, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

/// Un paso de la escritura TLS, todo bajo UN paso por el registro. `Ok(None)` = la sesión aún
/// negocia y falta que el peer hable: la VM aparca la fibra en el socket y repite el paso (con
/// la `wait` que guarda la fibra). Tras `tls_connect`/`tls_upgrade` el handshake lo conduce la
/// primera E/S; si es una escritura hay que completarlo ANTES de devolver, como hace el binario
/// nativo. Antes la escritura encolaba el texto en rustls y devolvía `Ok`: el handshake solo
/// avanzaba en una lectura, y un programa que escribía sin leer nunca entregaba los datos.
/// Con el socket BLOQUEANTE del intérprete el handshake se conduce aquí mismo.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
pub fn tls_write_step(h: i64, bytes: &[u8], wait: Option<&HandshakeWait>) -> Result<Option<usize>, String> {
    use std::io::Write;
    let mut reg = registry().lock().unwrap();
    let tc = match reg.open.get_mut(&h) {
        Some(OpenHandle::Tls(tc)) => tc,
        _ => return Err(format!("handle {h} is not a TLS connection")),
    };
    if tc.conn.is_handshaking() {
        if !is_nonblocking(h) {
            tls_handshake_blocking(tc)?;
        } else if !tls_handshake_advance(tc)? {
            return Ok(None);
        }
    }
    // Antes de cifrar datos de aplicación, drena los registros pendientes del handshake.
    tls_flush_writes(tc)?;
    // M285 (raycode): el búfer de texto plano de rustls tiene un tope (64 KiB por defecto). Con
    // `write_all` de golpe, al llenarse devolvía `Ok(0)` → "failed to write whole buffer" para todo
    // envío mayor que el tope sin una lectura entre medias (una petición HTTPS con un cuerpo de
    // 100 KB, p. ej.). Se cifra por trozos: lo que el búfer acepte, se drena al socket, y se sigue.
    // El nativo (StreamOwned) y el intérprete (rustls::Stream) ya lo hacían así.
    let mut off = 0;
    // raysec #234: el giro de abajo respeta el plazo de escritura del handle (en el intérprete el
    // socket es bloqueante y manda su SO_SNDTIMEO; en la VM, este deadline).
    // Si la llamada esperó el handshake, su plazo de escritura corre desde entonces.
    let deadline = match wait {
        Some(w) => w.write_until,
        None => write_deadline(h),
    };
    let blocking_timed = deadline.is_some() && !is_nonblocking(h);
    while off < bytes.len() {
        let n = tc.conn.writer().write(&bytes[off..]).map_err(|e| e.to_string())?;
        off += n;
        tls_flush_writes_timed(tc, blocking_timed, deadline)?;
        if n == 0 && off < bytes.len() {
            if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return Err(WRITE_TIMEOUT_MSG.to_string());
            }
            // El búfer está lleno y no hay nada que escribir: el protocolo espera al peer (el
            // handshake sigue en curso — tras `tls_connect` solo se ha enviado el ClientHello, y el
            // texto plano se cifra cuando llega el ServerHello…). Hay que LEER para avanzarlo. Una
            // lectura pequeña y acotada (el peer responde en cuanto recibe); en WouldBlock se cede.
            match tc.conn.read_tls(&mut tc.sock) {
                Ok(0) => return Err("the connection closed during the write".to_string()),
                Ok(_) => {
                    tc.conn.process_new_packets().map_err(|e| e.to_string())?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
    Ok(Some(bytes.len()))
}
#[cfg(any(not(feature = "net-tls"), target_arch = "wasm32"))]
pub fn tls_write_step(_h: i64, _bytes: &[u8], _wait: Option<&HandshakeWait>) -> Result<Option<usize>, String> { Err(NET_TLS_UNAVAILABLE.to_string()) }

// --- I/O binaria (M16.1c) ---

/// Lee un archivo entero como octetos crudos. Builtin `read_file_bytes`.
pub fn read_file_bytes(path: &str) -> std::io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// M433: un paso del iterador de `split` sobre `text` con el cursor `pos` (byte). Devuelve
/// `(inicio, fin, pos_siguiente)` del trozo o `None` al agotarse; la secuencia de trozos es
/// EXACTAMENTE la de `text.split(sep)` de Rust (incluido el separador vacío: `""`, cada carácter,
/// `""`). El cursor empieza en 0; `len + 2` es el estado terminal.
pub fn split_step(text: &str, sep: &str, pos: usize) -> Option<(usize, usize, usize)> {
    let len = text.len();
    if pos == len + 2 {
        return None;
    }
    if sep.is_empty() {
        // `"ab".split("")` → "", "a", "b", "": pos 0 = el "" inicial; pos p ≥ 1 = carácter en el byte p-1.
        if pos == 0 {
            return Some((0, 0, 1));
        }
        let b = pos - 1;
        if b >= len {
            return Some((len, len, len + 2));
        }
        let k = text[b..].chars().next().map_or(1, char::len_utf8);
        return Some((b, b + k, b + k + 1));
    }
    if pos > len {
        return None;
    }
    // Aguja de un byte → barrido por bytes (M432: `str::find(&str)` construye el buscador two-way en
    // cada paso, y aquí hay un paso por trozo).
    let found = if sep.len() == 1 {
        byte_find(&text[pos..], sep.as_bytes()[0])
    } else {
        text[pos..].find(sep)
    };
    match found {
        Some(i) => Some((pos, pos + i, pos + i + sep.len())),
        None => Some((pos, len, len + 2)),
    }
}

/// M433: lee un archivo de texto entero a un `Arc<str>` (el string de la VM) con UNA sola asignación del
/// tamaño del archivo.
/// `read_to_string` + `Arc::from(String)` dejaban DOS copias vivas a la vez (un JSONL de 366 MB
/// ocupaba 718 MB de pico). El buffer nace puesto a cero (`new_zeroed_slice`) y se
/// llena con `read` hasta el tamaño anunciado; si el archivo cambió de tamaño entre medias (creció o
/// encogió) se recurre a `read_to_string` (correcto, solo más memoria). El error de UTF-8 es el mismo
/// texto que da `read_to_string`.
pub fn read_file_arc_str(path: &str) -> std::io::Result<std::sync::Arc<str>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let Ok(len) = usize::try_from(len) else { return Err(std::io::Error::other("file too large")) };
    // SAFETY: `u8` puesto a cero es un valor válido; `assume_init` no lee nada.
    let mut buf: std::sync::Arc<[u8]> = unsafe { std::sync::Arc::new_zeroed_slice(len).assume_init() };
    {
        let dst = std::sync::Arc::get_mut(&mut buf).expect("fresh Arc has a single owner");
        let mut filled = 0usize;
        while filled < len {
            let n = f.read(&mut dst[filled..])?;
            if n == 0 {
                break; // encogió entre metadata y lectura
            }
            filled += n;
        }
        // ¿Cambió de tamaño (o `metadata` no sabe: tuberías, /dev/stdin, FIFOs)? Se sigue leyendo
        // desde el MISMO handle —lo ya leído y el octeto de sondeo incluidos—; reabrir perdería lo
        // consumido en un stream no re-legible.
        let mut probe = [0u8; 1];
        let more = f.read(&mut probe)?;
        if filled < len || more != 0 {
            let mut v = Vec::with_capacity(filled + more + 4096);
            v.extend_from_slice(&dst[..filled]);
            v.extend_from_slice(&probe[..more]);
            f.read_to_end(&mut v)?;
            let s = String::from_utf8(v).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "stream did not contain valid UTF-8"))?;
            return Ok(std::sync::Arc::from(s));
        }
    }
    if std::str::from_utf8(&buf).is_err() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "stream did not contain valid UTF-8"));
    }
    // SAFETY: `buf` acaba de validarse como UTF-8 y `str` tiene la misma representación que `[u8]`;
    // el puntero conserva longitud y asignación (mismo patrón que `__ray_join` del nativo).
    Ok(unsafe { std::sync::Arc::from_raw(std::sync::Arc::into_raw(buf) as *const str) })
}

/// Escribe octetos crudos a un archivo (lo crea/sobrescribe). Builtin `write_file_bytes`.
pub fn write_file_bytes(path: &str, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

/// Lectura binaria **no bloqueante** del socket (VM, M16.1c): `Ok(Some(datos))` (o `Some(vacío)` en
/// EOF), `Ok(None)` si aún no hay datos (`WouldBlock` → la VM aparca), `Err` en error real.
pub fn socket_read_bytes_nb(h: i64) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    // M56.4: la espera de esta lectura venció (marcada por el scheduler) → error de timeout.
    if take_read_expired(h) {
        return Err(READ_TIMEOUT_MSG.to_string());
    }
    // M100 v2: un pipe de proceso se lee AQUÍ mismo, bajo el lock (la lectura es no-bloqueante por
    // construcción → nunca retiene el registro; clonar, como con Tcp, no hace falta).
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        let mut reg = registry().lock().unwrap();
        if let Some(OpenHandle::Pipe(f)) = reg.open.get_mut(&h) {
            // M175 (Windows): los pipes anónimos no tienen modo no bloqueante — se consulta la
            // disponibilidad (`PeekNamedPipe`) y, sin datos, se aparca como con WouldBlock. Con el
            // otro extremo cerrado, la lectura devuelve el EOF de siempre.
            #[cfg(windows)]
            match ray_runtime::process::pipe_available(f) {
                Ok(0) => return Ok(None),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
                Err(e) => return Err(e.to_string()),
            }
            let mut buf = [0u8; 65536];
            return match f.read(&mut buf) {
                Ok(n) => Ok(Some(buf[..n].to_vec())),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(Some(Vec::new())),
                Err(e) => Err(e.to_string()),
            };
        }
    }
    let mut stream = socket_clone(h)?;
    let mut buf = [0u8; 65536];
    match stream.read(&mut buf) {
        Ok(n) => Ok(Some(buf[..n].to_vec())),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Lectura binaria **bloqueante** del socket (intérprete, M16.1c): una lectura; `Ok(datos)` (vacío en
/// EOF) o `Err`.
pub fn socket_read_bytes_blocking(h: i64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    // M19.4: un handle TLS se lee por la bomba TLS. Sobre el socket bloqueante del intérprete, `read_tls`
    // bloquea (nunca da WouldBlock), así que `tls_read_nb` actúa como lectura bloqueante — salvo con
    // SO_RCVTIMEO puesto (M56.4): entonces un `Ok(None)` solo puede significar que la espera venció.
    if is_tls_handle(h) {
        return match tls_read_nb(h)? {
            Some(data) => Ok(data),
            None => Err(READ_TIMEOUT_MSG.to_string()),
        };
    }
    // M100 v2: un pipe de proceso (fd no-bloqueante por construcción) se lee aquí BLOQUEANDO:
    // reintento en WouldBlock con cesión de 1 ms, SOLTANDO el lock entre intentos. Es el camino
    // del oráculo secuencial; la VM aparca la fibra por la variante nb.
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    loop {
        {
            let mut reg = registry().lock().unwrap();
            match reg.open.get_mut(&h) {
                Some(OpenHandle::Pipe(f)) => {
                    // M175 (Windows): sin datos disponibles, ceder y reintentar (la lectura
                    // bloquearía reteniendo el lock del registro).
                    #[cfg(windows)]
                    if matches!(ray_runtime::process::pipe_available(f), Ok(0)) {
                        drop(reg);
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        continue;
                    }
                    let mut buf = [0u8; 65536];
                    match f.read(&mut buf) {
                        Ok(n) => return Ok(buf[..n].to_vec()),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => return Ok(Vec::new()),
                        Err(e) => return Err(e.to_string()),
                    }
                }
                _ => break,
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let mut stream = socket_clone(h)?;
    let mut buf = [0u8; 65536];
    match stream.read(&mut buf) {
        Ok(n) => Ok(buf[..n].to_vec()),
        // M56.4: con SO_RCVTIMEO puesto (set_read_timeout, motor bloqueante), la espera vencida
        // llega como WouldBlock/TimedOut (según SO) → el mismo mensaje que en la VM.
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
            Err(READ_TIMEOUT_MSG.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

// --- Sockets no bloqueantes para el scheduler de la VM (M15.5) ---
//
// El intérprete usa los sockets BLOQUEANTES de arriba (un solo hilo). La VM los voltea a NO bloqueantes
// con `set_nonblocking` y usa estos helpers, que devuelven `Ok(None)` para señalar `WouldBlock` (la VM
// aparca la fibra y reintenta). Así `tcp_accept`/`socket_read` ceden al scheduler en vez de bloquear.

// --- Timeout de lectura de sockets (M56.4) ---
//
// `__socket_set_read_timeout(h, ms)` fija cuánto puede esperar UNA lectura del socket `h` (ms <= 0
// lo quita). Dos mecanismos según el motor:
//   - **VM** (sockets no bloqueantes): el timeout vive en `read_timeouts()`; al aparcar una fibra
//     por lectura, el scheduler calcula su *deadline* (`read_deadline`) y el poller espera como
//     mucho hasta el más próximo. Al vencer, marca el handle (`mark_read_timeout`) y despierta la
//     fibra: la lectura re-ejecutada consume la marca (`take_read_expired`) y devuelve el error.
//   - **Intérprete** (sockets bloqueantes): se aplica el `SO_RCVTIMEO` real del SO; la lectura
//     bloqueante mapea `WouldBlock`/`TimedOut` al mismo mensaje.
// En plataformas sin poller (busy-poll de respaldo) el timeout de la VM no vence (cada re-aparcado
// renueva el deadline): degradación documentada, macOS/Linux tienen poller real.

/// El mensaje del timeout de lectura (idéntico en ambos motores).
pub const READ_TIMEOUT_MSG: &str = "read timeout";
/// IDEAS §117: el peer cerró el TCP durante el handshake TLS (mismo texto que `ray_runtime::tls`).
pub const TLS_HANDSHAKE_EOF: &str = "tls: the peer closed the connection during the handshake";

/// El texto de un error de I/O TLS: un `UnexpectedEof` MIENTRAS el handshake sigue en curso es
/// [`TLS_HANDSHAKE_EOF`]; lo demás, el mensaje del SO/rustls. Para toda llamada que conduce el
/// handshake (lectura, escritura, `complete_io`), igual que el nativo.
#[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
fn tls_io_err(e: &std::io::Error, handshaking: bool) -> String {
    if handshaking && e.kind() == std::io::ErrorKind::UnexpectedEof { TLS_HANDSHAKE_EOF.to_string() } else { e.to_string() }
}

/// El mensaje del timeout de escritura (raysec #234; idéntico en los tres motores).
pub const WRITE_TIMEOUT_MSG: &str = "write timeout";

/// handle → timeout de ESCRITURA en ms (raysec #234). Mismo modelo que `read_timeouts`: en la VM
/// lo aplica el scheduler al aparcar la fibra por escritura (`park_write` con `write_deadline`); en
/// el intérprete, el SO_SNDTIMEO real; el nativo lleva su propia tabla emitida (`__ray_wr_to`).
fn write_timeouts() -> &'static std::sync::Mutex<std::collections::HashMap<i64, u64>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, u64>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// Fija (ms > 0) o quita (ms <= 0) el timeout de escritura del socket `h`. Total. Builtin
/// `__socket_set_write_timeout`.
pub fn socket_set_write_timeout(h: i64, ms: i64) {
    if ms > 0 {
        write_timeouts().lock().unwrap().insert(h, ms as u64);
    } else {
        write_timeouts().lock().unwrap().remove(&h);
    }
    // El SO_SNDTIMEO real, para los sockets BLOQUEANTES del intérprete (inofensivo en la VM).
    let dur = if ms > 0 { Some(std::time::Duration::from_millis(ms as u64)) } else { None };
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => {
            let _ = s.set_write_timeout(dur);
        }
        #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
        Some(OpenHandle::Tls(tc)) => {
            let _ = tc.sock.set_write_timeout(dur);
        }
        _ => {}
    }
}

/// El deadline absoluto de la escritura en curso del handle, si tiene timeout (lo consulta la VM al
/// aparcar una fibra por escritura).
pub fn write_deadline(h: i64) -> Option<std::time::Instant> {
    write_timeouts()
        .lock()
        .unwrap()
        .get(&h)
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(*ms))
}

/// handle → timeout de lectura en ms (los sockets sin entrada no tienen timeout).
fn read_timeouts() -> &'static std::sync::Mutex<std::collections::HashMap<i64, u64>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, u64>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// handles cuya espera de lectura venció (marcados por el scheduler, consumidos por la lectura).
fn read_expired() -> &'static std::sync::Mutex<std::collections::HashSet<i64>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<i64>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// M203 (feedback 23 de ray-remote): activa (`on`) o desactiva `TCP_NODELAY` en el socket `h` —
/// sin Nagle, cada escritura pequeña sale ya en vez de esperar hasta 40 ms al ACK anterior; lo
/// primero que activa un cliente interactivo (VNC, SSH, juegos). TCP y TLS (su socket subyacente);
/// total: otro handle se ignora. Builtin `__socket_set_nodelay`.
pub fn socket_set_nodelay(h: i64, on: bool) {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => {
            let _ = s.set_nodelay(on);
        }
        #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
        Some(OpenHandle::Tls(tc)) => {
            let _ = tc.sock.set_nodelay(on);
        }
        _ => {}
    }
}

/// M207 (feedback de ray-remote): activa (`on`) o desactiva `SO_KEEPALIVE` en el socket `h` — el SO
/// sondea la conexión ociosa y la da por caída si el peer desapareció (un túnel remoto abierto
/// horas lo necesita para no quedarse colgado en un `recv` eterno). TCP y TLS; total. La std de
/// Rust no expone la opción → `setsockopt` a mano, como hace `poll.rs` con sus `extern`.
/// Builtin `__socket_set_keepalive`.
pub fn socket_set_keepalive(h: i64, on: bool) {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => set_keepalive_raw(s, on),
        #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
        Some(OpenHandle::Tls(tc)) => set_keepalive_raw(&tc.sock, on),
        _ => {}
    }
}

#[cfg(unix)]
fn set_keepalive_raw(s: &std::net::TcpStream, on: bool) {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: u32) -> i32;
    }
    // M330 D3b: Android (bionic) lleva los valores de Linux — la toolchain ahora también corre ahí.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SOL_SOCKET: i32 = 1;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SO_KEEPALIVE: i32 = 9;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const SOL_SOCKET: i32 = 0xffff;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const SO_KEEPALIVE: i32 = 0x0008;
    let v: i32 = if on { 1 } else { 0 };
    // SAFETY: fd válido mientras `s` viva; el puntero apunta a un i32 local del tamaño declarado.
    unsafe {
        setsockopt(s.as_raw_fd(), SOL_SOCKET, SO_KEEPALIVE, &v as *const i32 as *const core::ffi::c_void, 4);
    }
}

#[cfg(windows)]
fn set_keepalive_raw(s: &std::net::TcpStream, on: bool) {
    use std::os::windows::io::AsRawSocket;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn setsockopt(s: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32;
    }
    const SOL_SOCKET: i32 = 0xffff;
    const SO_KEEPALIVE: i32 = 0x0008;
    let v: i32 = if on { 1 } else { 0 };
    // SAFETY: socket válido mientras `s` viva; el puntero apunta a un i32 local del tamaño declarado.
    unsafe {
        setsockopt(s.as_raw_socket() as usize, SOL_SOCKET, SO_KEEPALIVE, &v as *const i32 as *const u8, 4);
    }
}

#[cfg(not(any(unix, windows)))]
fn set_keepalive_raw(_s: &std::net::TcpStream, _on: bool) {}

/// raystat #208: pide `bytes` de búfer de envío (`send`) o de recepción (SO_SNDBUF/SO_RCVBUF) para el
/// socket `h` (TCP o UDP) y devuelve el tamaño que el kernel dejó (Linux lo dobla y lo acota a
/// `net.core.rmem_max`); `-1` si el handle no es un socket o el SO lo rechaza. Builtin
/// `__socket_set_buffer`; el nativo emite el mismo código (`__ray_sock_buffer`).
pub fn socket_set_buffer(h: i64, send: bool, bytes: i64) -> i64 {
    let reg = registry().lock().unwrap();
    #[cfg(unix)]
    use std::os::fd::AsRawFd as _;
    #[cfg(windows)]
    use std::os::windows::io::AsRawSocket as _;
    #[cfg(unix)]
    let fd = match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => s.as_raw_fd(),
        Some(OpenHandle::Udp(s)) => s.as_raw_fd(),
        _ => return -1,
    };
    #[cfg(windows)]
    let fd = match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => s.as_raw_socket() as usize,
        Some(OpenHandle::Udp(s)) => s.as_raw_socket() as usize,
        _ => return -1,
    };
    #[cfg(any(unix, windows))]
    {
        sock_buffer_raw(fd, send, bytes)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (reg, send, bytes);
        -1
    }
}

#[cfg(unix)]
fn sock_buffer_raw(fd: i32, send: bool, bytes: i64) -> i64 {
    unsafe extern "C" {
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: u32) -> i32;
        fn getsockopt(fd: i32, level: i32, name: i32, value: *mut core::ffi::c_void, len: *mut u32) -> i32;
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const OPTS: (i32, i32, i32) = (1, 7, 8);
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const OPTS: (i32, i32, i32) = (0xffff, 0x1001, 0x1002);
    let name = if send { OPTS.1 } else { OPTS.2 };
    let v: i32 = bytes.clamp(0, i32::MAX as i64) as i32;
    let mut got: i32 = 0;
    let mut len: u32 = 4;
    // SAFETY: fd válido mientras viva el socket del registro; punteros a i32 locales del tamaño declarado.
    unsafe {
        if setsockopt(fd, OPTS.0, name, &v as *const i32 as *const core::ffi::c_void, 4) != 0 {
            return -1;
        }
        if getsockopt(fd, OPTS.0, name, &mut got as *mut i32 as *mut core::ffi::c_void, &mut len) != 0 {
            return -1;
        }
    }
    got as i64
}

#[cfg(windows)]
fn sock_buffer_raw(sock: usize, send: bool, bytes: i64) -> i64 {
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn setsockopt(s: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32;
        fn getsockopt(s: usize, level: i32, name: i32, value: *mut u8, len: *mut i32) -> i32;
    }
    let name = if send { 0x1001 } else { 0x1002 };
    let v: i32 = bytes.clamp(0, i32::MAX as i64) as i32;
    let mut got: i32 = 0;
    let mut len: i32 = 4;
    // SAFETY: socket válido mientras viva en el registro; punteros a i32 locales del tamaño declarado.
    unsafe {
        if setsockopt(sock, 0xffff, name, &v as *const i32 as *const u8, 4) != 0 {
            return -1;
        }
        if getsockopt(sock, 0xffff, name, &mut got as *mut i32 as *mut u8, &mut len) != 0 {
            return -1;
        }
    }
    got as i64
}

/// Fija (ms > 0) o quita (ms <= 0) el timeout de lectura del socket `h`. Total: un handle que no
/// es un socket se ignora. Builtin `__socket_set_read_timeout`.
pub fn socket_set_read_timeout(h: i64, ms: i64) {
    if ms > 0 {
        read_timeouts().lock().unwrap().insert(h, ms as u64);
    } else {
        read_timeouts().lock().unwrap().remove(&h);
        read_expired().lock().unwrap().remove(&h);
    }
    // El SO_RCVTIMEO real, para los sockets BLOQUEANTES del intérprete (en los no bloqueantes de
    // la VM no aplica; ponerlo es inofensivo).
    let dur = if ms > 0 { Some(std::time::Duration::from_millis(ms as u64)) } else { None };
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => {
            let _ = s.set_read_timeout(dur);
        }
        #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
        Some(OpenHandle::Tls(tc)) => {
            let _ = tc.sock.set_read_timeout(dur);
        }
        // M121: el timeout de lectura aplica también a UDP (`udp_recv_from` vence con
        // "read timeout"); en la VM el SO_RCVTIMEO es inerte (socket no bloqueante) y manda
        // `read_timeouts()`, como en TCP.
        Some(OpenHandle::Udp(s)) => {
            let _ = s.set_read_timeout(dur);
        }
        _ => {}
    }
}

/// El deadline absoluto de la próxima lectura del handle, si tiene timeout (lo consulta la VM al
/// aparcar una fibra por lectura).
pub fn read_deadline(h: i64) -> Option<std::time::Instant> {
    read_timeouts()
        .lock()
        .unwrap()
        .get(&h)
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(*ms))
}

/// Marca que la espera de lectura del handle venció (la pone el scheduler al expirar el deadline).
pub fn mark_read_timeout(h: i64) {
    read_expired().lock().unwrap().insert(h);
}

/// M107.2: consume la marca de timeout del PSEUDO-HANDLE de stdin (la mira el opcode
/// `StdinReadTimeout` re-ejecutado al despertar). Envoltorio público de `take_read_expired`.
pub fn take_read_timeout(h: i64) -> bool {
    take_read_expired(h)
}

/// Consume la marca de timeout del handle (la mira la lectura re-ejecutada al despertar).
fn take_read_expired(h: i64) -> bool {
    read_expired().lock().unwrap().remove(&h)
}

/// M170b: los handles que la VM puso en modo no bloqueante. Las operaciones de socket CLONAN el
/// socket (`try_clone`) para no retener el lock del registro mientras bloquean; en unix el fd
/// duplicado comparte el modo (`O_NONBLOCK` vive en la descripción abierta), pero en Windows
/// `WSADuplicateSocket` crea un socket NUEVO en modo bloqueante — el clon de un listener no
/// bloqueante hacía un `accept` bloqueante y dejaba mudo al único worker (docs/windows.md 3.6).
/// Los clones consultan aquí y re-aplican el modo.
fn nonblocking_handles() -> &'static std::sync::Mutex<std::collections::HashSet<i64>> {
    static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<i64>>> = std::sync::OnceLock::new();
    SET.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn is_nonblocking(h: i64) -> bool {
    nonblocking_handles().lock().unwrap().contains(&h)
}

/// Pone el socket (conexión o escucha) del handle `h` en modo **no bloqueante** (M15.5). Lo llama la VM
/// tras crear el socket; el intérprete nunca, así que sus sockets siguen bloqueantes.
pub fn set_nonblocking(h: i64) -> Result<(), String> {
    let reg = registry().lock().unwrap();
    let r = match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => s.set_nonblocking(true).map_err(|e| e.to_string()),
        Some(OpenHandle::Listener(l)) => l.set_nonblocking(true).map_err(|e| e.to_string()),
        Some(OpenHandle::Udp(s)) => s.set_nonblocking(true).map_err(|e| e.to_string()),
        _ => Err(format!("handle {} is not a socket", h)),
    };
    if r.is_ok() {
        nonblocking_handles().lock().unwrap().insert(h);
    }
    r
}

/// M17: el descriptor de archivo crudo (`RawFd`, un `i32` en Unix) del socket detrás del handle, para
/// registrarlo en el poller (`kqueue`/`epoll`). `None` si el handle no es un socket o la plataforma no
/// es Unix (allí el scheduler cae al busy-poll de M15.5, que no necesita fds).
#[cfg(unix)]
pub fn raw_fd(h: i64) -> Option<i32> {
    use std::os::unix::io::AsRawFd;
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => Some(s.as_raw_fd()),
        Some(OpenHandle::Listener(l)) => Some(l.as_raw_fd()),
        // M19.4b: el fd del socket subyacente de una conexión TLS, para aparcar la fibra en el poller.
        #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
        Some(OpenHandle::Tls(tc)) => Some(tc.sock.as_raw_fd()),
        Some(OpenHandle::Udp(s)) => Some(s.as_raw_fd()), // M20.11: cesión de udp_recv_from
        // M100 v2: el fd del pipe de un hijo, para que la bomba aparque la fibra en el poller.
        Some(OpenHandle::Pipe(f)) => Some(f.as_raw_fd()),
        // M100 v3: el fd del stdin de un hijo vivo, para aparcar por interés de ESCRITURA.
        Some(OpenHandle::PipeW(f)) => Some(f.as_raw_fd()),
        _ => None,
    }
}
// M174 (Windows, docs/windows.md W5): el SOCKET del handle, como i32, para `poll::wait` (WSAPoll).
// Los valores de SOCKET son pequeños en la práctica; si no cupiera, `None` y el scheduler cae al
// busy-poll de respaldo (M170), que sigue siendo correcto.
#[cfg(all(windows, not(target_arch = "wasm32")))]
pub fn raw_fd(h: i64) -> Option<i32> {
    use std::os::windows::io::AsRawSocket;
    let reg = registry().lock().unwrap();
    let sock = match reg.open.get(&h) {
        Some(OpenHandle::Tcp(s)) => s.as_raw_socket(),
        Some(OpenHandle::Listener(l)) => l.as_raw_socket(),
        #[cfg(feature = "net-tls")]
        Some(OpenHandle::Tls(tc)) => tc.sock.as_raw_socket(),
        Some(OpenHandle::Udp(s)) => s.as_raw_socket(),
        _ => return None,
    };
    i32::try_from(sock).ok().filter(|fd| *fd > 0)
}
#[cfg(not(any(unix, all(windows, not(target_arch = "wasm32")))))]
pub fn raw_fd(_h: i64) -> Option<i32> {
    None
}

/// Lectura **no bloqueante**: `Ok(Some(datos))` (o `Some("")` en EOF), `Ok(None)` si aún no hay datos
/// (`WouldBlock` → la VM aparca), `Err` en error real (M15.5).
pub fn socket_read_nb(h: i64) -> Result<Option<String>, String> {
    use std::io::Read;
    // M56.4: la espera de esta lectura venció (marcada por el scheduler) → error de timeout.
    if take_read_expired(h) {
        return Err(READ_TIMEOUT_MSG.to_string());
    }
    // M351: handle TLS → la misma bomba que `socket_read_bytes_nb` (paridad string/bytes).
    if is_tls_handle(h) {
        return tls_read_nb(h).map(|o| o.map(|b| String::from_utf8_lossy(&b).into_owned()));
    }
    let mut stream = socket_clone(h)?;
    let mut buf = [0u8; 65536];
    match stream.read(&mut buf) {
        Ok(n) => Ok(Some(String::from_utf8_lossy(&buf[..n]).into_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Accept **no bloqueante**: `Ok(Some(handle))` con la conexión (ya puesta en no bloqueante),
/// `Ok(None)` si no hay ninguna pendiente (`WouldBlock`), `Err` en error real (M15.5).
pub fn tcp_accept_nb(h: i64) -> Result<Option<i64>, String> {
    let listener = {
        let reg = registry().lock().unwrap();
        match reg.open.get(&h) {
            Some(OpenHandle::Listener(l)) => l.try_clone().map_err(|e| e.to_string())?,
            Some(_) => return Err(format!("handle {} is not a listening socket", h)),
            None => return Err(format!("invalid handle: {}", h)),
        }
    };
    if is_nonblocking(h) {
        listener.set_nonblocking(true).map_err(|e| e.to_string())?; // M170b: Windows no lo hereda
    }
    match listener.accept() {
        Ok((stream, _)) => {
            let _ = stream.set_nodelay(true); // Nagle+delayed-ACK (M96b)
            stream.set_nonblocking(true).map_err(|e| e.to_string())?;
            let mut reg = registry().lock().unwrap();
            let id = reg.next;
            reg.next += 1;
            reg.open.insert(id, OpenHandle::Tcp(stream));
            // M170b: la conexión aceptada nace no bloqueante → sus clones (lecturas) deben heredarlo.
            nonblocking_handles().lock().unwrap().insert(id);
            Ok(Some(id))
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

// --- Servidor TCP (M15.3) ---

/// Hace *bind* + *listen* en `host:port` (con `port=0` el SO asigna un puerto efímero) y devuelve un
/// handle de escucha (M15.3).
pub fn tcp_listen(host: &str, port: i64) -> Result<i64, String> {
    let listener = adopt_or_bind(host, port)?;
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Listener(listener));
    Ok(id)
}

/// M92.3 (socket-activation para `ray dev`): si el proceso heredó un socket de escucha del supervisor
/// (`RAY_LISTEN_FD` + `RAY_LISTEN_ADDR` == `host:port`), lo **ADOPTA** (`from_raw_fd`) en vez de hacer
/// `bind` → el socket lo retiene el supervisor entre reinicios (cero conexiones rechazadas, cero re-bind).
/// La adopción es una sola vez por proceso (un `AtomicBool`; un segundo `tcp_listen` del mismo addr hace
/// bind normal → `EADDRINUSE`, correcto). Sin herencia, o en no-unix, es el `bind` de siempre.
fn adopt_or_bind(host: &str, port: i64) -> Result<std::net::TcpListener, String> {
    #[cfg(unix)]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ADOPTED: AtomicBool = AtomicBool::new(false);
        if let (Ok(fd_s), Ok(addr)) = (std::env::var("RAY_LISTEN_FD"), std::env::var("RAY_LISTEN_ADDR"))
            && addr == format!("{host}:{port}")
            && let Ok(fd) = fd_s.parse::<i32>()
            && ADOPTED
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            use std::os::unix::io::FromRawFd;
            unsafe extern "C" {
                fn fcntl(fd: i32, cmd: i32, ...) -> i32;
            }
            const F_SETFD: i32 = 2;
            const FD_CLOEXEC: i32 = 1;
            // SAFETY: el fd lo dup2-eó el supervisor a este número (RAY_LISTEN_FD) antes del exec, es un
            // socket de escucha válido, y `ADOPTED` garantiza que solo un `TcpListener` toma su propiedad.
            let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
            // El supervisor lo pasó SIN FD_CLOEXEC (tenía que sobrevivir a nuestro exec). Ya adoptado, se
            // re-pone: si este programa lanza procesos (std/process, M100), los hijos NO deben heredar el
            // socket de escucha (IDEAS §53.4: un nieto vivo retendría el puerto tras el reinicio).
            // SAFETY: fcntl sobre un fd válido que acabamos de adoptar; F_SETFD solo toca las flags del fd.
            let _ = unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) };
            return Ok(listener);
        }
    }
    // M172 (Windows, W3): el supervisor marcó HEREDABLE el handle del socket y pasó su valor en
    // `RAY_LISTEN_FD` (los handles heredados conservan el número). Se adopta con `from_raw_socket`
    // tras validarlo (`local_addr`): si no es un socket vivo en este proceso —un LSP no-IFS, o el
    // valor llegó de otro lado—, se cae al `bind` normal en vez de fallar en el primer `accept`.
    #[cfg(windows)]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ADOPTED: AtomicBool = AtomicBool::new(false);
        if let (Ok(sock_s), Ok(addr)) = (std::env::var("RAY_LISTEN_FD"), std::env::var("RAY_LISTEN_ADDR"))
            && addr == format!("{host}:{port}")
            && let Ok(sock) = sock_s.parse::<u64>()
            && ADOPTED
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            use std::os::windows::io::{AsRawSocket, FromRawSocket};
            // Winsock se inicializa (WSAStartup) en el primer socket que crea std; un socket
            // ADOPTADO no pasa por ahí, así que se fuerza con uno desechable antes de usarlo.
            let _ = std::net::UdpSocket::bind("127.0.0.1:0");
            // SAFETY: el handle lo heredamos del supervisor (marcado heredable antes del spawn) y
            // `ADOPTED` garantiza que solo un `TcpListener` toma su propiedad. Si el valor no fuera
            // un socket, `local_addr` falla y el listener se descarta (cerrar un handle inválido
            // solo devuelve error).
            let listener = unsafe { std::net::TcpListener::from_raw_socket(sock) };
            if listener.local_addr().is_ok() {
                // Ya adoptado, deja de ser heredable: los procesos que lance este programa no deben
                // quedarse con el socket de escucha (IDEAS §53.4, como el FD_CLOEXEC de unix).
                crate::dev_host::win::set_inheritable(listener.as_raw_socket() as usize, false);
                return Ok(listener);
            }
            eprintln!("[dev] the inherited listener is not usable in this process; binding {host}:{port} instead");
            std::mem::forget(listener); // no es nuestro: no cerrar un handle ajeno por error
        }
    }
    std::net::TcpListener::bind((host, port as u16)).map_err(|e| e.to_string())
}

/// Bloquea hasta una conexión entrante en el handle de escucha `h` y devuelve un handle de conexión
/// (un socket normal). Clona el listener para no retener el lock durante el `accept()` bloqueante (M15.3).
pub fn tcp_accept(h: i64) -> Result<i64, String> {
    let listener = {
        let reg = registry().lock().unwrap();
        match reg.open.get(&h) {
            Some(OpenHandle::Listener(l)) => l.try_clone().map_err(|e| e.to_string())?,
            Some(_) => return Err(format!("handle {} is not a listening socket", h)),
            None => return Err(format!("invalid handle: {}", h)),
        }
    };
    if is_nonblocking(h) {
        listener.set_nonblocking(true).map_err(|e| e.to_string())?; // M170b: Windows no lo hereda
    }
    // M306 (IDEAS §97 #14): `set_read_timeout(listener, ms)` aplica también al accept (la doc lo
    // prometía: "cualquier espera bloqueante del handle"). SO_RCVTIMEO no vale para accept en
    // todos los SO (BSD/macOS lo ignora), así que el plazo se aplica a mano: accept no bloqueante
    // + espera corta hasta el deadline → "read timeout".
    let timeout_ms = read_timeouts().lock().unwrap().get(&h).copied();
    let (stream, _addr) = match timeout_ms {
        None => listener.accept().map_err(|e| e.to_string())?,
        Some(ms) => {
            // El flag no-bloqueante es de la open file description: el clon lo comparte con el
            // listener del registro → se repone al salir (si no, el siguiente accept sin plazo
            // fallaría con WouldBlock).
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            let restore = |l: &std::net::TcpListener| {
                if !is_nonblocking(h) {
                    let _ = l.set_nonblocking(false);
                }
            };
            loop {
                match listener.accept() {
                    Ok(pair) => {
                        restore(&listener);
                        break pair;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => {
                        if std::time::Instant::now() >= deadline {
                            restore(&listener);
                            return Err(READ_TIMEOUT_MSG.to_string());
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(e) => {
                        restore(&listener);
                        return Err(e.to_string());
                    }
                }
            }
        }
    };
    let _ = stream.set_nodelay(true); // Nagle+delayed-ACK (M96b)
    if timeout_ms.is_some() && !is_nonblocking(h) {
        let _ = stream.set_nonblocking(false); // el clon heredó el no-bloqueante del plazo
    }
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Tcp(stream));
    Ok(id)
}

// ── M306 (IDEAS §97 #15): connect con plazo SIN retener al worker de la VM ───────────────────
//
// `TcpStream::connect_timeout` es bloqueante y el std no expone el connect no-bloqueante
// (EINPROGRESS + interés de escritura + SO_ERROR); un dial desde una malla de fibras (msg)
// congelaba a todas las demás mientras esperaba. La forma: el connect corre en un hilo
// auxiliar y la fibra APARCA sobre un socket UDP "waker" (registrado como handle: el poller
// —kqueue/epoll/WSAPoll— lo entiende en los tres SO); al terminar, el hilo manda un datagrama y
// la fibra despierta, recoge el resultado (`tcp_connect_finish`) y cierra el waker.
struct PendingConnect {
    result: std::sync::Mutex<Option<Result<std::net::TcpStream, String>>>,
}

fn pending_connects() -> &'static std::sync::Mutex<std::collections::HashMap<i64, std::sync::Arc<PendingConnect>>> {
    static P: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, std::sync::Arc<PendingConnect>>>> = std::sync::OnceLock::new();
    P.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Arranca un connect (con plazo `ms`, o sin plazo si `ms <= 0`) en un hilo auxiliar; devuelve el
/// handle del socket waker sobre el que la fibra debe aparcar (interés de lectura).
pub fn tcp_connect_begin(host: &str, port: i64, ms: i64) -> Result<i64, String> {
    let waker = std::net::UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    udp_disable_connreset(&waker);
    let addr = waker.local_addr().map_err(|e| e.to_string())?;
    let notifier = std::net::UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let _ = waker.set_nonblocking(true);
    let wh = {
        let mut reg = registry().lock().unwrap();
        let id = reg.next;
        reg.next += 1;
        reg.open.insert(id, OpenHandle::Udp(waker));
        id
    };
    let slot = std::sync::Arc::new(PendingConnect { result: std::sync::Mutex::new(None) });
    pending_connects().lock().unwrap().insert(wh, slot.clone());
    let host = host.to_string();
    std::thread::spawn(move || {
        // M355: el stream NO se registra aquí — `tcp_connect_finish` lo instala bajo el id del waker.
        *slot.result.lock().unwrap() = Some(dial_stream(&host, port, ms));
        let _ = notifier.send_to(&[1u8], addr);
    });
    Ok(wh)
}

/// El resultado del connect arrancado con [`tcp_connect_begin`], si ya terminó (`None` = sigue
/// en curso: la fibra vuelve a aparcar). Al entregarlo, cierra el waker.
///
/// M355: la conexión hereda el ID del waker (el stream sustituye al socket UDP en el registro), y
/// un dial fallido devuelve su id si nadie reservó otro después. Así un connect consume los mismos
/// ids que el camino bloqueante del intérprete — los handles son observables (`print(h)`, mensajes
/// `handle N is not…`) y los motores deben coincidir.
pub fn tcp_connect_finish(wh: i64) -> Option<Result<i64, String>> {
    let slot = pending_connects().lock().unwrap().get(&wh).cloned()?;
    let done = slot.result.lock().unwrap().take()?;
    pending_connects().lock().unwrap().remove(&wh);
    Some(match done {
        Ok(stream) => {
            let _ = stream.set_nonblocking(true); // como TcpConnect en la VM: las lecturas aparcan
            registry().lock().unwrap().open.insert(wh, OpenHandle::Tcp(stream)); // suelta el waker
            nonblocking_handles().lock().unwrap().insert(wh);
            Ok(wh)
        }
        Err(e) => {
            close_handle(wh);
            let mut reg = registry().lock().unwrap();
            if reg.next == wh + 1 {
                reg.next = wh;
            }
            Err(e)
        }
    })
}

/// El puerto local de un socket de escucha o de conexión; `0` si el handle no es un socket o falla.
/// Útil para descubrir el puerto efímero tras `tcp_listen(host, 0)` (M15.3). Total.
pub fn local_port(h: i64) -> i64 {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Listener(l)) => l.local_addr().map(|a| a.port() as i64).unwrap_or(0),
        Some(OpenHandle::Tcp(s)) => s.local_addr().map(|a| a.port() as i64).unwrap_or(0),
        Some(OpenHandle::Udp(s)) => s.local_addr().map(|a| a.port() as i64).unwrap_or(0),
        _ => 0,
    }
}

// --- UDP (M20.8) ---
//
// Sockets sin conexión sobre `std::net::UdpSocket`, cero deps. El handle vive en el mismo registro.
// A diferencia de TCP, cada datagrama lleva su remitente → `udp_recv_from` devuelve (host, puerto,
// datos). La cesión cooperativa llegó en M20.11 (VM: no-bloqueante + aparcado de fibra) y F4
// (nativo con fibras); el intérprete (oráculo mono-hilo) usa el camino bloqueante. M121: el
// timeout de lectura por handle (`net.set_read_timeout`, M56.4) aplica también a UDP en los tres
// motores — una espera vencida devuelve `Err("read timeout")`, como en TCP.

/// M174 (Windows, docs/windows.md 3.6): un ICMP "port unreachable" previo hacía que el siguiente
/// `recv` UDP fallara con WSAECONNRESET (10054) — comportamiento documentado de Winsock que Linux no
/// tiene (simplemente espera). `SIO_UDP_CONNRESET = FALSE` lo desactiva al crear el socket; así los
/// programas UDP (`udp_demo`, `dns_demo`) se comportan igual en las tres plataformas.
#[cfg(windows)]
fn udp_disable_connreset(sock: &std::net::UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAIoctl(
            s: usize,
            code: u32,
            inbuf: *const core::ffi::c_void,
            inlen: u32,
            outbuf: *mut core::ffi::c_void,
            outlen: u32,
            returned: *mut u32,
            overlapped: *mut core::ffi::c_void,
            routine: *const core::ffi::c_void,
        ) -> i32;
    }
    const SIO_UDP_CONNRESET: u32 = 0x9800_000C;
    let off: u32 = 0; // BOOL FALSE
    let mut returned = 0u32;
    // SAFETY: WSAIoctl sobre un socket propio; `off` y `returned` viven durante la llamada; sin
    // buffer de salida ni E/S solapada. Un fallo solo deja el comportamiento de Winsock de siempre.
    let _ = unsafe {
        WSAIoctl(
            sock.as_raw_socket() as usize,
            SIO_UDP_CONNRESET,
            &off as *const u32 as *const core::ffi::c_void,
            4,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
}
#[cfg(not(windows))]
fn udp_disable_connreset(_sock: &std::net::UdpSocket) {}

/// Enlaza un socket UDP a `host:port` (port=0 → efímero, consultable con `local_port`) (M20.8).
pub fn udp_bind(host: &str, port: i64) -> Result<i64, String> {
    let sock = std::net::UdpSocket::bind((host, port as u16)).map_err(|e| e.to_string())?;
    udp_disable_connreset(&sock);
    let mut reg = registry().lock().unwrap();
    let id = reg.next;
    reg.next += 1;
    reg.open.insert(id, OpenHandle::Udp(sock));
    Ok(id)
}

/// Envía `data` al destino `host:port` desde el socket UDP `h`; `Ok(nº de octetos enviados)` (M20.8).
pub fn udp_send_to(h: i64, host: &str, port: i64, data: &[u8]) -> Result<usize, String> {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Udp(s)) => s.send_to(data, (host, port as u16)).map_err(|e| e.to_string()),
        Some(_) => Err(format!("handle {} is not a UDP socket", h)),
        None => Err(format!("invalid handle: {}", h)),
    }
}

/// Recibe un datagrama del socket UDP `h` (bloqueante); `Ok((host, puerto, datos))` del remitente
/// (M20.8). Clona el socket para no retener el lock del registro durante la espera (como en TCP).
pub fn udp_recv_from(h: i64) -> Result<(String, i64, Vec<u8>), String> {
    let sock = {
        let reg = registry().lock().unwrap();
        match reg.open.get(&h) {
            Some(OpenHandle::Udp(s)) => s.try_clone().map_err(|e| e.to_string())?,
            Some(_) => return Err(format!("handle {} is not a UDP socket", h)),
            None => return Err(format!("invalid handle: {}", h)),
        }
    };
    if is_nonblocking(h) {
        sock.set_nonblocking(true).map_err(|e| e.to_string())?; // M170b: Windows no lo hereda
    }
    let mut buf = vec![0u8; 65536]; // un datagrama UDP cabe de sobra en 64 KiB
    let (n, addr) = match sock.recv_from(&mut buf) {
        Ok(r) => r,
        // M121: con SO_RCVTIMEO puesto (set_read_timeout, motor bloqueante), la espera vencida
        // llega como WouldBlock/TimedOut (según SO) → el mismo mensaje estable que en TCP/VM.
        Err(ref e)
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut =>
        {
            return Err(READ_TIMEOUT_MSG.to_string());
        }
        Err(e) => return Err(e.to_string()),
    };
    buf.truncate(n);
    Ok((addr.ip().to_string(), addr.port() as i64, buf))
}

/// Variante NO bloqueante de `udp_recv_from` para la VM (M20.11): `Ok(None)` si no hay datagrama listo
/// (`WouldBlock`) → la VM aparca la fibra en el fd y reintenta, como `socket_read_bytes_nb`.
pub fn udp_recv_from_nb(h: i64) -> Result<Option<(String, i64, Vec<u8>)>, String> {
    // M121/M56.4: la espera de esta lectura venció (marcada por el scheduler al expirar el
    // deadline del aparcado) → error de timeout, como en las lecturas TCP/TLS.
    if take_read_expired(h) {
        return Err(READ_TIMEOUT_MSG.to_string());
    }
    let sock = {
        let reg = registry().lock().unwrap();
        match reg.open.get(&h) {
            Some(OpenHandle::Udp(s)) => s.try_clone().map_err(|e| e.to_string())?,
            Some(_) => return Err(format!("handle {} is not a UDP socket", h)),
            None => return Err(format!("invalid handle: {}", h)),
        }
    };
    if is_nonblocking(h) {
        sock.set_nonblocking(true).map_err(|e| e.to_string())?; // M170b: Windows no lo hereda
    }
    let mut buf = vec![0u8; 65536];
    match sock.recv_from(&mut buf) {
        Ok((n, addr)) => {
            buf.truncate(n);
            Ok(Some((addr.ip().to_string(), addr.port() as i64, buf)))
        }
        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Lista los nombres de las entradas de un directorio (M11.7c). Helper compartido por ambos motores
/// (`__list_dir`). Ordenados para que el resultado sea **determinista** (el sistema no garantiza orden).
pub fn list_dir(path: &str) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(path)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Ok(names)
}

/// Repite `s` `n` veces (`n <= 0` → `""`) (M11.7a). Helper compartido.
pub fn repeat_str(s: &str, n: i64) -> String {
    if n <= 0 {
        String::new()
    } else {
        s.repeat(n as usize)
    }
}

// --- Helpers de las reglas ---

/// Error de aridad "espera N argumento(s), se le pasaron M".
fn arity(a: &[Type], n: usize, name: &str, detail: &str) -> Result<(), BuiltinError> {
    if a.len() != n {
        let plural = if n == 1 { "argument" } else { "arguments" };
        return Err((None, format!("{} expects {} {}{}, received {}", name, n, plural, detail, a.len())));
    }
    Ok(())
}

/// Error de aridad para builtins sin argumentos.
fn nullary(a: &[Type], name: &str) -> Result<(), BuiltinError> {
    if !a.is_empty() {
        return Err((None, format!("{} expects no arguments, received {}", name, a.len())));
    }
    Ok(())
}

/// ¿Es un tipo que `print`/`eprint` saben imprimir? (Coincide con `is_printable` del checker.)
fn printable(t: &Type) -> bool {
    matches!(
        t,
        Type::Int | Type::Float | Type::Bool | Type::String | Type::Char | Type::Array(_)
            | Type::Struct(_, _) | Type::Fn(_, _) | Type::Enum(_, _) | Type::Var(_)
            | Type::Bytes // diferido de M16: se imprime en hexadecimal (ver `bytes_to_hex`)
            | Type::UInt(_) // jul 2026: decimal sin signo (ambos motores ya lo formateaban; la SPEC §10 lo prometía)
    )
}

/// Representación textual de `bytes`: los octetos en hexadecimal continuo en minúsculas (p. ej.
/// `b"Hi\xff"` → `"4869ff"`). Es la forma honesta para datos binarios (no son texto) y casa con las
/// convenciones de digests. La comparten `print`/`to_string` en ambos motores (oráculo). M16 (diferido).
pub fn bytes_to_hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for byte in b {
        s.push_str(&format!("{:02x}", byte));
    }
    s
}

/// Regla de tipado de una función matemática unaria `float -> float` (M15.1a).
fn mathf_check(a: &[Type], name: &str) -> Result<Type, BuiltinError> {
    arity(a, 1, name, "")?;
    if a[0] != Type::Float {
        return Err((Some(0), format!("{} expects a float, not {}", name, a[0])));
    }
    Ok(Type::Float)
}

// M49.1b: `numeric_unary_check`/`numeric_binary_check` (regla ad-hoc de abs/min/max) se eliminaron al
// mover esas funciones a `std/math` (puras en raylang, tipadas por sus bounds `Signed`/`Ord`).

/// La tabla. El orden no importa (la búsqueda es por nombre).
static BUILTINS: &[Builtin] = &[
    // print(x) -> unit: imprime un imprimible a stdout.
    Builtin { name: "print", opcode: OpCode::Print, check: |a| {
        arity(a, 1, "print", "")?;
        if !printable(&a[0]) { return Err((Some(0), format!("print cannot print a {}", a[0]))); }
        Ok(Type::Unit)
    } },
    // M48.4: `__len` — primitivo interno de `len`, al que baja el trait `Len` (`impl Len for [T]` etc.
    // → `__len(self)`). Mismo opcode que `len`; oculto (`__`). Sobrevive al retiro de `len` (M48.4e).
    Builtin { name: "__len", opcode: OpCode::Len, check: |a| {
        arity(a, 1, "__len", "")?;
        if !matches!(a[0], Type::Array(_) | Type::String | Type::Map(_, _) | Type::Bytes) {
            return Err((Some(0), format!("__len expects an array, a string, a Map or bytes, not {}", a[0])));
        }
        Ok(Type::Int)
    } },
    // M48.4b: `__push` — primitivo interno de `push`, al que baja `impl<T> Push<T> for [T]`.
    Builtin { name: "__push", opcode: OpCode::Push, check: |a| {
        arity(a, 2, "__push", " (array, value)")?;
        let elem = match &a[0] {
            Type::Array(e) => (**e).clone(),
            other => return Err((Some(0), format!("__push expects an array as first argument, not {}", other))),
        };
        if a[1] != elem {
            return Err((Some(1), format!("__push: the array is of {} but got {}", elem, a[1])));
        }
        Ok(Type::Unit)
    } },
    // to_string(x) -> string (M11.1a): representación textual de un primitivo imprimible.
    Builtin { name: "to_string", opcode: OpCode::ToString, check: |a| {
        arity(a, 1, "to_string", "")?;
        // rayfocus #459: un struct o un enum sin `Show` se convierte con la forma por defecto, la
        // misma que muestra `print` (`Kind.Past`, `P { x: 1 }`): `"${kind}"` daba error de tipo
        // y obligaba a un `match` solo para registrar un enum sin datos. Con `Show`, el checker
        // ya redirige la llamada a `T#show` antes de llegar aquí.
        if !matches!(a[0], Type::Int | Type::Float | Type::Bool | Type::String | Type::Char | Type::Bytes | Type::UInt(_) | Type::Struct(_, _) | Type::Enum(_, _)) {
            return Err((Some(0), format!("to_string only converts int/float/bool/string/char/bytes/u*, structs and enums, not {}", a[0])));
        }
        Ok(Type::String)
    } },
    // M48.4b: `__contains` — primitivo interno de `contains`, al que bajan los impls de `Contains<T>`
    // (subcadena en string, pertenencia en arreglo). Bytes queda fuera (el builtin tampoco lo cubre).
    Builtin { name: "__contains", opcode: OpCode::Contains, check: |a| {
        arity(a, 2, "__contains", " (string/array, value)")?;
        match &a[0] {
            Type::String => {
                if a[1] != Type::String { return Err((Some(1), format!("__contains expects a string as substring, not {}", a[1]))); }
            }
            Type::Array(elem) => {
                if a[1] != **elem { return Err((Some(1), format!("__contains: the array is of {} but looking for {}", elem, a[1]))); }
            }
            _ => return Err((Some(0), format!("__contains expects a string or an array, not {}", a[0]))),
        }
        Ok(Type::Bool)
    } },
    // char_code(c) -> int (M40.3a): el code point Unicode del carácter. Habilita hashear strings/chars
    // en raylang (para `Hash`) y ordenar por code point.
    Builtin { name: "char_code", opcode: OpCode::CharCode, check: |a| {
        arity(a, 1, "char_code", "")?;
        if a[0] != Type::Char { return Err((Some(0), format!("char_code expects a char, not {}", a[0]))); }
        Ok(Type::Int)
    } },
    // ray-surf #532: __char_is(c, kind) -> bool: la clase Unicode del carácter (los métodos
    // `is_digit`/`is_alphabetic`/… de `char` en el prelude). Ver `char_is`.
    Builtin { name: "__char_is", opcode: OpCode::CharIs, check: |a| {
        arity(a, 2, "__char_is", " (c, kind)")?;
        if a[0] != Type::Char { return Err((Some(0), format!("__char_is expects a char, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__char_is expects a string (the kind), not {}", a[1]))); }
        Ok(Type::Bool)
    } },
    // M43: hashes de producción vía `ring` (bytes -> bytes). Ver el bloque de helpers arriba.
    // M68.2: aleatoriedad criptográfica (CSPRNG del SO vía ring) — para tokens/salts/nonces.
    Builtin { name: "__crypto_random_bytes", opcode: OpCode::CryptoRandomBytes, check: |a| {
        arity(a, 1, "__crypto_random_bytes", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__crypto_random_bytes expects an int (number of bytes), not {}", a[0]))); }
        Ok(Type::Bytes)
    } },
    // M126: hasher INCREMENTAL (new → update* → final; final consume el handle). Devuelven
    // arreglos etiquetados que std/crypto envuelve en Result.
    // M195: __bigint_op(op, a, b, c) -> [bytes]: ["ok", resultado] | ["err", mensaje]. Primitivo interno
    // de std/bigint (que valida y reenvasa en Result); los tres operandos son magnitudes big-endian.
    Builtin { name: "__bigint_op", opcode: OpCode::BigIntOp, check: |a| {
        arity(a, 4, "__bigint_op", " (op, a, b, c)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__bigint_op expects a string (the operation), not {}", a[0]))); }
        for (i, t) in a.iter().enumerate().skip(1) {
            if *t != Type::Bytes { return Err((Some(i), format!("__bigint_op expects bytes, not {}", t))); }
        }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M446 (ray-sublime #317): __charset_op(op, label, data) -> [bytes]: ["ok", resultado] | ["err", mensaje].
    // Primitivo interno de std/charset: "decode" (octetos → UTF-8), "encode" (UTF-8 → octetos), "labels".
    Builtin { name: "__charset_op", opcode: OpCode::CharsetOp, check: |a| {
        arity(a, 3, "__charset_op", " (op, label, data)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__charset_op expects a string (the operation), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__charset_op expects a string (the charset label), not {}", a[1]))); }
        if a[2] != Type::Bytes { return Err((Some(2), format!("__charset_op expects bytes, not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M464 (ray-daw #423): __midi_op(op, name, id) -> [bytes]: ["ok", resultado] | ["err", mensaje].
    // Primitivo interno de std/midi: listar puertos y abrir entradas, salidas y el aviso de cambios.
    Builtin { name: "__midi_op", opcode: OpCode::MidiOp, check: |a| {
        arity(a, 3, "__midi_op", " (op, name, id)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__midi_op expects a string (the operation), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__midi_op expects a string (the port name), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__midi_op expects an int (the port id), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __midi_read(h) -> [bytes] / __midi_write(h, frame) -> [string] (M464): los alias de
    // `__proc_read` / `__audio_write` para los handles de std/midi (mismos opcodes; nombre propio
    // para que el nativo los emita con el runtime de audio).
    Builtin { name: "__midi_read", opcode: OpCode::SocketReadBytes, check: |a| {
        arity(a, 1, "__midi_read", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__midi_read expects an int (the input handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__midi_write", opcode: OpCode::SocketWriteBytes, check: |a| {
        arity(a, 2, "__midi_write", " (handle, frame)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__midi_write expects an int (the output handle), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__midi_write expects bytes (the frame), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M347 (rayauth R1): __pk_op(op, a, b, c) -> [bytes]: ["ok", resultado] | ["err", mensaje]. Clave
    // pública (ECDSA P-256, RSA PKCS#1 v1.5/PSS) sobre ring; std/crypto lo envuelve en `p256_*`/`rsa_*`.
    Builtin { name: "__pk_op", opcode: OpCode::PkOp, check: |a| {
        arity(a, 4, "__pk_op", " (op, a, b, c)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__pk_op expects a string (the operation), not {}", a[0]))); }
        for (i, t) in a.iter().enumerate().skip(1) {
            if *t != Type::Bytes { return Err((Some(i), format!("__pk_op expects bytes, not {}", t))); }
        }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M266: __keychain(op, service, account, secret) -> [string]: ["ok", …] | ["none"] | ["err", msg].
    // Primitivo interno de std/keychain (get/set/delete sobre el llavero del sistema).
    Builtin { name: "__keychain", opcode: OpCode::Keychain, check: |a| {
        arity(a, 4, "__keychain", " (op, service, account, secret)")?;
        for (i, t) in a.iter().enumerate() {
            if *t != Type::String { return Err((Some(i), format!("__keychain expects a string, not {}", t))); }
        }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M253: __deflate_op(op, data, n) -> [bytes]: [resultado] | [] (no disponible → std/deflate y std/inflate
    // usan su algoritmo en raylang). op = "deflate" (n = nivel) | "inflate" (n = tope de salida) | "crc32" |
    // "adler32" (4 octetos big-endian).
    Builtin { name: "__deflate_op", opcode: OpCode::DeflateOp, check: |a| {
        arity(a, 3, "__deflate_op", " (op, data, n)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__deflate_op expects a string (the operation), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__deflate_op expects bytes, not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__deflate_op expects an int, not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M347 (rayauth R23): __qr_matrix(text, ecl) -> [string]: las filas de '1'/'0' del QR, o [] si el texto
    // no cabe / nivel desconocido / build sin `qr`. std/qr lo envuelve en `encode -> Result<Code, string>`.
    Builtin { name: "__qr_matrix", opcode: OpCode::QrMatrix, check: |a| {
        arity(a, 2, "__qr_matrix", " (text, error correction level)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__qr_matrix expects a string (the text), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__qr_matrix expects a string (the level), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__hasher_new", opcode: OpCode::HasherNew, check: |a| {
        arity(a, 1, "__hasher_new", " (algorithm)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__hasher_new expects a string (the algorithm), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__hasher_update", opcode: OpCode::HasherUpdate, check: |a| {
        arity(a, 2, "__hasher_update", " (handle, chunk)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__hasher_update expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__hasher_update expects bytes (the chunk), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__hasher_final", opcode: OpCode::HasherFinal, check: |a| {
        arity(a, 1, "__hasher_final", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__hasher_final expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__hasher_clone", opcode: OpCode::HasherClone, check: |a| {
        arity(a, 1, "__hasher_clone", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__hasher_clone expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // rayblob #282: MD5 de una pasada en Rust (antes raylang puro con una copia a `[int]`: ~23× la
    // entrada en memoria). El incremental va por `__hasher_new("md5")`.
    Builtin { name: "__md5", opcode: OpCode::Md5, check: |a| {
        arity(a, 1, "md5", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("md5 expects bytes, not {}", a[0]))); }
        Ok(Type::Bytes)
    } },
    Builtin { name: "__sha256", opcode: OpCode::Sha256, check: |a| {
        arity(a, 1, "sha256", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("sha256 expects bytes, not {}", a[0]))); }
        Ok(Type::Bytes)
    } },
    Builtin { name: "__sha512", opcode: OpCode::Sha512, check: |a| {
        arity(a, 1, "sha512", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("sha512 expects bytes, not {}", a[0]))); }
        Ok(Type::Bytes)
    } },
    Builtin { name: "__sha1", opcode: OpCode::Sha1, check: |a| {
        arity(a, 1, "sha1", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("sha1 expects bytes, not {}", a[0]))); }
        Ok(Type::Bytes)
    } },
    // M43.2: HMAC-SHA256 (clave, mensaje) -> etiqueta de 32 octetos.
    Builtin { name: "__hmac_sha256", opcode: OpCode::HmacSha256, check: |a| {
        arity(a, 2, "hmac_sha256", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("hmac_sha256 expects bytes (key), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("hmac_sha256 expects bytes (message), not {}", a[1]))); }
        Ok(Type::Bytes)
    } },
    // M43.3: Ed25519. Los fallibles (semilla de 32 octetos) son primitivos `[bytes]` etiquetados
    // (vacío/único); el prelude los envuelve en Option<bytes>. `verify` es total → bool directo.
    Builtin { name: "__ed25519_public_key", opcode: OpCode::Ed25519PublicKey, check: |a| {
        arity(a, 1, "__ed25519_public_key", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("ed25519_public_key expects bytes (seed), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M347 (rayauth R3): HMAC genérico por nombre de hash → `[bytes]` etiquetado (vacío si el
    // algoritmo no existe); std/crypto lo envuelve en `hmac(alg, key, msg) -> Option<bytes>` y en
    // `hmac_sha1`/`hmac_sha384`/`hmac_sha512`.
    Builtin { name: "__hmac", opcode: OpCode::Hmac, check: |a| {
        arity(a, 3, "__hmac", " (algorithm, key, message)")?;
        if a[0] != Type::String { return Err((Some(0), format!("hmac expects a string (algorithm), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("hmac expects bytes (key), not {}", a[1]))); }
        if a[2] != Type::Bytes { return Err((Some(2), format!("hmac expects bytes (message), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__ed25519_sign", opcode: OpCode::Ed25519Sign, check: |a| {
        arity(a, 2, "__ed25519_sign", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("ed25519_sign expects bytes (seed), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("ed25519_sign expects bytes (message), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__ed25519_verify", opcode: OpCode::Ed25519Verify, check: |a| {
        arity(a, 3, "ed25519_verify", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("ed25519_verify expects bytes (public key), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("ed25519_verify expects bytes (message), not {}", a[1]))); }
        if a[2] != Type::Bytes { return Err((Some(2), format!("ed25519_verify expects bytes (signature), not {}", a[2]))); }
        Ok(Type::Bool)
    } },
    // M43.4: ChaCha20-Poly1305 AEAD. seal/open (clave, nonce, aad, dato) -> [bytes] etiquetado; el
    // prelude → Option<bytes> (None si tamaños malos o —en open— falla la autenticación).
    Builtin { name: "__chacha20poly1305_seal", opcode: OpCode::ChaChaPolySeal, check: |a| {
        arity(a, 4, "__chacha20poly1305_seal", "")?;
        for (i, etiqueta) in ["clave", "nonce", "aad", "text plano"].iter().enumerate() {
            if a[i] != Type::Bytes { return Err((Some(i), format!("chacha20poly1305_seal expects bytes ({etiqueta}), not {}", a[i]))); }
        }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__chacha20poly1305_open", opcode: OpCode::ChaChaPolyOpen, check: |a| {
        arity(a, 4, "__chacha20poly1305_open", "")?;
        for (i, etiqueta) in ["clave", "nonce", "aad", "text cifrado"].iter().enumerate() {
            if a[i] != Type::Bytes { return Err((Some(i), format!("chacha20poly1305_open expects bytes ({etiqueta}), not {}", a[i]))); }
        }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M114: acuerdo de claves X25519 + HKDF. Los fallibles son `[bytes]` etiquetado (el prelude →
    // Option<bytes>); `constant_time_eq` es total → bool directo.
    Builtin { name: "__x25519_public_key", opcode: OpCode::X25519PublicKey, check: |a| {
        arity(a, 1, "__x25519_public_key", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("x25519_public_key expects bytes (secret key), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__x25519_shared_secret", opcode: OpCode::X25519SharedSecret, check: |a| {
        arity(a, 2, "__x25519_shared_secret", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("x25519_shared_secret expects bytes (secret key), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("x25519_shared_secret expects bytes (peer public key), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__hkdf_sha256", opcode: OpCode::HkdfSha256, check: |a| {
        arity(a, 4, "__hkdf_sha256", "")?;
        for (i, etiqueta) in ["salt", "input key material", "info"].iter().enumerate() {
            if a[i] != Type::Bytes { return Err((Some(i), format!("hkdf_sha256 expects bytes ({etiqueta}), not {}", a[i]))); }
        }
        if a[3] != Type::Int { return Err((Some(3), format!("hkdf_sha256 expects an int (output length), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M290: PBKDF2-HMAC-SHA256 (contraseñas). `[bytes]` etiquetado (el prelude → Option<bytes>).
    Builtin { name: "__pbkdf2_hmac_sha256", opcode: OpCode::Pbkdf2HmacSha256, check: |a| {
        arity(a, 4, "__pbkdf2_hmac_sha256", "")?;
        for (i, etiqueta) in ["password", "salt"].iter().enumerate() {
            if a[i] != Type::Bytes { return Err((Some(i), format!("pbkdf2_hmac_sha256 expects bytes ({etiqueta}), not {}", a[i]))); }
        }
        if a[2] != Type::Int { return Err((Some(2), format!("pbkdf2_hmac_sha256 expects an int (iterations), not {}", a[2]))); }
        if a[3] != Type::Int { return Err((Some(3), format!("pbkdf2_hmac_sha256 expects an int (output length), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__constant_time_eq", opcode: OpCode::ConstantTimeEq, check: |a| {
        arity(a, 2, "constant_time_eq", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("constant_time_eq expects bytes, not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("constant_time_eq expects bytes, not {}", a[1]))); }
        Ok(Type::Bool)
    } },
    // __char_from_code(n) -> [char] (diferido JSON-1): [] si n no es un code point válido.
    // El prelude → char_from_code -> Option<char>. El inverso de char_code.
    Builtin { name: "__char_from_code", opcode: OpCode::CharFromCode, check: |a| {
        arity(a, 1, "__char_from_code", " (the code point)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__char_from_code expects an int, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Char)))
    } },
    // --- Bits de float (M54.1): primitivos totales; `std/math` → float_bits/float_from_bits. ---
    Builtin { name: "__float_bits", opcode: OpCode::FloatBits, check: |a| {
        arity(a, 1, "__float_bits", " (the float)")?;
        if a[0] != Type::Float { return Err((Some(0), format!("__float_bits expects a float, not {}", a[0]))); }
        Ok(Type::Int)
    } },
    // raysql #299: formateo de float con modo (`e` | `f` | `g` | `shortest`) y precisión; `std/math`
    // → `format_float`. El trabajo lo hace `builtins::format_float` (compartido con el intérprete; el
    // nativo lleva un espejo byte a byte en su runtime).
    Builtin { name: "__format_float", opcode: OpCode::FormatFloat, check: |a| {
        arity(a, 3, "__format_float", " (float, mode, precision)")?;
        if a[0] != Type::Float { return Err((Some(0), format!("__format_float expects a float, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__format_float expects a string mode (e | f | g | shortest), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__format_float expects an int precision, not {}", a[2]))); }
        Ok(Type::String)
    } },
    Builtin { name: "__float_from_bits", opcode: OpCode::FloatFromBits, check: |a| {
        arity(a, 1, "__float_from_bits", " (the 64 bits as int)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__float_from_bits expects an int, not {}", a[0]))); }
        Ok(Type::Float)
    } },
    // raygrpc #390 / ray-daw #426: lo mismo en binary32. Totales.
    Builtin { name: "__float32_bits", opcode: OpCode::Float32Bits, check: |a| {
        arity(a, 1, "__float32_bits", " (the float)")?;
        if a[0] != Type::Float { return Err((Some(0), format!("__float32_bits expects a float, not {}", a[0]))); }
        Ok(Type::Int)
    } },
    Builtin { name: "__float32_from_bits", opcode: OpCode::Float32FromBits, check: |a| {
        arity(a, 1, "__float32_from_bits", " (the 32 bits as int)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__float32_from_bits expects an int, not {}", a[0]))); }
        Ok(Type::Float)
    } },
    // ray-sublime #397: __self_pid() -> int (std/process → self_pid).
    Builtin { name: "__self_pid", opcode: OpCode::SelfPid, check: |a| {
        nullary(a, "__self_pid")?;
        Ok(Type::Int)
    } },
    // --- SQLite embebido (M53.3): primitivos con arreglo etiquetado; `db/sqlite` → Result. ---
    // __sqlite_open(path) -> [string]: ["ok", handle] o ["err", msg].
    Builtin { name: "__sqlite_open", opcode: OpCode::SqliteOpen, check: |a| {
        arity(a, 1, "__sqlite_open", " (the database path)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__sqlite_open expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __sqlite_exec(h, sql, params) -> [string]: ["ok", n_afectadas] o ["err", msg].
    Builtin { name: "__sqlite_exec", opcode: OpCode::SqliteExec, check: |a| {
        arity(a, 3, "__sqlite_exec", " (handle, sql, params)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sqlite_exec expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__sqlite_exec expects a string (the SQL), not {}", a[1]))); }
        if a[2] != Type::Array(Box::new(Type::String)) { return Err((Some(2), format!("__sqlite_exec expects a [string] (the parameters), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // rayreq #248: __sqlite_exec_opt(h, sql, params, nulls) -> [string]: como __sqlite_exec, con una
    // máscara 'n'/'v' por parámetro (n = NULL). db/sqlite → exec_opt.
    Builtin { name: "__sqlite_exec_opt", opcode: OpCode::SqliteExecOpt, check: |a| {
        arity(a, 4, "__sqlite_exec_opt", " (handle, sql, params, nulls)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sqlite_exec_opt expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__sqlite_exec_opt expects a string (the SQL), not {}", a[1]))); }
        if a[2] != Type::Array(Box::new(Type::String)) { return Err((Some(2), format!("__sqlite_exec_opt expects a [string] (the parameters), not {}", a[2]))); }
        if a[3] != Type::String { return Err((Some(3), format!("__sqlite_exec_opt expects a string (the NULL mask), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __sqlite_query(h, sql, params) -> [string]: ["ok", ncols, celdas…] o ["err", msg].
    Builtin { name: "__sqlite_query", opcode: OpCode::SqliteQuery, check: |a| {
        arity(a, 3, "__sqlite_query", " (handle, sql, params)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sqlite_query expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__sqlite_query expects a string (the SQL), not {}", a[1]))); }
        if a[2] != Type::Array(Box::new(Type::String)) { return Err((Some(2), format!("__sqlite_query expects a [string] (the parameters), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M347 (rayauth R6): __sqlite_query_nulls(h, sql, params) -> [string]: ["ok", ncols, mask, celdas…] o
    // ["err", msg]; `mask` tiene un carácter por celda: 'n' = NULL, 'v' = valor. db/sqlite → query_opt.
    Builtin { name: "__sqlite_query_nulls", opcode: OpCode::SqliteQueryNulls, check: |a| {
        arity(a, 3, "__sqlite_query_nulls", " (handle, sql, params)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sqlite_query_nulls expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__sqlite_query_nulls expects a string (the SQL), not {}", a[1]))); }
        if a[2] != Type::Array(Box::new(Type::String)) { return Err((Some(2), format!("__sqlite_query_nulls expects a [string] (the parameters), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // ray-sublime #581: __sqlite_query_columns(h, sql, params) -> [string]: ["ok", ncols, nombre × ncols,
    // mask, celdas…] o ["err", msg]. db/sqlite → query_rows.
    Builtin { name: "__sqlite_query_columns", opcode: OpCode::SqliteQueryColumns, check: |a| {
        arity(a, 3, "__sqlite_query_columns", " (handle, sql, params)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sqlite_query_columns expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__sqlite_query_columns expects a string (the SQL), not {}", a[1]))); }
        if a[2] != Type::Array(Box::new(Type::String)) { return Err((Some(2), format!("__sqlite_query_columns expects a [string] (the parameters), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __from_utf8(b) -> [string] (M16.1b): ["ok", s] o ["err", msg]. El prelude → Result<string,string>.
    Builtin { name: "__from_utf8", opcode: OpCode::FromUtf8, check: |a| {
        arity(a, 1, "__from_utf8", "")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("__from_utf8 expects bytes, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // --- I/O binaria (M16.1c). Lecturas → [bytes] etiquetado; escrituras → [string]. ---
    // __read_file_bytes(ruta) -> [bytes]: [b"ok", datos] o [b"err", msg]. El prelude → Result<bytes,string>.
    Builtin { name: "__read_file_bytes", opcode: OpCode::ReadFileBytes, check: |a| {
        arity(a, 1, "__read_file_bytes", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__read_file_bytes expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M380 (rayplay #151): base64 en Rust (`builtins::b64`, el MISMO archivo que `ray_runtime::b64`). __base64_decode(texto, url) -> [bytes]:
    // [b"ok", datos] o [b"err", msg]; `url` elige base64url sin relleno. std/base64 envuelve en Result.
    Builtin { name: "__base64_decode", opcode: OpCode::Base64Decode, check: |a| {
        arity(a, 2, "__base64_decode", " (text, url)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__base64_decode expects a string (the text), not {}", a[0]))); }
        if a[1] != Type::Bool { return Err((Some(1), format!("__base64_decode expects a bool (url alphabet), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M395 (rayplay #161): __base64_decode_bytes(datos, from, to, url) -> [bytes]: decodifica el tramo
    // `[from, to)` (clamp de `sub_bytes`) sin pasar por string. Mismo [bytes] etiquetado que __base64_decode.
    Builtin { name: "__base64_decode_bytes", opcode: OpCode::Base64DecodeBytes, check: |a| {
        arity(a, 4, "__base64_decode_bytes", " (data, from, to, url)")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("__base64_decode_bytes expects bytes (the data), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__base64_decode_bytes expects an int (from), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__base64_decode_bytes expects an int (to), not {}", a[2]))); }
        if a[3] != Type::Bool { return Err((Some(3), format!("__base64_decode_bytes expects a bool (url alphabet), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __base64_encode(datos, url) -> string.
    Builtin { name: "__base64_encode", opcode: OpCode::Base64Encode, check: |a| {
        arity(a, 2, "__base64_encode", " (data, url)")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("__base64_encode expects bytes (the data), not {}", a[0]))); }
        if a[1] != Type::Bool { return Err((Some(1), format!("__base64_encode expects a bool (url alphabet), not {}", a[1]))); }
        Ok(Type::String)
    } },
    // __write_file_bytes(ruta, datos) -> [string]: ["ok"] o ["err", msg]. El prelude → Result<int,string>.
    Builtin { name: "__write_file_bytes", opcode: OpCode::WriteFileBytes, check: |a| {
        arity(a, 2, "__write_file_bytes", " (path, data)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__write_file_bytes expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__write_file_bytes expects bytes (the data), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __socket_read_bytes(h) -> [bytes]: [b"ok", datos] o [b"err", msg]. El prelude → Result<bytes,string>.
    Builtin { name: "__socket_read_bytes", opcode: OpCode::SocketReadBytes, check: |a| {
        arity(a, 1, "__socket_read_bytes", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_read_bytes expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __socket_write_bytes(h, datos) -> [string]: ["ok", ""] o ["err", msg]. El prelude → Result<int,string>.
    Builtin { name: "__socket_write_bytes", opcode: OpCode::SocketWriteBytes, check: |a| {
        arity(a, 2, "__socket_write_bytes", " (handle, data)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_write_bytes expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__socket_write_bytes expects bytes (the data), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M48.4e-1: primitivos internos de `StrOps`/`BytesOps` (mismos opcodes que los builtins públicos,
    // ocultos). Los cuerpos de sus impls (M48.4d) los llaman; sobreviven al retiro de los públicos (e-3).
    Builtin { name: "__trim", opcode: OpCode::Trim, check: |a| {
        arity(a, 1, "__trim", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__trim expects a string, not {}", a[0]))); }
        Ok(Type::String)
    } },
    Builtin { name: "__split", opcode: OpCode::Split, check: |a| {
        arity(a, 2, "__split", " (string, separador)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__split expects a string, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__split expects a string as separator, not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__replace", opcode: OpCode::Replace, check: |a| {
        arity(a, 3, "__replace", " (string, from, to)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__replace expects a string, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__replace expects a string in 'from', not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__replace expects a string in 'to', not {}", a[2]))); }
        Ok(Type::String)
    } },
    Builtin { name: "__chars", opcode: OpCode::Chars, check: |a| {
        arity(a, 1, "__chars", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__chars expects a string, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Char)))
    } },
    Builtin { name: "__starts_with", opcode: OpCode::StartsWith, check: |a| {
        arity(a, 2, "__starts_with", " (string, prefijo)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__starts_with expects a string, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__starts_with expects a string as prefix, not {}", a[1]))); }
        Ok(Type::Bool)
    } },
    Builtin { name: "__ends_with", opcode: OpCode::EndsWith, check: |a| {
        arity(a, 2, "__ends_with", " (string, sufijo)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ends_with expects a string, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ends_with expects a string as suffix, not {}", a[1]))); }
        Ok(Type::Bool)
    } },
    Builtin { name: "__to_upper", opcode: OpCode::ToUpper, check: |a| {
        arity(a, 1, "__to_upper", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__to_upper expects a string, not {}", a[0]))); }
        Ok(Type::String)
    } },
    Builtin { name: "__to_lower", opcode: OpCode::ToLower, check: |a| {
        arity(a, 1, "__to_lower", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__to_lower expects a string, not {}", a[0]))); }
        Ok(Type::String)
    } },
    Builtin { name: "__substring", opcode: OpCode::Substring, check: |a| {
        arity(a, 3, "__substring", " (string, start, fin)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__substring expects a string, not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__substring expects an int as start, not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__substring expects an int as end, not {}", a[2]))); }
        Ok(Type::String)
    } },
    Builtin { name: "__repeat", opcode: OpCode::Repeat, check: |a| {
        arity(a, 2, "__repeat", " (string, veces)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__repeat expects a string, not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__repeat expects an int as the repeat count, not {}", a[1]))); }
        Ok(Type::String)
    } },
    Builtin { name: "__to_bytes", opcode: OpCode::ToBytes, check: |a| {
        arity(a, 1, "__to_bytes", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__to_bytes expects a string, not {}", a[0]))); }
        Ok(Type::Bytes)
    } },
    Builtin { name: "__sub_bytes", opcode: OpCode::SubBytes, check: |a| {
        arity(a, 3, "__sub_bytes", " (bytes, start, fin)")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("__sub_bytes expects bytes, not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__sub_bytes expects an int as start, not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__sub_bytes expects an int as end, not {}", a[2]))); }
        Ok(Type::Bytes)
    } },
    // M245 (ray-sublime #71): búsqueda de subsecuencia en bytes, simétrica de la de string.
    // __bytes_index_of(b, needle) -> [int] ([] si no aparece; [i] índice de OCTETO); prelude → Option.
    Builtin { name: "__bytes_index_of", opcode: OpCode::BytesIndexOf, check: |a| {
        arity(a, 2, "__bytes_index_of", " (bytes, needle)")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("__bytes_index_of expects bytes, not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__bytes_index_of expects bytes as needle, not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    Builtin { name: "__bytes_starts_with", opcode: OpCode::BytesStartsWith, check: |a| {
        arity(a, 2, "__bytes_starts_with", " (bytes, prefix)")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("__bytes_starts_with expects bytes, not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__bytes_starts_with expects bytes as prefix, not {}", a[1]))); }
        Ok(Type::Bool)
    } },
    // bytes_of(xs) -> bytes (M19.3c): construye bytes a partir de un [int] (cada elemento se trunca a
    // octeto con `& 255`). Es el **dual del indexado** `b[i]` (que ya lee un octeto como int, M16.1a):
    // permite *construir* datos binarios octeto a octeto (tramas de WebSocket, cabeceras).
    Builtin { name: "bytes_of", opcode: OpCode::BytesOf, check: |a| {
        arity(a, 1, "bytes_of", " (array of int)")?;
        match &a[0] {
            Type::Array(el) if **el == Type::Int => Ok(Type::Bytes),
            _ => Err((Some(0), format!("bytes_of expects an [int], not {}", a[0]))),
        }
    } },
    // M395 (raykv #162): bytes_concat(parts) -> bytes — une un [bytes] en una sola reserva (lineal en el
    // total); `+` sobre bytes copia todo lo acumulado en cada llamada (cuadrático en un bucle).
    Builtin { name: "bytes_concat", opcode: OpCode::BytesConcat, check: |a| {
        arity(a, 1, "bytes_concat", " (array of bytes)")?;
        match &a[0] {
            Type::Array(el) if **el == Type::Bytes => Ok(Type::Bytes),
            _ => Err((Some(0), format!("bytes_concat expects a [bytes], not {}", a[0]))),
        }
    } },
    // rayreq #261: chars_to_string(cs, i, j) -> string — el tramo `[i, j)` de un [char] como string,
    // en O(j − i) (con clamp, como substring). La vuelta de `chars()` sin recorrer el texto entero.
    Builtin { name: "chars_to_string", opcode: OpCode::CharsToString, check: |a| {
        arity(a, 3, "chars_to_string", " (array of chars, start, end)")?;
        match &a[0] {
            Type::Array(el) if **el == Type::Char => {}
            _ => return Err((Some(0), format!("chars_to_string expects a [char], not {}", a[0]))),
        }
        if a[1] != Type::Int { return Err((Some(1), format!("chars_to_string expects an int start, not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("chars_to_string expects an int end, not {}", a[2]))); }
        Ok(Type::String)
    } },
    // __index_of(s, sub) -> [int] (M11.7a): [] o [i] (índice de carácter). El prelude → Option<int>.
    Builtin { name: "__index_of", opcode: OpCode::IndexOf, check: |a| {
        arity(a, 2, "__index_of", " (string, substring)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__index_of expects a string as first argument, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__index_of expects a string as substring, not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // __last_index_of(s, sub) -> [int] (M431): [] o [i], la ÚLTIMA ocurrencia. El prelude → Option<int>.
    Builtin { name: "__last_index_of", opcode: OpCode::LastIndexOf, check: |a| {
        arity(a, 2, "__last_index_of", " (string, substring)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__last_index_of expects a string as first argument, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__last_index_of expects a string as substring, not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // join(arr, sep) -> string (M11.7a): une un [string] con el separador `sep`.
    // join **ad-hoc polimórfico** (como `close`): `join(arr: [string], sep) -> string` (M11.7a) o
    // `join(t: Task<T>) -> T` (M12.3, une una tarea). raylang no tiene sobrecarga, así que un único
    // builtin que ramifica por el tipo del primer argumento; el compilador elige el opcode por la aridad.
    Builtin { name: "join", opcode: OpCode::Join, check: |a| {
        if matches!(a.first(), Some(Type::Task(_))) {
            arity(a, 1, "join", " (one Task)")?;
            match &a[0] {
                Type::Task(t) => return Ok((**t).clone()),
                _ => unreachable!(),
            }
        }
        arity(a, 2, "join", " (array of string, separator)")?;
        if a[0] != Type::Array(Box::new(Type::String)) {
            return Err((Some(0), format!("join expects a [string] or a Task as first argument, not {}", a[0])));
        }
        if a[1] != Type::String { return Err((Some(1), format!("join expects a string as separator, not {}", a[1]))); }
        Ok(Type::String)
    } },
    // M48.4b: `__reverse` — primitivo interno de `reverse`, al que baja `impl<T> Reverse for [T]`.
    Builtin { name: "__reverse", opcode: OpCode::Reverse, check: |a| {
        arity(a, 1, "__reverse", "")?;
        match &a[0] {
            Type::Array(_) => Ok(a[0].clone()),
            other => Err((Some(0), format!("__reverse expects an array, not {}", other))),
        }
    } },
    // __pop(a) -> [T] (M11.7b): muta `a` quitando el último; [] si vacío, [x] si no. Prelude → Option<T>.
    Builtin { name: "__pop", opcode: OpCode::ArrayPop, check: |a| {
        arity(a, 1, "__pop", "")?;
        match &a[0] {
            Type::Array(elem) => Ok(Type::Array(elem.clone())),
            other => Err((Some(0), format!("__pop expects an array, not {}", other))),
        }
    } },
    // raysql #303: quitar/insertar por índice (mutan el arreglo). Prelude → remove_at/insert_at.
    Builtin { name: "__array_remove_at", opcode: OpCode::ArrayRemoveAt, check: |a| {
        arity(a, 2, "__array_remove_at", " (array, index)")?;
        let elem = match &a[0] {
            Type::Array(elem) => (**elem).clone(),
            other => return Err((Some(0), format!("__array_remove_at expects an array, not {}", other))),
        };
        if a[1] != Type::Int { return Err((Some(1), format!("__array_remove_at expects an int index, not {}", a[1]))); }
        Ok(elem)
    } },
    Builtin { name: "__array_insert_at", opcode: OpCode::ArrayInsertAt, check: |a| {
        arity(a, 3, "__array_insert_at", " (array, index, value)")?;
        let elem = match &a[0] {
            Type::Array(elem) => (**elem).clone(),
            other => return Err((Some(0), format!("__array_insert_at expects an array, not {}", other))),
        };
        if a[1] != Type::Int { return Err((Some(1), format!("__array_insert_at expects an int index, not {}", a[1]))); }
        if a[2] != elem { return Err((Some(2), format!("__array_insert_at expects a {} (the element type), not {}", elem, a[2]))); }
        Ok(Type::Unit)
    } },
    // __position(a, x) -> [int] (M11.7b): [] o [i] (índice de la 1ª ocurrencia). Prelude → Option<int>.
    Builtin { name: "__position", opcode: OpCode::Position, check: |a| {
        arity(a, 2, "__position", " (array, value)")?;
        match &a[0] {
            Type::Array(elem) => {
                if a[1] != **elem { return Err((Some(1), format!("__position: the array is of {} but looking for {}", elem, a[1]))); }
            }
            other => return Err((Some(0), format!("__position expects an array, not {}", other))),
        }
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // --- Mapas Map<K,V> (M13.1) ---
    // map_new() -> Map<K,V>: mapa vacío. Su tipo es INDETERMINADO (como `[]`/`None`): lo fija el
    // tipo esperado en `check_expr_expected`. Por eso esta regla (sin tipo esperado) es un error;
    // el camino normal lo intercepta antes de llegar aquí.
    // `Map.new()` (M48.1): construir un Map vacío es una **función asociada** (`ASSOC_FNS`), no un
    // builtin de función libre. El opcode `MapNew` sigue; lo emite el compilador para la asociada.

    // --- Concurrencia: CSP sobre la VM (M12.1). Solo la VM las ejecuta; el intérprete da error limpio. ---
    // spawn(f: fn() -> T) -> Task<T>: lanza f (sin parámetros) como green thread y devuelve su handle
    // (M12.3; en M12.1/M12.2 devolvía unit y el handle no existía).
    // M296: como `spawn`, pero la fibra hija estrena un DOMINIO de handles: no ve los archivos,
    // sockets, procesos ni ventanas del padre (ni el padre los suyos). La base de los plugins (§95).
    Builtin { name: "spawn_isolated", opcode: OpCode::SpawnIsolated, check: |a| {
        arity(a, 1, "spawn_isolated", " (a function with no parameters)")?;
        match &a[0] {
            Type::Fn(params, ret) if params.is_empty() => Ok(Type::Task(ret.clone())),
            Type::Fn(_, _) => Err((Some(0), "spawn_isolated requires a function WITHOUT parameters (fn() -> T)".into())),
            other => Err((Some(0), format!("spawn_isolated expects a function, not {}", other))),
        }
    } },
    Builtin { name: "spawn_local", opcode: OpCode::SpawnLocal, check: |a| {
        arity(a, 1, "spawn_local", " (a function with no parameters)")?;
        match &a[0] {
            Type::Fn(params, ret) if params.is_empty() => Ok(Type::Task(ret.clone())),
            Type::Fn(_, _) => Err((Some(0), "spawn_local requires a function WITHOUT parameters (fn() -> T)".into())),
            other => Err((Some(0), format!("spawn_local expects a function, not {}", other))),
        }
    } },
    Builtin { name: "worker_id", opcode: OpCode::WorkerId, check: |a| {
        nullary(a, "worker_id")?;
        Ok(Type::Int)
    } },
    Builtin { name: "worker_count", opcode: OpCode::WorkerCount, check: |a| {
        nullary(a, "worker_count")?;
        Ok(Type::Int)
    } },
    Builtin { name: "spawn", opcode: OpCode::Spawn, check: |a| {
        arity(a, 1, "spawn", " (a function with no parameters)")?;
        match &a[0] {
            Type::Fn(params, ret) if params.is_empty() => Ok(Type::Task(ret.clone())),
            Type::Fn(_, _) => Err((Some(0), "spawn requires a function WITHOUT parameters (fn() -> T)".into())),
            other => Err((Some(0), format!("spawn expects a function, not {}", other))),
        }
    } },
    // __task_failed(t) -> [string] (M56.5): bloquea hasta que la tarea termine; [] si acabó bien,
    // [msg] si falló. El fallo como valor (sin re-lanzar, a diferencia de join); el prelude lo
    // envuelve en try_join(t) -> Result<T, string>.
    // M97.2: llama a la closure en la MISMA fibra y devuelve `[]` (bien) o `[msg]` (falló). El
    // valor de retorno NO viaja por aquí: el prelude pasa una closure que empuja el resultado a un
    // array capturado, así este primitivo se queda con la firma mínima (`fn()` → `[string]`) y no
    // necesita construir un enum genérico desde el runtime.
    Builtin { name: "__try_call", opcode: OpCode::TryCall, check: |a| {
        arity(a, 1, "__try_call", " (one function of no arguments)")?;
        match &a[0] {
            Type::Fn(params, _) if params.is_empty() => Ok(Type::Array(Box::new(Type::String))),
            other => Err((Some(0), format!("__try_call expects a function of no arguments, not {}", other))),
        }
    } },
    Builtin { name: "__task_failed", opcode: OpCode::TaskFailed, check: |a| {
        arity(a, 1, "__task_failed", " (one Task)")?;
        match &a[0] {
            Type::Task(_) => Ok(Type::Array(Box::new(Type::String))),
            other => Err((Some(0), format!("__task_failed expects a Task, not {}", other))),
        }
    } },
    // select(chs: [Channel<T>]) -> int: bloquea hasta que algún canal de la lista esté listo para recibir
    // y devuelve el índice del primero listo (M12.4). Luego recv(chs[i]) toma el valor.
    Builtin { name: "select", opcode: OpCode::Select, check: |a| {
        arity(a, 1, "select", " (an array of channels)")?;
        match &a[0] {
            Type::Array(el) if matches!(&**el, Type::Channel(_)) => Ok(Type::Int),
            other => Err((Some(0), format!("select expects a [Channel<T>], not {}", other))),
        }
    } },
    // M116: try_recv(ch) -> Received<T>: recepción NO bloqueante (Got(v)/Empty/Closed). El retorno
    // es el enum del prelude parametrizado con el elemento del canal.
    Builtin { name: "try_recv", opcode: OpCode::ChanTryRecv, check: |a| {
        arity(a, 1, "try_recv", " (a channel)")?;
        match &a[0] {
            Type::Channel(el) => Ok(Type::Enum("Received".to_string(), vec![(**el).clone()])),
            other => Err((Some(0), format!("try_recv expects a Channel<T>, not {}", other))),
        }
    } },
    // M116.1: __select_timeout(chs, ms) -> [int] (0 o 1 elem): el índice listo, o vacío si vence el
    // plazo. El prelude lo envuelve en Option<int> (select_timeout). Primitivo interno (con `__`).
    Builtin { name: "__select_timeout", opcode: OpCode::SelectTimeout, check: |a| {
        arity(a, 2, "__select_timeout", " (an array of channels, timeout ms)")?;
        match &a[0] {
            Type::Array(el) if matches!(&**el, Type::Channel(_)) => {}
            other => return Err((Some(0), format!("__select_timeout expects a [Channel<T>], not {}", other))),
        }
        if a[1] != Type::Int { return Err((Some(1), format!("__select_timeout expects an int (the timeout in ms), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // scope(body: fn() -> R) -> R: corre body; al volver, une todas las tareas lanzadas dentro y propaga
    // un fallo si lo hubo (M12.3 structured concurrency). El compilador lo baja con ScopeBegin/ScopeEnd.
    Builtin { name: "scope", opcode: OpCode::ScopeBegin, check: |a| {
        arity(a, 1, "scope", " (a function with no parameters)")?;
        match &a[0] {
            Type::Fn(params, ret) if params.is_empty() => Ok((**ret).clone()),
            Type::Fn(_, _) => Err((Some(0), "scope requires a function WITHOUT parameters (fn() -> R)".into())),
            other => Err((Some(0), format!("scope expects a function, not {}", other))),
        }
    } },
    // `Channel.new()` / `Channel.bounded(n)` (M48.1): crear un canal es una **función asociada**
    // (`ASSOC_FNS`), no un builtin `channel`. Los opcodes `ChannelNew`/`ChannelNewBounded` siguen; los
    // emite el compilador para la asociada (no acotado / acotado a la capacidad `n: int ≥ 0`).
    // send(ch, v) -> unit: envía v por el canal ch.
    // M190: try_send(ch, v) -> bool: envío NO bloqueante y sin panic (feedback de ray-remote: "la otra
    // parte se fue antes que yo" es normal en un programa con fibras, no excepcional).
    Builtin { name: "try_send", opcode: OpCode::ChanTrySend, check: |a| {
        arity(a, 2, "try_send", " (channel, value)")?;
        let et = match &a[0] {
            Type::Channel(t) => (**t).clone(),
            other => return Err((Some(0), format!("try_send expects a Channel as first argument, not {}", other))),
        };
        if a[1] != et { return Err((Some(1), format!("try_send: the channel is of {} but got {}", et, a[1]))); }
        Ok(Type::Bool)
    } },
    Builtin { name: "send", opcode: OpCode::ChanSend, check: |a| {
        arity(a, 2, "send", " (channel, value)")?;
        let et = match &a[0] {
            Type::Channel(t) => (**t).clone(),
            other => return Err((Some(0), format!("send expects a Channel as first argument, not {}", other))),
        };
        if a[1] != et { return Err((Some(1), format!("send: the channel is of {} but got {}", et, a[1]))); }
        Ok(Type::Unit)
    } },
    // __recv(ch) -> [T]: recibe (primitivo). [v] si hay valor, [] si cerrado+vacío; bloquea si vacío+abierto.
    // El prelude lo envuelve en recv(ch) -> Option<T>.
    Builtin { name: "__recv", opcode: OpCode::ChanRecv, check: |a| {
        arity(a, 1, "__recv", " (canal)")?;
        match &a[0] {
            Type::Channel(t) => Ok(Type::Array(Box::new((**t).clone()))),
            other => Err((Some(0), format!("__recv expects a Channel, not {}", other))),
        }
    } },
    // close: ad-hoc polimórfico (cerrar un recurso). Un Channel (M12.1) → unit; un handle de archivo
    // (int, M11.8) → int. Una sola entrada `close` (más abajo) lo cubre; NO se duplica aquí (raylang no
    // tiene sobrecarga). El canal se cierra con `close(ch)` igual que un handle con `close(h)`.

    // M48.4c: primitivos internos de los métodos de `MapOps` (mismos opcodes que los públicos, ocultos).
    Builtin { name: "__insert", opcode: OpCode::MapInsert, check: |a| {
        arity(a, 3, "__insert", " (map, key, value)")?;
        let (kt, vt) = match &a[0] {
            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
            other => return Err((Some(0), format!("__insert expects a Map as first argument, not {}", other))),
        };
        if a[1] != kt { return Err((Some(1), format!("__insert: the Map key is {} but got {}", kt, a[1]))); }
        if a[2] != vt { return Err((Some(2), format!("__insert: the Map value is {} but got {}", vt, a[2]))); }
        Ok(Type::Unit)
    } },
    Builtin { name: "__contains_key", opcode: OpCode::MapContainsKey, check: |a| {
        arity(a, 2, "__contains_key", " (map, key)")?;
        let kt = match &a[0] {
            Type::Map(k, _) => (**k).clone(),
            other => return Err((Some(0), format!("__contains_key expects a Map as first argument, not {}", other))),
        };
        if a[1] != kt { return Err((Some(1), format!("__contains_key: the Map key is {} but got {}", kt, a[1]))); }
        Ok(Type::Bool)
    } },
    Builtin { name: "__keys", opcode: OpCode::MapKeys, check: |a| {
        arity(a, 1, "__keys", " (mapa)")?;
        match &a[0] {
            Type::Map(k, _) => Ok(Type::Array(k.clone())),
            other => Err((Some(0), format!("__keys expects a Map, not {}", other))),
        }
    } },
    Builtin { name: "__values", opcode: OpCode::MapValues, check: |a| {
        arity(a, 1, "__values", " (mapa)")?;
        match &a[0] {
            Type::Map(_, v) => Ok(Type::Array(v.clone())),
            other => Err((Some(0), format!("__values expects a Map, not {}", other))),
        }
    } },
    // __map_get(m, k) -> [V]: [] si la clave no está, [v] si está. El prelude → Option<V>.
    Builtin { name: "__map_get", opcode: OpCode::MapGet, check: |a| {
        arity(a, 2, "__map_get", " (map, key)")?;
        let (kt, vt) = match &a[0] {
            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
            other => return Err((Some(0), format!("__map_get expects a Map as first argument, not {}", other))),
        };
        if a[1] != kt { return Err((Some(1), format!("__map_get: the Map key is {} but got {}", kt, a[1]))); }
        Ok(Type::Array(Box::new(vt)))
    } },
    // __get_or(m, k, default) -> V (P0.2, perf): valor asociado a k, o `default` si no está. SIN alocar
    // (opcode `MapGetOr`), a diferencia de `get(m, k).unwrap_or(d)`. El prelude expone `get_or`.
    Builtin { name: "__get_or", opcode: OpCode::MapGetOr, check: |a| {
        arity(a, 3, "__get_or", " (map, key, default)")?;
        let (kt, vt) = match &a[0] {
            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
            other => return Err((Some(0), format!("__get_or expects a Map as first argument, not {}", other))),
        };
        if a[1] != kt { return Err((Some(1), format!("__get_or: the Map key is {} but got {}", kt, a[1]))); }
        if a[2] != vt { return Err((Some(2), format!("__get_or: the Map value is {} but got {}", vt, a[2]))); }
        Ok(vt)
    } },
    // add_to(m, k, delta) -> unit (P0.3, perf): `m[k] += delta` (o `= delta` si no está) en UN lookup
    // (opcode `MapAdd`, entry-API), frente a `insert(k, get_or(k,0)+delta)` que busca dos veces. Ad-hoc
    // sobre valores numéricos (int|float), como `+`; público (UFCS `m.add_to(k, d)`), sin envoltorio de
    // prelude (el constraint int|float no se expresa en una firma genérica).
    Builtin { name: "add_to", opcode: OpCode::MapAdd, check: |a| {
        arity(a, 3, "add_to", " (map, key, delta)")?;
        let (kt, vt) = match &a[0] {
            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
            other => return Err((Some(0), format!("add_to expects a Map as first argument, not {}", other))),
        };
        if vt != Type::Int && vt != Type::Float {
            return Err((Some(0), format!("add_to requires a Map with int or float values, not {}", vt)));
        }
        if a[1] != kt { return Err((Some(1), format!("add_to: the Map key is {} but got {}", kt, a[1]))); }
        if a[2] != vt { return Err((Some(2), format!("add_to: the delta is {} but the Map value is {}", a[2], vt))); }
        Ok(Type::Unit)
    } },
    // __map_remove(m, k) -> [V] (M13.1b): quita k del mapa; [] si no estaba, [v] si sí. Prelude → Option.
    Builtin { name: "__map_remove", opcode: OpCode::MapRemove, check: |a| {
        arity(a, 2, "__map_remove", " (map, key)")?;
        let (kt, vt) = match &a[0] {
            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
            other => return Err((Some(0), format!("__map_remove expects a Map as first argument, not {}", other))),
        };
        if a[1] != kt { return Err((Some(1), format!("__map_remove: the Map key is {} but got {}", kt, a[1]))); }
        Ok(Type::Array(Box::new(vt)))
    } },
    // --- Matemáticas (M15.1a) ---
    // Funciones unarias float -> float, todas bajo el opcode parametrizado MathF(MathFn).
    Builtin { name: "__sqrt",  opcode: OpCode::MathF(MathFn::Sqrt),  check: |a| mathf_check(a, "sqrt") },
    Builtin { name: "__sin",   opcode: OpCode::MathF(MathFn::Sin),   check: |a| mathf_check(a, "sin") },
    Builtin { name: "__cos",   opcode: OpCode::MathF(MathFn::Cos),   check: |a| mathf_check(a, "cos") },
    Builtin { name: "__tan",   opcode: OpCode::MathF(MathFn::Tan),   check: |a| mathf_check(a, "tan") },
    Builtin { name: "__ln",    opcode: OpCode::MathF(MathFn::Ln),    check: |a| mathf_check(a, "ln") },
    Builtin { name: "__log10", opcode: OpCode::MathF(MathFn::Log10), check: |a| mathf_check(a, "log10") },
    Builtin { name: "__exp",   opcode: OpCode::MathF(MathFn::Exp),   check: |a| mathf_check(a, "exp") },
    Builtin { name: "__floor", opcode: OpCode::MathF(MathFn::Floor), check: |a| mathf_check(a, "floor") },
    Builtin { name: "__ceil",  opcode: OpCode::MathF(MathFn::Ceil),  check: |a| mathf_check(a, "ceil") },
    Builtin { name: "__round", opcode: OpCode::MathF(MathFn::Round), check: |a| mathf_check(a, "round") },
    // M65.2: trig inversa y compañía (unarias → mismo opcode parametrizado).
    Builtin { name: "__asin",  opcode: OpCode::MathF(MathFn::Asin),  check: |a| mathf_check(a, "asin") },
    Builtin { name: "__acos",  opcode: OpCode::MathF(MathFn::Acos),  check: |a| mathf_check(a, "acos") },
    Builtin { name: "__atan",  opcode: OpCode::MathF(MathFn::Atan),  check: |a| mathf_check(a, "atan") },
    Builtin { name: "__log2",  opcode: OpCode::MathF(MathFn::Log2),  check: |a| mathf_check(a, "log2") },
    Builtin { name: "__trunc", opcode: OpCode::MathF(MathFn::Trunc), check: |a| mathf_check(a, "trunc") },
    // ray-daw #616: hiperbólicas y sus inversas.
    Builtin { name: "__sinh", opcode: OpCode::MathF(MathFn::Sinh), check: |a| mathf_check(a, "sinh") },
    Builtin { name: "__cosh", opcode: OpCode::MathF(MathFn::Cosh), check: |a| mathf_check(a, "cosh") },
    Builtin { name: "__tanh", opcode: OpCode::MathF(MathFn::Tanh), check: |a| mathf_check(a, "tanh") },
    Builtin { name: "__asinh", opcode: OpCode::MathF(MathFn::Asinh), check: |a| mathf_check(a, "asinh") },
    Builtin { name: "__acosh", opcode: OpCode::MathF(MathFn::Acosh), check: |a| mathf_check(a, "acosh") },
    Builtin { name: "__atanh", opcode: OpCode::MathF(MathFn::Atanh), check: |a| mathf_check(a, "atanh") },
    // pow(base, exp) -> float.
    Builtin { name: "__pow", opcode: OpCode::Pow, check: |a| {
        arity(a, 2, "pow", " (base, exponente)")?;
        if a[0] != Type::Float { return Err((Some(0), format!("pow expects a float, not {}", a[0]))); }
        if a[1] != Type::Float { return Err((Some(1), format!("pow expects a float, not {}", a[1]))); }
        Ok(Type::Float)
    } },
    // M65.2: atan2(y, x) -> float (binaria, como pow).
    Builtin { name: "__atan2", opcode: OpCode::Atan2, check: |a| {
        arity(a, 2, "atan2", " (y, x)")?;
        if a[0] != Type::Float { return Err((Some(0), format!("atan2 expects a float, not {}", a[0]))); }
        if a[1] != Type::Float { return Err((Some(1), format!("atan2 expects a float, not {}", a[1]))); }
        Ok(Type::Float)
    } },
    // M49.1b: abs/min/max/pi/e se movieron a `std/math` como funciones puras en raylang (abs vía el
    // trait `Signed`; min/max vía `Ord`; pi/e nularias) → ya no son builtins ni tienen opcode.

    // --- Reloj (M15.1b) y aleatoriedad → M49.2: `std/time` (now/monotonic/sleep) y `std/random`. Aquí
    // solo los primitivos internos `__now`/`__monotonic`/`__sleep`/`__random`/`__random_int`. ---
    // --- FFI (M41 + revisión jul 2026): errno del hilo, envuelto por `std/ffi.errno()`. ---
    Builtin { name: "__ffi_errno", opcode: OpCode::FfiErrno, check: |a| { nullary(a, "__ffi_errno")?; Ok(Type::Int) } },
    // M417 (rayffi #215): ¿se puede cargar la librería? (std/ffi.library_available).
    Builtin { name: "__ffi_lib_available", opcode: OpCode::FfiLibAvailable, check: |a| {
        arity(a, 1, "__ffi_lib_available", " (lib)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ffi_lib_available expects a string (the library name), not {}", a[0]))); }
        Ok(Type::Bool)
    } },
    // rayserial #394: un `ptr` deja de ser del todo opaco (std/ffi.null/is_null/offset/addr/read).
    // Ninguno convierte un entero en `ptr`: un puntero no NULL solo puede salir de una `extern`,
    // así que declarar una `extern` sigue siendo la única salida de las garantías (SECURITY.md).
    Builtin { name: "__ffi_null", opcode: OpCode::FfiNull, check: |a| { nullary(a, "__ffi_null")?; Ok(Type::Ptr) } },
    Builtin { name: "__ffi_offset", opcode: OpCode::FfiOffset, check: |a| {
        arity(a, 2, "__ffi_offset", " (ptr, n)")?;
        if a[0] != Type::Ptr { return Err((Some(0), format!("__ffi_offset expects a ptr, not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__ffi_offset expects an int (the byte offset), not {}", a[1]))); }
        Ok(Type::Ptr)
    } },
    Builtin { name: "__ffi_addr", opcode: OpCode::FfiAddr, check: |a| {
        arity(a, 1, "__ffi_addr", " (ptr)")?;
        if a[0] != Type::Ptr { return Err((Some(0), format!("__ffi_addr expects a ptr, not {}", a[0]))); }
        Ok(Type::Int)
    } },
    Builtin { name: "__ffi_read", opcode: OpCode::FfiRead, check: |a| {
        arity(a, 2, "__ffi_read", " (ptr, n)")?;
        if a[0] != Type::Ptr { return Err((Some(0), format!("__ffi_read expects a ptr, not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__ffi_read expects an int (the length), not {}", a[1]))); }
        Ok(Type::Bytes)
    } },

    Builtin { name: "__now",       opcode: OpCode::Now,       check: |a| { nullary(a, "__now")?; Ok(Type::Int) } },
    Builtin { name: "__monotonic", opcode: OpCode::Monotonic, check: |a| { nullary(a, "__monotonic")?; Ok(Type::Int) } },
    Builtin { name: "__monotonic_nanos", opcode: OpCode::MonotonicNanos, check: |a| { nullary(a, "__monotonic_nanos")?; Ok(Type::Int) } },
    // M416 (rayzip #200): el desplazamiento de la zona local del SO en un instante (std/time.local_offset_ms).
    Builtin { name: "__local_offset", opcode: OpCode::LocalOffset, check: |a| {
        arity(a, 1, "__local_offset", " (instant_ms)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__local_offset expects an int (epoch-ms), not {}", a[0]))); }
        Ok(Type::Int)
    } },
    Builtin { name: "__random",  opcode: OpCode::Random,    check: |a| { nullary(a, "__random")?; Ok(Type::Float) } },
    Builtin { name: "__sleep", opcode: OpCode::Sleep, check: |a| {
        arity(a, 1, "__sleep", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sleep expects an int (ms), not {}", a[0]))); }
        Ok(Type::Unit)
    } },
    // M68.1: fija la semilla del PRNG (reproducibilidad; std/random.seed).
    Builtin { name: "__random_seed", opcode: OpCode::RandomSeed, check: |a| {
        arity(a, 1, "__random_seed", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__random_seed expects an int (the seed), not {}", a[0]))); }
        Ok(Type::Unit)
    } },
    Builtin { name: "__random_int", opcode: OpCode::RandomInt, check: |a| {
        arity(a, 1, "__random_int", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__random_int expects an int, not {}", a[0]))); }
        Ok(Type::Int)
    } },

    // panic(msg) -> unit (M13.2a): aborta la ejecución con `msg`. Lo usan `assert`/`assert_eq` del
    // prelude; es el único primitivo de runtime de M13.2 (el resto vive en raylang). Diverge (nunca
    // retorna), lo que aprovecha el análisis de divergencia del checker.
    Builtin { name: "panic", opcode: OpCode::Panic, check: |a| {
        arity(a, 1, "panic", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("panic expects a string, not {}", a[0]))); }
        Ok(Type::Unit)
    } },
    // __unicode_normalize(s, form) -> string (M131): normaliza `s` a la forma Unicode pedida
    // ("nfc"/"nfd"/"nfkc"/"nfkd"). Los wrappers de std/text (nfc/nfd/nfkc/nfkd) lo llaman con la
    // forma como literal; forma desconocida o build slim = error de ejecución claro.
    Builtin { name: "__unicode_normalize", opcode: OpCode::UnicodeNormalize, check: |a| {
        arity(a, 2, "__unicode_normalize", " (s, form)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__unicode_normalize expects a string, not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__unicode_normalize expects a string (the form), not {}", a[1]))); }
        Ok(Type::String)
    } },
    // exit(code) -> unit (M130): termina el PROCESO con ese código, desde cualquier fibra (flushea
    // stdout/stderr antes). Diverge como `panic` (el análisis de divergencia lo conoce); a
    // diferencia de panic no es un error: sin mensaje, sin traza, el código lo eliges tú.
    Builtin { name: "exit", opcode: OpCode::Exit, check: |a| {
        arity(a, 1, "exit", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("exit expects an int (the exit code), not {}", a[0]))); }
        Ok(Type::Unit)
    } },
    // eprint(x) -> unit (M11.2a): como print, pero a stderr.
    Builtin { name: "eprint", opcode: OpCode::EPrint, check: |a| {
        arity(a, 1, "eprint", "")?;
        if !printable(&a[0]) { return Err((Some(0), format!("eprint cannot print a {}", a[0]))); }
        Ok(Type::Unit)
    } },
    // __parse_int(s) -> [int] (M11.2a): [] si no parsea, [n] si sí. El prelude → Option<int>.
    // V2 (bench políglota): primitivo INTERNO de concatenación n-aria de strings. No lo escribe el
    // usuario: lo genera el checker (`lower_concat`) aplanando cadenas de `+`/interpolación. El
    // opcode de la fila es un PLACEHOLDER: la aridad es variable y el compilador emite
    // `ConcatN(argc)` por special-case (como `channel` por aridad). La regla tipa por si acaso
    // alguien lo escribe a mano: ≥2 strings → string (semántica idéntica a la cadena de `+`).
    Builtin { name: "__concat", opcode: OpCode::ConcatN(0), check: |a| {
        if a.len() < 2 {
            return Err((None, format!("__concat expects at least 2 arguments, got {}", a.len())));
        }
        for (i, t) in a.iter().enumerate() {
            if *t != Type::String {
                return Err((Some(i), format!("__concat expects strings, not {t}")));
            }
        }
        Ok(Type::String)
    } },
    // V5 (bench políglota): sort NATIVO para arreglos de primitivos. Interno: lo genera el checker
    // (`lower_sort_prim`) reescribiendo el `sort` del prelude cuando resuelve con el `impl Ord` de
    // un primitivo del prelude. La regla tipa por si alguien lo escribe a mano. `float` excluido
    // (su `<` con NaN no forma orden total; sigue por el merge sort del prelude).
    Builtin { name: "__sort_prim", opcode: OpCode::SortPrim, check: |a| {
        arity(a, 1, "__sort_prim", "")?;
        match &a[0] {
            Type::Array(t) if matches!(**t, Type::Int | Type::String | Type::Char) => Ok(a[0].clone()),
            other => Err((Some(0), format!("__sort_prim expects [int], [string] or [char], not {other}"))),
        }
    } },
    // D3 (jsondeserialize): formas FUSIONADAS de `<wrapper>(…).unwrap_or(d)` — las genera el
    // checker (`lower_prelude_fusions`) cuando el wrapper del prelude y el `unwrap_or` de
    // `OptionOps` son los del prelude (sin overrides). Reglas por si se escriben a mano.
    Builtin { name: "__index_of_or", opcode: OpCode::IndexOfOr, check: |a| {
        arity(a, 3, "__index_of_or", "")?;
        for (i, t) in a.iter().take(2).enumerate() {
            if *t != Type::String { return Err((Some(i), format!("__index_of_or expects a string, not {t}"))); }
        }
        if a[2] != Type::Int { return Err((Some(2), format!("__index_of_or expects an int default, not {}", a[2]))); }
        Ok(Type::Int)
    } },
    Builtin { name: "__last_index_of_or", opcode: OpCode::LastIndexOfOr, check: |a| {
        arity(a, 3, "__last_index_of_or", "")?;
        for (i, t) in a.iter().take(2).enumerate() {
            if *t != Type::String { return Err((Some(i), format!("__last_index_of_or expects a string, not {t}"))); }
        }
        if a[2] != Type::Int { return Err((Some(2), format!("__last_index_of_or expects an int default, not {}", a[2]))); }
        Ok(Type::Int)
    } },
    Builtin { name: "__parse_int_or", opcode: OpCode::ParseIntOr, check: |a| {
        arity(a, 2, "__parse_int_or", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__parse_int_or expects a string, not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__parse_int_or expects an int default, not {}", a[1]))); }
        Ok(Type::Int)
    } },
    Builtin { name: "__parse_int", opcode: OpCode::ParseInt, check: |a| {
        arity(a, 1, "__parse_int", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__parse_int expects a string, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // __parse_float(s) -> [float] (M14): [] si no parsea, [f] si sí. El prelude → Option<float>.
    Builtin { name: "__parse_float", opcode: OpCode::ParseFloat, check: |a| {
        arity(a, 1, "__parse_float", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__parse_float expects a string, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Float)))
    } },
    // __read_line() -> [string] (M11.2a): [] en EOF, [linea] si no. El prelude → Option<string>.
    Builtin { name: "__read_line", opcode: OpCode::ReadLine, check: |a| {
        nullary(a, "__read_line")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __env(s) -> [string] (M11.2b): [] si no existe, [valor] si sí. El prelude → Option<string>.
    Builtin { name: "__env", opcode: OpCode::Env, check: |a| {
        arity(a, 1, "__env", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__env expects a string, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // args() -> [string] (M11.2b): argumentos de la línea de comandos del programa.
    Builtin { name: "args", opcode: OpCode::Args, check: |a| {
        nullary(a, "args")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M235 (ray-sublime #69): platform() -> string — "macos" | "linux" | "windows" | … (std::env::consts::OS).
    Builtin { name: "platform", opcode: OpCode::Platform, check: |a| {
        nullary(a, "platform")?;
        Ok(Type::String)
    } },
    // M247: arch() -> string — la arquitectura de la CPU como la nombra Rust ("aarch64", "x86_64").
    Builtin { name: "arch", opcode: OpCode::Arch, check: |a| {
        nullary(a, "arch")?;
        Ok(Type::String)
    } },
    // M247: __app_info() -> [string] ([id, version, public_key, build]); std/update → current()/app_id().
    Builtin { name: "__app_info", opcode: OpCode::AppInfo, check: |a| {
        nullary(a, "__app_info")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M263: __ui_frontend_url() -> string — la URL del dev server del frontend bajo `ray dev`
    // (vacía fuera de él); std/ui → app_url()/app://.
    Builtin { name: "__ui_frontend_url", opcode: OpCode::UiFrontendUrl, check: |a| {
        nullary(a, "__ui_frontend_url")?;
        Ok(Type::String)
    } },
    // M88.1: signals() -> Channel<int> — el canal de señales del SO (SIGTERM/SIGINT).
    // Singleton del proceso; compone con recv/select como cualquier canal. Solo VM.
    Builtin { name: "signals", opcode: OpCode::Signals, check: |a| {
        nullary(a, "signals")?;
        Ok(Type::Channel(Box::new(Type::Int)))
    } },
    // M357 (raylb L1): __signal_listen(sig) -> bool — una señal EXTRA entra al canal de signals().
    Builtin { name: "__signal_listen", opcode: OpCode::SignalListen, check: |a| {
        arity(a, 1, "__signal_listen", " (signal)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__signal_listen expects an int (the signal number), not {}", a[0]))); }
        Ok(Type::Bool)
    } },
    // __read_file(path) -> [string] (M11.2c): ["ok", contenido] o ["err", msg]. Prelude → Result.
    Builtin { name: "__read_file", opcode: OpCode::ReadFile, check: |a| {
        arity(a, 1, "__read_file", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__read_file expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __write_file(path, contenido) -> [string] (M11.2c): ["ok"] o ["err", msg]. Prelude → Result.
    Builtin { name: "__write_file", opcode: OpCode::WriteFile, check: |a| {
        arity(a, 2, "__write_file", " (path, contenido)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__write_file expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__write_file expects a string (the contents), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __remove_file(ruta) -> [string] (M11.7c): ["ok"] o ["err", msg]. Prelude → Result<int,string>.
    Builtin { name: "__remove_file", opcode: OpCode::RemoveFile, check: |a| {
        arity(a, 1, "__remove_file", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__remove_file expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __list_dir(ruta) -> [string] (M11.7c): ["ok", n0, …] o ["err", msg]. Prelude → Result<[string],…>.
    Builtin { name: "__list_dir", opcode: OpCode::ListDir, check: |a| {
        arity(a, 1, "__list_dir", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__list_dir expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M67: directorios y metadatos. Las etiquetadas → [string] (["ok"(, dato)]/["err", msg]);
    // los tests → bool. std/fs las envuelve en Result/bool.
    Builtin { name: "__mkdir", opcode: OpCode::FsTagged(FsOp::Mkdir), check: |a| {
        arity(a, 1, "__mkdir", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__mkdir expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__remove_dir", opcode: OpCode::FsTagged(FsOp::RemoveDir), check: |a| {
        arity(a, 1, "__remove_dir", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__remove_dir expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M216: __remove_all(path) / __temp_dir() / __make_temp_dir(prefix) — etiquetados como los demás.
    Builtin { name: "__remove_all", opcode: OpCode::FsTagged(FsOp::RemoveAll), check: |a| {
        arity(a, 1, "__remove_all", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__remove_all expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__temp_dir", opcode: OpCode::FsTagged(FsOp::TempDir), check: |a| {
        arity(a, 0, "__temp_dir", "")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__make_temp_dir", opcode: OpCode::FsTagged(FsOp::MakeTempDir), check: |a| {
        arity(a, 1, "__make_temp_dir", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__make_temp_dir expects a string (the prefix), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__file_size", opcode: OpCode::FsTagged(FsOp::FileSize), check: |a| {
        arity(a, 1, "__file_size", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__file_size expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __stat(path) -> [string] (M115.3): ["ok", kind, mode, size, mtime_ms] o ["err", msg] — SIN
    // seguir symlinks (lstat). std/fs → Result<Stat, string>.
    Builtin { name: "__stat", opcode: OpCode::FsTagged(FsOp::Stat), check: |a| {
        arity(a, 1, "__stat", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__stat expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __real_path(path) -> [string] (M265): ["ok", ruta_real] o ["err", msg]. std/fs → Result<string,string>.
    Builtin { name: "__real_path", opcode: OpCode::FsTagged(FsOp::RealPath), check: |a| {
        arity(a, 1, "__real_path", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__real_path expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __chmod(path, mode) -> [string] (M115.3): ["ok"] o ["err", msg]. std/fs → Result<int,string>.
    Builtin { name: "__chmod", opcode: OpCode::Chmod, check: |a| {
        arity(a, 2, "__chmod", " (path, mode)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__chmod expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__chmod expects an int (the mode bits), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__mtime", opcode: OpCode::FsTagged(FsOp::Mtime), check: |a| {
        arity(a, 1, "__mtime", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__mtime expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__rename", opcode: OpCode::FsTagged(FsOp::Rename), check: |a| {
        arity(a, 2, "__rename", " (origen, target)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__rename expects a string (the source), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__rename expects a string (the target), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __symlink(target, link) -> [string] (M304): ["ok"] o ["err", msg]. std/fs → Result<int, string>.
    Builtin { name: "__symlink", opcode: OpCode::FsTagged(FsOp::Symlink), check: |a| {
        arity(a, 2, "__symlink", " (target, link)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__symlink expects a string (the target), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__symlink expects a string (the link path), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __read_link(path) -> [string] (rayzip #195): ["ok", destino] o ["err", msg].
    Builtin { name: "__read_link", opcode: OpCode::FsTagged(FsOp::ReadLink), check: |a| {
        arity(a, 1, "__read_link", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__read_link expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __create_mode(path, mode) / __mkdir_mode(path, mode) -> [string] (raycert #382): el modo como texto.
    Builtin { name: "__create_mode", opcode: OpCode::FsTagged(FsOp::CreateMode), check: |a| {
        arity(a, 2, "__create_mode", " (path, mode)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__create_mode expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__create_mode expects a string (the mode bits), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__mkdir_mode", opcode: OpCode::FsTagged(FsOp::MkdirMode), check: |a| {
        arity(a, 2, "__mkdir_mode", " (path, mode)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__mkdir_mode expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__mkdir_mode expects a string (the mode bits), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __set_mtime(path, ms) -> [string] (rayzip #194): ms como texto (las ops etiquetadas son de strings).
    Builtin { name: "__set_mtime", opcode: OpCode::FsTagged(FsOp::SetMtime), check: |a| {
        arity(a, 2, "__set_mtime", " (path, ms)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__set_mtime expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__set_mtime expects a string (the epoch-ms), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__copy_file", opcode: OpCode::FsTagged(FsOp::CopyFile), check: |a| {
        arity(a, 2, "__copy_file", " (origen, target)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__copy_file expects a string (the source), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__copy_file expects a string (the target), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__is_dir", opcode: OpCode::FsTest(FsTest::IsDir), check: |a| {
        arity(a, 1, "__is_dir", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__is_dir expects a string (the path), not {}", a[0]))); }
        Ok(Type::Bool)
    } },
    Builtin { name: "__is_file", opcode: OpCode::FsTest(FsTest::IsFile), check: |a| {
        arity(a, 1, "__is_file", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("__is_file expects a string (the path), not {}", a[0]))); }
        Ok(Type::Bool)
    } },
    Builtin { name: "__append_file_bytes", opcode: OpCode::AppendFileBytes, check: |a| {
        arity(a, 2, "__append_file_bytes", " (path, data)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__append_file_bytes expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__append_file_bytes expects bytes (the data), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __open(ruta, modo) -> [string] (M11.8): ["ok", handle] o ["err", msg]. Prelude → Result<int,…>.
    Builtin { name: "__open", opcode: OpCode::Open, check: |a| {
        arity(a, 2, "__open", " (path, mode)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__open expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__open expects a string (the mode), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __read_line_handle(h) -> [string] (M11.8): [] (EOF) o [linea]. Prelude → Option<string>.
    Builtin { name: "__read_line_handle", opcode: OpCode::ReadLineHandle, check: |a| {
        arity(a, 1, "__read_line_handle", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__read_line_handle expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __read_bytes_handle(h, max) -> [bytes] (M113): [b"ok", datos] | [b"eof"] | [b"err", msg].
    // std/fs → Result<Option<bytes>, string>.
    Builtin { name: "__read_bytes_handle", opcode: OpCode::ReadBytesHandle, check: |a| {
        arity(a, 2, "__read_bytes_handle", " (handle, max)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__read_bytes_handle expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__read_bytes_handle expects an int (the max), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __seek_handle(h, pos) -> [string] (M113): ["ok", nueva_pos] o ["err", msg]. std/fs → Result<int,string>.
    Builtin { name: "__seek_handle", opcode: OpCode::SeekHandle, check: |a| {
        arity(a, 2, "__seek_handle", " (handle, pos)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__seek_handle expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__seek_handle expects an int (the position), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __write_handle(h, s) -> [string] (M11.8): ["ok"] o ["err", msg]. Prelude → Result<int,string>.
    Builtin { name: "__write_handle", opcode: OpCode::WriteHandle, check: |a| {
        arity(a, 2, "__write_handle", " (handle, contenido)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__write_handle expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__write_handle expects a string (the content), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __write_bytes_handle(h, data) -> [string] (M115.1): ["ok"] o ["err", msg]. std/fs → Result<int,string>.
    Builtin { name: "__write_bytes_handle", opcode: OpCode::WriteBytesHandle, check: |a| {
        arity(a, 2, "__write_bytes_handle", " (handle, datos)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__write_bytes_handle expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__write_bytes_handle expects bytes (the data), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __sync_handle(h) -> [string] (M115.1): ["ok"] o ["err", msg]. std/fs → Result<int,string>.
    Builtin { name: "__sync_handle", opcode: OpCode::SyncHandle, check: |a| {
        arity(a, 1, "__sync_handle", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sync_handle expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __sync_data_handle(h) -> [string] (M307): ["ok"] o ["err", msg]. std/fs → Result<int,string>.
    Builtin { name: "__sync_data_handle", opcode: OpCode::SyncDataHandle, check: |a| {
        arity(a, 1, "__sync_data_handle", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__sync_data_handle expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __try_lock_handle(h) -> [string] (M115.2): ["ok","1"/"0"] o ["err", msg]. std/fs → Result<bool,string>.
    Builtin { name: "__try_lock_handle", opcode: OpCode::TryLockHandle, check: |a| {
        arity(a, 1, "__try_lock_handle", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__try_lock_handle expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __unlock_handle(h) -> [string] (M115.2): ["ok"] o ["err", msg]. std/fs → Result<int,string>.
    Builtin { name: "__unlock_handle", opcode: OpCode::UnlockHandle, check: |a| {
        arity(a, 1, "__unlock_handle", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__unlock_handle expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __watch(path) -> [string] (M115.4): ["ok", handle] o ["err", msg]. std/fs → Result<int,string>.
    Builtin { name: "__watch", opcode: OpCode::WatchOpen, check: |a| {
        arity(a, 1, "__watch", " (path)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__watch expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __watch_next(h, ms) -> [string] (M115.4): ["ok", kind, path] / ["timeout"] / ["err", msg].
    // ms < 0 = sin plazo; ms == 0 = sin esperar (pepa #342). En la VM APARCA la fibra (self-pipe del watcher, patrón StdinRead).
    Builtin { name: "__watch_next", opcode: OpCode::WatchNext, check: |a| {
        arity(a, 2, "__watch_next", " (handle, timeout ms)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__watch_next expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__watch_next expects an int (the timeout in ms), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // --- std/io (M107.1): stdout/stderr sin salto de línea + flush. Primitivos con arreglo
    // etiquetado ["ok"]/["err", msg]; el módulo std/io los envuelve en Result<int,string>. ---
    Builtin { name: "__stdout_write", opcode: OpCode::StdoutWrite, check: |a| {
        arity(a, 1, "__stdout_write", " (content)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__stdout_write expects a string, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__stderr_write", opcode: OpCode::StderrWrite, check: |a| {
        arity(a, 1, "__stderr_write", " (content)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__stderr_write expects a string, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__stdout_write_bytes", opcode: OpCode::StdoutWriteBytes, check: |a| {
        arity(a, 1, "__stdout_write_bytes", " (content)")?;
        if a[0] != Type::Bytes { return Err((Some(0), format!("__stdout_write_bytes expects bytes, not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__stdout_flush", opcode: OpCode::StdoutFlush, check: |a| {
        nullary(a, "__stdout_flush")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // --- std/io (M107.2): lectura de stdin POR BYTES. En la VM aparca la fibra (poller sobre el
    // fd 0, patrón SocketRead); el arreglo devuelto usa tags en bytes (como __proc_try_wait). ---
    // __stdin_read(max) -> [bytes]: [datos] (1..=max octetos) o [] (EOF).
    Builtin { name: "__stdin_read", opcode: OpCode::StdinRead, check: |a| {
        arity(a, 1, "__stdin_read", " (max bytes)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__stdin_read expects an int (max bytes), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __stdin_read_timeout(max, ms) -> [bytes]: [b"data", datos] | [b"eof"] | [b"timeout"].
    Builtin { name: "__stdin_read_timeout", opcode: OpCode::StdinReadTimeout, check: |a| {
        arity(a, 2, "__stdin_read_timeout", " (max bytes, timeout ms)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__stdin_read_timeout expects an int (max bytes), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__stdin_read_timeout expects an int (the timeout in ms), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // --- std/term (M107.3): terminal — isatty, tamaño, modo crudo. ---
    // __term_is_tty(fd) -> bool: ¿el fd (0/1/2) es una terminal?
    Builtin { name: "__term_is_tty", opcode: OpCode::TermIsTty, check: |a| {
        arity(a, 1, "__term_is_tty", " (fd)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__term_is_tty expects an int (the fd), not {}", a[0]))); }
        Ok(Type::Bool)
    } },
    // __term_size() -> [int]: [cols, rows], o [] si no hay terminal.
    Builtin { name: "__term_size", opcode: OpCode::TermSize, check: |a| {
        nullary(a, "__term_size")?;
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // __term_size_px() -> [int]: [ancho_px, alto_px], o [] si no hay terminal o no reporta
    // píxeles (muchos terminales dejan ws_xpixel/ws_ypixel en 0 — jamás un 0 que divida).
    Builtin { name: "__term_size_px", opcode: OpCode::TermSizePx, check: |a| {
        nullary(a, "__term_size_px")?;
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // __audio_open(rate, channels) -> [string] (M145): ["ok", handle] o ["err", msg]. Abre una
    // salida PCM s16le; el handle es un PipeW del registro — `__audio_write` comparte el opcode
    // de escritura con contrapresión y `close(h)` es el EOF que drena y termina.
    Builtin { name: "__audio_open", opcode: OpCode::AudioOpen, check: |a| {
        // M158: tercer arg latency_ms (0 = default) — el hint dimensiona anillo/buffers/chunk.
        // M398: cuarto arg format ("s16le" | "s24le" | "s32le" | "f32le").
        arity(a, 4, "__audio_open", " (sample_rate, channels, latency_ms, format)")?;
        for (i, what) in ["sample rate", "channel count", "latency in ms"].iter().enumerate() {
            if a[i] != Type::Int { return Err((Some(i), format!("__audio_open expects an int (the {what}), not {}", a[i]))); }
        }
        if a[3] != Type::String { return Err((Some(3), format!("__audio_open expects a string (the sample format), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M398 (rayplay #166): __audio_flush(h) -> [string]: ["ok", ""] o ["err", msg]. Descarta lo
    // encolado (pipe + anillo del backend) sin cerrar la salida.
    Builtin { name: "__audio_flush", opcode: OpCode::AudioFlush, check: |a| {
        arity(a, 1, "__audio_flush", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__audio_flush expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __audio_played(h) -> [string] (M158): ["ok", ms] o ["err", msg] — la posición REAL de
    // reproducción según el backend (GetCurrentTime / snd_pcm_delay / getFramesRead).
    Builtin { name: "__audio_played", opcode: OpCode::AudioPlayed, check: |a| {
        arity(a, 1, "__audio_played", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__audio_played expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __audio_write(h, samples) -> [string] (M145): alias con opcode COMPARTIDO con
    // `__socket_write_bytes` (el precedente de `__proc_write`): el camino de escritura despacha
    // por tipo de handle y el pipe lleno APARCA la fibra — el pacing sale del dispositivo.
    Builtin { name: "__audio_write", opcode: OpCode::SocketWriteBytes, check: |a| {
        arity(a, 2, "__audio_write", " (handle, samples)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__audio_write expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__audio_write expects bytes (the samples), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __audio_drain(h) -> [string] (M145): ["ok", ""] o ["err", msg]. Bloquea hasta que lo
    // escrito haya sonado (pipe vacío + margen del buffer del dispositivo).
    Builtin { name: "__audio_drain", opcode: OpCode::AudioDrain, check: |a| {
        arity(a, 1, "__audio_drain", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__audio_drain expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_open(title, url, w, h) -> [string] (M146): ["ok", handle] o ["err", msg]. Abre una
    // ventana nativa con el webview del sistema cargando `url`; `close(h)` la cierra.
    Builtin { name: "__ui_open", opcode: OpCode::UiOpen, check: |a| {
        arity(a, 4, "__ui_open", " (title, url, width, height)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_open expects a string (the title), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_open expects a string (the url), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__ui_open expects an int (the width), not {}", a[2]))); }
        if a[3] != Type::Int { return Err((Some(3), format!("__ui_open expects an int (the height), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_open_with(title, url, w, h, min_w, min_h, resizable, center, autosave, titlebar_color,
    // minimizable) -> [string] (M210, M224, M230): la ventana con opciones; misma respuesta que __ui_open.
    Builtin { name: "__ui_open_with", opcode: OpCode::UiOpenWith, check: |a| {
        arity(a, 16, "__ui_open_with", " (title, url, width, height, min_width, min_height, resizable, center, autosave, titlebar_color, minimizable, kind, always_on_top, parent, background, extra)")?;
        let want = [Type::String, Type::String, Type::Int, Type::Int, Type::Int, Type::Int, Type::Bool, Type::Bool, Type::String, Type::String, Type::Bool, Type::String, Type::Bool, Type::Int, Type::String, Type::String];
        for (i, t) in want.iter().enumerate() {
            if a[i] != *t { return Err((Some(i), format!("__ui_open_with expects {} as argument {}, not {}", t, i + 1, a[i]))); }
        }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_eval_js(h, js) -> [string] (M146): ["ok"] o ["err", msg]. Fire-and-forget: no espera
    // el resultado del JS (el eval con retorno exige el ABI de blocks objc; v2).
    Builtin { name: "__ui_eval_js", opcode: OpCode::UiEvalJs, check: |a| {
        arity(a, 2, "__ui_eval_js", " (handle, js)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_eval_js expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_eval_js expects a string (the JavaScript), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __onig_compile(pattern) -> [string] (M232): ["ok", id, nombre_0, nombre_1, …] o ["err", msg].
    // El dialecto Oniguruma de `regex.onig` vive en ray_runtime (fancy-regex): sin espejo raylang.
    Builtin { name: "__onig_compile", opcode: OpCode::OnigCompile, check: |a| {
        arity(a, 1, "__onig_compile", " (pattern)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__onig_compile expects a string (the pattern), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __onig_search(id, text, from, anchored) -> [int] (M232): [s0, e0, s1, e1, …] por carácter
    // (-1 para un grupo ausente), [] sin match, [-1] si se superó el límite de backtracking.
    Builtin { name: "__onig_search", opcode: OpCode::OnigSearch, check: |a| {
        arity(a, 4, "__onig_search", " (handle, text, from, anchored)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__onig_search expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__onig_search expects a string (the text), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__onig_search expects an int (from), not {}", a[2]))); }
        if a[3] != Type::Bool { return Err((Some(3), format!("__onig_search expects a bool (anchored), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::Int)))
    } },
    // __ui_desktop(kind, path) -> [string] (M235): "open_path" | "reveal" → ["ok"] / ["err", msg].
    Builtin { name: "__ui_desktop", opcode: OpCode::UiDesktop, check: |a| {
        arity(a, 2, "__ui_desktop", " (kind, path)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_desktop expects a string (the kind), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_desktop expects a string (the path), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_clipboard(op, text) -> [string] (M235): "write" → ["ok"]; "read" → ["ok", texto]; ["err", msg].
    Builtin { name: "__ui_clipboard", opcode: OpCode::UiClipboard, check: |a| {
        arity(a, 2, "__ui_clipboard", " (op, text)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_clipboard expects a string (the op), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_clipboard expects a string (the text), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_menu_at(position, title, items) -> [string] (M236): como __ui_menu, en la posición dada (-1 = al final).
    Builtin { name: "__ui_menu_at", opcode: OpCode::UiMenuAt, check: |a| {
        arity(a, 3, "__ui_menu_at", " (position, title, items)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_menu_at expects an int (the position), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_menu_at expects a string (the title), not {}", a[1]))); }
        if a[2] != Type::Array(Box::new(Type::String)) { return Err((Some(2), format!("__ui_menu_at expects [string] (the items), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_replace_menu(title, items) -> [string] (M250): reemplaza los items del menú con ese título.
    Builtin { name: "__ui_replace_menu", opcode: OpCode::UiReplaceMenu, check: |a| {
        arity(a, 2, "__ui_replace_menu", " (title, items)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_replace_menu expects a string (the title), not {}", a[0]))); }
        if a[1] != Type::Array(Box::new(Type::String)) { return Err((Some(1), format!("__ui_replace_menu expects [string] (the items), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_set_menu_item(tag, enabled, checked) -> [string] (M236): estado de un item por tag.
    Builtin { name: "__ui_set_menu_item", opcode: OpCode::UiSetMenuItem, check: |a| {
        arity(a, 3, "__ui_set_menu_item", " (tag, enabled, checked)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_set_menu_item expects a string (the tag), not {}", a[0]))); }
        if a[1] != Type::Bool { return Err((Some(1), format!("__ui_set_menu_item expects a bool (enabled), not {}", a[1]))); }
        if a[2] != Type::Bool { return Err((Some(2), format!("__ui_set_menu_item expects a bool (checked), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_set_background(h, color) -> [string] (M327): "#rrggbb" o "" (sistema) → ["ok"] / ["err", msg].
    Builtin { name: "__ui_set_background", opcode: OpCode::UiSetBackground, check: |a| {
        arity(a, 2, "__ui_set_background", " (handle, color)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_set_background expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_set_background expects a string (the color), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_set_titlebar(h, color) -> [string] (M239): "#rrggbb" o "" (sistema) → ["ok"] / ["err", msg].
    Builtin { name: "__ui_set_titlebar", opcode: OpCode::UiSetTitlebar, check: |a| {
        arity(a, 2, "__ui_set_titlebar", " (handle, color)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_set_titlebar expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_set_titlebar expects a string (the color), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_window(h, op, arg) -> [string] (M257): set_title / set_edited / intercept_close /
    // intercept_quit sobre una ventana abierta (['ok'] / ['err', msg]).
    Builtin { name: "__ui_window", opcode: OpCode::UiWindow, check: |a| {
        arity(a, 3, "__ui_window", " (handle, op, arg)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_window expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_window expects a string (the operation), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__ui_window expects a string (the argument), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_focus(h) -> [string] (M229): trae al frente y da el foco a la ventana `h`.
    Builtin { name: "__ui_focus", opcode: OpCode::UiFocus, check: |a| {
        arity(a, 1, "__ui_focus", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_focus expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_reply(h, id, value, as_json) -> [string] (M225): resuelve la Promise `id` de la página
    // con `value` (as_json → la página recibe JSON.parse(value)). El escape del literal JS es
    // nativo y lineal; misma respuesta etiquetada que __ui_eval_js.
    Builtin { name: "__ui_reply", opcode: OpCode::UiReply, check: |a| {
        arity(a, 4, "__ui_reply", " (handle, id, value, as_json)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_reply expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__ui_reply expects an int (the request id), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__ui_reply expects a string (the value), not {}", a[2]))); }
        if a[3] != Type::Bool { return Err((Some(3), format!("__ui_reply expects a bool (as_json), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_mount(kind, prefix, source) -> [string] (M226): monta bajo ray://app/<prefix>/ ("dir").
    Builtin { name: "__ui_mount", opcode: OpCode::UiMount, check: |a| {
        arity(a, 3, "__ui_mount", " (kind, prefix, source)")?;
        for (i, what) in ["the kind", "the prefix", "the source"].iter().enumerate() {
            if a[i] != Type::String { return Err((Some(i), format!("__ui_mount expects a string ({what}), not {}", a[i]))); }
        }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_mount_bytes(path, data) -> [string] (M226): un archivo en memoria bajo ray://app/<path>.
    Builtin { name: "__ui_mount_bytes", opcode: OpCode::UiMountBytes, check: |a| {
        arity(a, 2, "__ui_mount_bytes", " (path, data)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_mount_bytes expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__ui_mount_bytes expects bytes (the data), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_menu(title, items) -> [string] (M148): ["ok"] o ["err", msg]. items codificados
    // "tag\ttitle\tshortcut"; un click emite el evento ("menu", 0, tag).
    Builtin { name: "__ui_menu", opcode: OpCode::UiMenu, check: |a| {
        arity(a, 2, "__ui_menu", " (title, items)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_menu expects a string (the title), not {}", a[0]))); }
        if a[1] != Type::Array(Box::new(Type::String)) { return Err((Some(1), format!("__ui_menu expects a [string] (the encoded items), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_app_menu(name, items) -> [string] (M151): ["ok"] o ["err", msg]. Items para el menú
    // de APLICACIÓN (macOS; encima de Hide/Quit) + título opcional; "role:about" = About nativo.
    Builtin { name: "__ui_app_menu", opcode: OpCode::UiAppMenu, check: |a| {
        arity(a, 2, "__ui_app_menu", " (name, items)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_app_menu expects a string (the app name), not {}", a[0]))); }
        if a[1] != Type::Array(Box::new(Type::String)) { return Err((Some(1), format!("__ui_app_menu expects a [string] (the encoded items), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_set_about(name, version, description, copyright) -> [string] (M155): ["ok"] o
    // ["err", msg]. Declara el contenido del panel About nativo ("" = omitir campo).
    Builtin { name: "__ui_set_about", opcode: OpCode::UiSetAbout, check: |a| {
        arity(a, 4, "__ui_set_about", " (name, version, description, copyright)")?;
        for (i, what) in ["name", "version", "description", "copyright"].iter().enumerate() {
            if a[i] != Type::String { return Err((Some(i), format!("__ui_set_about expects a string (the {what}), not {}", a[i]))); }
        }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_dialog_with(kind, title, dir, suggested, filters, multiple) -> [string] (M258):
    // ["ok", path...] / ["none"] / ["err", msg]. MODAL como __ui_dialog.
    Builtin { name: "__ui_dialog_with", opcode: OpCode::UiDialogWith, check: |a| {
        arity(a, 6, "__ui_dialog_with", " (kind, title, dir, suggested, filters, multiple)")?;
        for (i, what) in ["kind", "title", "directory", "suggested name"].iter().enumerate() {
            if a[i] != Type::String { return Err((Some(i), format!("__ui_dialog_with expects a string (the {what}), not {}", a[i]))); }
        }
        if a[4] != Type::Array(Box::new(Type::String)) { return Err((Some(4), format!("__ui_dialog_with expects [string] (the filters), not {}", a[4]))); }
        if a[5] != Type::Bool { return Err((Some(5), format!("__ui_dialog_with expects a bool (multiple), not {}", a[5]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_popup_menu(h, items) -> [string] (M259): menú contextual en el puntero (['ok'] / ['err', msg]).
    Builtin { name: "__ui_popup_menu", opcode: OpCode::UiPopupMenu, check: |a| {
        arity(a, 2, "__ui_popup_menu", " (handle, items)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_popup_menu expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Array(Box::new(Type::String)) { return Err((Some(1), format!("__ui_popup_menu expects [string] (the items), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_message(title, text, style, buttons) -> [string] (M258): ["ok", index] / ["err", msg]. MODAL.
    Builtin { name: "__ui_message", opcode: OpCode::UiMessage, check: |a| {
        arity(a, 4, "__ui_message", " (title, text, style, buttons)")?;
        for (i, what) in ["title", "text", "style"].iter().enumerate() {
            if a[i] != Type::String { return Err((Some(i), format!("__ui_message expects a string (the {what}), not {}", a[i]))); }
        }
        if a[3] != Type::Array(Box::new(Type::String)) { return Err((Some(3), format!("__ui_message expects [string] (the buttons), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_dialog(kind, arg) -> [string] (M148): ["ok", path] / ["none"] / ["err", msg]. MODAL:
    // bloquea al llamador lo que el usuario tarde (un modal a la vez).
    Builtin { name: "__ui_dialog", opcode: OpCode::UiDialog, check: |a| {
        arity(a, 2, "__ui_dialog", " (kind, arg)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__ui_dialog expects a string (the kind), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__ui_dialog expects a string (the argument), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __ui_next_event(ms) -> [string] (M146/M148): ["ok", kind, window, tag] / ["timeout"] / ["err", msg].
    // ms < 0 = sin plazo; ms == 0 = sin esperar (pepa #342). En la VM APARCA la fibra (self-pipe de la cola global, patrón
    // WatchNext); la cola es DEL PROCESO (los eventos de todas las ventanas llegan aquí).
    Builtin { name: "__ui_next_event", opcode: OpCode::UiNext, check: |a| {
        arity(a, 1, "__ui_next_event", " (timeout ms)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__ui_next_event expects an int (the timeout in ms), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __embed_read(path) -> [bytes] (M147): [b"ok", datos] o [b"err", msg]. Un asset del espacio
    // `[native] embed`: en VM/interp del disco EN VIVO (raíz del proyecto); en el binario nativo
    // con --embed, de la tabla horneada. std/embed → Result<bytes, string>.
    Builtin { name: "__embed_read", opcode: OpCode::EmbedRead, check: |a| {
        arity(a, 1, "__embed_read", " (path)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__embed_read expects a string (the path), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __embed_root(prefix) -> string (M234/M367): el directorio en disco que contiene las claves
    // bajo `prefix` cuando el programa corre bajo la toolchain ("" = toda la raíz de la app); ""
    // si van horneados (nativo), no hay configuración o el prefijo no cae en un dir embebido de
    // un solo origen. `ui.mount_embed` monta ese directorio en vivo; con "" monta por bytes.
    Builtin { name: "__embed_root", opcode: OpCode::EmbedRoot, check: |a| {
        arity(a, 1, "__embed_root", " (prefix)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__embed_root expects a string (the embed prefix), not {}", a[0]))); }
        Ok(Type::String)
    } },
    // M246: __proc_spawn_detached(program, args, dir, env, env_clear) -> [bytes] (["ok", pid] o
    // ["err", msg]): lanza y se olvida; el hijo sobrevive al padre. std/process → Cmd.spawn_detached.
    Builtin { name: "__proc_spawn_detached", opcode: OpCode::ProcSpawnDetached, check: |a| {
        arity(a, 5, "__proc_spawn_detached", " (program, args, dir, env, env_clear)")?;
        let str_arr = Type::Array(Box::new(Type::String));
        if a[0] != Type::String { return Err((Some(0), format!("__proc_spawn_detached expects a string (the program), not {}", a[0]))); }
        if a[1] != str_arr { return Err((Some(1), format!("__proc_spawn_detached expects a [string] (the arguments), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__proc_spawn_detached expects a string (the directory, \"\" = inherited), not {}", a[2]))); }
        if a[3] != str_arr { return Err((Some(3), format!("__proc_spawn_detached expects a [string] (the flattened env pairs), not {}", a[3]))); }
        if a[4] != Type::Bool { return Err((Some(4), format!("__proc_spawn_detached expects a bool (env_clear), not {}", a[4]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // M246: __self_command() -> [string]: cómo relanzar este programa (std/process → self_command).
    Builtin { name: "__self_command", opcode: OpCode::SelfCommand, check: |a| {
        nullary(a, "__self_command")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // M458 (pepa #418): __preferred_languages() -> [string]: etiquetas BCP 47 del sistema, por
    // orden de preferencia (std/locale → preferred_languages).
    Builtin { name: "__preferred_languages", opcode: OpCode::PreferredLanguages, check: |a| {
        nullary(a, "__preferred_languages")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __embed_list() -> [string] (M147): ["ok", clave…] (orden lexicográfico) o ["err", msg].
    Builtin { name: "__embed_list", opcode: OpCode::EmbedList, check: |a| {
        nullary(a, "__embed_list")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __term_raw_on() -> [string]: ["ok"] o ["err", msg]. Guarda el termios y activa el modo crudo.
    Builtin { name: "__term_raw_on", opcode: OpCode::TermRawOn, check: |a| {
        nullary(a, "__term_raw_on")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __term_raw_off() -> [string]: ["ok"] o ["err", msg]. Restaura el termios guardado (no-op si no hay).
    Builtin { name: "__term_raw_off", opcode: OpCode::TermRawOff, check: |a| {
        nullary(a, "__term_raw_off")?;
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // --- Cliente TCP (M15.2): primitivos con arreglo etiquetado; el prelude → Result. ---
    // __tcp_connect(host, port) -> [string]: ["ok", handle] o ["err", msg]. Prelude → Result<int,string>.
    Builtin { name: "__tcp_connect", opcode: OpCode::TcpConnect, check: |a| {
        arity(a, 2, "__tcp_connect", " (host, port)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__tcp_connect expects a string (the host), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__tcp_connect expects an int (the port), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __tcp_connect_timeout(host, port, ms) -> [string] (M122): como __tcp_connect con PLAZO — el
    // intento que agote `ms` falla con el error estable "connect timeout". std/net → Result<int,string>.
    Builtin { name: "__tcp_connect_timeout", opcode: OpCode::TcpConnectTimeout, check: |a| {
        arity(a, 3, "__tcp_connect_timeout", " (host, port, ms)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__tcp_connect_timeout expects a string (the host), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__tcp_connect_timeout expects an int (the port), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__tcp_connect_timeout expects an int (ms), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __peer_addr(h) -> [string] (M123): ["ok", "ip:puerto"] o ["err", msg] — la dirección del peer
    // de una conexión TCP/TLS. std/net → Result<string, string>.
    // __socket_shutdown_write(h) -> [string] (M130): ["ok"] o ["err", msg]. Half-close TCP
    // (shutdown SHUT_WR): el peer ve EOF; este lado sigue leyendo. std/net → Result<int,string>.
    Builtin { name: "__socket_shutdown_write", opcode: OpCode::SocketShutdownWrite, check: |a| {
        arity(a, 1, "__socket_shutdown_write", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_shutdown_write expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    Builtin { name: "__peer_addr", opcode: OpCode::PeerAddr, check: |a| {
        arity(a, 1, "__peer_addr", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__peer_addr expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __tls_peer_chain(h) -> [bytes] (raycert #379): [b"ok", der_hoja, der_intermedio…] o [b"err", msg].
    Builtin { name: "__tls_peer_chain", opcode: OpCode::TlsPeerChain, check: |a| {
        arity(a, 1, "__tls_peer_chain", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tls_peer_chain expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __tls_peer_cert(h) -> [string] (M124): ["ok", subject, issuer, not_before_ms, not_after_ms,
    // san...] o ["err", msg]. std/net lo envuelve en el struct PeerCert (patrón stat M115.3).
    Builtin { name: "__tls_peer_cert", opcode: OpCode::TlsPeerCert, check: |a| {
        arity(a, 1, "__tls_peer_cert", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tls_peer_cert expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __tls_connect(host, puerto) -> [string] (M19.4a): ["ok", handle] o ["err", msg]. Prelude →
    // Result<int,string>. Igual que __tcp_connect pero cifra con TLS (rustls); el handle se lee/escribe
    // con socket_read_bytes/socket_write_bytes (que desvían a TLS) y se cierra con close.
    Builtin { name: "__tls_connect", opcode: OpCode::TlsConnect, check: |a| {
        arity(a, 2, "__tls_connect", " (host, port)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__tls_connect expects a string (the host), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__tls_connect expects an int (the port), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __tls_connect_h2(host, puerto) -> [string] (M31.2a): como __tls_connect pero ofreciendo ALPN 'h2';
    // exige que el servidor negocie HTTP/2. ["ok", handle] o ["err", msg]. Prelude → Result<int,string>.
    Builtin { name: "__tls_connect_h2", opcode: OpCode::TlsConnectH2, check: |a| {
        arity(a, 2, "__tls_connect_h2", " (host, port)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__tls_connect_h2 expects a string (the host), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__tls_connect_h2 expects an int (the port), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // raygrpc #387: __tls_connect_opts(host, puerto, protocolos, ca_pem, insecure) -> [string]: TLS de
    // cliente con ALPN, CA propia y modo sin verificación por conexión. std/net → tls_connect_opts.
    Builtin { name: "__tls_connect_opts", opcode: OpCode::TlsConnectOpts, check: |a| {
        arity(a, 5, "__tls_connect_opts", " (host, port, protocols, ca_pem, insecure)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__tls_connect_opts expects a string (the host), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__tls_connect_opts expects an int (the port), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__tls_connect_opts expects a string (the protocols), not {}", a[2]))); }
        if a[3] != Type::String { return Err((Some(3), format!("__tls_connect_opts expects a string (the PEM of the CA), not {}", a[3]))); }
        if a[4] != Type::Bool { return Err((Some(4), format!("__tls_connect_opts expects a bool (insecure), not {}", a[4]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __tls_accept(handle, cert, clave) -> [string] (M19.4b): envuelve un socket TCP ya aceptado en una
    // sesión TLS de servidor con el certificado/clave PEM dados. ["ok", handle] o ["err", msg]. Prelude
    // → Result<int,string>. El mismo handle se lee/escribe con socket_read_bytes/socket_write_bytes.
    Builtin { name: "__tls_accept", opcode: OpCode::TlsAccept, check: |a| {
        arity(a, 3, "__tls_accept", " (handle, cert, key)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tls_accept expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__tls_accept expects a string (the PEM certificate), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__tls_accept expects a string (the PEM key), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // raygrpc #384: __tls_accept_alpn(h, cert, key, protocols) -> [string]: como __tls_accept,
    // anunciando los protocolos ALPN (separados por comas). std/net → tls_accept_alpn.
    Builtin { name: "__tls_accept_alpn", opcode: OpCode::TlsAcceptAlpn, check: |a| {
        arity(a, 4, "__tls_accept_alpn", " (handle, cert, key, protocols)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tls_accept_alpn expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__tls_accept_alpn expects a string (the PEM certificate), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__tls_accept_alpn expects a string (the PEM key), not {}", a[2]))); }
        if a[3] != Type::String { return Err((Some(3), format!("__tls_accept_alpn expects a string (the protocols), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // raygrpc #384: __tls_alpn(h) -> [string]: ["ok", protocolo] ("" = ninguno) o ["err", msg].
    Builtin { name: "__tls_alpn", opcode: OpCode::TlsAlpn, check: |a| {
        arity(a, 1, "__tls_alpn", " (handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tls_alpn expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // rayreq #250: __tls_upgrade_insecure(h, host) -> [string]: como __tls_upgrade sin verificar el
    // certificado del servidor. std/net → tls_upgrade_insecure.
    Builtin { name: "__tls_upgrade_insecure", opcode: OpCode::TlsUpgradeInsecure, check: |a| {
        arity(a, 2, "__tls_upgrade_insecure", " (handle, host)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tls_upgrade_insecure expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__tls_upgrade_insecure expects a string (the host), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __tls_upgrade(h, host) -> [string] (diferido TLS): STARTTLS de cliente sobre un TCP plano;
    // ["ok", handle] (el MISMO handle) o ["err", msg]. std/net → tls_upgrade.
    Builtin { name: "__tls_upgrade", opcode: OpCode::TlsUpgrade, check: |a| {
        arity(a, 2, "__tls_upgrade", " (handle, host)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tls_upgrade expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__tls_upgrade expects a string (the host), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __socket_read(h) -> [string]: ["ok", datos] o ["err", msg]. Prelude → Result<string,string>.
    Builtin { name: "__socket_read", opcode: OpCode::SocketRead, check: |a| {
        arity(a, 1, "__socket_read", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_read expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __socket_write(h, s) -> [string]: ["ok", ""] o ["err", msg]. Prelude → Result<int,string>.
    Builtin { name: "__socket_write", opcode: OpCode::SocketWrite, check: |a| {
        arity(a, 2, "__socket_write", " (handle, contenido)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_write expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__socket_write expects a string (the content), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // --- Servidor TCP (M15.3) ---
    // __tcp_listen(host, port) -> [string]: ["ok", handle] o ["err", msg]. Prelude → Result<int,string>.
    Builtin { name: "__tcp_listen", opcode: OpCode::TcpListen, check: |a| {
        arity(a, 2, "__tcp_listen", " (host, port)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__tcp_listen expects a string (the host), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__tcp_listen expects an int (the port), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __tcp_accept(listener) -> [string]: ["ok", handle] o ["err", msg]. Prelude → Result<int,string>.
    Builtin { name: "__tcp_accept", opcode: OpCode::TcpAccept, check: |a| {
        arity(a, 1, "__tcp_accept", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__tcp_accept expects an int (the listening handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __local_port(h) -> int (M15.3; M50.3: __x): el puerto local del socket (0 si no aplica). Total.
    // Envoltorio net.local_port en std/net.
    Builtin { name: "__local_port", opcode: OpCode::LocalPort, check: |a| {
        arity(a, 1, "__local_port", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("local_port expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Int)
    } },
    // __socket_set_read_timeout(h, ms) -> unit (M56.4): fija (ms > 0) o quita (ms <= 0) el timeout de
    // lectura del socket. Total (un handle que no es socket se ignora). Envoltorio net.set_read_timeout.
    Builtin { name: "__socket_set_read_timeout", opcode: OpCode::SocketSetReadTimeout, check: |a| {
        arity(a, 2, "__socket_set_read_timeout", " (handle, ms)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_set_read_timeout expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__socket_set_read_timeout expects an int (ms), not {}", a[1]))); }
        Ok(Type::Unit)
    } },
    // __socket_set_write_timeout(h, ms) -> unit (raysec #234): fija (ms > 0) o quita (ms <= 0) el
    // timeout de escritura del socket. Total. Envoltorio net.set_write_timeout.
    Builtin { name: "__socket_set_write_timeout", opcode: OpCode::SocketSetWriteTimeout, check: |a| {
        arity(a, 2, "__socket_set_write_timeout", " (handle, ms)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_set_write_timeout expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__socket_set_write_timeout expects an int (ms), not {}", a[1]))); }
        Ok(Type::Unit)
    } },
    // __socket_set_nodelay(h, on) -> unit (M203): TCP_NODELAY del socket. Total. Envoltorio net.set_nodelay.
    Builtin { name: "__socket_set_nodelay", opcode: OpCode::SocketSetNodelay, check: |a| {
        arity(a, 2, "__socket_set_nodelay", " (handle, on)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_set_nodelay expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Bool { return Err((Some(1), format!("__socket_set_nodelay expects a bool, not {}", a[1]))); }
        Ok(Type::Unit)
    } },
    // __socket_set_buffer(h, send, bytes) -> int (raystat #208): SO_SNDBUF/SO_RCVBUF; el tamaño
    // efectivo o -1. Envoltorios net.set_recv_buffer/set_send_buffer.
    Builtin { name: "__socket_set_buffer", opcode: OpCode::SocketSetBuffer, check: |a| {
        arity(a, 3, "__socket_set_buffer", " (handle, send, bytes)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_set_buffer expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Bool { return Err((Some(1), format!("__socket_set_buffer expects a bool (send), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__socket_set_buffer expects an int (the size in bytes), not {}", a[2]))); }
        Ok(Type::Int)
    } },
    // __socket_set_keepalive(h, on) -> unit (M207): SO_KEEPALIVE del socket. Total. Envoltorio net.set_keepalive.
    Builtin { name: "__socket_set_keepalive", opcode: OpCode::SocketSetKeepalive, check: |a| {
        arity(a, 2, "__socket_set_keepalive", " (handle, on)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__socket_set_keepalive expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::Bool { return Err((Some(1), format!("__socket_set_keepalive expects a bool, not {}", a[1]))); }
        Ok(Type::Unit)
    } },
    // --- UDP (M20.8) ---
    // __udp_bind(host, port) -> [string]: ["ok", handle] o ["err", msg]. Lib udp.ray → Result<int,string>.
    Builtin { name: "__udp_bind", opcode: OpCode::UdpBind, check: |a| {
        arity(a, 2, "__udp_bind", " (host, port)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__udp_bind expects a string (the host), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__udp_bind expects an int (the port), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __udp_send_to(h, host, port, datos) -> [string]: ["ok", n] o ["err", msg]. Lib → Result<int,string>.
    Builtin { name: "__udp_send_to", opcode: OpCode::UdpSendTo, check: |a| {
        arity(a, 4, "__udp_send_to", " (handle, host, port, data)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__udp_send_to expects an int (the handle), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__udp_send_to expects a string (the host), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__udp_send_to expects an int (the port), not {}", a[2]))); }
        if a[3] != Type::Bytes { return Err((Some(3), format!("__udp_send_to expects bytes (the data), not {}", a[3]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __udp_recv_from(h) -> [bytes]: [b"ok", host, puerto, datos] o [b"err", msg] (todo en bytes, homogéneo).
    // Lib → Result<Packet,string> con Packet{host,port,data}.
    Builtin { name: "__udp_recv_from", opcode: OpCode::UdpRecvFrom, check: |a| {
        arity(a, 1, "__udp_recv_from", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__udp_recv_from expects an int (the handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // close: ad-hoc polimórfico. close(h: int) -> int (M11.8 archivo / M15.2 socket, devuelve 0) o
    // close(ch: Channel<T>) -> unit (M12.1, cierra un canal). El opcode Close ramifica en runtime.
    Builtin { name: "close", opcode: OpCode::Close, check: |a| {
        arity(a, 1, "close", "")?;
        match &a[0] {
            Type::Int => Ok(Type::Int),
            Type::Channel(_) => Ok(Type::Unit),
            other => Err((Some(0), format!("close expects a handle (int) or a Channel, not {}", other))),
        }
    } },
    // __exists(ruta) -> bool (M11.4b; M50.1 lo renombra a __x): ¿existe la ruta? Total. Envoltorio fs.exists.
    Builtin { name: "__exists", opcode: OpCode::Exists, check: |a| {
        arity(a, 1, "__exists", "")?;
        if a[0] != Type::String { return Err((Some(0), format!("exists expects a string (the path), not {}", a[0]))); }
        Ok(Type::Bool)
    } },
    // __append_file(path, contenido) -> [string] (M11.4b): ["ok"] o ["err", msg]. Prelude → Result.
    Builtin { name: "__append_file", opcode: OpCode::AppendFile, check: |a| {
        arity(a, 2, "__append_file", " (path, contenido)")?;
        if a[0] != Type::String { return Err((Some(0), format!("__append_file expects a string (the path), not {}", a[0]))); }
        if a[1] != Type::String { return Err((Some(1), format!("__append_file expects a string (the content), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __run(program, args, dir, env, env_clear, stdin, has_stdin, timeout_ms, max_output,
    // merge_output) -> [bytes] (M100, IDEAS §53.8): las opciones van APLANADAS (el borde de builtins
    // solo ve escalares y arreglos); el resultado es el arreglo etiquetado de `run_encoded`.
    // `std/process` (fase 1c) es quien arma el builder y decodifica a Result<Output, string>.
    Builtin { name: "__run", opcode: OpCode::Run, check: |a| {
        arity(a, 10, "__run", " (program, args, dir, env, env_clear, stdin, has_stdin, timeout_ms, max_output, merge_output)")?;
        let str_arr = Type::Array(Box::new(Type::String));
        if a[0] != Type::String { return Err((Some(0), format!("__run expects a string (the program), not {}", a[0]))); }
        if a[1] != str_arr { return Err((Some(1), format!("__run expects a [string] (the arguments), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__run expects a string (the directory, \"\" = inherited), not {}", a[2]))); }
        if a[3] != str_arr { return Err((Some(3), format!("__run expects a [string] (the flattened env pairs), not {}", a[3]))); }
        if a[4] != Type::Bool { return Err((Some(4), format!("__run expects a bool (env_clear), not {}", a[4]))); }
        if a[5] != Type::Bytes { return Err((Some(5), format!("__run expects bytes (the stdin data), not {}", a[5]))); }
        if a[6] != Type::Bool { return Err((Some(6), format!("__run expects a bool (has_stdin), not {}", a[6]))); }
        if a[7] != Type::Int { return Err((Some(7), format!("__run expects an int (the timeout in ms), not {}", a[7]))); }
        if a[8] != Type::Int { return Err((Some(8), format!("__run expects an int (max_output), not {}", a[8]))); }
        if a[9] != Type::Bool { return Err((Some(9), format!("__run expects a bool (merge_output), not {}", a[9]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __proc_write(h, datos) -> [string] (M100 v3): escribe en el stdin de un hijo VIVO. Alias con
    // opcode COMPARTIDO con `__socket_write_bytes` (como `__proc_read` con SocketReadBytes): el
    // camino de escritura ya despacha por tipo de handle, y así el pipe lleno APARCA la fibra por
    // interés de escritura sin un opcode ni un aparcado propios. ["ok", ""] o ["err", msg].
    Builtin { name: "__proc_write", opcode: OpCode::SocketWriteBytes, check: |a| {
        arity(a, 2, "__proc_write", " (handle, data)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__proc_write expects an int (the stdin handle), not {}", a[0]))); }
        if a[1] != Type::Bytes { return Err((Some(1), format!("__proc_write expects bytes (the data), not {}", a[1]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __proc_spawn(program, args, dir, env, env_clear, stdin, has_stdin, stdin_open, merge_output) -> [bytes]
    // (M100 v2/v3): lanza en modo STREAMING → [b"ok", h_child, h_in, h_out, h_err] o
    // [b"err", msg]. Sin timeout_ms/max_output: el streaming no los tiene (canal acotado = tope).
    Builtin { name: "__proc_spawn", opcode: OpCode::ProcSpawn, check: |a| {
        arity(a, 9, "__proc_spawn", " (program, args, dir, env, env_clear, stdin, has_stdin, stdin_open, merge_output)")?;
        let str_arr = Type::Array(Box::new(Type::String));
        if a[0] != Type::String { return Err((Some(0), format!("__proc_spawn expects a string (the program), not {}", a[0]))); }
        if a[1] != str_arr { return Err((Some(1), format!("__proc_spawn expects a [string] (the arguments), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__proc_spawn expects a string (the directory, \"\" = inherited), not {}", a[2]))); }
        if a[3] != str_arr { return Err((Some(3), format!("__proc_spawn expects a [string] (the flattened env pairs), not {}", a[3]))); }
        if a[4] != Type::Bool { return Err((Some(4), format!("__proc_spawn expects a bool (env_clear), not {}", a[4]))); }
        if a[5] != Type::Bytes { return Err((Some(5), format!("__proc_spawn expects bytes (the stdin data), not {}", a[5]))); }
        if a[6] != Type::Bool { return Err((Some(6), format!("__proc_spawn expects a bool (has_stdin), not {}", a[6]))); }
        if a[7] != Type::Bool { return Err((Some(7), format!("__proc_spawn expects a bool (stdin_open), not {}", a[7]))); }
        if a[8] != Type::Bool { return Err((Some(8), format!("__proc_spawn expects a bool (merge_output), not {}", a[8]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __proc_spawn_pty(program, args, dir, env, env_clear, cols, rows) -> [bytes] (M237): como
    // __proc_spawn bajo un pseudo-terminal: [b"ok", h_child, h_in, h_out, h_pty] o [b"err", msg].
    Builtin { name: "__proc_spawn_pty", opcode: OpCode::ProcSpawnPty, check: |a| {
        arity(a, 7, "__proc_spawn_pty", " (program, args, dir, env, env_clear, cols, rows)")?;
        let str_arr = Type::Array(Box::new(Type::String));
        if a[0] != Type::String { return Err((Some(0), format!("__proc_spawn_pty expects a string (the program), not {}", a[0]))); }
        if a[1] != str_arr { return Err((Some(1), format!("__proc_spawn_pty expects a [string] (the arguments), not {}", a[1]))); }
        if a[2] != Type::String { return Err((Some(2), format!("__proc_spawn_pty expects a string (the directory), not {}", a[2]))); }
        if a[3] != str_arr { return Err((Some(3), format!("__proc_spawn_pty expects a [string] (the env pairs), not {}", a[3]))); }
        if a[4] != Type::Bool { return Err((Some(4), format!("__proc_spawn_pty expects a bool (env_clear), not {}", a[4]))); }
        if a[5] != Type::Int { return Err((Some(5), format!("__proc_spawn_pty expects an int (cols), not {}", a[5]))); }
        if a[6] != Type::Int { return Err((Some(6), format!("__proc_spawn_pty expects an int (rows), not {}", a[6]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __proc_resize(h_pty, cols, rows) -> [string] (M237): ["ok"] / ["err", msg].
    Builtin { name: "__proc_resize", opcode: OpCode::ProcResize, check: |a| {
        arity(a, 3, "__proc_resize", " (handle, cols, rows)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__proc_resize expects an int (the pty handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__proc_resize expects an int (cols), not {}", a[1]))); }
        if a[2] != Type::Int { return Err((Some(2), format!("__proc_resize expects an int (rows), not {}", a[2]))); }
        Ok(Type::Array(Box::new(Type::String)))
    } },
    // __proc_read(h) -> [bytes] (M100 v2): una lectura del pipe del hijo — [b"ok", datos] (vacío =
    // EOF) o [b"err", msg]. REUSA el opcode SocketReadBytes (la VM ya sabe leer un handle Pipe y
    // aparcar la fibra); el nombre propio existe para que el NATIVO emita su lector de pipes
    // (__ray_proc_read) sin pasar por la ruta de sockets.
    Builtin { name: "__proc_read", opcode: OpCode::SocketReadBytes, check: |a| {
        arity(a, 1, "__proc_read", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__proc_read expects an int (the pipe handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __proc_try_wait(h) -> [bytes] (M100 v2): ["running"] | ["code"|"signal", n] | ["err", msg].
    // __audio_read(h) -> [bytes] (M463): una lectura de una ENTRADA de audio — [b"ok", frames]
    // (vacío = la entrada se cerró) o [b"err", msg]. Mismo opcode que `__proc_read` (la VM ya lee
    // un handle Pipe aparcando la fibra); nombre propio para que el nativo emita su lector sin
    // depender del runtime de procesos, que iOS excluye.
    Builtin { name: "__audio_read", opcode: OpCode::SocketReadBytes, check: |a| {
        arity(a, 1, "__audio_read", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__audio_read expects an int (the input handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    Builtin { name: "__proc_try_wait", opcode: OpCode::ProcTryWait, check: |a| {
        arity(a, 1, "__proc_try_wait", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__proc_try_wait expects an int (the child handle), not {}", a[0]))); }
        Ok(Type::Array(Box::new(Type::Bytes)))
    } },
    // __proc_kill(h, force) -> unit (M100 v2): SIGTERM/SIGKILL al GRUPO; no-op si ya cosechado.
    Builtin { name: "__proc_kill", opcode: OpCode::ProcKill, check: |a| {
        arity(a, 2, "__proc_kill", " (handle, force)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__proc_kill expects an int (the child handle), not {}", a[0]))); }
        if a[1] != Type::Bool { return Err((Some(1), format!("__proc_kill expects a bool (force = SIGKILL), not {}", a[1]))); }
        Ok(Type::Unit)
    } },
    // __proc_pid(h) -> int (M264): el pid del SO del hijo; -1 si el handle no es un hijo vivo.
    Builtin { name: "__proc_pid", opcode: OpCode::ProcPid, check: |a| {
        arity(a, 1, "__proc_pid", "")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__proc_pid expects an int (the child handle), not {}", a[0]))); }
        Ok(Type::Int)
    } },
    // __proc_hangup(h_child, h_pty) -> unit (M264): SIGHUP al GRUPO (Windows: cierra la
    // pseudoconsola; sin pty, CTRL_BREAK). No-op si ya cosechado.
    Builtin { name: "__proc_hangup", opcode: OpCode::ProcHangup, check: |a| {
        arity(a, 2, "__proc_hangup", " (child handle, pty handle)")?;
        if a[0] != Type::Int { return Err((Some(0), format!("__proc_hangup expects an int (the child handle), not {}", a[0]))); }
        if a[1] != Type::Int { return Err((Some(1), format!("__proc_hangup expects an int (the pty handle, -1 without pty), not {}", a[1]))); }
        Ok(Type::Unit)
    } },
];


// ---------------------------------------------------------------------------
// M107.2 — lectura de stdin POR BYTES (std/io.read), sin tocar los flags del fd.
//
// Dos piezas, ambas `extern "C"` a mano (precedente de src/poll.rs, cero crates):
// - `poll(2)` con timeout 0 responde "¿hay algo que leer YA?" sin voltear stdin a O_NONBLOCK
//   (el fd 0 comparte la open file description con el shell padre: cambiarle los flags sería
//   grosero y se filtraría al terminal). Con eso la VM decide aparcar la fibra o leer.
// - `read(2)` CRUDO sobre el fd 0, sin pasar por el BufReader de `std::io::stdin()`: si se
//   leyera bufferizado, el poll del fd mentiría (los datos estarían en el buffer de Rust, no
//   en el fd). Consecuencia documentada: mezclar `input()`/`__read_line` (bufferizados) con
//   `io.read` (crudo) en el mismo programa no está soportado.
//
// El PSEUDO-HANDLE 0 identifica a stdin en la maquinaria de timeouts del scheduler
// (`mark_read_timeout`/`take_read_expired`): el registro de handles reparte desde 1, así que
// 0 nunca colisiona. Un solo lector a la vez (documentado): el opcode re-consulta `poll` al
// despertar y se re-aparca si otro consumió los datos, así que en M:1 nunca bloquea.
// ---------------------------------------------------------------------------

/// El pseudo-handle de stdin para `mark_read_timeout`/`take_read_expired` (los handles reales
/// del registro empiezan en 1).
pub const STDIN_PSEUDO_HANDLE: i64 = 0;

/// El "fd" con el que las lecturas de stdin se aparcan en el poller (`IoParked.fd`): el 0 real en
/// unix; en Windows (M174) un pseudo-fd que `poll::wait` reconoce y atiende aparte (no es un SOCKET).
pub const STDIN_PSEUDO_HANDLE_FD: i32 = 0;

/// M146: el pseudo-handle de la cola global de eventos de UI (mismo mecanismo de timeout que
/// stdin; el barrido de deadlines solo marca handles >= 0 y el registro jamás llega a MAX).
pub const UI_EVENTS_PSEUDO_HANDLE: i64 = i64::MAX;

#[cfg(all(unix, not(target_arch = "wasm32")))]
mod stdin_host {
    unsafe extern "C" {
        fn poll(fds: *mut PollFd, nfds: u64, timeout_ms: i32) -> i32;
        fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
    }
    // (nfds_t es u32 en macOS y u64 en Linux; con nfds=1 el registro coincide en ambos.)

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    const POLLIN: i16 = 0x1;

    /// ¿Se puede leer de stdin sin bloquear (datos o EOF)? Espera hasta `timeout_ms` (0 = sondeo).
    pub fn ready(timeout_ms: i32) -> bool {
        let mut pfd = PollFd { fd: 0, events: POLLIN, revents: 0 };
        // SAFETY: un solo PollFd bien formado; poll no retiene el puntero tras volver.
        let r = unsafe { poll(&mut pfd, 1, timeout_ms) };
        r > 0 // >0 = el fd tiene evento (POLLIN o POLLHUP: ambos significan "read no bloquea")
    }

    /// `read(2)` crudo del fd 0: `Ok(octetos)` (vacío = EOF) o `Err(mensaje)`. Bloquea si no hay
    /// datos — el llamador consulta `ready` primero (la VM aparca la fibra en el poller).
    pub fn read_bytes(max: usize) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; max];
        loop {
            // SAFETY: buf vive durante la llamada y n == buf.len().
            let n = unsafe { read(0, buf.as_mut_ptr(), buf.len()) };
            if n >= 0 {
                buf.truncate(n as usize);
                return Ok(buf);
            }
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue; // EINTR: reintenta (una señal atendida no es un error de lectura)
            }
            return Err(e.to_string());
        }
    }
}

// M173 (Windows, docs/windows.md W4 §3.4): la lectura de stdin sin mentir. Antes `stdin_ready`
// respondía `true` siempre y la lectura iba por el `BufReader` de `std::io::stdin()`, así que
// `io.read` bloqueaba el hilo entero de la VM y `read_timeout` ignoraba el plazo. Ahora la
// disponibilidad se consulta de verdad según lo que sea stdin: una CONSOLA (`PeekConsoleInputW`:
// hay una tecla con carácter pendiente — y, en modo línea, un Enter — o un resto sin entregar), un
// PIPE (`PeekNamedPipe`: octetos disponibles o el extremo cerrado) o un archivo/NUL (siempre
// listo: la lectura no bloquea). La lectura es CRUDA como en unix: `ReadConsoleW` (UTF-16 →
// UTF-8, con resto para no partir un carácter) para la consola, `ReadFile` para lo demás; nada
// pasa por el buffer de std, que dejaría datos invisibles a la consulta. Sin `WaitForSingleObject`:
// el handle de consola se señala también por teclas sueltas, ratón y foco que `ReadConsole` no
// entrega, así que la espera con plazo es un sondeo a cuantos de 5 ms.
#[cfg(all(windows, not(target_arch = "wasm32")))]
mod stdin_host {
    use std::sync::Mutex;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(id: u32) -> usize;
        fn GetFileType(handle: usize) -> u32;
        fn GetConsoleMode(handle: usize, mode: *mut u32) -> i32;
        fn PeekConsoleInputW(handle: usize, buf: *mut InputRecord, len: u32, read: *mut u32) -> i32;
        fn ReadConsoleW(handle: usize, buf: *mut u16, len: u32, read: *mut u32, control: *const core::ffi::c_void) -> i32;
        fn PeekNamedPipe(handle: usize, buf: *mut core::ffi::c_void, len: u32, read: *mut u32, avail: *mut u32, left: *mut u32) -> i32;
        fn ReadFile(handle: usize, buf: *mut u8, len: u32, read: *mut u32, overlapped: *mut core::ffi::c_void) -> i32;
    }

    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6; // (DWORD)-10
    const FILE_TYPE_PIPE: u32 = 3;
    const KEY_EVENT: u16 = 1;
    const ENABLE_LINE_INPUT: u32 = 0x2;

    /// `INPUT_RECORD` leído como evento de tecla (la unión tiene 16 bytes; solo se mira si
    /// `event_type == KEY_EVENT`). 20 bytes, alineación 4: el layout de wincon.h.
    #[repr(C)]
    pub struct InputRecord {
        event_type: u16,
        _pad: u16,
        key_down: i32,
        repeat: u16,
        vk: u16,
        scan: u16,
        uchar: u16,
        ctrl: u32,
    }

    /// Octetos UTF-8 ya convertidos que no cupieron en la lectura anterior (un carácter de 2–4
    /// octetos ante un `max` menor) y, si lo hay, un surrogate alto a la espera de su pareja.
    struct Pending {
        bytes: Vec<u8>,
        high_surrogate: Option<u16>,
    }
    static PENDING: Mutex<Pending> = Mutex::new(Pending { bytes: Vec::new(), high_surrogate: None });

    fn stdin_handle() -> usize {
        // SAFETY: llamada sin punteros.
        unsafe { GetStdHandle(STD_INPUT_HANDLE) }
    }

    /// El modo de consola de stdin, o None si stdin no es una consola.
    fn console_mode(h: usize) -> Option<u32> {
        let mut mode = 0u32;
        // SAFETY: puntero a un u32 propio.
        if unsafe { GetConsoleMode(h, &mut mode) } != 0 { Some(mode) } else { None }
    }

    /// ¿Hay algo que `read_bytes` pueda devolver YA sin bloquear? (datos, resto o EOF).
    fn ready_now() -> bool {
        if !PENDING.lock().map(|p| p.bytes.is_empty()).unwrap_or(true) {
            return true;
        }
        let h = stdin_handle();
        if h == 0 || h == usize::MAX {
            return true; // sin stdin: la lectura devuelve EOF/error al instante
        }
        if let Some(mode) = console_mode(h) {
            // Consola: una tecla PULSADA con carácter (en modo línea, además un Enter: hasta
            // entonces `ReadConsole` no devuelve nada). Las teclas sin carácter, los key-up, el
            // ratón y el foco no cuentan: `ReadConsole` los descarta sin entregar octetos.
            let line_mode = mode & ENABLE_LINE_INPUT != 0;
            let mut recs: [InputRecord; 64] = std::array::from_fn(|_| InputRecord {
                event_type: 0, _pad: 0, key_down: 0, repeat: 0, vk: 0, scan: 0, uchar: 0, ctrl: 0,
            });
            let mut n = 0u32;
            // SAFETY: buffer de 64 registros bien formados; Peek escribe a lo sumo `len`.
            if unsafe { PeekConsoleInputW(h, recs.as_mut_ptr(), 64, &mut n) } == 0 {
                return true; // el handle ya no sirve: que la lectura reporte el error/EOF
            }
            let mut has_char = false;
            let mut has_enter = false;
            for r in recs.iter().take(n as usize) {
                if r.event_type == KEY_EVENT && r.key_down != 0 && r.uchar != 0 {
                    has_char = true;
                    if r.uchar == b'\r' as u16 {
                        has_enter = true;
                    }
                }
            }
            return if line_mode { has_enter } else { has_char };
        }
        // SAFETY: llamada sin punteros.
        if unsafe { GetFileType(h) } == FILE_TYPE_PIPE {
            let mut avail = 0u32;
            // SAFETY: sin buffer (len 0); solo se pide `avail`.
            let ok = unsafe { PeekNamedPipe(h, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut()) };
            // Fallo (extremo cerrado → ERROR_BROKEN_PIPE): la lectura devuelve EOF al instante.
            return ok == 0 || avail > 0;
        }
        true // archivo, NUL u otro dispositivo: la lectura no bloquea de forma apreciable
    }

    /// ¿Se puede leer de stdin sin bloquear (datos o EOF)? Espera hasta `timeout_ms` (0 = sondeo,
    /// < 0 = sin plazo) a cuantos de 5 ms.
    pub fn ready(timeout_ms: i32) -> bool {
        if ready_now() {
            return true;
        }
        if timeout_ms == 0 {
            return false;
        }
        let deadline = (timeout_ms > 0).then(|| std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64));
        loop {
            let quantum = match deadline {
                Some(d) => {
                    let left = d.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        return false;
                    }
                    left.min(std::time::Duration::from_millis(5))
                }
                None => std::time::Duration::from_millis(5),
            };
            std::thread::sleep(quantum);
            if ready_now() {
                return true;
            }
        }
    }

    /// Lectura cruda: `Ok(octetos)` (vacío = EOF) o `Err(mensaje)`. Bloquea si no hay datos — el
    /// llamador consulta `ready` primero (la VM aparca la fibra).
    pub fn read_bytes(max: usize) -> Result<Vec<u8>, String> {
        // Primero el resto de una conversión anterior.
        {
            let mut p = PENDING.lock().map_err(|_| "stdin state poisoned".to_string())?;
            if !p.bytes.is_empty() {
                let n = p.bytes.len().min(max);
                return Ok(p.bytes.drain(..n).collect());
            }
        }
        let h = stdin_handle();
        if h == 0 || h == usize::MAX {
            return Ok(Vec::new());
        }
        if console_mode(h).is_some() {
            return read_console(h, max);
        }
        let mut buf = vec![0u8; max];
        let mut n = 0u32;
        // SAFETY: buf vive durante la llamada y len == buf.len() (acotado a 1 MiB, cabe en u32).
        let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            // Un pipe cerrado por el otro extremo es fin de la entrada, no un error.
            return if e.raw_os_error() == Some(109) { Ok(Vec::new()) } else { Err(e.to_string()) };
        }
        buf.truncate(n as usize);
        Ok(buf)
    }

    /// `ReadConsoleW` (UTF-16) → UTF-8. Devuelve hasta `max` octetos y guarda el resto en
    /// `PENDING` (jamás parte un carácter). Cero caracteres = EOF (Ctrl-Z + Enter en modo línea).
    fn read_console(h: usize, max: usize) -> Result<Vec<u8>, String> {
        let mut wide = [0u16; 256];
        let mut n = 0u32;
        // SAFETY: buffer de 256 u16; ReadConsoleW escribe a lo sumo `len` unidades.
        if unsafe { ReadConsoleW(h, wide.as_mut_ptr(), 256, &mut n, std::ptr::null()) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut p = PENDING.lock().map_err(|_| "stdin state poisoned".to_string())?;
        let mut units: Vec<u16> = Vec::with_capacity(n as usize + 1);
        if let Some(hs) = p.high_surrogate.take() {
            units.push(hs);
        }
        units.extend_from_slice(&wide[..n as usize]);
        // Un surrogate alto al final espera a su pareja en la próxima lectura.
        if let Some(&last) = units.last()
            && (0xD800..0xDC00).contains(&last)
        {
            p.high_surrogate = units.pop();
        }
        let mut out: Vec<u8> = Vec::with_capacity(units.len() * 3);
        for c in char::decode_utf16(units.iter().copied()) {
            let mut b = [0u8; 4];
            out.extend_from_slice(c.unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut b).as_bytes());
        }
        if out.len() > max {
            p.bytes = out.split_off(max);
        }
        Ok(out)
    }
}

/// ¿Hay algo que leer YA en stdin (datos o EOF)? En unix (`poll(2)`) y Windows (M173: Console API / `PeekNamedPipe`) es real;
/// en otras plataformas responde `true` (la lectura bloquea; en wasm no hay stdin → "EOF listo").
pub fn stdin_ready(timeout_ms: i32) -> bool {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        stdin_host::ready(timeout_ms)
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        let _ = timeout_ms;
        true
    }
}

/// Lee hasta `max` octetos de stdin (crudo, sin buffer): `Ok(vec)` — vacío = EOF — o `Err(msg)`.
/// `max` se acota a 1..=1 MiB.
pub fn stdin_read(max: i64) -> Result<Vec<u8>, String> {
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] // wasm: sin stdin, max no aplica
    let max = (max.max(1) as usize).min(1 << 20);
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        stdin_host::read_bytes(max)
    }
    #[cfg(all(not(any(unix, windows)), not(target_arch = "wasm32")))]
    {
        // Sin poller ni Console API: lectura bloqueante por std (el fallback honesto).
        use std::io::Read;
        let mut buf = vec![0u8; max];
        let n = std::io::stdin().lock().read(&mut buf).map_err(|e| e.to_string())?;
        buf.truncate(n);
        Ok(buf)
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(Vec::new()) // el playground no tiene stdin → EOF
    }
}

// ---------------------------------------------------------------------------
// M107.3 — terminal (std/term): isatty, tamaño y modo crudo. `extern "C"` a mano
// (precedente de src/poll.rs, cero crates), con dos trucos que evitan el detalle por SO:
//
// - El `termios` se maneja como BUFFER OPACO de 128 bytes alineados: nunca tocamos sus campos
//   (macOS 72 bytes, glibc ~60 — 128 cubre a ambos con margen), así que el layout da igual;
//   `cfmakeraw(3)` (libc en macOS y glibc) rellena los flags del modo crudo por nosotros —
//   sin reproducir la tabla de constantes ICANON/ECHO/… que difiere por plataforma.
// - `atexit(3)` registra la restauración: cubre la salida normal Y `std::process::exit` (los
//   tres caminos del CLI). HUP/INT/TERM con disposición default los cubre `restore_and_die`
//   (raydesk, 31 ago 2026: `ray dev` relanza con SIGTERM y el terminal quedaba envenenado).
//   Lo que NO cubre: kill -9 — como cualquier programa de terminal; `reset` lo arregla.
//
// `ioctl` es VARIÁDICA (el mismo gotcha de `fcntl` en arm64): se declara `...`.
// ---------------------------------------------------------------------------

#[cfg(all(unix, not(target_arch = "wasm32")))]
mod term_host {
    use std::sync::atomic::{AtomicBool, Ordering};

    unsafe extern "C" {
        fn isatty(fd: i32) -> i32;
        fn tcgetattr(fd: i32, t: *mut u8) -> i32;
        fn tcsetattr(fd: i32, act: i32, t: *const u8) -> i32;
        fn cfmakeraw(t: *mut u8);
        fn ioctl(fd: i32, req: u64, ...) -> i32;
        fn atexit(f: extern "C" fn()) -> i32;
        fn signal(sig: i32, handler: usize) -> usize;
        fn raise(sig: i32) -> i32;
    }

    /// TCSAFLUSH: aplica tras drenar la salida y descarta la entrada pendiente (2 en macOS y Linux).
    const TCSAFLUSH: i32 = 2;
    const SIG_DFL: usize = 0;
    const SIG_ERR: usize = usize::MAX;
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    const TIOCGWINSZ: u64 = 0x4008_7468;
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd")))]
    const TIOCGWINSZ: u64 = 0x5413;

    #[repr(C)]
    struct WinSize {
        rows: u16,
        cols: u16,
        xpixel: u16,
        ypixel: u16,
    }

    /// El termios ORIGINAL de stdin, guardado al entrar al modo crudo (buffer opaco, ver arriba).
    /// Protegido por `SAVED`: solo se lee para restaurar si el raw_on lo rellenó.
    static mut ORIGINAL: [u8; 128] = [0; 128];
    static SAVED: AtomicBool = AtomicBool::new(false);
    static ATEXIT_ARMED: AtomicBool = AtomicBool::new(false);
    /// Profundidad de anidamiento de `raw_on` (hallazgo de rallyx): `capabilities()` llama a
    /// `raw()` por dentro y un `raw_off` interno restauraba el terminal a cooked DENTRO de la
    /// sesión raw exterior (teclas muertas). Solo el `raw_off` que vuelve a 0 restaura.
    static RAW_DEPTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    pub fn is_tty(fd: i32) -> bool {
        // SAFETY: isatty solo consulta el fd.
        unsafe { isatty(fd) == 1 }
    }

    /// (cols, rows) del terminal, probando stdout → stdin → stderr; `None` si ninguno es tty.
    pub fn size() -> Option<(i64, i64)> {
        for fd in [1, 0, 2] {
            let mut ws = WinSize { rows: 0, cols: 0, xpixel: 0, ypixel: 0 };
            // SAFETY: TIOCGWINSZ escribe un WinSize bien formado; no retiene el puntero.
            if unsafe { ioctl(fd, TIOCGWINSZ, &mut ws as *mut WinSize) } == 0 && ws.cols > 0 {
                return Some((ws.cols as i64, ws.rows as i64));
            }
        }
        None
    }

    /// El área del terminal en PÍXELES (`ws_xpixel`/`ws_ypixel` del mismo `TIOCGWINSZ`), o
    /// `None` si no hay tty o el terminal no los reporta (muchos dejan 0 — IDEAS §78: para
    /// escalar gráficos sixel/kitty al layout; jamás devolver un 0 que divida).
    pub fn size_pixels() -> Option<(i64, i64)> {
        for fd in [1, 0, 2] {
            let mut ws = WinSize { rows: 0, cols: 0, xpixel: 0, ypixel: 0 };
            // SAFETY: como en `size`.
            if unsafe { ioctl(fd, TIOCGWINSZ, &mut ws as *mut WinSize) } == 0
                && ws.xpixel > 0
                && ws.ypixel > 0
            {
                return Some((ws.xpixel as i64, ws.ypixel as i64));
            }
        }
        None
    }

    /// Restaura el termios guardado (la registra `atexit`; también la llama `raw_off`).
    extern "C" fn restore() {
        if SAVED.load(Ordering::Acquire) {
            // SAFETY: ORIGINAL se escribió completo antes de publicar SAVED (Release).
            unsafe { tcsetattr(0, TCSAFLUSH, std::ptr::addr_of!(ORIGINAL) as *const u8) };
        }
    }

    /// `atexit` NO corre ante una señal fatal: un `SIGTERM` (p. ej. `ray dev` relanzando la
    /// app al guardar) mataba la TUI en crudo y el terminal quedaba envenenado — y el hijo
    /// siguiente guardaba ese termios crudo como "original", perpetuándolo. Este handler
    /// (async-signal-safe: tcsetattr + signal + raise) restaura y re-lanza la señal con la
    /// disposición por defecto. Solo se arma sobre disposiciones DEFAULT: si el programa
    /// maneja la señal (signals() de M88.1, SIG_IGN), no se interfiere.
    extern "C" fn restore_and_die(sig: i32) {
        if SAVED.load(Ordering::Acquire) {
            // SAFETY: como en `restore`.
            unsafe { tcsetattr(0, TCSAFLUSH, std::ptr::addr_of!(ORIGINAL) as *const u8) };
        }
        // SAFETY: signal/raise son async-signal-safe; re-lanza para conservar el exit status.
        unsafe {
            signal(sig, SIG_DFL);
            raise(sig);
        }
    }

    /// Arma `restore_and_die` en HUP/INT/TERM, respetando cualquier disposición no-default.
    fn arm_signal_restore() {
        for sig in [SIGHUP, SIGINT, SIGTERM] {
            // SAFETY: signal instala y devuelve la disposición previa.
            let old = unsafe { signal(sig, restore_and_die as *const () as usize) };
            if old != SIG_DFL && old != SIG_ERR {
                unsafe { signal(sig, old) };
            }
        }
    }

    /// Desarma el handler al salir del modo crudo (solo si sigue siendo el nuestro).
    fn disarm_signal_restore() {
        let ours = restore_and_die as *const () as usize;
        for sig in [SIGHUP, SIGINT, SIGTERM] {
            // SAFETY: como en `arm_signal_restore`.
            let old = unsafe { signal(sig, SIG_DFL) };
            if old != ours && old != SIG_ERR {
                unsafe { signal(sig, old) };
            }
        }
    }

    pub fn raw_on() -> Result<(), String> {
        // Reentrante: dentro de una sesión raw, solo sube la profundidad (el termios ya es crudo).
        if RAW_DEPTH.load(Ordering::Acquire) > 0 {
            RAW_DEPTH.fetch_add(1, Ordering::AcqRel);
            return Ok(());
        }
        let mut cur = [0u8; 128];
        // SAFETY: buffers de 128 bytes, mayores que cualquier termios de las plataformas soportadas.
        unsafe {
            if tcgetattr(0, cur.as_mut_ptr()) != 0 {
                return Err(format!("stdin is not a terminal: {}", std::io::Error::last_os_error()));
            }
            // Guarda el original UNA vez (si raw_on se llama dos veces, el original no se pisa
            // con un termios ya crudo).
            if !SAVED.load(Ordering::Acquire) {
                std::ptr::copy_nonoverlapping(cur.as_ptr(), std::ptr::addr_of_mut!(ORIGINAL) as *mut u8, 128);
                SAVED.store(true, Ordering::Release);
            }
            if !ATEXIT_ARMED.swap(true, Ordering::AcqRel) {
                atexit(restore);
                // ray-sublime #512: en Linux una app con ventanas sale sin correr los `atexit`
                // registrados antes de su último evento de ventana; el terminal se restaura igual.
                #[cfg(all(feature = "ui", target_os = "linux"))]
                ray_runtime::ui::before_exit(restore);
            }
            cfmakeraw(cur.as_mut_ptr());
            if tcsetattr(0, TCSAFLUSH, cur.as_ptr()) != 0 {
                return Err(format!("could not enter raw mode: {}", std::io::Error::last_os_error()));
            }
        }
        arm_signal_restore();
        RAW_DEPTH.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    /// La huella del termios ACTUAL de stdin (los 128 bytes opacos), o None si no es tty. Sirve
    /// para detectar que OTRO proceso cambió el terminal (`ray dev` la usa para reconocer una
    /// app interactiva): se compara por bytes contra una huella previa, sin mirar campos.
    pub fn attrs_fingerprint() -> Option<[u8; 128]> {
        let mut cur = [0u8; 128];
        // SAFETY: buffer de 128 bytes, mayor que cualquier termios de las plataformas soportadas.
        if unsafe { tcgetattr(0, cur.as_mut_ptr()) } != 0 {
            return None;
        }
        Some(cur)
    }

    pub fn raw_off() -> Result<(), String> {
        if !SAVED.load(Ordering::Acquire) {
            return Ok(()); // nunca se entró al modo crudo: no-op
        }
        // Reentrante: solo la salida de la sesión EXTERIOR restaura (rallyx: un raw_off anidado
        // dejaba cooked el resto de la sesión de fuera).
        let depth = RAW_DEPTH.load(Ordering::Acquire);
        if depth > 1 {
            RAW_DEPTH.fetch_sub(1, Ordering::AcqRel);
            return Ok(());
        }
        // SAFETY: ORIGINAL completo (ver restore).
        if unsafe { tcsetattr(0, TCSAFLUSH, std::ptr::addr_of!(ORIGINAL) as *const u8) } != 0 {
            return Err(format!("could not restore the terminal: {}", std::io::Error::last_os_error()));
        }
        disarm_signal_restore();
        RAW_DEPTH.store(0, Ordering::Release);
        Ok(())
    }

    /// Aplica una huella de termios capturada con `attrs_fingerprint` (los bytes opacos van
    /// directo a `tcsetattr`). La usa `ray dev` como cinturón: si el hijo murió dejando el
    /// terminal cambiado (SIGKILL, crash en crudo), el supervisor repone su baseline.
    pub fn attrs_restore(attrs: &[u8; 128]) -> bool {
        // SAFETY: attrs proviene de un tcgetattr previo del mismo proceso/plataforma.
        unsafe { tcsetattr(0, TCSAFLUSH, attrs.as_ptr()) == 0 }
    }
}

// M173 (Windows, docs/windows.md W4 §3.3): el terminal por la Console API. El equivalente exacto
// del `term_host` unix: `is_tty` (`IsTerminal` de std: cubre la consola y los pty de MSYS),
// `size` por `GetConsoleScreenBufferInfo` (la VENTANA, no el buffer de scroll), y el modo crudo
// por `SetConsoleMode` — quitar LINE_INPUT/ECHO_INPUT/PROCESSED_INPUT de stdin (Ctrl-C llega como
// 0x03, como en unix con ISIG apagado) y poner VIRTUAL_TERMINAL_INPUT (las flechas llegan como
// secuencias ESC, las que `term.decode` ya entiende); en stdout, VIRTUAL_TERMINAL_PROCESSING
// (las secuencias ANSI que `std/term` emite) y DISABLE_NEWLINE_AUTO_RETURN (`\n` sin retorno de
// carro, como OPOST apagado: una TUI escribe `\r\n`). Los modos originales se guardan una vez y
// se restauran en `raw_off` y por `atexit` (el CRT lo corre en la salida normal y en
// `std::process::exit`). No hay `size_px`: la Console API no expone píxeles. Sin señales
// fatales que interceptar (no hay SIGTERM); el handler de consola de M168 sigue siendo del
// programa.
#[cfg(all(windows, not(target_arch = "wasm32")))]
mod term_host {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(id: u32) -> usize;
        fn GetConsoleMode(handle: usize, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: usize, mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(handle: usize, info: *mut ScreenBufferInfo) -> i32;
    }
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }

    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6; // (DWORD)-10
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4; // (DWORD)-12
    const ENABLE_PROCESSED_INPUT: u32 = 0x1;
    const ENABLE_LINE_INPUT: u32 = 0x2;
    const ENABLE_ECHO_INPUT: u32 = 0x4;
    const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x200;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x4;
    const DISABLE_NEWLINE_AUTO_RETURN: u32 = 0x8;

    /// `CONSOLE_SCREEN_BUFFER_INFO` (wincon.h): 22 bytes de `SHORT`/`WORD`.
    #[repr(C)]
    struct ScreenBufferInfo {
        size_x: i16,
        size_y: i16,
        cursor_x: i16,
        cursor_y: i16,
        attributes: u16,
        win_left: i16,
        win_top: i16,
        win_right: i16,
        win_bottom: i16,
        max_x: i16,
        max_y: i16,
    }

    /// Los modos ORIGINALES (stdin, stdout), guardados al entrar al modo crudo por primera vez.
    static ORIGINAL_IN: AtomicU32 = AtomicU32::new(0);
    static ORIGINAL_OUT: AtomicU32 = AtomicU32::new(0);
    static SAVED: AtomicBool = AtomicBool::new(false);
    static ATEXIT_ARMED: AtomicBool = AtomicBool::new(false);
    static VT_OUTPUT_ARMED: AtomicBool = AtomicBool::new(false);
    /// Profundidad de anidamiento de `raw_on` (misma regla que unix: solo el `raw_off` exterior restaura).
    static RAW_DEPTH: AtomicUsize = AtomicUsize::new(0);

    fn handle(fd: i32) -> usize {
        let id = match fd {
            0 => STD_INPUT_HANDLE,
            1 => STD_OUTPUT_HANDLE,
            _ => STD_ERROR_HANDLE,
        };
        // SAFETY: llamada sin punteros.
        unsafe { GetStdHandle(id) }
    }

    fn mode_of(h: usize) -> Option<u32> {
        let mut m = 0u32;
        // SAFETY: puntero a un u32 propio.
        if unsafe { GetConsoleMode(h, &mut m) } != 0 { Some(m) } else { None }
    }

    /// Activa (una vez) el procesado de secuencias ANSI en stdout si es una consola: Windows
    /// Terminal ya lo trae; conhost no, y sin él los colores de `std/term` salen como texto.
    pub fn ensure_vt_output() {
        if VT_OUTPUT_ARMED.swap(true, Ordering::AcqRel) {
            return;
        }
        for fd in [1, 2] {
            let h = handle(fd);
            if let Some(m) = mode_of(h)
                && m & ENABLE_VIRTUAL_TERMINAL_PROCESSING == 0
            {
                // SAFETY: llamada sin punteros sobre un handle de consola válido.
                unsafe { SetConsoleMode(h, m | ENABLE_VIRTUAL_TERMINAL_PROCESSING) };
            }
        }
    }

    pub fn is_tty(fd: i32) -> bool {
        use std::io::IsTerminal;
        let tty = match fd {
            0 => std::io::stdin().is_terminal(),
            1 => std::io::stdout().is_terminal(),
            2 => std::io::stderr().is_terminal(),
            _ => false,
        };
        if tty {
            ensure_vt_output();
        }
        tty
    }

    /// (cols, rows) de la VENTANA de la consola, probando stdout → stdin → stderr.
    pub fn size() -> Option<(i64, i64)> {
        for fd in [1, 0, 2] {
            let mut info = ScreenBufferInfo {
                size_x: 0, size_y: 0, cursor_x: 0, cursor_y: 0, attributes: 0,
                win_left: 0, win_top: 0, win_right: 0, win_bottom: 0, max_x: 0, max_y: 0,
            };
            // SAFETY: puntero a una estructura propia del layout de wincon.h.
            if unsafe { GetConsoleScreenBufferInfo(handle(fd), &mut info) } != 0 {
                let cols = (info.win_right as i64 - info.win_left as i64) + 1;
                let rows = (info.win_bottom as i64 - info.win_top as i64) + 1;
                if cols > 0 && rows > 0 {
                    ensure_vt_output();
                    return Some((cols, rows));
                }
            }
        }
        None
    }

    /// La Console API no expone el tamaño en píxeles.
    pub fn size_pixels() -> Option<(i64, i64)> {
        None
    }

    /// Restaura los modos guardados (la registra `atexit`; también la llama `raw_off`).
    extern "C" fn restore() {
        if SAVED.load(Ordering::Acquire) {
            // SAFETY: llamadas sin punteros; los modos se guardaron completos antes de publicar SAVED.
            unsafe {
                SetConsoleMode(handle(0), ORIGINAL_IN.load(Ordering::Acquire));
                SetConsoleMode(handle(1), ORIGINAL_OUT.load(Ordering::Acquire));
            }
        }
    }

    pub fn raw_on() -> Result<(), String> {
        if RAW_DEPTH.load(Ordering::Acquire) > 0 {
            RAW_DEPTH.fetch_add(1, Ordering::AcqRel);
            return Ok(());
        }
        let hin = handle(0);
        let Some(in_mode) = mode_of(hin) else {
            return Err(format!("stdin is not a terminal: {}", std::io::Error::last_os_error()));
        };
        let hout = handle(1);
        let out_mode = mode_of(hout);
        if !SAVED.load(Ordering::Acquire) {
            ORIGINAL_IN.store(in_mode, Ordering::Release);
            ORIGINAL_OUT.store(out_mode.unwrap_or(0), Ordering::Release);
            SAVED.store(true, Ordering::Release);
        }
        if !ATEXIT_ARMED.swap(true, Ordering::AcqRel) {
            // SAFETY: registrar una función `extern "C"` válida en el CRT.
            unsafe { atexit(restore) };
        }
        let raw = (in_mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT)) | ENABLE_VIRTUAL_TERMINAL_INPUT;
        // SAFETY: llamada sin punteros sobre un handle de consola válido.
        if unsafe { SetConsoleMode(hin, raw) } == 0 {
            return Err(format!("could not enter raw mode: {}", std::io::Error::last_os_error()));
        }
        if let Some(m) = out_mode {
            // SAFETY: como arriba. stdout puede no ser consola (redirigido): entonces no se toca.
            unsafe { SetConsoleMode(hout, m | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN) };
        }
        RAW_DEPTH.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub fn raw_off() -> Result<(), String> {
        if !SAVED.load(Ordering::Acquire) {
            return Ok(());
        }
        let depth = RAW_DEPTH.load(Ordering::Acquire);
        if depth > 1 {
            RAW_DEPTH.fetch_sub(1, Ordering::AcqRel);
            return Ok(());
        }
        // SAFETY: llamadas sin punteros con los modos guardados.
        let ok = unsafe { SetConsoleMode(handle(0), ORIGINAL_IN.load(Ordering::Acquire)) };
        if ok == 0 {
            return Err(format!("could not restore the terminal: {}", std::io::Error::last_os_error()));
        }
        let out = ORIGINAL_OUT.load(Ordering::Acquire);
        if out != 0 {
            // SAFETY: como arriba.
            unsafe { SetConsoleMode(handle(1), out) };
        }
        RAW_DEPTH.store(0, Ordering::Release);
        Ok(())
    }

    /// La huella del terminal: los modos de consola de stdin y stdout en los primeros 8 bytes
    /// (el resto a cero); None si stdin no es una consola. `ray dev` la compara por bytes.
    pub fn attrs_fingerprint() -> Option<[u8; 128]> {
        let in_mode = mode_of(handle(0))?;
        let out_mode = mode_of(handle(1)).unwrap_or(0);
        let mut buf = [0u8; 128];
        buf[..4].copy_from_slice(&in_mode.to_le_bytes());
        buf[4..8].copy_from_slice(&out_mode.to_le_bytes());
        Some(buf)
    }

    /// Aplica una huella capturada con `attrs_fingerprint`.
    pub fn attrs_restore(attrs: &[u8; 128]) -> bool {
        let in_mode = u32::from_le_bytes([attrs[0], attrs[1], attrs[2], attrs[3]]);
        let out_mode = u32::from_le_bytes([attrs[4], attrs[5], attrs[6], attrs[7]]);
        // SAFETY: llamadas sin punteros.
        let ok = unsafe { SetConsoleMode(handle(0), in_mode) } != 0;
        if out_mode != 0 {
            // SAFETY: como arriba.
            unsafe { SetConsoleMode(handle(1), out_mode) };
        }
        ok
    }
}

/// ¿El fd (0/1/2) es una terminal? Fuera de unix/Windows/wasm: false.
pub fn term_is_tty(fd: i64) -> bool {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        term_host::is_tty(fd as i32)
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        let _ = fd;
        false
    }
}

/// (cols, rows) del terminal; `None` si no hay tty (o plataforma sin soporte).
pub fn term_size() -> Option<(i64, i64)> {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        term_host::size()
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        None
    }
}

/// Activa el modo crudo del terminal (stdin). La restauración queda registrada con `atexit`.
pub fn term_raw_on() -> Result<(), String> {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        term_host::raw_on()
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        Err("raw mode is not supported on this platform".to_string())
    }
}

/// El área del terminal en píxeles; `None` sin tty, sin soporte o con el terminal reportando 0.
pub fn term_size_px() -> Option<(i64, i64)> {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        term_host::size_pixels()
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        None
    }
}

/// La huella (bytes opacos del termios) del stdin actual; None si no es tty o no hay soporte.
pub fn term_attrs_fingerprint() -> Option<[u8; 128]> {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        term_host::attrs_fingerprint()
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        None
    }
}

/// Aplica una huella capturada con `term_attrs_fingerprint` (cinturón de `ray dev`: reponer
/// la baseline si un hijo murió dejando el terminal cambiado). `false` si no hay tty/soporte.
pub fn term_attrs_restore(attrs: &[u8; 128]) -> bool {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        term_host::attrs_restore(attrs)
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        let _ = attrs;
        false
    }
}

/// Restaura el terminal al estado previo al primer `term_raw_on` (no-op si nunca se entró).
pub fn term_raw_off() -> Result<(), String> {
    #[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
    {
        term_host::raw_off()
    }
    #[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
    {
        Err("raw mode is not supported on this platform".to_string())
    }
}

// ---------------------------------------------------------------------------
// M88.1 — señales del SO (SIGTERM/SIGINT) para el apagado ordenado de servicios.
//
// El truco clásico del **self-pipe**: el handler (async-signal-safe: solo un `write`)
// escribe el número de señal en un pipe; el scheduler de la VM registra el extremo de
// lectura en su poller y drena/entrega al canal `signals()`. `extern "C"` sin crates
// (el precedente de `src/poll.rs`, M17): `pipe`/`write`/`read`/`fcntl`/`signal` viven
// en libc/libSystem, siempre enlazadas.
// ---------------------------------------------------------------------------
#[cfg(all(unix, not(target_arch = "wasm32")))]
mod signals_host {
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    unsafe extern "C" {
        fn pipe(fds: *mut i32) -> i32;
        fn write(fd: i32, buf: *const u8, n: usize) -> isize;
        fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
        // OJO: fcntl es VARIÁDICA — declararla con aridad fija es UB en arm64 (los
        // varargs van por la pila en la convención de Apple). La declaración variádica
        // hace que Rust emita la llamada correcta.
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        fn signal(sig: i32, handler: usize) -> usize;
    }

    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    /// M107.4: cambio de tamaño del terminal (28 en macOS/BSD Y Linux — la rara coincidencia).
    const SIGWINCH: i32 = 28;
    const F_SETFL: i32 = 4;
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const O_NONBLOCK: i32 = 0x0004;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    const O_NONBLOCK: i32 = 0o4000;

    static PIPE_W: AtomicI32 = AtomicI32::new(-1);
    /// Bandera barata que el scheduler consulta en cada conmutación de fibra.
    pub static PENDING: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_signal(sig: i32) {
        // Async-signal-safe: solo write + stores atómicos.
        let b = sig as u8;
        let w = PIPE_W.load(Ordering::Relaxed);
        if w >= 0 {
            unsafe {
                let _ = write(w, &b, 1);
            }
        }
        PENDING.store(true, Ordering::Release);
    }

    /// Crea el pipe, instala los handlers (SIGTERM+SIGINT) y devuelve el fd de LECTURA
    /// (no bloqueante), que la VM registra en su poller.
    pub fn install() -> Result<i32, String> {
        let mut fds = [0i32; 2];
        if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
            return Err("could not create the signal pipe".into());
        }
        unsafe {
            let _ = fcntl(fds[0], F_SETFL, O_NONBLOCK);
            let _ = fcntl(fds[1], F_SETFL, O_NONBLOCK);
            // CLOEXEC (auditoría jul 2026, IDEAS §53.4): `pipe(2)` crea los fds SIN FD_CLOEXEC, y
            // `F_SETFL` toca los flags de ESTADO (O_NONBLOCK), no los del DESCRIPTOR — sin esto, el
            // par de fds del self-pipe se filtra a cualquier hijo que se lance por exec. Hoy no hay
            // vía de fuga (el `exec` del proyecto es de nivel CLI y la VM no lanza procesos), pero
            // el día que exista sería una fuga silenciosa: un hijo con el extremo de ESCRITURA
            // abierto impide para siempre el EOF del pipe. `pipe2(O_CLOEXEC)` sería atómico pero no
            // existe en macOS; el `fcntl` posterior es la vía portable (sin carrera real: `install`
            // corre una sola vez, temprano, y aquí nadie hace fork).
            let _ = fcntl(fds[0], F_SETFD, FD_CLOEXEC);
            let _ = fcntl(fds[1], F_SETFD, FD_CLOEXEC);
        }
        PIPE_W.store(fds[1], Ordering::Release);
        unsafe {
            signal(SIGTERM, on_signal as *const () as usize);
            signal(SIGINT, on_signal as *const () as usize);
            // M107.4: SIGWINCH — con `select` sobre signals() + term.size(), una TUI se
            // re-maqueta al redimensionar la ventana.
            signal(SIGWINCH, on_signal as *const () as usize);
        }
        Ok(fds[0])
    }

    /// M357 (raylb L1): instala el mismo handler para una señal EXTRA — solo las que un daemon usa
    /// para hablar con su operador: SIGHUP (1), SIGQUIT (3) y SIGUSR1/SIGUSR2 (30/31 en macOS y
    /// BSD, 10/12 en Linux). Opt-in: quien no la pide conserva la acción por defecto del SO (un
    /// programa con terminal sigue muriendo al cerrarla). `false` para cualquier otro número.
    pub fn listen(sig: i32) -> bool {
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
        const USR: [i32; 2] = [30, 31];
        #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd")))]
        const USR: [i32; 2] = [10, 12];
        if sig != 1 && sig != 3 && !USR.contains(&sig) {
            return false;
        }
        unsafe {
            signal(sig, on_signal as *const () as usize);
        }
        true
    }

    /// Drena UN octeto del pipe (el número de señal), o None si no hay más.
    pub fn read_one(fd: i32) -> Option<i32> {
        let mut b = 0u8;
        let n = unsafe { read(fd, &mut b, 1) };
        if n == 1 { Some(b as i32) } else { None }
    }
}

// M168 (Windows, docs/windows.md W1): no hay señales POSIX; el equivalente es el handler de
// control de la consola (`SetConsoleCtrlHandler`), que Windows invoca en un HILO propio ante
// Ctrl-C/Ctrl-Break (→ 2, SIGINT) y ante el cierre de la ventana, el logoff y el apagado (→ 15,
// SIGTERM). No hay fd que registrar en un poller: el handler encola el número de señal y levanta
// la misma bandera `PENDING` que consulta el scheduler; `install()` devuelve `-1` como "sin fd"
// y el scheduler duerme a cuantos cortos cuando solo espera señales (`io_wait`). SIGWINCH (28)
// no se emite todavía (sería `WINDOW_BUFFER_SIZE_EVENT` de `ReadConsoleInput`; W4).
#[cfg(all(windows, not(target_arch = "wasm32")))]
mod signals_host {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }

    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;
    const CTRL_CLOSE_EVENT: u32 = 2;
    const CTRL_LOGOFF_EVENT: u32 = 5;
    const CTRL_SHUTDOWN_EVENT: u32 = 6;

    /// Bandera barata que el scheduler consulta en cada conmutación de fibra.
    pub static PENDING: AtomicBool = AtomicBool::new(false);
    /// La cola de señales (FIFO) — el sustituto del self-pipe.
    static QUEUE: Mutex<VecDeque<i32>> = Mutex::new(VecDeque::new());

    unsafe extern "system" fn on_ctrl(event: u32) -> i32 {
        handle(event)
    }

    /// El cuerpo del handler, separado para poder probarlo sin generar un evento real. Devuelve
    /// 1 (= "manejado": Windows no ejecuta la acción por defecto) o 0 (evento ajeno).
    pub fn handle(event: u32) -> i32 {
        let sig = match event {
            CTRL_C_EVENT | CTRL_BREAK_EVENT => 2,
            CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => 15,
            _ => return 0,
        };
        if let Ok(mut q) = QUEUE.lock() {
            q.push_back(sig);
        }
        PENDING.store(true, Ordering::Release);
        // Cierre/logoff/apagado: en cuanto el handler RETORNA, Windows termina el proceso. Retener
        // este hilo (no el del programa) unos segundos deja que el programa drene — el SO concede
        // ~5 s antes de matar de todas formas. Ctrl-C no tiene ese plazo: el programa decide.
        if sig == 15 {
            std::thread::sleep(std::time::Duration::from_millis(4000));
        }
        1
    }

    /// Instala el handler de consola. Devuelve `-1`: no hay descriptor que registrar.
    pub fn install() -> Result<i32, String> {
        if unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) } == 0 {
            return Err("could not install the console control handler".into());
        }
        Ok(-1)
    }

    /// Saca la siguiente señal de la cola, o None si está vacía.
    pub fn read_one() -> Option<i32> {
        QUEUE.lock().ok()?.pop_front()
    }
}

/// M168: inyecta un evento de consola como si Windows hubiera invocado el handler (para tests:
/// no hay forma portable de generar un Ctrl-C real contra el propio proceso en CI).
#[cfg(all(windows, not(target_arch = "wasm32")))]
pub fn signals_simulate_console_event(event: u32) -> i32 {
    signals_host::handle(event)
}

/// M88.1: instala la fontanería de señales y devuelve el fd de lectura del self-pipe (unix) o
/// `-1` (Windows, M168: sin fd — el scheduler lo sabe y sondea la bandera a cuantos cortos).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn signals_install() -> Result<i32, String> {
    signals_host::install()
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn signals_install() -> Result<i32, String> {
    Err("signals() is not supported on this platform".into())
}

/// M357 (raylb L1): pide una señal extra por `signals()` (ver `signals_host::listen`). En Windows
/// no hay señales POSIX: siempre `false`.
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub fn signal_listen(sig: i64) -> bool {
    (1..=64).contains(&sig) && signals_host::listen(sig as i32)
}
#[cfg(not(all(unix, not(target_arch = "wasm32"))))]
pub fn signal_listen(_sig: i64) -> bool { false }

/// M88.1: ¿hay señales pendientes de entregar? (bandera barata para el scheduler).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn signals_pending() -> bool {
    signals_host::PENDING.swap(false, std::sync::atomic::Ordering::AcqRel)
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn signals_pending() -> bool { false }

/// M88.1: drena un número de señal del self-pipe (unix) o de la cola del handler (Windows), o
/// None si no hay más.
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub fn signals_read_one(fd: i32) -> Option<i32> {
    signals_host::read_one(fd)
}
#[cfg(all(windows, not(target_arch = "wasm32")))]
pub fn signals_read_one(_fd: i32) -> Option<i32> {
    signals_host::read_one()
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn signals_read_one(_fd: i32) -> Option<i32> { None }

// --- Ejecución de procesos del SO (M100, IDEAS §53.8) ---
//
// La implementación vive en `ray_runtime::process` (feature `process`, siempre activa para este
// binario): el MISMO código para la VM/intérprete y para el binario transpilado (`__ray_run`) =
// paridad byte-idéntica por construcción, como crypto/tls/sqlite. Aquí solo el reexport y el stub
// de wasm (el playground no trae ray-runtime; `run` responde con el Err honesto de plataforma).
#[cfg(not(target_arch = "wasm32"))]
pub use ray_runtime::process::{run, run_encoded, run_opts_from_flat, RunOpts, RunOutput};

/// Stub de wasm: la firma completa, con el `Err` honesto de plataforma en `run_encoded` (los
/// motores no distinguen — es la misma codificación etiquetada del camino real).
#[cfg(target_arch = "wasm32")]
pub struct RunOpts;
#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments)] // espejo exacto de la firma real (ver ray_runtime::process)
pub fn run_opts_from_flat(
    _dir: &str,
    _env_flat: Vec<String>,
    _env_clear: bool,
    _stdin: &[u8],
    _has_stdin: bool,
    _stdin_open: bool,
    _timeout_ms: i64,
    _max_output: i64,
    _merge_output: bool,
) -> RunOpts {
    RunOpts
}
#[cfg(target_arch = "wasm32")]
pub fn run_encoded(program: &str, _args: &[String], _opts: &RunOpts) -> Vec<Vec<u8>> {
    vec![
        b"err".to_vec(),
        format!("{program}: running OS processes is not supported on this platform").into_bytes(),
    ]
}

// --- Streaming de procesos (M100 v2, IDEAS §53.9): los primitivos de host ---
//
// El registro de handles vive AQUÍ (no en ray-runtime): estos helpers son el pegamento entre
// `ray_runtime::process::spawn_streamed/try_wait/kill_group` y los handles que ven los dos motores
// del binario `ray`. El gemelo del nativo se emite en el preámbulo (fase 2c).

/// Lanza el hijo en modo streaming y lo registra: `Ok((h_child, h_out, h_err))` (`h_err = -1` con
/// merge: todo llega por `h_out`) o `Err(msg)`. Los pipes quedan como handles `Pipe`
/// no-bloqueantes: las bombas de `std/process` los leen con `__proc_read` (aparcan la fibra) y los
/// cierran con `close(h)`. La VM usa esta variante cruda para además ATAR `h_child` al scope
/// activo (fase 2e); el intérprete usa la codificada.
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_spawn_handles(program: &str, args: &[String], opts: &RunOpts) -> Result<(i64, i64, i64, i64), String> {
    let s = ray_runtime::process::spawn_streamed(program, args, opts)?;
    let mut reg = registry().lock().unwrap();
    let put = |reg: &mut FileRegistry, h: OpenHandle| -> i64 {
        let id = reg.next;
        reg.next += 1;
        reg.open.insert(id, h);
        id
    };
    let h_child = put(&mut reg, OpenHandle::Child(s.child));
    let h_in = s.stdin.map_or(-1, |f| put(&mut reg, OpenHandle::PipeW(f)));
    let h_out = s.out.map_or(-1, |f| put(&mut reg, OpenHandle::Pipe(f)));
    let h_err = s.err.map_or(-1, |f| put(&mut reg, OpenHandle::Pipe(f)));
    Ok((h_child, h_in, h_out, h_err))
}

/// M246: `["ok", pid]` / `["err", msg]` de un lanzamiento desacoplado (mismo codificado que el
/// resto de `__proc_*`, sin handles: el hijo no es nuestro).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_spawn_detached_encoded(program: &str, args: &[String], opts: &RunOpts) -> Vec<Vec<u8>> {
    match ray_runtime::process::spawn_detached(program, args, opts) {
        Ok(pid) => vec![b"ok".to_vec(), pid.to_string().into_bytes()],
        Err(e) => vec![b"err".to_vec(), e.into_bytes()],
    }
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_spawn_detached_encoded(program: &str, _args: &[String], _opts: &RunOpts) -> Vec<Vec<u8>> {
    vec![b"err".to_vec(), format!("{program}: std/process is not available on this platform").into_bytes()]
}

#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_spawn_handles(program: &str, _args: &[String], _opts: &RunOpts) -> Result<(i64, i64, i64, i64), String> {
    Err(format!("{program}: running OS processes is not supported on this platform"))
}

/// M237: como `proc_spawn_handles` bajo un pseudo-terminal: `(h_child, h_in, h_out, h_pty)` —
/// el cuarto handle es el maestro (`__proc_resize`), no un stderr (el terminal lo fusiona).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_spawn_pty_handles(program: &str, args: &[String], opts: &RunOpts, cols: i64, rows: i64) -> Result<(i64, i64, i64, i64), String> {
    let (cols, rows) = (u16::try_from(cols).unwrap_or(0), u16::try_from(rows).unwrap_or(0));
    let (s, pty) = ray_runtime::process::spawn_pty(program, args, opts, cols, rows)?;
    let mut reg = registry().lock().unwrap();
    let put = |reg: &mut FileRegistry, h: OpenHandle| -> i64 {
        let id = reg.next;
        reg.next += 1;
        reg.open.insert(id, h);
        id
    };
    let h_child = put(&mut reg, OpenHandle::Child(s.child));
    let h_in = s.stdin.map_or(-1, |f| put(&mut reg, OpenHandle::PipeW(f)));
    let h_out = s.out.map_or(-1, |f| put(&mut reg, OpenHandle::Pipe(f)));
    let h_pty = put(&mut reg, OpenHandle::Pty(pty));
    Ok((h_child, h_in, h_out, h_pty))
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_spawn_pty_handles(program: &str, _args: &[String], _opts: &RunOpts, _cols: i64, _rows: i64) -> Result<(i64, i64, i64, i64), String> {
    Err(format!("{program}: running OS processes is not supported on this platform"))
}

/// M237: `__proc_resize(h_pty, cols, rows)`.
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_resize(h: i64, cols: i64, rows: i64) -> Result<(), String> {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Pty(p)) => p.resize(u16::try_from(cols).unwrap_or(0), u16::try_from(rows).unwrap_or(0)),
        _ => Err(format!("handle {h} is not a pty")),
    }
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_resize(_h: i64, _cols: i64, _rows: i64) -> Result<(), String> {
    Err("running OS processes is not supported on this platform".to_string())
}

/// El resultado de `proc_spawn_handles`, aplanado al arreglo etiquetado del builtin `__proc_spawn`:
/// `[b"ok", h_child, h_out, h_err]` o `[b"err", msg]`.
pub fn proc_spawn_encode(r: Result<(i64, i64, i64, i64), String>) -> Vec<Vec<u8>> {
    match r {
        Ok((h_child, h_in, h_out, h_err)) => vec![
            b"ok".to_vec(),
            h_child.to_string().into_bytes(),
            h_in.to_string().into_bytes(),
            h_out.to_string().into_bytes(),
            h_err.to_string().into_bytes(),
        ],
        Err(e) => vec![b"err".to_vec(), e.into_bytes()],
    }
}

/// Spawn + codificación en un paso (el camino del intérprete, que no tiene scopes que atar).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_spawn_encoded(program: &str, args: &[String], opts: &RunOpts) -> Vec<Vec<u8>> {
    proc_spawn_encode(proc_spawn_handles(program, args, opts))
}

/// Cosecha ESTRUCTURAL (fase 2e): `SIGKILL` al GRUPO del hijo del handle + `wait` (tras el KILL
/// retorna enseguida) + eliminación del registro. Total e idempotente: un handle ya cosechado por
/// `__proc_try_wait` es un no-op — el registro ES el desatado. La llaman los ganchos de
/// cancelación/cierre de scope de la VM y el `__RayScopeChild` del nativo.
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_kill_and_reap(h: i64) {
    let mut reg = registry().lock().unwrap();
    let Some(OpenHandle::Child(child)) = reg.open.get_mut(&h) else { return };
    ray_runtime::process::kill_group(child.id() as i32, true);
    let _ = child.wait();
    reg.open.remove(&h);
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_kill_and_reap(_h: i64) {}

/// `waitpid(WNOHANG)` del hijo del handle: `[b"running"]`, `[b"code", n]` / `[b"signal", n]`
/// (cosechado — y el handle se ELIMINA bajo el mismo lock: un `__proc_kill` posterior es no-op,
/// nunca una señal a un pid REUSADO por otro proceso) o `[b"err", msg]` (handle inválido).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_try_wait_encoded(h: i64) -> Vec<Vec<u8>> {
    let mut reg = registry().lock().unwrap();
    let Some(OpenHandle::Child(child)) = reg.open.get_mut(&h) else {
        return vec![b"err".to_vec(), format!("handle {h} is not a child process").into_bytes()];
    };
    let result = match ray_runtime::process::try_wait(child) {
        Ok(None) => return vec![b"running".to_vec()],
        Ok(Some(Ok(c))) => vec![b"code".to_vec(), c.to_string().into_bytes()],
        Ok(Some(Err(s))) => vec![b"signal".to_vec(), s.to_string().into_bytes()],
        Err(e) => vec![b"err".to_vec(), e.into_bytes()],
    };
    reg.open.remove(&h); // cosechado (o irrecuperable): fuera del registro
    result
}

/// `SIGTERM` (o `SIGKILL` con `force`) al GRUPO del hijo del handle. Total e idempotente: un
/// handle ya cosechado/cerrado es un no-op (matar a un muerto no es un error).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_kill(h: i64, force: bool) {
    let reg = registry().lock().unwrap();
    if let Some(OpenHandle::Child(child)) = reg.open.get(&h) {
        ray_runtime::process::kill_group(child.id() as i32, force);
    }
}

/// M264: el pid del SO del hijo del handle; `-1` si no es (o ya no es) un hijo registrado.
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_pid(h: i64) -> i64 {
    let reg = registry().lock().unwrap();
    match reg.open.get(&h) {
        Some(OpenHandle::Child(child)) => child.id() as i64,
        _ => -1,
    }
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_pid(_h: i64) -> i64 {
    -1
}

/// M264: cuelga la línea del hijo (`SIGHUP` al grupo; Windows: cierra la pseudoconsola o
/// `CTRL_BREAK`). Idempotente: handle cosechado = no-op.
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
pub fn proc_hangup(h: i64, h_pty: i64) {
    let reg = registry().lock().unwrap();
    let pid = match reg.open.get(&h) {
        Some(OpenHandle::Child(child)) => Some(child.id()),
        _ => None,
    };
    let pty = match reg.open.get(&h_pty) {
        Some(OpenHandle::Pty(p)) => Some(p),
        _ => None,
    };
    ray_runtime::process::hangup(pid, pty);
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_hangup(_h: i64, _h_pty: i64) {}

/// Stubs de plataforma (Windows/wasm): el mismo `Err` honesto que `run`.
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_spawn_encoded(program: &str, _args: &[String], _opts: &RunOpts) -> Vec<Vec<u8>> {
    vec![
        b"err".to_vec(),
        format!("{program}: running OS processes is not supported on this platform").into_bytes(),
    ]
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_try_wait_encoded(h: i64) -> Vec<Vec<u8>> {
    vec![b"err".to_vec(), format!("handle {h} is not a child process").into_bytes()]
}
#[cfg(not(all(any(unix, windows), not(target_arch = "wasm32"))))]
pub fn proc_kill(_h: i64, _force: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership() {
        assert!(is_builtin("print"));
        assert!(is_builtin("args"));
        assert!(!is_builtin("noexiste"));
        assert!(!is_builtin("map")); // map/filter/fold son del prelude, no builtins
    }

    #[test]
    fn every_user_builtin_has_doc() {
        // La documentación (en inglés) es parte del contrato de la tabla: cada builtin de cara
        // al usuario (sin prefijo `__`) debe tener su entrada en `doc()`; añadir un builtin sin
        // documentarlo rompe este test. Los internos `__*` no la necesitan.
        let without_doc: Vec<&str> = names()
            .filter(|n| !n.starts_with("__") && doc(n).is_none())
            .collect();
        assert!(without_doc.is_empty(), "builtins sin doc(): {without_doc:?}");
        assert!(doc("__parse_int").is_none(), "los internos no llevan doc");
        assert!(doc("noexiste").is_none());
    }

    #[test]
    fn methods_for_only_names_real_builtins() {
        // M45: cada nombre listado por categoría debe ser un builtin real (evita que un
        // rename de builtin deje `methods_for` ofreciendo un método inexistente).
        for cat in ["string", "bytes", "char", "int", "float", "bool", "array", "map"] {
            for m in methods_for(cat) {
                assert!(is_builtin(m) || signature(m).is_some(), "methods_for({cat:?}) nombra '{m}', what no es builtin ni método conocido con signature()");
            }
        }
        assert!(methods_for("noexiste").is_empty());
    }

    #[test]
    fn todo_builtin_method_has_signature() {
        // M46a: cada builtin ofrecible como método debe tener firma (para el detalle del popup).
        for cat in ["string", "bytes", "char", "int", "float", "bool", "array", "map"] {
            for m in methods_for(cat) {
                assert!(signature(m).is_some(), "methods_for({cat:?}) nombra '{m}' sin signature()");
            }
        }
    }

    #[test]
    fn rule_ok_and_errors() {
        // M48.4e-3: `split` público se retiró; su gemelo interno `__split` conserva la misma regla.
        let split = lookup("__split").unwrap();
        // Firma correcta → tipo de retorno.
        assert_eq!((split.check)(&[Type::String, Type::String]), Ok(Type::Array(Box::new(Type::String))));
        // Aridad mal → error general (índice None: lo ubica el sitio de llamada).
        assert!(matches!((split.check)(&[Type::String]), Err((None, _))));
        // Tipo de un arg mal → error con el índice del argumento culpable.
        assert!(matches!((split.check)(&[Type::Int, Type::String]), Err((Some(0), _))));
    }

    /// M53.3: los helpers de SQLite (rusqlite) — abrir en memoria, exec con parámetros, query con
    /// celdas aplanadas (NULL → ""), error SQL como valor, y close vía el registro común.
    /// M89: solo con la feature `sqlite` (el build slim compila los stubs).
    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_opens_executes_and_queries() {
        let h = sqlite_open(":memory:").unwrap();
        assert_eq!(sqlite_exec_tagged(h, "CREATE TABLE t (id INTEGER, name TEXT, nota REAL)", &[])[0], "ok");
        let n: i64 = sqlite_exec_tagged(h, "INSERT INTO t VALUES (?1, ?2, ?3)", &["1".into(), "ada".into(), "9.5".into()])[1].parse().unwrap();
        assert_eq!(n, 1);
        assert_eq!(sqlite_exec_tagged(h, "INSERT INTO t (id, name) VALUES (?1, ?2)", &["2".into(), "grace".into()]), vec!["ok", "1"]);
        // ["ok", ncols, celdas…]; NULL → "".
        assert_eq!(
            sqlite_query_tagged(h, "SELECT id, name, nota FROM t ORDER BY id", &[]),
            vec!["ok", "3", "1", "ada", "9.5", "2", "grace", ""]
        );
        assert_eq!(
            sqlite_query_nulls_tagged(h, "SELECT id, nota FROM t ORDER BY id", &[]),
            vec!["ok", "2", "vvvn", "1", "9.5", "2", ""]
        );
        // Error SQL = valor, no panic; handle cerrado = error claro.
        let missing = sqlite_query_tagged(h, "SELECT * FROM no_existe", &[]);
        assert!(missing[0] == "err" && missing[1].contains("no_existe"), "{missing:?}");
        close_handle(h);
        let closed = sqlite_exec_tagged(h, "SELECT 1", &[]);
        assert!(closed[0] == "err" && closed[1].contains("invalid or already closed"), "{closed:?}");
    }

    #[test]
    fn push_is_homogeneous() {
        // M48.4e-3: `push` público se retiró; su gemelo interno `__push` conserva la misma regla.
        let push = lookup("__push").unwrap();
        let xs_int = Type::Array(Box::new(Type::Int));
        assert_eq!((push.check)(&[xs_int.clone(), Type::Int]), Ok(Type::Unit));
        assert!(matches!((push.check)(&[xs_int, Type::String]), Err((Some(1), _))));
    }

    // D1 (jsondeserialize): el fast-path ASCII de index_of/substring debe ser INDISTINGUIBLE del
    // camino por carácter. Ambos motores comparten estos helpers → el oráculo VM↔intérprete no
    // cazaría una divergencia aquí; este test fija el contrato por-carácter directamente.
    #[test]
    fn index_of_and_substring_ascii_fast_path_matches_char_semantics() {
        // ASCII: el fast-path (bytes) da los mismos índices que la semántica por carácter.
        assert_eq!(char_index_of("{\"id\":7,\"name\":\"u\"}", ",\"name\":\""), Some(7));
        assert_eq!(char_index_of("abc", ""), Some(0));
        assert_eq!(char_index_of("abc", "zz"), None);
        assert_eq!(substring_chars("hello world", 6, 11), "world");
        assert_eq!(substring_chars("abc", -5, 99), "abc"); // clamp
        assert_eq!(substring_chars("abc", 2, 1), ""); // i > j → vacío
        // No-ASCII: sigue el camino por carácter — los índices son de CARÁCTER, no de byte.
        assert_eq!(char_index_of("añô€x", "€x"), Some(3));
        assert_eq!(substring_chars("añô€x", 1, 4), "ñô€");
        assert_eq!(char_index_of("añô", "z"), None);
        // M433: el iterador paso a paso reproduce `str::split` exactamente.
        for (t, sep) in [
            ("a,b,c", ","), ("a,b,c,", ","), (",a", ","), ("", ","), (",", ","), ("abc", ","),
            ("uno\ndos\ntres", "\n"), ("x--y--", "--"), ("ab", ""), ("", ""), ("añ€", ""), ("añ,€,ü", ","),
        ] {
            let mut got: Vec<&str> = Vec::new();
            let mut pos = 0usize;
            while let Some((a, b, next)) = split_step(t, sep, pos) {
                got.push(&t[a..b]);
                pos = next;
            }
            let want: Vec<&str> = t.split(sep).collect();
            assert_eq!(got, want, "split_step({t:?}, {sep:?})");
        }
        // M431: la última ocurrencia, mismas semánticas (carácter, vacío → len) en ASCII y no-ASCII.
        assert_eq!(char_last_index_of("{\"id\":7,\"score\":3}", ":"), Some(15));
        assert_eq!(char_last_index_of("a:b:c", ":"), Some(3));
        assert_eq!(char_last_index_of("abc", ""), Some(3));
        assert_eq!(char_last_index_of("abc", "zz"), None);
        assert_eq!(char_last_index_of("añô€x€y", "€"), Some(5));
        assert_eq!(char_last_index_of("añô", ""), Some(3));
        assert_eq!(char_last_index_of("añô", "z"), None);
    }

    // M395 (raykv #162, rayplay #161): la concatenación en una reserva y el base64 sobre un tramo con
    // el clamp de `sub_bytes`.
    #[test]
    fn bytes_concat_and_base64_range_share_the_sub_bytes_clamp() {
        let parts: Vec<&[u8]> = vec![b"ab", b"", b"cde", b"f"];
        assert_eq!(concat_bytes(parts.iter().copied()), b"abcdef");
        assert_eq!(concat_bytes(std::iter::empty::<&[u8]>()), b"");
        let data = b"add:name\nQUJD"; // "ABC" en base64 tras el salto de línea
        let cut = bytes_index_of(data, b"\n").unwrap() as i64 + 1;
        assert_eq!(base64_decode_range_tagged(data, cut, data.len() as i64, false), vec![b"ok".to_vec(), b"ABC".to_vec()]);
        assert_eq!(base64_decode_range_tagged(data, cut, 999, false), vec![b"ok".to_vec(), b"ABC".to_vec()]); // clamp
        assert_eq!(base64_decode_range_tagged(data, 5, 2, false), vec![b"ok".to_vec(), vec![]]); // i > j → vacío
        let bad = base64_decode_range_tagged(data, 0, cut, false); // "add:name\n" no es base64
        assert_eq!(bad[0], b"err".to_vec());
        assert_eq!(octet_range(data, -4, 3), b"add");
    }

    // M394 (rayplay #160): el tramo no-ASCII se presta sin materializar el string por caracteres; el
    // clamp es el de siempre (fuera de rango, `i > j`, negativos, `j` más allá del final).
    #[test]
    fn substring_slice_borrows_the_char_range_of_a_non_ascii_string() {
        let s = "añô€x";
        assert_eq!(substring_slice(s, 0, 5), s);
        assert_eq!(substring_slice(s, 0, 99), s);
        assert_eq!(substring_slice(s, -3, 2), "añ");
        assert_eq!(substring_slice(s, 3, 4), "€");
        assert_eq!(substring_slice(s, 4, 5), "x");
        assert_eq!(substring_slice(s, 5, 9), "");
        assert_eq!(substring_slice(s, 9, 12), "");
        assert_eq!(substring_slice(s, 3, 1), "");
        assert_eq!(substring_slice(s, -5, -1), "");
        assert_eq!(substring_slice("", 0, 1), "");
        // Lo que rayplay hacía: cortar tras el primer salto de línea de un texto con acento.
        let body = "ñombre\nAAAA";
        let cut = char_index_of(body, "\n").unwrap() as i64;
        assert_eq!(substring_slice(body, cut + 1, body.chars().count() as i64), "AAAA");
    }

    /// M367: la tabla une los orígenes bajo su prefijo y el directorio en vivo solo existe
    /// cuando el prefijo cae dentro de un dir embebido de UN origen.
    #[test]
    fn dependency_embed_sources_join_the_table_under_their_name() {
        let base = std::env::temp_dir().join(format!("ray_embed_sources_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("app/assets")).unwrap();
        std::fs::create_dir_all(base.join("ds/assets/core")).unwrap();
        std::fs::write(base.join("app/assets/app.css"), "a").unwrap();
        std::fs::write(base.join("ds/assets/index.js"), "b").unwrap();
        std::fs::write(base.join("ds/assets/core/base.css"), "c").unwrap();
        let app = EmbedSource { root: base.join("app"), dirs: vec!["assets".into()], prefix: String::new(), flat: false };
        let ds = EmbedSource { root: base.join("ds"), dirs: vec!["assets".into()], prefix: "ds".into(), flat: false };
        let keys: Vec<String> = embed_table(&[app.clone(), ds.clone()]).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["assets/app.css", "ds/assets/core/base.css", "ds/assets/index.js"]);
        // El directorio en vivo: el de la app, el del paquete, un subdirectorio del paquete.
        let both = [app.clone(), ds.clone()];
        assert_eq!(embed_live_dir(&both, "assets"), Some(base.join("app/assets")));
        assert_eq!(embed_live_dir(&both, "ds/assets"), Some(base.join("ds/assets")));
        assert_eq!(embed_live_dir(&both, "ds/assets/core/"), Some(base.join("ds/assets/core")));
        // Sin directorio único: prefijo vacío con dependencias, prefijo parcial, dir no embebido.
        assert_eq!(embed_live_dir(&both, ""), None);
        assert_eq!(embed_live_dir(&both, "ds"), None);
        assert_eq!(embed_live_dir(&both, "ass"), None);
        assert_eq!(embed_live_dir(&both, "ds/other"), None);
        // Solo la app: el prefijo vacío es su raíz, como siempre.
        assert_eq!(embed_live_dir(&[app.clone()], ""), Some(base.join("app")));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// M369: un origen `flat` (el paquete web de una dependencia) entra sin el nombre de su dir,
    /// y su directorio en vivo es el dir mismo (o un subdirectorio).
    #[test]
    fn flat_sources_enter_under_their_prefix_without_the_dir_name() {
        let base = std::env::temp_dir().join(format!("ray_embed_flat_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("ds/web/components/button")).unwrap();
        std::fs::write(base.join("ds/web/package.json"), "{}").unwrap();
        std::fs::write(base.join("ds/web/components/button/button.js"), "b").unwrap();
        let web = EmbedSource { root: base.join("ds"), dirs: vec!["web".into()], prefix: "node_modules/@ds/elements".into(), flat: true };
        let keys: Vec<String> = embed_table(std::slice::from_ref(&web)).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["node_modules/@ds/elements/components/button/button.js", "node_modules/@ds/elements/package.json"]);
        assert_eq!(embed_live_dir(std::slice::from_ref(&web), "node_modules/@ds/elements"), Some(base.join("ds/web")));
        assert_eq!(embed_live_dir(std::slice::from_ref(&web), "node_modules/@ds/elements/components"), Some(base.join("ds/web/components")));
        assert_eq!(embed_live_dir(std::slice::from_ref(&web), "node_modules/@ds"), None);
        assert_eq!(embed_live_dir(std::slice::from_ref(&web), "node_modules/@ds/elementsx"), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}
