//! ray-sublime #580: `--project <dir>` fija el proyecto de un comando sin importar el cwd.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_ray")
}

/// Un proyecto exterior `a/` y, dentro, otro `a/b/` con una dependencia por ruta que el
/// exterior no declara (en una carpeta que el exterior no recorre).
fn nested_projects(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("ray_project_flag_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("a/b/vendor/util")).unwrap();
    fs::write(root.join("a/b/vendor/util/ray.toml"), "[package]\nname = \"util\"\nversion = \"0.1.0\"\n").unwrap();
    fs::write(root.join("a/b/vendor/util/greet.ray"), "pub fn hello() -> string { \"from util\" }\n").unwrap();
    fs::write(root.join("a/ray.toml"), "[package]\nname = \"a\"\nversion = \"0.1.0\"\n").unwrap();
    fs::write(
        root.join("a/b/ray.toml"),
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\n\n[dependencies]\nutil = \"path:vendor/util\"\n",
    )
    .unwrap();
    fs::write(
        root.join("a/b/x.ray"),
        "import util/greet;\n\nfn main() -> int {\n    print(greet.hello());\n    for a in args() { print(a); }\n    0\n}\n",
    )
    .unwrap();
    root
}

fn run_in(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(bin()).current_dir(dir).args(args).output().expect("no se pudo lanzar ray");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_file_of_a_nested_project_runs_from_the_outer_one_with_the_flag() {
    let root = nested_projects("run");
    let outer = root.join("a");
    // Sin el flag manda el proyecto del cwd, que no declara `util`.
    let (code, _, err) = run_in(&outer, &["run", "b/x.ray"]);
    assert_ne!(code, 0, "sin --project debía fallar");
    assert!(err.contains("util/greet"), "el error nombra el módulo: {err}");
    // Con el flag, el proyecto es `b/`; el archivo sigue siendo relativo al cwd.
    let (code, out, err) = run_in(&outer, &["run", "--project", "b", "b/x.ray"]);
    assert_eq!(code, 0, "con --project corre: {err}");
    assert!(out.starts_with("from util\n"), "salida: {out}");
    let (code, out, err) = run_in(&outer, &["run", "--project=b", "b/x.ray"]);
    assert_eq!(code, 0, "la forma con = también: {err}");
    assert!(out.starts_with("from util\n"), "salida: {out}");
    let (code, _, err) = run_in(&outer, &["check", "--project", "b", "b/x.ray"]);
    assert_eq!(code, 0, "check también: {err}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn after_the_file_the_flag_belongs_to_the_program() {
    let root = nested_projects("args");
    let inner = root.join("a/b");
    let (code, out, err) = run_in(&inner, &["run", "x.ray", "--project", "nowhere"]);
    assert_eq!(code, 0, "el flag tras el archivo no es de ray: {err}");
    assert!(out.contains("--project\nnowhere\n"), "el programa recibe sus argumentos: {out}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_directory_that_is_not_a_project_is_a_usage_error() {
    let root = nested_projects("bad");
    let (code, _, err) = run_in(&root.join("a"), &["run", "--project", "missing", "b/x.ray"]);
    assert_eq!(code, 64);
    assert!(err.contains("--project: 'missing' is not a directory"), "{err}");
    let (code, _, err) = run_in(&root.join("a"), &["run", "--project", "..", "b/x.ray"]);
    assert_eq!(code, 64, "{err}");
    assert!(err.contains("not a project"), "{err}");
    let _ = fs::remove_dir_all(&root);
}
