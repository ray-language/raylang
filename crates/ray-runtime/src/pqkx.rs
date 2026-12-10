//! Intercambio de claves **híbrido post-cuántico** para TLS 1.3: `X25519MLKEM768`
//! (draft-ietf-tls-ecdhe-mlkem), sobre el proveedor `ring` de rustls.
//!
//! `ring` no trae ML-KEM, y el otro proveedor de rustls (`aws-lc-rs`) pide cmake y un compilador de C
//! en cada destino. Aquí el X25519 sigue siendo el de `ring` y solo se añade ML-KEM-768 (FIPS 203) con
//! el crate `ml-kem` de RustCrypto, Rust puro. El secreto de la sesión es la concatenación de los dos:
//! quien rompa uno solo no obtiene nada, así que el híbrido nunca es más débil que el X25519 de hoy.
//!
//! El cliente ofrece el híbrido **y** un X25519 suelto en el mismo `ClientHello` (rustls reutiliza la
//! clave X25519 del híbrido): un servidor que no conoce el híbrido contesta al clásico sin ida y vuelta
//! extra. `RAY_TLS_PQ=0` deja el proveedor como estaba.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use zeroize::Zeroizing;

use ml_kem::kem::{Decapsulate, KeyExport};
use ml_kem::{Ciphertext, DecapsulationKey768, EncapsulationKey768, MlKem768, Seed, B32};
use rustls::crypto::{ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup};
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};

const X25519_LEN: usize = 32;
/// Lo que manda el cliente: la clave de encapsulado de ML-KEM-768.
const MLKEM768_ENCAP_LEN: usize = 1184;
/// Lo que contesta el servidor: el texto cifrado de ML-KEM-768.
const MLKEM768_CIPHERTEXT_LEN: usize = 1088;

const INVALID_KEY_SHARE: Error = Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare);

/// El X25519 de `ring`, la mitad clásica.
fn classical() -> &'static dyn SupportedKxGroup {
    rustls::crypto::ring::kx_group::X25519
}

/// `N` octetos del CSPRNG de `ring` (el del proveedor de rustls), que se borran al soltarlos.
fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, Error> {
    let mut buf = Zeroizing::new([0u8; N]);
    // El CSPRNG de `ring`, tomado una vez; no pasa por [`provider`], que lee `RAY_TLS_PQ`.
    static RNG: OnceLock<&'static dyn rustls::crypto::SecureRandom> = OnceLock::new();
    let rng = RNG.get_or_init(|| rustls::crypto::ring::default_provider().secure_random);
    rng.fill(&mut buf[..]).map_err(|_| Error::FailedToGetRandomBytes)?;
    Ok(buf)
}

/// El grupo híbrido. En la clave compartida y en el secreto va primero la parte post-cuántica.
#[derive(Debug)]
struct X25519MlKem768;

impl SupportedKxGroup for X25519MlKem768 {
    /// Lado cliente: un par ML-KEM-768 nuevo más un X25519 nuevo.
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        off_the_caller_stack(start_hybrid)
    }

    /// Lado servidor: encapsula contra la clave del cliente y completa el X25519, de una vez.
    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        off_the_caller_stack(|| start_and_complete_hybrid(client_share))
    }

    fn ffdhe_group(&self) -> Option<rustls::ffdhe_groups::FfdheGroup<'static>> {
        None
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

/// ML-KEM gasta pila (medido: 51 / 30 / 22 KB en generar, encapsular y decapsular, frente a ~1,5 KB
/// del X25519). En un binario nativo el handshake corre en la pila de una fibra y esas páginas
/// quedarían residentes mientras viva la conexión; con fibras, las tres operaciones corren sobre una
/// pila auxiliar del hilo. Ninguna cede la fibra.
fn off_the_caller_stack<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "fibers")]
    {
        crate::fibers::on_scratch_stack(f)
    }
    #[cfg(not(feature = "fibers"))]
    {
        f()
    }
}

fn start_hybrid() -> Result<Box<dyn ActiveKeyExchange>, Error> {
    {
        let seed = random::<64>()?;
        let mut seed_array = Seed::from(*seed);
        let decapsulation = DecapsulationKey768::from_seed(seed_array);
        zeroize::Zeroize::zeroize(seed_array.as_mut_slice());
        let classical = classical().start()?;
        let mut pub_key = decapsulation.encapsulation_key().to_bytes().to_vec();
        pub_key.extend_from_slice(classical.pub_key());
        Ok(Box::new(Active { decapsulation, classical, pub_key }))
    }
}

fn start_and_complete_hybrid(client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
    {
        if client_share.len() != MLKEM768_ENCAP_LEN + X25519_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (pq_share, classical_share) = client_share.split_at(MLKEM768_ENCAP_LEN);
        // `new` valida la clave (FIPS 203 §7.2: cada coeficiente por debajo del módulo).
        let key = ml_kem::array::Array::try_from(pq_share).map_err(|_| INVALID_KEY_SHARE)?;
        let encapsulation = EncapsulationKey768::new(&key).map_err(|_| INVALID_KEY_SHARE)?;
        // FIPS 203 §7.2: encapsular es elegir 32 octetos al azar y aplicar la función interna.
        // El X25519 primero: si su mitad es inválida se sale antes de que exista un secreto de ML-KEM.
        let cl = classical().start_and_complete(classical_share)?;
        let m = random::<32>()?;
        let mut m_array = B32::from(*m);
        let (ciphertext, mut pq_secret) = encapsulation.encapsulate_deterministic(&m_array);
        zeroize::Zeroize::zeroize(m_array.as_mut_slice());

        let mut pub_key = ciphertext.to_vec();
        pub_key.extend_from_slice(&cl.pub_key);
        let secret = concat_secrets(pq_secret.as_slice(), cl.secret.secret_bytes());
        zeroize::Zeroize::zeroize(pq_secret.as_mut_slice());
        Ok(CompletedKeyExchange { group: NamedGroup::X25519MLKEM768, pub_key, secret })
    }
}

/// El secreto del híbrido: primero el de ML-KEM, luego el de X25519. Se reserva de una vez para que
/// crecer el `Vec` no deje una copia del primero en memoria liberada; `SharedSecret` lo borra al soltarlo.
fn concat_secrets(pq: &[u8], classical: &[u8]) -> SharedSecret {
    let mut secret = Vec::with_capacity(pq.len() + classical.len());
    secret.extend_from_slice(pq);
    secret.extend_from_slice(classical);
    SharedSecret::from(secret)
}

struct Active {
    decapsulation: DecapsulationKey768,
    classical: Box<dyn ActiveKeyExchange>,
    pub_key: Vec<u8>,
}

impl ActiveKeyExchange for Active {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        off_the_caller_stack(|| self.complete_hybrid(peer_pub_key))
    }

    /// Deja que rustls ofrezca también el X25519 suelto con la misma clave, y que el servidor lo elija.
    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((self.classical.group(), self.classical.pub_key()))
    }

    fn complete_hybrid_component(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        self.classical.complete(peer_pub_key)
    }

    fn pub_key(&self) -> &[u8] {
        &self.pub_key
    }

    fn ffdhe_group(&self) -> Option<rustls::ffdhe_groups::FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

impl Active {
    fn complete_hybrid(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        if peer_pub_key.len() != MLKEM768_CIPHERTEXT_LEN + X25519_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (pq_share, classical_share) = peer_pub_key.split_at(MLKEM768_CIPHERTEXT_LEN);
        let ciphertext: Ciphertext<MlKem768> = ml_kem::array::Array::try_from(pq_share).map_err(|_| INVALID_KEY_SHARE)?;
        // Un texto cifrado manipulado no falla: da un secreto distinto (rechazo implícito) y el
        // handshake muere después, al comprobar el `Finished`.
        // El X25519 primero, como en el servidor: si su mitad es inválida no llega a existir un
        // secreto de ML-KEM.
        let decapsulation = self.decapsulation;
        let cl = self.classical.complete(classical_share)?;
        let mut pq_secret = decapsulation.decapsulate(&ciphertext);
        let secret = concat_secrets(pq_secret.as_slice(), cl.secret_bytes());
        zeroize::Zeroize::zeroize(pq_secret.as_mut_slice());
        Ok(secret)
    }
}

/// Lo que vale sin `RAY_TLS_PQ`: encendido, salvo que el proyecto diga `[tls] post_quantum = false`.
static DEFAULT_ON: AtomicBool = AtomicBool::new(true);

/// Fija el valor por defecto del híbrido (`[tls] post_quantum` del `ray.toml`). Hay que llamarlo
/// ANTES del primer uso de TLS: el proveedor se decide una sola vez. `RAY_TLS_PQ` siempre gana.
pub fn set_default(on: bool) {
    DEFAULT_ON.store(on, Ordering::Relaxed);
    // El proveedor ya está decidido (hubo TLS antes) y lo que usa no es lo que se pide: no surte
    // efecto, y callarlo sería dejar creer que sí. Pasa al editar `[tls] post_quantum` durante
    // `ray dev --device`. Con un `RAY_TLS_PQ` reconocido la clave no decide nada: sin aviso.
    let env_decides = std::env::var("RAY_TLS_PQ").ok().as_deref().and_then(recognized).is_some();
    if let Some(active) = PROVIDER.get()
        && !env_decides
        && is_hybrid(active) != on
    {
        eprintln!("warning: [tls] post_quantum changed after the first TLS use; restart the app for it to take effect");
    }
}

/// ¿Lleva este proveedor el grupo híbrido?
fn is_hybrid(provider: &CryptoProvider) -> bool {
    provider.kx_groups.iter().any(|g| g.name() == NamedGroup::X25519MLKEM768)
}

/// El proveedor del proceso, decidido en el primer uso de TLS.
static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();

/// ¿Va el híbrido en el handshake? `RAY_TLS_PQ` manda si trae un valor reconocido; si no, el valor
/// por defecto del proyecto ([`set_default`]). La variable es la salida si una red intermedia no
/// tolera el `ClientHello` más grande; la clave del `ray.toml`, la de una app empaquetada, que no
/// recibe variables de entorno.
pub fn enabled() -> bool {
    let value = std::env::var("RAY_TLS_PQ").ok();
    let default = DEFAULT_ON.load(Ordering::Relaxed);
    // Un valor que no se reconoce no puede apagar ni encender nada en silencio: es la salida de
    // quien tiene una red que corta el `ClientHello`, y tiene que saber que no surtió efecto.
    if let Some(v) = value.as_deref()
        && !v.trim().is_empty()
        && recognized(v).is_none()
    {
        eprintln!("warning: RAY_TLS_PQ={v:?} is not recognized (use 0 or 1); the post-quantum key exchange stays {}", if default { "on" } else { "off" });
    }
    enabled_for(value.as_deref(), default)
}

/// Lo que dice un valor de `RAY_TLS_PQ`, o `None` si no se reconoce.
fn recognized(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => Some(false),
        "1" | "on" | "true" | "yes" => Some(true),
        _ => None,
    }
}

/// La regla de `RAY_TLS_PQ`: `0`, `off`, `false` y `no` lo apagan; `1`, `on`, `true` y `yes` lo
/// encienden; sin mirar mayúsculas ni espacios alrededor (en `cmd`, `set RAY_TLS_PQ=0 && app` deja
/// un espacio detrás del `0`). Sin variable, o con otro valor, rige `default`.
fn enabled_for(value: Option<&str>, default: bool) -> bool {
    value.and_then(recognized).unwrap_or(default)
}

/// El proveedor de `ring`, con el híbrido como grupo preferido si `hybrid`. Sin caché ni variable
/// de entorno: lo usan [`provider`] y las pruebas, que no deben depender del entorno de quien las corre.
pub fn provider_with(hybrid: bool) -> CryptoProvider {
    let mut provider = rustls::crypto::ring::default_provider();
    if hybrid {
        static GROUP: X25519MlKem768 = X25519MlKem768;
        provider.kx_groups.insert(0, &GROUP);
    }
    provider
}

/// El proveedor de todo el TLS de raylang: el de `ring`, con el híbrido como grupo preferido.
pub fn provider() -> Arc<CryptoProvider> {
    PROVIDER.get_or_init(|| Arc::new(provider_with(enabled()))).clone()
}

/// `rustls::ClientConfig::builder()` con [`provider`].
pub fn client_builder() -> rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier> {
    rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("the ring provider supports the default protocol versions")
}

/// `rustls::ServerConfig::builder()` con [`provider`].
pub fn server_builder() -> rustls::ConfigBuilder<rustls::ServerConfig, rustls::WantsVerifier> {
    rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("the ring provider supports the default protocol versions")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_of_the_hybrid_exchange_agree_on_the_secret() {
        let group = X25519MlKem768;
        let client = group.start().unwrap();
        assert_eq!(client.pub_key().len(), MLKEM768_ENCAP_LEN + X25519_LEN);
        let server = group.start_and_complete(client.pub_key()).unwrap();
        assert_eq!(server.pub_key.len(), MLKEM768_CIPHERTEXT_LEN + X25519_LEN);
        let secret = client.complete(&server.pub_key).unwrap();
        assert_eq!(secret.secret_bytes().len(), 64);
        assert_eq!(secret.secret_bytes(), server.secret.secret_bytes());
    }

    #[test]
    fn a_tampered_ciphertext_gives_a_different_secret() {
        let group = X25519MlKem768;
        let client = group.start().unwrap();
        let mut server = group.start_and_complete(client.pub_key()).unwrap();
        server.pub_key[0] ^= 1;
        let secret = client.complete(&server.pub_key).unwrap();
        assert_ne!(secret.secret_bytes()[..32], server.secret.secret_bytes()[..32]);
    }

    #[test]
    fn a_share_of_the_wrong_length_is_rejected() {
        let group = X25519MlKem768;
        assert!(group.start_and_complete(&[0u8; 32]).is_err());
        assert!(group.start_and_complete(&[0u8; MLKEM768_ENCAP_LEN + X25519_LEN + 1]).is_err());
        let client = group.start().unwrap();
        assert!(client.complete(&[0u8; 32]).is_err());
    }

    #[test]
    fn an_encapsulation_key_out_of_range_is_rejected() {
        // Todos los octetos a 0xff: coeficientes por encima del módulo.
        let group = X25519MlKem768;
        assert!(group.start_and_complete(&[0xffu8; MLKEM768_ENCAP_LEN + X25519_LEN]).is_err());
    }

    #[test]
    fn the_client_also_offers_plain_x25519_with_the_same_key() {
        let client = X25519MlKem768.start().unwrap();
        let (group, key) = client.hybrid_component().unwrap();
        assert_eq!(group, NamedGroup::X25519);
        assert_eq!(key, &client.pub_key()[MLKEM768_ENCAP_LEN..]);
    }

    #[test]
    fn the_provider_prefers_the_hybrid_group_and_keeps_the_classical_ones() {
        let p = provider_with(true);
        assert_eq!(p.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
        assert!(p.kx_groups[1..].iter().any(|g| g.name() == NamedGroup::X25519));
        assert_eq!(p.kx_groups.len(), rustls::crypto::ring::default_provider().kx_groups.len() + 1);
        assert_eq!(provider_with(false).kx_groups.len(), rustls::crypto::ring::default_provider().kx_groups.len());
    }

    /// Un handshake TLS 1.3 entero en memoria; devuelve el grupo que negoció cada lado.
    fn handshake(client: rustls::ClientConfig, server: rustls::ServerConfig) -> (Option<NamedGroup>, Option<NamedGroup>) {
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let mut client = rustls::ClientConnection::new(Arc::new(client), name).unwrap();
        let mut server = rustls::ServerConnection::new(Arc::new(server)).unwrap();
        for _ in 0..10 {
            if !client.is_handshaking() && !server.is_handshaking() {
                break;
            }
            let mut wire = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut wire).unwrap();
            }
            if !wire.is_empty() {
                server.read_tls(&mut &wire[..]).unwrap();
                server.process_new_packets().unwrap();
            }
            let mut wire = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut wire).unwrap();
            }
            if !wire.is_empty() {
                client.read_tls(&mut &wire[..]).unwrap();
                client.process_new_packets().unwrap();
            }
        }
        assert!(!client.is_handshaking() && !server.is_handshaking(), "el handshake no terminó");
        let group = |g: Option<&'static dyn SupportedKxGroup>| g.map(|g| g.name());
        (group(client.negotiated_key_exchange_group()), group(server.negotiated_key_exchange_group()))
    }

    fn client_config(builder: rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier>) -> rustls::ClientConfig {
        use rustls::pki_types::pem::PemObject;
        let mut roots = rustls::RootCertStore::empty();
        for cert in rustls::pki_types::CertificateDer::pem_slice_iter(include_bytes!("../../../tests/fixtures/tls_ca.pem")) {
            roots.add(cert.unwrap()).unwrap();
        }
        builder.with_root_certificates(roots).with_no_client_auth()
    }

    fn server_config(builder: rustls::ConfigBuilder<rustls::ServerConfig, rustls::WantsVerifier>) -> rustls::ServerConfig {
        use rustls::pki_types::pem::PemObject;
        let certs = rustls::pki_types::CertificateDer::pem_slice_iter(include_bytes!("../../../tests/fixtures/tls_cert.pem"))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(include_bytes!("../../../tests/fixtures/tls_key.pem")).unwrap();
        builder.with_no_client_auth().with_single_cert(certs, key).unwrap()
    }

    /// Los builders con el proveedor dado de forma explícita: `client_builder()` y `server_builder()`
    /// leen `RAY_TLS_PQ`, y la prueba no debe depender del entorno de quien la corre.
    fn client_with(hybrid: bool) -> rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier> {
        rustls::ClientConfig::builder_with_provider(Arc::new(provider_with(hybrid))).with_safe_default_protocol_versions().unwrap()
    }

    fn server_with(hybrid: bool) -> rustls::ConfigBuilder<rustls::ServerConfig, rustls::WantsVerifier> {
        rustls::ServerConfig::builder_with_provider(Arc::new(provider_with(hybrid))).with_safe_default_protocol_versions().unwrap()
    }

    #[test]
    fn a_full_handshake_between_two_hybrid_sides_negotiates_the_hybrid() {
        let groups = handshake(client_config(client_with(true)), server_config(server_with(true)));
        assert_eq!(groups, (Some(NamedGroup::X25519MLKEM768), Some(NamedGroup::X25519MLKEM768)));
    }

    #[test]
    fn a_peer_without_the_hybrid_gets_plain_x25519_in_both_directions() {
        let groups = handshake(client_config(client_with(true)), server_config(server_with(false)));
        assert_eq!(groups, (Some(NamedGroup::X25519), Some(NamedGroup::X25519)));
        let groups = handshake(client_config(client_with(false)), server_config(server_with(true)));
        assert_eq!(groups, (Some(NamedGroup::X25519), Some(NamedGroup::X25519)));
    }

    #[test]
    fn the_variable_wins_over_the_project_default_in_both_directions() {
        for default in [true, false] {
            for off in ["0", "off", "false", "no", "OFF", "False", "0 ", " no\r"] {
                assert!(!enabled_for(Some(off), default));
            }
            for on in ["1", "on", "true", "yes", "TRUE", " 1 "] {
                assert!(enabled_for(Some(on), default));
            }
            // Sin variable, vacía o con un valor que no se reconoce: el valor del proyecto.
            for other in [None, Some(""), Some("maybe")] {
                assert_eq!(enabled_for(other, default), default);
            }
        }
    }

    /// Medición a mano: `cargo test -p ray-runtime --release --features tls pqkx -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn measure_the_exchange() {
        const ROUNDS: u32 = 2000;
        for (label, group) in [("hybrid", &X25519MlKem768 as &dyn SupportedKxGroup), ("x25519", classical())] {
            let start = std::time::Instant::now();
            let mut shares = Vec::new();
            for _ in 0..ROUNDS {
                shares.push(group.start().unwrap());
            }
            let generated = start.elapsed();
            let start = std::time::Instant::now();
            let mut replies = Vec::new();
            for share in &shares {
                replies.push(group.start_and_complete(share.pub_key()).unwrap());
            }
            let server = start.elapsed();
            let start = std::time::Instant::now();
            for (share, reply) in shares.into_iter().zip(&replies) {
                share.complete(&reply.pub_key).unwrap();
            }
            let completed = start.elapsed();
            println!("{label}: client {:?} server {:?}", (generated + completed) / ROUNDS, server / ROUNDS);
        }
    }
}
