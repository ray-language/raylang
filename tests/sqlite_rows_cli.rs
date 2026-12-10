//! ray-sublime #581 — `sqlite.query_rows`: las filas de una consulta CON los nombres de sus columnas
//! (primitivo `__sqlite_query_columns`). Mismo stdout exacto en la VM, el intérprete y el binario
//! nativo: alias y expresiones sin alias, NULL frente a cadena vacía, consulta sin filas (los
//! nombres llegan igual), sentencia sin columnas, `PRAGMA` y un error de SQL como valor.

use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_raylang");

const MAIN: &str = r#"import db/sqlite;
from db/rows import Rows;

fn show(label: string, r: Result<Rows, string>) {
    match (r) {
        Result.Ok(rows) => {
            print("${label}: [${rows.columns.join(", ")}] ${rows.rows.len()} row(s)");
            for row in rows.rows {
                var cells: [string] = [];
                for cell in row {
                    cells.push(match (cell) {
                        Option.Some(text) => "'" + text + "'",
                        Option.None => "NULL",
                    });
                }
                print("  " + cells.join(" | "));
            }
        },
        Result.Err(e) => print("${label}: error: ${e}"),
    }
}

fn main() -> int {
    let c = sqlite.connect(":memory:").unwrap();
    let none: [string] = [];
    let _ = sqlite.exec(c, "CREATE TABLE people (id INTEGER, name TEXT, note TEXT)", none);
    let _ = sqlite.exec(c, "INSERT INTO people VALUES (1, 'ada', ''), (2, 'grace', NULL)", none);
    show("plain", sqlite.query_rows(c, "SELECT id, name, note FROM people ORDER BY id", none));
    show("alias", sqlite.query_rows(c, "SELECT name AS who, id + 1, count(*) OVER () AS total FROM people WHERE id = ?1", ["2"]));
    show("empty", sqlite.query_rows(c, "SELECT id, name FROM people WHERE id > 99", none));
    show("no columns", sqlite.query_rows(c, "INSERT INTO people VALUES (3, 'edsger', 'x')", none));
    show("pragma", sqlite.query_rows(c, "PRAGMA table_info(people)", none));
    show("timeout", sqlite.query_rows(c, "PRAGMA busy_timeout", none));
    show("bad sql", sqlite.query_rows(c, "SELECT nope FROM people", none));
    // `query_opt` da las mismas filas, sin los nombres.
    let same = sqlite.query_opt(c, "SELECT id FROM people ORDER BY id", none).unwrap();
    let rows = sqlite.query_rows(c, "SELECT id FROM people ORDER BY id", none).unwrap();
    print("same rows: ${same.len() == rows.rows.len()}");
    sqlite.disconnect(c);
    0
}
"#;

const EXPECTED: &str = "plain: [id, name, note] 2 row(s)
  '1' | 'ada' | ''
  '2' | 'grace' | NULL
alias: [who, id + 1, total] 1 row(s)
  'grace' | '3' | '1'
empty: [id, name] 0 row(s)
no columns: [] 0 row(s)
pragma: [cid, name, type, notnull, dflt_value, pk] 3 row(s)
  '0' | 'id' | 'INTEGER' | '0' | NULL | '0'
  '1' | 'name' | 'TEXT' | '0' | NULL | '0'
  '2' | 'note' | 'TEXT' | '0' | NULL | '0'
timeout: [timeout] 1 row(s)
  '5000'
bad sql: error: no such column: nope in SELECT nope FROM people at offset 7
same rows: true
";

fn project(tag: &str) -> PathBuf {
    let db = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = std::env::temp_dir().join(format!("ray_sqlite_rows_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n", db.display()),
    )
    .unwrap();
    std::fs::write(app.join("src/main.ray"), MAIN).unwrap();
    app
}

fn stdout_of(out: std::process::Output) -> String {
    assert!(out.status.success(), "stdout: {}\nstderr: {}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn query_rows_gives_the_column_names_on_the_vm_and_the_interpreter() {
    let app = project("vm");
    assert_eq!(stdout_of(Command::new(BIN).arg("run").current_dir(&app).output().unwrap()), EXPECTED, "VM");
    assert_eq!(stdout_of(Command::new(BIN).args(["run", "--interp"]).current_dir(&app).output().unwrap()), EXPECTED, "intérprete");
    let _ = std::fs::remove_dir_all(app);
}

#[test]
fn query_rows_gives_the_same_in_a_native_binary() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        assert!(std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
        eprintln!("saltando query_rows_gives_the_same_in_a_native_binary: rustc no disponible");
        return;
    }
    let app = project("native");
    let bin = std::env::temp_dir().join(format!("ray_sqlite_rows_bin_{}{}", std::process::id(), std::env::consts::EXE_SUFFIX));
    let build = Command::new(BIN).args(["build", "--native", "-o", bin.to_str().unwrap()]).current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build --native: {}", String::from_utf8_lossy(&build.stderr));
    assert_eq!(stdout_of(Command::new(&bin).output().unwrap()), EXPECTED, "nativo");
    let _ = std::fs::remove_file(bin);
    let _ = std::fs::remove_dir_all(app);
}

/// Una base ajena puede traer un nombre de columna que no es UTF-8 válido. `query_rows` lo devuelve
/// como error (rusqlite aborta al leerlo y antes se llevaba el programa por delante) y la conexión
/// sigue sirviendo; `query_opt`, que no lee nombres, funciona igual que siempre.
#[test]
fn a_column_name_that_is_not_utf8_is_an_error_and_not_an_abort() {
    let app = project("badname");
    let db = app.join("bad.db");
    // Se crea con un nombre ASCII y se parchea el octeto en el archivo: el esquema guarda el SQL
    // tal cual, y de ahí salen los nombres.
    let make = "import db/sqlite;\n\nfn main() -> int {\n    let c = sqlite.connect(args()[0]).unwrap();\n    let none: [string] = [];\n    let _ = sqlite.exec(c, \"CREATE TABLE t (aZQZ INT, b TEXT)\", none);\n    let _ = sqlite.exec(c, \"INSERT INTO t VALUES (1, 'x')\", none);\n    sqlite.disconnect(c);\n    0\n}\n";
    std::fs::write(app.join("src/main.ray"), make).unwrap();
    stdout_of(Command::new(BIN).args(["run", "src/main.ray", db.to_str().unwrap()]).current_dir(&app).output().unwrap());
    let mut bytes = std::fs::read(&db).unwrap();
    let at = bytes.windows(4).position(|w| w == b"aZQZ").expect("el nombre está en el esquema");
    bytes[at + 1] = 0xff;
    std::fs::write(&db, bytes).unwrap();

    // Con un `spawn` en el programa la VM corre en modo multinúcleo, donde un pánico en un hilo del
    // scheduler termina el proceso: el que captura el runtime no debe contar.
    let read = "import db/sqlite;\n\nfn main() -> int {\n    let t = spawn(fn() -> int { 1 });\n    let _ = t.join();\n    let c = sqlite.connect(args()[0]).unwrap();\n    let none: [string] = [];\n    print(sqlite.query_opt(c, \"SELECT * FROM t\", none).is_ok());\n    print(sqlite.query_rows(c, \"SELECT * FROM t\", none));\n    print(sqlite.query_rows(c, \"SELECT b AS fine FROM t\", none).unwrap().columns);\n    sqlite.disconnect(c);\n    0\n}\n";
    std::fs::write(app.join("src/main.ray"), read).unwrap();
    let out = stdout_of(Command::new(BIN).args(["run", "src/main.ray", db.to_str().unwrap()]).current_dir(&app).output().unwrap());
    assert_eq!(out, "true\nResult.Err(a column name is not valid UTF-8)\n[fine]\n");
    let _ = std::fs::remove_dir_all(app);
}
