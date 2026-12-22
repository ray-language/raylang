//! `std/collections/heap` (rayvec #607): un montículo binario con comparador, igual en la VM, el
//! intérprete y el binario nativo.
use std::path::PathBuf;
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("raylang_test_heap_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Corre `src` en la VM, el intérprete y (si hay `rustc`) el nativo sin stubs; las tres salidas
/// deben ser `expected`.
fn same_on_all_engines(dir: &PathBuf, src: &str, expected: &str) {
    std::fs::write(dir.join("prog.ray"), src).unwrap();
    for args in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(args).current_dir(dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = dir.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "--no-stubs", "-o", bin.to_str().unwrap()])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(st.status.success(), "build --native --no-stubs: {}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "nativo ≡ VM");
    }
}

/// La superficie entera: mínimos, máximos con `from_array`, un struct ordenado por un campo, las
/// llamadas estilo método, el montículo vacío y un top-k acotado con `replace_top`.
#[test]
fn the_heap_surface_is_the_same_on_all_three_engines() {
    let src = r#"import std/collections/heap;

struct Job { at: int, name: string }

fn main() -> int {
    let h: heap.Heap<int> = heap.new(fn(a: int, b: int) -> bool { a < b });
    for x in [5, 3, 9, 1, 7, 3] { heap.push(h, x); }
    print(heap.len(h));
    print(heap.peek(h));
    print(heap.replace_top(h, 4));
    print(heap.pop(h));
    print(heap.into_sorted(h));
    print(heap.is_empty(h));
    print(heap.pop(h));
    print(heap.peek(h));
    print(heap.replace_top(h, 8));
    print(h.peek());

    let source = [4, 8, 1, 9, 2, 7];
    let big = heap.from_array(source, fn(a: int, b: int) -> bool { a > b });
    print(big.into_sorted());
    print(source);
    let none: [int] = [];
    print(heap.from_array(none, fn(a: int, b: int) -> bool { a < b }).len());

    let jobs: heap.Heap<Job> = heap.new(fn(a: Job, b: Job) -> bool { a.at < b.at });
    jobs.push(Job { at: 30, name: "c" });
    jobs.push(Job { at: 10, name: "a" });
    jobs.push(Job { at: 20, name: "b" });
    var order = "";
    while (!jobs.is_empty()) {
        match (jobs.pop()) {
            Option.Some(j) => order = order + j.name,
            Option.None => { },
        }
    }
    print(order);
    jobs.push(Job { at: 1, name: "z" });
    heap.clear(jobs);
    print(jobs.len());

    let top: heap.Heap<int> = heap.new(fn(a: int, b: int) -> bool { a < b });
    for x in [12, 5, 40, 7, 33, 21, 2] {
        if (top.len() < 3) {
            top.push(x);
        } else if (x > top.peek().unwrap_or(x)) {
            let _ = top.replace_top(x);
        }
    }
    print(top.into_sorted());
    0
}
"#;
    let expected = "6\nOption.Some(1)\nOption.Some(1)\nOption.Some(3)\n[3, 4, 5, 7, 9]\ntrue\nOption.None\nOption.None\nOption.None\nOption.Some(8)\n[9, 8, 7, 4, 2, 1]\n[4, 8, 1, 9, 2, 7]\n0\nabc\n0\n[21, 33, 40]\n";
    same_on_all_engines(&tmp("surface"), src, expected);
}

/// Contra `sort`: 2 000 enteros de un generador fijo, con repetidos, salen del montículo en el
/// mismo orden que del arreglo ordenado, tanto con `push` como con `from_array`; y mezclando
/// `push`, `pop` y `replace_top`, lo que sale es siempre el mínimo de lo que hay dentro.
#[test]
fn the_heap_agrees_with_sort_on_pseudo_random_input() {
    let src = r#"import std/collections/heap;

fn less(a: int, b: int) -> bool { a < b }

fn main() -> int {
    var seed = 12345;
    var xs: [int] = [];
    var i = 0;
    while (i < 2000) {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        xs.push(seed % 500);
        i = i + 1;
    }
    let sorted = xs.sort();

    let pushed: heap.Heap<int> = heap.new(less);
    for x in xs { pushed.push(x); }
    print(pushed.into_sorted() == sorted);
    print(heap.from_array(xs, less).into_sorted() == sorted);

    // Mezcla: un arreglo plano hace de modelo.
    let h: heap.Heap<int> = heap.new(less);
    var model: [int] = [];
    var ok = true;
    var step = 0;
    while (step < 3000) {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        let op = (seed / 65536) % 4;
        let v = seed % 1000;
        if (op < 2) {
            h.push(v);
            model.push(v);
        } else {
            model = model.sort();
            let expected = if (model.len() > 0) { Option.Some(model[0]) } else { Option.None };
            let got = if (op == 2) { h.pop() } else { h.replace_top(v) };
            if (got != expected) { ok = false; }
            var rest: [int] = [];
            var k = 1;
            while (k < model.len()) {
                rest.push(model[k]);
                k = k + 1;
            }
            if (op == 3) { rest.push(v); }
            model = rest;
        }
        if (h.len() != model.len()) { ok = false; }
        step = step + 1;
    }
    print(ok);
    print(h.into_sorted() == model.sort());
    0
}
"#;
    same_on_all_engines(&tmp("vs_sort"), src, "true\ntrue\ntrue\ntrue\n");
}
