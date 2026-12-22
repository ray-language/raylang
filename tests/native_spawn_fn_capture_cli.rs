//! ray-sublime #584: una clausura local (`let f = fn(…) { … };`) capturada por la de `spawn`, o
//! pasada a un parámetro que cruza fibras, se RECONSTRUYE dentro de la fibra desde su definición
//! (un `Rc<dyn Fn>` no cruza de hilo); lo que captura cruza por copia, como en la VM.
use std::path::PathBuf;
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("raylang_test_spawn_fn_capture_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ray(dir: &PathBuf, args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(args).current_dir(dir).output().unwrap();
    (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned(), out.status.code().unwrap_or(-1))
}

fn rustc_available() -> bool {
    let found = Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
    assert!(found || std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
    found
}

/// Un caso por función: capturas de heap, de celda, clausuras encadenadas, ámbitos y sombreado,
/// un `spawn` dentro de otra clausura y de otro `spawn`, y la clausura guardada que se pasa a un
/// parámetro que cruza fibras.
const CASES: &str = r#"fn repro_show(ch: Channel<string>) -> unit {
    let later = fn(text: string) -> unit { send(ch, text); };
    let _f = spawn(fn() -> unit { later("from the fiber"); });
}

fn case_repro() -> int {
    let ch: Channel<string> = Channel.new();
    repro_show(ch);
    print(recv(ch).unwrap_or("nothing"));
    0
}

// La clausura captura heap (arreglo, string, struct): cruza por copia, como en la VM.
struct heap_Cfg { name: string, weights: [int] }

fn case_heap() -> int {
    let cfg = heap_Cfg { name: "w", weights: [1, 2, 3] };
    let prefix = "sum of ";
    let xs = [10, 20, 30];
    let total = fn(extra: int) -> string {
        var s = extra;
        for x in xs { s = s + x; }
        for w in cfg.weights { s = s + w; }
        prefix + cfg.name + " = " + to_string(s)
    };
    let t = spawn(fn() -> string { total(4) });
    print(join(t));
    // fuera sigue sirviendo, y la mutación dentro de la fibra no se ve fuera
    let grow = fn() -> int { xs.push(99); xs.len() };
    let t2 = spawn(fn() -> int { grow() });
    print(join(t2));
    print(xs.len());
    print(total(0));
    0
}

// La clausura captura un `var` (celda): la fibra ve el valor del momento del spawn, aislado.
fn case_cell() -> int {
    var n = 5;
    let bump = fn() -> int { n = n + 1; n };
    print(bump());
    let t = spawn(fn() -> int { bump() + bump() });
    print(join(t));
    print(n);
    print(bump());
    0
}

// Una clausura que usa otra clausura local, y dos spawn que usan la misma.
fn case_chain() -> int {
    let ch: Channel<string> = Channel.new();
    let tag = fn(s: string) -> string { "[" + s + "]" };
    let emit = fn(s: string) -> unit { send(ch, tag(s)); };
    let a = spawn(fn() -> unit { emit("a"); });
    join(a);
    let b = spawn(fn() -> unit { emit("b"); emit("c"); });
    join(b);
    emit("main");
    var out: [string] = [];
    var i = 0;
    while (i < 4) { out.push(recv(ch).unwrap_or("?")); i = i + 1; }
    print(join(out, ""));
    0
}

// spawn dentro de bucle y de bloque; la clausura definida en un bloque interior; scope.
fn case_nested() -> int {
    let ch: Channel<int> = Channel.new();
    var i = 0;
    while (i < 3) {
        let k = i * 10;
        let report = fn(v: int) -> unit { send(ch, k + v); };
        let t = spawn(fn() -> unit { report(1); report(2); });
        join(t);
        i = i + 1;
    }
    var sum = 0;
    var j = 0;
    while (j < 6) { sum = sum + recv(ch).unwrap_or(0); j = j + 1; }
    print(sum);
    let double = fn(x: int) -> int { x * 2 };
    let total = scope(fn() -> int {
        let a = spawn(fn() -> int { double(4) });
        let b = spawn(fn() -> int { double(5) });
        join(a) + join(b)
    });
    print(total);
    0
}

// La propia clausura se redefine: la fibra usa la segunda.
fn case_shadow_fn() -> int {
    let f = fn() -> int { 1 };
    let f = fn() -> int { 2 };
    let t = spawn(fn() -> int { f() });
    print(join(t));
    {
        let f = fn() -> int { 3 };
        let t2 = spawn(fn() -> int { f() });
        print(join(t2));
    }
    let t3 = spawn(fn() -> int { f() });
    print(join(t3));
    0
}

// La captura se sombrea en un bloque interior: fuera del bloque la clausura sigue cruzando.
fn case_block_shadow() -> int {
    let unit_name = "kg";
    let fmt = fn(v: int) -> string { to_string(v) + unit_name };
    if (true) {
        let unit_name = "lb";
        print(fmt(1) + " " + unit_name);
    }
    let t = spawn(fn() -> string { fmt(2) });
    print(join(t));
    0
}

// Un `var` que la clausura solo LEE y que se reasigna fuera después de definirla.
fn case_var_read() -> int {
    var x = 1;
    var names = ["a"];
    let f = fn() -> string { to_string(x) + "/" + to_string(names.len()) };
    x = 5;
    names.push("b");
    let t = spawn(fn() -> string { f() });
    x = 9;
    print(join(t));
    print(f());
    0
}

// El spawn vive dentro de OTRA clausura (boxed) y usa una clausura local de fuera.
fn case_in_closure() -> int {
    let ch: Channel<string> = Channel.new();
    let who = "worker";
    var count = 0;
    let note = fn(s: string) -> unit { count = count + 1; send(ch, who + ":" + s + ":" + to_string(count)); };
    let launch = fn(s: string) -> unit {
        let t = spawn(fn() -> unit { note(s); });
        join(t);
    };
    launch("one");
    launch("two");
    note("direct");
    print(recv(ch).unwrap_or("?"));
    print(recv(ch).unwrap_or("?"));
    print(recv(ch).unwrap_or("?"));
    print(who + " " + to_string(count));
    0
}

fn case_spawn_in_spawn() -> int {
    let base = [1, 2, 3];
    let total = fn(k: int) -> int { var s = k; for b in base { s = s + b; } s };
    let t = spawn(fn() -> int {
        let inner = spawn(fn() -> int { total(100) });
        join(inner) + total(1000)
    });
    print(join(t));
    0
}

// Lo que ya funcionaba: un parámetro de tipo función que cruza a un spawn.
fn param_fn_run(f: fn(int) -> int) -> int {
    let t = spawn(fn() -> int { f(20) });
    join(t)
}
fn case_param_fn() -> int {
    let inc = fn(x: int) -> int { x + 1 };
    print(param_fn_run(inc));
    print(param_fn_run(fn(x: int) -> int { x * 3 }));
    0
}

// Una clausura guardada (con capturas, y un parámetro que se llama como una local) pasada a un
// parámetro que cruza fibras.
fn stored_to_marked_run(f: fn(int) -> int, n: int) -> int {
    let a = spawn(fn() -> int { f(n) });
    let b = spawn(fn() -> int { f(n + 1) });
    join(a) + join(b)
}
fn case_stored_to_marked() -> int {
    let table = [10, 20, 30, 40];
    let n = 2;
    let pick = fn(n: int) -> int { table[n % table.len()] };
    print(stored_to_marked_run(pick, n));
    print(stored_to_marked_run(pick, 0));
    print(pick(3));
    0
}

// La clausura no se llama: se PASA como valor a otra función dentro de la fibra.
fn passed_apply(f: fn(int) -> int, v: int) -> int { f(v) }
fn case_passed() -> int {
    let k = 7;
    let mul = fn(x: int) -> int { x * k };
    let t = spawn(fn() -> int { passed_apply(mul, 6) + [1, 2, 3].map(mul).len() });
    print(join(t));
    0
}

// Muchas fibras con la misma clausura; resultados por Task.
fn case_many() -> int {
    let salt = "s";
    let work = fn(i: int) -> int { (salt + to_string(i)).len() + i };
    var tasks: [Task<int>] = [];
    var i = 0;
    while (i < 200) {
        let k = i;
        tasks.push(spawn(fn() -> int { work(k) }));
        i = i + 1;
    }
    var sum = 0;
    for t in tasks { sum = sum + join(t); }
    print(sum);
    0
}

fn main() -> int {
    print("-- repro");
    let _repro = case_repro();
    print("-- heap");
    let _heap = case_heap();
    print("-- cell");
    let _cell = case_cell();
    print("-- chain");
    let _chain = case_chain();
    print("-- nested");
    let _nested = case_nested();
    print("-- shadow_fn");
    let _shadow_fn = case_shadow_fn();
    print("-- block_shadow");
    let _block_shadow = case_block_shadow();
    print("-- var_read");
    let _var_read = case_var_read();
    print("-- in_closure");
    let _in_closure = case_in_closure();
    print("-- spawn_in_spawn");
    let _spawn_in_spawn = case_spawn_in_spawn();
    print("-- param_fn");
    let _param_fn = case_param_fn();
    print("-- stored_to_marked");
    let _stored_to_marked = case_stored_to_marked();
    print("-- passed");
    let _passed = case_passed();
    print("-- many");
    let _many = case_many();
    0
}
"#;

const EXPECTED: &str = "-- repro\n\
from the fiber\n\
-- heap\n\
sum of w = 70\n\
4\n\
3\n\
sum of w = 66\n\
-- cell\n\
6\n\
15\n\
6\n\
7\n\
-- chain\n\
[a][b][c][main]\n\
-- nested\n\
69\n\
18\n\
-- shadow_fn\n\
2\n\
3\n\
2\n\
-- block_shadow\n\
1kg lb\n\
2kg\n\
-- var_read\n\
5/2\n\
9/2\n\
-- in_closure\n\
worker:one:1\n\
worker:two:1\n\
worker:direct:1\n\
worker 1\n\
-- spawn_in_spawn\n\
1112\n\
-- param_fn\n\
21\n\
60\n\
-- stored_to_marked\n\
70\n\
30\n\
40\n\
-- passed\n\
45\n\
-- many\n\
20590\n\
";

/// La captura se sombrea en el MISMO ámbito después de definir la clausura: dentro de la fibra el
/// nombre ya sería otra variable, así que no se reconstruye (se dice, no se compila mal).
const SHADOWED: &str = r#"// La variable que la clausura captura se sombrea DESPUÉS de definirla: la fibra debe usar la original.
fn main() -> int {
    let base = 100;
    let label = "first";
    let add = fn(x: int) -> string { label + ":" + to_string(base + x) };
    let label = "second";
    let t = spawn(fn() -> string { add(1) + " " + label });
    print(join(t));
    0
}
"#;

#[test]
fn a_local_closure_captured_by_spawn_runs_the_same_natively_as_on_the_vm() {
    let d = tmp("cases");
    std::fs::write(d.join("cases.ray"), CASES).unwrap();
    // La referencia es la VM (el intérprete es el oráculo secuencial: no hace concurrencia).
    let (out, err, code) = ray(&d, &["--vm", "cases.ray"]);
    assert_eq!((code, out.as_str()), (0, EXPECTED), "{err}");
    if !rustc_available() {
        return;
    }
    // Con fibras (el default) y con un hilo por tarea.
    for (name, without) in [("fibers", None), ("threads", Some("mimalloc,ahash,fibers"))] {
        let mut args = vec!["build", "--native", "--no-stubs", "-o", name];
        if let Some(w) = without {
            args.extend(["--without", w]);
        }
        args.push("cases.ray");
        let (out, err, code) = ray(&d, &args);
        assert_eq!(code, 0, "{name}: {out}{err}");
        let run = Command::new(d.join(name)).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&run.stdout), EXPECTED, "{name}: {}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(run.status.code(), Some(0), "{name}");
    }
}

#[test]
fn a_capture_shadowed_after_the_closure_is_reported_not_miscompiled() {
    let d = tmp("shadowed");
    std::fs::write(d.join("prog.ray"), SHADOWED).unwrap();
    let (out, err, code) = ray(&d, &["--vm", "prog.ray"]);
    assert_eq!((code, out.as_str()), (0, "first:101 second\n"), "{err}");
    let (out, err, code) = ray(&d, &["check", "--native", "--no-stubs", "prog.ray"]);
    assert_eq!(code, 65, "{out}{err}");
    assert!(err.contains("'add': a function value captured by 'spawn' cannot cross threads in the native backend yet"), "{err}");
}
