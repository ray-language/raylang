//! M54.2 — conexión del cliente MongoDB (`packages/db/mongo.ray`): OP_MSG + `hello` + auth
//! SCRAM-SHA-256 vía SASL, contra un **servidor MongoDB de juguete** (Rust std, TCP plano). Reusa
//! las constantes SCRAM **precomputadas** de `tests/postgres_cli.rs` (user=raylang, pass=secret,
//! nonce=clientnonce123456, i=64) → offline y determinista, sin cripto en Rust. El servidor
//! responde OP_MSG canned; verifica que el client-first lleve el usuario/nonce esperados y sirve
//! `ok: 0.0` + errmsg ante un usuario desconocido. La contraseña la verifica el CLIENTE: con una
//! clave mala, la firma del servidor (`v=` del server-final) no cuadra y `scram_verify` falla.
//! Oráculo conductual en ambos motores (mismo stdout).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;

const BIN: &str = env!("CARGO_BIN_EXE_raylang");

// Las mismas constantes que el toy server de PostgreSQL (mismo usuario/clave/nonce/sal/i).
const SERVER_FIRST: &[u8] = &[
    114, 61, 99, 108, 105, 101, 110, 116, 110, 111, 110, 99, 101, 49, 50, 51, 52, 53, 54, 115,
    101, 114, 118, 101, 114, 110, 111, 110, 99, 101, 55, 56, 57, 44, 115, 61, 65, 81, 73, 68, 66,
    65, 85, 71, 66, 119, 103, 74, 67, 103, 115, 77, 68, 81, 52, 80, 69, 65, 61, 61, 44, 105, 61,
    54, 52,
];
const SERVER_FINAL: &[u8] = &[
    118, 61, 80, 87, 88, 53, 71, 72, 119, 87, 43, 66, 120, 108, 101, 99, 70, 122, 79, 56, 116,
    105, 79, 81, 69, 86, 111, 98, 86, 117, 43, 54, 80, 66, 103, 56, 55, 49, 110, 109, 121, 101,
    81, 51, 52, 61,
];
const CLIENT_FIRST: &[u8] = b"n,,n=raylang,r=clientnonce123456";

// --- Mini-constructor de BSON (solo lo que responde el servidor) ---

fn cstr(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

fn elem_double(name: &str, f: f64) -> Vec<u8> {
    let mut v = vec![1u8];
    v.extend(cstr(name));
    v.extend(f.to_le_bytes());
    v
}

fn elem_i32(name: &str, n: i32) -> Vec<u8> {
    let mut v = vec![16u8];
    v.extend(cstr(name));
    v.extend(n.to_le_bytes());
    v
}

fn elem_bool(name: &str, b: bool) -> Vec<u8> {
    let mut v = vec![8u8];
    v.extend(cstr(name));
    v.push(b as u8);
    v
}

fn elem_str(name: &str, s: &str) -> Vec<u8> {
    let mut v = vec![2u8];
    v.extend(cstr(name));
    v.extend(((s.len() + 1) as i32).to_le_bytes());
    v.extend(s.as_bytes());
    v.push(0);
    v
}

fn elem_bin(name: &str, data: &[u8]) -> Vec<u8> {
    let mut v = vec![5u8];
    v.extend(cstr(name));
    v.extend((data.len() as i32).to_le_bytes());
    v.push(0);
    v.extend(data);
    v
}

fn elem_doc(name: &str, d: &[u8]) -> Vec<u8> {
    let mut v = vec![3u8];
    v.extend(cstr(name));
    v.extend(d);
    v
}

fn elem_arr(name: &str, d: &[u8]) -> Vec<u8> {
    let mut v = vec![4u8];
    v.extend(cstr(name));
    v.extend(d);
    v
}

fn elem_i64(name: &str, n: i64) -> Vec<u8> {
    let mut v = vec![18u8];
    v.extend(cstr(name));
    v.extend(n.to_le_bytes());
    v
}

fn doc(elems: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = elems.concat();
    let mut v = ((body.len() + 5) as i32).to_le_bytes().to_vec();
    v.extend(body);
    v.push(0);
    v
}

/// Envuelve un documento en un OP_MSG de respuesta (kind 0, sin flags).
fn op_msg(response_to: i32, d: Vec<u8>) -> Vec<u8> {
    let mut v = ((21 + d.len()) as i32).to_le_bytes().to_vec();
    v.extend(999i32.to_le_bytes()); // requestID del servidor (arbitrario)
    v.extend(response_to.to_le_bytes());
    v.extend(2013i32.to_le_bytes());
    v.extend(0i32.to_le_bytes()); // flagBits
    v.push(0); // kind 0
    v.extend(d);
    v
}

/// Lee un OP_MSG del cliente: devuelve (requestID, mensaje completo). None en EOF.
fn read_op_msg<S: Read>(s: &mut S) -> Option<(i32, Vec<u8>)> {
    let mut hdr = [0u8; 4];
    if s.read_exact(&mut hdr).is_err() {
        return None;
    }
    let total = i32::from_le_bytes(hdr) as usize;
    let mut rest = vec![0u8; total - 4];
    s.read_exact(&mut rest).expect("body del mensaje");
    let req_id = i32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
    let mut full = hdr.to_vec();
    full.extend(rest);
    Some((req_id, full))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// El servidor de juguete: hello → ok; saslStart (verifica el client-first) → server-first;
/// saslContinue → server-final. Un usuario desconocido recibe ok: 0.0 + errmsg.
fn handle(mut s: TcpStream) {
    handle_stream(&mut s);
}

/// La sesión en sí, genérica sobre el flujo (TCP plano o rustls::Stream → sirve para el test TLS).
fn handle_stream<S: Read + Write>(s: &mut S) {
    while let Some((req, msg)) = read_op_msg(&mut *s) {
        let reply = if contains(&msg, b"hello") {
            doc(&[elem_double("ok", 1.0)])
        } else if contains(&msg, b"saslStart") {
            // #403: el usuario vive en `authdb`; autenticarse contra `shopdb` (la base de
            // trabajo) falla, como en un mongod real.
            if contains(&msg, CLIENT_FIRST) && !contains(&msg, b"shopdb") {
                doc(&[
                    elem_i32("conversationId", 1),
                    elem_bool("done", false),
                    elem_bin("payload", SERVER_FIRST),
                    elem_double("ok", 1.0),
                ])
            } else {
                doc(&[
                    elem_double("ok", 0.0),
                    elem_str("errmsg", "Authentication failed."),
                    elem_i32("code", 18),
                ])
            }
        } else if contains(&msg, b"saslContinue") {
            doc(&[
                elem_i32("conversationId", 1),
                elem_bool("done", true),
                elem_bin("payload", SERVER_FINAL),
                elem_double("ok", 1.0),
            ])
        } else if contains(&msg, b"routed") {
            // #403: el CRUD viaja con `$db` = la base de trabajo, no la de autenticación.
            if contains(&msg, b"shopdb") && !contains(&msg, b"authdb") {
                doc(&[elem_i32("n", 1), elem_double("ok", 1.0)])
            } else {
                doc(&[elem_double("ok", 0.0), elem_str("errmsg", "operación en la base equivocada")])
            }
        } else if contains(&msg, b"rawcount") {
            // raycdc #451: un comando crudo sin `$db` lo rechaza el servidor, como un mongod real.
            if contains(&msg, b"$db") && contains(&msg, if contains(&msg, b"elsewhere") { &b"admin"[..] } else { &b"test"[..] }) {
                doc(&[elem_i32("n", 5), elem_double("ok", 1.0)])
            } else {
                doc(&[elem_double("ok", 0.0), elem_str("errmsg", "BSON field 'count.$db' is missing but a required field"), elem_i32("code", 40414)])
            }
        } else if contains(&msg, b"no_existe") {
            // Cualquier operación sobre la colección "no_existe" → error del servidor.
            doc(&[elem_double("ok", 0.0), elem_str("errmsg", "ns not found"), elem_i32("code", 26)])
        } else if contains(&msg, b"insert") {
            // Verifica que el documento insertado VIAJÓ dentro del comando (el binding fluye).
            if contains(&msg, b"documents") && contains(&msg, b"ada") {
                doc(&[elem_i32("n", 2), elem_double("ok", 1.0)])
            } else {
                doc(&[elem_double("ok", 0.0), elem_str("errmsg", "insert sin documentos")])
            }
        } else if contains(&msg, b"getMore") {
            // Paginación multi-ronda: el id 77 pide la segunda página (deja vivo el 88); el 88,
            // la tercera y última (id 0 = cursor agotado). El id viaja como int64 LE.
            if contains(&msg, &77i64.to_le_bytes()) {
                let d = doc(&[elem_str("name", "grace")]);
                let batch = doc(&[elem_doc("0", &d)]);
                let cursor = doc(&[
                    elem_arr("nextBatch", &batch),
                    elem_i64("id", 88),
                    elem_str("ns", "test.paginada"),
                ]);
                doc(&[elem_doc("cursor", &cursor), elem_double("ok", 1.0)])
            } else if contains(&msg, &88i64.to_le_bytes()) {
                let d = doc(&[elem_str("name", "lin")]);
                let batch = doc(&[elem_doc("0", &d)]);
                let cursor = doc(&[
                    elem_arr("nextBatch", &batch),
                    elem_i64("id", 0),
                    elem_str("ns", "test.paginada"),
                ]);
                doc(&[elem_doc("cursor", &cursor), elem_double("ok", 1.0)])
            } else {
                doc(&[elem_double("ok", 0.0), elem_str("errmsg", "cursor unknown"), elem_i32("code", 43)])
            }
        } else if contains(&msg, b"find") {
            if contains(&msg, b"paginada") {
                // El firstBatch trae un documento y deja el cursor VIVO (id 77) → el cliente
                // debe agotar con getMore.
                let d = doc(&[elem_str("name", "ada")]);
                let batch = doc(&[elem_doc("0", &d)]);
                let cursor = doc(&[
                    elem_arr("firstBatch", &batch),
                    elem_i64("id", 77),
                    elem_str("ns", "test.paginada"),
                ]);
                doc(&[elem_doc("cursor", &cursor), elem_double("ok", 1.0)])
            } else {
                // Un cursor con dos documentos en el firstBatch (el segundo sin `nota`) e id 0.
                let d0 = doc(&[elem_str("name", "ada"), elem_i32("nota", 36)]);
                let d1 = doc(&[elem_str("name", "grace")]);
                let batch = doc(&[elem_doc("0", &d0), elem_doc("1", &d1)]);
                let cursor = doc(&[
                    elem_arr("firstBatch", &batch),
                    elem_i64("id", 0),
                    elem_str("ns", "test.usuarios"),
                ]);
                doc(&[elem_doc("cursor", &cursor), elem_double("ok", 1.0)])
            }
        } else if contains(&msg, b"update") {
            if contains(&msg, b"$set") {
                doc(&[elem_i32("n", 1), elem_i32("nModified", 1), elem_double("ok", 1.0)])
            } else {
                doc(&[elem_double("ok", 0.0), elem_str("errmsg", "update sin $set")])
            }
        } else if contains(&msg, b"delete") {
            doc(&[elem_i32("n", 3), elem_double("ok", 1.0)])
        } else {
            doc(&[elem_double("ok", 0.0), elem_str("errmsg", "comando unknown")])
        };
        s.write_all(&op_msg(req, reply)).expect("responde");
    }
}

fn launch_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    thread::spawn(move || handle(s));
                }
                Err(_) => break,
            }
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
        r#"import db/mongo;
import db/bson;

fn main() -> int {{
    // 1. Credenciales correctas: hello + SCRAM completo (con verificación de la firma del servidor).
    match (mongo.connect("127.0.0.1", {port}, "raylang", "secret", "test", "clientnonce123456")) {{
        Result.Ok(c) => {{ print("conectado"); mongo.disconnect(c); }},
        Result.Err(e) => {{ print("no debería: " + e); return 1; }},
    }}
    // 2. Contraseña mala: el proof sale distinto y la firma del servidor NO verifica (lo detecta
    //    el CLIENTE, no el servidor de juguete).
    match (mongo.connect("127.0.0.1", {port}, "raylang", "malaclave", "test", "clientnonce123456")) {{
        Result.Ok(_) => {{ print("no debería"); return 1; }},
        Result.Err(e) => {{ print("mala clave: " + e); }},
    }}
    // 3. Usuario desconocido: el servidor responde ok: 0.0 + errmsg.
    match (mongo.connect("127.0.0.1", {port}, "other", "secret", "test", "clientnonce123456")) {{
        Result.Ok(_) => {{ print("no debería"); return 1; }},
        Result.Err(e) => {{ print("mal user: " + e); }},
    }}
    // 4. #403: el usuario está definido en `authdb` y los datos en `shopdb`. `connect` autentica
    //    contra la base de trabajo y falla; `connect_auth` separa las dos.
    match (mongo.connect("127.0.0.1", {port}, "raylang", "secret", "shopdb", "clientnonce123456")) {{
        Result.Ok(_) => {{ print("no debería"); return 1; }},
        Result.Err(e) => {{ print("sin authSource: " + e); }},
    }}
    match (mongo.connect_auth("127.0.0.1", {port}, "raylang", "secret", "authdb", "shopdb", "clientnonce123456")) {{
        Result.Ok(c) => {{
            print(mongo.insert(c, "routed", [[bson.field("name", bson.Bson.Str("tea"))]]));
            mongo.disconnect(c);
        }},
        Result.Err(e) => {{ print("no debería: " + e); return 1; }},
    }}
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

const EXPECTED: &str = "conectado\n\
mala clave: mongo: the server signature does not verify (authentication failed)\n\
mal user: mongo: Authentication failed.\n\
sin authSource: mongo: Authentication failed.\n\
Result.Ok(1)\n";

#[test]
fn mongo_hello_scram_and_auth_errors() {
    let base = std::env::temp_dir().join("ray_mongo_cli");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project(&base, port);

    // VM (motor de producto) e intérprete (oráculo): mismo stdout exacto.
    assert_eq!(run(&app, &[]), EXPECTED, "VM");
    assert_eq!(run(&app, &["--interp"]), EXPECTED, "intérprete");
}

// --- M54.3: CRUD ---

fn project_crud(base: &std::path::Path, port: u16) -> std::path::PathBuf {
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
        r#"import db/mongo;
import db/bson;

fn main() -> int {{
    var c = match (mongo.connect("127.0.0.1", {port}, "raylang", "secret", "test", "clientnonce123456")) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};

    // insert: dos documentos (el _id lo asigna el servidor).
    let docs = [
        [bson.field("name", bson.Bson.Str("ada")), bson.field("nota", bson.Bson.Int(36))],
        [bson.field("name", bson.Bson.Str("grace"))],
    ];
    match (mongo.insert(c, "usuarios", docs)) {{
        Result.Ok(n) => {{ print("insertados: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}

    // find: el firstBatch del cursor, documento a documento.
    let filter = [bson.field("name", bson.Bson.Str("ada"))];
    match (mongo.find(c, "usuarios", filter)) {{
        Result.Ok(rows) => {{
            var i = 0;
            while (i < rows.len()) {{
                print(bson.dump_doc(rows[i]));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}

    // update con $set explícito (fiel al protocolo).
    let set = [bson.field("$set", bson.Bson.Doc([bson.field("nota", bson.Bson.Int(37))]))];
    match (mongo.update(c, "usuarios", filter, set, false)) {{
        Result.Ok(n) => {{ print("modificados: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}

    // delete de todas las coincidencias.
    match (mongo.delete(c, "usuarios", filter)) {{
        Result.Ok(n) => {{ print("borrados: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}

    // Cursor paginado: el firstBatch deja el cursor vivo → find agota con getMore (2 rondas).
    let sin: [bson.Field] = [];
    match (mongo.find(c, "paginada", sin)) {{
        Result.Ok(rows) => {{
            print("paginados: " + to_string(rows.len()));
            var i = 0;
            while (i < rows.len()) {{
                print(bson.dump_doc(rows[i]));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}

    // Error del servidor como valor: colección inexistente.
    match (mongo.find(c, "no_existe", sin)) {{
        Result.Ok(_) => {{ print("no debería"); return 1; }},
        Result.Err(e) => {{ print(e); }},
    }}

    // raycdc #451: run_command pone el `$db` de la conexión si falta, respeta el que venga y
    // convierte un `ok: 0` en Err.
    let count = [bson.field("count", bson.Bson.Str("rawcount"))];
    match (mongo.run_command(c, count)) {{
        Result.Ok(r) => print("count: " + bson.dump_doc(r) + " / " + to_string(count.len())),
        Result.Err(e) => print(e),
    }}
    let other = [bson.field("count", bson.Bson.Str("rawcount")), bson.field("comment", bson.Bson.Str("elsewhere")), bson.field("$db", bson.Bson.Str("admin"))];
    print(mongo.run_command(c, other).is_ok());
    match (mongo.run_command(c, [bson.field("count", bson.Bson.Str("no_existe"))])) {{
        Result.Ok(_) => print("no debería"),
        Result.Err(e) => print(e),
    }}

    mongo.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

const EXPECTED_CRUD: &str = "insertados: 2\n\
{name: \"ada\", nota: 36}\n\
{name: \"grace\"}\n\
modificados: 1\n\
borrados: 3\n\
paginados: 3\n\
{name: \"ada\"}\n\
{name: \"grace\"}\n\
{name: \"lin\"}\n\
mongo: ns not found\n\
count: {n: 5, ok: 1} / 1\n\
true\n\
mongo: ns not found\n";

#[test]
fn mongo_crud_and_server_error() {
    let base = std::env::temp_dir().join("ray_mongo_cli_crud");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project_crud(&base, port);

    assert_eq!(run(&app, &[]), EXPECTED_CRUD, "VM");
    assert_eq!(run(&app, &["--interp"]), EXPECTED_CRUD, "intérprete");
}

// --- TLS: connect_tls (cifrado desde el octeto 0, sin STARTTLS) ---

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
            // TLS desde el octeto 0: el ClientHello es lo primero que llega.
            let mut conn = rustls::ServerConnection::new(config.clone()).expect("server conn");
            let mut tls = rustls::Stream::new(&mut conn, &mut s);
            handle_stream(&mut tls);
            conn.send_close_notify();
            let _ = conn.complete_io(&mut s);
        }
    });
    port
}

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
        r#"import db/mongo;
import db/bson;

fn main() -> int {{
    // Conexión TLS completa (handshake rustls + hello + SCRAM) y un find sobre el canal cifrado.
    var c = match (mongo.connect_tls("localhost", {port}, "raylang", "secret", "test", "clientnonce123456")) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};
    print("conectado seguro");
    let filter = [bson.field("name", bson.Bson.Str("ada"))];
    match (mongo.find(c, "usuarios", filter)) {{
        Result.Ok(rows) => {{
            var i = 0;
            while (i < rows.len()) {{
                print(bson.dump_doc(rows[i]));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    mongo.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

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

const EXPECTED_TLS: &str = "conectado seguro\n\
{name: \"ada\", nota: 36}\n\
{name: \"grace\"}\n";

#[test]
fn mongo_tls_connection_and_encrypted_find() {
    let base = std::env::temp_dir().join("ray_mongo_cli_tls");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server_tls();
    let app = project_tls(&base, port);

    assert_eq!(run_tls(&app, &[]), EXPECTED_TLS, "VM");
    assert_eq!(run_tls(&app, &["--interp"]), EXPECTED_TLS, "intérprete");
}

// --- raycdc #476 y #477 (db 0.12.0) ---

fn project_with(base: &std::path::Path, main: &str) -> std::path::PathBuf {
    let db = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/db");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("ray.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndb = \"path:{}\"\n", db.display()),
    )
    .unwrap();
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

/// #476: un `Bson.Raw` que no es un documento ya no aborta el programa desde `mongo.insert` ni
/// `run_command_seq` (devuelven `Err` y no envían nada); `bson.encode_checked` y `bson.check`
/// dicen qué campo falla; `mongo.write_error` saca el primer `writeErrors` de una respuesta.
#[test]
fn mongo_a_malformed_raw_is_an_error_and_write_errors_are_reachable() {
    let base = std::env::temp_dir().join(format!("ray_mongo_raw_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let port = launch_server();
    let main = format!(
        r#"import db/mongo;
import db/bson;

fn main() -> int {{
    let good = bson.encode([bson.field("a", bson.Bson.Int(1))]);
    print(bson.is_encoded_document(good));
    print(bson.is_encoded_document(b"\x01\x02"));
    print(bson.check([bson.field("ok", bson.Bson.Raw(good))]));
    let bad = [bson.field("_id", bson.Bson.Int32(9)), bson.field("sub", bson.Bson.Doc([bson.field("inner", bson.Bson.Raw(b"\x01\x02"))]))];
    print(bson.check(bad));
    print(bson.encode_checked(bad).is_err());
    print(bson.check([bson.field("list", bson.Bson.Arr([bson.Bson.Null, bson.Bson.ObjectId(b"short")]))]));
    print(bson.encode_checked([bson.field("a", bson.Bson.Raw(good))]).unwrap().len() == bson.encode([bson.field("a", bson.Bson.Raw(good))]).len());

    let c = mongo.connect("127.0.0.1", {port}, "raylang", "secret", "test", "clientnonce123456").unwrap();
    print(mongo.insert(c, "t", [bad]));
    let cmd = [bson.field("insert", bson.Bson.Str("t"))];
    print(mongo.run_command_seq(c, cmd, "documents", [good, b"\x01\x02"]).is_ok());
    match (mongo.run_command_seq(c, cmd, "documents", [good, b"\x01\x02"])) {{
        Result.Ok(_) => print("no debería"),
        Result.Err(e) => print(e),
    }}
    // Un elemento puede traer VARIOS documentos ya concatenados (así se aceptaba en db 0.11).
    // (El servidor de juguete no entiende este insert: lo que se comprueba es que el rechazo, si
    // lo hay, no es el de la validación local.)
    let joined = match (mongo.run_command_seq(c, cmd, "documents", [good + good])) {{
        Result.Ok(_) => "sent",
        Result.Err(e) => if (e.contains("sequence")) {{ "rejected locally" }} else {{ "sent" }},
    }};
    print(joined);
    print(mongo.run_command_seq(c, cmd, "documents", [good + b"\x01"]));
    // Un elemento vacío no aporta nada a la secuencia: no es un error local.
    let with_empty = match (mongo.run_command_seq(c, cmd, "documents", [b"", good])) {{
        Result.Ok(_) => "sent",
        Result.Err(e) => if (e.contains("sequence")) {{ "rejected locally" }} else {{ "sent" }},
    }};
    print(with_empty);
    // La conexión no quedó a medias: nada se envió.
    print(mongo.find(c, "alumnos", []).is_ok());
    mongo.disconnect(c);

    let clean = [bson.field("n", bson.Bson.Int(1)), bson.field("ok", bson.Bson.Double(1.0))];
    print(mongo.write_error(clean));
    let failed = [
        bson.field("n", bson.Bson.Int(0)),
        bson.field("writeErrors", bson.Bson.Arr([bson.Bson.Doc([bson.field("index", bson.Bson.Int(0)), bson.field("errmsg", bson.Bson.Str("E11000 duplicate key"))])])),
        bson.field("ok", bson.Bson.Double(1.0))
    ];
    print(mongo.write_error(failed));
    // La respuesta del comando bulkWrite (MongoDB 8+) y un writeConcernError.
    let bulk = [
        bson.field("cursor", bson.Bson.Doc([bson.field("firstBatch", bson.Bson.Arr([
            bson.Bson.Doc([bson.field("ok", bson.Bson.Double(1.0)), bson.field("idx", bson.Bson.Int(0))]),
            bson.Bson.Doc([bson.field("ok", bson.Bson.Double(0.0)), bson.field("idx", bson.Bson.Int(1)), bson.field("errmsg", bson.Bson.Str("E11000 in bulk"))])
        ]))])),
        bson.field("nErrors", bson.Bson.Int(1)),
        bson.field("ok", bson.Bson.Double(1.0))
    ];
    print(mongo.write_error(bulk));
    let find_reply = [bson.field("cursor", bson.Bson.Doc([bson.field("firstBatch", bson.Bson.Arr([bson.Bson.Doc([bson.field("_id", bson.Bson.Int(1))])]))])), bson.field("ok", bson.Bson.Double(1.0))];
    print(mongo.write_error(find_reply));
    let concern = [bson.field("n", bson.Bson.Int(1)), bson.field("writeConcernError", bson.Bson.Doc([bson.field("errmsg", bson.Bson.Str("waiting for replication timed out"))])), bson.field("ok", bson.Bson.Double(1.0))];
    print(mongo.write_error(concern));
    // El fallo de un bulkWrite puede no venir en el primer lote de resultados: `nErrors` lo cuenta.
    let later = [
        bson.field("cursor", bson.Bson.Doc([bson.field("firstBatch", bson.Bson.Arr([bson.Bson.Doc([bson.field("ok", bson.Bson.Double(1.0)), bson.field("idx", bson.Bson.Int(0))])]))])),
        bson.field("nErrors", bson.Bson.Int(2)),
        bson.field("ok", bson.Bson.Double(1.0))
    ];
    print(mongo.write_error(later));
    0
}}
"#
    );
    let app = project_with(&base, &main);
    let expected = "true\nfalse\nResult.Ok(0)\n\
Result.Err(bson: field 'sub.inner': Raw must hold one encoded document (2 bytes given))\n\
true\n\
Result.Err(bson: field 'list.1': an ObjectId has 12 bytes, not 5)\n\
true\n\
Result.Err(mongo: bson: field 'documents.0.sub.inner': Raw must hold one encoded document (2 bytes given))\n\
false\n\
mongo: element 1 of the 'documents' sequence is not made of whole encoded documents (2 bytes given)\n\
sent\n\
Result.Err(mongo: element 0 of the 'documents' sequence is not made of whole encoded documents (17 bytes given))\n\
sent\n\
true\n\
Option.None\n\
Option.Some(mongo: E11000 duplicate key)\n\
Option.Some(mongo: E11000 in bulk)\n\
Option.None\n\
Option.Some(mongo: waiting for replication timed out)\n\
Option.Some(mongo: 2 bulkWrite operation(s) failed (not in the first batch of results))\n";
    assert_eq!(run(&app, &[]), expected, "VM");
    assert_eq!(run(&app, &["--interp"]), expected, "intérprete");
}

/// #477: contra un servidor que acepta y calla, `connect_timeout` vuelve con error en su plazo
/// (cubre el `hello`, no solo el connect de TCP); contra el servidor de juguete, conecta.
#[test]
fn mongo_connect_timeout_gives_up_on_a_silent_server() {
    let silent = TcpListener::bind("127.0.0.1:0").expect("bind");
    let silent_port = silent.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut held = Vec::new();
        for s in silent.incoming().flatten() {
            held.push(s);
        }
    });
    let port = launch_server();
    let base = std::env::temp_dir().join(format!("ray_mongo_timeout_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let main = format!(
        r#"import db/mongo;
import std/time;

fn main() -> int {{
    match (mongo.connect_timeout("127.0.0.1", {port}, "raylang", "secret", "test", "clientnonce123456", 5000)) {{
        Result.Ok(c) => {{ print("connected ${{mongo.socket(c) > 0}}"); mongo.disconnect(c); }},
        Result.Err(e) => print("no debería: " + e),
    }}
    let start = time.now();
    match (mongo.connect_auth_timeout("127.0.0.1", {silent_port}, "raylang", "secret", "admin", "test", "clientnonce123456", 300)) {{
        Result.Ok(_) => print("connected"),
        Result.Err(e) => print("error: ${{e}}"),
    }}
    let elapsed = time.now() - start;
    print("in time: ${{elapsed >= 250 && elapsed < 3000}}");
    0
}}
"#
    );
    let app = project_with(&base, &main);
    assert_eq!(run(&app, &[]), "connected true\nerror: read timeout\nin time: true\n", "VM");
}

/// raycdc #477: `connect_tls_timeout` conecta por TLS (su camino propio: `tcp_connect_timeout` +
/// `tls_upgrade`) y el plazo NO se queda en la sesión: la VM y los dos binarios nativos.
#[test]
fn mongo_connect_tls_timeout_connects_and_does_not_linger() {
    let base = std::env::temp_dir().join(format!("ray_mongo_tls_deadline_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let main = r#"import db/mongo;
import db/bson;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let c = match (mongo.connect_tls_auth_timeout("localhost", port, "raylang", "secret", "test", "test", "clientnonce123456", 400)) {
        Result.Ok(conn) => conn,
        Result.Err(e) => { print("connect: " + e); return 1; },
    };
    // Más que el plazo de conexión: si se hubiera quedado puesto, esta lectura vencería.
    time.sleep(700);
    let filter: [bson.Field] = [];
    print(mongo.find(c, "usuarios", filter).unwrap().len());
    mongo.disconnect(c);
    0
}
"#;
    let app = project_with(&base, main);
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    let port = launch_server_tls();
    let vm = Command::new(BIN).args(["run", "src/main.ray", &port.to_string()]).current_dir(&app).env("SSL_CERT_FILE", &ca).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&vm.stdout), "2\n", "VM: {}", String::from_utf8_lossy(&vm.stderr));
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
        assert_eq!(String::from_utf8_lossy(&out.stdout), "2\n", "{label}: {}", String::from_utf8_lossy(&out.stderr));
    }
    let _ = std::fs::remove_dir_all(base);
}
