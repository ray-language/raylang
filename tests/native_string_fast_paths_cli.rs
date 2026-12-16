//! PERFORMANCE §34: dos caminos rápidos del binario nativo que no pueden cambiar el texto que
//! produce un programa. (1) Una interpolación o concatenación con algún `int` se arma tramo a
//! tramo, sin `core::fmt`: los enteros pasan por `__ray_push_int`. (2) `index_of` sobre un texto
//! corto barre por bytes en vez de montar el buscador de `str::find`. Se compara la salida del
//! nativo con la de la VM en los bordes: signos, cero, cambios de número de dígitos, los
//! extremos de `i64`, operandos de otros tipos mezclados, comillas y llaves en el texto, y
//! búsquedas con texto y aguja fuera de ASCII, vacías, más largas que el texto o en un texto
//! que supera el umbral del barrido simple.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_raylang");

const PROGRAM: &str = r#"
struct P { x: int, y: int }

fn show(label: string, n: int) {
    print("${label}=${n};");
}

fn main() -> int {
    // Enteros en interpolación: cada cambio de número de dígitos y los extremos.
    let values = [0, 1, 9, 10, 11, 99, 100, 101, 999, 1000, 12345, 99999, 100000, 1234567,
                  9223372036854775807, 0 - 1, 0 - 9, 0 - 10, 0 - 99, 0 - 100, 0 - 12345,
                  0 - 9223372036854775807 - 1];
    for v in values {
        show("v", v);
        print(`[${v}] <${v + 0}> {${v}}`);
        print("n: " + to_string(v) + " / " + v.to_string());
    }

    // Mezcla de tipos en la misma cadena: string, float, bool, char, uint y struct mostrado.
    let name = "ñandú";
    let ratio = 2.5;
    let ok = true;
    let c = 'é';
    let small: u8 = 200;
    let i = 42;
    print("${name} ${i} ${ratio} ${ok} ${c} ${small} ${i}${i}");
    print(`"quoted" \\ back {brace} ${i} tab\tend\n-- ${i}`);
    let p = P { x: 3, y: 0 - 4 };
    print("p=(${p.x}, ${p.y}) sum=${p.x + p.y}");
    print("solo texto y strings: " + name + " " + name);

    // index_of / last_index_of: texto corto, ASCII y no ASCII.
    let ascii = "user42 GET /api/7 200 13ms";
    print(to_string(index_of(ascii, " GET ").unwrap_or(0 - 1)));
    print(to_string(index_of(ascii, "ms").unwrap_or(0 - 1)));
    print(to_string(index_of(ascii, "user42 GET /api/7 200 13ms").unwrap_or(0 - 1)));
    print(to_string(index_of(ascii, "user42 GET /api/7 200 13ms!").unwrap_or(0 - 1)));
    print(to_string(index_of(ascii, "zz").unwrap_or(0 - 1)));
    print(to_string(index_of(ascii, "").unwrap_or(0 - 1)));
    print(to_string(index_of("", "ab").unwrap_or(0 - 1)));
    print(to_string(index_of("", "").unwrap_or(0 - 1)));
    print(to_string(index_of("aaab", "aab").unwrap_or(0 - 1)));
    print(to_string(index_of("abababc", "abc").unwrap_or(0 - 1)));

    let accents = "añó ñandú — niño ñu";
    print(to_string(index_of(accents, "ñandú").unwrap_or(0 - 1)));
    print(to_string(index_of(accents, "niño").unwrap_or(0 - 1)));
    print(to_string(index_of(accents, "ño ñ").unwrap_or(0 - 1)));
    print(to_string(index_of(accents, "—").unwrap_or(0 - 1)));
    print(to_string(index_of(accents, "ñx").unwrap_or(0 - 1)));
    print(to_string(index_of(accents, "ú —").unwrap_or(0 - 1)));
    print(to_string(last_index_of(accents, "ñ").unwrap_or(0 - 1)));
    print(to_string(last_index_of(accents, "ño").unwrap_or(0 - 1)));

    // Un texto que supera el umbral del barrido simple: mismo resultado por el camino general.
    var long = "";
    for k in 0..40 {
        long = long + "relleno-ñ-${k} ";
    }
    long = long + "AGUJA final";
    print(to_string(long.len()));
    print(to_string(index_of(long, "AGUJA").unwrap_or(0 - 1)));
    print(to_string(index_of(long, "ñ-39").unwrap_or(0 - 1)));
    print(to_string(index_of(long, "no está").unwrap_or(0 - 1)));

    // El resultado de index_of como límite de substring, que es el uso real.
    let line = `{"id":${i},"name":"user${i}","score":${i % 100}}`;
    let start = index_of(line, "\"name\":\"").unwrap_or(0) + 8;
    let len = index_of(line.substring(start, line.len()), "\"").unwrap_or(0);
    print(line.substring(start, start + len));
    0
}
"#;

/// PERFORMANCE §35: (3) un local de tipo string que solo se presta a un helper (`index_of`,
/// `last_index_of`, `substring`, `len`) no se clona — también cuando un operando POSTERIOR lo
/// reasigna, que es el caso en que hay que seguir clonando; y (4) el `sort_by` del prelude corre
/// en el nativo como el mismo merge escrito en Rust: mismas comparaciones en el mismo orden,
/// así que da lo mismo que la VM incluso con un comparador que no es un orden estricto.
const PROGRAM_SORT: &str = r#"
struct Row { id: int, score: int, name: string }

fn ints(xs: [int]) -> string {
    var out = "";
    for x in xs {
        out = out + "${x} ";
    }
    out
}

fn floats(xs: [float]) -> string {
    var out = "";
    for x in xs {
        out = out + "${x} ";
    }
    out
}

fn show(rows: [Row]) -> string {
    var out = "";
    for r in rows {
        out = out + "${r.id}:${r.score}:${r.name} ";
    }
    out
}

fn main() -> int {
    // Préstamos: el texto se reasigna DENTRO de un operando posterior de la misma llamada.
    var s = "alpha,beta,gamma";
    let needle = ",";
    print(to_string(index_of(s, needle).unwrap_or(0 - 1)));
    print(to_string(index_of(s, { s = "x,y"; needle }).unwrap_or(0 - 1)));
    print(s);
    var t = "0123456789";
    print(t.substring(2, { t = "abcdefghij"; 5 }));
    print(t);
    var u = "uno dos tres";
    print(to_string(last_index_of(u, { u = "a b"; " " }).unwrap_or(0 - 1)));
    print(to_string(u.len()) + " " + to_string(index_of(u, " ").unwrap_or(0 - 1)));
    let fixed = "clave=valor=fin";
    print(fixed.substring(index_of(fixed, "=").unwrap_or(0) + 1, last_index_of(fixed, "=").unwrap_or(0)));

    // Orden: estable, por campo entero y por campo string, con empates.
    var rows: [Row] = [];
    var seed = 7;
    for i in 0..40 {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        rows.push(Row { id: i, score: seed % 6, name: "n${seed % 4}" });
    }
    print(show(rows.sort_by(fn(a: Row, b: Row) -> bool { a.score < b.score })));
    print(show(rows.sort_by(fn(a: Row, b: Row) -> bool { a.name < b.name })));
    print(show(rows.sort_by(fn(a: Row, b: Row) -> bool { a.score > b.score || (a.score == b.score && a.id > b.id) })));
    // Comparadores que NO son un orden estricto: el resultado depende del orden exacto de las
    // comparaciones, y tiene que ser el de la VM.
    print(show(rows.sort_by(fn(a: Row, b: Row) -> bool { a.score <= b.score })));
    print(show(rows.sort_by(fn(a: Row, b: Row) -> bool { true })));
    print(show(rows.sort_by(fn(a: Row, b: Row) -> bool { (a.id + b.score) % 3 == 0 })));
    // El número de comparaciones también coincide.
    var calls = 0;
    let counted = rows.sort_by(fn(a: Row, b: Row) -> bool { calls = calls + 1; a.score < b.score });
    print("${calls} ${counted.len()}");
    // Bordes: vacío, un elemento, potencias de dos y no, y por clave.
    let empty: [int] = [];
    print(to_string(empty.sort_by(fn(a: int, b: int) -> bool { a < b }).len()));
    print(ints([5].sort_by(fn(a: int, b: int) -> bool { a < b })));
    print(ints([3, 1, 2].sort_by(fn(a: int, b: int) -> bool { a < b })));
    print(ints([9, 8, 7, 6, 5, 4, 3, 2].sort_by(fn(a: int, b: int) -> bool { a < b })));
    print(floats([2.5, 0.0 - 1.0, 9.0, 2.5, 0.5].sort_by(fn(a: float, b: float) -> bool { a < b })));
    print(["pera", "uva", "kiwi", "higo"].sort_by_key(fn(w: string) -> int { w.len() }).join(","));
    // El arreglo original no cambia.
    print("${rows[0].id} ${rows[39].id}");
    0
}
"#;

fn has_rustc() -> bool {
    Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn native_interpolation_and_index_of_match_the_vm() {
    if !has_rustc() {
        eprintln!("saltando: rustc no disponible");
        return;
    }
    let base = std::env::temp_dir().join(format!("ray_native_strfast_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let src = base.join("strfast.ray");
    std::fs::write(&src, PROGRAM).unwrap();
    let bin = base.join(format!("strfast_native{}", std::env::consts::EXE_SUFFIX));
    let out = Command::new(BIN).args(["build", "--native", src.to_str().unwrap(), "-o", bin.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "compila el nativo: {}", String::from_utf8_lossy(&out.stderr));

    let vm = Command::new(BIN).args(["run", src.to_str().unwrap()]).output().expect("corre la VM");
    let native = Command::new(&bin).output().expect("corre el nativo");
    assert!(vm.status.success(), "la VM termina bien: {}", String::from_utf8_lossy(&vm.stderr));
    assert!(native.status.success(), "el nativo termina bien: {}", String::from_utf8_lossy(&native.stderr));
    let (vm_out, native_out) = (String::from_utf8_lossy(&vm.stdout), String::from_utf8_lossy(&native.stdout));
    assert_eq!(vm_out, native_out, "la salida del nativo coincide con la de la VM");
    // Y no es una coincidencia vacía: los extremos de i64 y un índice fuera de ASCII están ahí.
    assert!(vm_out.contains("v=-9223372036854775808;"), "{vm_out}");
    assert!(vm_out.contains("[9223372036854775807] <9223372036854775807> {9223372036854775807}"), "{vm_out}");
    assert!(vm_out.contains("user42"), "{vm_out}");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn native_borrowed_operands_and_sort_by_match_the_vm() {
    if !has_rustc() {
        eprintln!("saltando: rustc no disponible");
        return;
    }
    let base = std::env::temp_dir().join(format!("ray_native_sortfast_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let src = base.join("sortfast.ray");
    std::fs::write(&src, PROGRAM_SORT).unwrap();
    let bin = base.join(format!("sortfast_native{}", std::env::consts::EXE_SUFFIX));
    let out = Command::new(BIN).args(["build", "--native", src.to_str().unwrap(), "-o", bin.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "compila el nativo: {}", String::from_utf8_lossy(&out.stderr));

    let vm = Command::new(BIN).args(["run", src.to_str().unwrap()]).output().expect("corre la VM");
    let native = Command::new(&bin).output().expect("corre el nativo");
    assert!(vm.status.success(), "la VM termina bien: {}", String::from_utf8_lossy(&vm.stderr));
    assert!(native.status.success(), "el nativo termina bien: {}", String::from_utf8_lossy(&native.stderr));
    let (vm_out, native_out) = (String::from_utf8_lossy(&vm.stdout), String::from_utf8_lossy(&native.stdout));
    assert_eq!(vm_out, native_out, "la salida del nativo coincide con la de la VM");
    // El operando posterior reasignó el texto y la búsqueda vio el valor ANTERIOR, como en la VM.
    assert!(vm_out.starts_with("5\n5\nx,y\n234\nabcdefghij\n7\n3 1\nvalor\n"), "{vm_out}");
    let _ = std::fs::remove_dir_all(&base);
}

/// PERFORMANCE §38: (5) `for c in s.chars()` itera los caracteres del string sin materializar el
/// `[char]`: tiene que ver el string TAL COMO ESTABA al entrar aunque el cuerpo lo reasigne, y
/// portarse igual con texto fuera de ASCII, vacío, y con `break`/`continue`; y (6) `xs.len()` y
/// `xs.pop()` sobre un arreglo local no clonan su `Rc`.
const PROGRAM_CHARS: &str = r#"
fn count(s: string) -> string {
    var digits = 0;
    var spaces = 0;
    var other = 0;
    for c in s.chars() {
        if (c >= '0' && c <= '9') {
            digits = digits + 1;
        } else if (c == ' ') {
            spaces = spaces + 1;
        } else {
            other = other + 1;
        }
    }
    "${digits} ${spaces} ${other}"
}

fn main() -> int {
    print(count("GET /api/v1/users/12345?limit=50 HTTP/1.1"));
    print(count("año 2026: niño — ñu 7"));
    print(count(""));

    // El cuerpo reasigna el string: el bucle sigue sobre el de la entrada.
    var s = "abcdef";
    var seen = "";
    for c in s.chars() {
        s = "zz";
        seen = seen + to_string(c);
    }
    print(seen + " " + s);

    // break, continue y un bucle anidado sobre otro string.
    var out = "";
    for c in "héllo wörld".chars() {
        if (c == ' ') {
            continue;
        }
        if (c == 'r') {
            break;
        }
        for d in "xy".chars() {
            out = out + to_string(c) + to_string(d) + ".";
        }
    }
    print(out);

    // El arreglo de caracteres guardado en una variable sigue siendo un arreglo normal.
    let cs = "qué".chars();
    cs.push('!');
    var joined = "";
    for c in cs {
        joined = joined + to_string(c);
    }
    print("${joined} ${cs.len()}");

    // len y pop sobre un arreglo local, también vaciándolo del todo.
    var stack: [int] = [1, 2, 3];
    var log = "";
    while (stack.len() > 0) {
        let top = stack.pop().unwrap_or(0 - 1);
        log = log + "${top}/${stack.len()} ";
        if (top == 2) {
            stack.push(9);
            stack.push(8);
        }
    }
    print(log + "${stack.pop().unwrap_or(0 - 1)} ${stack.len()}");
    0
}
"#;

#[test]
fn native_char_loops_and_array_receivers_match_the_vm() {
    if !has_rustc() {
        eprintln!("saltando: rustc no disponible");
        return;
    }
    let base = std::env::temp_dir().join(format!("ray_native_charsfast_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let src = base.join("charsfast.ray");
    std::fs::write(&src, PROGRAM_CHARS).unwrap();
    let bin = base.join(format!("charsfast_native{}", std::env::consts::EXE_SUFFIX));
    let out = Command::new(BIN).args(["build", "--native", src.to_str().unwrap(), "-o", bin.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "compila el nativo: {}", String::from_utf8_lossy(&out.stderr));

    let vm = Command::new(BIN).args(["run", src.to_str().unwrap()]).output().expect("corre la VM");
    let native = Command::new(&bin).output().expect("corre el nativo");
    assert!(vm.status.success(), "la VM termina bien: {}", String::from_utf8_lossy(&vm.stderr));
    assert!(native.status.success(), "el nativo termina bien: {}", String::from_utf8_lossy(&native.stderr));
    let (vm_out, native_out) = (String::from_utf8_lossy(&vm.stdout), String::from_utf8_lossy(&native.stdout));
    assert_eq!(vm_out, native_out, "la salida del nativo coincide con la de la VM");
    // El bucle siguió sobre el string de la entrada aunque el cuerpo lo reasignó.
    assert!(vm_out.contains("abcdef zz\n"), "{vm_out}");
    let _ = std::fs::remove_dir_all(&base);
}

