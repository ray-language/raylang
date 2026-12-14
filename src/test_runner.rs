//! Runner de pruebas `@test` (M10.1, ampliado en M13.2b; a nivel proyecto en M101).
//!
//! Un **cliente externo** del front-end + VM, en el espíritu del REPL (M8.2): usa solo la API
//! pública y **no toca** el checker ni los motores. Una función marcada con `@test` debe tener
//! firma `() -> bool` o `() -> unit` (la valida el checker):
//!   - `() -> bool`: pasa si devuelve `true`.
//!   - `() -> unit`: pasa si **no dispara** ningún `assert`/`panic` (M13.2a).
//!
//! **A nivel proyecto (M101)**: cada *suite* (archivo de entrada) se carga por el **loader**
//! (`load_with_deps`), así los `import` resuelven igual que bajo `ray run`, y las `@test` se
//! recolectan de **todos** los módulos fusionados (las de un módulo importado se reportan con su
//! nombre calificado, `math.double_ok`). Como el nombre global de una función de módulo
//! (`math::double_ok`) no lexea como fuente, el `main` sintético se **construye como AST** — lo
//! que además esquiva la visibilidad `pub` (el resolver del loader ya corrió: una `@test` privada
//! de su módulo sigue siendo llamable por su nombre global).
//!
//! **Aislamiento por prueba (M13.2b)**: cada test se ejecuta en su **propia** ejecución de la VM,
//! sintetizando un `main` que llama solo a esa prueba. Así un `panic`/aserción que falle aborta
//! *esa* ejecución y no la batería entera, y se captura su mensaje — con **ubicación** (M101):
//! `at módulo:línea:col`, reposicionada al primer marco de usuario (estilo M79c) para que un
//! `assert` fallido apunte al assert del usuario y no al `panic` del prelude.
//!
//! El código de salida (M101): **0** si todo pasó, **1** si hubo fallos, **65** si alguna suite no
//! compila. (Antes era el número de fallos: 256 fallos → exit 0 → un falso verde en CI.)

use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::ast::{BinaryOp, Block, Expr, ExprKind, Function, Program, Stmt, StmtKind, Type};
use crate::loader::{self, Loaded};
use crate::runtime::{TraceFrame, Value};
use crate::{checker, diagnostic};

/// Cómo se decide si una prueba pasa, según su tipo de retorno.
enum Kind {
    /// `() -> bool`: pasa si devuelve `true`.
    Bool,
    /// `() -> unit`: pasa si no dispara `assert`/`panic`.
    Unit,
}

/// Una prueba recolectada: su nombre global en el programa fusionado (`math::double_ok`), su
/// nombre de cara al usuario (`math.double_ok`) y su modo de veredicto.
struct Test {
    global: String,
    display: String,
    kind: Kind,
}

/// Una suite cargada: un archivo de entrada (el del proyecto, o un `tests/*.ray`) con su programa
/// fusionado y sus pruebas ya filtradas.
struct Suite {
    display: String,
    /// Ruta de la entrada de la suite (M312: ancla del build nativo — assets, `[app]`, nombre).
    path: PathBuf,
    loaded: Loaded,
    tests: Vec<Test>,
}

/// Ejecuta las pruebas de las suites y devuelve el código de salida: **0** todo verde, **1** hubo
/// fallos, **65** alguna suite no compila (las demás corren igual). Cada suite se carga con el
/// loader contra `dep_roots` (la caché de dependencias + la raíz del proyecto, para que un
/// `tests/*.ray` importe los módulos de `src/`). La **primera** suite es la del proyecto y
/// recolecta las `@test` de todos sus módulos (pruebas unitarias); las demás (`tests/*.ray`)
/// recolectan **solo las propias** — si importan un módulo del proyecto, sus pruebas inline ya
/// corren en la suite del proyecto y repetirlas duplicaría el informe. `filter`, si está,
/// selecciona las pruebas cuyo nombre de cara al usuario lo **contiene** (subcadena). Imprime el
/// informe y los errores.
pub fn run(suite_paths: &[PathBuf], dep_roots: &loader::DepRoots, filter: Option<&str>) -> i32 {
    run_with(suite_paths, dep_roots, filter, None, None)
}

/// M312 (findings #66): como `run`, con el modo de ejecución. `native = Some(opts)` compila cada
/// suite a UN binario nativo (`main` sintético que despacha por el nombre de la prueba recibido
/// como argumento) y corre cada prueba como un proceso: mismo informe, mismos códigos de salida.
/// Una suite cuyo binario no compila aborta la corrida (el build nativo sale del proceso con el
/// error de rustc; un fallo de front-end sigue contando como «suite que no compila», 65).
/// `project_src` (ray-daw #591): el `src/` del proyecto cuando se corre el proyecto entero; con
/// él se avisa de cada módulo con `@test` que ninguna suite alcanzó.
pub(crate) fn run_with(suite_paths: &[PathBuf], dep_roots: &loader::DepRoots, filter: Option<&str>, native: Option<crate::cli::NativeTestOptions>, project_src: Option<&Path>) -> i32 {
    // M146: una suite no abre ventanas reales por defecto — std/ui corre headless bajo el
    // runner (RAY_UI_BACKEND en el entorno sigue mandando si el usuario lo puso).
    #[cfg(all(feature = "ui", unix, not(target_arch = "wasm32")))]
    ray_runtime::ui::default_headless();
    // M147: la config de std/embed se ancla al proyecto de la PRIMERA suite (todas comparten
    // proyecto: el runner es por-proyecto).
    if let Some(first) = suite_paths.first() {
        crate::cli::configure_embed(&first.to_string_lossy());
    }
    // #114 (ray-sublime): bajo el runner, `process.self_command()` debe decir «toolchain + test»
    // y no caer al defecto de un solo elemento (el ejecutable `ray`), que `std/update` toma por
    // un binario instalado: `install_root()` devolvía `~/.local/bin` y `apply` empezaba a
    // trabajar sobre el directorio de la toolchain. Con esto `current()` es "dev",
    // `install_root()` es `None` y `apply`/`cleanup` no tocan nada, como bajo `ray run`.
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "ray".into());
    crate::runtime::set_self_command(vec![exe, "test".to_string()]);
    // #130: la misma señal para los procesos que la suite lance (y para quien prefiera la variable).
    // SAFETY: antes de que arranque ninguna fibra del programa; el runner es monohilo aquí.
    unsafe { std::env::set_var("RAY_TEST", "1") };
    let mut frontend_failed = false;
    let mut compile_failures = 0;
    let mut suites: Vec<Suite> = Vec::new();
    // M390 (ray-remote #149): los módulos de una DEPENDENCIA (paquetes por clave, `.ray-deps/`)
    // no son del proyecto: sus `@test` son del paquete (corren con `ray test` dentro de él) y
    // antes entraban en la suite de la entrada que los importaba, contados como propios.
    let foreign = foreign_module_dirs(suite_paths.first().map(PathBuf::as_path), dep_roots);
    // rayhotel #501: los archivos que son suite por sí mismos. La primera suite trae también las
    // pruebas de lo que importa (así una app corre las de sus módulos), y si uno de esos módulos
    // es además una suite —lo normal en una biblioteca, donde cada archivo lo es— sus pruebas
    // corrían dos veces. Cada `@test` corre una vez, en la suite de su archivo.
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let other_suites: Vec<PathBuf> = suite_paths.iter().skip(1).map(|p| canon(p)).collect();
    let mut moved = Vec::new();
    for (i, path) in suite_paths.iter().enumerate() {
        match loader::load_with_deps(path, dep_roots) {
            Ok(loaded) => {
                let tests = collect_tests(&loaded, filter, i > 0, &foreign, &other_suites, &mut moved);
                suites.push(Suite { display: display_path(path), path: path.clone(), loaded, tests });
            }
            Err(e) => {
                eprintln!("{}", e.message);
                frontend_failed = true;
                // M298 (findings 1.27.11 #10): un fallo de CARGA (léxico/sintaxis/loader) también
                // es una suite que no compila — antes solo contaban los del checker y el resumen
                // decía "0 suite(s) failed to compile ✗" tras un syntax error.
                compile_failures += 1;
            }
        }
    }

    if let Some(src) = project_src {
        warn_unreached_test_modules(src, suite_paths, &suites);
    }

    // M200 (feedback 17 de ray-remote): TODAS las suites se chequean, tengan o no pruebas. Antes
    // solo se chequeaba la que tenía `@test`, así que un `src/main.ray` sin pruebas propias —la
    // entrada del proyecto, que nadie importa— podía tener un error de tipos y la suite salía
    // verde; el error aparecía en `ray build`, o en un commit. El chequeo es único por suite (un
    // `main` sintético que llama a todas sus pruebas), y sin pruebas es el chequeo del programa.
    let mut compiles: Vec<bool> = Vec::with_capacity(suites.len());
    for suite in &suites {
        match check_suite(suite) {
            Ok(()) => compiles.push(true),
            Err(e) => {
                eprintln!("{}", e);
                frontend_failed = true;
                compile_failures += 1;
                compiles.push(false);
            }
        }
    }

    let total: usize = suites.iter().map(|s| s.tests.len()).sum();
    if total == 0 {
        if frontend_failed {
            println!("result: no test ran — {} suite(s) failed to compile ✗", compile_failures);
            return 65;
        }
        match filter {
            // M205 (feedback 24): el filtro es por NOMBRE de prueba, no de archivo — `ray test store`
            // con un `tests/store_test.ray` sin pruebas llamadas así no encuentra nada, y el mensaje
            // debe decir por qué.
            Some(p) => println!("no tests (@test) containing '{}' (the filter matches test names, not file names)", p),
            None => println!("no tests (@test) in the project"),
        }
        return 0;
    }

    match &native {
        Some(opts) => println!("running {} test(s) — native binaries{}\n", total, if opts.release { " (release)" } else { "" }),
        None => println!("running {} test(s)\n", total),
    }
    // M312: un binario por suite, en un directorio temporal propio (se borra al terminar).
    let native_dir = native.as_ref().map(|_| std::env::temp_dir().join(format!("ray_test_native_{}", std::process::id())));
    // M414 (raystat #207, nota): parar `ray test --native` (Ctrl-C, SIGTERM/CTRL_BREAK a su pid)
    // debe llevarse al binario de prueba en curso, que de otro modo quedaba huérfano colgado.
    // El mismo supervisor que `ray dev`: el handler reenvía el cierre al pid registrado y sale.
    if native.is_some() {
        crate::dev_host::install_cleanup_on_death(&TEST_CHILD);
    }
    let multi_suite = suites.iter().filter(|s| !s.tests.is_empty()).count() > 1;
    let mut failures = 0;
    let mut ran = 0;
    for (idx, (suite, ok)) in suites.iter().zip(&compiles).enumerate() {
        if suite.tests.is_empty() || !ok {
            continue;
        }
        let binary = match (&native, &native_dir) {
            (Some(opts), Some(dir)) => Some(build_suite_binary(suite, idx, dir, opts)),
            _ => None,
        };
        if multi_suite {
            println!("-- {}", suite.display);
        }
        for test in &suite.tests {
            ran += 1;
            let started = Instant::now();
            let outcome = match &binary {
                Some(bin) => run_one_native(bin, test),
                None => run_one(suite, test),
            };
            match outcome {
                Ok(()) => println!("ok    {} ({} ms)", test.display, started.elapsed().as_millis()),
                Err(reason) => {
                    println!("FAIL  {}", test.display);
                    for line in reason {
                        println!("        {}", line);
                    }
                    failures += 1;
                }
            }
        }
        if multi_suite {
            println!();
        }
    }

    if !multi_suite {
        println!();
    }
    if let Some(dir) = &native_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
    // El resumen cuenta lo EJECUTADO: una suite que no compila deja fuera sus pruebas (y el
    // código de salida 65 ya lo delata).
    // M188: un veredicto verde con CERO pruebas ejecutadas engañaba (feedback de ray-remote):
    // "result: 0 test(s), all passed ✓" tras un error de tipos en un módulo. Si algo no compiló,
    // el veredicto lo dice; y sin nada ejecutado no hay tick.
    if frontend_failed && ran == 0 {
        println!("result: no test ran — {} suite(s) failed to compile ✗", compile_failures);
    } else if frontend_failed {
        println!(
            "result: {} test(s) ran, {} failed; {} suite(s) failed to compile ✗",
            ran, failures, compile_failures
        );
    } else if failures == 0 && ran == 0 {
        println!("result: 0 test(s) found");
    } else if failures == 0 {
        println!("result: {} test(s), all passed ✓", ran);
    } else {
        println!("result: {} of {} test(s) failed ✗", failures, ran);
    }
    if frontend_failed {
        65
    } else if failures > 0 {
        1
    } else {
        0
    }
}

/// Recolecta las funciones `@test` del programa fusionado, en orden de declaración, aplicando el
/// filtro por subcadena sobre el nombre de cara al usuario (`math.double_ok`). Con `own_only`,
/// solo las del módulo de entrada de la suite (las importadas llevan nombre namespaceado `::`).
///
/// `moved` lleva las pruebas que la primera suite importa y que corren en la suite de su propio
/// archivo (rayhotel #501): (archivo, nombre pelado, nombre calificado que tenían en la primera).
/// La primera suite la llena y las demás la leen, para que el filtro siga casando con ese nombre
/// calificado (`ray test scan.`, `ray test kit.a.scan.t_scan`) aunque la prueba ya no se muestre así.
/// ray-daw #591: `ray test` corre las `@test` de la entrada y de lo que ella importa. Un módulo de
/// `src/` que nadie importa no se carga, y sus pruebas (también las que fallarían) no corren: el
/// resumen decía «all passed» sin mencionarlo. Se avisa por stderr, sin cambiar el código de salida.
/// Solo se mira el texto (`@test`): el módulo no se carga, puede no compilar.
fn warn_unreached_test_modules(src: &Path, suite_paths: &[PathBuf], suites: &[Suite]) {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let mut reached: std::collections::HashSet<PathBuf> = suite_paths.iter().map(|p| canon(p)).collect();
    for suite in suites {
        reached.extend(suite.loaded.modules.iter().map(|m| canon(&m.path)));
    }
    let mut files = Vec::new();
    ray_files_under(src, &mut files);
    for file in files {
        if reached.contains(&canon(&file)) {
            continue;
        }
        let has_tests = std::fs::read_to_string(&file).is_ok_and(|text| text.lines().any(|l| l.trim_start().starts_with("@test")));
        if has_tests {
            let shown = display_path(&file);
            eprintln!(
                "warning: {shown} has @test functions that did not run: no module reachable from the entry imports it (import it, or run `ray test {shown}`)"
            );
        }
    }
}

fn ray_files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            ray_files_under(&path, out);
        } else if path.extension().is_some_and(|e| e == "ray") {
            out.push(path);
        }
    }
}

fn collect_tests(loaded: &Loaded, filter: Option<&str>, own_only: bool, foreign: &[PathBuf], other_suites: &[PathBuf], moved: &mut Vec<(PathBuf, String, String)>) -> Vec<Test> {
    let program = &loaded.program;
    // El archivo del módulo de una función, por la banda de líneas del programa fusionado
    // (`modules` va ordenado por `start_line`).
    let module_path = |line: usize| loaded.modules.iter().rev().find(|m| m.start_line <= line).map(|m| m.path.as_path());
    let is_foreign = |f: &crate::ast::Function| {
        module_path(f.line).is_some_and(|p| {
            let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
            foreign.iter().any(|d| p.starts_with(d))
        })
    };
    let canon_module = |line: usize| module_path(line).map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()));
    let mut tests = Vec::new();
    for f in program.functions.iter().filter(|f| f.annotations.iter().any(|a| a.name == "test")) {
        let imported = f.name.contains("::");
        if (own_only && imported) || is_foreign(f) {
            continue;
        }
        // El separador interno `::` del loader vuelve al `.` que escribe el usuario.
        let display = f.name.replace("::", ".");
        let file = canon_module(f.line);
        // Una prueba IMPORTADA cuyo archivo es otra suite: ya corre allí (rayhotel #501).
        if imported && file.as_ref().is_some_and(|p| other_suites.contains(p)) {
            let bare = f.name.rsplit("::").next().unwrap_or(&f.name).to_string();
            moved.push((file.unwrap_or_default(), bare, display));
            continue;
        }
        if let Some(p) = filter {
            // El nombre calificado con que esta prueba se mostraba en la primera suite.
            let qualified = || !imported && moved.iter().any(|(path, bare, was)| Some(path) == file.as_ref() && bare == &f.name && was.contains(p));
            if !display.contains(p) && !qualified() {
                continue;
            }
        }
        tests.push(Test { global: f.name.clone(), display, kind: if f.return_type == Type::Bool { Kind::Bool } else { Kind::Unit } });
    }
    tests
}

/// M390 (ray-remote #149): los directorios cuyos módulos NO son del proyecto — cada paquete por
/// clave de `dep_roots` salvo el propio proyecto (la raíz del `ray.toml` de la primera suite, o su
/// carpeta) y toda caché `.ray-deps/`. Canonizados, para compararlos con las rutas del loader.
fn foreign_module_dirs(first: Option<&Path>, dep_roots: &loader::DepRoots) -> Vec<PathBuf> {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    // takeit #180: con una suite RELATIVA (`ray test src/util.ray`) `Manifest::find` no podía subir
    // más allá de `src` (el padre de una ruta relativa es ""), no encontraba el `ray.toml` y el propio
    // proyecto quedaba entre los directorios ajenos: todos sus `@test` se descartaban como de una
    // dependencia. Se canoniza la carpeta antes de buscar (""/"." = el directorio actual).
    let own = first.and_then(|f| f.parent()).map(|dir| {
        let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        let dir = canon(dir);
        crate::manifest::Manifest::find(&dir)
            .and_then(|toml| toml.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| dir.to_path_buf())
    }).map(|d| canon(&d));
    let mut out: Vec<PathBuf> = dep_roots
        .packages
        .iter()
        .map(|(_, d)| canon(d))
        .filter(|d| own.as_ref() != Some(d))
        .collect();
    out.extend(dep_roots.dirs.iter().filter(|d| d.file_name().is_some_and(|n| n == ".ray-deps")).map(|d| canon(d)));
    out
}

/// Chequea la suite completa (un `main` sintético que llama a todas sus pruebas). Un error se
/// devuelve ya renderizado contra su módulo y línea local.
fn check_suite(suite: &Suite) -> Result<(), String> {
    let statements = suite.tests.iter().map(|t| stmt_call(&t.global)).collect();
    let body = Block { statements, tail: Some(Box::new(expr(ExprKind::Int(0, crate::token::Radix::DEC)))), line: 1, col: 1, end_line: 1 };
    // M200: el `main` del usuario NO se descarta en el chequeo — se renombra (`main#entry`, un
    // nombre que el léxico de usuario no puede escribir) para que su cuerpo se chequee como una
    // función más. Antes `swap_main` lo tiraba y un error de tipos dentro de `main` pasaba en
    // verde (feedback 17 de ray-remote).
    let mut program = suite.loaded.program.clone();
    for f in program.functions.iter_mut() {
        if f.name == "main" {
            f.name = "main#entry".into();
        }
    }
    let mut program = swap_main(program, synth_main(body));
    checker::check(&mut program).map_err(|mut e| {
        let (module, source, local, col, len) = suite.loaded.locate(e.line, e.col, e.len);
        e.line = local;
        e.col = col;
        let head = if suite.loaded.multi_module() { format!("[{}] {}", module, e) } else { e.to_string() };
        diagnostic::render(source, local, col, len, &head)
    })
}

/// Ejecuta una sola prueba en aislamiento sobre la VM (el motor de producto — M35; una prueba
/// puede usar concurrencia). Clona el programa fusionado, le pone un `main` que llama solo a esa
/// prueba, lo verifica (el check también **baja** el programa: enums, UFCS, dicts…) y lo corre.
/// `Ok(())` = pasó; `Err(líneas)` = falló, con el motivo y —si la hay— la ubicación.
fn run_one(suite: &Suite, test: &Test) -> Result<(), Vec<String>> {
    let body = test_body(test);
    let mut program = swap_main(suite.loaded.program.clone(), synth_main(body));
    if let Err(e) = checker::check(&mut program) {
        // No debería pasar (el chequeo de la suite ya corrió), pero el check es obligatorio
        // igualmente porque baja el programa antes de ejecutar.
        return Err(vec![format!("compilation error: {}", e)]);
    }
    let outcome = crate::run_on_vm(&program);
    // M129: aísla de verdad — descarta los handles del SO que el test dejó vivos (listeners
    // incluidos: antes sobrevivían y aceptaban conexiones que nadie atendía en el siguiente test).
    crate::builtins::close_all_handles();
    match outcome {
        Ok(Value::Int(0)) => Ok(()),
        Ok(Value::Int(_)) => Err(vec!["the test returned false".into()]),
        Ok(_) => Ok(()),
        Err(mut e) => {
            let trace = std::mem::take(&mut e.trace);
            let mut lines = vec![e.msg.clone()];
            // M101: la ubicación del fallo, reposicionada al primer marco de USUARIO (estilo
            // M79c): un assert fallido apunta al `assert(...)` del usuario, no al `panic` del
            // prelude. Sin marco de usuario ni posición en banda, no se imprime ubicación.
            let (line, col) = first_user_frame(&trace, &suite.loaded).unwrap_or((e.line, e.col));
            if line > 0 {
                let (module, source, local, col, _len) = suite.loaded.locate(line, col, 1);
                if local <= source.lines().count() {
                    lines.push(format!("at {}:{}:{}", module, local, col));
                }
            }
            Err(lines)
        }
    }
}

/// M312: compila la suite a un binario nativo cuyo `main` despacha por el nombre de la prueba
/// (`args()[0]`): `if (args()[0] == "t1") { … } else if (…) { … } else { 66 }`. El cuerpo de cada
/// rama es el mismo `main` sintético que la VM ejecuta por prueba.
fn build_suite_binary(suite: &Suite, idx: usize, dir: &Path, opts: &crate::cli::NativeTestOptions) -> PathBuf {
    let mut chain = int_block(66);
    for test in suite.tests.iter().rev() {
        let selector = expr(ExprKind::Index {
            array: Box::new(call_expr("args")),
            index: Box::new(expr(ExprKind::Int(0, crate::token::Radix::DEC))),
        });
        let cond = expr(ExprKind::Binary {
            op: BinaryOp::Eq,
            left: Box::new(selector),
            right: Box::new(expr(ExprKind::Str(test.global.clone()))),
        });
        let branch = expr(ExprKind::If {
            cond: Box::new(cond),
            then_branch: test_body(test),
            else_branch: Some(Box::new(expr(ExprKind::Block(chain)))),
        });
        chain = Block { statements: vec![], tail: Some(Box::new(branch)), line: 1, col: 1, end_line: 1 };
    }
    let mut program = swap_main(suite.loaded.program.clone(), synth_main(chain));
    if let Err(mut e) = checker::check(&mut program) {
        // No debería pasar (la suite ya se chequeó); se renderiza como `check_suite`.
        let (module, source, local, col, len) = suite.loaded.locate(e.line, e.col, e.len);
        e.line = local;
        e.col = col;
        let head = if suite.loaded.multi_module() { format!("[{}] {}", module, e) } else { e.to_string() };
        eprintln!("{}", diagnostic::render(source, local, col, len, &head));
        std::process::exit(65);
    }
    let _ = std::fs::create_dir_all(dir);
    let stem = suite.path.file_stem().and_then(|s| s.to_str()).unwrap_or("suite");
    let out = dir.join(format!("{stem}_{idx}"));
    let entry = suite.path.to_string_lossy().into_owned();
    // raybus #297: las bandas de la suite, para que un assert fallido diga `módulo:línea:col`.
    crate::transpile::set_position_bands(suite.loaded.modules.iter().map(|m| (m.start_line, m.name.clone())).collect());
    let built = crate::cli::build_native_test_binary(&program, &entry, &out.to_string_lossy(), opts);
    PathBuf::from(built)
}

/// M312: corre UNA prueba del binario de su suite. Contrato del `main` sintético: 0 = pasa, 1 =
/// devolvió `false`, 70 = error de ejecución (`runtime error: …` en stderr, sin posición: el
/// nativo no lleva traza), 66 = nombre desconocido (no debería pasar). stdout pasa tal cual.
fn run_one_native(binary: &Path, test: &Test) -> Result<(), Vec<String>> {
    let output = match spawn_test_binary(binary, test) {
        Ok(o) => o,
        Err(e) => return Err(vec![format!("could not run the test binary '{}': {e}", binary.display())]),
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr_lines = || -> Vec<String> {
        stderr
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| l.strip_prefix("runtime error: ").unwrap_or(l).to_string())
            .collect()
    };
    match output.status.code() {
        Some(0) => Ok(()),
        Some(1) => Err(vec!["the test returned false".into()]),
        Some(70) => {
            let mut lines = stderr_lines();
            if lines.is_empty() {
                lines.push("runtime error".into());
            }
            Err(lines)
        }
        Some(code) => {
            let mut lines = vec![format!("the test binary exited with code {code}")];
            lines.extend(stderr_lines());
            Err(lines)
        }
        None => {
            let mut lines = vec!["the test binary was killed by a signal".to_string()];
            lines.extend(stderr_lines());
            Err(lines)
        }
    }
}

/// M414: pid del binario de prueba en curso (0 = ninguno), que lee el handler de cierre del
/// supervisor (`dev_host::install_cleanup_on_death`) para arrastrarlo al parar `ray test`.
static TEST_CHILD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Lanza el binario de una prueba como hijo SUPERVISADO (grupo de consola propio y Job Object en
/// Windows; pid registrado en `TEST_CHILD` mientras corre) y recoge su stderr y su estado — lo
/// que antes hacía `Command::output`, pero sin dejarlo huérfano si paran a `ray test` entre medias.
fn spawn_test_binary(binary: &Path, test: &Test) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    use std::sync::atomic::Ordering;
    let mut cmd = std::process::Command::new(binary);
    cmd.arg(&test.global)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::piped());
    crate::dev_host::prepare(&mut cmd);
    let mut child = cmd.spawn()?;
    crate::dev_host::adopt(&child);
    TEST_CHILD.store(child.id() as i32, Ordering::SeqCst);
    let mut stderr = Vec::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_end(&mut stderr);
    }
    let status = child.wait();
    TEST_CHILD.store(0, Ordering::SeqCst);
    Ok(std::process::Output { status: status?, stdout: Vec::new(), stderr })
}

/// El cuerpo del `main` sintético de una prueba (compartido por la VM y el nativo).
fn test_body(test: &Test) -> Block {
    let call = call_expr(&test.global);
    match test.kind {
        // bool: `fn main() -> int { if (t()) { 0 } else { 1 } }`.
        Kind::Bool => Block {
            statements: vec![],
            tail: Some(Box::new(expr(ExprKind::If {
                cond: Box::new(call),
                then_branch: int_block(0),
                else_branch: Some(Box::new(expr(ExprKind::Block(int_block(1))))),
            }))),
            line: 1,
            col: 1,
            end_line: 1,
        },
        // unit: `fn main() -> int { t(); 0 }` — un panic/aserción aborta con error.
        Kind::Unit => Block {
            statements: vec![stmt_call(&test.global)],
            tail: Some(Box::new(expr(ExprKind::Int(0, crate::token::Radix::DEC)))),
            line: 1,
            col: 1,
            end_line: 1,
        },
    }
}

/// El primer marco de la traza que es código de usuario: en banda (no el prelude, el único fuente
/// inyectado sin banda propia) y fuera de la std embebida (`std`/`std/…`). Posición **global**.
fn first_user_frame(trace: &[TraceFrame], loaded: &Loaded) -> Option<(usize, usize)> {
    trace.iter().find_map(|f| {
        let (module, source, local, _col, _len) = loaded.locate(f.line, f.col, 1);
        let in_band = local <= source.lines().count();
        let is_std = module == "std" || module.starts_with("std/");
        if in_band && !is_std { Some((f.line, f.col)) } else { None }
    })
}

/// Sustituye el `main` del programa por el sintético.
fn swap_main(mut program: Program, main_fn: Function) -> Program {
    program.functions.retain(|f| f.name != "main");
    program.functions.push(main_fn);
    program
}

/// Envuelve un cuerpo en un `fn main() -> int` sintético. Se construye como **AST** (no como
/// fuente): el nombre global de una prueba de módulo (`math::t`) contiene `::`, ilegal en el
/// léxico de usuario, así que no puede pasar por el lexer.
fn synth_main(body: Block) -> Function {
    Function {
        annotations: vec![],
        is_pub: false,
        name: "main".into(),
        type_params: vec![],
        bounds: vec![],
        bound_args: vec![],
        params: vec![],
        return_type: Type::Int,
        body,
        line: 1,
        col: 1,
    }
}

/// La ruta de una suite de cara al usuario: relativa al directorio actual si vive bajo él.
fn display_path(path: &Path) -> String {
    let relative = std::env::current_dir().ok().and_then(|cwd| path.strip_prefix(cwd).ok());
    relative.unwrap_or(path).display().to_string()
}

fn expr(kind: ExprKind) -> Expr {
    Expr { kind, line: 1, col: 1 }
}

/// `nombre()` como expresión.
fn call_expr(name: &str) -> Expr {
    expr(ExprKind::Call { callee: Box::new(expr(ExprKind::Ident(name.to_string()))), args: vec![] })
}

/// `nombre();` como sentencia.
fn stmt_call(name: &str) -> Stmt {
    Stmt { kind: StmtKind::Expr(call_expr(name)), line: 1, col: 1 }
}

/// Un bloque cuyo valor es el literal entero `v`.
fn int_block(v: i64) -> Block {
    Block { statements: vec![], tail: Some(Box::new(expr(ExprKind::Int(v, crate::token::Radix::DEC)))), line: 1, col: 1, end_line: 1 }
}
