//! M458 (pepa #418) — `std/locale`: los idiomas del sistema como etiquetas BCP 47. Con
//! `RAY_LANGUAGES` el resultado es el mismo en la VM y en el intérprete, sea cual sea la máquina.

use std::process::Command;

const PROG: &str = r#"import std/locale;
fn main() -> int {
    print(locale.preferred_languages().join(","));
    print(locale.pick(["en", "es"], "en"));
    print(locale.pick(["en", "ES-cl"], "en"));
    print(locale.pick(["de", "fr"], "en"));
    0
}
"#;

fn run(flags: &[&str], languages: &str) -> String {
    let d = std::env::temp_dir().join(format!("ray_locale_{}_{}", std::process::id(), flags.len()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("prog.ray"), PROG).unwrap();
    let mut args = vec!["run"];
    args.extend_from_slice(flags);
    args.push("prog.ray");
    let o = Command::new(env!("CARGO_BIN_EXE_ray")).args(&args).env("RAY_LANGUAGES", languages).current_dir(&d).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_dir_all(&d);
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn preferred_languages_are_normalized_and_picked_in_order() {
    // Forma POSIX y BCP 47 mezcladas, con un repetido y un `C` que no es un idioma.
    let want = "pt-BR,es-CL,zh-Hans-CN\nes\nES-cl\nen\n";
    assert_eq!(run(&[], "pt_BR.UTF-8,es-cl,C,es-CL,zh-hans-cn"), want, "VM");
    assert_eq!(run(&["--interp"], "pt_BR.UTF-8,es-cl,C,es-CL,zh-hans-cn"), want, "intérprete");
}

#[test]
fn the_system_answer_never_fails() {
    // Sin la variable manda el sistema: sea lo que sea, el programa corre y cada etiqueta es
    // BCP 47 (letras, dígitos y guiones).
    let d = std::env::temp_dir().join(format!("ray_locale_sys_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("prog.ray"), PROG).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_ray")).args(["run", "prog.ray"]).env_remove("RAY_LANGUAGES").current_dir(&d).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let first = out.lines().next().unwrap_or("");
    assert!(first.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ','), "{first:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Banco políglota de 1.27.135: desde 1.27.99 todo binario nativo de macOS cargaba
/// CoreFoundation al arrancar (+4 MB de RSS y +0,8 ms en un programa vacío), porque el crate del
/// runtime compilaba siempre `locale` y su `#[link]` viaja con él. El programa que no usa
/// `std/locale` no nombra el framework; el que lo usa sí, y da lo mismo que la VM.
#[cfg(target_os = "macos")]
#[test]
fn a_native_binary_only_loads_corefoundation_when_it_uses_locale() {
    if Command::new("rustc").arg("--version").output().is_err() {
        return;
    }
    let d = std::env::temp_dir().join(format!("ray_locale_native_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("plain.ray"), "fn main() {\n    print(\"hi\");\n}\n").unwrap();
    std::fs::write(d.join("prog.ray"), PROG).unwrap();
    for (src, uses_locale) in [("plain", false), ("prog", true)] {
        let file = format!("{src}.ray");
        let o = Command::new(env!("CARGO_BIN_EXE_ray")).args(["build", "--native", &file, "-o", src]).current_dir(&d).output().unwrap();
        assert!(o.status.success(), "{src}: {}", String::from_utf8_lossy(&o.stderr));
        // La ruta del framework va en los comandos de carga del Mach-O, como texto.
        let bytes = std::fs::read(d.join(src)).unwrap();
        let needle = b"CoreFoundation.framework";
        let linked = bytes.windows(needle.len()).any(|w| w == needle);
        assert_eq!(linked, uses_locale, "{src}");
    }
    let o = Command::new(d.join("prog")).env("RAY_LANGUAGES", "es_CL.UTF-8,en").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "es-CL,en\nes\nES-cl\nen\n");
    let _ = std::fs::remove_dir_all(&d);
}
