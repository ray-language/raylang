//! ray-giftcard #579: un programa lee su propia versión, su número de compilación y su id
//! (`process.app_version()`, `app_build()`, `app_id()`) sin repetirlos en el código. Salen del
//! `ray.toml`: leídos bajo `ray run` y `ray test`, horneados en el binario nativo.

use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAM: &str = r#"import std/process;

fn main() {
    print(process.app_version() + "|" + to_string(process.app_build()) + "|" + process.app_id());
}
"#;

fn ray(dir: &Path, args: &[&str]) -> (String, String, bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(args).current_dir(dir).output().unwrap();
    (String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string(), out.status.success())
}

/// Un proyecto con `[package] version` y la sección `[app]` dada.
fn project(tag: &str, app_section: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ray_app_version_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("ray.toml"), format!("[package]\nname = \"verapp\"\nversion = \"1.2.3\"\n{app_section}")).unwrap();
    std::fs::write(dir.join("src/main.ray"), PROGRAM).unwrap();
    dir
}

#[test]
fn the_version_build_and_id_come_from_the_manifest() {
    let dir = project("vm", "\n[app]\nid = \"org.example.verapp\"\nbuild = 42\n");
    let (out, err, ok) = ray(&dir, &["run"]);
    assert!(ok, "ray run: {err}");
    assert_eq!(out.trim(), "1.2.3|42|org.example.verapp");
    // El intérprete, igual.
    let (out, err, ok) = ray(&dir, &["run", "--interp", "src/main.ray"]);
    assert!(ok, "ray run --interp: {err}");
    assert_eq!(out.trim(), "1.2.3|42|org.example.verapp");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_an_app_section_the_build_is_one_and_the_id_is_empty() {
    let dir = project("plain", "");
    let (out, err, ok) = ray(&dir, &["run"]);
    assert!(ok, "ray run: {err}");
    assert_eq!(out.trim(), "1.2.3|1|");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_without_a_manifest_has_no_version() {
    let dir = std::env::temp_dir().join(format!("ray_app_version_loose_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("loose.ray"), PROGRAM).unwrap();
    let (out, err, ok) = ray(&dir, &["loose.ray"]);
    assert!(ok, "ray loose.ray: {err}");
    assert_eq!(out.trim(), "|0|");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_test_suite_sees_the_version_of_its_project() {
    let dir = project("test", "\n[app]\nbuild = 7\n");
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("tests/version_test.ray"),
        "import std/process;\n\n@test\nfn the_version_is_the_manifest_one() {\n    assert_eq(process.app_version(), \"1.2.3\");\n    assert_eq(process.app_build(), 7);\n}\n",
    )
    .unwrap();
    let (out, err, ok) = ray(&dir, &["test"]);
    assert!(ok, "ray test: {out}{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_native_binary_carries_them_baked_in() {
    let dir = project("native", "\n[app]\nid = \"org.example.verapp\"\nbuild = 42\n");
    let bin = dir.join(if cfg!(windows) { "verapp.exe" } else { "verapp" });
    let (_, err, ok) = ray(&dir, &["build", "--native", "src/main.ray", "-o", bin.to_str().unwrap(), "--without", "mimalloc,ahash,fibers"]);
    assert!(ok, "build --native: {err}");
    // Desde otro directorio: no hay `ray.toml` que leer, lo que sale va horneado.
    let out = Command::new(&bin).current_dir(std::env::temp_dir()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1.2.3|42|org.example.verapp");
    let _ = std::fs::remove_dir_all(&dir);
}
