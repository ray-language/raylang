//! Los plazos de un socket y el handshake TLS (DESIGN §534 y §535).
//!
//! El plazo es del HANDLE, y el handle conserva su número al subir a TLS. Tras `tls_connect` o
//! `tls_upgrade` el handshake lo conduce la primera E/S; si es una escritura, se completa ANTES
//! de escribir, en los cuatro motores: el plazo de escritura es de la llamada entera y el de
//! lectura acota además el handshake (es esperar al peer); corta el que venza antes.
//!
//! Historia: el binario nativo borraba los plazos al subir a TLS (§534), y la VM y el intérprete
//! encolaban el texto y devolvían `Ok` sin esperar el handshake, así que un programa que escribía
//! y cerraba sin leer perdía los datos (§535). Todos los motores deben dar la MISMA salida.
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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Engine {
    Vm,
    Interpreter,
    NativeFibers,
    NativeThreads,
}

const ALL: [Engine; 4] = [Engine::Vm, Engine::Interpreter, Engine::NativeFibers, Engine::NativeThreads];

fn rustc_available() -> bool {
    let found = Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
    assert!(found || std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
    found
}

fn test_server_config() -> Arc<rustls::ServerConfig> {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(include_bytes!("fixtures/tls_cert.pem")).collect::<Result<_, _>>().expect("certificado de prueba");
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/tls_key.pem")).expect("clave de prueba");
    Arc::new(rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(certs, key).expect("config"))
}

/// Acepta conexiones TCP y no dice nada nunca: el handshake TLS del cliente no recibe respuesta.
/// Cuenta las conexiones que le llegan.
fn launch_silent_server() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = accepted.clone();
    thread::spawn(move || {
        let mut held = Vec::new();
        for s in listener.incoming().flatten() {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            held.push(s);
        }
    });
    (port, accepted)
}

/// Acepta el TCP y GOTEA: la cabecera de un registro TLS de 16 KiB y luego un octeto cada
/// 200 ms, sin completarlo nunca. Cada octeto despierta al cliente sin hacer avanzar el
/// handshake. A los 8 s corta, para que un cliente sin plazo absoluto falle en vez de colgarse.
fn launch_dripping_server() -> u16 {
    use std::io::Write;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut sock in listener.incoming().flatten() {
            thread::spawn(move || {
                if sock.write_all(&[0x16, 3, 3, 0x40, 0]).is_err() {
                    return;
                }
                for _ in 0..40 {
                    thread::sleep(Duration::from_millis(200));
                    if sock.write_all(&[0]).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Servidor TLS: completa el handshake, lee una línea y contesta `pong` tras `delay`.
fn launch_slow_tls_server(delay: Duration) -> u16 {
    let config = test_server_config();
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
                let _ = tls.read(&mut buf); // hasta que el cliente cierre
            });
        }
    });
    port
}

/// Servidor TLS que atiende UNA conexión y devuelve lo que recibió hasta el cierre.
fn launch_recording_tls_server() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
    let config = test_server_config();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let Ok((mut sock, _)) = listener.accept() else { return };
        let Ok(mut conn) = rustls::ServerConnection::new(config) else { return };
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
    });
    (port, rx)
}

/// Un programa ya preparado para correr en cada motor: el proyecto (con `net` por ruta, para el
/// que usa `net/http`) y, para los nativos, su binario.
struct Probe {
    dir: PathBuf,
}

impl Probe {
    fn new(tag: &str, source: &str) -> Probe {
        let dir = std::env::temp_dir().join(format!("ray_tls_deadline_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let net = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/net");
        std::fs::write(
            dir.join("ray.toml"),
            format!("[package]\nname = \"probe\"\nversion = \"0.1.0\"\n\n[dependencies]\nnet = \"path:{}\"\n", net.display()),
        )
        .unwrap();
        std::fs::write(dir.join("src/main.ray"), source).unwrap();
        Probe { dir }
    }

    /// La salida estándar del programa en `engine` con `args`. Un proceso que no termina en 60 s
    /// se da por colgado, que es justo el fallo que se prueba.
    fn run(&self, engine: Engine, args: &[String]) -> String {
        let mut command = match engine {
            Engine::Vm | Engine::Interpreter => {
                let mut c = Command::new(BIN);
                c.arg("run");
                if engine == Engine::Interpreter {
                    c.arg("--interp");
                }
                c.arg("src/main.ray").current_dir(&self.dir);
                c
            }
            native => {
                let bin = self.dir.join(format!("client_{native:?}{}", std::env::consts::EXE_SUFFIX));
                if !bin.exists() {
                    let mut build = Command::new(BIN);
                    build.args(["build", "--native", "src/main.ray", "-o"]).arg(&bin).current_dir(&self.dir);
                    if native == Engine::NativeThreads {
                        build.args(["--without", "mimalloc,ahash,fibers"]);
                    }
                    let built = build.output().unwrap();
                    assert!(built.status.success(), "{native:?}: build --native: {}", String::from_utf8_lossy(&built.stderr));
                }
                Command::new(bin)
            }
        };
        let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
        let mut child = command
            .args(args)
            .env("SSL_CERT_FILE", ca)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("lanza el programa");
        let started = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                let _ = child.wait();
                return "HUNG (killed after 60 s)\n".to_string();
            }
            thread::sleep(Duration::from_millis(50));
        }
        String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned()
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn engines(all: &[Engine]) -> Vec<Engine> {
    let native = rustc_available();
    // El intérprete solo existe con la feature `interp` (los builds slim no lo llevan).
    all.iter()
        .copied()
        .filter(|e| match e {
            Engine::Vm => true,
            Engine::Interpreter => cfg!(feature = "interp"),
            Engine::NativeFibers | Engine::NativeThreads => native,
        })
        .collect()
}

/// `args`: puerto, plazo de lectura, plazo de escritura (0 = no se pone). Pone los plazos, sube a
/// TLS y escribe: la escritura conduce el handshake.
const SILENT: &str = r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let read_ms = parse_int(args()[1]).unwrap_or(0);
    let write_ms = parse_int(args()[2]).unwrap_or(0);
    let h = net.tcp_connect("localhost", port).unwrap();
    if (read_ms > 0) {
        net.set_read_timeout(h, read_ms);
    }
    if (write_ms > 0) {
        net.set_write_timeout(h, write_ms);
    }
    print(net.tls_upgrade(h, "localhost").is_ok());
    let start = time.now();
    print("write: ${net.socket_write(h, "ping\n")}");
    let elapsed = time.now() - start;
    print("in time: ${elapsed >= 600 && elapsed < 15000}");
    close(h);
    0
}
"#;

fn silent_run(probe: &Probe, engine: Engine, port: u16, read_ms: u32, write_ms: u32) -> String {
    probe.run(engine, &[port.to_string(), read_ms.to_string(), write_ms.to_string()])
}

/// Contra un servidor que acepta el TCP y calla, la escritura que conduce el handshake falla en el
/// plazo que venza antes y el error dice cuál: el de lectura (es esperar al peer), o el de
/// escritura (es de la llamada entera) si es el único o el menor. A plazos iguales, el de lectura.
#[test]
fn deadlines_bound_a_tls_handshake_against_a_server_that_never_answers() {
    let (port, _) = launch_silent_server();
    let probe = Probe::new("silent", SILENT);
    let by_read = "true\nwrite: Result.Err(read timeout)\nin time: true\n";
    let by_write = "true\nwrite: Result.Err(write timeout)\nin time: true\n";
    for engine in engines(&ALL) {
        assert_eq!(silent_run(&probe, engine, port, 800, 30000), by_read, "{engine:?}, el de lectura vence antes");
        assert_eq!(silent_run(&probe, engine, port, 0, 800), by_write, "{engine:?}, solo plazo de escritura");
        assert_eq!(silent_run(&probe, engine, port, 30000, 800), by_write, "{engine:?}, el de escritura vence antes");
        assert_eq!(silent_run(&probe, engine, port, 800, 800), by_read, "{engine:?}, plazos iguales");
    }
}

/// Con el scheduler de fibras (la VM y el nativo por defecto) el plazo es ABSOLUTO: un peer que
/// gotea octetos despierta a la fibra una y otra vez, pero no renueva el plazo. (La primera
/// versión de la VM recalculaba el plazo en cada re-aparcado y esta escritura no volvía nunca.)
/// Con sockets bloqueantes —el intérprete y el nativo sin fibras— el plazo es el del socket, por
/// operación: está documentado así y aquí no se prueba.
#[test]
fn a_dripping_peer_does_not_renew_the_handshake_deadline() {
    let port = launch_dripping_server();
    let probe = Probe::new("drip", SILENT);
    for engine in engines(&[Engine::Vm, Engine::NativeFibers]) {
        assert_eq!(silent_run(&probe, engine, port, 800, 0), "true\nwrite: Result.Err(read timeout)\nin time: true\n", "{engine:?}, plazo de lectura");
        assert_eq!(silent_run(&probe, engine, port, 0, 800), "true\nwrite: Result.Err(write timeout)\nin time: true\n", "{engine:?}, plazo de escritura");
    }
}

/// Tras subir a TLS el plazo se puede QUITAR (la lectura espera la respuesta lenta) y PONER (la
/// lectura vence): `set_read_timeout` alcanza un handle TLS. Los plazos van holgados: el servidor
/// contesta a los 6 s y la prueba corre junto a compilaciones nativas.
const ADJUST: &str = r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    // 1. Plazo puesto antes de subir, quitado después: la respuesta tarda más que el plazo.
    let a = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(a, 4000);
    let _ = net.tls_upgrade(a, "localhost").unwrap();
    let _ = net.socket_write(a, "ping\n").unwrap();
    net.set_read_timeout(a, 0);
    let start = time.now();
    print(net.socket_read(a));
    print("waited: ${time.now() - start >= 4500}");
    close(a);
    // 2. Sin plazo al subir, puesto después: la lectura vence.
    let b = net.tcp_connect("localhost", port).unwrap();
    let _ = net.tls_upgrade(b, "localhost").unwrap();
    let _ = net.socket_write(b, "ping\n").unwrap();
    net.set_read_timeout(b, 1000);
    let again = time.now();
    print(net.socket_read(b));
    print("gave up: ${time.now() - again < 5000}");
    close(b);
    // 3. Plazo puesto antes de subir y dejado: sigue valiendo tras el handshake.
    let c = net.tcp_connect("localhost", port).unwrap();
    net.set_read_timeout(c, 4000);
    let _ = net.tls_upgrade(c, "localhost").unwrap();
    let _ = net.socket_write(c, "ping\n").unwrap();
    print(net.socket_read(c));
    close(c);
    0
}
"#;

#[test]
fn a_deadline_can_be_cleared_and_set_on_a_tls_handle() {
    let port = launch_slow_tls_server(Duration::from_millis(6000));
    let probe = Probe::new("adjust", ADJUST);
    for engine in engines(&ALL) {
        assert_eq!(
            probe.run(engine, &[port.to_string()]),
            "Result.Ok(pong)\nwaited: true\nResult.Err(read timeout)\ngave up: true\nResult.Err(read timeout)\n",
            "{engine:?}"
        );
    }
}

/// El caso real que destapó todo: una petición HTTPS con plazo contra un servidor que acepta el
/// TCP y no contesta al handshake, de un disparo y sobre una conexión persistente. `net/http`
/// deja puesto el plazo antes de escribir la petición, y un plazo vencido en esa escritura no se
/// toma por una conexión caída: no se reintenta. Eso último se comprueba contando las conexiones
/// que recibe el servidor (dos: la del disparo y la persistente; con reintento serían tres).
const HTTP: &str = r#"import net/http;
import std/time;

fn main() -> int {
    let url = "https://localhost:${args()[0]}";
    let headers: Map<string, string> = Map.new();
    let start = time.now();
    let once = http.request_bytes("GET", url + "/", b"", headers, 1500);
    let first = time.now() - start;
    print("one shot failed: ${once.is_err()} in time: ${first >= 1000 && first < 15000}");
    let c = http.connect(url).unwrap();
    print("persistent failed: ${http.conn_request_bytes(c, "GET", "/", b"", headers, 1500).is_err()}");
    0
}
"#;

#[test]
fn an_https_request_with_a_timeout_gives_up_on_a_server_that_never_answers_the_handshake() {
    let probe = Probe::new("http", HTTP);
    for engine in engines(&ALL) {
        let (port, accepted) = launch_silent_server();
        assert_eq!(
            probe.run(engine, &[port.to_string()]),
            "one shot failed: true in time: true\npersistent failed: true\n",
            "{engine:?}"
        );
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2, "{engine:?}: sin reintento sobre otra conexión");
    }
}

/// Lo que escribe un cliente que NO lee llega al servidor: la escritura completa el handshake y
/// envía los datos antes de volver. (La VM y el intérprete encolaban el texto y devolvían `Ok`: sin
/// una lectura que hiciera avanzar el handshake, el servidor no recibía nada.) El cliente espera
/// antes de cerrar para que la prueba no dependa de cómo se cierra una sesión TLS: un cierre
/// inmediato puede cortar la conexión antes de que el servidor lea, y eso es otro asunto (IDEAS).
#[test]
fn what_a_client_writes_without_ever_reading_reaches_the_server() {
    let probe = Probe::new(
        "writeonly",
        r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let h = net.tls_connect("localhost", port).unwrap();
    print(net.socket_write(h, "hello from a write-only client\n"));
    time.sleep(1500);
    close(h);
    0
}
"#,
    );
    for engine in engines(&ALL) {
        let (port, received) = launch_recording_tls_server();
        assert_eq!(probe.run(engine, &[port.to_string()]), "Result.Ok(31)\n", "{engine:?}");
        let got = received.recv_timeout(Duration::from_secs(20)).unwrap_or_default();
        assert_eq!(String::from_utf8_lossy(&got), "hello from a write-only client\n", "{engine:?}");
    }
}

/// El plazo de escritura corta también el ENVÍO de los datos: un peer que completa el handshake
/// y deja de leer llena el búfer de envío, y la escritura grande vuelve con "write timeout". (En
/// la VM el giro que vacía los registros TLS no miraba el plazo y esta escritura no volvía.)
/// El nativo SIN fibras queda fuera: ahí esta escritura no vuelve, ya en la 1.27.131 (IDEAS).
#[test]
fn the_write_deadline_cuts_a_write_to_a_peer_that_stopped_reading() {
    let port = launch_slow_tls_server(Duration::from_secs(60));
    let probe = Probe::new(
        "stalled",
        r#"import std/net;
import std/time;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let h = net.tls_connect("localhost", port).unwrap();
    print(net.socket_write(h, "hello\n").is_ok());
    net.set_write_timeout(h, 800);
    let start = time.now();
    print("write: ${net.socket_write(h, "x".repeat(8000000))}");
    let elapsed = time.now() - start;
    print("in time: ${elapsed >= 600 && elapsed < 15000}");
    close(h);
    0
}
"#,
    );
    for engine in engines(&[Engine::Vm, Engine::Interpreter, Engine::NativeFibers]) {
        assert_eq!(probe.run(engine, &[port.to_string()]), "true\nwrite: Result.Err(write timeout)\nin time: true\n", "{engine:?}");
    }
}
