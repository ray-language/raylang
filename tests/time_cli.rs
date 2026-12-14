//! Pruebas de fechas/horas UTC (`examples/web/time.ray`, M20.5). Cómputo puro determinista
//! (timestamps fijos) → se corre `examples/web/time_demo.ray` por ambos motores y se compara con los
//! vectores de referencia (`datetime.utcfromtimestamp` de Python). `now_utc` se prueba por propiedad
//! (coherencia con `now()`), no por valor.

use std::process::Command;

const EXPECTED: &[&str] = &[
    "1970-01-01T00:00:00Z",
    "Thu, 01 Jan 1970 00:00:00 GMT",
    "1994-11-06T08:49:37Z",
    "Sun, 06 Nov 1994 08:49:37 GMT",
    "2024-06-30T11:49:37Z",
    "Sun, 30 Jun 2024 11:49:37 GMT",
    "Fri, 01 Mar 2024 00:00:00 GMT", // 2024 bisiesto
    "true",                          // round-trip epoch
    "true",                          // parse_iso8601 → epoch
    // M57.1: parse endurecido (offsets normalizados a UTC, fracción en ms, errores reales)
    "1994-11-06T08:49:37Z",          // +02:00 normalizado
    "1994-11-06T08:49:37Z",          // -03:00 normalizado
    "123",                           // fracción .123456 → 123 ms (truncada)
    "true",                          // mes 13 = Err
    "true",                          // 2023-02-29 = Err (no bisiesto)
    "true",                          // campo no numérico = Err (antes: 0 en silencio)
    "true",                          // sin offset = Err
    "true",                          // texto sobrante = Err
    "Thu, 29 Feb 2024 00:00:00 GMT", // 29-feb bisiesto sí parsea
    // M298 (findings 1.27.11 #23): formas básicas y fecha sola
    "1994-11-06T00:00:00Z",          // date_stamp `YYYYMMDD`
    "1994-11-06T08:49:37Z",          // `YYYYMMDDTHHMMSS+HHMM` normalizado
    "1994-11-06T00:00:00Z",          // `YYYY-MM-DD` = medianoche UTC
    "true",                          // básica incompleta = Err
    "true",                          // now_utc coherente con now()
    "1h2m3s",
    "45s",
    "500ms",
    // Constructores de duración (azúcar UFCS → ms)
    "500",
    "30000",
    "300000",
    "7200000",
    "86400000",
    "1h2m3s",
];

fn run(flags: &[&str]) -> Vec<String> {
    let demo = format!("{}/examples/web/time_demo.ray", env!("CARGO_MANIFEST_DIR"));
    let out = Command::new(env!("CARGO_BIN_EXE_raylang"))
        .args(flags)
        .arg(&demo)
        .output()
        .expect("ejecuta time_demo.ray");
    assert!(
        out.status.success(),
        "time_demo falló: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.to_string())
        .collect()
}

#[test]
fn utc_dates_interpreter() {
    assert_eq!(run(&[]), EXPECTED);
}

#[test]
fn utc_dates_vm() {
    assert_eq!(run(&["--vm"]), EXPECTED);
}

/// ray-minutauro #587: un instante anterior a 1970 daba campos negativos (`to_local(0)` en
/// UTC−3 decía «hora −3 del 1 de enero»): la división truncaba hacia cero en vez de hacia −∞.
const BEFORE_EPOCH: &str = r#"
import std/time;

fn show(ms: int) {
    let d = time.from_epoch_millis(ms);
    print(time.to_rfc1123(d) + " | " + to_string(time.to_epoch_millis(d) == ms - (ms % 1000 + 1000) % 1000));
}

fn main() {
    show(0 - 10800000);
    show(0 - 1);
    show(0 - 86400000);
    show(0 - 86400001);
    show(0 - 2208988800000);
    let z = time.from_epoch_millis(0 - 62162121600000);
    print("${z.year}-${z.month}-${z.day} ${z.hour}:${z.minute}:${z.second} w${z.weekday}");
    let l = time.to_local(0);
    print("${l.year}-${l.month}-${l.day} ${l.hour}:${l.minute}");
}
"#;

#[test]
fn instants_before_1970_are_dates_before_1970() {
    let dir = std::env::temp_dir().join(format!("ray_time_before_epoch_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("before.ray");
    std::fs::write(&file, BEFORE_EPOCH).unwrap();
    for flag in ["--vm", "--interp"] {
        let out = Command::new(env!("CARGO_BIN_EXE_raylang")).arg(flag).arg(&file).env("TZ", "America/Santiago").output().unwrap();
        assert!(out.status.success(), "{flag}: {}", String::from_utf8_lossy(&out.stderr));
        let got: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(|l| l.to_string()).collect();
        assert_eq!(got[0], "Wed, 31 Dec 1969 21:00:00 GMT | true", "{flag}");
        assert_eq!(got[1], "Wed, 31 Dec 1969 23:59:59 GMT | true", "{flag}");
        assert_eq!(got[2], "Wed, 31 Dec 1969 00:00:00 GMT | true", "{flag}");
        assert_eq!(got[3], "Tue, 30 Dec 1969 23:59:59 GMT | true", "{flag}");
        assert_eq!(got[4], "Mon, 01 Jan 1900 00:00:00 GMT | true", "{flag}");
        // El 29 de febrero del año 0 (bisiesto en el calendario proléptico): la era también va
        // hacia −∞.
        assert_eq!(got[5], "0-2-29 0:0:0 w2", "{flag}");
        // La zona se lee de TZ solo en Unix; en UTC−3 el epoch son las 21:00 del día anterior.
        if cfg!(unix) {
            assert_eq!(got[6], "1969-12-31 21:0", "{flag}");
        }
    }
}

/// ray-minutauro #588: `r.0.1` sobre una tupla anidada era un error de sintaxis (el lexer leía
/// `0.1` como un flotante). Vive aquí por compartir el arnés de dos motores.
#[test]
fn nested_tuple_index_chains() {
    let dir = std::env::temp_dir().join(format!("ray_tuple_chain_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("chain.ray");
    std::fs::write(
        &file,
        "fn main() {\n    let r = ((\"a\", \"b\"), 1);\n    print(r.0.1);\n    let t = ((1, (2, 3)), 4);\n    print(t.0.1.0 + t.0.1.1 + t.1);\n    print(\"${t.0.1.1} ${r.0.0}\");\n    print(0.5 + 1.25e1);\n    for i in 0..2 { print(i); }\n}\n",
    )
    .unwrap();
    for flag in ["--vm", "--interp"] {
        let out = Command::new(env!("CARGO_BIN_EXE_raylang")).arg(flag).arg(&file).output().unwrap();
        assert!(out.status.success(), "{flag}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "b\n9\n3 a\n13\n0\n1\n", "{flag}");
    }
}
