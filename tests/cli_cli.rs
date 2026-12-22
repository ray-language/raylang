//! Pruebas del CLI de subcomandos (M39a) sobre el binario: `new`, `run`, `build`, `test`,
//! `help`, `version`, y la compatibilidad con la interfaz legada por flags.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_raylang");

/// Ejecuta el binario con `args` y `cwd`, devuelve (stdout, stderr, código).
fn ray(cwd: &std::path::Path, args: &[&str]) -> (String, String, i32) {
    let out = Command::new(BIN).args(args).current_dir(cwd).output().expect("lanza el binary");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

/// Un directorio temporal único por prueba (evita choques entre tests paralelos).
fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("ray_cli_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("crea el dir temporal");
    d
}

#[test]
fn new_creates_the_skeleton_and_run_executes_it() {
    let base = tmp("new");
    // `ray new proj` crea ray.toml + src/main.ray + .gitignore.
    let (out, _err, code) = ray(&base, &["new", "proj"]);
    assert_eq!(code, 0, "new must salir 0\n{out}");
    let proj = base.join("proj");
    assert!(proj.join("ray.toml").is_file(), "falta ray.toml");
    assert!(proj.join("src/main.ray").is_file(), "falta src/main.ray");
    assert!(proj.join(".gitignore").is_file(), "falta .gitignore");
    let manifest = std::fs::read_to_string(proj.join("ray.toml")).unwrap();
    assert!(manifest.contains("name = \"proj\""), "el manifest nombra el project\n{manifest}");

    // `ray run` sin archivo usa src/main.ray (convención de proyecto).
    let (out, _err, code) = ray(&proj, &["run"]);
    assert!(out.contains("hello from proj"), "run ejecuta el hello-mundo\n{out}");
    assert_eq!(code, 0);
}

#[test]
fn new_fails_if_the_target_exists() {
    let base = tmp("new_dup");
    assert_eq!(ray(&base, &["new", "dup"]).2, 0);
    let (_o, err, code) = ray(&base, &["new", "dup"]);
    assert_ne!(code, 0, "no must sobrescribir un directory existente");
    assert!(err.contains("already exists"), "{err}");
}

#[test]
fn new_with_frontend_writes_the_vite_contract() {
    // M263: `ray new app --frontend react-ts` — el proyecto nace con la sección [frontend], un
    // main.ray que abre `app://index.html` y las instrucciones (sin correr npm) en stdout.
    let base = tmp("new_frontend");
    let (out, err, code) = ray(&base, &["new", "app", "--frontend", "react-ts"]);
    assert_eq!(code, 0, "new --frontend must salir 0\n{out}\n{err}");
    let proj = base.join("app");
    let manifest = std::fs::read_to_string(proj.join("ray.toml")).unwrap();
    assert!(manifest.contains("[frontend]"), "{manifest}");
    assert!(manifest.contains("dist = \"frontend/dist\""), "{manifest}");
    assert!(manifest.contains("--strictPort --port 5173"), "puerto fijo para que `url` sea cierta\n{manifest}");
    let main = std::fs::read_to_string(proj.join("src/main.ray")).unwrap();
    assert!(main.contains("\"app://index.html\""), "{main}");
    assert!(main.contains("mount_embed_at(\"\", \"frontend/dist\")"), "{main}");
    let gitignore = std::fs::read_to_string(proj.join(".gitignore")).unwrap();
    assert!(gitignore.contains("frontend/node_modules/") && gitignore.contains("frontend/dist/"), "{gitignore}");
    assert!(out.contains("npm create vite@latest frontend -- --template react-ts"), "{out}");
    assert!(out.contains("npm --prefix frontend install"), "{out}");
    // El main generado compila tal cual (sin frontend todavía).
    let (out, err, code) = ray(&proj, &["build"]);
    assert_eq!(code, 0, "el main generado compila\n{out}\n{err}");
    // `--frontend` exige la plantilla.
    let (_o, err, code) = ray(&base, &["new", "other", "--frontend"]);
    assert_eq!(code, 64, "{err}");
    assert!(err.contains("Vite template"), "{err}");
}

#[test]
fn run_passes_the_program_args() {
    let base = tmp("run_args");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int { print(args().len()); 0 }\n",
    )
    .unwrap();
    // Los argumentos tras el archivo llegan a `args()`.
    let (out, _err, _code) = ray(&base, &["run", "prog.ray", "one", "dos", "tres"]);
    assert!(out.contains("3"), "args() ve los 3 argumentos\n{out}");
    // M188: `--` separa los argumentos del programa (convención de cargo/npm/go); antes se tomaba
    // por un módulo ("could not read module '--'"). Solo se consume el primero.
    let (out, _err, code) = ray(&base, &["run", "prog.ray", "--", "a", "b"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("2"), "tras `--` llegan 2 argumentos\n{out}");
    let (out, _err, code) = ray(&base, &["run", "prog.ray", "--", "--", "x"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("2"), "el segundo `--` es del programa\n{out}");
}

#[test]
fn build_compiles_ok_and_reports_errors() {
    let base = tmp("build");
    // Programa válido: build sale 0.
    std::fs::write(base.join("ok.ray"), "fn main() -> int { 1 + 2 }\n").unwrap();
    let (out, _err, code) = ray(&base, &["build", "ok.ray"]);
    assert_eq!(code, 0, "build de un program válido sale 0\n{out}");
    assert!(out.contains("compiles"), "{out}");
    // build NO ejecuta: un programa que devolvería 42 igual sale 0 (solo compiló).
    std::fs::write(base.join("cuarenta.ray"), "fn main() -> int { 42 }\n").unwrap();
    assert_eq!(ray(&base, &["build", "cuarenta.ray"]).2, 0, "build no runs el program");
    // Programa con error de tipos: build sale 65 y no dice 'compila'.
    std::fs::write(base.join("mal.ray"), "fn main() -> int { 1 + true }\n").unwrap();
    let (_o, err, code) = ray(&base, &["build", "mal.ray"]);
    assert_eq!(code, 65, "build de un program con error sale 65\n{err}");
    assert!(err.contains("type error"), "{err}");
}

#[test]
fn build_native_produces_a_binary_that_runs_like_the_vm() {
    // `ray build --native` (P2.b): transpila a Rust, compila con `rustc -O` y produce un binario nativo
    // cuya salida coincide con la VM. Requiere `rustc` en el PATH; si no está, se salta (no es un fallo).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native: rustc no disponible");
        return;
    }
    let base = tmp("build_native");
    std::fs::write(
        base.join("prog.ray"),
        "fn fib(n: int) -> int { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }\n\
         fn main() -> int { print(fib(10)); 0 }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native sale 0\nstdout={out}\nstderr={err}");
    assert!(out.contains("native binary"), "reporta el binario\n{out}");
    assert!(bin.is_file(), "el binario nativo existe");
    // El binario nativo produce la MISMA salida que la VM.
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "nativo ≡ VM");
    assert_eq!(native_out.trim(), "55", "fib(10) = 55");
}

/// **Guardia de los huecos de superficie del backend nativo.** `NATIVE_TRACKED_BUILTINS`
/// (src/transpile/tests.rs) es un CHECKLIST de decisiones: comprueba que ningún builtin quede sin
/// clasificar, pero NO que exista un brazo en `emit_call`/`type_of` — por eso `__reverse`/`__pop`/
/// `__position` figuraron como soportados sin estarlo, y `math.atan2`/`float_bits`/`float_from_bits`
/// y `fs.append_file` cayeron en el mismo hueco (el corpus de ejemplos tampoco los cubría). Este test
/// es la PRUEBA: un programa que los usa todos, compilado a nativo y comparado con la VM.
#[test]
fn build_native_covers_the_array_math_and_fs_surface() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native surface: rustc no disponible");
        return;
    }
    let base = tmp("build_native_surface");
    let log = base.join("append.txt");
    let log_lit = log.to_str().unwrap().replace('\\', "\\\\");
    let src = format!(
        "import std/math;\n\
         import std/fs;\n\
         fn main() -> int {{\n\
         \x20   let a: [int] = [3, 1, 2];\n\
         \x20   print(a.reverse()[0]);\n\
         \x20   match (a.position(2)) {{ Option.Some(i) => print(i), Option.None => print(-1) }}\n\
         \x20   var b: [int] = [7, 8];\n\
         \x20   match (b.pop()) {{ Option.Some(v) => print(v), Option.None => print(-1) }}\n\
         \x20   print(b.len());\n\
         \x20   print(math.atan2(1.0, 1.0));\n\
         \x20   print(math.float_bits(1.0));\n\
         \x20   print(math.float_from_bits(4607182418800017408));\n\
         \x20   var c: [int] = [5, 6];\n\
         \x20   c.insert_at(1, 7);\n\
         \x20   print(c.remove_at(0));\n\
         \x20   print(c.len());\n\
         \x20   print(math.format_float(1.5e20, \"shortest\", 0));\n\
         \x20   fs.write_file(\"{log}\", \"a\");\n\
         \x20   match (fs.append_file(\"{log}\", \"bc\")) {{ Result.Ok(n) => print(n), Result.Err(e) => print(e) }}\n\
         \x20   match (fs.read_file(\"{log}\")) {{ Result.Ok(t) => print(t), Result.Err(e) => print(e) }}\n\
         \x20   0\n\
         }}\n",
        log = log_lit
    );
    std::fs::write(base.join("surface.ray"), src).unwrap();

    // La VM primero (deja el archivo escrito); luego el nativo lo reescribe desde cero (write_file
    // trunca), así que ambas salidas son comparables.
    let (vm_out, vm_err, vm_code) = ray(&base, &["run", "surface.ray"]);
    assert_eq!(vm_code, 0, "la VM corre el programa\n{vm_err}");

    let bin = base.join(format!("surface_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "surface.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    assert_eq!(native_out, vm_out, "nativo ≡ VM en reverse/position/pop/insert_at/remove_at/format_float/atan2/float_bits/append_file");
    assert!(vm_out.contains("\n5\n2\n1.5e+20\n"), "insert_at/remove_at/format_float\n{vm_out}");
    // Y el resultado es el esperado (no dos motores coincidiendo en el mismo error).
    assert!(vm_out.contains("\n2\n"), "append_file devuelve el nº de caracteres escritos\n{vm_out}");
    assert!(vm_out.trim_end().ends_with("abc"), "el append concatena\n{vm_out}");
}

/// M278 (raystream [18]/[19]): `fs.read_bytes(h, max)` sobre un fichero regular reserva UNA vez y
/// exacta (`min(max, restante)`) en vez de `Vec` doblado + copia. Este test fija el contrato que esa
/// vía debe conservar, en nativo ≡ VM: trozos exactos de `max`, cola corta, `max` mayor que lo que
/// queda, EOF → `None`, y seek + relectura (la posición cuenta el búfer del `BufReader`).
#[test]
fn build_native_read_bytes_chunks_match_the_vm() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native read_bytes: rustc no disponible");
        return;
    }
    let base = tmp("build_native_read_bytes");
    let data = base.join("data.bin");
    let data_lit = data.to_str().unwrap().replace('\\', "\\\\");
    let src = format!(
        "import std/fs;\n\
         fn main() -> int {{\n\
         \x20   var seed: [int] = [];\n\
         \x20   var k: int = 0;\n\
         \x20   while (k < 700000) {{ seed.push((k * 7 + 3) % 256); k = k + 1; }}\n\
         \x20   let _ = fs.write_file_bytes(\"{data}\", bytes_of(seed));\n\
         \x20   match (fs.open(\"{data}\", \"r\")) {{\n\
         \x20       Result.Err(e) => {{ eprint(e); 1 }},\n\
         \x20       Result.Ok(h) => {{\n\
         \x20           var sizes: string = \"\";\n\
         \x20           var sum: int = 0;\n\
         \x20           var go: bool = true;\n\
         \x20           while (go) {{\n\
         \x20               match (fs.read_bytes(h, 262144)) {{\n\
         \x20                   Result.Err(e) => {{ eprint(e); go = false; }},\n\
         \x20                   Result.Ok(o) => match (o) {{\n\
         \x20                       Option.None => {{ sizes = sizes + \"EOF\"; go = false; }},\n\
         \x20                       Option.Some(b) => {{\n\
         \x20                           sizes = sizes + to_string(b.len()) + \",\";\n\
         \x20                           var i: int = 0;\n\
         \x20                           while (i < b.len()) {{ sum = (sum * 31 + b[i]) % 1000000007; i = i + 1; }}\n\
         \x20                       }},\n\
         \x20                   }},\n\
         \x20               }}\n\
         \x20           }}\n\
         \x20           print(sizes);\n\
         \x20           print(sum);\n\
         \x20           let _ = fs.seek(h, 699990);\n\
         \x20           match (fs.read_bytes(h, 1000000)) {{\n\
         \x20               Result.Ok(o) => match (o) {{ Option.Some(b) => print(\"tail=\" + to_string(b.len())), Option.None => print(\"tail=none\") }},\n\
         \x20               Result.Err(e) => eprint(e),\n\
         \x20           }}\n\
         \x20           match (fs.read_bytes(h, 5)) {{\n\
         \x20               Result.Ok(o) => match (o) {{ Option.Some(b) => print(\"after=\" + to_string(b.len())), Option.None => print(\"after=none\") }},\n\
         \x20               Result.Err(e) => eprint(e),\n\
         \x20           }}\n\
         \x20           close(h);\n\
         \x20           0\n\
         \x20       }},\n\
         \x20   }}\n\
         }}\n",
        data = data_lit
    );
    std::fs::write(base.join("chunks.ray"), src).unwrap();
    let (vm_out, vm_err, vm_code) = ray(&base, &["run", "chunks.ray"]);
    assert_eq!(vm_code, 0, "la VM corre el programa\n{vm_err}");
    assert_eq!(vm_out, "262144,262144,175712,EOF\n875226913\ntail=10\nafter=none\n", "contrato de read_bytes en la VM");
    let bin = base.join(format!("chunks_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "chunks.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    assert_eq!(native_out, vm_out, "nativo ≡ VM en read_bytes por trozos");
}

/// M287 (ray-sublime §102): patrones de enum de usuario ANIDADOS (dentro de `Option`, `Result`, de
/// otro enum y de un enum genérico) y guardas `if` con bindings: compilaban en la VM y el
/// intérprete y no en nativo (E0308: `Rc<E>` no se destructura en un patrón de Rust; las guardas
/// eran «not supported»). Nativo ≡ VM sobre 17 casos.
#[test]
fn build_native_nested_patterns_and_guards_match_the_vm() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native patrones anidados: rustc no disponible");
        return;
    }
    let base = tmp("build_native_nested_patterns");
    std::fs::write(base.join("deep.ray"), DEEP_PATTERNS_RAY).unwrap();
    let (vm_out, vm_err, vm_code) = ray(&base, &["run", "deep.ray"]);
    assert_eq!(vm_code, 0, "la VM corre el programa\n{vm_err}");
    assert_eq!(vm_out, DEEP_PATTERNS_EXPECTED, "salida esperada en la VM");
    let bin = base.join(format!("deep_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "deep.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(String::from_utf8_lossy(&native.stdout), vm_out, "nativo ≡ VM en patrones anidados y guardas");
}

const DEEP_PATTERNS_RAY: &str = r#"enum Inner {
    Leaf(int),
    Pair(int, string),
    Nil,
}

enum Outer {
    Wrap(Inner),
    Both(Inner, Inner),
    Tag(string),
}

enum Box<T> {
    Full(T),
    Empty,
}

fn describe(o: Option<Outer>) -> string {
    match (o) {
        Option.Some(Outer.Wrap(Inner.Leaf(v))) if v > 5 => "big leaf ${v}",
        Option.Some(Outer.Wrap(Inner.Leaf(v))) => "leaf ${v}",
        Option.Some(Outer.Wrap(Inner.Pair(n, s))) => "pair ${n} ${s}",
        Option.Some(Outer.Both(Inner.Leaf(a), Inner.Leaf(b))) if a == b => "twins ${a}",
        Option.Some(Outer.Both(Inner.Leaf(a), _)) => "left ${a}",
        Option.Some(Outer.Both(_, Inner.Nil)) => "right nil",
        Option.Some(Outer.Tag(t)) if t.len() > 3 => "long tag ${t}",
        Option.Some(_) => "other",
        Option.None => "none",
    }
}

fn res(r: Result<Box<Outer>, string>) -> string {
    match (r) {
        Result.Ok(Box.Full(Outer.Wrap(Inner.Leaf(v)))) => "ok leaf ${v}",
        Result.Ok(Box.Full(Outer.Tag(t))) => "ok tag ${t}",
        Result.Ok(Box.Full(_)) => "ok other",
        Result.Ok(Box.Empty) => "ok empty",
        Result.Err(e) if e == "boom" => "kaboom",
        Result.Err(e) => "err ${e}",
        Result.Ok(_) => "ok ?",
    }
}

fn main() -> int {
    print(describe(Option.Some(Outer.Wrap(Inner.Leaf(9)))));
    print(describe(Option.Some(Outer.Wrap(Inner.Leaf(2)))));
    print(describe(Option.Some(Outer.Wrap(Inner.Pair(3, "x")))));
    print(describe(Option.Some(Outer.Both(Inner.Leaf(4), Inner.Leaf(4)))));
    print(describe(Option.Some(Outer.Both(Inner.Leaf(4), Inner.Leaf(5)))));
    print(describe(Option.Some(Outer.Both(Inner.Nil, Inner.Nil))));
    print(describe(Option.Some(Outer.Both(Inner.Pair(1, "a"), Inner.Leaf(1)))));
    print(describe(Option.Some(Outer.Tag("longer"))));
    print(describe(Option.Some(Outer.Tag("ab"))));
    print(describe(Option.Some(Outer.Wrap(Inner.Nil))));
    print(describe(Option.None));
    print(res(Result.Ok(Box.Full(Outer.Wrap(Inner.Leaf(7))))));
    print(res(Result.Ok(Box.Full(Outer.Tag("t")))));
    print(res(Result.Ok(Box.Full(Outer.Wrap(Inner.Nil)))));
    print(res(Result.Ok(Box.Empty)));
    print(res(Result.Err("boom")));
    print(res(Result.Err("other")));
    0
}
"#;

const DEEP_PATTERNS_EXPECTED: &str = "big leaf 9\nleaf 2\npair 3 x\ntwins 4\nleft 4\nright nil\nother\nlong tag longer\nother\nother\nnone\nok leaf 7\nok tag t\nok other\nok empty\nkaboom\nerr other\n";

#[test]
fn build_native_of_a_multi_module_project_is_a_single_binary() {
    // `ray build --native` sobre un main que importa OTRO módulo con tipos propios: el loader aplana
    // todo en un Program, el transpilador mangla los tipos namespacados (`geo::Punto` → `geo_CC_Punto`)
    // y sale UN solo binario nativo cuya salida coincide con la VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native multi-módulo: rustc no disponible");
        return;
    }
    let base = tmp("build_native_multi");
    std::fs::write(
        base.join("geo.ray"),
        "pub struct Punto { x: int, y: int }\n\
         pub fn suma(p: Punto) -> int { p.x + p.y }\n",
    )
    .unwrap();
    std::fs::write(
        base.join("main.ray"),
        "import geo;\n\
         fn main() -> int { let p = geo.Punto { x: 3, y: 4 }; print(geo.suma(p)); print(p); 0 }\n",
    )
    .unwrap();
    let bin = base.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "main.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native multi-módulo sale 0\nstdout={out}\nstderr={err}");
    assert!(bin.is_file(), "un solo binario nativo");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "main.ray"]);
    assert_eq!(native_out, vm_out, "nativo ≡ VM (multi-módulo)");
    // suma(3,4)=7; el render default de `print` sobre un struct namespacado usa el nombre COMPLETO (geo::Punto).
    assert_eq!(native_out, "7\ngeo::Punto { x: 3, y: 4 }\n", "salida esperada");
}

#[test]
fn build_native_env_and_args_match_the_vm() {
    // `ray build --native` de un programa que lee una variable de entorno (env) y los argumentos de
    // línea de comandos (args): el binario nativo, con el MISMO entorno/args, produce la salida de la VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native env/args: rustc no disponible");
        return;
    }
    let base = tmp("build_native_env");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int {\n\
           match (env(\"RAY_IT_VAR\")) { Option.Some(v) => print(\"env: \" + v), Option.None => print(\"env: none\") }\n\
           let a = args();\n\
           print(\"argc: \" + to_string(a.len()));\n\
           if (a.len() > 0) { print(\"arg0: \" + a[0]); } else { print(\"arg0: -\"); }\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native env/args ok\n{err}");

    // Nativo: mismo env + args posicionales.
    let native = Command::new(&bin)
        .env("RAY_IT_VAR", "hola")
        .args(["uno", "dos"])
        .output()
        .expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    // VM: `ray run prog.ray uno dos` con el mismo env (los args tras el archivo van a args()).
    let vm = Command::new(BIN)
        .args(["run", "prog.ray", "uno", "dos"])
        .env("RAY_IT_VAR", "hola")
        .current_dir(&base)
        .output()
        .expect("corre la VM");
    let vm_out = String::from_utf8_lossy(&vm.stdout).into_owned();
    assert_eq!(native_out, vm_out, "nativo ≡ VM (env + args)");
    assert_eq!(native_out, "env: hola\nargc: 2\narg0: uno\n", "salida esperada");
}

#[test]
fn build_native_csp_concurrency_matches_the_vm() {
    // `ray build --native` de un pipeline CSP (spawn + canales): el binario nativo usa hilos de SO reales
    // y, por el orden FIFO de los canales, produce la MISMA salida (determinista-por-diseño) que la VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native concurrencia: rustc no disponible");
        return;
    }
    let base = tmp("build_native_conc");
    // productor → cuadrador → main (pipeline con canal acotado, como examples/concurrency/concurrencia.ray).
    std::fs::write(
        base.join("prog.ray"),
        "fn gen(out: Channel<int>, n: int) { var i = 1; while (i <= n) { send(out, i); i = i + 1; } close(out); }\n\
         fn sq(inp: Channel<int>, out: Channel<int>) { var go = true; while (go) { match (recv(inp)) { Option.Some(v) => send(out, v * v), Option.None => { close(out); go = false; } } } }\n\
         fn main() -> int {\n\
           let a: Channel<int> = Channel.bounded(2);\n\
           let b: Channel<int> = Channel.new();\n\
           spawn(fn() { gen(a, 5); });\n\
           spawn(fn() { sq(a, b); });\n\
           var total = 0; var go = true;\n\
           while (go) { match (recv(b)) { Option.Some(v) => { print(v); total = total + v; }, Option.None => { go = false; } } }\n\
           print(total);\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native concurrencia ok\n{err}");

    let expected = "1\n4\n9\n16\n25\n55\n";
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM da el pipeline");
    // El binario nativo, 5 veces, siempre igual (determinista-por-diseño pese a los hilos reales).
    for _ in 0..5 {
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
        assert_eq!(native_out, expected, "nativo ≡ VM (estable)");
    }
}

#[test]
fn build_native_canal_rendezvous_no_se_deadlockea() {
    // H2: un canal de capacidad 0 (`Channel.bounded(0)`, rendezvous síncrono) se DEADLOCKEABA en el
    // binario nativo — `send` esperaba mientras `q.len() >= cap` (con cap=0, siempre) y nadie entregaba
    // al receptor, así que ambos hilos dormían para siempre, donde la VM entrega directo (M12.2). Ahora el
    // runtime de canales embebido hace el handshake síncrono. Oráculo: nativo ≡ VM, con watchdog implícito
    // (si volviera el deadlock, el binario colgaría y `output()` no retornaría → el test se colgaría, que es
    // señal clara en CI). Salida `10\n20\n30\n` y exit = total (60), como la VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native rendezvous: rustc no disponible");
        return;
    }
    let base = tmp("build_native_rendezvous");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int {\n\
           let ch: Channel<int> = Channel.bounded(0);\n\
           spawn(fn() { send(ch, 10); send(ch, 20); send(ch, 30); close(ch); });\n\
           var total = 0; var follow = true;\n\
           while (follow) {\n\
             match (recv(ch)) {\n\
               Option.Some(v) => { print(v); total = total + v; },\n\
               Option.None => { follow = false; },\n\
             }\n\
           }\n\
           total\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("rdv_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native rendezvous ok\n{err}");
    let expected = "10\n20\n30\n";
    let (vm_out, _e, vm_code) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM da el rendezvous");
    assert_eq!(vm_code, 60, "VM exit = total");
    // 5 veces: determinista pese a los hilos reales (el rendezvous serializa). Si hubiera deadlock, colgaría.
    for _ in 0..5 {
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(String::from_utf8_lossy(&native.stdout), expected, "rendezvous nativo ≡ VM");
        assert_eq!(native.status.code(), Some(60), "exit nativo = total");
    }
}

#[test]
fn build_native_runtime_errors_exit_70_like_the_vm() {
    // H6: la VM aborta los errores de ejecución con `runtime error at L:C: <msg>` y EXIT 70; el nativo
    // hacía wrapping silencioso en overflow y panics de Rust (texto distinto, exit 101). Ahora: aritmética
    // de int CHECKED (helpers __ray_add/sub/mul/div/mod/neg), panic/assert/assert_eq con los mensajes del
    // prelude, todo por `__ray_rt_err` → `runtime error: <msg>` (sin posición: el nativo no lleva el AST)
    // y exit 70. Para cada caso: MISMO exit code que la VM y el mensaje contenido en ambos stderr.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native exit-70: rustc no disponible");
        return;
    }
    let base = tmp("build_native_exit70");
    // (programa, fragmento de mensaje esperado). `input()`-opacidad: valores vía args no hace falta —
    // el checker no const-evalúa, así que el overflow con literales llega al runtime.
    let cases: &[(&str, &str, &str)] = &[
        ("divzero", "fn main() -> int { let a = 10; let b = 0; a / b }", "integer division by zero"),
        ("modzero", "fn main() -> int { let a = 10; let b = 0; a % b }", "modulo by zero"),
        (
            "overflow",
            "fn main() -> int { var x = 9223372036854775807; x = x + 1; 0 }",
            "arithmetic overflow on int",
        ),
        ("panic", "fn main() -> int { panic(\"boom custom\"); 0 }", "boom custom"),
        ("assert", "fn main() -> int { assert(1 == 2); 0 }", "assertion failed"),
        (
            "asserteq",
            "fn main() -> int { assert_eq(3, 4); 0 }",
            "assert_eq failed: 3 != 4",
        ),
    ];
    for (nombre, prog, msg) in cases {
        let src = format!("{nombre}.ray");
        std::fs::write(base.join(&src), prog).unwrap();
        let bin = base.join(format!("{nombre}_bin{}", std::env::consts::EXE_SUFFIX));
        let (_o, err, code) = ray(&base, &["build", &src, "--native", "-o", bin.to_str().unwrap()]);
        assert_eq!(code, 0, "build --native {nombre} ok\n{err}");
        let (_vo, vm_err, vm_code) = ray(&base, &["run", &src]);
        assert_eq!(vm_code, 70, "la VM sale 70 en {nombre}\n{vm_err}");
        assert!(vm_err.contains(msg), "la VM da el mensaje en {nombre}\n{vm_err}");
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        let native_err = String::from_utf8_lossy(&native.stderr).into_owned();
        assert_eq!(native.status.code(), Some(70), "el nativo sale 70 en {nombre} (= VM)\n{native_err}");
        assert!(
            native_err.contains(msg),
            "el nativo da el mensaje de la VM en {nombre}\n{native_err}"
        );
    }
    // La cola de panics de RUST (índice fuera de rango, etc.) también sale 70 (catch_unwind en main);
    // ahí la paridad es de EXIT CODE, no de texto (el mensaje sigue siendo el de Rust).
    std::fs::write(base.join("oob.ray"), "fn main() -> int { let a = [1, 2]; a[5] }").unwrap();
    let bin = base.join(format!("oob_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "oob.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native oob ok\n{err}");
    let (_vo, _ve, vm_code) = ray(&base, &["run", "oob.ray"]);
    assert_eq!(vm_code, 70, "la VM sale 70 en oob");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(native.status.code(), Some(70), "el índice fuera de rango también sale 70");
}

#[test]
fn build_native_fast_wraps_overflow_but_checks_div_zero() {
    // H6, opt-out `--fast`: la aritmética de int vuelve a ser ENVOLVENTE (wrapping — renuncia
    // deliberada a la paridad de overflow, para el último tramo de rendimiento), pero div/mod por
    // cero SIGUEN siendo runtime error + exit 70 (Rust los chequea igual: gratis).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native --fast: rustc no disponible");
        return;
    }
    let base = tmp("build_native_fast");
    std::fs::write(
        base.join("ovf.ray"),
        "fn main() -> int { var x = 9223372036854775807; x = x + 1; print(x); 0 }",
    )
    .unwrap();
    let bin = base.join(format!("ovf_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) =
        ray(&base, &["build", "ovf.ray", "--native", "--fast", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native --fast ok\n{err}");
    let native = Command::new(&bin).output().expect("corre el binario --fast");
    assert_eq!(native.status.code(), Some(0), "con --fast el overflow envuelve, no aborta");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        "-9223372036854775808\n",
        "wrapping de i64::MAX + 1"
    );
    std::fs::write(base.join("dz.ray"), "fn main() -> int { let a = 1; let b = 0; a / b }").unwrap();
    let bin = base.join(format!("dz_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) =
        ray(&base, &["build", "dz.ray", "--native", "--fast", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native --fast div-cero ok\n{err}");
    let native = Command::new(&bin).output().expect("corre el binario --fast");
    assert_eq!(native.status.code(), Some(70), "div por cero sigue abortando con 70 bajo --fast");
    assert!(
        String::from_utf8_lossy(&native.stderr).contains("integer division by zero"),
        "y con el texto de la VM"
    );
}

#[test]
fn build_native_try_join_in_scope_counts_as_handled() {
    // M97.1 (paridad con la VM): un fallo observado con try_join dentro de un scope cuenta como
    // MANEJADO — el cierre del scope no cancela hermanas ni re-lanza. En el runtime nativo lo
    // implementa `wait_observed` (marca la Task) + `failed()` que salta las observadas.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native try_join en scope: rustc no disponible");
        return;
    }
    let base = tmp("build_native_tryjoin_scope");
    std::fs::write(
        base.join("tj.ray"),
        "fn main() -> int {\n\
             let r = scope(fn() -> int {\n\
                 let bad = spawn(fn() -> int { panic(\"boom\"); 0 });\n\
                 let good = spawn(fn() -> int { 42 });\n\
                 match (try_join(bad)) {\n\
                     Result.Ok(v) => print(\"bad ok: \" + to_string(v)),\n\
                     Result.Err(msg) => print(\"bad manejado: \" + msg),\n\
                 }\n\
                 print(\"good: \" + to_string(join(good)));\n\
                 7\n\
             });\n\
             print(\"scope devolvio: \" + to_string(r));\n\
             0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("tj_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "tj.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native try_join-en-scope ok\n{err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(native.status.code(), Some(0), "el scope nativo NO re-lanza el fallo observado");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        "bad manejado: boom\ngood: 42\nscope devolvio: 7\n",
        "nativo ≡ VM (misma semántica observado=manejado)"
    );
}

#[test]
fn build_native_double_join_is_error_and_churn_doesnt_explode() {
    // M98.1 (paridad): una tarea es de un solo consumidor — doble join → mismo error que la VM.
    // M98.2: churn secuencial de 20k spawn+join — antes la trampa de paridad del pool shardeado
    // (M96e) creaba un hilo del SO por spawn → EAGAIN y crash; ahora el spawner sondea todos los
    // shards antes de crear un hilo.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native doble join/churn: rustc no disponible");
        return;
    }
    let base = tmp("build_native_m98");
    std::fs::write(
        base.join("doble.ray"),
        "fn main() -> int {\n\
             let t = spawn(fn() -> int { 42 });\n\
             print(join(t));\n\
             print(join(t));\n\
             0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("doble_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "doble.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native doble join ok\n{err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(native.status.code(), Some(70), "doble join aborta con 70 como la VM");
    assert!(
        String::from_utf8_lossy(&native.stderr).contains("task already consumed"),
        "y con el mensaje de la VM"
    );

    std::fs::write(
        base.join("churn.ray"),
        "fn main() -> int {\n\
             var acc = 0;\n\
             var i = 0;\n\
             while (i < 20000) {\n\
                 let v = i;\n\
                 let t = spawn(fn() -> int { v * 2 });\n\
                 acc = acc + join(t);\n\
                 i = i + 1;\n\
             }\n\
             print(acc);\n\
             0\n\
         }\n",
    )
    .unwrap();
    let bin2 = base.join("churn_bin");
    let (_o2, err2, code2) = ray(&base, &["build", "churn.ray", "--native", "-o", bin2.to_str().unwrap()]);
    assert_eq!(code2, 0, "build --native churn ok\n{err2}");
    let churn = Command::new(&bin2).output().expect("corre el churn nativo");
    assert_eq!(churn.status.code(), Some(0), "20k spawn+join secuenciales terminan (antes: EAGAIN)");
    assert_eq!(String::from_utf8_lossy(&churn.stdout).trim(), "399980000", "2 * (0+…+19999)");
}

#[test]
fn build_native_heap_values_and_functions_cross_threads() {
    // H21-N5: (a) structs/enums/Map/arrays cruzan canales/Tasks/capturas de spawn por DEEP COPY
    // (repr __RaySend, semántica de heap aislado M38); (b) un param de tipo fn que cruza un spawn
    // se emite como genérico Send de Rust (marcado por punto fijo) → una función NOMBRADA o un
    // closure con capturas enviables sirven de handler a través de la cadena de llamadas (el patrón
    // webserver: serve → loop → handle → spawn por conexión). Antes: E0277 de rustc o stub.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native heap cruza hilos: rustc no disponible");
        return;
    }
    let base = tmp("build_native_send_heap");
    std::fs::write(
        base.join("prog.ray"),
        "struct Punto { x: int, etiqueta: string, tags: [string] }\n\
         enum Forma { Circulo(float), Caja(Punto) }\n\
         struct Msg { texto: string }\n\
         fn procesa(m: Msg) -> string { \"eco: \" + m.texto }\n\
         fn corre(handler: fn(Msg) -> string) -> string {\n\
           // el param fn CRUZA el spawn → genérico Send (N5c)\n\
           let t = spawn(fn() -> string { handler(Msg { texto: \"hola\" }) });\n\
           join(t)\n\
         }\n\
         fn indirecto(h: fn(Msg) -> string) -> string { corre(h) }\n\
         fn main() -> int {\n\
           let ch: Channel<Punto> = Channel.new();\n\
           let p = Punto { x: 7, etiqueta: \"hola\", tags: [\"a\", \"b\"] };\n\
           spawn(fn() { send(ch, Punto { x: 1, etiqueta: \"desde la tarea\", tags: [\"t\"] }); });\n\
           match (recv(ch)) {\n\
             Option.Some(q) => print(q.etiqueta + \" x=\" + to_string(q.x)),\n\
             Option.None => print(\"nada\"),\n\
           }\n\
           let t = spawn(fn() -> Forma { Forma.Caja(Punto { x: 9, etiqueta: \"caja\", tags: [] }) });\n\
           match (join(t)) {\n\
             Forma.Circulo(r) => print(\"circulo\"),\n\
             Forma.Caja(q) => print(\"caja x=\" + to_string(q.x)),\n\
           }\n\
           let t2 = spawn(fn() -> int { print(\"capturado: \" + p.etiqueta + \"/\" + p.tags[0]); p.x });\n\
           print(join(t2));\n\
           let t3 = spawn(fn() -> Map<string, int> {\n\
             var m: Map<string, int> = Map.new();\n\
             m.insert(\"k\", 42);\n\
             m\n\
           });\n\
           print(join(t3).get_or(\"k\", 0));\n\
           print(corre(procesa));                                  // fn nombrada como handler\n\
           print(indirecto(procesa));                              // …transitivo por la cadena\n\
           print(corre(fn(m: Msg) -> string { \"anon: \" + m.texto })); // closure enviable\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("sh_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native heap-cruza-hilos ok\nstdout={out}\nstderr={err}");
    assert!(!err.contains("stub"), "sin stubs\n{err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "heap/funciones cruzando hilos nativo ≡ VM");
    assert_eq!(
        native_out,
        "desde la tarea x=1\ncaja x=9\ncapturado: hola/a\n7\n42\neco: hola\neco: hola\nanon: hola\n",
        "los valores esperados\n{native_out}"
    );
}

#[test]
fn build_native_task_failure_contained_and_try_join() {
    // H21-N1/N2: el fallo de una tarea queda CAPTURADO en su Task (como el Failed de la VM) y solo
    // mata el programa cuando se OBSERVA (join/scope lo re-lanzan → runtime error + exit 70);
    // try_join lo devuelve como VALOR (Result). Antes: un panic en la hija mataba el proceso al
    // instante (post-H6) o moría con exit 101 de Rust (pre-H6), y try_join era un stub.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native fallo de tarea: rustc no disponible");
        return;
    }
    let base = tmp("build_native_task_fail");
    // (nombre, programa, exit esperado, fragmento de stderr o "" si no aplica, stdout esperado)
    let cases: &[(&str, &str, i32, &str, &str)] = &[
        (
            "contenido",
            "import std/time;\n\
             fn main() -> int {\n\
               spawn(fn() { panic(\"hija falla\"); });\n\
               time.sleep(100);\n\
               print(\"main sigue\");\n\
               0\n\
             }\n",
            0,
            "",
            "main sigue\n",
        ),
        (
            "join_relanza",
            "fn main() -> int {\n\
               let t = spawn(fn() -> int { panic(\"hija falla\"); 1 });\n\
               print(join(t));\n\
               0\n\
             }\n",
            70,
            "hija falla",
            "",
        ),
        (
            "scope_propaga",
            "fn main() -> int {\n\
               scope(fn() { spawn(fn() { panic(\"dentro del scope\"); }); });\n\
               print(\"inalcanzable\");\n\
               0\n\
             }\n",
            70,
            "dentro del scope",
            "",
        ),
        (
            "try_join",
            "fn main() -> int {\n\
               let ok = spawn(fn() -> int { 42 });\n\
               let mal = spawn(fn() -> int { panic(\"se rompe\"); 1 });\n\
               match (try_join(ok)) {\n\
                 Result.Ok(v) => print(\"ok: \" + to_string(v)),\n\
                 Result.Err(e) => print(\"err: \" + e),\n\
               }\n\
               match (try_join(mal)) {\n\
                 Result.Ok(v) => print(\"ok: \" + to_string(v)),\n\
                 Result.Err(e) => print(\"err: \" + e),\n\
               }\n\
               0\n\
             }\n",
            0,
            "",
            "ok: 42\nerr: se rompe\n",
        ),
    ];
    for (nombre, prog, exit, err_frag, stdout_esp) in cases {
        let src = format!("{nombre}.ray");
        std::fs::write(base.join(&src), prog).unwrap();
        let bin = base.join(format!("{nombre}_bin{}", std::env::consts::EXE_SUFFIX));
        let (_o, err, code) = ray(&base, &["build", &src, "--native", "-o", bin.to_str().unwrap()]);
        assert_eq!(code, 0, "build --native {nombre} ok\n{err}");
        let (vm_out, vm_err, vm_code) = ray(&base, &["run", &src]);
        assert_eq!(vm_code, *exit, "VM exit en {nombre}\n{vm_err}");
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
        let native_err = String::from_utf8_lossy(&native.stderr).into_owned();
        assert_eq!(native.status.code(), Some(*exit), "exit nativo = VM en {nombre}\n{native_err}");
        if !stdout_esp.is_empty() {
            assert_eq!(native_out, *stdout_esp, "stdout nativo en {nombre}");
            assert_eq!(native_out, vm_out, "stdout nativo ≡ VM en {nombre}");
        }
        if !err_frag.is_empty() {
            assert!(native_err.contains(err_frag), "mensaje en {nombre}\n{native_err}");
            assert!(vm_err.contains(err_frag), "mensaje VM en {nombre}\n{vm_err}");
        }
    }
}

#[test]
fn build_native_sibling_cancellation_and_select_without_busy_wait() {
    // H21-N3/N4: (a) el scope observa el fallo de una hija aunque OTRA hermana (registrada antes) siga
    // bloqueada — cancela a las pendientes y propaga el fallo ORIGINAL (antes: unión en orden de
    // registro → colgaba para siempre detrás de la bloqueada); (b) `select` espera en la condvar global
    // de actividad (antes: poll de 50µs) — despierta con un send retrasado sin quemar CPU. La misma
    // fuente corre por la VM (que tenía el MISMO bug de orden en ScopeEnd, arreglado en tándem).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native cancelación/select: rustc no disponible");
        return;
    }
    let base = tmp("build_native_cancel_select");
    // (a) hermana bloqueada PRIMERO, la que falla después (el orden que colgaba).
    std::fs::write(
        base.join("cancel.ray"),
        "import std/time;\n\
         fn main() -> int {\n\
           scope(fn() {\n\
             let ch: Channel<int> = Channel.new();\n\
             spawn(fn() -> int { recv(ch); print(777); 0 });\n\
             spawn(fn() -> int { time.sleep(50); panic(\"la hija falla\"); 0 });\n\
           });\n\
           print(\"inalcanzable\");\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("cancel_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) =
        ray(&base, &["build", "cancel.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native cancelación ok\n{err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_err = String::from_utf8_lossy(&native.stderr).into_owned();
    assert_eq!(native.status.code(), Some(70), "exit 70 al propagar\n{native_err}");
    assert!(native_err.contains("la hija falla"), "propaga el fallo original\n{native_err}");
    assert_eq!(String::from_utf8_lossy(&native.stdout), "", "la hermana cancelada no imprime");
    let (vm_out, vm_err, vm_code) = ray(&base, &["run", "cancel.ray"]);
    assert_eq!(vm_code, 70, "VM también propaga\n{vm_err}");
    assert!(vm_err.contains("la hija falla"), "mismo fallo en la VM\n{vm_err}");
    assert_eq!(vm_out, "", "la VM tampoco imprime");
    // (b) select se despierta con un send que llega tarde (y elige el índice correcto).
    std::fs::write(
        base.join("sel.ray"),
        "import std/time;\n\
         fn main() -> int {\n\
           let a: Channel<int> = Channel.new();\n\
           let b: Channel<int> = Channel.new();\n\
           spawn(fn() { time.sleep(80); send(b, 7); });\n\
           let chs: [Channel<int>] = [a, b];\n\
           let i = select(chs);\n\
           print(i);\n\
           match (recv(chs[i])) { Option.Some(v) => print(v), Option.None => print(-1), }\n\
           0\n\
         }\n",
    )
    .unwrap();
    let sbin = base.join(format!("sel_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o2, err2, code2) =
        ray(&base, &["build", "sel.ray", "--native", "-o", sbin.to_str().unwrap()]);
    assert_eq!(code2, 0, "build --native select ok\n{err2}");
    let native2 = Command::new(&sbin).output().expect("corre el binario nativo");
    assert_eq!(native2.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&native2.stdout), "1\n7\n", "select despierta y elige b");
}

#[test]
fn build_native_rendezvous_multi_sender_doesnt_hang() {
    // Slice de canales (revisión post-H2/H21): el handshake rendezvous esperaba "cola vacía", no "MI
    // valor consumido" — con ≥2 emisores, A podía despertar con el valor de B en cola y re-dormirse
    // para siempre aunque el suyo ya se consumió. Ahora el handshake es por generación (`taken`).
    // Dos emisores concurrentes sobre cap=0: ambos deben completar su send (lo señalan por `done`).
    // Si volviera el cuelgue, `output()` no retornaría → el test colgaría (señal clara en CI).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native rendezvous multi-emisor: rustc no disponible");
        return;
    }
    let base = tmp("build_native_rdv_multi");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int {\n\
           let ch: Channel<int> = Channel.bounded(0);\n\
           let done: Channel<int> = Channel.new();\n\
           spawn(fn() { send(ch, 1); send(done, 10); });\n\
           spawn(fn() { send(ch, 2); send(done, 20); });\n\
           var suma = 0;\n\
           match (recv(ch)) { Option.Some(v) => { suma = suma + v; }, Option.None => {}, }\n\
           match (recv(ch)) { Option.Some(v) => { suma = suma + v; }, Option.None => {}, }\n\
           var hechas = 0;\n\
           match (recv(done)) { Option.Some(v) => { hechas = hechas + v; }, Option.None => {}, }\n\
           match (recv(done)) { Option.Some(v) => { hechas = hechas + v; }, Option.None => {}, }\n\
           print(suma);    // 3 (1+2, en cualquier orden)\n\
           print(hechas);  // 30: AMBOS emisores completaron su send\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("rdvm_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native rendezvous multi-emisor ok\n{err}");
    let (vm_out, _e, vm_code) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, "3\n30\n", "la VM completa ambos sends");
    assert_eq!(vm_code, 0);
    // 10 veces: la carrera A-pierde-el-despertar depende del scheduling de hilos reales.
    for _ in 0..10 {
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(String::from_utf8_lossy(&native.stdout), vm_out, "multi-emisor nativo ≡ VM");
        assert_eq!(native.status.code(), Some(0));
    }
}

#[test]
fn build_native_send_on_closed_channel_is_error_like_the_vm() {
    // Slice de canales: `send` sobre un canal cerrado se DESCARTABA en silencio en nativo; la VM da
    // "send on a closed channel" (error de ejecución). Ahora el nativo aborta con el MISMO texto.
    // (H6: el exit code también casa — 70 por __ray_rt_err, como la VM.)
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native send-cerrado: rustc no disponible");
        return;
    }
    let base = tmp("build_native_send_closed");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int {\n\
           let ch: Channel<int> = Channel.new();\n\
           close(ch);\n\
           send(ch, 1);\n\
           print(\"inalcanzable\");\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("sc_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native send-cerrado ok\n{err}");
    let (vm_out, vm_err, vm_code) = ray(&base, &["run", "prog.ray"]);
    assert!(vm_err.contains("send on a closed channel"), "la VM da el error\n{vm_err}");
    assert_ne!(vm_code, 0);
    assert!(!vm_out.contains("inalcanzable"));
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_err = String::from_utf8_lossy(&native.stderr).into_owned();
    assert!(native_err.contains("send on a closed channel"), "el nativo aborta con el texto de la VM\n{native_err}");
    assert_eq!(native.status.code(), Some(70), "el send sobre cerrado sale 70, como la VM");
    assert!(!String::from_utf8_lossy(&native.stdout).contains("inalcanzable"));
}

#[test]
fn build_native_close_wakes_a_blocked_sender_like_the_vm() {
    // M190: `close` con un emisor bloqueado lo despierta y SU `send` falla ("send on a closed
    // channel"); el programa sigue. VM y nativo dan la misma salida (antes ambos abortaban con
    // "close on a channel with a blocked sender" en el sitio del close).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native close-bloqueado: rustc no disponible");
        return;
    }
    let base = tmp("build_native_close_blocked");
    std::fs::write(
        base.join("prog.ray"),
        "import std/time;\n\
         fn main() -> int {\n\
           let ch: Channel<int> = Channel.bounded(0);\n\
           let t = spawn(fn() { send(ch, 1); print(\"unreachable\"); });  // se bloquea: nadie recibe\n\
           time.sleep(200);               // deja al emisor aparcarse (hilos reales)\n\
           close(ch);                     // despierta al emisor: su send falla\n\
           print(try_send(ch, 2));        // cerrado → false, sin panic\n\
           match (try_join(t)) { Result.Ok(u) => print(\"ok\"), Result.Err(e) => print(\"task failed: \" + e), }\n\
           print(\"reachable\");\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("cb_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native close-bloqueado ok\n{err}");
    let want = "false\ntask failed: send on a closed channel\nreachable\n";
    let (vm_out, vm_err, vm_code) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, want, "la VM sigue tras el close\n{vm_err}");
    assert_eq!(vm_code, 0);
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    assert_eq!(native_out, want, "el nativo hace lo mismo\n{}", String::from_utf8_lossy(&native.stderr));
    assert_eq!(native.status.code(), Some(0));
}

#[test]
fn build_native_spawn_of_named_function_matches_the_vm() {
    // `spawn(worker)` con `worker` una función de nivel superior (no un literal `fn(){}`) → el binario
    // nativo la corre en un hilo real y `join` recoge su resultado, byte-idéntico a la VM. (Fleco no-crate
    // del transpilador: antes `spawn` solo aceptaba una función anónima literal.)
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native spawn-nombrada: rustc no disponible");
        return;
    }
    let base = tmp("build_native_spawn_named");
    std::fs::write(
        base.join("prog.ray"),
        "fn trabajo() -> int { print(\"worker\"); 42 }\n\
         fn main() -> int {\n\
           let t = spawn(trabajo);\n\
           let r = join(t);\n\
           print(\"r \" + to_string(r));\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native spawn-nombrada ok\n{err}");

    let expected = "worker\nr 42\n";
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM da la salida");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    assert_eq!(native_out, expected, "nativo ≡ VM (spawn de función nombrada)");
}

#[test]
fn build_native_mutable_capture_inside_spawn_matches_the_vm() {
    // Regresión: `spawn`/`scope` emiten el cuerpo del literal con `emit_block` directo (sin pasar por
    // `emit_fn_expr`), así que las CELDAS propias de ese cuerpo no se registraban. Una `var` declarada
    // dentro del spawn y capturada+mutada por una closure más interna salía como `let mut acc` dentro de
    // un `Rc<closure>` → `rustc` E0596 ("cannot borrow data in an `Rc` as mutable"): la VM lo ejecutaba
    // y el nativo NO COMPILABA. Se cubren las dos formas (spawn y scope) y el retorno compuesto, que
    // toma la otra rama de emisión (`send_is_tree`).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native captura-mutable-en-spawn: rustc no disponible");
        return;
    }
    let base = tmp("build_native_spawn_mut_capture");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int {\n\
        \x20  let t: Task<int> = spawn(fn() -> int {\n\
        \x20    var acc = 0;\n\
        \x20    let bump = fn(x: int) -> int { acc = acc + x; acc };\n\
        \x20    bump(7) + bump(5)\n\
        \x20  });\n\
        \x20  let boxed: Task<[int]> = spawn(fn() -> [int] {\n\
        \x20    var n = 0;\n\
        \x20    let inc = fn() { n = n + 1; };\n\
        \x20    inc(); inc();\n\
        \x20    [n, n * 2]\n\
        \x20  });\n\
        \x20  let total = scope(fn() -> int {\n\
        \x20    var s = 0;\n\
        \x20    let add = fn(x: int) { s = s + x; };\n\
        \x20    add(3); add(4);\n\
        \x20    s\n\
        \x20  });\n\
        \x20  let xs = join(boxed);\n\
        \x20  print(to_string(join(t)) + \" \" + to_string(xs[0]) + to_string(xs[1]) + \" \" + to_string(total));\n\
        \x20  0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native con captura mutable dentro de spawn ok\n{err}");

    let expected = "19 24 7\n";
    let (vm_out, e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM da la salida\n{e}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        expected,
        "nativo ≡ VM (captura mutable dentro de spawn/scope)"
    );
}

#[test]
fn build_native_mutable_capture_in_every_function_literal_shape_matches_the_vm() {
    // El hueco que arregló `build_native_mutable_capture_inside_spawn_matches_the_vm` era de una
    // CLASE: un cuerpo de función literal que el backend emite sin pasar por `emit_func_literal` no
    // registra sus celdas (B1) y `rustc` rechaza la mutación a través del `Rc<closure>` (E0596).
    // `spawn`/`scope` eran los dos sitios que lo hacían; este test vigila la clase entera, para que
    // un futuro builtin que emita el cuerpo de su argumento inline no reabra el agujero en silencio.
    // Las seis formas en que un cuerpo de función literal llega al backend, cada una declarando un
    // `var` dentro y mutándolo desde una closure más interna.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native matriz de captura mutable: rustc no disponible");
        return;
    }
    let base = tmp("build_native_capture_matrix");
    std::fs::write(
        base.join("prog.ray"),
        r#"fn apply(f: fn() -> int) -> int { f() }

fn main() -> int {
    // 1. closure pasada como valor a una función de usuario
    let a = apply(fn() -> int {
        var n = 0;
        let bump = fn(x: int) { n = n + x; };
        bump(3);
        n
    });
    // 2. try_call (primitivo del prelude)
    let b = match (try_call(fn() -> int {
        var n = 0;
        let bump = fn(x: int) { n = n + x; };
        bump(4);
        n
    })) {
        Result.Ok(v) => v,
        Result.Err(_) => 0,
    };
    // 3. adaptador de iterador (la closure va como valor a `map`)
    let c = range(0, 3).map(fn(i: int) -> int {
        var n = 0;
        let bump = fn(x: int) { n = n + x; };
        bump(i);
        n
    }).fold(0, fn(acc: int, x: int) -> int { acc + x });
    // 4. spawn
    let d = join(spawn(fn() -> int {
        var n = 0;
        let bump = fn(x: int) { n = n + x; };
        bump(6);
        n
    }));
    // 5. scope
    let e = scope(fn() -> int {
        var n = 0;
        let bump = fn(x: int) { n = n + x; };
        bump(7);
        n
    });
    // 6. closure anidada dentro de otra closure
    let f = apply(fn() -> int {
        apply(fn() -> int {
            var n = 0;
            let bump = fn(x: int) { n = n + x; };
            bump(8);
            n
        })
    });
    print(to_string(a) + " " + to_string(b) + " " + to_string(c) + " " + to_string(d) + " " + to_string(e) + " " + to_string(f));
    0
}
"#,
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de las seis formas ok\n{err}");

    // El 3 de en medio es la suma de `map` sobre 0..3 (cada elemento parte de su propio `n`).
    let expected = "3 4 3 6 7 8\n";
    let (vm_out, e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM da la salida\n{e}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        expected,
        "nativo ≡ VM (captura mutable en las seis formas de cuerpo de función literal)"
    );
}

/// Un echo TLS mínimo (servidor): lee cert/clave de los args, escucha en un puerto efímero (lo imprime),
/// acepta una conexión, la envuelve con `tls_accept` y devuelve por eco lo que reciba (I/O TLS por
/// `socket_read_bytes`/`socket_write_bytes`). Sirve tanto para el VM como transpilado a nativo.
const TLS_ECHO_SERVER_RAY: &str = "import std/net;\n\
import std/fs;\n\
fn handle(conn: int) {\n\
    match (net.socket_read_bytes(conn)) {\n\
        Result.Ok(data) => { let _ = net.socket_write_bytes(conn, data); },\n\
        Result.Err(e) => eprint(e),\n\
    }\n\
    close(conn);\n\
}\n\
fn main() -> int {\n\
    let a = args();\n\
    var cert = \"\";\n\
    var key = \"\";\n\
    match (fs.read_file(a[0])) { Result.Ok(c) => { cert = c; }, Result.Err(e) => { eprint(e); return 1; } }\n\
    match (fs.read_file(a[1])) { Result.Ok(k) => { key = k; }, Result.Err(e) => { eprint(e); return 1; } }\n\
    match (net.tcp_listen(\"127.0.0.1\", 0)) {\n\
        Result.Err(e) => { eprint(e); return 1; },\n\
        Result.Ok(srv) => {\n\
            print(to_string(net.local_port(srv)));\n\
            var go = true;\n\
            while (go) {\n\
                match (net.tcp_accept(srv)) {\n\
                    Result.Ok(tcp) => match (net.tls_accept(tcp, cert, key)) {\n\
                        Result.Ok(conn) => handle(conn),\n\
                        Result.Err(e) => eprint(\"tls_accept: \" + e),\n\
                    },\n\
                    Result.Err(e) => eprint(e),\n\
                }\n\
            }\n\
        },\n\
    }\n\
    0\n\
}\n";

/// El echo TLS (cliente): conecta por TLS a `localhost:<puerto>` (el cert de prueba es de localhost),
/// envía \"hola tls\" y espera el eco. Args: [puerto]. Confía en la CA de prueba vía `SSL_CERT_FILE`.
const TLS_ECHO_CLIENT_RAY: &str = "import std/net;\n\
fn main() -> int {\n\
    let a = args();\n\
    let port = parse_int(a[0]).unwrap_or(0);\n\
    match (net.tls_connect(\"localhost\", port)) {\n\
        Result.Ok(conn) => {\n\
            let _ = net.socket_write_bytes(conn, \"hola tls\".to_bytes());\n\
            match (net.socket_read_bytes(conn)) {\n\
                Result.Ok(data) => match (from_utf8(data)) {\n\
                    Result.Ok(s) => print(\"eco: \" + s),\n\
                    Result.Err(e) => eprint(e),\n\
                },\n\
                Result.Err(e) => eprint(e),\n\
            }\n\
            close(conn);\n\
        },\n\
        Result.Err(e) => { eprint(\"connect: \" + e); return 1; },\n\
    }\n\
    0\n\
}\n";

/// Lanza un proceso servidor TLS (VM o nativo) con el cert/clave de prueba y devuelve (proceso, puerto).
/// El servidor imprime el puerto efímero como primera línea (`println!` de Rust hace flush por newline).
fn launch_tls_echo_server(cmd: &mut Command) -> (std::process::Child, u16) {
    use std::io::{BufRead, BufReader};
    let root = env!("CARGO_MANIFEST_DIR");
    let cert = format!("{root}/tests/fixtures/tls_cert.pem");
    let key = format!("{root}/tests/fixtures/tls_key.pem");
    let mut child = cmd
        .arg(&cert)
        .arg(&key)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("lanza el servidor TLS");
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).expect("lee el puerto");
    let port: u16 = line.trim().parse().unwrap_or_else(|_| panic!("puerto inválido: {line:?}"));
    (child, port)
}

#[test]
fn build_native_tls_client_against_vm_server_echoes() {
    // Paso 1 del crate ray-runtime: un cliente TLS (std/net → rustls) transpila a nativo. build_native
    // detecta la feature `tls`, genera un proyecto Cargo con ray-runtime y compila con cargo. El binario
    // hace I/O TLS bloqueante (ray_runtime::tls::TlsStream). Cliente NATIVO ↔ servidor TLS del VM (echo).
    if Command::new("cargo").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native tls cliente: cargo no disponible");
        return;
    }
    let base = tmp("build_native_tls_cli");
    std::fs::write(base.join("client.ray"), TLS_ECHO_CLIENT_RAY).unwrap();
    let bin = base.join(format!("client_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "client.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native tls cliente ok\n{err}");
    assert!(out.contains("ray-runtime: tls"), "usó el camino Cargo con ray-runtime tls: {out}");

    // Servidor TLS en el VM (echo); el cliente NATIVO conecta y espera el eco.
    std::fs::write(base.join("server.ray"), TLS_ECHO_SERVER_RAY).unwrap();
    let mut server_cmd = Command::new(BIN);
    server_cmd.arg("run").arg(base.join("server.ray"));
    let (mut server, port) = launch_tls_echo_server(&mut server_cmd);
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    let client = Command::new(&bin)
        .arg(port.to_string())
        .env("SSL_CERT_FILE", &ca)
        .output()
        .expect("corre el cliente TLS nativo");
    let _ = server.kill();
    assert_eq!(
        String::from_utf8_lossy(&client.stdout),
        "eco: hola tls\n",
        "cliente TLS nativo ≡ VM (rustls en ray-runtime)\nstderr: {}",
        String::from_utf8_lossy(&client.stderr)
    );
}

/// M285 (raycode): sumidero TLS — acumula lo recibido hasta 200 000 octetos y responde con la cuenta.
const TLS_SINK_SERVER_RAY: &str = "import std/net;\n\
import std/fs;\n\
fn handle(conn: int) {\n\
    var total = 0;\n\
    var go = true;\n\
    while (go && total < 200000) {\n\
        match (net.socket_read_bytes(conn)) {\n\
            Result.Ok(data) => { if (data.len() == 0) { go = false; } else { total = total + data.len(); } },\n\
            Result.Err(e) => { eprint(e); go = false; },\n\
        }\n\
    }\n\
    let _ = net.socket_write_bytes(conn, (\"got \" + to_string(total)).to_bytes());\n\
    close(conn);\n\
}\n\
fn main() -> int {\n\
    let a = args();\n\
    var cert = \"\";\n\
    var key = \"\";\n\
    match (fs.read_file(a[0])) { Result.Ok(c) => { cert = c; }, Result.Err(e) => { eprint(e); return 1; } }\n\
    match (fs.read_file(a[1])) { Result.Ok(k) => { key = k; }, Result.Err(e) => { eprint(e); return 1; } }\n\
    match (net.tcp_listen(\"127.0.0.1\", 0)) {\n\
        Result.Err(e) => { eprint(e); return 1; },\n\
        Result.Ok(srv) => {\n\
            print(to_string(net.local_port(srv)));\n\
            var go = true;\n\
            while (go) {\n\
                match (net.tcp_accept(srv)) {\n\
                    Result.Ok(tcp) => match (net.tls_accept(tcp, cert, key)) {\n\
                        Result.Ok(conn) => handle(conn),\n\
                        Result.Err(e) => eprint(\"tls_accept: \" + e),\n\
                    },\n\
                    Result.Err(e) => eprint(e),\n\
                }\n\
            }\n\
        },\n\
    }\n\
    0\n\
}\n";

/// M285: cliente que manda 200 000 octetos EN UNA SOLA escritura TLS y lee la respuesta.
const TLS_BIG_CLIENT_RAY: &str = "import std/net;\n\
fn main() -> int {\n\
    let a = args();\n\
    let port = parse_int(a[0]).unwrap_or(0);\n\
    var seed: [int] = [];\n\
    var i = 0;\n\
    while (i < 200000) { seed.push(i % 251); i = i + 1; }\n\
    let payload: bytes = bytes_of(seed);\n\
    match (net.tls_connect(\"localhost\", port)) {\n\
        Result.Ok(conn) => {\n\
            match (net.socket_write_bytes(conn, payload)) {\n\
                Result.Ok(n) => print(\"sent \" + to_string(n)),\n\
                Result.Err(e) => { eprint(\"write: \" + e); return 1; },\n\
            }\n\
            match (net.socket_read_bytes(conn)) {\n\
                Result.Ok(data) => match (from_utf8(data)) {\n\
                    Result.Ok(s) => print(s),\n\
                    Result.Err(e) => eprint(e),\n\
                },\n\
                Result.Err(e) => eprint(e),\n\
            }\n\
            close(conn);\n\
        },\n\
        Result.Err(e) => { eprint(\"connect: \" + e); return 1; },\n\
    }\n\
    0\n\
}\n";

/// M285 (raycode «el techo de 64 KiB de TLS»): en la VM, `socket_write_bytes` sobre TLS metía todo
/// el texto plano en el búfer de rustls con `write_all` y lo drenaba después; el búfer tiene un tope
/// de 64 KiB, así que todo envío mayor sin una lectura entre medias moría con "failed to write whole
/// buffer". Ahora cifra por trozos y drena entre medias. 200 000 octetos en UNA escritura, en la VM
/// y en el intérprete, contra un sumidero TLS de la VM que responde con la cuenta.
#[test]
fn tls_writes_over_64_kib_in_one_call_on_the_vm_and_the_interpreter() {
    let base = tmp("tls_big_write");
    std::fs::write(base.join("server.ray"), TLS_SINK_SERVER_RAY).unwrap();
    std::fs::write(base.join("client.ray"), TLS_BIG_CLIENT_RAY).unwrap();
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    for engine in ["--vm", "--interp"] {
        let mut server_cmd = Command::new(BIN);
        server_cmd.arg("run").arg(base.join("server.ray"));
        let (mut server, port) = launch_tls_echo_server(&mut server_cmd);
        let client = Command::new(BIN)
            .arg(engine)
            .arg(base.join("client.ray"))
            .arg(port.to_string())
            .env("SSL_CERT_FILE", &ca)
            .output()
            .expect("corre el cliente TLS");
        let _ = server.kill();
        assert_eq!(
            String::from_utf8_lossy(&client.stdout),
            "sent 200000\ngot 200000\n",
            "200 KB en una escritura TLS ({engine})\nstderr: {}",
            String::from_utf8_lossy(&client.stderr)
        );
    }
}

#[test]
fn build_native_tls_server_against_vm_client_echoes() {
    // El otro lado: un servidor TLS (tls_accept) transpila a nativo; un cliente del VM conecta por TLS y
    // recibe el eco. Valida el camino de servidor (rustls server-side) del binario transpilado.
    if Command::new("cargo").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native tls servidor: cargo no disponible");
        return;
    }
    let base = tmp("build_native_tls_srv");
    std::fs::write(base.join("server.ray"), TLS_ECHO_SERVER_RAY).unwrap();
    std::fs::write(base.join("client.ray"), TLS_ECHO_CLIENT_RAY).unwrap();
    let bin = base.join(format!("server_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "server.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native tls servidor ok\n{err}");
    assert!(out.contains("ray-runtime: tls"), "usó el camino Cargo con ray-runtime tls: {out}");

    // Servidor TLS NATIVO; el cliente en el VM conecta y espera el eco.
    let (mut server, port) = launch_tls_echo_server(&mut Command::new(&bin));
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    let client = Command::new(BIN)
        .arg("run")
        .arg(base.join("client.ray"))
        .arg(port.to_string())
        .env("SSL_CERT_FILE", &ca)
        .output()
        .expect("corre el cliente TLS del VM");
    let _ = server.kill();
    assert_eq!(
        String::from_utf8_lossy(&client.stdout),
        "eco: hola tls\n",
        "servidor TLS nativo atiende al cliente VM\nstderr: {}",
        String::from_utf8_lossy(&client.stderr)
    );
}

#[test]
fn build_native_production_crypto_via_ray_runtime_matches_the_vm() {
    // Paso 0b del crate ray-runtime (docs/transpilador-nativo.md §4-5): un programa que usa cripto de
    // PRODUCCIÓN (std/crypto → ring) transpila a nativo por PRIMERA vez. build_native detecta la feature
    // `crypto`, genera un proyecto Cargo con ray-runtime incrustado y compila con cargo. El binario llama al
    // MISMO ring que la VM → salida byte-idéntica (sha256/hmac/ed25519 son deterministas).
    if Command::new("cargo").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native crypto: cargo no disponible");
        return;
    }
    let base = tmp("build_native_crypto");
    std::fs::write(
        base.join("prog.ray"),
        "import std/crypto;\n\
         fn main() -> int {\n\
           let data = \"hola mundo\".to_bytes();\n\
           print(to_string(crypto.sha256(data)));\n\
           print(to_string(crypto.hmac_sha256(\"clave\".to_bytes(), data)));\n\
           let seed = \"0123456789abcdef0123456789abcdef\".to_bytes();\n\
           match (crypto.ed25519_public_key(seed)) {\n\
             Option.Some(pk) => match (crypto.ed25519_sign(seed, data)) {\n\
               Option.Some(sig) => print(to_string(crypto.ed25519_verify(pk, data, sig))),\n\
               Option.None => print(\"no sign\"),\n\
             },\n\
             Option.None => print(\"no pk\"),\n\
           }\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native crypto ok\n{err}");
    assert!(out.contains("ray-runtime: crypto"), "usó el camino Cargo con ray-runtime: {out}");
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    assert_eq!(native_out, vm_out, "nativo ≡ VM (cripto de producción vía ring en ray-runtime)");
}

#[test]
fn build_native_two_programs_with_same_stem_dont_share_artifact() {
    // H14 (revisión post-lote): el artefacto del camino Cargo vive en `<caché>/<profile>/<pkg>` con la
    // caché COMPARTIDA por máquina; con pkg = solo el stem, dos programas distintos llamados `prog.ray`
    // colisionaban (un build concurrente podía copiar el binario del otro). Ahora el pkg incorpora un
    // hash de la ruta canónica del fuente. Este test fija el mecanismo de punta a punta: dos `prog.ray`
    // DISTINTOS (en dirs distintos) por el camino Cargo producen cada uno SU binario con SU salida.
    if Command::new("cargo").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native mismo stem: cargo no disponible");
        return;
    }
    let base_a = tmp("build_native_stem_a");
    let base_b = tmp("build_native_stem_b");
    let prog = |texto: &str| {
        format!(
            "import std/crypto;\n\
             fn main() -> int {{\n\
               print(to_string(crypto.sha256(\"{texto}\".to_bytes())));\n\
               0\n\
             }}\n"
        )
    };
    std::fs::write(base_a.join("prog.ray"), prog("soy A")).unwrap();
    std::fs::write(base_b.join("prog.ray"), prog("soy B")).unwrap();
    let bin_a = base_a.join(format!("a_bin{}", std::env::consts::EXE_SUFFIX));
    let bin_b = base_b.join(format!("b_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base_a, &["build", "prog.ray", "--native", "-o", bin_a.to_str().unwrap()]);
    assert_eq!(code, 0, "build A ok\n{err}");
    let (_o, err, code) = ray(&base_b, &["build", "prog.ray", "--native", "-o", bin_b.to_str().unwrap()]);
    assert_eq!(code, 0, "build B ok\n{err}");
    let out_a = Command::new(&bin_a).output().expect("corre A");
    let out_b = Command::new(&bin_b).output().expect("corre B");
    let (vm_a, _e, _c) = ray(&base_a, &["run", "prog.ray"]);
    let (vm_b, _e, _c) = ray(&base_b, &["run", "prog.ray"]);
    let na = String::from_utf8_lossy(&out_a.stdout).into_owned();
    let nb = String::from_utf8_lossy(&out_b.stdout).into_owned();
    assert_eq!(na, vm_a, "A nativo ≡ VM");
    assert_eq!(nb, vm_b, "B nativo ≡ VM");
    assert_ne!(na, nb, "dos programas distintos con el mismo stem no comparten binario");
}

#[test]
fn build_native_sqlite_via_ray_runtime_coincide_con_la_vm() {
    // Paso 2 del crate ray-runtime: SQLite embebido (db/sqlite → rusqlite) transpila a nativo. build_native
    // detecta la feature `sqlite`, genera un proyecto Cargo con ray-runtime (rusqlite bundled) y compila con
    // cargo. El binario usa el MISMO SQLite que la VM → salida byte-idéntica (el demo usa `:memory:` →
    // determinista). Corre el demo real `examples/db/sqlite_demo.ray` (necesita su ray.toml para el paquete).
    if Command::new("cargo").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native sqlite: cargo no disponible");
        return;
    }
    let db_dir = format!("{}/examples/db", env!("CARGO_MANIFEST_DIR"));
    let db_path = std::path::Path::new(&db_dir);
    let bin = std::env::temp_dir().join(format!("ray_native_sqlite_test_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(db_path, &["build", "sqlite_demo.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native sqlite ok\n{err}");
    assert!(out.contains("ray-runtime: sqlite"), "usó el camino Cargo con ray-runtime sqlite: {out}");

    // El demo sin args usa `:memory:` (determinista). VM ≡ nativo byte a byte.
    let (vm_out, _e, _c) = ray(db_path, &["run", "sqlite_demo.ray"]);
    let native = Command::new(&bin).output().expect("corre el binario SQLite nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    assert_eq!(native_out, vm_out, "SQLite nativo ≡ VM (rusqlite en ray-runtime)");
    assert!(native_out.contains("ada | 9.5"), "el demo consultó filas: {native_out}");
}

#[test]
fn build_native_target_cross_compile_passes_triple_to_rustc() {
    // H20: `--target <triple>` (cross-compilation). Se prueba con el triple del HOST (que siempre está
    // instalado) → el flag llega a rustc, la ruta del binario resuelve y el binario corre. El mensaje de
    // éxito nombra el target. (Un cross real a otro SO necesita `rustup target add`, fuera del test.)
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native --target: rustc no disponible");
        return;
    }
    // Triple del host: `rustc -vV` → línea `host: <triple>`.
    let host = match Command::new("rustc").arg("-vV").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("host: ").map(|s| s.trim().to_string())),
        Err(_) => None,
    };
    let Some(host) = host else {
        eprintln!("saltando build_native --target: no se pudo leer el triple del host");
        return;
    };
    let base = tmp("build_native_target");
    std::fs::write(base.join("prog.ray"), "fn main() -> int { print(\"cross ok\"); 0 }\n").unwrap();
    let bin = base.join(format!("t_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(
        &base,
        &["build", "prog.ray", "--native", "--target", &host, "-o", bin.to_str().unwrap()],
    );
    assert_eq!(code, 0, "build --native --target ok\nstdout={out}\nstderr={err}");
    assert!(out.contains(&format!("target: {host}")), "el mensaje nombra el target: {out}");
    let run = Command::new(&bin).output().expect("corre el binario cross (== host)");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "cross ok\n", "el binario corre");

    // Un triple inválido → error limpio (exit 65), no un pánico.
    let (_o, _e, bad_code) = ray(
        &base,
        &["build", "prog.ray", "--native", "--target", "no-such-triple", "-o", "x"],
    );
    assert_eq!(bad_code, 65, "target inválido → exit 65");
}

#[test]
fn build_native_tls_connection_error_matches_the_vm() {
    // H13: camino de ERROR de TLS (los tests de TLS solo cubrían el eco feliz). Conectar a un puerto
    // cerrado → `Result.Err` cuyo mensaje lo produce `ray_runtime::tls` (el mismo código en el binario
    // nativo y la VM). El texto exacto ("Connection refused (os error N)") depende del SO, pero el ORÁCULO
    // compara nativo↔VM en la MISMA máquina → deben coincidir byte a byte (valida el borde `map_err`).
    if Command::new("cargo").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native tls error: cargo no disponible");
        return;
    }
    let base = tmp("build_native_tls_err");
    std::fs::write(
        base.join("prog.ray"),
        "import std/net;\n\
         fn main() -> int {\n\
           // (a) Error de RUSTLS sin red: un server name inválido (espacio) lo rechaza la validación\n\
           //     SNI de rustls ANTES de abrir el socket → cubre el map_err de la librería TLS, no\n\
           //     solo el de std::io como el caso (b).\n\
           match (net.tls_connect(\"inva lid.host\", 443)) {\n\
             Result.Ok(h) => print(\"sni?!\"),\n\
             Result.Err(e) => print(\"sni err: \" + e),\n\
           }\n\
           match (net.tls_connect(\"127.0.0.1\", 1)) {  // (b) puerto 1: nadie escucha → error\n\
             Result.Ok(h) => { print(\"conectado?!\"); 0 },\n\
             Result.Err(e) => { print(\"tls err: \" + e); 0 },\n\
           }\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("tlserr_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native tls error ok\nstdout={out}\nstderr={err}");
    assert!(out.contains("ray-runtime: tls"), "usó el camino Cargo con ray-runtime tls: {out}");
    let native = Command::new(&bin).output().expect("corre el bin TLS");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "el error de conexión TLS nativo ≡ VM (byte a byte)");
    assert!(native_out.contains("sni err: invalid server name for TLS: inva lid.host"),
        "el error de rustls (server name inválido): {native_out}");
    assert!(native_out.contains("tls err:") && native_out.to_lowercase().contains("refused"),
        "el error indica conexión rechazada: {native_out}");
}

#[test]
fn build_native_sqlite_errors_match_byte_for_byte_with_the_vm() {
    // H13: el camino con-crate (SQLite vía ray-runtime) solo tenía oráculo del camino FELIZ. Aquí se
    // ejercitan los caminos de ERROR (SQL malformado, tabla inexistente): el mensaje de `Result.Err` lo
    // produce rusqlite en `ray-runtime`, el MISMO código en el binario nativo y en la VM → debe ser
    // byte-idéntico. Verifica que el marshalling `map_err` del borde no altera el texto del error.
    if Command::new("cargo").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native sqlite errores: cargo no disponible");
        return;
    }
    let db_dir = format!("{}/examples/db", env!("CARGO_MANIFEST_DIR"));
    let db_path = std::path::Path::new(&db_dir);
    // Programa con SQL erróneo, escrito en examples/db (donde el paquete `db` resuelve). Nombre único
    // para no chocar con tests paralelos; se borra al final.
    let prog = db_path.join("__sqlite_err_test.ray");
    std::fs::write(
        &prog,
        "import db/sqlite;\n\
         fn main() -> int {\n\
           var c = match (sqlite.connect(\":memory:\")) {\n\
             Result.Ok(conn) => conn,\n\
             Result.Err(e) => { print(\"open err: \" + e); return 1; },\n\
           };\n\
           let no: [string] = [];\n\
           match (sqlite.exec(c, \"SELCT malformado\", no)) {\n\
             Result.Ok(n) => print(\"ok: \" + to_string(n)),\n\
             Result.Err(e) => print(\"exec err: \" + e),\n\
           }\n\
           match (sqlite.query(c, \"SELECT * FROM no_existe\", no)) {\n\
             Result.Ok(r) => print(\"rows: \" + to_string(r.len())),\n\
             Result.Err(e) => print(\"query err: \" + e),\n\
           }\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = std::env::temp_dir().join(format!("ray_native_sqlite_err_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(db_path, &["build", "__sqlite_err_test.ray", "--native", "-o", bin.to_str().unwrap()]);
    let build_ok = code == 0;
    let (vm_out, _e, _c) = ray(db_path, &["run", "__sqlite_err_test.ray"]);
    let native_out = if build_ok {
        Some(String::from_utf8_lossy(&Command::new(&bin).output().expect("corre el bin").stdout).into_owned())
    } else {
        None
    };
    let _ = std::fs::remove_file(&prog); // limpieza pase lo que pase
    assert!(build_ok, "build --native sqlite errores ok\nstdout={out}\nstderr={err}");
    assert_eq!(native_out.unwrap(), vm_out, "los errores de SQLite nativo ≡ VM (byte a byte)");
    assert!(vm_out.contains("syntax error") && vm_out.contains("no such table"), "ejercitó ambos errores: {vm_out}");
}

#[test]
fn build_native_without_crypto_forces_the_fast_path_and_stubs() {
    // `--without crypto` (escape hatch): aunque el programa use cripto, NO se enlaza ray-runtime → el
    // binario compila por la vía rápida `rustc` (sin cargo/red; el éxito no menciona ray-runtime) y su uso
    // de cripto cae en un stub que panica en runtime. Para builds herméticos/cross-compile/policy.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native --without: rustc no disponible");
        return;
    }
    let base = tmp("build_native_without");
    std::fs::write(
        base.join("prog.ray"),
        "import std/crypto;\n\
         fn main() -> int { print(to_string(crypto.sha256(\"x\".to_bytes()))); 0 }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    // N1/N2 + fibras: mimalloc, ahash y fibers van por defecto; la vía rápida rustc exige excluirlos TAMBIÉN.
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "--without", "crypto,mimalloc,ahash,fibers", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native --without crypto,mimalloc,ahash,fibers ok\n{err}");
    assert!(!out.contains("ray-runtime"), "vía rápida rustc, sin ray-runtime: {out}");
    // El binario compila pero panica al alcanzar la cripto stubbeada (código de salida != 0).
    let run = Command::new(&bin).output().expect("corre el binario stubbeado");
    assert!(!run.status.success(), "el binario panica al alcanzar la cripto excluida");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("is not supported"),
        "el stub panica con un mensaje claro: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn build_native_reads_the_stable_exclusion_from_ray_toml() {
    // `[native] without = ["crypto"]` en ray.toml: política de exclusión versionada con el proyecto, sin
    // pasar `--without`. Un `ray build --native` la aplica → el uso de cripto stubbea y el binario compila
    // por la vía rápida (rustc, sin ray-runtime). Equivalente a `--without crypto` pero persistente.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native ray.toml policy: rustc no disponible");
        return;
    }
    let base = tmp("build_native_toml_policy");
    std::fs::write(
        base.join("ray.toml"),
        // N1/N2: se excluyen también mimalloc y ahash (por-defecto) para dejar el build en la vía rustc.
        "[package]\nname = \"svc\"\nversion = \"0.1.0\"\n\n[native]\nwithout = [\"crypto\", \"mimalloc\", \"ahash\", \"fibers\"]\n",
    )
    .unwrap();
    std::fs::write(
        base.join("prog.ray"),
        "import std/crypto;\n\
         fn main() -> int { print(to_string(crypto.sha256(\"x\".to_bytes()))); 0 }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    // Sin `--without` en la CLI: la exclusión viene SOLO del ray.toml.
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native con política ray.toml ok\n{err}");
    assert!(!out.contains("ray-runtime"), "la política excluyó crypto → vía rápida rustc: {out}");
    let run = Command::new(&bin).output().expect("corre el binario");
    assert!(!run.status.success(), "panica al alcanzar la cripto excluida por el ray.toml");
}

#[test]
fn build_native_without_rejects_an_unknown_subsystem() {
    // Fail-fast ante un typo en `--without` (como `ray add` valida el nombre del paquete).
    let base = tmp("build_native_without_bad");
    std::fs::write(base.join("prog.ray"), "fn main() -> int { 0 }\n").unwrap();
    let (_out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "--without", "foo", "-o", "x"]);
    assert_eq!(code, 64, "nombre inválido → exit 64\n{err}");
    // El mensaje nombra el ORIGEN del typo (aquí la CLI) para apuntar al sitio a corregir.
    assert!(err.contains("unknown subsystem in --without"), "mensaje claro con origen: {err}");
}

#[test]
fn build_native_without_rejects_a_ray_toml_typo_naming_the_source() {
    // Un typo en `[native] without` del ray.toml versionado afecta a todo el equipo → el error debe
    // apuntar al ray.toml, no a `--without` (que aquí ni se pasó). Fija la distinción de origen (H1).
    let base = tmp("build_native_toml_typo");
    std::fs::write(
        base.join("ray.toml"),
        "[package]\nname = \"svc\"\nversion = \"0.1.0\"\n\n[native]\nwithout = [\"crytpo\"]\n",
    )
    .unwrap();
    std::fs::write(base.join("prog.ray"), "fn main() -> int { 0 }\n").unwrap();
    let (_out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", "x"]);
    assert_eq!(code, 64, "typo en ray.toml → exit 64\n{err}");
    assert!(err.contains("unknown subsystem in ray.toml"), "el mensaje nombra ray.toml: {err}");
    assert!(err.contains("crytpo"), "y el nombre ofensor: {err}");
}

#[test]
fn build_native_defaults_to_mimalloc_and_without_recovers_the_fast_path() {
    // N1 (bench políglota): el binario nativo enlaza mimalloc POR DEFECTO (medido: wordcount/logparse
    // −40%, jsonserialize −18% vs el malloc del sistema) → el build por defecto va por el camino Cargo y
    // reporta `[ray-runtime: mimalloc]`. `--without mimalloc` es el escape: recupera el `rustc` pelado
    // (sin Cargo/red) para builds herméticos. Ambos binarios corren idéntico.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native fast-path: rustc no disponible");
        return;
    }
    // Dir propio: `build_native_fast` lo usa el test de `--fast` (aritmética envolvente) — compartirlo
    // hacía que en la corrida paralela cada tmp() borrara el dir del otro (flakes intermitentes).
    let base = tmp("build_native_default_mimalloc");
    std::fs::write(base.join("prog.ray"), "fn main() -> int { print(\"hola\"); 0 }\n").unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native por defecto ok\n{err}");
    assert!(out.contains("[ray-runtime: mimalloc+ahash+fibers]"), "el default enlaza mimalloc+ahash+fibras vía Cargo: {out}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(String::from_utf8_lossy(&native.stdout), "hola\n", "corre como la VM");
    // Escape hatch: sin mimalloc ni ahash → vía rápida rustc, sin ray-runtime, misma salida.
    let bin2 = base.join("prog_bin2");
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "--without", "mimalloc,ahash,fibers", "-o", bin2.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native --without mimalloc,ahash,fibers ok\n{err}");
    assert!(!out.contains("ray-runtime"), "camino rápido rustc, sin ray-runtime: {out}");
    let native2 = Command::new(&bin2).output().expect("corre el binario sin mimalloc");
    assert_eq!(String::from_utf8_lossy(&native2.stdout), "hola\n", "misma salida sin mimalloc");
}

#[test]
fn build_native_structured_concurrency_coincide_con_la_vm() {
    // `ray build --native` de structured concurrency (scope + spawn→Task + join): las tareas se lanzan en
    // hilos reales, join recoge sus resultados, scope las une al salir. Salida determinista-por-diseño.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native structured: rustc no disponible");
        return;
    }
    let base = tmp("build_native_struct");
    std::fs::write(
        base.join("prog.ray"),
        "fn sq(n: int) -> int { n * n }\n\
         fn main() -> int {\n\
           let total = scope(fn() -> int {\n\
             let a: Task<int> = spawn(fn() -> int { sq(3) });\n\
             let b: Task<int> = spawn(fn() -> int { sq(4) });\n\
             let c: Task<int> = spawn(fn() -> int { sq(5) });\n\
             join(a) + join(b) + join(c)\n\
           });\n\
           print(total);\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native structured ok\n{err}");

    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, "50\n", "VM: 9+16+25 = 50");
    for _ in 0..5 {
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(String::from_utf8_lossy(&native.stdout), "50\n", "nativo ≡ VM (estable)");
    }
}

#[test]
fn build_native_select_invariant_matches_the_vm() {
    // `select` sobre varios canales: bajo paralelismo real el ORDEN de impresión es no-determinista (la
    // VM multicore por default también varía), pero el INVARIANTE (multiset de valores + total + exit
    // code) casa. El binario nativo recoge los 4 valores {100,101,200,201}, total 602, exit 90 (602&0xFF).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native select: rustc no disponible");
        return;
    }
    let base = tmp("build_native_select");
    std::fs::write(
        base.join("prog.ray"),
        "fn src(ch: Channel<int>, base: int, k: int) { var i = 0; while (i < k) { send(ch, base + i); i = i + 1; } }\n\
         fn main() -> int {\n\
           let a: Channel<int> = Channel.new();\n\
           let b: Channel<int> = Channel.new();\n\
           spawn(fn() { src(a, 100, 2); });\n\
           spawn(fn() { src(b, 200, 2); });\n\
           let chs: [Channel<int>] = [a, b];\n\
           var total = 0; var n = 0;\n\
           while (n < 4) { let i = select(chs); match (recv(chs[i])) { Option.Some(v) => { print(v); total = total + v; }, Option.None => { } } n = n + 1; }\n\
           print(total);\n\
           total\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native select ok\n{err}");

    // El binario, varias veces: el multiset ordenado y el exit code son invariantes (aunque el orden no).
    for _ in 0..5 {
        let out = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(out.status.code(), Some(90), "exit = 602 & 0xFF");
        let s = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut lines: Vec<&str> = s.lines().collect();
        lines.sort();
        assert_eq!(lines, vec!["100", "101", "200", "201", "602"], "multiset de valores + total");
    }
}

#[cfg(unix)]
#[test]
fn build_native_signals_graceful_shutdown() {
    // `ray build --native` de un programa que usa signals() (SIGTERM/SIGINT): el binario nativo instala
    // los handlers (self-pipe + FFI a libc) y, al recibir SIGTERM, drena el canal de señales y apaga.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native signals: rustc no disponible");
        return;
    }
    let base = tmp("build_native_signals");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int {\n\
           let work: Channel<int> = Channel.new();\n\
           let sig = signals();\n\
           spawn(fn() { var i = 0; while (i < 3) { send(work, i); i = i + 1; } });\n\
           match (recv(work)) { Option.Some(x) => print(\"work \" + to_string(x)), Option.None => { } }\n\
           print(\"ready\");\n\
           let chs: [Channel<int>] = [work, sig];\n\
           var go = true;\n\
           while (go) {\n\
             let idx = select(chs);\n\
             if (idx == 0) { match (recv(work)) { Option.Some(x) => print(\"work \" + to_string(x)), Option.None => { } } }\n\
             else { match (recv(sig)) { Option.Some(n) => { print(\"signal \" + to_string(n) + \": shutdown\"); go = false; }, Option.None => { go = false; } } }\n\
           }\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native signals ok\n{err}");

    // Corre el binario y ESPERA su "ready" (impreso tras instalar los handlers de señal Y tras
    // consumir el primer item de trabajo) antes de mandar SIGTERM: un sleep fijo era flaky bajo la
    // carga paralela de la suite (la señal llegaba antes del handler → acción por defecto → el
    // proceso moría sin el apagado ordenado); y con la señal justo tras "ready", el `select` podía
    // salir por la señal antes de que la trabajadora enviara nada (M168: cazado en CI).
    let mut child = Command::new(&bin).stdout(std::process::Stdio::piped()).spawn().expect("lanza el nativo");
    use std::io::{BufRead, Read as _};
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut s = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break; // EOF prematuro: el proceso murió; las aserciones de abajo lo reportan
        }
        let ready = line.contains("ready");
        s.push_str(&line);
        if ready {
            break;
        }
    }
    let pid = child.id().to_string();
    let _ = Command::new("kill").args(["-TERM", &pid]).status();
    let mut rest = String::new();
    let _ = reader.read_to_string(&mut rest);
    s.push_str(&rest);
    let _ = child.wait();
    assert!(s.contains("signal 15: shutdown"), "SIGTERM → apagado ordenado\nsalida:\n{s}");
    assert!(s.contains("work 0"), "procesó al menos un item de trabajo\n{s}");
}

#[test]
fn build_native_string_channel_matches_the_vm() {
    // `ray build --native` de un programa que manda STRINGS por un canal y una Task<string>: el valor
    // viaja como repr Send (Arc<str>) al cruzar el hilo y se convierte de vuelta a Rc<str> al recibir.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native canal string: rustc no disponible");
        return;
    }
    let base = tmp("build_native_chstr");
    std::fs::write(
        base.join("prog.ray"),
        "fn saluda(n: string) -> string { \"hola \" + n }\n\
         fn main() -> int {\n\
           let ch: Channel<string> = Channel.new();\n\
           spawn(fn() { send(ch, \"mundo\"); send(ch, \"raylang\"); close(ch); });\n\
           var go = true;\n\
           while (go) { match (recv(ch)) { Option.Some(s) => print(saluda(s)), Option.None => { go = false; } } }\n\
           let t: Task<string> = spawn(fn() -> string { saluda(\"tarea\") });\n\
           print(join(t));\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native canal string ok\n{err}");

    let expected = "hola mundo\nhola raylang\nhola tarea\n";
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM");
    for _ in 0..5 {
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(String::from_utf8_lossy(&native.stdout), expected, "nativo ≡ VM (canal de string)");
    }
}

#[test]
fn build_native_release_produces_correct_binary() {
    // `ray build --native --release` usa el tier agresivo (opt3+lto+cgu1; portable desde rayffi #216):
    // compila más lento, pero el binario da la MISMA salida que el default y la VM (solo cambia rustc).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native --release: rustc no disponible");
        return;
    }
    let base = tmp("build_native_release");
    std::fs::write(base.join("prog.ray"), "fn main() -> int { print(2 + 3 * 4); 0 }\n").unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "--release", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native --release sale 0\nstdout={out}\nstderr={err}");
    assert!(out.contains("(release: opt3+lto)"), "reporta el tier release, sin target-cpu\n{out}");
    assert!(bin.is_file(), "el binario existe");
    let native = Command::new(&bin).output().expect("corre el binario release");
    assert_eq!(String::from_utf8_lossy(&native.stdout).trim(), "14", "2 + 3*4 = 14");
}

#[test]
fn build_native_sized_integers_dont_corrupt_the_prelude() {
    // Regresión: un módulo con literales `u64` (aquí `poly1305`, importado) se desplaza a una banda de
    // líneas por el loader; el prelude se inyecta con SUS líneas. Antes del fix, un literal u64 podía caer
    // en la misma (línea, col) que un literal `int` del prelude (p. ej. el `17` de `string#hash`), y la
    // lowering de uint por posición lo envolvía como u64 → `string#hash` no compilaba en Rust. Con el
    // prelude en su banda disjunta, esto no ocurre: poly1305 (crypto con u64) transpila y ≡ VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native poly1305: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web/poly1305_demo.ray");
    let base = tmp("build_native_u64");
    let bin = base.join(format!("poly_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de poly1305 sale 0\nstdout={out}\nstderr={err}");
    assert!(bin.is_file(), "el binario nativo existe");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "poly1305 nativo ≡ VM");
    assert!(!native_out.trim().is_empty(), "el MAC no es vacío\n{native_out}");
}

#[test]
fn build_native_json_con_map_coincide_con_la_vm() {
    // `ray build --native` de un serializador JSON: el enum `Json` tiene una variante `JObject(Map<
    // string, Json>)`. El transpiler emite el `RayShow` de TODOS los enums (aunque no se impriman); el
    // de `Json` recurre al del Map, así que necesita `impl RayShow for Map` (`Map{k: v}`, ordenado). Sin
    // él, rustc no compilaba. La salida (stringify canónico) debe coincidir byte a byte con la VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native json: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web/json_demo.ray");
    let base = tmp("build_native_json");
    let bin = base.join(format!("json_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de json sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "json nativo ≡ VM");
    assert!(native_out.contains("\"nombre\":\"raylang\""), "serializa el objeto\n{native_out}");
}

#[test]
fn build_native_protobuf_with_byte_concat_matches_the_vm() {
    // `ray build --native` de un codec protobuf: usa concatenación de bytes (`b1 + b2`) por doquier.
    // Antes rustc fallaba (`cannot add Rc<[u8]> to Rc<[u8]>`); ahora `a + b` baja a un concat de slices.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native protobuf: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web/protobuf_demo.ray");
    let base = tmp("build_native_protobuf");
    let bin = base.join(format!("pb_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de protobuf sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "protobuf nativo ≡ VM");
}

#[test]
fn build_native_url_con_override_y_utf8_coincide_con_la_vm() {
    // `ray build --native` de un codec URL: (1) redefine `get_or` (2 args) — el builtin del prelude no debe
    // taparlo; (2) recorre strings con `len`/`s[i]` sobre UTF-8 multibyte (`más`, `ñ`) — `len` debe contar
    // CARACTERES, no bytes. Ambos eran bugs; la salida (encode/decode) debe casar con la VM byte a byte.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native url: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web/url_demo.ray");
    let base = tmp("build_native_url");
    let bin = base.join(format!("url_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de url sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "url nativo ≡ VM");
    assert!(native_out.contains("hola mundo & más"), "decodifica UTF-8\n{native_out}");
}

#[test]
fn build_native_http_with_unreachable_tls_matches_the_vm() {
    // `ray build --native` de un cliente HTTP: importa el módulo `http`, que trae funciones TLS
    // (`std::net::tls_connect`) fuera del subconjunto. Antes rustc fallaba por la llamada colgante,
    // aunque el demo habla HTTP PLANO y nunca alcanza TLS. Ahora la función no soportada se emite como
    // stub que panica → compila, y como el flujo real no la llama, la salida ≡ VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native http: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web/http_demo.ray");
    let base = tmp("build_native_http");
    let bin = base.join(format!("http_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de http sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "http nativo ≡ VM (TLS no alcanzado)");
}

#[test]
fn build_native_closures_with_mutable_state_match_the_vm() {
    // `ray build --native` de closures con ESTADO mutable (patrón contador: `var n` que la closure
    // incrementa entre llamadas, y contadores independientes). Antes rustc fallaba (`cannot assign to
    // captured variable in a Fn closure`); ahora la var capturada+mutada vive en Rc<RefCell> (B1) →
    // la salida (contadores, captura transitiva) coincide con la VM byte a byte.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native closures: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/stdlib/closures.ray");
    let base = tmp("build_native_closures");
    let bin = base.join(format!("cl_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de closures sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "closures con estado nativo ≡ VM");
    // Contadores independientes: c1 llega a 4 mientras c2 arranca en 1.
    assert!(native_out.contains("4"), "el contador llega a 4\n{native_out}");
}

#[test]
fn build_native_iterators_match_the_vm() {
    // `ray build --native` del ejemplo COMPLETO de iteradores (B2): `impl Iterator<T>` de usuario
    // recorrido con `for`, más los adaptadores del prelude — escalares (`.iter()`/`range`/`.map()`/
    // `.filter()`/`.take()`/`.skip()`/`.sum()`) Y los que entregan TUPLAS (`.enumerate()`/`.zip()`). Antes
    // fallaba; ahora baja a un `loop` que llama `next` hasta `None` (con destructuración de tupla en los
    // `enumerate`/`zip`, que la inferencia genérica resuelve a través de la cadena de adaptadores). La
    // salida coincide con la VM byte a byte.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native iteradores: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/stdlib/iterador.ray");
    let base = tmp("build_native_iter");
    let bin = base.join(format!("iter_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de iteradores sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "iteradores nativo ≡ VM");
    assert!(native_out.contains("fib:"), "corre el iterador de Fibonacci\n{native_out}");
}

#[test]
fn build_native_warns_about_stubbed_functions() {
    // H7: una función cuyo cuerpo cae fuera del subconjunto (aquí una función guardada en un
    // `var` que cruza a `spawn` —la de un `let` se soporta desde ray-sublime #584—; el patrón de struct que usaba este test se soporta desde
    // rayhotel #489 y la guarda `if` desde M287) se emite
    // como stub que panica. Antes el build decía "ok" en silencio y el binario moría en runtime si la
    // llamaba. Ahora AVISA (nombre + motivo) al compilar; el binario sigue compilando y corre si no llama
    // a la función stubbeada. Oráculo del camino feliz: main no la llama → nativo ≡ VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native aviso stub: rustc no disponible");
        return;
    }
    let base = tmp("build_native_stub_warn");
    std::fs::write(
        base.join("prog.ray"),
        "fn g() -> int {\n\
           var f = fn() -> int { 3 };\n\
           let t = spawn(fn() -> int { f() });   // una función en un `var` cruza a spawn: g se stubbea\n\
           join(t)\n\
         }\n\
         fn main() -> int { print(\"ok\"); 0 }  // NO llama a g → el binario corre bien\n",
    )
    .unwrap();
    let bin = base.join(format!("sw_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native con stub sale 0\nstdout={out}\nstderr={err}");
    // El aviso nombra la función stubbeada y su motivo.
    assert!(err.contains("not supported in the native subset"), "avisa del stub: {err}");
    assert!(err.contains("g:") && err.contains("cannot cross threads in the native backend"), "nombra la función y el motivo: {err}");
    // El binario compila y corre (no toca el stub) idéntico a la VM.
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "camino feliz nativo ≡ VM");
    assert_eq!(native_out, "ok\n", "corre main\n{native_out}");
    // M273 (raystream [13]): con `--no-stubs` el mismo build es un ERROR (65) que nombra la función.
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "--no-stubs", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 65, "--no-stubs rechaza el stub\n{err}");
    assert!(err.contains("--no-stubs: refusing to emit stubs") && err.contains("g:"), "{err}");
    // M346 (rayauth R20): en `--release` el stub es error POR DEFECTO (un binario de producción no
    // lleva minas), con la salida explicada; `--allow-stubs` recupera el comportamiento de dev.
    // (Se corta antes de compilar nada, así que no cuesta un build de release.)
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "--release", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 65, "--release rechaza el stub\n{err}");
    assert!(
        err.contains("a release build does not ship stubs (pass --allow-stubs to accept the runtime panic): refusing to emit stubs"),
        "{err}"
    );
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "--release", "--allow-stubs", "--without", "mimalloc,ahash,fibers", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "--allow-stubs compila el release con el stub\n{err}");
    assert!(err.contains("not supported in the native subset") && !err.contains("refusing"), "{err}");
}

#[test]
fn build_native_nested_generic_literals_transpile() {
    // H9: `type_of` de un literal de struct/enum genérico descartaba los args de tipo → un acceso
    // ANIDADO (`b.v.v` con `Box<Box<[int]>>`) no podía sustituir el param y fallaba con "campo
    // desconocido en T", donde la VM funciona. Ahora se infieren los args desde los campos/payload.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native genéricos anidados: rustc no disponible");
        return;
    }
    let base = tmp("build_native_generic_nested");
    std::fs::write(
        base.join("prog.ray"),
        "struct Box<T> { v: T }\n\
         enum Caja<T> { Llena(T), Vacia }\n\
         fn main() -> int {\n\
           let b = Box { v: Box { v: [1, 2, 3] } };  // struct genérico anidado\n\
           print(to_string(b.v.v[2]));                // 3\n\
           let c = Caja.Llena(Box { v: [7, 8, 9] });  // enum genérico con payload struct\n\
           let total = match (c) { Caja.Llena(x) => x.v[0] + x.v[2], Caja.Vacia => 0 };\n\
           print(to_string(total));                    // 16\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("gn_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native genéricos anidados sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "literales genéricos anidados nativo ≡ VM");
    assert_eq!(native_out, "3\n16\n", "los valores esperados\n{native_out}");
}

#[test]
fn build_native_prelude_override_wins_over_the_builtin() {
    // H3: si el usuario redefine una función del prelude (`sort`), su versión GANA sobre el builtin
    // interceptado, como en la VM (M7.3). Antes el sitio de llamada bajaba a `__ray_sort` (el builtin)
    // aunque la def del usuario se emitiera → divergencia silenciosa. Se prueban ambas formas: llamada
    // prefija `sort(a)` y UFCS `a.sort()` (el receptor va como primer arg). Oráculo: nativo ≡ VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native override: rustc no disponible");
        return;
    }
    let base = tmp("build_native_override");
    std::fs::write(
        base.join("prog.ray"),
        "fn sort(xs: [int]) -> [int] {\n\
           // 'sort' del usuario: NADA que ver con el orden; devuelve un arreglo marcador.\n\
           var ys: [int] = [];\n\
           ys.push(7);\n\
           ys.push(8);\n\
           ys\n\
         }\n\
         fn main() -> int {\n\
           let a = [3, 1, 2];\n\
           let b = sort(a);      // prefija\n\
           let c = a.sort();     // UFCS (receptor primer arg) → misma función del usuario\n\
           print(to_string(b[0]));   // 7 (del usuario), no 1 (el sort real)\n\
           print(to_string(c[1]));   // 8\n\
           print(to_string(b.len())); // 2, no 3\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("ovr_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native override sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "override del prelude nativo ≡ VM");
    assert_eq!(native_out, "7\n8\n2\n", "usa la 'sort' del usuario, no el builtin\n{native_out}");
}

#[test]
fn build_native_builtin_real_no_se_tapa_y_closure_local_si() {
    // H3 (semántica completa): tres reglas que el nativo debe compartir con la VM.
    // (1) Redefinir un builtin de la tabla `BUILTINS` (`to_string`) es error de TIPOS (el programa
    //     nunca llega al transpilador) — no hay divergencia posible por esa vía.
    // (2) Un CLOSURE local homónimo de un builtin de tabla sí lo tapa y gana en ambos motores
    //     (el compilador de la VM mira `name_is_variable` antes que el builtin).
    // (3) Un wrapper del prelude (`trim`) redefinido: el override gana en llamada prefija; el UFCS
    //     `s.trim()` resuelve al builtin-método en ambos motores (asimetría propia de la VM, espejada).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native builtin real: rustc no disponible");
        return;
    }
    let base = tmp("build_native_builtin_real");

    // (1) redefinir un builtin de tabla → error de tipos, mismo mensaje por ambos caminos.
    std::fs::write(
        base.join("redef.ray"),
        "fn to_string(x: int) -> string { \"USER\" }\nfn main() -> int { 0 }\n",
    )
    .unwrap();
    let (_o, err, code) = ray(&base, &["build", "redef.ray", "--native", "-o", "no_bin"]);
    assert_eq!(code, 65, "redefinir un builtin de tabla es error de tipos\n{err}");
    assert!(
        err.contains("is a language builtin and cannot be redefined"),
        "el mensaje del checker\n{err}"
    );

    // (2) + (3): closure local homónimo + override de prelude con UFCS. Oráculo: nativo ≡ VM.
    std::fs::write(
        base.join("prog.ray"),
        "fn trim(s: string) -> string { s + \"!\" }\n\
         fn main() -> int {\n\
           let to_string = fn(x: int) -> string { \"USER\" };\n\
           print(to_string(42));      // el closure local tapa al builtin de tabla\n\
           print(trim(\"  hola  \"));   // prefija: gana el override del usuario\n\
           print(\"  x  \".trim());     // UFCS: resuelve al builtin-método (como la VM)\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("bi_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native builtin real sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "closure local + override + UFCS nativo ≡ VM");
    assert_eq!(native_out, "USER\n  hola  !\nx\n", "las tres resoluciones esperadas\n{native_out}");
}

#[test]
fn build_native_rust_keyword_identifiers_dont_break_rustc() {
    // H5: un identificador LEGAL de raylang puede ser palabra reservada de Rust (`type`, `loop`, `move`,
    // `mut`, `ref`, `where`) como variable, parámetro o CAMPO de struct. Antes generaba Rust inválido
    // (`let loop = …`, `struct Cfg { type: i64 }`) → rustc rechazaba código raylang perfectamente válido.
    // Ahora `mangle` los emite como raw identifiers (`r#type`) de forma consistente. Oráculo: nativo ≡ VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native keywords: rustc no disponible");
        return;
    }
    let base = tmp("build_native_kw");
    std::fs::write(
        base.join("prog.ray"),
        "struct Cfg { type: int, ref: int }\n\
         @derive(Show)\n\
         enum St { type, ref(int) }\n\
         fn twice(move: int) -> int {\n\
           let loop = move + move;\n\
           loop\n\
         }\n\
         fn val_of(s: St) -> int {\n\
           match (s) {\n\
             St.type => 0,\n\
             St.ref(n) => n,\n\
           }\n\
         }\n\
         fn main() -> int {\n\
           let where = 5;\n\
           let gen = 1;                   // keyword de la edition 2024 (la de AMBOS caminos de build)\n\
           var mut = twice(where) - gen + 1; // 10\n\
           let c = Cfg { type: 3, ref: 4 };\n\
           mut = mut + c.type + c.ref;     // 10 + 3 + 4 = 17\n\
           let plus1 = fn(loop: int) -> int { loop + 1 };  // closure con param keyword\n\
           mut = plus1(mut);               // 18\n\
           let e = St.ref(7);\n\
           print(to_string(mut + val_of(e)));  // 18 + 7 = 25\n\
           print(e.show());                // '@derive(Show)': 'St.ref(7)' (nombre ORIGINAL, no r#ref)\n\
           // M269 (ray-sublime #98): la DECLARACIÓN del `for` también se escapa (rango, arreglo,\n\
           // mapa (k, v), chars de string y split).\n\
           var acc = 0;\n\
           for where in 0..3 { acc = acc + where; }\n\
           for use in [4, 5] { acc = acc + use; }\n\
           var m: Map<string, int> = Map.new();\n\
           m.insert(\"a\", 1);\n\
           for (type, loop) in m { acc = acc + loop; }\n\
           for mod in \"xy\" { if (mod == 'x') { acc = acc + 100; } }\n\
           for async in \"a,b\".split(\",\") { acc = acc + 1000; }\n\
           print(to_string(acc));           // 3 + 9 + 1 + 100 + 2000 = 2113\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("kw_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native con keywords sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "keywords de Rust como identificadores nativo ≡ VM");
    assert_eq!(native_out, "25\nSt.ref(7)\n2113\n", "el valor esperado (incl. show con nombre original y los for con keywords)\n{native_out}");
}

#[test]
fn build_native_self_referential_assignment_doesnt_double_borrow_the_refcell() {
    // H4/H8: una asignación indexada/de campo cuyo índice, receptor o RHS lee la MISMA colección
    // (`a[a.len()-1] = a[0]`, `p.x = p.x + 1`, `w.push(w[0]+w[1])`) generaba antes
    // `a.borrow_mut()[a.borrow().len()-1] = …` → panic de RefCell (doble borrow) donde la VM funciona.
    // Ahora los tres operandos se izan a temporales en el orden de la VM. Oráculo: nativo ≡ VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native doble-borrow: rustc no disponible");
        return;
    }
    let base = tmp("build_native_double_borrow");
    std::fs::write(
        base.join("prog.ray"),
        "struct P { x: int, y: int }\n\
         fn main() -> int {\n\
           var a: [int] = [10, 20, 30];\n\
           a[a.len() - 1] = a[0];        // índice lee el mismo arreglo\n\
           a[0] = a[a.len() - 1] + a[1]; // índice y RHS leen el mismo arreglo\n\
           print(to_string(a[0]));       // 10 + 20 = 30\n\
           print(to_string(a[2]));       // 10\n\
           var p: P = P { x: 5, y: 7 };\n\
           p.x = p.x + p.y;              // campo autoreferente\n\
           print(to_string(p.x));        // 12\n\
           var w: [int] = [3, 4];\n\
           w.push(w[0] + w[1]);          // push lee el mismo arreglo\n\
           print(to_string(w[2]));       // 7\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("db_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native doble-borrow sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert!(native.status.success(), "el binario no panica: {}", String::from_utf8_lossy(&native.stderr));
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "asignación autoreferente nativo ≡ VM");
    assert_eq!(native_out, "30\n10\n12\n7\n", "los valores esperados\n{native_out}");
}

#[test]
fn build_native_self_referential_map_doesnt_double_borrow_the_refcell() {
    // H4, la CLASE completa (revisión post-lote): la misma auto-referencia sobre un Map —
    // `m.insert(k, m.get_or(k,0)+1)`, `m.add_to(k, m.get_or(k,0))`, `m.remove(m.keys()[0])` —
    // evaluaba clave/valor/delta DENTRO del borrow_mut() → panic de RefCell donde la VM funciona.
    // Ahora se izan a temporales `__rt_*` antes del borrow, en el orden de la VM. Oráculo: nativo ≡ VM.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native map doble-borrow: rustc no disponible");
        return;
    }
    let base = tmp("build_native_map_double_borrow");
    std::fs::write(
        base.join("prog.ray"),
        "fn main() -> int {\n\
           var m: Map<string, int> = Map.new();\n\
           m.insert(\"a\", 1);\n\
           m.insert(\"a\", m.get_or(\"a\", 0) + 1);   // clave/valor leen el mismo map -> 2\n\
           m.add_to(\"a\", m.get_or(\"a\", 0));       // el delta lee el mismo map -> 4\n\
           print(to_string(m.get_or(\"a\", 0)));\n\
           let r = m.remove(m.keys()[0]);         // la clave lee el mismo map\n\
           match (r) {\n\
             Option.Some(v) => print(to_string(v)),\n\
             Option.None => print(\"none\"),\n\
           }\n\
           print(to_string(m.len()));\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("mdb_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native map doble-borrow sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert!(native.status.success(), "el binario no panica: {}", String::from_utf8_lossy(&native.stderr));
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "Map autoreferente nativo ≡ VM");
    assert_eq!(native_out, "4\n4\n0\n", "los valores esperados\n{native_out}");
}

#[test]
fn build_native_ffi_libc_libm_coincide_con_la_vm() {
    // `ray build --native` con FFI (M41): `extern "m"/"c" { … }` → declaraciones `extern "C"` + wrappers
    // que marshalan (string→char*, etc.). rustc enlaza libm (`#[link(name="m")]`) y libc (implícita). Las
    // llamadas a `sqrt`/`pow`/`abs`/`strlen`/`atoi` dan el MISMO resultado que la VM (que usa dlopen/dlsym).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native ffi: rustc no disponible");
        return;
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/ffi/libm.ray");
    let base = tmp("build_native_ffi");
    let bin = base.join(format!("ffi_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) =
        ray(&base, &["build", src.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native de ffi sale 0\nstdout={out}\nstderr={err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", src.to_str().unwrap()]);
    assert_eq!(native_out, vm_out, "ffi nativo ≡ VM");
    assert!(native_out.contains("1.4142135623730951"), "sqrt(2) por libm\n{native_out}");
    assert!(native_out.contains("10"), "strlen(\"hola mundo\") por libc\n{native_out}");
}

#[test]
fn build_native_tcp_server_echoes() {
    // `ray build --native` de un servidor TCP: escucha en un puerto libre (lo imprime), acepta una
    // conexión, lee y hace ECO con un prefijo. El TEST hace de cliente (std::net) y verifica el round-trip.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native servidor TCP: rustc no disponible");
        return;
    }
    let base = tmp("build_native_tcp");
    std::fs::write(
        base.join("prog.ray"),
        "import std/net;\n\
         fn main() -> int {\n\
           let l = match (net.tcp_listen(\"127.0.0.1\", 0)) { Result.Ok(h) => h, Result.Err(e) => 0 - 1 };\n\
           print(to_string(net.local_port(l)));\n\
           let c = match (net.tcp_accept(l)) { Result.Ok(h) => h, Result.Err(e) => 0 - 1 };\n\
           let m = match (net.socket_read(c)) { Result.Ok(s) => s, Result.Err(e) => \"ERR\" };\n\
           let _ = net.socket_write(c, \"eco: \" + m);\n\
           let _ = close(c); let _ = close(l);\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("srv{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native servidor TCP ok\n{err}");

    // Lanza el servidor y lee su puerto de stdout (primera línea).
    use std::io::{BufRead, BufReader, Read, Write};
    let mut srv = Command::new(&bin).stdout(std::process::Stdio::piped()).spawn().expect("lanza el servidor");
    let mut sout = BufReader::new(srv.stdout.take().unwrap());
    let mut port_line = String::new();
    sout.read_line(&mut port_line).expect("lee el puerto");
    let port: u16 = port_line.trim().parse().expect("puerto numérico");

    // El TEST es el cliente: conecta, envía, lee el eco.
    let mut cli = std::net::TcpStream::connect(("127.0.0.1", port)).expect("conecta");
    cli.write_all(b"hola").expect("envía");
    let mut resp = Vec::new();
    cli.read_to_end(&mut resp).expect("lee la respuesta");
    assert_eq!(String::from_utf8_lossy(&resp), "eco: hola", "el servidor hace eco con prefijo");
    let _ = srv.wait();
}

#[test]
fn build_native_udp_echoes() {
    // `ray build --native` de un servidor UDP: bind en un puerto libre (imprime el puerto vía
    // net.local_port), recibe un datagrama y responde al remitente. El TEST hace de cliente (UdpSocket).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native UDP: rustc no disponible");
        return;
    }
    let base = tmp("build_native_udp");
    std::fs::write(
        base.join("prog.ray"),
        "import std/net;\n\
         fn main() -> int {\n\
           let b = __udp_bind(\"127.0.0.1\", 0);\n\
           let h = match (parse_int(b[1])) { Option.Some(x) => x, Option.None => 0 - 1 };\n\
           print(to_string(net.local_port(h)));\n\
           let r = __udp_recv_from(h);\n\
           let host = match (from_utf8(r[1])) { Result.Ok(s) => s, Result.Err(e) => \"\" };\n\
           let port = match (parse_int(match (from_utf8(r[2])) { Result.Ok(s) => s, Result.Err(e) => \"0\" })) { Option.Some(n) => n, Option.None => 0 };\n\
           let _ = __udp_send_to(h, host, port, r[3]);\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("srv{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native UDP ok\n{err}");

    use std::io::{BufRead, BufReader};
    let mut srv = Command::new(&bin).stdout(std::process::Stdio::piped()).spawn().expect("lanza el servidor UDP");
    let mut sout = BufReader::new(srv.stdout.take().unwrap());
    let mut port_line = String::new();
    sout.read_line(&mut port_line).expect("lee el puerto");
    let port: u16 = port_line.trim().parse().expect("puerto numérico");

    // El TEST es el cliente UDP: envía un datagrama y espera el eco.
    let cli = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind cliente");
    cli.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
    cli.send_to(b"hola udp", ("127.0.0.1", port)).expect("envía");
    let mut buf = [0u8; 64];
    let (n, _) = cli.recv_from(&mut buf).expect("recibe el eco");
    assert_eq!(&buf[..n], b"hola udp", "el servidor hace eco del datagrama");
    let _ = srv.wait();
}

#[test]
fn test_subcomando_runs_las_tests() {
    let base = tmp("test");
    std::fs::write(
        base.join("suite.ray"),
        "@test\nfn pasa() -> bool { true }\n@test\nfn fails() -> bool { false }\nfn main() -> int { 0 }\n",
    )
    .unwrap();
    let (out, _err, code) = ray(&base, &["test", "suite.ray"]);
    assert!(out.contains("pasa") && out.contains("fails"), "informa ambas tests\n{out}");
    assert_eq!(code, 1, "hubo fallos → exit 1 (M101)");
    // Filtro por subcadena: solo la que pasa.
    let (out, _err, code) = ray(&base, &["test", "suite.ray", "pasa"]);
    assert!(out.contains("pasa") && !out.contains("FALLO"), "el filtro deja solo 'pasa'\n{out}");
    assert_eq!(code, 0);
}

#[test]
fn help_y_version() {
    let cwd = std::env::temp_dir();
    let (out, _err, code) = ray(&cwd, &["help"]);
    assert_eq!(code, 0);
    assert!(out.contains("Usage: ray") && out.contains("new") && out.contains("build"), "{out}");
    let (out, _err, code) = ray(&cwd, &["version"]);
    assert_eq!(code, 0);
    assert!(out.contains("raylang 1."), "la versión del lenguaje\n{out}");
}

#[test]
fn compat_legacy_flags() {
    let base = tmp("legacy");
    std::fs::write(base.join("p.ray"), "fn main() -> int { 7 }\n").unwrap();
    // La interfaz previa por flags sigue funcionando (un `<archivo>` directo, y --vm).
    assert_eq!(ray(&base, &["p.ray"]).2, 7, "raylang <file> direct");
    assert_eq!(ray(&base, &["--vm", "p.ray"]).2, 7, "raylang --vm <file>");
}

// ── M39b: el manifiesto ray.toml dirige build/run/test ───────────────────────────────

/// Crea un proyecto con un `ray.toml` a medida y un archivo de entrada.
fn project(name: &str, manifest: &str, entry_rel: &str, entry_src: &str) -> std::path::PathBuf {
    let root = tmp(name);
    std::fs::write(root.join("ray.toml"), manifest).unwrap();
    let entry = root.join(entry_rel);
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::fs::write(entry, entry_src).unwrap();
    root
}

#[test]
fn build_and_run_use_the_manifest_entry() {
    let root = project(
        "manifest_entry",
        "[package]\nname = \"miapp\"\nversion = \"2.0.0\"\nentry = \"src/arranque.ray\"\n",
        "src/arranque.ray",
        "fn main() -> int { print(\"arranque\"); 5 }\n",
    );
    // build: banner con nombre+versión (a stderr) y compila la entry del manifiesto.
    let (out, err, code) = ray(&root, &["build"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("compiling miapp v2.0.0"), "banner del project\n{err}");
    assert!(out.contains("arranque.ray") && out.contains("compiles"), "{out}");
    // run: ejecuta la entry del manifiesto (sin pasar archivo).
    let (out, _err, code) = ray(&root, &["run"]);
    assert!(out.contains("arranque"), "{out}");
    assert_eq!(code, 5, "el exit es el int de main");
}

#[test]
fn run_climbs_to_root_from_a_subdirectory() {
    let root = project(
        "manifest_subdir",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
        "src/main.ray",
        "fn main() -> int { print(\"root\"); 0 }\n",
    );
    // Ejecutar desde src/: el CLI sube buscando ray.toml (como cargo/git).
    let (out, _err, code) = ray(&root.join("src"), &["run"]);
    assert!(out.contains("root"), "encuentra el project subiendo\n{out}");
    assert_eq!(code, 0);
}

#[test]
fn dependency_unreachable_fails_to_download() {
    // M39c-2a: una dependencia declarada se descarga en `run`/`build`; si no se puede clonar
    // (aquí, una ruta local inexistente → fallo rápido y offline), es error de compilación.
    let root = project(
        "manifest_deps",
        "[package]\nname = \"condeps\"\nversion = \"0.1.0\"\n\n[dependencies]\ngeo = \"git+file:///no/existe/geo@v1\"\n",
        "src/main.ray",
        "fn main() -> int { 0 }\n",
    );
    let (_out, err, code) = ray(&root, &["run"]);
    assert_eq!(code, 65, "one dependency inalcanzable abort\n{err}");
    assert!(err.contains("geo") && err.contains("clone"), "error claro de descarga\n{err}");
}

#[test]
fn manifest_malformed_fails_clearly() {
    let root = tmp("manifest_bad");
    std::fs::write(root.join("ray.toml"), "[package]\nname = sinComillas\n").unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.ray"), "fn main() -> int { 0 }\n").unwrap();
    let (_out, err, code) = ray(&root, &["build"]);
    assert_eq!(code, 65, "un ray.toml mal formado es error de compilación\n{err}");
    assert!(err.contains("ray.toml:2"), "el error trae la línea\n{err}");
}

// ── M39c-1: la caché `.ray-deps/` es raíz de módulos (un paquete = una cápsula) ──────

/// Escribe un paquete `nombre` en la caché `.ray-deps/` del proyecto `raiz`, con su `mod.ray`.
fn dep(root: &std::path::Path, name: &str, mod_ray: &str) {
    let d = root.join(".ray-deps").join(name);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("mod.ray"), mod_ray).unwrap();
}

#[test]
fn dependency_from_ray_deps_is_importable() {
    let root = project(
        "dep_import",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngeo = \"git+https://x/geo@v1\"\n",
        "src/main.ray",
        "from geo import duplicate;\nfn main() -> int { print(duplicate(21)); 0 }\n",
    );
    dep(&root, "geo", "pub fn duplicate(x: int) -> int { x * 2 }\n");
    // La dependencia está en la caché → el loader la encuentra y `from geo import` funciona.
    let (out, err, code) = ray(&root, &["run"]);
    assert!(out.contains("42"), "uses la función de la dependency\n{out}\n{err}");
    assert_eq!(code, 0);
    // Y como está presente, NO se avisa de dependencia sin descargar.
    assert!(!err.contains("sin descargar"), "no must avisar de one dep presente\n{err}");
}

#[test]
fn dependency_qualified_and_capsule_protects_internals() {
    let root = project(
        "dep_capsule",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        "src/main.ray",
        "import geo;\nfn main() -> int { print(geo.triplicar(10)); 0 }\n",
    );
    // El paquete geo es una cápsula que usa su propio submódulo interno.
    dep(
        &root,
        "geo",
        "from geo/internal import triple;\npub fn triplicar(x: int) -> int { triple(x) }\n",
    );
    std::fs::write(
        root.join(".ray-deps/geo/internal.ray"),
        "pub fn triple(x: int) -> int { x * 3 }\n",
    )
    .unwrap();
    // Acceso calificado a la cara pública del paquete.
    let (out, err, code) = ray(&root, &["run"]);
    assert!(out.contains("30"), "geo.triplicar via su internal\n{out}\n{err}");
    assert_eq!(code, 0);

    // La app NO puede alcanzar el submódulo interno del paquete (enforcement de cápsula, M11.6b).
    std::fs::write(
        root.join("src/main.ray"),
        "import geo/internal;\nfn main() -> int { print(geo.internal.triple(5)); 0 }\n",
    )
    .unwrap();
    let (_o, err, code) = ray(&root, &["run"]);
    assert_eq!(code, 65, "alcanzar el internal de one dependency es error\n{err}");
    assert!(err.contains("internal to capsule 'geo'"), "{err}");
}

#[test]
fn lo_local_tapa_a_la_dependency_del_same_name() {
    let root = project(
        "dep_shadow",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        "src/main.ray",
        "from util import greeting;\nfn main() -> int { print(greeting()); 0 }\n",
    );
    // Módulo local `util` en el proyecto...
    std::fs::write(root.join("src/util.ray"), "pub fn greeting() -> int { 1 }\n").unwrap();
    // ...y una dependencia `util` homónima en la caché.
    dep(&root, "util", "pub fn greeting() -> int { 999 }\n");
    // El proyecto se busca antes que la caché: gana el módulo local.
    let (out, err, code) = ray(&root, &["run"]);
    assert!(out.contains("1") && !out.contains("999"), "lo local tapa a la dependency\n{out}\n{err}");
    assert_eq!(code, 0);
}

#[test]
fn doc_generates_markdown_of_the_public_surface() {
    let base = tmp("doc");
    let file = base.join("lib.ray");
    std::fs::write(
        &file,
        "/// Suma dos enteros.\npub fn sum(a: int, b: int) -> int { a + b }\n\nfn interna() -> int { 0 }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["doc", file.to_str().unwrap()]);
    assert_eq!(code, 0, "doc must salir 0\n{err}");
    assert!(out.contains("# lib.ray"), "encabezado con el name\n{out}");
    assert!(out.contains("### `fn sum(a: int, b: int) -> int`"), "signature\n{out}");
    assert!(out.contains("Suma dos enteros."), "el comment /// se documenta\n{out}");
    assert!(!out.contains("interna"), "los ítems privados no se documentan\n{out}");
}

#[test]
fn imports_the_system_stdlib() {
    // Un programa fuera del repo (dir temporal) puede `import std/math;` — la stdlib va EMBEBIDA en el
    // binario (M40.5), así que resuelve sin que `std/` exista en disco junto al programa.
    let base = tmp("std_import");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/math;\nfn main() -> int { print(math.gcd(48, 36)); print(math.is_prime(13)); 0 }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con import std/math must salir 0\n{err}");
    assert!(out.contains("12"), "gcd(48,36)=12\n{out}");
    assert!(out.contains("true"), "is_prime(13)\n{out}");
}

#[test]
fn stdlib_text_capitalizes_and_reverses() {
    let base = tmp("std_text");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/text;\nfn main() -> int { print(text.capitalize(\"hello\")); print(text.reverse(\"abc\")); print(text.count(\"aaaa\", \"aa\")); 0 }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con import std/text must salir 0\n{err}");
    assert!(out.contains("Hello"), "capitalize\n{out}");
    assert!(out.contains("cba"), "reverse\n{out}");
    assert!(out.contains("2"), "count no solapado\n{out}");
}

/// M66 — std/text de producción: `words` separa por whitespace (no solo espacio), `lines`
/// parte por `\n` tratando `\r\n` y el salto final, y `reverse`/`count` (reescritas a O(n))
/// conservan la semántica UTF-8/no-solapado.
#[test]
fn stdlib_text_words_y_lines() {
    let base = tmp("std_text_m66");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/text;\n\
         fn main() -> int {\n\
           let ws = text.words(\" a\\tb\\r\\nc \");\n\
           print(to_string(ws.len()) + \":\" + join(ws, \",\"));\n\
           let ls = text.lines(\"one\\r\\ndos\\ntres\\n\");\n\
           print(to_string(ls.len()) + \":\" + join(ls, \"|\"));\n\
           print(to_string(text.lines(\"\").len()));\n\
           print(to_string(text.lines(\"a\\n\\nb\").len()));\n\
           print(text.reverse(\"café\"));\n\
           print(to_string(text.count(\"ñoño\", \"ño\")));\n\
           0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con std/text M66 must salir 0\n{err}");
    assert!(out.contains("3:a,b,c"), "words por whitespace\n{out}");
    assert!(out.contains("3:one|dos|tres"), "lines con \\r\\n y salto final\n{out}");
    assert!(out.contains("éfac"), "reverse UTF-8 multibyte\n{out}");
    assert!(out.contains("\n2\n"), "count multibyte no solapado\n{out}");
}

#[test]
fn stdlib_sort_searches_and_deduplicates() {
    let base = tmp("std_sort");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/sort;\n\
         fn main() -> int {\n\
             print(sort.dedup([5, 2, 8, 2, 1, 8]));\n\
             print(sort.binary_search([1, 3, 5, 7, 9], 7));\n\
             print(sort.merge([1, 4], [2, 3, 5]));\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con import std/sort must salir 0\n{err}");
    assert!(out.contains("[1, 2, 5, 8]"), "dedup ordena y quita repetidos\n{out}");
    assert!(out.contains("Option.Some(3)"), "binary_search halla el índice\n{out}");
    assert!(out.contains("[1, 2, 3, 4, 5]"), "merge fusiona ordenado\n{out}");
}

#[test]
fn stdlib_encoding_hex_base64_url_json() {
    // M40.7a: librerías de encoding promovidas de examples/web/ a std/ (embebidas, fuente única).
    let base = tmp("std_enc");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/hex;\n\
         import std/base64;\n\
         import std/url;\n\
         import std/json;\n\
         fn main() -> int {\n\
             print(hex.hex_encode(bytes_of([255, 0, 171])));\n\
             print(base64.base64(\"hi\".to_bytes()));\n\
             print(url.url_encode(\"a b&c\"));\n\
             match (json.parse(\"{\\\"n\\\": 42}\")) {\n\
                 Result.Ok(j) => { print(json.stringify(j)); },\n\
                 Result.Err(e) => { print(e); },\n\
             }\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con imports de std encoding must salir 0\n{err}");
    assert!(out.contains("ff00ab"), "hex_encode\n{out}");
    assert!(out.contains("aGk="), "base64 de \"hi\"\n{out}");
    assert!(out.contains("a%20b%26c"), "url_encode\n{out}");
    assert!(out.contains("{\"n\":42}"), "json parse+stringify\n{out}");
}

/// M68.2 — `crypto.random_bytes(n)`: aleatoriedad criptográfica (CSPRNG del SO vía ring).
/// No determinista → prueba de propiedades: longitud exacta, n<=0 vacío, y dos tiradas de
/// 32 octetos distintas (iguales por azar = 2^-256).
#[test]
fn crypto_random_bytes_properties() {
    let base = tmp("crypto_rand");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/crypto;\n\
         fn main() -> int {\n\
             let a = crypto.random_bytes(32);\n\
             let b = crypto.random_bytes(32);\n\
             print(a.len());\n\
             print(crypto.random_bytes(0).len());\n\
             print(crypto.random_bytes(-5).len());\n\
             print(to_string(a) != to_string(b));\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con crypto.random_bytes must salir 0\n{err}");
    assert_eq!(out, "32\n0\n0\ntrue\n", "longitudes y no-repetición\n{out}");
}

#[test]
fn crypto_builtins_hashing_vectors() {
    // M43.5b: la cripto de producción (builtins vía ring) a nivel CLI. sha256/sha512/sha1/hmac_sha256
    // (bytes -> bytes; `to_string` de un bytes da su hex). Vectores NIST/RFC. (Antes esto probaba la std
    // cripto pura embebida, ahora des-embebida → solo ejemplos; los builtins la sustituyen.)
    let base = tmp("crypto_hash");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/crypto;\n\
         fn main() -> int {\n\
             print(to_string(crypto.sha256(\"abc\".to_bytes())));\n\
             print(to_string(crypto.sha512(\"\".to_bytes())));\n\
             print(to_string(crypto.hmac_sha256(\"\".to_bytes(), \"\".to_bytes())));\n\
             print(to_string(crypto.sha1(\"abc\".to_bytes())));\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con los builtins cripto must salir 0\n{err}");
    assert!(out.contains("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"), "sha256(abc)\n{out}");
    assert!(out.contains("cf83e1357eefb8bd"), "sha512(\"\")\n{out}");
    assert!(out.contains("b613679a0814d9ec772f95d778c35fc5ff1697c493715653c6c712144292c5ad"), "hmac_sha256(\"\",\"\")\n{out}");
    assert!(out.contains("a9993e364706816aba3e25717850c26c9cd0d89d"), "sha1(abc)\n{out}");
}

#[test]
fn stdlib_compression_roundtrip() {
    // M40.7c: compresión promovida a std/. deflate → std/inflate (namespacado en el ejemplo).
    let base = tmp("std_comp");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/inflate;\n\
         import std/deflate;\n\
         import std/huffman;\n\
         fn main() -> int {\n\
             let comp = deflate.deflate_raw(\"raylang raylang raylang comprime\".to_bytes());\n\
             match (inflate.inflate_raw(comp)) {\n\
                 Result.Ok(back) => { match (from_utf8(back)) {\n\
                     Result.Ok(s) => { print(s); }, Result.Err(e) => { print(e); },\n\
                 } }, Result.Err(e) => { print(e); },\n\
             }\n\
             match (huffman.huffman_decode(huffman.huffman_encode([65, 65, 66, 67]))) {\n\
                 Result.Ok(d) => { print(d); }, Result.Err(e) => { print(e); },\n\
             }\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con imports de std compresión must salir 0\n{err}");
    assert!(out.contains("raylang raylang raylang comprime"), "deflate→inflate roundtrip\n{out}");
    assert!(out.contains("[65, 65, 66, 67]"), "huffman roundtrip\n{out}");
}

#[test]
fn stdlib_text_regex_csv_toml() {
    // M40.7d: procesamiento de texto/datos (librerías puras de examples/stdlib/, hojas).
    let base = tmp("std_txt");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/regex;\n\
         import std/csv;\n\
         import std/toml;\n\
         fn main() -> int {\n\
             print(regex.find_all(\"[0-9]+\", \"a12b345c\"));\n\
             match (csv.parse_csv(\"a,b\\n1,2\")) {\n\
                 Result.Ok(rows) => { print(rows); }, Result.Err(e) => { print(e); },\n\
             }\n\
             match (toml.parse_toml(\"port = 8080\")) {\n\
                 Result.Ok(es) => { match (toml.toml_get(es, \"port\")) {\n\
                     Option.Some(v) => { print(toml.toml_show(v)); }, Option.None => { print(\"?\"); },\n\
                 } }, Result.Err(e) => { print(e); },\n\
             }\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con imports de std text must salir 0\n{err}");
    assert!(out.contains("[12, 345]"), "regex find_all\n{out}");
    assert!(out.contains("[[a, b], [1, 2]]"), "csv parse\n{out}");
    assert!(out.contains("8080"), "toml get\n{out}");
}

#[test]
fn stdlib_crypto_aead_and_protobuf() {
    // AEAD (chacha20-poly1305) de PRODUCCIÓN vía el builtin `ring` (M43.4) + protobuf (std, M40.7e).
    // seal → ct||tag (Option<bytes>), open verifica y descifra. Antes esto usaba la std cripto pura
    // embebida (des-embebida en M43.5b); el builtin la sustituye. Protobuf sigue siendo std embebida.
    let base = tmp("std_crypto");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/protobuf;\n\
         import std/crypto;\n\
         fn main() -> int {\n\
             let key = \"0123456789abcdef0123456789abcdef\".to_bytes();\n\
             let nonce = \"noncenonce12\".to_bytes();\n\
             match (crypto.chacha20poly1305_seal(key, nonce, \"\".to_bytes(), \"Hi\".to_bytes())) {\n\
                 Option.Some(ct) => {\n\
                     match (crypto.chacha20poly1305_open(key, nonce, \"\".to_bytes(), ct)) {\n\
                         Option.Some(pt) => { print(to_string(pt)); },\n\
                         Option.None => { print(\"auth\"); },\n\
                     }\n\
                 },\n\
                 Option.None => { print(\"seal-none\"); },\n\
             }\n\
             let w = protobuf.writer();\n\
             protobuf.write_varint(w, 1, 150);\n\
             print(to_string(protobuf.finish(w)));\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con el builtin AEAD + std/protobuf must salir 0\n{err}");
    assert!(out.contains("4869"), "aead seal→open roundtrip (hex de \"Hi\")\n{out}");
    assert!(out.contains("089601"), "protobuf varint field1=150\n{out}");
}

#[test]
fn stdlib_uuid_generates_and_validates() {
    // M40.7f: uuid_v4 usa random_int (no determinista); se valida el ROUNDTRIP (is_uuid_v4 es determinista).
    let base = tmp("std_uuid");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/uuid;\n\
         fn main() -> int {\n\
             print(uuid.is_uuid_v4(uuid.uuid_v4()));\n\
             print(uuid.is_uuid_v4(\"not-a-uuid\"));\n\
             print(uuid.uuid_v4().len());\n\
             0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con import std/uuid must salir 0\n{err}");
    assert!(out.contains("true"), "is_uuid_v4(uuid_v4()) roundtrip\n{out}");
    assert!(out.contains("false"), "is_uuid_v4 rejects basura\n{out}");
    assert!(out.contains("36"), "un uuid mide 36 chars\n{out}");
}

#[test]
fn ffi_llama_a_libm() {
    // M41.1: FFI. Un `extern "m" { … }` declara funciones de libm y se llaman como cualquier función.
    // Determinista (libm) → end-to-end por subproceso, motor de producto (VM).
    let base = tmp("ffi_libm");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "extern \"m\" {\n\
         \x20 fn sqrt(x: float) -> float;\n\
         \x20 fn pow(base: float, exp: float) -> float;\n\
         }\n\
         fn main() -> int {\n\
         \x20 if (sqrt(16.0) == 4.0 && pow(2.0, 10.0) == 1024.0) { print(\"ffi ok\"); } else { print(\"ffi mal\"); }\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con extern must salir 0\n{err}");
    assert!(out.contains("ffi ok"), "sqrt/pow de libm por FFI\n{out}");
}

#[test]
fn ffi_extern_unit_return_can_be_written() {
    // SPEC §3 (ago 2026): `-> unit` escrito a mano en una firma extern. Antes se rechazaba con un
    // mensaje que lo daba por válido (no había token de tipo `unit`: llegaba como Struct("unit") y
    // resolve_type no lo mapeaba). malloc/free de libc: determinista → e2e en VM y en nativo.
    let base = tmp("ffi_unit_ret");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "extern \"c\" {\n\
         \x20 fn malloc(n: int) -> Option<ptr>;\n\
         \x20 fn free(p: ptr) -> unit;\n\
         }\n\
         fn main() -> int {\n\
         \x20 match (malloc(16)) {\n\
         \x20   Option.Some(p) => { free(p); print(\"freed\"); },\n\
         \x20   Option.None => print(\"no mem\"),\n\
         \x20 }\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con extern -> unit escrito must salir 0\n{err}");
    assert!(out.contains("freed"), "malloc/free por FFI\n{out}");
    // Paridad nativa (si hay rustc): el mismo programa, byte-idéntico.
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let (_o, nerr, ncode) = ray(&base, &["build", file.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
        assert_eq!(ncode, 0, "build --native con -> unit escrito ok\n{nerr}");
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(String::from_utf8_lossy(&native.stdout), out, "nativo ≡ VM");
    }
}

#[test]
fn ffi_pointers_can_be_null_offset_and_read() {
    // rayserial #394: `ptr` deja de ser opaco del todo — `ffi.null/is_null/offset/addr/read` y
    // `Option<ptr>` como ARGUMENTO (None = NULL), también en un bloque `blocking`. VM ≡ nativo.
    let base = tmp("ffi_ptr_helpers");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/ffi;\n\
         extern \"c\" {\n\
         \x20 fn realloc(p: Option<ptr>, n: u64) -> Option<ptr>;\n\
         \x20 fn memcpy(dst: ptr, src: bytes, n: u64) -> ptr;\n\
         }\n\
         extern \"c\" blocking {\n\
         \x20 fn free(p: Option<ptr>);\n\
         }\n\
         fn main() -> int {\n\
         \x20 let n = ffi.null();\n\
         \x20 print(\"${ffi.is_null(n)} ${ffi.addr(n)} ${ffi.read(n, 0).len()}\");\n\
         \x20 let p = realloc(Option.None, 8 as u64).unwrap();\n\
         \x20 memcpy(p, b\"abcdefgh\", 8 as u64);\n\
         \x20 print(ffi.is_null(p));\n\
         \x20 print(ffi.read(p, 8).to_string());\n\
         \x20 print(ffi.read(ffi.offset(p, 3), 2).to_string());\n\
         \x20 print(ffi.addr(ffi.offset(p, 3)) - ffi.addr(p));\n\
         \x20 print(ffi.is_null(ffi.offset(ffi.offset(p, 5), 0 - 5)) == ffi.is_null(p));\n\
         \x20 free(Option.Some(p));\n\
         \x20 free(Option.None);\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "true 0 0\nfalse\n6162636465666768\n6465\n3\ntrue\n", "{out}");
    // Leer de NULL es un error de ejecución con posición, no una caída.
    let bad = base.join("bad.ray");
    std::fs::write(&bad, "import std/ffi;\nfn main() { print(ffi.read(ffi.null(), 4).len()); }\n").unwrap();
    let (_o, berr, bcode) = ray(&base, &["run", bad.to_str().unwrap()]);
    assert_ne!(bcode, 0);
    assert!(berr.contains("ffi.read: the pointer is NULL"), "{berr}");
    // De la revisión previa a 1.27.108: sin `extern` no se fabrica una dirección. NULL no se
    // desplaza y no hay builtin que convierta un entero en `ptr` (antes: segfault con
    // `ffi.read(ffi.offset(ffi.null(), 4096), 8)`).
    std::fs::write(&bad, "import std/ffi;\nfn main() { print(ffi.read(ffi.offset(ffi.null(), 4096), 8).len()); }\n").unwrap();
    let (_o, berr, bcode) = ray(&base, &["run", bad.to_str().unwrap()]);
    assert_ne!(bcode, 0);
    assert!(berr.contains("ffi.offset: the pointer is NULL"), "{berr}");
    std::fs::write(&bad, "fn main() { print(__ffi_addr(__ffi_ptr(4096))); }\n").unwrap();
    let (_o, berr, bcode) = ray(&base, &["check", bad.to_str().unwrap()]);
    assert_eq!(bcode, 65);
    assert!(berr.contains("function '__ffi_ptr' not declared"), "{berr}");
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let (_o, nerr, ncode) = ray(&base, &["build", file.to_str().unwrap(), "--native", "-o", bin.to_str().unwrap()]);
        assert_eq!(ncode, 0, "{nerr}");
        let native = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(String::from_utf8_lossy(&native.stdout), out, "nativo ≡ VM");
    }
}

#[test]
fn ffi_errno_reads_the_last_failure_reason() {
    // Revisión FFI jul 2026: `std/ffi.errno()` lee el errno del hilo justo tras la extern. fopen
    // de una ruta inexistente → None + ENOENT (2 en Linux y macOS). Determinista → e2e por
    // subproceso en la VM (motor de producto); la regla "leer inmediatamente" se cumple aquí.
    let base = tmp("ffi_errno");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "import std/ffi;\n\
         extern \"c\" { fn fopen(path: string, mode: string) -> Option<ptr>; }\n\
         fn main() -> int {\n\
         \x20 match (fopen(\"/nonexistent_ray_dir/nope.txt\", \"r\")) {\n\
         \x20   Option.Some(_) => print(\"opened?\"),\n\
         \x20   Option.None => print(ffi.errno()),\n\
         \x20 }\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con std/ffi.errno must salir 0\n{err}");
    assert!(out.contains("2"), "ENOENT tras el fopen fallido\n{out}");
}

#[test]
fn ffi_marshala_strings_a_char_ptr() {
    // M41.2: un `string` de raylang se pasa como `char*` (NUL-terminado) a una función C.
    let base = tmp("ffi_str");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "extern \"c\" { fn strlen(s: string) -> int; fn atoi(s: string) -> int; }\n\
         fn main() -> int {\n\
         \x20 print(strlen(\"hello mundo\"));\n\
         \x20 print(atoi(\"42\"));\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con string FFI must salir 0\n{err}");
    assert!(out.contains("11"), "strlen(\"hello mundo\")\n{out}");
    assert!(out.contains("42"), "atoi(\"42\")\n{out}");
}

#[test]
fn ffi_return_val_char_ptr_as_option() {
    // M41.3: un char* de retorno → Option<string> (None si NULL). strstr es determinista.
    let base = tmp("ffi_ret");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "extern \"c\" { fn strstr(h: string, n: string) -> Option<string>; }\n\
         fn main() -> int {\n\
         \x20 match (strstr(\"hello mundo\", \"mundo\")) {\n\
         \x20   Option.Some(s) => { print(s); }, Option.None => { print(\"none\"); },\n\
         \x20 }\n\
         \x20 match (strstr(\"hello\", \"zzz\")) {\n\
         \x20   Option.Some(s) => { print(s); }, Option.None => { print(\"none\"); },\n\
         \x20 }\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con return_val char* must salir 0\n{err}");
    assert!(out.contains("mundo"), "strstr encontró 'mundo'\n{out}");
    assert!(out.contains("none"), "strstr no encontrado → None\n{out}");
}

#[test]
fn ffi_int_width_and_opaque_pointer_as_u64() {
    // M41.4a: int → C int (32-bit, EOF=-1 corta el bucle); u64 → C long/size_t (64-bit); un FILE*
    // (puntero) se pasa como u64 (opaco). fopen/fgetc/fclose sobre un archivo con contenido conocido.
    let base = tmp("ffi_width");
    std::fs::write(base.join("data.txt"), "Hi!").unwrap();
    let data = base.join("data.txt");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        format!(
            "extern \"c\" {{\n\
             \x20 fn fopen(path: string, mode: string) -> u64;\n\
             \x20 fn fgetc(stream: u64) -> int;\n\
             \x20 fn fclose(stream: u64) -> int;\n\
             \x20 fn strlen(s: string) -> u64;\n\
             }}\n\
             fn main() -> int {{\n\
             \x20 print(strlen(\"hello mundo\") as int);\n\
             \x20 let h = fopen(\"{}\", \"r\");\n\
             \x20 if (h == 0) {{ print(\"no abrió\"); return 1; }}\n\
             \x20 var n = 0;\n\
             \x20 var c = fgetc(h);\n\
             \x20 while (c >= 0) {{ n = n + 1; c = fgetc(h); }}\n\
             \x20 fclose(h);\n\
             \x20 print(n);\n\
             \x20 0\n\
             }}\n",
            data.to_str().unwrap()
        ),
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con u64/int FFI must salir 0\n{err}");
    assert!(out.contains("11"), "strlen size_t (u64)\n{out}");
    assert!(out.contains("3"), "fgetc leyó 3 bytes y EOF (-1) cortó el loop\n{out}");
}

#[test]
fn ffi_opaque_ptr_and_option_ptr() {
    // M41.4b: tipo `ptr` opaco + Option<ptr> fallible. fopen(existe)→Some, fopen(no existe)→None.
    let base = tmp("ffi_ptr");
    std::fs::write(base.join("data.txt"), "Hi!").unwrap();
    let data = base.join("data.txt");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        format!(
            "extern \"c\" {{\n\
             \x20 fn fopen(path: string, mode: string) -> Option<ptr>;\n\
             \x20 fn fgetc(stream: ptr) -> int;\n\
             \x20 fn fclose(stream: ptr) -> int;\n\
             }}\n\
             fn leer(h: ptr) -> int {{\n\
             \x20 var n = 0; var c = fgetc(h);\n\
             \x20 while (c >= 0) {{ n = n + 1; c = fgetc(h); }}\n\
             \x20 fclose(h); n\n\
             }}\n\
             fn main() -> int {{\n\
             \x20 match (fopen(\"{}\", \"r\")) {{\n\
             \x20   Option.Some(h) => {{ print(leer(h)); }}, Option.None => {{ print(\"no\"); }},\n\
             \x20 }}\n\
             \x20 match (fopen(\"{}/no_existe\", \"r\")) {{\n\
             \x20   Option.Some(h) => {{ fclose(h); print(\"abrió?!\"); }}, Option.None => {{ print(\"None ok\"); }},\n\
             \x20 }}\n\
             \x20 0\n\
             }}\n",
            data.to_str().unwrap(),
            base.to_str().unwrap()
        ),
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run", file.to_str().unwrap()]);
    assert_eq!(code, 0, "run con ptr/Option<ptr> must salir 0\n{err}");
    assert!(out.contains("3"), "leyó 3 bytes por el handle ptr\n{out}");
    assert!(out.contains("None ok"), "fopen de file nonexistent → None\n{out}");
}

#[test]
fn dependency_by_local_path() {
    // M40.8a: `nombre = "path:<dir>"` consume un paquete-cápsula LOCAL sin git ni descarga (un paquete
    // adicional que no va en el binario). El paquete vive fuera del proyecto que lo importa.
    let base = tmp("pathdep");
    // El paquete-cápsula `saludo` (con mod.ray).
    std::fs::create_dir_all(base.join("pkgs/greeting")).unwrap();
    std::fs::write(
        base.join("pkgs/greeting/mod.ray"),
        "pub fn hello(n: string) -> string { \"hello, \" + n + \"!\" }\n",
    )
    .unwrap();
    // El proyecto que lo consume por ruta.
    std::fs::create_dir_all(base.join("app/src")).unwrap();
    std::fs::write(
        base.join("app/ray.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nsaludo = \"path:../pkgs/greeting\"\n",
    )
    .unwrap();
    std::fs::write(
        base.join("app/src/main.ray"),
        "import greeting;\nfn main() -> int { print(greeting.hello(\"mundo\")); 0 }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base.join("app"), &["run"]);
    assert_eq!(code, 0, "run con path-dep must salir 0\n{err}");
    assert!(out.contains("hello, mundo!"), "usó la función del package local\n{out}");
    // La path-dep NO se descarga: no debe crear `.ray-deps`.
    assert!(!base.join("app/.ray-deps").exists(), "one path-dep no se clona");
}

#[test]
fn package_net_jwt_via_path_dep() {
    // M40.8b: el paquete `net` (adicional, no embebido) consumido por path-dep. jwt es determinista
    // (firma+verifica) y se apoya en net/crypto (HMAC de producción vía ring, M43.5) + std/base64.
    let repo = env!("CARGO_MANIFEST_DIR");
    let base = tmp("net_jwt");
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(
        base.join("ray.toml"),
        format!("[package]\nname = \"netapp\"\nversion = \"0.1.0\"\n\n[dependencies]\nnet = \"path:{repo}/packages/net\"\n"),
    )
    .unwrap();
    std::fs::write(
        base.join("src/main.ray"),
        "import net/jwt;\n\
         fn main() -> int {\n\
         \x20 let tok = jwt.jwt_sign(\"secreto\".to_bytes(), \"{\\\"sub\\\":\\\"ada\\\"}\");\n\
         \x20 match (jwt.jwt_verify(\"secreto\".to_bytes(), tok)) {\n\
         \x20   Result.Ok(p) => { print(p); }, Result.Err(e) => { print(\"err\"); },\n\
         \x20 }\n\
         \x20 match (jwt.jwt_verify(\"mala\".to_bytes(), tok)) {\n\
         \x20   Result.Ok(p) => { print(\"¿?\"); }, Result.Err(e) => { print(\"rechazado\"); },\n\
         \x20 }\n\
         \x20 // M128: verify_claims — exp/nbf en segundos, now en ms; sin claims pasa.\n\
         \x20 let t2 = jwt.jwt_sign(\"secreto\".to_bytes(), \"{\\\"exp\\\":1000600,\\\"nbf\\\":999000}\");\n\
         \x20 match (jwt.jwt_verify_claims(\"secreto\".to_bytes(), t2, 1000000000)) {\n\
         \x20   Result.Ok(p) => { print(\"claims ok\"); }, Result.Err(e) => { print(e); },\n\
         \x20 }\n\
         \x20 match (jwt.jwt_verify_claims(\"secreto\".to_bytes(), t2, 1000600000)) {\n\
         \x20   Result.Ok(p) => { print(\"¿?\"); }, Result.Err(e) => { print(e); },\n\
         \x20 }\n\
         \x20 match (jwt.jwt_verify_claims(\"secreto\".to_bytes(), t2, 998000000)) {\n\
         \x20   Result.Ok(p) => { print(\"¿?\"); }, Result.Err(e) => { print(e); },\n\
         \x20 }\n\
         \x20 // raysec #242: un exp/nbf presente pero no numérico invalida el token (fail closed).\n\
         \x20 let t3 = jwt.jwt_sign(\"secreto\".to_bytes(), \"{\\\"exp\\\":\\\"1700000000\\\"}\");\n\
         \x20 match (jwt.jwt_verify_claims(\"secreto\".to_bytes(), t3, 1800000000000)) {\n\
         \x20   Result.Ok(p) => { print(\"¿?\"); }, Result.Err(e) => { print(\"string: \" + e); },\n\
         \x20 }\n\
         \x20 let t4 = jwt.jwt_sign(\"secreto\".to_bytes(), \"{\\\"nbf\\\":null}\");\n\
         \x20 match (jwt.jwt_verify_claims(\"secreto\".to_bytes(), t4, 1800000000000)) {\n\
         \x20   Result.Ok(p) => { print(\"¿?\"); }, Result.Err(e) => { print(\"null: \" + e); },\n\
         \x20 }\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run"]);
    assert_eq!(code, 0, "run con el package net must salir 0\n{err}");
    assert!(out.contains("{\"sub\":\"ada\"}"), "jwt_verify con la clave correcta → Ok(payload)\n{out}");
    assert!(out.contains("rechazado"), "jwt_verify con clave mala → Err\n{out}");
    assert!(out.contains("claims ok"), "verify_claims dentro de la ventana → Ok\n{out}");
    assert!(out.contains("token expired"), "now >= exp → expirado\n{out}");
    assert!(out.contains("token not yet valid"), "now < nbf → aún no válido\n{out}");
    assert!(out.contains("string: 'exp' is not a NumericDate"), "exp en string → inválido (#242)\n{out}");
    assert!(out.contains("null: 'nbf' is not a NumericDate"), "nbf null → inválido (#242)\n{out}");
    assert!(!out.contains("¿?"), "ningún caso inválido debe pasar\n{out}");
}

#[test]
fn package_net_hpack_roundtrip() {
    // M40.8c: el grupo HTTP del paquete net. hpack (HPACK) es determinista: codifica cabeceras y las
    // decodifica de vuelta. Con deps INTERNAS del paquete (http2_client → net/http2 + net/hpack).
    let repo = env!("CARGO_MANIFEST_DIR");
    let base = tmp("net_hpack");
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(
        base.join("ray.toml"),
        format!("[package]\nname = \"h2\"\nversion = \"0.1.0\"\n\n[dependencies]\nnet = \"path:{repo}/packages/net\"\n"),
    )
    .unwrap();
    std::fs::write(
        base.join("src/main.ray"),
        "import net/hpack;\n\
         fn main() -> int {\n\
         \x20 let enc = hpack.new_hpack();\n\
         \x20 let hs = [hpack.header(\":method\", \"GET\"), hpack.header(\":path\", \"/\")];\n\
         \x20 let blob = hpack.encode(enc, hs);\n\
         \x20 let dec = hpack.new_hpack();\n\
         \x20 match (hpack.decode(dec, blob)) {\n\
         \x20   Result.Ok(out) => { print(out.len()); }, Result.Err(e) => { print(\"err\"); },\n\
         \x20 }\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run"]);
    assert_eq!(code, 0, "run con net/hpack must salir 0\n{err}");
    assert!(out.contains("2"), "hpack encode+decode roundtrip de 2 headers\n{out}");
}

#[test]
fn package_net_hpack_decode_malformed() {
    // M78: HPACK decodifica bloques del PEER (no confiables). Un entero truncado, un string
    // sobredimensionado, un size-update > 4096 y una bomba de varint deben dar Err como VALOR,
    // no un trap que tumbe al cliente. El índice estático legítimo (0x82 = :method GET) sí decodifica.
    let repo = env!("CARGO_MANIFEST_DIR");
    let base = tmp("net_hpack_mal");
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(
        base.join("ray.toml"),
        format!("[package]\nname = \"h2m\"\nversion = \"0.1.0\"\n\n[dependencies]\nnet = \"path:{repo}/packages/net\"\n"),
    )
    .unwrap();
    std::fs::write(
        base.join("src/main.ray"),
        "import net/hpack;\n\
         fn probar(data: bytes) {\n\
         \x20 let h = hpack.new_hpack();\n\
         \x20 match (hpack.decode(h, data)) {\n\
         \x20   Result.Ok(_) => { print(\"ok\"); }, Result.Err(_) => { print(\"err\"); },\n\
         \x20 }\n\
         }\n\
         fn main() -> int {\n\
         \x20 probar(bytes_of([255, 255]));                    // entero truncado\n\
         \x20 probar(bytes_of([64, 10, 97, 98]));              // string sobredimensionado\n\
         \x20 probar(bytes_of([63, 233, 38]));                 // size-update a 5000 (> 4096)\n\
         \x20 probar(bytes_of([255, 255, 255, 255, 255, 255, 255, 255, 255, 255]));  // bomba de varint\n\
         \x20 probar(bytes_of([130]));                          // legítimo: :method GET\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run"]);
    assert_eq!(code, 0, "el client sobrevive a HPACK malformado (Err, sin crash)\n{err}");
    assert_eq!(out, "err\nerr\nerr\nerr\nok\n", "4 rechazos + 1 decodificación válida\n{out}");
}

#[test]
fn package_net_websocket_accept_key() {
    // M40.8d: transporte/servicios. websocket.accept_key es determinista (RFC 6455) y se apoya en
    // net/crypto (SHA-1 de producción vía ring, M43.5) + std/base64. Deps internas (dns → net/udp) validadas.
    let repo = env!("CARGO_MANIFEST_DIR");
    let base = tmp("net_ws");
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(
        base.join("ray.toml"),
        format!("[package]\nname = \"ws\"\nversion = \"0.1.0\"\n\n[dependencies]\nnet = \"path:{repo}/packages/net\"\n"),
    )
    .unwrap();
    std::fs::write(
        base.join("src/main.ray"),
        "import net/websocket;\n\
         fn main() -> int {\n\
         \x20 print(websocket.accept_key(\"dGhlIHNhbXBsZSBub25jZQ==\"));\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run"]);
    assert_eq!(code, 0, "run con net/websocket must salir 0\n{err}");
    assert!(out.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "handshake WebSocket RFC 6455\n{out}");
}

#[test]
fn package_net_observability() {
    // M40.8e: time (formateo determinista) + metrics (Prometheus). log → net/time (dep interna).
    let repo = env!("CARGO_MANIFEST_DIR");
    let base = tmp("net_obs");
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(
        base.join("ray.toml"),
        format!("[package]\nname = \"obs\"\nversion = \"0.1.0\"\n\n[dependencies]\nnet = \"path:{repo}/packages/net\"\n"),
    )
    .unwrap();
    std::fs::write(
        base.join("src/main.ray"),
        "import net/time;\n\
         import net/metrics;\n\
         fn main() -> int {\n\
         \x20 print(time.to_iso8601(time.from_epoch_millis(1609459200000)));\n\
         \x20 let reg = metrics.registry();\n\
         \x20 metrics.register_counter(reg, \"hits\", \"total\");\n\
         \x20 metrics.inc(reg, \"hits\", metrics.no_labels());\n\
         \x20 metrics.inc(reg, \"hits\", metrics.no_labels());\n\
         \x20 print(metrics.render(reg));\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    let (out, err, code) = ray(&base, &["run"]);
    assert_eq!(code, 0, "run con net/time+metrics must salir 0\n{err}");
    assert!(out.contains("2021-01-01T00:00:00Z"), "time formatea el epoch\n{out}");
    assert!(out.contains("hits 2"), "metrics account y renderiza Prometheus\n{out}");
}

#[test]
fn fuel_aborts_an_infinite_iter_loop() {
    // M42.1: `ray run --fuel N` limita las instrucciones de la VM (para embeber raylang confinado).
    // Un bucle infinito aborta en vez de colgar; el error lo dice y el código de salida es 70.
    let base = tmp("fuel");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "fn main() -> int { var i = 0; while (true) { i = i + 1; } 0 }\n",
    )
    .unwrap();
    let (_out, err, code) = ray(&base, &["run", "--fuel", "200000", file.to_str().unwrap()]);
    assert_eq!(code, 70, "un loop infinito con fuel finito abort (EX_SOFTWARE)\n{err}");
    assert!(err.contains("fuel"), "el error menciona el límite de instrucciones\n{err}");
}

#[test]
fn heap_cap_aborts_a_gluttonous_program() {
    // M42.2: `ray run --heap N` limita los objetos vivos de la VM (el otro recurso, junto al fuel).
    // Un programa que retiene objetos sin cesar aborta al rebasar el tope; el error lo dice, exit 70.
    let base = tmp("heap");
    let file = base.join("main.ray");
    std::fs::write(
        &file,
        "fn main() -> int { var xs: [[int]] = []; var i = 0; while (i < 1000000) { xs.push([i]); i = i + 1; } 0 }\n",
    )
    .unwrap();
    let (_out, err, code) = ray(&base, &["run", "--heap", "5000", file.to_str().unwrap()]);
    assert_eq!(code, 70, "un program glotón con tope de heap abort (EX_SOFTWARE)\n{err}");
    assert!(err.contains("heap cap"), "el error menciona el tope de heap\n{err}");
}

#[test]
fn build_native_regex_via_ray_runtime_matches_the_vm() {
    // R5 (bench regex): el nativo ejecuta std/regex con el crate `regex` de ray-runtime (feature
    // detectada por USO), traduciendo el dialecto (clases ASCII fijas, escapes literales, `.` que
    // casa '\n', índices por carácter, matches vacíos estilo std). R7: la VM también despacha al
    // crate (mismo borde), así que la comparación fuerte de dialecto crate↔Pike VM vive en
    // `regex_cli::regex_native_vm_matches_pike_interp` (VM vs intérprete); aquí el valor está en
    // el escape `--without regex` (fallback = Pike VM transpilada, comparada byte a byte).
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native regex: rustc no disponible");
        return;
    }
    let base = tmp("build_native_regex");
    std::fs::write(
        base.join("prog.ray"),
        r#"import std/regex;

fn main() {
    print(regex.find_all("a*", "baa").join("|"));
    print(regex.replace_all("x*", "ab", "-"));
    print(regex.replace_all("a+", "banana", "[$0]"));
    print(regex.find_str("h.la", "linea1\nh\nla fin").unwrap_or("no"));
    print(regex.find_str("[\\d]+", "abc 123 def").unwrap_or("no"));
    print(regex.find_str("\\bcd", "abcd").unwrap_or("no"));
    print(regex.find_str("añ.€", "x añô€ y").unwrap_or("no"));
    match (regex.find("ñ+", "añññb")) {
        Option.Some(par) => { print(par.0); print(par.1); },
        Option.None => { print(0 - 1); },
    }
    print(regex.find_all("[0-9]+?", "a123b45").join("|"));
    var vacio: [Option<string>] = [];
    let caps = regex.captures_str("(\\w+)@(\\w+)", "mail: ana@example fin").unwrap_or(vacio);
    var i = 0;
    while (i < caps.len()) { print(caps[i].unwrap_or("<none>")); i = i + 1; }
    print(regex.full_match("us.r\\d+", "user42"));
    print(regex.full_match("us.r\\d+", "user42x"));
    print(regex.search("^ab|cd$", "zzcd"));
    print(regex.replace_all("[aeiou]", "murciélago", "_"));
    let rx = regex.compile("(\\d+)-(\\d+)").unwrap();
    print(rx.find_all("1-2 33-44 5").join(","));
}
"#,
    )
    .unwrap();
    let vm = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm.2, 0, "la VM corre el programa de tortura\n{}", vm.1);
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native con std/regex ok\n{err}");
    assert!(out.contains("regex"), "el nativo enlaza la feature regex de ray-runtime: {out}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        vm.0,
        "regex nativo (crate) ≡ VM (Pike VM), byte a byte"
    );
    // Escape: --without regex → sin ray-runtime/regex, la Pike VM transpilada da lo MISMO.
    let bin2 = base.join("prog_bin2");
    let (out, err, code) =
        ray(&base, &["build", "prog.ray", "--native", "--without", "regex", "-o", bin2.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native --without regex ok\n{err}");
    assert!(!out.contains("ray-runtime: regex"), "sin la feature regex: {out}");
    let native2 = Command::new(&bin2).output().expect("corre el binario fallback");
    assert_eq!(String::from_utf8_lossy(&native2.stdout), vm.0, "fallback Pike VM ≡ VM");
}

// ── M99: la superficie de subcomandos agrupada por rol (DESIGN.md §88) ───────────────

/// `ray registry` sin subcomando (y con uno desconocido) explica el grupo y sale 64.
#[test]
fn registry_group_lists_its_subcommands() {
    let base = tmp("registry_group");
    let (_out, err, code) = ray(&base, &["registry"]);
    assert_eq!(code, 64, "sin subcomando es un error de uso");
    for sub in ["publish", "yank", "keygen", "verify"] {
        assert!(err.contains(sub), "el uso lista '{sub}': {err}");
    }
    let (_o, err, code) = ray(&base, &["registry", "nope"]);
    assert_eq!(code, 64, "subcomando desconocido es error de uso");
    assert!(err.contains("unknown registry subcommand"), "lo nombra: {err}");
}

/// Los subcomandos que se movieron en M99 no se interpretan como nombre de archivo: apuntan al
/// destino nuevo. (Redirección de cortesía, no alias: el comando viejo NO ejecuta nada.)
#[test]
fn moved_subcommands_point_to_their_new_home() {
    let base = tmp("moved_subcommands");
    for (old, new) in [
        ("publish", "ray registry publish"),
        ("yank", "ray registry yank"),
        ("index-verify", "ray registry verify"),
        ("templ", "ray build --templates-only"),
    ] {
        let (_o, err, code) = ray(&base, &[old]);
        assert_eq!(code, 64, "'ray {old}' es un error de uso, no un archivo");
        assert!(err.contains(new), "'ray {old}' redirige a `{new}`: {err}");
    }
}

/// El help va seccionado por rol, y las secciones nombran sus comandos.
#[test]
fn help_is_grouped_by_role() {
    let base = tmp("help_grouped");
    let (out, _err, code) = ray(&base, &["help"]);
    assert_eq!(code, 0);
    for section in ["Project:", "Packages:", "Registry", "Tooling:"] {
        assert!(out.contains(section), "el help tiene la sección '{section}': {out}");
    }
    assert!(out.contains("registry publish"), "los de publicador van bajo registry: {out}");
    assert!(!out.contains("\n  templ "), "`templ` ya no es un subcomando raíz: {out}");
}

/// Regresión de dos huecos del backend nativo destapados por raycode (ago 2026):
/// (a) la clase **RefCell-en-args** — `f(s, s.campo)` donde `f` muta `s`: el guard del `borrow()`
///     del argumento vivía durante la llamada y el `borrow_mut` del callee panicaba con "already
///     borrowed" (los args ahora se izan a temporales; también el clon de un campo-closure);
/// (b) el **match sobre un método de trait** con brazos que usan el binding en una expresión
///     compuesta (`Exit.Code(c) => "exit ${c}"`): el escrutinio llegaba como `Type::Struct` crudo
///     y los bindings quedaban sin tipo → la función entera se emitía como stub.
#[test]
fn build_native_call_args_and_match_bindings() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native: rustc no disponible");
        return;
    }
    let base = tmp("native_borrow_match");
    std::fs::write(
        base.join("prog.ray"),
        r#"struct Counter { v: int }

// (a) muta el struct que TAMBIÉN aparece como argumento leído: shrink(c, c.v).
fn shrink(c: Counter, n: int) -> int {
    c.v = c.v - n;
    c.v
}

struct Box { f: fn(int) -> int }

enum Exit { Code(int), Signal(int) }

trait Waiter { fn wait(self) -> Exit; }
impl Waiter for Counter {
    fn wait(self) -> Exit { if (self.v == 0) { Exit.Code(0) } else { Exit.Signal(self.v) } }
}

fn main() -> int {
    let c = Counter { v: 10 };
    print(to_string(shrink(c, c.v)));
    let b = Box { f: fn(x: int) -> int { x * 3 } };
    print(to_string(b.f(c.v + 7)));
    // (b) match inline sobre el método de trait, brazos interpolados con el binding.
    let status = match (c.wait()) {
        Exit.Code(n) => "exit ${n}",
        Exit.Signal(s) => "signal ${s}",
    };
    print(status);
    0
}
"#,
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native sale 0\nstdout={out}\nstderr={err}");
    assert!(!err.contains("stub"), "sin stubs (el match del trait se tipa): {err}");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    let native_out = String::from_utf8_lossy(&native.stdout).into_owned();
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(native_out, vm_out, "nativo ≡ VM");
    assert_eq!(native_out, "0\n21\nexit 0\n");
    assert_eq!(native.status.code(), Some(0), "sin pánico RefCell");
}

#[test]
fn build_native_close_wakes_a_parked_socket_reader() {
    // IDEAS §64: `close(h)` desde otra fibra con un lector APARCADO en socket_read_bytes(h) era un
    // no-op silencioso en nativo (ni FIN al peer ni despertar; la VM despierta al lector con
    // Err("invalid handle")). Fija el contrato: el lector despierta con ese error byte-idéntico,
    // el proceso termina, y el peer (este test) recibe el FIN.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native close cross-fibra: rustc no disponible");
        return;
    }
    let base = tmp("build_native_close_wake");
    std::fs::write(
        base.join("prog.ray"),
        "import std/net;\n\
         import std/time;\n\
         fn main() -> int {\n\
           let l = match (net.tcp_listen(\"127.0.0.1\", 0)) { Result.Ok(h) => h, Result.Err(e) => 0 - 1 };\n\
           print(to_string(net.local_port(l)));\n\
           let c = match (net.tcp_accept(l)) { Result.Ok(h) => h, Result.Err(e) => 0 - 1 };\n\
           spawn(fn() {\n\
             time.sleep(300);\n\
             close(c);\n\
           });\n\
           match (net.socket_read_bytes(c)) {\n\
             Result.Ok(b) => print(\"read ok \" + to_string(b.len())),\n\
             Result.Err(e) => print(\"read err: \" + e),\n\
           }\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("srv{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native close cross-fibra ok\n{err}");

    use std::io::{BufRead, BufReader, Read};
    let mut srv = Command::new(&bin).stdout(std::process::Stdio::piped()).spawn().expect("lanza el servidor");
    let mut sout = BufReader::new(srv.stdout.take().unwrap());
    let mut port_line = String::new();
    sout.read_line(&mut port_line).expect("lee el puerto");
    let port: u16 = port_line.trim().parse().expect("puerto numérico");

    // Cliente: conecta y NO envía nada — el lector del servidor queda aparcado hasta el close.
    let mut cli = std::net::TcpStream::connect(("127.0.0.1", port)).expect("conecta");
    cli.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let mut resp = Vec::new();
    // El FIN del close debe llegar: read_to_end termina con 0 bytes (no un timeout eterno).
    cli.read_to_end(&mut resp).expect("el peer recibe el FIN del close");
    assert!(resp.is_empty(), "el close no envía datos, solo FIN");

    // El lector despierta con el error de la VM y el proceso TERMINA.
    let mut rest = String::new();
    sout.read_to_string(&mut rest).expect("lee el resto de stdout");
    assert!(rest.contains("read err: invalid handle:"), "el lector aparcado despierta con Err(invalid handle): {rest:?}");
    let status = srv.wait().expect("el proceso termina");
    assert_eq!(status.code(), Some(0), "termina limpio, no colgado");
}

#[test]
fn build_native_try_recv_matches_the_vm() {
    // M116: `ray build --native` de un programa con try_recv (recepción no bloqueante). El enum del
    // prelude Received se construye en el nativo (Got convierte el payload de la repr send) igual que
    // en la VM. Salida determinista: Empty (vacío), Got tras send, Empty, Closed tras close.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native try_recv: rustc no disponible");
        return;
    }
    let base = tmp("build_native_try_recv");
    std::fs::write(
        base.join("prog.ray"),
        "fn describe(r: Received<int>) -> string {\n\
           match (r) { Received.Got(v) => \"got \" + to_string(v), Received.Empty => \"empty\", Received.Closed => \"closed\" }\n\
         }\n\
         fn main() -> int {\n\
           let ch: Channel<int> = Channel.bounded(4);\n\
           print(describe(try_recv(ch)));\n\
           send(ch, 42);\n\
           print(describe(try_recv(ch)));\n\
           print(describe(try_recv(ch)));\n\
           close(ch);\n\
           print(describe(try_recv(ch)));\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native try_recv ok\n{err}");

    let expected = "empty\ngot 42\nempty\nclosed\n";
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM da try_recv");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(String::from_utf8_lossy(&native.stdout), expected, "nativo ≡ VM");
}

#[test]
fn build_native_select_timeout_matches_the_vm() {
    // M116.1: `ray build --native` de select_timeout. El nativo espera con el pulso de actividad
    // acotado por el deadline (event-driven al llegar un canal; vence por tiempo si no). Salida
    // determinista: timeout (nada listo), Some(1) (valor listo), y despertar por canal a los 50ms.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native select_timeout: rustc no disponible");
        return;
    }
    let base = tmp("build_native_select_timeout");
    std::fs::write(
        base.join("prog.ray"),
        "import std/time;\n\
         fn main() -> int {\n\
           let a: Channel<int> = Channel.new();\n\
           let b: Channel<int> = Channel.new();\n\
           match (select_timeout([a, b], 100)) { Option.Some(i) => print(\"ready \" + to_string(i)), Option.None => print(\"timeout\") };\n\
           send(b, 99);\n\
           match (select_timeout([a, b], 100)) { Option.Some(i) => print(\"ready \" + to_string(i)), Option.None => print(\"timeout\") };\n\
           let _ = recv(b);\n\
           spawn(fn() { time.sleep(50); send(a, 7); });\n\
           match (select_timeout([a, b], 2000)) { Option.Some(i) => print(\"ready \" + to_string(i) + \" val \" + to_string(recv(a).unwrap_or(0 - 1))), Option.None => print(\"timeout\") };\n\
           0\n\
         }\n",
    )
    .unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let (_o, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "build --native select_timeout ok\n{err}");

    let expected = "timeout\nready 1\nready 0 val 7\n";
    let (vm_out, _e, _c) = ray(&base, &["run", "prog.ray"]);
    assert_eq!(vm_out, expected, "VM da select_timeout");
    let native = Command::new(&bin).output().expect("corre el binario nativo");
    assert_eq!(String::from_utf8_lossy(&native.stdout), expected, "nativo ≡ VM");
}

// ---------------------------------------------------------------------------------------------
// M130 — `exit(code)`: terminar el proceso desde cualquier punto (y cualquier fibra).
// ---------------------------------------------------------------------------------------------

#[test]
fn exit_terminates_with_the_code_in_all_engines() {
    // Secuencial: exit en posición de valor (diverge, como panic) — el código manda sobre main.
    let base = tmp("exit_seq");
    std::fs::write(
        base.join("prog.ray"),
        "fn pick() -> int {\n\
         \x20 match (env(\"RAY_NO_SUCH_VAR\")) {\n\
         \x20   Option.Some(v) => 1,\n\
         \x20   Option.None => exit(3),\n\
         \x20 }\n\
         }\n\
         fn main() -> int {\n\
         \x20 print(\"before\");\n\
         \x20 let x = pick();\n\
         \x20 print(\"unreachable \" + to_string(x));\n\
         \x20 0\n\
         }\n",
    )
    .unwrap();
    for engine in [&["--interp", "prog.ray"][..], &["--vm", "prog.ray"][..]] {
        let (out, err, code) = ray(&base, engine);
        assert_eq!(code, 3, "exit(3) manda el código ({engine:?})\n{err}");
        assert_eq!(out, "before\n", "nada tras el exit ({engine:?})");
    }
    // Nativo: byte-idéntico.
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let (_o, err, code) = ray(&base, &["build", "--native", "prog.ray", "-o", bin.to_str().unwrap()]);
        assert_eq!(code, 0, "build --native: {err}");
        let out = Command::new(&bin).output().expect("corre el binario nativo");
        assert_eq!(out.status.code(), Some(3), "el nativo sale con 3");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "before\n", "nativo ≡ VM");
    } else {
        assert!(std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
    }

    // Desde una fibra AUXILIAR (el hallazgo de rayrelay §64.6: antes había que reestructurar
    // para que main decidiera): exit termina el proceso entero, VM multicore incluida.
    let base = tmp("exit_fiber");
    std::fs::write(
        base.join("prog.ray"),
        "import std/time;\n\
         fn main() -> int {\n\
         \x20 spawn(fn() {\n\
         \x20   time.sleep(50);\n\
         \x20   print(\"bye\");\n\
         \x20   exit(9);\n\
         \x20 });\n\
         \x20 time.sleep(10000);\n\
         \x20 print(\"should not reach\");\n\
         \x20 1\n\
         }\n",
    )
    .unwrap();
    let start = std::time::Instant::now();
    let (out, _err, code) = ray(&base, &["run", "prog.ray"]);
    assert!(start.elapsed() < std::time::Duration::from_secs(8), "exit no esperó el sleep de main");
    assert_eq!(code, 9, "el código de la fibra auxiliar\n{out}");
    assert_eq!(out, "bye\n");
}

#[test]
fn build_native_rebuild_to_the_same_output_replaces_the_inode() {
    // IDEAS §77: sobrescribir IN-PLACE un binario ya existente (mismo inode) invalida en macOS la
    // caché de firma del kernel y el binario nuevo muere con SIGKILL al exec. `ray build --native`
    // escribe a `<out>.tmp` y renombra: el segundo build produce OTRO inode, no deja `.tmp` y corre.
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("saltando build_native: rustc no disponible");
        return;
    }
    let base = tmp("build_native_rebuild");
    std::fs::write(base.join("prog.ray"), "fn main() -> int { print(7 * 8); 0 }\n").unwrap();
    let bin = base.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
    let bin_s = bin.to_str().unwrap();
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin_s]);
    assert_eq!(code, 0, "primer build --native sale 0\nstdout={out}\nstderr={err}");
    let first = std::fs::metadata(&bin).unwrap();
    let (out, err, code) = ray(&base, &["build", "prog.ray", "--native", "-o", bin_s]);
    assert_eq!(code, 0, "segundo build --native al MISMO -o sale 0\nstdout={out}\nstderr={err}");
    let second = std::fs::metadata(&bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_ne!(first.ino(), second.ino(), "el rebuild reemplaza el inode (no sobrescribe in-place)");
    }
    let _ = (first, second);
    assert!(!base.join("prog_bin.tmp").exists(), "no queda el `.tmp` intermedio");
    let native = Command::new(&bin).output().expect("corre el binario reconstruido");
    assert!(native.status.success(), "el binario reconstruido no muere al exec: {:?}", native.status);
    assert_eq!(String::from_utf8_lossy(&native.stdout).trim(), "56");
}

/// M217 (ray-sublime #10): `ray check` es alias de `ray build`, y un subcomando desconocido lo dice
/// (antes: "could not read module 'check'", que parecía un error de módulo).
#[test]
fn check_alias_and_unknown_subcommand() {
    let cwd = std::env::temp_dir();
    let path = cwd.join("ray_check_alias.ray");
    std::fs::write(&path, "fn main() -> int { let x: int = \"no\"; 0 }\n").unwrap();
    let (_out, err, code) = ray(&cwd, &["check", path.to_str().unwrap()]);
    assert_eq!(code, 65, "{err}");
    assert!(err.contains("type error"), "{err}");
    std::fs::write(&path, "fn main() -> int { 0 }\n").unwrap();
    let (_out, _err, code) = ray(&cwd, &["check", path.to_str().unwrap()]);
    assert_eq!(code, 0);
    let (_out, err, code) = ray(&cwd, &["bogus-cmd"]);
    assert_eq!(code, 64, "{err}");
    assert!(err.contains("unknown subcommand 'bogus-cmd'") && err.contains("ray help"), "{err}");
}

/// raymcp #306: un DIRECTORIO como argumento de `check`/`run`/`test`/`fmt` es el proyecto que vive
/// ahí (como el `path` de las herramientas MCP) — desde dentro (`.`, `src`) y desde fuera (`demo`);
/// en `test` no es un filtro; `fmt <dir>` sin `--write` comprueba (lista y sale 1) y con `--write`
/// reescribe; un directorio que no es proyecto sale 64 con un mensaje que orienta (antes: «could
/// not read module 'main' (.): Is a directory»).
#[test]
fn a_directory_argument_means_the_project_living_there() {
    let base = tmp("dir_arg");
    let (_o, err, code) = ray(&base, &["new", "demo"]);
    assert_eq!(code, 0, "{err}");
    let proj = base.join("demo");
    std::fs::write(
        proj.join("src/main.ray"),
        "@test\nfn t() { assert_eq(1, 1); }\n\nfn main() {\n    print(\"dir ok\");\n}\n",
    )
    .unwrap();
    for dir in [".", "src"] {
        let (out, err, code) = ray(&proj, &["check", dir]);
        assert_eq!(code, 0, "check {dir}: {err}");
        assert!(out.contains("compiles"), "check {dir}: {out}");
        let (out, err, code) = ray(&proj, &["run", dir]);
        assert_eq!(code, 0, "run {dir}: {err}");
        assert_eq!(out, "dir ok\n", "run {dir}");
    }
    let (out, err, code) = ray(&proj, &["test", "."]);
    assert_eq!(code, 0, "test .: {err}");
    assert!(out.contains("1 test(s), all passed"), "test .: {out}");
    // Un subdirectorio que NO es raíz de proyecto sigue siendo un FILTRO por nombre en `test`
    // (revisión de #617): `ray test tests` con un `tests/` presente filtra, no adopta.
    std::fs::create_dir_all(proj.join("tests")).unwrap();
    let (out, _e, code) = ray(&proj, &["test", "tests"]);
    let _ = code;
    assert!(out.contains("containing 'tests'") || out.contains("no tests"), "filtro, no directorio: {out}");
    // Desde fuera del proyecto, el directorio lo adopta (deps, entrada y raíces desde él).
    let (out, err, code) = ray(&base, &["run", "demo"]);
    assert_eq!(code, 0, "run demo: {err}");
    assert_eq!(out, "dir ok\n");
    let (out, _e, code) = ray(&base, &["test", "demo"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("all passed"), "{out}");
    // `fmt <dir>`: sin --write comprueba; con --write reescribe; después, ya está canónico.
    std::fs::write(proj.join("src/util.ray"), "fn   twice(x: int) -> int {   x * 2 }\n").unwrap();
    let (out, err, code) = ray(&proj, &["fmt", "."]);
    assert_eq!(code, 1, "{err}");
    assert!(out.contains("would format") && out.contains("util.ray"), "{out}");
    let (out, err, code) = ray(&proj, &["fmt", ".", "--write"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("formatted") && out.contains("util.ray"), "{out}");
    let (out, _e, code) = ray(&proj, &["fmt", "."]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("already formatted (2 file(s))"), "{out}");
    // Un directorio que no es un proyecto: 64 y el mensaje orienta.
    std::fs::create_dir_all(base.join("plain")).unwrap();
    let (_o, err, code) = ray(&base, &["check", "plain"]);
    assert_eq!(code, 64, "{err}");
    assert!(err.contains("is a directory but not a project") && err.contains("src/main.ray"), "{err}");
    assert!(!err.contains("could not read module"), "{err}");
}

/// M217 (ray-sublime #7): `ray doc std/<módulo>` y `ray doc <módulo>.<símbolo>` desde el CLI — la
/// misma resolución que `ray_doc` del MCP; un símbolo inexistente sale 66.
#[test]
fn doc_resolves_std_modules_and_symbols() {
    let cwd = std::env::temp_dir();
    let (out, _err, code) = ray(&cwd, &["doc", "std/ui"]);
    assert_eq!(code, 0);
    assert!(out.contains("struct MenuItem { tag: string"), "{out}");
    let (out, _err, code) = ray(&cwd, &["doc", "ui.MenuItem"]);
    assert_eq!(code, 0);
    assert!(out.contains("One item of a custom menu"), "{out}");
    let (out, _err, code) = ray(&cwd, &["doc", "len"]);
    assert_eq!(code, 0);
    assert!(out.contains("len("), "{out}");
    let (_out, err, code) = ray(&cwd, &["doc", "nope.zz"]);
    assert_eq!(code, 66, "{err}");
}

/// M217 (ray-sublime #20): `RAYLANG_MAX_DEPTH=N` fija la profundidad de recursión y el mensaje
/// dice el límite vigente, igual en ambos motores.
#[test]
fn recursion_depth_is_configurable_and_reported() {
    let cwd = std::env::temp_dir();
    let path = cwd.join("ray_depth.ray");
    std::fs::write(&path, "fn down(n: int) -> int { if (n == 0) { 0 } else { down(n - 1) + 1 } }\nfn main() -> int { print(down(200)); 0 }\n").unwrap();
    for flags in [&[][..], &["--interp"][..]] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["run"]).args(flags).arg(&path)
            .env("RAYLANG_MAX_DEPTH", "100")
            .output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("stack overflow (recursion too deep: 100 frames; RAYLANG_MAX_DEPTH raises the limit)"), "{flags:?}: {err}");
    }
    let (out, _err, code) = ray(&cwd, &["run", path.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "200");
}

/// M324 (ray808 #17): `ray <cmd> --help` es ayuda en TODOS los subcomandos. Antes `ray dev --help`
/// arrancaba el modo dev, `ray new --help` creaba un proyecto llamado `--help` y `ray upgrade
/// --help` intentaba descargar `v--help`.
#[test]
fn every_subcommand_answers_help_without_acting() {
    let dir = tmp("help_everywhere");
    for cmd in ["new", "run", "profile", "dev", "check", "build", "test", "add", "remove", "update", "search", "fetch", "upgrade"] {
        let (out, err, code) = ray(&dir, &[cmd, "--help"]);
        assert_eq!(code, 0, "{cmd} --help\n{err}");
        assert!(out.starts_with(&format!("usage: ray {cmd}")), "{cmd}: {out}");
        assert!(out.lines().count() >= 2, "{cmd}: la descripción va debajo: {out}");
        let (out_h, _e, code_h) = ray(&dir, &[cmd, "-h"]);
        assert_eq!(code_h, 0);
        assert_eq!(out_h, out, "{cmd}: -h == --help");
    }
    assert!(!dir.join("--help").exists(), "`ray new --help` no crea un proyecto");
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "ningún subcomando dejó rastro");
    // Un `--help` que NO va primero sigue siendo del programa (`ray run prog.ray --help`).
    std::fs::write(dir.join("p.ray"), "fn main() {\n    print(args());\n}\n").unwrap();
    let (out, _e, code) = ray(&dir, &["run", "p.ray", "--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--help"), "{out}");
}

/// M326 (findings #100): el valor de una `const` de un módulo NO raíz puede referenciar otra
/// `const` del mismo módulo (`[B, 3]`): el loader la cualifica como en los cuerpos de función.
#[test]
fn module_constants_may_reference_sibling_constants() {
    let dir = tmp("module_consts");
    std::fs::write(dir.join("ray.toml"), "[package]\nname = \"mc\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/tables.ray"), "pub const B: int = 2;\npub const X: [int] = [B, 3];\nconst PRIVATE: int = 7;\npub const PAIRS: [(int, int)] = [(PRIVATE, B)];\n").unwrap();
    std::fs::write(dir.join("src/main.ray"), "import tables;\n\nfn main() {\n    print(tables.X);\n    print(tables.PAIRS);\n}\n").unwrap();
    let (out, err, code) = ray(&dir, &["run"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "[2, 3]\n[(7, 2)]\n");
    // Una `const` no declarada sigue siendo el error de siempre.
    std::fs::write(dir.join("src/tables.ray"), "pub const X: [int] = [B, 3];\n").unwrap();
    std::fs::write(dir.join("src/main.ray"), "import tables;\n\nfn main() {\n    print(tables.X);\n}\n").unwrap();
    let (_o, err, code) = ray(&dir, &["run"]);
    assert_eq!(code, 65);
    assert!(err.contains("must be a constant expression"), "{err}");
}

/// M326 (findings #105): `assert_eq_msg` dice QUÉ se comparaba.
#[test]
fn assert_eq_msg_names_what_is_compared() {
    let dir = tmp("assert_eq_msg");
    std::fs::write(dir.join("p.ray"), "fn main() {\n    assert_eq_msg(1 + 1, 2, \"sum\");\n    assert_eq_msg(420, 384, \"permission bits\");\n}\n").unwrap();
    let (_o, err, code) = ray(&dir, &["run", "p.ray"]);
    assert_eq!(code, 70, "{err}");
    assert!(err.contains("assert_eq failed: permission bits: 420 != 384"), "{err}");
}

/// M366 (ray-ds): `ray run tools/src/main.ray` desde un directorio SIN `ray.toml` toma el proyecto
/// del archivo — su manifiesto y sus `[dependencies]` (aquí un paquete hermano por `path:`). Un
/// cwd dentro de otro proyecto sigue mandando: el archivo de fuera se trata como módulo suelto.
#[test]
fn run_from_outside_a_project_adopts_the_project_of_the_file() {
    let base = tmp("adopt_project");
    // Un paquete-librería hermano y un proyecto `tools/` que depende de él por ruta.
    let pkg = base.join("greet");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("ray.toml"), "[package]\nname = \"greet\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(pkg.join("hello.ray"), "pub fn hi(n: string) -> string { \"hi \" + n }\n").unwrap();
    let tools = base.join("tools");
    std::fs::create_dir_all(tools.join("src")).unwrap();
    std::fs::write(
        tools.join("ray.toml"),
        "[package]\nname = \"tools\"\nversion = \"0.1.0\"\nentry = \"src/main.ray\"\n\n[dependencies]\ngreet = \"path:../greet\"\n",
    )
    .unwrap();
    std::fs::write(tools.join("src/main.ray"), "import greet/hello;\n\nfn main() {\n    print(hello.hi(\"tools\"));\n}\n").unwrap();
    // Desde la raíz del monorepo (sin ray.toml): el proyecto es el del archivo.
    let (out, err, code) = ray(&base, &["run", "tools/src/main.ray"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "hi tools");
    // `ray check` y `ray test` por el mismo camino.
    let (_o, err, code) = ray(&base, &["check", "tools/src/main.ray"]);
    assert_eq!(code, 0, "{err}");
    // Un cwd DENTRO de otro proyecto (una app con su entrada) manda: ahí `greet/hello` no resuelve.
    let other = base.join("other");
    std::fs::create_dir_all(other.join("src")).unwrap();
    std::fs::write(other.join("ray.toml"), "[package]\nname = \"someapp\"\nversion = \"0.1.0\"\nentry = \"src/main.ray\"\n").unwrap();
    std::fs::write(other.join("src/main.ray"), "fn main() {}\n").unwrap();
    let (_o, err, code) = ray(&other, &["run", "../tools/src/main.ray"]);
    assert_ne!(code, 0);
    assert!(err.contains("greet/hello") || err.contains("could not read module"), "{err}");
}
