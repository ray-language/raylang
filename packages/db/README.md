# `db` — clientes de bases de datos (paquete adicional, **no** embebido)

Clientes de bases de datos **escritos en raylang** sobre los sockets de `std/net` y la cripto de
`std/crypto`. Tier 2 del ecosistema (paquete adicional; la política de tiers está en
[DESIGN.md](../../DESIGN.md) §53; el plan del paquete en IDEAS.md §14 / DESIGN §55).

## Cómo usarlo

Añádelo desde el índice de paquetes:

```sh
ray add db
```

Queda declarado en tu `ray.toml` (y fijado en `ray.lock`):

```toml
[dependencies]
db = "^0.12"
```

Dentro del monorepo de raylang, los ejemplos y tests pueden usar la ruta (`db = "path:../ruta/a/packages/db"`).

## Módulos

> **`connect_tls_timeout` en binarios nativos** (`db/mysql`, `db/postgres`, `db/mongo`): con
> raylang 1.27.132 o anterior, en un binario nativo el plazo no acotaba el handshake TLS ni la
> autenticación que le sigue (un fallo del runtime nativo: los plazos de un socket no
> sobrevivían a `tls_upgrade`). Está corregido en raylang 1.27.133; bajo
> `ray run` siempre lo acotó. Con la toolchain corregida no hace falta cambiar nada en el código
> que usa el paquete.

**0.14.0**: `sqlite.offload(c, true)` (ray-sublime #582): las llamadas de ESA conexión corren
en el pool de bloqueantes y la fibra se aparca, así que una consulta de segundos no retiene a
las fibras de su hilo. Cuesta un salto de hilo por llamada (una consulta corta pasa de ~1 µs a
5–10 µs): es para la conexión que corre SQL ajeno o consultas que se saben largas. Solo hace algo
en un binario nativo con raylang ≥ 1.27.139; en la VM y con una toolchain anterior no cambia
nada.

**0.13.0**: `Rows` (lo que devuelve `query_rows`) trae además el TIPO de cada columna,
`types: [string]`, en el orden de `columns` (ray-sublime #585): el nombre que le da el motor,
en minúsculas — `int4`, `numeric`, `timestamptz`, `int4[]` de PostgreSQL; `int`, `bigint
unsigned`, `decimal`, `varchar`, `datetime`, `enum` de MySQL — y `""` donde no se sabe: todas
las columnas de `db/sqlite` (SQLite tipa los valores, no las columnas) y un tipo de PostgreSQL
que no es integrado (un enum, un dominio, el de una extensión). Sirve para la cabecera de una
tabla y para alinear y ordenar; no para interpretar un valor sin comprobarlo. Quien construía
un `Rows` a mano tiene que añadir el campo. También documenta que una consulta larga de
`db/sqlite` retiene su hilo (0.12.2, #582).

**0.12.0** (pide raylang 1.27.132): `query_rows` en `db/sqlite`, `db/postgres` y `db/mysql` — las
filas con los nombres de sus columnas, para mostrar una consulta que no se conoce de antemano
(ray-sublime #581, #583); `connect_timeout` en `db/postgres` y `db/mongo` (#583, raycdc #477); y
en `db/mongo` un `Bson.Raw` mal formado ya no aborta el programa (raycdc #476). Detalle en cada
módulo.

```ray
import db/postgres;
from db/rows import Rows;

// `Rows` es el MISMO tipo en los tres clientes (módulo `db/rows`): esto vale para cualquiera.
fn show(result: Rows) {
    print(result.columns.join(" | "));       // id | who
    for row in result.rows {                 // [[Option<string>]], como query_opt
        print(row.map(fn(cell: Option<string>) -> string { cell.unwrap_or("NULL") }).join(" | "));
    }
}

show(postgres.query_rows(c, "SELECT id, name AS who FROM people WHERE id > $1", ["10"])?);
```

El tipo es común; el TEXTO de cada celda es el de su motor. Un valor binario llega con la notación
de cada uno (`0x…` en MySQL, `\x…` en PostgreSQL, hexadecimal sin prefijo en SQLite), y los
números, fechas y booleanos como los escribe cada servidor.

### `db/mysql` (M53.1)

0.12.0: **`query_rows(c, sql, params) -> Result<Rows, string>`** devuelve `Rows { columns, rows }`:
el nombre de cada columna (el alias, si lo hay; el servidor lo manda en las definiciones de
columna, que antes se saltaban) y las filas de `query_opt`, por los dos protocolos (texto sin
parámetros, binario con ellos). Vale para `SHOW` y `EXPLAIN`. Una sentencia sin result set (un
`UPDATE`) da las dos listas vacías, en vez del error `the query returns no rows; use exec` de
`query`: es lo que necesita quien corre una sentencia que no escribió. `pool_query_rows` lo mismo
por el pool, SIN reintento (como `pool_exec`): una sentencia que escribe no debe ejecutarse dos
veces. Un nombre que no es UTF-8 (una sesión en latin1) conserva sus caracteres ASCII, con `?` en
los demás. Las celdas de una columna BINARIA (`BINARY`, `VARBINARY`, `BLOB`, `BIT`, geometría)
salen siempre como `0x` y sus octetos en hexadecimal —se decide por la definición de la columna, no
celda a celda, así que una columna no se pinta de dos formas—, y también una celda de una columna
de texto que no es UTF-8, en vez del error de `query_opt`: una tabla con una columna binaria se
puede mostrar (los octetos, con `query_bytes`). `query`, `query_opt` y `query_bytes` siguen sin leer los nombres.

0.10.1: **el mismo texto con y sin parámetros** (raycdc #467). Con `?` la consulta va por el
protocolo binario, y DOUBLE, FLOAT, DATETIME(n) y TIME(n) salían con otro texto que por el de
texto (`2.5e-300` como 300 decimales, un FLOAT con las 17 cifras del double, `DATETIME(3)` con
6 decimales, `TIME(6)` sin ellos). Ahora se escriben como lo hace el servidor: las cifras más
cortas (6 significativas en FLOAT), notación científica fuera de 1e-15..1e15, y la fracción de
segundo con los decimales declarados de la columna. **`connect_timeout`** y
**`connect_tls_timeout`** (raycdc #472) acotan el connect y el handshake.

0.10.2: un `connect` cuyo handshake falla o vence **cierra el socket**; con parámetros, un
DOUBLE ≥ 1e15 con parte fraccionaria sale en decimal (`1000000000000000.5`) y el cero negativo
sale `-0`, como por el protocolo de texto; una fecha u hora sin decimales declarados que trae
microsegundos los conserva. `mongo.run_command_seq` arma el mensaje con una sola copia del lote.

0.10.0 (raycdc #401): **acceso de bajo nivel a la sesión** para los comandos que el cliente no
envuelve (una réplica: `COM_REGISTER_SLAVE`, `COM_BINLOG_DUMP`). `command(c, payload)` envía un
comando crudo (el octeto de comando y sus argumentos) sobre la sesión YA autenticada, sin leer
la respuesta; `next_packet(c) -> Result<bytes, string>` lee el siguiente paquete (sin su
cabecera), las veces que el comando responda; `packet_error(p) -> Option<string>` da el mensaje
de un paquete ERR; `socket(c)` es el handle para `net.set_read_timeout`. Quien escribe una
réplica ya no repite el handshake ni la autenticación (`caching_sha2_password` con RSA
incluido): conecta con `mysql.connect` y sigue con `command`.

Cliente del protocolo wire de MySQL (handshake v10 + `COM_QUERY` en protocolo de texto). Desde
0.1.2 el búfer de lectura es `bytes` y se compacta: una conexión de larga vida (un pool) ya no
retiene lo que leyó.

```rust
import db/mysql;

fn main() -> int {
    var c = match (mysql.connect("127.0.0.1", 3306, "usuario", "clave", "esquema")) {
        Result.Ok(conn) => conn,
        Result.Err(e) => { print(e); return 1; },
    };
    match (mysql.query(c, "SELECT nombre, nota FROM alumnos WHERE nota > ?", ["5"])) {
        Result.Ok(rows) => {
            for fila in rows { print(fila.join(" | ")); }
        },
        Result.Err(e) => { print(e); },
    }
    match (mysql.exec(c, "UPDATE alumnos SET nota = 10", [])) {
        Result.Ok(n) => { print("afectadas: " + to_string(n)); },
        Result.Err(e) => { print(e); },
    }
    mysql.disconnect(c);
    0
}
```

- **API**: `connect(host, port, user, password, database) -> Result<Conn, string>` ·
  `query(c, sql, params) -> Result<[[string]], string>` (filas como texto; `NULL` → `""`) ·
  `exec(c, sql, params) -> Result<int, string>` (filas afectadas) · `disconnect(c)`.
- **`NULL` y binarios** (0.8.0, raycdc #399): `query_opt(c, sql, params) ->
  Result<[[Option<string>]], string>` (`None` = `NULL`, la forma de distinguirlo de `''`, como
  en postgres y sqlite) · `query_bytes(c, sql, params) -> Result<[[Option<bytes>]], string>` (la
  celda cruda: para columnas BLOB/BINARY; números y fechas llegan como su texto) ·
  `exec_opt(c, sql, [Option<string>])` (`Option.None` enlaza `NULL`) · por el pool,
  `pool_query_opt`/`pool_query_bytes`/`pool_exec_opt`. Un valor que no es UTF-8 leído con
  `query`/`query_opt` es un `Err` que nombra la fila y la columna (antes llegaba como `""`, sin
  aviso).
- **Charset** (0.8.0, raycdc #398): la sesión negocia `utf8mb4`. Con `utf8mb3` el servidor
  devolvía `?` por cada carácter de 4 octetos (emoji); ya no hace falta `SET NAMES utf8mb4`.
- **Pool** (M318, findings #68): `pool(host, port, user, password, database, size) -> Pool` (o
  `pool_tls`) · `pool_query(p, sql, params)` (reintenta una vez sobre una conexión fresca si la
  reutilizada falla por el cable — un servidor reiniciado sana solo) · `pool_exec` (sin reintento)
  · `pool_with(p, f)` (una conexión para todo `f`; un fallo de cable dentro la descarta) ·
  `pool_with_retry(p, f)` (bloques idempotentes: repite una vez sobre una conexión fresca) ·
  `pool_tx(p, f)` (BEGIN/COMMIT/ROLLBACK; si el `BEGIN` falla por el cable sobre una conexión
  reutilizada, la transacción arranca de nuevo en una fresca — M320, findings #96) · `pool_close(p)`. El pool viaja por un canal (`net/pool`), así que se comparte entre las fibras
  de un servidor aunque no compartan heap: abrir una conexión por petición agota los puertos
  efímeros (~470 conexiones/s por par de hosts) y paga el handshake cada vez.
- **Auth**: `mysql_native_password` (completa) y `caching_sha2_password` (el plugin por defecto
  de MySQL 8.x) — el **fast-path** por cualquier conexión, y el **full-path** tanto por
  `connect_tls` (la contraseña en claro viaja dentro del canal cifrado) como por `connect` en
  claro (M309: intercambio RSA del protocolo — clave pública del servidor + RSA-OAEP/SHA-1 en
  raylang puro, sobre `std/bigint`). Un `mysql:8.4` recién creado, sin caché y sin TLS, entra
  sin `--mysql-native-password` ni usuarios especiales.
- **TLS**: `connect_tls(...)` (mismos parámetros) — SSLRequest a mitad del handshake, upgrade del
  mismo socket (`net.tls_upgrade`, cert verificado contra `host`) y el resto de la sesión cifrada.
- **Parámetros**: `query(c, sql, params)` / `exec(c, sql, params)` — con `params` la sentencia se
  **prepara** (protocolo binario: los `?` se enlazan aparte del SQL → anti-inyección) y la fila
  binaria se decodifica por tipo (ints con/sin signo, FLOAT/DOUBLE, DATE/DATETIME/TIME, texto);
  con `[]` va por el protocolo de texto clásico. Misma API `[[string]]` en ambos casos.
- **Diferido**: sentencias preparadas con estado (hoy una ronda prepare/execute/close por
  llamada). Un BIGINT UNSIGNED ≥ 2^63 llega con su texto decimal exacto
  (`18446744073709551615`; 0.8.0, raycdc #400: en una consulta con parámetros abortaba el
  programa); no cabe en un `int`, así que `parse_int` sobre él da `None`.

### `db/postgres` (M53.2)

0.12.0: **la sesión pide `client_encoding = UTF8`** al arrancar. Antes el servidor contestaba en la
codificación de la base: en una base LATIN1 o WIN1252 un valor con acentos se leía como `""` (sin
error) y lo que el programa escribía se guardaba mal. Ahora el servidor convierte en los dos
sentidos; un carácter que la base no puede guardar es un error del servidor. Quien tenga datos
guardados mal por una versión anterior los verá tal como quedaron.

0.12.0: **`query_rows(c, sql, params) -> Result<Rows, string>`** devuelve `Rows { columns, rows }`:
los nombres que el servidor manda en su `RowDescription` (antes se leían y se tiraban) y las filas
de `query_opt`. Vale para `SHOW`, `EXPLAIN` y `RETURNING`; los nombres llegan aunque no haya filas,
y una sentencia sin columnas (un `UPDATE`) da las dos listas vacías. `pool_query_rows` lo mismo por
el pool, SIN reintento (como `pool_exec`): `query_rows` corre sentencias que no escribiste, y una
que escribe no debe ejecutarse dos veces. Un nombre que no es UTF-8 (una base en LATIN1) conserva
sus caracteres ASCII, con `?` en los demás. **`COPY … FROM STDIN`** (con `query_rows`, `query` o
`exec`) devuelve un error claro y deja la conexión usable: este cliente no puede mandar los datos,
y antes se quedaba esperando para siempre. `COPY … TO STDOUT` no falla, pero sus datos se
descartan. **`connect_timeout` / `connect_tls_timeout(host, port, user, password, database, nonce,
timeout_ms)`**: el plazo acota el connect de TCP, el `sslRequest`, el handshake TLS, el arranque y
el SCRAM, así que un host que no contesta falla en ese tiempo y no en los ~75 s del sistema; al
terminar el socket queda sin plazo (`net.set_read_timeout(postgres.socket(c), ms)` para ponerle
uno; una consulta que vence deja la conexión inservible —su respuesta tardía sigue en el cable—:
hay que cerrarla y conectar de nuevo). Un `timeout_ms` de 0 o menos es sin plazo. El pool no lleva plazo de conexión, igual que el de `db/mysql`.

Cliente del protocolo wire v3 de PostgreSQL con **conexión persistente**, autenticación
**SCRAM-SHA-256** (reusa `net/scram`) y el **protocolo extendido** (Parse/Bind/Describe/Execute/
Sync) — que trae **parámetros** (`$1`, `$2`, … enlazados aparte del SQL → anti-inyección) y devuelve
**todas** las filas:

```rust
import db/postgres;

fn main() -> int {
    var c = match (postgres.connect("127.0.0.1", 5432, "usuario", "clave", "basedatos", "nonce")) {
        Result.Ok(conn) => conn,
        Result.Err(e) => { print(e); return 1; },
    };
    match (postgres.query(c, "SELECT nombre FROM alumnos WHERE nota > $1", ["5"])) {
        Result.Ok(rows) => { for f in rows { print(f.join(" | ")); } },
        Result.Err(e) => { print(e); },
    }
    let _ = postgres.exec(c, "BEGIN", []);
    let _ = postgres.exec(c, "INSERT INTO alumnos (nombre) VALUES ($1)", ["ada"]);
    let _ = postgres.exec(c, "COMMIT", []);
    postgres.disconnect(c);
    0
}
```

- **API**: `connect(host, port, user, password, database, nonce) -> Result<Conn, string>` ·
  `query(c, sql, params) -> Result<[[string]], string>` (un `NULL` llega como `""`) ·
  `query_opt(c, sql, params) -> Result<[[Option<string>]], string>` (0.7.0, raysql #300: `None` =
  `NULL`, la forma de distinguirlo de la cadena vacía, como en sqlite) · `exec(c, sql, params) ->
  Result<int, string>` (filas afectadas) · `exec_opt(c, sql, [Option<string>])` (0.7.0:
  `Option.None` enlaza `NULL`) · `disconnect(c)` · **Pool** (M318): `pool`/`pool_tls(host, port, user, password,
  database, size)`, `pool_query` (reintento único si la conexión reutilizada falla por el cable),
  `pool_exec`, `pool_query_opt`/`pool_exec_opt` (0.7.2, raysql #300: las variantes con `Option` a
  través del pool), `pool_with(p, f)`, `pool_with_retry(p, f)`, `pool_tx(p, f)` (reintenta el `BEGIN` sobre
  una conexión fresca si falló por el cable), `pool_close` — el pool genera el `nonce` SCRAM de cada
  conexión. M320 (findings #95): un FATAL de clase 57P (reinicio del servidor, `pg_terminate_backend`)
  se devuelve como «the server closed the connection (FATAL 57P01: …)», que el pool trata como fallo
  de cable: descarta la conexión y reintenta las lecturas. Las **transacciones** son SQL corriente (`exec(c, "BEGIN", [])`
  / `"COMMIT"` / `"ROLLBACK"`).
- **Parámetros** en formato texto (v1); usa `$1`, `$2`, … en el SQL. `nonce` = nonce del cliente
  (aleatorio en producción). El cliente de una-consulta de `net/postgres` (protocolo simple) se
  conserva aparte.
- **TLS**: `connect_tls(...)` (mismos parámetros) manda el `sslRequest` del protocolo, sube el
  socket a TLS con `net.tls_upgrade` (cert verificado contra `host`) y corre el startup + SCRAM
  sobre el canal cifrado. `connect` = nunca TLS; `connect_tls` = obligatorio.
- **Diferido**: parámetros binarios/tipados, sentencias preparadas con estado, COPY, `sslmode`
  negociable.

### `db/sessions` (M350, M352)

Los backends de base de datos del almacén de sesiones de `web` (`net/session_store`), con el mismo
actor y el mismo esquema `ray_sessions(sid, key, value, expires_at)`: `sessions.sqlite(conn, ttl_s)`,
`sessions.postgres(conn, ttl_s)` y `sessions.postgres_pool(pool, ttl_s)` (cada orden toma una conexión
del pool; sobrevive a un reinicio de la base). `web.sessions_with(store)` los enchufa. TTL deslizante,
barrido cada minuto. SQL portable (sin `ON CONFLICT` ni `IF NOT EXISTS`): vale en PostgreSQL antiguos
hasta donde llega el cliente (SCRAM-SHA-256: PostgreSQL ≥ 10). Varias réplicas sobre la misma base
comparten las sesiones.

### `db/sqlite` (M53.4)

0.12.0 (pide raylang 1.27.132, que trae el primitivo): **`query_rows(c, sql, params) ->
Result<Rows, string>`** devuelve `Rows { columns, rows }`: el nombre de cada columna (el alias de
`AS`, o el texto de la expresión, como los da SQLite) y las filas de `query_opt`. Los nombres
llegan aunque no haya filas; vale para un `PRAGMA` (`PRAGMA table_info(t)` da `cid, name, type…`);
una sentencia sin columnas (un `INSERT`) da las dos listas vacías. Ya no hace falta el rodeo de
`CREATE TEMP VIEW` + `PRAGMA table_info`. Un nombre de columna que no es UTF-8 válido (una base
ajena, dañada o hecha a propósito) es un `Err`; `query_opt` la lee igual, sin nombres.

Base de datos **embebida**: sin servidor ni socket. A diferencia de mysql/postgres (protocolo wire
en raylang puro), SQLite es una librería C: los primitivos `__sqlite_*` viven en el host sobre
**`rusqlite`** (patrón `ring`/M43 — el binding maduro resuelve dobles punteros, lifetimes de
statements y destructores de bind). SQLite va **compilado dentro del binario** (`bundled`): cero
dependencias del sistema.

```rust
import db/sqlite;

fn main() -> int {
    var c = match (sqlite.connect(":memory:")) {   // o una ruta de archivo
        Result.Ok(conn) => conn,
        Result.Err(e) => { print(e); return 1; },
    };
    let sin: [string] = [];
    let _ = sqlite.exec(c, "CREATE TABLE u (id INTEGER, nombre TEXT)", sin);
    let _ = sqlite.exec(c, "INSERT INTO u VALUES (?1, ?2)", ["1", "ada"]);
    match (sqlite.query(c, "SELECT nombre FROM u WHERE id = ?1", ["1"])) {
        Result.Ok(rows) => { print(rows[0][0]); },
        Result.Err(e) => { print(e); },
    }
    sqlite.disconnect(c);
    0
}
```

- **API uniforme** con los otros clientes: `connect(path) -> Result<Conn, string>`,
  `query`/`exec` con `params: [string]` (marcadores **`?1`, `?2`, …** enlazados aparte del SQL →
  anti-inyección), `disconnect`. Transacciones = SQL corriente (`BEGIN`/`COMMIT`/`ROLLBACK`).
- **Celdas como texto** (misma convención): INTEGER/REAL → repr decimal, `NULL` → `""`, BLOB → hex.
  Para distinguir un `NULL` de la cadena vacía, `query_opt` devuelve `[[Option<string>]]`; para
  ESCRIBIR un `NULL`, `exec_opt(c, sql, [Option<string>])` (0.6.0, raylang 1.27.81) enlaza
  `Option.None` como `NULL`.
- **`exec` con varias sentencias** (0.5.2, raylang 1.27.80): sin parámetros corre TODAS en orden,
  como un script de migración, y descarta las filas de un `PRAGMA` o `SELECT`; con parámetros
  exige una sola y lo comprueba antes de ejecutar nada. Antes corría solo la primera y devolvía
  `Ok`. Si una falla, las anteriores quedan aplicadas: envuelve el script en `BEGIN; …; COMMIT;`.
- **Una consulta larga retiene su hilo, salvo con `sqlite.offload(c, true)`** (ray-sublime
  #582, db 0.14.0). Encendido en una conexión, cada llamada suya corre en el pool de
  bloqueantes y la fibra se aparca: el hilo queda libre para las demás fibras, también con un
  solo hilo. Cuesta un salto de hilo por llamada (una consulta corta pasa de ~1 µs a 5–10 µs),
  así que es para la conexión que corre SQL ajeno o consultas que se saben largas. Solo hace
  algo en un binario nativo; en la VM no cambia nada. Sin él: `query`, `exec` y las demás corren
  dentro de SQLite hasta que vuelve; la fibra NO se aparca mientras tanto (solo se aparca la
  espera de un candado, abajo). Las fibras de los otros hilos del scheduler siguen; las que
  estén en la cola del MISMO hilo esperan a la consulta, y con un solo hilo
  (`RAYLANG_THREADS=1`, `--deterministic`) esperan todas. Medido con una consulta de 0,8 s y
  seis triviales lanzadas a la vez: en la VM las seis acaban al momento; en un binario nativo,
  según el reparto, entre cero y cuatro acaban con la lenta. No hay API para sacar una llamada
  del hilo: un servicio que corre SQL ajeno y debe seguir atento mantiene su bucle en una
  fibra que no hace SQL y acota lo que una consulta puede hacer (un `LIMIT`, o un proceso hijo
  para las pesadas).
- **Esperar un candado** (0.11.0, rayhotel #491): cuando otra conexión tiene el candado de
  escritura, la llamada REINTENTA hasta el plazo de la conexión — 5 s por defecto;
  `sqlite.busy_timeout(c, ms)` o el habitual `exec(c, "PRAGMA busy_timeout = 2000", [])` lo
  cambian, y 0 falla en el acto — aparcando la fibra entre intentos, y luego da `database is
  locked`. Antes esperaba el busy handler de SQLite, dentro de la librería C y reteniendo el hilo:
  la fibra que tenía el candado no podía terminar y todos los escritores quedaban parados hasta el
  plazo (20 escrituras a la vez, más de 20 s). El `PRAGMA busy_timeout` —solo o dentro de un
  script, por `exec` o por `query`— fija el plazo de la conexión. Un script que encuentra el
  candado a mitad espera igual y sigue desde la sentencia que lo encontró (las anteriores no se
  repiten); si vence el plazo, el error lo dice (un `BEGIN` que el script corrió sigue abierto).
  Mientras una llamada espera, la conexión es suya: otra fibra que la comparta espera a que
  termine. Una llamada que espera puede cancelarse (un `scope` cuyo hermano falla): lo que ya
  corrió queda corrido y esa conexión conviene cerrarla. Lo único que NO se espera es lo que esperar no arregla: una
  transacción que ya leyó y quiere escribir mientras otra tiene el candado de escritura da
  `database is locked` en el acto; se deshace y se reintenta, o se empieza con `BEGIN
  IMMEDIATE`. La espera nueva la da raylang 1.27.114; con una toolchain anterior, `db` 0.11 espera
  como siempre (dentro de SQLite).
- `disconnect` libera el handle; usar la conexión después falla **limpio** (error como valor, no
  crash: el ciclo prepare→step→finalize ocurre entero dentro del host, un statement nunca escapa).
- **`last_insert_rowid(c)`** devuelve el rowid del último INSERT (misma conexión). Para el modo
  WAL: `query(c, "PRAGMA journal_mode=WAL", [])` (los PRAGMA que devuelven fila van por `query`).
- **`NULL`** (M347): `query` devuelve texto y un `NULL` sale como `""`; `query_opt(c, sql, params) ->
  Result<[[Option<string>]], string>` lo distingue (`None`). Un `Conn` sirve desde varias fibras (el
  runtime serializa cada llamada); una transacción quiere su propia conexión.
- **No disponible en el playground web** (wasm no compila la librería C).

### `db/bson` (M54.1)

0.12.0: `encode` aborta el programa ante un valor que no puede codificar (un `Raw` que no es un
documento, un `ObjectId` que no mide 12 octetos…), porque devuelve `bytes`. **`encode_checked(fields)
-> Result<bytes, string>`** devuelve un `Err` con la ruta del campo (`field 'sub.inner': Raw must
hold one encoded document`), y **`check(fields)`** dice lo mismo sin codificar.
`is_encoded_document(bytes)` comprueba la forma de un documento ya codificado. Para valores que
vienen de fuera de tu código, usa `encode_checked` (raycdc #476).

**BSON** (el formato de documentos de MongoDB, bsonspec.org) en raylang puro — la base del cliente
MongoDB (M54, en curso). `enum Bson` recursivo (`Double`/`Str`/`Doc`/`Arr`/`Bin`/`ObjectId`/`Bool`/
`Null`/`Int`) + `encode(doc) -> bytes` y `decode(bytes) -> Result<[Field], string>` (errores como
valores, con la posición del octeto) + `dump` (repr JSON-ish para depurar).

```rust
import db/bson;

let doc = [bson.field("hello", bson.Bson.Str("world"))];
let b = bson.encode(doc);                     // los bytes del vector canónico del spec
match (bson.decode(b)) {
    Result.Ok(fields) => { print(bson.dump_doc(fields)); },  // {hello: "world"}
    Result.Err(e) => { print(e); },
}
```

`Int` codifica como int64 y decodifica int32 e int64 (el int de raylang es i64). `Double` usa los
bits IEEE 754 (`math.float_bits`, M54.1a). `Date` (epoch-ms; `dump` = ISO 8601) y `Timestamp`
(interno) soportados. Diferido: Regex (error claro al decodificar).

0.10.1 (raycdc #470, #471): `decimal128_from_string` pasa al exponente los ceros finales que
sobran (`1234…234000`, 34 cifras × 10³, ya no es `Err`). **`Bson.Raw(bytes)`** incrusta un
documento ya codificado como subdocumento, sin decodificarlo; y **`mongo.run_command_seq(c, doc,
seq_name, docs)`** envía parte del comando como secuencia de documentos de OP_MSG (los
`documents` de un `insert`, los `updates` de un `update`), con los documentos ya codificados.

0.9.0 (raycdc #402):

- **`Bson.Decimal128(bytes)`** — un `NumberDecimal`: sus 16 octetos tal cual (IEEE 754-2008 BID,
  little-endian). `decimal128_to_string(b)` da el texto que imprime MongoDB (`12.50`, `1E+3`,
  `-Infinity`) y `decimal128_from_string("12.50") -> Result<bytes, string>` lo construye, sin
  redondear (`Err` con más de 34 dígitos o un exponente que no cabe). `dump` muestra
  `decimal(12.50)`; `to_json` da el texto como string. Antes un `NumberDecimal` hacía fallar la
  consulta entera (`unsupported BSON type: 19`).
- **`Bson.BinSub(subtipo, bytes)`** — un binario con subtipo distinto de 0 (`BinSub(4, uuid)`).
  `Bin(b)` sigue siendo el genérico. **Cambio**: al decodificar, un binario de otro subtipo llega
  como `BinSub`; antes el subtipo se descartaba y todo volvía como `Bin`. Un `match` que esperaba
  `Bin` para un UUID debe añadir el brazo `BinSub`.
- El codificador escribe sobre `bytesbuilder`: 2000 documentos de 11 KB pasan de 2141 ms a 66 ms
  en la VM (16 ms en nativo). Los octetos que produce son los mismos.

**Puente JSON** (sobre `std/json`): `doc_from_json(s) -> Result<[Field], string>` — la ruta
ergonómica para filtros (`mongo.find(c, coll, bson.doc_from_json("{\"nombre\": \"ada\"}")?)`) —,
`from_json(Json) -> Bson` y `to_json(Bson) -> Json` (degradación documentada: `Int` → número JSON
con pérdida > 2^53, `ObjectId`/`Bin`/`BinSub` → hex, `Decimal128` → su texto, orden de campos
perdido).

### `db/mongo` (M54)

0.12.0: **plazo de conexión** (raycdc #477): `connect_timeout`, `connect_auth_timeout`,
`connect_tls_timeout` y `connect_tls_auth_timeout` toman un `timeout_ms` final que acota el connect
de TCP, el handshake TLS, el `hello` y el SCRAM; `socket(c)` da el handle para
`net.set_read_timeout`. **Errores como valores** (raycdc #476): un `Bson.Raw` mal formado en un
documento, o un elemento de la secuencia de `run_command_seq` que no está hecho de documentos
codificados enteros (ninguno, uno, o varios seguidos), es un `Err` y no se envía nada (antes abortaba el programa desde `insert`). `run_command` y
`run_command_seq` siguen devolviendo `Ok` cuando el servidor contesta `ok: 1` con `writeErrors`
—convertirlo en `Err` perdería `n` y los índices que fallaron en un lote—; **`write_error(reply)
-> Option<string>`** saca el primero: mira `writeErrors`, los resultados por operación del comando
`bulkWrite` (MongoDB 8+) y `writeConcernError`. `insert`, `update` y `delete` ya lo convertían en su `Err`.

Cliente MongoDB en raylang puro sobre `db/bson`: framing **OP_MSG** (opCode 2013),
`connect(host, port, user, password, database, nonce)` con `hello` + **SCRAM-SHA-256 vía SASL**
(reusa `net/scram`, el mismo mecanismo que PostgreSQL; verifica la firma del servidor), CRUD
completo y `run_command(c, doc)` para cualquier otro comando (`count`, `listCollections`…): corre
en la base de la conexión —añade `$db` si el documento no lo trae— y un `ok: 0` del servidor es
`Err("mongo: …")`.

```rust
import db/mongo;
import db/bson;

var c = match (mongo.connect("127.0.0.1", 27017, "usuario", "clave", "test", nonce)) { … };
let docs = [[bson.field("nombre", bson.Bson.Str("ada")), bson.field("nota", bson.Bson.Int(36))]];
let _ = mongo.insert(c, "usuarios", docs);          // Result<int> (n; el _id lo asigna el servidor)
let filter = [bson.field("nombre", bson.Bson.Str("ada"))];
let rows = mongo.find(c, "usuarios", filter);       // Result<[[bson.Field]]> (firstBatch)
let set = [bson.field("$set", bson.Bson.Doc([bson.field("nota", bson.Bson.Int(37))]))];
let _ = mongo.update(c, "usuarios", filter, set, false);  // Result<int> (nModified)
let _ = mongo.delete(c, "usuarios", filter);        // Result<int> (n)
mongo.disconnect(c);
```

**Pool** (M318): `pool`/`pool_tls(host, port, user, password, database, size)` · `pool_find(p, coll,
filter)` (reintento único si la conexión reutilizada falla por el cable) · `pool_insert` /
`pool_run_command` (sin reintento) · `pool_with(p, f)` (una conexión para todo `f`: `update`,
`delete`, varias operaciones de una sesión) · `pool_with_retry(p, f)` (bloques idempotentes) ·
`pool_close(p)`.

```rust
```

- Los filtros y documentos son **BSON estructurado** (`[bson.Field]`), no strings → anti-inyección
  por construcción (o desde un string JSON con `bson.doc_from_json`). El `$set` del update lo arma
  el usuario (fiel al protocolo).
- `find` **agota el cursor**: firstBatch + rondas de `getMore` hasta que el servidor reporta id 0 —
  un resultado grande llega completo, no truncado al primer batch.
- **TLS**: `connect_tls(...)` (mismos parámetros) — MongoDB cifra desde el octeto 0, así que es
  `tls_connect` + la misma sesión (cert verificado contra `host`).
- **Fechas**: `Bson.Date` (epoch-ms; `dump` la muestra como ISO 8601) y `Bson.Timestamp` (interno)
  se decodifican/codifican; una colección real con fechas ya no da "tipo no soportado".
- **`authSource`** (0.8.0, raycdc #403): `connect(…, database, nonce)` autentica contra
  `database` **y opera en ella**. Para un usuario definido en otra base (lo habitual: `admin`),
  `connect_auth(host, port, user, password, auth_db, database, nonce)` — y `connect_tls_auth`,
  `pool_auth`, `pool_tls_auth`— autentica contra `auth_db` y opera en `database`. Antes había
  que conectar con `"admin"` y las escrituras acababan en `admin.<colección>` sin aviso.
- **Sin auth** (M309): con `user = ""` la sesión se abre tras el `hello`, sin SCRAM — un servidor
  de desarrollo o un contenedor sin `--auth`.
- **MongoDB 6+** (M309): el `saslContinue` lleva `conversationId` como int32 (`Bson.Int32`, solo
  para codificar: lo decodificado sigue llegando como `Int`) y el intercambio se cierra con el
  `saslContinue` vacío que el servidor pide hasta `done: true`. Verificado contra mongod 8.3.
- **Errores de escritura**: `insert`/`update`/`delete` devuelven `Err("mongo: E11000 duplicate
  key …")` cuando la respuesta trae `writeErrors` (antes un duplicado era `Ok(0)`).
- `run_command(c, doc)`: el documento debe llevar `$db` (`bson.field("$db", bson.Bson.Str(db))`),
  como cualquier comando OP_MSG — `createIndexes`, `drop`, `aggregate`…
- **Diferido**: Decimal128, `batchSize`/`killCursors`, compresión OP_COMPRESSED, Extended JSON.

## Verificación

`tests/mysql_cli.rs`: el cliente corre contra un **servidor MySQL de juguete** (Rust std, TCP
plano) con scramble fijo y la respuesta de auth **precomputada** → offline y determinista; el
servidor verifica la auth octeto a octeto y sirve un result set (con `NULL`), un OK de `exec` y
un `ERR`. Oráculo conductual: VM e intérprete producen el mismo stdout.

`tests/sqlite_cli.rs`: sin servidor — `":memory:"` da una base determinista, así que el test es
un oráculo conductual puro (DDL + INSERT con parámetros + SELECT con `NULL` + transacción con
`ROLLBACK` + error SQL como valor + uso tras `disconnect`), mismo stdout en ambos motores.

`tests/bson_cli.rs`: la codificación reproduce **byte a byte** los vectores canónicos de
bsonspec.org; round-trip exacto de todos los tipos v1; errores como valores con la posición.

`tests/mongo_cli.rs`: servidor MongoDB **de juguete** que habla OP_MSG (BSON armado a mano en Rust)
y reusa las constantes SCRAM **precomputadas** del toy de PostgreSQL. Cubre la conexión, contraseña
mala (la firma del servidor no verifica → lo detecta el cliente), usuario desconocido (`errmsg`),
el CRUD completo (verificando que el documento insertado y el `$set` viajan dentro del comando) y
el error del servidor como valor. Ambos motores, mismo stdout.

## Licencia

[Apache License 2.0](LICENSE) (M281). Copyright 2026 Roberto Ayala.
