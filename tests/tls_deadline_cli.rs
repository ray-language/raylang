//! Los plazos de un socket sobreviven a `net.tls_upgrade` (IDEAS, «Nativo: los plazos de un socket
//! no sobreviven a tls_upgrade»; visto en la revisión de db 0.12.0, DESIGN §533). El plazo es del
//! HANDLE, y el handle conserva su número al subir a TLS. La VM lo cumplía; el binario nativo no:
//! con fibras borraba los plazos al subir y la escritura que conduce el handshake esperaba sin
//! plazo; sin fibras `set_read_timeout` no alcanzaba un handle TLS. Los tres motores deben dar la
//! MISMA salida.
#![cfg(feature = "net-tls")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

const BIN: &str = env!("CARGO_BIN_EXE_ray");

/// Acepta conexiones TCP y no dice nada nunca: el handshake TLS del cliente no recibe respuesta.
fn launch_silent_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let mut held = Vec::new();
        for s in listener.incoming().flatten() {
            held.push(s);
        }
    });
    port
}

/// Servidor TLS: completa el handshake, lee una línea y contesta `pong` tras `delay`.
fn launch_slow_tls_server(delay: Duration) -> u16 {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(include_bytes!("fixtures/tls_cert.pem")).collect::<Result<_, _>>().expect("certificado de prueba");
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/tls_key.pem")).expect("clave de prueba");
    let config = Arc::new(rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(certs, key).expect("config"));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut sock in listener.incoming().flatten() {
            let config = config.clone();
            thread::spawn(move || {
                let Ok(mut conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::Stream::new(&mut conn, &mut sock);
                let mut buf = [0u8; 64];
                if tls.read(&mut buf).is_err() {
                    return;
                }
                thread::sleep(delay);
                let _ = tls.write_all(b"pong");
                let _ = tls.flush();
                // Mantener la conexión hasta que el cliente cierre.
                let _ = tls.read(&mut buf);
            });
        }
    });
    port
}

/// El plazo puesto ANTES de subir a TLS acota el handshake: contra un servidor que calla, el
/// programa falla en ese plazo en vez de esperar para siempre. Se imprimen por separado la
/// escritura y la lectura, porque AHÍ los motores difieren (y la prueba lo dice, no lo esconde):
/// la VM encola el texto y devuelve `Ok`, y es la lectura la que vence; el binario nativo conduce
/// el handshake en la escritura, que es la que vence. El plazo de escritura, puesto también, no
/// cambia nada: lo que se espera es al peer.
const SILENT: &str = r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let h = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(h, 800);
    net.set_write_timeout(h, 30000);
    print(net.tls_upgrade(h, "localhost").is_ok());
    let start = time.now();
    let wrote = net.socket_write(h, "ping\n");
    print("write: ${wrote}");
    if (wrote.is_ok()) {
        print("read: ${net.socket_read(h)}");
    }
    let elapsed = time.now() - start;
    print("in time: ${elapsed >= 700 && elapsed < 10000}");
    close(h);
    0
}
"#;

/// Tras subir a TLS el plazo se puede QUITAR (la lectura espera la respuesta lenta) y PONER (la
/// lectura vence): `set_read_timeout` alcanza un handle TLS. Los plazos van holgados: el servidor
/// contesta a los 3 s y la prueba corre junto a compilaciones nativas.
const ADJUST: &str = r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    // 1. Plazo puesto antes de subir, quitado después: la respuesta tarda más que el plazo.
    let a = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(a, 1500);
    let _ = net.tls_upgrade(a, "localhost").unwrap();
    let _ = net.socket_write(a, "ping\n").unwrap();
    net.set_read_timeout(a, 0);
    let start = time.now();
    print(net.socket_read(a));
    print("waited: ${time.now() - start >= 2000}");
    close(a);
    // 2. Sin plazo al subir, puesto después: la lectura vence.
    let b = net.tcp_connect("localhost", port).unwrap();
    let _ = net.tls_upgrade(b, "localhost").unwrap();
    let _ = net.socket_write(b, "ping\n").unwrap();
    net.set_read_timeout(b, 800);
    let again = time.now();
    print(net.socket_read(b));
    print("gave up: ${time.now() - again < 2500}");
    close(b);
    // 3. Plazo puesto antes de subir y dejado: sigue valiendo tras el handshake.
    let c = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(c, 1500);
    let _ = net.tls_upgrade(c, "localhost").unwrap();
    let _ = net.socket_write(c, "ping\n").unwrap();
    print(net.socket_read(c));
    close(c);
    0
}
"#;

/// El caso real que destapó todo: una petición HTTPS con plazo contra un servidor que acepta el
/// TCP y no contesta al handshake. El cliente pone el plazo de lectura antes de cada lectura; en
/// un binario nativo el handshake ocurre en la escritura de la petición, así que `net/http` lo
/// deja puesto antes de escribir.
const HTTP: &str = r#"import net/http;
import std/time;

fn main() -> int {
    let start = time.now();
    let headers: Map<string, string> = Map.new();
    let r = http.request_bytes("GET", "https://localhost:${args()[0]}/", b"", headers, 1500);
    let elapsed = time.now() - start;
    print("failed: ${r.is_err()}");
    print("in time: ${elapsed >= 1000 && elapsed < 12000}");
    0
}
"#;

/// Un cliente que escribe y cierra SIN leer. En el binario nativo la escritura conduce el
/// handshake, así que los datos llegan.
const WRITE_ONLY: &str = r#"import std/net;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let h = net.tls_connect("localhost", port).unwrap();
    print(net.socket_write(h, "hello from a write-only client\n"));
    close(h);
    0
}
"#;

fn workdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ray_tls_deadline_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// La salida del programa en cada motor: VM, nativo con fibras y nativo sin fibras. Un proceso que
/// no termina en 60 s se da por colgado (es justo el fallo que se prueba).
fn outputs(tag: &str, source: &str, port: u16) -> Vec<(String, String)> {
    let dir = workdir(tag);
    // Un proyecto con el paquete `net` por ruta, para el programa que usa `net/http`.
    let net = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/net");
    std::fs::write(dir.join("ray.toml"), format!("[package]\nname = \"probe\"\nversion = \"0.1.0\"\n\n[dependencies]\nnet = \"path:{}\"\n", net.display())).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let src = dir.join("src/main.ray");
    std::fs::write(&src, source).unwrap();
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    let run = |label: &str, mut command: Command| -> (String, String) {
        let mut child = command
            .arg(port.to_string())
            .env("SSL_CERT_FILE", &ca)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("lanza el programa");
        let started = std::time::Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if started.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                let _ = child.wait();
                return (label.to_string(), "HUNG (killed after 60 s)\n".to_string());
            }
            thread::sleep(Duration::from_millis(50));
        }
        let out = child.wait_with_output().unwrap();
        (label.to_string(), String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let mut all = Vec::new();
    let mut vm = Command::new(BIN);
    vm.arg("run").arg("src/main.ray").current_dir(&dir);
    all.push(run("VM", vm));
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        assert!(std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
        return all;
    }
    for (label, without) in [("nativo con fibras", None), ("nativo sin fibras", Some("mimalloc,ahash,fibers"))] {
        let bin = dir.join(format!("client_{}{}", without.is_some(), std::env::consts::EXE_SUFFIX));
        let mut build = Command::new(BIN);
        build.args(["build", "--native", "src/main.ray", "-o"]).arg(&bin).current_dir(&dir);
        if let Some(list) = without {
            build.args(["--without", list]);
        }
        let built = build.output().unwrap();
        assert!(built.status.success(), "{label}: build --native: {}", String::from_utf8_lossy(&built.stderr));
        all.push(run(label, Command::new(&bin)));
    }
    let _ = std::fs::remove_dir_all(dir);
    all
}

#[test]
fn a_deadline_set_before_the_upgrade_bounds_the_tls_handshake() {
    let port = launch_silent_server();
    for (label, out) in outputs("silent", SILENT, port) {
        let expected = if label == "VM" {
            "true\nwrite: Result.Ok(5)\nread: Result.Err(read timeout)\nin time: true\n"
        } else {
            "true\nwrite: Result.Err(read timeout)\nin time: true\n"
        };
        assert_eq!(out, expected, "{label}");
    }
}

#[test]
fn a_deadline_can_be_cleared_and_set_on_a_tls_handle() {
    let port = launch_slow_tls_server(Duration::from_millis(3000));
    for (label, out) in outputs("adjust", ADJUST, port) {
        assert_eq!(
            out, "Result.Ok(pong)\nwaited: true\nResult.Err(read timeout)\ngave up: true\nResult.Err(read timeout)\n",
            "{label}"
        );
    }
}

#[test]
fn an_https_request_with_a_timeout_gives_up_on_a_server_that_never_answers_the_handshake() {
    let port = launch_silent_server();
    for (label, out) in outputs("http", HTTP, port) {
        assert_eq!(out, "failed: true\nin time: true\n", "{label}");
    }
}

/// Servidor TLS que guarda lo que recibe de la primera conexión.
fn launch_recording_tls_server() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(include_bytes!("fixtures/tls_cert.pem")).collect::<Result<_, _>>().expect("certificado de prueba");
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/tls_key.pem")).expect("clave de prueba");
    let config = Arc::new(rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(certs, key).expect("config"));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for mut sock in listener.incoming().flatten() {
            let Ok(mut conn) = rustls::ServerConnection::new(config.clone()) else { continue };
            let mut tls = rustls::Stream::new(&mut conn, &mut sock);
            let mut got = Vec::new();
            let mut buf = [0u8; 256];
            loop {
                match tls.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got.extend_from_slice(&buf[..n]),
                }
            }
            let _ = tx.send(got);
        }
    });
    (port, rx)
}

/// En el binario nativo, lo que escribe un cliente que cierra sin leer LLEGA: la escritura
/// conduce el handshake. (La VM encola y hoy lo pierde: está en IDEAS, no se asevera aquí.)
#[test]
fn a_native_client_that_writes_and_closes_without_reading_delivers_its_data() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        assert!(std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
        return;
    }
    let (port, received) = launch_recording_tls_server();
    for (label, out) in outputs("writeonly", WRITE_ONLY, port) {
        let got = received.recv_timeout(Duration::from_secs(20)).unwrap_or_default();
        if label == "VM" {
            continue; // la VM pierde estos datos hoy (IDEAS); solo se vacía su conexión del canal
        }
        assert_eq!(out, "Result.Ok(31)\n", "{label}");
        assert_eq!(String::from_utf8_lossy(&got), "hello from a write-only client\n", "{label}");
    }
}
