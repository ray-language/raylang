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

fn open() -> sqlite.Conn {
    let c = sqlite.connect(":memory:").unwrap();
    // Con OFFLOAD=1 todas las conexiones piden el pool de bloqueantes: el resultado es el mismo.
    if (env("OFFLOAD").unwrap_or("") == "1") { sqlite.offload(c, true); }
    c
}

fn main() -> int {
    // 1. Dos conexiones: la consulta corta no espera a la larga.
    let a = open();
    let b = open();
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
    let shared = open();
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
    let c = open();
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

fn project(name: &str, program: &str) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!("ray_sqlite_loan_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src")).unwrap();
    let repo = env!("CARGO_MANIFEST_DIR");
    std::fs::write(
        base.join("ray.toml"),
        format!("[package]\nname = \"loan\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{repo}/packages/db\"\n"),
    )
    .unwrap();
    std::fs::write(base.join("src/main.ray"), program).unwrap();
    base
}

fn has_rustc() -> bool {
    Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn a_query_does_not_hold_the_handle_registry_on_the_vm_and_natively() {
    let d = project("both", PROGRAM);
    // Cuatro hilos: la prueba va de que OTRO hilo no espera; con uno solo no hay otro.
    let out = Command::new(BIN).arg("run").current_dir(&d).env("RAYLANG_THREADS", "4").output().unwrap();
    assert!(out.status.success(), "VM: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED, "VM");
    // En la VM `sqlite.offload` no hace nada: mismo resultado.
    let out = Command::new(BIN).arg("run").current_dir(&d).env("RAYLANG_THREADS", "4").env("OFFLOAD", "1").output().unwrap();
    assert!(out.status.success(), "VM con offload: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED, "VM con offload");
    if !has_rustc() {
        return;
    }
    let bin = d.join("loan_bin");
    let b = Command::new(BIN).args(["build", "--native", "-o", bin.to_str().unwrap()]).current_dir(&d).output().unwrap();
    assert!(b.status.success(), "build nativo: {}", String::from_utf8_lossy(&b.stderr));
    let out = Command::new(&bin).env("RAYLANG_THREADS", "4").output().unwrap();
    assert!(out.status.success(), "nativo: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED, "nativo");
    // Con `sqlite.offload` en todas las conexiones, lo mismo: en nativo corren en el pool.
    let out = Command::new(&bin).env("RAYLANG_THREADS", "4").env("OFFLOAD", "1").output().unwrap();
    assert!(out.status.success(), "nativo con offload: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED, "nativo con offload");
    let _ = std::fs::remove_dir_all(&d);
}

// Un solo hilo: sin el pool, la fibra que late no corre mientras SQLite trabaja.
const TICKER: &str = r#"import db/sqlite;
import std/time;

fn main() -> int {
    let c = sqlite.connect(":memory:").unwrap();
    sqlite.offload(c, env("OFFLOAD").unwrap_or("1") == "1");
    let done: Channel<int> = Channel.new();
    let ticks: Channel<int> = Channel.new();
    let _q = spawn(fn() -> unit {
        let sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 6000000) SELECT count(*) FROM c";
        let r = sqlite.query(c, sql, []).unwrap();
        send(done, parse_int(r[0][0]).unwrap_or(0));
    });
    let _t = spawn(fn() -> unit {
        var n = 0;
        var going = true;
        while (going) {
            time.sleep(5);
            match (try_recv(done)) {
                Received.Got(_) => { going = false; },
                Received.Empty => { n = n + 1; },
                Received.Closed => { going = false; },
            }
        }
        send(ticks, n);
    });
    let n = recv(ticks).unwrap_or(0);
    print("ticked while the query ran: ${n >= 5}");
    0
}
"#;

#[test]
fn an_offloaded_connection_parks_the_fiber_in_a_native_binary() {
    if !has_rustc() {
        return;
    }
    let d = project("ticker", TICKER);
    let bin = d.join("ticker_bin");
    let b = Command::new(BIN).args(["build", "--native", "-o", bin.to_str().unwrap()]).current_dir(&d).output().unwrap();
    assert!(b.status.success(), "build nativo: {}", String::from_utf8_lossy(&b.stderr));
    let out = Command::new(&bin).env("RAYLANG_THREADS", "1").output().unwrap();
    assert!(out.status.success(), "con offload: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ticked while the query ran: true\n");
    // Apagado, con un solo hilo la consulta lo ocupa entero: la otra fibra no late.
    let out = Command::new(&bin).env("RAYLANG_THREADS", "1").env("OFFLOAD", "0").output().unwrap();
    assert!(out.status.success(), "sin offload: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ticked while the query ran: false\n");
    let _ = std::fs::remove_dir_all(&d);
}
