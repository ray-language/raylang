//! ray-surf #532: la clase y la caja de un `char` (`is_digit`, `is_alphabetic`, `is_alphanumeric`,
//! `is_whitespace`, `is_uppercase`, `is_lowercase`, `to_upper`, `to_lower`) — idénticas en
//! intérprete, VM y binario nativo, y sin estorbar a los `to_upper`/`to_lower` de `string`.

use std::process::Command;

const PROGRAM: &str = r##"fn label_ok(s: string) -> bool {
    for c in s.chars() {
        if (!(c.is_alphanumeric() || c == '-')) { return false; }
    }
    s.len() > 0
}

fn main() {
    print('7'.is_digit());
    print('٣'.is_digit());
    print('٣'.is_alphanumeric());
    print('ñ'.is_alphabetic());
    print('中'.is_alphabetic());
    print('_'.is_alphanumeric());
    print('\t'.is_whitespace());
    print('x'.is_whitespace());
    print('Á'.is_uppercase());
    print('á'.is_lowercase());
    print('1'.is_uppercase());
    print('á'.to_upper());
    print('Ñ'.to_lower());
    print('ß'.to_upper());
    print('5'.to_upper());
    print("Hola".to_upper());
    print("Hola".to_lower());
    print(label_ok("ray-lang"));
    print(label_ok("ray lang"));
    let up = "año".chars().map(fn(c: char) -> char { c.to_upper() });
    print(chars_to_string(up, 0, up.len()));
}
"##;

const WANT: &str = "true\nfalse\ntrue\ntrue\ntrue\nfalse\ntrue\nfalse\ntrue\ntrue\nfalse\nÁ\nñ\nß\n5\nHOLA\nhola\ntrue\nfalse\nAÑO\n";

fn project(name: &str) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!("raylang_test_char_ops_{name}"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("prog.ray"), PROGRAM).unwrap();
    base
}

#[test]
fn char_classification_and_case_on_interpreter_and_vm() {
    let base = project("engines");
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).output().unwrap();
        assert!(out.status.success(), "{engine:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "{engine:?}");
    }
}

#[test]
fn char_classification_and_case_natively() {
    if !Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        eprintln!("(sin rustc: se omite el nativo)");
        return;
    }
    let base = project("native");
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    // La vía de `rustc` pelado (sin ray-runtime): es la que no tiene ayudantes donde apoyarse.
    let st = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["build", "prog.ray", "--native", "--without", "mimalloc,ahash,fibers", "-o", bin.to_str().unwrap()])
        .current_dir(&base)
        .output()
        .expect("build nativo");
    assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
    let out = Command::new(&bin).current_dir(&base).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo");
}
