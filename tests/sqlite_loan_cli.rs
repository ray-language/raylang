//! ray-sublime #582 — una consulta de `db/sqlite` ya no corre con el registro de handles tomado:
//! la conexión sale del registro mientras dura y vuelve al acabar. Antes una consulta larga
//! paraba a todo el que tocara cualquier handle, y dos consultas en conexiones DISTINTAS iban
//! una detrás de otra.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_ray");

const PROGRAM: &str = r#"import db/sqlite;
import std/time;

fn slow(c: sqlite.Conn, rows: int) -> string {
    let sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < ${rows}) SELECT count(*) FROM c";
    match (sqlite.query(c, sql, [])) {
        Result.Ok(r) => "ok ${r[0][0]}",
        Result.Err(e) => "err ${e}",
    }
}

fn main() -> int {
    // 1. Dos conexiones: la consulta corta no espera a la larga.
    let a = sqlite.connect(":memory:").unwrap();
    let b = sqlite.connect(":memory:").unwrap();
    let started: Channel<bool> = Channel.new();
    let t0 = time.monotonic();
    let long = spawn(fn() -> int {
        send(started, true);
        let _ = slow(a, 6000000);
        time.monotonic() - t0
    });
    let _ = recv(started);
    time.sleep(30);
    let quick = spawn(fn() -> int {
        let r = sqlite.query(b, "SELECT 41 + 1", []).unwrap();
        if (r[0][0] == "42") { time.monotonic() - t0 } else { 0 - 1 }
    });
    let quick_at = join(quick);
    let long_at = join(long);
    print("quick answered: ${quick_at >= 0}");
    print("quick did not wait for the slow query: ${quick_at < long_at}");

    // 2. Varias fibras sobre la MISMA conexión, con una consulta larga en medio: se turnan y
    //    todas reciben su respuesta.
    let shared = sqlite.connect(":memory:").unwrap();
    let _ = sqlite.exec(shared, "CREATE TABLE t (n INTEGER)", []).unwrap();
    let heavy = spawn(fn() -> string { slow(shared, 1500000) });
    var tasks: [Task<int>] = [];
    for i in 0..8 {
        tasks.push(spawn(fn() -> int {
            var sum = 0;
            for k in 0..100 {
                let _ = sqlite.exec(shared, "INSERT INTO t VALUES (?1)", [to_string(i * 100 + k)]).unwrap();
                let r = sqlite.query(shared, "SELECT ?1 + 1", [to_string(k)]).unwrap();
                sum = sum + parse_int(r[0][0]).unwrap_or(0);
            }
            sum
        }));
    }
    var total = 0;
    for t in tasks { total = total + join(t); }
    print("shared sums: ${total}");
    print("shared heavy: ${join(heavy)}");
    let rows = sqlite.query(shared, "SELECT count(*), sum(n) FROM t", []).unwrap();
    print("shared rows: ${rows[0][0]} ${rows[0][1]}");

    // 3. Cerrar el handle mientras su consulta corre: la consulta termina bien y el handle
    //    queda cerrado.
    let c = sqlite.connect(":memory:").unwrap();
    let going: Channel<bool> = Channel.new();
    let last = spawn(fn() -> string {
        send(going, true);
        slow(c, 6000000)
    });
    let _ = recv(going);
    time.sleep(30);
    sqlite.disconnect(c);
    print("closed during a query: ${join(last)}");
    match (sqlite.query(c, "SELECT 1", [])) {
        Result.Ok(_) => print("after close: unexpected ok"),
        Result.Err(e) => print("after close: ${e}"),
    }
    0
}
"#;

const EXPECTED: &str = "quick answered: true\n\
quick did not wait for the slow query: true\n\
shared sums: 40400\n\
shared heavy: ok 1500000\n\
shared rows: 800 319600\n\
closed during a query: ok 6000000\n\
after close: invalid or already closed handle\n";

fn project(name: &str) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!("ray_sqlite_loan_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src")).unwrap();
    let repo = env!("CARGO_MANIFEST_DIR");
    std::fs::write(
        base.join("ray.toml"),
        format!("[package]\nname = \"loan\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{repo}/packages/db\"\n"),
    )
    .unwrap();
    std::fs::write(base.join("src/main.ray"), PROGRAM).unwrap();
    base
}

fn has_rustc() -> bool {
    Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn a_query_does_not_hold_the_handle_registry_on_the_vm_and_natively() {
    let d = project("both");
    // Cuatro hilos: la prueba va de que OTRO hilo no espera; con uno solo no hay otro.
    let out = Command::new(BIN).arg("run").current_dir(&d).env("RAYLANG_THREADS", "4").output().unwrap();
    assert!(out.status.success(), "VM: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED, "VM");
    if !has_rustc() {
        return;
    }
    let bin = d.join("loan_bin");
    let b = Command::new(BIN).args(["build", "--native", "-o", bin.to_str().unwrap()]).current_dir(&d).output().unwrap();
    assert!(b.status.success(), "build nativo: {}", String::from_utf8_lossy(&b.stderr));
    let out = Command::new(&bin).env("RAYLANG_THREADS", "4").output().unwrap();
    assert!(out.status.success(), "nativo: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED, "nativo");
    let _ = std::fs::remove_dir_all(&d);
}
