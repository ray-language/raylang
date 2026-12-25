//! El runtime embebido que emite el backend nativo (movimiento puro; usar `git log --follow`).
//!
//! Texto Rust literal (`out.push_str`/`concat!`), no lógica: el preámbulo SIEMPRE presente
//! (manejo de errores/panic, la repr SEND universal, aritmética checked/fast, helpers de
//! string/Map, `RayShow`) y los bloques BAJO DEMANDA según lo que use el programa (handles,
//! red, TLS, SQLite, concurrencia/canales/Task/scope/select, señales, reloj/PRNG, cripto).

use super::*;

/// M173 (Windows, docs/windows.md W4 §3.4): el `__ray_stdin` del binario nativo en Windows —
/// espejo del `stdin_host` de la VM (`src/builtins.rs`): disponibilidad real por
/// `PeekConsoleInputW` (consola) / `PeekNamedPipe` (pipe), lectura cruda por `ReadConsoleW`
/// (UTF-16 → UTF-8, con resto) / `ReadFile`. Sin fibras en Windows, la espera es en el hilo.
const RT_WIN_STDIN: &str = r##"#[cfg(windows)]
mod __ray_stdin {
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
    #[repr(C)]
    pub struct InputRecord { event_type: u16, _pad: u16, key_down: i32, repeat: u16, vk: u16, scan: u16, uchar: u16, ctrl: u32 }
    struct Pending { bytes: Vec<u8>, high_surrogate: Option<u16> }
    static PENDING: Mutex<Pending> = Mutex::new(Pending { bytes: Vec::new(), high_surrogate: None });
    fn stdin_handle() -> usize { unsafe { GetStdHandle(0xFFFF_FFF6) } }
    fn console_mode(h: usize) -> Option<u32> { let mut m = 0u32; if unsafe { GetConsoleMode(h, &mut m) } != 0 { Some(m) } else { None } }
    fn ready_now() -> bool {
        if !PENDING.lock().map(|p| p.bytes.is_empty()).unwrap_or(true) { return true; }
        let h = stdin_handle();
        if h == 0 || h == usize::MAX { return true; }
        if let Some(mode) = console_mode(h) {
            let line_mode = mode & 0x2 != 0;
            let mut recs: [InputRecord; 64] = std::array::from_fn(|_| InputRecord { event_type: 0, _pad: 0, key_down: 0, repeat: 0, vk: 0, scan: 0, uchar: 0, ctrl: 0 });
            let mut n = 0u32;
            if unsafe { PeekConsoleInputW(h, recs.as_mut_ptr(), 64, &mut n) } == 0 { return true; }
            let (mut has_char, mut has_enter) = (false, false);
            for r in recs.iter().take(n as usize) {
                if r.event_type == 1 && r.key_down != 0 && r.uchar != 0 { has_char = true; if r.uchar == 13 { has_enter = true; } }
            }
            return if line_mode { has_enter } else { has_char };
        }
        if unsafe { GetFileType(h) } == 3 {
            let mut avail = 0u32;
            let ok = unsafe { PeekNamedPipe(h, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut()) };
            return ok == 0 || avail > 0;
        }
        true
    }
    pub fn ready(timeout_ms: i32) -> bool {
        if ready_now() { return true; }
        if timeout_ms == 0 { return false; }
        let deadline = (timeout_ms > 0).then(|| std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64));
        loop {
            let quantum = match deadline {
                Some(d) => { let left = d.saturating_duration_since(std::time::Instant::now()); if left.is_zero() { return false; } left.min(std::time::Duration::from_millis(5)) }
                None => std::time::Duration::from_millis(5),
            };
            std::thread::sleep(quantum);
            if ready_now() { return true; }
        }
    }
    pub fn read_max(max: usize) -> Vec<u8> {
        {
            let mut p = match PENDING.lock() { Ok(p) => p, Err(_) => return Vec::new() };
            if !p.bytes.is_empty() { let n = p.bytes.len().min(max); return p.bytes.drain(..n).collect(); }
        }
        let h = stdin_handle();
        if h == 0 || h == usize::MAX { return Vec::new(); }
        if console_mode(h).is_some() { return read_console(h, max); }
        let mut buf = vec![0u8; max];
        let mut n = 0u32;
        if unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) } == 0 { return Vec::new(); }
        buf.truncate(n as usize);
        buf
    }
    fn read_console(h: usize, max: usize) -> Vec<u8> {
        let mut wide = [0u16; 256];
        let mut n = 0u32;
        if unsafe { ReadConsoleW(h, wide.as_mut_ptr(), 256, &mut n, std::ptr::null()) } == 0 { return Vec::new(); }
        let mut p = match PENDING.lock() { Ok(p) => p, Err(_) => return Vec::new() };
        let mut units: Vec<u16> = Vec::with_capacity(n as usize + 1);
        if let Some(hs) = p.high_surrogate.take() { units.push(hs); }
        units.extend_from_slice(&wide[..n as usize]);
        if let Some(&last) = units.last() { if (0xD800..0xDC00).contains(&last) { p.high_surrogate = units.pop(); } }
        let mut out: Vec<u8> = Vec::with_capacity(units.len() * 3);
        for c in char::decode_utf16(units.iter().copied()) { let mut b = [0u8; 4]; out.extend_from_slice(c.unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut b).as_bytes()); }
        if out.len() > max { p.bytes = out.split_off(max); }
        out
    }
}
"##;

/// M173 (Windows, docs/windows.md W4 §3.3): el `__ray_term` del binario nativo en Windows —
/// espejo del `term_host` de la VM: `IsTerminal`, `GetConsoleScreenBufferInfo` y el modo crudo
/// por `SetConsoleMode` (sin LINE/ECHO/PROCESSED_INPUT, con VT input; VT output sin auto-CR),
/// restaurado en `raw_off` y por `atexit`.
const RT_WIN_TERM: &str = r##"#[cfg(windows)]
mod __ray_term {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(id: u32) -> usize;
        fn GetConsoleMode(handle: usize, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: usize, mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(handle: usize, info: *mut ScreenBufferInfo) -> i32;
    }
    unsafe extern "C" { fn atexit(f: extern "C" fn()) -> i32; }
    #[repr(C)]
    struct ScreenBufferInfo { size_x: i16, size_y: i16, cursor_x: i16, cursor_y: i16, attributes: u16, win_left: i16, win_top: i16, win_right: i16, win_bottom: i16, max_x: i16, max_y: i16 }
    static ORIGINAL_IN: AtomicU32 = AtomicU32::new(0);
    static ORIGINAL_OUT: AtomicU32 = AtomicU32::new(0);
    static SAVED: AtomicBool = AtomicBool::new(false);
    static ATEXIT_ARMED: AtomicBool = AtomicBool::new(false);
    static VT_OUTPUT_ARMED: AtomicBool = AtomicBool::new(false);
    static RAW_DEPTH: AtomicUsize = AtomicUsize::new(0);
    fn handle(fd: i32) -> usize { unsafe { GetStdHandle(match fd { 0 => 0xFFFF_FFF6, 1 => 0xFFFF_FFF5, _ => 0xFFFF_FFF4 }) } }
    fn mode_of(h: usize) -> Option<u32> { let mut m = 0u32; if unsafe { GetConsoleMode(h, &mut m) } != 0 { Some(m) } else { None } }
    pub fn ensure_vt_output() {
        if VT_OUTPUT_ARMED.swap(true, Ordering::AcqRel) { return; }
        for fd in [1, 2] { let h = handle(fd); if let Some(m) = mode_of(h) { if m & 0x4 == 0 { unsafe { SetConsoleMode(h, m | 0x4) }; } } }
    }
    pub fn is_tty(fd: i32) -> bool {
        use std::io::IsTerminal;
        let tty = match fd { 0 => std::io::stdin().is_terminal(), 1 => std::io::stdout().is_terminal(), 2 => std::io::stderr().is_terminal(), _ => false };
        if tty { ensure_vt_output(); }
        tty
    }
    pub fn size() -> Option<(i64, i64)> {
        for fd in [1, 0, 2] {
            let mut info = ScreenBufferInfo { size_x: 0, size_y: 0, cursor_x: 0, cursor_y: 0, attributes: 0, win_left: 0, win_top: 0, win_right: 0, win_bottom: 0, max_x: 0, max_y: 0 };
            if unsafe { GetConsoleScreenBufferInfo(handle(fd), &mut info) } != 0 {
                let cols = (info.win_right as i64 - info.win_left as i64) + 1;
                let rows = (info.win_bottom as i64 - info.win_top as i64) + 1;
                if cols > 0 && rows > 0 { ensure_vt_output(); return Some((cols, rows)); }
            }
        }
        None
    }
    pub fn size_px() -> Option<(i64, i64)> { None }
    extern "C" fn restore() {
        if SAVED.load(Ordering::Acquire) { unsafe { SetConsoleMode(handle(0), ORIGINAL_IN.load(Ordering::Acquire)); SetConsoleMode(handle(1), ORIGINAL_OUT.load(Ordering::Acquire)); } }
    }
    pub fn raw_on() -> Result<(), String> {
        if RAW_DEPTH.load(Ordering::Acquire) > 0 { RAW_DEPTH.fetch_add(1, Ordering::AcqRel); return Ok(()); }
        let hin = handle(0);
        let Some(in_mode) = mode_of(hin) else { return Err(format!("stdin is not a terminal: {}", std::io::Error::last_os_error())); };
        let hout = handle(1);
        let out_mode = mode_of(hout);
        if !SAVED.load(Ordering::Acquire) { ORIGINAL_IN.store(in_mode, Ordering::Release); ORIGINAL_OUT.store(out_mode.unwrap_or(0), Ordering::Release); SAVED.store(true, Ordering::Release); }
        if !ATEXIT_ARMED.swap(true, Ordering::AcqRel) { unsafe { atexit(restore) }; }
        let raw = (in_mode & !(0x2 | 0x4 | 0x1)) | 0x200;
        if unsafe { SetConsoleMode(hin, raw) } == 0 { return Err(format!("could not enter raw mode: {}", std::io::Error::last_os_error())); }
        if let Some(m) = out_mode { unsafe { SetConsoleMode(hout, m | 0x4 | 0x8) }; }
        RAW_DEPTH.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    pub fn raw_off() -> Result<(), String> {
        if !SAVED.load(Ordering::Acquire) { return Ok(()); }
        if RAW_DEPTH.load(Ordering::Acquire) > 1 { RAW_DEPTH.fetch_sub(1, Ordering::AcqRel); return Ok(()); }
        if unsafe { SetConsoleMode(handle(0), ORIGINAL_IN.load(Ordering::Acquire)) } == 0 { return Err(format!("could not restore the terminal: {}", std::io::Error::last_os_error())); }
        let out = ORIGINAL_OUT.load(Ordering::Acquire);
        if out != 0 { unsafe { SetConsoleMode(handle(1), out) }; }
        RAW_DEPTH.store(0, Ordering::Release);
        Ok(())
    }
}
"##;

pub(super) fn emit_core_runtime(out: &mut String, fast: bool, ahash: bool, fibers: bool) {
    out.push_str("// Generado por el transpilador raylang→Rust (P2.b).\n");
    out.push_str("#![allow(unused_parens, unused_mut, dead_code, unused_variables, unreachable_patterns, unreachable_code, irrefutable_let_patterns)]\n");
    out.push_str("use std::rc::Rc;\n");
    // H6 + H21-N1: errores de EJECUCIÓN como la VM — mensaje `runtime error: <msg>` (sin posición: el
    // nativo no lleva el AST) y exit 70 (EX_SOFTWARE, el de la VM). El error viaja como PANIC con
    // payload propio (`__RayErr`), no como exit directo: así el fallo de una TAREA lo captura su
    // `catch_unwind` (→ `TaskState::Failed`, como la VM guarda el fallo en la Task) y el proceso solo
    // muere cuando el fallo llega a `main` sin observarse. El hook de panic calla los `__RayErr` (el
    // mensaje limpio lo imprime quien lo observa); los panics ajenos (índice fuera de rango…) siguen
    // con el hook de Rust.
    // raybus #297: el segundo campo es la posición del usuario (`módulo:L:C`) de un assert/panic. Va
    // APARTE del mensaje — `try_call`/`try_join` entregan el mensaje limpio, como la VM — y solo la
    // imprime el proceso al morir, en una segunda línea `  at …` que `ray test --native` muestra igual
    // que la de la VM.
    out.push_str("struct __RayErr(String, Option<String>);\n");
    // Enums de valor (datos escalares): `Copy`, con la forma de uso de `Rc` (`::new`, `Deref`).
    out.push_str("#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] struct __RayVal<T>(T);\nimpl<T> __RayVal<T> { #[inline(always)] fn new(v: T) -> Self { __RayVal(v) } }\nimpl<T> std::ops::Deref for __RayVal<T> { type Target = T; #[inline(always)] fn deref(&self) -> &T { &self.0 } }\n");
    out.push_str("#[cold] fn __ray_rt_err(msg: &str) -> ! { std::panic::panic_any(__RayErr(msg.to_string(), None)) }\n");
    // El fallo con el que sale una tarea cancelada. Un solo texto: `__ray_try_call` lo reconoce
    // para no recuperarlo (rayhotel #495), y es el que la VM pone en la tarea.
    out.push_str("#[allow(dead_code)]\nconst __RAY_TASK_CANCELLED: &str = \"task cancelled (a sibling failed)\";\n");
    out.push_str("#[cold] fn __ray_rt_err_at(msg: &str, at: &str) -> ! { std::panic::panic_any(__RayErr(msg.to_string(), Some(at.to_string()))) }\n");
    // §101 #16→#14: el índice fuera de rango es un error de runtime de raylang con el texto de la VM
    // (`index 3 out of range (length 0)`), no el bounds check de Rust. `__ray_idx` hace UNA comparación
    // sin signo (un índice negativo cae también) en el camino caliente y llama al emisor frío fuera.
    // IDEAS §123: con la posición del indexado, como la VM. Va solo al camino frío: en el caliente
    // sigue habiendo una comparación y un salto (la cadena es una constante del binario).
    out.push_str("#[cold] #[inline(never)] fn __ray_index_err(i: i64, len: usize, at: &'static str) -> ! { __ray_rt_err_at(&format!(\"index {i} out of range (length {len})\"), at) }\n");
    // Fila `g[i]` de un arreglo de arreglos para izar su préstamo fuera de un bucle: `None` si el
    // índice no existe (el bucle sin izar da entonces el error donde toca).
    out.push_str("#[inline(always)] fn __ray_row<T>(a: &Rc<std::cell::RefCell<Vec<Rc<std::cell::RefCell<Vec<T>>>>>>, i: Option<i64>) -> Option<Rc<std::cell::RefCell<Vec<T>>>> { let i = i?; let b = a.borrow(); if (i as u64) < (b.len() as u64) { Some(b[i as usize].clone()) } else { None } }\n");
    out.push_str("#[inline(always)] fn __ray_idx(i: i64, len: usize, at: &'static str) -> usize { if (i as u64) < (len as u64) { i as usize } else { __ray_index_err(i, len, at) } }\n");
    // M295: profundidad de llamadas raylang — el binario nativo corta la recursión en el MISMO
    // límite y con el MISMO mensaje que la VM (`RAYLANG_MAX_DEPTH`, 1024 por defecto), en vez de
    // reventar la pila (hilo principal: aborto con el mensaje de Rust; fibra: SIGBUS mudo). Cada
    // función/closure raylang emite `let _f = __ray_enter();` como primera sentencia; el guard
    // decrementa al salir por cualquier vía (retorno, `?`, panic). Con fibras, el contador vive en
    // `ray_runtime::fibers::DEPTH` (el scheduler lo intercambia por fibra); sin ellas, en un
    // thread-local propio (una tarea = un hilo).
    if fibers {
        out.push_str("#[inline(always)] fn __ray_depth_cell() -> *const std::cell::Cell<u32> { ray_runtime::fibers::DEPTH.with(|d| d as *const _) }\n");
        out.push_str("fn __ray_max_depth() -> u32 { ray_runtime::fibers::max_call_depth() }\n");
        out.push_str("#[inline] fn __ray_domain() -> u64 { ray_runtime::fibers::DOMAIN.with(|d| d.get()) }\n");
        out.push_str("fn __ray_set_domain(d: u64) { ray_runtime::fibers::DOMAIN.with(|c| c.set(d)) }\n");
        out.push_str("fn __ray_fresh_domain() -> u64 { ray_runtime::fibers::fresh_domain() }\n");
    } else {
        out.push_str("thread_local! { static __RAY_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }\n");
        out.push_str("#[inline(always)] fn __ray_depth_cell() -> *const std::cell::Cell<u32> { __RAY_DEPTH.with(|d| d as *const _) }\n");
        out.push_str("fn __ray_max_depth() -> u32 { static L: std::sync::OnceLock<u32> = std::sync::OnceLock::new(); *L.get_or_init(|| std::env::var(\"RAYLANG_MAX_DEPTH\").ok().and_then(|v| v.parse::<u32>().ok()).map(|n| n.max(16)).unwrap_or(1024)) }\n");
        out.push_str("thread_local! { static __RAY_DOMAIN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }\n");
        out.push_str("#[inline] fn __ray_domain() -> u64 { __RAY_DOMAIN.with(|d| d.get()) }\n");
        out.push_str("fn __ray_set_domain(d: u64) { __RAY_DOMAIN.with(|c| c.set(d)) }\n");
        out.push_str("fn __ray_fresh_domain() -> u64 { static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1); N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }\n");
    }
    // El guard lleva el PUNTERO a la celda: un solo acceso TLS por llamada (el `Drop` no vuelve a
    // buscarla). SAFETY: la celda es thread-local y vive lo que el hilo; el guard se destruye en el
    // MISMO hilo que lo creó — una fibra reanuda siempre en su worker de origen (fibers.rs), y sin
    // fibras cada tarea es un hilo.
    //
    // M430: el LÍMITE se compara contra un `static` plano (carga relaxed) que `__ray_init_depth_limit()`
    // rellena como PRIMERA sentencia del `main`/`ray_start` emitido (mod.rs), no contra el `OnceLock` de
    // `__ray_max_depth()`: ese `get_or_init` en el camino caliente costaba más que el propio
    // thread-local (fib(34) nativo: 43,6 → 27,5 ms; el TLS son ~1,4 ms de esos 27). Medido también:
    // una inicialización PEREZOSA desde el camino frío (que entonces puede volver, en vez de
    // divergir) deshace toda la ganancia (44 ms) aunque el camino caliente sea idéntico — el
    // camino frío tiene que ser `-> !`.
    out.push_str("struct __RayFrame(*const std::cell::Cell<u32>);\n");
    out.push_str("impl Drop for __RayFrame { #[inline(always)] fn drop(&mut self) { let d = unsafe { &*self.0 }; d.set(d.get() - 1); } }\n");
    // Arranca en el DEFAULT (1024), no en 0: si algún día un prólogo corriera antes de
    // `__ray_init_depth_limit()` degradaría al default en vez de morir en el primer marco con un
    // «stack overflow» falso. El camino frío lee el MISMO `static` que compara el prólogo.
    out.push_str("static __RAY_LIMIT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1024);\n");
    out.push_str("fn __ray_init_depth_limit() { __RAY_LIMIT.store(__ray_max_depth(), std::sync::atomic::Ordering::Relaxed); }\n");
    out.push_str("#[inline(always)] fn __ray_enter() -> __RayFrame { let p = __ray_depth_cell(); let d = unsafe { &*p }; let n = d.get() + 1; d.set(n); if n > __RAY_LIMIT.load(std::sync::atomic::Ordering::Relaxed) { __ray_depth_overflow(d) } __RayFrame(p) }\n");
    out.push_str("#[cold] #[inline(never)] fn __ray_depth_overflow(d: &std::cell::Cell<u32>) -> ! { d.set(d.get() - 1); __ray_rt_err(&format!(\"stack overflow (recursion too deep: {} frames; RAYLANG_MAX_DEPTH raises the limit)\", __RAY_LIMIT.load(std::sync::atomic::Ordering::Relaxed))) }\n");
    // M130: exit(code) — termina el PROCESO, byte-idéntico a la VM. OJO (M132): el print nativo
    // va por el HILO ESCRITOR de M96f — flushear std::io::stdout() aquí era el buffer equivocado
    // (la salida pendiente se perdía; process::exit no corre destructores): hay que drenar el
    // canal con __ray_flush_prints(), como los otros tres sitios que llaman a process::exit.
    out.push_str("#[cold] fn __ray_exit(code: i64) -> ! { __ray_flush_prints(); use std::io::Write; let _ = std::io::stderr().flush(); std::process::exit(code as i32) }\n");
    // M97.2 (`try_call`): recuperación en el MISMO hilo. Devuelve `[]` si `f` volvió bien y `[msg]`
    // si falló, el mismo contrato que `__task_failed` — así el envoltorio `try_call` del prelude es
    // idéntico para los tres motores.
    //
    // Captura CUALQUIER panic, no solo los `__RayErr`, y esto es deliberado: no todos los fallos de
    // runtime del nativo pasan por `__ray_rt_err`. Si aquí solo se capturasen los `__RayErr`, un
    // pánico de Rust que se escapase (un `unwrap` interno) lo recuperaría la VM y no el nativo → los
    // dos motores DIVERGIRÍAN en el flujo de control, que es la línea que el proyecto no cruza.
    // Capturando todo, `try_call` recupera el mismo conjunto de fallos en los tres motores. (El
    // índice fuera de rango fue durante un tiempo el caso visible de texto distinto —el bounds check
    // de Rust—; desde §101 #14 el indexado pasa por `__ray_idx` y da el texto de la VM.)
    // Profundidad de `try_call` en vuelo EN ESTE HILO. El hook de panic la consulta para callarse:
    // un fallo que se va a recuperar no debe escupir "thread panicked at …" ni la nota del
    // backtrace (la VM no imprime nada al recuperar, y los dos motores deben verse igual). Es
    // thread-local, no global: cada hilo lleva la suya, sin sincronización.
    // F2 (--fibers): la profundidad viaja EN LA FIBRA (ctx) — un try_call puede aparcar dentro
    // (E/S de socket) y reanudarse en OTRO worker; el contador por-hilo se quedaría en el anterior
    // (hook mal silenciado allí, silencio de más aquí). `__ray_ctx`/`__FiberCtx` se emiten en
    // emit_runtime_features (el orden de items no importa en Rust).
    // IDEAS §131: ¿hay un callback de la FFI en curso? (solo con fibras: sin ellas esperar bloquea
    // el hilo, que es lo que ese modo hace siempre). Lo preguntan los sitios que dejan rastro
    // antes de esperar.
    out.push_str(&format!("#[allow(dead_code)]\nconst __RAY_FFI_CALLBACK_WAIT: &str = {:?};\n", crate::ffi::BLOCKING_IN_CALLBACK));
    if fibers {
        out.push_str("fn __ray_in_try() -> bool { __ray_ctx(|c| c.in_try > 0) }\n");
        out.push_str("fn __ray_try_call<F: FnOnce()>(f: F) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n");
        out.push_str("    __ray_ctx(|c| c.in_try += 1);\n");
        out.push_str("    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));\n");
        out.push_str("    __ray_ctx(|c| c.in_try -= 1);\n");
    } else {
        out.push_str("thread_local! { static __RAY_IN_TRY: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }\n");
        out.push_str("fn __ray_in_try() -> bool { __RAY_IN_TRY.with(|d| d.get() > 0) }\n");
        out.push_str("fn __ray_try_call<F: FnOnce()>(f: F) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n");
        out.push_str("    __RAY_IN_TRY.with(|d| d.set(d.get() + 1));\n");
        out.push_str("    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));\n");
        out.push_str("    __RAY_IN_TRY.with(|d| d.set(d.get() - 1));\n");
    }
    // rayhotel #495: la cancelación no se recupera. En la VM una fibra cancelada no vuelve a
    // correr; aquí viaja como un fallo, y un `try_call` de la tarea cancelada lo relanza en vez
    // de devolverlo como `Err` y dejarla seguir. Solo ESE fallo: una tarea ya marcada que aún
    // no llegó a una espera sigue recuperando sus errores corrientes, como en la VM.
    out.push_str("    Rc::new(std::cell::RefCell::new(match r {\n");
    out.push_str("        Ok(()) => Vec::new(),\n");
    out.push_str("        Err(e) if __ray_cancelled() && e.downcast_ref::<__RayErr>().is_some_and(|r| r.0 == __RAY_TASK_CANCELLED) => std::panic::resume_unwind(e),\n");
    out.push_str("        Err(e) => {\n");
    out.push_str("            let m = match e.downcast::<__RayErr>() {\n");
    out.push_str("                Ok(r) => r.0,\n");
    out.push_str("                Err(o) => match o.downcast::<String>() {\n");
    out.push_str("                    Ok(s) => *s,\n");
    out.push_str("                    Err(o) => match o.downcast::<&'static str>() {\n");
    out.push_str("                        Ok(s) => (*s).to_string(),\n");
    out.push_str("                        Err(_) => \"panic\".to_string(),\n");
    out.push_str("                    },\n");
    out.push_str("                },\n");
    out.push_str("            };\n");
    out.push_str("            vec![Rc::<str>::from(m.as_str())]\n");
    out.push_str("        }\n");
    out.push_str("    }))\n");
    out.push_str("}\n");
    // IDEAS §131: como `__ray_try_call` (mismo silencio del hook), sin alojar nada cuando no
    // falla: lo usa cada invocación de un callback de la FFI.
    out.push_str("#[allow(dead_code)]\nfn __ray_try_quiet<F: FnOnce()>(f: F) -> Option<Box<dyn std::any::Any + Send>> {\n");
    if fibers {
        out.push_str("    __ray_ctx(|c| c.in_try += 1);\n    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));\n    __ray_ctx(|c| c.in_try -= 1);\n");
    } else {
        out.push_str("    __RAY_IN_TRY.with(|d| d.set(d.get() + 1));\n    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));\n    __RAY_IN_TRY.with(|d| d.set(d.get() - 1));\n");
    }
    out.push_str("    r.err()\n}\n");
    out.push_str("fn __ray_panic_msg(e: &(dyn std::any::Any + Send)) -> String {\n");
    out.push_str("    if let Some(r) = e.downcast_ref::<__RayErr>() { r.0.clone() }\n");
    out.push_str("    else if let Some(s) = e.downcast_ref::<&str>() { s.to_string() }\n");
    out.push_str("    else if let Some(s) = e.downcast_ref::<String>() { s.clone() }\n");
    out.push_str("    else { \"panic\".to_string() }\n}\n");
    // H21-N5a: la repr SEND universal — un árbol de datos `Send` al que se CONVIERTE cualquier valor
    // de heap que cruce un hilo (capturas de spawn, elementos de canal, retorno de Task) y del que se
    // reconstruye al otro lado. Es la semántica de la VM (M38, actores de heap aislado: lo que cruza
    // se COPIA entre heaps — la mutación no se comparte; los canales/Tasks son el único conducto).
    // Los conversores por tipo (`__to_send_N`/`__from_send_N`) se generan bajo demanda.
    out.push_str(concat!(
        "#[derive(Clone)]\n",
        "enum __RaySend { I(i64), F(f64), B(bool), C(char), U, UI(u64), S(std::sync::Arc<str>), ",
        "By(std::sync::Arc<[u8]>), A(Vec<__RaySend>), M(Vec<(__RaySend, __RaySend)>), ",
        "T(Vec<__RaySend>), E(usize, Vec<__RaySend>), ",
        // Un canal/tarea dentro del árbol NO se copia: se COMPARTE (clone del Arc interno), como la VM
        // comparte el id de canal al cruzar (M12: el canal ES el conducto, no un dato). Va type-erased
        // (`__RayChan<T>`/`__RayTask<T>` son genéricos y el árbol es monomórfico); `from` downcastea.
        "Ch(std::sync::Arc<dyn std::any::Any + Send + Sync>), ",
        // M461: una clave compuesta de `Map` (posición de variante, su función de mostrar, campos).
        "K(u32, fn(&__RayKey) -> String, Vec<__RaySend>) }\n",
    ));
    // M313 (findings #71): la conversión Send como TRAIT, para el código GENÉRICO. Los conversores
    // numerados (`__to_send_N`) son por tipo concreto y no pueden nombrar el `T` de una función
    // genérica (`fn fill<T>(…) -> Channel<Slot<T>>` emitía `Rc<Slot<T>>` fuera de ámbito: E0425).
    // Un tipo que menciona un parámetro de tipo se convierte por el trait, que rustc monomorfiza;
    // todo parámetro de tipo lleva el bound `__RaySendConv`, y cada struct/enum del programa recibe
    // su impl genérico (`emit_send_conv_impls`). Los primitivos y contenedores van aquí.
    out.push_str(concat!(
        "trait __RaySendConv: Sized { fn __to_send(self) -> __RaySend; fn __from_send(__ss: __RaySend) -> Self; }\n",
        "impl __RaySendConv for i64 { fn __to_send(self) -> __RaySend { __RaySend::I(self) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::I(__sx) => __sx, _ => unreachable!() } } }\n",
        "impl __RaySendConv for f64 { fn __to_send(self) -> __RaySend { __RaySend::F(self) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::F(__sx) => __sx, _ => unreachable!() } } }\n",
        "impl __RaySendConv for bool { fn __to_send(self) -> __RaySend { __RaySend::B(self) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::B(__sx) => __sx, _ => unreachable!() } } }\n",
        "impl __RaySendConv for char { fn __to_send(self) -> __RaySend { __RaySend::C(self) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::C(__sx) => __sx, _ => unreachable!() } } }\n",
        "impl __RaySendConv for () { fn __to_send(self) -> __RaySend { __RaySend::U } fn __from_send(__ss: __RaySend) -> Self { let _ = __ss; } }\n",
        "impl __RaySendConv for u8 { fn __to_send(self) -> __RaySend { __RaySend::UI(self as u64) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::UI(__sx) => __sx as u8, _ => unreachable!() } } }\n",
        "impl __RaySendConv for u32 { fn __to_send(self) -> __RaySend { __RaySend::UI(self as u64) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::UI(__sx) => __sx as u32, _ => unreachable!() } } }\n",
        "impl __RaySendConv for u64 { fn __to_send(self) -> __RaySend { __RaySend::UI(self) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::UI(__sx) => __sx, _ => unreachable!() } } }\n",
        "impl __RaySendConv for Rc<str> { fn __to_send(self) -> __RaySend { __RaySend::S(std::sync::Arc::<str>::from(&*self)) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::S(__sx) => Rc::<str>::from(&*__sx), _ => unreachable!() } } }\n",
        "impl __RaySendConv for Rc<[u8]> { fn __to_send(self) -> __RaySend { __RaySend::By(std::sync::Arc::<[u8]>::from(&*self)) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::By(__sx) => Rc::<[u8]>::from(&*__sx), _ => unreachable!() } } }\n",
        "impl<T: __RaySendConv + Clone> __RaySendConv for Rc<std::cell::RefCell<Vec<T>>> { fn __to_send(self) -> __RaySend { __RaySend::A(self.borrow().iter().map(|__sx| __sx.clone().__to_send()).collect()) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::A(__sa) => Rc::new(std::cell::RefCell::new(__sa.into_iter().map(T::__from_send).collect::<Vec<_>>())), _ => unreachable!() } } }\n",
        "impl<T: __RaySendConv> __RaySendConv for Option<T> { fn __to_send(self) -> __RaySend { match self { Some(__sx) => __RaySend::E(0, vec![__sx.__to_send()]), None => __RaySend::E(1, vec![]) } } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::E(0, mut __sp) => Some(T::__from_send(__sp.remove(0))), __RaySend::E(_, _) => None, _ => unreachable!() } } }\n",
        "impl<T: __RaySendConv, E: __RaySendConv> __RaySendConv for Result<T, E> { fn __to_send(self) -> __RaySend { match self { Ok(__sx) => __RaySend::E(0, vec![__sx.__to_send()]), Err(__sx) => __RaySend::E(1, vec![__sx.__to_send()]) } } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::E(0, mut __sp) => Ok(T::__from_send(__sp.remove(0))), __RaySend::E(_, mut __sp) => Err(E::__from_send(__sp.remove(0))), _ => unreachable!() } } }\n",
    ));
    // Tuplas de 2 a 8 elementos (impls explícitos; sin macro_rules: el fuente generado no lleva `$`).
    for arity in 2..=8usize {
        let names: Vec<String> = (0..arity).map(|i| format!("__T{i}")).collect();
        let bounds: Vec<String> = names.iter().map(|n| format!("{n}: __RaySendConv")).collect();
        let tos: Vec<String> = (0..arity).map(|i| format!("self.{i}.__to_send()")).collect();
        let froms: Vec<String> = names.iter().map(|n| format!("{n}::__from_send(__si.next().unwrap())")).collect();
        writeln!(
            out,
            "impl<{}> __RaySendConv for ({},) {{ fn __to_send(self) -> __RaySend {{ __RaySend::T(vec![{}]) }} fn __from_send(__ss: __RaySend) -> Self {{ match __ss {{ __RaySend::T(__st) => {{ let mut __si = __st.into_iter(); ({},) }}, _ => unreachable!() }} }} }}",
            bounds.join(", "), names.join(", "), tos.join(", "), froms.join(", ")
        ).unwrap();
    }
    // Aritmética de `int` CHECKED por defecto, como la VM (overflow/div-cero → runtime error, no
    // wrapping silencioso). Mismos textos que interpreter.rs/vm.rs. Con `--fast` (opt-out medido:
    // ~2× en puro int-loop, ~20 % en fib, ~0 en código idiomático), wrapping — pero div/mod por
    // cero SIGUEN chequeados (Rust lo hace igual; gratis). Solo cambia este preámbulo: los sitios
    // de llamada emiten `__ray_add(...)` idéntico en ambos modos.
    if fast {
        out.push_str("#[inline(always)] fn __ray_add(a: i64, b: i64) -> i64 { a.wrapping_add(b) }\n");
        out.push_str("#[inline(always)] fn __ray_sub(a: i64, b: i64) -> i64 { a.wrapping_sub(b) }\n");
        out.push_str("#[inline(always)] fn __ray_mul(a: i64, b: i64) -> i64 { a.wrapping_mul(b) }\n");
        out.push_str("#[inline(always)] fn __ray_neg(a: i64) -> i64 { a.wrapping_neg() }\n");
        out.push_str("#[inline(always)] fn __ray_div(a: i64, b: i64) -> i64 { if b == 0 { __ray_rt_err(\"integer division by zero\") } else { a.wrapping_div(b) } }\n");
        out.push_str("#[inline(always)] fn __ray_mod(a: i64, b: i64) -> i64 { if b == 0 { __ray_rt_err(\"modulo by zero\") } else { a.wrapping_rem(b) } }\n");
    } else {
        out.push_str("#[inline(always)] fn __ray_add(a: i64, b: i64) -> i64 { a.checked_add(b).unwrap_or_else(|| __ray_rt_err(\"arithmetic overflow on int\")) }\n");
        out.push_str("#[inline(always)] fn __ray_sub(a: i64, b: i64) -> i64 { a.checked_sub(b).unwrap_or_else(|| __ray_rt_err(\"arithmetic overflow on int\")) }\n");
        out.push_str("#[inline(always)] fn __ray_mul(a: i64, b: i64) -> i64 { a.checked_mul(b).unwrap_or_else(|| __ray_rt_err(\"arithmetic overflow on int\")) }\n");
        out.push_str("#[inline(always)] fn __ray_neg(a: i64) -> i64 { a.checked_neg().unwrap_or_else(|| __ray_rt_err(\"arithmetic overflow on int\")) }\n");
        out.push_str("#[inline(always)] fn __ray_div(a: i64, b: i64) -> i64 { if b == 0 { __ray_rt_err(\"integer division by zero\") } else { a.checked_div(b).unwrap_or_else(|| __ray_rt_err(\"arithmetic overflow on int\")) } }\n");
        out.push_str("#[inline(always)] fn __ray_mod(a: i64, b: i64) -> i64 { if b == 0 { __ray_rt_err(\"modulo by zero\") } else { a.checked_rem(b).unwrap_or_else(|| __ray_rt_err(\"arithmetic overflow on int\")) } }\n");
    }
    // Preámbulo: helpers de runtime para operaciones de arreglo/string que no son 1:1 con Rust.
    out.push_str("fn __ray_split(s: &str, sep: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n");
    out.push_str("    Rc::new(std::cell::RefCell::new(s.split(sep).map(Rc::<str>::from).collect()))\n}\n");
    // N3 (bench políglota): join SIN recopia — construye el `Rc<str>` resultado UNA vez, escribiendo los
    // trozos directo en su buffer (antes: `Vec<&str>` + `join` a `String` + recopia entera a `Rc<str>` →
    // 3 allocs y el DOBLE del resultado vivo en el pico; en jsonserialize eso eran ~17 MB extra).
    // Soundness del unsafe: `total` se calcula del MISMO `v` (el borrow se retiene todo el cuerpo, nadie
    // muta), las copias cubren exactamente `total` bytes, `str` y `[u8]` comparten layout y la
    // concatenación de `str` válidos es UTF-8 válido → el cast `Rc<[u8]>`→`Rc<str>` preserva metadatos.
    out.push_str("fn __ray_join(a: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, sep: &str) -> Rc<str> {\n");
    out.push_str("    let v = a.borrow();\n");
    out.push_str("    if v.is_empty() { return Rc::from(\"\"); }\n");
    out.push_str("    let total: usize = v.iter().map(|s| s.len()).sum::<usize>() + sep.len() * (v.len() - 1);\n");
    out.push_str("    let mut buf = Rc::<[u8]>::new_uninit_slice(total);\n");
    out.push_str("    let dst = Rc::get_mut(&mut buf).unwrap().as_mut_ptr() as *mut u8;\n");
    out.push_str("    let mut off = 0usize;\n");
    out.push_str("    for (i, s) in v.iter().enumerate() {\n");
    out.push_str("        if i > 0 { unsafe { std::ptr::copy_nonoverlapping(sep.as_ptr(), dst.add(off), sep.len()); } off += sep.len(); }\n");
    out.push_str("        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), dst.add(off), s.len()); } off += s.len();\n");
    out.push_str("    }\n");
    out.push_str("    let bytes: Rc<[u8]> = unsafe { buf.assume_init() };\n");
    out.push_str("    unsafe { Rc::from_raw(Rc::into_raw(bytes) as *const str) }\n}\n");
    // index_of(s, sub) -> Option<int>: índice por CARÁCTER de la primera aparición de sub (como la VM;
    // sub vacío → Some(0)). Rust `str::find` da índice de BYTE, así que se compara por char.
    // M223 (ray-sublime #12, par del M213 de la VM): `s[i]` y `len(s)` amortizados O(1). Antes `s[i]`
    // era `chars().nth(i)` (recorre desde el principio: un bucle sobre el texto es cuadrático) y `len`
    // escaneaba `is_ascii` en cada llamada. Caché de UNA entrada por hilo —la última cadena, retenida
    // por su `Rc` para que la dirección no pueda reutilizarse— con ASCII-ness, longitud en caracteres
    // y la última pareja (carácter, byte): ASCII indexa el byte; no-ASCII avanza o retrocede desde la
    // última posición. Sin `yield` dentro: el `RefCell` nunca queda prestado a través de una fibra.
    // M432: la interpolación formatea en un `String` POR HILO reutilizado y asigna solo el `Rc<str>`
    // final (antes: `String` nueva + copia al `Rc` = dos asignaciones por template; 5,8 ms de 90 en
    // jsondeserialize). Los operandos se evalúan ANTES de tomar el préstamo (son locales `__rt_cN`),
    // así que un template dentro de otro nunca encuentra el buffer prestado; y nada dentro cede la fibra.
    out.push_str("thread_local! { static __RAY_FMT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) }; }\n");
    // PERFORMANCE §34: un `int` de una interpolación, a dígitos y al buffer, sin `core::fmt`
    // (`Formatter::pad_integral` por operando era ~10 % de las instrucciones de jsondeserialize).
    // De dos en dos dígitos desde una tabla: sin `unsafe` y sin validar UTF-8 (`from_utf8` sobre
    // el buffer de dígitos costaba 5 de los 48 ms; la tabla iguala a `from_utf8_unchecked`).
    out.push_str("#[allow(dead_code)] #[inline] fn __ray_push_int(out: &mut String, n: i64) { const D: &str = \"00010203040506070809101112131415161718192021222324252627282930313233343536373839404142434445464748495051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899\"; let mut u = n.unsigned_abs(); if n < 0 { out.push('-'); } let mut pairs = [0usize; 10]; let mut k = 0; while u >= 100 { pairs[k] = (u % 100) as usize; u /= 100; k += 1; } let h = u as usize; if h >= 10 { out.push_str(&D[h * 2..h * 2 + 2]); } else { out.push_str(&D[h * 2 + 1..h * 2 + 2]); } while k > 0 { k -= 1; let p = pairs[k]; out.push_str(&D[p * 2..p * 2 + 2]); } }\n");
    out.push_str("struct __RayStrEntry { s: Rc<str>, ascii: bool, chars: usize, last_char: usize, last_byte: usize }\n");
    // rayreq #261: DOS entradas, como la VM (el texto y el token que se acaba de cortar).
    out.push_str("thread_local! { static __RAY_STR_LAST: std::cell::RefCell<[Option<__RayStrEntry>; 2]> = const { std::cell::RefCell::new([None, None]) }; }\n");
    out.push_str("fn __ray_str_entry<R>(s: &Rc<str>, f: impl FnOnce(&mut __RayStrEntry) -> R) -> R {\n");
    out.push_str("    __RAY_STR_LAST.with(|cell| {\n");
    out.push_str("        let mut slots = cell.borrow_mut();\n");
    out.push_str("        let hit = |e: &Option<__RayStrEntry>| matches!(e, Some(e) if Rc::ptr_eq(&e.s, s));\n");
    out.push_str("        if hit(&slots[1]) { slots.swap(0, 1); } else if !hit(&slots[0]) {\n");
    out.push_str("            __RAY_STR_KEY.with(|c| c.set((0, false, 0))); // M432: la puerta rápida apunta al slot 0\n");
    out.push_str("            let ascii = s.is_ascii();\n");
    out.push_str("            let chars = if ascii { s.len() } else { s.chars().count() };\n");
    out.push_str("            slots[1] = slots[0].take();\n");
    out.push_str("            slots[0] = Some(__RayStrEntry { s: Rc::clone(s), ascii, chars, last_char: 0, last_byte: 0 });\n");
    out.push_str("        }\n");
    out.push_str("        f(slots[0].as_mut().unwrap())\n");
    out.push_str("    })\n}\n");
    // M432: puerta RÁPIDA para `len`/`substring`/`substring(…).len()`: (ASCII, nº de chars) de la última
    // cadena en una `Cell` thread-local (sin `RefCell`, sin cierre, sin swap de slots). La clave es el
    // puntero, y vale porque la cadena está PINEADA por la caché de dos entradas de arriba (slot 0):
    // en cada fallo de esa caché la clave se invalida, así que una cadena nueva en la misma dirección
    // nunca hereda el flag, y no se retiene nada que la caché no retuviera ya. El fallo de la puerta
    // calcula (ASCII, chars) UNA vez vía la entrada, que el tramo no-ASCII reutiliza para el seek.
    // Medido (jsondeserialize): la caché `RefCell` costaba 3,8 ms de 90 en tres consultas por línea.
    out.push_str("thread_local! { static __RAY_STR_KEY: std::cell::Cell<(usize, bool, usize)> = const { std::cell::Cell::new((0, false, 0)) }; }\n");
    out.push_str("#[inline(always)] fn __ray_str_info(s: &Rc<str>) -> (bool, usize) {\n");
    out.push_str("    let p = Rc::as_ptr(s) as *const u8 as usize;\n");
    out.push_str("    let (kp, a, n) = __RAY_STR_KEY.with(|c| c.get());\n");
    out.push_str("    if kp == p { return (a, n); }\n");
    out.push_str("    __ray_str_info_miss(s)\n}\n");
    out.push_str("#[cold] #[inline(never)] fn __ray_str_info_miss(s: &Rc<str>) -> (bool, usize) {\n");
    out.push_str("    let (a, n) = __ray_str_entry(s, |e| (e.ascii, e.chars));\n");
    out.push_str("    __RAY_STR_KEY.with(|c| c.set((Rc::as_ptr(s) as *const u8 as usize, a, n)));\n");
    out.push_str("    (a, n)\n}\n");
    out.push_str("#[inline(always)] fn __ray_char_len(s: &Rc<str>) -> i64 { __ray_str_info(s).1 as i64 }\n");
    // M432: `substring(s, i, j).len()` fusionado — solo el clamp por carácter, sin cortar ni asignar.
    out.push_str("#[inline(always)] fn __ray_substring_len(s: &Rc<str>, i: i64, j: i64) -> i64 { let n = __ray_str_info(s).1 as i64; let lo = i.clamp(0, n); let hi = j.clamp(lo, n); hi - lo }\n");
    // rayreq #261: el cursor de la entrada al carácter `i` (`i <= chars`) → su offset de byte.
    out.push_str("fn __ray_str_seek(e: &mut __RayStrEntry, i: usize) -> usize {\n");
    out.push_str("    if e.ascii { return i; }\n");
    out.push_str("    let bytes = e.s.as_bytes();\n");
    out.push_str("    let (mut ci, mut bi) = if i >= e.last_char || e.last_char - i < i { (e.last_char, e.last_byte) } else { (0, 0) };\n");
    out.push_str("    while ci < i { let b = bytes[bi]; bi += if b < 0x80 { 1 } else if b < 0xE0 { 2 } else if b < 0xF0 { 3 } else { 4 }; ci += 1; }\n");
    out.push_str("    while ci > i { bi -= 1; while bi > 0 && (bytes[bi] & 0xC0) == 0x80 { bi -= 1; } ci -= 1; }\n");
    out.push_str("    e.last_char = ci; e.last_byte = bi;\n");
    out.push_str("    bi\n}\n");
    out.push_str("fn __ray_char_at(s: &Rc<str>, i: i64) -> Option<char> {\n");
    out.push_str("    let Ok(i) = usize::try_from(i) else { return None };\n");
    out.push_str("    __ray_str_entry(s, |e| {\n");
    out.push_str("        if i >= e.chars { return None; }\n");
    out.push_str("        if e.ascii { return Some(e.s.as_bytes()[i] as char); }\n");
    out.push_str("        let bi = __ray_str_seek(e, i);\n");
    out.push_str("        e.s[bi..].chars().next()\n");
    out.push_str("    })\n}\n");
    // rayreq #261: los offsets de byte del tramo `[i, j)` por carácter (clamp de `substring`), por
    // la misma caché: ASCII O(1) tras la primera vez, no-ASCII amortizado en un recorrido.
    // M432: ASCII (byte == carácter) por la puerta rápida, inline; no-ASCII por la caché con seek.
    out.push_str("#[inline(always)] fn __ray_char_range(s: &Rc<str>, i: i64, j: i64) -> (usize, usize) {\n");
    out.push_str("    let (a, n) = __ray_str_info(s); let n = n as i64; let lo = i.clamp(0, n) as usize; let hi = j.clamp(lo as i64, n) as usize;\n");
    out.push_str("    if a { return (lo, hi); }\n");
    out.push_str("    __ray_str_entry(s, |e| { let blo = __ray_str_seek(e, lo); let bhi = __ray_str_seek(e, hi); (blo, bhi) })\n}\n");
    // M432: índice de carácter del byte `i` (límite de carácter): `i` si el PREFIJO es ASCII.
    out.push_str("#[inline] fn __ray_char_index_at(s: &str, i: usize) -> i64 { if s.as_bytes()[..i].is_ascii() { i as i64 } else { s[..i].chars().count() as i64 } }\n");
    // M431/M432: aguja de UN byte → barrido por bytes. `str::find(&str)` construye el buscador two-way
    // (`StrSearcher::new`) en cada llamada —lo más caliente del perfil de jsondeserialize— y en líneas
    // cortas el barrido simple gana incluso a `find(char)` (memchr): 90 → 77 ms solo con esto. En
    // tramos largos manda memchr (espejo de `builtins::byte_find`/`byte_rfind`, mismo umbral).
    out.push_str("#[inline] fn __ray_byte_find(h: &str, c: u8) -> Option<usize> { if h.len() <= 128 { h.as_bytes().iter().position(|&b| b == c) } else { h.find(c as char) } }\n");
    out.push_str("#[inline] fn __ray_byte_rfind(h: &str, c: u8) -> Option<usize> { if h.len() <= 128 { h.as_bytes().iter().rposition(|&b| b == c) } else { h.rfind(c as char) } }\n");
    out.push_str("fn __ray_index_of(s: &str, sub: &str) -> Option<i64> {\n");
    out.push_str("    if sub.len() == 1 { return __ray_byte_find(s, sub.as_bytes()[0]).map(|i| __ray_char_index_at(s, i)); }\n");
    // PERFORMANCE §34: en un texto corto, barrido simple por bytes — `str::find` monta un
    // buscador de dos vías (`StrSearcher::new`) en cada llamada, el 15 % de las instrucciones de
    // jsondeserialize. Una coincidencia por bytes de UTF-8 válido cae siempre en frontera de
    // carácter, así que vale también fuera de ASCII (el índice se convierte al final).
    out.push_str("    if sub.is_empty() { return Some(0); }\n");
    out.push_str("    if s.len() <= 256 { let (h, n) = (s.as_bytes(), sub.as_bytes()); if n.len() > h.len() { return None; } let f = n[0]; let last = h.len() - n.len(); let mut i = 0; while i <= last { if h[i] == f && &h[i..i + n.len()] == n { return Some(__ray_char_index_at(s, i)); } i += 1; } return None; }\n");
    out.push_str("    if s.is_ascii() { return s.find(sub).map(|i| i as i64); }\n");
    out.push_str("    let chars: Vec<char> = s.chars().collect(); let sub: Vec<char> = sub.chars().collect();\n");
    out.push_str("    if sub.is_empty() { return Some(0); }\n");
    out.push_str("    if sub.len() > chars.len() { return None; }\n");
    out.push_str("    (0..=chars.len() - sub.len()).find(|&i| chars[i..i + sub.len()] == sub[..]).map(|i| i as i64)\n}\n");
    // N2: los `Map` del programa van tras el alias `__RayMap`. Con aHash (default), el mismo hasher que
    // el `MapStore` de la VM (P0.1) — SipHash es lento en claves string; con `--without ahash`, el
    // HashMap std puro. Todo el código generado construye con `__RayMap::default()`/`from_iter` (valen
    // para ambos hashers); los registros internos (sockets/TLS, clave i64) siguen en HashMap std.
    // M394 (rayplay #160): el tramo no-ASCII se corta recorriendo `char_indices` hasta `j`, sin
    // materializar el string por caracteres (espejo de `builtins::substring_slice`).
    out.push_str("fn __ray_last_index_of(s: &str, sub: &str) -> Option<i64> {
    if sub.len() == 1 { return __ray_byte_rfind(s, sub.as_bytes()[0]).map(|i| __ray_char_index_at(s, i)); }
    if s.is_ascii() { return s.rfind(sub).map(|i| i as i64); }
    let chars: Vec<char> = s.chars().collect(); let sub: Vec<char> = sub.chars().collect();
    if sub.is_empty() { return Some(chars.len() as i64); }
    if sub.len() > chars.len() { return None; }
    (0..=chars.len() - sub.len()).rev().find(|&i| chars[i..i + sub.len()] == sub[..]).map(|i| i as i64)
}
fn __ray_substring(s: &Rc<str>, i: i64, j: i64) -> Rc<str> {\n");
    out.push_str("    let (lo, hi) = __ray_char_range(s, i, j);\n");
    out.push_str("    Rc::from(&s[lo..hi])\n}\n");
    // M433: `fs.read_file` en UNA asignación del tamaño del archivo (espejo de `builtins::read_file_arc_str`):
    // `read_to_string` + `Rc::from(String)` dejaban dos copias vivas (366 MB → 718 MB de pico). Buffer a
    // cero (`assume_init` sobre `u8` a cero es válido), lleno con `read`; si el tamaño no cuadra (cambió,
    // o `metadata` no lo sabe: tuberías), se sigue leyendo del MISMO handle, nunca se reabre. SAFETY del
    // cast: UTF-8 validado y misma representación que `[u8]` (como `__ray_join`).
    out.push_str("fn __ray_read_file(path: &str) -> Result<Rc<str>, Rc<str>> {\n");
    out.push_str("    use std::io::Read;\n");
    out.push_str("    let r: std::io::Result<Rc<str>> = (|| {\n");
    out.push_str("        let mut f = std::fs::File::open(path)?;\n");
    out.push_str("        let len = usize::try_from(f.metadata()?.len()).map_err(|_| std::io::Error::other(\"file too large\"))?;\n");
    out.push_str("        let mut buf: Rc<[u8]> = unsafe { Rc::new_zeroed_slice(len).assume_init() };\n");
    out.push_str("        { let dst = Rc::get_mut(&mut buf).unwrap(); let mut filled = 0usize;\n");
    out.push_str("          while filled < len { let n = f.read(&mut dst[filled..])?; if n == 0 { break; } filled += n; }\n");
    out.push_str("          let mut probe = [0u8; 1]; let more = f.read(&mut probe)?;\n");
    out.push_str("          if filled < len || more != 0 { let mut v = Vec::with_capacity(filled + more + 4096); v.extend_from_slice(&dst[..filled]); v.extend_from_slice(&probe[..more]); f.read_to_end(&mut v)?; let s = String::from_utf8(v).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, \"stream did not contain valid UTF-8\"))?; return Ok(Rc::from(s)); } }\n");
    out.push_str("        if std::str::from_utf8(&buf).is_err() { return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, \"stream did not contain valid UTF-8\")); }\n");
    out.push_str("        Ok(unsafe { Rc::from_raw(Rc::into_raw(buf) as *const str) })\n");
    out.push_str("    })();\n");
    out.push_str("    r.map_err(|e| Rc::<str>::from(e.to_string()))\n}\n");
    if ahash {
        out.push_str("type __RayMap<K, V> = std::collections::HashMap<K, V, ray_runtime::RandomState>;\n");
    } else {
        out.push_str("use std::collections::HashMap as __RayMap;\n");
    }
    // M461 (#356): claves COMPUESTAS de `Map`. Un struct de usuario es `Rc<RefCell<…>>`, que no
    // puede ser clave de un `HashMap` (ni debe: es mutable y compartido). Se guarda una COPIA
    // en `__RayKey` — posición de la variante + campos, la misma forma que `MapKey::Composite`
    // de la VM, de modo que igualdad, hash y ORDEN salen iguales por construcción. `show` es
    // la función que la muestra (reconstruye el valor); no participa en la comparación.
    // `__RayKeyed` es lo que el código genérico exige a un `P: MapKey`: los primitivos son su
    // propia clave (sin coste), los tipos de usuario reciben su impl en `emit_key_impls`.
    out.push_str(concat!(
        "#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]\n",
        "enum __RayKeyPart { I(i64), S(Rc<str>), C(char), B(bool), By(Rc<[u8]>), K(Box<__RayKey>) }\n",
        "#[derive(Clone)]\n",
        "struct __RayKey { rank: u32, fields: Vec<__RayKeyPart>, show: fn(&__RayKey) -> String }\n",
        "impl PartialEq for __RayKey { fn eq(&self, o: &Self) -> bool { self.rank == o.rank && self.fields == o.fields } }\n",
        "impl Eq for __RayKey {}\n",
        "impl std::hash::Hash for __RayKey { fn hash<H: std::hash::Hasher>(&self, h: &mut H) { self.rank.hash(h); self.fields.hash(h); } }\n",
        "impl PartialOrd for __RayKey { fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(o)) } }\n",
        "impl Ord for __RayKey { fn cmp(&self, o: &Self) -> std::cmp::Ordering { self.rank.cmp(&o.rank).then_with(|| self.fields.cmp(&o.fields)) } }\n",
        "impl RayShow for __RayKey { fn ray_show(&self) -> String { (self.show)(self) } }\n",
        "impl __RayKeyPart { fn __to_send(&self) -> __RaySend { match self { __RayKeyPart::I(x) => __RaySend::I(*x), __RayKeyPart::S(x) => __RaySend::S(std::sync::Arc::<str>::from(&**x)), __RayKeyPart::C(x) => __RaySend::C(*x), __RayKeyPart::B(x) => __RaySend::B(*x), __RayKeyPart::By(x) => __RaySend::By(std::sync::Arc::<[u8]>::from(&**x)), __RayKeyPart::K(x) => (**x).clone().__to_send() } }\n",
        "  fn __from_send(s: __RaySend) -> Self { match s { __RaySend::I(x) => __RayKeyPart::I(x), __RaySend::S(x) => __RayKeyPart::S(Rc::<str>::from(&*x)), __RaySend::C(x) => __RayKeyPart::C(x), __RaySend::B(x) => __RayKeyPart::B(x), __RaySend::By(x) => __RayKeyPart::By(Rc::<[u8]>::from(&*x)), other => __RayKeyPart::K(Box::new(__RayKey::__from_send(other))) } } }\n",
        "impl __RaySendConv for __RayKey { fn __to_send(self) -> __RaySend { __RaySend::K(self.rank, self.show, self.fields.iter().map(|p| p.__to_send()).collect()) }\n",
        "  fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::K(rank, show, fields) => __RayKey { rank, show, fields: fields.into_iter().map(__RayKeyPart::__from_send).collect() }, _ => unreachable!() } } }\n",
        "trait __RayKeyed: Sized + __RayKeyField { type Key: Clone + std::hash::Hash + Eq + Ord + RayShow + __RaySendConv + 'static; fn __key(&self) -> Self::Key; fn __unkey(k: &Self::Key) -> Self; }\n",
        "trait __RayKeyField: Sized { fn __part(&self) -> __RayKeyPart; fn __unpart(p: &__RayKeyPart) -> Self; }\n",
        "impl __RayKeyed for i64 { type Key = i64; fn __key(&self) -> i64 { *self } fn __unkey(k: &i64) -> i64 { *k } }\n",
        "impl __RayKeyed for char { type Key = char; fn __key(&self) -> char { *self } fn __unkey(k: &char) -> char { *k } }\n",
        "impl __RayKeyed for bool { type Key = bool; fn __key(&self) -> bool { *self } fn __unkey(k: &bool) -> bool { *k } }\n",
        "impl __RayKeyed for Rc<str> { type Key = Rc<str>; fn __key(&self) -> Rc<str> { self.clone() } fn __unkey(k: &Rc<str>) -> Rc<str> { k.clone() } }\n",
        "impl __RayKeyed for Rc<[u8]> { type Key = Rc<[u8]>; fn __key(&self) -> Rc<[u8]> { self.clone() } fn __unkey(k: &Rc<[u8]>) -> Rc<[u8]> { k.clone() } }\n",
        "impl __RayKeyField for i64 { fn __part(&self) -> __RayKeyPart { __RayKeyPart::I(*self) } fn __unpart(p: &__RayKeyPart) -> Self { match p { __RayKeyPart::I(x) => *x, _ => unreachable!() } } }\n",
        "impl __RayKeyField for char { fn __part(&self) -> __RayKeyPart { __RayKeyPart::C(*self) } fn __unpart(p: &__RayKeyPart) -> Self { match p { __RayKeyPart::C(x) => *x, _ => unreachable!() } } }\n",
        "impl __RayKeyField for bool { fn __part(&self) -> __RayKeyPart { __RayKeyPart::B(*self) } fn __unpart(p: &__RayKeyPart) -> Self { match p { __RayKeyPart::B(x) => *x, _ => unreachable!() } } }\n",
        "impl __RayKeyField for Rc<str> { fn __part(&self) -> __RayKeyPart { __RayKeyPart::S(self.clone()) } fn __unpart(p: &__RayKeyPart) -> Self { match p { __RayKeyPart::S(x) => x.clone(), _ => unreachable!() } } }\n",
        "impl __RayKeyField for Rc<[u8]> { fn __part(&self) -> __RayKeyPart { __RayKeyPart::By(self.clone()) } fn __unpart(p: &__RayKeyPart) -> Self { match p { __RayKeyPart::By(x) => x.clone(), _ => unreachable!() } } }\n",
        // M462: `Option` de una clave. `None` (rank 0) va antes que `Some` (rank 1), como en la VM.
        "fn __ray_key_show_opt<T: __RayKeyed + RayShow + 'static>(k: &__RayKey) -> String { <Option<T> as __RayKeyed>::__unkey(k).ray_show() }\n",
        "impl<T: __RayKeyed + RayShow + 'static> __RayKeyed for Option<T> { type Key = __RayKey; fn __key(&self) -> __RayKey { match self { None => __RayKey { rank: 0, fields: vec![], show: __ray_key_show_opt::<T> }, Some(x) => __RayKey { rank: 1, fields: vec![x.__part()], show: __ray_key_show_opt::<T> } } } fn __unkey(k: &__RayKey) -> Self { if k.rank == 0 { None } else { Some(T::__unpart(&k.fields[0])) } } }\n",
        "impl<T: __RayKeyed + RayShow + 'static> __RayKeyField for Option<T> { fn __part(&self) -> __RayKeyPart { __RayKeyPart::K(Box::new(__RayKeyed::__key(self))) } fn __unpart(p: &__RayKeyPart) -> Self { match p { __RayKeyPart::K(k) => <Self as __RayKeyed>::__unkey(k), _ => unreachable!() } } }\n",
        "fn __ray_keys_of<T: __RayKeyed, V>(m: &Rc<std::cell::RefCell<__RayMap<T::Key, V>>>) -> Rc<std::cell::RefCell<Vec<T>>> {\n",
        "    let b = m.borrow(); let mut ks: Vec<&T::Key> = b.keys().collect(); ks.sort();\n",
        "    Rc::new(std::cell::RefCell::new(ks.into_iter().map(T::__unkey).collect()))\n}\n",
        "fn __ray_pairs_of<T: __RayKeyed, V: Clone>(m: &Rc<std::cell::RefCell<__RayMap<T::Key, V>>>) -> Vec<(T, V)> {\n",
        "    let b = m.borrow(); let mut ks: Vec<&T::Key> = b.keys().collect(); ks.sort();\n",
        "    ks.into_iter().map(|k| (T::__unkey(k), b[k].clone())).collect()\n}\n",
    ));
    // M462: tuplas de claves (2 a 8 elementos, como los impls de `__RaySendConv`): una clave
    // compuesta con un campo por elemento, en orden.
    for arity in 2..=8usize {
        let names: Vec<String> = (0..arity).map(|i| format!("__T{i}")).collect();
        let gens: Vec<String> = names.iter().map(|n| format!("{n}: __RayKeyed + RayShow + 'static")).collect();
        let (gens, tys, turbo) = (gens.join(", "), format!("({},)", names.join(", ")), names.join(", "));
        let parts: Vec<String> = (0..arity).map(|i| format!("self.{i}.__part()")).collect();
        let unparts: Vec<String> = names.iter().enumerate().map(|(i, n)| format!("{n}::__unpart(&k.fields[{i}])")).collect();
        writeln!(out, "fn __ray_key_show_t{arity}<{gens}>(k: &__RayKey) -> String {{ <{tys} as __RayKeyed>::__unkey(k).ray_show() }}").unwrap();
        writeln!(
            out,
            "impl<{gens}> __RayKeyed for {tys} {{ type Key = __RayKey; fn __key(&self) -> __RayKey {{ __RayKey {{ rank: 0, fields: vec![{}], show: __ray_key_show_t{arity}::<{turbo}> }} }} fn __unkey(k: &__RayKey) -> Self {{ ({},) }} }}",
            parts.join(", "), unparts.join(", ")
        ).unwrap();
        writeln!(
            out,
            "impl<{gens}> __RayKeyField for {tys} {{ fn __part(&self) -> __RayKeyPart {{ __RayKeyPart::K(Box::new(__RayKeyed::__key(self))) }} fn __unpart(p: &__RayKeyPart) -> Self {{ match p {{ __RayKeyPart::K(k) => <Self as __RayKeyed>::__unkey(k), _ => unreachable!() }} }} }}"
        ).unwrap();
    }
    // M313: Map en la conversión Send por trait (ver `__RaySendConv`).
    out.push_str("impl<K: __RaySendConv + Clone + std::hash::Hash + Eq, V: __RaySendConv + Clone> __RaySendConv for Rc<std::cell::RefCell<__RayMap<K, V>>> { fn __to_send(self) -> __RaySend { __RaySend::M(self.borrow().iter().map(|(__k, __v)| (__k.clone().__to_send(), __v.clone().__to_send())).collect()) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::M(__sm) => Rc::new(std::cell::RefCell::new(__sm.into_iter().map(|(__k, __v)| (K::__from_send(__k), V::__from_send(__v))).collect::<__RayMap<_, _>>())), _ => unreachable!() } } }\n");
    out.push_str("fn __ray_sort<T: Ord + Clone>(a: &Rc<std::cell::RefCell<Vec<T>>>) -> Rc<std::cell::RefCell<Vec<T>>> {\n");
    out.push_str("    let mut v = a.borrow().clone(); v.sort(); Rc::new(std::cell::RefCell::new(v))\n}\n");
    // M280: `sort` sobre un `[T]` genérico ordena con el diccionario `less` del bound `T: Ord` (estable,
    // como el merge del prelude): sin exigir `Ord` de Rust a `T`, que f64 no cumple.
    // PERFORMANCE §35: el cuerpo del `sort_by` del prelude, en Rust — el MISMO merge ascendente
    // (anchos 1, 2, 4…; en cada mezcla se pregunta `less(derecha, izquierda)`), así que el orden
    // de las comparaciones y el resultado son los de la VM con CUALQUIER comparador, también uno
    // que no sea un orden estricto. Espejo de `__ray_sort_float`.
    out.push_str("#[allow(dead_code)] fn __ray_merge_sort_by<T: Clone>(a: &Rc<std::cell::RefCell<Vec<T>>>, less: &Rc<dyn Fn(T, T) -> bool>) -> Rc<std::cell::RefCell<Vec<T>>> {\n");
    out.push_str("    let mut src: Vec<T> = a.borrow().clone(); let n = src.len(); let mut width = 1;\n");
    out.push_str("    while width < n {\n        let mut dst: Vec<T> = Vec::with_capacity(n); let mut lo = 0;\n");
    out.push_str("        while lo < n {\n            let mid = (lo + width).min(n); let hi = (lo + 2 * width).min(n);\n            let (mut p, mut q) = (lo, mid);\n");
    out.push_str("            while p < mid || q < hi {\n                if p >= mid { dst.push(src[q].clone()); q += 1; }\n                else if q >= hi { dst.push(src[p].clone()); p += 1; }\n");
    out.push_str("                else if less(src[q].clone(), src[p].clone()) { dst.push(src[q].clone()); q += 1; }\n                else { dst.push(src[p].clone()); p += 1; }\n            }\n            lo += 2 * width;\n        }\n");
    out.push_str("        src = dst; width *= 2;\n    }\n    Rc::new(std::cell::RefCell::new(src))\n}\n");
    out.push_str("fn __ray_sort_by<T: Clone>(a: &Rc<std::cell::RefCell<Vec<T>>>, less: &Rc<dyn Fn(T, T) -> bool>) -> Rc<std::cell::RefCell<Vec<T>>> {\n");
    out.push_str("    let mut v = a.borrow().clone(); v.sort_by(|x, y| if less(x.clone(), y.clone()) { std::cmp::Ordering::Less } else if less(y.clone(), x.clone()) { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }); Rc::new(std::cell::RefCell::new(v))\n}\n");
    // SN1 (bench sortnums): la forma FUSIONADA __sort_prim (solo primitivos: int/string/char, lo
    // garantiza el checker) ordena INESTABLE — para primitivos es observacionalmente idéntico y evita
    // el buffer n/2 del sort estable (4 MB en 1M de ints). Los tipos de usuario siguen en __ray_sort.
    out.push_str("fn __ray_sort_unstable<T: Ord + Clone>(a: &Rc<std::cell::RefCell<Vec<T>>>) -> Rc<std::cell::RefCell<Vec<T>>> {\n");
    out.push_str("    let mut v = a.borrow().clone(); v.sort_unstable(); Rc::new(std::cell::RefCell::new(v))\n}\n");
    // IDEAS §63: `sort([float])` — f64 no es `Ord` en Rust, así que __ray_sort no compila. La VM lo
    // enruta por el merge sort del prelude (NaN queda fuera de __sort_prim a propósito): aquí se
    // replica EXACTAMENTE ese merge bottom-up estable comparando con `<` — paridad byte-idéntica
    // incluso con NaN, cosa que `total_cmp`/`sort_by` con orden no-total no garantizarían.
    // M216: fs.make_temp_dir(prefix) — `<temp>/<prefix><pid>_<n>`, único por proceso y llamada.
    out.push_str(concat!(
        // M354 (rayauth R33): creación EXCLUSIVA (create_dir) + sal, reintentando si el nombre existe —
        // misma forma `<prefix><pid>_<n>_<sal>` que la VM.
        "fn __ray_make_temp_dir(prefix: &str) -> Result<Rc<str>, Rc<str>> {\n",
        "    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n",
        "    let clean: String = prefix.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.').collect();\n",
        "    for _ in 0..64 {\n",
        "        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);\n",
        "        let salt = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) ^ (n as u32).wrapping_mul(0x9E3779B9);\n",
        "        let dir = std::env::temp_dir().components().collect::<std::path::PathBuf>().join(format!(\"{clean}{}_{n}_{salt:08x}\", std::process::id()));\n",
        "        match std::fs::create_dir(&dir) { Ok(()) => return Ok(Rc::<str>::from(dir.to_string_lossy().as_ref())), Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue, Err(e) => return Err(Rc::<str>::from(e.to_string().as_str())) }\n",
        "    }\n",
        "    Err(Rc::<str>::from(\"make_temp_dir: could not find a free name after 64 attempts\"))\n}\n",
    ));
    out.push_str("fn __ray_sort_float(a: &Rc<std::cell::RefCell<Vec<f64>>>) -> Rc<std::cell::RefCell<Vec<f64>>> {\n");
    out.push_str("    let mut src = a.borrow().clone(); let n = src.len(); let mut width = 1;\n");
    out.push_str("    while width < n {\n");
    out.push_str("        let mut dst = Vec::with_capacity(n); let mut lo = 0;\n");
    out.push_str("        while lo < n {\n");
    out.push_str("            let mid = (lo + width).min(n); let hi = (lo + 2 * width).min(n);\n");
    out.push_str("            let (mut p, mut q) = (lo, mid);\n");
    out.push_str("            while p < mid || q < hi {\n");
    out.push_str("                if p >= mid { dst.push(src[q]); q += 1; }\n");
    out.push_str("                else if q >= hi { dst.push(src[p]); p += 1; }\n");
    out.push_str("                else if src[q] < src[p] { dst.push(src[q]); q += 1; }\n");
    out.push_str("                else { dst.push(src[p]); p += 1; }\n");
    out.push_str("            }\n");
    out.push_str("            lo += 2 * width;\n");
    out.push_str("        }\n");
    out.push_str("        src = dst; width *= 2;\n");
    out.push_str("    }\n");
    out.push_str("    Rc::new(std::cell::RefCell::new(src))\n}\n");
    // keys()/values() ORDENADAS por clave (determinista, como la VM). values() en el orden de keys().
    out.push_str("fn __ray_keys<K: Ord + Clone, V>(m: &Rc<std::cell::RefCell<__RayMap<K, V>>>) -> Rc<std::cell::RefCell<Vec<K>>> {\n");
    out.push_str("    let b = m.borrow(); let mut ks: Vec<K> = b.keys().cloned().collect(); ks.sort();\n");
    out.push_str("    Rc::new(std::cell::RefCell::new(ks))\n}\n");
    out.push_str("fn __ray_values<K: Ord + Clone + std::hash::Hash + Eq, V: Clone>(m: &Rc<std::cell::RefCell<__RayMap<K, V>>>) -> Rc<std::cell::RefCell<Vec<V>>> {\n");
    out.push_str("    let b = m.borrow(); let mut ks: Vec<K> = b.keys().cloned().collect(); ks.sort();\n");
    out.push_str("    let vs: Vec<V> = ks.iter().map(|k| b[k].clone()).collect(); Rc::new(std::cell::RefCell::new(vs))\n}\n");
    // for (k, v) in Map: pares ORDENADOS por clave (como la VM). Materializa un Vec (suelta el borrow)
    // antes del cuerpo, que podría mutar el Map.
    out.push_str("fn __ray_pairs<K: Ord + Clone + std::hash::Hash + Eq, V: Clone>(m: &Rc<std::cell::RefCell<__RayMap<K, V>>>) -> Vec<(K, V)> {\n");
    out.push_str("    let b = m.borrow(); let mut ks: Vec<K> = b.keys().cloned().collect(); ks.sort();\n");
    out.push_str("    ks.into_iter().map(|k| { let v = b[&k].clone(); (k, v) }).collect()\n}\n");
    // RayShow: el `Show` de raylang como trait propio (Display no sirve: los structs son Rc<RefCell<..>>,
    // y RefCell no es Display; además un bound genérico `T: Display` fallaría). Impl para todo tipo; los
    // structs/enums de usuario reciben su impl generado (recursivo).
    out.push_str("trait RayShow { fn ray_show(&self) -> String; }\n");
    for (ty, body) in [
        ("i64", "self.to_string()"),
        ("f64", "self.to_string()"),
        ("bool", "self.to_string()"),
        ("char", "self.to_string()"),
        ("()", "\"()\".to_string()"),
        ("Rc<str>", "self.to_string()"),
        // M120: los enteros sin signo (u8/u32/u64) también se imprimen — el harness diferencial
        // cazó que `print(x: u8)` compilaba en la VM y moría con E0599 en el cargo del usuario.
        ("u8", "self.to_string()"),
        ("u32", "self.to_string()"),
        ("u64", "self.to_string()"),
    ] {
        writeln!(out, "impl RayShow for {} {{ fn ray_show(&self) -> String {{ {} }} }}", ty, body).unwrap();
    }
    out.push_str("impl<T: RayShow> RayShow for Rc<std::cell::RefCell<Vec<T>>> { fn ray_show(&self) -> String { format!(\"[{}]\", self.borrow().iter().map(|__e| __e.ray_show()).collect::<Vec<_>>().join(\", \")) } }\n");
    // Map: `Map{k: v, …}` con los pares (renderizados) ordenados como cadena, como el Display del
    // runtime (`Value::Map`): determinista pese al HashMap. `print(map)` directo lo veta el checker,
    // pero un struct/enum que CONTENGA un Map (p. ej. `Json.JObject`) sí se renderiza recursivamente.
    out.push_str("impl<K: RayShow + std::hash::Hash + Eq, V: RayShow> RayShow for Rc<std::cell::RefCell<__RayMap<K, V>>> { fn ray_show(&self) -> String { let __rt_m = self.borrow(); let mut __parts: Vec<String> = __rt_m.iter().map(|(__k, __rt_v)| format!(\"{}: {}\", __k.ray_show(), __rt_v.ray_show())).collect(); __parts.sort(); format!(\"Map{{{}}}\", __parts.join(\", \")) } }\n");
    out.push_str("impl<T: RayShow> RayShow for Option<T> { fn ray_show(&self) -> String { match self { Some(__rt_v) => format!(\"Option.Some({})\", __rt_v.ray_show()), None => \"Option.None\".to_string() } } }\n");
    out.push_str("impl<T: RayShow, E: RayShow> RayShow for Result<T, E> { fn ray_show(&self) -> String { match self { Ok(__rt_v) => format!(\"Result.Ok({})\", __rt_v.ray_show()), Err(__e) => format!(\"Result.Err({})\", __e.ray_show()) } } }\n");
    // Tuplas (2 a 12 elementos, el máximo de los traits de tupla de Rust): `(a, b)`. `print` de una
    // tupla baja a su diccionario `Show`; esto satisface el bound `T: RayShow` de un `Iter<(k, v)>`
    // y de un `Option<(…)>` (raymcp #218: con 4 elementos `is_none()` no compilaba).
    for n in 2..=12usize {
        let tps: Vec<String> = (0..n).map(|i| format!("A{i}")).collect();
        let bounds: Vec<String> = tps.iter().map(|t| format!("{t}: RayShow")).collect();
        let holes = vec!["{}"; n].join(", ");
        let shows: Vec<String> = (0..n).map(|i| format!("self.{i}.ray_show()")).collect();
        writeln!(
            out,
            "impl<{}> RayShow for ({},) {{ fn ray_show(&self) -> String {{ format!(\"({})\", {}) }} }}",
            bounds.join(", "),
            tps.join(", "),
            holes,
            shows.join(", ")
        )
        .unwrap();
    }
    // bytes → hex minúsculas sin separador ({:02x} por octeto), como la VM (bytes_to_hex).
    out.push_str("impl RayShow for Rc<[u8]> { fn ray_show(&self) -> String { let mut __rt_s = String::with_capacity(self.len() * 2); for __rt_b in self.iter() { __rt_s.push_str(&format!(\"{:02x}\", __rt_b)); } __rt_s } }\n\n");
}

pub(super) fn emit_runtime_features(out: &mut String, t: &mut Transpiler) {
    // TLS reusa el registro de handles + `TcpStream` (accept/upgrade parten de un handle TCP) →
    // implica net. La normalización va ANTES que nada: el ctx de fibras (justo debajo) elige sus
    // campos por estas flags, y con la implicación tardía un programa solo-TLS emitía un ctx sin
    // `socks`/`rd_to` que el close sí referenciaba (E0609, cazado por build_native_tls_connection).
    if t.needs_rt_tls {
        t.needs_net = true;
    }
    // M232: regex.onig — misma tabla de handles que la VM (ray_runtime::regex::onig).
    if t.needs_rt_regex {
        out.push_str("fn __ray_onig_compile(pat: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n");
        out.push_str("    let v: Vec<Rc<str>> = match ray_runtime::regex::onig::compile(pat) { Ok((id, names)) => { let mut v = vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string().as_str())]; v.extend(names.iter().map(|n| Rc::<str>::from(n.as_str()))); v } Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] };\n");
        out.push_str("    Rc::new(std::cell::RefCell::new(v))\n}\n");
        out.push_str("fn __ray_onig_search(id: i64, text: &str, from: i64, anchored: bool) -> Rc<std::cell::RefCell<Vec<i64>>> {\n");
        out.push_str("    Rc::new(std::cell::RefCell::new(match ray_runtime::regex::onig::search(id, text, from, anchored) { Ok(Some(s)) => s, Ok(None) => Vec::new(), Err(_) => vec![-1] }))\n}\n");
    }
    // M131: normalización Unicode — mismo código que la VM (ray_runtime::unicode). El Err (forma
    // desconocida; imposible desde los wrappers de std/text) aborta byte-idéntico a la VM.
    if t.needs_rt_unicode {
        out.push_str("fn __ray_unicode_normalize(s: &str, form: &str) -> Rc<str> { match ray_runtime::unicode::normalize(s, form) { Ok(o) => Rc::<str>::from(o), Err(e) => __ray_rt_err(&e) } }\n");
    }
    // F2 (--fibers): el CONTEXTO POR-TAREA que en el modelo de hilos eran thread-locals
    // (cancelación, pila de scopes, profundidad de try_call, caché de sockets y sus timeouts).
    // Con fibras que pueden reanudarse en otro worker, ese estado viaja EN LA FIBRA: vive en el
    // slot fiber-local de ray_runtime::fibers (Box<dyn Any> por Task); el hilo `main` — que no es
    // una fibra — cae al thread-local de respaldo. Los campos se recortan a lo que el programa usa.
    if t.fibers {
        let mut fields = String::from(" in_try: u32,");
        let mut init = String::from(" in_try: 0,");
        if t.needs_concurrency {
            // M319: `parked` = la lista de esperas en la que esta tarea está aparcada (compartida con
            // su __RayTask, para que `cancel_task` la despierte al cancelarla).
            // `sleep_wl` = la lista en la que la tarea duerme (`__ray_sleep`), creada la primera vez.
            fields.push_str(" cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>, parked: Option<__RayParked>, sleep_wl: Option<ray_runtime::fibers::WaitList>, scopes: Vec<Vec<std::boxed::Box<dyn __RayScopeChild>>>,");
            init.push_str(" cancel: None, parked: None, sleep_wl: None, scopes: Vec::new(),");
        }
        if t.needs_net {
            fields.push_str(" socks: std::collections::HashMap<i64, std::sync::Arc<std::net::TcpStream>>,");
            init.push_str(" socks: std::collections::HashMap::new(),");
        }
        if t.needs_rt_tls {
            // F4: la caché TLS también viaja con la fibra (mismo motivo que socks: una entrada en
            // el thread-local de un worker ajeno retendría la sesión viva tras el close), y el
            // búfer de lectura TLS es del ctx — se SACA con mem::take antes de leer (la lectura
            // TLS aparca dentro; el préstamo de __RAY_RDBUF no puede cruzar la cesión).
            fields.push_str(" tls: std::collections::HashMap<i64, Option<std::sync::Arc<std::sync::Mutex<ray_runtime::tls::TlsStream>>>>, tls_buf: Vec<u8>,");
            init.push_str(" tls: std::collections::HashMap::new(), tls_buf: Vec::new(),");
        }
        write!(out, "struct __FiberCtx {{{fields} }}\n").unwrap();
        write!(out, "fn __ray_ctx_new() -> __FiberCtx {{ __FiberCtx {{{init} }} }}\n").unwrap();
        out.push_str(concat!(
            "thread_local! { static __RAY_MAIN_CTX: std::cell::RefCell<__FiberCtx> = std::cell::RefCell::new(__ray_ctx_new()); }\n",
            // CONTRATO (de fibers::with_local): `f` no aparca la fibra ni anida otro __ray_ctx —
            // los accesos son hojas (leer un flag, push/pop, tocar un HashMap).
            "fn __ray_ctx<R>(f: impl FnOnce(&mut __FiberCtx) -> R) -> R {\n",
            "    let mut f = Some(f);\n",
            "    if let Some(r) = ray_runtime::fibers::with_local(|slot| {\n",
            "        if slot.is_none() { *slot = Some(std::boxed::Box::new(__ray_ctx_new())); }\n",
            "        (f.take().unwrap())(slot.as_mut().unwrap().downcast_mut::<__FiberCtx>().expect(\"fiber slot holds __FiberCtx\"))\n",
            "    }) { return r; }\n",
            "    __RAY_MAIN_CTX.with(|c| (f.take().unwrap())(&mut c.borrow_mut()))\n",
            "}\n",
        ));
    }
    // Registro global de handles de archivo (M11.8), solo si el programa los usa. Rust permite items
    // top-level en cualquier orden, así que va al final. Espejo del `FileRegistry` de la VM: un contador +
    // mapa handle→archivo tras un Mutex/OnceLock; los mensajes de error son byte-idénticos a la VM.
    // Registro de handles (M11.8): compartido por archivos y sockets. Se emite si el programa usa cualquiera.
    if t.needs_handles
        || t.needs_net
        || t.needs_rt_sqlite
        || t.needs_rt_process
        || t.needs_rt_watch
        || t.needs_rt_ui
    {
        // Variantes con-crate del registro, añadidas solo si el programa usa el subsistema: `Tls` (conexión
        // TLS bloqueante tras `Arc<Mutex>` propio → el I/O no retiene el lock global) y `Sqlite` (conexión
        // rusqlite; I/O local → se opera reteniendo el lock global, como la VM).
        let tls_variant = if t.needs_rt_tls {
            ", Tls(std::sync::Arc<std::sync::Mutex<ray_runtime::tls::TlsStream>>)"
        } else {
            ""
        };
        let sqlite_variant = if t.needs_rt_sqlite { ", Sqlite(Option<ray_runtime::sqlite::Conn>)" } else { "" };
        // M100 v2: los handles del streaming de procesos — el pipe de lectura (Arc: se clona para
        // leer FUERA del lock, como Tcp) y el Child (vive aquí, no un pid crudo: try_wait que
        // cosecha lo elimina bajo el lock → kill posterior es no-op, jamás a un pid reusado).
        let process_variant = if t.needs_rt_process {
            ", Pipe(std::sync::Arc<std::fs::File>), PipeW(std::sync::Arc<std::fs::File>), Child(ray_runtime::process::ChildProc), Pty(ray_runtime::process::Pty)"
        } else {
            ""
        };
        // M115.4: watch de fs vivo (su Drop detiene los hilos de notify; close(h) basta).
        let watch_variant = if t.needs_rt_watch { ", Watch(ray_runtime::watch::FsWatcher)" } else { "" };
        // M146: una ventana de std/ui — el id ES el del registro (ray_runtime la mapea por él);
        // el cierre real lo hace __ray_close (despacho asíncrono al hilo principal).
        let ui_variant = if t.needs_rt_ui { ", Window(i64)" } else { "" };
        writeln!(
            out,
            "enum __RayHandle {{ Reader(std::io::BufReader<std::fs::File>), Writer(std::fs::File), Tcp(std::sync::Arc<std::net::TcpStream>), Listener(std::net::TcpListener), Udp(std::net::UdpSocket){tls_variant}{sqlite_variant}{process_variant}{watch_variant}{ui_variant} }}"
        )
        .unwrap();
        out.push_str(concat!(
            // M296: dominios de handles — el mapa consulta el dominio del actor en curso; un handle de
            // otro dominio se comporta como cerrado (mismo contrato que la VM, `builtins::OpenHandles`).
            "#[derive(Default)] struct __RayOpen(__RayMap<i64, (u64, __RayHandle)>);\n",
            "impl __RayOpen {\n",
            "    fn get(&self, h: &i64) -> Option<&__RayHandle> { let d = __ray_domain(); self.0.get(h).filter(|(o, _)| *o == d).map(|(_, v)| v) }\n",
            "    fn get_mut(&mut self, h: &i64) -> Option<&mut __RayHandle> { let d = __ray_domain(); self.0.get_mut(h).filter(|(o, _)| *o == d).map(|(_, v)| v) }\n",
            "    fn insert(&mut self, h: i64, v: __RayHandle) -> Option<__RayHandle> { self.0.insert(h, (__ray_domain(), v)).map(|(_, o)| o) }\n",
            "    fn remove(&mut self, h: &i64) -> Option<__RayHandle> { if self.get(h).is_none() { return None; } self.0.remove(h).map(|(_, v)| v) }\n",
            "    fn contains_key(&self, h: &i64) -> bool { self.get(h).is_some() }\n",
            "}\n",
            "struct __RayReg { next: i64, open: __RayOpen }\n",
            "fn __ray_reg() -> &'static std::sync::Mutex<__RayReg> {\n",
            "    static R: std::sync::OnceLock<std::sync::Mutex<__RayReg>> = std::sync::OnceLock::new();\n",
            "    R.get_or_init(|| std::sync::Mutex::new(__RayReg { next: 1, open: __RayOpen::default() }))\n}\n",
            "fn __ray_reg_insert(h: __RayHandle) -> i64 { let mut reg = __ray_reg().lock().unwrap(); let id = reg.next; reg.next += 1; reg.open.insert(id, h); id }\n",
            // M182: el "fd" por el que aparca el reactor de fibras — el descriptor en unix y el
            // SOCKET (truncado a i32, valores pequeños) en Windows, donde el reactor es WSAPoll.
            "#[cfg(unix)] #[allow(dead_code)] fn __ray_fd<T: std::os::fd::AsRawFd>(s: &T) -> i32 { s.as_raw_fd() }\n",
            "#[cfg(windows)] #[allow(dead_code)] fn __ray_fd<T: std::os::windows::io::AsRawSocket>(s: &T) -> i32 { s.as_raw_socket() as i32 }\n",
        ));
        // M96c/M96g: `close` corre en el mismo hilo dueño de la conexión (fin de `handle_http`) →
        // borra también la(s) entrada(s) de ESE hilo en las cachés de socket/TLS, para que un
        // worker del pool reusado miles de veces (M96) no acumule handles muertos indefinidamente.
        let sock_evict = if t.needs_net && t.fibers {
            // F2: evict del ctx de ESTA fibra (la dueña de la conexión) + poke al reactor — si otra
            // fibra estuviera aparcada en el fd (el caso real: el accept sobre el listener cerrado
            // en el apagado), el re-registro del siguiente ciclo lo devuelve como error/listo.
            // M401 (raygate #175): poke DIRIGIDO al fd que se cierra — solo despierta a los reactores
            // con fibras aparcadas en él (ninguno, en el caso normal). Un archivo no se arma en el
            // poller: sin poke. Otro handle con fd (proceso, watch): poke global, como antes.
            "{ __ray_ctx(|c| { c.socks.remove(&h); }); __ray_rd_to_clear(h); __ray_wr_to_clear(h); }; match &__e { Some(__RayHandle::Tcp(s)) => ray_runtime::fibers::poke_fd(__ray_fd(&**s)), Some(__RayHandle::Listener(l)) => ray_runtime::fibers::poke_fd(__ray_fd(l)), Some(__RayHandle::Udp(u)) => ray_runtime::fibers::poke_fd(__ray_fd(u)), Some(__RayHandle::Reader(_)) | Some(__RayHandle::Writer(_)) | None => {}, _ => ray_runtime::fibers::poke() } "
        } else if t.needs_net {
            "__RAY_SOCK_CACHE.with(|c| { c.borrow_mut().remove(&h); }); "
        } else {
            ""
        };
        let tls_evict = if t.needs_rt_tls && t.fibers {
            "__ray_ctx(|c| { c.tls.remove(&h); }); "
        } else if t.needs_rt_tls {
            "__RAY_TLS_CACHE.with(|c| { c.borrow_mut().remove(&h); }); "
        } else {
            ""
        };
        // IDEAS §64: si el handle era un socket TCP, `shutdown(Both)` tras sacarlo del registro —
        // otra fibra puede retener su propio Arc del stream (clonado en su ctx o vivo dentro de un
        // read aparcado), y sin el shutdown el close era un no-op silencioso: ni FIN al peer ni
        // despertar del lector. Con él, el fd queda legible (EOF) → el reactor despierta al lector,
        // que re-verifica el registro y devuelve Err("invalid handle: h"), como la VM. Las entradas
        // viejas en cachés de OTRAS fibras quedan inertes (los ids nunca se reasignan).
        // M146: cerrar el handle de una ventana cierra la VENTANA (despacho asíncrono al hilo
        // principal dentro de close_window — este close puede correr en cualquier hilo).
        let ui_close = if t.needs_rt_ui {
            // ray-surf #550: cerrar una ventana suelta también los handles de sus vistas.
            "if let Some(__RayHandle::Window(w)) = &__e { for __v in ray_runtime::ui::views_of(*w) { __ray_reg().lock().unwrap().open.remove(&__v); } ray_runtime::ui::close_window(*w); } "
        } else {
            ""
        };
        // ray-daw #441: cerrar un pipe de lectura (el stdout de un hijo, una entrada de audio o
        // MIDI, una vigilancia) en el que otra fibra está aparcada. El fd se cierra PRIMERO (el
        // `drop` del handle) y después se avisa a los reactores: al re-armar, el fd muerto vuelve
        // como error y el lector despierta a `invalid handle`. Sin esto, un programa sin red no
        // avisaba a nadie y un lector sin datos se quedaba aparcado para siempre.
        let pipe_poke = if t.needs_rt_process && t.fibers {
            // Dirigido (M401): solo despierta al reactor que tiene una fibra aparcada en ese fd. En
            // Windows un pipe no pasa por el poller: quien lee lo sondea y ve el cierre solo.
            "#[cfg(unix)] let __pfd = if let Some(__RayHandle::Pipe(f)) = &__e { Some(std::os::fd::AsRawFd::as_raw_fd(&**f)) } else { None }; drop(__e); #[cfg(unix)] if let Some(fd) = __pfd { ray_runtime::fibers::poke_fd(fd); } "
        } else {
            ""
        };
        write!(out, "fn __ray_close(h: i64) -> i64 {{ let __e = __ray_reg().lock().unwrap().open.remove(&h); if let Some(__RayHandle::Tcp(s)) = &__e {{ let _ = s.shutdown(std::net::Shutdown::Both); }} {ui_close}{sock_evict}{tls_evict}{pipe_poke}0 }}\n").unwrap();
    }
    // Ops de archivo (open/read_line/write) — solo si se usan handles de archivo.
    if t.needs_handles {
        out.push_str(concat!(
            "fn __ray_open(path: &str, mode: &str) -> Result<i64, Rc<str>> {\n",
            "    let h = match mode {\n",
            "        \"r\" => std::fs::File::open(path).map(|f| __RayHandle::Reader(std::io::BufReader::new(f))),\n",
            "        \"w\" => std::fs::File::create(path).map(__RayHandle::Writer),\n",
            "        \"a\" => std::fs::OpenOptions::new().create(true).append(true).open(path).map(__RayHandle::Writer),\n",
            "        _ => return Err(Rc::<str>::from(format!(\"invalid open mode: '{}' (use \\\"r\\\", \\\"w\\\" or \\\"a\\\")\", mode))),\n",
            "    }.map_err(|e| Rc::<str>::from(e.to_string()))?;\n",
            "    Ok(__ray_reg_insert(h))\n}\n",
            "fn __ray_read_line(h: i64) -> Option<Rc<str>> {\n",
            "    use std::io::BufRead; let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            "        Some(__RayHandle::Reader(r)) => { let mut line = String::new(); match r.read_line(&mut line) {\n",
            "            Ok(0) | Err(_) => None, Ok(_) => Some(Rc::<str>::from(line.trim_end_matches(['\\n', '\\r']))) } }\n",
            "        _ => None } }\n",
            // M113: lectura por trozos + seek (espejo de `builtins::read_bytes_handle`/`seek_handle`;
            // mismos mensajes de error que la VM). `take` + `read_to_end`: memoria = lo leído.
            "fn __ray_read_bytes(h: i64, max: i64) -> Result<Option<Rc<[u8]>>, Rc<str>> {\n",
            "    use std::io::Read; if max <= 0 { return Err(Rc::<str>::from(\"read_bytes expects max > 0\")); }\n",
            "    let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            // M278 (raystream [18]/[19]): antes `Vec::new()` + `read_to_end` (capacidad DOBLADA: 512 KB
            // para 256 KB) y luego `Rc::from(buf)` (otra copia): tres bloques tocados por lectura. Sobre
            // un fichero regular se reserva UNA vez, exacta (`min(max, restante)`), directamente como
            // `Rc<[u8]>`, y se lee sobre ella; solo una lectura corta (fichero truncado entre medias)
            // copia al tamaño real. Tuberías/dispositivos siguen por `take` + `read_to_end`.
            "        Some(__RayHandle::Reader(r)) => {\n",
            "            use std::io::Seek; let exact = r.get_ref().metadata().ok().filter(|m| m.is_file()).and_then(|m| r.stream_position().ok().map(|p| m.len().saturating_sub(p))).map(|rem| rem.min(max as u64) as usize);\n",
            "            match exact { Some(n) if n > 0 => {\n",
            "                let mut buf = Rc::<[u8]>::new_uninit_slice(n);\n",
            "                let dst: &mut [u8] = unsafe { std::slice::from_raw_parts_mut(Rc::get_mut(&mut buf).unwrap().as_mut_ptr() as *mut u8, n) };\n",
            "                let mut off = 0usize;\n",
            "                while off < n { match r.read(&mut dst[off..]) { Ok(0) => break, Ok(k) => off += k, Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}, Err(e) => return Err(Rc::<str>::from(e.to_string())) } }\n",
            "                if off == 0 { Ok(None) } else if off == n { Ok(Some(unsafe { buf.assume_init() })) } else { Ok(Some(Rc::<[u8]>::from(&dst[..off]))) } }\n",
            "            _ => { let mut buf = Vec::new(); match (&mut *r).take(max as u64).read_to_end(&mut buf) {\n",
            "                Ok(0) => Ok(None), Ok(_) => Ok(Some(Rc::<[u8]>::from(buf))), Err(e) => Err(Rc::<str>::from(e.to_string())) } } } }\n",
            "        Some(_) => Err(Rc::<str>::from(\"the handle is not a file open for reading\")),\n",
            "        None => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n",
            "fn __ray_seek(h: i64, pos: i64) -> Result<i64, Rc<str>> {\n",
            "    use std::io::Seek; if pos < 0 { return Err(Rc::<str>::from(\"seek expects pos >= 0\")); }\n",
            "    let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            "        Some(__RayHandle::Reader(r)) => r.seek(std::io::SeekFrom::Start(pos as u64)).map(|p| p as i64).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(__RayHandle::Writer(f)) => f.seek(std::io::SeekFrom::Start(pos as u64)).map(|p| p as i64).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(_) => Err(Rc::<str>::from(\"the handle is not a file\")),\n",
            "        None => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n",
            "fn __ray_write(h: i64, s: &str) -> Result<i64, Rc<str>> {\n",
            "    use std::io::Write; let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            "        Some(__RayHandle::Writer(f)) => f.write_all(s.as_bytes()).map(|_| s.chars().count() as i64).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(__RayHandle::Reader(_)) => Err(Rc::<str>::from(\"the handle is open for reading, not writing\")),\n",
            "        _ => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n",
            // M115.1: gemelo binario de write + fsync (espejo de builtins::write_bytes_handle/
            // sync_handle — mismos mensajes que la VM, paridad byte-idéntica).
            "fn __ray_write_bytes(h: i64, data: &[u8]) -> Result<i64, Rc<str>> {\n",
            "    use std::io::Write; let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            "        Some(__RayHandle::Writer(f)) => f.write_all(data).map(|_| data.len() as i64).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(__RayHandle::Reader(_)) => Err(Rc::<str>::from(\"the handle is open for reading, not writing\")),\n",
            "        Some(_) => Err(Rc::<str>::from(\"the handle is not a file open for writing\")),\n",
            "        None => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n",
            // M307: fdatasync (espejo de builtins::sync_data_handle). M326 (findings #104): en Apple,
            // fsync(2) a secas — la std usa F_FULLFSYNC también en sync_data (espejo de builtins::fsync_data).
            "#[cfg(target_vendor = \"apple\")]\n",
            "fn __ray_fsync_data(f: &std::fs::File) -> std::io::Result<()> { use std::os::unix::io::AsRawFd; unsafe extern \"C\" { fn fsync(fd: i32) -> i32; } if unsafe { fsync(f.as_raw_fd()) } != 0 { return Err(std::io::Error::last_os_error()); } Ok(()) }\n",
            "#[cfg(not(target_vendor = \"apple\"))]\n",
            "fn __ray_fsync_data(f: &std::fs::File) -> std::io::Result<()> { f.sync_data() }\n",
            "fn __ray_sync_data(h: i64) -> Result<i64, Rc<str>> {\n",
            "    let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            "        Some(__RayHandle::Writer(f)) => __ray_fsync_data(f).map(|_| 0i64).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(__RayHandle::Reader(_)) => Err(Rc::<str>::from(\"the handle is open for reading, not writing\")),\n",
            "        Some(_) => Err(Rc::<str>::from(\"the handle is not a file open for writing\")),\n",
            "        None => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n",
            // M115.2: candado consultivo flock (espejo de builtins::try_lock_handle/unlock_handle).
            "fn __ray_try_lock_file(f: &std::fs::File) -> Result<bool, Rc<str>> {\n",
            "    match f.try_lock() { Ok(()) => Ok(true), Err(std::fs::TryLockError::WouldBlock) => Ok(false), Err(std::fs::TryLockError::Error(e)) => Err(Rc::<str>::from(e.to_string())) } }\n",
            "fn __ray_try_lock(h: i64) -> Result<bool, Rc<str>> {\n",
            "    let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            "        Some(__RayHandle::Writer(f)) => __ray_try_lock_file(f),\n",
            "        Some(__RayHandle::Reader(r)) => __ray_try_lock_file(r.get_ref()),\n",
            "        Some(_) => Err(Rc::<str>::from(\"the handle is not a file\")),\n",
            "        None => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n",
            "fn __ray_unlock(h: i64) -> Result<i64, Rc<str>> {\n",
            "    let mut reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get_mut(&h) {\n",
            "        Some(__RayHandle::Writer(f)) => f.unlock().map(|_| 0i64).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(__RayHandle::Reader(r)) => r.get_ref().unlock().map(|_| 0i64).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(_) => Err(Rc::<str>::from(\"the handle is not a file\")),\n",
            "        None => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n",
        ));
        // M392 (raykv #155): con fibras, `fs.sync` (F_FULLFSYNC en APFS, ~4–5 ms) corre en el pool
        // bloqueante sobre un `try_clone` del descriptor (misma open file description → mismo fsync),
        // SIN el candado del registro, y la fibra APARCA: el worker sigue con sus otras fibras en vez
        // de quedarse 5 ms parado por cada petición del actor. `sync_data` (decenas de µs) se queda
        // inline: el salto de hilo costaría más que la llamada.
        out.push_str("fn __ray_sync(h: i64) -> Result<i64, Rc<str>> {\n");
        out.push_str(if t.fibers {
            "    let f = { let reg = __ray_reg().lock().unwrap(); match reg.open.get(&h) {\n        Some(__RayHandle::Writer(f)) => f.try_clone().map_err(|e| Rc::<str>::from(e.to_string()))?,\n        Some(__RayHandle::Reader(_)) => return Err(Rc::<str>::from(\"the handle is open for reading, not writing\")),\n        Some(_) => return Err(Rc::<str>::from(\"the handle is not a file open for writing\")),\n        None => return Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } };\n    ray_runtime::fibers::run_blocking(move || f.sync_all()).map(|_| 0i64).map_err(|e| Rc::<str>::from(e.to_string())) }\n"
        } else {
            "    let mut reg = __ray_reg().lock().unwrap();\n    match reg.open.get_mut(&h) {\n        Some(__RayHandle::Writer(f)) => f.sync_all().map(|_| 0i64).map_err(|e| Rc::<str>::from(e.to_string())),\n        Some(__RayHandle::Reader(_)) => Err(Rc::<str>::from(\"the handle is open for reading, not writing\")),\n        Some(_) => Err(Rc::<str>::from(\"the handle is not a file open for writing\")),\n        None => Err(Rc::<str>::from(format!(\"invalid file handle: {}\", h))) } }\n"
        });
    }
    // M115.3: primitivos de metadatos (stat sin seguir symlinks + chmod). Arreglo etiquetado
    // byte-idéntico a builtins::fs_tagged(FsOp::Stat)/chmod_path — los wrappers fs.stat/fs.chmod
    // se EMITEN (el struct Stat vive en raylang) y llaman aquí.
    if t.needs_fs_meta {
        out.push_str(concat!(
            "fn __ray_tagged(parts: Vec<String>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    Rc::new(std::cell::RefCell::new(parts.into_iter().map(Rc::<str>::from).collect()))\n}\n",
            "fn __ray_stat_prim(path: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    __ray_tagged(match std::fs::symlink_metadata(path) {\n",
            "        Ok(md) => {\n",
            "            let ft = md.file_type();\n",
            "            let kind = if ft.is_symlink() { \"symlink\" } else if ft.is_dir() { \"dir\" } else if ft.is_file() { \"file\" } else { \"other\" };\n",
            "            #[cfg(unix)]\n",
            "            let mode = { use std::os::unix::fs::PermissionsExt; (md.permissions().mode() & 0o7777) as u64 };\n",
            "            #[cfg(not(unix))]\n",
            "            let mode = 0u64;\n",
            "            let mtime = match md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {\n",
            "                Some(d) => d.as_millis().to_string(), None => \"0\".to_string() };\n",
            "            vec![\"ok\".to_string(), kind.to_string(), mode.to_string(), md.len().to_string(), mtime]\n",
            "        }\n",
            "        Err(e) => vec![\"err\".to_string(), e.to_string()],\n",
            "    })\n}\n",
            // M265: la ruta real (byte-idéntico a builtins::fs_tagged(FsOp::RealPath)).
            "fn __ray_real_path_prim(path: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    __ray_tagged(match std::fs::canonicalize(path) {\n",
            "        Ok(p) => { let s = p.to_string_lossy().into_owned(); let s = match s.strip_prefix(r\"\\\\?\\\") { Some(rest) if cfg!(windows) => rest.to_string(), _ => s }; vec![\"ok\".to_string(), s] }\n",
            "        Err(e) => vec![\"err\".to_string(), e.to_string()] })\n}\n",
            "fn __ray_symlink_prim(target: &str, link: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    #[cfg(unix)]\n",
            "    let r = std::os::unix::fs::symlink(target, link);\n",
            "    #[cfg(windows)]\n",
            "    let r = { let target = &target.replace('/', \"\\\\\"); let is_dir = std::path::Path::new(link).parent().map(|d| d.join(target)).filter(|p| p.is_dir()).is_some() || std::path::Path::new(target).is_dir(); if is_dir { std::os::windows::fs::symlink_dir(target, link) } else { std::os::windows::fs::symlink_file(target, link) } };\n",
            "    #[cfg(not(any(unix, windows)))]\n",
            "    let r: std::io::Result<()> = { let _ = (target, link); Err(std::io::Error::other(\"symlink is not supported on this platform\")) };\n",
            "    __ray_tagged(match r { Ok(()) => vec![\"ok\".to_string()], Err(e) => vec![\"err\".to_string(), e.to_string()] })\n}\n",
            // rayzip #195/#194: byte-idénticos a builtins::fs_tagged(ReadLink/SetMtime).
            "fn __ray_read_link_prim(path: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    __ray_tagged(match std::fs::read_link(path) { Ok(p) => vec![\"ok\".to_string(), p.to_string_lossy().into_owned()], Err(e) => vec![\"err\".to_string(), e.to_string()] })\n}\n",
            "fn __ray_set_mtime_prim(path: &str, ms: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r: std::io::Result<()> = match ms.parse::<i64>() {\n",
            "        Err(_) => Err(std::io::Error::other(\"set_mtime: the time is not an integer\")),\n",
            "        Ok(ms) => (|| {\n",
            "            let when = if ms >= 0 { std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64) } else { std::time::UNIX_EPOCH - std::time::Duration::from_millis(ms.unsigned_abs()) };\n",
            "            #[cfg(windows)] let f = { use std::os::windows::fs::OpenOptionsExt; std::fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(path)? };\n",
            "            #[cfg(not(windows))] let f = std::fs::File::open(path)?;\n",
            "            f.set_modified(when) })(),\n",
            "    };\n",
            "    __ray_tagged(match r { Ok(()) => vec![\"ok\".to_string()], Err(e) => vec![\"err\".to_string(), e.to_string()] })\n}\n",
            // raycert #382: byte-idénticos a builtins::create_with_mode/mkdir_with_mode.
            "fn __ray_create_mode_prim(path: &str, mode: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r: std::io::Result<()> = match mode.parse::<i64>() {\n",
            "        Err(_) => Err(std::io::Error::other(\"write_file_mode: the mode is not an integer\")),\n",
            "        Ok(mode) => (|| {\n",
            "            #[cfg(unix)]\n",
            "            { use std::os::unix::fs::{OpenOptionsExt, PermissionsExt}; let bits = (mode as u32) & 0o7777;\n",
            "              let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(bits).open(path)?;\n",
            "              f.set_permissions(std::fs::Permissions::from_mode(bits)) }\n",
            "            #[cfg(not(unix))]\n",
            "            { let _ = mode; std::fs::File::create(path).map(|_| ()) } })(),\n",
            "    };\n",
            "    __ray_tagged(match r { Ok(()) => vec![\"ok\".to_string()], Err(e) => vec![\"err\".to_string(), e.to_string()] })\n}\n",
            "fn __ray_mkdir_mode_prim(path: &str, mode: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r: std::io::Result<()> = match mode.parse::<i64>() {\n",
            "        Err(_) => Err(std::io::Error::other(\"mkdir_mode: the mode is not an integer\")),\n",
            "        Ok(mode) => {\n",
            "            #[cfg(unix)]\n",
            "            { use std::os::unix::fs::DirBuilderExt; std::fs::DirBuilder::new().recursive(true).mode((mode as u32) & 0o7777).create(path) }\n",
            "            #[cfg(not(unix))]\n",
            "            { let _ = mode; std::fs::create_dir_all(path) } }\n",
            "    };\n",
            "    __ray_tagged(match r { Ok(()) => vec![\"ok\".to_string()], Err(e) => vec![\"err\".to_string(), e.to_string()] })\n}\n",
            "fn __ray_chmod_prim(path: &str, mode: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    #[cfg(unix)]\n",
            "    let r = { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(path, std::fs::Permissions::from_mode((mode as u32) & 0o7777)).map_err(|e| e.to_string()) };\n",
            "    #[cfg(not(unix))]\n",
            "    let r: Result<(), String> = { let _ = (path, mode); Err(\"chmod is not supported on this platform\".to_string()) };\n",
            "    __ray_tagged(match r { Ok(()) => vec![\"ok\".to_string()], Err(e) => vec![\"err\".to_string(), e] })\n}\n",
        ));
    }
    // M115.4: watch de fs por eventos de kernel (ray_runtime::watch, crate notify). El aparcado
    // con fibras va por wait_readable_timeout sobre el fd del self-pipe del watcher; sin fibras,
    // sondeo de la cola + poll(2) por tramos (nunca reteniendo el lock del registro). Al
    // despertar SIEMPRE se re-verifica el registro: un close concurrente → Err, no cuelgue
    // (la lección de M115-close).
    // M145: salida de audio PCM (ray_runtime::audio). El handle es PipeW: `__audio_write`
    // reusa __ray_proc_write (despacho + espera de escribible) y `close(h)` es el EOF.
    if t.needs_rt_audio {
        out.push_str(concat!(
            // M178: la clave de la salida (fd en unix, handle en Windows) para played_ms/drain.
            "fn __ray_audio_key(f: &std::fs::File) -> i64 {
",
            "    #[cfg(unix)] { std::os::fd::AsRawFd::as_raw_fd(f) as i64 }
",
            "    #[cfg(windows)] { std::os::windows::io::AsRawHandle::as_raw_handle(f) as i64 }
",
            "}
",
            "fn __ray_audio_open(rate: i64, ch: i64, latency_ms: i64, format: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            // M468: `devices` devuelve el listado de dispositivos en vez de un handle.
            // ray-daw #429: `queued` — `rate` trae el handle de una salida; vuelve los ms encolados.
            "    if format == \"queued\" {\n",
            "        let r = match __ray_stdin_clone(rate) {\n",
            "            Some(f) => ray_runtime::audio::queued_ms(__ray_audio_key(&*f)),\n",
            "            None => Err(\"audio: not an open audio output\".to_string()),\n",
            "        };\n",
            "        return Rc::new(std::cell::RefCell::new(match r {\n",
            "            Ok(ms) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(ms.to_string().as_str())],\n",
            "            Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "        }));\n",
            "    }\n",
            // ray-daw #611: `underruns` — `rate` trae el handle de una salida; vuelve los cortes.
            "    if format == \"underruns\" {\n",
            "        let r = match __ray_stdin_clone(rate) {\n",
            "            Some(f) => ray_runtime::audio::underruns(__ray_audio_key(&*f)),\n",
            "            None => Err(\"audio: not an open audio output\".to_string()),\n",
            "        };\n",
            "        return Rc::new(std::cell::RefCell::new(match r {\n",
            "            Ok(n) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(n.to_string().as_str())],\n",
            "            Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "        }));\n",
            "    }\n",
            // ray-daw #475: `latency` — `rate` trae el handle de una salida o de una entrada.
            "    if format == \"latency\" {\n",
            "        let r = match (__ray_stdin_clone(rate), __ray_pipe_clone(rate)) {\n",
            "            (Some(f), _) => ray_runtime::audio::device_latency_ms(__ray_audio_key(&*f), false),\n",
            "            (None, Some(f)) => ray_runtime::audio::device_latency_ms(__ray_audio_key(&*f), true),\n",
            "            (None, None) => Err(\"audio: not an open audio output or input\".to_string()),\n",
            "        };\n",
            "        return Rc::new(std::cell::RefCell::new(match r {\n",
            "            Ok(ms) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(ms.to_string().as_str())],\n",
            "            Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "        }));\n",
            "    }\n",
            // ray-daw #612: `rate@<dispositivo>` — fija la frecuencia nominal del dispositivo.
            "    if let Some(device) = format.strip_prefix(\"rate@\") {\n",
            "        return Rc::new(std::cell::RefCell::new(match ray_runtime::audio::set_sample_rate(device, rate) {\n",
            "            Ok(hz) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(hz.to_string().as_str())],\n",
            "            Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "        }));\n",
            "    }\n",
            // pepa #346: `duck:on` / `duck:off` — el volumen de lo que suena en otras apps.
            "    if let Some(state) = format.strip_prefix(\"duck:\") {\n",
            "        return Rc::new(std::cell::RefCell::new(match ray_runtime::audio::duck_others(state == \"on\") {\n",
            "            Ok(()) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(\"\")],\n",
            "            Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "        }));\n",
            "    }\n",
            "    if format == \"devices\" {\n",
            "        return Rc::new(std::cell::RefCell::new(match ray_runtime::audio::devices_text() {\n",
            "            Ok(text) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(text.as_str())],\n",
            "            Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "        }));\n",
            "    }\n",
            // M463: `input:<formato>` abre una entrada; su handle es el extremo de LECTURA (Pipe).
            "    let opened = match format.strip_prefix(\"input:\") {\n",
            "        Some(fmt) => ray_runtime::audio::open_input(rate, ch, latency_ms, fmt).map(|f| __RayHandle::Pipe(std::sync::Arc::new(f))),\n",
            "        None => ray_runtime::audio::open(rate, ch, latency_ms, format).map(|f| __RayHandle::PipeW(std::sync::Arc::new(f))),\n",
            "    };\n",
            "    Rc::new(std::cell::RefCell::new(match opened {\n",
            "        Ok(handle) => { let id = __ray_reg_insert(handle); vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string().as_str())] }\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            // M464: std/midi — la misma lógica que `builtins::midi_op`, sobre el registro nativo.
            "#[allow(dead_code)] fn __ray_midi_op(op: &str, name: &str, id: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    use ray_runtime::midi;\n",
            "    let listing = |ports: Vec<midi::Port>| -> Vec<u8> { ports.into_iter().map(|(id, name)| format!(\"{id}\\t{}\\n\", name.replace(['\\t', '\\n'], \" \"))).collect::<String>().into_bytes() };\n",
            "    let reader = |f: std::fs::File| __ray_reg_insert(__RayHandle::Pipe(std::sync::Arc::new(f))).to_string().into_bytes();\n",
            "    let writer = |f: std::fs::File| __ray_reg_insert(__RayHandle::PipeW(std::sync::Arc::new(f))).to_string().into_bytes();\n",
            "    let r: Result<Vec<u8>, String> = match op {\n",
            "        \"inputs\" => midi::list(true).map(listing),\n",
            "        \"outputs\" => midi::list(false).map(listing),\n",
            "        \"open_input\" => midi::open_input(id).map(reader),\n",
            "        \"create_input\" => midi::create_input(name).map(reader),\n",
            "        \"watch\" => midi::watch().map(reader),\n",
            "        \"open_output\" => midi::open_output(id).map(writer),\n",
            "        \"create_output\" => midi::create_output(name).map(writer),\n",
            "        other => Err(format!(\"midi: unknown operation '{other}'\")),\n",
            "    };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(v) => vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(v)], Err(e) => vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(e.as_bytes())] }))\n}\n",
            "fn __ray_audio_played(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            // M463: sobre una entrada (Pipe) es su reloj de captura.
            "    let r = match (__ray_stdin_clone(h), __ray_pipe_clone(h)) {\n",
            "        (Some(f), _) => ray_runtime::audio::played_ms(__ray_audio_key(&*f)),\n",
            "        (None, Some(f)) => ray_runtime::audio::recorded_ms(__ray_audio_key(&*f)),\n",
            "        (None, None) => Err(\"audio: not an open audio output\".to_string()),\n",
            "    };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(ms) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(ms.to_string().as_str())], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_audio_flush(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r = match __ray_stdin_clone(h) {\n",
            "        Some(f) => ray_runtime::audio::flush(__ray_audio_key(&*f)),\n",
            "        None => Err(\"audio: not an open audio output\".to_string()),\n",
            "    };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(\"\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_audio_drain(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r = match __ray_stdin_clone(h) {\n",
            "        Some(f) => ray_runtime::audio::drain(__ray_audio_key(&*f)),\n",
            "        None => Err(\"audio: not an open audio output\".to_string()),\n",
            "    };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(\"\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
        ));
    }
    // M147: std/embed — la tabla de assets HORNEADA con include_bytes! (rutas absolutas del
    // build; sin copia, un solo mecanismo para el tier cargo y el rustc pelado) + helpers. Las
    // claves llegan ya ORDENADAS del walker compartido (builtins::embed_walk) → el listado es
    // byte-idéntico al de la VM. Tabla vacía (built sin --embed ni [native] embed) → el MISMO
    // mensaje de sin-config que la VM.
    // raysql #299: la MISMA fuente que la VM (`ray-runtime/src/float_fmt.rs`), pegada como módulo
    // del programa: no hay espejo que mantener. Solo si el programa la usa.
    if t.needs_format_float {
        out.push_str("mod __ray_float_fmt {\n");
        out.push_str(include_str!("../../crates/ray-runtime/src/float_fmt.rs"));
        out.push_str("}\n");
        out.push_str("fn __ray_format_float(f: f64, mode: &str, precision: i64) -> Rc<str> { match __ray_float_fmt::format_float(f, mode, precision) { Ok(s) => Rc::from(s), Err(e) => __ray_rt_err(&e) } }\n");
    }
    // rayblob #282: MD5 en Rust puro pegado como módulo (no depende de ring ni del crate ray-runtime:
    // vale también con `--without crypto` y en el `rustc` pelado).
    if t.needs_md5 {
        out.push_str("mod __ray_md5 {\n");
        out.push_str(include_str!("../../crates/ray-runtime/src/md5.rs"));
        out.push_str("}\n");
    }
    // M458 (pepa #418): los idiomas del sistema — la fuente de la VM, sin depender del crate.
    if t.needs_locale {
        out.push_str("#[allow(dead_code)]\nmod __ray_locale {\n");
        out.push_str(include_str!("../../crates/ray-runtime/src/locale.rs"));
        out.push_str("}\n");
    }
    if t.needs_b64 {
        // M380: una sola fuente de verdad — el módulo del runtime, sin depender del crate.
        out.push_str("#[allow(dead_code)]\nmod __ray_b64 {\n");
        out.push_str(include_str!("../../crates/ray-runtime/src/b64.rs"));
        out.push_str(concat!(
            "\n    /// La forma etiquetada del builtin `__base64_decode`: [b\"ok\", datos] o [b\"err\", msg].\n",
            "    pub fn decode_tagged(s: &str, url: bool) -> std::rc::Rc<std::cell::RefCell<Vec<std::rc::Rc<[u8]>>>> {\n",
            "        let arr: Vec<std::rc::Rc<[u8]>> = match decode(s, url) {\n",
            "            Ok(d) => vec![std::rc::Rc::<[u8]>::from(&b\"ok\"[..]), std::rc::Rc::<[u8]>::from(d)],\n",
            "            Err(e) => vec![std::rc::Rc::<[u8]>::from(&b\"err\"[..]), std::rc::Rc::<[u8]>::from(e.into_bytes())],\n",
            "        };\n",
            "        std::rc::Rc::new(std::cell::RefCell::new(arr))\n",
            "    }\n",
            // M395 (rayplay #161): el tramo `[from, to)` con el clamp de `sub_bytes`, decodificado en sitio.
            "    pub fn decode_range_tagged(b: &[u8], from: i64, to: i64, url: bool) -> std::rc::Rc<std::cell::RefCell<Vec<std::rc::Rc<[u8]>>>> {\n",
            "        let n = b.len() as i64; let lo = from.clamp(0, n); let hi = to.clamp(lo, n);\n",
            "        let arr: Vec<std::rc::Rc<[u8]>> = match decode_bytes(&b[lo as usize..hi as usize], url) {\n",
            "            Ok(d) => vec![std::rc::Rc::<[u8]>::from(&b\"ok\"[..]), std::rc::Rc::<[u8]>::from(d)],\n",
            "            Err(e) => vec![std::rc::Rc::<[u8]>::from(&b\"err\"[..]), std::rc::Rc::<[u8]>::from(e.into_bytes())],\n",
            "        };\n",
            "        std::rc::Rc::new(std::cell::RefCell::new(arr))\n",
            "    }\n}\n",
        ));
    }
    if t.needs_embed {
        out.push_str("static __RAY_EMBED: &[(&str, &[u8])] = &[\n");
        for (key, path) in &t.embed {
            writeln!(out, "    ({key:?}, include_bytes!({path:?})),").unwrap();
        }
        out.push_str("];\n");
        out.push_str(concat!(
            "const __RAY_EMBED_NO_CONFIG: &str = \"embed: no embedded assets configured (add [native] embed = [\\\"assets\\\"] to ray.toml)\";\n",
            "fn __ray_embed_read(path: &str) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    let arr: Vec<Rc<[u8]>> = if __RAY_EMBED.is_empty() {\n",
            "        vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(__RAY_EMBED_NO_CONFIG.as_bytes())]\n",
            "    } else { match __RAY_EMBED.iter().find(|(k, _)| *k == path) {\n",
            "        Some((_, d)) => vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(*d)],\n",
            "        None => vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(format!(\"embed: no embedded file '{path}'\").into_bytes().as_slice())],\n",
            "    } };\n",
            "    Rc::new(std::cell::RefCell::new(arr))\n}\n",
            "fn __ray_embed_list() -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let arr: Vec<Rc<str>> = if __RAY_EMBED.is_empty() {\n",
            "        vec![Rc::<str>::from(\"err\"), Rc::<str>::from(__RAY_EMBED_NO_CONFIG)]\n",
            "    } else {\n",
            "        let mut v = vec![Rc::<str>::from(\"ok\")];\n",
            "        v.extend(__RAY_EMBED.iter().map(|(k, _)| Rc::<str>::from(*k)));\n",
            "        v\n",
            "    };\n",
            "    Rc::new(std::cell::RefCell::new(arr))\n}\n",
        ));
    }
    // M146: ventana + webview (ray_runtime::ui). El id del registro se reserva ANTES de abrir y
    // se pasa al runtime: los eventos nombran a la ventana con el handle del programa. La espera
    // de eventos: con fibras, aparcar por el fd del self-pipe de la cola global (dual-mode: el
    // hilo del programa no es fibra y bloquea en poll); sin fibras, la espera condvar del runtime.
    if t.needs_rt_ui {
        out.push_str(concat!(
            // M309 (findings #49): un build con `--devtools` honra RAY_DEV_FRONTEND_URL si responde
            // (espejo de builtins::dev_frontend_url_override); sin devtools, cadena vacía.
            "fn __ray_dev_frontend_url() -> String {\n",
            "    static DEV_URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();\n",
            "    DEV_URL.get_or_init(|| {\n",
            "        if !ray_runtime::ui::devtools_enabled() { return String::new(); }\n",
            "        let Ok(url) = std::env::var(\"RAY_DEV_FRONTEND_URL\") else { return String::new() };\n",
            "        let url = url.trim().trim_end_matches('/').to_string();\n",
            "        if url.is_empty() { return String::new(); }\n",
            "        let rest = url.strip_prefix(\"http://\").or_else(|| url.strip_prefix(\"https://\")).unwrap_or(&url);\n",
            "        let hostport = rest.split('/').next().unwrap_or(\"\");\n",
            "        let (host, port) = match hostport.rsplit_once(':') { Some((h, p)) => (h.trim_matches(|c| c == '[' || c == ']').to_string(), p.parse::<u16>().unwrap_or(80)), None => (hostport.to_string(), if url.starts_with(\"https://\") { 443 } else { 80 }) };\n",
            "        use std::net::ToSocketAddrs;\n",
            "        let ok = (host.as_str(), port).to_socket_addrs().ok().and_then(|mut a| a.next()).map(|addr| { for attempt in 0..2 { if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(700)).is_ok() { return true; } if attempt == 0 { std::thread::sleep(std::time::Duration::from_millis(400)); } } false }).unwrap_or(false);\n",
            "        if ok { eprintln!(\"[ui] development frontend: {url} (RAY_DEV_FRONTEND_URL)\"); url } else { eprintln!(\"[ui] RAY_DEV_FRONTEND_URL={url} does not answer; using the embedded frontend\"); String::new() }\n",
            "    }).clone()\n}\n",
            "fn __ray_ui_open(title: &str, url: &str, w: i64, h: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let id = { let mut reg = __ray_reg().lock().unwrap(); let id = reg.next; reg.next += 1; id };\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::open_window(id, title, url, w, h) {\n",
            "        Ok(()) => { __ray_reg().lock().unwrap().open.insert(id, __RayHandle::Window(id)); vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string().as_str())] }\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            // M210: la ventana con opciones.
            "#[allow(clippy::too_many_arguments)] fn __ray_ui_open_with(title: &str, url: &str, w: i64, h: i64, mw: i64, mh: i64, r: bool, c: bool, a: &str, tc: &str, mi: bool, kind: &str, top: bool, parent: i64, bg: &str, extra: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    if parent != 0 && !matches!(__ray_reg().lock().unwrap().open.get(&parent), Some(__RayHandle::Window(_))) { return Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(\"ui: the parent is not an open window\")])); }\n",
            "    let id = { let mut reg = __ray_reg().lock().unwrap(); let id = reg.next; reg.next += 1; id };\n",
            "    let opts = ray_runtime::ui::WindowOptions { width: w, height: h, min_width: mw, min_height: mh, resizable: r, center: c, autosave: a.to_string(), titlebar_color: tc.to_string(), background: bg.to_string(), minimizable: mi, kind: kind.to_string(), always_on_top: top, parent, place: String::new(), x: 0, y: 0, titlebar: String::new(), menu_bar: String::new(), bridge: String::new(), page_events: false, user_script: String::new(), transparent: false, corner_radius: 0, corners: String::new() };\n",
            "    let mut opts = opts; if let Err(e) = ray_runtime::ui::apply_extra(&mut opts, extra) { return Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())])); }\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::open_window_with(id, title, url, &opts) {\n",
            "        Ok(()) => { __ray_reg().lock().unwrap().open.insert(id, __RayHandle::Window(id)); vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string().as_str())] }\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            // M323 (findings #38): `h == 0` es «la ventana del shell móvil» — no está en el registro
            // del programa; el runtime la resuelve (`shell_window_alias`) o la rechaza en escritorio.
            "fn __ray_ui_eval_js(h: i64, js: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let known = h == 0 || matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "    let r = if known { ray_runtime::ui::eval_js(h, js) } else { Err(\"ui: not an open window\".to_string()) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M225: reply/reply_json — el literal JS lo escapa ray_runtime en una pasada.
            "fn __ray_ui_reply(h: i64, id: i64, value: &str, as_json: bool) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let known = h == 0 || matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "    let r = if known { ray_runtime::ui::reply(h, id, value, as_json) } else { Err(\"ui: not an open window\".to_string()) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M235: escritorio (abrir/revelar) y portapapeles.
            "fn __ray_ui_desktop(kind: &str, path: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r = ray_runtime::ui::desktop(kind, path);\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(s) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(s.as_str())], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_ui_clipboard(op: &str, text: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r = match op { \"write\" => ray_runtime::ui::clipboard_write(text).map(|_| String::new()), \"read\" => ray_runtime::ui::clipboard_read(), other => Err(format!(\"ui: unknown clipboard op '{other}'\")) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(s) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(s.as_str())], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M327: el fondo bajo la página en caliente (espejo de builtins::ui_set_background).
            "fn __ray_ui_set_background(h: i64, color: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let known = matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "    let r = if known { ray_runtime::ui::set_background(h, color) } else { Err(\"ui: not an open window\".to_string()) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M239: color de la barra de título en caliente.
            "fn __ray_ui_set_titlebar(h: i64, color: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let known = matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "    let r = if known { ray_runtime::ui::set_titlebar_color(h, color) } else { Err(\"ui: not an open window\".to_string()) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M257: operaciones de ventana por nombre (título, punto de modificado, interceptar
            // cierre/salida); `intercept_quit` no exige ventana.
            "fn __ray_ui_window(h: i64, op: &str, arg: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            // ray-surf #550: `add_view` reserva el handle de la vista (espejo de builtins::ui_window_value).
            // ray-webos #542: `is_fullscreen` (espejo de builtins::ui_window_value).
            "    if op == \"is_fullscreen\" {\n",
            "        let known = matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "        let r = if known { ray_runtime::ui::is_fullscreen(h).map(|b| b.to_string()) } else { Err(\"ui: not an open window\".to_string()) };\n",
            "        return Rc::new(std::cell::RefCell::new(match r { Ok(v) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(v.as_str())], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }));\n",
            "    }\n",
            "    if op == \"view_window\" {\n",
            "        let known = matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "        let r = if known { ray_runtime::ui::view_window(h).map(|w| w.to_string()) } else { Err(\"ui: not an open view\".to_string()) };\n",
            "        return Rc::new(std::cell::RefCell::new(match r { Ok(v) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(v.as_str())], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }));\n",
            "    }\n",
            "    if op == \"add_view\" {\n",
            "        if !matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_))) { return Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(\"ui: not an open window\")])); }\n",
            "        let id = { let mut reg = __ray_reg().lock().unwrap(); let id = reg.next; reg.next += 1; id };\n",
            "        return Rc::new(std::cell::RefCell::new(match ray_runtime::ui::add_view(id, h, arg) {\n",
            "            Ok(()) => { __ray_reg().lock().unwrap().open.insert(id, __RayHandle::Window(id)); vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string().as_str())] }\n",
            "            Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "        }));\n",
            "    }\n",
            // M441: `screens` y `appearance` con h = 0 son de la APP (espejo de builtins::ui_window_value/ui_window_op).
            // M442: `notify_*` son de std/notify (texto de vuelta), igual que en builtins::ui_window_value.
            "    let known = op.starts_with(\"notify_\") || op.starts_with(\"alarm_\") || op.starts_with(\"recent_\") || matches!(op, \"intercept_quit\" | \"single_instance\" | \"notify\" | \"badge\" | \"request_attention\" | \"media_now_playing\" | \"media_clear\" | \"media_controls\" | \"rename_menu\" | \"set_menu_title\" | \"screens\") || (op == \"appearance\" && h == 0) || (h == 0 && ray_runtime::ui::accepts_shell_window(op)) || matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "    let r = if !known { Err(\"ui: not an open window\".to_string()) } else if op.starts_with(\"notify_\") { ray_runtime::notify::op(op, arg) } else if op.starts_with(\"alarm_\") { ray_runtime::alarm::op(op, arg) } else if op.starts_with(\"recent_\") { ray_runtime::ui::recent_op(op, arg) } else if op == \"screens\" { ray_runtime::ui::screens().map(|l| l.iter().map(|(x, y, w, hh)| format!(\"{x},{y},{w},{hh}\")).collect::<Vec<_>>().join(\";\")) } else if op == \"appearance\" && h == 0 { ray_runtime::ui::app_appearance(arg).map(|_| String::new()) } else if op == \"frame\" { ray_runtime::ui::window_frame(h).map(|(x, y, w, hh)| format!(\"{x},{y},{w},{hh}\")) } else { ray_runtime::ui::window_op(h, op, arg).map(|_| String::new()) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(v) if v.is_empty() => vec![Rc::<str>::from(\"ok\")], Ok(v) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(v.as_str())], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M229: foco a una ventana abierta.
            "fn __ray_ui_focus(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let known = matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "    let r = if known { ray_runtime::ui::focus_window(h) } else { Err(\"ui: not an open window\".to_string()) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M226: montajes del esquema ray://.
            "fn __ray_ui_mount(kind: &str, prefix: &str, source: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let r = match kind { \"dir\" => ray_runtime::ui::scheme::mount_dir(prefix, source), \"importmap\" => { ray_runtime::ui::scheme::set_import_map(source); Ok(()) } other => Err(format!(\"ui: unknown mount kind '{other}'\")) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_ui_mount_bytes(path: &str, data: &[u8]) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::scheme::mount_bytes(path, data.to_vec()) { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_ui_menu(title: &str, items: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let its: Vec<String> = items.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::menu(title, &its) {\n",
            "        Ok(()) => vec![Rc::<str>::from(\"ok\")],\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            // M236: menú en posición + estado de un item por tag.
            "fn __ray_ui_menu_at(position: i64, title: &str, items: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let its: Vec<String> = items.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::menu_at(position, title, &its) { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            // M250: reemplazo del contenido de un menú existente.
            "fn __ray_ui_replace_menu(title: &str, items: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let its: Vec<String> = items.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::replace_menu(title, &its) { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_ui_set_menu_item(tag: &str, enabled: bool, checked: bool) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::set_menu_item(tag, enabled, checked) { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_ui_app_menu(name: &str, items: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let its: Vec<String> = items.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::app_menu(name, &its) {\n",
            "        Ok(()) => vec![Rc::<str>::from(\"ok\")],\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            "fn __ray_ui_set_about(name: &str, version: &str, description: &str, copyright: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::set_about(name, version, description, copyright) {\n",
            "        Ok(()) => vec![Rc::<str>::from(\"ok\")],\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            // M258: diálogo de archivo con opciones y diálogo de mensaje.
            "fn __ray_ui_dialog_with(kind: &str, title: &str, dir: &str, suggested: &str, filters: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, multiple: bool) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let opts = ray_runtime::ui::FileDialogOptions { title: title.to_string(), directory: dir.to_string(), suggested: suggested.to_string(), multiple,\n",
            "        filters: filters.borrow().iter().map(|f| { let (n, e) = f.split_once('\\t').unwrap_or((&f[..], \"\")); (n.to_string(), e.split(',').filter(|x| !x.is_empty()).map(|x| x.trim().to_string()).collect()) }).collect() };\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::dialog_with(kind, &opts) {\n",
            "        Ok(paths) if paths.is_empty() => vec![Rc::<str>::from(\"none\")],\n",
            "        Ok(paths) => std::iter::once(Rc::<str>::from(\"ok\")).chain(paths.iter().map(|p| Rc::<str>::from(p.as_str()))).collect(),\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            // M259: menú contextual.
            "fn __ray_ui_popup_menu(h: i64, items: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let known = h == 0 || matches!(__ray_reg().lock().unwrap().open.get(&h), Some(__RayHandle::Window(_)));\n",
            "    let its: Vec<String> = items.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let r = if known { ray_runtime::ui::popup_menu(h, &its) } else { Err(\"ui: not an open window\".to_string()) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_ui_message(title: &str, text: &str, style: &str, buttons: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let bs: Vec<String> = buttons.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::message(title, text, style, &bs) {\n",
            "        Ok(i) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(i.to_string().as_str())],\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
            "fn __ray_ui_dialog(kind: &str, arg: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::ui::dialog(kind, arg) {\n",
            "        Ok(Some(path)) => vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(path.as_str())],\n",
            "        Ok(None) => vec![Rc::<str>::from(\"none\")],\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())],\n",
            "    }))\n}\n",
                        "fn __ray_ui_next_event(ms: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let tag = |parts: Vec<String>| Rc::new(std::cell::RefCell::new(parts.into_iter().map(Rc::<str>::from).collect::<Vec<Rc<str>>>()));\n",
            // pepa #342: 0 = sin esperar (mirar la cola y volver).
            "    if ms == 0 { return match ray_runtime::ui::try_next_event() { Some((kind, win, mtag)) => tag(vec![\"ok\".to_string(), kind, win.to_string(), mtag]), None => tag(vec![\"timeout\".to_string()]) }; }\n",
        ));
        if t.fibers {
            out.push_str(concat!(
                "    let dl = if ms > 0 { Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64)) } else { None };\n",
                "    loop {\n",
                "        if let Some((kind, win, mtag)) = ray_runtime::ui::try_next_event() { return tag(vec![\"ok\".to_string(), kind, win.to_string(), mtag]); }\n",
                "        let rem = match dl {\n",
                "            None => 0,\n",
                "            Some(d) => { let r = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64; if r <= 0 { return tag(vec![\"timeout\".to_string()]); } r }\n",
                "        };\n",
                // M182: en Windows la cola de eventos de UI no tiene fd (M177): con fibras, la espera
                // bloqueante va al pool por tramos de 200 ms (re-sondea la cola entre tramos).
                "        #[cfg(windows)] { let step = if rem == 0 { 200 } else { rem.min(200) }; if let Some((kind, win, mtag)) = ray_runtime::fibers::run_blocking(move || ray_runtime::ui::next_event_blocking(step)) { return tag(vec![\"ok\".to_string(), kind, win.to_string(), mtag]); } if rem > 0 && rem <= 200 { return tag(vec![\"timeout\".to_string()]); } continue; }\n",
                "        let fd = ray_runtime::ui::event_fd();\n",
                "        if fd < 0 { return tag(vec![\"err\".to_string(), \"ui: no event pipe\".to_string()]); }\n",
                "        if __ray_fwait_readable_timeout(fd, rem) && rem > 0 { return tag(vec![\"timeout\".to_string()]); }\n",
                "    }\n}\n",
            ));
        } else {
            out.push_str(concat!(
                "    match ray_runtime::ui::next_event_blocking(ms) {\n",
                "        Some((kind, win, mtag)) => tag(vec![\"ok\".to_string(), kind, win.to_string(), mtag]),\n",
                "        None => tag(vec![\"timeout\".to_string()]),\n",
                "    }\n}\n",
            ));
        }
    }
    if t.needs_rt_watch {
        out.push_str(concat!(
            "fn __ray_watch(path: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    Rc::new(std::cell::RefCell::new(match ray_runtime::watch::watch(path) {\n",
            "        Ok(w) => { let id = __ray_reg_insert(__RayHandle::Watch(w)); vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string())] }\n",
            "        Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e)],\n",
            "    }))\n",
            "}\n",
            "fn __ray_watch_next(h: i64, ms: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let dl = if ms > 0 { Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64)) } else { None };\n",
            "    let tag = |parts: Vec<String>| Rc::new(std::cell::RefCell::new(parts.into_iter().map(Rc::<str>::from).collect::<Vec<Rc<str>>>()));\n",
            "    loop {\n",
            "        let (fd, q) = { let mut reg = __ray_reg().lock().unwrap();\n",
            "            match reg.open.get_mut(&h) {\n",
            "                Some(__RayHandle::Watch(w)) => match w.try_next() {\n",
            "                    Some((kind, path)) => return tag(vec![\"ok\".to_string(), kind, path]),\n",
            "                    None => (w.fd(), w.queue()),\n",
            "                },\n",
            "                Some(_) => return tag(vec![\"err\".to_string(), \"the handle is not a watch handle\".to_string()]),\n",
            "                None => return tag(vec![\"err\".to_string(), format!(\"invalid handle: {}\", h)]),\n",
            "            } };\n",
            "        let rem = match dl {\n",
            "            None => 0,\n",
            "            Some(d) => { let r = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64; if r <= 0 { return tag(vec![\"timeout\".to_string()]); } r }\n",
            "        };\n",
        ));
        if t.fibers {
            // M182: con fibras en Windows el watch no tiene fd (no es un socket): la fibra
            // espera en la cola desde el pool bloqueante (`run_blocking`), por tramos de 200 ms
            // como el camino sin fibras, para re-verificar el registro (un close concurrente).
            out.push_str(concat!(
                "        #[cfg(unix)] { let _ = &q; if __ray_fwait_readable_timeout(fd, rem) && rem > 0 { return tag(vec![\"timeout\".to_string()]); } }\n",
                "        #[cfg(windows)] { let _ = fd; let step = if rem == 0 { 200 } else { rem.min(200) }; let got = ray_runtime::fibers::run_blocking(move || q.wait(step)); if !got && rem > 0 && rem <= 200 { return tag(vec![\"timeout\".to_string()]); } }\n",
            ));
        } else {
            // M181: en Windows no hay fd (ReadDirectoryChangesW no da nada sondeable): la espera
            // va por la condvar de la cola compartida, sin retener el registro.
            out.push_str(concat!(
                "        let step = if rem == 0 { 200 } else { rem.min(200) as i32 };\n",
                "        #[cfg(unix)] { let _ = &q; ray_runtime::watch::fd_ready(fd, step); }\n",
                "        #[cfg(windows)] { let _ = fd; q.wait(step as i64); }\n",
            ));
        }
        out.push_str("    }\n}\n");
    }
    // Ops de socket TCP — solo si se usa la red. Clonan el stream para no retener el lock en la I/O
    // bloqueante (como la VM). read lee ≤64KiB (lossy UTF-8; EOF → ""); write escribe todo (Ok(nº bytes)).
    if t.needs_net {
        out.push_str(concat!(
            // M96c: caché thread-local del Arc<TcpStream> por handle. Una conexión aceptada la
            // maneja SIEMPRE el mismo hilo durante toda su vida (`handle_http` corre en el hilo
            // dueño de la conexión, keep-alive incluido — el pool M96 solo reusa hilos ENTRE
            // conexiones distintas, nunca concurrentemente dentro de una); así que el primer
            // acceso paga el lock global (como antes) y los siguientes de ESA conexión, en ESE
            // hilo, no lo tocan más. Sonoro: el Arc cacheado nunca cruza de hilo (vive en un
            // `thread_local!`), así que clonarlo no es una carrera en su contador de referencias.
            // Los ids del registro NUNCA se reasignan (`reg.next` solo crece) → una entrada
            // vieja en la caché tras un `close` es inerte, no ambigua; igual se borra en
            // `__ray_close` para no crecer sin límite en un hilo del pool reusado miles de veces.
        ));
        // F2 (--fibers): la caché de sockets viaja en el CTX de la fibra, no en el hilo — una
        // conexión keep-alive puede migrar de worker entre peticiones, y una entrada retenida en
        // el thread-local de un worker ajeno mantendría el fd VIVO tras el close (el peer no vería
        // cerrar la conexión). El ctx muere con la fibra → los Arc caen con ella.
        if t.fibers {
            out.push_str(concat!(
                "fn __ray_sock_clone(h: i64) -> Result<std::sync::Arc<std::net::TcpStream>, Rc<str>> {\n",
                "    if let Some(s) = __ray_ctx(|c| c.socks.get(&h).cloned()) { return Ok(s); }\n",
                "    let reg = __ray_reg().lock().unwrap();\n",
                "    match reg.open.get(&h) { Some(__RayHandle::Tcp(s)) => { let s = std::sync::Arc::clone(s); drop(reg);\n",
                "            __ray_ctx(|c| { c.socks.insert(h, std::sync::Arc::clone(&s)); }); Ok(s) },\n",
                "        Some(_) => Err(Rc::<str>::from(format!(\"handle {} is not a socket\", h))), None => Err(Rc::<str>::from(format!(\"invalid handle: {}\", h))) } }\n",
                // M355 (raylb L19): el connect (resolución incluida) corre en el POOL bloqueante y la
                // fibra aparca, como ya hacía `tcp_connect_timeout` (M306). Antes era una llamada
                // bloqueante en el hilo worker: N diales a un host que descarta los SYN con N >= hilos
                // congelaban el programa entero —temporizadores incluidos— hasta 75 s. El stream queda
                // no-bloqueante para que las lecturas/escrituras posteriores aparquen la fibra.
                "fn __ray_tcp_connect(host: &str, port: i64) -> Result<i64, Rc<str>> {\n",
                "    let host = host.to_string();\n",
                "    let r: Result<std::net::TcpStream, String> = ray_runtime::fibers::run_blocking(move || std::net::TcpStream::connect((host.as_str(), port as u16)).map_err(|e| e.to_string()));\n",
                "    match r { Ok(s) => { let _ = s.set_nodelay(true); let _ = s.set_nonblocking(true); Ok(__ray_reg_insert(__RayHandle::Tcp(std::sync::Arc::new(s)))) }, Err(e) => Err(Rc::<str>::from(e)) } }\n",
                // M122: connect con PLAZO — espera acotada pero bloqueante (connect_timeout del std);
                // el intento vencido devuelve el error estable "connect timeout".
                // M306 (IDEAS §97 #15): la espera acotada corre en el POOL bloqueante
                // (`run_blocking`) y la fibra aparca — un dial lento ya no congela al worker.
                "fn __ray_tcp_connect_timeout(host: &str, port: i64, ms: i64) -> Result<i64, Rc<str>> {\n",
                "    if ms <= 0 { return __ray_tcp_connect(host, port); }\n",
                "    let host = host.to_string();\n",
                // R38: todas las direcciones resueltas bajo un plazo total (`localhost` = `::1` + `127.0.0.1`).
                "    let r: Result<std::net::TcpStream, String> = ray_runtime::fibers::run_blocking(move || {\n",
                "        use std::net::ToSocketAddrs;\n",
                "        let addrs: Vec<std::net::SocketAddr> = (host.as_str(), port as u16).to_socket_addrs().map_err(|e| e.to_string())?.collect();\n",
                "        if addrs.is_empty() { return Err(format!(\"could not resolve host '{}'\", host)); }\n",
                "        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);\n",
                "        let mut last_err = String::new();\n",
                "        for addr in &addrs {\n",
                "            let left = deadline.saturating_duration_since(std::time::Instant::now());\n",
                "            if left.is_zero() { return Err(\"connect timeout\".to_string()); }\n",
                "            match std::net::TcpStream::connect_timeout(addr, left) {\n",
                "                Ok(s) => return Ok(s),\n",
                "                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => last_err = \"connect timeout\".to_string(),\n",
                "                Err(e) => last_err = e.to_string() } }\n",
                "        Err(last_err) });\n",
                "    match r { Ok(s) => { let _ = s.set_nodelay(true); let _ = s.set_nonblocking(true); Ok(__ray_reg_insert(__RayHandle::Tcp(std::sync::Arc::new(s)))) }, Err(e) => Err(Rc::<str>::from(e)) } }\n",
                "fn __ray_tcp_listen(host: &str, port: i64) -> Result<i64, Rc<str>> {\n",
                "    match std::net::TcpListener::bind((host, port as u16)) { Ok(l) => { let _ = l.set_nonblocking(true); Ok(__ray_reg_insert(__RayHandle::Listener(l))) }, Err(e) => Err(Rc::<str>::from(e.to_string())) } }\n",
                // El accept RE-RESUELVE el handle en cada vuelta (como la VM): así el `close` del
                // listener en el apagado ordenado lo despierta (poke) y la siguiente vuelta ve el
                // handle ausente → error, no un accept eterno sobre un dup vivo. Se aparca sobre
                // el fd del REGISTRO (estable hasta el close), no el del clon (muere con el drop).
                // M306 (#14): `set_read_timeout(listener, ms)` acota también el accept (el plazo
                // vive en el park, como en las lecturas) → "read timeout".
                // raystat #222: en Windows el clon (`WSADuplicateSocket`) NO hereda el modo no
                // bloqueante (la VM ya lo sabía, M170b): sin reponerlo, el `accept` del clon
                // bloqueaba el hilo del worker y todas sus fibras. Lo mismo en `__ray_udp_clone`.
                "fn __ray_tcp_accept(h: i64) -> Result<i64, Rc<str>> {\n",
                "    let to = __ray_rd_to(h);\n",
                "    let dl = if to > 0 { Some(std::time::Instant::now() + std::time::Duration::from_millis(to as u64)) } else { None };\n",
                "    loop {\n",
                "        let (l, fd) = { let reg = __ray_reg().lock().unwrap(); match reg.open.get(&h) { Some(__RayHandle::Listener(l)) => (l.try_clone().map(|c| { let _ = c.set_nonblocking(true); c }).map_err(|e| Rc::<str>::from(e.to_string()))?, __ray_fd(l)), Some(_) => return Err(Rc::<str>::from(format!(\"handle {} is not a listener\", h))), None => return Err(Rc::<str>::from(format!(\"invalid handle: {}\", h))) } };\n",
                "        match l.accept() {\n",
                "            Ok((s, _)) => { let _ = s.set_nonblocking(true); let _ = s.set_nodelay(true); return Ok(__ray_reg_insert(__RayHandle::Tcp(std::sync::Arc::new(s)))); }\n",
                "            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => { drop(l); let ms = match dl { None => 0, Some(d) => { let rem = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64; if rem <= 0 { return Err(Rc::<str>::from(\"read timeout\")); } rem } }; if __ray_fwait_readable_timeout(fd, ms) { return Err(Rc::<str>::from(\"read timeout\")); } }\n",
                "            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}\n",
                "            Err(e) => return Err(Rc::<str>::from(e.to_string())),\n",
                "        }\n",
                "    }\n}\n",
            ));
        } else {
            out.push_str(concat!(
                "thread_local! { static __RAY_SOCK_CACHE: std::cell::RefCell<std::collections::HashMap<i64, std::sync::Arc<std::net::TcpStream>>> = std::cell::RefCell::new(std::collections::HashMap::new()); }\n",
                "fn __ray_sock_clone(h: i64) -> Result<std::sync::Arc<std::net::TcpStream>, Rc<str>> {\n",
                "    if let Some(s) = __RAY_SOCK_CACHE.with(|c| c.borrow().get(&h).cloned()) { return Ok(s); }\n",
                "    let reg = __ray_reg().lock().unwrap();\n",
                "    match reg.open.get(&h) { Some(__RayHandle::Tcp(s)) => { let s = std::sync::Arc::clone(s); drop(reg);\n",
                "            __RAY_SOCK_CACHE.with(|c| { c.borrow_mut().insert(h, std::sync::Arc::clone(&s)); }); Ok(s) },\n",
                "        Some(_) => Err(Rc::<str>::from(format!(\"handle {} is not a socket\", h))), None => Err(Rc::<str>::from(format!(\"invalid handle: {}\", h))) } }\n",
                "fn __ray_tcp_connect(host: &str, port: i64) -> Result<i64, Rc<str>> {\n",
                "    match std::net::TcpStream::connect((host, port as u16)) { Ok(s) => { let _ = s.set_nodelay(true); Ok(__ray_reg_insert(__RayHandle::Tcp(std::sync::Arc::new(s)))) }, Err(e) => Err(Rc::<str>::from(e.to_string())) } }\n",
                // M122: connect con PLAZO (hilo-por-tarea: bloquea solo su hilo, acotado a ms).
                // R38: todas las direcciones resueltas bajo un plazo total (`localhost` = `::1` + `127.0.0.1`).
                "fn __ray_tcp_connect_timeout(host: &str, port: i64, ms: i64) -> Result<i64, Rc<str>> {\n",
                "    if ms <= 0 { return __ray_tcp_connect(host, port); }\n",
                "    let host = host.to_string();\n",
                "    let r: Result<std::net::TcpStream, String> = (|| {\n",
                "        use std::net::ToSocketAddrs;\n",
                "        let addrs: Vec<std::net::SocketAddr> = (host.as_str(), port as u16).to_socket_addrs().map_err(|e| e.to_string())?.collect();\n",
                "        if addrs.is_empty() { return Err(format!(\"could not resolve host '{}'\", host)); }\n",
                "        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);\n",
                "        let mut last_err = String::new();\n",
                "        for addr in &addrs {\n",
                "            let left = deadline.saturating_duration_since(std::time::Instant::now());\n",
                "            if left.is_zero() { return Err(\"connect timeout\".to_string()); }\n",
                "            match std::net::TcpStream::connect_timeout(addr, left) {\n",
                "                Ok(s) => return Ok(s),\n",
                "                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => last_err = \"connect timeout\".to_string(),\n",
                "                Err(e) => last_err = e.to_string() } }\n",
                "        Err(last_err) })();\n",
                "    match r { Ok(s) => { let _ = s.set_nodelay(true); Ok(__ray_reg_insert(__RayHandle::Tcp(std::sync::Arc::new(s)))) }, Err(e) => Err(Rc::<str>::from(e)) } }\n",
                "fn __ray_tcp_listen(host: &str, port: i64) -> Result<i64, Rc<str>> {\n",
                "    match std::net::TcpListener::bind((host, port as u16)) { Ok(l) => Ok(__ray_reg_insert(__RayHandle::Listener(l))), Err(e) => Err(Rc::<str>::from(e.to_string())) } }\n",
                "fn __ray_tcp_accept(h: i64) -> Result<i64, Rc<str>> {\n",
                "    let l = { let reg = __ray_reg().lock().unwrap(); match reg.open.get(&h) { Some(__RayHandle::Listener(l)) => l.try_clone().map_err(|e| Rc::<str>::from(e.to_string())), Some(_) => return Err(Rc::<str>::from(format!(\"handle {} is not a listener\", h))), None => return Err(Rc::<str>::from(format!(\"invalid handle: {}\", h))) } }?;\n",
                "    let to = __RAY_LST_TO.with(|m| m.borrow().get(&h).copied().unwrap_or(0));\n",
                // El flag no-bloqueante es de la open file description (el clon lo comparte con
                // el listener del registro): se repone al salir del bucle con plazo.
                "    if to > 0 { let _ = l.set_nonblocking(true); let dl = std::time::Instant::now() + std::time::Duration::from_millis(to as u64); let r = loop { match l.accept() { Ok((s, _)) => { let _ = s.set_nonblocking(false); let _ = s.set_nodelay(true); break Ok(__ray_reg_insert(__RayHandle::Tcp(std::sync::Arc::new(s)))); } Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => { if std::time::Instant::now() >= dl { break Err(Rc::<str>::from(\"read timeout\")); } std::thread::sleep(std::time::Duration::from_millis(2)); } Err(e) => break Err(Rc::<str>::from(e.to_string())) } }; let _ = l.set_nonblocking(false); return r; }\n",
                "    match l.accept() { Ok((s, _)) => { let _ = s.set_nodelay(true); Ok(__ray_reg_insert(__RayHandle::Tcp(std::sync::Arc::new(s)))) }, Err(e) => Err(Rc::<str>::from(e.to_string())) } }\n",
            ));
        }

        // socket_read/read_bytes/write DESPACHAN a TLS si el handle es una conexión TLS (solo si el
        // programa usa TLS): se clona el `Arc<Mutex<TlsStream>>` del registro y se hace I/O tras SU lock
        // (no el global) → conexiones concurrentes no se serializan. Si no, la vía TCP de siempre (clona el
        // stream para no retener el lock durante la I/O bloqueante).
        // Como la VM: SOLO las variantes `_bytes` despachan a TLS (socket_read/write string dan el error de
        // no-socket sobre un handle TLS). read tiene helper propio (matchea la VM: sin TLS); el `write`
        // compartido cubre write_bytes (el uso real de TLS) → lleva el despacho.
        let (tls_rdb, tls_wr) = if t.needs_rt_tls && t.fibers {
            // F4: la lectura TLS APARCA LA FIBRA dentro de read_wait (dirección por wants_write:
            // el handshake alterna). El búfer sale del ctx con mem::take (nada de __RAY_RDBUF: su
            // préstamo no puede cruzar la cesión — otra fibra del MISMO worker lo pediría y
            // reventaría el RefCell). El MutexGuard de la sesión SÍ cruza el park: es sólido
            // porque la fibra está FIJADA a su worker (el guard nunca cambia de hilo) y la sesión
            // es fiber-privada (solo su dueña la toca). Timeout M56.4 del handle (__ray_rd_to);
            // vencido → "read timeout", byte-idéntico a la VM.
            (
                "if let Some(__t) = __ray_tls_get(h) { let to = __ray_rd_to(h); let mut buf = __ray_ctx(|c| std::mem::take(&mut c.tls_buf)); if buf.len() < 65536 { buf.resize(65536, 0); } let mut __g = __t.lock().unwrap_or_else(|e| e.into_inner()); let r = __g.read_wait(&mut buf[..], to); drop(__g); let out = match r { Ok(n) => Ok(Rc::<[u8]>::from(&buf[..n])), Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Err(Rc::<str>::from(\"read timeout\")), Err(e) => Err(Rc::<str>::from(e.to_string())) }; __ray_ctx(|c| c.tls_buf = buf); return out; } ",
                // La regla de plazos de una escritura TLS vive en `TlsStream::write_all_deadlines`: si la
                // sesión aún negocia conduce antes el handshake; el plazo de escritura es de la
                // llamada entera y el de lectura acota además el handshake (DESIGN §534). El de
                // lectura solo se consulta mientras negocia: es un candado global por escritura.
                "if let Some(__t) = __ray_tls_get(h) { let mut __g = __t.lock().unwrap_or_else(|e| e.into_inner()); let rd = if __g.is_handshaking() { __ray_rd_to(h) } else { 0 }; return match __g.write_all_deadlines(bytes, rd, __ray_wr_to(h)) { Ok(()) => Ok(bytes.len() as i64), Err(ray_runtime::tls::WriteFail::ReadTimeout) => Err(Rc::<str>::from(\"read timeout\")), Err(ray_runtime::tls::WriteFail::WriteTimeout) => Err(Rc::<str>::from(\"write timeout\")), Err(ray_runtime::tls::WriteFail::Io(e)) => Err(Rc::<str>::from(e.to_string())) }; } ",
            )
        } else if t.needs_rt_tls {
            (
                // Sockets bloqueantes: el SO_RCVTIMEO vencido llega como WouldBlock/TimedOut → el mismo
                // "read timeout" que la VM (antes salía el texto del sistema operativo).
                "if let Some(__t) = __ray_tls_get(h) { let mut __g = __t.lock().unwrap(); return __RAY_RDBUF.with(|__b| { let mut buf = __b.borrow_mut(); match __g.read(&mut buf[..]) { Ok(n) => Ok(Rc::<[u8]>::from(&buf[..n])), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => Err(Rc::<str>::from(\"read timeout\")), Err(e) => Err(Rc::<str>::from(e.to_string())) } }); } ",
                // La misma función con sockets bloqueantes: los plazos son los del socket.
                "if let Some(__t) = __ray_tls_get(h) { let mut __g = __t.lock().unwrap(); return match __g.write_all_deadlines(bytes, 0, 0) { Ok(()) => Ok(bytes.len() as i64), Err(ray_runtime::tls::WriteFail::ReadTimeout) => Err(Rc::<str>::from(\"read timeout\")), Err(ray_runtime::tls::WriteFail::WriteTimeout) => Err(Rc::<str>::from(\"write timeout\")), Err(ray_runtime::tls::WriteFail::Io(e)) => Err(Rc::<str>::from(e.to_string())) }; } ",
            )
        } else {
            ("", "")
        };
        // M351: `socket_read` (string) sobre un handle TLS delega en la versión de bytes (paridad con
        // la VM: antes decía "handle N is not a socket" tras un STARTTLS).
        let tls_rds = if t.needs_rt_tls {
            "if __ray_tls_get(h).is_some() { return __ray_socket_read_bytes(h).map(|b| Rc::<str>::from(String::from_utf8_lossy(&b).into_owned())); }\n    "
        } else {
            ""
        };
        // Búfer de lectura por HILO, no por llamada. Antes era `let mut buf = [0u8; 65536]` en la
        // pila, y costaba por partida doble: (1) Rust lo inicializa a cero, así que cada hilo TOCABA
        // las 16 páginas enteras en su primer `read` → residentes para siempre (~45 KB/conexión
        // medidos: 59→50 MB de RSS a -c 200); (2) hundía la pila 64 KiB, lo que fijaba un suelo de
        // ~56 KiB de pila por conexión. Con el búfer fuera, el servidor sobrevive con la pila mínima
        // que macOS concede (pedida de 8 KiB, concedida de 28; la pila realmente tocada queda acotada
        // en 4-12 KiB por la bisección), que es el dato que faltaba para dimensionar corrutinas de
        // pila propia (docs/diseno-concurrencia-nativa.md §3c).
        // No es reentrante a propósito: no hay `socket_read` anidado dentro de otro en el mismo hilo.
        out.push_str("thread_local! { static __RAY_RDBUF: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0u8; 65536]); }\n");
        // IDEAS §64: ¿sigue el handle en el registro? Lo consultan las lecturas SOLO en EOF y al
        // despertar de un park (nunca en el camino caliente con datos): un close cross-fibra ya
        // hizo shutdown del fd (ver __ray_close) y este re-chequeo convierte ese despertar en
        // Err("invalid handle: h") — byte-idéntico a la VM — en vez de un Ok("") ambiguo o un
        // re-park eterno.
        out.push_str("fn __ray_handle_open(h: i64) -> bool { __ray_reg().lock().unwrap().open.contains_key(&h) }\n");
        if t.fibers {
            // F2: lectura no-bloqueante que APARCA LA FIBRA en WouldBlock. El intento va dentro del
            // préstamo de __RAY_RDBUF y el park FUERA (una fibra puede reanudar en otro worker; el
            // préstamo no debe cruzar la cesión). El timeout de lectura (M56.4) vive aquí: en un
            // socket no-bloqueante SO_RCVTIMEO es inerte → plazo total por lectura contra el ctx
            // (__ray_rd_to), vencimiento = Err("read timeout"), byte-idéntico a la VM (READ_TIMEOUT_MSG).
            // EINTR también aparca: si había datos, el readiness dispara de inmediato.
            // M361 (raylb, PERFORMANCE.md §10): antes de aparcar NO se consulta el registro (su
            // mutex global costaba un 2,9 % de la CPU del worker por lectura): `__ray_close` hace
            // `shutdown(Both)` sobre el socket, así que un handle cerrado mientras la fibra aparca
            // despierta con EOF y la comprobación «¿sigue abierto?» del camino n == 0 da el mismo
            // «invalid handle» que la VM. La comprobación queda donde importa: una vez, al EOF.
            // §64: el intento de lectura devuelve además `n` — en EOF (n == 0) y antes de aparcar
            // se re-verifica el registro (__ray_handle_open): un close cross-fibra → Err("invalid
            // handle"), como la VM. El camino caliente (n > 0) no toca el lock global.
            let read_loop = |ok_expr: &str| {
                format!(
                    "    let fd = __ray_fd(&*s);\n    let to = __ray_rd_to(h);\n    let dl = if to > 0 {{ Some(std::time::Instant::now() + std::time::Duration::from_millis(to as u64)) }} else {{ None }};\n    loop {{\n        let res = __RAY_RDBUF.with(|__b| {{ let mut buf = __b.borrow_mut(); match r.read(&mut buf[..]) {{\n            Ok(n) => Some((n, Ok({ok_expr}))),\n            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => None,\n            Err(e) => Some((1, Err(Rc::<str>::from(e.to_string())))) }} }});\n        if let Some((n, v)) = res {{\n            if n == 0 && !__ray_handle_open(h) {{ return Err(Rc::<str>::from(format!(\"invalid handle: {{}}\", h))); }}\n            return v;\n        }}\n        let ms = match dl {{ None => 0, Some(d) => {{ let rem = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64; if rem <= 0 {{ return Err(Rc::<str>::from(\"read timeout\")); }} rem }} }};\n        if __ray_fwait_readable_timeout(fd, ms) {{ return Err(Rc::<str>::from(\"read timeout\")); }}\n    }}\n}}\n"
                )
            };
            write!(out, "fn __ray_socket_read(h: i64) -> Result<Rc<str>, Rc<str>> {{\n    {tls_rds}use std::io::Read; let s = __ray_sock_clone(h)?; let mut r = &*s;\n{}", read_loop("Rc::<str>::from(String::from_utf8_lossy(&buf[..n]).into_owned())")).unwrap();
            write!(out, "fn __ray_socket_read_bytes(h: i64) -> Result<Rc<[u8]>, Rc<str>> {{\n    {tls_rdb}use std::io::Read; let s = __ray_sock_clone(h)?; let mut r = &*s;\n{}", read_loop("Rc::<[u8]>::from(&buf[..n])")).unwrap();
            // raysec #234: el plazo de ESCRITURA del handle (__ray_wr_to) acota la escritura entera;
            // vencido → "write timeout", byte-idéntico a la VM (WRITE_TIMEOUT_MSG).
            write!(out, "fn __ray_socket_write(h: i64, bytes: &[u8]) -> Result<i64, Rc<str>> {{\n    {tls_wr}use std::io::Write; let s = __ray_sock_clone(h)?; let mut w = &*s;\n    let fd = __ray_fd(&*s); let mut off = 0;\n    let to = __ray_wr_to(h);\n    let dl = if to > 0 {{ Some(std::time::Instant::now() + std::time::Duration::from_millis(to as u64)) }} else {{ None }};\n    while off < bytes.len() {{ match w.write(&bytes[off..]) {{\n        Ok(0) => return Err(Rc::<str>::from(\"the connection closed during the write\")),\n        Ok(n) => off += n,\n        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {{ let ms = match dl {{ None => 0, Some(d) => {{ let rem = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64; if rem <= 0 {{ return Err(Rc::<str>::from(\"write timeout\")); }} rem }} }}; if __ray_fwait_writable_timeout(fd, ms) {{ return Err(Rc::<str>::from(\"write timeout\")); }} }}\n        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {{}}\n        Err(e) => return Err(Rc::<str>::from(e.to_string())) }} }}\n    Ok(bytes.len() as i64)\n}}\n").unwrap();
        } else {
            // §64 (también en hilo-por-tarea): en EOF se re-verifica el registro — un close desde
            // otra tarea hizo shutdown del fd (el read bloqueado despierta con Ok(0)) y debe
            // reportarse como Err("invalid handle"), no como un fin de stream normal.
            // M182: el plazo de lectura (SO_RCVTIMEO en hilo-por-tarea) vence como WouldBlock (unix) o
            // TimedOut (Windows, WSAETIMEDOUT 10060): ambos son el "read timeout" estable de la VM.
            write!(out, "fn __ray_socket_read(h: i64) -> Result<Rc<str>, Rc<str>> {{ {tls_rds}use std::io::Read; let s = __ray_sock_clone(h)?; let mut r = &*s; __RAY_RDBUF.with(|__b| {{ let mut buf = __b.borrow_mut(); match r.read(&mut buf[..]) {{ Ok(0) if !__ray_handle_open(h) => Err(Rc::<str>::from(format!(\"invalid handle: {{}}\", h))), Ok(n) => Ok(Rc::<str>::from(String::from_utf8_lossy(&buf[..n]).into_owned())), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => Err(Rc::<str>::from(\"read timeout\")), Err(e) => Err(Rc::<str>::from(e.to_string())) }} }}) }}\n").unwrap();
            write!(out, "fn __ray_socket_read_bytes(h: i64) -> Result<Rc<[u8]>, Rc<str>> {{ {tls_rdb}use std::io::Read; let s = __ray_sock_clone(h)?; let mut r = &*s; __RAY_RDBUF.with(|__b| {{ let mut buf = __b.borrow_mut(); match r.read(&mut buf[..]) {{ Ok(0) if !__ray_handle_open(h) => Err(Rc::<str>::from(format!(\"invalid handle: {{}}\", h))), Ok(n) => Ok(Rc::<[u8]>::from(&buf[..n])), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => Err(Rc::<str>::from(\"read timeout\")), Err(e) => Err(Rc::<str>::from(e.to_string())) }} }}) }}\n").unwrap();
            // raysec #234: SO_SNDTIMEO (set_write_timeout, sockets bloqueantes) vence como WouldBlock
            // (unix) o TimedOut (Windows): el "write timeout" estable de la VM.
            write!(out, "fn __ray_socket_write(h: i64, bytes: &[u8]) -> Result<i64, Rc<str>> {{ {tls_wr}use std::io::Write; let s = __ray_sock_clone(h)?; let mut w = &*s; let mut off = 0; while off < bytes.len() {{ match w.write(&bytes[off..]) {{ Ok(0) => return Err(Rc::<str>::from(\"the connection closed during the write\")), Ok(n) => off += n, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => return Err(Rc::<str>::from(\"write timeout\")), Err(e) => return Err(Rc::<str>::from(e.to_string())) }} }} Ok(bytes.len() as i64) }}\n").unwrap();
        }
        out.push_str(concat!(
            "fn __ray_local_port(h: i64) -> i64 {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get(&h) { Some(__RayHandle::Tcp(s)) => s.local_addr().map(|a| a.port() as i64).unwrap_or(0), Some(__RayHandle::Listener(l)) => l.local_addr().map(|a| a.port() as i64).unwrap_or(0), Some(__RayHandle::Udp(s)) => s.local_addr().map(|a| a.port() as i64).unwrap_or(0), _ => 0 } }\n",
            ));
        // M123: la dirección del peer de una conexión TCP/TLS (intercept a nivel de wrapper →
        // Result nativo). El brazo TLS solo se splicea si el programa usa TLS (needs_rt_tls),
        // igual que en socket_read_bytes.
        let tls_peer = if t.needs_rt_tls {
            "Some(__RayHandle::Tls(a)) => a.lock().unwrap().peer_addr().map(|p| Rc::<str>::from(p.to_string())).map_err(|e| Rc::<str>::from(e.to_string())), "
        } else {
            ""
        };
        // M130: half-close — shutdown(SHUT_WR) de una conexión TCP (mismos errores que la VM).
        out.push_str(concat!(
            "fn __ray_shutdown_write(h: i64) -> Result<i64, Rc<str>> {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get(&h) { Some(__RayHandle::Tcp(s)) => s.shutdown(std::net::Shutdown::Write).map(|_| 0).map_err(|e| Rc::<str>::from(e.to_string())),\n",
            "        Some(_) => Err(Rc::<str>::from(format!(\"handle {} is not a TCP socket\", h))), None => Err(Rc::<str>::from(format!(\"invalid handle: {}\", h))) } }\n",
        ));
        write!(out, "fn __ray_peer_addr(h: i64) -> Result<Rc<str>, Rc<str>> {{\n    let reg = __ray_reg().lock().unwrap();\n    match reg.open.get(&h) {{ Some(__RayHandle::Tcp(s)) => s.peer_addr().map(|p| Rc::<str>::from(p.to_string())).map_err(|e| Rc::<str>::from(e.to_string())), {tls_peer}Some(_) => Err(Rc::<str>::from(format!(\"handle {{}} is not a TCP/TLS socket\", h))), None => Err(Rc::<str>::from(format!(\"invalid handle: {{}}\", h))) }} }}\n").unwrap();
        // M203: TCP_NODELAY (total; TLS nativo queda fuera — su socket vive dentro de la sesión).
        out.push_str("fn __ray_set_nodelay(h: i64, on: bool) { let reg = __ray_reg().lock().unwrap(); if let Some(__RayHandle::Tcp(s)) = reg.open.get(&h) { let _ = s.set_nodelay(on); } }\n");
        // M207: SO_KEEPALIVE (la std de Rust no lo expone → setsockopt a mano, como en builtins.rs).
        out.push_str(concat!(
            "#[cfg(unix)] fn __ray_keepalive_raw(s: &std::net::TcpStream, on: bool) { use std::os::fd::AsRawFd; unsafe extern \"C\" { fn setsockopt(fd: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: u32) -> i32; }\n",
            "    #[cfg(target_os = \"linux\")] const SOL: i32 = 1; #[cfg(target_os = \"linux\")] const KA: i32 = 9; #[cfg(not(target_os = \"linux\"))] const SOL: i32 = 0xffff; #[cfg(not(target_os = \"linux\"))] const KA: i32 = 0x0008;\n",
            "    let v: i32 = if on { 1 } else { 0 }; unsafe { setsockopt(s.as_raw_fd(), SOL, KA, &v as *const i32 as *const core::ffi::c_void, 4); } }\n",
            "#[cfg(windows)] fn __ray_keepalive_raw(s: &std::net::TcpStream, on: bool) { use std::os::windows::io::AsRawSocket; #[link(name = \"ws2_32\")] unsafe extern \"system\" { fn setsockopt(s: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32; }\n",
            "    let v: i32 = if on { 1 } else { 0 }; unsafe { setsockopt(s.as_raw_socket() as usize, 0xffff, 0x0008, &v as *const i32 as *const u8, 4); } }\n",
            "fn __ray_set_keepalive(h: i64, on: bool) { let reg = __ray_reg().lock().unwrap(); if let Some(__RayHandle::Tcp(s)) = reg.open.get(&h) { __ray_keepalive_raw(s, on); } }\n",
            // raystat #208: SO_SNDBUF/SO_RCVBUF — byte-idéntico a builtins::socket_set_buffer.
            "#[cfg(unix)] fn __ray_sock_buffer_raw(fd: i32, send: bool, bytes: i64) -> i64 { unsafe extern \"C\" { fn setsockopt(fd: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: u32) -> i32; fn getsockopt(fd: i32, level: i32, name: i32, value: *mut core::ffi::c_void, len: *mut u32) -> i32; }\n",
            "    #[cfg(any(target_os = \"linux\", target_os = \"android\"))] const OPTS: (i32, i32, i32) = (1, 7, 8); #[cfg(not(any(target_os = \"linux\", target_os = \"android\")))] const OPTS: (i32, i32, i32) = (0xffff, 0x1001, 0x1002);\n",
            "    let name = if send { OPTS.1 } else { OPTS.2 }; let v: i32 = bytes.clamp(0, i32::MAX as i64) as i32; let mut got: i32 = 0; let mut len: u32 = 4;\n",
            "    unsafe { if setsockopt(fd, OPTS.0, name, &v as *const i32 as *const core::ffi::c_void, 4) != 0 { return -1; } if getsockopt(fd, OPTS.0, name, &mut got as *mut i32 as *mut core::ffi::c_void, &mut len) != 0 { return -1; } } got as i64 }\n",
            "#[cfg(windows)] fn __ray_sock_buffer_raw(sock: usize, send: bool, bytes: i64) -> i64 { #[link(name = \"ws2_32\")] unsafe extern \"system\" { fn setsockopt(s: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32; fn getsockopt(s: usize, level: i32, name: i32, value: *mut u8, len: *mut i32) -> i32; }\n",
            "    let name = if send { 0x1001 } else { 0x1002 }; let v: i32 = bytes.clamp(0, i32::MAX as i64) as i32; let mut got: i32 = 0; let mut len: i32 = 4;\n",
            "    unsafe { if setsockopt(sock, 0xffff, name, &v as *const i32 as *const u8, 4) != 0 { return -1; } if getsockopt(sock, 0xffff, name, &mut got as *mut i32 as *mut u8, &mut len) != 0 { return -1; } } got as i64 }\n",
            "#[allow(dead_code)] fn __ray_sock_buffer(h: i64, send: bool, bytes: i64) -> i64 { let reg = __ray_reg().lock().unwrap();\n",
            "    #[cfg(unix)] { use std::os::fd::AsRawFd; let fd = match reg.open.get(&h) { Some(__RayHandle::Tcp(s)) => s.as_raw_fd(), Some(__RayHandle::Udp(s)) => s.as_raw_fd(), _ => return -1 }; __ray_sock_buffer_raw(fd, send, bytes) }\n",
            "    #[cfg(windows)] { use std::os::windows::io::AsRawSocket; let fd = match reg.open.get(&h) { Some(__RayHandle::Tcp(s)) => s.as_raw_socket() as usize, Some(__RayHandle::Udp(s)) => s.as_raw_socket() as usize, _ => return -1 }; __ray_sock_buffer_raw(fd, send, bytes) }\n",
            "    #[cfg(not(any(unix, windows)))] { let _ = (reg, send, bytes); -1 } }\n",
        ));
        if t.fibers {
            // F2: en no-bloqueante SO_RCVTIMEO es inerte — el plazo se guarda por handle (__ray_rd_to) y
            // lo aplica el park de la lectura (wait_readable_timeout). ms <= 0 lo quita, como hoy.
            // raystat #207: el plazo es del HANDLE (lo pone una fibra y lo respeta la que lee en otro
            // worker), no del ctx de la fibra. Sin plazos puestos, la lectura no toca el lock.
            out.push_str(concat!(
                "static __RAY_RD_TO_N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);\n",
                "fn __ray_rd_to_map() -> &'static std::sync::RwLock<std::collections::HashMap<i64, i64>> { static M: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<i64, i64>>> = std::sync::OnceLock::new(); M.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new())) }\n",
                "fn __ray_rd_to(h: i64) -> i64 { if __RAY_RD_TO_N.load(std::sync::atomic::Ordering::Acquire) == 0 { return 0; } __ray_rd_to_map().read().unwrap().get(&h).copied().unwrap_or(0) }\n",
                "fn __ray_rd_to_clear(h: i64) { if __RAY_RD_TO_N.load(std::sync::atomic::Ordering::Acquire) == 0 { return; } let mut m = __ray_rd_to_map().write().unwrap(); if m.remove(&h).is_some() { __RAY_RD_TO_N.fetch_sub(1, std::sync::atomic::Ordering::AcqRel); } }\n",
                "fn __ray_set_read_timeout(h: i64, ms: i64) { let mut m = __ray_rd_to_map().write().unwrap(); if ms <= 0 { if m.remove(&h).is_some() { __RAY_RD_TO_N.fetch_sub(1, std::sync::atomic::Ordering::AcqRel); } } else if m.insert(h, ms).is_none() { __RAY_RD_TO_N.fetch_add(1, std::sync::atomic::Ordering::AcqRel); } }\n",
                // raysec #234: la misma tabla para el plazo de ESCRITURA (lo aplica el park de
                // __ray_socket_write / write_all_deadlines). Sin plazos puestos, no toca el lock.
                "static __RAY_WR_TO_N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);\n",
                "fn __ray_wr_to_map() -> &'static std::sync::RwLock<std::collections::HashMap<i64, i64>> { static M: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<i64, i64>>> = std::sync::OnceLock::new(); M.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new())) }\n",
                "fn __ray_wr_to(h: i64) -> i64 { if __RAY_WR_TO_N.load(std::sync::atomic::Ordering::Acquire) == 0 { return 0; } __ray_wr_to_map().read().unwrap().get(&h).copied().unwrap_or(0) }\n",
                "fn __ray_wr_to_clear(h: i64) { if __RAY_WR_TO_N.load(std::sync::atomic::Ordering::Acquire) == 0 { return; } let mut m = __ray_wr_to_map().write().unwrap(); if m.remove(&h).is_some() { __RAY_WR_TO_N.fetch_sub(1, std::sync::atomic::Ordering::AcqRel); } }\n",
                "fn __ray_set_write_timeout(h: i64, ms: i64) { let mut m = __ray_wr_to_map().write().unwrap(); if ms <= 0 { if m.remove(&h).is_some() { __RAY_WR_TO_N.fetch_sub(1, std::sync::atomic::Ordering::AcqRel); } } else if m.insert(h, ms).is_none() { __RAY_WR_TO_N.fetch_add(1, std::sync::atomic::Ordering::AcqRel); } }\n",
            ));
        } else {
            out.push_str(concat!(
            "fn __ray_set_read_timeout(h: i64, ms: i64) {\n",
            "    let d = if ms <= 0 { None } else { Some(std::time::Duration::from_millis(ms as u64)) };\n",
            // M96c: mismo fast-path que __ray_sock_clone — si ya está en la caché de ESTE hilo, ni
            // toca el lock global (es el llamador más frecuente: una vez por ciclo de lectura).
            "    if let Some(s) = __RAY_SOCK_CACHE.with(|c| c.borrow().get(&h).cloned()) { let _ = s.set_read_timeout(d); return; }\n",
            ));
            // Un handle que ya subió a TLS: el plazo va al socket de la sesión. Sin esto no se
            // podía poner ni QUITAR un plazo tras `tls_upgrade` (el SO_RCVTIMEO puesto antes se
            // quedaba para siempre). Va DESPUÉS del fast-path de TCP, que es el camino caliente.
            if t.needs_rt_tls {
                // `try_lock`: si otra tarea está bloqueada leyendo de esta sesión tiene el candado
                // cogido; esperar aquí colgaría también a quien pone el plazo. En ese caso no se
                // hace nada, como antes de este cambio.
                out.push_str("    if let Some(__t) = __ray_tls_get(h) { if let Ok(g) = __t.try_lock() { let _ = g.set_read_timeout(d); } return; }\n");
            }
            out.push_str(concat!(
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get(&h) {\n",
            "        Some(__RayHandle::Tcp(s)) => { let s2 = std::sync::Arc::clone(s); let _ = s2.set_read_timeout(d); drop(reg);\n",
            "            __RAY_SOCK_CACHE.with(|c| { c.borrow_mut().insert(h, s2); }); }\n",
            // M121: el timeout de lectura aplica también a UDP (SO_RCVTIMEO real: hilo-por-tarea
            // usa el recv bloqueante, y la espera vencida se mapea a "read timeout" en el recv).
            "        Some(__RayHandle::Udp(s)) => { let _ = s.set_read_timeout(d); }\n",
            // M306 (#14): un listener no tiene SO_RCVTIMEO para accept (BSD lo ignora): el plazo se
            // guarda y `__ray_tcp_accept` lo aplica a mano (accept no bloqueante + espera corta).
            "        Some(__RayHandle::Listener(_)) => { drop(reg); __RAY_LST_TO.with(|m| { let mut m = m.borrow_mut(); if ms <= 0 { m.remove(&h); } else { m.insert(h, ms); } }); }\n",
            "        _ => {}\n",
            "    } }\n",
            "thread_local! { static __RAY_LST_TO: std::cell::RefCell<std::collections::HashMap<i64, i64>> = std::cell::RefCell::new(std::collections::HashMap::new()); }\n",
            // raysec #234: el plazo de escritura, SO_SNDTIMEO real (sockets bloqueantes).
            "fn __ray_set_write_timeout(h: i64, ms: i64) {\n",
            "    let d = if ms <= 0 { None } else { Some(std::time::Duration::from_millis(ms as u64)) };\n",
            "    if let Some(s) = __RAY_SOCK_CACHE.with(|c| c.borrow().get(&h).cloned()) { let _ = s.set_write_timeout(d); return; }\n",
            ));
            if t.needs_rt_tls {
                out.push_str("    if let Some(__t) = __ray_tls_get(h) { if let Ok(g) = __t.try_lock() { let _ = g.set_write_timeout(d); } return; }\n");
            }
            out.push_str(concat!(
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get(&h) {\n",
            "        Some(__RayHandle::Tcp(s)) => { let _ = s.set_write_timeout(d); }\n",
            "        _ => {}\n",
            "    } }\n",
            ));
        }
        out.push_str(concat!(
            // UDP: los primitivos devuelven ARREGLOS ETIQUETADOS (bind/send → [\"ok\"/\"err\", ...]; recv →
            // [b\"ok\"/b\"err\", host, port, data]) que los wrappers de raylang (udp.ray) parsean. recv es
            // BLOQUEANTE (con hilos de SO reales; la VM usa no-bloqueante + scheduler → mismo efecto).
        ));
        // F4 (--fibers): UDP no-bloqueante — recv_from aparca la FIBRA hasta que haya datagrama
        // (como la cesión M20.11 de la VM); send_to aparca en el raro buffer-lleno. Sin fibras,
        // el modelo bloqueante de siempre.
        if t.fibers {
            out.push_str(concat!(
                "fn __ray_udp_bind(host: &str, port: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    match std::net::UdpSocket::bind((host, port as u16)) {\n",
                "        Ok(s) => { let _ = s.set_nonblocking(true); let id = __ray_reg_insert(__RayHandle::Udp(s)); Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string())])) }\n",
                "        Err(e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.to_string())])) } }\n",
                "fn __ray_udp_clone(h: i64) -> Option<std::net::UdpSocket> { let reg = __ray_reg().lock().unwrap(); match reg.open.get(&h) { Some(__RayHandle::Udp(s)) => s.try_clone().ok().map(|c| { let _ = c.set_nonblocking(true); c }), _ => None } }\n",
                "fn __ray_udp_send_to(h: i64, host: &str, port: i64, data: &[u8]) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    let r = match __ray_udp_clone(h) { Some(s) => { let fd = __ray_fd(&s); loop {\n",
                "        match s.send_to(data, (host, port as u16)) {\n",
                "            Ok(n) => break Ok(n),\n",
                "            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => __ray_fwait_writable(fd),\n",
                "            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}\n",
                "            Err(e) => break Err(e.to_string()) } } }, None => Err(format!(\"handle {} is not a UDP socket\", h)) };\n",
                "    match r { Ok(n) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(n.to_string())])), Err(e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e)])) } }\n",
                // M121: el timeout de lectura por handle (__ray_rd_to, como TCP) — sin plazo,
                // aparcado indefinido (wait_readable); con plazo, wait_readable_timeout y al vencer
                // el error estable "read timeout" (byte-idéntico a VM/intérprete).
                "fn __ray_udp_recv_from(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
                "    match __ray_udp_clone(h) {\n",
                "        Some(s) => { let fd = __ray_fd(&s); let mut buf = vec![0u8; 65536];\n",
                "            let to = __ray_rd_to(h);\n",
                "            let dl = if to > 0 { Some(std::time::Instant::now() + std::time::Duration::from_millis(to as u64)) } else { None };\n",
                "            loop {\n",
                "            match s.recv_from(&mut buf) {\n",
                "                Ok((n, addr)) => { buf.truncate(n); break Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(addr.ip().to_string().as_bytes()), Rc::<[u8]>::from(addr.port().to_string().as_bytes()), Rc::<[u8]>::from(&buf[..])])); }\n",
                "                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {\n",
                "                    match dl {\n",
                "                        None => __ray_fwait_readable(fd),\n",
                "                        Some(d) => {\n",
                "                            let rem = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64;\n",
                "                            if rem <= 0 || __ray_fwait_readable_timeout(fd, rem) { break Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(&b\"read timeout\"[..])])); }\n",
                "                        }\n",
                "                    }\n",
                "                }\n",
                "                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}\n",
                "                Err(e) => break Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(e.to_string().as_bytes())])) } } }\n",
                "        None => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(format!(\"handle {} is not a UDP socket\", h).as_bytes())])) } }\n",
            ));
        } else {
            out.push_str(concat!(
                "fn __ray_udp_bind(host: &str, port: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    match std::net::UdpSocket::bind((host, port as u16)) {\n",
                "        Ok(s) => { let id = __ray_reg_insert(__RayHandle::Udp(s)); Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string())])) }\n",
                "        Err(e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.to_string())])) } }\n",
                "fn __ray_udp_clone(h: i64) -> Option<std::net::UdpSocket> { let reg = __ray_reg().lock().unwrap(); match reg.open.get(&h) { Some(__RayHandle::Udp(s)) => s.try_clone().ok().map(|c| { let _ = c.set_nonblocking(true); c }), _ => None } }\n",
                "fn __ray_udp_send_to(h: i64, host: &str, port: i64, data: &[u8]) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    let r = match __ray_udp_clone(h) { Some(s) => s.send_to(data, (host, port as u16)).map_err(|e| e.to_string()), None => Err(format!(\"handle {} is not a UDP socket\", h)) };\n",
                "    match r { Ok(n) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(n.to_string())])), Err(e) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e)])) } }\n",
                // M121: con SO_RCVTIMEO (set_read_timeout), la espera vencida llega como
                // WouldBlock/TimedOut (según SO) → el error estable "read timeout".
                "fn __ray_udp_recv_from(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
                "    match __ray_udp_clone(h) {\n",
                "        Some(s) => { let mut buf = vec![0u8; 65536]; match s.recv_from(&mut buf) {\n",
                "            Ok((n, addr)) => { buf.truncate(n); Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(addr.ip().to_string().as_bytes()), Rc::<[u8]>::from(addr.port().to_string().as_bytes()), Rc::<[u8]>::from(&buf[..])])) }\n",
                "            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(&b\"read timeout\"[..])])),\n",
                "            Err(e) => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(e.to_string().as_bytes())])) } }\n",
                "        None => Rc::new(std::cell::RefCell::new(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(format!(\"handle {} is not a UDP socket\", h).as_bytes())])) } }\n",
            ));
        }
    }
    // Helpers de TLS (P2.b Paso 1), solo si el programa usa TLS. El binario transpilado hace I/O TLS
    // BLOQUEANTE (hilos reales) vía `ray_runtime::tls` — a diferencia de la VM (no-bloqueante + fibras).
    // Los primitivos devuelven arreglos ETIQUETADOS (`["ok", handle]`/`["err", msg]`, como UDP); los
    // wrappers de `std/net.ray` los parsean a `Result`. accept/upgrade parten de un handle TCP: sacan su
    // `TcpStream` del registro y reinsertan la conexión TLS con el MISMO handle (como la VM).
    if t.needs_rt_tls {
        out.push_str(concat!(
            // M96g: mismo fast-path que M96c, aplicado al chequeo "¿es TLS este handle?" — se
            // consulta en CADA lectura/escritura de socket (incluso sobre una conexión plana,
            // para saber si despachar a TLS antes de la vía TCP), y era el mayor contribuyente
            // del profiling de la ronda anterior (339 apariciones — ver §13). Mismo argumento de
            // solidez que M96c: una conexión la sirve siempre el mismo hilo. La única diferencia
            // con M96c: un handle SÍ puede cambiar de tipo en vivo (STARTTLS, `tls_accept`/
            // `tls_upgrade` insertan `Tls` donde antes había `Tcp`, mismo id) — por eso, a
            // diferencia del registro puro, esta caché se ACTUALIZA explícitamente en el sitio
            // del upgrade (mismo hilo que hizo el upgrade → mismo thread_local), en vez de solo
            // rellenarse perezosa en el primer acceso; así nunca queda una entrada "no es TLS"
            // stale tras un upgrade. Se cachea el resultado POSITIVO y el NEGATIVO (None) — el
            // caso caliente de un programa sin TLS en absoluto es que TODA lectura dé None.
        ));
        // F4 (--fibers): la caché "¿es TLS este handle?" viaja en el ctx de la fibra, no en el
        // hilo (mismo motivo que la caché de sockets: una entrada retenida en un worker ajeno
        // mantendría la sesión viva tras el close al migrar... aquí no hay migración, pero sí
        // muerte de la fibra dueña: el ctx cae con ella y la sesión se libera).
        if t.fibers {
            out.push_str(concat!(
                "fn __ray_tls_get(h: i64) -> Option<std::sync::Arc<std::sync::Mutex<ray_runtime::tls::TlsStream>>> {\n",
                "    if let Some(v) = __ray_ctx(|c| c.tls.get(&h).cloned()) { return v; }\n",
                "    let reg = __ray_reg().lock().unwrap();\n",
                "    let v = match reg.open.get(&h) { Some(__RayHandle::Tls(a)) => Some(a.clone()), _ => None };\n",
                "    drop(reg);\n",
                "    __ray_ctx(|c| { c.tls.insert(h, v.clone()); });\n",
                "    v\n}\n",
            ));
        } else {
            out.push_str(concat!(
                "thread_local! { static __RAY_TLS_CACHE: std::cell::RefCell<std::collections::HashMap<i64, Option<std::sync::Arc<std::sync::Mutex<ray_runtime::tls::TlsStream>>>>> = std::cell::RefCell::new(std::collections::HashMap::new()); }\n",
                "fn __ray_tls_get(h: i64) -> Option<std::sync::Arc<std::sync::Mutex<ray_runtime::tls::TlsStream>>> {\n",
                "    if let Some(v) = __RAY_TLS_CACHE.with(|c| c.borrow().get(&h).cloned()) { return v; }\n",
                "    let reg = __ray_reg().lock().unwrap();\n",
                "    let v = match reg.open.get(&h) { Some(__RayHandle::Tls(a)) => Some(a.clone()), _ => None };\n",
                "    drop(reg);\n",
                "    __RAY_TLS_CACHE.with(|c| { c.borrow_mut().insert(h, v.clone()); });\n",
                "    v\n}\n",
            ));
        }
        out.push_str(concat!(
            "fn __ray_tls_tag_ok(id: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> { Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string())])) }\n",
            "fn __ray_tls_tag_err(msg: String) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> { Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"err\"), Rc::<str>::from(msg)])) }\n",
            "fn __ray_tls_wrap(s: ray_runtime::tls::TlsStream) -> i64 { __ray_reg_insert(__RayHandle::Tls(std::sync::Arc::new(std::sync::Mutex::new(s)))) }\n",
        ));
        // F4 (--fibers): el socket de connect/connect_h2 nace aquí BLOQUEANTE (en connect_h2 el
        // handshake eager con complete_io bloquea el worker un instante, acotado) y pasa a
        // no-bloqueante al insertarse: toda I/O posterior aparca la fibra (read_wait/write_all_deadlines).
        if t.fibers {
            out.push_str(concat!(
                // M355: el dial TLS (connect + handshake bloqueantes) también en el pool bloqueante.
                "fn __ray_tls_connect(host: &str, port: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    let host = host.to_string();\n",
                "    match ray_runtime::fibers::run_blocking(move || ray_runtime::tls::connect(&host, port)) { Ok(s) => { let _ = s.set_nonblocking(true); __ray_tls_tag_ok(__ray_tls_wrap(s)) }, Err(e) => __ray_tls_tag_err(e) } }\n",
                "fn __ray_tls_connect_h2(host: &str, port: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    let host = host.to_string();\n",
                "    match ray_runtime::fibers::run_blocking(move || ray_runtime::tls::connect_h2(&host, port)) { Ok(s) => { let _ = s.set_nonblocking(true); __ray_tls_tag_ok(__ray_tls_wrap(s)) }, Err(e) => __ray_tls_tag_err(e) } }\n",
                "fn __ray_tls_connect_opts(host: &str, port: i64, protocols: &str, ca_pem: &str, insecure: bool) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    let (host, protocols, ca_pem) = (host.to_string(), protocols.to_string(), ca_pem.to_string());\n",
                "    match ray_runtime::fibers::run_blocking(move || ray_runtime::tls::connect_opts(&host, port, &protocols, &ca_pem, insecure)) { Ok(s) => { let _ = s.set_nonblocking(true); __ray_tls_tag_ok(__ray_tls_wrap(s)) }, Err(e) => __ray_tls_tag_err(e) } }\n",
            ));
        } else {
            out.push_str(concat!(
                "fn __ray_tls_connect(host: &str, port: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    match ray_runtime::tls::connect(host, port) { Ok(s) => __ray_tls_tag_ok(__ray_tls_wrap(s)), Err(e) => __ray_tls_tag_err(e) } }\n",
                "fn __ray_tls_connect_h2(host: &str, port: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    match ray_runtime::tls::connect_h2(host, port) { Ok(s) => __ray_tls_tag_ok(__ray_tls_wrap(s)), Err(e) => __ray_tls_tag_err(e) } }\n",
                "fn __ray_tls_connect_opts(host: &str, port: i64, protocols: &str, ca_pem: &str, insecure: bool) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
                "    match ray_runtime::tls::connect_opts(host, port, protocols, ca_pem, insecure) { Ok(s) => __ray_tls_tag_ok(__ray_tls_wrap(s)), Err(e) => __ray_tls_tag_err(e) } }\n",
            ));
        }
        out.push_str(concat!(
            // Saca el TcpStream del handle `h` (debe ser TCP), lo deja fuera del registro y lo devuelve.
            // También lo saca de la caché M96c (M96g): dejó de ser Tcp, una lectura futura no debe
            // reusar el Arc<TcpStream> viejo (aunque hoy nunca se llegaría a consultar: __ray_tls_get,
            // ya actualizado, despacha antes — esto es higiene, no un fix de un bug observable).
            // El mensaje del handle-no-Tcp difiere entre `accept`/`upgrade` en la VM (dos funciones
            // separadas, cada una con su texto — src/builtins.rs `tls_accept`/`tls_upgrade`); nativo
            // comparte esta única función, así que el mensaje viene por parámetro para dar el mismo
            // texto byte-a-byte según quién llame (cazado por `starttls_upgrade_native`, M96g).
            "fn __ray_tls_take_tcp(h: i64, not_tcp_msg: &str) -> Result<std::net::TcpStream, String> {\n",
            "    let mut reg = __ray_reg().lock().unwrap(); match reg.open.remove(&h) {\n",
        ));
        // La higiene de la caché de sockets según el modelo: ctx de fibra (--fibers) o thread-local.
        if t.fibers {
            // Los plazos del handle NO se tocan: el handle conserva su número al subir a TLS y el
            // plazo es suyo (así lo hace la VM). Antes se borraban aquí y un `set_read_timeout`
            // puesto antes de `tls_upgrade` se perdía en silencio.
            out.push_str("        Some(__RayHandle::Tcp(s)) => { drop(reg); __ray_ctx(|c| { c.socks.remove(&h); });\n");
            // Si no se puede obtener el socket (otro dueño y sin descriptores para duplicarlo),
            // el handle ya salió del registro: sus plazos se sueltan.
            out.push_str("            match std::sync::Arc::try_unwrap(s) { Ok(t) => Ok(t), Err(a) => a.try_clone().map_err(|e| { __ray_rd_to_clear(h); __ray_wr_to_clear(h); e.to_string() }) } }\n");
        } else {
            out.push_str("        Some(__RayHandle::Tcp(s)) => { drop(reg); __RAY_SOCK_CACHE.with(|c| { c.borrow_mut().remove(&h); });\n");
            out.push_str("            match std::sync::Arc::try_unwrap(s) { Ok(t) => Ok(t), Err(a) => a.try_clone().map_err(|e| e.to_string()) } }\n");
        }
        out.push_str(concat!(
            "        Some(other) => { reg.open.insert(h, other); Err(format!(\"handle {} {}\", h, not_tcp_msg)) }\n",
            "        None => Err(format!(\"invalid handle: {}\", h)) } }\n",
            "fn __ray_tls_accept_alpn(h: i64, cert: &str, key: &str, protocols: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let sock = match __ray_tls_take_tcp(h, \"is not an accepted TCP socket\") { Ok(s) => s, Err(e) => return __ray_tls_tag_err(e) };\n",
            "    match ray_runtime::tls::accept_alpn(sock, cert, key, protocols) {\n",
            "        Ok(s) => { let a = std::sync::Arc::new(std::sync::Mutex::new(s));\n",
            "            __ray_reg().lock().unwrap().open.insert(h, __RayHandle::Tls(a.clone()));\n",
        ));
        if t.fibers {
            out.push_str("            __ray_ctx(|c| { c.tls.insert(h, Some(a)); });\n");
        } else {
            out.push_str("            __RAY_TLS_CACHE.with(|c| { c.borrow_mut().insert(h, Some(a)); });\n");
        }
        out.push_str(concat!(
            "            __ray_tls_tag_ok(h) }\n",
        ));
        // Si la subida falla, el handle ya salió del registro: sus plazos se sueltan aquí (antes
        // los soltaba `__ray_tls_take_tcp`, que ahora los conserva para la sesión TLS).
        let tls_err_arm = if t.fibers {
            "        Err(e) => { __ray_rd_to_clear(h); __ray_wr_to_clear(h); __ray_tls_tag_err(e) } } }\n"
        } else {
            "        Err(e) => __ray_tls_tag_err(e) } }\n"
        };
        out.push_str(tls_err_arm);
        out.push_str(concat!(
            "fn __ray_tls_upgrade(h: i64, host: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> { __ray_tls_upgrade_with(h, host, false) }\n",
            // rayreq #250: `insecure` = sin verificar el certificado (`tls_upgrade_insecure`).
            "#[allow(dead_code)] fn __ray_tls_upgrade_with(h: i64, host: &str, insecure: bool) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let sock = match __ray_tls_take_tcp(h, \"is not a plain TCP socket\") { Ok(s) => s, Err(e) => return __ray_tls_tag_err(e) };\n",
            "    match if insecure { ray_runtime::tls::upgrade_insecure(sock, host) } else { ray_runtime::tls::upgrade(sock, host) } {\n",
            "        Ok(s) => { let a = std::sync::Arc::new(std::sync::Mutex::new(s));\n",
            "            __ray_reg().lock().unwrap().open.insert(h, __RayHandle::Tls(a.clone()));\n",
        ));
        if t.fibers {
            out.push_str("            __ray_ctx(|c| { c.tls.insert(h, Some(a)); });\n");
        } else {
            out.push_str("            __RAY_TLS_CACHE.with(|c| { c.borrow_mut().insert(h, Some(a)); });\n");
        }
        out.push_str(concat!(
            "            __ray_tls_tag_ok(h) }\n",
        ));
        out.push_str(tls_err_arm);
        // M124: el resumen del certificado del peer → arreglo etiquetado PLANO de strings
        // (["ok", subject, issuer, nb_ms, na_ms, san...]); el wrapper de std/net construye el
        // struct PeerCert (patrón stat). La lógica (conducir el handshake pendiente + parsear el
        // DER) vive en ray_runtime::tls::TlsStream::peer_cert_summary — el parseo X.509
        // (ray_runtime::x509) es el MISMO código que usa la VM → resumen byte-idéntico.
        out.push_str(concat!(
            // raygrpc #384: el protocolo ALPN negociado → ["ok", proto] / ["err", msg].
            "#[allow(dead_code)] fn __ray_tls_alpn(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    match __ray_tls_get(h) {\n",
            "        Some(t) => match t.lock().unwrap_or_else(|e| e.into_inner()).alpn() {\n",
            "            Ok(p) => Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(p)])),\n",
            "            Err(e) => __ray_tls_tag_err(e) }\n",
            "        None => __ray_tls_tag_err(format!(\"handle {} is not a TLS connection\", h)) } }\n",
            "fn __ray_tls_peer_cert(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    match __ray_tls_get(h) {\n",
            "        Some(t) => match t.lock().unwrap_or_else(|e| e.into_inner()).peer_cert_summary() {\n",
            "            Ok(s) => { let mut v: Vec<Rc<str>> = vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(s.subject), Rc::<str>::from(s.issuer), Rc::<str>::from(s.not_before_ms.to_string()), Rc::<str>::from(s.not_after_ms.to_string())];\n",
            "                v.extend(s.san.into_iter().map(Rc::<str>::from)); Rc::new(std::cell::RefCell::new(v)) }\n",
            "            Err(e) => __ray_tls_tag_err(e) }\n",
            "        None => __ray_tls_tag_err(format!(\"handle {} is not a TLS connection\", h)) } }\n",
            // raycert #379: la cadena del peer en DER → [b\"ok\", der…] / [b\"err\", msg].
            "fn __ray_tls_peer_chain(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    let r = match __ray_tls_get(h) {\n",
            "        Some(t) => t.lock().unwrap_or_else(|e| e.into_inner()).peer_chain_der(),\n",
            "        None => Err(format!(\"handle {} is not a TLS connection\", h)) };\n",
            "    Rc::new(std::cell::RefCell::new(match r {\n",
            "        Ok(chain) => std::iter::once(Rc::<[u8]>::from(&b\"ok\"[..])).chain(chain.into_iter().map(Rc::<[u8]>::from)).collect(),\n",
            "        Err(e) => vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(e.into_bytes())] })) }\n",
        ));
    }
    // Helpers de SQLite (P2.b Paso 2), solo si el programa usa SQLite. Los primitivos devuelven arreglos
    // ETIQUETADOS que los wrappers de `db/sqlite.ray` parsean: open → ["ok", handle]/["err", msg]; exec →
    // ["ok", n_afectadas]/["err", msg]; query → ["ok", ncols, celda0, celda1, …]/["err", msg]. La conexión
    // vive en el registro (variante Sqlite); exec/query la toman PRESTADA (`__ray_sqlite_call`).
    if t.needs_rt_sqlite {
        out.push_str(concat!(
            "fn __ray_sqlite_tag(v: Vec<Rc<str>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> { Rc::new(std::cell::RefCell::new(v)) }\n",
            "fn __ray_sqlite_err(msg: String) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> { __ray_sqlite_fields(ray_runtime::sqlite::tagged_err(msg)) }\n",
            // La respuesta etiquetada de cada primitivo la compone `ray_runtime::sqlite::Conn` (la
            // misma que usa la VM): aquí solo se envuelve cada campo.
            "fn __ray_sqlite_fields(v: Vec<String>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> { __ray_sqlite_tag(v.into_iter().map(Rc::<str>::from).collect()) }\n",
            "fn __ray_sqlite_open(path: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    match ray_runtime::sqlite::open(path) { Ok(c) => { let id = __ray_reg_insert(__RayHandle::Sqlite(Some(c))); __ray_sqlite_tag(vec![Rc::<str>::from(\"ok\"), Rc::<str>::from(id.to_string())]) } Err(e) => __ray_sqlite_err(e) } }\n",
            // Colecta los parámetros [string] a Vec<String> para la firma de ray_runtime::sqlite.
            "fn __ray_sqlite_params(params: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Vec<String> { params.borrow().iter().map(|s| s.to_string()).collect() }\n",
            // ray-sublime #582: el gemelo de `with_sqlite` de la VM. La conexión SALE del registro
            // mientras corre la consulta y vuelve al acabar (también si desenrolla); el registro
            // solo se toma para sacarla y devolverla. Quien pide una conexión prestada espera a
            // que vuelva; un handle cerrado durante la consulta cierra la conexión al volver.
            "static __RAY_SQLITE_RETURNED: std::sync::Condvar = std::sync::Condvar::new();\n",
            "struct __RaySqliteLoan { handle: i64, conn: Option<ray_runtime::sqlite::Conn>, offloaded: bool }\n",
            "impl Drop for __RaySqliteLoan {\n",
            "    fn drop(&mut self) {\n",
            "        let mut conn = self.conn.take();\n",
            "        {\n",
            "            let mut reg = __ray_reg().lock().unwrap_or_else(|e| e.into_inner());\n",
            "            if let Some(__RayHandle::Sqlite(slot)) = reg.open.get_mut(&self.handle) { *slot = conn.take(); }\n",
            "        }\n",
            "        if self.offloaded { ray_runtime::sqlite::note_offloaded(self.handle, false); }\n",
            "        __RAY_SQLITE_RETURNED.notify_all();\n",
            "        drop(conn);\n",
            "    }\n",
            "}\n",
            "fn __ray_sqlite_call(h: i64, sql: &str, call: impl FnOnce(&ray_runtime::sqlite::Conn, &str) -> Vec<String> + Send + 'static) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let loan = {\n",
            "        let mut reg = __ray_reg().lock().unwrap();\n",
            "        loop {\n",
            "            match reg.open.get_mut(&h) {\n",
            "                Some(__RayHandle::Sqlite(slot)) => match slot.take() {\n",
            "                    Some(conn) => {\n",
            "                        let offloaded = __ray_sqlite_offloads(&conn);\n",
            "                        if offloaded { ray_runtime::sqlite::note_offloaded(h, true); }\n",
            "                        break __RaySqliteLoan { handle: h, conn: Some(conn), offloaded };\n",
            "                    }\n",
            // Prestada a una llamada que corre en el pool (puede tardar segundos): la fibra
            // se aparca y reintenta, en vez de bloquear su hilo.
            "                    None if __ray_sqlite_parks(h) => { drop(reg); __ray_sqlite_pause(); reg = __ray_reg().lock().unwrap(); }\n",
            "                    None => reg = __RAY_SQLITE_RETURNED.wait(reg).unwrap(),\n",
            "                },\n",
            "                Some(_) => return __ray_sqlite_err(\"the handle is not a SQLite connection\".to_string()),\n",
            "                None => return __ray_sqlite_err(\"invalid or already closed handle\".to_string()),\n",
            "            }\n",
            "        }\n",
            "    };\n",
            "    __ray_sqlite_fields(__ray_sqlite_run(loan, sql, call))\n",
            "}\n",
            "fn __ray_sqlite_exec(h: i64, sql: &str, params: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let p = __ray_sqlite_params(params);\n",
            "    __ray_sqlite_call(h, sql, move |c, sql| c.exec_tagged(sql, &p)) }\n",
            // rayreq #248: exec con parámetros NULL (máscara 'n'/'v' por parámetro).
            "fn __ray_sqlite_exec_opt(h: i64, sql: &str, params: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, nulls: &str) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let p = __ray_sqlite_params(params); if nulls.len() != p.len() { return __ray_sqlite_err(\"sqlite: the NULL mask does not match the parameters\".to_string()); }\n",
            "    let opt: Vec<Option<String>> = p.into_iter().zip(nulls.bytes()).map(|(v, m)| if m == b'n' { None } else { Some(v) }).collect();\n",
            "    __ray_sqlite_call(h, sql, move |c, sql| c.exec_opt_tagged(sql, &opt)) }\n",
            // M347 (rayauth R6): la variante con máscara de NULL ('n'/'v' por celda), misma etiqueta que la VM.
            "fn __ray_sqlite_query_nulls(h: i64, sql: &str, params: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let p = __ray_sqlite_params(params);\n",
            "    __ray_sqlite_call(h, sql, move |c, sql| c.query_nulls_tagged(sql, &p)) }\n",
            // ray-sublime #581: la variante con los nombres de las columnas delante de la máscara.
            "fn __ray_sqlite_query_columns(h: i64, sql: &str, params: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let p = __ray_sqlite_params(params);\n",
            "    __ray_sqlite_call(h, sql, move |c, sql| c.query_columns_tagged(sql, &p)) }\n",
            "fn __ray_sqlite_query(h: i64, sql: &str, params: &Rc<std::cell::RefCell<Vec<Rc<str>>>>) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let p = __ray_sqlite_params(params);\n",
            "    __ray_sqlite_call(h, sql, move |c, sql| c.query_tagged(sql, &p)) }\n",
        ));
        // ray-sublime #582: una conexión con `sqlite.offload(c, true)` corre sus llamadas en el
        // pool de bloqueantes y aparca la fibra (como `process.run` y un `extern … blocking`).
        // El PRÉSTAMO entero viaja al hilo del pool, que es quien devuelve la conexión al acabar
        // (con el dominio de la fibra puesto, porque el registro es por dominio). No la puede
        // devolver la fibra al despertar: otras fibras que esperan esa conexión bloquean su hilo
        // en la `Condvar`, y si ocuparan todos los hilos la fibra dueña no tendría dónde correr.
        if t.fibers {
            out.push_str(concat!(
                "fn __ray_sqlite_offloads(conn: &ray_runtime::sqlite::Conn) -> bool { conn.offloads() && ray_runtime::fibers::in_fiber() }\n",
                "fn __ray_sqlite_parks(h: i64) -> bool { ray_runtime::fibers::in_fiber() && ray_runtime::sqlite::is_offloaded(h) }\n",
                "fn __ray_sqlite_pause() { ray_runtime::fibers::sleep_ms(1) }\n",
                "struct __RayDomainSwap(u64);\n",
                "impl Drop for __RayDomainSwap { fn drop(&mut self) { __ray_set_domain(self.0); } }\n",
                "fn __ray_sqlite_run(loan: __RaySqliteLoan, sql: &str, call: impl FnOnce(&ray_runtime::sqlite::Conn, &str) -> Vec<String> + Send + 'static) -> Vec<String> {\n",
                "    if !loan.offloaded { return match &loan.conn { Some(conn) => call(conn, sql), None => unreachable!() }; }\n",
                "    let sql = sql.to_string();\n",
                "    let domain = __ray_domain();\n",
                "    ray_runtime::fibers::run_blocking(move || {\n",
                "        let _restore = __RayDomainSwap(__ray_domain());\n",
                "        __ray_set_domain(domain);\n",
                "        let loan = loan;\n",
                "        match &loan.conn { Some(conn) => call(conn, &sql), None => unreachable!() }\n",
                "    })\n",
                "}\n",
            ));
        } else {
            out.push_str(concat!(
                "fn __ray_sqlite_offloads(_conn: &ray_runtime::sqlite::Conn) -> bool { false }\n",
                "fn __ray_sqlite_parks(_h: i64) -> bool { false }\n",
                "fn __ray_sqlite_pause() {}\n",
                "fn __ray_sqlite_run(loan: __RaySqliteLoan, sql: &str, call: impl FnOnce(&ray_runtime::sqlite::Conn, &str) -> Vec<String> + Send + 'static) -> Vec<String> {\n",
                "    match &loan.conn { Some(conn) => call(conn, sql), None => unreachable!() }\n",
                "}\n",
            ));
        }
    }
    // Helper de procesos del SO (M100, IDEAS §53.8), solo si el programa usa `__run`. Llama al MISMO
    // `ray_runtime::process` que la VM (run_opts_from_flat/run_encoded) → paridad por construcción;
    // aquí solo el marshalling de los tipos transpilados. raycron #201: bajo fibras, la espera al hijo
    // va al pool bloqueante (como `fs.sync`) y la fibra se aparca; antes bloqueaba el hilo del worker
    // y congelaba a las fibras hermanas mientras durase el proceso.
    if t.needs_rt_process {
        out.push_str(concat!(
            "#[allow(clippy::too_many_arguments)]\n",
            "fn __ray_run(program: &str, args: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, dir: &str, env: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, env_clear: bool, stdin: &[u8], has_stdin: bool, timeout_ms: i64, max_output: i64, merge_output: bool) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    let args: Vec<String> = args.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let env: Vec<String> = env.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let opts = ray_runtime::process::run_opts_from_flat(dir, env, env_clear, stdin, has_stdin, false, timeout_ms, max_output, merge_output);\n",
        ));
        if t.fibers {
            out.push_str("    let program = program.to_string();\n    let encoded = ray_runtime::fibers::run_blocking(move || ray_runtime::process::run_encoded(&program, &args, &opts));\n");
        } else {
            out.push_str("    let encoded = ray_runtime::process::run_encoded(program, &args, &opts);\n");
        }
        out.push_str(concat!(
            "    let elems: Vec<Rc<[u8]>> = encoded.into_iter().map(|b| Rc::<[u8]>::from(&b[..])).collect();\n",
            "    Rc::new(std::cell::RefCell::new(elems)) }\n",
        ));
        // M100 v2 (IDEAS §53.9): el gemelo nativo de los primitivos del streaming. Los tags y los
        // mensajes son byte-idénticos a los de la VM (builtins.rs: proc_spawn_encoded/
        // proc_try_wait_encoded); el aparcado de la fibra vive en __ray_pipe_read.
        out.push_str(concat!(
            "fn __ray_proc_tag(v: Vec<Rc<[u8]>>) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> { Rc::new(std::cell::RefCell::new(v)) }\n",
            "fn __ray_proc_err(msg: String) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> { __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"err\"[..]), Rc::<[u8]>::from(msg.as_bytes())]) }\n",
            "#[allow(clippy::too_many_arguments)]\n",
            "fn __ray_proc_spawn(program: &str, args: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, dir: &str, env: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, env_clear: bool, stdin: &[u8], has_stdin: bool, stdin_open: bool, merge_output: bool) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    let args: Vec<String> = args.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let env: Vec<String> = env.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let opts = ray_runtime::process::run_opts_from_flat(dir, env, env_clear, stdin, has_stdin, stdin_open, 0, 0, merge_output);\n",
            "    match ray_runtime::process::spawn_streamed(program, &args, &opts) {\n",
            "        Ok(s) => {\n",
            "            let h_child = __ray_reg_insert(__RayHandle::Child(s.child));\n",
            "            let h_in = s.stdin.map_or(-1, |f| __ray_reg_insert(__RayHandle::PipeW(std::sync::Arc::new(f))));\n",
            "            let h_out = s.out.map_or(-1, |f| __ray_reg_insert(__RayHandle::Pipe(std::sync::Arc::new(f))));\n",
            "            let h_err = s.err.map_or(-1, |f| __ray_reg_insert(__RayHandle::Pipe(std::sync::Arc::new(f))));\n",
            "            __ray_proc_bind(h_child);\n",
            "            __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(h_child.to_string().as_bytes()), Rc::<[u8]>::from(h_in.to_string().as_bytes()), Rc::<[u8]>::from(h_out.to_string().as_bytes()), Rc::<[u8]>::from(h_err.to_string().as_bytes())])\n",
            "        }\n",
            "        Err(e) => __ray_proc_err(e) } }\n",
            // M246: lanzamiento desacoplado — sin registro: el hijo no es nuestro.
            "fn __ray_proc_spawn_detached(program: &str, args: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, dir: &str, env: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, env_clear: bool) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    let args: Vec<String> = args.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let env: Vec<String> = env.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let opts = ray_runtime::process::run_opts_from_flat(dir, env, env_clear, &[], false, false, 0, 0, false);\n",
            "    match ray_runtime::process::spawn_detached(program, &args, &opts) {\n",
            "        Ok(pid) => __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(pid.to_string().as_bytes())]),\n",
            "        Err(e) => __ray_proc_err(e) } }\n",
            // M237: pseudo-terminal — mismo registro; el cuarto handle es el maestro (resize).
            "fn __ray_proc_spawn_pty(program: &str, args: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, dir: &str, env: &Rc<std::cell::RefCell<Vec<Rc<str>>>>, env_clear: bool, cols: i64, rows: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    let args: Vec<String> = args.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let env: Vec<String> = env.borrow().iter().map(|s| s.to_string()).collect();\n",
            "    let opts = ray_runtime::process::run_opts_from_flat(dir, env, env_clear, &[], false, false, 0, 0, false);\n",
            "    match ray_runtime::process::spawn_pty(program, &args, &opts, u16::try_from(cols).unwrap_or(0), u16::try_from(rows).unwrap_or(0)) {\n",
            "        Ok((s, pty)) => {\n",
            "            let h_child = __ray_reg_insert(__RayHandle::Child(s.child));\n",
            "            let h_in = s.stdin.map_or(-1, |f| __ray_reg_insert(__RayHandle::PipeW(std::sync::Arc::new(f))));\n",
            "            let h_out = s.out.map_or(-1, |f| __ray_reg_insert(__RayHandle::Pipe(std::sync::Arc::new(f))));\n",
            "            let h_pty = __ray_reg_insert(__RayHandle::Pty(pty));\n",
            "            __ray_proc_bind(h_child);\n",
            "            __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(h_child.to_string().as_bytes()), Rc::<[u8]>::from(h_in.to_string().as_bytes()), Rc::<[u8]>::from(h_out.to_string().as_bytes()), Rc::<[u8]>::from(h_pty.to_string().as_bytes())])\n",
            "        }\n",
            "        Err(e) => __ray_proc_err(e) } }\n",
            "fn __ray_proc_resize(h: i64, cols: i64, rows: i64) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    let r = match reg.open.get(&h) { Some(__RayHandle::Pty(p)) => p.resize(u16::try_from(cols).unwrap_or(0), u16::try_from(rows).unwrap_or(0)), _ => Err(format!(\"handle {} is not a pty\", h)) };\n",
            "    Rc::new(std::cell::RefCell::new(match r { Ok(()) => vec![Rc::<str>::from(\"ok\")], Err(e) => vec![Rc::<str>::from(\"err\"), Rc::<str>::from(e.as_str())] }))\n}\n",
            "fn __ray_proc_try_wait(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
            "    let mut reg = __ray_reg().lock().unwrap();\n",
            "    let Some(__RayHandle::Child(child)) = reg.open.get_mut(&h) else { return __ray_proc_err(format!(\"handle {} is not a child process\", h)); };\n",
            "    let result = match ray_runtime::process::try_wait(child) {\n",
            "        Ok(None) => return __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"running\"[..])]),\n",
            "        Ok(Some(Ok(c))) => __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"code\"[..]), Rc::<[u8]>::from(c.to_string().as_bytes())]),\n",
            "        Ok(Some(Err(s))) => __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"signal\"[..]), Rc::<[u8]>::from(s.to_string().as_bytes())]),\n",
            "        Err(e) => __ray_proc_err(e) };\n",
            "    reg.open.remove(&h);\n",
            "    result }\n",
            "fn __ray_proc_kill(h: i64, force: bool) {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    if let Some(__RayHandle::Child(child)) = reg.open.get(&h) { ray_runtime::process::kill_group(child.id() as i32, force); } }\n",
            // M264: pid y hang-up (SIGHUP al grupo / cierre de la pseudoconsola), como en builtins.rs.
            "fn __ray_proc_pid(h: i64) -> i64 {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get(&h) { Some(__RayHandle::Child(child)) => child.id() as i64, _ => -1 } }\n",
            "fn __ray_proc_hangup(h: i64, h_pty: i64) {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    let pid = match reg.open.get(&h) { Some(__RayHandle::Child(child)) => Some(child.id()), _ => None };\n",
            "    let pty = match reg.open.get(&h_pty) { Some(__RayHandle::Pty(p)) => Some(p), _ => None };\n",
            "    ray_runtime::process::hangup(pid, pty); }\n",
            "fn __ray_pipe_clone(h: i64) -> Option<std::sync::Arc<std::fs::File>> {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get(&h) { Some(__RayHandle::Pipe(f)) => Some(std::sync::Arc::clone(f)), _ => None } }\n",
            "fn __ray_stdin_clone(h: i64) -> Option<std::sync::Arc<std::fs::File>> {\n",
            "    let reg = __ray_reg().lock().unwrap();\n",
            "    match reg.open.get(&h) { Some(__RayHandle::PipeW(f)) => Some(std::sync::Arc::clone(f)), _ => None } }\n",
        ));
        // M100 v3: la escritura en el stdin de un hijo VIVO. Escribe TODO el dato; si el pipe se
        // llena, con fibras espera a que sea escribible en el reactor (`wait_writable`) y sin ellas
        // duerme 1 ms — el espejo de lo que hace la VM aparcando por interés de escritura. Tags y
        // mensajes idénticos a la VM (`["ok",""]`/`["err", msg]` de SocketWriteBytes).
        out.push_str(concat!(
            "fn __ray_proc_write(h: i64, data: &[u8]) -> Rc<std::cell::RefCell<Vec<Rc<str>>>> {\n",
            "    use std::io::Write;\n",
            "    let tag = |a: &str, b: String| Rc::new(std::cell::RefCell::new(vec![Rc::<str>::from(a), Rc::<str>::from(b.as_str())]));\n",
            "    let Some(f) = __ray_stdin_clone(h) else { return tag(\"err\", format!(\"invalid child stdin handle: {}\", h)); };\n",
        ));
        if t.fibers {
            // M182: en Windows el pipe del hijo es bloqueante y no sondeable (WSAPoll solo ve
            // sockets): con fibras, la escritura completa va al pool bloqueante y la fibra aparca.
            out.push_str(concat!(
                "    #[cfg(windows)] { let fw = std::sync::Arc::clone(&f); let data = data.to_vec(); return match ray_runtime::fibers::run_blocking(move || { let mut w = &*fw; w.write_all(&data).map_err(|e| e.to_string()) }) { Ok(()) => tag(\"ok\", String::new()), Err(e) => tag(\"err\", e) }; }\n",
            ));
        }
        out.push_str(concat!(
            // M175: el fd solo existe (y solo hace falta) con fibras en unix.
            "    #[cfg(unix)] let fd = __ray_fd(&*f);\n",
            "    #[cfg(unix)] let _ = fd;\n",
            "    let mut off = 0usize;\n",
            "    while off < data.len() {\n",
            "        let mut w = &*f;\n",
            "        match w.write(&data[off..]) {\n",
            "            Ok(n) => off += n,\n",
            "            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => ",
        ));
        out.push_str(if t.fibers {
            // (En Windows este brazo es inalcanzable: la escritura ya volvió por el pool.)
            "{ #[cfg(unix)] { __ray_fwait_writable(fd); } }\n"
        } else {
            "{ std::thread::sleep(std::time::Duration::from_millis(1)); }\n"
        });
        out.push_str(concat!(
            "            Err(e) => return tag(\"err\", e.to_string()),\n",
            "        }\n",
            "    }\n",
            "    tag(\"ok\", String::new()) }\n",
        ));
        // M100 fase 2e: la cosecha ESTRUCTURAL. Un proceso lanzado con stream() se ATA al scope
        // activo como un hijo más — vía el MISMO trait __RayScopeChild que las tareas: done()
        // siempre-true (el scope no espera al proceso: espera a las bombas), cancel_task() (una
        // hermana falló) y consume() (cierre con éxito: un proceso sin wait() no sobrevive al
        // scope) hacen KILL al grupo + cosecha + baja del registro — no-op si ya fue esperado
        // (la eliminación del registro en try_wait ES el desatado). Sin concurrencia emitida no
        // hay scopes: el bind es un no-op.
        if t.needs_concurrency {
            out.push_str(concat!(
                "fn __ray_proc_kill_reap(h: i64) {\n",
                "    let mut reg = __ray_reg().lock().unwrap();\n",
                "    if let Some(__RayHandle::Child(child)) = reg.open.get_mut(&h) {\n",
                "        ray_runtime::process::kill_group(child.id() as i32, true);\n",
                "        let _ = child.wait();\n",
                "        reg.open.remove(&h);\n",
                "    } }\n",
                "struct __RayProcChild(i64);\n",
                "impl __RayScopeChild for __RayProcChild {\n",
                "    fn failed(&self) -> Option<String> { None }\n",
                "    fn done(&self) -> bool { true }\n",
                "    fn cancel_task(&self) { __ray_proc_kill_reap(self.0); }\n",
                "    fn consume(&self) { __ray_proc_kill_reap(self.0); }\n",
                "    fn kill_proc(&self) { __ray_proc_kill_reap(self.0); }\n",
                "}\n",
            ));
            if t.fibers {
                out.push_str("fn __ray_proc_bind(h: i64) { __ray_ctx(|c| { if let Some(fr) = c.scopes.last_mut() { fr.push(std::boxed::Box::new(__RayProcChild(h))); } }); }\n");
            } else {
                out.push_str("fn __ray_proc_bind(h: i64) { __SCOPES.with(|s| { if let Some(fr) = s.borrow_mut().last_mut() { fr.push(std::boxed::Box::new(__RayProcChild(h))); } }); }\n");
            }
        } else {
            out.push_str("fn __ray_proc_bind(_h: i64) {}\n");
        }
        // La lectura de la BOMBA: no-bloqueante; con fibras aparca la fibra en el fd (préstamo del
        // búfer fuera de la cesión); sin fibras (hilo-por-tarea) reintenta cediendo 1 ms, como el
        // intérprete. Búfer por HILO propio (el __RAY_RDBUF de la red no siempre se emite); tags y
        // mensajes idénticos a la VM (SocketReadBytes sobre un Pipe).
        out.push_str("thread_local! { static __RAY_PROC_RDBUF: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0u8; 65536]); }\n");
        if t.fibers {
            out.push_str(concat!(
                "fn __ray_proc_read(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
                "    use std::io::Read;\n",
                "    let Some(f) = __ray_pipe_clone(h) else { return __ray_proc_err(format!(\"handle {} is not a socket\", h)); };\n",
                // M182: en Windows el pipe no es sondeable — lectura bloqueante en el pool.
                // ray-daw #441: mientras no hay datos se sondea sin retener el clon (1 ms), para
                // que un `close(h)` desde otra fibra cierre de verdad y esta lectura termine.
                // La espera crece de 1 a 16 ms mientras no llega nada: una lectura ociosa (una
                // vigilancia, un hijo callado) no despierta mil veces por segundo.
                "    #[cfg(windows)] { let mut f = f; let mut idle = 1i64;\n",
                "    while let Ok(0) = ray_runtime::process::pipe_available(&f) {\n",
                "        drop(f);\n",
                "        ray_runtime::fibers::sleep_ms(idle); idle = (idle * 2).min(16);\n",
                "        f = match __ray_pipe_clone(h) { Some(f) => f, None => return __ray_proc_err(format!(\"invalid handle: {}\", h)) };\n",
                "    }\n",
                "    let fr = std::sync::Arc::clone(&f); return match ray_runtime::fibers::run_blocking(move || { let mut buf = vec![0u8; 65536]; let mut r = &*fr; r.read(&mut buf).map(|n| { buf.truncate(n); buf }).map_err(|e| e.to_string()) }) { Ok(b) => __ray_proc_tag(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(&b[..])]), Err(e) => __ray_proc_err(e) }; }\n",
                // ray-daw #441: el clon del extremo NO se retiene mientras la fibra está aparcada. Si
                // se retuviera, un `close(h)` desde otra fibra no cerraría el fd (quedaba este clon) y
                // una lectura sin datos —la vigilancia de dispositivos— no despertaba nunca. Sin él,
                // `close` cierra de verdad, su poke re-arma el fd y la vuelta siguiente ve que el
                // handle ya no existe.
                "    #[cfg(unix)] { let mut f = f;\n",
                "    loop {\n",
                "        let fd = __ray_fd(&*f);\n",
                "        let res = __RAY_PROC_RDBUF.with(|__b| { let mut buf = __b.borrow_mut(); let mut r = &*f; match r.read(&mut buf[..]) {\n",
                "            Ok(n) => Some(__ray_proc_tag(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(&buf[..n])])),\n",
                "            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => None,\n",
                "            Err(e) => Some(__ray_proc_err(e.to_string())) } });\n",
                "        if let Some(v) = res { return v; }\n",
                "        drop(f);\n",
                "        __ray_fwait_readable(fd);\n",
                "        f = match __ray_pipe_clone(h) { Some(f) => f, None => return __ray_proc_err(format!(\"invalid handle: {}\", h)) };\n",
                "    } } }\n",
            ));
        } else {
            out.push_str(concat!(
                "fn __ray_proc_read(h: i64) -> Rc<std::cell::RefCell<Vec<Rc<[u8]>>>> {\n",
                "    use std::io::Read;\n",
                "    let Some(mut f) = __ray_pipe_clone(h) else { return __ray_proc_err(format!(\"handle {} is not a socket\", h)); };\n",
                // ray-daw #441: entre intento e intento el clon se suelta y se vuelve a pedir: así
                // un `close(h)` desde otro hilo cierra de verdad y la lectura termina con
                // `invalid handle`. En Windows el pipe bloquea, así que antes se mira si hay datos.
                "    #[allow(unused_mut, unused_variables)] let mut idle = 1u64;\n",
                "    loop {\n",
                "        #[cfg(windows)]\n",
                "        if let Ok(0) = ray_runtime::process::pipe_available(&f) {\n",
                "            drop(f);\n",
                "            std::thread::sleep(std::time::Duration::from_millis(idle)); idle = (idle * 2).min(16);\n",
                "            f = match __ray_pipe_clone(h) { Some(f) => f, None => return __ray_proc_err(format!(\"invalid handle: {}\", h)) };\n",
                "            continue;\n",
                "        }\n",
                "        let res = __RAY_PROC_RDBUF.with(|__b| { let mut buf = __b.borrow_mut(); let mut r = &*f; match r.read(&mut buf[..]) {\n",
                "            Ok(n) => Some(__ray_proc_tag(vec![Rc::<[u8]>::from(&b\"ok\"[..]), Rc::<[u8]>::from(&buf[..n])])),\n",
                "            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => None,\n",
                "            Err(e) => Some(__ray_proc_err(e.to_string())) } });\n",
                "        if let Some(v) = res { return v; }\n",
                "        drop(f);\n",
                "        std::thread::sleep(std::time::Duration::from_millis(1));\n",
                "        f = match __ray_pipe_clone(h) { Some(f) => f, None => return __ray_proc_err(format!(\"invalid handle: {}\", h)) };\n",
                "    } }\n",
            ));
        }
    }
    // rayhotel #495: las esperas de E/S del reactor son puntos de cancelación. Una tarea cancelada
    // mientras espera un socket, una tubería o la entrada estándar sale con el fallo de
    // cancelación al DESPERTAR (por datos, por el plazo o por el cierre del descriptor), sin
    // llegar a leer ni a aceptar. No se la despierta antes: eso pediría que el reactor supiera
    // soltar una espera, y no sabe. La VM sí retira a la fibra en el momento.
    if t.fibers {
        out.push_str(concat!(
            "#[allow(dead_code)]\nfn __ray_cancel_point() { if __ray_cancelled() { __ray_rt_err(__RAY_TASK_CANCELLED); } }\n",
            "#[allow(dead_code)]\nfn __ray_fwait_readable(fd: i32) { ray_runtime::fibers::wait_readable(fd); __ray_cancel_point(); }\n",
            "#[allow(dead_code)]\nfn __ray_fwait_writable(fd: i32) { ray_runtime::fibers::wait_writable(fd); __ray_cancel_point(); }\n",
            "#[allow(dead_code)]\nfn __ray_fwait_readable_timeout(fd: i32, ms: i64) -> bool { let r = ray_runtime::fibers::wait_readable_timeout(fd, ms); __ray_cancel_point(); r }\n",
            "#[allow(dead_code)]\nfn __ray_fwait_writable_timeout(fd: i32, ms: i64) -> bool { let r = ray_runtime::fibers::wait_writable_timeout(fd, ms); __ray_cancel_point(); r }\n",
        ));
    }
    // rayhotel #495: `time.sleep` es un punto de cancelación, y `try_call` pregunta si la tarea
    // está cancelada. Un programa sin tareas lleva las versiones triviales de los dos.
    if !t.needs_concurrency {
        out.push_str("#[allow(dead_code)]\nfn __ray_cancelled() -> bool { false }\n");
        if t.fibers {
            out.push_str("#[allow(dead_code)]\nfn __ray_sleep(ms: i64) { ray_runtime::fibers::sleep_ms(ms); }\n");
        } else {
            out.push_str("#[allow(dead_code)]\nfn __ray_sleep(ms: i64) { std::thread::sleep(std::time::Duration::from_millis(ms as u64)); }\n");
        }
    }
    // Runtime de canales MPMC (concurrencia, M12.1/M12.2), solo si el programa usa spawn/canales. Es un
    // canal thread-safe propio (Arc<Mutex+Condvar>) — sin deps, ya que el `.rs` es standalone — con
    // backpressure (bounded) y cierre. FIFO como la VM. `T: Send` (primitivos en v1).
    if t.needs_concurrency {
        out.push_str(concat!(
            // `taken` cuenta los valores CONSUMIDOS (para el handshake rendezvous por generación) y
            // `senders` los emisores bloqueados (para que `close` los detecte, como la VM). Los panics
            // llevan el MISMO texto que el error de ejecución de la VM (exit code ≠ 70: diferido a H6).
            "struct __ChanState<T> { q: std::collections::VecDeque<T>, closed: bool, cap: Option<usize>, taken: u64, senders: usize, ops: u32, rwait: usize, nospin: u8, spins: u8 }\n",
            // M116: el resultado interno de `try_recv` (repr SEND del payload); el sitio lo mapea al
            // enum del prelude `Received` (repr programa).
            "enum __TryRecv<T> { Got(T), Empty, Closed }\n",
            // PERFORMANCE §40: antes de aparcar en un canal vacío, el receptor gira un instante soltando
            // el cerrojo —1, 2, 4… 64 pausas, ~1 µs— por si el dato llega enseguida desde otro
            // worker (pedir/responder: aparcar y despertar costaba más que la respuesta). En un
            // FLUJO continuo girar es peor que aparcar: aparcado, el receptor despierta con un lote
            // acumulado; girando, se lleva los mensajes de uno en uno peleando el cerrojo. El canal
            // lo aprende solo: un despertar que encuentra más de un mensaje apaga el giro las 63
            // esperas siguientes (`nospin`), y 1 de cada 16 esperas aparca sin girar para sondearlo
            // (`spins`). Un giro fallido lo apaga 15 esperas.
            "fn __ray_chan_spin<'a, T>(inner: &'a __RaySync<__ChanState<T>>, mut st: std::sync::MutexGuard<'a, __ChanState<T>>) -> std::sync::MutexGuard<'a, __ChanState<T>> {\n",
            "    if st.nospin > 0 { st.nospin -= 1; return st; }\n",
            "    if st.spins >= 15 { st.spins = 0; return st; }\n",
            "    if !__ray_spin_worthwhile() { return st; }\n",
            "    st.spins += 1;\n",
            "    let mut n = 1u32;\n",
            "    while n <= 64 { drop(st); for _ in 0..n { std::hint::spin_loop(); } st = __ray_chan_lock(&inner.0); if !st.q.is_empty() || st.closed { return st; } n <<= 1; }\n",
            "    st.nospin = 15; st\n}\n",
            // PERFORMANCE §40: el cerrojo del canal se reintenta unas pocas veces, cada vez más
            // espaciadas (1, 2, 4… 32 pausas), antes de esperar por él. La sección crítica dura
            // ~20 ns; con las dos puntas en workers distintos, el `Mutex` de std en macOS (pthread)
            // mandaba al núcleo a quien lo encontraba tomado (`__psynch_mutexwait` + `mutexdrop` =
            // 40 % del perfil de un productor/consumidor). Espaciado y no seguido: un reintento
            // continuo le quita la línea de caché a quien tiene el cerrojo.
            "fn __ray_chan_lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {\n",
            "    if let Ok(g) = m.try_lock() { return g; }\n",
            "    let mut n = 1u32;\n",
            "    while n <= 32 { for _ in 0..n { std::hint::spin_loop(); } if let Ok(g) = m.try_lock() { return g; } n <<= 1; }\n",
            "    m.lock().unwrap()\n}\n",
            "struct __RayChan<T> { inner: std::sync::Arc<__RaySync<__ChanState<T>>> }\n",
            "impl<T> Clone for __RayChan<T> { fn clone(&self) -> Self { __RayChan { inner: self.inner.clone() } } }\n",
            // Un canal dentro de un struct/enum mostrable se renderiza `<channel>`, como la VM
            // (`format_value`: canal/tarea no se inspeccionan textualmente).
            "impl<T> RayShow for __RayChan<T> { fn ray_show(&self) -> String { \"<channel>\".to_string() } }\n",
            // M313: un canal cruza COMPARTIÉNDOSE también por el trait (mismo `Ch` type-erased).
            "impl<T: Send + Sync + 'static> __RaySendConv for __RayChan<T> { fn __to_send(self) -> __RaySend { __RaySend::Ch(std::sync::Arc::new(self) as std::sync::Arc<dyn std::any::Any + Send + Sync>) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::Ch(__sc) => __sc.downcast_ref::<__RayChan<T>>().expect(\"channel type mismatch across threads\").clone(), _ => unreachable!() } } }\n",
            "impl<T: Send> __RayChan<T> {\n",
            "    fn make(cap: Option<usize>) -> Self { __RayChan { inner: std::sync::Arc::new(__ray_sync_new(__ChanState { q: std::collections::VecDeque::new(), closed: false, cap, taken: 0, senders: 0, ops: 0, rwait: 0, nospin: 0, spins: 0 })) } }\n",
            "    fn send(&self, v: T) {\n",
            "        let mut st = __ray_chan_lock(&self.inner.0);\n",
            // `send` sobre un canal cerrado = error de ejecución, como la VM (antes: descarte silencioso).
            // El guard se suelta antes del panic para no envenenar el Mutex (los otros hilos verían
            // PoisonError en vez del mensaje real). Toda espera bloqueante usa `__ray_cv_wait` (timeout
            // corto) + chequeo de cancelación (H21-N3): una tarea cancelada aborta en su siguiente punto
            // bloqueante, deshaciendo su rastro (contador `senders`, su valor en cola).
            "        if st.closed { drop(st); __ray_rt_err(\"send on a closed channel\"); }\n",
            // Rendezvous (cap 0): la VM entrega el valor directamente y el emisor no continúa hasta que SU
            // valor se consume (M12.2). El handshake es por GENERACIÓN (`taken`), no por cola-vacía: con
            // ≥2 emisores, A podía despertar con el valor de B en cola y re-dormirse para siempre aunque el
            // suyo ya se consumió. `my` = el ordinal que consumirá su valor; A retorna cuando `taken >= my`.
            "        if st.cap == Some(0) {\n",
            "            if __ray_in_ffi_callback() { drop(st); __ray_rt_err(__RAY_FFI_CALLBACK_WAIT); }\n",
            "            st.senders += 1;\n",
            "            while !st.closed && !st.q.is_empty() { st = __ray_cv_wait(&self.inner, st); if __ray_cancelled() { st.senders -= 1; drop(st); __ray_rt_err(__RAY_TASK_CANCELLED); } }\n",
            "            if st.closed { st.senders -= 1; drop(st); __ray_rt_err(\"send on a closed channel\"); }\n",
            "            st.q.push_back(v);\n",
            "            let my = st.taken + 1; __ray_notify(&self.inner); __ray_bump();\n",
            "            while !st.closed && st.taken < my { st = __ray_cv_wait(&self.inner, st); if __ray_cancelled() { if st.taken < my { st.q.pop_back(); } st.senders -= 1; drop(st); __ray_rt_err(__RAY_TASK_CANCELLED); } }\n",
            "            st.senders -= 1;\n",
            "            if st.taken < my { drop(st); __ray_rt_err(\"send on a closed channel\"); }\n",
            "            return;\n",
            "        }\n",
            "        if st.cap.map_or(false, |c| st.q.len() >= c) && __ray_in_ffi_callback() { drop(st); __ray_rt_err(__RAY_FFI_CALLBACK_WAIT); }\n",
            "        st.senders += 1;\n",
            "        while !st.closed && st.cap.map_or(false, |c| st.q.len() >= c) { st = __ray_cv_wait(&self.inner, st); if __ray_cancelled() { st.senders -= 1; drop(st); __ray_rt_err(__RAY_TASK_CANCELLED); } }\n",
            "        st.senders -= 1;\n",
            "        if st.closed { drop(st); __ray_rt_err(\"send on a closed channel\"); }\n",
            "        st.q.push_back(v); let wake = st.rwait > 0; st.ops = st.ops.wrapping_add(1); let coop = st.ops & 31 == 0; drop(st); if wake { __ray_notify(&self.inner); } __ray_bump(); if coop { __ray_coop(); }\n",
            "    }\n",
            // M372 (raykv #144): cada 64 operaciones listas del canal (el contador va bajo el mutex ya
            // tomado: gratis), un punto de cesión cooperativo — con fibras listas en el mismo worker,
            // la fibra cede (ver fibers::coop). El acceso TLS de `coop` se amortiza así 64 veces: por
            // operación costaba un 20 % en actor_shard.
            // PERFORMANCE §39: `send` y `recv` solo despiertan si hay alguien esperando (`rwait` cuenta los
            // receptores aparcados; `senders`, los emisores en curso). Despertar a ciegas tomaba el
            // cerrojo de la lista de esperas en cada mensaje: 1785 → 1034 M de instrucciones en 3 M de
            // mensajes con un worker. Los contadores van bajo el mutex del canal, que ya se tiene.
            "    fn recv(&self) -> Option<T> {\n",
            "        let mut st = __ray_chan_lock(&self.inner.0);\n",
            "        if st.q.is_empty() && !st.closed {\n",
            "            st = __ray_chan_spin(&self.inner, st);\n",
            "            if st.q.is_empty() && !st.closed {\n",
            "                while st.q.is_empty() && !st.closed { st.rwait += 1; st = __ray_cv_wait(&self.inner, st); st.rwait -= 1; if __ray_cancelled() { drop(st); __ray_rt_err(__RAY_TASK_CANCELLED); } }\n",
            "                if st.q.len() > 1 { st.nospin = 63; }\n",
            "            }\n",
            "        }\n",
            "        let v = st.q.pop_front(); let wake = v.is_some() && st.senders > 0; if v.is_some() { st.taken += 1; } st.ops = st.ops.wrapping_add(1); let coop = st.ops & 31 == 0; drop(st); if wake { __ray_notify(&self.inner); } if coop { __ray_coop(); } v\n",
            "    }\n",
            // M116: recepción NO bloqueante. Got(v) drena y despierta a un emisor (como recv); vacío y
            // abierto → Empty; vacío y cerrado → Closed. El sitio de llamada mapea `__TryRecv<sendrepr>`
            // al enum del prelude `Received<progrepr>` convirtiendo el payload (repr send → programa).
            "    fn try_recv(&self) -> __TryRecv<T> {\n",
            "        let mut st = self.inner.0.lock().unwrap();\n",
            "        match st.q.pop_front() { Some(v) => { st.taken += 1; __ray_notify(&self.inner); __TryRecv::Got(v) } None => if st.closed { __TryRecv::Closed } else { __TryRecv::Empty } }\n",
            "    }\n",
            // M190: envío NO bloqueante — `true` si encoló, `false` si cerrado o lleno. Un rendezvous
            // (cap 0) sin receptor esperando no tiene hueco: `false` (la VM entrega al receptor
            // aparcado si lo hay; aquí el receptor en espera no es observable sin bloquear → `false`).
            "    fn try_send(&self, v: T) -> bool {\n",
            "        let mut st = self.inner.0.lock().unwrap();\n",
            "        if st.closed { return false; }\n",
            "        if st.cap.map_or(false, |c| st.q.len() >= c) { return false; }\n",
            "        st.q.push_back(v); __ray_notify(&self.inner); drop(st); __ray_bump(); true\n",
            "    }\n",
            // M190: `close` con emisores bloqueados los DESPIERTA — cada uno ve `closed` al reanudarse
            // y su `send` falla con "send on a closed channel" (las esperas de arriba ya lo comprueban),
            // como la VM. Antes era error en el sitio del close, y "acotado" y "se cierra para terminar"
            // resultaban incompatibles.
            "    fn close(&self) {\n",
            "        let mut st = self.inner.0.lock().unwrap();\n",
            "        st.closed = true; __ray_notify(&self.inner); drop(st); __ray_bump();\n",
            "    }\n",
            "}\n",
            // Condvar-wait con timeout corto: el despertar normal sigue llegando por `notify` (sin
            // latencia añadida); el timeout solo acota cuánto tarda una tarea bloqueada en NOTAR su
            // cancelación (cooperativa, H21-N3) → sin busy-wait.
        ));
        // F3: la TRÍADA de sincronización por modo. Con fibras, cada condición (canal/tarea)
        // lleva además una LISTA DE ESPERAS (ray_runtime::fibers::WaitList): la espera de una
        // FIBRA se aparca de verdad (cero CPU; el ceder-en-bucle de F2 quemaba un worker por
        // esperador ocioso) con el protocolo anti despertar-perdido de la lista (prepare bajo el
        // lock → soltar → block_on; el registro re-lee la generación) y el pulso de 10 ms que
        // conserva la cadencia de cancelación (H21-N3). El hilo `main` sigue en la condvar. Los
        // SITIOS (send/recv/close/wait) comparten cadena en ambos modos: solo cambian estos
        // helpers y el alias del tipo.
        if t.fibers {
            out.push_str(concat!(
                // M363: el 4.º campo cuenta los HILOS (no fibras) esperando en la condvar —
                // `notify_all` solo si hay alguno: en Linux es un futex_wake incondicional (una syscall
                // por send/close) y desde M329 casi nadie espera como hilo.
                "type __RaySync<T> = (std::sync::Mutex<T>, std::sync::Condvar, ray_runtime::fibers::WaitList, std::sync::atomic::AtomicUsize);\n",
                "fn __ray_sync_new<T>(v: T) -> __RaySync<T> { (std::sync::Mutex::new(v), std::sync::Condvar::new(), ray_runtime::fibers::WaitList::new(), std::sync::atomic::AtomicUsize::new(0)) }\n",
                // M319: la tarea anota en `parked` la lista en la que va a aparcar y rechequea la
                // cancelación DESPUÉS de leer la generación (prepare): el cancelador pone el flag y
                // luego despierta la lista, así que o la fibra ve el flag aquí, o su registro ve la
                // generación cambiada, o está ya en la lista y la despierta el wake_all. Sin pulso.
                "type __RayParked = std::sync::Arc<std::sync::Mutex<Option<ray_runtime::fibers::WaitList>>>;\n",
                "fn __ray_parked_new() -> __RayParked { std::sync::Arc::new(std::sync::Mutex::new(None)) }\n",
                "fn __ray_parked_wake(p: &__RayParked) { let wl = p.lock().unwrap().clone(); if let Some(wl) = wl { wl.wake_all(); } }\n",
                "fn __ray_parked_set(wl: Option<ray_runtime::fibers::WaitList>) { let p = __ray_ctx(|c| c.parked.clone()); if let Some(p) = p { *p.lock().unwrap() = wl; } }\n",
                "fn __ray_cv_wait<'a, T>(inner: &'a __RaySync<T>, g: std::sync::MutexGuard<'a, T>) -> std::sync::MutexGuard<'a, T> {\n",
                "    if ray_runtime::fibers::in_fiber() {\n",
                // IDEAS §131: dentro de un callback de la FFI no se espera. Se falla aquí, con la
                // guarda soltada y sin haber apuntado la lista de espera.
                "        if __ray_in_ffi_callback() { drop(g); __ray_rt_err(__RAY_FFI_CALLBACK_WAIT); }\n",
                "        __ray_parked_set(Some(inner.2.clone()));\n",
                "        let seen = inner.2.prepare();\n",
                "        if __ray_cancelled() { __ray_parked_set(None); return g; }\n",
                "        drop(g);\n",
                "        ray_runtime::fibers::block_on(&inner.2, seen);\n",
                "        __ray_parked_set(None);\n",
                "        return inner.0.lock().unwrap();\n",
                "    }\n",
                "    inner.3.fetch_add(1, std::sync::atomic::Ordering::SeqCst);\n",
                "    let g = inner.1.wait_timeout(g, std::time::Duration::from_millis(10)).unwrap().0;\n",
                "    inner.3.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);\n",
                "    g\n}\n",
                // Sin tomar `inner.0`: los llamadores notifican CON el guard del canal aún en mano (relock =
                // bloqueo del propio hilo, cazado por ui_cli). Es correcto sin él: el hilo esperador sube el
                // contador bajo ese lock antes de dormir, así que o ve el valor o recibe el notify.
                "fn __ray_notify<T>(inner: &__RaySync<T>) { if inner.3.load(std::sync::atomic::Ordering::SeqCst) > 0 { inner.1.notify_all(); } inner.2.wake_all(); }\n",
            ));
        } else {
            out.push_str(concat!(
                "type __RayParked = ();\n",
                "fn __ray_parked_new() -> __RayParked {}\n",
                "fn __ray_parked_wake(_p: &__RayParked) {}\n",
                "type __RaySync<T> = (std::sync::Mutex<T>, std::sync::Condvar);\n",
                "fn __ray_sync_new<T>(v: T) -> __RaySync<T> { (std::sync::Mutex::new(v), std::sync::Condvar::new()) }\n",
                // Condvar-wait con timeout corto: el despertar normal llega por notify; el timeout
                // solo acota cuánto tarda una tarea bloqueada en NOTAR su cancelación (H21-N3).
                "fn __ray_cv_wait<'a, T>(inner: &'a __RaySync<T>, g: std::sync::MutexGuard<'a, T>) -> std::sync::MutexGuard<'a, T> {\n",
                "    inner.1.wait_timeout(g, std::time::Duration::from_millis(10)).unwrap().0\n}\n",
                "fn __ray_notify<T>(inner: &__RaySync<T>) { inner.1.notify_all(); }\n",
            ));
        }
        out.push_str(concat!(
            // Token de cancelación del hilo actual (lo instala `__ray_spawn`; `main` no tiene → false).
        ));
        // F2 (--fibers): el token de cancelación viaja EN LA FIBRA (ctx) — la fibra puede
        // reanudarse en otro worker y un thread-local se quedaría en el anterior.
        if t.fibers {
            out.push_str("fn __ray_cancelled() -> bool { __ray_ctx(|c| c.cancel.as_ref().map_or(false, |f| f.load(std::sync::atomic::Ordering::Relaxed))) }\n");
            // rayhotel #495: `time.sleep` dentro de una tarea es un punto de cancelación, como en
            // la VM (que retira de las colas a la fibra dormida). La tarea duerme en una lista de
            // esperas propia con plazo, anotada en `parked`: `cancel_task` la despierta y sale con
            // el fallo de cancelación sin agotar el plazo. `main` (sin tarea) y un callback de la
            // FFI (que no puede aparcar) duermen como antes.
            out.push_str(concat!(
                "#[allow(dead_code)]\nfn __ray_sleep(ms: i64) {\n",
                "    let p = __ray_ctx(|c| c.parked.clone());\n",
                "    let p = match p { Some(p) if ms > 0 && ray_runtime::fibers::in_fiber() && !__ray_in_ffi_callback() => p, _ => {\n",
                "        ray_runtime::fibers::sleep_ms(ms);\n",
                "        __ray_cancel_point();\n",
                "        return;\n",
                "    } };\n",
                "    let wl = __ray_ctx(|c| c.sleep_wl.get_or_insert_with(ray_runtime::fibers::WaitList::new).clone());\n",
                "    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);\n",
                "    *p.lock().unwrap() = Some(wl.clone());\n",
                "    loop {\n",
                "        let seen = wl.prepare();\n",
                "        if __ray_cancelled() { break; }\n",
                "        let now = std::time::Instant::now();\n",
                "        if now >= deadline { break; }\n",
                "        ray_runtime::fibers::block_on_timeout_for(&wl, seen, deadline - now);\n",
                "    }\n",
                "    *p.lock().unwrap() = None;\n",
                "    __ray_cancel_point();\n",
                "}\n",
            ));
        } else {
            out.push_str(concat!(
                "thread_local! { static __RAY_CANCEL: std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> = std::cell::RefCell::new(None); }\n",
                "fn __ray_cancelled() -> bool { __RAY_CANCEL.with(|c| c.borrow().as_ref().map_or(false, |f| f.load(std::sync::atomic::Ordering::Relaxed))) }\n",
                // rayhotel #495: sin fibras la tarea es un hilo; duerme en tramos de 10 ms (la
                // cadencia de cancelación del resto de las esperas) y sale al verse cancelada.
                "#[allow(dead_code)]\nfn __ray_sleep(ms: i64) {\n",
                "    let d = std::time::Duration::from_millis(ms.max(0) as u64);\n",
                "    if !__RAY_CANCEL.with(|c| c.borrow().is_some()) { std::thread::sleep(d); return; }\n",
                "    let deadline = std::time::Instant::now() + d;\n",
                "    loop {\n",
                "        if __ray_cancelled() { __ray_rt_err(__RAY_TASK_CANCELLED); }\n",
                "        let now = std::time::Instant::now();\n",
                "        if now >= deadline { return; }\n",
                "        std::thread::sleep((deadline - now).min(std::time::Duration::from_millis(10)));\n",
                "    }\n",
                "}\n",
            ));
        }
        out.push_str(concat!(
            // Condvar GLOBAL de actividad (H21-N4): send/close/fin-de-tarea la notifican (generación
            // monótona); `select` y la salida del scope esperan en ella en vez de hacer poll con sleep.
            // Orden de locks: canal/tarea → actividad (nunca al revés) → sin ciclos.
            // M96b (perfilado bajo `wrk -c500`): la generación es un ATÓMICO y el mutex+notify solo
            // se tocan si HAY esperadores (`select`/salida de scope). Antes, cada send/close/fin-de-
            // tarea (~120k/s en el webserver) tomaba este mutex GLOBAL para notificar a nadie →
            // contención medible (23k muestras en __psynch_mutexwait). Sin esperadores, `bump` es un
            // fetch_add. Protocolo sin despertar perdido: el esperador se registra ANTES de releer la
            // generación bajo el lock; `bump` publica la generación ANTES de mirar el contador.\n
            "static __RAY_ACT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n",
            "static __RAY_ACT_WAITERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);\n",
            "static __RAY_ACT_M: std::sync::Mutex<()> = std::sync::Mutex::new(());\n",
            "static __RAY_ACT_CV: std::sync::Condvar = std::sync::Condvar::new();\n",
        ));
        // F3 (--fibers): la actividad global también tiene su lista de esperas (para las FIBRAS en
        // select/salida-de-scope); el condvar sigue cubriendo al hilo main.
        if t.fibers {
            out.push_str(concat!(
                "fn __ray_act_wl() -> &'static ray_runtime::fibers::WaitList {\n",
                "    static W: std::sync::OnceLock<ray_runtime::fibers::WaitList> = std::sync::OnceLock::new();\n",
                "    W.get_or_init(ray_runtime::fibers::WaitList::new)\n}\n",
                "fn __ray_bump() {\n",
                "    __RAY_ACT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);\n",
                "    if __RAY_ACT_WAITERS.load(std::sync::atomic::Ordering::SeqCst) > 0 { { let _g = __RAY_ACT_M.lock().unwrap(); __RAY_ACT_CV.notify_all(); } __ray_act_wl().wake_all(); }\n",
                "}\n",
                // M372: el punto de cesión cooperativo de los canales (fibers::coop).
                "fn __ray_coop() { ray_runtime::fibers::coop(); }\n",
                "fn __ray_spin_worthwhile() -> bool { ray_runtime::fibers::spin_worthwhile() }\n",
                "type __RayFiberSlot = std::sync::Arc<std::sync::OnceLock<ray_runtime::fibers::FiberRef>>;\n",
                "fn __ray_fiber_slot_new() -> __RayFiberSlot { std::sync::Arc::new(std::sync::OnceLock::new()) }\n",
                "fn __ray_fiber_pull(s: &__RayFiberSlot) { if let Some(f) = s.get() { f.pull_home(); } }\n",
            ));
        } else {
            out.push_str(concat!(
                "fn __ray_bump() {\n",
                "    __RAY_ACT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);\n",
                "    if __RAY_ACT_WAITERS.load(std::sync::atomic::Ordering::SeqCst) > 0 { let _g = __RAY_ACT_M.lock().unwrap(); __RAY_ACT_CV.notify_all(); }\n",
                "}\n",
                // Sin fibras (hilo por tarea) el SO reparte: no hay cesión cooperativa.
                "fn __ray_coop() {}\n",
                "fn __ray_spin_worthwhile() -> bool { false }\n",
                "type __RayFiberSlot = ();\n",
                "fn __ray_fiber_slot_new() -> __RayFiberSlot {}\n",
                "fn __ray_fiber_pull(_s: &__RayFiberSlot) {}\n",
            ));
        }
        out.push_str(concat!(
            "fn __ray_wait_activity(act: u64) {\n",
            // IDEAS §131: dentro de un callback de la FFI no se espera; se falla ANTES de contarse
            // como esperante (el contador no se desharía y encarecería cada operación de canal).
            "    if __ray_in_ffi_callback() { __ray_rt_err(__RAY_FFI_CALLBACK_WAIT); }\n",
            "    __RAY_ACT_WAITERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);\n",
            "    let mut g = __RAY_ACT_M.lock().unwrap();\n",
            "    while __RAY_ACT_GEN.load(std::sync::atomic::Ordering::SeqCst) == act {\n",
        ));
        if t.fibers {
            out.push_str(concat!(
                "        g = if ray_runtime::fibers::in_fiber() {\n",
                "            __ray_parked_set(Some(__ray_act_wl().clone()));\n",
                "            let seen = __ray_act_wl().prepare();\n",
                "            drop(g);\n",
                "            if __RAY_ACT_GEN.load(std::sync::atomic::Ordering::SeqCst) == act && !__ray_cancelled() { ray_runtime::fibers::block_on(__ray_act_wl(), seen); }\n",
                "            __ray_parked_set(None);\n",
                "            __RAY_ACT_M.lock().unwrap()\n",
                "        } else { __RAY_ACT_CV.wait_timeout(g, std::time::Duration::from_millis(10)).unwrap().0 };\n",
            ));
        } else {
            out.push_str("        g = __RAY_ACT_CV.wait_timeout(g, std::time::Duration::from_millis(10)).unwrap().0;\n");
        }
        out.push_str(concat!(
            "        if __ray_cancelled() { drop(g); __RAY_ACT_WAITERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst); __ray_rt_err(__RAY_TASK_CANCELLED); }\n",
            "    }\n",
            "    drop(g);\n",
            "    __RAY_ACT_WAITERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);\n",
            "}\n",
            // M116.1: espera de actividad ACOTADA (una sola vez). A diferencia de __ray_wait_activity
            // (que bloquea HASTA que la generación cambie), retorna tras el despertar por notify (un
            // canal listo) O el pulso `d` — el que llegue antes. Es lo que necesita select_timeout:
            // su bucle re-escanea y re-chequea el deadline tras cada retorno, así el plazo vence
            // aunque no haya ninguna actividad de canales que despierte. `d` = min(restante, 10 ms)
            // (raylb L21: con un pulso FIJO de 10 ms, un plazo de 2 ms duraba 10 y uno de 11, 20).
            "fn __ray_wait_activity_once(act: u64, d: std::time::Duration) {\n",
            "    if __ray_in_ffi_callback() { __ray_rt_err(__RAY_FFI_CALLBACK_WAIT); }\n",
            "    __RAY_ACT_WAITERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);\n",
            "    let g = __RAY_ACT_M.lock().unwrap();\n",
            "    if __RAY_ACT_GEN.load(std::sync::atomic::Ordering::SeqCst) == act {\n",
        ));
        if t.fibers {
            out.push_str(concat!(
                "        if ray_runtime::fibers::in_fiber() {\n",
                "            __ray_parked_set(Some(__ray_act_wl().clone()));\n",
                "            let seen = __ray_act_wl().prepare();\n",
                "            drop(g);\n",
                // M319: la espera ACOTADA conserva su pulso (select_timeout re-escanea).
                "            if __RAY_ACT_GEN.load(std::sync::atomic::Ordering::SeqCst) == act && !__ray_cancelled() { ray_runtime::fibers::block_on_timeout_for(__ray_act_wl(), seen, d); }\n",
                "            __ray_parked_set(None);\n",
                "        } else { let _ = __RAY_ACT_CV.wait_timeout(g, d); }\n",
            ));
        } else {
            out.push_str("        let _ = __RAY_ACT_CV.wait_timeout(g, d);\n");
        }
        out.push_str(concat!(
            "    } else { drop(g); }\n",
            "    if __ray_cancelled() { __RAY_ACT_WAITERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst); __ray_rt_err(__RAY_TASK_CANCELLED); }\n",
            "    __RAY_ACT_WAITERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);\n",
            "}\n",
            // Structured concurrency (M12.3) + contención de fallos (H21-N1) + cancelación de hermanas
            // (M12.5, H21-N3): Task<T> = estado compartido (resultado + condvar) que el HILO HIJO rellena
            // al terminar (push, no join) + un token de cancelación. El cuerpo corre bajo `catch_unwind`
            // → un fallo queda CAPTURADO en la Task (`Err(msg)`, como el `Failed` de la VM) y NO mata el
            // proceso; se re-lanza cuando alguien lo OBSERVA (`join`/salida del scope) y encadena hacia
            // arriba hasta main. `wait` es la observación sin re-lanzar (base de `try_join`, H21-N2).
            // La cancelación es COOPERATIVA (como la VM, que solo cancela en los yields del scheduler
            // M:1): una tarea cancelada termina en su siguiente punto BLOQUEANTE (send/recv/join/select/
            // scope); código que corre sin bloquearse no se interrumpe (divergencia menor documentada).
            "struct __TaskState<T> { result: Option<Result<T, String>> }\n",
            // M97.1/M98.1: `consumed` = la tarea ya fue CONSUMIDA (join/try_join la toman; el scope
            // consume a sus hijas al cerrar). Un segundo join → error TASK_CONSUMED (byte-idéntico a
            // la VM, que libera el slot y detecta el handle stale). Un `Failed` consumido cuenta como
            // MANEJADO: `failed()` (el escaneo del scope) lo salta — semántica M97.1.
            "struct __RayTask<T> { inner: std::sync::Arc<__RaySync<__TaskState<T>>>, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>, consumed: std::sync::Arc<std::sync::atomic::AtomicBool>, parked: __RayParked, fiber: __RayFiberSlot }\n",
            "impl<T> Clone for __RayTask<T> { fn clone(&self) -> Self { __RayTask { inner: self.inner.clone(), cancel: self.cancel.clone(), consumed: self.consumed.clone(), parked: self.parked.clone(), fiber: self.fiber.clone() } } }\n",
            "impl<T> RayShow for __RayTask<T> { fn ray_show(&self) -> String { \"<task>\".to_string() } }\n",
            "impl<T: Send + Sync + 'static> __RaySendConv for __RayTask<T> { fn __to_send(self) -> __RaySend { __RaySend::Ch(std::sync::Arc::new(self) as std::sync::Arc<dyn std::any::Any + Send + Sync>) } fn __from_send(__ss: __RaySend) -> Self { match __ss { __RaySend::Ch(__sc) => __sc.downcast_ref::<__RayTask<T>>().expect(\"task type mismatch across threads\").clone(), _ => unreachable!() } } }\n",
            "const __RAY_TASK_CONSUMED: &str = \"task already consumed (join/try_join takes the task)\";\n",
            "impl<T: Send + Clone + 'static> __RayTask<T> {\n",
            "    fn wait(&self) -> Result<T, String> {\n",
            "        let mut st = self.inner.0.lock().unwrap();\n",
            // PERFORMANCE §40: quien va a esperar a una fibra que aún no arrancó se la trae a su worker.
            "        if st.result.is_none() { __ray_fiber_pull(&self.fiber); }\n",
            "        while st.result.is_none() { st = __ray_cv_wait(&self.inner, st); if __ray_cancelled() { drop(st); __ray_rt_err(__RAY_TASK_CANCELLED); } }\n",
            "        st.result.clone().unwrap()\n",
            "    }\n",
            // try_join: consume la tarea entera (Ok y Err) — es la observación + la unión en una.
            // IDEAS §131: dentro de un callback de la FFI no se espera; se falla ANTES de marcar
            // la tarea como consumida, para que un `join` posterior siga valiendo.
            "    fn no_wait_in_callback(&self) { if __ray_in_ffi_callback() && self.inner.0.lock().unwrap().result.is_none() { __ray_rt_err(__RAY_FFI_CALLBACK_WAIT); } }\n",
            "    fn wait_consume(&self) -> Result<T, String> {\n",
            "        self.no_wait_in_callback();\n",
            "        if self.consumed.swap(true, std::sync::atomic::Ordering::SeqCst) { __ray_rt_err(__RAY_TASK_CONSUMED); }\n",
            "        self.wait()\n",
            "    }\n",
            // __task_failed directo (cuerpo del prelude): consume SOLO en Err — en Ok el join que
            // sigue en el envoltorio recoge el valor (y consume él).
            "    fn wait_failed(&self) -> Option<String> {\n",
            "        if self.consumed.load(std::sync::atomic::Ordering::SeqCst) { __ray_rt_err(__RAY_TASK_CONSUMED); }\n",
            "        match self.wait() { Ok(_) => None, Err(m) => { self.consumed.store(true, std::sync::atomic::Ordering::SeqCst); Some(m) } }\n",
            "    }\n",
            "    fn join(&self) -> T { self.no_wait_in_callback(); if self.consumed.swap(true, std::sync::atomic::Ordering::SeqCst) { __ray_rt_err(__RAY_TASK_CONSUMED); } match self.wait() { Ok(v) => v, Err(m) => __ray_rt_err(&m) } }\n",
            "}\n",
            // La cara borrada-de-tipo que un scope guarda de cada hija: sondear su estado SIN bloquear
            // (el hilo hijo escribe su resultado al terminar) y cancelarla.
            "trait __RayScopeChild { fn failed(&self) -> Option<String>; fn done(&self) -> bool; fn cancel_task(&self); fn consume(&self); fn kill_proc(&self) {} }\n",
            "impl<T> __RayScopeChild for __RayTask<T> {\n",
            "    fn failed(&self) -> Option<String> { if self.consumed.load(std::sync::atomic::Ordering::SeqCst) { return None; } match &self.inner.0.lock().unwrap().result { Some(Err(m)) => Some(m.clone()), _ => None } }\n",
            "    fn done(&self) -> bool { self.inner.0.lock().unwrap().result.is_some() }\n",
            "    fn cancel_task(&self) { self.cancel.store(true, std::sync::atomic::Ordering::SeqCst); __ray_parked_wake(&self.parked); __ray_bump(); }\n",
            // M98.1: el scope consume a sus hijas al cerrar (paridad con la VM, que libera los slots):
            // un `join` posterior sobre un handle que escapó del scope → error TASK_CONSUMED.
            "    fn consume(&self) { self.consumed.store(true, std::sync::atomic::Ordering::SeqCst); }\n",
            "}\n",
            // Cada scope activo (por hilo) acumula las tareas lanzadas dentro; `spawn` registra la suya
            // en el scope más interno, si hay.
        ));
        if !t.fibers {
            out.push_str("thread_local! { static __SCOPES: std::cell::RefCell<Vec<Vec<std::boxed::Box<dyn __RayScopeChild>>>> = std::cell::RefCell::new(Vec::new()); }\n");
        }
        out.push_str(concat!(
            ));
        // F2 (--fibers): spawn = FIBRA del scheduler M:N (ray_runtime::fibers) — el pool de hilos
        // NO se emite. El cuerpo es el mismo del modelo de hilos (catch_unwind → resultado en la
        // Task; un fallo cancela los scopes sin cerrar, sin nietos huérfanos, M12.5); el token de
        // cancelación y el registro en el scope del padre van por el CTX por-fibra (viaja con
        // ella entre workers). El JoinHandle de fibers se descarta: la observación es la __RayTask
        // (condvar), que main espera bloqueando y una fibra espera en rondas acotadas de
        // __ray_cv_wait (10 ms) — interino hasta F3 (esperas de fibra nativas).
        if t.fibers {
            out.push_str(concat!(
                // M296: `spawn` hereda el dominio de handles; `spawn_isolated` estrena uno.
                "fn __ray_spawn<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F) -> __RayTask<T> { __ray_spawn_in(f, __ray_domain(), true) }\n",
                "fn __ray_spawn_isolated<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F) -> __RayTask<T> { __ray_spawn_in(f, __ray_fresh_domain(), true) }\n",
                // M365: fijada al worker actual (ray_runtime::fibers::spawn_local).
                "fn __ray_spawn_local<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F) -> __RayTask<T> { __ray_spawn_in(f, __ray_domain(), false) }\n",
                "fn __ray_worker_id() -> i64 { ray_runtime::fibers::current_worker().map(|w| w as i64).unwrap_or(0) }\n",
                "fn __ray_worker_count() -> i64 { ray_runtime::fibers::worker_count() as i64 }\n",
                "fn __ray_spawn_in<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F, domain: u64, anywhere: bool) -> __RayTask<T> {\n",
                "    let task = __RayTask { inner: std::sync::Arc::new(__ray_sync_new(__TaskState { result: None })), cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), consumed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), parked: __ray_parked_new(), fiber: __ray_fiber_slot_new() };\n",
                "    let t = task.clone();\n",
                "    let body = move || {\n",
                "        __ray_set_domain(domain);\n",
                "        __ray_ctx(|c| { c.cancel = Some(t.cancel.clone()); c.parked = Some(t.parked.clone()); });\n",
                "        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|e| __ray_panic_msg(&*e));\n",
                "        if r.is_err() { let frames = __ray_ctx(|c| std::mem::take(&mut c.scopes)); for fr in frames { for c in fr { c.cancel_task(); } } }\n",
                "        let mut st = t.inner.0.lock().unwrap(); st.result = Some(r); drop(st); __ray_notify(&t.inner); __ray_bump();\n",
                "    };\n",
                "    let __h = if anywhere { ray_runtime::fibers::spawn(body) } else { ray_runtime::fibers::spawn_local(body) };\n",
                "    let _ = task.fiber.set(__h.fiber());\n",
                "    let t2 = task.clone();\n",
                "    __ray_ctx(|c| { if let Some(frame) = c.scopes.last_mut() { frame.push(std::boxed::Box::new(t2)); } });\n",
                "    task\n}\n",
            ));
        } else {
            out.push_str(concat!(
                // Pool de hilos (M96): `spawn` REUSA un worker ocioso en vez de crear un hilo del SO por
                // tarea (el webserver spawn-ea por PETICIÓN → miles de creaciones/s bajo carga). Es un
                // thread-cache CRECIENTE (nunca bloquea al spawner: sin worker ocioso → hilo nuevo), porque
                // hay tareas que bloquean indefinidamente (fibras de conexión) y un pool fijo se moriría de
                // deadlock. Protocolo sin pérdida: un worker que agota su ocio solo SALE si logra quitarse
                // de la pila él mismo; si ya no está, es que un spawner lo pop-eó y su job llega (o llegó)
                // → recv bloqueante. El estado THREAD-LOCAL por tarea (token de cancelación, scopes) se
                // resetea entre jobs. El spawner recupera el job de un SendError (worker justo muerto).
                "type __RayJob = std::boxed::Box<dyn FnOnce() + Send + 'static>;\n",
                "type __RayPoolShard = std::sync::Mutex<Vec<(u64, std::sync::mpsc::Sender<__RayJob>)>>;\n",
                // M96e: el pool se SHARDEA (antes: un único Mutex<Vec<...>> global para TODO el proceso).
                // Cada request hace un spawn+retorno-a-pool (M56.5, panic→500), 2 adquisiciones del
                // mismo lock; bajo carga alta eso compite fuerte. Con N listas independientes
                // (round-robin atómico, sin relación entre el shard que elige el spawner y el que
                // elige el worker) la contención cae ~N× — a costa de que un pop puede fallar si el
                // único worker ocioso está en OTRO shard (crea un hilo nuevo de más; desperdicio
                // acotado, nunca deadlock: el invariante "sin worker ocioso → hilo nuevo" se preserva
                // igual, ahora por shard). N escala con los núcleos disponibles.
                "fn __ray_pool_shards() -> &'static [__RayPoolShard] {\n",
                "    static P: std::sync::OnceLock<Vec<__RayPoolShard>> = std::sync::OnceLock::new();\n",
                "    P.get_or_init(|| {\n",
                "        let n = std::thread::available_parallelism().map(|c| c.get()).unwrap_or(4).saturating_mul(2).clamp(4, 64);\n",
                "        (0..n).map(|_| std::sync::Mutex::new(Vec::new())).collect()\n",
                "    })\n}\n",
                "static __RAY_POOL_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n",
                "static __RAY_POOL_RR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);\n",
                "fn __ray_pool_next_shard(shards: &[__RayPoolShard]) -> usize {\n",
                "    __RAY_POOL_RR.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % shards.len()\n}\n",
                // M98.2: tras fallar el pop en el shard round-robin, se SONDEAN los demás shards antes de
                // crear un hilo. Sin el barrido había una TRAMPA DE PARIDAD: spawner (pop) y worker (park)
                // usan el MISMO contador round-robin; en churn secuencial `join(spawn(f))` las llamadas
                // alternan estrictamente (pops en valores pares, parks en impares) y con N shards PAR — N
                // siempre lo es: cores*2 — los residuos mod N son disjuntos → el spawner NUNCA veía al
                // worker aparcado → un hilo del SO nuevo por spawn → EAGAIN y crash en ~20k tareas. El
                // primer probe conserva la baja contención de M96e (el barrido solo corre en el miss).
                "fn __ray_pool_exec(job: __RayJob) {\n",
                "    let mut job = job;\n",
                "    let shards = __ray_pool_shards();\n",
                "    let start = __ray_pool_next_shard(shards);\n",
                "    for off in 0..shards.len() {\n",
                "        let idx = (start + off) % shards.len();\n",
                "        while let Some((_, tx)) = { let w = shards[idx].lock().unwrap().pop(); w } {\n",
                "            match tx.send(job) { Ok(()) => return, Err(e) => job = e.0 }\n",
                "        }\n",
                "    }\n",
                "    std::thread::spawn(move || {\n",
                "        let mut job = job;\n",
                "        loop {\n",
                "            job();\n",
                "            __RAY_CANCEL.with(|c| *c.borrow_mut() = None);\n",
                "            __SCOPES.with(|s| s.borrow_mut().clear());\n",
                "            let (tx, rx) = std::sync::mpsc::channel::<__RayJob>();\n",
                "            let id = __RAY_POOL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);\n",
                "            let shards = __ray_pool_shards();\n",
                "            let shard_idx = __ray_pool_next_shard(shards);\n",
                "            shards[shard_idx].lock().unwrap().push((id, tx));\n",
                "            match rx.recv_timeout(std::time::Duration::from_secs(10)) {\n",
                "                Ok(next) => job = next,\n",
                "                Err(_) => {\n",
                "                    let mut pool = shards[shard_idx].lock().unwrap();\n",
                "                    if let Some(pos) = pool.iter().position(|(i, _)| *i == id) { pool.remove(pos); return; }\n",
                "                    drop(pool);\n",
                "                    match rx.recv() { Ok(next) => job = next, Err(_) => return }\n",
                "                }\n",
                "            }\n",
                "        }\n",
                "    });\n",
                "}\n",
                // M296: `spawn` hereda el dominio de handles; `spawn_isolated` estrena uno.
                "fn __ray_spawn<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F) -> __RayTask<T> { __ray_spawn_in(f, __ray_domain()) }\n",
                "fn __ray_spawn_isolated<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F) -> __RayTask<T> { __ray_spawn_in(f, __ray_fresh_domain()) }\n",
                // rayzip #197: sin fibras (Windows arm64, `--without fibers`) no hay workers M:N: un hilo
                // por tarea. `spawn_local` es un `spawn`, `worker_id()` vale 0 y `worker_count()` da los
                // hilos disponibles (lo que un programa usa para dimensionar su paralelismo).
                "fn __ray_spawn_local<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F) -> __RayTask<T> { __ray_spawn_in(f, __ray_domain()) }\n",
                "fn __ray_worker_id() -> i64 { 0 }\n",
                "fn __ray_worker_count() -> i64 { std::thread::available_parallelism().map(|c| c.get() as i64).unwrap_or(1) }\n",
                "fn __ray_spawn_in<T: Send + Clone + 'static, F: FnOnce() -> T + Send + 'static>(f: F, domain: u64) -> __RayTask<T> {\n",
                "    let task = __RayTask { inner: std::sync::Arc::new(__ray_sync_new(__TaskState { result: None })), cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), consumed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), parked: __ray_parked_new(), fiber: __ray_fiber_slot_new() };\n",
                "    let t = task.clone();\n",
                "    __ray_pool_exec(std::boxed::Box::new(move || {\n",
                "        __ray_set_domain(domain);\n",
                "        __RAY_CANCEL.with(|c| *c.borrow_mut() = Some(t.cancel.clone()));\n",
                "        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|e| __ray_panic_msg(&*e));\n",
                // Una hija que falla con tareas en vuelo cancela los hijos de sus scopes sin cerrar (el
                // unwinding se saltó los pops de __SCOPES) → transitiva, sin nietos huérfanos (M12.5).
                "        if r.is_err() { let frames = __SCOPES.with(|s| std::mem::take(&mut *s.borrow_mut())); for fr in frames { for c in fr { c.cancel_task(); } } }\n",
                "        let mut st = t.inner.0.lock().unwrap(); st.result = Some(r); drop(st); __ray_notify(&t.inner); __ray_bump();\n",
                "    }));\n",
                "    let t2 = task.clone();\n",
                "    __SCOPES.with(|s| { if let Some(frame) = s.borrow_mut().last_mut() { frame.push(std::boxed::Box::new(t2)); } });\n",
                "    task\n}\n",
            ));
        }
        if t.fibers {
            out.push_str("fn __ray_scope_pop() -> Vec<std::boxed::Box<dyn __RayScopeChild>> { __ray_ctx(|c| c.scopes.pop()).unwrap_or_default() }\n");
        } else {
            out.push_str("fn __ray_scope_pop() -> Vec<std::boxed::Box<dyn __RayScopeChild>> { __SCOPES.with(|s| s.borrow_mut().pop()).unwrap_or_default() }\n");
        }
        out.push_str(concat!(
            // Salida del scope (ScopeEnd, M12.3+M12.5): espera a las hijas SIN orden fijo; si alguna
            // falló, cancela a las hermanas pendientes y propaga el fallo observado DE INMEDIATO (antes:
            // unión en orden de registro → un fallo podía esperar para siempre detrás de una hermana
            // bloqueada). La generación se lee ANTES de escanear: un cambio entre escaneo y espera
            // despierta al instante.
            // M357 (raylb L15): `__ray_scope_res` es el scope de un cuerpo que devuelve `Result` — un
            // `Err` mata y cosecha los procesos hijos ANTES de unir las fibras (como la VM).
            // rayhotel #495: si el CUERPO del scope falla, el desenrollado se salta el pop del
            // marco. La guarda lo saca y cancela a las hijas (y mata a los procesos hijos), como
            // la VM. Antes solo lo hacía el envoltorio de una TAREA al terminar: en `main`, o con
            // un `try_call` que recupera el fallo, las hijas seguían, y el marco huérfano adoptaba
            // a las tareas que la fibra lanzara después.
            "struct __RayScopeGuard;\n",
            "impl Drop for __RayScopeGuard { fn drop(&mut self) { for c in __ray_scope_pop() { c.cancel_task(); } } }\n",
            // Y durante la UNIÓN el marco ya salió de la pila: si a la tarea la cancelan mientras
            // espera a sus hijas, el desenrollado las cancela (transitivo, SPEC §9).
            "struct __RayScopeJoin(Vec<std::boxed::Box<dyn __RayScopeChild>>);\n",
            "impl Drop for __RayScopeJoin { fn drop(&mut self) { if std::thread::panicking() { for c in &self.0 { c.cancel_task(); } } } }\n",
            "fn __ray_scope<R, F: FnOnce() -> R>(body: F) -> R { __ray_scope_impl(body, |_| false) }\n",
            "fn __ray_scope_res<T, E, F: FnOnce() -> Result<T, E>>(body: F) -> Result<T, E> { __ray_scope_impl(body, |r| r.is_err()) }\n",
            "fn __ray_scope_impl<R, F: FnOnce() -> R>(body: F, failed: fn(&R) -> bool) -> R {\n",
        ));
        // F2 (--fibers): la pila de scopes vive en el ctx de la fibra (body() puede aparcar y
        // reanudar en otro worker; el push/pop deben ver LA MISMA pila).
        if t.fibers {
            out.push_str("    __ray_ctx(|c| c.scopes.push(Vec::new()));\n    let guard = __RayScopeGuard;\n    let r = body();\n    std::mem::forget(guard);\n    let frame = __ray_ctx(|c| c.scopes.pop().unwrap());\n");
        } else {
            out.push_str("    __SCOPES.with(|s| s.borrow_mut().push(Vec::new()));\n    let guard = __RayScopeGuard;\n    let r = body();\n    std::mem::forget(guard);\n    let frame = __SCOPES.with(|s| s.borrow_mut().pop().unwrap());\n");
        }
        out.push_str(concat!(
            "    let frame = __RayScopeJoin(frame);\n",
            "    if failed(&r) { for c in &frame.0 { c.kill_proc(); } }\n",
            "    loop {\n",
            "        let act = __RAY_ACT_GEN.load(std::sync::atomic::Ordering::SeqCst);\n",
            "        if let Some(m) = frame.0.iter().find_map(|c| c.failed()) {\n",
            "            for c in &frame.0 { c.cancel_task(); }\n",
            "            __ray_rt_err(&m);\n",
            "        }\n",
            "        if frame.0.iter().all(|c| c.done()) { break; }\n",
            "        __ray_wait_activity(act);\n",
            "    }\n",
            "    for c in &frame.0 { c.consume(); }\n", // M98.1: las hijas no sobreviven al scope
            "    r\n}\n",
            // select (M12.4): espera a que algún canal de la lista esté LISTO para recibir (cola no vacía
            // ∨ cerrado) y devuelve el índice del PRIMERO listo (menor índice → determinista en el índice;
            // el ORDEN entre canales listos a la vez depende del scheduling, como la VM multicore por
            // default). Sin busy-wait (H21-N4): si ninguno está listo, espera en la condvar global de
            // actividad (la generación leída antes del escaneo evita perder un send concurrente).
            "fn __ray_select<T>(chs: &[__RayChan<T>]) -> i64 {\n",
            "    loop {\n",
            "        let act = __RAY_ACT_GEN.load(std::sync::atomic::Ordering::SeqCst);\n",
            "        for (i, ch) in chs.iter().enumerate() {\n",
            "            let st = ch.inner.0.lock().unwrap();\n",
            "            if !st.q.is_empty() || st.closed { return i as i64; }\n",
            "        }\n",
            "        __ray_wait_activity(act);\n",
            "    }\n}\n",
            // M116.1: select con PLAZO → índice listo, o -1 al vencer (el sitio lo envuelve en Option).
            // ms <= 0 = poll no bloqueante (escanea una vez, -1 si nada). El despertar por canal listo
            // es inmediato (notify de __ray_wait_activity); el vencimiento se nota en la vuelta siguiente
            // (el pulso de actividad acota la latencia a la cadencia de cancelación, como el resto).
            "fn __ray_select_timeout<T>(chs: &[__RayChan<T>], ms: i64) -> i64 {\n",
            "    let deadline = if ms > 0 { Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64)) } else { None };\n",
            "    loop {\n",
            "        let act = __RAY_ACT_GEN.load(std::sync::atomic::Ordering::SeqCst);\n",
            "        for (i, ch) in chs.iter().enumerate() {\n",
            "            let st = ch.inner.0.lock().unwrap();\n",
            "            if !st.q.is_empty() || st.closed { return i as i64; }\n",
            "        }\n",
            "        let pulse = std::time::Duration::from_millis(10);\n",
            "        let wait = match deadline { None => return -1, Some(d) => { let left = d.saturating_duration_since(std::time::Instant::now()); if left.is_zero() { return -1; } left.min(pulse) } };\n",
            "        __ray_wait_activity_once(act, wait);\n",
            "    }\n}\n",
        ));
    }
    // M107.2 (std/io.read): lectura de stdin POR BYTES. `poll(2)`+`read(2)` crudos en un mod propio
    // (los externs de signals declaran `read` a nivel raíz: el mod evita la colisión). Con fibras,
    // "¿listo YA?" (poll 0) y si no, aparcar la FIBRA en el reactor (`wait_readable(0)`) — el poll
    // previo cubre además el stdin-archivo regular, que epoll no acepta; sin fibras, lectura
    // bloqueante en el hilo de la tarea (correcto en hilo-por-tarea). EOF/error → vacío, como la VM.
    if t.needs_stdin {
        out.push_str(RT_WIN_STDIN);
        out.push_str(concat!(
            "#[cfg(unix)]
",
            "mod __ray_stdin {
",
            "    unsafe extern \"C\" {
",
            "        fn poll(fds: *mut PollFd, nfds: u64, timeout_ms: i32) -> i32;
",
            "        fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
",
            "    }
",
            "    #[repr(C)]
",
            "    struct PollFd { fd: i32, events: i16, revents: i16 }
",
            "    pub fn ready(timeout_ms: i32) -> bool {
",
            "        let mut pfd = PollFd { fd: 0, events: 0x1, revents: 0 };
",
            "        (unsafe { poll(&mut pfd, 1, timeout_ms) }) > 0
",
            "    }
",
            "    pub fn read_max(max: usize) -> Vec<u8> {
",
            "        let mut buf = vec![0u8; max];
",
            "        loop {
",
            "            let n = unsafe { read(0, buf.as_mut_ptr(), buf.len()) };
",
            "            if n >= 0 { buf.truncate(n as usize); return buf; }
",
            "            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted { return Vec::new(); }
",
            "        }
",
            "    }
",
            "}
",
        ));
        if t.fibers {
            out.push_str(concat!(
                "fn __ray_stdin_read(max: i64) -> Vec<u8> {
",
                "    let max = (max.max(1) as usize).min(1 << 20);
",
                "    #[cfg(unix)] { while !__ray_stdin::ready(0) { __ray_fwait_readable(0); } __ray_stdin::read_max(max) }
",
                // M182: la consola de Windows no es sondeable por el reactor: la espera bloqueante
                // va al pool (`run_blocking`) y la fibra aparca mientras tanto.
                "    #[cfg(windows)] { ray_runtime::fibers::run_blocking(move || { let _ = __ray_stdin::ready(-1); __ray_stdin::read_max(max) }) }
",
                "    #[cfg(not(any(unix, windows)))] { use std::io::Read; let mut b = vec![0u8; max]; let n = std::io::stdin().lock().read(&mut b).unwrap_or(0); b.truncate(n); b }
",
                "}
",
                "fn __ray_stdin_read_timeout(max: i64, ms: i64) -> Option<Vec<u8>> {
",
                "    let max = (max.max(1) as usize).min(1 << 20);
",
                "    #[cfg(unix)] {
",
                "        if !__ray_stdin::ready(0) {
",
                // wait_readable_timeout devuelve `true` si VENCIÓ (contrato de fibers.rs): la
                // negación de M107.2 lo tenía al revés — con dato listo devolvía None (lo
                // enmascaraba el re-chequeo de ready en el camino del timeout; lo destapó la
                // query DA1 de capabilities() dentro de raw, hallazgo de rallyx).
                "            if ms <= 0 || __ray_fwait_readable_timeout(0, ms) { return None; }
",
                "            if !__ray_stdin::ready(0) { return None; }
",
                "        }
",
                "        Some(__ray_stdin::read_max(max))
",
                "    }
",
                "    #[cfg(windows)] { ray_runtime::fibers::run_blocking(move || { if !__ray_stdin::ready(ms.clamp(0, i32::MAX as i64) as i32) { return None; } Some(__ray_stdin::read_max(max)) }) }
",
                "    #[cfg(not(any(unix, windows)))] { let _ = ms; use std::io::Read; let mut b = vec![0u8; max]; let n = std::io::stdin().lock().read(&mut b).unwrap_or(0); b.truncate(n); Some(b) }
",
                "}
",
            ));
        } else {
            out.push_str(concat!(
                "fn __ray_stdin_read(max: i64) -> Vec<u8> {
",
                "    let max = (max.max(1) as usize).min(1 << 20);
",
                "    #[cfg(unix)] { __ray_stdin::read_max(max) }
",
                "    #[cfg(windows)] { let _ = __ray_stdin::ready(-1); __ray_stdin::read_max(max) }
",
                "    #[cfg(not(any(unix, windows)))] { use std::io::Read; let mut b = vec![0u8; max]; let n = std::io::stdin().lock().read(&mut b).unwrap_or(0); b.truncate(n); b }
",
                "}
",
                "fn __ray_stdin_read_timeout(max: i64, ms: i64) -> Option<Vec<u8>> {
",
                "    let max = (max.max(1) as usize).min(1 << 20);
",
                "    #[cfg(unix)] {
",
                "        if !__ray_stdin::ready(ms.clamp(0, i32::MAX as i64) as i32) { return None; }
",
                "        Some(__ray_stdin::read_max(max))
",
                "    }
",
                "    #[cfg(windows)] { if !__ray_stdin::ready(ms.clamp(0, i32::MAX as i64) as i32) { return None; } Some(__ray_stdin::read_max(max)) }
",
                "    #[cfg(not(any(unix, windows)))] { let _ = ms; use std::io::Read; let mut b = vec![0u8; max]; let n = std::io::stdin().lock().read(&mut b).unwrap_or(0); b.truncate(n); Some(b) }
",
                "}
",
            ));
        }
    }
    // M107.3 (std/term): isatty/tamaño/modo crudo. El MISMO diseño que el host de la VM
    // (src/builtins.rs, mod term_host): termios como buffer OPACO de 128 bytes (el layout por SO
    // deja de importar), `cfmakeraw(3)` rellena los flags, y `atexit(3)` garantiza la
    // restauración en la salida normal y en `std::process::exit`. Unix; en otras plataformas
    // is_tty=false / size=[] / raw=err.
    // ray-sublime #512: en Linux una app con ventanas sale sin correr los `atexit` registrados
    // antes de cerrar su última ventana; con `std/ui` enlazado, la restauración se apunta también
    // en `ui::before_exit`.
    let before_exit = if t.needs_rt_ui { "#[cfg(target_os = \"linux\")] ray_runtime::ui::before_exit(restore);" } else { "" };
    if t.needs_term {
        out.push_str(RT_WIN_TERM);
        out.push_str(concat!(
            "#[cfg(unix)]\n",
            "mod __ray_term {\n",
            "    use std::sync::atomic::{AtomicBool, Ordering};\n",
            "    unsafe extern \"C\" {\n",
            "        fn isatty(fd: i32) -> i32;\n",
            "        fn tcgetattr(fd: i32, t: *mut u8) -> i32;\n",
            "        fn tcsetattr(fd: i32, act: i32, t: *const u8) -> i32;\n",
            "        fn cfmakeraw(t: *mut u8);\n",
            "        fn ioctl(fd: i32, req: u64, ...) -> i32;\n",
            "        fn atexit(f: extern \"C\" fn()) -> i32;\n",
            "        fn signal(sig: i32, handler: usize) -> usize;\n",
            "        fn raise(sig: i32) -> i32;\n",
            "    }\n",
            "    const SIG_DFL: usize = 0;\n",
            "    const SIG_ERR: usize = usize::MAX;\n",
            "    #[cfg(any(target_os = \"macos\", target_os = \"ios\", target_os = \"freebsd\"))]\n",
            "    const TIOCGWINSZ: u64 = 0x4008_7468;\n",
            "    #[cfg(not(any(target_os = \"macos\", target_os = \"ios\", target_os = \"freebsd\")))]\n",
            "    const TIOCGWINSZ: u64 = 0x5413;\n",
            "    #[repr(C)]\n",
            "    struct WinSize { rows: u16, cols: u16, xp: u16, yp: u16 }\n",
            "    static mut ORIGINAL: [u8; 128] = [0; 128];\n",
            "    static SAVED: AtomicBool = AtomicBool::new(false);\n",
            "    static ARMED: AtomicBool = AtomicBool::new(false);\n",
            "    static RAW_DEPTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);\n",
            "    pub fn is_tty(fd: i32) -> bool { unsafe { isatty(fd) == 1 } }\n",
            "    pub fn size() -> Option<(i64, i64)> {\n",
            "        for fd in [1, 0, 2] {\n",
            "            let mut ws = WinSize { rows: 0, cols: 0, xp: 0, yp: 0 };\n",
            "            if unsafe { ioctl(fd, TIOCGWINSZ, &mut ws as *mut WinSize) } == 0 && ws.cols > 0 { return Some((ws.cols as i64, ws.rows as i64)); }\n",
            "        }\n",
            "        None\n    }\n",
            "    pub fn size_px() -> Option<(i64, i64)> {\n",
            "        for fd in [1, 0, 2] {\n",
            "            let mut ws = WinSize { rows: 0, cols: 0, xp: 0, yp: 0 };\n",
            "            if unsafe { ioctl(fd, TIOCGWINSZ, &mut ws as *mut WinSize) } == 0 && ws.xp > 0 && ws.yp > 0 { return Some((ws.xp as i64, ws.yp as i64)); }\n",
            "        }\n",
            "        None\n    }\n",
            "    extern \"C\" fn restore() {\n",
            "        if SAVED.load(Ordering::Acquire) { unsafe { tcsetattr(0, 2, std::ptr::addr_of!(ORIGINAL) as *const u8) }; }\n",
            "    }\n",
            // atexit no corre ante señal fatal (ray dev relanza con SIGTERM): restaurar y
            // re-lanzar con la disposición default. Solo se arma sobre disposiciones DEFAULT
            // (signals()/SIG_IGN del programa mandan). Espejo exacto de src/builtins.rs.
            "    extern \"C\" fn restore_and_die(sig: i32) {\n",
            "        if SAVED.load(Ordering::Acquire) { unsafe { tcsetattr(0, 2, std::ptr::addr_of!(ORIGINAL) as *const u8) }; }\n",
            "        unsafe { signal(sig, SIG_DFL); raise(sig); }\n",
            "    }\n",
            "    fn arm_signal_restore() {\n",
            "        for sig in [1, 2, 15] {\n",
            "            let old = unsafe { signal(sig, restore_and_die as *const () as usize) };\n",
            "            if old != SIG_DFL && old != SIG_ERR { unsafe { signal(sig, old) }; }\n",
            "        }\n    }\n",
            "    fn disarm_signal_restore() {\n",
            "        let ours = restore_and_die as *const () as usize;\n",
            "        for sig in [1, 2, 15] {\n",
            "            let old = unsafe { signal(sig, SIG_DFL) };\n",
            "            if old != ours && old != SIG_ERR { unsafe { signal(sig, old) }; }\n",
            "        }\n    }\n",
            "    pub fn raw_on() -> Result<(), String> {\n",
            "        if RAW_DEPTH.load(Ordering::Acquire) > 0 { RAW_DEPTH.fetch_add(1, Ordering::AcqRel); return Ok(()); }\n",
            "        let mut cur = [0u8; 128];\n",
            "        unsafe {\n",
            "            if tcgetattr(0, cur.as_mut_ptr()) != 0 { return Err(format!(\"stdin is not a terminal: {}\", std::io::Error::last_os_error())); }\n",
            "            if !SAVED.load(Ordering::Acquire) { std::ptr::copy_nonoverlapping(cur.as_ptr(), std::ptr::addr_of_mut!(ORIGINAL) as *mut u8, 128); SAVED.store(true, Ordering::Release); }\n",
            "            if !ARMED.swap(true, Ordering::AcqRel) { atexit(restore); ",
        ));
        out.push_str(before_exit);
        out.push_str(concat!(
            " }\n",
            "            cfmakeraw(cur.as_mut_ptr());\n",
            "            if tcsetattr(0, 2, cur.as_ptr()) != 0 { return Err(format!(\"could not enter raw mode: {}\", std::io::Error::last_os_error())); }\n",
            "        }\n",
            "        arm_signal_restore();\n",
            "        RAW_DEPTH.fetch_add(1, Ordering::AcqRel);\n",
            "        Ok(())\n    }\n",
            "    pub fn raw_off() -> Result<(), String> {\n",
            "        if !SAVED.load(Ordering::Acquire) { return Ok(()); }\n",
            "        if RAW_DEPTH.load(Ordering::Acquire) > 1 { RAW_DEPTH.fetch_sub(1, Ordering::AcqRel); return Ok(()); }\n",
            "        if unsafe { tcsetattr(0, 2, std::ptr::addr_of!(ORIGINAL) as *const u8) } != 0 { return Err(format!(\"could not restore the terminal: {}\", std::io::Error::last_os_error())); }\n",
            "        disarm_signal_restore();\n",
            "        RAW_DEPTH.store(0, Ordering::Release);\n",
            "        Ok(())\n    }\n",
            "}\n",
            "fn __ray_term_is_tty(fd: i64) -> bool {\n",
            "    #[cfg(unix)] { __ray_term::is_tty(fd as i32) }\n",
            "    #[cfg(windows)] { __ray_term::is_tty(fd as i32) }\n",
            "    #[cfg(not(any(unix, windows)))] { let _ = fd; false }\n",
            "}\n",
            "fn __ray_term_size() -> Option<(i64, i64)> {\n",
            "    #[cfg(unix)] { __ray_term::size() }\n",
            "    #[cfg(windows)] { __ray_term::size() }\n",
            "    #[cfg(not(any(unix, windows)))] { None }\n",
            "}\n",
            "fn __ray_term_size_px() -> Option<(i64, i64)> {\n",
            "    #[cfg(unix)] { __ray_term::size_px() }\n",
            "    #[cfg(windows)] { __ray_term::size_px() }\n",
            "    #[cfg(not(any(unix, windows)))] { None }\n",
            "}\n",
            "fn __ray_term_raw(on: bool) -> Result<(), String> {\n",
            "    // El hilo escritor de print es ASINCRONO: drenar ANTES de tocar el termios,\n",
            "    // o la salida encolada en modo cocido se escribiria ya en crudo (\\n sin \\r —\n",
            "    // escalera; hallazgo de raycode). Cubre entrar Y salir: ambos pasan por aqui.\n",
            "    __ray_flush_prints();\n",
            "    #[cfg(unix)] { if on { __ray_term::raw_on() } else { __ray_term::raw_off() } }\n",
            "    #[cfg(windows)] { if on { __ray_term::raw_on() } else { __ray_term::raw_off() } }\n",
            "    #[cfg(not(any(unix, windows)))] { let _ = on; Err(\"raw mode is not supported on this platform\".to_string()) }\n",
            "}\n",
        ));
    }
    // signals() (M88.1/M107.4): el canal de señales del SO (SIGTERM=15/SIGINT=2/SIGWINCH=28 — el
    // 28 coincide en macOS/BSD y Linux). El truco del self-pipe (como
    // la VM, `src/builtins.rs`): el handler (async-signal-safe: solo `write`) escribe el nº de señal a un
    // pipe; un hilo lector lo lee (bloqueante) y lo envía al canal. FFI a libc sin crates (siempre
    // enlazada). M168: en Windows el equivalente es `SetConsoleCtrlHandler` (Ctrl-C/Break → 2;
    // cierre/logoff/apagado → 15): el handler corre en un hilo del SO y envía al canal directo (sin
    // fibras en Windows, el canal es el de hilos). Otras plataformas: no compila (diferido).
    if t.needs_signals {
        out.push_str(concat!(
            "#[cfg(unix)] static __RAY_SIG_PIPE_W: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);\n",
            // rayeval #596: estas declaraciones viven en la raíz del crate, junto a las funciones del
            // programa — con el nombre de libc a secas, un `fn write(…)` del usuario las tapaba
            // (E0428). Se declaran con nombre propio y `link_name`.
            "#[cfg(unix)] unsafe extern \"C\" { #[link_name = \"pipe\"] fn __ray_c_pipe(fds: *mut i32) -> i32; #[link_name = \"read\"] fn __ray_c_read(fd: i32, buf: *mut u8, n: usize) -> isize; #[link_name = \"write\"] fn __ray_c_write(fd: i32, buf: *const u8, n: usize) -> isize; #[link_name = \"signal\"] fn __ray_c_signal(sig: i32, handler: usize) -> usize; }\n",
            "#[cfg(unix)] extern \"C\" fn __ray_on_signal(sig: i32) {\n",
            "    let b = sig as u8; let w = __RAY_SIG_PIPE_W.load(std::sync::atomic::Ordering::Relaxed);\n",
            "    if w >= 0 { unsafe { let _ = __ray_c_write(w, &b as *const u8, 1); } }\n}\n",
            "#[cfg(windows)] #[link(name = \"kernel32\")] unsafe extern \"system\" { fn SetConsoleCtrlHandler(handler: Option<unsafe extern \"system\" fn(u32) -> i32>, add: i32) -> i32; }\n",
            "#[cfg(windows)] static __RAY_SIG_CHAN: std::sync::OnceLock<__RayChan<i64>> = std::sync::OnceLock::new();\n",
            "#[cfg(windows)] unsafe extern \"system\" fn __ray_on_ctrl(event: u32) -> i32 {\n",
            "    let sig: i64 = match event { 0 | 1 => 2, 2 | 5 | 6 => 15, _ => return 0 };\n",
            "    if let Some(ch) = __RAY_SIG_CHAN.get() { ch.send(sig); }\n",
            "    if sig == 15 { std::thread::sleep(std::time::Duration::from_millis(4000)); }\n",
            "    1\n}\n",
            "#[cfg(windows)] fn __ray_signals() -> __RayChan<i64> {\n",
            "    __RAY_SIG_CHAN.get_or_init(|| { let ch: __RayChan<i64> = __RayChan::make(None); unsafe { SetConsoleCtrlHandler(Some(__ray_on_ctrl), 1); } ch }).clone()\n}\n",
            // M357 (raylb L1): señal EXTRA por el mismo self-pipe — SIGHUP, SIGQUIT, SIGUSR1/2 (la
            // misma lista que la VM, `signals_host::listen`). Windows: sin señales POSIX → false.
            "#[cfg(windows)] fn __ray_signal_listen(_sig: i64) -> bool { false }\n",
            "#[cfg(unix)] fn __ray_signal_listen(sig: i64) -> bool {\n",
            "    let usr: [i64; 2] = if cfg!(any(target_os = \"macos\", target_os = \"ios\", target_os = \"freebsd\", target_os = \"openbsd\", target_os = \"netbsd\")) { [30, 31] } else { [10, 12] };\n",
            "    if sig != 1 && sig != 3 && !usr.contains(&sig) { return false; }\n",
            "    unsafe { __ray_c_signal(sig as i32, __ray_on_signal as *const () as usize); }\n",
            "    true\n}\n",
            "#[cfg(unix)] fn __ray_signals() -> __RayChan<i64> {\n",
            "    static CHAN: std::sync::OnceLock<__RayChan<i64>> = std::sync::OnceLock::new();\n",
            "    CHAN.get_or_init(|| {\n",
            "        let ch: __RayChan<i64> = __RayChan::make(None);\n",
            "        let mut fds = [0i32; 2];\n",
            "        unsafe { if __ray_c_pipe(fds.as_mut_ptr()) == 0 {\n",
            "            __RAY_SIG_PIPE_W.store(fds[1], std::sync::atomic::Ordering::Release);\n",
            "            __ray_c_signal(15, __ray_on_signal as *const () as usize);\n",
            "            __ray_c_signal(2, __ray_on_signal as *const () as usize);\n",
            "            __ray_c_signal(28, __ray_on_signal as *const () as usize);\n",
            "        } }\n",
            "        let rfd = fds[0]; let ch2 = ch.clone();\n",
            "        std::thread::spawn(move || loop {\n",
            "            let mut b = 0u8; let n = unsafe { __ray_c_read(rfd, &mut b as *mut u8, 1) };\n",
            "            if n == 1 { ch2.send(b as i64); } else if n == 0 { break; }\n",
            "        });\n",
            "        ch\n",
            "    }).clone()\n}\n",
        ));
    }
    // std/ffi.errno (revisión FFI jul 2026): lectura del errno del hilo actual. Mismo trío de
    // plataformas que src/ffi.rs (la impl de la VM) → mismo valor en ambos motores. Con externs
    // `blocking`, run_blocking (ray-runtime) ya repone en el worker el errno del hilo del pool.
    // M417 (rayffi #215): `ffi.library_available(lib)` — los mismos nombres de archivo que prueba la
    // VM (src/ffi.rs `lib_filenames`), con dlopen/LoadLibraryA y cierre inmediato; `c`/`m` siempre.
    if t.needs_ffi_lib_available {
        out.push_str(concat!(
            "fn __ray_ffi_lib_available(lib: &str) -> bool {\n",
            "    if lib == \"c\" || lib == \"m\" { return true; }\n",
            "    let names: Vec<String> = if cfg!(target_os = \"macos\") { vec![format!(\"lib{lib}.dylib\"), format!(\"{lib}.dylib\"), lib.to_string()] }\n",
            "        else if cfg!(windows) { vec![format!(\"{lib}.dll\"), format!(\"lib{lib}.dll\"), lib.to_string()] }\n",
            "        else { vec![format!(\"lib{lib}.so\"), format!(\"lib{lib}.so.6\"), lib.to_string()] };\n",
            "    #[cfg(unix)]\n",
            "    {\n",
            "        unsafe extern \"C\" { fn dlopen(path: *const std::ffi::c_char, flags: i32) -> *mut std::ffi::c_void; fn dlclose(h: *mut std::ffi::c_void) -> i32; }\n",
            "        for n in names {\n",
            "            let Ok(c) = std::ffi::CString::new(n) else { continue };\n",
            "            let h = unsafe { dlopen(c.as_ptr(), 1) };\n",
            "            if !h.is_null() { unsafe { dlclose(h); } return true; }\n",
            "        }\n",
            "        false\n",
            "    }\n",
            "    #[cfg(windows)]\n",
            "    {\n",
            "        unsafe extern \"system\" { fn LoadLibraryA(name: *const u8) -> *mut std::ffi::c_void; fn FreeLibrary(h: *mut std::ffi::c_void) -> i32; }\n",
            "        for n in names {\n",
            "            let Ok(c) = std::ffi::CString::new(n) else { continue };\n",
            "            let h = unsafe { LoadLibraryA(c.as_ptr() as *const u8) };\n",
            "            if !h.is_null() { unsafe { FreeLibrary(h); } return true; }\n",
            "        }\n",
            "        false\n",
            "    }\n",
            "    #[cfg(not(any(unix, windows)))]\n",
            "    { let _ = names; false }\n",
            "}\n",
        ));
    }
    if t.needs_ffi_errno {
        out.push_str(concat!(
            "fn __ray_ffi_errno() -> i64 {\n",
            "    #[cfg(target_os = \"linux\")] unsafe extern \"C\" { #[link_name = \"__errno_location\"] fn __ray_errno_ptr() -> *mut i32; }\n",
            "    #[cfg(target_os = \"android\")] unsafe extern \"C\" { #[link_name = \"__errno\"] fn __ray_errno_ptr() -> *mut i32; }\n",
            "    #[cfg(all(unix, not(any(target_os = \"linux\", target_os = \"android\"))))] unsafe extern \"C\" { #[link_name = \"__error\"] fn __ray_errno_ptr() -> *mut i32; }\n",
            "    #[cfg(windows)] unsafe extern \"C\" { #[link_name = \"_errno\"] fn __ray_errno_ptr() -> *mut i32; }\n",
            "    unsafe { *__ray_errno_ptr() as i64 }\n",
            "}\n",
        ));
    }
    // PRNG (SplitMix64, mismo que la VM) + reloj monotónico, solo si el programa usa monotonic/random.
    // M96d: estado THREAD-LOCAL (antes: un único Mutex<u64> global). Bajo `log_requests` cada
    // request genera un trace_id/span_id vía `random.below` (net/trace.ray: 32+16 dígitos hex =
    // 48 llamadas) — con el estado global eso son 48 adquisiciones de lock POR PETICIÓN sobre un
    // único mutex, muchas más que las del registro de handles (M96c) y, medido bajo carga, el
    // cuello de botella dominante. Como el uso documentado es "identifican, no autentican — no
    // necesitan cripto" (net/trace.ray), no hace falta coordinación entre hilos: cada hilo lleva
    // su propia secuencia SplitMix64, sembrada distinto (reloj + un contador atómico) para que dos
    // hilos no repitan la misma secuencia. `random_seed` fija la semilla del hilo LLAMADOR
    // (semántica más simple que antes, no peor: ya no había reproducibilidad entre hilos con el
    // Mutex global tampoco, un `send`/mutación concurrente entre hilos competía igual por orden).
    // M416 (rayzip #200): `time.local_offset_ms` — el mismo código que `builtins::local_offset_ms`
    // (localtime_r en unix; SystemTimeToTzSpecificLocalTime en Windows; 0 en lo demás).
    if t.needs_local_offset {
        out.push_str(concat!(
            "#[cfg(unix)]\n",
            "fn __ray_local_offset_ms(ms: i64) -> i64 {\n",
            "    use std::ffi::{c_char, c_int, c_long};\n",
            "    #[repr(C)] struct Tm { tm_sec: c_int, tm_min: c_int, tm_hour: c_int, tm_mday: c_int, tm_mon: c_int, tm_year: c_int, tm_wday: c_int, tm_yday: c_int, tm_isdst: c_int, tm_gmtoff: c_long, tm_zone: *const c_char }\n",
            "    unsafe extern \"C\" { fn tzset(); fn localtime_r(t: *const c_long, tm: *mut Tm) -> *mut Tm; }\n",
            "    let secs = ms.div_euclid(1000) as c_long;\n",
            "    let mut tm = Tm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: std::ptr::null() };\n",
            "    let ok = unsafe { tzset(); !localtime_r(&secs, &mut tm).is_null() };\n",
            "    if ok { tm.tm_gmtoff as i64 * 1000 } else { 0 }\n}\n",
            "#[cfg(windows)]\n",
            "fn __ray_local_offset_ms(ms: i64) -> i64 {\n",
            "    #[repr(C)] #[derive(Default)] struct St { year: u16, month: u16, dow: u16, day: u16, hour: u16, minute: u16, second: u16, millis: u16 }\n",
            "    #[repr(C)] #[derive(Default)] struct Ft { lo: u32, hi: u32 }\n",
            "    unsafe extern \"system\" { fn FileTimeToSystemTime(ft: *const Ft, st: *mut St) -> i32; fn SystemTimeToTzSpecificLocalTime(tz: *const u8, utc: *const St, local: *mut St) -> i32; fn SystemTimeToFileTime(st: *const St, ft: *mut Ft) -> i32; }\n",
            "    let ft100 = (ms + 11_644_473_600_000i64).saturating_mul(10_000);\n",
            "    if ft100 < 0 { return 0; }\n",
            "    let ft = Ft { lo: ft100 as u32, hi: (ft100 >> 32) as u32 };\n",
            "    let (mut utc, mut local, mut back) = (St::default(), St::default(), Ft::default());\n",
            "    let ok = unsafe { FileTimeToSystemTime(&ft, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 && SystemTimeToFileTime(&local, &mut back) != 0 };\n",
            "    if !ok { return 0; }\n",
            "    ((((back.hi as i64) << 32) | back.lo as i64) - ft100) / 10_000\n}\n",
            "#[cfg(not(any(unix, windows)))]\n",
            "fn __ray_local_offset_ms(_ms: i64) -> i64 { 0 }\n",
        ));
    }
    if t.needs_time_rng {
        out.push_str(concat!(
            "fn __ray_monotonic_start() -> std::time::Instant {\n",
            "    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();\n",
            "    *START.get_or_init(std::time::Instant::now)\n}\n",
            "fn __ray_monotonic() -> i64 { __ray_monotonic_start().elapsed().as_millis() as i64 }\n",
            "fn __ray_monotonic_nanos() -> i64 { __ray_monotonic_start().elapsed().as_nanos() as i64 }\n",
            "fn __ray_rng_seed() -> u64 {\n",
            "    static CTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n",
            "    let c = CTR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);\n",
            "    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x9E37_79B9_7F4A_7C15);\n",
            "    t ^ c.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1)\n}\n",
            "thread_local! { static __RAY_RNG: std::cell::Cell<u64> = std::cell::Cell::new(__ray_rng_seed()); }\n",
            "fn __ray_next_u64() -> u64 {\n",
            "    __RAY_RNG.with(|c| {\n",
            "        let s = c.get().wrapping_add(0x9E37_79B9_7F4A_7C15); c.set(s);\n",
            "        let mut z = s;\n",
            "        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);\n",
            "        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);\n",
            "        z ^ (z >> 31)\n    })\n}\n",
            "fn __ray_random_f64() -> f64 { (__ray_next_u64() >> 11) as f64 / (1u64 << 53) as f64 }\n",
            "fn __ray_random_int(n: i64) -> i64 { if n <= 0 { 0 } else { (__ray_next_u64() % (n as u64)) as i64 } }\n",
            "fn __ray_random_seed(n: i64) { __RAY_RNG.with(|c| c.set(n as u64)); }\n",
        ));
    }
}
