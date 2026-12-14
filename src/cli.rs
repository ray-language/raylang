//! CLI de raylang — el ejecutable `ray` (M39a), como módulo de la lib para que los dos
//! binarios (`ray` y el alias `raylang`) sean envoltorios de una línea sobre `cli::main`.
//!
//! Interfaz de **subcomandos** (estilo `cargo`/`go`), agrupada por ROL — DESIGN.md §88 (M99):
//!   `ray new <nombre>`      — crea un proyecto nuevo (ray.toml + src/main.ray).
//!   `ray run [archivo|dir]` — ejecuta (por defecto `src/main.ray`; un directorio = su proyecto) en la VM (M35).
//!   `ray build [archivo]`   — chequea y compila sin ejecutar (para CI); 0 ok / 65 error.
//!                             con `--native [-o <salida>] [--release]` transpila a Rust y compila con
//!                             rustc → binario nativo (P2.b, requiere `rustc`). `--release` = opt3+lto+
//!                             codegen-units=1 (más lento de compilar); `--cpu native` = la CPU del host.
//!                             con `--templates-only [ruta...]` solo compila los `.ray.html` (M99).
//!   `ray test [archivo]`    — corre las funciones `@test` (M10.1); `--watch` re-corre ante cambios (M140).
//!   `ray fmt <archivo|dir>` — imprime la versión canónica por stdout (M29.2); un directorio comprueba todos sus `.ray`.
//!   `ray doc <archivo>`     — genera la documentación Markdown (raydoc).
//!   `ray add|remove|update|search|fetch` — gestión de dependencias, uso diario (M39b/M51).
//!   `ray registry <sub>`    — comandos del PUBLICADOR: `publish`/`yank`/`keygen`/`verify` (M51/M99).
//!   `ray lsp`               — arranca el Language Server (M10.2).
//!   `ray mcp`               — arranca el servidor MCP.
//!   `ray repl`              — REPL interactivo (M8.2).
//!   `ray version`          — versión del lenguaje (M34).
//!   `ray help`              — esta ayuda.
//!
//! `run`/`build`/`test` aceptan `--interp` (fuerza el intérprete, oráculo de desarrollo;
//! la VM es el motor de producto, M35) y, tras el archivo, argumentos del programa
//! (`args()`, M11.2b). El binario también se instala como `raylang`.
//!
//! **Compatibilidad**: la interfaz previa por flags (`raylang [--vm|--interp|--test|--fmt]
//! <archivo>`, `--lsp`, `--repl`, `--version`) se mantiene aceptada — un primer argumento
//! que no sea un subcomando conocido cae al modo legado.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use crate::manifest::Manifest;
use crate::runtime::Value;
use crate::{checker, compiler, diagnostic, loader, lsp, mcp, repl, runtime, test_runner, vm};

pub fn main() {
    // M13.3a: todo el trabajo corre en un hilo con pila grande, para que la recursión
    // profunda (parser de descenso recursivo, intérprete tree-walking) dé un error
    // limpio (al tope de `MAX_CALL_DEPTH`) en vez de desbordar la pila y morir con
    // SIGSEGV. `run` siempre acaba en `process::exit`, así que el `join` no retorna.
    crate::with_big_stack_or_ice(run);
}

fn run() {
    let args: Vec<String> = env::args().collect();
    let rest = &args[1..]; // sin el nombre del binario

    // Dispatch por subcomando (M39a). Un primer argumento que no case cae al modo legado
    // (interfaz por flags), para no romper scripts ni la suite de tests.
    // M324 (ray808 #17): `ray <cmd> --help` es AYUDA en todos los subcomandos. Antes, los que no
    // parseaban el flag lo tomaban por su argumento: `ray dev --help` arrancaba el modo dev,
    // `ray new --help` creaba un proyecto llamado `--help` y `ray upgrade --help` descargaba
    // `v--help`. Los subcomandos con ayuda propia (bundle, serve, doc, fmt, …) siguen con la suya.
    if let [cmd, flag, ..] = rest
        && matches!(flag.as_str(), "--help" | "-h")
        && let Some(text) = subcommand_help(cmd)
    {
        println!("{text}");
        return;
    }
    match rest.first().map(String::as_str) {
        Some("new") => cmd_new(&rest[1..]),
        Some("run") => cmd_run(&rest[1..]),
        Some("profile") => cmd_profile(&rest[1..]),
        Some("dev") => cmd_dev(&rest[1..]),
        // M330 D2: el cliente del enlace de desarrollo en escritorio (lo que la librería de
        // desarrollo hace en el teléfono; para probar `ray dev --device` sin dispositivo).
        Some("dev-client") => cmd_dev_client(&rest[1..]),
        // M330 D3b: la librería de desarrollo suelta (el asset prebuilt de la release).
        Some("dev-lib") => cmd_dev_lib(&rest[1..]),
        Some("build") => cmd_build(&rest[1..]),
        // M217 (ray-sublime #10): `ray check` = `ray build` sin flags de nativo — la costumbre de otros lenguajes.
        Some("check") => {
            // M270 (raystream [6]): `ray check` sobre un MÓDULO sin `main` lo verifica como módulo
            // (la exigencia de `main` es de run/build). Se pasa como flag interno a cmd_build.
            let mut a = rest[1..].to_vec();
            a.push("--check-only".to_string());
            cmd_build(&a)
        }
        Some("bundle") => cmd_bundle(&rest[1..]),
        Some("test") => cmd_test_sub(&rest[1..]),
        Some("add") => cmd_add(&rest[1..]),
        Some("remove") => cmd_remove(&rest[1..]),
        Some("search") => cmd_search(&rest[1..]),
        Some("update") => cmd_update(&rest[1..]),
        Some("fetch") => cmd_fetch(&rest[1..]),
        Some("registry") => cmd_registry(&rest[1..]),
        Some("fmt") => cmd_fmt(&rest[1..]),
        Some("doc") => cmd_doc(&rest[1..]),
        Some("serve") => cmd_serve(&rest[1..]),
        Some("lsp") => lsp::run(),
        Some("mcp") => mcp::run(),
        Some("repl") | None => {
            // El REPL dentro de un proyecto corre código del usuario: su `[tls] post_quantum` vale.
            if let Some(m) = manifest_or_warn(&project_dir()) {
                apply_tls_default(&m);
            }
            repl::run()
        }
        Some("upgrade") => cmd_upgrade(&rest[1..]),
        Some("__release-program") => run_release_program_inner(&rest[1..]),
        Some("keygen") => cmd_app_keygen(&rest[1..]),
        Some("release") => cmd_release(&rest[1..]),
        Some("toolchain") => crate::toolchain::run(&rest[1..]),
        Some("clean") => cmd_clean(&rest[1..]),
        Some("version") | Some("--version") | Some("-V") => {
            // M309 (findings #65): `1.27.12` en una release; `1.27.12+dev.<sha>` compilado de la HEAD.
            println!("raylang {}", env!("RAYLANG_VERSION_FULL"));
        }
        Some("help") | Some("-h") | Some("--help") => print_help(),
        // Modo legado por flags (compat): --lsp, --repl, --fmt, --vm/--interp/--test, o `<archivo>`.
        _ => legacy(rest),
    }
}

fn print_help() {
    print!("{}", help_text());
}

/// M324 (ray808 #17): la ayuda de UN subcomando, sacada de la línea que lo describe en `help_text`
/// (`usage: ray <cmd> <args>` + la descripción) — una sola fuente de verdad para `ray help` y
/// `ray <cmd> --help`. Solo para los subcomandos SIN ayuda propia; `None` para el resto.
fn subcommand_help(cmd: &str) -> Option<String> {
    const GENERIC: &[&str] = &[
        "new", "run", "profile", "dev", "check", "build", "test", "add", "remove", "update", "search", "fetch", "upgrade",
    ];
    if !GENERIC.contains(&cmd) {
        return None;
    }
    let help = help_text();
    let line = help.lines().find(|l| l.strip_prefix("  ").is_some_and(|r| r.starts_with(cmd) && r[cmd.len()..].starts_with(' ')))?;
    let line = line.trim_start();
    // `nombre <args>   descripción`: la primera secuencia de 2+ espacios separa ambas partes.
    let split = line.find("  ").unwrap_or(line.len());
    let (usage, desc) = (line[..split].trim_end(), line[split..].trim_start());
    Some(format!("usage: ray {usage}\n  {desc}"))
}

fn help_text() -> String {
    format!(
        "\
raylang {v} — programming language

Usage: ray <subcommand> [options]

Project:
  new <name>        create a new project (ray.toml + src/main.ray) [--frontend <vite-template>]
  run [file | dir]  run (src/main.ray by default; a directory = the project living there) [--interp] [--deterministic] [--devtools] [--fuel N] [--heap N] [args...]
  profile [file]    run on the VM with the per-function profiler; report on exit [--json] [--out FILE] [--top N] [args...]
  dev [file]        like run, but RESTARTS on changes to .ray/.ray.html/ray.toml (development mode; webview devtools on; with [frontend] in ray.toml it also runs the frontend dev server — Vite & co. — and app:// URLs point at it; --device sends the program to linked devices instead of running it (the link — port + token — is kept in `.ray-dev` at the project root, git-ignored by `ray new`; delete the file to rotate it) here)
  dev-client <url> <dir>  desktop client of `ray dev --device`: connects to the printed `<shell>.dev://ip:port/token` link and runs each pushed program in its own VM
  dev-lib --target T -o F  build the mobile development library (what `bundle --dev` links; targets: aarch64-apple-ios, aarch64-apple-ios-sim, aarch64-linux-android, x86_64-linux-android)
  check [file | dir] alias of build: type-check without running (0 ok / 65 error) [--native: also warn about functions the native backend does not support, without compiling; automatic in a project with a [native] section; --no-stubs / --release make it an error]
  build [file | dir] check and compile without running (0 ok / 65 error) [--native [-o out] [--release] [--fast] [--cpu name (target-cpu; `native` = this machine, default portable)] [--no-stubs | --allow-stubs] [--target triple] [--without crypto,tls,sqlite,regex,bigint,qr,deflate,keychain,unicode,charset,watch,audio,ui,process,mimalloc,ahash,fibers] [--embed dirs] [--lib] [--devtools]] [--templates-only [path...]]
  bundle [file]     package an app (name/icon/id from [app] of ray.toml, flags override; unknown flags are errors; --help): --release native build + .app (macOS) / dir + .desktop (Linux) / dir + .exe with icon, version info and a .lnk shortcut (Windows; no console window); --ios generates an Xcode project instead (WKWebView shell + device/simulator static libs; excludes process; [ios] background_audio = true keeps std/audio playing in the background; --ios-target device|sim|both picks which libs to build — both by default, the other side's lib is preserved and checked against the new shell); --android generates a Gradle project (Java shell + WebView, the program as libray_app.so; --android-abi arm64|x86_64|all, arm64 by default); --dev (with --ios/--android) builds the DEVELOPMENT shell `<app>-dev` for `ray dev --device`; --entitlements plist / [app] entitlements for macOS signing [--name N] [--icon icon.png] [--id com.x.y] [-o dir] [--without list]. NOTE: a bundled app launches with cwd=/ — embed its assets ([native] embed). Signing: --sign IDENTITY / [app] sign / RAY_SIGN_IDENTITY → macOS codesign with hardened runtime + timestamp (Windows: signtool), --notary PROFILE / [app] notary → notarytool submit --wait + stapler; without them the .app is ad-hoc signed and macOS 15+ asks for approval
  test [file | dir] run the project's @test functions (entry modules + tests/*.ray) [filter] [--watch] [--native [--release] [--no-stubs | --allow-stubs]]
  fmt <file | dir>... print the canonical version to stdout (--write / -w: rewrite in place; a directory = every .ray under it, and without --write it only lists what would change, exit 1)
  doc <file>        generate the Markdown documentation of its public surface
  serve [dir]       serve a directory of static files over HTTP (preview; default . on 127.0.0.1:8000) [--host H] [--port N]

Packages:
  add <name>[@req]... add dependencies from the index to ray.toml and download them
  remove <name>     remove a dependency from ray.toml (and its cache if nobody else uses it)
  update            re-resolve the index dependencies to the newest compatible ones
  search [pattern]  list the index packages (that contain the pattern)
  fetch             download the ray.toml dependencies to .ray-deps/

Registry (package authors):
  registry publish [--repo S] [--sign]   publish this package's version in the index
  registry yank <name>@<ver> [--undo]    yank (or restore) a published version in the index
  registry keygen [--out F]              generate the Ed25519 publish key (RAY_KEY or ~/.ray/publish.key)
  registry verify [dir]                  audit the signatures of an index (for the index repo's CI)
  registry mirror <repo> [--public URL] [--index URL] [--sign] [--readme-only]
                                         publish a package that lives inside another repo (a monorepo)
                                         as its own read-only mirror repository (+ its index entry)

Tooling:
  lsp               start the Language Server
  mcp               start the MCP server (tools for AI agents: check/run/test/fmt/doc)
  repl              interactive REPL
  upgrade [tag]     update ray to the latest release (--check: only report; 0 = up to date)
  keygen            create the app's Ed25519 signing key (std/update): seed in ~/.ray/keys/<app-id>.key (or RAY_KEYS_DIR), public key written to [app] public_key of ray.toml [--app-id X] [--force]
  release [file]    build the bundle (ray bundle) and publish-ready files in dist/ (-o): <name>-<version>-<platform>-<arch>.zip, update.json (artifacts of this version from other platforms are kept) and update.json.sig (Ed25519; key from --key <hex>, RAY_SIGNING_KEY or ~/.ray/keys/<app-id>.key) [--notes URL] [--min-version V] [--base-url URL] [--without list] [--publish [--tag vX.Y.Z] [--repo OWNER/NAME]: gh release create + upload; base URL defaults to the download URL of the repo gh publishes to (--repo, GH_REPO or the directory's repo); warns if it is private] [--no-sign: zip + update.json without a signature, for a CI that lacks the private key; then `ray release seal <dist>` verifies every artifact in dist/ against the manifest and signs it]
  toolchain <cmd>   Rust toolchain for `build --native`: `install [--rust ch] [--targets ios,android] [--force] [--no-vendor]` sets up a private rustup under ~/.ray/toolchain (+ the release's ray-runtime vendor, so the first build needs no network); `add-target ios|android|<triple>` installs the std of extra targets for `bundle --ios/--android` (works with the private toolchain too); `status` shows which cargo/rustc a native build would use (RAY_CARGO/RAY_RUSTC → PATH → private), the system linker, the extra targets and the vendor
  clean [--dry-run] remove the native build cache (~/.ray/native-cache, or RAY_NATIVE_CACHE) after reporting its size per target; builds keep it bounded on their own (programs unused for 7 days are pruned), this is for freeing disk now or after a rustc upgrade. --dry-run only reports
  version           the language version
  help              this help
",
        v = env!("RAYLANG_VERSION_FULL")
    )
}

/// `ray registry <sub>` (M99): los comandos del **publicador** de paquetes — los que escriben en el
/// índice compartido o manejan sus claves de firma. Se agrupan porque comparten ROL (mantenedor, no
/// consumidor) y frecuencia (rara); los de consumo —`add`/`remove`/`update`/`search`/`fetch`— viven
/// en la raíz porque son de uso diario. Ver DESIGN.md §88.
fn cmd_registry(args: &[String]) {
    match args.first().map(String::as_str) {
        Some("publish") => cmd_publish(&args[1..]),
        Some("yank") => cmd_yank(&args[1..]),
        Some("keygen") => cmd_keygen(&args[1..]),
        Some("verify") => cmd_index_verify(&args[1..]),
        Some("mirror") => crate::mirror::run(&args[1..]),
        other => {
            if let Some(sub) = other {
                eprintln!("unknown registry subcommand: '{sub}'");
            }
            eprintln!(
                "\
usage: ray registry <subcommand>

  publish [--repo S] [--sign]   publish this package's version in the index
  yank <name>@<ver> [--undo]    yank (or restore) a published version in the index
  keygen [--out F]              generate the Ed25519 publish key
  verify [dir]                  audit the signatures of an index
  mirror <repo> [--index URL]   publish this package as a read-only mirror repository (+ index entry)"
            );
            process::exit(64);
        }
    }
}

// ── Subcomandos ──────────────────────────────────────────────────────────────────────

/// `ray new <nombre>`: crea el esqueleto de un proyecto — `ray.toml` (el manifiesto que
/// leerá el gestor de paquetes, M39b) + `src/main.ray` con un hola-mundo + `.gitignore`.
fn cmd_new(args: &[String]) {
    // M263: `--frontend <vite-template>` — una app de escritorio con el frontend en Vite (React,
    // Vue, Svelte, Solid, …: cualquier plantilla de `npm create vite`). `ray new` NO corre npm:
    // escribe el proyecto raylang con la sección `[frontend]` y dice qué comandos siguen.
    // Un `--frontend` final se queda sin valor (take_flag_value lo consume igual): pedir la plantilla.
    let dangling = args.last().is_some_and(|a| a == "--frontend");
    let (frontend, args) = take_flag_value(args, "--frontend");
    let frontend = if dangling { Some(String::new()) } else { frontend };
    let Some(name) = args.first() else {
        eprintln!("usage: ray new <name> [--frontend <vite-template>]");
        process::exit(64);
    };
    if let Some(t) = &frontend
        && (t.is_empty() || t.starts_with('-'))
    {
        eprintln!("--frontend needs a Vite template name (react-ts, vue-ts, svelte-ts, solid-ts, vanilla-ts, …)");
        process::exit(64);
    }
    let root = Path::new(name);
    if root.exists() {
        eprintln!("'{name}' already exists");
        process::exit(65);
    }
    // #125 (ray-ds): la release mínima = la del toolchain que crea el proyecto, para que quien lo
    // abra con uno anterior lo sepa antes de tropezar con una API que no tiene.
    let mut manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nraylang = \"{}\"\n\n[dependencies]\n",
        env!("CARGO_PKG_VERSION")
    );
    let mut main_ray = format!("fn main() -> int {{\n    print(\"hello from {name}\");\n    0\n}}\n");
    let mut gitignore = "# dependencies downloaded by the package manager\n.ray-deps/\n# the web packages of dependencies, linked by ray for the editor\n/node_modules/\n# the device link of `ray dev --device` (port + token)\n.ray-dev\n".to_string();
    if frontend.is_some() {
        manifest.push_str(FRONTEND_MANIFEST_SECTION);
        main_ray = FRONTEND_MAIN_RAY.replace("{name}", name);
        gitignore.push_str("# the frontend's packages and build (Vite)\nfrontend/node_modules/\nfrontend/dist/\n");
    }
    let write_file = |path: std::path::PathBuf, content: &str| {
        if let Some(parent) = path.parent()
            && let Err(e) = fs::create_dir_all(parent)
        {
            eprintln!("could not create '{}': {e}", parent.display());
            process::exit(73); // EX_CANTCREAT
        }
        if let Err(e) = fs::write(&path, content) {
            eprintln!("could not write '{}': {e}", path.display());
            process::exit(73);
        }
    };
    write_file(root.join("ray.toml"), &manifest);
    write_file(root.join("src/main.ray"), &main_ray);
    write_file(root.join(".gitignore"), &gitignore);
    match frontend {
        None => println!("project '{name}' created. To run it:\n  cd {name} && ray run"),
        Some(template) => println!(
            "project '{name}' created with a Vite frontend ({template}). Next:\n  \
             cd {name}\n  \
             npm create vite@latest frontend -- --template {template}\n  \
             npm --prefix frontend install\n  \
             ray dev            # backend + Vite dev server (hot reload) in a native window\n\
             In the page, talk to the backend with window.ray.request(...) (see src/main.ray).\n\
             ray build --native / ray bundle run the frontend build and embed frontend/dist."
        ),
    }
}

/// M263: la sección `[frontend]` que `ray new --frontend` escribe: el contrato con Vite en la
/// carpeta `frontend/` (puerto fijo y sin limpiar la consola, para convivir con `ray dev`).
const FRONTEND_MANIFEST_SECTION: &str = r#"
# The web frontend (Vite). `ray dev` runs `dev` and points app:// at `url`;
# `ray build --native` / `ray bundle` run `build` and embed `dist`.
[frontend]
dev = "npm --prefix frontend run dev -- --strictPort --port 5173 --clearScreen false"
url = "http://localhost:5173"
build = "npm --prefix frontend run build"
dist = "frontend/dist"
"#;

/// M263: el `src/main.ray` de una app con frontend Vite: monta el build embebido EN LA RAÍZ de
/// `ray://app/` (`mount_embed_at`, M323: `mount_embed` conservaba la clave `frontend/dist/…` y
/// `app://index.html` daba 404 fuera de `ray dev`), abre la ventana en `app://index.html` (dev server bajo `ray dev`, build
/// embebido en producción) y responde a `window.ray.request`.
const FRONTEND_MAIN_RAY: &str = r#"import std/ui;

// The page (frontend/) is built with Vite. Under `ray dev` the window loads it from the Vite
// dev server (hot reload); in a native build or a bundle it loads the embedded `frontend/dist`
// served from ray://app/ — `app://` picks the right one (`ui.app_url`).
fn main() -> int {
    // Under `ray dev` the build may not exist yet (the dev server serves the page): only warn.
    match (ui.mount_embed_at("", "frontend/dist")) {
        Result.Err(e) => eprint("frontend build not mounted (fine under `ray dev`): " + e),
        Result.Ok(_) => {},
    }
    let window = match (ui.open("{name}", "app://index.html", 1000, 700)) {
        Result.Err(e) => {
            eprint("ui: " + e);
            return 1;
        },
        Result.Ok(w) => w,
    };
    // Events: the window closing ends the app; a `window.ray.request(value)` from the page
    // arrives as a "message" and is answered with `ui.reply` (the Promise resolves in the page).
    while (true) {
        let e = match (ui.next_event()) {
            Result.Err(err) => {
                eprint("ui: " + err);
                return 1;
            },
            Result.Ok(e) => e,
        };
        if (e.kind == "closed" && e.window == window) {
            return 0;
        }
        if (e.kind == "message") {
            match (ui.as_request(e)) {
                Option.Some(request) => {
                    let (id, body) = request;
                    let _ = ui.reply(e.window, id, "hello from raylang, you sent: " + body);
                },
                Option.None => print("message from the page: " + e.tag),
            }
        }
    }
    0
}
"#;

// ── `ray upgrade` (M137): autoactualización del toolchain desde las GitHub Releases ─────────

/// El repo de releases del toolchain. `RAYLANG_REPO` lo sobrescribe (forks, tests) — la misma
/// variable que entiende `install.sh`.
fn upgrade_repo() -> String {
    std::env::var("RAYLANG_REPO")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "ray-language/raylang".to_string())
}

/// El nombre del asset de release para una plataforma (el mismo esquema que publica
/// `release.yml` y consumen `install.sh`/`install.ps1`): tar.gz en unix, zip en Windows (M165).
/// M185: Windows ARM64 tiene build propia — las cuatro plataformas van en arm64 y x86_64.
/// `None` = plataforma sin asset. Pura para poder testearla; el llamador pasa los `cfg!` reales.
fn upgrade_asset(os: &str, arch: &str) -> Option<String> {
    let (suffix, ext) = match os {
        "macos" => ("apple-darwin", "tar.gz"),
        "linux" => ("unknown-linux-gnu", "tar.gz"),
        "windows" => ("pc-windows-msvc", "zip"),
        _ => return None,
    };
    let arch = match arch {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    Some(format!("raylang-{arch}-{suffix}.{ext}"))
}

/// M187: el aviso de que este `ray` corre EMULADO sobre una máquina cuya arquitectura ya tiene
/// build propia (Windows ARM64 ejecutando la x86_64: M184/M185). `upgrade` no cambia de
/// arquitectura —eso es reinstalar—, pero sí lo dice, o el usuario se queda emulado para siempre.
/// `None` cuando no hay nada que contar. Pura: el llamador pasa las dos arquitecturas.
fn emulated_arch_note(os: &str, process_arch: &str, machine_arch: &str) -> Option<String> {
    if process_arch == machine_arch {
        return None;
    }
    let native = upgrade_asset(os, machine_arch)?;
    let reinstall = if os == "windows" {
        "irm https://raylang.dev/install.ps1 | iex"
    } else {
        "curl -sSfL https://raylang.dev/install.sh | sh"
    };
    Some(format!(
        "note: this is the {process_arch} build running on a {machine_arch} machine (emulated), and \
         {native} is published\n      'ray upgrade' keeps the current architecture — reinstall to \
         switch: {reinstall}"
    ))
}

/// Extrae el tag de la URL final de `releases/latest` (GitHub redirige a
/// `…/releases/tag/<tag>`). `None` si no hay redirección a un tag (repo sin releases).
fn tag_from_latest_url(url: &str) -> Option<String> {
    let (_, tag) = url.trim_end_matches('/').rsplit_once("/releases/tag/")?;
    Some(tag.to_string()).filter(|t| !t.is_empty() && !t.contains('/'))
}

/// Corre un comando externo y devuelve su stdout (o el stderr como error). El equivalente
/// del helper `git` de deps.rs, para `curl`/`tar`: dependencias del ENTORNO (como git),
/// no crates del árbol de compilación.
fn sh_capture(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = process::Command::new(program);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let out = cmd
        .args(args)
        .output()
        .map_err(|e| format!("could not run '{program}': {e} (is it installed?)"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// `ray upgrade [tag] [--check]`: actualiza los binarios instalados (`ray` + `raylang`) a la
/// última release publicada, o al tag pedido. `--check` solo informa (exit 0 = al día,
/// 1 = hay versión nueva; para scripts/CI). La descarga delega en `curl` y `tar` del sistema.
/// El binario descargado se VERIFICA (`ray version` desde un dir temporal) antes de tocar
/// nada, y el reemplazo es un rename dentro del directorio de instalación (atómico en POSIX,
/// válido con el binario en ejecución). En Windows (M165) el zip lo abre el `tar` del sistema
/// (bsdtar, Windows 10+) y el `.exe` en ejecución se APARTA a `.old` antes de colocar el nuevo:
/// no se puede sobrescribir, pero sí renombrar.
/// `ray serve [dir] [--host H] [--port N]` (M199): un servidor de archivos estáticos para
/// previsualizar lo que producen las herramientas (`_site/`, `playground/`, `ray doc`). El
/// servidor está escrito EN raylang (`src/serve.ray`, embebido como la stdlib) y corre en la VM;
/// aquí solo se parsean los argumentos y se le pasan como `args()`.
const SERVE_RAY: &str = include_str!("serve.ray");
/// M248: `ray keygen` / `ray release` — el lado del publicador de std/update, en raylang.
const RELEASE_RAY: &str = include_str!("release.ray");

/// Corre el programa embebido de release con `args` y devuelve su stdout (líneas `k=v`) o el
/// código de salida con el que falló (su stderr ya se mostró).
fn run_release_program(args: Vec<String>) -> Result<String, i32> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ray"));
    let mut cmd = process::Command::new(exe);
    cmd.arg("__release-program");
    cmd.args(&args);
    let out = cmd.output().map_err(|_| 70)?;
    // El stderr del programa (sus mensajes `keygen:`/`release:`) es el nuestro.
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(out.status.code().unwrap_or(70));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// El programa embebido, corriendo en la VM con los args dados (subproceso de `ray keygen` /
/// `ray release`: así el proceso padre sigue siendo la CLI de Rust y este solo produce datos).
fn run_release_program_inner(args: &[String]) {
    runtime::set_program_args(args.to_vec());
    let loaded = match loader::load_source(Path::new("ray-release.ray"), RELEASE_RAY, &loader::DepRoots::default()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("internal error loading the embedded release program: {}", e.message);
            process::exit(70);
        }
    };
    let (mut program, locate, multi) = locate_of(loaded);
    check_or_exit(&mut program, &locate, multi);
    let compiled = match compiler::compile_program(&program) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("internal error compiling the embedded release program: {e}");
            process::exit(70);
        }
    };
    match vm::run_program_with_limit(&compiled, None, None) {
        Ok(Value::Int(code)) => process::exit((code & 0xFF) as i32),
        Ok(_) => process::exit(0),
        Err(e) => {
            eprintln!("ray release: {e}");
            process::exit(70);
        }
    }
}

/// Un valor `k=v` de la salida del programa embebido.
fn kv(out: &str, key: &str) -> Option<String> {
    out.lines().find_map(|l| l.strip_prefix(&format!("{key}=")).map(|v| v.trim().to_string()))
}

/// El directorio de claves: `RAY_KEYS_DIR` o `~/.ray/keys`.
fn keys_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RAY_KEYS_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join(".ray").join("keys")
}

/// El id de la app del `ray.toml` del cwd (`[app] id`, o el nombre del paquete), y el manifiesto.
fn app_identity(dir: &Path) -> Option<(Manifest, String)> {
    let m = Manifest::load(dir).ok().flatten()?;
    let id = m.app_id.clone().unwrap_or_else(|| m.name.clone());
    Some((m, id))
}

const KEYGEN_USAGE: &str = "usage: ray keygen [--app-id X] [--force]
Creates the Ed25519 key that signs the update manifests of the app (std/update).
  The private seed is written to ~/.ray/keys/<app-id>.key (or RAY_KEYS_DIR) and never leaves that
  folder; the public key is written to [app] public_key of ray.toml, where the app reads it to
  verify what it downloads. Run it once per app, from the project folder.
  --app-id X   the id of the app (default: [app] id, else [package] name; required without a ray.toml)
  --force      replace an existing key: installed apps stop trusting the manifests you sign from then on
  Not the key of `ray registry keygen`, which signs published packages.";

const RELEASE_USAGE: &str = "usage: ray release [file] [-o dist] [--notes URL] [--min-version V] [--base-url URL] [--key HEX] [--without list] [--sign IDENTITY] [--notary PROFILE] [--entitlements plist] [--no-sign] [--publish [--tag vX.Y.Z] [--repo OWNER/NAME]]
       ray release seal <dist> [--key HEX]
Builds the bundle of this platform (ray bundle) and leaves in dist/ what an update server serves:
  <name>-<version>-<platform>-<arch>.zip, update.json (the artifacts of this version from other
  platforms are kept) and update.json.sig (Ed25519). Needs a ray.toml with [package] version and
  [app] public_key (ray keygen).
  -o dist             the output folder (default: dist)
  --notes URL         the release notes the app can show
  --min-version V     the oldest version that may update straight to this one
  --base-url URL      where the zips will be served; without it the URLs are relative to update.json
  --key HEX           the signing seed; else RAY_SIGNING_KEY, else ~/.ray/keys/<app-id>.key
  --without list      subsystems to leave out of the native build, as in ray build --native
  --sign / --notary / --entitlements   passed to ray bundle (code signing and notarization)
  --no-sign           zip + update.json without the signature, for a CI that lacks the private key;
                      `ray release seal <dist>` then verifies every artifact against the manifest and signs it
  --publish           uploads the three files to the GitHub release of the tag with gh (created if
                      missing). The base URL defaults to the download URL of that release. Warns if
                      the repository is private: its assets need authentication and std/update sends none
  --tag vX.Y.Z        the tag to publish to (default: v<version>)
  --repo OWNER/NAME   the repository gh publishes to (default: GH_REPO, else the one of this folder)";

/// M248: `ray keygen [--app-id X] [--force]` — crea la clave Ed25519 de firma de la app y deja la
/// pública en `[app] public_key` del ray.toml (la semilla nunca sale de ~/.ray/keys). Distinta
/// de `ray registry keygen` (la clave de PUBLICACIÓN de paquetes): esta firma manifiestos de app.
fn cmd_app_keygen(args: &[String]) {
    let (app_id_arg, rest) = take_flag_value(args, "--app-id");
    let (force, rest) = take_flag_bool(&rest, "--force");
    // ray-daw #455: `--help` explica la orden y sale con 0; antes era la línea de uso y 64.
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{KEYGEN_USAGE}");
        process::exit(0);
    }
    if !rest.is_empty() {
        eprintln!("{}", KEYGEN_USAGE.lines().next().unwrap_or_default());
        process::exit(64);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let identity = app_identity(&cwd);
    let app_id = app_id_arg.or_else(|| identity.as_ref().map(|(_, id)| id.clone())).unwrap_or_else(|| {
        eprintln!("keygen: no ray.toml here; pass --app-id <id>");
        process::exit(64);
    });
    let dir = keys_dir();
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("keygen: could not create '{}': {e}", dir.display());
        process::exit(73);
    }
    let key_path = dir.join(format!("{app_id}.key"));
    if key_path.exists() && !force {
        eprintln!("keygen: '{}' already exists (use --force to replace it — apps in the field would stop trusting your manifests)", key_path.display());
        process::exit(73);
    }
    let out = run_release_program(vec!["keygen".into(), key_path.to_string_lossy().into_owned()]).unwrap_or_else(|code| process::exit(code));
    let public_key = kv(&out, "public_key").unwrap_or_default();
    println!("signing key: {}", key_path.display());
    println!("public key:  {public_key}");
    if let Some((m, _)) = identity {
        match write_public_key(&m.root.join("ray.toml"), &public_key) {
            Ok(()) => println!("ray.toml: [app] public_key updated"),
            Err(e) => eprintln!("keygen: could not update ray.toml ({e}); add under [app]: public_key = \"{public_key}\""),
        }
    } else {
        println!("add to the app's ray.toml under [app]: public_key = \"{public_key}\"");
    }
}

/// Escribe/reemplaza `public_key = "…"` en la sección `[app]` del ray.toml (la crea si falta).
fn write_public_key(path: &Path, public_key: &str) -> Result<(), String> {
    let src = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut lines: Vec<String> = src.lines().map(str::to_string).collect();
    let mut in_app = false;
    let mut app_start: Option<usize> = None;
    let mut replaced = false;
    for (i, line) in lines.iter_mut().enumerate() {
        let t = line.trim();
        if t.starts_with('[') {
            in_app = t == "[app]";
            if in_app {
                app_start = Some(i);
            }
            continue;
        }
        if in_app && t.starts_with("public_key") {
            *line = format!("public_key = \"{public_key}\"");
            replaced = true;
        }
    }
    if !replaced {
        match app_start {
            Some(i) => lines.insert(i + 1, format!("public_key = \"{public_key}\"")),
            None => {
                if !lines.last().is_some_and(|l| l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push("[app]".into());
                lines.push(format!("public_key = \"{public_key}\""));
            }
        }
    }
    fs::write(path, lines.join("\n") + "\n").map_err(|e| e.to_string())
}

/// M248: `ray release [file] [-o dist] [--notes URL] [--min-version V] [--base-url URL] [--key HEX]
/// [--without list] [--publish [--tag vX] [--repo OWNER/NAME]]` — bundle + zip + manifiesto firmado, listos para subir.
fn cmd_release(args: &[String]) {
    // ray-daw #455: `--help` explica las opciones y sale con 0, como `ray bundle --help`.
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{RELEASE_USAGE}");
        process::exit(0);
    }
    let (out_arg, rest) = take_flag_value(args, "-o");
    let (notes, rest) = take_flag_value(&rest, "--notes");
    let (min_version, rest) = take_flag_value(&rest, "--min-version");
    let (base_url_arg, rest) = take_flag_value(&rest, "--base-url");
    let (key_arg, rest) = take_flag_value(&rest, "--key");
    let (without, rest) = take_flag_value(&rest, "--without");
    let (tag_arg, rest) = take_flag_value(&rest, "--tag");
    let (sign_arg, rest) = take_flag_value(&rest, "--sign");
    let (notary_arg, rest) = take_flag_value(&rest, "--notary");
    let (entitlements_arg, rest) = take_flag_value(&rest, "--entitlements");
    let (publish, rest) = take_flag_bool(&rest, "--publish");
    // #117 (ray-sublime): a qué repo publica `gh` (`--repo OWNER/NAME`, como `gh -R`).
    let (repo_arg, rest) = take_flag_value(&rest, "--repo");
    // #118 (ray-sublime): `--no-sign` empaqueta y escribe el manifiesto SIN firmarlo (el CI de
    // cada plataforma no tiene la clave privada); `ray release seal <dist>` lo firma después,
    // en la máquina de quien publica, con los zips de todas las plataformas ya en `dist/`.
    let (no_sign, rest) = take_flag_bool(&rest, "--no-sign");
    if rest.len() == 2 && rest[0] == "seal" {
        return cmd_release_seal(&rest[1], key_arg);
    }
    if rest.len() > 1 || rest.iter().any(|a| a.starts_with("--")) {
        eprintln!("{}", RELEASE_USAGE.lines().next().unwrap_or_default());
        process::exit(64);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (manifest, app_id) = match rest.first() {
        Some(p) => {
            let dir = Path::new(p).parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| cwd.clone());
            let dir = dir.canonicalize().unwrap_or(dir);
            app_identity(&dir)
        }
        None => app_identity(&cwd),
    }
    .unwrap_or_else(|| {
        eprintln!("release: needs a ray.toml ([package] version, [app] id/public_key)");
        process::exit(64);
    });
    let entry = rest.first().cloned().unwrap_or_else(|| manifest.root.join(&manifest.entry).to_string_lossy().into_owned());
    let version = manifest.version.clone();
    let name = manifest.app_name.clone().unwrap_or_else(|| manifest.name.clone());
    let expected_pk = manifest.app_public_key.clone().unwrap_or_default();
    // La clave: --key, RAY_SIGNING_KEY, o el archivo de `ray keygen`. Con --no-sign no hay clave.
    let seed_hex = if no_sign {
        String::new()
    } else {
        key_arg
            .or_else(|| std::env::var("RAY_SIGNING_KEY").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| fs::read_to_string(keys_dir().join(format!("{app_id}.key"))).ok())
            .unwrap_or_else(|| {
                eprintln!("release: no signing key for '{app_id}' — run 'ray keygen' (or pass --key / RAY_SIGNING_KEY), or use --no-sign and `ray release seal <dist>` later");
                process::exit(64);
            })
    };
    // La clave debe ser la horneada en la app, y se comprueba ANTES de compilar el bundle.
    if !no_sign
        && !expected_pk.is_empty()
        && let Some(seed) = hex_decode(seed_hex.trim())
        && let Some(pk) = crate::builtins::ed25519_public_key(&seed)
    {
        let pk_hex: String = pk.iter().map(|b| format!("{b:02x}")).collect();
        if pk_hex != expected_pk.to_lowercase() {
            eprintln!("release: the signing key does not match [app] public_key in ray.toml ({pk_hex} vs {expected_pk}); the app would reject this manifest");
            process::exit(65);
        }
    }
    let dist = out_arg.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("dist"));
    let tag = tag_arg.unwrap_or_else(|| format!("v{version}"));
    // Con --publish y sin --base-url, los artefactos apuntan a la Release de GitHub del repo DONDE
    // `gh` VA A PUBLICAR. #117 (ray-sublime): antes se tomaba el remoto `origin` del directorio, y
    // con `GH_REPO` (o `--repo`) apuntando a otro repo —el caso normal de una app de código privado,
    // cuyas releases van a un repo público— el `update.json` nombraba un zip que no existía (404).
    // Se pregunta a `gh` por el repo efectivo; sin `gh` o fuera de GitHub, el remoto como antes.
    let gh_repo: Option<String> = if publish {
        let mut argv = vec!["repo", "view", "--json", "nameWithOwner,isPrivate"];
        if let Some(r) = &repo_arg {
            argv.extend(["-R", r.as_str()]);
        }
        match sh_capture("gh", &argv, Some(&manifest.root)) {
            Ok(json) => {
                let slug = kv_json(&json, "nameWithOwner");
                if json.contains("\"isPrivate\":true") {
                    eprintln!(
                        "warning: {} is a PRIVATE repository: its release assets need authentication and `std/update` sends none — publish to a public repo (--repo OWNER/NAME) or another host",
                        slug.as_deref().unwrap_or("the target repo")
                    );
                }
                slug
            }
            Err(_) => repo_arg.clone(),
        }
    } else {
        None
    };
    let base_url = base_url_arg.or_else(|| {
        if !publish {
            return None;
        }
        let slug = match &gh_repo {
            Some(s) => s.clone(),
            None => {
                let remote = sh_capture("git", &["remote", "get-url", "origin"], Some(&manifest.root)).ok()?;
                github_slug(remote.trim())?
            }
        };
        Some(format!("https://github.com/{slug}/releases/download/{tag}/"))
    });
    // 1. El bundle, en un directorio de trabajo.
    let work = std::env::temp_dir().join(format!("ray-release-{}", process::id()));
    let _ = fs::remove_dir_all(&work);
    if let Err(e) = fs::create_dir_all(&work) {
        eprintln!("release: could not create '{}': {e}", work.display());
        process::exit(73);
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ray"));
    let mut bundle = process::Command::new(exe);
    bundle.arg("bundle").arg(&entry).arg("-o").arg(&work);
    if let Some(w) = &without {
        bundle.arg("--without").arg(w);
    }
    for (flag, v) in [("--sign", &sign_arg), ("--notary", &notary_arg), ("--entitlements", &entitlements_arg)] {
        if let Some(v) = v {
            bundle.arg(flag).arg(v);
        }
    }
    let status = bundle.status().unwrap_or_else(|e| {
        eprintln!("release: could not run ray bundle: {e}");
        process::exit(70);
    });
    if !status.success() {
        let _ = fs::remove_dir_all(&work);
        process::exit(status.code().unwrap_or(70));
    }
    // ray-sublime #454: en macOS la carpeta del bundle lleva `[app] display_name` si lo hay.
    let display = declared_display_name(&manifest).unwrap_or_else(|| name.clone());
    let bundle_dir = if cfg!(target_os = "macos") { work.join(format!("{display}.app")) } else { work.join(&name) };
    if !bundle_dir.is_dir() {
        eprintln!("release: bundle not found at '{}'", bundle_dir.display());
        process::exit(70);
    }
    // 2. Zip + manifiesto + firma (programa embebido).
    let key = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let out = run_release_program(vec![
        "release".into(),
        bundle_dir.to_string_lossy().into_owned(),
        dist.to_string_lossy().into_owned(),
        name.clone(),
        version.clone(),
        app_id.clone(),
        seed_hex.trim().to_string(),
        notes.unwrap_or_default(),
        min_version.unwrap_or_default(),
        base_url.clone().unwrap_or_default(),
        key.clone(),
        expected_pk,
    ]);
    let _ = fs::remove_dir_all(&work);
    let out = out.unwrap_or_else(|code| process::exit(code));
    let zip = kv(&out, "zip").unwrap_or_default();
    println!("ok: {zip} ({} bytes, sha256 {})", kv(&out, "size").unwrap_or_default(), kv(&out, "sha256").unwrap_or_default());
    if no_sign {
        println!("ok: {}/update.json UNSIGNED ({} artifact(s) for {version}) — sign it with `ray release seal {}` before publishing", dist.display(), kv(&out, "artifacts").unwrap_or_default(), dist.display());
    } else {
        println!("ok: {}/update.json + update.json.sig ({} artifact(s) for {version})", dist.display(), kv(&out, "artifacts").unwrap_or_default());
    }
    // 3. --publish: la Release de GitHub del tag (creada si falta) recibe los tres archivos.
    if publish {
        if no_sign {
            eprintln!("release: --publish with --no-sign would publish a manifest the app rejects (unsigned); seal it first (`ray release seal {}`)", dist.display());
            process::exit(65);
        }
        let manifest_path = dist.join("update.json");
        let sig_path = dist.join("update.json.sig");
        let title = format!("{name} {version}");
        let notes = format!("{name} {version}");
        let mut create = vec!["release", "create", tag.as_str(), "--title", &title, "--notes", &notes];
        if let Some(r) = &repo_arg {
            create.extend(["-R", r.as_str()]);
        }
        let _ = sh_capture("gh", &create, Some(&manifest.root));
        let files = [zip.as_str(), &manifest_path.to_string_lossy(), &sig_path.to_string_lossy()];
        let mut argv = vec!["release", "upload", &tag, "--clobber"];
        if let Some(r) = &repo_arg {
            argv.extend(["-R", r.as_str()]);
        }
        argv.extend(files.iter().copied());
        match sh_capture("gh", &argv, Some(&manifest.root)) {
            Ok(_) => println!("published: release {tag} ({})", base_url.unwrap_or_default()),
            Err(e) => {
                eprintln!("release: gh release upload failed: {e}");
                process::exit(69);
            }
        }
    } else if base_url.is_none() {
        println!("note: artifact URLs are relative to update.json (serve dist/ as a directory, or pass --base-url / --publish)");
    }
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// El valor string de `"key":"…"` en un JSON plano (lo que devuelve `gh --json`); sin parser completo.
fn kv_json(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = json.find(&needle)? + needle.len();
    let end = json[start..].find('"')? + start;
    Some(json[start..end].to_string())
}

/// #118: `ray release seal <dist> [--key HEX]` — firma el `update.json` que dejaron una o varias
/// corridas de `ray release --no-sign` (una por plataforma, sobre el mismo `dist/`), tras comprobar
/// que cada artefacto nombrado está en `dist/` con su sha256 y tamaño. La clave y su comprobación
/// contra `[app] public_key` son las de `ray release`.
fn cmd_release_seal(dist: &str, key_arg: Option<String>) {
    let dist_path = PathBuf::from(dist);
    if !dist_path.join("update.json").is_file() {
        eprintln!("release seal: no update.json in '{dist}' (run `ray release --no-sign -o {dist}` first)");
        process::exit(66);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (manifest, app_id) = app_identity(&cwd).unwrap_or_else(|| {
        eprintln!("release seal: needs the app's ray.toml in the current directory ([app] id/public_key)");
        process::exit(64);
    });
    let expected_pk = manifest.app_public_key.clone().unwrap_or_default();
    let seed_hex = key_arg
        .or_else(|| std::env::var("RAY_SIGNING_KEY").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| fs::read_to_string(keys_dir().join(format!("{app_id}.key"))).ok())
        .unwrap_or_else(|| {
            eprintln!("release seal: no signing key for '{app_id}' — run 'ray keygen' (or pass --key / RAY_SIGNING_KEY)");
            process::exit(64);
        });
    let out = run_release_program(vec![
        "seal".into(),
        dist_path.to_string_lossy().into_owned(),
        seed_hex.trim().to_string(),
        expected_pk,
        app_id,
    ]);
    let out = out.unwrap_or_else(|code| process::exit(code));
    println!("ok: {}/update.json.sig ({} artifact(s) verified)", dist_path.display(), kv(&out, "artifacts").unwrap_or_default());
}

/// `owner/repo` de una URL de remoto de GitHub (ssh o https).
fn github_slug(remote: &str) -> Option<String> {
    let rest = remote.strip_prefix("git@github.com:").or_else(|| remote.strip_prefix("https://github.com/"))?;
    Some(rest.trim_end_matches(".git").trim_end_matches('/').to_string())
}

fn cmd_serve(args: &[String]) {
    let mut dir: Option<String> = None;
    let mut host = "127.0.0.1".to_string();
    let mut port = "8000".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" | "-H" if i + 1 < args.len() => {
                host = args[i + 1].clone();
                i += 2;
            }
            "--port" | "-p" if i + 1 < args.len() => {
                port = args[i + 1].clone();
                i += 2;
            }
            "--help" | "-h" => {
                println!("usage: ray serve [dir] [--host H] [--port N]   (defaults: . 127.0.0.1 8000; --port 0 picks a free one)");
                process::exit(0);
            }
            a if a.starts_with('-') => {
                eprintln!("unknown option '{a}'; usage: ray serve [dir] [--host H] [--port N]");
                process::exit(64);
            }
            a => {
                if dir.is_some() {
                    eprintln!("usage: ray serve [dir] [--host H] [--port N]");
                    process::exit(64);
                }
                dir = Some(a.to_string());
                i += 1;
            }
        }
    }
    let dir = dir.unwrap_or_else(|| ".".to_string());
    if !Path::new(&dir).is_dir() {
        eprintln!("not a directory: {dir}");
        process::exit(66);
    }
    runtime::set_program_args(vec![dir, host, port]);
    // El servidor solo importa std/*: la ruta de entrada es virtual (no se lee del disco).
    let loaded = match loader::load_source(Path::new("ray-serve.ray"), SERVE_RAY, &loader::DepRoots::default()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("internal error loading the embedded server: {}", e.message);
            process::exit(70);
        }
    };
    let (mut program, locate, multi) = locate_of(loaded);
    check_or_exit(&mut program, &locate, multi);
    let compiled = match compiler::compile_program(&program) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("internal error compiling the embedded server: {e}");
            process::exit(70);
        }
    };
    match vm::run_program_with_limit(&compiled, None, None) {
        Ok(Value::Int(code)) => process::exit((code & 0xFF) as i32),
        Ok(_) => process::exit(0),
        Err(e) => {
            eprintln!("ray serve: {e}");
            process::exit(70);
        }
    }
}

fn cmd_upgrade(args: &[String]) {
    let (check, rest) = take_flag_bool(args, "--check");
    if rest.len() > 1 {
        eprintln!("usage: ray upgrade [tag] [--check]");
        process::exit(64);
    }
    let repo = upgrade_repo();
    // M187: `upgrade` conserva la arquitectura A PROPÓSITO — actualiza lo instalado, no lo cambia
    // por otra cosa. Pero callar que existe una build nativa dejaría al usuario emulado para
    // siempre (solo una reinstalación cambia de arquitectura), así que se dice.
    if let Some(note) = emulated_arch_note(std::env::consts::OS, std::env::consts::ARCH, crate::toolchain::machine_arch()) {
        eprintln!("{note}");
    }
    let Some(asset) = upgrade_asset(std::env::consts::OS, std::env::consts::ARCH) else {
        eprintln!(
            "ray upgrade does not support this platform ({}-{}); see the assets in \
             https://github.com/{repo}/releases",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        process::exit(69); // EX_UNAVAILABLE
    };
    // El tag objetivo: el pedido (con o sin la `v`), o el de la última release publicada.
    let tag = match rest.first() {
        Some(t) if t.starts_with('v') => t.clone(),
        Some(t) => format!("v{t}"),
        None => {
            let latest_url = format!("https://github.com/{repo}/releases/latest");
            let null_dev = if cfg!(windows) { "NUL" } else { "/dev/null" };
            let effective = sh_capture(
                "curl",
                &["-sSfL", "-o", null_dev, "-w", "%{url_effective}", &latest_url],
                None,
            )
            .unwrap_or_else(|e| {
                eprintln!("could not query the latest release ({latest_url}): {e}");
                process::exit(69);
            });
            tag_from_latest_url(&effective).unwrap_or_else(|| {
                eprintln!("no releases published in https://github.com/{repo}/releases");
                process::exit(69);
            })
        }
    };
    let current = env!("CARGO_PKG_VERSION");
    let target = tag.trim_start_matches('v');
    if target == current {
        println!("raylang {current} is already up to date");
        return;
    }
    if check {
        println!("raylang {current} installed; {target} available (run 'ray upgrade')");
        process::exit(1);
    }

    // El directorio de instalación: el del propio ejecutable (resolviendo symlinks).
    let exe = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .unwrap_or_else(|e| {
            eprintln!("could not locate the current executable: {e}");
            process::exit(70);
        });
    let Some(install_dir) = exe.parent().map(Path::to_path_buf) else {
        eprintln!("could not locate the installation directory of '{}'", exe.display());
        process::exit(70);
    };

    // Descargar y desempaquetar en un dir temporal propio.
    let tmp = std::env::temp_dir().join(format!("ray-upgrade-{}", process::id()));
    let _ = fs::remove_dir_all(&tmp);
    if let Err(e) = fs::create_dir_all(&tmp) {
        eprintln!("could not create '{}': {e}", tmp.display());
        process::exit(73);
    }
    // Limpieza del temporal pase lo que pase de aquí en adelante (el éxito sale por `return`).
    let cleanup = |code: i32| -> ! {
        let _ = fs::remove_dir_all(&tmp);
        process::exit(code);
    };
    let url = format!("https://github.com/{repo}/releases/download/{tag}/{asset}");
    eprintln!("downloading {url}");
    let archive = tmp.join(&asset);
    if let Err(e) = sh_capture("curl", &["-sSfL", "-o", &archive.to_string_lossy(), &url], None) {
        eprintln!("could not download the release ({url}): {e}");
        eprintln!("(does the tag '{tag}' exist? see https://github.com/{repo}/releases)");
        cleanup(69);
    }
    // `-xzf` para el tar.gz; el zip de Windows lo abre `tar -xf` (bsdtar detecta el formato).
    let untar = if asset.ends_with(".zip") { "-xf" } else { "-xzf" };
    if let Err(e) = sh_capture("tar", &[untar, &archive.to_string_lossy()], Some(&tmp)) {
        eprintln!("could not unpack '{asset}': {e}");
        cleanup(69);
    }
    let exe = std::env::consts::EXE_SUFFIX;
    let bins = [format!("ray{exe}"), format!("raylang{exe}")];

    // Verificar el binario ANTES de reemplazar nada: debe correr y reportar la versión pedida.
    match sh_capture(&tmp.join(&bins[0]).to_string_lossy(), &["version"], None) {
        Ok(v) if v.contains(target) => {}
        Ok(v) => {
            eprintln!(
                "the downloaded binary reports '{}' but the tag is '{tag}': not installing",
                v.trim()
            );
            cleanup(65);
        }
        Err(e) => {
            eprintln!("the downloaded binary does not run on this machine: {e}");
            cleanup(65);
        }
    }

    // Instalar por rename: copiar al directorio destino como `.<bin>.new` y renombrar encima
    // (mismo filesystem → atómico; reemplazar un binario en ejecución es válido en POSIX).
    for bin in &bins {
        let src = tmp.join(bin);
        if !src.is_file() {
            eprintln!("the release package does not contain '{bin}': not installing");
            cleanup(65);
        }
        let staged = install_dir.join(format!(".{bin}.new"));
        let dest = install_dir.join(bin);
        let result = fs::copy(&src, &staged).map_err(|e| e.to_string()).and_then(|_| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
            }
            #[cfg(windows)]
            {
                // El .exe que está corriendo (este mismo) no admite sobrescritura, pero sí
                // renombrado: se aparta a `.old` y se limpia después (o en el próximo upgrade).
                let old = install_dir.join(format!("{bin}.old"));
                let _ = fs::remove_file(&old);
                if dest.exists() {
                    fs::rename(&dest, &old).map_err(|e| e.to_string())?;
                }
            }
            fs::rename(&staged, &dest).map_err(|e| e.to_string())
        });
        if let Err(e) = result {
            let _ = fs::remove_file(&staged);
            eprintln!("could not install '{}': {e}", dest.display());
            eprintln!(
                "(no write permission? re-run the installer choosing a writable directory: \
                 RAYLANG_BIN_DIR=<dir> install.sh)"
            );
            cleanup(73);
        }
    }
    #[cfg(windows)]
    for bin in &bins {
        let _ = fs::remove_file(install_dir.join(format!("{bin}.old")));
    }
    let _ = fs::remove_dir_all(&tmp);
    println!("installed: raylang {current} → {target} ({})", install_dir.join(&bins[0]).display());
}

/// `ray run [--interp] [archivo] [args...]`: ejecuta el programa. Sin archivo usa
/// `src/main.ray` (convención de proyecto). Los args tras el archivo van a `args()`.
/// M240: `ray profile [file] [--json] [--out FILE] [--top N] [args...]` — corre el programa en la
/// VM con el perfilador por función y emite el informe al terminar (stderr, o `--out`). Solo VM.
fn cmd_profile(args: &[String]) {
    if args.iter().any(|a| a == "--interp") {
        eprintln!("ray profile runs on the VM only (drop --interp)");
        process::exit(64);
    }
    let (json, args) = take_flag_bool(args, "--json");
    let (out, args) = take_flag_value(&args, "--out");
    let (top, args) = take_flag_num(&args, "--top", "a number of rows (e.g. --top 20)");
    crate::vm::profile::enable(crate::vm::profile::Config { json, out, top: top.unwrap_or(0) as usize });
    cmd_run(&args)
}

/// Extrae `--flag VALUE` de cualquier posición; `(None, args)` si no está.
fn take_flag_value(args: &[String], flag: &str) -> (Option<String>, Vec<String>) {
    let mut out = Vec::with_capacity(args.len());
    let mut value = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == flag {
            value = it.next().cloned();
        } else {
            out.push(a.clone());
        }
    }
    (value, out)
}

fn cmd_run(args: &[String]) {
    // M38.4: `--deterministic` fuerza el scheduler M:1 reproducible (un hilo, orden FIFO), aunque el default
    // sea multicore. Útil para salida reproducible; inocuo con `--interp` (ya es secuencial).
    let (deterministic, args) = take_flag_bool(args, "--deterministic");
    if deterministic {
        crate::vm::set_deterministic(true);
    }
    // M231: devtools del webview — `--devtools`, o bajo `ray dev` (el supervisor exporta
    // RAY_DEV_RELOAD a su hijo `ray run`). Solo aquí, en la toolchain: un binario nativo lo decide
    // en el build y no mira el entorno.
    let (devtools, args) = take_flag_bool(&args, "--devtools");
    crate::builtins::set_ui_devtools(devtools || env::var_os("RAY_DEV_RELOAD").is_some());
    // M234: el puerto del hub de live-reload pasa al runtime desde AQUÍ (la toolchain): una app de
    // `std/ui` sin webserver recarga sus ventanas cuando `ray dev` lo emite.
    if let Some(port) = env::var("RAY_DEV_RELOAD").ok().and_then(|p| p.parse::<u16>().ok()) {
        crate::builtins::set_ui_dev_reload(port);
    }
    // M263: la URL del dev server del frontend (`[frontend]`) también viene del supervisor —
    // `ui.app_url`/`app://` resuelven contra ella; un binario nativo nunca la mira.
    if let Ok(url) = env::var("RAY_FRONTEND_URL")
        && !url.trim().is_empty()
    {
        crate::builtins::set_ui_frontend_url(url);
    }
    let (use_interp, rest) = take_interp(&args);
    let (fuel, rest) = take_flag_num(&rest, "--fuel", "a number of instructions (e.g. --fuel 1000000)");
    let (heap, rest) = take_flag_num(&rest, "--heap", "a number of objects (e.g. --heap 1000000)");
    // M188: `--` separa los argumentos del programa, como en cargo/npm/go. `ray run -- a b` corre la
    // entrada del proyecto con `a b`; `ray run prog.ray -- a b` también (antes `--` se tomaba por un
    // módulo: "could not read module '--'"). Solo se consume el PRIMER `--`; el resto llega tal cual.
    let (explicit, prog_args) = match rest.split_first() {
        Some((p, rest)) if p == "--" => (None, rest.to_vec()),
        Some((p, rest)) => {
            let rest = rest.strip_prefix(&["--".to_string()][..]).unwrap_or(rest);
            (Some(p.as_str()), rest.to_vec())
        }
        None => (None, Vec::new()),
    };
    let path = resolve_entry(explicit, false);
    run_file(&path, prog_args, use_interp, fuel, heap.map(|n| n as usize));
}

// ── `ray dev` (M92.1): modo desarrollo — watcher + reinicio con drenado ─────────────────────

/// `ray dev [archivo] [flags de run] [args...]`: corre el programa como `ray run` y lo REINICIA
/// ante cambios en los fuentes del proyecto (`.ray`, `.ray.html`, `ray.toml`). El watcher usa
/// EVENTOS DE KERNEL (la misma pieza de `fs.watch`, M115.4 — la justificación "polling: cero
/// deps" caducó cuando `notify` entró al árbol) con fallback a polling de mtimes (~200 ms) en
/// builds `--without watch` o no-unix; ver `DevWatcher`. Un `.ray.html` editado dispara
/// reinicio; el hijo lo compila en memoria al arrancar (M102: sin `.ray` generado en disco).
/// El reinicio manda **SIGTERM** (Windows: `CTRL_BREAK` al grupo del hijo, M172) — un servidor con
/// `serve_graceful` (M88.1b) drena sus conexiones antes de morir — y escala al kill duro a los 3 s. Un programa que termina solo (un CLI, un crash)
/// queda a la espera y se relanza al siguiente cambio.
fn cmd_dev(args: &[String]) {
    // M330 D2: `ray dev --device` no corre el programa aquí — lo manda a los dispositivos
    // enlazados (la librería de desarrollo en el teléfono) en cada cambio que compile.
    let (device, args) = take_flag_bool(args, "--device");
    if device {
        return cmd_dev_device(&args);
    }
    let args: &[String] = &args;
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("ray"));
    // La raíz vigilada: la del proyecto (manifiesto hacia arriba desde el cwd); sin manifiesto,
    // el directorio de la entrada explícita, o el cwd.
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = Manifest::find(&cwd)
        .and_then(|toml| toml.parent().map(Path::to_path_buf))
        .or_else(|| {
            args.iter()
                .find(|a| !a.starts_with("--"))
                .and_then(|a| Path::new(a).parent().map(Path::to_path_buf))
                .filter(|p| p.as_os_str().len() > 0)
        })
        .unwrap_or(cwd);
    // Socket-activation (M92.3): `--port N`/`--listen host:port` (o `[dev] listen` del ray.toml) → el
    // supervisor pre-abre y RETIENE ese socket; los hijos lo adoptan (fd heredado) en vez de re-bind, así
    // sobrevive a los reinicios (cero conexiones rechazadas). `--port`/`--listen` NO se reenvían al hijo.
    let (cli_listen, fwd_args) = take_listen(args);
    let listen_addr = cli_listen.or_else(|| load_manifest().and_then(|m| m.dev_listen));
    // Retiene el socket durante toda la sesión (vive hasta que `ray dev` muere). Unix (fd
    // heredado) y Windows (handle heredable, M172); ver `dev_host::pass_listener`.
    let dev_sock = listen_addr.as_ref().and_then(|addr| {
        if !crate::dev_host::supports_socket_activation() {
            eprintln!("[dev] --port/--listen (socket-activation) is not supported on this platform; ignoring");
            return None;
        }
        match std::net::TcpListener::bind(addr) {
            Ok(l) => {
                eprintln!("[dev] holding {addr} across restarts (socket-activation)");
                Some(l)
            }
            Err(e) => {
                eprintln!("[dev] could not pre-open {addr}: {e}; restarts will re-bind normally");
                None
            }
        }
    });
    // El socket vive mientras `dev_sock` no se dropee: toda la sesión.
    let listen_pair = dev_sock.as_ref().zip(listen_addr.as_deref());

    // M263: el dev server del frontend (`[frontend] dev`, Vite y compañía) arranca UNA vez por
    // sesión y sobrevive a los reinicios del programa (su HMR mantiene la página viva; el
    // programa es lo único que se relanza). Su URL viaja al hijo en `RAY_FRONTEND_URL`.
    let mut frontend = start_frontend_dev(&root);
    let frontend_url = frontend.as_ref().map(|f| f.url.clone());

    // Live-reload del navegador (M92.4): el hub SSE emite `reload` en cada reinicio; el webserver,
    // viendo `RAY_DEV_RELOAD`, inyecta el snippet en las respuestas HTML. Arranca SIEMPRE: detectar
    // "es una app web" no es asunto del supervisor — la inyección ya vive en el webserver (solo dispara
    // al servir text/html; un programa CLI nunca inyecta nada y el hub ocioso cuesta un hilo). Sin
    // `--port` no hay socket retenido, así que el snippet reintenta hasta que el hijo re-binde.
    let reload = start_reload_hub();
    let reload_port = reload.as_ref().map(|(_, p)| *p);
    if let Some(p) = reload_port {
        // La coletilla importa: para una app de consola el hub es INERTE (solo el webserver
        // inyecta el snippet, y solo al servir HTML) — sin ella la línea confunde en una TUI.
        eprintln!("[dev] web live-reload on http://127.0.0.1:{p} (pages served by net/webserver and std/ui windows)");
    }

    // La entrada que el hijo usará (para el check-before-restart): se despojan los flags de `run`
    // (mismos que `cmd_run`), y el primer resto es el archivo explícito (o `None` → default del proyecto).
    let entry = dev_entry(&fwd_args);
    // M147: los dirs de `[native] embed` también se vigilan — un cambio ahí no reinicia (la
    // lectura de std/embed es en vivo): solo se recarga el navegador vía el hub. M263: el
    // `[frontend] dist` es un asset más (bajo `ray dev` la página vive en el dev server, pero
    // un `ray run` de comprobación lo sirve desde ahí).
    let embed_dirs: Vec<PathBuf> = Manifest::load(&root)
        .ok()
        .flatten()
        .map(|m| embed_dirs_of(&m).into_iter().map(PathBuf::from).collect())
        .unwrap_or_default();
    let watching_embed = !embed_dirs.is_empty();
    let _ = DEV_EMBED_DIRS.set(embed_dirs);
    if watching_embed {
        eprintln!(
            "[dev] watching {} (.ray, .ray.html, ray.toml + embedded assets); Ctrl-C to exit",
            root.display()
        );
    } else {
        eprintln!("[dev] watching {} (.ray, .ray.html, ray.toml); Ctrl-C to exit", root.display());
    }
    install_cleanup_on_death();

    let mut snapshot = scan_sources(&root);
    let mut hashes = content_hashes(&snapshot);
    let mut watcher = DevWatcher::new(&root);
    // Huella del termios de stdin ANTES del primer hijo. Una app INTERACTIVA (una TUI) entra a
    // modo crudo y la huella cambia; muestrearla mientras el hijo corre distingue "el usuario
    // cerró la app con su propia tecla" (→ `ray dev` sale con ella, cero teclas extra) de "un
    // script terminó" (→ esperar cambios y re-correr, el contrato del modo watch).
    let baseline_tty = crate::builtins::term_attrs_fingerprint();
    let mut child = spawn_dev_child(&exe, &fwd_args, listen_pair, reload_port, frontend_url.as_deref());
    let mut running = true;
    // ¿El hijo en curso cambió el terminal alguna vez? (reset en cada relanzamiento)
    let mut interactive_child = false;
    // ¿El supervisor tiene stdin en modo crudo, escuchando la tecla de salir? Solo sin hijo vivo.
    let mut keys_armed = false;
    loop {
        // Vigila hasta el próximo cambio; si el programa termina solo, sigue vigilando sin él.
        let change = loop {
            if let Some((_, label)) = watcher.wait_change(&root, &mut snapshot) {
                break label;
            }
            if running {
                // Mientras el hijo corre: ¿tocó el terminal? (una TUI entra a crudo). El
                // muestreo cada ~200 ms es un tcgetattr — gratis.
                if !interactive_child
                    && let (Some(base), Some(now)) =
                        (baseline_tty.as_ref(), crate::builtins::term_attrs_fingerprint())
                    && now != *base
                {
                    interactive_child = true;
                }
                if let Ok(Some(status)) = child.try_wait() {
                    running = false;
                    // Una app INTERACTIVA que salió limpia la cerró el usuario con su propia
                    // tecla: `ray dev` sale con ella — pedir OTRA tecla para salir del
                    // supervisor es fricción sin sentido. Si crasheó (status != 0), sí se
                    // espera: el usuario va a editar el fix y quiere el relanzamiento.
                    // El `\r` inicial de estos mensajes importa: una TUI deja el cursor en
                    // cualquier columna al salir — sin él, la línea aparece "tabulada".
                    let windowed = reload
                        .as_ref()
                        .is_some_and(|(h, _)| h.ui_child.load(std::sync::atomic::Ordering::SeqCst));
                    if (interactive_child || windowed) && status.success() {
                        if windowed {
                            eprintln!("\r[dev] the window closed; bye");
                        } else {
                            eprintln!("\r[dev] the program exited; bye");
                        }
                        dev_exit(&mut frontend, 0);
                    }
                    // Tecla-única para el resto (un script en bucle de edición): el terminal es
                    // del supervisor y entra a CRUDO — una sola `q` sale, sin Enter. El hint va
                    // ANTES del raw_on (en crudo, `\n` baja sin retornar carro y la línea
                    // siguiente hereda la columna).
                    let tty = std::io::IsTerminal::is_terminal(&std::io::stdin());
                    if tty {
                        eprintln!("\r[dev] the program finished ({status}); waiting for changes… (press q to exit)");
                    } else {
                        eprintln!("\r[dev] the program finished ({status}); waiting for changes… (q⏎ or Ctrl-C exits)");
                    }
                    keys_armed = tty && crate::builtins::term_raw_on().is_ok();
                }
            }
            if keys_armed && dev_raw_key_quit() {
                let _ = crate::builtins::term_raw_off();
                eprintln!("\r[dev] bye");
                dev_exit(&mut frontend, 0);
            }
            if !running && !keys_armed && dev_stdin_quit() {
                eprintln!("[dev] bye");
                dev_exit(&mut frontend, 0);
            }
            // El dev server del frontend murió solo (crash, `q` de Vite, puerto ocupado): sin él
            // la ventana no tiene página — se avisa y se sigue sin frontend (la próxima vez que
            // el programa arranque, `app://` caerá al build embebido).
            if let Some(f) = frontend.as_mut()
                && let Ok(Some(status)) = f.child.try_wait()
            {
                eprintln!("\r[dev] the frontend dev server exited ({status}); restart `ray dev` to relaunch it");
                frontend = None;
            }
        };
        // Hubo cambio: el terminal vuelve a modo normal ANTES de imprimir nada más o relanzar
        // (el hijo debe heredar un terminal sano; en crudo los mensajes se escalonan).
        if keys_armed {
            let _ = crate::builtins::term_raw_off();
            keys_armed = false;
        }
        // Debounce: coalesce una ráfaga (un guardado + el formateador del editor = varios eventos)
        // esperando a que los fuentes se estabilicen antes de actuar → un solo reinicio.
        watcher.debounce(&root, &mut snapshot);
        // Confirmación por contenido: un mtime tocado con los MISMOS bytes (guardado sin editar,
        // formateador idempotente, `touch`) no reinicia ni recarga nada.
        let current_hashes = content_hashes(&snapshot);
        if current_hashes == hashes {
            eprintln!("[dev] change in {change}: contents unchanged — ignoring");
            continue;
        }
        // M147: ¿el cambio es SOLO de assets embebidos? Reiniciar sería inútil (std/embed lee
        // en vivo) — basta recargar el navegador. Se decide sobre el DIFF real de hashes (una
        // ráfaga que mezcle un .ray y un asset debe reiniciar, y el reinicio ya recarga).
        let assets_only = {
            let touched = current_hashes
                .iter()
                .filter(|(p, h)| hashes.get(*p) != Some(h))
                .map(|(p, _)| p)
                .chain(hashes.keys().filter(|p| !current_hashes.contains_key(*p)));
            let mut any = false;
            let mut all_assets = true;
            for p in touched {
                any = true;
                if !is_embed_asset(&root, p) {
                    all_assets = false;
                }
            }
            any && all_assets
        };
        hashes = current_hashes;
        if assets_only {
            eprintln!("[dev] change in {change}: embedded asset — reloading the browser (no restart)");
            if running
                && let Some((hub, _)) = &reload
            {
                hub.broadcast();
            }
            continue;
        }
        // Check-before-restart: compila primero (ms). Si NO compila, mantén el programa en marcha e
        // imprime el diagnóstico — no mates un servidor que funciona por un error a medio escribir.
        if let Err(diag) = dev_check_compiles(&exe, &entry) {
            eprintln!("[dev] change in {change}: does not compile — keeping the running program:");
            eprint!("{diag}");
            continue;
        }
        // Verde → reinicia (drena el viejo, relanza fresco).
        eprintln!("[dev] change in {change}: restarting…");
        if running {
            terminate_gracefully(&mut child);
            // Cinturón: si el hijo murió dejando el terminal cambiado (TUI en crudo matada
            // por SIGKILL, crash), reponer la baseline ANTES de relanzar — el hijo nuevo
            // guardaría el termios envenenado como su "original" y lo perpetuaría.
            if let (Some(base), Some(now)) =
                (baseline_tty.as_ref(), crate::builtins::term_attrs_fingerprint())
                && now != *base
            {
                let _ = crate::builtins::term_attrs_restore(base);
            }
        }
        // Arma la recarga ANTES de relanzar: el hub la emitirá cuando el hijo avise `/ready` (el
        // webserver, al bindear) → el navegador recarga justo cuando el servidor nuevo ya escucha,
        // sin un fetch de sondeo que falle mientras re-binde.
        if let Some((hub, _)) = &reload {
            hub.arm();
        }
        if let Some((hub, _)) = &reload {
            hub.ui_child.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        child = spawn_dev_child(&exe, &fwd_args, listen_pair, reload_port, frontend_url.as_deref());
        running = true;
        interactive_child = false;
    }
}

// ── M263: el frontend con bundler externo (`[frontend]` del ray.toml; IDEAS §91) ─────────────

/// El dev server del frontend lanzado por `ray dev`: el proceso (líder de su grupo) y la URL
/// que sirve (ya comprobada: responde al TCP).
struct FrontendDev {
    child: process::Child,
    url: String,
}

/// El pid del dev server del frontend, para la limpieza por señal (`register_group_child`).
static DEV_FRONTEND: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Un `Command` que corre `cmdline` por el shell del sistema (`sh -c` / `cmd /C`) en `cwd`, con
/// la consola heredada: el usuario ve la salida de Vite tal cual.
fn shell_command(cmdline: &str, cwd: &Path) -> process::Command {
    let mut cmd = if cfg!(windows) {
        let mut c = process::Command::new("cmd");
        c.arg("/C").arg(cmdline);
        c
    } else {
        let mut c = process::Command::new("sh");
        c.arg("-c").arg(cmdline);
        c
    };
    cmd.current_dir(cwd);
    cmd
}

/// Lanza `[frontend] dev` (si el manifiesto lo declara) y espera a que su URL acepte
/// conexiones (≤ 60 s). `None` sin sección o sin `dev`. Un comando que muere antes de servir
/// es fatal (73): sin página no hay app que desarrollar. La URL no se sondea con HTTP: basta
/// el `connect` — Vite y compañía escuchan solo cuando ya sirven.
fn start_frontend_dev(root: &Path) -> Option<FrontendDev> {
    let manifest = Manifest::load(root).ok().flatten()?;
    let frontend = manifest.frontend?;
    let dev = frontend.dev?;
    let url = frontend.url.clone();
    let addrs = url_socket_addrs(&url);
    if addrs.is_empty() {
        eprintln!("[dev] [frontend] url is not an http://host:port URL (or the host does not resolve): '{url}'");
        process::exit(64);
    }
    // Si el puerto YA acepta conexiones, otro proceso lo tiene (otro Vite, una sesión anterior):
    // lanzar el nuestro fallaría con `--strictPort` y el sondeo daría "listo" con la página
    // ajena. Mejor decirlo antes de lanzar nada.
    if port_accepts(&addrs) {
        let port = addrs[0].port();
        let who = if cfg!(windows) { format!("netstat -ano | findstr :{port}") } else { format!("lsof -nP -iTCP:{port} -sTCP:LISTEN") };
        eprintln!(
            "[dev] {url} is already in use by another process before launching the frontend \
             (`{who}` shows it); stop it, or change the port in [frontend] dev/url of ray.toml"
        );
        process::exit(73);
    }
    eprintln!("[dev] frontend: {dev}  (waiting for {url})");
    let mut cmd = shell_command(&dev, root);
    crate::dev_host::prepare_group(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[dev] could not launch the frontend dev server ({dev}): {e}");
            process::exit(70);
        }
    };
    crate::dev_host::adopt(&child);
    DEV_FRONTEND.store(child.id() as i32, std::sync::atomic::Ordering::SeqCst);
    crate::dev_host::register_group_child(&DEV_FRONTEND);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if port_accepts(&addrs) {
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            eprintln!("[dev] the frontend dev server exited before serving {url} ({status})");
            process::exit(73);
        }
        if std::time::Instant::now() > deadline {
            eprintln!("[dev] the frontend dev server did not answer at {url} within 60 s; check [frontend] url in ray.toml");
            let mut fd = FrontendDev { child, url };
            stop_frontend_dev(&mut Some(&mut fd));
            process::exit(73);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    eprintln!("[dev] frontend ready at {url} — app:// URLs point there (hot reload by the bundler)");
    Some(FrontendDev { child, url })
}

/// Las direcciones `host:port` de una URL `http://host[:port][/...]` (puerto 80 si falta) — todas
/// las que resuelve el host (`localhost` suele ser `127.0.0.1` Y `::1`, y Vite escucha en una u
/// otra según la máquina). Vacío si no es una URL http o el host no resuelve.
fn url_socket_addrs(url: &str) -> Vec<std::net::SocketAddr> {
    use std::net::ToSocketAddrs;
    let Some(rest) = url.strip_prefix("http://") else { return Vec::new() };
    let Some(authority) = rest.split(['/', '?', '#']).next() else { return Vec::new() };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => match p.parse::<u16>() {
            Ok(p) => (h, p),
            Err(_) => return Vec::new(),
        },
        None => (authority, 80),
    };
    let host = host.trim_matches(['[', ']']);
    (host, port).to_socket_addrs().map(|it| it.collect()).unwrap_or_default()
}

/// ¿Alguna de `addrs` acepta una conexión TCP ahora mismo?
fn port_accepts(addrs: &[std::net::SocketAddr]) -> bool {
    addrs.iter().any(|a| std::net::TcpStream::connect_timeout(a, std::time::Duration::from_millis(300)).is_ok())
}

/// Termina el dev server del frontend (todo su árbol) si está en marcha.
fn stop_frontend_dev(frontend: &mut Option<&mut FrontendDev>) {
    if let Some(f) = frontend.take() {
        DEV_FRONTEND.store(0, std::sync::atomic::Ordering::SeqCst);
        crate::dev_host::terminate_group(&mut f.child);
    }
}

/// Sale de `ray dev` con `code` deteniendo antes el dev server del frontend: `process::exit` no
/// corre destructores, así que la parada es explícita en cada salida.
fn dev_exit(frontend: &mut Option<FrontendDev>, code: i32) -> ! {
    stop_frontend_dev(&mut frontend.as_mut());
    process::exit(code)
}

/// Los directorios embebidos del proyecto: `[native] embed` más el `[frontend] dist` (M263),
/// sin duplicados. Lo consultan `ray run`/`ray dev` (std/embed en vivo) y el nativo/bundle.
pub(crate) fn embed_dirs_of(m: &Manifest) -> Vec<String> {
    let mut dirs = m.native_embed.clone();
    if let Some(dist) = m.frontend.as_ref().and_then(|f| f.dist.clone())
        && !dirs.contains(&dist)
    {
        dirs.push(dist);
    }
    dirs
}

/// Corre `[frontend] build` (si el manifiesto de `entry` lo declara) antes de un build nativo o
/// un bundle: el `dist` que se embebe debe ser el actual. Un build que falla aborta (70).
fn run_frontend_build(entry: &str) {
    let entry_dir = match Path::new(entry).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let entry_dir = entry_dir.canonicalize().unwrap_or(entry_dir);
    let Some(m) = Manifest::load(&entry_dir).ok().flatten() else { return };
    let Some(build) = m.frontend.as_ref().and_then(|f| f.build.clone()) else { return };
    eprintln!("[frontend] {build}");
    match shell_command(&build, &m.root).status() {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("[frontend] the build failed ({s}); nothing was built");
            process::exit(70);
        }
        Err(e) => {
            eprintln!("[frontend] could not run the build ({build}): {e}");
            process::exit(70);
        }
    }
}

/// El archivo de entrada que `ray dev` pasará al hijo (para el check-before-restart), despojando los
/// mismos flags que `ray run` consume; `None` = el default del proyecto (`src/main.ray`).
/// M330 D2: `ray dev --device` — el anfitrión del enlace de desarrollo (`src/devlink.rs`).
/// Vigila el proyecto como `ray dev`, pero en vez de relanzar un hijo comprueba que compila y
/// publica el snapshot del fuente a los dispositivos conectados; sus estados llegan a esta
/// terminal. La URL impresa es lo que el dispositivo necesita (`ray dev-client <url> <dir>` en
/// escritorio; el shell de desarrollo en el teléfono, D3).
fn cmd_dev_device(args: &[String]) {
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("ray"));
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = Manifest::find(&cwd)
        .and_then(|toml| toml.parent().map(Path::to_path_buf))
        .or_else(|| {
            args.iter()
                .find(|a| !a.starts_with("--"))
                .and_then(|a| Path::new(a).parent().map(Path::to_path_buf))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or(cwd);
    let entry = dev_entry(args);
    let embed_dirs: Vec<PathBuf> = Manifest::load(&root)
        .ok()
        .flatten()
        .map(|m| embed_dirs_of(&m).into_iter().map(PathBuf::from).collect())
        .unwrap_or_default();
    let _ = DEV_EMBED_DIRS.set(embed_dirs);
    // D3: puerto y token se recuerdan por proyecto (`.ray-dev`, oculto y fuera del snapshot):
    // el teléfono se empareja una vez. D5: el esquema del enlace es el id del shell de desarrollo
    // (`<app id>.dev`, la misma regla que `ray bundle --dev`) — el QR abre exactamente esa app.
    let scheme = format!("{}.dev", dev_app_id(&root));
    let paired_before = root.join(".ray-dev").is_file();
    let host = match crate::devlink::Host::start_with_state(Some(&root.join(".ray-dev")), &scheme) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[dev] {e}");
            process::exit(70);
        }
    };
    // M394 (rayplay 1.27.49): la primera vez que nace `.ray-dev` en un proyecto cuyo `.gitignore` no lo
    // excluye (uno anterior a `ray new` con esa línea), se avisa UNA vez, como con `node_modules/`.
    if !paired_before && !gitignore_excludes(&root, ".ray-dev") {
        eprintln!("note: the device link (port + token) lives in .ray-dev; add `.ray-dev` to .gitignore");
    }
    // En una terminal: la pancarta con el logo, los tres pasos y el QR (M343). En una tubería (los
    // tests leen `device link:` de ahí) la forma plana de siempre.
    let tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
    match crate::devlink::qr_text(&host.url).filter(|_| tty) {
        Some(qr) => {
            let color = env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
            let app = dev_app_name(&root);
            eprint!("{}", dev_device_banner(&app, &host.url, &host.generic_url(), &root.display().to_string(), paired_before, &qr, color));
        }
        None => {
            eprintln!("[dev] device link: {}", host.url);
            eprintln!("[dev] on this machine: ray dev-client {} <dir>", host.generic_url());
            eprintln!("[dev] watching {} (.ray, .ray.html, ray.toml, .ray-deps + embedded assets); Ctrl-C to exit", root.display());
        }
    }
    let publish = |host: &crate::devlink::Host, what: &str| {
        if let Err(diag) = dev_check_compiles(&exe, &entry) {
            eprintln!("[dev] {}", crate::devlink::paint("33", &format!("{what}: does not compile — devices keep the previous program:")));
            eprint!("{diag}");
            return;
        }
        match crate::devlink::collect_snapshot(&root) {
            Ok(files) => {
                let bytes: usize = files.iter().map(|(_, d)| d.len()).sum();
                let (n, sent) = host.publish(&files);
                eprintln!("[dev] {what}: snapshot of {} files ({} KB) — {sent} file(s) sent to {n} device(s)", files.len(), bytes / 1024);
            }
            Err(e) => eprintln!("[dev] {what}: {e}"),
        }
    };
    publish(&host, "start");
    let mut snapshot = scan_sources(&root);
    let mut hashes = content_hashes(&snapshot);
    let mut watcher = DevWatcher::new(&root);
    loop {
        let change = loop {
            if let Some((_, label)) = watcher.wait_change(&root, &mut snapshot) {
                break label;
            }
            if dev_stdin_quit() {
                eprintln!("[dev] bye");
                process::exit(0);
            }
        };
        watcher.debounce(&root, &mut snapshot);
        let current_hashes = content_hashes(&snapshot);
        if current_hashes == hashes {
            eprintln!("[dev] change in {change}: contents unchanged — ignoring");
            continue;
        }
        hashes = current_hashes;
        publish(&host, &format!("change in {change}"));
    }
}

/// ray-sublime #454: `[app] display_name` del manifiesto, si lo declara. Da nombre a la carpeta
/// `.app` en macOS, así que no puede llevar separadores de ruta. La comparten `ray bundle` y
/// `ray release`, que busca el bundle por ese nombre.
fn declared_display_name(m: &Manifest) -> Option<String> {
    let d = m.app_display_name.as_ref().map(|d| d.trim().to_string()).filter(|d| !d.is_empty())?;
    if d.contains('/') || d.contains('\\') || d == "." || d == ".." {
        eprintln!("[app] display_name '{d}' cannot contain a path separator: it names the .app folder on macOS");
        process::exit(64);
    }
    Some(d)
}

/// M330 D5: el id de la app del proyecto en `root` — `[app] id` del ray.toml, o el derivado del
/// nombre de la app/paquete con la misma regla que `ray bundle` (`org.raylang.<slug>`).
/// El nombre con el que el usuario conoce la app: `[app] name` del manifiesto, si no el nombre
/// del proyecto, si no el de la carpeta.
fn dev_app_name(root: &Path) -> String {
    let manifest = Manifest::load(root).ok().flatten();
    manifest
        .as_ref()
        .and_then(|m| m.app_name.clone().or_else(|| Some(m.name.clone())))
        .unwrap_or_else(|| root.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "app".to_string()))
}

/// M343: la pancarta de `ray dev --device` en una terminal: la manta de raylang, el nombre de la
/// app, los tres pasos (instalar una vez, emparejar una vez por proyecto con el QR, guardar) y el
/// pie con el enlace de respaldo. `color` = códigos ANSI (azul para el logo y los números, atenuado
/// para las aclaraciones); sin él, el mismo texto limpio. Pura, para su test.
pub(crate) fn dev_device_banner(app: &str, url: &str, generic_url: &str, root: &str, paired_before: bool, qr: &str, color: bool) -> String {
    let (b, bb, w, d, r) = if color { ("\x1b[34m", "\x1b[1;34m", "\x1b[1m", "\x1b[2m", "\x1b[0m") } else { ("", "", "", "", "") };
    let logo = [
        "          \\  /",
        "     _.--'`()`'--._",
        "   <'              '>",
        "     `-.._      _..-'",
        "          `-..-'",
        "            |",
    ];
    let mut out = String::new();
    out.push('\n');
    for (i, line) in logo.iter().enumerate() {
        let tail = match i {
            1 => format!("        {bb}raylang dev{r} {d}·{r} {w}{app}{r}"),
            2 => format!("      {d}live reload on your phone{r}"),
            _ => String::new(),
        };
        out.push_str(&format!("{b}{line}{r}{tail}\n"));
    }
    out.push('\n');
    out.push_str(&format!("  {bb}1{r}  {w}Install the development app{r}  {d}(once){r}\n"));
    out.push_str(&format!("     ray bundle --ios --dev          {d}# or: ray bundle --android --dev{r}\n\n"));
    if paired_before {
        out.push_str(&format!("  {bb}2{r}  {w}Already paired{r}  {d}(the link is saved in .ray-dev){r}\n"));
        out.push_str(&format!("     Just open {app}-dev on the phone. To pair another phone, scan this code with its camera:\n\n"));
    } else {
        out.push_str(&format!("  {bb}2{r}  {w}Pair the phone{r}  {d}(once per project){r}\n"));
        out.push_str("     Open the camera, point it at the code and tap the link.\n");
        out.push_str(&format!("     {d}{app}-dev opens already paired.{r}\n\n"));
    }
    for line in qr.lines() {
        out.push_str(&format!("     {line}\n"));
    }
    out.push('\n');
    out.push_str(&format!("     {d}Can't scan? Open {app}-dev and paste this link:{r}\n"));
    out.push_str(&format!("     {url}\n\n"));
    out.push_str(&format!("  {bb}3{r}  {w}Save a file{r}  {d}— the phone reloads in about a second{r}\n"));
    out.push_str(&format!("     {d}Watching{r} {root} {d}(.ray, .ray.html, ray.toml, .ray-deps, embedded assets) · Ctrl-C to stop{r}\n\n"));
    out.push_str(&format!("  {d}Desktop stand-in: ray dev-client {generic_url} <dir>{r}\n"));
    out.push_str(&format!("  {d}{}{r}\n", "─".repeat(76)));
    out
}

fn dev_app_id(root: &Path) -> String {
    let manifest = Manifest::load(root).ok().flatten();
    if let Some(id) = manifest.as_ref().and_then(|m| m.app_id.clone()) {
        return id;
    }
    let name = manifest
        .as_ref()
        .and_then(|m| m.app_name.clone().or_else(|| Some(m.name.clone())))
        .unwrap_or_else(|| root.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "app".to_string()));
    let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    format!("org.raylang.{}", slug.trim_matches('-'))
}

/// M330 D2: `ray dev-client <ray-dev://…> <dir>` — el lado dispositivo del enlace, en
/// escritorio: lo mismo que hace la librería de desarrollo en el teléfono. Con
/// `RAY_UI_BACKEND=headless` vale para CI.
fn cmd_dev_client(args: &[String]) {
    let [url, dir, ..] = args else {
        eprintln!("usage: ray dev-client <ray-dev://host:port/token> <dir>");
        process::exit(64);
    };
    let name = std::env::var("RAY_DEV_DEVICE_NAME").unwrap_or_else(|_| "desktop".to_string());
    if let Err(e) = crate::devlink::run_device(url, Path::new(dir), &name) {
        eprintln!("[dev-client] {e}");
        process::exit(70);
    }
}

fn dev_entry(args: &[String]) -> Option<String> {
    let (_det, a) = take_flag_bool(args, "--deterministic");
    let (_devtools, a) = take_flag_bool(&a, "--devtools");
    let (_interp, a) = take_interp(&a);
    let (_fuel, a) = take_flag_num(&a, "--fuel", "");
    let (_heap, a) = take_flag_num(&a, "--heap", "");
    a.first().cloned()
}

/// Lanza el programa como `ray run <args...>` (mismo binario): hereda la resolución de entrada, la
/// regeneración de templates y los flags. Registra el pid en `DEV_CHILD` para la limpieza por señal.
/// Si `listen` está (socket-activation M92.3): el socket retenido del supervisor se pasa al hijo
/// (`dev_host::pass_listener`: fd 3 en unix, handle heredable en Windows) con
/// `RAY_LISTEN_FD`/`RAY_LISTEN_ADDR` → el hijo lo ADOPTA en `tcp_listen`.
fn spawn_dev_child(
    exe: &Path,
    args: &[String],
    listen: Option<(&std::net::TcpListener, &str)>,
    reload_port: Option<u16>,
    frontend_url: Option<&str>,
) -> process::Child {
    let mut cmd = process::Command::new(exe);
    cmd.arg("run").args(args);
    // M92.4: el hijo aprende el puerto del hub de live-reload; el webserver inyecta el snippet SSE.
    if let Some(p) = reload_port {
        cmd.env("RAY_DEV_RELOAD", p.to_string());
    }
    // M263: y la URL del dev server del frontend (`ui.app_url`/`app://` resuelven ahí).
    if let Some(u) = frontend_url {
        cmd.env("RAY_FRONTEND_URL", u);
    }
    if let Some((listener, addr)) = listen {
        crate::dev_host::pass_listener(&mut cmd, listener, addr);
    }
    spawn_supervised(cmd, "[dev] could not launch the program")
}

/// Separa el socket a retener entre reinicios (M92.3) de los args a reenviar: `--listen host:port` o
/// `--port N` (→ `127.0.0.1:N`). Devuelve `(addr, resto_de_args)`. Sin el flag, `(None, args)`.
fn take_listen(args: &[String]) -> (Option<String>, Vec<String>) {
    let mut listen = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--listen" => listen = it.next().cloned(),
            "--port" => listen = it.next().map(|p| format!("127.0.0.1:{p}")),
            _ => rest.push(a.clone()),
        }
    }
    (listen, rest)
}

/// M92.4 — hub de **live-reload del navegador**: un servidor SSE mínimo en un puerto lateral del
/// supervisor. Los navegadores conectan un `EventSource` (el webserver inyecta el snippet bajo dev) y el
/// supervisor les emite un evento `reload` en cada reinicio → la página se refresca sola. Cliente externo,
/// cero cambios en la VM; se apoya en que el webserver ya habla SSE.
struct ReloadHub {
    clients: std::sync::Mutex<Vec<std::net::TcpStream>>,
    /// Recarga ARMADA a la espera del `/ready` del hijo (el webserver avisa al bindear). Emitir al
    /// armar competiría con el re-bind del hijo → el navegador vería "connection refused"; retenerla
    /// hasta el aviso hace que la recarga llegue justo cuando el servidor ya escucha.
    pending: std::sync::atomic::AtomicBool,
    /// M147b: el hijo en curso abrió una VENTANA (`GET /ui` de ray_runtime::ui) — al salir
    /// limpio, el usuario cerró la app y `ray dev` sale con ella (el contrato TUI de M139).
    /// Se resetea en cada relanzamiento.
    ui_child: std::sync::atomic::AtomicBool,
}

impl ReloadHub {
    /// Emite `data: reload` a cada navegador conectado; descarta los que ya cerraron.
    fn broadcast(&self) {
        use std::io::Write;
        let mut clients = self.clients.lock().unwrap();
        clients.retain_mut(|c| c.write_all(b"data: reload\n\n").and_then(|_| c.flush()).is_ok());
    }

    /// Arma la recarga del próximo reinicio: se emitirá al recibir el `/ready` del hijo. Fallback: si
    /// en 2 s nadie avisa (la app no usa `net/webserver`, o murió al arrancar), se emite igualmente —
    /// mejor una recarga que puede fallar que un navegador congelado en la versión vieja.
    fn arm(self: &std::sync::Arc<Self>) {
        use std::sync::atomic::Ordering;
        self.pending.store(true, Ordering::SeqCst);
        let hub = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if hub.pending.swap(false, Ordering::SeqCst) {
                hub.broadcast();
            }
        });
    }
}

/// Arranca el hub SSE en un puerto libre (hilo de fondo que acepta navegadores y los registra tras
/// enviarles las cabeceras SSE). Devuelve `(hub, puerto)`, o `None` si no se pudo abrir el socket.
fn start_reload_hub() -> Option<(std::sync::Arc<ReloadHub>, u16)> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let hub = std::sync::Arc::new(ReloadHub {
        clients: std::sync::Mutex::new(Vec::new()),
        pending: std::sync::atomic::AtomicBool::new(false),
        ui_child: std::sync::atomic::AtomicBool::new(false),
    });
    let hub_bg = hub.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let _ = s.set_nodelay(true);
            // Lee la petición: `GET /ready` es el aviso del hijo (ya escucha → suelta la recarga
            // armada); cualquier otra cosa es un `EventSource` de un navegador.
            let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).unwrap_or(0);
            let _ = s.set_read_timeout(None);
            if buf[..n].starts_with(b"GET /ready") {
                use std::sync::atomic::Ordering;
                if hub_bg.pending.swap(false, Ordering::SeqCst) {
                    hub_bg.broadcast();
                }
                let _ = s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
                continue;
            }
            // M147b: el aviso "soy una app con ventana" de ray_runtime::ui (una vez por hijo).
            if buf[..n].starts_with(b"GET /ui") {
                hub_bg.ui_child.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
                continue;
            }
            // Cabeceras SSE + un comentario inicial para establecer el stream (CORS abierto: dev local).
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nAccess-Control-Allow-Origin: *\r\n\r\n: connected\n\n";
            if s.write_all(head.as_bytes()).and_then(|_| s.flush()).is_ok() {
                hub_bg.clients.lock().unwrap().push(s);
            }
        }
    });
    Some((hub, port))
}

/// Corre `ray build <entry>` (chequea + compila, sin ejecutar) como el gate del reinicio: `Ok(())` si
/// compila, `Err(diagnóstico)` con el stderr renderizado si no. Reusa exactamente la salida de `ray build`.
fn dev_check_compiles(exe: &Path, entry: &Option<String>) -> Result<(), String> {
    let mut cmd = process::Command::new(exe);
    cmd.arg("build");
    if let Some(e) = entry {
        cmd.arg(e);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).into_owned()),
        Err(e) => Err(format!("could not run the compile check: {e}\n")),
    }
}

/// Debounce: espera a que los fuentes se estabilicen (~120 ms sin cambios) antes de continuar, para
/// coalescer una ráfaga de eventos (guardado + formateador) en una sola acción. Actualiza `snapshot`.
/// La fuente de "hubo un cambio" de `ray dev`. La vía preferida son los EVENTOS DE KERNEL —
/// la misma pieza que `fs.watch` (M115.4: `notify`, FSEvents/inotify): latencia de decenas de
/// ms tras el guardado y cero coste en reposo (el polling re-stat-eaba el árbol entero 5 veces
/// por segundo). El polling de mtimes queda como respaldo: builds `--without watch`, no-unix,
/// o un árbol donde el watcher no consiga abrirse. Ambas vías alimentan el MISMO bucle: el
/// debounce y la confirmación por hash de contenido siguen aguas abajo, idénticos.
enum DevWatcher {
    #[cfg(all(feature = "watch", any(unix, windows)))]
    Events {
        watcher: ray_runtime::watch::FsWatcher,
        /// Raíz canonicalizada: los eventos llegan con la ruta real del filesystem (p. ej.
        /// `/private/tmp/...` en macOS) y hay que compararlos contra lo mismo.
        canon_root: PathBuf,
    },
    Polling,
}

impl DevWatcher {
    fn new(root: &Path) -> Self {
        #[cfg(all(feature = "watch", any(unix, windows)))]
        {
            let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            // M181 (Windows): `canonicalize` da `\\?\C:\…` (y la forma LARGA de un `TEMP` en 8.3,
            // `RUNNER~1` en el runner de CI); notify entrega rutas llanas bajo la ruta que se le
            // dio. Se vigila la raíz ya canónica y sin prefijo: así los eventos y `canon_root`
            // hablan la misma forma y `is_watched_source` los reconoce.
            let canon_root = match canon_root.to_string_lossy().strip_prefix(r"\\?\") {
                Some(plain) => PathBuf::from(plain),
                None => canon_root,
            };
            match ray_runtime::watch::watch(&canon_root.display().to_string()) {
                Ok(watcher) => {
                    return DevWatcher::Events { watcher, canon_root };
                }
                Err(e) => {
                    eprintln!("[dev] kernel events unavailable ({e}); falling back to mtime polling");
                }
            }
        }
        let _ = root;
        DevWatcher::Polling
    }

    /// Un paso de espera (~200 ms de cota): `Some((ruta, descripción))` si hubo un cambio
    /// relevante, con `snapshot` ya actualizado. La ruta alimenta la selección de suites del
    /// watch de tests (M141); la descripción es para el usuario. La cota corta permite al
    /// llamador vigilar también al hijo (`try_wait`) sin hilo aparte.
    fn wait_change(
        &mut self,
        root: &Path,
        snapshot: &mut Vec<(PathBuf, std::time::SystemTime)>,
    ) -> Option<(PathBuf, String)> {
        match self {
            #[cfg(all(feature = "watch", any(unix, windows)))]
            DevWatcher::Events { watcher, canon_root } => {
                match watcher.next_timeout(200) {
                    Ok(Some((_kind, path))) => {
                        let path = PathBuf::from(path);
                        if !is_watched_source(canon_root, &path) {
                            return None;
                        }
                        *snapshot = scan_sources(root);
                        let deleted = if path.exists() { "" } else { " (deleted)" };
                        let label = format!("{}{deleted}", path.display());
                        Some((path, label))
                    }
                    Ok(None) => None,
                    Err(e) => {
                        // El watcher murió (p. ej. la raíz desapareció): degradar a polling y
                        // seguir — perder el modo dev entero sería peor que perder la latencia.
                        eprintln!("[dev] kernel events stopped ({e}); falling back to mtime polling");
                        *self = DevWatcher::Polling;
                        None
                    }
                }
            }
            DevWatcher::Polling => {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let current = scan_sources(root);
                let change = first_change(snapshot, &current);
                if change.is_some() {
                    *snapshot = current;
                }
                change.map(|(path, deleted)| {
                    let suffix = if deleted { " (deleted)" } else { "" };
                    let label = format!("{}{suffix}", path.display());
                    (path, label)
                })
            }
        }
    }

    /// Coalesce la ráfaga de un guardado: espera a que pasen ~120 ms sin eventos RELEVANTES
    /// (los irrelevantes — artefactos, ocultos — no alargan la espera) y deja el snapshot al día.
    fn debounce(&mut self, root: &Path, snapshot: &mut Vec<(PathBuf, std::time::SystemTime)>) {
        match self {
            #[cfg(all(feature = "watch", any(unix, windows)))]
            DevWatcher::Events { watcher, canon_root } => {
                let mut deadline = std::time::Instant::now() + std::time::Duration::from_millis(120);
                loop {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    match watcher.next_timeout(left.as_millis().max(1) as i64) {
                        Ok(Some((_kind, path))) => {
                            if is_watched_source(canon_root, Path::new(&path)) {
                                deadline = std::time::Instant::now()
                                    + std::time::Duration::from_millis(120);
                            }
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                }
                *snapshot = scan_sources(root);
            }
            DevWatcher::Polling => dev_debounce(root, snapshot),
        }
    }
}

/// ¿Llegó la tecla de salir con el stdin del supervisor en modo CRUDO? Un byte por pulsación:
/// `q`/`Q` salen; en crudo ISIG está apagado, así que Ctrl-C (0x03) y Ctrl-D (0x04) llegan como
/// bytes y se honran igual (el hint promete Ctrl-C). Cualquier otra tecla se ignora.
fn dev_raw_key_quit() -> bool {
    match crate::poll::wait(&[0], &[], 0) {
        crate::poll::PollResult::Ready(fds) if fds.contains(&0) => {
            let mut b = [0u8; 1];
            match std::io::Read::read(&mut std::io::stdin().lock(), &mut b) {
                Ok(0) => true, // EOF
                Ok(_) => matches!(b[0], b'q' | b'Q' | 0x03 | 0x04),
                Err(_) => false,
            }
        }
        _ => false,
    }
}

/// Respaldo en modo COOKED (stdin no es terminal o el modo crudo falló): solo aplica SIN hijo en
/// marcha (jamás se compite por el stdin de un programa vivo) y SOLO con stdin en un terminal —
/// en un pipe o CI, stdin cerrado daría EOF inmediato y `ray dev` moriría al primer programa
/// terminado; el modo watch debe seguir esperando cambios ahí. Sondea sin bloquear y consume la
/// línea disponible: `q` o EOF (Ctrl-D) terminan; cualquier otra línea se ignora.
fn dev_stdin_quit() -> bool {
    use std::io::{BufRead, IsTerminal};
    if !std::io::stdin().is_terminal() {
        return false;
    }
    match crate::poll::wait(&[0], &[], 0) {
        crate::poll::PollResult::Ready(fds) if fds.contains(&0) => {
            let mut line = String::new();
            match std::io::stdin().lock().read_line(&mut line) {
                Ok(0) => true,
                Ok(_) => line.trim().eq_ignore_ascii_case("q"),
                Err(_) => false,
            }
        }
        _ => false,
    }
}

/// M147: los dirs de `[native] embed` que `ray dev` vigila ADEMÁS de los fuentes (rutas
/// relativas a la raíz). Un cambio ahí NO reinicia — la lectura de std/embed ya es en vivo —
/// solo recarga el navegador vía el hub. Lo fija `cmd_dev`; test-watch y demás no lo tocan.
static DEV_EMBED_DIRS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();

/// ¿Es `path` un asset del espacio embed vigilado por `ray dev`? (Bajo un dir configurado,
/// sin componentes ocultos — el mismo criterio del walker de std/embed.)
fn is_embed_asset(root: &Path, path: &Path) -> bool {
    let Some(dirs) = DEV_EMBED_DIRS.get() else {
        return false;
    };
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    if rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
        return false;
    }
    dirs.iter().any(|d| rel.starts_with(d))
}

/// ¿Es `path` (ruta de un evento de kernel, absoluta) un fuente que `ray dev` vigila? El mismo
/// criterio de `scan_sources`, aplicado a una ruta suelta: bajo la raíz, fuera de carpetas de
/// artefactos/ocultas, extensión de fuente, y la regla del `.ray` generado con `.ray.html`
/// hermano (se vigila el fuente, no el artefacto). Los temporales de guardado atómico de los
/// editores (`.tmp`, `~`, el `4913` de vim) caen solos por la extensión. M147: los assets de
/// `[native] embed` también se vigilan (para la recarga del navegador, no para reiniciar).
#[cfg(all(feature = "watch", any(unix, windows)))]
fn is_watched_source(canon_root: &Path, path: &Path) -> bool {
    if is_embed_asset(canon_root, path) {
        return true;
    }
    let Ok(rel) = path.strip_prefix(canon_root) else { return false };
    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            let name = comp.as_os_str().to_string_lossy();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                return false;
            }
        }
    }
    let Some(name) = path.file_name() else { return false };
    let name = name.to_string_lossy();
    // Un archivo OCULTO no es fuente aunque termine en .ray: es el temporal de un guardado
    // atómico (`.!NNN!x.ray` de sed -i, los puntos de vim/emacs) — con eventos se ve siempre
    // (el polling no lo alcanzaba: muere entre escaneos).
    if name.starts_with('.') {
        return false;
    }
    if !(name.ends_with(".ray") || name.ends_with(".ray.html") || name == "ray.toml") {
        return false;
    }
    if name.ends_with(".ray") && !name.ends_with(".ray.html") {
        let html = path.with_extension("ray.html");
        if html.exists() {
            return false;
        }
    }
    true
}

fn dev_debounce(root: &Path, snapshot: &mut Vec<(PathBuf, std::time::SystemTime)>) {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(120));
        let current = scan_sources(root);
        if current == *snapshot {
            break;
        }
        *snapshot = current;
    }
}

/// Huella de CONTENIDO de los fuentes vigilados (ruta → hash de los bytes). Distingue un guardado
/// real de un mtime tocado sin cambios (Cmd+S sin editar, formateador idempotente, `touch`, un
/// checkout que restaura lo mismo): el polling sigue siendo por metadatos (barato); esto solo se
/// computa cuando el mtime acusa un cambio, para confirmarlo antes de reiniciar.
fn content_hashes(snapshot: &[(PathBuf, std::time::SystemTime)]) -> std::collections::HashMap<PathBuf, u64> {
    use std::hash::{Hash, Hasher};
    snapshot
        .iter()
        .map(|(p, _)| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            fs::read(p).unwrap_or_default().hash(&mut h);
            (p.clone(), h.finish())
        })
        .collect()
}

/// Los fuentes vigilados bajo `root`: `(ruta, mtime)` de cada `.ray`/`.ray.html`/`ray.toml`,
/// ordenados (comparable como snapshot). Salta las carpetas de artefactos y las ocultas.
fn scan_sources(root: &Path) -> Vec<(PathBuf, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                // `.ray-deps` (caché), `.git`, `target`, `node_modules` y ocultas: fuera.
                if name.starts_with('.') || name == "target" || name == "node_modules" {
                    continue;
                }
                pending.push(path);
            } else if name.ends_with(".ray")
                || name.ends_with(".ray.html")
                || name == "ray.toml"
                || is_embed_asset(root, &path)
            {
                // Un `.ray` con un `.ray.html` hermano es un generado de `ray build
                // --templates-only` (derivado, además IGNORADO por el loader desde M102): se
                // vigila el fuente (el .html), no el artefacto.
                if name.ends_with(".ray") && !name.ends_with(".ray.html") {
                    let html = path.with_extension("ray.html");
                    if html.exists() {
                        continue;
                    }
                }
                if let Ok(meta) = entry.metadata()
                    && let Ok(mtime) = meta.modified()
                {
                    out.push((path, mtime));
                }
            }
        }
    }
    out.sort();
    out
}

/// El primer archivo que difiere entre dos snapshots (nuevo, borrado o con otro mtime), para el
/// mensaje de reinicio. `None` si son idénticos.
fn first_change(
    before: &[(PathBuf, std::time::SystemTime)],
    after: &[(PathBuf, std::time::SystemTime)],
) -> Option<(PathBuf, bool)> {
    if before == after {
        return None;
    }
    let old: std::collections::HashMap<_, _> = before.iter().cloned().collect();
    for (p, m) in after {
        if old.get(p) != Some(m) {
            return Some((p.clone(), false));
        }
    }
    // Nada nuevo ni tocado pero difieren → algo se borró.
    let new: std::collections::HashMap<_, _> = after.iter().cloned().collect();
    before
        .iter()
        .find(|(p, _)| !new.contains_key(p))
        .map(|(p, _)| (p.clone(), true))
}

/// El pid del hijo en curso de `ray dev` (0 = ninguno), para que el handler de señales del PADRE
/// lo arrastre al morir: un `kill` al supervisor no debe dejar al programa huérfano reteniendo el
/// puerto (Ctrl-C de terminal ya mata al grupo; esto cubre el kill por pid). En Windows lo lee el
/// handler de consola de `dev_host` (y el Job Object cubre la muerte sin handler).
static DEV_CHILD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Instala la limpieza "si el supervisor muere, el hijo también" (M172: unix por señales,
/// Windows por handler de consola + Job Object; ver `dev_host`). El hijo en curso se lee de
/// `DEV_CHILD`.
fn install_cleanup_on_death() {
    crate::dev_host::install_cleanup_on_death(&DEV_CHILD);
}

/// Termina el hijo con una petición de cierre ordenado (SIGTERM / CTRL_BREAK: drenado vía
/// `serve_graceful`) y, si a los ~3 s sigue vivo, escala al kill duro (`dev_host`).
fn terminate_gracefully(child: &mut process::Child) {
    crate::dev_host::terminate_gracefully(child);
}

/// Lanza un hijo SUPERVISADO (`ray dev`, `ray test --watch`): con la preparación de plataforma
/// (grupo de procesos propio en Windows), registrado para la limpieza (Job Object en Windows)
/// y con su pid en `DEV_CHILD`. `what` nombra al hijo en el mensaje de error.
fn spawn_supervised(mut cmd: process::Command, what: &str) -> process::Child {
    crate::dev_host::prepare(&mut cmd);
    match cmd.spawn() {
        Ok(c) => {
            crate::dev_host::adopt(&c);
            DEV_CHILD.store(c.id() as i32, std::sync::atomic::Ordering::SeqCst);
            c
        }
        Err(e) => {
            eprintln!("{what}: {e}");
            process::exit(70);
        }
    }
}

/// Separa una opción `--flag <N>` inicial con valor entero. La usan `--fuel` (M42.1, límite de
/// instrucciones) y `--heap` (M42.2, tope de objetos vivos), los dos recursos de la VM para embeber
/// raylang confinado. `<N>` debe ser un entero no negativo; `descripcion` es el texto de ayuda al fallar.
fn take_flag_num(args: &[String], flag: &str, description: &str) -> (Option<u64>, Vec<String>) {
    if let Some((f, rest)) = args.split_first()
        && f == flag
    {
        match rest.split_first() {
            Some((n, tail)) => match n.parse::<u64>() {
                Ok(v) => return (Some(v), tail.to_vec()),
                Err(_) => {
                    eprintln!("{flag} requires {description}");
                    process::exit(64);
                }
            },
            None => {
                eprintln!("{flag} requires {description}");
                process::exit(64);
            }
        }
    }
    (None, args.to_vec())
}

/// `ray build [archivo]`: chequea y **compila** el programa sin ejecutarlo (útil para CI y
/// para validar antes de publicar). Sale 0 si compila, 65 si hay errores de compilación.
/// M147c — `ray bundle`: empaqueta una app de escritorio distribuible. Compone `ray build
/// --native --release` (con el embed del ray.toml — OBLIGADO moralmente: el .app lanza con
/// cwd=/) y produce el formato del SO: `.app` en macOS (Info.plist + icns por sips/iconutil +
/// codesign ad-hoc best-effort) o un directorio con `.desktop` en Linux. En Windows (M180): directorio con `<name>.exe` (subsistema WINDOWS, icono y VERSIONINFO embebidos) y `<name>.lnk`, en `src/bundle_windows.rs`. Sin firma/notarización
/// en v1 (documentado en el help). Tooling puro: no toca los motores.
const BUNDLE_USAGE: &str = "usage: ray bundle [file] [--name N] [--icon icon.png] [--id com.x.y] [-o dir] [--without list] \
[--ios [--ios-target device|sim|both]] [--android [--android-abi arm64|x86_64|all]] [--build N] [--dev] [--devtools] \
[--allow-stubs] [--sign IDENTITY] [--notary PROFILE] [--entitlements plist]\n\
  --icon / [app] icon: a square PNG, 1024 x 1024 recommended (every size is scaled from it); for the macOS .app it \
can also be a hand-made .icns or .iconset (one PNG per size), and [app.macos] icon gives macOS its own while the \
other systems keep the PNG.\n\
  --sign: macOS codesign with hardened runtime + timestamp (Developer ID identity), Windows signtool (subject or .pfx, \
password in RAY_SIGN_PFX_PASSWORD); --sign none (or \"\") disables signing even when [app] sign is set — on Windows an \
Apple identity in [app] sign is ignored with a warning; --notary: notarytool keychain profile → submit --wait + stapler (macOS); \
--notary none (or \"\") signs without notarizing even when [app] notary is set. \
Defaults: [app.macos] sign/notary/entitlements or [app.windows] sign of ray.toml (per host), then [app] sign/notary/entitlements, \
or RAY_SIGN_IDENTITY / RAY_NOTARY_PROFILE.\n\
  --devtools: the app's webview ships with devtools (desktop: Inspect Element/F12; mobile shell: inspectable from the \
desktop — Safari's Develop menu for iOS, chrome://inspect for Android). A build without the flag can never enable them.\n\
  --allow-stubs: a bundle is a release build, so a function outside the native subset is an error; this flag \
ships it as a stub that panics when called instead (what `ray build --native` does without --release).\n\
  --dev (with --ios/--android): the DEVELOPMENT shell — same app, id `<id>.dev`, with the raylang toolchain + VM inside \
instead of the compiled program; install it once, pair it with the link `ray dev --device` prints, and every saved \
change reloads the program on the phone (files, keychain, network and audio are the phone's).\n\
  name/icon/id default to [app] name/icon/id of ray.toml (icon relative to the project root); \
[app] display_name is the visible name when it differs from the identifier (the .app folder, the menu bar, the .desktop Name, \
the exe's product name and its Start Menu shortcut, the label on iOS/Android), while the binary, the default id and the release zips keep the name; \
the flags override them. [app.plist] keys go verbatim into the macOS and iOS Info.plist; \
NSLocalNetworkUsageDescription is added when the program imports std/net, std/udp or net, \
and NSFaceIDUsageDescription (ui.authenticate) always, unless [app.plist] gives its own.";

fn cmd_bundle(args: &[String]) {
    // M208 (feedback 25 de ray-remote): parseo ESTRICTO. Antes cualquier flag desconocido se
    // ignoraba en silencio (`--bogus` hacía un bundle normal; `--help` compilaba 17 s en release
    // y no enseñaba nada). Un flag que no se conoce es error 64 con el uso; `--help` imprime el uso.
    let mut name_arg: Option<String> = None;
    // M249: firma y notarización.
    let mut sign_arg: Option<String> = None;
    let mut notary_arg: Option<String> = None;
    let mut entitlements_arg: Option<String> = None;
    let mut icon_arg: Option<String> = None;
    let mut id_arg: Option<String> = None;
    let mut out_arg: Option<String> = None;
    let mut without_arg: Option<String> = None;
    // M155b: `--ios-target device|sim|both` — qué staticlib(s) construye `--ios` (both por
    // defecto; iterando contra un solo destino, el otro build son ~15-20 s tirados).
    let mut ios_target_arg: Option<String> = None;
    // `--ios` (§80b): en vez del .app/.desktop del HOST, genera el proyecto Xcode de una app
    // iOS (shell WKWebView + staticlibs de dispositivo y simulador). Solo host macOS.
    let mut ios = false;
    // M156: `--android` genera el proyecto GRADLE (shell Java + WebView + el programa como
    // cdylib en jniLibs); `--android-abi arm64|x86_64|all` elige los .so (espejo --ios-target).
    let mut android = false;
    let mut android_abi_arg: Option<String> = None;
    // M458 (pepa #412): `--build N` — el número de compilación (manda sobre `[app] build`).
    let mut build_arg: Option<String> = None;
    // M231: `--devtools` — el webview del shell móvil inspeccionable desde el escritorio.
    let mut devtools = false;
    let mut stubs = StubPolicy::Auto;
    let mut dev = false;
    let mut file: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let value = |slot: &mut Option<String>, i: &mut usize| {
            match args.get(*i + 1) {
                Some(v) => {
                    *slot = Some(v.clone());
                    *i += 2;
                }
                None => {
                    eprintln!("'{a}' needs a value\n{BUNDLE_USAGE}");
                    process::exit(64);
                }
            }
        };
        match a {
            "--help" | "-h" => {
                println!("{BUNDLE_USAGE}");
                process::exit(0);
            }
            "--name" => value(&mut name_arg, &mut i),
            "--icon" => value(&mut icon_arg, &mut i),
            "--id" => value(&mut id_arg, &mut i),
            "-o" => value(&mut out_arg, &mut i),
            "--without" => value(&mut without_arg, &mut i),
            "--sign" => value(&mut sign_arg, &mut i),
            "--notary" => value(&mut notary_arg, &mut i),
            "--entitlements" => value(&mut entitlements_arg, &mut i),
            "--ios-target" => value(&mut ios_target_arg, &mut i),
            "--android-abi" => value(&mut android_abi_arg, &mut i),
            "--build" => value(&mut build_arg, &mut i),
            "--ios" => {
                ios = true;
                i += 1;
            }
            "--android" => {
                android = true;
                i += 1;
            }
            "--devtools" => {
                devtools = true;
                crate::transpile::set_native_devtools(true); // el binario de escritorio también
                i += 1;
            }
            // M346 (rayauth R20): un bundle es un build de release → sin stubs salvo que se pidan.
            "--allow-stubs" => {
                stubs = StubPolicy::Allow;
                i += 1;
            }
            // M330 D3: el shell de DESARROLLO — la misma app, con la librería de desarrollo
            // (toolchain + VM) en vez del programa compilado; se empareja con `ray dev --device`.
            "--dev" => {
                dev = true;
                devtools = true; // inspeccionable desde Safari/Chrome: es un build de desarrollo
                i += 1;
            }
            _ if a.starts_with('-') => {
                eprintln!("unknown option '{a}'\n{BUNDLE_USAGE}");
                process::exit(64);
            }
            _ => {
                if file.is_some() {
                    eprintln!("only one file can be bundled ('{}' and '{a}')\n{BUNDLE_USAGE}", file.as_deref().unwrap_or(""));
                    process::exit(64);
                }
                file = Some(a.to_string());
                i += 1;
            }
        }
    }
    let path = resolve_entry(file.as_deref(), true);

    // El manifiesto del ENTRY da nombre/versión/exclusiones por defecto (como build_native).
    let entry_dir = match Path::new(&path).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let entry_dir = entry_dir.canonicalize().unwrap_or(entry_dir);
    // Un `ray.toml` que no se puede leer es un error, no un bundle sin identidad: de él salen el
    // id, el nombre y `[tls] post_quantum`, y lo que se empaqueta aquí es lo que se publica.
    let manifest = match Manifest::load(&entry_dir) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            process::exit(65);
        }
    };
    // M458 (pepa #412): `--build N` manda sobre `[app] build`.
    let build_flag: Option<u32> = build_arg.map(|b| match b.parse::<u32>() {
        Ok(n) if n > 0 => n,
        _ => {
            eprintln!("'--build' takes a positive integer, not '{b}'\n{BUNDLE_USAGE}");
            process::exit(64);
        }
    });
    let build_number = effective_build(build_flag, manifest.as_ref().and_then(|m| m.app_build));
    // M208: `--name`/`--icon`/`--id` → `[app] name/icon/id` del ray.toml → defaults. El icono del
    // manifiesto es relativo a la raíz del proyecto (el bundle puede correrse desde cualquier cwd).
    let name_given = name_arg.is_some();
    let name = name_arg
        .or_else(|| manifest.as_ref().and_then(|m| m.app_name.clone()))
        .or_else(|| manifest.as_ref().map(|m| m.name.clone()))
        .unwrap_or_else(|| {
            Path::new(&path).file_stem().and_then(|s| s.to_str()).unwrap_or("app").to_string()
        });
    // ray-sublime #454: el nombre visible. `--name` manda sobre el manifiesto, también aquí.
    let display_decl = if name_given { None } else { manifest.as_ref().and_then(declared_display_name) };
    let icon_from_flag = icon_arg.is_some();
    let icon: Option<String> = icon_arg.or_else(|| {
        manifest.as_ref().and_then(|m| m.app_icon.as_ref().map(|i| m.root.join(i).to_string_lossy().into_owned()))
    });
    // ray-daw #452: el `.app` de macOS prefiere `[app.macos] icon` (un `.icns` / `.iconset` propios);
    // un `--icon` explícito sigue mandando sobre el manifiesto.
    let icon_macos: Option<String> = if icon_from_flag {
        None
    } else {
        manifest.as_ref().and_then(|m| m.app_icon_macos.as_ref().map(|i| m.root.join(i).to_string_lossy().into_owned()))
    };
    let id_arg = id_arg.or_else(|| manifest.as_ref().and_then(|m| m.app_id.clone()));
    let version = manifest.as_ref().map(|m| m.version.clone()).unwrap_or_else(|| "0.1.0".to_string());
    // El identifier por defecto sale del nombre (minúsculas, [a-z0-9-]): estable y único-ish.
    let bundle_id = id_arg.clone().unwrap_or_else(|| {
        let slug: String = name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        format!("org.raylang.{}", slug.trim_matches('-'))
    });
    // M330 D3: el shell de desarrollo convive con la app real — nombre y bundle id propios.
    let (name, bundle_id) = if dev {
        if !ios && !android {
            eprintln!("--dev needs --ios or --android (the development shell is a phone app)");
            process::exit(64);
        }
        (format!("{name}-dev"), format!("{bundle_id}.dev"))
    } else {
        (name, bundle_id)
    };
    // El shell de desarrollo se distingue también en lo visible: `<display_name>-dev`; sin
    // `display_name`, el nombre visible es el propio nombre (ya con su `-dev`).
    let display = match display_decl {
        Some(d) if dev => format!("{d}-dev"),
        Some(d) => d,
        None => name.clone(),
    };
    // El application id de Android sigue el mismo camino (`.dev`) — nunca el de la app real.
    let id_arg = if dev { Some(bundle_id.clone()) } else { id_arg };
    let mut exclude: Vec<String> = without_arg
        .as_deref()
        .map(|s| s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(m) = &manifest {
        for d in &m.native_without {
            if !exclude.contains(d) {
                exclude.push(d.clone());
            }
        }
    }
    // §80b: en móvil, `process` (fork/exec denegado en dispositivo y prohibido en las
    // stores) va excluido SIEMPRE; `audio` solo en iOS (CoreAudio de iOS sin validar) —
    // Android tiene backend AAudio desde M158.
    if ios || android {
        // M324 (ray808 #18): `audio` ya no se excluye en iOS — std/audio tiene backend AudioQueue
        // ahí también (el mismo de macOS).
        let forced: &[&str] = &["process"];
        for sub in forced {
            if !exclude.iter().any(|d| d == sub) {
                exclude.push(sub.to_string());
            }
        }
    }
    // M183: la misma puerta por plataforma que `ray build` (en Windows ARM64 corosensei no tiene
    // backend: el bundle intentaba compilarlo y fallaba con un error de tipos en corosensei).
    let fibers = fibers_for_target(None, exclude.iter().any(|d| d == "fibers"));
    run_frontend_build(&path); // M263
    let embed = collect_embed(&path, None);
    if embed.is_empty() {
        eprintln!(
            "note: no embedded assets ([native] embed) — a bundled app launches with cwd=/ and \
             cannot read project files by relative path"
        );
    }

    // Compila el binario release a un temporal; build_native sale del proceso si algo falla.
    let (mut program, locate, multi) = load_and_locate(&path);
    check_or_exit(&mut program, &locate, multi);
    // M247: la identidad de la app se hornea antes de CUALQUIER build del bundle. rayfocus #374:
    // estaba solo en la rama de escritorio y `update.current()` valía "dev" en iOS y Android.
    // ray-giftcard #579: lo horneado es lo mismo que va a los metadatos del bundle (la versión
    // por defecto y el número de compilación efectivo), también sin `ray.toml`.
    crate::transpile::set_native_app_info(
        manifest.as_ref().and_then(|m| m.app_id.clone()).unwrap_or_default(),
        version.clone(),
        manifest.as_ref().and_then(|m| m.app_public_key.clone()).unwrap_or_default(),
        build_number,
        manifest.as_ref().and_then(|m| m.tls_post_quantum),
    );
    let work = std::env::temp_dir().join(format!("ray_bundle_{}", process::id()));
    let _ = fs::remove_dir_all(&work);
    if let Err(e) = fs::create_dir_all(&work) {
        eprintln!("bundle: could not create the work directory: {e}");
        process::exit(74);
    }
    let out_dir = out_arg.map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("."));
    if android {
        let abi = android_abi_arg.as_deref().unwrap_or("arm64");
        if !matches!(abi, "arm64" | "x86_64" | "all") {
            eprintln!("--android-abi must be 'arm64', 'x86_64' or 'all', not '{abi}'");
            process::exit(64);
        }
        let build_arm = abi != "x86_64";
        let build_x86 = abi != "arm64";
        let app_id = id_arg.clone().unwrap_or_else(|| {
            manifest
                .as_ref()
                .and_then(|m| m.android_application_id.clone())
                .unwrap_or_else(|| {
                    let slug: String = name
                        .to_lowercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '.' })
                        .collect();
                    format!("org.raylang.{}", slug.trim_matches('.'))
                })
        });
        eprintln!("[bundle] Android shared libraries — abi: {abi} (a cold build compiles ring/mimalloc per target; needs the NDK and the Android targets: {})", crate::toolchain::target_hint("android"));
        let mut android_targets: Vec<&str> = Vec::new();
        if build_arm {
            android_targets.push("aarch64-linux-android");
        }
        if build_x86 {
            android_targets.push("x86_64-linux-android");
        }
        // Solo si la librería se COMPILA: un bundle `--dev` la descarga ya hecha (o usa
        // RAY_DEV_LIB) y no necesita el target de Rust.
        if !dev {
            crate::toolchain::require_targets(&android_targets, "android", &work);
        }
        let arm_so = work.join("arm64.so");
        let x86_so = work.join("x86_64.so");
        if build_arm {
            eprintln!("[bundle] arm64-v8a (aarch64-linux-android)…");
            if dev {
                build_dev_lib("aarch64-linux-android", &arm_so);
            } else {
                build_native(&path, arm_so.to_str(), true, &exclude, Some("aarch64-linux-android"), false, stubs, fibers, &embed, true);
            }
        }
        if build_x86 {
            eprintln!("[bundle] x86_64 (x86_64-linux-android)…");
            if dev {
                build_dev_lib("x86_64-linux-android", &x86_so);
            } else {
                build_native(&path, x86_so.to_str(), true, &exclude, Some("x86_64-linux-android"), false, stubs, fibers, &embed, true);
            }
        }
        let proj = out_dir.join(format!("{name}-android"));
        // M160: los mipmaps del icono se generan ANTES de escribir el proyecto — el manifest
        // solo declara android:icon con los 5 PNG logrados (con el atributo y sin los PNG,
        // aapt rompe el build de Gradle).
        let mipmaps = icon.as_deref().and_then(|i| make_android_mipmaps(Path::new(i), &work));
        // Preservaciones (patrón M151/M155b): el .so del ABI NO construido, local.properties
        // y (M160) el material de firma de la raíz — keystore.properties y *.jks/*.keystore;
        // remove_dir_all borra el proyecto entero y regenerar NO debe destruir el keystore.
        let jni = proj.join("app/src/main/jniLibs");
        let kept_arm = (!build_arm).then(|| fs::read(jni.join("arm64-v8a/libray_app.so")).ok()).flatten();
        let kept_x86 = (!build_x86).then(|| fs::read(jni.join("x86_64/libray_app.so")).ok()).flatten();
        let kept_local = fs::read_to_string(proj.join("local.properties")).ok();
        let mut kept_signing: Vec<(String, Vec<u8>)> = Vec::new();
        if let Ok(rd) = fs::read_dir(&proj) {
            for entry in rd.flatten() {
                let file = entry.file_name().to_string_lossy().into_owned();
                if (file == "keystore.properties" || file.ends_with(".jks") || file.ends_with(".keystore"))
                    && let Ok(bytes) = fs::read(entry.path())
                {
                    kept_signing.push((file, bytes));
                }
            }
        }
        let _ = fs::remove_dir_all(&proj);
        let place = |built: bool, src_so: &Path, kept: &Option<Vec<u8>>, dir: std::path::PathBuf| {
            let dst = dir.join("libray_app.so");
            let r = fs::create_dir_all(&dir).and_then(|_| {
                if built {
                    fs::copy(src_so, &dst).map(|_| ())
                } else if let Some(bytes) = kept {
                    fs::write(&dst, bytes)
                } else {
                    Ok(())
                }
            });
            if let Err(e) = r {
                eprintln!("bundle: could not place the shared libraries: {e}");
                process::exit(74);
            }
        };
        place(build_arm, &arm_so, &kept_arm, jni.join("arm64-v8a"));
        place(build_x86, &x86_so, &kept_x86, jni.join("x86_64"));
        // abiFilters según lo PRESENTE (construido o preservado): un filtro de un ABI sin .so
        // daría un APK que no instala en ese ABI.
        let mut abis: Vec<&str> = Vec::new();
        if build_arm || kept_arm.is_some() {
            abis.push("'arm64-v8a'");
        }
        if build_x86 || kept_x86.is_some() {
            abis.push("'x86_64'");
        }
        let abis = abis.join(", ");
        if let Err(e) =
            crate::bundle_android::write_project(&proj, &name, &app_id, &version, build_number, &abis, mipmaps.is_some(), devtools, manifest.as_ref().is_some_and(|m| m.android_background_audio), if dev { Some(app_id.as_str()) } else { None }, manifest.as_ref().is_some_and(|m| m.android_exact_alarms), dev || uses_module(&path, "std/alarm"), dev || manifest.as_ref().is_some_and(|m| m.android_record_audio), dev || manifest.as_ref().is_some_and(|m| m.android_camera), manifest.as_ref().is_some_and(|m| m.android_material), manifest.as_ref().and_then(|m| m.app_accent.as_deref().map(|l| (l, m.app_accent_dark.as_deref()))))
        {
            eprintln!("bundle: could not write the Gradle project: {e}");
            process::exit(74);
        }
        // ray-sublime #454: la etiqueta del lanzador es el nombre visible.
        if display != name
            && let Err(e) = crate::bundle_android::write_label(&proj, &display)
        {
            eprintln!("bundle: could not write the app label: {e}");
            process::exit(74);
        }
        // M447 (pepa #331): `[android] sounds` → res/raw/<nombre>.<ext> (el nombre de recurso va en
        // minúsculas, [a-z0-9_]; `Channel.sound` lo nombra sin extensión).
        for src in resolve_sound_files(manifest.as_ref().map(|m| (&m.root, m.android_sounds.as_slice())), "[android] sounds") {
            let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
            let mut name: String = stem.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            if name.chars().next().is_none_or(|c| !c.is_ascii_alphabetic()) {
                name.insert(0, 's');
            }
            if name != stem {
                eprintln!("[bundle] note: the sound '{}' is the resource '{name}' (Channel.sound = \"{name}\")", src.display());
            }
            let dir = proj.join("app/src/main/res/raw");
            let r = fs::create_dir_all(&dir).and_then(|_| fs::copy(&src, dir.join(format!("{name}{ext}"))).map(|_| ()));
            if let Err(e) = r {
                eprintln!("bundle: could not place the sound {}: {e}", src.display());
                process::exit(74);
            }
        }
        // M160: los PNG multi-densidad a res/mipmap-<d>/ic_launcher.png (el manifest ya los
        // declara — write_project recibió icon=true solo con los 5 logrados).
        if let Some(pngs) = &mipmaps {
            for (density, src) in pngs {
                let dir = proj.join(format!("app/src/main/res/mipmap-{density}"));
                let r = fs::create_dir_all(&dir)
                    .and_then(|_| fs::copy(src, dir.join("ic_launcher.png")).map(|_| ()));
                if let Err(e) = r {
                    eprintln!("bundle: could not place the launcher icon: {e}");
                    process::exit(74);
                }
            }
        }
        // M160: el material de firma preservado vuelve byte-idéntico a la raíz.
        for (file, bytes) in &kept_signing {
            if let Err(e) = fs::write(proj.join(file), bytes) {
                eprintln!("bundle: could not restore {file}: {e}");
                process::exit(74);
            }
        }
        // local.properties: preservado si existía; si no, sdk.dir detectado — Gradle lo exige.
        let local = match kept_local {
            Some(l) => Some(l),
            None => {
                let sdk = env::var("ANDROID_HOME").ok().or_else(|| {
                    env::var("HOME").ok().map(|h| format!("{h}/Library/Android/sdk"))
                });
                sdk.filter(|s| Path::new(s).is_dir()).map(|s| format!("sdk.dir={s}\n"))
            }
        };
        if let Some(l) = local {
            let _ = fs::write(proj.join("local.properties"), l);
        }
        let _ = fs::remove_dir_all(&work);
        println!("ok: Android project '{}'", proj.display());
        if dev {
            println!("  development shell ({app_id}): install it once; it asks for the link that `ray dev --device` prints and reloads the program on every change");
        }
        println!("  build:   cd {} && gradle assembleDebug", proj.display());
        println!("  install: adb install -r app/build/outputs/apk/debug/app-debug.apk");
        println!("  launch:  adb shell am start -n {app_id}/org.raylang.shell.MainActivity");
        println!("  logs:    adb logcat -s ray");
        return;
    }
    if ios {
        if !cfg!(target_os = "macos") {
            eprintln!("bundle --ios: an iOS app can only be built on macOS (Xcode)");
            process::exit(64);
        }
        // Los DOS staticlibs (dispositivo y simulador; ambos arm64 — el xcconfig elige por
        // SDK, jamás un lipo). Con el rustup target ausente, cargo lo dice y la pista es esta:
        let ios_target = ios_target_arg.as_deref().unwrap_or("both");
        if !matches!(ios_target, "device" | "sim" | "both") {
            eprintln!("--ios-target must be 'device', 'sim' or 'both', not '{ios_target}'");
            process::exit(64);
        }
        let build_dev = ios_target != "sim";
        let build_sim = ios_target != "device";
        eprintln!("[bundle] iOS static libraries — target: {ios_target} (a cold build compiles ring/mimalloc per target; needs the iOS targets: {})", crate::toolchain::target_hint("ios"));
        let mut ios_targets: Vec<&str> = Vec::new();
        if build_dev {
            ios_targets.push("aarch64-apple-ios");
        }
        if build_sim {
            ios_targets.push("aarch64-apple-ios-sim");
        }
        if !dev {
            crate::toolchain::require_targets(&ios_targets, "ios", &work);
        }
        let dev_a = work.join("dev.a");
        let sim_a = work.join("sim.a");
        if build_dev {
            eprintln!("[bundle] device (aarch64-apple-ios)…");
            if dev {
                build_dev_lib("aarch64-apple-ios", &dev_a);
            } else {
                build_native(&path, dev_a.to_str(), true, &exclude, Some("aarch64-apple-ios"), false, stubs, fibers, &embed, true);
            }
        }
        if build_sim {
            eprintln!("[bundle] simulator (aarch64-apple-ios-sim)…");
            if dev {
                build_dev_lib("aarch64-apple-ios-sim", &sim_a);
            } else {
                build_native(&path, sim_a.to_str(), true, &exclude, Some("aarch64-apple-ios-sim"), false, stubs, fibers, &embed, true);
            }
        }
        let proj = out_dir.join(format!("{name}-ios"));
        // Con un solo lado construido, el `.a` del OTRO lado del proyecto anterior se
        // conserva (como la firma): regenerar no debe dejar cojo lo que ya funcionaba.
        let kept_dev = (!build_dev).then(|| fs::read(proj.join("libs/libray_app.a")).ok()).flatten();
        let kept_sim = (!build_sim).then(|| fs::read(proj.join("libs-sim/libray_app.a")).ok()).flatten();
        // M309 (findings #47): con un solo lado y sin proyecto anterior, el otro `libs*/` queda
        // vacío y Xcode falla con «Library 'ray_app' not found» sin decir por qué.
        if !build_dev && kept_dev.is_none() {
            eprintln!("[bundle] warning: no device library (libs/libray_app.a) to preserve — this project only builds for the simulator; run `ray bundle --ios` (or `--ios-target both`) before building for an iPhone");
        }
        if !build_sim && kept_sim.is_none() {
            eprintln!("[bundle] warning: no simulator library (libs-sim/libray_app.a) to preserve — this project only builds for a device; run `ray bundle --ios` (or `--ios-target both`) before running in the simulator");
        }
        // M151 (raydesk #9): la firma del xcconfig ANTERIOR se lee ANTES del borrado — cada
        // regeneración la pisaba (Xcode la escribe al elegir equipo) y había que reponerla a
        // mano tras cada bundle. `[ios] development_team` del ray.toml manda; lo preservado
        // rellena.
        let previous = fs::read_to_string(proj.join("App.xcconfig"))
            .map(|t| crate::bundle_ios::Signing::from_xcconfig(&t))
            .unwrap_or_default();
        // M309 (findings #46): elegir el equipo en Xcode (Signing & Capabilities) lo escribe en
        // `project.pbxproj`, no en el xcconfig — y el pbxproj se reescribe entero en cada bundle.
        // Se rescata de ahí como último recurso (manifest > xcconfig > pbxproj anterior).
        let previous = if previous.team.is_none() {
            let pbx = fs::read_to_string(proj.join(format!("{name}.xcodeproj/project.pbxproj"))).unwrap_or_default();
            let team = pbx
                .lines()
                .filter_map(|l| l.trim().strip_prefix("DEVELOPMENT_TEAM = "))
                .map(|v| v.trim_end_matches(';').trim().trim_matches('"').to_string())
                .find(|v| !v.is_empty() && v != "$(DEVELOPMENT_TEAM)");
            crate::bundle_ios::Signing { team, style: previous.style }
        } else {
            previous
        };
        let signing = crate::bundle_ios::Signing::resolve(
            manifest.as_ref().and_then(|m| m.ios_development_team.as_deref()),
            &previous,
        );
        // M316 (findings #90): lo que Xcode guarda DENTRO del .xcodeproj — los esquemas compartidos
        // (`xcshareddata/`, con las variables de entorno del esquema) y los datos del desarrollador
        // (`xcuserdata/`) — se preserva: regenerar reescribe `project.pbxproj`, no la configuración
        // del desarrollador.
        let xcodeproj = proj.join(format!("{name}.xcodeproj"));
        let kept_xcode: Vec<(std::path::PathBuf, Vec<u8>)> = ["xcshareddata", "xcuserdata"]
            .iter()
            .flat_map(|d| read_tree(&xcodeproj.join(d), &xcodeproj))
            .collect();
        let _ = fs::remove_dir_all(&proj);
        if let Err(e) = fs::create_dir_all(proj.join("libs")).and_then(|_| fs::create_dir_all(proj.join("libs-sim"))) {
            eprintln!("bundle: could not create '{}': {e}", proj.display());
            process::exit(74);
        }
        for (rel, bytes) in &kept_xcode {
            let dst = xcodeproj.join(rel);
            let r = dst.parent().map(fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| fs::write(&dst, bytes));
            if let Err(e) = r {
                eprintln!("bundle: warning: could not restore '{}': {e}", dst.display());
            }
        }
        if !kept_xcode.is_empty() {
            eprintln!("[bundle] preserved {} file(s) under {}.xcodeproj/xcshareddata and xcuserdata", kept_xcode.len(), name);
        }
        // Nombre FIJO del archive en ambos dirs (el `-lray_app` del xcconfig): la ruta decide.
        let place = |built: bool, src_a: &Path, kept: &Option<Vec<u8>>, dst: std::path::PathBuf| {
            let r = if built {
                fs::copy(src_a, &dst).map(|_| ())
            } else if let Some(bytes) = kept {
                fs::write(&dst, bytes)
            } else {
                Ok(()) // lado no construido y sin proyecto previo: el dir queda vacío
            };
            if let Err(e) = r {
                eprintln!("bundle: could not place the static libraries: {e}");
                process::exit(74);
            }
        };
        place(build_dev, &dev_a, &kept_dev, proj.join("libs/libray_app.a"));
        place(build_sim, &sim_a, &kept_sim, proj.join("libs-sim/libray_app.a"));
        // M324 (ray808 #14): la librería preservada puede ser de un raylang anterior al shell que se
        // acaba de generar — el enlace en Xcode fallaría con «Undefined symbol» sin decir por qué.
        for (kept, rel, target) in [
            (kept_dev.is_some(), "libs/libray_app.a", "aarch64-apple-ios"),
            (kept_sim.is_some(), "libs-sim/libray_app.a", "aarch64-apple-ios-sim"),
        ] {
            if kept && let Some(missing) = preserved_lib_missing_symbol(&proj.join(rel)) {
                eprintln!("[bundle] warning: the preserved {rel} was built by an older raylang and lacks `{missing}`, which the regenerated shell calls; rebuild it: `ray build --native --lib --release --target {target} -o {}/{rel}` (or run `ray bundle --ios` for both targets)", proj.display());
            }
        }
        // M309 (findings #51): `[app.plist]` también en iOS, y `NSLocalNetworkUsageDescription`
        // (iOS 14+ lo exige para la red local) cuando el programa habla con la red o es un build
        // con devtools (un dev server en la LAN). Sin la clave, iOS deniega en silencio.
        let mut ios_plist: Vec<(String, crate::manifest::PlistValue)> =
            manifest.as_ref().map(|m| m.app_plist.clone()).unwrap_or_default();
        if (uses_network(&path) || devtools) && !ios_plist.iter().any(|(k, _)| k == "NSLocalNetworkUsageDescription") {
            ios_plist.push((
                "NSLocalNetworkUsageDescription".to_string(),
                crate::manifest::PlistValue::Str(format!("{name} connects to devices on your local network.")),
            ));
        }
        // ray-giftcard #566: `ui.authenticate` con Face ID. Sin esta clave iOS MATA la app la
        // primera vez que lo intenta, así que el shell la lleva siempre (el programa puede
        // autenticar desde un paquete, y no se ve desde aquí); `[app.plist]` da el texto propio.
        if !ios_plist.iter().any(|(k, _)| k == "NSFaceIDUsageDescription") {
            ios_plist.push((
                "NSFaceIDUsageDescription".to_string(),
                crate::manifest::PlistValue::Str(format!("{name} uses Face ID to confirm it is you.")),
            ));
        }
        // M324 (ray808 #18): `[ios] background_audio` → el modo de fondo `audio` en el plist (el
        // AppDelegate activa la sesión); una clave del usuario manda.
        let background_audio = manifest.as_ref().is_some_and(|m| m.ios_background_audio);
        if background_audio && !ios_plist.iter().any(|(k, _)| k == "UIBackgroundModes") {
            ios_plist.push(("UIBackgroundModes".to_string(), crate::manifest::PlistValue::Array(vec!["audio".to_string()])));
        }
        // M324 (ray808 #15): el icono se genera ANTES del proyecto, que solo lo cablea si existe.
        // M458 (pepa #416): sin canal alfa — compuesto sobre `[ios] background`, o blanco.
        let icon_background = manifest
            .as_ref()
            .and_then(|m| m.ios_background.as_deref())
            .and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok())
            .unwrap_or(0xFFFFFF);
        let icon_ok = icon.as_deref().is_some_and(|i| write_ios_appicon(&proj, Path::new(i), icon_background));
        // M330 D5: el shell de desarrollo registra su bundle id como esquema URL (el QR del enlace).
        // M447 (pepa #334/#336/#331): color de arranque, sesión de audio y sonidos del manifiesto.
        let launch_color = manifest
            .as_ref()
            .and_then(|m| m.ios_background.as_deref().map(|l| (l.to_string(), m.ios_background_dark.clone())))
            .is_some_and(|(l, d)| write_ios_catalog_color(&proj, "LaunchBackground", &l, d.as_deref()));
        // pepa #525: `[app] accent` → el `AccentColor` del catálogo, el tinte con el que nace la app.
        let accent_color = manifest
            .as_ref()
            .and_then(|m| m.app_accent.as_deref().map(|l| (l.to_string(), m.app_accent_dark.clone())))
            .is_some_and(|(l, d)| write_ios_catalog_color(&proj, "AccentColor", &l, d.as_deref()));
        let audio_session = manifest.as_ref().and_then(|m| m.ios_audio_session.clone());
        // M463: grabar exige la clave de uso del micrófono (una del usuario en `[app.plist]` manda).
        if audio_session.as_deref() == Some("play_and_record") && !ios_plist.iter().any(|(k, _)| k == "NSMicrophoneUsageDescription") {
            ios_plist.push(("NSMicrophoneUsageDescription".to_string(), crate::manifest::PlistValue::Str(format!("{name} records audio from the microphone."))));
        }
        let sounds = resolve_sound_files(manifest.as_ref().map(|m| (&m.root, m.ios_sounds.as_slice())), "[ios] sounds");
        // M448b (IDEAS §122): std/alarm → RayAlarm.swift (AlarmKit) en el target, y la clave de uso que
        // AlarmKit exige para pedir el permiso (una del usuario en `[app.plist]` manda).
        let alarm = dev || uses_module(&path, "std/alarm");
        if alarm && !ios_plist.iter().any(|(k, _)| k == "NSAlarmKitUsageDescription") {
            ios_plist.push(("NSAlarmKitUsageDescription".to_string(), crate::manifest::PlistValue::Str(format!("{name} rings the alarms you set."))));
        }
        // M458 (pepa #412–#417): número de compilación, dispositivos, orientaciones, manifiesto de
        // privacidad e idiomas del Info.plist.
        let privacy_manifest = manifest.as_ref().and_then(|m| m.ios_privacy_manifest.as_ref().map(|p| m.root.join(p)));
        let opts = crate::bundle_ios::ShellOptions {
            devtools,
            icon: icon_ok,
            background_audio,
            launch_color,
            accent_color,
            audio_session,
            sounds,
            alarm,
            build: Some(build_number),
            devices: manifest.as_ref().map(|m| m.ios_devices.clone()).unwrap_or_default(),
            orientations: manifest.as_ref().map(|m| m.ios_orientations.clone()).unwrap_or_default(),
            privacy_manifest,
            localizations: manifest.as_ref().map(|m| m.app_plist_localized.clone()).unwrap_or_default(),
            url_scheme: dev.then(|| bundle_id.clone()),
        };
        // ray-sublime #454: el nombre bajo el icono es el visible (salvo que `[ios.plist]` ya lo dé).
        if display != name && !ios_plist.iter().any(|(k, _)| k == "CFBundleDisplayName") {
            ios_plist.push(("CFBundleDisplayName".to_string(), crate::manifest::PlistValue::Str(display.clone())));
        }
        if let Err(e) = crate::bundle_ios::write_project(&proj, &name, &bundle_id, &version, &signing, opts, &ios_plist) {
            eprintln!("bundle: could not write the Xcode project: {e}");
            process::exit(74);
        }
        let _ = fs::remove_dir_all(&work);
        println!("ok: iOS project '{}'", proj.display());
        if dev {
            println!("  development shell ({bundle_id}): install it once; it asks for the link that `ray dev --device` prints and reloads the program on every change");
        }
        println!("  simulator: xcodebuild -project {name}.xcodeproj -target {name} -sdk iphonesimulator -configuration Debug build CODE_SIGNING_ALLOWED=NO");
        match &signing.team {
            Some(team) => println!("  device:    signing team {team} already in App.xcconfig; open the project in Xcode and run"),
            None => println!("  device:    open the project in Xcode and pick your signing team once (the next `ray bundle --ios` rescues it from the project; persist it with [ios] development_team in ray.toml)"),
        }
        return;
    }
    // M186: el binario que empaquetamos es el que el build ESCRIBIÓ (en Windows, `bin.exe`), no el
    // nombre que le pedimos.
    let tmp_bin = PathBuf::from(build_native(&path, work.join("bin").to_str(), true, &exclude, None, false, stubs, fibers, &embed, false));

    if cfg!(target_os = "macos") {
        // M209: claves extra del Info.plist ([app.plist]) y el permiso de red local por defecto
        // cuando el programa habla con la red (std/net, std/udp o el paquete `net`): sin
        // `NSLocalNetworkUsageDescription`, macOS puede denegar en silencio y el connect falla con
        // "No route to host" mientras el mismo host responde desde la terminal.
        let mut extra: Vec<(String, crate::manifest::PlistValue)> =
            manifest.as_ref().map(|m| m.app_plist.clone()).unwrap_or_default();
        if uses_network(&path) && !extra.iter().any(|(k, _)| k == "NSLocalNetworkUsageDescription") {
            extra.push((
                "NSLocalNetworkUsageDescription".to_string(),
                crate::manifest::PlistValue::Str(format!("{display} connects to devices on your local network.")),
            ));
        }
        let signing = signing_config(manifest.as_ref(), sign_arg, notary_arg, entitlements_arg);
        let opens: Vec<String> = manifest.as_ref().map(|m| m.app_opens.clone()).unwrap_or_default();
        warn_unknown_open_types(&opens);
        let frameworks: Vec<PathBuf> = manifest.as_ref().map(|m| m.app_macos_frameworks.iter().map(|f| m.root.join(f)).collect()).unwrap_or_default();
        bundle_macos(&out_dir, &name, &display, &version, &bundle_id, icon_macos.as_deref().or(icon.as_deref()), manifest.as_ref().and_then(|m| m.app_copyright.as_deref()), &extra, &opens, &tmp_bin, &signing, &frameworks);
    } else if cfg!(unix) {
        let opens: Vec<String> = manifest.as_ref().map(|m| m.app_opens.clone()).unwrap_or_default();
        warn_unknown_open_types(&opens);
        bundle_linux(&out_dir, &name, &display, icon.as_deref(), &opens, &tmp_bin);
    } else if cfg!(windows) {
        // M180 (W7d): `<name><name>.exe` (subsistema WINDOWS + icono + VERSIONINFO como
        // recursos) y el acceso directo `<name>.lnk`.
        #[cfg_attr(not(windows), allow(unused_variables))]
        let signing = signing_config(manifest.as_ref(), sign_arg, notary_arg, entitlements_arg);
        // rayreq #309: una identidad de codesign de Apple (`Developer ID Application: …`) en
        // `[app] sign` nunca sirve para signtool; se ignora con aviso en vez de fallar al final
        // («No certificates were found…») con el bundle ya construido.
        #[cfg_attr(not(windows), allow(unused_variables))]
        let identity = signing.identity.as_deref().filter(|id| {
            if is_apple_signing_identity(id) {
                eprintln!("ignoring [app] sign '{id}': an Apple codesign identity does not work with signtool (on Windows pass --sign <subject | file.pfx>, RAY_SIGN_IDENTITY, or --sign none)");
                false
            } else {
                true
            }
        });
        #[cfg(windows)]
        if let Err(e) = crate::bundle_windows::bundle(
            &out_dir,
            &name,
            &display,
            &version,
            manifest.as_ref().and_then(|m| m.app_copyright.as_deref()),
            icon.as_deref().map(Path::new),
            &tmp_bin,
            identity,
        ) {
            eprintln!("bundle: {e}");
            process::exit(74);
        }
    } else {
        eprintln!("bundle: no bundle format for this platform (macOS .app / Linux .desktop / Windows .exe)");
        process::exit(64);
    }
    let _ = fs::remove_dir_all(&work);
}

/// El `.app` de macOS: la estructura es un árbol de carpetas + un Info.plist mínimo. El icns es
/// best-effort (sips + iconutil, herramientas del sistema); el codesign ad-hoc también (mantiene
/// válida la firma que el linker de arm64 aplicó, tras mover el binario).
/// M448: ¿el programa (o alguna dependencia) importa el módulo `name` (`std/alarm`)? El shell
/// Android declara los permisos de alarma solo entonces.
fn uses_module(entry: &str, name: &str) -> bool {
    let Ok(loaded) = loader::load_with_deps(Path::new(entry), &dependency_roots()) else { return false };
    loaded.modules.iter().any(|m| m.name.replace("::", "/") == name)
}

/// M209: ¿el programa importa la red (`std/net`, `std/udp` o el paquete `net`, directa o
/// transitivamente)? Se mira la lista de módulos cargados, que ya incluye las dependencias.
fn uses_network(entry: &str) -> bool {
    let Ok(loaded) = loader::load_with_deps(Path::new(entry), &dependency_roots()) else { return false };
    loaded.modules.iter().any(|m| {
        let n = m.name.replace("::", "/");
        n == "std/net" || n == "std/udp" || n == "net" || n.starts_with("net/")
    })
}

/// Escapa `&`, `<` y `>` para un valor de texto del plist.
/// M370 (ray-sublime #120): un elemento de `[app] opens` traducido a las tres plataformas:
/// `(UTIs de macOS, extensiones de macOS, MIME de Linux)`. Alias: `folder`, `text`, `image`,
/// `any`; `.ext` = una extensión; `a/b` = un MIME literal (macOS lo recibe como extensión
/// vacía y UTI `public.data`, el sistema resuelve por MIME solo en Linux); `x.y.z` = un UTI
/// literal (macOS). Pura (testeable).
fn open_type_mapping(item: &str) -> (Vec<&'static str>, Vec<String>, Vec<String>) {
    let item = item.trim();
    match item {
        "folder" => (vec!["public.folder"], vec![], vec!["inode/directory".into()]),
        "text" => (vec!["public.plain-text"], vec![], vec!["text/plain".into()]),
        "image" => (vec!["public.image"], vec![], vec!["image/*".into()]),
        "any" => (vec!["public.item"], vec![], vec!["application/octet-stream".into(), "text/plain".into(), "inode/directory".into()]),
        _ if item.starts_with('.') && item.len() > 1 => {
            let ext = item[1..].to_string();
            (vec![], vec![ext.clone()], vec![format!("application/x-{ext}")])
        }
        // M389 (ray-sublime #153): un MIME se traduce a su UTI; antes todos acababan en
        // `public.data` («cualquier archivo») y la app decía abrir de todo. Sin UTI conocido, no
        // entra en el plist (Linux sí lo recibe tal cual) y `open_type_warning` lo dice.
        _ if item.contains('/') => (mime_to_uti(item).map(|u| vec![u]).unwrap_or_default(), vec![], vec![item.to_string()]),
        _ => (vec![], vec![], vec![]), // un UTI literal: solo macOS, lo añade el llamador
    }
}

/// M389: el UTI del sistema para los MIME corrientes (los que `UTType(mimeType:)` resuelve en
/// macOS). `None` = sin equivalente conocido. Pura.
fn mime_to_uti(mime: &str) -> Option<&'static str> {
    Some(match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => "public.png",
        "image/jpeg" | "image/jpg" => "public.jpeg",
        "image/gif" => "com.compuserve.gif",
        "image/webp" => "org.webmproject.webp",
        "image/svg+xml" => "public.svg-image",
        "image/tiff" => "public.tiff",
        "image/bmp" => "com.microsoft.bmp",
        "image/heic" => "public.heic",
        "image/*" => "public.image",
        "text/plain" => "public.plain-text",
        "text/markdown" => "net.daringfireball.markdown",
        "text/html" => "public.html",
        "text/css" => "public.css",
        "text/csv" => "public.comma-separated-values-text",
        "text/xml" | "application/xml" => "public.xml",
        "text/javascript" | "application/javascript" => "com.netscape.javascript-source",
        "text/*" => "public.text",
        "application/json" => "public.json",
        "application/pdf" => "com.adobe.pdf",
        "application/zip" => "public.zip-archive",
        "application/gzip" => "org.gnu.gnu-zip-archive",
        "application/x-tar" => "public.tar-archive",
        "application/rtf" => "public.rtf",
        "application/octet-stream" => "public.data",
        "application/toml" => "public.toml",
        "application/x-yaml" | "application/yaml" => "public.yaml",
        "audio/mpeg" | "audio/mp3" => "public.mp3",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "com.microsoft.waveform-audio",
        "audio/flac" | "audio/x-flac" => "org.xiph.flac",
        "audio/ogg" => "org.xiph.ogg-audio",
        "audio/aac" => "public.aac-audio",
        "audio/mp4" | "audio/x-m4a" => "public.mpeg-4-audio",
        "audio/aiff" | "audio/x-aiff" => "public.aiff-audio",
        "audio/*" => "public.audio",
        "video/mp4" => "public.mpeg-4",
        "video/quicktime" => "com.apple.quicktime-movie",
        "video/webm" => "org.webmproject.webm",
        "video/*" => "public.movie",
        "font/ttf" => "public.truetype-ttf-font",
        "font/otf" => "public.opentype-font",
        "inode/directory" => "public.folder",
        _ => return None,
    })
}

/// M375 (ray-sublime #146): un elemento de `[app] opens` que no es alias, `.ext`, MIME `a/b` ni
/// UTI con punto (`com.x.y`) no significa nada para el sistema — antes pasaba en silencio al
/// `LSItemContentTypes` y el icono no aceptaba nada sin que nadie se enterase. El aviso que toca
/// imprimir, o `None` si el valor es reconocible. Pura.
fn open_type_warning(item: &str) -> Option<String> {
    let t = item.trim();
    let no_spaces = !t.contains(char::is_whitespace);
    let alias = matches!(t, "folder" | "text" | "image" | "any");
    let ext = t.starts_with('.') && t.len() > 1 && no_spaces && !t[1..].contains(['.', '/']);
    let mime = no_spaces && t.split_once('/').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('/'));
    let uti = no_spaces && !t.contains('/') && !t.starts_with('.') && !t.ends_with('.') && t.contains('.');
    // M389 (ray-sublime #153): un MIME sin UTI conocido no llega al plist de macOS.
    if mime && mime_to_uti(t).is_none() {
        return Some(format!(
            "bundle: warning: [app] opens item '{t}' has no known macOS type (UTI): the macOS bundle will not offer the app \
             for it (Linux uses the MIME as is); declare the extension (.ext) or the UTI (com.x.y) instead"
        ));
    }
    if alias || ext || mime || uti {
        None
    } else {
        Some(format!(
            "bundle: warning: [app] opens item '{t}' is not an alias (folder, text, image, any), an extension (.ext), \
             a MIME type (a/b) or a UTI (com.x.y); the system will ignore it"
        ))
    }
}

fn warn_unknown_open_types(opens: &[String]) {
    for w in opens.iter().filter_map(|o| open_type_warning(o)) {
        eprintln!("{w}");
    }
}

/// M370: el bloque `CFBundleDocumentTypes` del Info.plist para `[app] opens` (vacío sin tipos):
/// una entrada con los UTIs (`LSItemContentTypes`) y otra con las extensiones
/// (`CFBundleTypeExtensions`), ambas con rol `Editor` para que Finder ofrezca la app en
/// «Abrir con» y acepte el arrastre sobre el icono. Pura.
fn document_types_plist(opens: &[String]) -> String {
    if opens.is_empty() {
        return String::new();
    }
    let mut utis: Vec<String> = Vec::new();
    let mut exts: Vec<String> = Vec::new();
    for item in opens {
        let (u, e, _) = open_type_mapping(item);
        // Un UTI literal (`com.x.y`): sin alias, sin extensión y sin `/` (un MIME sin UTI conocido
        // no entra, M389).
        let literal_uti = u.is_empty() && e.is_empty() && !item.trim().is_empty() && !item.contains('/');
        // M389: sin duplicados (dos MIME que caen en el mismo UTI, o un alias y su UTI).
        for x in u.iter().map(|x| x.to_string()).chain(literal_uti.then(|| item.trim().to_string())) {
            if !utis.contains(&x) {
                utis.push(x);
            }
        }
        for x in e {
            if !exts.contains(&x) {
                exts.push(x);
            }
        }
    }
    let mut out = String::from("\x20 <key>CFBundleDocumentTypes</key><array>\n");
    let strings = |xs: &[String]| xs.iter().map(|x| format!("<string>{}</string>", plist_escape(x))).collect::<String>();
    if !utis.is_empty() {
        out.push_str(&format!("\x20   <dict><key>CFBundleTypeRole</key><string>Editor</string><key>LSHandlerRank</key><string>Alternate</string><key>LSItemContentTypes</key><array>{}</array></dict>\n", strings(&utis)));
    }
    if !exts.is_empty() {
        out.push_str(&format!("\x20   <dict><key>CFBundleTypeRole</key><string>Editor</string><key>LSHandlerRank</key><string>Alternate</string><key>CFBundleTypeExtensions</key><array>{}</array></dict>\n", strings(&exts)));
    }
    out.push_str("\x20 </array>\n");
    out
}

/// M370: la línea `MimeType=` del `.desktop` para `[app] opens` (vacía sin tipos). Pura.
fn desktop_mime_line(opens: &[String]) -> String {
    let mut mimes: Vec<String> = Vec::new();
    for item in opens {
        for m in open_type_mapping(item).2 {
            if !mimes.contains(&m) {
                mimes.push(m);
            }
        }
    }
    if mimes.is_empty() { String::new() } else { format!("MimeType={};\n", mimes.join(";")) }
}

fn plist_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// rayreq #309: ¿es `id` una identidad de `codesign` de Apple? (El sujeto de un certificado de
/// signtool nunca empieza así.)
fn is_apple_signing_identity(id: &str) -> bool {
    const APPLE: [&str; 8] = [
        "Developer ID Application:",
        "Developer ID Installer:",
        "Apple Development:",
        "Apple Distribution:",
        "Mac Developer:",
        "3rd Party Mac Developer",
        "iPhone Developer:",
        "iPhone Distribution:",
    ];
    APPLE.iter().any(|p| id.trim_start().starts_with(p))
}

/// M249: qué firma lleva el bundle. Prioridad: flag → variable de entorno → `[app]` del ray.toml.
/// `--sign none`/`""` (o `RAY_SIGN_IDENTITY=none`) = sin firma aunque `[app] sign` tenga valor (#309).
pub(crate) struct Signing {
    pub identity: Option<String>,
    pub notary: Option<String>,
    /// ray-daw #515: el proyecto declara un perfil de notaría y esta vez se apagó (`none`).
    pub notary_skipped: bool,
    pub entitlements: Option<PathBuf>,
}

fn signing_config(manifest: Option<&Manifest>, sign: Option<String>, notary: Option<String>, entitlements: Option<String>) -> Signing {
    let host = if cfg!(target_os = "macos") { "macos" } else if cfg!(windows) { "windows" } else { "" };
    signing_config_for(host, manifest, sign, notary, entitlements)
}

/// M440 (rayreq #309): la misma resolución con el host explícito (para los tests). Prioridad:
/// flag → entorno → `[app.<host>]` → `[app]`.
fn signing_config_for(host: &str, manifest: Option<&Manifest>, sign: Option<String>, notary: Option<String>, entitlements: Option<String>) -> Signing {
    let env_nonempty = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let manifest_sign = |m: &Manifest| match host {
        "macos" => m.app_macos_sign.clone().or_else(|| m.app_sign.clone()),
        "windows" => m.app_windows_sign.clone().or_else(|| m.app_sign.clone()),
        _ => m.app_sign.clone(),
    };
    let manifest_notary = |m: &Manifest| m.app_macos_notary.clone().or_else(|| m.app_notary.clone());
    let manifest_entitlements = |m: &Manifest| m.app_macos_entitlements.clone().or_else(|| m.app_entitlements.clone());
    // rayreq #309: `--sign none` (o `--sign ""`, o `RAY_SIGN_IDENTITY=none`) DESACTIVA la firma
    // aunque `[app] sign` tenga valor: el ray.toml de un proyecto que firma en macOS no sirve en
    // la máquina de Windows (ni en un CI sin certificado), y antes no había forma de anularlo.
    let is_off = |v: &str| v.trim().is_empty() || v.trim().eq_ignore_ascii_case("none");
    // El flag vacío apaga; la variable de entorno VACÍA no es «apagar» sino «sin valor» (un
    // secreto de CI sin definir): cae al manifiesto, como antes. `RAY_SIGN_IDENTITY=none` sí apaga.
    let identity = match sign.or_else(|| env_nonempty("RAY_SIGN_IDENTITY")) {
        Some(v) if is_off(&v) => None,
        Some(v) => Some(v),
        None => manifest.and_then(manifest_sign).filter(|v| !is_off(v)),
    };
    // ray-daw #515: `--notary none` (o `""`, o `RAY_NOTARY_PROFILE=none`) apaga la notarización
    // aunque `[app] notary` tenga valor, igual que la firma: una release firmada sin esperar a Apple.
    let notary = match notary.or_else(|| env_nonempty("RAY_NOTARY_PROFILE")) {
        Some(v) if is_off(&v) => None,
        Some(v) => Some(v),
        None => manifest.and_then(manifest_notary).filter(|v| !is_off(v)),
    };
    let entitlements = entitlements
        .map(PathBuf::from)
        .or_else(|| manifest.and_then(|m| manifest_entitlements(m).map(|e| m.root.join(e))));
    // Cualquier perfil que declare el proyecto cuenta: `[app.macos] notary = "none"` sobre un
    // `[app] notary` con valor también es «apagada», y también se avisa.
    let declares = |m: &Manifest| [&m.app_macos_notary, &m.app_notary].into_iter().flatten().any(|v| !is_off(v));
    let notary_skipped = notary.is_none() && manifest.is_some_and(declares);
    Signing { identity, notary, notary_skipped, entitlements }
}

/// M249: firma el `.app` con una identidad real (hardened runtime + timestamp + entitlements),
/// verifica la firma y, con perfil de notaría, lo somete a Apple y grapa el ticket. Un fallo aquí
/// es error (74): un bundle a medio firmar no es distribuible y no debe pasar como "ok".
fn sign_and_notarize_macos(app: &Path, signing: &Signing) {
    let Some(identity) = signing.identity.as_deref() else {
        // Sin identidad: firma ad-hoc best-effort (deja el .app internamente consistente en
        // arm64 tras mover el binario); no distribuible firmado — macOS 15+ pedirá aprobación.
        let _ = process::Command::new("codesign").args(["--force", "--deep", "-s", "-"]).arg(app).output();
        return;
    };
    // Entitlements: los del proyecto o un plist vacío (una app raylang no necesita excepciones al
    // hardened runtime: sin JIT, sin librerías sin firmar).
    let entitlements = match &signing.entitlements {
        Some(p) => p.clone(),
        None => {
            let p = std::env::temp_dir().join(format!("ray-entitlements-{}.plist", process::id()));
            let _ = fs::write(
                &p,
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                 \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict/>\n</plist>\n",
            );
            p
        }
    };
    let sign = process::Command::new("codesign")
        .args(["--force", "--deep", "--options", "runtime", "--timestamp", "--entitlements"])
        .arg(&entitlements)
        .args(["-s", identity])
        .arg(app)
        .output();
    match sign {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            eprintln!("bundle: codesign failed with identity '{identity}':\n{}", String::from_utf8_lossy(&o.stderr).trim());
            eprintln!("(identities available: security find-identity -v -p codesigning)");
            process::exit(74);
        }
        Err(e) => {
            eprintln!("bundle: could not run codesign: {e}");
            process::exit(74);
        }
    }
    match process::Command::new("codesign").args(["--verify", "--deep", "--strict", "--verbose=2"]).arg(app).output() {
        Ok(o) if o.status.success() => println!("ok: signed '{}' ({identity}, hardened runtime)", app.display()),
        Ok(o) => {
            eprintln!("bundle: the signature does not verify:\n{}", String::from_utf8_lossy(&o.stderr).trim());
            process::exit(74);
        }
        Err(e) => {
            eprintln!("bundle: could not run codesign --verify: {e}");
            process::exit(74);
        }
    }
    let Some(profile) = signing.notary.as_deref() else {
        // Que una app firmada salga sin notarizar se dice: un `RAY_NOTARY_PROFILE=none` olvidado
        // en el entorno publicaría algo que Gatekeeper bloquea, sin una sola línea.
        if signing.notary_skipped {
            println!("note: notarization is off (--notary none, RAY_NOTARY_PROFILE=none or notary = \"none\" in ray.toml); '{}' is signed but NOT notarized", app.display());
        }
        return;
    };
    // Notarización: Apple recibe un zip del .app (ditto conserva los atributos), espera el
    // veredicto y grapa el ticket al .app para que Gatekeeper no necesite red.
    let zip = std::env::temp_dir().join(format!("ray-notarize-{}.zip", process::id()));
    let _ = fs::remove_file(&zip);
    if let Err(e) = sh_capture("ditto", &["-c", "-k", "--keepParent", &app.to_string_lossy(), &zip.to_string_lossy()], None) {
        eprintln!("bundle: could not zip the app for notarization: {e}");
        process::exit(74);
    }
    println!("notarizing '{}' with keychain profile '{profile}' (this waits for Apple)…", app.display());
    let submit = process::Command::new("xcrun")
        .args(["notarytool", "submit"])
        .arg(&zip)
        .args(["--keychain-profile", profile, "--wait"])
        .output();
    let _ = fs::remove_file(&zip);
    match submit {
        Ok(o) => {
            let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            if !o.status.success() || !text.contains("status: Accepted") {
                eprintln!("bundle: notarization did not succeed:\n{}", text.trim());
                eprintln!("(details: xcrun notarytool log <submission-id> --keychain-profile {profile})");
                process::exit(74);
            }
        }
        Err(e) => {
            eprintln!("bundle: could not run notarytool: {e}");
            process::exit(74);
        }
    }
    match sh_capture("xcrun", &["stapler", "staple", &app.to_string_lossy()], None) {
        Ok(_) => println!("ok: notarized and stapled '{}'", app.display()),
        Err(e) => {
            eprintln!("bundle: stapler failed: {e}");
            process::exit(74);
        }
    }
}

fn bundle_macos(out_dir: &Path, name: &str, display: &str, version: &str, bundle_id: &str, icon: Option<&str>, copyright: Option<&str>, extra: &[(String, crate::manifest::PlistValue)], opens: &[String], bin: &Path, signing: &Signing, frameworks: &[PathBuf]) {
    // ray-sublime #454: la carpeta lleva el nombre VISIBLE: Finder, el Dock y Launchpad muestran
    // el nombre del `.app`, no `CFBundleDisplayName`. El ejecutable y el id siguen con `name`.
    let app = out_dir.join(format!("{display}.app"));
    let _ = fs::remove_dir_all(&app);
    let macos_dir = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    if let Err(e) = fs::create_dir_all(&macos_dir).and_then(|_| fs::create_dir_all(&resources)) {
        eprintln!("bundle: could not create '{}': {e}", app.display());
        process::exit(74);
    }
    let exe = macos_dir.join(name);
    if let Err(e) = fs::copy(bin, &exe) {
        eprintln!("bundle: could not place the binary: {e}");
        process::exit(74);
    }
    // ray-daw #478: las librerías dinámicas del proyecto (`[app.macos] frameworks`) van a
    // `Contents/Frameworks`, ANTES de firmar: la firma del `.app` las cubre y la notaría las ve.
    if !frameworks.is_empty() {
        let dest = app.join("Contents/Frameworks");
        if let Err(e) = fs::create_dir_all(&dest) {
            eprintln!("bundle: could not create '{}': {e}", dest.display());
            process::exit(74);
        }
        for lib in frameworks {
            let Some(file_name) = lib.file_name() else { continue };
            if let Err(e) = fs::copy(lib, dest.join(file_name)) {
                eprintln!("bundle: could not copy the library '{}' ([app.macos] frameworks): {e}", lib.display());
                process::exit(74);
            }
        }
    }
    let mut icon_key = String::new();
    if let Some(icon) = icon {
        match make_icns(Path::new(icon), &resources.join("icon.icns")) {
            Ok(()) => icon_key = "  <key>CFBundleIconFile</key><string>icon</string>\n".to_string(),
            Err(e) => eprintln!("bundle: warning: could not build the icon ({e}); continuing without it"),
        }
    }
    // M155: el copyright del panel About sale de `[app] copyright` del ray.toml.
    let copyright_key = copyright
        .map(|c| format!("\x20 <key>NSHumanReadableCopyright</key><string>{c}</string>\n"))
        .unwrap_or_default();
    // M370: `[app] opens` → CFBundleDocumentTypes (lo que Finder deja soltar sobre el icono).
    let document_types = document_types_plist(opens);
    // M209: `[app.plist]` + el permiso de red local por defecto, tal cual, en orden.
    let mut extra_keys = String::new();
    for (k, v) in extra {
        let value = match v {
            crate::manifest::PlistValue::Str(s) => format!("<string>{}</string>", plist_escape(s)),
            crate::manifest::PlistValue::Bool(true) => "<true/>".to_string(),
            crate::manifest::PlistValue::Bool(false) => "<false/>".to_string(),
            crate::manifest::PlistValue::Array(xs) => {
                let items: String = xs.iter().map(|x| format!("<string>{}</string>", plist_escape(x))).collect();
                format!("<array>{items}</array>")
            }
        };
        extra_keys.push_str(&format!("\x20 <key>{}</key>{value}\n", plist_escape(k)));
    }
    // `[app.plist] CFBundleDisplayName` manda si el proyecto ya lo declara (no se duplica la clave).
    let display = plist_escape(display);
    let display_key = if extra.iter().any(|(k, _)| k == "CFBundleDisplayName") {
        String::new()
    } else {
        format!("\x20 <key>CFBundleDisplayName</key><string>{display}</string>\n")
    };
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \x20 <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>\n\
         \x20 <key>CFBundlePackageType</key><string>APPL</string>\n\
         \x20 <key>CFBundleName</key><string>{display}</string>\n\
         {display_key}\
         \x20 <key>CFBundleExecutable</key><string>{name}</string>\n\
         \x20 <key>CFBundleIdentifier</key><string>{bundle_id}</string>\n\
         \x20 <key>CFBundleVersion</key><string>{version}</string>\n\
         \x20 <key>CFBundleShortVersionString</key><string>{version}</string>\n\
         \x20 <key>NSHighResolutionCapable</key><true/>\n\
         {icon_key}\
         {copyright_key}\
         {extra_keys}\
         {document_types}\
         \x20 <key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/></dict>\n\
         </dict>\n</plist>\n"
    );
    if let Err(e) = fs::write(app.join("Contents/Info.plist"), plist) {
        eprintln!("bundle: could not write Info.plist: {e}");
        process::exit(74);
    }
    // M249: firma real (+ notarización) si hay identidad; ad-hoc si no.
    sign_and_notarize_macos(&app, signing);
    println!("ok: bundle '{}'", app.display());
}

/// El "bundle" de Linux: un directorio con el binario + el lanzador `.desktop` (el `Exec=` va
/// ABSOLUTO — un .desktop con ruta relativa no funciona desde un lanzador; para instalarlo,
/// copiarlo a ~/.local/share/applications ajustando la ruta si se mueve el directorio).
fn bundle_linux(out_dir: &Path, name: &str, display: &str, icon: Option<&str>, opens: &[String], bin: &Path) {
    let dir = out_dir.join(name);
    let _ = fs::remove_dir_all(&dir);
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("bundle: could not create '{}': {e}", dir.display());
        process::exit(74);
    }
    let exe = dir.join(name);
    if let Err(e) = fs::copy(bin, &exe) {
        eprintln!("bundle: could not place the binary: {e}");
        process::exit(74);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
    }
    let abs = dir.canonicalize().unwrap_or_else(|_| dir.clone());
    let mut icon_line = String::new();
    if let Some(icon) = icon {
        let dest = dir.join("icon.png");
        match fs::copy(icon, &dest) {
            Ok(_) => icon_line = format!("Icon={}/icon.png\n", abs.display()),
            Err(e) => eprintln!("bundle: warning: could not copy the icon ({e}); continuing without it"),
        }
    }
    // M370: `[app] opens` → `MimeType=` (el menú «Abrir con» y el arrastre en los escritorios
    // freedesktop) y `%F` en `Exec=` para recibir las rutas como argumentos.
    let mime_line = desktop_mime_line(opens);
    let exec_args = if opens.is_empty() { "" } else { " %F" };
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName={display}\nExec={}/{name}{exec_args}\n{icon_line}{mime_line}Terminal=false\nCategories=Utility;\n",
        abs.display()
    );
    if let Err(e) = fs::write(dir.join(format!("{name}.desktop")), desktop) {
        eprintln!("bundle: could not write the .desktop launcher: {e}");
        process::exit(74);
    }
    // #119 (ray-sublime): el `.desktop` lleva la ruta ABSOLUTA de esta máquina; quien descomprime
    // el bundle en otro sitio lo arregla con `install.sh` (reescribe `Exec=`/`Icon=` a su
    // ubicación real y lo registra en ~/.local/share/applications). `std/update` hace lo mismo al
    // instalar una actualización.
    let install = linux_install_script(name);
    let install_path = dir.join("install.sh");
    if fs::write(&install_path, install).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&install_path, fs::Permissions::from_mode(0o755));
        }
    }
    println!("ok: bundle '{}'", dir.display());
}

/// Los subsistemas que `--without` (CLI y `[native] without` del ray.toml) acepta. M396 (rayplay #169):
/// UNA lista, la misma en la validación, en `ray build --help` y en la fila de REFERENCE (lo vigila
/// `without_list_is_the_same_in_help_and_reference`).
pub(crate) const RT_SUBSYSTEMS: &[&str] = &["crypto", "tls", "sqlite", "regex", "bigint", "qr", "deflate", "keychain", "unicode", "charset", "watch", "audio", "ui", "process", "mimalloc", "ahash", "fibers"];

/// #119 (ray-sublime): el `install.sh` del bundle de Linux — reescribe `Exec=`/`Icon=` del `.desktop` a
/// la ubicación real y lo registra en `~/.local/share/applications`. M393 (medido en la VM): el `sed`
/// de `Exec=` conserva los ARGUMENTOS (` %F` de `[app] opens`): antes sustituía la línea entera. Pura.
fn linux_install_script(name: &str) -> String {
    format!(
        "#!/bin/sh\n# Installs the {name} launcher for the current user, pointing at this directory.\nset -e\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\nchmod 755 \"$here/{name}\"\nsed -e \"s|^Exec=[^ ]*|Exec=$here/{name}|\" -e \"s|^Icon=.*|Icon=$here/icon.png|\" \"$here/{name}.desktop\" > \"$here/{name}.desktop.tmp\"\nmv \"$here/{name}.desktop.tmp\" \"$here/{name}.desktop\"\nmkdir -p \"$HOME/.local/share/applications\"\ncp \"$here/{name}.desktop\" \"$HOME/.local/share/applications/\"\necho \"installed: $HOME/.local/share/applications/{name}.desktop -> $here/{name}\"\n"
    )
}

/// §80b: el AppIcon del proyecto iOS — un appiconset de TAMAÑO ÚNICO (1024, "single size":
/// Xcode 14+ genera el resto), vía sips. Best-effort: sin icono válido, la app compila igual.
/// M324 (ray808 #14): ¿le falta a la librería preservada algún símbolo que el shell generado llama?
/// Devuelve el primero ausente; `None` si están todos o si `nm` no está (no se puede saber → callar).
fn preserved_lib_missing_symbol(lib: &Path) -> Option<&'static str> {
    // Los símbolos del runtime que el shell iOS referencia, del más reciente al más antiguo.
    const SHELL_SYMBOLS: &[&str] = &["ray_ui_open_background", "ray_ui_will_terminate", "ray_ui_shell_capabilities", "ray_ui_scheme_open", "ray_ui_push_event", "ray_ui_set_handlers", "ray_start"];
    let out = process::Command::new("nm").arg("-gU").arg(lib).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    SHELL_SYMBOLS.iter().copied().find(|sym| !text.contains(&format!(" T _{sym}")))
}

/// M447 (pepa #334): el color `LaunchBackground` del catálogo (`[ios] background`, con la variante
/// oscura de `background_dark` si la hay): la pantalla de arranque y la vista bajo la página.
/// pepa #525: también el `AccentColor` de `[app] accent` / `accent_dark`.
/// `true` si quedó escrito (el proyecto cablea el catálogo).
fn write_ios_catalog_color(proj: &Path, name: &str, light: &str, dark: Option<&str>) -> bool {
    let comps = |hex: &str| {
        let h = &hex[1..];
        format!(
            "\"color-space\": \"srgb\", \"components\": {{ \"alpha\": \"1.000\", \"red\": \"0x{}\", \"green\": \"0x{}\", \"blue\": \"0x{}\" }}",
            &h[0..2].to_uppercase(),
            &h[2..4].to_uppercase(),
            &h[4..6].to_uppercase()
        )
    };
    let mut colors = format!("    {{ \"idiom\": \"universal\", \"color\": {{ {} }} }}", comps(light));
    if let Some(d) = dark {
        colors.push_str(&format!(
            ",\n    {{ \"idiom\": \"universal\", \"appearances\": [{{ \"appearance\": \"luminosity\", \"value\": \"dark\" }}], \"color\": {{ {} }} }}",
            comps(d)
        ));
    }
    let set = proj.join(format!("Shell/Assets.xcassets/{name}.colorset"));
    let ok = fs::create_dir_all(&set).is_ok()
        && fs::write(set.join("Contents.json"), format!("{{\n  \"colors\": [\n{colors}\n  ],\n  \"info\": {{ \"author\": \"xcode\", \"version\": 1 }}\n}}\n")).is_ok()
        && fs::write(proj.join("Shell/Assets.xcassets/Contents.json"), "{\n  \"info\": { \"author\": \"xcode\", \"version\": 1 }\n}\n").is_ok();
    if !ok {
        eprintln!("bundle: warning: could not write the {name} color; continuing without it");
    }
    ok
}

/// M447 (pepa #331): los archivos de `[ios] sounds` / `[android] sounds` resueltos contra la raíz
/// del proyecto; uno que no exista es error (un sonido ausente se descubriría en el teléfono).
/// pepa #345: el NOMBRE del archivo admite `*` (`"tones/*.wav"`), y en iOS se avisa de lo que el
/// sistema no reproduciría (más de 30 s, o un formato que no es caf/aiff/wav).
fn resolve_sound_files(spec: Option<(&PathBuf, &[String])>, key: &str) -> Vec<PathBuf> {
    let Some((root, list)) = spec else { return Vec::new() };
    let mut stems: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for s in list {
        let files = match expand_sound_pattern(root, s) {
            Ok(files) => files,
            Err(e) => {
                eprintln!("bundle: {key}: {e}");
                process::exit(66);
            }
        };
        for p in files {
            // Dos archivos con el mismo nombre (sin extensión) serían el mismo recurso: error aquí, no en aapt/Xcode.
            let stem = p.file_stem().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
            if stems.contains(&stem) {
                eprintln!("bundle: {key}: two sounds named '{stem}' (the name without extension must be unique)");
                process::exit(66);
            }
            stems.push(stem);
            if key.starts_with("[ios]")
                && let Some(w) = ios_sound_warning(&p)
            {
                eprintln!("[bundle] warning: {key}: '{}' {w}", p.strip_prefix(root).unwrap_or(&p).display());
            }
            out.push(p);
        }
    }
    out
}

/// Una entrada de `sounds`: una ruta, o un patrón con `*` en el nombre del archivo (no en los
/// directorios). Los resultados van ordenados; un patrón sin coincidencias es error.
/// Las extensiones que un comodín de `sounds` toma por sonido (una ruta literal no se filtra).
const SOUND_EXTENSIONS: &[&str] = &["caf", "aiff", "aif", "wav", "m4a", "mp3", "ogg"];

fn expand_sound_pattern(root: &Path, entry: &str) -> Result<Vec<PathBuf>, String> {
    let rel = Path::new(entry);
    let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if rel.parent().is_some_and(|d| d.to_string_lossy().contains('*')) {
        return Err(format!("'{entry}': `*` is only allowed in the file name, not in a directory"));
    }
    if !name.contains('*') {
        let p = root.join(rel);
        return if p.is_file() { Ok(vec![p]) } else { Err(format!("'{entry}' is not a file (relative to the project root)")) };
    }
    let dir = root.join(rel.parent().unwrap_or(Path::new("")));
    let mut found: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| format!("'{entry}': {}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.file_name().is_some_and(|n| wildcard_match(&name, &n.to_string_lossy())))
        // Un comodín recoge SONIDOS: ni ocultos (`.DS_Store`) ni un README que viva al lado.
        .filter(|p| {
            let hidden = p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
            let audio = p.extension().is_some_and(|e| SOUND_EXTENSIONS.contains(&e.to_string_lossy().to_lowercase().as_str()));
            !hidden && audio
        })
        .collect();
    found.sort();
    if found.is_empty() { Err(format!("'{entry}' matches no file")) } else { Ok(found) }
}

/// `*` = cualquier tramo (también vacío); el resto, literal.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if text.len() < first.len() + last.len() || !text.starts_with(first) || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// pepa #345: lo que iOS no reproduciría como sonido de notificación — un formato que no es
/// caf/aiff/wav, o más de 30 s — y por lo que pondría el sonido por defecto sin decir nada.
fn ios_sound_warning(path: &Path) -> Option<String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !matches!(ext.as_str(), "caf" | "aiff" | "aif" | "wav") {
        return Some("is not a .caf, .aiff or .wav file: iOS would play the default notification sound instead".to_string());
    }
    let secs = if ext == "wav" { fs::read(path).ok().and_then(|b| wav_seconds(&b)) } else { None }.or_else(|| afinfo_seconds(path))?;
    (secs > 30.0).then(|| format!("is {secs:.0} s long: iOS plays notification sounds of 30 s at most (it would play the default sound instead)"))
}

/// La duración de un WAV (RIFF): tamaño del chunk `data` / bytes por segundo del chunk `fmt `.
fn wav_seconds(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut pos, mut byte_rate, mut data_len) = (12usize, None, None);
    while pos + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        match &bytes[pos..pos + 4] {
            b"fmt " if pos + 20 <= bytes.len() => byte_rate = Some(u32::from_le_bytes(bytes[pos + 16..pos + 20].try_into().ok()?)),
            b"data" => data_len = Some(size.min(bytes.len().saturating_sub(pos + 8))),
            _ => {}
        }
        pos += 8 + size + (size & 1);
    }
    match (byte_rate, data_len) {
        (Some(rate), Some(len)) if rate > 0 => Some(len as f64 / rate as f64),
        _ => None,
    }
}

/// La duración según `afinfo` (macOS, donde se genera el proyecto de Xcode); `None` si no está.
fn afinfo_seconds(path: &Path) -> Option<f64> {
    let out = process::Command::new("afinfo").arg(path).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("estimated duration:"))?;
    line.split(':').nth(1)?.trim().split_whitespace().next()?.parse().ok()
}

/// M458 (pepa #416): el programa que aplana un PNG — lo compone sobre un fondo y lo escribe
/// sin canal alfa (`image.encode_png_rgb`). Corre en la VM, como `ray release`.
const FLATTEN_ICON_RAY: &str = r#"import std/image;
import std/fs;

fn main() -> int {
    let a = args();
    let img = match (fs.read_file_bytes(a[0])) {
        Result.Ok(data) => match (image.decode_png(data)) {
            Result.Ok(i) => i,
            Result.Err(e) => { eprint(e); return 1; },
        },
        Result.Err(e) => { eprint(e); return 1; },
    };
    match (image.encode_png_rgb(img, parse_int(a[1]).unwrap_or(16777215))) {
        Result.Ok(png) => match (fs.write_file_bytes(a[0], png)) {
            Result.Ok(_) => 0,
            Result.Err(e) => { eprint(e); 1 },
        },
        Result.Err(e) => { eprint(e); 1 },
    }
}
"#;

/// M458 (pepa #416): App Store Connect rechaza un icono de 1024 con canal alfa, aunque todos
/// sus píxeles sean opacos, y `ray bundle` copiaba el PNG tal cual. Si lo tiene, se compone
/// sobre `background` (`[ios] background`, o blanco) y se reescribe sin alfa. `false` si no se
/// pudo (el llamador avisa; el icono queda como estaba).
fn flatten_icon_alpha(png: &Path, background: u32) -> bool {
    let has_alpha = process::Command::new("sips")
        .args(["-g", "hasAlpha"])
        .arg(png)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("hasAlpha: yes"))
        .unwrap_or(false);
    if !has_alpha {
        return true;
    }
    let script = png.with_extension("flatten.ray");
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ray"));
    let ok = fs::write(&script, FLATTEN_ICON_RAY).is_ok()
        && process::Command::new(exe)
            .arg("run")
            .arg(&script)
            .arg("--")
            .arg(png)
            .arg(background.to_string())
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    let _ = fs::remove_file(&script);
    ok
}

/// `true` si el catálogo quedó escrito (y el proyecto puede cablearlo).
fn write_ios_appicon(proj: &Path, icon: &Path, background: u32) -> bool {
    let set = proj.join("Shell/Assets.xcassets/AppIcon.appiconset");
    let resized = fs::create_dir_all(&set).is_ok()
        && process::Command::new("sips")
            .args(["-z", "1024", "1024"])
            .arg(icon)
            .arg("--out")
            .arg(set.join("icon_1024.png"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    if resized && !flatten_icon_alpha(&set.join("icon_1024.png"), background) {
        eprintln!("bundle: warning: the app icon has an alpha channel and could not be flattened; App Store Connect rejects it (use an opaque PNG without alpha)");
    }
    let ok = resized
        && fs::write(
            set.join("Contents.json"),
            "{\n  \"images\": [{ \"filename\": \"icon_1024.png\", \"idiom\": \"universal\", \"platform\": \"ios\", \"size\": \"1024x1024\" }],\n  \"info\": { \"author\": \"xcode\", \"version\": 1 }\n}\n",
        )
        .is_ok()
        && fs::write(
            proj.join("Shell/Assets.xcassets/Contents.json"),
            "{\n  \"info\": { \"author\": \"xcode\", \"version\": 1 }\n}\n",
        )
        .is_ok();
    if !ok {
        eprintln!("bundle: warning: could not build the app icon; continuing without it");
        let _ = fs::remove_dir_all(proj.join("Shell/Assets.xcassets"));
    }
    // M324 (ray808 #15): el pbxproj lo cablea (fase Resources + ASSETCATALOG_COMPILER_APPICON_NAME).
    ok
}

/// M160: los `ic_launcher.png` multi-densidad del proyecto Android, vía sips (precedente
/// make_icns). Best-effort con gate honesto: sin sips (host no-mac) o con cualquier resize
/// fallido devuelve None — el llamador NO declara `android:icon` (aapt rompería el build con
/// el mipmap ausente) y avisa. Icono legacy v1 (Android 8+ lo enmascara a círculo); el
/// adaptive de capas queda diferido (IDEAS §80b).
const ANDROID_DENSITIES: &[(u32, &str)] =
    &[(48, "mdpi"), (72, "hdpi"), (96, "xhdpi"), (144, "xxhdpi"), (192, "xxxhdpi")];

fn make_android_mipmaps(icon: &Path, work: &Path) -> Option<Vec<(&'static str, PathBuf)>> {
    if !icon.is_file() {
        eprintln!("bundle: warning: icon not found: {}; continuing without it", icon.display());
        return None;
    }
    let mut out = Vec::new();
    for (px, density) in ANDROID_DENSITIES {
        let dst = work.join(format!("ic_launcher_{density}.png"));
        let ok = process::Command::new("sips")
            .args(["-z", &px.to_string(), &px.to_string()])
            .arg(icon)
            .arg("--out")
            .arg(&dst)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("bundle: warning: could not build the launcher icon (needs sips, macOS); continuing without it");
            return None;
        }
        out.push((*density, dst));
    }
    Some(out)
}

/// Un `.icns` desde un PNG, vía las herramientas del sistema: `sips -z` genera el iconset (los
/// NOMBRES son exactos — iconutil los exige) e `iconutil` lo compila. ray-daw #452: un `.icns`
/// ya hecho se copia tal cual y un `.iconset` (una carpeta con un PNG por tamaño) se compila sin
/// reescalar nada — así el icono puede llevar una versión simplificada en 16 y 32 px.
fn make_icns(icon: &Path, out_icns: &Path) -> Result<(), String> {
    let ext = icon.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "iconset" {
        if !icon.is_dir() {
            return Err(format!("iconset not found: {}", icon.display()));
        }
        return run_iconutil(icon, out_icns);
    }
    if !icon.is_file() {
        return Err(format!("icon not found: {}", icon.display()));
    }
    if ext == "icns" {
        return fs::copy(icon, out_icns).map(|_| ()).map_err(|e| format!("could not copy {}: {e}", icon.display()));
    }
    let set = std::env::temp_dir().join(format!("ray_iconset_{}.iconset", process::id()));
    let _ = fs::remove_dir_all(&set);
    fs::create_dir_all(&set).map_err(|e| e.to_string())?;
    const SIZES: &[(u32, &str)] = &[
        (16, "icon_16x16.png"),
        (32, "icon_16x16@2x.png"),
        (32, "icon_32x32.png"),
        (64, "icon_32x32@2x.png"),
        (128, "icon_128x128.png"),
        (256, "icon_128x128@2x.png"),
        (256, "icon_256x256.png"),
        (512, "icon_256x256@2x.png"),
        (512, "icon_512x512.png"),
        (1024, "icon_512x512@2x.png"),
    ];
    for (px, file) in SIZES {
        let st = process::Command::new("sips")
            .args(["-z", &px.to_string(), &px.to_string()])
            .arg(icon)
            .arg("--out")
            .arg(set.join(file))
            .output()
            .map_err(|e| format!("sips: {e}"))?;
        if !st.status.success() {
            return Err(format!("sips failed on {file}"));
        }
    }
    let r = run_iconutil(&set, out_icns);
    let _ = fs::remove_dir_all(&set);
    r
}

/// Compila un `.iconset` a `.icns` con `iconutil` (macOS).
fn run_iconutil(set: &Path, out_icns: &Path) -> Result<(), String> {
    let st = process::Command::new("iconutil")
        .args(["-c", "icns"])
        .arg(set)
        .arg("-o")
        .arg(out_icns)
        .output()
        .map_err(|e| format!("iconutil: {e}"))?;
    if !st.status.success() {
        return Err(format!("iconutil failed: {}", String::from_utf8_lossy(&st.stderr).trim()));
    }
    Ok(())
}

fn cmd_build(args: &[String]) {
    // `--templates-only [ruta...]` (M99): compila los `.ray.html` y termina, SIN chequear ni compilar
    // el programa. Es el reemplazo del subcomando `ray build --templates-only`: la compilación de templates es un paso
    // del build, no un comando de usuario (DESIGN.md §88.4). A diferencia de la regeneración
    // automática de `run`/`build`/`test` —que es incremental por mtime—, esta **fuerza** la
    // regeneración de todos: es el escape para cuando cambia el GENERADOR (p. ej. al actualizar `ray`)
    // y los mtimes no reflejan que el `.ray` de salida quedó obsoleto. Sin rutas, escanea la raíz del
    // proyecto (o el directorio actual si no hay `ray.toml`).
    if args.iter().any(|a| a == "--templates-only") {
        let paths: Vec<String> = args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .cloned()
            .collect();
        build_templates(&paths);
        return;
    }
    // `--native [-o <salida>] [--release]` (P2.b): transpila a Rust y lo compila con rustc → binario
    // nativo. El resto de flags/archivo se pasan igual; el archivo es el primer no-flag.
    let native = args.iter().any(|a| a == "--native");
    // M270: `ray check` (flag interno): un módulo sin `main` se verifica como módulo.
    let check_only = args.iter().any(|a| a == "--check-only");
    let release = args.iter().any(|a| a == "--release");
    // `--fast` (H6): aritmética de int ENVOLVENTE (wrapping) en vez de checked — renuncia a la paridad
    // de overflow con la VM a cambio del último tramo de rendimiento (div/mod por cero siguen chequeados).
    let fast = args.iter().any(|a| a == "--fast");
    // M273 (raystream [13]): `--no-stubs` convierte el aviso de funciones fuera del subconjunto nativo
    // (stubs que panican al llamarse) en un ERROR de build: para quien no quiera minas en runtime.
    // M346 (rayauth R20): en `--release` el aviso es error salvo `--allow-stubs`.
    let stubs = StubPolicy::from_args(args);
    // Fibras (arco de concurrencia nativa, jul 2026): la concurrencia del binario nativo corre sobre
    // el scheduler M:N de fibras (corosensei + reactor kqueue/epoll) POR DEFECTO — decisión tomada
    // tras F5 (banco en red real: techo +16 % sobre hilo-por-tarea, 14 hilos / 8 MB donde el modelo
    // viejo levantaba uno por conexión) y F4 (TLS/UDP cubiertos). Escape: `--without fibers` recupera
    // el hilo-por-tarea (y es lo que exige la vía rustc pelada, que no puede traer corosensei). El
    // flag `--fibers` se acepta por compatibilidad (hoy es el default); combinarlo con el escape es
    // contradictorio → error. Ver docs/diseno-concurrencia-nativa.md.
    let fibers_flag = args.iter().any(|a| a == "--fibers");
    // `--lib` (§80b): emite una LIBRERÍA estática con la entrada C `ray_start()` en vez de un
    // binario — lo que un shell móvil (o cualquier host C) linkea. Exige --native.
    let lib_mode = args.iter().any(|a| a == "--lib");
    // rayffi #216: `--cpu <nombre>` (`native` = la CPU de esta máquina) fija `target-cpu`. Sin él, el
    // binario es portable a toda máquina del target (antes `--release` usaba la CPU del host y un
    // runner virtualizado sin las extensiones de la base rompía ring al compilar).
    let cpu_arg = args.iter().position(|a| a == "--cpu").and_then(|i| args.get(i + 1)).cloned();
    set_native_cpu(cpu_arg.clone());
    // M231: `--devtools` hornea el inspector del webview en el binario (decisión de build).
    if args.iter().any(|a| a == "--devtools") {
        crate::transpile::set_native_devtools(true);
    }
    let output = args.iter().position(|a| a == "-o").and_then(|i| args.get(i + 1)).cloned();
    // `--target <triple>` (P2.b, H20): cross-compilation. Se pasa tal cual a rustc/cargo (el usuario debe
    // tener el target instalado: `rustup target add <triple>`).
    let target = args.iter().position(|a| a == "--target").and_then(|i| args.get(i + 1)).cloned();
    // `--without <lista>` (P2.b): excluye subsistemas con-crate (crypto/tls/sqlite/mimalloc/ahash) del
    // binario nativo. Un subsistema de USO (crypto/…) excluido cae en un stub que panica; `mimalloc` (N1) y
    // `ahash` (N2) — siempre-on sin detección de uso — excluidos vuelven al malloc del sistema / al HashMap
    // std. El binario compila por la vía rápida (rustc pelado, sin cargo/red) solo si no queda NINGUNA
    // feature — es decir, hoy exige `--without mimalloc,ahash`. Escape para builds herméticos/cross/policy.
    // Se UNE a la política estable del proyecto (`[native] without` en ray.toml).
    // Cada exclusión rastrea su ORIGEN (`--without` de CLI vs `ray.toml`) para que un typo apunte al sitio
    // que hay que corregir: un error en un ray.toml versionado afecta a todo el equipo.
    let without_arg = args.iter().position(|a| a == "--without").and_then(|i| args.get(i + 1)).cloned();
    // `--embed <dirs>` (M147): directorios de assets a HORNEAR en el binario nativo (lista
    // separada por comas, relativa a la raíz del proyecto). Se UNE a `[native] embed` del
    // ray.toml (la política versionada); mismo rastreo de origen que `--without`.
    let embed_arg = args.iter().position(|a| a == "--embed").and_then(|i| args.get(i + 1)).cloned();
    let mut exclude: Vec<(String, &'static str)> = without_arg
        .as_deref()
        .map(|s| s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(|p| (p.to_string(), "--without")).collect())
        .unwrap_or_default();
    // Une la política del ray.toml ([native] without): la exclusión versionada con el repo + la ad-hoc de
    // CLI. `load_manifest` sale con error si el ray.toml está mal formado; `None` = sin proyecto (solo CLI).
    // `ray check` en un proyecto que declara `[native]` comprueba también el subconjunto nativo.
    let native_project = check_only && load_manifest().is_some_and(|m| m.has_native);
    if native || native_project {
        if let Some(m) = load_manifest() {
            for dep in m.native_without {
                if !exclude.iter().any(|(d, _)| d == &dep) {
                    exclude.push((dep, "ray.toml"));
                }
            }
        }
    }
    // Valida los nombres (CLI + ray.toml) fail-fast, como `ray add`. El mensaje nombra el origen del typo.
    // M146: `audio` faltaba desde M145 (el help/docs lo anunciaban y la validación lo rechazaba
    // con exit 64) — entra junto a `ui`.
    for (dep, origin) in &exclude {
        if !RT_SUBSYSTEMS.contains(&dep.as_str()) {
            eprintln!(
                "unknown subsystem in {origin}: '{dep}' (valid: {})",
                RT_SUBSYSTEMS.join(", ")
            );
            process::exit(64);
        }
    }
    let exclude: Vec<String> = exclude.into_iter().map(|(d, _)| d).collect();
    // M173 excluía `watch` solo en targets Windows (el gate de M169 rechazaba cualquier programa
    // que importara `std/fs`); desde M181 `ray_runtime::watch` compila en Windows y ya no hace falta.
    // Resolución del modo fibras: default ON; `--without fibers` lo apaga; ambos a la vez es un
    // contrasentido (fail-fast, como los typos de subsistema). En un target sin poller propio
    // (Windows: el reactor es kqueue/epoll) se apaga solo, con aviso — el hilo-por-tarea sigue
    // siendo el respaldo completo.
    let fibers = {
        let without_fibers = exclude.iter().any(|d| d == "fibers");
        if fibers_flag && without_fibers {
            eprintln!("--fibers and '--without fibers' contradict each other; pick one");
            process::exit(64);
        }
        // M168: sin `--target`, el target efectivo es el HOST. M182: en Windows las fibras corren
        // sobre el reactor WSAPoll — pero solo en x86_64: corosensei no tiene backend para
        // AArch64-Windows, y ahí se apagan solas, con aviso (hilo-por-tarea, el respaldo completo).
        fibers_for_target(target.as_deref(), without_fibers)
    };
    let file = args
        .iter()
        .find(|a| {
            !a.starts_with('-')
                && Some(a.as_str()) != output.as_deref()
                && Some(a.as_str()) != without_arg.as_deref()
                && Some(a.as_str()) != target.as_deref()
                && Some(a.as_str()) != embed_arg.as_deref()
                && Some(a.as_str()) != cpu_arg.as_deref()
        })
        .map(String::as_str)
        // raymcp #306: `ray check .` / `ray build app/` = el proyecto de ese directorio.
        .filter(|f| !adopt_project_dir(f));
    // M360 (rayauth R36): `ray check` de un paquete-librería verifica cada módulo como módulo.
    if check_only
        && file.is_none()
        && let Some(m) = load_manifest()
        && is_library_package(&m)
    {
        eprintln!("checking {} v{} (library package)", m.name, m.version);
        if !m.dependencies.is_empty()
            && let Err(e) = crate::deps::ensure(&m)
        {
            eprintln!("error resolving dependencies: {e}");
            process::exit(65);
        }
        for module in library_modules(&m.root) {
            let path = module.to_string_lossy().into_owned();
            let (mut program, locate, multi) = load_and_locate(&path);
            let has_main = program.functions.iter().any(|f| f.name == "main");
            check_or_exit_mode(&mut program, &locate, multi, has_main);
            println!("ok: '{path}' compiles");
        }
        return;
    }
    let path = resolve_entry(file, true);
    let (mut program, locate, multi) = load_and_locate(&path);
    let require_main = !check_only || program.functions.iter().any(|f| f.name == "main");
    check_or_exit_mode(&mut program, &locate, multi, require_main);
    if !require_main {
        // M270: un módulo sin `main` no se compila a bytecode (no hay entrada); verificado = listo.
        println!("ok: '{path}' compiles (module without main)");
        return;
    }
    if check_only && (native || native_project) {
        // Solo avisa (o sale con 65 si la política prohíbe stubs); la comprobación sigue abajo.
        check_native_subset(&program, &exclude, fibers, stubs, release);
    } else if native {
        run_frontend_build(&path); // M263
        let embed = collect_embed(&path, embed_arg.as_deref());
        configure_native_app_info(&path); // M247
        build_native(&path, output.as_deref(), release, &exclude, target.as_deref(), fast, stubs, fibers, &embed, lib_mode);
        return;
    }
    if lib_mode {
        eprintln!("--lib requires --native (a static library is a native artifact)");
        process::exit(64);
    }
    match compiler::compile_program(&program) {
        Ok(_) => println!("ok: '{path}' compiles"),
        Err(mut e) => {
            let (source, name, local, col, len) = locate(e.line, e.col, 1);
            e.line = local;
            e.col = col;
            let head = if multi { format!("[{}] {}", name, e) } else { e.to_string() };
            eprintln!("{}", diagnostic::render(&source, local, col, len, &head));
            process::exit(65);
        }
    }
}

/// rayffi #216: la CPU de `--cpu` (`target-cpu` de rustc); `None` = la base del target (portable).
static NATIVE_CPU: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn set_native_cpu(cpu: Option<String>) {
    *NATIVE_CPU.lock().unwrap() = cpu;
}

fn native_cpu() -> Option<String> {
    NATIVE_CPU.lock().unwrap().clone()
}

/// La etiqueta del tier que imprime `ok: native binary …`.
fn build_tier(release: bool, target: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if release {
        parts.push("release: opt3+lto".to_string());
    }
    if let Some(c) = native_cpu() {
        parts.push(format!("cpu: {c}"));
    }
    if let Some(t) = target {
        parts.push(format!("target: {t}"));
    }
    if parts.is_empty() { String::new() } else { format!(" ({})", parts.join(", ")) }
}

/// `ray build --native [--release]` (P2.b, transpilar-a-Rust): transpila el programa **ya chequeado** a
/// Rust, lo escribe a un `.rs` temporal y lo compila con rustc → binario nativo. El nombre por defecto es
/// el *stem* del archivo de entrada en el directorio actual; `-o <ruta>` lo cambia. Requiere `rustc` en el
/// PATH. El programa se re-carga/re-chequea aquí (barato) para no cambiar la firma de `cmd_build`.
///
/// **Tiers de optimización** (elegidos por medición — ver PERFORMANCE.md §P2 fase 33):
/// - por defecto: `-O` (opt-level=2). Compila rápido (~0.2 s) y PORTABLE; el mejor equilibrio para dev.
/// - `--release`: `opt-level=3 + lto=fat + codegen-units=1`. ~10 % más rápido en cargas de
///   asignación/Map (nada en cómputo puro, ya óptimo), a cambio de ~9× de tiempo de compilación. Portable
///   a toda máquina del target; `--cpu native` añade `target-cpu=native` (rayffi #216: antes iba siempre). PGO se **descartó** (sin ganancia
///   medible + alta complejidad).
#[allow(clippy::too_many_arguments)] // la firma refleja los flags de `ray build --native`
/// M169: los subsistemas del runtime nativo que no existen en Windows (sus módulos en
/// M182/M183: ¿van las fibras en este build? `without_fibers` las apaga siempre; si no, dependen
/// del target efectivo (`--target` o el host): en Windows solo x86_64 tiene backend de corrutinas
/// (corosensei), y en los demás Windows se apagan solas, con aviso — el hilo-por-tarea es el
/// respaldo completo. Compartida por `ray build --native` y `ray bundle`.
fn fibers_for_target(target: Option<&str>, without_fibers: bool) -> bool {
    let triple = target.map(str::to_string).unwrap_or_else(host_triple);
    let no_fibers_target = triple.contains("windows") && !triple.starts_with("x86_64");
    if no_fibers_target && !without_fibers {
        eprintln!("note: fibers are not available on {triple} (no coroutine backend for this architecture); building with the thread-per-task model");
    }
    !without_fibers && !no_fibers_target
}

/// El triple del HOST, tal como lo escribiría rustup (`aarch64-pc-windows-msvc`, `x86_64-apple-darwin`…):
/// el target efectivo de un build nativo sin `--target`. De él cuelgan las decisiones por SO y
/// arquitectura (M182: las fibras de Windows son solo x86_64; M183: clang para `ring` en ARM64).
///
/// **M184**: lo dice `rustc -vV`, no la arquitectura de ESTE proceso. Un `ray.exe` x86_64 corriendo
/// emulado en Windows ARM64 (hoy no publicamos asset arm64-msvc) creía compilar para x86_64 mientras
/// el `rustc` nativo compilaba para `aarch64-pc-windows-msvc`: las comprobaciones previas miraban el
/// target equivocado y el build moría minutos después dentro de un build script. Se consulta una vez
/// (el proceso no cambia de rustc a media ejecución) y el cálculo por `env::consts` queda de respaldo.
pub fn host_triple() -> String {
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOST.get_or_init(|| rustc_host_triple().unwrap_or_else(fallback_host_triple)).clone()
}

/// El triple que reporta el `rustc` con el que se compilará (RAY_RUSTC → PATH → toolchain privada).
fn rustc_host_triple() -> Option<String> {
    let out = crate::toolchain::command("rustc")?.arg("-vV").output().ok()?;
    out.status.success().then(|| parse_rustc_host(&String::from_utf8_lossy(&out.stdout)))?
}

/// La línea `host: <triple>` de `rustc -vV`. Pura para testearla sin rustc.
fn parse_rustc_host(vv: &str) -> Option<String> {
    vv.lines()
        .find_map(|l| l.strip_prefix("host:"))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Respaldo si no hay rustc a mano: SO de este binario + arquitectura de la MÁQUINA.
fn fallback_host_triple() -> String {
    let (arch, os) = (crate::toolchain::machine_arch(), std::env::consts::OS);
    match os {
        "windows" => format!("{arch}-pc-windows-msvc"),
        "macos" => format!("{arch}-apple-darwin"),
        "ios" => format!("{arch}-apple-ios"),
        "android" => format!("{arch}-linux-android"),
        _ => format!("{arch}-unknown-{os}"),
    }
}

/// `ray-runtime` son `cfg(unix)`), con el mismo mensaje que la VM devuelve en runtime. Recibe las
/// features que el transpilador pidió y devuelve las que no compilarían. Pura para testearla.
fn native_unsupported_on_windows(rt_features: &[&str]) -> Vec<&'static str> {
    // M175: `process` compila en Windows (ray_runtime::process tiene su variante); ya no es hueco.
    // M177: `ui` compila en Windows (headless; las ventanas reales devuelven el `Err` de la VM).
    // M178: `audio` compila en Windows (WASAPI). M181: `watch` también (notify sobre
    // ReadDirectoryChangesW). La lista queda VACÍA: se conserva como red (y su test) por si un
    // subsistema futuro volviera a ser solo-unix.
    const GAPS: &[(&str, &str)] = &[];
    GAPS.iter()
        .filter(|(feature, _)| rt_features.contains(feature))
        .map(|(_, message)| *message)
        .collect()
}

/// Devuelve la ruta del artefacto REALMENTE escrito: en Windows no coincide con lo pedido (M186 le
/// añade la extensión que el SO exige), y `ray bundle` necesita el nombre de verdad para empaquetar.
fn build_native(path: &str, output: Option<&str>, release: bool, exclude: &[String], target: Option<&str>, fast: bool, stubs: StubPolicy, fibers: bool, embed: &[(String, String)], lib_mode: bool) -> String {
    // M309 (findings #55): `-o dir/app` con `dir` inexistente fallaba AL FINAL, tras compilar entero,
    // con «could not copy the binary» (parecía de permisos). El directorio se crea antes de nada.
    if let Some(out) = output
        && let Some(parent) = Path::new(out).parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
        && let Err(e) = fs::create_dir_all(parent)
    {
        eprintln!("native build: cannot create the output directory '{}': {e}", parent.display());
        process::exit(65);
    }
    let (mut program, locate, multi) = load_and_locate(path);
    check_or_exit(&mut program, &locate, multi);
    build_native_checked(&program, path, output, release, exclude, target, fast, stubs, fibers, embed, lib_mode)
}

/// Lista las funciones fuera del subconjunto nativo (nombre + motivo + posición) y, si la política
/// las prohíbe, sale con 65. Lo comparten el build nativo y `ray check` (`label` = quién habla).
fn report_stubs(label: &str, stubbed: &[(String, String)], stubs: StubPolicy, release: bool) {
    if stubbed.is_empty() {
        return;
    }
    eprintln!(
        "{label}: warning: {} function(s) not supported in the native subset — emitted as stubs \
         that panic if called at runtime:",
        stubbed.len()
    );
    for (name, reason) in stubbed {
        eprintln!("  · {name}: {reason}");
    }
    if stubs.forbids(release) {
        let why = if stubs == StubPolicy::Forbid {
            "--no-stubs".to_string()
        } else {
            "a release build does not ship stubs (pass --allow-stubs to accept the runtime panic)".to_string()
        };
        eprintln!("{label}: {why}: refusing to emit stubs (fix or avoid the functions above)");
        process::exit(65);
    }
}

/// ray-sublime #584: `ray check --native`, y `ray check` a secas en un proyecto que declara
/// `[native]`. Transpila sin compilar (milisegundos, sin rustc) y avisa de las funciones que un
/// build nativo dejaría como stub: el aviso llega al comprobar, no al ejecutar el binario. Con
/// `--release` o `--no-stubs` es un error, como en el build.
fn check_native_subset(program: &crate::ast::Program, exclude: &[String], fibers: bool, stubs: StubPolicy, release: bool) {
    match crate::transpile::transpile_entry(program, exclude, false, fibers, &[], false) {
        Ok(t) => report_stubs("native check", &t.stubbed, stubs, release),
        Err(e) => {
            eprintln!("native check: {e}");
            process::exit(65);
        }
    }
}

/// M312 (findings #66): la mitad de `build_native` que parte de un programa YA cargado y chequeado —
/// compartida con `ray test --native`, que sintetiza el `main` de cada suite como AST (no hay
/// archivo que cargar). Devuelve la ruta del binario; sale del proceso si el build falla.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_native_checked(program: &crate::ast::Program, path: &str, output: Option<&str>, release: bool, exclude: &[String], target: Option<&str>, fast: bool, stubs: StubPolicy, fibers: bool, embed: &[(String, String)], lib_mode: bool) -> String {
    let transpiled = match crate::transpile::transpile_entry(program, exclude, fast, fibers, embed, lib_mode) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("native build: {e}");
            process::exit(65);
        }
    };
    // AVISO de stubs (H7): funciones cuyo cuerpo cayó fuera del subconjunto se emitieron como stub que
    // panica. El binario compila, pero llamarlas aborta → sin este aviso el "ok" ocultaría una divergencia
    // en runtime. Se listan (nombre + motivo) para que el usuario sepa qué NO se soporta.
    report_stubs("native build", &transpiled.stubbed, stubs, release);
    // M169 (docs/windows.md W2): en Windows, los subsistemas cuyo módulo de ray-runtime es
    // `cfg(unix)` no COMPILAN — antes el usuario veía un backtrace de rustc en vez del mensaje que la
    // VM da en runtime. Se comprueba aquí, antes de generar nada, con el target EFECTIVO (host si no
    // hay `--target`).
    let for_windows = target.map_or(cfg!(windows), |t| t.contains("windows"));
    if for_windows {
        let gaps = native_unsupported_on_windows(&transpiled.rt_features);
        if !gaps.is_empty() {
            eprintln!(
                "native build: this program uses subsystems that are not available on Windows yet \
                 (the VM reports the same error at runtime):"
            );
            for gap in gaps {
                eprintln!("  · {gap}");
            }
            eprintln!("(see docs/windows.md for the status of each subsystem)");
            process::exit(69); // EX_UNAVAILABLE
        }
    }
    // Nombre de salida: `-o` > el `name` del ray.toml del proyecto (si la entrada ES la del
    // proyecto, como Cargo) > el stem del archivo de entrada (archivo suelto).
    let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("a");
    let out_bin = output.map(String::from).unwrap_or_else(|| {
        let entry_dir = match Path::new(path).parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        Manifest::load(entry_dir)
            .ok()
            .flatten()
            .filter(|m| canon(&m.entry_path()) == canon(Path::new(path)))
            .map(|m| m.name)
            .unwrap_or_else(|| stem.to_string())
    });
    // M186: en Windows el nombre pedido no basta — sin `.exe` el archivo no se ejecuta. Se decide
    // por el target EFECTIVO, así que cruzar a Windows desde macOS/Linux también produce un `.exe`.
    let out_bin = ensure_windows_extension(out_bin, for_windows, lib_mode);
    // **Bifurcación bajo demanda** (P2.b, docs/transpilador-nativo.md §4.5): sin features de `ray-runtime`
    // → `rustc` pelado, rápido y sin red. Con features → un proyecto Cargo generado que enlaza `ray-runtime`
    // (mismo código que la VM). N1/N2: como `mimalloc` y `ahash` van POR DEFECTO, el camino común hoy es el
    // Cargo (con la caché compartida ~/.ray/native-cache, se compilan una vez por máquina); `--without
    // mimalloc,ahash` (sin otros subsistemas) recupera el rustc pelado.
    // §80b: el modo lib va SIEMPRE por Cargo (el [lib] crate-type vive en el manifiesto
    // generado; un staticlib por rustc pelado no amortiza otra rama).
    if transpiled.rt_features.is_empty() && !lib_mode {
        build_native_rustc(&transpiled.source, stem, &out_bin, release, target);
    } else {
        build_native_cargo(&transpiled.source, &transpiled.rt_features, path, stem, &out_bin, release, target, lib_mode);
    }
    out_bin
}

/// M346 (rayauth R20): qué hacer con las funciones que caen fuera del subconjunto nativo. `Auto` es
/// la política por defecto: en un build de desarrollo se emiten stubs que panican al llamarse (con el
/// aviso); en `--release` —y en todo `ray bundle`, que es release— el aviso es un ERROR: un servidor
/// en producción no debe llevar una mina en una ruta poco usada. `--no-stubs` fuerza el error también
/// en dev; `--allow-stubs` recupera los stubs en release.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StubPolicy {
    Auto,
    Forbid,
    Allow,
}

impl StubPolicy {
    /// Lee `--no-stubs` / `--allow-stubs` de los argumentos (`Auto` si no hay ninguno).
    pub(crate) fn from_args(args: &[String]) -> StubPolicy {
        if args.iter().any(|a| a == "--no-stubs") {
            StubPolicy::Forbid
        } else if args.iter().any(|a| a == "--allow-stubs") {
            StubPolicy::Allow
        } else {
            StubPolicy::Auto
        }
    }

    fn forbids(self, release: bool) -> bool {
        match self {
            StubPolicy::Forbid => true,
            StubPolicy::Allow => false,
            StubPolicy::Auto => release,
        }
    }
}

/// M312 (findings #66): opciones del build nativo de `ray test --native`: la política estable del
/// proyecto (`[native] without` del ray.toml) y el modo fibras que le corresponde; sin `--target`
/// (las suites corren en el host) y con el perfil dev salvo `--release`.
pub(crate) struct NativeTestOptions {
    pub release: bool,
    exclude: Vec<String>,
    fibers: bool,
    stubs: StubPolicy,
}

pub(crate) fn native_test_options(release: bool, stubs: StubPolicy) -> NativeTestOptions {
    let exclude: Vec<String> = load_manifest().map(|m| m.native_without).unwrap_or_default();
    let without_fibers = exclude.iter().any(|d| d == "fibers");
    let fibers = fibers_for_target(None, without_fibers);
    NativeTestOptions { release, exclude, fibers, stubs }
}

/// M312: compila el programa de una suite (con su `main` sintético de despacho) a un binario en
/// `out_bin`. Los assets embebidos y el `[app]` salen del proyecto de la suite, como en `ray build`.
pub(crate) fn build_native_test_binary(program: &crate::ast::Program, suite_path: &str, out_bin: &str, opts: &NativeTestOptions) -> String {
    let embed = collect_embed(suite_path, None);
    configure_native_app_info(suite_path);
    crate::transpile::set_native_test_mode(true);
    let r = build_native_checked(program, suite_path, Some(out_bin), opts.release, &opts.exclude, None, false, opts.stubs, opts.fibers, &embed, false);
    crate::transpile::set_native_test_mode(false);
    r
}

/// M186: la extensión que Windows EXIGE en el nombre de salida — `.exe` para un binario, `.lib` para
/// el staticlib de `--lib`. Sin ella el archivo no es ejecutable: el Explorador abre el diálogo de
/// "elegir con qué abrir" y la consola no lo lanza. El nombre por defecto (el `name` del ray.toml o
/// el stem del fuente) nunca la lleva, y un `-o` casi nunca. Fuera de un target Windows no toca nada
/// (ahí la extensión no significa nada y `hello` es el nombre idiomático). Pura para testearla.
fn ensure_windows_extension(out: String, for_windows: bool, lib_mode: bool) -> String {
    let want = if lib_mode { "lib" } else { "exe" };
    let already = Path::new(&out).extension().is_some_and(|e| e.eq_ignore_ascii_case(want));
    if !for_windows || already {
        return out;
    }
    format!("{out}.{want}")
}

/// M147: reúne la tabla de assets a hornear: el `[native] embed` del ray.toml del ENTRY (no
/// del cwd; es el mismo ancla que usa la resolución en runtime) unido al `--embed` de la CLI.
/// Cada dir configurado debe EXISTIR (fail-fast nombrando el origen, como los typos de
/// `--without`); las claves salen del walker compartido con la VM (mismo espacio y orden).
fn collect_embed(entry: &str, embed_arg: Option<&str>) -> Vec<(String, String)> {
    // Canonicalizar ANTES de buscar el manifiesto: los ancestros de una ruta RELATIVA terminan
    // en "" (una raíz vacía que produce include_bytes! relativos — irresolubles desde el
    // proyecto Cargo generado en /tmp).
    let entry_dir = match Path::new(entry).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let entry_dir = entry_dir.canonicalize().unwrap_or(entry_dir);
    let manifest = Manifest::load(&entry_dir).ok().flatten();
    let mut dirs: Vec<(String, &'static str)> = embed_arg
        .map(|s| s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(|p| (p.to_string(), "--embed")).collect())
        .unwrap_or_default();
    if let Some(m) = &manifest {
        for d in &m.native_embed {
            if !dirs.iter().any(|(x, _)| x == d) {
                dirs.push((d.clone(), "ray.toml"));
            }
        }
        // M263: el build del frontend viaja embebido (`ray build`/`bundle` lo acaban de correr).
        if let Some(dist) = m.frontend.as_ref().and_then(|f| f.dist.as_deref())
            && !dirs.iter().any(|(x, _)| x == dist)
        {
            dirs.push((dist.to_string(), "ray.toml ([frontend] dist)"));
        }
    }
    let root = manifest.as_ref().map(|m| m.root.clone()).unwrap_or(entry_dir);
    let root = root.canonicalize().unwrap_or(root);
    for (d, origin) in &dirs {
        if !root.join(d).is_dir() {
            eprintln!("embed directory in {origin} does not exist: '{d}' (relative to '{}')", root.display());
            process::exit(64);
        }
    }
    let dir_names: Vec<String> = dirs.into_iter().map(|(d, _)| d).collect();
    let mut sources = Vec::new();
    if !dir_names.is_empty() {
        sources.push(crate::builtins::EmbedSource { root, dirs: dir_names, prefix: String::new(), flat: false });
    }
    // M367: los assets de cada dependencia, bajo su nombre.
    if let Some(m) = &manifest {
        sources.extend(dependency_embed_sources(m));
    }
    crate::builtins::embed_table(&sources)
        .into_iter()
        .map(|(key, p)| (key, p.to_string_lossy().into_owned()))
        .collect()
}

/// M367 (ray-ds #139): los orígenes de embed de las DEPENDENCIAS de `m` — cada paquete presente
/// en disco (`path:` o `.ray-deps/`) con `[native] embed` en su `ray.toml` entra al espacio embed
/// bajo su nombre: `ray_ds/assets/index.js`. Así un paquete lleva sus assets (un design system,
/// iconos, una página) sin que cada app los copie, igual bajo `ray run`, en el binario nativo y
/// en el bundle. Un dir declarado que no existe es un error del paquete (fail-fast, como en la
/// app). El `[frontend] dist` de una dependencia no cuenta: es de la app.
///
/// M369: el paquete web de una dependencia (`[web] package = "web"`) entra ENTERO y sin el nombre
/// de su dir bajo `node_modules/<nombre npm>/` (`node_modules/@ray-ds/elements/core.js`) — la
/// misma ruta que tiene en el disco de la app (`link_web_packages`) y en `ray://app/` (`std/ui`).
/// Si además figura en su `[native] embed`, no entra dos veces.
pub(crate) fn dependency_embed_sources(m: &Manifest) -> Vec<crate::builtins::EmbedSource> {
    let mut sources = Vec::new();
    for (name, dir) in crate::deps::dependency_packages(m) {
        let Ok(Some(dm)) = Manifest::load(&dir) else { continue };
        let root = dir.canonicalize().unwrap_or(dir);
        // Un paquete web roto se avisa y se omite (no se sirve): el programa puede no usarlo — p. ej.
        // las herramientas de un monorepo que GENERAN ese directorio y dependen del paquete.
        let web = crate::deps::web_package_of(&name, &root, &dm).unwrap_or_else(|e| {
            eprintln!("warning: {e} (the web package is skipped)");
            None
        });
        let web_dir = dm.web_package.clone().unwrap_or_default();
        let dirs: Vec<String> = dm.native_embed.iter().filter(|d| d.trim_matches('/') != web_dir).cloned().collect();
        for d in &dirs {
            if !root.join(d).is_dir() {
                eprintln!("embed directory in the ray.toml of dependency '{name}' does not exist: '{d}' (relative to '{}')", root.display());
                process::exit(64);
            }
        }
        if !dirs.is_empty() {
            sources.push(crate::builtins::EmbedSource { root: root.clone(), dirs, prefix: name, flat: false });
        }
        if let Some(w) = web {
            sources.push(crate::builtins::EmbedSource { root, dirs: vec![web_dir], prefix: format!("node_modules/{}", w.name), flat: true });
        }
    }
    sources
}

/// M369: enlaza los paquetes web de las dependencias en `node_modules/` de la app (para el
/// editor) y avisa una vez si el `.gitignore` del proyecto no lo excluye. Nunca falla el comando:
/// el enlace es para las herramientas, la app corre igual sin él. `warn_broken` avisa de los
/// paquetes web rotos (`ray fetch`/`update`; bajo `ray run` ya los avisó el embed).
pub(crate) fn link_web_packages(m: &Manifest, warn_broken: bool) {
    let (packages, errors) = crate::deps::web_packages(m);
    if warn_broken {
        for e in errors {
            eprintln!("warning: {e} (the web package is skipped)");
        }
    }
    if packages.is_empty() {
        return;
    }
    let first = !m.root.join("node_modules").exists();
    for note in crate::deps::link_web_packages(&m.root, &packages) {
        eprintln!("warning: {note}");
    }
    if first && !gitignore_excludes(&m.root, "node_modules") {
        eprintln!("note: ray linked the web packages of your dependencies in node_modules/ (for the editor); add `node_modules/` to .gitignore");
    }
}

/// ¿Excluye el `.gitignore` de `root` la entrada `name` (con o sin `/`)? Sin `.gitignore` se da por
/// excluida: el aviso es para quien versiona y se le olvidó la línea, no para quien no versiona.
fn gitignore_excludes(root: &Path, name: &str) -> bool {
    match fs::read_to_string(root.join(".gitignore")) {
        Ok(gi) => gi.lines().any(|l| l.trim().trim_matches('/') == name),
        Err(_) => true,
    }
}


/// Directorio de caché de builds nativos, PERSISTENTE entre sesiones (`~/.ray/native-cache/`, decidido en
/// docs/transpilador-nativo.md §3.3). Sobrevive a la purga de `/tmp` (macOS: 3 días sin uso; Linux: reboot)
/// → el target compartido (ring/rustls compilados una vez por máquina) NO se pierde periódicamente. Si no
/// hay HOME/USERPROFILE, cae al temporal (comportamiento anterior).
///
/// M437: `RAY_NATIVE_CACHE` la reubica. Lo usa la suite de tests del propio repo (`.cargo/config.toml`
/// → `target/ray-native-cache`) para que sus miles de programas de prueba no se mezclen con la caché
/// del usuario (y los limpie `cargo clean`); sirve también para CI o discos secundarios.
fn native_cache_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("RAY_NATIVE_CACHE").filter(|d| !d.is_empty()) {
        // Absoluta SIEMPRE: cargo resuelve `CARGO_TARGET_DIR` contra SU cwd (el proyecto temporal) y
        // `ray` contra el suyo; una ruta relativa los haría discrepar (binario "no encontrado").
        let dir = PathBuf::from(dir);
        return if dir.is_absolute() { dir } else { std::env::current_dir().map(|c| c.join(&dir)).unwrap_or(dir) };
    }
    match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(home) => Path::new(&home).join(".ray").join("native-cache"),
        None => std::env::temp_dir().join("ray_native_cache"),
    }
}

/// M437: días sin uso tras los que la poda retira los artefactos de un programa de la caché nativa.
const NATIVE_CACHE_MAX_AGE_DAYS: u64 = 7;
/// M437: programas distintos que la poda conserva como máximo por directorio de perfil, aunque sean
/// recientes (la suite de tests genera decenas por ejecución).
const NATIVE_CACHE_MAX_PROGRAMS: usize = 32;

/// M437: ¿es `name` el artefacto Cargo de un programa compilado por `ray build --native`?
/// Devuelve el pkg (`<stem>_<8 hex>`, el nombre que genera `build_native`). Los crates del runtime
/// (ring, rustls, ray_runtime…) no llevan ese sufijo y por tanto nunca se podan. Reconoce las tres
/// formas: el binario/`.d` (`<pkg>`, `<pkg>.d`), la lib (`lib<pkg>.a|.so|.lib`, `<pkg>.lib`) y las
/// entradas de `deps/`, `incremental/` y `.fingerprint/` (`<pkg>-<hash cargo>[.ext]`).
fn native_cache_program_pkg(name: &str) -> Option<String> {
    // `<pkg>` = `<stem>_xxxxxxxx` (el stem puede llevar `-` en el binario; en `deps/` cargo lo vuelve
    // `_`, por eso el grupo devuelto va SIEMPRE con `_`); después viene el final, `-<hash cargo>` o
    // una extensión. Se busca el PRIMER `_<8 hex>`
    // seguido de fin/`-`/`.`, de izquierda a derecha, para no confundir el hash con el de cargo.
    let bytes = name.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b != b'_' || i == 0 {
            continue;
        }
        let end = i + 9;
        if end > bytes.len() || !bytes[i + 1..end].iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        if end < bytes.len() && !matches!(bytes[end], b'-' | b'.') {
            continue;
        }
        // `lib<pkg>.a` / `lib<pkg>-<hash>.rlib` → el mismo grupo que `<pkg>`. (Un stem que empiece por
        // `lib` queda agrupado en dos mitades: la política es la misma para ambas, no importa.)
        let pkg = &name[..end];
        let pkg = pkg.strip_prefix("lib").filter(|rest| rest.len() > 9).unwrap_or(pkg);
        return Some(pkg.replace('-', "_"));
    }
    None
}

/// M437: poda de la caché nativa. Cargo nunca borra nada: cada programa (ruta canónica distinta → pkg
/// distinto, H14) dejaba para siempre sus objetos en `deps/`, su directorio `incremental/` y su
/// binario — 198 GB medidos en la máquina del autor, casi todo de fixtures de tests. Los artefactos de
/// un programa solo sirven mientras su fuente no cambie, así que retirarlos cuesta como mucho
/// recompilar ESE programa; las dependencias del runtime (lo caro) nunca se tocan.
///
/// Política, sin configuración: por cada directorio de perfil (`<caché>/{debug,release}` y
/// `<caché>/<triple>/{debug,release}`) se conservan los programas tocados en los últimos
/// [`NATIVE_CACHE_MAX_AGE_DAYS`] días, y de esos como mucho los [`NATIVE_CACHE_MAX_PROGRAMS`] más
/// recientes; `keep` (el pkg que se acaba de compilar) se conserva siempre. La edad es la mtime más
/// reciente de cualquiera de sus entradas → un build en curso de otro proceso (IDEAS: dos builds
/// simultáneos) es por definición reciente y no se poda. Solo lista directorios: milisegundos.
/// Devuelve cuántos programas retiró.
fn prune_native_cache(cache: &Path, keep: Option<&str>) -> usize {
    use std::collections::HashMap;
    use std::time::{Duration, SystemTime};
    let now = SystemTime::now();
    let max_age = Duration::from_secs(NATIVE_CACHE_MAX_AGE_DAYS * 24 * 3600);
    // Directorios de perfil: `<caché>/<perfil>` y `<caché>/<triple>/<perfil>`.
    let mut profiles: Vec<PathBuf> = Vec::new();
    let Ok(top) = fs::read_dir(cache) else { return 0 };
    for e in top.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name == "debug" || name == "release" {
            profiles.push(p);
        } else {
            for sub in ["debug", "release"] {
                let q = p.join(sub);
                if q.is_dir() {
                    profiles.push(q);
                }
            }
        }
    }
    let mut removed = 0;
    for profile in profiles {
        // pkg → (mtime más reciente, rutas que le pertenecen)
        let mut programs: HashMap<String, (SystemTime, Vec<PathBuf>)> = HashMap::new();
        let mut scan = |dir: &Path| {
            let Ok(rd) = fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Some(pkg) = native_cache_program_pkg(&name) else { continue };
                let mtime = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                let entry = programs.entry(pkg).or_insert((SystemTime::UNIX_EPOCH, Vec::new()));
                if mtime > entry.0 {
                    entry.0 = mtime;
                }
                entry.1.push(e.path());
            }
        };
        scan(&profile);
        for sub in ["deps", ".fingerprint"] {
            scan(&profile.join(sub));
        }
        // `incremental/` es peso muerto entero: los builds ya no son incrementales (CARGO_INCREMENTAL=0),
        // así que lo que haya ahí —de versiones anteriores de `ray`— se retira sin edad ni cupo.
        if let Ok(rd) = fs::read_dir(profile.join("incremental")) {
            for e in rd.flatten() {
                let _ = if e.path().is_dir() { fs::remove_dir_all(e.path()) } else { fs::remove_file(e.path()) };
            }
        }
        // `keep` llega como el pkg crudo de cargo (`my-app_1a2b3c4d`); los grupos van normalizados.
        let keep_group = keep.and_then(native_cache_program_pkg);
        let mut ranked: Vec<(String, SystemTime, Vec<PathBuf>)> =
            programs.into_iter().filter(|(pkg, _)| Some(pkg) != keep_group.as_ref()).map(|(k, (t, v))| (k, t, v)).collect();
        ranked.sort_by_key(|r| std::cmp::Reverse(r.1)); // más reciente primero
        let budget = NATIVE_CACHE_MAX_PROGRAMS.saturating_sub(usize::from(keep.is_some()));
        for (i, (_pkg, mtime, paths)) in ranked.into_iter().enumerate() {
            let stale = now.duration_since(mtime).is_ok_and(|age| age > max_age);
            if !stale && i < budget {
                continue;
            }
            for p in paths {
                let _ = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
            }
            removed += 1;
        }
    }
    removed
}

/// Tamaño en bytes de un árbol (para el informe de `ray clean`; recorre todo, solo se usa ahí).
fn dir_size(path: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(path) else { return 0 };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

/// `ray clean [--dry-run]` (M437): borra la caché de builds nativos (`~/.ray/native-cache` o
/// `RAY_NATIVE_CACHE`), tras informar de cuánto ocupa cada target. Es la salida manual: la poda
/// automática de [`prune_native_cache`] mantiene la caché acotada sin que nadie tenga que pensar en
/// ella, pero tras cambiar de versión de rustc, o cuando hace falta disco ya, esto la vacía entera.
/// El coste del siguiente `build --native` es recompilar las dependencias del runtime (minutos, una
/// vez por target). No toca `~/.ray/toolchain` ni `~/.ray/keys`.
fn cmd_clean(args: &[String]) {
    let (dry_run, rest) = take_flag_bool(args, "--dry-run");
    if let Some(extra) = rest.first() {
        if extra == "--help" || extra == "-h" {
            println!("usage: ray clean [--dry-run]\n  remove the native build cache ({}); --dry-run only reports its size", native_cache_dir().display());
            return;
        }
        eprintln!("ray clean: unknown argument '{extra}' (usage: ray clean [--dry-run])");
        process::exit(64);
    }
    let cache = native_cache_dir();
    if !cache.is_dir() {
        println!("native cache: {} (empty)", cache.display());
        return;
    }
    let mut total = 0u64;
    let mut rows: Vec<(String, u64)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&cache) {
        for e in rd.flatten() {
            let size = if e.path().is_dir() { dir_size(&e.path()) } else { e.metadata().map_or(0, |m| m.len()) };
            total += size;
            rows.push((e.file_name().to_string_lossy().into_owned(), size));
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.1));
    println!("native cache: {}", cache.display());
    for (name, size) in rows.iter().filter(|(_, s)| *s >= 1024 * 1024) {
        println!("  {:>10}  {name}", human_size(*size));
    }
    println!("  {:>10}  total", human_size(total));
    if dry_run {
        return;
    }
    // Guarda: solo se borra lo que cargo marcó como caché (`CACHEDIR.TAG` lo escribe en todo target
    // dir). Un `RAY_NATIVE_CACHE=$HOME/.ray` por error no puede llevarse la toolchain ni las claves.
    if !cache.join("CACHEDIR.TAG").is_file() {
        eprintln!("ray clean: {} does not look like a native build cache (no CACHEDIR.TAG); nothing removed", cache.display());
        process::exit(65);
    }
    if let Err(e) = fs::remove_dir_all(&cache) {
        eprintln!("ray clean: could not remove {}: {e}", cache.display());
        process::exit(74);
    }
    println!("ok: removed {} ({}); the next `ray build --native` recompiles the runtime dependencies", cache.display(), human_size(total));
}

/// Camino rápido: transpila a un `.rs` autocontenido y lo compila con `rustc` directo (sin Cargo). Para
/// programas que no usan ningún crate externo — el 90 % de los casos. `-O` (dev) / opt3+lto (release; `--cpu` añade target-cpu).
/// Coloca el binario recién construido en `out_bin` reemplazando el inode (`rename`) en vez de
/// sobrescribirlo in-place. Si el rename falla, el `.tmp` se limpia para no dejar artefactos.
fn replace_output_binary(tmp_bin: &str, out_bin: &str) -> std::io::Result<()> {
    std::fs::rename(tmp_bin, out_bin).inspect_err(|_| {
        let _ = std::fs::remove_file(tmp_bin);
    })
}

/// M330 D3/D3b: la **librería de desarrollo** para `target`, dejada en `out`: la toolchain
/// entera (loader, checker, VM, runtime; sin `interp` ni `ffi`) como staticlib (cdylib con los
/// símbolos JNI en Android) cuyo `ray_start` es `devlink::start_from_shell` — un reemplazo
/// directo de la librería del programa, el shell no cambia. Orden: `RAY_DEV_LIB` (un archivo
/// explícito) → compilarla desde el árbol de fuentes de esta toolchain (`CARGO_MANIFEST_DIR`
/// horneado; cargo la cachea) → el asset prebuilt de la release de esta versión
/// (`ray-dev-lib-<target>.tar.gz`, descargado a `~/.ray/dev-lib/<versión>/` una vez).
fn build_dev_lib(target: &str, out: &Path) {
    let android = target.contains("android");
    let file = if android { "libray_dev.so" } else { "libray_dev.a" };
    if let Some(explicit) = std::env::var_os("RAY_DEV_LIB") {
        let src = PathBuf::from(explicit);
        eprintln!("[bundle] development library from RAY_DEV_LIB: {}", src.display());
        if let Err(e) = fs::copy(&src, out) {
            eprintln!("bundle --dev: could not use RAY_DEV_LIB '{}': {e}", src.display());
            process::exit(74);
        }
        return;
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let has_source = fs::read_to_string(repo.join("Cargo.toml")).is_ok_and(|m| m.contains("name = \"raylang\""));
    if has_source {
        build_dev_lib_from_source(repo, target, out);
        return;
    }
    // Sin fuentes: el asset prebuilt de ESTA versión.
    let version = env!("CARGO_PKG_VERSION");
    let cache = match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(home) => Path::new(&home).join(".ray").join("dev-lib").join(version).join(target),
        None => std::env::temp_dir().join("ray-dev-lib").join(version).join(target),
    };
    let cached = cache.join(file);
    if !cached.is_file() {
        let asset = format!("ray-dev-lib-{target}.tar.gz");
        let url = format!("https://github.com/ray-language/raylang/releases/download/v{version}/{asset}");
        eprintln!("[bundle] downloading the development library for {target} ({url})");
        if let Err(e) = fs::create_dir_all(&cache) {
            eprintln!("bundle --dev: could not create '{}': {e}", cache.display());
            process::exit(74);
        }
        let archive = cache.join(&asset);
        if let Err(e) = sh_capture("curl", &["-sSfL", "-o", &archive.to_string_lossy(), &url], None) {
            eprintln!("bundle --dev: could not download the development library ({url}): {e}\n  (is there a release v{version} with that asset? or build `ray` from source, which compiles it locally)");
            process::exit(69);
        }
        if let Err(e) = sh_capture("tar", &["-xzf", &archive.to_string_lossy()], Some(&cache)) {
            eprintln!("bundle --dev: could not unpack '{asset}': {e}");
            process::exit(69);
        }
        let _ = fs::remove_file(&archive);
        if !cached.is_file() {
            eprintln!("bundle --dev: the asset '{asset}' does not contain {file}");
            process::exit(69);
        }
    }
    if let Err(e) = fs::copy(&cached, out) {
        eprintln!("bundle --dev: could not place '{}': {e}", cached.display());
        process::exit(74);
    }
}

/// El fuente Rust de la librería de desarrollo: `ray_start` → el enlace; en Android, además
/// los símbolos JNI que el shell resuelve por nombre (M156: definidos en el cdylib mismo, no
/// re-exportados de un rlib), delegando en `ray_runtime::ui::android_*` como el transpilador.
pub(crate) fn dev_lib_rust_source(android: bool) -> String {
    let mut src = String::from(
        "//! La librería de desarrollo de raylang (ray bundle --dev): el shell la enlaza en vez del\n\
         //! programa compilado; `ray_start` arranca el enlace con `ray dev --device`.\n\
         #[unsafe(no_mangle)]\n\
         pub extern \"C\" fn ray_start() -> i32 {\n\
         \x20   raylang::devlink::start_from_shell(None, None)\n\
         }\n",
    );
    if android {
        src.push_str(concat!(
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn JNI_OnLoad(vm: *mut std::ffi::c_void, _reserved: *mut std::ffi::c_void) -> i32 {\n",
            "    ray_runtime::ui::android_on_load(vm)\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_start(env: *mut std::ffi::c_void, class: *mut std::ffi::c_void) -> i32 {\n",
            "    ray_runtime::ui::android_init(env, class);\n",
            "    ray_start()\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_pushEvent(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, kind: *mut std::ffi::c_void, window: i64, tag: *mut std::ffi::c_void) {\n",
            "    ray_runtime::ui::android_push_event(env, kind, window, tag);\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeOpen(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, url: *mut std::ffi::c_void, method: *mut std::ffi::c_void, range: *mut std::ffi::c_void, if_none_match: *mut std::ffi::c_void) -> i64 {\n",
            "    ray_runtime::ui::android_scheme_open(env, url, method, range, if_none_match)\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeStatus(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) -> i32 {\n",
            "    ray_runtime::ui::android_scheme_status(h)\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeHeaders(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) -> *mut std::ffi::c_void {\n",
            "    ray_runtime::ui::android_scheme_headers(env, h)\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeRead(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) -> *mut std::ffi::c_void {\n",
            "    ray_runtime::ui::android_scheme_read(env, h)\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_schemeClose(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, h: i64) {\n",
            "    ray_runtime::ui::android_scheme_close(h)\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_capabilities(_env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, caps: i32) {\n",
            "    ray_runtime::ui::android_capabilities(caps)\n",
            "}\n",
            // M382: la respuesta del selector de archivos; M442: la de una petición genérica (std/notify).
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_pickResult(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, id: i64, paths: *mut std::ffi::c_void, err: *mut std::ffi::c_void) {\n",
            "    ray_runtime::ui::android_pick_result(env, id, paths, err)\n",
            "}\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_requestResult(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, id: i64, value: *mut std::ffi::c_void, err: *mut std::ffi::c_void) {\n",
            "    ray_runtime::ui::android_request_result(env, id, value, err)\n",
            "}\n",
            // M330 D5: el enlace recibido por el esquema URL del shell de desarrollo (el QR).
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn Java_org_raylang_shell_RayBridge_devLink(env: *mut std::ffi::c_void, _class: *mut std::ffi::c_void, url: *mut std::ffi::c_void) {\n",
            "    raylang::devlink::offer_link(&ray_runtime::ui::android_jstring(env, url));\n",
            "}\n",
        ));
    }
    src
}

/// Compila la librería de desarrollo desde el árbol de fuentes `repo` (ver [`build_dev_lib`]).
fn build_dev_lib_from_source(repo: &Path, target: &str, out: &Path) {
    let android = target.contains("android");
    let crate_type = if android { "cdylib" } else { "staticlib" };
    let proj = std::env::temp_dir().join(format!("ray_devlib_{}", process::id()));
    let write = |rel: &str, content: &str| {
        let p = proj.join(rel);
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(e) = fs::write(&p, content) {
            eprintln!("bundle --dev: could not write '{}': {e}", p.display());
            process::exit(65);
        }
    };
    let repo_toml = repo.to_string_lossy().replace('\\', "/");
    let runtime_toml = repo.join("crates").join("ray-runtime").to_string_lossy().replace('\\', "/");
    // `ray-runtime` va como dependencia DIRECTA (mismas features que arrastra `raylang`) para que
    // el cdylib de Android pueda nombrar `ray_runtime::ui::android_*` en sus wrappers JNI.
    write(
        "Cargo.toml",
        &format!(
            "[package]\nname = \"ray_dev_lib\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
             [lib]\nname = \"ray_dev\"\ncrate-type = [\"{crate_type}\"]\n\n\
             [dependencies]\nraylang = {{ path = \"{repo_toml}\", default-features = false, features = [\"sqlite\", \"net-tls\", \"regex\", \"watch\", \"unicode\", \"audio\", \"ui\", \"bigint\", \"deflate\", \"keychain\", \"charset\"] }}\n\
             ray-runtime = {{ path = \"{runtime_toml}\", default-features = false, features = [\"process\", \"ui\"] }}\n\n\
             [profile.release]\nopt-level = 3\ndebug = false\nstrip = true\n"
        ),
    );
    write("src/lib.rs", &dev_lib_rust_source(android));
    let _ = fs::copy(repo.join("Cargo.lock"), proj.join("Cargo.lock"));
    let target_dir = native_cache_dir();
    let Some(mut cmd) = crate::toolchain::command("cargo") else {
        eprintln!("bundle --dev: cargo not found");
        process::exit(65);
    };
    cmd.args(["build", "--release", "--target", target]).current_dir(&proj).env("CARGO_TARGET_DIR", &target_dir);
    let mut rustflags = String::from("-A warnings");
    if target.contains("apple-ios") {
        cmd.env("IPHONEOS_DEPLOYMENT_TARGET", crate::bundle_ios::IOS_DEPLOYMENT_TARGET);
    }
    if android {
        let Some(ndk_bin) = android_ndk_bin() else {
            eprintln!("bundle --dev: Android NDK not found — set ANDROID_NDK_HOME (or install it under $ANDROID_HOME/ndk/)");
            process::exit(64);
        };
        let arch = if target.starts_with("x86_64") { "x86_64" } else { "aarch64" };
        let clang = ndk_bin.join(format!("{arch}-linux-android24-clang"));
        let env_arch = format!("{arch}_linux_android");
        cmd.env(format!("CARGO_TARGET_{}_LINUX_ANDROID_LINKER", arch.to_uppercase()), &clang);
        cmd.env(format!("CC_{env_arch}"), &clang);
        cmd.env(format!("AR_{env_arch}"), ndk_bin.join("llvm-ar"));
        rustflags.push_str(" -C link-arg=-Wl,-z,max-page-size=16384");
    }
    cmd.env("RUSTFLAGS", rustflags);
    let status = cmd.status();
    let _ = fs::remove_dir_all(&proj);
    if !status.map(|s| s.success()).unwrap_or(false) {
        eprintln!("bundle --dev: the development library did not build for {target}");
        process::exit(65);
    }
    let file = if android { "libray_dev.so" } else { "libray_dev.a" };
    let built = target_dir.join(target).join("release").join(file);
    if let Err(e) = fs::copy(&built, out) {
        eprintln!("bundle --dev: could not place '{}': {e}", built.display());
        process::exit(74);
    }
}

/// M330 D3b: `ray dev-lib --target <triple> -o <archivo>` — construye la librería de desarrollo
/// (lo que `ray bundle --dev` hace por dentro). Lo usa el workflow de release para publicar el
/// asset prebuilt `ray-dev-lib-<target>.tar.gz` por plataforma móvil.
fn cmd_dev_lib(args: &[String]) {
    let target = args.iter().position(|a| a == "--target").and_then(|i| args.get(i + 1)).cloned();
    let out = args.iter().position(|a| a == "-o").and_then(|i| args.get(i + 1)).cloned();
    let (Some(target), Some(out)) = (target, out) else {
        eprintln!("usage: ray dev-lib --target <aarch64-apple-ios|aarch64-apple-ios-sim|aarch64-linux-android|x86_64-linux-android> -o <file>");
        process::exit(64);
    };
    build_dev_lib(&target, Path::new(&out));
    println!("ok: development library for {target} → {out}");
}

/// ray-daw #478: las carpetas `[native] link_dirs` del proyecto, absolutas (las que existen).
fn native_link_dirs() -> Vec<PathBuf> {
    load_manifest().map(|m| m.native_link_dirs.iter().map(|d| m.root.join(d)).filter(|d| d.is_dir()).collect()).unwrap_or_default()
}

/// ray-daw #478: con `[app.macos] frameworks`, el binario de macOS busca también en
/// `Contents/Frameworks` del `.app` (`@rpath/libx.dylib` como install name de la librería).
fn native_needs_frameworks_rpath(target: Option<&str>) -> bool {
    let for_macos = target.map_or(cfg!(target_os = "macos"), |t| t.contains("apple-darwin"));
    for_macos && load_manifest().is_some_and(|m| !m.app_macos_frameworks.is_empty())
}

fn build_native_rustc(rust: &str, stem: &str, out_bin: &str, release: bool, target: Option<&str>) {
    // El `.rs` temporal incluye el PID para que dos `ray build --native` CONCURRENTES (o con el mismo stem)
    // no colisionen sobre el mismo temporal.
    let rs_path = std::env::temp_dir().join(format!("ray_native_{stem}_{}.rs", process::id()));
    if let Err(e) = std::fs::write(&rs_path, rust) {
        eprintln!("native build: could not write the temporary Rust file: {e}");
        process::exit(65);
    }
    // Flags de rustc según el tier (`-A warnings` silencia los warnings de estilo del código generado).
    let cpu_flag = native_cpu().map(|c| format!("target-cpu={c}"));
    let mut flags: Vec<&str> = if release {
        vec!["-C", "opt-level=3", "-C", "lto=fat", "-C", "codegen-units=1", "-A", "warnings"]
    } else {
        vec!["-O", "-A", "warnings"]
    };
    if let Some(c) = &cpu_flag {
        flags.extend(["-C", c.as_str()]);
    }
    // M171: `rustc` resuelto por el orden RAY_RUSTC → PATH → toolchain privada (`src/toolchain.rs`).
    let Some(mut cmd) = crate::toolchain::command("rustc") else {
        eprintln!("native build: rustc not found (RAY_RUSTC, PATH, {})", crate::toolchain::home().display());
        eprintln!("{}", crate::toolchain::missing_hint("rustc"));
        process::exit(65);
    };
    cmd.args(&flags);
    // MISMA edition que el proyecto Cargo generado (edition 2024 en su Cargo.toml). Sin el flag, rustc
    // pelado caía a la 2015 → los dos caminos compilaban el MISMO Rust generado bajo reglas distintas
    // (p. ej. `gen` es keyword solo en 2024: un identificador podía pasar por un tier y romper por el otro).
    cmd.arg("--edition").arg("2024");
    // ray-daw #478: las carpetas `[native] link_dirs` del proyecto, para el `-l<lib>` de un extern.
    for dir in native_link_dirs() {
        // Sin `--release`, también como rpath: el binario de desarrollo encuentra la librería
        // donde se compiló. Un build de release no lleva rutas de esta máquina.
        if !release && cfg!(unix) {
            cmd.arg("-C").arg(format!("link-arg=-Wl,-rpath,{}", dir.display()));
        }
        cmd.arg("-L").arg(dir);
    }
    if native_needs_frameworks_rpath(target) {
        cmd.arg("-C").arg("link-arg=-Wl,-rpath,@executable_path/../Frameworks");
    }
    if let Some(t) = target {
        cmd.arg("--target").arg(t);
    }
    // Se compila a `<out>.tmp` y se renombra (IDEAS §77): sobrescribir IN-PLACE un binario existente
    // (mismo inode) invalida en macOS la caché de firma del kernel y el nuevo binario muere con SIGKILL
    // al exec. `rename` reemplaza el inode; y si el build falla, el binario anterior sigue intacto.
    let tmp_bin = format!("{out_bin}.tmp");
    let status = cmd.arg(&rs_path).arg("-o").arg(&tmp_bin).status();
    match status {
        Ok(s) if s.success() => {
            let _ = std::fs::remove_file(&rs_path); // build ok → no dejar el `.rs` temporal (sin fugas)
            if let Err(e) = replace_output_binary(&tmp_bin, out_bin) {
                eprintln!("native build: could not place the binary at '{out_bin}': {e}");
                process::exit(65);
            }
            let tier = build_tier(release, target);
            println!("ok: native binary '{out_bin}'{tier}");
        }
        Ok(s) => {
            // Falló: se CONSERVA el `.rs` y se nombra su ruta, para poder inspeccionar el Rust generado.
            eprintln!(
                "native build: rustc failed (code {}); generated Rust at {}",
                s.code().unwrap_or(-1),
                rs_path.display()
            );
            process::exit(65);
        }
        Err(e) => {
            eprintln!("native build: could not run rustc ({}): {e}", cmd.get_program().to_string_lossy());
            process::exit(65);
        }
    }
}

// Fuentes de `ray-runtime` INCRUSTADAS en el binario `ray` (como `prelude.ray`): al generar un proyecto
// Cargo se escriben tal cual → el runtime es EXACTAMENTE el de esta versión de `ray` (paridad con la VM por
// construcción), sin publicar el crate ni depender de red salvo la primera descarga de sus deps (ring…).
const RT_CARGO_TOML: &str = include_str!("../crates/ray-runtime/Cargo.toml");
const RT_LIB_RS: &str = include_str!("../crates/ray-runtime/src/lib.rs");
const RT_CRYPTO_RS: &str = include_str!("../crates/ray-runtime/src/crypto.rs");
const RT_BIGINT_RS: &str = include_str!("../crates/ray-runtime/src/bigint.rs"); // M195
const RT_CHARSET_RS: &str = include_str!("../crates/ray-runtime/src/charset.rs"); // M446
const RT_COLOR_RS: &str = include_str!("../crates/ray-runtime/src/color.rs"); // ray-elements #546
const RT_OWNER_AUTH_RS: &str = include_str!("../crates/ray-runtime/src/owner_auth.rs"); // ray-giftcard #566
const RT_MIDI_RS: &str = include_str!("../crates/ray-runtime/src/midi.rs"); // M464
const RT_B64_RS: &str = include_str!("../crates/ray-runtime/src/b64.rs"); // M380
const RT_KEYCHAIN_RS: &str = include_str!("../crates/ray-runtime/src/keychain.rs"); // M266
const RT_MD5_RS: &str = include_str!("../crates/ray-runtime/src/md5.rs"); // rayblob #282
const RT_FLOAT_FMT_RS: &str = include_str!("../crates/ray-runtime/src/float_fmt.rs"); // raysql #299
const RT_FFI_CALLBACK_RS: &str = include_str!("../crates/ray-runtime/src/ffi_callback.rs"); // IDEAS §131
const RT_LOCALE_RS: &str = include_str!("../crates/ray-runtime/src/locale.rs"); // M458 (pepa #418)
const RT_MEDIA_RS: &str = include_str!("../crates/ray-runtime/src/media.rs"); // M403
const RT_NOTIFY_RS: &str = include_str!("../crates/ray-runtime/src/notify.rs"); // M442
const RT_ALARM_RS: &str = include_str!("../crates/ray-runtime/src/alarm.rs"); // M448
const RT_DEFLATE_RS: &str = include_str!("../crates/ray-runtime/src/deflate.rs"); // M253
const RT_QR_RS: &str = include_str!("../crates/ray-runtime/src/qr.rs"); // M347
const RT_RSA_KEYGEN_RS: &str = include_str!("../crates/ray-runtime/src/rsa_keygen.rs"); // M348
const RT_TLS_RS: &str = include_str!("../crates/ray-runtime/src/tls.rs");
const RT_PQKX_RS: &str = include_str!("../crates/ray-runtime/src/pqkx.rs"); // DESIGN §532: TLS híbrido post-cuántico
const RT_SQLITE_RS: &str = include_str!("../crates/ray-runtime/src/sqlite.rs");
const RT_REGEX_RS: &str = include_str!("../crates/ray-runtime/src/regex.rs");
const RT_FIBERS_RS: &str = include_str!("../crates/ray-runtime/src/fibers.rs");
const RT_PROCESS_RS: &str = include_str!("../crates/ray-runtime/src/process.rs");
const RT_WATCH_RS: &str = include_str!("../crates/ray-runtime/src/watch.rs");
const RT_AUDIO_RS: &str = include_str!("../crates/ray-runtime/src/audio.rs");
const RT_UI_RS: &str = include_str!("../crates/ray-runtime/src/ui.rs");
const RT_X509_RS: &str = include_str!("../crates/ray-runtime/src/x509.rs");
const RT_UNICODE_RS: &str = include_str!("../crates/ray-runtime/src/unicode.rs");

/// Camino Cargo: el programa usa un subsistema con crate externo (cripto/…). Se genera un proyecto Cargo
/// temporal (`src/main.rs` + una copia de `ray-runtime` con las fuentes incrustadas) y se compila con
/// `cargo build`, activando SOLO las features detectadas. Un `CARGO_TARGET_DIR` compartido compila los
/// crates (ring…) una vez por máquina; builds siguientes solo recompilan `main.rs`.
/// M156: el directorio bin del toolchain LLVM del NDK. Orden: ANDROID_NDK_HOME →
/// $ANDROID_HOME/ndk/<mayor versión> → ~/Library/Android/sdk/ndk/<mayor>. El dir prebuilt es
/// `darwin-x86_64` también en Apple Silicon (binarios universales desde r25) y
/// `linux-x86_64` en Linux.
fn android_ndk_bin() -> Option<std::path::PathBuf> {
    let host = if cfg!(target_os = "macos") { "darwin-x86_64" } else { "linux-x86_64" };
    let from_root = |root: &Path| -> Option<std::path::PathBuf> {
        let bin = root.join("toolchains/llvm/prebuilt").join(host).join("bin");
        bin.is_dir().then_some(bin)
    };
    if let Ok(home) = env::var("ANDROID_NDK_HOME")
        && let Some(b) = from_root(Path::new(&home))
    {
        return Some(b);
    }
    let sdk = env::var("ANDROID_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let home = env::var("HOME").unwrap_or_default();
            Path::new(&home).join("Library/Android/sdk")
        });
    let ndk_dir = sdk.join("ndk");
    let mut versions: Vec<std::path::PathBuf> =
        std::fs::read_dir(&ndk_dir).ok()?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    versions.sort();
    versions.into_iter().rev().find_map(|v| from_root(&v))
}

#[allow(clippy::too_many_arguments)] // la firma refleja los flags de `ray build --native`
fn build_native_cargo(rust: &str, rt_features: &[&str], src_path: &str, stem: &str, out_bin: &str, release: bool, target: Option<&str>, lib_mode: bool) {
    // Nombre de paquete Cargo válido (letras/dígitos/`_`/`-`, no empieza por dígito): el stem saneado.
    let mut pkg: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    if pkg.is_empty() || pkg.chars().next().map_or(true, |c| c.is_ascii_digit()) {
        pkg.insert(0, 'p');
    }
    // H14: la caché de target es COMPARTIDA y persistente → el artefacto vive en `<caché>/<profile>/<pkg>`.
    // Con solo el stem, dos programas DISTINTOS llamados `prog.ray` (o `a.b.ray` vs `a_b.ray`, que el saneado
    // colapsa) compartirían la ruta: el build B pisa el binario y A copiaría el de B (carrera silenciosa de
    // corrección). El pkg incorpora un hash corto de la ruta CANÓNICA del fuente → artefactos disjuntos por
    // programa. (DefaultHasher no está garantizado entre versiones de Rust: si cambia, el coste es una
    // recompilación, nunca corrección.)
    {
        use std::hash::{Hash, Hasher};
        let canon = std::fs::canonicalize(src_path).unwrap_or_else(|_| std::path::PathBuf::from(src_path));
        let mut h = std::collections::hash_map::DefaultHasher::new();
        canon.hash(&mut h);
        pkg.push_str(&format!("_{:08x}", h.finish() as u32));
    }
    // M183 (RayDesk en Windows): las dependencias con build script del runtime — `mimalloc` (por
    // defecto), `ring` (tls/crypto) y `sqlite` — necesitan un compilador de C, y en Windows ARM64
    // `ring` compila su ensamblador con clang. Sin él, cargo fallaba tras MINUTOS de compilación
    // con un "failed to find tool clang" enterrado en el log: se comprueba antes, con el remedio.
    // M184: `triple` es el target EFECTIVO (`--target` o el host según rustc) — antes se deducía de
    // la arquitectura del propio `ray`, y un `ray` emulado saltaba esta comprobación entera.
    let triple = target.map(str::to_string).unwrap_or_else(host_triple);
    let needs_clang = {
        let c_features: Vec<&str> = rt_features.iter().copied().filter(|f| matches!(*f, "mimalloc" | "tls" | "crypto" | "sqlite")).collect();
        let needs_clang = triple.starts_with("aarch64")
            && triple.contains("windows")
            && c_features.iter().any(|f| matches!(*f, "tls" | "crypto"));
        if !c_features.is_empty() {
            let mut checks = vec![crate::toolchain::c_compiler(&triple, false)];
            if needs_clang {
                checks.push(crate::toolchain::c_compiler(&triple, true));
            }
            for r in checks {
                if let Err(how) = r {
                    eprintln!(
                        "native build: the runtime features [{}] need a C compiler for {triple} — {how}\n  (or leave them out: --without {})",
                        c_features.join(", "),
                        c_features.join(",")
                    );
                    process::exit(69);
                }
            }
        }
        needs_clang
    };
    let proj = std::env::temp_dir().join(format!("ray_native_{stem}_{}", process::id()));
    let write = |rel: &str, content: &str| -> std::io::Result<()> {
        let p = proj.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, content)
    };
    // Las features detectadas, como lista TOML (`"crypto", "tls"`).
    let feats: String = rt_features.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(", ");
    // `[workspace]` vacío: el proyecto es su PROPIA raíz de workspace (no hereda una ancestra por azar). Los
    // perfiles espejan los tiers de rustc: dev=opt2 (rápido), release=opt3+lto+cu1 (target-cpu vía RUSTFLAGS).
    // §80b (modo lib): [lib] staticlib con la fuente en src/lib.rs — el artefacto pasa a ser
    // `lib<pkg con -→_>.a` (un archive que un shell C/ObjC linkea).
    // M156: Android carga la lib con System.loadLibrary → cdylib (.so); el resto (iOS/host)
    // sigue en staticlib (.a que el shell linkea).
    let android = target.is_some_and(|t| t.contains("android"));
    let lib_section = if lib_mode {
        let crate_type = if android { "cdylib" } else { "staticlib" };
        format!("[lib]\nname = \"{pkg}\"\ncrate-type = [\"{crate_type}\"]\npath = \"src/lib.rs\"\n\n")
    } else {
        String::new()
    };
    let cargo_toml = format!(
        "[package]\nname = \"{pkg}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
         {lib_section}\
         [dependencies]\nray-runtime = {{ path = \"ray-runtime\", default-features = false, features = [{feats}] }}\n\n\
         [profile.dev]\nopt-level = 2\n\n[profile.release]\nopt-level = 3\nlto = \"fat\"\ncodegen-units = 1\n"
    );
    let src_rel = if lib_mode { "src/lib.rs" } else { "src/main.rs" };
    let files = [
        ("Cargo.toml", cargo_toml.as_str()),
        (src_rel, rust),
        ("ray-runtime/Cargo.toml", RT_CARGO_TOML),
        ("ray-runtime/src/lib.rs", RT_LIB_RS),
        ("ray-runtime/src/unicode.rs", RT_UNICODE_RS),
        ("ray-runtime/src/crypto.rs", RT_CRYPTO_RS),
        ("ray-runtime/src/bigint.rs", RT_BIGINT_RS),
        ("ray-runtime/src/charset.rs", RT_CHARSET_RS),
        ("ray-runtime/src/color.rs", RT_COLOR_RS),
        ("ray-runtime/src/owner_auth.rs", RT_OWNER_AUTH_RS),
        ("ray-runtime/src/midi.rs", RT_MIDI_RS),
        ("ray-runtime/src/b64.rs", RT_B64_RS),
        ("ray-runtime/src/keychain.rs", RT_KEYCHAIN_RS),
        ("ray-runtime/src/md5.rs", RT_MD5_RS),
        ("ray-runtime/src/float_fmt.rs", RT_FLOAT_FMT_RS),
        ("ray-runtime/src/ffi_callback.rs", RT_FFI_CALLBACK_RS),
        ("ray-runtime/src/locale.rs", RT_LOCALE_RS),
        ("ray-runtime/src/media.rs", RT_MEDIA_RS),
        ("ray-runtime/src/notify.rs", RT_NOTIFY_RS),
        ("ray-runtime/src/alarm.rs", RT_ALARM_RS),
        ("ray-runtime/src/deflate.rs", RT_DEFLATE_RS),
        ("ray-runtime/src/qr.rs", RT_QR_RS),
        ("ray-runtime/src/rsa_keygen.rs", RT_RSA_KEYGEN_RS),
        ("ray-runtime/src/tls.rs", RT_TLS_RS),
        ("ray-runtime/src/pqkx.rs", RT_PQKX_RS),
        ("ray-runtime/src/sqlite.rs", RT_SQLITE_RS),
        ("ray-runtime/src/regex.rs", RT_REGEX_RS),
        ("ray-runtime/src/fibers.rs", RT_FIBERS_RS), // sin efecto salvo feature `fibers` (cfg en lib.rs)
        ("ray-runtime/src/process.rs", RT_PROCESS_RS), // ídem: solo con la feature `process` (M100)
        ("ray-runtime/src/watch.rs", RT_WATCH_RS), // ídem: solo con la feature `watch` (M115.4)
        ("ray-runtime/src/audio.rs", RT_AUDIO_RS), // ídem: solo con la feature `audio` (M145)
        ("ray-runtime/src/ui.rs", RT_UI_RS), // ídem: solo con la feature `ui` (M146)
        ("ray-runtime/src/x509.rs", RT_X509_RS), // ídem: la arrastra `tls` (M124, tls_peer_cert)
    ];
    for (rel, content) in files {
        if let Err(e) = write(rel, content) {
            eprintln!("native build: could not write the Cargo project ({rel}): {e}");
            process::exit(65);
        }
    }
    // Caché de target COMPARTIDA entre builds y PERSISTENTE (`~/.ray/native-cache/`) → ring/rustls se
    // compilan una vez por máquina y no se pierden con la purga de /tmp.
    let target_dir = native_cache_dir();
    // Reproducibilidad (H20): las deps de ray-runtime son rangos (`0.23`/`0.17`) → sin un lock, dos builds
    // podrían resolver versiones distintas. Se PERSISTE el `Cargo.lock` resuelto en la caché y se reusa: los
    // builds siguientes en esta máquina fijan las MISMAS versiones (y se saltan la re-resolución).
    let cached_lock = target_dir.join("ray-native.Cargo.lock");
    // M171: con el vendor de la release instalado (`ray toolchain install`), el proyecto toma sus
    // crates del vendor y usa SU `Cargo.lock` (el que se resolvió al vendorizar: las versiones que
    // hay en el directorio) → build sin red. El lock cacheado solo aplica sin vendor: podría fijar
    // versiones que el vendor no contiene.
    let vendor = crate::toolchain::installed_vendor();
    if let Some(v) = &vendor {
        if let Err(e) = write(".cargo/config.toml", &crate::toolchain::vendor_cargo_config(v)) {
            eprintln!("native build: could not write the Cargo project (.cargo/config.toml): {e}");
            process::exit(65);
        }
        let _ = std::fs::copy(v.join("Cargo.lock"), proj.join("Cargo.lock"));
    } else if cached_lock.is_file() {
        let _ = std::fs::copy(&cached_lock, proj.join("Cargo.lock")); // proj ya existe (files escritos arriba)
    }
    // M171: `cargo` resuelto por el orden RAY_CARGO → PATH → toolchain privada (`src/toolchain.rs`).
    let Some(mut cmd) = crate::toolchain::command("cargo") else {
        eprintln!("native build: cargo not found (RAY_CARGO, PATH, {})", crate::toolchain::home().display());
        eprintln!("{}", crate::toolchain::missing_hint("cargo"));
        // N1/N2: mimalloc+ahash-por-defecto traen el camino Cargo al caso común; sin cargo aún se
        // puede compilar con rustc pelado excluyendo las features siempre-on (las de USO no: el
        // programa las necesita de verdad).
        if rt_features.iter().all(|f| *f == "mimalloc" || *f == "ahash" || *f == "fibers") {
            let list = rt_features.join(",");
            eprintln!("hint: or build without cargo (plain rustc) with: ray build --native --without {list}");
        }
        process::exit(65);
    };
    cmd.arg("build").current_dir(&proj).env("CARGO_TARGET_DIR", &target_dir);
    // M437: sin compilación incremental. El programa es UN `main.rs` generado que se compila una vez
    // por cambio del fuente; el incremental solo pagaba en rebuilds del mismo crate y a cambio dejaba
    // 25–30 MB por programa en `incremental/` para siempre (la mitad de la caché medida). Las deps
    // del runtime nunca fueron incrementales (cargo solo lo aplica al crate del workspace).
    cmd.env("CARGO_INCREMENTAL", "0");
    if let Some(t) = target {
        cmd.arg("--target").arg(t);
        // M309 (findings #45): los objetos C que compila el crate `cc` (ring: montgomery, aes,
        // curve25519…) toman `minos` del SDK instalado si nadie fija el deployment target —
        // 26.5 con Xcode 26.5 — y `ld` avisa al enlazar contra el proyecto (15.0); en un iPhone
        // más viejo la app puede no cargar. El MISMO valor que escribe el xcconfig generado.
        if t.contains("apple-ios") {
            cmd.env("IPHONEOS_DEPLOYMENT_TARGET", crate::bundle_ios::IOS_DEPLOYMENT_TARGET);
        }
    }
    // M156: toolchain del NDK inyectado por env — SIN cargo-ndk: el linker del target y el
    // CC/AR que usan los build scripts (ring/rusqlite/mimalloc) apuntan al clang/llvm-ar del
    // NDK. Android 15+ exige .so alineados a 16KB → flag de linker explícito.
    let mut extra_rustflags = String::new();
    if android {
        let Some(ndk_bin) = android_ndk_bin() else {
            eprintln!(
                "native build: Android NDK not found — set ANDROID_NDK_HOME (or install it \
                 under $ANDROID_HOME/ndk/, e.g. `sdkmanager \"ndk;27.2.12479018\"`)"
            );
            process::exit(64);
        };
        let t = target.unwrap_or_default();
        let arch = if t.starts_with("x86_64") { "x86_64" } else { "aarch64" };
        let clang = ndk_bin.join(format!("{arch}-linux-android24-clang"));
        let env_arch = format!("{arch}_linux_android");
        cmd.env(
            format!("CARGO_TARGET_{}_LINUX_ANDROID_LINKER", arch.to_uppercase()),
            &clang,
        );
        cmd.env(format!("CC_{env_arch}"), &clang);
        cmd.env(format!("AR_{env_arch}"), ndk_bin.join("llvm-ar"));
        extra_rustflags.push_str(" -C link-arg=-Wl,-z,max-page-size=16384");
    }
    // rayffi #216: `target-cpu` solo si se pide con `--cpu`; por defecto, la CPU base del target.
    if let Some(c) = native_cpu() {
        extra_rustflags.push_str(&format!(" -C target-cpu={c}"));
    }
    // ray-daw #478: `[native] link_dirs` y el rpath de `Contents/Frameworks`. Con
    // CARGO_ENCODED_RUSTFLAGS (separador 0x1f) una ruta con espacios llega entera a rustc.
    let mut flags: Vec<String> = format!("-A warnings{extra_rustflags}").split_whitespace().map(str::to_string).collect();
    for dir in native_link_dirs() {
        if !release && cfg!(unix) {
            flags.push("-C".to_string());
            flags.push(format!("link-arg=-Wl,-rpath,{}", dir.display()));
        }
        flags.push("-L".to_string());
        flags.push(format!("native={}", dir.display()));
    }
    if native_needs_frameworks_rpath(target) {
        flags.push("-C".to_string());
        flags.push("link-arg=-Wl,-rpath,@executable_path/../Frameworks".to_string());
    }
    if release {
        cmd.arg("--release");
    }
    cmd.env_remove("RUSTFLAGS").env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"));
    // M184: si el build necesita clang y está instalado fuera del PATH, se lo damos al hijo en vez
    // de rendirnos (`cc` lo busca por PATH; rustc localiza `link.exe` igual de solo).
    if let Some(bin) = crate::toolchain::augment_build_path(&mut cmd, needs_clang) {
        eprintln!("note: clang is off the PATH — adding {} for this build", bin.display());
    }
    match run_cargo_teeing(&mut cmd) {
        Ok((s, _log)) if s.success() => {
            let sub = if release { "release" } else { "debug" };
            // Con `--target`, cargo pone el artefacto en `target/<triple>/<profile>/…`. El
            // staticlib se llama `lib<pkg con -→_>.a` (calculado, jamás un glob: pkg lleva hash).
            // M168: el target efectivo decide la extensión — en Windows (host o `--target`) el
            // binario es `<pkg>.exe` y el staticlib `<pkg>.lib` (sin prefijo `lib`, convención msvc).
            let for_windows = target.map_or(cfg!(windows), |t| t.contains("windows"));
            let artifact = if lib_mode {
                if android {
                    format!("lib{}.so", pkg.replace('-', "_"))
                } else if for_windows {
                    format!("{}.lib", pkg.replace('-', "_"))
                } else {
                    format!("lib{}.a", pkg.replace('-', "_"))
                }
            } else if for_windows {
                format!("{pkg}.exe")
            } else {
                pkg.clone()
            };
            let produced = match target {
                Some(t) => target_dir.join(t).join(sub).join(&artifact),
                None => target_dir.join(sub).join(&artifact),
            };
            // Copia a `<out>.tmp` + rename, nunca in-place (IDEAS §77: SIGKILL en macOS al sobrescribir
            // el inode de un binario firmado).
            let tmp_bin = format!("{out_bin}.tmp");
            let copied = std::fs::copy(&produced, &tmp_bin).and_then(|_| replace_output_binary(&tmp_bin, out_bin));
            let _ = std::fs::copy(proj.join("Cargo.lock"), &cached_lock); // persiste el lock resuelto (H20)
            let _ = std::fs::remove_dir_all(&proj); // build ok → borrar el proyecto Cargo temporal (el binario
                                                    // ya vive en la caché compartida, no en `proj/target`)
            prune_native_cache(&target_dir, Some(&pkg)); // M437: la caché queda acotada (ver la función)
            if let Err(e) = copied {
                eprintln!("native build: could not copy the binary ({}): {e}", produced.display());
                process::exit(65);
            }
            let tier = build_tier(release, target);
            println!("ok: native binary '{out_bin}'{tier} [ray-runtime: {}]", rt_features.join("+"));
        }
        Ok((s, log)) => {
            // Falló: se CONSERVA el proyecto y se nombra su ruta, para inspeccionar el Rust generado.
            eprintln!(
                "native build: cargo failed (code {}); project at {}",
                s.code().unwrap_or(-1),
                proj.display()
            );
            // M184: red de seguridad de la comprobación previa — si el log delata una herramienta
            // que cargo no encontró, el remedio se dice AQUÍ, no se deja enterrado 200 líneas atrás.
            if let Some(hint) = native_failure_hint(&log, &triple) {
                eprintln!("hint: {hint}");
            }
            process::exit(65);
        }
        Err(e) => {
            eprintln!("native build: could not run cargo ({}): {e}", cmd.get_program().to_string_lossy());
            process::exit(65);
        }
    }
}

/// M184: lanza cargo **retransmitiendo su salida en vivo** y guardando a la vez su cola, para poder
/// traducir el fallo a un remedio sin que el usuario pierda el progreso. Con stderr por tubería cargo
/// apaga el color solo: se lo pedimos de vuelta cuando NUESTRO stderr sí es un terminal.
fn run_cargo_teeing(cmd: &mut process::Command) -> std::io::Result<(process::ExitStatus, String)> {
    use std::io::{BufRead, IsTerminal, Write};
    /// Líneas de cola que se guardan: de sobra para el error final de cargo y sus `Caused by`.
    const TAIL: usize = 600;
    if std::io::stderr().is_terminal() {
        cmd.arg("--color=always");
    }
    cmd.stderr(process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut kept: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    if let Some(err) = child.stderr.take() {
        let mut reader = std::io::BufReader::new(err);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let mut out = std::io::stderr();
            let _ = out.write_all(&line);
            let _ = out.flush();
            kept.push_back(String::from_utf8_lossy(&line).into_owned());
            if kept.len() > TAIL {
                kept.pop_front();
            }
        }
    }
    let status = child.wait()?;
    Ok((status, kept.into_iter().collect()))
}

/// M184: traduce el log de un build nativo fallido al remedio, cuando lo que falló fue una
/// herramienta ausente y no el programa del usuario. La comprobación previa (arriba) cubre lo que
/// sabemos enumerar; esto cubre lo que no. Pura —recibe log y target— para testearla.
fn native_failure_hint(log: &str, triple: &str) -> Option<String> {
    // ray-daw #478: la librería de un `extern` que el enlazador no encuentra. El error crudo
    // (`ld: library 'x' not found`) no dice dónde se le indica la carpeta.
    // Una librería del sistema o de la toolchain que falta (`System`, `gcc_s`, `unwind`…) no es
    // de ningún `extern`: mandar a `link_dirs` sería el remedio equivocado. Para esas no hay
    // pista (el error del enlazador ya nombra lo que falta).
    const TOOLCHAIN_LIBS: [&str; 27] = [
        "system", "c", "m", "gcc", "gcc_s", "gcc_eh", "unwind", "pthread", "dl", "rt", "util", "log", "iconv", "objc", "resolv", "c++", "c++abi", "stdc++",
        "msvcrt", "kernel32", "advapi32", "ws2_32", "userenv", "ntdll", "bcrypt", "user32", "ucrt",
    ];
    if let Some(lib) = missing_link_library(log).filter(|lib| !TOOLCHAIN_LIBS.contains(&lib.to_ascii_lowercase().as_str())) {
        return Some(format!(
            "the linker could not find the library '{lib}' (-l{lib}). If an `extern` block of the program names it: \
             when the project builds it, add its folder to `[native] link_dirs` in ray.toml; \
             when it is a system library, install its development files"
        ));
    }
    let missing = |tool: &str| log.contains(&format!("failed to find tool \"{tool}\""));
    if missing("clang") || missing("clang-cl") {
        return Some(format!(
            "cargo could not find clang (`ring` compiles its assembly with clang on {triple}): install \
             LLVM (`winget install LLVM.LLVM`); `ray toolchain status` shows what ray sees"
        ));
    }
    if missing("link") || log.contains("linker `link.exe` not found") {
        return Some(
            "cargo could not find the MSVC linker: install the Visual Studio Build Tools (C++ workload)"
                .to_string(),
        );
    }
    if missing("cl") || missing("cc") || log.contains("linker `cc` not found") {
        return Some(format!(
            "cargo could not find a C compiler for {triple} (the runtime's C dependencies — mimalloc, \
             ring, sqlite — need one); `ray toolchain status` shows what ray sees"
        ));
    }
    None
}

/// ray-daw #478: el nombre de la librería que el enlazador no encontró, leído del log de un build
/// nativo fallido. Reconoce los mensajes de: ld de Apple (`library 'x' not found`, antes
/// `library not found for -lx`), GNU ld (`cannot find -lx`), lld (`unable to find library -lx`),
/// mold (`library not found: x`), MSVC (`LNK1181: cannot open input file 'x.lib'`) y lld-link
/// (`could not open 'x.lib'`). `None` si no es ese fallo o no se reconoce el enlazador.
fn missing_link_library(log: &str) -> Option<String> {
    // El nombre llega hasta el primer carácter que no puede ser de una librería (`:`, comilla…).
    let name = |s: &str| -> Option<String> {
        let n: String = s.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+')).collect();
        (!n.is_empty()).then_some(n)
    };
    for line in log.lines() {
        // Una línea que casa pero de la que no sale un nombre (`cannot find -l:libfoo.a`) no
        // corta la búsqueda: se sigue con las demás.
        let found = if let Some(rest) = line.split("library '").nth(1) {
            // ld de Apple: el nombre va seguido justo de `' not found`.
            name(rest).filter(|n| rest[n.len()..].starts_with("' not found"))
        } else if let Some(rest) = ["library not found for -l", "cannot find -l", "unable to find library -l", "library not found: "].iter().find_map(|m| line.split(m).nth(1)) {
            name(rest)
        } else if line.contains("LNK1181") || line.contains("lld-link: error: could not open '") {
            // MSVC y lld-link: el archivo `.lib`, a veces con la ruta entera (`'C:\libs\x.lib'`).
            line.split("cannot open input file '").nth(1).or_else(|| line.split("could not open '").nth(1)).and_then(|rest| {
                let file = rest.split('\'').next().unwrap_or(rest).rsplit(['\\', '/']).next().unwrap_or(rest);
                name(file).filter(|n| n.ends_with(".lib")).map(|n| n.strip_suffix(".lib").unwrap_or(&n).to_string())
            })
        } else {
            None
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// `ray test [archivo] [filtro]`: corre las funciones `@test` (a nivel proyecto, M101).
/// Sin archivo explícito, las suites son la **entrada del proyecto** (sus `@test` y las de todos
/// los módulos que importa) más cada **`tests/*.ray`** junto al `ray.toml` (pruebas de
/// integración: importan los módulos del proyecto porque la raíz de la entrada va como raíz
/// extra del loader). Un primer argumento que no termina en `.ray` se toma como filtro.
fn cmd_test_sub(args: &[String]) {
    let (watch, args) = take_flag_bool(args, "--watch");
    if watch {
        cmd_test_watch(&args);
    }
    // M312 (findings #66): `--native` compila cada suite a un binario nativo (con un `main` de
    // despacho) y corre cada prueba como proceso; `--release` elige el perfil optimizado.
    let (native, args) = take_flag_bool(&args, "--native");
    let (release, args) = take_flag_bool(&args, "--release");
    // M346 (rayauth R20): la misma política de stubs que `ray build --native`.
    let (no_stubs, args) = take_flag_bool(&args, "--no-stubs");
    let (allow_stubs, args) = take_flag_bool(&args, "--allow-stubs");
    let stubs = if no_stubs { StubPolicy::Forbid } else if allow_stubs { StubPolicy::Allow } else { StubPolicy::Auto };
    let (explicit, filter) = split_test_args(&args);
    let (suites, roots) = test_suites_and_roots(&explicit);
    let mode = if native { Some(native_test_options(release, stubs)) } else { None };
    // ray-daw #591: en el modo de proyecto (sin archivo explícito, con entrada), un módulo de
    // `src/` con `@test` al que la entrada no llega no corre: el runner lo avisa.
    let project_src = if explicit.is_empty() {
        load_manifest().filter(|m| !is_library_package(m)).map(|m| m.root.join("src")).filter(|p| p.is_dir())
    } else {
        None
    };
    process::exit(test_runner::run_with(&suites, &roots, filter.as_deref(), mode, project_src.as_deref()));
}

/// Separa los argumentos de `ray test`: los `.ray` iniciales son suites explícitas (una o
/// VARIAS, M141 — la vía del watch selectivo) y el primer argumento que no termina en `.ray`
/// es el filtro por nombre.
fn split_test_args(args: &[String]) -> (Vec<String>, Option<String>) {
    // M312: los flags (`--native`, `--release`) no son ni suite ni filtro (el watch los reenvía).
    let args: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let mut explicit = Vec::new();
    let mut idx = 0;
    while let Some(a) = args.get(idx) {
        // raymcp #306: `ray test .` / `ray test ~/work/demo` — un directorio es el proyecto, no un
        // filtro por nombre. Solo el PRIMER posicional, y solo si es una RAÍZ de proyecto (tiene
        // `ray.toml` o `src/main.ray`) o `.`: `ray test tests` / `ray test util` siguen siendo
        // filtros aunque exista un subdirectorio con ese nombre.
        if idx == 0 && is_project_root_dir(a) && adopt_project_dir(a) {
            idx += 1;
            continue;
        }
        if !a.ends_with(".ray") {
            break;
        }
        explicit.push((*a).clone());
        idx += 1;
    }
    (explicit, args.get(idx).map(|a| (*a).clone()))
}

/// Las suites y raíces de una invocación de `ray test`: las explícitas tal cual o, sin
/// explícitas, la entrada del proyecto más cada `tests/*.ray`. La raíz de cada entrada
/// implicada va como raíz extra del loader (un `tests/*.ray` resuelve `import m;` contra
/// `src/`).
fn test_suites_and_roots(explicit: &[String]) -> (Vec<PathBuf>, crate::loader::DepRoots) {
    let mut suites: Vec<PathBuf> = Vec::new();
    let mut library_root: Option<PathBuf> = None;
    let mut explicit_library = false;
    if explicit.is_empty() {
        // M360 (rayauth R36): un paquete-librería no tiene entrada — sus suites son todos sus
        // módulos (cada `@test` donde esté) más `tests/*.ray`, con la raíz del proyecto como raíz
        // del loader (`import m;` resuelve contra ella).
        if let Some(m) = load_manifest()
            && is_library_package(&m)
        {
            if !m.dependencies.is_empty()
                && let Err(e) = crate::deps::ensure(&m)
            {
                eprintln!("error resolving dependencies: {e}");
                process::exit(65);
            }
            suites.extend(library_modules(&m.root));
            suites.extend(discover_test_files(&m.root.join("tests")));
            library_root = Some(m.root.clone());
        } else {
            let entry = resolve_entry(None, false);
            suites.push(PathBuf::from(&entry));
            let root = load_manifest().map(|m| m.root).unwrap_or_else(|| PathBuf::from("."));
            suites.extend(discover_test_files(&root.join("tests")));
            // rayhotel #488: los `*_test.ray` de DENTRO de `src/` — las pruebas de caja blanca de
            // una cápsula viven junto a lo interno, que es lo único que pueden ver desde ahí, y
            // nadie los importa (antes no se descubrían: «no tests (@test) in the project»).
            suites.extend(
                discover_test_files(&root.join("src"))
                    .into_iter()
                    .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("_test.ray"))),
            );
        }
    } else {
        for f in explicit {
            suites.push(PathBuf::from(resolve_entry(Some(f), false)));
        }
        // raysolve #361: una suite explícita de un paquete-librería (sin `src/main.ray`) resuelve
        // `import m;` contra el proyecto, igual que `ray test` a secas. Sin esto las raíces eran
        // solo `tests/` y el módulo de `src/` no aparecía.
        if let Some(m) = load_manifest()
            && is_library_package(&m)
        {
            library_root = Some(m.root.clone());
            explicit_library = true;
        }
    }
    let mut roots = dependency_roots();
    if let Some(root) = library_root {
        // Los módulos de una librería viven en `src/` por convención: en el modo implícito esa
        // raíz la aporta la primera suite (un módulo de `src/`); con una suite explícita, no.
        if explicit_library && root.join("src").is_dir() {
            roots.push_dir(root.join("src"));
        }
        roots.push_dir(root);
    }
    // Solo las entradas-ANCLA aportan raíz: la del proyecto (modo implícito) o cada explícita —
    // los `tests/*.ray` descubiertos no (su raíz útil es la de la entrada, no `tests/`).
    let anchors = if explicit.is_empty() { 1 } else { suites.len() };
    for s in suites.iter().take(anchors) {
        if let Some(parent) = s.parent().map(Path::to_path_buf) {
            roots.push_dir(parent);
        }
    }
    (suites, roots)
}

/// `ray test --watch [args…]` (M140): el bucle de dev aplicado al runner — re-corre la suite ante
/// cada cambio en los fuentes del proyecto (misma detección por eventos de kernel, debounce y
/// confirmación por hash que `ray dev`). Diferencias deliberadas con dev: SIN check-before-restart
/// (no hay servidor que proteger — la propia corrida muestra el diagnóstico de compilación) y SIN
/// hub de live-reload ni socket-activation. Un cambio a MITAD de corrida la corta y re-corre.
/// Entre corridas, `q` sale (tecla única, como en dev).
fn cmd_test_watch(args: &[String]) -> ! {
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("ray"));
    // raymcp #306: `ray test <dir> --watch` — el directorio se adopta ANTES de elegir qué árbol
    // vigilar (si no, desde fuera del proyecto se vigilaba el cwd entero).
    let (explicit, filter) = split_test_args(args);
    let cwd = project_dir();
    let root = Manifest::find(&cwd)
        .and_then(|toml| toml.parent().map(Path::to_path_buf))
        .or_else(|| {
            args.iter()
                .find(|a| a.ends_with(".ray"))
                .and_then(|a| Path::new(a).parent().map(Path::to_path_buf))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or(cwd);
    eprintln!("[watch] watching {} (.ray, .ray.html, ray.toml); Ctrl-C to exit", root.display());
    install_cleanup_on_death();

    // Baseline del termios (como en dev): si una corrida cortada dejó el terminal cambiado
    // (un test en crudo matado a mitad), se repone antes de re-correr.
    let baseline_tty = crate::builtins::term_attrs_fingerprint();
    let mut snapshot = scan_sources(&root);
    let mut hashes = content_hashes(&snapshot);
    let mut watcher = DevWatcher::new(&root);
    let mut first = true;
    // Qué correr en la PRÓXIMA corrida (M141): `None` = todo (los args originales); `Some(sel)`
    // = solo las suites afectadas por el último cambio. La primera corrida siempre es completa.
    let mut selection: Option<Vec<PathBuf>> = None;
    loop {
        // Entre corridas, la pantalla se limpia (convención de los watch de tests) — solo en un
        // terminal: bajo un pipe/CI el scroll completo es el registro.
        if !first && std::io::IsTerminal::is_terminal(&std::io::stdout()) {
            print!("\x1b[H\x1b[2J");
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
        first = false;
        let run_args: Vec<String> = match &selection {
            Some(subset) => {
                // M312: los flags (`--native`, `--release`) viajan también en la corrida selectiva.
                let flags = args.iter().filter(|a| a.starts_with("--")).cloned();
                subset.iter().map(|p| p.display().to_string()).chain(filter.clone()).chain(flags).collect()
            }
            None => args.to_vec(),
        };
        let mut cmd = process::Command::new(&exe);
        cmd.arg("test").args(&run_args);
        let mut child = spawn_supervised(cmd, "[watch] could not launch the tests");
        // La corrida en marcha: termina sola, o un cambio la corta para re-correr ya. El reap
        // (`try_wait`) va PRIMERO: un cambio que llega justo cuando la corrida acaba de terminar
        // debe tratarse por la vía de espera (con su gate de hash), no como corte a mitad —
        // cortar re-corre sin gate (la corrida quedó trunca) y un guardado idéntico re-correría.
        let interrupted = loop {
            if let Ok(Some(_)) = child.try_wait() {
                DEV_CHILD.store(0, std::sync::atomic::Ordering::SeqCst);
                break None;
            }
            if let Some(c) = watcher.wait_change(&root, &mut snapshot) {
                break Some(c);
            }
        };
        if let Some((path, label)) = interrupted {
            terminate_gracefully(&mut child);
            if let (Some(base), Some(now)) =
                (baseline_tty.as_ref(), crate::builtins::term_attrs_fingerprint())
                && now != *base
            {
                let _ = crate::builtins::term_attrs_restore(base);
            }
            DEV_CHILD.store(0, std::sync::atomic::Ordering::SeqCst);
            watcher.debounce(&root, &mut snapshot);
            hashes = content_hashes(&snapshot);
            selection = affected_test_suites(&explicit, &path);
            announce_rerun(&label, &selection, &explicit);
            continue;
        }
        // Corrida terminada (el runner ya imprimió su resumen): esperar el próximo cambio o `q`.
        let tty = std::io::IsTerminal::is_terminal(&std::io::stdin());
        if tty {
            eprintln!("\r[watch] waiting for changes… (press q to exit)");
        } else {
            eprintln!("\r[watch] waiting for changes… (q⏎ or Ctrl-C exits)");
        }
        let mut keys_armed = tty && crate::builtins::term_raw_on().is_ok();
        loop {
            let (path, change) = loop {
                if let Some(c) = watcher.wait_change(&root, &mut snapshot) {
                    break c;
                }
                if keys_armed && dev_raw_key_quit() {
                    let _ = crate::builtins::term_raw_off();
                    eprintln!("\r[watch] bye");
                    process::exit(0);
                }
                if !keys_armed && dev_stdin_quit() {
                    eprintln!("\r[watch] bye");
                    process::exit(0);
                }
            };
            if keys_armed {
                let _ = crate::builtins::term_raw_off();
                keys_armed = false;
            }
            watcher.debounce(&root, &mut snapshot);
            let current = content_hashes(&snapshot);
            if current == hashes {
                // Un mtime tocado con los mismos bytes (guardado sin editar, formateador
                // idempotente): ni re-corre ni sale del estado de espera.
                eprintln!("\r[watch] change in {change}: contents unchanged — ignoring");
                keys_armed = tty && crate::builtins::term_raw_on().is_ok();
                continue;
            }
            hashes = current;
            selection = affected_test_suites(&explicit, &path);
            announce_rerun(&change, &selection, &explicit);
            break;
        }
    }
}

/// Anuncia la re-corrida: completa, o selectiva con su conteo (M141).
fn announce_rerun(label: &str, selection: &Option<Vec<PathBuf>>, explicit: &[String]) {
    match selection {
        Some(subset) => {
            let total = test_suites_and_roots(explicit).0.len();
            eprintln!("\r[watch] change in {label}: re-running {} of {total} suite(s)…", subset.len());
        }
        None => eprintln!("\r[watch] change in {label}: re-running…"),
    }
}

/// Las suites afectadas por un cambio en `changed` (M141, la selección del watch): las que lo
/// contienen en su grafo de imports — calculado FRESCO con el loader, así un import recién
/// añadido ya cuenta — más las que NO cargan (import roto a medio editar: siguen corriendo y
/// mostrando su diagnóstico hasta sanar). `None` = correr todo, la vía segura: `ray.toml` (o un
/// manifiesto roto a medio editar), un archivo borrado, uno que ningún grafo conoce (módulo
/// nuevo a medio cablear), una sola suite (la selección no aporta), o todas afectadas.
fn affected_test_suites(explicit: &[String], changed: &Path) -> Option<Vec<PathBuf>> {
    if changed.file_name().is_some_and(|n| n == "ray.toml") {
        return None;
    }
    // Un manifiesto ilegible mataría al supervisor dentro de `test_suites_and_roots`
    // (`load_manifest` aborta): mejor correr todo y que la corrida muestre el error.
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if Manifest::load(&cwd).is_err() {
        return None;
    }
    let canon = fs::canonicalize(changed).ok()?; // borrado → todo
    let (suites, roots) = test_suites_and_roots(explicit);
    if suites.len() <= 1 {
        return None;
    }
    let mut affected = Vec::new();
    let mut known_hit = false;
    for suite in &suites {
        match crate::loader::load_with_deps(suite, &roots) {
            Ok(loaded) => {
                let hit = loaded
                    .modules
                    .iter()
                    .any(|m| fs::canonicalize(&m.path).is_ok_and(|p| p == canon));
                if hit {
                    known_hit = true;
                    affected.push(suite.clone());
                }
            }
            Err(_) => affected.push(suite.clone()),
        }
    }
    if !known_hit || affected.len() == suites.len() {
        return None;
    }
    Some(affected)
}

/// Los archivos `.ray` bajo `dir` (recursivo, orden estable por ruta): las suites de integración
/// de `ray test`. Un directorio inexistente devuelve `[]` (la convención `tests/` es opcional).
fn discover_test_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            found.extend(discover_test_files(&path));
        } else if path.extension().is_some_and(|e| e == "ray") {
            found.push(path);
        }
    }
    found
}

/// `ray add <nombre>[@<req>]…`: añade una o varias dependencias **del índice** (por nombre) a
/// `ray.toml` y las descarga (M51a). Sin `@<req>`, usa la versión más alta publicada como
/// `^<latest>` (compatible, estilo cargo); con `@<req>`, lo respeta (`1.2.0` exacta, `^1.2`,
/// `~1.2.3`, `*`). Valida TODOS los nombres y versiones contra el índice **antes** de tocar el
/// manifiesto (fail-fast ante un typo): o entran todas o ninguna (rayhotel #500 — antes solo se
/// miraba el primer argumento y el resto se ignoraba en silencio).
fn cmd_add(args: &[String]) {
    const USAGE: &str = "usage: ray add <name>[@<version>]...";
    if args.is_empty() {
        eprintln!("{USAGE}");
        process::exit(64);
    }
    let mut specs: Vec<(&str, Option<&str>)> = Vec::new();
    for spec in args {
        if spec.starts_with('-') {
            eprintln!("ray add: unknown option '{spec}'\n{USAGE}");
            process::exit(64);
        }
        let (name, req_opt) = match spec.split_once('@') {
            Some((n, r)) => (n, Some(r)),
            None => (spec.as_str(), None),
        };
        if name.is_empty() {
            eprintln!("{USAGE}");
            process::exit(64);
        }
        // M51d: el nombre construye rutas (caché, archivo del índice) — validarlo antes de nada.
        if !crate::deps::valid_package_name(name) {
            eprintln!("invalid package name '{name}': only letters, digits, '-' and '_'");
            process::exit(64);
        }
        if specs.iter().any(|(n, _)| *n == name) {
            eprintln!("ray add: '{name}' is listed twice");
            process::exit(64);
        }
        specs.push((name, req_opt));
    }
    let Some(m) = load_manifest() else {
        eprintln!("no project: missing 'ray.toml' (create one with 'ray new')");
        process::exit(64);
    };
    // Localiza el índice (RAY_INDEX, [registry] index, o el oficial por defecto — M136).
    let index = match crate::deps::index_dir(&m) {
        Ok(Some(dir)) => dir,
        Ok(None) => {
            eprintln!(
                "the package index is disabled ('index = \"\"' or empty RAY_INDEX): declare \
                 '[registry] index = \"<dir>\"' in ray.toml or export RAY_INDEX (for git deps \
                 use 'name = \"git+URL@ref\"' by hand)"
            );
            process::exit(65);
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(65);
        }
    };
    // M298 (#8): `ray add` pregunta al índice por la última versión → refresco best-effort.
    crate::deps::refresh_index_best_effort(&m);
    let mut resolved: Vec<(&str, String)> = Vec::new();
    for (name, req_opt) in &specs {
        // Requisito: el dado, o `^<latest>` si no se especifica versión.
        let req = match req_opt {
            Some(r) => r.to_string(),
            None => match crate::index::latest(&index, name) {
                Ok(v) => format!("^{v}"),
                Err(e) => {
                    eprintln!("{e}");
                    process::exit(65);
                }
            },
        };
        // Fail-fast: valida que la versión exista antes de escribir el manifiesto.
        if let Err(e) = crate::index::resolve(&index, name, &req) {
            eprintln!("{e}");
            process::exit(65);
        }
        resolved.push((name, req));
    }
    // Edición mínima del ray.toml (inserta/reemplaza en [dependencies]).
    let toml_path = m.root.join("ray.toml");
    let mut src = match fs::read_to_string(&toml_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("could not read '{}': {e}", toml_path.display());
            process::exit(66);
        }
    };
    for (name, req) in &resolved {
        src = crate::manifest::upsert_dependency(&src, name, req);
    }
    if let Err(e) = fs::write(&toml_path, &src) {
        eprintln!("could not write '{}': {e}", toml_path.display());
        process::exit(73);
    }
    for (name, req) in &resolved {
        println!("added dependency '{name} = \"{req}\"'");
    }
    // Descarga (recarga el manifiesto para que `ensure` vea las nuevas deps).
    match crate::manifest::Manifest::load(&m.root) {
        Ok(Some(m2)) => match crate::deps::ensure(&m2) {
            Ok(_) => println!("dependencies up to date"),
            Err(e) => {
                eprintln!("download error: {e}");
                process::exit(65);
            }
        },
        Ok(None) | Err(_) => {} // el manifiesto acaba de escribirse; improbable
    }
}

/// `ray remove <nombre>`: elimina una dependencia de `ray.toml` (M51f, la operación inversa de
/// `ray add`), **re-resuelve** el grafo (reescribe `ray.lock` sin ella) y borra su caché
/// `.ray-deps/<nombre>` **solo si ya nadie la usa** (podría seguir siendo transitiva de otra dep;
/// el `ray.lock` recién escrito es quien lo sabe).
fn cmd_remove(args: &[String]) {
    let Some(name) = args.first().map(String::as_str) else {
        eprintln!("usage: ray remove <name>");
        process::exit(64);
    };
    // rayhotel #500: como hacía `ray add`, los argumentos de más se ignoraban en silencio.
    // `remove` re-resuelve el grafo tras cada baja, así que va de una en una: se dice.
    if let Some(extra) = args.get(1) {
        eprintln!("ray remove takes one package at a time (unexpected '{extra}')\nusage: ray remove <name>");
        process::exit(64);
    }
    if !crate::deps::valid_package_name(name) {
        eprintln!("invalid package name '{name}': only letters, digits, '-' and '_'");
        process::exit(64);
    }
    let Some(m) = load_manifest() else {
        eprintln!("no project: missing 'ray.toml'");
        process::exit(64);
    };
    let toml_path = m.root.join("ray.toml");
    let src = match fs::read_to_string(&toml_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("could not read '{}': {e}", toml_path.display());
            process::exit(66);
        }
    };
    let Some(updated) = crate::manifest::remove_dependency(&src, name) else {
        // M324 (ray808 #13): `[dependencies]` borrado a mano y el lock/caché viejos aún ahí —
        // `ray remove <lo-que-listaba-el-lock>` es la forma natural de pedir que se retiren.
        if m.dependencies.is_empty() && crate::deps::clear_stale_if_locked(&m.root) {
            println!("'{name}' is not declared in ray.toml ('{}' declares no dependencies): stale ray.lock/.ray-deps removed", m.name);
            return;
        }
        eprintln!("dependency '{name}' is not declared in ray.toml");
        process::exit(65);
    };
    if let Err(e) = fs::write(&toml_path, &updated) {
        eprintln!("could not write '{}': {e}", toml_path.display());
        process::exit(73);
    }
    println!("dependency '{name}' removed from ray.toml");
    // Re-resolver con el manifiesto ya editado: reescribe `ray.lock` sin la dep (o con ella si
    // sigue siendo transitiva de otra). Después, la caché se borra solo si el lock ya no la lista.
    match crate::manifest::Manifest::load(&m.root) {
        Ok(Some(m2)) => {
            if let Err(e) = crate::deps::ensure(&m2) {
                eprintln!("error re-resolving dependencies: {e}");
                process::exit(65);
            }
            if m2.dependencies.is_empty() {
                // M323 (ray808 #13): era la última — sin dependencias no hay lock ni caché.
                println!("no dependencies left: ray.lock and .ray-deps removed");
                return;
            }
            let cache = m.root.join(".ray-deps").join(name);
            if cache.is_dir() && !crate::deps::locked_names(&m.root).iter().any(|n| n == name) {
                let _ = fs::remove_dir_all(&cache);
                println!("cache '.ray-deps/{name}' removed");
            }
        }
        Ok(None) | Err(_) => {} // el manifiesto acaba de escribirse; improbable
    }
}

/// `ray search [patrón]`: lista los paquetes del **índice** (M51f) cuyo nombre contenga el patrón
/// (sin patrón, todos), con su versión instalable más alta (final, no retirada — como `ray add`).
/// El índice se localiza como siempre (`RAY_INDEX`/`[registry] index`; el remoto se clona/cachea).
fn cmd_search(args: &[String]) {
    let pattern = args.first().map(|s| s.to_lowercase()).unwrap_or_default();
    let Some(m) = load_manifest() else {
        eprintln!("no project: missing 'ray.toml' (to locate the index)");
        process::exit(64);
    };
    let index = match crate::deps::index_dir(&m) {
        Ok(Some(dir)) => dir,
        Ok(None) => {
            eprintln!("the package index is disabled ('index = \"\"' or empty RAY_INDEX)");
            process::exit(65);
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(65);
        }
    };
    // M298 (#8): buscar sobre la copia cacheada daba versiones viejas; se refresca (best-effort).
    crate::deps::refresh_index_best_effort(&m);
    let entries = match fs::read_dir(&index) {
        Ok(rd) => rd,
        Err(e) => {
            eprintln!("could not list the index '{}': {e}", index.display());
            process::exit(66);
        }
    };
    // Un paquete = un `<nombre>.toml` en el índice (se ignora cualquier otro archivo del repo;
    // los sidecars `<nombre>.owners.toml`/`<nombre>.meta.toml` caen por el punto del nombre).
    // M268 (ray-sublime §95.3): el patrón casa el NOMBRE o, por `<nombre>.meta.toml`, la
    // descripción, las palabras clave y los módulos (`ray search http` → `net`).
    let mut found: Vec<(String, Option<crate::index::Meta>, Option<String>)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = (p.extension().is_some_and(|x| x == "toml"))
                .then(|| p.file_stem()?.to_str().map(str::to_string))
                .flatten()?;
            if !crate::deps::valid_package_name(&name) {
                return None;
            }
            let meta = crate::index::read_meta(&index, &name).ok().flatten();
            if pattern.is_empty() || name.to_lowercase().contains(&pattern) {
                return Some((name, meta, None));
            }
            let m = meta.as_ref()?;
            // El motivo más concreto primero: un módulo o una palabra clave dicen más que "está en la
            // descripción" (`ray search sse` → `matches module 'net/sse'`).
            let via = if let Some(x) = m.modules.iter().find(|x| x.to_lowercase().contains(&pattern)) {
                Some(format!("module '{x}'"))
            } else if let Some(k) = m.keywords.iter().find(|k| k.to_lowercase().contains(&pattern)) {
                Some(format!("keyword '{k}'"))
            } else if m.description.to_lowercase().contains(&pattern) {
                Some("description".to_string())
            } else {
                None
            };
            via.map(|v| (name, meta.clone(), Some(v)))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    if found.is_empty() {
        println!("no results in the index{}", if pattern.is_empty() { String::new() } else { format!(" for '{pattern}'") });
        return;
    }
    for (name, meta, via) in &found {
        let version = match crate::index::latest(&index, name) {
            Ok(v) => v,
            Err(_) => "(no installable version)".to_string(),
        };
        let description = meta.as_ref().filter(|m| !m.description.is_empty()).map_or(String::new(), |m| format!("  {}", m.description));
        println!("{name} {version}{description}");
        if let Some(v) = via {
            println!("  matches {v}");
        }
    }
    println!("{} package(s)", found.len());
}

/// M268: los módulos importables de un paquete-librería — sus `.ray` de la RAÍZ (la disposición de
/// `packages/*`: `net/http` es `<raíz>/http.ray`), como `<nombre>/<archivo>`; `mod.ray` es el
/// propio paquete y no se lista. Ordenados para que el sidecar sea determinista.
fn package_modules(m: &crate::manifest::Manifest) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(&m.root)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    let stem = (p.extension().is_some_and(|x| x == "ray") && p.is_file())
                        .then(|| p.file_stem()?.to_str().map(str::to_string))
                        .flatten()?;
                    (stem != "mod").then(|| format!("{}/{stem}", m.name))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// `ray publish [--repo <git+URL@ref>]`: publica la versión de este paquete en el índice (M51b).
/// Valida (name+version semver) y **añade** la entrada de versión al índice, de forma **inmutable**
/// (no sobrescribe). La spec git de dónde vive el código: `--repo` si se da, o se deriva del remoto

// ── M83b/c: claves de publicación, firma y auditoría del índice ─────────────────────

/// La ruta del archivo de clave de publicación: `RAY_KEY` (tests/CI) o `~/.ray/publish.key`.
fn key_path() -> PathBuf {
    if let Ok(p) = env::var("RAY_KEY")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    // M169: en Windows el directorio del usuario es USERPROFILE (HOME no suele existir).
    let home = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".ray").join("publish.key")
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Lee la SEED Ed25519 (32 octetos, hex) del archivo de clave.
fn load_signing_seed() -> Result<Vec<u8>, String> {
    let path = key_path();
    let hex = fs::read_to_string(&path).map_err(|_| {
        format!(
            "no publish key in '{}' (generate it with 'ray keygen', or point RAY_KEY)",
            path.display()
        )
    })?;
    let seed = crate::index::decode_ed25519(&format!("ed25519:{}", hex.trim()), "the key")?;
    if seed.len() != 32 {
        return Err(format!("the key of '{}' does not have 32 bytes", path.display()));
    }
    Ok(seed)
}

/// `ray keygen [--out F]`: genera la clave Ed25519 de publicación (seed de 32 octetos del
/// CSPRNG, en hex) y muestra la pública. Rechaza pisar una clave existente.
fn cmd_keygen(args: &[String]) {
    // M89.2: las firmas usan Ed25519 (ring); un binario slim no puede generarlas.
    if !crate::builtins::net_tls_available() {
        eprintln!("ray keygen: {}", crate::builtins::NET_TLS_UNAVAILABLE);
        process::exit(69);
    }
    let out = match args.split_first() {
        Some((flag, rest)) if flag == "--out" => match rest.first() {
            Some(p) => PathBuf::from(p),
            None => {
                eprintln!("--out requires a path");
                process::exit(64);
            }
        },
        Some((other, _)) => {
            eprintln!("unrecognized argument: '{other}' (usage: ray keygen [--out F])");
            process::exit(64);
        }
        None => key_path(),
    };
    if out.exists() {
        eprintln!("'{}' already exists (a key is not overwritten; delete it yourself if you really want another)", out.display());
        process::exit(65);
    }
    let seed = crate::builtins::crypto_random_bytes(32);
    if seed.len() != 32 {
        eprintln!("no CSPRNG available in this build");
        process::exit(70);
    }
    let Some(pk) = crate::builtins::ed25519_public_key(&seed) else {
        eprintln!("could not derive the public key");
        process::exit(70);
    };
    if let Some(parent) = out.parent()
        && let Err(e) = fs::create_dir_all(parent)
    {
        eprintln!("could not create '{}': {e}", parent.display());
        process::exit(73);
    }
    if let Err(e) = fs::write(&out, format!("{}\n", hex_of(&seed))) {
        eprintln!("could not write '{}': {e}", out.display());
        process::exit(73);
    }
    println!("publish key generated at {}", out.display());
    println!("  pubkey: ed25519:{}", hex_of(&pk));
    println!("keep it safe: it is your publisher identity (the public one is fixed in the index on publish --sign).");
}

/// M83c: firma una publicación y reclama (o verifica) el DUEÑO del nombre en el índice.
/// Primera publicación firmada → escribe `<nombre>.owners.toml` con nuestra pubkey (TOFU).
/// Nombre ya reclamado → nuestra pubkey debe coincidir con la registrada.
fn sign_publication(index: &Path, name: &str, version: &str, hash: &str) -> Result<String, String> {
    // M89.2: sin 'net-tls' no hay Ed25519 → error claro (no una firma vacía).
    if !crate::builtins::net_tls_available() {
        return Err(crate::builtins::NET_TLS_UNAVAILABLE.to_string());
    }
    let seed = load_signing_seed()?;
    let pk = crate::builtins::ed25519_public_key(&seed)
        .ok_or_else(|| "could not derive the public key".to_string())?;
    let my_pub = format!("ed25519:{}", hex_of(&pk));
    match crate::index::read_owners(index, name)? {
        Some(o) => {
            if o.pubkey != my_pub {
                return Err(format!(
                    "'{name}' already has a registered owner in the index and your key does NOT match \
                     ('{}.owners.toml'); if the name is yours, sign with the original key",
                    name
                ));
            }
        }
        None => {
            // Reclamación (TOFU): el handle informativo sale de git, si está configurado.
            let owner = git_capture(Path::new("."), &["config", "user.name"]).unwrap_or_default();
            crate::index::write_owners(
                index,
                name,
                &crate::index::Owners { owner: owner.trim().to_string(), pubkey: my_pub },
            )?;
            println!("name '{name}' claimed in the index ('{name}.owners.toml') — commit it along with the entry");
        }
    }
    let msg = crate::index::signing_message(name, version, hash);
    let sig = crate::builtins::ed25519_sign(&seed, msg.as_bytes())
        .ok_or_else(|| "could not sign (build without ring?)".to_string())?;
    Ok(format!("ed25519:{}", hex_of(&sig)))
}

/// `ray index-verify [dir]`: audita un índice completo — cada entrada firmada debe
/// verificar contra el dueño registrado de su paquete. Pensado para el CI del repo del
/// índice (la otra mitad del enforcement — que un PR solo toque paquetes de su autor —
/// es del hosting: CODEOWNERS/branch protection). Sale 0 si todo verifica; 65 si no.
fn cmd_index_verify(args: &[String]) {
    // M89.2: auditar firmas exige Ed25519 (ring); un binario slim no puede.
    if !crate::builtins::net_tls_available() {
        eprintln!("ray index-verify: {}", crate::builtins::NET_TLS_UNAVAILABLE);
        process::exit(69);
    }
    let dir = match args.first() {
        Some(d) => PathBuf::from(d),
        None => match load_manifest().and_then(|m| crate::deps::index_dir(&m).ok().flatten()) {
            Some(d) => d,
            None => {
                eprintln!("usage: ray index-verify <dir> (or run in a project with an index configured)");
                process::exit(64);
            }
        },
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        eprintln!("could not read the index '{}'", dir.display());
        process::exit(65);
    };
    let mut packages = 0usize;
    let mut versions = 0usize;
    let mut signed = 0usize;
    let mut problems: Vec<String> = Vec::new();
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| n.ends_with(".toml") && !n.ends_with(".owners.toml"))
        .filter_map(|n| n.strip_suffix(".toml").map(str::to_string))
        .collect();
    names.sort();
    for name in &names {
        packages += 1;
        match crate::index::read_package(&dir, name) {
            Ok(pkg_entries) => {
                for e in &pkg_entries {
                    versions += 1;
                    if e.sig.is_some() {
                        signed += 1;
                    }
                    if let Err(err) = crate::index::check_signature(&dir, name, e) {
                        problems.push(err);
                    }
                }
            }
            Err(e) => problems.push(e),
        }
    }
    if problems.is_empty() {
        println!(
            "index OK: {packages} packages, {versions} versions ({signed} signed and verified)"
        );
    } else {
        for p in &problems {
            eprintln!("FALLO: {p}");
        }
        eprintln!("index with {} problem(s)", problems.len());
        process::exit(65);
    }
}

/// `origin` del repo + el tag `v<version>` (que debe existir). **M51d**: la validación (la cara del
/// paquete existe, todos los `.ray` lexean+parsean) y el **hash de contenido** se calculan sobre un
/// **clon limpio de la ref publicada** (el tag), NO sobre el working tree — lo que se avala en el
/// índice es EXACTAMENTE lo que un consumidor descargará (cambios sin commitear no contaminan el
/// hash). El índice se localiza como en `ray add` (`RAY_INDEX`/`[registry] index`). No hace
/// commit/push del índice —eso lo hace el autor.
fn cmd_publish(args: &[String]) {
    let mut repo_override: Option<String> = None;
    let mut sign = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--repo" => match it.next() {
                Some(spec) => repo_override = Some(spec.clone()),
                None => {
                    eprintln!("--repo requires a spec 'git+<URL>@<ref>'");
                    process::exit(64);
                }
            },
            "--sign" => sign = true, // M83c
            other => {
                eprintln!("unrecognized argument: '{other}' (usage: ray publish [--repo S] [--sign])");
                process::exit(64);
            }
        }
    }
    let Some(m) = load_manifest() else {
        eprintln!("no project: missing 'ray.toml' (create one with 'ray new')");
        process::exit(64);
    };
    // Índice de destino.
    let index = match crate::deps::index_dir(&m) {
        Ok(Some(dir)) => dir,
        Ok(None) => {
            eprintln!(
                "the package index is disabled ('index = \"\"' or empty RAY_INDEX): declare \
                 '[registry] index = \"<dir>\"' in ray.toml or export RAY_INDEX"
            );
            process::exit(65);
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(65);
        }
    };
    if let Err(e) = publish_in_index(&m, repo_override.as_deref(), &index, sign) {
        eprintln!("{e}");
        process::exit(65);
    }
    println!(
        "note: the index is a git repo; commit and push '{}.toml' to share it.",
        m.name
    );
}

/// El cuerpo de `ray registry publish` (M51d/M83): valida nombre y versión, deriva la spec git
/// (`--repo` o `origin` + `v<versión>`), valida y hashea el contenido de esa ref desde un clon
/// limpio del repo local, firma si se pide y escribe la entrada (+ el sidecar de búsqueda) en
/// `index`. No commitea ni empuja el índice. Lo comparte `ray registry mirror` (M368), que lo
/// corre contra el clon del espejo y un índice clonado.
pub(crate) fn publish_in_index(m: &Manifest, repo_override: Option<&str>, index: &Path, sign: bool) -> Result<String, String> {
    // Validación: nombre válido (construye rutas en índice/caché, M51d) + version semver.
    if !crate::deps::valid_package_name(&m.name) {
        return Err(format!("invalid package name '{}': only letters, digits, '-' and '_'", m.name));
    }
    if crate::semver::parse_version(&m.version).is_none() {
        return Err(format!("the package version '{}' is not valid semver: '{}'", m.name, m.version));
    }
    // Spec git: la dada, o derivada de `origin` + tag `v<version>`.
    let git_spec = match repo_override {
        Some(s) => s.to_string(),
        None => derive_git_spec(&m.root, &m.version)?,
    };
    // M51d: validar y hashear el **contenido de la ref publicada** (clon limpio del repo local en
    // el tag), no el working tree — el hash del índice debe corresponder a lo que el consumidor
    // descargará; cambios sin commitear o archivos sueltos no cuentan.
    let hash = published_hash(m, &git_spec, index)?;
    // M83b/c: firmar la publicación y reclamar (o verificar) el dueño del nombre.
    let sig = if sign { Some(sign_publication(index, &m.name, &m.version, &hash)?) } else { None };
    crate::index::append_version(index, &m.name, &m.version, &git_spec, Some(&hash), sig.as_deref())?;
    println!("published {} {} in the index", m.name, m.version);
    println!("  git:  {git_spec}");
    println!("  hash: {hash}");
    if sig.is_some() {
        println!("  signature: ed25519 (owner in '{}.owners.toml')", m.name);
    }
    // M268: los metadatos de búsqueda (`[package] description`/`keywords` + los módulos
    // del paquete) van al sidecar `<nombre>.meta.toml`, que `ray search` consulta.
    let meta = crate::index::Meta {
        description: m.description.clone().unwrap_or_default(),
        keywords: m.keywords.clone(),
        modules: package_modules(m),
    };
    if !meta.description.is_empty() || !meta.keywords.is_empty() || !meta.modules.is_empty() {
        match crate::index::write_meta(index, &m.name, &meta) {
            Ok(()) => println!(
                "  metadata: {}.meta.toml ({} keyword(s), {} module(s))",
                m.name,
                meta.keywords.len(),
                meta.modules.len()
            ),
            Err(e) => eprintln!("warning: {e}"),
        }
    }
    Ok(hash)
}

/// M51d: valida y hashea el **contenido publicado** de un paquete: clona el repo local (`m.root`)
/// haciendo checkout de la ref de `git_spec` en un directorio temporal —exactamente lo que un
/// consumidor obtendrá—, comprueba que la cara del paquete existe (`mod.ray` o la entrada), que
/// **todos** los `.ray` lexean y parsean, y (M51e) que el paquete **supera el check semántico
/// completo** (carga la cara con el loader —resolviendo antes sus dependencias, si las declara— y
/// lo verifica con el checker, sin exigir `main`). Devuelve su `deps::hash_package` — calculado
/// ANTES de resolver las deps del clon, que escriben `.ray-deps/`/`ray.lock` dentro y no son parte
/// del contenido. El clon temporal se borra siempre.
fn published_hash(m: &crate::manifest::Manifest, git_spec: &str, index: &Path) -> Result<String, String> {
    let spec = crate::deps::parse_spec(git_spec)?;
    // M134: el clon vive como `<base>/<nombre>` para que el check cargue el paquete EXACTAMENTE
    // como lo verá un consumidor (`.ray-deps/<nombre>`): los imports internos calificados con el
    // nombre del paquete (`import greeting/shout;`) resuelven con el padre como raíz de módulos.
    let base = std::env::temp_dir().join(format!("ray-publish-{}-{}", m.name, process::id()));
    let tmp = base.join(&m.name);
    let _ = fs::remove_dir_all(&base);
    // Clon del repo LOCAL en la ref publicada (para --repo, la ref debe existir también aquí).
    crate::deps::fetch(&m.name, &crate::deps::GitSpec { url: m.root.to_string_lossy().into_owned(), git_ref: spec.git_ref.clone() }, &tmp)
        .map_err(|e| {
            format!(
                "could not obtain the content of ref '{}' from the local repo (the published \
                 content is validated and hashed from a clean clone): {e}",
                spec.git_ref
            )
        })?;
    let result = (|| {
        // La cara del paquete debe existir EN EL CLON (no solo en el working tree).
        let face = if tmp.join("mod.ray").is_file() { tmp.join("mod.ray") } else { tmp.join(&m.entry) };
        // M360/M362: un paquete-LIBRERÍA (sin `entry` declarado) no tiene cara única: su cara son
        // sus módulos `.ray` de la raíz (`import oidc/login;`), que se lexean y parsean abajo.
        let library_face = !m.entry_declared
            && fs::read_dir(&tmp).map(|rd| rd.flatten().any(|e| e.path().extension().is_some_and(|x| x == "ray"))).unwrap_or(false);
        if !face.is_file() && !library_face {
            return Err(format!(
                "the content of '{}' has no package face: missing 'mod.ray', the entry '{}' or any \
                 .ray module at the root; did you forget to commit it before tagging?",
                spec.git_ref, m.entry
            ));
        }
        // Todos los .ray publicados deben lexear y parsear (también los no importados por la cara).
        let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
        crate::deps::collect_files(&tmp, &tmp, &mut files)?;
        for (rel, abs) in files.iter().filter(|(r, _)| r.ends_with(".ray")) {
            let src = fs::read_to_string(abs)
                .map_err(|e| format!("could not read '{rel}' of the published content: {e}"))?;
            let tokens = crate::lexer::lex(&src)
                .map_err(|e| format!("'{rel}' of the published content does not lex: {e}"))?;
            crate::parser::parse(tokens)
                .map_err(|e| format!("'{rel}' of the published content does not parse: {e}"))?;
        }
        // El hash, ANTES del check: resolver deps escribe `.ray-deps/`/`ray.lock` dentro del clon.
        let hash = crate::deps::hash_package(&tmp)?;
        check_published(&tmp, &face, index)?;
        Ok(hash)
    })();
    let _ = fs::remove_dir_all(&base);
    result
}

/// M51e: el **check semántico completo** del contenido a publicar (cierra el diferido de M51d):
/// resuelve las dependencias que el clon declare (por el índice o por git; escriben dentro del
/// clon temporal), carga la cara con el loader (imports internos + deps + `std/` embebida) y la
/// verifica con `check_all_modulo` (el checker SIN exigir `main`: un paquete es una librería).
/// Un error se reporta contra su archivo y línea local (vía `Loaded::locate`).
fn check_published(tmp: &Path, face: &Path, index: &Path) -> Result<(), String> {
    let mut roots = crate::loader::DepRoots::default();
    if tmp.join("ray.toml").is_file()
        && let Ok(Some(mut mc)) = crate::manifest::Manifest::load(tmp)
    {
        // M412 (raymcp #219): las dependencias por nombre del paquete (`net = "^0.10.1"`, lo que
        // escribe `ray registry mirror`) se resuelven contra el índice AL QUE SE PUBLICA — es donde
        // están sus hermanos recién publicados —, no contra el del entorno.
        mc.registry_index = Some(index.to_string_lossy().into_owned());
        if mc.dependencies.iter().any(|(_, s)| crate::deps::path_of_path_dep(s).is_none()) {
            crate::deps::ensure(&mc).map_err(|e| {
                format!("could not resolve the package dependencies for the check: {e}")
            })?;
        }
        let cache = mc.root.join(".ray-deps");
        if cache.is_dir() {
            roots.push_dir(cache);
        }
        // Path-deps del paquete (raras al publicar, pero el check las honra igual que `ray run`):
        // por clave (M383) y por el padre del directorio.
        for (n, s) in &mc.dependencies {
            if let Some(p) = crate::deps::path_of_path_dep(s) {
                let dir = mc.root.join(p);
                if dir.exists() {
                    roots.push_package(n, dir.clone());
                    if let Some(parent) = dir.parent().map(Path::to_path_buf) {
                        roots.push_dir(parent);
                    }
                }
            }
        }
    }
    // M134/M135b: la cara se valida EXACTAMENTE como la verá un consumidor — con una entrada
    // SINTÉTICA que la importa desde `<base>` (el clon vive como `<base>/<nombre>`, la geometría
    // de `.ray-deps/`). Cargarla directamente como entrada era una geometría que ningún
    // consumidor ve: los módulos del paquete llegaban con nombres PELADOS (no namespacados) y
    // reglas como la de redefinición-de-builtin (que exime `M::f`) fallaban en falso — una
    // función privada `send` de un módulo del paquete es legal para todo consumidor real.
    let base = tmp.parent().unwrap_or(tmp);
    let pkg_name = tmp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // M362: una LIBRERÍA (sin cara única) se valida importando TODOS sus módulos de la raíz, que es
    // lo que hace un consumidor (`import oidc/login;`, `import oidc/tokens;`…).
    let synth = if face.is_file() {
        let import_path = if face.file_name().is_some_and(|n| n == "mod.ray") {
            pkg_name.clone()
        } else {
            let stem = face.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            format!("{pkg_name}/{stem}")
        };
        format!("import {import_path};\n")
    } else {
        let mut mods: Vec<String> = fs::read_dir(tmp)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "ray"))
                    .filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().into_owned()))
                    .collect()
            })
            .unwrap_or_default();
        mods.sort();
        mods.iter().map(|m| format!("import {pkg_name}/{m};\n")).collect::<String>()
    };
    let entry_path = base.join("__ray_publish_entry.ray");
    let mut loaded = crate::loader::load_source_module(&entry_path, &synth, base, &roots)
        .map_err(|e| format!("the package does not load: {}", e.message))?;
    let errors = crate::checker::check_all_modulo(&mut loaded.program);
    if let Some(e) = errors.first() {
        let (modulo, _source, linea, _col, _len) = loaded.locate(e.line, 1, 1);
        return Err(format!(
            "the package does not pass the semantic check ({modulo}.ray, line {linea}): {}",
            e.msg
        ));
    }
    Ok(())
}

/// Deriva la spec git de un paquete a publicar: `git+<origin>@v<version>`, tomando la URL del remoto
/// `origin` del repo en `root` y exigiendo que el tag `v<version>` exista (se publica un commit fijado).
fn derive_git_spec(root: &Path, version: &str) -> Result<String, String> {
    let origin = git_capture(root, &["remote", "get-url", "origin"]).map_err(|_| {
        "the package has no 'origin' remote (publish from a git repo with a remote, or pass \
         --repo 'git+<URL>@<ref>')"
            .to_string()
    })?;
    let origin = origin.trim();
    if origin.is_empty() {
        return Err("the 'origin' remote is empty; use --repo 'git+<URL>@<ref>'".to_string());
    }
    let tag = format!("v{version}");
    // El tag debe existir (se publica un punto fijo, no el working tree).
    git_capture(root, &["rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}")])
        .map_err(|_| format!("the tag '{tag}' does not exist in the repo; create it (git tag {tag}) before publish"))?;
    Ok(format!("git+{origin}@{tag}"))
}

/// Corre `git -C <cwd> <args>` y devuelve su stdout, o `Err` si el estado no es 0.
fn git_capture(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// `ray update`: refresca el índice remoto y **re-resuelve** las dependencias del índice a la versión
/// más alta que satisface su requisito (ignora el lock previo), reescribiendo `ray.lock` (M51c).
fn cmd_update(_args: &[String]) {
    let Some(m) = load_manifest() else {
        eprintln!("no project: missing 'ray.toml'");
        process::exit(64);
    };
    if m.dependencies.is_empty() {
        let stale = if crate::deps::clear_stale(&m.root) { " (stale ray.lock/.ray-deps removed)" } else { "" };
        println!("'{}' declares no dependencies{stale}", m.name);
        return;
    }
    match crate::deps::update(&m) {
        Ok(_) => println!("dependencies updated to the newest compatible versions"),
        Err(e) => {
            eprintln!("error updating dependencies: {e}");
            process::exit(65);
        }
    }
    // M369: el paquete web de cada dependencia, enlazado en node_modules/ para el editor.
    link_web_packages(&m, true);
}

/// `ray yank <nombre>@<versión> [--undo]`: marca una versión publicada como **retirada** en el índice
/// (o la restaura con `--undo`), M51c. Una versión retirada no se elige en nuevas resoluciones, pero
/// un lock que ya la fijó la sigue usando (no rompe builds existentes). Edita el índice local; el
/// autor hace commit/push del repo del índice.
fn cmd_yank(args: &[String]) {
    let (undo, rest) = take_flag_bool(args, "--undo");
    let Some(spec) = rest.first().map(String::as_str) else {
        eprintln!("usage: ray yank <name>@<version> [--undo]");
        process::exit(64);
    };
    let Some((name, see)) = spec.split_once('@') else {
        eprintln!("usage: ray yank <name>@<version> (the version is required)");
        process::exit(64);
    };
    let Some(m) = load_manifest() else {
        eprintln!("no project: missing 'ray.toml' (to locate the index)");
        process::exit(64);
    };
    let index = match crate::deps::index_dir(&m) {
        Ok(Some(dir)) => dir,
        Ok(None) => {
            eprintln!("the package index is disabled ('index = \"\"' or empty RAY_INDEX)");
            process::exit(65);
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(65);
        }
    };
    match crate::index::set_yanked(&index, name, see, !undo) {
        Ok(()) => {
            let verb = if undo { "restored" } else { "yanked" };
            println!("version {name} {see} {verb} in the index");
            println!("note: commit and push '{name}.toml' to share the change.");
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(65);
        }
    }
}

/// `ray fetch`: descarga a `.ray-deps/` las dependencias declaradas en `ray.toml` que aún no
/// estén presentes (M39c-2a). Requiere estar en un proyecto (con manifiesto).
fn cmd_fetch(_args: &[String]) {
    let Some(m) = load_manifest() else {
        eprintln!("no project: missing 'ray.toml' with the dependencies to download");
        process::exit(64);
    };
    if m.dependencies.is_empty() {
        let stale = if crate::deps::clear_stale(&m.root) { " (stale ray.lock/.ray-deps removed)" } else { "" };
        println!("'{}' declares no dependencies{stale}", m.name);
        return;
    }
    // `asegurar` resuelve el grafo COMPLETO (directas + transitivas) y devuelve cuántas descargó.
    match crate::deps::ensure(&m) {
        Ok(0) => println!("dependencies up to date"),
        Ok(n) => println!("{n} dependency(ies) downloaded (including transitive)"),
        Err(e) => {
            eprintln!("error downloading dependencies: {e}");
            process::exit(65);
        }
    }
    // M369: el paquete web de cada dependencia, enlazado en node_modules/ para el editor.
    link_web_packages(&m, true);
}

/// `ray fmt <archivo>`: imprime la versión canónica por stdout.
/// `ray fmt <file>… [--write]`. Sin `--write` imprime la versión canónica a stdout (un solo archivo,
/// el comportamiento de siempre); con `--write` la escribe EN EL SITIO, y admite varios archivos
/// (`ray fmt --write src/*.ray`). No recorre directorios: qué extensiones entran y qué se ignora es
/// una decisión propia, y el glob del shell ya cubre el caso común.
fn cmd_fmt(args: &[String]) {
    let write = args.iter().any(|a| a == "--write" || a == "-w");
    let given: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if given.is_empty() {
        eprintln!("usage: ray fmt <file | dir>... [--write]");
        process::exit(64);
    }
    // raymcp #306: un DIRECTORIO se expande a todos sus `.ray` (sin `.ray-deps/`, ocultos ni
    // `target/`), como `ray check .` toma el proyecto. Sin `--write`, un directorio no imprime
    // (serían varios archivos): COMPRUEBA — lista los que cambiarían y sale 1 si hay alguno.
    let mut paths: Vec<String> = Vec::new();
    let mut had_dir = false;
    for g in &given {
        if Path::new(g.as_str()).is_dir() {
            had_dir = true;
            let found = ray_files_under(Path::new(g.as_str()));
            if found.is_empty() {
                eprintln!("ray fmt: no .ray files under '{g}'");
                process::exit(64);
            }
            paths.extend(found.into_iter().map(|p| p.to_string_lossy().into_owned()));
        } else {
            paths.push((*g).clone());
        }
    }
    if !write {
        if had_dir {
            let mut pending = 0usize;
            for path in &paths {
                let source = read_source(path);
                if format_source_of(path, &source) != source {
                    println!("would format {path}");
                    pending += 1;
                }
            }
            if pending == 0 {
                println!("already formatted ({} file(s))", paths.len());
                return;
            }
            eprintln!("{pending} file(s) would change: run `ray fmt --write` to rewrite them");
            process::exit(1);
        }
        if paths.len() > 1 {
            eprintln!("usage: ray fmt <file> (several files require --write)");
            process::exit(64);
        }
        format_file(&paths[0]);
        return;
    }
    let mut changed = 0usize;
    for path in &paths {
        // Solo se reescribe si el texto CAMBIA: así `--write` no toca el mtime de lo que ya está
        // canónico (importante para make/watchers y para que el diff de un repo formateado sea vacío).
        let source = read_source(path);
        let formatted = format_source_of(path, &source);
        if formatted != source {
            if let Err(e) = std::fs::write(path.as_str(), &formatted) {
                eprintln!("format error: could not write {}: {}", path, e);
                process::exit(74);
            }
            println!("formatted {}", path);
            changed += 1;
        }
    }
    if changed == 0 {
        println!("already formatted ({} file(s))", paths.len());
    }
}

// M40.4: `ray doc <archivo>` imprime la documentación Markdown de la superficie pública del archivo.
/// `ray templ <ruta>...`: compila cada template `.ray.html` (o todos los de un directorio,
/// recursivo) a su módulo raylang generado (`.ray` al lado, commiteable). M55.
/// `ray build --templates-only [ruta...]` (M99, antes el subcomando `ray templ` de M55): compila los
/// `.ray.html` dados —archivos o directorios, recursivo— a módulos raylang tipados. Sin rutas usa la
/// raíz del proyecto (`ray.toml`) o el directorio actual. Regenera SIEMPRE, sin mirar mtimes.
fn build_templates(args: &[String]) {
    // Sin rutas: la raíz del proyecto, o `.` si se invoca fuera de un proyecto.
    let default_root = load_manifest()
        .map(|m| m.root.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string());
    let owned: Vec<String>;
    let args: &[String] = if args.is_empty() {
        owned = vec![default_root];
        &owned
    } else {
        args
    };
    let mut entries: Vec<PathBuf> = Vec::new();
    for a in args {
        let p = Path::new(a);
        if p.is_dir() {
            collect_templates(p, &mut entries);
        } else if a.ends_with(".ray.html") {
            entries.push(p.to_path_buf());
        } else {
            eprintln!("'{a}' is not a .ray.html nor a directory");
            process::exit(64);
        }
    }
    entries.sort();
    if entries.is_empty() {
        eprintln!("no .ray.html templates found");
        process::exit(64);
    }
    for e in &entries {
        match crate::templ::generate_file(e) {
            Ok(out) => println!("generated: {}", out.display()),
            Err(msg) => {
                eprintln!("{msg}");
                process::exit(65);
            }
        }
    }
}

// Recolecta los `.ray.html` de un directorio, recursivo (orden estable: se ordenan al final).
// Salta los directorios ocultos (`.git`, `.ray-deps`): sus templates no son del proyecto.
fn collect_templates(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                collect_templates(&p, out);
            } else if p.to_string_lossy().ends_with(".ray.html") {
                out.push(p);
            }
        }
    }
}

// M102: la regeneración automática de templates (M55, `regen_stale_templates`) desapareció — el
// loader compila cada `.ray.html` EN MEMORIA al resolver su import; no hay `.ray` generado en el
// proyecto ni staleness por mtime. `ray build --templates-only` sigue materializando el generado
// bajo demanda (inspección).

/// M316 (findings #90): todos los archivos bajo `dir` como (ruta relativa a `base`, contenido).
/// Vacío si `dir` no existe.
fn read_tree(dir: &Path, base: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else { return out };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            out.extend(read_tree(&p, base));
        } else if let Ok(bytes) = fs::read(&p)
            && let Ok(rel) = p.strip_prefix(base)
        {
            out.push((rel.to_path_buf(), bytes));
        }
    }
    out
}

fn cmd_doc(args: &[String]) {
    const USAGE: &str = "usage: ray doc <file | std/<module> | <module>.<symbol> | <Type>.<method> | <builtin>>\n\
       Run it inside a project (a directory with ray.toml above it) to also resolve the project's own\n\
       modules and its dependencies (e.g. `ray doc webserver.local_token_ok` with net in [dependencies]).";
    let Some(path) = args.first() else {
        eprintln!("{USAGE}");
        process::exit(64);
    };
    // M316 (findings #84): `--help` es ayuda, no un símbolo.
    if path == "--help" || path == "-h" || path == "help" {
        println!("{USAGE}");
        return;
    }
    // M217 (ray-sublime #7): lo que no es un archivo es un SÍMBOLO — la misma resolución que
    // `ray_doc` del MCP: `std/ui` lista el módulo, `ui.MenuItem` o `json.parse` dan firma + doc.
    // M316 (findings #84): con el proyecto del directorio actual (el `ray.toml` más cercano hacia
    // arriba) como contexto, resuelve también sus módulos y sus dependencias de `.ray-deps`.
    // Un DIRECTORIO con ese nombre no es un archivo que documentar: `ray doc kernel` es la
    // cápsula `kernel/mod.ray`, también cuando `kernel/` está a la vista desde aquí.
    if !Path::new(path).is_file() {
        let root = std::env::current_dir().ok().and_then(|d| {
            let mut d = d;
            loop {
                if d.join("ray.toml").is_file() {
                    return Some(d);
                }
                if !d.pop() {
                    return None;
                }
            }
        });
        let text = mcp::doc_text_in(path, root.as_deref());
        if text.contains("is not a builtin, a prelude function, nor a public std/* function") {
            eprintln!("{text}");
            process::exit(66);
        }
        println!("{text}");
        return;
    }
    // rayhotel #485: por ARCHIVO — una fachada (`dir/mod.ray`) documenta también lo que
    // re-exporta con `pub from`, y se titula con el nombre de su cápsula.
    match crate::raydoc::generate_file(std::path::Path::new(path)) {
        Ok(md) => print!("{md}"),
        Err(e) => {
            eprintln!("documentation error: {e}");
            process::exit(65);
        }
    }
}

// ── Modo legado (compatibilidad con la interfaz por flags) ───────────────────────────

fn legacy(rest: &[String]) {
    // M99: un subcomando que SE MOVIÓ cae aquí y se interpretaría como nombre de archivo, con un
    // "could not read module 'publish'" que no dice nada. Se intercepta antes para señalar el destino.
    // (raylang no está publicado: son redirecciones de cortesía, no alias — el comando viejo NO corre.)
    if let Some(first) = rest.first() {
        let moved = match first.as_str() {
            "publish" => Some("ray registry publish"),
            "yank" => Some("ray registry yank"),
            // M248: `ray keygen` vuelve a existir (la clave de firma de la APP; la de publicación
            // de paquetes sigue en `ray registry keygen`), así que ya no redirige.
            "index-verify" => Some("ray registry verify"),
            "templ" => Some("ray build --templates-only"),
            _ => None,
        };
        if let Some(dest) = moved {
            eprintln!("'ray {first}' moved: use `{dest}` (see `ray help`)");
            process::exit(64);
        }
        // M217 (ray-sublime #10): un primer argumento que no es flag ni archivo existente ni termina
        // en `.ray` era "could not read module 'check'" — parecía un módulo, no un subcomando.
        if !first.starts_with('-') && !first.ends_with(".ray") && !first.ends_with(".ray.html") && !Path::new(first).exists() {
            eprintln!("unknown subcommand '{first}' (run `ray help` for the list)");
            process::exit(64);
        }
    }
    // M38.4: `--deterministic` (order-independent) fuerza el scheduler M:1 reproducible. Se extrae antes de
    // todo el parseo por-posición del modo legado.
    let (deterministic, rest) = take_flag_bool(rest, "--deterministic");
    if deterministic {
        crate::vm::set_deterministic(true);
    }
    let rest = &rest[..];
    // --lsp / --repl sin archivo.
    if rest.len() == 1 && rest[0] == "--lsp" {
        lsp::run();
        return;
    }
    if rest.len() == 1 && rest[0] == "--repl" {
        if let Some(m) = manifest_or_warn(&project_dir()) {
            apply_tls_default(&m);
        }
        repl::run();
        return;
    }
    // --fmt <archivo>.
    if rest.len() == 2 && rest[0] == "--fmt" {
        format_file(&rest[1]);
        return;
    }
    // SPIKE P2.b: emite el código Rust del subconjunto soportado a stdout (evaluación de rendimiento).
    if rest.len() == 2 && rest[0] == "--emit-rust" {
        emit_rust(&rest[1]);
        return;
    }
    // [--vm | --interp | --test] <archivo> [args...].
    let mut idx = 0;
    let (mut use_interp, mut test_mode) = (false, false);
    match rest.first().map(String::as_str) {
        Some("--interp") => {
            use_interp = true;
            idx = 1;
        }
        Some("--vm") => idx = 1, // ya es el default; se acepta por compatibilidad
        Some("--test") => {
            test_mode = true;
            idx = 1;
        }
        _ => {}
    }
    if idx >= rest.len() {
        eprintln!("usage: ray <subcommand>   (ray help for the list)   |   ray run <file>");
        process::exit(64); // EX_USAGE
    }
    let path = rest[idx].clone();
    if test_mode {
        run_tests(&path, rest.get(idx + 1).map(String::as_str));
    } else {
        run_file(&path, rest[idx + 1..].to_vec(), use_interp, None, None);
    }
}

// ── Piezas compartidas ───────────────────────────────────────────────────────────────

/// Resuelve el archivo a procesar (run/build/test) y el contexto de proyecto (M39b).
/// `explicit`: el archivo dado en la línea de comandos, si lo hay. `banner`: imprime
/// "compilando <nombre> v<versión>" (para `build`). Prioridad: (1) el archivo explícito;
/// (2) la entrada del manifiesto (`ray.toml` subiendo desde el cwd); (3) `src/main.ray` en
/// el cwd; si nada, error de uso. Avisa —una vez— si el manifiesto declara dependencias
/// (aún no se resuelven, M39c).
fn resolve_entry(explicit: Option<&str>, banner: bool) -> String {
    // raymcp #306: un DIRECTORIO (`ray run .`, `ray check app/`) es «el proyecto que vive ahí».
    let explicit = explicit.filter(|p| !adopt_project_dir(p));
    if let Some(p) = explicit {
        adopt_project_of(p);
    }
    let manifest = load_manifest();
    if let Some(m) = &manifest {
        if banner {
            eprintln!("compiling {} v{}", m.name, m.version);
        }
        // Auto-descarga (M39c-2a, estilo cargo): asegura que las dependencias declaradas estén en
        // `.ray-deps/` antes de cargar el programa. Las presentes se saltan (sin red); si falta
        // alguna se clona de git. Un fallo de descarga aborta con 65 (no se puede compilar sin ella).
        if !m.dependencies.is_empty()
            && let Err(e) = crate::deps::ensure(m)
        {
            eprintln!("error resolving dependencies: {e}");
            process::exit(65);
        }
        // M324 (ray808 #13): sin dependencias, un `ray.lock` huérfano (la última se quitó a mano
        // del ray.toml) y la caché que dejó se retiran también desde check/run/build/test, no solo
        // desde fetch/update. Solo con lock: un `.ray-deps/` a mano sin lock es vendoring local.
        if m.dependencies.is_empty() && crate::deps::clear_stale_if_locked(&m.root) {
            eprintln!("'{}' declares no dependencies: stale ray.lock/.ray-deps removed", m.name);
        }
    }
    if let Some(p) = explicit {
        return p.to_string();
    }
    if let Some(m) = &manifest {
        let entry = m.entry_path();
        if !entry.is_file() {
            if is_library_package(m) {
                eprintln!(
                    "'{}' is a library package (no `entry` in [package] and no src/main.ray): check it with `ray check` and test it with `ray test`; a program needs `entry = \"src/main.ray\"` (or another file with `fn main`)",
                    m.name
                );
            } else {
                eprintln!("the manifest '{}' points to a nonexistent entry: '{}'", m.name, entry.display());
            }
            process::exit(66);
        }
        return entry.to_string_lossy().into_owned();
    }
    let def = "src/main.ray";
    if let Some(dir) = PROJECT_DIR.get() {
        // Un directorio adoptado sin `ray.toml` (solo `src/main.ray`): la entrada va bajo él.
        let entry = dir.join(def);
        if entry.is_file() {
            return entry.to_string_lossy().into_owned();
        }
    }
    if Path::new(def).exists() {
        def.to_string()
    } else {
        eprintln!("no file given and no project (missing 'ray.toml' or 'src/main.ray')");
        process::exit(64);
    }
}

/// M360 (rayauth R36): un paquete-LIBRERÍA es un proyecto sin `entry` declarado y sin
/// `src/main.ray`: sus módulos son la superficie, no hay programa que correr.
fn is_library_package(m: &Manifest) -> bool {
    !m.entry_declared && !m.entry_path().is_file()
}

/// raymcp #306: todos los `.ray` bajo `dir` (para `ray fmt <dir>`): el mismo recorrido que
/// `library_modules`, con `tests/` incluido (son archivos del usuario que también se formatean).
fn ray_files_under(dir: &Path) -> Vec<PathBuf> {
    walk_ray_files(dir, false)
}

/// Los módulos de un paquete-librería: todo `.ray` bajo la raíz, menos `tests/` (van aparte),
/// la caché `.ray-deps/` y los directorios ocultos. Ordenados, para una salida determinista.
fn library_modules(root: &Path) -> Vec<PathBuf> {
    walk_ray_files(root, true)
}

/// El recorrido común: recursivo y ordenado; salta los directorios ocultos (`.ray-deps/`,
/// `.git/`), `target/` y `node_modules/` (el árbol del frontend, M369: decenas de miles de
/// entradas), y `tests/` solo si `skip_tests`.
fn walk_ray_files(root: &Path, skip_tests: bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, skip_tests: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                let skip = name.starts_with('.') || name == "target" || name == "node_modules" || (skip_tests && name == "tests");
                if !skip {
                    walk(&p, skip_tests, out);
                }
            } else if p.extension().is_some_and(|e| e == "ray") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, skip_tests, &mut out);
    out
}

/// Las raíces de dependencias para el loader (M39c): la caché `.ray-deps/` en la raíz del
/// proyecto (junto al `ray.toml`), si existe. Un paquete descargado vive en `.ray-deps/<dep>/`
/// como cápsula; el loader busca ahí tras la raíz del proyecto. Sin proyecto ni caché, `[]`
/// (comportamiento idéntico a antes: el loader resuelve solo contra la raíz del archivo).
fn dependency_roots() -> crate::loader::DepRoots {
    // M40.8a: caché `.ray-deps/` + el padre de cada dependencia por ruta. La lógica vive en
    // `deps::dependency_roots_for` (compartida con el LSP → un archivo diagnostica con las MISMAS
    // raíces con las que corre). La stdlib no es raíz de disco: va embebida (M40.5).
    crate::deps::dependency_roots_for(&project_dir())
}

/// M366 (ray-ds): el directorio desde el que se busca el `ray.toml` (subiendo). Es el cwd, salvo
/// que el cwd NO esté dentro de un proyecto y el archivo explícito de la línea de comandos sí:
/// entonces es el directorio del archivo (`adopt_project_of`). Lo comparten `load_manifest` y
/// `dependency_roots`, para que el manifiesto y las raíces de dependencias sean siempre del
/// MISMO proyecto (y el mismo que `configure_embed` y el LSP ven desde el archivo).
fn project_dir() -> PathBuf {
    PROJECT_DIR
        .get()
        .cloned()
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

static PROJECT_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// M366: `ray run tools/src/main.ray` desde la raíz de un repo sin `ray.toml` propio (un monorepo
/// con el proyecto raylang en `tools/`) tomaba el programa SIN proyecto: `tools/ray.toml` y sus
/// `[dependencies]` no se leían, y un `path:` hacia un paquete hermano no resolvía (ray-ds
/// copiaba el módulo a mano). Si el cwd no pertenece a ningún proyecto, el proyecto es el del
/// archivo — como ya hacían `configure_embed` y el LSP. Un cwd DENTRO de un proyecto manda, como
/// siempre (un archivo de fuera se trata como módulo suelto de ese proyecto).
/// raymcp #306: `ray check .`, `ray run app/`, `ray test .`, `ray fmt src/` — un DIRECTORIO como
/// argumento es «el proyecto que vive ahí», como en las herramientas MCP (`path` = directorio) y
/// en `cargo run --manifest-path`. Si `arg` es un directorio lo adopta como proyecto (el `ray.toml`
/// más cercano por encima, o el propio directorio si tiene `src/main.ray`) y devuelve `true`: el
/// llamador sigue como si no hubiera argumento. Un directorio que no es un proyecto aborta con
/// 64 y un mensaje que orienta (antes: «could not read module 'main' (.): Is a directory»).
/// ¿`arg` es `.` o un directorio con `ray.toml` o `src/main.ray` directamente dentro? (Lo que
/// `ray test <dir>` acepta como proyecto; los demás subcomandos aceptan cualquier directorio.)
fn is_project_root_dir(arg: &str) -> bool {
    let p = Path::new(arg);
    arg == "." || (p.is_dir() && (p.join("ray.toml").is_file() || p.join("src/main.ray").is_file()))
}

fn adopt_project_dir(arg: &str) -> bool {
    let p = Path::new(arg);
    if !p.is_dir() {
        return false;
    }
    let dir = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let root = match Manifest::find(&dir) {
        Some(toml) => toml.parent().map(Path::to_path_buf).unwrap_or(dir),
        None if dir.join("src/main.ray").is_file() => dir,
        None => {
            eprintln!(
                "'{arg}' is a directory but not a project (no ray.toml above it and no src/main.ray inside): pass a .ray file, or run the command inside the project"
            );
            process::exit(64);
        }
    };
    crate::ffi::set_project_dir(root.clone());
    let _ = PROJECT_DIR.set(root);
    true
}

fn adopt_project_of(entry: &str) {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if Manifest::find(&cwd).is_some() {
        return;
    }
    let dir = match Path::new(entry).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => return,
    };
    let dir = dir.canonicalize().unwrap_or(dir);
    if Manifest::find(&dir).is_some() {
        crate::ffi::set_project_dir(dir.clone());
        let _ = PROJECT_DIR.set(dir);
    }
}

/// Carga el manifiesto del proyecto que contiene el directorio actual. `None` si no hay
/// proyecto; un `ray.toml` mal formado aborta con 65 (error de compilación de la config).
fn load_manifest() -> Option<Manifest> {
    match Manifest::load(&project_dir()) {
        Ok(m) => {
            if let Some(m) = &m {
                check_required_raylang(m);
            }
            m
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(65);
        }
    }
}

/// M309 (findings #65): `[package] raylang = "X"` es la versión mínima del lenguaje que el
/// proyecto exige. Un toolchain más viejo se niega (65); uno de DESARROLLO (`+dev.<sha>`, la
/// HEAD del repo) avisa una vez: lo que compila con él puede no compilar con la release X.
fn check_required_raylang(m: &Manifest) {
    let Some(req) = m.raylang.as_deref() else { return };
    let current = env!("CARGO_PKG_VERSION");
    let (Some(want), Some(have)) = (crate::semver::parse_version(req), crate::semver::parse_version(current)) else {
        eprintln!("ray.toml: [package] raylang = \"{req}\" is not a version (expected MAJOR.MINOR.PATCH)");
        process::exit(65);
    };
    if have < want {
        eprintln!("this project requires raylang {req} or newer; this toolchain is {} — update with `ray upgrade`", env!("RAYLANG_VERSION_FULL"));
        process::exit(65);
    }
    if !env!("RAYLANG_BUILD_SUFFIX").is_empty() {
        eprintln!("warning: raylang {} is a development build; the project pins raylang = \"{req}\" — code that compiles here may not compile with that release", env!("RAYLANG_VERSION_FULL"));
    }
}

/// Separa un `--interp` inicial del resto de argumentos.
fn take_interp(args: &[String]) -> (bool, Vec<String>) {
    match args.split_first() {
        Some((f, rest)) if f == "--interp" => (true, rest.to_vec()),
        _ => (false, args.to_vec()),
    }
}

/// M38.4: extrae un flag booleano sin valor (p. ej. `--deterministic`) de CUALQUIER posición de la lista y
/// devuelve `(presente, resto_sin_el_flag)`. Order-independent (a diferencia de `take_interp`), para que
/// `--deterministic` pueda combinarse libremente con `--interp`/`--fuel`/el archivo.
fn take_flag_bool(args: &[String], flag: &str) -> (bool, Vec<String>) {
    let present = args.iter().any(|a| a == flag);
    let rest = args.iter().filter(|a| a.as_str() != flag).cloned().collect();
    (present, rest)
}

/// Lee el fuente de un archivo o aborta con el código de E/S adecuado.
fn read_source(path: &str) -> String {
    match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("could not read '{}': {}", path, e);
            process::exit(66); // EX_NOINPUT
        }
    }
}

/// Runner de `@test` (M10.1; sobre el loader desde M101): sale con 0 (verde), 1 (fallos) o 65
/// (no compila). Interfaz legada `--test <archivo>`: una sola suite, con la raíz del archivo y
/// la caché de dependencias como raíces del loader.
fn run_tests(path: &str, filter: Option<&str>) {
    if !Path::new(path).is_file() {
        eprintln!("could not read '{}': no such file", path);
        process::exit(66); // EX_NOINPUT
    }
    process::exit(test_runner::run(&[PathBuf::from(path)], &dependency_roots(), filter));
}

/// Formateador (M29.2): imprime la versión canónica o aborta con el error.
/// SPIKE P2.b: carga + chequea + transpila a Rust e imprime el resultado (o el error del spike).
fn emit_rust(path: &str) {
    let (mut program, locate, multi) = load_and_locate(path);
    check_or_exit(&mut program, &locate, multi);
    match crate::transpile::transpile(&program) {
        Ok(t) => print!("{}", t.source),
        Err(e) => {
            eprintln!("{}", e);
            process::exit(65);
        }
    }
}

fn format_file(path: &str) {
    print!("{}", format_source_of(path, &read_source(path)));
}

/// El texto canónico de `source` según la extensión de `path`. Sale con 65 si no se puede formatear
/// (mismo código que el resto de errores de compilación). Lo comparten `ray fmt` y `ray fmt --write`.
fn format_source_of(path: &str, source: &str) -> String {
    let unit = resolve_indent(std::path::Path::new(path));
    // M55: un template `.ray.html` se formatea con SU formateador (etiquetas en su línea +
    // indentación por bloques del template), no con el de raylang.
    if path.ends_with(".ray.html") {
        match crate::templ::format_template(source, &unit) {
            Some(out) => return out,
            None => {
                eprintln!("format error: the template does not tokenize (unterminated delimiter)");
                process::exit(65);
            }
        }
    }
    match crate::fmt::format_source_with_indent(source, &unit) {
        Ok(out) => out,
        Err(e) => {
            eprintln!("format error: {}", e);
            process::exit(65);
        }
    }
}

/// La **unidad de indentación** para formatear `file`, resolviendo la config del proyecto (para que
/// `ray fmt` no imponga siempre 4 espacios). Precedencia: (1) `.editorconfig` más cercano
/// (`indent_style`/`indent_size`), (2) `ray.toml [fmt]`, (3) canónico = 4 espacios. `.editorconfig`
/// gana por ser el estándar dedicado; cada fuente rellena solo lo que la anterior no fijó.
fn resolve_indent(file: &std::path::Path) -> String {
    let (mut style, mut size) = crate::editorconfig::indent_for(file);
    if style.is_none() || size.is_none() {
        let dir = file.parent().unwrap_or(std::path::Path::new("."));
        if let Ok(Some(m)) = crate::manifest::Manifest::load(dir) {
            style = style.or(m.indent_style);
            size = size.or(m.indent_size);
        }
    }
    match style.as_deref() {
        Some("tab") => "\t".to_string(),
        _ => " ".repeat(size.unwrap_or(4).max(1)), // "space" o sin declarar → N espacios (def. 4)
    }
}

/// Un localizador de posiciones globales `(línea, col, len)` → `(fuente del módulo, nombre, línea
/// local, col, len)`, para renderizar errores contra el archivo correcto en programas multi-módulo
/// (L3). `col`/`len` viajan por él porque un módulo-TEMPLATE (M102-A2) los reescribe: la línea se
/// traduce al `.ray.html`, la fuente devuelta es la del template y el cursor degrada a línea
/// completa (col 1) — usar SIEMPRE los valores devueltos.
type Locate = Box<dyn Fn(usize, usize, usize) -> (String, String, usize, usize, usize)>;

/// Carga el archivo de entrada y sus imports (loader, M11.3), devolviendo el programa
/// fusionado, un localizador de posiciones y si hay más de un módulo.
fn load_and_locate(path: &str) -> (crate::ast::Program, Locate, bool) {
    let loaded = match loader::load_with_deps(Path::new(path), &dependency_roots()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{}", e.message);
            process::exit(65);
        }
    };
    locate_of(loaded)
}

/// Separa un programa cargado en (programa, localizador de posiciones, ¿multi-módulo?).
fn locate_of(loaded: loader::Loaded) -> (crate::ast::Program, Locate, bool) {
    // raybus #297: el nativo rotula asserts/panics con el módulo y la línea del usuario.
    crate::transpile::set_position_bands(loaded.modules.iter().map(|m| (m.start_line, m.name.clone())).collect());
    let modules = loaded.modules;
    let multi = modules.len() > 1;
    let locate: Locate = Box::new(move |gline: usize, col: usize, len: usize| {
        let m = modules.iter().rev().find(|m| m.start_line <= gline).unwrap_or(&modules[0]);
        // `saturating_sub`: una posición fallback `(0,0)` (p.ej. un error de runtime sin línea concreta,
        // como el deadlock declarado por un worker ocioso en M:N, o el fallback de fuel) da `gline < start_line`
        // → sin esto, restar underflowaría (usize). Para posiciones válidas (`gline >= start_line`) es idéntico.
        let local = gline.saturating_sub(m.start_line) + 1;
        let (source, local, col, len) = m.present(local, col, len);
        (source.to_string(), m.name.clone(), local, col, len)
    });
    (loaded.program, locate, multi)
}

/// Chequea el programa; si falla, re-corre la variante acumuladora y muestra TODOS los
/// errores (M33c) contra su módulo, y sale con 65.
fn check_or_exit(program: &mut crate::ast::Program, locate: &Locate, multi: bool) {
    check_or_exit_mode(program, locate, multi, true)
}

/// Como [`check_or_exit`]; con `require_main = false` (M270, `ray check` de un módulo sin `main`)
/// verifica como módulo: los cuerpos se comprueban igual, solo no se exige la entrada.
fn check_or_exit_mode(program: &mut crate::ast::Program, locate: &Locate, multi: bool, require_main: bool) {
    // M445 (pepa #321): los avisos se calculan ANTES del check (sobre el programa del usuario, sin
    // prelude ni bajadas) y se imprimen solo si compila — nunca cambian el código de salida.
    let warnings = checker::program_warnings(program);
    let print_warnings = || {
        for w in &warnings {
            let (source, name, local, col, len) = locate(w.line, w.col, w.len);
            let w = checker::Warning { line: local, col, ..w.clone() };
            let head = if multi { format!("[{}] {}", name, w) } else { w.to_string() };
            eprintln!("{}", diagnostic::render(&source, local, col, len, &head));
        }
    };
    if !require_main {
        let errors = checker::check_all_modulo(program);
        if errors.is_empty() {
            print_warnings();
            return;
        }
        for mut e in errors {
            let (source, name, local, col, len) = locate(e.line, e.col, e.len);
            e.line = local;
            e.col = col;
            let head = if multi { format!("[{}] {}", name, e) } else { e.to_string() };
            eprintln!("{}", diagnostic::render(&source, local, col, len, &head));
        }
        process::exit(65);
    }
    let backup = program.clone();
    if checker::check(program).is_err() {
        let mut copy = backup;
        for mut e in checker::check_all(&mut copy) {
            let (source, name, local, col, len) = locate(e.line, e.col, e.len);
            e.line = local;
            e.col = col;
            let head = if multi { format!("[{}] {}", name, e) } else { e.to_string() };
            eprintln!("{}", diagnostic::render(&source, local, col, len, &head));
        }
        process::exit(65);
    }
    print_warnings();
}

/// Carga, chequea y ejecuta un archivo (VM por defecto, `--interp` para el intérprete).
/// M147: fija la config de `std/embed` (raíz + dirs de `[native] embed`) desde el proyecto del
/// ENTRY — no del cwd: `ray run otra/app/src/main.ray` resuelve contra SU raíz. Sin manifiesto
/// o sin `[native] embed`, no se fija nada (std/embed responde Err de sin-config).
pub(crate) fn configure_embed(entry: &str) {
    configure_embed_with(entry, true)
}

/// Como [`configure_embed`]; `link_web = false` omite los enlaces `node_modules/` (M445: en el
/// dispositivo de `ray dev --device` no hay editor y un enlace dentro del snapshot rompía la
/// sincronización, pepa #332).
pub(crate) fn configure_embed_with(entry: &str, link_web: bool) {
    // Canonicalizar primero: los ancestros de una ruta relativa terminan en "" (raíz vacía).
    let dir = match Path::new(entry).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let dir = dir.canonicalize().unwrap_or(dir);
    if let Some(m) = manifest_or_warn(&dir) {
        // M247: identidad de la app para std/update (`current()`, `app_id()`, clave pública).
        crate::builtins::set_app_info(
            m.app_id.clone().unwrap_or_default(),
            m.version.clone(),
            m.app_public_key.clone().unwrap_or_default(),
            effective_build(None, m.app_build),
        );
        // DESIGN §532: `[tls] post_quantum`, antes del primer uso de TLS.
        apply_tls_default(&m);
        let dirs = embed_dirs_of(&m);
        // M263: bajo `ray run` sin `ray dev`, la página sale del build embebido — si no existe
        // todavía, mejor decirlo que servir 404s.
        if let Some(f) = &m.frontend
            && let Some(dist) = &f.dist
            && env::var_os("RAY_FRONTEND_URL").is_none()
            && !m.root.join(dist).is_dir()
        {
            let how = f.build.as_deref().unwrap_or("the frontend build");
            eprintln!("note: frontend build '{dist}' not found — run `{how}` first, or use `ray dev`");
        }
        let mut sources = Vec::new();
        if !dirs.is_empty() {
            let root = m.root.canonicalize().unwrap_or_else(|_| m.root.clone());
            sources.push(crate::builtins::EmbedSource { root, dirs, prefix: String::new(), flat: false });
        }
        // M367: los assets de cada dependencia, bajo su nombre (en vivo desde su directorio).
        sources.extend(dependency_embed_sources(&m));
        if !sources.is_empty() {
            crate::builtins::set_embed_config(sources);
        }
        // M369: el paquete web de cada dependencia, enlazado en node_modules/ para el editor.
        if link_web {
            link_web_packages(&m, false);
        }
    }
}

/// El `ray.toml` de `dir`, o `None` si no hay. Un manifiesto que no se puede leer NO se calla: de él
/// salen la identidad de la app y `[tls] post_quantum`, y un interruptor mal escrito que se ignora
/// en silencio deja creer que surtió efecto (la interfaz legada `ray archivo.ray` no pasa por
/// `load_manifest`, que es quien lo convierte en error).
fn manifest_or_warn(dir: &Path) -> Option<Manifest> {
    match Manifest::load(dir) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("warning: {e} (the project settings in ray.toml are ignored)");
            None
        }
    }
}

/// DESIGN §532: fija el valor por defecto del híbrido post-cuántico del proyecto. Sin la clave se
/// repone el encendido (bajo `ray dev --device` esto corre en cada recarga). Solo cuenta antes del
/// primer uso de TLS del proceso; después, `pqkx::set_default` avisa.
fn apply_tls_default(m: &Manifest) {
    #[cfg(all(feature = "net-tls", not(target_arch = "wasm32")))]
    ray_runtime::pqkx::set_default(m.tls_post_quantum.unwrap_or(true));
    #[cfg(not(all(feature = "net-tls", not(target_arch = "wasm32"))))]
    let _ = m;
}

/// M247: hornea `[id, version, public_key, build]` del `ray.toml` de la entrada en el binario nativo
/// (`__app_info()`), con el número de compilación de `[app] build`; sin manifiesto, un programa
/// suelto (vacíos). `ray bundle` no pasa por aquí: hornea lo que escribe en sus metadatos.
pub(crate) fn configure_native_app_info(entry: &str) {
    let dir = match Path::new(entry).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let dir = dir.canonicalize().unwrap_or(dir);
    if let Some(m) = manifest_or_warn(&dir) {
        crate::transpile::set_native_app_info(
            m.app_id.clone().unwrap_or_default(),
            m.version.clone(),
            m.app_public_key.clone().unwrap_or_default(),
            effective_build(None, m.app_build),
            m.tls_post_quantum,
        );
    }
}

/// El número de compilación de la app: `--build N` manda sobre `[app] build`; sin ninguno, 1.
/// Es el que llevan el `CFBundleVersion` de iOS y el `versionCode` de Android, y el que devuelve
/// `process.app_build()`: una sola regla para los tres.
fn effective_build(flag: Option<u32>, declared: Option<u32>) -> u32 {
    flag.or(declared).unwrap_or(1)
}

fn run_file(path: &str, prog_args: Vec<String>, use_interp: bool, fuel: Option<u64>, heap: Option<usize>) {
    if (fuel.is_some() || heap.is_some()) && use_interp {
        eprintln!("--fuel/--heap are VM limits (product engine); they do not apply with --interp");
        process::exit(64);
    }
    runtime::set_program_args(prog_args);
    // M246: cómo relanzarse (`process.self_command()`): la toolchain + `run` + la entrada absoluta.
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "ray".into());
    let entry = Path::new(path).canonicalize().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string());
    let mut argv = vec![exe, "run".to_string()];
    if use_interp {
        argv.push("--interp".to_string());
    }
    argv.push(entry);
    runtime::set_self_command(argv);
    configure_embed(path);
    let (mut program, locate, multi) = load_and_locate(path);
    check_or_exit(&mut program, &locate, multi);
    if std::env::var("RAYLANG_TIME").is_ok() {
    }

    // Backend: VM por defecto (M35, el motor de producto), intérprete con `--interp`.
    // M35b: el intérprete solo está si la feature `interp` está activa; una release mínima
    // (`--no-default-features`) no lo trae y `--interp` avisa con claridad.
    let result = if use_interp {
        #[cfg(feature = "interp")]
        {
            crate::interpreter::run(&program)
        }
        #[cfg(not(feature = "interp"))]
        {
            let _ = &program;
            eprintln!("this build does not include the interpreter (compiled with --no-default-features); run on the VM, without --interp");
            process::exit(64);
        }
    } else {
        match compiler::compile_program(&program) {
            Ok(compiled) => vm::run_program_with_limit(&compiled, fuel, heap),
            Err(mut e) => {
                let (source, name, local, col, len) = locate(e.line, e.col, 1);
                e.line = local;
                e.col = col;
                let head = if multi { format!("[{}] {}", name, e) } else { e.to_string() };
                eprintln!("{}", diagnostic::render(&source, local, col, len, &head));
                process::exit(65);
            }
        }
    };

    match result {
        Ok(Value::Int(code)) => process::exit((code & 0xFF) as i32),
        Ok(_) => process::exit(0),
        Err(mut e) => {
            let trace = std::mem::take(&mut e.trace);
            // M79c: si el error cayó en el prelude o en la std (código que el usuario no
            // tiene delante), la cabecera y el `^` se reposicionan al PRIMER marco de
            // usuario — el assert fallido apunta al `assert(...)` del usuario, no al
            // `panic` del prelude. La traza completa se imprime igual (la entrada 0
            // sigue contando el sitio real). Sin marco de usuario → posición original.
            if let Some((line, col)) = first_user_frame(&trace, &locate) {
                e.line = line;
                e.col = col;
            }
            let (source, name, local, col, len) = locate(e.line, e.col, 1);
            e.line = local;
            e.col = col;
            let head = if multi { format!("[{}] {}", name, e) } else { e.to_string() };
            eprintln!("{}", diagnostic::render(&source, local, col, len, &head));
            for l in render_trace(&trace, &locate) {
                eprintln!("{}", l);
            }
            process::exit(70); // EX_SOFTWARE
        }
    }
}

/// M79c: el primer marco de la traza que es código de USUARIO — en banda (no el prelude,
/// el único fuente inyectado sin banda propia) y fuera de la std embebida (`std` /
/// `std/…`). Devuelve su posición GLOBAL (quien llama la localiza después). `None` si no
/// hay traza o ningún marco califica.
fn first_user_frame(trace: &[runtime::TraceFrame], locate: &Locate) -> Option<(usize, usize)> {
    trace.iter().find_map(|f| {
        let (source, name, local, _col, _len) = locate(f.line, f.col, 1);
        let in_band = local <= source.lines().count();
        let is_std = name == "std" || name.starts_with("std/");
        if in_band && !is_std { Some((f.line, f.col)) } else { None }
    })
}

/// M79: renderiza la traza de llamadas de un error de runtime, una línea por marco
/// (`en <fn> (<módulo>:L:C)` el más interno, `desde …` los llamadores), localizada por
/// bandas como la cabecera. Una posición **fuera de banda** (línea local mayor que el
/// fuente del módulo) solo puede venir del prelude —el único fuente inyectado sin banda
/// propia— y se etiqueta `prelude` con su línea original. Con un solo marco no se
/// imprime nada (la cabecera ya lo dice todo); con recursión profunda se trunca
/// (primeros 6 + `…` + últimos 5), la traza completa no aporta.
fn render_trace(trace: &[runtime::TraceFrame], locate: &Locate) -> Vec<String> {
    if trace.len() < 2 {
        return Vec::new();
    }
    let render_frame = |prefix: &str, f: &runtime::TraceFrame| {
        // `col` sale del locate: en un módulo-template es 1 (la columna del generado no existe
        // en el `.ray.html`); en uno normal es la de la traza (M102-A2).
        let (source, name, local, col, _len) = locate(f.line, f.col, 1);
        if local > source.lines().count() {
            format!("  {} {} (prelude:{}:{})", prefix, f.name, f.line, f.col)
        } else {
            format!("  {} {} ({}:{}:{})", prefix, f.name, name, local, col)
        }
    };
    let mut out = Vec::new();
    let n = trace.len();
    let (head, tail) = if n > 12 { (6, n - 5) } else { (n, n) };
    for (i, f) in trace.iter().enumerate() {
        if i >= head && i < tail {
            if i == head {
                out.push(format!("  … ({} marcos omitidos)", tail - head));
            }
            continue;
        }
        out.push(render_frame(if i == 0 { "en" } else { "from" }, f));
    }
    out
}

#[cfg(test)]
mod tests {
    /// rayreq #309: `--sign none`/`""` anula `[app] sign`; una identidad de Apple se reconoce.
    #[test]
    fn sign_none_disables_signing_and_apple_identities_are_recognized() {
        let m = crate::manifest::parse(
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[app]\nsign = \"Developer ID Application: Rayala (A2CY27N22G)\"\n",
            std::path::PathBuf::from("/proj"),
        )
        .unwrap();
        assert_eq!(super::signing_config(Some(&m), None, None, None).identity.as_deref(), Some("Developer ID Application: Rayala (A2CY27N22G)"));
        assert_eq!(super::signing_config(Some(&m), Some("none".into()), None, None).identity, None);
        assert_eq!(super::signing_config(Some(&m), Some("".into()), None, None).identity, None);
        assert_eq!(super::signing_config(Some(&m), Some("CN=Rayala".into()), None, None).identity.as_deref(), Some("CN=Rayala"));
        assert!(super::is_apple_signing_identity("Developer ID Application: Rayala (A2CY27N22G)"));
        assert!(super::is_apple_signing_identity("Apple Development: dev@example.com (TEAM)"));
        assert!(!super::is_apple_signing_identity("CN=Rayala, O=Rayala"));
        assert!(!super::is_apple_signing_identity("certs/rayala.pfx"));
    }

    /// M440 (rayreq #309): `[app.macos] sign` gana en macOS, `[app.windows] sign` en Windows, y
    /// `[app] sign` es el común; el flag y `none` siguen por encima.
    #[test]
    fn per_platform_signing_keys_pick_the_hosts_identity() {
        let m = crate::manifest::parse(
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[app]\nsign = \"common\"\nnotary = \"n-common\"\n\n[app.macos]\nsign = \"Developer ID Application: X (T)\"\nnotary = \"n-mac\"\n\n[app.windows]\nsign = \"CN=Rayala\"\n",
            std::path::PathBuf::from("/proj"),
        )
        .unwrap();
        let mac = super::signing_config_for("macos", Some(&m), None, None, None);
        assert_eq!(mac.identity.as_deref(), Some("Developer ID Application: X (T)"));
        assert_eq!(mac.notary.as_deref(), Some("n-mac"));
        let win = super::signing_config_for("windows", Some(&m), None, None, None);
        assert_eq!(win.identity.as_deref(), Some("CN=Rayala"));
        assert_eq!(super::signing_config_for("", Some(&m), None, None, None).identity.as_deref(), Some("common"));
        assert_eq!(super::signing_config_for("windows", Some(&m), Some("none".into()), None, None).identity, None);
        // ray-daw #515: `--notary none`/`""` apaga la notarización y deja la firma.
        for off in ["none", "", "NONE"] {
            let signed = super::signing_config_for("macos", Some(&m), None, Some(off.into()), None);
            assert_eq!(signed.notary, None);
            assert!(signed.notary_skipped);
            assert_eq!(signed.identity.as_deref(), Some("Developer ID Application: X (T)"));
        }
        assert!(!super::signing_config_for("macos", Some(&m), None, None, None).notary_skipped);
        // `notary = "none"` en el manifiesto es «sin perfil», no un perfil que apagar.
        let unset = crate::manifest::parse("[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[app]\nnotary = \"none\"\n", std::path::PathBuf::from("/proj")).unwrap();
        let s = super::signing_config_for("macos", Some(&unset), None, None, None);
        assert!(s.notary.is_none() && !s.notary_skipped);
        // `[app.macos] notary = "none"` sobre un `[app] notary` con valor: apagada, y se avisa.
        let over = crate::manifest::parse("[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[app]\nnotary = \"p\"\n\n[app.macos]\nnotary = \"none\"\n", std::path::PathBuf::from("/proj")).unwrap();
        let s = super::signing_config_for("macos", Some(&over), None, None, None);
        assert!(s.notary.is_none() && s.notary_skipped);
        assert_eq!(super::signing_config_for("macos", Some(&m), None, Some("other".into()), None).notary.as_deref(), Some("other"));
        let only_common = crate::manifest::parse(
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[app]\nsign = \"common\"\n",
            std::path::PathBuf::from("/proj"),
        )
        .unwrap();
        assert_eq!(super::signing_config_for("windows", Some(&only_common), None, None, None).identity.as_deref(), Some("common"));
    }

    /// M437: la poda reconoce los artefactos de un programa en sus tres formas y nunca los crates del
    /// runtime (que no llevan el sufijo `_<8 hex>`).
    #[test]
    fn native_cache_program_pkg_recognizes_program_artifacts_only() {
        let pkg = |s: &str| super::native_cache_program_pkg(s);
        assert_eq!(pkg("main_6a2f893b").as_deref(), Some("main_6a2f893b"));
        assert_eq!(pkg("main_6a2f893b.d").as_deref(), Some("main_6a2f893b"));
        assert_eq!(pkg("main_6a2f893b.exe").as_deref(), Some("main_6a2f893b"));
        assert_eq!(pkg("main_6a2f893b-1f2e3d4c5b6a7988").as_deref(), Some("main_6a2f893b"));
        assert_eq!(pkg("main_6a2f893b-1f2e3d4c5b6a7988.d").as_deref(), Some("main_6a2f893b"));
        assert_eq!(pkg("libprog_d266295e.a").as_deref(), Some("prog_d266295e"));
        assert_eq!(pkg("libprog_d266295e-1f2e3d4c.rlib").as_deref(), Some("prog_d266295e"));
        assert_eq!(pkg("my-app_1a2b3c4d").as_deref(), Some("my_app_1a2b3c4d"));
        assert_eq!(pkg("libmy_app_1a2b3c4d.a").as_deref(), Some("my_app_1a2b3c4d"));
        assert_eq!(pkg("__sqlite_err_test_b1f3be09").as_deref(), Some("__sqlite_err_test_b1f3be09"));
        for dep in ["libring-0a1b2c3d4e5f6789.rlib", "ray_runtime-0a1b2c3d4e5f6789", "ring-0a1b2c3d4e5f6789", "libc-0a1b2c3d", "rustls_pki_types-1234567890abcdef", "build", "deps", ".fingerprint", "ray-native.Cargo.lock", "CACHEDIR.TAG"] {
            assert_eq!(pkg(dep), None, "{dep}");
        }
    }

    /// M437: la poda retira los programas viejos y los que sobran del cupo, conserva siempre el recién
    /// compilado y jamás toca las dependencias del runtime; cubre `<perfil>/` y `<triple>/<perfil>/`.
    #[test]
    fn prune_native_cache_bounds_programs_and_keeps_runtime_deps() {
        use std::time::{Duration, SystemTime};
        let cache = std::env::temp_dir().join(format!("ray_prune_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        let touch = |rel: &str, age_days: u64| {
            let p = cache.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            if rel.ends_with('/') {
                std::fs::create_dir_all(&p).unwrap();
            } else {
                std::fs::write(&p, b"x").unwrap();
            }
            let t = SystemTime::now() - Duration::from_secs(age_days * 24 * 3600);
            // La poda mira la mtime de la ENTRADA (también si es un directorio). Abrir un directorio
            // en Windows exige FILE_FLAG_BACKUP_SEMANTICS.
            let mut opts = std::fs::File::options();
            opts.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                opts.custom_flags(0x0200_0000); // FILE_FLAG_BACKUP_SEMANTICS
            }
            opts.open(&p).unwrap().set_modified(t).unwrap();
        };
        // Programa viejo (10 días) con todas sus piezas, en debug y bajo un triple.
        for prof in ["debug", "aarch64-apple-ios/release"] {
            touch(&format!("{prof}/old_11111111"), 10);
            touch(&format!("{prof}/old_11111111.d"), 10);
            touch(&format!("{prof}/deps/old_11111111-aaaa.o"), 10);
            touch(&format!("{prof}/incremental/old_11111111-bbbb/"), 10);
            touch(&format!("{prof}/.fingerprint/old_11111111-cccc/"), 10);
            // Dependencias del runtime, también viejas: intocables.
            touch(&format!("{prof}/deps/libring-dddd.rlib"), 30);
            touch(&format!("{prof}/deps/libray_runtime-eeee.rlib"), 30);
            touch(&format!("{prof}/build/ring-ffff/"), 30);
        }
        // El recién compilado (pkg crudo con guion, como lo nombra cargo), con una pieza vieja (un build
        // en curso toca sus entradas una a una) y su lib normalizada con `_`.
        touch("debug/cur-x_22222222", 0);
        touch("debug/deps/cur_x_22222222-aaaa.o", 10);
        touch("debug/libcur_x_22222222.a", 10);
        // Un `incremental/` reciente de otra versión de ray: peso muerto, se va aunque sea de hoy.
        touch("debug/incremental/fresh_00000000-zzzz/", 0);
        // Programas recientes de sobra: 40 > cupo (32 − 1 por `keep`).
        for i in 0..40u32 {
            touch(&format!("debug/deps/fresh_{i:08x}-aaaa.o"), 1 + (i as u64 % 3));
        }
        let removed = super::prune_native_cache(&cache, Some("cur-x_22222222"));
        assert_eq!(removed, 2 + (40 - 31), "viejos en ambos perfiles + los que exceden el cupo");
        assert!(!cache.join("debug/old_11111111").exists());
        assert!(!cache.join("debug/incremental/old_11111111-bbbb").exists());
        assert!(!cache.join("aarch64-apple-ios/release/deps/old_11111111-aaaa.o").exists());
        assert!(cache.join("debug/cur-x_22222222").exists() && cache.join("debug/deps/cur_x_22222222-aaaa.o").exists());
        assert!(cache.join("debug/libcur_x_22222222.a").exists());
        assert!(!cache.join("debug/incremental/fresh_00000000-zzzz").exists());
        assert!(!cache.join("debug/incremental/old_11111111-bbbb").exists());
        assert!(cache.join("debug/deps/libring-dddd.rlib").exists());
        assert!(cache.join("aarch64-apple-ios/release/deps/libray_runtime-eeee.rlib").exists());
        assert!(cache.join("debug/build/ring-ffff").is_dir());
        let fresh_left = std::fs::read_dir(cache.join("debug/deps")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("fresh_")).count();
        assert_eq!(fresh_left, 31);
        // Segunda pasada: nada que podar (idempotente).
        assert_eq!(super::prune_native_cache(&cache, None), 0);
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// M370: `[app] opens` → CFBundleDocumentTypes (UTIs y extensiones) y `MimeType=`.
    #[test]
    fn app_opens_maps_to_document_types_and_mime_types() {
        let opens: Vec<String> = ["folder", ".ray", "text", "public.json", "image/png"].iter().map(|s| s.to_string()).collect();
        let plist = super::document_types_plist(&opens);
        assert!(plist.contains("<key>CFBundleDocumentTypes</key><array>"), "{plist}");
        assert!(plist.contains("<key>LSItemContentTypes</key><array><string>public.folder</string><string>public.plain-text</string><string>public.json</string><string>public.png</string></array>"), "{plist}");
        assert!(plist.contains("<key>CFBundleTypeExtensions</key><array><string>ray</string></array>"), "{plist}");
        assert_eq!(super::desktop_mime_line(&opens), "MimeType=inode/directory;application/x-ray;text/plain;image/png;\n");
        assert_eq!(super::document_types_plist(&[]), "");
        assert_eq!(super::desktop_mime_line(&[]), "");
    }

    /// M389 (ray-sublime #153): un MIME va al plist como su UTI (no como `public.data`), sin
    /// duplicados; un MIME sin UTI conocido no entra en macOS y avisa (Linux lo recibe tal cual).
    #[test]
    fn app_opens_translates_mime_types_to_utis_without_duplicates() {
        let opens: Vec<String> = ["image/png", "text/markdown", "image", "image/*", "public.png", "application/x-ray-thing", ".ray", ".ray"].iter().map(|s| s.to_string()).collect();
        let plist = super::document_types_plist(&opens);
        assert!(plist.contains("<key>LSItemContentTypes</key><array><string>public.png</string><string>net.daringfireball.markdown</string><string>public.image</string></array>"), "{plist}");
        assert!(plist.contains("<key>CFBundleTypeExtensions</key><array><string>ray</string></array>"), "{plist}");
        assert!(!plist.contains("public.data"), "{plist}");
        assert_eq!(super::desktop_mime_line(&opens), "MimeType=image/png;text/markdown;image/*;application/x-ray-thing;application/x-ray;\n");
        let w = super::open_type_warning("application/x-ray-thing").expect("sin UTI debe avisar");
        assert!(w.contains("has no known macOS type (UTI)"), "{w}");
        assert_eq!(super::open_type_warning("audio/wav"), None);
        assert_eq!(super::mime_to_uti("application/octet-stream"), Some("public.data"));
    }

    // M396 (rayplay #169): la lista de `--without` es una sola — validación, `--help` y REFERENCE.
    #[test]
    fn without_list_is_the_same_in_help_and_reference() {
        let joined = super::RT_SUBSYSTEMS.join(",");
        assert!(super::help_text().contains(&format!("--without {joined}]")), "el help lista exactamente RT_SUBSYSTEMS");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for file in ["REFERENCE.md", "REFERENCE.en.md"] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let row = text.lines().find(|l| l.starts_with("| `--without <")).unwrap_or_else(|| panic!("fila --without en {file}"));
            for name in super::RT_SUBSYSTEMS {
                assert!(row.contains(&format!("{name}")), "{file}: la fila de --without no nombra '{name}'");
            }
        }
    }

    /// M393 (#119): `install.sh` reescribe `Exec=` a la ubicación real conservando ` %F`, e `Icon=`
    /// solo si existe; se ejecuta de verdad con `sh` en un directorio temporal (HOME redirigido).
    #[cfg(unix)]
    #[test]
    fn linux_install_script_keeps_the_exec_arguments() {
        let base = std::env::temp_dir().join(format!("ray_install_sh_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("Probe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Probe"), "#!/bin/sh\necho probe\n").unwrap();
        std::fs::write(dir.join("Probe.desktop"), "[Desktop Entry]\nType=Application\nName=Probe\nExec=/build/machine/Probe %F\nMimeType=text/plain;\nTerminal=false\n").unwrap();
        std::fs::write(dir.join("install.sh"), super::linux_install_script("Probe")).unwrap();
        let out = std::process::Command::new("sh").arg(dir.join("install.sh")).env("HOME", &base).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let desktop = std::fs::read_to_string(dir.join("Probe.desktop")).unwrap();
        // (`pwd` devuelve la ruta lógica —en macOS `/var/…`, no `/private/var/…`— así que se mira el sufijo.)
        assert!(desktop.contains("/Probe/Probe %F\n") && desktop.contains("\nExec=/") && !desktop.contains("/build/machine/"), "{desktop}");
        assert!(!desktop.contains("Icon="), "{desktop}");
        assert!(base.join(".local/share/applications/Probe.desktop").is_file());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("Probe")).unwrap().permissions().mode() & 0o777, 0o755);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// M375 (ray-sublime #146): un `opens` que el sistema ignorará avisa; los reconocibles, no.
    #[test]
    fn app_opens_warns_about_values_the_system_will_ignore() {
        for ok in ["folder", "text", "image", "any", ".ray", "public.data", "com.example.doc", "image/png", " text "] {
            assert_eq!(super::open_type_warning(ok), None, "{ok}");
        }
        for bad in ["*", "data", "bogus", "", ".", "a b", "a/b/c", "image/"] {
            let w = super::open_type_warning(bad).unwrap_or_else(|| panic!("{bad:?} debía avisar"));
            assert!(w.starts_with("bundle: warning: [app] opens item '") && w.ends_with("the system will ignore it"), "{w}");
        }
    }

    /// #117: el slug del repo efectivo sale del JSON de `gh repo view`, no del remoto `origin`.
    #[test]
    fn kv_json_reads_the_repo_slug_from_gh_output() {
        let json = r#"{"isPrivate":false,"nameWithOwner":"ray-language/ray-sublime-releases"}"#;
        assert_eq!(super::kv_json(json, "nameWithOwner").as_deref(), Some("ray-language/ray-sublime-releases"));
        assert_eq!(super::kv_json(json, "missing"), None);
    }

    #[test]
    fn the_device_banner_orders_the_three_steps_and_degrades_without_color() {
        let qr = "█▀█\n▀▀▀";
        let plain = super::dev_device_banner("Notes", "org.raylang.notes.dev://10.0.0.2:5000/tok", "ray-dev://10.0.0.2:5000/tok", "/p", false, qr, false);
        assert!(!plain.contains("\x1b["), "sin ANSI:\n{plain}");
        let (i1, i2, i3) = (plain.find("1  Install").unwrap(), plain.find("2  Pair the phone").unwrap(), plain.find("3  Save a file").unwrap());
        assert!(i1 < i2 && i2 < i3, "{plain}");
        let qr_at = plain.find("█▀█").unwrap();
        assert!(i2 < qr_at && qr_at < plain.find("paste this link").unwrap(), "el QR va dentro del paso 2:\n{plain}");
        assert!(plain.contains("     org.raylang.notes.dev://10.0.0.2:5000/tok\n"), "{plain}");
        assert!(plain.contains("Notes-dev opens already paired"), "{plain}");
        assert!(plain.contains("ray dev-client ray-dev://10.0.0.2:5000/tok <dir>"), "{plain}");
        let paired = super::dev_device_banner("Notes", "u://x", "ray-dev://x", "/p", true, qr, true);
        assert!(paired.contains("Already paired") && paired.contains("\x1b[1;34mraylang dev\x1b[0m"), "{paired}");
    }

    /// M330 D3b: el cdylib de Android debe definir ÉL MISMO los símbolos JNI que el shell resuelve
    /// por nombre (M156); el staticlib de iOS solo `ray_start` (los `ray_ui_*` llegan del rlib).
    #[test]
    fn the_dev_library_source_defines_the_shell_symbols_per_platform() {
        let android = super::dev_lib_rust_source(true);
        for sym in [
            "ray_start",
            "JNI_OnLoad",
            "Java_org_raylang_shell_RayBridge_start",
            "Java_org_raylang_shell_RayBridge_pushEvent",
            "Java_org_raylang_shell_RayBridge_schemeOpen",
            "Java_org_raylang_shell_RayBridge_schemeStatus",
            "Java_org_raylang_shell_RayBridge_schemeHeaders",
            "Java_org_raylang_shell_RayBridge_schemeRead",
            "Java_org_raylang_shell_RayBridge_schemeClose",
            "Java_org_raylang_shell_RayBridge_capabilities",
            "Java_org_raylang_shell_RayBridge_devLink",
            "Java_org_raylang_shell_RayBridge_pickResult",
            "Java_org_raylang_shell_RayBridge_requestResult",
        ] {
            assert!(android.contains(&format!("fn {sym}(")), "Android dev lib lacks {sym}");
        }
        // M442: + pickResult (faltaba en la lib de desarrollo) y requestResult (std/notify).
        assert_eq!(android.matches("#[unsafe(no_mangle)]").count(), 13);
        let ios = super::dev_lib_rust_source(false);
        assert!(ios.contains("fn ray_start("));
        assert!(!ios.contains("JNI_OnLoad"));
        assert!(ios.contains("raylang::devlink::start_from_shell(None, None)"));
    }

    use super::*;

    #[test]
    fn the_build_flag_wins_over_the_manifest_and_the_default_is_one() {
        assert_eq!(effective_build(Some(7), Some(42)), 7);
        assert_eq!(effective_build(None, Some(42)), 42);
        assert_eq!(effective_build(Some(7), None), 7);
        assert_eq!(effective_build(None, None), 1);
    }

    #[cfg(all(feature = "watch", any(unix, windows)))]
    #[test]
    fn dev_event_relevance_matches_the_scan_criteria() {
        let dir = std::env::temp_dir().join(format!("ray-dev-pred-{}", std::process::id()));
        let src = dir.join("src");
        fs::create_dir_all(&src).unwrap();
        let root = fs::canonicalize(&dir).unwrap();
        // Fuentes vigilados: .ray, .ray.html y el manifiesto.
        assert!(is_watched_source(&root, &root.join("src/main.ray")));
        assert!(is_watched_source(&root, &root.join("pages/index.ray.html")));
        assert!(is_watched_source(&root, &root.join("ray.toml")));
        // Fuera: otras extensiones (incluye temporales de guardado atómico), artefactos, ocultos
        // y rutas ajenas a la raíz.
        assert!(!is_watched_source(&root, &root.join("src/main.ray.tmp")));
        assert!(!is_watched_source(&root, &root.join("src/.!92067!main.ray")));
        assert!(!is_watched_source(&root, &root.join("notes.md")));
        assert!(!is_watched_source(&root, &root.join("target/debug/x.ray")));
        assert!(!is_watched_source(&root, &root.join(".git/x.ray")));
        assert!(!is_watched_source(&root, Path::new("/elsewhere/main.ray")));
        // La regla del generado: un .ray con .ray.html hermano es artefacto, no fuente.
        fs::write(src.join("page.ray.html"), "<b>x</b>").unwrap();
        fs::write(src.join("page.ray"), "// generado").unwrap();
        assert!(!is_watched_source(&root, &root.join("src/page.ray")));
        assert!(is_watched_source(&root, &root.join("src/page.ray.html")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dev_polling_fallback_still_detects_changes() {
        // La variante de respaldo (builds --without watch / no-unix) se prueba directo.
        let dir = std::env::temp_dir().join(format!("ray-dev-poll-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.ray"), "fn main() {}\n").unwrap();
        let mut w = DevWatcher::Polling;
        let mut snapshot = scan_sources(&dir);
        assert!(w.wait_change(&dir, &mut snapshot).is_none(), "sin cambios no hay cambio");
        fs::write(dir.join("main.ray"), "fn main() { print(1); }\n").unwrap();
        let change = w.wait_change(&dir, &mut snapshot);
        assert!(
            change.is_some_and(|(p, _)| p.ends_with("main.ray")),
            "el cambio debe detectarse"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn host_triple_names_the_host_arch_and_os() {
        // M182: la puerta de las fibras decide por arquitectura y SO del target efectivo.
        // M184: el triple sale de `rustc -vV` — y estos tests los compila ese mismo rustc, así que
        // su `host:` es la arquitectura con la que se construyó este binario de test.
        let t = host_triple();
        assert!(t.starts_with(std::env::consts::ARCH), "{t}");
        assert!(t.contains(if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS }), "{t}");
    }

    #[test]
    fn rustc_host_line_is_the_source_of_truth() {
        // M184: `rustc -vV` es la autoridad sobre el target efectivo, no `env::consts::ARCH` (un
        // `ray.exe` x86_64 emulado en Windows ARM64 decía x86_64 mientras rustc compilaba aarch64).
        let vv = "rustc 1.98.1 (48a229cea 2026-09-01)\nbinary: rustc\ncommit-hash: 48a2\n\
                  host: aarch64-pc-windows-msvc\nrelease: 1.98.1\n";
        assert_eq!(parse_rustc_host(vv).as_deref(), Some("aarch64-pc-windows-msvc"));
        assert_eq!(parse_rustc_host("rustc 1.98.1\nrelease: 1.98.1\n"), None, "sin línea host");
        assert_eq!(parse_rustc_host("host:\n"), None, "host vacío no es un triple");
        // El respaldo sigue nombrando arquitectura y SO.
        let f = fallback_host_triple();
        assert!(f.contains(if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS }), "{f}");
    }

    #[test]
    fn windows_binaries_always_carry_their_extension() {
        // M186: en Windows un archivo sin `.exe` no es ejecutable desde el Explorador ni la consola
        // (CreateProcess sí lo lanza con ruta completa — por eso los tests no lo cazaron).
        assert_eq!(ensure_windows_extension("raydesk".into(), true, false), "raydesk.exe");
        assert_eq!(ensure_windows_extension("dist/app".into(), true, false), "dist/app.exe");
        // Ya la lleva (en cualquier caja): se respeta tal cual, sin duplicarla.
        assert_eq!(ensure_windows_extension("app.exe".into(), true, false), "app.exe");
        assert_eq!(ensure_windows_extension("app.EXE".into(), true, false), "app.EXE");
        // Otra extensión NO basta en Windows: `app.bin` tampoco arranca → se añade la que vale.
        assert_eq!(ensure_windows_extension("app.bin".into(), true, false), "app.bin.exe");
        // `--lib` produce el staticlib de MSVC.
        assert_eq!(ensure_windows_extension("prog".into(), true, true), "prog.lib");
        assert_eq!(ensure_windows_extension("prog.lib".into(), true, true), "prog.lib");
        // Fuera de un target Windows no se toca nada: `hello` es el nombre idiomático.
        assert_eq!(ensure_windows_extension("hello".into(), false, false), "hello");
        assert_eq!(ensure_windows_extension("libprog.a".into(), false, true), "libprog.a");
    }

    #[test]
    fn native_failure_hint_translates_missing_tools() {
        // M184: el fallo real de RayDesk en Windows ARM64 — clang ausente, enterrado en el log.
        let log = "  error occurred in cc-rs: failed to find tool \"clang\": program not found\n\
                   error: failed to run custom build command for `ring v0.17.14`\n";
        let hint = native_failure_hint(log, "aarch64-pc-windows-msvc").expect("debe reconocer clang");
        assert!(hint.contains("clang") && hint.contains("LLVM"), "{hint}");
        // El linker de MSVC y el compilador de C tienen su propio remedio.
        assert!(native_failure_hint("error: linker `link.exe` not found\n", "x86_64-pc-windows-msvc")
            .is_some_and(|h| h.contains("Build Tools")));
        assert!(native_failure_hint("error: linker `cc` not found\n", "x86_64-unknown-linux-gnu")
            .is_some_and(|h| h.contains("C compiler")));
        // Un error del PROGRAMA no se disfraza de problema de herramientas.
        assert_eq!(native_failure_hint("error[E0308]: mismatched types\n", "x86_64-apple-darwin"), None);
    }

    /// ray-daw #478: la librería de un `extern` que el enlazador no encuentra, con el mensaje de
    /// cada enlazador; el remedio nombra la librería y `[native] link_dirs`.
    #[test]
    fn native_failure_hint_names_the_library_the_linker_did_not_find() {
        for (log, lib) in [
            ("  = note: ld: library 'raydawhost' not found\n          clang: error: linker command failed\n", "raydawhost"),
            ("  = note: ld: library not found for -lanswer\n", "answer"),
            ("  = note: /usr/bin/ld: cannot find -lanswer: No such file or directory\n", "answer"),
            ("  = note: rust-lld: error: unable to find library -lsqlite3\n", "sqlite3"),
            ("  = note: LINK : fatal error LNK1181: cannot open input file 'zlib1.lib'\n", "zlib1"),
        ] {
            assert_eq!(missing_link_library(log).as_deref(), Some(lib), "{log}");
            let hint = native_failure_hint(log, "aarch64-apple-darwin").expect("da el remedio");
            assert!(hint.contains(&format!("'{lib}'")) && hint.contains("[native] link_dirs"), "{hint}");
        }
        // mold y lld-link; y una línea sin nombre legible no tapa la siguiente.
        assert_eq!(missing_link_library("mold: fatal: library not found: bridge\n").as_deref(), Some("bridge"));
        assert_eq!(missing_link_library("lld-link: error: could not open 'bridge.lib': no such file or directory\n").as_deref(), Some("bridge"));
        assert_eq!(missing_link_library("ld: cannot find -l:libfoo.a\nld: cannot find -lbar\n").as_deref(), Some("bar"));
        assert_eq!(missing_link_library("ld: library 'x' is fine, but 'y' not found\n"), None);
        assert_eq!(native_failure_hint("ld: library not found for -liconv\n", "aarch64-apple-darwin"), None);
        assert_eq!(native_failure_hint("LINK : fatal error LNK1181: cannot open input file 'Kernel32.lib'\n", "x86_64-pc-windows-msvc"), None);
        // Una librería de la toolchain no es de un `extern`: sin pista (no hay otra que casar).
        assert_eq!(native_failure_hint("  = note: ld: library 'System' not found\n", "aarch64-apple-darwin"), None);
        assert_eq!(native_failure_hint("  = note: /usr/bin/ld: cannot find -lgcc_s\n", "x86_64-unknown-linux-gnu"), None);
        // MSVC con la ruta entera: la librería es el archivo, no la unidad de disco.
        assert_eq!(missing_link_library("LINK : fatal error LNK1181: cannot open input file 'C:\\libs\\bridge.lib'\n").as_deref(), Some("bridge"));
        // Un símbolo que falta en una librería que SÍ se encontró no es este fallo.
        assert_eq!(missing_link_library("  = note: Undefined symbols for architecture arm64:\n  \"_answer\", referenced from:\n"), None);
    }

    #[test]
    fn native_windows_gaps_are_named_from_the_runtime_features() {
        // M169: solo los subsistemas `cfg(unix)` de ray-runtime; el resto (tls, crypto, sqlite,
        // regex, mimalloc, señales desde M168, procesos desde M175) compila en Windows.
        // M181: `watch` también compila en Windows — la lista de huecos está vacía.
        assert!(native_unsupported_on_windows(&["tls", "crypto", "sqlite", "regex", "mimalloc", "process", "ui", "ui-shell", "audio", "watch"]).is_empty());
        assert!(native_unsupported_on_windows(&[]).is_empty());
    }

    #[test]
    fn upgrade_asset_matches_release_scheme() {
        // M137: el nombre del asset debe coincidir con lo que publica release.yml.
        assert_eq!(
            upgrade_asset("macos", "aarch64").as_deref(),
            Some("raylang-aarch64-apple-darwin.tar.gz")
        );
        assert_eq!(
            upgrade_asset("linux", "x86_64").as_deref(),
            Some("raylang-x86_64-unknown-linux-gnu.tar.gz")
        );
        // Windows va por zip; M185: también en ARM64 (antes se instalaba la x86_64 emulada).
        assert_eq!(
            upgrade_asset("windows", "x86_64").as_deref(),
            Some("raylang-x86_64-pc-windows-msvc.zip")
        );
        assert_eq!(
            upgrade_asset("windows", "aarch64").as_deref(),
            Some("raylang-aarch64-pc-windows-msvc.zip")
        );
        // Una arquitectura desconocida no tiene asset.
        assert_eq!(upgrade_asset("linux", "riscv64"), None);
        assert_eq!(upgrade_asset("windows", "riscv64"), None);
    }

    #[test]
    fn an_emulated_build_is_told_about_its_native_twin() {
        // M187: el caso real — un `ray` x86_64 corriendo en una máquina Windows ARM64.
        let note = emulated_arch_note("windows", "x86_64", "aarch64").expect("hay build nativa");
        assert!(note.contains("raylang-aarch64-pc-windows-msvc.zip"), "{note}");
        assert!(note.contains("install.ps1"), "en Windows se reinstala con install.ps1\n{note}");
        assert!(note.contains("keeps the current architecture"), "dice qué NO hace upgrade\n{note}");
        // En unix el remedio es el otro instalador.
        assert!(
            emulated_arch_note("macos", "x86_64", "aarch64").is_some_and(|n| n.contains("install.sh")),
            "en unix se reinstala con install.sh"
        );
        // Sin emulación no hay nada que contar, y tampoco si la máquina no tiene asset.
        assert_eq!(emulated_arch_note("windows", "aarch64", "aarch64"), None);
        assert_eq!(emulated_arch_note("linux", "x86_64", "riscv64"), None, "sin build nativa, sin aviso");
    }

    #[test]
    fn upgrade_tag_from_latest_redirect() {
        // GitHub redirige `releases/latest` a `releases/tag/<tag>`.
        let url = "https://github.com/ray-language/raylang/releases/tag/v1.2.0";
        assert_eq!(tag_from_latest_url(url).as_deref(), Some("v1.2.0"));
        assert_eq!(tag_from_latest_url("https://github.com/o/r/releases/tag/v2.0.0/"), Some("v2.0.0".into()));
        // Sin releases no hay redirección a un tag → None (error claro aguas arriba).
        assert_eq!(tag_from_latest_url("https://github.com/o/r/releases"), None);
        assert_eq!(tag_from_latest_url("https://github.com/o/r/releases/tag/"), None);
    }
    /// pepa #345: `sounds` admite `*` en el nombre, y un WAV de más de 30 s o un formato que iOS
    /// no reproduce se avisan al empaquetar.
    #[test]
    fn sound_patterns_expand_and_ios_limits_are_warned() {
        assert!(super::wildcard_match("*.wav", "a.wav") && super::wildcard_match("alarm*", "alarm.caf") && super::wildcard_match("a*b*c", "aXbYc"));
        assert!(!super::wildcard_match("*.wav", "a.ogg") && !super::wildcard_match("a*b*c", "acb") && super::wildcard_match("x.wav", "x.wav"));
        let dir = std::env::temp_dir().join(format!("ray_sounds_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tones")).unwrap();
        // Un WAV mínimo: 8000 bytes/s y `secs` segundos de datos.
        let wav = |secs: usize| {
            let data = vec![0u8; 8000 * secs];
            let mut b = Vec::new();
            b.extend_from_slice(b"RIFF");
            b.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
            b.extend_from_slice(b"WAVEfmt ");
            b.extend_from_slice(&16u32.to_le_bytes());
            b.extend_from_slice(&[1, 0, 1, 0]);
            b.extend_from_slice(&8000u32.to_le_bytes());
            b.extend_from_slice(&8000u32.to_le_bytes());
            b.extend_from_slice(&[1, 0, 8, 0]);
            b.extend_from_slice(b"data");
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&data);
            b
        };
        std::fs::write(dir.join("tones/short.wav"), wav(2)).unwrap();
        std::fs::write(dir.join("tones/long.wav"), wav(36)).unwrap();
        std::fs::write(dir.join("tones/song.mp3"), b"x").unwrap();
        let names = |v: Vec<PathBuf>| v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names(super::expand_sound_pattern(&dir, "tones/*.wav").unwrap()), ["long.wav", "short.wav"]);
        assert_eq!(names(super::expand_sound_pattern(&dir, "tones/short.wav").unwrap()), ["short.wav"]);
        // Un comodín amplio no arrastra ocultos ni lo que no es audio.
        std::fs::write(dir.join("tones/.DS_Store"), b"x").unwrap();
        std::fs::write(dir.join("tones/README.txt"), b"x").unwrap();
        assert_eq!(names(super::expand_sound_pattern(&dir, "tones/*").unwrap()), ["long.wav", "short.wav", "song.mp3"]);
        assert!(super::expand_sound_pattern(&dir, "tones/*.caf").unwrap_err().contains("matches no file"));
        assert!(super::expand_sound_pattern(&dir, "tones/nope.wav").unwrap_err().contains("is not a file"));
        assert!(super::expand_sound_pattern(&dir, "*/a.wav").unwrap_err().contains("only allowed in the file name"));
        assert_eq!(super::wav_seconds(&wav(36)).map(|s| s.round() as i64), Some(36));
        assert!(super::ios_sound_warning(&dir.join("tones/short.wav")).is_none());
        assert!(super::ios_sound_warning(&dir.join("tones/long.wav")).unwrap().contains("is 36 s long"));
        assert!(super::ios_sound_warning(&dir.join("tones/song.mp3")).unwrap().contains("not a .caf, .aiff or .wav"));
        let _ = std::fs::remove_dir_all(&dir);
    }

}
