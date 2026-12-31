//! Pruebas de la librería JSON en raylang (M15.4a). JSON es determinista, pero la librería es
//! multi-archivo (se importa `json.ray`), así que en vez del oráculo in-process se prueba por
//! subproceso: se copia `examples/web/json.ray` a un directorio temporal junto a un driver que la
//! importa, y se ejecuta en ambos motores comprobando la salida exacta (golden).

use std::io::Write;
use std::process::Command;

/// Copia `examples/web/json.ray` a un temporal único por `name`, escribe `driver` como `main.ray` a su
/// lado (para que `from json import …` resuelva), ejecuta en el motor dado y devuelve `(stdout, código)`.
fn run_with_lib(name: &str, driver: &str, vm: bool) -> (String, i32) {
    let mut dir = std::env::temp_dir();
    dir.push(format!("ray_json_{name}_{}", if vm { "vm" } else { "interp" }));
    std::fs::create_dir_all(&dir).expect("crea dir");

    let lib_src = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/web/json.ray");
    std::fs::copy(lib_src, dir.join("json.ray")).expect("copia json.ray");

    let driver_path = dir.join("main.ray");
    std::fs::File::create(&driver_path).expect("crea driver").write_all(driver.as_bytes()).expect("escribe");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_raylang"));
    if vm {
        cmd.arg("--vm");
    }
    let out = cmd.arg(&driver_path).output().expect("lanza raylang");
    (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.code().unwrap_or(-1))
}

/// Comprueba que `driver` produce `esperado` (stdout, trim) en ambos motores.
fn check(name: &str, driver: &str, expected: &str) {
    for vm in [false, true] {
        let (out, code) = run_with_lib(name, driver, vm);
        assert_eq!(out.trim(), expected, "driver '{name}' (vm={vm})");
        assert_eq!(code, 0, "output 0 (vm={vm})");
    }
}

#[test]
fn round_trip_canonical_with_sorted_keys() {
    let driver = r#"
from json import parse, stringify;
fn main() -> int {
    let s = "{\"b\": 2, \"a\": [1, 2, 3], \"c\": {\"x\": true, \"w\": null}}";
    match (parse(s)) {
        Result.Ok(j) => { print(stringify(j)); 0 },
        Result.Err(e) => { eprint(e); 1 },
    }
}
"#;
    // Claves ordenadas en cada nivel: a, b, c y dentro de c: w, x.
    check("roundtrip", driver, r#"{"a":[1,2,3],"b":2,"c":{"w":null,"x":true}}"#);
}

#[test]
fn numbers_and_escapes() {
    let driver = r#"
from json import parse, stringify;
fn main() -> int {
    let s = "{\"neg\": -3.5, \"exp\": 1e3, \"text\": \"a\\tb\\n\"}";
    match (parse(s)) {
        Result.Ok(j) => { print(stringify(j)); 0 },
        Result.Err(e) => { eprint(e); 1 },
    }
}
"#;
    // -3.5 se mantiene; 1e3 -> 1000; el tab/newline se re-escapan en la salida.
    check("numeros", driver, r#"{"exp":1000,"neg":-3.5,"text":"a\tb\n"}"#);
}

#[test]
fn unicode_escapes() {
    // Diferido JSON-1: \uXXXX — BMP de 1 y 2 octetos UTF-8, par surrogate (astral), y los
    // errores como valores: surrogate suelto, par incompleto, dígito no hex.
    let driver = r#"
from json import parse, stringify, Json;
fn reports(s: string) {
    match (parse(s)) {
        Result.Ok(j) => { print(stringify(j)); },
        Result.Err(e) => { print("err: " + e); },
    }
}
fn main() -> int {
    reports("\"caf\\u00e9\"");
    reports("\"\\u0041\\u2764\"");
    reports("\"\\ud83d\\ude00\"");
    reports("\"\\udc00\"");
    reports("\"\\ud83dx\"");
    reports("\"\\u12g4\"");
    0
}
"#;
    let expected = "\"café\"\n\"A❤\"\n\"😀\"\nerr: JSON, line 1 column 8: lone surrogate in \\u escape\nerr: JSON, line 1 column 8: incomplete surrogate pair in \\u\nerr: JSON, line 1 column 6: non-hex digit in \\u escape";
    check("unicode", driver, expected);
}

#[test]
fn control_escapes_rfc8259() {
    // M59.1 — conformidad con la RFC 8259 §7: (1) \b y \f son escapes LEGALES y el parse los
    // acepta (antes: "secuencia de escape no soportada"); (2) quote los re-emite cortos; (3) un
    // control < 0x20 sin escape corto sale como \u00XX (antes: crudo → JSON inválido).
    let driver = r#"
from json import parse, stringify;
fn reports(s: string) {
    match (parse(s)) {
        Result.Ok(j) => { print(stringify(j)); },
        Result.Err(e) => { print("err: " + e); },
    }
}
fn main() -> int {
    reports("\"a\\bb\\fc\"");
    reports("\"\\u0008\\u000c\"");
    reports("\"\\u0001\\u001f\"");
    0
}
"#;
    // Los / se canonicalizan a \b/\f; los controles sin escape corto, a \u00XX.
    let expected = "\"a\\bb\\fc\"\n\"\\b\\f\"\n\"\\u0001\\u001f\"";
    check("control", driver, expected);
}

/// ray-sublime #635: un texto largo (≥ 256 caracteres) se escapa por tramos enteros en vez de
/// carácter a carácter. Tiene que dar exactamente los mismos bytes: aquí, un texto con TODOS los
/// controles, comillas, barras y no-ASCII, corto y largo, cuyo escape largo es el del corto más
/// el relleno; y el largo vuelve a leerse igual.
#[test]
fn long_strings_escape_like_short_ones() {
    let driver = r#"
from json import parse, stringify, Json;
fn main() -> int {
    var every = "";
    var code = 0;
    while (code < 32) {
        match (char_from_code(code)) {
            Option.Some(c) => { every = every + to_string(c); },
            Option.None => { },
        }
        code = code + 1;
    }
    let tricky = every + "\"quoted\" back\\slash \\n ñ é 😀 \u{7f}";
    let short = stringify(Json.JStr(tricky));
    let pad = "p".repeat(300);
    let long = stringify(Json.JStr(tricky + pad));
    print(short);
    print(long == short.substring(0, short.len() - 1) + pad + "\"");
    match (parse(long)) {
        Result.Ok(Json.JStr(back)) => { print(back == tricky + pad); },
        _ => { print("parse failed"); },
    }
    // Sin nada que escapar: solo las comillas.
    print(stringify(Json.JStr(pad)) == "\"" + pad + "\"");
    0
}
"#;
    let expected = concat!(
        r#""\u0000\u0001\u0002\u0003\u0004\u0005\u0006\u0007\b\t\n\u000b\f\r\u000e\u000f"#,
        r#"\u0010\u0011\u0012\u0013\u0014\u0015\u0016\u0017\u0018\u0019\u001a\u001b\u001c\u001d\u001e\u001f"#,
        r#"\"quoted\" back\\slash \\n ñ é 😀 "#,
        "\u{7f}\"\ntrue\ntrue\ntrue"
    );
    check("long_escape", driver, expected);
}

#[test]
fn vacios_y_nesting() {
    let driver = r#"
from json import parse, stringify;
fn main() -> int {
    let s = "[{}, [], {\"k\": []}]";
    match (parse(s)) {
        Result.Ok(j) => { print(stringify(j)); 0 },
        Result.Err(e) => { eprint(e); 1 },
    }
}
"#;
    check("vacios", driver, r#"[{},[],{"k":[]}]"#);
}

#[test]
fn errors_as_values() {
    let driver = r#"
from json import parse, stringify;
fn reports(s: string) {
    match (parse(s)) {
        Result.Ok(j) => print("ok: " + stringify(j)),
        Result.Err(e) => print("err: " + e),
    }
}
fn main() -> int {
    reports("{\"a\": 1} basura");      // texto sobrante
    reports("[1, 2");                   // arreglo sin cerrar
    reports("\"sin cierre");            // string sin cerrar
    0
}
"#;
    let expected = "err: JSON, line 1 column 10: trailing text after the JSON\nerr: JSON, line 1 column 6: unterminated array\nerr: JSON, line 1 column 2: unterminated string";
    check("errors", driver, expected);
}

/// M291 (IDEAS §96 #4): la profundidad se acota como VALOR. 200 niveles pasan; 201 es `Err`, en
/// los dos motores, sin desbordar la pila (antes: error de ejecución fatal en la VM, stack
/// overflow del proceso en nativo).
#[test]
fn nesting_too_deep_is_an_error_value() {
    let driver = r#"
from json import parse, max_depth;
fn nested(n: int) -> string {
    var s = "";
    var i = 0;
    while (i < n) { s = s + "["; i = i + 1; }
    i = 0;
    while (i < n) { s = s + "]"; i = i + 1; }
    s
}
fn reports(n: int) {
    match (parse(nested(n))) {
        Result.Ok(j) => print("ok " + to_string(n)),
        Result.Err(e) => print("err " + to_string(n) + ": " + e),
    }
}
fn main() -> int {
    reports(max_depth());
    reports(max_depth() + 1);
    reports(100000);
    match (parse("{\"a\": [{\"b\": [[1]]}]}")) {
        Result.Ok(j) => print("mixed ok"),
        Result.Err(e) => print("mixed err: " + e),
    }
    0
}
"#;
    let expected = "ok 200\nerr 201: JSON, line 1 column 201: nesting too deep (possible DoS): more than 200 levels\nerr 100000: JSON, line 1 column 201: nesting too deep (possible DoS): more than 200 levels\nmixed ok";
    check("depth", driver, expected);
}

// ── Helpers de acceso + pretty-print (M90.3) ─────────────────────────────────────────

#[test]
fn access_helpers() {
    let driver = r#"
from json import parse, get_string, get_int, get_float, get_bool, get_array, member, at, as_int, as_string, is_null;

fn shows(o: Option<string>) -> string {
    match (o) {
        Option.Some(s) => s,
        Option.None => "None",
    }
}

fn main() -> int {
    let s = "{\"name\": \"ada\", \"edad\": 36, \"pi\": 3.5, \"viva\": false, \"nums\": [10, 20], \"nada\": null}";
    match (parse(s)) {
        Result.Err(e) => { eprint(e); 1 },
        Result.Ok(j) => {
            print(shows(j.get_string("name")));           // ada
            print(shows(j.get_string("edad")));             // None (no es string)
            match (j.get_int("edad")) {
                Option.Some(n) => print(to_string(n)),        // 36
                Option.None => print("None"),
            };
            match (j.get_int("pi")) {
                Option.Some(n) => print(to_string(n)),
                Option.None => print("None"),                 // None (3.5 no es integral)
            };
            match (j.get_float("pi")) {
                Option.Some(f) => print(to_string(f)),        // 3.5
                Option.None => print("None"),
            };
            match (j.get_bool("viva")) {
                Option.Some(b) => print(to_string(b)),        // false
                Option.None => print("None"),
            };
            // member + at + as_int componen para navegar anidado.
            match (member(j, "nums")) {
                Option.Some(arr) => {
                    match (at(arr, 1)) {
                        Option.Some(v) => {
                            match (as_int(v)) {
                                Option.Some(n) => print(to_string(n)),   // 20
                                Option.None => print("None"),
                            }
                        },
                        Option.None => print("None"),
                    }
                },
                Option.None => print("None"),
            };
            match (member(j, "nada")) {
                Option.Some(v) => print(to_string(is_null(v))),          // true
                Option.None => print("None"),
            };
            print(shows(j.get_string("no_existe")));        // None
            match (at(j, 0)) {
                Option.Some(_) => print("algo"),
                Option.None => print("None"),                 // None (un objeto no se indexa)
            };
            0
        },
    }
}
"#;
    check("helpers", driver, "ada\nNone\n36\nNone\n3.5\nfalse\n20\ntrue\nNone\nNone");
}

#[test]
fn pretty_print_with_indentation() {
    let driver = r#"
from json import parse, stringify_pretty;
fn main() -> int {
    let s = "{\"b\": [1, 2], \"a\": \"x\", \"empty\": {}, \"list_empty\": []}";
    match (parse(s)) {
        Result.Ok(j) => { print(stringify_pretty(j, 2)); 0 },
        Result.Err(e) => { eprint(e); 1 },
    }
}
"#;
    let expected = "{\n  \"a\": \"x\",\n  \"b\": [\n    1,\n    2\n  ],\n  \"empty\": {},\n  \"list_empty\": []\n}";
    check("pretty", driver, expected);
}
