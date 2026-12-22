//! M145 — std/audio: salida PCM. La batería corre contra el SUMIDERO NULO (`RAY_AUDIO_SINK=null`,
//! consume a ritmo de tiempo real — CI no tiene tarjeta de sonido) en los TRES motores, y la
//! aserción clave es de TIEMPO: escribir 300 ms de audio + drain debe tardar al menos ~300 ms —
//! la prueba de que la contrapresión (pipe lleno → fibra aparcada) marca el pacing de verdad.

use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

fn tmp(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("ray_audio_{name}"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    base
}

const PROG: &str = r#"import std/audio;

fn main() {
    match (audio.open(999, 1)) {
        Result.Ok(_) => print("bad: 999 Hz accepted"),
        Result.Err(e) => print("rate rejected: " + to_string(e.contains("unsupported sample rate"))),
    }
    match (audio.open(8000, 1)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            // 300 ms de PCM (8000 Hz mono s16 = 16000 octetos/s → 4800 octetos).
            var samples: [int] = [];
            var i = 0;
            while (i < 4800) {
                samples.push(i % 256);
                i = i + 1;
            }
            print("write ok: " + to_string(audio.write(h, bytes_of(samples)).is_ok()));
            print("drain ok: " + to_string(audio.drain(h).is_ok()));
            let _ = close(h);
            print("drain after close: " + to_string(audio.drain(h).is_err()));
        },
    }
}
"#;

const WANT: &str = "rate rejected: true\nwrite ok: true\ndrain ok: true\ndrain after close: true\n";

fn run_timed(cmd: &mut Command) -> (String, i32, u128) {
    cmd.env("RAY_AUDIO_SINK", "null");
    let t0 = Instant::now();
    let out = cmd.stdin(std::process::Stdio::null()).output().expect("corre");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.code().unwrap_or(-1),
        t0.elapsed().as_millis(),
    )
}

#[test]
fn null_sink_battery_and_pacing_match_on_all_three_engines() {
    let base = tmp("battery");
    std::fs::write(base.join("prog.ray"), PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code, ms) =
            run_timed(Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base));
        assert_eq!(code, 0, "{engine}: exit 0");
        assert_eq!(out, WANT, "{engine}: salida exacta");
        // 300 ms de audio: el sumidero consume a tiempo real → menos que eso = no hubo pacing.
        assert!(ms >= 280, "{engine}: la contrapresión debe marcar el paso (tardó {ms} ms)");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code, ms) = run_timed(&mut Command::new(&bin));
        assert_eq!(code, 0, "nativo: exit 0");
        assert_eq!(out, WANT, "nativo ≡ VM");
        assert!(ms >= 280, "nativo: la contrapresión debe marcar el paso (tardó {ms} ms)");
    }
}

/// M158 (§79b): open_latency valida el hint (3–1000 desde M469, 0 = default) y played_ms avanza de
/// verdad sobre el sumidero de tiempo real. 3 motores, salida exacta (los booleanos absorben
/// la variación de reloj).
const V2_PROG: &str = r#"import std/audio;

fn main() {
    match (audio.open_latency(44100, 2, 2)) {
        Result.Ok(_) => print("bad: 2ms accepted"),
        Result.Err(e) => print("latency rejected: " + to_string(e.contains("3–1000"))),
    }
    let h = match (audio.open_latency(8000, 1, 50)) {
        Result.Ok(h) => h,
        Result.Err(e) => {
            print("open failed: " + e);
            return;
        },
    };
    print("early played: " + to_string(match (audio.played_ms(h)) {
        Result.Ok(ms) => ms == 0,
        Result.Err(_) => false,
    }));
    var chunk = b"";
    var i = 0;
    while (i < 3200) {
        chunk = chunk + b"\x00\x00";
        i = i + 1;
    }
    let _ = audio.write(h, chunk);
    let _ = audio.drain(h);
    match (audio.played_ms(h)) {
        Result.Ok(ms) => print("played advanced: " + to_string(ms > 100 && ms <= 500)),
        Result.Err(e) => print("played err: " + e),
    }
    let _ = close(h);
    match (audio.played_ms(h)) {
        Result.Ok(_) => print("bad: closed handle answered"),
        Result.Err(e) => print("closed rejected: " + to_string(e.contains("not an open audio output"))),
    }
}
"#;

#[test]
fn latency_hint_and_played_position_match_on_all_three_engines() {
    const WANT: &str =
        "latency rejected: true\nearly played: true\nplayed advanced: true\nclosed rejected: true\n";
    let base = tmp("v2");
    std::fs::write(base.join("prog.ray"), V2_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code, _) = run_timed(
            Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0\n{out}");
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
        let (out, code, _) = run_timed(&mut Command::new(&bin));
        assert_eq!(code, 0, "native: exit 0\n{out}");
        assert_eq!(out, WANT, "native ≡ VM");
    }
}

/// M298 (findings 1.27.11 #21 y #22). [21] La cola entre el programa y el alimentador es un
/// `socketpair` acotado a la latencia pedida: a 8000 Hz mono con 20 ms el buffer es el mínimo
/// (2 KiB ≈ 128 ms), así que escribir 600 ms de audio BLOQUEA ~470 ms — antes el pipe del SO
/// (64 KiB = 4 s a esa tasa) se lo tragaba sin aparcar. [22] Seis ciclos open/write/drain/close
/// seguidos: `played_ms` responde en todos (el alimentador viejo ya no borra la entrada de una
/// salida nueva que heredó su fd).
const V3_PROG: &str = r#"import std/audio;
import std/time;

fn main() {
    var chunk = b"";
    var i = 0;
    while (i < 4800) {
        chunk = chunk + b"\x00\x00";
        i = i + 1;
    }
    let h = match (audio.open_latency(8000, 1, 20)) {
        Result.Ok(h) => h,
        Result.Err(e) => {
            print("open failed: " + e);
            return;
        },
    };
    let t0 = time.monotonic();
    let _ = audio.write(h, chunk);
    let dt = time.monotonic() - t0;
    print("write paced by the latency hint: " + to_string(dt >= 300));
    let _ = close(h);

    var small = b"";
    i = 0;
    while (i < 800) {
        small = small + b"\x00\x00";
        i = i + 1;
    }
    var ok = true;
    var n = 0;
    while (n < 6) {
        match (audio.open(8000, 1)) {
            Result.Err(e) => {
                print("open failed: " + e);
                return;
            },
            Result.Ok(h2) => {
                let _ = audio.write(h2, small);
                let _ = audio.drain(h2);
                match (audio.played_ms(h2)) {
                    Result.Ok(ms) => { if (ms <= 0) { ok = false; } },
                    Result.Err(_) => { ok = false; },
                }
                let _ = close(h2);
            },
        }
        n = n + 1;
    }
    print("played_ms after reopen: " + to_string(ok));
}
"#;

#[test]
fn queue_is_bounded_by_the_latency_hint_and_reopen_keeps_played_ms() {
    const WANT: &str = "write paced by the latency hint: true\nplayed_ms after reopen: true\n";
    let base = tmp("v3");
    std::fs::write(base.join("prog.ray"), V3_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code, _) = run_timed(
            Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0\n{out}");
        assert_eq!(out, WANT, "{engine}: exact output");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code, _) = run_timed(&mut Command::new(&bin));
        assert_eq!(code, 0, "nativo: exit 0\n{out}");
        assert_eq!(out, WANT, "nativo ≡ VM");
    }
}

/// M398 (IDEAS §111, rayplay #167): `open_format` — un formato desconocido es `Err`, y con f32le el
/// sumidero nulo consume a tiempo real con 4 octetos por muestra (300 ms de f32 son 9600 octetos a
/// 8000 Hz mono). Mismo programa en los tres motores.
const PROG_FORMAT: &str = r#"import std/audio;
import std/time;

fn main() {
    match (audio.open_format(8000, 1, "u8", 0)) {
        Result.Ok(_) => print("bad: u8 accepted"),
        Result.Err(e) => print("format rejected: " + to_string(e.contains("unsupported format 'u8'"))),
    }
    match (audio.open_format(8000, 1, "f32le", 50)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            var zeros: [int] = [];
            var i = 0;
            while (i < 9600) {
                zeros.push(0);
                i = i + 1;
            }
            let t0 = time.now();
            print("write ok: " + to_string(audio.write(h, bytes_of(zeros)).is_ok()));
            print("drain ok: " + to_string(audio.drain(h).is_ok()));
            print("300 ms of f32 paced: " + to_string(time.now() - t0 >= 280));
            let _ = close(h);
            print("flush after close: " + to_string(audio.flush(h).is_err()));
        },
    }
}
"#;

const WANT_FORMAT: &str = "format rejected: true\nwrite ok: true\ndrain ok: true\n300 ms of f32 paced: true\nflush after close: true\n";

/// M398 (rayplay #166): `flush` descarta lo encolado sin cerrar — un escritor (tarea) de 3 s con
/// cinco `flush` acaba mucho antes de 3 s, y la salida sigue viva (`write`/`drain` después). Con
/// `spawn`, así que VM y nativo (el intérprete no tiene concurrencia).
const PROG_FLUSH: &str = r#"import std/audio;
import std/time;

fn main() {
    match (audio.open_latency(8000, 1, 1000)) {
        Result.Err(e) => print("open failed: " + e),
        Result.Ok(h) => {
            var zeros: [int] = [];
            var i = 0;
            while (i < 4800) {
                zeros.push(0);
                i = i + 1;
            }
            let t1 = time.now();
            let writer = spawn(fn() -> int {
                var k = 0;
                while (k < 10) {
                    let _ = audio.write(h, bytes_of(zeros));
                    k = k + 1;
                }
                k
            });
            var f = 0;
            while (f < 5) {
                time.sleep(100);
                let _ = audio.flush(h);
                f = f + 1;
            }
            print("writer done: " + to_string(join(writer)));
            print("flush shortened: " + to_string(time.now() - t1 < 2200));
            print("write after flush: " + to_string(audio.write(h, bytes_of(zeros)).is_ok()));
            print("drain after flush: " + to_string(audio.drain(h).is_ok()));
            let _ = close(h);
        },
    }
}
"#;

const WANT_FLUSH: &str = "writer done: 10\nflush shortened: true\nwrite after flush: true\ndrain after flush: true\n";

fn native_build(base: &std::path::Path, src: &str) -> Option<PathBuf> {
    if !Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        return None;
    }
    let bin = base.join(format!("{src}_bin{}", std::env::consts::EXE_SUFFIX));
    let st = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["build", &format!("{src}.ray"), "--native", "-o", bin.to_str().unwrap()])
        .current_dir(base)
        .output()
        .expect("build nativo");
    assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
    Some(bin)
}

#[test]
fn open_format_matches_on_all_three_engines() {
    let base = tmp("format");
    std::fs::write(base.join("prog.ray"), PROG_FORMAT).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code, _) = run_timed(Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base));
        assert_eq!(code, 0, "{engine}: exit 0\n{out}");
        assert_eq!(out, WANT_FORMAT, "{engine}: salida exacta");
    }
    if let Some(bin) = native_build(&base, "prog") {
        let (out, code, _) = run_timed(&mut Command::new(&bin));
        assert_eq!(code, 0, "nativo: exit 0\n{out}");
        assert_eq!(out, WANT_FORMAT, "nativo ≡ VM");
    }
}

#[test]
fn flush_discards_the_queue_without_closing_on_vm_and_native() {
    let base = tmp("flush");
    std::fs::write(base.join("prog.ray"), PROG_FLUSH).unwrap();
    let (out, code, _) = run_timed(Command::new(env!("CARGO_BIN_EXE_ray")).args(["--vm", "prog.ray"]).current_dir(&base));
    assert_eq!(code, 0, "vm: exit 0\n{out}");
    assert_eq!(out, WANT_FLUSH, "vm: salida exacta");
    if let Some(bin) = native_build(&base, "prog") {
        let (out, code, _) = run_timed(&mut Command::new(&bin));
        assert_eq!(code, 0, "nativo: exit 0\n{out}");
        assert_eq!(out, WANT_FLUSH, "nativo ≡ VM");
    }
}

/// ray-daw #429: `queued_ms` es lo escrito que aún no ha sonado — sube al escribir, vuelve a 0
/// tras `drain` y tras `flush`, y es `Err` sobre un handle que no es una salida.
const QUEUED_PROG: &str = r#"import std/audio;

fn main() {
    var chunk = b"";
    var i = 0;
    while (i < 3200) {
        chunk = chunk + b"\x00\x00";
        i = i + 1;
    }
    let h = audio.open_latency(8000, 1, 200).unwrap();
    print("empty: " + to_string(audio.queued_ms(h).unwrap_or(-1)));
    let _ = audio.write(h, chunk);
    let q = audio.queued_ms(h).unwrap_or(-1);
    print("queued after a write: " + to_string(q > 0 && q <= 400));
    let _ = audio.drain(h);
    print("after drain: " + to_string(audio.queued_ms(h).unwrap_or(-1)));
    let _ = audio.write(h, chunk);
    let _ = audio.flush(h);
    print("after flush: " + to_string(audio.queued_ms(h).unwrap_or(-1)));
    let _ = close(h);
    print("closed: " + to_string(audio.queued_ms(h).is_err()));
}
"#;

#[test]
fn queued_ms_follows_what_was_written_and_not_yet_played() {
    const WANT: &str = "empty: 0\nqueued after a write: true\nafter drain: 0\nafter flush: 0\nclosed: true\n";
    let base = tmp("queued");
    std::fs::write(base.join("prog.ray"), QUEUED_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code, _) = run_timed(
            Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0\n{out}");
        assert_eq!(out, WANT, "{engine}: exact output");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code, _) = run_timed(&mut Command::new(&bin));
        assert_eq!(code, 0, "nativo: exit 0\n{out}");
        assert_eq!(out, WANT, "nativo ≡ VM");
    }
}

/// ray-daw #475: `device_latency_ms` acepta una salida o una entrada, da 0 en el sumidero y la
/// fuente de pruebas (no hay dispositivo que declare nada) y es `Err` sobre lo que no es audio.
const DEVICE_LATENCY_PROG: &str = r#"import std/audio;

fn main() {
    let out = audio.open_latency(8000, 1, 200).unwrap();
    print("output: " + to_string(audio.device_latency_ms(out).unwrap_or(-1)));
    let low = audio.open_latency(8000, 1, 5).unwrap();
    print("low latency output: " + to_string(audio.device_latency_ms(low).unwrap_or(-1)));
    let input = audio.open_input(8000, 1, "s16le", 20).unwrap();
    print("input: " + to_string(audio.device_latency_ms(input).unwrap_or(-1)));
    let _ = close(input);
    let _ = close(low);
    let _ = close(out);
    print("closed: " + to_string(audio.device_latency_ms(out).is_err()));
    print("not audio: " + to_string(audio.device_latency_ms(987654).is_err()));
}
"#;

#[test]
fn device_latency_is_zero_without_a_device_and_err_on_other_handles() {
    const WANT: &str = "output: 0\nlow latency output: 0\ninput: 0\nclosed: true\nnot audio: true\n";
    let base = tmp("device_latency");
    std::fs::write(base.join("prog.ray"), DEVICE_LATENCY_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let (out, code, _) = run_timed(
            Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).env("RAY_AUDIO_SOURCE", "null").current_dir(&base),
        );
        assert_eq!(code, 0, "{engine}: exit 0\n{out}");
        assert_eq!(out, WANT, "{engine}: exact output");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, code, _) = run_timed(Command::new(&bin).env("RAY_AUDIO_SOURCE", "null"));
        assert_eq!(code, 0, "nativo: exit 0\n{out}");
        assert_eq!(out, WANT, "nativo ≡ VM");
    }
}

/// ray-daw #611: `audio.underruns` cuenta las veces que la salida se quedó sin datos, y con
/// `RAY_AUDIO_TRACE=1` el sumidero de pruebas las imprime al cerrar (antes no decía nada).
const UNDERRUNS_PROG: &str = r#"import std/audio;
import std/time;

fn silence(frames: int) -> bytes {
    var chunk = b"";
    var i = 0;
    while (i < frames) {
        chunk = chunk + b"\x00\x00";
        i = i + 1;
    }
    chunk
}

fn main() -> int {
    let h = audio.open_latency(8000, 1, 40).unwrap();
    let block = silence(400);
    let _ = audio.write(h, block);
    let _ = audio.drain(h);
    time.sleep(60);
    print("clean: ${audio.underruns(h)}");
    time.sleep(200);
    let _ = audio.write(h, block);
    let _ = audio.drain(h);
    time.sleep(60);
    print("after a gap: ${audio.underruns(h)}");
    close(h);
    print("closed: ${audio.underruns(h).is_err()}");
    time.sleep(150);
    0
}
"#;

// El `sleep` final del programa: en Windows la espera de la traza al salir no corre (va por
// `atexit`, DESIGN §455), así que el programa da tiempo al alimentador a imprimir su resumen.
#[test]
fn underruns_are_counted_and_traced_by_the_null_sink_on_all_three_engines() {
    const WANT: &str = "clean: Result.Ok(0)\nafter a gap: Result.Ok(1)\nclosed: true\n";
    const TRACE: &str = "[audio] null sink: underruns 1 ";
    let base = tmp("underruns");
    std::fs::write(base.join("prog.ray"), UNDERRUNS_PROG).unwrap();
    let run = |cmd: &mut Command| {
        let out = cmd
            .env("RAY_AUDIO_SINK", "null")
            .env("RAY_AUDIO_TRACE", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("corre");
        (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    for engine in ["--vm", "--interp"] {
        let (out, err) = run(Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base));
        assert_eq!(out, WANT, "{engine}: {err}");
        assert!(err.contains(TRACE), "{engine}: la traza del sumidero nulo: {err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("native build");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, err) = run(&mut Command::new(&bin));
        assert_eq!(out, WANT, "nativo ≡ VM: {err}");
        assert!(err.contains(TRACE), "nativo: la traza del sumidero nulo: {err}");
    }
}

/// ray-daw #612: `audio.set_sample_rate` fija la frecuencia nominal de un dispositivo y
/// `devices()` la refleja. Con dispositivos de prueba no toca nada de la máquina.
const SET_SAMPLE_RATE_PROG: &str = r#"import std/audio;

fn rate_of(id: string) -> int {
    for d in audio.devices() {
        if (d.id == id) {
            return d.sample_rate;
        }
    }
    0
}

fn main() {
    print("start: ${rate_of("mic")} ${rate_of("desk")}");
    print("set: ${audio.set_sample_rate("mic", 44100)}");
    print("after: ${rate_of("mic")} ${rate_of("desk")}");
    print("default: ${audio.set_sample_rate("", 96000)} ${rate_of("desk")}");
    print("unsupported: ${audio.set_sample_rate("mic", 22050)}");
    print("unknown: ${audio.set_sample_rate("nope", 48000)}");
    print("range: ${audio.set_sample_rate("mic", 100)}");
}
"#;

#[test]
fn set_sample_rate_sets_a_test_device_and_devices_reports_it_on_all_three_engines() {
    const WANT: &str = "start: 48000 48000\n\
        set: Result.Ok(44100)\n\
        after: 44100 48000\n\
        default: Result.Ok(96000) 96000\n\
        unsupported: Result.Err(audio: the device does not support 22050 Hz (it supports: 44100, 48000, 88200, 96000))\n\
        unknown: Result.Err(audio: no device with id 'nope' (was it disconnected?); list them with audio.devices())\n\
        range: Result.Err(audio: sample rate 100 out of range (8000–768000))\n";
    let base = tmp("set_sample_rate");
    std::fs::write(base.join("prog.ray"), SET_SAMPLE_RATE_PROG).unwrap();
    let run = |cmd: &mut Command| {
        let out = cmd
            .env("RAY_AUDIO_SINK", "null")
            .env("RAY_AUDIO_DEVICES", "desk,mic")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("corre");
        (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    for engine in ["--vm", "--interp"] {
        let (out, err) = run(Command::new(env!("CARGO_BIN_EXE_ray")).args([engine, "prog.ray"]).current_dir(&base));
        assert_eq!(out, WANT, "{engine}: {err}");
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
            .current_dir(&base)
            .output()
            .expect("native build");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let (out, err) = run(&mut Command::new(&bin));
        assert_eq!(out, WANT, "nativo ≡ VM: {err}");
    }
}
