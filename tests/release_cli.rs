//! M248 (IDEAS §89): `ray keygen` + `ray release` — el lado del publicador de std/update. Un
//! proyecto mínimo con `[app] id`: keygen crea la semilla en RAY_KEYS_DIR y escribe la pública en
//! ray.toml; release empaqueta (ray bundle), comprime el bundle en un zip con un solo directorio
//! raíz, escribe `update.json` y su firma, y conserva los artefactos de otras plataformas de la
//! misma versión. Lo que sale se verifica con el propio `std/update` (firma, manifiesto, sha256)
//! y con `unzip -t` donde exista.

use std::path::{Path, PathBuf};
use std::process::Command;

fn ray(dir: &Path, keys: &Path, args: &[&str]) -> (String, String, bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(args).env("RAY_KEYS_DIR", keys).current_dir(dir).output().unwrap();
    (String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string(), out.status.success())
}

fn project(name: &str) -> (PathBuf, PathBuf) {
    // Un directorio (y un RAY_KEYS_DIR) por test: los dos corren en paralelo en el mismo proceso.
    let base = std::env::temp_dir().join(format!("raylang_test_release_{name}"));
    let _ = std::fs::remove_dir_all(&base);
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(app.join("ray.toml"), "[package]\nname = \"hello\"\nversion = \"1.2.3\"\nentry = \"src/main.ray\"\n\n[app]\nid = \"dev.rayala.hello\"\n").unwrap();
    std::fs::write(app.join("src/main.ray"), "fn main() -> int {\n    print(\"hola\");\n    0\n}\n").unwrap();
    std::fs::write(
        app.join("verify.ray"),
        r#"import std/update;
import std/fs;
import std/zip;
fn main() -> int {
    let pk = args()[0];
    let m = fs.read_file_bytes("dist/update.json").unwrap();
    let sig = fs.read_file("dist/update.json.sig").unwrap();
    print(update.verify_signature(m, sig, pk));
    // Otra clave: se cambia el primer octeto (si ya era 00, a 11 — si no, la «otra» sería la misma).
    let other = if (pk.starts_with("00")) { "11" } else { "00" };
    print(update.verify_signature(m, sig, other + pk.substring(2, pk.len())));
    let r = update.parse_manifest(from_utf8(m).unwrap(), update.platform_key()).unwrap();
    print(r.version + " " + r.url + " " + r.notes + " " + r.min_version);
    let data = fs.read_file_bytes("dist/" + r.url).unwrap();
    print(update.verify_package_bytes(r, data).is_ok());
    let a = zip.open(data).unwrap();
    var top = "";
    var files = 0;
    for e in zip.entries(a) {
        let first = e.name.substring(0, e.name.index_of("/").unwrap_or(e.name.len()));
        if (top == "") { top = first; } else if (top != first) { print("two roots: " + top + " " + first); }
        if (!e.name.ends_with("/")) { files = files + 1; }
    }
    print(top);
    print(files > 0);
    0
}
"#,
    )
    .unwrap();
    (app, base.join("keys"))
}

#[test]
fn keygen_then_release_produces_a_signed_manifest_the_app_verifies() {
    let (app, keys) = project("flow");
    // keygen: semilla protegida + pública en ray.toml; una segunda vez sin --force se niega.
    let (out, err, ok) = ray(&app, &keys, &["keygen"]);
    assert!(ok, "keygen: {out}{err}");
    assert!(out.contains("ray.toml: [app] public_key updated"), "{out}");
    let toml = std::fs::read_to_string(app.join("ray.toml")).unwrap();
    let pk = toml.lines().find_map(|l| l.trim().strip_prefix("public_key = \"")).map(|v| v.trim_end_matches('"').to_string()).expect("public_key en ray.toml");
    assert_eq!(pk.len(), 64, "clave pública hex de 32 bytes: {pk}");
    assert!(keys.join("dev.rayala.hello.key").is_file());
    let (_, err, ok) = ray(&app, &keys, &["keygen"]);
    assert!(!ok && err.contains("already exists"), "segundo keygen: {err}");

    // release: bundle + zip + manifiesto + firma.
    let (out, err, ok) = ray(&app, &keys, &["release", "-o", "dist", "--notes", "https://example.dev/notes", "--min-version", "1.0.0"]);
    assert!(ok, "release: {out}{err}");
    let key = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let zip = app.join("dist").join(format!("hello-1.2.3-{key}.zip"));
    assert!(zip.is_file(), "zip en dist: {out}");
    assert!(app.join("dist/update.json").is_file() && app.join("dist/update.json.sig").is_file());
    let manifest = std::fs::read_to_string(app.join("dist/update.json")).unwrap();
    assert!(manifest.contains("\"app\": \"dev.rayala.hello\"") && manifest.contains("\"version\": \"1.2.3\""), "{manifest}");
    assert!(out.contains("artifact URLs are relative"), "{out}");

    // La app lo verifica con std/update: firma (y su rechazo con otra clave), manifiesto, sha256,
    // y el zip tiene un único directorio raíz (el bundle).
    let (vout, verr, vok) = ray(&app, &keys, &["run", "verify.ray", &pk]);
    assert!(vok, "verify: {vout}{verr}");
    let top = if cfg!(target_os = "macos") { "hello.app" } else { "hello" };
    assert_eq!(vout, format!("true\nfalse\n1.2.3 hello-1.2.3-{key}.zip https://example.dev/notes 1.0.0\ntrue\n{top}\ntrue\n"));

    // Un unzip del sistema también lo acepta (formato estándar: central directory, deflate).
    if let Ok(o) = Command::new("unzip").arg("-t").arg(&zip).output() {
        assert!(o.status.success(), "unzip -t: {}", String::from_utf8_lossy(&o.stdout));
    }
    // #119 (ray-sublime): el ejecutable del bundle va con modo 0755 en el directorio central
    // (en Linux la comparación con la raíz nunca casaba y el binario salía -rw-r--r--).
    let exe_entry = if cfg!(target_os = "macos") { "hello.app/Contents/MacOS/hello" } else if cfg!(windows) { "hello/hello.exe" } else { "hello/hello" };
    let modes = zip_entry_modes(&std::fs::read(&zip).unwrap());
    let mode = modes.iter().find(|(n, _)| n == exe_entry).map(|(_, m)| *m).unwrap_or_else(|| panic!("{exe_entry} not in the zip: {modes:?}"));
    assert_eq!(mode & 0o777, 0o755, "{exe_entry} mode {mode:o}");
    let plain = modes.iter().find(|(n, _)| n.ends_with("/update.json") || n.ends_with(".desktop") || n.ends_with("Info.plist")).map(|(_, m)| *m);
    if let Some(m) = plain {
        assert_eq!(m & 0o777, 0o644, "a plain file keeps 0644: {m:o}");
    }

    // Segunda ejecución con un artefacto ajeno de la misma versión en el manifiesto: se conserva.
    let with_other = manifest.replace(
        "\"artifacts\": {\n",
        "\"artifacts\": {\n    \"plan9-mips\": {\"url\": \"hello-1.2.3-plan9-mips.zip\", \"sha256\": \"00\", \"size\": 1},\n",
    );
    std::fs::write(app.join("dist/update.json"), with_other).unwrap();
    let (out, err, ok) = ray(&app, &keys, &["release", "-o", "dist"]);
    assert!(ok, "release 2: {out}{err}");
    assert!(out.contains("2 artifact(s)"), "{out}");
    let manifest2 = std::fs::read_to_string(app.join("dist/update.json")).unwrap();
    assert!(manifest2.contains("plan9-mips") && manifest2.contains(&key), "{manifest2}");
    // …y la firma nueva sigue verificando.
    let (vout, verr, vok) = ray(&app, &keys, &["run", "verify.ray", &pk]);
    assert!(vok, "verify 2: {vout}{verr}");
    assert!(vout.starts_with("true\nfalse\n"), "{vout}");
}

#[test]
fn release_refuses_a_key_that_does_not_match_the_baked_public_key() {
    let (app, keys) = project("refuse");
    let (_, _, ok) = ray(&app, &keys, &["keygen"]);
    assert!(ok);
    let other = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    let (out, err, ok) = ray(&app, &keys, &["release", "-o", "dist", "--key", other]);
    assert!(!ok, "debería negarse: {out}");
    assert!(err.contains("does not match [app] public_key"), "{err}");
}

/// (nombre, modo POSIX) de cada entrada del directorio central de un zip hecho por «unix» (3).
fn zip_entry_modes(zip: &[u8]) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 46 <= zip.len() {
        if &zip[i..i + 4] == b"PK\x01\x02" {
            let name_len = u16::from_le_bytes([zip[i + 28], zip[i + 29]]) as usize;
            let extra_len = u16::from_le_bytes([zip[i + 30], zip[i + 31]]) as usize;
            let comment_len = u16::from_le_bytes([zip[i + 32], zip[i + 33]]) as usize;
            let external = u32::from_le_bytes([zip[i + 38], zip[i + 39], zip[i + 40], zip[i + 41]]);
            let name = String::from_utf8_lossy(&zip[i + 46..i + 46 + name_len]).into_owned();
            out.push((name, external >> 16));
            i += 46 + name_len + extra_len + comment_len;
        } else {
            i += 1;
        }
    }
    out
}

/// ray-daw #622: un programa auxiliar en `Contents/Frameworks` (0755 en el proyecto y en el
/// `.app`) salía 0644 en el zip, porque el permiso se deducía de la ruta. Ahora lo decide el
/// archivo en disco; una librería 0644 a su lado sigue siendo 0644.
#[cfg(target_os = "macos")]
#[test]
fn release_keeps_the_executable_bit_of_a_helper_in_frameworks() {
    use std::os::unix::fs::PermissionsExt;
    let (app, keys) = project("helper_mode");
    std::fs::create_dir_all(app.join("tools")).unwrap();
    // Un ejecutable real (un script no se puede firmar dentro de Frameworks).
    std::fs::copy("/usr/bin/true", app.join("tools/helper")).unwrap();
    std::fs::set_permissions(app.join("tools/helper"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(app.join("tools/table.dat"), "plain").unwrap();
    std::fs::set_permissions(app.join("tools/table.dat"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let toml = std::fs::read_to_string(app.join("ray.toml")).unwrap();
    std::fs::write(app.join("ray.toml"), format!("{toml}\n[app.macos]\nframeworks = [\"tools/helper\", \"tools/table.dat\"]\n")).unwrap();
    let (out, err, ok) = ray(&app, &keys, &["release", "-o", "dist", "--no-sign"]);
    assert!(ok, "release: {out}{err}");
    let key = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let modes = zip_entry_modes(&std::fs::read(app.join("dist").join(format!("hello-1.2.3-{key}.zip"))).unwrap());
    let mode = |name: &str| modes.iter().find(|(n, _)| n == name).map(|(_, m)| *m & 0o777).unwrap_or_else(|| panic!("{name} not in the zip: {modes:?}"));
    assert_eq!(mode("hello.app/Contents/Frameworks/helper"), 0o755);
    assert_eq!(mode("hello.app/Contents/Frameworks/table.dat"), 0o644);
    assert_eq!(mode("hello.app/Contents/MacOS/hello"), 0o755);
}

/// #118 (ray-sublime): un CI sin la clave privada empaqueta con `--no-sign` (zip + update.json sin
/// `.sig`), y quien publica firma después con `ray release seal <dist>`, que antes comprueba que cada
/// artefacto nombrado está en `dist/` con su sha256 y tamaño. `--publish --no-sign` se niega.
#[test]
fn release_without_signing_then_seal() {
    let (app, keys) = project("seal");
    let (_, _, ok) = ray(&app, &keys, &["keygen"]);
    assert!(ok);
    let toml = std::fs::read_to_string(app.join("ray.toml")).unwrap();
    let pk = toml.lines().find_map(|l| l.trim().strip_prefix("public_key = \"")).map(|v| v.trim_end_matches('"').to_string()).unwrap();
    // Sin clave a la vista (RAY_KEYS_DIR vacío): --no-sign no la necesita.
    let empty_keys = app.join("no-keys");
    std::fs::create_dir_all(&empty_keys).unwrap();
    let (out, err, ok) = ray(&app, &empty_keys, &["release", "-o", "dist", "--no-sign", "--notes", "https://example.dev/notes"]);
    assert!(ok, "release --no-sign: {out}{err}");
    assert!(out.contains("UNSIGNED") && out.contains("ray release seal dist"), "{out}");
    assert!(app.join("dist/update.json").is_file() && !app.join("dist/update.json.sig").exists());
    // Publicar sin firma se niega.
    let (_, err, ok) = ray(&app, &empty_keys, &["release", "-o", "dist", "--no-sign", "--publish"]);
    assert!(!ok && err.contains("seal it first"), "{err}");
    // Un artefacto manipulado tras el empaquetado no se sella.
    let key = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let zip = app.join("dist").join(format!("hello-1.2.3-{key}.zip"));
    let original = std::fs::read(&zip).unwrap();
    std::fs::write(&zip, [original.as_slice(), b"x"].concat()).unwrap();
    let (_, err, ok) = ray(&app, &keys, &["release", "seal", "dist"]);
    assert!(!ok && err.contains("does not match its manifest entry"), "{err}");
    std::fs::write(&zip, &original).unwrap();
    // Sellado: la firma verifica con la clave horneada.
    let (out, err, ok) = ray(&app, &keys, &["release", "seal", "dist"]);
    assert!(ok, "seal: {out}{err}");
    assert!(out.contains("1 artifact(s) verified"), "{out}");
    let (vout, verr, vok) = ray(&app, &keys, &["run", "verify.ray", &pk]);
    assert!(vok, "verify: {vout}{verr}");
    assert!(vout.starts_with("true\nfalse\n"), "{vout}");
}
