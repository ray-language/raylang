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

/// El plazo puesto ANTES de subir a TLS acota el handshake: contra un servidor que calla, la
/// primera escritura (que lo conduce) falla en ese plazo en vez de esperar para siempre.
const SILENT: &str = r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let h = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(h, 400);
    print(net.tls_upgrade(h, "localhost").is_ok());
    let start = time.now();
    let wrote = net.socket_write(h, "ping\n");
    let read = if (wrote.is_ok()) { net.socket_read(h) } else { Result.Err("not read") };
    let elapsed = time.now() - start;
    let failed = match (wrote) {
        Result.Err(e) => e,
        Result.Ok(_) => match (read) {
            Result.Err(e) => e,
            Result.Ok(_) => "no error",
        },
    };
    print(failed);
    print("in time: ${elapsed >= 300 && elapsed < 3000}");
    close(h);
    0
}
"#;

/// Tras subir a TLS el plazo se puede QUITAR (la lectura espera la respuesta lenta) y PONER (la
/// lectura vence): `set_read_timeout` alcanza un handle TLS.
const ADJUST: &str = r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    // 1. Plazo puesto antes de subir, quitado después: la respuesta tarda más que el plazo.
    let a = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(a, 400);
    let _ = net.tls_upgrade(a, "localhost").unwrap();
    let _ = net.socket_write(a, "ping\n").unwrap();
    net.set_read_timeout(a, 0);
    let start = time.now();
    print(net.socket_read(a));
    print("waited: ${time.now() - start >= 800}");
    close(a);
    // 2. Sin plazo al subir, puesto después: la lectura vence.
    let b = net.tcp_connect("localhost", port).unwrap();
    let _ = net.tls_upgrade(b, "localhost").unwrap();
    let _ = net.socket_write(b, "ping\n").unwrap();
    net.set_read_timeout(b, 300);
    let again = time.now();
    print(net.socket_read(b));
    print("gave up: ${time.now() - again < 1000}");
    close(b);
    // 3. Plazo puesto antes de subir y dejado: sigue valiendo tras el handshake.
    let c = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(c, 300);
    let _ = net.tls_upgrade(c, "localhost").unwrap();
    let _ = net.socket_write(c, "ping\n").unwrap();
    print(net.socket_read(c));
    close(c);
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
/// no termina en 20 s se da por colgado (es justo el fallo que se prueba).
fn outputs(tag: &str, source: &str, port_of: &dyn Fn() -> u16) -> Vec<(String, String)> {
    let dir = workdir(tag);
    let src = dir.join("main.ray");
    std::fs::write(&src, source).unwrap();
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    let run = |label: &str, mut command: Command| -> (String, String) {
        let mut child = command
            .arg(port_of().to_string())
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
            if started.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                return (label.to_string(), "HUNG (killed after 20 s)\n".to_string());
            }
            thread::sleep(Duration::from_millis(50));
        }
        let out = child.wait_with_output().unwrap();
        (label.to_string(), String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let mut all = Vec::new();
    let mut vm = Command::new(BIN);
    vm.arg("run").arg(&src);
    all.push(run("VM", vm));
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        assert!(std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
        return all;
    }
    for (label, without) in [("nativo con fibras", None), ("nativo sin fibras", Some("mimalloc,ahash,fibers"))] {
        let bin = dir.join(format!("client_{}{}", without.is_some(), std::env::consts::EXE_SUFFIX));
        let mut build = Command::new(BIN);
        build.args(["build", "--native"]).arg(&src).arg("-o").arg(&bin);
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
    for (label, out) in outputs("silent", SILENT, &|| port) {
        assert_eq!(out, "true\nread timeout\nin time: true\n", "{label}");
    }
}

#[test]
fn a_deadline_can_be_cleared_and_set_on_a_tls_handle() {
    let port = launch_slow_tls_server(Duration::from_millis(1000));
    for (label, out) in outputs("adjust", ADJUST, &|| port) {
        assert_eq!(
            out, "Result.Ok(pong)\nwaited: true\nResult.Err(read timeout)\ngave up: true\nResult.Err(read timeout)\n",
            "{label}"
        );
    }
}
