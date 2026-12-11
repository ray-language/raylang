//! M53.1 — cliente MySQL (`packages/db/mysql.ray`). El cliente de raylang hace el handshake v10 +
//! auth `mysql_native_password` + COM_QUERY (texto) contra un **servidor MySQL de juguete escrito a
//! mano** (solo std, TCP plano) con scramble FIJO; la respuesta de auth esperada está PRECOMPUTADA
//! (python: SHA1(pass) XOR SHA1(scramble+SHA1(SHA1(pass))) para pass=secret) → sin cripto en Rust.
//! El servidor verifica la auth octeto a octeto y sirve un result set fijo, un OK de exec y un ERR.
//! Oráculo conductual en ambos motores (mismo stdout).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;

const BIN: &str = env!("CARGO_BIN_EXE_raylang");

/// Scramble fijo del handshake (20 octetos) y la respuesta de auth PRECOMPUTADA para pass=secret.
const SCRAMBLE: [u8; 20] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20];
const EXPECTED_AUTH: [u8; 20] = [
    179, 43, 179, 165, 131, 225, 52, 12, 10, 17, 8, 213, 139, 27, 228, 151, 129, 173, 140, 47,
];

/// Un paquete MySQL: [longitud:3 LE][secuencia:1][carga].
fn pkt(seq: u8, payload: &[u8]) -> Vec<u8> {
    let n = payload.len();
    let mut m = vec![(n & 255) as u8, ((n >> 8) & 255) as u8, ((n >> 16) & 255) as u8, seq];
    m.extend_from_slice(payload);
    m
}

fn read_pkt<S: Read>(s: &mut S) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 4];
    s.read_exact(&mut hdr).expect("header");
    let len = hdr[0] as usize | (hdr[1] as usize) << 8 | (hdr[2] as usize) << 16;
    let mut payload = vec![0u8; len];
    s.read_exact(&mut payload).expect("carga");
    (hdr[3], payload)
}

/// El handshake v10 del servidor de juguete: versión, thread id, scramble en dos partes,
/// capacidades con PLUGIN_AUTH, y el nombre del plugin.
fn handshake_v10() -> Vec<u8> {
    handshake_v10_plugin("mysql_native_password")
}

/// Como `handshake_v10` pero anunciando el plugin dado (el test TLS usa caching_sha2_password).
fn handshake_v10_plugin(plugin: &str) -> Vec<u8> {
    let mut p = vec![10u8]; // protocolo v10
    p.extend_from_slice(b"8.0.0-juguete\0");
    p.extend_from_slice(&[1, 0, 0, 0]); // thread id
    p.extend_from_slice(&SCRAMBLE[..8]); // auth-data parte 1
    p.push(0); // filler
    p.extend_from_slice(&[0x00, 0x82]); // capacidades bajas: PROTOCOL_41 | SECURE_CONNECTION
    p.push(33); // charset
    p.extend_from_slice(&[0, 0]); // estado
    p.extend_from_slice(&[0x08, 0x00]); // capacidades altas: PLUGIN_AUTH (0x00080000 >> 16)
    p.push(21); // longitud del auth-data (20 + NUL)
    p.extend_from_slice(&[0; 10]); // reservado
    p.extend_from_slice(&SCRAMBLE[8..]); // auth-data parte 2 (12 octetos)
    p.push(0); // NUL del scramble
    p.extend_from_slice(plugin.as_bytes());
    p.push(0);
    p
}

/// Un string length-encoded corto (< 251 octetos).
fn lenc(s: &str) -> Vec<u8> {
    let mut v = vec![s.len() as u8];
    v.extend_from_slice(s.as_bytes());
    v
}

/// Una definición de columna mínima (el cliente de texto se la salta; el binario lee tipo+flags).
fn col_def(name: &str) -> Vec<u8> {
    col_def_ty(name, 0xfd)
}

fn col_def_ty(name: &str, ty: u8) -> Vec<u8> {
    col_def_flags(name, ty, 0)
}

fn col_def_flags(name: &str, ty: u8, flags: u16) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&lenc("def")); // catálogo
    for _ in 0..3 {
        p.extend_from_slice(&lenc("")); // esquema, tabla, tabla original
    }
    p.extend_from_slice(&lenc(name)); // nombre
    p.extend_from_slice(&lenc(name)); // nombre original
    p.push(0x0c); // longitud del bloque fijo
    p.extend_from_slice(&[33, 0]); // charset
    p.extend_from_slice(&[255, 0, 0, 0]); // longitud de columna
    p.push(ty);
    p.extend_from_slice(&flags.to_le_bytes()); // flags (32 = UNSIGNED)
    // Decimales: 31 (sin fijar) en FLOAT/DOUBLE, como un servidor real; 0 en el resto.
    p.push(if ty == 4 || ty == 5 { 31 } else { 0 });
    p.extend_from_slice(&[0, 0]); // relleno
    p
}

const EOF: [u8; 5] = [0xfe, 0, 0, 0, 0]; // EOF clásico: marcador + warnings + estado

/// Atiende una sesión completa: handshake, auth verificada, y comandos hasta COM_QUIT.
fn handle(mut s: TcpStream) {
    s.write_all(&pkt(0, &handshake_v10())).unwrap();
    let (_seq, resp) = read_pkt(&mut s);
    // HandshakeResponse41: capacidades(4) + max(4) + charset(1) + reservado(23) + user NUL + auth.
    // #398: el cliente pide utf8mb4 (45), no utf8mb3 (33).
    assert_eq!(resp[8], 45, "charset del HandshakeResponse41");
    let mut i = 4 + 4 + 1 + 23;
    let user_start = i;
    while resp[i] != 0 {
        i += 1;
    }
    let user = String::from_utf8_lossy(&resp[user_start..i]).into_owned();
    i += 1;
    let auth_len = resp[i] as usize;
    i += 1;
    let auth = &resp[i..i + auth_len];
    if user != "raylang" || auth != EXPECTED_AUTH {
        let mut err = vec![0xffu8, 0x15, 0x04]; // ERR + código 1045
        err.extend_from_slice(b"#28000acceso denegado");
        s.write_all(&pkt(2, &err)).unwrap();
        return;
    }
    s.write_all(&pkt(2, &[0x00, 0, 0, 0, 0, 0, 0])).unwrap(); // OK
    command_phase(&mut s);
}

/// La fase de comandos (COM_QUERY/COM_QUIT), genérica sobre el flujo (TCP plano o rustls::Stream).
fn command_phase<S: Read + Write>(s: &mut S) {
    let mut prep_sql = String::new();
    let mut prep_nparams = 0usize;
    loop {
        let mut hdr = [0u8; 4];
        if s.read_exact(&mut hdr).is_err() {
            return; // el cliente cerró
        }
        let len = hdr[0] as usize | (hdr[1] as usize) << 8 | (hdr[2] as usize) << 16;
        let mut payload = vec![0u8; len];
        s.read_exact(&mut payload).unwrap();
        match payload.first() {
            Some(1) => return, // COM_QUIT
            Some(0x0e) => {
                // COM_PING (raycdc #401, vía `mysql.command`): un OK.
                s.write_all(&pkt(1, &[0x00, 0, 0, 0, 0, 0, 0])).unwrap();
                let _ = s.flush();
            }
            Some(0x12) => {
                // COM_BINLOG_DUMP de juguete: tres "eventos" (0x00 + un octeto) y un EOF.
                for (seq, n) in [(1u8, 7u8), (2, 8), (3, 9)] {
                    s.write_all(&pkt(seq, &[0x00, n])).unwrap();
                }
                s.write_all(&pkt(4, &EOF)).unwrap();
                let _ = s.flush();
            }
            Some(0x7f) => {
                let mut err = vec![0xffu8, 0x17, 0x04];
                err.extend_from_slice(b"#08S01comando desconocido");
                s.write_all(&pkt(1, &err)).unwrap();
                let _ = s.flush();
            }
            Some(0x16) => {
                // COM_STMT_PREPARE: id fijo 7; nº de params = los '?' del SQL; 0 columnas en el
                // prepare (las reales van en la respuesta al execute).
                prep_sql = String::from_utf8_lossy(&payload[1..]).into_owned();
                prep_nparams = prep_sql.bytes().filter(|b| *b == b'?').count();
                let mut ok = vec![0u8, 7, 0, 0, 0, 0, 0];
                ok.push(prep_nparams as u8);
                ok.push(0);
                ok.extend_from_slice(&[0, 0, 0]); // filler + warnings
                s.write_all(&pkt(1, &ok)).unwrap();
                let mut seq = 2u8;
                for _ in 0..prep_nparams {
                    s.write_all(&pkt(seq, &col_def("?"))).unwrap();
                    seq += 1;
                }
                if prep_nparams > 0 {
                    s.write_all(&pkt(seq, &EOF)).unwrap();
                }
                let _ = s.flush();
            }
            Some(0x17) => {
                // COM_STMT_EXECUTE: [id:4][flags][iter:4][bitmap][bound][tipos][valores lenc].
                let id = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
                assert_eq!(id, 7, "stmt id");
                let mut params: Vec<String> = Vec::new();
                if prep_nparams > 0 {
                    let bitmap = 1 + 4 + 1 + 4;
                    let mut i = bitmap + (prep_nparams + 7) / 8;
                    assert_eq!(payload[i], 1, "new-params-bound");
                    i += 1 + prep_nparams * 2; // tipos (2 por parámetro)
                    for k in 0..prep_nparams {
                        // Un parámetro NULL marca su bit y no lleva valor.
                        if payload[bitmap + k / 8] >> (k % 8) & 1 == 1 {
                            params.push("<NULL>".to_string());
                            continue;
                        }
                        let l = payload[i] as usize; // lenc corto (los tests no pasan de 250)
                        i += 1;
                        params.push(String::from_utf8_lossy(&payload[i..i + l]).into_owned());
                        i += l;
                    }
                }
                if prep_sql.starts_with("BOOM") {
                    let mut err = vec![0xffu8, 0x7a, 0x04];
                    err.extend_from_slice(b"#42S02la tabla no existe");
                    s.write_all(&pkt(1, &err)).unwrap();
                } else if prep_sql.starts_with("WIDE") {
                    // #399/#400: BIGINT UNSIGNED en el tope, un BLOB que no es UTF-8 y un NULL.
                    s.write_all(&pkt(1, &[3])).unwrap();
                    s.write_all(&pkt(2, &col_def_flags("n", 8, 32))).unwrap(); // LONGLONG UNSIGNED
                    s.write_all(&pkt(3, &col_def_ty("b", 0xfc))).unwrap(); // BLOB
                    s.write_all(&pkt(4, &col_def("s"))).unwrap();
                    s.write_all(&pkt(5, &EOF)).unwrap();
                    let mut f = vec![0u8, 0b0001_0000]; // la 3.ª columna (bit 4) es NULL
                    f.extend_from_slice(&u64::MAX.to_le_bytes());
                    f.extend_from_slice(&[2, 0xff, 0x00]);
                    s.write_all(&pkt(6, &f)).unwrap();
                    s.write_all(&pkt(7, &EOF)).unwrap();
                } else if prep_sql.starts_with("FRAC") {
                    // raycdc #467: el texto de DOUBLE/FLOAT y la fracción de DATETIME(n)/TIME(n)
                    // deben salir como en el protocolo de texto.
                    let with_decimals = |name: &str, ty: u8, decimals: u8| {
                        let mut d = col_def_ty(name, ty);
                        let at = d.len() - 3;
                        d[at] = decimals;
                        d
                    };
                    s.write_all(&pkt(1, &[8])).unwrap();
                    s.write_all(&pkt(2, &with_decimals("d", 5, 31))).unwrap(); // DOUBLE
                    s.write_all(&pkt(3, &with_decimals("f", 4, 31))).unwrap(); // FLOAT
                    s.write_all(&pkt(4, &with_decimals("dt3", 12, 3))).unwrap(); // DATETIME(3)
                    s.write_all(&pkt(5, &with_decimals("t6", 11, 6))).unwrap(); // TIME(6)
                    s.write_all(&pkt(6, &with_decimals("d2", 5, 2))).unwrap(); // DOUBLE(10,2)
                    // Revisión de 1.27.111: un double >= 1e15 con fracción va en decimal, y el cero
                    // negativo conserva el signo (DOUBLE y FLOAT).
                    s.write_all(&pkt(7, &with_decimals("big", 5, 31))).unwrap();
                    s.write_all(&pkt(8, &with_decimals("nz", 5, 31))).unwrap();
                    s.write_all(&pkt(9, &with_decimals("nzf", 4, 31))).unwrap();
                    s.write_all(&pkt(10, &EOF)).unwrap();
                    let mut f = vec![0u8, 0, 0];
                    f.extend_from_slice(&2.5e-300f64.to_le_bytes());
                    f.extend_from_slice(&(-3.4e38f32).to_le_bytes());
                    f.extend_from_slice(&[11, 0xE8, 0x07, 2, 29, 12, 34, 56]);
                    f.extend_from_slice(&789_000u32.to_le_bytes());
                    f.extend_from_slice(&[8, 1, 0, 0, 0, 0, 12, 0, 0]); // -12:00:00, sin microsegundos
                    f.extend_from_slice(&1234.5f64.to_le_bytes());
                    f.extend_from_slice(&1000000000000000.5f64.to_le_bytes());
                    f.extend_from_slice(&(-0.0f64).to_le_bytes());
                    f.extend_from_slice(&(-0.0f32).to_le_bytes());
                    s.write_all(&pkt(11, &f)).unwrap();
                    s.write_all(&pkt(12, &EOF)).unwrap();
                } else if prep_sql.starts_with("NULLS") {
                    // OK con tantas filas afectadas como parámetros NULL llegaron.
                    let nulls = params.iter().filter(|p| *p == "<NULL>").count() as u8;
                    s.write_all(&pkt(1, &[0x00, nulls, 0, 0, 0, 0, 0])).unwrap();
                } else if prep_sql.starts_with("SELECT") {
                    // Result set BINARIO: 4 columnas que ejercitan la decodificación por tipo.
                    s.write_all(&pkt(1, &[4])).unwrap();
                    s.write_all(&pkt(2, &col_def_ty("name", 0xfd))).unwrap(); // VAR_STRING
                    s.write_all(&pkt(3, &col_def_ty("nota", 8))).unwrap(); // LONGLONG
                    s.write_all(&pkt(4, &col_def_ty("media", 5))).unwrap(); // DOUBLE
                    s.write_all(&pkt(5, &col_def_ty("creado", 12))).unwrap(); // DATETIME
                    s.write_all(&pkt(6, &EOF)).unwrap();
                    // Fila 1: eco del primer parámetro + -5 + 2.5 + 2026-07-09 12:34:56.
                    let echo = params.first().cloned().unwrap_or_default();
                    let mut f1 = vec![0u8, 0]; // header + bitmap (sin NULLs)
                    f1.extend_from_slice(&lenc(&echo));
                    f1.extend_from_slice(&(-5i64).to_le_bytes());
                    f1.extend_from_slice(&2.5f64.to_le_bytes());
                    f1.extend_from_slice(&[7, 0xEA, 0x07, 7, 9, 12, 34, 56]);
                    s.write_all(&pkt(7, &f1)).unwrap();
                    // Fila 2: nota y media NULL (bits 3 y 4 del bitmap) + datetime cero (len 0).
                    let mut f2 = vec![0u8, 0b0001_1000];
                    f2.extend_from_slice(&lenc("fixes"));
                    f2.push(0); // DATETIME len 0
                    s.write_all(&pkt(8, &f2)).unwrap();
                    s.write_all(&pkt(9, &EOF)).unwrap();
                } else {
                    // INSERT/UPDATE/…: OK con 4 filas afectadas.
                    s.write_all(&pkt(1, &[0x00, 4, 0, 0, 0, 0, 0])).unwrap();
                }
                let _ = s.flush();
            }
            Some(0x19) => {} // COM_STMT_CLOSE: sin respuesta
            Some(3) => {
                let sql = String::from_utf8_lossy(&payload[1..]).into_owned();
                if sql.starts_with("SELECT") {
                    // Result set: 2 columnas, 2 filas (la segunda con un NULL).
                    s.write_all(&pkt(1, &[2])).unwrap();
                    s.write_all(&pkt(2, &col_def("name"))).unwrap();
                    s.write_all(&pkt(3, &col_def("nota"))).unwrap();
                    s.write_all(&pkt(4, &EOF)).unwrap();
                    let mut row1 = lenc("ada");
                    row1.extend_from_slice(&lenc("36"));
                    s.write_all(&pkt(5, &row1)).unwrap();
                    let mut row2 = lenc("grace");
                    row2.push(0xfb); // NULL
                    s.write_all(&pkt(6, &row2)).unwrap();
                    s.write_all(&pkt(7, &EOF)).unwrap();
                } else if sql.starts_with("BINCOLS") {
                    // ray-sublime #583: una columna BINARIA (charset 63, tipo STRING) con una celda
                    // que resulta ser texto legible, una de texto (charset 33) y un entero (charset
                    // 63, pero numérico). Solo la primera sale en hexadecimal, en las dos filas.
                    let binary = |name: &str, ty: u8, charset: u8| {
                        let mut d = col_def_ty(name, ty);
                        let at = d.len() - 12; // el bloque fijo: [0x0c][charset:2][longitud:4][tipo]…
                        d[at] = charset;
                        d
                    };
                    s.write_all(&pkt(1, &[3])).unwrap();
                    s.write_all(&pkt(2, &binary("id", 0xfe, 63))).unwrap();
                    s.write_all(&pkt(3, &binary("name", 0xfd, 33))).unwrap();
                    s.write_all(&pkt(4, &binary("n", 3, 63))).unwrap();
                    s.write_all(&pkt(5, &EOF)).unwrap();
                    let mut row1 = vec![4u8, 0xff, 0xfe, 0x01, 0x02];
                    row1.extend_from_slice(&lenc("ada"));
                    row1.extend_from_slice(&lenc("7"));
                    s.write_all(&pkt(6, &row1)).unwrap();
                    let mut row2 = lenc("abcd");
                    row2.extend_from_slice(&lenc("grace"));
                    row2.extend_from_slice(&lenc("8"));
                    s.write_all(&pkt(7, &row2)).unwrap();
                    s.write_all(&pkt(8, &EOF)).unwrap();
                } else if sql.starts_with("RAW") {
                    // #399: una celda vacía, un NULL y un binario que no es UTF-8, por texto.
                    s.write_all(&pkt(1, &[3])).unwrap();
                    for (i, name) in ["e", "n", "b"].iter().enumerate() {
                        s.write_all(&pkt(2 + i as u8, &col_def(name))).unwrap();
                    }
                    s.write_all(&pkt(5, &EOF)).unwrap();
                    s.write_all(&pkt(6, &[0, 0xfb, 2, 0xff, 0x41])).unwrap();
                    s.write_all(&pkt(7, &EOF)).unwrap();
                } else if sql.starts_with("TRUNC") {
                    // M77: fila MALFORMADA — el string length-encoded declara 200 octetos pero el
                    // paquete solo trae 3. El cliente endurecido debe devolver Err, no reventar.
                    s.write_all(&pkt(1, &[1])).unwrap(); // 1 columna
                    s.write_all(&pkt(2, &col_def("x"))).unwrap();
                    s.write_all(&pkt(3, &EOF)).unwrap();
                    s.write_all(&pkt(4, &[200, b'a', b'b', b'c'])).unwrap(); // lenc=200, solo 3 octetos
                    s.write_all(&pkt(5, &EOF)).unwrap();
                } else if sql.starts_with("INSERT") {
                    // OK con 3 filas afectadas.
                    s.write_all(&pkt(1, &[0x00, 3, 0, 0, 0, 0, 0])).unwrap();
                } else {
                    let mut err = vec![0xffu8, 0x7a, 0x04]; // código 1146
                    err.extend_from_slice(b"#42S02la tabla no existe");
                    s.write_all(&pkt(1, &err)).unwrap();
                }
            }
            _ => return,
        }
    }
}

/// Lanza el servidor de juguete en un puerto efímero; atiende conexiones en serie (una por motor).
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

/// Crea el proyecto cliente (path-dep a packages/db) y devuelve su raíz.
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
        r#"import db/mysql;

fn main() -> int {{
    var c = match (mysql.connect("127.0.0.1", {port}, "raylang", "secret", "demo")) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};
    match (mysql.query(c, "SELECT name, nota FROM alumnos", [])) {{
        Result.Ok(rows) => {{
            var i = 0;
            while (i < rows.len()) {{
                print(rows[i].join("|"));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    match (mysql.exec(c, "INSERT INTO alumnos VALUES (1)", [])) {{
        Result.Ok(n) => {{ print("afectadas: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    match (mysql.query(c, "BOOM", [])) {{
        Result.Ok(_) => {{ print("no debería"); }},
        Result.Err(e) => {{ print(e); }},
    }}
    // raycdc #401: comandos crudos sobre la sesión autenticada.
    let _ = mysql.command(c, b"\x0e");
    let pong = mysql.next_packet(c).unwrap();
    print("ping ${{pong[0]}} ${{mysql.packet_error(pong).is_none()}}");
    let _ = mysql.command(c, b"\x12dump");
    var events = "";
    while (true) {{
        let p = mysql.next_packet(c).unwrap();
        if (p[0] == 254) {{ break; }}
        events = events + to_string(p[1]) + " ";
    }}
    print("events " + events.trim());
    let _ = mysql.command(c, b"\x7f");
    print(mysql.packet_error(mysql.next_packet(c).unwrap()));
    print(mysql.command(c, b""));
    // La sesión sigue en su sitio tras los comandos crudos.
    print(mysql.query(c, "SELECT", []).is_ok());
    // M77: una fila con un length-encoded truncado se rechaza como valor, sin reventar el cliente.
    match (mysql.query(c, "TRUNC", [])) {{
        Result.Ok(_) => {{ print("no debería (trunc)"); }},
        Result.Err(_) => {{ print("trunc rechazado"); }},
    }}
    mysql.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

fn run(app: &std::path::Path, flags: &[&str]) -> (String, i32) {
    let mut args = vec!["run"];
    args.extend_from_slice(flags);
    let out = Command::new(BIN).args(&args).current_dir(app).output().expect("lanza el binary");
    assert!(
        out.status.success(),
        "runs sin error\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.code().unwrap_or(-1))
}

const EXPECTED: &str = "ada|36\ngrace|\nafectadas: 3\nmysql: la tabla no existe\nping 0 true\nevents 7 8 9\nOption.Some(mysql: comando desconocido)\nResult.Err(mysql: a command needs at least its command byte)\ntrue\ntrunc rechazado\n";

#[test]
fn mysql_handshake_query_exec_y_error() {
    let base = std::env::temp_dir().join("ray_mysql_cli");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project(&base, port);

    // VM (motor de producto) e intérprete (oráculo): mismo stdout exacto.
    let (out_vm, _) = run(&app, &[]);
    assert_eq!(out_vm, EXPECTED, "VM");
    let (out_interp, _) = run(&app, &["--interp"]);
    assert_eq!(out_interp, EXPECTED, "intérprete");
}

#[test]
fn mysql_password_incorrect_da_error_claro() {
    let base = std::env::temp_dir().join("ray_mysql_cli_badpw");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project(&base, port);
    // Reescribe el main con una contraseña equivocada → el servidor rechaza con su ERR.
    let main = std::fs::read_to_string(app.join("src/main.ray")).unwrap();
    std::fs::write(app.join("src/main.ray"), main.replace("\"secret\"", "\"mala\"")).unwrap();
    let out = Command::new(BIN).args(["run"]).current_dir(&app).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("acceso denegado"), "ERR del servidor visible:\n{stdout}");
    assert_eq!(out.status.code(), Some(1), "el program sale con 1");
}

// --- TLS: connect_tls (SSLRequest → tls_upgrade → full-path de caching_sha2) ---

/// Atiende una sesión TLS con `caching_sha2_password` forzando el **full-path**: handshake en
/// claro → SSLRequest (verificado octeto a octeto) → TLS → respuesta completa cifrada →
/// AuthMoreData(full auth) → contraseña EN CLARO por el canal cifrado (verificada) → OK → comandos.
fn handle_tls(mut s: TcpStream, config: std::sync::Arc<rustls::ServerConfig>) {
    s.write_all(&pkt(0, &handshake_v10_plugin("caching_sha2_password"))).unwrap();
    // SSLRequest: el prefijo de la respuesta (32 octetos), con CLIENT_SSL encendido.
    let (_seq, ssl_req) = read_pkt(&mut s);
    assert_eq!(ssl_req.len(), 32, "length del SSLRequest");
    let caps = u32::from_le_bytes([ssl_req[0], ssl_req[1], ssl_req[2], ssl_req[3]]);
    assert_ne!(caps & 2048, 0, "CLIENT_SSL must estar encendido");
    // El mismo socket sube a TLS; el resto de la sesión va cifrado.
    let mut conn = rustls::ServerConnection::new(config).expect("server conn");
    let mut tls = rustls::Stream::new(&mut conn, &mut s);
    let (_seq2, resp) = read_pkt(&mut tls);
    let mut i = 32; // capacidades(4) + max(4) + charset(1) + reservado(23)
    let user_start = i;
    while resp[i] != 0 {
        i += 1;
    }
    let user = String::from_utf8_lossy(&resp[user_start..i]).into_owned();
    // Full auth: se ignora la respuesta al scramble (la caché está "fría") y se exige la
    // contraseña en claro — solo posible porque el canal ya es TLS.
    tls.write_all(&pkt(3, &[1, 4])).unwrap(); // AuthMoreData + full-auth
    let (_seq3, pw) = read_pkt(&mut tls);
    if user != "raylang" || pw != b"secret\0" {
        let mut err = vec![0xffu8, 0x15, 0x04];
        err.extend_from_slice(b"#28000acceso denegado");
        tls.write_all(&pkt(5, &err)).unwrap();
        return;
    }
    tls.write_all(&pkt(5, &[0x00, 0, 0, 0, 0, 0, 0])).unwrap(); // OK
    command_phase(&mut tls);
    conn.send_close_notify();
    let _ = conn.complete_io(&mut s);
}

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
        for s in listener.incoming().flatten() {
            handle_tls(s, config.clone());
        }
    });
    port
}

/// Cliente TLS: conexión buena (full-path completo) + contraseña mala (ERR sobre el canal cifrado).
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
        r#"import db/mysql;

fn main() -> int {{
    var c = match (mysql.connect_tls("localhost", {port}, "raylang", "secret", "")) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};
    print("conectado seguro");
    match (mysql.query(c, "SELECT name, nota FROM alumnos", [])) {{
        Result.Ok(rows) => {{
            var i = 0;
            while (i < rows.len()) {{
                print(rows[i].join("|"));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    mysql.disconnect(c);
    // Contraseña mala: el full-path la manda por TLS y el servidor la rechaza.
    match (mysql.connect_tls("localhost", {port}, "raylang", "malaclave", "")) {{
        Result.Ok(_) => {{ print("no debería"); return 1; }},
        Result.Err(e) => {{ print(e); }},
    }}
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

const EXPECTED_TLS: &str = "conectado seguro\nada|36\ngrace|\nmysql: acceso denegado\n";

#[test]
fn mysql_tls_full_path_caching_sha2() {
    let base = std::env::temp_dir().join("ray_mysql_cli_tls");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server_tls();
    let app = project_tls(&base, port);

    assert_eq!(run_tls(&app, &[]), EXPECTED_TLS, "VM");
    assert_eq!(run_tls(&app, &["--interp"]), EXPECTED_TLS, "intérprete");
}

// --- Protocolo binario (prepared statements) ---

/// Cliente del protocolo binario: SELECT con parámetro (eco + tipos LONGLONG/DOUBLE/DATETIME +
/// NULLs por bitmap), INSERT con parámetro, y un error del servidor en el execute.
fn project_binary(base: &std::path::Path, port: u16) -> std::path::PathBuf {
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
        r#"import db/mysql;

fn main() -> int {{
    var c = match (mysql.connect("127.0.0.1", {port}, "raylang", "secret", "demo")) {{
        Result.Ok(conn) => conn,
        Result.Err(e) => {{ print(e); return 1; }},
    }};
    // SELECT preparado: el servidor devuelve el parámetro como primera celda (el binding fluye)
    // y tipos binarios de verdad (LONGLONG con signo, DOUBLE, DATETIME, NULLs por bitmap).
    match (mysql.query(c, "SELECT name, nota, media, creado FROM t WHERE name = ?", ["echo"])) {{
        Result.Ok(rows) => {{
            var i = 0;
            while (i < rows.len()) {{
                print(rows[i].join("|"));
                i = i + 1;
            }}
        }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    // INSERT preparado.
    match (mysql.exec(c, "INSERT INTO t (name) VALUES (?)", ["x"])) {{
        Result.Ok(n) => {{ print("afectadas: " + to_string(n)); }},
        Result.Err(e) => {{ print(e); return 1; }},
    }}
    // Error del servidor en el execute → valor.
    match (mysql.query(c, "BOOM ?", ["x"])) {{
        Result.Ok(_) => {{ print("no debería"); }},
        Result.Err(e) => {{ print(e); }},
    }}
    mysql.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

const EXPECTED_BIN: &str = "echo|-5|2.5|2026-07-09 12:34:56\n\
fixes|||0000-00-00 00:00:00\n\
afectadas: 4\n\
mysql: la tabla no existe\n";

#[test]
fn mysql_protocol_binary_prepared() {
    let base = std::env::temp_dir().join("ray_mysql_cli_bin");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project_binary(&base, port);

    let (out_vm, _) = run(&app, &[]);
    assert_eq!(out_vm, EXPECTED_BIN, "VM");
    let (out_interp, _) = run(&app, &["--interp"]);
    assert_eq!(out_interp, EXPECTED_BIN, "intérprete");
}

/// #399/#400: `query_opt` distingue NULL de `""`, `query_bytes` entrega un binario, `query`
/// rechaza lo que no es UTF-8 en vez de dar `""`, un parámetro `None` viaja como NULL y un
/// BIGINT UNSIGNED ≥ 2^63 sale con su texto decimal en vez de abortar el programa.
fn project_cells(base: &std::path::Path, port: u16) -> std::path::PathBuf {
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
        r#"import db/mysql;

fn main() -> int {{
    let c = mysql.connect("127.0.0.1", {port}, "raylang", "secret", "demo").unwrap();
    print(mysql.query_opt(c, "SELECT name, nota FROM t", []));
    print(mysql.query_bytes(c, "RAW", []));
    print(mysql.query(c, "RAW", []));
    print(mysql.query_bytes(c, "WIDE ?", ["x"]));
    print(mysql.query(c, "WIDE ?", ["x"]));
    print(mysql.exec_opt(c, "NULLS ? ? ?", [Option.None, Option.Some("a"), Option.None]));
    print(mysql.exec(c, "NULLS ? ?", ["a", ""]));
    print(mysql.query(c, "FRAC ?", ["x"]));
    mysql.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    app
}

const EXPECTED_CELLS: &str = "Result.Ok([[Option.Some(ada), Option.Some(36)], [Option.Some(grace), Option.None]])\n\
Result.Ok([[Option.Some(), Option.None, Option.Some(ff41)]])\n\
Result.Err(mysql: row 1, column 3 is not valid UTF-8 (a binary value); read it with query_bytes)\n\
Result.Ok([[Option.Some(3138343436373434303733373039353531363135), Option.Some(ff00), Option.None]])\n\
Result.Err(mysql: row 1, column 2 is not valid UTF-8 (a binary value); read it with query_bytes)\n\
Result.Ok(2)\n\
Result.Ok(0)\n\
Result.Ok([[2.5e-300, -3.4e38, 2024-02-29 12:34:56.789, -12:00:00.000000, 1234.50, 1000000000000000.5, -0, -0]])\n";

#[test]
fn mysql_null_binary_and_unsigned_cells() {
    let base = std::env::temp_dir().join("ray_mysql_cli_cells");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let port = launch_server();
    let app = project_cells(&base, port);

    let (out_vm, _) = run(&app, &[]);
    assert_eq!(out_vm, EXPECTED_CELLS, "VM");
    let (out_interp, _) = run(&app, &["--interp"]);
    assert_eq!(out_interp, EXPECTED_CELLS, "intérprete");
}

// --- ray-sublime #583 (db 0.12.0): query_rows / pool_query_rows ---

/// `query_rows` por los dos caminos (texto sin parámetros, preparado con ellos), una sentencia sin
/// result set (que con `query` es un error) y el error del servidor; el pool al final.
#[test]
fn mysql_query_rows_gives_the_column_names() {
    let base = std::env::temp_dir().join(format!("ray_mysql_rows_cli_{}", std::process::id()));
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
        r#"import db/mysql;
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
    let c = mysql.connect("127.0.0.1", {port}, "raylang", "secret", "demo").unwrap();
    show("text", mysql.query_rows(c, "SELECT name, nota FROM alumnos", []));
    show("prepared", mysql.query_rows(c, "SELECT name, nota, media, creado FROM t WHERE name = ?", ["echo"]));
    // ray-sublime #585: el tipo de cada columna, del código de tipo de su definición.
    print("types: ${{mysql.query_rows(c, "SELECT name, nota, media, creado FROM t WHERE name = ?", ["echo"]).unwrap().types.join(",")}}");
    print("text types: ${{mysql.query_rows(c, "SELECT name, nota FROM alumnos", []).unwrap().types.join(",")}}");
    show("no result set", mysql.query_rows(c, "INSERT INTO alumnos VALUES (1)", []));
    show("no result set, prepared", mysql.query_rows(c, "INSERT INTO t (name) VALUES (?)", ["x"]));
    show("error", mysql.query_rows(c, "BOOM", []));
    // Una columna binaria sale SIEMPRE en hexadecimal (se decide por la columna, no por la celda);
    // `query_opt` sigue dando error ante la celda que no es UTF-8.
    show("binary", mysql.query_rows(c, "BINCOLS", []));
    print(mysql.query_opt(c, "BINCOLS", []).is_err());
    // `query` no cambia: una sentencia sin filas sigue siendo un error ahí.
    print(mysql.query(c, "INSERT INTO alumnos VALUES (1)", []));
    mysql.disconnect(c);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), main).unwrap();
    let expected = "text: [name, nota] 2 row(s)\n  ada|36\n  grace|NULL\nprepared: [name, nota, media, creado] 2 row(s)\n  echo|-5|2.5|2026-07-09 12:34:56\n  fixes|NULL|NULL|0000-00-00 00:00:00\ntypes: varchar,bigint,double,datetime\ntext types: varchar,varchar\nno result set: [] 0 row(s)\nno result set, prepared: [] 0 row(s)\nerror: error: mysql: la tabla no existe\nbinary: [id, name, n] 2 row(s)\n  0xfffe0102|ada|7\n  0x61626364|grace|8\ntrue\nResult.Err(mysql: the query returns no rows; use exec)\n";
    let (out_vm, _) = run(&app, &[]);
    assert_eq!(out_vm, expected, "VM");
    let (out_interp, _) = run(&app, &["--interp"]);
    assert_eq!(out_interp, expected, "intérprete");

    let pool_main = format!(
        r#"import db/mysql;

fn main() -> int {{
    let p = mysql.pool("127.0.0.1", {port}, "raylang", "secret", "demo", 1);
    match (mysql.pool_query_rows(p, "SELECT name, nota FROM alumnos", [])) {{
        Result.Ok(rows) => print("${{rows.columns.join(",")}} ${{rows.rows.len()}} ${{rows.rows[1][1].is_none()}}"),
        Result.Err(e) => print(e),
    }}
    mysql.pool_close(p);
    0
}}
"#
    );
    std::fs::write(app.join("src/main.ray"), pool_main).unwrap();
    let (out_pool, _) = run(&app, &[]);
    assert_eq!(out_pool, "name,nota 2 true\n", "pool, VM");
}
