//! DESIGN §532: el intercambio de claves híbrido post-cuántico (`X25519MLKEM768`) va por defecto,
//! `[tls] post_quantum = false` del `ray.toml` lo quita (la salida de una app empaquetada, que no
//! recibe variables de entorno) y `RAY_TLS_PQ` manda sobre los dos. El servidor de la prueba SOLO
//! acepta el híbrido: un cliente que no lo ofrece no completa el handshake, así que el resultado
//! de la conexión dice qué se negoció, sin red.
#![cfg(feature = "net-tls")]

use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{NamedGroup, ServerConfig, ServerConnection};

const CERT_PEM: &str = include_str!("fixtures/tls_cert.pem");
const KEY_PEM: &str = include_str!("fixtures/tls_key.pem");

const CLIENT: &str = r#"import std/net;

fn main() -> int {
    let port = parse_int(args()[0]).unwrap_or(0);
    let h = match (net.tls_connect("localhost", port)) {
        Result.Ok(h) => h,
        Result.Err(e) => {
            print("connect failed");
            return 0;
        },
    };
    match (net.socket_read(h)) {
        Result.Ok(text) => print("read ${text}"),
        Result.Err(e) => print("handshake failed"),
    }
    close(h);
    0
}
"#;

/// Un servidor TLS que atiende `connections` conexiones y solo conoce el grupo híbrido.
fn launch_hybrid_only_server(connections: usize) -> u16 {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(CERT_PEM.as_bytes()).collect::<Result<_, _>>().expect("certificado de prueba válido");
    let key = PrivateKeyDer::from_pem_slice(KEY_PEM.as_bytes()).expect("clave de prueba válida");
    // `provider_with`, no `provider()`: este proceso no debe mirar el `RAY_TLS_PQ` de quien corre la suite.
    let mut provider = ray_runtime::pqkx::provider_with(true);
    provider.kx_groups.retain(|g| g.name() == NamedGroup::X25519MLKEM768);
    assert_eq!(provider.kx_groups.len(), 1, "el proveedor de la prueba debe llevar el híbrido");
    let config = Arc::new(
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("TLS 1.3")
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("config de servidor"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for _ in 0..connections {
            let Ok((mut sock, _)) = listener.accept() else { return };
            let mut conn = ServerConnection::new(config.clone()).expect("server conn");
            let mut failed = false;
            while conn.is_handshaking() {
                if conn.complete_io(&mut sock).is_err() {
                    failed = true;
                    break;
                }
            }
            if failed {
                // Que el cliente reciba la alerta antes de cerrar.
                let _ = conn.complete_io(&mut sock);
                continue;
            }
            let mut tls = rustls::Stream::new(&mut conn, &mut sock);
            let _ = tls.write_all(b"hybrid");
            tls.conn.send_close_notify();
            let _ = tls.flush();
        }
    });
    port
}

/// Un proyecto con el cliente; `tls_section` es lo que va tras `[package]` en el `ray.toml`.
fn project(tag: &str, tls_section: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ray_tls_pq_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("ray.toml"), format!("[package]\nname = \"pqprobe\"\nversion = \"0.1.0\"\n{tls_section}")).unwrap();
    std::fs::write(dir.join("src/main.ray"), CLIENT).unwrap();
    dir
}

fn output_of(mut command: Command, port: u16, env_value: Option<&str>) -> String {
    let ca = format!("{}/tests/fixtures/tls_ca.pem", env!("CARGO_MANIFEST_DIR"));
    command.arg(port.to_string()).env("SSL_CERT_FILE", ca).env_remove("RAY_TLS_PQ");
    if let Some(value) = env_value {
        command.env("RAY_TLS_PQ", value);
    }
    let out = command.output().expect("lanza el cliente");
    assert!(out.status.success(), "el cliente falló: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn run_vm(dir: &Path, port: u16, env_value: Option<&str>) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ray"));
    command.args(["run", "src/main.ray"]).current_dir(dir);
    output_of(command, port, env_value)
}

#[test]
fn the_hybrid_is_on_by_default_and_the_manifest_key_turns_it_off() {
    let port = launch_hybrid_only_server(6);
    let default = project("default", "");
    assert_eq!(run_vm(&default, port, None), "read hybrid");
    assert_eq!(run_vm(&default, port, Some("0")), "handshake failed");

    let off = project("off", "\n[tls]\npost_quantum = false\n");
    assert_eq!(run_vm(&off, port, None), "handshake failed");
    // La variable manda sobre el manifiesto, en los dos sentidos.
    assert_eq!(run_vm(&off, port, Some("1")), "read hybrid");

    let on = project("on", "\n[tls]\npost_quantum = true\n");
    assert_eq!(run_vm(&on, port, None), "read hybrid");
    assert_eq!(run_vm(&on, port, Some("off")), "handshake failed");
    for dir in [default, off, on] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// El binario nativo lleva la clave del manifiesto dentro: se ejecuta fuera del proyecto.
#[test]
fn a_native_binary_carries_the_manifest_key_baked_in() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        assert!(std::env::var_os("CI").is_none(), "rustc no disponible bajo CI: falso verde");
        eprintln!("saltando a_native_binary_carries_the_manifest_key_baked_in: rustc no disponible");
        return;
    }
    let dir = project("native", "\n[tls]\npost_quantum = false\n");
    let bin = std::env::temp_dir().join(format!("ray_tls_pq_bin_{}{}", std::process::id(), std::env::consts::EXE_SUFFIX));
    let build = Command::new(env!("CARGO_BIN_EXE_ray"))
        .args(["build", "--native", "src/main.ray", "-o", bin.to_str().unwrap()])
        .current_dir(&dir)
        .output()
        .expect("lanza build --native");
    assert!(build.status.success(), "build --native falló: {}", String::from_utf8_lossy(&build.stderr));
    let port = launch_hybrid_only_server(2);
    assert_eq!(output_of(Command::new(&bin), port, None), "handshake failed");
    assert_eq!(output_of(Command::new(&bin), port, Some("1")), "read hybrid");
    let _ = std::fs::remove_file(&bin);
    let _ = std::fs::remove_dir_all(dir);
}
