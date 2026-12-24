//! IDEAS §51 pieza B — el servidor MCP (`ray mcp`): el bucle escribir→verificar→corregir para
//! agentes LLM. Habla JSON-RPC 2.0 delimitado por línea sobre stdio; las tools que ejecutan
//! código van por subproceso del propio binario con fuel/heap/plazo. Aquí se pilota el servidor
//! REAL por stdin/stdout (como `lsp_cli.rs`) y se ejercitan las cinco tools de punta a punta.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_raylang"))
            .arg("mcp")
            // Fuel bajo SOLO para el test: en un build debug sobre un runner lento, quemar los
            // 100M de default tarda más que el plazo de pared y la bomba de bucle moría por
            // timeout en vez de por fuel (carrera vista en CI). Con 2M el corte por fuel llega
            // en fracciones de segundo en cualquier máquina; la semántica probada es la misma.
            .env("RAYLANG_MCP_FUEL", "2000000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("lanza ray mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Mcp { child, stdin, stdout }
    }

    /// Manda una petición (una línea) y devuelve la respuesta (una línea).
    fn ask(&mut self, req: &str) -> String {
        writeln!(self.stdin, "{req}").expect("escribe la petición");
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("lee la respuesta");
        line.trim().to_string()
    }

    /// Llama una tool con `arguments` ya serializados y devuelve el TEXTO del resultado
    /// (des-escapando el JSON de una forma suficiente para los asserts).
    fn call(&mut self, id: u32, tool: &str, arguments: &str) -> String {
        let req = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
        );
        let reply = self.ask(&req);
        // El texto está en result.content[0].text; para los asserts basta des-escapar \n, \" y \\.
        let marker = r#""text":""#;
        let start = reply.find(marker).map(|i| i + marker.len()).unwrap_or_else(|| panic!("sin text en: {reply}"));
        let rest = &reply[start..];
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => out.push(other),
                    None => break,
                },
                other => out.push(other),
            }
        }
        out
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// El handshake y las cinco tools, de punta a punta sobre el binario real.
#[test]
fn handshake_y_las_cinco_tools() {
    let mut mcp = Mcp::start();

    // initialize + tools/list
    let init = mcp.ask(r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#);
    assert!(init.contains(r#""name":"raylang""#), "initialize: {init}");
    let tools = mcp.ask(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
    for t in ["ray_check", "ray_run", "ray_test", "ray_fmt", "ray_doc"] {
        assert!(tools.contains(t), "tools/list trae {t}");
    }

    // ray_check: código válido → ok; inválido → el diagnóstico EXACTO con posición.
    let ok = mcp.call(2, "ray_check", r#"{"code":"fn main() { print(1); }"}"#);
    assert!(ok.contains("exit: 0"), "check ok: {ok}");
    let bad = mcp.call(3, "ray_check", r#"{"code":"fn main() { let x: int = \"s\"; }"}"#);
    assert!(bad.contains("type error at"), "check reporta el diagnóstico: {bad}");

    // ray_run: stdout + código de salida (= el int de main) + stdin pipeado.
    let run = mcp.call(4, "ray_run", r#"{"code":"fn main() -> int { print(\"hola\"); 7 }"}"#);
    assert!(run.contains("exit: 7") && run.contains("hola"), "run: {run}");
    let with_stdin = mcp.call(
        5,
        "ray_run",
        r#"{"code":"fn main() { match (input()) { Option.Some(l) => print(\"leido: \" + l), Option.None => print(\"nada\"), } }","stdin":"mundo\n"}"#,
    );
    assert!(with_stdin.contains("leido: mundo"), "run con stdin: {with_stdin}");

    // ray_run confinado: un bucle infinito lo corta el FUEL (no el plazo de pared).
    let bomb = mcp.call(6, "ray_run", r#"{"code":"fn main() { var i = 0; while (true) { i = i + 1; } }"}"#);
    assert!(!bomb.contains("exit: 0"), "el bucle infinito no sale 0: {bomb}");
    assert!(bomb.contains("fuel"), "el corte es por fuel: {bomb}");

    // ray_test: un test que pasa y uno que falla → exit 1 (hubo fallos, M101) + reporte.
    let tests = mcp.call(
        7,
        "ray_test",
        r#"{"code":"@test\nfn pasa() { assert_eq(2 + 2, 4); }\n@test\nfn falla() { assert_eq(1, 2); }\nfn main() { }"}"#,
    );
    assert!(tests.contains("exit: 1"), "exit 1 = hubo fallos: {tests}");

    // ray_fmt: devuelve el fuente canónico.
    let fmt = mcp.call(8, "ray_fmt", r#"{"code":"fn main(){print(1);}"}"#);
    assert!(fmt.contains("fn main() {"), "fmt canónico: {fmt}");

    // ray_doc: firma + doc — de un builtin de tabla Y de un envoltorio del prelude
    // (parse_int: el assert laxo de antes dejaba pasar el "is not a builtin").
    let doc = mcp.call(9, "ray_doc", r#"{"symbol":"parse_int"}"#);
    assert!(doc.contains("-> Option<int>"), "firma del prelude en ray_doc: {doc}");
    let builtin = mcp.call(12, "ray_doc", r#"{"symbol":"len"}"#);
    assert!(builtin.contains("length of a collection"), "doc de builtin: {builtin}");
    let unknown = mcp.call(10, "ray_doc", r#"{"symbol":"no_existe"}"#);
    assert!(unknown.contains("is not a builtin"), "símbolo desconocido: {unknown}");

    // resources/read: sirve el llms.txt embebido.
    let res = mcp.ask(r#"{"jsonrpc":"2.0","id":11,"method":"resources/read","params":{"uri":"raylang://llms.txt"}}"#);
    assert!(res.contains("raylang for LLMs"), "recurso llms.txt: {res}");
}

/// Dogfood raydesk — el modo PROYECTO (`path`): check/run/test contra un proyecto REAL en
/// disco, con módulos propios y un paquete por `path:` — todo lo que el modo snippet no
/// resuelve. Un directorio como path corre la entrada por defecto (o la suite entera).
#[test]
fn path_mode_resolves_a_real_project_with_deps() {
    let base = std::env::temp_dir().join("ray_mcp_project");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::create_dir_all(base.join("pkgs/greeter")).unwrap();
    std::fs::write(
        base.join("ray.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngreeter = \"path:pkgs/greeter\"\n",
    )
    .unwrap();
    std::fs::write(
        base.join("pkgs/greeter/ray.toml"),
        "[package]\nname = \"greeter\"\nversion = \"0.1.0\"\nentry = \"greeter.ray\"\n",
    )
    .unwrap();
    std::fs::write(
        base.join("pkgs/greeter/greeter.ray"),
        "pub fn hello(name: string) -> string {\n    \"hola, \" + name\n}\n",
    )
    .unwrap();
    std::fs::write(base.join("src/util.ray"), "pub fn shout(s: string) -> string {\n    s.to_upper()\n}\n").unwrap();
    std::fs::write(
        base.join("src/main.ray"),
        "import util;\nimport greeter/greeter;\n\nfn main() {\n    print(util.shout(greeter.hello(\"mcp\")));\n}\n\n@test\nfn shout_works() {\n    assert_eq(util.shout(\"ab\"), \"AB\");\n}\n",
    )
    .unwrap();

    let mut mcp = Mcp::start();
    let _ = mcp.ask(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let main_path = base.join("src/main.ray");
    let main_path = main_path.to_str().unwrap();
    let dir_path = base.to_str().unwrap();

    // check por archivo: los imports del proyecto y el paquete resuelven.
    let check = mcp.call(2, "ray_check", &format!(r#"{{"path":"{main_path}"}}"#));
    assert!(check.contains("compiles"), "check en proyecto: {check}");
    // raycdc #407: un MÓDULO sin `main` se verifica como módulo (antes: «missing entry function»).
    let util_path = base.join("src/util.ray");
    let module = mcp.call(20, "ray_check", &format!(r#"{{"path":"{}"}}"#, util_path.to_str().unwrap()));
    assert!(module.contains("compiles (module without main)"), "check de un módulo: {module}");
    // run por DIRECTORIO: resuelve la entrada por defecto.
    let run = mcp.call(3, "ray_run", &format!(r#"{{"path":"{dir_path}"}}"#));
    assert!(run.contains("HOLA, MCP"), "run del proyecto: {run}");
    // test por directorio: la suite entera, como `ray test`.
    let test = mcp.call(4, "ray_test", &format!(r#"{{"path":"{dir_path}"}}"#));
    assert!(test.contains("all passed"), "suite del proyecto: {test}");
    // Una ruta inexistente falla claro, no en silencio.
    let missing = mcp.call(5, "ray_check", r#"{"path":"/nope/definitely/missing.ray"}"#);
    assert!(missing.contains("path not found"), "{missing}");
    // M323 (findings #98): fmt por archivo — devuelve el canónico y NO toca el archivo.
    std::fs::write(base.join("src/messy.ray"), "fn f() {   print(  1+2 ); }\n").unwrap();
    let messy = base.join("src/messy.ray");
    let fmt = mcp.call(6, "ray_fmt", &format!(r#"{{"path":"{}"}}"#, messy.to_str().unwrap()));
    assert!(fmt.contains("print(1 + 2);"), "fmt por path: {fmt}");
    assert_eq!(std::fs::read_to_string(&messy).unwrap(), "fn f() {   print(  1+2 ); }\n");
    // raymcp #306: fmt por directorio COMPRUEBA — lista lo que cambiaría (exit 1) y no reescribe.
    let fmt_dir = mcp.call(7, "ray_fmt", &format!(r#"{{"path":"{dir_path}"}}"#));
    assert!(fmt_dir.contains("would format") && fmt_dir.contains("messy.ray"), "fmt de un directorio: {fmt_dir}");
    assert_eq!(std::fs::read_to_string(&messy).unwrap(), "fn f() {   print(  1+2 ); }\n");
}

/// M150 — `ray_doc` con `path`: los símbolos del PROYECTO y de sus paquetes descargados
/// (el agente aprendía la API del framework leyendo el fuente a mano).
#[test]
fn ray_doc_resolves_project_and_package_symbols() {
    let base = std::env::temp_dir().join("ray_mcp_doc_project");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::create_dir_all(base.join(".ray-deps/toolkit")).unwrap();
    std::fs::write(base.join("ray.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(
        base.join("src/helpers.ray"),
        "/// Doubles a number.\npub fn double(n: int) -> int {\n    n * 2\n}\n",
    )
    .unwrap();
    std::fs::write(
        base.join(".ray-deps/toolkit/kit.ray"),
        "/// Greets loudly.\npub fn greet(name: string) -> string {\n    name.to_upper()\n}\n",
    )
    .unwrap();

    let mut mcp = Mcp::start();
    let _ = mcp.ask(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    let dir = base.to_str().unwrap();
    // Módulo propio por stem.
    let d = mcp.call(2, "ray_doc", &format!(r#"{{"symbol":"helpers.double","path":"{dir}"}}"#));
    assert!(d.contains("double(n: int) -> int") && d.contains("Doubles"), "{d}");
    // Paquete por NOMBRE DE PAQUETE (el dir bajo .ray-deps), no por stem.
    let d = mcp.call(3, "ray_doc", &format!(r#"{{"symbol":"toolkit.greet","path":"{dir}"}}"#));
    assert!(d.contains("greet(name: string) -> string") && d.contains("Greets"), "{d}");
    // Sin path, el mismo símbolo cae al mensaje de no-encontrado (no resuelve proyectos).
    let d = mcp.call(4, "ray_doc", r#"{"symbol":"toolkit.greet"}"#);
    assert!(d.contains("is not a builtin"), "{d}");
}

/// raycourier #601 — `native: true`: `ray_run` compila el programa a un binario nativo y corre
/// ESE (lo que se distribuye), y `ray_test` corre las pruebas como binarios nativos. Sin fuel:
/// un bucle infinito lo para el plazo de pared, que se lleva al proceso entero.
#[test]
fn native_mode_runs_the_compiled_binary() {
    let mut mcp = Mcp::start();
    // Lo que distingue al binario de la VM: `process.self_command()` es él mismo, no `ray run`.
    let run = mcp.call(
        1,
        "ray_run",
        r#"{"native":true,"code":"import std/process;\nfn main() -> int { let me = process.self_command(); print(to_string(me.len()) + \" \" + input().unwrap_or(\"nada\")); 7 }","stdin":"mundo\n"}"#,
    );
    assert!(run.contains("exit: 7"), "el exit es el de main: {run}");
    assert!(run.contains("1 mundo"), "corre el binario (self_command de un elemento) con su stdin: {run}");

    // Un programa que no compila: el diagnóstico del compilador, no una ejecución.
    let broken = mcp.call(2, "ray_run", r#"{"native":true,"code":"fn main() { let x: int = \"no\"; }"}"#);
    assert!(broken.contains("native build failed"), "{broken}");
    assert!(broken.contains("type error"), "{broken}");

    // Sin fuel no hay corte por instrucciones: manda el plazo de pared.
    let started = std::time::Instant::now();
    let bomb = mcp.call(3, "ray_run", r#"{"native":true,"code":"fn main() { var i = 0; while (true) { i = i + 1; } }"}"#);
    assert!(bomb.contains("timeout: the program did not finish within 10 s"), "{bomb}");
    assert!(started.elapsed() < std::time::Duration::from_secs(120), "el plazo corta: {:?}", started.elapsed());

    let tests = mcp.call(
        4,
        "ray_test",
        r#"{"native":true,"code":"@test\nfn passes() { assert_eq(2 + 2, 4); }\n@test\nfn fails() { assert_eq(1, 2); }\nfn main() { }"}"#,
    );
    assert!(tests.contains("native binaries"), "corre en nativo: {tests}");
    assert!(tests.contains("exit: 1"), "exit 1 = hubo fallos: {tests}");
}
