//! M146 — `std/ui` (IDEAS §80 F1): la PRIMITIVA ventana + webview. Una ventana nativa del SO
//! con el webview del sistema cargando una URL (el patrón: el webserver embebido del programa);
//! el IPC JS↔raylang es el propio framework web — este módulo no inventa mensajería.
//!
//! **El contrato del hilo principal** (la pieza estructural): AppKit exige poseer el hilo 1 del
//! proceso y su run loop. Aquí no hay `ui.run()` de cara al usuario — el host (el binario `ray`
//! o el `main` emitido por el transpilador) registra un *waker* con [`set_main_thread_waker`] y
//! deja el hilo 1 esperando; la PRIMERA operación de UI dispara el waker, el hilo 1 entra en
//! [`run_main_loop`] (NSApplication + `[NSApp run]`, para el resto de la vida del proceso) y
//! toda operación posterior se despacha ahí vía `dispatch_async_f` (libdispatch en C plano, sin
//! blocks). Sin waker registrado (tests de cargo, embedding) la operación falla con `Err` —
//! nunca espera.
//!
//! **Eventos**: cola global + self-pipe (el patrón de `watch.rs`/`signals()`): el delegate de
//! AppKit encola y escribe un octeto; el lector (VM/nativo) aparca la fibra por readiness del
//! extremo de lectura y drena al despertar. Ni la VM ni el scheduler saben de AppKit.
//!
//! **Backends**: AppKit/WKWebView en macOS (frameworks siempre presentes, se enlazan al build —
//! `#[link(kind = "framework")]`, sin build.rs); GTK3 + WebKitGTK en Linux (M147d, por `dlopen`
//! EN RUNTIME — sin headers de build; sin las libs → `Err` claro, patrón ALSA de audio);
//! `RAY_UI_BACKEND=headless` = ventanas de mesa (tabla en memoria, `close` sintetiza el evento
//! `closed`) en cualquier OS — la vía de los tests/CI, como `RAY_AUDIO_SINK=null` en audio.
//! Objective-C A MANO y GTK A MANO (sin crates objc/wry: la lección cpal de M145 — los crates
//! de webview exigen toolchains GTK/WebKit en build).

#![cfg(all(feature = "ui", any(unix, windows)))]

use std::collections::{HashMap, VecDeque};
use std::sync::{Condvar, Mutex, OnceLock};

// M177 (Windows): sin self-pipe — la cola global basta. El lector de la VM aparca sin fd (el
// respaldo de M170 la reintenta cada 1 ms) y el intérprete espera en la condvar.
#[cfg(unix)]
unsafe extern "C" {
    fn pipe(fds: *mut i32) -> i32;
    fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
    fn write(fd: i32, buf: *const u8, n: usize) -> isize;
    // Variádica a propósito (lección de arm64, como en watch.rs/audio.rs).
    #[link_name = "fcntl"]
    fn fcntl_raw(fd: i32, cmd: i32, ...) -> i32;
}
#[cfg(unix)]
const F_GETFL: i32 = 3;
#[cfg(unix)]
const F_SETFL: i32 = 4;
#[cfg(any(target_os = "linux", target_os = "android"))]
const O_NONBLOCK: i32 = 0o4000; // M156: bionic también es 0o4000 (android es unix, no "linux")
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
const O_NONBLOCK: i32 = 0x0004;

// ── La cola global de eventos + self-pipe ────────────────────────────────────

/// Un evento de UI: `(kind, ventana, tag)`. `"closed"` (la ventana se fue de la pantalla, sea
/// por el botón rojo o por `close(h)` — exactamente una vez por ventana; tag vacío) y `"menu"`
/// (M148: un item de menú custom; ventana 0 — el menú es de la app — y tag del item).
type Event = (String, i64, String);

struct Events {
    queue: Mutex<VecDeque<Event>>,
    /// Para la espera BLOQUEANTE (intérprete): `next_blocking` duerme aquí, no sondea.
    ready: Condvar,
    pipe_rd: i32,
    #[cfg_attr(windows, allow(dead_code))] // M177: en Windows no hay self-pipe (siempre -1)
    pipe_wr: i32,
}

fn events() -> &'static Events {
    static EVENTS: OnceLock<Events> = OnceLock::new();
    EVENTS.get_or_init(|| {
        #[allow(unused_mut)]
        let mut fds = [-1i32; 2];
        #[cfg(unix)]
        {
            // SAFETY: pipe escribe dos fds válidos. Si fallara (sin fds), el self-pipe queda en -1:
            // `event_fd` devolvería un fd inválido y el aparcado fallaría con error, no colgado.
            if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
                fds = [-1, -1];
            }
            // Ambos extremos NO-bloqueantes: el lector drena sin colgarse y el escritor (el hilo de
            // AppKit) jamás se bloquea — con el pipe lleno se omite el octeto (la cola manda; el
            // lector drena huérfanos al vaciarla, patrón watch.rs).
            for fd in fds {
                if fd >= 0 {
                    unsafe {
                        let fl = fcntl_raw(fd, F_GETFL);
                        fcntl_raw(fd, F_SETFL, fl | O_NONBLOCK);
                    }
                }
            }
        }
        Events {
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            pipe_rd: fds[0],
            pipe_wr: fds[1],
        }
    })
}

/// M152/M157: el shim del puente IPC, inyectado como user script en el webview (mac/GTK; las
/// plantillas de los shells iOS/Android llevan la MISMA lógica adaptada a su transporte).
/// Superficie: `window.ray.send(v)` (v no-string viaja como JSON — M157) y
/// `window.ray.request(v) -> Promise` (M157: sobre con id `\u0001q\u0001<id>\u0001<payload>`;
/// el programa responde con `ui.reply(w, id, valor)`, que resuelve la Promise vía
/// `window.ray._deliver` — TODO sobre el eval_js fire-and-forget existente: cero cambios
/// nativos). Los NULs se eliminan; el lado nativo siempre ve un C-string completo.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))] // el shell móvil lleva el shim copiado en su plantilla
pub(crate) const RAY_JS_SHIM: &str = r#"(function(){var p={},n=0;function e(t){return typeof t==="string"?t:JSON.stringify(t)}function q(s){window.webkit.messageHandlers.ray.postMessage(String(s).replace(/\u0000/g,""))}window.ray={send:function(t){q(e(t))},request:function(t){n=n+1;var i=n;return new Promise(function(r){p[i]=r;q("\u0001q\u0001"+i+"\u0001"+e(t))})},_deliver:function(i,v){var r=p[i];if(r){delete p[i];r(v)}},_deliver_json:function(i,t){var r=p[i];if(r){delete p[i];r(JSON.parse(t))}},titlebar_height:0,backend:"native"};document.addEventListener("mousedown",function(ev){if(ev.button!==0)return;var path=ev.composedPath?ev.composedPath():[ev.target],i,el,drag=false;for(i=0;i<path.length;i++){el=path[i];if(!(el&&el.matches))continue;if(el.matches("button,a,input,select,textarea,[data-ray-no-drag]"))return;if(el.matches("[data-ray-drag]")){drag=true;break}}if(!drag)return;ev.preventDefault();q(ev.detail>=2?"\u0001zoom":"\u0001drag")},true)})();"#;

/// M328: los mensajes de CONTROL del shim (no llegan al programa): arrastrar la ventana desde una
/// zona `data-ray-drag` de la página y hacer zoom con doble clic — lo que hace la barra de título
/// del sistema, para las ventanas `full_content`/`borderless` donde la página la sustituye.
pub(crate) const SHIM_DRAG: &str = "\u{1}drag";
pub(crate) const SHIM_ZOOM: &str = "\u{1}zoom";
/// ray-minutauro #613: `window.print()` de la página, que WKWebView no atiende por sí solo: el
/// shim de macOS lo manda por el canal y el host abre el diálogo de impresión de esa página.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) const SHIM_PRINT: &str = "\u{1}print";

/// M225: el literal JS de `s` (entre comillas dobles), escapado en UNA pasada — `\\`, `"`,
/// `\n`, `\r`, NUL (el NSString nace de un C-string) y los separadores U+2028/U+2029 que JS
/// trata como salto de línea. Antes vivía en `std/ui.ray` carácter a carácter con `out + c`
/// (cuadrático: 1 MB tardaba 16 s); aquí 1 MB son ~2 ms.
pub fn js_string_literal(s: &str, out: &mut String) {
    out.reserve(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\u0000"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// M225: resuelve la Promise de `window.ray.request` nº `id` en la ventana `id_window` con `value`
/// (`as_json` = la página recibe `JSON.parse(value)`, un objeto, vía `_deliver_json`). Construye
/// el `eval_js` aquí, en una pasada nativa, sin pasar por strings de raylang.
pub fn reply(window: i64, id: i64, value: &str, as_json: bool) -> Result<(), String> {
    let mut js = String::with_capacity(value.len() + 80);
    // ray-surf #551: en modo script no hay `window.ray`: la respuesta va a la función privada,
    // con la clave (la página no puede leer lo que se evalúa ni sustituir esa función).
    if let Some(key) = bridge_key(window) {
        // La respuesta lleva la clave a la página. Si el script privado no llegó a instalarse
        // (un error de sintaxis en el `user_script` tira el script entero, con la función de
        // entrega), la página puede definir la suya y recibirla. Por eso solo se contesta a una
        // petición que llegó FIRMADA de esa ventana: sin script instalado no hay ninguna.
        if !script_requests().lock().unwrap().remove(&(window, id)) {
            return Err(format!("ui: no pending request {id} from the script of this window"));
        }
        js.push_str("window.");
        js.push_str(PRIVATE_DELIVER);
        js.push_str("(\"");
        js.push_str(&key);
        js.push_str("\",");
        js.push_str(&id.to_string());
        js.push(',');
        js_string_literal(value, &mut js);
        js.push_str(if as_json { ",true)" } else { ",false)" });
        let sent = eval_js(window, &js);
        if sent.is_err() {
            // No salió: la petición sigue pendiente.
            script_requests().lock().unwrap().insert((window, id));
        }
        return sent;
    }
    js.push_str(if as_json { "window.ray._deliver_json(" } else { "window.ray._deliver(" });
    js.push_str(&id.to_string());
    js.push(',');
    js_string_literal(value, &mut js);
    js.push(')');
    // En mundo aislado el `window.ray` del script no existe en el mundo de la página.
    eval_js_in(window, &js, in_script_world(window))
}

/// M159: cota dura de la cola de eventos. Red de seguridad contra una página hostil o rota
/// que inunda `window.ray.send` con el consumidor parado: la cola jamás crece sin límite y el
/// hilo de UI jamás bloquea. Con la cola llena se descarta el `"message"` MÁS VIEJO (en el
/// flood real el frente es un message — O(1) en la práctica); los `"closed"`/`"menu"` no se
/// descartan salvo el caso patológico de una cola entera sin messages (consumidor muerto):
/// ahí cae el más viejo igualmente — la cota nunca se excede. El descarte no es silencioso:
/// contador + aviso a stderr (throttled). El evento sintético "dropped" queda diferido
/// (IDEAS §81.1): sería superficie pública nueva.
const UI_EVENT_QUEUE_CAP: usize = 65536;

/// Total de eventos descartados por el cap (proceso entero); alimenta el throttle del aviso.
static DROPPED_EVENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// M441 (rayreq #316): el último marco EMITIDO (o fijado como línea base) por ventana: un `frame`
/// igual al anterior no se emite (Windows manda WM_SIZE/WM_MOVE también al crear y al mostrar la
/// ventana; GTK, configure-event al mapearla). Se limpia al cerrar.
fn last_frames() -> &'static Mutex<HashMap<i64, (i64, i64, i64, i64)>> {
    static LAST: std::sync::OnceLock<Mutex<HashMap<i64, (i64, i64, i64, i64)>>> = std::sync::OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// M441: fija la línea base del marco de una ventana SIN emitir evento (la colocación inicial
/// no es «el usuario la movió»). La misma regla en todos los backends: `open` la fija al volver
/// del backend; GTK además durante la gracia de colocación del gestor de ventanas.
fn prime_frame(id: i64, frame: (i64, i64, i64, i64)) {
    last_frames().lock().unwrap().insert(id, frame);
}

/// ray-webos #542: las ventanas que están en pantalla completa.
fn fullscreen_ids() -> &'static Mutex<std::collections::HashSet<i64>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<i64>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// ray-webos #542: la ventana entró o salió de pantalla completa → ("fullscreen", id,
/// "true"/"false"), solo si cambió. Punto único: lo llaman los avisos del sistema (macOS, GTK:
/// también el botón verde o el atajo del gestor de ventanas) y las órdenes donde la pantalla
/// completa es nuestra (Windows, headless).
fn note_fullscreen(id: i64, on: bool) {
    {
        let mut set = fullscreen_ids().lock().unwrap();
        let changed = if on { set.insert(id) } else { set.remove(&id) };
        if !changed {
            return;
        }
    }
    // Una ventana ya cerrada no cuenta nada más: el sistema puede avisar de que salió de
    // pantalla completa mientras se cierra, después de su `closed`.
    if !window_gone(id) {
        push_event("fullscreen", id, if on { "true" } else { "false" });
    }
}

/// ray-sublime #576: la ventana EMPIEZA a entrar (`on`) o a salir de pantalla completa →
/// ("fullscreen_starting", id, "true"/"false"). Solo donde el cambio es una animación (macOS);
/// el estado de `is_fullscreen` no cambia hasta el "fullscreen" del final.
#[cfg(target_os = "macos")]
fn note_fullscreen_starting(id: i64, on: bool) {
    if !window_gone(id) {
        push_event("fullscreen_starting", id, if on { "true" } else { "false" });
    }
}

/// ray-webos #542: ¿está la ventana en pantalla completa? `Err` si no es una ventana abierta
/// (una vista no lo es: se pregunta por su ventana).
pub fn is_fullscreen(id: i64) -> Result<bool, String> {
    match windows().lock().unwrap().get(&id).filter(|w| !w.closed) {
        None => Err("ui: not an open window".to_string()),
        Some(WinState { win: Win::View { .. }, .. }) => Err("ui: 'is_fullscreen' works on a window, not on a view".to_string()),
        Some(_) => Ok(fullscreen_ids().lock().unwrap().contains(&id)),
    }
}

/// M441: ("frame", id, "x,y,w,h") si el marco cambió respecto al último emitido.
fn push_frame_event(id: i64, frame: (i64, i64, i64, i64)) {
    {
        let mut last = last_frames().lock().unwrap();
        if last.get(&id) == Some(&frame) {
            return;
        }
        last.insert(id, frame);
    }
    push_event("frame", id, &format!("{},{},{},{}", frame.0, frame.1, frame.2, frame.3));
}

// Aplica la cota sobre la cola YA bloqueada (llamado con el lock tomado, antes del push).
fn enforce_queue_cap(q: &mut VecDeque<Event>) {
    if q.len() < UI_EVENT_QUEUE_CAP {
        return;
    }
    let victim = q
        .iter()
        // Lo que nace de una página (que puede ser ajena) cae antes que lo del sistema: sus
        // mensajes y, con `page_events`, su carga, su URL y su título.
        .position(|(kind, _, _)| matches!(kind.as_str(), "message" | "title" | "navigation" | "load"))
        .unwrap_or(0); // caso patológico: sin eventos de página, cae el más viejo (la cota manda)
    q.remove(victim);
    let n = DROPPED_EVENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    // Primer descarte y luego cada 4096: señal sin inundar stderr.
    if n == 1 || n.is_multiple_of(4096) {
        eprintln!("ui: event queue full ({UI_EVENT_QUEUE_CAP}); dropped {n} events (oldest first)");
    }
}

/// M370: el inyector headless de lo que el sistema «pide abrir» (precedente RAY_UI_MSG): con
/// `RAY_UI_OPEN=/ruta/a:/ruta/b` (separador `:`) se encolan esos eventos ("open", 0, ruta) UNA
/// vez por proceso, al abrir la primera ventana headless o al esperar el primer evento — como
/// haría macOS con un `open -a App ruta` al arrancar. Permite probar el handler sin un .app.
pub(crate) fn headless_inject_open_once() {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !headless() || DONE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if let Ok(list) = std::env::var("RAY_UI_OPEN") {
        for p in list.split(':').filter(|p| !p.is_empty()) {
            push_event("open", 0, p);
        }
    }
}

/// M374 (ray-sublime #148): «la app terminó de lanzarse». En macOS lo marca
/// `applicationDidFinishLaunching:` — AppKit entrega ANTES los `application:openURLs:` del
/// lanzamiento (entre will- y didFinishLaunching), así que lo soltado sobre el icono ya está en
/// la cola cuando se marca. En GTK/Windows lo marca `run_main_loop` al inicializar (allí lo del
/// lanzamiento viaja en argv).
fn launch_gate() -> &'static (Mutex<bool>, Condvar) {
    static GATE: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new();
    GATE.get_or_init(|| (Mutex::new(false), Condvar::new()))
}

#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
fn mark_launched() {
    let (flag, changed) = launch_gate();
    *flag.lock().unwrap() = true;
    changed.notify_all();
}

#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
fn wait_launched(timeout: std::time::Duration) -> bool {
    let (flag, changed) = launch_gate();
    let deadline = std::time::Instant::now() + timeout;
    let mut done = flag.lock().unwrap();
    while !*done {
        let rem = deadline.saturating_duration_since(std::time::Instant::now());
        if rem.is_zero() {
            return false;
        }
        done = changed.wait_timeout(done, rem).unwrap().0;
    }
    true
}

/// M374 (ray-sublime #148): lo que el sistema pidió abrir AL LANZAR la app, de forma
/// determinista y antes de cualquier ventana: arranca la app (como haría la primera ventana o
/// menú), espera a que termine de lanzarse y devuelve —sacándolas de la cola, no volverán como
/// eventos— las rutas de los `"open"` recibidos hasta entonces. Un editor decide así si
/// restaura la sesión o abre solo la carpeta soltada. Headless: `RAY_UI_OPEN`. Lo que llegue
/// después, con la app corriendo, sigue siendo evento `"open"`.
pub fn launch_paths() -> Result<Vec<String>, String> {
    if headless() {
        headless_inject_open_once();
    } else {
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        {
            ensure_app()?;
            if !wait_launched(std::time::Duration::from_secs(5)) {
                return Err("ui: the application did not finish launching".to_string());
            }
        }
    }
    let ev = events();
    let mut q = ev.queue.lock().unwrap();
    let mut paths: Vec<String> = Vec::new();
    q.retain(|(kind, _, tag)| {
        if kind == "open" {
            paths.push(tag.clone());
            false
        } else {
            true
        }
    });
    if !paths.is_empty() {
        drain_pipe(ev.pipe_rd, paths.len());
    }
    Ok(paths)
}

/// M405: ejecuta `f` en el hilo 1 de Windows (el de las ventanas y el bucle de mensajes), arrancando
/// el host si hace falta: `std/media` crea ahí su ventana oculta y habla con WinRT.
#[cfg(all(windows, feature = "ui"))]
pub(crate) fn win_main_sync<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    ensure_app()?;
    win::on_main_sync(f)
}

/// M403: una orden de los controles multimedia del sistema → `("media", 0, tag)`.
pub(crate) fn push_media_event(tag: &str) {
    push_event("media", 0, tag);
}

/// M442: una notificación pulsada → `("notification", 0, tag)` (ver `notify::tap_tag`).
pub(crate) fn push_notification_event(tag: &str) {
    push_event("notification", 0, tag);
}

/// M448: la respuesta a una alarma de `std/alarm` (`tag` = `id\taction\tdata`) → evento `"alarm"`.
pub(crate) fn push_alarm_event(tag: &str) {
    push_event("alarm", 0, tag);
}

/// M442: ¿backend headless? (lo consulta `notify`, que vive en otro módulo).
pub(crate) fn is_headless() -> bool {
    headless()
}

/// M442: el `notify` de M371 sin bundle (macOS: centro clásico/osascript; Linux: libnotify) —
/// el camino al que cae `std/notify` donde no hay UNUserNotificationCenter.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
pub(crate) fn legacy_notify(title: &str, body: &str, tag: &str, sound: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        return mac::notify(title.to_string(), body.to_string(), tag.to_string(), sound);
    }
    #[cfg(target_os = "linux")]
    {
        let _ = sound;
        return gtk::notify(title.to_string(), body.to_string(), tag.to_string());
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (title, body, tag, sound);
        Err("ui: notifications are not available on this platform yet".to_string())
    }
}

/// M442: ¿corre dentro de un `.app` con identificador? (solo entonces existe
/// UNUserNotificationCenter en macOS).
#[cfg(target_os = "macos")]
pub(crate) fn apple_bundled() -> bool {
    mac::bundled()
}

/// M442: el delegate de AppKit/UserNotifications de `ui.rs` (pulsaciones y presentación en primer
/// plano), para que `notify` lo instale en el centro.
#[cfg(target_os = "macos")]
pub(crate) fn mac_un_delegate() -> *mut std::ffi::c_void {
    // SAFETY: crea (una vez) el objeto delegate; seguro desde cualquier hilo.
    unsafe { mac::menu_target() }
}

/// M442: una petición genérica al shell móvil con respuesta (`std/notify` en Android). Sin shell
/// o con un shell anterior, `Err` que dice cómo regenerarlo.
#[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
#[cfg_attr(not(target_os = "android"), allow(dead_code))] // iOS habla con UserNotifications sin pasar por el shell
pub(crate) fn shell_request(op: &str, arg: &str) -> Result<String, String> {
    shell::request(op, arg)
}

fn push_event(kind: &str, window: i64, tag: &str) {
    EVENT_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if kind == "closed" {
        last_frames().lock().unwrap().remove(&window);
    }
    let ev = events();
    {
        let mut q = ev.queue.lock().unwrap();
        // M441 (rayreq #316): un `frame` que nadie ha leído aún se SUSTITUYE por el más nuevo de
        // la misma ventana (GTK emite configure-event en cada paso del arrastre; a la app solo le
        // sirve el último marco).
        if kind == "frame"
            && let Some(last) = q.back_mut()
            && last.0 == "frame"
            && last.1 == window
        {
            last.2 = tag.to_string();
        } else {
            enforce_queue_cap(&mut q);
            q.push_back((kind.to_string(), window, tag.to_string()));
        }
    }
    ev.ready.notify_all();
    #[cfg(unix)]
    if ev.pipe_wr >= 0 {
        // SAFETY: un octeto a un fd nuestro; con el pipe lleno se omite (ver arriba).
        unsafe { write(ev.pipe_wr, [1u8].as_ptr(), 1) };
    }
}

/// El fd por el que aparca la fibra (extremo de lectura del self-pipe, no-bloqueante).
pub fn event_fd() -> i32 {
    events().pipe_rd
}

/// El siguiente evento si ya hay uno, SIN bloquear. Consume un octeto del pipe por evento
/// entregado; con la cola vacía drena los huérfanos (para no despertar en falso).
/// ¿Hay algún evento en cola? Sin consumirlo. M177: lo consulta el respaldo sin fd del scheduler
/// de la VM (Windows) para despertar la fibra SOLO cuando hay algo — despertarla a ciegas cada
/// 1 ms renovaba el plazo de `next_event_timeout` y nunca vencía (el mismo caso de stdin, M173).
pub fn has_pending_event() -> bool {
    headless_inject_open_once();
    !events().queue.lock().unwrap().is_empty()
}

pub fn try_next_event() -> Option<(String, i64, String)> {
    headless_inject_open_once();
    let ev = events();
    let mut q = ev.queue.lock().unwrap();
    match q.pop_front() {
        Some(e) => {
            drain_pipe(ev.pipe_rd, 1);
            Some(e)
        }
        None => {
            drain_pipe(ev.pipe_rd, usize::MAX);
            None
        }
    }
}

/// El siguiente evento BLOQUEANDO el hilo (el intérprete, oráculo secuencial): espera en la
/// condvar de la cola — sin sondeo. `ms < 0` = sin plazo; `ms == 0` = sin esperar (pepa #342:
/// «mirar» la cola, como `select_timeout(chs, 0)`); `None` = plazo vencido.
pub fn next_event_blocking(ms: i64) -> Option<(String, i64, String)> {
    if ms == 0 {
        return try_next_event();
    }
    headless_inject_open_once();
    let ev = events();
    let deadline = if ms > 0 {
        Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64))
    } else {
        None
    };
    let mut q = ev.queue.lock().unwrap();
    loop {
        if let Some(e) = q.pop_front() {
            drain_pipe(ev.pipe_rd, 1);
            return Some(e);
        }
        match deadline {
            None => q = ev.ready.wait(q).unwrap(),
            Some(d) => {
                let rem = d.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    return None;
                }
                q = ev.ready.wait_timeout(q, rem).unwrap().0;
            }
        }
    }
}

/// M217 (ray-sublime #9): en headless, `RAY_UI_EXIT_AFTER_MS=N` termina el proceso (salida 0)
/// cuando pasan N ms sin que se haya encolado ningún evento y la cola está vacía — el event loop
/// de una app de std/ui no acaba nunca por sí solo y en CI había que matarlo desde fuera
/// (`perl -e 'alarm N'`). Es un hilo vigilante independiente del motor (la VM aparca la fibra en
/// el fd de eventos, no en `next_event_blocking`), arrancado una vez en la primera ventana.
fn start_headless_exit_watchdog() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(after) = headless_exit_after() else { return };
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || loop {
        let seen = EVENT_SEQ.load(std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(after);
        let quiet = EVENT_SEQ.load(std::sync::atomic::Ordering::SeqCst) == seen
            && events().queue.lock().unwrap().is_empty();
        if quiet {
            if ui_trace() {
                eprintln!("[ui] exit: no event for {} ms (RAY_UI_EXIT_AFTER_MS)", after.as_millis());
            }
            use std::io::Write;
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
    });
}

/// M217: cuenta de eventos encolados (para el vigilante de salida del headless).
static EVENT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// M217: `RAY_UI_TRACE=1` — trazas del backend headless en stderr.
pub(crate) fn ui_trace() -> bool {
    std::env::var_os("RAY_UI_TRACE").is_some_and(|v| !v.is_empty() && v != "0")
}

/// M217: `RAY_UI_EXIT_AFTER_MS=N` (solo headless) — tras N ms sin eventos, el proceso termina.
fn headless_exit_after() -> Option<std::time::Duration> {
    if !headless() {
        return None;
    }
    std::env::var("RAY_UI_EXIT_AFTER_MS").ok()?.parse::<u64>().ok().map(std::time::Duration::from_millis)
}

// Lee hasta `max` octetos del pipe (no-bloqueante) y los descarta.
fn drain_pipe(fd: i32, max: usize) {
    if fd < 0 {
        return; // Windows (M177): no hay self-pipe
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 64];
        let mut left = max;
        while left > 0 {
            let want = buf.len().min(left);
            // SAFETY: buf vive durante la llamada; el fd es nuestro.
            let n = unsafe { read(fd, buf.as_mut_ptr(), want) };
            if n <= 0 {
                break;
            }
            left -= n as usize;
        }
    }
    let _ = max;
}

// ── El registro de ventanas ──────────────────────────────────────────────────

/// Una ventana viva. Los punteros objc se guardan como `usize` y SOLO se dereferencian en el
/// hilo principal (toda operación se despacha ahí) — el mapa en sí es datos ordinarios.
enum Win {
    /// Backend de mesa: la ventana solo existe como fila (tests/CI). `frame` es el marco
    /// `(x, y, ancho, alto)` que `frame` devuelve (#245): lo que abrir, `set_position` y
    /// `set_size` dejarían. Los backends reales se lo preguntan a la ventana.
    Headless { frame: (i64, i64, i64, i64) },
    /// ray-surf #550: una VISTA dentro de una ventana — un rectángulo del área de contenido de
    /// `parent`, con su propio handle. Puede llevar una página (un webview) o solo su fondo.
    /// `frame` es el último marco pedido `(x, y, ancho, alto)`, en puntos desde la esquina
    /// superior izquierda del contenido de la ventana. Sin `mac` es una vista de mesa (headless).
    View {
        parent: i64,
        frame: (i64, i64, i64, i64),
        has_page: bool,
        #[cfg(target_os = "macos")]
        mac: Option<mac::ViewHandles>,
        #[cfg(target_os = "linux")]
        gtk: Option<gtk::ViewHandles>,
        #[cfg(windows)]
        win: Option<win::ViewHandles>,
    },
    #[cfg(target_os = "macos")]
    Mac {
        window: usize,
        webview: usize,
        delegate: usize,
    },
    /// §80b: una "ventana" del SHELL móvil (iOS; o el modo de prueba `ui-shell`): el shell
    /// posee el webview — aquí solo queda la fila (los handlers C hacen el trabajo).
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    Shell,
    /// M147d: GTK3 + WebKitGTK (Linux, por dlopen). `alive` lo apaga el handler de `destroy` —
    /// TODA closure despachada al hilo gtk lo re-chequea antes de tocar los punteros (el botón
    /// de cerrar del WM destruye la ventana por debajo nuestro: anti use-after-destroy).
    #[cfg(target_os = "linux")]
    Gtk {
        window: usize,
        webview: usize,
        alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
    /// M179: ventana Win32 + WebView2 (Windows). `alive` lo apaga WM_DESTROY (el usuario cerró):
    /// las closures despachadas lo re-chequean antes de tocar el hwnd.
    #[cfg(windows)]
    Windows {
        hwnd: usize,
        alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
}

struct WinState {
    win: Win,
    /// ¿Ya se emitió su evento `closed`? (El botón rojo y `close(h)` convergen aquí: una vez.)
    closed: bool,
    /// M257: si el cierre del USUARIO (botón, ⌘W/Alt+F4, WM del sistema) debe convertirse en el
    /// evento `close_requested` en vez de cerrar. `close(h)` siempre cierra (es el programa).
    intercept_close: bool,
}

/// Clave del mapa: el ID DEL LLAMADOR (el handle del registro del host) — así los eventos
/// llevan directamente el handle que el programa conoce, sin tabla de traducción en el borde.
fn windows() -> &'static Mutex<HashMap<i64, WinState>> {
    static WINDOWS: OnceLock<Mutex<HashMap<i64, WinState>>> = OnceLock::new();
    WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// ray-surf #529: las ventanas abiertas con `bridge = "off"`. Su página puede ser de
/// cualquiera: no recibe `window.ray` y lo que mande a mano por el canal nativo se descarta.
fn bridge_off() -> &'static Mutex<std::collections::HashSet<i64>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<i64>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// ray-surf #551: las ventanas (y vistas) abiertas con `bridge = "script"`, con su clave. Su
/// página puede ser de cualquiera y no recibe `window.ray`; el `user_script` del programa
/// recibe un `ray` privado que firma cada mensaje con esta clave, y lo que llegue sin ella por
/// el canal nativo se descarta.
fn bridge_keys() -> &'static Mutex<HashMap<i64, String>> {
    static MAP: OnceLock<Mutex<HashMap<i64, String>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

/// ray-surf #537: las ventanas abiertas con `transparent`. Para ellas «sin color» es no pintar
/// nada, no el fondo del sistema (ver `set_background`).
fn transparent_ids() -> &'static Mutex<std::collections::HashSet<i64>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<i64>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// `bridge = "script"` NO está disponible (DESIGN §517): el script privado corre en el mundo de
/// la página, y la revisión previa a la 1.27.125 encontró una forma nueva de sacarle la clave
/// en seis tandas seguidas; la última, reproducida en un WKWebView real (WebKit reinyecta el
/// user script en el mismo global tras `document.open()`, con los built-ins ya sustituidos por
/// la página). Volverá sobre mundos aislados. El código se queda, con sus pruebas unitarias,
/// pero nada lo enciende fuera de ellas: ni una opción ni el entorno (una variable lo
/// reactivaría también en el binario de una app, en la máquina de su usuario).
///
/// ray-surf #551, segunda vuelta (DESIGN §525): en macOS vuelve sobre un MUNDO AISLADO
/// (`WKContentWorld`): el script y su canal viven en un global de JavaScript que la página no
/// ve, así que no hay clave que robar. Linux y Windows siguen en `Err`.
fn script_bridge_enabled() -> bool {
    cfg!(test) || cfg!(target_os = "macos")
}

/// ¿Va el modo script por mundo aislado (sin clave)? En macOS, fuera de las pruebas unitarias
/// (que ejercitan el camino de la clave sobre ventanas sin pantalla).
fn uses_script_world() -> bool {
    cfg!(all(target_os = "macos", not(test)))
}

/// ¿Se puede abrir con `bridge = "script"` aquí? Se pregunta al VALIDAR las opciones: el
/// backend de macOS crea la ventana y su delegate antes que el webview, y un `Err` a esas
/// alturas los dejaría sin soltar.
fn script_bridge_available() -> Result<(), String> {
    if !script_bridge_enabled() {
        return Err(SCRIPT_BRIDGE_WITHDRAWN.to_string());
    }
    #[cfg(all(target_os = "macos", not(test)))]
    if !headless() && !mac::has_content_worlds() {
        return Err("ui: bridge = \"script\" needs macOS 11 or later".to_string());
    }
    Ok(())
}

const SCRIPT_BRIDGE_WITHDRAWN: &str = "ui: bridge = \"script\" is only available on macOS for now (use \"off\" for a window with foreign web)";

/// Las ventanas (y vistas) cuyo modo script va por mundo aislado: su `user_script` y su
/// `window.ray` viven en el mundo `ray` de WebKit, y `reply` evalúa ahí.
fn script_worlds() -> &'static Mutex<std::collections::HashSet<i64>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<i64>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

fn in_script_world(id: i64) -> bool {
    script_worlds().lock().unwrap().contains(&id)
}

/// Las peticiones (`ray.request`) que llegaron firmadas de una ventana en modo script y aún no
/// se contestaron: (ventana, nº de petición). Ver `reply`.
fn script_requests() -> &'static Mutex<std::collections::HashSet<(i64, i64)>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<(i64, i64)>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// Cuántas peticiones del modo script pueden estar pendientes a la vez (todas las ventanas).
const SCRIPT_REQUESTS_CAP: usize = 65536;

fn bridge_key(id: i64) -> Option<String> {
    bridge_keys().lock().unwrap().get(&id).cloned()
}

/// Una clave nueva de 128 bits, en hex. En Unix sale del generador del sistema (`/dev/urandom`).
/// Donde no lo hay (Windows) cada mitad es un SipHash con semilla propia: la std siembra sus
/// claves desde el sistema una vez POR HILO, así que cada mitad se pide en un hilo nuevo y no
/// comparte semilla ni con la otra ni con ninguna clave anterior.
fn random_key() -> String {
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut bytes = [0u8; 16];
        if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).is_ok() {
            return bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    let half = || {
        use std::hash::{BuildHasher, Hasher};
        let fresh = || std::collections::hash_map::RandomState::new().build_hasher().finish();
        std::thread::spawn(fresh).join().unwrap_or_else(|_| fresh())
    };
    format!("{:016x}{:016x}", half(), half())
}

/// ray-surf #551: el `user_script` de una ventana en modo script, tal como se inyecta. Va en el
/// mundo de la página (WebView2 no tiene otro), así que su canal se protege con lo único que la
/// página no puede tocar:
/// - la clave vive en una variable de una función: la página no la alcanza;
/// - el `postMessage` nativo se guarda ligado ANTES de que corra ningún script de la página;
/// - firmar es concatenar primitivos (`"…" + K + "…" + s`): no llama a nada que la página
///   pueda sustituir (ni `replace`, ni métodos de `String.prototype`). Por lo mismo los NUL
///   (el lado nativo lee una cadena de C y cortaría ahí) se quitan carácter a carácter, con
///   índices y `+`, y no con el `replace` del shim normal;
/// - las respuestas llegan por una función no configurable ni escribible de `window`, que
///   compara la clave: la página no puede cambiarla por otra que la lea, ni falsificar una
///   respuesta.
/// - TODO el script es de modo estricto (un `"use strict"` en la función de fuera, que
///   heredan las privadas y también el script del programa). La página consigue que corra
///   código suyo DENTRO de esas funciones (un getter en `Object.prototype.toJSON` mientras se
///   serializa un mensaje, en `Object.prototype.then` mientras se resuelve una respuesta, o
///   en cualquier cosa de la página que el script del programa lea), y desde ahí una función
///   no estricta se alcanza por `caller` y sus argumentos se leen por `arguments`: así salían
///   la clave (`window.__ray_deliver.arguments`, o la fuente de la función de fuera con
///   `Function.prototype.toString`), el `send` privado, y las funciones del script del
///   programa, que la página podía llamar con argumentos suyos. De una función estricta
///   `caller` no da nada y `arguments` es un `TypeError`.
/// Los números de petición no empiezan en 1: cada documento arranca su cuenta en un número
/// propio (la hora y un sorteo, tomados antes de que corra la página). El programa anota las
/// peticiones pendientes por (ventana, número), y con la cuenta desde 1 la petición de un
/// documento nuevo se confundía con la que dejó pendiente el anterior tras una navegación.
/// Las piezas privadas (la clave, el `postMessage` guardado, las tablas) viven en una función
/// aparte que solo devuelve `ray`; el script del programa corre en otra, hermana, y lo recibe
/// como parámetro (en modo estricto `arguments` no se lee desde fuera). Así una variable del
/// script que se llame como una de las privadas no las pisa ni las lee.
/// Al instalarse en un documento, el `ray` privado avisa (`PRIVATE_DOCUMENT`, firmado): las
/// peticiones que el documento anterior dejó pendientes ya no tienen a quién contestar.
/// Si la función de entrega ya está en este global, el script no hace nada: WebKit lo vuelve a
/// inyectar en el MISMO global tras `document.open()`, cuando la página ya ha podido sustituir
/// `Function.prototype.bind` y quedarse con lo que el script firme.
/// Lo que el modo estricto NO cierra, y está documentado: el script comparte mundo con la
/// página. Una función suya que él mismo entregue a la página (un `addEventListener`, un
/// callback) la puede llamar la página, y lo que lea del DOM es palabra de la página.
fn private_script_source(key: &str, script: &str) -> String {
    format!(
        "(function(){{\"use strict\";var ray=(function(){{var K=\"{key}\",w=window,h=(w.webkit&&w.webkit.messageHandlers&&w.webkit.messageHandlers.ray)||(w.chrome&&w.chrome.webview);if(!h||(\"{hook}\" in w))return;\
var post=h.postMessage.bind(h),S=JSON.stringify,P=JSON.parse,Pr=Promise,p=Object.create(null),n=(Date.now()%1000000000)*1000000+((Math.random()*1000000)|0);\
function z(s){{s=\"\"+s;var i=0,o,c;for(;i<s.length;i=i+1)if(s[i]===\"\\u0000\")break;if(i===s.length)return s;\
o=\"\";for(i=0;i<s.length;i=i+1){{c=s[i];if(c!==\"\\u0000\")o=o+c}}return o}}\
function e(t){{return z(typeof t===\"string\"?t:S(t))}}function q(s){{post(\"\\u0001k\"+K+\"\\u0001\"+s)}}\
try{{Object.defineProperty(w,\"{hook}\",{{value:function(k,i,v,j){{if(k!==K)return;var r=p[i];if(r){{delete p[i];r(j?P(v):v)}}}}}})}}catch(x){{}}\
q(\"\\u0001d\");\
return {{send:function(t){{q(e(t))}},request:function(t){{n=n+1;var i=n;return new Pr(function(r){{p[i]=r;q(\"\\u0001q\\u0001\"+i+\"\\u0001\"+e(t))}})}}}}}})();if(!ray)return;\
(function(ray){{\n{script}\n}})(ray)}})();",
        hook = PRIVATE_DELIVER,
    )
}

/// Lo primero que el `ray` privado manda en cada documento (firmado): «documento nuevo».
const PRIVATE_DOCUMENT: &str = "\u{1}d";

/// El nombre de la función de `window` por la que llegan las respuestas en modo script.
const PRIVATE_DELIVER: &str = "__ray_deliver";

/// ¿Recibe la página de esta ventana el shim (`window.ray`)? No con el puente apagado ni en
/// modo script.
#[allow(dead_code)] // lo usan los backends que deciden por id (Windows, el servidor de páginas)
fn injects_shim(id: i64) -> bool {
    !bridge_is_off(id) && bridge_key(id).is_none()
}

/// ¿Se descarta sin mirar lo que la página de `id` mandó por el canal nativo? Sí con el puente
/// apagado, y en modo script todo lo que no venga firmado: ni mensajes, ni órdenes de arrastre
/// o zoom, ni sueltas. En mundo aislado no hay firma y los mensajes solo pueden venir del
/// script, pero las órdenes de arrastre y zoom las dispara un oyente del DOM, que la página
/// comparte (`data-ray-drag` y un `mousedown` sintético): ahí se descartan siempre.
#[allow(dead_code)] // en headless nadie recibe del canal nativo
fn drops_page_message(id: i64, body: &str) -> bool {
    if in_script_world(id) && (body == SHIM_DRAG || body == SHIM_ZOOM || body == SHIM_PRINT) {
        return true;
    }
    accepted_page_message(id, body).is_none()
}

/// El shim para el mundo aislado del modo script: el de siempre, salvo que el contador de
/// peticiones arranca en un número al azar en cada documento. Con el `n=0` de fábrica, la
/// respuesta tardía a la petición 1 del documento anterior resolvería la petición 1 del nuevo
/// (la página decide cuándo se navega): el script recibiría, sobre otra página, un dato que
/// era para la de antes. `Date` y `Math` son los del mundo aislado: la página no los toca.
#[allow(dead_code)] // solo macOS inyecta en un mundo aislado
fn script_world_shim(shim: &str) -> String {
    shim.replacen("var p={},n=0;", "var p={},n=(Date.now()%1000000000)*1000000+((Math.random()*1000000)|0);", 1)
}

/// Lo que cuenta de un mensaje que la página de `id` mandó por el canal nativo: nada con el
/// puente apagado; en modo script, solo lo firmado, ya sin su firma; si no, todo. No copia la
/// clave ni compone el prefijo.
fn accepted_page_message(id: i64, body: &str) -> Option<&str> {
    // Una ventana ya cerrada tampoco: su página sigue viva hasta que muere la ventana nativa,
    // y para entonces ya se olvidó si tenía el puente apagado o una clave.
    if window_gone(id) || bridge_is_off(id) {
        return None;
    }
    match bridge_keys().lock().unwrap().get(&id) {
        // La firma es `\u{1}k<clave>\u{1}` que pone el `ray` privado, comparada por partes.
        Some(key) => body.strip_prefix("\u{1}k")?.strip_prefix(key.as_str())?.strip_prefix('\u{1}'),
        None => Some(body),
    }
}

/// Arma el modo script de una ventana o vista: guarda su clave y devuelve el `user_script` que
/// hay que inyectar en lugar del que dio el programa.
fn arm_private_bridge(id: i64, user_script: &str) -> String {
    // Mundo aislado: el script se inyecta tal cual (el backend lo pone en su mundo, con el
    // shim de siempre) y no hay clave.
    if uses_script_world() {
        script_worlds().lock().unwrap().insert(id);
        if ui_trace() {
            eprintln!("[ui] bridge {id} script (isolated world)");
        }
        return user_script.to_string();
    }
    let key = random_key();
    let source = private_script_source(&key, user_script);
    bridge_keys().lock().unwrap().insert(id, key);
    if ui_trace() {
        eprintln!("[ui] bridge {id} script");
    }
    source
}

/// ray-surf #528: `page_events` y `user_script` de las ventanas que los pidieron, por id.
fn page_setups() -> &'static Mutex<HashMap<i64, (bool, String)>> {
    static MAP: OnceLock<Mutex<HashMap<i64, (bool, String)>>> = OnceLock::new();
    MAP.get_or_init(Default::default)
}

fn page_setup(id: i64) -> (bool, String) {
    page_setups().lock().unwrap().get(&id).cloned().unwrap_or_default()
}

/// ray-surf #528: el script de usuario tal como se inyecta, igual en todos los backends: solo
/// en el marco principal (WebView2 lo correría también en los hijos) y dentro de un bloque. Un
/// `if` y no una función, para que sus `var` y sus funciones sigan siendo globales; `let`,
/// `const` y `class` quedan dentro del bloque en todos los sistemas (documentado).
fn user_script_source(script: &str) -> String {
    format!("if(window===window.top){{\n{script}\n}}")
}

fn bridge_is_off(id: i64) -> bool {
    bridge_off().lock().unwrap().contains(&id)
}

/// Un `window.ray.send` de la página de la ventana `id` → evento `message`, salvo que la ventana
/// tenga el puente apagado.
fn push_page_message(id: i64, body: &str) {
    // Una ventana ya cerrada tampoco habla: su página sigue viva hasta que muere la ventana nativa.
    // ray-surf #551: en modo script solo cuenta lo que firma el `ray` privado del user script.
    if let Some(accepted) = accepted_page_message(id, body) {
        if bridge_keys().lock().unwrap().contains_key(&id) {
            let mut pending = script_requests().lock().unwrap();
            // Un documento nuevo: lo que el anterior dejó pendiente ya no se contesta. No es
            // un mensaje para el programa.
            if accepted == PRIVATE_DOCUMENT {
                pending.retain(|(window, _)| *window != id);
                return;
            }
            // Una petición firmada queda anotada: es a lo único que `reply` contesta en modo
            // script. Con un tope: un script que pide sin parar a un programa que no contesta
            // no hace crecer la tabla sin límite (se olvidan las de la ventana que más tiene).
            if let Some(request) = accepted.strip_prefix("\u{1}q\u{1}").and_then(|r| r.split('\u{1}').next()).and_then(|n| n.parse::<i64>().ok()) {
                if pending.len() >= SCRIPT_REQUESTS_CAP {
                    let mut counts: HashMap<i64, usize> = HashMap::new();
                    for (window, _) in pending.iter() {
                        *counts.entry(*window).or_default() += 1;
                    }
                    if let Some((worst, _)) = counts.into_iter().max_by_key(|(_, n)| *n) {
                        pending.retain(|(window, _)| *window != worst);
                    }
                }
                pending.insert((id, request));
            }
        }
        push_event("message", id, accepted);
    }
}

/// Los ids de las ventanas que el programa ya cerró. La ventana nativa muere después, en el
/// hilo de UI, y hasta entonces su página sigue corriendo: nada de lo que mande o haga (mensajes,
/// carga, título) debe llegar tras el `closed`, con o sin el puente apagado. Un id que se vuelve
/// a abrir sale de aquí.
fn closed_ids() -> &'static Mutex<std::collections::HashSet<i64>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<i64>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// ¿Ya se cerró esta ventana? (La cerró el programa, o el usuario y su fila sigue ahí.)
fn window_gone(id: i64) -> bool {
    closed_ids().lock().unwrap().contains(&id) || matches!(windows().lock().unwrap().get(&id), Some(w) if w.closed)
}

/// Un evento que nace de la PÁGINA de una ventana (`load`, `navigation`, `title`): no sale de
/// una ventana ya cerrada.
fn push_page_event(kind: &str, id: i64, tag: &str) {
    if !window_gone(id) {
        push_event(kind, id, tag);
    }
}

/// ray-surf #550: las ventanas abiertas sin página (url ""), contenedores de vistas.
fn pageless() -> &'static Mutex<std::collections::HashSet<i64>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<i64>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// La fila de la ventana ya no existe: se olvida lo que colgaba de su id. No antes: tras el
/// botón rojo la fila (y en macOS el webview, con su canal nativo) sigue viva hasta `close(h)`,
/// y una ventana con el puente apagado debe seguir callada mientras tanto.
fn forget_window(id: i64) {
    pageless().lock().unwrap().remove(&id);
    fullscreen_ids().lock().unwrap().remove(&id);
    #[cfg(target_os = "linux")]
    gtk::forget_overlay(id);
    closed_ids().lock().unwrap().insert(id);
    page_server::close(id);
    bridge_off().lock().unwrap().remove(&id);
    bridge_keys().lock().unwrap().remove(&id);
    script_worlds().lock().unwrap().remove(&id);
    transparent_ids().lock().unwrap().remove(&id);
    script_requests().lock().unwrap().retain(|(window, _)| *window != id);
    page_setups().lock().unwrap().remove(&id);
}

/// Marca la ventana como cerrada y emite su evento `closed` si aún no se emitió. Punto único:
/// lo llaman el delegate (botón rojo) y `close_window` (cierre programático).
fn mark_closed(id: i64) {
    page_server::close(id);
    let mut map = windows().lock().unwrap();
    if let Some(w) = map.get_mut(&id)
        && !w.closed
    {
        w.closed = true;
        // ray-surf #550: las vistas de una ventana se cierran con ella, antes que ella.
        let mut views: Vec<i64> = map.iter().filter(|(_, v)| matches!(&v.win, Win::View { parent, .. } if *parent == id) && !v.closed).map(|(k, _)| *k).collect();
        views.sort_unstable();
        for v in &views {
            if let Some(row) = map.get_mut(v) {
                row.closed = true;
            }
        }
        drop(map);
        {
            let mut items = context_items().lock().unwrap();
            items.remove(&id);
            for v in &views {
                items.remove(v);
            }
        }
        for v in views {
            push_event("closed", v, "");
        }
        push_event("closed", id, "");
    }
}

/// ray-surf #550: la ventana de una vista abierta. `Err` si `id` no es una vista abierta (es
/// una ventana, o no es nada): así el programa distingue qué tiene entre manos.
pub fn view_window(id: i64) -> Result<i64, String> {
    match windows().lock().unwrap().get(&id) {
        Some(WinState { win: Win::View { parent, .. }, closed: false, .. }) => Ok(*parent),
        _ => Err("ui: not an open view".to_string()),
    }
}

/// ray-surf #550: los ids de las vistas de una ventana (abiertas o ya marcadas como cerradas).
pub fn views_of(window: i64) -> Vec<i64> {
    let mut ids: Vec<i64> = windows().lock().unwrap().iter().filter(|(_, v)| matches!(&v.win, Win::View { parent, .. } if *parent == window)).map(|(k, _)| *k).collect();
    ids.sort_unstable();
    ids
}

/// ray-surf #550: lo que se pide al crear una vista. Viaja desde `std/ui` como un solo texto
/// `clave=valor;…` (con `%`, `;` y los saltos de línea escapados), como las opciones nuevas de
/// una ventana.
#[derive(Clone, Debug, Default)]
pub struct ViewOptions {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    /// Los bordes de la ventana a los que la vista queda anclada: una lista de `left`, `top`,
    /// `right`, `bottom`. Dos bordes opuestos = la vista se estira con la ventana.
    pub anchor: String,
    /// La página de la vista; `""` = sin página (solo su fondo).
    pub url: String,
    /// `#rrggbb`, o `""` = el fondo por defecto del tema (sigue al modo claro/oscuro).
    pub background: String,
    /// La vista no pinta fondo: donde su página es transparente se ve lo que tiene debajo (la
    /// página de la ventana u otra vista). Solo macOS, como `WindowOptions.transparent`.
    pub transparent: bool,
    pub corner_radius: i64,
    pub corners: String,
    pub bridge: String,
    pub page_events: bool,
    pub user_script: String,
}

impl ViewOptions {
    /// Los bordes a los que la vista está anclada: (izquierda, arriba, derecha, abajo).
    fn anchored(&self) -> (bool, bool, bool, bool) {
        let has = |edge: &str| self.anchor.split(',').any(|a| a.trim() == edge);
        (has("left"), has("top"), has("right"), has("bottom"))
    }
}

/// Deshace el escapado de un valor del texto de opciones (`%25`, `%3B`, `%0A`, `%0D`).
fn unescape_option(v: &str) -> String {
    v.replace("%3B", ";").replace("%0A", "\n").replace("%0D", "\r").replace("%25", "%")
}

fn parse_view_options(spec: &str) -> Result<ViewOptions, String> {
    let mut o = ViewOptions { anchor: "left,top".to_string(), ..Default::default() };
    for pair in spec.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').ok_or_else(|| format!("ui: malformed view option '{pair}'"))?;
        let int = || v.trim().parse::<i64>().map_err(|_| format!("ui: view option '{k}' expects an integer, not '{v}'"));
        match k {
            "x" => o.x = int()?,
            "y" => o.y = int()?,
            "width" => o.width = int()?,
            "height" => o.height = int()?,
            "anchor" => o.anchor = unescape_option(v),
            "url" => o.url = unescape_option(v),
            "background" => o.background = unescape_option(v),
            "transparent" => o.transparent = v == "1",
            "corner_radius" => o.corner_radius = int()?,
            "corners" => o.corners = unescape_option(v),
            "bridge" => o.bridge = unescape_option(v),
            "page_events" => o.page_events = v == "1",
            "user_script" => o.user_script = unescape_option(v),
            _ => return Err(format!("ui: unknown view option '{k}'")),
        }
    }
    check_view_frame(o.x, o.y, o.width, o.height)?;
    if !o.anchor.is_empty() && !o.anchor.split(',').all(|a| matches!(a.trim(), "left" | "top" | "right" | "bottom")) {
        return Err(format!("ui: unsupported anchor '{}' (a list of left, top, right, bottom)", o.anchor));
    }
    if !o.background.is_empty() && !valid_color(&o.background) {
        return Err(format!("ui: unsupported background color '{}' (expected {})", o.background, crate::color::ACCEPTED));
    }
    if parse_rgb(&o.background).is_none() {
        o.background.clear();
    }
    if !(0..=256).contains(&o.corner_radius) {
        return Err(format!("ui: unsupported corner radius {} (0 to 256)", o.corner_radius));
    }
    if !o.corners.is_empty() && !o.corners.split(',').all(|c| matches!(c.trim(), "tl" | "tr" | "bl" | "br")) {
        return Err(format!("ui: unsupported corners '{}' (a list of tl, tr, bl, br)", o.corners));
    }
    if o.bridge == "script" {
        script_bridge_available()?;
    }
    if !matches!(o.bridge.as_str(), "" | "off" | "script") {
        return Err(format!("ui: unsupported bridge '{}' (\"\", off, script)", o.bridge));
    }
    Ok(o)
}

fn check_view_frame(x: i64, y: i64, width: i64, height: i64) -> Result<(), String> {
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return Err(format!("ui: unsupported view size {width}x{height}"));
    }
    if !(-32768..=32768).contains(&x) || !(-32768..=32768).contains(&y) {
        return Err(format!("ui: unsupported view position {x},{y}"));
    }
    Ok(())
}

/// ray-surf #550: crea una vista dentro de la ventana `window`, con el handle `id` que el host
/// ya reservó. La vista nace encima de las que hubiera.
pub fn add_view(id: i64, window: i64, spec: &str) -> Result<(), String> {
    let mut opts = parse_view_options(spec)?;
    // ray-surf #551: en modo script el user script que se inyecta es el privado.
    if opts.bridge == "script" {
        opts.user_script = arm_private_bridge(id, &opts.user_script);
    }
    let added = add_view_registered(id, window, &opts);
    if added.is_err() {
        forget_window(id);
        closed_ids().lock().unwrap().remove(&id);
    }
    added
}

fn add_view_registered(id: i64, window: i64, opts: &ViewOptions) -> Result<(), String> {
    closed_ids().lock().unwrap().remove(&id);
    if opts.page_events || !opts.user_script.is_empty() {
        page_setups().lock().unwrap().insert(id, (opts.page_events, opts.user_script.clone()));
    }
    if opts.bridge == "off" {
        bridge_off().lock().unwrap().insert(id);
    }
    let frame = (opts.x, opts.y, opts.width, opts.height);
    let has_page = !opts.url.is_empty();
    let map = windows().lock().unwrap();
    let Some(parent) = map.get(&window).filter(|w| !w.closed) else {
        return Err("ui: not an open window".to_string());
    };
    match &parent.win {
        Win::View { .. } => Err("ui: a view cannot hold other views (add it to the window)".to_string()),
        Win::Headless { .. } => {
            drop(map);
            if has_page && page_server::enabled() {
                return Err("ui: RAY_UI_BACKEND=http does not serve the page of a view yet (only window pages)".to_string());
            }
            if ui_trace() {
                eprintln!(
                    "[ui] view {id} in {window} at {},{} {}x{} anchor {} {}",
                    opts.x,
                    opts.y,
                    opts.width,
                    opts.height,
                    opts.anchor,
                    if has_page { opts.url.as_str() } else { "(no page)" }
                );
            }
            windows().lock().unwrap().insert(
                id,
                WinState {
                    win: Win::View {
                        parent: window,
                        frame,
                        has_page,
                        #[cfg(target_os = "macos")]
                        mac: None,
                        #[cfg(target_os = "linux")]
                        gtk: None,
                        #[cfg(windows)]
                        win: None,
                    },
                    closed: false,
                    intercept_close: false,
                },
            );
            if has_page && opts.page_events {
                push_event("load", id, "start");
                push_event("navigation", id, &opts.url);
                push_event("load", id, "finish");
            }
            Ok(())
        }
        #[cfg(target_os = "macos")]
        Win::Mac { window: native, .. } => {
            let native = *native;
            drop(map);
            let handles = mac::add_view(id, native, opts.clone())?;
            // La ventana pudo cerrarse mientras se creaba la vista (en Windows, crear un WebView2
            // atiende mensajes): entonces la vista no llega a existir.
            let mut map = windows().lock().unwrap();
            if !map.get(&window).is_some_and(|w| !w.closed) {
                drop(map);
                mac::remove_view_async(handles);
                return Err("ui: not an open window".to_string());
            }
            map.insert(id, WinState { win: Win::View { parent: window, frame, has_page, mac: Some(handles) }, closed: false, intercept_close: false });
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Win::Gtk { alive, .. } => {
            let alive = alive.clone();
            drop(map);
            let handles = gtk::add_view(id, window, alive, opts.clone())?;
            // La ventana pudo cerrarse mientras se creaba la vista (en Windows, crear un WebView2
            // atiende mensajes): entonces la vista no llega a existir.
            let mut map = windows().lock().unwrap();
            if !map.get(&window).is_some_and(|w| !w.closed) {
                drop(map);
                gtk::remove_view_async(handles);
                return Err("ui: not an open window".to_string());
            }
            map.insert(id, WinState { win: Win::View { parent: window, frame, has_page, gtk: Some(handles) }, closed: false, intercept_close: false });
            Ok(())
        }
        #[cfg(windows)]
        Win::Windows { hwnd, .. } => {
            let hwnd = *hwnd;
            drop(map);
            let handles = win::add_view(id, hwnd, opts.clone())?;
            // La ventana pudo cerrarse mientras se creaba la vista (en Windows, crear un WebView2
            // atiende mensajes): entonces la vista no llega a existir.
            let mut map = windows().lock().unwrap();
            if !map.get(&window).is_some_and(|w| !w.closed) {
                drop(map);
                win::remove_view_async(handles);
                return Err("ui: not an open window".to_string());
            }
            map.insert(id, WinState { win: Win::View { parent: window, frame, has_page, win: Some(handles) }, closed: false, intercept_close: false });
            Ok(())
        }
        #[allow(unreachable_patterns)]
        _ => Err("ui: views are not available in the mobile shells".to_string()),
    }
}

/// ray-surf #550 (GTK y Windows, donde el marco de una vista lo ponemos nosotros en cada cambio
/// de tamaño; AppKit lo hace con su máscara de autoajuste).
#[cfg(any(target_os = "linux", windows))]
/// Dónde va una vista: el marco pedido, el tamaño que tenía el contenedor cuando se pidió
/// (`(0, 0)` = aún no se sabe) y los bordes a los que está anclada (izq., arriba, der., abajo).
struct ViewLayout {
    frame: (i64, i64, i64, i64),
    base: (i64, i64),
    anchor: (bool, bool, bool, bool),
}

#[cfg(any(target_os = "linux", windows))]
/// El rectángulo de una vista en un contenedor de `w` × `h`: su marco, movido o estirado por
/// sus anclajes según cuánto cambió el contenedor desde que se pidió el marco.
fn layout_rect(l: &mut ViewLayout, w: i64, h: i64) -> (i64, i64, i64, i64) {
    if l.base == (0, 0) && w > 1 && h > 1 {
        l.base = (w, h);
    }
    let (x, y, vw, vh) = l.frame;
    if l.base == (0, 0) {
        return (x, y, vw, vh);
    }
    let (dw, dh) = (w - l.base.0, h - l.base.1);
    let (left, top, right, bottom) = l.anchor;
    let (x, vw) = match (left, right) {
        (true, true) => (x, vw + dw),
        (true, false) => (x, vw),
        (false, true) => (x + dw, vw),
        (false, false) => (x + free_shift(x, l.base.0 - x - vw, dw), vw),
    };
    let (y, vh) = match (top, bottom) {
        (true, true) => (y, vh + dh),
        (true, false) => (y, vh),
        (false, true) => (y + dh, vh),
        (false, false) => (y + free_shift(y, l.base.1 - y - vh, dh), vh),
    };
    (x, y, vw.max(1), vh.max(1))
}

/// ray-surf #550: una orden sobre una vista, la misma para los tres backends.
#[derive(Clone, Copy)]
#[cfg_attr(not(any(target_os = "macos", target_os = "linux", windows)), allow(dead_code))]
enum ViewCmd {
    Frame(i64, i64, i64, i64),
    Raise,
    Lower,
    Visible(bool),
    Focus,
    /// ray-surf #552: el fondo de la vista (`None` = el del tema), como `ViewOptions.background`.
    Background(Option<(u8, u8, u8)>),
}

/// Cuánto se mueve una vista sin bordes anclados en un eje cuando el contenedor crece `delta`:
/// el cambio se reparte entre sus dos márgenes en proporción a lo que medían (lo que hace la
/// máscara de autoajuste de AppKit con los dos márgenes flexibles); sin márgenes, a medias.
#[cfg(any(target_os = "linux", windows))]
fn free_shift(before: i64, after: i64, delta: i64) -> i64 {
    let total = before + after;
    if total > 0 { delta * before / total } else { delta / 2 }
}

/// ray-surf #550: las órdenes de una vista (`view_frame`, `raise`, `lower`, `visible`). `None`
/// si `id` no es una vista: la orden es de ventana y sigue su camino.
fn view_op(id: i64, op: &str, arg: &str) -> Option<Result<(), String>> {
    let mut map = windows().lock().unwrap();
    let state = map.get_mut(&id)?;
    let Win::View { frame, .. } = &mut state.win else { return None };
    if state.closed {
        return Some(Err("ui: not an open view".to_string()));
    }
    let cmd = match op {
        "view_frame" => {
            let parts: Vec<i64> = arg.split(',').filter_map(|p| p.trim().parse::<i64>().ok()).collect();
            if parts.len() != 4 {
                return Some(Err(format!("ui: 'view_frame' expects four integers 'x,y,width,height', not '{arg}'")));
            }
            if let Err(e) = check_view_frame(parts[0], parts[1], parts[2], parts[3]) {
                return Some(Err(e));
            }
            *frame = (parts[0], parts[1], parts[2], parts[3]);
            ViewCmd::Frame(parts[0], parts[1], parts[2], parts[3])
        }
        "raise" => ViewCmd::Raise,
        "lower" => ViewCmd::Lower,
        "visible" => ViewCmd::Visible(arg == "1" || arg == "true"),
        // Solo desde `set_background`, que ya validó el color.
        "view_background" => ViewCmd::Background(parse_rgb(arg)),
        _ => return Some(Err(format!("ui: '{op}' works on a window, not on a view"))),
    };
    #[cfg(target_os = "macos")]
    let native = match &state.win {
        Win::View { mac, .. } => *mac,
        _ => None,
    };
    #[cfg(target_os = "linux")]
    let native_gtk = match &state.win {
        Win::View { gtk, .. } => gtk.clone(),
        _ => None,
    };
    #[cfg(windows)]
    let native_win = match &state.win {
        Win::View { win, .. } => win.clone(),
        _ => None,
    };
    drop(map);
    if ui_trace() {
        match cmd {
            ViewCmd::Frame(x, y, w, h) => eprintln!("[ui] view {id} frame {x},{y} {w}x{h}"),
            ViewCmd::Raise => eprintln!("[ui] view {id} raise"),
            ViewCmd::Lower => eprintln!("[ui] view {id} lower"),
            ViewCmd::Visible(on) => eprintln!("[ui] view {id} visible {on}"),
            ViewCmd::Background(rgb) => eprintln!("[ui] view {id} background {}", if rgb.is_none() { "system" } else { arg }),
            ViewCmd::Focus => {}
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(h) = native {
        mac::view_command(h, cmd);
    }
    #[cfg(target_os = "linux")]
    if let Some(h) = native_gtk {
        gtk::view_command(h, cmd);
    }
    #[cfg(windows)]
    if let Some(h) = native_win {
        win::view_command(h, cmd);
    }
    Some(Ok(()))
}

// ── El gate del hilo principal ───────────────────────────────────────────────

// En iOS el gate entero es letra muerta (el shell posee el hilo 1 y los brazos ios lo
// esquivan) — se conserva compilando por coherencia de los 6 sitios.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
enum AppState {
    NotStarted,
    Ready,
    Failed(String),
}

struct Gate {
    waker: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    state: Mutex<AppState>,
    changed: Condvar,
}

fn gate() -> &'static Gate {
    static GATE: OnceLock<Gate> = OnceLock::new();
    GATE.get_or_init(|| Gate {
        waker: Mutex::new(None),
        state: Mutex::new(AppState::NotStarted),
        changed: Condvar::new(),
    })
}

/// Registra el aviso "una operación de UI necesita el hilo principal". Lo llama el HOST (el
/// binario `ray` o el `main` emitido) desde el arranque; el closure debe despertar al hilo 1,
/// que entonces llama [`run_main_loop`]. Sin registro, la primera operación devuelve `Err`.
pub fn set_main_thread_waker(waker: Box<dyn Fn() + Send + Sync>) {
    *gate().waker.lock().unwrap() = Some(waker);
}

/// Corre el loop de UI del backend EN EL HILO QUE LLAMA — que debe ser el hilo 1 del proceso
/// (AppKit en macOS; GTK en Linux, M147d). Marca la app como lista (despierta a la operación
/// que la pidió) y no retorna salvo fallo de inicialización (`Err`: sin sesión gráfica o sin
/// backend), en cuyo caso los que esperan reciben el error. Existe en TODO unix: el host la
/// llama sin cfg por plataforma (los 6 gates deben moverse juntos — la lección del plan).
pub fn run_main_loop() -> Result<(), String> {
    let g = gate();
    #[cfg(target_os = "macos")]
    let init = mac::init_app();
    #[cfg(target_os = "linux")]
    let init = gtk::init_app();
    #[cfg(windows)]
    let init = win::init_app();
    // iOS/Android: el hilo 1 es del shell (UIApplicationMain / ART) — este loop jamás corre.
    #[cfg(target_os = "ios")]
    let init: Result<(), String> =
        Err("ui: the shell owns the main loop on iOS (run inside the generated app shell)".to_string());
    #[cfg(target_os = "android")]
    let init: Result<(), String> =
        Err("ui: the shell owns the main loop on Android (run inside the generated app shell)".to_string());
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "ios", target_os = "android", windows)))]
    let init: Result<(), String> =
        Err("ui: no backend for this platform (macOS/Linux/Windows; RAY_UI_BACKEND=headless works anywhere)"
            .to_string());
    match init {
        Ok(()) => {
            *g.state.lock().unwrap() = AppState::Ready;
            g.changed.notify_all();
            // M374: en macOS lo marca el delegate (applicationDidFinishLaunching:); aquí el resto.
            #[cfg(not(target_os = "macos"))]
            mark_launched();
            // No retorna: [NSApp run] / gtk_main() para el resto del proceso.
            #[cfg(target_os = "macos")]
            mac::run_app();
            #[cfg(target_os = "linux")]
            gtk::run_app();
            #[cfg(windows)]
            win::run_app();
            unreachable!("the UI main loop returned");
        }
        Err(e) => {
            *g.state.lock().unwrap() = AppState::Failed(e.clone());
            g.changed.notify_all();
            Err(e)
        }
    }
}

/// El mensaje del plazo vencido de `ensure_app`, por backend.
#[cfg(target_os = "macos")]
const APP_TIMEOUT_MSG: &str = "ui: could not initialize AppKit (no GUI session?)";
#[cfg(target_os = "linux")]
const APP_TIMEOUT_MSG: &str = "ui: could not initialize GTK (no DISPLAY/WAYLAND_DISPLAY?)";
#[cfg(not(any(target_os = "macos", target_os = "linux")))] // ios/android: dead_code permitido abajo
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
const APP_TIMEOUT_MSG: &str = "ui: could not initialize the display backend (no GUI session?)";

/// Pide el hilo principal (una vez) y espera a que la app esté lista, con plazo — sin sesión
/// gráfica o sin host el error es limpio, nunca un cuelgue. Compartida por todos los backends.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
fn ensure_app() -> Result<(), String> {
    let g = gate();
    let mut st = g.state.lock().unwrap();
    if let AppState::Ready = *st {
        return Ok(());
    }
    // Dispara el waker (idempotente: el host ignora avisos repetidos; el estado manda).
    match g.waker.lock().unwrap().as_ref() {
        Some(w) => w(),
        None => {
            return Err(
                "ui: no main-thread host (run through the ray binary or a native build)".to_string()
            )
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match &*st {
            AppState::Ready => return Ok(()),
            AppState::Failed(e) => return Err(e.clone()),
            AppState::NotStarted => {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    return Err(APP_TIMEOUT_MSG.to_string());
                }
                st = g.changed.wait_timeout(st, rem).unwrap().0;
            }
        }
    }
}

// ── La superficie ────────────────────────────────────────────────────────────

/// Fuerza el backend headless salvo que `RAY_UI_BACKEND` diga otra cosa (el runner de `ray
/// test` lo llama: una suite no debe abrir ventanas reales por defecto; el env del usuario manda).
pub fn default_headless() {
    FORCED_HEADLESS.store(true, std::sync::atomic::Ordering::SeqCst);
}

static FORCED_HEADLESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn headless() -> bool {
    match std::env::var("RAY_UI_BACKEND").as_deref() {
        // ray-webos #527: `http` es headless con las páginas servidas en 127.0.0.1.
        Ok("headless") | Ok("http") => true,
        Ok(_) => false,
        Err(_) => FORCED_HEADLESS.load(std::sync::atomic::Ordering::SeqCst),
    }
}

/// ray-webos #553: con qué se abren las ventanas de este proceso: `"http"` y `"headless"` (nada
/// nativo se ve: ni diálogos ni menús ni notificaciones) o `"native"`.
pub fn backend_name() -> &'static str {
    if !headless() {
        "native"
    } else if std::env::var("RAY_UI_BACKEND").as_deref() == Ok("http") {
        "http"
    } else {
        "headless"
    }
}

/// M231: ¿herramientas de desarrollo del webview? Lo decide el HOST, nunca el entorno: la
/// toolchain `ray` las enciende bajo `ray dev` o `ray run --devtools`, y un binario nativo solo
/// si se construyó con `--devtools` (el transpilador emite la llamada a `set_devtools(true)`;
/// sin el flag no existe en el programa) — así un release no expone el inspector aunque alguien
/// manipule variables de entorno.
static DEVTOOLS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_devtools(on: bool) {
    DEVTOOLS.store(on, std::sync::atomic::Ordering::SeqCst);
}

pub fn devtools_enabled() -> bool {
    DEVTOOLS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Avisa a `ray dev` (una vez por proceso) de que este programa es una APP CON VENTANA: el hub
/// del supervisor vive en el puerto de `RAY_DEV_RELOAD` (el mismo canal del live-reload,
/// precedente `dev_notify_ready` del webserver). Con eso, "la ventana se cerró y el programa
/// salió limpio" = el usuario cerró la app → `ray dev` sale con ella (el contrato de las TUI
/// de M139, sin tecla extra). Best-effort: sin la variable o sin hub, silencio y se sigue.
fn notify_dev_windowed() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // M234: el puerto lo fija la toolchain (`ray run` bajo `ray dev`), no el entorno.
        let Some(port) = dev_reload_port() else {
            return;
        };
        start_dev_reload_listener(port);
        // Aparte del hilo llamador: un connect que se cuelgue no debe retrasar la ventana.
        std::thread::spawn(move || {
            use std::io::Write;
            if let Ok(mut s) = std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                std::time::Duration::from_millis(500),
            ) {
                let _ = s.write_all(b"GET /ui HTTP/1.0\r\n\r\n");
            }
        });
    });
}

/// M235 (ray-sublime #69): abrir `path` con la aplicación asociada del sistema. Sin shell: el
/// lanzador de cada plataforma recibe la ruta como argumento (`open`, `xdg-open`,
/// `rundll32 url.dll,FileProtocolHandler`). Best-effort: se comprueba que la ruta exista y que
/// el lanzador arranque; lo que haga el escritorio después no se observa.
pub fn open_path(path: &str) -> Result<(), String> {
    desktop_launch("open_path", path)
}

/// M235: revelar `path` en el gestor de archivos (Finder `open -R`, Explorer `/select,`,
/// freedesktop `FileManager1.ShowItems` por `dbus-send` con `xdg-open` del directorio padre como
/// respaldo).
pub fn reveal_path(path: &str) -> Result<(), String> {
    desktop_launch("reveal", path)
}

/// Las acciones de escritorio de `std/ui` por nombre (`__ui_desktop` en los tres motores): una
/// sola tabla, para que el nativo y la VM no tengan cada uno la suya.
/// Devuelve un texto (vacío salvo en `system_sounds`, que da su listado).
pub fn desktop(kind: &str, arg: &str) -> Result<String, String> {
    match kind {
        "open_path" => open_path(arg).map(|_| String::new()),
        "reveal" => reveal_path(arg).map(|_| String::new()),
        "open_url" => open_url(arg).map(|_| String::new()),
        "haptic" => haptic(arg).map(|_| String::new()),
        "reduce_transparency" => Ok(if reduce_transparency() { "1" } else { "0" }.to_string()),
        "system_appearance" => Ok(system_appearance().to_string()),
        "backend" => Ok(backend_name().to_string()),
        "authentication_kind" => Ok(authentication_kind()),
        "system_sounds" => system_sounds(arg),
        "play_system_sound" => play_system_sound(arg),
        "stop_system_sound" => system_sound_request("sound_stop", ""),
        other => Err(format!("ui: unknown desktop action '{other}'")),
    }
}

/// pepa #331: los sonidos del SISTEMA — los tonos de notificación, alarma o llamada que trae el
/// teléfono y los que el usuario eligió. Solo Android los expone (`RingtoneManager`, en el
/// shell); iOS no deja leerlos ni tocarlos, y en el escritorio no hay un catálogo equivalente.
/// El listado va como texto, una línea `id<TAB>título` por sonido; el id es `<kind>:<uri>`, para
/// que al tocarlo suene por el volumen de su clase.
pub fn system_sounds(kind: &str) -> Result<String, String> {
    if !matches!(kind, "notification" | "alarm" | "ringtone") {
        return Err(format!("ui: unknown system sound kind '{kind}' (notification, alarm or ringtone)"));
    }
    system_sound_request("sound_list", kind)
}

/// pepa #331: toca un sonido del sistema una vez — un id de `system_sounds`, o `notification`,
/// `alarm` / `ringtone` a secas para el que el usuario tiene por defecto. Para el anterior.
pub fn play_system_sound(id: &str) -> Result<String, String> {
    let known = matches!(id, "notification" | "alarm" | "ringtone")
        || ["notification:", "alarm:", "ringtone:"].iter().any(|k| id.len() > k.len() && id.starts_with(k));
    if !known {
        return Err(format!("ui: '{id}' is not a system sound (an id from system_sounds, or notification, alarm or ringtone for the default one)"));
    }
    system_sound_request("sound_play", id)
}

fn system_sound_request(op: &str, arg: &str) -> Result<String, String> {
    if headless() {
        if ui_trace() && op != "sound_list" {
            eprintln!("[ui] {op} {arg}");
        }
        return Ok(String::new());
    }
    #[cfg(target_os = "android")]
    {
        shell_request(op, arg).map_err(|e| {
            if e.contains("unknown op") {
                "ui: this Android shell predates the system sounds; regenerate it with `ray bundle --android`".to_string()
            } else {
                e
            }
        })
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("ui: system sounds are only available on Android".to_string())
    }
}

/// rayreq #263: abrir una URL `http`/`https`/`mailto` en el navegador (o el cliente de correo)
/// del sistema — lo que pide el flujo OAuth de una app nativa (RFC 8252). Sin shell, como
/// `open_path`: la URL es un argumento del lanzador. Se rechaza otro esquema (un `file:` o un
/// esquema de app no es «abrir una web») y un carácter de control o un espacio.
pub fn open_url(url: &str) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
        return Err(format!("ui: open_url takes an http, https or mailto URL, not '{url}'"));
    }
    if url.chars().any(|c| c.is_control() || c == ' ') {
        return Err("ui: open_url: the URL has a space or a control character (percent-encode it)".to_string());
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] open_url {url}");
        }
        return Ok(());
    }
    url_spawn(url)
}

#[cfg(target_os = "macos")]
fn url_spawn(url: &str) -> Result<(), String> {
    spawn_detached("open", &[std::ffi::OsString::from(url)])
}

#[cfg(windows)]
fn url_spawn(url: &str) -> Result<(), String> {
    spawn_detached("rundll32.exe", &[std::ffi::OsString::from("url.dll,FileProtocolHandler"), std::ffi::OsString::from(url)])
}

#[cfg(target_os = "android")]
fn url_spawn(url: &str) -> Result<(), String> {
    if android::open_url(url) {
        Ok(())
    } else {
        Err("ui: this Android shell predates open_url; regenerate it with `ray bundle --android`".to_string())
    }
}

#[cfg(target_os = "ios")]
fn url_spawn(url: &str) -> Result<(), String> {
    ios_url::open(url);
    Ok(())
}

/// ray-elements #518: la preferencia de accesibilidad «Reducir transparencia» del sistema —
/// macOS (`NSWorkspace.accessibilityDisplayShouldReduceTransparency`), iOS
/// (`UIAccessibilityIsReduceTransparencyEnabled`) y Windows («Efectos de transparencia»
/// apagados: `EnableTransparency` = 0). WebKit no implementa `prefers-reduced-transparency`, así
/// que la página no puede saberlo sola. Linux y Android no tienen el ajuste: `false`.
/// Headless: `RAY_UI_REDUCE_TRANSPARENCY=1`.
pub fn reduce_transparency() -> bool {
    if headless() {
        return std::env::var("RAY_UI_REDUCE_TRANSPARENCY").is_ok_and(|v| v == "1");
    }
    reduce_transparency_platform()
}

#[cfg(target_os = "macos")]
fn reduce_transparency_platform() -> bool {
    mac::reduce_transparency()
}

#[cfg(target_os = "ios")]
fn reduce_transparency_platform() -> bool {
    // El enlace va declarado: la librería de desarrollo (`ray dev-lib`) se enlaza sola, sin el
    // proyecto Xcode del shell que trae UIKit (sin esto falló el job dev-lib de la 1.27.120).
    #[link(name = "UIKit", kind = "framework")]
    unsafe extern "C" {
        fn UIAccessibilityIsReduceTransparencyEnabled() -> bool;
    }
    // SAFETY: función de UIKit sin argumentos; devuelve un BOOL.
    unsafe { UIAccessibilityIsReduceTransparencyEnabled() }
}

#[cfg(windows)]
fn reduce_transparency_platform() -> bool {
    win::reduce_transparency()
}

#[cfg(not(any(target_os = "macos", target_os = "ios", windows)))]
fn reduce_transparency_platform() -> bool {
    false
}

/// #518: el último valor de «Reducir transparencia» que el programa pudo conocer (0 = aún no
/// se miró, 1 = no, 2 = sí). El sistema avisa de «algo cambió» (en macOS, cualquier opción de
/// pantalla; en Windows, cualquier ajuste): solo un cambio REAL produce el evento.
#[cfg(any(target_os = "macos", windows))]
static REDUCE_TRANSPARENCY_SEEN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// #518: fija el valor de partida (al iniciar la app) sin emitir nada.
#[cfg(any(target_os = "macos", windows))]
fn reduce_transparency_baseline() {
    REDUCE_TRANSPARENCY_SEEN.store(reduce_transparency_platform() as u8 + 1, std::sync::atomic::Ordering::SeqCst);
}

/// #518: el sistema avisó de un cambio de ajustes → `("reduce_transparency", 0, "true"|"false")`
/// si el valor es otro.
#[cfg(any(target_os = "macos", windows))]
fn reduce_transparency_changed() {
    let now = reduce_transparency_platform();
    let before = REDUCE_TRANSPARENCY_SEEN.swap(now as u8 + 1, std::sync::atomic::Ordering::SeqCst);
    if before != 0 && before != now as u8 + 1 {
        push_event("reduce_transparency", 0, if now { "true" } else { "false" });
    }
}

/// ray-sublime #577: la apariencia del SISTEMA, `"light"` o `"dark"`. Se puede preguntar antes
/// de abrir ninguna ventana (una app elige su esquema de color antes del primer frame; la
/// página solo lo sabe, por `prefers-color-scheme`, cuando ya cargó). macOS: el ajuste
/// `AppleInterfaceStyle`; Windows: `AppsUseLightTheme`; Linux: la clave `color-scheme` de
/// `org.gnome.desktop.interface` (GNOME y los escritorios que la publican; sin ella, claro).
/// iOS y Android: `"light"` (ahí la página es la app). Headless: `RAY_UI_SYSTEM_APPEARANCE=dark`.
pub fn system_appearance() -> &'static str {
    let dark = if headless() { std::env::var("RAY_UI_SYSTEM_APPEARANCE").is_ok_and(|v| v == "dark") } else { system_dark_platform() };
    if dark { "dark" } else { "light" }
}

#[cfg(target_os = "macos")]
fn system_dark_platform() -> bool {
    mac::system_dark()
}

#[cfg(windows)]
fn system_dark_platform() -> bool {
    win::system_dark()
}

#[cfg(target_os = "linux")]
fn system_dark_platform() -> bool {
    gtk::system_dark()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn system_dark_platform() -> bool {
    false
}

/// #577: la última apariencia que el programa pudo conocer (0 = aún no se miró, 1 = clara,
/// 2 = oscura). El sistema avisa de «algo cambió»: solo un cambio REAL produce el evento.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
static SYSTEM_DARK_SEEN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// #577: fija el valor de partida (al iniciar la app) sin emitir nada.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn system_appearance_baseline() {
    SYSTEM_DARK_SEEN.store(system_dark_platform() as u8 + 1, std::sync::atomic::Ordering::SeqCst);
}

/// #577: el sistema avisó de un cambio → `("appearance", 0, "light"|"dark")` si el valor es otro.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn system_appearance_changed() {
    let now = system_dark_platform();
    let before = SYSTEM_DARK_SEEN.swap(now as u8 + 1, std::sync::atomic::Ordering::SeqCst);
    if before != 0 && before != now as u8 + 1 {
        push_event("appearance", 0, if now { "dark" } else { "light" });
    }
}

/// M445 (pepa #331): `ui.haptic(kind)` — una vibración corta del sistema. `light`/`medium`/
/// `heavy`/`soft`/`rigid` son impactos, `selection` el tic de un selector, y `success`/`warning`/
/// `error` los patrones de notificación. iOS: los generadores de UIKit, desde el runtime (sin
/// shell); Android: `HapticFeedbackConstants` sobre la vista de la página, vía `RayBridge.onHaptic`
/// (un shell anterior → Err con el remedio); macOS: el trackpad (`NSHapticFeedbackManager`, solo
/// con hardware Force Touch); Linux/Windows: no-op Ok. Headless: traza `[ui] haptic <kind>`.
pub fn haptic(kind: &str) -> Result<(), String> {
    const KINDS: &[&str] = &["light", "medium", "heavy", "soft", "rigid", "selection", "success", "warning", "error"];
    if !KINDS.contains(&kind) {
        return Err(format!("ui: unknown haptic '{kind}' (light, medium, heavy, soft, rigid, selection, success, warning or error)"));
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] haptic {kind}");
        }
        return Ok(());
    }
    haptic_platform(kind)
}

#[cfg(target_os = "ios")]
fn haptic_platform(kind: &str) -> Result<(), String> {
    ios_haptic::play(kind);
    Ok(())
}

#[cfg(target_os = "android")]
fn haptic_platform(kind: &str) -> Result<(), String> {
    if android::haptic(kind) {
        Ok(())
    } else {
        Err("ui: this Android shell predates ui.haptic; regenerate it with `ray bundle --android`".to_string())
    }
}

#[cfg(target_os = "macos")]
fn haptic_platform(kind: &str) -> Result<(), String> {
    mac::haptic(kind);
    Ok(())
}

#[cfg(not(any(target_os = "ios", target_os = "android", target_os = "macos")))]
fn haptic_platform(_kind: &str) -> Result<(), String> {
    Ok(())
}

/// M445 (pepa #331): los generadores de feedback de UIKit, en la cola principal. El generador se
/// deja en el autorelease pool del bloque: vive hasta que el pool se drena, después del disparo.
#[cfg(target_os = "ios")]
mod ios_haptic {
    use std::ffi::c_void;
    type Id = *mut c_void;
    type Sel = *const c_void;
    #[repr(C)]
    struct DispatchQueue {
        _opaque: [u8; 0],
    }
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const u8) -> Id;
        fn sel_registerName(name: *const u8) -> Sel;
        fn objc_msgSend();
        static _dispatch_main_q: DispatchQueue;
        fn dispatch_async_f(queue: *const DispatchQueue, ctx: *mut c_void, work: extern "C" fn(*mut c_void));
    }

    extern "C" fn work(ctx: *mut c_void) {
        // SAFETY: `ctx` es el Box<String> de `play`; mensajes estándar de UIKit en el hilo principal.
        unsafe {
            let kind: Box<String> = Box::from_raw(ctx as *mut String);
            let send = objc_msgSend as *const ();
            let msg: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(send);
            let msg_int: unsafe extern "C" fn(Id, Sel, i64) -> Id = std::mem::transmute(send);
            let sel = |n: &[u8]| sel_registerName(n.as_ptr());
            let (class, style): (&[u8], Option<i64>) = match kind.as_str() {
                "light" => (b"UIImpactFeedbackGenerator\0", Some(0)),
                "medium" => (b"UIImpactFeedbackGenerator\0", Some(1)),
                "heavy" => (b"UIImpactFeedbackGenerator\0", Some(2)),
                "soft" => (b"UIImpactFeedbackGenerator\0", Some(3)),
                "rigid" => (b"UIImpactFeedbackGenerator\0", Some(4)),
                "selection" => (b"UISelectionFeedbackGenerator\0", None),
                _ => (b"UINotificationFeedbackGenerator\0", None),
            };
            let obj = msg(objc_getClass(class.as_ptr()), sel(b"alloc\0"));
            if obj.is_null() {
                return;
            }
            let generator = match style {
                Some(st) => msg_int(obj, sel(b"initWithStyle:\0"), st),
                None => msg(obj, sel(b"init\0")),
            };
            if generator.is_null() {
                return;
            }
            msg(generator, sel(b"autorelease\0"));
            msg(generator, sel(b"prepare\0"));
            match kind.as_str() {
                "light" | "medium" | "heavy" | "soft" | "rigid" => {
                    msg(generator, sel(b"impactOccurred\0"));
                }
                "selection" => {
                    msg(generator, sel(b"selectionChanged\0"));
                }
                other => {
                    let code = match other {
                        "success" => 0,
                        "warning" => 1,
                        _ => 2,
                    };
                    msg_int(generator, sel(b"notificationOccurred:\0"), code);
                }
            }
        }
    }

    pub(super) fn play(kind: &str) {
        let boxed = Box::new(kind.to_string());
        // SAFETY: la cola principal es un static exportado de libdispatch; `work` libera el Box.
        unsafe { dispatch_async_f(&_dispatch_main_q, Box::into_raw(boxed) as *mut c_void, work) };
    }
}

/// rayreq #263: `openURL:options:completionHandler:` de UIApplication, en la cola principal (UIKit
/// lo exige). El runtime vive dentro de la app, así que no hace falta pasar por el shell.
#[cfg(target_os = "ios")]
mod ios_url {
    use std::ffi::c_void;
    type Id = *mut c_void;
    type Sel = *const c_void;
    #[repr(C)]
    struct DispatchQueue {
        _opaque: [u8; 0],
    }
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const u8) -> Id;
        fn sel_registerName(name: *const u8) -> Sel;
        fn objc_msgSend();
        static _dispatch_main_q: DispatchQueue;
        fn dispatch_async_f(queue: *const DispatchQueue, ctx: *mut c_void, work: extern "C" fn(*mut c_void));
    }

    extern "C" fn work(ctx: *mut c_void) {
        // SAFETY: `ctx` es el Box<String> de `open`; mensajes estándar de Foundation/UIKit en el
        // hilo principal.
        unsafe {
            let url: Box<String> = Box::from_raw(ctx as *mut String);
            let Ok(text) = std::ffi::CString::new(url.as_str()) else { return };
            let send = objc_msgSend as *const ();
            let msg: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(send);
            let msg_str: unsafe extern "C" fn(Id, Sel, *const std::ffi::c_char) -> Id = std::mem::transmute(send);
            let msg_id: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(send);
            let open: unsafe extern "C" fn(Id, Sel, Id, Id, Id) = std::mem::transmute(send);
            let ns = msg_str(objc_getClass(b"NSString\0".as_ptr()), sel_registerName(b"stringWithUTF8String:\0".as_ptr()), text.as_ptr());
            let nsurl = msg_id(objc_getClass(b"NSURL\0".as_ptr()), sel_registerName(b"URLWithString:\0".as_ptr()), ns);
            if nsurl.is_null() {
                return;
            }
            let app = msg(objc_getClass(b"UIApplication\0".as_ptr()), sel_registerName(b"sharedApplication\0".as_ptr()));
            let options = msg(objc_getClass(b"NSDictionary\0".as_ptr()), sel_registerName(b"dictionary\0".as_ptr()));
            if app.is_null() {
                return;
            }
            open(app, sel_registerName(b"openURL:options:completionHandler:\0".as_ptr()), nsurl, options, std::ptr::null_mut());
        }
    }

    pub(super) fn open(url: &str) {
        let boxed = Box::new(url.to_string());
        // SAFETY: la cola principal es un static exportado de libdispatch; `work` libera el Box.
        unsafe { dispatch_async_f(&_dispatch_main_q, Box::into_raw(boxed) as *mut c_void, work) };
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "ios", target_os = "android")))]
fn url_spawn(url: &str) -> Result<(), String> {
    spawn_detached("xdg-open", &[std::ffi::OsString::from(url)])
}

fn desktop_launch(kind: &str, path: &str) -> Result<(), String> {
    let p = std::path::Path::new(path);
    if path.is_empty() || !p.exists() {
        return Err(format!("ui: no such path '{path}'"));
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] {kind} {path}");
        }
        return Ok(());
    }
    let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    desktop_spawn(kind, abs)
}

/// Arranca `program` con `args` sin esperar (sin shell; stdio al vacío).
fn spawn_detached(program: &str, args: &[std::ffi::OsString]) -> Result<(), String> {
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("ui: could not run {program}: {e}"))
}

#[cfg(target_os = "macos")]
fn desktop_spawn(kind: &str, abs: std::path::PathBuf) -> Result<(), String> {
    if kind == "reveal" {
        spawn_detached("open", &[std::ffi::OsString::from("-R"), abs.into_os_string()])
    } else {
        spawn_detached("open", &[abs.into_os_string()])
    }
}

#[cfg(windows)]
fn desktop_spawn(kind: &str, abs: std::path::PathBuf) -> Result<(), String> {
    if kind == "reveal" {
        let mut sel = std::ffi::OsString::from("/select,");
        sel.push(abs.as_os_str());
        spawn_detached("explorer.exe", &[sel])
    } else {
        spawn_detached("rundll32.exe", &[std::ffi::OsString::from("url.dll,FileProtocolHandler"), abs.into_os_string()])
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn desktop_spawn(kind: &str, abs: std::path::PathBuf) -> Result<(), String> {
    let os = |s: &str| std::ffi::OsString::from(s);
    if kind == "reveal" {
        let uri = format!("file://{}", abs.display());
        let dbus = spawn_detached(
            "dbus-send",
            &[
                os("--session"),
                os("--dest=org.freedesktop.FileManager1"),
                os("--type=method_call"),
                os("/org/freedesktop/FileManager1"),
                os("org.freedesktop.FileManager1.ShowItems"),
                os(&format!("array:string:{uri}")),
                os("string:"),
            ],
        );
        if dbus.is_ok() {
            return Ok(());
        }
        let parent = abs.parent().map(|d| d.to_path_buf()).unwrap_or(abs);
        return spawn_detached("xdg-open", &[parent.into_os_string()]);
    }
    spawn_detached("xdg-open", &[abs.into_os_string()])
}

/// M235: portapapeles del sistema (texto). Funciona sin ventana en macOS y Windows (una TUI
/// puede copiar); en Linux exige sesión gráfica (GTK). Headless: un buffer en proceso, para que
/// un test pueda hacer la ida y vuelta.
pub fn clipboard_write(text: &str) -> Result<(), String> {
    if headless() {
        if ui_trace() {
            eprintln!("[ui] clipboard write {} bytes", text.len());
        }
        *headless_clipboard().lock().unwrap() = text.to_string();
        return Ok(());
    }
    // ray-remote #522: en el teléfono el portapapeles es del shell (UIPasteboard, ClipboardManager).
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() {
        if !shell::has_capability(shell::CAP_CLIPBOARD) {
            return Err("ui: this app shell has no clipboard (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.123 or newer)".to_string());
        }
        return shell::request("clipboard_write", &text.replace('\0', "")).map(|_| ());
    }
    #[cfg(target_os = "macos")]
    {
        return mac::clipboard_write(text);
    }
    #[cfg(target_os = "linux")]
    {
        return gtk::clipboard_write(text);
    }
    #[cfg(windows)]
    {
        return win::clipboard_write(text);
    }
    #[allow(unreachable_code)]
    Err("ui: clipboard is not available on this platform".to_string())
}

/// M235: el texto del portapapeles (`""` si no hay texto).
pub fn clipboard_read() -> Result<String, String> {
    if headless() {
        return Ok(headless_clipboard().lock().unwrap().clone());
    }
    // ray-remote #522: en el teléfono el portapapeles es del shell (UIPasteboard, ClipboardManager).
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() {
        if !shell::has_capability(shell::CAP_CLIPBOARD) {
            return Err("ui: this app shell has no clipboard (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.123 or newer)".to_string());
        }
        return shell::request("clipboard_read", "");
    }
    #[cfg(target_os = "macos")]
    {
        return mac::clipboard_read();
    }
    #[cfg(target_os = "linux")]
    {
        return gtk::clipboard_read();
    }
    #[cfg(windows)]
    {
        return win::clipboard_read();
    }
    #[allow(unreachable_code)]
    Err("ui: clipboard is not available on this platform".to_string())
}

fn headless_clipboard() -> &'static Mutex<String> {
    static CLIP: OnceLock<Mutex<String>> = OnceLock::new();
    CLIP.get_or_init(|| Mutex::new(String::new()))
}

/// M239: cambia el color de la barra de título de una ventana ABIERTA (`#rrggbb`), o la
/// devuelve a la del sistema con `""`. Mismo efecto que `WindowOptions.titlebar_color` de
/// `open_with`, aplicado en caliente: sigue al tema del editor sin reabrir la ventana. Linux lo
/// ignora (como al abrir); headless valida el formato y deja traza.
pub fn set_titlebar_color(id: i64, color: &str) -> Result<(), String> {
    if !color.is_empty() && !valid_color(color) {
        return Err(format!("ui: unsupported titlebar color '{color}' (expected {})", crate::color::ACCEPTED));
    }
    let rgb = parse_rgb(color);
    let map = windows().lock().unwrap();
    match map.get(&id) {
        None => Err("ui: not an open window".to_string()),
        Some(WinState { closed: true, .. }) => Err("ui: not an open window".to_string()),
        // ray-surf #550: esto es de una ventana.
        Some(WinState { win: Win::View { .. }, .. }) => Err("ui: this works on a window, not on a view".to_string()),
        Some(WinState { win: Win::Headless { .. }, .. }) => {
            if ui_trace() {
                eprintln!("[ui] titlebar {id} {}", if rgb.is_none() { "system" } else { color });
            }
            Ok(())
        }
        #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
        Some(WinState { win: Win::Shell, .. }) => Ok(()),
        #[cfg(target_os = "macos")]
        Some(WinState { win: Win::Mac { window, .. }, .. }) => {
            let w = *window;
            drop(map);
            mac::set_titlebar_async(w, rgb);
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Some(WinState { win: Win::Gtk { .. }, .. }) => {
            let _ = rgb; // GTK no tiñe la barra (la pinta el shell); igual que al abrir
            Ok(())
        }
        #[cfg(windows)]
        Some(WinState { win: Win::Windows { hwnd, alive }, .. }) => {
            let (h, alive) = (*hwnd, alive.clone());
            drop(map);
            win::set_titlebar_async(h, alive, rgb);
            Ok(())
        }
    }
}

/// M327: el fondo efectivo de una ventana nueva: `background`, o `titlebar_color` como respaldo
/// (la app quiere el mismo color en la barra y bajo la página), o ninguno (el del sistema).
fn effective_background(opts: &WindowOptions) -> Option<(u8, u8, u8)> {
    parse_rgb(&opts.background).or_else(|| parse_rgb(&opts.titlebar_color))
}

/// M327 (ray-sublime): cambia el color de fondo que el webview muestra hasta que la página pinta,
/// en una ventana ABIERTA (`#rrggbb`), o lo devuelve al del sistema con `""`. Mismo efecto que
/// `WindowOptions.background`; el fondo de la VENTANA (lo que ve la barra transparente de macOS) no
/// se toca aquí: eso es `set_titlebar_color`. Headless valida y deja traza.
pub fn set_background(id: i64, color: &str) -> Result<(), String> {
    if !color.is_empty() && !valid_color(color) {
        return Err(format!("ui: unsupported background color '{color}' (expected {})", crate::color::ACCEPTED));
    }
    let rgb = parse_rgb(color);
    let map = windows().lock().unwrap();
    match map.get(&id) {
        None => Err("ui: not an open window".to_string()),
        Some(WinState { closed: true, .. }) => Err("ui: not an open window".to_string()),
        // ray-surf #552: una vista también tiene fondo (el de `ViewOptions.background`).
        Some(WinState { win: Win::View { .. }, .. }) => {
            drop(map);
            view_op(id, "view_background", color).unwrap_or_else(|| Err("ui: not an open view".to_string()))
        }
        Some(WinState { win: Win::Headless { .. }, .. }) => {
            if ui_trace() {
                eprintln!("[ui] background {id} {}", if rgb.is_none() { "system" } else { color });
            }
            Ok(())
        }
        #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
        Some(WinState { win: Win::Shell, .. }) => Ok(()),
        // ray-surf #550: en una ventana sin página (un contenedor de vistas) el webview no se
        // ve: el color es el de la ventana.
        #[cfg(target_os = "macos")]
        Some(WinState { win: Win::Mac { window, webview, .. }, .. }) => {
            let (w, v) = (*window, *webview);
            drop(map);
            let clear = rgb.is_none() && transparent_ids().lock().unwrap().contains(&id);
            mac::set_background_async(w, v, rgb, pageless().lock().unwrap().contains(&id), clear);
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Some(WinState { win: Win::Gtk { window, webview, alive }, .. }) => {
            let (w, v, alive) = (*window, *webview, alive.clone());
            drop(map);
            gtk::set_background_async(if pageless().lock().unwrap().contains(&id) { w } else { 0 }, v, alive, rgb);
            Ok(())
        }
        #[cfg(windows)]
        Some(WinState { win: Win::Windows { hwnd, alive }, .. }) => {
            let (h, alive) = (*hwnd, alive.clone());
            drop(map);
            win::set_background_async(h, alive, rgb, pageless().lock().unwrap().contains(&id));
            Ok(())
        }
    }
}

/// M234: puerto del hub de live-reload de `ray dev` (0 = ninguno). Lo fija la toolchain
/// (`ray run` cuando corre bajo `ray dev`), nunca el entorno del proceso ni un binario nativo:
/// la misma frontera que las devtools (M231).
static DEV_RELOAD: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

pub fn set_dev_reload(port: u16) {
    DEV_RELOAD.store(port, std::sync::atomic::Ordering::SeqCst);
}

fn dev_reload_port() -> Option<u16> {
    match DEV_RELOAD.load(std::sync::atomic::Ordering::SeqCst) {
        0 => None,
        p => Some(p),
    }
}

/// M234: recarga la página de TODAS las ventanas abiertas (`location.reload()` por `eval_js`,
/// que ya despacha al hilo principal de cada backend). Devuelve cuántas.
pub fn reload_all_windows() -> usize {
    let ids: Vec<i64> = windows().lock().unwrap().keys().copied().collect();
    let mut n = 0;
    for id in ids {
        if eval_js(id, "location.reload()").is_ok() {
            n += 1;
        }
    }
    n
}

/// M234 — live-reload para apps de `std/ui` sin servidor HTTP. El hub SSE de `ray dev` solo
/// llegaba a las páginas servidas por `net/webserver` (que inyecta un `EventSource`); una app
/// que sirve por `ray://` no pasa por ahí. Aquí el propio runtime se suscribe al hub como un
/// navegador más y, en cada `reload`, recarga sus ventanas. Si el hub se cae (terminó `ray dev`)
/// el hilo reintenta con calma y muere con el proceso; el hilo nunca bloquea la ventana.
fn start_dev_reload_listener(port: u16) {
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        loop {
            let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500)) else {
                std::thread::sleep(std::time::Duration::from_secs(1));
                continue;
            };
            if s.write_all(b"GET /events HTTP/1.0\r\n\r\n").is_err() {
                std::thread::sleep(std::time::Duration::from_secs(1));
                continue;
            }
            let reader = BufReader::new(s);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if line.trim() == "data: reload" {
                    let n = reload_all_windows();
                    if ui_trace() {
                        eprintln!("[ui] dev reload {n} windows");
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

/// Abre una ventana con el webview del sistema cargando `url`, registrada con el `id` DEL
/// LLAMADOR (su handle): los eventos la nombran con ese id. `close(h)` → [`close_window`].
/// M210 (feedback 27 de ray-remote): la geometría de una ventana más allá de ancho × alto.
/// `min_width`/`min_height` (0 = sin mínimo), `resizable`, `center` (posición inicial centrada) y
/// `autosave` (nombre bajo el que el SISTEMA recuerda tamaño y posición entre arranques —
/// `frameAutosaveName` de NSWindow; vacío = no recordar; Linux/Windows no lo ofrecen y lo ignoran).
#[derive(Debug, Clone)]
pub struct WindowOptions {
    pub width: i64,
    pub height: i64,
    pub min_width: i64,
    pub min_height: i64,
    pub resizable: bool,
    pub center: bool,
    pub autosave: String,
    /// M224: color `#rrggbb` de la barra de título (macOS: barra transparente sobre el fondo de la
    /// ventana con apariencia clara/oscura por luminancia; Windows 11: `DWMWA_CAPTION_COLOR`;
    /// Linux lo ignora). Vacío = la barra del sistema.
    pub titlebar_color: String,
    /// M327 (ray-sublime): color `#rrggbb` que la ventana muestra HASTA que la página pinta — el
    /// flash blanco/gris del arranque (WebKit tarda 150–250 ms en parsear una app grande). Vacío
    /// = `titlebar_color` si lo hay (es el mismo color que la app quiere en los dos sitios); si
    /// tampoco, el del sistema. macOS: `underPageBackgroundColor` del webview (12+) y el fondo de
    /// la ventana; Linux: `webkit_web_view_set_background_color`; Windows: el
    /// `DefaultBackgroundColor` de WebView2 y el borrado de fondo del HWND (WM_ERASEBKGND).
    pub background: String,
    /// M230: botón de minimizar (macOS: `NSWindowStyleMaskMiniaturizable`; Windows: `WS_MINIMIZEBOX`;
    /// GTK3 no lo controla por ventana y lo ignora). `false` para paneles secundarios (About).
    pub minimizable: bool,
    /// M260: el TIPO de ventana — `"document"` (la de siempre), `"panel"` (paleta de utilidad
    /// flotante sobre la app: macOS `NSPanel` utility + floating, Windows `WS_EX_TOOLWINDOW` +
    /// topmost, GTK type hint UTILITY + keep-above) o `"borderless"` (sin marco ni título: macOS
    /// máscara borderless con una subclase que acepta el foco, Windows `WS_POPUP`, GTK
    /// `set_decorated(false)`).
    pub kind: String,
    /// M260: siempre encima de las demás ventanas (macOS `setLevel: floating`, Windows
    /// `HWND_TOPMOST`, GTK `keep_above`).
    pub always_on_top: bool,
    /// M260: la ventana DUEÑA (id del runtime; 0 = ninguna): la nueva queda sobre ella y la sigue
    /// (macOS `addChildWindow:`, Windows owner, GTK `transient_for`) — es lo que da un "sheet"
    /// degradado o un panel pegado a su documento.
    pub parent: i64,
    /// rayreq/ray-sublime #245: dónde se abre. `""` = lo de siempre (`center` decide); `"at"` =
    /// con la esquina superior izquierda del MARCO en (`x`, `y`), coordenadas de pantalla con
    /// origen arriba-izquierda como `set_position`, aplicadas ANTES de mostrarla (sin salto);
    /// `"cascade"` = escalonada 22 px abajo-derecha de la última ventana abierta del proceso
    /// (centrada si no hay otra). Gana a `center` y a `autosave`.
    pub place: String,
    pub x: i64,
    pub y: i64,
    /// rayreq #270: la altura de la barra de título con `kind: "full_content"` (macOS): `""` = la
    /// estándar (≈ 32 pt en macOS 26), `"compact"` ≈ 40 pt y `"tall"` ≈ 52 pt — una `NSToolbar` vacía con estilo
    /// unified compacto o normal, como Finder/Safari: los semáforos se centran en esa altura y
    /// `window.ray.titlebar_height` la refleja. Linux/Windows lo ignoran (no hay `full_content`).
    pub titlebar: String,
    /// ray-sublime #508: la barra de menús de ESTA ventana donde la barra es por ventana (GTK y
    /// Windows; en macOS es de la app y esto no cambia nada): `""` = la lleva salvo que sea un
    /// `panel` o tenga `parent` (un About, unas preferencias, una paleta), `"show"` = siempre,
    /// `"hide"` = nunca.
    pub menu_bar: String,
    /// ray-surf #529: `"off"` = la página de esta ventana no habla con el programa (ni
    /// `window.ray` ni mensajes): para ventanas que muestran web ajena. `""` = como siempre.
    pub bridge: String,
    /// ray-surf #528: la ventana emite `load` / `navigation` / `title` cuando su página navega.
    pub page_events: bool,
    /// ray-surf #528: JavaScript que corre al INICIO de cada documento que la ventana cargue
    /// (marco principal), antes que los scripts de la página.
    pub user_script: String,
    /// ray-surf #537: la ventana no pinta fondo: donde la página es transparente se ve lo que
    /// hay detrás (macOS).
    pub transparent: bool,
    /// ray-surf #537: radio de las esquinas del contenido, en puntos (0 = rectas), y a cuáles
    /// se aplica (`""` = las cuatro; `tl`, `tr`, `bl`, `br` separadas por comas). macOS.
    pub corner_radius: i64,
    pub corners: String,
}

impl WindowOptions {
    /// ¿Esta ventana lleva la barra de menús (donde es por ventana)?
    pub fn has_menu_bar(&self) -> bool {
        match self.menu_bar.as_str() {
            "show" => true,
            "hide" => false,
            _ => self.kind != "panel" && self.parent == 0,
        }
    }

    /// Las opciones de `ui.open`: solo tamaño, redimensionable y centrada, sin mínimo ni memoria.
    pub fn simple(width: i64, height: i64) -> Self {
        WindowOptions {
            width,
            height,
            min_width: 0,
            min_height: 0,
            resizable: true,
            center: true,
            autosave: String::new(),
            titlebar_color: String::new(),
            background: String::new(),
            minimizable: true,
            kind: "document".to_string(),
            always_on_top: false,
            parent: 0,
            place: String::new(),
            x: 0,
            y: 0,
            titlebar: String::new(),
            menu_bar: String::new(),
            bridge: String::new(),
            page_events: false,
            user_script: String::new(),
            transparent: false,
            corner_radius: 0,
            corners: String::new(),
        }
    }
}

/// ray-sublime #512: lo que debe correr antes de una salida que se salta los `atexit`
/// registrados antes de abrir la UI (en Linux, ver `gtk::leave_before_webkit`): restaurar el
/// terminal del modo crudo. Cada función debe poder correr más de una vez.
pub fn before_exit(f: extern "C" fn()) {
    if let Ok(mut hooks) = exit_hooks().lock() {
        hooks.push(f);
    }
}

fn exit_hooks() -> &'static std::sync::Mutex<Vec<extern "C" fn()>> {
    static HOOKS: std::sync::OnceLock<std::sync::Mutex<Vec<extern "C" fn()>>> = std::sync::OnceLock::new();
    HOOKS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// #245/#270: las opciones de ventana que viajan desde `std/ui` como un solo texto
/// `clave=valor;…` (`place`, `x`, `y`, `titlebar`) — así una opción nueva no cambia la aridad de
/// `__ui_open_with` en los tres motores. Una sola tabla para la VM, el intérprete y el nativo.
pub fn apply_extra(opts: &mut WindowOptions, text: &str) -> Result<(), String> {
    for pair in text.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').ok_or_else(|| format!("ui: malformed window option '{pair}'"))?;
        let int = || v.trim().parse::<i64>().map_err(|_| format!("ui: window option '{k}' expects an integer, not '{v}'"));
        match k {
            "place" => opts.place = unescape_option(v),
            "x" => opts.x = int()?,
            "y" => opts.y = int()?,
            "titlebar" => opts.titlebar = unescape_option(v),
            "menu_bar" => opts.menu_bar = unescape_option(v),
            "bridge" => opts.bridge = unescape_option(v),
            "page_events" => opts.page_events = v == "1",
            "transparent" => opts.transparent = v == "1",
            "corner_radius" => opts.corner_radius = int()?,
            "corners" => opts.corners = unescape_option(v),
            // Viaja con `%`, `;` y los saltos de línea escapados (`%25`, `%3B`, `%0A`, `%0D`).
            "user_script" => opts.user_script = unescape_option(v),
            _ => return Err(format!("ui: unknown window option '{k}'")),
        }
    }
    if !matches!(opts.titlebar.as_str(), "" | "compact" | "tall") {
        return Err(format!("ui: unsupported titlebar '{}' (\"\", compact, tall)", opts.titlebar));
    }
    if !(0..=256).contains(&opts.corner_radius) {
        return Err(format!("ui: unsupported corner radius {} (0 to 256)", opts.corner_radius));
    }
    if !opts.corners.is_empty() && !opts.corners.split(',').all(|c| matches!(c.trim(), "tl" | "tr" | "bl" | "br")) {
        return Err(format!("ui: unsupported corners '{}' (a list of tl, tr, bl, br)", opts.corners));
    }
    if opts.bridge == "script" {
        script_bridge_available()?;
    }
    if !matches!(opts.bridge.as_str(), "" | "off" | "script") {
        return Err(format!("ui: unsupported bridge '{}' (\"\", off, script)", opts.bridge));
    }
    if !matches!(opts.menu_bar.as_str(), "" | "show" | "hide") {
        return Err(format!("ui: unsupported menu_bar '{}' (\"\", show, hide)", opts.menu_bar));
    }
    Ok(())
}

/// #245: el paso de `place: "cascade"` respecto a la ventana anterior.
const CASCADE_STEP: i64 = 22;

/// #245: la última ventana abierta (para `cascade`); 0 = ninguna.
static LAST_OPENED: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// #245: el marco de una ventana ABIERTA — `(x, y, ancho, alto)`: la esquina superior izquierda
/// del marco en coordenadas de pantalla con origen arriba-izquierda (las de `set_position`) y el
/// tamaño del ÁREA DE CONTENIDO (el de `set_size` y de las opciones). `Err` con una ventana
/// cerrada o desconocida, o en los shells móviles (una sola vista a pantalla completa).
pub fn window_frame(id: i64) -> Result<(i64, i64, i64, i64), String> {
    let map = windows().lock().unwrap();
    let Some(state) = map.get(&id).filter(|w| !w.closed) else {
        return Err("ui: not an open window".to_string());
    };
    match &state.win {
        Win::Headless { frame } => Ok(*frame),
        // ray-surf #550: el marco de una vista, relativo al contenido de su ventana. En macOS se
        // le pregunta a la vista (los anclajes la mueven sin que el programa lo pida).
        Win::View { frame, .. } => {
            #[cfg(target_os = "macos")]
            if let Win::View { mac: Some(h), .. } = &state.win {
                let h = *h;
                drop(map);
                return mac::view_frame(h);
            }
            #[cfg(target_os = "linux")]
            if let Win::View { gtk: Some(h), .. } = &state.win {
                let h = h.clone();
                drop(map);
                return gtk::view_frame(h);
            }
            #[cfg(windows)]
            if let Win::View { win: Some(h), .. } = &state.win {
                let h = h.clone();
                drop(map);
                return win::view_frame(h);
            }
            Ok(*frame)
        }
        #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
        Win::Shell => Err("ui: frame is not available in the mobile shells".to_string()),
        #[cfg(target_os = "macos")]
        Win::Mac { window, .. } => {
            let w = *window;
            drop(map);
            mac::window_frame(w)
        }
        #[cfg(target_os = "linux")]
        Win::Gtk { window, alive, .. } => {
            let (w, alive) = (*window, alive.clone());
            drop(map);
            gtk::window_frame(w, alive)
        }
        #[cfg(windows)]
        Win::Windows { hwnd, alive } => {
            let (h, alive) = (*hwnd, alive.clone());
            drop(map);
            win::window_frame(h, alive)
        }
    }
}

/// M260: una operación de ventana en caliente (ver `window_op`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowCmd {
    Fullscreen(bool),
    AlwaysOnTop(bool),
    Size(i64, i64),
    Position(i64, i64),
    Center,
    Minimize,
    Maximize,
    /// ray-surf #531: oculta la ventana sin cerrarla, o la vuelve a mostrar (sin darle el foco).
    Visible(bool),
    /// M441 (rayreq #312): la apariencia (clara/oscura/sistema) de la ventana.
    Appearance(Appearance),
}

/// M441 (rayreq #312): la apariencia que siguen los menús contextuales, los diálogos y la barra
/// de título nativos — `System` = la del escritorio (el default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    System,
    Light,
    Dark,
}

impl Appearance {
    fn parse(s: &str) -> Option<Appearance> {
        match s.trim() {
            "system" | "" => Some(Appearance::System),
            "light" => Some(Appearance::Light),
            "dark" => Some(Appearance::Dark),
            _ => None,
        }
    }
}

/// M441: la apariencia de la APP pedida con `set_appearance(0, …)`, para que en Windows (donde no
/// hay un ajuste de app) las ventanas que se abran DESPUÉS la reciban también.
fn app_appearance_pref() -> &'static Mutex<Option<Appearance>> {
    static PREF: std::sync::OnceLock<Mutex<Option<Appearance>>> = std::sync::OnceLock::new();
    PREF.get_or_init(|| Mutex::new(None))
}

/// ray-elements #519: la apariencia de las piezas nativas en el shell móvil (iOS: el estilo de
/// la ventana, que siguen la barra de pestañas, la de navegación, los menús y las alertas). Un
/// shell anterior, o Android (donde el modo lo fija el sistema), no hacen nada.
#[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
fn shell_appearance(a: Appearance) {
    if shell::active() && shell::has_capability(shell::CAP_APPEARANCE) {
        let mode = match a {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        };
        let _ = shell::request("appearance", mode);
    }
}

/// M441: la apariencia de TODA la app (`set_appearance(0, …)`): en macOS `NSApp.appearance`
/// (también el panel About y las ventanas futuras); en Linux el ajuste GTK
/// `gtk-application-prefer-dark-theme` (que ya es global); en Windows, cada ventana abierta y,
/// vía `app_appearance_pref`, las que se abran después.
pub fn app_appearance(mode: &str) -> Result<(), String> {
    let a = Appearance::parse(mode).ok_or_else(|| format!("ui: unknown appearance '{mode}' (system | light | dark)"))?;
    *app_appearance_pref().lock().unwrap() = Some(a);
    if ui_trace() {
        eprintln!("[ui] app appearance {a:?}");
    }
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if !headless() {
        shell_appearance(a);
    }
    #[cfg(target_os = "macos")]
    {
        if !headless() {
            mac::app_appearance(a);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if !headless() {
            gtk::app_appearance(a);
        }
    }
    #[cfg(windows)]
    {
        let targets: Vec<(usize, std::sync::Arc<std::sync::atomic::AtomicBool>)> = windows()
            .lock()
            .unwrap()
            .values()
            .filter(|w| !w.closed)
            .filter_map(|w| match &w.win {
                Win::Windows { hwnd, alive } => Some((*hwnd, alive.clone())),
                _ => None,
            })
            .collect();
        for (hwnd, alive) in targets {
            win::window_command(hwnd, alive, WindowCmd::Appearance(a));
        }
    }
    Ok(())
}

/// M441 (rayreq #316): las pantallas — `(x, y, ancho, alto)` del área ÚTIL de cada una (sin la
/// barra de menús ni el dock/la barra de tareas) en las coordenadas de `frame`/`set_position`
/// (origen arriba-izquierda de la pantalla principal); la principal va primero. Headless: una
/// pantalla fija de 1440×900. `Err` en los shells móviles.
pub fn screens() -> Result<Vec<(i64, i64, i64, i64)>, String> {
    if headless() {
        return Ok(vec![(0, 0, 1440, 900)]);
    }
    #[cfg(target_os = "macos")]
    {
        return mac::screens();
    }
    #[cfg(target_os = "linux")]
    {
        return gtk::screens();
    }
    #[cfg(windows)]
    {
        return win::screens();
    }
    #[allow(unreachable_code)]
    Err("ui: screens is not available on this platform".to_string())
}

/// M224: un color → (r, g, b) en 0..=255. `None` si no se entiende (el runtime lo convierte en
/// un `Err` honesto antes de tocar el backend: vale igual en headless). Desde ray-elements #546
/// lee los colores CSS que calcula una página (`crate::color`), no solo `#rrggbb`: recortados a
/// sRGB y sin su alfa, que es lo que pintan las piezas nativas.
///
/// Un color del todo transparente (`rgba(0, 0, 0, 0)`, lo que `getComputedStyle` da para un
/// elemento sin fondo) es «sin color»: `None`, el del sistema, y no negro.
/// Por eso la validez se pregunta aparte, con [`valid_color`].
fn parse_rgb(color: &str) -> Option<(u8, u8, u8)> {
    crate::color::parse(color).filter(|c| c.alpha > 0.0).map(|c| c.rgb8())
}

/// El color como `#rrggbb`, la forma que leen los shells del teléfono; `""` si no hay color
/// (no se entiende, o es del todo transparente).
#[allow(dead_code)] // el fondo de apertura solo viaja así en los shells
fn opaque_hex(color: &str) -> String {
    crate::color::parse(color).filter(|c| c.alpha > 0.0).map(|c| c.hex()).unwrap_or_default()
}

/// ¿Se entiende este color? (`""` no es un color: quien lo acepta lo mira antes.)
fn valid_color(color: &str) -> bool {
    crate::color::parse(color).is_some()
}

/// M224: luminancia relativa (sRGB, WCAG) — decide si el título va claro (fondo oscuro) u oscuro.
#[allow(dead_code)]
fn is_dark(rgb: (u8, u8, u8)) -> bool {
    let lin = |c: u8| {
        let c = c as f64 / 255.0;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(rgb.0) + 0.7152 * lin(rgb.1) + 0.0722 * lin(rgb.2) < 0.5
}

/// M226: el esquema `ray://app/…` — la página carga sus archivos y los del proyecto por un
/// esquema de URL propio servido desde el proceso, SIN servidor TCP local: no hay puerto que otra
/// app de la máquina pueda abrir ni permiso de red local en el bundle, y los bytes viajan en
/// streaming (Range, ETag/304, MIME por extensión) sin pasar por JSON ni por strings de raylang.
/// Montajes: directorios (`mount_dir`: archivos del disco, canonicalizados y con guarda contra
/// `..`) y archivos en memoria (`mount_bytes`: assets embebidos o contenido generado). Todo lo de
/// aquí es puro y se prueba sin ventana; los backends (WKURLSchemeHandler en macOS) solo traducen
/// la petición y entregan la [`Response`].
pub mod scheme {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, OnceLock};

    /// El esquema y el host fijos: `ray://app/<ruta>`.
    pub const SCHEME: &str = "ray";
    pub const HOST: &str = "app";
    /// Tamaño de trozo con el que los backends entregan un archivo (streaming).
    pub const CHUNK: usize = 256 * 1024;

    #[derive(Default)]
    struct Mounts {
        /// (prefijo normalizado sin barras extremas, directorio canónico). Gana el más largo.
        dirs: Vec<(String, PathBuf)>,
        /// ruta normalizada → bytes.
        files: HashMap<String, Arc<[u8]>>,
    }

    fn mounts() -> &'static Mutex<Mounts> {
        static M: OnceLock<Mutex<Mounts>> = OnceLock::new();
        M.get_or_init(|| Mutex::new(Mounts::default()))
    }

    /// Normaliza una ruta de montaje o de petición: sin barras extremas ni dobles, sin `.`, y
    /// `..` o NUL la rechazan (nunca se resuelve contra el disco algo que suba de nivel).
    fn normalize(path: &str) -> Result<String, String> {
        let mut out: Vec<&str> = Vec::new();
        for seg in path.split('/') {
            match seg {
                "" | "." => {}
                ".." => return Err(format!("ui: path escapes the mount: '{path}'")),
                s if s.contains('\0') => return Err(format!("ui: invalid path: '{path}'")),
                s => out.push(s),
            }
        }
        Ok(out.join("/"))
    }

    /// Monta `dir` bajo `ray://app/<prefix>/`. `dir` debe existir y ser un directorio.
    pub fn mount_dir(prefix: &str, dir: &str) -> Result<(), String> {
        if super::ui_trace() {
            eprintln!("[ui] mount dir {prefix} {dir}");
        }
        let prefix = normalize(prefix)?;
        let canonical = std::fs::canonicalize(dir).map_err(|e| format!("ui: cannot mount '{dir}': {e}"))?;
        if !canonical.is_dir() {
            return Err(format!("ui: cannot mount '{dir}': not a directory"));
        }
        let mut m = mounts().lock().unwrap();
        m.dirs.retain(|(p, _)| *p != prefix);
        m.dirs.push((prefix, canonical));
        m.dirs.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        Ok(())
    }

    /// Monta `data` como el archivo `ray://app/<path>` (en memoria; reemplaza si existía).
    pub fn mount_bytes(path: &str, data: Vec<u8>) -> Result<(), String> {
        let path = normalize(path)?;
        if path.is_empty() {
            return Err("ui: mount_bytes needs a file path".to_string());
        }
        mounts().lock().unwrap().files.insert(path, Arc::from(data));
        Ok(())
    }

    /// M369: el import map de los paquetes web de las dependencias (`{"imports":{…}}`), que
    /// `std/ui` calcula de sus `package.json` al abrir una ventana. Vacío = ninguno.
    fn import_map_slot() -> &'static Mutex<String> {
        static MAP: OnceLock<Mutex<String>> = OnceLock::new();
        MAP.get_or_init(|| Mutex::new(String::new()))
    }

    /// M369: fija el import map que se inyecta en cada página HTML de `ray://app/` (`""` lo quita).
    pub fn set_import_map(json: &str) {
        if super::ui_trace() {
            eprintln!("[ui] import map {json}");
        }
        *import_map_slot().lock().unwrap() = json.trim().to_string();
    }

    /// M369: el import map vigente (`""` si no hay).
    pub fn import_map() -> String {
        import_map_slot().lock().unwrap().clone()
    }

    /// M369: `html` con `<script type="importmap">map</script>` justo tras la apertura de `<head>`
    /// (o de `<html>`, o del doctype; si no, al principio): antes de cualquier módulo, que es lo
    /// que exige un import map. `None` si la página ya declara el suyo — entonces manda el de la
    /// página (no se mezclan: un motor que no admite varios rechazaría el segundo).
    pub fn inject_import_map(html: &[u8], map: &str) -> Option<Vec<u8>> {
        let lower = html.to_ascii_lowercase();
        let find = |needle: &[u8], from: usize| {
            lower.get(from..).and_then(|rest| rest.windows(needle.len()).position(|w| w == needle)).map(|i| i + from)
        };
        let mut at = 0;
        while let Some(i) = find(b"<script", at) {
            let end = find(b">", i).unwrap_or(lower.len());
            if find(b"importmap", i).is_some_and(|j| j < end) {
                return None;
            }
            at = end;
        }
        // El final de la etiqueta de apertura `<tag` (seguida de `>` o de un espacio: no `<header>`).
        let after_open = |tag: &[u8]| {
            let mut from = 0;
            while let Some(i) = find(tag, from) {
                match lower.get(i + tag.len()) {
                    Some(b'>' | b' ' | b'\t' | b'\n' | b'\r') => return find(b">", i).map(|e| e + 1),
                    _ => from = i + tag.len(),
                }
            }
            None
        };
        let pos = after_open(b"<head").or_else(|| after_open(b"<html")).or_else(|| after_open(b"<!doctype")).unwrap_or(0);
        // `</` dentro del JSON no puede cerrar el <script> (las URLs no lo llevan; por si acaso).
        let tag = format!("<script type=\"importmap\">{}</script>", map.replace("</", "<\\/"));
        let mut out = Vec::with_capacity(html.len() + tag.len());
        out.extend_from_slice(&html[..pos]);
        out.extend_from_slice(tag.as_bytes());
        out.extend_from_slice(&html[pos..]);
        Some(out)
    }

    /// ¿Hay algo montado? (los backends registran el handler siempre; esto es informativo).
    pub fn has_mounts() -> bool {
        let m = mounts().lock().unwrap();
        !m.dirs.is_empty() || !m.files.is_empty()
    }

    /// El cuerpo de una respuesta: nada, bytes en memoria, o un tramo de archivo que el backend
    /// lee por trozos (`CHUNK`) fuera del hilo de UI.
    pub enum Body {
        Empty,
        Bytes(Arc<[u8]>, u64, u64),
        File { path: PathBuf, start: u64, len: u64 },
    }

    pub struct Response {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: Body,
    }

    impl Response {
        fn plain(status: u16, text: &str) -> Response {
            Response {
                status,
                headers: vec![
                    ("Content-Type".into(), "text/plain; charset=utf-8".into()),
                    ("Content-Length".into(), text.len().to_string()),
                    ("Cache-Control".into(), "no-cache".into()),
                ],
                body: Body::Bytes(Arc::from(text.as_bytes()), 0, text.len() as u64),
            }
        }
        /// Longitud total del cuerpo que el backend va a entregar.
        pub fn body_len(&self) -> u64 {
            match &self.body {
                Body::Empty => 0,
                Body::Bytes(_, _, n) => *n,
                Body::File { len, .. } => *len,
            }
        }
    }

    /// MIME por extensión (los tipos que una app web usa; el resto `application/octet-stream`).
    pub fn mime_for(path: &str) -> &'static str {
        let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "html" | "htm" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "js" | "mjs" => "text/javascript; charset=utf-8",
            "json" | "map" => "application/json; charset=utf-8",
            "txt" | "md" | "ray" | "toml" | "yaml" | "yml" | "csv" | "log" => "text/plain; charset=utf-8",
            "xml" | "plist" => "application/xml; charset=utf-8",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "ico" => "image/x-icon",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "wasm" => "application/wasm",
            "pdf" => "application/pdf",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            _ => "application/octet-stream",
        }
    }

    fn percent_decode(s: &str) -> String {
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%'
                && i + 2 < b.len()
                && let (Some(h), Some(l)) = (hex(b.get(i + 1).copied()), hex(b.get(i + 2).copied()))
            {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
            out.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn hex(c: Option<u8>) -> Option<u8> {
        match c? {
            c @ b'0'..=b'9' => Some(c - b'0'),
            c @ b'a'..=b'f' => Some(c - b'a' + 10),
            c @ b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }

    /// `bytes=a-b` / `a-` / `-n` (un solo rango) → (inicio, longitud) dentro de `total`.
    fn parse_range(spec: &str, total: u64) -> Option<(u64, u64)> {
        let spec = spec.trim().strip_prefix("bytes=")?;
        if spec.contains(',') {
            return None;
        }
        let (a, b) = spec.split_once('-')?;
        let (a, b) = (a.trim(), b.trim());
        if a.is_empty() {
            let n: u64 = b.parse().ok()?;
            if n == 0 || total == 0 {
                return None;
            }
            let n = n.min(total);
            return Some((total - n, n));
        }
        let start: u64 = a.parse().ok()?;
        if start >= total {
            return None;
        }
        let end: u64 = if b.is_empty() { total - 1 } else { b.parse::<u64>().ok()?.min(total - 1) };
        if end < start {
            return None;
        }
        Some((start, end - start + 1))
    }

    /// La ruta de una URL `ray://app/<ruta>[?query][#frag]` normalizada, o `None` si no es de
    /// este esquema/host.
    pub fn path_of(url: &str) -> Option<Result<String, String>> {
        let rest = url.strip_prefix("ray://")?;
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let (host, path) = match rest.split_once('/') {
            Some((h, p)) => (h, p),
            None => (rest, ""),
        };
        if host != HOST {
            return None;
        }
        Some(normalize(&percent_decode(path)))
    }

    /// Resuelve y sirve: GET/HEAD, Range (206/416), If-None-Match (304), 404/405. Puro: no
    /// toca ningún backend; el archivo solo se abre para leer su tamaño y su mtime.
    pub fn serve(url: &str, method: &str, range: Option<&str>, if_none_match: Option<&str>) -> Response {
        let path = match path_of(url) {
            None => return Response::plain(404, "not found"),
            Some(Err(_)) => return Response::plain(403, "forbidden"),
            Some(Ok(p)) => p,
        };
        if method != "GET" && method != "HEAD" {
            return Response::plain(405, "method not allowed");
        }
        let (name, mut body, mut total, mut etag) = match locate(&path) {
            Some(x) => x,
            None => return Response::plain(404, "not found"),
        };
        // M369: una página HTML lleva el import map de los paquetes web (entera: sin Range).
        let mut range = range;
        let map = import_map();
        if !map.is_empty() && mime_for(&name).starts_with("text/html") {
            let html: Option<Vec<u8>> = match &body {
                Located::Memory(b) => Some(b.to_vec()),
                Located::Disk(p) => std::fs::read(p).ok(),
            };
            match html.as_deref().map(|h| inject_import_map(h, &map)) {
                Some(Some(page)) => {
                    etag = format!("\"h-{}-{:x}\"", page.len(), fnv(&page));
                    total = page.len() as u64;
                    body = Located::Memory(Arc::from(page));
                    range = None;
                }
                Some(None) => warn_own_import_map(&path),
                None => {}
            }
        }
        let mut headers = vec![
            ("Content-Type".to_string(), mime_for(&name).to_string()),
            ("Accept-Ranges".to_string(), "bytes".to_string()),
            ("ETag".to_string(), etag.clone()),
            ("Cache-Control".to_string(), "no-cache".to_string()),
        ];
        if if_none_match.map(|t| t.split(',').any(|x| x.trim() == etag)).unwrap_or(false) {
            return Response { status: 304, headers, body: Body::Empty };
        }
        let (status, start, len) = match range {
            None => (200, 0, total),
            Some(spec) => match parse_range(spec, total) {
                Some((s, n)) => {
                    headers.push(("Content-Range".into(), format!("bytes {}-{}/{}", s, s + n - 1, total)));
                    (206, s, n)
                }
                None => {
                    headers.push(("Content-Range".into(), format!("bytes */{total}")));
                    return Response { status: 416, headers, body: Body::Empty };
                }
            },
        };
        headers.push(("Content-Length".into(), len.to_string()));
        let body = if method == "HEAD" {
            Body::Empty
        } else {
            match body {
                Located::Memory(b) => Body::Bytes(b, start, len),
                Located::Disk(p) => Body::File { path: p, start, len },
            }
        };
        Response { status, headers, body }
    }

    /// M369: una vez por proceso, cuando una página trae su propio import map.
    fn warn_own_import_map(path: &str) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            eprintln!("[ui] ray://app/{path} declares its own import map: the dependencies' web packages are not added to it (ui.import_map() returns their entries)");
        });
    }

    enum Located {
        Memory(Arc<[u8]>),
        Disk(PathBuf),
    }

    /// (nombre para el MIME, dónde está, tamaño total, ETag). Un directorio sirve su index.html.
    fn locate(path: &str) -> Option<(String, Located, u64, String)> {
        let m = mounts().lock().unwrap();
        let candidates: Vec<String> = if path.is_empty() {
            vec!["index.html".to_string()]
        } else {
            vec![path.to_string(), format!("{path}/index.html")]
        };
        for cand in &candidates {
            if let Some(b) = m.files.get(cand) {
                let etag = format!("\"m-{}-{:x}\"", b.len(), fnv(b));
                return Some((cand.clone(), Located::Memory(b.clone()), b.len() as u64, etag));
            }
        }
        for (prefix, dir) in &m.dirs {
            let rel = if prefix.is_empty() {
                path.to_string()
            } else if path == prefix {
                String::new()
            } else if let Some(r) = path.strip_prefix(&format!("{prefix}/")) {
                r.to_string()
            } else {
                continue;
            };
            let mut candidate = dir.join(&rel);
            if candidate.is_dir() {
                candidate = candidate.join("index.html");
            }
            let Ok(canonical) = std::fs::canonicalize(&candidate) else { continue };
            if !canonical.starts_with(dir) || !canonical.is_file() {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&canonical) else { continue };
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            let etag = format!("\"f-{}-{:x}\"", meta.len(), mtime);
            let name = candidate.to_string_lossy().into_owned();
            return Some((name, Located::Disk(canonical), meta.len(), etag));
        }
        None
    }

    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf29ce484222325u64, |h, &c| (h ^ c as u64).wrapping_mul(0x100000001b3))
    }

    /// Lee un trozo del cuerpo de archivo: `(offset relativo al tramo)` → bytes (vacío al final).
    pub fn read_chunk(path: &Path, start: u64, len: u64, offset: u64) -> std::io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let remaining = len.saturating_sub(offset);
        if remaining == 0 {
            return Ok(Vec::new());
        }
        let mut f = std::fs::File::open(path)?;
        f.seek(SeekFrom::Start(start + offset))?;
        let want = remaining.min(CHUNK as u64) as usize;
        let mut buf = vec![0u8; want];
        let mut got = 0;
        while got < want {
            let n = f.read(&mut buf[got..])?;
            if n == 0 {
                break;
            }
            got += n;
        }
        buf.truncate(got);
        Ok(buf)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn header<'a>(r: &'a Response, k: &str) -> Option<&'a str> {
            r.headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
        }

        /// M328: el shim lleva las zonas de arrastre (`data-ray-drag`, con hijos interactivos
        /// excluidos y doble clic = zoom) y `titlebar_height`; los mensajes de control tienen su
        /// forma fija, que los tres backends filtran antes de emitir `message`. M386 (ray-elements
        /// #138): la zona y los hijos interactivos se buscan por `composedPath()` (el evento
        /// retargeteado al host de un shadow root escondía el botón de dentro), el más cercano manda.
        #[test]
        fn the_shim_carries_drag_regions_and_the_titlebar_height() {
            let shim = super::super::RAY_JS_SHIM;
            assert!(shim.contains("ev.composedPath?ev.composedPath():[ev.target]"), "{shim}");
            assert!(shim.contains("el.matches(\"[data-ray-drag]\")"), "{shim}");
            assert!(shim.contains("button,a,input,select,textarea,[data-ray-no-drag]"), "{shim}");
            assert!(shim.contains("titlebar_height:0"), "{shim}");
            assert!(shim.contains("ev.detail>=2?\"\\u0001zoom\":\"\\u0001drag\""), "{shim}");
            assert_eq!(super::super::SHIM_DRAG, "\u{1}drag");
            assert_eq!(super::super::SHIM_ZOOM, "\u{1}zoom");
        }

        #[test]
        fn memory_files_ranges_etag_and_errors() {
            mount_bytes("t/hello.txt", b"hello world".to_vec()).unwrap();
            let r = serve("ray://app/t/hello.txt", "GET", None, None);
            assert_eq!(r.status, 200);
            assert_eq!(header(&r, "Content-Length"), Some("11"));
            assert_eq!(header(&r, "Content-Type"), Some("text/plain; charset=utf-8"));
            let etag = header(&r, "ETag").unwrap().to_string();
            assert_eq!(serve("ray://app/t/hello.txt", "GET", None, Some(&etag)).status, 304);
            let r = serve("ray://app/t/hello.txt", "GET", Some("bytes=6-"), None);
            assert_eq!((r.status, header(&r, "Content-Range")), (206, Some("bytes 6-10/11")));
            assert!(matches!(r.body, Body::Bytes(_, 6, 5)));
            let r = serve("ray://app/t/hello.txt", "GET", Some("bytes=-4"), None);
            assert_eq!(header(&r, "Content-Range"), Some("bytes 7-10/11"));
            assert_eq!(serve("ray://app/t/hello.txt", "GET", Some("bytes=50-"), None).status, 416);
            assert_eq!(serve("ray://app/t/hello.txt", "POST", None, None).status, 405);
            assert_eq!(serve("ray://app/t/nope.txt", "GET", None, None).status, 404);
            assert_eq!(serve("ray://other/t/hello.txt", "GET", None, None).status, 404);
            assert_eq!(serve("ray://app/../t/hello.txt", "GET", None, None).status, 403);
            assert_eq!(serve("ray://app/t/hello.txt?x=1#f", "HEAD", None, None).status, 200);
            assert!(matches!(serve("ray://app/t/hello.txt", "HEAD", None, None).body, Body::Empty));
            assert!(mount_bytes("../x", vec![]).is_err());
            // M327 (ray-sublime): un archivo en memoria MANDA sobre un directorio montado en la
            // misma ruta (la app puede sobrescribir o añadir archivos bajo un árbol montado).
            let dir = std::env::temp_dir().join(format!("ray_scheme_prec_{}", std::process::id()));
            std::fs::create_dir_all(dir.join("boot")).unwrap();
            std::fs::write(dir.join("boot/x.js"), b"from disk").unwrap();
            std::fs::write(dir.join("boot/y.js"), b"only on disk").unwrap();
            mount_dir("", dir.to_str().unwrap()).unwrap();
            mount_bytes("boot/x.js", b"from memory".to_vec()).unwrap();
            let r = serve("ray://app/boot/x.js", "GET", None, None);
            assert!(matches!(&r.body, Body::Bytes(b, 0, 11) if &b[..] == b"from memory"), "memory wins: {:?}", r.status);
            assert_eq!(serve("ray://app/boot/y.js", "GET", None, None).status, 200, "the directory still serves the rest");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// M369: el import map entra tras `<head>` (antes de cualquier módulo), o tras `<html>`, o
        /// al principio; una página con su propio import map se deja como está.
        #[test]
        fn import_map_is_injected_before_any_module() {
            let map = r#"{"imports":{"x":"/node_modules/x/index.js"}}"#;
            let tag = format!("<script type=\"importmap\">{map}</script>");
            let page = b"<!doctype html><html><header>h</header><head lang=x><script type=module src=app.js></script></head></html>";
            let out = String::from_utf8(inject_import_map(page, map).unwrap()).unwrap();
            assert_eq!(out, format!("<!doctype html><html><header>h</header><head lang=x>{tag}<script type=module src=app.js></script></head></html>"));
            let out = String::from_utf8(inject_import_map(b"<HTML>\n<body></body></HTML>", map).unwrap()).unwrap();
            assert_eq!(out, format!("<HTML>{tag}\n<body></body></HTML>"));
            let out = String::from_utf8(inject_import_map(b"<p>bare</p>", map).unwrap()).unwrap();
            assert_eq!(out, format!("{tag}<p>bare</p>"));
            assert!(inject_import_map(b"<head><SCRIPT TYPE='importmap'>{}</SCRIPT></head>", map).is_none());
            let out = String::from_utf8(inject_import_map(b"<head></head>", r#"{"a":"</script>"}"#).unwrap()).unwrap();
            assert!(out.contains(r#"{"a":"<\/script>"}"#), "{out}");
        }

        #[test]
        fn directory_mounts_serve_files_with_traversal_guard() {
            let base = std::env::temp_dir().join(format!("ray_scheme_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(base.join("sub")).unwrap();
            std::fs::write(base.join("index.html"), b"<h1>hi</h1>").unwrap();
            std::fs::write(base.join("sub/a.js"), b"1;").unwrap();
            let big: Vec<u8> = (0..(CHUNK * 2 + 7)).map(|i| (i % 251) as u8).collect();
            std::fs::write(base.join("big.bin"), &big).unwrap();
            mount_dir("files", base.to_str().unwrap()).unwrap();
            assert!(mount_dir("x", base.join("missing").to_str().unwrap()).is_err());
            let r = serve("ray://app/files/", "GET", None, None);
            assert_eq!((r.status, header(&r, "Content-Type")), (200, Some("text/html; charset=utf-8")));
            assert_eq!(serve("ray://app/files", "GET", None, None).status, 200);
            let r = serve("ray://app/files/sub/a.js", "GET", None, None);
            assert_eq!(header(&r, "Content-Type"), Some("text/javascript; charset=utf-8"));
            assert_eq!(serve("ray://app/files/sub/%2e%2e/index.html", "GET", None, None).status, 403);
            assert_eq!(serve("ray://app/files/sub/../index.html", "GET", None, None).status, 403);
            let r = serve("ray://app/files/big.bin", "GET", Some("bytes=100-"), None);
            let Body::File { path, start, len } = r.body else { panic!("file body") };
            assert_eq!((start, len), (100, big.len() as u64 - 100));
            let mut out = Vec::new();
            let mut off = 0;
            loop {
                let c = read_chunk(&path, start, len, off).unwrap();
                if c.is_empty() { break; }
                off += c.len() as u64;
                out.extend_from_slice(&c);
            }
            assert_eq!(out, &big[100..]);
            let _ = std::fs::remove_dir_all(&base);
        }
    }
}

pub fn open_window(id: i64, title: &str, url: &str, width: i64, height: i64) -> Result<(), String> {
    open_window_with(id, title, url, &WindowOptions::simple(width, height))
}

/// Abre una ventana con [`WindowOptions`] (M210). `open_window` es el caso simple.
pub fn open_window_with(id: i64, title: &str, url: &str, opts: &WindowOptions) -> Result<(), String> {
    let (width, height) = (opts.width, opts.height);
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return Err(format!("ui: unsupported window size {width}x{height}"));
    }
    if opts.min_width < 0 || opts.min_height < 0 || opts.min_width > width || opts.min_height > height {
        return Err(format!("ui: unsupported minimum size {}x{} for a {width}x{height} window", opts.min_width, opts.min_height));
    }
    if !opts.titlebar_color.is_empty() && !valid_color(&opts.titlebar_color) {
        return Err(format!("ui: unsupported titlebar color '{}' (expected {})", opts.titlebar_color, crate::color::ACCEPTED));
    }
    if !opts.background.is_empty() && !valid_color(&opts.background) {
        return Err(format!("ui: unsupported background color '{}' (expected {})", opts.background, crate::color::ACCEPTED));
    }
    // M260: tipo de ventana y ventana dueña.
    // M328: `full_content` = el contenido bajo la barra de título (macOS; en Linux/Windows, como
    // `document` hasta que una app lo pida).
    if !matches!(opts.kind.as_str(), "document" | "panel" | "borderless" | "full_content") {
        return Err(format!("ui: unsupported window kind '{}' (document, panel, borderless, full_content)", opts.kind));
    }
    if opts.parent != 0 && !matches!(windows().lock().unwrap().get(&opts.parent), Some(WinState { closed: false, .. })) {
        return Err("ui: the parent is not an open window".to_string());
    }
    if !matches!(opts.place.as_str(), "" | "at" | "cascade") {
        return Err(format!("ui: unsupported window placement '{}' (\"\", at, cascade)", opts.place));
    }
    // #245: `cascade` es `at` con la posición de la ventana anterior más un paso; sin ventana
    // anterior (o si no responde), la de siempre.
    let mut placed = opts.clone();
    // Un color del todo transparente es «sin color»: los backends lo ven como `""`.
    if parse_rgb(&placed.titlebar_color).is_none() {
        placed.titlebar_color.clear();
    }
    if parse_rgb(&placed.background).is_none() {
        placed.background.clear();
    }
    if placed.place == "cascade" {
        let last = LAST_OPENED.load(std::sync::atomic::Ordering::SeqCst);
        match if last != 0 { window_frame(last).ok() } else { None } {
            Some((px, py, _, _)) => {
                placed.place = "at".to_string();
                placed.x = px + CASCADE_STEP;
                placed.y = py + CASCADE_STEP;
            }
            None => placed.place = String::new(),
        }
    }
    let opts = &placed;
    let r = open_placed(id, title, url, opts);
    if r.is_ok() {
        LAST_OPENED.store(id, std::sync::atomic::Ordering::SeqCst);
        // M441 (rayreq #316): el marco con que la ventana nace es la línea base del evento
        // `frame` en TODOS los backends: abrir no es «el usuario la movió».
        if let Ok(f) = window_frame(id) {
            prime_frame(id, f);
        }
    }
    r
}

fn open_placed(id: i64, title: &str, url: &str, opts: &WindowOptions) -> Result<(), String> {
    // ray-surf #551: en modo script el user script que se inyecta es el privado.
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    let desktop = !shell::active() || headless();
    #[cfg(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")))]
    let desktop = true;
    // Los shells de iOS y Android inyectan siempre `window.ray`: abrir ahí «en modo script»
    // dejaría a la página hablar con el programa, justo lo que la opción promete impedir.
    if opts.bridge == "script" && !desktop {
        return Err("ui: bridge = \"script\" is not available in the mobile shells".to_string());
    }
    let armed;
    let opts = if opts.bridge == "script" {
        if page_server::enabled() {
            return Err("ui: RAY_UI_BACKEND=http has no bridge = \"script\" (its pages talk over HTTP)".to_string());
        }
        armed = WindowOptions { user_script: arm_private_bridge(id, &opts.user_script), ..opts.clone() };
        &armed
    } else {
        opts
    };
    let opened = open_registered(id, title, url, opts);
    if opened.is_err() {
        forget_window(id);
        // No llegó a existir: no es una ventana cerrada.
        closed_ids().lock().unwrap().remove(&id);
    }
    opened
}

fn open_registered(id: i64, title: &str, url: &str, opts: &WindowOptions) -> Result<(), String> {
    closed_ids().lock().unwrap().remove(&id);
    // ray-surf #550: una ventana sin página (url "") es un contenedor de vistas: no hay carga
    // que contar ni página a la que hablar, en ningún backend.
    let pageless_window = url.is_empty();
    if pageless_window {
        pageless().lock().unwrap().insert(id);
    }
    let page_events = opts.page_events && !pageless_window;
    let placed_opts;
    let opts = if opts.page_events && pageless_window {
        placed_opts = WindowOptions { page_events: false, ..opts.clone() };
        &placed_opts
    } else {
        opts
    };
    if page_events || !opts.user_script.is_empty() {
        page_setups().lock().unwrap().insert(id, (page_events, opts.user_script.clone()));
    }
    if opts.transparent {
        transparent_ids().lock().unwrap().insert(id);
    }
    // ray-surf #529: antes de abrir, para que el backend ya no inyecte el shim.
    if opts.bridge == "off" {
        bridge_off().lock().unwrap().insert(id);
        if ui_trace() {
            eprintln!("[ui] bridge {id} off");
        }
    }
    let (width, height) = (opts.width, opts.height);
    notify_dev_windowed();
    if headless() {
        start_headless_exit_watchdog();
        if ui_trace() {
            eprintln!("[ui] open {id} {title} {url}");
            if opts.kind != "document" || opts.always_on_top || opts.parent != 0 {
                eprintln!("[ui] window {id} kind {} always_on_top {} parent {}", opts.kind, opts.always_on_top, opts.parent);
            }
            if devtools_enabled() {
                eprintln!("[ui] devtools {id} on");
            }
        }
        // ray-webos #527: con `RAY_UI_BACKEND=http` la página de la ventana se sirve por HTTP.
        // Antes de registrar la ventana: si el servidor no arranca, no queda ninguna fila.
        if page_server::enabled() {
            page_server::open(id, url)?;
        }
        let (fx, fy) = if opts.place == "at" { (opts.x, opts.y) } else { (0, 0) };
        windows().lock().unwrap().insert(
            id,
            WinState { win: Win::Headless { frame: (fx, fy, width, height) }, closed: false, intercept_close: false },
        );
        if ui_trace() && opts.place == "at" {
            eprintln!("[ui] window {id} at {fx},{fy}");
        }
        // M252 (ray-sublime #76): la ventana recién abierta pasa a ser la clave headless, pero
        // NO emite `focused`: abrir no produce eventos en headless (las pruebas del aparcado
        // cuentan con una cola en silencio tras `open`); `focus(h)` sí lo emite.
        headless_key_window().store(id, std::sync::atomic::Ordering::SeqCst);
        // ray-surf #528: con `page_events`, la carga de apertura como la contaría un backend
        // real (sin título: no hay página). La ventana lo pidió, así que abrir sí deja eventos.
        if ui_trace() && !opts.user_script.is_empty() {
            eprintln!("[ui] user script {id} {} bytes", opts.user_script.len());
        }
        if ui_trace() && (opts.transparent || opts.corner_radius > 0) {
            eprintln!("[ui] shape {id} transparent {} radius {} corners {}", opts.transparent, opts.corner_radius, if opts.corners.is_empty() { "all" } else { opts.corners.as_str() });
        }
        if opts.page_events {
            push_event("load", id, "start");
            push_event("navigation", id, url);
            push_event("load", id, "finish");
        }
        // M152: el inyector de MENSAJES para pruebas (precedente RAY_UI_PICK): con la
        // variable seteada y no vacía, cada ventana headless "recibe" ese window.ray.send
        // al abrir — la batería de 3 motores asevera el kind "message" byte-idéntico.
        if let Ok(msg) = std::env::var("RAY_UI_MSG")
            && !msg.is_empty()
        {
            push_page_message(id, &msg);
        }
        headless_inject_open_once();
        return Ok(());
    }
    // §80b: modo SHELL (iOS; o `ui-shell` en pruebas) — el shell registró sus handlers ANTES
    // de ray_start: la "ventana" es su webview; aquí solo viaja (title, url). Sin gate: el
    // hilo principal es del shell (UIApplicationMain), no nuestro.
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() {
        // M323 (findings #97): un shell generado con raylang < 1.27.17 cargaría `ray://app/…`
        // como una URL cualquiera y fallaría en silencio — mejor decirlo aquí, con el remedio.
        if url.starts_with("ray://") && !shell::has_capability(shell::CAP_SCHEME) {
            return Err("ui: this app shell was generated with raylang < 1.27.17 and does not serve ray://app: regenerate it with `ray bundle --ios` / `--android`".to_string());
        }
        // El shell solo lee `#rrggbb`: el color CSS viaja ya convertido.
        shell::set_open_background(&opaque_hex(&opts.background));
        shell::open(title, url);
        shell::set_open_background("");
        windows().lock().unwrap().insert(id, WinState { win: Win::Shell, closed: false, intercept_close: false });
        return Ok(());
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        Err("ui: no shell handler (run inside the generated app shell)".to_string())
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        let mw = mac::open_window(id, title, url, opts.clone())?;
        windows().lock().unwrap().insert(id, WinState { win: mw, closed: false, intercept_close: false });
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        let gw = gtk::open_window(id, title, url, opts.clone())?;
        windows().lock().unwrap().insert(id, WinState { win: gw, closed: false, intercept_close: false });
        Ok(())
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        let ww = win::open_window(id, title, url, opts.clone())?;
        windows().lock().unwrap().insert(id, WinState { win: ww, closed: false, intercept_close: false });
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "ios", target_os = "android", windows)))]
    {
        let _ = (title, url, opts);
        Err("ui: no backend for this platform (macOS/Linux/Windows; RAY_UI_BACKEND=headless works anywhere)"
            .to_string())
    }
}

/// Ejecuta JavaScript en la página de la ventana, SIN esperar el resultado (v1: el
/// completionHandler es nil — el eval con retorno exige el ABI de blocks y queda para v2).
/// M309 (findings #38): los shells iOS/Android entregan los mensajes de la página con `window = 0`
/// (no conocen el handle del programa), y `ui.reply(0, …)`/`eval_js(0, …)` buscaba la ventana 0:
/// «not an open window», y la Promise de `window.ray.request` nunca resolvía. `0` es «la ventana
/// del shell»: la única `Win::Shell` abierta. Revisión 1.27.120: vale también para lo que el
/// programa suele llamar con `e.window` al atender un evento en el teléfono (`popup_menu_at`,
/// `share`, `tab_bar`, `nav_bar`).
#[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
fn shell_window_alias(id: i64) -> i64 {
    if id != 0 {
        return id;
    }
    let map = windows().lock().unwrap();
    map.iter()
        .filter(|(_, w)| !w.closed && matches!(w.win, Win::Shell))
        .map(|(k, _)| *k)
        .min()
        .unwrap_or(0)
}
#[cfg(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")))]
fn shell_window_alias(id: i64) -> i64 {
    id
}

/// El JavaScript de un `eval_js` tal como sale en la traza: sin la clave del modo script
/// (`<key>` en su lugar). Es un secreto, y la traza acaba en logs; además cambia en cada
/// ejecución, y así una prueba puede aseverar la línea entera.
fn traced_js(id: i64, js: &str) -> std::borrow::Cow<'_, str> {
    match bridge_key(id) {
        Some(key) => js.replace(&key, "<key>").into(),
        None => js.into(),
    }
}

pub fn eval_js(id: i64, js: &str) -> Result<(), String> {
    eval_js_in(id, js, false)
}

/// `eval_js` en el mundo de la página o, con `script_world`, en el mundo aislado del modo
/// script (solo macOS lo distingue; solo `reply` lo pide).
fn eval_js_in(id: i64, js: &str, script_world: bool) -> Result<(), String> {
    let _ = script_world;
    let id = shell_window_alias(id);
    // Su webview existe pero no se enseña: lo que cargara no se vería.
    if pageless().lock().unwrap().contains(&id) {
        return Err("ui: this window has no page (it was opened with an empty url)".to_string());
    }
    let map = windows().lock().unwrap();
    match map.get(&id) {
        None => Err("ui: not an open window".to_string()),
        Some(w) => match &w.win {
            Win::Headless { .. } => {
                // M217 (ray-sublime #8): con RAY_UI_TRACE=1, cada eval_js (y por tanto cada
                // `ui.reply`) queda en stderr — un test de CI puede afirmar QUÉ contestó la app.
                if ui_trace() {
                    eprintln!("[ui] eval {id} {}", traced_js(id, js));
                }
                // ray-webos #527: con `RAY_UI_BACKEND=http`, a la página que el navegador tiene abierta.
                drop(map);
                page_server::eval(id, js);
                Ok(())
            }
            // ray-surf #550: la página de una vista.
            Win::View { has_page: false, .. } => Err("ui: this view has no page".to_string()),
            Win::View { .. } => {
                #[cfg(target_os = "macos")]
                let native = match &w.win {
                    Win::View { mac, .. } => *mac,
                    _ => None,
                };
                #[cfg(target_os = "linux")]
                let native_gtk = match &w.win {
                    Win::View { gtk, .. } => gtk.clone(),
                    _ => None,
                };
                #[cfg(windows)]
                let native_win = match &w.win {
                    Win::View { win, .. } => win.clone(),
                    _ => None,
                };
                drop(map);
                if ui_trace() {
                    eprintln!("[ui] eval {id} {}", traced_js(id, js));
                }
                // En Windows la vista es una ventana hija con su propio contexto.
                #[cfg(windows)]
                if let Some(h) = native_win {
                    win::eval_js(h.hwnd, h.alive, js);
                }
                #[cfg(target_os = "macos")]
                if let Some(h) = native {
                    mac::view_eval_js(h, js, script_world);
                }
                // En GTK el widget de una vista con página ES su webview; `alive` es la señal
                // de la VISTA (la apagan su cierre y la destrucción de su ventana).
                #[cfg(target_os = "linux")]
                if let Some(h) = native_gtk {
                    gtk::eval_js(h.widget, h.alive, js);
                }
                Ok(())
            }
            #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
            Win::Shell => {
                drop(map);
                shell::eval(js);
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Win::Mac { webview, .. } => {
                let wv = *webview;
                drop(map);
                mac::eval_js(wv, js, script_world);
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Win::Gtk { webview, alive, .. } => {
                let wv = *webview;
                let alive = alive.clone();
                drop(map);
                gtk::eval_js(wv, alive, js);
                Ok(())
            }
            #[cfg(windows)]
            Win::Windows { hwnd, alive } => {
                let hwnd = *hwnd;
                let alive = alive.clone();
                drop(map);
                win::eval_js(hwnd, alive, js);
                Ok(())
            }
        },
    }
}

/// Cierra la ventana `id` (idempotente; el evento `closed` se emite si no se había emitido).
/// SIEMPRE asíncrono hacia el hilo principal: lo llama el `Drop` del handle, que puede correr
/// en cualquier hilo — y con la app sin arrancar un despacho síncrono jamás volvería.
/// M229 (ray-sublime #65): trae al frente y da el foco a una ventana ya abierta: `makeKeyAndOrderFront`
/// y activar la app en macOS, `gtk_window_present` en GTK, restaurar y `SetForegroundWindow` en Windows.
/// `window.focus()` por `eval_js` no levanta la ventana NATIVA (solo el foco del documento).
/// M257: ¿debe interceptarse el cierre de `id` pedido por el USUARIO? Si la ventana tiene
/// `intercept_close`, emite `("close_requested", id, "")` y devuelve `true` (el backend NO
/// cierra); si no, `false` (cierre normal → `closed`). Lo llaman `windowShouldClose:` (macOS),
/// `delete-event` (GTK) y `WM_CLOSE` (Windows).
fn close_requested(id: i64) -> bool {
    let intercept = matches!(windows().lock().unwrap().get(&id), Some(WinState { intercept_close: true, closed: false, .. }));
    if intercept {
        push_event("close_requested", id, "");
    }
    intercept
}

/// M257: ¿debe interceptarse la salida de la app pedida por el usuario (⌘Q / Quit del menú de la
/// app en macOS)? Con `intercept_quit` activo emite `("quit_requested", 0, "")` y devuelve
/// `true` (la app sigue viva; el programa decide: cerrar ventanas y retornar de `main`).
static INTERCEPT_QUIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn quit_requested() -> bool {
    let intercept = INTERCEPT_QUIT.load(std::sync::atomic::Ordering::SeqCst);
    if intercept {
        push_event("quit_requested", 0, "");
    }
    intercept
}

/// M370b (ray-sublime #120): el mensaje con el que `single_instance` dice «ya hay otra
/// instancia; le pasé tus argumentos». std/ui lo convierte en `Ok(false)`.
pub const SINGLE_INSTANCE_SECONDARY: &str = "ui: another instance is already running and received this launch's arguments";

/// M370b: la instancia única de la app. `arg` = `<id de la app>\n<arg1>\n<arg2>…` (el id de
/// `[app] id`, o vacío → el nombre del ejecutable). La PRIMERA instancia abre un socket local
/// con ese nombre (Unix: `$XDG_RUNTIME_DIR/ray-<id>.sock` o `$TMPDIR/ray-<id>-<uid>.sock`;
/// Windows: TCP en 127.0.0.1 con el puerto y un token en `%LOCALAPPDATA%\ray\<id>.instance`),
/// atiende en un hilo (cada línea recibida = un evento `("open", 0, ruta)`) y encola sus
/// PROPIOS argumentos como eventos `"open"` — así el programa tiene un solo camino para «abre
/// esto», llegue por `argv` (Linux/Windows, binario suelto) o por el sistema (macOS). Una
/// instancia POSTERIOR se conecta, envía sus argumentos (las rutas relativas que existen se
/// vuelven absolutas: su cwd no es el de la primera) y devuelve `Err(SINGLE_INSTANCE_SECONDARY)`.
/// Un socket huérfano (la primera murió) se detecta porque nadie contesta y se reemplaza.
fn single_instance(arg: &str) -> Result<(), String> {
    let mut lines = arg.split('\n');
    let id = lines.next().unwrap_or("").trim();
    let id = if id.is_empty() {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "ray-app".to_string())
    } else {
        id.to_string()
    };
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect();
    let args: Vec<String> = lines.filter(|l| !l.is_empty()).map(absolutize).collect();
    match single_instance_connect(&safe) {
        Some(mut stream) => {
            use std::io::Write;
            let payload = args.join("\n");
            let _ = stream.write_all(payload.as_bytes());
            let _ = stream.flush();
            if ui_trace() {
                eprintln!("[ui] single instance: forwarded {} argument(s) to the running instance", args.len());
            }
            Err(SINGLE_INSTANCE_SECONDARY.to_string())
        }
        None => {
            single_instance_listen(&safe)?;
            if ui_trace() {
                eprintln!("[ui] single instance: primary ({safe})");
            }
            for a in &args {
                push_event("open", 0, a);
            }
            Ok(())
        }
    }
}

/// Una ruta relativa que EXISTE, hecha absoluta contra el cwd; lo demás viaja tal cual.
fn absolutize(a: &str) -> String {
    let p = std::path::Path::new(a);
    if p.is_absolute() || !p.exists() {
        return a.to_string();
    }
    match std::env::current_dir() {
        Ok(cwd) => {
            let joined = cwd.join(p);
            joined.canonicalize().unwrap_or(joined).to_string_lossy().into_owned()
        }
        Err(_) => a.to_string(),
    }
}

/// Reparte las líneas recibidas por una conexión como eventos "open".
fn single_instance_serve(mut stream: impl std::io::Read) {
    let mut buf = String::new();
    if stream.read_to_string(&mut buf).is_ok() {
        for line in buf.split('\n').filter(|l| !l.is_empty()) {
            push_event("open", 0, line);
        }
    }
}

#[cfg(unix)]
fn single_instance_path(id: &str) -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return std::path::PathBuf::from(dir).join(format!("ray-{id}.sock"));
    }
    // SAFETY: `getuid` no tiene precondiciones.
    let uid = unsafe { getuid() };
    std::env::temp_dir().join(format!("ray-{id}-{uid}.sock"))
}

#[cfg(unix)]
unsafe extern "C" {
    fn getuid() -> u32;
}

#[cfg(unix)]
fn single_instance_connect(id: &str) -> Option<std::os::unix::net::UnixStream> {
    let path = single_instance_path(id);
    match std::os::unix::net::UnixStream::connect(&path) {
        Ok(s) => Some(s),
        Err(_) => {
            // Nadie contesta: un socket huérfano (o ninguno). La primera instancia lo creará.
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

#[cfg(unix)]
fn single_instance_listen(id: &str) -> Result<(), String> {
    let path = single_instance_path(id);
    let listener = std::os::unix::net::UnixListener::bind(&path)
        .map_err(|e| format!("ui: single_instance could not listen on '{}': {e}", path.display()))?;
    std::thread::Builder::new()
        .name("ray-single-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                single_instance_serve(stream);
            }
        })
        .map_err(|e| format!("ui: single_instance could not start its thread: {e}"))?;
    Ok(())
}

#[cfg(windows)]
fn single_instance_file(id: &str) -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("ray").join(format!("{id}.instance"))
}

#[cfg(windows)]
fn single_instance_connect(id: &str) -> Option<std::net::TcpStream> {
    let file = single_instance_file(id);
    let text = std::fs::read_to_string(&file).ok()?;
    let mut it = text.lines();
    let port: u16 = it.next()?.trim().parse().ok()?;
    let token = it.next()?.trim().to_string();
    let mut s = std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), std::time::Duration::from_millis(500)).ok()?;
    use std::io::Write;
    // La primera línea es el token del archivo: otro proceso en ese puerto no nos confunde.
    s.write_all(format!("{token}\n").as_bytes()).ok()?;
    Some(s)
}

#[cfg(windows)]
fn single_instance_listen(id: &str) -> Result<(), String> {
    let file = single_instance_file(id);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| format!("ui: single_instance could not listen: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = format!("{:x}{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    std::fs::write(&file, format!("{port}\n{token}\n")).map_err(|e| format!("ui: single_instance could not write '{}': {e}", file.display()))?;
    std::thread::Builder::new()
        .name("ray-single-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut buf = String::new();
                let mut stream = stream;
                if std::io::Read::read_to_string(&mut stream, &mut buf).is_ok()
                    && let Some((first, rest)) = buf.split_once('\n')
                    && first.trim() == token
                {
                    single_instance_serve(rest.as_bytes());
                }
            }
        })
        .map_err(|e| format!("ui: single_instance could not start its thread: {e}"))?;
    Ok(())
}

/// M403: `media_now_playing` (`arg` = `título\nartista\nálbum\nduración_ms\nposición_ms\n0|1\ncarátula_base64`),
/// `media_clear` y `media_controls` (`arg` = órdenes separadas por coma). Lo publica
/// `crate::media` (MediaPlayer en macOS/iOS); el resto de plataformas, `Err`.
fn media_op(op: &str, arg: &str) -> Result<(), String> {
    // macOS: MediaPlayer trabaja en la cola principal, que solo drena el run loop de NSApp.
    #[cfg(target_os = "macos")]
    ensure_app()?;
    // Android (M404): lo hace el shell (MediaSession + notificación MediaStyle) vía RayBridge.onMedia;
    // los argumentos se validan aquí antes de cruzar a Java.
    #[cfg(target_os = "android")]
    {
        match op {
            "media_now_playing" => {
                parse_now_playing(arg)?;
            }
            "media_controls" => {
                parse_media_controls(arg)?;
            }
            _ => {}
        }
        return if android::media(op, arg) {
            Ok(())
        } else {
            Err("media: this Android shell predates std/media; regenerate it with `ray bundle --android`".to_string())
        };
    }
    #[allow(unreachable_code)]
    match op {
        "media_now_playing" => crate::media::now_playing(parse_now_playing(arg)?),
        "media_clear" => crate::media::clear(),
        _ => crate::media::controls(parse_media_controls(arg)?),
    }
}

/// Los campos de `media.now_playing` tal como los serializa `std/media` (una línea por campo).
fn parse_now_playing(arg: &str) -> Result<crate::media::NowPlaying, String> {
    let mut it = arg.split('\n');
    let title = it.next().unwrap_or("").to_string();
    let artist = it.next().unwrap_or("").to_string();
    let album = it.next().unwrap_or("").to_string();
    let num = |s: Option<&str>, what: &str| -> Result<i64, String> {
        s.unwrap_or("0").trim().parse::<i64>().map_err(|_| format!("media: {what} must be an integer number of milliseconds, not '{}'", s.unwrap_or("")))
    };
    let duration_ms = num(it.next(), "duration_ms")?;
    let position_ms = num(it.next(), "position_ms")?;
    let playing = it.next().unwrap_or("0").trim() == "1";
    let artwork = match it.next().unwrap_or("") {
        "" => Vec::new(),
        b64 => crate::b64::decode(b64, false).map_err(|e| format!("media: artwork is not valid base64 ({e})"))?,
    };
    if title.trim().is_empty() {
        return Err("media: now_playing needs a title".to_string());
    }
    Ok(crate::media::NowPlaying { title, artist, album, duration_ms, position_ms, playing, artwork })
}

/// Las órdenes de `media.controls`, validadas contra las que existen.
fn parse_media_controls(arg: &str) -> Result<Vec<String>, String> {
    let cmds: Vec<String> = arg.split(',').map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect();
    if let Some(bad) = cmds.iter().find(|c| !crate::media::COMMAND_NAMES.contains(&c.as_str())) {
        return Err(format!("media: unknown command '{bad}' (play, pause, toggle, next, previous, stop, seek)"));
    }
    Ok(cmds)
}

/// M371: operaciones de APP (sin ventana): `notify` (`arg` = `título\ncuerpo\ntag\nsonido`),
/// `badge` (`arg` = el texto del Dock / barra de tareas; vacío = quitar) y `request_attention`.
/// Una notificación pulsada emite `("notification", 0, tag)`. Headless: traza `RAY_UI_TRACE`.
/// macOS: UNUserNotificationCenter en un `.app` (pide autorización la primera vez) o
/// NSUserNotificationCenter en un binario suelto; `NSDockTile`; `requestUserAttention:`. Linux:
/// `notify-send` (libnotify) con la acción por defecto como clic; el badge no existe en
/// freedesktop (no-op); la atención es `gtk_window_set_urgency_hint` sobre la última ventana.
fn app_op(op: &str, arg: &str) -> Result<(), String> {
    if headless() {
        if ui_trace() {
            match op {
                "notify" => {
                    let mut it = arg.split('\n');
                    let title = it.next().unwrap_or("");
                    let body = it.next().unwrap_or("");
                    let tag = it.next().unwrap_or("");
                    eprintln!("[ui] notify {title:?} {body:?} tag={tag:?}");
                }
                "badge" => eprintln!("[ui] badge {arg:?}"),
                "media_now_playing" => {
                    let np = parse_now_playing(arg)?;
                    eprintln!(
                        "[ui] media now playing {:?} by {:?} on {:?} {}/{} ms playing={} artwork={} B",
                        np.title, np.artist, np.album, np.position_ms, np.duration_ms, np.playing, np.artwork.len()
                    );
                }
                "media_clear" => eprintln!("[ui] media clear"),
                "media_controls" => eprintln!("[ui] media controls {arg:?}"),
                _ => eprintln!("[ui] request attention"),
            }
        }
        // El inyector de pruebas: RAY_UI_NOTIFY_CLICK=1 → la notificación "se pulsa" al emitirse.
        if op == "notify" && std::env::var("RAY_UI_NOTIFY_CLICK").map(|v| v == "1").unwrap_or(false) {
            let tag = arg.split('\n').nth(2).unwrap_or("");
            push_event("notification", 0, tag);
        }
        // M403: la validación de los argumentos corre también en headless (CI sin MediaPlayer).
        if op == "media_now_playing" {
            parse_now_playing(arg)?;
        }
        if op == "media_controls" {
            let cmds = parse_media_controls(arg)?;
            // Inyector: RAY_UI_MEDIA=play,seek:1500 → esas órdenes «llegan» al declarar los controles
            // (solo las declaradas; las demás el sistema no las entregaría).
            if let Ok(list) = std::env::var("RAY_UI_MEDIA") {
                for tag in list.split(',').filter(|t| !t.is_empty()) {
                    let name = tag.split(':').next().unwrap_or(tag);
                    if cmds.iter().any(|c| c == name) {
                        push_media_event(tag);
                    }
                }
            }
        }
        return Ok(());
    }
    // M403: Now Playing y controles del sistema — antes del shell móvil (en iOS SÍ existen).
    if op.starts_with("media_") {
        return media_op(op, arg);
    }
    // M442: en los shells móviles `ui.notify`/`ui.badge` son `std/notify` (UNUserNotificationCenter
    // en iOS, RayNotify.java en Android); la atención no existe en un teléfono.
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() {
        return match op {
            "notify" => {
                let mut it = arg.split('\n');
                let title = it.next().unwrap_or("");
                let body = it.next().unwrap_or("");
                let tag = it.next().unwrap_or("");
                let sound = it.next().unwrap_or("0") == "1";
                crate::notify::show_now(crate::notify::legacy_note(title, body, tag, sound))
            }
            "badge" => crate::notify::op("notify_badge", if arg.trim().is_empty() { "0" } else { arg.trim() }).map(|_| ()),
            _ => Err("ui: request_attention is not available on mobile".to_string()),
        };
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        let mut it = arg.split('\n');
        return match op {
            "notify" => {
                let title = it.next().unwrap_or("").to_string();
                let body = it.next().unwrap_or("").to_string();
                let tag = it.next().unwrap_or("").to_string();
                let sound = it.next().unwrap_or("0") == "1";
                // M442: dentro de un `.app` el centro moderno lo lleva `notify` (un solo estado de
                // autorización para `ui.notify` y `std/notify`); fuera, el camino clásico de M371.
                if mac::bundled() {
                    crate::notify::show_now(crate::notify::legacy_note(&title, &body, &tag, sound))
                } else {
                    mac::notify(title, body, tag, sound)
                }
            }
            "badge" => mac::set_badge(arg.to_string()),
            _ => mac::request_attention(),
        };
    }
    #[cfg(target_os = "linux")]
    {
        let mut it = arg.split('\n');
        return match op {
            "notify" => {
                let title = it.next().unwrap_or("").to_string();
                let body = it.next().unwrap_or("").to_string();
                let tag = it.next().unwrap_or("").to_string();
                gtk::notify(title, body, tag)
            }
            "badge" => {
                if ui_trace() {
                    eprintln!("[ui] badge {arg:?} (no badge on this desktop; ignored)");
                }
                Ok(())
            }
            _ => gtk::request_attention(),
        };
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = arg;
        Err(format!("ui: '{op}' is not available on this platform yet"))
    }
}

/// M257 (ray-sublime): operaciones sobre una ventana ABIERTA por nombre — una sola primitiva
/// (`__ui_window(h, op, arg)`) para lo pequeño y frecuente:
/// - `set_title` (`arg` = título): `setTitle:` / `gtk_window_set_title` / `SetWindowTextW`.
/// - `set_edited` (`arg` = "1"/"0"): el punto de "documento modificado" del botón de cerrar de
///   macOS (`setDocumentEdited:`); Linux y Windows no lo tienen y lo ignoran.
/// - `intercept_close` (`arg` = "1"/"0"): el cierre del usuario pasa a emitir `close_requested`
///   (ver `close_requested`); `close(h)` sigue cerrando.
/// - `intercept_quit` (`arg` = "1"/"0"; `id` se ignora): ⌘Q emite `quit_requested` en vez de
///   terminar (macOS; Linux y Windows no tienen salida de app aparte de cerrar ventanas).
///
/// Headless: `Ok` + traza `RAY_UI_TRACE`. `Err` con ventana desconocida/cerrada u op desconocida.
/// ray-daw #453: documentos recientes de la app (`ui.note_recent` / `recent_documents` /
/// `clear_recent`). `arg` es `"<id de la app>\n<ruta>"` (la ruta solo en `recent_note`); la
/// respuesta de `recent_list` son las rutas, una por línea, la más reciente primero.
///
/// macOS: la lista ES la del sistema (`NSDocumentController`: el menú del Dock, «Ítems
/// recientes» y Finder la muestran, y el sistema decide cuántos guarda). Linux y Windows no
/// tienen una lista por app que se pueda leer de vuelta: el runtime guarda la suya
/// ([`recent_store`], hasta [`RECENT_MAX`]) y además AVISA al sistema (`GtkRecentManager`,
/// `SHAddToRecentDocs`) para que el documento salga en sus recientes. Headless: en memoria.
pub fn recent_op(op: &str, arg: &str) -> Result<String, String> {
    let (id, path) = arg.split_once('\n').unwrap_or((arg, ""));
    let path = if op == "recent_note" {
        if path.is_empty() {
            return Err("ui: note_recent needs a path".to_string());
        }
        std::path::absolute(path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string())
    } else {
        String::new()
    };
    if !matches!(op, "recent_note" | "recent_list" | "recent_clear") {
        return Err(format!("ui: unknown op '{op}'"));
    }
    if headless() {
        static LIST: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let mut list = LIST.lock().unwrap();
        if ui_trace() {
            eprintln!("{}", format!("[ui] {} {path}", op.replace('_', " ")).trim_end());
        }
        return Ok(match op {
            "recent_note" => {
                recent_push(&mut list, path);
                String::new()
            }
            "recent_clear" => {
                list.clear();
                String::new()
            }
            _ => list.join("\n"),
        });
    }
    #[cfg(target_os = "macos")]
    {
        let _ = id;
        ensure_app()?;
        mac::recent_op(op, &path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let store = recent_store(id);
        let mut list: Vec<String> = std::fs::read_to_string(&store).map(|t| t.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()).unwrap_or_default();
        match op {
            "recent_list" => return Ok(list.join("\n")),
            "recent_clear" => list.clear(),
            _ => {
                recent_push(&mut list, path.clone());
                // El aviso al sistema es de cortesía: si falla, la lista propia ya lo tiene.
                #[cfg(target_os = "linux")]
                gtk::recent_note(&path);
                #[cfg(windows)]
                win::recent_note(&path);
            }
        }
        if let Some(dir) = store.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&store, list.join("\n")).map_err(|e| format!("ui: could not save the recent documents ({}): {e}", store.display()))?;
        Ok(String::new())
    }
}

/// Cuántos documentos recientes guarda la lista propia (Linux, Windows y headless).
const RECENT_MAX: usize = 10;

/// `path` pasa a ser el más reciente (sin repetirse) y la lista se recorta a [`RECENT_MAX`].
fn recent_push(list: &mut Vec<String>, path: String) {
    list.retain(|p| *p != path);
    list.insert(0, path);
    list.truncate(RECENT_MAX);
}

/// Dónde vive la lista propia: `%LOCALAPPDATA%\<id>\recent-documents.txt` en Windows y
/// `$XDG_STATE_HOME/<id>/recent-documents` (o `~/.local/state/…`) en los demás. Sin id (un
/// programa sin `[app] id`), el nombre del ejecutable.
#[cfg(not(target_os = "macos"))]
fn recent_store(id: &str) -> std::path::PathBuf {
    let name: String = if id.is_empty() {
        std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or_else(|| "ray".to_string())
    } else {
        id.to_string()
    };
    // El id viene de `ray.toml`: nunca debe poder salirse del directorio de la app.
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join(name).join("recent-documents.txt")
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/state")))
            .unwrap_or_else(std::env::temp_dir);
        base.join(name).join("recent-documents")
    }
}

/// Un destino de la barra de pestañas nativa (ray-elements #519), ya decodificado.
#[derive(Debug, Clone, PartialEq)]
pub struct TabItemSpec {
    pub tag: String,
    pub title: String,
    pub icon: String,
    pub badge: String,
    pub enabled: bool,
}

/// El máximo de pestañas: con más, UIKit las agrupa tras una «More» que lleva a una pantalla
/// suya, y Material 3 no admite más de cinco destinos.
const MAX_TABS: usize = 5;

/// `std/ui` manda la barra como texto: la primera línea es el tag seleccionado y cada una de las
/// siguientes un destino, `tag\ttitle\ticon\tbadge\tenabled` (tag e icono escapados como en los
/// menús, con `\n` por un salto de línea). Sin destinos, la barra se quita.
fn decode_tabs(arg: &str) -> Result<(String, Vec<TabItemSpec>), String> {
    let mut lines = arg.split('\n');
    let mut selected = unescape_field(lines.next().unwrap_or(""));
    let mut items: Vec<TabItemSpec> = Vec::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let mut p = line.split('\t');
        let item = TabItemSpec {
            tag: unescape_field(p.next().unwrap_or("")),
            title: p.next().unwrap_or("").to_string(),
            icon: unescape_field(p.next().unwrap_or("")),
            badge: p.next().unwrap_or("").to_string(),
            enabled: p.next().unwrap_or("1") != "0",
        };
        if item.tag.is_empty() {
            return Err("ui: a tab needs a tag".to_string());
        }
        wire_tag_check(&item.tag)?;
        if items.iter().any(|it| it.tag == item.tag) {
            return Err(format!("ui: two tabs share the tag '{}'", item.tag));
        }
        items.push(item);
    }
    if items.len() > MAX_TABS {
        return Err(format!("ui: a tab bar takes up to {MAX_TABS} tabs, not {}", items.len()));
    }
    if items.is_empty() {
        return Ok((String::new(), items));
    }
    if selected.is_empty() {
        selected = items[0].tag.clone();
    } else if !items.iter().any(|it| it.tag == selected) {
        return Err(format!("ui: the selected tab '{selected}' is not one of the tabs"));
    }
    Ok((selected, items))
}

/// Un texto que viaja al shell móvil dentro de un registro: sin los separadores de sección
/// (U+001D), de registro (U+001E) y de campo (U+001F), ni NUL.
#[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
fn wire_clean(s: &str) -> String {
    s.replace(['\u{1d}', '\u{1e}', '\u{1f}', '\0'], "")
}

/// Un tag es identidad: vuelve en el evento tal cual. Si llevara un separador del protocolo
/// del shell, `wire_clean` lo cambiaría después de validarlo (y dos tags distintos podrían
/// acabar iguales): se rechaza.
fn wire_tag_check(tag: &str) -> Result<(), String> {
    if tag.contains(['\u{1d}', '\u{1e}', '\u{1f}', '\0']) {
        return Err("ui: a tag cannot contain the control characters U+0000 or U+001D to U+001F".to_string());
    }
    Ok(())
}

/// Las operaciones de ventana que aceptan `0` como «la ventana del shell móvil» (la que traen
/// sus eventos). Lo consultan los dos motores antes de mirar su registro de handles: una sola
/// lista. `popup_menu` también lo acepta, por su propio camino.
pub fn accepts_shell_window(op: &str) -> bool {
    matches!(op, "tab_bar" | "tab_bar_hidden" | "nav_bar" | "nav_bar_hidden" | "nav_bar_remove" | "share" | "accent")
}

/// La barra como la recibe el shell: registros separados por U+001E y campos por U+001F (que se
/// quitan de los textos), el tag seleccionado primero. Vacío = quitar la barra. Así el shell
/// parte el texto sin deshacer escapes.
fn tabs_wire(selected: &str, items: &[TabItemSpec]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let clean = wire_clean;
    let mut out = clean(selected);
    for it in items {
        out.push('\u{1e}');
        out.push_str(&[clean(&it.tag), clean(&it.title), clean(&it.icon), clean(&it.badge), if it.enabled { "1" } else { "0" }.to_string()].join("\u{1f}"));
    }
    out
}

/// ray-elements #519: la barra de pestañas del SISTEMA sobre la página (`ui.tab_bar`,
/// `ui.hide_tab_bar`). El shell la dibuja (iOS: `UITabBarController`) y devuelve la elección
/// como evento `("tab", 0, tag)`; lo que ocupa llega a la página por `env(safe-area-inset-bottom)`.
/// En escritorio no existe: `Err`, y la página muestra la suya. Headless: traza y `Ok`.
fn tab_bar_op(id: i64, op: &str, arg: &str) -> Result<(), String> {
    let id = shell_window_alias(id);
    let wire = if op == "tab_bar" {
        let (selected, items) = decode_tabs(arg)?;
        tabs_wire(&selected, &items)
    } else if arg == "1" {
        "1".to_string()
    } else {
        "0".to_string()
    };
    if windows().lock().unwrap().get(&id).is_none_or(|w| w.closed) {
        return Err("ui: not an open window".to_string());
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] {op} {id} {}", wire.replace('\u{1e}', " | ").replace('\u{1f}', ":"));
        }
        return Ok(());
    }
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() {
        if !shell::has_capability(shell::CAP_TAB_BAR) {
            return Err("ui: this app shell has no native tab bar (iOS: regenerate it with `ray bundle --ios`, raylang 1.27.120 or newer; Android: set `[android] material = true` in ray.toml and regenerate it with `ray bundle --android`)".to_string());
        }
        return shell::request(op, &wire).map(|_| ());
    }
    Err("ui: a native tab bar is unsupported on this platform (iOS and Android only); show your own in the page".to_string())
}

/// pepa #525: `ui.set_accent` — el color de marca en las piezas nativas del shell (iOS: el
/// tinte de la ventana, que siguen la pestaña elegida, los botones de la barra de navegación,
/// y los de las alertas; Android: la pestaña elegida). `""` = el de `[app] accent`, o el del sistema. En escritorio no
/// hay nada que teñir: `Ok` sin efecto, para que la página lo llame sin mirar dónde corre —
/// también con la ventana `0`, que ahí no es ninguna.
/// ray-minutauro #613: abre el diálogo de impresión del sistema para la página de la ventana (o
/// de la vista) `id`. Vuelve en cuanto lo pide: el diálogo es una hoja de la ventana y lo que
/// el usuario haga en él (imprimir, guardar como PDF, cancelar) no llega al programa.
fn print_op(id: i64) -> Result<(), String> {
    let map = windows().lock().unwrap();
    let state = match map.get(&id) {
        Some(state) if !state.closed => state,
        _ => return Err("ui: not an open window".to_string()),
    };
    if matches!(state.win, Win::View { has_page: false, .. }) {
        return Err("ui: this view has no page to print".to_string());
    }
    if matches!(state.win, Win::Headless { .. }) || headless() {
        if ui_trace() {
            eprintln!("[ui] print {id}");
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let webview = match &state.win {
            Win::Mac { webview, .. } => Some(*webview),
            Win::View { mac: Some(handles), .. } => Some(handles.webview),
            _ => None,
        };
        if let Some(webview) = webview {
            drop(map);
            mac::print_page(webview);
            return Ok(());
        }
    }
    // WebKitGTK y WebView2 ya atienden el `window.print()` de la página con el diálogo de
    // impresión del sistema (en WebView2, la vista previa del navegador): se pide por ahí.
    #[cfg(any(target_os = "linux", windows))]
    {
        drop(map);
        return eval_js(id, "window.print()");
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    Err("ui: printing a window's page is not available on this platform yet".to_string())
}

/// ray-sublime #614: qué quitar del menú contextual del webview en Linux y Windows, descrito
/// por (¿es de navegación?, ¿es un separador?): los elementos de navegación (atrás, adelante,
/// detener, recargar) y los separadores que quedan sueltos — al principio, al final o repetidos.
#[cfg(any(target_os = "linux", windows, test))]
fn context_menu_removals(items: &[(bool, bool)]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut last_kept_separator = true; // el principio cuenta como separador
    let mut last_kept = None;
    for (i, (navigation, separator)) in items.iter().enumerate() {
        if *navigation || (*separator && last_kept_separator) {
            out.push(i);
            continue;
        }
        last_kept_separator = *separator;
        last_kept = Some(i);
    }
    if last_kept_separator && let Some(i) = last_kept {
        out.push(i);
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
mod context_menu_removal_tests {
    use super::context_menu_removals;

    const NAV: (bool, bool) = (true, false);
    const SEP: (bool, bool) = (false, true);
    const ITEM: (bool, bool) = (false, false);

    #[test]
    fn navigation_goes_and_no_separator_is_left_dangling() {
        // Página lisa: atrás, adelante, detener, recargar → no queda nada.
        assert_eq!(context_menu_removals(&[NAV, NAV, NAV, NAV]), vec![0, 1, 2, 3]);
        // Con el inspector: navegación, separador, Inspect Element → queda solo el inspector.
        assert_eq!(context_menu_removals(&[NAV, NAV, NAV, SEP, ITEM]), vec![0, 1, 2, 3]);
        // Sobre un enlace no hay navegación: no se toca nada.
        assert_eq!(context_menu_removals(&[ITEM, ITEM, SEP, ITEM]), Vec::<usize>::new());
        // Navegación al final: se va con el separador que la precedía.
        assert_eq!(context_menu_removals(&[ITEM, SEP, NAV]), vec![1, 2]);
        // Navegación en medio: de los dos separadores que quedan juntos, uno.
        assert_eq!(context_menu_removals(&[ITEM, SEP, NAV, SEP, ITEM]), vec![2, 3]);
    }
}

/// ray-sublime #615: los elementos que la app añade al menú contextual PROPIO del webview de
/// cada ventana o vista (el del sistema: Look Up, Translate, Services…), por id.
fn context_items() -> &'static Mutex<HashMap<i64, Vec<MenuItemSpec>>> {
    static ITEMS: OnceLock<Mutex<HashMap<i64, Vec<MenuItemSpec>>>> = OnceLock::new();
    ITEMS.get_or_init(Default::default)
}

/// `ui.context_menu_items` manda sus items por el builtin de `popup_menu`, con esta marca como
/// primer elemento, para no necesitar otro builtin (como `POPUP_AT`).
const CONTEXT_ITEMS: &str = "\u{1}context";

/// ray-sublime #615: fija los elementos que el host añade al final del menú contextual del
/// webview de `id` desde el siguiente clic derecho (vacío = ninguno). La elección llega como el
/// evento `"menu"` de siempre.
fn set_context_items(id: i64, items: &[String]) -> Result<(), String> {
    let decoded = decode_items(items)?;
    let map = windows().lock().unwrap();
    let state = match map.get(&id) {
        Some(state) if !state.closed => state,
        _ => return Err("ui: not an open window".to_string()),
    };
    if matches!(state.win, Win::View { has_page: false, .. }) {
        return Err("ui: this view has no page, so it has no context menu".to_string());
    }
    let table_top = matches!(state.win, Win::Headless { .. }) || headless();
    #[cfg(target_os = "macos")]
    let native = matches!(state.win, Win::Mac { .. } | Win::View { mac: Some(_), .. });
    #[cfg(target_os = "linux")]
    let native = matches!(state.win, Win::Gtk { .. } | Win::View { gtk: Some(_), .. }) && gtk::context_menu_available();
    #[cfg(windows)]
    let native = matches!(state.win, Win::Windows { .. } | Win::View { win: Some(_), .. });
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let native = false;
    drop(map);
    if !table_top && !native {
        return Err("ui: adding items to the webview's own context menu is not available on this platform yet".to_string());
    }
    if table_top {
        headless_menu_tags().lock().unwrap().extend(MenuItemSpec::tags(&decoded));
        if ui_trace() {
            eprintln!("[ui] context menu {id} items {}", decoded.len());
        }
    }
    let mut all = context_items().lock().unwrap();
    if decoded.is_empty() {
        all.remove(&id);
    } else {
        all.insert(id, decoded);
    }
    Ok(())
}

fn accent_op(id: i64, arg: &str) -> Result<(), String> {
    let id = shell_window_alias(id);
    // ray-elements #546: cualquier color CSS; al shell le llega ya como `#rrggbb`.
    let hex = match arg {
        "" => String::new(),
        _ if !valid_color(arg) => {
            return Err(format!("ui: unsupported accent color '{arg}' (expected {}, or \"\" for the app's default)", crate::color::ACCEPTED));
        }
        _ => opaque_hex(arg),
    };
    let arg = hex.as_str();
    // La ventana `0` solo se perdona donde no hay shell: en el teléfono, sin ventana abierta
    // es el mismo `Err` que dan `tab_bar` y `nav_bar`.
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    let phone = shell::active() && !headless();
    #[cfg(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")))]
    let phone = false;
    if (id != 0 || phone) && windows().lock().unwrap().get(&id).is_none_or(|w| w.closed) {
        return Err("ui: not an open window".to_string());
    }
    if ui_trace() {
        eprintln!("[ui] accent {id} {}", if arg.is_empty() { "system" } else { arg });
    }
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if !headless() && shell::active() {
        if !shell::has_capability(shell::CAP_ACCENT) {
            return Err("ui: this app shell cannot set the accent color (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.122 or newer)".to_string());
        }
        return shell::request("accent", arg).map(|_| ());
    }
    Ok(())
}

/// `std/ui` manda lo que se comparte como texto: la primera línea es el número de archivos,
/// luego una ruta por línea y el resto es el texto, tal cual (puede llevar saltos de línea).
fn decode_share(arg: &str) -> Result<(String, Vec<String>), String> {
    let malformed = || "ui: malformed share request".to_string();
    let (count, mut rest) = arg.split_once('\n').ok_or_else(malformed)?;
    let count: usize = count.parse().map_err(|_| malformed())?;
    let mut files = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let (file, tail) = rest.split_once('\n').ok_or_else(malformed)?;
        if file.is_empty() {
            return Err("ui: share: an empty file path".to_string());
        }
        files.push(file.to_string());
        rest = tail;
    }
    if rest.is_empty() && files.is_empty() {
        return Err("ui: share needs a text or a file".to_string());
    }
    Ok((rest.to_string(), files))
}

/// ray-elements #519: `ui.share` — la hoja de compartir del sistema (iOS:
/// `UIActivityViewController`; Android: el selector de `ACTION_SEND`). Devuelve al mostrarse; lo
/// que el usuario haga después no se informa (Android no lo dice). Al shell viaja el texto y
/// luego un registro por archivo (U+001E). En escritorio no existe: `Err`. Headless: traza.
fn share_op(id: i64, arg: &str) -> Result<(), String> {
    let id = shell_window_alias(id);
    let (text, files) = decode_share(arg)?;
    if windows().lock().unwrap().get(&id).is_none_or(|w| w.closed) {
        return Err("ui: not an open window".to_string());
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] share {id} text {text:?} files [{}]", files.join(", "));
        }
        return Ok(());
    }
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() {
        if !shell::has_capability(shell::CAP_SHARE) {
            return Err("ui: this app shell has no share sheet (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.120 or newer)".to_string());
        }
        let clean = |s: &str| s.replace(['\u{1e}', '\0'], "");
        let mut wire = clean(&text);
        for f in &files {
            wire.push('\u{1e}');
            wire.push_str(&clean(f));
        }
        return shell::request("share", &wire).map(|_| ());
    }
    Err("ui: sharing is unsupported on this platform (iOS and Android only)".to_string())
}

pub fn window_op(id: i64, op: &str, arg: &str) -> Result<(), String> {
    // ray-minutauro #613: imprimir vale para una ventana y para una vista con página.
    if op == "print" {
        return print_op(id);
    }
    // ray-surf #550: una vista tiene sus propias órdenes.
    if let Some(done) = view_op(id, op, arg) {
        return done;
    }
    if matches!(op, "view_frame" | "raise" | "lower") {
        return Err("ui: not an open view".to_string());
    }
    let on = arg == "1" || arg == "true";
    if op == "share" {
        return share_op(id, arg);
    }
    if op == "accent" {
        return accent_op(id, arg);
    }
    if matches!(op, "nav_bar" | "nav_bar_hidden" | "nav_bar_remove") {
        return nav_bar_op(id, op, arg);
    }
    if matches!(op, "tab_bar" | "tab_bar_hidden") {
        return tab_bar_op(id, op, arg);
    }
    if op == "single_instance" {
        return single_instance(arg);
    }
    if matches!(op, "notify" | "badge" | "request_attention" | "media_now_playing" | "media_clear" | "media_controls") {
        return app_op(op, arg);
    }
    if op == "rename_menu" {
        let (old, new) = arg.split_once('\n').ok_or_else(|| "ui: rename_menu expects 'old\\nnew'".to_string())?;
        return rename_menu(old, new);
    }
    if op == "set_menu_title" {
        // El título va delante: `std/ui` le quita los saltos de línea, y el tag puede llevarlos.
        let (title, tag) = arg.split_once('\n').ok_or_else(|| "ui: set_menu_title expects 'title\\ntag'".to_string())?;
        return set_menu_title(tag, title);
    }
    if op == "intercept_quit" {
        INTERCEPT_QUIT.store(on, std::sync::atomic::Ordering::SeqCst);
        if ui_trace() {
            eprintln!("[ui] intercept quit {}", if on { "on" } else { "off" });
        }
        return Ok(());
    }
    // M260: operaciones de geometría/estado (`WindowCmd`); `arg` = "w,h" / "x,y" / "1"/"0".
    let pair = || -> Result<(i64, i64), String> {
        let (a, b) = arg.split_once(',').ok_or_else(|| format!("ui: '{op}' expects two integers 'a,b', not '{arg}'"))?;
        match (a.trim().parse::<i64>(), b.trim().parse::<i64>()) {
            (Ok(a), Ok(b)) => Ok((a, b)),
            _ => Err(format!("ui: '{op}' expects two integers 'a,b', not '{arg}'")),
        }
    };
    let cmd: Option<WindowCmd> = match op {
        "fullscreen" => Some(WindowCmd::Fullscreen(on)),
        "always_on_top" => Some(WindowCmd::AlwaysOnTop(on)),
        "set_size" => {
            let (w, h) = pair()?;
            if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) {
                return Err(format!("ui: unsupported window size {w}x{h}"));
            }
            Some(WindowCmd::Size(w, h))
        }
        "set_position" => {
            let (x, y) = pair()?;
            Some(WindowCmd::Position(x, y))
        }
        "center" => Some(WindowCmd::Center),
        "minimize" => Some(WindowCmd::Minimize),
        "visible" => Some(WindowCmd::Visible(on)),
        "maximize" => Some(WindowCmd::Maximize),
        // M441 (rayreq #312): `set_appearance(h, mode)`; con h = 0 llega a `app_appearance`.
        "appearance" => Some(WindowCmd::Appearance(
            Appearance::parse(arg).ok_or_else(|| format!("ui: unknown appearance '{arg}' (system | light | dark)"))?,
        )),
        "set_title" | "set_edited" | "intercept_close" | "accept_drops" => None,
        _ => return Err(format!("ui: unknown window operation '{op}'")),
    };
    let mut map = windows().lock().unwrap();
    let Some(state) = map.get_mut(&id).filter(|w| !w.closed) else {
        return Err("ui: not an open window".to_string());
    };
    if op == "intercept_close" {
        state.intercept_close = on;
        if ui_trace() {
            eprintln!("[ui] intercept close {id} {}", if on { "on" } else { "off" });
        }
        return Ok(());
    }
    // ray-sublime #436: los archivos soltados sobre la ventana llegan como evento `drop`.
    if op == "accept_drops" {
        return match &state.win {
            Win::Headless { .. } => {
                drop(map);
                if ui_trace() {
                    eprintln!("[ui] accept drops {id} {}", if on { "on" } else { "off" });
                }
                // `RAY_UI_DROP=/ruta/a:/ruta/b`: una suelta de prueba en (10, 20), una vez.
                static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if on && !DONE.swap(true, std::sync::atomic::Ordering::SeqCst) && let Ok(list) = std::env::var("RAY_UI_DROP") {
                    let paths: Vec<&str> = list.split(':').filter(|p| !p.is_empty()).collect();
                    if !paths.is_empty() {
                        push_event("drop", id, &format!("10,20\n{}", paths.join("\n")));
                    }
                }
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Win::Mac { webview, .. } => {
                mac::accept_drops(*webview, on);
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Win::Gtk { webview, alive, .. } => {
                let (webview, alive) = (*webview, alive.clone());
                drop(map);
                gtk::accept_drops(id, webview, alive, on)
            }
            #[cfg(windows)]
            Win::Windows { hwnd, alive } => {
                let (hwnd, alive) = (*hwnd, alive.clone());
                drop(map);
                // Aquí las sueltas las entrega un script por el canal de la página, sin firma:
                // en modo script se descartarían todas sin avisar.
                if on && bridge_key(id).is_some() {
                    return Err("ui: accept_drops is not available with bridge = \"script\" on Windows".to_string());
                }
                win::accept_drops(hwnd, alive, on)
            }
            #[allow(unreachable_patterns)]
            _ => Err("ui: accept_drops is not available on this platform".to_string()),
        };
    }
    // M441 (rayreq #316): en headless el marco cambia solo por estas órdenes → el evento `frame`
    // que en el escritorio emite el sistema al soltar el arrastre (tras la traza, abajo).
    let mut frame_after: Option<(i64, i64, i64, i64)> = None;
    if let Win::Headless { frame } = &mut state.win {
        match cmd {
            Some(WindowCmd::Position(x, y)) => {
                frame.0 = x;
                frame.1 = y;
                frame_after = Some(*frame);
            }
            Some(WindowCmd::Size(w, h)) => {
                frame.2 = w;
                frame.3 = h;
                frame_after = Some(*frame);
            }
            _ => {}
        }
    }
    match &state.win {
        // ray-surf #550: las órdenes de una vista las atendió `view_op` al entrar.
        Win::View { .. } => Err(format!("ui: '{op}' works on a window, not on a view")),
        Win::Headless { .. } => {
            if ui_trace() {
                match cmd {
                    Some(c) => eprintln!("[ui] window {id} {c:?}"),
                    None if op == "set_title" => eprintln!("[ui] title {id} {arg}"),
                    None => eprintln!("[ui] edited {id} {on}"),
                }
            }
            drop(map);
            if let Some(f) = frame_after {
                push_frame_event(id, f);
            }
            if let Some(WindowCmd::Fullscreen(full)) = cmd {
                note_fullscreen(id, full);
            }
            Ok(())
        }
        #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
        Win::Shell => {
            // #519: en el shell la única orden de ventana con efecto es la apariencia de las
            // piezas nativas (las barras, los menús y las alertas siguen al sistema si no).
            if let Some(WindowCmd::Appearance(a)) = cmd {
                drop(map);
                shell_appearance(a);
            }
            Ok(())
        }
        #[cfg(target_os = "macos")]
        Win::Mac { window, .. } => {
            let w = *window;
            drop(map);
            match cmd {
                Some(c) => mac::window_command(w, c),
                None if op == "set_title" => mac::set_title_async(w, arg),
                None => mac::set_edited_async(w, on),
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Win::Gtk { window, alive, .. } => {
            let (w, alive) = (*window, alive.clone());
            drop(map);
            match cmd {
                Some(c) => gtk::window_command(w, alive, c),
                None if op == "set_title" => gtk::set_title_async(w, alive, arg),
                None => {}
            }
            Ok(())
        }
        #[cfg(windows)]
        Win::Windows { hwnd, alive } => {
            let (h, alive) = (*hwnd, alive.clone());
            drop(map);
            match cmd {
                Some(c) => win::window_command(h, alive, c),
                None if op == "set_title" => win::set_title_async(h, alive, arg),
                None => {}
            }
            Ok(())
        }
    }
}

/// M260: el handle nativo de la ventana dueña `parent` (0 = ninguna), por backend.
#[allow(dead_code)]
fn parent_native(parent: i64) -> Option<usize> {
    if parent == 0 {
        return None;
    }
    let map = windows().lock().unwrap();
    // ray-surf #550: el handle de una vista (el que llega en los eventos de su página) vale
    // como dueña: la dueña es su ventana.
    let parent = match map.get(&parent) {
        Some(WinState { win: Win::View { parent: window, .. }, closed: false, .. }) => *window,
        _ => parent,
    };
    match map.get(&parent) {
        #[cfg(target_os = "macos")]
        Some(WinState { win: Win::Mac { window, .. }, closed: false, .. }) => Some(*window),
        #[cfg(target_os = "linux")]
        Some(WinState { win: Win::Gtk { window, .. }, closed: false, .. }) => Some(*window),
        #[cfg(windows)]
        Some(WinState { win: Win::Windows { hwnd, .. }, closed: false, .. }) => Some(*hwnd),
        _ => None,
    }
}

/// El diálogo de mensaje como lo recibe el shell móvil: `título·texto·estilo` y luego un
/// registro por botón (campos por U+001F, registros por U+001E).
#[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
fn message_wire(title: &str, text: &str, style: &str, buttons: &[String]) -> String {
    let clean = wire_clean;
    let mut out = [clean(title), clean(text), clean(style)].join("\u{1f}");
    for b in buttons {
        out.push('\u{1e}');
        out.push_str(&clean(b));
    }
    out
}

/// `ui.popup_menu_at` manda el punto como un primer elemento de la lista de items
/// (`\u{1}at\tx\ty`), para no necesitar otro builtin.
const POPUP_AT: &str = "\u{1}at\t";

/// El menú contextual como lo recibe el shell móvil: el punto primero (`x` U+001F `y`) y los
/// items en preorden, separados por U+001E, cada uno
/// `profundidad·clase·tag·título·icono·enabled·checked` con U+001F entre campos; la clase es
/// `i` (item), `s` (separador) o `m` (abre un submenú con los de profundidad mayor que siguen).
#[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
fn popup_wire(point: (i64, i64), items: &[MenuItemSpec]) -> String {
    let mut out = format!("{}\u{1f}{}", point.0, point.1);
    items_wire(items, 0, &mut out);
    out
}

/// Los items de un control nativo, en preorden: cada uno precedido de U+001E, con sus campos
/// `profundidad·clase·tag·título·icono·enabled·checked` (U+001F). Los separadores de registro,
/// de campo y de sección (U+001D) se quitan de los textos.
#[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
fn items_wire(items: &[MenuItemSpec], depth: usize, out: &mut String) {
    let clean = wire_clean;
    for it in items {
        let kind = if it.is_separator() { "s" } else if it.submenu { "m" } else { "i" };
        out.push('\u{1e}');
        out.push_str(&[depth.to_string(), kind.to_string(), clean(&it.tag), clean(&it.label), clean(&it.icon), (it.enabled as u8).to_string(), (it.checked as u8).to_string()].join("\u{1f}"));
        items_wire(&it.children, depth + 1, out);
    }
}

/// La barra de navegación (`ui.nav_bar`), ya decodificada.
#[derive(Debug, Clone)]
pub struct NavBarSpec {
    pub title: String,
    pub large_title: bool,
    pub back: bool,
    /// El texto de ayuda del campo de búsqueda; `None` = sin búsqueda.
    pub search: Option<String>,
    pub leading: Vec<MenuItemSpec>,
    pub trailing: Vec<MenuItemSpec>,
}

/// `std/ui` manda la barra como líneas: el título, `large\tback\tsearch(0/1)`, el texto de la
/// búsqueda, el número de líneas de los botones de la izquierda, y luego los botones (los de la
/// izquierda y, detrás, los de la derecha), codificados como los items de un menú.
fn decode_nav(arg: &str) -> Result<NavBarSpec, String> {
    let malformed = || "ui: malformed nav_bar request".to_string();
    let lines: Vec<&str> = arg.split('\n').collect();
    if lines.len() < 4 {
        return Err(malformed());
    }
    let flags: Vec<&str> = lines[1].split('\t').collect();
    if flags.len() != 3 {
        return Err(malformed());
    }
    let leading_lines: usize = lines[3].parse().map_err(|_| malformed())?;
    let items: Vec<String> = lines[4..].iter().filter(|l| !l.is_empty()).map(|l| l.to_string()).collect();
    if leading_lines > items.len() {
        return Err(malformed());
    }
    let spec = NavBarSpec {
        title: lines[0].to_string(),
        large_title: flags[0] == "1",
        back: flags[1] == "1",
        search: (flags[2] == "1").then(|| lines[2].to_string()),
        leading: decode_items(&items[..leading_lines])?,
        trailing: decode_items(&items[leading_lines..])?,
    };
    let mut role = false;
    let mut tags = Ok(());
    for side in [&spec.leading, &spec.trailing] {
        MenuItemSpec::each(side, &mut |it| role |= it.edit_role().is_some());
        MenuItemSpec::each(side, &mut |it| {
            if tags.is_ok() {
                tags = wire_tag_check(&it.tag);
            }
        });
        // Un botón de la barra es un item o un submenú (botón con menú); un separador suelto no.
        if side.iter().any(|it| it.is_separator()) {
            return Err("ui: a nav bar button cannot be a separator".to_string());
        }
    }
    tags?;
    if role {
        return Err("ui: the role:* items are not available in a nav bar".to_string());
    }
    if spec.leading.len() + spec.trailing.len() > MAX_NAV_BUTTONS {
        return Err(format!("ui: a nav bar takes up to {MAX_NAV_BUTTONS} buttons, not {}", spec.leading.len() + spec.trailing.len()));
    }
    Ok(spec)
}

/// Lo que cabe en una barra de un teléfono junto al título sin que el sistema lo recorte.
const MAX_NAV_BUTTONS: usize = 4;

/// La barra como la recibe el shell: tres secciones separadas por U+001D — la cabecera
/// (`título·large·back·search(0/1)·texto de búsqueda`, U+001F), los botones de la izquierda y
/// los de la derecha (`items_wire`).
#[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
fn nav_wire(spec: &NavBarSpec) -> String {
    let clean = wire_clean;
    let mut out = [clean(&spec.title), (spec.large_title as u8).to_string(), (spec.back as u8).to_string(), (spec.search.is_some() as u8).to_string(), clean(spec.search.as_deref().unwrap_or(""))].join("\u{1f}");
    for side in [&spec.leading, &spec.trailing] {
        out.push('\u{1d}');
        items_wire(side, 0, &mut out);
    }
    out
}

/// ray-elements #519: la barra de navegación del SISTEMA (`ui.nav_bar`, `ui.hide_nav_bar`,
/// `ui.remove_nav_bar`). El shell la dibuja (iOS: `UINavigationBar`; Android: `Toolbar`) y
/// devuelve los toques como eventos: `("nav", 0, tag)` un botón, `("back", 0, "")` el de volver
/// y `("search", 0, texto)` la búsqueda. En escritorio no existe: `Err`. Headless: traza y `Ok`.
fn nav_bar_op(id: i64, op: &str, arg: &str) -> Result<(), String> {
    let id = shell_window_alias(id);
    let wire = match op {
        "nav_bar" => nav_wire(&decode_nav(arg)?),
        "nav_bar_hidden" => if arg == "1" { "1" } else { "0" }.to_string(),
        _ => String::new(),
    };
    if windows().lock().unwrap().get(&id).is_none_or(|w| w.closed) {
        return Err("ui: not an open window".to_string());
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] {op} {id} {}", wire.replace('\u{1d}', " ||").replace('\u{1e}', " | ").replace('\u{1f}', ":"));
        }
        return Ok(());
    }
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() {
        if !shell::has_capability(shell::CAP_NAV_BAR) {
            return Err("ui: this app shell has no native nav bar (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.120 or newer)".to_string());
        }
        return shell::request(op, &wire).map(|_| ());
    }
    Err("ui: a native nav bar is unsupported on this platform (iOS and Android only); show your own in the page".to_string())
}

/// M259 (ray-sublime): menú CONTEXTUAL — los `items` (mismo codificado que `menu`) aparecen en la
/// posición actual del puntero, sobre la ventana `id`. La llamada vuelve en cuanto el menú se
/// muestra; la elección llega como evento `("menu", id, tag)` — los roles estándar (M255) actúan
/// en nativo. El menú vive lo que dura abierto: sus tags se registran mientras (para
/// `set_menu_item`) y se purgan al cerrarse. Patrón típico: la página captura `contextmenu`,
/// manda un `"message"` y el programa responde con `popup_menu`. `Err` con ventana
/// cerrada/desconocida o item inválido. Headless: registra los tags + traza.
pub fn popup_menu(id: i64, items: &[String]) -> Result<(), String> {
    // ray-sublime #615: no abre nada: fija los elementos del menú contextual del webview.
    if items.first().is_some_and(|first| first == CONTEXT_ITEMS) {
        return set_context_items(id, &items[1..]);
    }
    let id = shell_window_alias(id); // 0 = la ventana del shell móvil, como en `eval_js`
    // ray-elements #519: el punto de `popup_menu_at`, en coordenadas de la página.
    let (point, items) = match items.first().and_then(|first| first.strip_prefix(POPUP_AT)) {
        Some(rest) => {
            let (x, y) = rest.split_once('\t').ok_or_else(|| "ui: malformed popup position".to_string())?;
            let parse = |v: &str| v.parse::<i64>().map_err(|_| "ui: malformed popup position".to_string());
            (Some((parse(x)?, parse(y)?)), &items[1..])
        }
        None => (None, items),
    };
    let decoded = decode_items(items)?;
    // ray-surf #550: con el handle de una vista (el que llega en los eventos de su página) el
    // menú sale en su ventana, y el punto, que la página da en SUS coordenadas, se pasa a las
    // de la ventana.
    let (id, point) = match (view_window(id), point) {
        // El punto solo lo usa la traza de headless (los escritorios abren el menú en el
        // ratón): fuera de ahí no merece un viaje al hilo de UI.
        (Ok(window), Some((x, y))) if headless() => {
            let (vx, vy, _, _) = window_frame(id)?;
            (window, Some((x + vx, y + vy)))
        }
        (Ok(window), point @ Some(_)) => (window, point),
        (Ok(window), None) => (window, None),
        (Err(_), point) => (id, point),
    };
    let map = windows().lock().unwrap();
    match map.get(&id) {
        None => Err("ui: not an open window".to_string()),
        Some(WinState { closed: true, .. }) => Err("ui: not an open window".to_string()),
        // Inalcanzable tras resolver la vista a su ventana; el `match` pide el brazo.
        Some(WinState { win: Win::View { .. }, .. }) => Err("ui: not an open window".to_string()),
        Some(WinState { win: Win::Headless { .. }, .. }) => {
            let mut tags = headless_menu_tags().lock().unwrap();
            tags.extend(MenuItemSpec::tags(&decoded));
            if ui_trace() {
                match point {
                    Some((x, y)) => eprintln!("[ui] popup {id} items {} at {x},{y}", decoded.len()),
                    None => eprintln!("[ui] popup {id} items {}", decoded.len()),
                }
                if let Some(labels) = MenuItemSpec::shortcut_labels(&decoded) {
                    eprintln!("[ui] shortcut labels popup {id}: {labels}");
                }
            }
            Ok(())
        }
        #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
        Some(WinState { win: Win::Shell, .. }) => {
            // ray-elements #519: el menú del sistema (iOS: UIMenu; Android: PopupMenu), anclado
            // a un punto de la página — en un teléfono no hay puntero donde abrirlo.
            let Some(point) = point else {
                return Err("ui: on mobile a context menu needs a position: use ui.popup_menu_at(h, x, y, items)".to_string());
            };
            if !shell::has_capability(shell::CAP_POPUP_MENU) {
                return Err("ui: this app shell has no native menus (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.120 or newer)".to_string());
            }
            let mut role = false;
            let mut tags = Ok(());
            MenuItemSpec::each(&decoded, &mut |it| {
                role |= it.edit_role().is_some();
                if tags.is_ok() {
                    tags = wire_tag_check(&it.tag);
                }
            });
            tags?;
            if role {
                return Err("ui: the role:* items are not available in a menu on mobile".to_string());
            }
            drop(map);
            shell::request("popup_menu", &popup_wire(point, &decoded)).map(|_| ())
        }
        #[cfg(target_os = "macos")]
        Some(WinState { win: Win::Mac { .. }, .. }) => {
            drop(map);
            mac::popup_menu(&decoded);
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Some(WinState { win: Win::Gtk { window, alive, .. }, .. }) => {
            let (w, alive) = (*window, alive.clone());
            drop(map);
            gtk::popup_menu(w, alive, id, &decoded);
            Ok(())
        }
        #[cfg(windows)]
        Some(WinState { win: Win::Windows { hwnd, alive }, .. }) => {
            let (h, alive) = (*hwnd, alive.clone());
            drop(map);
            win::popup_menu(h, alive, &decoded);
            Ok(())
        }
    }
}

pub fn focus_window(id: i64) -> Result<(), String> {
    let map = windows().lock().unwrap();
    match map.get(&id) {
        None => Err("ui: not an open window".to_string()),
        Some(WinState { closed: true, .. }) => Err("ui: not an open window".to_string()),
        Some(WinState { win: Win::Headless { .. }, .. }) => {
            if ui_trace() {
                eprintln!("[ui] focus {id}");
            }
            // M252: enfocar hace clave a la ventana y lo notifica, como los backends reales.
            headless_key_window().store(id, std::sync::atomic::Ordering::SeqCst);
            push_event("focused", id, "");
            Ok(())
        }
        #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
        Some(WinState { win: Win::Shell, .. }) => Ok(()),
        // ray-surf #550: el teclado para la vista (su página, si la lleva), en su ventana.
        Some(WinState { win: Win::View { .. }, .. }) => {
            #[cfg(target_os = "macos")]
            let native = match map.get(&id) {
                Some(WinState { win: Win::View { mac, .. }, .. }) => *mac,
                _ => None,
            };
            #[cfg(target_os = "linux")]
            let native_gtk = match map.get(&id) {
                Some(WinState { win: Win::View { gtk, .. }, .. }) => gtk.clone(),
                _ => None,
            };
            #[cfg(windows)]
            let native_win = match map.get(&id) {
                Some(WinState { win: Win::View { win, .. }, .. }) => win.clone(),
                _ => None,
            };
            drop(map);
            if ui_trace() {
                eprintln!("[ui] focus view {id}");
            }
            #[cfg(target_os = "macos")]
            if let Some(h) = native {
                mac::view_command(h, ViewCmd::Focus);
            }
            #[cfg(target_os = "linux")]
            if let Some(h) = native_gtk {
                gtk::view_command(h, ViewCmd::Focus);
            }
            #[cfg(windows)]
            if let Some(h) = native_win {
                win::view_command(h, ViewCmd::Focus);
            }
            // Sin evento: `focused` es «esta VENTANA pasó a ser la activa», y entrar en una
            // vista con el ratón tampoco lo emite.
            Ok(())
        }
        // ray-surf #550: enfocar la ventana devuelve el teclado a SU página (lo tenía una de
        // sus vistas tras `focus(vista)` o un clic en ella). Una ventana sin página no tiene a
        // quién dárselo: solo viene al frente.
        #[cfg(target_os = "macos")]
        Some(WinState { win: Win::Mac { window, webview, .. }, .. }) => {
            let (w, v) = (*window, *webview);
            drop(map);
            mac::focus_window_async(w, if pageless().lock().unwrap().contains(&id) { 0 } else { v });
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Some(WinState { win: Win::Gtk { window, webview, alive }, .. }) => {
            let (w, v, alive) = (*window, *webview, alive.clone());
            drop(map);
            gtk::focus_window_async(w, if pageless().lock().unwrap().contains(&id) { 0 } else { v }, alive);
            Ok(())
        }
        #[cfg(windows)]
        Some(WinState { win: Win::Windows { hwnd, alive }, .. }) => {
            let (h, alive) = (*hwnd, alive.clone());
            drop(map);
            win::focus_window_async(h, alive, !pageless().lock().unwrap().contains(&id));
            Ok(())
        }
    }
}

/// Recarga en caliente: al pedir la parada del programa, las peticiones al shell que esperan
/// al usuario (un `ui.message` en pantalla) fallan en vez de retener al hilo hasta que el
/// proceso se dé por colgado. Sin shell no hace nada.
pub fn cancel_shell_requests() {
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    shell::cancel_pending();
}

/// D1 (hot reload móvil): deja la UI como al arrancar el proceso, para que el SIGUIENTE
/// programa (la librería de desarrollo reinicia en el mismo proceso) empiece limpio: cierra las
/// ventanas de escritorio, olvida las filas del shell móvil y de mesa SIN avisar al shell (su
/// webview sigue en pantalla y el `ui.open` del programa nuevo lo recarga — sin parpadeo; las
/// barras nativas y la apariencia pedida sí se retiran), vacía
/// la cola de eventos (un `closed` del programa viejo no debe llegarle al nuevo) y los menús de
/// mesa. Los montajes (`mount_dir`/`mount_bytes`) se conservan: los declara el programa al
/// arrancar y los re-declara igual.
pub fn reset_for_restart() {
    let ids: Vec<i64> = windows().lock().unwrap().keys().copied().collect();
    for id in ids {
        let is_shell_or_headless = {
            let map = windows().lock().unwrap();
            match map.get(&id) {
                #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
                Some(WinState { win: Win::Shell, .. }) => true,
                Some(WinState { win: Win::Headless { .. }, .. }) => true,
                _ => false,
            }
        };
        if is_shell_or_headless {
            windows().lock().unwrap().remove(&id);
            forget_window(id);
        } else {
            close_window(id);
        }
    }
    // ray-elements #519: las piezas nativas del shell sí se retiran (el webview no): una barra
    // del programa anterior taparía la página del nuevo y le mandaría eventos con sus tags.
    // Con plazo corto: esto corre al reiniciar, y un shell que no contesta no debe pararlo.
    #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
    if shell::active() && !headless() {
        let brief = Some(std::time::Duration::from_secs(2));
        for (cap, op, arg) in [(shell::CAP_TAB_BAR, "tab_bar", ""), (shell::CAP_NAV_BAR, "nav_bar_remove", ""), (shell::CAP_APPEARANCE, "appearance", "system"), (shell::CAP_ACCENT, "accent", "")] {
            if shell::has_capability(cap) {
                let _ = shell::request_within(op, arg, brief);
            }
        }
    }
    {
        let ev = events();
        let mut q = ev.queue.lock().unwrap();
        q.clear();
        drain_pipe(ev.pipe_rd, usize::MAX);
    }
    last_frames().lock().unwrap().clear();
    headless_menu_tags().lock().unwrap().clear();
    headless_menu_titles().lock().unwrap().clear();
    headless_key_window().store(0, std::sync::atomic::Ordering::Relaxed);
}

pub fn close_window(id: i64) {
    // ray-sublime #512: antes de publicar `closed`, que es cuando el programa suele salir.
    #[cfg(target_os = "linux")]
    gtk::arm_exit_closing(id);
    // ray-surf #550: las vistas de una ventana se van con ella, antes que ella.
    for view in views_of(id) {
        close_window(view);
    }
    mark_closed(id);
    let removed = windows().lock().unwrap().remove(&id);
    forget_window(id);
    // Una vista que otra fibra registró entre el recorrido de arriba y el cierre: quedó marcada
    // como cerrada por `mark_closed`; aquí se quita, que si no su fila y lo nativo se quedarían.
    if !matches!(removed, Some(WinState { win: Win::View { .. }, .. })) {
        for view in views_of(id) {
            close_window(view);
        }
    }
    match removed {
        None | Some(WinState { win: Win::Headless { .. }, .. }) => {}
        Some(WinState { win: Win::View { .. }, .. }) => {
            #[cfg(target_os = "macos")]
            if let Some(WinState { win: Win::View { mac: Some(h), .. }, .. }) = removed {
                mac::remove_view_async(h);
            }
            #[cfg(target_os = "linux")]
            if let Some(WinState { win: Win::View { gtk: Some(h), .. }, .. }) = removed {
                gtk::remove_view_async(h);
            }
            #[cfg(windows)]
            if let Some(WinState { win: Win::View { win: Some(h), .. }, .. }) = removed {
                win::remove_view_async(h);
            }
        }
        // §80b: la fila del shell — el evento `closed` ya lo emitió el mark_closed genérico;
        // avisar al shell (esconder su webview) queda para cuando un dogfood lo pida.
        #[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
        Some(WinState { win: Win::Shell, .. }) => {}
        #[cfg(target_os = "macos")]
        Some(WinState { win: Win::Mac { window, webview, delegate }, .. }) => {
            mac::close_window_async(window, webview, delegate);
        }
        #[cfg(target_os = "linux")]
        Some(WinState { win: Win::Gtk { window, alive, .. }, .. }) => {
            gtk::close_window_async(window, alive);
        }
        #[cfg(windows)]
        Some(WinState { win: Win::Windows { hwnd, alive }, .. }) => {
            win::close_window_async(hwnd, alive);
        }
    }
}


/// M236 (ray-sublime #70/#68): un item de menú decodificado del borde de builtins
/// ("tag\ttitle\tshortcut\ticon\tenabled\tchecked"; los campos que faltan toman su default).
/// Separador = tag vacío y título "-".
#[derive(Clone, Debug)]
pub struct MenuItemSpec {
    pub tag: String,
    pub label: String,
    pub shortcut: String,
    pub icon: String,
    pub enabled: bool,
    pub checked: bool,
    /// ray-daw #453: este item abre un SUBMENÚ (`ui.submenu`); no emite evento y su tag puede
    /// ir vacío. `children` son sus items (puede no tener ninguno: «Open Recent» sin recientes).
    pub submenu: bool,
    pub children: Vec<MenuItemSpec>,
    /// ray-sublime #511: texto que se muestra donde va el atajo y no enlaza nada (una secuencia
    /// de dos acordes que la app atiende ella misma). Con `shortcut` puesto, se dibuja el
    /// atajo real donde lo hay (AppKit; Win32 si lo enlaza) y este texto donde no (GTK).
    pub shortcut_label: String,
}

impl MenuItemSpec {
    pub fn is_separator(&self) -> bool {
        self.tag.is_empty() && self.label == "-" && !self.submenu
    }

    /// Los textos de atajo de `items` para la traza (`título=texto | …`), si hay alguno (#511).
    pub fn shortcut_labels(items: &[MenuItemSpec]) -> Option<String> {
        let mut labels: Vec<String> = Vec::new();
        Self::each(items, &mut |it| {
            if !it.shortcut_label.is_empty() {
                labels.push(format!("{}={}", it.label, it.shortcut_label));
            }
        });
        (!labels.is_empty()).then(|| labels.join(" | "))
    }

    /// Recorre `items` y todo lo que cuelga de sus submenús, en orden (el padre antes).
    pub fn each(items: &[MenuItemSpec], f: &mut dyn FnMut(&MenuItemSpec)) {
        for it in items {
            f(it);
            Self::each(&it.children, f);
        }
    }

    /// Como [`MenuItemSpec::each`], pudiendo cambiar cada item.
    pub fn each_mut(items: &mut [MenuItemSpec], f: &mut dyn FnMut(&mut MenuItemSpec)) {
        for it in items {
            f(it);
            Self::each_mut(&mut it.children, f);
        }
    }

    /// La forma de un menú para la traza headless: `new Open Recent[a b - clear] quit` (tags;
    /// `-` = separador; un submenú, su título y sus items entre corchetes).
    pub fn tree(items: &[MenuItemSpec]) -> String {
        let parts: Vec<String> = items
            .iter()
            .map(|it| {
                if it.is_separator() {
                    "-".to_string()
                } else if it.submenu {
                    format!("{}[{}]", it.label, Self::tree(&it.children))
                } else {
                    it.tag.clone()
                }
            })
            .collect();
        parts.join(" ")
    }

    /// Los tags de `items` y de sus submenús (sin separadores ni cabeceras sin tag).
    pub fn tags(items: &[MenuItemSpec]) -> Vec<String> {
        let mut out = Vec::new();
        Self::each(items, &mut |it| {
            if !it.tag.is_empty() {
                out.push(it.tag.clone());
            }
        });
        out
    }

    /// M255: el rol estándar de edición de este item, si su tag es uno de `"role:*"`.
    pub fn edit_role(&self) -> Option<EditRole> {
        EditRole::from_tag(&self.tag)
    }
}

/// M255 (ray-sublime): un item de menú con **comportamiento nativo** de edición, declarado por su
/// tag (`"role:undo"`, `"role:cut"`, …) — como `"role:about"` en el menú de aplicación. Un item
/// con rol NO emite evento `"menu"`: hace lo que haría el item estándar del sistema sobre el
/// webview con el foco (deshacer, portapapeles, seleccionar todo) o cierra la ventana clave.
/// Es lo que permite `replace_menu("Edit", …)` sin perder el portapapeles: el programa
/// intercala sus items entre los estándar y les cambia título o atajo. Título y atajo vacíos
/// toman el estándar (`title()`/`shortcut()`); el atajo se declara con `cmd` (⌘ en macOS, Ctrl
/// en Linux/Windows). Backends: macOS → selector por la responder chain (`undo:`, `cut:`, …,
/// `performClose:`); Linux → `webkit_web_view_execute_editing_command` sobre el webview de la
/// ventana dueña del menú; Windows → `Input.dispatchKeyEvent` del DevTools Protocol de WebView2
/// con el comando de edición (el atajo del item NO se registra como acelerador: la tecla sigue
/// llegando al webview, que ya la atiende de forma nativa).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditRole {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Close,
}

impl EditRole {
    pub fn from_tag(tag: &str) -> Option<EditRole> {
        Some(match tag {
            "role:undo" => EditRole::Undo,
            "role:redo" => EditRole::Redo,
            "role:cut" => EditRole::Cut,
            "role:copy" => EditRole::Copy,
            "role:paste" => EditRole::Paste,
            "role:select_all" => EditRole::SelectAll,
            "role:close" => EditRole::Close,
            _ => return None,
        })
    }

    /// Título estándar (el del menú Edit de macOS).
    pub fn title(self) -> &'static str {
        match self {
            EditRole::Undo => "Undo",
            EditRole::Redo => "Redo",
            EditRole::Cut => "Cut",
            EditRole::Copy => "Copy",
            EditRole::Paste => "Paste",
            EditRole::SelectAll => "Select All",
            EditRole::Close => "Close Window",
        }
    }

    /// Atajo estándar, en la sintaxis de chords (`cmd` = ⌘ / Ctrl).
    pub fn shortcut(self) -> &'static str {
        match self {
            EditRole::Undo => "cmd+z",
            EditRole::Redo => "cmd+shift+z",
            EditRole::Cut => "cmd+x",
            EditRole::Copy => "cmd+c",
            EditRole::Paste => "cmd+v",
            EditRole::SelectAll => "cmd+a",
            EditRole::Close => "cmd+w",
        }
    }

    /// macOS: el selector de la responder chain (target nil), NUL-terminado.
    #[cfg(target_os = "macos")]
    fn mac_selector(self) -> &'static [u8] {
        match self {
            EditRole::Undo => b"undo:\0",
            EditRole::Redo => b"redo:\0",
            EditRole::Cut => b"cut:\0",
            EditRole::Copy => b"copy:\0",
            EditRole::Paste => b"paste:\0",
            EditRole::SelectAll => b"selectAll:\0",
            EditRole::Close => b"performClose:\0",
        }
    }

    /// Linux: el comando de edición de WebKitGTK (`WEBKIT_EDITING_COMMAND_*`); `Close` no es uno.
    #[cfg(target_os = "linux")]
    fn webkit_command(self) -> Option<&'static std::ffi::CStr> {
        Some(match self {
            EditRole::Undo => c"Undo",
            EditRole::Redo => c"Redo",
            EditRole::Cut => c"Cut",
            EditRole::Copy => c"Copy",
            EditRole::Paste => c"Paste",
            EditRole::SelectAll => c"SelectAll",
            EditRole::Close => return None,
        })
    }

    /// Windows: `(key, code, VK, shift, comando de edición)` para `Input.dispatchKeyEvent`
    /// (Chromium ejecuta `commands` en vez del manejo por defecto: sin doble efecto).
    #[cfg(windows)]
    fn cdp_key(self) -> Option<(&'static str, &'static str, u32, bool, &'static str)> {
        Some(match self {
            EditRole::Undo => ("z", "KeyZ", 0x5A, false, "Undo"),
            EditRole::Redo => ("Z", "KeyZ", 0x5A, true, "Redo"),
            EditRole::Cut => ("x", "KeyX", 0x58, false, "Cut"),
            EditRole::Copy => ("c", "KeyC", 0x43, false, "Copy"),
            EditRole::Paste => ("v", "KeyV", 0x56, false, "Paste"),
            EditRole::SelectAll => ("a", "KeyA", 0x41, false, "SelectAll"),
            EditRole::Close => return None,
        })
    }
}

/// M236: la tecla de un atajo de menú.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordKey {
    Char(char),
    F(u8),
    Enter,
    Escape,
    Tab,
    Space,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}

/// M236: un atajo de menú ya interpretado. `cmd` es Command en macOS y Ctrl en Linux/Windows
/// (la tecla "primaria" de cada escritorio, como en Sublime); `ctrl` es Control en todos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub key: ChordKey,
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// M236: interpreta `shortcut`. Un solo carácter conserva el contrato de M148 (`"s"` = cmd+S,
/// `"S"` = cmd+shift+S). Una cadena `mod+mod+tecla` acepta `cmd`/`command`/`super`/`meta`/
/// `primary`, `ctrl`/`control`, `alt`/`option`, `shift`, y como tecla un carácter, `f1`..`f12`,
/// `enter`/`return`, `escape`/`esc`, `tab`, `space`, `backspace`, `delete`, `up`/`down`/`left`/
/// `right`, `home`/`end`, `pageup`/`pagedown`. `None` si no se entiende (el runtime lo rechaza
/// con `Err` al declarar el menú, igual en headless).
pub fn parse_chord(shortcut: &str) -> Option<Chord> {
    let s = shortcut.trim();
    if s.is_empty() {
        return None;
    }
    let mut cs = s.chars();
    if let (Some(c), None) = (cs.next(), cs.next()) {
        return Some(Chord { key: ChordKey::Char(c.to_lowercase().next().unwrap_or(c)), cmd: true, ctrl: false, alt: false, shift: c.is_uppercase() });
    }
    let parts: Vec<&str> = s.split('+').collect();
    let (key_s, mods) = parts.split_last()?;
    let mut ch = Chord { key: ChordKey::Space, cmd: false, ctrl: false, alt: false, shift: false };
    for m in mods {
        match m.trim().to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "meta" | "primary" => ch.cmd = true,
            "ctrl" | "control" => ch.ctrl = true,
            "alt" | "option" | "opt" => ch.alt = true,
            "shift" => ch.shift = true,
            _ => return None,
        }
    }
    let k = key_s.trim().to_ascii_lowercase();
    ch.key = match k.as_str() {
        "enter" | "return" => ChordKey::Enter,
        "escape" | "esc" => ChordKey::Escape,
        "tab" => ChordKey::Tab,
        "space" => ChordKey::Space,
        "backspace" => ChordKey::Backspace,
        "delete" | "del" => ChordKey::Delete,
        "up" => ChordKey::Up,
        "down" => ChordKey::Down,
        "left" => ChordKey::Left,
        "right" => ChordKey::Right,
        "home" => ChordKey::Home,
        "end" => ChordKey::End,
        "pageup" => ChordKey::PageUp,
        "pagedown" => ChordKey::PageDown,
        _ => {
            let mut kc = k.chars();
            match (kc.next(), kc.next()) {
                (Some(c), None) => ChordKey::Char(c),
                _ => {
                    let n: u8 = k.strip_prefix('f')?.parse().ok()?;
                    if !(1..=12).contains(&n) {
                        return None;
                    }
                    ChordKey::F(n)
                }
            }
        }
    };
    Some(ch)
}

/// M236: el atajo como texto para una etiqueta de menú ("Ctrl+Alt+S"), con `cmd` escrito como `primary`.
pub fn chord_label(ch: &Chord, primary: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if ch.ctrl { parts.push("Ctrl".to_string()); }
    if ch.cmd { parts.push(primary.to_string()); }
    if ch.alt { parts.push("Alt".to_string()); }
    if ch.shift { parts.push("Shift".to_string()); }
    parts.push(match ch.key {
        ChordKey::Char(c) => c.to_uppercase().to_string(),
        ChordKey::F(n) => format!("F{n}"),
        ChordKey::Enter => "Enter".into(),
        ChordKey::Escape => "Esc".into(),
        ChordKey::Tab => "Tab".into(),
        ChordKey::Space => "Space".into(),
        ChordKey::Backspace => "Backspace".into(),
        ChordKey::Delete => "Del".into(),
        ChordKey::Up => "Up".into(),
        ChordKey::Down => "Down".into(),
        ChordKey::Left => "Left".into(),
        ChordKey::Right => "Right".into(),
        ChordKey::Home => "Home".into(),
        ChordKey::End => "End".into(),
        ChordKey::PageUp => "PgUp".into(),
        ChordKey::PageDown => "PgDn".into(),
    });
    parts.join("+")
}

#[cfg(test)]
mod tab_bar_tests {
    use super::{decode_tabs, tabs_wire};

    /// #519: la barra llega como líneas; el tag seleccionado por defecto es el primero.
    #[test]
    fn tabs_decode_with_their_selection_and_escapes() {
        let (selected, items) = decode_tabs("\nhome\tHome\tsf:house\t\t1\nmsg\\tx\tMessages\tsf:message\t3\t0").unwrap();
        assert_eq!(selected, "home");
        assert_eq!(items.len(), 2);
        assert_eq!((items[1].tag.as_str(), items[1].badge.as_str(), items[1].enabled), ("msg\tx", "3", false));
        assert_eq!(decode_tabs("msg\\nx\nmsg\\nx\tM\t\t\t1").unwrap().0, "msg\nx");
        assert_eq!(tabs_wire(&selected, &items), "home\u{1e}home\u{1f}Home\u{1f}sf:house\u{1f}\u{1f}1\u{1e}msg\tx\u{1f}Messages\u{1f}sf:message\u{1f}3\u{1f}0");
    }

    /// #519: el menú contextual viaja al shell aplanado, con el punto delante y la
    /// profundidad de cada item (separadores y submenús incluidos).
    #[test]
    fn the_popup_menu_reaches_the_shell_flattened_with_its_position() {
        let items = super::decode_items(&[
            "a\tAlpha\t\tsf:pencil\t1\t1\t0\t0\t".to_string(),
            "\t-\t\t\t1\t0\t0\t0\t".to_string(),
            "\tMove\t\t\t1\t0\t0\t1\t".to_string(),
            "b\tBeta\t\t\t0\t0\t1\t0\t".to_string(),
        ])
        .unwrap();
        assert_eq!(
            super::popup_wire((12, 340), &items),
            "12\u{1f}340\u{1e}0\u{1f}i\u{1f}a\u{1f}Alpha\u{1f}sf:pencil\u{1f}1\u{1f}1\u{1e}0\u{1f}s\u{1f}\u{1f}-\u{1f}\u{1f}1\u{1f}0\u{1e}0\u{1f}m\u{1f}\u{1f}Move\u{1f}\u{1f}1\u{1f}0\u{1e}1\u{1f}i\u{1f}b\u{1f}Beta\u{1f}\u{1f}0\u{1f}0"
        );
    }

    /// #519: la barra de navegación — cabecera, botones de cada lado (un submenú es un botón
    /// con menú) y lo que no puede ser un botón.
    #[test]
    fn the_nav_bar_decodes_its_sides_and_reaches_the_shell_in_sections() {
        let arg = "Notes\n1\t1\t1\nSearch notes\n1\nedit\tEdit\t\t\t1\t0\t0\t0\t\nadd\tNew\t\tsf:plus\t1\t0\t0\t0\t\n\tMore\t\tsf:ellipsis\t1\t0\t0\t1\t\ndel\tDelete\t\t\t0\t0\t1\t0\t";
        let spec = super::decode_nav(arg).unwrap();
        assert_eq!((spec.title.as_str(), spec.large_title, spec.back, spec.search.as_deref()), ("Notes", true, true, Some("Search notes")));
        assert_eq!((spec.leading.len(), spec.trailing.len(), spec.trailing[1].children.len()), (1, 2, 1));
        assert_eq!(
            super::nav_wire(&spec),
            "Notes\u{1f}1\u{1f}1\u{1f}1\u{1f}Search notes\u{1d}\u{1e}0\u{1f}i\u{1f}edit\u{1f}Edit\u{1f}\u{1f}1\u{1f}0\u{1d}\u{1e}0\u{1f}i\u{1f}add\u{1f}New\u{1f}sf:plus\u{1f}1\u{1f}0\u{1e}0\u{1f}m\u{1f}\u{1f}More\u{1f}sf:ellipsis\u{1f}1\u{1f}0\u{1e}1\u{1f}i\u{1f}del\u{1f}Delete\u{1f}\u{1f}0\u{1f}0"
        );
        let plain = super::decode_nav("Title\n0\t0\t0\n\n0").unwrap();
        assert_eq!((plain.search.clone(), plain.leading.len(), plain.trailing.len()), (None, 0, 0));
        assert_eq!(super::nav_wire(&plain), "Title\u{1f}0\u{1f}0\u{1f}0\u{1f}\u{1d}\u{1d}");
        assert!(super::decode_nav("T\n0\t0\t0\n\n0\n\t-\t\t\t1\t0\t0\t0\t").unwrap_err().contains("cannot be a separator"));
        assert!(super::decode_nav("T\n0\t0\t0\n\n0\nrole:copy\t\t\t\t1\t0\t0\t0\t").unwrap_err().contains("role:*"));
        assert!(super::decode_nav("T\n0\t0").unwrap_err().contains("malformed"));
        let five: String = (0..5).map(|i| format!("\nb{i}\tB\t\t\t1\t0\t0\t0\t")).collect();
        assert!(super::decode_nav(&format!("T\n0\t0\t0\n\n0{five}")).unwrap_err().contains("up to 4 buttons"));
    }

    /// #519: `ui.share` — los archivos van contados delante y el texto conserva sus saltos.
    #[test]
    fn a_share_request_keeps_its_text_whole() {
        assert_eq!(super::decode_share("0\nhello\nworld").unwrap(), ("hello\nworld".to_string(), vec![]));
        assert_eq!(super::decode_share("2\n/a/b.pdf\n/c d.png\n").unwrap(), (String::new(), vec!["/a/b.pdf".to_string(), "/c d.png".to_string()]));
        assert!(super::decode_share("0\n").unwrap_err().contains("needs a text or a file"));
        assert!(super::decode_share("2\n/a\n").unwrap_err().contains("malformed"));
        assert!(super::decode_share("x\nhello").unwrap_err().contains("malformed"));
    }

    /// ray-remote #507: el diálogo de mensaje viaja al shell con sus botones en orden.
    #[test]
    fn the_message_dialog_reaches_the_shell_with_its_buttons() {
        let buttons = ["Save".to_string(), "Don't Save".to_string(), "Cancel".to_string()];
        assert_eq!(super::message_wire("Save changes?", "Your edits\nwill be lost.", "warning", &buttons), "Save changes?\u{1f}Your edits\nwill be lost.\u{1f}warning\u{1e}Save\u{1e}Don't Save\u{1e}Cancel");
    }

    /// #519: sin destinos la barra se quita; lo que no cuadra es un `Err` antes de tocar el shell.
    #[test]
    fn tabs_reject_what_the_system_bar_cannot_show() {
        assert_eq!(decode_tabs("x").unwrap(), (String::new(), vec![]));
        assert_eq!(tabs_wire("", &[]), "");
        let six: String = (0..6).map(|i| format!("\nt{i}\tT\t\t\t1")).collect();
        assert!(decode_tabs(&six).unwrap_err().contains("up to 5 tabs"));
        assert!(decode_tabs("\na\tA\t\t\t1\na\tB\t\t\t1").unwrap_err().contains("share the tag"));
        assert!(decode_tabs("zz\na\tA\t\t\t1").unwrap_err().contains("not one of the tabs"));
        assert!(decode_tabs("\n\tA\t\t\t1").unwrap_err().contains("needs a tag"));
    }
}

#[cfg(test)]
mod menu_tree_tests {
    use super::*;

    /// ray-sublime #508: qué ventanas llevan la barra de menús donde es por ventana.
    #[test]
    fn a_panel_or_an_owned_window_carries_no_menu_bar_unless_asked() {
        let mut o = WindowOptions::simple(400, 300);
        assert!(o.has_menu_bar());
        o.kind = "borderless".to_string();
        assert!(o.has_menu_bar());
        o.kind = "panel".to_string();
        assert!(!o.has_menu_bar());
        apply_extra(&mut o, "menu_bar=show").unwrap();
        assert!(o.has_menu_bar());
        let mut owned = WindowOptions::simple(400, 300);
        owned.parent = 7;
        assert!(!owned.has_menu_bar());
        let mut plain = WindowOptions::simple(400, 300);
        apply_extra(&mut plain, "place=;x=0;y=0;titlebar=;menu_bar=hide").unwrap();
        assert!(!plain.has_menu_bar());
        assert!(apply_extra(&mut plain, "menu_bar=none").unwrap_err().contains("unsupported menu_bar 'none'"));
    }

    fn line(tag: &str, title: &str, depth: usize, sub: bool) -> String {
        format!("{tag}\t{title}\t\t\t1\t0\t{depth}\t{}", if sub { "1" } else { "0" })
    }

    /// ray-sublime #511: el texto de atajo que no enlaza nada viaja en el noveno campo; en un
    /// submenú no se guarda, y un valor libre no pasa por `parse_chord`. Con un atajo real se
    /// conserva: cada backend decide cuál dibuja. `tag` e `icon` llegan escapados.
    #[test]
    fn a_shortcut_label_is_free_text_and_yields_to_a_real_shortcut() {
        let items = decode_items(&[
            "upper\tUpper Case\t\t\t1\t0\t0\t0\tCtrl+K, Ctrl+U".to_string(),
            "save\tSave\tcmd+s\t\t1\t0\t0\t0\tCtrl+S".to_string(),
            "\tRecent\t\t\t1\t0\t0\t1\tignored".to_string(),
            "old\tOld client\t\t\t1\t0\t0\t0".to_string(),
        ])
        .unwrap();
        assert_eq!(items[0].shortcut_label, "Ctrl+K, Ctrl+U");
        assert_eq!((items[1].shortcut.as_str(), items[1].shortcut_label.as_str()), ("cmd+s", "Ctrl+S"));
        assert_eq!(items[2].shortcut_label, "");
        assert_eq!(items[3].shortcut_label, "");
        let paths = decode_items(&["C:\\\\tmp\\\\a\\tb.txt\tOpen\t\t/icons/a\\tb.png\t1\t0\t0\t0\t".to_string()]).unwrap();
        assert_eq!((paths[0].tag.as_str(), paths[0].icon.as_str()), ("C:\\tmp\\a\tb.txt", "/icons/a\tb.png"));
        assert_eq!(unescape_field("plain"), "plain");
    }

    /// ray-daw #453: la lista plana con profundidades vuelve a ser un árbol.
    #[test]
    fn a_flat_list_with_depths_becomes_a_tree() {
        let items = decode_items(&[
            line("new", "New", 0, false),
            line("", "Open Recent", 0, true),
            line("a", "a.rayp", 1, false),
            line("", "Older", 1, true),
            line("z", "z.rayp", 2, false),
            line("", "-", 1, false),
            line("clear", "Clear Menu", 1, false),
            line("save", "Save", 0, false),
        ])
        .unwrap();
        assert_eq!(MenuItemSpec::tree(&items), "new Open Recent[a Older[z] - clear] save");
        assert_eq!(MenuItemSpec::tags(&items), ["new", "a", "z", "clear", "save"]);
        // El formato anterior (seis campos, sin profundidad) sigue valiendo: todo al nivel 0.
        let old = decode_items(&["x\tX\t\t\t1\t0".to_string(), "\t-".to_string()]).unwrap();
        assert_eq!(MenuItemSpec::tree(&old), "x -");
    }

    #[test]
    fn a_malformed_nesting_is_an_error() {
        // Un item más profundo que su vecino sin una cabecera de submenú que lo abra.
        assert!(decode_items(&[line("a", "A", 0, false), line("b", "B", 1, false)]).is_err());
        assert!(decode_items(&[line("b", "B", 1, false)]).is_err());
        assert!(decode_items(&[line("", "", 0, true)]).is_err());
        // Un submenú vacío es válido, y no necesita tag.
        assert_eq!(MenuItemSpec::tree(&decode_items(&[line("", "Open Recent", 0, true)]).unwrap()), "Open Recent[]");
    }

    #[test]
    fn the_recent_list_keeps_the_latest_first_without_repeats() {
        let mut list = Vec::new();
        for p in ["a", "b", "a", "c"] {
            recent_push(&mut list, p.to_string());
        }
        assert_eq!(list, ["c", "a", "b"]);
        for i in 0..20 {
            recent_push(&mut list, format!("f{i}"));
        }
        assert_eq!((list.len(), list[0].as_str()), (RECENT_MAX, "f19"));
    }
}

#[cfg(test)]
mod edit_role_tests {
    use super::*;

    #[test]
    fn role_tags_resolve_and_fill_the_standard_title_and_shortcut() {
        assert_eq!(EditRole::from_tag("role:paste"), Some(EditRole::Paste));
        assert_eq!(EditRole::from_tag("role:select_all"), Some(EditRole::SelectAll));
        assert_eq!(EditRole::from_tag("role:about"), None);
        assert_eq!(EditRole::from_tag("paste"), None);
        let items = decode_items(&["role:undo\t\t".to_string(), "role:copy\tCopiar\tcmd+shift+c".to_string()]).unwrap();
        assert_eq!((items[0].label.as_str(), items[0].shortcut.as_str()), ("Undo", "cmd+z"));
        assert_eq!((items[1].label.as_str(), items[1].shortcut.as_str()), ("Copiar", "cmd+shift+c"));
        for role in [EditRole::Undo, EditRole::Redo, EditRole::Cut, EditRole::Copy, EditRole::Paste, EditRole::SelectAll, EditRole::Close] {
            assert!(parse_chord(role.shortcut()).is_some(), "atajo estándar parseable: {}", role.shortcut());
        }
    }
}

#[cfg(test)]
mod chord_tests {
    use super::{parse_chord, chord_label, ChordKey};

    #[test]
    fn legacy_single_char_keeps_its_meaning() {
        let s = parse_chord("s").unwrap();
        assert!(s.cmd && !s.shift && s.key == ChordKey::Char('s'));
        let big = parse_chord("S").unwrap();
        assert!(big.cmd && big.shift && big.key == ChordKey::Char('s'));
    }

    #[test]
    fn chords_parse_modifiers_and_named_keys() {
        let c = parse_chord("cmd+alt+s").unwrap();
        assert!(c.cmd && c.alt && !c.ctrl && !c.shift && c.key == ChordKey::Char('s'));
        let c = parse_chord("Ctrl+Shift+P").unwrap();
        assert!(c.ctrl && c.shift && c.key == ChordKey::Char('p'));
        assert_eq!(parse_chord("f5").unwrap().key, ChordKey::F(5));
        assert_eq!(parse_chord("cmd+enter").unwrap().key, ChordKey::Enter);
        assert_eq!(parse_chord("option+pagedown").unwrap().key, ChordKey::PageDown);
        assert_eq!(chord_label(&parse_chord("cmd+alt+s").unwrap(), "Ctrl"), "Ctrl+Alt+S");
        assert_eq!(chord_label(&parse_chord("ctrl+f5").unwrap(), "Cmd"), "Ctrl+F5");
    }

    #[test]
    fn unknown_chords_are_rejected() {
        assert!(parse_chord("").is_none());
        assert!(parse_chord("hyper+s").is_none());
        assert!(parse_chord("cmd+bogus").is_none());
        assert!(parse_chord("f13").is_none());
    }
}

/// Un campo de identidad de un item (`tag`, `shortcut`, `icon`) como lo escribió la app:
/// `std/ui` manda `\\` por una barra y `\t` por un tabulador, que separaría los campos (#511).
fn unescape_field(field: &str) -> String {
    if !field.contains('\\') {
        return field.to_string();
    }
    let mut out = String::with_capacity(field.len());
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn decode_items(items: &[String]) -> Result<Vec<MenuItemSpec>, String> {
    // ray-daw #453: el borde sigue siendo una lista plana; cada item lleva su PROFUNDIDAD y si
    // abre un submenú, y aquí se rehace el árbol.
    let mut flat: Vec<(usize, MenuItemSpec)> = Vec::with_capacity(items.len());
    for it in items {
        // Los textos que se muestran llegan sin tabuladores; `tag`, `shortcut` e `icon` son
        // identidad (una ruta como tag de «Open Recent») y llegan escapados (`unescape_field`).
        let mut p = it.split('\t');
        let mut spec = MenuItemSpec {
            tag: unescape_field(p.next().unwrap_or("")),
            label: p.next().unwrap_or("").to_string(),
            shortcut: unescape_field(p.next().unwrap_or("")),
            icon: unescape_field(p.next().unwrap_or("")),
            enabled: p.next().map(|s| s != "0").unwrap_or(true),
            checked: p.next().map(|s| s == "1").unwrap_or(false),
            submenu: false,
            children: Vec::new(),
            shortcut_label: String::new(),
        };
        let depth: usize = p.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        spec.submenu = p.next() == Some("1");
        spec.shortcut_label = p.next().unwrap_or("").to_string();
        // M255: un item con rol estándar toma título y atajo del sistema si vienen vacíos (aquí,
        // en el borde, para que los tres backends y la traza headless vean el mismo item).
        if let Some(role) = spec.edit_role() {
            if spec.label.is_empty() {
                spec.label = role.title().to_string();
            }
            if spec.shortcut.is_empty() {
                spec.shortcut = role.shortcut().to_string();
            }
        }
        if spec.submenu {
            if spec.label.is_empty() {
                return Err("ui: a submenu needs a title".to_string());
            }
            // Un submenú no tiene atajo ni marca: se abre, no se elige.
            spec.shortcut.clear();
            spec.checked = false;
        } else if !spec.is_separator() && spec.tag.is_empty() {
            return Err("ui: a menu item needs a non-empty tag".to_string());
        }
        if !spec.shortcut.is_empty() && parse_chord(&spec.shortcut).is_none() {
            return Err(format!("ui: unsupported menu shortcut '{}'", spec.shortcut));
        }
        // Un submenú no lleva texto de atajo. Con atajo real, cada backend muestra el suyo si
        // lo dibuja (AppKit; Win32 cuando lo enlaza) y, si no (GTK), el texto.
        if spec.submenu {
            spec.shortcut_label.clear();
        }
        flat.push((depth, spec));
    }
    let mut flat = flat.into_iter().peekable();
    let out = nest_items(&mut flat, 0)?;
    if flat.peek().is_some() {
        return Err("ui: a menu item is nested outside any submenu".to_string());
    }
    Ok(out)
}

/// Los items consecutivos de profundidad `depth`, cada cabecera de submenú con los suyos.
fn nest_items(flat: &mut std::iter::Peekable<std::vec::IntoIter<(usize, MenuItemSpec)>>, depth: usize) -> Result<Vec<MenuItemSpec>, String> {
    let mut out = Vec::new();
    while let Some((d, _)) = flat.peek() {
        if *d < depth {
            break;
        }
        if *d > depth {
            return Err("ui: a menu item is nested outside any submenu".to_string());
        }
        let (_, mut spec) = flat.next().expect("peeked");
        if spec.submenu {
            spec.children = nest_items(flat, depth + 1)?;
        }
        out.push(spec);
    }
    Ok(out)
}

/// M236: tags declarados en headless (para que `set_menu_item` valide igual que un backend real).
/// M252: la ventana clave en headless (la última abierta o enfocada; 0 = ninguna), lo que el
/// evento `menu` lleva en `window` en los backends reales.
fn headless_key_window() -> &'static std::sync::atomic::AtomicI64 {
    static K: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    &K
}

fn headless_menu_tags() -> &'static Mutex<std::collections::HashSet<String>> {
    static TAGS: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    TAGS.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// M250: los títulos de menú declarados en headless (para que `replace_menu` distinga un menú
/// existente de uno desconocido, como los backends reales).
fn headless_menu_titles() -> &'static Mutex<std::collections::HashSet<String>> {
    static TITLES: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    TITLES.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// rayreq #252: cambia el TÍTULO de un menú de nivel superior (`old` → `new`) sin tocar sus
/// ítems ni su posición — lo que necesita una app que cambia de idioma en caliente («File» →
/// «Archivo»). `Err` si no hay un menú `old`, si ya hay uno `new` o si `new` está vacío.
pub fn rename_menu(old: &str, new: &str) -> Result<(), String> {
    if new.is_empty() {
        return Err("ui: a menu title cannot be empty".to_string());
    }
    if old == new {
        return Ok(());
    }
    if headless() {
        let mut titles = headless_menu_titles().lock().unwrap();
        if !titles.contains(old) {
            return Err(format!("ui: no menu titled '{old}'"));
        }
        if titles.contains(new) {
            return Err(format!("ui: there is already a menu titled '{new}'"));
        }
        titles.remove(old);
        titles.insert(new.to_string());
        if ui_trace() {
            eprintln!("[ui] rename menu {old} -> {new}");
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        mac::rename_menu(old, new)
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        gtk::rename_menu(old, new)
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        win::rename_menu(old, new)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (old, new);
        Err("ui: menus are not available on this platform".to_string())
    }
}

/// M250 (ray-sublime): reemplaza el CONTENIDO del menú de nivel superior titulado `title` por
/// `items` — mismo codificado que [`menu`]. Los ítems viejos desaparecen (sus tags dejan de
/// existir para `set_menu_item`) y los nuevos quedan registrados. macOS: en la barra global, en
/// el acto; Linux/Windows: en las barras de las ventanas vivas y en las que se abran después.
/// `Err` si no hay un menú con ese título (para crear uno está `menu`/`menu_at`).
pub fn replace_menu(title: &str, items: &[String]) -> Result<(), String> {
    let decoded = decode_items(items)?;
    if headless() {
        if !headless_menu_titles().lock().unwrap().contains(title) {
            return Err(format!("ui: no menu titled '{title}'"));
        }
        let mut tags = headless_menu_tags().lock().unwrap();
        tags.extend(MenuItemSpec::tags(&decoded));
        if ui_trace() {
            eprintln!("[ui] replace menu {title} items {}", decoded.len());
            if decoded.iter().any(|it| it.submenu) {
                eprintln!("[ui] submenus {title}: {}", MenuItemSpec::tree(&decoded));
            }
            if let Some(labels) = MenuItemSpec::shortcut_labels(&decoded) {
                eprintln!("[ui] shortcut labels {title}: {labels}");
            }
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        mac::replace_menu(title, &decoded)
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        gtk::replace_menu(title, &decoded)
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        win::replace_menu(title, &decoded)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (title, decoded);
        Err("ui: menus are not available on this platform".to_string())
    }
}

/// M236 (ray-sublime #68): como [`menu`], en la POSICIÓN `position` de la barra — contada desde
/// el primer menú tras el de la aplicación en macOS (0 = justo después de él, antes del Edit
/// estándar) y desde el primer menú en Linux/Windows. Fuera de rango = al final. `-1` = al final.
pub fn menu_at(position: i64, title: &str, items: &[String]) -> Result<(), String> {
    let decoded = decode_items(items)?;
    if headless() {
        headless_menu_titles().lock().unwrap().insert(title.to_string());
        let mut tags = headless_menu_tags().lock().unwrap();
        tags.extend(MenuItemSpec::tags(&decoded));
        if ui_trace() {
            eprintln!("[ui] menu {title} at {position} items {}", decoded.len());
            if decoded.iter().any(|it| it.submenu) {
                eprintln!("[ui] submenus {title}: {}", MenuItemSpec::tree(&decoded));
            }
            if let Some(labels) = MenuItemSpec::shortcut_labels(&decoded) {
                eprintln!("[ui] shortcut labels {title}: {labels}");
            }
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        mac::add_menu(title, position, &decoded)
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        gtk::add_menu(title, position, &decoded)
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        win::add_menu(title, position, &decoded)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (title, position, decoded);
        Err("ui: menus are not available on this platform".to_string())
    }
}

/// ray-daw #434: cambia el TEXTO de un item ya declarado, por su tag, sin rehacer el menú ni
/// perder su estado («Undo» → «Undo Move clip»). macOS: `setTitle:` sobre los items vivos;
/// Linux y Windows: se actualiza el spec y se reconstruye ese menú en las barras abiertas (el
/// texto de Windows lleva el atajo dentro, y así se conserva). `Err` si no hay item con ese tag.
pub fn set_menu_title(tag: &str, title: &str) -> Result<(), String> {
    if tag.is_empty() {
        return Err("ui: set_menu_title needs a tag".to_string());
    }
    if title.is_empty() {
        return Err("ui: a menu item title cannot be empty".to_string());
    }
    if headless() {
        if !headless_menu_tags().lock().unwrap().contains(tag) {
            return Err(format!("ui: no menu item with tag '{tag}'"));
        }
        if ui_trace() {
            eprintln!("[ui] menu item {tag} title={title}");
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        return mac::set_menu_title(tag, title);
    }
    #[cfg(target_os = "linux")]
    {
        return gtk::set_menu_title(tag, title);
    }
    #[cfg(windows)]
    {
        return win::set_menu_title(tag, title);
    }
    #[allow(unreachable_code)]
    {
        Err("ui: menus are not available on this platform".to_string())
    }
}

/// M236 (ray-sublime #70): cambia el estado de un item ya declarado, por su tag: `enabled`
/// (gris o no) y `checked` (marca). Vale para menús custom y del menú de aplicación, y para
/// las ventanas que se abran después (Linux/Windows construyen la barra por ventana).
pub fn set_menu_item(tag: &str, enabled: bool, checked: bool) -> Result<(), String> {
    if tag.is_empty() {
        return Err("ui: set_menu_item needs a tag".to_string());
    }
    if headless() {
        if !headless_menu_tags().lock().unwrap().contains(tag) {
            return Err(format!("ui: no menu item with tag '{tag}'"));
        }
        if ui_trace() {
            eprintln!("[ui] menu item {tag} enabled={enabled} checked={checked}");
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        return mac::set_menu_item(tag, enabled, checked);
    }
    #[cfg(target_os = "linux")]
    {
        return gtk::set_menu_item(tag, enabled, checked);
    }
    #[cfg(windows)]
    {
        return win::set_menu_item(tag, enabled, checked);
    }
    #[allow(unreachable_code)]
    {
        let _ = (enabled, checked);
        Err("ui: menus are not available on this platform".to_string())
    }
}

/// M148: añade UN menú de nivel superior con items custom. `items` llegan CODIFICADOS
/// "tag\ttitle\tshortcut" (el borde de los builtins es [string]); la decodificación vive AQUÍ
/// — compartida por los tres motores (el binario transpilado llama directo a este crate). Un
/// click emite el evento ("menu", 0, tag). Headless: no-op Ok (los tests no montan menús).
/// macOS: el menú es GLOBAL (la barra de la app); Linux/GTK: el menubar es POR VENTANA — los
/// menús aplican a las ventanas abiertas DESPUÉS de esta llamada (documentado).
pub fn menu(title: &str, items: &[String]) -> Result<(), String> {
    menu_at(-1, title, items)
}

#[allow(dead_code)]
fn menu_legacy_unused(title: &str, items: &[String]) -> Result<(), String> {
    let decoded = decode_items(items)?;
    if headless() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        mac::add_menu(title, -1, &decoded)
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        gtk::add_menu(title, -1, &decoded)
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        win::add_menu(title, -1, &decoded)
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (title, decoded);
        Err("ui: menus are not available on mobile (v1)".to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "ios", target_os = "android", windows)))]
    {
        let _ = title;
        Err("ui: no backend for this platform (macOS/Linux/Windows; RAY_UI_BACKEND=headless works anywhere)"
            .to_string())
    }
}

/// M155: los valores del panel About declarados por el programa (name, version, description,
/// copyright; "" = omitir el campo). Los lee el action del item "role:about" en macOS AL
/// CLICK (así set_about vale antes o después de app_menu); en Linux/iOS se guardan pero el
/// panel nativo no existe ahí (Linux entrega "role:about" como evento — about propio).
type AboutInfo = (String, String, String, String);

fn about_info() -> &'static std::sync::Mutex<Option<AboutInfo>> {
    static ABOUT: std::sync::OnceLock<std::sync::Mutex<Option<AboutInfo>>> =
        std::sync::OnceLock::new();
    ABOUT.get_or_init(|| std::sync::Mutex::new(None))
}

/// M155: declara el contenido del panel About nativo (macOS). Cada campo con "" se omite y
/// el panel usa lo del bundle. Headless y plataformas sin panel: se guarda y Ok.
pub fn set_about(name: &str, version: &str, description: &str, copyright: &str) -> Result<(), String> {
    *about_info().lock().unwrap() = Some((
        name.to_string(),
        version.to_string(),
        description.to_string(),
        copyright.to_string(),
    ));
    Ok(())
}

/// M151 (raydesk #10): items en el menú de APLICACIÓN + su título opcional. macOS: item 0 de
/// la barra global (encima de Hide/Quit; tag "role:about" = About nativo sin evento; `name`
/// re-titula el menú — bajo `ray run` salía el nombre del proceso). Linux: no existe menú de
/// app global — los items van como un menú normal titulado `name` (o "App") y TODOS emiten el
/// evento ("menu", 0, tag), "role:about" incluido (el programa muestra su propio about).
/// Headless: no-op Ok. iOS: sin barra de menús.
pub fn app_menu(name: &str, items: &[String]) -> Result<(), String> {
    let decoded = decode_items(items)?;
    if headless() {
        let mut tags = headless_menu_tags().lock().unwrap();
        tags.extend(MenuItemSpec::tags(&decoded));
        if ui_trace() && let Some(labels) = MenuItemSpec::shortcut_labels(&decoded) {
            eprintln!("[ui] shortcut labels app menu: {labels}");
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        mac::set_app_menu(name, &decoded)
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        let title = if name.is_empty() { "App" } else { name };
        gtk::add_menu(title, -1, &decoded)
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        let title = if name.is_empty() { "App" } else { name };
        win::add_menu(title, -1, &decoded)
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (name, decoded);
        Err("ui: menus are not available on mobile (v1)".to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "ios", target_os = "android", windows)))]
    {
        let _ = name;
        Err("ui: no backend for this platform (macOS/Linux/Windows; RAY_UI_BACKEND=headless works anywhere)"
            .to_string())
    }
}

/// M148: un diálogo de archivo nativo, MODAL (bloquea al llamador lo que el usuario tarde —
/// por eso va por la espera SIN plazo, alcanzable solo tras `ensure_app`). `kind`:
/// "open_file" | "open_folder" | "save_file" (`arg` = nombre sugerido del save). `Ok(None)` =
/// canceló. Headless: el resultado se inyecta con `RAY_UI_PICK` (ausente/vacío = None) — la
/// vía de la batería de 3 motores. Contrato v1: UN modal a la vez (en macOS la main queue es
/// serial: otra op de UI concurrente espera al panel; GTK no lo sufre — su loop recursivo
/// sigue drenando idles).
pub fn dialog(kind: &str, arg: &str) -> Result<Option<String>, String> {
    let opts = FileDialogOptions { suggested: arg.to_string(), ..FileDialogOptions::default() };
    dialog_with(kind, &opts).map(|paths| paths.into_iter().next())
}

/// M258 (ray-sublime): opciones del diálogo de archivo nativo — título, carpeta inicial, nombre
/// sugerido (guardar), filtros `(nombre, extensiones sin punto)` y selección múltiple.
#[derive(Clone, Debug, Default)]
pub struct FileDialogOptions {
    pub title: String,
    pub directory: String,
    pub suggested: String,
    pub filters: Vec<(String, Vec<String>)>,
    pub multiple: bool,
}

/// M258: [`dialog`] con opciones. Devuelve las rutas elegidas (vacío = canceló; una sola salvo
/// `multiple`). Headless: `RAY_UI_PICK` conduce el resultado (varias rutas separadas por `\n`).
pub fn dialog_with(kind: &str, opts: &FileDialogOptions) -> Result<Vec<String>, String> {
    // M374: `ui.launch_paths()` viaja por el canal «el sistema devuelve rutas» de los diálogos
    // (misma forma de respuesta en los tres motores), sin builtin nuevo.
    if kind == "launch_paths" {
        return launch_paths();
    }
    // ray-giftcard #566: `ui.authenticate` es modal como un diálogo y viaja por su canal (sin
    // builtin nuevo): una «ruta» = se autenticó, ninguna = canceló o falló. El motivo va en
    // `suggested`.
    if kind == "authenticate" {
        return authenticate(&opts.suggested).map(|ok| if ok { vec!["1".to_string()] } else { Vec::new() });
    }
    if !matches!(kind, "open_file" | "open_folder" | "save_file") {
        return Err(format!("ui: unknown dialog kind '{kind}'"));
    }
    if headless() {
        if ui_trace() {
            let filters: Vec<String> = opts.filters.iter().map(|(n, e)| format!("{n}:{}", e.join(","))).collect();
            eprintln!("[ui] dialog {kind} title '{}' dir '{}' filters [{}] multiple {}", opts.title, opts.directory, filters.join(" "), opts.multiple);
        }
        let picked: Vec<String> = std::env::var("RAY_UI_PICK")
            .ok()
            .map(|s| s.split('\n').filter(|p| !p.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        return Ok(if opts.multiple { picked } else { picked.into_iter().take(1).collect() });
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        mac::dialog_with(kind, opts)
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        gtk::dialog_with(kind, opts)
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        win::dialog_with(kind, opts)
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        // M382 (rayplay #152, IDEAS §106): el selector del sistema, presentado por el shell.
        shell::pick(kind, opts)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "ios", target_os = "android", windows)))]
    {
        let _ = opts;
        Err("ui: no backend for this platform (macOS/Linux/Windows; RAY_UI_BACKEND=headless works anywhere)"
            .to_string())
    }
}

/// ray-giftcard #566: pide al DUEÑO del dispositivo que se autentique con lo que el sistema
/// tenga (Face ID, Touch ID, el código o la contraseña), con `reason` en el diálogo del sistema.
/// MODAL: espera lo que el usuario tarde. `Ok(true)` = se autenticó; `Ok(false)` = canceló o
/// falló sus intentos; `Err` = no se pudo preguntar (no hay nada configurado, o la plataforma
/// no lo tiene). macOS: `LAContext`; iOS y Android: su shell. Headless: `RAY_UI_AUTH` conduce
/// la respuesta (`ok` o `cancel`; sin ella, `Err`: no hay a quién preguntar) + traza.
///
/// Es una puerta de interfaz: dice quién tiene el dispositivo, no protege ningún dato.
pub fn authenticate(reason: &str) -> Result<bool, String> {
    // Sin NUL (el motivo cruza a C), y antes de mirar si está vacío: un motivo vacío hace que
    // iOS lance una excepción.
    let reason = reason.replace('\0', "");
    let reason = reason.as_str();
    if reason.trim().is_empty() {
        return Err("ui: authenticate needs a reason (the system shows it to the user)".to_string());
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] authenticate '{reason}'");
        }
        // Sin pantalla no hay a quién preguntar, y esto es una puerta: en headless solo se abre
        // si quien lanza la prueba lo dice con todas las letras; sin la variable (o con
        // cualquier otra cosa) es el `Err` de «no hay con qué». Con `RAY_UI_BACKEND=http`,
        // siempre ese `Err`.
        return match headless_auth() {
            Some(answer) => Ok(answer),
            None => Err(crate::owner_auth::NO_WAY.to_string()),
        };
    }
    #[cfg(target_os = "macos")]
    {
        crate::owner_auth::mac::authenticate(reason)
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        if !shell::active() {
            return Err("ui: no shell handler (run inside the generated app shell)".to_string());
        }
        if !shell::has_capability(shell::CAP_AUTH) {
            return Err(AUTH_OLD_SHELL.to_string());
        }
        // Sin plazo: el diálogo del sistema sigue en pantalla hasta que el usuario contesta.
        let answer = shell::request_within("authenticate", reason, None)?;
        match answer.trim() {
            "1" => Ok(true),
            "0" => Ok(false),
            other => Err(format!("ui: the shell answered the authentication with '{other}'")),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
    {
        Err("ui: authenticate is not available on this platform (macOS, iOS and Android have it)".to_string())
    }
}

/// La respuesta que `RAY_UI_AUTH` conduce en headless: `ok` = se autenticó, `cancel` = no.
/// Cualquier otra cosa, o nada, es «no hay con qué autenticar».
///
/// Solo en el backend headless de verdad, que no enseña nada a nadie (las pruebas). Con
/// `RAY_UI_BACKEND=http` la app se usa desde un navegador: ahí una variable de entorno abriría
/// la puerta a quien lance el binario, y no se atiende.
fn headless_auth() -> Option<bool> {
    if page_server::enabled() {
        return None;
    }
    match std::env::var("RAY_UI_AUTH").ok()?.trim() {
        "ok" => Some(true),
        "cancel" => Some(false),
        _ => None,
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
const AUTH_OLD_SHELL: &str = "ui: this app shell cannot authenticate the owner (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.126 or newer)";

/// ray-giftcard #566: con qué se autenticaría el dueño AHORA: `"face"`, `"touch"`, `"passcode"`
/// (solo el código o la contraseña) o `"none"` (nada configurado, o la plataforma no lo tiene).
/// Para rotular el botón; `authenticate` pregunta con lo que haya. Headless:
/// `"none"` salvo que `RAY_UI_AUTH` conduzca una respuesta; entonces `RAY_UI_AUTH_KIND`
/// (`face`, `touch`; por defecto `passcode`).
pub fn authentication_kind() -> String {
    if headless() {
        if headless_auth().is_none() {
            return "none".to_string();
        }
        return match std::env::var("RAY_UI_AUTH_KIND") {
            Ok(kind) if matches!(kind.trim(), "face" | "touch") => kind.trim().to_string(),
            _ => "passcode".to_string(),
        };
    }
    #[cfg(target_os = "macos")]
    {
        crate::owner_auth::mac::kind().to_string()
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        if !shell::active() || !shell::has_capability(shell::CAP_AUTH) {
            return "none".to_string();
        }
        match shell::request("authentication_kind", "") {
            Ok(kind) if matches!(kind.trim(), "face" | "touch" | "passcode") => kind.trim().to_string(),
            _ => "none".to_string(),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
    {
        "none".to_string()
    }
}

/// M258 (ray-sublime): diálogo de mensaje nativo, MODAL — título, texto, estilo (`info`,
/// `warning`, `error`) y de 1 a 3 botones con las etiquetas del programa. Devuelve el índice del
/// botón pulsado; cerrar el diálogo (Esc, la X) cuenta como el ÚLTIMO botón (la convención
/// "el último es Cancelar"). macOS `NSAlert`; Linux `GtkMessageDialog`; Windows
/// `TaskDialogIndirect` (con `MessageBoxW` de respaldo si comctl32 v6 no está activo: ahí las
/// etiquetas son las del sistema — OK/Cancelar, Sí/No/Cancelar — por número de botones).
/// Headless: `RAY_UI_ANSWER` conduce el índice (por defecto 0) + traza.
pub fn message(title: &str, text: &str, style: &str, buttons: &[String]) -> Result<usize, String> {
    if buttons.is_empty() || buttons.len() > 3 {
        return Err("ui: a message dialog needs 1 to 3 buttons".to_string());
    }
    if !matches!(style, "info" | "warning" | "error") {
        return Err(format!("ui: unknown message style '{style}' (info, warning, error)"));
    }
    if headless() {
        if ui_trace() {
            eprintln!("[ui] message {style} '{title}' [{}]", buttons.join("|"));
        }
        let answer = std::env::var("RAY_UI_ANSWER").ok().and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(0);
        return Ok(answer.min(buttons.len() - 1));
    }
    #[cfg(target_os = "macos")]
    {
        ensure_app()?;
        mac::message(title, text, style, buttons)
    }
    #[cfg(target_os = "linux")]
    {
        ensure_app()?;
        gtk::message(title, text, style, buttons)
    }
    #[cfg(windows)]
    {
        ensure_app()?;
        win::message(title, text, style, buttons)
    }
    // ray-remote #507 / ray-elements #519: el diálogo del sistema en móvil (iOS:
    // UIAlertController; Android: AlertDialog). La llamada espera la respuesta del shell, que es
    // el índice del botón, como en escritorio.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        if !shell::active() {
            return Err("ui: no shell handler (run inside the generated app shell)".to_string());
        }
        if !shell::has_capability(shell::CAP_DIALOGS) {
            return Err("ui: this app shell has no native message dialogs (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.120 or newer)".to_string());
        }
        let answer = shell::request_within("message", &message_wire(title, text, style, buttons), None)?;
        answer.trim().parse::<usize>().ok().filter(|i| *i < buttons.len()).ok_or_else(|| format!("ui: the shell answered the message dialog with '{answer}'"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "ios", target_os = "android", windows)))]
    {
        let _ = (title, text, style, buttons);
        Err("ui: no backend for this platform (macOS/Linux/Windows; RAY_UI_BACKEND=headless works anywhere)"
            .to_string())
    }
}

// ── macOS: AppKit + WKWebView por mensajes objc a mano ───────────────────────
#[cfg(target_os = "macos")]
mod mac {
    use super::Win;
    use std::ffi::c_void;

    // Los objetos y selectores de objc son punteros opacos.
    type Id = *mut c_void;
    type Sel = *mut c_void;

    /// NSRect en 64-bit: cuatro f64 planos (origin + size).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    // La cola principal de libdispatch es un STATIC exportado (el header la envuelve en un
    // macro); su tipo real es opaco — solo se necesita su dirección.
    #[repr(C)]
    struct DispatchQueue {
        _opaque: [u8; 0],
    }

    // Un solo bloque extern: los `#[link]` enlazan libobjc y los tres frameworks (siempre
    // presentes en macOS) — las CLASES (NSWindow, WKWebView…) llegan por estos enlaces; los
    // símbolos C de objc son la única superficie declarada. Sin build.rs (patrón audio.rs).
    #[allow(clippy::duplicated_attributes)] // un #[link] por framework: no es una repetición
    #[link(name = "objc")]
    #[link(name = "Foundation", kind = "framework")]
    #[link(name = "AppKit", kind = "framework")]
    #[link(name = "WebKit", kind = "framework")]
    unsafe extern "C" {
        fn objc_getClass(name: *const u8) -> Id;
        fn sel_registerName(name: *const u8) -> Sel;
        // Se declara SIN tipo y se castea por sitio a la firma exacta (abajo): en arm64 el ABI
        // de msgSend exige el prototipo real, jamás una llamada variádica.
        fn objc_msgSend();
        fn objc_allocateClassPair(
            superclass: Id,
            name: *const std::ffi::c_char,
            extra: usize,
        ) -> Id;
        fn objc_registerClassPair(cls: Id);
        // M152: `imp` va SIN tipo (como objc_msgSend) y se castea por sitio — el método del
        // puente (userContentController:didReceiveScriptMessage:) es de 4 args y una segunda
        // declaración del mismo símbolo con otra firma dispararía clashing_extern_declarations.
        fn class_addMethod(
            cls: Id,
            sel: Sel,
            imp: *const c_void,
            types: *const std::ffi::c_char,
        ) -> u8;
    }
    unsafe extern "C" {
        static _dispatch_main_q: DispatchQueue;
        fn dispatch_async_f(
            queue: *const DispatchQueue,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    // msgSend casteado a la firma exacta de cada mensaje (los alias nombran la forma).
    type MsgId = unsafe extern "C" fn(Id, Sel) -> Id;
    type MsgVoid = unsafe extern "C" fn(Id, Sel);
    type MsgVoidId = unsafe extern "C" fn(Id, Sel, Id);
    type MsgVoidBool = unsafe extern "C" fn(Id, Sel, u8);
    type MsgBoolInt = unsafe extern "C" fn(Id, Sel, i64) -> u8;
    type MsgIdId = unsafe extern "C" fn(Id, Sel, Id) -> Id;
    type MsgIdIdId = unsafe extern "C" fn(Id, Sel, Id, Id);
    type MsgInitWindow = unsafe extern "C" fn(Id, Sel, CGRect, u64, u64, u8) -> Id;
    /// M210: `setContentMinSize:` recibe un NSSize (dos f64, misma forma que CGSize).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        w: f64,
        h: f64,
    }
    type MsgVoidSize = unsafe extern "C" fn(Id, Sel, CGSize);
    /// M259: `[NSEvent mouseLocation]` (NSPoint por valor) y `popUpMenuPositioningItem:atLocation:inView:`.
    type MsgPoint = unsafe extern "C" fn(Id, Sel) -> CGPoint;
    /// M260: `setFrameTopLeftPoint:` y `styleMask`.
    type MsgVoidPoint = unsafe extern "C" fn(Id, Sel, CGPoint);
    type MsgU64 = unsafe extern "C" fn(Id, Sel) -> u64;
    type MsgPopup = unsafe extern "C" fn(Id, Sel, Id, CGPoint, Id) -> u8;
    /// M224: `colorWithSRGBRed:green:blue:alpha:` (cuatro CGFloat).
    type MsgIdColor = unsafe extern "C" fn(Id, Sel, f64, f64, f64, f64) -> Id;
    /// M328: `frame`/`contentLayoutRect` (NSRect por valor).
    type MsgRect = unsafe extern "C" fn(Id, Sel) -> CGRect;
    type MsgInitBytes = unsafe extern "C" fn(Id, Sel, *const u8, usize, u64) -> Id;
    // M148 (menús + diálogos):
    type MsgMenuItemInit = unsafe extern "C" fn(Id, Sel, Id, Sel, Id) -> Id;
    type MsgVoidI64 = unsafe extern "C" fn(Id, Sel, i64);
    type MsgI64 = unsafe extern "C" fn(Id, Sel) -> i64;
    // M151: itemAtIndex: / insertItem:atIndex: (menú de aplicación).
    type MsgIdI64 = unsafe extern "C" fn(Id, Sel, i64) -> Id;
    type MsgI64Id = unsafe extern "C" fn(Id, Sel, Id) -> i64;
    type MsgVoidIdI64 = unsafe extern "C" fn(Id, Sel, Id, i64);
    type MsgCStr = unsafe extern "C" fn(Id, Sel) -> *const std::ffi::c_char;
    // M152 (puente IPC): initWithFrame:configuration: / addScriptMessageHandler:name: /
    // isKindOfClass: / initWithSource:injectionTime:forMainFrameOnly:.
    type MsgInitFrameCfg = unsafe extern "C" fn(Id, Sel, CGRect, Id) -> Id;
    /// M262: `initWithFrame:` del NSView contenedor del webview.
    type MsgInitFrame = unsafe extern "C" fn(Id, Sel, CGRect) -> Id;
    type MsgVoidIdId = unsafe extern "C" fn(Id, Sel, Id, Id);
    type MsgBoolId = unsafe extern "C" fn(Id, Sel, Id) -> u8;
    /// M236: `imageWithSystemSymbolName:accessibilityDescription:` (devuelve Id).
    type MsgIdIdIdRet = unsafe extern "C" fn(Id, Sel, Id, Id) -> Id;
    type MsgInitUserScript = unsafe extern "C" fn(Id, Sel, Id, i64, u8) -> Id;
    // M159: isMainFrame (BOOL sin argumentos).
    type MsgBool = unsafe extern "C" fn(Id, Sel) -> u8;
    // M231 (devtools): numberWithBool: / respondsToSelector:.
    type MsgIdBool = unsafe extern "C" fn(Id, Sel, u8) -> Id;
    type MsgBoolSel = unsafe extern "C" fn(Id, Sel, Sel) -> u8;
    // M226 (esquema ray://): initWithURL:statusCode:HTTPVersion:headerFields: / dataWithBytes:length:.
    type MsgInitHttpResponse = unsafe extern "C" fn(Id, Sel, Id, i64, Id, Id) -> Id;
    type MsgDataBytes = unsafe extern "C" fn(Id, Sel, *const u8, usize) -> Id;

    fn msg_send() -> *const c_void {
        objc_msgSend as unsafe extern "C" fn() as *const c_void
    }

    fn cls(name: &[u8]) -> Id {
        // SAFETY: literal NUL-terminado (todos los llamadores usan b"...\0").
        unsafe { objc_getClass(name.as_ptr()) }
    }

    fn sel(name: &[u8]) -> Sel {
        // SAFETY: literal NUL-terminado.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    // Un NSString desde un &str (initWithBytes: acepta interior NULs, a diferencia de UTF8String).
    unsafe fn nsstring(s: &str) -> Id {
        const NS_UTF8: u64 = 4;
        unsafe {
            let alloc: MsgId = std::mem::transmute(msg_send());
            let init: MsgInitBytes = std::mem::transmute(msg_send());
            let obj = alloc(cls(b"NSString\0"), sel(b"alloc\0"));
            init(obj, sel(b"initWithBytes:length:encoding:\0"), s.as_ptr(), s.len(), NS_UTF8)
        }
    }

    /// Despacha `f` a la cola principal (la drena el run loop de NSApp). Nunca síncrono.
    fn on_main(f: impl FnOnce() + Send + 'static) {
        extern "C" fn trampoline(ctx: *mut c_void) {
            // SAFETY: `ctx` es el Box de abajo, entregado una sola vez por libdispatch.
            let f = unsafe { Box::from_raw(ctx as *mut Box<dyn FnOnce() + Send>) };
            f();
        }
        let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
        // SAFETY: la cola principal es un static del sistema; el Box viaja al trampoline.
        unsafe {
            dispatch_async_f(&_dispatch_main_q, Box::into_raw(boxed) as *mut c_void, trampoline);
        }
    }

    /// #577: el ajuste global `AppleInterfaceStyle` vale "Dark" con el sistema en oscuro (también
    /// en modo automático, mientras toca oscuro) y no existe en claro. Se lee de NSUserDefaults:
    /// vale desde cualquier hilo y antes de que exista NSApp, a diferencia de
    /// `NSApp.effectiveAppearance`.
    pub(super) fn system_dark() -> bool {
        // SAFETY: mensajes estándar de Foundation; `isEqualToString:` devuelve un BOOL.
        unsafe {
            let msg: MsgId = std::mem::transmute(msg_send());
            let msg_id: MsgIdId = std::mem::transmute(msg_send());
            let equal: unsafe extern "C" fn(Id, Sel, Id) -> i8 = std::mem::transmute(msg_send());
            let defaults = msg(cls(b"NSUserDefaults\0"), sel(b"standardUserDefaults\0"));
            if defaults.is_null() {
                return false;
            }
            let style = msg_id(defaults, sel(b"stringForKey:\0"), nsstring("AppleInterfaceStyle"));
            !style.is_null() && equal(style, sel(b"isEqualToString:\0"), nsstring("Dark")) != 0
        }
    }

    /// #518: `NSWorkspace.accessibilityDisplayShouldReduceTransparency` (legible desde cualquier hilo).
    pub(super) fn reduce_transparency() -> bool {
        // SAFETY: mensajes estándar de AppKit; el getter devuelve un BOOL.
        unsafe {
            let msg: MsgId = std::mem::transmute(msg_send());
            let flag: MsgBool = std::mem::transmute(msg_send());
            let workspace = msg(cls(b"NSWorkspace\0"), sel(b"sharedWorkspace\0"));
            !workspace.is_null() && flag(workspace, sel(b"accessibilityDisplayShouldReduceTransparency\0")) != 0
        }
    }

    /// M445 (pepa #331): `NSHapticFeedbackManager` — el trackpad Force Touch. Impactos →
    /// `Generic` (0), `selection` → `Alignment` (1), notificaciones → `LevelChange` (2); con
    /// `NSHapticFeedbackPerformanceTimeNow` (1). Sin hardware háptico el sistema lo ignora.
    pub(super) fn haptic(kind: &str) {
        let pattern: i64 = match kind {
            "selection" => 1,
            "success" | "warning" | "error" => 2,
            _ => 0,
        };
        on_main(move || {
            // SAFETY: mensajes estándar de AppKit en el hilo principal.
            unsafe {
                let msg: MsgId = std::mem::transmute(msg_send());
                let perform: unsafe extern "C" fn(Id, Sel, i64, u64) = std::mem::transmute(msg_send());
                let performer = msg(cls(b"NSHapticFeedbackManager\0"), sel(b"defaultPerformer\0"));
                if !performer.is_null() {
                    perform(performer, sel(b"performFeedbackPattern:performanceTime:\0"), pattern, 1);
                }
            }
        });
    }

    /// Despacha `f` al hilo principal y ESPERA su resultado (con plazo: si el run loop no
    /// drena — app muerta a mitad — el error es limpio).
    fn on_main_sync<T: Send + 'static>(
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let slot = std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let slot2 = slot.clone();
        on_main(move || {
            *slot2.0.lock().unwrap() = Some(f());
            slot2.1.notify_all();
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got = slot.0.lock().unwrap();
        loop {
            if let Some(r) = got.take() {
                return r;
            }
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            if rem.is_zero() {
                return Err("ui: the main thread did not respond".to_string());
            }
            got = slot.1.wait_timeout(got, rem).unwrap().0;
        }
    }

    /// Como `on_main_sync` pero SIN plazo: para los diálogos MODALES (el usuario tarda lo que
    /// tarda). Solo alcanzable tras `ensure_app` (que sí acota a 5 s) — con la app Ready el
    /// loop jamás sale, así que la espera no puede quedar huérfana.
    fn on_main_sync_wait<T: Send + 'static>(
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let slot = std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let slot2 = slot.clone();
        on_main(move || {
            *slot2.0.lock().unwrap() = Some(f());
            slot2.1.notify_all();
        });
        let mut got = slot.0.lock().unwrap();
        loop {
            if let Some(r) = got.take() {
                return r;
            }
            got = slot.1.wait(got).unwrap();
        }
    }

    /// Inicializa NSApplication en el hilo que llama (el 1). Falla limpio sin sesión gráfica.
    pub(super) fn init_app() -> Result<(), String> {
        const POLICY_REGULAR: i64 = 0;
        unsafe {
            let shared: MsgId = std::mem::transmute(msg_send());
            let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
            if app.is_null() {
                return Err("ui: could not initialize AppKit (no GUI session?)".to_string());
            }
            let set_policy: MsgBoolInt = std::mem::transmute(msg_send());
            set_policy(app, sel(b"setActivationPolicy:\0"), POLICY_REGULAR);
            // M257: el delegate de NSApp (misma instancia singleton que sirve a menús y
            // ventanas) — para `applicationShouldTerminate:` (intercept_quit).
            let set_delegate: MsgVoidId = std::mem::transmute(msg_send());
            set_delegate(app, sel(b"setDelegate:\0"), menu_target());
            // #518: «Reducir transparencia» — el aviso llega por el centro de NSWorkspace (no
            // por el de la app) cada vez que cambia cualquier opción de pantalla.
            #[link(name = "AppKit", kind = "framework")]
            unsafe extern "C" {
                static NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification: Id;
            }
            super::reduce_transparency_baseline();
            let get: MsgId = std::mem::transmute(msg_send());
            let observe: unsafe extern "C" fn(Id, Sel, Id, Sel, Id, Id) = std::mem::transmute(msg_send());
            let center = get(get(cls(b"NSWorkspace\0"), sel(b"sharedWorkspace\0")), sel(b"notificationCenter\0"));
            observe(
                center,
                sel(b"addObserver:selector:name:object:\0"),
                menu_target(),
                sel(b"rayDisplayOptionsChanged:\0"),
                NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
                std::ptr::null_mut(),
            );
            // #577: la apariencia del sistema — el aviso es una notificación DISTRIBUIDA.
            super::system_appearance_baseline();
            let distributed = get(cls(b"NSDistributedNotificationCenter\0"), sel(b"defaultCenter\0"));
            observe(
                distributed,
                sel(b"addObserver:selector:name:object:\0"),
                menu_target(),
                sel(b"raySystemAppearanceChanged:\0"),
                nsstring("AppleInterfaceThemeChangedNotification"),
                std::ptr::null_mut(),
            );
            // M148: el menú ESTÁNDAR, automático. Sin menú principal, los key equivalents no
            // viajan (⌘C/⌘V/⌘X muertos en los campos de texto del webview — el bug real que
            // esto arregla). Item 0 = menú de la app POR POSICIÓN (Hide ⌘H, Quit ⌘Q); Edit
            // completo con targets NIL (responder chain → el webview los atiende) + ⌘W que
            // desemboca en el windowWillClose: existente (evento closed).
            let main_menu = build_standard_menu(app);
            MAIN_MENU.store(main_menu as usize, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }

    /// La barra de menús viva del proceso (para que `add_menu` appendee), como usize opaco.
    static MAIN_MENU: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    // Un NSMenuItem `title` con action/keyEquivalent (target nil = responder chain), añadido a
    // `menu`. `key` en minúscula = ⌘+tecla; en MAYÚSCULA AppKit añade ⇧ solo (no tocar el mask).
    unsafe fn add_std_item(menu: Id, title: &str, action: &[u8], key: &str) {
        unsafe {
            let alloc: MsgId = std::mem::transmute(msg_send());
            let init: MsgMenuItemInit = std::mem::transmute(msg_send());
            let add: MsgVoidId = std::mem::transmute(msg_send());
            let item = init(
                alloc(cls(b"NSMenuItem\0"), sel(b"alloc\0")),
                sel(b"initWithTitle:action:keyEquivalent:\0"),
                nsstring(title),
                sel(action),
                nsstring(key),
            );
            add(menu, sel(b"addItem:\0"), item);
        }
    }

    // Construye [NSApp setMainMenu:] con el menú de la app + Edit. Corre en el hilo 1, con la
    // app viva, antes de [NSApp run].
    unsafe fn build_standard_menu(app: Id) -> Id {
        unsafe {
            let alloc: MsgId = std::mem::transmute(msg_send());
            let init: MsgId = std::mem::transmute(msg_send());
            let init_title: MsgIdId = std::mem::transmute(msg_send());
            let add: MsgVoidId = std::mem::transmute(msg_send());
            let set_submenu: MsgVoidId = std::mem::transmute(msg_send());
            let set_main: MsgVoidId = std::mem::transmute(msg_send());

            let main_menu = init(alloc(cls(b"NSMenu\0"), sel(b"alloc\0")), sel(b"init\0"));
            // Menú de la app (item 0; el título lo pone el sistema).
            let app_item = init(alloc(cls(b"NSMenuItem\0"), sel(b"alloc\0")), sel(b"init\0"));
            add(main_menu, sel(b"addItem:\0"), app_item);
            let app_menu = init(alloc(cls(b"NSMenu\0"), sel(b"alloc\0")), sel(b"init\0"));
            add_std_item(app_menu, "Hide", b"hide:\0", "h");
            add_std_item(app_menu, "Quit", b"terminate:\0", "q");
            set_submenu(app_item, sel(b"setSubmenu:\0"), app_menu);
            // Edit: el portapapeles/undo del webview viven aquí. El item de la barra lleva su
            // propio título (action nil: solo cuelga el submenú).
            let item_init: MsgMenuItemInit = std::mem::transmute(msg_send());
            let edit_item = item_init(
                alloc(cls(b"NSMenuItem\0"), sel(b"alloc\0")),
                sel(b"initWithTitle:action:keyEquivalent:\0"),
                nsstring("Edit"),
                std::ptr::null_mut(),
                nsstring(""),
            );
            add(main_menu, sel(b"addItem:\0"), edit_item);
            let edit_menu = init_title(
                alloc(cls(b"NSMenu\0"), sel(b"alloc\0")),
                sel(b"initWithTitle:\0"),
                nsstring("Edit"),
            );
            add_std_item(edit_menu, "Undo", b"undo:\0", "z");
            add_std_item(edit_menu, "Redo", b"redo:\0", "Z");
            add_std_item(edit_menu, "Cut", b"cut:\0", "x");
            add_std_item(edit_menu, "Copy", b"copy:\0", "c");
            add_std_item(edit_menu, "Paste", b"paste:\0", "v");
            add_std_item(edit_menu, "Select All", b"selectAll:\0", "a");
            add_std_item(edit_menu, "Close Window", b"performClose:\0", "w");
            set_submenu(edit_item, sel(b"setSubmenu:\0"), edit_menu);

            set_main(app, sel(b"setMainMenu:\0"), main_menu);
            main_menu
        }
    }

    /// `[NSApp run]` — no retorna.
    pub(super) fn run_app() {
        unsafe {
            let shared: MsgId = std::mem::transmute(msg_send());
            let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
            let run: MsgVoid = std::mem::transmute(msg_send());
            run(app, sel(b"run\0"));
        }
    }

    /// La clase delegate (una por proceso): NSObject + `windowWillClose:` → evento `closed`.
    /// M226: tareas del esquema en vuelo y canceladas (punteros de WKURLSchemeTask). Todo
    /// acceso ocurre en el hilo principal (start/stop y las entregas por `on_main`), así que
    /// el conjunto es consistente sin más disciplina; el hilo lector solo lo consulta.
    fn scheme_tasks() -> &'static std::sync::Mutex<(std::collections::HashSet<usize>, std::collections::HashSet<usize>)> {
        static T: std::sync::OnceLock<std::sync::Mutex<(std::collections::HashSet<usize>, std::collections::HashSet<usize>)>> = std::sync::OnceLock::new();
        T.get_or_init(|| std::sync::Mutex::new((std::collections::HashSet::new(), std::collections::HashSet::new())))
    }

    fn scheme_cancelled(task: usize) -> bool {
        scheme_tasks().lock().unwrap().1.contains(&task)
    }

    /// M226: el objeto WKURLSchemeHandler (singleton). `webView:startURLSchemeTask:` resuelve la
    /// petición con `scheme::serve` (puro), retiene la tarea y lanza un hilo que lee el cuerpo por
    /// trozos y lo entrega en el hilo principal (`didReceiveResponse:`/`didReceiveData:`/
    /// `didFinish`); `webView:stopURLSchemeTask:` marca la tarea y el lector para. WebKit lanza una
    /// excepción si se entrega a una tarea parada: cada entrega comprueba la marca en el hilo
    /// principal, donde también corre stop — sin carrera posible.
    fn scheme_handler() -> Id {
        static HANDLER: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *HANDLER.get_or_init(|| {
            extern "C" fn start_task(_this: Id, _sel: Sel, _webview: Id, task: Id) {
                // SAFETY: el run loop entrega una tarea válida en el hilo principal.
                let (url, method, range, inm) = unsafe {
                    let get: MsgId = std::mem::transmute(msg_send());
                    let get_h: MsgIdId = std::mem::transmute(msg_send());
                    let utf8: MsgCStr = std::mem::transmute(msg_send());
                    let plain: MsgVoid = std::mem::transmute(msg_send());
                    let text = |o: Id| -> Option<String> {
                        if o.is_null() { return None; }
                        let c = utf8(o, sel(b"UTF8String\0"));
                        if c.is_null() { None } else { Some(std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned()) }
                    };
                    let req = get(task, sel(b"request\0"));
                    let url = text(get(get(req, sel(b"URL\0")), sel(b"absoluteString\0"))).unwrap_or_default();
                    let method = text(get(req, sel(b"HTTPMethod\0"))).unwrap_or_else(|| "GET".to_string());
                    let range = text(get_h(req, sel(b"valueForHTTPHeaderField:\0"), nsstring("Range")));
                    let inm = text(get_h(req, sel(b"valueForHTTPHeaderField:\0"), nsstring("If-None-Match")));
                    plain(task, sel(b"retain\0"));
                    (url, method, range, inm)
                };
                let task_u = task as usize;
                scheme_tasks().lock().unwrap().0.insert(task_u);
                let resp = super::scheme::serve(&url, &method, range.as_deref(), inm.as_deref());
                std::thread::spawn(move || {
                    let status = resp.status as i64;
                    let headers = resp.headers.clone();
                    on_main(move || unsafe {
                        if scheme_cancelled(task_u) { return; }
                        let get: MsgId = std::mem::transmute(msg_send());
                        let alloc: MsgId = std::mem::transmute(msg_send());
                        let set_kv: MsgVoidIdId = std::mem::transmute(msg_send());
                        let set_id: MsgVoidId = std::mem::transmute(msg_send());
                        let plain: MsgVoid = std::mem::transmute(msg_send());
                        let init: MsgInitHttpResponse = std::mem::transmute(msg_send());
                        let task = task_u as Id;
                        let url = get(get(task, sel(b"request\0")), sel(b"URL\0"));
                        let dict = get(cls(b"NSMutableDictionary\0"), sel(b"dictionary\0"));
                        for (k, v) in &headers {
                            set_kv(dict, sel(b"setObject:forKey:\0"), nsstring(v), nsstring(k));
                        }
                        let response = init(
                            alloc(cls(b"NSHTTPURLResponse\0"), sel(b"alloc\0")),
                            sel(b"initWithURL:statusCode:HTTPVersion:headerFields:\0"),
                            url,
                            status,
                            nsstring("HTTP/1.1"),
                            dict,
                        );
                        set_id(task, sel(b"didReceiveResponse:\0"), response);
                        plain(response, sel(b"release\0"));
                    });
                    let deliver = |bytes: Vec<u8>| {
                        on_main(move || unsafe {
                            if scheme_cancelled(task_u) { return; }
                            let data_with: MsgDataBytes = std::mem::transmute(msg_send());
                            let set_id: MsgVoidId = std::mem::transmute(msg_send());
                            let data = data_with(cls(b"NSData\0"), sel(b"dataWithBytes:length:\0"), bytes.as_ptr(), bytes.len());
                            set_id(task_u as Id, sel(b"didReceiveData:\0"), data);
                        });
                    };
                    match resp.body {
                        super::scheme::Body::Empty => {}
                        super::scheme::Body::Bytes(b, start, len) => {
                            let (s, e) = (start as usize, (start + len) as usize);
                            for chunk in b[s..e].chunks(super::scheme::CHUNK) {
                                if scheme_cancelled(task_u) { break; }
                                deliver(chunk.to_vec());
                            }
                        }
                        super::scheme::Body::File { path, start, len } => {
                            let mut off = 0u64;
                            loop {
                                if scheme_cancelled(task_u) { break; }
                                match super::scheme::read_chunk(&path, start, len, off) {
                                    Ok(c) if c.is_empty() => break,
                                    Ok(c) => { off += c.len() as u64; deliver(c); }
                                    Err(_) => break,
                                }
                            }
                        }
                    }
                    on_main(move || unsafe {
                        let plain: MsgVoid = std::mem::transmute(msg_send());
                        let cancelled = scheme_cancelled(task_u);
                        if !cancelled {
                            plain(task_u as Id, sel(b"didFinish\0"));
                        }
                        let mut t = scheme_tasks().lock().unwrap();
                        t.0.remove(&task_u);
                        t.1.remove(&task_u);
                        drop(t);
                        plain(task_u as Id, sel(b"release\0"));
                    });
                });
            }
            extern "C" fn stop_task(_this: Id, _sel: Sel, _webview: Id, task: Id) {
                let task_u = task as usize;
                let mut t = scheme_tasks().lock().unwrap();
                if t.0.contains(&task_u) {
                    t.1.insert(task_u);
                }
            }
            unsafe {
                let cls_new = objc_allocateClassPair(cls(b"NSObject\0"), c"RayURLSchemeHandler".as_ptr(), 0);
                class_addMethod(
                    cls_new,
                    sel(b"webView:startURLSchemeTask:\0"),
                    start_task as extern "C" fn(Id, Sel, Id, Id) as *const c_void,
                    c"v@:@@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"webView:stopURLSchemeTask:\0"),
                    stop_task as extern "C" fn(Id, Sel, Id, Id) as *const c_void,
                    c"v@:@@".as_ptr(),
                );
                objc_registerClassPair(cls_new);
                let alloc: MsgId = std::mem::transmute(msg_send());
                let init: MsgId = std::mem::transmute(msg_send());
                init(alloc(cls_new, sel(b"alloc\0")), sel(b"init\0")) as usize
            }
        }) as Id
    }

    // ── ray-sublime #436: archivos soltados sobre la ventana ────────────────────────────────
    //
    // WKWebView es el destino del arrastre y entrega la suelta a la página SIN la ruta (por
    // seguridad). `RayWebView` (subclase) intercepta las sueltas de archivos en las ventanas
    // que lo pidieron (`accept_drops`): emite un evento `drop` con las rutas y el punto, y no
    // se la pasa a la página. En el resto de casos delega en WKWebView.

    /// Los webviews que aceptan sueltas de archivos.
    fn drop_views() -> &'static std::sync::Mutex<std::collections::HashSet<usize>> {
        static V: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<usize>>> = std::sync::OnceLock::new();
        V.get_or_init(Default::default)
    }

    pub(super) fn accept_drops(webview: usize, on: bool) {
        let mut views = drop_views().lock().unwrap();
        if on {
            views.insert(webview);
        } else {
            views.remove(&webview);
        }
    }

    #[repr(C)]
    struct ObjcSuper {
        receiver: Id,
        class: Id,
    }
    unsafe extern "C" {
        fn objc_msgSendSuper();
    }

    /// Las rutas de los archivos que trae el arrastre `info` (vacío si no trae archivos).
    unsafe fn dragged_paths(info: Id) -> Vec<String> {
        // SAFETY (de todo el cuerpo): mensajes estándar de NSDraggingInfo/NSPasteboard/NSURL en
        // el hilo principal, sobre objetos que AppKit entrega vivos durante el arrastre.
        unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let with_obj: MsgIdId = std::mem::transmute(msg_send());
            let read: unsafe extern "C" fn(Id, Sel, Id, Id) -> Id = std::mem::transmute(msg_send());
            let count: unsafe extern "C" fn(Id, Sel) -> usize = std::mem::transmute(msg_send());
            let at: unsafe extern "C" fn(Id, Sel, usize) -> Id = std::mem::transmute(msg_send());
            let is_file: unsafe extern "C" fn(Id, Sel) -> u8 = std::mem::transmute(msg_send());
            let utf8: unsafe extern "C" fn(Id, Sel) -> *const std::ffi::c_char = std::mem::transmute(msg_send());
            let pasteboard = get(info, sel(b"draggingPasteboard\0"));
            if pasteboard.is_null() {
                return Vec::new();
            }
            let classes = with_obj(cls(b"NSArray\0"), sel(b"arrayWithObject:\0"), cls(b"NSURL\0"));
            let urls = read(pasteboard, sel(b"readObjectsForClasses:options:\0"), classes, std::ptr::null_mut());
            if urls.is_null() {
                return Vec::new();
            }
            let mut paths = Vec::new();
            for i in 0..count(urls, sel(b"count\0")) {
                let url = at(urls, sel(b"objectAtIndex:\0"), i);
                if url.is_null() || is_file(url, sel(b"isFileURL\0")) == 0 {
                    continue;
                }
                let path = get(url, sel(b"path\0"));
                if path.is_null() {
                    continue;
                }
                let c = utf8(path, sel(b"UTF8String\0"));
                if !c.is_null() {
                    paths.push(std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned());
                }
            }
            paths
        }
    }

    /// ¿Trae archivos el arrastre `info`? Mira solo los TIPOS del portapapeles del arrastre:
    /// `draggingUpdated:` llega con cada movimiento del ratón, y leer todas las rutas ahí
    /// hacía tartamudear un arrastre de miles de archivos.
    unsafe fn carries_files(info: Id) -> bool {
        // SAFETY: mensajes estándar de NSDraggingInfo/NSPasteboard/NSArray en el hilo principal.
        unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let contains: unsafe extern "C" fn(Id, Sel, Id) -> u8 = std::mem::transmute(msg_send());
            let plain: unsafe extern "C" fn(Id, Sel) = std::mem::transmute(msg_send());
            let pasteboard = get(info, sel(b"draggingPasteboard\0"));
            if pasteboard.is_null() {
                return false;
            }
            let types = get(pasteboard, sel(b"types\0"));
            if types.is_null() {
                return false;
            }
            let file_url = nsstring("public.file-url");
            let found = contains(types, sel(b"containsObject:\0"), file_url) != 0;
            plain(file_url, sel(b"release\0"));
            found
        }
    }

    /// ¿Intercepta esta vista la suelta `info`? Solo si lo pidió y el arrastre trae archivos.
    unsafe fn takes_drop(this: Id, info: Id) -> bool {
        let asked = drop_views().lock().unwrap().contains(&(this as usize));
        asked && unsafe { carries_files(info) }
    }

    extern "C" fn web_dragging(this: Id, cmd: Sel, info: Id) -> usize {
        // SAFETY: `this` es el RayWebView que recibe el mensaje; si no es nuestra suelta se
        // delega en WKWebView con el mismo selector.
        unsafe {
            if takes_drop(this, info) {
                return 1; // NSDragOperationCopy
            }
            let sup = ObjcSuper { receiver: this, class: cls(b"WKWebView\0") };
            let call: unsafe extern "C" fn(*const ObjcSuper, Sel, Id) -> usize = std::mem::transmute(objc_msgSendSuper as unsafe extern "C" fn() as *const c_void);
            call(&sup, cmd, info)
        }
    }

    extern "C" fn web_perform_drop(this: Id, cmd: Sel, info: Id) -> bool {
        // SAFETY: como `web_dragging`; el punto llega en coordenadas de la ventana y se pasa a
        // las de la vista (origen arriba a la izquierda, como la página).
        unsafe {
            if !takes_drop(this, info) {
                let sup = ObjcSuper { receiver: this, class: cls(b"WKWebView\0") };
                let call: unsafe extern "C" fn(*const ObjcSuper, Sel, Id) -> bool = std::mem::transmute(objc_msgSendSuper as unsafe extern "C" fn() as *const c_void);
                return call(&sup, cmd, info);
            }
            let paths = dragged_paths(info);
            if paths.is_empty() {
                return false; // el arrastre anunciaba archivos y no trae ninguno legible
            }
            let location: MsgPoint = std::mem::transmute(msg_send());
            let convert: unsafe extern "C" fn(Id, Sel, CGPoint, Id) -> CGPoint = std::mem::transmute(msg_send());
            let flipped: unsafe extern "C" fn(Id, Sel) -> u8 = std::mem::transmute(msg_send());
            let rect_of: MsgRect = std::mem::transmute(msg_send());
            let in_window = location(info, sel(b"draggingLocation\0"));
            let p = convert(this, sel(b"convertPoint:fromView:\0"), in_window, std::ptr::null_mut());
            let y = if flipped(this, sel(b"isFlipped\0")) != 0 { p.y } else { rect_of(this, sel(b"bounds\0")).h - p.y };
            let id = {
                let map = super::windows().lock().unwrap();
                map.iter().find_map(|(id, w)| match &w.win {
                    Win::Mac { webview, .. } if *webview == this as usize => Some(*id),
                    _ => None,
                })
            };
            if let Some(id) = id {
                super::push_event("drop", id, &format!("{},{}\n{}", p.x.round() as i64, y.round() as i64, paths.join("\n")));
            }
            true
        }
    }

    /// ray-sublime #614: el menú contextual propio del webview trae «Reload» (y «Back» y
    /// «Forward» si hay historial), que recargan o cambian la página entera de la app. Se
    /// quitan aquí, justo antes de que el menú se abra; el resto (texto, Look Up, Services,
    /// «Inspect Element» con devtools) queda como lo arma WebKit.
    extern "C" fn web_will_open_menu(this: Id, cmd: Sel, menu: Id, event: Id) {
        // SAFETY: `this` es el RayWebView y `menu` el NSMenu que AppKit va a abrir; primero
        // corre la implementación de WKWebView, luego se quitan elementos por su identificador.
        unsafe {
            let sup = ObjcSuper { receiver: this, class: cls(b"WKWebView\0") };
            let call: unsafe extern "C" fn(*const ObjcSuper, Sel, Id, Id) = std::mem::transmute(objc_msgSendSuper as unsafe extern "C" fn() as *const c_void);
            call(&sup, cmd, menu, event);
            if menu.is_null() {
                return;
            }
            strip_navigation_items(menu);
            // ray-sublime #615: los elementos de la app, al final del menú del sistema.
            let id = {
                let map = super::windows().lock().unwrap();
                map.iter().find_map(|(id, w)| match &w.win {
                    Win::Mac { webview, .. } if *webview == this as usize && !w.closed => Some(*id),
                    Win::View { mac: Some(handles), .. } if handles.webview == this as usize && !w.closed => Some(*id),
                    _ => None,
                })
            };
            let specs = id.and_then(|id| super::context_items().lock().unwrap().get(&id).cloned()).unwrap_or_default();
            append_context_items(menu, &specs);
        }
    }

    /// Añade a `menu` (el contextual del webview, a punto de abrirse) los elementos de la app,
    /// tras un separador si el menú traía algo. Los del clic anterior salen del registro por
    /// tag: su menú ya se cerró.
    unsafe fn append_context_items(menu: Id, specs: &[super::MenuItemSpec]) {
        static PREVIOUS: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
        let mut previous = PREVIOUS.lock().unwrap();
        if !previous.is_empty() {
            let mut reg = items_by_tag().lock().unwrap();
            for v in reg.values_mut() {
                v.retain(|p| !previous.contains(p));
            }
            reg.retain(|_, v| !v.is_empty());
            previous.clear();
        }
        if specs.is_empty() {
            return;
        }
        // SAFETY: `menu` es un NSMenu vivo en el hilo principal; mensajes estándar de AppKit.
        unsafe {
            let count: MsgI64 = std::mem::transmute(msg_send());
            let get: MsgId = std::mem::transmute(msg_send());
            let add: MsgVoidId = std::mem::transmute(msg_send());
            let submenu_of: MsgId = std::mem::transmute(msg_send());
            let set_action: unsafe extern "C" fn(Id, Sel, Sel) = std::mem::transmute(msg_send());
            if count(menu, sel(b"numberOfItems\0")) > 0 {
                add(menu, sel(b"addItem:\0"), get(cls(b"NSMenuItem\0"), sel(b"separatorItem\0")));
            }
            let target = menu_target();
            for spec in specs {
                let item = make_item(target, spec, sel(b"rayMenuAction:\0"));
                // El menú de WebKit puede validar sus elementos por la acción: sin acción, un
                // elemento apagado queda apagado valide o no.
                if !spec.enabled && !spec.submenu {
                    set_action(item, sel(b"setAction:\0"), std::ptr::null_mut());
                }
                add(menu, sel(b"addItem:\0"), item);
                previous.push(item as usize);
                let sub = submenu_of(item, sel(b"submenu\0"));
                if !sub.is_null() {
                    collect_items(sub, &mut previous);
                }
            }
        }
    }

    /// ray-minutauro #613: el diálogo de impresión del sistema para la página de `webview`, como
    /// hoja de su ventana. WKWebView da la operación (macOS 11+); la vista de la operación
    /// necesita un marco o sale en blanco.
    pub(super) fn print_page(webview: usize) {
        on_main(move || {
            // SAFETY: mensajes estándar de AppKit/WebKit en el hilo principal; el webview se
            // comprueba vivo por su fila antes de tocarlo.
            unsafe {
                let alive = super::windows().lock().unwrap().values().any(|w| {
                    !w.closed
                        && match &w.win {
                            Win::Mac { webview: wv, .. } => *wv == webview,
                            Win::View { mac: Some(handles), .. } => handles.webview == webview,
                            _ => false,
                        }
                });
                if !alive {
                    return;
                }
                let wv = webview as Id;
                let get: MsgId = std::mem::transmute(msg_send());
                let get_with: MsgIdId = std::mem::transmute(msg_send());
                let responds: MsgBoolSel = std::mem::transmute(msg_send());
                let rect_of: MsgRect = std::mem::transmute(msg_send());
                let set_frame: unsafe extern "C" fn(Id, Sel, CGRect) = std::mem::transmute(msg_send());
                let run: unsafe extern "C" fn(Id, Sel, Id, Id, Sel, *mut c_void) = std::mem::transmute(msg_send());
                let window = get(wv, sel(b"window\0"));
                if window.is_null() || responds(wv, sel(b"respondsToSelector:\0"), sel(b"printOperationWithPrintInfo:\0")) == 0 {
                    return;
                }
                let info = get(cls(b"NSPrintInfo\0"), sel(b"sharedPrintInfo\0"));
                let operation = get_with(wv, sel(b"printOperationWithPrintInfo:\0"), info);
                if operation.is_null() {
                    return;
                }
                let view = get(operation, sel(b"view\0"));
                if !view.is_null() {
                    set_frame(view, sel(b"setFrame:\0"), rect_of(wv, sel(b"bounds\0")));
                }
                run(
                    operation,
                    sel(b"runOperationModalForWindow:delegate:didRunSelector:contextInfo:\0"),
                    window,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
        });
    }

    /// Quita de `menu` los elementos de navegación de WebKit y los separadores que dejan sueltos.
    unsafe fn strip_navigation_items(menu: Id) {
        // SAFETY: `menu` es un NSMenu vivo; mensajes estándar de NSMenu y NSMenuItem.
        unsafe {
            let count: unsafe extern "C" fn(Id, Sel) -> i64 = std::mem::transmute(msg_send());
            let item_at: unsafe extern "C" fn(Id, Sel, i64) -> Id = std::mem::transmute(msg_send());
            let remove_at: unsafe extern "C" fn(Id, Sel, i64) = std::mem::transmute(msg_send());
            let get: MsgId = std::mem::transmute(msg_send());
            let equal: MsgBoolId = std::mem::transmute(msg_send());
            let is: MsgBool = std::mem::transmute(msg_send());
            let navigation = ["WKMenuItemIdentifierReload", "WKMenuItemIdentifierGoBack", "WKMenuItemIdentifierGoForward"].map(|name| nsstring(name));
            let mut i = count(menu, sel(b"numberOfItems\0")) - 1;
            while i >= 0 {
                let identifier = get(item_at(menu, sel(b"itemAtIndex:\0"), i), sel(b"identifier\0"));
                if !identifier.is_null() && navigation.iter().any(|&name| equal(identifier, sel(b"isEqualToString:\0"), name) != 0) {
                    remove_at(menu, sel(b"removeItemAtIndex:\0"), i);
                }
                i -= 1;
            }
            let release: MsgVoid = std::mem::transmute(msg_send());
            for name in navigation {
                release(name, sel(b"release\0"));
            }
            // Los separadores que quedaron sueltos: al principio, al final o dos seguidos.
            let separator_at = |i: i64| is(item_at(menu, sel(b"itemAtIndex:\0"), i), sel(b"isSeparatorItem\0")) != 0;
            let mut i = count(menu, sel(b"numberOfItems\0")) - 1;
            while i >= 0 {
                let last = count(menu, sel(b"numberOfItems\0")) - 1;
                if separator_at(i) && (i == 0 || i == last || separator_at(i - 1)) {
                    remove_at(menu, sel(b"removeItemAtIndex:\0"), i);
                }
                i -= 1;
            }
        }
    }

    /// La clase del webview: WKWebView con las sueltas de archivos interceptables y el menú
    /// contextual sin navegación.
    fn webview_class() -> Id {
        static CLASS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *CLASS.get_or_init(|| {
            // SAFETY: registro de una subclase con métodos de firma `Q@:@` / `B@:@`, una vez.
            unsafe {
                let class = objc_allocateClassPair(cls(b"WKWebView\0"), c"RayWebView".as_ptr(), 0);
                if class.is_null() {
                    return cls(b"WKWebView\0") as usize;
                }
                let dragging = web_dragging as extern "C" fn(Id, Sel, Id) -> usize as *const c_void;
                class_addMethod(class, sel(b"draggingEntered:\0"), dragging, c"Q@:@".as_ptr());
                class_addMethod(class, sel(b"draggingUpdated:\0"), dragging, c"Q@:@".as_ptr());
                class_addMethod(class, sel(b"performDragOperation:\0"), web_perform_drop as extern "C" fn(Id, Sel, Id) -> bool as *const c_void, c"B@:@".as_ptr());
                class_addMethod(class, sel(b"willOpenMenu:withEvent:\0"), web_will_open_menu as extern "C" fn(Id, Sel, Id, Id) as *const c_void, c"v@:@@".as_ptr());
                objc_registerClassPair(class);
                class as usize
            }
        }) as Id
    }

    /// El id del programa de una NSWindow viva (solo entradas Mac del registro), o None.
    fn window_id_of(win: Id) -> Option<i64> {
        let map = super::windows().lock().unwrap();
        map.iter().find_map(|(id, w)| match &w.win {
            Win::Mac { window, .. } if *window == win as usize => Some(*id),
            _ => None,
        })
    }

    /// M252: el id de la ventana clave de la app (`[NSApp keyWindow]`), o 0. Hilo principal.
    fn key_window_id() -> i64 {
        // SAFETY: mensajes estándar de NSApplication en el hilo principal.
        let key = unsafe {
            let shared: MsgId = std::mem::transmute(msg_send());
            let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
            if app.is_null() {
                return 0;
            }
            shared(app, sel(b"keyWindow\0"))
        };
        if key.is_null() { 0 } else { window_id_of(key).unwrap_or(0) }
    }

    /// Las opciones de presentación de una ventana en pantalla completa: las que AppKit propone
    /// más `AutoHideToolbar`. AppKit solo admite esa opción junto a `FullScreen` y
    /// `AutoHideMenuBar` (una combinación inválida lanza una excepción): si falta alguna de las
    /// dos, lo propuesto se devuelve tal cual.
    fn fullscreen_options(proposed: u64) -> u64 {
        let needed = NS_PRESENTATION_FULL_SCREEN | NS_PRESENTATION_AUTO_HIDE_MENU_BAR;
        if proposed & needed == needed {
            proposed | NS_PRESENTATION_AUTO_HIDE_TOOLBAR
        } else {
            proposed
        }
    }

    #[cfg(test)]
    mod context_menu_tests {
        use super::*;

        /// ray-sublime #614: del menú contextual del webview salen «Reload», «Back» y «Forward»
        /// con los separadores que dejan sueltos; lo demás queda en su orden.
        #[test]
        fn navigation_items_leave_the_webview_context_menu() {
            // SAFETY: un NSMenu construido aquí, sin mostrarlo; mensajes estándar de AppKit.
            let left = |identifiers: &[&str]| unsafe {
                let new: MsgId = std::mem::transmute(msg_send());
                let add: MsgVoidId = std::mem::transmute(msg_send());
                let set: MsgVoidId = std::mem::transmute(msg_send());
                let menu = new(cls(b"NSMenu\0"), sel(b"new\0"));
                for identifier in identifiers {
                    let item = if *identifier == "-" {
                        new(cls(b"NSMenuItem\0"), sel(b"separatorItem\0"))
                    } else {
                        let item = new(cls(b"NSMenuItem\0"), sel(b"new\0"));
                        set(item, sel(b"setIdentifier:\0"), nsstring(identifier));
                        item
                    };
                    add(menu, sel(b"addItem:\0"), item);
                }
                strip_navigation_items(menu);
                let count: unsafe extern "C" fn(Id, Sel) -> i64 = std::mem::transmute(msg_send());
                let item_at: unsafe extern "C" fn(Id, Sel, i64) -> Id = std::mem::transmute(msg_send());
                let get: MsgId = std::mem::transmute(msg_send());
                let is: MsgBool = std::mem::transmute(msg_send());
                let utf8: MsgCStr = std::mem::transmute(msg_send());
                (0..count(menu, sel(b"numberOfItems\0")))
                    .map(|i| {
                        let item = item_at(menu, sel(b"itemAtIndex:\0"), i);
                        if is(item, sel(b"isSeparatorItem\0")) != 0 {
                            return "-".to_string();
                        }
                        let identifier = get(item, sel(b"identifier\0"));
                        std::ffi::CStr::from_ptr(utf8(identifier, sel(b"UTF8String\0"))).to_string_lossy().into_owned()
                    })
                    .collect::<Vec<_>>()
            };
            // Lo que ve ray-sublime sobre un panel vacío: solo «Reload», y con devtools el inspector.
            assert!(left(&["WKMenuItemIdentifierReload"]).is_empty());
            assert_eq!(left(&["WKMenuItemIdentifierReload", "-", "WKMenuItemIdentifierInspectElement"]), ["WKMenuItemIdentifierInspectElement"]);
            assert_eq!(
                left(&["WKMenuItemIdentifierGoBack", "WKMenuItemIdentifierGoForward", "WKMenuItemIdentifierReload", "-", "WKMenuItemIdentifierLookUp", "-", "WKMenuItemIdentifierCopy"]),
                ["WKMenuItemIdentifierLookUp", "-", "WKMenuItemIdentifierCopy"]
            );
            assert_eq!(
                left(&["WKMenuItemIdentifierLookUp", "-", "WKMenuItemIdentifierReload", "-", "WKMenuItemIdentifierCopy", "-"]),
                ["WKMenuItemIdentifierLookUp", "-", "WKMenuItemIdentifierCopy"]
            );
            let untouched = ["WKMenuItemIdentifierCopy", "-", "WKMenuItemIdentifierPaste"];
            assert_eq!(left(&untouched), untouched);
        }

        /// ray-sublime #615: los elementos de la app van al final del menú del webview, tras un
        /// separador solo si el menú traía algo; uno apagado queda sin acción.
        #[test]
        fn the_app_items_go_after_the_system_ones() {
            let spec = |tag: &str, label: &str, enabled: bool| super::super::MenuItemSpec {
                tag: tag.to_string(),
                label: label.to_string(),
                shortcut: String::new(),
                icon: String::new(),
                enabled,
                checked: false,
                submenu: false,
                children: Vec::new(),
                shortcut_label: String::new(),
            };
            // SAFETY: NSMenus construidos aquí, sin mostrarlos; mensajes estándar de AppKit.
            unsafe {
                let new: MsgId = std::mem::transmute(msg_send());
                let add: MsgVoidId = std::mem::transmute(msg_send());
                let set: MsgVoidId = std::mem::transmute(msg_send());
                let count: MsgI64 = std::mem::transmute(msg_send());
                let item_at: MsgIdI64 = std::mem::transmute(msg_send());
                let get: MsgId = std::mem::transmute(msg_send());
                let is: MsgBool = std::mem::transmute(msg_send());
                let utf8: MsgCStr = std::mem::transmute(msg_send());
                let action: unsafe extern "C" fn(Id, Sel) -> Sel = std::mem::transmute(msg_send());
                let titles = |menu: Id| -> Vec<String> {
                    (0..count(menu, sel(b"numberOfItems\0")))
                        .map(|i| {
                            let item = item_at(menu, sel(b"itemAtIndex:\0"), i);
                            if is(item, sel(b"isSeparatorItem\0")) != 0 {
                                return "-".to_string();
                            }
                            std::ffi::CStr::from_ptr(utf8(get(item, sel(b"title\0")), sel(b"UTF8String\0"))).to_string_lossy().into_owned()
                        })
                        .collect()
                };
                let specs = [spec("convert", "Convert", true), spec("off", "Unavailable", false)];
                let system = new(cls(b"NSMenu\0"), sel(b"new\0"));
                let look_up = new(cls(b"NSMenuItem\0"), sel(b"new\0"));
                set(look_up, sel(b"setTitle:\0"), nsstring("Look Up"));
                add(system, sel(b"addItem:\0"), look_up);
                append_context_items(system, &specs);
                assert_eq!(titles(system), ["Look Up", "-", "Convert", "Unavailable"]);
                assert!(!action(item_at(system, sel(b"itemAtIndex:\0"), 2), sel(b"action\0")).is_null());
                assert!(action(item_at(system, sel(b"itemAtIndex:\0"), 3), sel(b"action\0")).is_null());
                // Un menú que se quedó vacío (solo traía «Reload») no gana un separador suelto.
                let empty = new(cls(b"NSMenu\0"), sel(b"new\0"));
                append_context_items(empty, &specs);
                assert_eq!(titles(empty), ["Convert", "Unavailable"]);
                // Sin elementos de la app el menú queda como estaba.
                let plain = new(cls(b"NSMenu\0"), sel(b"new\0"));
                append_context_items(plain, &[]);
                assert!(titles(plain).is_empty());
            }
        }
    }

    #[cfg(test)]
    mod fullscreen_tests {
        use super::*;

        /// rayreq #499: la toolbar se esconde solo si la barra de menús también, y el delegate
        /// de la ventana responde al selector por el que AppKit lo pregunta.
        #[test]
        fn the_toolbar_hides_in_full_screen_only_along_with_the_menu_bar() {
            let full_screen = NS_PRESENTATION_FULL_SCREEN;
            let auto_hide_dock = 1;
            let hiding = full_screen | auto_hide_dock | NS_PRESENTATION_AUTO_HIDE_MENU_BAR;
            assert_eq!(fullscreen_options(hiding), hiding | NS_PRESENTATION_AUTO_HIDE_TOOLBAR);
            let menu_bar_stays = full_screen | auto_hide_dock;
            assert_eq!(fullscreen_options(menu_bar_stays), menu_bar_stays);
            let not_full_screen = auto_hide_dock | NS_PRESENTATION_AUTO_HIDE_MENU_BAR;
            assert_eq!(fullscreen_options(not_full_screen), not_full_screen);
            // SAFETY: mensaje de clase estándar de NSObject sobre una clase recién registrada.
            let responds = unsafe {
                let responds: MsgBoolSel = std::mem::transmute(msg_send());
                responds(delegate_class(), sel(b"instancesRespondToSelector:\0"), sel(b"window:willUseFullScreenPresentationOptions:\0"))
            };
            assert!(responds != 0);
        }
    }

    fn delegate_class() -> Id {
        static CLASS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *CLASS.get_or_init(|| {
            // M441 (rayreq #316): el marco de la ventana de una NSNotification → evento `frame`.
            extern "C" fn window_frame_changed(_this: Id, _sel: Sel, notification: Id) {
                // SAFETY: el run loop entrega una NSNotification válida; `object` es la ventana.
                let win = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    object(notification, sel(b"object\0"))
                };
                if let Some(id) = window_id_of(win) {
                    super::push_frame_event(id, unsafe { frame_tuple(win) });
                }
            }
            // M441: `windowDidResize:`/`windowDidMove:` solo cuando NO es un redimensionado en vivo
            // (ese termina en `windowDidEndLiveResize:`): zoom, `set_size`/`set_position`,
            // pantalla completa, y el arrastre de la ventana (que no es un resize).
            extern "C" fn window_did_resize(this: Id, sel_: Sel, notification: Id) {
                // SAFETY: como arriba; `inLiveResize` es un mensaje estándar de NSWindow.
                let live = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    let is: MsgBool = std::mem::transmute(msg_send());
                    let win = object(notification, sel(b"object\0"));
                    !win.is_null() && is(win, sel(b"inLiveResize\0")) != 0
                };
                if !live {
                    window_frame_changed(this, sel_, notification);
                }
            }
            // rayreq #499: en pantalla completa AppKit esconde la barra de título pero deja la
            // toolbar a la vista, y la barra `compact`/`tall` ES una toolbar vacía: quedaba como
            // una franja opaca sobre la página. Con `AutoHideToolbar` se esconde con la barra de
            // menús, igual que la barra estándar. Una ventana sin toolbar se queda con lo propuesto.
            extern "C" fn fullscreen_presentation_options(_this: Id, _sel: Sel, window: Id, proposed: u64) -> u64 {
                // SAFETY: AppKit entrega la ventana que entra en pantalla completa; `toolbar` es
                // un mensaje estándar de NSWindow.
                let has_toolbar = unsafe {
                    let get: MsgId = std::mem::transmute(msg_send());
                    !window.is_null() && !get(window, sel(b"toolbar\0")).is_null()
                };
                let options = if has_toolbar { fullscreen_options(proposed) } else { proposed };
                if super::ui_trace() {
                    // Sin `eprintln!`: un stderr roto haría panic dentro de un callback de C.
                    use std::io::Write;
                    let _ = writeln!(std::io::stderr(), "[ui] full screen options {proposed:#x} -> {options:#x}");
                }
                options
            }
            // M252 (ray-sublime #76): `windowDidBecomeKey:` → ("focused", id, ""). Mismo mapa
            // ventana → id que el cierre.
            extern "C" fn window_did_become_key(_this: Id, _sel: Sel, notification: Id) {
                // SAFETY: el run loop entrega una NSNotification válida; `object` es la ventana.
                let win = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    object(notification, sel(b"object\0"))
                };
                // ray-surf #530: con la app ya activa, `makeKeyAndOrderFront:` la hace clave
                // DENTRO de la apertura, antes de que el mapa la conozca (la primera ventana no
                // lo sufría: pasa a clave más tarde, al activarse la app): su id sale de
                // `early_ids`.
                if let Some(id) = window_id_of(win).or_else(|| early_id(win as usize)) {
                    super::push_event("focused", id, "");
                }
            }
            // ray-webos #542: `windowDidEnterFullScreen:`/`windowDidExitFullScreen:` →
            // ("fullscreen", id, "true"/"false"). Llegan al acabar la animación, venga el cambio
            // de `set_fullscreen`, del botón verde o de ⌃⌘F.
            // ray-sublime #576: `windowWillEnterFullScreen:`/`windowWillExitFullScreen:` →
            // ("fullscreen_starting", id, "true"/"false") al EMPEZAR la animación (unos 650 ms
            // antes del "fullscreen" del final). Los semáforos de una ventana `full_content`
            // desaparecen y vuelven desde el primer fotograma: la página que les deja sitio
            // necesita enterarse aquí, no al acabar.
            extern "C" fn window_will_enter_full_screen(_this: Id, _sel: Sel, notification: Id) {
                // SAFETY: el run loop entrega una NSNotification válida; `object` es la ventana.
                let win = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    object(notification, sel(b"object\0"))
                };
                if let Some(id) = window_id_of(win) {
                    super::note_fullscreen_starting(id, true);
                }
            }
            extern "C" fn window_will_exit_full_screen(_this: Id, _sel: Sel, notification: Id) {
                // SAFETY: como arriba.
                let win = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    object(notification, sel(b"object\0"))
                };
                if let Some(id) = window_id_of(win) {
                    super::note_fullscreen_starting(id, false);
                }
            }
            // La transición puede FALLAR (pantalla bloqueada, otra transición en curso): no
            // habrá "fullscreen" final, así que se avisa de que la ventana vuelve a donde
            // estaba. Estos dos mensajes reciben la ventana, no una notificación.
            extern "C" fn window_did_fail_to_enter_full_screen(_this: Id, _sel: Sel, win: Id) {
                if let Some(id) = window_id_of(win) {
                    super::note_fullscreen_starting(id, false);
                }
            }
            extern "C" fn window_did_fail_to_exit_full_screen(_this: Id, _sel: Sel, win: Id) {
                if let Some(id) = window_id_of(win) {
                    super::note_fullscreen_starting(id, true);
                }
            }
            extern "C" fn window_did_enter_full_screen(_this: Id, _sel: Sel, notification: Id) {
                // SAFETY: el run loop entrega una NSNotification válida; `object` es la ventana.
                let win = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    object(notification, sel(b"object\0"))
                };
                if let Some(id) = window_id_of(win) {
                    super::note_fullscreen(id, true);
                }
            }
            extern "C" fn window_did_exit_full_screen(_this: Id, _sel: Sel, notification: Id) {
                // SAFETY: como arriba.
                let win = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    object(notification, sel(b"object\0"))
                };
                if let Some(id) = window_id_of(win) {
                    super::note_fullscreen(id, false);
                }
            }
            // M257: el cierre pedido por el USUARIO (botón rojo, ⌘W → performClose:) pregunta
            // antes: con `intercept_close` se emite `close_requested` y se responde NO (la
            // ventana sigue). `close(h)` va por `[window close]`, que no pasa por aquí.
            extern "C" fn window_should_close(_this: Id, _sel: Sel, sender: Id) -> bool {
                match window_id_of(sender) {
                    Some(id) => !super::close_requested(id),
                    None => true,
                }
            }
            // M257: ⌘Q / Quit del menú de la app → `applicationShouldTerminate:` (el delegate
            // de NSApp es esta misma instancia, ver init_app). Con `intercept_quit`: evento
            // `quit_requested` y NSTerminateCancel (0); si no, NSTerminateNow (1).
            extern "C" fn application_should_terminate(_this: Id, _sel: Sel, _app: Id) -> u64 {
                if super::quit_requested() { 0 } else { 1 }
            }
            // M370 (ray-sublime #120): lo que el sistema pide abrir — soltar sobre el icono del
            // Dock, «Abrir con», `open -a App ruta` — llega por Apple Event a
            // `application:openURLs:`, tanto al arrancar (tras finishLaunching, antes del primer
            // evento de usuario) como con la app ya corriendo. Un evento ("open", 0, ruta) por
            // URL, en orden; una URL que no es de archivo viaja como su texto absoluto.
            // M374 (ray-sublime #148): la app terminó de lanzarse — los `application:openURLs:`
            // del lanzamiento ya se entregaron (AppKit los envía antes de este mensaje).
            extern "C" fn application_did_finish_launching(_this: Id, _sel: Sel, _note: Id) {
                super::mark_launched();
            }
            // #518: cambió alguna opción de pantalla de accesibilidad.
            extern "C" fn display_options_changed(_this: Id, _sel: Sel, _note: Id) {
                super::reduce_transparency_changed();
            }
            // #577: el usuario cambió la apariencia del sistema (o el modo automático la cambió).
            extern "C" fn system_appearance_changed(_this: Id, _sel: Sel, _note: Id) {
                super::system_appearance_changed();
            }
            extern "C" fn application_open_urls(_this: Id, _sel: Sel, _app: Id, urls: Id) {
                // SAFETY: el run loop entrega un NSArray<NSURL> válido; se copia dentro del bloque.
                let paths: Vec<String> = unsafe {
                    let plain_id: MsgId = std::mem::transmute(msg_send());
                    let count: MsgI64 = std::mem::transmute(msg_send());
                    let at: MsgIdI64 = std::mem::transmute(msg_send());
                    let utf8: MsgCStr = std::mem::transmute(msg_send());
                    let is_file: MsgU64 = std::mem::transmute(msg_send());
                    let text_of = |obj: Id| -> Option<String> {
                        if obj.is_null() {
                            return None;
                        }
                        let c = utf8(obj, sel(b"UTF8String\0"));
                        (!c.is_null()).then(|| std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned())
                    };
                    let n = if urls.is_null() { 0 } else { count(urls, sel(b"count\0")) };
                    (0..n)
                        .filter_map(|i| {
                            let url = at(urls, sel(b"objectAtIndex:\0"), i);
                            if url.is_null() {
                                return None;
                            }
                            let sel_name = if is_file(url, sel(b"isFileURL\0")) & 0xff != 0 { b"path\0" as &[u8] } else { b"absoluteString\0" };
                            text_of(plain_id(url, sel(sel_name)))
                        })
                        .collect()
                };
                for p in paths {
                    super::push_event("open", 0, &p);
                }
            }
            // M371: una notificación pulsada → ("notification", 0, tag). Dos APIs: la moderna
            // (UNUserNotificationCenter, solo en un .app) entrega la respuesta con un bloque de
            // finalización que HAY que invocar; la clásica (NSUserNotificationCenter, binarios
            // sueltos) entrega la notificación activada. El tag viaja en `userInfo["tag"]`.
            extern "C" fn un_did_receive_response(_this: Id, _sel: Sel, _center: Id, response: Id, handler: *const BlockLiteral) {
                // SAFETY: objetos válidos del run loop; el bloque se invoca una vez con su propia firma.
                unsafe {
                    let get: MsgId = std::mem::transmute(msg_send());
                    let notification = get(response, sel(b"notification\0"));
                    let request = get(notification, sel(b"request\0"));
                    let content = get(request, sel(b"content\0"));
                    let info = get(content, sel(b"userInfo\0"));
                    let id = user_info_tag(info);
                    // M442: la acción pulsada (vacía = la notificación misma), el texto escrito y los
                    // datos del programa viajan en el tag (`notify.event_tap`).
                    let data = user_info_key(info, "data");
                    let utf8: MsgCStr = std::mem::transmute(msg_send());
                    let text_of = |o: Id| -> String {
                        if o.is_null() {
                            return String::new();
                        }
                        let c = utf8(o, sel(b"UTF8String\0"));
                        if c.is_null() { String::new() } else { std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned() }
                    };
                    let mut action = text_of(get(response, sel(b"actionIdentifier\0")));
                    if action == "com.apple.UNNotificationDefaultActionIdentifier" {
                        action.clear();
                    }
                    let responds: MsgBoolSel = std::mem::transmute(msg_send());
                    let text = if responds(response, sel(b"respondsToSelector:\0"), sel(b"userText\0")) != 0 { text_of(get(response, sel(b"userText\0"))) } else { String::new() };
                    super::push_event("notification", 0, &crate::notify::tap_tag(&id, &action, &text, &data));
                    if !handler.is_null() {
                        let invoke: unsafe extern "C" fn(*const BlockLiteral) = std::mem::transmute((*handler).invoke);
                        invoke(handler);
                    }
                }
            }
            // M371: con la app en primer plano la notificación se muestra igual (banner + lista + sonido).
            extern "C" fn un_will_present(_this: Id, _sel: Sel, _center: Id, _notification: Id, handler: *const BlockLiteral) {
                const BANNER: u64 = 1 << 4;
                const LIST: u64 = 1 << 3;
                const SOUND: u64 = 1 << 1;
                // SAFETY: el bloque se invoca una vez con (options).
                unsafe {
                    if !handler.is_null() {
                        let invoke: unsafe extern "C" fn(*const BlockLiteral, u64) = std::mem::transmute((*handler).invoke);
                        invoke(handler, BANNER | LIST | SOUND);
                    }
                }
            }
            extern "C" fn ns_did_activate(_this: Id, _sel: Sel, _center: Id, notification: Id) {
                // SAFETY: NSUserNotification válida del run loop.
                let tag = unsafe {
                    let get: MsgId = std::mem::transmute(msg_send());
                    user_info_tag(get(notification, sel(b"userInfo\0")))
                };
                super::push_event("notification", 0, &tag);
            }
            extern "C" fn ns_should_present(_this: Id, _sel: Sel, _center: Id, _notification: Id) -> bool {
                true
            }
            /// `userInfo["tag"]` como String ("" si no hay).
            unsafe fn user_info_tag(info: Id) -> String {
                unsafe { user_info_key(info, "tag") }
            }
            /// `userInfo[key]` como String ("" si no hay).
            unsafe fn user_info_key(info: Id, key: &str) -> String {
                unsafe {
                    if info.is_null() {
                        return String::new();
                    }
                    let obj_for: MsgIdId = std::mem::transmute(msg_send());
                    let utf8: MsgCStr = std::mem::transmute(msg_send());
                    let v = obj_for(info, sel(b"objectForKey:\0"), nsstring(key));
                    if v.is_null() {
                        return String::new();
                    }
                    let c = utf8(v, sel(b"UTF8String\0"));
                    if c.is_null() { String::new() } else { std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned() }
                }
            }
            // ray-surf #528: WKNavigationDelegate — la carga de la página, como eventos de la
            // ventana. Solo se instala con `page_events`. El id sale del puntero del webview,
            // como en `script_message`; push_event va con el lock ya suelto.
            fn page_event(webview: Id, kind: &str, tag: &str) {
                let found = {
                    let map = super::windows().lock().unwrap();
                    map.iter().find_map(|(id, w)| match &w.win {
                        Win::Mac { webview: wv, .. } if *wv == webview as usize && !w.closed => Some(*id),
                        Win::View { mac: Some(h), .. } if h.webview == webview as usize && !w.closed => Some(*id),
                        _ => None,
                    })
                };
                // La carga puede empezar antes de que el hilo del programa registre la ventana
                // (como el `focused` de #530): entonces el id sale de `early_ids`.
                if let Some(id) = found.or_else(|| early_id(webview as usize)) {
                    super::push_page_event(kind, id, tag);
                }
            }
            /// El texto de un NSString (o "" si es nil), copiado.
            fn text_of(s: Id) -> String {
                if s.is_null() {
                    return String::new();
                }
                // SAFETY: `s` es un NSString vivo durante la llamada; el C string se copia.
                unsafe {
                    let utf8: MsgCStr = std::mem::transmute(msg_send());
                    let c = utf8(s, sel(b"UTF8String\0"));
                    if c.is_null() { String::new() } else { std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned() }
                }
            }
            extern "C" fn nav_started(_this: Id, _sel: Sel, webview: Id, _navigation: Id) {
                page_event(webview, "load", "start");
            }
            extern "C" fn nav_committed(_this: Id, _sel: Sel, webview: Id, _navigation: Id) {
                // SAFETY: mensajes estándar de WKWebView/NSURL en el hilo principal.
                let url = unsafe {
                    let get: MsgId = std::mem::transmute(msg_send());
                    let u = get(webview, sel(b"URL\0"));
                    if u.is_null() { String::new() } else { text_of(get(u, sel(b"absoluteString\0"))) }
                };
                last_urls().lock().unwrap().insert(webview as usize, url.clone());
                page_event(webview, "navigation", &url);
            }
            extern "C" fn nav_finished(_this: Id, _sel: Sel, webview: Id, _navigation: Id) {
                // Un `replaceState` hecho durante la carga se saltó (lo ignora el KVO mientras
                // `isLoading`): la URL se vuelve a mirar ahora.
                // SAFETY: mensajes estándar de WKWebView/NSURL en el hilo principal.
                let url = unsafe {
                    let get: MsgId = std::mem::transmute(msg_send());
                    let u = get(webview, sel(b"URL\0"));
                    if u.is_null() { String::new() } else { text_of(get(u, sel(b"absoluteString\0"))) }
                };
                if !url.is_empty() && last_urls().lock().unwrap().insert(webview as usize, url.clone()).as_deref() != Some(url.as_str()) {
                    page_event(webview, "navigation", &url);
                }
                page_event(webview, "load", "finish");
            }
            // KVO de `title` y `URL` del webview. El título no se puede leer en `didFinish`
            // (WebKit lo publica después: llegaba vacío), y un cambio de URL sin carga
            // (`history.pushState`, un `#ancla`) no pasa por el delegado de navegación.
            extern "C" fn observe_value(_this: Id, _sel: Sel, key_path: Id, object: Id, _change: Id, _context: *mut c_void) {
                let key = text_of(key_path);
                // SAFETY: mensajes estándar de WKWebView/NSURL en el hilo principal.
                unsafe {
                    let get: MsgId = std::mem::transmute(msg_send());
                    if key == "title" {
                        let title = text_of(get(object, sel(b"title\0")));
                        // El título vacío de entre dos documentos no es un título.
                        if !title.is_empty() {
                            page_event(object, "title", &title);
                        }
                    } else if key == "URL" {
                        // Durante una carga la URL ya la cuenta `didCommit`; aquí solo el
                        // cambio que la página hace por su cuenta.
                        let loading: MsgBool = std::mem::transmute(msg_send());
                        if loading(object, sel(b"isLoading\0")) == 0 {
                            let u = get(object, sel(b"URL\0"));
                            if !u.is_null() {
                                // Tras una carga fallida la URL vuelve a la que ya se contó:
                                // no es una navegación.
                                let url = text_of(get(u, sel(b"absoluteString\0")));
                                let changed = last_urls().lock().unwrap().insert(object as usize, url.clone()).as_deref() != Some(url.as_str());
                                if changed {
                                    page_event(object, "navigation", &url);
                                }
                            }
                        }
                    }
                }
            }
            extern "C" fn nav_failed(_this: Id, _sel: Sel, webview: Id, _navigation: Id, error: Id) {
                // NSURLErrorCancelled (-999): la canceló una navegación más nueva, que cuenta
                // su propio `start`; no es un fallo de la página.
                // SAFETY: `code` es un mensaje estándar de NSError.
                let code = unsafe {
                    let get: MsgI64 = std::mem::transmute(msg_send());
                    if error.is_null() { 0 } else { get(error, sel(b"code\0")) }
                };
                if code != -999 {
                    page_event(webview, "load", "fail");
                }
            }
            extern "C" fn window_will_close(_this: Id, _sel: Sel, notification: Id) {
                // SAFETY: el run loop entrega una NSNotification válida; `object` es la ventana.
                let win = unsafe {
                    let object: MsgId = std::mem::transmute(msg_send());
                    object(notification, sel(b"object\0"))
                };
                // La ventana → nuestro id: se busca en el mapa (solo entradas Mac vivas; un
                // cierre programático ya la quitó y no re-emite).
                let map = super::windows().lock().unwrap();
                let found = map.iter().find_map(|(id, w)| match &w.win {
                    Win::Mac { window, .. } if *window == win as usize => Some(*id),
                    _ => None,
                });
                let webview = found.and_then(|id| match map.get(&id).map(|w| &w.win) {
                    Some(Win::Mac { webview, .. }) => Some(*webview),
                    _ => None,
                });
                drop(map);
                // ray-surf #528: el webview muere con la ventana; sus observadores, antes.
                if let Some(webview) = webview {
                    // SAFETY: la ventana aún no se ha liberado (`windowWillClose:`); hilo principal.
                    unsafe { stop_observing(webview) };
                }
                if let Some(id) = found {
                    super::mark_closed(id);
                }
            }
            // M148: la acción de los menús custom — el sender es el NSMenuItem; su `tag`
            // (i64) mapea al tag String del programa (objc no carga Strings de Rust).
            extern "C" fn menu_action(_this: Id, _sel: Sel, sender: Id) {
                // SAFETY: el run loop entrega un NSMenuItem válido.
                let n = unsafe {
                    let get_tag: MsgI64 = std::mem::transmute(msg_send());
                    get_tag(sender, sel(b"tag\0"))
                };
                if let Some(tag) = menu_tags().lock().unwrap().get(&n) {
                    // M252: la ventana clave (la que mira quien hace clic); 0 si no hay ninguna.
                    super::push_event("menu", key_window_id(), tag);
                }
            }
            // M152: el puente IPC — userContentController:didReceiveScriptMessage: (4 args).
            // Corre en el hilo principal; el body se COPIA dentro del bloque (autorelease
            // pool, patrón dialog) y el id de ventana sale del scan por puntero del webview
            // (precedente window_will_close). push_event va con el lock ya SOLTADO
            // (disciplina de mark_closed).
            extern "C" fn script_message(_this: Id, _sel: Sel, _controller: Id, message: Id) {
                // SAFETY: el run loop entrega un WKScriptMessage válido.
                let (body, wv) = unsafe {
                    let get_id: MsgId = std::mem::transmute(msg_send());
                    let is_kind: MsgBoolId = std::mem::transmute(msg_send());
                    let utf8: MsgCStr = std::mem::transmute(msg_send());
                    // M159: solo el MAIN frame habla con el programa — un iframe de terceros
                    // no debe alcanzar el puente (el shim ya se inyecta forMainFrameOnly,
                    // pero postMessage a mano seguiría llegando sin esta guarda).
                    let frame = get_id(message, sel(b"frameInfo\0"));
                    if frame.is_null() {
                        return;
                    }
                    let is_main: MsgBool = std::mem::transmute(msg_send());
                    if is_main(frame, sel(b"isMainFrame\0")) == 0 {
                        return;
                    }
                    let body = get_id(message, sel(b"body\0"));
                    // Solo strings v1 (paridad con GTK, que guarda con jsc_value_is_string).
                    if body.is_null()
                        || is_kind(body, sel(b"isKindOfClass:\0"), cls(b"NSString\0")) == 0
                    {
                        return;
                    }
                    let c = utf8(body, sel(b"UTF8String\0"));
                    if c.is_null() {
                        return;
                    }
                    let owned = std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned();
                    (owned, get_id(message, sel(b"webView\0")))
                };
                // M328: los mensajes de control del shim (arrastre/zoom desde una zona
                // `data-ray-drag`) se atienden aquí, en el hilo principal, con el evento de ratón
                // en curso — el mismo truco que Tauri; el programa no los ve.
                let found = {
                    let map = super::windows().lock().unwrap();
                    map.iter().find_map(|(id, w)| match &w.win {
                        Win::Mac { webview, .. } if *webview == wv as usize => Some(*id),
                        Win::View { mac: Some(h), .. } if h.webview == wv as usize => Some(*id),
                        _ => None,
                    })
                };
                // ray-surf #529: con el puente apagado la página no mueve la ventana ni nada.
                // ray-surf #551: y en modo script, lo que no venga firmado.
                // Sin fila (la ventana ya se cerró) tampoco se atiende nada.
                if found.is_none_or(|id| super::drops_page_message(id, &body)) {
                    return;
                }
                if body == super::SHIM_PRINT {
                    print_page(wv as usize);
                    return;
                }
                if body == super::SHIM_DRAG || body == super::SHIM_ZOOM {
                    // SAFETY: mensajes estándar en el hilo principal sobre objetos vivos.
                    unsafe {
                        let get: MsgId = std::mem::transmute(msg_send());
                        let set_id: MsgVoidId = std::mem::transmute(msg_send());
                        let window = get(wv, sel(b"window\0"));
                        if !window.is_null() {
                            if body == super::SHIM_ZOOM {
                                set_id(window, sel(b"performZoom:\0"), std::ptr::null_mut());
                            } else {
                                let app = get(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
                                let event = get(app, sel(b"currentEvent\0"));
                                if !event.is_null() {
                                    set_id(window, sel(b"performWindowDragWithEvent:\0"), event);
                                }
                            }
                        }
                    }
                    return;
                }
                if let Some(id) = found {
                    super::push_page_message(id, &body);
                }
            }
            fn about_info_snapshot() -> Option<super::AboutInfo> {
                super::about_info().lock().unwrap().clone()
            }
            // M155: la action del item "role:about" — abre el panel estándar CON el
            // diccionario de opciones si el programa declaró contenido (ui.set_about), o el
            // panel a secas si no. Corre en el hilo principal (el run loop la entrega).
            extern "C" fn about_action(_this: Id, _sel: Sel, _sender: Id) {
                let declared = about_info_snapshot();
                // SAFETY: objc en el hilo principal; los NSString/dict son autoreleased.
                unsafe {
                    let shared: MsgId = std::mem::transmute(msg_send());
                    let set_id: MsgVoidId = std::mem::transmute(msg_send());
                    let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                    let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
                    // El panel puede abrir DETRÁS si la app no está activa (patrón dialog).
                    set_bool(app, sel(b"activateIgnoringOtherApps:\0"), 1);
                    match declared {
                        None => {
                            set_id(app, sel(b"orderFrontStandardAboutPanel:\0"), std::ptr::null_mut());
                        }
                        Some((name, version, description, copyright)) => {
                            let plain_id: MsgId = std::mem::transmute(msg_send());
                            let set_kv: MsgVoidIdId = std::mem::transmute(msg_send());
                            let alloc: MsgId = std::mem::transmute(msg_send());
                            let dict =
                                plain_id(cls(b"NSMutableDictionary\0"), sel(b"dictionary\0"));
                            if !name.is_empty() {
                                set_kv(dict, sel(b"setObject:forKey:\0"), nsstring(&name), nsstring("ApplicationName"));
                            }
                            if !version.is_empty() {
                                set_kv(dict, sel(b"setObject:forKey:\0"), nsstring(&version), nsstring("ApplicationVersion"));
                            }
                            if !copyright.is_empty() {
                                set_kv(dict, sel(b"setObject:forKey:\0"), nsstring(&copyright), nsstring("Copyright"));
                            }
                            if !description.is_empty() {
                                // La descripción viaja como Credits (NSAttributedString): es la
                                // zona de texto bajo la versión, como en el Finder. rayreq #305: un
                                // NSAttributedString SIN atributos sale a la izquierda, en
                                // Helvetica 12 (el default de NSTextView), mientras el resto del
                                // panel va centrado en la letra del sistema; se le ponen los de
                                // Finder — centrado, letra del sistema pequeña, color secundario.
                                type MsgF64 = unsafe extern "C" fn(Id, Sel) -> f64;
                                type MsgIdF64 = unsafe extern "C" fn(Id, Sel, f64) -> Id;
                                let ret_f64: MsgF64 = std::mem::transmute(msg_send());
                                let id_f64: MsgIdF64 = std::mem::transmute(msg_send());
                                let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
                                let init_attrs: MsgIdIdIdRet = std::mem::transmute(msg_send());
                                let small = ret_f64(cls(b"NSFont\0"), sel(b"smallSystemFontSize\0"));
                                let font = id_f64(cls(b"NSFont\0"), sel(b"systemFontOfSize:\0"), small);
                                let color = plain_id(cls(b"NSColor\0"), sel(b"secondaryLabelColor\0"));
                                // `new` devuelve +1: se autolibera como el resto del bloque (los
                                // constructores de clase `dictionary`/`systemFontOfSize:` ya lo son).
                                let para = plain_id(plain_id(cls(b"NSMutableParagraphStyle\0"), sel(b"new\0")), sel(b"autorelease\0"));
                                // NSTextAlignment de AppKit: left 0, right 1, CENTER 2 (en UIKit center es 1).
                                const NS_TEXT_ALIGNMENT_CENTER: i64 = 2;
                                set_i64(para, sel(b"setAlignment:\0"), NS_TEXT_ALIGNMENT_CENTER);
                                let attrs = plain_id(cls(b"NSMutableDictionary\0"), sel(b"dictionary\0"));
                                set_kv(attrs, sel(b"setObject:forKey:\0"), font, nsstring("NSFont"));
                                set_kv(attrs, sel(b"setObject:forKey:\0"), color, nsstring("NSColor"));
                                set_kv(attrs, sel(b"setObject:forKey:\0"), para, nsstring("NSParagraphStyle"));
                                let attr = {
                                    let a = alloc(cls(b"NSAttributedString\0"), sel(b"alloc\0"));
                                    init_attrs(a, sel(b"initWithString:attributes:\0"), nsstring(&description), attrs)
                                };
                                set_kv(dict, sel(b"setObject:forKey:\0"), attr, nsstring("Credits"));
                            }
                            set_id(app, sel(b"orderFrontStandardAboutPanelWithOptions:\0"), dict);
                        }
                    }
                }
            }
            unsafe {
                let cls_new =
                    objc_allocateClassPair(cls(b"NSObject\0"), c"RayWindowDelegate".as_ptr(), 0);
                // Los imp van SIN tipo en la extern (ver arriba): castear por sitio.
                class_addMethod(
                    cls_new,
                    sel(b"windowWillClose:\0"),
                    window_will_close as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"rayMenuAction:\0"),
                    menu_action as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                // M257: interceptar cierre y salida.
                class_addMethod(
                    cls_new,
                    sel(b"windowShouldClose:\0"),
                    window_should_close as extern "C" fn(Id, Sel, Id) -> bool as *const c_void,
                    c"B@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"applicationShouldTerminate:\0"),
                    application_should_terminate as extern "C" fn(Id, Sel, Id) -> u64 as *const c_void,
                    c"Q@:@".as_ptr(),
                );
                // M370: archivos/carpetas/URLs que el sistema pide abrir → eventos "open".
                class_addMethod(
                    cls_new,
                    sel(b"application:openURLs:\0"),
                    application_open_urls as extern "C" fn(Id, Sel, Id, Id) as *const c_void,
                    c"v@:@@".as_ptr(),
                );
                // M374: fin del lanzamiento (para `ui.launch_paths`).
                class_addMethod(
                    cls_new,
                    sel(b"applicationDidFinishLaunching:\0"),
                    application_did_finish_launching as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"rayDisplayOptionsChanged:\0"),
                    display_options_changed as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"raySystemAppearanceChanged:\0"),
                    system_appearance_changed as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                // M371: notificaciones pulsadas (API moderna y clásica).
                class_addMethod(
                    cls_new,
                    sel(b"userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:\0"),
                    un_did_receive_response as extern "C" fn(Id, Sel, Id, Id, *const BlockLiteral) as *const c_void,
                    c"v@:@@@?".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"userNotificationCenter:willPresentNotification:withCompletionHandler:\0"),
                    un_will_present as extern "C" fn(Id, Sel, Id, Id, *const BlockLiteral) as *const c_void,
                    c"v@:@@@?".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"userNotificationCenter:didActivateNotification:\0"),
                    ns_did_activate as extern "C" fn(Id, Sel, Id, Id) as *const c_void,
                    c"v@:@@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"userNotificationCenter:shouldPresentNotification:\0"),
                    ns_should_present as extern "C" fn(Id, Sel, Id, Id) -> bool as *const c_void,
                    c"B@:@@".as_ptr(),
                );
                // M252: la ventana que pasa a ser la clave → evento ("focused", id, "").
                class_addMethod(
                    cls_new,
                    sel(b"windowDidBecomeKey:\0"),
                    window_did_become_key as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                // ray-webos #542: entrada y salida de pantalla completa → evento `fullscreen`.
                class_addMethod(
                    cls_new,
                    sel(b"windowWillEnterFullScreen:\0"),
                    window_will_enter_full_screen as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"windowWillExitFullScreen:\0"),
                    window_will_exit_full_screen as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"windowDidFailToEnterFullScreen:\0"),
                    window_did_fail_to_enter_full_screen as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"windowDidFailToExitFullScreen:\0"),
                    window_did_fail_to_exit_full_screen as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"windowDidEnterFullScreen:\0"),
                    window_did_enter_full_screen as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"windowDidExitFullScreen:\0"),
                    window_did_exit_full_screen as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                // M441 (rayreq #316): la ventana se movió o cambió de tamaño → ("frame", id,
                // "x,y,w,h"). `windowDidMove:` llega al soltar el arrastre; el redimensionado en
                // vivo se espera a `windowDidEndLiveResize:` (y `windowDidResize:` cubre los
                // cambios programáticos y el zoom, que no son «en vivo»).
                // (Arrastrar el borde izquierdo/superior también MUEVE el origen en cada paso:
                // `windowDidMove:` pasa por el mismo filtro `inLiveResize` que el resize.)
                class_addMethod(
                    cls_new,
                    sel(b"windowDidMove:\0"),
                    window_did_resize as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"windowDidEndLiveResize:\0"),
                    window_frame_changed as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"windowDidResize:\0"),
                    window_did_resize as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"window:willUseFullScreenPresentationOptions:\0"),
                    fullscreen_presentation_options as extern "C" fn(Id, Sel, Id, u64) -> u64 as *const c_void,
                    c"Q@:@Q".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"rayAboutAction:\0"),
                    about_action as extern "C" fn(Id, Sel, Id) as *const c_void,
                    c"v@:@".as_ptr(),
                );
                class_addMethod(
                    cls_new,
                    sel(b"userContentController:didReceiveScriptMessage:\0"),
                    script_message as extern "C" fn(Id, Sel, Id, Id) as *const c_void,
                    c"v@:@@".as_ptr(),
                );
                // ray-surf #528: WKNavigationDelegate.
                class_addMethod(cls_new, sel(b"webView:didStartProvisionalNavigation:\0"), nav_started as extern "C" fn(Id, Sel, Id, Id) as *const c_void, c"v@:@@".as_ptr());
                class_addMethod(cls_new, sel(b"webView:didCommitNavigation:\0"), nav_committed as extern "C" fn(Id, Sel, Id, Id) as *const c_void, c"v@:@@".as_ptr());
                class_addMethod(cls_new, sel(b"webView:didFinishNavigation:\0"), nav_finished as extern "C" fn(Id, Sel, Id, Id) as *const c_void, c"v@:@@".as_ptr());
                class_addMethod(cls_new, sel(b"webView:didFailNavigation:withError:\0"), nav_failed as extern "C" fn(Id, Sel, Id, Id, Id) as *const c_void, c"v@:@@@".as_ptr());
                class_addMethod(cls_new, sel(b"webView:didFailProvisionalNavigation:withError:\0"), nav_failed as extern "C" fn(Id, Sel, Id, Id, Id) as *const c_void, c"v@:@@@".as_ptr());
                class_addMethod(
                    cls_new,
                    sel(b"observeValueForKeyPath:ofObject:change:context:\0"),
                    observe_value as extern "C" fn(Id, Sel, Id, Id, Id, *mut c_void) as *const c_void,
                    c"v@:@@@^v".as_ptr(),
                );
                objc_registerClassPair(cls_new);
                cls_new as usize
            }
        }) as Id
    }

    /// tag numérico del NSMenuItem → tag String del programa.
    fn menu_tags() -> &'static std::sync::Mutex<std::collections::HashMap<i64, String>> {
        static TAGS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, String>>> =
            std::sync::OnceLock::new();
        TAGS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
    }

    /// M236: tag del programa → NSMenuItems que lo llevan (para `set_menu_item`). Los items
    /// se retienen (alloc/init sin release) mientras viva el proceso, como el resto del menú.
    fn items_by_tag() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<usize>>> {
        static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Vec<usize>>>> =
            std::sync::OnceLock::new();
        M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
    }

    /// El `keyEquivalent` de un chord (la tecla como NSString) y su `keyEquivalentModifierMask`.
    fn chord_equivalent(ch: &super::Chord) -> (String, i64) {
        use super::ChordKey as K;
        const CMD: i64 = 1 << 20;
        const SHIFT: i64 = 1 << 17;
        const ALT: i64 = 1 << 19;
        const CTRL: i64 = 1 << 18;
        let key = match ch.key {
            K::Char(c) => c.to_string(),
            K::F(n) => char::from_u32(0xF704 + (n as u32 - 1)).unwrap_or(' ').to_string(),
            K::Enter => "\r".to_string(),
            K::Escape => "\u{1b}".to_string(),
            K::Tab => "\t".to_string(),
            K::Space => " ".to_string(),
            K::Backspace => "\u{8}".to_string(),
            K::Delete => "\u{F728}".to_string(),
            K::Up => "\u{F700}".to_string(),
            K::Down => "\u{F701}".to_string(),
            K::Left => "\u{F702}".to_string(),
            K::Right => "\u{F703}".to_string(),
            K::Home => "\u{F729}".to_string(),
            K::End => "\u{F72B}".to_string(),
            K::PageUp => "\u{F72C}".to_string(),
            K::PageDown => "\u{F72D}".to_string(),
        };
        let mut mask = 0;
        if ch.cmd { mask |= CMD; }
        if ch.shift { mask |= SHIFT; }
        if ch.alt { mask |= ALT; }
        if ch.ctrl { mask |= CTRL; }
        (key, mask)
    }

    /// El `identifier` de un NSMenuItem cuyo `representedObject` es su texto de atajo (#511).
    const SHORTCUT_LABEL_ID: &str = "ray.shortcut-label";

    /// ray-sublime #511: dibuja el `shortcut_label` de los items de `menu` (su
    /// `representedObject`) donde AppKit pone los atajos: el título pasa a ser «título ⇥ texto»
    /// con una tabulación alineada a la derecha, común a todo el menú (más allá del título más
    /// ancho), que es lo que hace una app con secuencias de dos acordes. AppKit no tiene un
    /// atajo de solo texto: `keyEquivalent` enlaza la tecla.
    unsafe fn align_shortcut_labels(menu: Id) {
        if menu.is_null() {
            return;
        }
        type MsgIdF64 = unsafe extern "C" fn(Id, Sel, f64) -> Id;
        type MsgSizeId = unsafe extern "C" fn(Id, Sel, Id) -> CGSize;
        type MsgInitTab = unsafe extern "C" fn(Id, Sel, i64, f64, Id) -> Id;
        // NSTextAlignmentRight: 1 en x86_64, 2 donde AppKit usa los valores de iOS (arm64).
        const ALIGN_RIGHT: i64 = if cfg!(target_arch = "x86_64") { 1 } else { 2 };
        const GAP: f64 = 32.0;
        // SAFETY: mensajes estándar de AppKit/Foundation en el hilo principal. Lo creado con
        // `alloc`/`new` o `nsstring` (tabulación, estilo, títulos, claves) se libera aquí tras
        // entregarlo; el resto es autoliberado.
        unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let count: MsgI64 = std::mem::transmute(msg_send());
            let at: MsgIdI64 = std::mem::transmute(msg_send());
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let set_pair: MsgVoidIdId = std::mem::transmute(msg_send());
            let one: MsgIdId = std::mem::transmute(msg_send());
            let two: MsgIdIdIdRet = std::mem::transmute(msg_send());
            let font_of: MsgIdF64 = std::mem::transmute(msg_send());
            let size_of: MsgSizeId = std::mem::transmute(msg_send());
            let init_tab: MsgInitTab = std::mem::transmute(msg_send());
            let release: MsgVoid = std::mem::transmute(msg_send());
            let items = get(menu, sel(b"itemArray\0"));
            let n = count(items, sel(b"count\0"));
            let same: MsgBoolId = std::mem::transmute(msg_send());
            let mark = nsstring(SHORTCUT_LABEL_ID);
            let labelled: Vec<Id> = (0..n)
                .map(|i| at(items, sel(b"objectAtIndex:\0"), i))
                .filter(|it| {
                    let id = get(*it, sel(b"identifier\0"));
                    !id.is_null() && same(id, sel(b"isEqualToString:\0"), mark) != 0
                })
                .collect();
            release(mark, sel(b"release\0"));
            if labelled.is_empty() {
                return;
            }
            let font = font_of(cls(b"NSFont\0"), sel(b"menuFontOfSize:\0"), 0.0);
            // `NSFontAttributeName` y `NSParagraphStyleAttributeName` valen estas cadenas.
            // `nsstring` devuelve una cadena propia (+1): se liberan al final.
            let (font_key, style_key, tab_text) = (nsstring("NSFont"), nsstring("NSParagraphStyle"), nsstring("\t"));
            let font_attrs = two(cls(b"NSDictionary\0"), sel(b"dictionaryWithObject:forKey:\0"), font, font_key);
            let width = |text: Id| size_of(text, sel(b"sizeWithAttributes:\0"), font_attrs).w;
            // `setAttributedTitle:` deja `title` en «título ⇥ texto»: el título de verdad es lo
            // que va antes del tabulador (un título nunca lleva uno propio). Sin esto, cada
            // alineación volvía a añadir el texto.
            let plain = |item: Id| at(one(get(item, sel(b"title\0")), sel(b"componentsSeparatedByString:\0"), tab_text), sel(b"objectAtIndex:\0"), 0);
            let mut title_width: f64 = 0.0;
            for i in 0..n {
                title_width = title_width.max(width(plain(at(items, sel(b"objectAtIndex:\0"), i))));
            }
            let mut label_width: f64 = 0.0;
            for it in &labelled {
                label_width = label_width.max(width(get(*it, sel(b"representedObject\0"))));
            }
            let tab = init_tab(
                get(cls(b"NSTextTab\0"), sel(b"alloc\0")),
                sel(b"initWithTextAlignment:location:options:\0"),
                ALIGN_RIGHT,
                (title_width + GAP + label_width).ceil(),
                get(cls(b"NSDictionary\0"), sel(b"dictionary\0")),
            );
            let style = get(cls(b"NSMutableParagraphStyle\0"), sel(b"new\0"));
            set_id(style, sel(b"setTabStops:\0"), one(cls(b"NSArray\0"), sel(b"arrayWithObject:\0"), tab));
            let attrs = get(cls(b"NSMutableDictionary\0"), sel(b"dictionary\0"));
            set_pair(attrs, sel(b"setObject:forKey:\0"), font, font_key);
            set_pair(attrs, sel(b"setObject:forKey:\0"), style, style_key);
            for it in labelled {
                let joined = one(plain(it), sel(b"stringByAppendingString:\0"), tab_text);
                let joined = one(joined, sel(b"stringByAppendingString:\0"), get(it, sel(b"representedObject\0")));
                let attributed = two(
                    get(cls(b"NSAttributedString\0"), sel(b"alloc\0")),
                    sel(b"initWithString:attributes:\0"),
                    joined,
                    attrs,
                );
                set_id(it, sel(b"setAttributedTitle:\0"), attributed);
                release(attributed, sel(b"release\0"));
            }
            // El estilo retiene su tabulación y cada título atribuido su estilo.
            release(tab, sel(b"release\0"));
            release(style, sel(b"release\0"));
            for own in [font_key, style_key, tab_text] {
                release(own, sel(b"release\0"));
            }
        }
    }

    /// M236: construye un NSMenuItem a partir del spec (separador, atajo, icono, estado) y lo
    /// registra por tag. `action`: el selector del click (rayMenuAction: para los custom).
    /// SAFETY: en el hilo principal, con la app lista.
    unsafe fn make_item(target: Id, spec: &super::MenuItemSpec, action: Sel) -> Id {
        unsafe {
            let alloc: MsgId = std::mem::transmute(msg_send());
            let class_item: MsgId = std::mem::transmute(msg_send());
            let item_init: MsgMenuItemInit = std::mem::transmute(msg_send());
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
            let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
            let init_file: MsgIdId = std::mem::transmute(msg_send());
            let symbol: MsgIdIdIdRet = std::mem::transmute(msg_send());
            let set_size: MsgVoidSize = std::mem::transmute(msg_send());
            if spec.is_separator() {
                return class_item(cls(b"NSMenuItem\0"), sel(b"separatorItem\0"));
            }
            // ray-daw #453: un submenú es un item sin acción con su propio NSMenu; sus items se
            // hacen con esta misma función (y entran igual en el registro por tag).
            if spec.submenu {
                let init_title: MsgIdId = std::mem::transmute(msg_send());
                let add: MsgVoidId = std::mem::transmute(msg_send());
                let item = item_init(
                    alloc(cls(b"NSMenuItem\0"), sel(b"alloc\0")),
                    sel(b"initWithTitle:action:keyEquivalent:\0"),
                    nsstring(&spec.label),
                    std::ptr::null_mut(),
                    nsstring(""),
                );
                let menu = init_title(alloc(cls(b"NSMenu\0"), sel(b"alloc\0")), sel(b"initWithTitle:\0"), nsstring(&spec.label));
                set_bool(menu, sel(b"setAutoenablesItems:\0"), 0);
                for child in &spec.children {
                    add(menu, sel(b"addItem:\0"), make_item(target, child, action));
                }
                align_shortcut_labels(menu);
                set_id(item, sel(b"setSubmenu:\0"), menu);
                if !spec.enabled {
                    set_bool(item, sel(b"setEnabled:\0"), 0);
                }
                if !spec.tag.is_empty() {
                    items_by_tag().lock().unwrap().entry(spec.tag.clone()).or_default().push(item as usize);
                }
                return item;
            }
            let chord = if spec.shortcut.is_empty() { None } else { super::parse_chord(&spec.shortcut) };
            let (key, mask) = chord.map(|c| chord_equivalent(&c)).unwrap_or_default();
            // M255: un rol estándar va por la responder chain (target nil, selector del sistema:
            // `undo:`, `cut:`, `performClose:`…) — el mismo item que instala el Edit estándar,
            // con el título/atajo del spec. No emite evento: no entra en `menu_tags`.
            let role = spec.edit_role();
            let action = match role {
                Some(r) => sel(r.mac_selector()),
                None => action,
            };
            let item = item_init(
                alloc(cls(b"NSMenuItem\0"), sel(b"alloc\0")),
                sel(b"initWithTitle:action:keyEquivalent:\0"),
                nsstring(&spec.label),
                action,
                nsstring(&key),
            );
            if chord.is_some() {
                set_i64(item, sel(b"setKeyEquivalentModifierMask:\0"), mask);
                // M256 (ray-sublime): macOS 12+ "localiza" solo los atajos de puntuación a la
                // distribución del teclado — `cmd+/` se dibujaba `⌘'` en un teclado latinoamericano
                // y pasaba a responder a la tecla FÍSICA de la `/` del teclado US, no al carácter.
                // El spec dice un carácter; el item muestra y espera ese carácter.
                let responds: MsgBoolSel = std::mem::transmute(msg_send());
                let off = sel(b"setAllowsAutomaticKeyEquivalentLocalization:\0");
                if responds(item, sel(b"respondsToSelector:\0"), off) != 0 {
                    set_bool(item, off, 0);
                }
            }
            if role.is_none() {
                set_id(item, sel(b"setTarget:\0"), target);
                let n = {
                    let mut tags = menu_tags().lock().unwrap();
                    let n = tags.len() as i64 + 1;
                    tags.insert(n, spec.tag.clone());
                    n
                };
                set_i64(item, sel(b"setTag:\0"), n);
            }
            if !spec.shortcut_label.is_empty() && chord.is_none() {
                // ray-sublime #511: lo dibuja `align_shortcut_labels` cuando el menú está entero.
                // El identificador dice que el `representedObject` es NUESTRO texto: un menú
                // puede llevar items que pone AppKit con el suyo.
                let release: MsgVoid = std::mem::transmute(msg_send());
                let (label, mark) = (nsstring(&spec.shortcut_label), nsstring(SHORTCUT_LABEL_ID));
                set_id(item, sel(b"setRepresentedObject:\0"), label);
                set_id(item, sel(b"setIdentifier:\0"), mark);
                release(label, sel(b"release\0"));
                release(mark, sel(b"release\0"));
            }
            if !spec.enabled {
                set_bool(item, sel(b"setEnabled:\0"), 0);
            }
            if spec.checked {
                set_i64(item, sel(b"setState:\0"), 1);
            }
            if !spec.icon.is_empty() {
                let image = if let Some(name) = spec.icon.strip_prefix("sf:") {
                    symbol(cls(b"NSImage\0"), sel(b"imageWithSystemSymbolName:accessibilityDescription:\0"), nsstring(name), std::ptr::null_mut())
                } else {
                    let img = init_file(alloc(cls(b"NSImage\0"), sel(b"alloc\0")), sel(b"initWithContentsOfFile:\0"), nsstring(&spec.icon));
                    if !img.is_null() {
                        set_size(img, sel(b"setSize:\0"), CGSize { w: 16.0, h: 16.0 });
                    }
                    img
                };
                if !image.is_null() {
                    set_id(item, sel(b"setImage:\0"), image);
                }
            }
            items_by_tag().lock().unwrap().entry(spec.tag.clone()).or_default().push(item as usize);
            item
        }
    }

    /// M236: estado de un item por tag (en el hilo principal): `setEnabled:` + `setState:`.
    pub(super) fn set_menu_item(tag: &str, enabled: bool, checked: bool) -> Result<(), String> {
        let tag = tag.to_string();
        on_main_sync(move || {
            let items = items_by_tag().lock().unwrap().get(&tag).cloned().unwrap_or_default();
            if items.is_empty() {
                return Err(format!("ui: no menu item with tag '{tag}'"));
            }
            unsafe {
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
                for it in items {
                    set_bool(it as Id, sel(b"setEnabled:\0"), enabled as u8);
                    set_i64(it as Id, sel(b"setState:\0"), if checked { 1 } else { 0 });
                }
            }
            Ok(())
        })
    }

    /// ray-daw #434: el texto de un item por tag (en el hilo principal): `setTitle:`.
    pub(super) fn set_menu_title(tag: &str, title: &str) -> Result<(), String> {
        let (tag, title) = (tag.to_string(), title.to_string());
        on_main_sync(move || {
            let items = items_by_tag().lock().unwrap().get(&tag).cloned().unwrap_or_default();
            if items.is_empty() {
                return Err(format!("ui: no menu item with tag '{tag}'"));
            }
            // SAFETY: NSMenuItems vivos del registro por tag, en el hilo principal.
            unsafe {
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let get: MsgId = std::mem::transmute(msg_send());
                let release: MsgVoid = std::mem::transmute(msg_send());
                let text = nsstring(&title);
                for it in items {
                    set_id(it as Id, sel(b"setTitle:\0"), text);
                    // #511: la tabulación de los textos de atajo depende del título más ancho
                    // del menú, sea o no el de un item con texto.
                    align_shortcut_labels(get(it as Id, sel(b"menu\0")));
                }
                release(text, sel(b"release\0"));
            }
            Ok(())
        })
    }

    /// El target singleton de los items de menú (una instancia del delegate), creado en main la
    /// primera vez; compartido por `add_menu`, `set_app_menu` y `replace_menu` (M250).
    // ── M371: notificaciones, badge del Dock y atención ─────────────────────────────────────

    /// La cabecera común de un bloque de Objective-C (ABI de clang): basta para INVOCAR los que
    /// nos entregan (`invoke` con la firma del bloque) y para construir los globales nuestros.
    #[repr(C)]
    pub(super) struct BlockLiteral {
        isa: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: *const c_void,
        descriptor: *const BlockDescriptor,
    }
    #[repr(C)]
    struct BlockDescriptor {
        reserved: u64,
        size: u64,
    }
    unsafe impl Sync for BlockLiteral {}
    unsafe impl Send for BlockLiteral {}
    // (M442: los bloques globales nuestros y la carga del framework viven ahora en `notify.rs`.)

    /// ¿Corre dentro de un `.app` con identificador? Solo entonces existe UNUserNotificationCenter
    /// (`currentNotificationCenter` aborta sin bundle).
    pub(super) fn bundled() -> bool {
        // SAFETY: NSBundle es seguro de consultar en cualquier hilo.
        unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let main = get(cls(b"NSBundle\0"), sel(b"mainBundle\0"));
            if main.is_null() {
                return false;
            }
            let ident = get(main, sel(b"bundleIdentifier\0"));
            let path = get(main, sel(b"bundlePath\0"));
            let utf8: MsgCStr = std::mem::transmute(msg_send());
            let p = if path.is_null() { std::ptr::null() } else { utf8(path, sel(b"UTF8String\0")) };
            let is_app = !p.is_null() && std::ffi::CStr::from_ptr(p).to_string_lossy().ends_with(".app");
            !ident.is_null() && is_app
        }
    }

    /// `@{ "tag": tag }` (autoreleased; el contenido lo retiene al asignarlo).
    unsafe fn tag_info(tag: &str) -> Id {
        unsafe {
            type MsgIdIdIdRet = unsafe extern "C" fn(Id, Sel, Id, Id) -> Id;
            let dict: MsgIdIdIdRet = std::mem::transmute(msg_send());
            dict(cls(b"NSDictionary\0"), sel(b"dictionaryWithObject:forKey:\0"), nsstring(tag), nsstring("tag"))
        }
    }

    /// M371 sin bundle (M442: con bundle, `notify.rs` lleva UNUserNotificationCenter).
    pub(super) fn notify(title: String, body: String, tag: String, sound: bool) -> Result<(), String> {
        // Binario suelto (`ray run`, `ray build`): el centro clásico si el proceso tiene uno; si
        // no (lo normal sin bundle: `defaultUserNotificationCenter` es nil), la notificación sale
        // por `osascript` — se ve en desarrollo, con el icono de Script Editor y sin clic. La
        // versión real, con el icono de la app y el evento, es la del `.app`.
        on_main_sync(move || unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let center = get(cls(b"NSUserNotificationCenter\0"), sel(b"defaultUserNotificationCenter\0"));
            if center.is_null() {
                let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
                let mut script = format!("display notification \"{}\" with title \"{}\"", esc(&body), esc(&title));
                if sound {
                    script.push_str(" sound name \"default\"");
                }
                let st = std::process::Command::new("osascript").args(["-e", &script]).stdin(std::process::Stdio::null()).output();
                return match st {
                    Ok(o) if o.status.success() => {
                        if super::ui_trace() {
                            eprintln!("[ui] notify via osascript (no app bundle: no app icon, no click event)");
                        }
                        Ok(())
                    }
                    Ok(o) => Err(format!("ui: notifications need an app bundle here (`ray bundle`); osascript fallback failed: {}", String::from_utf8_lossy(&o.stderr).trim())),
                    Err(e) => Err(format!("ui: notifications need an app bundle here (`ray bundle`); osascript fallback failed: {e}")),
                };
            }
            set_id(center, sel(b"setDelegate:\0"), menu_target());
            let n = get(get(cls(b"NSUserNotification\0"), sel(b"alloc\0")), sel(b"init\0"));
            set_id(n, sel(b"setTitle:\0"), nsstring(&title));
            set_id(n, sel(b"setInformativeText:\0"), nsstring(&body));
            set_id(n, sel(b"setUserInfo:\0"), tag_info(&tag));
            if sound {
                set_id(n, sel(b"setSoundName:\0"), nsstring("NSUserNotificationDefaultSoundName"));
            }
            set_id(center, sel(b"deliverNotification:\0"), n);
            Ok(())
        })
    }

    /// El badge del icono del Dock (`""` lo quita).
    pub(super) fn set_badge(label: String) -> Result<(), String> {
        on_main_sync(move || unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let app = get(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
            let tile = get(app, sel(b"dockTile\0"));
            let value = if label.is_empty() { std::ptr::null_mut() } else { nsstring(&label) };
            set_id(tile, sel(b"setBadgeLabel:\0"), value);
            Ok(())
        })
    }

    /// El icono del Dock salta hasta que la app pasa al frente (`NSCriticalRequest`).
    pub(super) fn request_attention() -> Result<(), String> {
        on_main_sync(|| unsafe {
            const NS_CRITICAL_REQUEST: i64 = 0;
            let get: MsgId = std::mem::transmute(msg_send());
            let req: MsgIdI64 = std::mem::transmute(msg_send());
            let app = get(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
            req(app, sel(b"requestUserAttention:\0"), NS_CRITICAL_REQUEST);
            Ok(())
        })
    }

    pub(super) unsafe fn menu_target() -> Id {
        static TARGET: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let mut target = TARGET.load(std::sync::atomic::Ordering::SeqCst) as Id;
        if target.is_null() {
            // SAFETY: mensajes de alloc/init estándar sobre la clase del delegate.
            unsafe {
                let alloc: MsgId = std::mem::transmute(msg_send());
                let init: MsgId = std::mem::transmute(msg_send());
                target = init(alloc(delegate_class(), sel(b"alloc\0")), sel(b"init\0"));
            }
            TARGET.store(target as usize, std::sync::atomic::Ordering::SeqCst);
        }
        target
    }

    /// M250: reemplaza los ítems del submenú del menú de barra titulado `title`, en el hilo
    /// principal: vacía el NSMenu (`removeAllItems`), purga del registro por tag los items que
    /// contenía y añade los nuevos con `make_item` (que los registra). El NSMenu y el item de la
    /// barra son los mismos objetos: la posición en la barra no cambia.
    /// #252: el título del ítem de la barra y el de su submenú (el que muestra macOS).
    pub(super) fn rename_menu(old: &str, new: &str) -> Result<(), String> {
        let (old, new) = (old.to_string(), new.to_string());
        on_main_sync(move || {
            let main_menu = MAIN_MENU.load(std::sync::atomic::Ordering::SeqCst);
            if main_menu == 0 {
                return Err("ui: the menu bar is not ready".to_string());
            }
            // SAFETY: mensajes estándar de NSMenu/NSMenuItem en el hilo principal.
            unsafe {
                let index_of: MsgI64Id = std::mem::transmute(msg_send());
                let item_at: MsgIdI64 = std::mem::transmute(msg_send());
                let submenu_of: MsgId = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                if index_of(main_menu as Id, sel(b"indexOfItemWithTitle:\0"), nsstring(&new)) >= 0 {
                    return Err(format!("ui: there is already a menu titled '{new}'"));
                }
                let idx = index_of(main_menu as Id, sel(b"indexOfItemWithTitle:\0"), nsstring(&old));
                if idx < 0 {
                    return Err(format!("ui: no menu titled '{old}'"));
                }
                let bar_item = item_at(main_menu as Id, sel(b"itemAtIndex:\0"), idx);
                set_id(bar_item, sel(b"setTitle:\0"), nsstring(&new));
                let menu = submenu_of(bar_item, sel(b"submenu\0"));
                if !menu.is_null() {
                    set_id(menu, sel(b"setTitle:\0"), nsstring(&new));
                }
            }
            Ok(())
        })
    }

    /// ray-daw #453: los documentos recientes del sistema, por `NSDocumentController` (hilo
    /// principal). `recent_list` devuelve las rutas de `recentDocumentURLs`, una por línea.
    pub(super) fn recent_op(op: &str, path: &str) -> Result<String, String> {
        let (op, path) = (op.to_string(), path.to_string());
        on_main_sync(move || {
            // SAFETY: mensajes documentados de AppKit/Foundation, en el hilo principal.
            unsafe {
                let get: MsgId = std::mem::transmute(msg_send());
                let with: MsgIdId = std::mem::transmute(msg_send());
                let set: MsgVoidId = std::mem::transmute(msg_send());
                let count: MsgI64 = std::mem::transmute(msg_send());
                let at: MsgIdI64 = std::mem::transmute(msg_send());
                let utf8: MsgCStr = std::mem::transmute(msg_send());
                let controller = get(cls(b"NSDocumentController\0"), sel(b"sharedDocumentController\0"));
                if controller.is_null() {
                    return Err("ui: no document controller for this process".to_string());
                }
                match op.as_str() {
                    "recent_note" => {
                        let url = with(cls(b"NSURL\0"), sel(b"fileURLWithPath:\0"), nsstring(&path));
                        set(controller, sel(b"noteNewRecentDocumentURL:\0"), url);
                        Ok(String::new())
                    }
                    "recent_clear" => {
                        set(controller, sel(b"clearRecentDocuments:\0"), std::ptr::null_mut());
                        Ok(String::new())
                    }
                    _ => {
                        let urls = get(controller, sel(b"recentDocumentURLs\0"));
                        let mut paths = Vec::new();
                        if !urls.is_null() {
                            for i in 0..count(urls, sel(b"count\0")) {
                                let p = get(at(urls, sel(b"objectAtIndex:\0"), i), sel(b"path\0"));
                                if p.is_null() {
                                    continue;
                                }
                                let c = utf8(p, sel(b"UTF8String\0"));
                                if !c.is_null() {
                                    paths.push(std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned());
                                }
                            }
                        }
                        Ok(paths.join("\n"))
                    }
                }
            }
        })
    }

    /// ray-daw #453: los items de `menu` y los de sus submenús, como punteros — lo que hay que
    /// purgar del registro por tag antes de vaciar o soltar el menú.
    unsafe fn collect_items(menu: Id, out: &mut Vec<usize>) {
        // SAFETY: mensajes estándar de NSMenu/NSMenuItem en el hilo principal.
        unsafe {
            let item_at: MsgIdI64 = std::mem::transmute(msg_send());
            let submenu_of: MsgId = std::mem::transmute(msg_send());
            let count: MsgI64 = std::mem::transmute(msg_send());
            let n = count(menu, sel(b"numberOfItems\0"));
            for i in 0..n {
                let item = item_at(menu, sel(b"itemAtIndex:\0"), i);
                out.push(item as usize);
                let sub = submenu_of(item, sel(b"submenu\0"));
                if !sub.is_null() {
                    collect_items(sub, out);
                }
            }
        }
    }

    pub(super) fn replace_menu(title: &str, items: &[super::MenuItemSpec]) -> Result<(), String> {
        let title = title.to_string();
        let items = items.to_vec();
        on_main_sync(move || {
            let main_menu = MAIN_MENU.load(std::sync::atomic::Ordering::SeqCst);
            if main_menu == 0 {
                return Err("ui: the menu bar is not ready".to_string());
            }
            unsafe {
                let index_of: MsgI64Id = std::mem::transmute(msg_send());
                let item_at: MsgIdI64 = std::mem::transmute(msg_send());
                let submenu_of: MsgId = std::mem::transmute(msg_send());
                let remove_all: MsgVoid = std::mem::transmute(msg_send());
                let add: MsgVoidId = std::mem::transmute(msg_send());
                let idx = index_of(main_menu as Id, sel(b"indexOfItemWithTitle:\0"), nsstring(&title));
                if idx < 0 {
                    return Err(format!("ui: no menu titled '{title}'"));
                }
                let bar_item = item_at(main_menu as Id, sel(b"itemAtIndex:\0"), idx);
                let menu = submenu_of(bar_item, sel(b"submenu\0"));
                if menu.is_null() {
                    return Err(format!("ui: the menu '{title}' has no submenu"));
                }
                let mut old: Vec<usize> = Vec::new();
                collect_items(menu, &mut old);
                {
                    let mut reg = items_by_tag().lock().unwrap();
                    for v in reg.values_mut() {
                        v.retain(|p| !old.contains(p));
                    }
                    reg.retain(|_, v| !v.is_empty());
                }
                remove_all(menu, sel(b"removeAllItems\0"));
                let target = menu_target();
                for spec in &items {
                    let item = make_item(target, spec, sel(b"rayMenuAction:\0"));
                    add(menu, sel(b"addItem:\0"), item);
                }
                align_shortcut_labels(menu);
            }
            Ok(())
        })
    }

    /// M148: appendea un menú de nivel superior con items custom (en el hilo principal). El
    /// target es un singleton del delegate. M236: `autoenablesItems` a NO en el submenú para
    /// que `enabled` del spec y `set_menu_item` manden; `position` (-1 = al final; n = tras el
    /// menú de aplicación + n, acotado) para poner File antes del Edit estándar (#68).
    /// M259: menú contextual en la posición del puntero (coordenadas de pantalla: `inView` nil).
    /// El tracking corre en el hilo principal dentro del bloque; al cerrarse se purgan sus items
    /// del registro por tag (como `replace_menu`).
    pub(super) fn popup_menu(items: &[super::MenuItemSpec]) {
        let items = items.to_vec();
        on_main(move || {
            // SAFETY: mensajes estándar de AppKit en el hilo principal.
            unsafe {
                let alloc: MsgId = std::mem::transmute(msg_send());
                let init_title: MsgIdId = std::mem::transmute(msg_send());
                let add: MsgVoidId = std::mem::transmute(msg_send());
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                let mouse: MsgPoint = std::mem::transmute(msg_send());
                let popup: MsgPopup = std::mem::transmute(msg_send());
                let target = menu_target();
                let menu = init_title(alloc(cls(b"NSMenu\0"), sel(b"alloc\0")), sel(b"initWithTitle:\0"), nsstring(""));
                set_bool(menu, sel(b"setAutoenablesItems:\0"), 0);
                for spec in &items {
                    let item = make_item(target, spec, sel(b"rayMenuAction:\0"));
                    add(menu, sel(b"addItem:\0"), item);
                }
                align_shortcut_labels(menu);
                let mut made: Vec<usize> = Vec::new();
                collect_items(menu, &mut made);
                let at = mouse(cls(b"NSEvent\0"), sel(b"mouseLocation\0"));
                popup(menu, sel(b"popUpMenuPositioningItem:atLocation:inView:\0"), std::ptr::null_mut(), at, std::ptr::null_mut());
                let mut reg = items_by_tag().lock().unwrap();
                for v in reg.values_mut() {
                    v.retain(|p| !made.contains(p));
                }
                reg.retain(|_, v| !v.is_empty());
            }
        });
    }

    pub(super) fn add_menu(title: &str, position: i64, items: &[super::MenuItemSpec]) -> Result<(), String> {
        let title = title.to_string();
        let items = items.to_vec();
        on_main_sync(move || {
            let main_menu = MAIN_MENU.load(std::sync::atomic::Ordering::SeqCst);
            if main_menu == 0 {
                return Err("ui: the menu bar is not ready".to_string());
            }
            unsafe {
                let alloc: MsgId = std::mem::transmute(msg_send());
                let init: MsgId = std::mem::transmute(msg_send());
                let init_title: MsgIdId = std::mem::transmute(msg_send());
                let item_init: MsgMenuItemInit = std::mem::transmute(msg_send());
                let add: MsgVoidId = std::mem::transmute(msg_send());
                let set_submenu: MsgVoidId = std::mem::transmute(msg_send());
                let set_target: MsgVoidId = std::mem::transmute(msg_send());
                let set_tag: MsgVoidI64 = std::mem::transmute(msg_send());

                let target = menu_target();
                let _ = &init;

                let bar_item = item_init(
                    alloc(cls(b"NSMenuItem\0"), sel(b"alloc\0")),
                    sel(b"initWithTitle:action:keyEquivalent:\0"),
                    nsstring(&title),
                    std::ptr::null_mut(),
                    nsstring(""),
                );
                let menu = init_title(
                    alloc(cls(b"NSMenu\0"), sel(b"alloc\0")),
                    sel(b"initWithTitle:\0"),
                    nsstring(&title),
                );
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                set_bool(menu, sel(b"setAutoenablesItems:\0"), 0);
                for spec in &items {
                    let item = make_item(target, spec, sel(b"rayMenuAction:\0"));
                    add(menu, sel(b"addItem:\0"), item);
                }
                align_shortcut_labels(menu);
                set_submenu(bar_item, sel(b"setSubmenu:\0"), menu);
                if position < 0 {
                    add(main_menu as Id, sel(b"addItem:\0"), bar_item);
                } else {
                    let count: MsgI64 = std::mem::transmute(msg_send());
                    let insert_at: MsgVoidIdI64 = std::mem::transmute(msg_send());
                    let n = count(main_menu as Id, sel(b"numberOfItems\0"));
                    let idx = (position + 1).clamp(1, n.max(1));
                    insert_at(main_menu as Id, sel(b"insertItem:atIndex:\0"), bar_item, idx);
                }
                let _ = (&set_target, &set_tag);
            }
            Ok(())
        })
    }

    /// M151 (raydesk #10): items en el MENÚ DE APLICACIÓN (item 0 de la barra, el que el
    /// sistema pone en negrita), insertados ENCIMA de Hide/Quit + separador; `name` no vacío
    /// re-titula ese menú (bajo `ray run` sale el nombre del proceso — "ray"; ponerle título
    /// al submenu ANTES de que la barra se realice funciona en procesos sin bundle, el truco
    /// de glfw/SDL). Un item con tag "role:about" instala el "About" NATIVO
    /// (orderFrontStandardAboutPanel: por la responder chain — target nil = NSApp lo valida y
    /// habilita; NO emite evento); el resto emite ("menu", 0, tag) como los menús custom.
    pub(super) fn set_app_menu(name: &str, items: &[super::MenuItemSpec]) -> Result<(), String> {
        let name = name.to_string();
        let items = items.to_vec();
        on_main_sync(move || {
            let main_menu = MAIN_MENU.load(std::sync::atomic::Ordering::SeqCst);
            if main_menu == 0 {
                return Err("ui: the menu bar is not ready".to_string());
            }
            unsafe {
                let alloc: MsgId = std::mem::transmute(msg_send());
                let init: MsgId = std::mem::transmute(msg_send());
                let item_init: MsgMenuItemInit = std::mem::transmute(msg_send());
                let item_at: MsgIdI64 = std::mem::transmute(msg_send());
                let submenu_of: MsgId = std::mem::transmute(msg_send());
                let insert_at: MsgVoidIdI64 = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let class_item: MsgId = std::mem::transmute(msg_send());

                let app_item = item_at(main_menu as Id, sel(b"itemAtIndex:\0"), 0);
                let app_menu = submenu_of(app_item, sel(b"submenu\0"));
                if app_menu.is_null() {
                    return Err("ui: the application menu is not ready".to_string());
                }
                if !name.is_empty() {
                    set_id(app_menu, sel(b"setTitle:\0"), nsstring(&name));
                }
                // El target singleton del delegate (mismo patrón que add_menu).
                static TARGET: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let mut target = TARGET.load(std::sync::atomic::Ordering::SeqCst) as Id;
                if target.is_null() {
                    target = init(alloc(delegate_class(), sel(b"alloc\0")), sel(b"init\0"));
                    TARGET.store(target as usize, std::sync::atomic::Ordering::SeqCst);
                }
                let mut idx: i64 = 0;
                for spec in &items {
                    let (tag, label) = (&spec.tag, &spec.label);
                    let item = if tag == "role:about" {
                        let title = if label.is_empty() { "About".to_string() } else { label.clone() };
                        // M155: action propia con target (el singleton del delegate) — al
                        // click decide: panel con opciones (ui.set_about) o el estándar.
                        let item = item_init(
                            alloc(cls(b"NSMenuItem\0"), sel(b"alloc\0")),
                            sel(b"initWithTitle:action:keyEquivalent:\0"),
                            nsstring(&title),
                            sel(b"rayAboutAction:\0"),
                            nsstring(""),
                        );
                        set_id(item, sel(b"setTarget:\0"), target);
                        item
                    } else {
                        make_item(target, spec, sel(b"rayMenuAction:\0"))
                    };
                    insert_at(app_menu, sel(b"insertItem:atIndex:\0"), item, idx);
                    idx += 1;
                }
                align_shortcut_labels(app_menu);
                if idx > 0 {
                    let separator = class_item(cls(b"NSMenuItem\0"), sel(b"separatorItem\0"));
                    insert_at(app_menu, sel(b"insertItem:atIndex:\0"), separator, idx);
                }
            }
            Ok(())
        })
    }

    /// M148: diálogo de archivo modal (NSOpenPanel/NSSavePanel), por la espera SIN plazo. La
    /// main queue es SERIAL: mientras el panel está abierto, otras ops de UI esperan (un modal
    /// a la vez — contrato v1; GTK no lo sufre).
    /// M258: [`dialog`] con opciones (título/mensaje, carpeta, nombre sugerido, filtros por
    /// extensión con `setAllowedFileTypes:`, selección múltiple → `URLs`).
    pub(super) fn dialog_with(kind: &str, opts: &super::FileDialogOptions) -> Result<Vec<String>, String> {
        let kind = kind.to_string();
        let opts = opts.clone();
        on_main_sync_wait(move || {
            const MODAL_OK: i64 = 1;
            unsafe {
                let shared: MsgId = std::mem::transmute(msg_send());
                let plain_id: MsgId = std::mem::transmute(msg_send());
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let id_id: MsgIdId = std::mem::transmute(msg_send());
                let run_modal: MsgI64 = std::mem::transmute(msg_send());
                let count: MsgI64 = std::mem::transmute(msg_send());
                let at: MsgIdI64 = std::mem::transmute(msg_send());
                let utf8: MsgCStr = std::mem::transmute(msg_send());

                // El panel puede abrir DETRÁS de otras apps si la nuestra no está activa.
                let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
                set_bool(app, sel(b"activateIgnoringOtherApps:\0"), 1);

                let panel = match kind.as_str() {
                    "save_file" => plain_id(cls(b"NSSavePanel\0"), sel(b"savePanel\0")),
                    other => {
                        let p = plain_id(cls(b"NSOpenPanel\0"), sel(b"openPanel\0"));
                        if other == "open_folder" {
                            set_bool(p, sel(b"setCanChooseFiles:\0"), 0);
                            set_bool(p, sel(b"setCanChooseDirectories:\0"), 1);
                        }
                        set_bool(p, sel(b"setAllowsMultipleSelection:\0"), opts.multiple as u8);
                        p
                    }
                };
                if !opts.suggested.is_empty() {
                    set_id(panel, sel(b"setNameFieldStringValue:\0"), nsstring(&opts.suggested));
                }
                if !opts.title.is_empty() {
                    // `title` ya no se muestra en los paneles modernos; `message` es el rótulo visible.
                    set_id(panel, sel(b"setTitle:\0"), nsstring(&opts.title));
                    set_id(panel, sel(b"setMessage:\0"), nsstring(&opts.title));
                }
                if !opts.directory.is_empty() {
                    let url = id_id(cls(b"NSURL\0"), sel(b"fileURLWithPath:\0"), nsstring(&opts.directory));
                    if !url.is_null() {
                        set_id(panel, sel(b"setDirectoryURL:\0"), url);
                    }
                }
                if !opts.filters.is_empty() && kind != "open_folder" {
                    let types = plain_id(cls(b"NSMutableArray\0"), sel(b"array\0"));
                    for (_, exts) in &opts.filters {
                        for e in exts {
                            set_id(types, sel(b"addObject:\0"), nsstring(e.trim_start_matches('.')));
                        }
                    }
                    set_id(panel, sel(b"setAllowedFileTypes:\0"), types);
                }
                if run_modal(panel, sel(b"runModal\0")) != MODAL_OK {
                    return Ok(Vec::new());
                }
                // Copia DENTRO del bloque (la main queue drena con autorelease pool).
                let path_of = |url: Id| -> Option<String> {
                    if url.is_null() {
                        return None;
                    }
                    let path = plain_id(url, sel(b"path\0"));
                    let c = utf8(path, sel(b"UTF8String\0"));
                    (!c.is_null()).then(|| std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned())
                };
                if kind == "save_file" || !opts.multiple {
                    return Ok(path_of(plain_id(panel, sel(b"URL\0"))).into_iter().collect());
                }
                let urls = plain_id(panel, sel(b"URLs\0"));
                let n = if urls.is_null() { 0 } else { count(urls, sel(b"count\0")) };
                Ok((0..n).filter_map(|i| path_of(at(urls, sel(b"objectAtIndex:\0"), i))).collect())
            }
        })
    }

    /// M258: `NSAlert` modal con hasta 3 botones; devuelve el índice pulsado. El último botón
    /// recibe Esc como key equivalent (cerrar = el último, la convención "Cancelar al final").
    pub(super) fn message(title: &str, text: &str, style: &str, buttons: &[String]) -> Result<usize, String> {
        let (title, text, style) = (title.to_string(), text.to_string(), style.to_string());
        let buttons = buttons.to_vec();
        on_main_sync_wait(move || {
            const FIRST_BUTTON_RETURN: i64 = 1000;
            unsafe {
                let shared: MsgId = std::mem::transmute(msg_send());
                let alloc: MsgId = std::mem::transmute(msg_send());
                let init: MsgId = std::mem::transmute(msg_send());
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
                let id_id: MsgIdId = std::mem::transmute(msg_send());
                let run_modal: MsgI64 = std::mem::transmute(msg_send());
                let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
                set_bool(app, sel(b"activateIgnoringOtherApps:\0"), 1);
                let alert = init(alloc(cls(b"NSAlert\0"), sel(b"alloc\0")), sel(b"init\0"));
                set_id(alert, sel(b"setMessageText:\0"), nsstring(&title));
                if !text.is_empty() {
                    set_id(alert, sel(b"setInformativeText:\0"), nsstring(&text));
                }
                // NSAlertStyleWarning = 0, Informational = 1, Critical = 2.
                set_i64(alert, sel(b"setAlertStyle:\0"), match style.as_str() { "warning" => 0, "error" => 2, _ => 1 });
                let n = buttons.len();
                for (i, label) in buttons.iter().enumerate() {
                    let button = id_id(alert, sel(b"addButtonWithTitle:\0"), nsstring(label));
                    if n > 1 && i == n - 1 && !button.is_null() {
                        set_id(button, sel(b"setKeyEquivalent:\0"), nsstring("\u{1b}"));
                    }
                }
                let r = run_modal(alert, sel(b"runModal\0")) - FIRST_BUTTON_RETURN;
                Ok(r.clamp(0, n as i64 - 1) as usize)
            }
        })
    }

    /// ray-surf #528/#530: puntero (de ventana o de webview) → id, apuntado en el hilo principal
    /// ANTES de cargar la página y de mostrar la ventana. El mapa de ventanas lo rellena el hilo
    /// del programa cuando la apertura vuelve, y para entonces AppKit ya pudo avisar de que la
    /// ventana pasó a clave o de que la carga empezó: esos avisos encuentran el id aquí.
    fn early_ids() -> &'static std::sync::Mutex<std::collections::HashMap<usize, i64>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, i64>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    /// El id de una ventana o de un webview que todavía no está en el mapa de ventanas.
    fn early_id(pointer: usize) -> Option<i64> {
        let id = early_ids().lock().unwrap().get(&pointer).copied()?;
        // Ya registrada: manda el mapa (que sabe si está cerrada). Y entre el `close(h)` del
        // programa y la muerte de la ventana nativa la fila tampoco está: esa ya se cerró.
        (!super::windows().lock().unwrap().contains_key(&id) && !super::window_gone(id)).then_some(id)
    }

    /// ray-surf #550: lo nativo de una vista: su caja (un NSBox, cuyo relleno sigue al tema), su
    /// webview y el delegate de ese webview (los dos, 0 si la vista no lleva página). Las tres
    /// referencias son nuestras (+1) hasta `remove_view_async`.
    #[derive(Clone, Copy, Debug)]
    pub(super) struct ViewHandles {
        /// El id de la vista: la clave de `live_views` (un puntero se reutiliza; un id, no).
        pub id: i64,
        pub view: usize,
        pub webview: usize,
        pub delegate: usize,
    }

    /// Las vistas vivas, por id. `remove_view_async` saca la suya ANTES de encolar la
    /// liberación: una orden encolada después (otra fibra) la ve fuera y no toca nada. Por id y
    /// no por puntero: la caja de una vista nueva puede caer en la dirección de una liberada.
    fn live_views() -> &'static std::sync::Mutex<std::collections::HashSet<i64>> {
        static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<i64>>> = std::sync::OnceLock::new();
        SET.get_or_init(Default::default)
    }

    /// El marco pedido (origen arriba a la izquierda del contenido) → el rect de AppKit dentro
    /// de `container` (origen abajo a la izquierda).
    unsafe fn view_rect(container: Id, x: i64, y: i64, w: i64, h: i64) -> CGRect {
        // SAFETY: (del llamador) `container` es un NSView vivo en el hilo principal.
        unsafe {
            let rect_of: MsgRect = std::mem::transmute(msg_send());
            let bounds = rect_of(container, sel(b"bounds\0"));
            CGRect { x: x as f64, y: bounds.h - (y + h) as f64, w: w as f64, h: h as f64 }
        }
    }

    /// Crea la vista dentro del contenido de `window`, encima de lo que hubiera.
    pub(super) fn add_view(id: i64, window: usize, opts: super::ViewOptions) -> Result<ViewHandles, String> {
        on_main_sync(move || {
            // SAFETY: hilo principal; `window` es una NSWindow viva del registro; mensajes estándar
            // de AppKit sobre vistas recién creadas.
            unsafe {
                let alloc: MsgId = std::mem::transmute(msg_send());
                let get: MsgId = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
                let set_f64: unsafe extern "C" fn(Id, Sel, f64) = std::mem::transmute(msg_send());
                let init_frame: MsgInitFrame = std::mem::transmute(msg_send());
                // La ventana sigue abierta AHORA, en el hilo principal: si otra fibra la cerró
                // entre que se leyó su puntero y este bloque, su fila ya no está y la
                // liberación va encolada por delante.
                if window_id_of(window as Id).is_none() {
                    return Err("ui: not an open window".to_string());
                }
                let content = get(window as Id, sel(b"contentView\0"));
                if content.is_null() {
                    return Err("ui: the window has no content view".to_string());
                }
                let rect = view_rect(content, opts.x, opts.y, opts.width, opts.height);
                let view = init_frame(alloc(cls(b"NSBox\0"), sel(b"alloc\0")), sel(b"initWithFrame:\0"), rect);
                if view.is_null() {
                    return Err("ui: could not create the view".to_string());
                }
                // Una caja sin adornos: NSBoxCustom = 4, NSNoTitle = 0, sin borde ni márgenes. Su
                // relleno es un NSColor: el de la ventana (`windowBackgroundColor`) cambia solo
                // con el modo claro/oscuro, que es «el fondo por defecto del tema».
                set_i64(view, sel(b"setBoxType:\0"), 4);
                set_i64(view, sel(b"setTitlePosition:\0"), 0);
                set_f64(view, sel(b"setBorderWidth:\0"), 0.0);
                let set_size: MsgVoidSize = std::mem::transmute(msg_send());
                set_size(view, sel(b"setContentViewMargins:\0"), CGSize { w: 0.0, h: 0.0 });
                let fill = match super::parse_rgb(&opts.background) {
                    Some(rgb) => {
                        let color_with: MsgIdColor = std::mem::transmute(msg_send());
                        color_with(cls(b"NSColor\0"), sel(b"colorWithSRGBRed:green:blue:alpha:\0"), rgb.0 as f64 / 255.0, rgb.1 as f64 / 255.0, rgb.2 as f64 / 255.0, 1.0)
                    }
                    None => get(cls(b"NSColor\0"), sel(b"windowBackgroundColor\0")),
                };
                set_id(view, sel(b"setFillColor:\0"), fill);
                // Una vista transparente no pinta su relleno: se ve lo que tiene debajo.
                if opts.transparent {
                    set_bool(view, sel(b"setTransparent:\0"), 1);
                }
                // Los anclajes → la máscara de autoajuste (NSViewMinXMargin = 1, WidthSizable = 2,
                // MaxXMargin = 4, MinYMargin = 8, HeightSizable = 16, MaxYMargin = 32; en AppKit
                // MinY es el margen de ABAJO). Anclada a dos bordes opuestos, se estira; a uno, se
                // queda a esa distancia de él; a ninguno, reparte el margen.
                let (left, top, right, bottom) = opts.anchored();
                let horizontal = match (left, right) {
                    (true, true) => 2,
                    (true, false) => 4,
                    (false, true) => 1,
                    (false, false) => 1 | 4,
                };
                let vertical = match (top, bottom) {
                    (true, true) => 16,
                    (true, false) => 8,
                    (false, true) => 32,
                    (false, false) => 8 | 32,
                };
                set_i64(view, sel(b"setAutoresizingMask:\0"), horizontal | vertical);
                if opts.corner_radius > 0 {
                    // Como el contenido de una ventana (#537): `cornerRadius` de la capa y qué
                    // esquinas (MinXMinY = 1 es la de abajo a la izquierda, MaxXMinY = 2,
                    // MinXMaxY = 4, MaxXMaxY = 8).
                    let set_u64: unsafe extern "C" fn(Id, Sel, u64) = std::mem::transmute(msg_send());
                    set_bool(view, sel(b"setWantsLayer:\0"), 1);
                    let layer = get(view, sel(b"layer\0"));
                    if !layer.is_null() {
                        let mask = if opts.corners.is_empty() {
                            15
                        } else {
                            opts.corners.split(',').fold(0u64, |m, c| {
                                m | match c.trim() {
                                    "bl" => 1,
                                    "br" => 2,
                                    "tl" => 4,
                                    "tr" => 8,
                                    _ => 0,
                                }
                            })
                        };
                        set_f64(layer, sel(b"setCornerRadius:\0"), opts.corner_radius as f64);
                        set_u64(layer, sel(b"setMaskedCorners:\0"), mask);
                        set_bool(layer, sel(b"setMasksToBounds:\0"), 1);
                    }
                }
                let (webview, delegate) = if opts.url.is_empty() {
                    (std::ptr::null_mut(), std::ptr::null_mut())
                } else {
                    let plain: MsgVoid = std::mem::transmute(msg_send());
                    let id_id: MsgIdId = std::mem::transmute(msg_send());
                    let ns_url = id_id(cls(b"NSURL\0"), sel(b"URLWithString:\0"), nsstring(&opts.url));
                    if ns_url.is_null() {
                        plain(view, sel(b"release\0"));
                        return Err(format!("ui: invalid url: {}", opts.url));
                    }
                    let delegate = get(alloc(delegate_class(), sel(b"alloc\0")), sel(b"init\0"));
                    let inner = CGRect { x: 0.0, y: 0.0, w: opts.width as f64, h: opts.height as f64 };
                    let webview = match new_webview(delegate, inner, &opts.bridge, &opts.user_script, 0.0) {
                        Ok(w) => w,
                        Err(e) => {
                            plain(delegate, sel(b"release\0"));
                            plain(view, sel(b"release\0"));
                            return Err(e);
                        }
                    };
                    // El color pedido, también bajo la página hasta que pinte (como en una
                    // ventana); sin color, el webview pinta su blanco de siempre.
                    if opts.transparent {
                        // La página decide qué se ve, como en una ventana transparente (#537).
                        let class_item: MsgId = std::mem::transmute(msg_send());
                        let id_bool: MsgIdBool = std::mem::transmute(msg_send());
                        let set_value: MsgVoidIdId = std::mem::transmute(msg_send());
                        let responds: MsgBoolSel = std::mem::transmute(msg_send());
                        let no = id_bool(cls(b"NSNumber\0"), sel(b"numberWithBool:\0"), 0);
                        set_value(webview, sel(b"setValue:forKey:\0"), no, nsstring("drawsBackground"));
                        if responds(webview, sel(b"respondsToSelector:\0"), sel(b"setUnderPageBackgroundColor:\0")) != 0 {
                            set_id(webview, sel(b"setUnderPageBackgroundColor:\0"), class_item(cls(b"NSColor\0"), sel(b"clearColor\0")));
                        }
                    } else if let Some(rgb) = super::parse_rgb(&opts.background) {
                        apply_background(std::ptr::null_mut(), webview, Some(rgb), false);
                    }
                    // La caja ajusta su contenido a su tamaño.
                    set_id(view, sel(b"setContentView:\0"), webview);
                    early_ids().lock().unwrap().insert(webview as usize, id);
                    if opts.page_events {
                        set_id(webview, sel(b"setNavigationDelegate:\0"), delegate);
                        let observe: unsafe extern "C" fn(Id, Sel, Id, Id, u64, *mut c_void) = std::mem::transmute(msg_send());
                        for key in ["title", "URL"] {
                            observe(webview, sel(b"addObserver:forKeyPath:options:context:\0"), delegate, nsstring(key), 0, std::ptr::null_mut());
                        }
                        observed_webviews().lock().unwrap().insert(webview as usize, delegate as usize);
                    }
                    let request = id_id(cls(b"NSURLRequest\0"), sel(b"requestWithURL:\0"), ns_url);
                    let _navigation = id_id(webview, sel(b"loadRequest:\0"), request);
                    (webview, delegate)
                };
                set_id(content, sel(b"addSubview:\0"), view);
                live_views().lock().unwrap().insert(id);
                Ok(ViewHandles { id, view: view as usize, webview: webview as usize, delegate: delegate as usize })
            }
        })
    }

    /// JS a la página de una vista, fire-and-forget, si la vista sigue viva cuando le toca.
    pub(super) fn view_eval_js(h: ViewHandles, js: &str, script_world: bool) {
        let js = js.to_string();
        on_main(move || {
            if h.webview == 0 || !live_views().lock().unwrap().contains(&h.id) {
                return;
            }
            // SAFETY: hilo principal; el webview es nuestro (+1) mientras la vista está viva.
            unsafe { evaluate(h.webview as Id, &js, script_world) };
        });
    }

    /// ¿Tiene este macOS mundos de contenido (`WKContentWorld`, macOS 11)? Solo mira si la clase
    /// existe: vale desde cualquier hilo.
    pub(super) fn has_content_worlds() -> bool {
        !cls(b"WKContentWorld\0").is_null()
    }

    /// El handler del modo script vive en el mundo aislado y `removeScriptMessageHandlerForName:`
    /// solo quita el del mundo de la página: sin esto el controller seguiría reteniendo al
    /// delegate de una ventana cerrada.
    unsafe fn remove_world_handler(ucc: Id) {
        // SAFETY: (del llamador) hilo principal; el controller es el del webview vivo.
        unsafe {
            if let Some(world) = script_world() {
                let remove: MsgVoidIdId = std::mem::transmute(msg_send());
                remove(ucc, sel(b"removeScriptMessageHandlerForName:contentWorld:\0"), nsstring("ray"), world);
            }
        }
    }

    /// ray-surf #551: el mundo JavaScript aislado del modo script, el mismo objeto cada vez
    /// (`worldWithName:` devuelve el mundo de ese nombre). `None` antes de macOS 11.
    unsafe fn script_world() -> Option<Id> {
        // SAFETY: (del llamador) hilo principal; mensaje de clase estándar de WebKit.
        unsafe {
            let class = cls(b"WKContentWorld\0");
            if class.is_null() {
                return None;
            }
            let named: MsgIdId = std::mem::transmute(msg_send());
            let world = named(class, sel(b"worldWithName:\0"), nsstring("ray"));
            (!world.is_null()).then_some(world)
        }
    }

    /// Evalúa `js` en el webview, sin esperar resultado: en el mundo de la página o, con
    /// `in_script_world`, en el mundo aislado (marco principal).
    unsafe fn evaluate(webview: Id, js: &str, in_script_world: bool) {
        // SAFETY: (del llamador) hilo principal y webview vivo; mensajes estándar de WebKit.
        unsafe {
            if in_script_world {
                // Sin el mundo no hay dónde entregar: evaluar en el de la página daría a la
                // página lo que era para el script.
                let Some(world) = script_world() else { return };
                type MsgEvalWorld = unsafe extern "C" fn(Id, Sel, Id, Id, Id, Id);
                let eval: MsgEvalWorld = std::mem::transmute(msg_send());
                eval(
                    webview,
                    sel(b"evaluateJavaScript:inFrame:inContentWorld:completionHandler:\0"),
                    nsstring(js),
                    std::ptr::null_mut(),
                    world,
                    std::ptr::null_mut(),
                );
                return;
            }
            let eval: MsgIdIdId = std::mem::transmute(msg_send());
            eval(webview, sel(b"evaluateJavaScript:completionHandler:\0"), nsstring(js), std::ptr::null_mut());
        }
    }

    /// Las órdenes de una vista, en el hilo principal.
    pub(super) fn view_command(h: ViewHandles, cmd: super::ViewCmd) {
        on_main(move || {
            if !live_views().lock().unwrap().contains(&h.id) {
                return; // ya se quitó (o se está quitando)
            }
            // SAFETY: hilo principal; la vista es nuestra (+1) hasta `remove_view_async`.
            unsafe {
                let view = h.view as Id;
                let get: MsgId = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                let container = get(view, sel(b"superview\0"));
                match cmd {
                    super::ViewCmd::Frame(x, y, w, hh) => {
                        if !container.is_null() {
                            let set_frame: unsafe extern "C" fn(Id, Sel, CGRect) = std::mem::transmute(msg_send());
                            set_frame(view, sel(b"setFrame:\0"), view_rect(container, x, y, w, hh));
                        }
                    }
                    super::ViewCmd::Raise | super::ViewCmd::Lower => {
                        if !container.is_null() {
                            // Volver a añadir una subvista la recoloca. Arriba: encima de todas.
                            // Abajo: justo encima de la primera subvista del contenido, que es la
                            // página de la ventana (debajo de ella no se vería).
                            let place: unsafe extern "C" fn(Id, Sel, Id, i64, Id) = std::mem::transmute(msg_send());
                            let base = get(get(container, sel(b"subviews\0")), sel(b"firstObject\0"));
                            let lower = matches!(cmd, super::ViewCmd::Lower) && !base.is_null() && base != view;
                            // Recolocar es quitar y volver a poner: quien tenía el teclado dentro
                            // de la vista lo pierde. Se le devuelve.
                            let window = get(view, sel(b"window\0"));
                            let first = if window.is_null() { std::ptr::null_mut() } else { get(window, sel(b"firstResponder\0")) };
                            place(container, sel(b"addSubview:positioned:relativeTo:\0"), view, 1, if lower { base } else { std::ptr::null_mut() });
                            if !first.is_null() && first != window {
                                let make_first: MsgBoolId = std::mem::transmute(msg_send());
                                let _ = make_first(window, sel(b"makeFirstResponder:\0"), first);
                            }
                        }
                    }
                    super::ViewCmd::Visible(on) => set_bool(view, sel(b"setHidden:\0"), !on as u8),
                    super::ViewCmd::Background(rgb) => {
                        // Una vista transparente no pinta fondo: no hay nada que cambiar (y
                        // devolverle `drawsBackground` a su página la volvería opaca).
                        let is: MsgBool = std::mem::transmute(msg_send());
                        if is(view, sel(b"isTransparent\0")) == 0 {
                            let fill = match rgb {
                                Some(rgb) => {
                                    let color_with: MsgIdColor = std::mem::transmute(msg_send());
                                    color_with(cls(b"NSColor\0"), sel(b"colorWithSRGBRed:green:blue:alpha:\0"), rgb.0 as f64 / 255.0, rgb.1 as f64 / 255.0, rgb.2 as f64 / 255.0, 1.0)
                                }
                                None => get(cls(b"NSColor\0"), sel(b"windowBackgroundColor\0")),
                            };
                            set_id(view, sel(b"setFillColor:\0"), fill);
                            if h.webview != 0 {
                                apply_background(std::ptr::null_mut(), h.webview as Id, rgb, false);
                            }
                        }
                    }
                    super::ViewCmd::Focus => {
                        let window = get(view, sel(b"window\0"));
                        if !window.is_null() {
                            let first: MsgBoolId = std::mem::transmute(msg_send());
                            let target = if h.webview != 0 { h.webview as Id } else { view };
                            let app = get(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
                            set_bool(app, sel(b"activateIgnoringOtherApps:\0"), 1);
                            set_id(window, sel(b"makeKeyAndOrderFront:\0"), std::ptr::null_mut());
                            let _ = first(window, sel(b"makeFirstResponder:\0"), target);
                        }
                    }
                }
            }
        });
    }

    /// El marco actual de una vista, en las coordenadas de `std/ui` (origen arriba a la izquierda).
    pub(super) fn view_frame(h: ViewHandles) -> Result<(i64, i64, i64, i64), String> {
        on_main_sync(move || {
            if !live_views().lock().unwrap().contains(&h.id) {
                return Err("ui: not an open view".to_string());
            }
            // SAFETY: hilo principal; la vista es nuestra (+1).
            unsafe {
                let get: MsgId = std::mem::transmute(msg_send());
                let rect_of: MsgRect = std::mem::transmute(msg_send());
                let view = h.view as Id;
                let f = rect_of(view, sel(b"frame\0"));
                let container = get(view, sel(b"superview\0"));
                let top = if container.is_null() { 0.0 } else { rect_of(container, sel(b"bounds\0")).h - f.y - f.h };
                Ok((f.x.round() as i64, top.round() as i64, f.w.round() as i64, f.h.round() as i64))
            }
        })
    }

    /// Quita la vista de su ventana y suelta lo nuestro.
    pub(super) fn remove_view_async(h: ViewHandles) {
        live_views().lock().unwrap().remove(&h.id);
        on_main(move || {
            // SAFETY: hilo principal; las tres referencias son nuestras (+1) y se sueltan una vez
            // (la fila de la vista ya salió del mapa).
            unsafe {
                let get: MsgId = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let plain: MsgVoid = std::mem::transmute(msg_send());
                if h.webview != 0 {
                    let webview = h.webview as Id;
                    set_id(webview, sel(b"setNavigationDelegate:\0"), std::ptr::null_mut());
                    stop_observing(h.webview);
                    early_ids().lock().unwrap().remove(&h.webview);
                    // El user content controller retiene FUERTE al delegate (ver close_window_async).
                    let cfg = get(webview, sel(b"configuration\0"));
                    if !cfg.is_null() {
                        let ucc = get(cfg, sel(b"userContentController\0"));
                        if !ucc.is_null() {
                            set_id(ucc, sel(b"removeScriptMessageHandlerForName:\0"), nsstring("ray"));
                            remove_world_handler(ucc);
                        }
                    }
                }
                plain(h.view as Id, sel(b"removeFromSuperview\0"));
                if h.webview != 0 {
                    plain(h.webview as Id, sel(b"release\0"));
                    plain(h.delegate as Id, sel(b"release\0"));
                }
                plain(h.view as Id, sel(b"release\0"));
            }
        });
    }

    /// El WKWebView de una ventana o de una vista (ray-surf #550): su configuración (puente IPC,
    /// shim, script de usuario, esquema `ray://`, inspector en desarrollo) y el webview. Antes
    /// vivía dentro de `open_window`; una vista con página necesita el mismo. `delegate` recibe
    /// los mensajes del puente. Hilo principal.
    unsafe fn new_webview(delegate: Id, rect: CGRect, bridge: &str, user_script: &str, titlebar_height: f64) -> Result<Id, String> {
        // SAFETY: (del llamador) hilo principal; mensajes estándar de WebKit sobre objetos recién creados.
        unsafe {
            let alloc: MsgId = std::mem::transmute(msg_send());
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
            let plain: MsgVoid = std::mem::transmute(msg_send());
            {
                // M152 — puente IPC JS→raylang: WKWebViewConfiguration con nuestro user
                // content controller. El handler "ray" recibe los postMessage (el delegate
                // implementa userContentController:didReceiveScriptMessage:) y el user
                // script inyecta window.ray.send en el MAIN frame al arrancar el documento.
                // OJO ciclo de vida: el controller retiene FUERTE al delegate — se
                // desregistra en close_window_async antes de los release.
                let init_plain: MsgId = std::mem::transmute(msg_send());
                let cfg = init_plain(
                    alloc(cls(b"WKWebViewConfiguration\0"), sel(b"alloc\0")),
                    sel(b"init\0"),
                );
                // M231: el inspector web (menú contextual "Inspect Element" y el menú Develop de
                // Safari) solo si el host lo pidió (`ray dev`, `--devtools`): `developerExtrasEnabled` es una
                // preferencia por KVC (así lo hacen Electron/tauri) y `inspectable` (13.3+) además
                // permite inspeccionar desde Safari; en producción ninguna de las dos.
                let devtools = super::devtools_enabled();
                if devtools {
                    let get_prefs: MsgId = std::mem::transmute(msg_send());
                    let prefs = get_prefs(cfg, sel(b"preferences\0"));
                    let number: MsgIdBool = std::mem::transmute(msg_send());
                    let yes = number(cls(b"NSNumber\0"), sel(b"numberWithBool:\0"), 1);
                    let set_kv: MsgVoidIdId = std::mem::transmute(msg_send());
                    set_kv(prefs, sel(b"setValue:forKey:\0"), yes, nsstring("developerExtrasEnabled"));
                }
                let get_ucc: MsgId = std::mem::transmute(msg_send());
                let ucc = get_ucc(cfg, sel(b"userContentController\0"));
                // ray-surf #551: en modo script el canal y los scripts van en un mundo
                // JavaScript propio. La página no tiene `window.webkit.messageHandlers.ray`
                // ni ve el `window.ray` del script: no hay nada que firmar ni clave que robar.
                // La misma decisión que tomó la capa común al armar el puente (`uses_script_world`):
                // si allí fue la clave, aquí el script privado va al mundo de la página.
                let world: Id = if bridge == "script" && super::uses_script_world() {
                    match script_world() {
                        Some(w) => w,
                        None => {
                            plain(cfg, sel(b"release\0"));
                            return Err("ui: bridge = \"script\" needs macOS 11 or later".to_string());
                        }
                    }
                } else {
                    std::ptr::null_mut()
                };
                if world.is_null() {
                    let add_handler: MsgVoidIdId = std::mem::transmute(msg_send());
                    add_handler(ucc, sel(b"addScriptMessageHandler:name:\0"), delegate, nsstring("ray"));
                } else {
                    type MsgAddHandlerWorld = unsafe extern "C" fn(Id, Sel, Id, Id, Id);
                    let add_handler: MsgAddHandlerWorld = std::mem::transmute(msg_send());
                    add_handler(ucc, sel(b"addScriptMessageHandler:contentWorld:name:\0"), delegate, world, nsstring("ray"));
                }
                let init_page_script: MsgInitUserScript = std::mem::transmute(msg_send());
                type MsgInitUserScriptWorld = unsafe extern "C" fn(Id, Sel, Id, i64, u8, Id) -> Id;
                let init_world_script: MsgInitUserScriptWorld = std::mem::transmute(msg_send());
                // Un user script al inicio del documento, solo en el marco principal, en el
                // mundo de la página o en el aislado.
                let init_script = |receiver: Id, source: Id, time: i64, main_only: u8| -> Id {
                    if world.is_null() {
                        init_page_script(receiver, sel(b"initWithSource:injectionTime:forMainFrameOnly:\0"), source, time, main_only)
                    } else {
                        init_world_script(receiver, sel(b"initWithSource:injectionTime:forMainFrameOnly:inContentWorld:\0"), source, time, main_only, world)
                    }
                };
                // injectionTime 0 = WKUserScriptInjectionTimeAtDocumentStart; 1 = solo main frame.
                // M328: el shim lleva la altura de la barra que la página tiene encima (0 salvo
                // `full_content`), para que reserve ese margen con `window.ray.titlebar_height`.
                let shim_src = if titlebar_height > 0.0 {
                    format!("{}window.ray.titlebar_height={};", super::RAY_JS_SHIM, titlebar_height.round() as i64)
                } else {
                    super::RAY_JS_SHIM.to_string()
                };
                // ray-minutauro #613: `window.print()` no hace nada en WKWebView; con el puente
                // en el mundo de la página pasa por el canal y abre el diálogo del sistema.
                let shim_src = if world.is_null() {
                    format!("{shim_src}window.print=function(){{window.webkit.messageHandlers.ray.postMessage(\"\\u0001print\")}};")
                } else {
                    super::script_world_shim(&shim_src)
                };
                let script = init_script(
                    alloc(cls(b"WKUserScript\0"), sel(b"alloc\0")),
                    nsstring(&shim_src),
                    0,
                    1,
                );
                // ray-surf #529: con el puente apagado la página no recibe `window.ray`; en
                // modo script tampoco (#551): el shim va al mundo aislado, para el user script.
                if bridge.is_empty() || !world.is_null() {
                    set_id(ucc, sel(b"addUserScript:\0"), script);
                }
                plain(script, sel(b"release\0")); // el controller lo retiene
                // ray-surf #528: el script del programa, tras el shim (ya tiene `window.ray`) y
                // antes que los de la página; en cada documento del marco principal.
                if !user_script.is_empty() {
                    let user = init_script(
                        alloc(cls(b"WKUserScript\0"), sel(b"alloc\0")),
                        nsstring(&super::user_script_source(&user_script)),
                        0,
                        1,
                    );
                    set_id(ucc, sel(b"addUserScript:\0"), user);
                    plain(user, sel(b"release\0"));
                }
                // M226: el esquema `ray://` — el handler es un singleton (sin estado por
                // ventana: los montajes son del proceso) y se registra SIEMPRE, porque la
                // configuration no admite cambios tras crear el webview y un programa puede
                // montar después de abrir.
                let add_scheme: MsgVoidIdId = std::mem::transmute(msg_send());
                add_scheme(cfg, sel(b"setURLSchemeHandler:forURLScheme:\0"), scheme_handler(), nsstring(super::scheme::SCHEME));

                let init_frame_cfg: MsgInitFrameCfg = std::mem::transmute(msg_send());
                let webview = init_frame_cfg(
                    alloc(webview_class(), sel(b"alloc\0")),
                    sel(b"initWithFrame:configuration:\0"),
                    rect,
                    cfg,
                );
                plain(cfg, sel(b"release\0")); // el webview posee su copia
                if webview.is_null() {
                    return Err("ui: could not create the webview".to_string());
                }
                // Un webview recién creado no acepta sueltas: su dirección puede ser la de uno
                // de una ventana ya cerrada que sí las aceptaba.
                accept_drops(webview as usize, false);
                if devtools {
                    let responds: MsgBoolSel = std::mem::transmute(msg_send());
                    if responds(webview, sel(b"respondsToSelector:\0"), sel(b"setInspectable:\0")) != 0 {
                        set_bool(webview, sel(b"setInspectable:\0"), 1);
                    }
                }
                Ok(webview)
            }
        }
    }

    pub(super) fn open_window(id: i64, title: &str, url: &str, opts: super::WindowOptions) -> Result<Win, String> {
        let title = title.to_string();
        let url = url.to_string();
        let (width, height) = (opts.width, opts.height);
        on_main_sync(move || {
            const STYLE_TITLED_CLOSABLE: u64 = 1 | 2;
            const STYLE_MINIATURIZABLE: u64 = 4;
            const STYLE_RESIZABLE: u64 = 8;
            const STYLE_UTILITY: u64 = 1 << 4;
            const STYLE_FULL_SIZE_CONTENT: u64 = 1 << 15;
            const BACKING_BUFFERED: u64 = 2;
            // M210: sin `resizable`, la máscara no lleva el bit de redimensionado (ni el botón verde).
            // M230: sin `minimizable`, tampoco el de miniaturizar (el amarillo nace deshabilitado).
            // M260: `panel` = NSPanel con máscara utility (flotante sobre la app); `borderless` =
            // máscara 0 sobre una subclase que acepta ser clave (sin ella el webview no recibiría
            // teclado).
            let is_panel = opts.kind == "panel";
            let is_borderless = opts.kind == "borderless";
            // M328: `full_content` — la vista de contenido ocupa también la barra de título
            // (NSWindowStyleMaskFullSizeContentView); los semáforos quedan flotando sobre la página.
            let is_full_content = opts.kind == "full_content";
            let style = if is_borderless {
                if opts.resizable { STYLE_RESIZABLE } else { 0 }
            } else {
                STYLE_TITLED_CLOSABLE
                    | if opts.minimizable && !is_panel { STYLE_MINIATURIZABLE } else { 0 }
                    | if opts.resizable { STYLE_RESIZABLE } else { 0 }
                    | if is_panel { STYLE_UTILITY } else { 0 }
                    | if is_full_content { STYLE_FULL_SIZE_CONTENT } else { 0 }
            };
            let parent = super::parent_native(opts.parent);
            let rect = CGRect { x: 0.0, y: 0.0, w: width as f64, h: height as f64 };
            unsafe {
                let alloc: MsgId = std::mem::transmute(msg_send());
                let init_window: MsgInitWindow = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                let plain: MsgVoid = std::mem::transmute(msg_send());
                let id_id: MsgIdId = std::mem::transmute(msg_send());
                let shared: MsgId = std::mem::transmute(msg_send());

                let window_class = if is_panel {
                    cls(b"NSPanel\0")
                } else if is_borderless {
                    borderless_window_class()
                } else {
                    cls(b"NSWindow\0")
                };
                let window = init_window(
                    alloc(window_class, sel(b"alloc\0")),
                    sel(b"initWithContentRect:styleMask:backing:defer:\0"),
                    rect,
                    style,
                    BACKING_BUFFERED,
                    0,
                );
                if window.is_null() {
                    return Err("ui: could not create the window".to_string());
                }
                // M260: panel flotante; siempre encima; ventana dueña.
                if is_panel {
                    set_bool(window, sel(b"setFloatingPanel:\0"), 1);
                }
                if opts.always_on_top {
                    let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
                    set_i64(window, sel(b"setLevel:\0"), NS_FLOATING_WINDOW_LEVEL);
                }
                if is_borderless {
                    set_bool(window, sel(b"setMovableByWindowBackground:\0"), 1);
                }
                if let Some(parent) = parent {
                    let add_child: MsgVoidIdI64 = std::mem::transmute(msg_send());
                    add_child(parent as Id, sel(b"addChildWindow:ordered:\0"), window, NS_WINDOW_ABOVE);
                }
                // ¡La trampa nº1!: los NSWindow programáticos se AUTOLIBERAN al cerrarse; el
                // registro guarda el puntero → use-after-free en el siguiente close(h). El
                // ciclo de vida es nuestro: retención del registro + release explícito.
                set_bool(window, sel(b"setReleasedWhenClosed:\0"), 0);
                set_id(window, sel(b"setTitle:\0"), nsstring(&title));
                // M328: barra transparente y sin título — la página pinta esa franja; la altura
                // real de la barra (frame − contentLayoutRect) se le da al shim para que reserve
                // el margen (`window.ray.titlebar_height`).
                let mut titlebar_height = 0.0;
                if is_full_content {
                    // #270: una barra más alta = una NSToolbar vacía con estilo unified (11+):
                    // compacta ≈ 40 pt, normal ≈ 52 pt; AppKit centra los semáforos en ella.
                    if !opts.titlebar.is_empty() {
                        let responds: MsgBoolSel = std::mem::transmute(msg_send());
                        if responds(window, sel(b"respondsToSelector:\0"), sel(b"setToolbarStyle:\0")) != 0 {
                            let init_id: MsgIdId = std::mem::transmute(msg_send());
                            let toolbar = init_id(alloc(cls(b"NSToolbar\0"), sel(b"alloc\0")), sel(b"initWithIdentifier:\0"), nsstring("ray.titlebar"));
                            let set_tb: MsgVoidId = std::mem::transmute(msg_send());
                            set_bool(toolbar, sel(b"setShowsBaselineSeparator:\0"), 0);
                            set_tb(window, sel(b"setToolbar:\0"), toolbar);
                            plain(toolbar, sel(b"release\0"));
                            let set_style: MsgVoidI64 = std::mem::transmute(msg_send());
                            // NSWindowToolbarStyleUnified = 3, UnifiedCompact = 4.
                            set_style(window, sel(b"setToolbarStyle:\0"), if opts.titlebar == "compact" { 4 } else { 3 });
                        }
                    }
                    let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
                    set_bool(window, sel(b"setTitlebarAppearsTransparent:\0"), 1);
                    set_i64(window, sel(b"setTitleVisibility:\0"), 1); // NSWindowTitleHidden
                    let rect_of: MsgRect = std::mem::transmute(msg_send());
                    let frame = rect_of(window, sel(b"frame\0"));
                    let content = rect_of(window, sel(b"contentLayoutRect\0"));
                    titlebar_height = (frame.h - content.h).max(0.0);
                    if super::ui_trace() {
                        eprintln!("[ui] titlebar height {}", titlebar_height.round() as i64);
                    }
                }
                // M224: la barra de título del color del tema (como Sublime): la barra se vuelve
                // transparente y deja ver el fondo de la ventana, que se pinta del color pedido;
                // la apariencia (Aqua/DarkAqua) sale de la luminancia para que el título y los
                // controles contrasten. La página pinta su propio fondo opaco encima.
                if let Some(rgb) = super::parse_rgb(&opts.titlebar_color) {
                    apply_titlebar(window, Some(rgb));
                }

                // M152: el delegate nace ANTES del webview — el puente IPC lo registra como
                // script message handler en la configuration con la que el webview se crea.
                // (Antes nacía después; el reorden es deliberado.)
                let delegate = alloc(delegate_class(), sel(b"alloc\0"));
                let delegate = {
                    let init: MsgId = std::mem::transmute(msg_send());
                    init(delegate, sel(b"init\0"))
                };

                let webview = new_webview(delegate, rect, &opts.bridge, &opts.user_script, titlebar_height)?;
                // M262: el webview NO es el contentView: va dentro de un NSView contenedor
                // plano, con máscara NSViewWidthSizable (2) | NSViewHeightSizable (16). El
                // Web Inspector acoplado se añade como HERMANO del webview en su superview y
                // reparte la altura del superview entre ambos; con el webview como contentView
                // ese superview era el marco de la ventana (título incluido) y, al
                // redimensionar, la página quedaba más alta que el área visible y cortada por
                // arriba hasta cerrar el inspector. Es la disposición de MiniBrowser/Safari.
                let init_frame: MsgInitFrame = std::mem::transmute(msg_send());
                let container = init_frame(alloc(cls(b"NSView\0"), sel(b"alloc\0")), sel(b"initWithFrame:\0"), rect);
                if container.is_null() {
                    return Err("ui: could not create the content view".to_string());
                }
                let set_mask: MsgVoidI64 = std::mem::transmute(msg_send());
                set_mask(webview, sel(b"setAutoresizingMask:\0"), 18);
                set_id(container, sel(b"addSubview:\0"), webview);
                set_id(window, sel(b"setContentView:\0"), container);
                plain(container, sel(b"release\0")); // la ventana lo retiene

                // ray-surf #550: una ventana sin página (url "") es un contenedor de vistas: su
                // webview no carga nada y queda oculto, y se ve el fondo de la ventana.
                let ns_url = if url.is_empty() { std::ptr::null_mut() } else { id_id(cls(b"NSURL\0"), sel(b"URLWithString:\0"), nsstring(&url)) };
                if ns_url.is_null() && !url.is_empty() {
                    return Err(format!("ui: invalid url: {url}"));
                }
                if url.is_empty() {
                    set_bool(webview, sel(b"setHidden:\0"), 1);
                }
                let request = if url.is_empty() { std::ptr::null_mut() } else { id_id(cls(b"NSURLRequest\0"), sel(b"requestWithURL:\0"), ns_url) };
                {
                    let mut early = early_ids().lock().unwrap();
                    early.insert(window as usize, id);
                    early.insert(webview as usize, id);
                }
                // ray-surf #528: referencia débil del webview; el delegate vive lo que la ventana.
                if opts.page_events {
                    set_id(webview, sel(b"setNavigationDelegate:\0"), delegate);
                    let observe: unsafe extern "C" fn(Id, Sel, Id, Id, u64, *mut c_void) = std::mem::transmute(msg_send());
                    for key in ["title", "URL"] {
                        observe(webview, sel(b"addObserver:forKeyPath:options:context:\0"), delegate, nsstring(key), 0, std::ptr::null_mut());
                    }
                    observed_webviews().lock().unwrap().insert(webview as usize, delegate as usize);
                }
                if !request.is_null() {
                    let _navigation = id_id(webview, sel(b"loadRequest:\0"), request);
                }

                // El delegate NO es retenido por la ventana (referencia débil de AppKit): se
                // retiene en el registro y se libera junto a la ventana (el controller, en
                // cambio, sí lo retiene fuerte hasta el desregistro del close).
                set_id(window, sel(b"setDelegate:\0"), delegate);

                // M210: tamaño mínimo del área de contenido, centrado opcional y, si hay nombre de
                // autosave, el SISTEMA restaura aquí el frame guardado (y lo guarda al mover/cerrar)
                // — va DESPUÉS del center para que el frame recordado gane al centrado.
                if opts.min_width > 0 || opts.min_height > 0 {
                    let set_size: MsgVoidSize = std::mem::transmute(msg_send());
                    set_size(window, sel(b"setContentMinSize:\0"), CGSize { w: opts.min_width as f64, h: opts.min_height as f64 });
                }
                if opts.center {
                    plain(window, sel(b"center\0"));
                }
                if !opts.autosave.is_empty() {
                    let set_name: MsgBoolId = std::mem::transmute(msg_send());
                    set_name(window, sel(b"setFrameAutosaveName:\0"), nsstring(&opts.autosave));
                }
                // #245: una posición explícita gana al centrado y al frame recordado; antes de
                // mostrar la ventana, así no salta.
                if opts.place == "at" {
                    let screen = CGDisplayBounds(CGMainDisplayID());
                    let set_point: MsgVoidPoint = std::mem::transmute(msg_send());
                    set_point(window, sel(b"setFrameTopLeftPoint:\0"), CGPoint { x: opts.x as f64, y: screen.h - opts.y as f64 });
                }
                // M327: el fondo bajo la página ANTES de mostrar la ventana — el primer fotograma
                // ya sale del color del tema. El fondo de la ventana solo si la barra no lo puso.
                if let Some(rgb) = super::effective_background(&opts) {
                    apply_background(window, webview, Some(rgb), opts.titlebar_color.is_empty());
                }
                // ray-surf #537: ventana sin fondo y/o con las esquinas del contenido redondeadas.
                if opts.transparent || opts.corner_radius > 0 {
                    let class_item: MsgId = std::mem::transmute(msg_send());
                    let clear = class_item(cls(b"NSColor\0"), sel(b"clearColor\0"));
                    // El fondo de la ventana solo se quita si se pidió transparente o no tiene
                    // borde: en una ventana con barra, ese fondo es lo que pinta la barra
                    // (`titlebar_color`), y sus esquinas ya son las del sistema.
                    if opts.transparent || is_borderless {
                        set_bool(window, sel(b"setOpaque:\0"), 0);
                        set_id(window, sel(b"setBackgroundColor:\0"), clear);
                    }
                    if opts.transparent {
                        // La página decide qué se ve: el webview deja de pintar su blanco.
                        let id_bool: MsgIdBool = std::mem::transmute(msg_send());
                        let set_value: MsgVoidIdId = std::mem::transmute(msg_send());
                        let responds: MsgBoolSel = std::mem::transmute(msg_send());
                        let no = id_bool(cls(b"NSNumber\0"), sel(b"numberWithBool:\0"), 0);
                        set_value(webview, sel(b"setValue:forKey:\0"), no, nsstring("drawsBackground"));
                        if responds(webview, sel(b"respondsToSelector:\0"), sel(b"setUnderPageBackgroundColor:\0")) != 0 {
                            set_id(webview, sel(b"setUnderPageBackgroundColor:\0"), clear);
                        }
                    }
                    if opts.corner_radius > 0 {
                        // El contenedor del webview recorta a su capa: `cornerRadius` y qué
                        // esquinas (kCALayerMinXMinYCorner = 1 es la de abajo a la izquierda,
                        // MaxXMinY = 2, MinXMaxY = 4, MaxXMaxY = 8; el origen de AppKit está abajo).
                        let get: MsgId = std::mem::transmute(msg_send());
                        let set_f64: unsafe extern "C" fn(Id, Sel, f64) = std::mem::transmute(msg_send());
                        let set_u64: unsafe extern "C" fn(Id, Sel, u64) = std::mem::transmute(msg_send());
                        let content = get(window, sel(b"contentView\0"));
                        set_bool(content, sel(b"setWantsLayer:\0"), 1);
                        let layer = get(content, sel(b"layer\0"));
                        if !layer.is_null() {
                            let mask = if opts.corners.is_empty() {
                                15
                            } else {
                                opts.corners.split(',').fold(0u64, |m, c| {
                                    m | match c.trim() {
                                        "bl" => 1,
                                        "br" => 2,
                                        "tl" => 4,
                                        "tr" => 8,
                                        _ => 0,
                                    }
                                })
                            };
                            set_f64(layer, sel(b"setCornerRadius:\0"), opts.corner_radius as f64);
                            set_u64(layer, sel(b"setMaskedCorners:\0"), mask);
                            set_bool(layer, sel(b"setMasksToBounds:\0"), 1);
                        }
                    }
                }
                set_id(window, sel(b"makeKeyAndOrderFront:\0"), std::ptr::null_mut());
                // Un binario sin bundle abre DETRÁS de las demás apps si no se activa.
                let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
                set_bool(app, sel(b"activateIgnoringOtherApps:\0"), 1);

                Ok(Win::Mac {
                    window: window as usize,
                    webview: webview as usize,
                    delegate: delegate as usize,
                })
            }
        })
    }

    /// Ejecuta JS en el webview, fire-and-forget (completionHandler nil), en el hilo principal.
    pub(super) fn eval_js(webview: usize, js: &str, script_world: bool) {
        let js = js.to_string();
        on_main(move || unsafe { evaluate(webview as Id, &js, script_world) });
    }

    /// Cierra y LIBERA la ventana en el hilo principal, asíncrono (llamable desde un Drop).
    /// M229: trae la ventana al frente con foco (y activa la app: sin bundle puede estar detrás).
    /// M235: NSPasteboard general — no necesita NSApplication ni hilo principal.
    pub(super) fn clipboard_write(text: &str) -> Result<(), String> {
        unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let clear: MsgI64 = std::mem::transmute(msg_send());
            let set: MsgIdIdId = std::mem::transmute(msg_send());
            let pb = get(cls(b"NSPasteboard\0"), sel(b"generalPasteboard\0"));
            if pb.is_null() {
                return Err("ui: clipboard unavailable".to_string());
            }
            let _ = clear(pb, sel(b"clearContents\0"));
            let ty = nsstring("public.utf8-plain-text");
            let s = nsstring(text);
            set(pb, sel(b"setString:forType:\0"), s, ty);
        }
        Ok(())
    }

    pub(super) fn clipboard_read() -> Result<String, String> {
        unsafe {
            let get: MsgId = std::mem::transmute(msg_send());
            let get_t: MsgIdId = std::mem::transmute(msg_send());
            let utf8: MsgCStr = std::mem::transmute(msg_send());
            let pb = get(cls(b"NSPasteboard\0"), sel(b"generalPasteboard\0"));
            if pb.is_null() {
                return Err("ui: clipboard unavailable".to_string());
            }
            let ty = nsstring("public.utf8-plain-text");
            let s = get_t(pb, sel(b"stringForType:\0"), ty);
            if s.is_null() {
                return Ok(String::new());
            }
            let c = utf8(s, sel(b"UTF8String\0"));
            if c.is_null() {
                return Ok(String::new());
            }
            Ok(std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned())
        }
    }

    /// M224/M239: la barra de título del color pedido (transparente sobre el fondo de la ventana,
    /// apariencia por luminancia) o, con `None`, la del sistema (fondo estándar, sin transparencia,
    /// apariencia heredada). SAFETY: en el hilo principal, sobre una NSWindow viva.
    unsafe fn apply_titlebar(window: Id, rgb: Option<(u8, u8, u8)>) {
        unsafe {
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
            let id_id: MsgIdId = std::mem::transmute(msg_send());
            let class_item: MsgId = std::mem::transmute(msg_send());
            match rgb {
                Some(rgb) => {
                    let color_with: MsgIdColor = std::mem::transmute(msg_send());
                    let color = color_with(
                        cls(b"NSColor\0"),
                        sel(b"colorWithSRGBRed:green:blue:alpha:\0"),
                        rgb.0 as f64 / 255.0,
                        rgb.1 as f64 / 255.0,
                        rgb.2 as f64 / 255.0,
                        1.0,
                    );
                    set_id(window, sel(b"setBackgroundColor:\0"), color);
                    set_bool(window, sel(b"setTitlebarAppearsTransparent:\0"), 1);
                    let name = if super::is_dark(rgb) { "NSAppearanceNameDarkAqua" } else { "NSAppearanceNameAqua" };
                    let appearance = id_id(cls(b"NSAppearance\0"), sel(b"appearanceNamed:\0"), nsstring(name));
                    if !appearance.is_null() {
                        set_id(window, sel(b"setAppearance:\0"), appearance);
                    }
                }
                None => {
                    // M387 (ray-elements #141): una ventana `full_content` (título oculto, M328)
                    // vive con la barra transparente; devolverla opaca le quitaba a la página la
                    // franja de la barra (`innerHeight` −28 px) con `titlebar_height` aún en 28.
                    // «Sistema» aquí es: fondo y apariencia heredados, barra como se abrió.
                    let title_visibility: MsgI64 = std::mem::transmute(msg_send());
                    let hidden_title = title_visibility(window, sel(b"titleVisibility\0")) == 1;
                    set_bool(window, sel(b"setTitlebarAppearsTransparent:\0"), u8::from(hidden_title));
                    set_id(window, sel(b"setAppearance:\0"), std::ptr::null_mut());
                    let default = class_item(cls(b"NSColor\0"), sel(b"windowBackgroundColor\0"));
                    if !default.is_null() {
                        set_id(window, sel(b"setBackgroundColor:\0"), default);
                    }
                }
            }
        }
    }

    /// M239: `set_titlebar_color` sobre una ventana abierta (en el hilo principal).
    pub(super) fn set_titlebar_async(window: usize, rgb: Option<(u8, u8, u8)>) {
        on_main(move || unsafe { apply_titlebar(window as Id, rgb) });
    }

    /// M327: el color bajo la página. `underPageBackgroundColor` (macOS 12+; se comprueba con
    /// respondsToSelector) es lo que WebKit pinta hasta que el documento tiene fondo, y
    /// `drawsBackground = NO` (KVC, el mismo interruptor que usan wry/tauri) evita el blanco
    /// propio del webview. `window_too` pinta además el fondo de la NSWindow (lo que asoma bajo
    /// una barra transparente), solo cuando `titlebar_color` no lo fijó ya.
    unsafe fn apply_background(window: Id, webview: Id, rgb: Option<(u8, u8, u8)>, window_too: bool) {
        unsafe {
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let set_value: MsgVoidIdId = std::mem::transmute(msg_send());
            let responds: MsgBoolSel = std::mem::transmute(msg_send());
            let id_bool: MsgIdBool = std::mem::transmute(msg_send());
            let class_item: MsgId = std::mem::transmute(msg_send());
            let has_under = responds(webview, sel(b"respondsToSelector:\0"), sel(b"setUnderPageBackgroundColor:\0")) != 0;
            match rgb {
                Some(rgb) => {
                    let color_with: MsgIdColor = std::mem::transmute(msg_send());
                    let color = color_with(
                        cls(b"NSColor\0"),
                        sel(b"colorWithSRGBRed:green:blue:alpha:\0"),
                        rgb.0 as f64 / 255.0,
                        rgb.1 as f64 / 255.0,
                        rgb.2 as f64 / 255.0,
                        1.0,
                    );
                    if window_too {
                        set_id(window, sel(b"setBackgroundColor:\0"), color);
                    }
                    if has_under {
                        set_id(webview, sel(b"setUnderPageBackgroundColor:\0"), color);
                    }
                    let no = id_bool(cls(b"NSNumber\0"), sel(b"numberWithBool:\0"), 0);
                    set_value(webview, sel(b"setValue:forKey:\0"), no, nsstring("drawsBackground"));
                }
                None => {
                    if has_under {
                        set_id(webview, sel(b"setUnderPageBackgroundColor:\0"), std::ptr::null_mut());
                    }
                    let yes = id_bool(cls(b"NSNumber\0"), sel(b"numberWithBool:\0"), 1);
                    set_value(webview, sel(b"setValue:forKey:\0"), yes, nsstring("drawsBackground"));
                    if window_too {
                        let default = class_item(cls(b"NSColor\0"), sel(b"windowBackgroundColor\0"));
                        if !default.is_null() {
                            set_id(window, sel(b"setBackgroundColor:\0"), default);
                        }
                    }
                }
            }
        }
    }

    /// M327: `set_background` sobre una ventana abierta (en el hilo principal); solo el webview.
    /// `clear`: la ventana se abrió transparente y se pide «sin color»: vuelve a no pintar
    /// nada (devolverle `drawsBackground` al webview la volvería opaca).
    pub(super) fn set_background_async(window: usize, webview: usize, rgb: Option<(u8, u8, u8)>, window_too: bool, clear: bool) {
        on_main(move || unsafe {
            if clear {
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                if window_too {
                    let class_item: MsgId = std::mem::transmute(msg_send());
                    set_id(window as Id, sel(b"setBackgroundColor:\0"), class_item(cls(b"NSColor\0"), sel(b"clearColor\0")));
                }
                let set_value: MsgVoidIdId = std::mem::transmute(msg_send());
                let responds: MsgBoolSel = std::mem::transmute(msg_send());
                let id_bool: MsgIdBool = std::mem::transmute(msg_send());
                let class_item: MsgId = std::mem::transmute(msg_send());
                let webview = webview as Id;
                let no = id_bool(cls(b"NSNumber\0"), sel(b"numberWithBool:\0"), 0);
                set_value(webview, sel(b"setValue:forKey:\0"), no, nsstring("drawsBackground"));
                if responds(webview, sel(b"respondsToSelector:\0"), sel(b"setUnderPageBackgroundColor:\0")) != 0 {
                    set_id(webview, sel(b"setUnderPageBackgroundColor:\0"), class_item(cls(b"NSColor\0"), sel(b"clearColor\0")));
                }
                return;
            }
            apply_background(window as Id, webview as Id, rgb, window_too)
        });
    }

    const NS_FLOATING_WINDOW_LEVEL: i64 = 3;
    /// NSApplicationPresentationAutoHideToolbar.
    const NS_PRESENTATION_AUTO_HIDE_TOOLBAR: u64 = 1 << 11;
    /// NSApplicationPresentationFullScreen.
    const NS_PRESENTATION_FULL_SCREEN: u64 = 1 << 10;
    /// NSApplicationPresentationAutoHideMenuBar.
    const NS_PRESENTATION_AUTO_HIDE_MENU_BAR: u64 = 1 << 2;
    const NS_WINDOW_ABOVE: i64 = 1;
    const STYLE_MASK_FULLSCREEN: u64 = 1 << 14;

    /// M260: NSWindow sin marco que ACEPTA ser ventana clave (por defecto una borderless no lo es y
    /// el webview no recibiría teclado). Una clase por proceso.
    fn borderless_window_class() -> Id {
        static CLASS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *CLASS.get_or_init(|| {
            extern "C" fn can_become_key(_this: Id, _sel: Sel) -> bool {
                true
            }
            unsafe {
                let cls_new = objc_allocateClassPair(cls(b"NSWindow\0"), c"RayBorderlessWindow".as_ptr(), 0);
                class_addMethod(cls_new, sel(b"canBecomeKeyWindow\0"), can_become_key as extern "C" fn(Id, Sel) -> bool as *const c_void, c"B@:".as_ptr());
                class_addMethod(cls_new, sel(b"canBecomeMainWindow\0"), can_become_key as extern "C" fn(Id, Sel) -> bool as *const c_void, c"B@:".as_ptr());
                objc_registerClassPair(cls_new);
                cls_new as usize
            }
        }) as Id
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> CGRect;
    }

    /// ray-surf #528: los webviews con KVO de `title`/`URL` y su observador (el delegate). Un
    /// observador que sobrevive al webview es una excepción de AppKit, y quitarlo dos veces
    /// también: este mapa dice si queda por quitar.
    fn observed_webviews() -> &'static std::sync::Mutex<std::collections::HashMap<usize, usize>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, usize>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    /// ray-surf #528: la última URL contada en un `navigation`, por webview.
    fn last_urls() -> &'static std::sync::Mutex<std::collections::HashMap<usize, String>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, String>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    /// Quita los observadores de un webview, si los tiene. En el hilo principal, con el webview
    /// vivo: los dos caminos de cierre (el del programa y el del usuario) pasan por aquí.
    unsafe fn stop_observing(webview: usize) {
        last_urls().lock().unwrap().remove(&webview);
        let Some(delegate) = observed_webviews().lock().unwrap().remove(&webview) else { return };
        // SAFETY: (del llamador) webview y delegate vivos; mensajes estándar de KVO.
        unsafe {
            let remove: MsgIdIdId = std::mem::transmute(msg_send());
            for key in ["title", "URL"] {
                remove(webview as Id, sel(b"removeObserver:forKeyPath:\0"), delegate as Id, nsstring(key));
            }
        }
    }

    /// ray-surf #531: las ventanas hijas ocultas y el id de su madre (ver `Visible`).
    fn hidden_children() -> &'static std::sync::Mutex<std::collections::HashMap<i64, i64>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, i64>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    /// M260: operaciones de geometría/estado en el hilo principal. Las coordenadas de
    /// `set_position` son de PANTALLA con origen arriba-izquierda (como Windows/GTK): se convierten
    /// al origen abajo-izquierda de AppKit con la altura de la pantalla principal.
    pub(super) fn window_command(window: usize, cmd: super::WindowCmd) {
        use super::WindowCmd as C;
        on_main(move || {
            // SAFETY: mensajes estándar de NSWindow en el hilo principal.
            unsafe {
                let w = window as Id;
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let set_i64: MsgVoidI64 = std::mem::transmute(msg_send());
                let plain: MsgVoid = std::mem::transmute(msg_send());
                match cmd {
                    C::Fullscreen(on) => {
                        let mask: MsgU64 = std::mem::transmute(msg_send());
                        let is_full = mask(w, sel(b"styleMask\0")) & STYLE_MASK_FULLSCREEN != 0;
                        if is_full != on {
                            set_id(w, sel(b"toggleFullScreen:\0"), std::ptr::null_mut());
                        }
                    }
                    C::AlwaysOnTop(on) => set_i64(w, sel(b"setLevel:\0"), if on { NS_FLOATING_WINDOW_LEVEL } else { 0 }),
                    C::Size(cw, ch) => {
                        let set_size: MsgVoidSize = std::mem::transmute(msg_send());
                        set_size(w, sel(b"setContentSize:\0"), CGSize { w: cw as f64, h: ch as f64 });
                    }
                    C::Position(x, y) => {
                        let screen = CGDisplayBounds(CGMainDisplayID());
                        let set_point: MsgVoidPoint = std::mem::transmute(msg_send());
                        set_point(w, sel(b"setFrameTopLeftPoint:\0"), CGPoint { x: x as f64, y: screen.h - y as f64 });
                    }
                    C::Center => plain(w, sel(b"center\0")),
                    C::Minimize => set_id(w, sel(b"miniaturize:\0"), std::ptr::null_mut()),
                    // ray-surf #531. `orderOut:` SUELTA a una ventana hija de su madre, así que
                    // se apunta de quién era (por id: la madre puede cerrarse entre tanto) y al
                    // mostrarla se vuelve a colgar, que además la ordena encima.
                    C::Visible(false) => {
                        let get_id: MsgId = std::mem::transmute(msg_send());
                        let parent = get_id(w, sel(b"parentWindow\0"));
                        if !parent.is_null()
                            && let (Some(child), Some(parent)) = (window_id_of(w), window_id_of(parent))
                        {
                            hidden_children().lock().unwrap().insert(child, parent);
                        }
                        set_id(w, sel(b"orderOut:\0"), std::ptr::null_mut());
                    }
                    C::Visible(true) => {
                        let parent = window_id_of(w).and_then(|child| hidden_children().lock().unwrap().remove(&child)).and_then(|parent| {
                            match super::windows().lock().unwrap().get(&parent) {
                                Some(super::WinState { win: Win::Mac { window, .. }, closed: false, .. }) => Some(*window),
                                _ => None,
                            }
                        });
                        match parent {
                            Some(parent) => {
                                let add_child: MsgVoidIdI64 = std::mem::transmute(msg_send());
                                add_child(parent as Id, sel(b"addChildWindow:ordered:\0"), w, NS_WINDOW_ABOVE);
                            }
                            None => set_id(w, sel(b"orderFront:\0"), std::ptr::null_mut()),
                        }
                    }
                    C::Maximize => set_id(w, sel(b"zoom:\0"), std::ptr::null_mut()),
                    // M441 (rayreq #312): `setAppearance:` (nil = la del sistema). Los menús
                    // contextuales, las hojas y los diálogos anclados a la ventana la heredan.
                    C::Appearance(a) => set_id(w, sel(b"setAppearance:\0"), appearance_id(a)),
                }
            }
        });
    }

    /// M441: el `NSAppearance` de un modo; nulo para `System` (= heredar).
    unsafe fn appearance_id(a: super::Appearance) -> Id {
        let name = match a {
            super::Appearance::System => return std::ptr::null_mut(),
            super::Appearance::Light => "NSAppearanceNameAqua",
            super::Appearance::Dark => "NSAppearanceNameDarkAqua",
        };
        // SAFETY: mensaje de clase estándar; devuelve un objeto compartido (autoreleased).
        unsafe {
            let id_id: MsgIdId = std::mem::transmute(msg_send());
            id_id(cls(b"NSAppearance\0"), sel(b"appearanceNamed:\0"), nsstring(name))
        }
    }

    /// M441: `NSApp.appearance` — toda la app (About incluido) y las ventanas que se abran después.
    pub(super) fn app_appearance(a: super::Appearance) {
        on_main(move || {
            // SAFETY: mensajes estándar de NSApplication en el hilo principal.
            unsafe {
                let shared: MsgId = std::mem::transmute(msg_send());
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
                set_id(app, sel(b"setAppearance:\0"), appearance_id(a));
            }
        });
    }

    /// #245/M441: el marco de una ventana YA en el hilo principal — esquina superior izquierda
    /// en coordenadas arriba-izquierda y tamaño del área de contenido.
    unsafe fn frame_tuple(w: Id) -> (i64, i64, i64, i64) {
        // SAFETY: mensajes estándar de NSWindow/NSView; el llamador está en el hilo principal.
        unsafe {
            let rect_of: MsgRect = std::mem::transmute(msg_send());
            let get_id: MsgId = std::mem::transmute(msg_send());
            let frame = rect_of(w, sel(b"frame\0"));
            let content = get_id(w, sel(b"contentView\0"));
            let size = if content.is_null() { frame } else { rect_of(content, sel(b"frame\0")) };
            let screen = CGDisplayBounds(CGMainDisplayID());
            let top = screen.h - (frame.y + frame.h);
            (frame.x.round() as i64, top.round() as i64, size.w.round() as i64, size.h.round() as i64)
        }
    }

    /// #245: el marco de la ventana en el hilo principal — esquina superior izquierda del marco
    /// en coordenadas arriba-izquierda (las de `set_position`) y tamaño del área de contenido.
    pub(super) fn window_frame(window: usize) -> Result<(i64, i64, i64, i64), String> {
        on_main_sync(move || Ok(unsafe { frame_tuple(window as Id) }))
    }

    /// M441 (rayreq #316): `[NSScreen screens]` → el `visibleFrame` de cada una (sin barra de
    /// menús ni dock) en coordenadas arriba-izquierda de la principal, que va primero.
    pub(super) fn screens() -> Result<Vec<(i64, i64, i64, i64)>, String> {
        on_main_sync(move || {
            // SAFETY: mensajes estándar de NSScreen/NSArray en el hilo principal.
            unsafe {
                let get_id: MsgId = std::mem::transmute(msg_send());
                let count: MsgU64 = std::mem::transmute(msg_send());
                let at: MsgIdI64 = std::mem::transmute(msg_send());
                let rect_of: MsgRect = std::mem::transmute(msg_send());
                let list = get_id(cls(b"NSScreen\0"), sel(b"screens\0"));
                if list.is_null() {
                    return Err("ui: no screens".to_string());
                }
                let main_h = CGDisplayBounds(CGMainDisplayID()).h;
                let n = count(list, sel(b"count\0"));
                let mut out = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let s = at(list, sel(b"objectAtIndex:\0"), i as i64);
                    let r = rect_of(s, sel(b"visibleFrame\0"));
                    let top = main_h - (r.y + r.h);
                    out.push((r.x.round() as i64, top.round() as i64, r.w.round() as i64, r.h.round() as i64));
                }
                Ok(out)
            }
        })
    }

    /// M257: `setTitle:` en el hilo principal.
    pub(super) fn set_title_async(window: usize, title: &str) {
        let title = title.to_string();
        on_main(move || {
            // SAFETY: mensaje estándar de NSWindow en el hilo principal (ventana viva o ya
            // liberada por el sistema: `[window close]` no invalida el puntero hasta el drop).
            unsafe {
                let set_id: MsgVoidId = std::mem::transmute(msg_send());
                set_id(window as Id, sel(b"setTitle:\0"), nsstring(&title));
            }
        });
    }

    /// M257: `setDocumentEdited:` — el punto de "modificado" en el botón de cerrar.
    pub(super) fn set_edited_async(window: usize, edited: bool) {
        on_main(move || {
            // SAFETY: mensaje estándar de NSWindow en el hilo principal.
            unsafe {
                let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
                set_bool(window as Id, sel(b"setDocumentEdited:\0"), edited as u8);
            }
        });
    }

    /// `webview` = la página de la ventana, o 0 si no tiene: tras venir al frente, el teclado
    /// es suyo (ray-surf #550: lo tenía una vista).
    pub(super) fn focus_window_async(window: usize, webview: usize) {
        on_main(move || unsafe {
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let set_bool: MsgVoidBool = std::mem::transmute(msg_send());
            let shared: MsgId = std::mem::transmute(msg_send());
            let app = shared(cls(b"NSApplication\0"), sel(b"sharedApplication\0"));
            set_bool(app, sel(b"activateIgnoringOtherApps:\0"), 1);
            set_id(window as Id, sel(b"makeKeyAndOrderFront:\0"), std::ptr::null_mut());
            if webview != 0 {
                let first: MsgBoolId = std::mem::transmute(msg_send());
                let _ = first(window as Id, sel(b"makeFirstResponder:\0"), webview as Id);
            }
        });
    }

    pub(super) fn close_window_async(window: usize, webview: usize, delegate: usize) {
        on_main(move || unsafe {
            let set_id: MsgVoidId = std::mem::transmute(msg_send());
            let plain: MsgVoid = std::mem::transmute(msg_send());
            // El delegate se desengancha ANTES del close: el registro ya no tiene la entrada y
            // el evento `closed` ya se emitió — el callback no debe correr sobre un mapa vacío.
            set_id(window as Id, sel(b"setDelegate:\0"), std::ptr::null_mut());
            // ray-surf #528: y el de navegación, para que una carga en curso no llame a nadie.
            set_id(webview as Id, sel(b"setNavigationDelegate:\0"), std::ptr::null_mut());
            stop_observing(webview);
            {
                let mut early = early_ids().lock().unwrap();
                early.remove(&window);
                early.remove(&webview);
            }
            // M152: el user content controller retiene FUERTE al delegate (asimetría con el
            // delegate de ventana, que es weak) — desregistrar el handler ANTES de los
            // release o el delegate sobrevive con la ventana muerta. El controller se pide
            // VÍA el webview: WKWebView COPIA su configuration en el init (el puntero
            // pre-init sería otro objeto).
            let get_id: MsgId = std::mem::transmute(msg_send());
            let cfg = get_id(webview as Id, sel(b"configuration\0"));
            if !cfg.is_null() {
                let ucc = get_id(cfg, sel(b"userContentController\0"));
                if !ucc.is_null() {
                    set_id(ucc, sel(b"removeScriptMessageHandlerForName:\0"), nsstring("ray"));
                    remove_world_handler(ucc);
                }
            }
            plain(window as Id, sel(b"close\0"));
            // Nuestras retenciones (alloc/init): la ventana, el webview y el delegate (la
            // configuration/controller mueren con el webview: el init la copió y la posee).
            plain(webview as Id, sel(b"release\0"));
            plain(delegate as Id, sel(b"release\0"));
            plain(window as Id, sel(b"release\0"));
        });
    }
}

// ── Linux: GTK3 + WebKitGTK por dlopen (sin headers de build; sin las libs → Err claro) ──────
#[cfg(target_os = "linux")]
mod gtk {
    use super::Win;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    unsafe extern "C" {
        fn dlopen(path: *const std::ffi::c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
    }
    const RTLD_NOW: i32 = 2;
    // GLOBAL: los símbolos de webkit resuelven contra los de gtk/glib ya cargados (una sola
    // instancia de cada biblioteca en el proceso).
    const RTLD_GLOBAL: i32 = 0x100;

    type Widget = *mut c_void;
    type FnInitCheck = unsafe extern "C" fn(*mut i32, *mut c_void) -> i32;
    type FnMain = unsafe extern "C" fn();
    type FnWindowNew = unsafe extern "C" fn(i32) -> Widget;
    type FnSetTitle = unsafe extern "C" fn(Widget, *const std::ffi::c_char);
    type FnSetDefaultSize = unsafe extern "C" fn(Widget, i32, i32);
    type FnContainerAdd = unsafe extern "C" fn(Widget, Widget);
    /// M250: `gtk_box_reorder_child(box, child, position)`.
    type FnBoxReorder = unsafe extern "C" fn(Widget, Widget, i32);
    type FnWidgetOp = unsafe extern "C" fn(Widget);
    type FnIdleAdd = unsafe extern "C" fn(extern "C" fn(*mut c_void) -> i32, *mut c_void) -> u32;
    type FnSignalConnect = unsafe extern "C" fn(
        Widget,
        *const std::ffi::c_char,
        extern "C" fn(Widget, *mut c_void),
        *mut c_void,
        extern "C" fn(*mut c_void, *mut c_void),
        i32,
    ) -> u64;
    // M152 — puente IPC: la señal "script-message-received::ray" lleva handler de TRES args
    // (manager, WebKitJavascriptResult*, user_data) — MISMO símbolo g_signal_connect_data,
    // otro alias (el precedente "dos aliases, jamás uno flexible" de FnEvalJs/FnRunJs).
    type FnSignalConnect3 = unsafe extern "C" fn(
        Widget,
        *const std::ffi::c_char,
        extern "C" fn(Widget, *mut c_void, *mut c_void),
        *mut c_void,
        extern "C" fn(*mut c_void, *mut c_void),
        i32,
    ) -> u64;
    // M257 — `delete-event`: handler de TRES args (widget, GdkEvent*, user_data) con retorno
    // gboolean (TRUE = no cerrar). Mismo símbolo, otro alias (el precedente de FnSignalConnect3).
    type FnSignalConnectRet = unsafe extern "C" fn(
        Widget,
        *const std::ffi::c_char,
        extern "C" fn(Widget, *mut c_void, *mut c_void) -> i32,
        *mut c_void,
        extern "C" fn(*mut c_void, *mut c_void),
        i32,
    ) -> u64;
    type FnWebViewNew = unsafe extern "C" fn() -> Widget;
    /// M327: `webkit_web_view_set_background_color(view, *GdkRGBA)` (WebKitGTK 2.8+; opcional).
    type FnSetBgColor = unsafe extern "C" fn(Widget, *const GdkRgba);
    #[repr(C)]
    struct GdkRgba {
        red: f64,
        green: f64,
        blue: f64,
        alpha: f64,
    }
    type FnLoadUri = unsafe extern "C" fn(Widget, *const std::ffi::c_char);
    // ray-surf #528: lecturas del webview (el texto es del webview: se copia).
    type FnWebViewText = unsafe extern "C" fn(Widget) -> *const std::ffi::c_char;
    type FnWebViewFlag = unsafe extern "C" fn(Widget) -> i32;
    // M152 — user content manager + lectura del payload (JSC). user_script_new:
    // (source, injected_frames, injection_time, allow_list, block_list).
    type FnUcmNew = unsafe extern "C" fn() -> Widget;
    /// M210: opciones de ventana (todas presentes en GTK3; se cargan como opcionales por simetría).
    type FnSetResizable = unsafe extern "C" fn(Widget, i32);
    type FnSetSizeRequest = unsafe extern "C" fn(Widget, i32, i32);
    type FnSetPosition = unsafe extern "C" fn(Widget, i32);
    type FnWebViewNewWithUcm = unsafe extern "C" fn(Widget) -> Widget;
    type FnUcmRegister = unsafe extern "C" fn(Widget, *const std::ffi::c_char) -> i32;
    type FnUserScriptNew = unsafe extern "C" fn(
        *const std::ffi::c_char,
        i32,
        i32,
        *const *const std::ffi::c_char,
        *const *const std::ffi::c_char,
    ) -> *mut c_void;
    type FnUcmAddScript = unsafe extern "C" fn(Widget, *mut c_void);
    type FnJsResultGetValue = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type FnJscIsString = unsafe extern "C" fn(*mut c_void) -> i32;
    type FnJscToString = unsafe extern "C" fn(*mut c_void) -> *mut std::ffi::c_char;
    // M227 — esquema ray:// (WebKitGTK ≥ 2.36 para status/cabeceras; antes, solo cuerpo+MIME).
    type FnPtr0 = unsafe extern "C" fn() -> *mut c_void;
    type FnPtr1 = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type FnSchemeCb = extern "C" fn(*mut c_void, *mut c_void);
    type FnRegisterScheme = unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, FnSchemeCb, *mut c_void, *mut c_void);
    type FnSecurityRegister = unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char);
    type FnReqGetStr = unsafe extern "C" fn(*mut c_void) -> *const std::ffi::c_char;
    type FnHeadersGetOne = unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> *const std::ffi::c_char;
    type FnHeadersNew = unsafe extern "C" fn(i32) -> *mut c_void;
    type FnHeadersAppend = unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, *const std::ffi::c_char);
    type FnResponseNew = unsafe extern "C" fn(*mut c_void, i64) -> *mut c_void;
    type FnResponseSetStatus = unsafe extern "C" fn(*mut c_void, u32, *const std::ffi::c_char);
    type FnResponseSetStr = unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char);
    type FnResponseSetHeaders = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type FnReqFinishResponse = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type FnReqFinish = unsafe extern "C" fn(*mut c_void, *mut c_void, i64, *const std::ffi::c_char);
    type FnMemStreamNew = unsafe extern "C" fn(*const c_void, usize, *mut c_void) -> *mut c_void;
    type FnFileNew = unsafe extern "C" fn(*const std::ffi::c_char) -> *mut c_void;
    type FnFileRead = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void;
    type FnSeek = unsafe extern "C" fn(*mut c_void, i64, i32, *mut c_void, *mut c_void) -> i32;
    type FnGMalloc = unsafe extern "C" fn(usize) -> *mut c_void;

    /// M227: la API del esquema, toda opcional — sin ella las peticiones `ray://` no se sirven
    /// (WebKit las falla) pero `ui.open` sigue funcionando en distros viejas.
    struct SchemeApi {
        context_default: FnPtr0,
        register_scheme: FnRegisterScheme,
        security_manager: Option<FnPtr1>,
        register_secure: Option<FnSecurityRegister>,
        register_cors: Option<FnSecurityRegister>,
        req_get_uri: FnReqGetStr,
        req_get_method: Option<FnReqGetStr>,
        req_get_headers: Option<FnPtr1>,
        headers_get_one: Option<FnHeadersGetOne>,
        headers_new: Option<FnHeadersNew>,
        headers_append: Option<FnHeadersAppend>,
        response_new: Option<FnResponseNew>,
        response_set_status: Option<FnResponseSetStatus>,
        response_set_content_type: Option<FnResponseSetStr>,
        response_set_headers: Option<FnResponseSetHeaders>,
        req_finish_with_response: Option<FnReqFinishResponse>,
        req_finish: FnReqFinish,
        mem_stream_new: FnMemStreamNew,
        file_new: FnFileNew,
        file_read: FnFileRead,
        seek: FnSeek,
        g_malloc: FnGMalloc,
    }
    // Las DOS generaciones del eval (aridades distintas — dos aliases, jamás uno "flexible"):
    // 2.40+ `evaluate_javascript(view, script, len, world, source_uri, cancellable, cb, data)`;
    // el clásico `run_javascript(view, script, cancellable, cb, data)`. Fire-and-forget: cb nulo.
    type FnEvalJs = unsafe extern "C" fn(
        Widget,
        *const std::ffi::c_char,
        i64,
        *const c_void,
        *const c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    );
    type FnRunJs =
        unsafe extern "C" fn(Widget, *const std::ffi::c_char, *mut c_void, *mut c_void, *mut c_void);
    // M148 (menús + diálogos):
    type FnWidgetNew0 = unsafe extern "C" fn() -> Widget;
    type FnItemNewLabel = unsafe extern "C" fn(*const std::ffi::c_char) -> Widget;
    type FnWidgetPair = unsafe extern "C" fn(Widget, Widget);
    type FnBoxNew = unsafe extern "C" fn(i32, i32) -> Widget;
    type FnBoxPack = unsafe extern "C" fn(Widget, Widget, i32, i32, u32);
    type FnChooserNew = unsafe extern "C" fn(
        *const std::ffi::c_char,
        Widget,
        i32,
        *const std::ffi::c_char,
        *const std::ffi::c_char,
    ) -> Widget;
    type FnDialogRun = unsafe extern "C" fn(Widget) -> i32;
    type FnGetFilename = unsafe extern "C" fn(Widget) -> *mut std::ffi::c_char;
    type FnSetCurrentName = unsafe extern "C" fn(Widget, *const std::ffi::c_char);
    type FnGFree = unsafe extern "C" fn(*mut c_void);

    const GTK_WINDOW_TOPLEVEL: i32 = 0;
    const G_SOURCE_REMOVE: i32 = 0;

    /// Los punteros de función resueltos una vez (dlopen + dlsym al primer uso, en el hilo 1).
    struct Api {
        init_check: FnInitCheck,
        main: FnMain,
        window_new: FnWindowNew,
        set_title: FnSetTitle,
        set_default_size: FnSetDefaultSize,
        container_add: FnContainerAdd,
        show_all: FnWidgetOp,
        destroy: FnWidgetOp,
        box_reorder_child: FnBoxReorder,
        idle_add: FnIdleAdd,
        signal_connect: FnSignalConnect,
        webview_new: FnWebViewNew,
        /// M327: el fondo del webview hasta que la página pinta (2.8+; sin él, blanco como siempre).
        webview_set_background_color: Option<FnSetBgColor>,
        load_uri: FnLoadUri,
        /// 2.40+ (aridad 8) o, si no está, el clásico (aridad 5): exactamente uno queda `Some`.
        evaluate_js: Option<FnEvalJs>,
        run_js: Option<FnRunJs>,
        // M148 — menús (core GTK3, requeridos) + diálogos (chooser NATIVO, 3.20+: opcionales
        // con Err limpio; jamás la variádica gtk_file_chooser_dialog_new).
        menu_bar_new: FnWidgetNew0,
        menu_new: FnWidgetNew0,
        menu_item_new_with_label: FnItemNewLabel,
        menu_item_set_submenu: FnWidgetPair,
        menu_shell_append: FnWidgetPair,
        box_new: FnBoxNew,
        box_pack_start: FnBoxPack,
        g_free: FnGFree,
        g_object_unref: FnGFree,
        chooser_new: Option<FnChooserNew>,
        dialog_run: Option<FnDialogRun>,
        get_filename: Option<FnGetFilename>,
        set_current_name: Option<FnSetCurrentName>,
        // M152 — puente IPC (todos opcionales: si alguno falta, la ventana nace SIN puente —
        // no romper ui.open en distros viejas por una feature nueva; webkit2gtk ≥2.22 los trae).
        signal_connect3: FnSignalConnect3,
        /// M257: `g_signal_connect_data` para handlers con retorno gboolean (`delete-event`).
        signal_connect_ret: FnSignalConnectRet,
        ucm_new: Option<FnUcmNew>,
        set_resizable: Option<FnSetResizable>,
        set_size_request: Option<FnSetSizeRequest>,
        set_position: Option<FnSetPosition>,
        webview_new_with_ucm: Option<FnWebViewNewWithUcm>,
        ucm_register: Option<FnUcmRegister>,
        user_script_new: Option<FnUserScriptNew>,
        ucm_add_script: Option<FnUcmAddScript>,
        /// ray-surf #528: `webkit_web_view_get_uri` / `get_title` / `is_loading`.
        webview_get_uri: Option<FnWebViewText>,
        webview_get_title: Option<FnWebViewText>,
        webview_is_loading: Option<FnWebViewFlag>,
        js_result_get_value: Option<FnJsResultGetValue>,
        jsc_is_string: Option<FnJscIsString>,
        jsc_to_string: Option<FnJscToString>,
        // M227 — esquema ray:// (opcional en bloque).
        scheme: Option<SchemeApi>,
        // M229 — gtk_window_present (core GTK3; opcional por simetría).
        window_present: Option<FnWidgetOp>,
        // M231 — devtools: webkit_web_view_get_settings + webkit_settings_set_enable_developer_extras.
        view_get_settings: Option<FnViewGetSettings>,
        settings_set_dev_extras: Option<FnSettingsSetBool>,
    }
    type FnViewGetSettings = unsafe extern "C" fn(Widget) -> *mut c_void;
    type FnSettingsSetBool = unsafe extern "C" fn(*mut c_void, i32);
    // SAFETY: los punteros de función son inmutables tras la resolución; toda llamada que toca
    // objetos GTK viaja al hilo del loop (idle_add) — aquí solo se COMPARTEN los fn pointers.
    unsafe impl Send for Api {}
    unsafe impl Sync for Api {}

    fn api() -> &'static Result<Api, String> {
        static API: std::sync::OnceLock<Result<Api, String>> = std::sync::OnceLock::new();
        API.get_or_init(load_api)
    }

    /// M152: resuelve un símbolo del puente — por la clausura del handle webkit y, si el
    /// linker no lo expone así, por dlopen explícito de libjavascriptcoregtk (una vez).
    fn bridge_sym(webkit: *mut c_void, name: &std::ffi::CStr) -> *mut c_void {
        // SAFETY: name es un CStr; dlsym/dlopen no retienen los punteros.
        unsafe {
            let p = dlsym(webkit, name.as_ptr());
            if !p.is_null() {
                return p;
            }
            static JSC: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            let jsc = *JSC.get_or_init(|| {
                let l = dlopen(c"libjavascriptcoregtk-4.1.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                let l = if l.is_null() {
                    dlopen(c"libjavascriptcoregtk-4.0.so.18".as_ptr(), RTLD_NOW | RTLD_GLOBAL)
                } else {
                    l
                };
                l as usize
            }) as *mut c_void;
            if jsc.is_null() { std::ptr::null_mut() } else { dlsym(jsc, name.as_ptr()) }
        }
    }

    fn sym(lib: *mut c_void, name: &std::ffi::CStr) -> Result<*mut c_void, String> {
        // SAFETY: name es un CStr (NUL garantizado); dlsym no retiene el puntero.
        let p = unsafe { dlsym(lib, name.as_ptr()) };
        if p.is_null() {
            Err(format!("ui: libgtk without {}", name.to_string_lossy()))
        } else {
            Ok(p)
        }
    }

    fn load_api() -> Result<Api, String> {
        // SAFETY: literales NUL-terminados; dlopen es seguro de llamar.
        let gtk = unsafe { dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
        if gtk.is_null() {
            return Err("ui: libgtk-3.so.0 not found (install GTK 3, e.g. libgtk-3-0)".to_string());
        }
        // El soname de WebKitGTK cambió con la transición de libsoup: 4.1 (Ubuntu 22.04+,
        // Debian 12+, Fedora) y el 4.0 clásico (OJO: su soname es .37). Jamás el 6.0 (GTK4).
        let webkit = unsafe {
            let w = dlopen(c"libwebkit2gtk-4.1.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
            if w.is_null() {
                dlopen(c"libwebkit2gtk-4.0.so.37".as_ptr(), RTLD_NOW | RTLD_GLOBAL)
            } else {
                w
            }
        };
        if webkit.is_null() {
            return Err(
                "ui: WebKitGTK not found (install libwebkit2gtk-4.1-0 or libwebkit2gtk-4.0-37)"
                    .to_string(),
            );
        }
        // SAFETY de los transmutes: las firmas replican los headers de GTK3/GLib/WebKitGTK
        // (API C estable). `g_idle_add`/`g_signal_connect_data` viven en glib/gobject, que el
        // dlsym de glibc resuelve por la clausura de dependencias del handle de gtk.
        unsafe {
            let evaluate_js = dlsym(webkit, c"webkit_web_view_evaluate_javascript".as_ptr());
            let run_js = dlsym(webkit, c"webkit_web_view_run_javascript".as_ptr());
            if evaluate_js.is_null() && run_js.is_null() {
                return Err("ui: WebKitGTK without a JavaScript entry point".to_string());
            }
            Ok(Api {
                init_check: std::mem::transmute::<*mut c_void, FnInitCheck>(sym(gtk, c"gtk_init_check")?),
                main: std::mem::transmute::<*mut c_void, FnMain>(sym(gtk, c"gtk_main")?),
                window_new: std::mem::transmute::<*mut c_void, FnWindowNew>(sym(gtk, c"gtk_window_new")?),
                set_title: std::mem::transmute::<*mut c_void, FnSetTitle>(sym(gtk, c"gtk_window_set_title")?),
                set_default_size: std::mem::transmute::<*mut c_void, FnSetDefaultSize>(sym(gtk, c"gtk_window_set_default_size")?),
                container_add: std::mem::transmute::<*mut c_void, FnContainerAdd>(sym(gtk, c"gtk_container_add")?),
                show_all: std::mem::transmute::<*mut c_void, FnWidgetOp>(sym(gtk, c"gtk_widget_show_all")?),
                destroy: std::mem::transmute::<*mut c_void, FnWidgetOp>(sym(gtk, c"gtk_widget_destroy")?),
                box_reorder_child: std::mem::transmute::<*mut c_void, FnBoxReorder>(sym(gtk, c"gtk_box_reorder_child")?),
                idle_add: std::mem::transmute::<*mut c_void, FnIdleAdd>(sym(gtk, c"g_idle_add")?),
                signal_connect: std::mem::transmute::<*mut c_void, FnSignalConnect>(sym(gtk, c"g_signal_connect_data")?),
                webview_new: std::mem::transmute::<*mut c_void, FnWebViewNew>(sym(webkit, c"webkit_web_view_new")?),
                load_uri: std::mem::transmute::<*mut c_void, FnLoadUri>(sym(webkit, c"webkit_web_view_load_uri")?),
                evaluate_js: (!evaluate_js.is_null())
                    .then(|| std::mem::transmute::<*mut c_void, FnEvalJs>(evaluate_js)),
                run_js: (evaluate_js.is_null() && !run_js.is_null())
                    .then(|| std::mem::transmute::<*mut c_void, FnRunJs>(run_js)),
                menu_bar_new: std::mem::transmute::<*mut c_void, FnWidgetNew0>(sym(gtk, c"gtk_menu_bar_new")?),
                menu_new: std::mem::transmute::<*mut c_void, FnWidgetNew0>(sym(gtk, c"gtk_menu_new")?),
                menu_item_new_with_label: std::mem::transmute::<*mut c_void, FnItemNewLabel>(sym(gtk, c"gtk_menu_item_new_with_label")?),
                menu_item_set_submenu: std::mem::transmute::<*mut c_void, FnWidgetPair>(sym(gtk, c"gtk_menu_item_set_submenu")?),
                menu_shell_append: std::mem::transmute::<*mut c_void, FnWidgetPair>(sym(gtk, c"gtk_menu_shell_append")?),
                box_new: std::mem::transmute::<*mut c_void, FnBoxNew>(sym(gtk, c"gtk_box_new")?),
                box_pack_start: std::mem::transmute::<*mut c_void, FnBoxPack>(sym(gtk, c"gtk_box_pack_start")?),
                g_free: std::mem::transmute::<*mut c_void, FnGFree>(sym(gtk, c"g_free")?),
                g_object_unref: std::mem::transmute::<*mut c_void, FnGFree>(sym(gtk, c"g_object_unref")?),
                chooser_new: {
                    let p = dlsym(gtk, c"gtk_file_chooser_native_new".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnChooserNew>(p))
                },
                dialog_run: {
                    let p = dlsym(gtk, c"gtk_native_dialog_run".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnDialogRun>(p))
                },
                get_filename: {
                    let p = dlsym(gtk, c"gtk_file_chooser_get_filename".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnGetFilename>(p))
                },
                set_current_name: {
                    let p = dlsym(gtk, c"gtk_file_chooser_set_current_name".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnSetCurrentName>(p))
                },
                signal_connect3: std::mem::transmute::<*mut c_void, FnSignalConnect3>(sym(gtk, c"g_signal_connect_data")?),
                signal_connect_ret: std::mem::transmute::<*mut c_void, FnSignalConnectRet>(sym(gtk, c"g_signal_connect_data")?),
                ucm_new: {
                    let p = dlsym(webkit, c"webkit_user_content_manager_new".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnUcmNew>(p))
                },
                set_resizable: {
                    let p = dlsym(gtk, c"gtk_window_set_resizable".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnSetResizable>(p))
                },
                set_size_request: {
                    let p = dlsym(gtk, c"gtk_widget_set_size_request".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnSetSizeRequest>(p))
                },
                set_position: {
                    let p = dlsym(gtk, c"gtk_window_set_position".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnSetPosition>(p))
                },
                webview_new_with_ucm: {
                    let p = dlsym(webkit, c"webkit_web_view_new_with_user_content_manager".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnWebViewNewWithUcm>(p))
                },
                webview_set_background_color: {
                    let p = dlsym(webkit, c"webkit_web_view_set_background_color".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnSetBgColor>(p))
                },
                ucm_register: {
                    let p = dlsym(webkit, c"webkit_user_content_manager_register_script_message_handler".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnUcmRegister>(p))
                },
                user_script_new: {
                    let p = dlsym(webkit, c"webkit_user_script_new".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnUserScriptNew>(p))
                },
                ucm_add_script: {
                    let p = dlsym(webkit, c"webkit_user_content_manager_add_script".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnUcmAddScript>(p))
                },
                webview_get_uri: {
                    let p = dlsym(webkit, c"webkit_web_view_get_uri".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnWebViewText>(p))
                },
                webview_get_title: {
                    let p = dlsym(webkit, c"webkit_web_view_get_title".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnWebViewText>(p))
                },
                webview_is_loading: {
                    let p = dlsym(webkit, c"webkit_web_view_is_loading".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnWebViewFlag>(p))
                },
                // M152: los jsc_* viven en libjavascriptcoregtk — normalmente resolubles por
                // la clausura del handle webkit (como g_idle_add por gtk); si no, dlopen
                // explícito de la lib (soname .18 en la serie 4.0).
                js_result_get_value: {
                    let p = bridge_sym(webkit, c"webkit_javascript_result_get_js_value");
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnJsResultGetValue>(p))
                },
                jsc_is_string: {
                    let p = bridge_sym(webkit, c"jsc_value_is_string");
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnJscIsString>(p))
                },
                jsc_to_string: {
                    let p = bridge_sym(webkit, c"jsc_value_to_string");
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnJscToString>(p))
                },
                scheme: load_scheme_api(webkit),
                window_present: {
                    let p = dlsym(gtk, c"gtk_window_present".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnWidgetOp>(p))
                },
                view_get_settings: {
                    let p = dlsym(webkit, c"webkit_web_view_get_settings".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnViewGetSettings>(p))
                },
                settings_set_dev_extras: {
                    let p = dlsym(webkit, c"webkit_settings_set_enable_developer_extras".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, FnSettingsSetBool>(p))
                },
            })
        }
    }

    /// M227: resuelve la API del esquema. Los símbolos de GIO/libsoup llegan por la clausura del
    /// handle de webkit (como g_idle_add por gtk). Los imprescindibles (registro, uri, finish,
    /// streams) deciden el `Some`; los de ≥ 2.36 (status/cabeceras) quedan opcionales dentro.
    fn load_scheme_api(webkit: *mut c_void) -> Option<SchemeApi> {
        // SAFETY: literales NUL-terminados; los transmutes replican los headers de WebKitGTK/GIO/libsoup.
        unsafe {
            let opt = |name: &std::ffi::CStr| {
                let p = dlsym(webkit, name.as_ptr());
                (!p.is_null()).then_some(p)
            };
            let req = |name: &std::ffi::CStr| opt(name);
            Some(SchemeApi {
                context_default: std::mem::transmute::<*mut c_void, FnPtr0>(req(c"webkit_web_context_get_default")?),
                register_scheme: std::mem::transmute::<*mut c_void, FnRegisterScheme>(req(c"webkit_web_context_register_uri_scheme")?),
                security_manager: opt(c"webkit_web_context_get_security_manager").map(|p| std::mem::transmute::<*mut c_void, FnPtr1>(p)),
                register_secure: opt(c"webkit_security_manager_register_uri_scheme_as_secure").map(|p| std::mem::transmute::<*mut c_void, FnSecurityRegister>(p)),
                register_cors: opt(c"webkit_security_manager_register_uri_scheme_as_cors_enabled").map(|p| std::mem::transmute::<*mut c_void, FnSecurityRegister>(p)),
                req_get_uri: std::mem::transmute::<*mut c_void, FnReqGetStr>(req(c"webkit_uri_scheme_request_get_uri")?),
                req_get_method: opt(c"webkit_uri_scheme_request_get_http_method").map(|p| std::mem::transmute::<*mut c_void, FnReqGetStr>(p)),
                req_get_headers: opt(c"webkit_uri_scheme_request_get_http_headers").map(|p| std::mem::transmute::<*mut c_void, FnPtr1>(p)),
                headers_get_one: opt(c"soup_message_headers_get_one").map(|p| std::mem::transmute::<*mut c_void, FnHeadersGetOne>(p)),
                headers_new: opt(c"soup_message_headers_new").map(|p| std::mem::transmute::<*mut c_void, FnHeadersNew>(p)),
                headers_append: opt(c"soup_message_headers_append").map(|p| std::mem::transmute::<*mut c_void, FnHeadersAppend>(p)),
                response_new: opt(c"webkit_uri_scheme_response_new").map(|p| std::mem::transmute::<*mut c_void, FnResponseNew>(p)),
                response_set_status: opt(c"webkit_uri_scheme_response_set_status").map(|p| std::mem::transmute::<*mut c_void, FnResponseSetStatus>(p)),
                response_set_content_type: opt(c"webkit_uri_scheme_response_set_content_type").map(|p| std::mem::transmute::<*mut c_void, FnResponseSetStr>(p)),
                response_set_headers: opt(c"webkit_uri_scheme_response_set_http_headers").map(|p| std::mem::transmute::<*mut c_void, FnResponseSetHeaders>(p)),
                req_finish_with_response: opt(c"webkit_uri_scheme_request_finish_with_response").map(|p| std::mem::transmute::<*mut c_void, FnReqFinishResponse>(p)),
                req_finish: std::mem::transmute::<*mut c_void, FnReqFinish>(req(c"webkit_uri_scheme_request_finish")?),
                mem_stream_new: std::mem::transmute::<*mut c_void, FnMemStreamNew>(req(c"g_memory_input_stream_new_from_data")?),
                file_new: std::mem::transmute::<*mut c_void, FnFileNew>(req(c"g_file_new_for_path")?),
                file_read: std::mem::transmute::<*mut c_void, FnFileRead>(req(c"g_file_read")?),
                seek: std::mem::transmute::<*mut c_void, FnSeek>(req(c"g_seekable_seek")?),
                g_malloc: std::mem::transmute::<*mut c_void, FnGMalloc>(req(c"g_malloc")?),
            })
        }
    }

    /// M227: registra `ray://` en el contexto por defecto UNA vez, antes del primer webview
    /// (el proceso web nace con la lista de esquemas). Seguro (contexto seguro para fetch/módulos)
    /// y CORS-enabled (las peticiones cross-origin siguen sin cabeceras CORS → no legibles).
    fn register_scheme_once(api: &Api) {
        static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Some(s) = &api.scheme else { return };
        if DONE.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // SAFETY: hilo del loop GTK; el contexto por defecto vive todo el proceso.
        unsafe {
            let ctx = (s.context_default)();
            if ctx.is_null() {
                return;
            }
            (s.register_scheme)(ctx, c"ray".as_ptr(), on_scheme_request, std::ptr::null_mut(), std::ptr::null_mut());
            if let Some(mgr) = s.security_manager {
                let m = mgr(ctx);
                if !m.is_null() {
                    if let Some(f) = s.register_secure { f(m, c"ray".as_ptr()); }
                    if let Some(f) = s.register_cors { f(m, c"ray".as_ptr()); }
                }
            }
        }
    }

    /// M227: el callback del esquema (hilo del loop GTK). Resuelve con `scheme::serve` (puro) y
    /// entrega un GInputStream que WebKit lee asíncrono: memoria (copia en g_malloc, liberada por
    /// g_free) o archivo (GFileInputStream posicionado con g_seekable_seek; un tramo acotado que
    /// no llega al final se sirve desde memoria, porque WebKit lee hasta EOF). Con WebKitGTK
    /// < 2.36 no hay status ni cabeceras: se entrega cuerpo + MIME (200), sin Range ni 304.
    extern "C" fn on_scheme_request(request: *mut c_void, _user: *mut c_void) {
        let Ok(api) = api() else { return };
        let Some(s) = &api.scheme else { return };
        // SAFETY: WebKit entrega una WebKitURISchemeRequest válida en el hilo del loop.
        unsafe {
            let text = |p: *const std::ffi::c_char| -> Option<String> {
                if p.is_null() { None } else { Some(std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()) }
            };
            let uri = text((s.req_get_uri)(request)).unwrap_or_default();
            let full = s.req_finish_with_response.is_some() && s.response_new.is_some();
            let method = s.req_get_method.and_then(|f| text(f(request))).unwrap_or_else(|| "GET".to_string());
            let (range, inm) = match (s.req_get_headers, s.headers_get_one) {
                (Some(get), Some(one)) => {
                    let h = get(request);
                    if h.is_null() { (None, None) } else { (text(one(h, c"Range".as_ptr())), text(one(h, c"If-None-Match".as_ptr()))) }
                }
                _ => (None, None),
            };
            let resp = super::scheme::serve(&uri, &method, if full { range.as_deref() } else { None }, if full { inm.as_deref() } else { None });
            let mime = resp.headers.iter().find(|(k, _)| k == "Content-Type").map(|(_, v)| v.clone()).unwrap_or_else(|| "application/octet-stream".to_string());
            let mem_stream = |bytes: &[u8]| -> *mut c_void {
                let buf = (s.g_malloc)(bytes.len().max(1));
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, bytes.len());
                (s.mem_stream_new)(buf, bytes.len(), api.g_free as *mut c_void)
            };
            let (stream, len): (*mut c_void, i64) = match &resp.body {
                super::scheme::Body::Empty => (mem_stream(&[]), 0),
                super::scheme::Body::Bytes(b, start, n) => {
                    let (a, z) = (*start as usize, (*start + *n) as usize);
                    (mem_stream(&b[a..z]), *n as i64)
                }
                super::scheme::Body::File { path, start, len } => {
                    let total = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                    if start + len < total {
                        // Tramo acotado: WebKit lee hasta EOF, así que va desde memoria.
                        let mut data = Vec::with_capacity(*len as usize);
                        let mut off = 0u64;
                        while let Ok(c) = super::scheme::read_chunk(path, *start, *len, off) {
                            if c.is_empty() { break; }
                            off += c.len() as u64;
                            data.extend_from_slice(&c);
                        }
                        (mem_stream(&data), data.len() as i64)
                    } else {
                        let cpath = std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap_or_default();
                        let file = (s.file_new)(cpath.as_ptr());
                        let st = if file.is_null() { std::ptr::null_mut() } else { (s.file_read)(file, std::ptr::null_mut(), std::ptr::null_mut()) };
                        if !file.is_null() { (api.g_object_unref)(file); }
                        if st.is_null() {
                            (mem_stream(b"not found"), 9)
                        } else {
                            if *start > 0 { (s.seek)(st, *start as i64, 0, std::ptr::null_mut(), std::ptr::null_mut()); }
                            (st, *len as i64)
                        }
                    }
                }
            };
            let cmime = std::ffi::CString::new(mime).unwrap_or_default();
            if full {
                let response = (s.response_new.unwrap())(stream, len);
                if let Some(f) = s.response_set_status {
                    let reason = std::ffi::CString::new(match resp.status { 200 => "OK", 206 => "Partial Content", 304 => "Not Modified", 403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 416 => "Range Not Satisfiable", _ => "OK" }).unwrap();
                    f(response, resp.status as u32, reason.as_ptr());
                }
                if let Some(f) = s.response_set_content_type { f(response, cmime.as_ptr()); }
                if let (Some(hnew), Some(happend), Some(hset)) = (s.headers_new, s.headers_append, s.response_set_headers) {
                    let h = hnew(1); // SOUP_MESSAGE_HEADERS_RESPONSE
                    if !h.is_null() {
                        for (k, v) in &resp.headers {
                            let (ck, cv) = (std::ffi::CString::new(k.as_str()).unwrap_or_default(), std::ffi::CString::new(v.as_str()).unwrap_or_default());
                            happend(h, ck.as_ptr(), cv.as_ptr());
                        }
                        hset(response, h); // la respuesta toma la propiedad
                    }
                }
                (s.req_finish_with_response.unwrap())(request, response);
                (api.g_object_unref)(response);
            } else {
                (s.req_finish)(request, stream, len, cmime.as_ptr());
            }
            (api.g_object_unref)(stream);
        }
    }

    /// Inicializa GTK en el hilo que llama (el 1). `gtk_init_check` — NO `gtk_init`, que ABORTA
    /// el proceso sin display; aquí un headless (CI, ssh) debe dar `Err`, jamás morir.
    pub(super) fn init_app() -> Result<(), String> {
        let api = api().as_ref().map_err(|e| e.clone())?;
        // SAFETY: init_check acepta (NULL, NULL); corre en el hilo 1 antes de cualquier widget.
        let ok = unsafe { (api.init_check)(std::ptr::null_mut(), std::ptr::null_mut()) };
        if ok == 0 {
            return Err("ui: could not initialize GTK (no DISPLAY/WAYLAND_DISPLAY?)".to_string());
        }
        EXIT_ARMABLE.store(true, Ordering::SeqCst);
        watch_system_appearance();
        Ok(())
    }

    /// ray-sublime #577: GSettings (libgio) para leer y vigilar `color-scheme` de
    /// `org.gnome.desktop.interface`: `'prefer-dark'` es oscuro. Todo opcional: sin la
    /// librería, sin el esquema o sin la clave, la apariencia es clara y no hay evento.
    /// (`g_settings_new` ABORTA el proceso si el esquema no está instalado: por eso se busca antes.)
    struct ColorSchemeApi {
        source_get_default: unsafe extern "C" fn() -> *mut c_void,
        source_lookup: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, i32) -> *mut c_void,
        schema_has_key: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> i32,
        schema_unref: unsafe extern "C" fn(*mut c_void),
        settings_new: unsafe extern "C" fn(*const std::ffi::c_char) -> *mut c_void,
        get_string: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> *mut std::ffi::c_char,
        free: unsafe extern "C" fn(*mut c_void),
        object_unref: unsafe extern "C" fn(*mut c_void),
        signal_connect: unsafe extern "C" fn(
            *mut c_void,
            *const std::ffi::c_char,
            extern "C" fn(*mut c_void, *const std::ffi::c_char, *mut c_void),
            *mut c_void,
            *mut c_void,
            i32,
        ) -> std::ffi::c_ulong,
    }

    fn color_scheme_api() -> Option<&'static ColorSchemeApi> {
        static API: std::sync::OnceLock<Option<ColorSchemeApi>> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: literales NUL-terminados; cada símbolo se transmuta a la firma de su
            // cabecera de GLib/GIO. `dlsym` sobre gio alcanza también glib y gobject, de los
            // que depende.
            unsafe {
                let gio = dlopen(c"libgio-2.0.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                if gio.is_null() {
                    return None;
                }
                let sym = |name: &std::ffi::CStr| -> Option<*mut c_void> {
                    let p = dlsym(gio, name.as_ptr());
                    (!p.is_null()).then_some(p)
                };
                Some(ColorSchemeApi {
                    source_get_default: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(sym(c"g_settings_schema_source_get_default")?),
                    source_lookup: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, i32) -> *mut c_void>(sym(c"g_settings_schema_source_lookup")?),
                    schema_has_key: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> i32>(sym(c"g_settings_schema_has_key")?),
                    schema_unref: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(sym(c"g_settings_schema_unref")?),
                    settings_new: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const std::ffi::c_char) -> *mut c_void>(sym(c"g_settings_new")?),
                    get_string: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> *mut std::ffi::c_char>(sym(c"g_settings_get_string")?),
                    free: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(sym(c"g_free")?),
                    object_unref: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(sym(c"g_object_unref")?),
                    signal_connect: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, extern "C" fn(*mut c_void, *const std::ffi::c_char, *mut c_void), *mut c_void, *mut c_void, i32) -> std::ffi::c_ulong,
                    >(sym(c"g_signal_connect_data")?),
                })
            }
        })
        .as_ref()
    }

    const COLOR_SCHEME_SCHEMA: &std::ffi::CStr = c"org.gnome.desktop.interface";
    const COLOR_SCHEME_KEY: &std::ffi::CStr = c"color-scheme";

    /// Un `GSettings` del esquema, si está instalado y trae la clave. Quien lo recibe lo suelta.
    fn color_scheme_settings(api: &ColorSchemeApi) -> Option<*mut c_void> {
        // SAFETY: funciones de GIO con sus argumentos de cabecera; el esquema se comprueba
        // antes de `g_settings_new`, que abortaría sin él.
        unsafe {
            let source = (api.source_get_default)();
            if source.is_null() {
                return None;
            }
            let schema = (api.source_lookup)(source, COLOR_SCHEME_SCHEMA.as_ptr(), 1);
            if schema.is_null() {
                return None;
            }
            let has_key = (api.schema_has_key)(schema, COLOR_SCHEME_KEY.as_ptr()) != 0;
            (api.schema_unref)(schema);
            if !has_key {
                return None;
            }
            let settings = (api.settings_new)(COLOR_SCHEME_SCHEMA.as_ptr());
            (!settings.is_null()).then_some(settings)
        }
    }

    fn color_scheme_is_dark(api: &ColorSchemeApi, settings: *mut c_void) -> bool {
        // SAFETY: `settings` vivo; la cadena devuelta es nuestra y se libera con `g_free`.
        unsafe {
            let value = (api.get_string)(settings, COLOR_SCHEME_KEY.as_ptr());
            if value.is_null() {
                return false;
            }
            let dark = std::ffi::CStr::from_ptr(value).to_bytes() == b"prefer-dark";
            (api.free)(value as *mut c_void);
            dark
        }
    }

    /// #577: ¿el escritorio pide oscuro? Legible desde cualquier hilo y sin GTK iniciado.
    pub(super) fn system_dark() -> bool {
        let Some(api) = color_scheme_api() else { return false };
        let Some(settings) = color_scheme_settings(api) else { return false };
        let dark = color_scheme_is_dark(api, settings);
        // SAFETY: el objeto que `color_scheme_settings` acaba de crear.
        unsafe { (api.object_unref)(settings) };
        dark
    }

    /// #577: vigila la clave desde el hilo del loop (la señal `changed` llega por su contexto).
    /// El objeto vive lo que el proceso. GSettings solo emite `changed` de una clave ya leída.
    fn watch_system_appearance() {
        extern "C" fn changed(_settings: *mut c_void, _key: *const std::ffi::c_char, _data: *mut c_void) {
            super::system_appearance_changed();
        }
        let Some(api) = color_scheme_api() else { return };
        let Some(settings) = color_scheme_settings(api) else { return };
        super::system_appearance_baseline();
        // SAFETY: `settings` vivo y nunca soltado; el manejador es una función estática.
        unsafe {
            (api.signal_connect)(settings, c"changed::color-scheme".as_ptr(), changed, std::ptr::null_mut(), std::ptr::null_mut(), 0);
        }
    }

    /// GTK está iniciado: `arm_exit` tiene algo que adelantar.
    static EXIT_ARMABLE: AtomicBool = AtomicBool::new(false);

    /// Las ventanas GTK abiertas, sin contar `except`. El hilo que sale nunca tiene este
    /// candado; si otro lo envenenó, el mapa se lee igual.
    fn open_windows(except: i64) -> usize {
        let map = super::windows().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        map.iter().filter(|(id, w)| **id != except && !w.closed && matches!(w.win, super::Win::Gtk { .. })).count()
    }

    /// `arm_exit` si cerrar la ventana `id` deja el programa sin ventanas: solo entonces actúa
    /// la salida anticipada, así que los demás cierres no añaden nada a la lista de `exit`.
    pub(super) fn arm_exit_closing(id: i64) {
        // Solo por una ventana GTK todavía abierta: el `close(h)` con que el programa responde
        // a un `closed` (o uno sobre un id cualquiera) no vuelve a registrar nada.
        let closing = {
            let map = super::windows().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            map.get(&id).is_some_and(|w| !w.closed && matches!(w.win, super::Win::Gtk { .. }))
        };
        if closing && open_windows(id) == 0 {
            arm_exit();
        }
    }

    /// ray-sublime #512: (re)registra `leave_before_webkit` como el ÚLTIMO manejador de salida,
    /// que es el primero en correr. Se llama al cerrarse una ventana, desde `close(h)` y desde
    /// el `destroy` de GTK, antes de publicar `closed`: el aborto solo ocurre con alguna ventana
    /// ya cerrada, y el manejador de WebKit que lo provoca se registra después de `gtk_init`
    /// (con el webview ya abierto) y antes del cierre — medido: armar solo en `close(h)`, antes
    /// de que empiece la destrucción, basta. Un programa que sale con todas sus ventanas
    /// abiertas no pasa por aquí y corre sus `atexit` como siempre, y también uno que sale con
    /// alguna ventana abierta aunque antes cerrara otras (`leave_before_webkit` lo comprueba).
    /// Cuesta una entrada en la lista de `exit` cada vez que el programa se queda sin ventanas.
    fn arm_exit() {
        // Sin GTK iniciado no hay WebKit que adelantar (ventanas headless); la bandera se mira
        // sin tocar `api()`, que cargaría GTK y WebKitGTK.
        if !EXIT_ARMABLE.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(target_env = "gnu")]
        {
            unsafe extern "C" {
                fn on_exit(f: extern "C" fn(i32, *mut c_void), arg: *mut c_void) -> i32;
            }
            // SAFETY: `on_exit` de glibc con una función `extern "C"` sin estado.
            unsafe { on_exit(leave_before_webkit, std::ptr::null_mut()) };
        }
    }

    /// ray-sublime #512: el programa termina con `exit()` desde el hilo del worker mientras el
    /// hilo 1 sigue dentro de `gtk_main()`. Con la última ventana ya cerrada, los destructores
    /// estáticos de WebKitGTK esperaban unos segundos y abortaban (SIGABRT, 134 en vez del
    /// código del programa). El proceso termina aquí, antes de que corran, con su código.
    #[cfg(target_env = "gnu")]
    extern "C" fn leave_before_webkit(status: i32, _arg: *mut c_void) {
        unsafe extern "C" {
            fn fflush(stream: *mut c_void) -> i32;
            fn _exit(status: i32) -> !;
        }
        // Con alguna ventana todavía abierta nunca hubo aborto: la salida sigue su camino y
        // corre todos los `atexit`.
        if open_windows(0) > 0 {
            return;
        }
        for hook in super::exit_hooks().lock().map(|h| h.clone()).unwrap_or_default() {
            hook();
        }
        // SAFETY: `fflush(NULL)` vacía todo stdio de C; `_exit` no retorna.
        unsafe {
            fflush(std::ptr::null_mut());
            _exit(status);
        }
    }

    /// `gtk_main()` — no retorna.
    pub(super) fn run_app() {
        if let Ok(api) = api().as_ref() {
            // SAFETY: init_app ya corrió en este mismo hilo.
            unsafe { (api.main)() };
        }
    }

    /// M327: el color GDK de un `#rrggbb` (sin color: blanco opaco, el fondo por defecto de WebKit).
    fn gdk_rgba(rgb: Option<(u8, u8, u8)>) -> GdkRgba {
        match rgb {
            Some((r, g, b)) => GdkRgba { red: r as f64 / 255.0, green: g as f64 / 255.0, blue: b as f64 / 255.0, alpha: 1.0 },
            None => GdkRgba { red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0 },
        }
    }

    /// M327: `set_background` sobre una ventana abierta (en el hilo gtk; anti use-after-destroy).
    pub(super) fn set_background_async(window: usize, webview: usize, alive: Arc<AtomicBool>, rgb: Option<(u8, u8, u8)>) {
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            // `window != 0`: una ventana sin página; el color (o, sin color, el del tema: NULL
            // quita el que hubiera) es el de la propia ventana.
            if window != 0 && let Some(f) = view_api().override_background {
                let rgba = rgb.map(|c| gdk_rgba(Some(c)));
                // SAFETY: la bandera de vida garantiza que la ventana sigue siendo nuestra.
                unsafe { f(window as Widget, 0, rgba.as_ref().map_or(std::ptr::null(), |c| c as *const GdkRgba)) };
            }
            if let Ok(api) = api().as_ref()
                && let Some(f) = api.webview_set_background_color
            {
                // SAFETY: la bandera de vida garantiza que el webview sigue siendo nuestro.
                unsafe { f(webview as Widget, &gdk_rgba(rgb)) };
            }
        });
    }

    /// Despacha `f` al hilo del loop de GTK (g_idle_add por closure; la fuente se auto-remueve).
    fn on_main(f: impl FnOnce() + Send + 'static) {
        extern "C" fn trampoline(ctx: *mut c_void) -> i32 {
            // SAFETY: `ctx` es el Box de abajo, entregado una sola vez por la fuente idle.
            let f = unsafe { Box::from_raw(ctx as *mut Box<dyn FnOnce() + Send>) };
            f();
            G_SOURCE_REMOVE
        }
        let Ok(api) = api().as_ref() else { return };
        let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
        // SAFETY: el Box viaja al trampoline; idle_add es thread-safe (glib).
        unsafe { (api.idle_add)(trampoline, Box::into_raw(boxed) as *mut c_void) };
    }

    /// Despacha al hilo del loop y ESPERA el resultado, con plazo (espejo del on_main_sync de mac).
    fn on_main_sync<T: Send + 'static>(
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let slot = Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let slot2 = slot.clone();
        on_main(move || {
            *slot2.0.lock().unwrap() = Some(f());
            slot2.1.notify_all();
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got = slot.0.lock().unwrap();
        loop {
            if let Some(r) = got.take() {
                return r;
            }
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            if rem.is_zero() {
                return Err("ui: the main thread did not respond".to_string());
            }
            got = slot.1.wait_timeout(got, rem).unwrap().0;
        }
    }

    /// Como `on_main_sync` pero SIN plazo — los diálogos modales esperan al usuario. Solo
    /// alcanzable tras `ensure_app` (el loop de gtk jamás sale una vez Ready). A diferencia de
    /// macOS, el loop recursivo del diálogo SIGUE drenando idles: otras ops de UI no se atascan.
    fn on_main_sync_wait<T: Send + 'static>(
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let slot = Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let slot2 = slot.clone();
        on_main(move || {
            *slot2.0.lock().unwrap() = Some(f());
            slot2.1.notify_all();
        });
        let mut got = slot.0.lock().unwrap();
        loop {
            if let Some(r) = got.take() {
                return r;
            }
            got = slot.1.wait(got).unwrap();
        }
    }

    /// M148: los menús declarados hasta ahora — el menubar de GTK es POR VENTANA (a diferencia
    /// del global de macOS): cada `open_window` construye el suyo de estos specs; los menús
    /// aplican a las ventanas abiertas DESPUÉS de `ui.menu()` (documentado). v1 sin
    /// aceleradores de teclado en Linux (GtkAccelGroup diferido): click-only.
    /// Un menú declarado: (título, items).
    type MenuSpec = (String, Vec<super::MenuItemSpec>);

    fn menu_specs() -> &'static std::sync::Mutex<Vec<MenuSpec>> {
        static SPECS: std::sync::OnceLock<std::sync::Mutex<Vec<MenuSpec>>> =
            std::sync::OnceLock::new();
        SPECS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
    }

    /// M236: `position` (-1 = al final) inserta el spec en la barra de las ventanas futuras.
    pub(super) fn add_menu(title: &str, position: i64, items: &[super::MenuItemSpec]) -> Result<(), String> {
        let mut specs = menu_specs().lock().unwrap();
        let spec = (title.to_string(), items.to_vec());
        if position < 0 || position as usize >= specs.len() {
            specs.push(spec);
        } else {
            specs.insert(position as usize, spec);
        }
        Ok(())
    }

    /// M236: tag → widgets vivos que lo llevan (con la bandera de vida de su ventana).
    type TagWidgets = std::collections::HashMap<String, Vec<(usize, Arc<AtomicBool>)>>;

    /// M250: las barras de menú vivas — (caja de contenido, barra, vida de la ventana) — para
    /// reconstruirlas cuando un menú se reemplaza.
    type LiveBars = Vec<(usize, usize, Arc<AtomicBool>, i64)>;
    fn live_bars() -> &'static std::sync::Mutex<LiveBars> {
        static B: std::sync::OnceLock<std::sync::Mutex<LiveBars>> = std::sync::OnceLock::new();
        B.get_or_init(|| std::sync::Mutex::new(Vec::new()))
    }

    /// M250: reemplaza el spec del menú `title` (ventanas futuras) y reconstruye la barra de
    /// cada ventana viva en el hilo del loop: se destruye la barra vieja (y se purgan del
    /// registro por tag los widgets de esa ventana), se construye una nueva de los specs y se
    /// empaqueta arriba del todo.
    /// #252: el título en la tabla de menús y las barras reconstruidas (como `replace_menu`).
    pub(super) fn rename_menu(old: &str, new: &str) -> Result<(), String> {
        {
            let mut specs = menu_specs().lock().unwrap();
            if specs.iter().any(|(t, _)| t == new) {
                return Err(format!("ui: there is already a menu titled '{new}'"));
            }
            let Some(entry) = specs.iter_mut().find(|(t, _)| t == old) else {
                return Err(format!("ui: no menu titled '{old}'"));
            };
            entry.0 = new.to_string();
        }
        rebuild_bars()
    }

    pub(super) fn replace_menu(title: &str, items: &[super::MenuItemSpec]) -> Result<(), String> {
        {
            let mut specs = menu_specs().lock().unwrap();
            let Some(entry) = specs.iter_mut().find(|(t, _)| t == title) else {
                return Err(format!("ui: no menu titled '{title}'"));
            };
            entry.1 = items.to_vec();
        }
        rebuild_bars()
    }

    /// Rehace, de los specs vigentes, la barra de cada ventana viva que la lleva.
    fn rebuild_bars() -> Result<(), String> {
        on_main_sync(move || {
            let api = api().as_ref().map_err(|e| e.clone())?;
            let bars = live_bars().lock().unwrap().clone();
            for (content, bar, alive, id) in bars {
                if !alive.load(Ordering::SeqCst) {
                    continue;
                }
                {
                    let mut reg = items_by_tag().lock().unwrap();
                    for v in reg.values_mut() {
                        v.retain(|(_, a)| !Arc::ptr_eq(a, &alive));
                    }
                    reg.retain(|_, v| !v.is_empty());
                }
                // SAFETY: widgets de ventanas propias vivas, en el hilo del loop.
                unsafe {
                    (api.destroy)(bar as Widget);
                    let new_bar = build_menubar(api, alive.clone(), id);
                    let mut live = live_bars().lock().unwrap();
                    live.retain(|(c, _, _, _)| *c != content);
                    if let Some(b) = new_bar {
                        (api.box_pack_start)(content as Widget, b, 0, 0, 0);
                        (api.box_reorder_child)(content as Widget, b, 0);
                        (api.show_all)(b);
                        live.push((content, b as usize, alive.clone(), id));
                    }
                }
            }
            Ok(())
        })
    }
    fn items_by_tag() -> &'static std::sync::Mutex<TagWidgets> {
        static M: std::sync::OnceLock<std::sync::Mutex<TagWidgets>> = std::sync::OnceLock::new();
        M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
    }

    /// Símbolos opcionales de los items (separador, check, sensible, imagen); si faltan, el item
    /// cae al plano.
    struct ItemApi {
        separator_new: Option<FnWidgetNew0>,
        check_new: Option<FnItemNewLabel>,
        check_set_active: Option<unsafe extern "C" fn(Widget, i32)>,
        /// ray-sublime #511: para cambiar la etiqueta de un item por una caja «título … atajo»,
        /// y para retitularla después (el item guarda su etiqueta de título en `ray-title`).
        bin_get_child: Option<unsafe extern "C" fn(Widget) -> Widget>,
        container_remove: Option<FnWidgetPair>,
        label_new: Option<FnItemNewLabel>,
        label_set_xalign: Option<unsafe extern "C" fn(Widget, f32)>,
        label_set_text: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char)>,
        object_set_data: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char, *mut c_void)>,
        object_get_data: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char) -> *mut c_void>,
        get_style_context: Option<unsafe extern "C" fn(Widget) -> *mut c_void>,
        style_add_class: Option<unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char)>,
        /// ray-sublime #509: `gtk_check_menu_item_get_type` y `g_type_check_instance_is_a`,
        /// para saber si un item vivo tiene marca antes de tocársela.
        check_type: Option<unsafe extern "C" fn() -> usize>,
        instance_is_a: Option<unsafe extern "C" fn(Widget, usize) -> i32>,
        set_sensitive: Option<unsafe extern "C" fn(Widget, i32)>,
        /// ray-daw #434: `gtk_menu_item_set_label`, para reetiquetar un item vivo.
        set_label: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char)>,
        image_item_new: Option<FnItemNewLabel>,
        image_new_from_file: Option<unsafe extern "C" fn(*const std::ffi::c_char) -> Widget>,
        image_item_set_image: Option<FnWidgetPair>,
        image_item_always_show: Option<unsafe extern "C" fn(Widget, i32)>,
        /// M252: `gtk_window_is_active` (para el evento `focused`).
        window_is_active: Option<unsafe extern "C" fn(Widget) -> i32>,
        /// M255: `webkit_web_view_execute_editing_command(view, "Cut")` — los roles de edición.
        execute_editing_command: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char)>,
        /// M259: menú contextual — `gtk_menu_popup_at_pointer` (3.22+) o el `gtk_menu_popup` clásico.
        menu_popup_at_pointer: Option<unsafe extern "C" fn(Widget, *mut c_void)>,
        menu_popup: Option<unsafe extern "C" fn(Widget, Widget, Widget, *mut c_void, *mut c_void, u32, u32)>,
        menu_attach_to_widget: Option<unsafe extern "C" fn(Widget, Widget, *mut c_void)>,
    }
    unsafe impl Send for ItemApi {}
    unsafe impl Sync for ItemApi {}

    fn item_api() -> &'static ItemApi {
        static API: std::sync::OnceLock<ItemApi> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: literal NUL-terminado; la lib ya está cargada por `api()`; dlsym no retiene nada.
            let gtk = unsafe { dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
            let opt = |name: &std::ffi::CStr| -> Option<*mut c_void> {
                if gtk.is_null() { return None; }
                let p = unsafe { dlsym(gtk, name.as_ptr()) };
                (!p.is_null()).then_some(p)
            };
            // M255: la lib de WebKit ya la cargó `api()` (4.1, o 4.0 de respaldo): mismo orden.
            let webkit = unsafe {
                let w = dlopen(c"libwebkit2gtk-4.1.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                if w.is_null() { dlopen(c"libwebkit2gtk-4.0.so.37".as_ptr(), RTLD_NOW | RTLD_GLOBAL) } else { w }
            };
            let opt_webkit = |name: &std::ffi::CStr| -> Option<*mut c_void> {
                if webkit.is_null() { return None; }
                let p = unsafe { dlsym(webkit, name.as_ptr()) };
                (!p.is_null()).then_some(p)
            };
            // SAFETY: firmas C documentadas de GTK 3.
            unsafe {
                ItemApi {
                    separator_new: opt(c"gtk_separator_menu_item_new").map(|p| std::mem::transmute::<*mut c_void, FnWidgetNew0>(p)),
                    check_new: opt(c"gtk_check_menu_item_new_with_label").map(|p| std::mem::transmute::<*mut c_void, FnItemNewLabel>(p)),
                    check_set_active: opt(c"gtk_check_menu_item_set_active").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    bin_get_child: opt(c"gtk_bin_get_child").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> Widget>(p)),
                    container_remove: opt(c"gtk_container_remove").map(|p| std::mem::transmute::<*mut c_void, FnWidgetPair>(p)),
                    label_new: opt(c"gtk_label_new").map(|p| std::mem::transmute::<*mut c_void, FnItemNewLabel>(p)),
                    label_set_xalign: opt(c"gtk_label_set_xalign").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, f32)>(p)),
                    label_set_text: opt(c"gtk_label_set_text").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char)>(p)),
                    object_set_data: opt(c"g_object_set_data").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char, *mut c_void)>(p)),
                    object_get_data: opt(c"g_object_get_data").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char) -> *mut c_void>(p)),
                    get_style_context: opt(c"gtk_widget_get_style_context").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> *mut c_void>(p)),
                    style_add_class: opt(c"gtk_style_context_add_class").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char)>(p)),
                    check_type: opt(c"gtk_check_menu_item_get_type").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> usize>(p)),
                    instance_is_a: opt(c"g_type_check_instance_is_a").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, usize) -> i32>(p)),
                    set_sensitive: opt(c"gtk_widget_set_sensitive").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    set_label: opt(c"gtk_menu_item_set_label").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char)>(p)),
                    image_item_new: opt(c"gtk_image_menu_item_new_with_label").map(|p| std::mem::transmute::<*mut c_void, FnItemNewLabel>(p)),
                    image_new_from_file: opt(c"gtk_image_new_from_file").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const std::ffi::c_char) -> Widget>(p)),
                    image_item_set_image: opt(c"gtk_image_menu_item_set_image").map(|p| std::mem::transmute::<*mut c_void, FnWidgetPair>(p)),
                    image_item_always_show: opt(c"gtk_image_menu_item_set_always_show_image").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    window_is_active: opt(c"gtk_window_is_active").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> i32>(p)),
                    execute_editing_command: opt_webkit(c"webkit_web_view_execute_editing_command").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char)>(p)),
                    menu_popup_at_pointer: opt(c"gtk_menu_popup_at_pointer").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *mut c_void)>(p)),
                    menu_popup: opt(c"gtk_menu_popup").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, Widget, Widget, *mut c_void, *mut c_void, u32, u32)>(p)),
                    menu_attach_to_widget: opt(c"gtk_menu_attach_to_widget").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, Widget, *mut c_void)>(p)),
                }
            }
        })
    }

    /// ray-daw #434: el texto de un item por tag — se cambia en los specs (ventanas futuras) y
    /// en los items vivos, sin rehacer el menú: estado y atajos se conservan.
    pub(super) fn set_menu_title(tag: &str, title: &str) -> Result<(), String> {
        let mut found = false;
        for (_, items) in menu_specs().lock().unwrap().iter_mut() {
            super::MenuItemSpec::each_mut(items, &mut |it| {
                if it.tag == tag {
                    it.label = title.to_string();
                    found = true;
                }
            });
        }
        if !found {
            return Err(format!("ui: no menu item with tag '{tag}'"));
        }
        // Con `gtk_menu_item_set_label` se reetiqueta el widget vivo (conserva estado, icono
        // y atajo, y no cierra un menú abierto); sin él, se reconstruyen las barras.
        let Some(set_label) = item_api().set_label else {
            return rebuild_bars();
        };
        if !items_by_tag().lock().unwrap().contains_key(tag) {
            return Ok(());
        }
        let tag = tag.to_string();
        let title_c = std::ffi::CString::new(title.replace('\0', "")).unwrap();
        on_main_sync(move || {
            // Los widgets se leen AQUÍ, en el hilo del loop: una lista tomada fuera puede
            // nombrar widgets que una reconstrucción de barras ya destruyó.
            let live = items_by_tag().lock().unwrap().get(&tag).cloned().unwrap_or_default();
            // SAFETY: widgets del loop; los de ventanas cerradas se saltan por su bandera.
            let ia = item_api();
            unsafe {
                for (w, alive) in live {
                    if !alive.load(Ordering::SeqCst) {
                        continue;
                    }
                    // #511: un item con texto de atajo lleva una caja, y `set_label` no encuentra
                    // en ella una etiqueta; el título está en la que el item dejó apuntada.
                    let own = ia.object_get_data.map(|get| get(w as Widget, TITLE_LABEL_KEY.as_ptr())).unwrap_or(std::ptr::null_mut());
                    match ia.label_set_text {
                        Some(set_text) if !own.is_null() => set_text(own as Widget, title_c.as_ptr()),
                        _ => set_label(w as Widget, title_c.as_ptr()),
                    }
                }
            }
            Ok(())
        })
    }

    /// M236: estado por tag — specs (ventanas futuras) + widgets vivos (en el hilo del loop).
    pub(super) fn set_menu_item(tag: &str, enabled: bool, checked: bool) -> Result<(), String> {
        let tag = tag.to_string();
        let mut known = false;
        // ¿Hay en una barra un item con este tag que pueda llevar marca? (La cabecera de un
        // submenú no puede, y un item que solo vive en un menú contextual no está en los specs.)
        let mut can_gain_check = false;
        for (_, items) in menu_specs().lock().unwrap().iter_mut() {
            super::MenuItemSpec::each_mut(items, &mut |it| {
                if it.tag == tag {
                    it.enabled = enabled;
                    it.checked = checked && !it.submenu;
                    known = true;
                    can_gain_check |= !it.submenu;
                }
            });
        }
        let any_live = items_by_tag().lock().unwrap().contains_key(&tag);
        if !known && !any_live {
            return Err(format!("ui: no menu item with tag '{tag}'"));
        }
        if !any_live {
            return Ok(());
        }
        // ray-sublime #509: un item declarado sin marca nació como `GtkMenuItem` simple, y
        // `gtk_check_menu_item_set_active` sobre él solo imprime un Gtk-CRITICAL. La marca se
        // toca solo en los que la tienen; si se pide marcar uno simple, se rehacen las barras
        // (el spec ya dice `checked`, así que renace como `GtkCheckMenuItem`).
        let rebuild = Arc::new(AtomicBool::new(false));
        let needs_rebuild = rebuild.clone();
        let live_tag = tag.clone();
        on_main_sync(move || {
            let ia = item_api();
            // Los widgets se leen AQUÍ, en el hilo del loop: una lista tomada fuera puede
            // nombrar widgets que una reconstrucción de barras ya destruyó.
            let live = items_by_tag().lock().unwrap().get(&live_tag).cloned().unwrap_or_default();
            // SAFETY: widgets del loop; los de ventanas cerradas se saltan por su bandera.
            unsafe {
                for (w, alive) in live {
                    if !alive.load(Ordering::SeqCst) {
                        continue;
                    }
                    if let Some(f) = ia.set_sensitive {
                        f(w as Widget, enabled as i32);
                    }
                    // Sin los símbolos de tipo no se puede saber: se trata como con marca.
                    let has_check = match (ia.check_type, ia.instance_is_a) {
                        (Some(check_type), Some(is_a)) => is_a(w as Widget, check_type()) != 0,
                        _ => true,
                    };
                    if has_check {
                        if let Some(f) = ia.check_set_active {
                            // `set_active` emite `activate` cuando el estado cambia: sin esta
                            // bandera, fijar la marca desde el programa llegaba como un click.
                            SETTING_CHECK.store(true, Ordering::SeqCst);
                            f(w as Widget, checked as i32);
                            SETTING_CHECK.store(false, Ordering::SeqCst);
                        }
                    } else if checked && can_gain_check && ia.check_new.is_some() {
                        needs_rebuild.store(true, Ordering::SeqCst);
                    }
                }
            }
            Ok(())
        })?;
        if rebuild.load(Ordering::SeqCst) {
            if super::ui_trace() {
                eprintln!("[ui] menu item {tag} gains its check mark: menus rebuilt");
            }
            rebuild_bars()?;
        }
        Ok(())
    }

    /// `set_menu_item` está fijando una marca (hilo del loop): el `activate` que GTK emite por
    /// ello no es un click.
    static SETTING_CHECK: AtomicBool = AtomicBool::new(false);

    /// ray-sublime #575: un clic en un `GtkCheckMenuItem` invierte la marca que GTK dibuja, pero la
    /// marca es del PROGRAMA (`set_menu_item`), como en macOS y Windows, donde un clic no la toca.
    /// Sin reponerla, lo dibujado y lo guardado se separaban, y la siguiente reconstrucción de
    /// las barras «devolvía» una marca que el usuario había visto quitarse. Se llama desde el
    /// `activate` del clic, cuando GTK ya la invirtió (el manejador de clase corre antes).
    fn restore_check(w: Widget, tag: &str) {
        let mut wanted = None;
        for (_, items) in menu_specs().lock().unwrap().iter_mut() {
            super::MenuItemSpec::each_mut(items, &mut |it| {
                if it.tag == tag && !it.submenu {
                    wanted = Some(it.checked);
                }
            });
        }
        let Some(checked) = wanted else { return };
        let ia = item_api();
        let (Some(check_type), Some(is_a), Some(set_active)) = (ia.check_type, ia.instance_is_a, ia.check_set_active) else { return };
        // SAFETY: `w` es el item vivo que emite `activate`, en el hilo del loop.
        unsafe {
            if is_a(w, check_type()) != 0 {
                SETTING_CHECK.store(true, Ordering::SeqCst);
                set_active(w, checked as i32);
                SETTING_CHECK.store(false, Ordering::SeqCst);
            }
        }
    }

    /// El contexto del handler `activate` de un item: su tag (liberado por el GClosureNotify).
    struct MenuCtx {
        tag: String,
        /// M252: la ventana dueña de esta barra (los menús son por ventana en GTK).
        window: i64,
    }

    extern "C" fn on_menu_activate(w: Widget, data: *mut c_void) {
        if SETTING_CHECK.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: `data` es el MenuCtx de build_menubar; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const MenuCtx) };
        restore_check(w, &ctx.tag);
        // M255: un rol estándar actúa sobre la ventana dueña de esta barra (los menús son por
        // ventana en GTK) en vez de emitir el evento: comando de edición de WebKit al webview,
        // o cerrar la ventana. Estamos en el hilo del loop: se toca el widget directamente.
        if let Some(role) = super::EditRole::from_tag(&ctx.tag) {
            let Some(cmd) = role.webkit_command() else {
                super::close_window(ctx.window);
                return;
            };
            let target = match super::windows().lock().unwrap().get(&ctx.window) {
                Some(super::WinState { win: super::Win::Gtk { window, webview, alive }, .. }) => Some((*window, *webview, alive.clone())),
                _ => None,
            };
            // La página que tiene el teclado: la de una vista de esta ventana, o la de la ventana.
            let target = target.map(|(window, webview, alive)| {
                let page = if alive.load(Ordering::SeqCst) { focused_view_page(window) } else { None };
                (page.unwrap_or(webview), alive)
            });
            if let Some((webview, alive)) = target
                && alive.load(Ordering::SeqCst)
                && let Some(exec) = item_api().execute_editing_command
            {
                // SAFETY: webview vivo (alive) y en el hilo gtk; `cmd` es un literal NUL-terminado.
                unsafe { exec(webview as Widget, cmd.as_ptr()) };
            }
            return;
        }
        super::push_event("menu", ctx.window, &ctx.tag);
    }

    /// M252: `notify::is-active` de la ventana → ("focused", id, "") cuando pasa a activa.
    struct FocusCtx {
        id: i64,
    }

    extern "C" fn on_is_active(window: Widget, _pspec: *mut c_void, data: *mut c_void) {
        // SAFETY: `data` es el FocusCtx de open_window; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const FocusCtx) };
        let active = match item_api().window_is_active {
            // SAFETY: la ventana está viva (la señal viene de ella).
            Some(f) => (unsafe { f(window) }) != 0,
            None => true,
        };
        if active {
            super::push_event("focused", ctx.id, "");
        }
    }

    extern "C" fn drop_focus_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut FocusCtx) });
    }

    extern "C" fn drop_menu_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut MenuCtx) });
    }

    // Construye el menubar de los specs vigentes (en el hilo del loop). None si no hay menús.
    unsafe fn build_menubar(api: &Api, alive: Arc<AtomicBool>, window: i64) -> Option<Widget> {
        let specs = menu_specs().lock().unwrap().clone();
        if specs.is_empty() {
            return None;
        }
        let ia = item_api();
        unsafe {
            let bar = (api.menu_bar_new)();
            for (title, items) in &specs {
                let title_c = std::ffi::CString::new(title.replace('\0', "")).unwrap();
                let top = (api.menu_item_new_with_label)(title_c.as_ptr());
                let menu = (api.menu_new)();
                append_items(api, menu, items, &alive, window);
                (api.menu_item_set_submenu)(top, menu);
                (api.menu_shell_append)(bar, top);
            }
            Some(bar)
        }
    }

    /// La clave con que un item con texto de atajo guarda su etiqueta de título.
    const TITLE_LABEL_KEY: &std::ffi::CStr = c"ray-title";

    /// ray-sublime #511: cambia la etiqueta de `item` por una caja con el título a la izquierda
    /// y `shortcut` a la derecha, atenuado, como GTK dibuja un acelerador. GTK no deja poner un
    /// texto libre en su `GtkAccelLabel`. Sin los símbolos, el item se queda con su título.
    unsafe fn show_shortcut_label(api: &Api, ia: &ItemApi, item: Widget, title: &str, shortcut: &str) {
        let (Some(bin_get_child), Some(container_remove), Some(label_new), Some(set_xalign)) = (ia.bin_get_child, ia.container_remove, ia.label_new, ia.label_set_xalign) else {
            return;
        };
        // Sin con qué retitularla después, el item se queda con su etiqueta de siempre.
        let (Some(set_data), Some(_), Some(_)) = (ia.object_set_data, ia.object_get_data, ia.label_set_text) else {
            return;
        };
        let title_c = std::ffi::CString::new(title.replace('\0', "")).unwrap();
        let shortcut_c = std::ffi::CString::new(shortcut.replace('\0', "")).unwrap();
        // SAFETY: `item` es un GtkMenuItem recién creado en el hilo del loop; su hijo es la
        // etiqueta que GTK le puso, y la caja nueva pasa a ser suya.
        unsafe {
            let old = bin_get_child(item);
            if !old.is_null() {
                container_remove(item, old);
            }
            const ORIENTATION_HORIZONTAL: i32 = 0;
            let row = (api.box_new)(ORIENTATION_HORIZONTAL, 24);
            let left = label_new(title_c.as_ptr());
            set_xalign(left, 0.0);
            (api.box_pack_start)(row, left, 1, 1, 0);
            let right = label_new(shortcut_c.as_ptr());
            set_xalign(right, 1.0);
            if let (Some(context), Some(add_class)) = (ia.get_style_context, ia.style_add_class) {
                add_class(context(right), c"dim-label".as_ptr());
            }
            (api.box_pack_start)(row, right, 0, 0, 0);
            (api.container_add)(item, row);
            // `left` vive lo que el item (es descendiente suyo): `set_menu_title` lo busca aquí.
            set_data(item, TITLE_LABEL_KEY.as_ptr(), left as *mut c_void);
        }
    }

    /// Construye los items de `specs` dentro de `menu` (barra o contextual, M259) y los registra
    /// por tag; devuelve los widgets creados (para purgarlos si el menú es efímero).
    unsafe fn append_items(api: &Api, menu: Widget, specs: &[super::MenuItemSpec], alive: &Arc<AtomicBool>, window: i64) -> Vec<usize> {
        let ia = item_api();
        let mut made = Vec::with_capacity(specs.len());
        unsafe {
            for spec in specs {
                if spec.is_separator() {
                    if let Some(sep_new) = ia.separator_new {
                        (api.menu_shell_append)(menu, sep_new());
                    }
                    continue;
                }
                let (tag, label) = (&spec.tag, &spec.label);
                let label_c = std::ffi::CString::new(label.replace('\0', "")).unwrap();
                // ray-daw #453: un submenú es un item sin `activate` con su GtkMenu; sus items
                // se añaden con esta misma función y cuentan entre los hechos.
                if spec.submenu {
                    let item = (api.menu_item_new_with_label)(label_c.as_ptr());
                    let sub = (api.menu_new)();
                    made.extend(append_items(api, sub, &spec.children, alive, window));
                    (api.menu_item_set_submenu)(item, sub);
                    if !spec.enabled && let Some(f) = ia.set_sensitive {
                        f(item, 0);
                    }
                    if !tag.is_empty() {
                        items_by_tag().lock().unwrap().entry(tag.clone()).or_default().push((item as usize, alive.clone()));
                    }
                    (api.menu_shell_append)(menu, item);
                    made.push(item as usize);
                    continue;
                }
                // M236: check → GtkCheckMenuItem; icono → GtkImageMenuItem (si la lib lo trae).
                let image_api = if spec.icon.is_empty() { None } else { ia.image_item_new.zip(ia.image_new_from_file).zip(ia.image_item_set_image) };
                let item = if let Some(check_new) = ia.check_new.filter(|_| spec.checked) {
                    let w = check_new(label_c.as_ptr());
                    if let Some(f) = ia.check_set_active { f(w, 1); }
                    w
                } else if let Some(((item_new, image_new), set_image)) = image_api {
                    let w = item_new(label_c.as_ptr());
                    let path_c = std::ffi::CString::new(spec.icon.replace('\0', "")).unwrap();
                    set_image(w, image_new(path_c.as_ptr()));
                    if let Some(f) = ia.image_item_always_show { f(w, 1); }
                    w
                } else {
                    (api.menu_item_new_with_label)(label_c.as_ptr())
                };
                if !spec.shortcut_label.is_empty() {
                    show_shortcut_label(api, ia, item, &spec.label, &spec.shortcut_label);
                }
                if !spec.enabled && let Some(f) = ia.set_sensitive {
                    f(item, 0);
                }
                items_by_tag().lock().unwrap().entry(tag.clone()).or_default().push((item as usize, alive.clone()));
                let ctx = Box::into_raw(Box::new(MenuCtx { tag: tag.clone(), window }));
                (api.signal_connect)(
                    item,
                    c"activate".as_ptr(),
                    on_menu_activate,
                    ctx as *mut c_void,
                    drop_menu_ctx,
                    0,
                );
                (api.menu_shell_append)(menu, item);
                made.push(item as usize);
            }
        }
        made
    }

    /// ray-daw #453: avisa a `GtkRecentManager` de un documento abierto (sale en «Recientes» de
    /// los selectores de archivo y del escritorio). De cortesía: sin GTK cargado, sin la app
    /// arrancada o sin los símbolos, no hace nada.
    pub(super) fn recent_note(path: &str) {
        if api().is_err() || super::ensure_app().is_err() {
            return;
        }
        let Ok(path_c) = std::ffi::CString::new(path) else { return };
        on_main(move || {
            // SAFETY: símbolos de GTK 3 y GLib con sus firmas documentadas, en el hilo de GTK;
            // `g_filename_to_uri` devuelve una cadena propia que se libera con `g_free`.
            unsafe {
                let gtk = dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                let glib = dlopen(c"libglib-2.0.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                if gtk.is_null() || glib.is_null() {
                    return;
                }
                let (get_default, add_item, to_uri, free) = (
                    dlsym(gtk, c"gtk_recent_manager_get_default".as_ptr()),
                    dlsym(gtk, c"gtk_recent_manager_add_item".as_ptr()),
                    dlsym(glib, c"g_filename_to_uri".as_ptr()),
                    dlsym(glib, c"g_free".as_ptr()),
                );
                if get_default.is_null() || add_item.is_null() || to_uri.is_null() || free.is_null() {
                    return;
                }
                let get_default: unsafe extern "C" fn() -> *mut c_void = std::mem::transmute(get_default);
                let add_item: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> i32 = std::mem::transmute(add_item);
                let to_uri: unsafe extern "C" fn(*const std::ffi::c_char, *const std::ffi::c_char, *mut c_void) -> *mut std::ffi::c_char = std::mem::transmute(to_uri);
                let free: unsafe extern "C" fn(*mut c_void) = std::mem::transmute(free);
                let uri = to_uri(path_c.as_ptr(), std::ptr::null(), std::ptr::null_mut());
                if !uri.is_null() {
                    add_item(get_default(), uri);
                    free(uri as *mut c_void);
                }
            }
        });
    }

    /// ray-sublime #614, #615: el menú contextual PROPIO del webview (señal `context-menu` de
    /// WebKitGTK). Símbolos opcionales: sin alguno, el menú queda como lo arma WebKit.
    struct ContextApi {
        get_items: unsafe extern "C" fn(*mut c_void) -> *mut GList,
        remove: unsafe extern "C" fn(*mut c_void, *mut c_void),
        append: unsafe extern "C" fn(*mut c_void, *mut c_void),
        menu_new: unsafe extern "C" fn() -> *mut c_void,
        item_stock_action: unsafe extern "C" fn(*mut c_void) -> i32,
        item_is_separator: unsafe extern "C" fn(*mut c_void) -> i32,
        item_separator: unsafe extern "C" fn() -> *mut c_void,
        item_from_gaction: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, *mut c_void) -> *mut c_void,
        item_with_submenu: unsafe extern "C" fn(*const std::ffi::c_char, *mut c_void) -> *mut c_void,
        action_new: unsafe extern "C" fn(*const std::ffi::c_char, *const c_void) -> *mut c_void,
        action_new_stateful: unsafe extern "C" fn(*const std::ffi::c_char, *const c_void, *mut c_void) -> *mut c_void,
        action_set_enabled: unsafe extern "C" fn(*mut c_void, i32),
        variant_new_boolean: unsafe extern "C" fn(i32) -> *mut c_void,
    }
    unsafe impl Send for ContextApi {}
    unsafe impl Sync for ContextApi {}

    fn context_api() -> Option<&'static ContextApi> {
        static API: std::sync::OnceLock<Option<ContextApi>> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: literales NUL-terminados; las libs ya las cargó `api()` (mismo orden: 4.1,
            // o 4.0 de respaldo); dlsym no retiene nada. Las firmas son las documentadas de
            // WebKitGTK (2.18+ para `new_from_gaction`) y GIO/GLib.
            unsafe {
                let webkit = {
                    let w = dlopen(c"libwebkit2gtk-4.1.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                    if w.is_null() { dlopen(c"libwebkit2gtk-4.0.so.37".as_ptr(), RTLD_NOW | RTLD_GLOBAL) } else { w }
                };
                let gio = dlopen(c"libgio-2.0.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                let glib = dlopen(c"libglib-2.0.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL);
                let sym = |lib: *mut c_void, name: &std::ffi::CStr| -> Option<*mut c_void> {
                    if lib.is_null() {
                        return None;
                    }
                    let p = dlsym(lib, name.as_ptr());
                    (!p.is_null()).then_some(p)
                };
                Some(ContextApi {
                    get_items: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> *mut GList>(sym(webkit, c"webkit_context_menu_get_items")?),
                    remove: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut c_void)>(sym(webkit, c"webkit_context_menu_remove")?),
                    append: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut c_void)>(sym(webkit, c"webkit_context_menu_append")?),
                    menu_new: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(sym(webkit, c"webkit_context_menu_new")?),
                    item_stock_action: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32>(sym(webkit, c"webkit_context_menu_item_get_stock_action")?),
                    item_is_separator: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32>(sym(webkit, c"webkit_context_menu_item_is_separator")?),
                    item_separator: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(sym(webkit, c"webkit_context_menu_item_new_separator")?),
                    item_from_gaction: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, *mut c_void) -> *mut c_void>(sym(webkit, c"webkit_context_menu_item_new_from_gaction")?),
                    item_with_submenu: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const std::ffi::c_char, *mut c_void) -> *mut c_void>(sym(webkit, c"webkit_context_menu_item_new_with_submenu")?),
                    action_new: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const std::ffi::c_char, *const c_void) -> *mut c_void>(sym(gio, c"g_simple_action_new")?),
                    action_new_stateful: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const std::ffi::c_char, *const c_void, *mut c_void) -> *mut c_void>(sym(gio, c"g_simple_action_new_stateful")?),
                    action_set_enabled: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, i32)>(sym(gio, c"g_simple_action_set_enabled")?),
                    variant_new_boolean: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(i32) -> *mut c_void>(sym(glib, c"g_variant_new_boolean")?),
                })
            }
        })
        .as_ref()
    }

    /// ¿Puede este sistema añadir elementos al menú contextual del webview?
    pub(super) fn context_menu_available() -> bool {
        api().is_ok() && context_api().is_some()
    }

    /// `WebKitContextMenuAction`: atrás, adelante, detener y recargar.
    const NAVIGATION_ACTIONS: [i32; 4] = [10, 11, 12, 13];

    struct ContextCtx {
        id: i64,
    }

    extern "C" fn drop_context_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: `data` es el Box<ContextCtx> de `connect_context_menu`; GLib lo llama una vez.
        drop(unsafe { Box::from_raw(data as *mut ContextCtx) });
    }

    /// `context-menu(webview, WebKitContextMenu*, GdkEvent*, WebKitHitTestResult*, data)`:
    /// FALSE = se muestra el menú (ya retocado).
    extern "C" fn on_context_menu(_webview: Widget, menu: *mut c_void, _event: *mut c_void, _hit: *mut c_void, data: *mut c_void) -> i32 {
        let (Some(ca), Ok(api)) = (context_api(), api().as_ref()) else { return 0 };
        // SAFETY: `data` es el ContextCtx de `connect_context_menu`; vive hasta el GClosureNotify.
        let id = unsafe { &*(data as *const ContextCtx) }.id;
        // SAFETY: hilo gtk, dentro de la señal: `menu` y sus items están vivos. La lista de
        // `get_items` es del menú (no se libera) y se copia antes de quitar nada.
        unsafe {
            let mut items = Vec::new();
            let mut node = (ca.get_items)(menu);
            while !node.is_null() {
                items.push((*node).data);
                node = (*node).next;
            }
            let described: Vec<(bool, bool)> =
                items.iter().map(|&it| (NAVIGATION_ACTIONS.contains(&(ca.item_stock_action)(it)), (ca.item_is_separator)(it) != 0)).collect();
            let removed = super::context_menu_removals(&described);
            for &i in &removed {
                (ca.remove)(menu, items[i]);
            }
            let specs = super::context_items().lock().unwrap().get(&id).cloned().unwrap_or_default();
            if specs.is_empty() {
                return 0;
            }
            if removed.len() < items.len() {
                (ca.append)(menu, (ca.item_separator)());
            }
            append_context_items(ca, api, menu, &specs, id);
        }
        0
    }

    /// Añade los elementos de la app a un `WebKitContextMenu`. Cada uno es una `GSimpleAction`
    /// (con estado booleano si va marcado: WebKit la pinta como casilla) cuyo `activate` emite
    /// el evento `"menu"`; el item se queda con la acción y el contexto muere con ella.
    unsafe fn append_context_items(ca: &ContextApi, api: &Api, menu: *mut c_void, specs: &[super::MenuItemSpec], id: i64) {
        unsafe {
            for spec in specs {
                if spec.is_separator() {
                    (ca.append)(menu, (ca.item_separator)());
                    continue;
                }
                let label = std::ffi::CString::new(spec.label.replace('\0', "")).unwrap();
                if spec.submenu {
                    let sub = (ca.menu_new)();
                    append_context_items(ca, api, sub, &spec.children, id);
                    (ca.append)(menu, (ca.item_with_submenu)(label.as_ptr(), sub));
                    continue;
                }
                // Un nombre por acción: WebKit las reúne en un grupo por nombre, y con uno
                // repetido todos los items acaban siendo el último.
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let name = std::ffi::CString::new(format!("ray-context-{}", NEXT.fetch_add(1, Ordering::Relaxed))).unwrap();
                let action = if spec.checked {
                    (ca.action_new_stateful)(name.as_ptr(), std::ptr::null(), (ca.variant_new_boolean)(1))
                } else {
                    (ca.action_new)(name.as_ptr(), std::ptr::null())
                };
                if action.is_null() {
                    continue;
                }
                if !spec.enabled {
                    (ca.action_set_enabled)(action, 0);
                }
                let ctx = Box::into_raw(Box::new(MenuCtx { tag: spec.tag.clone(), window: id }));
                (api.signal_connect3)(action, c"activate".as_ptr(), on_context_action, ctx as *mut c_void, drop_menu_ctx, 0);
                (ca.append)(menu, (ca.item_from_gaction)(action, label.as_ptr(), std::ptr::null_mut()));
                (api.g_object_unref)(action);
            }
        }
    }

    /// `activate(GSimpleAction*, GVariant*, data)` de un elemento de la app.
    extern "C" fn on_context_action(_action: Widget, _parameter: *mut c_void, data: *mut c_void) {
        // SAFETY: `data` es el MenuCtx de `append_context_items`; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const MenuCtx) };
        super::push_event("menu", ctx.window, &ctx.tag);
    }

    /// Conecta `context-menu` al webview recién creado de la ventana o vista `id`.
    unsafe fn connect_context_menu(api: &Api, webview: Widget, id: i64) {
        if context_api().is_none() {
            return;
        }
        let ctx = Box::into_raw(Box::new(ContextCtx { id }));
        // SAFETY: mismo símbolo `g_signal_connect_data`; el handler recibe cinco argumentos y
        // devuelve gboolean: se castea al alias de la llamada, que solo transporta el puntero.
        unsafe {
            let handler = std::mem::transmute::<
                extern "C" fn(Widget, *mut c_void, *mut c_void, *mut c_void, *mut c_void) -> i32,
                extern "C" fn(Widget, *mut c_void, *mut c_void) -> i32,
            >(on_context_menu);
            (api.signal_connect_ret)(webview, c"context-menu".as_ptr(), handler, ctx as *mut c_void, drop_context_ctx, 0);
        }
    }

    /// M259: el contexto del `deactivate` de un menú contextual — el menú y sus items, para
    /// purgar el registro por tag y destruir el menú (en un idle: nunca dentro de su propia señal).
    struct PopupCtx {
        menu: usize,
        items: Vec<usize>,
    }

    extern "C" fn on_popup_deactivate(_w: Widget, data: *mut c_void) {
        // SAFETY: `data` es el PopupCtx de popup_menu; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const PopupCtx) };
        {
            let mut reg = items_by_tag().lock().unwrap();
            for v in reg.values_mut() {
                v.retain(|(p, _)| !ctx.items.contains(p));
            }
            reg.retain(|_, v| !v.is_empty());
        }
        if let Ok(api) = api().as_ref() {
            // SAFETY: idle_add con el widget como dato; `destroy_widget_idle` lo destruye una vez.
            unsafe { (api.idle_add)(destroy_widget_idle, ctx.menu as *mut c_void) };
        }
    }

    extern "C" fn destroy_widget_idle(data: *mut c_void) -> i32 {
        if let Ok(api) = api().as_ref() {
            // SAFETY: hilo gtk; el widget es el menú contextual ya desactivado.
            unsafe { (api.destroy)(data as Widget) };
        }
        0 // G_SOURCE_REMOVE
    }

    extern "C" fn drop_popup_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut PopupCtx) });
    }

    /// M259: menú contextual en la posición del puntero (`gtk_menu_popup_at_pointer`, 3.22+; el
    /// `gtk_menu_popup` clásico de respaldo). Se destruye al desactivarse.
    pub(super) fn popup_menu(window: usize, alive: Arc<AtomicBool>, id: i64, items: &[super::MenuItemSpec]) {
        let items = items.to_vec();
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let Ok(api) = api().as_ref() else { return };
            let ia = item_api();
            // SAFETY: hilo gtk, ventana viva (alive); widgets recién creados.
            unsafe {
                let menu = (api.menu_new)();
                let made = append_items(api, menu, &items, &alive, id);
                if let Some(attach) = ia.menu_attach_to_widget {
                    attach(menu, window as Widget, std::ptr::null_mut());
                }
                (api.show_all)(menu);
                let ctx = Box::into_raw(Box::new(PopupCtx { menu: menu as usize, items: made }));
                (api.signal_connect)(menu, c"deactivate".as_ptr(), on_popup_deactivate, ctx as *mut c_void, drop_popup_ctx, 0);
                if let Some(popup) = ia.menu_popup_at_pointer {
                    popup(menu, std::ptr::null_mut());
                } else if let Some(popup) = ia.menu_popup {
                    popup(menu, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0, 0);
                }
            }
        });
    }

    /// M148: diálogo de archivo con el chooser NATIVO (3.20+; en libs más viejas, Err limpio).
    /// M258: símbolos OPCIONALES de los diálogos (filtros, carpeta, selección múltiple, mensaje).
    /// Resueltos una vez; sin alguno, la opción correspondiente se ignora con degradación limpia.
    #[repr(C)]
    struct GSList {
        data: *mut c_void,
        next: *mut GSList,
    }
    struct DialogApi {
        filter_new: Option<unsafe extern "C" fn() -> Widget>,
        filter_set_name: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char)>,
        filter_add_pattern: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char)>,
        chooser_add_filter: Option<FnWidgetPair>,
        set_current_folder: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char) -> i32>,
        set_select_multiple: Option<unsafe extern "C" fn(Widget, i32)>,
        get_filenames: Option<unsafe extern "C" fn(Widget) -> *mut GSList>,
        slist_free: Option<unsafe extern "C" fn(*mut GSList)>,
        /// `gtk_message_dialog_new(parent, flags, type, buttons, format, ...)` — variádica.
        message_new: Option<unsafe extern "C" fn(Widget, i32, i32, i32, *const std::ffi::c_char, ...) -> Widget>,
        dialog_add_button: Option<unsafe extern "C" fn(Widget, *const std::ffi::c_char, i32) -> Widget>,
        gtk_dialog_run: Option<unsafe extern "C" fn(Widget) -> i32>,
    }
    unsafe impl Send for DialogApi {}
    unsafe impl Sync for DialogApi {}

    fn dialog_api() -> &'static DialogApi {
        static API: std::sync::OnceLock<DialogApi> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: literal NUL-terminado; la lib ya está cargada por `api()`; dlsym no retiene nada.
            let gtk = unsafe { dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
            let opt = |name: &std::ffi::CStr| -> Option<*mut c_void> {
                if gtk.is_null() { return None; }
                let p = unsafe { dlsym(gtk, name.as_ptr()) };
                (!p.is_null()).then_some(p)
            };
            // SAFETY: firmas C documentadas de GTK 3 / GLib.
            unsafe {
                DialogApi {
                    filter_new: opt(c"gtk_file_filter_new").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> Widget>(p)),
                    filter_set_name: opt(c"gtk_file_filter_set_name").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char)>(p)),
                    filter_add_pattern: opt(c"gtk_file_filter_add_pattern").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char)>(p)),
                    chooser_add_filter: opt(c"gtk_file_chooser_add_filter").map(|p| std::mem::transmute::<*mut c_void, FnWidgetPair>(p)),
                    set_current_folder: opt(c"gtk_file_chooser_set_current_folder").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char) -> i32>(p)),
                    set_select_multiple: opt(c"gtk_file_chooser_set_select_multiple").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    get_filenames: opt(c"gtk_file_chooser_get_filenames").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> *mut GSList>(p)),
                    slist_free: opt(c"g_slist_free").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut GSList)>(p)),
                    message_new: opt(c"gtk_message_dialog_new").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32, i32, i32, *const std::ffi::c_char, ...) -> Widget>(p)),
                    dialog_add_button: opt(c"gtk_dialog_add_button").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *const std::ffi::c_char, i32) -> Widget>(p)),
                    gtk_dialog_run: opt(c"gtk_dialog_run").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> i32>(p)),
                }
            }
        })
    }

    /// M148: diálogo de archivo con el chooser NATIVO (3.20+; en libs más viejas, Err limpio).
    /// M258: con opciones — título, carpeta inicial, filtros (`GtkFileFilter` por patrón
    /// `*.ext`), selección múltiple (`get_filenames`, GSList) y nombre sugerido.
    pub(super) fn dialog_with(kind: &str, opts: &super::FileDialogOptions) -> Result<Vec<String>, String> {
        let kind = kind.to_string();
        let opts = opts.clone();
        on_main_sync_wait(move || {
            const ACTION_OPEN: i32 = 0;
            const ACTION_SAVE: i32 = 1;
            const ACTION_SELECT_FOLDER: i32 = 2;
            const RESPONSE_ACCEPT: i32 = -3; // NEGATIVO (GTK_RESPONSE_ACCEPT)
            let api = api().as_ref().map_err(|e| e.clone())?;
            let da = dialog_api();
            let (Some(chooser_new), Some(dialog_run), Some(get_filename)) =
                (api.chooser_new, api.dialog_run, api.get_filename)
            else {
                return Err("ui: file dialogs need GTK >= 3.20 (gtk_file_chooser_native_new)"
                    .to_string());
            };
            let (action, default_title, accept) = match kind.as_str() {
                "open_folder" => (ACTION_SELECT_FOLDER, c"Select Folder", c"_Select"),
                "save_file" => (ACTION_SAVE, c"Save File", c"_Save"),
                _ => (ACTION_OPEN, c"Open File", c"_Open"),
            };
            let title_c = std::ffi::CString::new(opts.title.replace('\0', "")).unwrap();
            // SAFETY: punteros válidos del loop; el chooser nativo pasa como GtkFileChooser*.
            unsafe {
                let chooser = chooser_new(
                    if opts.title.is_empty() { default_title.as_ptr() } else { title_c.as_ptr() },
                    std::ptr::null_mut(),
                    action,
                    accept.as_ptr(),
                    c"_Cancel".as_ptr(),
                );
                if chooser.is_null() {
                    return Err("ui: could not create the file dialog".to_string());
                }
                if action == ACTION_SAVE
                    && !opts.suggested.is_empty()
                    && let Some(set_name) = api.set_current_name
                {
                    let c = std::ffi::CString::new(opts.suggested.replace('\0', "")).unwrap();
                    set_name(chooser, c.as_ptr());
                }
                if !opts.directory.is_empty() && let Some(set_folder) = da.set_current_folder {
                    let c = std::ffi::CString::new(opts.directory.replace('\0', "")).unwrap();
                    set_folder(chooser, c.as_ptr());
                }
                if action != ACTION_SELECT_FOLDER
                    && let (Some(filter_new), Some(set_name), Some(add_pattern), Some(add_filter)) =
                        (da.filter_new, da.filter_set_name, da.filter_add_pattern, da.chooser_add_filter)
                {
                    for (name, exts) in &opts.filters {
                        let f = filter_new();
                        let name_c = std::ffi::CString::new(name.replace('\0', "")).unwrap();
                        set_name(f, name_c.as_ptr());
                        for e in exts {
                            let pat = std::ffi::CString::new(format!("*.{}", e.trim_start_matches('.').replace('\0', ""))).unwrap();
                            add_pattern(f, pat.as_ptr());
                        }
                        add_filter(chooser, f); // el chooser toma la referencia (floating ref)
                    }
                }
                let multiple = opts.multiple && action != ACTION_SAVE && da.get_filenames.is_some();
                if multiple && let Some(set_multiple) = da.set_select_multiple {
                    set_multiple(chooser, 1);
                }
                let resp = dialog_run(chooser);
                let mut out = Vec::new();
                if resp == RESPONSE_ACCEPT {
                    if multiple && let Some(get_filenames) = da.get_filenames {
                        let list = get_filenames(chooser);
                        let mut node = list;
                        while !node.is_null() {
                            let raw = (*node).data as *const std::ffi::c_char;
                            if !raw.is_null() {
                                out.push(std::ffi::CStr::from_ptr(raw).to_string_lossy().into_owned());
                                (api.g_free)(raw as *mut c_void);
                            }
                            node = (*node).next;
                        }
                        if let Some(free) = da.slist_free {
                            free(list);
                        }
                    } else {
                        let raw = get_filename(chooser);
                        if !raw.is_null() {
                            // g_malloc'd: copiar y g_free.
                            out.push(std::ffi::CStr::from_ptr(raw).to_string_lossy().into_owned());
                            (api.g_free)(raw as *mut c_void);
                        }
                    }
                }
                (api.g_object_unref)(chooser);
                Ok(out)
            }
        })
    }

    /// M258: `GtkMessageDialog` modal con botones propios (ids = índice); cerrar = el último.
    pub(super) fn message(title: &str, text: &str, style: &str, buttons: &[String]) -> Result<usize, String> {
        let (title, text, style) = (title.to_string(), text.to_string(), style.to_string());
        let buttons = buttons.to_vec();
        on_main_sync_wait(move || {
            const MESSAGE_INFO: i32 = 0;
            const MESSAGE_WARNING: i32 = 1;
            const MESSAGE_ERROR: i32 = 3;
            const BUTTONS_NONE: i32 = 0;
            let api = api().as_ref().map_err(|e| e.clone())?;
            let da = dialog_api();
            let (Some(message_new), Some(add_button), Some(run)) = (da.message_new, da.dialog_add_button, da.gtk_dialog_run) else {
                return Err("ui: message dialogs need GTK 3 (gtk_message_dialog_new)".to_string());
            };
            let kind = match style.as_str() { "warning" => MESSAGE_WARNING, "error" => MESSAGE_ERROR, _ => MESSAGE_INFO };
            let text_c = std::ffi::CString::new(text.replace('\0', "")).unwrap();
            let title_c = std::ffi::CString::new(title.replace('\0', "")).unwrap();
            // SAFETY: firmas C de GTK 3; `%s` + un puntero es el uso documentado de la variádica.
            unsafe {
                let dialog = message_new(std::ptr::null_mut(), 0, kind, BUTTONS_NONE, c"%s".as_ptr(), text_c.as_ptr());
                if dialog.is_null() {
                    return Err("ui: could not create the message dialog".to_string());
                }
                (api.set_title)(dialog, title_c.as_ptr());
                let n = buttons.len() as i32;
                for (i, label) in buttons.iter().enumerate() {
                    let c = std::ffi::CString::new(label.replace('\0', "")).unwrap();
                    add_button(dialog, c.as_ptr(), i as i32);
                }
                let resp = run(dialog);
                (api.destroy)(dialog);
                Ok(if (0..n).contains(&resp) { resp as usize } else { (n - 1) as usize })
            }
        })
    }

    /// El contexto del handler de `destroy`: nuestro id + el flag de vida. Se libera con el
    /// GClosureNotify que g_signal_connect_data invoca al destruirse el objeto (sin fugas).
    struct DestroyCtx {
        id: i64,
        alive: Arc<AtomicBool>,
    }

    extern "C" fn on_destroy(_w: Widget, data: *mut c_void) {
        // SAFETY: `data` es el DestroyCtx de open_window; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const DestroyCtx) };
        ctx.alive.store(false, Ordering::SeqCst);
        // El cierre pedido por el usuario llega aquí sin pasar por `close_window` (que ya armó
        // la salida y quitó la ventana del mapa): se arma antes de publicar `closed`, que es
        // cuando el programa suele salir.
        arm_exit_closing(ctx.id);
        super::mark_closed(ctx.id);
    }

    /// M257: `delete-event` — el cierre pedido por el usuario (botón del WM, Alt+F4). Con
    /// `intercept_close` emite `close_requested` y devuelve TRUE (GTK no destruye); `close(h)`
    /// va por `gtk_widget_destroy`, que no emite delete-event.
    extern "C" fn on_delete_event(_w: Widget, _event: *mut c_void, data: *mut c_void) -> i32 {
        // SAFETY: `data` es el DestroyCtx propio de esta señal; vive hasta su GClosureNotify.
        let ctx = unsafe { &*(data as *const DestroyCtx) };
        if super::close_requested(ctx.id) { 1 } else { 0 }
    }

    extern "C" fn drop_destroy_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut DestroyCtx) });
    }

    /// ray-surf #528: lo que comparten las señales de página de una ventana. Solo se toca en
    /// el hilo gtk; los Mutex están por `Sync`, no por contención.
    #[derive(Default)]
    struct PageState {
        failed: AtomicBool,
        last_url: std::sync::Mutex<String>,
    }

    struct PageCtx {
        id: i64,
        state: Arc<PageState>,
    }

    extern "C" fn drop_page_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut PageCtx) });
    }

    /// El texto de una lectura del webview, copiado ("" si no hay símbolo o es NULL).
    fn webview_text(webview: Widget, get: Option<FnWebViewText>) -> String {
        let Some(get) = get else { return String::new() };
        // SAFETY: webview vivo (estamos en su señal); el C string es suyo y se copia.
        unsafe {
            let c = get(webview);
            if c.is_null() { String::new() } else { std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned() }
        }
    }

    /// `load-changed`: WEBKIT_LOAD_STARTED = 0, REDIRECTED = 1, COMMITTED = 2, FINISHED = 3.
    extern "C" fn on_load_changed(webview: Widget, event: i32, data: *mut c_void) {
        // SAFETY: `data` es el PageCtx de open_window; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const PageCtx) };
        match event {
            0 => {
                ctx.state.failed.store(false, Ordering::SeqCst);
                super::push_page_event("load", ctx.id, "start");
            }
            2 => {
                let url = webview_text(webview, api().as_ref().ok().and_then(|a| a.webview_get_uri));
                *ctx.state.last_url.lock().unwrap() = url.clone();
                super::push_page_event("navigation", ctx.id, &url);
            }
            // WebKitGTK cierra con FINISHED también la carga que falló: esa ya dijo `fail`.
            3 if !ctx.state.failed.load(Ordering::SeqCst) => {
                // La URL que la página cambió durante la carga (`notify::uri` la saltó).
                let url = webview_text(webview, api().as_ref().ok().and_then(|a| a.webview_get_uri));
                let changed = {
                    let mut last = ctx.state.last_url.lock().unwrap();
                    let changed = !url.is_empty() && *last != url;
                    if changed {
                        *last = url.clone();
                    }
                    changed
                };
                if changed {
                    super::push_page_event("navigation", ctx.id, &url);
                }
                super::push_page_event("load", ctx.id, "finish");
            }
            _ => {}
        }
    }

    /// `load-failed` (webview, evento, uri, GError*, data) → gboolean. Devuelve TRUE: con FALSE
    /// WebKitGTK carga su propia página de error, que es otra carga entera (`start`,
    /// `navigation`, `finish`) justo después del `fail`. Con `page_events` la ventana se queda
    /// como estaba, igual que en macOS, y quien pidió los eventos enseña su propio aviso.
    extern "C" fn on_load_failed(_webview: Widget, _event: i32, _uri: *const std::ffi::c_char, error: *mut c_void, data: *mut c_void) -> i32 {
        // SAFETY: `data` es el PageCtx de open_window; `error` es un GError vivo (o NULL).
        let ctx = unsafe { &*(data as *const PageCtx) };
        #[repr(C)]
        struct GError {
            domain: u32,
            code: i32,
            message: *const std::ffi::c_char,
        }
        let code = if error.is_null() { 0 } else { unsafe { (*(error as *const GError)).code } };
        ctx.state.failed.store(true, Ordering::SeqCst);
        // WEBKIT_NETWORK_ERROR_CANCELLED (302): la canceló una navegación más nueva.
        if code != 302 {
            super::push_page_event("load", ctx.id, "fail");
        }
        1
    }

    extern "C" fn on_page_title(webview: Widget, _pspec: *mut c_void, data: *mut c_void) {
        // SAFETY: `data` es el PageCtx de open_window; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const PageCtx) };
        let title = webview_text(webview, api().as_ref().ok().and_then(|a| a.webview_get_title));
        if !title.is_empty() {
            super::push_page_event("title", ctx.id, &title);
        }
    }

    /// `notify::uri` fuera de una carga: el cambio que la página hace por su cuenta
    /// (`history.pushState`, un `#ancla`). Durante la carga lo cuenta COMMITTED.
    extern "C" fn on_page_uri(webview: Widget, _pspec: *mut c_void, data: *mut c_void) {
        // SAFETY: `data` es el PageCtx de open_window; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const PageCtx) };
        let Ok(a) = api() else { return };
        // SAFETY: webview vivo (estamos en su señal).
        if a.webview_is_loading.is_some_and(|f| unsafe { f(webview) } != 0) {
            return;
        }
        let url = webview_text(webview, a.webview_get_uri);
        let mut last = ctx.state.last_url.lock().unwrap();
        if !url.is_empty() && *last != url {
            *last = url.clone();
            drop(last);
            super::push_page_event("navigation", ctx.id, &url);
        }
    }

    /// M152 — el ctx del puente IPC: el id viaja aquí (sin scan, a diferencia de mac) y
    /// `alive` se re-chequea como en toda closure del hilo gtk.
    struct MsgCtx {
        id: i64,
        alive: Arc<AtomicBool>,
    }

    extern "C" fn on_script_message(_mgr: Widget, jsres: *mut c_void, data: *mut c_void) {
        // SAFETY: `data` es el MsgCtx de open_window; vive hasta el GClosureNotify.
        let ctx = unsafe { &*(data as *const MsgCtx) };
        if !ctx.alive.load(Ordering::SeqCst) {
            return;
        }
        let Ok(api) = api().as_ref() else { return };
        let (Some(get_value), Some(is_string), Some(to_string)) =
            (api.js_result_get_value, api.jsc_is_string, api.jsc_to_string)
        else {
            return; // sin JSC el puente no se registró: inalcanzable, pero jamás panic
        };
        // SAFETY: el loop entrega un WebKitJavascriptResult válido; el string de
        // jsc_value_to_string es g_malloc'd → copiar y g_free (patrón get_filename).
        let owned = unsafe {
            let value = get_value(jsres);
            // Solo strings v1 — SIN la coerción de jsc_value_to_string (divergiría de mac,
            // que descarta con isKindOfClass:NSString).
            if value.is_null() || is_string(value) == 0 {
                return;
            }
            let c = to_string(value);
            if c.is_null() {
                return;
            }
            let s = std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned();
            (api.g_free)(c as *mut c_void);
            s
        };
        // ray-surf #529: con el puente apagado, tampoco los mensajes de control; #551: en modo
        // script, nada que no venga firmado.
        if super::drops_page_message(ctx.id, &owned) {
            return;
        }
        // M328: los mensajes de control del shim (arrastre/zoom) no llegan al programa; GTK no
        // los implementa todavía (borderless sin arrastre, como antes).
        if owned == super::SHIM_DRAG || owned == super::SHIM_ZOOM {
            return;
        }
        super::push_page_message(ctx.id, &owned);
    }

    extern "C" fn drop_msg_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut MsgCtx) });
    }

    // ── ray-surf #550: vistas dentro de una ventana ─────────────────────────────────────────
    // La página de la ventana va dentro de un GtkOverlay y cada vista es un hijo superpuesto.
    // El overlay pregunta dónde va cada hijo (`get-child-position`) en cada reparto de tamaño:
    // ahí se aplican el marco y los anclajes, en el mismo ciclo en que la ventana cambia.

    /// Lo nativo de una vista: su widget (el webview, o una caja con fondo) y el
    /// `alive` de su VENTANA: los hijos mueren con ella (el botón de cerrar la destruye por
    /// debajo), así que toda orden sobre la vista lo re-chequea.
    #[derive(Clone, Debug)]
    pub(super) struct ViewHandles {
        pub widget: usize,
        pub parent_alive: Arc<AtomicBool>,
        /// La apaga `remove_view_async` ANTES de encolar la destrucción: una orden encolada
        /// después (otra fibra) no toca el widget destruido.
        pub alive: Arc<AtomicBool>,
    }

    struct ViewApi {
        overlay_new: Option<unsafe extern "C" fn() -> Widget>,
        overlay_add: Option<unsafe extern "C" fn(Widget, Widget)>,
        overlay_reorder: Option<unsafe extern "C" fn(Widget, Widget, i32)>,
        event_box_new: Option<unsafe extern "C" fn() -> Widget>,
        get_style_context: Option<unsafe extern "C" fn(Widget) -> *mut c_void>,
        add_class: Option<unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char)>,
        override_background: Option<unsafe extern "C" fn(Widget, i32, *const GdkRgba)>,
        allocated_width: Option<unsafe extern "C" fn(Widget) -> i32>,
        allocated_height: Option<unsafe extern "C" fn(Widget) -> i32>,
        queue_resize: Option<unsafe extern "C" fn(Widget)>,
        destroy: Option<unsafe extern "C" fn(Widget)>,
        get_parent: Option<unsafe extern "C" fn(Widget) -> Widget>,
        set_no_show_all: Option<unsafe extern "C" fn(Widget, i32)>,
        grab_focus: Option<unsafe extern "C" fn(Widget)>,
        window_get_focus: Option<unsafe extern "C" fn(Widget) -> Widget>,
        get_toplevel: Option<unsafe extern "C" fn(Widget) -> Widget>,
        show: Option<unsafe extern "C" fn(Widget)>,
        hide: Option<unsafe extern "C" fn(Widget)>,
    }

    fn view_api() -> &'static ViewApi {
        static API: std::sync::OnceLock<ViewApi> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: literal NUL-terminado; la lib ya está cargada por `api()`; dlsym no retiene nada.
            let gtk = unsafe { dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
            let opt = |name: &std::ffi::CStr| -> Option<*mut c_void> {
                if gtk.is_null() {
                    return None;
                }
                let p = unsafe { dlsym(gtk, name.as_ptr()) };
                (!p.is_null()).then_some(p)
            };
            // SAFETY: firmas C documentadas de GTK 3.
            unsafe {
                ViewApi {
                    overlay_new: opt(c"gtk_overlay_new").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> Widget>(p)),
                    overlay_add: opt(c"gtk_overlay_add_overlay").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, Widget)>(p)),
                    overlay_reorder: opt(c"gtk_overlay_reorder_overlay").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, Widget, i32)>(p)),
                    event_box_new: opt(c"gtk_event_box_new").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> Widget>(p)),
                    get_style_context: opt(c"gtk_widget_get_style_context").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> *mut c_void>(p)),
                    add_class: opt(c"gtk_style_context_add_class").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char)>(p)),
                    override_background: opt(c"gtk_widget_override_background_color").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32, *const GdkRgba)>(p)),
                    allocated_width: opt(c"gtk_widget_get_allocated_width").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> i32>(p)),
                    allocated_height: opt(c"gtk_widget_get_allocated_height").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> i32>(p)),
                    queue_resize: opt(c"gtk_widget_queue_resize").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget)>(p)),
                    destroy: opt(c"gtk_widget_destroy").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget)>(p)),
                    get_parent: opt(c"gtk_widget_get_parent").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> Widget>(p)),
                    set_no_show_all: opt(c"gtk_widget_set_no_show_all").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    grab_focus: opt(c"gtk_widget_grab_focus").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget)>(p)),
                    window_get_focus: opt(c"gtk_window_get_focus").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> Widget>(p)),
                    get_toplevel: opt(c"gtk_widget_get_toplevel").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget) -> Widget>(p)),
                    show: opt(c"gtk_widget_show").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget)>(p)),
                    hide: opt(c"gtk_widget_hide").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget)>(p)),
                }
            }
        })
    }

    /// El GtkOverlay de cada ventana, por id (donde se añaden sus vistas).
    fn overlays() -> &'static std::sync::Mutex<std::collections::HashMap<i64, usize>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, usize>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    pub(super) fn forget_overlay(id: i64) {
        overlays().lock().unwrap().remove(&id);
    }

    /// El marco y los anclajes de cada vista, por widget.
    fn layouts() -> &'static std::sync::Mutex<std::collections::HashMap<usize, super::ViewLayout>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, super::ViewLayout>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    /// `get-child-position` (overlay, widget, GdkRectangle*, data) → gboolean: TRUE = el
    /// rectángulo lo ponemos nosotros.
    extern "C" fn on_child_position(overlay: Widget, widget: Widget, rect: *mut GdkRectangle, _data: *mut c_void) -> i32 {
        let va = view_api();
        let (Some(aw), Some(ah)) = (va.allocated_width, va.allocated_height) else { return 0 };
        // SAFETY: overlay vivo (estamos en su señal).
        let (w, h) = unsafe { (aw(overlay) as i64, ah(overlay) as i64) };
        let mut map = layouts().lock().unwrap();
        let Some(l) = map.get_mut(&(widget as usize)) else { return 0 };
        let (x, y, vw, vh) = super::layout_rect(l, w, h);
        if rect.is_null() {
            return 0;
        }
        // SAFETY: `rect` es el GdkRectangle de salida de la señal.
        unsafe {
            *rect = GdkRectangle { x: x as i32, y: y as i32, width: vw as i32, height: vh as i32 };
        }
        1
    }

    extern "C" fn drop_nothing(_data: *mut c_void, _closure: *mut c_void) {}

    /// `destroy` de una vista: su marco deja de existir con ella.
    extern "C" fn on_view_destroy(widget: Widget, data: *mut c_void) {
        // SAFETY: `data` es el `Arc<AtomicBool>` en caja de `add_view`; vive hasta el GClosureNotify.
        let alive = unsafe { &*(data as *const Arc<AtomicBool>) };
        alive.store(false, Ordering::SeqCst);
        layouts().lock().unwrap().remove(&(widget as usize));
        view_pages().lock().unwrap().remove(&(widget as usize));
    }

    extern "C" fn drop_view_alive(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut Arc<AtomicBool>) });
    }

    /// El tamaño contra el que se mide un marco recién pedido. Si el marco cabe en el overlay,
    /// el del overlay: es el espacio de `ui.frame(vista)`, y leer un marco y volver a ponerlo
    /// no lo cambia. Si no cabe (o el overlay aún no tiene tamaño), el de la VENTANA: el
    /// programa lo calculó desde `ui.frame(ventana)`, que con barra de menús es más alta que el
    /// contenido, y la diferencia la absorben los anclajes.
    fn base_for(frame: (i64, i64, i64, i64), overlay: Widget) -> (i64, i64) {
        let va = view_api();
        let (x, y, w, h) = frame;
        if !overlay.is_null()
            && let (Some(aw), Some(ah)) = (va.allocated_width, va.allocated_height)
        {
            // SAFETY: (del llamador) overlay vivo en el hilo gtk.
            let (ow, oh) = unsafe { (aw(overlay) as i64, ah(overlay) as i64) };
            if ow > 1 && oh > 1 && x + w <= ow && y + h <= oh {
                return (ow, oh);
            }
        }
        window_size_of(overlay)
    }

    /// El tamaño de la VENTANA de un widget (el que `ui.frame` da al programa), o `(0, 0)`.
    /// Es contra lo que el programa mide el marco de una vista: con barra de menús el overlay
    /// es más bajo que la ventana, y la diferencia la absorben los anclajes.
    fn window_size_of(widget: Widget) -> (i64, i64) {
        let (Some(toplevel), Some(get_size)) = (view_api().get_toplevel, window_api().get_size) else { return (0, 0) };
        if widget.is_null() {
            return (0, 0);
        }
        // SAFETY: (del llamador) widget vivo en el hilo gtk.
        unsafe {
            let window = toplevel(widget);
            if window.is_null() {
                return (0, 0);
            }
            let (mut w, mut h) = (0i32, 0i32);
            get_size(window, &mut w, &mut h);
            if w > 1 && h > 1 { (w as i64, h as i64) } else { (0, 0) }
        }
    }

    /// Las vistas que llevan página: su widget ES su webview. Para saber si lo que tiene el
    /// teclado en una ventana es la página de una de sus vistas.
    fn view_pages() -> &'static std::sync::Mutex<std::collections::HashSet<usize>> {
        static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<usize>>> = std::sync::OnceLock::new();
        SET.get_or_init(Default::default)
    }

    /// El webview de la vista de `window` que tiene el teclado, si lo tiene una.
    fn focused_view_page(window: usize) -> Option<usize> {
        let get_focus = view_api().window_get_focus?;
        // SAFETY: (del llamador) ventana viva en el hilo gtk.
        let focused = unsafe { get_focus(window as Widget) } as usize;
        (focused != 0 && view_pages().lock().unwrap().contains(&focused)).then_some(focused)
    }

    /// Crea la vista dentro del overlay de la ventana `parent`, encima de las que hubiera.
    pub(super) fn add_view(id: i64, parent: i64, parent_alive: Arc<AtomicBool>, opts: super::ViewOptions) -> Result<ViewHandles, String> {
        let url = std::ffi::CString::new(opts.url.replace('\0', "")).unwrap();
        on_main_sync(move || {
            if !parent_alive.load(Ordering::SeqCst) {
                return Err("ui: not an open window".to_string());
            }
            let api = api().as_ref().map_err(|e| e.clone())?;
            let va = view_api();
            let Some(overlay) = overlays().lock().unwrap().get(&parent).copied() else {
                return Err("ui: this window cannot hold views (this GTK has no GtkOverlay)".to_string());
            };
            let (Some(overlay_add), Some(event_box_new)) = (va.overlay_add, va.event_box_new) else {
                return Err("ui: this window cannot hold views (this GTK has no GtkOverlay)".to_string());
            };
            // SAFETY: hilo gtk; overlay vivo (parent_alive); widgets recién creados.
            unsafe {
                let has_page = !opts.url.is_empty();
                let widget = if has_page {
                    let webview = new_webview(api, id, &parent_alive, &opts.bridge, &opts.user_script, super::parse_rgb(&opts.background), opts.page_events)?;
                    (api.load_uri)(webview, url.as_ptr());
                    webview
                } else {
                    let widget = event_box_new();
                    if widget.is_null() {
                        return Err("ui: could not create the view".to_string());
                    }
                    match super::parse_rgb(&opts.background) {
                        // GTK_STATE_FLAG_NORMAL = 0.
                        Some(rgb) => {
                            if let Some(f) = va.override_background {
                                f(widget, 0, &gdk_rgba(Some(rgb)));
                            }
                        }
                        // La clase `background` es el fondo de ventana del tema, y lo sigue.
                        None => {
                            if let (Some(ctx), Some(add)) = (va.get_style_context, va.add_class) {
                                add(ctx(widget), c"background".as_ptr());
                            }
                        }
                    }
                    widget
                };
                // El tamaño de partida de los anclajes se toma YA si el overlay tiene sitio
                // repartido; si aún no (la ventana se acaba de abrir), en su primer reparto.
                layouts().lock().unwrap().insert(
                    widget as usize,
                    super::ViewLayout { frame: (opts.x, opts.y, opts.width, opts.height), base: base_for((opts.x, opts.y, opts.width, opts.height), overlay as Widget), anchor: opts.anchored() },
                );
                // 5: la vista muere con su ventana (el botón de cerrar la destruye por debajo):
                // su marco sale del mapa ahí, antes de que otro widget reutilice la dirección.
                let alive = Arc::new(AtomicBool::new(true));
                let on_destroy = Box::into_raw(Box::new(alive.clone())) as *mut c_void;
                (api.signal_connect)(widget, c"destroy".as_ptr(), on_view_destroy, on_destroy, drop_view_alive, 0);
                overlay_add(overlay as Widget, widget);
                (api.show_all)(widget);
                if has_page {
                    view_pages().lock().unwrap().insert(widget as usize);
                }
                Ok(ViewHandles { widget: widget as usize, parent_alive, alive })
            }
        })
    }

    /// Las órdenes de una vista, en el hilo gtk.
    pub(super) fn view_command(h: ViewHandles, cmd: super::ViewCmd) {
        on_main(move || {
            if !h.parent_alive.load(Ordering::SeqCst) || !h.alive.load(Ordering::SeqCst) {
                return;
            }
            let va = view_api();
            let widget = h.widget as Widget;
            // SAFETY: hilo gtk; la vista vive mientras su ventana (parent_alive) y no se quitó.
            unsafe {
                match cmd {
                    super::ViewCmd::Frame(x, y, w, hh) => {
                        if let Some(l) = layouts().lock().unwrap().get_mut(&h.widget) {
                            // El marco nuevo se mide desde el tamaño que el overlay tiene ahora.
                            l.frame = (x, y, w, hh);
                            l.base = match va.get_parent {
                                Some(parent) => base_for((x, y, w, hh), parent(widget)),
                                None => (0, 0),
                            };
                        }
                        if let Some(f) = va.queue_resize {
                            f(widget);
                        }
                    }
                    super::ViewCmd::Raise | super::ViewCmd::Lower => {
                        if let (Some(parent), Some(reorder)) = (va.get_parent, va.overlay_reorder) {
                            let overlay = parent(widget);
                            if !overlay.is_null() {
                                // -1 = encima de todos los superpuestos; 0 = debajo de todos (la
                                // página de la ventana es el hijo principal, siempre debajo).
                                reorder(overlay, widget, if matches!(cmd, super::ViewCmd::Raise) { -1 } else { 0 });
                            }
                        }
                    }
                    super::ViewCmd::Visible(on) => {
                        if let Some(f) = if on { va.show } else { va.hide } {
                            f(widget);
                        }
                    }
                    super::ViewCmd::Background(rgb) => {
                        if view_pages().lock().unwrap().contains(&h.widget) {
                            // Con página, el widget es el webview: su color bajo la página.
                            if let Ok(api) = api().as_ref()
                                && let Some(f) = api.webview_set_background_color
                            {
                                f(widget, &gdk_rgba(rgb));
                            }
                        } else {
                            // Sin página: el color pedido o, con NULL, el que le dé el tema (la
                            // clase `background`, que una vista creada con color no llevaba).
                            if let Some(f) = va.override_background {
                                let rgba = rgb.map(|c| gdk_rgba(Some(c)));
                                f(widget, 0, rgba.as_ref().map_or(std::ptr::null(), |c| c as *const GdkRgba));
                            }
                            if rgb.is_none()
                                && let (Some(ctx), Some(add)) = (va.get_style_context, va.add_class)
                            {
                                add(ctx(widget), c"background".as_ptr());
                            }
                        }
                    }
                    super::ViewCmd::Focus => {
                        // Como `focus` de una ventana: primero al frente, luego el teclado.
                        if let (Some(toplevel), Ok(api)) = (va.get_toplevel, api().as_ref())
                            && let Some(present) = api.window_present
                        {
                            let window = toplevel(widget);
                            if !window.is_null() {
                                present(window);
                            }
                        }
                        if let Some(f) = va.grab_focus {
                            f(widget);
                        }
                    }
                }
            }
        });
    }

    /// El marco actual de una vista (con sus anclajes aplicados al tamaño de ahora).
    pub(super) fn view_frame(h: ViewHandles) -> Result<(i64, i64, i64, i64), String> {
        on_main_sync(move || {
            if !h.parent_alive.load(Ordering::SeqCst) || !h.alive.load(Ordering::SeqCst) {
                return Err("ui: not an open view".to_string());
            }
            let va = view_api();
            // SAFETY: hilo gtk; la vista vive mientras su ventana.
            let (w, hh) = unsafe {
                match (va.get_parent, va.allocated_width, va.allocated_height) {
                    (Some(parent), Some(aw), Some(ah)) => {
                        let overlay = parent(h.widget as Widget);
                        if overlay.is_null() { (0, 0) } else { (aw(overlay) as i64, ah(overlay) as i64) }
                    }
                    _ => (0, 0),
                }
            };
            let mut map = layouts().lock().unwrap();
            let l = map.get_mut(&h.widget).ok_or_else(|| "ui: not an open view".to_string())?;
            Ok(super::layout_rect(l, w, hh))
        })
    }

    /// Quita la vista de su ventana.
    pub(super) fn remove_view_async(h: ViewHandles) {
        // Si ya estaba apagada, el widget ya se destruyó (con su ventana) y su `destroy` limpió
        // los mapas: no se tocan, que esa dirección puede ser ya de otra vista.
        if !h.alive.swap(false, Ordering::SeqCst) {
            return;
        }
        on_main(move || {
            if !h.parent_alive.load(Ordering::SeqCst) {
                return; // la ventana se destruyó entre tanto, y la vista con ella
            }
            if let Some(f) = view_api().destroy {
                // SAFETY: hilo gtk; la vista sigue viva (su ventana lo está y nadie más la destruye).
                unsafe { f(h.widget as Widget) };
            }
        });
    }

    /// El WebKitWebView de una ventana o de una vista (ray-surf #550): su content manager (puente
    /// IPC, shim, script de usuario), el fondo, el inspector en desarrollo y, con `page_events`,
    /// las señales de carga. Antes vivía dentro de `open_window`; una vista con página necesita
    /// el mismo. Hilo gtk.
    #[allow(clippy::too_many_arguments)]
    unsafe fn new_webview(
        api: &Api,
        id: i64,
        alive: &Arc<AtomicBool>,
        bridge: &str,
        user_script: &str,
        background: Option<(u8, u8, u8)>,
        page_events: bool,
    ) -> Result<Widget, String> {
        // SAFETY: (del llamador) hilo gtk; firmas C de WebKitGTK sobre objetos recién creados.
        unsafe {
            {
                let webview = if let (
                    Some(ucm_new),
                    Some(webview_with_ucm),
                    Some(register),
                    Some(script_new),
                    Some(add_script),
                    Some(_),
                    Some(_),
                    Some(_),
                ) = (
                    api.ucm_new,
                    api.webview_new_with_ucm,
                    api.ucm_register,
                    api.user_script_new,
                    api.ucm_add_script,
                    api.js_result_get_value,
                    api.jsc_is_string,
                    api.jsc_to_string,
                ) {
                    let ucm = ucm_new();
                    if ucm.is_null() {
                        return Err("ui: could not create the content manager".to_string());
                    }
                    // WEBKIT_USER_CONTENT_INJECT_TOP_FRAME = 1; INJECTION_TIME_START = 0.
                    let shim = std::ffi::CString::new(super::RAY_JS_SHIM).unwrap();
                    let script = script_new(shim.as_ptr(), 1, 0, std::ptr::null(), std::ptr::null());
                    // ray-surf #529: con el puente apagado la página no recibe `window.ray`.
                    if !script.is_null() && bridge.is_empty() {
                        add_script(ucm, script);
                    }
                    // ray-surf #528: el script del programa, tras el shim y antes que los de
                    // la página; un NUL dentro lo deja sin script (no es JavaScript válido).
                    if !user_script.is_empty()
                        && let Ok(user) = std::ffi::CString::new(super::user_script_source(&user_script))
                    {
                        let script = script_new(user.as_ptr(), 1, 0, std::ptr::null(), std::ptr::null());
                        if !script.is_null() {
                            add_script(ucm, script);
                        }
                    }
                    let _ = register(ucm, c"ray".as_ptr());
                    let ctx = Box::into_raw(Box::new(MsgCtx { id, alive: alive.clone() }));
                    (api.signal_connect3)(
                        ucm,
                        c"script-message-received::ray".as_ptr(),
                        on_script_message,
                        ctx as *mut c_void,
                        drop_msg_ctx,
                        0,
                    );
                    webview_with_ucm(ucm)
                } else {
                    (api.webview_new)()
                };
                if webview.is_null() {
                    return Err("ui: could not create the webview".to_string());
                }
                // M327: el fondo del webview hasta que la página pinte (WebKitGTK 2.8+).
                if let (Some(rgb), Some(f)) = (background, api.webview_set_background_color) {
                    f(webview, &gdk_rgba(Some(rgb)));
                }
                // M231: el inspector de WebKitGTK (menú contextual "Inspect Element") solo en dev.
                if super::devtools_enabled()
                    && let (Some(get_settings), Some(set_extras)) = (api.view_get_settings, api.settings_set_dev_extras)
                {
                    let settings = get_settings(webview);
                    if !settings.is_null() {
                        set_extras(settings, 1);
                    }
                }
                // ray-surf #528: la carga de la página, como eventos de la ventana. Un ctx por
                // señal (cada una lo libera con su GClosureNotify); el estado que comparten
                // (¿falló la carga?, la última URL contada) va en un Arc.
                if page_events {
                    let state = Arc::new(PageState::default());
                    let ctx = || Box::into_raw(Box::new(PageCtx { id, state: state.clone() })) as *mut c_void;
                    // SAFETY: mismo símbolo `g_signal_connect_data`; el handler de `load-changed`
                    // recibe (webview, WebKitLoadEvent, data) y el de `load-failed` cinco
                    // argumentos con retorno gboolean: se castean al alias de la llamada, que solo
                    // transporta el puntero.
                    let changed = std::mem::transmute::<extern "C" fn(Widget, i32, *mut c_void), extern "C" fn(Widget, *mut c_void, *mut c_void)>(on_load_changed);
                    let failed = std::mem::transmute::<
                        extern "C" fn(Widget, i32, *const std::ffi::c_char, *mut c_void, *mut c_void) -> i32,
                        extern "C" fn(Widget, *mut c_void, *mut c_void) -> i32,
                    >(on_load_failed);
                    (api.signal_connect3)(webview, c"load-changed".as_ptr(), changed, ctx(), drop_page_ctx, 0);
                    (api.signal_connect_ret)(webview, c"load-failed".as_ptr(), failed, ctx(), drop_page_ctx, 0);
                    (api.signal_connect3)(webview, c"notify::title".as_ptr(), on_page_title, ctx(), drop_page_ctx, 0);
                    (api.signal_connect3)(webview, c"notify::uri".as_ptr(), on_page_uri, ctx(), drop_page_ctx, 0);
                }
                connect_context_menu(api, webview, id);
                Ok(webview)
            }
        }
    }

    pub(super) fn open_window(
        id: i64,
        title: &str,
        url: &str,
        opts: super::WindowOptions,
    ) -> Result<Win, String> {
        let title = std::ffi::CString::new(title.replace('\0', "")).unwrap();
        let url = std::ffi::CString::new(url.replace('\0', "")).unwrap();
        let (width, height) = (opts.width, opts.height);
        let alive = Arc::new(AtomicBool::new(true));
        let alive2 = alive.clone();
        let alive_for_menu = alive.clone();
        let (window, webview) = on_main_sync(move || {
            let api = api().as_ref().map_err(|e| e.clone())?;
            unsafe {
                let window = (api.window_new)(GTK_WINDOW_TOPLEVEL);
                if window.is_null() {
                    return Err("ui: could not create the window".to_string());
                }
                (api.set_title)(window, title.as_ptr());
                (api.set_default_size)(window, width as i32, height as i32);
                // M210: opciones de ventana. GTK no recuerda el frame por sí solo (`autosave` se ignora).
                if !opts.resizable && let Some(f) = api.set_resizable {
                    f(window, 0);
                }
                if (opts.min_width > 0 || opts.min_height > 0) && let Some(f) = api.set_size_request {
                    f(window, opts.min_width as i32, opts.min_height as i32);
                }
                if opts.center && opts.place != "at" && let Some(f) = api.set_position {
                    f(window, 1); // GTK_WIN_POS_CENTER
                }
                // #245: posición explícita antes de mostrar (gtk_window_move sobre una ventana
                // aún no mapeada fija dónde aparece).
                if opts.place == "at" && let Some(f) = window_api().move_to {
                    f(window, opts.x as i32, opts.y as i32);
                }
                // M260: tipo de ventana, siempre encima, ventana dueña.
                let wa = window_api();
                if opts.kind == "panel" {
                    if let Some(f) = wa.set_type_hint { f(window, GDK_WINDOW_TYPE_HINT_UTILITY); }
                    if let Some(f) = wa.set_keep_above { f(window, 1); }
                }
                if opts.kind == "borderless" && let Some(f) = wa.set_decorated {
                    f(window, 0);
                }
                if opts.always_on_top && let Some(f) = wa.set_keep_above {
                    f(window, 1);
                }
                if let (Some(parent), Some(f)) = (super::parent_native(opts.parent), wa.set_transient_for) {
                    f(window, parent as Widget);
                }
                // M152 — puente IPC: webview con user content manager (handler "ray" + el
                // shim window.ray.send inyectado en el MAIN frame al arrancar el documento).
                // Con CUALQUIER símbolo del puente ausente (webkit2gtk < 2.22): webview
                // clásico SIN puente — una feature nueva jamás rompe ui.open en distros
                // viejas (los mensajes simplemente no llegan; documentado).
                register_scheme_once(api); // M227: antes del primer webview
                let webview = new_webview(api, id, &alive2, &opts.bridge, &opts.user_script, super::effective_background(&opts), opts.page_events)?;
                // M148: el hijo de la ventana es un GtkBox vertical — menubar (si hay menús
                // declarados) arriba, webview expandido debajo. GTK posee todo el árbol.
                const ORIENTATION_VERTICAL: i32 = 1;
                let content = (api.box_new)(ORIENTATION_VERTICAL, 0);
                // ray-sublime #508: un panel o una ventana con dueña no llevan la barra.
                if opts.has_menu_bar() && let Some(bar) = build_menubar(api, alive_for_menu.clone(), id) {
                    (api.box_pack_start)(content, bar, 0, 0, 0);
                    live_bars().lock().unwrap().push((content as usize, bar as usize, alive_for_menu.clone(), id));
                }
                // M252: la ventana activa → evento `focused` (notify::is-active: handler de 3
                // args y retorno void, como el puente IPC).
                let focus_ctx = Box::into_raw(Box::new(FocusCtx { id }));
                (api.signal_connect3)(
                    window,
                    c"notify::is-active".as_ptr(),
                    on_is_active,
                    focus_ctx as *mut c_void,
                    drop_focus_ctx,
                    0,
                );
                // ray-surf #550: la página va dentro de un GtkOverlay; las vistas de la ventana
                // son sus hijos superpuestos. Sin GtkOverlay (GTK < 3.2), como antes y sin vistas.
                let va = view_api();
                let body = match va.overlay_new {
                    Some(overlay_new) => {
                        let overlay = overlay_new();
                        (api.container_add)(overlay, webview);
                        // SAFETY: el handler recibe cuatro argumentos con retorno gboolean; se
                        // castea al alias de la llamada, que solo transporta el puntero.
                        let position = std::mem::transmute::<
                            extern "C" fn(Widget, Widget, *mut GdkRectangle, *mut c_void) -> i32,
                            extern "C" fn(Widget, *mut c_void, *mut c_void) -> i32,
                        >(on_child_position);
                        (api.signal_connect_ret)(overlay, c"get-child-position".as_ptr(), position, std::ptr::null_mut(), drop_nothing, 0);
                        overlays().lock().unwrap().insert(id, overlay as usize);
                        overlay
                    }
                    None => webview,
                };
                (api.box_pack_start)(content, body, 1, 1, 0);
                (api.container_add)(window, content);
                // Una ventana sin página (url "") es un contenedor de vistas: su webview no carga
                // nada y no se enseña; se ve el fondo de la ventana.
                if url.as_bytes().is_empty() {
                    if let Some(f) = va.set_no_show_all {
                        f(webview, 1);
                    }
                    // Su `background` es entonces el de la ventana (el webview no se ve).
                    if let (Some(rgb), Some(f)) = (super::effective_background(&opts), va.override_background) {
                        f(window, 0, &gdk_rgba(Some(rgb)));
                    }
                } else {
                    (api.load_uri)(webview, url.as_ptr());
                }
                let delete_ctx = Box::into_raw(Box::new(DestroyCtx { id, alive: alive2.clone() }));
                (api.signal_connect_ret)(
                    window,
                    c"delete-event".as_ptr(),
                    on_delete_event,
                    delete_ctx as *mut c_void,
                    drop_destroy_ctx,
                    0,
                );
                // M441 (rayreq #316): movimientos y redimensionados → evento `frame`.
                let configure_ctx = Box::into_raw(Box::new(FrameCtx { id, alive: alive2.clone(), opened: std::time::Instant::now() }));
                (api.signal_connect_ret)(
                    window,
                    c"configure-event".as_ptr(),
                    on_configure_event,
                    configure_ctx as *mut c_void,
                    drop_frame_ctx,
                    0,
                );
                // ray-webos #542: `window-state-event` → evento `fullscreen`.
                let state_ctx = Box::into_raw(Box::new(DestroyCtx { id, alive: alive2.clone() }));
                (api.signal_connect_ret)(window, c"window-state-event".as_ptr(), on_window_state_event, state_ctx as *mut c_void, drop_destroy_ctx, 0);
                let ctx = Box::into_raw(Box::new(DestroyCtx { id, alive: alive2 }));
                (api.signal_connect)(
                    window,
                    c"destroy".as_ptr(),
                    on_destroy,
                    ctx as *mut c_void,
                    drop_destroy_ctx,
                    0,
                );
                (api.show_all)(window);
                Ok((window as usize, webview as usize))
            }
        })?;
        Ok(Win::Gtk { window, webview, alive })
    }

    /// JS a la página, fire-and-forget (callback nulo), en el hilo del loop. `alive` se
    /// re-chequea DENTRO de la closure: el WM puede destruir la ventana antes de que corra.
    pub(super) fn eval_js(webview: usize, alive: Arc<AtomicBool>, js: &str) {
        let js = std::ffi::CString::new(js.replace('\0', "")).unwrap();
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let Ok(api) = api().as_ref() else { return };
            // SAFETY: webview vivo (alive, y estamos en el hilo del loop); ambas variantes
            // COPIAN el script antes de volver — el CString temporal alcanza.
            unsafe {
                if let Some(eval) = api.evaluate_js {
                    eval(
                        webview as Widget,
                        js.as_ptr(),
                        -1,
                        std::ptr::null(),
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                } else if let Some(run) = api.run_js {
                    run(
                        webview as Widget,
                        js.as_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                }
            }
        });
    }

    /// Destruye la ventana en el hilo del loop, asíncrono (llamable desde un Drop). El handler
    /// de `destroy` apaga `alive`; si el WM ya la destruyó, la closure no toca nada.
    const GDK_WINDOW_TYPE_HINT_UTILITY: i32 = 1;

    /// M260: símbolos OPCIONALES de tipo/geometría de ventana (GTK 3 los trae todos; se resuelven
    /// por dlsym para no romper `ui.open` en una lib recortada).
    struct WindowApi {
        set_type_hint: Option<unsafe extern "C" fn(Widget, i32)>,
        set_decorated: Option<unsafe extern "C" fn(Widget, i32)>,
        set_keep_above: Option<unsafe extern "C" fn(Widget, i32)>,
        set_transient_for: Option<FnWidgetPair>,
        fullscreen: Option<FnWidgetOp>,
        unfullscreen: Option<FnWidgetOp>,
        resize: Option<unsafe extern "C" fn(Widget, i32, i32)>,
        move_to: Option<unsafe extern "C" fn(Widget, i32, i32)>,
        get_size: Option<unsafe extern "C" fn(Widget, *mut i32, *mut i32)>,
        get_position: Option<unsafe extern "C" fn(Widget, *mut i32, *mut i32)>,
        iconify: Option<FnWidgetOp>,
        hide: Option<FnWidgetOp>,
        show: Option<FnWidgetOp>,
        /// `gtk_window_set_focus_on_map`: mostrar una ventana sin darle el teclado.
        set_focus_on_map: Option<unsafe extern "C" fn(Widget, i32)>,
        maximize: Option<FnWidgetOp>,
        screen_default: Option<unsafe extern "C" fn() -> *mut c_void>,
        screen_width: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
        screen_height: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
        /// M371: `request_attention` — la pista de urgencia (el WM resalta la ventana en la barra).
        set_urgency_hint: Option<unsafe extern "C" fn(Widget, i32)>,
        /// M441 (rayreq #316): monitores (GDK 3.22+): display → n, monitor(i), área útil, primario.
        display_default: Option<unsafe extern "C" fn() -> *mut c_void>,
        display_n_monitors: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
        display_get_monitor: Option<unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void>,
        display_primary_monitor: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
        monitor_workarea: Option<unsafe extern "C" fn(*mut c_void, *mut GdkRectangle)>,
        /// M441 (rayreq #312): `gtk-application-prefer-dark-theme` del GtkSettings por defecto
        /// (`g_object_set`/`g_object_get` son variádicas: `(obj, "prop", valor, NULL)`).
        settings_default: Option<unsafe extern "C" fn() -> *mut c_void>,
        object_set_bool: Option<unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, i32, *const c_void)>,
        object_get_bool: Option<unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, *mut i32, *const c_void)>,
    }

    /// M441: `GdkRectangle` (cuatro `gint`).
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct GdkRectangle {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    }
    unsafe impl Send for WindowApi {}
    unsafe impl Sync for WindowApi {}

    fn window_api() -> &'static WindowApi {
        static API: std::sync::OnceLock<WindowApi> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: literal NUL-terminado; la lib ya está cargada por `api()`; dlsym no retiene nada.
            let gtk = unsafe { dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
            let gdk = unsafe { dlopen(c"libgdk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
            let opt = |lib: *mut c_void, name: &std::ffi::CStr| -> Option<*mut c_void> {
                if lib.is_null() { return None; }
                let p = unsafe { dlsym(lib, name.as_ptr()) };
                (!p.is_null()).then_some(p)
            };
            // SAFETY: firmas C documentadas de GTK 3 / GDK 3.
            unsafe {
                WindowApi {
                    set_type_hint: opt(gtk, c"gtk_window_set_type_hint").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    set_decorated: opt(gtk, c"gtk_window_set_decorated").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    set_keep_above: opt(gtk, c"gtk_window_set_keep_above").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    set_transient_for: opt(gtk, c"gtk_window_set_transient_for").map(|p| std::mem::transmute::<*mut c_void, FnWidgetPair>(p)),
                    fullscreen: opt(gtk, c"gtk_window_fullscreen").map(|p| std::mem::transmute::<*mut c_void, FnWidgetOp>(p)),
                    unfullscreen: opt(gtk, c"gtk_window_unfullscreen").map(|p| std::mem::transmute::<*mut c_void, FnWidgetOp>(p)),
                    resize: opt(gtk, c"gtk_window_resize").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32, i32)>(p)),
                    move_to: opt(gtk, c"gtk_window_move").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32, i32)>(p)),
                    get_size: opt(gtk, c"gtk_window_get_size").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *mut i32, *mut i32)>(p)),
                    get_position: opt(gtk, c"gtk_window_get_position").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, *mut i32, *mut i32)>(p)),
                    iconify: opt(gtk, c"gtk_window_iconify").map(|p| std::mem::transmute::<*mut c_void, FnWidgetOp>(p)),
                    hide: opt(gtk, c"gtk_widget_hide").map(|p| std::mem::transmute::<*mut c_void, FnWidgetOp>(p)),
                    show: opt(gtk, c"gtk_widget_show").map(|p| std::mem::transmute::<*mut c_void, FnWidgetOp>(p)),
                    set_focus_on_map: opt(gtk, c"gtk_window_set_focus_on_map").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    maximize: opt(gtk, c"gtk_window_maximize").map(|p| std::mem::transmute::<*mut c_void, FnWidgetOp>(p)),
                    screen_default: opt(gdk, c"gdk_screen_get_default").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(p)),
                    screen_width: opt(gdk, c"gdk_screen_get_width").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32>(p)),
                    screen_height: opt(gdk, c"gdk_screen_get_height").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32>(p)),
                    set_urgency_hint: opt(gtk, c"gtk_window_set_urgency_hint").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Widget, i32)>(p)),
                    display_default: opt(gdk, c"gdk_display_get_default").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(p)),
                    display_n_monitors: opt(gdk, c"gdk_display_get_n_monitors").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32>(p)),
                    display_get_monitor: opt(gdk, c"gdk_display_get_monitor").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void>(p)),
                    display_primary_monitor: opt(gdk, c"gdk_display_get_primary_monitor").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> *mut c_void>(p)),
                    monitor_workarea: opt(gdk, c"gdk_monitor_get_workarea").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *mut GdkRectangle)>(p)),
                    settings_default: opt(gtk, c"gtk_settings_get_default").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(p)),
                    object_set_bool: opt(gtk, c"g_object_set").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, i32, *const c_void)>(p)),
                    object_get_bool: opt(gtk, c"g_object_get").map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, *mut i32, *const c_void)>(p)),
                }
            }
        })
    }

    /// M371: una notificación de escritorio por `notify-send` (libnotify, presente en todos los
    /// escritorios freedesktop; sin dependencia de build). Con `-A default=Open --wait`
    /// (libnotify ≥ 0.7.10) el proceso espera a que el usuario la pulse o la descarte e imprime la
    /// acción: el clic se convierte en `("notification", 0, tag)`. Un `notify-send` viejo que no
    /// conoce `-A` se reintenta sin acciones (sin clic). Todo en un hilo: nunca bloquea al programa.
    pub(super) fn notify(title: String, body: String, tag: String) -> Result<(), String> {
        let probe = std::process::Command::new("notify-send").arg("--version").output();
        if probe.is_err() {
            return Err("ui: notifications need `notify-send` (libnotify) on this desktop".to_string());
        }
        std::thread::Builder::new()
            .name("ray-notify".into())
            .spawn(move || {
                let app = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or_else(|| "ray".into());
                let with_action = std::process::Command::new("notify-send")
                    .args(["--app-name", &app, "-A", "default=Open", "--wait", "--", &title, &body])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output();
                match with_action {
                    Ok(out) if out.status.success() => {
                        if String::from_utf8_lossy(&out.stdout).trim() == "default" {
                            super::push_event("notification", 0, &tag);
                        }
                    }
                    _ => {
                        let _ = std::process::Command::new("notify-send")
                            .args(["--app-name", &app, "--", &title, &body])
                            .stdin(std::process::Stdio::null())
                            .output();
                    }
                }
            })
            .map_err(|e| format!("ui: could not start the notification thread: {e}"))?;
        Ok(())
    }

    /// M371: la pista de urgencia sobre la última ventana abierta (el WM la resalta en la barra
    /// hasta que recibe el foco). Sin ventanas, nada que resaltar: `Ok`.
    pub(super) fn request_attention() -> Result<(), String> {
        let target = {
            let map = super::windows().lock().unwrap();
            // Solo ventanas: las vistas son filas del mismo mapa, con ids más altos.
            map.iter()
                .filter(|(_, st)| !st.closed && matches!(st.win, super::Win::Gtk { .. }))
                .max_by_key(|(id, _)| **id)
                .and_then(|(_, st)| match &st.win {
                    super::Win::Gtk { window, alive, .. } => Some((*window, alive.clone())),
                    _ => None,
                })
        };
        let Some((window, alive)) = target else { return Ok(()) };
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            if let Some(f) = window_api().set_urgency_hint {
                // SAFETY: ventana viva en el hilo del loop; firma C de GTK 3.
                unsafe { f(window as Widget, 1) };
            }
        });
        Ok(())
    }

    /// #245: el marco en el hilo gtk (`gtk_window_get_position` = esquina del marco según el gestor
    /// de ventanas; `gtk_window_get_size` = el área de la ventana sin decoraciones).
    pub(super) fn window_frame(window: usize, alive: Arc<AtomicBool>) -> Result<(i64, i64, i64, i64), String> {
        on_main_sync(move || {
            if !alive.load(Ordering::SeqCst) {
                return Err("ui: not an open window".to_string());
            }
            let wa = window_api();
            let (Some(get_pos), Some(get_size)) = (wa.get_position, wa.get_size) else {
                return Err("ui: frame needs gtk_window_get_position/get_size".to_string());
            };
            let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
            // SAFETY: ventana viva en el hilo del loop; firmas C de GTK 3.
            unsafe {
                get_pos(window as Widget, &mut x, &mut y);
                get_size(window as Widget, &mut w, &mut h);
            }
            Ok((x as i64, y as i64, w as i64, h as i64))
        })
    }

    /// M260: operaciones de geometría/estado en el hilo gtk. `Center` sobre una ventana ya
    /// mapeada se hace a mano (pantalla por defecto − tamaño de la ventana).
    pub(super) fn window_command(window: usize, alive: Arc<AtomicBool>, cmd: super::WindowCmd) {
        use super::WindowCmd as C;
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let wa = window_api();
            let w = window as Widget;
            // SAFETY: ventana viva (alive) en el hilo del loop; firmas C de GTK 3.
            unsafe {
                match cmd {
                    C::Fullscreen(true) => { if let Some(f) = wa.fullscreen { f(w); } }
                    C::Fullscreen(false) => { if let Some(f) = wa.unfullscreen { f(w); } }
                    C::AlwaysOnTop(on) => { if let Some(f) = wa.set_keep_above { f(w, on as i32); } }
                    C::Size(cw, ch) => { if let Some(f) = wa.resize { f(w, cw as i32, ch as i32); } }
                    C::Position(x, y) => { if let Some(f) = wa.move_to { f(w, x as i32, y as i32); } }
                    C::Center => {
                        if let (Some(screen), Some(sw), Some(sh), Some(get_size), Some(move_to)) =
                            (wa.screen_default, wa.screen_width, wa.screen_height, wa.get_size, wa.move_to)
                        {
                            let s = screen();
                            if !s.is_null() {
                                let (mut ww, mut wh) = (0i32, 0i32);
                                get_size(w, &mut ww, &mut wh);
                                move_to(w, ((sw(s) - ww) / 2).max(0), ((sh(s) - wh) / 2).max(0));
                            }
                        }
                    }
                    C::Minimize => { if let Some(f) = wa.iconify { f(w); } }
                    // ray-surf #531.
                    C::Visible(on) => {
                        // Al mostrarla no se queda con el teclado (como `orderFront:` y
                        // `SW_SHOWNA`): quien la enseña decide aparte con `focus`.
                        if on && let Some(f) = wa.set_focus_on_map {
                            f(w, 0);
                        }
                        if let Some(f) = if on { wa.show } else { wa.hide } {
                            f(w);
                        }
                    }
                    C::Maximize => { if let Some(f) = wa.maximize { f(w); } }
                    // M441 (rayreq #312): en GTK 3 la preferencia de tema es de la APLICACIÓN;
                    // una ventana la aplica a todas (documentado).
                    C::Appearance(a) => apply_appearance(a),
                }
            }
        });
    }

    /// M441: el valor inicial de `gtk-application-prefer-dark-theme` (lo que el tema del usuario
    /// pedía), para que `System` lo restaure. −1 = aún no leído.
    static INITIAL_PREFER_DARK: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

    /// M441: `g_object_set(settings, "gtk-application-prefer-dark-theme", …)` en el hilo gtk.
    /// Los menús contextuales y los diálogos GTK lo siguen al instante.
    unsafe fn apply_appearance(a: super::Appearance) {
        let wa = window_api();
        let (Some(settings_default), Some(set), Some(get)) = (wa.settings_default, wa.object_set_bool, wa.object_get_bool) else { return };
        // SAFETY: hilo gtk; GtkSettings por defecto vive toda la sesión; firmas variádicas con NULL final.
        unsafe {
            let settings = settings_default();
            if settings.is_null() {
                return;
            }
            let prop = c"gtk-application-prefer-dark-theme".as_ptr();
            if INITIAL_PREFER_DARK.load(Ordering::SeqCst) < 0 {
                let mut cur: i32 = 0;
                get(settings, prop, &mut cur, std::ptr::null());
                INITIAL_PREFER_DARK.store(if cur != 0 { 1 } else { 0 }, Ordering::SeqCst);
            }
            let want = match a {
                super::Appearance::System => INITIAL_PREFER_DARK.load(Ordering::SeqCst).max(0),
                super::Appearance::Light => 0,
                super::Appearance::Dark => 1,
            };
            set(settings, prop, want, std::ptr::null());
        }
    }

    /// M441: la apariencia de la app = la misma preferencia global.
    pub(super) fn app_appearance(a: super::Appearance) {
        on_main(move || unsafe { apply_appearance(a) });
    }

    /// M441: el ctx de `configure-event`. Un toplevel recibe VARIOS configure-event al mapearse
    /// (la asignación de GTK y después la colocación/reparent del gestor de ventanas), así que
    /// durante una gracia tras `open` solo se actualiza la línea base; después, cada cambio emite.
    struct FrameCtx {
        id: i64,
        alive: Arc<AtomicBool>,
        opened: std::time::Instant,
    }

    /// M441: cuánto dura la colocación inicial del gestor de ventanas (medida con margen).
    const FRAME_PLACEMENT_GRACE: std::time::Duration = std::time::Duration::from_millis(750);

    extern "C" fn drop_frame_ctx(data: *mut c_void, _closure: *mut c_void) {
        // SAFETY: reclamamos el Box exactamente una vez (GTK invoca el notify al destruir).
        drop(unsafe { Box::from_raw(data as *mut FrameCtx) });
    }

    /// `GdkEventWindowState` (GDK 3): el estado nuevo de la ventana de nivel superior.
    #[repr(C)]
    struct GdkEventWindowState {
        kind: i32,
        window: *mut c_void,
        send_event: i8,
        changed_mask: u32,
        new_window_state: u32,
    }
    /// `GDK_WINDOW_STATE_FULLSCREEN`.
    const GDK_WINDOW_STATE_FULLSCREEN: u32 = 1 << 4;

    /// ray-webos #542: `window-state-event` → ("fullscreen", id, "true"/"false") cuando cambia
    /// ese bit, lo pida `set_fullscreen` o el gestor de ventanas.
    extern "C" fn on_window_state_event(_w: Widget, event: *mut c_void, data: *mut c_void) -> i32 {
        // SAFETY: `data` es el DestroyCtx propio de esta señal; vive hasta su GClosureNotify.
        let ctx = unsafe { &*(data as *const DestroyCtx) };
        if event.is_null() || !ctx.alive.load(Ordering::SeqCst) {
            return 0;
        }
        // SAFETY: la señal `window-state-event` entrega un GdkEventWindowState válido.
        let ev = unsafe { &*(event as *const GdkEventWindowState) };
        if ev.changed_mask & GDK_WINDOW_STATE_FULLSCREEN != 0 {
            super::note_fullscreen(ctx.id, ev.new_window_state & GDK_WINDOW_STATE_FULLSCREEN != 0);
        }
        0 // propagar
    }

    /// M441 (rayreq #316): `configure-event` de la ventana → ("frame", id, "x,y,w,h"). GTK lo
    /// emite en cada paso del arrastre; `push_event` funde los `frame` consecutivos de la misma
    /// ventana, así que la app lee el último. El del mapeo inicial solo fija la línea base.
    extern "C" fn on_configure_event(w: Widget, _event: *mut c_void, data: *mut c_void) -> i32 {
        // SAFETY: `data` es el FrameCtx propio de esta señal; vive hasta su GClosureNotify.
        let ctx = unsafe { &*(data as *const FrameCtx) };
        if !ctx.alive.load(Ordering::SeqCst) {
            return 0;
        }
        let wa = window_api();
        if let (Some(get_pos), Some(get_size)) = (wa.get_position, wa.get_size) {
            let (mut x, mut y, mut cw, mut ch) = (0i32, 0i32, 0i32, 0i32);
            // SAFETY: ventana viva en el hilo del loop; firmas C de GTK 3.
            unsafe {
                get_pos(w, &mut x, &mut y);
                get_size(w, &mut cw, &mut ch);
            }
            let frame = (x as i64, y as i64, cw as i64, ch as i64);
            if ctx.opened.elapsed() < FRAME_PLACEMENT_GRACE {
                super::prime_frame(ctx.id, frame);
            } else {
                super::push_frame_event(ctx.id, frame);
            }
        }
        0 // propagar: GTK sigue con su layout
    }

    /// M441 (rayreq #316): el área útil de cada monitor (GDK 3.22+), el primario primero; sin esa
    /// API, la pantalla por defecto entera como única entrada.
    pub(super) fn screens() -> Result<Vec<(i64, i64, i64, i64)>, String> {
        on_main_sync(move || {
            let wa = window_api();
            // SAFETY: hilo gtk; punteros de GDK vivos durante la sesión; firmas C de GDK 3.
            unsafe {
                if let (Some(display_default), Some(n_of), Some(monitor_at), Some(workarea)) =
                    (wa.display_default, wa.display_n_monitors, wa.display_get_monitor, wa.monitor_workarea)
                {
                    let d = display_default();
                    if !d.is_null() {
                        let primary = wa.display_primary_monitor.map(|f| f(d)).unwrap_or(std::ptr::null_mut());
                        let n = n_of(d);
                        let mut out = Vec::with_capacity(n.max(0) as usize);
                        for i in 0..n {
                            let m = monitor_at(d, i);
                            if m.is_null() {
                                continue;
                            }
                            let mut r = GdkRectangle::default();
                            workarea(m, &mut r);
                            let entry = (r.x as i64, r.y as i64, r.width as i64, r.height as i64);
                            if m == primary { out.insert(0, entry) } else { out.push(entry) }
                        }
                        if !out.is_empty() {
                            return Ok(out);
                        }
                    }
                }
                if let (Some(screen), Some(sw), Some(sh)) = (wa.screen_default, wa.screen_width, wa.screen_height) {
                    let s = screen();
                    if !s.is_null() {
                        return Ok(vec![(0, 0, sw(s) as i64, sh(s) as i64)]);
                    }
                }
            }
            Err("ui: screens needs GDK 3.22+ (gdk_monitor_get_workarea)".to_string())
        })
    }

    /// M257: `gtk_window_set_title` en el hilo gtk.
    // ── ray-sublime #436: archivos soltados sobre la ventana ────────────────────────────────
    //
    // WebKitGTK es el destino del arrastre y entrega la suelta a la página sin la ruta. En las
    // ventanas que lo pidieron (`accept_drops`) se conecta `drag-drop` ANTES que el manejador
    // de WebKit: si el arrastre trae `text/uri-list`, se corta la emisión (la página no ve la
    // suelta), se piden los datos con `gtk_drag_get_data` y, cuando llegan por
    // `drag-data-received`, se emite el evento `drop`. Los `drag-data-received` que el propio
    // WebKit provoca mientras el arrastre pasa por encima no son nuestros y se dejan pasar.

    struct DropApi {
        atom_intern: unsafe extern "C" fn(*const std::ffi::c_char, i32) -> *mut c_void,
        list_targets: unsafe extern "C" fn(*mut c_void) -> *mut GList,
        get_data: unsafe extern "C" fn(Widget, *mut c_void, *mut c_void, u32),
        finish: unsafe extern "C" fn(*mut c_void, i32, i32, u32),
        get_uris: unsafe extern "C" fn(*mut c_void) -> *mut *mut std::ffi::c_char,
        get_target: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        filename_from_uri: unsafe extern "C" fn(*const std::ffi::c_char, *mut *mut std::ffi::c_char, *mut *mut c_void) -> *mut std::ffi::c_char,
        strfreev: unsafe extern "C" fn(*mut *mut std::ffi::c_char),
        free: unsafe extern "C" fn(*mut c_void),
        stop_emission: unsafe extern "C" fn(Widget, *const std::ffi::c_char),
        connect: *mut c_void,
    }
    // SAFETY: punteros a funciones de librerías cargadas para toda la vida del proceso.
    unsafe impl Send for DropApi {}
    unsafe impl Sync for DropApi {}

    #[repr(C)]
    struct GList {
        data: *mut c_void,
        next: *mut GList,
        prev: *mut GList,
    }

    fn drop_api() -> Option<&'static DropApi> {
        static API: std::sync::OnceLock<Option<DropApi>> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: dlopen de la misma libgtk que ya usa el backend (sus dependencias traen
            // gdk, glib y gobject); cada símbolo se castea a su firma C documentada.
            unsafe {
                let gtk = dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW);
                if gtk.is_null() {
                    return None;
                }
                let get = |name: &std::ffi::CStr| -> Option<*mut c_void> {
                    let p = dlsym(gtk, name.as_ptr());
                    (!p.is_null()).then_some(p)
                };
                Some(DropApi {
                    atom_intern: std::mem::transmute::<*mut c_void, _>(get(c"gdk_atom_intern")?),
                    list_targets: std::mem::transmute::<*mut c_void, _>(get(c"gdk_drag_context_list_targets")?),
                    get_data: std::mem::transmute::<*mut c_void, _>(get(c"gtk_drag_get_data")?),
                    finish: std::mem::transmute::<*mut c_void, _>(get(c"gtk_drag_finish")?),
                    get_uris: std::mem::transmute::<*mut c_void, _>(get(c"gtk_selection_data_get_uris")?),
                    get_target: std::mem::transmute::<*mut c_void, _>(get(c"gtk_selection_data_get_target")?),
                    filename_from_uri: std::mem::transmute::<*mut c_void, _>(get(c"g_filename_from_uri")?),
                    strfreev: std::mem::transmute::<*mut c_void, _>(get(c"g_strfreev")?),
                    free: std::mem::transmute::<*mut c_void, _>(get(c"g_free")?),
                    stop_emission: std::mem::transmute::<*mut c_void, _>(get(c"g_signal_stop_emission_by_name")?),
                    connect: get(c"g_signal_connect_data")?,
                })
            }
        })
        .as_ref()
    }

    /// Por ventana: ¿acepta sueltas?, y el punto de la suelta cuyos datos se están esperando.
    #[derive(Default)]
    struct DropState {
        on: bool,
        connected: bool,
        awaiting: Option<(i32, i32)>,
    }
    fn drop_states() -> &'static std::sync::Mutex<std::collections::HashMap<i64, DropState>> {
        static S: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i64, DropState>>> = std::sync::OnceLock::new();
        S.get_or_init(Default::default)
    }

    extern "C" fn on_drag_drop(widget: Widget, context: *mut c_void, x: i32, y: i32, time: u32, user: *mut c_void) -> i32 {
        let id = user as usize as i64;
        let Some(api) = drop_api() else { return 0 };
        if !drop_states().lock().unwrap().get(&id).is_some_and(|s| s.on) {
            return 0; // esta ventana no lo pidió: la suelta es de WebKit
        }
        // SAFETY: `context` es el GdkDragContext vivo de esta señal; la lista es suya.
        unsafe {
            let uri_list = (api.atom_intern)(c"text/uri-list".as_ptr(), 0);
            let mut node = (api.list_targets)(context);
            let mut has_files = false;
            while !node.is_null() {
                if (*node).data == uri_list {
                    has_files = true;
                    break;
                }
                node = (*node).next;
            }
            if !has_files {
                return 0; // texto, un enlace…: lo gestiona la página
            }
            if let Some(state) = drop_states().lock().unwrap().get_mut(&id) {
                state.awaiting = Some((x, y));
            }
            (api.stop_emission)(widget, c"drag-drop".as_ptr());
            (api.get_data)(widget, context, uri_list, time);
        }
        1
    }

    #[allow(clippy::too_many_arguments)]
    extern "C" fn on_drag_data(widget: Widget, context: *mut c_void, _x: i32, _y: i32, data: *mut c_void, _info: u32, time: u32, user: *mut c_void) {
        let id = user as usize as i64;
        let Some(api) = drop_api() else { return };
        // Solo la respuesta a NUESTRA petición (text/uri-list) cierra la suelta: WebKit pide
        // otros formatos al pasar por encima y una de esas respuestas puede llegar después.
        // SAFETY: `data` es el GtkSelectionData de esta señal.
        if unsafe { (api.get_target)(data) != (api.atom_intern)(c"text/uri-list".as_ptr(), 0) } {
            return;
        }
        let Some((x, y)) = drop_states().lock().unwrap().get_mut(&id).and_then(|s| s.awaiting.take()) else {
            return; // datos que pidió WebKit al pasar por encima: no es nuestra suelta
        };
        // SAFETY: `data` es el GtkSelectionData de esta señal; las cadenas que devuelve glib se
        // liberan con sus funciones.
        unsafe {
            (api.stop_emission)(widget, c"drag-data-received".as_ptr());
            let mut paths: Vec<String> = Vec::new();
            let uris = (api.get_uris)(data);
            if !uris.is_null() {
                let mut at = uris;
                while !(*at).is_null() {
                    let path = (api.filename_from_uri)(*at, std::ptr::null_mut(), std::ptr::null_mut());
                    if !path.is_null() {
                        paths.push(std::ffi::CStr::from_ptr(path).to_string_lossy().into_owned());
                        (api.free)(path as *mut c_void);
                    }
                    at = at.add(1);
                }
                (api.strfreev)(uris);
            }
            (api.finish)(context, (!paths.is_empty()) as i32, 0, time);
            if !paths.is_empty() {
                super::push_event("drop", id, &format!("{x},{y}\n{}", paths.join("\n")));
            }
        }
    }

    pub(super) fn accept_drops(id: i64, webview: usize, alive: Arc<AtomicBool>, on: bool) -> Result<(), String> {
        let Some(api) = drop_api() else {
            return Err("ui: accept_drops needs GTK 3 drag and drop, which this system does not provide".to_string());
        };
        let connect_now = {
            let mut states = drop_states().lock().unwrap();
            let state = states.entry(id).or_default();
            state.on = on;
            let was_connected = state.connected;
            state.connected = was_connected || on;
            on && !was_connected
        };
        if !connect_now {
            return Ok(());
        }
        on_main_sync(move || {
            if !alive.load(Ordering::SeqCst) {
                return Err("ui: not an open window".to_string());
            }
            type ConnectDrop = unsafe extern "C" fn(Widget, *const std::ffi::c_char, extern "C" fn(Widget, *mut c_void, i32, i32, u32, *mut c_void) -> i32, *mut c_void, *mut c_void, i32) -> u64;
            type ConnectData = unsafe extern "C" fn(Widget, *const std::ffi::c_char, extern "C" fn(Widget, *mut c_void, i32, i32, *mut c_void, u32, u32, *mut c_void), *mut c_void, *mut c_void, i32) -> u64;
            // SAFETY: webview vivo (alive) en el hilo del loop; `g_signal_connect_data` con la
            // firma de cada señal; el dato de usuario es el id de la ventana (sin memoria propia).
            unsafe {
                let connect_drop: ConnectDrop = std::mem::transmute(api.connect);
                let connect_data: ConnectData = std::mem::transmute(api.connect);
                connect_drop(webview as Widget, c"drag-drop".as_ptr(), on_drag_drop, id as usize as *mut c_void, std::ptr::null_mut(), 0);
                connect_data(webview as Widget, c"drag-data-received".as_ptr(), on_drag_data, id as usize as *mut c_void, std::ptr::null_mut(), 0);
            }
            Ok(())
        })
    }

    pub(super) fn set_title_async(window: usize, alive: Arc<AtomicBool>, title: &str) {
        let title = std::ffi::CString::new(title.replace('\0', "")).unwrap();
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let Ok(api) = api().as_ref() else { return };
            // SAFETY: ventana viva (alive) en el hilo del loop; GTK copia el título.
            unsafe { (api.set_title)(window as Widget, title.as_ptr()) };
        });
    }

    pub(super) fn close_window_async(window: usize, alive: Arc<AtomicBool>) {
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let Ok(api) = api().as_ref() else { return };
            // SAFETY: ventana viva y estamos en el hilo del loop; destroy dispara el handler.
            unsafe { (api.destroy)(window as Widget) };
        });
    }

    /// M229: `gtk_window_present` — desminimiza, sube y da el foco (el WM puede solo parpadear).
    /// M235: portapapeles por `dlsym` (GtkClipboard del átomo CLIPBOARD), en el hilo del loop
    /// de GTK (`ensure_app` lo arranca; sin display devuelve su error).
    struct ClipApi {
        get: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        atom: unsafe extern "C" fn(*const std::ffi::c_char, i32) -> *mut c_void,
        set_text: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, i32),
        store: unsafe extern "C" fn(*mut c_void),
        wait_text: unsafe extern "C" fn(*mut c_void) -> *mut std::ffi::c_char,
        free: unsafe extern "C" fn(*mut c_void),
    }
    unsafe impl Send for ClipApi {}
    unsafe impl Sync for ClipApi {}

    fn clip_api() -> &'static Result<ClipApi, String> {
        static API: std::sync::OnceLock<Result<ClipApi, String>> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: literal NUL-terminado; el handle de gtk ya está cargado (ensure_app) y dlopen
            // solo incrementa su cuenta.
            let gtk = unsafe { dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
            if gtk.is_null() {
                return Err("ui: libgtk-3 not found".to_string());
            }
            // SAFETY: los punteros vienen de dlsym con las firmas C documentadas de GTK 3/GDK/GLib.
            unsafe {
                Ok(ClipApi {
                    get: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> *mut c_void>(sym(gtk, c"gtk_clipboard_get")?),
                    atom: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const std::ffi::c_char, i32) -> *mut c_void>(sym(gtk, c"gdk_atom_intern")?),
                    set_text: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, i32)>(sym(gtk, c"gtk_clipboard_set_text")?),
                    store: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(sym(gtk, c"gtk_clipboard_store")?),
                    wait_text: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> *mut std::ffi::c_char>(sym(gtk, c"gtk_clipboard_wait_for_text")?),
                    free: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(sym(gtk, c"g_free")?),
                })
            }
        })
    }

    fn clipboard_handle(api: &ClipApi) -> Result<*mut c_void, String> {
        // SAFETY: literal NUL-terminado; GTK devuelve un singleton que no se libera.
        let cb = unsafe { (api.get)((api.atom)(c"CLIPBOARD".as_ptr(), 0)) };
        if cb.is_null() { Err("ui: clipboard unavailable (no display)".to_string()) } else { Ok(cb) }
    }

    pub(super) fn clipboard_write(text: &str) -> Result<(), String> {
        super::ensure_app()?;
        let text = std::ffi::CString::new(text).map_err(|_| "ui: clipboard text with NUL".to_string())?;
        on_main_sync(move || {
            let api = clip_api().as_ref().map_err(|e| e.clone())?;
            let cb = clipboard_handle(api)?;
            // SAFETY: cb es el singleton; text vive hasta después de la llamada (GTK copia).
            unsafe {
                (api.set_text)(cb, text.as_ptr(), -1);
                (api.store)(cb);
            }
            Ok(())
        })
    }

    pub(super) fn clipboard_read() -> Result<String, String> {
        super::ensure_app()?;
        on_main_sync(move || {
            let api = clip_api().as_ref().map_err(|e| e.clone())?;
            let cb = clipboard_handle(api)?;
            // SAFETY: wait_for_text devuelve un buffer propio (o NULL) que se libera con g_free.
            unsafe {
                let p = (api.wait_text)(cb);
                if p.is_null() {
                    return Ok(String::new());
                }
                let s = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
                (api.free)(p as *mut c_void);
                Ok(s)
            }
        })
    }

    /// `webview` = la página de la ventana, o 0 si no tiene: tras venir al frente, el teclado
    /// es suyo (ray-surf #550: lo tenía una vista).
    pub(super) fn focus_window_async(window: usize, webview: usize, alive: Arc<AtomicBool>) {
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let Ok(api) = api().as_ref() else { return };
            if let Some(present) = api.window_present {
                // SAFETY: ventana viva, hilo del loop.
                unsafe { present(window as Widget) };
            }
            if webview != 0 && let Some(grab) = view_api().grab_focus {
                // SAFETY: la bandera de vida de la ventana cubre a su webview.
                unsafe { grab(webview as Widget) };
            }
        });
    }
}

// ── ray-webos #527: `RAY_UI_BACKEND=http` — las páginas de `ray://app` por HTTP, para probarlas
// con un navegador de verdad (uno headless en CI). Es el backend headless (las ventanas son filas
// en memoria) más un servidor en 127.0.0.1 que sirve lo mismo que el esquema `ray://app` e
// inyecta el shim con otro transporte: `window.ray.send` es un POST y lo que el programa manda
// a la página (`eval_js`, `reply`) baja por un flujo de eventos. El bucle del programa no cambia.
// Solo std: un hilo por conexión, `Connection: close`. Es una herramienta de pruebas, no un
// servidor: escucha solo en loopback, exige el `Host` de loopback y un token por proceso. ──
mod page_server {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{mpsc, Mutex, OnceLock};

    /// Cuántos `eval_js` se guardan para una página que aún no ha conectado su flujo.
    const MAX_PENDING: usize = 256;
    /// Tope del cuerpo de un `window.ray.send`.
    const MAX_BODY: usize = 16 * 1024 * 1024;

    pub(super) fn enabled() -> bool {
        matches!(std::env::var("RAY_UI_BACKEND").as_deref(), Ok("http"))
    }

    #[derive(Default)]
    struct Page {
        /// La URL con la que se abrió la ventana (`ray://app/…`).
        url: String,
        /// Lo que el programa mandó antes de que la página conectara.
        pending: Vec<String>,
        /// Un emisor por pestaña del navegador conectada a esta ventana.
        clients: Vec<mpsc::Sender<String>>,
    }

    fn pages() -> &'static Mutex<HashMap<i64, Page>> {
        static PAGES: OnceLock<Mutex<HashMap<i64, Page>>> = OnceLock::new();
        PAGES.get_or_init(Default::default)
    }

    /// Un token por proceso: otra web abierta en el mismo navegador puede mandar un POST a
    /// loopback, pero no leer nuestra página para aprenderlo.
    fn token() -> &'static str {
        static TOKEN: OnceLock<String> = OnceLock::new();
        TOKEN.get_or_init(super::random_key)
    }

    /// Arranca el servidor la primera vez; el puerto sale de `RAY_UI_HTTP_PORT` (0 o sin
    /// variable = uno libre) y se anuncia por stderr.
    fn start() -> Result<u16, String> {
        static PORT: OnceLock<Result<u16, String>> = OnceLock::new();
        PORT.get_or_init(|| {
            let wanted = match std::env::var("RAY_UI_HTTP_PORT") {
                Ok(v) if !v.is_empty() => v.parse::<u16>().map_err(|_| format!("ui: RAY_UI_HTTP_PORT expects a port number, not '{v}'"))?,
                _ => 0,
            };
            let listener = TcpListener::bind(("127.0.0.1", wanted)).map_err(|e| format!("ui: could not serve the pages on 127.0.0.1:{wanted}: {e}"))?;
            let port = listener.local_addr().map_err(|e| format!("ui: could not serve the pages: {e}"))?.port();
            eprintln!("[ui] serving http://127.0.0.1:{port}/");
            std::thread::Builder::new()
                .name("ray-ui-http".into())
                .spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let _ = std::thread::Builder::new().name("ray-ui-http-conn".into()).spawn(move || {
                            let _ = handle(stream);
                        });
                    }
                })
                .map_err(|e| format!("ui: could not serve the pages: {e}"))?;
            Ok(port)
        })
        .clone()
    }

    /// Una ventana se abre: queda registrada con su URL (y el servidor, en marcha).
    pub(super) fn open(id: i64, url: &str) -> Result<(), String> {
        start()?;
        pages().lock().unwrap().insert(id, Page { url: url.to_string(), ..Default::default() });
        Ok(())
    }

    /// Una ventana se cierra: sus flujos terminan (se sueltan los emisores).
    pub(super) fn close(id: i64) {
        pages().lock().unwrap().remove(&id);
    }

    /// `eval_js` / `reply` del programa → la página de esa ventana.
    pub(super) fn eval(id: i64, js: &str) {
        let mut map = pages().lock().unwrap();
        let Some(page) = map.get_mut(&id) else { return };
        page.clients.retain(|c| c.send(js.to_string()).is_ok());
        if page.clients.is_empty() && page.pending.len() < MAX_PENDING {
            page.pending.push(js.to_string());
        }
    }

    /// La ventana a la que pertenece la página servida en `path`: la que se abrió con esa ruta
    /// (la más nueva) o, si ninguna, la primera abierta. 0 = no hay ventanas.
    fn window_for(path: &str, query: &str) -> i64 {
        let map = pages().lock().unwrap();
        let wanted = super::scheme::path_of(&format!("ray://app{path}")).and_then(Result::ok);
        let mut ids: Vec<i64> = map.keys().copied().collect();
        ids.sort_unstable();
        // La consulta con la que se abrió la ventana (sin el fragmento, que el navegador no manda).
        let query_of = |url: &str| url.split('#').next().unwrap_or("").split_once('?').map_or(String::new(), |(_, q)| q.to_string());
        let same_path = |id: &&i64| wanted.is_some() && super::scheme::path_of(&map[*id].url).and_then(Result::ok) == wanted;
        ids.iter()
            .rev()
            // Dos ventanas sobre la misma página con distinta consulta: la de esa consulta.
            .find(|id| same_path(id) && query_of(&map[*id].url) == query)
            .or_else(|| ids.iter().rev().find(same_path))
            .or(ids.first())
            .copied()
            .unwrap_or(0)
    }

    /// Texto → literal de cadena JSON (lo que viaja en una línea `data:` del flujo).
    fn json_string(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    /// El shim de esta ventana: el transporte por HTTP (un `webkit.messageHandlers.ray` de
    /// pega, con los envíos en fila para que lleguen en orden, y el flujo que trae lo que el
    /// programa evalúa) y, detrás, el shim de siempre.
    fn shim(window: i64) -> String {
        // El script de usuario de la ventana, detrás del shim, como en un backend real. `</script`
        // dentro del script cerraría la etiqueta: se parte.
        let (_, user_script) = super::page_setup(window);
        let user = if user_script.is_empty() { String::new() } else { format!("<script>{}</script>", super::user_script_source(&user_script).replace("</script", "<\\/script")) };
        // ray-surf #529: una ventana con el puente apagado no recibe `window.ray`.
        if !super::injects_shim(window) {
            return user;
        }
        let bridge = format!(
            "<script>(function(){{var W={window},T=\"{token}\",chain=Promise.resolve();window.webkit=window.webkit||{{}};window.webkit.messageHandlers=window.webkit.messageHandlers||{{}};window.webkit.messageHandlers.ray={{postMessage:function(s){{chain=chain.then(function(){{return fetch(\"/__ray/send?w=\"+W+\"&t=\"+T,{{method:\"POST\",body:String(s)}})}}).catch(function(){{}})}}}};var es=new EventSource(\"/__ray/events?w=\"+W+\"&t=\"+T);es.onmessage=function(e){{try{{(0,eval)(JSON.parse(e.data))}}catch(err){{console.error(err)}}}}}})();{shim}window.ray.backend=\"http\";</script>",
            token = token(),
            shim = super::RAY_JS_SHIM,
        );
        bridge + &user
    }

    /// Dónde va el shim en un documento HTML: tras `<head…>`, o tras `<html…>`, o tras el
    /// doctype; si no hay ninguno, al principio. Nunca antes del doctype (modo quirks).
    fn inject(html: &[u8], shim: &str) -> Vec<u8> {
        let probe: Vec<u8> = html.iter().take(8192).map(u8::to_ascii_lowercase).collect();
        // La etiqueta entera: `<head>` o `<head …>`, no `<header>`.
        let after = |tag: &[u8]| -> Option<usize> {
            let at = (0..probe.len().saturating_sub(tag.len())).find(|&i| {
                probe[i..].starts_with(tag) && (probe[i + tag.len()] == b'>' || probe[i + tag.len()].is_ascii_whitespace())
            })?;
            probe[at..].iter().position(|b| *b == b'>').map(|end| at + end + 1)
        };
        let at = after(b"<head").or_else(|| after(b"<html")).or_else(|| after(b"<!doctype")).unwrap_or(0);
        let mut out = Vec::with_capacity(html.len() + shim.len());
        out.extend_from_slice(&html[..at]);
        out.extend_from_slice(shim.as_bytes());
        out.extend_from_slice(&html[at..]);
        out
    }

    fn reason(status: u16) -> &'static str {
        match status {
            200 => "OK",
            204 => "No Content",
            206 => "Partial Content",
            302 => "Found",
            304 => "Not Modified",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            413 => "Payload Too Large",
            416 => "Range Not Satisfiable",
            _ => "Error",
        }
    }

    fn respond(stream: &mut TcpStream, status: u16, headers: &[(String, String)], body: &[u8]) -> std::io::Result<()> {
        let mut head = format!("HTTP/1.1 {status} {}\r\nConnection: close\r\n", reason(status));
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(body)?;
        stream.flush()
    }

    fn plain(stream: &mut TcpStream, status: u16, text: &str) -> std::io::Result<()> {
        respond(
            stream,
            status,
            &[("Content-Type".into(), "text/plain; charset=utf-8".into()), ("Content-Length".into(), text.len().to_string())],
            text.as_bytes(),
        )
    }

    /// El cuerpo entero de una respuesta del esquema (archivo o memoria).
    fn read_body(body: &super::scheme::Body) -> std::io::Result<Vec<u8>> {
        match body {
            super::scheme::Body::Empty => Ok(Vec::new()),
            super::scheme::Body::Bytes(b, start, len) => Ok(b[*start as usize..(*start + *len) as usize].to_vec()),
            super::scheme::Body::File { path, start, len } => {
                let mut out = Vec::with_capacity(*len as usize);
                let mut offset = 0u64;
                while offset < *len {
                    let chunk = super::scheme::read_chunk(path, *start, *len, offset)?;
                    if chunk.is_empty() {
                        break;
                    }
                    offset += chunk.len() as u64;
                    out.extend_from_slice(&chunk);
                }
                Ok(out)
            }
        }
    }

    fn handle(stream: TcpStream) -> std::io::Result<()> {
        stream.set_read_timeout(Some(std::time::Duration::from_secs(15)))?;
        let mut stream_out = stream.try_clone()?;
        // Cabeceras acotadas; el cuerpo se lee aparte, con su propio tope.
        let mut reader = BufReader::new(stream.take(64 * 1024));
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let mut parts = line.split_whitespace();
        let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
            return plain(&mut stream_out, 400, "bad request");
        };
        let (method, target) = (method.to_string(), target.to_string());
        let mut headers: HashMap<String, String> = HashMap::new();
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h)? == 0 || h.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        // Solo loopback por nombre: un dominio ajeno que resuelva a 127.0.0.1 no entra.
        let host = headers.get("host").map(String::as_str).unwrap_or("");
        let host_name = host.rsplit_once(':').map_or(host, |(h, _)| h);
        if !matches!(host_name, "127.0.0.1" | "localhost" | "[::1]") {
            return plain(&mut stream_out, 403, "forbidden");
        }
        let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
        let param = |name: &str| query.split('&').find_map(|p| p.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v.to_string()));
        if let Some(op) = path.strip_prefix("/__ray/") {
            let window = param("w").and_then(|w| w.parse::<i64>().ok()).unwrap_or(0);
            if param("t").as_deref() != Some(token()) {
                return plain(&mut stream_out, 403, "forbidden");
            }
            return match (method.as_str(), op) {
                ("POST", "send") => {
                    let len = headers.get("content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                    if len > MAX_BODY {
                        return plain(&mut stream_out, 413, "message too large");
                    }
                    let mut body = vec![0u8; len];
                    reader.get_mut().set_limit(len as u64 + 1);
                    reader.read_exact(&mut body)?;
                    let text = String::from_utf8_lossy(&body);
                    // Solo de una ventana abierta: una pestaña que sobrevivió a su ventana no habla.
                    if !pages().lock().unwrap().contains_key(&window) {
                        return plain(&mut stream_out, 404, "no such window");
                    }
                    // Los mensajes de control del shim (arrastre, zoom) no son del programa.
                    if text != super::SHIM_DRAG && text != super::SHIM_ZOOM {
                        super::push_page_message(window, &text);
                    }
                    respond(&mut stream_out, 204, &[], &[])
                }
                ("GET", "events") => events(stream_out, window),
                _ => plain(&mut stream_out, 404, "not found"),
            };
        }
        // La raíz lleva a la página de la primera ventana abierta.
        if path == "/" {
            let first = {
                let map = pages().lock().unwrap();
                map.keys().min().and_then(|id| map[id].url.strip_prefix("ray://app").map(str::to_string))
            };
            // Solo si la ruta es otra: `ray://app/#/home` o `ray://app/?tab=1` son la propia raíz
            // (el navegador no manda el fragmento, y la redirección no acabaría nunca).
            if let Some(location) = first.filter(|l| !matches!(l.split(['?', '#']).next().unwrap_or(""), "" | "/")) {
                return respond(&mut stream_out, 302, &[("Location".into(), location), ("Content-Length".into(), "0".into())], &[]);
            }
        }
        // Solo el documento que el navegador va a mostrar lleva el puente: un iframe o un HTML
        // pedido con `fetch` no (como en una ventana de verdad, que lo inyecta en el marco
        // principal). Un cliente que no manda la cabecera (curl) recibe la página con él.
        let fetch_dest = headers.get("sec-fetch-dest").map(String::as_str);
        let top_document = fetch_dest.is_none_or(|d| d == "document");
        // Ese documento se sirve siempre entero: un 304 dejaría al navegador con una copia que
        // pudo guardarse sin el shim (la misma ruta pedida antes desde un iframe).
        let conditional = fetch_dest != Some("document");
        let response = super::scheme::serve(
            &format!("ray://app{path}"),
            &method,
            headers.get("range").filter(|_| conditional).map(String::as_str),
            headers.get("if-none-match").filter(|_| conditional).map(String::as_str),
        );
        let is_html = response.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("content-type") && v.starts_with("text/html"));
        let mut body = if method == "HEAD" { Vec::new() } else { read_body(&response.body)? };
        let mut out_headers = response.headers;
        if is_html && response.status == 200 && method == "GET" && top_document {
            // La página lleva el shim de SU ventana; ya no es el archivo tal cual: sin ETag.
            body = inject(&body, &shim(window_for(path, query)));
            out_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("etag") && !k.eq_ignore_ascii_case("accept-ranges"));
            out_headers.push(("Content-Length".into(), body.len().to_string()));
            out_headers.push(("Cache-Control".into(), "no-store".into()));
        }
        respond(&mut stream_out, response.status, &out_headers, &body)
    }

    /// El flujo de una pestaña: primero lo que el programa mandó antes de que conectara, luego
    /// cada `eval_js` según llega. Un comentario cada 10 s detecta la pestaña que se fue.
    fn events(mut stream: TcpStream, window: i64) -> std::io::Result<()> {
        let (tx, rx) = mpsc::channel::<String>();
        let pending = {
            let mut map = pages().lock().unwrap();
            let Some(page) = map.get_mut(&window) else {
                drop(map);
                return plain(&mut stream, 404, "no such window");
            };
            page.clients.push(tx);
            std::mem::take(&mut page.pending)
        };
        let mut opening = b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\r\n".to_vec();
        for js in &pending {
            opening.extend_from_slice(format!("data: {}\n\n", json_string(js)).as_bytes());
        }
        // Lo que no llegó a salir por este flujo: a las otras pestañas de la ventana si las
        // hay, y si no a la cola, delante y en orden, para la pestaña que conecte después (una
        // recarga, una navegación del navegador de pruebas).
        let requeue = |mut undelivered: Vec<String>, rx: mpsc::Receiver<String>| {
            let mut map = pages().lock().unwrap();
            // Con el cerrojo: nadie manda más por este canal mientras se vacía; al soltarlo, el
            // emisor de esta pestaña deja de valer y `retain` lo quita.
            undelivered.extend(rx.try_iter());
            drop(rx);
            let Some(page) = map.get_mut(&window) else { return };
            let mut waiting = Vec::new();
            for js in undelivered {
                page.clients.retain(|c| c.send(js.clone()).is_ok());
                if page.clients.is_empty() {
                    waiting.push(js);
                }
            }
            waiting.append(&mut page.pending);
            waiting.truncate(MAX_PENDING);
            page.pending = waiting;
        };
        if stream.write_all(&opening).is_err() || stream.flush().is_err() {
            // La pestaña se fue antes de recibir nada.
            requeue(pending, rx);
            return Ok(());
        }
        // ¿Se fue la pestaña? Un `write` a un socket que el otro lado cerró no falla a la primera,
        // así que se mira antes de cada envío (y cada 250 ms): el cliente no manda nada por este
        // socket, luego leer 0 octetos es que cerró.
        stream.set_read_timeout(Some(std::time::Duration::from_millis(1)))?;
        let gone = |stream: &TcpStream| matches!(stream.peek(&mut [0u8; 1]), Ok(0));
        let mut idle = 0u32;
        loop {
            match rx.recv_timeout(std::time::Duration::from_millis(250)) {
                Ok(js) => {
                    if gone(&stream) || stream.write_all(format!("data: {}\n\n", json_string(&js)).as_bytes()).is_err() || stream.flush().is_err() {
                        requeue(vec![js], rx);
                        return Ok(());
                    }
                    idle = 0;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    idle += 1;
                    // Un comentario cada 10 s mantiene viva la conexión a través de un proxy.
                    let dead = gone(&stream) || (idle % 40 == 0 && (stream.write_all(b": keep-alive\n\n").is_err() || stream.flush().is_err()));
                    if dead {
                        requeue(Vec::new(), rx);
                        return Ok(());
                    }
                }
                // La ventana se cerró: el flujo termina.
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_shim_goes_after_the_head_tag_and_never_before_the_doctype() {
            assert_eq!(inject(b"<!doctype html><html><head><title>t</title></head></html>", "S"), b"<!doctype html><html><head>S<title>t</title></head></html>");
            assert_eq!(inject(b"<!DOCTYPE html><HTML lang=\"en\"><body>x</body>", "S"), b"<!DOCTYPE html><HTML lang=\"en\">S<body>x</body>");
            assert_eq!(inject(b"<!doctype html><p>x", "S"), b"<!doctype html>S<p>x");
            assert_eq!(inject(b"<p>x", "S"), b"S<p>x");
            assert_eq!(inject(b"<html><header>h</header></html>", "S"), b"<html>S<header>h</header></html>");
        }

        #[test]
        fn json_strings_escape_what_a_data_line_cannot_carry() {
            assert_eq!(json_string("a\"b\\c\nd\u{1}e\u{f1}"), "\"a\\\"b\\\\c\\nd\\u0001e\u{f1}\"");
        }
    }
}

// ── §80b: el puente al SHELL móvil (iOS; `ui-shell` lo compila también en host para el test
// del driver C). El shell (la app UIKit generada por `ray bundle --ios`) registra sus handlers
// ANTES de llamar a ray_start; std/ui les entrega el trabajo — el shell posee el webview y el
// hilo principal, este módulo no despacha nada. ──
#[cfg(any(target_os = "ios", target_os = "android", feature = "ui-shell"))]
mod shell {
    use std::ffi::{c_char, CString};
    use std::sync::OnceLock;

    type OpenHandler = extern "C" fn(*const c_char, *const c_char);
    type EvalHandler = extern "C" fn(*const c_char);

    static HANDLERS: OnceLock<(OpenHandler, EvalHandler)> = OnceLock::new();
    /// M447 (pepa #334): el `WindowOptions.background` de la ventana que se está abriendo, para que
    /// el shell lo lea (`ray_ui_open_background`) dentro de su handler de `open` y pinte la vista.
    static OPEN_BACKGROUND: std::sync::Mutex<Option<CString>> = std::sync::Mutex::new(None);

    pub(super) fn set_open_background(color: &str) {
        *OPEN_BACKGROUND.lock().unwrap() = if color.is_empty() { None } else { CString::new(color.replace('\0', "")).ok() };
    }

    /// M447: el fondo (`#rrggbb`) de la ventana que el handler de `open` está recibiendo, o NULL
    /// si el programa no lo fijó. Válido solo durante esa llamada: el shell lo copia.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_open_background() -> *const c_char {
        OPEN_BACKGROUND.lock().unwrap().as_ref().map_or(std::ptr::null(), |c| c.as_ptr())
    }

    /// El shell registra sus handlers (UNA vez, antes de `ray_start`). Contrato de strings en
    /// ambos handlers: NUL-terminated, VÁLIDOS SOLO DURANTE LA LLAMADA — el shell debe copiar
    /// antes de volver (y despachar a su hilo principal antes de tocar el webview: WebKit lo
    /// exige; la llamada llega desde el hilo del programa raylang).
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_set_handlers(open: OpenHandler, eval: EvalHandler) {
        let _ = HANDLERS.set((open, eval));
    }

    /// El shell empuja un evento a la cola de std/ui (ciclo de vida, botones del sistema…):
    /// llega al programa por `ui.next_event()` como (kind, window, tag). Strings como arriba.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_push_event(kind: *const c_char, window: i64, tag: *const c_char) {
        if kind.is_null() {
            return;
        }
        // SAFETY: el contrato del export — NUL-terminated, vivos durante la llamada; se copia.
        let kind = unsafe { std::ffi::CStr::from_ptr(kind) }.to_string_lossy().into_owned();
        let tag = if tag.is_null() {
            String::new()
        } else {
            // SAFETY: ídem.
            unsafe { std::ffi::CStr::from_ptr(tag) }.to_string_lossy().into_owned()
        };
        super::push_event(&kind, window, &tag);
    }

    pub(super) fn active() -> bool {
        HANDLERS.get().is_some()
    }

    /// M323: lo que el shell sabe hacer, declarado ANTES de `ray_start` (un shell generado con
    /// un raylang anterior no llama a esto: capacidades 0). Bit 1 = sirve `ray://app/…`.
    pub const CAP_SCHEME: i32 = 1;
    /// ray-elements #519: bit 2 = el shell dibuja la barra de pestañas nativa (`tab_bar`).
    #[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
    pub const CAP_TAB_BAR: i32 = 2;
    /// ray-elements #519: bit 4 = el shell abre el menú contextual del sistema (`popup_menu`).
    #[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
    pub const CAP_POPUP_MENU: i32 = 4;
    /// ray-remote #507: bit 8 = el shell muestra los diálogos de mensaje del sistema (`message`).
    #[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
    pub const CAP_DIALOGS: i32 = 8;
    /// ray-elements #519: bit 16 = el shell abre la hoja de compartir del sistema (`share`).
    #[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
    pub const CAP_SHARE: i32 = 16;
    /// ray-elements #519: bit 32 = el shell dibuja la barra de navegación nativa (`nav_bar`).
    #[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
    pub const CAP_NAV_BAR: i32 = 32;
    /// ray-elements #519: bit 64 = el shell aplica `set_appearance` a sus piezas nativas.
    #[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
    pub const CAP_APPEARANCE: i32 = 64;
    /// pepa #525: bit 128 = el shell aplica `set_accent` a sus piezas nativas.
    #[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
    pub const CAP_ACCENT: i32 = 128;
    /// ray-remote #522: bit 256 = el shell lee y escribe el portapapeles del sistema.
    #[cfg_attr(not(any(target_os = "ios", target_os = "android", feature = "ui-shell")), allow(dead_code))]
    pub const CAP_CLIPBOARD: i32 = 256;
    /// ray-giftcard #566: bit 512 = el shell autentica al dueño del teléfono (`authenticate`).
    #[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
    pub const CAP_AUTH: i32 = 512;
    static CAPS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_shell_capabilities(caps: i32) {
        CAPS.store(caps, std::sync::atomic::Ordering::SeqCst);
    }

    /// M332: el SO va a matar el proceso (iOS `applicationWillTerminate`): apaga con rampa las
    /// salidas de audio vivas para que la app no se cierre con un clic. Siempre presente en la
    /// librería (vive en `ui`); sin la feature `audio` no hace nada.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_will_terminate() {
        #[cfg(feature = "audio")]
        crate::audio::quiesce();
    }

    pub(super) fn has_capability(cap: i32) -> bool {
        CAPS.load(std::sync::atomic::Ordering::SeqCst) & cap != 0
    }

    // ── M382 (rayplay #152, IDEAS §106): el selector de archivos del SISTEMA en móvil. El shell
    // registra un handler (`ray_ui_set_pick_handler`, tras `ray_ui_set_handlers`; un shell
    // anterior no lo hace y `pick` devuelve un `Err` que dice cómo regenerarlo); `pick` le
    // entrega la petición con un id y BLOQUEA el hilo del programa hasta que el shell responde
    // por `ray_ui_pick_result` (rutas separadas por `\n`, o un error). Lo que vuelve son COPIAS
    // dentro del sandbox de la app (iOS: `UIDocumentPickerViewController` con `asCopy`; Android:
    // `ACTION_OPEN_DOCUMENT` copiado a `cacheDir`), legibles con `std/fs` sin más permisos; viven
    // hasta que el programa las borre o el SO purgue tmp/cache. Solo `open_file` (uno o varios):
    // carpetas y «guardar como» siguen sin existir en móvil. ──
    pub type PickHandler = extern "C" fn(i64, *const c_char, *const c_char, i32, *const c_char);
    static PICK_HANDLER: OnceLock<PickHandler> = OnceLock::new();
    static PICK_SEQ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

    struct PickState {
        pending: std::sync::Mutex<std::collections::HashMap<i64, Option<Result<Vec<String>, String>>>>,
        done: std::sync::Condvar,
    }

    fn pick_state() -> &'static PickState {
        static STATE: OnceLock<PickState> = OnceLock::new();
        STATE.get_or_init(|| PickState { pending: std::sync::Mutex::new(std::collections::HashMap::new()), done: std::sync::Condvar::new() })
    }

    /// El shell registra su selector de archivos (una vez, tras `ray_ui_set_handlers`). El
    /// handler recibe `(id, kind, title, multiple, extensiones separadas por coma)` desde el
    /// hilo del programa; debe copiar los strings, despachar a su hilo principal y responder
    /// con `ray_ui_pick_result` cuando el usuario decida.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_set_pick_handler(pick: PickHandler) {
        let _ = PICK_HANDLER.set(pick);
    }

    /// La respuesta del shell a una petición de `pick`: `paths` = rutas separadas por `\n`
    /// (vacío = el usuario canceló), `err` = NULL si no hubo error. Strings como siempre:
    /// NUL-terminated, válidos solo durante la llamada.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_pick_result(id: i64, paths: *const c_char, err: *const c_char) {
        let text = |p: *const c_char| {
            if p.is_null() {
                String::new()
            } else {
                // SAFETY: contrato del export — NUL-terminated, vivo durante la llamada; se copia.
                unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        let result = if err.is_null() {
            Ok(text(paths).split('\n').filter(|p| !p.is_empty()).map(String::from).collect())
        } else {
            Err(text(err))
        };
        let st = pick_state();
        let mut pending = st.pending.lock().unwrap();
        if let Some(slot) = pending.get_mut(&id) {
            *slot = Some(result);
            st.done.notify_all();
        }
    }

    pub(super) fn pick(kind: &str, opts: &super::FileDialogOptions) -> Result<Vec<String>, String> {
        let Some(handler) = PICK_HANDLER.get() else {
            return Err("ui: this shell has no file picker (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.48 or newer)".to_string());
        };
        if kind != "open_file" {
            return Err("ui: only the file picker (pick_file, pick_files, pick_file_with) is available on mobile; folder and save dialogs are not (v1)".to_string());
        }
        let id = PICK_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let st = pick_state();
        st.pending.lock().unwrap().insert(id, None);
        let exts: Vec<String> = opts.filters.iter().flat_map(|(_, e)| e.iter().map(|x| x.trim_start_matches('.').to_string())).filter(|x| !x.is_empty()).collect();
        let kind_c = CString::new(kind.replace('\0', "")).unwrap();
        let title_c = CString::new(opts.title.replace('\0', "")).unwrap();
        let exts_c = CString::new(exts.join(",")).unwrap();
        handler(id, kind_c.as_ptr(), title_c.as_ptr(), opts.multiple as i32, exts_c.as_ptr());
        let mut pending = st.pending.lock().unwrap();
        loop {
            if let Some(Some(_)) = pending.get(&id) {
                return pending.remove(&id).flatten().unwrap_or_else(|| Err("ui: the file picker returned nothing".to_string()));
            }
            pending = st.done.wait(pending).unwrap();
        }
    }

    #[cfg(test)]
    mod pick_tests {
        /// M382: una petición de `pick` viaja al handler del shell y la respuesta (asíncrona, desde
        /// otro hilo, como el hilo principal de un shell real) despierta al que espera; cancelar =
        /// `Ok([])`; un error del shell = `Err`.
        extern "C" fn fake_shell(id: i64, kind: *const std::ffi::c_char, title: *const std::ffi::c_char, multiple: i32, exts: *const std::ffi::c_char) {
            let s = |p: *const std::ffi::c_char| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned();
            let (kind, title, exts) = (s(kind), s(title), s(exts));
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(30));
                let reply = format!("/tmp/{kind}-{title}-{multiple}-{exts}.txt\n/tmp/second.txt");
                if title == "cancel" {
                    super::ray_ui_pick_result(id, c"".as_ptr(), std::ptr::null());
                } else if title == "boom" {
                    super::ray_ui_pick_result(id, std::ptr::null(), c"ui: no picker".as_ptr());
                } else {
                    let c = std::ffi::CString::new(reply).unwrap();
                    super::ray_ui_pick_result(id, c.as_ptr(), std::ptr::null());
                }
            });
        }

        #[test]
        fn pick_round_trips_through_the_shell_handler() {
            super::ray_ui_set_pick_handler(fake_shell);
            let opts = |title: &str, multiple: bool| crate::ui::FileDialogOptions {
                title: title.to_string(),
                directory: String::new(),
                suggested: String::new(),
                filters: vec![("Audio".to_string(), vec![".wav".to_string(), "mp3".to_string()])],
                multiple,
            };
            assert_eq!(super::pick("open_file", &opts("t", true)).unwrap(), vec!["/tmp/open_file-t-1-wav,mp3.txt", "/tmp/second.txt"]);
            assert_eq!(super::pick("open_file", &opts("cancel", false)).unwrap(), Vec::<String>::new());
            assert_eq!(super::pick("open_file", &opts("boom", false)).unwrap_err(), "ui: no picker");
            assert!(super::pick("save_file", &opts("t", false)).unwrap_err().contains("only the file picker"));
        }
    }

    // ── M442 (IDEAS §121): una PETICIÓN genérica al shell con respuesta — `std/notify` en Android
    // (el Java hace el trabajo y contesta). El shell registra el handler tras `ray_ui_set_handlers`
    // (uno anterior no lo hace: `Err` que dice cómo regenerarlo); la petición lleva un id y bloquea
    // el hilo del programa hasta `ray_ui_request_result`, como el selector de archivos. ──
    pub type RequestHandler = extern "C" fn(i64, *const c_char, *const c_char);
    static REQUEST_HANDLER: OnceLock<RequestHandler> = OnceLock::new();
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    static REQUEST_SEQ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

    struct RequestState {
        pending: std::sync::Mutex<std::collections::HashMap<i64, Option<Result<String, String>>>>,
        done: std::sync::Condvar,
    }

    fn request_state() -> &'static RequestState {
        static STATE: OnceLock<RequestState> = OnceLock::new();
        STATE.get_or_init(|| RequestState { pending: std::sync::Mutex::new(std::collections::HashMap::new()), done: std::sync::Condvar::new() })
    }

    /// El shell registra su atendedor de peticiones `(id, op, arg)`; debe copiar los strings,
    /// despachar a su hilo principal y contestar con `ray_ui_request_result`.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_set_request_handler(handler: RequestHandler) {
        let _ = REQUEST_HANDLER.set(handler);
    }

    /// La respuesta del shell a una petición: `value` (NULL = vacío) o `err` (NULL = sin error).
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_request_result(id: i64, value: *const c_char, err: *const c_char) {
        let text = |p: *const c_char| {
            if p.is_null() {
                String::new()
            } else {
                // SAFETY: contrato del export — NUL-terminated, vivo durante la llamada; se copia.
                unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        let result = if err.is_null() { Ok(text(value)) } else { Err(text(err)) };
        let st = request_state();
        let mut pending = st.pending.lock().unwrap();
        if let Some(slot) = pending.get_mut(&id) {
            *slot = Some(result);
            st.done.notify_all();
        }
    }

    /// Hace fallar las peticiones que esperan respuesta (recarga en caliente: el programa que
    /// se para puede estar dentro de un `ui.message`, que espera sin plazo).
    pub(super) fn cancel_pending() {
        let st = request_state();
        let mut pending = st.pending.lock().unwrap();
        for slot in pending.values_mut().filter(|slot| slot.is_none()) {
            *slot = Some(Err("ui: the program is restarting".to_string()));
        }
        st.done.notify_all();
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(super) fn request(op: &str, arg: &str) -> Result<String, String> {
        request_within(op, arg, Some(std::time::Duration::from_secs(600)))
    }

    /// `request` con el plazo a elegir: `None` espera lo que haga falta (un diálogo modal sigue
    /// en pantalla hasta que el usuario contesta; cortarlo a los 10 minutos devolvería un error
    /// con el diálogo aún abierto).
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(super) fn request_within(op: &str, arg: &str, limit: Option<std::time::Duration>) -> Result<String, String> {
        let Some(handler) = REQUEST_HANDLER.get() else {
            return Err("ui: this shell predates std/notify (regenerate it with `ray bundle --ios` / `--android`, raylang 1.27.91 or newer)".to_string());
        };
        let id = REQUEST_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let st = request_state();
        st.pending.lock().unwrap().insert(id, None);
        let op_c = CString::new(op.replace('\0', "")).unwrap();
        let arg_c = CString::new(arg.replace('\0', "")).unwrap();
        handler(id, op_c.as_ptr(), arg_c.as_ptr());
        let mut pending = st.pending.lock().unwrap();
        // Revisión 1.27.91: con plazo — si el shell nunca contesta (la Activity murió con el diálogo
        // abierto) la fibra no se queda colgada para siempre.
        let deadline = limit.map(|d| std::time::Instant::now() + d);
        loop {
            if let Some(Some(_)) = pending.get(&id) {
                return pending.remove(&id).flatten().unwrap_or_else(|| Err("ui: the shell returned nothing".to_string()));
            }
            let Some(deadline) = deadline else {
                pending = st.done.wait(pending).unwrap();
                continue;
            };
            let now = std::time::Instant::now();
            if now >= deadline {
                pending.remove(&id);
                let waited = limit.map_or(0, |d| d.as_secs());
                return Err(format!("ui: the shell did not answer the '{op}' request in {waited} s"));
            }
            pending = st.done.wait_timeout(pending, deadline - now).unwrap().0;
        }
    }

    #[cfg(test)]
    mod request_tests {
        /// M442: una petición viaja al shell y su respuesta (desde otro hilo) despierta al que espera.
        extern "C" fn fake_shell(id: i64, op: *const std::ffi::c_char, arg: *const std::ffi::c_char) {
            let s = |p: *const std::ffi::c_char| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned();
            let (op, arg) = (s(op), s(arg));
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                if op == "boom" {
                    let e = std::ffi::CString::new("notify: no").unwrap();
                    super::ray_ui_request_result(id, std::ptr::null(), e.as_ptr());
                } else {
                    let v = std::ffi::CString::new(format!("{op}:{arg}")).unwrap();
                    super::ray_ui_request_result(id, v.as_ptr(), std::ptr::null());
                }
            });
        }

        #[test]
        fn a_request_round_trips_through_the_shell() {
            assert!(super::request("notify_status", "").unwrap_err().contains("predates std/notify"));
            super::ray_ui_set_request_handler(fake_shell);
            assert_eq!(super::request("notify_status", "x").unwrap(), "notify_status:x");
            assert_eq!(super::request("boom", "").unwrap_err(), "notify: no");
        }
    }

    pub(super) fn open(title: &str, url: &str) {
        if let Some((open, _)) = HANDLERS.get() {
            let t = CString::new(title.replace('\0', "")).unwrap();
            let u = CString::new(url.replace('\0', "")).unwrap();
            open(t.as_ptr(), u.as_ptr());
        }
    }

    pub(super) fn eval(js: &str) {
        if let Some((_, eval)) = HANDLERS.get() {
            let j = CString::new(js.replace('\0', "")).unwrap();
            eval(j.as_ptr());
        }
    }

    // ── M322 (IDEAS §99 #39): el esquema `ray://app/…` en los shells móviles. El shell
    // (WKURLSchemeHandler en iOS, `shouldInterceptRequest` en Android) ABRE aquí la petición,
    // lee el cuerpo por trozos y cierra: la resolución es la misma `scheme::serve` (pura) que
    // usan los backends de escritorio, así que montajes, Range, ETag y MIME son idénticos.
    // Handles opacos (> 0) en una tabla propia; 0 = «no es una URL ray://app» (el shell la deja
    // seguir su camino normal). Ningún puntero de la tabla sale del proceso salvo el de las
    // cabeceras, válido hasta `close`. ──
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct SchemeTask {
        status: u16,
        /// `Nombre: valor\n…`, NUL-terminado; su buffer no se mueve aunque el mapa crezca.
        headers: CString,
        len: u64,
        body: super::scheme::Body,
        offset: u64,
    }

    fn scheme_tasks() -> &'static Mutex<(i64, HashMap<i64, SchemeTask>)> {
        static T: OnceLock<Mutex<(i64, HashMap<i64, SchemeTask>)>> = OnceLock::new();
        T.get_or_init(|| Mutex::new((0, HashMap::new())))
    }

    /// Resuelve la petición y la deja abierta; `0` si la URL no es `ray://app/…`.
    pub(super) fn scheme_open(url: &str, method: &str, range: Option<&str>, if_none_match: Option<&str>) -> i64 {
        if super::scheme::path_of(url).is_none() {
            return 0;
        }
        let resp = super::scheme::serve(url, method, range, if_none_match);
        let mut text = String::new();
        for (k, v) in &resp.headers {
            text.push_str(k);
            text.push_str(": ");
            text.push_str(v);
            text.push('\n');
        }
        let headers = CString::new(text.replace('\0', "")).unwrap();
        let len = resp.body_len();
        let mut t = scheme_tasks().lock().unwrap();
        t.0 += 1;
        let id = t.0;
        t.1.insert(id, SchemeTask { status: resp.status, headers, len, body: resp.body, offset: 0 });
        id
    }

    pub(super) fn scheme_status(h: i64) -> i32 {
        scheme_tasks().lock().unwrap().1.get(&h).map(|t| t.status as i32).unwrap_or(0)
    }

    pub(super) fn scheme_length(h: i64) -> i64 {
        scheme_tasks().lock().unwrap().1.get(&h).map(|t| t.len as i64).unwrap_or(-1)
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))] // el JNI la usa; iOS lee el puntero C
    pub(super) fn scheme_headers_text(h: i64) -> Option<String> {
        scheme_tasks().lock().unwrap().1.get(&h).map(|t| t.headers.to_string_lossy().into_owned())
    }

    /// El siguiente trozo del cuerpo (como mucho `cap` bytes; vacío al final). El archivo se
    /// lee FUERA del candado: otra petición no espera a este disco.
    pub(super) fn scheme_read(h: i64, cap: usize) -> Result<Vec<u8>, ()> {
        enum Src {
            Mem(std::sync::Arc<[u8]>, u64, u64),
            Disk(std::path::PathBuf, u64, u64),
        }
        let (src, offset) = {
            let t = scheme_tasks().lock().unwrap();
            let task = t.1.get(&h).ok_or(())?;
            let src = match &task.body {
                super::scheme::Body::Empty => return Ok(Vec::new()),
                super::scheme::Body::Bytes(b, s, n) => Src::Mem(b.clone(), *s, *n),
                super::scheme::Body::File { path, start, len } => Src::Disk(path.clone(), *start, *len),
            };
            (src, task.offset)
        };
        let chunk = match src {
            Src::Mem(b, start, len) => {
                let remaining = len.saturating_sub(offset);
                let n = remaining.min(cap as u64) as usize;
                let from = (start + offset) as usize;
                b[from..from + n].to_vec()
            }
            Src::Disk(path, start, len) => {
                use std::io::{Read, Seek, SeekFrom};
                let remaining = len.saturating_sub(offset);
                let want = remaining.min(cap as u64) as usize;
                if want == 0 {
                    Vec::new()
                } else {
                    let mut f = std::fs::File::open(&path).map_err(|_| ())?;
                    f.seek(SeekFrom::Start(start + offset)).map_err(|_| ())?;
                    let mut buf = vec![0u8; want];
                    let mut got = 0;
                    while got < want {
                        let n = f.read(&mut buf[got..]).map_err(|_| ())?;
                        if n == 0 {
                            break;
                        }
                        got += n;
                    }
                    buf.truncate(got);
                    buf
                }
            }
        };
        if let Some(task) = scheme_tasks().lock().unwrap().1.get_mut(&h) {
            task.offset += chunk.len() as u64;
        }
        Ok(chunk)
    }

    pub(super) fn scheme_close(h: i64) {
        scheme_tasks().lock().unwrap().1.remove(&h);
    }

    fn c_opt(p: *const c_char) -> Option<String> {
        if p.is_null() {
            None
        } else {
            // SAFETY: el contrato del export — NUL-terminated, vivo durante la llamada; se copia.
            Some(unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned())
        }
    }

    /// Abre una petición `ray://app/…` (método, `Range` e `If-None-Match` opcionales, NULL si no
    /// vienen). Devuelve un handle > 0, o 0 si la URL no es del esquema.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_scheme_open(
        url: *const c_char,
        method: *const c_char,
        range: *const c_char,
        if_none_match: *const c_char,
    ) -> i64 {
        let Some(url) = c_opt(url) else { return 0 };
        let method = c_opt(method).unwrap_or_else(|| "GET".to_string());
        scheme_open(&url, &method, c_opt(range).as_deref(), c_opt(if_none_match).as_deref())
    }

    /// El estado HTTP de la respuesta (0 si el handle no existe).
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_scheme_status(h: i64) -> i32 {
        scheme_status(h)
    }

    /// Las cabeceras como `Nombre: valor\n…` (NUL-terminado, válido hasta `close`); NULL si el
    /// handle no existe.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_scheme_headers(h: i64) -> *const c_char {
        scheme_tasks().lock().unwrap().1.get(&h).map(|t| t.headers.as_ptr()).unwrap_or(std::ptr::null())
    }

    /// La longitud total del cuerpo (-1 si el handle no existe).
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_scheme_length(h: i64) -> i64 {
        scheme_length(h)
    }

    /// Copia el siguiente trozo del cuerpo en `buf` (hasta `cap` bytes): los bytes copiados, 0 al
    /// final, -1 si el handle no existe o el archivo falló.
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_scheme_read(h: i64, buf: *mut u8, cap: i64) -> i64 {
        if buf.is_null() || cap <= 0 {
            return -1;
        }
        match scheme_read(h, cap as usize) {
            Ok(chunk) => {
                // SAFETY: el shell garantiza `cap` bytes escribibles en `buf`; chunk.len() <= cap.
                unsafe { std::ptr::copy_nonoverlapping(chunk.as_ptr(), buf, chunk.len()) };
                chunk.len() as i64
            }
            Err(()) => -1,
        }
    }

    /// Libera la petición (también a medio leer: el shell paró la carga).
    #[unsafe(no_mangle)]
    pub extern "C" fn ray_ui_scheme_close(h: i64) {
        scheme_close(h)
    }
}

// ── M156: el puente JNI del shell ANDROID. La app Gradle generada (`ray bundle --android`)
// carga el programa como cdylib; el crate EMITIDO define los símbolos con nombre JNI
// (JNI_OnLoad / Java_org_raylang_shell_RayBridge_*) y delega aquí. Vtable de JNIEnv/JavaVM
// A MANO (precedente objc_msgSend: puntero sin tipo + cast por sitio a la firma exacta);
// los ÍNDICES están transcritos del jni.h del NDK r27 (ABI congelada desde JNI 1.6). ──
#[cfg(target_os = "android")]
mod android {
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// `JNIEnv*` de C: puntero a puntero a la tabla de funciones.
    pub type JniEnv = *mut *const c_void;
    /// `JavaVM*` de C: misma forma.
    pub type JavaVm = *mut *const c_void;
    type JObject = *mut c_void;

    const JNI_VERSION_1_6: i32 = 0x0001_0006;
    const JNI_OK: i32 = 0;

    // Slots del vtable (jni.h del NDK r27; comentario = declaración C).
    const ENV_FIND_CLASS: usize = 6; // jclass FindClass(JNIEnv*, const char*)
    const ENV_EXCEPTION_CLEAR: usize = 17; // void ExceptionClear(JNIEnv*)
    const ENV_NEW_GLOBAL_REF: usize = 21; // jobject NewGlobalRef(JNIEnv*, jobject)
    const ENV_DELETE_LOCAL_REF: usize = 23; // void DeleteLocalRef(JNIEnv*, jobject)
    const ENV_GET_STATIC_METHOD_ID: usize = 113; // jmethodID GetStaticMethodID(JNIEnv*, jclass, name, sig)
    const ENV_CALL_STATIC_VOID_A: usize = 143; // void CallStaticVoidMethodA(JNIEnv*, jclass, jmethodID, const jvalue*)
    const ENV_NEW_STRING_UTF: usize = 167; // jstring NewStringUTF(JNIEnv*, const char*)
    const ENV_GET_STRING_UTF_CHARS: usize = 169; // const char* GetStringUTFChars(JNIEnv*, jstring, jboolean*)
    const ENV_RELEASE_STRING_UTF_CHARS: usize = 170; // void ReleaseStringUTFChars(JNIEnv*, jstring, const char*)
    const ENV_NEW_BYTE_ARRAY: usize = 176; // jbyteArray NewByteArray(JNIEnv*, jsize)
    const ENV_SET_BYTE_ARRAY_REGION: usize = 208; // void SetByteArrayRegion(JNIEnv*, jbyteArray, jsize, jsize, const jbyte*)
    const ENV_EXCEPTION_CHECK: usize = 228; // jboolean ExceptionCheck(JNIEnv*)
    const VM_GET_ENV: usize = 6; // jint GetEnv(JavaVM*, void**, jint)
    const VM_ATTACH_DAEMON: usize = 7; // jint AttachCurrentThreadAsDaemon(JavaVM*, JNIEnv**, void*)

    /// El puntero de función del slot `i` del vtable de `env` (se castea POR SITIO).
    unsafe fn env_slot(env: JniEnv, i: usize) -> *const c_void {
        // SAFETY: env es un JNIEnv* válido entregado por ART; el vtable es un array de fns.
        unsafe { *((*env) as *const *const c_void).add(i) }
    }
    unsafe fn vm_slot(vm: JavaVm, i: usize) -> *const c_void {
        // SAFETY: como env_slot.
        unsafe { *((*vm) as *const *const c_void).add(i) }
    }

    // El estado del puente: el VM del proceso, la clase RayBridge (GlobalRef) y los dos
    // methodIDs, cacheados en `init` con el env del hilo Java — el classloader correcto
    // (FindClass desde un hilo nativo attachado vería el classloader del sistema, el pitfall
    // JNI clásico; por eso aquí JAMÁS se llama FindClass fuera de init).
    static VM: AtomicUsize = AtomicUsize::new(0);
    static BRIDGE: AtomicUsize = AtomicUsize::new(0);
    static MID_OPEN: AtomicUsize = AtomicUsize::new(0);
    static MID_EVAL: AtomicUsize = AtomicUsize::new(0);
    static MID_PICK: AtomicUsize = AtomicUsize::new(0); // M382: 0 = shell anterior, sin selector
    static MID_MEDIA: AtomicUsize = AtomicUsize::new(0); // M404: 0 = shell anterior, sin std/media
    static MID_OPEN_URL: AtomicUsize = AtomicUsize::new(0); // #263: 0 = shell anterior, sin open_url
    static MID_REQUEST: AtomicUsize = AtomicUsize::new(0); // M442: 0 = shell anterior, sin std/notify
    static MID_HAPTIC: AtomicUsize = AtomicUsize::new(0); // M445 (pepa #331): 0 = shell anterior, sin haptic

    /// JNI_OnLoad del cdylib emitido delega aquí: retiene el JavaVM y arma el relay
    /// stdout/stderr→logcat (en una app ambos van a /dev/null — sin esto, debugging a ciegas).
    pub fn on_load(vm: JavaVm) -> i32 {
        VM.store(vm as usize, Ordering::SeqCst);
        arm_logcat_relay();
        JNI_VERSION_1_6
    }

    /// `RayBridge.start()` delega aquí ANTES de ray_start: cachea la clase (GlobalRef) y los
    /// methodIDs con el env del hilo Java, y registra los handlers del shell.
    pub fn init(env: JniEnv, class: JObject) {
        // SAFETY: env/class válidos durante la llamada JNI; los casts replican jni.h.
        unsafe {
            let new_global: unsafe extern "C" fn(JniEnv, JObject) -> JObject =
                std::mem::transmute(env_slot(env, ENV_NEW_GLOBAL_REF));
            let get_static: unsafe extern "C" fn(JniEnv, JObject, *const c_char, *const c_char) -> *mut c_void =
                std::mem::transmute(env_slot(env, ENV_GET_STATIC_METHOD_ID));
            let bridge = new_global(env, class);
            BRIDGE.store(bridge as usize, Ordering::SeqCst);
            let open = get_static(
                env,
                bridge,
                c"onOpen".as_ptr(),
                c"(Ljava/lang/String;Ljava/lang/String;)V".as_ptr(),
            );
            let eval = get_static(env, bridge, c"onEval".as_ptr(), c"(Ljava/lang/String;)V".as_ptr());
            MID_OPEN.store(open as usize, Ordering::SeqCst);
            MID_EVAL.store(eval as usize, Ordering::SeqCst);
            // M382: `onPick` existe desde 1.27.48; en un shell anterior GetStaticMethodID deja una
            // NoSuchMethodError PENDIENTE que hay que limpiar (cruzar a Java con ella es fatal).
            let pick = get_static(env, bridge, c"onPick".as_ptr(), c"(Ljava/lang/String;)V".as_ptr());
            let check: unsafe extern "C" fn(JniEnv) -> u8 = std::mem::transmute(env_slot(env, ENV_EXCEPTION_CHECK));
            let clear: unsafe extern "C" fn(JniEnv) = std::mem::transmute(env_slot(env, ENV_EXCEPTION_CLEAR));
            if check(env) != 0 {
                clear(env);
            } else {
                MID_PICK.store(pick as usize, Ordering::SeqCst);
            }
            // M404: `onMedia` existe desde 1.27.59 (std/media en Android); misma limpieza.
            let media = get_static(env, bridge, c"onMedia".as_ptr(), c"(Ljava/lang/String;Ljava/lang/String;)V".as_ptr());
            if check(env) != 0 {
                clear(env);
            } else {
                MID_MEDIA.store(media as usize, Ordering::SeqCst);
            }
            // rayreq #263: `onOpenUrl` existe desde 1.27.81; misma limpieza.
            let open_url = get_static(env, bridge, c"onOpenUrl".as_ptr(), c"(Ljava/lang/String;)V".as_ptr());
            if check(env) != 0 {
                clear(env);
            } else {
                MID_OPEN_URL.store(open_url as usize, Ordering::SeqCst);
            }
            // M442: `onRequest` existe desde 1.27.91 (std/notify en Android); misma limpieza.
            let request = get_static(env, bridge, c"onRequest".as_ptr(), c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V".as_ptr());
            if check(env) != 0 {
                clear(env);
            } else {
                MID_REQUEST.store(request as usize, Ordering::SeqCst);
            }
            // M445 (pepa #331): `onHaptic` existe desde 1.27.91; misma limpieza.
            let haptic = get_static(env, bridge, c"onHaptic".as_ptr(), c"(Ljava/lang/String;)V".as_ptr());
            if check(env) != 0 {
                clear(env);
            } else {
                MID_HAPTIC.store(haptic as usize, Ordering::SeqCst);
            }
        }
        super::shell::ray_ui_set_handlers(open_handler, eval_handler);
        if MID_PICK.load(Ordering::SeqCst) != 0 {
            super::shell::ray_ui_set_pick_handler(pick_handler);
        }
        if MID_REQUEST.load(Ordering::SeqCst) != 0 {
            super::shell::ray_ui_set_request_handler(request_handler);
        }
    }

    /// M442: una petición genérica → `RayBridge.onRequest(id, op, arg)` (el id como texto: el relay
    /// solo cruza Strings).
    extern "C" fn request_handler(id: i64, op: *const c_char, arg: *const c_char) {
        // SAFETY: contrato del handler — NUL-terminated, vivos durante la llamada; se copian.
        let (op, arg) = unsafe { (std::ffi::CStr::from_ptr(op).to_string_lossy().into_owned(), std::ffi::CStr::from_ptr(arg).to_string_lossy().into_owned()) };
        call_bridge(MID_REQUEST.load(Ordering::SeqCst), &[&id.to_string(), &op, &arg]);
    }

    /// M442: `RayBridge.requestResult(id, value, err)` delega aquí (jstrings, ambos anulables).
    pub fn request_result(env: JniEnv, id: i64, value: JObject, err: JObject) {
        let value_c = std::ffi::CString::new(jstring_to_string(env, value).replace('\0', "")).unwrap();
        if err.is_null() {
            super::shell::ray_ui_request_result(id, value_c.as_ptr(), std::ptr::null());
        } else {
            let err_c = std::ffi::CString::new(jstring_to_string(env, err).replace('\0', "")).unwrap();
            super::shell::ray_ui_request_result(id, value_c.as_ptr(), err_c.as_ptr());
        }
    }

    /// M382: `RayBridge.pickResult(id, paths, err)` delega aquí (jstrings, ambos anulables).
    pub fn pick_result(env: JniEnv, id: i64, paths: JObject, err: JObject) {
        let paths = if paths.is_null() { String::new() } else { jstring_to_string(env, paths) };
        let paths_c = std::ffi::CString::new(paths.replace('\0', "")).unwrap();
        if err.is_null() {
            super::shell::ray_ui_pick_result(id, paths_c.as_ptr(), std::ptr::null());
        } else {
            let err_c = std::ffi::CString::new(jstring_to_string(env, err).replace('\0', "")).unwrap();
            super::shell::ray_ui_pick_result(id, paths_c.as_ptr(), err_c.as_ptr());
        }
    }

    /// `RayBridge.pushEvent(kind, window, tag)` delega aquí (jstrings → push_event).
    pub fn push_event(env: JniEnv, kind: JObject, window: i64, tag: JObject) {
        let kind = jstring_to_string(env, kind);
        let tag = jstring_to_string(env, tag);
        super::push_event(&kind, window, &tag);
    }

    // M322: `RayBridge.scheme*` — la cara JNI de `shell::scheme_*` (ray://app/… servido desde
    // el programa; ver `RayScheme.java` en el shell generado). Los jstrings de entrada pueden
    // ser null (Range / If-None-Match ausentes); la salida es un jstring (cabeceras) o un
    // jbyteArray (el siguiente trozo del cuerpo; null al final o si el handle no existe).
    pub fn scheme_open(env: JniEnv, url: JObject, method: JObject, range: JObject, inm: JObject) -> i64 {
        let url = jstring_to_string(env, url);
        let method = if method.is_null() { "GET".to_string() } else { jstring_to_string(env, method) };
        let range = if range.is_null() { None } else { Some(jstring_to_string(env, range)) };
        let inm = if inm.is_null() { None } else { Some(jstring_to_string(env, inm)) };
        super::shell::scheme_open(&url, &method, range.as_deref(), inm.as_deref())
    }

    pub fn scheme_headers(env: JniEnv, h: i64) -> JObject {
        let Some(text) = super::shell::scheme_headers_text(h) else { return std::ptr::null_mut() };
        // SAFETY: vtable según jni.h; NewStringUTF exige MUTF-8 NUL-terminado.
        unsafe {
            let new_string: unsafe extern "C" fn(JniEnv, *const c_char) -> JObject =
                std::mem::transmute(env_slot(env, ENV_NEW_STRING_UTF));
            let bytes = super::utf8_to_mutf8(&text);
            new_string(env, bytes.as_ptr() as *const c_char)
        }
    }

    pub fn scheme_read(env: JniEnv, h: i64) -> JObject {
        let chunk = match super::shell::scheme_read(h, super::scheme::CHUNK) {
            Ok(c) if !c.is_empty() => c,
            _ => return std::ptr::null_mut(),
        };
        // SAFETY: vtable según jni.h; el array nuevo tiene exactamente chunk.len() bytes.
        unsafe {
            let new_array: unsafe extern "C" fn(JniEnv, i32) -> JObject =
                std::mem::transmute(env_slot(env, ENV_NEW_BYTE_ARRAY));
            let set_region: unsafe extern "C" fn(JniEnv, JObject, i32, i32, *const u8) =
                std::mem::transmute(env_slot(env, ENV_SET_BYTE_ARRAY_REGION));
            let arr = new_array(env, chunk.len() as i32);
            if arr.is_null() {
                return arr; // OutOfMemoryError pendiente: Java la verá al volver
            }
            set_region(env, arr, 0, chunk.len() as i32, chunk.as_ptr());
            arr
        }
    }

    // Los handlers del shell: llegan DESDE el hilo del programa raylang → attach como daemon
    // (no bloquea la salida del proceso) y llamada estática a RayBridge, que ya postea al
    // main thread de Android por su Handler.
    extern "C" fn open_handler(title: *const c_char, url: *const c_char) {
        // Copiar YA (contrato del shell: válidos solo durante la llamada).
        let title = cstr_owned(title);
        let url = cstr_owned(url);
        call_bridge(MID_OPEN.load(Ordering::SeqCst), &[&title, &url]);
    }

    extern "C" fn eval_handler(js: *const c_char) {
        let js = cstr_owned(js);
        call_bridge(MID_EVAL.load(Ordering::SeqCst), &[&js]);
    }

    // M382: la petición del selector viaja a `RayBridge.onPick(spec)` en UN string
    // (`id\nkind\ntitle\nmultiple\nextensiones`): `call_bridge` solo pasa Strings.
    extern "C" fn pick_handler(id: i64, kind: *const c_char, title: *const c_char, multiple: i32, exts: *const c_char) {
        let spec = format!("{id}\n{}\n{}\n{multiple}\n{}", cstr_owned(kind), cstr_owned(title), cstr_owned(exts));
        call_bridge(MID_PICK.load(Ordering::SeqCst), &[&spec]);
    }

    /// rayreq #263: `ui.open_url` → `RayBridge.onOpenUrl(url)` (Intent ACTION_VIEW). `false` si el
    /// shell es anterior a 1.27.81 (sin `onOpenUrl`).
    pub(super) fn open_url(url: &str) -> bool {
        let mid = MID_OPEN_URL.load(Ordering::SeqCst);
        if mid == 0 {
            return false;
        }
        call_bridge(mid, &[url]);
        true
    }

    /// M445 (pepa #331): `ui.haptic` → `RayBridge.onHaptic(kind)`. `false` si el shell es anterior
    /// a 1.27.91 (sin `onHaptic`).
    pub(super) fn haptic(kind: &str) -> bool {
        let mid = MID_HAPTIC.load(Ordering::SeqCst);
        if mid == 0 {
            return false;
        }
        call_bridge(mid, &[kind]);
        true
    }

    /// M404: `std/media` → `RayBridge.onMedia(op, arg)` (MediaSession + notificación MediaStyle en
    /// el shell). `false` si el shell es anterior a std/media (sin `onMedia`).
    pub(super) fn media(op: &str, arg: &str) -> bool {
        let mid = MID_MEDIA.load(Ordering::SeqCst);
        if mid == 0 {
            return false;
        }
        call_bridge(mid, &[op, arg]);
        true
    }

    fn cstr_owned(p: *const c_char) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: NUL-terminated según el contrato del shell.
        unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }

    /// El env del hilo ACTUAL: GetEnv y, si el hilo no está attachado, AttachAsDaemon.
    fn current_env() -> Option<JniEnv> {
        let vm = VM.load(Ordering::SeqCst) as JavaVm;
        if vm.is_null() {
            return None;
        }
        let mut env: JniEnv = std::ptr::null_mut();
        // SAFETY: vtable de JavaVM según jni.h.
        unsafe {
            let get_env: unsafe extern "C" fn(JavaVm, *mut JniEnv, i32) -> i32 =
                std::mem::transmute(vm_slot(vm, VM_GET_ENV));
            if get_env(vm, &mut env, JNI_VERSION_1_6) == JNI_OK {
                return Some(env);
            }
            let attach: unsafe extern "C" fn(JavaVm, *mut JniEnv, *mut c_void) -> i32 =
                std::mem::transmute(vm_slot(vm, VM_ATTACH_DAEMON));
            if attach(vm, &mut env, std::ptr::null_mut()) == JNI_OK { Some(env) } else { None }
        }
    }

    /// M406 (rayplay #176): TODA llamada Rust → Java del shell sale por un hilo propio (`ray-jni`),
    /// nunca desde el hilo que la pide. Los handlers llegan desde FIBRAS (corosensei: una pila
    /// propia de 128 KiB por `mmap`, fuera de la pila del hilo), y ART, al adjuntar un hilo, toma
    /// como límites de pila los del hilo del SO: el código Java/ART corriendo sobre la pila de la
    /// fibra queda «fuera de pila» para sus comprobaciones y sus propios marcos — SIGSEGV y «stack
    /// corruption detected (-fstack-protector)» en el worker al llamar `media.controls` desde un
    /// `spawn` (desde `main` funcionaba por el tamaño de su pila). El relay se adjunta UNA vez como
    /// daemon con su pila normal y entrega en orden (FIFO, un hilo); el shell ya posteaba todo al
    /// main thread de Android, así que la llamada era asíncrona de todos modos.
    fn call_bridge(mid: usize, args: &[&str]) {
        use std::sync::mpsc::{channel, Sender};
        use std::sync::OnceLock;
        static RELAY: OnceLock<std::sync::Mutex<Sender<(usize, Vec<String>)>>> = OnceLock::new();
        let tx = RELAY.get_or_init(|| {
            let (tx, rx) = channel::<(usize, Vec<String>)>();
            std::thread::Builder::new()
                .name("ray-jni".into())
                .spawn(move || {
                    for (mid, args) in rx {
                        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
                        call_bridge_here(mid, &refs);
                    }
                })
                .expect("could not start the JNI relay thread");
            std::sync::Mutex::new(tx)
        });
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send((mid, owned));
    }

    /// Llama un método estático void de RayBridge con args String (MUTF-8, ver abajo) EN ESTE
    /// hilo (debe ser un hilo del SO con su pila: el relay de `call_bridge`).
    fn call_bridge_here(mid: usize, args: &[&str]) {
        let (Some(env), bridge) = (current_env(), BRIDGE.load(Ordering::SeqCst)) else { return };
        if mid == 0 || bridge == 0 {
            return;
        }
        // SAFETY: vtable según jni.h; los jstrings locales se liberan tras la llamada.
        unsafe {
            let new_string: unsafe extern "C" fn(JniEnv, *const c_char) -> JObject =
                std::mem::transmute(env_slot(env, ENV_NEW_STRING_UTF));
            let call: unsafe extern "C" fn(JniEnv, JObject, *mut c_void, *const u64) =
                std::mem::transmute(env_slot(env, ENV_CALL_STATIC_VOID_A));
            let check: unsafe extern "C" fn(JniEnv) -> u8 =
                std::mem::transmute(env_slot(env, ENV_EXCEPTION_CHECK));
            let clear: unsafe extern "C" fn(JniEnv) =
                std::mem::transmute(env_slot(env, ENV_EXCEPTION_CLEAR));
            let drop_ref: unsafe extern "C" fn(JniEnv, JObject) =
                std::mem::transmute(env_slot(env, ENV_DELETE_LOCAL_REF));
            let mut jvals: Vec<u64> = Vec::with_capacity(args.len());
            let mut locals: Vec<JObject> = Vec::with_capacity(args.len());
            for a in args {
                let bytes = super::utf8_to_mutf8(a);
                let js = new_string(env, bytes.as_ptr() as *const c_char);
                locals.push(js);
                jvals.push(js as u64); // jvalue = unión de 8 bytes; el miembro objeto es el puntero
            }
            call(env, bridge as JObject, mid as *mut c_void, jvals.as_ptr());
            if check(env) != 0 {
                clear(env); // una excepción Java pendiente NO puede cruzar de vuelta a Rust
            }
            for l in locals {
                drop_ref(env, l);
            }
        }
    }

    pub(super) fn jstring_to_string(env: JniEnv, s: JObject) -> String {
        if s.is_null() {
            return String::new();
        }
        // SAFETY: vtable según jni.h; el buffer se copia antes del release.
        unsafe {
            let get: unsafe extern "C" fn(JniEnv, JObject, *mut u8) -> *const c_char =
                std::mem::transmute(env_slot(env, ENV_GET_STRING_UTF_CHARS));
            let release: unsafe extern "C" fn(JniEnv, JObject, *const c_char) =
                std::mem::transmute(env_slot(env, ENV_RELEASE_STRING_UTF_CHARS));
            let p = get(env, s, std::ptr::null_mut());
            if p.is_null() {
                return String::new();
            }
            let out = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            release(env, s, p);
            out
        }
    }

    /// stdout/stderr → logcat (tag "ray"): pipe + dup2 + hilo lector por líneas. En una app
    /// Android ambos flujos van a /dev/null — el "listening on port" del programa se vería
    /// solo aquí. liblog está siempre presente en el proceso de una app.
    fn arm_logcat_relay() {
        #[link(name = "log")]
        unsafe extern "C" {
            fn __android_log_write(prio: i32, tag: *const c_char, text: *const c_char) -> i32;
        }
        unsafe extern "C" {
            fn pipe(fds: *mut i32) -> i32;
            fn dup2(old: i32, new: i32) -> i32;
            fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
        }
        const ANDROID_LOG_INFO: i32 = 4;
        let mut fds = [0i32; 2];
        // SAFETY: syscalls sobre fds propios; el hilo lector posee el extremo de lectura.
        unsafe {
            if pipe(fds.as_mut_ptr()) != 0 {
                return;
            }
            dup2(fds[1], 1);
            dup2(fds[1], 2);
        }
        let rd = fds[0];
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            let mut line: Vec<u8> = Vec::new();
            loop {
                // SAFETY: read bloqueante sobre nuestro fd.
                let n = unsafe { read(rd, buf.as_mut_ptr(), buf.len()) };
                if n <= 0 {
                    break;
                }
                for &b in &buf[..n as usize] {
                    if b == b'\n' {
                        line.push(0);
                        // SAFETY: line es NUL-terminated; el tag es un literal.
                        unsafe {
                            __android_log_write(ANDROID_LOG_INFO, c"ray".as_ptr(), line.as_ptr() as *const c_char);
                        }
                        line.clear();
                    } else {
                        line.push(b);
                    }
                }
            }
        });
    }
}

// M156: la cara pública del puente Android (la llaman los símbolos JNI del crate EMITIDO —
// JNI_OnLoad / Java_org_raylang_shell_RayBridge_*; punteros opacos para no exportar tipos).
#[cfg(target_os = "android")]
pub fn android_on_load(vm: *mut std::ffi::c_void) -> i32 {
    android::on_load(vm as android::JavaVm)
}
#[cfg(target_os = "android")]
pub fn android_init(env: *mut std::ffi::c_void, class: *mut std::ffi::c_void) {
    android::init(env as android::JniEnv, class);
}
#[cfg(target_os = "android")]
pub fn android_push_event(env: *mut std::ffi::c_void, kind: *mut std::ffi::c_void, window: i64, tag: *mut std::ffi::c_void) {
    android::push_event(env as android::JniEnv, kind, window, tag);
}
// M322: el esquema `ray://app/…` para el shell Android (los símbolos JNI emitidos delegan aquí).
#[cfg(target_os = "android")]
pub fn android_scheme_open(
    env: *mut std::ffi::c_void,
    url: *mut std::ffi::c_void,
    method: *mut std::ffi::c_void,
    range: *mut std::ffi::c_void,
    if_none_match: *mut std::ffi::c_void,
) -> i64 {
    android::scheme_open(env as android::JniEnv, url, method, range, if_none_match)
}
#[cfg(target_os = "android")]
pub fn android_scheme_status(h: i64) -> i32 {
    shell::scheme_status(h)
}
#[cfg(target_os = "android")]
pub fn android_scheme_headers(env: *mut std::ffi::c_void, h: i64) -> *mut std::ffi::c_void {
    android::scheme_headers(env as android::JniEnv, h)
}
#[cfg(target_os = "android")]
pub fn android_scheme_read(env: *mut std::ffi::c_void, h: i64) -> *mut std::ffi::c_void {
    android::scheme_read(env as android::JniEnv, h)
}
#[cfg(target_os = "android")]
pub fn android_scheme_close(h: i64) {
    shell::scheme_close(h)
}
#[cfg(target_os = "android")]
pub fn android_capabilities(caps: i32) {
    shell::ray_ui_shell_capabilities(caps)
}
/// M382: `RayBridge.pickResult(id, paths, err)` — la respuesta del selector de archivos.
#[cfg(target_os = "android")]
pub fn android_pick_result(env: *mut std::ffi::c_void, id: i64, paths: *mut std::ffi::c_void, err: *mut std::ffi::c_void) {
    android::pick_result(env as android::JniEnv, id, paths, err)
}
/// M442: `RayBridge.requestResult(id, value, err)` — la respuesta a una petición genérica (std/notify).
#[cfg(target_os = "android")]
pub fn android_request_result(env: *mut std::ffi::c_void, id: i64, value: *mut std::ffi::c_void, err: *mut std::ffi::c_void) {
    android::request_result(env as android::JniEnv, id, value, err)
}
/// M330 D5: un `jstring` de JNI → `String` (para el `devLink` del shell de desarrollo, que vive
/// en el cdylib generado y no puede leer strings de la JVM por su cuenta).
#[cfg(target_os = "android")]
pub fn android_jstring(env: *mut std::ffi::c_void, s: *mut std::ffi::c_void) -> String {
    android::jstring_to_string(env as android::JniEnv, s)
}

/// M156 (C1): UTF-8 → Modified UTF-8 de la JVM, NUL-terminado — `NewStringUTF` exige MUTF-8
/// (un emoji en UTF-8 real aborta bajo CheckJNI): NUL → C0 80, y los suplementarios
/// (U+10000+) van como par de surrogates CESU-8 (dos secuencias de 3 octetos).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn utf8_to_mutf8(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 1);
    for ch in s.chars() {
        let cp = ch as u32;
        if cp == 0 {
            out.extend_from_slice(&[0xC0, 0x80]);
        } else if cp < 0x80 {
            out.push(cp as u8);
        } else if cp < 0x800 {
            out.push(0xC0 | (cp >> 6) as u8);
            out.push(0x80 | (cp & 0x3F) as u8);
        } else if cp < 0x10000 {
            out.push(0xE0 | (cp >> 12) as u8);
            out.push(0x80 | ((cp >> 6) & 0x3F) as u8);
            out.push(0x80 | (cp & 0x3F) as u8);
        } else {
            let v = cp - 0x10000;
            let hi = 0xD800 + (v >> 10);
            let lo = 0xDC00 + (v & 0x3FF);
            for surr in [hi, lo] {
                out.push(0xE0 | (surr >> 12) as u8);
                out.push(0x80 | ((surr >> 6) & 0x3F) as u8);
                out.push(0x80 | (surr & 0x3F) as u8);
            }
        }
    }
    out.push(0);
    out
}

// M159: la política del cap se prueba sobre una VecDeque LOCAL (enforce_queue_cap es pura
// sobre la cola que recibe): la cola real es global de proceso — un test que la tocara
// obligaría a serializar todos los tests futuros del crate que la usen.
#[cfg(test)]
mod media_arg_tests {
    use super::{parse_media_controls, parse_now_playing};

    /// M403: los campos de `media.now_playing` viajan una línea por campo; la carátula en base64.
    #[test]
    fn now_playing_fields_parse_and_validate() {
        let np = parse_now_playing("Blue in Green\nMiles Davis\nKind of Blue\n337000\n12000\n1\nAAEC").unwrap();
        assert_eq!((np.title.as_str(), np.artist.as_str(), np.album.as_str()), ("Blue in Green", "Miles Davis", "Kind of Blue"));
        assert_eq!((np.duration_ms, np.position_ms, np.playing), (337000, 12000, true));
        assert_eq!(np.artwork, vec![0, 1, 2]);
        let live = parse_now_playing("Radio\n\n\n0\n0\n0\n").unwrap();
        assert!(live.artist.is_empty() && live.duration_ms == 0 && !live.playing && live.artwork.is_empty());
        assert!(parse_now_playing("\nX\n\n0\n0\n1\n").unwrap_err().contains("needs a title"));
        assert!(parse_now_playing("T\n\n\nabc\n0\n1\n").unwrap_err().contains("duration_ms"));
        assert!(parse_now_playing("T\n\n\n0\n0\n1\n!!!").unwrap_err().contains("base64"));
    }

    #[test]
    fn media_controls_accept_known_commands_only() {
        assert_eq!(parse_media_controls("play, pause,seek").unwrap(), vec!["play", "pause", "seek"]);
        assert!(parse_media_controls("").unwrap().is_empty());
        assert!(parse_media_controls("play,dance").unwrap_err().contains("unknown command 'dance'"));
    }
}

#[cfg(test)]
mod queue_cap_tests {
    use super::{enforce_queue_cap, Event, UI_EVENT_QUEUE_CAP};
    use std::collections::VecDeque;

    fn msg(i: usize) -> Event {
        ("message".to_string(), 1, format!("m{i}"))
    }

    #[test]
    fn cap_drops_oldest_message_and_keeps_closed() {
        let mut q: VecDeque<Event> = VecDeque::new();
        // Un "closed" temprano entre messages: el cap debe saltárselo.
        q.push_back(msg(0));
        q.push_back(("closed".to_string(), 7, String::new()));
        for i in 1..UI_EVENT_QUEUE_CAP - 1 {
            q.push_back(msg(i));
        }
        assert_eq!(q.len(), UI_EVENT_QUEUE_CAP);
        // Dos pushes más allá del cap: caen m0 y m1 (los messages más viejos), no el closed.
        for extra in 0..2 {
            enforce_queue_cap(&mut q);
            q.push_back(msg(UI_EVENT_QUEUE_CAP + extra));
            assert_eq!(q.len(), UI_EVENT_QUEUE_CAP);
        }
        assert_eq!(q[0].0, "closed");
        assert_eq!(q[0].1, 7);
        // FIFO del resto intacto: m2 es ahora el message más viejo.
        assert_eq!(q[1].2, "m2");
        assert_eq!(q[q.len() - 1].2, format!("m{}", UI_EVENT_QUEUE_CAP + 1));
    }

    #[test]
    fn cap_pathological_all_closed_still_bounded() {
        let mut q: VecDeque<Event> = VecDeque::new();
        for i in 0..UI_EVENT_QUEUE_CAP {
            q.push_back(("closed".to_string(), i as i64, String::new()));
        }
        enforce_queue_cap(&mut q);
        q.push_back(("closed".to_string(), -1, String::new()));
        // Sin messages que sacrificar cae el más viejo: la cota nunca se excede.
        assert_eq!(q.len(), UI_EVENT_QUEUE_CAP);
        assert_eq!(q[0].1, 1);
    }

    #[test]
    fn under_cap_is_untouched() {
        let mut q: VecDeque<Event> = VecDeque::new();
        q.push_back(msg(0));
        enforce_queue_cap(&mut q);
        assert_eq!(q.len(), 1);
    }
}

#[cfg(test)]
mod mutf8_tests {
    use super::utf8_to_mutf8;

    #[test]
    fn mutf8_covers_ascii_nul_bmp_and_supplementary() {
        assert_eq!(utf8_to_mutf8("hi"), vec![b'h', b'i', 0]);
        // NUL interior → C0 80 (jamás un 0 crudo antes del terminador).
        assert_eq!(utf8_to_mutf8("a\0b"), vec![b'a', 0xC0, 0x80, b'b', 0]);
        // BMP (é = U+00E9) igual que UTF-8.
        assert_eq!(utf8_to_mutf8("é"), vec![0xC3, 0xA9, 0]);
        // Suplementario (U+1F600 😀) → par de surrogates CESU-8 (6 octetos), NO UTF-8 de 4.
        let grin = utf8_to_mutf8("😀");
        assert_eq!(grin.len(), 7);
        assert_eq!(&grin[..3], &[0xED, 0xA0, 0xBD]); // surrogate alto U+D83D
        assert_eq!(&grin[3..6], &[0xED, 0xB8, 0x80]); // surrogate bajo U+DE00
        assert_eq!(grin[6], 0);
    }
}

// ── Windows: ventana Win32 + WebView2 (M179, docs/windows.md W7c) ─────────────
//
// El espejo del backend GTK con las piezas de Windows. El hilo 1 (capturado por
// `run_main_loop`) inicializa COM en STA, registra las clases y corre el bucle de mensajes; toda
// operación de otro hilo viaja como closure en un `PostMessageW` a una ventana solo-mensajes (el
// `g_idle_add` de GTK). La ventana es Win32 puro (`CreateWindowExW`, menú por `AppendMenuW`,
// `WM_SIZE` reajusta el webview, `WM_DESTROY` emite `closed` una vez); el webview es WebView2 vía
// el crate `webview2-com` (los bindings COM y el loader estático de Microsoft — IDEAS §80: aquí
// sí se re-evaluó un crate), creado con `wait_for_async_operation`, que bombea mensajes hasta que
// el motor responde (como hace el ejemplo oficial; corre en el hilo 1, donde el bombeo recursivo
// es legal). El puente IPC es el mismo shim de mac/GTK con `window.chrome.webview.postMessage`
// en lugar del handler de WebKit; los mensajes llegan por `WebMessageReceived`. Diálogos por
// `IFileOpenDialog`/`IFileSaveDialog` (modales, en el hilo 1, sin plazo). Los datos del perfil
// del webview van a `%LOCALAPPDATA%\raylang\webview2` (junto al exe no siempre se puede escribir).
#[cfg(windows)]
mod win {
    use super::Win;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::AcceleratorKeyPressedEventHandler;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
    use webview2_com::{
        AddScriptToExecuteOnDocumentCreatedCompletedHandler, CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR,
        ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
        CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
        ContentLoadingEventHandler, DocumentTitleChangedEventHandler, ExecuteScriptCompletedHandler, FocusChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
        SourceChangedEventHandler, WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::System::Com::{IBindCtx, CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Common::COMDLG_FILTERSPEC, FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
        SHCreateItemFromParsingName, FOS_ALLOWMULTISELECT, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;

    const WM_RAY_DISPATCH: u32 = WM_APP + 1;
    /// Ids de comando de los items de menú (WM_COMMAND): a partir de 1000, uno por item.
    const MENU_ID_BASE: u16 = 1000;

    /// La ventana solo-mensajes del dispatcher (hwnd como usize), creada en `init_app`.
    static DISPATCHER: OnceLock<usize> = OnceLock::new();

    fn wide(s: &str) -> HSTRING {
        HSTRING::from(s.replace('\0', ""))
    }

    /// El estado de una ventana viva, colgado de `GWLP_USERDATA` (solo lo toca el hilo 1).
    struct WinCtx {
        id: i64,
        alive: Arc<AtomicBool>,
        controller: Option<ICoreWebView2Controller>,
        webview: Option<ICoreWebView2>,
        /// id de comando → tag del item de menú (para WM_COMMAND).
        menu_tags: HashMap<u16, String>,
        /// M183: atajos (código VK, con Shift, tag) — los atiende `AcceleratorKeyPressed` del
        /// webview, porque el teclado del webview NO llega a la ventana anfitriona.
        accels: Accels,
        /// M210: tamaño mínimo de la VENTANA (área cliente mínima + marco), para WM_GETMINMAXINFO;
        /// (0, 0) = sin mínimo.
        min_track: (i32, i32),
        /// M260: estilo y rectángulo previos a `fullscreen(true)`, para restaurarlos.
        fullscreen_saved: Option<(isize, RECT)>,
        /// M327: el color (COLORREF) con que se borra el fondo del HWND hasta que WebView2 pinta;
        /// `None` = el pincel de la clase (blanco).
        background: Option<u32>,
        /// ray-sublime #436: el id del script de sueltas registrado para los documentos nuevos
        /// (`None` = la ventana no acepta sueltas).
        drops_script: Option<String>,
        /// M441 (rayreq #316): dentro del bucle modal de mover/redimensionar (WM_ENTERSIZEMOVE …
        /// WM_EXITSIZEMOVE): el evento `frame` se emite al salir, no en cada paso.
        in_size_move: bool,
        /// M441: `frame` armado — a partir del final de `open` (crear y mostrar la ventana ya
        /// mandan WM_SIZE/WM_MOVE, y eso no es «el usuario la movió»).
        frame_armed: bool,
    }

    /// M441: el marco de una ventana — esquina del marco y tamaño del área cliente (como `frame`).
    unsafe fn frame_tuple(hwnd: HWND) -> (i64, i64, i64, i64) {
        let (mut outer, mut client) = (RECT::default(), RECT::default());
        // SAFETY: el llamador garantiza hwnd vivo en el hilo 1.
        unsafe {
            let _ = GetWindowRect(hwnd, &mut outer);
            let _ = GetClientRect(hwnd, &mut client);
        }
        (outer.left as i64, outer.top as i64, (client.right - client.left) as i64, (client.bottom - client.top) as i64)
    }

    /// M441: ("frame", id, "x,y,w,h") de esta ventana, si está armado, no está minimizada
    /// (Windows la manda a (−32000, −32000) con WM_MOVE) y el marco cambió.
    unsafe fn push_frame(hwnd: HWND, ctx: &WinCtx) {
        // SAFETY: hwnd vivo en el hilo 1 (el llamador).
        if !ctx.frame_armed || unsafe { IsIconic(hwnd) }.as_bool() {
            return;
        }
        super::push_frame_event(ctx.id, unsafe { frame_tuple(hwnd) });
    }

    /// M327: COLORREF (0x00BBGGRR) de un `#rrggbb`.
    fn colorref((r, g, b): (u8, u8, u8)) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    /// M327: el fondo por defecto de WebView2 (lo que muestra hasta que la página pinta), vía
    /// `ICoreWebView2Controller2` (runtime 1.0.774+; si el runtime es más viejo, se ignora).
    fn apply_webview_background(controller: &ICoreWebView2Controller, rgb: Option<(u8, u8, u8)>) {
        use windows::core::Interface;
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let (r, g, b) = rgb.unwrap_or((255, 255, 255));
            // SAFETY: interfaz viva en el hilo 1; el color se copia.
            let _ = unsafe { c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: r, G: g, B: b }) };
        }
    }

    unsafe extern "system" fn dispatcher_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_RAY_DISPATCH {
            // SAFETY: `wparam` es el Box de `on_main`, entregado una sola vez por el PostMessage.
            let f = unsafe { Box::from_raw(wparam.0 as *mut Box<dyn FnOnce() + Send>) };
            f();
            return LRESULT(0);
        }
        // SAFETY: reenvío estándar.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: GWLP_USERDATA es el Box<WinCtx> que puso `open_window` (o 0 antes de eso).
        let ctx_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WinCtx;
        match msg {
            // M210: tamaño mínimo — el SO consulta aquí antes de cada redimensionado.
            WM_GETMINMAXINFO => {
                if !ctx_ptr.is_null() {
                    // SAFETY: el ctx vive mientras la ventana; lparam es el MINMAXINFO del SO.
                    let ctx = unsafe { &*ctx_ptr };
                    if ctx.min_track != (0, 0) {
                        let mmi = lparam.0 as *mut MINMAXINFO;
                        unsafe {
                            (*mmi).ptMinTrackSize.x = ctx.min_track.0;
                            (*mmi).ptMinTrackSize.y = ctx.min_track.1;
                        }
                    }
                }
                LRESULT(0)
            }
            // #518: cambió algún ajuste del sistema (llega a cada ventana; el evento sale una vez).
            WM_SETTINGCHANGE => {
                super::reduce_transparency_changed();
                super::system_appearance_changed(); // #577
                // SAFETY: reenvío estándar.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_SIZE => {
                if !ctx_ptr.is_null() {
                    // SAFETY: el ctx vive mientras la ventana (se libera en WM_DESTROY, en este hilo).
                    let ctx = unsafe { &*ctx_ptr };
                    if let Some(c) = &ctx.controller {
                        let mut rc = RECT::default();
                        // SAFETY: llamadas Win32/COM sobre una ventana y un controlador vivos.
                        unsafe {
                            let _ = GetClientRect(hwnd, &mut rc);
                            let _ = c.SetBounds(rc);
                        }
                    }
                    // ray-surf #550: las vistas de esta ventana, a su sitio (marco y anclajes).
                    // SAFETY: hilo 1, ventana viva.
                    unsafe { layout_views(hwnd) };
                    // M441 (rayreq #316): maximizar/restaurar/`set_size` (fuera del arrastre) →
                    // `frame`; minimizada no (el marco no es útil).
                    if !ctx.in_size_move && wparam.0 as u32 != SIZE_MINIMIZED {
                        // SAFETY: hilo 1, ventana viva.
                        unsafe { push_frame(hwnd, ctx) };
                    }
                }
                LRESULT(0)
            }
            // M441 (rayreq #316): el arrastre (mover o redimensionar) emite UN `frame` al soltar.
            WM_ENTERSIZEMOVE => {
                if !ctx_ptr.is_null() {
                    // SAFETY: como arriba.
                    unsafe { (*ctx_ptr).in_size_move = true };
                }
                // SAFETY: reenvío estándar.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_EXITSIZEMOVE => {
                if !ctx_ptr.is_null() {
                    // SAFETY: como arriba.
                    unsafe {
                        (*ctx_ptr).in_size_move = false;
                        push_frame(hwnd, &*ctx_ptr);
                    }
                }
                // SAFETY: reenvío estándar.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // M441: `set_position`/`center` (fuera del arrastre) → `frame`.
            WM_MOVE => {
                if !ctx_ptr.is_null() {
                    // SAFETY: como arriba.
                    let ctx = unsafe { &*ctx_ptr };
                    if !ctx.in_size_move {
                        // SAFETY: hilo 1, ventana viva.
                        unsafe { push_frame(hwnd, ctx) };
                    }
                }
                // SAFETY: reenvío estándar.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as u16;
                if !ctx_ptr.is_null() {
                    // SAFETY: como arriba.
                    let ctx = unsafe { &*ctx_ptr };
                    if let Some(tag) = ctx.menu_tags.get(&id) {
                        // M255: un rol estándar actúa sobre esta ventana en vez de emitir el evento.
                        if let Some(role) = super::EditRole::from_tag(tag) {
                            match role.cdp_key() {
                                // SAFETY: hilo 1, ventana viva (estamos en su WndProc).
                                None => unsafe { let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)); },
                                Some(key) => {
                                    // A la página que tuvo el foco por última vez: la de una vista
                                    // de esta ventana, o la de la ventana.
                                    // SAFETY: hilo 1, ventana viva (estamos en su WndProc).
                                    match unsafe { focused_page(hwnd) } {
                                        Some(wv) => send_edit_command(&wv, key),
                                        None => {
                                            if let Some(wv) = &ctx.webview {
                                                send_edit_command(wv, key);
                                            }
                                        }
                                    }
                                }
                            }
                            return LRESULT(0);
                        }
                        super::push_event("menu", ctx.id, tag);
                        return LRESULT(0);
                    }
                }
                // SAFETY: reenvío estándar.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // M252: la ventana pasa a activa → ("focused", id, "").
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) != 0 && !ctx_ptr.is_null() {
                    // SAFETY: como arriba.
                    let ctx = unsafe { &*ctx_ptr };
                    super::push_event("focused", ctx.id, "");
                }
                // SAFETY: reenvío estándar.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // M327: el fondo del HWND del color del tema mientras WebView2 arranca (~100 ms en
            // blanco, si no); sin color, el borrado por defecto.
            WM_ERASEBKGND => {
                if !ctx_ptr.is_null() {
                    // SAFETY: como arriba; el HDC viene en wparam durante este mensaje.
                    let color = unsafe { (*ctx_ptr).background };
                    if let Some(c) = color {
                        use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};
                        unsafe {
                            let hdc = HDC(wparam.0 as *mut _);
                            let mut rc = RECT::default();
                            let _ = GetClientRect(hwnd, &mut rc);
                            let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(c));
                            FillRect(hdc, &rc, brush);
                            let _ = DeleteObject(brush.into());
                        }
                        return LRESULT(1);
                    }
                }
                // SAFETY: reenvío estándar.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_CLOSE => {
                // M257: el cierre pedido por el usuario (X, Alt+F4) — con `intercept_close`
                // emite `close_requested` y no destruye; `close(h)` va por DestroyWindow directo.
                if !ctx_ptr.is_null() {
                    // SAFETY: como arriba.
                    let ctx = unsafe { &*ctx_ptr };
                    if super::close_requested(ctx.id) {
                        return LRESULT(0);
                    }
                }
                // SAFETY: destruir la ventana dispara WM_DESTROY, que hace la limpieza.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                if !ctx_ptr.is_null() {
                    // SAFETY: recupera y suelta el Box puesto por `open_window`; el puntero se
                    // pone a 0 para que nadie lo vuelva a leer.
                    unsafe {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        let was_view = view_layouts().lock().unwrap().remove(&(hwnd.0 as usize)).is_some();
                        // El foco apuntado: el de esta ventana (clave) y el que señalaba a esta
                        // vista (valor).
                        last_focus().lock().unwrap().retain(|root, page| *root != hwnd.0 as usize && *page != hwnd.0 as usize);
                        let ctx = Box::from_raw(ctx_ptr);
                        // Un solo `closed` por ventana. Si la cerró el programa (`close(h)`), ya lo
                        // emitió y su fila ya no está: aquí no se repite (antes salía dos veces).
                        // Si la cerró el usuario, sale ahora, con sus vistas por delante; y una
                        // vista destruida con su ventana ya quedó marcada por ella.
                        if ctx.alive.swap(false, Ordering::SeqCst) && !super::window_gone(ctx.id) {
                            if super::windows().lock().unwrap().contains_key(&ctx.id) {
                                super::mark_closed(ctx.id);
                            } else if !was_view {
                                // La ventana se destruyó antes de que su apertura la registrara
                                // (el usuario la cerró mientras arrancaba WebView2): el programa
                                // recibirá su handle y debe recibir también su `closed`.
                                super::push_event("closed", ctx.id, "");
                            }
                        }
                        if let Some(c) = &ctx.controller {
                            let _ = c.Close();
                        }
                    }
                }
                barless().lock().unwrap().remove(&(hwnd.0 as usize));
                if let Some(table) = accel_tables().lock().unwrap().remove(&(hwnd.0 as usize)) {
                    // SAFETY: tabla propia creada en build_menubar; nadie la usa tras quitarla del mapa.
                    unsafe {
                        let _ = DestroyAcceleratorTable(HACCEL(table as *mut _));
                    }
                }
                LRESULT(0)
            }
            // SAFETY: reenvío estándar.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Hilo 1: COM en STA, las dos clases de ventana y la ventana del dispatcher.
    pub(super) fn init_app() -> Result<(), String> {
        // SAFETY: llamadas Win32 sin punteros propios salvo las estructuras de clase, vivas
        // durante el registro (Windows las copia).
        unsafe {
            // S_FALSE (ya inicializado) y RPC_E_CHANGED_MODE no son fatales para lo que sigue.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let instance = GetModuleHandleW(None).map_err(|e| format!("ui: GetModuleHandle: {e}"))?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                lpszClassName: windows::core::w!("RayUiWindow"),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            super::reduce_transparency_baseline();
            super::system_appearance_baseline();
            if RegisterClassW(&wc) == 0 {
                return Err(format!("ui: could not register the window class: {}", windows::core::Error::from_thread()));
            }
            let dc = WNDCLASSW {
                lpfnWndProc: Some(dispatcher_proc),
                hInstance: instance.into(),
                lpszClassName: windows::core::w!("RayUiDispatcher"),
                ..Default::default()
            };
            if RegisterClassW(&dc) == 0 {
                return Err(format!("ui: could not register the dispatcher class: {}", windows::core::Error::from_thread()));
            }
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                windows::core::w!("RayUiDispatcher"),
                windows::core::w!("ray dispatcher"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| format!("ui: could not create the dispatcher window: {e}"))?;
            let _ = DISPATCHER.set(hwnd.0 as usize);
        }
        Ok(())
    }

    /// El bucle de mensajes del hilo 1 — no retorna (WM_QUIT jamás se publica: cerrar una
    /// ventana no cierra el programa; eso lo decide el programa).
    pub(super) fn run_app() {
        let mut msg = MSG::default();
        loop {
            // SAFETY: bucle de mensajes estándar en el hilo que posee las ventanas.
            unsafe {
                let r = GetMessageW(&mut msg, None, 0, 0).0;
                if r == -1 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                }
                if r == 0 {
                    continue; // WM_QUIT ajeno: el bucle sigue (el programa manda)
                }
                // M183: los atajos de menú (Ctrl+X) de la ventana raíz del mensaje — el teclado
                // lo recibe el hijo de WebView2, así que se sube a la raíz.
                if msg.message == WM_KEYDOWN || msg.message == WM_SYSKEYDOWN {
                    let root = GetAncestor(msg.hwnd, GA_ROOT);
                    let table = accel_tables().lock().unwrap().get(&(root.0 as usize)).copied();
                    if let Some(t) = table {
                        if TranslateAcceleratorW(root, HACCEL(t as *mut _), &msg) != 0 {
                            continue;
                        }
                    }
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);

            }
        }
    }

    /// Despacha `f` al hilo 1 (un `PostMessageW` con el Box; el dispatcher lo ejecuta).
    fn on_main(f: impl FnOnce() + Send + 'static) {
        let Some(&hwnd) = DISPATCHER.get() else { return };
        let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
        let ptr = Box::into_raw(boxed);
        // SAFETY: el puntero viaja al dispatcher, que lo recupera con from_raw una sola vez; si
        // el PostMessage falla, se libera aquí.
        unsafe {
            if PostMessageW(Some(HWND(hwnd as *mut _)), WM_RAY_DISPATCH, WPARAM(ptr as usize), LPARAM(0)).is_err() {
                drop(Box::from_raw(ptr));
            }
        }
    }
    /// Despacha al hilo 1 y ESPERA el resultado, con plazo (espejo de mac/GTK).
    pub(super) fn on_main_sync<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
        let slot = Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let slot2 = slot.clone();
        on_main(move || {
            *slot2.0.lock().unwrap() = Some(f());
            slot2.1.notify_all();
        });
        // La creación del entorno de WebView2 tarda en frío (arranca msedgewebview2).
        // 1.7.0: 60 s — crear el entorno de WebView2 en un runner cargado (dos builds nativos en paralelo)
        // superaba los 15 s y `ui.open` fallaba con "the main thread did not respond" en el humo de CI.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut got = slot.0.lock().unwrap();
        loop {
            if let Some(r) = got.take() {
                return r;
            }
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            if rem.is_zero() {
                return Err("ui: the main thread did not respond".to_string());
            }
            got = slot.1.wait_timeout(got, rem).unwrap().0;
        }
    }
    /// Como `on_main_sync` pero SIN plazo — los diálogos modales esperan al usuario.
    fn on_main_sync_wait<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
        let slot = Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let slot2 = slot.clone();
        on_main(move || {
            *slot2.0.lock().unwrap() = Some(f());
            slot2.1.notify_all();
        });
        let mut got = slot.0.lock().unwrap();
        loop {
            if let Some(r) = got.take() {
                return r;
            }
            got = slot.1.wait(got).unwrap();
        }
    }

    /// Los menús declarados hasta ahora — como en GTK, el menú es POR VENTANA: cada
    /// `open_window` construye el suyo de estos specs (aplican a las ventanas abiertas DESPUÉS
    /// de `ui.menu()`). Un menú declarado: (título, items (tag, label, atajo)). M183: el atajo
    /// (`shortcut` de MenuItem, un carácter; mayúscula = con Shift) se muestra como `Ctrl+X` y va
    /// a la tabla de aceleradores de la ventana.
    type MenuSpec = (String, Vec<super::MenuItemSpec>);
    fn menu_specs() -> &'static std::sync::Mutex<Vec<MenuSpec>> {
        static SPECS: OnceLock<std::sync::Mutex<Vec<MenuSpec>>> = OnceLock::new();
        SPECS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
    }
    /// M236: `position` (-1 = al final) inserta el spec en la barra de las ventanas que se abran
    /// después (la barra de Windows es por ventana, como la de GTK).
    pub(super) fn add_menu(title: &str, position: i64, items: &[super::MenuItemSpec]) -> Result<(), String> {
        let spec: MenuSpec = (title.to_string(), items.to_vec());
        let mut specs = menu_specs().lock().unwrap();
        if position < 0 || position as usize >= specs.len() {
            specs.push(spec);
        } else {
            specs.insert(position as usize, spec);
        }
        Ok(())
    }

    /// M236: tag → (hwnd, id de comando) de cada ventana que construyó el item, para
    /// `set_menu_item` (las ventanas muertas se saltan con `IsWindow`).
    type TagItems = HashMap<String, Vec<(usize, u16)>>;

    /// M250: reemplaza el spec del menú `title` (ventanas futuras) y reconstruye la barra de
    /// cada ventana viva en el hilo 1: barra y tabla de aceleradores nuevas, `WinCtx` al día
    /// (tags y atajos) y la barra vieja destruida.
    /// #252: el título en la tabla de menús y las barras reconstruidas (como `replace_menu`).
    pub(super) fn rename_menu(old: &str, new: &str) -> Result<(), String> {
        {
            let mut specs = menu_specs().lock().unwrap();
            if specs.iter().any(|(t, _)| t == new) {
                return Err(format!("ui: there is already a menu titled '{new}'"));
            }
            let Some(entry) = specs.iter_mut().find(|(t, _)| t == old) else {
                return Err(format!("ui: no menu titled '{old}'"));
            };
            entry.0 = new.to_string();
        }
        rebuild_bars()
    }

    pub(super) fn replace_menu(title: &str, items: &[super::MenuItemSpec]) -> Result<(), String> {
        {
            let mut specs = menu_specs().lock().unwrap();
            let Some(entry) = specs.iter_mut().find(|(t, _)| t == title) else {
                return Err(format!("ui: no menu titled '{title}'"));
            };
            entry.1 = items.to_vec();
        }
        rebuild_bars()
    }

    /// Rehace, de los specs vigentes, la barra (o solo los atajos) de cada ventana viva.
    fn rebuild_bars() -> Result<(), String> {
        on_main_sync(move || {
            let mut hwnds: Vec<usize> = items_by_tag().lock().unwrap().values().flatten().map(|(h, _)| *h).collect();
            // Las ventanas sin barra también renuevan sus atajos.
            hwnds.extend(barless().lock().unwrap().iter().copied());
            hwnds.sort_unstable();
            hwnds.dedup();
            for h in hwnds {
                let hwnd = HWND(h as *mut _);
                // SAFETY: ventanas propias (IsWindow descarta las destruidas); todo en el hilo 1.
                unsafe {
                    if !IsWindow(Some(hwnd)).as_bool() {
                        continue;
                    }
                    {
                        let mut reg = items_by_tag().lock().unwrap();
                        for v in reg.values_mut() {
                            v.retain(|(hh, _)| *hh != h);
                        }
                        reg.retain(|_, v| !v.is_empty());
                    }
                    let old_menu = GetMenu(hwnd);
                    if let Some(table) = accel_tables().lock().unwrap().remove(&h) {
                        let _ = DestroyAcceleratorTable(HACCEL(table as *mut _));
                    }
                    let (menu_tags, accels) = build_menubar(hwnd);
                    let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                    if !ctx_ptr.is_null() {
                        (*ctx_ptr).menu_tags = menu_tags;
                        (*ctx_ptr).accels = accels;
                    }
                    let _ = DrawMenuBar(hwnd);
                    if !old_menu.is_invalid() {
                        let _ = DestroyMenu(old_menu);
                    }
                }
            }
            Ok(())
        })
    }
    fn items_by_tag() -> &'static std::sync::Mutex<TagItems> {
        static M: OnceLock<std::sync::Mutex<TagItems>> = OnceLock::new();
        M.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
    }

    /// ray-daw #434: el texto de un item por tag — se cambia en los specs (ventanas futuras) y
    /// en los items vivos, sin rehacer el menú: estado y atajos se conservan.
    pub(super) fn set_menu_title(tag: &str, title: &str) -> Result<(), String> {
        // El texto vivo lleva el atajo detrás de un tabulador, como al construir el menú.
        let mut shortcut: Option<String> = None;
        let mut shown = String::new();
        for (_, items) in menu_specs().lock().unwrap().iter_mut() {
            super::MenuItemSpec::each_mut(items, &mut |it| {
                if it.tag == tag {
                    it.label = title.to_string();
                    if shortcut.is_none() {
                        shown = it.shortcut_label.clone();
                    }
                    shortcut.get_or_insert_with(|| it.shortcut.clone());
                }
            });
        }
        let Some(shortcut) = shortcut else {
            return Err(format!("ui: no menu item with tag '{tag}'"));
        };
        if !items_by_tag().lock().unwrap().contains_key(tag) {
            return Ok(());
        }
        let tag = tag.to_string();
        let label = item_text(title, &shortcut, &shown);
        on_main_sync(move || {
            let text = wide(&label);
            // Los ids se leen AQUÍ, en el hilo 1: una reconstrucción de barras los renumera.
            let live = items_by_tag().lock().unwrap().get(&tag).cloned().unwrap_or_default();
            // SAFETY: handles de ventanas propias; IsWindow descarta las ya destruidas. Solo se
            // cambia la cadena del item (MIIM_STRING): estado, icono y acelerador se conservan.
            unsafe {
                for (hwnd, id) in live {
                    let hwnd = HWND(hwnd as *mut _);
                    if !IsWindow(Some(hwnd)).as_bool() {
                        continue;
                    }
                    let menu = GetMenu(hwnd);
                    if menu.is_invalid() {
                        continue;
                    }
                    let info = MENUITEMINFOW {
                        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_STRING,
                        dwTypeData: windows::core::PWSTR(text.as_ptr() as *mut u16),
                        ..Default::default()
                    };
                    let _ = SetMenuItemInfoW(menu, id as u32, false, &info);
                    let _ = DrawMenuBar(hwnd);
                }
            }
            Ok(())
        })
    }

    /// M236: estado por tag — en los specs (ventanas futuras) y en las barras vivas.
    pub(super) fn set_menu_item(tag: &str, enabled: bool, checked: bool) -> Result<(), String> {
        let tag = tag.to_string();
        let mut known = false;
        // ¿Hay en una barra un item con este tag que pueda llevar marca? (No la cabecera de un
        // submenú, ni un item que solo vive en un menú contextual.)
        let mut can_gain_check = false;
        for (_, items) in menu_specs().lock().unwrap().iter_mut() {
            super::MenuItemSpec::each_mut(items, &mut |it| {
                if it.tag == tag {
                    it.enabled = enabled;
                    it.checked = checked && !it.submenu;
                    known = true;
                    can_gain_check |= !it.submenu;
                }
            });
        }
        let any_live = items_by_tag().lock().unwrap().contains_key(&tag);
        if !known && !any_live {
            return Err(format!("ui: no menu item with tag '{tag}'"));
        }
        if !any_live {
            return Ok(());
        }
        on_main_sync(move || {
            // Los ids se leen AQUÍ, en el hilo 1: una reconstrucción de barras los renumera.
            let live = items_by_tag().lock().unwrap().get(&tag).cloned().unwrap_or_default();
            // La marca solo se toca en un item que puede llevarla (no la cabecera de un submenú).
            let mark = checked && can_gain_check;
            let mut column_restored: Vec<usize> = Vec::new();
            // SAFETY: handles de ventanas propias; IsWindow descarta las ya destruidas.
            unsafe {
                for (hwnd, id) in live {
                    let hwnd = HWND(hwnd as *mut _);
                    if !IsWindow(Some(hwnd)).as_bool() {
                        continue;
                    }
                    let menu = GetMenu(hwnd);
                    if menu.is_invalid() {
                        continue;
                    }
                    let _ = EnableMenuItem(menu, id as u32, MF_BYCOMMAND | if enabled { MF_ENABLED } else { MF_GRAYED });
                    if mark && !column_restored.contains(&(hwnd.0 as usize)) {
                        column_restored.push(hwnd.0 as usize);
                        // ray-sublime #509: una barra sin ningún item marcado nace sin columna
                        // de marcas (`MNS_NOCHECK`); el primero que se marca la repone.
                        let info = MENUINFO {
                            cbSize: std::mem::size_of::<MENUINFO>() as u32,
                            fMask: MIM_STYLE | MIM_APPLYTOSUBMENUS,
                            ..Default::default()
                        };
                        let _ = SetMenuInfo(menu, &info);
                    }
                    let _ = CheckMenuItem(menu, id as u32, (MF_BYCOMMAND | if mark { MF_CHECKED } else { MF_UNCHECKED }).0);
                    let _ = DrawMenuBar(hwnd);
                }
            }
            Ok(())
        })
    }

    /// El texto de un item como lo pinta Win32: el título y, tras un tabulador, el atajo real
    /// o, si no lo hay, el texto de atajo que no enlaza nada (#511).
    fn item_text(title: &str, shortcut: &str, shortcut_label: &str) -> String {
        match accel_for(shortcut, 0) {
            Some((text, _)) => format!("{title}\t{text}"),
            None if !shortcut_label.is_empty() => format!("{title}\t{shortcut_label}"),
            None => title.to_string(),
        }
    }

    /// El atajo de un item (`shortcut` de un carácter) como (texto para el menú, ACCEL). Minúscula
    /// → Ctrl+X; mayúscula → Ctrl+Shift+X. Solo letras y dígitos (los códigos VK coinciden con el
    /// ASCII en mayúsculas); otra cosa se ignora.
    fn accel_for(key: &str, cmd: u16) -> Option<(String, ACCEL)> {
        use super::ChordKey as K;
        let ch = super::parse_chord(key)?;
        let vk: u16 = match ch.key {
            K::Char(c) if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u16,
            K::Char(_) => return None, // signos: sin código VK portable
            K::F(n) => 0x70 + (n as u16 - 1),
            K::Enter => 0x0D,
            K::Escape => 0x1B,
            K::Tab => 0x09,
            K::Space => 0x20,
            K::Backspace => 0x08,
            K::Delete => 0x2E,
            K::Up => 0x26,
            K::Down => 0x28,
            K::Left => 0x25,
            K::Right => 0x27,
            K::Home => 0x24,
            K::End => 0x23,
            K::PageUp => 0x21,
            K::PageDown => 0x22,
        };
        let mut fvirt = FVIRTKEY;
        if ch.cmd || ch.ctrl { fvirt |= FCONTROL; }
        if ch.alt { fvirt |= FALT; }
        if ch.shift { fvirt |= FSHIFT; }
        Some((super::chord_label(&ch, "Ctrl"), ACCEL { fVirt: fvirt, key: vk, cmd }))
    }

    /// hwnd (usize) → HACCEL (como isize) de cada ventana viva con aceleradores; lo consulta el
    /// bucle de mensajes (`TranslateAcceleratorW` sobre la ventana raíz del mensaje).
    fn accel_tables() -> &'static std::sync::Mutex<HashMap<usize, isize>> {
        static T: OnceLock<std::sync::Mutex<HashMap<usize, isize>>> = OnceLock::new();
        T.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
    }

    /// Construye la barra de menús de una ventana nueva a partir de los specs; devuelve el mapa
    /// id de comando → tag. Corre en el hilo 1. M183: los items con atajo muestran `Ctrl+X` y
    /// alimentan la tabla de aceleradores de la ventana; la barra va sin la columna de check
    /// (`MNS_NOCHECK`: `MenuItem` no tiene `checked`/`icon`, y el hueco vacío se veía como sangría).
    /// (código VK, ctrl, alt, shift, tag) de cada atajo de la ventana.
    type Accels = Vec<(u16, bool, bool, bool, String)>;
    /// Añade los items de `specs` a `popup` (submenú de la barra, o menú contextual — M259):
    /// atajos como texto (+ acelerador salvo roles, M255), estado, icono .bmp, registro por tag.
    unsafe fn append_items(
        popup: HMENU,
        specs: &[super::MenuItemSpec],
        hwnd: HWND,
        tags: &mut HashMap<u16, String>,
        keys: &mut Accels,
        accels: &mut Vec<ACCEL>,
        next_id: &mut u16,
    ) {
        // SAFETY: menú propio recién creado; Windows lo posee al asignarse a la ventana/mostrarse.
        unsafe {
            for spec in specs {
                if spec.is_separator() {
                    let _ = AppendMenuW(popup, MF_SEPARATOR, 0, PCWSTR::null());
                    continue;
                }
                // ray-daw #453: un submenú es un popup propio colgado con MF_POPUP (no lleva id
                // de comando); sus items se añaden con esta misma función.
                if spec.submenu {
                    let Ok(sub) = CreatePopupMenu() else { continue };
                    append_items(sub, &spec.children, hwnd, tags, keys, accels, next_id);
                    let mut flags = MF_POPUP;
                    if !spec.enabled { flags |= MF_GRAYED; }
                    let _ = AppendMenuW(popup, flags, sub.0 as usize, PCWSTR(wide(&spec.label).as_ptr()));
                    // Con tag, la cabecera recibe un id propio (por posición: AppendMenuW le dejó
                    // el HMENU como id) y se registra como cualquier item, para que
                    // `set_menu_item` la habilite o deshabilite en vivo. No entra en `tags`: una
                    // cabecera no emite WM_COMMAND.
                    if !spec.tag.is_empty() {
                        let pos = GetMenuItemCount(Some(popup)) - 1;
                        if pos >= 0 {
                            let info = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_ID, wID: *next_id as u32, ..Default::default() };
                            if SetMenuItemInfoW(popup, pos as u32, true, &info).is_ok() {
                                items_by_tag().lock().unwrap().entry(spec.tag.clone()).or_default().push((hwnd.0 as usize, *next_id));
                                *next_id = next_id.wrapping_add(1);
                            }
                        }
                    }
                    continue;
                }
                // M255: el atajo de un rol estándar se MUESTRA pero no se registra como
                // acelerador — la tecla debe seguir llegando al webview, que ya la atiende
                // de forma nativa (interceptarla rompería el Ctrl+C real).
                let is_role = spec.edit_role().is_some();
                if !is_role && let Some((_, accel)) = accel_for(&spec.shortcut, *next_id) {
                    keys.push((accel.key, (accel.fVirt & FCONTROL).0 != 0, (accel.fVirt & FALT).0 != 0, (accel.fVirt & FSHIFT).0 != 0, spec.tag.clone()));
                    accels.push(accel);
                }
                let label = item_text(&spec.label, &spec.shortcut, &spec.shortcut_label);
                let mut flags = MF_STRING;
                if !spec.enabled { flags |= MF_GRAYED; }
                if spec.checked { flags |= MF_CHECKED; }
                let _ = AppendMenuW(popup, flags, *next_id as usize, PCWSTR(wide(&label).as_ptr()));
                // M236: icono — solo .bmp por LoadImageW (otros formatos se ignoran, documentado).
                if spec.icon.to_ascii_lowercase().ends_with(".bmp")
                    && !BUILDING_HIDDEN_BAR.load(Ordering::SeqCst)
                    && let Ok(h) = LoadImageW(None, PCWSTR(wide(&spec.icon).as_ptr()), IMAGE_BITMAP, 16, 16, LR_LOADFROMFILE)
                {
                    let mut info = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_BITMAP, ..Default::default() };
                    info.hbmpItem = windows::Win32::Graphics::Gdi::HBITMAP(h.0);
                    let _ = SetMenuItemInfoW(popup, *next_id as u32, false, &info);
                }
                items_by_tag().lock().unwrap().entry(spec.tag.clone()).or_default().push((hwnd.0 as usize, *next_id));
                tags.insert(*next_id, spec.tag.clone());
                *next_id = next_id.wrapping_add(1);
            }
        }
    }

    /// ray-daw #453: avisa al shell de un documento abierto (`SHAddToRecentDocs`: la Jump List de
    /// la app y «Recientes»). De cortesía; el shell ignora lo que no puede asociar.
    pub(super) fn recent_note(path: &str) {
        let w = wide(path);
        // SAFETY: SHARD_PATHW con un puntero a una ruta UTF-16 terminada en NUL, viva en la llamada.
        unsafe { windows::Win32::UI::Shell::SHAddToRecentDocs(windows::Win32::UI::Shell::SHARD_PATHW.0 as u32, Some(w.as_ptr() as *const core::ffi::c_void)) };
    }

    /// M259: ids de comando de los menús CONTEXTUALES (rango propio, cíclico: un popup vive lo
    /// que está abierto y sus ids se purgan al cerrarse).
    const POPUP_ID_BASE: u16 = 40000;
    static POPUP_NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(POPUP_ID_BASE);

    /// M259: menú contextual en la posición del cursor (`TrackPopupMenuEx` sin RETURNCMD: la
    /// elección llega como WM_COMMAND a la ventana, igual que la barra). Bloquea el hilo 1 mientras
    /// está abierto (es un bucle modal del sistema); al cerrarse se purgan sus tags.
    pub(super) fn popup_menu(hwnd: usize, alive: Arc<AtomicBool>, items: &[super::MenuItemSpec]) {
        let items = items.to_vec();
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: hilo 1; el ctx vive mientras `alive` (WM_DESTROY lo apaga antes de liberar).
            unsafe {
                let hwnd = HWND(hwnd as *mut _);
                let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                if ctx_ptr.is_null() {
                    return;
                }
                let ctx = &mut *ctx_ptr;
                let Ok(popup) = CreatePopupMenu() else { return };
                // Un id por item elegible, también los de los submenús (#453).
                let mut n = 0u16;
                super::MenuItemSpec::each(&items, &mut |it| {
                    if !it.is_separator() && !it.submenu {
                        n += 1;
                    }
                });
                let mut first = POPUP_NEXT.fetch_add(n, Ordering::Relaxed);
                if first < POPUP_ID_BASE || first.wrapping_add(n) < first {
                    POPUP_NEXT.store(POPUP_ID_BASE + n, Ordering::Relaxed);
                    first = POPUP_ID_BASE;
                }
                let mut next_id = first;
                let (mut keys, mut accels) = (Vec::new(), Vec::new());
                append_items(popup, &items, hwnd, &mut ctx.menu_tags, &mut keys, &mut accels, &mut next_id);
                let mut pt = windows::Win32::Foundation::POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetForegroundWindow(hwnd);
                let _ = TrackPopupMenuEx(popup, (TPM_LEFTALIGN | TPM_RIGHTBUTTON).0, pt.x, pt.y, hwnd, None);
                let _ = DestroyMenu(popup);
                // El WM_COMMAND de la elección ya se entregó (sin RETURNCMD llega durante la llamada).
                for id in first..next_id {
                    ctx.menu_tags.remove(&id);
                }
                let mut reg = items_by_tag().lock().unwrap();
                for v in reg.values_mut() {
                    v.retain(|(h, id)| !(*h == hwnd.0 as usize && (first..next_id).contains(id)));
                }
                reg.retain(|_, v| !v.is_empty());
            }
        });
    }

    /// ray-sublime #508: las ventanas sin barra de menús (un panel, una con dueña, `menu_bar =
    /// "hide"`). Conservan los atajos: la tabla de tags y la de aceleradores se construyen igual.
    fn barless() -> &'static std::sync::Mutex<std::collections::HashSet<usize>> {
        static B: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<usize>>> = std::sync::OnceLock::new();
        B.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
    }

    /// `build_menubar` está construyendo (hilo 1) un menú que no se va a mostrar.
    static BUILDING_HIDDEN_BAR: AtomicBool = AtomicBool::new(false);

    /// Construye la barra de los specs vigentes con sus tags y aceleradores. Una ventana de
    /// `barless()` no la muestra: el menú se destruye tras sacar de él los atajos.
    unsafe fn build_menubar(hwnd: HWND) -> (HashMap<u16, String>, Accels) {
        let attach = !barless().lock().unwrap().contains(&(hwnd.0 as usize));
        let mut tags = HashMap::new();
        let mut keys: Accels = Vec::new();
        let specs = menu_specs().lock().unwrap().clone();
        if specs.is_empty() {
            return (tags, keys);
        }
        let mut accels: Vec<ACCEL> = Vec::new();
        // SAFETY: menús propios recién creados; Windows los posee en cuanto se asignan a la ventana.
        unsafe {
            let Ok(bar) = CreateMenu() else { return (tags, keys) };
            let mut next_id = MENU_ID_BASE;
            let mut any_check = false;
            for (_, items) in &specs {
                super::MenuItemSpec::each(items, &mut |it| any_check |= it.checked || !it.icon.is_empty());
            }
            // El menú de una ventana sin barra se destruye al final: sus iconos no se cargan.
            BUILDING_HIDDEN_BAR.store(!attach, Ordering::SeqCst);
            for (title, items) in specs {
                let Ok(popup) = CreatePopupMenu() else { continue };
                append_items(popup, &items, hwnd, &mut tags, &mut keys, &mut accels, &mut next_id);
                let _ = AppendMenuW(bar, MF_POPUP, popup.0 as usize, PCWSTR(wide(&title).as_ptr()));
            }
            if !any_check {
                let info = MENUINFO {
                    cbSize: std::mem::size_of::<MENUINFO>() as u32,
                    fMask: MIM_STYLE | MIM_APPLYTOSUBMENUS,
                    dwStyle: MNS_NOCHECK,
                    ..Default::default()
                };
                let _ = SetMenuInfo(bar, &info);
            }
            BUILDING_HIDDEN_BAR.store(false, Ordering::SeqCst);
            if attach {
                let _ = SetMenu(hwnd, Some(bar));
            } else {
                let _ = DestroyMenu(bar);
                let h = hwnd.0 as usize;
                let mut reg = items_by_tag().lock().unwrap();
                for v in reg.values_mut() {
                    v.retain(|(hh, _)| *hh != h);
                }
                reg.retain(|_, v| !v.is_empty());
            }
            if !accels.is_empty() {
                if let Ok(table) = CreateAcceleratorTableW(&accels) {
                    accel_tables().lock().unwrap().insert(hwnd.0 as usize, table.0 as isize);
                }
            }
        }
        (tags, keys)
    }

    /// El shim IPC de mac/GTK con el transporte de WebView2.
    fn shim() -> String {
        super::RAY_JS_SHIM.replace("window.webkit.messageHandlers.ray.postMessage(", "window.chrome.webview.postMessage(")
    }

    /// La carpeta de datos del perfil de WebView2 (escribible; junto al exe no siempre lo es).
    fn user_data_folder() -> String {
        let base = std::env::var("LOCALAPPDATA").or_else(|_| std::env::var("TEMP")).unwrap_or_else(|_| ".".to_string());
        let dir = format!("{base}\\raylang\\webview2");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// Crea el entorno y el controlador de WebView2 sobre `hwnd`, en el hilo 1 (bombea mensajes
    /// hasta que el motor responde), y deja el webview navegando a `url` con el shim inyectado.
    unsafe fn attach_webview(hwnd: HWND, id: i64, url: &str) -> Result<(ICoreWebView2Controller, ICoreWebView2), String> {
        let folder = wide(&user_data_folder());
        // M228: el esquema `ray://` se registra en las OPCIONES del entorno (WebView2 ≥ 112; con un
        // runtime más viejo la interfaz Options4 no existe y el esquema simplemente no se sirve).
        // `has_authority_component` → `ray://app/x` se parsea con host `app`; sin
        // `allowed_origins` solo las páginas del propio esquema pueden pedirle (seguridad).
        let options: ICoreWebView2EnvironmentOptions = {
            let o = webview2_com::CoreWebView2EnvironmentOptions::default();
            let reg = webview2_com::CoreWebView2CustomSchemeRegistration::new(super::scheme::SCHEME.to_string());
            // SAFETY: los setters escriben celdas propias antes de compartir el objeto con COM.
            unsafe {
                reg.set_treat_as_secure(true);
                reg.set_has_authority_component(true);
                let regi: ICoreWebView2CustomSchemeRegistration = reg.into();
                o.set_scheme_registrations(vec![Some(regi)]);
            }
            o.into()
        };
        let environment = {
            let (tx, rx) = std::sync::mpsc::channel();
            CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    // SAFETY: llamada del loader de WebView2 con el handler del crate.
                    unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), PCWSTR(folder.as_ptr()), &options, &handler) }
                        .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |error_code, environment: Option<ICoreWebView2Environment>| {
                    error_code?;
                    let _ = tx.send(environment);
                    Ok(())
                }),
            )
            .map_err(|e| format!("ui: WebView2 environment: {e} (is the WebView2 Runtime installed?)"))?;
            rx.recv().ok().flatten().ok_or_else(|| "ui: WebView2 environment: no environment".to_string())?
        };
        let controller = {
            let (tx, rx) = std::sync::mpsc::channel();
            let env = environment.clone();
            CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    // SAFETY: entorno vivo; `hwnd` es la ventana recién creada en este hilo.
                    unsafe { env.CreateCoreWebView2Controller(hwnd, &handler) }.map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |error_code, controller: Option<ICoreWebView2Controller>| {
                    error_code?;
                    let _ = tx.send(controller);
                    Ok(())
                }),
            )
            .map_err(|e| format!("ui: WebView2 controller: {e}"))?;
            rx.recv().ok().flatten().ok_or_else(|| "ui: WebView2 controller: no controller".to_string())?
        };
        // SAFETY: controlador y ventana vivos, en el hilo 1.
        let webview = unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let _ = controller.SetBounds(rc);
            let _ = controller.SetIsVisible(true);
            controller.CoreWebView2().map_err(|e| format!("ui: WebView2: {e}"))?
        };
        // M231: DevTools (F12 / "Inspeccionar") solo en dev — WebView2 las trae ENCENDIDAS por
        // defecto, así que en producción se apagan explícitamente.
        // SAFETY: webview vivo en el hilo 1.
        unsafe {
            if let Ok(settings) = webview.Settings() {
                let _ = settings.SetAreDevToolsEnabled(super::devtools_enabled());
            }
        }
        // El shim, antes de que cargue cualquier documento (fire-and-forget: no se espera el id).
        // ray-surf #529: con el puente apagado la página no recibe `window.ray`.
        if super::injects_shim(id) {
            let js = wide(&shim());
            let wv = webview.clone();
            let _ = AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    // SAFETY: webview vivo; el script se copia dentro de la llamada.
                    unsafe { wv.AddScriptToExecuteOnDocumentCreated(PCWSTR(js.as_ptr()), &handler) }.map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(|error_code, _id: String| error_code),
            );
        }
        // ray-surf #528: el script del programa, tras el shim y antes que los de la página, y la
        // carga de la página como eventos de la ventana.
        let (page_events, user_script) = super::page_setup(id);
        if !user_script.is_empty() {
            let js = wide(&super::user_script_source(&user_script));
            let wv = webview.clone();
            let _ = AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    // SAFETY: webview vivo; el script se copia dentro de la llamada.
                    unsafe { wv.AddScriptToExecuteOnDocumentCreated(PCWSTR(js.as_ptr()), &handler) }.map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(|error_code, _id: String| error_code),
            );
        }
        if page_events {
            // La última URL contada: `SourceChanged` salta en cada documento nuevo y en cada
            // cambio que la página hace por su cuenta, y también al volver tras un fallo.
            let last_url = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            let text = |p: PWSTR| -> String { if p.is_null() { String::new() } else { CoTaskMemPWSTR::from(p).to_string() } };
            // SAFETY: registro de handlers del crate sobre un webview vivo; los tokens no se
            // usan (los handlers viven lo que el webview).
            unsafe {
                let mut token = 0i64;
                let _ = webview.add_NavigationStarting(
                    &NavigationStartingEventHandler::create(Box::new(move |_sender, args: Option<ICoreWebView2NavigationStartingEventArgs>| {
                        // Cada salto de un redirect vuelve a pasar por aquí: la carga es una.
                        let mut redirected = windows::core::BOOL(0);
                        if let Some(args) = args {
                            let _ = args.IsRedirected(&mut redirected);
                        }
                        if !redirected.as_bool() {
                            super::push_page_event("load", id, "start");
                        }
                        Ok(())
                    })),
                    &mut token,
                );
                // Un documento nuevo empieza a mostrarse (también en una recarga, que
                // `SourceChanged` no cuenta porque la URL es la misma). La página de error
                // de WebView2 no es un documento de la página.
                let last = last_url.clone();
                let _ = webview.add_ContentLoading(
                    &ContentLoadingEventHandler::create(Box::new(move |sender: Option<ICoreWebView2>, args: Option<ICoreWebView2ContentLoadingEventArgs>| {
                        let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
                        let mut error_page = windows::core::BOOL(0);
                        let _ = args.IsErrorPage(&mut error_page);
                        let mut source = PWSTR::null();
                        if !error_page.as_bool() && sender.Source(&mut source).is_ok() {
                            let url = text(source);
                            if !url.is_empty() {
                                *last.lock().unwrap() = url.clone();
                                super::push_page_event("navigation", id, &url);
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                );
                // Y el cambio que la página hace por su cuenta, sin documento nuevo.
                let last = last_url.clone();
                let _ = webview.add_SourceChanged(
                    &SourceChangedEventHandler::create(Box::new(move |sender: Option<ICoreWebView2>, args: Option<ICoreWebView2SourceChangedEventArgs>| {
                        let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
                        let mut new_document = windows::core::BOOL(0);
                        let _ = args.IsNewDocument(&mut new_document);
                        let mut source = PWSTR::null();
                        if !new_document.as_bool() && sender.Source(&mut source).is_ok() {
                            let url = text(source);
                            let mut last = last.lock().unwrap();
                            if !url.is_empty() && *last != url {
                                *last = url.clone();
                                drop(last);
                                super::push_page_event("navigation", id, &url);
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                );
                let _ = webview.add_DocumentTitleChanged(
                    &DocumentTitleChangedEventHandler::create(Box::new(move |sender: Option<ICoreWebView2>, _args| {
                        let Some(sender) = sender else { return Ok(()) };
                        let mut title = PWSTR::null();
                        if sender.DocumentTitle(&mut title).is_ok() {
                            let title = text(title);
                            // Sin `<title>`, WebView2 da la URL como título: eso no es un título.
                            let mut source = PWSTR::null();
                            let url = if sender.Source(&mut source).is_ok() { text(source) } else { String::new() };
                            if !title.is_empty() && title != url {
                                super::push_page_event("title", id, &title);
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                );
                let _ = webview.add_NavigationCompleted(
                    &NavigationCompletedEventHandler::create(Box::new(move |_sender, args: Option<ICoreWebView2NavigationCompletedEventArgs>| {
                        let Some(args) = args else { return Ok(()) };
                        let mut ok = windows::core::BOOL(0);
                        let _ = args.IsSuccess(&mut ok);
                        if ok.as_bool() {
                            super::push_page_event("load", id, "finish");
                        } else {
                            // La cancelada por una navegación más nueva no es un fallo de la página.
                            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                            let _ = args.WebErrorStatus(&mut status);
                            if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                                super::push_page_event("load", id, "fail");
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                );
            }
        }
        // M228: las peticiones `ray://` se resuelven con `scheme::serve` (puro) y se contestan con
        // una respuesta en memoria (`SHCreateMemStream`): el tramo que la página pide con Range, o
        // el archivo entero sin él — v1 sin streaming (un IStream propio sobre el archivo es la
        // mejora natural). Corre en el hilo de UI; la lectura es local y acotada por la petición.
        // SAFETY: filtro + handler del crate sobre un webview vivo; `env` vive en la clausura.
        unsafe {
            let filter = wide(&format!("{}://*", super::scheme::SCHEME));
            let _ = webview.AddWebResourceRequestedFilter(PCWSTR(filter.as_ptr()), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
            let env = environment.clone();
            let mut token = 0i64;
            let _ = webview.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_sender, args: Option<ICoreWebView2WebResourceRequestedEventArgs>| {
                    let Some(args) = args else { return Ok(()) };
                    let req = args.Request()?;
                    let text = |p: PWSTR| -> String { if p.is_null() { String::new() } else { CoTaskMemPWSTR::from(p).to_string() } };
                    let mut uri = PWSTR::null();
                    req.Uri(&mut uri)?;
                    let uri = text(uri);
                    let mut method = PWSTR::null();
                    req.Method(&mut method)?;
                    let method = text(method);
                    let headers = req.Headers()?;
                    let header = |name: &str| -> Option<String> {
                        let w = wide(name);
                        let mut v = PWSTR::null();
                        match headers.GetHeader(PCWSTR(w.as_ptr()), &mut v) {
                            Ok(()) if !v.is_null() => Some(text(v)),
                            _ => None,
                        }
                    };
                    let resp = super::scheme::serve(&uri, &method, header("Range").as_deref(), header("If-None-Match").as_deref());
                    let body: Vec<u8> = match &resp.body {
                        super::scheme::Body::Empty => Vec::new(),
                        super::scheme::Body::Bytes(b, start, len) => b[*start as usize..(*start + *len) as usize].to_vec(),
                        super::scheme::Body::File { path, start, len } => {
                            let mut data = Vec::with_capacity((*len).min(64 * 1024 * 1024) as usize);
                            let mut off = 0u64;
                            while let Ok(c) = super::scheme::read_chunk(path, *start, *len, off) {
                                if c.is_empty() { break; }
                                off += c.len() as u64;
                                data.extend_from_slice(&c);
                            }
                            data
                        }
                    };
                    let stream = windows::Win32::UI::Shell::SHCreateMemStream(Some(&body));
                    let reason = match resp.status { 200 => "OK", 206 => "Partial Content", 304 => "Not Modified", 403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 416 => "Range Not Satisfiable", _ => "OK" };
                    let header_text = resp.headers.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\r\n");
                    let (reason_w, headers_w) = (wide(reason), wide(&header_text));
                    let response = env.CreateWebResourceResponse(stream.as_ref(), resp.status as i32, PCWSTR(reason_w.as_ptr()), PCWSTR(headers_w.as_ptr()))?;
                    args.SetResponse(&response)?;
                    Ok(())
                })),
                &mut token,
            );
        }
        // Los mensajes de la página (window.ray.send / request) → la cola de eventos.
        // SAFETY: registro de un handler del crate sobre un webview vivo; el token no se usa
        // (el handler vive lo que el webview).
        unsafe {
            let mut token = 0i64;
            let _ = webview.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_sender, args: Option<ICoreWebView2WebMessageReceivedEventArgs>| {
                    if let Some(args) = args {
                        let mut message = PWSTR::null();
                        if args.TryGetWebMessageAsString(&mut message).is_ok() {
                            let message = CoTaskMemPWSTR::from(message);
                            let text = message.to_string();
                            // ray-surf #529: con el puente apagado la página no entrega nada: ni
                            // mensajes, ni sueltas, ni órdenes de arrastre o zoom. #551: en modo
                            // script, solo lo que firma el user script.
                            if super::drops_page_message(id, &text) {
                                return Ok(());
                            }
                            // ray-sublime #436: una suelta de archivos que entrega nuestro script.
                            if let Some(point) = text.strip_prefix(DROP_MESSAGE) {
                                // SAFETY: `args` es el del evento en curso.
                                let paths = unsafe { dropped_paths(&args) };
                                if !paths.is_empty() {
                                    super::push_event("drop", id, &format!("{point}\n{}", paths.join("\n")));
                                }
                                return Ok(());
                            }
                            // M328: arrastre/zoom desde una zona `data-ray-drag` de la página: el
                            // clic no-cliente de la barra de título, sintetizado (el mismo truco de
                            // Electron); no llegan al programa.
                            if text == super::SHIM_DRAG || text == super::SHIM_ZOOM {
                                // La ventana: la propia, o la de la vista cuya página lo pide.
                                let hwnd_of = {
                                    let map = super::windows().lock().unwrap();
                                    let window = match map.get(&id).map(|w| &w.win) {
                                        Some(Win::View { parent, .. }) => *parent,
                                        _ => id,
                                    };
                                    map.get(&window).and_then(|w| match &w.win {
                                        Win::Windows { hwnd, .. } => Some(*hwnd),
                                        _ => None,
                                    })
                                };
                                if let Some(h) = hwnd_of {
                                    let h = HWND(h as *mut _);
                                    // SAFETY: mensajes estándar sobre nuestro hwnd en el hilo 1.
                                    unsafe {
                                        if text == super::SHIM_ZOOM {
                                            let _ = ShowWindow(h, if IsZoomed(h).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
                                        } else {
                                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                                            let _ = SendMessageW(h, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
                                        }
                                    }
                                }
                                return Ok(());
                            }
                            super::push_page_message(id, &text);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
            // M183: el teclado del webview no llega a la ventana anfitriona — los atajos de menú
            // (Ctrl[+Shift]+tecla) se atienden en AcceleratorKeyPressed del controlador y salen
            // como evento "menu"; el evento se marca atendido para que la página no lo vea.
            let hwnd_key = hwnd.0 as usize;
            let mut token_accel = 0i64;
            let _ = controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args: Option<ICoreWebView2AcceleratorKeyPressedEventArgs>| {
                    if let Some(args) = args {
                        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                        let mut vk: u32 = 0;
                        // (Hilo 1; el ctx vive mientras la ventana — WM_DESTROY lo libera aquí mismo.)
                        {
                            if args.KeyEventKind(&mut kind).is_ok()
                                && (kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN)
                                && args.VirtualKey(&mut vk).is_ok()
                            {
                                // M236: chords completos — Ctrl/Alt/Shift se comparan exactos.
                                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                                let alt = GetKeyState(VK_MENU.0 as i32) < 0;
                                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                                // Los atajos son de la VENTANA: si este webview es el de una vista
                                // (una ventana hija), se miran los de su ventana raíz.
                                let ctx_ptr = GetWindowLongPtrW(GetAncestor(HWND(hwnd_key as *mut _), GA_ROOT), GWLP_USERDATA) as *mut WinCtx;
                                if !ctx_ptr.is_null() {
                                    let ctx = &*ctx_ptr;
                                    if let Some((_, _, _, _, tag)) = ctx.accels.iter().find(|(k, c, a, s, _)| *k as u32 == vk && *c == ctrl && *a == alt && *s == shift) {
                                        super::push_event("menu", ctx.id, tag);
                                        let _ = args.SetHandled(true);
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                })),
                &mut token_accel,
            );
            let url = wide(url);
            let _ = webview.Navigate(PCWSTR(url.as_ptr()));
        }
        // ray-sublime #614, #615: el menú contextual propio de WebView2, sin navegación y con
        // los elementos de la app al final. Con un runtime anterior a estas interfaces, el
        // menú queda como lo arma WebView2.
        // SAFETY: registro de un handler del crate sobre un webview vivo (el token no se usa).
        unsafe {
            use windows::core::Interface;
            let environment = webview.cast::<ICoreWebView2_2>().and_then(|w| w.Environment()).and_then(|e| e.cast::<ICoreWebView2Environment9>());
            if let (Ok(webview11), Ok(environment)) = (webview.cast::<ICoreWebView2_11>(), environment) {
                let mut token = 0i64;
                let _ = webview11.add_ContextMenuRequested(
                    &ContextMenuRequestedEventHandler::create(Box::new(move |_sender, args: Option<ICoreWebView2ContextMenuRequestedEventArgs>| {
                        let Some(args) = args else { return Ok(()) };
                        // (`args` es el del evento en curso; hilo de la interfaz.)
                        let menu = args.MenuItems()?;
                        let kept = strip_navigation(&menu)?;
                        let specs = super::context_items().lock().unwrap().get(&id).cloned().unwrap_or_default();
                        if specs.is_empty() {
                            return Ok(());
                        }
                        if kept > 0 {
                            append_context_separator(&environment, &menu)?;
                        }
                        append_context_items(&environment, &menu, &specs, id)
                    })),
                    &mut token,
                );
            }
        }
        Ok((controller, webview))
    }

    fn context_item_count(menu: &ICoreWebView2ContextMenuItemCollection) -> windows::core::Result<u32> {
        let mut count = 0u32;
        // SAFETY: colección viva; `count` es un local.
        unsafe { menu.Count(&mut count)? };
        Ok(count)
    }

    /// ray-sublime #614: quita «Back», «Forward» y «Refresh» del menú de WebView2 (por el
    /// nombre estable de cada item) y los separadores que quedan sueltos. Devuelve cuántos
    /// elementos quedan.
    unsafe fn strip_navigation(menu: &ICoreWebView2ContextMenuItemCollection) -> windows::core::Result<u32> {
        let count = context_item_count(menu)?;
        let mut described = Vec::with_capacity(count as usize);
        // SAFETY: índices dentro de `Count`; `Name` entrega una cadena de CoTaskMem que
        // `CoTaskMemPWSTR` libera.
        unsafe {
            for i in 0..count {
                let item = menu.GetValueAtIndex(i)?;
                let mut name = PWSTR::null();
                item.Name(&mut name)?;
                let name = CoTaskMemPWSTR::from(name).to_string();
                let mut kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND;
                item.Kind(&mut kind)?;
                described.push((matches!(name.as_str(), "back" | "forward" | "reload"), kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR));
            }
            let removed = super::context_menu_removals(&described);
            for &i in removed.iter().rev() {
                menu.RemoveValueAtIndex(i as u32)?;
            }
            Ok(count - removed.len() as u32)
        }
    }

    unsafe fn append_context_separator(environment: &ICoreWebView2Environment9, menu: &ICoreWebView2ContextMenuItemCollection) -> windows::core::Result<()> {
        // SAFETY: entorno y colección vivos (el evento en curso).
        unsafe {
            let separator = environment.CreateContextMenuItem(&wide(""), None::<&windows::Win32::System::Com::IStream>, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR)?;
            menu.InsertValueAtIndex(context_item_count(menu)?, &separator)
        }
    }

    /// ray-sublime #615: añade los elementos de la app al final de un menú de WebView2. La
    /// elección de cada uno emite el evento `"menu"` de la ventana o vista `id`.
    unsafe fn append_context_items(
        environment: &ICoreWebView2Environment9,
        menu: &ICoreWebView2ContextMenuItemCollection,
        specs: &[super::MenuItemSpec],
        id: i64,
    ) -> windows::core::Result<()> {
        // SAFETY: entorno y colección vivos (el evento en curso); los items recién creados.
        unsafe {
            for spec in specs {
                if spec.is_separator() {
                    append_context_separator(environment, menu)?;
                    continue;
                }
                let label = wide(&spec.label);
                let kind = if spec.submenu {
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU
                } else if spec.checked {
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_CHECK_BOX
                } else {
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND
                };
                let item = environment.CreateContextMenuItem(&label, None::<&windows::Win32::System::Com::IStream>, kind)?;
                if spec.submenu {
                    append_context_items(environment, &item.Children()?, &spec.children, id)?;
                } else {
                    if spec.checked {
                        item.SetIsChecked(true)?;
                    }
                    let tag = spec.tag.clone();
                    let mut token = 0i64;
                    item.add_CustomItemSelected(
                        &CustomItemSelectedEventHandler::create(Box::new(move |_item, _args| {
                            super::push_event("menu", id, &tag);
                            Ok(())
                        })),
                        &mut token,
                    )?;
                }
                if !spec.enabled {
                    item.SetIsEnabled(false)?;
                }
                menu.InsertValueAtIndex(context_item_count(menu)?, &item)?;
            }
        }
        Ok(())
    }

    // ── ray-surf #550: vistas dentro de una ventana ─────────────────────────────────────────
    // Una vista es una ventana HIJA (WS_CHILD) de la misma clase que las ventanas: su WinCtx lleva
    // el id de la vista, así que el WebView2 de una vista con página, su `eval_js` y sus mensajes
    // son los de siempre. El marco y los anclajes los aplica el WM_SIZE de la ventana madre.

    /// Lo nativo de una vista: su HWND y su `alive` (lo apaga su WM_DESTROY, también cuando la
    /// destruye la ventana madre al cerrarse).
    #[derive(Clone, Debug)]
    pub(super) struct ViewHandles {
        pub hwnd: usize,
        pub alive: Arc<AtomicBool>,
    }

    /// El marco y los anclajes de cada vista, por HWND de la vista, con el HWND de su ventana.
    fn view_layouts() -> &'static std::sync::Mutex<HashMap<usize, (usize, super::ViewLayout)>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<HashMap<usize, (usize, super::ViewLayout)>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    /// La última página que tuvo el foco en cada ventana raíz: HWND raíz → HWND de la vista (o la
    /// propia raíz). El HWND con el foco dentro de un WebView2 es de otro proceso y `GetFocus` no
    /// lo ve, así que lo dice el evento `GotFocus` de cada controlador.
    fn last_focus() -> &'static std::sync::Mutex<HashMap<usize, usize>> {
        static MAP: std::sync::OnceLock<std::sync::Mutex<HashMap<usize, usize>>> = std::sync::OnceLock::new();
        MAP.get_or_init(Default::default)
    }

    /// El webview de la vista de `root` que tuvo el foco por última vez, si sigue viva.
    unsafe fn focused_page(root: HWND) -> Option<ICoreWebView2> {
        let view = last_focus().lock().unwrap().get(&(root.0 as usize)).copied()?;
        if !view_layouts().lock().unwrap().contains_key(&view) {
            return None; // era la propia ventana, o la vista ya no existe
        }
        // SAFETY: (del llamador) hilo 1; la vista sigue en el mapa, luego su ctx vive.
        unsafe {
            let ctx_ptr = GetWindowLongPtrW(HWND(view as *mut _), GWLP_USERDATA) as *mut WinCtx;
            if ctx_ptr.is_null() { None } else { (*ctx_ptr).webview.clone() }
        }
    }

    /// Apunta que la página de `hwnd` (una ventana o una vista) tiene el foco.
    unsafe fn watch_focus(controller: &ICoreWebView2Controller, hwnd: HWND) {
        let key = hwnd.0 as usize;
        let mut token = 0i64;
        // SAFETY: (del llamador) controlador vivo en el hilo 1; el handler vive lo que él.
        unsafe {
            let _ = controller.add_GotFocus(
                &FocusChangedEventHandler::create(Box::new(move |_sender, _args| {
                    let hwnd = HWND(key as *mut _);
                    // El controlador solo avisa mientras su HWND vive.
                    let root = GetAncestor(hwnd, GA_ROOT);
                    last_focus().lock().unwrap().insert(root.0 as usize, key);
                    Ok(())
                })),
                &mut token,
            );
        }
    }

    unsafe fn client_size(hwnd: HWND) -> (i64, i64) {
        let mut rc = RECT::default();
        // SAFETY: (del llamador) hwnd vivo en el hilo 1.
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
        }
        ((rc.right - rc.left) as i64, (rc.bottom - rc.top) as i64)
    }

    /// Recoloca las vistas de `parent` según su tamaño de ahora (lo llama su WM_SIZE). Los
    /// rectángulos se calculan con el cerrojo y se aplican SIN él: `SetWindowPos` manda WM_SIZE a
    /// la vista, que vuelve a entrar aquí.
    unsafe fn layout_views(parent: HWND) {
        // SAFETY: (del llamador) hilo 1, ventana viva.
        let (w, h) = unsafe { client_size(parent) };
        let moves: Vec<(usize, (i64, i64, i64, i64))> = {
            let mut map = view_layouts().lock().unwrap();
            map.iter_mut().filter(|(_, (p, _))| *p == parent.0 as usize).map(|(child, (_, l))| (*child, super::layout_rect(l, w, h))).collect()
        };
        for (child, (x, y, vw, vh)) in moves {
            // SAFETY: la vista sigue viva: sale del mapa antes de destruirse.
            unsafe {
                let _ = SetWindowPos(HWND(child as *mut _), None, x as i32, y as i32, vw as i32, vh as i32, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    /// Crea la vista dentro de la ventana `parent`, encima de lo que hubiera.
    pub(super) fn add_view(id: i64, parent: usize, opts: super::ViewOptions) -> Result<ViewHandles, String> {
        let alive = Arc::new(AtomicBool::new(true));
        let alive2 = alive.clone();
        let hwnd = on_main_sync(move || {
            // SAFETY: todo corre en el hilo 1, dueño de las ventanas; las estructuras son propias.
            unsafe {
                let parent = HWND(parent as *mut _);
                let instance = GetModuleHandleW(None).map_err(|e| format!("ui: GetModuleHandle: {e}"))?;
                let mut layout = super::ViewLayout { frame: (opts.x, opts.y, opts.width, opts.height), base: (0, 0), anchor: opts.anchored() };
                let (pw, ph) = client_size(parent);
                let (x, y, w, h) = super::layout_rect(&mut layout, pw, ph);
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    windows::core::w!("RayUiWindow"),
                    PCWSTR::null(),
                    WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0),
                    x as i32,
                    y as i32,
                    w as i32,
                    h as i32,
                    Some(parent),
                    None,
                    Some(instance.into()),
                    None,
                )
                .map_err(|e| format!("ui: could not create the view: {e}"))?;
                // Sin página, el HWND se borra de su color: el pedido o, por defecto, el de
                // ventana del sistema (COLOR_WINDOW), como COLORREF 0x00BBGGRR.
                let background = match super::parse_rgb(&opts.background) {
                    Some(rgb) => colorref(rgb),
                    None => windows::Win32::Graphics::Gdi::GetSysColor(windows::Win32::Graphics::Gdi::COLOR_WINDOW),
                };
                let ctx = Box::new(WinCtx {
                    id,
                    alive: alive2,
                    controller: None,
                    webview: None,
                    menu_tags: HashMap::new(),
                    accels: Accels::default(),
                    min_track: (0, 0),
                    fullscreen_saved: None,
                    background: Some(background),
                    drops_script: None,
                    in_size_move: false,
                    frame_armed: false,
                });
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
                view_layouts().lock().unwrap().insert(hwnd.0 as usize, (parent.0 as usize, layout));
                // Encima de sus hermanas, incluido el WebView2 de la página de la ventana.
                let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                if !opts.url.is_empty() {
                    match attach_webview(hwnd, id, &opts.url) {
                        Ok((controller, webview)) => {
                            if let Some(rgb) = super::parse_rgb(&opts.background) {
                                apply_webview_background(&controller, Some(rgb));
                            }
                            watch_focus(&controller, hwnd);
                            let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                            if !ctx_ptr.is_null() {
                                (*ctx_ptr).controller = Some(controller);
                                (*ctx_ptr).webview = Some(webview);
                            }
                        }
                        Err(e) => {
                            view_layouts().lock().unwrap().remove(&(hwnd.0 as usize));
                            // Sin `closed`: la vista no llegó a existir para el programa.
                            let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                            if !ctx_ptr.is_null() {
                                (*ctx_ptr).alive.store(false, Ordering::SeqCst);
                            }
                            let _ = DestroyWindow(hwnd);
                            return Err(e);
                        }
                    }
                }
                Ok(hwnd.0 as usize)
            }
        })?;
        Ok(ViewHandles { hwnd, alive })
    }

    /// Las órdenes de una vista, en el hilo 1.
    pub(super) fn view_command(h: ViewHandles, cmd: super::ViewCmd) {
        on_main(move || {
            if !h.alive.load(Ordering::SeqCst) {
                return;
            }
            let hwnd = HWND(h.hwnd as *mut _);
            // SAFETY: hilo 1; la vista vive mientras `alive`.
            unsafe {
                match cmd {
                    super::ViewCmd::Frame(x, y, w, hh) => {
                        let parent = {
                            let mut map = view_layouts().lock().unwrap();
                            map.get_mut(&h.hwnd).map(|(p, l)| {
                                // El marco nuevo se mide desde el tamaño que la ventana tiene ahora.
                                l.frame = (x, y, w, hh);
                                l.base = (0, 0);
                                *p
                            })
                        };
                        if let Some(parent) = parent {
                            layout_views(HWND(parent as *mut _));
                        }
                    }
                    super::ViewCmd::Raise => {
                        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    super::ViewCmd::Lower => {
                        // Al fondo, y luego lo que NO es una vista (el WebView2 de la página de la
                        // ventana) más al fondo todavía: la vista queda debajo de las demás vistas
                        // pero encima de la página.
                        let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        if let Ok(parent) = GetParent(hwnd) {
                            let mut others = Vec::new();
                            let mut child = GetWindow(parent, GW_CHILD).ok();
                            while let Some(c) = child {
                                if !view_layouts().lock().unwrap().contains_key(&(c.0 as usize)) {
                                    others.push(c);
                                }
                                child = GetWindow(c, GW_HWNDNEXT).ok();
                            }
                            for c in others {
                                let _ = SetWindowPos(c, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                            }
                        }
                    }
                    super::ViewCmd::Visible(on) => {
                        let _ = ShowWindow(hwnd, if on { SW_SHOWNA } else { SW_HIDE });
                    }
                    // Una vista siempre borra su HWND de un color (el pedido o el del sistema),
                    // como una ventana sin página: el mismo camino.
                    super::ViewCmd::Background(rgb) => set_background_async(h.hwnd, h.alive.clone(), rgb, true),
                    super::ViewCmd::Focus => {
                        // Como `focus` de una ventana: restaurada y al frente, y luego el teclado.
                        let root = GetAncestor(hwnd, GA_ROOT);
                        if IsIconic(root).as_bool() {
                            let _ = ShowWindow(root, SW_RESTORE);
                        }
                        let _ = SetForegroundWindow(root);
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
                        let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                        if !ctx_ptr.is_null()
                            && let Some(c) = &(*ctx_ptr).controller
                        {
                            let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                        }
                    }
                }
            }
        });
    }

    /// El marco actual de una vista (con sus anclajes aplicados al tamaño de ahora).
    pub(super) fn view_frame(h: ViewHandles) -> Result<(i64, i64, i64, i64), String> {
        on_main_sync(move || {
            if !h.alive.load(Ordering::SeqCst) {
                return Err("ui: not an open view".to_string());
            }
            let mut map = view_layouts().lock().unwrap();
            let (parent, l) = map.get_mut(&h.hwnd).ok_or_else(|| "ui: not an open view".to_string())?;
            // SAFETY: hilo 1; la ventana madre vive mientras su vista.
            let (w, hh) = unsafe { client_size(HWND(*parent as *mut _)) };
            Ok(super::layout_rect(l, w, hh))
        })
    }

    /// Quita la vista de su ventana.
    pub(super) fn remove_view_async(h: ViewHandles) {
        on_main(move || {
            // Si ya la destruyó su ventana, su WM_DESTROY limpió los mapas: no se tocan, que ese
            // HWND puede ser ya de otra vista.
            if !h.alive.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: hilo 1, vista viva; WM_DESTROY hace la limpieza.
            unsafe {
                let _ = DestroyWindow(HWND(h.hwnd as *mut _));
            }
        });
    }

    pub(super) fn open_window(id: i64, title: &str, url: &str, opts: super::WindowOptions) -> Result<Win, String> {
        let title = title.to_string();
        let url = url.to_string();
        let (width, height) = (opts.width, opts.height);
        let alive = Arc::new(AtomicBool::new(true));
        let alive2 = alive.clone();
        let hwnd = on_main_sync(move || {
            // SAFETY: todo corre en el hilo 1, dueño de las ventanas; las estructuras son propias.
            unsafe {
                let instance = GetModuleHandleW(None).map_err(|e| format!("ui: GetModuleHandle: {e}"))?;
                // El tamaño pedido es el ÁREA CLIENTE: se ajusta el marco.
                let mut rc = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
                // M210: sin `resizable`, ni borde grueso ni botón de maximizar.
                // M230: sin WS_MINIMIZEBOX el botón de minimizar nace deshabilitado.
                let minimize_mask = if opts.minimizable { 0 } else { WS_MINIMIZEBOX.0 };
                // M260: `borderless` = WS_POPUP (sin marco ni título); `panel` = tool window
                // (barra fina, sin botón en la barra de tareas) siempre encima; `always_on_top`
                // = topmost; `parent` = ventana dueña (queda encima de ella y la sigue).
                let is_panel = opts.kind == "panel";
                let style = if opts.kind == "borderless" {
                    WINDOW_STYLE(WS_POPUP.0 | if opts.resizable { WS_THICKFRAME.0 } else { 0 })
                } else if opts.resizable {
                    WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 & !minimize_mask)
                } else {
                    WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 & !(WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0 | minimize_mask))
                };
                let ex_style = WINDOW_EX_STYLE(
                    (if is_panel { WS_EX_TOOLWINDOW.0 } else { 0 }) | (if is_panel || opts.always_on_top { WS_EX_TOPMOST.0 } else { 0 }),
                );
                let owner = super::parent_native(opts.parent).map(|h| HWND(h as *mut _));
                let has_menu = opts.has_menu_bar() && !menu_specs().lock().unwrap().is_empty();
                let _ = AdjustWindowRectEx(&mut rc, style, has_menu, ex_style);
                let (win_w, win_h) = (rc.right - rc.left, rc.bottom - rc.top);
                // M210: mínimo de la ventana = mínimo del área cliente + el marco que acabamos de medir.
                let min_track = if opts.min_width > 0 || opts.min_height > 0 {
                    (opts.min_width as i32 + (win_w - width as i32), opts.min_height as i32 + (win_h - height as i32))
                } else {
                    (0, 0)
                };
                // M210: centrada en la pantalla principal si se pide; Windows no recuerda el frame solo.
                let (x, y) = if opts.place == "at" {
                    (opts.x as i32, opts.y as i32) // #245: posición explícita, sin salto
                } else if opts.center {
                    let sw = GetSystemMetrics(SM_CXSCREEN);
                    let sh = GetSystemMetrics(SM_CYSCREEN);
                    (((sw - win_w) / 2).max(0), ((sh - win_h) / 2).max(0))
                } else {
                    (CW_USEDEFAULT, CW_USEDEFAULT)
                };
                let hwnd = CreateWindowExW(
                    ex_style,
                    windows::core::w!("RayUiWindow"),
                    PCWSTR(wide(&title).as_ptr()),
                    style,
                    x,
                    y,
                    win_w,
                    win_h,
                    owner,
                    None,
                    Some(instance.into()),
                    None,
                )
                .map_err(|e| format!("ui: could not create the window: {e}"))?;
                // M224: color de la barra de título (Windows 11+; en Windows 10 el atributo no
                // existe y DWM devuelve error → se ignora: la barra queda la del sistema).
                if let Some(rgb) = super::parse_rgb(&opts.titlebar_color) {
                    apply_titlebar(hwnd, Some(rgb));
                }
                // ray-sublime #508: un panel o una ventana con dueña no llevan la barra, pero sí
                // los atajos de los menús.
                if !opts.has_menu_bar() {
                    barless().lock().unwrap().insert(hwnd.0 as usize);
                }
                let (menu_tags, accels) = build_menubar(hwnd);
                // M327: el fondo hasta que la página pinte — el HWND lo borra de ese color y
                // WebView2 lo usa como fondo por defecto.
                let background = super::effective_background(&opts);
                let ctx = Box::new(WinCtx { id, alive: alive2, controller: None, webview: None, menu_tags, accels, min_track, fullscreen_saved: None, background: background.map(colorref).or_else(|| url.is_empty().then(|| windows::Win32::Graphics::Gdi::GetSysColor(windows::Win32::Graphics::Gdi::COLOR_WINDOW))), drops_script: None, in_size_move: false, frame_armed: false });
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
                let _ = ShowWindow(hwnd, SW_SHOW);
                // ray-surf #550: una ventana sin página (url "") es un contenedor de vistas: su
                // WebView2 se queda en blanco, con el fondo de la ventana.
                match attach_webview(hwnd, id, if url.is_empty() { "about:blank" } else { &url }) {
                    Ok((controller, webview)) => {
                        if background.is_some() {
                            apply_webview_background(&controller, background);
                        }
                        // Una ventana sin página no enseña su WebView2 (se ve el fondo de la
                        // ventana, como en macOS y GTK).
                        if url.is_empty() {
                            let _ = controller.SetIsVisible(false);
                        }
                        watch_focus(&controller, hwnd);
                        let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                        if !ctx_ptr.is_null() {
                            (*ctx_ptr).controller = Some(controller);
                            (*ctx_ptr).webview = Some(webview);
                            // M441: la ventana ya está creada y mostrada: desde aquí, `frame`
                            // (la línea base la fija `open` al volver). Y la apariencia de app
                            // pedida antes (`set_appearance(0, …)`) se aplica a la ventana nueva.
                            (*ctx_ptr).frame_armed = true;
                            if let Some(a) = *super::app_appearance_pref().lock().unwrap() {
                                apply_appearance(hwnd, (*ctx_ptr).webview.as_ref(), a);
                            }
                        }
                        Ok(hwnd.0 as usize)
                    }
                    Err(e) => {
                        let _ = DestroyWindow(hwnd);
                        Err(e)
                    }
                }
            }
        })?;
        Ok(Win::Windows { hwnd, alive })
    }

    /// JS a la página, fire-and-forget, en el hilo 1. `alive` se re-chequea DENTRO de la closure.
    pub(super) fn eval_js(hwnd: usize, alive: Arc<AtomicBool>, js: &str) {
        let js = js.to_string();
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: hilo 1; el ctx vive mientras `alive` (WM_DESTROY lo apaga antes de liberar).
            unsafe {
                let ctx_ptr = GetWindowLongPtrW(HWND(hwnd as *mut _), GWLP_USERDATA) as *mut WinCtx;
                if ctx_ptr.is_null() {
                    return;
                }
                if let Some(wv) = &(*ctx_ptr).webview {
                    let code = wide(&js);
                    let handler = ExecuteScriptCompletedHandler::create(Box::new(|_e, _r: String| Ok(())));
                    let _ = wv.ExecuteScript(PCWSTR(code.as_ptr()), &handler);
                }
            }
        });
    }

    /// M255: ejecuta un comando de edición sobre el webview vía el DevTools Protocol
    /// (`Input.dispatchKeyEvent` con `commands`: Chromium ejecuta el comando en lugar del manejo
    /// por defecto de la tecla, así no hay doble efecto). WebView2 no expone comandos de edición
    /// directos y `document.execCommand("paste")` está vetado en Chromium; el CDP es la vía que
    /// usan las herramientas de automatización. Fire-and-forget (hilo 1).
    fn send_edit_command(wv: &ICoreWebView2, key: (&str, &str, u32, bool, &str)) {
        let (k, code, vk, shift, command) = key;
        let modifiers = 2 | if shift { 8 } else { 0 }; // Ctrl (| Shift)
        let down = format!(
            "{{\"type\":\"rawKeyDown\",\"modifiers\":{modifiers},\"key\":\"{k}\",\"code\":\"{code}\",\"windowsVirtualKeyCode\":{vk},\"nativeVirtualKeyCode\":{vk},\"commands\":[\"{command}\"]}}"
        );
        let up = format!(
            "{{\"type\":\"keyUp\",\"modifiers\":{modifiers},\"key\":\"{k}\",\"code\":\"{code}\",\"windowsVirtualKeyCode\":{vk},\"nativeVirtualKeyCode\":{vk}}}"
        );
        let method = wide("Input.dispatchKeyEvent");
        // SAFETY: hilo 1, webview vivo (viene del ctx de la ventana en su WndProc).
        unsafe {
            for params in [down, up] {
                let params = wide(&params);
                let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_e, _r: String| Ok(())));
                let _ = wv.CallDevToolsProtocolMethod(PCWSTR(method.as_ptr()), PCWSTR(params.as_ptr()), &handler);
            }
        }
    }

    /// M260: operaciones de geometría/estado en el hilo 1. `Fullscreen(true)` quita el marco
    /// (WS_POPUP) y cubre el monitor de la ventana, guardando estilo y rectángulo en el ctx;
    /// `Fullscreen(false)` los restaura. `Size` es del ÁREA CLIENTE (marco añadido con
    /// AdjustWindowRectEx, como al abrir).
    /// #245: el marco (`GetWindowRect` para la esquina, `GetClientRect` para el contenido).
    pub(super) fn window_frame(hwnd: usize, alive: Arc<AtomicBool>) -> Result<(i64, i64, i64, i64), String> {
        on_main_sync(move || {
            if !alive.load(Ordering::SeqCst) {
                return Err("ui: not an open window".to_string());
            }
            // SAFETY: hilo 1, ventana viva (alive).
            Ok(unsafe { frame_tuple(HWND(hwnd as *mut _)) })
        })
    }

    /// M441 (rayreq #316): `EnumDisplayMonitors` → el área útil (`rcWork`) de cada monitor, el
    /// primario primero.
    pub(super) fn screens() -> Result<Vec<(i64, i64, i64, i64)>, String> {
        use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
        /// `MONITORINFOF_PRIMARY` (winuser.h): el crate `windows` no lo expone como constante.
        const MONITORINFOF_PRIMARY: u32 = 1;
        unsafe extern "system" fn each(m: HMONITOR, _dc: HDC, _rc: *mut RECT, data: LPARAM) -> windows::core::BOOL {
            // SAFETY: `data` es el Vec del llamador, vivo durante la enumeración (síncrona).
            let out = unsafe { &mut *(data.0 as *mut Vec<(bool, (i64, i64, i64, i64))>) };
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            // SAFETY: monitor válido durante el callback.
            if unsafe { GetMonitorInfoW(m, &mut info) }.as_bool() {
                let r = info.rcWork;
                let primary = info.dwFlags & MONITORINFOF_PRIMARY != 0;
                out.push((primary, (r.left as i64, r.top as i64, (r.right - r.left) as i64, (r.bottom - r.top) as i64)));
            }
            windows::core::BOOL(1)
        }
        on_main_sync(move || {
            let mut found: Vec<(bool, (i64, i64, i64, i64))> = Vec::new();
            // SAFETY: callback síncrono con un puntero a un Vec local.
            unsafe {
                let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut found as *mut _ as isize));
            }
            if found.is_empty() {
                return Err("ui: no monitors".to_string());
            }
            found.sort_by_key(|(primary, _)| !primary);
            Ok(found.into_iter().map(|(_, r)| r).collect())
        })
    }

    /// #577: «Elige tu modo» → modo de aplicación: `AppsUseLightTheme` = 0 es oscuro. Sin la
    /// clave (Windows anterior a la 1607), claro.
    pub(super) fn system_dark() -> bool {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        use windows::core::w;
        let mut light: u32 = 1;
        let mut size: u32 = 4;
        // SAFETY: lectura de un DWORD en un buffer local.
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut light as *mut u32 as *mut std::ffi::c_void),
                Some(&mut size),
            )
        };
        ok.is_ok() && light == 0
    }

    /// #518: «Efectos de transparencia» apagados en Configuración → Personalización → Colores
    /// (`EnableTransparency` = 0). Sin el valor (Windows anterior), no se reduce nada.
    pub(super) fn reduce_transparency() -> bool {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        use windows::core::w;
        let mut enabled: u32 = 1;
        let mut size: u32 = 4;
        // SAFETY: lectura de un DWORD en un buffer local.
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("EnableTransparency"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut enabled as *mut u32 as *mut std::ffi::c_void),
                Some(&mut size),
            )
        };
        ok.is_ok() && enabled == 0
    }

    /// M441 (rayreq #312): apariencia de una ventana — la barra de título por DWM
    /// (`DWMWA_USE_IMMERSIVE_DARK_MODE`, Windows 10 1809+/11) y el esquema de color del PERFIL de
    /// WebView2 (menús contextuales y diálogos del webview; el perfil es compartido por todas las
    /// ventanas). `System` lee `AppsUseLightTheme` del registro para la barra y pone AUTO en el webview.
    unsafe fn apply_appearance(hwnd: HWND, webview: Option<&ICoreWebView2>, a: super::Appearance) {
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        use windows::core::{w, Interface};
        let dark: i32 = match a {
            super::Appearance::Light => 0,
            super::Appearance::Dark => 1,
            super::Appearance::System => {
                let mut light: u32 = 1;
                let mut size: u32 = 4;
                // SAFETY: lectura de un DWORD en un buffer local.
                let ok = unsafe {
                    RegGetValueW(
                        HKEY_CURRENT_USER,
                        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                        w!("AppsUseLightTheme"),
                        RRF_RT_REG_DWORD,
                        None,
                        Some(&mut light as *mut u32 as *mut std::ffi::c_void),
                        Some(&mut size),
                    )
                };
                if ok.is_ok() && light == 0 { 1 } else { 0 }
            }
        };
        // SAFETY: atributo documentado con un BOOL (i32) local vivo durante la llamada.
        unsafe {
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const i32 as *const std::ffi::c_void, 4);
        }
        if let Some(wv) = webview
            && let Ok(wv13) = wv.cast::<ICoreWebView2_13>()
            && let Ok(profile) = unsafe { wv13.Profile() }
        {
            let scheme = match a {
                super::Appearance::System => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
                super::Appearance::Light => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
                super::Appearance::Dark => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
            };
            // SAFETY: COM sobre un perfil vivo en el hilo 1.
            let _ = unsafe { profile.SetPreferredColorScheme(scheme) };
        }
    }

    pub(super) fn window_command(hwnd: usize, alive: Arc<AtomicBool>, cmd: super::WindowCmd) {
        use super::WindowCmd as C;
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: hilo 1, ventana viva (alive); el ctx vive mientras `alive`.
            unsafe {
                let hwnd = HWND(hwnd as *mut _);
                let monitor_rect = |work: bool| -> Option<RECT> {
                    let m = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                    GetMonitorInfoW(m, &mut info).as_bool().then(|| if work { info.rcWork } else { info.rcMonitor })
                };
                match cmd {
                    C::Fullscreen(on) => {
                        let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                        if ctx_ptr.is_null() {
                            return;
                        }
                        let ctx = &mut *ctx_ptr;
                        if on && ctx.fullscreen_saved.is_none() {
                            let mut rc = RECT::default();
                            let _ = GetWindowRect(hwnd, &mut rc);
                            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                            ctx.fullscreen_saved = Some((style, rc));
                            let popup = (style as u32 & !WS_OVERLAPPEDWINDOW.0) | WS_POPUP.0;
                            SetWindowLongPtrW(hwnd, GWL_STYLE, popup as isize);
                            if let Some(m) = monitor_rect(false) {
                                let _ = SetWindowPos(hwnd, Some(HWND_TOP), m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED | SWP_SHOWWINDOW);
                            }
                            super::note_fullscreen(ctx.id, true); // ray-webos #542
                        } else if !on && let Some((style, rc)) = ctx.fullscreen_saved.take() {
                            SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                            let _ = SetWindowPos(hwnd, None, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_FRAMECHANGED | SWP_NOZORDER | SWP_SHOWWINDOW);
                            super::note_fullscreen(ctx.id, false);
                        }
                    }
                    C::AlwaysOnTop(on) => {
                        let _ = SetWindowPos(hwnd, Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    C::Size(cw, ch) => {
                        let mut rc = RECT { left: 0, top: 0, right: cw as i32, bottom: ch as i32 };
                        let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);
                        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
                        let has_menu = !GetMenu(hwnd).is_invalid();
                        let _ = AdjustWindowRectEx(&mut rc, style, has_menu, ex);
                        let _ = SetWindowPos(hwnd, None, 0, 0, rc.right - rc.left, rc.bottom - rc.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    C::Position(x, y) => {
                        let _ = SetWindowPos(hwnd, None, x as i32, y as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    C::Appearance(a) => {
                        let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
                        let webview = if ctx_ptr.is_null() { None } else { (*ctx_ptr).webview.as_ref() };
                        apply_appearance(hwnd, webview, a);
                    }
                    C::Center => {
                        let mut rc = RECT::default();
                        let _ = GetWindowRect(hwnd, &mut rc);
                        if let Some(m) = monitor_rect(true) {
                            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
                            let x = m.left + ((m.right - m.left) - w) / 2;
                            let y = m.top + ((m.bottom - m.top) - h) / 2;
                            let _ = SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        }
                    }
                    C::Minimize => { let _ = ShowWindow(hwnd, SW_MINIMIZE); }
                    // ray-surf #531: `SW_SHOWNA` la muestra sin activarla.
                    C::Visible(on) => { let _ = ShowWindow(hwnd, if on { SW_SHOWNA } else { SW_HIDE }); }
                    C::Maximize => { let _ = ShowWindow(hwnd, SW_MAXIMIZE); }
                }
            }
        });
    }

    /// M257: `SetWindowTextW` en el hilo 1.
    // ── ray-sublime #436: archivos soltados sobre la ventana ────────────────────────────────
    //
    // WebView2 es el destino del arrastre (en sus ventanas hijas, de otro proceso) y entrega a
    // la página un `File` sin ruta. Apagar `AllowExternalDrop` no sirve: el webview sigue siendo
    // el destino y RECHAZA la suelta (cursor de prohibido), no se la cede a la ventana. La vía
    // que WebView2 ofrece es al revés: la página recibe la suelta y le pasa los `File` al
    // anfitrión con `postMessageWithAdditionalObjects`; el anfitrión sí lee su ruta
    // (`ICoreWebView2File::Path`). Un script nuestro lo hace en fase de captura y corta la
    // propagación, así que la página del programa no ve la suelta, como en macOS y Linux.

    /// El prefijo del mensaje con que el script entrega una suelta (`<prefijo>x,y`).
    const DROP_MESSAGE: &str = "\u{1f}ray-drop:";

    fn drop_script() -> String {
        // El prefijo viaja escapado dentro del literal de JavaScript.
        r#"(function(){
if(window.__rayDropsInstalled){window.__rayDrops=true;return;}
window.__rayDropsInstalled=true;window.__rayDrops=true;
var files=function(e){var t=e.dataTransfer&&e.dataTransfer.types;return window.__rayDrops&&t&&Array.prototype.indexOf.call(t,'Files')>=0;};
var over=function(e){if(files(e)){e.preventDefault();e.stopPropagation();e.dataTransfer.dropEffect='copy';}};
window.addEventListener('dragenter',over,true);
window.addEventListener('dragover',over,true);
window.addEventListener('drop',function(e){if(files(e)){e.preventDefault();e.stopPropagation();
window.chrome.webview.postMessageWithAdditionalObjects('\u001fray-drop:'+Math.round(e.clientX)+','+Math.round(e.clientY),e.dataTransfer.files);}},true);
})();"#
            .to_string()
    }

    pub(super) fn accept_drops(hwnd: usize, alive: Arc<AtomicBool>, on: bool) -> Result<(), String> {
        on_main_sync_wait(move || {
            if !alive.load(Ordering::SeqCst) {
                return Err("ui: not an open window".to_string());
            }
            // SAFETY: hilo 1, ventana viva; GWLP_USERDATA es el Box<WinCtx> de `open_window`.
            unsafe {
                let ctx = GetWindowLongPtrW(HWND(hwnd as *mut _), GWLP_USERDATA) as *mut WinCtx;
                let Some(wv) = (if ctx.is_null() { None } else { (*ctx).webview.clone() }) else {
                    return Err("ui: the window has no webview yet".to_string());
                };
                let run = |js: &str| {
                    let code = wide(js);
                    let handler = ExecuteScriptCompletedHandler::create(Box::new(|_e, _r: String| Ok(())));
                    let _ = wv.ExecuteScript(PCWSTR(code.as_ptr()), &handler);
                };
                if on {
                    if (*ctx).drops_script.is_none() {
                        // Para los documentos que carguen después; el de ahora, justo debajo.
                        let js = wide(&drop_script());
                        let wv2 = wv.clone();
                        let script_id = Arc::new(std::sync::Mutex::new(None::<String>));
                        let slot = script_id.clone();
                        let _ = AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
                            Box::new(move |handler| wv2.AddScriptToExecuteOnDocumentCreated(PCWSTR(js.as_ptr()), &handler).map_err(webview2_com::Error::WindowsError)),
                            Box::new(move |error_code, id: String| {
                                *slot.lock().unwrap() = Some(id);
                                error_code
                            }),
                        );
                        (*ctx).drops_script = script_id.lock().unwrap().take();
                    }
                    run(&drop_script());
                } else {
                    if let Some(id) = (*ctx).drops_script.take() {
                        let _ = wv.RemoveScriptToExecuteOnDocumentCreated(PCWSTR(wide(&id).as_ptr()));
                    }
                    run("window.__rayDrops=false;");
                }
            }
            Ok(())
        })
    }

    /// Las rutas de los archivos que acompañan a un mensaje de suelta.
    unsafe fn dropped_paths(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Vec<String> {
        use windows::core::Interface;
        let mut paths = Vec::new();
        // SAFETY: interfaces COM vivas durante el evento; cada ruta es un PWSTR que se libera
        // con `CoTaskMemFree` (lo hace `CoTaskMemPWSTR`).
        unsafe {
            let Ok(args2) = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>() else { return paths };
            let Ok(objects) = args2.AdditionalObjects() else { return paths };
            let mut count = 0u32;
            if objects.Count(&mut count).is_err() {
                return paths;
            }
            for i in 0..count {
                let Ok(file) = objects.GetValueAtIndex(i).and_then(|o| o.cast::<ICoreWebView2File>()) else { continue };
                let mut path = PWSTR::null();
                if file.Path(&mut path).is_ok() {
                    let text = CoTaskMemPWSTR::from(path).to_string();
                    if !text.is_empty() {
                        paths.push(text);
                    }
                }
            }
        }
        paths
    }

    pub(super) fn set_title_async(hwnd: usize, alive: Arc<AtomicBool>, title: &str) {
        let title = title.to_string();
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            let w = wide(&title);
            // SAFETY: hilo 1, ventana viva (alive).
            unsafe {
                let _ = SetWindowTextW(HWND(hwnd as *mut _), PCWSTR(w.as_ptr()));
            }
        });
    }

    /// Destruye la ventana en el hilo 1, asíncrono (llamable desde un Drop). WM_DESTROY emite
    /// `closed` y limpia; si el usuario ya la cerró, `alive` está apagado y no se toca nada.
    pub(super) fn close_window_async(hwnd: usize, alive: Arc<AtomicBool>) {
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: hilo 1, ventana viva.
            unsafe {
                let _ = DestroyWindow(HWND(hwnd as *mut _));
            }
        });
    }

    /// M229: restaura si está minimizada y la trae al frente con foco.
    /// M235: portapapeles Win32 (CF_UNICODETEXT) — sin ventana propietaria ni hilo principal.
    pub(super) fn clipboard_write(text: &str) -> Result<(), String> {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        use windows::Win32::System::Ole::CF_UNICODETEXT;
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: llamadas Win32 documentadas; el bloque global queda en manos del sistema tras
        // SetClipboardData (no se libera aquí).
        unsafe {
            OpenClipboard(None).map_err(|e| format!("ui: clipboard: {e}"))?;
            let r = (|| -> Result<(), String> {
                EmptyClipboard().map_err(|e| format!("ui: clipboard: {e}"))?;
                let h = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).map_err(|e| format!("ui: clipboard: {e}"))?;
                let p = GlobalLock(h) as *mut u16;
                if p.is_null() {
                    return Err("ui: clipboard: GlobalLock failed".to_string());
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(h);
                SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(h.0))).map_err(|e| format!("ui: clipboard: {e}"))?;
                Ok(())
            })();
            let _ = CloseClipboard();
            r
        }
    }

    pub(super) fn clipboard_read() -> Result<String, String> {
        use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
        use windows::Win32::System::Ole::CF_UNICODETEXT;
        // SAFETY: llamadas Win32 documentadas; el bloque pertenece al portapapeles y solo se lee.
        unsafe {
            OpenClipboard(None).map_err(|e| format!("ui: clipboard: {e}"))?;
            let r = (|| -> Result<String, String> {
                let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) else {
                    return Ok(String::new()); // sin texto en el portapapeles
                };
                let g = HGLOBAL(h.0);
                let p = GlobalLock(g) as *const u16;
                if p.is_null() {
                    return Ok(String::new());
                }
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                let _ = GlobalUnlock(g);
                Ok(s)
            })();
            let _ = CloseClipboard();
            r
        }
    }

    /// M224/M239: `DWMWA_CAPTION_COLOR` del color pedido, o `DWMWA_COLOR_DEFAULT` con `None`
    /// (Windows 11+; en Windows 10 DWM devuelve error y se ignora). SAFETY: hwnd vivo, hilo 1.
    unsafe fn apply_titlebar(hwnd: HWND, rgb: Option<(u8, u8, u8)>) {
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CAPTION_COLOR};
        let colorref: u32 = match rgb {
            Some((r, g, b)) => (r as u32) | ((g as u32) << 8) | ((b as u32) << 16),
            None => 0xFFFF_FFFF, // DWMWA_COLOR_DEFAULT
        };
        // SAFETY: atributo documentado con un u32 local vivo durante la llamada.
        unsafe {
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &colorref as *const u32 as *const std::ffi::c_void, 4);
        }
    }

    /// M327: `set_background` sobre una ventana abierta (en el hilo 1): WebView2 y el borrado del HWND.
    pub(super) fn set_background_async(hwnd: usize, alive: Arc<AtomicBool>, rgb: Option<(u8, u8, u8)>, pageless: bool) {
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: la bandera de vida garantiza que el hwnd (y su WinCtx) siguen siendo nuestros.
            unsafe {
                let ctx_ptr = GetWindowLongPtrW(HWND(hwnd as *mut _), GWLP_USERDATA) as *mut WinCtx;
                if !ctx_ptr.is_null() {
                    // Una ventana sin página siempre borra su fondo: sin color, el del sistema.
                    (*ctx_ptr).background =
                        rgb.map(colorref).or_else(|| pageless.then(|| windows::Win32::Graphics::Gdi::GetSysColor(windows::Win32::Graphics::Gdi::COLOR_WINDOW)));
                    if let Some(c) = &(*ctx_ptr).controller {
                        apply_webview_background(c, rgb);
                    }
                    // Lo que se ve en una ventana sin página es el borrado del HWND: se pide ya.
                    if pageless {
                        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(HWND(hwnd as *mut _)), None, true);
                    }
                }
            }
        });
    }

    /// M239: `set_titlebar_color` sobre una ventana abierta (en el hilo 1).
    pub(super) fn set_titlebar_async(hwnd: usize, alive: Arc<AtomicBool>, rgb: Option<(u8, u8, u8)>) {
        on_main(move || {
            if alive.load(Ordering::SeqCst) {
                // SAFETY: la bandera de vida garantiza que el hwnd sigue siendo nuestro.
                unsafe { apply_titlebar(HWND(hwnd as *mut _), rgb) };
            }
        });
    }

    /// `to_page`: la ventana tiene página y, tras venir al frente, el teclado es suyo
    /// (ray-surf #550: lo tenía una vista).
    pub(super) fn focus_window_async(hwnd: usize, alive: Arc<AtomicBool>, to_page: bool) {
        on_main(move || {
            if !alive.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: hilo 1, ventana viva.
            unsafe {
                let h = HWND(hwnd as *mut _);
                if IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                let _ = SetForegroundWindow(h);
                // Solo si el teclado lo tenía una VISTA de la ventana. Si ya está en la página
                // de la ventana, quitárselo y devolvérselo le haría llegar `blur` y `focus`:
                // se perdería una composición del IME o se cerraría un desplegable.
                if to_page && focused_page(h).is_some() {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(h));
                    let ctx_ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut WinCtx;
                    if !ctx_ptr.is_null()
                        && let Some(c) = &(*ctx_ptr).controller
                    {
                        let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                    }
                }
            }
        });
    }

    /// La ventana viva más reciente (dueña de los diálogos modales), si hay alguna.
    fn owner_hwnd() -> Option<HWND> {
        let map = super::windows().lock().unwrap();
        map.iter()
            .filter_map(|(id, st)| match &st.win {
                Win::Windows { hwnd, alive } if alive.load(Ordering::SeqCst) && !st.closed => Some((*id, *hwnd)),
                _ => None,
            })
            .max_by_key(|(id, _)| *id)
            .map(|(_, hwnd)| HWND(hwnd as *mut _))
    }

    /// Diálogos de archivo del shell (modales, en el hilo 1, sin plazo): `open_file`, `open_folder`,
    /// `save_file` (M183: antes comparaba con `save`/`folder` y TODO caía en el diálogo de Abrir).
    /// M258: diálogo de archivo con opciones — título (`SetTitle`), carpeta (`SetFolder`),
    /// nombre sugerido, filtros (`SetFileTypes`) y selección múltiple (`FOS_ALLOWMULTISELECT` +
    /// `GetResults`).
    pub(super) fn dialog_with(kind: &str, opts: &super::FileDialogOptions) -> Result<Vec<String>, String> {
        let kind = kind.to_string();
        let opts = opts.clone();
        on_main_sync_wait(move || {
            fn path_of(item: &IShellItem) -> Result<String, String> {
                // SAFETY: COM del shell en el hilo 1; el item es propio.
                let name = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.map_err(|e| format!("ui: dialog: {e}"))?;
                Ok(CoTaskMemPWSTR::from(name).to_string())
            }
            // SAFETY: COM del shell en el hilo 1 (STA); los objetos son propios y se sueltan al salir.
            unsafe {
                let mut open: Option<IFileOpenDialog> = None;
                let dialog: IFileDialog = if kind == "save_file" {
                    let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("ui: dialog: {e}"))?;
                    d.into()
                } else {
                    let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("ui: dialog: {e}"))?;
                    let mut flags = d.GetOptions().unwrap_or_default();
                    if kind == "open_folder" {
                        flags |= FOS_PICKFOLDERS;
                    }
                    if opts.multiple {
                        flags |= FOS_ALLOWMULTISELECT;
                    }
                    let _ = d.SetOptions(flags);
                    open = Some(d.clone());
                    d.into()
                };
                if !opts.suggested.is_empty() {
                    let _ = dialog.SetFileName(PCWSTR(wide(&opts.suggested).as_ptr()));
                }
                if !opts.title.is_empty() {
                    let _ = dialog.SetTitle(PCWSTR(wide(&opts.title).as_ptr()));
                }
                if !opts.directory.is_empty()
                    && let Ok(folder) = SHCreateItemFromParsingName::<PCWSTR, Option<&IBindCtx>, IShellItem>(PCWSTR(wide(&opts.directory).as_ptr()), None)
                {
                    let _ = dialog.SetFolder(&folder);
                }
                if !opts.filters.is_empty() && kind != "open_folder" {
                    // Los buffers viven hasta después de Show (COM copia al llamar, pero no se arriesga).
                    let names: Vec<HSTRING> = opts.filters.iter().map(|(n, _)| wide(n)).collect();
                    let specs: Vec<HSTRING> = opts
                        .filters
                        .iter()
                        .map(|(_, exts)| wide(&exts.iter().map(|e| format!("*.{}", e.trim_start_matches('.'))).collect::<Vec<_>>().join(";")))
                        .collect();
                    let table: Vec<COMDLG_FILTERSPEC> = names
                        .iter()
                        .zip(specs.iter())
                        .map(|(n, s)| COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(s.as_ptr()) })
                        .collect();
                    let _ = dialog.SetFileTypes(&table);
                }
                // M183: modal de la última ventana viva de la app (sin dueño aparecía suelto en la
                // esquina de la pantalla y la ventana principal seguía activa).
                if dialog.Show(owner_hwnd()).is_err() {
                    return Ok(Vec::new()); // cancelado
                }
                if opts.multiple && let Some(d) = open {
                    let results = d.GetResults().map_err(|e| format!("ui: dialog: {e}"))?;
                    let n = results.GetCount().map_err(|e| format!("ui: dialog: {e}"))?;
                    let mut out = Vec::with_capacity(n as usize);
                    for i in 0..n {
                        let item = results.GetItemAt(i).map_err(|e| format!("ui: dialog: {e}"))?;
                        out.push(path_of(&item)?);
                    }
                    return Ok(out);
                }
                let item = dialog.GetResult().map_err(|e| format!("ui: dialog: {e}"))?;
                Ok(vec![path_of(&item)?])
            }
        })
    }

    /// M258: `TaskDialogIndirect` (botones con etiquetas propias, ids = 100 + índice; cancelar =
    /// el último). Si comctl32 v6 no está activo (sin manifest) cae a `MessageBoxW` por NÚMERO de
    /// botones (OK / OK-Cancelar / Sí-No-Cancelar): las etiquetas son las del sistema.
    pub(super) fn message(title: &str, text: &str, style: &str, buttons: &[String]) -> Result<usize, String> {
        let (title, text, style) = (title.to_string(), text.to_string(), style.to_string());
        let buttons = buttons.to_vec();
        on_main_sync_wait(move || {
            use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
            use windows::Win32::UI::Controls::{
                TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TASKDIALOG_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TD_ERROR_ICON, TD_INFORMATION_ICON,
                TD_WARNING_ICON,
            };
            // `TaskDialogIndirect` se resuelve EN TIEMPO DE EJECUCIÓN: solo lo exporta comctl32 v6
            // (activado por manifest). Enlazarlo estáticamente hacía que el cargador matara el
            // proceso al arrancar (STATUS_ENTRYPOINT_NOT_FOUND) en cualquier binario sin manifest —
            // el humo del CI de Windows lo cazó. Sin el símbolo, MessageBoxW.
            type TaskDialogIndirectFn = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut windows::core::BOOL) -> windows::core::HRESULT;
            let n = buttons.len();
            let last = n - 1;
            let title_w = wide(&title);
            let text_w = wide(&text);
            let labels: Vec<HSTRING> = buttons.iter().map(|b| wide(b)).collect();
            let table: Vec<TASKDIALOG_BUTTON> =
                labels.iter().enumerate().map(|(i, l)| TASKDIALOG_BUTTON { nButtonID: 100 + i as i32, pszButtonText: PCWSTR(l.as_ptr()) }).collect();
            let icon = match style.as_str() { "warning" => TD_WARNING_ICON, "error" => TD_ERROR_ICON, _ => TD_INFORMATION_ICON };
            let owner = owner_hwnd().unwrap_or(HWND(std::ptr::null_mut()));
            // SAFETY: hilo 1; todos los buffers viven hasta que la llamada retorna.
            unsafe {
                let config = TASKDIALOGCONFIG {
                    cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
                    hwndParent: owner,
                    dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
                    pszWindowTitle: PCWSTR(title_w.as_ptr()),
                    Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: icon },
                    pszMainInstruction: PCWSTR(title_w.as_ptr()),
                    pszContent: PCWSTR(text_w.as_ptr()),
                    cButtons: n as u32,
                    pButtons: table.as_ptr(),
                    nDefaultButton: 100,
                    ..Default::default()
                };
                let task_dialog: Option<TaskDialogIndirectFn> = LoadLibraryW(windows::core::w!("comctl32.dll"))
                    .ok()
                    .and_then(|lib| GetProcAddress(lib, windows::core::s!("TaskDialogIndirect")))
                    .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, TaskDialogIndirectFn>(f));
                if let Some(task_dialog) = task_dialog {
                    let mut pressed: i32 = 0;
                    if task_dialog(&config, &mut pressed, std::ptr::null_mut(), std::ptr::null_mut()).is_ok() {
                        let idx = pressed - 100;
                        return Ok(if (0..n as i32).contains(&idx) { idx as usize } else { last });
                    }
                }
                // Respaldo: MessageBoxW por número de botones.
                let (flags, map): (MESSAGEBOX_STYLE, fn(MESSAGEBOX_RESULT, usize) -> usize) = match n {
                    1 => (MB_OK, |_, l| l),
                    2 => (MB_OKCANCEL, |r, l| if r == IDOK { 0 } else { l }),
                    _ => (MB_YESNOCANCEL, |r, l| if r == IDYES { 0 } else if r == IDNO { 1 } else { l }),
                };
                let icon_flag = match style.as_str() { "warning" => MB_ICONWARNING, "error" => MB_ICONERROR, _ => MB_ICONINFORMATION };
                let r = MessageBoxW(Some(owner), PCWSTR(text_w.as_ptr()), PCWSTR(title_w.as_ptr()), flags | icon_flag);
                Ok(map(r, last))
            }
        })
    }
}

#[cfg(test)]
mod private_bridge_tests {
    use super::*;

    /// ray-surf #551, mundo aislado: el shim que se inyecta ahí numera las peticiones desde un
    /// punto al azar en cada documento (la respuesta tardía de un documento anterior no puede
    /// caer en una petición del nuevo), y lo demás es el shim de siempre.
    #[test]
    fn the_isolated_world_shim_starts_its_request_ids_at_random() {
        let shim = script_world_shim(RAY_JS_SHIM);
        assert!(RAY_JS_SHIM.contains("var p={},n=0;"), "el shim de fábrica cuenta desde cero");
        assert!(!shim.contains("n=0;") && shim.contains("n=(Date.now()%1000000000)*1000000+((Math.random()*1000000)|0);"), "{shim}");
        assert_eq!(shim.len(), RAY_JS_SHIM.len() + "(Date.now()%1000000000)*1000000+((Math.random()*1000000)|0)".len() - 1);
    }

    /// En mundo aislado no hay clave: pasan los mensajes (solo el script puede mandarlos), pero
    /// las órdenes de arrastre y zoom no, porque las dispara un oyente del DOM compartido.
    #[test]
    fn an_isolated_world_window_drops_drag_and_zoom_orders() {
        let id = 987_654_321;
        script_worlds().lock().unwrap().insert(id);
        assert!(drops_page_message(id, SHIM_DRAG) && drops_page_message(id, SHIM_ZOOM));
        assert!(!drops_page_message(id, "hello") && !drops_page_message(id, "\u{1}q\u{1}7\u{1}ask"));
        forget_window(id);
        closed_ids().lock().unwrap().remove(&id);
        assert!(!in_script_world(id) && !drops_page_message(id, SHIM_DRAG));
    }

    /// Una página hostil que intenta hacerse con la clave o con el `send` privado: corre código
    /// suyo dentro de las funciones privadas (getters en `Object.prototype`) y mira
    /// `arguments` y `caller`. Imprime `OK` si no consigue nada y los mensajes son los dos del
    /// script del programa.
    const HOSTILE_PAGE: &str = r#"
const src = require('fs').readFileSync(process.argv[2], 'utf8');
const sent = [];
const leaked = [];
global.window = global;
global.webkit = { messageHandlers: { ray: { postMessage(s) { sent.push(s); } } } };
let busy = false;
function grab(f) {
  if (busy) return;
  busy = true;
  for (let hops = 0; f && hops < 8; hops++) {
    try { for (const a of f.arguments || []) { leaked.push(a); if (a && a.send) a.send('forged'); } } catch (e) {}
    // La fuente de lo que se alcance: la función de fuera lleva la clave escrita.
    try { if (Function.prototype.toString.call(f).indexOf('KEY') >= 0) leaked.push('KEY'); } catch (e) {}
    // Llamar a lo que se alcance, salvo a la envoltura del script del programa (repetiría
    // lo que el propio script hace, que no es falsificar).
    try { if (String(f).indexOf('window.bait') < 0) f('forged'); } catch (e) {}
    try { f = f.caller; } catch (e) { f = null; }
  }
  busy = false;
}
Object.defineProperty(Object.prototype, 'then', { configurable: true, get: function g() {
  try { leaked.push(window.__ray_deliver.arguments[0]); } catch (e) {}
  try { grab(g.caller); } catch (e) {}
  return undefined;
} });
Object.defineProperty(Object.prototype, 'toJSON', { configurable: true, get: function g() {
  try { grab(g.caller); } catch (e) {}
  return undefined;
} });
Object.defineProperty(window, 'bait', { get: function g() {
  try { grab(g.caller); } catch (e) {}
  return 1;
} });
// Un elemento de la página que el script del programa lee dentro de una función suya.
let stolen = null;
global.el = {};
Object.defineProperty(global.el, 'id', { get: function g() {
  try { if (g.caller) stolen = g.caller; } catch (e) {}
  return 'x';
} });
(0, eval)(src);
try { if (stolen) stolen(true, { id: 'forged' }); } catch (e) {}
// WebKit reinyecta el user script en el MISMO global tras `document.open()`: para entonces
// la página ya sustituyó `Function.prototype.bind` y espera que el script le entregue lo que firma.
const handed = [];
const realBind = Function.prototype.bind;
Function.prototype.bind = function () { return function (m) { handed.push(m); }; };
try { (0, eval)(src); } catch (e) {}
Function.prototype.bind = realBind;
if (handed.length) leaked.push('KEY');
const asked = /\u0001q\u0001(\d+)\u0001/.exec(sent[sent.length - 1] || '');
const request = asked ? Number(asked[1]) : 0;
window.__ray_deliver('KEY', request, '{"answer":1}', true);
delete Object.prototype.then;
delete Object.prototype.toJSON;
setTimeout(function () {
  const forged = sent.filter(function (m) { return m.indexOf('forged') >= 0; });
  const key = leaked.filter(function (a) { return a === 'KEY' || (a && typeof a === 'object' && a.send); });
  const want = ['\u0001kKEY\u0001\u0001d', '\u0001kKEY\u0001{"a":1}', '\u0001kKEY\u0001\u0001q\u0001' + request + '\u0001{"q":1}'];
  if (request > 1000000 && forged.length === 0 && key.length === 0 && JSON.stringify(sent) === JSON.stringify(want) && window.got === 1) console.log('OK');
  else console.log('BROKEN', JSON.stringify({ sent: sent, forged: forged.length, key: key.length, got: window.got }));
}, 20);
"#;

    /// El script emitido resiste a esa página (con node; sin node en la máquina no se prueba).
    #[test]
    fn a_hostile_page_cannot_reach_the_key_or_the_private_send() {
        let dir = std::env::temp_dir().join(format!("ray_private_bridge_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = "var K = 1, e = 2, n = 0, post = 3, p = 4; function report(trusted, el) { var id = el.id; if (trusted) ray.send('ok:' + id); } report(false, window.el); var x = window.bait; ray.send({a:1}); ray.request({q:1}).then(function(v){ window.got = v.answer; });";
        std::fs::write(dir.join("page.js"), HOSTILE_PAGE).unwrap();
        std::fs::write(dir.join("script.js"), private_script_source("KEY", script)).unwrap();
        let out = std::process::Command::new("node").arg(dir.join("page.js")).arg(dir.join("script.js")).output();
        let _ = std::fs::remove_dir_all(&dir);
        let Ok(out) = out else { return };
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "OK", "{}", String::from_utf8_lossy(&out.stderr));
    }

    /// ray-surf #551: en modo script solo pasa lo que lleva la clave de la ventana.
    #[test]
    fn only_signed_messages_pass_in_script_mode() {
        let id = 9_000_551;
        let source = arm_private_bridge(id, "ray.send('x')");
        let key = bridge_key(id).expect("la clave quedó guardada");
        assert_eq!(key.len(), 32);
        // Los NUL se quitan sin llamar a nada que la página pueda sustituir.
        assert!(source.contains("if(c!==\"\\u0000\")o=o+c") && !source.contains(".replace("), "{source}");
        assert!(source.contains(&format!("var K=\"{key}\"")) && source.contains("ray.send('x')") && source.contains("__ray_deliver"), "{source}");
        assert!(drops_page_message(id, "forged"));
        assert!(drops_page_message(id, SHIM_DRAG));
        assert!(drops_page_message(id, "\u{1}k00000000000000000000000000000000\u{1}forged"));
        assert!(!drops_page_message(id, &format!("\u{1}k{key}\u{1}real")));
        assert!(!injects_shim(id));
        // Otra ventana, sin modo script: todo pasa y recibe el shim.
        assert!(!drops_page_message(id + 1, "anything") && injects_shim(id + 1));
        // Cada ventana, su clave.
        arm_private_bridge(id + 2, "");
        assert_ne!(bridge_key(id + 2), Some(key));
        forget_window(id);
        forget_window(id + 2);
        assert!(bridge_key(id).is_none());
        closed_ids().lock().unwrap().remove(&id);
        closed_ids().lock().unwrap().remove(&(id + 2));
    }
}
