//! ray-sublime #584: lo que el binario nativo no soporta se sabe AL COMPROBAR, no al ejecutar.
//!
//! Una función fuera del subconjunto nativo se emite como un stub que aborta si se llama. El
//! aviso solo salía en `ray build --native`, y el binario decía «'f' is not supported» sin el
//! motivo. Ahora `ray check --native` (y `ray check` en un proyecto que declara `[native]`) da
//! el mismo aviso sin compilar, y el mensaje de ejecución lleva el motivo, la posición y el rodeo.
use std::path::PathBuf;
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("raylang_test_native_check_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ray(dir: &PathBuf, args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(args).current_dir(dir).output().unwrap();
    (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned(), out.status.code().unwrap_or(-1))
}

fn rustc_available() -> bool {
    let found = Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
    assert!(found || std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
    found
}

/// Lo que sigue fuera del subconjunto: una función guardada en una variable REASIGNABLE y
/// capturada por la de `spawn` (la de un `let`, el repro del hallazgo, ya se reconstruye dentro
/// de la fibra: `tests/native_spawn_fn_capture_cli.rs`).
const CAPTURED: &str = r#"fn show(ch: Channel<string>) -> unit {
    var later = fn(text: string) -> unit { send(ch, text); };
    let _f = spawn(fn() -> unit { later("from the fiber"); });
}

fn main() -> int {
    let ch: Channel<string> = Channel.new();
    show(ch);
    print(recv(ch).unwrap_or("nothing"));
    0
}
"#;

/// El rodeo que propone el mensaje: definir la clausura dentro de la función lanzada.
const INSIDE: &str = r#"fn show(ch: Channel<string>) -> unit {
    let _f = spawn(fn() -> unit {
        let later = fn(text: string) -> unit { send(ch, text); };
        later("from the fiber");
    });
}

fn main() -> int {
    let ch: Channel<string> = Channel.new();
    show(ch);
    print(recv(ch).unwrap_or("nothing"));
    0
}
"#;

const REASON: &str = "show: 'later': a function value captured by 'spawn' cannot cross threads in the native backend yet \
                      (define it inside the spawned function, or take it as a function-typed parameter) at 3:5";

#[test]
fn check_native_reports_what_the_native_backend_does_not_support() {
    let d = tmp("flag");
    std::fs::write(d.join("prog.ray"), CAPTURED).unwrap();
    std::fs::write(d.join("inside.ray"), INSIDE).unwrap();
    // Sin `--native` y sin proyecto nativo, `ray check` no habla del nativo.
    let (out, err, code) = ray(&d, &["check", "prog.ray"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    // Con `--native` avisa, y sigue siendo un aviso (el programa es válido y corre en la VM).
    let (out, err, code) = ray(&d, &["check", "--native", "prog.ray"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("native check: warning: 1 function(s) not supported in the native subset"), "{err}");
    assert!(err.contains(REASON), "{err}");
    assert!(out.contains("compiles"), "{out}");
    // La política de stubs del build vale aquí: `--no-stubs` y `--release` lo hacen un error.
    for flag in ["--no-stubs", "--release"] {
        let (_, err, code) = ray(&d, &["check", "--native", flag, "prog.ray"]);
        assert_eq!(code, 65, "{flag}: {err}");
        assert!(err.contains("refusing to emit stubs"), "{flag}: {err}");
    }
    // El rodeo no avisa.
    let (out, err, code) = ray(&d, &["check", "--native", "--no-stubs", "inside.ray"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    // Comprobar no deja artefactos (no compila nada).
    let names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn check_in_a_project_that_declares_native_reports_it_without_the_flag() {
    let d = tmp("project");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("src/main.ray"), CAPTURED).unwrap();
    std::fs::write(d.join("ray.toml"), "[package]\nname = \"svc\"\nversion = \"0.1.0\"\n").unwrap();
    let (out, err, code) = ray(&d, &["check"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!err.contains("native check"), "sin [native] no se comprueba el nativo: {err}");
    std::fs::write(d.join("ray.toml"), "[package]\nname = \"svc\"\nversion = \"0.1.0\"\n\n[native]\nwithout = [\"sqlite\"]\n").unwrap();
    let (out, err, code) = ray(&d, &["check"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("native check: warning") && err.contains("show: 'later'"), "{err}");
    // `ray build` a secas (compilar a bytecode) no cambia.
    let (out, err, code) = ray(&d, &["build"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!err.contains("native check"), "{err}");
}

#[test]
fn the_native_binary_says_why_a_function_is_not_supported() {
    if !rustc_available() {
        return;
    }
    let d = tmp("runtime");
    std::fs::write(d.join("prog.ray"), CAPTURED).unwrap();
    std::fs::write(d.join("inside.ray"), INSIDE).unwrap();
    let (out, err, code) = ray(&d, &["build", "--native", "--without", "mimalloc,ahash,fibers", "-o", "prog", "prog.ray"]);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(d.join("prog")).output().unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(70), "{stderr}");
    assert!(stderr.contains("'show' is not supported in the native binary (Rust transpilation): 'later': a function value captured by 'spawn'"), "{stderr}");
    assert!(stderr.contains("define it inside the spawned function") && stderr.contains("at 3:5"), "{stderr}");
    // Y el rodeo que propone funciona en el binario.
    let (out, err, code) = ray(&d, &["build", "--native", "--without", "mimalloc,ahash,fibers", "--no-stubs", "-o", "inside", "inside.ray"]);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(d.join("inside")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout), "from the fiber\n", "{}", String::from_utf8_lossy(&run.stderr));
}
