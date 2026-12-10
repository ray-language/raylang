//! **TLS de producción** (rustls) para el binario transpilado (P2.b, Paso 1).
//!
//! **Modelo BLOQUEANTE** (`rustls::StreamOwned`): el binario nativo usa hilos de SO reales, así que —a
//! diferencia de la VM, que hace I/O no-bloqueante con cesión de fibras— el I/O TLS puede bloquear como
//! el intérprete. Un [`TlsStream`] envuelve la sesión rustls + su `TcpStream`; `read`/`write_all` conducen
//! el handshake automáticamente en la primera I/O.
//!
//! El binario transpilado guarda cada `TlsStream` en su registro de handles (una variante nueva) tras un
//! `Arc<Mutex<…>>` propio: así el I/O TLS bloqueante NO retiene el lock global del registro (varias
//! conexiones concurrentes, cada una en su hilo, no se serializan).
//!
//! Sin la feature `tls`, todo es un *stub* (`Err`/panic inalcanzable): el binario compila sin rustls.

#[cfg(feature = "tls")]
mod imp {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Arc;

    /// Una conexión TLS bloqueante: sesión rustls + socket, vía `StreamOwned`. Es un enum cliente/servidor
    /// porque `StreamOwned` exige el tipo de sesión CONCRETO (el enum unificado `rustls::Connection` no
    /// cumple los bounds de `Deref`); cada variante concreta sí.
    pub enum TlsStream {
        Client(rustls::StreamOwned<rustls::ClientConnection, TcpStream>),
        Server(rustls::StreamOwned<rustls::ServerConnection, TcpStream>),
    }

    /// Por qué falló una escritura con plazos ([`TlsStream::write_all_deadlines`]): venció el
    /// plazo de lectura (la espera al peer durante el handshake), el de escritura, u otro error.
    #[derive(Debug)]
    pub enum WriteFail {
        ReadTimeout,
        WriteTimeout,
        Io(std::io::Error),
    }

    /// El peer cerró el TCP antes de terminar el handshake (mismo texto en la VM).
    pub const TLS_HANDSHAKE_EOF: &str = "tls: the peer closed the connection during the handshake";

    /// IDEAS §117: un `UnexpectedEof` MIENTRAS el handshake sigue en curso es «el peer cerró a
    /// medio saludo», con nombre; cualquier otro error pasa tal cual. Se aplica en TODA llamada
    /// que conduce el handshake (read, write, complete_io), no solo en la lectura.
    fn handshake_eof(e: std::io::Error, handshaking: bool) -> std::io::Error {
        if handshaking && e.kind() == std::io::ErrorKind::UnexpectedEof {
            std::io::Error::new(std::io::ErrorKind::UnexpectedEof, TLS_HANDSHAKE_EOF)
        } else {
            e
        }
    }

    impl TlsStream {
        /// La dirección del peer del socket TCP subyacente (M123: `net.peer_addr` sobre un handle TLS).
        pub fn peer_addr(&self) -> std::io::Result<std::net::SocketAddr> {
            match self {
                TlsStream::Client(s) => s.sock.peer_addr(),
                TlsStream::Server(s) => s.sock.peer_addr(),
            }
        }

        /// El certificado del peer en DER (el primero de la cadena), o `None` si no presentó
        /// (lado servidor sin client-auth). M124: la materia prima de `net.tls_peer_cert`.
        pub fn peer_cert_der(&self) -> Option<Vec<u8>> {
            match self {
                TlsStream::Client(s) => s.conn.peer_certificates().and_then(|c| c.first()).map(|c| c.to_vec()),
                TlsStream::Server(s) => s.conn.peer_certificates().and_then(|c| c.first()).map(|c| c.to_vec()),
            }
        }

        /// La escritura de un handle en el camino hilo-por-tarea (sockets BLOQUEANTES: los plazos
        /// son el SO_RCVTIMEO y el SO_SNDTIMEO del socket, así que `_read_ms`/`_write_ms` no se
        /// usan, y cada plazo es POR OPERACIÓN del socket —se renueva en cada `recv`/`send`—, no
        /// un límite absoluto de la llamada como con fibras). Misma regla en lo demás: si la
        /// sesión aún negocia se conduce antes el handshake, que es esperar al peer. Si solo hay
        /// plazo de escritura, o es menor que el de lectura, el `recv` del handshake no lo
        /// respetaría (SO_SNDTIMEO no acota un `recv`): se le presta mientras dura el handshake y
        /// después se repone el de lectura.
        #[cfg(not(feature = "fibers"))]
        pub fn write_all_deadlines(&mut self, data: &[u8], _read_ms: i64, _write_ms: i64) -> Result<(), WriteFail> {
            let expired = |e: &std::io::Error| e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut;
            if self.is_handshaking() {
                let (read, write) = match self {
                    TlsStream::Client(s) => (s.sock.read_timeout().ok().flatten(), s.sock.write_timeout().ok().flatten()),
                    TlsStream::Server(s) => (s.sock.read_timeout().ok().flatten(), s.sock.write_timeout().ok().flatten()),
                };
                // El plazo de escritura es de la llamada entera: si es el que vence antes (o el
                // único), es el que tiene que cortar el `recv` del handshake.
                let lent = match (read, write) {
                    (None, Some(_)) => true,
                    (Some(r), Some(w)) => w < r,
                    _ => false,
                };
                if lent {
                    let _ = self.set_read_timeout(write);
                }
                let mut failed = None;
                while self.is_handshaking() {
                    if let Err(e) = self.complete_io_once() {
                        failed = Some(e);
                        break;
                    }
                }
                if lent {
                    let _ = self.set_read_timeout(read);
                }
                if let Some(e) = failed {
                    return Err(if !expired(&e) {
                        WriteFail::Io(e)
                    } else if lent {
                        WriteFail::WriteTimeout
                    } else {
                        WriteFail::ReadTimeout
                    });
                }
            }
            self.write_all(data).map_err(|e| if expired(&e) { WriteFail::WriteTimeout } else { WriteFail::Io(e) })
        }

        /// El SO_RCVTIMEO del socket (el camino hilo-por-tarea, sockets bloqueantes): para que
        /// `net.set_read_timeout` alcance un handle que ya subió a TLS.
        pub fn set_read_timeout(&self, d: Option<std::time::Duration>) -> std::io::Result<()> {
            match self {
                TlsStream::Client(s) => s.sock.set_read_timeout(d),
                TlsStream::Server(s) => s.sock.set_read_timeout(d),
            }
        }

        /// El SO_SNDTIMEO del socket (raysec #234; el camino hilo-por-tarea, sockets bloqueantes).
        pub fn set_write_timeout(&self, d: Option<std::time::Duration>) -> std::io::Result<()> {
            match self {
                TlsStream::Client(s) => s.sock.set_write_timeout(d),
                TlsStream::Server(s) => s.sock.set_write_timeout(d),
            }
        }

        /// ¿El handshake sigue en curso? (el certificado del peer solo está tras completarlo). El
        /// runtime emitido lo consulta al escribir: la escritura que conduce el handshake espera
        /// al peer, y esa espera la acota el plazo de LECTURA del handle.
        pub fn is_handshaking(&self) -> bool {
            match self {
                TlsStream::Client(s) => s.conn.is_handshaking(),
                TlsStream::Server(s) => s.conn.is_handshaking(),
            }
        }

        /// Una vuelta de `complete_io` (conduce el handshake sobre el socket subyacente).
        fn complete_io_once(&mut self) -> std::io::Result<()> {
            match self {
                TlsStream::Client(s) => s.conn.complete_io(&mut s.sock).map(|_| ()).map_err(|e| handshake_eof(e, true)),
                TlsStream::Server(s) => s.conn.complete_io(&mut s.sock).map(|_| ()).map_err(|e| handshake_eof(e, true)),
            }
        }

        /// M124: el resumen del certificado del peer (`net.tls_peer_cert`). `tls_connect` deja el
        /// handshake para la primera I/O, así que aquí se CONDUCE si sigue pendiente (acotado a
        /// 10 s): con fibras, WouldBlock aparca la fibra (`wait_ready`); sin fibras el socket es
        /// bloqueante y `complete_io` simplemente bloquea.
        pub fn peer_cert_summary(&mut self) -> Result<crate::x509::CertSummary, String> {
            self.finish_handshake()?;
            let der = self.peer_cert_der().ok_or_else(|| "the peer presented no certificate".to_string())?;
            crate::x509::cert_summary(&der)
        }

        /// raygrpc #384: el protocolo ALPN negociado (`net.tls_alpn`); `""` si no se negoció
        /// ninguno. Conduce el handshake pendiente como `peer_cert_summary`.
        pub fn alpn(&mut self) -> Result<String, String> {
            self.finish_handshake()?;
            let p = match self {
                TlsStream::Client(s) => s.conn.alpn_protocol(),
                TlsStream::Server(s) => s.conn.alpn_protocol(),
            };
            Ok(p.map(|p| String::from_utf8_lossy(p).into_owned()).unwrap_or_default())
        }

        /// raycert #379: la cadena que presentó el peer, en DER y con la hoja primero
        /// (`net.tls_peer_chain`). Conduce el handshake pendiente como `peer_cert_summary`.
        pub fn peer_chain_der(&mut self) -> Result<Vec<Vec<u8>>, String> {
            self.finish_handshake()?;
            let chain = match self {
                TlsStream::Client(s) => s.conn.peer_certificates().map(|c| c.iter().map(|d| d.to_vec()).collect::<Vec<_>>()),
                TlsStream::Server(s) => s.conn.peer_certificates().map(|c| c.iter().map(|d| d.to_vec()).collect::<Vec<_>>()),
            };
            chain.filter(|c| !c.is_empty()).ok_or_else(|| "the peer presented no certificate".to_string())
        }

        /// Conduce el handshake si sigue pendiente (acotado a 10 s con fibras; sin fibras el
        /// socket es bloqueante y manda su propio plazo).
        fn finish_handshake(&mut self) -> Result<(), String> {
            #[cfg(feature = "fibers")]
            {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                self.handshake_until(Some(deadline)).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::TimedOut {
                        "TLS handshake timeout".to_string()
                    } else {
                        e.to_string()
                    }
                })
            }
            #[cfg(not(feature = "fibers"))]
            {
                // Socket bloqueante: si vence su SO_RCVTIMEO sale como WouldBlock/TimedOut; se
                // nombra igual que el tope de 10 s del camino con fibras y de la VM.
                while self.is_handshaking() {
                    self.complete_io_once().map_err(|e| {
                        if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut {
                            "TLS handshake timeout".to_string()
                        } else {
                            e.to_string()
                        }
                    })?;
                }
                Ok(())
            }
        }

        /// Lee hasta `buf.len()` octetos de texto plano (descifra; conduce el handshake si hace falta).
        /// `Ok(0)` = fin de la conexión.
        pub fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let r = match self {
                TlsStream::Client(s) => s.read(buf),
                TlsStream::Server(s) => s.read(buf),
            };
            // Un peer que cierra el TCP sin `close_notify` TRAS el handshake es un EOF, no un error
            // — como en la VM (`builtins::tls_read`): muchos servidores HTTP con `Connection: close`
            // lo hacen, y el cuerpo ya delimitado por el cierre llegó entero (lo destapó #250).
            // DURANTE el handshake es un error (IDEAS §117): no hubo conexión, y un «EOF limpio»
            // haría pasar un peer que murió a medio saludo por una petición vacía.
            match r {
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !self.is_handshaking() => Ok(0),
                Err(e) => Err(handshake_eof(e, self.is_handshaking())),
                other => other,
            }
        }
        /// Escribe TODO `data` (cifra) y lo vacía al socket.
        pub fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
            // La escritura también conduce el handshake (`tls_connect` lo deja para la primera I/O).
            match self {
                TlsStream::Client(s) => {
                    let hs = s.conn.is_handshaking();
                    s.write_all(data).and_then(|_| s.flush()).map_err(|e| handshake_eof(e, hs))
                }
                TlsStream::Server(s) => {
                    let hs = s.conn.is_handshaking();
                    s.write_all(data).and_then(|_| s.flush()).map_err(|e| handshake_eof(e, hs))
                }
            }
        }
    }

    // ─── F4 (arco de concurrencia nativa): I/O TLS apto para FIBRAS ────────────────────────────
    //
    // Con `--fibers` los sockets son NO-bloqueantes: `read`/`write_all` de arriba devolverían
    // WouldBlock (incluido el handshake, que StreamOwned conduce dentro de la primera I/O). Estas
    // variantes esperan readiness y reintentan: en fibra APARCAN (park del reactor), fuera hacen
    // poll(2). La DIRECCIÓN de la espera sale de la sesión rustls (`wants_write`): el handshake
    // alterna lecturas y escrituras, y aparcar por lectura cuando toca escribir interbloquearía.
    #[cfg(feature = "fibers")]
    impl TlsStream {
        fn raw_fd(&self) -> i32 {
            // M182: en Windows el "fd" del reactor es el SOCKET (WSAPoll), truncado a i32 como en
            // el resto del runtime (los handles de Winsock son valores pequeños).
            #[cfg(unix)]
            use std::os::fd::AsRawFd;
            #[cfg(windows)]
            use std::os::windows::io::AsRawSocket;
            match self {
                #[cfg(unix)]
                TlsStream::Client(s) => s.sock.as_raw_fd(),
                #[cfg(unix)]
                TlsStream::Server(s) => s.sock.as_raw_fd(),
                #[cfg(windows)]
                TlsStream::Client(s) => s.sock.as_raw_socket() as i32,
                #[cfg(windows)]
                TlsStream::Server(s) => s.sock.as_raw_socket() as i32,
            }
        }

        fn wants_write(&self) -> bool {
            match self {
                TlsStream::Client(s) => s.conn.wants_write(),
                TlsStream::Server(s) => s.conn.wants_write(),
            }
        }

        /// Marca el socket subyacente como (no-)bloqueante. Lo llama el runtime emitido con
        /// `--fibers` justo tras crear la sesión (los sockets aceptados/upgradeados ya vienen
        /// no-bloqueantes de F2; esto cubre los de `connect`/`connect_h2`, que nacen aquí).
        pub fn set_nonblocking(&self, nb: bool) -> std::io::Result<()> {
            match self {
                TlsStream::Client(s) => s.sock.set_nonblocking(nb),
                TlsStream::Server(s) => s.sock.set_nonblocking(nb),
            }
        }

        /// Como [`TlsStream::read`], esperando readiness en WouldBlock. `timeout_ms > 0` acota la
        /// operación completa (el read-timeout M56.4); vencido → `ErrorKind::TimedOut` (el
        /// llamador lo normaliza a "read timeout", byte-idéntico a la VM).
        pub fn read_wait(&mut self, buf: &mut [u8], timeout_ms: i64) -> std::io::Result<usize> {
            let deadline = if timeout_ms > 0 {
                Some(std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64))
            } else {
                None
            };
            loop {
                match self.read(buf) {
                    Ok(n) => return Ok(n),
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::Interrupted =>
                    {
                        self.wait_ready(deadline)?;
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        /// Conduce el handshake pendiente esperando readiness en WouldBlock, hasta `deadline`
        /// (`None` = sin plazo); vencido → `ErrorKind::TimedOut`.
        fn handshake_until(&mut self, deadline: Option<std::time::Instant>) -> std::io::Result<()> {
            while self.is_handshaking() {
                match self.complete_io_once() {
                    Ok(()) => {}
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::Interrupted =>
                    {
                        self.wait_ready(deadline)?;
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }

        /// La escritura de un handle con sus dos plazos (ms; 0 = sin plazo), para el runtime
        /// emitido. Si la sesión aún negocia —tras `tls_connect`/`tls_upgrade` el handshake lo
        /// conduce la primera E/S— primero se conduce el handshake y después se escribe:
        ///
        /// - El plazo de ESCRITURA es de la llamada entera (handshake + cifrar y vaciar los
        ///   datos): un solo límite, no uno por fase.
        /// - El handshake es esperar a que el peer conteste, así que además lo acota el plazo de
        ///   LECTURA. Manda el que venza antes, y el error dice cuál fue.
        ///
        /// Conducir el handshake aquí (en vez de encolar el texto y volver) es lo que hace que
        /// un cliente que escribe y cierra sin leer entregue sus datos.
        pub fn write_all_deadlines(&mut self, data: &[u8], read_ms: i64, write_ms: i64) -> Result<(), WriteFail> {
            // Un solo `now` para los dos: a plazos IGUALES corta el de lectura (la espera al peer),
            // como en el camino sin fibras y en la VM.
            let now = std::time::Instant::now();
            let after = |ms: i64| (ms > 0).then(|| now + std::time::Duration::from_millis(ms as u64));
            let write_deadline = after(write_ms);
            if self.is_handshaking() {
                let read_deadline = after(read_ms);
                let (deadline, read_first) = match (read_deadline, write_deadline) {
                    (Some(r), Some(w)) if w < r => (Some(w), false),
                    (None, Some(w)) => (Some(w), false),
                    (r, _) => (r, true),
                };
                self.handshake_until(deadline).map_err(|e| {
                    if e.kind() != std::io::ErrorKind::TimedOut {
                        WriteFail::Io(e)
                    } else if read_first {
                        WriteFail::ReadTimeout
                    } else {
                        WriteFail::WriteTimeout
                    }
                })?;
            }
            self.write_all_until(data, write_deadline).map_err(|e| {
                if e.kind() == std::io::ErrorKind::TimedOut { WriteFail::WriteTimeout } else { WriteFail::Io(e) }
            })
        }

        /// El cuerpo de la escritura: cifra y vacía `data` esperando readiness, hasta `deadline`.
        fn write_all_until(&mut self, data: &[u8], deadline: Option<std::time::Instant>) -> std::io::Result<()> {
            // M351: `write` (cifra al búfer de rustls) y `flush` (vacía al socket) se tratan POR
            // SEPARADO. Antes iban encadenados y un `flush` con WouldBlock descartaba el `n` que
            // `write` ya había aceptado: el reintento volvía a cifrar los mismos bytes y el peer
            // recibía el texto DUPLICADO ("220 hi220 hi" en el primer mensaje tras el handshake).
            let mut off = 0;
            while off < data.len() {
                let r = match self {
                    TlsStream::Client(s) => {
                        use std::io::Write;
                        s.write(&data[off..])
                    }
                    TlsStream::Server(s) => {
                        use std::io::Write;
                        s.write(&data[off..])
                    }
                };
                match r {
                    Ok(n) => off += n,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::Interrupted =>
                    {
                        self.wait_ready(deadline)?;
                    }
                    Err(e) => return Err(e),
                }
            }
            loop {
                let r = match self {
                    TlsStream::Client(s) => {
                        use std::io::Write;
                        s.flush()
                    }
                    TlsStream::Server(s) => {
                        use std::io::Write;
                        s.flush()
                    }
                };
                match r {
                    Ok(()) => return Ok(()),
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::Interrupted =>
                    {
                        self.wait_ready(deadline)?;
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        /// Espera la readiness que la sesión NECESITA (escritura si rustls tiene datos pendientes
        /// de vaciar; lectura si espera del peer). Vencido el plazo → `TimedOut`.
        fn wait_ready(&self, deadline: Option<std::time::Instant>) -> std::io::Result<()> {
            let fd = self.raw_fd();
            // El plazo (si lo hay) acota la operación entera, en la dirección que toque: la de una
            // lectura (`read_wait`) o la de una escritura (`write_all_deadlines`, raysec #234).
            let ms = match deadline {
                None => 0,
                Some(d) => {
                    let rem = d.saturating_duration_since(std::time::Instant::now()).as_millis() as i64;
                    if rem <= 0 {
                        return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
                    }
                    rem
                }
            };
            let timed_out = if self.wants_write() {
                crate::fibers::wait_writable_timeout(fd, ms)
            } else {
                crate::fibers::wait_readable_timeout(fd, ms)
            };
            if timed_out {
                return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
            }
            Ok(())
        }
    }

    /// Las configs de cliente NO reanudan sesiones: cada conexión hace el handshake entero. Así el
    /// certificado se verifica en cada conexión y `tls_peer_cert` / `tls_peer_chain` devuelven el que
    /// el servidor presenta AHORA (una sesión reanudada devuelve el de la original: un monitor de
    /// certificados vería el viejo tras una rotación); y rustls no guarda por nombre de servidor el
    /// grupo de intercambio elegido, que dejaría sin híbrido post-cuántico las conexiones posteriores
    /// a un nombre que una vez negoció en clásico (DESIGN §532).
    fn client_resumption() -> rustls::client::Resumption {
        rustls::client::Resumption::disabled()
    }

    /// Config de cliente: raíces de Mozilla + (como curl) los certificados extra de `SSL_CERT_FILE` (una CA
    /// propia o —en pruebas— una autofirmada). Es la de la VM y la del nativo.
    pub fn client_config() -> Arc<rustls::ClientConfig> {
        // Una sola por proceso: las raíces no se reparsean en cada conexión. `SSL_CERT_FILE` se lee
        // aquí, en el primer uso de TLS del proceso.
        static C: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
        C.get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            if let Ok(path) = std::env::var("SSL_CERT_FILE") {
                use rustls::pki_types::pem::PemObject;
                let mut added = 0;
                if let Ok(certs) = rustls::pki_types::CertificateDer::pem_file_iter(&path) {
                    for cert in certs.flatten() {
                        if roots.add(cert).is_ok() {
                            added += 1;
                        }
                    }
                }
                // Se lee una sola vez: un archivo que no está o no trae certificados se queda así
                // hasta reiniciar, y sin aviso el síntoma sería un `UnknownIssuer` sin explicación.
                if added == 0 && !path.is_empty() {
                    eprintln!("warning: SSL_CERT_FILE={path:?} could not be read or holds no certificate; only the built-in roots are trusted");
                }
            }
            let mut cfg = crate::pqkx::client_builder().with_root_certificates(roots).with_no_client_auth();
            cfg.resumption = client_resumption();
            Arc::new(cfg)
        })
        .clone()
    }

    /// La config por defecto ofreciendo ALPN `h2`. Cacheada.
    pub fn h2_client_config() -> Arc<rustls::ClientConfig> {
        static C: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
        C.get_or_init(|| {
            let mut cfg = (*client_config()).clone();
            cfg.alpn_protocols = vec![b"h2".to_vec()];
            Arc::new(cfg)
        })
        .clone()
    }

    /// Config de servidor a partir de los PEM de la cadena de certificados y la clave privada. No se cachea
    /// (cada servidor puede tener su propio certificado). Es la de la VM y la del nativo.
    pub fn server_config(cert_pem: &str, key_pem: &str, alpn: Vec<Vec<u8>>) -> Result<Arc<rustls::ServerConfig>, String> {
        use rustls::pki_types::pem::PemObject;
        let certs: Vec<rustls::pki_types::CertificateDer<'static>> =
            rustls::pki_types::CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                .collect::<Result<_, _>>()
                .map_err(|e| format!("invalid certificate: {e}"))?;
        if certs.is_empty() {
            return Err(crate::tls::pem_path_hint("certificate", cert_pem).unwrap_or_else(|| "the PEM contains no certificate".to_string()));
        }
        let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
            .map_err(|e| crate::tls::pem_path_hint("key", key_pem).unwrap_or_else(|| format!("invalid private key: {e}")))?;
        let mut cfg = crate::pqkx::server_builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| e.to_string())?;
        cfg.alpn_protocols = alpn;
        Ok(Arc::new(cfg))
    }

    /// Conecta un TCP a `host:port` y lo envuelve en una sesión TLS de cliente (verifica el cert vía SNI).
    /// El handshake ocurre en la primera I/O (`StreamOwned` lo conduce).
    pub fn connect(host: &str, port: i64) -> Result<TlsStream, String> {
        let sn = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| format!("invalid server name for TLS: {host}"))?;
        let conn = rustls::ClientConnection::new(client_config(), sn).map_err(|e| e.to_string())?;
        let sock = TcpStream::connect((host, port as u16)).map_err(|e| e.to_string())?;
        Ok(TlsStream::Client(rustls::StreamOwned::new(conn, sock)))
    }

    /// Como [`connect`] pero ofreciendo ALPN `h2` (HTTP/2). Completa el handshake (bloqueante) para poder
    /// exigir que el servidor negocie `h2`; si no, error.
    pub fn connect_h2(host: &str, port: i64) -> Result<TlsStream, String> {
        let sn = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| format!("invalid server name for TLS: {host}"))?;
        let mut conn = rustls::ClientConnection::new(h2_client_config(), sn).map_err(|e| e.to_string())?;
        let mut sock = TcpStream::connect((host, port as u16)).map_err(|e| e.to_string())?;
        while conn.is_handshaking() {
            conn.complete_io(&mut sock).map_err(|e| handshake_eof(e, true).to_string())?;
        }
        match conn.alpn_protocol() {
            Some(p) if p == b"h2" => {}
            _ => return Err("the server did not negotiate HTTP/2 (ALPN 'h2')".to_string()),
        }
        Ok(TlsStream::Client(rustls::StreamOwned::new(conn, sock)))
    }

    /// rayreq #250: un verificador que ACEPTA cualquier certificado del servidor (autofirmado,
    /// caducado, de otro nombre) pero sigue comprobando las firmas del handshake con el proveedor
    /// `ring` — la conexión va cifrada, solo que sin saber con quién. Para clientes de desarrollo
    /// contra un servidor local; nunca por defecto.
    #[derive(Debug)]
    struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

    impl rustls::client::danger::ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &rustls::pki_types::CertificateDer<'_>,
            _intermediates: &[rustls::pki_types::CertificateDer<'_>],
            _server_name: &rustls::pki_types::ServerName<'_>,
            _ocsp: &[u8],
            _now: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &rustls::pki_types::CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &rustls::pki_types::CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    /// rayreq #250: la config de cliente SIN verificar el certificado (ver [`NoVerify`]). La comparten
    /// la VM (`builtins::tls_upgrade_insecure`) y el nativo ([`upgrade_insecure`]).
    pub fn insecure_client_config() -> Arc<rustls::ClientConfig> {
        static C: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
        C.get_or_init(|| {
            let provider = crate::pqkx::provider();
            let mut cfg = crate::pqkx::client_builder()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
                .with_no_client_auth();
            cfg.resumption = client_resumption();
            Arc::new(cfg)
        })
        .clone()
    }

    /// raygrpc #387: la config de cliente de UNA conexión — `protocols` son los nombres ALPN
    /// separados por comas (vacío = sin ALPN); `ca_pem` no vacío hace que se confíe SOLO en esas
    /// autoridades (lo que hace `grpcurl -cacert`: una CA propia sin tocar `SSL_CERT_FILE`, que
    /// es de todo el proceso); `insecure` no verifica el certificado (desarrollo). Sin `ca_pem`
    /// ni `insecure`, las raíces de siempre (webpki + `SSL_CERT_FILE`).
    pub fn client_config_opts(protocols: &str, ca_pem: &str, insecure: bool) -> Result<Arc<rustls::ClientConfig>, String> {
        let alpn = super::parse_alpn(protocols)?;
        let mut cfg = if insecure {
            (*insecure_client_config()).clone()
        } else if ca_pem.trim().is_empty() {
            // Las raíces de siempre: un clon de la config compartida (no reanuda sesiones).
            (*client_config()).clone()
        } else {
            use rustls::pki_types::pem::PemObject;
            let mut roots = rustls::RootCertStore::empty();
            let mut added = 0;
            for cert in rustls::pki_types::CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
                let cert = cert.map_err(|e| format!("invalid CA certificate (PEM): {e}"))?;
                roots.add(cert).map_err(|e| format!("invalid CA certificate: {e}"))?;
                added += 1;
            }
            if added == 0 {
                return Err("the CA text holds no PEM certificate (pass the PEM text, not a path)".to_string());
            }
            let mut own = crate::pqkx::client_builder().with_root_certificates(roots).with_no_client_auth();
            own.resumption = client_resumption();
            own
        };
        cfg.alpn_protocols = alpn;
        Ok(Arc::new(cfg))
    }

    /// raygrpc #387: conexión TLS de cliente con opciones por conexión (ver
    /// [`client_config_opts`]). Completa el handshake (bloqueante), para que el ALPN negociado
    /// se pueda consultar al volver; no exige ninguno: lo comprueba quien llama.
    pub fn connect_opts(host: &str, port: i64, protocols: &str, ca_pem: &str, insecure: bool) -> Result<TlsStream, String> {
        let cfg = client_config_opts(protocols, ca_pem, insecure)?;
        let sn = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| format!("invalid server name for TLS: {host}"))?;
        let mut conn = rustls::ClientConnection::new(cfg, sn).map_err(|e| e.to_string())?;
        let mut sock = TcpStream::connect((host, port as u16)).map_err(|e| e.to_string())?;
        while conn.is_handshaking() {
            conn.complete_io(&mut sock).map_err(|e| handshake_eof(e, true).to_string())?;
        }
        Ok(TlsStream::Client(rustls::StreamOwned::new(conn, sock)))
    }

    /// rayreq #250: como [`upgrade`], sin verificar el certificado del servidor.
    pub fn upgrade_insecure(sock: TcpStream, host: &str) -> Result<TlsStream, String> {
        let sn = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| format!("invalid server name for TLS: {host}"))?;
        let conn = rustls::ClientConnection::new(insecure_client_config(), sn).map_err(|e| e.to_string())?;
        Ok(TlsStream::Client(rustls::StreamOwned::new(conn, sock)))
    }

    /// Envuelve un `TcpStream` YA conectado en una sesión TLS de cliente (STARTTLS), verificando el cert
    /// contra `host`. El simétrico de [`accept`].
    pub fn upgrade(sock: TcpStream, host: &str) -> Result<TlsStream, String> {
        let sn = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| format!("invalid server name for TLS: {host}"))?;
        let conn = rustls::ClientConnection::new(client_config(), sn).map_err(|e| e.to_string())?;
        Ok(TlsStream::Client(rustls::StreamOwned::new(conn, sock)))
    }

    /// Envuelve un `TcpStream` ya aceptado en una sesión TLS de servidor con el certificado/clave PEM.
    pub fn accept(sock: TcpStream, cert_pem: &str, key_pem: &str) -> Result<TlsStream, String> {
        accept_alpn(sock, cert_pem, key_pem, "")
    }

    /// raygrpc #384: como [`accept`], anunciando los protocolos ALPN de `protocols` (separados
    /// por comas, en orden de preferencia del servidor; vacío = sin ALPN).
    pub fn accept_alpn(sock: TcpStream, cert_pem: &str, key_pem: &str, protocols: &str) -> Result<TlsStream, String> {
        let cfg = server_config(cert_pem, key_pem, super::parse_alpn(protocols)?)?;
        let conn = rustls::ServerConnection::new(cfg).map_err(|e| e.to_string())?;
        Ok(TlsStream::Server(rustls::StreamOwned::new(conn, sock)))
    }

    #[cfg(test)]
    mod tests {
        /// Un handshake en memoria contra `server`; devuelve si fue completo o reanudado.
        fn handshake_kind(client: std::sync::Arc<rustls::ClientConfig>, server: std::sync::Arc<rustls::ServerConfig>) -> rustls::HandshakeKind {
            let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
            let mut client = rustls::ClientConnection::new(client, name).unwrap();
            let mut server = rustls::ServerConnection::new(server).unwrap();
            // Unas vueltas de más tras el handshake: el servidor manda sus tickets después.
            for _ in 0..12 {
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
            assert!(!client.is_handshaking(), "el handshake no terminó");
            client.handshake_kind().expect("handshake terminado")
        }

        /// El servidor es UNO para las dos conexiones (reparte tickets y los aceptaría): si la
        /// segunda no reanuda es porque el cliente no lo intenta.
        #[test]
        fn a_reconnection_does_a_full_handshake_and_never_resumes() {
            let server = super::server_config(
                include_str!("../../../tests/fixtures/tls_cert.pem"),
                include_str!("../../../tests/fixtures/tls_key.pem"),
                Vec::new(),
            )
            .unwrap();
            let client = super::insecure_client_config();
            for attempt in 0..3 {
                assert_eq!(handshake_kind(client.clone(), server.clone()), rustls::HandshakeKind::Full, "conexión {attempt}");
            }
            // Y la prueba de que el montaje detecta una reanudación: con el almacén por defecto de
            // rustls la segunda conexión SÍ reanuda.
            let mut resuming = (*client).clone();
            resuming.resumption = rustls::client::Resumption::in_memory_sessions(8);
            let resuming = std::sync::Arc::new(resuming);
            assert_eq!(handshake_kind(resuming.clone(), server.clone()), rustls::HandshakeKind::Full);
            assert_eq!(handshake_kind(resuming, server), rustls::HandshakeKind::Resumed);
        }

        #[test]
        fn every_default_client_config_shares_the_cached_base() {
            let base = super::client_config();
            assert!(std::sync::Arc::ptr_eq(&base, &super::client_config()));
            assert_eq!(super::h2_client_config().alpn_protocols, vec![b"h2".to_vec()]);
            assert!(base.alpn_protocols.is_empty());

        }
    }
}

#[cfg(feature = "tls")]
pub use imp::{accept, accept_alpn, server_config, client_config, client_config_opts, h2_client_config, connect, connect_h2, connect_opts, insecure_client_config, upgrade, upgrade_insecure, TlsStream, WriteFail};

// --- Stubs sin la feature `tls` (el binario compila sin rustls; el consumidor no los alcanza) ---
#[cfg(not(feature = "tls"))]
mod stub {
    use std::net::TcpStream;

    /// Sin la feature `tls`, `TlsStream` es un tipo vacío inalcanzable (el consumidor lo gatea por checker).
    pub struct TlsStream(std::convert::Infallible);
    impl TlsStream {
        pub fn peer_addr(&self) -> std::io::Result<std::net::SocketAddr> {
            match self.0 {}
        }
        pub fn peer_cert_der(&self) -> Option<Vec<u8>> {
            match self.0 {}
        }
        pub fn peer_cert_summary(&mut self) -> Result<crate::x509::CertSummary, String> {
            match self.0 {}
        }
        pub fn peer_chain_der(&mut self) -> Result<Vec<Vec<u8>>, String> {
            match self.0 {}
        }
        pub fn alpn(&mut self) -> Result<String, String> {
            match self.0 {}
        }
        pub fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0 {}
        }
        pub fn write_all(&mut self, _data: &[u8]) -> std::io::Result<()> {
            match self.0 {}
        }
    }
    const UNAVAIL: &str = "TLS not available (build without the 'tls' feature)";
    pub fn connect(_host: &str, _port: i64) -> Result<TlsStream, String> { Err(UNAVAIL.to_string()) }
    pub fn connect_h2(_host: &str, _port: i64) -> Result<TlsStream, String> { Err(UNAVAIL.to_string()) }
    pub fn connect_opts(_host: &str, _port: i64, _protocols: &str, _ca_pem: &str, _insecure: bool) -> Result<TlsStream, String> {
        Err(UNAVAIL.to_string())
    }
    pub fn upgrade(_sock: TcpStream, _host: &str) -> Result<TlsStream, String> { Err(UNAVAIL.to_string()) }
    pub fn upgrade_insecure(_sock: TcpStream, _host: &str) -> Result<TlsStream, String> { Err(UNAVAIL.to_string()) }
    pub fn accept(_sock: TcpStream, _cert_pem: &str, _key_pem: &str) -> Result<TlsStream, String> {
        Err(UNAVAIL.to_string())
    }
    pub fn accept_alpn(_sock: TcpStream, _cert_pem: &str, _key_pem: &str, _protocols: &str) -> Result<TlsStream, String> {
        Err(UNAVAIL.to_string())
    }
}

#[cfg(not(feature = "tls"))]
pub use stub::{accept, accept_alpn, connect, connect_h2, connect_opts, upgrade, upgrade_insecure, TlsStream};

/// raygrpc #384: la lista de protocolos ALPN de `tls_accept_alpn` (separados por comas) en la
/// forma que pide rustls. Un nombre ALPN ocupa de 1 a 255 bytes (RFC 7301 §3.1); vacío = sin ALPN.
pub fn parse_alpn(protocols: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    if protocols.is_empty() {
        return Ok(out);
    }
    for p in protocols.split(',') {
        if p.is_empty() || p.len() > 255 {
            return Err(format!("invalid ALPN protocol name '{p}': it must be 1 to 255 bytes long"));
        }
        out.push(p.as_bytes().to_vec());
    }
    Ok(out)
}

/// raysql #301: `tls_accept(h, cert, key)` toma el TEXTO PEM; quien pasa la RUTA del archivo recibía
/// «the PEM contains no certificate». Si el argumento no empieza por `-----BEGIN`, es una sola línea
/// corta y existe como archivo, el error lo dice.
pub fn pem_path_hint(what: &str, pem: &str) -> Option<String> {
    let t = pem.trim();
    if !t.starts_with("-----BEGIN") && !t.contains('\n') && !t.is_empty() && t.len() < 4096 && std::path::Path::new(t).is_file() {
        Some(format!("the {what} argument looks like a file path ('{t}'): pass the PEM text (fs.read_file), not the path"))
    } else {
        None
    }
}
