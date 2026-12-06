//! Pruebas de metadatos y permisos (M115.3): `fs.stat` (lstat: SIN seguir symlinks) y
//! `fs.chmod`. No determinista (toca disco) → subproceso, en ambos motores. Se asevera lo
//! estable: kinds, el tamaño del symlink (la longitud del propio enlace), el roundtrip
//! chmod→mode; nunca tamaños de directorio ni mtimes (dependen de la plataforma).

use std::io::Write;
use std::process::Command;

fn run(name: &str, src: &str, vm: bool) -> (String, i32) {
    let mut path = std::env::temp_dir();
    path.push(format!("{name}.ray"));
    std::fs::File::create(&path).expect("crea").write_all(src.as_bytes()).expect("escribe");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_raylang"));
    if vm {
        cmd.arg("--vm");
    }
    let out = cmd.arg(&path).output().expect("lanza raylang");
    (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.code().unwrap_or(-1))
}

#[test]
#[cfg(unix)]
fn stat_detects_kinds_and_chmod_round_trips() {
    for vm in [false, true] {
        let base = std::env::temp_dir().join(format!("ray_stat_{}", if vm { "vm" } else { "in" }));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("mkdir");
        std::fs::write(base.join("f.txt"), b"hello").expect("archivo");
        std::os::unix::fs::symlink("f.txt", base.join("lnk")).expect("symlink");
        std::os::unix::fs::symlink("/", base.join("esc")).expect("symlink fuera");
        let root = base.to_string_lossy().into_owned();
        let src = format!(
            r#"
import std/fs;
fn kind_of(path: string) -> string {{
    match (fs.stat(path)) {{
        Result.Ok(st) => st.kind,
        Result.Err(e) => "err",
    }}
}}
fn main() -> int {{
    print(kind_of("{root}/f.txt"));
    print(kind_of("{root}"));
    print(kind_of("{root}/lnk"));
    print(kind_of("{root}/nope"));
    // el symlink reporta SU PROPIO tamaño (la longitud de "f.txt" = 5), no el del destino
    match (fs.stat("{root}/lnk")) {{
        Result.Ok(st) => print("lnk size=" + to_string(st.size)),
        Result.Err(e) => print("err"),
    }};
    // chmod 384 (= 0o600) y releer el modo por stat
    match (fs.chmod("{root}/f.txt", 384)) {{
        Result.Ok(_) => print("chmod ok"),
        Result.Err(e) => print("chmod err"),
    }};
    match (fs.stat("{root}/f.txt")) {{
        Result.Ok(st) => print("mode=" + to_string(st.mode)),
        Result.Err(e) => print("err"),
    }};
    match (fs.chmod("{root}/nope", 384)) {{
        Result.Ok(_) => print("MAL"),
        Result.Err(e) => print("chmod missing -> err"),
    }};
    // M265 (ray-sublime #97): real_path sigue el symlink; is_within_real detecta el que escapa.
    print(fs.real_path("{root}/lnk").unwrap_or("?") == fs.real_path("{root}/f.txt").unwrap_or("!"));
    print(fs.real_path("{root}/nope").is_err());
    print(fs.is_within_real("{root}/lnk", "{root}").unwrap_or(false));
    print(fs.is_within_real("{root}", "{root}").unwrap_or(false));
    print(fs.is_within_real("{root}/esc", "{root}").unwrap_or(true));
    print(fs.is_within_real("{root}/esc/etc", "{root}").unwrap_or(true));
    print(fs.is_within_real("{root}/nope", "{root}").is_err());
    0
}}
"#
        );
        let (out, code) = run("ray_stat", &src, vm);
        assert_eq!(
            out,
            "file\ndir\nsymlink\nerr\nlnk size=5\nchmod ok\nmode=384\nchmod missing -> err\ntrue\ntrue\ntrue\ntrue\nfalse\nfalse\ntrue\n",
            "stat/chmod (vm={vm}): {out}"
        );
        assert_eq!(code, 0);
    }
}

/// M216 (ray-sublime #26): `remove_all` borra recursivo, `temp_dir` es el temporal del sistema y
/// `make_temp_dir` crea un directorio nuevo y único; `Err` al borrar lo que no existe. Ambos motores.
#[test]
fn remove_all_and_temp_dirs_both_engines() {
    let src = "import std/fs;\nfn main() -> int {\n    print(fs.temp_dir().len() > 0);\n    let d = match (fs.make_temp_dir(\"ray_fs_m216_\")) { Result.Ok(p) => p, Result.Err(e) => { print(e); return 1; } };\n    let d2 = match (fs.make_temp_dir(\"ray_fs_m216_\")) { Result.Ok(p) => p, Result.Err(e) => { print(e); return 1; } };\n    print(d != d2);\n    print(d.starts_with(fs.temp_dir()));\n    let _ = fs.mkdir(d + \"/a/b\");\n    let _ = fs.write_file(d + \"/a/b/f.txt\", \"x\");\n    print(fs.is_dir(d + \"/a/b\"));\n    match (fs.remove_all(d)) { Result.Ok(_) => print(\"removed\"), Result.Err(e) => print(e) }\n    let _ = fs.remove_all(d2);\n    print(fs.exists(d));\n    match (fs.remove_all(d)) { Result.Ok(_) => print(\"bad\"), Result.Err(_) => print(\"err on missing\") }\n    0\n}\n";
    for vm in [false, true] {
        let (out, code) = run(if vm { "fs_m216_vm" } else { "fs_m216_interp" }, src, vm);
        assert_eq!(code, 0, "{out}");
        assert_eq!(out, "true\ntrue\ntrue\ntrue\nremoved\nfalse\nerr on missing\n", "vm={vm}\n{out}");
    }
}

/// ray-giftcard #556: `fs.temp_dir()` no termina en separador aunque `$TMPDIR` lo traiga (macOS e
/// iOS lo traen siempre). VM, intérprete y binario nativo.
#[test]
#[cfg(unix)]
fn temp_dir_has_no_trailing_separator() {
    let base = std::env::temp_dir().join(format!("ray_fs_temp_dir_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let tmp = base.join("some tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    // `make_temp_dir` construye sobre la misma forma: lo que devuelve empieza por `temp_dir()`.
    std::fs::write(
        base.join("prog.ray"),
        "import std/fs;\nfn main() {\n    print(fs.temp_dir());\n    match (fs.make_temp_dir(\"probe\")) {\n        Result.Ok(d) => print(d.starts_with(fs.temp_dir() + \"/probe\")),\n        Result.Err(e) => print(e),\n    }\n}\n",
    )
    .unwrap();
    let want = format!("{}\ntrue\n", tmp.to_string_lossy());
    // Con separadores de más por en medio y al final.
    let with_slash = format!("{}//some tmp/", base.to_string_lossy());
    for engine in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(engine).current_dir(&base).env("TMPDIR", &with_slash).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{engine:?}\n{}", String::from_utf8_lossy(&out.stderr));
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join("prog_bin");
        let st = Command::new(env!("CARGO_BIN_EXE_ray")).args(["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]).current_dir(&base).output().expect("build nativo");
        assert!(st.status.success(), "build --native ok\n{}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).current_dir(&base).env("TMPDIR", &with_slash).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "nativo ≡ VM");
    }
    let _ = std::fs::remove_dir_all(&base);
}
