//! `ray mcp` — servidor MCP (Model Context Protocol) por stdio (IDEAS §51, pieza B).
//!
//! "El LSP para agentes": el bucle escribir→verificar→corregir que convierte la alucinación
//! de un LLM en iteración. **Cliente 100% externo** (como `lsp.rs`/`repl.rs`/`test_runner.rs`):
//! cero cambios en el core y cero dependencias de Cargo — MCP es JSON-RPC 2.0 con mensajes
//! delimitados por línea sobre stdin/stdout, y el JSON reusa el del LSP (`lsp::json`).
//!
//! Las tools que EJECUTAN código del invitado (`ray_run`/`ray_test`/`ray_check`/`ray_fmt`) van
//! por **subproceso del propio binario** (`current_exe`): aislamiento por proceso (la única
//! parada fiable del proyecto), stdout del invitado separado del canal MCP, y los límites de
//! embebido de M42 (`--fuel`, `--heap`) + un plazo de pared con kill. `ray_doc` es en-proceso
//! (consulta el registro de builtins). Los recursos `raylang://llms.txt` (contexto destilado,
//! pieza A) y `raylang://reference.md` (catálogo completo de firmas) van embebidos con
//! `include_str!`, como la stdlib; las **instructions** del `initialize` dirigen al cliente a
//! leerlos ANTES de asumir que una feature falta (el antídoto del patrón "propuse lo que ya
//! existía").

use crate::lsp::json::{self, Json};
use std::io::{BufRead, Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Límite de instrucciones de la VM para `ray_run` (M42.1): ~1 s de CPU en release.
const FUEL: u64 = 100_000_000;

/// El fuel efectivo: `RAYLANG_MCP_FUEL` manda sobre el default. Existe por los tests: en un
/// build DEBUG sobre un runner lento, quemar los 100M puede tardar más que el plazo de pared
/// y la bomba de bucle moriría por timeout en vez de por fuel (carrera observada en CI);
/// bajando el fuel, el corte por fuel queda MUY por debajo del plazo en cualquier máquina.
fn fuel_limit() -> u64 {
    std::env::var("RAYLANG_MCP_FUEL").ok().and_then(|v| v.parse().ok()).unwrap_or(FUEL)
}
/// Tope de objetos vivos del heap para `ray_run` (M42.2).
const HEAP: u64 = 1_000_000;
/// Plazo de pared por tool que ejecuta un subproceso (un invitado bloqueado en red/stdin no
/// consume fuel): pasado el plazo, kill al hijo y se reporta el timeout.
const WALL_MS: u64 = 10_000;
/// Plazo de pared de lo que COMPILA un binario nativo (`native: true`): el build de `ray_run` y
/// la corrida entera de `ray_test`. Un build en frío compila también el runtime.
const NATIVE_WALL_MS: u64 = 300_000;
/// Tope de salida reportada por flujo (stdout/stderr): el resto se trunca con aviso.
const MAX_OUT: usize = 64 * 1024;

/// El contexto destilado de la pieza A, embebido: el *resource* que sirve este servidor.
const LLMS_TXT: &str = include_str!("../llms.txt");
// El catálogo completo de firmas por módulo (pieza B): el mapa que evita "proponer" superficies
// que ya existen. Embebido como llms.txt — la stdlib no vive en disco del lado del cliente.
// M197: el catálogo en INGLÉS (los agentes trabajan mejor con él; `tests/docs_i18n.rs` lo mantiene
// sincronizado con REFERENCE.md).
const REFERENCE_MD: &str = include_str!("../REFERENCE.en.md");

/// Arranca el servidor sobre stdin/stdout reales (lo llama `ray mcp`).
pub fn run() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(stdin.lock(), stdout.lock());
}

/// El bucle del servidor: un mensaje JSON-RPC por línea; responde solo a peticiones (con `id`).
/// Genérico sobre los flujos para poder probarlo en memoria (como `lsp::serve`).
pub fn serve<R: BufRead, W: Write>(reader: R, mut writer: W) {
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(msg) = json::parse(line) else { continue };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
        let Some(id) = id else { continue }; // notificación (initialized, cancelled…): sin respuesta
        let reply = match method.as_str() {
            "initialize" => result(id, initialize_result()),
            "ping" => result(id, Json::Obj(vec![])),
            "tools/list" => result(id, Json::Obj(vec![("tools".into(), tools_list())])),
            "tools/call" => {
                let name = msg.get("params").and_then(|p| p.get("name")).and_then(|n| n.as_str()).unwrap_or("");
                let args = msg.get("params").and_then(|p| p.get("arguments")).cloned().unwrap_or(Json::Obj(vec![]));
                match call_tool(name, &args) {
                    Ok(text) => result(id, tool_result(&text, false)),
                    Err(text) => result(id, tool_result(&text, true)),
                }
            }
            "resources/list" => result(id, Json::Obj(vec![("resources".into(), resources_list())])),
            "resources/read" => {
                let uri = msg.get("params").and_then(|p| p.get("uri")).and_then(|u| u.as_str()).unwrap_or("");
                let body = match uri {
                    "raylang://llms.txt" => Some(("text/plain", LLMS_TXT)),
                    "raylang://reference.md" => Some(("text/markdown", REFERENCE_MD)),
                    _ => None,
                };
                match body {
                    Some((mime, text)) => {
                        result(id, Json::Obj(vec![("contents".into(), Json::Arr(vec![Json::Obj(vec![
                            ("uri".into(), Json::Str(uri.into())),
                            ("mimeType".into(), Json::Str(mime.into())),
                            ("text".into(), Json::Str(text.into())),
                        ])]))]))
                    }
                    None => error(id, -32602, &format!("unknown resource: {uri}")),
                }
            }
            _ => error(id, -32601, &format!("method not found: {method}")),
        };
        let _ = writeln!(writer, "{}", reply.serialize());
        let _ = writer.flush();
    }
}

/// La respuesta a `initialize`: versión de protocolo, capacidades (tools + resources), info e
/// **instructions** — el "system prompt" del servidor que los clientes incorporan. Nació de un
/// patrón real: tres reportes seguidos de un proyecto proponían features QUE YA EXISTÍAN
/// (inflate/M64, stdin_pipe/M100v3, FFI/M41) porque el modelo exploraba a ciegas; esto le dice
/// desde el primer mensaje dónde está el mapa.
fn initialize_result() -> Json {
    Json::Obj(vec![
        ("protocolVersion".into(), Json::Str("2024-11-05".into())),
        ("capabilities".into(), Json::Obj(vec![
            ("tools".into(), Json::Obj(vec![])),
            ("resources".into(), Json::Obj(vec![])),
        ])),
        ("serverInfo".into(), Json::Obj(vec![
            ("name".into(), Json::Str("raylang".into())),
            ("version".into(), Json::Str(env!("CARGO_PKG_VERSION").into())),
        ])),
        ("instructions".into(), Json::Str(
            "Before writing raylang or concluding that a feature is missing, read the \
             raylang://llms.txt resource (the distilled language context and stdlib map). \
             For exact signatures use the ray_doc tool; for the full per-module catalog read \
             raylang://reference.md. The stdlib is embedded in the toolchain (no std/ \
             directory on disk) — file searches will NOT find it. WORK LIKE A DEVELOPER, not \
             a snippet machine: for anything beyond a one-file experiment, create a real \
             project (ray.toml + src/), split modules, add Tier-2 packages with \
             [dependencies] (net = production webserver, web = the Express-style framework — \
             the recommended base for servers and desktop/mobile backends; rpc, db; discover \
             more in the public index, github.com/ray-language/ray-index, or with \
             'ray search'), and validate by passing 'path' to ray_check/ray_run/ray_test — \
             they run with the project as context, so multi-file imports and dependencies \
             resolve exactly like 'ray run'. Pass 'path' to ray_doc as well to look up the \
             signatures of the project's own modules and of its Tier-2 dependencies \
             (e.g. http.stream_with from net). The 'code' form of those tools is only for \
             quick self-contained experiments (isolated temp dir: project files and packages \
             do not resolve there). If you also have shell access, the ray binary itself \
             (ray run / ray test / ray build) is the same loop.".into(),
        )),
    ])
}

/// Un `result` JSON-RPC.
fn result(id: Json, value: Json) -> Json {
    Json::Obj(vec![
        ("jsonrpc".into(), Json::Str("2.0".into())),
        ("id".into(), id),
        ("result".into(), value),
    ])
}

/// Un `error` JSON-RPC.
fn error(id: Json, code: i64, message: &str) -> Json {
    Json::Obj(vec![
        ("jsonrpc".into(), Json::Str("2.0".into())),
        ("id".into(), id),
        ("error".into(), Json::Obj(vec![
            ("code".into(), Json::Num(code as f64)),
            ("message".into(), Json::Str(message.into())),
        ])),
    ])
}

/// El resultado de una tool: un bloque de texto (+ `isError` para fallos del ENVOLTORIO —
/// un diagnóstico del compilador es un resultado normal: es el feedback que el modelo necesita).
fn tool_result(text: &str, is_error: bool) -> Json {
    Json::Obj(vec![
        ("content".into(), Json::Arr(vec![Json::Obj(vec![
            ("type".into(), Json::Str("text".into())),
            ("text".into(), Json::Str(text.into())),
        ])])),
        ("isError".into(), Json::Bool(is_error)),
    ])
}

/// El esquema `{code: string}` que comparten las tools de código.
fn code_schema(desc: &str) -> Json {
    Json::Obj(vec![
        ("type".into(), Json::Str("object".into())),
        ("properties".into(), Json::Obj(vec![(
            "code".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("string".into())),
                ("description".into(), Json::Str(desc.into())),
            ]),
        ), (
            "path".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("string".into())),
                ("description".into(), Json::Str(
                    "Instead of 'code': a .ray file (or project directory) ON DISK. Runs with \
                     the file's project as context (nearest ray.toml upward): multi-file \
                     imports and [dependencies] packages resolve — use this for real projects."
                        .into(),
                )),
            ]),
        )])),
        ("required".into(), Json::Arr(vec![])),
    ])
}

/// Las tools que solo leen: devuelven texto sin ejecutar el programa ni tocar el disco. Se
/// declaran con `annotations.readOnlyHint`, la pista que deja a un cliente correrlas sin pedir
/// permiso.
const READ_ONLY_TOOLS: [&str; 2] = ["ray_fmt", "ray_doc"];

/// `ray_check` no ejecuta el programa, pero con una ruta puede descargar las dependencias del
/// proyecto a `.ray-deps/`: no es de solo lectura, y lo que cambia se puede deshacer y repetir
/// (raycourier #601). Se declara con `destructiveHint: false` e `idempotentHint: true`.
/// `ray_run` y `ray_test` ejecutan código con el disco, la red y los procesos del usuario: no
/// llevan ninguna pista, y un cliente debe tratarlas como lo que son.
const REVERSIBLE_TOOLS: [&str; 1] = ["ray_check"];

/// La propiedad `native` de `ray_run` y `ray_test` (raycourier #601).
fn native_property(desc: &str) -> (String, Json) {
    ("native".into(), Json::Obj(vec![("type".into(), Json::Str("boolean".into())), ("description".into(), Json::Str(desc.into()))]))
}

/// Una definición de tool para `tools/list`.
fn tool(name: &str, desc: &str, schema: Json) -> Json {
    let mut fields = vec![
        ("name".into(), Json::Str(name.into())),
        ("description".into(), Json::Str(desc.into())),
        ("inputSchema".into(), schema),
    ];
    if READ_ONLY_TOOLS.contains(&name) {
        fields.push(("annotations".into(), Json::Obj(vec![("readOnlyHint".into(), Json::Bool(true))])));
    } else if REVERSIBLE_TOOLS.contains(&name) {
        fields.push((
            "annotations".into(),
            Json::Obj(vec![
                ("destructiveHint".into(), Json::Bool(false)),
                ("idempotentHint".into(), Json::Bool(true)),
            ]),
        ));
    }
    Json::Obj(fields)
}

/// Las cinco tools (IDEAS §51): check / run / test / fmt / doc.
fn tools_list() -> Json {
    let run_schema = Json::Obj(vec![
        ("type".into(), Json::Str("object".into())),
        ("properties".into(), Json::Obj(vec![
            ("code".into(), Json::Obj(vec![
                ("type".into(), Json::Str("string".into())),
                ("description".into(), Json::Str("A complete raylang program (must define fn main).".into())),
            ])),
            ("stdin".into(), Json::Obj(vec![
                ("type".into(), Json::Str("string".into())),
                ("description".into(), Json::Str("Text piped to the program's stdin (optional).".into())),
            ])),
            ("path".into(), Json::Obj(vec![
                ("type".into(), Json::Str("string".into())),
                ("description".into(), Json::Str(
                    "Instead of 'code': a .ray file (or project directory) ON DISK, run with \
                     its project as context (multi-file imports and [dependencies] resolve)."
                        .into(),
                )),
            ])),
            native_property(
                "true = compile the program to a native binary (ray build --native) and run THAT, \
                 the way it ships: no instruction fuel and no heap cap, only the wall clocks \
                 (300 s to build, 10 s to run). Needs the Rust toolchain. Default false (VM).",
            ),
        ])),
        ("required".into(), Json::Arr(vec![])),
    ]);
    let mut test_schema = code_schema("A raylang source file with @test functions.");
    if let Json::Obj(fields) = &mut test_schema
        && let Some((_, Json::Obj(props))) = fields.iter_mut().find(|(k, _)| k == "properties")
    {
        props.push(native_property(
            "true = run the tests as native binaries (ray test --native), one per suite, with a \
             300 s wall clock for building and running. Needs the Rust toolchain. Default false (VM).",
        ));
    }
    let doc_schema = Json::Obj(vec![
        ("type".into(), Json::Str("object".into())),
        ("properties".into(), Json::Obj(vec![(
            "symbol".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("string".into())),
                ("description".into(), Json::Str("A builtin, prelude or module function: 'len', 'parse_int', 'json.parse', 'kv.set' — and with 'path', a project/package symbol like 'framework.listen' or 'web.listen'.".into())),
            ]),
        ), (
            "path".into(),
            Json::Obj(vec![
                ("type".into(), Json::Str("string".into())),
                ("description".into(), Json::Str("Optional: a project file/directory — also resolves symbols from that project's own modules and its .ray-deps packages.".into())),
            ]),
        )])),
        ("required".into(), Json::Arr(vec![Json::Str("symbol".into())])),
    ]);
    Json::Arr(vec![
        tool(
            "ray_check",
            "Type-check raylang without running it: pass 'code' (a self-contained snippet) or 'path' (a real file/project on disk — imports and [dependencies] resolve). Returns 'ok' or the exact compiler diagnostics (up to 20, with positions). Fix what it reports.",
            code_schema("A complete raylang source file."),
        ),
        tool(
            "ray_run",
            "Run raylang on the VM (limited: instruction fuel, heap cap and a 10 s wall clock): pass 'code' (snippet) or 'path' (a real file/project — the way to validate multi-file work). Returns exit code, stdout and stderr; the exit code is main's int return. 'native': true runs the compiled native binary instead (what ships; behaviour that differs from the VM shows up here). The program has the user's disk, network and processes either way.",
            run_schema,
        ),
        tool(
            "ray_test",
            "Run @test functions: pass 'code' (snippet) or 'path' (a project — runs its whole suite like 'ray test'). Reports each test and a summary; the exit code is the number of failures. 'native': true runs them as native binaries.",
            test_schema,
        ),
        tool(
            "ray_fmt",
            "Format a raylang program canonically: pass 'code' (a snippet) or 'path' (a .ray file on disk). Returns the formatted source (the file is not modified). With 'path' = a project directory it CHECKS every .ray under it instead: lists 'would format <file>' and exits 1 when any is not canonical (nothing is rewritten).",
            code_schema("A raylang source file to format."),
        ),
        tool(
            "ray_doc",
            "Signature and documentation of a raylang symbol: builtins, prelude, std/* module functions and trait methods — and, given 'path', the project's own modules and its .ray-deps packages (e.g. 'web.listen'). Kills API hallucination: check before calling anything you are not sure exists.",
            doc_schema,
        ),
    ])
}

/// Los recursos publicados: el contexto destilado "raylang for LLMs" (pieza A) y el catálogo
/// completo de firmas REFERENCE.md (pieza B).
fn resources_list() -> Json {
    Json::Arr(vec![
        Json::Obj(vec![
            ("uri".into(), Json::Str("raylang://llms.txt".into())),
            ("name".into(), Json::Str("raylang for LLMs".into())),
            ("description".into(), Json::Str("Distilled context for writing correct raylang: the delta vs Rust, canonical forms, exact error messages. Read this FIRST.".into())),
            ("mimeType".into(), Json::Str("text/plain".into())),
        ]),
        Json::Obj(vec![
            ("uri".into(), Json::Str("raylang://reference.md".into())),
            ("name".into(), Json::Str("raylang reference".into())),
            ("description".into(), Json::Str("The full signature catalog, module by module (stdlib, builtins, prelude). Check here before assuming a feature is missing — the stdlib is embedded, file searches will not find it.".into())),
            ("mimeType".into(), Json::Str("text/markdown".into())),
        ]),
    ])
}

/// Despacha una tool. `Ok(texto)` es un resultado (incluidos diagnósticos del compilador);
/// `Err(texto)` es un fallo del envoltorio (argumento ausente, timeout, E/S).
fn call_tool(name: &str, args: &Json) -> Result<String, String> {
    // check/run/test aceptan `code` (snippet autocontenido en un tmp) O `path` (dogfood
    // raydesk: un archivo/proyecto REAL en disco — imports multi-archivo y paquetes de
    // [dependencies] resuelven contra su ray.toml, como haría `ray run`).
    let code = || args.get("code").and_then(|c| c.as_str()).ok_or("missing argument: pass 'code' (a self-contained program) or 'path' (a .ray file or project dir on disk)".to_string());
    let path = args.get("path").and_then(|c| c.as_str());
    let native = matches!(args.get("native"), Some(Json::Bool(true)));
    // Quien lanza el servidor puede negar el modo nativo: sin fuel ni tope de heap, lo único
    // que acota al programa es el plazo.
    if native && std::env::var("RAYLANG_MCP_NATIVE").is_ok_and(|v| v == "0" || v == "off") {
        return Err("native mode is disabled on this server (RAYLANG_MCP_NATIVE=0): run without 'native'".to_string());
    }
    match name {
        "ray_check" => match path {
            // raycdc #407: una ruta puede ser un MÓDULO sin `main`; `ray check` lo verifica como
            // módulo (M270), `ray build` exigía la entrada. El snippet sigue siendo un programa.
            Some(p) => run_self_at(&["check"], p, None, Plan::VM),
            None => run_self(&["build"], code()?, None, Plan::VM),
        },
        "ray_run" => {
            let stdin = args.get("stdin").and_then(|s| s.as_str()).map(str::to_string);
            if native {
                return match path {
                    Some(p) => run_self_at(&[], p, stdin, Plan::NativeRun),
                    None => run_self(&[], code()?, stdin, Plan::NativeRun),
                };
            }
            let fuel = fuel_limit().to_string();
            let heap = HEAP.to_string();
            let run_args = ["run", "--deterministic", "--fuel", &fuel, "--heap", &heap];
            match path {
                Some(p) => run_self_at(&run_args, p, stdin, Plan::VM),
                None => run_self(&run_args, code()?, stdin, Plan::VM),
            }
        }
        "ray_test" => {
            let (test_args, plan): (&[&str], Plan) =
                if native { (&["test", "--native"], Plan::Child { wall_ms: NATIVE_WALL_MS, group: true }) } else { (&["test"], Plan::VM) };
            match path {
                Some(p) => run_self_at(test_args, p, None, plan),
                None => run_self(test_args, code()?, None, plan),
            }
        }
        // M323 (findings #98): `path` también aquí — un `.ray` real del proyecto. raymcp #306: un
        // directorio COMPRUEBA todos sus `.ray` (`ray fmt <dir>` sin `--write`: lista los que
        // cambiarían, exit 1), que es lo útil para un agente; el archivo imprime la canónica.
        "ray_fmt" => match path {
            Some(p) if std::path::Path::new(p).is_dir() => {
                let target = std::path::Path::new(p)
                    .canonicalize()
                    .map_err(|e| format!("could not resolve '{p}': {e}"))?;
                run_child(&["fmt"], Some(&target), &target, None, false, Plan::VM)
            }
            Some(p) => run_self_at(&["fmt"], p, None, Plan::VM),
            None => run_self(&["fmt"], code()?, None, Plan::VM),
        },
        "ray_doc" => {
            let symbol = args.get("symbol").and_then(|s| s.as_str()).ok_or("missing required argument 'symbol'")?;
            Ok(doc_text_at(symbol, args.get("path").and_then(|p| p.as_str())))
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

/// Firma + doc de un builtin (registro único, `src/builtins.rs`) o — *fallback* — de un
/// envoltorio del **prelude** (`parse_int`, `read_int`, `assert_eq`, `sort`…: funciones
/// raylang ordinarias, no filas de la tabla; cazado probando el MCP con Claude Code real).
// Producción entra por doc_text_at (call_tool); la forma corta la usan los tests y, desde M217,
// `ray doc <símbolo>` del CLI.
pub(crate) fn doc_text(symbol: &str) -> String {
    doc_text_at(symbol, None)
}

fn doc_text_at(symbol: &str, path: Option<&str>) -> String {
    let text = doc_text_raw(symbol, path);
    // M354 (rayauth R29): un alias `type X = M.T` trae debajo la doc del tipo destino (los campos de
    // `webserver.ServeOptions` cuando se pregunta por `framework.ListenOptions`), si se resuelve.
    if let Some(target) = alias_target(&text)
        && target.contains('.')
    {
        let target_doc = doc_text_raw(&target, path);
        if !target_doc.contains("is not a builtin") {
            return format!("{text}\n\nalias of {target}:\n{target_doc}");
        }
    }
    text
}

/// El destino de la primera línea `modulo: type X<…> = Destino<…>` de un doc, sin genéricos.
fn alias_target(text: &str) -> Option<String> {
    let first = text.lines().next()?;
    let (_, rest) = first.split_once(": type ")?;
    let (_, target) = rest.split_once(" = ")?;
    let target = target.split('<').next()?.trim();
    (!target.is_empty()).then(|| target.to_string())
}

/// El módulo `std/*` que exporta la función `symbol` (el primero, por orden de nombre).
fn std_owner(symbol: &str) -> Option<&'static str> {
    let needle = format!("pub fn {symbol}(");
    let mut names = crate::stdlib::names();
    names.sort_unstable();
    names.into_iter().find(|name| {
        crate::stdlib::embedded(name).is_some_and(|src| src.lines().any(|l| l.starts_with(&needle)))
    })
}

fn doc_text_raw(symbol: &str, path: Option<&str>) -> String {
    let sig = crate::builtins::signature(symbol)
        .map(|(params, ret)| format!("{}({}) -> {}", symbol, params.join(", "), ret));
    let doc = crate::builtins::doc(symbol);
    // ray-sublime #411: la tabla de builtins también describe funciones que solo existen dentro
    // de un módulo (`sleep` es `time.sleep`, `floor` es `math.floor`). Presentarlas peladas
    // hacía creer que se podían llamar sin importar nada: se dice de qué módulo son.
    if (sig.is_some() || doc.is_some())
        && !crate::builtins::is_builtin(symbol)
        && prelude_doc_text(symbol).is_none()
        && let Some(module) = std_owner(symbol)
    {
        let stem = module.rsplit('/').next().unwrap_or(module);
        let head = match &sig {
            Some(s) => format!("{stem}.{s}"),
            None => format!("{stem}.{symbol}"),
        };
        let body = doc.map(|d| format!("\n{d}")).unwrap_or_default();
        return format!("{head}{body}\nNot a global: `import {module};` and call it as `{stem}.{symbol}(…)`.");
    }
    match (sig, doc) {
        (Some(s), Some(d)) => format!("{s}\n{d}"),
        (Some(s), None) => s,
        (None, Some(d)) => format!("{symbol}: {d}"),
        (None, None) => prelude_doc_text(symbol)
            .or_else(|| std_doc_text(symbol))
            .or_else(|| std_trait_method_doc(symbol))
            .or_else(|| std_module_listing(symbol))
            .or_else(|| path.and_then(|p| project_doc_text(symbol, p)))
            .or_else(|| path.and_then(|p| project_module_listing(symbol, p)))
            .unwrap_or_else(|| format!(
                "'{symbol}' is not a builtin, a prelude function, nor a public std/* function. \
                 For module functions use 'module.function' (e.g. 'json.parse', 'regex.find_all'); \
                 a bare module name (e.g. 'std/kv') lists its whole public surface; \
                 for a project's own modules or its Tier-2 dependencies (net, web, rpc, db…) \
                 pass 'path' (the project directory) as well; \
                 see the stdlib map in the raylang://llms.txt resource and the full \
                 catalog in raylang://reference.md."
            )),
    }
}


/// Firma + doc de una función PÚBLICA de un módulo `std/*` embebido (cazado probando el MCP:
/// `ray_doc` no cubría `json.parse`/`regex.find_all`…). Acepta `modulo.funcion` (p. ej.
/// `json.parse`) y, sin punto, busca el nombre en TODOS los módulos embebidos (primer match,
/// prefijado con su módulo). La firma sale del AST parseado del fuente embebido; la doc, de las
/// `///` contiguas encima del `pub fn` en el texto.
fn std_doc_text(symbol: &str) -> Option<String> {
    let (module, func) = match symbol.split_once('.') {
        Some((m, f)) => (Some(m.to_string()), f.to_string()),
        None => (None, symbol.to_string()),
    };
    // rayblob #282: el módulo se resuelve contra TODOS los embebidos por su último segmento —
    // `md5.md5_init` es `std/crypto/md5`, no solo `std/<m>` o `std/collections/<m>` (antes la API
    // incremental de MD5 existía pero `ray doc`/el MCP decían «no es una función pública de std»).
    let candidates: Vec<(String, &'static str)> = match &module {
        Some(m) => std_modules_named(m),
        None => crate::stdlib::names().iter().filter_map(|n| {
            crate::stdlib::embedded(n).map(|src| (n.to_string(), src))
        }).collect(),
    };
    for (mod_name, src) in candidates {
        if let Some(text) = source_symbol_doc(&mod_name, src, &func) {
            return Some(text);
        }
    }
    None
}

/// rayobs #295: `Tipo.método` para un método que un tipo de la stdlib recibe de un TRAIT del módulo
/// (`Proc.kill` → `ProcOps.kill` de `std/process`; también `process.Proc.kill`). `std_doc_text`
/// busca `módulo.función`, así que `Proc.kill` caía en «no es un builtin»: aquí se recorren los
/// `impl Trait for Tipo` de cada módulo embebido y se documenta el método del trait que cuadra.
fn std_trait_method_doc(symbol: &str) -> Option<String> {
    let (type_part, method) = symbol.rsplit_once('.')?;
    if method.is_empty() || type_part.is_empty() || symbol.contains('/') {
        return None;
    }
    // `process.Proc` acota al módulo; `Proc` busca en todos.
    let (module, type_name) = match type_part.rsplit_once('.') {
        Some((m, t)) => (Some(m), t),
        None => (None, type_part),
    };
    for mod_name in crate::stdlib::names() {
        if let Some(m) = module
            && mod_name.rsplit('/').next() != Some(m)
        {
            continue;
        }
        let Some(src) = crate::stdlib::embedded(mod_name) else { continue };
        let Ok(tokens) = crate::lexer::lex(src) else { continue };
        let Ok(prog) = crate::parser::parse(tokens) else { continue };
        let hit = prog.impls.iter().find(|i| {
            let target = match &i.target {
                crate::ast::Type::Struct(n, _) | crate::ast::Type::Enum(n, _) => n.as_str(),
                other => return format!("{other}") == type_name,
            };
            target == type_name && i.methods.iter().any(|f| f.name == method)
        });
        // La firma y las `///` salen del TRAIT del impl que cuadra (un `fn kill` libre u otro trait
        // con un método homónimo no se cuelan): se busca la declaración del método DESPUÉS de la
        // línea `pub trait Nombre`.
        if let Some(i) = hit
            && let Some(t) = prog.traits.iter().find(|t| t.is_pub && t.name == i.trait_name)
            && let Some(m) = t.methods.iter().find(|m| m.name == method)
        {
            let lines: Vec<&str> = src.lines().collect();
            let trait_at = lines.iter().position(|l| {
                let l = l.trim_start();
                l.starts_with(&format!("pub trait {} ", t.name)) || l.starts_with(&format!("pub trait {}<", t.name)) || l.starts_with(&format!("pub trait {}{{", t.name)) || l.starts_with(&format!("pub trait {}:", t.name))
            }).unwrap_or(0);
            let head = format!("fn {method}(");
            let mut doc_lines: Vec<&str> = Vec::new();
            if let Some(k) = lines[trait_at..].iter().position(|l| l.trim_start().starts_with(&head)) {
                let mut j = trait_at + k;
                while j > 0 && (lines[j - 1].trim_start().starts_with("///") || lines[j - 1].trim_start().starts_with("//")) {
                    j -= 1;
                    let l = lines[j].trim_start();
                    if l.starts_with("///") {
                        doc_lines.insert(0, l.trim_start_matches("///").trim());
                    }
                }
            }
            let text = format!("{mod_name}: {}", trait_method_signature(&t.name, m));
            return Some(if doc_lines.is_empty() { text } else { format!("{text}\n{}", doc_lines.join(" ")) });
        }
    }
    None
}

/// El núcleo del doc por-fuente: firma (fn pública o método de trait público) + las `///`
/// contiguas. Lo comparten la stdlib embebida y los fuentes de un PROYECTO (modo `path`).
fn source_symbol_doc(mod_name: &str, src: &str, func: &str) -> Option<String> {
    source_symbol_doc_with(mod_name, src, func, &|_| None)
}

/// `source_symbol_doc` de un ítem que una fachada re-exporta: `rename` nombra sus tipos como el
/// contrato (`raydoc::Contract::visible`), y esos ya no se califican con su módulo interno.
fn source_symbol_doc_with(mod_name: &str, src: &str, func: &str, rename: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    {
        let Ok(tokens) = crate::lexer::lex(src) else { return None };
        let Ok(mut prog) = crate::parser::parse(tokens) else { return None };
        // La función se toma ANTES de renombrar: sus tipos pasan una sola vez por «nombre del
        // contrato, y si no lo hay, el módulo de su `from … import`» (dos pasadas confundirían
        // un nombre de contrato con otro tipo importado que se llame igual).
        let function = prog.functions.iter().find(|f| f.is_pub && f.name == func).cloned();
        crate::raydoc::rename_types(&mut prog, rename);
        // Función pública top-level o, si no, un MÉTODO DE TRAIT público (dogfood raydesk:
        // la superficie de std/kv son los métodos de StoreOps — `s.get(k)`, `s.set(k, v)` —
        // y ray_doc los negaba; la firma sale del MethodSig, la doc del mismo escaneo de ///).
        // M202 (feedback 21 de ray-remote): también los TIPOS públicos del módulo — `ui.MenuItem`
        // devolvía "no existe" y el agente tenía que adivinar los campos compilando a ciegas. Un
        // struct muestra sus campos con tipo; un enum, sus variantes con payload.
        // raymcp #221: un tipo traído con `from llm/config import Config` se muestra con su módulo
        // (`-> llm/config.Config`): es lo que hay que importar para anotarlo.
        let imported: std::collections::HashMap<String, String> = prog
            .from_imports
            .iter()
            .flat_map(|fi| fi.names.iter().map(move |n| (n.alias.clone().unwrap_or_else(|| n.name.clone()), format!("{}.{}", fi.module, n.name))))
            .collect();
        let sig = if let Some(mut f) = function {
            crate::raydoc::rename_function(&mut f, &|written| rename(written).or_else(|| imported.get(written).cloned()));
            fn_signature(&f)
        } else if let Some((t, m)) = prog.traits.iter().filter(|t| t.is_pub).find_map(|t| {
            t.methods.iter().find(|m| m.name == func).map(|m| (t, m))
        }) {
            trait_method_signature(&t.name, m)
        } else if let Some(s) = prog.structs.iter().find(|s| s.is_pub && s.name == func) {
            struct_signature(s)
        } else if let Some(e) = prog.enums.iter().find(|e| e.is_pub && e.name == func) {
            enum_signature(e)
        } else if let Some(c) = prog.consts.iter().find(|c| c.is_pub && c.name == func) {
            // M305 (IDEAS §97 #11): las CONSTANTES públicas también son superficie
            // (`crypto.PASSWORD_ITERATIONS` existía y ray_doc lo negaba).
            const_signature(c)
        } else if let Some(t) = prog.traits.iter().find(|t| t.is_pub && t.name == func) {
            // raydata #205: el trait mismo (`ToJson`), con la firma de sus métodos.
            trait_signature(t)
        } else if let Some(a) = prog.type_aliases.iter().find(|a| a.is_pub && a.name == func) {
            // M354 (rayauth R29): los ALIAS de tipo públicos también (`framework.ListenOptions`
            // «no existía» y había que provocar un error de tipos para descubrir el struct).
            // `doc_text_at` añade después la doc del tipo destino cuando es de otro módulo.
            let tparams = if a.type_params.is_empty() { String::new() } else { format!("<{}>", a.type_params.join(", ")) };
            format!("type {}{tparams} = {}", a.name, a.target)
        } else {
            return None;
        };
        // Las `///` contiguas encima de la declaración (`pub fn f(`, `pub struct S {`, `pub enum E {`).
        let lines: Vec<&str> = src.lines().collect();
        let mut doc_lines: Vec<&str> = Vec::new();
        let heads = [
            format!("pub fn {func}("), format!("fn {func}("), format!("pub fn {func}<"),
            format!("pub struct {func} "), format!("pub struct {func}<"),
            format!("pub enum {func} "), format!("pub enum {func}<"),
            format!("pub const {func}:"), format!("pub const {func} "),
            format!("pub type {func} "), format!("pub type {func}<"),
            format!("pub trait {func} "), format!("pub trait {func}<"),
        ];
        if let Some(i) = lines.iter().position(|l| {
            let t = l.trim_start();
            heads.iter().any(|h| t.starts_with(h.as_str()))
        }) {
            let mut j = i;
            while j > 0 && (lines[j - 1].trim_start().starts_with("///") || lines[j - 1].trim_start().starts_with("//")) {
                j -= 1;
                let t = lines[j].trim_start();
                if t.starts_with("///") {
                    doc_lines.insert(0, t.trim_start_matches("///").trim());
                }
            }
        }
        let head = format!("{mod_name}: {sig}");
        let mut text = if doc_lines.is_empty() { head } else { format!("{head}\n{}", doc_lines.join(" ")) };
        // rayzip #199: un struct lista también la doc de sus campos (`Stat.mode` vale 0 en Windows).
        if let Some(s) = prog.structs.iter().find(|s| s.is_pub && s.name == func) {
            for (name, ty, doc) in crate::raydoc::field_docs(s, &lines) {
                if let Some(d) = doc {
                    text.push_str(&format!("\n  {name}: {ty} — {d}"));
                }
            }
        }
        Some(text)
    }
}


/// `const NOMBRE: tipo = valor` (M305): el valor solo si es un literal (lo habitual en una
/// constante pública); si no, la firma sin valor.
fn const_signature(c: &crate::ast::ConstDef) -> String {
    crate::raydoc::const_signature(c) // M326: una sola firma para raydoc y el MCP
}

/// `trait Nombre<T> { fn m(self, …) -> R; … }` (raydata #205): la forma que se implementa.
fn trait_signature(t: &crate::ast::TraitDef) -> String {
    let tparams = if t.type_params.is_empty() { String::new() } else { format!("<{}>", t.type_params.join(", ")) };
    let methods: Vec<String> = t
        .methods
        .iter()
        .map(|m| {
            let params: Vec<String> = m
                .params
                .iter()
                .map(|p| match &p.ty {
                    crate::ast::Type::SelfType if p.name == "self" => p.name.clone(),
                    ty => format!("{}: {ty}", p.name),
                })
                .collect();
            let ret = match &m.return_type {
                crate::ast::Type::Unit => String::new(),
                ty => format!(" -> {ty}"),
            };
            format!("fn {}({}){ret};", m.name, params.join(", "))
        })
        .collect();
    let supers = if t.supertraits.is_empty() { String::new() } else { format!(": {}", t.supertraits.join(" + ")) };
    format!("trait {}{tparams}{supers} {{ {} }}", t.name, methods.join(" "))
}

/// `struct Nombre<T> { campo: tipo, … }` — la forma que se escribe al construirlo (M202).
fn struct_signature(s: &crate::ast::StructDef) -> String {
    let tparams = if s.type_params.is_empty() { String::new() } else { format!("<{}>", s.type_params.join(", ")) };
    let fields: Vec<String> = s.fields.iter().map(|(n, t)| format!("{n}: {t}")).collect();
    format!("struct {}{tparams} {{ {} }}", s.name, fields.join(", "))
}

/// `enum Nombre<T> { Variante(tipos), Unit, … }` (M202).
fn enum_signature(e: &crate::ast::EnumDef) -> String {
    let tparams = if e.type_params.is_empty() { String::new() } else { format!("<{}>", e.type_params.join(", ")) };
    let variants: Vec<String> = e.variants.iter().map(|v| {
        if v.payload.is_empty() {
            v.name.clone()
        } else {
            let tys: Vec<String> = v.payload.iter().map(|t| t.to_string()).collect();
            format!("{}({})", v.name, tys.join(", "))
        }
    }).collect();
    format!("enum {}{tparams} {{ {} }}", e.name, variants.join(", "))
}

/// La firma legible de un método de trait (`nombre(recv, args) -> ret  [trait T — …]`). La
/// comparten la búsqueda por símbolo y el listado de módulo entero.
fn trait_method_signature(trait_name: &str, m: &crate::ast::MethodSig) -> String {
    let params: Vec<String> = m
        .params
        .iter()
        .map(|p| match &p.ty {
            crate::ast::Type::SelfType => p.name.clone(),
            ty => format!("{}: {ty}", p.name),
        })
        .collect();
    let ret = match &m.return_type {
        crate::ast::Type::Unit => String::new(),
        ty => format!(" -> {ty}"),
    };
    format!(
        "{}({}){ret}  [trait {trait_name} — method-call style: receiver.{}(…)]",
        m.name,
        params.join(", "),
        m.name
    )
}

/// M151 (raydesk ROADMAP #5, deseo menor): la superficie PÚBLICA de un módulo `std/*` entero —
/// `ray_doc "std/kv"` (o `"kv"` a secas) lista tipos, funciones y métodos de trait con firma,
/// en vez de responder "usa module.function".
fn std_module_listing(symbol: &str) -> Option<String> {
    // M305 (IDEAS §97 #34): también `std/collections/deque` y `collections/deque` (antes el `/`
    // interior lo descartaba y solo valía `deque` a secas).
    // rayblob #282: también `std/crypto/md5`, `crypto/md5` y `md5` a secas — cualquier módulo
    // embebido por su ruta completa o por su último segmento (antes solo `std/` y `std/collections/`).
    if symbol.contains('.') {
        return None;
    }
    let bare = symbol.rsplit('/').next().unwrap_or(symbol);
    let full = if symbol.starts_with("std/") { symbol.to_string() } else { format!("std/{symbol}") };
    let (name, src) = crate::stdlib::embedded(&full)
        .map(|s| (full.clone(), s))
        .or_else(|| std_modules_named(bare).into_iter().next())?;
    let import_path = name.clone();
    let lines = module_surface(src)?;
    // M376 (ray-ds #126): la doc de módulo (`//!`) va delante — es lo que dice QUÉ es el módulo
    // y lo que el listado de firmas no cuenta (p. ej. la sintaxis de las plantillas).
    let intro = crate::raydoc::module_doc(src).map(|d| format!("{d}\n\n")).unwrap_or_default();
    // M202/M206: la nota de cada listado dice cómo se llama lo que lista. Desde M206 UFCS resuelve
    // contra el módulo que declara el tipo del receptor: `x.f(…)` encadena con `import std/<m>;`
    // si `x` es un struct/enum de este módulo; sobre primitivos y tipos del prelude hace falta el
    // import sin calificar.
    Some(format!(
        "{name} — public surface ({} exports):\n{intro}{}\nUse ray_doc \"{}.<name>\" for the full doc of one export. \
         With `import {import_path};` call them qualified: `{bare}.f(x, …)`. Method-style chaining `x.f(…)` \
         (UFCS) works when `x` is a struct/enum declared by this module (pub functions taking it first); \
         on primitives or prelude types (`Option`/`Result`/`Map`) it needs `from {import_path} import f;`.",
        lines.len(),
        lines.join("\n"),
        bare
    ))
}

/// Los módulos embebidos cuyo ÚLTIMO segmento es `name` (`md5` → `std/crypto/md5`), con su fuente,
/// en el orden de la tabla (`std/<name>` va antes que los anidados, así que gana ante un homónimo).
fn std_modules_named(name: &str) -> Vec<(String, &'static str)> {
    crate::stdlib::names()
        .iter()
        .filter(|n| n.rsplit('/').next() == Some(name))
        .filter_map(|n| crate::stdlib::embedded(n).map(|src| (n.to_string(), src)))
        .collect()
}

/// Las firmas de la superficie PÚBLICA de un fuente raylang: structs, enums, constantes,
/// funciones y métodos de trait. `None` si no hay nada público (o no parsea). La comparten el
/// listado de un módulo `std/*` y el de un módulo de proyecto/paquete (M305).
fn module_surface(src: &str) -> Option<Vec<String>> {
    let tokens = crate::lexer::lex(src).ok()?;
    let prog = crate::parser::parse(tokens).ok()?;
    let mut lines: Vec<String> = Vec::new();
    for s in prog.structs.iter().filter(|s| s.is_pub) {
        lines.push(struct_signature(s));
    }
    for e in prog.enums.iter().filter(|e| e.is_pub) {
        lines.push(enum_signature(e));
    }
    for c in prog.consts.iter().filter(|c| c.is_pub) {
        lines.push(const_signature(c));
    }
    for f in prog.functions.iter().filter(|f| f.is_pub) {
        lines.push(fn_signature(f));
    }
    for t in prog.traits.iter().filter(|t| t.is_pub) {
        for m in &t.methods {
            lines.push(trait_method_signature(&t.name, m));
        }
    }
    if lines.is_empty() { None } else { Some(lines) }
}

/// rayhotel #485: las firmas de lo que un archivo re-exporta con `pub from` (el contrato de una
/// fachada `dir/mod.ray`), con el nombre con que se exporta si cambia.
fn reexport_lines(src: &str, file: &std::path::Path) -> Vec<String> {
    let mut lines = Vec::new();
    let items = crate::raydoc::reexports(src, file);
    for item in &items {
        let Ok(tokens) = crate::lexer::lex(&item.source) else { continue };
        let Ok(mut prog) = crate::parser::parse(tokens) else { continue };
        // Los tipos, como los nombra el contrato (`model.Booking` → `Booking`).
        let contract = crate::raydoc::Contract::new(&prog, item, &items);
        crate::raydoc::rename_types(&mut prog, &|written| contract.visible(written));
        let name = item.original.as_str();
        let sig = if let Some(f) = prog.functions.iter().find(|f| f.name == name) {
            fn_signature(f)
        } else if let Some(s) = prog.structs.iter().find(|s| s.name == name) {
            // Opaco: sin campos (fuera de la cápsula no se construye ni se leen).
            if item.opaque { format!("{}: use the functions the capsule exports", crate::raydoc::opaque_struct(s, &item.visible)) } else { struct_signature(s) }
        } else if let Some(e) = prog.enums.iter().find(|e| e.name == name) {
            enum_signature(e)
        } else if let Some(t) = prog.traits.iter().find(|t| t.name == name) {
            trait_signature(t)
        } else if let Some(c) = prog.consts.iter().find(|c| c.name == name) {
            const_signature(c)
        } else if let Some(a) = prog.type_aliases.iter().find(|a| a.name == name) {
            let tparams = if a.type_params.is_empty() { String::new() } else { format!("<{}>", a.type_params.join(", ")) };
            format!("type {}{tparams} = {}", a.name, a.target)
        } else {
            continue;
        };
        if item.visible == item.original {
            lines.push(format!("{sig}  [re-exported from {}]", item.module));
        } else {
            lines.push(format!("{sig}  [re-exported from {} as {}]", item.module, item.visible));
        }
    }
    lines
}

/// El nombre con que se IMPORTA el módulo de un archivo: su *stem*, o el directorio si es la
/// fachada de una cápsula (`booking/mod.ray` → `booking`), y el directorio que lo contiene.
fn module_stem_and_dir(f: &std::path::Path) -> Option<(String, Option<String>)> {
    let stem = f.file_stem()?.to_string_lossy().into_owned();
    let dir_name = |d: &std::path::Path| d.file_name().map(|n| n.to_string_lossy().into_owned());
    if stem == "mod" {
        let dir = f.parent()?;
        Some((dir_name(dir)?, dir.parent().and_then(dir_name)))
    } else {
        Some((stem, f.parent().and_then(dir_name)))
    }
}

/// M305 (IDEAS §97 #34): la superficie pública de un módulo del PROYECTO o de un paquete de
/// `.ray-deps` — `ray_doc "rpc/rpc"` / `"web/framework"` / `"framework"` con `path`. Antes solo
/// `modulo.simbolo` resolvía en modo proyecto y un nombre pelado era «not a builtin…».
fn project_module_listing(symbol: &str, path: &str) -> Option<String> {
    if symbol.contains('.') || symbol.is_empty() {
        return None;
    }
    let (root, files) = project_files(path)?;
    let (dir_hint, stem_wanted) = match symbol.rsplit_once('/') {
        Some((d, s)) => (Some(d.rsplit('/').next().unwrap_or(d).to_string()), s.to_string()),
        None => (None, symbol.to_string()),
    };
    for f in &files {
        // rayhotel #485: una cápsula se nombra por su directorio (`modules/booking` es
        // `modules/booking/mod.ray`), y su superficie incluye lo que re-exporta.
        let Some((stem, dir)) = module_stem_and_dir(f) else { continue };
        if stem != stem_wanted {
            continue;
        }
        // El directorio pedido puede ser la CLAVE de una dependencia `path:` (`k/kernel` con
        // `k = "path:../lib3"`): vale si el módulo vive directamente en ese paquete.
        let by_key = |d: &str| {
            crate::manifest::Manifest::load(&root).ok().flatten().is_some_and(|m| {
                m.dependencies.iter().any(|(key, spec)| {
                    key == d
                        && crate::deps::path_of_path_dep(spec).is_some_and(|rel| {
                            let pkg = root.join(rel).canonicalize().unwrap_or_else(|_| root.join(rel));
                            let home = if f.file_stem().is_some_and(|s| s == "mod") { f.parent().and_then(|x| x.parent()) } else { f.parent() };
                            home.and_then(|h| h.canonicalize().ok()).is_some_and(|h| h == pkg)
                        })
                })
            })
        };
        if let Some(d) = &dir_hint
            && dir.as_ref() != Some(d)
            && !by_key(d)
        {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        let mut lines = module_surface(&src).unwrap_or_default();
        lines.extend(reexport_lines(&src, f));
        if lines.is_empty() {
            continue;
        }
        let label = f.strip_prefix(&root).unwrap_or(f).to_string_lossy().into_owned();
        let intro = crate::raydoc::module_doc(&src).map(|d| format!("{d}\n\n")).unwrap_or_default();
        return Some(format!(
            "{label} — public surface ({} exports):\n{intro}{}\nUse ray_doc \"{stem}.<name>\" (with the same 'path') for the full doc of one export.",
            lines.len(),
            lines.join("\n"),
        ));
    }
    None
}

/// Los `.ray` de un proyecto (raíz = el `ray.toml` más cercano hacia arriba de `path`, o su
/// directorio) y de sus dependencias descargadas en `.ray-deps`, ordenados. Cap de archivos:
/// esto es doc, no un indexador. La comparten `project_doc_text` y `project_module_listing`.
fn project_files(path: &str) -> Option<(std::path::PathBuf, Vec<std::path::PathBuf>)> {
    let anchor = std::path::Path::new(path);
    let anchor = anchor.canonicalize().ok()?;
    let dir = if anchor.is_dir() { anchor.clone() } else { anchor.parent()?.to_path_buf() };
    let root = match crate::manifest::Manifest::find(&dir) {
        Some(toml) => toml.parent()?.to_path_buf(),
        None => dir,
    };
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut pending = vec![root.clone()];
    // rayhotel #485: también las dependencias `path:` (un monorepo: `modulith = "path:../modulith"`),
    // que no viven en `.ray-deps`.
    if let Ok(Some(manifest)) = crate::manifest::Manifest::load(&root) {
        for (_, spec) in &manifest.dependencies {
            if let Some(rel) = crate::deps::path_of_path_dep(spec) {
                let dir = root.join(rel);
                if dir.is_dir() {
                    // Al FONDO de la pila: el proyecto se recorre entero antes, y son sus
                    // archivos los que cuentan para el tope.
                    pending.insert(0, dir);
                }
            }
        }
    }
    while let Some(d) = pending.pop() {
        if files.len() > 400 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !name.starts_with('.') || name == ".ray-deps" {
                    pending.push(p);
                }
            } else if name.ends_with(".ray") && !name.starts_with('.') {
                files.push(p);
            }
        }
    }
    files.sort();
    Some((root, files))
}

/// La firma legible de una función del AST (`nombre<T: A + B>(params) -> ret`). La comparten el
/// fallback del prelude y el de los módulos `std/*`.
fn fn_signature(f: &crate::ast::Function) -> String {
    let tparams = if f.type_params.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = f.type_params.iter().map(|tp| {
            let traits = crate::ast::bound_texts(tp, &f.bounds, &f.bound_args, &|t| t.to_string());
            if traits.is_empty() { tp.clone() } else { format!("{}: {}", tp, traits.join(" + ")) }
        }).collect();
        format!("<{}>", parts.join(", "))
    };
    let params: Vec<String> = f.params.iter().map(|p| format!("{}: {}", p.name, p.ty)).collect();
    let ret = match &f.return_type {
        crate::ast::Type::Unit => String::new(),
        t => format!(" -> {t}"),
    };
    format!("{}{tparams}({}){ret}", f.name, params.join(", "))
}

/// M150 (dogfood raydesk): doc de símbolos de un PROYECTO — sus módulos y los paquetes de
/// `.ray-deps` (p. ej. `framework.listen` o `web.listen` con `path` apuntando al proyecto):
/// el agente aprendía la API del framework leyendo el fuente a mano. Busca archivos cuyo STEM
/// sea el módulo pedido, o cualquier `.ray` dentro de un directorio con ese nombre (el nombre
/// de PAQUETE: `web.listen` encuentra `.ray-deps/web/framework.ray`). Cap de archivos para no
/// escanear un monorepo entero.
fn project_doc_text(symbol: &str, path: &str) -> Option<String> {
    let (module, func) = match symbol.split_once('.') {
        Some((m, f)) => (Some(m.to_string()), f.to_string()),
        None => (None, symbol.to_string()),
    };
    let (root, mut files) = project_files(path)?;
    // La FACHADA de una cápsula llamada como el módulo va primero: `wallet.Account` es lo que
    // `wallet/mod.ray` exporta (quizá opaco), no la definición interna de `wallet/core.ray`.
    if let Some(m) = &module {
        files.sort_by_key(|f| {
            let facade = f.file_name().is_some_and(|n| n == "mod.ray")
                && f.parent().and_then(|d| d.file_name()).is_some_and(|n| n.to_string_lossy() == **m);
            !facade
        });
    }
    for f in &files {
        let stem = f.file_stem()?.to_string_lossy().into_owned();
        let matches_module = match &module {
            None => true,
            Some(m) => {
                // stem del archivo == módulo, o el archivo vive bajo un directorio llamado
                // como el módulo (nombre de paquete).
                stem == *m || f.parent().is_some_and(|d| d.file_name().is_some_and(|n| n.to_string_lossy() == **m))
            }
        };
        if !matches_module {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        let label = f.strip_prefix(&root).unwrap_or(f).to_string_lossy().into_owned();
        if let Some(text) = source_symbol_doc(&label, &src, &func) {
            return Some(text);
        }
        // rayhotel #485: `kernel.enter` cuando `enter` llega a la fachada por `pub from`: la firma
        // y la doc son las de su definición.
        let items = crate::raydoc::reexports(&src, f);
        if let Some(item) = items.iter().find(|r| r.visible == func) {
            // Un struct reexportado `opaque` se documenta sin campos también por aquí.
            if item.opaque
                && let Some(def) = crate::lexer::lex(&item.source).ok().and_then(|t| crate::parser::parse(t).ok())
                && let Some(s) = def.structs.iter().find(|s| s.name == item.original)
            {
                // Su `///` es la única guía de un tipo cuyos campos no se ven: va con él.
                let source_lines: Vec<&str> = item.source.lines().collect();
                let doc = crate::raydoc::doc_above(&source_lines, s.line).map(|d| format!("{d}\n")).unwrap_or_default();
                return Some(format!(
                    "{label}: {}\n{doc}Its fields are not part of the contract: outside the capsule it cannot be built, destructured or have its fields read; use the functions the capsule exports.\n(re-exported by {label} from {})",
                    crate::raydoc::opaque_struct(s, &item.visible),
                    item.module
                ));
            }
            let contract = crate::lexer::lex(&item.source)
                .ok()
                .and_then(|t| crate::parser::parse(t).ok())
                .map(|prog| crate::raydoc::Contract::new(&prog, item, &items));
            let rename = |written: &str| contract.as_ref().and_then(|c| c.visible(written));
            if let Some(text) = source_symbol_doc_with(&label, &item.source, &item.original, &rename) {
                // Con alias, el texto lleva el nombre de su módulo: fuera se escribe el otro.
                let exported = if item.visible == item.original { String::new() } else { format!(" as {}", item.visible) };
                return Some(format!("{text}\n(re-exported by {label} from {}{exported})", item.module));
            }
        }
    }
    None
}

/// Firma (del AST del prelude) + doc (las `///` del fuente) de una función del prelude.
fn prelude_doc_text(symbol: &str) -> Option<String> {
    if symbol.starts_with("__") || symbol.contains('#') {
        return None; // primitivos internos / métodos manglados: no son superficie
    }
    // M316 (findings #83): `string.last_index_of`, `bytes.index_of_from`, `Result.map`,
    // `Option.and_then` — la forma `Tipo.metodo` resuelve la función libre cuyo PRIMER parámetro es
    // de ese tipo (UFCS) o el método de un trait del prelude implementado para ese tipo; el nombre a
    // secas lista TODAS las variantes (antes solo la función libre, y `bytes.last_index_of` «no existía»).
    let (recv, name) = match symbol.split_once('.') {
        Some((r, n)) => (Some(r), n),
        None => (None, symbol),
    };
    let lines: Vec<&str> = crate::prelude::SOURCE.lines().collect();
    // raydata #205: un trait del preludio (`Ord`, `Eq`, `Hash`…): su firma, su doc y quién lo
    // implementa — lo que hace falta para escribir un `impl` a mano.
    if recv.is_none()
        && let Some(t) = crate::prelude::traits().iter().find(|t| t.name == name)
    {
        let at = t.line.saturating_sub(crate::prelude::LINE_BASE).saturating_sub(1);
        let mut doc_lines: Vec<&str> = Vec::new();
        let mut j = at.min(lines.len());
        while j > 0 && lines[j - 1].trim_start().starts_with("///") {
            j -= 1;
            doc_lines.insert(0, lines[j].trim_start().trim_start_matches("///").trim());
        }
        let mut targets: Vec<String> = crate::prelude::impls()
            .iter()
            .filter(|i| i.trait_name == t.name)
            .map(|i| type_head(&i.target))
            .collect();
        targets.dedup();
        let mut text = format!("prelude: {}", trait_signature(t));
        if !doc_lines.is_empty() {
            text.push('\n');
            text.push_str(&doc_lines.join(" "));
        }
        if !targets.is_empty() {
            text.push_str(&format!("\nimplemented by: {}", targets.join(", ")));
        }
        return Some(text);
    }
    // Las `///` contiguas encima de la primera línea >= `from` que declara `fn name(` o `fn name<`
    // (takeit #178: las genéricas —`min<T: Ord>(…)`, `sort<T: Ord>(…)`— quedaban sin doc).
    let doc_above = |name: &str, from: usize| -> String {
        let mut doc_lines: Vec<&str> = Vec::new();
        let plain = format!("fn {name}(");
        let generic = format!("fn {name}<");
        if let Some(i) = lines.iter().skip(from).position(|l| {
            let l = l.trim_start();
            l.starts_with(&plain) || l.starts_with(&generic)
        }) {
            let mut j = i + from;
            while j > 0 && lines[j - 1].trim_start().starts_with("///") {
                j -= 1;
                doc_lines.insert(0, lines[j].trim_start().trim_start_matches("///").trim());
            }
        }
        doc_lines.join(" ")
    };
    let with_doc = |sig: String, doc: String| if doc.is_empty() { sig } else { format!("{sig}\n{doc}") };
    let mut found: Vec<String> = Vec::new();
    for f in crate::prelude::functions().iter().filter(|f| f.name == name) {
        let first = f.params.first().map(|p| type_head(&p.ty));
        if recv.is_none() || first.as_deref() == recv {
            // #159 (rayplay): desde la línea de la PROPIA función — buscando desde 0, un método de
            // trait homónimo declarado antes (`BytesOps.index_of`) prestaba su doc a `string.index_of`.
            let from = f.line.saturating_sub(crate::prelude::LINE_BASE).saturating_sub(1);
            found.push(with_doc(fn_signature(f), doc_above(name, from)));
        }
    }
    let impls = crate::prelude::impls();
    for t in crate::prelude::traits().iter() {
        let Some(m) = t.methods.iter().find(|m| m.name == name) else { continue };
        let targets: Vec<String> = impls
            .iter()
            .filter(|i| i.trait_name == t.name)
            .map(|i| type_head(&i.target))
            .filter(|h| recv.is_none_or(|r| r == h))
            .collect();
        if targets.is_empty() {
            continue;
        }
        // Las posiciones del prelude viven en su banda alta (`LINE_BASE`): se vuelve a la línea real.
        let doc = doc_above(name, t.line.saturating_sub(crate::prelude::LINE_BASE).saturating_sub(1));
        for target in targets {
            found.push(with_doc(format!("{target}.{}", trait_method_signature(&t.name, m)), doc.clone()));
        }
    }
    if found.is_empty() { None } else { Some(found.join("\n\n")) }
}

/// El nombre de cabeza de un tipo para casarlo con un receptor escrito (`Result<T, E>` → `Result`,
/// `[T]` → `array`, `Map<K, V>` → `Map`, `string` → `string`).
fn type_head(t: &crate::ast::Type) -> String {
    match t {
        crate::ast::Type::Array(_) => "array".into(),
        other => {
            let shown = other.to_string();
            shown.split('<').next().unwrap_or(&shown).to_string()
        }
    }
}

/// M316 (findings #84): el `ray doc` del CLI con el proyecto de `path` como contexto (sus módulos y
/// sus dependencias de `.ray-deps`), como el `ray_doc` del MCP con 'path'.
pub fn doc_text_in(symbol: &str, path: Option<&std::path::Path>) -> String {
    match path {
        Some(p) => doc_text_at(symbol, p.to_str()),
        None => doc_text(symbol),
    }
}

/// Modo PROYECTO (dogfood raydesk): corre `current_exe() <args> <ruta>` con el cwd en la RAÍZ
/// del proyecto de `path` (el ray.toml más cercano hacia arriba; sin él, el directorio del
/// archivo) — imports multi-archivo y paquetes de [dependencies] resuelven como en un
/// `ray run` real. Mismo plazo de pared y mismos límites que el modo snippet.
fn run_self_at(args: &[&str], path: &str, stdin: Option<String>, plan: Plan) -> Result<String, String> {
    let target = std::path::Path::new(path);
    if !target.exists() {
        return Err(format!("path not found: {path}"));
    }
    let target = target.canonicalize().map_err(|e| format!("could not resolve '{path}': {e}"))?;
    let anchor = if target.is_dir() { target.clone() } else { target.parent().unwrap_or(&target).to_path_buf() };
    let cwd = match crate::manifest::Manifest::find(&anchor) {
        Some(toml) => toml.parent().unwrap_or(&anchor).to_path_buf(),
        None => anchor,
    };
    // Un DIRECTORIO no viaja como argumento (en `ray test` sería un filtro; en run/build, un
    // error): el subcomando resuelve la entrada por defecto desde el cwd del proyecto.
    let arg_target = if target.is_dir() { None } else { Some(target.as_path()) };
    run_child(args, arg_target, &cwd, stdin, false, plan)
}

/// Escribe `code` a un temporal, corre `current_exe() <args> <archivo>` con plazo de pared,
/// y reporta `exit` + stdout + stderr (truncados). El invitado jamás toca el stdout del MCP.
fn run_self(args: &[&str], code: &str, stdin: Option<String>, plan: Plan) -> Result<String, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    // Subdirectorio PROPIO por proceso, no el temp_dir compartido a pelo: aísla los snippets de
    // los residuos de otros procesos/tests en el /tmp compartido (histórico: la regeneración de
    // templates de M55 —hoy compilación en memoria, M102— escaneaba el directorio del archivo y un
    // `.ray.html` roto ajeno abortaba el check del snippet).
    let dir = std::env::temp_dir().join(format!("ray_mcp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create temp dir: {e}"))?;
    let path = dir.join(format!("snippet_{n}.ray"));
    std::fs::write(&path, code).map_err(|e| format!("could not write temp file: {e}"))?;
    run_child(args, Some(&path), &dir, stdin, true, plan)
}

/// Cómo se ejecuta lo pedido por una tool.
#[derive(Clone, Copy)]
enum Plan {
    /// Un subproceso del propio binario con el plazo de 10 s (check, fmt, y run/test en la VM).
    VM,
    /// Un subproceso del propio binario con otro plazo; `group` lo hace líder de su grupo para
    /// que el plazo se lleve también a sus hijos (el binario de prueba de `ray test --native`).
    Child { wall_ms: u64, group: bool },
    /// `ray build --native` a un binario temporal y después ese binario (raycourier #601).
    NativeRun,
}

/// Lo que dejó un proceso: `code` es `None` si lo paró el plazo.
struct Outcome {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// El corredor común de ambos modos: lanza `current_exe() <args> <target>` con `cwd`, plazo de
/// pared, drenado de pipes en hilos y truncado de salida. `cleanup` borra el target (snippet).
fn run_child(
    args: &[&str],
    path: Option<&std::path::Path>,
    cwd: &std::path::Path,
    stdin: Option<String>,
    cleanup: bool,
    plan: Plan,
) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"));
    let result = exe.and_then(|exe| match plan {
        Plan::VM => run_process(&exe, args, path, cwd, stdin, WALL_MS, false).and_then(|o| report(o, WALL_MS, "the program")),
        Plan::Child { wall_ms, group } => {
            run_process(&exe, args, path, cwd, stdin, wall_ms, group).and_then(|o| report(o, wall_ms, "the run"))
        }
        Plan::NativeRun => run_native(&exe, path, cwd, stdin),
    });
    if cleanup && let Some(p) = path {
        let _ = std::fs::remove_file(p);
    }
    result
}

/// `native: true` de `ray_run`: compila a un binario temporal y lo ejecuta. Sin fuel ni tope de
/// heap (son de la VM): lo que acota al programa es el plazo de pared, y al vencer se para su
/// grupo de procesos entero.
fn run_native(exe: &std::path::Path, path: Option<&std::path::Path>, cwd: &std::path::Path, stdin: Option<String>) -> Result<String, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("ray_mcp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create temp dir: {e}"))?;
    let bin = dir.join(format!("native_{}{}", SEQ.fetch_add(1, Ordering::Relaxed), std::env::consts::EXE_SUFFIX));
    let bin_arg = bin.to_string_lossy().to_string();
    let built = run_process(exe, &["build", "--native", "-o", &bin_arg], path, cwd, None, NATIVE_WALL_MS, true);
    let outcome = built.and_then(|b| match b.code {
        Some(0) => run_process(&bin, &[], None, cwd, stdin, WALL_MS, true).and_then(|o| report(o, WALL_MS, "the program")),
        Some(_) => report(b, NATIVE_WALL_MS, "the native build").map(|text| format!("native build failed\n{text}")),
        None => report(b, NATIVE_WALL_MS, "the native build"),
    });
    let _ = std::fs::remove_file(&bin);
    outcome
}

/// Lanza `program <args> <target>` con `cwd`, le da el stdin, drena sus pipes en hilos y espera
/// hasta el plazo. Con `group`, el plazo para al proceso y a sus descendientes.
fn run_process(
    program: &std::path::Path,
    args: &[&str],
    path: Option<&std::path::Path>,
    cwd: &std::path::Path,
    stdin: Option<String>,
    wall_ms: u64,
    group: bool,
) -> Result<Outcome, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(p) = path {
        cmd.arg(p);
    }
    cmd.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if group {
        crate::dev_host::prepare_group(&mut cmd);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not spawn: {e}"))?;
    // El stdin del invitado: el texto dado, o cerrado de inmediato (input() → None).
    if let Some(mut si) = child.stdin.take() {
        if let Some(text) = &stdin {
            let _ = si.write_all(text.as_bytes());
        }
        drop(si);
    }
    // Drenar stdout/stderr en hilos (evita el deadlock del pipe lleno) mientras corre el plazo.
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let out_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf);
        buf
    });
    let err_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_millis(wall_ms);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    if group {
                        crate::dev_host::terminate_group(&mut child);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break Some(-1),
        }
    };
    Ok(Outcome { code, stdout: out_h.join().unwrap_or_default(), stderr: err_h.join().unwrap_or_default() })
}

/// El texto de una tool: `exit` + stdout + stderr (truncados), o el aviso de plazo vencido.
fn report(o: Outcome, wall_ms: u64, what: &str) -> Result<String, String> {
    let Some(code) = o.code else {
        return Err(format!(
            "timeout: {what} did not finish within {} s (killed). stdout so far:\n{}",
            wall_ms / 1000,
            clip(&o.stdout)
        ));
    };
    let mut text = format!("exit: {code}");
    if !o.stdout.is_empty() {
        text.push_str("\n--- stdout ---\n");
        text.push_str(&clip(&o.stdout));
    }
    if !o.stderr.is_empty() {
        text.push_str("\n--- stderr ---\n");
        text.push_str(&clip(&o.stderr));
    }
    if o.stdout.is_empty() && o.stderr.is_empty() && code == 0 {
        text.push_str("\nok");
    }
    Ok(text)
}

/// UTF-8 con pérdida y truncado a `MAX_OUT` (con aviso), sin salto final redundante.
fn clip(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let s = s.trim_end_matches('\n');
    if s.len() > MAX_OUT {
        let mut cut = MAX_OUT;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}\n... [truncated at {} KiB]", &s[..cut], MAX_OUT / 1024)
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Manda las líneas dadas al servidor en memoria y devuelve las respuestas parseadas.
    fn roundtrip(lines: &[&str]) -> Vec<Json> {
        let input = lines.join("\n");
        let mut out = Vec::new();
        serve(Cursor::new(input), &mut out);
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| json::parse(l).expect("respuesta JSON válida"))
            .collect()
    }

    /// M376 (ray-ds #126): el listado de un módulo abre con su doc de módulo (`//!`). La de
    /// `std/template` es la que cuenta las plantillas COMPILADAS `.ray.html` (`{% params %}`,
    /// `{% import %}`, `page.render(…)`), que el listado de firmas no puede contar.
    #[test]
    fn a_module_listing_opens_with_its_module_doc() {
        let text = doc_text("std/template");
        let head = text.split("\nctx_str(").next().unwrap_or("");
        for needle in ["{% params title: string", "{% import site/model %}", "page.render(", "render_template(tpl, ctx)"] {
            assert!(head.contains(needle), "{needle:?} debe ir en la cabecera, antes de las firmas:\n{text}");
        }
        assert!(text.contains("std/template — public surface ("), "{text}");
    }

    #[test]
    fn a_bare_module_name_lists_its_whole_public_surface() {
        // M151 (raydesk ROADMAP #5): ray_doc "std/kv" (o "kv") responde el listado completo,
        // no "usa module.function". Cubre fns, métodos de trait y tipos.
        for q in ["std/kv", "kv"] {
            let text = doc_text(q);
            assert!(text.contains("public surface"), "{q}: {text}");
            assert!(text.contains("open(path: string)"), "{q}: constructor con firma\n{text}");
            assert!(text.contains("get_string"), "{q}: método de trait\n{text}");
            assert!(text.contains("struct Store"), "{q}: tipos exportados\n{text}");
        }
        // Un símbolo con punto NO es un módulo: sigue resolviendo la función concreta.
        assert!(doc_text("kv.get_string").contains("StoreOps"));
        // Un nombre que no es módulo cae al mensaje de no-encontrado (que ahora enseña la forma).
        assert!(doc_text("no_such_module").contains("lists its whole public surface"));
    }

    #[test]
    fn initialize_y_tools_list() {
        let replies = roundtrip(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        ]);
        assert_eq!(replies.len(), 2, "la notificación no se responde");
        let init = replies[0].get("result").expect("result de initialize");
        assert_eq!(
            init.get("serverInfo").and_then(|s| s.get("name")).and_then(|n| n.as_str()),
            Some("raylang")
        );
        let tools = replies[1]
            .get("result").and_then(|r| r.get("tools")).and_then(|t| t.as_array())
            .expect("lista de tools");
        let names: Vec<_> = tools.iter().filter_map(|t| t.get("name").and_then(|n| n.as_str())).collect();
        assert_eq!(names, vec!["ray_check", "ray_run", "ray_test", "ray_fmt", "ray_doc"]);
        // Solo las que no ejecutan ni escriben se declaran de solo lectura.
        let read_only: Vec<_> = tools
            .iter()
            .filter(|t| t.get("annotations").and_then(|a| a.get("readOnlyHint")).is_some())
            .filter_map(|t| t.get("name").and_then(|n| n.as_str()))
            .collect();
        assert_eq!(read_only, vec!["ray_fmt", "ray_doc"]);
        // raycourier #601: `ray_check` puede descargar dependencias — un cambio que se deshace.
        // Las que ejecutan código no prometen nada.
        let hint = |tool: &str, key: &str| {
            tools
                .iter()
                .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(tool))
                .and_then(|t| t.get("annotations"))
                .and_then(|a| a.get(key))
                .map(|v| matches!(v, Json::Bool(true)))
        };
        assert_eq!(hint("ray_check", "destructiveHint"), Some(false));
        assert_eq!(hint("ray_check", "idempotentHint"), Some(true));
        assert_eq!(hint("ray_run", "destructiveHint"), None);
        assert_eq!(hint("ray_test", "destructiveHint"), None);
    }

    #[test]
    fn initialize_carries_the_reading_instructions() {
        // El antídoto del patrón "propuse lo que ya existía": las instructions del initialize
        // dirigen al cliente a llms.txt/reference.md ANTES de explorar a ciegas.
        let replies = roundtrip(&[r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#]);
        let text = replies[0]
            .get("result").and_then(|r| r.get("instructions")).and_then(|i| i.as_str())
            .expect("instructions presentes");
        assert!(text.contains("raylang://llms.txt"), "apunta al contexto destilado");
        assert!(text.contains("raylang://reference.md"), "apunta al catálogo");
        assert!(text.contains("embedded"), "advierte que la stdlib no está en disco");
    }

    #[test]
    fn resource_reference_md() {
        let replies = roundtrip(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"raylang://reference.md"}}"#,
        ]);
        let uris: Vec<_> = replies[0]
            .get("result").and_then(|r| r.get("resources")).and_then(|a| a.as_array())
            .expect("lista de resources")
            .iter()
            .filter_map(|r| r.get("uri").and_then(|u| u.as_str()))
            .collect();
        assert_eq!(uris, vec!["raylang://llms.txt", "raylang://reference.md"]);
        let text = replies[1]
            .get("result").and_then(|r| r.get("contents")).and_then(|a| a.as_array())
            .and_then(|a| a.first()).and_then(|c| c.get("text")).and_then(|t| t.as_str())
            .expect("contenido del recurso");
        assert!(text.contains("std/inflate"), "sirve el REFERENCE.md embebido");
    }

    #[test]
    fn resource_llms_txt() {
        let replies = roundtrip(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"raylang://llms.txt"}}"#,
        ]);
        let uri = replies[0]
            .get("result").and_then(|r| r.get("resources")).and_then(|a| a.as_array())
            .and_then(|a| a.first()).and_then(|r| r.get("uri")).and_then(|u| u.as_str());
        assert_eq!(uri, Some("raylang://llms.txt"));
        let text = replies[1]
            .get("result").and_then(|r| r.get("contents")).and_then(|a| a.as_array())
            .and_then(|a| a.first()).and_then(|c| c.get("text")).and_then(|t| t.as_str())
            .expect("contenido del recurso");
        assert!(text.contains("# raylang for LLMs"), "sirve el llms.txt embebido");
    }

    /// Métodos de TRAIT de un módulo std (dogfood raydesk: la superficie de std/kv son los
    /// métodos de StoreOps y ray_doc los negaba con el mensaje genérico).
    #[test]
    fn ray_doc_covers_associated_constructors() {
        // M190 (feedback de ray-remote): `Channel.bounded` existía pero ray_doc lo negaba.
        for (sym, needle) in [("Channel.bounded", "backpressure"), ("Channel.new", "unbounded"), ("Map.new", "empty Map"), ("try_send", "WITHOUT blocking")] {
            let d = doc_text(sym);
            assert!(d.contains(needle), "{sym}: {d}");
        }
    }

    /// M202 (feedback 21 de ray-remote): los tipos públicos de un módulo — struct con sus campos,
    /// enum con sus variantes — y su `///`; y el listado del módulo los muestra con su forma.
    #[test]
    fn ray_doc_covers_std_types_with_fields_and_variants() {
        let d = doc_text("ui.MenuItem");
        assert!(d.contains("struct MenuItem { tag: string, title: string, shortcut: string, icon: string, enabled: bool, checked: bool, children: [MenuItem], opens_submenu: bool, shortcut_label: string }"), "{d}");
        assert!(d.contains("One item of a custom menu"), "la /// del struct: {d}");
        let d = doc_text("process.Exit");
        assert!(d.starts_with("std/process: enum Exit {"), "{d}");
        let listing = doc_text("std/ui");
        assert!(listing.contains("struct MenuItem { tag: string"), "el listado muestra los campos: {listing}");
        assert!(listing.contains("declared by this module"), "{listing}");
    }

    /// M316 (findings #83): `Tipo.metodo` resuelve la función libre por su primer parámetro
    /// (`string.last_index_of`) y los métodos de trait del prelude por su impl (`bytes.index_of_from`,
    /// `Result.map`, `Option.and_then`); el nombre a secas lista todas las variantes.
    #[test]
    fn ray_doc_resolves_type_dot_method_and_lists_overloads() {
        assert!(doc_text("string.last_index_of").starts_with("last_index_of(s: string, sub: string) -> Option<int>"));
        // #159 (rayplay): la doc es la de la función libre (índice de CARÁCTER), no la del método
        // homónimo de `BytesOps` declarado antes en el prelude.
        let s = doc_text("string.index_of");
        assert!(s.contains("character index") && !s.contains("Octet"), "{s}");
        let l = doc_text("string.last_index_of");
        assert!(l.contains("character index") && !l.contains("Octet"), "{l}");
        let b = doc_text("bytes.index_of_from");
        assert!(b.starts_with("bytes.index_of_from(self, needle: bytes, start: int) -> Option<int>") && b.contains("BytesOps") && b.contains("at or after `start`"), "{b}");
        assert!(doc_text("Result.map").contains("Result.map(self, f: fn(T) -> U) -> Result<U, E>"));
        assert!(doc_text("Option.and_then").contains("Option.and_then(self, f: fn(T) -> Option<U>) -> Option<U>"));
        let all = doc_text("last_index_of");
        assert!(all.contains("last_index_of(s: string") && all.contains("bytes.last_index_of(self"), "{all}");
        assert!(doc_text("bytes.no_such_method").contains("is not a builtin"));
        // rayobs #295: un método que el tipo recibe de un TRAIT del módulo (`impl ProcOps for Proc`).
        let k = doc_text("Proc.kill");
        assert!(k.starts_with("std/process: kill(self, force: bool)") && k.contains("trait ProcOps"), "{k}");
        assert!(doc_text("process.Proc.kill").contains("trait ProcOps"));
        assert!(doc_text("Proc.no_such").contains("is not a builtin"));
    }

    /// rayblob #282: los módulos `std/` anidados fuera de `collections/` (`std/crypto/md5`,
    /// `std/crypto/aes`…) eran invisibles para `ray doc`: la API incremental de MD5 existía desde
    /// 1.27.86 y la app concluyó que no. Resuelven por ruta completa, por `crypto/md5` y por `md5`.
    #[test]
    fn ray_doc_resolves_nested_std_modules_beyond_collections() {
        let d = doc_text("md5.md5_init");
        assert!(d.starts_with("std/crypto/md5: md5_init() -> Result<int, string>"), "{d}");
        assert!(doc_text("md5.md5").starts_with("std/crypto/md5: md5(data: bytes) -> bytes"));
        assert!(doc_text("aes.encrypt_cbc").starts_with("std/crypto/aes: encrypt_cbc("));
        for m in ["std/crypto/md5", "crypto/md5", "des"] {
            let l = doc_text(m);
            let full = if m == "des" { "std/crypto/des" } else { "std/crypto/md5" };
            assert!(l.starts_with(&format!("{full} — public surface")), "{m}: {l}");
            assert!(l.contains(&format!("With `import {full};` call them qualified:")), "{m}: {l}");
        }
        // `md5` a secas es ANTES una función (`md5.md5`, la búsqueda sin módulo de siempre) que el
        // módulo; el listado del módulo se pide con su ruta.
        assert!(doc_text("md5").starts_with("std/crypto/md5: md5(data: bytes) -> bytes"));
        // Los de siempre siguen igual (y `std/` plano gana al anidado ante un homónimo).
        assert!(doc_text("std/collections/deque").starts_with("std/collections/deque — public surface"));
        assert!(doc_text("deque").starts_with("std/collections/deque — public surface"));
        assert!(doc_text("json.parse").starts_with("std/json: parse("));
        assert!(doc_text("no_such_module").contains("is not a builtin"));
    }

    /// M354 (rayauth R29): un alias de tipo público es superficie — firma `type X = …` con sus `///`
    /// — y `alias_target` extrae el destino calificado para encadenar su doc.
    #[test]
    fn ray_doc_covers_public_type_aliases() {
        let src = "import net/webserver;\n/// The options of `listen_with`.\npub type ListenOptions = webserver.ServeOptions;\ntype Hidden = int;\n";
        let d = source_symbol_doc("web/framework", src, "ListenOptions").expect("alias público");
        assert_eq!(d, "web/framework: type ListenOptions = webserver.ServeOptions\nThe options of `listen_with`.");
        assert_eq!(alias_target(&d).as_deref(), Some("webserver.ServeOptions"));
        assert!(source_symbol_doc("web/framework", src, "Hidden").is_none(), "un alias privado no es superficie");
        assert_eq!(alias_target("m: fn f() -> int"), None);
    }

    #[test]
    fn ray_doc_covers_std_trait_methods() {
        let d = doc_text("kv.set");
        assert!(d.contains("std/kv") && d.contains("trait StoreOps"), "{d}");
        assert!(d.contains("method-call style"), "{d}");
        let d = doc_text("kv.get");
        assert!(d.contains("Option<bytes>"), "{d}");
    }

    /// El fallback del prelude (cazado con Claude Code real: `parse_int` no es fila de la
    /// tabla de builtins — es un envoltorio raylang — y `ray_doc` lo negaba).
    #[test]
    fn ray_doc_covers_std_modules() {
        // Cazado probando el MCP con Claude Code real (jsondeserialize con std/json): `ray_doc` no
        // cubría las funciones públicas de los módulos std/* embebidos. Formas: `modulo.funcion` y
        // el nombre a secas (búsqueda en todos los módulos, primer match con su módulo).
        let d = doc_text("json.parse");
        assert!(d.contains("std/json") && d.contains("Result<Json, string>"), "{d}");
        let d = doc_text("regex.find_all");
        assert!(d.contains("find_all(pattern: string, text: string) -> [string]"), "{d}");
        // Sin módulo → lo encuentra igual (desde M353 `find_all` existe en std/regex y std/xml: el
        // primer match vale; lo que se prueba es la búsqueda sin calificar).
        let d = doc_text("find_all");
        assert!(d.contains("find_all(") && (d.contains("std/regex") || d.contains("std/xml")), "{d}");
        let d = doc_text("crypto.x25519_public_key");
        assert!(d.contains("std/crypto") && d.contains("Option<bytes>"), "{d}");
        let d = doc_text("hkdf_sha256");
        assert!(d.contains("std/crypto") && d.contains("HKDF"), "{d}");
        // M115.1: escritura binaria sobre handle + fsync.
        let d = doc_text("fs.write_bytes");
        assert!(d.contains("std/fs") && d.contains("Binary twin of `write`"), "{d}");
        let d = doc_text("fs.sync");
        assert!(d.contains("std/fs") && d.contains("fsync"), "{d}");
        // M115.2: candados consultivos.
        let d = doc_text("fs.try_lock");
        assert!(d.contains("std/fs") && d.contains("advisory lock"), "{d}");
        // M115.3: metadatos.
        let d = doc_text("fs.stat");
        assert!(d.contains("std/fs") && d.contains("WITHOUT following symlinks"), "{d}");
        // M115.4: watch por eventos de kernel.
        let d = doc_text("fs.watch");
        assert!(d.contains("std/fs") && d.contains("kernel events"), "{d}");
        let d = doc_text("no_existe_tal_cosa");
        assert!(d.contains("is not a builtin"), "{d}");
    }

    #[test]
    fn ray_doc_covers_the_prelude() {
        let t = doc_text("parse_int");
        assert!(t.contains("parse_int(s: string) -> Option<int>"), "firma del prelude: {t}");
        assert!(t.contains("Parses a string as an integer"), "doc /// del prelude: {t}");
        let g = doc_text("assert_eq");
        assert!(g.contains("assert_eq<T: Eq + Show>"), "genéricos con bounds: {g}");
    }

    /// M305 (IDEAS §97 #11 y #34): constantes públicas de un módulo, listado de los módulos de
    /// `std/collections/*` por su ruta completa y listado de un módulo de proyecto/paquete con `path`.
    #[test]
    fn ray_doc_covers_constants_collection_modules_and_project_modules() {
        let d = doc_text("crypto.PASSWORD_ITERATIONS");
        assert!(d.contains("std/crypto: const PASSWORD_ITERATIONS: int = 600000"), "{d}");
        for q in ["std/collections/deque", "collections/deque", "deque"] {
            let t = doc_text(q);
            assert!(t.contains("public surface") && t.contains("push_back<T>(") && t.contains("import std/collections/deque;"), "{q}: {t}");
        }
        let base = std::env::temp_dir().join("ray_mcp_doc_project_listing");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::create_dir_all(base.join(".ray-deps/rpc")).unwrap();
        std::fs::write(base.join("ray.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(base.join("src/main.ray"), "fn main() { }\n").unwrap();
        std::fs::write(base.join("src/util.ray"), "pub const LIMIT: int = 3;\n/// Adds one.\npub fn inc(x: int) -> int { x + 1 }\nfn hidden() { }\n").unwrap();
        std::fs::write(base.join(".ray-deps/rpc/rpc.ray"), "pub struct Server { port: int, }\npub fn serve(s: Server) -> int { s.port }\n").unwrap();
        let p = base.to_string_lossy().into_owned();
        let t = doc_text_at("util", Some(&p));
        assert!(t.contains("src/util.ray — public surface (2 exports)") && t.contains("const LIMIT: int = 3") && t.contains("inc(x: int) -> int") && !t.contains("hidden"), "{t}");
        let t = doc_text_at("rpc/rpc", Some(&p));
        assert!(t.contains("public surface") && t.contains("struct Server") && t.contains("serve(s: Server) -> int"), "{t}");
        let t = doc_text_at("util.LIMIT", Some(&p));
        assert!(t.contains("const LIMIT: int = 3"), "{t}");
        assert!(doc_text_at("nope", Some(&p)).contains("is not a builtin"));
    }

    /// M323 (findings #98): `ray_fmt` con `path` — los casos que lanzan el binario (archivo real y,
    /// desde raymcp #306, un directorio que se COMPRUEBA) viven en tests/mcp_cli.rs; aquí, el
    /// rechazo que no lanza nada: sin argumento.
    #[test]
    fn ray_fmt_rejects_a_missing_argument() {
        let none = call_tool("ray_fmt", &Json::Obj(vec![])).unwrap_err();
        assert!(none.contains("missing argument"), "{none}");
    }

    #[test]
    fn ray_doc_en_proceso_y_method_not_found() {
        let replies = roundtrip(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ray_doc","arguments":{"symbol":"len"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ray_doc","arguments":{"symbol":"no_such_fn"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"nope/nope"}"#,
        ]);
        let text = |i: usize| {
            replies[i]
                .get("result").and_then(|r| r.get("content")).and_then(|c| c.as_array())
                .and_then(|a| a.first()).and_then(|b| b.get("text")).and_then(|t| t.as_str())
                .unwrap_or("").to_string()
        };
        assert!(text(0).contains("len("), "firma de len: {}", text(0));
        assert!(text(0).contains("length of a collection"), "doc de len");
        assert!(text(1).contains("is not a builtin"), "símbolo desconocido honesto");
        assert_eq!(
            replies[2].get("error").and_then(|e| e.get("code")).map(|c| c.serialize()),
            Some("-32601".to_string())
        );
    }
}
