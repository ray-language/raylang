//! M146 — std/ui: ventana + webview. La batería corre contra el backend HEADLESS
//! (`RAY_UI_BACKEND=headless` — CI no tiene sesión gráfica; las ventanas son filas en memoria y
//! `close(h)` sintetiza el evento `closed`) en VM e intérprete; el camino AppKit real se
//! verifica con dogfood manual en macOS. El aparcado de verdad (la fibra espera en el self-pipe
//! de la cola y otra fibra cierra la ventana) se cubre en el test de la VM.

use std::path::PathBuf;
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("ray_ui_{name}"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn run_headless(cmd: &mut Command) -> (String, i32) {
    cmd.env("RAY_UI_BACKEND", "headless");
    let out = cmd.stdin(std::process::Stdio::null()).output().expect("corre");
    (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.code().unwrap_or(-1))
}

const PROG: &str = r#"import std/ui;

fn main() {
    match (ui.open("Test", "http://127.0.0.1:1/", 0, 600)) {
        Result.Ok(_) => print("bad: size 0 accepted"),
        Result.Err(e) => print("size rejected: " + to_string(e.contains("unsupported window size"))),
    }
    match (ui.open("Test", "http://127.0.0.1:1/", 800, 600)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            print("eval ok: " + to_string(ui.eval_js(h, "document.title").is_ok()));
            match (ui.next_event_timeout(50)) {
                Result.Ok(o) => match (o) {
                    Option.None => print("quiet queue: true"),
                    Option.Some(_) => print("bad: unexpected event"),
                },
                Result.Err(e) => print("err: " + e),
            }
            let _ = close(h);
            match (ui.next_event()) {
                Result.Ok(e) => print("event: " + e.kind + ", same window: " + to_string(e.window == h)),
                Result.Err(e) => print("err: " + e),
            }
            print("eval after close: " + to_string(ui.eval_js(h, "1").is_err()));
        },
    }
}
"#;

const WANT: &str = "size rejected: true\neval ok: true\nquiet queue: true\n\
event: closed, same window: true\neval after close: true\n";

/// M210 (feedback 27 de ray-remote): `ui.open_with` con `WindowOptions` — mínimo, redimensionable,
/// centrado y autosave. En headless las opciones se validan y la ventana es una fila en memoria.
/// M224: `titlebar_color` acepta `#rrggbb` (vacío = sistema) y rechaza cualquier otra forma.
const OPEN_WITH_PROGRAM: &str = r##"
import std/ui;

fn main() {
    var o = ui.options(1024, 720);
    o.min_width = 640;
    o.min_height = 480;
    o.resizable = false;
    o.autosave = "main";
    o.titlebar_color = "#1f2430";
    o.background = "#21242f";
    o.minimizable = false;
    match (ui.open_with("Opts", "http://127.0.0.1:1/", o)) {
        Result.Ok(h) => { print("opened: " + to_string(h > 0)); print("focus: " + to_string(ui.focus(h).is_ok())); let _ = close(h); print("focus closed: " + to_string(ui.focus(h).is_err())); },
        Result.Err(e) => print("open failed: " + e),
    }
    var bad = ui.options(400, 300);
    bad.min_width = 800;
    match (ui.open_with("Bad", "http://127.0.0.1:1/", bad)) {
        Result.Ok(_) => print("bad: minimum larger than the window accepted"),
        Result.Err(e) => print("min rejected: " + to_string(e.contains("unsupported minimum size"))),
    }
    var ugly = ui.options(400, 300);
    ugly.titlebar_color = "red";
    match (ui.open_with("Ugly", "http://127.0.0.1:1/", ugly)) {
        Result.Ok(_) => print("ugly: a non-#rrggbb color accepted"),
        Result.Err(e) => print("color rejected: " + to_string(e.contains("unsupported titlebar color 'red'"))),
    }
    var bg = ui.options(400, 300);
    bg.background = "dark";
    match (ui.open_with("Bg", "http://127.0.0.1:1/", bg)) {
        Result.Ok(_) => print("bg: a non-#rrggbb background accepted"),
        Result.Err(e) => print("background rejected: " + to_string(e.contains("unsupported background color 'dark'"))),
    }
    // ray-sublime #508: `menu_bar` acepta "", "show" y "hide".
    var about = ui.options(400, 300);
    about.menu_bar = "hide";
    print("menu_bar hide: " + to_string(ui.open_with("About", "http://127.0.0.1:1/", about).is_ok()));
    about.menu_bar = "none";
    match (ui.open_with("About", "http://127.0.0.1:1/", about)) {
        Result.Ok(_) => print("menu_bar: an unknown value accepted"),
        Result.Err(e) => print("menu_bar rejected: " + to_string(e.contains("unsupported menu_bar 'none'"))),
    }
}
"##;

#[test]
fn open_with_validates_its_options_on_both_engines() {
    let path = tmp("open_with").join("main.ray");
    std::fs::write(&path, OPEN_WITH_PROGRAM).unwrap();
    for interp in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_raylang"));
        if interp {
            cmd.arg("--interp");
        }
        let (out, code) = run_headless(cmd.arg(&path));
        assert_eq!(code, 0, "{out}");
        assert_eq!(out, "opened: true\nfocus: true\nfocus closed: true\nmin rejected: true\ncolor rejected: true\nbackground rejected: true\nmenu_bar hide: true\nmenu_bar rejected: true\n", "interp={interp}\n{out}");
    }
}

/// ray-sublime #511: un tabulador en el título de un item desplazaba los campos de la
/// codificación (lo de detrás se leía como atajo) y el menú entero fallaba. El texto de atajo
/// que no enlaza nada llega al runtime en su campo (lo dice la traza), y un tabulador en el
/// `tag`, que no se puede reescribir, viaja escapado y llega entero.
#[test]
fn a_tab_in_a_menu_title_does_not_break_the_menu_and_the_shortcut_label_arrives() {
    const PROGRAM: &str = r#"import std/ui;
fn main() {
    var seq = ui.item("b", "Side Bar", "");
    seq.shortcut_label = "Ctrl+K,\tCtrl+B";
    var bound = ui.item("s", "Save", "cmd+s");
    bound.shortcut_label = "Ctrl+S";
    match (ui.menu("Probe", [ui.item("a", "Upper Case\tCtrl+K, Ctrl+U", ""), seq, bound])) {
        Result.Ok(_) => print("ok"),
        Result.Err(e) => print(e),
    }
    // Un tabulador o una barra en el `tag` (una ruta) no desplaza nada: el tag llega entero.
    match (ui.menu("Paths", [ui.item("C:\\tmp\\a\tb", "T", "")])) {
        Result.Ok(_) => print(to_string(ui.set_menu_item("C:\\tmp\\a\tb", true, false).is_ok())),
        Result.Err(e) => print(e),
    }
    print(to_string(ui.set_menu_title("a", "Lower\tCase").is_ok() && ui.set_menu_title("C:\\tmp\\a\tb", "Line\nbreak").is_ok()));
}
"#;
    let path = tmp("menu_tab").join("main.ray");
    std::fs::write(&path, PROGRAM).unwrap();
    for interp in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_raylang"));
        if interp {
            cmd.arg("--interp");
        }
        let out = cmd.arg(&path).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").stdin(std::process::Stdio::null()).output().expect("corre");
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert_eq!(stdout, "ok\ntrue\ntrue\n", "interp={interp}\n{stderr}");
        assert!(stderr.contains("[ui] shortcut labels Probe: Side Bar=Ctrl+K, Ctrl+B | Save=Ctrl+S\n"), "interp={interp}\n{stderr}");
    }
}

/// M217 (ray-sublime #8, #9): con `RAY_UI_TRACE=1` el headless escribe en stderr cada open y eval_js
/// (y por tanto cada `ui.reply`), y con `RAY_UI_EXIT_AFTER_MS=N` el proceso termina solo (salida 0)
/// tras N ms sin eventos — sin `perl -e alarm` en CI. La fibra estaba aparcada en `next_event()`.
#[test]
fn headless_trace_and_exit_after_idle() {
    let path = tmp("trace_exit").join("main.ray");
    std::fs::write(&path, "import std/ui;\nfn main() {\n    match (ui.open(\"T\", \"http://127.0.0.1:1/\", 320, 200)) {\n        Result.Ok(h) => { let _ = ui.eval_js(h, \"reply(1)\"); print(\"opened\"); let _ = ui.next_event(); print(\"never\"); },\n        Result.Err(e) => print(e),\n    }\n}\n").unwrap();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_raylang"))
        .arg(&path)
        .env("RAY_UI_BACKEND", "headless")
        .env("RAY_UI_TRACE", "1")
        .env("RAY_UI_EXIT_AFTER_MS", "300")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(15), "termina solo");
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    let so = String::from_utf8_lossy(&out.stdout);
    assert!(err.contains("[ui] open 1 T http://127.0.0.1:1/") && err.contains("[ui] eval 1 reply(1)") && err.contains("[ui] exit"), "{err}");
    assert_eq!(so, "opened\n", "la salida anterior al cierre se conserva; 'never' no llega");
}

#[test]
fn headless_battery_matches_on_all_three_engines() {
    let base = tmp("battery");
    std::fs::write(base.join("prog.ray"), PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code) =
            run_headless(Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base));
        assert_eq!(code, 0, "{engine}: exit 0");
        assert_eq!(out, WANT, "{engine}: salida exacta");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code) = run_headless(&mut Command::new(&bin));
        assert_eq!(code, 0, "nativo: exit 0");
        assert_eq!(out, WANT, "nativo ≡ VM");
    }
}

// El aparcado real: la fibra principal espera en `next_event()` (cola vacía → se aparca en el
// self-pipe) y una fibra aparte cierra la ventana 100 ms después — el evento la despierta. Y el
// canal de `events()` entrega lo mismo vía la fibra-bomba.
const PARK_PROG: &str = r#"import std/ui;
import std/time;

fn main() {
    let h = match (ui.open("Park", "http://127.0.0.1:1/", 320, 200)) {
        Result.Ok(w) => w,
        Result.Err(e) => {
            print("open failed: " + e);
            return;
        },
    };
    spawn(fn() {
        time.sleep(100);
        let _ = close(h);
    });
    let t0 = time.monotonic();
    match (ui.next_event()) {
        Result.Ok(e) => {
            let waited = time.monotonic() - t0;
            print("parked event: " + e.kind + ", waited: " + to_string(waited >= 80));
        },
        Result.Err(e) => print("err: " + e),
    }

    let ch = ui.events();
    let h2 = match (ui.open("Park2", "http://127.0.0.1:1/", 320, 200)) {
        Result.Ok(w) => w,
        Result.Err(e) => {
            print("open failed: " + e);
            return;
        },
    };
    spawn(fn() {
        time.sleep(50);
        let _ = close(h2);
    });
    match (recv(ch)) {
        Option.Some(e) => {
            print("channel event: " + e.kind + ", same window: " + to_string(e.window == h2));
        },
        Option.None => print("bad: channel closed"),
    }
}
"#;

#[test]
fn the_fiber_parks_and_the_events_channel_pumps() {
    const WANT_PARK: &str = "parked event: closed, waited: true\nchannel event: closed, same window: true\n";
    let base = tmp("park");
    std::fs::write(base.join("prog.ray"), PARK_PROG).unwrap();
    let (out, code) =
        run_headless(Command::new(env!("CARGO_BIN_EXE_ray")).args(["--vm", "prog.ray"]).current_dir(&base));
    assert_eq!(code, 0, "exit 0");
    assert_eq!(out, WANT_PARK, "salida exacta");
    // El nativo con el mismo programa: el aparcado por el fd (fibras) y la fibra-bomba.
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code) = run_headless(&mut Command::new(&bin));
        assert_eq!(code, 0, "nativo: exit 0");
        assert_eq!(out, WANT_PARK, "nativo ≡ VM");
    }
}

// M147d — el negativo de Linux (corre en CI-ubuntu, sin display ni WebKitGTK): `ui.open` SIN
// headless debe fallar LIMPIO y rápido (lib ausente o sin sesión gráfica — el plazo del gate es
// 5 s), jamás colgarse. Es la única aserción barata del backend GTK sin un desktop real.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_without_a_display_open_fails_clean_and_fast() {
    use std::time::Instant;
    let base = tmp("gtk_negative");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\n\nfn main() {\n    match (ui.open(\"X\", \"http://127.0.0.1:1/\", 320, 200)) {\n        Result.Ok(_) => print(\"bad: opened\"),\n        Result.Err(e) => print(\"clean err: \" + to_string(e.starts_with(\"ui:\"))),\n    }\n}\n",
    )
    .unwrap();
    let t0 = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["--vm", "prog.ray"])
        .env_remove("RAY_UI_BACKEND")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .current_dir(&base)
        .output()
        .expect("corre");
    let secs = t0.elapsed().as_secs();
    assert_eq!(out.status.code(), Some(0), "exit 0 (error como valor)");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "clean err: true\n", "Err limpio");
    assert!(secs < 15, "sin cuelgue (tardó {secs}s)");
}

// M148 — menús + diálogos de archivo, headless en los tres motores: menu() valida y no-opa;
// los diálogos se conducen con RAY_UI_PICK (set → Some, sin variable → None); el evento lleva
// el campo tag nuevo (vacío en closed).
const MENU_PROG: &str = r#"import std/ui;

fn main() {
    let items = [
        ui.item("new", "New", "n"),
        ui.item("quit", "Quit Game", ""),
    ];
    print("menu ok: " + to_string(ui.menu("Game", items).is_ok()));
    print("about ok: " + to_string(ui.set_about("Demo", "Version 1.0", "A demo app", "(c) 2026 Demo").is_ok()));
    let app_items = [
        ui.item("role:about", "About Demo", ""),
        ui.item("settings", "Settings...", ","),
    ];
    print("app_menu ok: " + to_string(ui.app_menu("Demo", app_items).is_ok()));
    match (ui.app_menu("Demo", [ui.item("", "x", "")])) {
        Result.Ok(_) => print("bad: app_menu empty tag accepted"),
        Result.Err(e) => print("app_menu empty tag rejected: " + to_string(e.contains("non-empty tag"))),
    }
    match (ui.menu("Bad", [ui.item("", "x", "")])) {
        Result.Ok(_) => print("bad: empty tag accepted"),
        Result.Err(e) => print("empty tag rejected: " + to_string(e.contains("non-empty tag"))),
    }
    match (ui.pick_file()) {
        Result.Ok(o) => match (o) {
            Option.Some(p) => print("picked: " + p),
            Option.None => print("pick cancelled"),
        },
        Result.Err(e) => print("err: " + e),
    }
    match (ui.save_file("draft.txt")) {
        Result.Ok(o) => match (o) {
            Option.Some(p) => print("save to: " + p),
            Option.None => print("save cancelled"),
        },
        Result.Err(e) => print("err: " + e),
    }
    match (ui.open("T", "http://127.0.0.1:1/", 320, 200)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            let _ = close(h);
            match (ui.next_event()) {
                Result.Ok(e) => print("event: " + e.kind + ", tag empty: " + to_string(e.tag == "")),
                Result.Err(e) => print("err: " + e),
            }
        },
    }
}
"#;

#[test]
fn menus_and_dialogs_match_on_all_three_engines() {
    const WANT_NONE: &str = "menu ok: true\nabout ok: true\napp_menu ok: true\n\
app_menu empty tag rejected: true\nempty tag rejected: true\npick cancelled\n\
save cancelled\nevent: closed, tag empty: true\n";
    const WANT_PICK: &str = "menu ok: true\nabout ok: true\napp_menu ok: true\n\
app_menu empty tag rejected: true\nempty tag rejected: true\npicked: /tmp/x.txt\n\
save to: /tmp/x.txt\nevent: closed, tag empty: true\n";
    let base = tmp("menus");
    std::fs::write(base.join("prog.ray"), MENU_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code) = run_headless(
            Command::new(env!("CARGO_BIN_EXE_ray"))
                .args([engine, "prog.ray"])
                .env_remove("RAY_UI_PICK")
                .current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0");
        assert_eq!(out, WANT_NONE, "{engine}: sin RAY_UI_PICK");
        let (out, code) = run_headless(
            Command::new(env!("CARGO_BIN_EXE_ray"))
                .args([engine, "prog.ray"])
                .env("RAY_UI_PICK", "/tmp/x.txt")
                .current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0 (pick)");
        assert_eq!(out, WANT_PICK, "{engine}: con RAY_UI_PICK");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code) = run_headless(Command::new(&bin).env("RAY_UI_PICK", "/tmp/x.txt"));
        assert_eq!(code, 0, "nativo: exit 0");
        assert_eq!(out, WANT_PICK, "nativo ≡ VM");
    }
}

/// M152 (puente IPC): el kind "message" viaja por el MISMO stream que closed/menu. En
/// headless lo inyecta RAY_UI_MSG (uno por ventana abierta) — batería de salida exacta.
const MSG_PROG: &str = r#"import std/ui;

fn main() {
    match (ui.open("A", "http://127.0.0.1:1/", 320, 200)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            match (ui.next_event()) {
                Result.Ok(e) => print("message: kind=" + e.kind + " same window=" + to_string(e.window == h) + " tag=" + e.tag),
                Result.Err(e) => print("err: " + e),
            }
            let _ = close(h);
            match (ui.next_event()) {
                Result.Ok(e) => print("then: " + e.kind),
                Result.Err(e) => print("err: " + e),
            }
        },
    }
}
"#;

#[test]
fn injected_messages_match_on_all_three_engines() {
    const WANT: &str = "message: kind=message same window=true tag=hello ipc\nthen: closed\n";
    let base = tmp("msg");
    std::fs::write(base.join("prog.ray"), MSG_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code) = run_headless(
            Command::new(env!("CARGO_BIN_EXE_ray"))
                .args([engine, "prog.ray"])
                .env("RAY_UI_MSG", "hello ipc")
                .current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0");
        assert_eq!(out, WANT, "{engine}: exact output");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("native build");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code) = run_headless(Command::new(&bin).env("RAY_UI_MSG", "hello ipc"));
        assert_eq!(code, 0, "native: exit 0");
        assert_eq!(out, WANT, "native ≡ VM");
    }
}

/// El argumento central de D1 (DESIGN §M152): los mensajes llegan TAMBIÉN por `events()` —
/// es el mismo stream, no un canal aparte que robaría eventos. VM (+ nativo), como el test
/// del park: `events()` usa spawn y el intérprete no tiene fibras.
const MSG_CHANNEL_PROG: &str = r#"import std/ui;

fn main() {
    let ch = ui.events();
    match (ui.open("B", "http://127.0.0.1:1/", 320, 200)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            if let Option.Some(e) = recv(ch) {
                print("via events: " + e.kind + " tag=" + e.tag + " same window=" + to_string(e.window == h));
            }
            let _ = close(h);
            if let Option.Some(e2) = recv(ch) {
                print("then: " + e2.kind);
            }
        },
    }
}
"#;

#[test]
fn messages_flow_through_the_events_channel_too() {
    const WANT: &str = "via events: message tag=ping same window=true\nthen: closed\n";
    let base = tmp("msg_chan");
    std::fs::write(base.join("prog.ray"), MSG_CHANNEL_PROG).unwrap();
    let (out, code) = run_headless(
        Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["--vm", "prog.ray"])
            .env("RAY_UI_MSG", "ping")
            .current_dir(&base),
    );
    assert_eq!(code, 0, "vm: exit 0");
    assert_eq!(out, WANT, "vm: exact output");
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("native build");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code) = run_headless(Command::new(&bin).env("RAY_UI_MSG", "ping"));
        assert_eq!(code, 0, "native: exit 0");
        assert_eq!(out, WANT, "native ≡ VM");
    }
}

/// M159 — `split_events()`: el fan-out puro raylang — los "message" por un canal, el resto
/// ("closed") por el otro. VM (+ nativo): usa spawn, como events().
const SPLIT_PROG: &str = r#"import std/ui;

fn main() {
    let pair = ui.split_events();
    let (msgs, other) = pair;
    match (ui.open("C", "http://127.0.0.1:1/", 320, 200)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            if let Option.Some(e) = recv(msgs) {
                print("msgs: " + e.kind + " tag=" + e.tag + " same window=" + to_string(e.window == h));
            }
            let _ = close(h);
            if let Option.Some(e2) = recv(other) {
                print("other: " + e2.kind);
            }
        },
    }
}
"#;

#[test]
fn split_events_routes_messages_and_the_rest() {
    const WANT: &str = "msgs: message tag=ping same window=true\nother: closed\n";
    let base = tmp("split");
    std::fs::write(base.join("prog.ray"), SPLIT_PROG).unwrap();
    let (out, code) = run_headless(
        Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["--vm", "prog.ray"])
            .env("RAY_UI_MSG", "ping")
            .current_dir(&base),
    );
    assert_eq!(code, 0, "vm: exit 0");
    assert_eq!(out, WANT, "vm: exact output");
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("native build");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code) = run_headless(Command::new(&bin).env("RAY_UI_MSG", "ping"));
        assert_eq!(code, 0, "native: exit 0");
        assert_eq!(out, WANT, "native ≡ VM");
    }
}

/// M152 — el E2E REAL del puente (macOS, ventana de verdad): la página llama
/// `window.ray.send("ping")` (disparado con eval_js — el retry absorbe la carrera
/// eval-antes-de-load) y el programa lo ve por `next_event_timeout`. `#[ignore]` porque
/// `ray test`/la batería fuerzan headless y CI no tiene sesión gráfica:
/// `cargo test --test ui_cli -- --ignored` en un mac local.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "opens a real window; run by hand on macOS: cargo test --test ui_cli -- --ignored"]
fn a_real_webview_message_reaches_the_program() {
    let base = tmp("msg_real");
    let prog = r#"import std/ui;
import std/time;

fn main() {
    match (ui.open("ipc", "about:blank", 320, 200)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            var got = "";
            var tries = 0;
            while (got == "" && tries < 50) {
                let _ = ui.eval_js(h, "window.ray && window.ray.send('ping')");
                match (ui.next_event_timeout(100)) {
                    Result.Ok(o) => match (o) {
                        Option.Some(e) => {
                            if (e.kind == "message") {
                                got = e.tag + " same window=" + to_string(e.window == h);
                            }
                        },
                        Option.None => {},
                    },
                    Result.Err(_) => {},
                }
                tries = tries + 1;
            }
            print("got: " + got);
            let _ = close(h);
        },
    }
}
"#;
    std::fs::write(base.join("prog.ray"), prog).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["--vm", "prog.ray"])
        .env_remove("RAY_UI_BACKEND")
        .current_dir(&base)
        .output()
        .expect("run with a real window");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("got: ping same window=true"),
        "the real bridge delivers the message:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// M231 — devtools del webview en la toolchain: apagadas por defecto, encendidas con `ray run
/// --devtools` o bajo `ray dev` (RAY_DEV_RELOAD). Headless lo deja en la traza. (En nativo lo
/// decide el build: ver el test del transpilador.)
#[test]
fn devtools_follow_the_run_flag_and_ray_dev() {
    let path = tmp("devtools").join("main.ray");
    std::fs::write(&path, "import std/ui;\nfn main() {\n    match (ui.open(\"D\", \"http://127.0.0.1:1/\", 320, 200)) {\n        Result.Ok(h) => { print(\"opened\"); let _ = close(h); },\n        Result.Err(e) => print(e),\n    }\n}\n").unwrap();
    let run = |flag: bool, dev: bool| -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ray"));
        cmd.arg("run");
        if flag {
            cmd.arg("--devtools");
        }
        cmd.arg(&path).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").env_remove("RAY_DEV_RELOAD");
        if dev {
            cmd.env("RAY_DEV_RELOAD", "1");
        }
        let out = cmd.stdin(std::process::Stdio::null()).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "opened\n");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(!run(false, false).contains("[ui] devtools"), "por defecto: apagadas");
    assert!(run(true, false).contains("[ui] devtools 1 on"), "--devtools");
    assert!(run(false, true).contains("[ui] devtools 1 on"), "bajo ray dev");
}

/// M226 — el esquema `ray://app/…`: los montajes se validan sin ventana (directorio inexistente y
/// prefijo con `..` → Err; bytes en memoria → Ok) en ambos motores. El servicio real (Range, ETag,
/// MIME, traversal) lo cubren los tests unitarios de `ray_runtime::ui::scheme`.
#[test]
fn ray_scheme_mounts_validate_on_both_engines() {
    let base = tmp("scheme_mounts");
    std::fs::write(base.join("index.html"), "<p>hi</p>").unwrap();
    let path = base.join("main.ray");
    std::fs::write(
        &path,
        format!(
            "import std/ui;\nfn main() {{\n    print(to_string(ui.mount_dir(\"site\", \"{dir}\").is_ok()));\n    print(to_string(ui.mount_dir(\"bad\", \"{dir}/missing\").is_err()));\n    match (ui.mount_dir(\"../up\", \"{dir}\")) {{ Result.Ok(_) => print(\"escaped\"), Result.Err(e) => print(e) }}\n    print(to_string(ui.mount_bytes(\"mem/a.txt\", b\"abc\").is_ok()));\n    print(to_string(ui.mount_bytes(\"\", b\"abc\").is_err()));\n}}\n",
            // Windows: la ruta con `\\` dentro de un literal raylang no compila (escapes) → `/`.
            dir = base.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code) = run_headless(Command::new(env!("CARGO_BIN_EXE_raylang")).args([engine]).arg(&path));
        assert_eq!(code, 0, "{engine}: {out}");
        assert_eq!(out, "true\ntrue\nui: path escapes the mount: '../up'\ntrue\ntrue\n", "{engine}\n{out}");
    }
}

/// M225 — el literal JS de `reply` se escapa en el runtime (una pasada, lineal) y `reply_json`
/// entrega por `_deliver_json` (la página recibe `JSON.parse`). El texto exacto del eval sale por
/// `RAY_UI_TRACE=1` en headless; cubre `\\`, `"`, `\n`, `\r`, NUL y U+2028.
#[test]
fn reply_escapes_natively_and_reply_json_uses_deliver_json() {
    let path = tmp("reply_escape").join("main.ray");
    std::fs::write(
        &path,
        "import std/ui;\nfn main() {\n    match (ui.open(\"R\", \"http://127.0.0.1:1/\", 320, 200)) {\n        Result.Ok(h) => {\n            let _ = ui.reply(h, 7, \"a\\\\b\\\"c\\nd\\re\\u{0}f\\u{2028}g\");\n            let _ = ui.reply_json(h, 8, \"{\\\"k\\\": [1, 2]}\");\n            print(\"sent\");\n            let _ = close(h);\n        },\n        Result.Err(e) => print(e),\n    }\n}\n",
    )
    .unwrap();
    for engine in ["--vm", "--interp"] {
        let out = Command::new(env!("CARGO_BIN_EXE_raylang"))
            .args([engine])
            .arg(&path)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "sent\n", "{engine}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("[ui] eval 1 window.ray._deliver(7,\"a\\\\b\\\"c\\nd\\re\\u0000f\\u2028g\")"), "{engine}: reply escapado:\n{err}");
        assert!(err.contains("[ui] eval 1 window.ray._deliver_json(8,\"{\\\"k\\\": [1, 2]}\")"), "{engine}: reply_json:\n{err}");
    }
}

/// M157 — request/reply del puente IPC: el sobre `\u{1}q\u{1}id\u{1}payload` se decodifica
/// con as_request, un send plano no, y reply (eval_js) es Ok. 3 motores, headless (el sobre
/// entra por RAY_UI_MSG).
const REQUEST_PROG: &str = "import std/ui;\n\nfn main() {\n    match (ui.open(\"A\", \"http://127.0.0.1:1/\", 320, 200)) {\n        Result.Err(e) => print(\"open failed: \" + e),\n        Result.Ok(h) => {\n            match (ui.next_event()) {\n                Result.Ok(e) => {\n                    match (ui.as_request(e)) {\n                        Option.Some(pair) => {\n                            let (id, body) = pair;\n                            print(\"request \" + to_string(id) + \": \" + body);\n                            print(\"reply ok: \" + to_string(ui.reply(h, id, \"pong\").is_ok()));\n                        },\n                        Option.None => print(\"plain: \" + e.tag),\n                    }\n                },\n                Result.Err(e) => print(\"err: \" + e),\n            }\n            let _ = close(h);\n        },\n    }\n}\n";

#[test]
fn requests_decode_and_reply_on_all_three_engines() {
    const WANT: &str = "request 7: {\"op\":\"sum\"}\nreply ok: true\n";
    let envelope = "\u{1}q\u{1}7\u{1}{\"op\":\"sum\"}";
    let base = tmp("req");
    std::fs::write(base.join("prog.ray"), REQUEST_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code) = run_headless(
            Command::new(env!("CARGO_BIN_EXE_ray"))
                .args([engine, "prog.ray"])
                .env("RAY_UI_MSG", envelope)
                .current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0");
        assert_eq!(out, WANT, "{engine}: exact output");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("native build");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code) = run_headless(Command::new(&bin).env("RAY_UI_MSG", envelope));
        assert_eq!(code, 0, "native: exit 0");
        assert_eq!(out, WANT, "native ≡ VM");
    }
}

/// M157 — el CICLO REAL request→reply en una ventana de verdad (macOS): la página lanza
/// window.ray.request('ping') y manda el resultado de vuelta con send — el programa
/// responde 'pong' y debe ver 'got:pong'. `#[ignore]`: cargo test -- --ignored en un mac.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "opens a real window; run by hand on macOS: cargo test --test ui_cli -- --ignored"]
fn a_real_request_reply_roundtrip_completes() {
    let base = tmp("req_real");
    let prog = "import std/time;\nimport std/ui;\n\nfn main() {\n    match (ui.open(\"rr\", \"about:blank\", 320, 200)) {\n        Result.Err(e) => print(\"open failed: \" + e),\n        Result.Ok(h) => {\n            var got = \"\";\n            var tries = 0;\n            while (got == \"\" && tries < 50) {\n                let _ = ui.eval_js(h, \"window.__armed||(window.__armed=1,window.ray.request('ping').then(function(r){window.ray.send('got:'+r)}))\");\n                match (ui.next_event_timeout(100)) {\n                    Result.Ok(o) => {\n                        if let Option.Some(e) = o {\n                            match (ui.as_request(e)) {\n                                Option.Some(pair) => {\n                                    let (id, body) = pair;\n                                    let _ = ui.reply(h, id, \"pong-\" + body);\n                                },\n                                Option.None => {\n                                    if (e.kind == \"message\") {\n                                        got = e.tag;\n                                    }\n                                },\n                            }\n                        }\n                    },\n                    Result.Err(_) => {},\n                }\n                tries = tries + 1;\n            }\n            print(\"got: \" + got);\n            let _ = close(h);\n        },\n    }\n}\n";
    std::fs::write(base.join("prog.ray"), prog).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["--vm", "prog.ray"])
        .env_remove("RAY_UI_BACKEND")
        .current_dir(&base)
        .output()
        .expect("run with a real window");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("got: got:pong-ping"),
        "the real request/reply roundtrip completes:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// M179 (W7c): una ventana REAL en Windows — Win32 + WebView2. Abre `about:blank`, evalúa JS,
/// cierra y espera el evento `closed` (desde M252 la ventana real emite antes `focused` al
/// activarse — WM_ACTIVATE — y el programa lo salta). Exige el WebView2 Runtime (viene con Windows 11 / Edge) y
/// una sesión de escritorio (el runner de GitHub la tiene); sin runtime, `open` devuelve un `Err`
/// que nombra el WebView2 Runtime y el test lo reporta como salto explícito.
#[cfg(windows)]
#[test]
fn on_windows_a_real_window_opens_evaluates_and_closes() {
    let base = tmp("win_real");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\n\nfn main() {\n    match (ui.open(\"ray test\", \"about:blank\", 320, 200)) {\n        Result.Err(e) => print(\"open err: \" + e),\n        Result.Ok(h) => {\n            print(\"eval ok: \" + to_string(ui.eval_js(h, \"document.title = 'x'\").is_ok()));\n            let _ = close(h);\n            var kind = \"focused\";\n            var tries = 0;\n            while (kind == \"focused\" && tries < 5) {\n                match (ui.next_event_timeout(5000)) {\n                    Result.Ok(o) => match (o) {\n                        Option.Some(e) => { kind = e.kind; },\n                        Option.None => { kind = \"none\"; },\n                    },\n                    Result.Err(e) => { kind = \"err: \" + e; },\n                }\n                tries = tries + 1;\n            }\n            print(\"event: \" + kind);\n        },\n    }\n}\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["--vm", "prog.ray"])
        .env_remove("RAY_UI_BACKEND")
        .current_dir(&base)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("corre");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.contains("WebView2 Runtime") {
        eprintln!("saltando: sin WebView2 Runtime en esta máquina\n{text}");
        return;
    }
    assert_eq!(out.status.code(), Some(0), "exit 0\n{text}\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(text, "eval ok: true\nevent: closed\n", "la ventana real abre, evalúa y cierra");
}

/// M183 (A1 de RayDesk en Windows): `ui.next_event()` BLOQUEANTE debe volver aunque otra fibra
/// tenga un socket aparcado (el webserver de una app de escritorio). Antes, en Windows, el
/// poller esperaba sin plazo por el socket y la cola de eventos de UI — sin fd — no lo despertaba:
/// la app nunca veía `message`/`menu`/`closed` (solo `next_event_timeout` "funcionaba", al vencer).
const PARKED_SOCKET_PROG: &str = r#"import std/ui;
import std/net;
import std/time;

fn main() -> int {
    let srv = match (net.tcp_listen("127.0.0.1", 0)) {
        Result.Ok(s) => s,
        Result.Err(e) => { print("listen: " + e); return 1; },
    };
    let acceptor = spawn(fn() {
        match (net.tcp_accept(srv)) {
            Result.Ok(c) => { close(c); },
            Result.Err(_) => {},
        }
    });
    let h = match (ui.open("probe", "about:blank", 320, 200)) {
        Result.Ok(h) => h,
        Result.Err(e) => { print("open err: " + e); return 1; },
    };
    let closer = spawn(fn() { time.sleep(300); let _ = close(h); });
    match (ui.next_event()) {
        Result.Ok(ev) => print("event: " + ev.kind),
        Result.Err(e) => print("err: " + e),
    }
    join(closer);
    let port = net.local_port(srv);
    match (net.tcp_connect("127.0.0.1", port)) {
        Result.Ok(c) => { close(c); },
        Result.Err(_) => {},
    }
    join(acceptor);
    close(srv);
    print("done");
    0
}
"#;

#[test]
fn blocking_next_event_wakes_while_a_socket_is_parked() {
    let base = tmp("parked_socket");
    std::fs::write(base.join("prog.ray"), PARKED_SOCKET_PROG).unwrap();
    // Solo la VM: el programa usa `spawn` y el intérprete es el oráculo secuencial.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ray"));
    cmd.args(["--vm", "prog.ray"]).current_dir(&base);
    let (out, code) = run_headless(&mut cmd);
    assert_eq!(code, 0, "exit 0\n{out}");
    assert_eq!(out, "event: closed\ndone\n", "el next_event bloqueante despierta con un socket aparcado");
}

// ---------------------------------------------------------------------------
// M234 — live-reload para apps de `std/ui` sin servidor HTTP: el runtime se suscribe al hub de
// `ray dev` (puerto que fija la toolchain) y recarga sus ventanas; `mount_embed` monta el
// directorio en vivo bajo la toolchain y los bytes horneados en el nativo.
// ---------------------------------------------------------------------------

/// Un hub SSE falso como el de `ray dev`: `GET /ui` → 204; cualquier otra petición recibe las
/// cabeceras SSE y un `reload` al momento. Devuelve el puerto.
fn fake_reload_hub() -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(300)));
            let mut buf = [0u8; 256];
            let n = s.read(&mut buf).unwrap_or(0);
            if buf[..n].starts_with(b"GET /ui") {
                let _ = s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
                continue;
            }
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n: connected\n\n";
            let _ = s.write_all(head.as_bytes());
            let _ = s.flush();
            // El runtime se suscribe al abrir la ventana, ANTES de registrarla: como haría `ray dev`
            // (que solo emite al cambiar un archivo), el `reload` llega un poco después.
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let _ = s.write_all(b"data: reload\n\n");
                let _ = s.flush();
                std::thread::sleep(std::time::Duration::from_secs(3));
                drop(s);
            });
        }
    });
    port
}

#[test]
fn dev_reload_hub_reloads_ui_windows_without_a_webserver() {
    let base = tmp("dev_reload");
    let port = fake_reload_hub();
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    match (ui.open(\"T\", \"ray://app/index.html\", 320, 200)) {\n        Result.Ok(_) => { print(\"opened\"); let _ = ui.next_event(); print(\"never\"); },\n        Result.Err(e) => print(e),\n    }\n}\n",
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .env("RAY_UI_EXIT_AFTER_MS", "1500")
            .env("RAY_DEV_RELOAD", port.to_string())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "opened\n", "{engine:?}\n{err}");
        assert!(err.contains("[ui] eval 1 location.reload()"), "{engine:?}: la ventana se recarga\n{err}");
        assert!(err.contains("[ui] dev reload 1 windows"), "{engine:?}\n{err}");
    }
}

#[test]
fn mount_embed_serves_the_directory_live_under_the_toolchain_and_baked_natively() {
    let base = tmp("mount_embed_live");
    std::fs::create_dir_all(base.join("assets")).unwrap();
    std::fs::write(base.join("assets/a.txt"), "hola").unwrap();
    std::fs::write(base.join("ray.toml"), "[package]\nname = \"embedlive\"\nversion = \"0.1.0\"\n\n[native]\nembed = [\"assets\"]\n").unwrap();
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    match (ui.mount_embed(\"\", \"assets\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n    match (ui.mount_embed(\"static\", \"assets\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n}\n",
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok 1\nok 1\n", "{engine:?}\n{err}");
        assert!(err.contains("[ui] mount dir assets "), "{engine:?}: montaje en vivo del directorio\n{err}");
        assert!(err.contains("[ui] mount dir static/assets "), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok 1\nok 1\n", "nativo\n{err}");
        assert!(!err.contains("[ui] mount dir"), "nativo: horneado, sin directorio en vivo\n{err}");
    }
}

/// M367 (ray-ds #139): los assets de una DEPENDENCIA se montan por su prefijo (`ds/assets`): en
/// vivo como el directorio del paquete, en el nativo horneados. Con dependencias, el prefijo
/// vacío (toda la app) ya no es un solo directorio → se monta por bytes, con las mismas claves.
#[test]
fn mount_embed_serves_a_dependencys_assets_live_and_natively() {
    let base = tmp("mount_embed_dep");
    let pkg = base.join("ds");
    std::fs::create_dir_all(pkg.join("assets/core")).unwrap();
    std::fs::write(pkg.join("ray.toml"), "[package]\nname = \"ds\"\nversion = \"0.1.0\"\n\n[native]\nembed = [\"assets\"]\n").unwrap();
    std::fs::write(pkg.join("assets/index.js"), "export {}").unwrap();
    std::fs::write(pkg.join("assets/core/base.css"), ":root {}").unwrap();
    let app = base.join("app");
    std::fs::create_dir_all(app.join("assets")).unwrap();
    std::fs::write(app.join("assets/a.txt"), "hola").unwrap();
    std::fs::write(app.join("ray.toml"), "[package]\nname = \"embeddep\"\nversion = \"0.1.0\"\n\n[dependencies]\nds = \"path:../ds\"\n\n[native]\nembed = [\"assets\"]\n").unwrap();
    std::fs::write(
        app.join("prog.ray"),
        "import std/ui;\nfn main() {\n    match (ui.mount_embed_at(\"ray-ds\", \"ds/assets\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n    match (ui.mount_embed(\"\", \"ds/assets/core\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n    match (ui.mount_embed(\"\", \"\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n}\n",
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&app)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok 2\nok 1\nok 3\n", "{engine:?}\n{err}");
        assert!(err.contains("[ui] mount dir ray-ds "), "{engine:?}: el directorio del paquete en vivo\n{err}");
        assert!(err.contains("[ui] mount dir ds/assets/core "), "{engine:?}\n{err}");
        // El prefijo vacío con dependencias: por bytes, nunca la raíz de la app como directorio.
        assert!(!err.contains("[ui] mount dir  "), "{engine:?}: sin montar la raíz\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = app.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&app)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok 2\nok 1\nok 3\n", "nativo\n{err}");
        assert!(!err.contains("[ui] mount dir"), "nativo: horneado\n{err}");
    }
}

/// M323 (ray808 #11): `mount_embed_at` RECORTA la clave del embed — `mount_embed_at("", "assets")`
/// monta el contenido de `assets/` en la raíz (`ray://app/a.txt`) y `mount_embed_at("www", "assets")`
/// bajo `www/`; en vivo (toolchain) como directorio, en el nativo horneado. `mount_embed` sigue
/// conservando la clave (`ray://app/assets/a.txt`).
#[test]
fn mount_embed_at_strips_the_embed_prefix_live_and_natively() {
    let base = tmp("mount_embed_at");
    std::fs::create_dir_all(base.join("assets/sub")).unwrap();
    std::fs::write(base.join("assets/a.txt"), "hola").unwrap();
    std::fs::write(base.join("assets/sub/b.txt"), "adios").unwrap();
    std::fs::write(base.join("ray.toml"), "[package]\nname = \"embedat\"\nversion = \"0.1.0\"\n\n[native]\nembed = [\"assets\"]\n").unwrap();
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    match (ui.mount_embed_at(\"\", \"assets\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n    match (ui.mount_embed_at(\"www\", \"assets\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n    match (ui.mount_embed_at(\"\", \"missing\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(\"err\") }\n}\n",
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        // En vivo el directorio se monta en el prefijo pedido (raíz: prefijo vacío); `missing` no es
        // un dir embebido → se monta por bytes (0 claves), igual que el horneado (M367).
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok 2\nok 2\nok 0\n", "{engine:?}\n{err}");
        assert!(err.contains("[ui] mount dir  "), "{engine:?}: montaje en la raíz\n{err}");
        assert!(err.contains("[ui] mount dir www "), "{engine:?}\n{err}");
        assert!(!err.contains("[ui] mount dir assets "), "{engine:?}: la clave se recorta\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        // Horneado: los dos archivos bajo `assets/` se montan (sin el prefijo); `missing` monta 0.
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok 2\nok 2\nok 0\n", "nativo\n{err}");
        assert!(!err.contains("[ui] mount dir"), "nativo: horneado, sin directorio en vivo\n{err}");
    }
}

// ---------------------------------------------------------------------------
// M235 (ray-sublime #69) — escritorio y portapapeles: `ui.open_path`/`ui.reveal` validan la ruta y
// en headless dejan traza; el portapapeles headless es un buffer en proceso (ida y vuelta).
// ---------------------------------------------------------------------------
#[test]
fn desktop_actions_and_clipboard_on_all_three_engines() {
    let base = tmp("desktop_clip");
    std::fs::write(base.join("note.txt"), "x").unwrap();
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    match (ui.reveal(\"note.txt\")) { Result.Ok(_) => print(\"revealed\"), Result.Err(e) => print(e) }\n    match (ui.open_path(\"note.txt\")) { Result.Ok(_) => print(\"opened\"), Result.Err(e) => print(e) }\n    match (ui.open_path(\"missing.txt\")) { Result.Ok(_) => print(\"bad\"), Result.Err(e) => print(e) }\n    match (ui.reveal(\"\")) { Result.Ok(_) => print(\"bad\"), Result.Err(e) => print(e) }\n    match (ui.clipboard_write(\"hola ✓\")) { Result.Ok(_) => print(\"wrote\"), Result.Err(e) => print(e) }\n    match (ui.clipboard_read()) { Result.Ok(s) => print(\"read: \" + s), Result.Err(e) => print(e) }\n}\n",
    )
    .unwrap();
    const WANT: &str = "revealed\nopened\nui: no such path 'missing.txt'\nui: no such path ''\nwrote\nread: hola ✓\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] reveal note.txt") && err.contains("[ui] open_path note.txt"), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M236 (ray-sublime #70/#68) — menús: chords en `shortcut`, separadores, estado por tag y
// posición. Headless valida igual que un backend real (chords, tags) y deja traza.
// ---------------------------------------------------------------------------
#[test]
fn menu_chords_separators_state_and_position_on_all_three_engines() {
    let base = tmp("menus_m236");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn main() {
    var save = ui.item("save", "Save", "cmd+s");
    var save_all = ui.item("save_all", "Save All", "cmd+alt+s");
    save_all.icon = "sf:square.and.arrow.down.on.square";
    var wrap = ui.item("wrap", "Word Wrap", "");
    wrap.checked = true;
    var close = ui.item("close", "Close File", "cmd+w");
    close.enabled = false;
    let items = [save, save_all, ui.separator(), ui.item("reopen", "Reopen Closed File", "cmd+shift+t"), ui.item("go", "Go to Line", "ctrl+g"), ui.item("run", "Run", "f5"), wrap, close];
    match (ui.menu_at(0, "File", items)) { Result.Ok(_) => print("file ok"), Result.Err(e) => print(e) }
    match (ui.menu("Bad", [ui.item("x", "X", "cmd+bogus")])) { Result.Ok(_) => print("bad accepted"), Result.Err(e) => print(e) }
    match (ui.menu("Bad", [ui.item("x", "X", "hyper+s")])) { Result.Ok(_) => print("bad accepted"), Result.Err(e) => print(e) }
    match (ui.set_menu_item("save", false, false)) { Result.Ok(_) => print("save disabled"), Result.Err(e) => print(e) }
    match (ui.set_menu_item("wrap", true, false)) { Result.Ok(_) => print("wrap unchecked"), Result.Err(e) => print(e) }
    match (ui.set_menu_item("nope", true, false)) { Result.Ok(_) => print("bad"), Result.Err(e) => print(e) }
    match (ui.set_menu_item("", true, false)) { Result.Ok(_) => print("bad"), Result.Err(e) => print(e) }
    match (ui.menu("Legacy", [ui.item("n", "New", "n"), ui.item("s", "Shifted", "S")])) { Result.Ok(_) => print("legacy ok"), Result.Err(e) => print(e) }
}
"##,
    )
    .unwrap();
    const WANT: &str = "file ok\nui: unsupported menu shortcut 'cmd+bogus'\nui: unsupported menu shortcut 'hyper+s'\nsave disabled\nwrap unchecked\nui: no menu item with tag 'nope'\nui: set_menu_item needs a tag\nlegacy ok\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] menu File at 0 items 8"), "{engine:?}\n{err}");
        assert!(err.contains("[ui] menu item save enabled=false checked=false"), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M239 — `ui.set_titlebar_color` en caliente: valida el formato y el handle igual que un
// backend real; headless deja traza. Tres motores.
// ---------------------------------------------------------------------------
#[test]
fn titlebar_color_changes_on_an_open_window_on_all_three_engines() {
    let base = tmp("titlebar_setter");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    let h = ui.open(\"T\", \"ray://app/index.html\", 320, 200).unwrap();\n    match (ui.set_titlebar_color(h, \"#1e1e2e\")) { Result.Ok(_) => print(\"tinted\"), Result.Err(e) => print(e) }\n    match (ui.set_titlebar_color(h, \"\")) { Result.Ok(_) => print(\"system\"), Result.Err(e) => print(e) }\n    match (ui.set_titlebar_color(h, \"red\")) { Result.Ok(_) => print(\"bad\"), Result.Err(e) => print(e) }\n    match (ui.set_titlebar_color(99, \"#000000\")) { Result.Ok(_) => print(\"bad\"), Result.Err(e) => print(e) }\n    close(h);\n}\n",
    )
    .unwrap();
    const WANT: &str = "tinted\nsystem\nui: unsupported titlebar color 'red' (expected #rgb, #rrggbb, rgb(), hsl(), color(srgb | display-p3 …), oklch(), oklab(), lab() or lch())\nui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] titlebar 1 #1e1e2e") && err.contains("[ui] titlebar 1 system"), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// ray-daw #453 — documentos recientes: `note_recent` los pone al frente sin repetir,
// `recent_documents` los devuelve del más reciente al más antiguo y `clear_recent` vacía. En
// headless la lista vive en memoria; VM, intérprete y nativo dan lo mismo.
// ---------------------------------------------------------------------------
#[test]
fn recent_documents_are_noted_listed_and_cleared_on_all_three_engines() {
    let base = tmp("recents_453");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn names() -> string {
    var out: [string] = [];
    for p in ui.recent_documents().unwrap() {
        let parts = p.replace("\\", "/").split("/");
        out.push(parts[parts.len() - 1]);
    }
    "[" + out.join(" ") + "]"
}
fn main() {
    print(names());
    print(ui.note_recent("/proj/a.rayp").is_ok());
    print(ui.note_recent("/proj/b.rayp").is_ok());
    print(ui.note_recent("/proj/a.rayp").is_ok());
    print(names());
    print(ui.note_recent(""));
    print(ui.clear_recent().is_ok());
    print(names());
}
"##,
    )
    .unwrap();
    const WANT: &str = "[]\ntrue\ntrue\ntrue\n[a.rayp b.rayp]\nResult.Err(ui: note_recent needs a path)\ntrue\n[]\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] recent note ") && err.contains("[ui] recent clear\n"), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray")).args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]).current_dir(&base).output().expect("build nativo");
        assert!(st.status.success(), "build --native: {}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "native: {}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// ray-daw #453 — `ui.submenu`: un item que abre un submenú, anidable, en `menu` y
// `replace_menu`; sus items existen para `set_menu_item` y el submenú puede ir vacío. Headless
// deja la forma del menú en la traza; VM, intérprete y nativo.
// ---------------------------------------------------------------------------
#[test]
fn submenus_nest_and_their_items_are_ordinary_items_on_all_three_engines() {
    let base = tmp("submenus_453");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(what: string, r: Result<int, string>) {
    match (r) { Result.Ok(_) => print(what + " ok"), Result.Err(e) => print(e) }
}
fn main() {
    let recent = ui.submenu("Open Recent", [
        ui.item("recent:a", "a.rayp", ""),
        ui.submenu("Older", [ui.item("recent:z", "z.rayp", "")]),
        ui.separator(),
        ui.item("recent:clear", "Clear Menu", ""),
    ]);
    show("file", ui.menu("File", [ui.item("new", "New", "cmd+n"), recent, ui.item("save", "Save", "cmd+s")]));
    show("nested item", ui.set_menu_item("recent:z", false, false));
    show("replaced", ui.replace_menu("File", [ui.item("new", "New", "cmd+n"), ui.submenu("Open Recent", [])]));
    var off = ui.submenu("Export", [ui.item("export:wav", "WAV", "")]);
    off.tag = "export";
    off.enabled = false;
    show("popup", ui.popup_menu(0, [off]));
    show("untitled", ui.menu("Bad", [ui.submenu("", [])]));
}
"##,
    )
    .unwrap();
    const WANT: &str = "file ok\nnested item ok\nreplaced ok\nui: not an open window\nui: a submenu needs a title\n";
    let check = |out: std::process::Output, who: &str| {
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{who}\n{err}");
        assert!(err.contains("[ui] submenus File: new Open Recent[recent:a Older[recent:z] - recent:clear] save"), "{who}: {err}");
        assert!(err.contains("[ui] submenus File: new Open Recent[]"), "{who}: {err}");
    };
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        check(out, &format!("{engine:?}"));
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray")).args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]).current_dir(&base).output().expect("build nativo");
        assert!(st.status.success(), "build --native: {}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        check(out, "native");
    }
}

// ---------------------------------------------------------------------------
// M250 (ray-sublime) — `ui.replace_menu`: el contenido de un menú existente cambia después de
// creado (títulos, atajos, ítems); los tags viejos desaparecen, los nuevos existen; un título
// desconocido es `Err`. Headless deja traza; VM, intérprete y nativo.
// ---------------------------------------------------------------------------
#[test]
fn replace_menu_swaps_the_items_of_an_existing_menu_on_all_three_engines() {
    let base = tmp("menus_m250");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn main() {
    match (ui.menu_at(0, "View", [ui.item("sidebar", "Side Bar", "cmd+k"), ui.item("panel", "Panel", "cmd+j")])) { Result.Ok(_) => print("view ok"), Result.Err(e) => print(e) }
    match (ui.set_menu_item("panel", true, true)) { Result.Ok(_) => print("panel checked"), Result.Err(e) => print(e) }
    match (ui.replace_menu("View", [ui.item("sidebar", "Side Bar   ⌘K ⌘B", ""), ui.separator(), ui.item("terminal", "Terminal", "ctrl+`")])) { Result.Ok(_) => print("view replaced"), Result.Err(e) => print(e) }
    match (ui.set_menu_item("terminal", true, false)) { Result.Ok(_) => print("terminal live"), Result.Err(e) => print(e) }
    match (ui.replace_menu("Nope", [ui.item("x", "X", "")])) { Result.Ok(_) => print("bad"), Result.Err(e) => print(e) }
    match (ui.replace_menu("View", [ui.item("x", "X", "cmd+bogus")])) { Result.Ok(_) => print("bad"), Result.Err(e) => print(e) }
}
"##,
    )
    .unwrap();
    const WANT: &str = "view ok\npanel checked\nview replaced\nterminal live\nui: no menu titled 'Nope'\nui: unsupported menu shortcut 'cmd+bogus'\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] replace menu View items 3"), "traza headless: {err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M260 — tipos de ventana (`kind`), `always_on_top`, `parent` y las operaciones de geometría en
// caliente (`set_fullscreen`, `set_always_on_top`, `set_size`, `set_position`, `center`, `minimize`,
// `maximize`): en headless se validan y trazan; `Err` con kind desconocido, dueña no abierta,
// tamaño fuera de rango o ventana cerrada. VM, intérprete y nativo.
// ---------------------------------------------------------------------------
#[test]
fn window_kinds_and_geometry_ops_on_all_three_engines() {
    let base = tmp("window_kinds_m260");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>, ok: string) { match (r) { Result.Ok(_) => print(ok), Result.Err(e) => print(e) } }
fn main() {
    let main_w = ui.open("Editor", "http://127.0.0.1:1/", 800, 600).unwrap();
    var p = ui.options(320, 200);
    p.kind = "panel";
    p.always_on_top = true;
    p.parent = main_w;
    match (ui.open_with("Find", "http://127.0.0.1:1/", p)) { Result.Ok(h) => print("panel " + to_string(h)), Result.Err(e) => print(e) }
    var b = ui.options(300, 300);
    b.kind = "borderless";
    match (ui.open_with("Splash", "http://127.0.0.1:1/", b)) { Result.Ok(h) => print("borderless " + to_string(h)), Result.Err(e) => print(e) }
    var fc = ui.options(640, 480);
    fc.kind = "full_content";
    match (ui.open_with("Tabs", "http://127.0.0.1:1/", fc)) { Result.Ok(h) => print("full_content " + to_string(h)), Result.Err(e) => print(e) }
    var bad = ui.options(300, 300);
    bad.kind = "hud";
    match (ui.open_with("X", "http://127.0.0.1:1/", bad)) { Result.Ok(_) => print("bad"), Result.Err(e) => print(e) }
    var orphan = ui.options(300, 300);
    orphan.parent = 99;
    match (ui.open_with("X", "http://127.0.0.1:1/", orphan)) { Result.Ok(_) => print("bad"), Result.Err(e) => print(e) }
    show(ui.set_fullscreen(main_w, true), "fullscreen on");
    show(ui.set_fullscreen(main_w, false), "fullscreen off");
    show(ui.set_always_on_top(main_w, true), "on top");
    show(ui.set_size(main_w, 1024, 720), "resized");
    show(ui.set_size(main_w, 0, 720), "bad");
    show(ui.set_position(main_w, 40, 60), "moved");
    show(ui.center(main_w), "centered");
    show(ui.minimize(main_w), "minimized");
    show(ui.maximize(main_w), "maximized");
    close(main_w);
    show(ui.center(main_w), "bad");
}
"##,
    )
    .unwrap();
    const WANT: &str = "panel 2\nborderless 3\nfull_content 4\nui: unsupported window kind 'hud' (document, panel, borderless, full_content)\nui: the parent is not an open window\nfullscreen on\nfullscreen off\non top\nresized\nui: unsupported window size 0x720\nmoved\ncentered\nminimized\nmaximized\nui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        for line in [
            "[ui] window 2 kind panel always_on_top true parent 1",
            "[ui] window 3 kind borderless always_on_top false parent 0",
            "[ui] window 1 Fullscreen(true)",
            "[ui] window 1 Size(1024, 720)",
            "[ui] window 1 Position(40, 60)",
            "[ui] window 1 Center",
            "[ui] window 1 Maximize",
        ] {
            assert!(err.contains(line), "traza headless '{line}': {err}");
        }
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M259 (ray-sublime) — `ui.popup_menu(h, items)`: menú contextual. En headless registra los tags
// (para `set_menu_item`) y deja traza; `Err` sobre ventana cerrada/desconocida o item inválido.
// VM, intérprete y nativo.
// ---------------------------------------------------------------------------
#[test]
fn popup_menu_registers_its_items_on_all_three_engines() {
    let base = tmp("popup_m259");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>, ok: string) { match (r) { Result.Ok(_) => print(ok), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("Editor", "http://127.0.0.1:1/", 400, 300).unwrap();
    show(ui.popup_menu(w, [ui.item("rename", "Rename...", ""), ui.separator(), ui.item("role:copy", "", ""), ui.item("delete", "Delete", "del")]), "popup ok");
    show(ui.set_menu_item("delete", false, false), "delete greyed");
    show(ui.popup_menu(w, [ui.item("x", "X", "cmd+bogus")]), "bad");
    show(ui.popup_menu(99, [ui.item("x", "X", "")]), "bad");
    close(w);
    show(ui.popup_menu(w, [ui.item("x", "X", "")]), "bad");
}
"##,
    )
    .unwrap();
    const WANT: &str = "popup ok\ndelete greyed\nui: unsupported menu shortcut 'cmd+bogus'\nui: not an open window\nui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] popup 1 items 4"), "traza headless: {err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M258 (ray-sublime) — `ui.message`/`alert`/`confirm` y los diálogos de archivo con opciones
// (`pick_file_with`, `pick_files`, `save_file_with`): en headless `RAY_UI_ANSWER` conduce el
// botón y `RAY_UI_PICK` (rutas separadas por \n) el diálogo; la traza muestra estilo, botones,
// filtros y multiple. Validación: 1..3 botones, estilo conocido. VM, intérprete y nativo.
// ---------------------------------------------------------------------------
#[test]
fn message_dialogs_and_file_dialog_options_on_all_three_engines() {
    let base = tmp("dialogs_m258");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show_int(r: Result<int, string>) { match (r) { Result.Ok(i) => print("button " + to_string(i)), Result.Err(e) => print(e) } }
fn show_opt(r: Result<Option<string>, string>) { match (r) { Result.Ok(o) => match (o) { Option.Some(p) => print("path " + p), Option.None => print("none") }, Result.Err(e) => print(e) } }
fn main() {
    show_int(ui.message("Save changes?", "Your edits will be lost.", ["Save", "Don't Save", "Cancel"]));
    show_int(ui.message_styled("Disk full", "", "error", ["OK"]));
    show_int(ui.alert("Done", "Exported."));
    match (ui.confirm("Delete?", "This cannot be undone.", "Delete", "Cancel")) { Result.Ok(b) => print("confirm " + to_string(b)), Result.Err(e) => print(e) }
    show_int(ui.message("x", "y", []));
    show_int(ui.message_styled("x", "y", "fancy", ["OK"]));
    var o = ui.file_options();
    o.title = "Open a source file";
    o.directory = "/tmp";
    o.filters = [ui.filter("Ray sources", ["ray", "toml"]), ui.filter("Text", ["txt"])];
    show_opt(ui.pick_file_with(o));
    match (ui.pick_files(o)) { Result.Ok(ps) => print("files " + to_string(ps.len()) + " " + ps.join("+")), Result.Err(e) => print(e) }
    o.suggested = "untitled.ray";
    show_opt(ui.save_file_with(o));
}
"##,
    )
    .unwrap();
    const WANT: &str = "button 1\nbutton 0\nbutton 0\nconfirm false\nui: a message dialog needs 1 to 3 buttons\nui: unknown message style 'fancy' (info, warning, error)\npath /a/x.ray\nfiles 2 /a/x.ray+/a/y.ray\npath /a/x.ray\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .env("RAY_UI_ANSWER", "1")
            .env("RAY_UI_PICK", "/a/x.ray\n/a/y.ray")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        for line in [
            "[ui] message info 'Save changes?' [Save|Don't Save|Cancel]",
            "[ui] message error 'Disk full' [OK]",
            "[ui] dialog open_file title 'Open a source file' dir '/tmp' filters [Ray sources:ray,toml Text:txt] multiple false",
            "[ui] dialog open_file title 'Open a source file' dir '/tmp' filters [Ray sources:ray,toml Text:txt] multiple true",
            "[ui] dialog save_file title 'Open a source file'",
        ] {
            assert!(err.contains(line), "traza headless '{line}': {err}");
        }
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_ANSWER", "1")
            .env("RAY_UI_PICK", "/a/x.ray\n/a/y.ray")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M257 (ray-sublime) — operaciones de ventana por nombre: `set_title`, `set_edited`,
// `intercept_close`, `intercept_quit`. En headless: `Ok` con traza, `Err` sobre una ventana
// cerrada/desconocida, y `close(h)` sigue cerrando aunque el cierre esté interceptado (emite
// `closed`). El cierre del USUARIO (botón/⌘W/WM/WM_CLOSE) no existe en headless: la
// interceptación real queda para los backends. VM, intérprete y nativo.
// ---------------------------------------------------------------------------
#[test]
fn window_title_edited_and_close_interception_on_all_three_engines() {
    let base = tmp("window_ops_m257");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>, ok: string) { match (r) { Result.Ok(_) => print(ok), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("Editor", "http://127.0.0.1:1/", 400, 300).unwrap();
    show(ui.set_title(w, "main.ray — Editor"), "title ok");
    show(ui.set_edited(w, true), "edited ok");
    show(ui.intercept_close(w, true), "intercept ok");
    show(ui.intercept_quit(true), "quit intercept ok");
    close(w);
    match (ui.next_event_timeout(500)) {
        Result.Ok(o) => match (o) { Option.Some(e) => print(e.kind + " " + to_string(e.window)), Option.None => print("no event") },
        Result.Err(e) => print(e),
    }
    show(ui.set_title(w, "after close"), "bad");
    show(ui.intercept_close(99, true), "bad");
}
"##,
    )
    .unwrap();
    const WANT: &str = "title ok\nedited ok\nintercept ok\nquit intercept ok\nclosed 1\nui: not an open window\nui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        for line in ["[ui] title 1 main.ray — Editor", "[ui] edited 1 true", "[ui] intercept close 1 on", "[ui] intercept quit on"] {
            assert!(err.contains(line), "traza headless '{line}': {err}");
        }
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M255 (ray-sublime) — roles estándar de edición (`role:undo`, `role:paste`, …) y `edit_menu`:
// título/atajo estándar si vienen vacíos, `set_menu_item` por tag, y el Edit se crea la primera
// vez y se reemplaza después (en headless no hay Edit estándar, como en Linux/Windows). VM,
// intérprete y nativo (el comportamiento nativo del rol — portapapeles real — no se prueba
// sin display; aquí, la superficie y el borde de decodificación).
// ---------------------------------------------------------------------------
#[test]
fn edit_roles_and_edit_menu_on_all_three_engines() {
    let base = tmp("edit_roles_m255");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn main() {
    let std_items = [ui.item("role:undo", "", ""), ui.item("role:redo", "", ""), ui.separator(), ui.item("role:cut", "", ""), ui.item("role:copy", "", ""), ui.item("role:paste", "", ""), ui.separator(), ui.item("find", "Find...", "cmd+f"), ui.item("role:select_all", "", "")];
    match (ui.edit_menu(std_items)) { Result.Ok(_) => print("edit ok"), Result.Err(e) => print(e) }
    match (ui.set_menu_item("role:paste", false, false)) { Result.Ok(_) => print("paste greyed"), Result.Err(e) => print(e) }
    match (ui.edit_menu([ui.item("role:copy", "Copiar", "cmd+shift+c"), ui.item("role:close", "", "")])) { Result.Ok(_) => print("edit replaced"), Result.Err(e) => print(e) }
    match (ui.edit_menu([ui.item("role:paste", "", "cmd+bogus")])) { Result.Ok(_) => print("bad"), Result.Err(e) => print(e) }
    match (ui.menu("Tools", [ui.item("role:undo", "", "")])) { Result.Ok(_) => print("tools ok"), Result.Err(e) => print(e) }
}
"##,
    )
    .unwrap();
    const WANT: &str = "edit ok\npaste greyed\nedit replaced\nui: unsupported menu shortcut 'cmd+bogus'\ntools ok\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] menu Edit at -1 items 9"), "el primer edit_menu crea el Edit: {err}");
        assert!(err.contains("[ui] replace menu Edit items 2"), "el segundo lo reemplaza: {err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// ---------------------------------------------------------------------------
// M252 (ray-sublime #76) — el evento `focused`: `focus(h)` lo emite con el handle (abrir no
// produce eventos en headless: la cola queda en silencio, ver las pruebas del aparcado).
// VM, intérprete y nativo.
// ---------------------------------------------------------------------------
#[test]
fn focused_events_follow_open_and_focus_on_all_three_engines() {
    let base = tmp("focused_m252");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(e: ui.UiEvent) {
    print(e.kind + " " + to_string(e.window) + " [" + e.tag + "]");
}
fn main() {
    let a = ui.open("A", "http://127.0.0.1:1/", 400, 300).unwrap();
    let b = ui.open("B", "http://127.0.0.1:1/", 400, 300).unwrap();
    let _ = ui.focus(b);
    show(ui.next_event().unwrap());
    let _ = ui.focus(a);
    show(ui.next_event().unwrap());
    print(to_string(a) + " " + to_string(b));
    close(b);
    show(ui.next_event().unwrap());
}
"##,
    )
    .unwrap();
    const WANT: &str = "focused 2 []\nfocused 1 []\n1 2\nclosed 2 []\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{}", String::from_utf8_lossy(&out.stderr));
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// M299 (findings 1.27.11 #12): `ui.MenuItem` ganó campos (`icon/enabled/checked`, 1.15) y las apps
/// que lo construían a mano dejaron de compilar sin pista. El error de campo ausente sugiere el
/// constructor público del módulo que devuelve el struct (rellena los defaults).
#[test]
fn missing_field_of_a_module_struct_suggests_its_constructor() {
    let base = tmp("ctor_hint");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() { let m = ui.MenuItem { tag: \"a\", title: \"A\", shortcut: \"\" }; print(m.title); }\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(["build", "prog.ray"]).current_dir(&base).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("missing field 'icon' in the literal of 'std::ui::MenuItem' (use the constructor ui.item(string, string, string) — it fills the other fields with their defaults)"),
        "{err}"
    );
}

/// M309 (findings #49): un build de DESARROLLO (`--devtools`) honra `RAY_DEV_FRONTEND_URL` si
/// responde; si no responde cae a la build embebida; sin `--devtools` se ignora siempre.
#[test]
fn dev_frontend_url_is_honoured_only_with_devtools_and_when_reachable() {
    let base = tmp("dev_frontend");
    std::fs::write(base.join("prog.ray"), "import std/ui;\nfn main() { print(ui.app_url(\"app://index.html\")); }\n").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let live = format!("http://127.0.0.1:{port}");
    let run = |devtools: bool, url: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ray"));
        cmd.arg("run");
        if devtools {
            cmd.arg("--devtools");
        }
        cmd.arg("prog.ray").current_dir(&base).env("RAY_DEV_FRONTEND_URL", url);
        let (out, code) = run_headless(&mut cmd);
        assert_eq!(code, 0, "{out}");
        out
    };
    assert_eq!(run(true, &live), format!("{live}/index.html\n"), "devtools + alcanzable → la URL de desarrollo");
    assert_eq!(run(true, "http://127.0.0.1:1"), "ray://app/index.html\n", "devtools + no responde → embebida");
    assert_eq!(run(false, &live), "ray://app/index.html\n", "sin devtools se ignora");
    drop(listener);
}

// ---------------------------------------------------------------------------
// M327 — `ui.set_background` en caliente (ray-sublime: el flash blanco antes de la página):
// valida el formato y el handle como `set_titlebar_color`; headless deja traza. Tres motores.
// ---------------------------------------------------------------------------
#[test]
fn background_color_changes_on_an_open_window_on_all_three_engines() {
    let base = tmp("background_setter");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    let h = ui.open(\"B\", \"ray://app/index.html\", 320, 200).unwrap();\n    match (ui.set_background(h, \"#21242f\")) { Result.Ok(_) => print(\"painted\"), Result.Err(e) => print(e) }\n    match (ui.set_background(h, \"\")) { Result.Ok(_) => print(\"system\"), Result.Err(e) => print(e) }\n    match (ui.set_background(h, \"dark\")) { Result.Ok(_) => print(\"bad\"), Result.Err(e) => print(e) }\n    match (ui.set_background(99, \"#000000\")) { Result.Ok(_) => print(\"bad\"), Result.Err(e) => print(e) }\n    close(h);\n}\n",
    )
    .unwrap();
    const WANT: &str = "painted\nsystem\nui: unsupported background color 'dark' (expected #rgb, #rrggbb, rgb(), hsl(), color(srgb | display-p3 …), oklch(), oklab(), lab() or lch())\nui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] background 1 #21242f") && err.contains("[ui] background 1 system"), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "native\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

// M363 — con `std/ui` el `main` nativo sigue siendo un HILO del SO, y un hilo que espera en un
// canal es el único caso en que `__ray_notify` despierta la condvar. La primera versión volvía a
// tomar el mutex del canal (que el emisor ya tiene en mano) → bloqueo del propio hilo, visto en
// CI como tres tests de esta suite colgados. El programa no abre ventana: vale en todo SO.
#[test]
fn a_thread_main_waiting_on_a_channel_is_woken_by_a_fiber_send() {
    if !Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        return;
    }
    let base = tmp("thread_main_recv");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\n\nfn main() -> int {\n    let ch: Channel<int> = Channel.bounded(1);\n    var total = 0;\n    for i in 0..200 {\n        spawn(fn() { send(ch, i); });\n        total = total + recv(ch).unwrap_or(0);\n    }\n    let it = ui.item(\"a\", \"A\", \"\");\n    print(\"total=${total} ui=${it.tag}\");\n    0\n}\n",
    )
    .unwrap();
    let bin = base.join("prog_bin");
    let b = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
        .current_dir(&base)
        .output()
        .expect("build");
    assert!(b.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&b.stderr));
    let mut child = Command::new(&bin).current_dir(&base).stdout(std::process::Stdio::piped()).spawn().expect("corre");
    let t0 = std::time::Instant::now();
    loop {
        if let Some(st) = child.try_wait().expect("wait") {
            let mut out = String::new();
            std::io::Read::read_to_string(child.stdout.as_mut().unwrap(), &mut out).unwrap();
            assert_eq!(st.code(), Some(0));
            assert_eq!(out, "total=19900 ui=a\n");
            return;
        }
        if t0.elapsed().as_secs() > 60 {
            let _ = child.kill();
            panic!("el main-hilo se quedó esperando en el canal (notify perdido o bloqueo)");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// M369 — el paquete web de una dependencia (`[web] package = "web"` en SU ray.toml): entra al
/// espacio embed como `node_modules/<nombre npm>/…`, `std/ui` lo monta en
/// `ray://app/node_modules/<nombre npm>/` (en vivo bajo la toolchain, horneado en el nativo) y
/// fija el import map de sus `exports`; `ray run` lo enlaza en `node_modules/` de la app.
#[test]
fn web_packages_of_dependencies_are_mounted_with_an_import_map() {
    let base = tmp("web_packages");
    let ds = base.join("ds");
    let app = base.join("app");
    std::fs::create_dir_all(ds.join("web/components/button")).unwrap();
    std::fs::create_dir_all(app.join("assets")).unwrap();
    std::fs::write(ds.join("ray.toml"), "[package]\nname = \"ds\"\nversion = \"0.1.0\"\n\n[web]\npackage = \"web\"\n").unwrap();
    std::fs::write(
        ds.join("web/package.json"),
        r#"{"name": "@ds/elements", "exports": {".": {"types": "./ds.d.ts", "default": "./index.js"}, "./button": "./components/button/button.js", "./icons/*": "./icons/*", "./x/*": "./x/*.js", "./x/es": "./index.js"}}"#,
    )
    .unwrap();
    std::fs::write(ds.join("web/index.js"), "export const x = 1;\n").unwrap();
    std::fs::create_dir_all(ds.join("web/x/sub")).unwrap();
    std::fs::write(ds.join("web/x/es.js"), "export default {};\n").unwrap();
    std::fs::write(ds.join("web/x/es.d.ts"), "export {};\n").unwrap();
    std::fs::write(ds.join("web/x/sub/en.js"), "export default {};\n").unwrap();
    std::fs::write(ds.join("web/components/button/button.js"), "export const b = 1;\n").unwrap();
    std::fs::write(app.join("assets/index.html"), "<head></head>\n").unwrap();
    std::fs::write(
        app.join("ray.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nds = \"path:../ds\"\n\n[native]\nembed = [\"assets\"]\n",
    )
    .unwrap();
    std::fs::write(
        app.join("prog.ray"),
        "import std/ui;\nimport std/embed;\nfn main() {\n    print(ui.import_map());\n    match (ui.mount_embed_at(\"\", \"assets\")) { Result.Ok(n) => print(\"ok ${n}\"), Result.Err(e) => print(e) }\n    for k in embed.list().unwrap() {\n        print(k);\n    }\n}\n",
    )
    .unwrap();
    // Las claves de `exports` se recorren en orden de clave (Map); `./x/*` → `./x/*.js` da una entrada
    // por archivo que encaja (pepa #421), subcarpetas incluidas; la subruta exacta `./x/es` gana
    // al patrón, como en Node.
    const MAP: &str = r#"{"imports":{"@ds/elements":"/node_modules/@ds/elements/index.js","@ds/elements/button":"/node_modules/@ds/elements/components/button/button.js","@ds/elements/icons/":"/node_modules/@ds/elements/icons/","@ds/elements/x/es":"/node_modules/@ds/elements/index.js","@ds/elements/x/sub/en":"/node_modules/@ds/elements/x/sub/en.js","@ds/elements/":"/node_modules/@ds/elements/"}}"#;
    let want = format!("{MAP}\nok 1\nassets/index.html\nnode_modules/@ds/elements/components/button/button.js\nnode_modules/@ds/elements/index.js\nnode_modules/@ds/elements/package.json\nnode_modules/@ds/elements/x/es.d.ts\nnode_modules/@ds/elements/x/es.js\nnode_modules/@ds/elements/x/sub/en.js\n");
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&app)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{engine:?}\n{err}");
        // En vivo: el directorio del paquete, montado en su ruta npm; y el import map fijado.
        assert!(err.contains("[ui] mount dir node_modules/@ds/elements "), "{engine:?}\n{err}");
        assert!(err.contains(&format!("[ui] import map {MAP}")), "{engine:?}\n{err}");
    }
    // El enlace para el editor: node_modules/@ds/elements → el paquete web de la dependencia.
    let link = app.join("node_modules/@ds/elements");
    assert!(link.join("package.json").is_file(), "enlace en node_modules/");
    assert_eq!(std::fs::canonicalize(&link).unwrap(), std::fs::canonicalize(ds.join("web")).unwrap());
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = app.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&app)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        // Desde otro directorio: el paquete web va horneado en el binario.
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "nativo\n{err}");
        assert!(!err.contains("[ui] mount dir"), "nativo: horneado\n{err}");
        assert!(err.contains(&format!("[ui] import map {MAP}")), "nativo\n{err}");
    }
}

/// M370 (ray-sublime #120): lo que el sistema pide abrir llega como eventos `"open"` (`window` 0,
/// `tag` = ruta, uno por elemento). En headless los inyecta `RAY_UI_OPEN` (rutas separadas por
/// `:`) una vez por proceso, también sin ventana abierta — como `open -a App ruta` al arrancar.
#[test]
fn the_system_asking_to_open_paths_arrives_as_open_events() {
    let base = tmp("open_events");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    var n = 0;\n    while (n < 2) {\n        match (ui.next_event_timeout(2000)) {\n            Result.Ok(Option.Some(e)) => {\n                print(e.kind + \" \" + to_string(e.window) + \" \" + e.tag);\n                n = n + 1;\n            },\n            Result.Ok(Option.None) => {\n                print(\"timeout\");\n                n = 2;\n            },\n            Result.Err(e) => {\n                print(e);\n                n = 2;\n            },\n        }\n    }\n}\n",
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_OPEN", "/tmp/a folder:/tmp/b.ray")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "open 0 /tmp/a folder\nopen 0 /tmp/b.ray\n", "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).env("RAY_UI_BACKEND", "headless").env("RAY_UI_OPEN", "/tmp/a folder:/tmp/b.ray").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "open 0 /tmp/a folder\nopen 0 /tmp/b.ray\n", "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// M374 (ray-sublime #148): `ui.launch_paths()` devuelve, de forma determinista y antes de cualquier
/// ventana, lo que el sistema pidió abrir al lanzar la app, y lo saca de la cola (no vuelve como
/// evento `"open"`). En headless lo inyecta `RAY_UI_OPEN`; sin él, `[]`. Igual en los tres motores.
#[test]
fn launch_paths_returns_what_the_system_asked_to_open_at_launch_and_dequeues_it() {
    let base = tmp("launch_paths");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    match (ui.launch_paths()) {\n        Result.Ok(paths) => { print(\"launch \" + to_string(paths.len()) + \" \" + join(paths, \"|\")); },\n        Result.Err(e) => { print(\"err \" + e); },\n    }\n    match (ui.next_event_timeout(100)) {\n        Result.Ok(Option.Some(e)) => { print(\"event \" + e.kind + \" \" + e.tag); },\n        Result.Ok(Option.None) => { print(\"timeout\"); },\n        Result.Err(e) => { print(e); },\n    }\n}\n",
    )
    .unwrap();
    let expect = |open: Option<&str>| if open.is_some() { "launch 2 /tmp/a folder|/tmp/b.ray\ntimeout\n" } else { "launch 0 \ntimeout\n" };
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        for open in [Some("/tmp/a folder:/tmp/b.ray"), None] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ray"));
            cmd.args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").stdin(std::process::Stdio::null());
            if let Some(o) = open {
                cmd.env("RAY_UI_OPEN", o);
            }
            let out = cmd.output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(String::from_utf8_lossy(&out.stdout), expect(open), "{engine:?} open={open:?}\n{err}");
        }
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "--no-stubs", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).env("RAY_UI_BACKEND", "headless").env("RAY_UI_OPEN", "/tmp/a folder:/tmp/b.ray").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expect(Some("")), "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// M370b: `ui.single_instance()` — la primera instancia recibe sus propios argumentos como eventos
/// `"open"` y los de cada instancia posterior (rutas relativas existentes hechas absolutas); la
/// posterior obtiene `false` y sale. Socket local en el runtime, igual en los tres motores.
#[test]
fn single_instance_forwards_a_later_launchs_arguments_as_open_events() {
    let base = tmp("single_instance");
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(base.join("first.txt"), "1").unwrap();
    std::fs::write(base.join("second.txt"), "2").unwrap();
    std::fs::write(base.join("ray.toml"), format!("[package]\nname = \"single\"\nversion = \"0.1.0\"\nentry = \"src/main.ray\"\n\n[app]\nid = \"org.raylang.test.single.{}\"\n", std::process::id())).unwrap();
    std::fs::write(
        base.join("src/main.ray"),
        "import std/ui;\nfn main() -> int {\n    match (ui.single_instance()) {\n        Result.Err(e) => { print(\"err \" + e); return 1; },\n        Result.Ok(false) => { print(\"secondary\"); return 0; },\n        Result.Ok(true) => print(\"primary\"),\n    }\n    var n = 0;\n    while (n < 3) {\n        match (ui.next_event_timeout(6000)) {\n            Result.Ok(Option.Some(e)) => { print(e.kind + \" \" + to_string(e.window) + \" \" + e.tag); n = n + 1; },\n            _ => { print(\"timeout\"); n = 3; },\n        }\n    }\n    0\n}\n",
    )
    .unwrap();
    let abs = |p: &str| base.join(p).canonicalize().unwrap().to_string_lossy().into_owned();
    for engine in [&["run", "src/main.ray"][..], &["run", "--interp", "src/main.ray"][..]] {
        let mut primary = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .args(["--", "first.txt"])
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1200));
        // La segunda instancia, desde OTRO cwd: su ruta relativa debe llegar absoluta.
        let second = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .args(["--", "second.txt", "hello"])
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&second.stdout), "secondary\n", "{engine:?}\n{}", String::from_utf8_lossy(&second.stderr));
        let out = primary.wait_with_output().unwrap();
        let want = format!("primary\nopen 0 {}\nopen 0 {}\nopen 0 hello\n", abs("first.txt"), abs("second.txt"));
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{engine:?}\n{}", String::from_utf8_lossy(&out.stderr));
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("single_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "src/main.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let mut primary = Command::new(&bin)
            .arg("first.txt")
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(800));
        let second = Command::new(&bin).args(["second.txt", "hello"]).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&second.stdout), "secondary\n", "nativo\n{}", String::from_utf8_lossy(&second.stderr));
        let out = primary.wait_with_output().unwrap();
        let want = format!("primary\nopen 0 {}\nopen 0 {}\nopen 0 hello\n", abs("first.txt"), abs("second.txt"));
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// M403 (rayplay #170): `std/media` en headless — `controls`/`now_playing`/`clear` dan `Ok` + traza,
/// los argumentos se validan igual que con el backend real (orden desconocida, título vacío) y
/// RAY_UI_MEDIA inyecta las órdenes DECLARADAS como eventos `"media"` (las no declaradas no llegan,
/// como no las entregaría el sistema). En los tres motores.
#[test]
fn media_now_playing_and_controls_trace_in_headless_and_commands_are_events() {
    let base = tmp("media");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nimport std/media;\nfn main() {\n    match (media.controls([\"play\", \"pause\", \"seek\"])) { Result.Ok(_) => print(\"controls ok\"), Result.Err(e) => print(e) }\n    var t = media.track(\"Blue in Green\", \"Miles Davis\", \"Kind of Blue\");\n    t.duration_ms = 337000;\n    t.position_ms = 12000;\n    t.artwork = b\"\\x89PNG\";\n    match (media.now_playing(t)) { Result.Ok(_) => print(\"now playing ok\"), Result.Err(e) => print(e) }\n    match (media.controls([\"dance\"])) { Result.Ok(_) => print(\"ok?!\"), Result.Err(e) => print(e) }\n    t.title = \"\";\n    match (media.now_playing(t)) { Result.Ok(_) => print(\"ok?!\"), Result.Err(e) => print(e) }\n    var n = 0;\n    while (n < 3) {\n        match (ui.next_event_timeout(2000)) {\n            Result.Ok(Option.Some(e)) => { print(e.kind + \" \" + to_string(e.window) + \" [\" + e.tag + \"]\"); n = n + 1; },\n            _ => { print(\"timeout\"); n = 3; },\n        }\n    }\n    match (media.clear()) { Result.Ok(_) => print(\"clear ok\"), Result.Err(e) => print(e) }\n}\n",
    )
    .unwrap();
    const WANT: &str = "controls ok\nnow playing ok\nmedia: unknown command 'dance' (play, pause, toggle, next, previous, stop, seek)\nmedia: now_playing needs a title\nmedia 0 [play]\nmedia 0 [seek:1500]\ntimeout\nclear ok\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .env("RAY_UI_MEDIA", "play,seek:1500,next")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] media controls \"play,pause,seek\""), "{engine:?}\n{err}");
        assert!(err.contains("[ui] media now playing \"Blue in Green\" by \"Miles Davis\" on \"Kind of Blue\" 12000/337000 ms playing=true artwork=4 B"), "{engine:?}\n{err}");
        assert!(err.contains("[ui] media clear"), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).env("RAY_UI_BACKEND", "headless").env("RAY_UI_MEDIA", "play,seek:1500,next").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// M371: `notify`/`notify_with`/`badge`/`request_attention` en headless: `Ok` + traza, y con
/// RAY_UI_NOTIFY_CLICK=1 cada notificación "se pulsa" → evento `"notification"` con su tag.
#[test]
fn notifications_badge_and_attention_trace_in_headless_and_a_click_is_an_event() {
    let base = tmp("notify");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    match (ui.notify(\"Hello\", \"World\")) { Result.Ok(_) => print(\"ok\"), Result.Err(e) => print(e) }\n    match (ui.notify_with(\"Mail\", \"3 new\", \"inbox\", false)) { Result.Ok(_) => print(\"ok\"), Result.Err(e) => print(e) }\n    match (ui.badge(\"3\")) { Result.Ok(_) => print(\"ok\"), Result.Err(e) => print(e) }\n    match (ui.request_attention()) { Result.Ok(_) => print(\"ok\"), Result.Err(e) => print(e) }\n    var n = 0;\n    while (n < 2) {\n        match (ui.next_event_timeout(2000)) {\n            Result.Ok(Option.Some(e)) => { print(e.kind + \" \" + to_string(e.window) + \" [\" + e.tag + \"]\"); n = n + 1; },\n            _ => { print(\"timeout\"); n = 2; },\n        }\n    }\n}\n",
    )
    .unwrap();
    const WANT: &str = "ok\nok\nok\nok\nnotification 0 []\nnotification 0 [inbox]\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(engine)
            .current_dir(&base)
            .env("RAY_UI_BACKEND", "headless")
            .env("RAY_UI_TRACE", "1")
            .env("RAY_UI_NOTIFY_CLICK", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] notify \"Hello\" \"World\" tag=\"\""), "{engine:?}\n{err}");
        assert!(err.contains("[ui] notify \"Mail\" \"3 new\" tag=\"inbox\""), "{engine:?}\n{err}");
        assert!(err.contains("[ui] badge \"3\""), "{engine:?}\n{err}");
        assert!(err.contains("[ui] request attention"), "{engine:?}\n{err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).env("RAY_UI_BACKEND", "headless").env("RAY_UI_NOTIFY_CLICK", "1").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// ray-elements #518: `ui.reduce_transparency()` lee la preferencia del sistema; en headless la
/// conduce `RAY_UI_REDUCE_TRANSPARENCY` (sin ella, `false`), en VM e intérprete.
#[test]
fn reduce_transparency_reads_the_injected_preference() {
    let base = tmp("reduce_transparency");
    std::fs::write(base.join("prog.ray"), "import std/ui;\nfn main() {\n    print(ui.reduce_transparency());\n}\n").unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        for (value, want) in [(None, "false\n"), (Some("1"), "true\n"), (Some("0"), "false\n")] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ray"));
            cmd.args(engine).current_dir(&base).env_remove("RAY_UI_REDUCE_TRANSPARENCY");
            if let Some(v) = value {
                cmd.env("RAY_UI_REDUCE_TRANSPARENCY", v);
            }
            let (out, code) = run_headless(&mut cmd);
            assert_eq!((out.as_str(), code), (want, 0), "{engine:?} {value:?}");
        }
    }
}

/// ray-sublime #577: `ui.system_appearance()` da "light" o "dark" sin abrir ninguna ventana; en
/// headless la conduce `RAY_UI_SYSTEM_APPEARANCE` (sin ella, o con otro valor, "light").
#[test]
fn system_appearance_reads_the_injected_preference() {
    let base = tmp("system_appearance");
    std::fs::write(base.join("prog.ray"), "import std/ui;\nfn main() {\n    print(ui.system_appearance());\n}\n").unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        for (value, want) in [(None, "light\n"), (Some("dark"), "dark\n"), (Some("light"), "light\n"), (Some("sepia"), "light\n")] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ray"));
            cmd.args(engine).current_dir(&base).env_remove("RAY_UI_SYSTEM_APPEARANCE");
            if let Some(v) = value {
                cmd.env("RAY_UI_SYSTEM_APPEARANCE", v);
            }
            let (out, code) = run_headless(&mut cmd);
            assert_eq!((out.as_str(), code), (want, 0), "{engine:?} {value:?}");
        }
    }
}

/// ray-webos #553: `ui.backend()` dice con qué se abren las ventanas. En VM e intérprete.
#[test]
fn the_backend_can_be_asked() {
    let base = tmp("backend_name");
    std::fs::write(base.join("prog.ray"), "import std/ui;\nfn main() {\n    print(ui.backend());\n}\n").unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        for name in ["headless", "http"] {
            let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", name).env("RAY_UI_HTTP_PORT", "0").output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{name}\n"), "{engine:?}\n{}", String::from_utf8_lossy(&out.stderr));
        }
    }
}

/// ray-giftcard #566: `ui.authenticate` y `ui.authentication_kind`. Headless los conduce con
/// `RAY_UI_AUTH` (`ok`, `cancel`) y `RAY_UI_AUTH_KIND`; sin la variable, o con otra cosa, es
/// `Err`: sin pantalla no hay a quién preguntar (también con el backend http). El motivo no
/// puede ir vacío. En VM e intérprete.
#[test]
fn the_owner_can_be_asked_to_authenticate() {
    let base = tmp("authenticate");
    std::fs::write(
        base.join("prog.ray"),
        "import std/ui;\nfn main() {\n    print(ui.authentication_kind());\n    print(ui.authenticate(\"Unlock the settings\"));\n    print(ui.authenticate(\" \\u{0} \"));\n}\n",
    )
    .unwrap();
    let empty = "Result.Err(ui: authenticate needs a reason (the system shows it to the user))";
    let none = "Result.Err(ui: this device has no way to authenticate its owner (no passcode, password or biometrics set up))";
    let cases: [(&[(&str, &str)], String); 6] = [
        (&[], format!("none\n{none}\n{empty}\n")),
        (&[("RAY_UI_AUTH", "ok")], format!("passcode\nResult.Ok(true)\n{empty}\n")),
        (&[("RAY_UI_AUTH", "cancel"), ("RAY_UI_AUTH_KIND", "face")], format!("face\nResult.Ok(false)\n{empty}\n")),
        (&[("RAY_UI_AUTH", "yes"), ("RAY_UI_AUTH_KIND", "touch")], format!("none\n{none}\n{empty}\n")),
        (&[("RAY_UI_AUTH", "ok"), ("RAY_UI_AUTH_KIND", "retina")], format!("passcode\nResult.Ok(true)\n{empty}\n")),
        (&[("RAY_UI_BACKEND", "http"), ("RAY_UI_HTTP_PORT", "0"), ("RAY_UI_AUTH", "ok"), ("RAY_UI_AUTH_KIND", "face")], format!("none\n{none}\n{empty}\n")),
    ];
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        for (envs, want) in &cases {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ray"));
            cmd.args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").env_remove("RAY_UI_AUTH").env_remove("RAY_UI_AUTH_KIND");
            for (k, v) in envs.iter() {
                cmd.env(k, v);
            }
            let out = cmd.output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(&String::from_utf8_lossy(&out.stdout), want, "{engine:?} {envs:?}\n{err}");
            assert!(err.contains("[ui] authenticate 'Unlock the settings'"), "{engine:?}\n{err}");
        }
    }
}

/// ray-surf #552: `ui.set_background` vale también para una vista (su fondo es el de
/// `ViewOptions.background`): el color, la vuelta al del tema y un color mal escrito. En VM e
/// intérprete, con el backend headless.
#[test]
fn a_view_background_can_change_after_it_is_created() {
    let base = tmp("view_background");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("ok"), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    let v = ui.add_view(w, ui.view_options(0, 0, 10, 10)).unwrap();
    show(ui.set_background(v, "#ff0000"));
    show(ui.set_background(v, "rgb(0 128 0)"));
    show(ui.set_background(v, ""));
    show(ui.set_background(v, "red"));
    // Lo que `getComputedStyle` da para un elemento sin fondo es «sin color», no negro.
    show(ui.set_background(v, "#00ff00"));
    show(ui.set_background(v, "rgba(0, 0, 0, 0)"));
    show(ui.set_background(w, "rgba(0, 0, 0, 0)"));
    show(ui.set_titlebar_color(w, "rgb(0 0 0 / 0%)"));
    show(ui.set_accent(w, "rgba(0, 0, 0, 0)"));
    let _ = close(v);
    show(ui.set_background(v, "#ff0000"));
}
"##,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        let text = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 10, "{engine:?}\n{text}\n{err}");
        assert_eq!(&lines[..3], ["ok", "ok", "ok"], "{engine:?}\n{err}");
        assert!(lines[3].starts_with("ui: unsupported background color 'red' (expected "), "{engine:?}\n{text}");
        assert_eq!(&lines[4..9], ["ok", "ok", "ok", "ok", "ok"], "{engine:?}\n{err}");
        assert_eq!(lines[9], "ui: not an open window", "{engine:?}");
        assert!(err.contains("[ui] view 2 background #00ff00\n[ui] view 2 background system\n[ui] background 1 system\n[ui] titlebar 1 system\n[ui] accent 1 system\n"), "{engine:?}\n{err}");
        assert!(err.contains("[ui] view 2 background #ff0000") && err.contains("[ui] view 2 background rgb(0 128 0)") && err.contains("[ui] view 2 background system"), "{engine:?}\n{err}");
    }
}

/// ray-elements #519: `ui.tab_bar` / `ui.hide_tab_bar` — en headless la barra deja su traza (el
/// tag seleccionado por defecto es el primero; sin destinos se quita) y lo que el sistema no
/// puede mostrar es un `Err`, en VM e intérprete.
#[test]
fn the_native_tab_bar_traces_headless_and_validates_its_tabs() {
    let base = tmp("tab_bar");
    std::fs::write(
        base.join("prog.ray"),
        r#"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("ok"), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    var inbox = ui.tab("in\tbox", "Mess\tages", "sf:message.fill");
    inbox.badge = "3";
    var off = ui.tab("off", "Off", "");
    off.enabled = false;
    show(ui.tab_bar(w, [ui.tab("home", "Home", "sf:house.fill"), inbox, off], ""));
    show(ui.tab_bar(w, [ui.tab("home", "Home", ""), inbox], "in\tbox"));
    show(ui.hide_tab_bar(w, true));
    show(ui.tab_bar(w, [], ""));
    show(ui.tab_bar(w, [ui.tab("a", "A", ""), ui.tab("a", "B", "")], ""));
    show(ui.tab_bar(w, [ui.tab("a", "A", "")], "zz"));
    show(ui.tab_bar(w, [ui.tab("", "A", "")], ""));
    show(ui.tab_bar(w, [ui.tab("1", "", ""), ui.tab("2", "", ""), ui.tab("3", "", ""), ui.tab("4", "", ""), ui.tab("5", "", ""), ui.tab("6", "", "")], ""));
    let _ = close(w);
    show(ui.tab_bar(w, [ui.tab("a", "A", "")], ""));
}
"#,
    )
    .unwrap();
    const WANT: &str = "ok\nok\nok\nok\nui: two tabs share the tag 'a'\nui: the selected tab 'zz' is not one of the tabs\nui: a tab needs a tag\nui: a tab bar takes up to 5 tabs, not 6\nui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        for line in [
            " home | home:Home:sf:house.fill::1 | in\tbox:Mess ages:sf:message.fill:3:1 | off:Off:::0",
            " in\tbox | home:Home:::1 | in\tbox:Mess ages:sf:message.fill:3:1",
            "[ui] tab_bar_hidden ",
        ] {
            assert!(err.contains(line), "{engine:?}: falta {line:?} en\n{err}");
        }
    }
}

/// pepa #525: `ui.set_accent` — valida el color antes de tocar nada, acepta la ventana y deja
/// su traza; sin shell no hay nada que teñir y es `Ok`. En VM e intérprete.
#[test]
fn set_accent_validates_the_color_and_traces() {
    let base = tmp("set_accent");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("ok"), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    show(ui.set_accent(w, "#2e7d32"));
    show(ui.set_accent(w, ""));
    show(ui.set_accent(w, "green"));
    show(ui.set_accent(w, "#2e7d3"));
    let _ = close(w);
    show(ui.set_accent(w, "#2e7d32"));
    show(ui.set_accent(0, "#2e7d32"));
    show(ui.set_accent(0, "nope"));
}
"##,
    )
    .unwrap();
    const WANT: &str = "ok\nok\nui: unsupported accent color 'green' (expected #rgb, #rrggbb, rgb(), hsl(), color(srgb | display-p3 …), oklch(), oklab(), lab() or lch(), or \"\" for the app's default)\nui: unsupported accent color '#2e7d3' (expected #rgb, #rrggbb, rgb(), hsl(), color(srgb | display-p3 …), oklch(), oklab(), lab() or lch(), or \"\" for the app's default)\nui: not an open window\nok\nui: unsupported accent color 'nope' (expected #rgb, #rrggbb, rgb(), hsl(), color(srgb | display-p3 …), oklch(), oklab(), lab() or lch(), or \"\" for the app's default)\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains(" #2e7d32") && err.contains("[ui] accent ") && err.contains(" system"), "{engine:?}\n{err}");
    }
}

/// ray-surf #550: vistas dentro de una ventana — una ventana sin página con tres vistas (sin
/// página, con página, una tarjeta); cada vista tiene su handle, sus órdenes y su `closed`, y
/// cerrar la ventana cierra antes sus vistas. `is_view` / `view_window` dicen qué es un handle.
/// En VM e intérprete, con el backend headless.
#[test]
fn views_live_inside_a_window_with_their_own_handles() {
    let base = tmp("views");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(label: string, r: Result<int, string>) { match (r) { Result.Ok(_) => print(label + " ok"), Result.Err(e) => print(label + " " + e) } }
fn drain() {
    var go = true;
    while (go) {
        match (ui.next_event_timeout(150)) {
            Result.Ok(Option.Some(e)) => print("${e.kind} ${e.window} ${e.tag}"),
            _ => { go = false; }
        }
    }
}
fn main() {
    let w = ui.open("views", "", 600, 400).unwrap();
    var side = ui.view_options(0, 0, 160, 400);
    side.anchor = "left,top,bottom";
    let s = ui.add_view(w, side).unwrap();
    var page = ui.view_options(160, 0, 440, 400);
    page.anchor = "left,top,right,bottom";
    page.url = "https://example.org/a;b";
    page.page_events = true;
    let p = ui.add_view(w, page).unwrap();
    var card = ui.view_options(380, 300, 200, 80);
    card.background = "#c62828";
    card.corner_radius = 16;
    let c = ui.add_view(w, card).unwrap();
    print("${w} ${s} ${p} ${c}");
    print("${ui.is_view(w)} ${ui.is_view(p)} ${ui.view_window(p).unwrap_or(0)} ${ui.view_window(w).unwrap_or(0)}");
    drain();
    show("eval page", ui.eval_js(p, "go()"));
    show("eval side", ui.eval_js(s, "go()"));
    show("title", ui.set_title(p, "x"));
    show("frame", ui.set_view_frame(c, 20, 20, 120, 60));
    print(ui.frame(c));
    show("lower", ui.lower_view(c));
    show("raise", ui.raise_view(c));
    show("hide", ui.set_visible(s, false));
    show("nested", ui.add_view(p, ui.view_options(0, 0, 10, 10)).map(fn(h: int) -> int { 0 }));
    var free = ui.view_options(0, 0, 10, 10);
    free.anchor = "";
    show("no anchor", ui.add_view(w, free).map(fn(h: int) -> int { 0 }));
    var bad = ui.view_options(0, 0, 10, 10);
    bad.anchor = "middle";
    show("anchor", ui.add_view(w, bad).map(fn(h: int) -> int { 0 }));
    bad.anchor = "left;x=5";
    show("inject", ui.add_view(w, bad).map(fn(h: int) -> int { 0 }));
    let _ = close(c);
    print(ui.is_view(c));
    let _ = close(w);
    drain();
    show("after", ui.eval_js(p, "go()"));
}
"##,
    )
    .unwrap();
    const WANT: &str = "1 2 3 4\nfalse true 1 0\nload 3 start\nnavigation 3 https://example.org/a;b\nload 3 finish\neval page ok\neval side ui: this view has no page\ntitle ui: 'set_title' works on a window, not on a view\nframe ok\nResult.Ok((20, 20, 120, 60))\nlower ok\nraise ok\nhide ok\nnested ui: a view cannot hold other views (add it to the window)\nno anchor ok\nanchor ui: unsupported anchor 'middle' (a list of left, top, right, bottom)\ninject ui: unsupported anchor 'left;x=5' (a list of left, top, right, bottom)\nfalse\nclosed 4 \nclosed 2 \nclosed 3 \nclosed 6 \nclosed 1 \nafter ui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        assert!(err.contains("[ui] view 2 in 1 at 0,0 160x400 anchor left,top,bottom (no page)") && err.contains("[ui] view 4 lower") && err.contains("[ui] eval 3 go()"), "{engine:?}\n{err}");
    }
    // El nativo: `add_view` y `view_window` tienen su espejo escrito a mano en el runtime que
    // emite el transpilador; solo compilándolo se sabe que sigue igual que la VM.
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo ≡ VM\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// ray-surf #537: `WindowOptions.transparent`, `corner_radius` y `corners` — viajan al runtime
/// (traza en headless) y un radio o una esquina que no existen son `Err`. En VM e intérprete.
#[test]
fn the_window_shape_options_travel_and_are_validated() {
    let base = tmp("window_shape");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("ok"), Result.Err(e) => print(e) } }
fn main() {
    var o = ui.options(300, 200);
    o.kind = "borderless";
    o.transparent = true;
    o.corner_radius = 16;
    o.corners = "bl,br";
    show(ui.open_with("shaped", "about:blank", o));
    o.corners = "bottom";
    show(ui.open_with("bad corners", "about:blank", o));
    o.corners = "";
    o.corner_radius = 999;
    show(ui.open_with("bad radius", "about:blank", o));
}
"##,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "ok\nui: unsupported corners 'bottom' (a list of tl, tr, bl, br)\nui: unsupported corner radius 999 (0 to 256)\n",
            "{engine:?}\n{err}"
        );
        assert!(err.contains(" transparent true radius 16 corners bl,br"), "{engine:?}\n{err}");
    }
}

/// ray-webos #527: `RAY_UI_BACKEND=http` — la página de `ray://app` se sirve en 127.0.0.1 con el
/// shim dentro, `window.ray.send` llega como evento `message` (un POST) y lo que el programa
/// evalúa baja por el flujo de eventos; sin el token o con otro `Host`, 403. El cliente es un
/// socket a mano: lo que haría el navegador.
#[test]
fn the_http_backend_serves_the_page_and_carries_the_bridge() {
    use std::io::{BufRead, BufReader, Read, Write};
    let base = tmp("http_backend");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn main() {
    let _ = ui.mount_bytes("index.html", "<!doctype html><html><head><title>t</title></head><body>page</body></html>".to_bytes());
    var o = ui.options(400, 300);
    o.user_script = "window.early = '</script>';";
    let w = ui.open_with("app", "ray://app/index.html", o).unwrap();
    var go = true;
    while (go) {
        match (ui.next_event_timeout(20000)) {
            Result.Ok(Option.Some(e)) => {
                print("${e.kind} ${e.tag}");
                if (e.tag == "ping") { let _ = ui.eval_js(w, "pong(\"a\nb\")"); }
                if (e.tag == "done") { go = false; }
            },
            _ => { print("timeout"); go = false; }
        }
    }
}
"##,
    )
    .unwrap();
    // Un puerto libre: se pide uno al sistema y se suelta.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["run", "prog.ray"])
        .current_dir(&base)
        .env("RAY_UI_BACKEND", "http")
        .env("RAY_UI_HTTP_PORT", port.to_string())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Una petición entera (`Connection: close`): la respuesta hasta el final.
    let request = |head: String, body: &str| -> Option<String> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
        s.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok()?;
        s.write_all(format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).ok()?;
        let mut out = String::new();
        s.read_to_string(&mut out).ok()?;
        Some(out)
    };
    let get = |path: &str, host: &str| request(format!("GET {path} HTTP/1.1\r\nHost: {host}"), "");
    let mut page = None;
    for _ in 0..100 {
        page = get("/index.html", &format!("127.0.0.1:{port}"));
        if page.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let page = page.expect("el servidor de páginas no arrancó");
    assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
    assert!(page.contains("<head><script>(function(){var W=1,T=\"") && page.contains("window.ray={send:") && page.contains("<body>page</body>"), "{page}");
    // ray-webos #553: la página sabe que nada nativo se ve aquí.
    assert!(page.contains("window.ray.backend=\"http\";</script>"), "{page}");
    let token = page.split("T=\"").nth(1).and_then(|t| t.split('"').next()).expect("token").to_string();
    assert!(get("/", &format!("127.0.0.1:{port}")).unwrap().starts_with("HTTP/1.1 302 Found"));
    assert!(get("/index.html", "evil.example").unwrap().starts_with("HTTP/1.1 403"));
    let send = |token: &str, body: &str| request(format!("POST /__ray/send?w=1&t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}"), body).unwrap();
    assert!(send("nope", "forged").starts_with("HTTP/1.1 403"));
    // El script de usuario va detrás del shim, con su `</script` partido; y una ventana que no
    // existe no recibe mensajes.
    assert!(page.contains("<script>if(window===window.top){\nwindow.early = '<\\/script>';\n}</script><title>"), "{page}");
    assert!(request(format!("POST /__ray/send?w=99&t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}"), "ghost").unwrap().starts_with("HTTP/1.1 404"));
    // Una pestaña que conecta su flujo y se va (una recarga): lo que el programa le mande
    // después no se pierde, vuelve a la cola para la pestaña siguiente.
    {
        let mut gone = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        gone.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        gone.write_all(format!("GET /__ray/events?w=1&t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes()).unwrap();
        let mut status = String::new();
        BufReader::new(gone).read_line(&mut status).unwrap();
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    }
    assert!(send(&token, "ping").starts_with("HTTP/1.1 204"));
    // El flujo: el `eval_js` del programa llega como una línea `data:` con el texto en JSON.
    let mut events = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    events.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    events.write_all(format!("GET /__ray/events?w=1&t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes()).unwrap();
    let mut lines = BufReader::new(events);
    let mut data = String::new();
    while !data.starts_with("data: ") {
        data.clear();
        assert!(lines.read_line(&mut data).unwrap() > 0, "el flujo terminó sin datos");
    }
    assert_eq!(data.trim_end(), "data: \"pong(\\\"a\\nb\\\")\"");
    assert!(send(&token, "done").starts_with("HTTP/1.1 204"));
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "message ping\nmessage done\n", "{err}");
    assert!(err.contains(&format!("[ui] serving http://127.0.0.1:{port}/")), "{err}");
}

/// ray-surf #528: `WindowOptions.page_events` — la ventana que lo pide cuenta su carga de
/// apertura también en headless, y la que no, nada; `user_script` viaja entero aunque lleve
/// `;`, `%`, `=` y saltos de línea. En VM e intérprete.
#[test]
fn page_events_are_opt_in_and_the_user_script_travels_whole() {
    let base = tmp("page_events");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn main() {
    let quiet = ui.open("quiet", "about:blank", 300, 200).unwrap();
    var o = ui.options(300, 200);
    o.page_events = true;
    o.user_script = "window.a = 'x; y=1 100%';\nwindow.b = 2;";
    let w = ui.open_with("pages", "https://example.org/start", o).unwrap();
    var go = true;
    while (go) {
        match (ui.next_event_timeout(200)) {
            Result.Ok(Option.Some(e)) => print("${e.kind} ${e.window == w} ${e.tag}"),
            _ => { go = false; }
        }
    }
    let _ = close(w);
    let _ = close(quiet);
}
"##,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "load true start\nnavigation true https://example.org/start\nload true finish\n", "{engine:?}\n{err}");
        // 39 octetos: el script llegó entero, con su `;`, su `%`, su `=` y su salto de línea.
        assert!(err.contains("[ui] user script ") && err.contains(" 39 bytes"), "{engine:?}\n{err}");
    }
}

/// ray-surf #529: `WindowOptions.bridge = "off"` — los mensajes de la página de esa ventana no
/// llegan al programa (headless los inyecta con RAY_UI_MSG, uno por ventana); un valor
/// desconocido es `Err`. En VM e intérprete.
#[test]
fn a_window_with_the_bridge_off_delivers_no_page_messages() {
    let base = tmp("bridge_off");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn main() {
    var o = ui.options(300, 200);
    o.bridge = "off";
    let quiet = ui.open_with("foreign", "about:blank", o).unwrap();
    let own = ui.open("own", "about:blank", 300, 200).unwrap();
    var go = true;
    while (go) {
        match (ui.next_event_timeout(200)) {
            Result.Ok(Option.Some(e)) => print("${e.kind} ${e.window == own} ${e.window == quiet} ${e.tag}"),
            _ => { go = false; }
        }
    }
    var bad = ui.options(300, 200);
    bad.bridge = "nope";
    match (ui.open_with("x", "about:blank", bad)) { Result.Ok(_) => print("opened"), Result.Err(e) => print(e) }
}
"##,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").env("RAY_UI_MSG", "hello").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "message true false hello\nui: unsupported bridge 'nope' (\"\", off, script)\n", "{engine:?}\n{err}");
        assert!(err.contains("[ui] bridge ") && err.contains(" off"), "{engine:?}\n{err}");
    }
}

/// ray-surf #531: `ui.set_visible` — oculta y muestra una ventana abierta, deja su traza y
/// rechaza una cerrada; el portapapeles de headless sigue haciendo la ida y vuelta (ray-remote
/// #522 solo cambia el camino del teléfono). En VM e intérprete.
#[test]
fn set_visible_hides_and_shows_an_open_window() {
    let base = tmp("set_visible");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("ok"), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    show(ui.set_visible(w, false));
    show(ui.set_visible(w, true));
    show(ui.clipboard_write("copied"));
    print(ui.clipboard_read().unwrap_or("?"));
    let _ = close(w);
    show(ui.set_visible(w, true));
}
"##,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok\nok\nok\ncopied\nui: not an open window\n", "{engine:?}\n{err}");
        assert!(err.contains("Visible(false)") && err.contains("Visible(true)"), "{engine:?}\n{err}");
    }
}

/// ray-elements #519: `ui.popup_menu_at` — el punto viaja con los items (sin builtin nuevo); en
/// headless queda en la traza y `popup_menu` sigue como estaba, en VM e intérprete.
#[test]
fn popup_menu_at_carries_its_position() {
    let base = tmp("popup_menu_at");
    std::fs::write(
        base.join("prog.ray"),
        r#"import std/ui;
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    print(ui.popup_menu_at(w, 12, 340, [ui.item("a", "Alpha", ""), ui.separator(), ui.submenu("Move", [ui.item("b", "Beta", "")])]));
    print(ui.popup_menu_at(w, -4, 0, []));
    print(ui.popup_menu(w, [ui.item("a", "Alpha", "")]));
    print(ui.popup_menu_at(w + 99, 1, 1, [ui.item("a", "Alpha", "")]));
}
"#,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "Result.Ok(0)\nResult.Ok(0)\nResult.Ok(0)\nResult.Err(ui: not an open window)\n", "{engine:?}\n{err}");
        for line in ["[ui] popup 1 items 3 at 12,340\n", "[ui] popup 1 items 0 at -4,0\n", "[ui] popup 1 items 1\n"] {
            assert!(err.contains(line), "{engine:?}: falta {line:?} en\n{err}");
        }
    }
}

/// ray-elements #519: `ui.share` — en headless deja su traza (el texto entero, con sus saltos, y
/// los archivos); sin nada que compartir o con la ventana cerrada es `Err`, en VM e intérprete.
#[test]
fn share_traces_headless_and_needs_something_to_share() {
    let base = tmp("share");
    std::fs::write(
        base.join("prog.ray"),
        r#"import std/ui;
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    print(ui.share(w, "two\nlines https://example.com/n/42", []));
    print(ui.share(w, "", ["/a/report.pdf", "/b c/pic.png"]));
    print(ui.share(w, "", []));
    let _ = close(w);
    print(ui.share(w, "x", []));
}
"#,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "Result.Ok(0)\nResult.Ok(0)\nResult.Err(ui: share needs a text or a file)\nResult.Err(ui: not an open window)\n", "{engine:?}\n{err}");
        for line in ["[ui] share 1 text \"two\\nlines https://example.com/n/42\" files []\n", "[ui] share 1 text \"\" files [/a/report.pdf, /b c/pic.png]\n"] {
            assert!(err.contains(line), "{engine:?}: falta {line:?} en\n{err}");
        }
    }
}

/// ray-elements #519: `ui.nav_bar` / `hide_nav_bar` / `remove_nav_bar` — en headless la barra
/// deja su traza (cabecera, botones de cada lado, el botón con menú) y lo que no puede ser un
/// botón es un `Err`, en VM e intérprete.
#[test]
fn the_native_nav_bar_traces_headless_and_validates_its_buttons() {
    let base = tmp("nav_bar");
    std::fs::write(
        base.join("prog.ray"),
        r#"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("ok"), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    var bar = ui.nav("No\ttes");
    bar.large_title = true;
    bar.back = true;
    var add = ui.item("add", "New", "");
    add.icon = "sf:plus";
    bar.leading = [ui.item("edit", "Edit", "")];
    bar.trailing = [add, ui.submenu("More", [ui.item("del", "Delete", "")])];
    bar.has_search = true;
    bar.search = "Search notes";
    show(ui.nav_bar(w, bar));
    show(ui.nav_bar(w, ui.nav("Plain")));
    show(ui.hide_nav_bar(w, true));
    show(ui.remove_nav_bar(w));
    var bad = ui.nav("x");
    bad.trailing = [ui.separator()];
    show(ui.nav_bar(w, bad));
    bad.trailing = [ui.item("role:copy", "", "")];
    show(ui.nav_bar(w, bad));
    bad.trailing = [ui.item("1", "", ""), ui.item("2", "", ""), ui.item("3", "", ""), ui.item("4", "", ""), ui.item("5", "", "")];
    show(ui.nav_bar(w, bad));
    let _ = close(w);
    show(ui.nav_bar(w, ui.nav("x")));
}
"#,
    )
    .unwrap();
    const WANT: &str = "ok\nok\nok\nok\nui: a nav bar button cannot be a separator\nui: the role:* items are not available in a nav bar\nui: a nav bar takes up to 4 buttons, not 5\nui: not an open window\n";
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}\n{err}");
        for line in [
            "[ui] nav_bar 1 No tes:1:1:1:Search notes || | 0:i:edit:Edit::1:0 || | 0:i:add:New:sf:plus:1:0 | 0:m::More::1:0 | 1:i:del:Delete::1:0\n",
            "[ui] nav_bar 1 Plain:0:0:0: || ||\n",
            "[ui] nav_bar_hidden 1 1\n",
            "[ui] nav_bar_remove 1 \n",
        ] {
            assert!(err.contains(line), "{engine:?}: falta {line:?} en\n{err}");
        }
    }
}

/// ray-webos #542: la pantalla completa se puede preguntar (`ui.is_fullscreen`) y avisa con un
/// evento `fullscreen` solo cuando cambia. En VM e intérprete.
#[test]
fn fullscreen_can_be_asked_and_emits_an_event_when_it_changes() {
    let base = tmp("fullscreen_state");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn ask(h: int) { match (ui.is_fullscreen(h)) { Result.Ok(b) => print("full ${b}"), Result.Err(e) => print(e) } }
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    let v = ui.add_view(w, ui.view_options(0, 0, 10, 10)).unwrap();
    ask(w);
    let _ = ui.set_fullscreen(w, true);
    let _ = ui.set_fullscreen(w, true);
    ask(w);
    let _ = ui.set_fullscreen(w, false);
    ask(w);
    ask(v);
    let _ = close(w);
    ask(w);
    var going = true;
    while (going) {
        match (ui.next_event_timeout(200)) {
            Result.Ok(Option.Some(e)) => { if (e.kind == "fullscreen") { print("event ${e.window == w} ${e.tag}"); } },
            _ => { going = false; },
        }
    }
}
"##,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "full false\nfull true\nfull false\nui: 'is_fullscreen' works on a window, not on a view\nui: not an open window\nevent true true\nevent true false\n",
            "{engine:?}\n{err}"
        );
    }
}

/// ray-elements #546: las funciones de color leen los colores CSS que calcula una página, no
/// solo `#rrggbb`; lo que no es un color sigue siendo un `Err` que dice qué se acepta. En VM e
/// intérprete.
#[test]
fn color_functions_read_css_colors() {
    let base = tmp("css_colors");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("ok"), Result.Err(e) => print(e) } }
fn main() {
    var o = ui.options(300, 200);
    o.background = "oklch(52% 0.13 145)";
    o.titlebar_color = "rgb(46, 125, 50)";
    let w = ui.open_with("t", "about:blank", o).unwrap();
    show(ui.set_background(w, "#fff"));
    show(ui.set_background(w, "#2e7d3280"));
    show(ui.set_background(w, "color(display-p3 0.2 0.5 0.2)"));
    show(ui.set_titlebar_color(w, "color(srgb 0.18 0.49 0.2 / 0.5)"));
    show(ui.set_accent(w, "oklch(52% 0.13 145)"));
    show(ui.set_accent(w, "lab(54.29 80.8 69.89)"));
    var v = ui.view_options(0, 0, 10, 10);
    v.background = "hsl(120deg 100% 25%)";
    print(ui.add_view(w, v).is_ok());
    show(ui.set_background(w, "green"));
    show(ui.set_background(w, "color-mix(in srgb, red, blue)"));
    show(ui.set_background(w, "rgb(1 2)"));
    // Los mismos mensajes al abrir: el color rechazado y, después, lo que se acepta.
    var bad = ui.options(300, 200);
    bad.background = "nope";
    show(ui.open_with("t", "about:blank", bad));
    var bar = ui.options(300, 200);
    bar.titlebar_color = "#12";
    show(ui.open_with("t", "about:blank", bar));
    var card = ui.view_options(0, 0, 10, 10);
    card.background = "blue";
    show(ui.add_view(w, card));
}
"##,
    )
    .unwrap();
    const LIST: &str = "(expected #rgb, #rrggbb, rgb(), hsl(), color(srgb | display-p3 …), oklch(), oklab(), lab() or lch())";
    let want = format!(
        "ok\nok\nok\nok\nok\nok\ntrue\nui: unsupported background color 'green' {LIST}\nui: unsupported background color 'color-mix(in srgb, red, blue)' {LIST}\nui: unsupported background color 'rgb(1 2)' {LIST}\nui: unsupported background color 'nope' {LIST}\nui: unsupported titlebar color '#12' {LIST}\nui: unsupported background color 'blue' {LIST}\n"
    );
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{engine:?}\n{err}");
        // El acento sale ya como `#rrggbb`: es lo que entienden los shells.
        assert!(err.contains("[ui] accent ") && err.contains(" #ff0000"), "{engine:?}\n{err}");
    }
}

/// ray-surf #551: `bridge = "script"` solo existe en macOS, sobre un mundo aislado (DESIGN §525).
/// En Linux y Windows abrir una ventana o crear una vista con él es `Err`, y ninguna variable
/// de entorno lo enciende. En VM e intérprete.
#[test]
fn the_script_bridge_is_only_available_on_macos() {
    let base = tmp("bridge_script");
    std::fs::write(
        base.join("prog.ray"),
        r##"import std/ui;
fn show(r: Result<int, string>) { match (r) { Result.Ok(_) => print("opened"), Result.Err(e) => print(e) } }
fn main() {
    var o = ui.options(300, 200);
    o.bridge = "script";
    o.user_script = "ray.send('hello')";
    show(ui.open_with("foreign", "about:blank", o));
    let own = ui.open("own", "about:blank", 300, 200).unwrap();
    var v = ui.view_options(0, 0, 10, 10);
    v.url = "about:blank";
    v.bridge = "script";
    show(ui.add_view(own, v));
}
"##,
    )
    .unwrap();
    let gone = if cfg!(target_os = "macos") { "opened\n" } else { "ui: bridge = \"script\" is only available on macOS for now (use \"off\" for a window with foreign web)\n" };
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_EXPERIMENTAL_SCRIPT_BRIDGE", "1").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{gone}{gone}"), "{engine:?}\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// ray-minutauro #613 y ray-sublime #615: `ui.print` y `ui.context_menu_items` — sin builtin
/// nuevo; en headless dejan su traza y con la ventana cerrada son `Err`, en VM e intérprete.
#[test]
fn print_and_context_menu_items_trace_headless() {
    let base = tmp("print_context_menu");
    std::fs::write(
        base.join("prog.ray"),
        r#"import std/ui;
fn main() {
    let w = ui.open("t", "about:blank", 300, 200).unwrap();
    print(ui.print(w));
    print(ui.context_menu_items(w, [ui.item("a", "Alpha", ""), ui.submenu("More", [ui.item("b", "Beta", "")])]));
    print(ui.context_menu_items(w, []));
    print(ui.context_menu_items(w + 99, [ui.item("a", "Alpha", "")]));
    let _ = close(w);
    print(ui.print(w));
    print(ui.context_menu_items(w, [ui.item("a", "Alpha", "")]));
}
"#,
    )
    .unwrap();
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("RAY_UI_BACKEND", "headless").env("RAY_UI_TRACE", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "Result.Ok(0)\nResult.Ok(0)\nResult.Ok(0)\nResult.Err(ui: not an open window)\nResult.Err(ui: not an open window)\nResult.Err(ui: not an open window)\n",
            "{engine:?}\n{err}"
        );
        for line in ["[ui] print 1\n", "[ui] context menu 1 items 2\n", "[ui] context menu 1 items 0\n"] {
            assert!(err.contains(line), "{engine:?}: falta {line:?} en\n{err}");
        }
    }
}
