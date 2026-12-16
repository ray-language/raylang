//! PERFORMANCE §37: en el binario nativo, un `for p in xs` sobre un arreglo de structs cuyo cuerpo
//! solo toca los campos de `p` (y escalares) presta el arreglo para todo el bucle y cada struct
//! una vez para todo el cuerpo, en vez de clonar el `Rc` del elemento y pedir un préstamo por
//! cada lectura o escritura de campo. La salida tiene que ser la de la VM en los cuerpos que lo
//! usan —también con el mismo struct repetido en el arreglo, con `break`/`continue`, con campos
//! string y con un error en mitad del cuerpo que `try_call` recupera— y en los que NO pueden
//! usarlo y siguen por el camino de siempre: los que llaman a una función que muta el elemento
//! por otro nombre, los que tocan el arreglo o lo hacen crecer, los que leen otro struct que puede
//! ser el mismo, y los anidados.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_raylang");

const PROGRAM: &str = r#"
struct P { x: float, y: float, vx: float, vy: float, hits: int, tag: string }

struct Cell { n: int, next: Option<Cell> }

fn mk(i: int) -> P {
    let f = i as float;
    P { x: f, y: f * 0.5, vx: 1.0 + f * 0.25, vy: 0.5 - f * 0.125, hits: 0, tag: "p${i}" }
}

fn bump(p: P) {
    p.hits = p.hits + 100;
}

fn total(ps: [P]) -> string {
    var sx = 0.0;
    var sy = 0.0;
    var h = 0;
    var tags = "";
    for p in ps {
        sx = sx + p.x;
        sy = sy + p.y;
        h = h + p.hits;
        tags = tags + p.tag + ",";
    }
    "${sx as int} ${sy as int} ${h} ${tags}"
}

fn main() -> int {
    var ps: [P] = [];
    for i in 0..12 {
        ps.push(mk(i));
    }

    // 1. Lecturas y escrituras de campos, con condicionales: el caso que usa la guarda.
    for step in 0..5 {
        for p in ps {
            p.x = p.x + p.vx * 0.5;
            p.y = p.y + p.vy * 0.5;
            if (p.x > 8.0) {
                p.vx = 0.0 - p.vx;
                p.hits = p.hits + 1;
            } else if (p.y < 0.0) {
                p.vy = 0.0 - p.vy;
            }
        }
    }
    print(total(ps));
    // Solo lecturas: el struct se toma compartido.
    var acc = 0.0;
    var most = 0;
    for p in ps {
        acc = acc + p.x * p.y;
        if (p.hits > most) {
            most = p.hits;
        }
    }
    print("${acc as int} ${most}");

    // 2. break y continue dentro del cuerpo, y un campo string reescrito.
    var seen = 0;
    for p in ps {
        if (p.hits == 0) {
            continue;
        }
        p.tag = p.tag + "!";
        seen = seen + 1;
        if (seen == 4) {
            break;
        }
    }
    print(total(ps));

    // 3. El MISMO struct varias veces en el arreglo: cada vuelta lo vuelve a prestar.
    let shared = mk(100);
    let dup = [shared, ps[0], shared, shared];
    for p in dup {
        p.hits = p.hits + 7;
        p.x = p.x + 1.0;
    }
    print("${shared.hits} ${shared.x as int} ${ps[0].hits}");

    // 4. Cuerpos que NO pueden usar la guarda: una llamada que muta el elemento por otro nombre,
    //    leer otro struct que puede ser el mismo, tocar el arreglo, y un bucle anidado.
    for p in ps {
        bump(p);
        p.hits = p.hits + 1;
    }
    let first = ps[0];
    for p in ps {
        p.x = p.x + first.x;
    }
    var n = 0;
    for p in ps {
        p.hits = p.hits + ps.len() + ps[n].hits % 2;
        n = n + 1;
    }
    for p in ps {
        for q in ps {
            p.y = p.y + q.vy * 0.01;
        }
    }
    var grow: [P] = [mk(1), mk(2)];
    for p in grow {
        p.hits = p.hits + grow.len();
        if (grow.len() < 5) {
            grow.push(mk(9));
        }
    }
    print(total(ps));
    print(total(grow));

    // 5. Un error en mitad del cuerpo: `try_call` lo recupera y el struct sigue utilizable.
    let risky = [mk(1), mk(2), mk(3)];
    var zero = 0;
    let r = try_call(fn() {
        for p in risky {
            p.hits = p.hits + 10 / zero;
        }
    });
    print(match (r) { Result.Ok(_) => "ok", Result.Err(e) => e });
    for p in risky {
        p.hits = p.hits + 1;
    }
    print(total(risky));

    // 6. El campo escrito es otro struct, y la lectura de un campo opcional.
    let a = Cell { n: 1, next: Option.None };
    let b = Cell { n: 2, next: Option.None };
    let cells = [a, b];
    for c in cells {
        c.n = c.n * 10;
        c.next = Option.Some(a);
    }
    print("${a.n} ${b.n} ${match (b.next) { Option.Some(k) => k.n, Option.None => 0 - 1 }}");
    0
}
"#;

fn has_rustc() -> bool {
    Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn native_struct_loops_match_the_vm() {
    if !has_rustc() {
        eprintln!("saltando: rustc no disponible");
        return;
    }
    let base = std::env::temp_dir().join(format!("ray_native_structloop_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let src = base.join("structloop.ray");
    std::fs::write(&src, PROGRAM).unwrap();
    let bin = base.join(format!("structloop_native{}", std::env::consts::EXE_SUFFIX));
    let out = Command::new(BIN).args(["build", "--native", src.to_str().unwrap(), "-o", bin.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "compila el nativo: {}", String::from_utf8_lossy(&out.stderr));

    // La guarda se usa donde se espera: en los cuerpos del caso 1, y no en los del caso 4.
    let rust = Command::new(BIN).args(["--emit-rust", src.to_str().unwrap()]).output().expect("emite el Rust");
    let rust = String::from_utf8_lossy(&rust.stdout);
    assert!(rust.contains("let mut __rt_sg = __rt_ab[__rt_i].borrow_mut();"), "el cuerpo que escribe campos toma el struct una vez");
    assert!(rust.contains("let __rt_sg = __rt_ab[__rt_i].borrow();"), "el cuerpo que solo lee lo toma compartido");
    assert!(rust.contains("bump("), "el programa de prueba conserva la llamada que muta por otro nombre");

    let vm = Command::new(BIN).args(["run", src.to_str().unwrap()]).output().expect("corre la VM");
    let native = Command::new(&bin).output().expect("corre el nativo");
    assert!(vm.status.success(), "la VM termina bien: {}", String::from_utf8_lossy(&vm.stderr));
    assert!(native.status.success(), "el nativo termina bien: {}", String::from_utf8_lossy(&native.stderr));
    let (vm_out, native_out) = (String::from_utf8_lossy(&vm.stdout), String::from_utf8_lossy(&native.stdout));
    assert_eq!(vm_out, native_out, "la salida del nativo coincide con la de la VM");
    assert!(vm_out.contains("integer division by zero"), "el error del caso 5 llega como valor: {vm_out}");
    let _ = std::fs::remove_dir_all(&base);
}
