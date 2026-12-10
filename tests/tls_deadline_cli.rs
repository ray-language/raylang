//! Los plazos de un socket y el handshake TLS (DESIGN §534; visto en la revisión de db 0.12.0).
//!
//! El plazo es del HANDLE, y el handle conserva su número al subir a TLS. La VM lo cumplía; el
//! binario nativo no: con fibras borraba los plazos al subir y la escritura que conduce el
//! handshake esperaba sin plazo; sin fibras `set_read_timeout` no alcanzaba un handle TLS.
//!
//! Los tres motores no hacen lo mismo en la PRIMERA escritura, y la prueba lo dice en vez de
//! esconderlo: la VM encola el texto y devuelve `Ok` (el handshake avanza en las lecturas); el
//! binario nativo conduce el handshake en la escritura. Contra un servidor que calla, el plazo
//! vence en la lectura en la VM y en la escritura en el nativo: mismo texto, mismo momento.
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
    NativeFibers,
    NativeThreads,
}

const NATIVE: [Engine; 2] = [Engine::NativeFibers, Engine::NativeThreads];
const ALL: [Engine; 3] = [Engine::Vm, Engine::NativeFibers, Engine::NativeThreads];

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
        self.run_trusting(engine, args, true)
    }

    /// Como [`run`](Self::run); con `trust = false` el cliente NO confía en la CA de prueba, así
    /// que el certificado del servidor le resulta inválido.
    fn run_trusting(&self, engine: Engine, args: &[String], trust: bool) -> String {
        let mut command = match engine {
            Engine::Vm => {
                let mut c = Command::new(BIN);
                c.args(["run", "src/main.ray"]).current_dir(&self.dir);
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
        if trust {
            command.env("SSL_CERT_FILE", ca);
        } else {
            command.env_remove("SSL_CERT_FILE");
        }
        let mut child = command
            .args(args)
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
    all.iter().copied().filter(|e| *e == Engine::Vm || native).collect()
}

/// `args`: puerto, plazo de lectura, plazo de escritura (0 = no se pone). Pone los plazos, sube a
/// TLS e imprime por separado la escritura y, si fue bien, la lectura.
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
    let wrote = net.socket_write(h, "ping\n");
    print("write: ${wrote}");
    if (wrote.is_ok()) {
        print("read: ${net.socket_read(h)}");
    }
    let elapsed = time.now() - start;
    print("in time: ${elapsed >= 600 && elapsed < 15000}");
    close(h);
    0
}
"#;

fn silent_run(probe: &Probe, engine: Engine, port: u16, read_ms: u32, write_ms: u32) -> String {
    probe.run(engine, &[port.to_string(), read_ms.to_string(), write_ms.to_string()])
}

/// Contra un servidor que calla:
/// - El plazo de lectura puesto ANTES de subir a TLS acota el handshake en los tres motores,
///   aunque haya un plazo de escritura mucho más largo.
/// - En el binario nativo la escritura conduce el handshake, y el plazo de ESCRITURA es de la
///   llamada entera: corta él si es el único o si vence antes que el de lectura; a plazos
///   iguales corta el de lectura. (La VM no espera en la escritura y sin plazo de lectura no
///   tiene con qué cortar: esos casos son solo de los nativos.)
#[test]
fn deadlines_bound_a_tls_handshake_against_a_server_that_never_answers() {
    let (port, _) = launch_silent_server();
    let probe = Probe::new("silent", SILENT);
    for engine in engines(&ALL) {
        let expected = if engine == Engine::Vm {
            "true\nwrite: Result.Ok(5)\nread: Result.Err(read timeout)\nin time: true\n"
        } else {
            "true\nwrite: Result.Err(read timeout)\nin time: true\n"
        };
        assert_eq!(silent_run(&probe, engine, port, 800, 30000), expected, "{engine:?}");
    }
    for engine in engines(&NATIVE) {
        let by_write = "true\nwrite: Result.Err(write timeout)\nin time: true\n";
        let by_read = "true\nwrite: Result.Err(read timeout)\nin time: true\n";
        assert_eq!(silent_run(&probe, engine, port, 0, 800), by_write, "{engine:?}, solo plazo de escritura");
        assert_eq!(silent_run(&probe, engine, port, 30000, 800), by_write, "{engine:?}, el de escritura vence antes");
        assert_eq!(silent_run(&probe, engine, port, 800, 800), by_read, "{engine:?}, plazos iguales");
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

/// Sobre una conexión persistente sin estrenar, el fallo del handshake es el error que se
/// devuelve —un certificado que el cliente no acepta— y no «la conexión persistente se cerró»,
/// que es como salía en el binario nativo (donde lo destapa la escritura, y se reintentaba).
#[test]
fn a_certificate_error_on_a_fresh_persistent_connection_is_reported_as_such() {
    let port = launch_slow_tls_server(Duration::from_millis(0));
    let probe = Probe::new(
        "cert",
        r#"import net/http;

fn main() -> int {
    let headers: Map<string, string> = Map.new();
    let c = http.connect("https://localhost:${args()[0]}").unwrap();
    match (http.conn_request_bytes(c, "GET", "/", b"", headers, 5000)) {
        Result.Ok(_) => print("ok"),
        Result.Err(e) => print("mentions the certificate: ${e.contains("invalid peer certificate")}"),
    }
    0
}
"#,
    );
    for engine in engines(&ALL) {
        assert_eq!(probe.run_trusting(engine, &[port.to_string()], false), "mentions the certificate: true\n", "{engine:?}");
    }
}

/// En el binario nativo, lo que escribe un cliente que cierra sin leer LLEGA: la escritura
/// conduce el handshake. (La VM encola y hoy lo pierde: está en IDEAS y no se asevera aquí.)
#[test]
fn a_native_client_that_writes_and_closes_without_reading_delivers_its_data() {
    let probe = Probe::new("writeonly", r#"import std/net;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let h = net.tls_connect("localhost", port).unwrap();
    print(net.socket_write(h, "hello from a write-only client\n"));
    close(h);
    0
}
"#);
    for engine in engines(&NATIVE) {
        let (port, received) = launch_recording_tls_server();
        assert_eq!(probe.run(engine, &[port.to_string()]), "Result.Ok(31)\n", "{engine:?}");
        let got = received.recv_timeout(Duration::from_secs(20)).unwrap_or_default();
        assert_eq!(String::from_utf8_lossy(&got), "hello from a write-only client\n", "{engine:?}");
    }
}
