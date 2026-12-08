//! M266 — std/keychain: get/set/delete sobre el llavero del sistema. La batería corre contra el
//! BACKEND DE ARCHIVO (`RAY_KEYCHAIN_FILE`: el CI no tiene llavero ni sesión de usuario) en los
//! tres motores; el backend real se prueba a mano con `RAY_KEYCHAIN_REAL=1` (macOS/Linux/Windows).

use std::path::PathBuf;
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("ray_keychain_{name}"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    base
}

const PROG: &str = r#"import std/keychain;

// Un `Result<Option<string>, string>` a texto: "none", el secreto, o "err: …".
fn show(r: Result<Option<string>, string>) -> string {
    match (r) {
        Result.Ok(o) => match (o) {
            Option.Some(v) => v,
            Option.None => "none",
        },
        Result.Err(e) => "err: " + e,
    }
}

fn main() {
    let svc = "dev.raylang.test";
    print(show(keychain.get(svc, "alpha")));
    print(keychain.set(svc, "alpha", "s3cret").is_ok());
    print(show(keychain.get(svc, "alpha")));
    print(keychain.set(svc, "alpha", "changed").is_ok());
    print(show(keychain.get(svc, "alpha")));
    print(keychain.set(svc, "beta", "otro").is_ok());
    print(keychain.delete(svc, "alpha").unwrap_or(false));
    print(keychain.delete(svc, "alpha").unwrap_or(true));
    print(show(keychain.get(svc, "alpha")));
    print(show(keychain.get(svc, "beta")));
    print(keychain.delete(svc, "beta").unwrap_or(false));
    print(keychain.set("", "x", "y").is_err());
}
"#;

const WANT: &str = "none\ntrue\ns3cret\ntrue\nchanged\ntrue\ntrue\nfalse\nnone\notro\ntrue\ntrue\n";

/// ray-giftcard #566: el secreto protegido, SOLO contra el backend de archivo (ahí es un secreto
/// más). El llavero real exige una app firmada con grupo de llavero: no cabe en `PROG`, que
/// también corre contra el llavero de la máquina.
const PROTECTED_PROG: &str = r#"import std/keychain;

fn show(r: Result<Option<string>, string>) -> string {
    match (r) {
        Result.Ok(o) => match (o) {
            Option.Some(v) => v,
            Option.None => "none",
        },
        Result.Err(e) => "err: " + e,
    }
}

fn main() {
    let svc = "dev.raylang.test";
    print(keychain.set(svc, "gamma", "plain").is_ok());
    print(keychain.set_protected(svc, "gamma", "guarded").is_ok());
    print(show(keychain.get_protected(svc, "gamma", "Unlock the test secret")));
    print(show(keychain.get_protected(svc, "missing", "Unlock the test secret")));
    print(show(keychain.get_protected(svc, "gamma", " ")));
    print(keychain.delete(svc, "gamma").unwrap_or(false));
    print(show(keychain.get_protected(svc, "gamma", "Unlock the test secret")));
}
"#;

const PROTECTED_WANT: &str = "true\ntrue\nguarded\nnone\nerr: keychain: the reason must not be empty (the system shows it in its dialog)\ntrue\nnone\n";

fn run_engine(dir: &PathBuf, engine: &str, store: &PathBuf) -> String {
    let prog = dir.join("prog.ray");
    std::fs::write(&prog, PROG).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_raylang"))
        .arg(engine)
        .arg(&prog)
        .env("RAY_KEYCHAIN_FILE", store)
        .output()
        .unwrap();
    assert!(out.status.success(), "{engine}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn keychain_round_trip_on_the_file_backend_both_engines() {
    for engine in ["--vm", "--interp"] {
        let d = tmp(&engine[2..]);
        let store = d.join("store");
        assert_eq!(run_engine(&d, engine, &store), WANT, "{engine}");
        // el archivo existe y es 0600 en unix
        assert!(store.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&store).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}

#[test]
fn keychain_round_trip_natively() {
    if !Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        eprintln!("(sin rustc: se omite el nativo)");
        return;
    }
    let d = tmp("native");
    std::fs::write(d.join("prog.ray"), PROG).unwrap();
    let bin = d.join("prog_bin");
    let st = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()])
        .current_dir(&d)
        .output()
        .expect("build nativo");
    assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
    let out = Command::new(&bin).env("RAY_KEYCHAIN_FILE", d.join("store")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "nativo");
}

/// El llavero REAL de la máquina (Keychain / Secret Service / Credential Manager): solo a mano,
/// con `RAY_KEYCHAIN_REAL=1` (deja el llavero limpio: el programa borra lo que crea).
#[test]
fn keychain_round_trip_on_the_real_backend() {
    if std::env::var("RAY_KEYCHAIN_REAL").ok().as_deref() != Some("1") {
        eprintln!("(RAY_KEYCHAIN_REAL=1 para probar el llavero real)");
        return;
    }
    let d = tmp("real");
    let prog = d.join("prog.ray");
    std::fs::write(&prog, PROG).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_raylang")).arg("--vm").arg(&prog).env_remove("RAY_KEYCHAIN_FILE").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), WANT, "llavero real");
}

/// ray-giftcard #566: sin el backend de archivo, guardar un secreto protegido es `Err` con un
/// motivo: fuera de macOS e iOS no existe, y en macOS un programa sin grupo de llavero (como este,
/// lanzado con `ray run`) no puede. Y un fallo así no se lleva el secreto sin proteger que había
/// (con el llavero real, solo con `RAY_KEYCHAIN_REAL=1`).
#[test]
fn a_protected_secret_needs_a_signed_app_or_is_unsupported() {
    let d = tmp("protected");
    let prog = d.join("prog.ray");
    std::fs::write(
        &prog,
        "import std/keychain;\nfn main() {\n    match (keychain.set_protected(\"dev.raylang.test\", \"guarded\", \"x\")) {\n        Result.Ok(_) => print(\"stored\"),\n        Result.Err(e) => print(e),\n    }\n}\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_raylang")).arg("--vm").arg(&prog).env_remove("RAY_KEYCHAIN_FILE").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let said = String::from_utf8_lossy(&out.stdout);
    if cfg!(target_os = "macos") {
        assert!(said.starts_with("keychain: a protected secret needs an app signed with a keychain access group"), "{said}");
    } else {
        assert_eq!(said, "keychain: protected secrets are only available on macOS and iOS\n");
    }
}

/// ray-giftcard #566: `set_protected`/`get_protected` sobre el backend de archivo, en VM,
/// intérprete y nativo.
#[test]
fn protected_secrets_round_trip_on_the_file_backend_on_all_engines() {
    let d = tmp("protected_file");
    let prog = d.join("prog.ray");
    std::fs::write(&prog, PROTECTED_PROG).unwrap();
    for engine in ["--vm", "--interp"] {
        let store = d.join(format!("store{engine}"));
        let out = Command::new(env!("CARGO_BIN_EXE_raylang")).arg(engine).arg(&prog).env("RAY_KEYCHAIN_FILE", &store).output().unwrap();
        assert!(out.status.success(), "{engine}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), PROTECTED_WANT, "{engine}");
    }
    if !Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        return;
    }
    let bin = d.join("prog_bin");
    let st = Command::new(env!("CARGO_BIN_EXE_ray")).args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]).current_dir(&d).output().unwrap();
    assert!(st.status.success(), "build --native\n{}", String::from_utf8_lossy(&st.stderr));
    let out = Command::new(&bin).env("RAY_KEYCHAIN_FILE", d.join("store-native")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), PROTECTED_WANT, "nativo");
}
