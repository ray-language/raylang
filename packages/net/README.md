# `net` — el paquete de red de raylang (adicional, **no** embebido)

A diferencia de la biblioteca estándar (`std/`, embebida en el binario base), el tier de **red y
protocolos** vive aquí, en un **paquete adicional**: son librerías que dependen de sockets/TLS o que solo
interesan a quien construye servicios, y serían peso muerto en el binario de todo el mundo. Se apoyan en
las `std/` embebidas para lo fundacional (`from std/base64 import …`).

Este es el **tier 2** del ecosistema (paquete adicional, no embebido). La regla de qué va aquí vs. en `std/`
vs. como demo en `examples/` está en la **política de tiers** ([DESIGN.md](../../DESIGN.md) §53); la
instalación es por nombre desde el índice (`ray add net`); la dependencia de ruta/git en `ray.toml` queda
para el monorepo o un pin sin índice.

**Criptografía de producción (M43)**: el módulo `net/crypto` expone SHA/HMAC/Ed25519 respaldados por
`ring` (tiempo constante, auditado) en la forma (`[int]`/hex) que estos módulos consumen. Las
implementaciones en raylang puro (`examples/web/sha256.ray`, etc.) se conservan como **demostración del
lenguaje**, no como el backend de producción: correctas, pero sobre la VM interpretada no garantizan
resistencia a canales laterales de temporización (requisito para tocar secretos reales).

## Cómo usarlo

Declara el paquete en tu `ray.toml`. El camino recomendado es el **índice** (`ray add net`
lo escribe por ti; con el índice oficial por defecto no hay nada que configurar):

```toml
[dependencies]
net = "^0.15"
```

Si desarrollas en el monorepo, por ruta (`net = "path:../ruta/a/packages/net"`); la dependencia
git directa (`git+https://github.com/ray-language/net@v0.3.7`) queda para un pin sin índice.

y luego importa el módulo que necesites (como con `std/`):

```rust
import net/jwt;

fn main() -> int {
    let tok = jwt.jwt_sign(to_bytes("secreto"), "{\"sub\":\"ada\"}");
    print(tok);
    match (jwt.jwt_verify(to_bytes("secreto"), tok)) {
        Result.Ok(payload) => { print(payload); },
        Result.Err(e) => { print("firma inválida: " + e); },
    }
    0
}
```

## Módulos

### Autenticación y firma (deterministas)

- **`net/jwt`** — JSON Web Tokens HS256: `jwt_sign(secret: bytes, payload_json) -> string`,
  `jwt_verify(secret: bytes, token) -> Result<string, string>`. M347: `jwt_sign_kid(secret, kid,
  payload)` pone el `kid` en la cabecera (rotación de claves vía JWKS), `jwt_header(token)` /
  `jwt_kid(token)` la leen SIN verificar (para elegir la clave) y `jwt_check_claims(payload, iss,
  aud)` comprueba emisor y audiencia (string o lista) del payload ya verificado — sirve también para
  EdDSA. `jwt_verify_claims(secret, token, now_ms)` = firma + `exp`/`nbf`; 0.11.3: un `exp` o `nbf`
  presente pero no numérico (string, null, lista) invalida el token (RFC 7519 NumericDate; antes se
  trataba como ausente y el token no caducaba). Sobre `net/crypto` + `std/base64`.
- **`net/jwt_eddsa`** — JWT firmados con Ed25519 (EdDSA); `jwt_eddsa_sign_kid` para el `kid`. Sobre
  `net/crypto` + `std/base64`.
- **`net/sigv4`** — AWS Signature V4, cliente Y servidor. Sobre `net/crypto` + `std/url` + `std/time`.
  Cliente: `authorization_header(cred, method, path, query, headers, payload, amz_date)` y
  `presign(cred, method, host, path, now_ms, expires_s)` (URL prefirmada, `host` firmado,
  `UNSIGNED-PAYLOAD`). Servidor (0.14.0, rayblob #285): `parse_authorization(value, amz_date)` /
  `parse_presigned_query(map)` → `Claim`, y `verify(claim, secret, method, raw_path, raw_query, headers,
  payload_hash, now_ms)` reconstruye la canonical request con la petición TAL COMO LLEGÓ
  (`Request.raw_path`) y el hash que el cliente DECLARÓ (`x-amz-content-sha256`, `UNSIGNED_PAYLOAD`,
  `STREAMING-…`), compara en tiempo constante y acota el sesgo (15 min) o la caducidad (`X-Amz-Expires`).
  Piezas públicas para chunks firmados y pruebas: `canonical_request`, `canonical_query`, `signing_key`,
  `scope`, `string_to_sign`, `sign`, `hmac_hex`, `payload_hash`, `parse_amz_date`/`amz_date`,
  `encode_path`. Verificado contra los siete ejemplos de la documentación de S3.
- **`net/scram`** — el handshake SCRAM-SHA-256 (autenticación de PostgreSQL). Sobre `net/crypto` +
  `std/base64`.
- **`net/smtp`** — cliente SMTP de envío (M351): `server(host, port)` (587 → STARTTLS, 465 → TLS;
  `with_login` AUTH PLAIN, `with_security`, `with_timeout`, `with_ehlo`), `message(from, to, subject,
  text)` + `with_html` (multipart/alternative) / `with_reply_to` / `with_header`, `render` (los bytes
  tras DATA, con los helpers de `net/mail`), `send(server, message)` y `send_raw(server, from, to,
  data)` (MIME propio, BCC). Un servidor que no ofrece STARTTLS cuando se exige es error, nunca una
  degradación. Sobre `std/net` + `net/mail`.
- **`net/webserver`** devuelve **413** a un cuerpo mayor que `max_body_bytes`, **431** a unas cabeceras
  mayores que `max_header_bytes` y **408** al vencer el plazo de lectura (antes todo era 400; M354).
  **0.18.3** — `net/http`: el plazo de una petición (`timeout_millis`, o el de inactividad de un
  stream) queda puesto antes de escribirla, no solo antes de leer la respuesta, en sus cuatro
  caminos de envío. En un binario nativo la primera escritura sobre TLS espera el handshake:
  contra un servidor que aceptaba el TCP y no contestaba, la petición se quedaba colgada a pesar
  de su plazo. Sobre una conexión persistente, ese plazo vencido se devuelve en vez de tomarse
  por una conexión caída (que se reintentaba), y una petición sin plazo ya no hereda el de la
  anterior. El arreglo en nativo pide además una toolchain posterior a raylang 1.27.132, que es
  la que hace que el plazo de lectura acote ese handshake; con una anterior el paquete funciona
  igual que la 0.18.2.
  **0.18.2** — `net/dns_message` lee y escribe los registros PTR como `Data.Name` (constante `PTR`,
  `type_name(12)` = `"PTR"`): antes llegaban como `Data.Other`, con un puntero de compresión
  inservible fuera del mensaje (ray-remote #493). Un punto o una `\` DENTRO de una etiqueta (una
  instancia DNS-SD, `HP LaserJet 4.2`) se lee y se escribe escapado, `HP LaserJet 4\.2._ipp._tcp.local`,
  en `net/dns_message` y en `net/dns` (`escape_label`, `split_name`): antes partía la etiqueta.
  **0.18.0** — encuadre HTTP/1.1 según RFC 9112, contra una tabla de conformidad
  (`tests/http_conformance_cli.rs`). El servidor responde **400** y cierra ante: una línea de
  petición que no es `método SP destino SP versión` (ya no vale `GET /` sin versión, ni dos
  espacios, ni una versión distinta de `HTTP/1.0`/`HTTP/1.1`); un método o un destino con
  caracteres inválidos; una línea de cabecera sin `:`; un valor de cabecera con NUL, CR u otro
  control; más de un `Host`; y un `Transfer-Encoding` que no sea exactamente `chunked`
  (`xchunked`, `chunked, gzip`, repetido, o en HTTP/1.0) — antes bastaba con que contuviera
  «chunked». Además: los trailers tras el último chunk se leen y se descartan (antes eran un
  400), y una petición con `Content-Length` seguida de otra en la misma escritura ya no pierde la
  segunda. Una petición HTTP/1.1 sin `Host` es un 400 (HTTP/1.0 no lo exige). Los valores de
  cabecera se validan crudos y solo se les recorta SP y HTAB.
  El cliente (`net/http`, los tres lectores con una sola regla) da `Err` ante: un
  `Content-Length` que no son solo dígitos o que se repite con valores distintos; un
  `Transfer-Encoding` que no es `chunked`; un tamaño de chunk que no es hexadecimal o no cabe
  en un entero (antes abortaba el programa); y una línea de estado que no empieza por
  `HTTP/1.x` con tres dígitos. Una respuesta interina `1xx` (`100 Continue`) se salta en vez de
  devolverse como la respuesta.
- **`net/session_store`** — el almacén de sesiones de `web` como actor con protocolo (`Msg`:
  get/set/delete/drop/sweep), `memory(path, persist, ttl_s)` (RKV1 opcional) y `from_channel` para
  backends propios; el SQLite vive en `db/sessions` (M350). Sobre `std/kv`.
- **`net/cookie`** — parseo y serialización de cookies HTTP (`with_path`/`with_domain`/`with_max_age`/
  `with_http_only`/`with_secure`/`with_same_site`). Sobre `std/url`.

### HTTP y HTTP/2

- **`net/http`** — cliente/servidor HTTP/1.1 en `bytes` (habla `https://` vía el TLS del runtime).
  0.16.0 (raycrawl #370): **streaming sobre una conexión persistente** —
  `conn_stream(c, method, path, body, headers, idle_ms)` y
  `pool_stream(p, method, url, body, headers, idle_ms)` devuelven el mismo `Stream` de
  `stream_with`, pero el socket es el de la `Conn`: al leer el cuerpo hasta el final
  (`stream_read` → `Ok(None)`) la conexión queda lista para la siguiente petición (o vuelve al
  pool). Cortar antes con `stream_close` descarta el socket —el cuerpo sin leer no se puede
  saltar— y la `Conn` reconecta en su siguiente uso. Para un tope de bytes: leer hasta el tope
  y cerrar. Con `pool_stream`, terminar SIEMPRE el stream (leerlo entero o `stream_close`), o
  el hueco del pool queda ocupado.
  0.12.1: la respuesta de `request*` termina al completar su `Content-Length` (o el último chunk)
  aunque el servidor no cierre la conexión (rayreq #275; antes, «read timeout»); una cabecera
  `Host` o `Connection` del llamador SUSTITUYE a la del cliente, un `Content-Length` que no cuadra
  con el cuerpo o un `Transfer-Encoding` son `Err` (rayreq #277; antes salían las dos líneas).
  0.12.0 (raylang 1.27.81): `request_opts(method, url, body, pares, http.options())` con
  `Options { timeout_millis, insecure_skip_verify }` — aceptar cualquier certificado solo en esa
  forma explícita, para desarrollo; la vía buena es confiar en tu CA con `SSL_CERT_FILE=ca.pem`, que
  es lo que sugiere el error de certificado de una petición normal.
  0.11.5: `request_bytes("HEAD", …)` ya no espera el cuerpo que anuncia `Content-Length` (HEAD, 1xx,
  204 y 304 no lo traen); `request_pairs(method, url, body, [(nombre, valor)], ms)` manda las
  cabeceras en orden y con repeticiones, y `Stream.raw_headers` conserva las repetidas
  (`Set-Cookie`). El cliente añade `Accept-Encoding: gzip` y entrega descomprimida una respuesta
  gzip, mientras `raw_headers` guarda lo que vino por el cable. Sobre
  `std/inflate` (gunzip). M90.2: conexiones persistentes (keep-alive) con `connect`/`conn_request`/
  `conn_close` — reusa el socket entre peticiones al mismo servidor (delimitación por
  Content-Length/chunked, reconexión y reintento transparente). M355: plazo de CONEXIÓN — el
  `timeout_millis` de la petición acota también el dial, `connect` usa
  `DEFAULT_CONNECT_TIMEOUT_MS` (10 s) y `connect_timeout(base_url, ms)` lo elige (`<= 0` = el del SO). M318: `pool(size)` +
  `pool_fetch`/`pool_request`/`pool_request_bytes` + `pool_close` — un pool de `Conn`s keep-alive
  compartido por todas las fibras (un proxy que abre una conexión por petición agota los puertos). M108: **streaming** —
  `stream`/`stream_with` devuelven status y cabeceras en cuanto llegan y `stream_read` entrega el
  cuerpo a trozos según llegan (des-chunkeado incremental; plazo de OCIO por lectura, no total;
  `Ok(None)` = fin limpio, truncado = `Err`). Para respuestas que se generan en vivo (tokens de un
  LLM, logs) pintando cada trozo al llegar. M347: `Response.raw_headers` guarda TODAS las líneas de
  cabecera en orden (también las repetidas, que el `Map` `headers` no puede) — `header_all(r, name)`
  y `set_cookies(r)` las leen. 0.11.0: una URL, un método o una cabecera con CR, LF, espacio u otro
  carácter de control es un `Err` antes de escribir nada (no se inyectan líneas en la petición;
  codifica la ruta con `%XX`); lo mismo para el host y la ruta de `net/websocket_client`.
- **`net/sse`** — cliente **Server-Sent Events** (`text/event-stream`) sobre `net/http.stream`:
  `open(url, headers)` suscribe (sin plazo de ocio: un stream sano puede callar minutos) y
  `next(es)` entrega cada `Event { data, event, id }` (data multilínea unida con `\n`; los
  comentarios keep-alive y los eventos sin data no se despachan, según la spec). El decodificador
  `decode(bytes) -> Option<(Event, int)>` es **puro** (mismo patrón que `term.decode`): el
  acumulador es bytes y solo se decodifica a texto por línea completa, así un trozo puede partir
  un evento — incluso un carácter UTF-8 — por cualquier octeto. `retry:`/reconexión: fuera de v1
  (el llamador conserva `id`).
- **`net/http2`** — framing HTTP/2 (preface, SETTINGS, frames). Hoja.
- **`net/hpack`** — compresión de cabeceras HPACK (RFC 7541): `header`, `encode`, `decode` + tabla
  dinámica. Determinista. Hoja.
- **`net/http2_client`** — cliente HTTP/2 sobre `net/http2` + `net/hpack`.
  0.17.1 (raycdc #468): `net/websocket` gana `is_upgrade(headers)` y `accept(headers, conn)` —
  el upgrade de un handler crudo es `if (websocket.is_upgrade(req.headers)) { match
  (websocket.accept(req.headers, conn)) { Result.Ok(ws) => { … }, Result.Err(_) => { } } }`. El
  ejemplo de `serve_raw_on` citaba un `is_upgrade(req)` que no existía. 0.17.2: `is_upgrade`
  busca `websocket` como token de `Upgrade`, no como subcadena (`Upgrade: websocket2` ya no
  pasa). `accept` no valida `Connection` ni `Sec-WebSocket-Version`.
- **`net/grpc_client`** — cliente gRPC de un solo disparo sobre TLS (`grpc_call`), sobre `net/http2` +
  `net/hpack` + `std/protobuf`.
- **`net/grpc_server`** — **servidor gRPC unario** sobre HTTP/2 en claro con conocimiento previo (h2c:
  lo que hablan `grpcurl -plaintext` y los clientes Go/Java sin TLS), M321 (findings #63, subido desde
  `libs/grpc` de raymart): `bind(host, port)` (puerto 0 = efímero, `l.port`), `serve(l, handler)` /
  `serve_until(l, stop, opts, handler)` / `serve_router[_until](l, …, build)` con un `Router`
  (`route(path, f)`, `fallback(f)`, `dispatch`) construido DENTRO de cada fibra de conexión; el handler
  recibe un `Call { path, message, metadata, deadline }` y devuelve `Result<bytes, Status>`. Control de
  flujo, `grpc-timeout` → `deadline` (y DEADLINE_EXCEEDED al vencer), metadata, `grpc-message`
  percent-encoded, tope de 4 MiB (`Options.max_message`, RESOURCE_EXHAUSTED), UNIMPLEMENTED para rutas
  sin handler, `serve_conn` para bucles de accept propios. Sobre `net/grpc_h2`.
  **0.17.0** (raygrpc #385/#386): **streaming, cabeceras y trailers, TLS y reflexión**.
  `route_stream(r, path, f)` registra un handler `fn(ServerStream) -> Status` que sirve los
  tres modos (server-streaming, client-streaming, bidireccional) según use `recv(s)` (el
  siguiente mensaje, `Ok(None)` cuando el cliente cierra su lado) y `send(s, msg)`; arranca al
  llegar las cabeceras. Mientras un handler espera en `recv` (o en `idle(s, ms)`, para el que
  espera un evento propio), las demás llamadas de la conexión se atienden: `grpcurl` deja abierto
  el stream de reflexión y llama por la misma conexión. Un handler unario añade cabeceras y
  trailers con `set_header(c, name, value)` / `set_trailer(c, name, value)` (también con un
  estado de error); uno de streaming, con `stream_header` / `stream_trailer`.
  `bind_tls(host, port, cert_pem, key_pem)` da un listener TLS con ALPN `h2`. La reflexión vive
  en **`net/grpc_reflection`**: `enable(r, files)` añade `grpc.reflection.v1` y `v1alpha` (la
  lista de servicios sale de las rutas; `files` son `FileDescriptorProto` serializados para
  `describe`, `[]` si no los hay) y `files_of_set(bytes)` trocea lo que escribe
  `protoc --descriptor_set_out --include_imports`. Los streams de una conexión se anidan: mientras
  corre un segundo, el primero espera, y como mucho hay `MAX_NESTED_STREAMS` (16) abiertos a la
  vez — una suscripción de larga vida, mejor en su propia conexión. `new_call(path, message,
  metadata)` construye un `Call` para probar un handler con `dispatch` sin levantar el servidor.
- **`net/grpc_conn`** — cliente gRPC unario sobre una **conexión persistente**: `connect(host, port)`
  (h2c) o `connect_tls(host, port)` (ALPN `h2`), `call(c, path, message, metadata, deadline_ms) ->
  Result<Reply, string>` (`Err` = transporte; un estado no-OK es `Ok(Reply)` con `status` y
  `status_message`; `into_result`/`outcome` lo vuelven `Result<bytes, Status>`), `call_once`,
  `usable`, `disconnect`. Un plazo vencido cancela el stream (RST_STREAM) y la conexión sigue usable.
  **0.17.0** (raygrpc #387): `Reply` separa `headers` y `trailers` (`metadata` sigue siendo
  los dos juntos). **Streams**: `open_stream(c, path, metadata, deadline_ms)`,
  `stream_send(s, msg)`, `stream_close_send(s)`, `stream_recv(s) -> Result<Option<bytes>, string>`
  (`Ok(None)` = el servidor terminó), `stream_reply(s)` (estado, cabeceras y trailers) y
  `stream_cancel(s)`; uno a la vez por conexión. `call_once_tls` es la llamada de un disparo
  sobre TLS con metadatos y plazo. `connect_tls_opts(host, port, opts: net.TlsOptions)` da las
  opciones TLS por conexión: una CA propia (`ca_pem`, sin tocar `SSL_CERT_FILE`), el modo sin
  verificar (`insecure`) y los protocolos ALPN a ofrecer. Pide raylang 1.27.110.
- **`net/grpc_status`** — los códigos gRPC (`OK`…`UNAUTHENTICATED`), `Status { code, message }`,
  `new`/`fail`, `code_name`, `from_http` y el percent-encoding de `grpc-message`. Hoja.
- **`net/grpc_h2`** — el núcleo de conexión HTTP/2 que comparten servidor y cliente (`Link`: frames
  con CONTINUATION fusionado y padding quitado, SETTINGS/PING/WINDOW_UPDATE/GOAWAY, HPACK por
  dirección, ventanas de envío). Sobre `net/http2` + `net/hpack`.

### Transporte y servicios (dependen de sockets)

- **`net/udp`** — sockets UDP: `bind`/`send_to`/`recv_from`. Hoja.
- **`net/dns`** — resolución DNS (7 tipos de registro). Sobre `net/udp`. 0.13.0: `query_a`/`query_aaaa`
  devuelven SOLO direcciones (la sección de respuesta puede traer el CNAME que precede a las A, y
  su destino salía mezclado con las IPs — raydns #286; `query(…, tipo)` sigue dando los `Record`
  completos).
- **`net/ntp`** — cliente SNTP v4 (RFC 4330): `query(host, port)` → hora del servidor + offset/delay
  del reloj local (ms Unix) + stratum. Sobre `net/udp` (M90.7).
- **`net/dns_message`** — el formato de cable DNS como lo necesita un SERVIDOR (0.14.0, raydns #287;
  RFC 1035 + EDNS0): `parse_query(bytes) -> Result<Query, Bad>` (una pregunta estándar; `Bad` trae el
  rcode a devolver y `write_error` lo escribe), `write_response(q, Answer, limit) -> Result<bytes,
  string>` (las tres secciones con compresión de nombres, AA/RD/RCODE, OPT si el cliente lo trajo;
  por encima de `limit` → solo cabecera+pregunta con TC para que el cliente repita por TCP; `Err`
  solo por un nombre incodificable — etiqueta vacía o de 64+ octetos, nombre de más de 255 —, que es
  un bug de la zona: responde `empty(SERVFAIL)` y anótalo), `udp_limit(q)` (512 sin EDNS, la oferta
  del cliente acotada a 1232), `parse_response(bytes) -> Result<Response, string>` (lo que
  `dns.parse_records` no da: rcode, AA/TC, authority y additional, con SOA tipado; un rcode ≠ 0 es
  dato, no error), `Data` (`Addr4 Addr6 Name Mx Txt Srv Soa Other`), `Rr`, `parse_ipv4`/`parse_ipv6`,
  `type_name`, constantes de tipos y rcodes. Módulo APARTE a propósito: añadir SOA al `Record` de
  `net/dns` rompería todo `match` exhaustivo existente. Hoja (sin I/O).
- **`net/dns_cache`** — caché DNS con TTL. Sobre `net/dns`.
- **`net/websocket`** — handshake + framing WebSocket (`ws://`/`wss://`). Sobre `net/crypto` + `std/base64`.
  Lectura robusta (M58.1): `WsConn` + `read_frame`/`read_message` (tramas partidas/pegadas, ping→pong
  automático, fragmentación reensamblada, límite de payload validado antes de leer).
- **`net/websocket_client`** — cliente WebSocket. Sobre `net/websocket` + `std/base64`. `connect`/
  `connect_tls` devuelven un `WsConn` con estado (M58.1).
- **`net/redis`** — cliente Redis (protocolo RESP). Hoja. M318: `pool(host, port, size)` + `pool_command`
  (reintento único sobre una conexión fresca si la reutilizada falla por el cable; `pool_command_with(p,
  args, false)` para comandos que no deben repetirse) + `pool_close`.
- **`net/pool`** — el pool de conexiones **genérico** (M318, findings #68/#69): un canal de huecos
  `Slot<T>` que las fibras comparten aunque no compartan heap. `new<T>(size)`, `acquire` (Ready-first,
  aparca si está agotado), `release`/`release_empty`, `run(p, dial, drop, op, retry)` (descarta la
  conexión ante un fallo de cable y repite `op` una vez sobre una fresca si venía del pool),
  `run_tx(p, dial, drop, begin, op)` (M320: repite solo el preámbulo `begin` — un `BEGIN` — si
  falló por el cable sobre una conexión reutilizada), `shutdown`. Es la base de `http.pool`, `redis.pool` y de los pools de `db/*`. Hoja.
- **`net/postgres`** — cliente PostgreSQL (protocolo de frontend/backend). Sobre `net/scram`.
- **`net/oauth2`** — flujo OAuth2 (client credentials, authorization code). Sobre `net/http` + `std/json`
  + `std/url`.
- **`net/webserver`** — servidor HTTP async + SSE (sobre el scheduler de fibras). Sobre `std/url`.
  0.15.1: **`serve_raw_on(listener, handler)`**, `serve_raw_on_limits` y `serve_raw_with_on`
  (raycdc #406) — el handler crudo (petición + conexión: un upgrade a WebSocket, SSE) sobre un
  listener ya abierto, para enlazar el puerto 0 y conocerlo antes de servir. El upgrade:
  `websocket.accept(req.headers, conn)` (desde 0.17.1) y
  después `read_message`. Con **`quiet()`**, el cliente que
  corta a mitad de la respuesta (EPIPE, ECONNRESET) ya no se anota en stderr (raycrawl #371): es
  el cliente que se va, como los 400 y 408. `net/scram` deriva la clave con
  `crypto.pbkdf2_hmac_sha256` (raycdc #408: 44 ms → 1 ms por conexión a mongod en la VM), y
  `net/grpc_server` responde UNIMPLEMENTED a una ruta sin handler en cuanto llegan las
  cabeceras, sin esperar a que el cliente cierre su lado (raygrpc #385).
  0.15.0 (rayblob #284): **cuerpo de la petición bajo demanda** — `options().with_body_stream()`
  deja el cuerpo en la conexión: `req.body` llega vacío, `req.body_stream` es `Some(BodyStream)` y el
  handler tira de él con `next_body_chunk(req) -> Result<Option<bytes>, string>` (un trozo por
  lectura del socket: contrapresión real, el cuerpo nunca entero en memoria — un PUT de 64 MiB pasa
  de 281 a 9 MiB de RSS en el nativo y de 352 a 42 en la VM) o lo reúne con `read_body(req, max)`;
  `declared_body_length(req)` da el `Content-Length` (-1 sin él). Vale para Content-Length y para
  `chunked`; en streaming el plazo es OCIOSO por lectura (`read_timeout_millis` entre trozo y trozo:
  una subida tarda lo que tarde, lo que se corta es un cliente que deja de enviar), no el plazo total
  de la petición del modo clásico; un error a mitad (el peer cierra, vence el plazo, chunk mal
  formado, chunked que supera `max_body_bytes`) le llega al handler como `Err`; un cuerpo que el handler no agota cierra la
  conexión tras la respuesta, uno agotado deja pasar la siguiente petición (pipelining). Sin la
  opción nada cambia, y el MISMO handler sirve: `next_body_chunk` sobre un `body` ya leído lo
  entrega una vez. **413 por el handler** — `options().pass_too_large()`: una petición cuyo
  `Content-Length` supera `max_body_bytes` llega al handler marcada (`body_too_large(req)`, cuerpo
  sin leer e ilegible) para responder en el formato de la API (el `EntityTooLarge` en XML de S3);
  la guarda de origen/token local (`local_limits`) se aplica igual que en el camino normal, y la
  conexión se cierra tras esa respuesta. Y `quiet()` ya no anota en stderr las peticiones que el
  servidor rechaza (400/408/413/431): son errores del cliente. `Request` tiene un campo nuevo
  (`body_stream`); solo lo nota quien construya un `Request` literal a mano.
  0.13.0: el ENCUADRE del cuerpo lo pone el servidor — un `Content-Length` o `Transfer-Encoding`
  que el handler meta en `r.headers` se ignora en vez de salir repetido (rayblob #283: dos
  `Content-Length` hacen la respuesta ambigua, RFC 9112 §6.3; para HEAD el servidor ya anuncia el
  tamaño que tendría el cuerpo).
  Con límites de seguridad por defecto (M56.1/M56.4: cabeceras 64 KiB, cuerpo 10 MiB, 1024 conexiones
  simultáneas, 10 s para leer una petición — anti-slowloris — y, desde 0.11.1, 30 s para que cada
  escritura de la respuesta avance: `Limits.write_timeout_millis`, un cliente que deja de leer ya
  no retiene la fibra ni el cuerpo; configurables con
  `serve_limits`/`serve_raw_limits`/`read_request_limits` + `Limits`).
  El `path` de la petición llega percent-decodificado y sin query string (M56.2); la query va aparte
  (`req.query` cruda, `query_params(req)` parseada). **`req.raw_path`** (0.11.0) es la ruta tal
  como la mandó el cliente, sin descodificar ni resolver `..`: la que reenvía un proxy (reenviar
  `path` convertiría un `%0d%0a` en un salto de línea). **Encuadre estricto** (0.11.0): un tamaño
  de chunk de más de 15 dígitos hex, dos `Content-Length` distintos, un `Content-Length` que no es
  solo dígitos, o `Transfer-Encoding` junto con `Content-Length` son un 400 y se cierra la
  conexión (las ambigüedades que permiten *request smuggling*). 0.11.2: también un nombre de
  cabecera con espacios, una línea plegada (obs-fold), una línea de tamaño de chunk de más de
  4 KiB y un `Host` malformado (`webserver.valid_host`). 0.11.4: una cabecera de RESPUESTA cuyo
  nombre no es un token o cuyo valor lleva CR, LF u otro control (un valor copiado de un upstream)
  no se escribe nunca: el cliente recibe un 500 con `Connection: close` y el error va a stderr.
  El cliente `net/http` (0.11.4) rechaza en la respuesta las líneas plegadas, los nombres con
  espacio y los valores con controles, trata `Content-Length` + `Transfer-Encoding` como encuadre
  ambiguo (error), y una conexión keep-alive (`Conn`, `Pool`) a la que le sobran octetos tras una
  respuesta se descarta en vez de entregarlos como la respuesta siguiente. HTTPS con `serve_tls`/`serve_raw_tls[_limits]
  (M56.3: cert/clave en PEM; upgrade TLS por conexión, en su fibra). Un handler que panica responde
  500 y cierra su conexión sin tumbar el servidor ni fugar recursos (M56.5; desde M97.2 vía `try_call`, en la fibra de la conexión).
  `serve`/`serve_tls` mantienen la conexión viva entre peticiones (M56.6: keep-alive HTTP/1.1;
  honran `Connection: close` y el ocio lo corta el read timeout); `serve_raw` sigue siendo
  una-petición-y-cerrar (el handler crudo posee la conexión — SSE). Varias cookies por respuesta
  con `Response.set_cookie`/`with_cookie` (M56.7: una línea `Set-Cookie` por cookie). Cuerpos
  `Transfer-Encoding: chunked` entrantes decodificados, archivos estáticos con
  `static_response(dir, req.path)` (saneo de `..`, mime por extensión, `index.html`), y HEAD
  responde cabeceras sin cuerpo (M56.8). **Estáticos de producción** (M56.9):
  `static_mount(prefix, dir, req)` monta un directorio bajo un prefijo de URL
  (`static_mount("/static/", "assets", req)` sirve `/static/app.css` desde `assets/app.css`) y
  añade **caching HTTP** — cada 200 lleva un `ETag` fuerte (tamaño+mtime del archivo, sin hashear
  por petición) y un `If-None-Match` que casa responde `304 Not Modified` sin releer ni reenviar
  el cuerpo — más 405 (`Allow: GET, HEAD`) para otros métodos y 404 fuera del prefijo. El
  `Cache-Control` lo pone el llamador si lo quiere (`r.headers.insert("Cache-Control", …)`);
  `mime_of(file)` es `pub` para handlers propios. **Apagado ordenado** (M88.1b):
  `serve_graceful(host, port, drain_ms, handler)` — con SIGTERM/SIGINT (vía `signals()`, M88.1)
  deja de aceptar, drena las conexiones en vuelo con plazo y devuelve 0 (cero peticiones perdidas
  al desplegar); la forma general `serve_shutdown[_limits]` apaga con cualquier canal `stop`
  (testeable sin señales).
  **Gotcha del puerto "ocupado" (macOS/BSD)**: un puerto tomado en la MISMA dirección sí falla
  claro (`serve` devuelve `Err("Address already in use")` — decide el llamador). Pero atarse a
  `127.0.0.1:P` con otra app escuchando en `0.0.0.0:P` **no es error para el SO**: ambos listeners
  coexisten (semántica BSD + `SO_REUSEADDR`, que Rust pone en todo listener) y la dirección más
  específica gana el tráfico de loopback — tu servidor SÍ atiende `localhost:P` mientras la otra
  app sigue en el resto de interfaces. No hay error que reportar ni forma portable de detectarlo;
  si quieres exclusividad del puerto, escucha tú también en `0.0.0.0`. M110:
  **streaming** (`stream_response(status, ch)`: el cuerpo son los trozos de un `Channel<bytes>`,
  en chunked según llegan — el handler `spawn`ea al productor y devuelve ya; canal acotado =
  backpressure) y **HTTP Range** en `static_mount` (`Accept-Ranges`/206/`Content-Range`/416,
  `If-Range` contra el ETag; multi-rango cae a 200 completo). **M271 (raystream)**: un estático de
  disco de 1 MB o más se sirve **por trozos desde el archivo** (`fs.open` + `seek` + `read_bytes`
  de 256 KB en un productor), nunca leído entero: un `Range` de 11 bytes sobre un vídeo de 1 GB
  cuesta 256 KB de memoria, no 1 GB. **M279**: con la cola por defecto (1) NO hay productor ni
  canal: la respuesta lleva un `FileBody` (ruta, rango, trozo) y la fibra de la conexión lee y
  escribe el fichero trozo a trozo — un trozo vivo por conexión (medido: 2,1 MB → 0,66 MB por
  conexión a 32 clientes, el mismo coste que un bucle a mano, con más caudal). `serve_file_with(file,
  req, chunk_bytes, queue)` y `static_mount_with(prefix, dir, req, chunk_bytes, queue)` ajustan el
  trozo (≥ 4 KB); `queue >= 2` recupera el productor en su fibra con lectura adelantada (M271/M276),
  que solo compensa cuando el disco es más lento que el cliente. **`stream_response_len(status, ch, length)`**: un stream de
  tamaño conocido va con `Content-Length` (sin chunked) y **keep-alive** — descargas y medios con
  barra de progreso; el productor debe enviar exactamente `length` octetos (si cierra antes, la
  conexión se cierra). **`send_response_for(req, conn, r)`** (M283, raystream [23]): como `send_response` pero sabiendo la
  petición — un HEAD lleva las cabeceras completas y ningún cuerpo (también con streams y
  cuerpos-fichero); es lo que un handler crudo debe usar cuando la petición pueda ser un HEAD.
  **`serve_raw_with(host, port, make_handler)`**: estado para un handler
  crudo por fábrica llamada en la fibra de cada conexión (como `serve_with`); en un binario nativo
  un closure guardado en una variable no puede cruzar a las fibras de conexión (el compilador lo
  dice con el nombre): escríbelo inline en la llamada, nombra una función o usa la fábrica.

### Observabilidad

- **`net/time`** — COMPAT (M57.1): las fechas civiles UTC viven ahora en **`std/time`**; este módulo
  reexporta (`now_utc`, `from_epoch_millis`, `to_iso8601`, `date_stamp`, …). Para código nuevo,
  importa `std/time`. (`now_utc` no
  es determinista; el formateo sí.)
- **`net/log`** — logging estructurado (niveles, campos, JSON). Sobre `net/time`. 0.13.0: `emit`
  estampa `ts` con milisegundos (`2026-10-28T22:55:45.123Z`; `time.parse_iso8601_millis` lo lee —
  rayobs #293: con segundos no se podía ordenar lo que pasa dentro de un segundo). M88.3:
  `with_trace(lg, trace_id)` estampa un campo `trace_id` en cada línea (correlación distribuida).
- **`net/trace`** (M88.3) — tracing distribuido W3C Trace Context (`traceparent`): `Trace`
  (`trace_id`/`span_id`/`flags`), `new_trace`, `child`, `traceparent`/`parse_traceparent`,
  `from_headers`. El webserver adopta el trace entrante con `trace_of(req)`; el cliente http lo
  propaga con `request_traced`/`fetch_traced` (un span hijo por salto). Hoja (solo `std/random`).
- **`net/metrics`** — métricas estilo Prometheus (counter/gauge/histogram + labels), `render` en formato
  de exposición. Hoja. M359: índices por `Map` (una búsqueda por actualización) y el handle
  `series(reg, name, labels) -> Series` con `s.inc()/add(v)/set(v)/observe(v)` en O(1) para el camino
  caliente (antes `observe_l` costaba 82 µs con 20 series; ahora ~7 µs sin handle, menos con él).

Los que dependen de **sockets vivos** (http/http2/websocket/dns/udp/redis/postgres/oauth2) se prueban con
servidores de juguete, no en el oráculo. El micro-framework web vive en **`packages/web`** (M93,
promovido de examples): enrutado, estáticos con ETag/304, logging JSON, TLS y graceful sobre
`net/webserver` — ver `docs/web-framework.md`.

## Licencia

[Apache License 2.0](LICENSE) (M281). Copyright 2026 Roberto Ayala.
