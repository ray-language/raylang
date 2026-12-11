//! M53.2 — cliente PostgreSQL v2 (`packages/db/postgres.ray`): conexión persistente + protocolo
//! **extendido** (Parse/Bind/Describe/Execute/Sync) con **parámetros**. El cliente autentica con
//! SCRAM-SHA-256 (valores PRECOMPUTADOS, como `postgres_cli.rs` → sin cripto en Rust) contra un
//! **servidor PostgreSQL de juguete** que parsea el mensaje Bind, **extrae los parámetros** y los
//! **devuelve** en la primera fila (prueba que el binding funciona: anti-inyección) y sirve una
//! segunda fila fija; para exec responde un CommandComplete con filas afectadas; para "BOOM", un
//! ErrorResponse. Oráculo conductual en ambos motores (mismo stdout).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;

const BIN: &str = env!("CARGO_BIN_EXE_raylang");

// SCRAM-SHA-256 calculado en vivo (user=raylang, pw=secret, i=64, sal fija) con las MISMAS
// primitivas de `ray_runtime::crypto` que usa el cliente: antes server-first/server-final iban
// precomputados para el nonce `clientnonce123456`, y el pool (db 0.7.2, `pool_query_opt`) marca con
// un nonce aleatorio por conexión, así que el servidor de prueba tiene que seguir cualquier nonce.
const SALT: &[u8] = &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const ITERATIONS: i64 = 64;

/// El `r=…` de un mensaje SCRAM (client-first-bare `n=user,r=nonce`).
fn scram_attr(message: &str, key: char) -> &str {
    message
        .split(',')
        .find_map(|part| part.strip_prefix(key).and_then(|rest| rest.strip_prefix('=')))
        .unwrap_or("")
}

/// Server-first para el client-first recibido, y la server-signature (`v=…`) que corresponde al
/// client-final (sin el `p=`), como RFC 5802 §3.
fn scram_server(client_first_bare: &str) -> (String, impl Fn(&str) -> String) {
    let client_nonce = scram_attr(client_first_bare, 'r').to_string();
    let server_first = format!(
        "r={client_nonce}servernonce789,s={},i={ITERATIONS}",
        ray_runtime::b64::encode(SALT, false)
    );
    let salted = ray_runtime::crypto::pbkdf2_hmac_sha256(b"secret", SALT, ITERATIONS, 32).unwrap();
    let server_key = ray_runtime::crypto::hmac_sha256(&salted, b"Server Key");
    let bare = client_first_bare.to_string();
    let sf = server_first.clone();
    let signature = move |client_final_without_proof: &str| {
        let auth = format!("{bare},{sf},{client_final_without_proof}");
        format!("v={}", ray_runtime::b64::encode(&ray_runtime::crypto::hmac_sha256(&server_key, auth.as_bytes()), false))
    };
    (server_first, signature)
}

/// Un mensaje con octeto de tipo: `[tipo][longitud=4+len][carga]`.
fn msg(t: u8, payload: &[u8]) -> Vec<u8> {
    let n = 4 + payload.len();
    let mut m = vec![t, (n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, n as u8];
    m.extend_from_slice(payload);
    m
}

fn read_startup<S: Read + Write>(s: &mut S) {
    let mut hdr = [0u8; 4];
    s.read_exact(&mut hdr).unwrap();
    let len = u32::from_be_bytes(hdr) as usize;
    let mut rest = vec![0u8; len - 4];
    s.read_exact(&mut rest).unwrap();
}

/// Lee un mensaje con tipo: devuelve (tipo, carga).
fn read_typed<S: Read + Write>(s: &mut S) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 5];
    s.read_exact(&mut hdr).unwrap();
    let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    let mut payload = vec![0u8; len - 4];
    s.read_exact(&mut payload).unwrap();
    (hdr[0], payload)
}

/// Extrae (query, params) de un ciclo Parse/Bind/…/Sync. La query viene del Parse ('P'), los
/// parámetros del Bind ('B'). Devuelve al ver Sync ('S'); None si el cliente terminó ('X').
fn read_cycle<S: Read + Write>(s: &mut S) -> Option<(String, Vec<String>)> {
    let mut query = String::new();
    let mut params: Vec<String> = Vec::new();
    loop {
        let (t, p) = read_typed(s);
        match t {
            b'P' => {
                // Parse: [stmt NUL][query NUL][int16 ntypes]…
                let mut i = 0;
                while p[i] != 0 {
                    i += 1;
                }
                i += 1;
                let start = i;
                while p[i] != 0 {
                    i += 1;
                }
                query = String::from_utf8_lossy(&p[start..i]).into_owned();
            }
            b'B' => {
                // Bind: [portal NUL][stmt NUL][int16 nfmt][fmts][int16 nparams][params]…
                let mut i = 0;
                while p[i] != 0 {
                    i += 1;
                }
                i += 1;
                while p[i] != 0 {
                    i += 1;
                }
                i += 1;
                let nfmt = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
                i += 2 + nfmt * 2;
                let nparams = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
                i += 2;
                for _ in 0..nparams {
                    let len = i32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]);
                    i += 4;
                    if len < 0 {
                        params.push(String::new());
                    } else {
                        let l = len as usize;
                        params.push(String::from_utf8_lossy(&p[i..i + l]).into_owned());
                        i += l;
                    }
                }
            }
            b'S' => return Some((query, params)),
            b'X' => return None,
            _ => {} // Describe 'D', Execute 'E': se ignoran
        }
    }
}

/// RowDescription ('T') con `ncols` columnas de nombre `colN` (metadatos a cero).
fn row_description(ncols: usize) -> Vec<u8> {
    let mut td = vec![(ncols >> 8) as u8, ncols as u8];
    for k in 0..ncols {
        td.extend_from_slice(format!("col{k}").as_bytes());
        td.push(0);
        td.extend_from_slice(&[0u8; 18]);
    }
    td
}

/// DataRow ('D') con columnas de texto.
fn data_row(cols: &[String]) -> Vec<u8> {
    let mut dr = vec![(cols.len() >> 8) as u8, cols.len() as u8];
    for c in cols {
        dr.extend_from_slice(&(c.len() as u32).to_be_bytes());
        dr.extend_from_slice(c.as_bytes());
    }
    dr
}

/// DataRow ('D') con columnas que pueden ser NULL (`None` → longitud -1 = 0xFFFFFFFF).
fn data_row_opt(cols: &[Option<String>]) -> Vec<u8> {
    let mut dr = vec![(cols.len() >> 8) as u8, cols.len() as u8];
    for c in cols {
        match c {
            Some(v) => {
                dr.extend_from_slice(&(v.len() as u32).to_be_bytes());
                dr.extend_from_slice(v.as_bytes());
            }
            None => dr.extend_from_slice(&(-1i32).to_be_bytes()), // marcador NULL
        }
    }
    dr
}

fn command_complete(tag: &str) -> Vec<u8> {
    let mut t = tag.as_bytes().to_vec();
    t.push(0);
    t
}

/// Atiende una sesión: startup, SCRAM (precomputado), y el protocolo extendido por ciclo.
fn handle(mut s: TcpStream) {
    handle_stream(&mut s);
}

/// La sesión en sí, genérica sobre el flujo (TCP plano o rustls::Stream → sirve para el test TLS).
fn handle_stream<S: Read + Write>(s: &mut S) {
    read_startup(s);
    let mut scram_body = vec![0u8, 0, 0, 10];
    scram_body.extend_from_slice(b"SCRAM-SHA-256\0");
    scram_body.push(0);
    s.write_all(&msg(b'R', &scram_body)).unwrap();
    // SASLInitialResponse: [mecanismo NUL][longitud:4][client-first = "n,,n=user,r=nonce"].
    let (_, initial) = read_typed(&mut *s);
    let mech_end = initial.iter().position(|&b| b == 0).unwrap();
    let client_first = String::from_utf8_lossy(&initial[mech_end + 5..]).into_owned();
    let client_first_bare = client_first.strip_prefix("n,,").unwrap_or(&client_first).to_string();
    let (server_first, signature) = scram_server(&client_first_bare);
    let mut cont = vec![0u8, 0, 0, 11];
    cont.extend_from_slice(server_first.as_bytes());
    s.write_all(&msg(b'R', &cont)).unwrap();
    // SASLResponse: client-final "c=biws,r=…,p=proof" → la firma se calcula sobre lo anterior al `,p=`.
    let (_, final_msg) = read_typed(&mut *s);
    let client_final = String::from_utf8_lossy(&final_msg).into_owned();
    let without_proof = client_final.rsplit_once(",p=").map(|(a, _)| a).unwrap_or(&client_final);
    let mut fin = vec![0u8, 0, 0, 12];
    fin.extend_from_slice(signature(without_proof).as_bytes());
    s.write_all(&msg(b'R', &fin)).unwrap();
    s.write_all(&msg(b'R', &[0, 0, 0, 0])).unwrap(); // AuthenticationOk
    s.write_all(&msg(b'Z', b"I")).unwrap(); // ReadyForQuery

    while let Some((query, params)) = read_cycle(&mut *s) {
        s.write_all(&msg(b'1', &[])).unwrap(); // ParseComplete
        s.write_all(&msg(b'2', &[])).unwrap(); // BindComplete
        if query.starts_with("SELECT") {
            // Primera fila = los parámetros (prueba el binding); segunda fila fija.
            let ncols = params.len().max(1);
            s.write_all(&msg(b'T', &row_description(ncols))).unwrap();
            let mut row1 = params.clone();
            if row1.is_empty() {
                row1.push("sin-params".to_string());
            }
            s.write_all(&msg(b'D', &data_row(&row1))).unwrap();
            let fixes: Vec<String> = (0..ncols).map(|k| format!("fixes{k}")).collect();
            s.write_all(&msg(b'D', &data_row(&fixes))).unwrap();
            s.write_all(&msg(b'C', &command_complete("SELECT 2"))).unwrap();
        } else if query.starts_with("NULLTEST") {
            // Fila con una columna NULL (longitud -1): antes reventaba el cliente (be32 sin signo).
            s.write_all(&msg(b'T', &row_description(2))).unwrap();
            s.write_all(&msg(b'D', &data_row_opt(&[Some("hello".to_string()), None]))).unwrap();
            s.write_all(&msg(b'C', &command_complete("SELECT 1"))).unwrap();
        } else if query.starts_with("SLOW") {
            // Una consulta que tarda más que el plazo de CONEXIÓN de la prueba: ese plazo no debe
            // seguir puesto una vez conectado.
            thread::sleep(std::time::Duration::from_millis(1200));
            s.write_all(&msg(b'T', &row_description(1))).unwrap();
            s.write_all(&msg(b'D', &data_row(&["late".to_string()]))).unwrap();
            s.write_all(&msg(b'C', &command_complete("SELECT 1"))).unwrap();
        } else if query.starts_with("COPY") {
            // CopyInResponse ('G'): formato de texto, cero columnas. Un servidor real ignora el
            // Sync ya enviado y espera los datos; el cliente tiene que mandar CopyFail ('f') y OTRO
            // Sync. Si no lo hace, esta lectura no vuelve y la prueba se cuelga.
            s.write_all(&msg(b'G', &[0, 0, 0])).unwrap();
            let _ = s.flush();
            let (kind, _) = read_typed(&mut *s);
            assert_eq!(kind, b'f', "tras CopyInResponse el cliente manda CopyFail");
            let (kind, _) = read_typed(&mut *s);
            assert_eq!(kind, b'S', "y después un Sync");
            let mut e = Vec::new();
            e.push(b'M');
            e.extend_from_slice(b"COPY from stdin failed\0");
            e.push(0);
            s.write_all(&msg(b'E', &e)).unwrap();
        } else if query.starts_with("EMPTY") {
            // Una consulta sin filas: la RowDescription llega igual (ray-sublime #583).
            let mut td = vec![0u8, 2];
            // Con el OID de tipo de cada una (ray-sublime #585): int4 = 23, text = 25.
            for (name, type_oid) in [("id", 23u32), ("name", 25u32)] {
                td.extend_from_slice(name.as_bytes());
                td.push(0);
                td.extend_from_slice(&[0u8; 6]);
                td.extend_from_slice(&type_oid.to_be_bytes());
                td.extend_from_slice(&[0u8; 8]);
            }
            s.write_all(&msg(b'T', &td)).unwrap();
            s.write_all(&msg(b'C', &command_complete("SELECT 0"))).unwrap();
        } else if query.starts_with("BOOM") {
            // ErrorResponse: campos [tipo][valor NUL]… 'M' = mensaje.
            let mut e = Vec::new();
            e.push(b'M');
            e.extend_from_slice(b"relacion nonexistent\0");
            e.push(0);
            s.write_all(&msg(b'E', &e)).unwrap();
        } else if query.starts_with("INSERT") {
            s.write_all(&msg(b'C', &command_complete("INSERT 0 5"))).unwrap();
        } else {
            // BEGIN/COMMIT/otros: tag sin número → 0 afectadas.
            s.write_all(&msg(b'C', &command_complete(&query))).unwrap();
        }
        s.write_all(&msg(b'Z', b"I")).unwrap(); // ReadyForQuery
        let _ = s.flush();
    }
}

fn launch_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for s in listener.incoming().flatten() {
            handle(s);
        }
    });
    port
}

/// Variante TLS: espera el **SSLRequest** del protocolo (8 octetos, código 80877103), responde
/// 'S', hace el handshake TLS (cert autofirmado de `tests/fixtures/`) y atiende LA MISMA sesión
/// (startup + SCRAM + extendido) sobre el canal cifrado.
fn launch_server_tls() -> u16 {
    use rustls::pki_types::pem::PemObject;
    let certs: Vec<rustls::pki_types::CertificateDer<'static>> =
        rustls::pki_types::CertificateDer::pem_slice_iter(include_str!("fixtures/tls_cert.pem").as_bytes())
            .collect::<Result<_, _>>()
            .expect("certificado de prueba válido");
    let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(include_str!("fixtures/tls_key.pem").as_bytes())
        .expect("clave de prueba válida");
    let config = std::sync::Arc::new(
        rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("config de servidor"),
    );

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            // Fase en claro: el SSLRequest exacto.
            let mut req = [0u8; 8];
            s.read_exact(&mut req).expect("lee SSLRequest");
            assert_eq!(u32::from_be_bytes([req[0], req[1], req[2], req[3]]), 8, "length del SSLRequest");
            assert_eq!(u32::from_be_bytes([req[4], req[5], req[6], req[7]]), 80877103, "código del SSLRequest");
            s.write_all(b"S").expect("responde S");
            // Fase TLS: la misma sesión de siempre, sobre el canal cifrado.
            let mut conn = rustls::ServerConnection::new(config.clone()).expect("server conn");
            let mut tls = rustls::Stream::new(&mut conn, &mut s);
            handle_stream(&mut tls);
            conn.send_close_notify();
            let _ = conn.complete_io(&mut s);
        }
    });
    port
}

fn project(base: &std::path::Path, port: u16) -> std::path::PathBuf {
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n",
            db.display()
        ),
    )
    .unwrap();
    let main = format!(
        r#"import db/postgres;

fn main() -> int {{
    var c = match (postgres.connect("127.0.0.1", {port}, "raylang", "secret", "test", "clientnonce123456")) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};
    // query con parámetros: el servidor los devuelve como primera fila.
    match (postgres.query(c, "SELECT * FROM t WHERE a = $1 AND b = $2", ["ada", "36"])) {{
        Result.Ok(rows) => {{
            var i = 0;
            while (i < rows.len()) {{
                print(rows[i].join("|"));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    // transacción + exec con parámetro.
    match (postgres.exec(c, "BEGIN", [])) {{
        Result.Ok(n) => {{ print("begin: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    match (postgres.exec(c, "INSERT INTO t VALUES ($1)", ["z"])) {{
        Result.Ok(n) => {{ print("insert: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    // fila con columna NULL: llega como "" (antes reventaba el cliente).
    match (postgres.query(c, "NULLTEST", [])) {{
        Result.Ok(rows) => {{ print("null: [" + rows[0].join("|") + "]"); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    // error del servidor.
    match (postgres.query(c, "BOOM", [])) {{
        Result.Ok(_) => {{ print("no debería"); }},
        Result.Err(e) => {{ print(e); }},
    }}
    postgres.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

/// raysql #300 (db 0.7.2): `pool_query_opt`/`pool_exec_opt` — las variantes con `Option` a través
/// del pool. Programa aparte porque el pool va por canales (solo VM/nativo, no intérprete).
fn project_pool(base: &std::path::Path, port: u16) -> std::path::PathBuf {
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app_pool");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!(
            "[package]\nname = \"app_pool\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n",
            db.display()
        ),
    )
    .unwrap();
    let main = format!(
        r#"import db/postgres;

fn main() -> int {{
    let p = postgres.pool("127.0.0.1", {port}, "raylang", "secret", "test", 1);
    match (postgres.pool_query_opt(p, "NULLTEST", [])) {{
        Result.Ok(rows) => {{
            let a = match (rows[0][0]) {{ Option.Some(s) => s, Option.None => "NULL" }};
            let b = match (rows[0][1]) {{ Option.Some(s) => s, Option.None => "NULL" }};
            print("pool null: " + a + "|" + b);
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    match (postgres.pool_exec_opt(p, "INSERT INTO t VALUES ($1)", [Option.None])) {{
        Result.Ok(n) => {{ print("pool insert: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    postgres.pool_close(p);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

fn run(app: &std::path::Path, flags: &[&str]) -> String {
    let mut args = vec!["run"];
    args.extend_from_slice(flags);
    let out = Command::new(BIN).args(&args).current_dir(app).output().expect("lanza el binary");
    assert!(
        out.status.success(),
        "runs sin error\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const EXPECTED: &str = "ada|36\nfixes0|fixes1\nbegin: 0\ninsert: 5\nnull: [hello|]\npostgres: relacion nonexistent\n";

#[test]
fn postgres_v2_extended_params_and_transaction() {
    let base = std::env::temp_dir().join("ray_pg_v2_cli");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project(&base, port);

    // VM (motor de producto) e intérprete (oráculo): mismo stdout exacto.
    assert_eq!(run(&app, &[]), EXPECTED, "VM");
    assert_eq!(run(&app, &["--interp"]), EXPECTED, "intérprete");
}

#[test]
fn postgres_pool_opt_variants_tell_null_apart_and_bind_null() {
    let base = std::env::temp_dir().join("ray_pg_pool_opt_cli");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project_pool(&base, port);
    assert_eq!(run(&app, &[]), "pool null: hello|NULL\npool insert: 5\n", "VM");
}

// --- ray-sublime #583 (db 0.12.0): query_rows / pool_query_rows y connect_timeout ---

/// Un programa que usa `query_rows` (directo y por el pool) tras conectar con `connect_timeout`.
fn project_rows(base: &std::path::Path, port: u16) -> std::path::PathBuf {
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app_rows");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!("[package]\nname = \"app_rows\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n", db.display()),
    )
    .unwrap();
    let main = format!(
        r#"import db/postgres;
from db/rows import Rows;

fn show(label: string, r: Result<Rows, string>) {{
    match (r) {{
        Result.Ok(rows) => {{
            print("${{label}}: [${{rows.columns.join(", ")}}] ${{rows.rows.len()}} row(s)");
            for row in rows.rows {{
                var cells: [string] = [];
                for cell in row {{
                    cells.push(match (cell) {{ Option.Some(text) => text, Option.None => "NULL" }});
                }}
                print("  " + cells.join("|"));
            }}
        }},
        Result.Err(e) => print("${{label}}: error: ${{e}}"),
    }}
}}

fn main() -> int {{
    let c = match (postgres.connect_timeout("127.0.0.1", {port}, "raylang", "secret", "test", "clientnonce123456", 5000)) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};
    show("select", postgres.query_rows(c, "SELECT * FROM t WHERE a = $1 AND b = $2", ["ada", "36"]));
    show("null", postgres.query_rows(c, "NULLTEST", []));
    show("empty", postgres.query_rows(c, "EMPTY", []));
    // ray-sublime #585: el tipo de cada columna, por su OID; `""` para uno que no es integrado.
    print("types: ${{postgres.query_rows(c, "EMPTY", []).unwrap().types.join(",")}}");
    print("unknown types: [${{postgres.query_rows(c, "NULLTEST", []).unwrap().types.join(",")}}]");
    show("no columns", postgres.query_rows(c, "INSERT INTO t VALUES ($1)", ["z"]));
    show("error", postgres.query_rows(c, "BOOM", []));
    // `COPY … FROM STDIN`: el cliente no puede mandar los datos; cancela la copia y devuelve un
    // error en vez de quedarse esperando, y la conexión sigue sirviendo.
    show("copy in", postgres.query_rows(c, "COPY t FROM STDIN", []));
    print(postgres.exec(c, "COPY t FROM STDIN", []));
    // La conexión sigue sirviendo tras el error, y `query_opt` no cambia.
    print("opt rows: ${{postgres.query_opt(c, "NULLTEST", []).unwrap().len()}}");
    postgres.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

const EXPECTED_ROWS: &str = "select: [col0, col1] 2 row(s)\n  ada|36\n  fixes0|fixes1\nnull: [col0, col1] 1 row(s)\n  hello|NULL\nempty: [id, name] 0 row(s)\ntypes: int4,text\nunknown types: [,]\nno columns: [] 0 row(s)\nerror: error: postgres: relacion nonexistent\ncopy in: error: postgres: COPY FROM STDIN is not supported (this client cannot send the data)\nResult.Err(postgres: COPY FROM STDIN is not supported (this client cannot send the data))\nopt rows: 1\n";

#[test]
fn postgres_query_rows_gives_the_column_names() {
    let base = std::env::temp_dir().join(format!("ray_pg_rows_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project_rows(&base, port);
    assert_eq!(run(&app, &[]), EXPECTED_ROWS, "VM");
    assert_eq!(run(&app, &["--interp"]), EXPECTED_ROWS, "intérprete");
}

#[test]
fn postgres_pool_query_rows_gives_the_column_names() {
    let base = std::env::temp_dir().join(format!("ray_pg_pool_rows_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n", db.display()),
    )
    .unwrap();
    let port = launch_server();
    let main = format!(
        r#"import db/postgres;

fn main() -> int {{
    let p = postgres.pool("127.0.0.1", {port}, "raylang", "secret", "test", 1);
    match (postgres.pool_query_rows(p, "NULLTEST", [])) {{
        Result.Ok(rows) => print("${{rows.columns.join(",")}} ${{rows.rows.len()}} ${{rows.rows[0][1].is_none()}}"),
        Result.Err(e) => print(e),
    }}
    postgres.pool_close(p);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    assert_eq!(run(&app, &[]), "col0,col1 1 true\n", "VM");
}

/// Un servidor que acepta y calla: `connect_timeout` vuelve con error en su plazo (y `connect` a
/// secas esperaría sin fin). El plazo cubre el arranque, no solo el `connect` de TCP.
#[test]
fn postgres_connect_timeout_gives_up_on_a_silent_server() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut held = Vec::new();
        for s in listener.incoming().flatten() {
            held.push(s); // aceptada, sin contestar nunca
        }
    });
    let base = std::env::temp_dir().join(format!("ray_pg_timeout_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n", db.display()),
    )
    .unwrap();
    let main = format!(
        r#"import db/postgres;
import std/time;

fn main() -> int {{
    let start = time.now();
    match (postgres.connect_timeout("127.0.0.1", {port}, "raylang", "secret", "test", "clientnonce123456", 300)) {{
        Result.Ok(_) => print("connected"),
        Result.Err(e) => print("error: ${{e}}"),
    }}
    let elapsed = time.now() - start;
    print("in time: ${{elapsed >= 250 && elapsed < 3000}}");
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    assert_eq!(run(&app, &[]), "error: read timeout\nin time: true\n", "VM");
}

// --- TLS: connect_tls (sslRequest → 'S' → tls_upgrade → misma sesión cifrada) ---

/// El mismo programa de prueba pero con `connect_tls` contra "localhost" (el nombre del cert).
fn project_tls(base: &std::path::Path, port: u16) -> std::path::PathBuf {
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n",
            db.display()
        ),
    )
    .unwrap();
    let main = format!(
        r#"import db/postgres;

fn main() -> int {{
    var c = match (postgres.connect_tls("localhost", {port}, "raylang", "secret", "test", "clientnonce123456")) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};
    match (postgres.query(c, "SELECT * FROM t WHERE a = $1", ["segura"])) {{
        Result.Ok(rows) => {{
            var i = 0;
            while (i < rows.len()) {{
                print(rows[i].join("|"));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    postgres.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

/// Como `correr` pero confiando en la CA de prueba (que firmó el cert de "localhost").
fn run_tls(app: &std::path::Path, flags: &[&str]) -> String {
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    let mut args = vec!["run"];
    args.extend_from_slice(flags);
    let out = Command::new(BIN)
        .args(&args)
        .current_dir(app)
        .env("SSL_CERT_FILE", &ca)
        .output()
        .expect("lanza el binary");
    assert!(
        out.status.success(),
        "runs sin error\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const EXPECTED_TLS: &str = "segura\nfixes0\n";

#[test]
fn postgres_tls_sslrequest_and_encrypted_session() {
    let base = std::env::temp_dir().join("ray_pg_v2_cli_tls");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server_tls();
    let app = project_tls(&base, port);

    assert_eq!(run_tls(&app, &[]), EXPECTED_TLS, "VM");
    assert_eq!(run_tls(&app, &["--interp"]), EXPECTED_TLS, "intérprete");
}

// --- connect_tls_timeout: el plazo es de la CONEXIÓN y no se queda puesto ---

/// Tras `connect_tls_timeout(…, 400)`, una consulta que el servidor contesta a los 1200 ms tiene
/// que funcionar: el plazo cubre conectar, no la sesión. En el nativo sin fibras se quedaba en el
/// socket (`set_read_timeout` no alcanza un handle TLS ahí) y la consulta fallaba a los 400 ms.
/// Los tres motores.
#[test]
fn postgres_connect_tls_timeout_does_not_linger_on_the_session() {
    let base = std::env::temp_dir().join(format!("ray_pg_tls_deadline_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n", db.display()),
    )
    .unwrap();
    let main = r#"import db/postgres;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let c = match (postgres.connect_tls_timeout("localhost", port, "raylang", "secret", "test", "clientnonce123456", 400)) {
        Result.Ok(conn) => conn,
        Result.Err(e) => { print("connect: " + e); return 1; },
    };
    let start = time.now();
    print(postgres.query(c, "SLOW", []));
    print("waited for the reply: ${time.now() - start >= 1000}");
    postgres.disconnect(c);
    0
}
"#;
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    let expected = "Result.Ok([[late]])\nwaited for the reply: true\n";

    let port = launch_server_tls();
    let vm = Command::new(BIN).args(["run", "src/main.ray", &port.to_string()]).current_dir(&app).env("SSL_CERT_FILE", &ca).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&vm.stdout), expected, "VM: {}", String::from_utf8_lossy(&vm.stderr));

    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        assert!(std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
        return;
    }
    for (label, without) in [("nativo con fibras", None), ("nativo sin fibras", Some("mimalloc,ahash,fibers"))] {
        let bin = base.join(format!("client_{}{}", without.is_some(), std::env::consts::EXE_SUFFIX));
        let mut build = Command::new(BIN);
        build.args(["build", "--native", "src/main.ray", "-o", bin.to_str().unwrap()]).current_dir(&app);
        if let Some(list) = without {
            build.args(["--without", list]);
        }
        let built = build.output().unwrap();
        assert!(built.status.success(), "{label}: build --native: {}", String::from_utf8_lossy(&built.stderr));
        let port = launch_server_tls();
        let out = Command::new(&bin).arg(port.to_string()).env("SSL_CERT_FILE", &ca).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{label}: {}", String::from_utf8_lossy(&out.stderr));
    }
    let _ = std::fs::remove_dir_all(base);
}
