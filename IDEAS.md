# raylang — Backlog de features y su impacto en el diseño

> Registro de ideas que NO entran ahora pero queremos considerar a futuro. Para
> cada una anotamos: **impacto** en el diseño actual, **cuándo** podría llegar, la
> **decisión/recomendación** (si la hay) y la **restricción** que debemos respetar
> hoy para no bloquearla.
>
> Las features ya comprometidas (tipos suma, genéricos, `Result`/`?`, UFCS,
> pipelines, stdlib) viven en [DESIGN.md](DESIGN.md) §2 y §10, no aquí.

## Hallazgos de los paquetes de agentes y de `ray mcp` (dic 2026) — sin trabajar

Leídos el 14 dic 2026 sobre la 1.27.134; ninguno reproducido aquí.

- **`llm` — `Usage` no sirve para poner precio** (raymodelgate #595). `input_tokens` incluye
  las lecturas de caché en el dialecto de OpenAI y no en el de Anthropic, y las escrituras de
  caché de Anthropic no aparecen. Es el único que hoy da un número equivocado: iría primero.
  Cambia el significado de un campo publicado.
- **`llm` — salida estructurada** (rayeval #598), **dialecto Responses de OpenAI** (raycode
  #599) y **un modelo falso para pruebas, `llm/fake`** (raycourier #602; ya hay cuatro copias
  en las apps). Superficie nueva.
- **`agent` — cancelar una herramienta en curso y cambiar el catálogo entre turnos** (raycode
  #600). Diseño de API.
- **`ray mcp` — `native: true` en `ray_run`/`ray_test`** (raycourier #601). Ejecutar fuera
  del sandbox de combustible es una decisión de seguridad, no un parámetro más. El hallazgo
  pedía además anotaciones de solo lectura: `ray_fmt` y `ray_doc` ya las llevan desde la
  1.27.100; queda por decidir `destructiveHint: false` en las que corren en el sandbox.
- **`net/webserver` — sin forma silenciosa para el manejador crudo** (de rayeval #597).
  `quiet()` es de `serve_options*`, cuyo manejador devuelve `Response`; `serve_raw_on` siempre
  imprime `listening on port N`. Opciones: un `serve_raw_options_on`, o mandar la línea a
  stderr en todas las formas (rompe a quien la lee de stdout).

## `index_of` para arreglos (ray-sublime #586, dic 2026) — sin decidir

El hallazgo era del diagnóstico (arreglado, DESIGN §543) y de paso pedía la función: hoy un
arreglo tiene `contains` pero la posición de un elemento hay que buscarla con un bucle.
`index_of` ya existe para `string`, como función del prelude con un solo tipo de receptor;
darla también a `[T]` pide decidir cómo conviven las dos (una función por tipo de receptor,
como `contains`, o un nombre distinto: `position`). Impacto: aditivo.

## Apple Intelligence desde un programa raylang (macOS e iOS) — ARCO CANDIDATO, sin caso que lo pida

Pregunta del usuario (12 dic 2026): si se pueden usar desde raylang las capacidades que Apple
expone con Siri y Apple Intelligence. Anotado como candidato; no se abre sin un issue o un
hallazgo de una app. Lo de abajo sale de lo que se sabe de las API de Apple y de leer el repo:
NADA está probado en un equipo.

**Las cuatro piezas, de menor a mayor trabajo.**
- **Writing Tools** (reescribir, resumir, corregir). El sistema las ofrece en los campos de
  texto de un `WKWebView`, y `std/ui` usa `WKWebView`: probablemente ya funcionan. Falta
  comprobarlo en una ventana real y decidir si hace falta una opción para apagarlas o
  limitarlas (`writingToolsBehavior`).
- **Siri y Atajos por el rodeo de la URL.** Ya posible: el usuario crea un atajo que abre una
  URL de la app y esta la recibe por el evento `open` (`[app] opens`). En macOS, `shortcuts
  run` desde `std/process` ejecuta un atajo, incluida la acción «Usar modelo». Solo pide
  documentación (una receta en el MANUAL).
- **El modelo en el dispositivo** (framework Foundation Models, iOS/macOS 26). La API es solo
  Swift. En macOS vale hoy una librería puente (Swift con funciones C) llamada por `ffi`, que
  es el camino que fija el límite de la FFI. En iOS no hay `ffi`: tendría que ser un módulo
  `std/` cuya fuente Swift entra al proyecto Xcode generado solo si el programa lo importa,
  como `RayAlarm.swift` con `std/alarm` (`src/bundle_ios.rs`); macOS necesitaría el
  equivalente en su bundle. Superficie mínima a decidir: disponibilidad, una respuesta
  completa, una respuesta por trozos, y salida con forma (JSON).
- **App Intents** (acciones que Siri, Spotlight y Atajos ven de forma nativa). Cada intent es
  un tipo Swift conocido al compilar y Xcode extrae sus metadatos en el build: no se registran
  en tiempo de ejecución. raylang tendría que GENERAR Swift a partir de una declaración (en
  `ray.toml` o en el programa) y despachar la llamada al programa. Es diseño propio, no un
  añadido al punto anterior.

**Restricciones que no dependen de raylang.** El modelo solo existe en equipos con Apple
Intelligence activado: toda superficie devuelve la disponibilidad como valor y el programa
lleva su alternativa. Es un modelo pequeño (resumir, extraer, clasificar), no un sustituto del
paquete `llm`. Sin equivalente en Linux, Windows ni Android: sería superficie de una sola
familia de plataformas, como `std/alarm`.

**Sin mirar todavía.** Generación de imágenes (Image Playground), Genmoji, inteligencia visual,
traducción.

**Impacto.** Aditivo en los cuatro puntos. No fija nada hoy.

## Materiales del sistema (Liquid Glass) en la WebView de `std/ui` (ray-elements #517) — INVESTIGAR en un arco propio

Decisión del usuario (11 dic 2026): no se implementa ahora; queda para una investigación
independiente, en su propio arco.

**Qué pide el hallazgo.** WebKit dibuja el material real de Apple (con refracción, que
`backdrop-filter` no da) tras una propiedad CSS privada, `-apple-visual-effect:
-apple-system-glass-material`. Solo funciona en un `WKWebView` cuya app activa «la apariencia
del sistema», un ajuste de WebKit que no es público. `ray-elements` ya la usa bajo `@supports`
y cae a su aproximación; en una app raylang la regla nunca se cumple. Propone un campo de
`WindowOptions` o `ui.set_system_materials(h, on)`.

**Por qué no es un cambio directo.** El ajuste es API privada de Apple: puede costar el
rechazo en la App Store (justo el caso de iOS que motiva el hallazgo) y puede cambiar o
desaparecer en cualquier versión del sistema.

**Qué tiene que responder la investigación.**
- Qué ajuste exacto lo activa en macOS y en iOS, desde qué versión, y si es el mismo.
- Si hay un camino PÚBLICO equivalente (una vista nativa con el material, detrás o delante de
  la página: `std/ui` ya tiene vistas hijas y barras nativas, #519/#550).
- Qué dice la revisión de la App Store de ese ajuste (precedentes, no suposiciones).
- Cómo falla cuando no está: que la página siga cayendo a su `@supports`.
- Si se hace: opción apagada por defecto, documentada como privada; macOS primero.

Fuentes del hallazgo: alastair.is («Apple has a private CSS property to add Liquid Glass
effects to web content»), bug 294497 de WebKit.

**Revisión del 22 dic 2026.** Dos cosas nuevas:

- *Qué cubre ya lo público.* El caso que motivó el hallazgo es la barra inferior de
  ray-elements (`ray-bottom-nav glass`). En iOS esa barra ya puede ser la del sistema, que en
  iOS 26 se pinta con el material real: `ui.tab_bar`, `ui.nav_bar` (con buscador y botones),
  `ui.popup_menu_at`, `ui.share` y las alertas (DESIGN §495–§500), todo ejercitado en la app
  de ejemplo `ray-apps/raynative`. Lo que NO cubre: el material sobre un elemento HTML
  cualquiera (una tarjeta, un panel flotante de la página) y todo macOS, donde esas barras
  devuelven `Err`.
- *Qué ajuste lo activa* (sonda en macOS 26.6, `WKWebView` pelado): con
  `-[WKWebView _setUseSystemAppearance:YES]` la página pasa de `CSS.supports('-apple-visual-effect',
  '-apple-system-glass-material') == false` a `true` (también `-apple-system-blur-material`).
  `WKPreferences` responde al mismo selector, pero ponerlo ahí no basta. Es SPI de WebKit:
  la pregunta de la App Store sigue sin respuesta, y en iOS no se ha sondeado.

Con esto, lo que quedaría por hacer es pequeño en código (una opción de ventana apagada por
defecto, macOS primero) y la decisión es solo de riesgo: usar SPI en apps que van a la tienda.

## Dos propuestas que dejan los hallazgos #580 y #582 (dic 2026) — sin decidir

- **Trabajo bloqueante fuera del hilo del scheduler** (ray-sublime #582). Una consulta larga
  de `db/sqlite` retiene su hilo: en nativo, las fibras que caen en su cola esperan con ella.
  Opciones: que las llamadas de sqlite vayan al pool de bloqueantes (como `process.run` y los
  `extern … blocking`), o un `spawn_blocking(f)` general. Lo primero cambia el coste de cada
  consulta corta (un salto de hilo); lo segundo es superficie nueva. Impacto: aditivo.
  **Medido (22 dic 2026, nativo release, Mac, sqlite en memoria):** una consulta corta cuesta
  ~1,0 µs (INSERT dentro de una transacción) y ~1,25 µs (SELECT por clave primaria); el salto
  al pool de bloqueantes, 3,6–3,7 µs por llamada (un `extern … blocking` trivial frente a
  70 ns sin `blocking`). Mandar TODAS las consultas al pool las dejaría en ~4,9 µs: unas
  cuatro veces más lentas, para ganar solo en las largas (un SELECT de 1000 filas ya cuesta
  145 µs, y ahí el salto es un 2,5 %). **Conclusión: por defecto no.** Tiene que ser a
  elección de quien sabe que su consulta puede tardar: un interruptor por conexión
  (`sqlite.offload(c, true)`, lo más barato y sin superficie en el lenguaje) o el
  `spawn_blocking(f)` general. Sin decidir cuál.
- **Que el proyecto del archivo mande sobre el del directorio actual** (ray-sublime #580).
  Hoy manda el `ray.toml` de encima del cwd (M366, deliberado: un archivo suelto dentro de
  un proyecto es un módulo de ese proyecto). Un editor que lanza `ray run <archivo>` desde
  otra carpeta espera lo contrario. Cambiarlo rompe el uso actual. **Hecho por la vía aditiva**
  (DESIGN §554): el flag `--project <dir>`. La regla por defecto no cambia.

## Resumen de impacto

> ⚠️ **Esta tabla es un registro histórico de clasificación**, no el estado del proyecto. Se escribió
> "tras M26" y cada fila anota el impacto que una idea **tenía sobre el diseño de entonces**, junto con
> lo que se decidió. Casi todas están ya ✅ COMPLETO (el proyecto va por **M100**): consérvala para
> saber *por qué* algo se aceptó, se difirió o se descartó, no para saber qué existe hoy — eso está en
> [SPEC.md](SPEC.md) (lo normativo), [REFERENCE.md](REFERENCE.md) (el catálogo) y
> [CHANGELOG.md](CHANGELOG.md) (lo entregado).
>
> Las ideas **vivas** (las que aún no se han hecho) están en las secciones numeradas de más abajo, no
> en esta tabla.

| Idea | ¿Dónde pega? | Cuándo | Estado |
|------|--------------|--------|--------|
| Concurrencia (goroutines / async / suspend) | **Arquitectura de la VM** | **M12** | ✅ **COMPLETO** (DESIGN §21): **CSP sobre la VM** — green threads cooperativos M:1, canales tipados, structured concurrency; data-race freedom **vía CSP** (no ownership); scheduler determinista; intérprete = oráculo secuencial. Surface: `spawn(closure)->Task<T>`, `channel()`/`channel(n)`/`send`/`recv->Option<T>`/`close`, `join`, `scope`, `select` (builtins). Sub-fases: ✅ **M12.1** slice CSP (spawn + canales no acotados + scheduler determinista; solo VM, intérprete da error limpio; `close` ad-hoc polimórfico con el de handles; GC multi-raíz) · ✅ **M12.2** acotados/backpressure (`channel(n)`, `n≥0`; `n=0` rendezvous; `send` se vuelve punto de yield al llenarse la cola; `recv` despierta al emisor bloqueado; `VmChannel.cap`; `Waiting::Recv`/`Send(v)`; el valor del emisor aparcado es raíz del GC) · ✅ **M12.3** structured concurrency (`Task<T>`+`join(t)->T`+`scope(fn()->R)->R`; `spawn` pasa a devolver `Task<T>`; el scope posee las tareas lanzadas dentro y las une al salir; propagación del fallo de una hija vía captura en la `Task` y re-lanzado en `join`/`ScopeEnd`; estado por fibra `task`/`scopes`; GC multi-raíz; diferido: cancelación de hermanas) · ✅ **M12.4** `select(chs: [Channel<T>]) -> int` (bloquea hasta que un canal esté listo para recibir; devuelve el índice del primero listo, determinista; `recv(chs[i])` toma el valor; `Waiting::Select`, `wake_select_waiters`; solo VM) · ✅ **M12.5** cancelación de hermanas (semántica, sin superficie: al fallar una tarea del `scope`, se cancelan las hermanas pendientes —`cancel_task` recursivo: las saca de ready/parked y cancela nietos— y se propaga el fallo original; `ScopeEnd` cancela en vez de esperar; `fail_current_fiber` cancela los hijos de una fibra-hija que falla; cooperativa, no preemptiva). **M12 COMPLETO** (diferido: cancelación preemptiva, `Selected<T>` índice+valor, select de send, `cancel(t)` explícito). Diferido: algebraic effects (intérprete a pila explícita), M:N paralelo (GC thread-safe). Descartado: ownership/regiones |
| **raylang de producción** (cambio de norte) | Todo el runtime | **M33–M43** | ✅ **COMPLETO** — los cuatro arcos ejecutados: A estabilidad (spans/no-ICE/SPEC/un motor) · B rendimiento + M:N por actores · C ecosistema (`ray` + paquetes + `std/` + FFI) · D endurecimiento + 1.0. El contrato vigente que salió de ahí es **[PRODUCTION.md](PRODUCTION.md)** (crónica en DESIGN §37). De lo que quedó fuera de la 1.0: el **backend nativo** acabó haciéndose (y es el destino de despliegue); macros, effects y reflection siguen aquí sin hacer |
| Null safety | Sistema de tipos | hecho | ✅ no hay `null` (`Option<T>`, M6) |
| Introspección / reflection | Modelo de valores de la VM | post-M11 | 💤 puerta abierta (los valores cargan tipo en runtime) |
| Structs vs interfaces/**traits** | Sistema de tipos / polimorfismo | **M9** | 📌 recomendación fijada (traits estilo Rust) |
| Hot code reloading | Indirección de llamadas en la VM | tardío | 💤 acomodable |
| Visibilidad (`pub` vs mayúscula) | Sistema de módulos | **M11** | 📌 recomendación fijada (`pub` explícito) |
| **Módulos por directorios** (`import geo/formas/circulo;`) | Loader + parser de `import` | **M11.5** | ✅ separador `/` fijado; **solo leaf-binding** + `as`; prohibido el acceso por ruta en expresiones (ambiguo con `/` y mala práctica); rutas absolutas desde la raíz. Diferido: imports relativos, `pub` granular |
| **Aislamiento de módulos** (`mod.ray` = cápsula) | Loader (resolución + aristas) | **M11.6** | ✅ estrategia "cápsula": `mod.ray` vuelve un directorio direccionable (`import geo;`) y **encapsula** su subárbol; reexport `pub from … import …` (-a) + enforcement del borde (-b); descartados `internal/`-Go y `mod x;`/`pub(crate)`-Rust |
| **Redes + base moderna** (sockets / HTTP / JSON · reloj/RNG/math) | Builtins (transporte/base) + librería raylang (protocolos) | **M15** | ✅ **COMPLETO** — DESIGN §24. Dirección fijada: **transporte = builtins** (sockets TCP/UDP sobre `std::net`, cero deps, molde de handles de M11.8); **protocolos (HTTP/URL/JSON) = librería en raylang** con `import`; **carga útil = `string`** por ahora (bytes diferido); **bloqueante primero** (async sobre el scheduler de M12 = capstone M15.5). ✅ **M15.1a** matemáticas (`sqrt`/`pow`/`floor`/`ceil`/`round`/`abs`/`min`/`max`/trig/`ln`/`log10`/`exp`/`pi`/`e`; opcode parametrizado `MathF(MathFn)`; determinista → oráculo). ✅ **M15.1b** reloj/RNG (`now`/`monotonic`/`sleep`/`random`/`random_int`; PRNG **SplitMix64** propio sembrado del reloj, cero deps; no determinista → pruebas de propiedades por subproceso). ✅ **M15.2** cliente TCP (`tcp_connect`/`socket_read`/`socket_write` sobre `std::net::TcpStream`; carga útil `string`; lectura por trozos; el handle reusa el registro de archivos de M11.8 → `close` extendido a sockets; helpers clonan el stream para no retener el lock en I/O bloqueante; subproceso vs. servidor de juguete en Rust). ✅ **M15.3** servidor TCP (`tcp_listen`/`tcp_accept`/`local_port` sobre `std::net::TcpListener`; `OpenHandle::Listener` en el mismo registro; `accept` clona el listener para no retener el lock; servidor **secuencial bloqueante** —una conexión a la vez en M:1, el concurrente real es M15.5—; subproceso con el `.ray` como servidor). **Transporte TCP completo.** ✅ **M15.4a** JSON **como librería en raylang** (`examples/web/json.ray`: `parse`/`stringify` de descenso recursivo; objetos = `Map<string,Json>` → salida canónica con claves ordenadas; errores como `Result`; **cero runtime**, puro front-end + stdlib). Materializa "protocolos/libs en el propio lenguaje". Limitación: escapes `\uXXXX` no soportados (pediría un builtin code-point→char). Probado por subproceso (golden) en ambos motores. ✅ **M15.4b** HTTP **como librería en raylang** (`examples/web/http.ray`: `fetch`/`request`/`header` + parseo de URL y de respuesta, sobre los builtins TCP de M15.2; solo `http://`, `Connection: close` + leer-hasta-EOF; cabeceras en `Map` con clave en minúsculas; **cero runtime**). Atajo `fetch` (no `get`: chocaría con el `get` de Map, raylang no tiene sobrecarga). **Compone con `json`** (un GET cuyo cuerpo se parsea con la librería JSON) → showcase de librerías de raylang componiéndose. Probado vs. servidor HTTP de juguete en Rust, ambos motores. **M15.4 (protocolos en raylang) COMPLETO.** ✅ **M15.5** (capstone) sockets no bloqueantes integrados con el scheduler de M12: `tcp_accept`/`socket_read` **ceden la fibra** (la VM voltea sus sockets a no bloqueantes; en `WouldBlock` aparca en `io_parked` y el scheduler hace **busy-poll cooperativo** —duerme ~1 ms y re-encola— cuando nadie está listo; cero deps, sin `epoll`). Reusa los opcodes `SocketRead`/`TcpAccept` (solo cambia su ejecución en la VM); GC rootea `io_parked`; `cancel_task` también. El intérprete sigue con sockets bloqueantes (un hilo). Con `spawn` → **servidor concurrente** sobre un hilo (test de ordenación: el 2.º cliente recibe su eco antes de que el 1.º envíe). **Solo VM.** Diferidos de M15.5 ya resueltos: `epoll`/`kqueue` (M17), `bytes` (M16), TLS (M19.4), y la **cesión en `socket_write`** (post-M19: escritura parcial no bloqueante + aparcado por interés de **escritura** en el poller; ya no gira). **M15 COMPLETO.** Sin gestor de paquetes (las "libs externas" son archivos/cápsulas del proyecto) |
| **Tipo `bytes`** (datos binarios) | Nuevo tipo en todo el pipeline (como `char`) + I/O binaria | **M16** | ✅ **COMPLETO** — DESIGN §25. Secuencia **inmutable** de octetos, hermano de `string` (inline en la VM, `Rc<Vec<u8>>` en el intérprete; no toca el GC). Cierra la deuda de M15 (carga útil binaria correcta) y cimenta TLS (M17) y el backend nativo (M18). ✅ **M16.1a** el tipo: `Type::Bytes` + keyword `bytes`; literal **`b"..."`** con escapes de string + **`\xNN`** (octeto arbitrario); `len(bytes)`, indexar `b[i] -> int`, `==` estructural; oráculo (incl. UTF-8 multibyte y bytes nulos). `print(bytes)`/`to_string(bytes)` → hex (post-M19, `bytes_to_hex`; oráculo). ✅ **M16.1b** string-interop: `to_bytes(s) -> bytes` (codifica UTF-8, builtin), `from_utf8(b) -> Result<string,string>` (decodifica; primitivo `__from_utf8` etiquetado + envoltorio en el prelude) y concatenación `b1 + b2` (se extiende `Add` en checker + ambos motores); oráculo (round-trip, UTF-8 inválido → Err). ✅ **M16.1c** I/O binaria: `read_file_bytes`/`write_file_bytes` (disco) y `socket_read_bytes`/`socket_write_bytes` (red); cierra la deuda binaria de M15 (octetos crudos intactos, incl. `\x00`/`\xff`). Gotcha: el arreglo `[T]` es homogéneo → las **lecturas** devuelven `[bytes]` con el tag también en bytes (`[b"ok", datos]`/`[b"err", msg_utf8]`); las escrituras siguen con `[string]`. `socket_read_bytes` cede al scheduler como `socket_read` (M15.5). Probado por subproceso, ambos motores; ejemplo `binario.ray`. **M16 COMPLETO.** ✅ **`bytes` como clave de Map** (post-M19: `MapKey::Bytes`, hashable/Ord como un string; oráculo). Diferido: mutabilidad |
| **`epoll`/`kqueue`** (readiness real de E/S) | Poller del SO en `src/poll.rs` (FFI propio) + scheduler de la VM | **M17** | ✅ DESIGN §26. Sustituye el **busy-poll de M15.5** (dormir 1 ms + re-encolar todas) por **notificación de readiness del SO**: el scheduler se **bloquea** hasta que algún socket esté listo y despierta **solo** las fibras de esos fds. **Invariante cero-deps mantenida**: en vez del crate `libc`, se declaran los `extern "C"` (`kqueue`/`kevent` macOS/BSD, `epoll_*` Linux, `close`) — viven en libSystem/libc, siempre enlazados; `unsafe` **acotado** a `src/poll.rs`. Los fds salen de `std` (`AsRawFd`). `io_parked` pasa a llevar el `fd` por fibra. **Fallback honesto** al busy-poll en plataformas sin poller (Windows) o EINTR → siempre hay progreso. Bloqueo infinito (sin timeout): esperar a la red es correcto y no quema CPU. **Cero cambios observables** → la garantía es la **regresión** (tests de red concurrente verdes, ahora vía `kqueue` real). Solo VM. ✅ cesión en `socket_write` (post-M19: escritura parcial + aparcado por interés de escritura en el poller —`wait(read_fds, write_fds)`—). Diferido: registro persistente del poller, edge-triggered, `bytes`/bitops en el toolchain auto-alojado |
| **La capa web** (servidor HTTP async + SSE · HTTP en bytes · WebSockets `ws://` · TLS) | Librerías raylang sobre sockets/scheduler (cero runtime) · cómputo cripto vs. cero-deps | **M19** | ✅ **COMPLETO** — DESIGN §28. Construye la capa de aplicación sobre el transporte (M15) + concurrencia (M15.5/M17) + `bytes` (M16). Filosofía de M15: protocolos = librería en raylang. ✅ **M19.1** servidor web async + SSE (`webserver.ray`: `Request`/`Response`, `read_request`/`send_response`, `serve`/`serve_raw` concurrentes, SSE vía `text/event-stream` — cero runtime nuevo) · ✅ **M19.2** HTTP en `bytes` (builtin **`sub_bytes`** —único toque de runtime— + cliente/servidor con cuerpo `bytes`, cabeceras texto; `bytes_response`/`body_text`/`request_text`; round-trip binario `\x00`/`\xff` intacto) · ✅ **M19.3** WebSockets `ws://` **COMPLETO**: M19.3a operadores **bit a bit** `& | ^ ~ << >>` (único toque de lenguaje; precedencia C; `>>` partido en el parser para genéricos anidados; oráculo) + M19.3b **SHA-1+base64 en raylang** (cero runtime; vectores RFC 3174/4648/6455) + M19.3c handshake/framing/echo server (`websocket.ray`/`websocket_echo.ray`; builtin `bytes_of`; e2e en el test) · 🚧 **M19.4** TLS/SSL — **DECIDIDO con el usuario: excepción de cero-deps con `rustls`** (1.ª dependencia de Cargo; excepción consciente y acotada al dominio TLS, donde "hazlo a mano" es irresponsable). Sub-fases: ✅ **M19.4a** cliente TLS bloqueante + `https://` (`tls_connect` + `OpenHandle::Tls` en el registro de sockets → `socket_read_bytes`/`socket_write_bytes`/`close` desvían a TLS, `http.ray` habla https transparente; `webpki-roots` + `SSL_CERT_FILE`; test determinista con servidor TLS local en `tests/tls_cli.rs`); ✅ **M19.4b** servidor TLS + `wss://` (`tls_accept`; rustls conducido a mano sobre el enum `Connection`, **integrado con el scheduler no bloqueante** —aparca la fibra al bloquear leyendo, mismo `io_parked`/poller de M15.5/M17—; la misma bomba sirve a ambos motores —sobre socket bloqueante `read_tls` bloquea—; `wss_echo.ray`; e2e en `tests/tls_cli.rs`). **M19.4 + M19 COMPLETOS.** Único punto donde se rompe cero-deps: TLS (excepción consciente) |
| **Cripto, identidad y clientes cloud** (SHA-256/HMAC · JWT/UUID · URL/cookies · tiempo · Redis · HTTP robusto · UDP) | Librerías raylang sobre M19 (cero runtime) salvo UDP (3 builtins) | **M20** | ✅ **COMPLETO** — DESIGN §29. La capa que un servicio cloud/distribuido necesita; filosofía M15/M19 (protocolos = librería raylang). Librerías cripto = cómputo puro determinista → verificadas contra vectores estándar (NIST/RFC/openssl/Python) por ambos motores. ✅ **M20.1** SHA-256 (`sha256.ray`, gemelo de SHA-1) · ✅ **M20.2** HMAC-SHA256 + base64url + hex (`hmac.ray`/`hex.ray`; RFC 2104/4648) · ✅ **M20.3** JWT HS256 + UUID v4 (`jwt.ray`/`uuid.ray`; verify en tiempo casi constante; JWT idéntico byte a byte a la referencia) · ✅ **M20.4** URL percent-encoding + query + cookies (`url.ray`/`cookie.ray`; setters `with_*` por UFCS cross-module) · ✅ **M20.5** fechas/horas UTC (`time.ray`; algoritmo de Hinnant, ISO 8601/RFC 1123/duraciones; cero runtime, lo cubre el oráculo de self-hosting) · ✅ **M20.6** cliente Redis RESP2 (`redis.ray`; e2e vs. servidor de juguete) · ✅ **M20.7** HTTP robusto (`request_with`/`fetch_follow`/chunked en `http.ray`) · ✅ **M20.8** UDP (único toque de runtime: `OpenHandle::Udp` + 3 builtins/opcodes en ambos motores; `udp.ray` con `Packet{host,port,data}`) · ✅ **M20.9** AWS Signature V4 (`sigv4.ray`; vector oficial get-vanilla) · ✅ **M20.10** gzip/deflate: descompresor DEFLATE/INFLATE en raylang puro (`inflate.ray`, port de puff.c; 3 tipos de bloque + CRC-32) + integración `Content-Encoding: gzip` en `http.ray` · ✅ **M20.11** cesión cooperativa de `udp_recv_from` en la VM (aparca la fibra en el fd, como TCP) · ✅ **M20.12** encoder DEFLATE (`deflate.ray`; LZ77 con cadenas de hash + Huffman fijo; gzip/zlib; verificado por round-trip con inflate.ray + compatibilidad con Python). **M20 COMPLETO** |
| **Cliente DNS** (resolución sobre UDP) | Librería raylang sobre los sockets UDP de M20 | **M22** | ✅ DESIGN §31. `dns.ray` (RFC 1035): resuelve **A/AAAA/MX/CNAME/TXT** por UDP; `query`/`query_a`/`query_aaaa`/`query_mx`/`query_cname`/`query_txt` → `enum Record`. La pieza difícil = **compresión de nombres** (punteros `0xC0`; `read_name` los sigue y devuelve la posición siguiente; también en el RDATA de MX/CNAME) + IPv6 canónica con `::` (RFC 5952) + character-strings de TXT. Verificado e2e contra un servidor DNS de juguete (los 5 tipos según QTYPE, con compresión) por ambos motores + comprobado contra DNS real (8.8.8.8). Diferido: SOA/PTR, TCP fallback, caché por TTL |
| **Observabilidad** (logging estructurado + métricas Prometheus) | Librerías raylang puras (cero runtime) | **M21** | ✅ DESIGN §30. ✅ **M21.1** logging estructurado en JSON (`log.ray`; niveles, campos tipados, escapado, builder encadenable por UFCS; verificado con Python `json.loads`) · ✅ **M21.2** métricas Prometheus (`metrics.ray`; counters/gauges/histogramas con labels, formato de exposición de texto; verificado por validación estructural en Python) · ✅ **M21.3** endpoint `/metrics` real (`metrics_server_demo.ray`; monta metrics sobre webserver, Registry compartido capturado en el handler, escrapeable por Prometheus) · ✅ **M21.4** histogramas con labels (familia de series por conjunto de labels, `le` fusionado, creación canónica en la 1.ª observación; verificado por cumulatividad por grupo en Python). Las libs puras las cubre el oráculo de self-hosting. **M21 COMPLETO** |
| **Habilitadores de self-hosting** (`Map<K,V>`, `assert`/test, recursión profunda) | Runtime + GC (Map) · runner (test) · hilo/límites (recursión) | **M13** | ✅ **completo** (DESIGN §22): **M13.1** `Map<K,V>` heap obj en ambos motores · **M13.2** `panic`/`assert`/`assert_eq` + runner aislado por prueba (`@test` unit/bool, filtro) · **M13.3** pila grande (hilo worker) + límite de marcos con error limpio + **TCO en ambos motores** (no quedó diferido). Genérica vía `Hash` sigue diferida |
| **Self-hosting** (raylang en raylang) | Capstone: lexer/parser/checker/intérprete/loader en raylang | **M14** | ✅ **LOGRADO — meta-circularidad** (DESIGN §23): el compilador entero escrito en raylang corre **sobre el intérprete auto-alojado** (lex/parse/check + run-on-run idénticos a Rust). Decisiones: intérprete (no VM), checker = validador, resolución en runtime (= *erasure* gratis). Oráculo Rust (texto canónico para front-end, conductual para back-end) |
| **VM auto-alojada** (compilador→bytecode + VM en raylang) | Back-end alternativo en raylang | **M14.5** (opcional) | 💤 diferido: el M2 de este módulo. El intérprete auto-alojado es el oráculo, igual que en Rust M1→M2 |
| **Tooling de editor** (coloreado / LSP) | Front-end (reutiliza el checker) | **M10** | ✅ coloreado (VSCode/Sublime) + **LSP completo**: diagnósticos, hover/def, find-references, rename, completion (de archivo + **de miembros** `recv.`, M45), signature help (M10.2b–f). Clientes VSCode/Sublime/Neovim/Helix |
| **Anotaciones** (`@test`, `@derive`, …) | Parser + fase que las consume | **M10** | ✅ conjunto cerrado: `@test` + runner, `@derive(Eq, Show)` (genera el `impl`). `@delegate`/macros de usuario → diferidos |
| **`@derive(ToJson)`** (serialización JSON derivada) | Checker (`generate_derives`, como Eq/Show) | **M93.5** | ✅ **HECHO** (structs no genéricos; campos primitivos/ToJson anidados; enums/arrays/Map diferidos con error claro; trait en `std/json` desde M93.4 + builder `obj().field(...)`). Extensiones pendientes a demanda: enums (representación por decidir), `[T]`/`Map`/`Option` como campo (pedirían impls genéricos `impl<T: ToJson> ToJson for [T]`) |
| **Nativo: pool de hilos para `__ray_spawn`** | Preámbulo del transpilador (runtime de concurrencia) | **M96** | ✅ **HECHO** (DESIGN §87): thread-cache creciente (pool fijo = deadlock con fibras de conexión bloqueadas) con protocolo sin pérdida y reset del estado thread-local por tarea. Medido (`wrk -t4 -c500`, framework `/yo`): 18,0k → **58,3k req/s (3.24×)**, p50 14.9→2.4 ms, p99 1.24s→231 ms, timeouts 172→0. Semántica intacta (cli_cli 88/88, corpus nativo byte-idéntico) |
| **Nativo: cola p99 bajo alta concurrencia** | — | **RESUELTA (M96b) / metodología** | ✅ causa cazada con trazas de latencia por lock: `try_clone()` = syscall `dup()` DENTRO de la sección crítica del registro (158 stalls de hasta 112 ms en 12 s → convoyes). Fix: `Arc<TcpStream>` (clonar = ns) → mutexwait 23k→3k muestras, **94.4k→107.1k req/s (+13.5%)**, p50 235 µs. La cola restante bajo wrk es SATURACIÓN (open-loop a plena CPU = mide profundidad de cola); para SLO real, medir a tasa fija (wrk2 -R). Secuela anotada: el MISMO patrón try_clone-bajo-lock vive en la VM (`builtins.rs::socket_clone`) — aplicar Arc allí cuando toque perf de VM |
| **Framework: coste por petición** (logging, no el rebuild) | net/log + std/time (formateo/stdout por petición) | **investigada (M96b), reorientada** | 📌 la teoría original (rebuild de App + regex por petición) resultó FALSA al descomponer (18 jul): sin `GET_re` = 61.5k (≈igual que completo 62.4k); sin `log_requests` = **80.8k** → el LOGGING es el 31% del gap (now_utc + to_iso8601 + JSON + print-con-lock POR PETICIÓN); el rebuild+enrutado solo ~14% (80.8k vs 94.4k pelado). Palancas: cachear el timestamp formateado (granularidad 1 s), buffer de stdout, emit más barato. El handler-por-conexión (catch_unwind) baja de prioridad |
| **Backticks** (`` `…${expr}…` ``: string sin escapar `"`) | Lexer + fmt + gramáticas de editores | **M95** | ✅ **HECHO** (jul 2026): delimitador alterno donde `"` es literal, multilínea, misma interpolación `${}` (M27.3), mismo token `Str`/`InterpStr` (el resto del pipeline ni se entera); el fmt preserva el delimitador oliendo el fuente; demo `examples/basics/plantillas.ray` (byte-idéntico VM↔nativo). Diferido: el espejo del lexer auto-alojado (mismo estado que la interpolación M27.3 — el corpus los excluye) |
| **API de runtime / I/O** (`args`, `input`, `env`) | Builtins / stdlib | **M11** | ✅ `args`/`input`/`read_int`/`env`/`eprint` + I/O de archivos (`read_file`/`write_file`/`exists`/`append_file`/handles con buffering). `main` sin parámetros |
| **stdlib** (orden superior / string / I/O / arreglos) | prelude + builtins | **M7/M11** | ✅ `map`/`filter`/`fold` (M7.3) + string completa (M11.1/4/7a) + arreglos (`+`/`reverse`/`pop`/`contains`/`position`, M11.7b) + `sort`+`Ord` (M11.7d). Registro único de builtins (L1) |
| **stdlib importable** (math/tiempo/cripto → módulos `std/…`) | Contenido: builtins → `std/*.ray` (cero maquinaria) | **M49** | ✅ **COMPLETO** (`std/math`, `std/time`, `std/random`, `std/crypto` embebidos en `src/stdlib.rs`) — plan original ([docs/M49-stdlib-importable.md](docs/M49-stdlib-importable.md)). Continúa M48 (descongestionar el namespace de **valores**): saca las familias matemática/tiempo/cripto del global a módulos importables (`import std/math; math.sqrt(x)`), dejando globales solo lo universal (`print`/`panic`/`assert`) y **core la concurrencia** (atada al modelo de ejecución). **Cero maquinaria nueva**: reusa la std **embebida** (M40.5, `src/stdlib.rs`+`include_str!`) + el patrón `__x`+envoltorio (como la I/O). **Empieza por `std/math`** (mayor liberación de nombres —`min`/`max`/`abs`/`round`— + ya está a medias). Decisiones recomendadas (a confirmar): `min`/`max` genéricos sobre `Ord` y `abs` sobre un trait nuevo `Signed` → **puros en raylang, sin opcode** (poda `Abs`/`Min`/`Max`); `pi`/`e` → `const PI`/`const E` (poda `Pi`/`E`); `random`/`random_int` → `std/random` (no deterministas, aparte del `math` puro); corte en seco con el **reescritor AST** de M48.4e (+ auto-`import`). Sub-fases: 49.1 `std/math` (a: float; b: abs/min/max+consts) · 49.2 `std/time`+`std/random` · 49.3 `std/crypto`. Verificación: oráculo (deterministas) + subproceso (RNG/tiempo). **Restricción hoy**: no bloquea nada (el embedding + wrappers ya existen; la migración es mecánica) |
| **stdlib importable II** (fs/collections/net → `std/…`) | Contenido: prelude/builtins → `std/*.ray` (molde M49) | **M50** | ✅ **COMPLETO** (`std/fs`, `std/net`, `std/collections/*` embebidos en `src/stdlib.rs`) — plan original ([docs/M50-stdlib-fs-collections-net.md](docs/M50-stdlib-fs-collections-net.md)). Cierra la descongestión del namespace de valores (tras M48/M49): saca del prelude global los 3 grupos grandes que quedan → **`std/fs`** (read_file/write_file/…/open/exists; disco = opt-in, *capability hint*), **`std/collections`** (Set/Deque/StringBuilder, puras), **`std/net`** (tcp/tls/socket/udp). Se quedan globales los esenciales (`Option`/`Result`/`?`, map/filter/fold, print/eprint/panic/assert) + `close` (ad-hoc); stdin/`env` a decisión aparte. Mecanismo M49 (`__x`+envoltorio, migración dirigida por errores). Alcance tratable: collections ~2 archivos, net ~15 (ninguno embebido usa red), fs moderado. Collections en **submódulos** `std/collections/set`·`deque`·`stringbuilder` (leaf-binding M11.5: `import std/collections/set; set.new()` — agrupa Y sin prefijo redundante; sin maquinaria nueva). Verificación: oráculo (collections) + subproceso (fs/net). Sub-fases 50.1 fs · 50.2 collections · 50.3 net |
| **Ecosistema de paquetes** (registro central + política de tiers) | CLI (`ray add`/`publish`) + índice git + gobernanza de `std/` vs paquetes | **M51** | 📌 **DISEÑO FIJADO** (DESIGN §53 política de tiers, §54 registro). Dos piezas: (a) **política de tiers** (gobernanza, ya explícita): `std/` embebida (universal/ligera/estable) vs paquetes `packages/*` (nicho/pesado/API propia) vs `examples/` (demos); criterios de colocación + pipeline de promoción `examples/→std|paquete`. (b) **Registro central** = cierra la brecha nº1 de PRODUCTION.md ("flexible en el lenguaje, ❌ en el ecosistema"): **índice respaldado por git** (repo `nombre → git URL + versiones + hash`, sin servidor propio, reusa toda la maquinaria de M39c: cápsula/lock/transitivas/MVS), `ray.toml` **por nombre** (`foo = "1.2.0"`), `ray add`/`ray publish`/`ray yank`. Prereq: **rangos semver de verdad** (diferido de M39c). Fases: ✅ **51a** leer índice+`ray add`+rangos semver (`src/index.rs`: `VersionReq` exacta/caret/tilde/`*`, lector `<index>/<name>.toml`, `resolve`/`latest`; `deps::ensure` resuelve por nombre vía índice y delega en git+lock; `ray add` con `manifest::upsert_dependency`; índice por `RAY_INDEX`/`[registry] index`; tests offline `tests/registry_cli.rs`) · ✅ **51b** `ray publish` (valida name+version+parseo · `deps::hash_package` · `index::append_version` inmutable · spec git de `--repo` o derivada de `origin`+tag `v<ver>`; tests offline con bare repo) · ✅ **51c** índice remoto por git (clonado/cacheado en `.ray-deps/.index`) + lock-pinning (reproducibilidad de caret) + `ray update` (re-resuelve + `git pull`) + `ray yank`/`--undo`. **M51 COMPLETO** (tests offline en `tests/registry_cli.rs`, 11 casos; cero runtime). Diferido: UI/búsqueda web, firmas de publicación, mirrors, namespaces con dueño |
| **Identificadores en inglés** (deuda: nombres mezclados es/en) | Rename transversal (Rust `src/` + core raylang) | **diferida (tras M49)** | ✅ **COMPLETO** (M132 barrido final de spanglish, DESIGN §129; los métodos de trait son `eq`/`show`/`less`) — regla y plan ([docs/limpieza-nombres-en-ingles.md](docs/limpieza-nombres-en-ingles.md), regla en CLAUDE.md § Convenciones). Los **identificadores** (funciones/métodos/variables/params/tipos/campos) deben ir en **inglés**; comentarios/`///` en español. El código antiguo mezcla ambos (`cargar`/`analizar`/`nombre_fachada`/`receptor`/`otro`…). Tres tiers por riesgo: **A** Rust `src/` interno (~66+ fns + vars, NO rompe) · **B** core raylang interno (selfhost/prelude/std vars privadas, NO rompe; `std/` ya casi todo inglés) · **C** ⚠️ **INCOMPATIBLE**: los métodos de trait user-facing `Eq.igual`/`Show.mostrar`/`Ord.menor` → inglés (toca cada `impl`+llamada del corpus + `@derive` + reescritor AST + self-hosted + docs; fase aparte, la última). Código **nuevo ya en inglés**. Se hace **tras cerrar los puntos pendientes** (M49.2/49.3). Verificación: suite completa (A/B) + oráculo/self-hosting byte-idéntico (C) |
| **Optimización de la VM** | `bytecode`/`compiler`/`vm` | transversal **(activo)** | 🚧 DESIGN §27, registro medido en §11. Foco tras **aparcar M18** (backend nativo) por decisión del usuario. Principio: **incremental y midiendo** — banco `benchmarks/` (`bench.sh`+hyperfine o `measure.py` sin deps) y se conserva solo lo que supera el ruido (~3–5 %), oráculo VM↔intérprete intacto. Opt.1/Opt.2 ✅ (pase previo); Opt.3 `Rc<str>` ❌. ✅ **Opt.4** fast-path entero en ops binarias (fib −5 %, bucle −6 %); ✅ **Opt.7** posición `(línea,col)` perezosa con `pos!()` (quita la lectura de `lines[ip]` por instrucción del camino caliente → **fib −7 %, loop −9 %, arrays −8 %**, consistente; señal destapada con mejor-de-15); Opt.5 (`new_locals`)/Opt.6 (safepoint GC)/Opt.8 (`children()` con buffer reusado, dentro del ruido incluso con `gcnested.ray`)/LTO ❌ descartados. ✅ **Opt.9** dedup de constantes (M29.3, por memoria) · ❌ **Opt.10** OpCode 24 B / `HeapValue` 16 B (medido sin efecto: no limitan el fetch) · ✅ **Opt.11** arranque 3.9→3.0 ms · ✅ **Opt.12** plegado de constantes (jul 2026, neutro; por calidad) · ✅ **Opt.13** umbral del GC amortizado por trabajo trazado (jul 2026: `iter` 1M **6.8 s → 0.4 s, 17×**) |
| **Backend nativo** (bootstrap sin Rust) | codegen a máquina/asm/C/Rust | **M18** | ✅ **COMPLETO** como transpilador a Rust (`ray build --native`, `src/transpile/`, fibras M:N por defecto; ver fila «raylang de producción» y CHANGELOG) — histórico: 💤 aparcado (decisión del usuario, 2026-06): no perseguir lo nativo/sin-toolchain por ahora; el esfuerzo va a la optimización de la VM. Opciones barajadas: asm (as+ld), máquina directa, C, transpilar a Rust→rustc. Se retoma más adelante |
| **Asperezas de M3** | Parser + checker | hecho | ✅ `[]` en campo de struct (M6.2) y coma final en arreglos (limpieza) resueltos |
| **Ergonomía del lenguaje I** (tuplas · `for`/iteradores · interpolación · casts · `const`) | Lexer + parser + checker + ambos motores + self-hosting | **M27** | 🚧 DESIGN §36. La deuda ergonómica que destaparon las librerías M15–M26. ✅ **M27.1** tuplas (`Type::Tuple`, `t.0`, `let (a,b)=…`; erasure a arreglos) · ✅ **M27.2** `for`/iteradores (rango `a..b`, arreglo, string→char, `Map`→tupla `(k,v)`; `StmtKind::For` ejecutado directamente en ambos motores); **M27.3** interpolación `"…{expr}…"` (desugar a `+ to_string`, puro léxico); **M27.4** casts `x as int`/`as float` (reusa `as`); **M27.5** `const` de nivel superior |
| **Ergonomía del lenguaje II** (operadores · `?`+From/Into · enteros con tamaño) | Sistema de tipos / traits + modelo numérico | **M28** | ✅ **COMPLETO** (DESIGN §36: 28.1 traits `Add`/`Sub`/`Mul`/`Div`/`Neg` en el prelude, el checker baja `a + b` a `a.add(b)`; 28.2 `?` convierte el error vía `impl From<E1> for E2` —método `convert` (renombrado de `desde` en la limpieza ES→EN; `from` es keyword)—; 28.3 `u8`/`u32`/`u64` con wrapping, casts `as` y literal polimórfico, oráculo `uint_literal_oraculo`). Esta fila decía 🚧 por desactualización, detectada en la auditoría de diferidos de jul 2026. **M28.1** sobrecarga de operadores vía traits (`Add`/`Ord`/`PartialEq`…; hoy *special-cased*; puede unificar `@derive(Eq)`); **M28.2** `?` con conversión de error (`From`/`Into` → enums de error propios en vez de `string`); **M28.3** enteros con tamaño/unsigned (`u8`/`u32`/`u64`; el más invasivo; mata el `& 0xFFFFFFFF` de la cripto; puede quedar acotado sin promoción implícita) |
| **Tooling** (regex · formateador · optimización VM) | Motor propio / cliente externo (reusa parser) / VM | **M29** | ✅ **COMPLETO** (regex Pike VM M81/M59.2 · `ray fmt` en `src/fmt.rs` · optimización de la VM continuada en PERFORMANCE.md) — DESIGN §36. **M29.1** regex (ausencia más llamativa de la stdlib; motor Thompson NFA, librería raylang o builtin-asistido); **M29.2** formateador `rayfmt` (pretty-printer canónico del AST, idempotente, sin config); **M29.3** retomar optimización VM (§27: dedup constantes, peephole, `HeapValue` 32→16 B) |
| **Cripto avanzada** (cifrado + firma asimétrica) | Librería raylang (cómputo) | **M30** | 🟡 **M30.1 y M30.2 COMPLETOS** (ChaCha20-Poly1305 y Ed25519 en `examples/web`); **M30.3 RS256/ES256 PENDIENTE** (solo EdDSA en `packages/net/jwt_eddsa.ray`) — DESIGN §36. Hoy hay hashing/HMAC pero **no cifrado**. **M30.1** simétrica ChaCha20-Poly1305/AES-GCM (vectores RFC 8439); **M30.2** asimétrica Ed25519 (RFC 8032; ejercita bignum/`u64`); **M30.3** JWT RS256/ES256 sobre lo anterior |
| **Cerrar gRPC** (transporte HTTP/2 vivo) | Librería raylang sobre TLS+ALPN | **M31** | ✅ **COMPLETO** (M133 dogfood contra grpc-go, DESIGN §130; HPACK-Huffman de decodificación incluido) — DESIGN §36. Los diferidos grandes de M26. **M31.1** HPACK-Huffman (tabla 257 del RFC 7541 Ap. B; vectores C.4/C.6); **M31.2** transporte vivo (preface + SETTINGS + streams sobre TLS con ALPN `h2` — requiere exponer ALPN en `tls_connect`); **M31.3** cliente gRPC e2e |
| **Clientes y formatos** (PostgreSQL · TOML/CSV · plantillas) | Librería raylang | **M32** | 🟡 **COMPLETO salvo YAML** (PostgreSQL M53 · TOML y CSV en `examples/stdlib` · templates M55; YAML sin demanda) — DESIGN §36. **M32.1** cliente PostgreSQL (protocolo wire + SCRAM-SHA-256, reusa M20); **M32.2** TOML/YAML/CSV; **M32.3** motor de plantillas HTML sobre M27 |
| **Webserver de producción** (límites/timeouts · query · TLS · keep-alive · cookies · estáticos) | Librería `packages/net/webserver.ray` (casi todo) + 2 toques de runtime aditivos (deadline de E/S en el scheduler, `try_join`) | **M56** | ✅ **COMPLETO** (DESIGN §60, detalle en §17 abajo): 56.1 frontera de seguridad (Limits: cabeceras/cuerpo/conexiones vía semáforo `Channel.bounded`) · 56.2 query string separada + percent-decoding (`std/url.percent_decode`) · 56.3 `serve_tls` · 56.4 timeouts de lectura (`net.set_read_timeout`, deadline en `io_parked`) · 56.5 `try_join` + panic del handler→500 sin fugas · 56.6 keep-alive HTTP/1.1 (el framework se sube gratis) · 56.7 `set_cookie: [string]`+`with_cookie` (decisión con el usuario) · 56.8 chunked entrante + `static_response` con saneo + HEAD sin cuerpo · 56.9 estáticos de producción (`static_mount(prefix, dir, req)`: prefijo de URL + 405 + **ETag/304** por tamaño+mtime —builtin `fs.mtime` nuevo—; `mime_of` pub con ~26 tipos). Diferidos menores en DESIGN §60 (de estáticos: `Range`/206, streaming por trozos, precomprimidos `.gz`) |
| **Framework web `packages/web`** (estilo Express, promoción de examples) | Librería raylang pura sobre `net/webserver` + `net/log` | **M93** | ✅ **COMPLETO** (DESIGN §85, rama `feature/packages-web`): promovido de `examples/web/framework.ray` y re-basado en el webserver de producción; API express-parity — `static_files` (M56.9, ETag/304), `not_found` custom, `PATCH`+`route` genérico, `header`/`html`/`redirect`, `log_requests` (JSON por petición), `listen_tls`/`listen_graceful`/`listen_limits`. Consumidores: `examples/web/framework/` (proyecto con ray.toml) + `tests/framework_cli.rs` sobre el paquete; guía en `docs/web-framework.md`. Diferido: middleware por-ruta/grupos, body parsers tipados, sesiones/CSRF |
| **Memoria** (fuga del almacén de tareas VM + trampa de paridad del pool nativo + coste 32 B/elem) | VM (`vm.rs`/`gc.rs`: free-list de tasks/channels) + runtime nativo (`transpile.rs`: pool) + banco | **M98** | 📌 **PLAN FIJADO** ([docs/investigacion-uso-de-memoria.md](docs/investigacion-uso-de-memoria.md) §8, investigación 20 jul 2026). Huella de arranque = la mejor de la mesa (nativo 1.5 MB, VM 6.8 vs node 49/php 26/python 15); **dos bugs de producción**: (1) la VM **fuga ~1 KB/request** (tasks/channels nunca liberan; `Done(v)` retenido → webserver 924 MB en 30 s) · (2) el nativo **crashea** con churn secuencial de tareas (trampa de paridad del round-robin M96e → hilo nuevo por spawn → EAGAIN). Fases: ✅ **98.1** join consume + free-list con generación + `SpawnDiscard` (VM; task_churn 123.8→6.9 MB, webserver 924 MB→31 MB plano; espec DESIGN §21.7) · ✅ **98.2** sondear shards antes de crear hilo (nativo; churn 20k de crash→2.1 MB) · ✅ **98.3** canales ídem (liberados al cerrar+drenar; stale ≡ cerrado+vacío, cero semántica nueva; chan_churn 45.4→7.0 MB) · ✅ **98.4** RSS en el banco (gate de memoria en regress.py: ru_maxrss vía os.wait4, umbral 15%, micros task_churn/chan_churn/arr_while commiteados; ruido medido ±0.0%) · ✅ **98.5** `Obj::IntArray` (storage strategy con degradación a genérico; arr_1M 69→22.1 MB −68%, iter −73%, CPU neutra-o-mejor en A/B de misma sesión; HeapValue-16B descartado sin re-medir). **ARCO M98 COMPLETO** |
| **Concurrencia del webserver NATIVO: un hilo de SO por conexión** | Runtime nativo (`transpile/`): llevarle el `poll.rs` de la VM (kqueue/epoll) o equivalente | **sin hito** | ✅ **RESUELTO — arco F: fibras M:N en el nativo POR DEFECTO** (`ray_runtime::fibers`, corosensei + reactor kqueue/epoll; ~21 KB por conexión, CHANGELOG) — histórico: 📌 medido, decisión de diseño ([docs/investigacion-p999-webserver-nativo.md](docs/investigacion-p999-webserver-nativo.md) §6.1-6.2, 27 jul 2026). El mismo fuente raylang corre sobre DOS modelos: la VM usa fibras M:N con readiness (`src/poll.rs`), el nativo **un hilo de SO bloqueante por conexión**. Barrido de concurrencia con generador remoto: raylang **166.7k→159.2k→154.3k→145.2k rps** de `-c 100` a `-c 1000` (**−13 %**, el único que DEGRADA; Go pasa de 119.6k a ~137k y se mantiene, hyper plano ≥197k). Sigue ganando a Go en throughput y p50 en TODAS las concurrencias, así que **el problema no es velocidad**. Lo que decide es la MEMORIA: a `-c 1000`, **1002 hilos y 268 MB** contra los **17 hilos y 49 MB** de Go (5.5×), creciendo lineal a ~265 KB/conexión (29 MB a `-c 100`). Eso es un **muro, no una pendiente**: 10 000 conexiones pedirían 10 000 hilos y ~2.6 GB solo en pilas, y el SO se niega antes — Go y Rust lo cruzan sin enterarse. Duele además en el activo que el proyecto presume (arco M98, huella de arranque la mejor de la mesa). Opciones por coherencia: (1) **llevar `src/poll.rs` al runtime nativo** — reusa código probado, cero deps nuevas; (2) event loop a mano con sockets no bloqueantes — (1) sin reusar lo que existe; (3) tokio — mete un segundo scheduler junto a `__RAY_POOL` y los actores de heap aislado (mismo argumento que descartó hyper). **Composición de la memoria MEDIDA (28 jul, §6.1b)**: la pila por hilo NO es (2 MiB/512 KiB/128 KiB dan los mismos 268 MB — se reserva virtual y solo cuentan páginas tocadas; hipótesis FALSADA, sin dejar código); **mimalloc explica ~128 KB de los 265** (una arena por hilo: sin él, 172 MB en vez de 268 a `-c 1000`), y los otros ~137 KB son estado raylang por conexión (heap por fibra + búferes). Matiz nuevo: **mimalloc es mejor en huella base y peor al escalar** (ahorra 20 MB a `-c 100`, cuesta 96 MB a `-c 1000`; cruce ~250 conexiones) → `--without mimalloc` es palanca real para el perfil servidor, el default sigue bien para el caso común. Refuerza el arco: pasar a fibras se lleva el hilo Y su arena, o sea los 265 KB completos. **No arrancado**: es un arco con impacto en el modelo de ejecución del backend nativo, no un fix; el caso medido ya está, falta la decisión |
| **Recuperación de errores fatales** (panic → valor, estilo `recover` de Go) | Builtin nuevo (`try_call`) + doc; la base ya existe (`try_join` M56.5, tres motores) | **M97** | ✅ **COMPLETO** (`try_call` / `OpCode::TryCall` en los tres motores; pendientes menores 97.3 `supervise` y 97.4 cleanup) — plan original (§49 abajo): 97.1 documentar `try_join` como el "recover" del proyecto (hoy 0 menciones en el MANUAL) + fijar semántica con la cancelación de hermanas · 97.2 `try_call` (misma fibra; intérprete trivial → oráculo completo; VM desenrolla marcos al marcador; nativo `catch_unwind`) · 97.3 supervisión de actores (librería pura sobre spawn+try_join) · 97.4 💤 limpieza en unwind (defer/with_file), solo si 97.2 lo destapa. Aditivo, no bloquea nada |
| **Ejecución de comandos del SO** (`run("git", ["status"])`) | Builtin + `std/process` + feature de Cargo; toca los TRES motores | **M100** | ✅ **EJECUTADA como M100** (v1 `run`/`cmd` + v2 streaming + v3 stdin escribible sobre hijo vivo; `std/process`) — histórico: 💤 aparcada con diseño hecho (§53 abajo, jul 2026). Decisión: **no antes de la 1.0**. No hay demanda —cero entradas previas en este archivo, ningún paquete bloqueado— y el FFI (M41) ya es válvula de escape para quien lo necesite hoy. M34 congeló la API con semver: meterla ahora sería congelar superficie sin uso real, y la API de procesos es de las que nadie acierta a la primera (Python tardó 15 años en `subprocess.run`; Node arrastra `spawn`/`exec`/`execFile`/`fork` + `Sync`). El diseño queda escrito para no rehacerlo. **Desacoplado y sí urgente**: la auditoría CLOEXEC (§53.4) |

---

## 1. Concurrencia — goroutines / async-await / suspend

**La de mayor sombra de diseño de todo el lote.** No toca M1 (el intérprete es
mono-hilo), pero **condiciona la arquitectura de la VM en M2.**

Son tres respuestas a la misma pregunta —"¿cómo se suspende y reanuda trabajo?"— y
representan filosofías que compiten:

- **Goroutines + channels (estilo Go)**: green threads con planificador M:N,
  estilo bloqueante, **sin "color" de funciones**. Necesita un *scheduler* y un
  stack por goroutine (coroutines *stackful*). Conceptualmente simple de usar.
- **async/await + futures (estilo Rust/JS)**: coroutines *stackless*
  (transformación a máquina de estados / CPS). Funciones "coloreadas"
  (`async fn`). Más maquinaria de tipos, gran lección de transformación de código.
- **suspend functions (estilo Kotlin)**: coroutines stackless con `suspend`; punto
  medio.

> **Restricción para no bloquear (clave para M2).** Si en M2 construimos la VM
> usando el stack nativo de Rust para los marcos del lenguaje, suspender se vuelve
> casi imposible. Si queremos concurrencia, la VM debe tener su **propio stack
> explícito** (los frames del lenguaje viven en estructuras nuestras, no en el
> stack de Rust). Esa es la decisión de arquitectura que esto impone *cuando
> diseñemos la VM*, no antes.

**Estado tras M2**: ✅ la restricción **se respetó**. La VM (`src/vm.rs`) ejecuta sobre
un stack de operandos y una **pila de marcos explícita** (`frames: Vec<CallFrame>`,
`stack`), en un bucle iterativo — no usa el stack de Rust para los marcos del lenguaje.
Eso es justo lo que permitió, en M12, **guardar una fibra a medias y reanudarla**.

**Estado tras M12**: ✅ **COMPLETO** (DESIGN §21). Se eligió **CSP / green threads
cooperativos M:1** (no async/await, no function coloring) — *stackful* en la práctica: una
fibra es el par `(frames, stack)` de la VM, que se guarda en el scheduler al ceder. Las
cinco sub-fases (slice CSP · backpressure · structured concurrency · `select` · cancelación
de hermanas) están en la fila de la tabla de arriba y en DESIGN §21.2–§21.6. Vive **solo en
la VM** (el intérprete da error limpio y sigue siendo el oráculo secuencial); el scheduler
es **determinista**, así que los programas concurrentes se prueban contra salida exacta.
**Diferidos** (puertas abiertas, no agujeros): M:N paralelo (GC thread-safe), cancelación
preemptiva, algebraic effects (§21.1, rama de producción).

## 2. Null safety

**Ya decidido, implícitamente, al elegir `Option<T>`.** raylang **no tiene
`null`**: la ausencia de valor se modela con `Option<T>` (M6), y el checker obliga
a manejar el caso `None` antes de usar el valor. Es el enfoque de Rust/Swift/Kotlin
moderno.

- Impacto en M1: ninguno (no hay `null` de todos modos).
- Solo lo registramos como **principio**: en raylang nunca habrá referencias nulas.

## 3. Introspección / reflection

Inspeccionar tipos y valores en tiempo de ejecución.

- **Impacto**: medio en el *modelo de valores* de la VM (los valores deben
  conservar metadata de tipo); bajo en el intérprete, donde los valores ya cargan
  su tipo de forma natural.
- **Restricción**: ninguna urgente. Solo evitar un value model en la VM que borre
  toda la información de tipos en runtime.
- **Cuándo**: tardío (post-M6, una vez existan structs/enums que valga la pena
  reflejar).

## 4. Structs vs interfaces / traits

¿Solo structs (datos), o también un mecanismo de abstracción/polimorfismo?

- **Impacto**: en el sistema de tipos (M5–M6). Define la historia de polimorfismo y
  de despacho de métodos. Interactúa con genéricos (los *límites* de un genérico,
  `T: Trait`) y con UFCS.
- **Recomendación**: **structs (datos) + traits estilo Rust** (comportamiento), no
  clases con herencia. Despacho estático por defecto; *trait objects* (despacho
  dinámico) como opción posterior. Encaja limpio con UFCS y genéricos.
- **Cuándo**: decidir al llegar a M5/M6. No afecta M1.
- **Es la primitiva de desacople.** Programar contra un trait (no contra un tipo
  concreto) es lo que permite *delegar/intercambiar implementaciones*. Las
  anotaciones (§9) no desacoplan por sí solas: a lo sumo generan el reenvío
  (`@delegate`/`by` estilo Kotlin) encima de un trait. La DI por reflexión
  (estilo Spring) queda **fuera del camino principal** (runtime + reflexión; el
  trait logra el mismo desacople sin magia y con seguridad de tipos).

## 5. Hot code reloading

Reemplazar código mientras el programa corre.

- **Impacto**: en la arquitectura de runtime — favorece que las llamadas a función
  se resuelvan vía una **tabla mutable** (no punteros fijos), para poder sustituir
  una función en caliente. Aislado y de bajo riesgo.
- **Restricción**: menor; basta tenerlo en mente al diseñar la tabla de funciones
  de la VM (M2).
- **Cuándo**: muy tardío / opcional. Es más tooling que lenguaje.

## 6. Visibilidad (encapsulamiento)

`pub` explícito vs. exportar por mayúscula inicial (estilo Go) vs. otro.

- **Impacto**: pertenece al **sistema de módulos**, que M1 no tiene (un solo
  archivo). Sin módulos, no hay nada que ocultar.
- **Recomendación**: `pub` explícito, en vez de acoplar la visibilidad a la
  capitalización del identificador (la convención de Go mezcla *naming* con
  semántica y es discutible). Pero es cuestión de gusto, a confirmar.
- **Cuándo**: cuando introduzcamos módulos (aún no planificado). No afecta M1.

## 7. Self-hosting (raylang escrito en raylang) — ✅ LOGRADO (M14)

El examen definitivo: que el compilador de raylang esté escrito en **raylang mismo**, y
corra sobre sí mismo (**meta-circularidad**). **Conseguido en M14** (DESIGN §23). Detalle
completo en el libro (parte M14) y en `selfhost/`.

**Qué se logró.** El pipeline entero —lexer, parser, checker, intérprete y loader— vive en
`selfhost/*.ray`, escrito en raylang, y produce **lo mismo que la implementación de Rust**
sobre el código real del proyecto (incluido el suyo propio). Verificado eslabón a eslabón
con Rust como **oráculo**: el lexer se lexea a sí mismo, el parser se parsea, el checker da
el mismo veredicto, y el intérprete ejecuta con el mismo `stdout`+exit. El cierre total es
**run-on-run**: `run.ray` corriendo `run.ray` corriendo un programa → el back-end también.

**Tres decisiones que lo hicieron viable** (no un bootstrap clásico):
1. **Intérprete, no VM** (el back-end auto-alojado es tree-walking; mismo orden M1→M2).
2. **El checker es un validador** (produce el veredicto, NO el lowering de M9).
3. **Resolución en runtime**, no lowering: el intérprete despacha por la etiqueta del valor
   → `dyn`/bounds/genéricos son **no-ops** (el *erasure* ocurre solo). El intérprete
   "cabalga sobre el host": `Value` es un enum de raylang, las celdas de closure son un
   struct, sin GC ni celdas propias.

**Oráculo** (estrategia de todo M14): la misma entrada por ambos pipelines (Rust vs raylang),
y se comparan — **texto canónico** (tokens, AST como S-expr, veredicto del checker) para el
front-end, y **conductual** (stdout + código de salida) para el back-end.

**Habilitadores que lo precedieron**: M13 (`Map`, `panic`/`assert`+test, recursión profunda
+ TCO) lo volvió práctico; M14.6 cerró la stdlib que el compilador usa (`Map`/string/`parse_*`/
`assert`/`sort`/I/O/`pop`/concat de arreglos); M14.7 añadió el loader y la consistencia de
`args()`.

**Diferidos (no necesarios para la meta-circularidad lograda):**
- **VM auto-alojada (M14.5)**: el compilador-a-bytecode + VM en raylang, con el intérprete
  auto-alojado como oráculo. Es el M2 de este módulo; opcional.
- **Loader auto-alojado**: `import M;` calificado, módulos por directorios y cápsulas
  (`mod.ray`), reexports. El loader actual solo cubre `from M import …` (lo que usa el
  compilador). No hace falta *position-shifting* (el checker no baja por posición).
- **Resto de I/O** en el self-hosting: stdin (`input`/`read_line`), `env`, handles de
  archivo —no los usa el compilador, y `args()`/`read_file` ya bastan—.
- **Claves de `Map` genéricas** (vía un trait `Hash` con diccionarios): hoy solo primitivos.
- **Operadores bitwise (`& | ^ ~ << >>`) + `bytes` en el toolchain auto-alojado**: el
  lexer/parser de `selfhost/` quedaron **congelados en M14.1**, antes de que M19.3a añadiera
  los operadores bit a bit al lexer de Rust (para WebSockets/cripto) y de que M16 añadiera el
  tipo `bytes`. Confirmado empíricamente por el modo **`audit`** de `tools/spanglish.py`
  (cruza el tokenizador Python contra el lexer REAL auto-alojado vía `selfhost/lex_dump.ray`):
  **15 de 34 `packages/*.ray` no lexean** con el lexer auto-alojado —`lex error … expected
  '&&'/'||' (did you forget a '&'/'|'?)`, `unexpected character '^'`—, justo los de red/cripto
  que usan bitops (hpack, scram, hashing, mongo, mysql, postgres, http2, …). **No bloquea la
  meta-circularidad** (el compilador de raylang no usa bitops), pero el lexer/parser
  auto-alojado va **por detrás** del de Rust en paridad de lenguaje. Cerrarlo = port mecánico
  de esos tokens + su precedencia (como M19.3a en Rust) al lexer/parser de `selfhost/`, y el
  tipo `bytes` en el pipeline auto-alojado. (Nota ya entrevista en la fila de M17.)

## 8. Tooling de editor (coloreado y validación)

Soporte de los archivos `.ray` en editores. Tiene dos mitades muy distintas:

- **Coloreado (syntax highlighting)** — ✅ **hecho** para VSCode en
  `editors/vscode/` (gramática TextMate). Es **por-editor**: cada editor tiene su
  formato (TextMate en VSCode; tree-sitter en Neovim/Zed/Helix). Es una reescritura
  en regex de las reglas léxicas de `DESIGN.md` §3, independiente del lexer en Rust.

- **Validación / lint en vivo (diagnostics)** — ✅ **hecho** (M10.2). Un **Language
  Server (LSP)** dentro del propio binario (`raylang --lsp`), que **reutiliza el checker**.
  Decisión clave: **cero dependencias de Cargo** → JSON-RPC + *framing* a mano (`mod json`
  en `src/lsp.rs`), no `tower-lsp`. Es un **cliente externo** como el REPL/runner: no toca
  el core. Funciona en todos los editores; VSCode trae un cliente propio (`editors/vscode/`,
  con npm del lado del editor), Sublime/Neovim/Helix lo usan declarándolo.
  - Capacidades (M10.2b–f): diagnósticos, **hover** e **ir-a-definición** (de variables,
    funciones y tipos), **find-references**, **rename**, **completion** (de archivo y por
    ámbito) y **signature help**. El checker pasó de *validador* a *consultable*
    (`semantic_index` recolecta un `SemanticIndex` antes de cualquier lowering).
  - **M45** ✅ **completion de miembros** (`recv.`, DESIGN §47) + **de imports** (`from M import …`
    símbolos `pub`; `import …` rutas de módulo con encapsulación, DESIGN §47.2). El de miembros: campos/métodos/builtins/UFCS del tipo del
    receptor; DESIGN §47). Repara la fuente con un centinela (`recv.__raycomplete__;`) y consulta
    `checker::member_completion`; incluye los **builtins de string/array/map** y el orden superior
    del prelude (`map`/`filter`/`fold`/`sort`). Diferido: docs `///` de métodos de impl del usuario,
    receptores que son expresiones (`f(x).`), UFCS del usuario sobre primitivos.
  - **Completion type-aware tras `|>`** (pipeline) — el `|>` no tiene tratamiento propio en la
    completion: sin un `.` delante, cae al camino **de archivo** (ofrece TODAS las funciones, no
    filtradas). Idea: en `x |> ` filtrar a las funciones libres cuyo **primer parámetro** acepte el
    tipo del operando izquierdo (`x`), igual que `member_completion_items` hace para el `.`. Reusa la
    inferencia del checker sobre el operando. Impacto **bajo** (cliente LSP, front-end puro; cero
    runtime). Ergonomía, no corrección.
  - ~~Diferido: hover/def de **métodos**~~ → ✅ **M10.2g/h** (DESIGN: hover de campos y métodos vía
    `field_name_pos` del parser + ir-a-definición cruzando archivos); esta fila quedó desactualizada.

## 9. Anotaciones (`@test`, `@derive`, …)

Metadatos adheridos a declaraciones (`@nombre` o `@nombre(args)` antes de una
función/tipo/campo). El eje que define la complejidad es **quién las consume**.

**Dirección decidida: empezar por anotaciones *integradas* (conjunto cerrado que
el compilador conoce).** Es la primera aproximación: barata, didáctica y de buen
rendimiento. Candidatas:

- `@test` — marca funciones de prueba; base de un framework de tests para `.ray`
  (el win que motiva arrancar por aquí).
- `@deprecated("...")` — el checker advierte al usarla.
- `@inline` — pista para la VM (M2+).
- `@builtin` / `@extern` — la implementación vive en el host (Rust). Permitiría
  **limpiar deuda**: `print` dejaría de ser un caso especial y sería
  `@builtin fn print(...)`.
- `@derive(Eq, Show)` — autogenera igualdad/impresión para `struct`/`enum`. Su caso
  de uso natural aparece **cuando existan structs/enums** (M3/M5), que es lo que las
  motiva de verdad.
- `@delegate` / keyword `by` — autogenera el **reenvío** de los métodos de un trait
  a un campo (`struct App impl Saludo by saludo`). Es *sugar* sobre traits (§4): la
  anotación genera el reenvío, pero el desacople lo da el trait, no la anotación.
  La inyección de dependencias por anotación (`@inject` + contenedor/reflexión)
  queda **fuera del camino principal**.

**Lo que NO hacemos por ahora:**

- **Anotaciones definidas por el usuario que "hacen algo"** = un **sistema de
  macros / metaprogramación** (transformar o generar código). Es de lo más difícil
  del diseño de lenguajes (higiene, fases, manipular el propio AST; conecta con
  reflection §3 y con self-hosting §7). Queda como **capstone de muy largo plazo**,
  opcional, con su propio hito.
- **Retención en runtime + reflexión** (estilo Java `@Retention(RUNTIME)`): atada al
  ítem de introspección §3.

**Estado (M10):** ✅ hecho para el conjunto cerrado. El parser consume `@nombre[(args)]`;
**`@test`** (con runner) y **`@derive(Eq, Show)`** (genera el `impl`, que M9 baja) están
implementados. `@delegate`/`by` y las anotaciones de usuario que "hacen algo" (macros) siguen
diferidos (capstone de muy largo plazo).

## 10. API de runtime / I/O (cómo raylang habla con el exterior)

Hoy raylang tiene un único cable hacia afuera: `print` (stdout) y el código de
salida que devuelve `main`. Para escribir apps de verdad (CLI, interactivas) hace
falta una **API de runtime**: funciones que expongan lo que el host (Rust) ya tiene.

**Decisión de diseño: los argumentos y la I/O NO van en la firma de `main`.**
`main` queda como `main() -> int` (punto de entrada + código de salida). El acceso
al exterior se hace por **funciones builtin/stdlib**, estilo Go (`os.Args`) y
Python (`sys.argv`) — no estilo C (`main(argc, argv)`). Razón: no especializa la
firma de `main`, y la capacidad queda disponible en *cualquier* función, no solo en
la entrada. Encaja con cómo ya funciona `print` (un builtin).

**Estado (M11):** ✅ implementado como builtins (la I/O falible devuelve `Option`/`Result`;
el runtime no sabe de ellos —los arma el prelude en raylang—). Superficie:

- `args() -> [string]` — argumentos de la línea de comandos. ✅
- `input()`/`read_int()` (stdin), `eprint(...)` (stderr), `env(nombre)`. ✅
- I/O de archivos: `read_file`/`write_file`/`append_file`/`exists`/`remove_file`/`list_dir`
  + handles con buffering (`open`/`read_line`/`write`/`close`, M11.8). ✅

**Matiz de orden** (dos capacidades distintas):

- **Interactivo (stdin)**: un builtin de lectura solo necesita strings/enteros, que
  ya existen → **podría llegar relativamente pronto**.
- **Por argumentos (argv)**: `args()` devuelve `[string]`, así que necesita
  **arreglos (M3)** + indexar + `len`. Es de la época de la stdlib (**M7**).

**Impacto en el diseño actual:** ninguno; es puramente aditivo (más builtins). Solo
fija la decisión de mantener `main` sin parámetros.

## 11. Optimización de la VM

**Línea base (M2):** la VM corre ~3x más rápido que el intérprete en `fib(32)`
(`benchmarks/bench.sh`), con mucha menos varianza. El ~3x es el techo de la
arquitectura *actual*, no de la idea: ambos motores comparten el mismo `Value` (que
se clona) y la misma `apply_binary`. Estas optimizaciones, de mayor a menor impacto
esperado, llevarían la VM bastante más allá. Medir cada cambio con el benchmark.

- **Evitar clones de `Value`** (victoria fácil). Hoy `GetLocal` y `Constant` hacen
  `.clone()`. Para `int/float/bool` (que son `Copy`) el clon es barato, pero para
  `string` copia el `String` entero. Pasar a un `Value` con strings compartidos
  (`Rc<str>`) abarata el clon a incrementar un contador.
- **Locales en la pila de operandos** (estilo clox). Hoy las locales viven en un
  `Vec` aparte por marco. Ponerlas en la propia pila de operandos (con un *base
  pointer* por marco) evita una indirección y un arreglo extra por llamada.
- **Despacho más rápido.** El bucle hace `match` sobre `OpCode` clonado por
  instrucción. Opciones: no clonar la instrucción (resolver el préstamo de otra
  forma), *direct threading* / *computed goto* (no disponible en Rust estable de
  forma directa; se aproxima con un `match` bien ordenado o tablas de saltos).
- **Bytecode empaquetado en bytes.** Pasar de `Vec<OpCode>` (un enum por
  instrucción) a bytes mejora la densidad de caché —el sentido original de
  "bytecode". Cuesta legibilidad; es una optimización tardía.
- **Constantes deduplicadas.** `add_constant` hoy siempre agrega; deduplicar
  reduce la tabla y mejora la localidad.
- **Peephole / plegado de constantes** en el compilador (`1 + 2` → `3`), e
  *inline caching* para llamadas. Más avanzado.

**Impacto en el diseño:** ninguno en el lenguaje; es trabajo interno de la VM. No
bloquea nada y se hace de forma incremental, midiendo con `benchmarks/`.

**Progreso (medido en `fib(32)`, release, hyperfine):**
- **Baseline**: VM 735 ms (intérprete 1.76 s; 2.40× más rápida).
- **Opt.1 — no clonar la instrucción por iteración** ✅: el bucle copia el `&CompiledProgram` a un
  local (`let program = self.program`) y toma la instrucción **prestada** (`&program…code[ip]`) en vez
  de clonarla; el préstamo es del programa (inmutable, vive como la VM), no de `self`, así que el cuerpo
  sigue pudiendo mutar `self`. → **685 ms** (~7%; 2.59×).
- **Opt.2 — pool de locales por llamada** ✅: cada llamada necesitaba un `Vec<Local>` nuevo (millones en
  recursión). Ahora un **pool/free-list** (`locals_pool`) recicla los `Vec` de los marcos que retornan
  (Return, fin de chunk, llamada en cola): `new_locals` saca del pool y reconstruye; `recycle_locals`
  devuelve (acotado a 256). **No es raíz del GC** (contenido basura entre reciclar y reusar; se `clear()`+
  reconstruye, nunca se lee lo viejo → seguro). → **552 ms** (~19%; **3.22×**, 25% acumulado vs baseline).
- **Opt.3 — `Rc<str>` para strings** ❌ **evaluado y DESCARTADO** (medido): se cambió `HeapValue::Str`
  de `String` a `Rc<str>` para abaratar el clon (bump de contador). Resultado en `benchmarks/strings.ray`
  (string-heavy): **79 → 77 ms** (~2.6%, dentro del ruido) — porque los builtins que producen strings
  (`to_upper`/`split`/…) devuelven `String` y el `.into()` a `Rc<str>` **copia** los bytes, anulando el
  clon más barato. Peor aún: en `fib` (que NO toca strings) **552 → 609 ms (−10%)**: cambiar el layout de
  `HeapValue` desplazó el codegen de LLVM del gigantesco `run()` y empeoró el bucle aritmético. Net
  negativo → **revertido**. Lección: `Rc<str>` solo gana en código *clone-heavy* (leer el mismo string
  muchas veces sin construir, p. ej. `self.src` del lexer auto-alojado); no compensa el coste de
  construcción ni el riesgo de codegen. Reconsiderar solo con un perfil que muestre el clon de strings
  dominando (string interning sería una alternativa con menos churn de construcción).
- **Opt.4 — fast-path entero en ops binarias** ✅ (jun 2026, `measure.py` mejor-de-5): en el brazo de
  operaciones binarias del lazo, si ambos operandos son `Int` (caso dominante en bucles/recursión) se
  resuelve la operación **en el sitio**, evitando el doble match (`bin @ (...)` + el rematcheo de opcode y
  ~30 tipos dentro de `apply_binary`) y la llamada a `apply_binary`. Semántica idéntica → oráculo intacto.
  **fib(35) −5 %, bucle 10M −6 %** (`arrays` sin cambio, no es aritmético).
- **Opt.5 — `new_locals` sin branch para funciones sin capturas** ❌ **descartado** (medido dentro del
  ruido): las funciones calientes (fib) tienen pocos locales, el branch estaba bien predicho.
- **Opt.6 — safepoint del GC amortizado** ❌ **descartado**: techo ~2-3 % pero rompe el modo estrés del GC
  (colectar en cada punto seguro caza raíces faltantes); capturarlo bien exige mover el safepoint a los
  sitios de asignación + back-edges → riesgo sobre el test sagrado del GC, no compensa por ~2-3 %.
- **Opt.7 — posición `(línea,col)` perezosa** ✅ (jun 2026, `measure.py` mejor-de-**15**): el lazo de
  despacho leía `chunk.lines[ip]` por instrucción, pero el camino caliente (locales/constantes/aritmética/
  saltos) no la usa —solo error/cesión—. Ahora un macro `pos!()` la lee bajo demanda → una lectura menos
  por iteración. **fib −7 %, loop −9 %, arrays −8 %** (consistente: toda instrucción pasa por el lazo).
  **Lección de medición**: el efecto (~8 %) quedaba enmascarado con mejor-de-5 (la baseline saltaba ±4 %);
  mejor-de-15 lo destapó. Oráculo + tests de posición de error intactos (la posición se calcula igual).
- **Opt.8 — `children()` del GC con buffer reusado** ❌ **descartado** (dentro del ruido, incluso con el
  benchmark nuevo `gcnested.ray`): el `trace` corre infrecuente (umbral ×2) y un `Vec` pequeño no es el
  cuello; para arreglos de `int` los hijos son primitivos → ya devolvía un `Vec` vacío (que no asigna).
- **LTO + `codegen-units=1`** ❌ **descartado** (medido: igual o peor que el perfil por defecto).
- **M29.3 (jul 2026, `measure.py` mejor-de-15).** Se retomó el transversal con la baseline fib(35) 2.18 s /
  loop 1.04 s / arrays 0.196 s / gcnested 0.312 s.
  - **Opt.9 — dedup de constantes** ✅ **conservado por MEMORIA, no velocidad**: `add_constant` reutiliza el
    índice de una constante idéntica ya presente (búsqueda lineal, solo en compilación). Los literales se
    repiten muchísimo (`0`/`1`/`2`, nombres de campo, strings) → el pool encoge. **Velocidad neutra** (dentro
    del ruido: es una lectura por índice en runtime, da igual cuántas constantes haya), pero es la optimización
    estándar de todo VM de bytecode y **no tiene contrapartida** (solo elimina duplicados) → se mantiene como
    mejora de calidad/memoria. Test `add_constant_deduplica`.
  - **Opt.10 — `OpCode` 32→24 B (boxear `GetField`/`SetField`)** ❌ **medido y DESCARTADO**: eran las únicas
    variantes con `String` inline; boxearlas a `Box<str>` baja `OpCode` a 24 B (tope `(usize,usize)`=16 B) →
    stream de código 25 % más denso. **Sin efecto** (fib incluso +2 %, resto plano): estos benchmarks NO están
    limitados por el *fetch*/caché (los chunks caben de sobra en L1), sino por el trabajo real (llamadas,
    aritmética, GC). Confirma que reducir `HeapValue` 32→16 (boxear `Str`/`Bytes`, alta cirugía ~119 sitios)
    tampoco pagaría en estos casos → **no se intentó**. Revertido.
  - Conclusión: **los levers de tamaño (OpCode/HeapValue) no mueven estos benchmarks**; las ganancias fáciles
    (Opt.1/2/4/7) ya están exprimidas. El salto restante sería algorítmico (locales en la pila estilo clox,
    reducir el coste de llamada/GC), refactor grande de ROI decreciente. **M29.3 cerrado** con el dedup + este
    registro. La VM sigue a ~3.2× del intérprete.
- **Opt.11 — ARRANQUE (jul 2026)**: benchmark del usuario (hyperfine hello-world vs 7 lenguajes de
  scripting) situó a `ray run` en 3.9 ms (3.º tras lua 1.6/perl 2.7, por delante de bun/python/node).
  Desglose medido: piso del binario 1.9 ms + pipeline 2.3 ms, TODO el pipeline dentro de `check()`.
  **Bug real encontrado**: los accessors de `src/prelude.rs` (`enums()`/`structs()`/`functions()`/
  `traits()`/`impls()`) re-lexeaban y re-parseaban el prelude ENTERO cada uno → **5 parses completos
  por check** (en cada arranque del CLI y en cada tecleo del LSP). Fix: un solo parse cacheado en
  `OnceLock` + accessors que clonan (−0.85 ms). Más `strip = "symbols"` en el perfil release (6.5→5.8
  MB). **Resultado: 3.9 → 3.0 ms** (−23 %; pipeline 2.3→1.2 ms). El LSP gana lo mismo por tecleo.
  Reparto restante del pipeline: prepare ~540 µs (clonado del prelude + mangling de impls) +
  check_program ~365 µs + bajadas/compile ~230 µs — reducirlo más exigiría un prelude pre-chequeado
  compartido (arquitectural, ROI decreciente). El piso (1.8 ms vs 0.9 de `/usr/bin/true`) es dyld/init
  de un binario de 5.8 MB (lua es ~300 KB); achicarlo = quitar rusqlite bundled, no vale la pena.
- **REGRESIÓN detectada (revisión jul 2026, `measure.py` mejor-de-15): arrays +38 % / gcnested +39 %**
  (fib/loop intactos). **Bisecada a M48.4** (builtins de contenedor → métodos de trait): `a.push(i)`/`a.len()`
  ya no bajan al opcode directo (`Push`/`Len`) sino al método del trait (`impl<T> Push<T> for [T]`), cuyo
  cuerpo es un *forwarder* de una línea a `__push`/`__len` → cada push/len paga **una llamada VM completa
  (marco + call + return) para ejecutar UN opcode**. M38 exonerado (medido ≈ baseline en `233532f`).
  - ✅ **M52 — inlining de forwarders triviales, COMPLETO** (jul 2026): pase `inline_forwarders` en el
    checker (paso 8 de `check`, tras todo el lowering → beneficia a AMBOS motores, oráculo intacto): si el
    destino de una llamada es un método **manglado** (`Tipo#metodo`; un local no puede llamarse así) cuyo
    cuerpo es **exactamente una llamada a builtin pasando sus params en orden** (`fn push(self, x) {
    __push(self, x) }`), el sitio se reescribe a la llamada al builtin (`__push(a, i)`) → la VM emite el
    opcode directo y el intérprete se ahorra el marco. El forwarder NO se elimina (sigue referenciable como
    valor: vtables de `dyn`, diccionarios). **Guarda de sonoridad**: el compilador resuelve variable-local
    antes que builtin → si el programa liga una variable con el nombre de un builtin objetivo (`let __push
    = …`, legal), ese builtin se excluye del inlining (aproximación programa-completo, coste cero en la
    práctica). **Medido (`measure.py` mejor-de-15): arrays 0.250 → 0.184 s, gcnested 0.403 → 0.291 s —
    regresión de M48.4 recuperada al completo** (≈ baseline pre-M48.4; fib/loop sin cambio). Baseline
    actualizada. Los traits siguen siendo la superficie del lenguaje; solo desaparece del código generado.
- **Opt.12 — plegado de constantes** ✅ (jul 2026) **conservado por CALIDAD, no velocidad** (precedente
  Opt.9): `const_fold` en `emit_expr` (compilador, solo VM) evalúa en compilación las (sub)expresiones de
  literales int/float/bool con operaciones TOTALES (`1 + 2 * 3` → una constante). Lo que puede trapear
  NO se pliega (división/módulo por 0, overflow del int checked → quedan para runtime con su posición) →
  semántica idéntica, oráculo intacto (test `plegado_de_constantes`). Medido: neutro (los benchmarks no
  tienen constantes plegables en caliente); chunks más cortos sin contrapartida.
- **Opt.13 — umbral del GC amortizado por TRABAJO trazado** ✅ (jul 2026, la ganancia GRANDE del arco):
  cierra la idea aparte de §22 (el `next()` lazy a ~6 µs/elemento) con un diagnóstico distinto al anotado.
  **No era el closure ni el Option en heap** (~0.31 µs/paso, medido con arreglo de 1k): era el **pacing del
  GC** — el umbral por conteo (`live*2`, mínimo 64) con POCOS objetos vivos pero un contenedor GRANDE
  dispara el GC cada ~50 asignaciones y cada recolección re-escanea el contenedor entero (`children()` de
  un `[int]` de 1M recorre 1M elementos aunque no haya handles). `for x in xs.iter()` sobre 1M: **18.500
  GCs × 1M elementos ≈ 6.8 s**. Fix en `gc.rs`: `trace()` contabiliza el trabajo (elementos escaneados,
  `trace_cost`) y `sweep()` fija `next_gc = max(live*2, live + trabajo/4, 64)` → tras un GC que costó W se
  permiten ≥ W/4 asignaciones → coste amortizado O(1)/asignación. **Medido: `iter.ray` 6.77 → 0.40 s
  (17×)**; banco general neutro (±1.5 %); pausas gcpause idénticas (8.2→8.5 ms max, media 1.1: con heap
  vivo grande `live*2` sigue mandando); gcpause_concurrent 0 GCs igual. Contrapartida consciente: más
  basura transitoria entre GCs (espacio por tiempo; hasta W/4 objetos ≈ decenas de MB con un arreglo de
  1M); el tope `max_live` (M42.2) y el modo estrés siguen intactos. Benchmark nuevo `benchmarks/iter.ray`.

## 12. Asperezas de M3

Dos límites pequeños del front-end que afloraron al escribir ejemplos con arreglos
y structs (`examples/data/pila.ray`, `examples/data/inventario.ray`). No son bugs —el
lenguaje es consistente— sino refinamientos de ergonomía.

- **Coma final en literales de arreglo.** ✅ **Resuelto** (fase de limpieza post-M8).
  `[1, 2, 3,]` ya se acepta, como la coma final en los campos de un `struct`
  (`array_literal` corta el bucle si tras una coma viene `]`).

- **Inferencia del `[]` vacío en posición de campo.** ✅ **Resuelto en M6.2.** El
  **chequeo bidireccional** (`check_expr_expected`) propaga el tipo esperado del campo
  hacia la expresión, así que `Pila { datos: [], tope: 0 }` ya tipa sin un `let`
  intermedio. Era, como se anticipó aquí, un primer caso del trabajo de inferencia que
  M6.2/M8 generalizaron.

**Impacto**: bajo y aditivo; ningún cambio de semántica del lenguaje, solo acepta
más programas que hoy se rechazan. No bloquea nada.

---

## 13. Ecosistema de paquetes (registro central + política de tiers)

Cómo se distribuyen las **librerías** de raylang y cómo se decide dónde vive cada una. El gestor de
paquetes (M39c) ya resuelve dependencias por **git** y por **ruta**; faltan dos piezas, diseñadas en
**DESIGN §53 (política de tiers)** y **§54 (registro central, M51)**.

### 13.1 Política de tiers (gobernanza) — ya explícita

Toda capacidad fuera del núcleo vive en uno de tres tiers, decididos por **universalidad · peso e
independencia · estabilidad de API · superficie de seguridad**:

- **`std/` embebida** — universal, ligera, estable; en el binario base (`import std/math;`). API atada al
  versionado del lenguaje.
- **paquetes `packages/*`** — nicho, pesado o dependiente de sockets/TLS; vía `ray.toml`. API con su propio
  semver. Hoy: `packages/net`.
- **`examples/`** — demos y material pedagógico; no importables como librería.

**Pipeline de promoción**: `examples/` (prototipo) → si madura → `std/` (universal) o `packages/*` (nicho).
Regla de seguridad ya vigente: cripto que toca secretos reales → paquete respaldado por `ring` (`net/crypto`),
no la impl pura embebida (que se queda como demo del lenguaje).

### 13.2 Registro central (M51) — la brecha nº1 del ecosistema

Hoy "instalar" = escribir la URL git exacta. Falta **instalar por nombre** (`ray add foo`) contra un
**índice** y **publicar** (`ray publish`). Es la brecha que `PRODUCTION.md` (Parte I §2) marca como
"flexible en el lenguaje, ❌ en el ecosistema".

**Decisión central: índice respaldado por git, sin servidor propio** (coherente con "cero deps de Cargo /
*shell out* a git / tests offline"). El índice es un **repo git** que mapea `nombre → (git URL, versiones,
hash)`; todo lo demás (descarga, cápsula, lock, transitivas, MVS) es la **maquinaria existente de M39c**.
Descartado el índice hospedado (contradice el "sin servidor"; su valor —búsqueda, cuentas, firmas— es
ortogonal y se añade después sobre el mismo índice git).

- **`ray.toml` por nombre**: `foo = "1.2.0"` (sin prefijo `git+`/`path:`) → resuelve por el índice.
- **Subcomandos**: `ray add`, `ray publish` (valida+hashea+añade entrada inmutable), `ray update`, `ray yank`.
- **Prereq**: rangos semver de verdad (diferido de M39c; el índice mapea un nombre a muchas versiones).
- **Fases**: 51a leer índice + `ray add` + rangos · 51b `ray publish` · 51c índice remoto + `update`/`yank`
  · **51d endurecimiento** ✅ (revisión jul 2026, DESIGN §54.5): nombres de paquete validados (un nombre
  `../../x` de una transitiva no confiable escapaba de la caché), el **hash del índice se verifica** al
  descargar (antes era decorativo; cierra el TOFU del lock → el índice es raíz de confianza), `ray publish`
  valida+hashea el **tag** publicado (no el working tree), e índice remoto pinneado que se re-clona si su
  spec cambia (antes quedaba obsoleto en silencio)
  · **51e cierre de límites** ✅ (DESIGN §54.5): `ray publish` corre el **check semántico completo** del
  clon del tag (resuelve sus deps; `check_all_modulo`, sin exigir `main`); **pre-releases** de verdad
  (`1.0.0-rc1`: orden semver §11 + regla de cargo — solo casan si el requisito las menciona; `latest`/`*`
  eligen finales); y **aviso de dependency confusion** cuando una transitiva declara su propio
  `[registry] index`
  · **51f ergonomía** ✅ (DESIGN §54.5): **`ray remove`** (inversa de add: manifiesto + lock re-resuelto +
  caché borrada solo si nadie más la usa) y **`ray search [patrón]`** (lista el índice con la versión
  instalable más alta); limpieza: el semver se extrae de `index.rs` a **`src/semver.rs`** (lo consumen
  índice, resolutor y CLI). **M51 COMPLETO, revisión de diseño cerrada** (queda diferido: multi-índice,
  firmas de publicación — §54.7).

**Impacto**: **medio-alto en adopción, cero en runtime y en el lenguaje** — es CLI + resolución en el
front-end; los motores nunca ven un paquete. Es aditivo (git/`path:` siguen). Diferido: UI/búsqueda web,
firmas de publicación (sobre el hash existente), mirrors/proxy, namespaces con dueño.

---

## 14. Clientes de bases de datos (MySQL · PostgreSQL · SQLite) — M53 ✅ COMPLETO (DESIGN §55)

Análisis de factibilidad (jul 2026). Punto de partida: `packages/net` ya tiene **PostgreSQL** (SCRAM +
protocolo simple, `pg_query`) y redis; el patrón de verificación (servidor de juguete en Rust + oráculo
ambos motores, `tests/postgres_cli.rs`) está probado; `std/` trae TCP/TLS + SHA1/SHA256/HMAC.

- **Factibilidad**: Postgres = **evolución** de lo existente. MySQL = **factible en raylang puro**
  (handshake v10; `mysql_native_password` = SHA1 ✓, caching_sha2 fast-path = SHA256 ✓, full-path sobre
  `tls_connect` ✓; `COM_QUERY` texto). SQLite = **factible SOLO vía FFI** (no es red: librería C
  embebida; `extern "sqlite3"` resuelve `libsqlite3` del sistema) con UN bloqueador: los *out-params*
  de doble puntero (`sqlite3_open(path, sqlite3**)`) que el FFI de M41 no marshalea → extensión
  acotada `out ptr` (M41.5, la ruta recomendada) o el hack `malloc(8)`+`memcpy`+puntero-como-`u64`
  (spike, no diseño). Reimplementar el formato de archivo en raylang puro: descartado (solo-lectura y
  enorme).
- **Ubicación**: nuevo paquete **`packages/db`** (SQLite no encaja en `net`; API uniforme para los
  tres: `connect`/`query(conn, sql, params) -> Result<[[string]]>`/`exec`/`close`, tipado-a-texto v1).
  `db` → path-dep a `net` (scram); `net/postgres` se conserva (compat).
- **Fases**: **M53.1** MySQL ✅ **COMPLETO** (DESIGN §55.1: `db/mysql.ray` — handshake v10 +
  mysql_native_password completa + caching_sha2 fast-path + AuthSwitchRequest + COM_QUERY texto;
  `connect/query/exec/disconnect`; toy server con auth precomputada + oráculo ambos motores en
  `tests/mysql_cli.rs`) · **M53.2** Postgres v2 ✅ **COMPLETO**
  (DESIGN §55.2: `db/postgres.ray` — conexión persistente + SCRAM + protocolo extendido Parse/Bind/
  Describe/Execute/Sync → parámetros `$1`/`$2` en texto/anti-inyección + todas las filas + transacciones
  vía SQL; reusa `net/scram` como cápsula hermana; toy server con eco de params + oráculo ambos motores en
  `tests/postgres_v2_cli.rs`) · **M53.3** ✅ **COMPLETO — REFORMULADO** (jul 2026, giro a foco
  producción): en vez de extender el FFI con out-params, **builtins `__sqlite_open/exec/query` sobre
  `rusqlite` (bundled)** — patrón `ring`/M43: el binding maduro resuelve dobles punteros, lifetimes de
  statements y destructores de bind; SQLite compilado dentro del binario (cero deps del sistema, sin
  test condicionado); la conexión vive en el registro común de handles (`close(h)` la cierra); stubs
  wasm (DESIGN §55.3) · **M53.4** ✅ **COMPLETO** (`db/sqlite.ray`: `connect(path)`/`query`/`exec` con
  `?N` posicionales/`disconnect`, celdas texto NULL→""; test determinista `:memory:` ambos motores en
  `tests/sqlite_cli.rs`; demo `examples/db/sqlite_demo.ray`) · **M53.5** opcional: libro + ejemplo CRUD
  integrador. **M53 COMPLETO** (los tres clientes).
- **Impacto**: 53.1/53.2 cero compilador (librería pura). 53.3 reformulado: 3 opcodes + impls por motor
  (mecánico, patrón M11.4); cero cambios de checker/superficie. Todo aditivo.
- **Diferido — FFI out-params (ex-M53.3, cierra el diferido de M41)**: la extensión que vuelve al FFI
  útil para APIs C con dobles punteros (`f(&handle)`); superficie por decidir (retorno extra en tupla
  vs. slot explícito `out ptr`). Sin fecha: hacerla cuando aparezca la **segunda** librería C que la
  necesite, con un caso de uso real guiando el diseño (SQLite ya no la necesita).
- **Diferido — FFI v2 con `libffi`** (análisis jul 2026, tras la revisión del FFI): el crate `libffi`
  construye el *call frame* en runtime para CUALQUIER firma → mataría el catálogo combinatorio de
  moldes (aridad libre, structs por valor) y su API de **closures** permitiría pasar closures de
  raylang como callbacks a C (qsort, event loops) — la carencia grande real. Costo: `libffi-sys`
  compila la libffi de C con autotools (build más frágil que rusqlite, molesto en MSVC). Mismo
  gatillo que los out-params: la segunda librería C real. Endurecimiento ya hecho (jul 2026): carga
  migrada a `libloading` (arregla Windows: dlopen no existía en MSVC → el binario no linkeaba) +
  catálogo de aridad 3 completado (faltaban 5 de 8 combinaciones). Pendiente conocido: las
  **variádicas** (printf) transmutan "bien" pero son UB en arm64 (la ABI difiere) — sin detección
  posible desde la firma; documentado como fuera de contrato.
- **Revisión FFI bajo fibras (30 jul 2026)** — con las fibras por default en el binario nativo
  (fijadas a su worker, sin work-stealing), una extern C bloqueante vara al worker entero. Hallazgos
  y estado:
  - ✅ **`extern "lib" blocking { … }`** (DESIGN §90): descarga al pool bloqueante de
    `ray_runtime::fibers::run_blocking` + fibra aparcada; inerte donde no hay scheduler que proteger.
  - **Pendiente — descarga en la VM**: la VM también es M:N y sufre el mismo varamiento; aparcar la
    fibra de la VM durante la llamada exige integrar la finalización con `poll.rs` (una tubería de
    completado o similar). Hacerlo cuando haya un caso real de FFI bloqueante intensivo sobre la VM.
  - ✅ **Paridad de aridad VM↔nativo** (30 jul 2026): catálogo de la VM generado por macro
    cartesiana hasta `ffi::MAX_ARITY` (= 6, cubre `mmap`/`sendto`/`recvfrom`; 127 firmas) +
    diagnóstico del checker por encima del límite — un extern fuera de rango ya no compila en
    ningún motor (antes: nativo OK, VM reventaba en runtime). DESIGN §90.
  - ✅ **Pila de fibra y código C** (30 jul 2026): con externs declaradas, el main emitido fija
    `set_default_fiber_stack_kib(1024)` (1 MiB, reserva virtual) antes de la primera fibra;
    precedencia `RAY_FIBER_STACK_KIB` > default programático > 128 KiB. Documentado en la sección
    FFI de REFERENCE/MANUAL. DESIGN §90.
  - ✅ **`std/ffi.errno()`** (30 jul 2026): builtin `__ffi_errno` + módulo `std/ffi`; mismo lector
    por plataforma en los tres motores, y `run_blocking` repone en el worker el errno del hilo del
    pool (la regla "leer inmediatamente" vale igual con `blocking`). DESIGN §90.
  - Nota positiva documentada: la **fijación** hace seguras las C-libs con afinidad de hilo usadas
    desde una sola fibra.

---

## 14b. SSR: std/template optimizado + templates compilados — M55

- **Fase 1 ✅ COMPLETA (jul 2026)** — `std/template` optimizado para SSR (motivado por: es la pieza de
  server-side rendering junto a `net/webserver`). Medido con una página de 21 KB / 500 filas:
  **4.6 → 1.3 ms por render (3.5×)**. Cambios: (1) **API de dos niveles** `compile(tpl) -> Result<
  Template, string>` + `render(t, ctx) -> string` (SSR: compilar al arrancar, renderizar por request;
  `render_template` queda como azúcar); (2) el tokenizador extrae tramos con `substring` por índices
  (antes carácter a carácter con `+`, O(n²)); (3) render/`render_val` emiten PARTES en `[string]`
  compartido + `join` final; (4) `escape_html` sobre los builtins NATIVOS (`contains`×5 como fast
  path del texto limpio + `replace`×5) — lección medida: **indexar `s[i]` en bucle es O(len) por
  acceso** (la VM colecta los chars en cada Index) → un escaneo así es cuadrático; o se toma
  `s.chars()` una vez o se delega en builtins; (5) el binding del `{% for %}` se crea una vez y se
  MUTA por iteración (antes copiaba el contexto entero por vuelta); (6) **`{% elif %}`** (desazucara
  a if anidado en la rama else; `SeqResult.stop_tag` conserva la condición). Golden extendido
  (`tests/template_cli.rs`, ambos motores).
- **Fase 2 ✅ COMPLETA — M55 TEMPLATES COMPILADOS** (DESIGN §59): `ray templ` compila `.ray.html`
  (firma inline `{% params nombre: tipo, … %}`) a `pub fn render_<stem>(…) -> string` en un módulo
  generado al lado (commiteable). Expresiones raylang verbatim en `{{ }}`/`{% if %}`/`{% for %}`;
  typo en una variable = error de compilación (probado); **0.6 ms por render** (2× sobre el motor
  runtime optimizado, 7.7× sobre el original). Diferido: include/layouts, regeneración en `ray
  build`, `{% let %}`.
- Diferido de fase 1: `{% include %}`/parciales (pide diseño de resolución: mapa de parciales en
  compile vs. filesystem), filtros. ~~`s[i]` O(1) en la VM~~ → ✅ **M90.6** (en AMBOS motores, sin
  cachear ni tocar la representación —la Opt.3 `Rc<str>` ya se midió y revirtió—: se elimina el
  `Vec<char>` completo que se asignaba POR ACCESO; ASCII indexa el byte en O(1) —también `len`—,
  no-ASCII escanea hasta `i` sin asignar; bucle `s[i]` sobre 64k chars: 37,9 s → 1,16 s, ~33×).

## 15. Cliente MongoDB — M54 ✅ COMPLETO (DESIGN §56)

Análisis de factibilidad (jul 2026): **raylang puro, tier 2** (`packages/db/mongo.ray`), cero cambios
de compilador salvo el habilitador de bits de float (M54.1a, ya hecho). Punto fuerte de partida: la
autenticación de MongoDB moderno es **SCRAM-SHA-256 vía SASL** (`saslStart`/`saslContinue`) — el mismo
mecanismo que ya usa `db/postgres` → `net/scram` se reusa tal cual. El wire (**OP_MSG**: cabecera 16
bytes LE + flags + un documento BSON) es más simple que el de MySQL.

- **Superficie elegida**: `enum Bson` recursivo (no JSON strings: no hay parser JSON en el ecosistema
  y JSON pierde tipos — int64/double/ObjectId/binario). Un puente JSON queda como fase posterior si el
  ecosistema lo pide.
- **Cuidados fijados**: `_id` lo asigna el **servidor** (generar ObjectId en cliente exige
  aleatoriedad+tiempo → rompería el determinismo de los tests); `find` v1 usa `firstBatch` (cursores
  `getMore` diferidos); sin compresión (`OP_COMPRESSED` diferido); comando `hello` moderno.
- **Fases**: **M54.1** ✅ **COMPLETO** (DESIGN §56.1: (a) builtins `__float_bits`/`__float_from_bits`
  + `float_bits`/`float_from_bits` en std/math — habilitador del double IEEE 754, sirve también a
  protobuf; (b) `packages/db/bson.ray`: `enum Bson` (Double/Str/Doc/Arr/Bin/ObjectId/Bool/Null/Int) +
  `encode`/`decode` con errores como valores + `dump`; oráculo `tests/bson_cli.rs` contra los vectores
  canónicos de bsonspec.org + round-trip exacto) · **M54.2** ✅ **COMPLETO** (DESIGN §56.2:
  `db/mongo.ray` — framing OP_MSG + `run_command` + `connect` (`hello` + saslStart/saslContinue con
  `net/scram` reusado tal cual, verificación de la firma del servidor) + `disconnect`; toy server
  OP_MSG con las constantes SCRAM precomputadas de postgres en `tests/mongo_cli.rs`) · **M54.3** ✅
  **COMPLETO** (DESIGN §56.3: `insert`/`find` (firstBatch)/`update` ($set explícito)/`delete` sobre
  `run_command`; filtros = documentos BSON → anti-inyección por construcción; toy server extendido +
  demo `examples/db/mongo_demo.ray`). **M54 COMPLETO** (el paquete `db` cubre los 4: MySQL, PostgreSQL,
  SQLite, MongoDB). Post-M54 cerrados: getMore ✅ (DESIGN §56.5), puente Json↔Bson ✅ (§16), y el
  hilo TLS COMPLETO ✅ (primitivo `tls_upgrade` §57 + `postgres.connect_tls` §57.1 +
  `mysql.connect_tls` con full-path de caching_sha2 §57.2).
- **Impacto**: todo aditivo; BSON es el grueso (comparable al protobuf de M25 en naturaleza).
- **Diferidos del arco DB** (consolidado, jul 2026 — ninguno bloquea; el paquete `db` está
  funcionalmente completo para los 4 motores, con transporte cifrado donde importa):
  - **MySQL**: protocolo binario ✅ **CERRADO** (DESIGN §55.5: `query`/`exec` ganan `params` —
    prepare/execute/close de una ronda, fila binaria decodificada por tipo; con `[]`, texto como
    siempre). Quedan: sentencias con estado (cachear stmt_id), tipos binarios en los parámetros
    (hoy texto), full-path de caching_sha2 **sin** TLS (RSA; con `connect_tls` pierde casi todo el
    sentido), BIGINT UNSIGNED ≥ 2^63 (se muestra envuelto).
  - **Postgres**: parámetros binarios/tipados, sentencias preparadas con estado (hoy anónimas, una
    por ronda), COPY, `sslmode` negociable estilo libpq (hoy: `connect` = nunca TLS /
    `connect_tls` = obligatorio).
  - **SQLite**: `last_insert_rowid` ✅ (raylang puro, DESIGN §56.6) y WAL ✅ (ya posible:
    `query(c, "PRAGMA journal_mode=WAL", [])`). Queda: tipos nativos (celdas no-texto).
  - **MongoDB**: Date/Timestamp ✅ y `connect_tls` ✅ (DESIGN §56.6). Quedan: Decimal128 (error
    claro al decodificar), `batchSize` configurable + `killCursors`, compresión OP_COMPRESSED,
    Extended JSON riguroso ($oid/$numberLong) en el puente (§16).

---

## 16. JSON — huecos pendientes de `std/json`

`std/json` EXISTE y está completo en lo esencial (M15.4a, embebido desde `examples/web/json.ray`:
`enum Json` + `parse -> Result` + `stringify` canónico; lo usa `net/oauth2`). Huecos detectados
(jul 2026, al analizar la superficie del cliente MongoDB):

- ✅ **Escapes `\uXXXX`** — CERRADO (jul 2026): primitivo `__char_from_code -> [char]` (opcode
  `CharFromCode`; guard de rango contra el wrap del cast a u32) + `char_from_code -> Option<char>`
  en el prelude (el inverso de `char_code`) + los escapes en `std/json` con **pares surrogate**
  (astrales) y errores como valores (surrogate suelto, par incompleto, dígito no hex). Oráculo
  `char_from_code_oraculo` + test `escapes_unicode` en `tests/json_cli.rs`.
- **`JNum` es solo `float`**: fiel a JSON, pero un int64 > 2^53 pierde precisión. Irrelevante para
  APIs web; importa para un puente con BSON (abajo). Cambiarlo rompería a los usuarios del enum →
  decidir solo si el puente lo exige.
- ✅ **Pretty-print + helpers de acceso** — CERRADO (**M90.3**): `stringify_pretty(j, indent)`
  (multilínea con sangría, claves ordenadas como `stringify`, hojas compactas) y navegación sin
  `match` anidado: `member`/`at` (bajan un nivel → `Option<Json>`), `as_string`/`as_float`/`as_int`
  (integral, `3.5 → None`)/`as_bool`/`as_array`/`as_object`/`is_null` (extraen el payload), y los
  combinados `get_string`/`get_float`/`get_int`/`get_bool`/`get_array`/`get_object` (campo tipado
  de un objeto). UFCS: `j.get_string("nombre")`. Tests golden en `json_cli.rs`.
- ✅ **Puente `Json ↔ Bson`** — CERRADO (jul 2026): `bson.from_json` (número JSON → `Double`; las
  claves salen ordenadas, el objeto es Map), `bson.to_json` (degradación documentada: `Int` →
  número con pérdida > 2^53, `ObjectId`/`Bin` → hex, orden de campos perdido) y **`doc_from_json(s)
  -> Result<[Field], string>`** — la ruta ergonómica para filtros de mongo (`mongo.find(c, coll,
  bson.doc_from_json("{...}")?)`); el tope debe ser un objeto. Test `bson_puente_json` (compone con
  los escapes `\uXXXX`). Diferido: Extended JSON riguroso ($oid/$numberLong) si algún consumidor lo
  exige.

---

## 17. Webserver de producción — M56 ✅ COMPLETO (DESIGN §60; revisión jul 2026)

Revisión completa de la implementación (detalle y sub-fases en DESIGN §60). El **núcleo es
sólido**: la parte difícil (fibras aparcadas por fd, poller kqueue/epoll real con fallback,
escritura parcial con interés de escritura, pool M:N multicore de M38 con heaps aislados) vive en
el runtime genérico y está testeada (`webserver_cli`/`framework_cli`/`metrics_server_cli` +
concurrencia). HTTP es **librería pura** (`packages/net/webserver.ray` con docs `///` y
`html_response`; espejo histórico en `examples/web/webserver.ray` que usan tests y framework) →
casi todo el endurecimiento es raylang, barato y sin tocar el oráculo.

**Clasificación de impacto por hallazgo:**

| Hallazgo | ¿Dónde pega? | Impacto | Sub-fase |
|---|---|---|---|
| Sin límites de cabeceras/cuerpo; O(n²) del escaneo; cuerpo truncado silencioso; accept-loop muere al 1er error; sin tope de conexiones | Solo `webserver.ray` | **Ninguno** en runtime/API (límites con default + variante configurable; semáforo = `channel(n)` de M12.2) | **56.1** (primera: mayor ganancia de seguridad, cero decisiones abiertas) |
| Query pegada a `req.path` (el enrutado del framework NO casa con `?x=1`); sin percent-decoding | `Request` (campo nuevo `query`) + framework/demos | **Cambio semántico deliberado** de `path` (queda sin query); mecánico en consumidores | **56.2** |
| Sin `serve_tls` (https de servidor) | Solo `webserver.ray` (patrón ya probado en `wss_echo.ray`) | Ninguno | **56.3** |
| Sin timeouts (slowloris; fibra aparcada para siempre) | **Runtime**: deadline en `io_parked` + timeout en `poll::wait` | Acotado a la VM (el poller ya bloquea; añadir timeout no cambia semántica sin deadline). Diseño fino al llegar | **56.4** |
| Panic del handler fuga el fd (`close` no corre; no hay `recover`) | **Runtime**: builtin `try_join(t) -> Result<T,string>` (variante de `join` que no re-lanza) + `atender` en tarea | Un builtin pequeño, alineado con "errores como valores"; útil más allá del webserver | **56.5** |
| Siempre `Connection: close` (un handshake TCP por petición) | Solo `webserver.ray` (bucle por conexión honrando `Connection`) | Ninguno (framing por Content-Length ya correcto); cuidar `serve_raw`/SSE | **56.6** |
| `Map<string,string>` impide 2 `Set-Cookie`; pisa repetidas entrantes | **API de `Response`** (¿lista `[(k,v)]` o campo extra?) | **Rompe API** → decisión de diseño con el usuario | **56.7** |
| Chunked entrante, `serve_static` (con saneo `..`), HEAD sin cuerpo, `status_text` incompleto | Solo `webserver.ray` (`status_text` adelantado a 56.1) | Ninguno | **56.8** |

**Restricción hoy**: nada bloquea a nadie; solo 56.7 rompe API (decidir antes de 1.0/M44 para no
publicar una firma que haya que romper). 56.4/56.5 son los únicos toques de runtime y ambos son
aditivos.

---

## 18. Tiempo y fechas — M57 ✅ COMPLETO (DESIGN §61; revisión jul 2026)

Revisión completa del manejo de tiempo (tras cerrar M56). **El modelo de fondo es sano y no se
toca**: la moneda universal es `int` = **epoch-ms UTC** (`time.now()`), `monotonic()` para
intervalos (separación correcta y documentada), y `DateTime` es una *vista civil* para
formatear/parsear — no un instante (no lleva offset). Solo UTC por diseño (M20.5); sin leap
seconds (= tiempo Unix); pre-1970 no soportado (documentado).

**Aristas detectadas:**

| Arista | ¿Dónde pega? | Impacto | Sub-fase |
|---|---|---|---|
| `parse_iso8601` solo acepta la forma exacta `…Z`: un offset `+02:00` o `.123Z` (JSON de cualquier API) no parsea; campos no numéricos → **0 en silencio**; sin validar rangos | `net/time` (librería pura) | Corrección latente para todo consumidor de JSON | **57.1** (junto a la promoción a `std/time`) |
| Las fechas civiles viven en el paquete `net` pero las usan net/log, net/sigv4 y db/bson (cruce de paquetes) y no son "web" | Promoción `net/time` → **`std/time`** (política §53: universal/ligera/estable); `net/time` queda como reexport (`pub from`) | Compat total vía reexport | **57.1** |
| `sleep` bloquea el WORKER (`thread::sleep`, no cede): en M:1 congela todas las fibras; sin timer de fibra no hay timeout-de-handler (diferido M56.5), retries ni cron | **Runtime**: aparcar con deadline SIN fd (la maquinaria de M56.4) | Toque de VM acotado; el intérprete sigue bloqueante (documentado) | **57.2** |
| `uuid_v4` es aleatorio puro; falta **UUID v7** (timestamp ordenable — claves de DB, trazas) | `std/uuid` (junto al v4; usa `time.now()`) | Ninguno (aditivo) | **57.3** |
| `monotonic` es por-proceso (origen arbitrario): no comparable entre procesos ni persistible | Solo documentación (es correcto para su propósito) | — | 57.1 (doc) |
| Hora local (`__local_offset_millis` del SO, sin base IANA) | `std/time` (primitivo pequeño) | Aditivo | diferido a demanda |
| Webserver sin cabecera `Date:` (SHOULD de la RFC) | `net/webserver` | Ninguno | diferido (extra menor) |

**Candidatos a PACKAGE (tier 2, cuando haya demanda)** — `tz` y `cron` ya existen en `packages/` (M85/M86, cron en hora local sobre tz incluido): `tz` (zonas IANA — pesado, API propia;
viable en raylang puro leyendo los TZif de `/usr/share/zoneinfo` vía std/fs, cero deps; embeber
tzdata sería una decisión estilo ring) · `net/ntp` (cliente SNTP sobre net/udp: mide la deriva del
reloj sin tocar el del SO) · `cron` (expresiones + timers recurrentes, sobre el sleep de fibra de
57.2) · `dist` (relojes lógicos Lamport/HLC — solo si multi-nodo real).

**Restricción hoy**: nada bloquea. 57.2 es el único toque de runtime (aditivo, mismo esquema de
deadlines de M56.4). La promoción de 57.1 usa reexports → cero rotura.

---

## 19. Clientes web de producción (WebSocket · HTTP/1.1 · HTTP/2) — M58 ✅ COMPLETO (DESIGN §62; revisión jul 2026)

Revisión de `net/websocket[_client]`, `net/http` y `net/http2[_client]`+`net/hpack`+`net/grpc_client`
(detalle en DESIGN §62). Patrón común: **la criptografía y el framing (lo difícil) están bien y
verificados contra vectores RFC**; lo que falta es la robustez de red (buffering, timeouts, flow
control) que el SERVIDOR ya recibió en M56. Todo librería pura, cero runtime.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **WS: "una trama = una lectura"** — trama partida = OOB (muere la fibra), tramas juntas = la 2ª se descarta; sin ping→pong (peers estrictos cierran), sin close-handshake, sin límite de payload (longitud declarada de 2⁶⁰ = asignación sin tope), sin fragmentación | El hueco ESTRUCTURAL; rompe bajo condiciones de red reales | **58.1**: lector bufferizado `WsConn`+`read_frame`/`read_message` (rompe la API del cliente: `connect` pasa de devolver handle a `WsConn` — necesita estado entre lecturas) |
| HTTP/1.1: sin timeouts (cuelga para siempre); `Host` SIN puerto (bug de interop con vhosts `:8080`; el cliente WS sí lo pone); `Accept-Encoding` nunca se envía (el gunzip es código muerto en la práctica); cuerpo de petición `string` (sin binario); Content-Length de respuesta ignorado (truncado = aceptado en silencio) | Asimetría con el servidor M56 | **58.2** (decisión menor: cuerpo `bytes` vía firma nueva o `request_bytes`) |
| HTTP/2: **sin WINDOW_UPDATE** → respuesta > ~64 KiB (ventana inicial 65535) CUELGA para siempre; PING sin ACK (el servidor corta en transferencias largas); RST_STREAM ignorado (lee hasta EOF en vez de fallar) | Límite duro real de `http2_get`/`grpc_call` | **58.3** |
| Menores: WS `extract_key` case-sensitive; `recv_text` ignora el opcode; HTTP `absolutizar` con Location relativa sin `/`; cabeceras de respuesta pierden Set-Cookie múltiples; h2 sin CONTINUATION/END_HEADERS; `Http2Response` sin headers | — | dentro de su sub-fase o diferido |

**Diferidos** (a demanda): ~~keep-alive/pool del cliente HTTP~~ → ✅ **M90.2**: conexión persistente
explícita (`struct Conn` + `connect`/`conn_request`/`conn_request_bytes`/`conn_close`, patrón `Rd` del
RPC): delimita cada respuesta por Content-Length/chunked incremental (sin EOF) guardando los sobrantes,
honra `Connection: close`, reconecta perezoso y reintenta UNA vez transparente en la carrera del
keep-alive ocioso (el servidor cerró sin entregar ningún octeto). La API one-shot (`fetch`/`request*`)
sigue con `Connection: close`. Quedan a demanda: multiplexado h2 real, fragmentación WS de ENVÍO (la de
recepción entra en 58.1), y un pool multi-conexión sobre `Conn` si aparece un consumidor concurrente.

---

## 20. Librerías de datos de la std (json · regex · base64 · protobuf · csv · hex · url · StringBuilder) — M59 ✅ COMPLETO (DESIGN §63; revisión jul 2026)

Revisión de las 8 librerías de datos (detalle en DESIGN §63). Patrón común: la lógica dura
(NFA de Thompson, surrogates, RFC 4180) está bien y con tests golden; los huecos son de
**conformidad de RFC en los bordes**, **rigor de validación** y **rendimiento O(n²)**. Todo
librería pura, cero runtime.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **JSON no conforme a RFC 8259 en escapes**: el parse rechaza `\b`/`\f` (escapes LEGALES → rechaza JSON válido de terceros) y `quote` no escapa `\b`/`\f` ni los controles < 0x20 (un string con U+0001 dentro se serializa CRUDO → **emite JSON inválido**) | Corrección pura; interop real | **59.1** |
| **regex panica con patrón malformado** (5 sitios: `(` sin cerrar, `\` final…) — la ÚNICA de las 8 que viola "errores como valores"; además el patrón se RECOMPILA en cada llamada (`find_all`/`replace_all` incluidos) | Un patrón de usuario/config inválido tumba la fibra | **59.2**: `compile(pat) -> Result<Regex, string>` + las funciones actuales delegando (compat) |
| **base64 decode laxo**: ignora todo tras el primer `=` (`"QQ==basura"` → Ok) y no valida los bits sobrantes de la cola (dos encodings distintos → mismo payload) | Maleabilidad de representación bajo JWT/SCRAM | **59.3** (decode estricto) |
| **protobuf `encode_varint` con negativo = corrupción SILENCIOSA** (el bucle `v >= 128` no entra y emite `v & 127` mal); el diferido "sin negativos" está documentado pero debería ser `Err`, no bytes corruptos | Corrupción de wire sin aviso | **59.4** |
| **O(n²) transversal**: json/csv/hex/base64 construyen resultados con `s = s + …` por carácter — el `StringBuilder` (M40.3c) existe exactamente para esto y NINGUNA lo usa (son anteriores) | Cuadrático real en payloads de MBs | **59.5** (midiendo antes/después) |
| Menores: json `parse_number` laxo (`+1`, `01`) y sin límite de profundidad (lo corta `MAX_CALL_DEPTH`, indocumentado); csv separador fijo `,` (sin `;`/TSV) y basura tras comilla de cierre tolerada; regex sin grupos de captura/`{n,m}`/lazy; StringBuilder sin `clear()`; url `parse_query` last-wins con claves repetidas (documentado) | — | dentro de su sub-fase o diferido |
| **Decisión de API aparte (¿pre-1.0?)**: hex/base64/PbWriter hablan `[int]`, no `bytes` (pre-M16) — conversiones por doquier en jwt/scram/crypto y sin garantía 0..255; unificar rompe API de ~6 consumidores | Consistencia del ecosistema | **RESUELTA → M60** (DESIGN §64): hex/base64 a `bytes`, shims `*_octets` de net/crypto retirados, consumidores sobre `std/crypto` directo |

**Verificados sin hallazgo**: floats de json round-trip limpios (`42.0` → `"42"`, sin notación
científica), surrogates `\uXXXX`, salida canónica (claves ordenadas); url ya endurecida en M56.2.
**Bonus de lenguaje** (fuera del arco): el lexer NO soporta literales float con exponente (`1e21`
es error de sintaxis) → ✅ **RESUELTO en M80** (§40).

---

## 21. El prelude (revisión jul 2026) — M61 ✅ COMPLETO (DESIGN §65)

Revisión de `src/prelude.rs` (detalle en DESIGN §65). La arquitectura está bien (todo librería
raylang, erasure, envoltorios [T]→Option uniformes, iteradores correctos, parse cacheado); los
hallazgos son dos defectos verificados con el binario y ergonomía faltante.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **`Hash` DESBORDA y revienta**: `h = h*31 + c` con el `int` checked (trap, no wrapping) → `.hash()` de un string ≥ ~12 chars panica → **`Set<string>` inutilizable con claves reales**; el combinador de `@derive(Hash)` igual (un campo int grande revienta) | Bug que revienta en runtime | **61.1**: acumular con máscara de 32 bits (`& 4294967295`) en el impl del prelude Y en `generate_derives` |
| **`sort` es insertion sort O(n²)**: 20k ints = **23 s** (medido, release) | El json-O(n²) de M59.5 pero en sort | **61.2**: merge sort en raylang puro (estable; `std/sort.merge` ya existe), midiendo |
| **Option/Result sin ergonomía**: no hay `unwrap_or`/`is_some`/`is_none`/`expect`/`ok_or` — todo es `match` (los packages están llenos de `match … Some(x) => x`); `bytes` sin `Eq`/`Show` (`assert_eq` sobre bytes no tipa, aunque `==` ya funciona); `[T]` sin `Eq` | La mejora de ergonomía más rentable pendiente | **61.3** (funciones libres genéricas + impls de una línea) |
| **DX de assert**: un `assert` fallido reporta la posición DEL PRELUDE (579:9), no el sitio del usuario — con varios asserts no sabes cuál falló | Inherente a "prelude = funciones ordinarias"; el fix real es posición-del-llamador o mini stack trace (toca runtime) | **idea aparte** (diseño de runtime; no entra en M61) → **M79** (stack trace, §39) |
| Menores: ~~`sum` solo `Iter<int>` (sin float)~~ (cerrado: `sum_float` ya existía en el prelude); ~~`Ord` para `bool`/`bytes` ausente~~ → ✅ **M90.5** (`false < true`; bytes lexicográfico) | — | ✅ |

**Verificados sin hallazgo**: envoltorios de I/O/Map correctos; `try_join` sin carrera; iteradores
(map/filter/take/skip/zip/enumerate/fold/collect) con semántica correcta y one-shot como Rust
(mismo caveat de consumo asimétrico en `zip`); insertion sort ESTABLE (el merge sort debe conservarlo);
arranque con parse cacheado (`OnceLock`).

---

## 22. Iteradores (revisión jul 2026) — M62 ✅ COMPLETO (DESIGN §66)

Revisión del trait `Iterator`/`Iter` del prelude + la bajada del `for` (detalle en DESIGN §66).
Correctitud IMPECABLE (pereza, bordes, zip, iteradores de usuario con adaptadores heredados,
motores idénticos); el problema es de RENDIMIENTO y está medido (1M elementos, release).

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **M40.6 hizo lento el camino ergonómico**: las funciones libres eager `map`/`filter`/`fold` delegan en la maquinaria perezosa → `xs.map(f).fold(…)` = **36 441 ms** vs 107 ms del while (340×); como bucles directos: **317 ms** (115× de mejora disponible, semántica idéntica) | El código real usa `xs.map(f)`, no cadenas lazy | **62.1**: revertir las libres a bucles directos; lo lazy queda para `iter().…` |
| Semántica sutil sin documentar: `for x in xs` CONGELA `len` pero `for x in xs.iter()` es vista VIVA (mutar durante la iteración diverge entre formas); aliasing one-shot; `zip` pierde el elemento ya consumido del lado largo | Sorpresas evitables | **62.2** (libro m40 + gotcha en DESIGN; cero código) |
| **El `next()` cuesta ~6 µs/elemento** (medido: `for x in xs.iter()` pelado = 6 191 ms/1M): llamada a closure + ALOCACIÓN de un `Option` en el heap del GC + match por paso; cada adaptador apila otro tanto | Techo estructural del throughput lazy | ✅ **RESUELTO en Opt.13** (§11): el diagnóstico real era el **pacing del GC** (umbral por conteo re-escaneando el arreglo grande cada ~50 asignaciones), no el closure/Option (~0.31 µs/paso). Umbral amortizado por trabajo trazado → **6.8 → 0.4 s (17×)** |
| Faltan terminales comunes: `any`/`all`/`count` (3 líneas c/u sobre `next`/`fold`); ~~`find`/`chain`/`min`/`max` a demanda~~ → ✅ **M90.5**: `find` (terminal, corta en el primero) y `chain` (perezoso, `other: Iter<T>` como `zip`) como métodos por defecto del trait; `min<T: Ord>`/`max<T: Ord>` funciones libres (como `sum`/`sort`) → UFCS `it.min()`; y `impl Ord for bool` (false < true) y `bytes` (lexicográfico). Oráculo `find_chain_min_max_oraculo` | Ergonomía menor | opcional en 62.1 o diferido |

**Verificados sin hallazgo**: pereza con orden intercalado; `take` corta el consumo del origen;
`skip`/`take` con bordes (negativo, más allá del final); `enumerate` + `for` con tupla; iterador
de usuario hereda los adaptadores por defecto y funciona con `for`; la bajada `for_iter_sites`
por posición. El literal de struct en la cabecera del `for` cae en la ambigüedad
literal-vs-bloque (consistente con if/while; error claro).

---

## 23. std/toml (revisión jul 2026) — M63 ✅ COMPLETO (DESIGN §67)

Revisión de `std/toml` (detalle en DESIGN §67). Contexto: **`ray.toml` NO usa este parser** (el
CLI tiene su lector TOML mínimo en Rust, `src/manifest.rs` — circular si no) → librería de
usuario, no ruta crítica del toolchain. Estructura sana (parser sobre `[char]`, errores como
valores, subconjunto documentado); los huecos, verificados con sondas:

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **Corrupción silenciosa de strings**: `"caf\u00E9"` → `"cafu00E9"` (el escape desconocido traga la barra y deja el resto); `\q` ilegal → se acepta; faltan `\b \f \uXXXX \UXXXXXXXX` (la clase M59.1 otra vez) | TOML legal corrompido sin aviso | **63.1**: escapes completos, desconocido = `Err`; + strings literales `'...'` (core TOML: rutas Windows, regex) |
| Números TOML legales rechazados: `1_000` (separadores `_`, lo MÁS común en configs), `inf`/`nan`; hex/octal/bin (menor) | Configs reales no parsean | **63.2** |
| Laxitudes que la spec prohíbe: `a = 1 b = 2` en una línea (exige salto tras el valor); clave duplicada aceptada y **`toml_get` devuelve la PRIMERA** (se espera error o last-wins); `[]` cabecera vacía resetea a raíz en silencio | Sorpresas silenciosas | **63.3**: duplicada = Err, `[]` = Err, salto obligatorio tras el valor |
| Menores: O(n²) por carácter (configs pequeños — impacto bajo); control chars crudos en strings; `toml_show` no escapa (debug, documentado) | — | dentro de su sub-fase o diferido |

**Diferidos que siguen** (documentados en el propio módulo): inline tables `{…}`, arrays de
tablas `[[…]]`, fechas, strings multilínea `"""…"""` — a demanda. Nota de raydoc pendiente: el
manifiesto usa otro parser.

---

## 24. Compresión (inflate/deflate/huffman) — M64 ✅ COMPLETO (DESIGN §68; 64.3 diferido; revisión jul 2026)

Revisión del trío (detalle en DESIGN §68). `deflate` (encoder, datos propios) sólido; `huffman`
HPACK excelente (trie + errores como valores + relleno EOS validado). El problema es `inflate`,
que decodifica datos EXTERNOS (el gzip transparente del cliente HTTP, activado en M58.2):

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **Input corrupto/truncado = CRASH, no Err**: `read_bit` indexa sin límites ("asume datos suficientes"); ídem `stored_block`, el bucle FNAME de gunzip (`while (data[pos] != 0)` sin tope) y el salto FEXTRA (xlen del atacante). Verificado: `inflate_raw(b"")` → "índice fuera de rango", muere el programa | Una respuesta gzip corrupta tumba la fibra (misma clase que WS pre-M58.1) | **64.1**: bounds → `Err`; + NLEN verificado, FDICT rechazado, hlit/hdist acotados, repeticiones 16/17/18 sin rebasar |
| **Bomba de descompresión sin tope**: gzip diminuto → expansión sin cota (LZ77 sobre sí mismo); ISIZE no sirve (atacante); el cliente HTTP descomprime automático | Agotamiento de memoria remoto | **64.2**: `gunzip_limit`/`inflate_raw_limit` (patrón `read_message_limit` del WS) + el cliente HTTP los usa |
| Menores: árboles sobre-suscritos aceptados (puff valida Kraft; aquí basura en vez de Err, sin OOB); `huffman_decode` reconstruye el trie (~5k nodos) POR string de cabecera h2; ~~crc32 bit a bit~~ (✅ M90.4: tabla de 256 entradas construida por llamada —sin estado de módulo—, umbral < 256 octetos sigue bit a bit; ~4,5× medido en la VM); huffman/hpack hablan `[int]` entre sí (par interno); `prev` de deflate O(n) vs anillo 32K | — | **64.3** o diferido |

---

## 25. std/math (revisión jul 2026) — M65 ✅ COMPLETO (DESIGN §69)

Revisión en frío (detalle en DESIGN §69). Lo verificado sano: dominios float totales IEEE
(sqrt(-1)→NaN, ln(0)→-inf, sin traps), `round` ties-away-from-zero como documenta, `gcd`/`lcm`
(divide antes de multiplicar)/`is_prime` correctos, `float_bits` total.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **`ipow` revienta con resultados que CABEN**: la exponenciación binaria hace el cuadrado final `b = b*b` que ya no necesita; con el int checked, `ipow(2, 40)` (=1.1e12) trap por 2^64 | Cualquier potencia con base²^⌈log e⌉ > 2^63 aunque el resultado quepa | **65.1**: saltar el cuadrado cuando `e` llega a 1 |
| **`min`/`max` contradicen su doc en empates**: doc "Ties return `a`", código devuelve `b` (observable con tipos de usuario vía `impl Ord`) | Sorpresa semántica; `max` no-estable | **65.1**: invertir la comparación (empate → `a`) |
| **Falta trig inversa y compañía**: sin `asin`/`acos`/`atan`/**`atan2`** (no se puede recuperar un ángulo de coordenadas), `log2`, `trunc` | Hueco de superficie para geometría/gráficos | **65.2**: 6 builtins mecánicos (fila en BUILTINS + opcode + impl por motor, patrón M11.4) |
| `clamp` solo-int (min/max ya genéricas `Ord`) | Asimetría menor | **65.3**: `clamp<T: Ord>` (retrocompatible) + docs de frontera (`factorial(≥21)`/`ipow` desbordante = trap del int checked) |

Aparte (ya fichado en §21): la posición del trap de `factorial`/`ipow` apunta dentro de
std/math, no al llamador — diferido general de posición-del-llamador → **M79** (stack trace, §39).

---

## 26. std/text (revisión jul 2026) — M66 ✅ COMPLETO (DESIGN §70)

Revisión en frío (detalle en DESIGN §70). Corrección SANA (reverse por carácter con UTF-8
astral, capitalize no-ASCII, count no-solapado, pads por carácter). Módulo casi sin
consumidores reales (solo el smoke de cli_cli) → cambiar es barato.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **`reverse` y `count` O(n²)**: reverse concatena `out + char` en bucle (cada `+` copia el acumulado; 100k chars = 167 ms); count re-materializa el resto con `substring` por ocurrencia — y `substring` es O(i), el gotcha de M59.5 (100k chars / 10k ocurrencias = 879 ms) | Texto grande inutilizable | **M66**: acumular en `[string]`+`join` / buscar sobre `[char]` con offset |
| **`words` solo separa por espacio**: `words("a\tb\nc")` = 1 palabra (doc-honesto pero contradice el split_whitespace universal) | Sorpresa semántica | **M66**: whitespace = espacio/tab/`\n`/`\r` |
| **Falta `lines(s)`** (partir por `\n` tratando `\r\n`) — toml/csv/http la hand-rollean | La utilidad más pedida ausente | **M66**: `lines` nueva |

---

## 27. std/fs (revisión jul 2026) — M67 ✅ COMPLETO (DESIGN §71)

Revisión en frío (detalle en DESIGN §71). Sano: errores como valores en todo (mensajes del
sistema propagados), list_dir determinista, exists total, handles con buffering, I/O binaria.
El hallazgo: **el módulo es solo-archivos; los directorios son de solo lectura** (verificado
a ambos niveles: ni envoltorio ni primitivo del host).

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **No hay `mkdir`**: desde raylang no se puede crear un directorio (write_file a un dir inexistente = Err sin remedio) | Scaffolders/cachés/sitios estáticos bloqueados | **M67** |
| **No hay `is_dir`/`is_file`**: list_dir da solo nombres → no se puede recorrer un árbol | Recorrido imposible | **M67** |
| **No hay `rename`**: la escritura atómica (temp + rename) es imposible | Toda escritura es ventana de corrupción | **M67** |
| Sin `copy_file`/`remove_dir`/`file_size`; `append_file_bytes` ausente (append solo-texto) | Kit incompleto | **M67** |

M67 de una pieza: 8 primitivos mecánicos (patrón M11.4; helpers compartidos en builtins.rs)
+ envoltorios Result en std/fs + integración por subproceso en io_cli. `remove_dir` solo
vacío (el recursivo es peligroso → a demanda). `write_file` sigue devolviendo caracteres
(documentado, coherente con `len()`).

---

## 28. std/random y aleatoriedad criptográfica (revisión jul 2026) — M68 ✅ COMPLETO (DESIGN §72)

Revisión en frío (detalle en DESIGN §72). Sano: SplitMix64 canónico (53 bits limpios para el
float), Mutex de proceso (seguro bajo M:N), `below(n<=0)`→0 total, honestidad "no criptográfico"
en host/módulo/uuid. El sesgo de módulo de `below` (~n/2^64) es inmedible → no se toca.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **Sin `seed(n)`**: sembrado del reloj, no fijable — simulaciones irreproducibles, semillas no compartibles, tests de aleatoriedad no deterministas | Reproducibilidad imposible | **68.1**: primitivo `__random_seed` + `seed()` |
| **Falta el kit sobre `below`**: `between(lo,hi)`, `choice(arr)`, `shuffle(arr)` (Fisher-Yates) | Superficie mínima | **68.1**: raylang puro, cero opcodes; con `seed` → goldens deterministas |
| **Sin aleatoriedad criptográfica en NINGUNA parte**: ring disponible (M43) pero nadie expone SystemRandom — tokens de sesión/salts/nonces solo pueden salir del PRNG de reloj (predecible) | Secretos predecibles | **68.2**: `crypto.random_bytes(n)` (`__crypto_random_bytes` sobre ring::rand) + docs de uuid/websocket apuntando a ella |

---

## 29. Cliente Redis (revisión jul 2026) — M69 ✅ COMPLETO (DESIGN §73)

Revisión en frío de `net/redis` (detalle en DESIGN §73). Estructura sana (errores como
valores, framing sobre buffer, recursión para arrays, toy server determinista en el test).

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **El framing RESP cuenta CARACTERES, no octetos** (todo en `string`): `encode_command(["SET","k","ñ"])` declara `$1` pero envía 2 octetos (verificado); `read_n` corta por caracteres el `$n` en octetos del servidor | **Desincronización del protocolo** con cualquier valor no-ASCII (basta una ñ); valores binarios imposibles | **M69**: framing interno 100% `bytes` (la migración M60 que no llegó aquí) |
| `int_or` tolerante (0 si falla): `$basura`/`:abc` → 0 en silencio | Enmascara errores de protocolo (clase toml pre-M63) | **M69**: `Err` claro |
| Sin tope de bulk: `$<gigante>` de un servidor roto acumula sin cota | Agotamiento de memoria (clase M64.2) | **M69**: tope generoso + `Err` |

API pública conservada: `command(c, args: [string])` codifica a bytes por dentro y
`Reply.Str` sigue siendo `string` (decodifica UTF-8; `?` si no) — cero ruptura para texto.

---

## 30. Observabilidad: log + metrics (revisión jul 2026) — M70 ✅ COMPLETO (DESIGN §74)

Revisión en frío de `net/log` y `net/metrics` (detalle en DESIGN §74). Sano: log con orden
de claves fijo y `render(e, ts)` determinista/testeable; metrics con labels ordenados,
salida determinista, histograma cumulativo correcto y modelo lineal honestamente documentado.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **log: `json_escape` no cubre controles < 0x20** (solo \n/\t/\r): un mensaje con BEL/ESC/\x00 emite **JSON inválido** (verificado con sonda) | El agregador rechaza justo las entradas interesantes (las de datos raros); clase M59.1 | **M70**: controles → `\uXXXX` (RFC 8259) |
| metrics: el texto de `# HELP` no se escapa (`\\`/`\n` obligatorios en el formato de exposición) | Un help con salto de línea rompe el scrape entero | **M70** |
| metrics: sin chequeo de tipo — `observe_l` sobre un counter / `inc` sobre un histograma crean una serie espuria que corrompe la exposición en silencio | Corrupción silenciosa (ya hay panic para no-registrada; mismo trato) | **M70** |

---

## 31. Cookies seguras + sigv4 (revisión jul 2026) — M71 ✅ COMPLETO (DESIGN §75; sigv4 espacios diferido)

Revisión en frío de `net/cookie`, `net/sigv4`, `net/oauth2` (detalle en DESIGN §75). oauth2
sano (errores como valores, state como responsabilidad del llamador, maneja el JSON de error
de OAuth). sigv4 sólido en lo estructural.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **cookie: `set_cookie` no valida nombre ni Path** → un `\r\n` inyecta cabeceras (HTTP response splitting; verificado con sonda: `Set-Cookie: admin=true` inyectado). El VALOR sí se url-codifica (protegido) | Vulnerabilidad de inyección si el nombre/path viene de datos externos | **M71** |
| **cookie: falta `SameSite`** (Strict/Lax/None), el atributo anti-CSRF de facto (HttpOnly/Secure sí están) | Hueco de superficie de seguridad | **M71** |
| sigv4: los valores de cabecera canónica no colapsan espacios internos (SigV4 exige secuencias→1; solo hace trim) → firma inválida con cabeceras de doble espacio | Bug de FIRMA (403 de AWS), no seguridad | **M71 (menor)** o diferir |
| sigv4: el path no se URI-encodea (correcto S3, incorrecto el resto) | Corrección de firma no-S3 | DIFERIDO documentado |

---

## 32. Cliente DNS (revisión jul 2026) — M72 ✅ COMPLETO (DESIGN §76)

Revisión en frío de `net/dns`, `net/dns_cache`, `net/udp` (detalle en DESIGN §76). udp sano
(solo traduce el arreglo etiquetado a Result/Packet). dns_cache sano (TTL respetado, búsqueda
lineal aceptable para cachés pequeñas). El parser DNS procesa datos EXTERNOS y tiene la misma
clase de problemas que inflate pre-M64, más un vector de spoofing clásico.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **Cero bounds en el parser**: `be16`/`be32`/`read_name`/`format_ipv4`/`format_ipv6`/`read_txt` indexan sin comprobar. Verificado: respuesta truncada → crash "índice fuera de rango" | Una respuesta corrupta/truncada tumba la fibra (clase inflate pre-M64) | **72.1**: bounds → `Err`, nunca crash |
| **`read_name`: bucle infinito con punteros de compresión maliciosos** — un puntero 0xC0 que cicla nunca termina. Verificado: timeout | DoS (respuesta de 20 octetos cuelga el resolver) | **72.1**: límite de saltos de puntero |
| **ID de transacción FIJO (4660)** + no se valida el ID de la respuesta contra la consulta | Spoofing/cache-poisoning trivial (ahora hay `crypto.random_bytes`, M68.2) | **72.2**: txid aleatorio + validación |

---

## 33. Cliente gRPC / HTTP/2 (revisión jul 2026) — M73 ✅ COMPLETO (DESIGN §77)

Revisión en frío de `net/grpc_client` (detalle en DESIGN §77). Sano: framing HTTP/2 (procesa
solo frames completos), flow control, ACK de PING, RST/GOAWAY=Err con causa (M58.3), errores
como valores, HPACK.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **`body`/`buf` crecen sin cota**: frames DATA indefinidos → agotamiento de memoria; `frame_size` acepta un length de hasta 16 MB (24 bits) sin validar contra el max-frame de 16 KB | Bomba de memoria remota (clase M64.2/read_message_limit) | **M73** |
| **`tuvo_grpc_status` variable MUERTA**: se computa pero nunca se lee → un servidor que NO manda `grpc-status` en los trailers pasa como `Ok(grpc_status: 0)`, indistinguible de OK | Error de protocolo silenciado | **M73** |

El mismo tope de acumulación aplica al **`http2_client.ray`** hermano (comparte el patrón
body=body+payload sin cota) → se arregla en paralelo.

---

## 34. JWT — HS256 y EdDSA (revisión jul 2026) — M74 ✅ COMPLETO (DESIGN §78)

Revisión en frío de `net/jwt` (HS256) y `net/jwt_eddsa` (EdDSA). Sano y bien pensado: el orden
correcto (verificar la firma ANTES de decodificar/usar el payload), comparación de firmas en
tiempo casi constante (`const_eq`, recorre toda la longitud sin cortar en el primer byte),
base64url estricto (M59.3: rechaza bits sobrantes no nulos), y —clave— **ambos verificadores
recomputan siempre con su algoritmo hardcodeado** (HS256 / EdDSA), así que un `alg:none` o un
token de otro algoritmo YA fallan la comparación de firma (verificado: `alg:none` forjado →
`Err`). No había agujero vivo.

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **El campo `alg` del header NUNCA se valida**: se usa el header verbatim en el input de firma pero nunca se decodifica ni se comprueba. La clase de defecto canónica de JWT (raíz de CVE tras CVE: alg-confusion, alg:none). Hoy no explotable (recompute hardcodeado, fail-closed), pero **frágil**: un refactor que leyera el `alg` del header lo volvería catastrófico, y un token de otro propósito/algoritmo se acepta si por casualidad es HS256/EdDSA válido | Fragilidad de seguridad / defensa en profundidad | **M74** |

Fix (defensa en profundidad): decodificar el header (base64url → UTF-8 → JSON con `std/json`) y
exigir que `alg` sea exactamente el esperado (`"HS256"` / `"EdDSA"`), rechazando con mensaje claro
antes de dar por buena la firma. Espejos `packages/net` ↔ `examples/web` juntos (jwt + jwt_eddsa).
Diferido (documentado, no defecto): `jwt_eddsa_sign` con un seed de longitud errónea emite una
firma vacía (degradación honesta, no puede fallar limpio sin cambiar el tipo de retorno);
`exp`/`nbf` siguen siendo política de la aplicación sobre el JSON devuelto.

---

## 35. SCRAM-SHA-256 (revisión jul 2026) — M75 ✅ COMPLETO (DESIGN §79)

Revisión en frío de `net/scram` (el mecanismo de auth que reusan `db/postgres`, `net/postgres` y
`db/mongo`). Bien pensado el núcleo: `bytes` de punta a punta, PBKDF2 correcto (INT(1) BE, U1 y
XOR acumulado), `scram_verify` en tiempo constante (OR-acumulación + chequeo de longitud), orden
correcto. Pero cuatro huecos frente a RFC 5802/7677:

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **El nombre de usuario NO se escapa** (`scram_first` concatena `"n=" + username` verbatim): RFC 5802 §5.1 exige `,` → `=2C` y `=` → `=3D`. Un usuario con `,`/`=` corrompe el mensaje o **inyecta atributos** (`r=`, `n=`) | Inyección en el protocolo (clase cookie M71) | **M75** |
| **El nonce del servidor NO se verifica**: RFC 5802 §5.1 (MUST) exige que el `r=` del server-first EMPIECE por el nonce del cliente; `scram_final` lo extrae pero nunca lo comprueba → server-first no ligado a la sesión (replay/MITM) | Salta un MUST de la RFC (replay/MITM) | **M75** |
| **El recuento de iteraciones no tiene tope**: `i` lo fija el servidor; un valor enorme haría girar PBKDF2 sin fin en el cliente | Bomba de CPU remota (clase M64.2) | **M75** |
| **`scram_verify` acepta `server_sig` vacío**: si `scram_final` no corrió/falló, la firma esperada es `b""`; un servidor que mande `v=` (base64 vacío) casa con longitud 0 → `true` | Verificación falsa-positiva defensiva | **M75** |

Fix: `escape_saslname` (=3D primero, luego =2C) en `scram_first`; verificar `rnonce.starts_with(
client_nonce)` (el nonce del cliente vive en `client_first_bare`); acotar `1 <= i <= 10_000_000`
(no se impone el mínimo 4096 de la RFC para no romper el toy-server a i=64); guarda de `server_sig`
vacío. Regresión rápida (`scram_reject_demo`, retorna antes del PBKDF2) por ambos motores; el vector
RFC 7677 (`#[ignore]`) sigue byte-idéntico. Espejos `packages/net` ↔ `examples/web` juntos.

---

## 36. Clientes de BD — MongoDB + PostgreSQL (revisión jul 2026) — M76 ✅ COMPLETO (DESIGN §80)

Revisión en frío de los parsers de wire de `db/bson`, `db/mongo`, `db/postgres` y `net/postgres`
(legacy). La misma clase de defectos que Redis (M69)/DNS (M72): datos del servidor sin validar →
crash, bomba de memoria o desincronía. Sano: `bson.decode` acota TODOS sus reads contra `b.len()`
(sin OOB ni bomba de asignación), sin bucle infinito. Pero:

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **`bson.decode` recurre sin límite de profundidad**: doc/arreglo anidados (0x03/0x04) → `rd_doc`↔`rd_value` agotan la pila. Un BSON de ~4.8 KB (600 niveles) tumba al cliente con "desbordamiento de pila" en vez de `Err` | DoS por respuesta pequeña (clase salto-DNS M72) | **M76** |
| **`mongo.read_msg` sin tope de tamaño**: el `total` del header (hasta ~4.29e9) no se acota → un servidor malicioso declara un `total` gigante y el bucle acumula octetos del socket sin fin | Bomba de memoria remota (clase Redis M69) | **M76** |
| **`postgres` (db+net) `read_msg` sin tope**: idéntico a mongo (`mlen` del header sin cota → acumulación sin fin); además `mlen < 4` no se valida → `total < 5` deja `sub_bytes(5, total)` con fin < inicio | Bomba de memoria + crash por longitud inválida | **M76** |
| **`postgres.parse_datarow` NO detecta NULL**: el marcador -1 (0xFFFFFFFF) se lee con `be32` (sin signo) como 4294967295 → la comprobación `vlen < 0` falla → `sub_bytes(pos, pos+4.29e9)` **revienta el cliente ante CUALQUIER columna NULL** (bug vivo, no solo servidor malicioso). Sin chequeos de límites del payload | Crash en uso normal (NULL es ubicuo) + OOB por payload truncado | **M76** |

Fix: tope de profundidad (`max_depth`=200, supera el ~100 de MongoDB) en `bson`; tope de mensaje
(`max_message`=64 MiB) en `mongo`/`postgres` (rechazo al leer la cabecera, antes de acumular);
`mlen >= 4`; `parse_datarow` reinterpreta la longitud como int32 CON SIGNO (−1 → NULL → ""), valida
los límites del payload y **falla como valor** (`Result`). Regresión: BSON de 600 niveles = `Err`
(bson_cli), y una columna NULL del toy-server postgres = "" (postgres_v2_cli). Sin espejos (los
paquetes `db`/`net` no son embebidos). **Diferido a M77**: `mysql` (`lenc_int` lee `p[i+1..i+8]` sin
chequear límites → OOB en paquete truncado; el caso de 8 octetos puede desbordar el i64; sin bomba
ilimitada porque el largo de paquete son 3 octetos, ≤ 16 MB) y `sqlite` (fichero LOCAL → otro modelo
de amenaza).

---

## 37. Clientes de BD — MySQL + SQLite (revisión jul 2026) — M77 ✅ COMPLETO (DESIGN §81; cierra el cluster db)

Cierra la revisión en frío de `packages/db` (tras M76). **`sqlite` es SANO**: no parsea binario no
confiable (rusqlite lo hace en C, memory-safe y probado en batalla), parámetros enlazados aparte
(anti-inyección), errores como valores; los únicos `p[i]` operan sobre el arreglo etiquetado del
primitivo del HOST (confiable). Nada que arreglar. **`mysql`** era la excepción del cluster:

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **Lecturas OOB pervasivas ante paquetes malformados del servidor**: ~27 accesos `p[i]` sin chequeo de límites en ambas rutas de fila (texto COM_QUERY + binaria preparada), el handshake, `col_type_flags`, `int_le`, `dec_*`, y el bucle length-encoded de `bin_cell` (`while j < ln.0` con `ln.0` hasta 2^64) → un servidor malicioso/roto o un paquete truncado **tumban al cliente con un trap** ("índice fuera de rango"). El caso de 8 octetos de `lenc_int` además puede desbordar el i64 | DoS por servidor malicioso (trapea seguro, sin corrupción/RCE; acotado a 16 MB por el largo de paquete de 3 octetos) | **M77** |

Fix (refactor de endurecimiento, elegido con el usuario): accesor `at(p, i) -> Result` con chequeo
de límites; los ~10 helpers de parseo (`lenc_int`/`nul_str`/`int_le`/`int_cell`/`dec_date`/
`dec_datetime`/`dec_time`/`col_type_flags`/`bin_cell`) pasan a `Result` y propagan con `?` por ambas
rutas de fila + el handshake; `lenc_int` de 8 octetos se arma por mitades y rechaza longitudes
absurdas (>= 2^32) → sin overflow ni OOB; `read_packet` rechaza un paquete de carga vacía (cierra los
`p[0]` de golpe); `stmt_prepare` valida los 12 octetos fijos del OK. Regresión: una fila con un
length-encoded truncado = `Err`, no crash (`mysql_cli`, rama TRUNC). El NULL binario ya se manejaba
(bitmap) → no había bug vivo como el de Postgres. **Cluster db CERRADO** (M76 mongo/postgres + M77
mysql/sqlite). Sin espejos (los paquetes `db` no son embebidos).

---

## 38. HPACK — decodificación robusta (revisión jul 2026) — M78 ✅ COMPLETO (DESIGN §82)

Revisión en frío de `net/hpack` (compresión de cabeceras HTTP/2, RFC 7541). El `decode` procesa
bloques del PEER (no confiables), lo consumen `http2_client`/`grpc_client`. Sano: la tabla estática
+ dinámica con evicción por tamaño, `table_lookup` acotado, el codificador solo emite literales
crudos válidos. Pero el decodificador tenía la superficie clásica de bombas de HPACK:

| Hallazgo | Impacto | Sub-fase |
|---|---|---|
| **`dec_int` sin límites ni tope**: la lectura de continuación `data[p]` no chequea `p < len` (entero truncado → OOB), y `shift` crece 7 por octeto sin cota → un bloque de octetos 0xFF lleva `shift` a millones y `(b & 127) << shift` **desborda el i64** (trap). RFC 7541 §5.1 exige limitar el tamaño del entero | DoS por entero truncado/gigante (trap) | **M78** |
| **`dec_str` con longitud sin validar**: `sub_bytes(lr.next, lr.next + lr.value)` con `lr.value` del peer → OOB si excede el bloque; además leía `data[pos]` sin chequear el fin | OOB por string sobredimensionado (trap) | **M78** |
| **Actualización de tamaño de tabla sin tope**: `set_max_size(h, ir.value)` acepta cualquier valor; RFC 7541 §6.3 lo limita al tamaño anunciado por SETTINGS (4096). Sin tope, un peer sube el máximo y la tabla dinámica crece **sin evicción a lo largo de la conexión** | Bomba de memoria de la tabla dinámica | **M78** |

Fix: `dec_int` pasa a `Result`, chequea `p < len` en cada continuación y corta con error si `shift >
28` (entero fuera de cualquier uso legítimo, antes de desbordar); `dec_str` valida `pos < len` y
`lr.next + lr.value <= len` antes de `sub_bytes`; la actualización de tamaño rechaza `> 4096`. Los
llamadores de `dec_int` en `decode` propagan con `?`. Regresión: entero truncado, string
sobredimensionado, size-update > 4096 y bomba de varint = `Err`, no crash (`cli_cli`,
`paquete_net_hpack_decode_malformado`); el round-trip legítimo y el e2e HTTP/2 siguen verdes.
Espejos `packages/net` ↔ `examples/web` juntos. El Huffman de decodificación quedó diferido aquí
(rechazado con error claro) y se ejecutó después en M133 (DESIGN §130: grpc-go fuerza literales Huffman).

---

## 40. Diferidos de lenguaje (jul 2026) — arco M80+

Cierre de los diferidos de lenguaje acumulados, uno por hito, en orden de coste/beneficio:

| Diferido | Alcance | Hito |
|---|---|---|
| **Literales float con exponente** (`1e21`, `1.5e-3`, `2E+10`; venía de §20). Lexer de Rust + lexer auto-alojado EN ESPEJO (oráculo byte-idéntico) + SPEC/DESIGN §3.4. Guarda conservadora: `e` solo con dígito (o signo+dígito) detrás. Bonus: 2 exclusiones pre-existentes que faltaban en el corpus del parser auto-alojado (log.ray bitops M70, redis.ray bytes M69) | lexer ×2 + docs normativos | ✅ **M80** |
| **Regex II**: grupos de captura (`captures`/`captures_str`, `(?:)` no captura), `{n,m}` (expansión en el parser, tope 512), lazy (`*?` `+?` `??` `{n,m}?`). Motor subido de Thompson a **Pike VM** (hilos con ranuras + prioridad) → semántica **leftmost-first** (Perl); goldens previos intactos. DESIGN §84 | `examples/stdlib/regex` (librería pura) | ✅ **M81** |
| **Claves de usuario en mapas** (trait `Hash`; venía de M13). **Decisión (con el usuario): `std/collections/dict`** — `Dict<K: Hash+Eq, V>` en raylang puro (buckets+rehash, hermano del Set), cero runtime; el `Map` builtin queda para claves primitivas (rápido, `keys()` ordenadas). Regla práctica documentada en el módulo | `std/collections/dict` | ✅ **M82** |
| **Bytes mutable** (venía de M16) | sigue **a demanda** (decidido con el usuario, jul 2026): sin consumidor real; la señal sería alguien construyendo bytes por concatenación en caliente → entonces un `BytesBuilder` en std/collections (como StringBuilder con el O(n²) de strings), NO mutar el modelo de valores | 💤 |

---

## 41. Registro multi-publicador — análisis de diseño (jul 2026) — M83/M84

Análisis de los diferidos de M51 (§54.7: UI web, firmas, mirrors, namespaces). **La base
condiciona todo**: el lock verifica sha256 (→ quien SIRVE los bytes no importa, solo quien
nombra el hash), el historial git del índice es un log append-only (cuasi-transparencia
gratis), y el parser del índice ignora claves desconocidas DENTRO de `[versión]` (extensible)
pero **erraría con claves a nivel de archivo** → los metadatos de paquete van en un archivo
**sidecar**, nunca en el TOML existente.

| Pieza | Diseño fijado | Disparador | Hito |
|---|---|---|---|
| **Manual del flujo de publicación** — documentar de punta a punta lo que YA existe: crear un paquete (`ray.toml`, cara pública), versionado semver + pre-releases, `ray publish` (check semántico, tag, hash), `ray add`/`search`/`remove`/`update`/`yank`, índice propio (`RAY_INDEX`/`[registry] index`), el lock y sus garantías. En el MANUAL (§ nueva "Publicar un paquete") o un `PUBLISH.md` dedicado + capítulo del libro | necesario YA (la maquinaria existe desde M51 y no está contada en ningún sitio) | ✅ **M83a** (`PUBLISH.md`: paquete/cara, índice, publish paso a paso con sus 5 validaciones, tabla de rangos+pre-releases, yank, garantías Y límites honestos —sin owners/firmas aún, apunta a M83b/c—, receta de punta a punta; enlazado de MANUAL §11 y README) |
| **Namespaces con dueño** — la propiedad cabalga sobre git hosting (sin cuentas propias): publicar para terceros = **PR al repo del índice**; sidecar `<nombre>.owners.toml` (dueños + claves públicas; la PRIMERA publicación reclama el nombre); enforcement = check de CI del repo del índice (`ray index-verify`: el PR solo toca paquetes cuyo owners incluye al autor) + branch protection. Descartado: scopes sintácticos `@user/pkg` (tocan gramática/imports/manifiesto; el owners-file da lo mismo) | abrir el índice a terceros | ✅ **M83b** (`read/write_owners` en index.rs — reclamación TOFU en la primera publicación firmada, pisar = Err; `ray index-verify` audita; la mitad PR-autor queda en el hosting) |
| **Firmas de publicación** — Ed25519 sobre `(nombre, versión, hash)` (`ring` ya enlazado M43; verificable incluso en raylang puro M30.2), NO sigstore (servicios externos, contra la filosofía). `ray publish --sign` añade `sig = "ed25519:…"` en `[versión]` (los clientes viejos la ignoran); la pubkey vive en el owners.toml de M83b, fijada por **TOFU** en la primera publicación (patrón del hash del índice M51d); el log de transparencia es el historial git. Firmas y namespaces son la MISMA feature de confianza → un solo hito | junto con M83b (paquete "confianza multi-publicador") | ✅ **M83c** (`ray keygen` + `publish --sign` — Ed25519 sobre `nombre@versión:hash` reusando builtins::ed25519_* de M43; verificación en `resolve_pinned` ANTES de descargar: firma inválida corta, sin-firma-con-dueño avisa, firma-sin-dueño = Err; 3 tests en registry_cli 23/23; PUBLISH.md §6bis) |
| **UI/búsqueda web** — sitio ESTÁTICO generado desde el índice (TOMLs + READMEs → HTML + búsqueda client-side), publicado por una Action del repo del índice en Pages; sin servidor ni BD. Oportunidad de dogfooding: el generador EN raylang (templates M55 + std/toml + std/fs + json) | la ola de hosting de M44 (libro+playground+SPEC; la UI es el 4º inquilino) | ✅ **M84** (`tools/registry_site.ray` — raylang puro sobre std/fs+StringBuilder, mini-parser propio del formato del índice —std/toml anidaría `[1.2.0]` por los puntos—, insignias retirada/firmada + dueño de M83, búsqueda client-side; salida determinista, golden byte-idéntico ambos motores en `tests/registry_site_cli.rs`; snippet de Pages en PUBLISH.md. Fuera de examples/ para no entrar al corpus selfhost) |
| **Mirrors de paquetes** — el hash ya hace los mirrors *trustless* (solo hace falta disponibilidad). Mirror del ÍNDICE ya existe (`RAY_INDEX` a cualquier clon). Falta solo la regla de reescritura `[registry] mirror = "prefijo"` (~30 líneas en `deps::ensure`; el hash verifica igual). OJO: un mirror NO es otro índice (mismo índice, otra URL) — mantener la distinción evita reabrir la dependency-confusion mitigada en M51e | a demanda (CI tras firewall / caída del hosting) | ✅ **M90.1**: `[registry] mirror = "prefijo"` / `RAY_MIRROR` reescribe la descarga a `prefijo/<url-sin-esquema>` (estilo proxy de Go), con fallback a la URL original si el mirror falla; el lock/MVS siguen viendo la URL original (el mirror es transporte, no identidad). Tests offline en `registry_cli` |

**Nada de esto es pre-1.0** salvo M83a (documentación de lo existente). Único "hazlo ya"
negativo: NO poner metadatos a nivel de archivo en los TOML del índice (romperían clientes
viejos); sidecar cuando llegue.

---

## 42. Librerías de tiempo II — hora local y compañía (jul 2026) — M85+

Análisis de los candidatos diferidos de M57 (§18). Base: `std/time` UTC (Hinnant, ISO 8601,
**RFC 1123 ya existe**), `sleep` cooperativo de fibra (M57.2), `net/udp`, `bytes`.

| Pieza | Diseño fijado | Cuándo | Hito |
|---|---|---|---|
| **`Date:` del webserver** (SHOULD RFC 7231) | `time.to_rfc1123(time.now_utc())` en `send_response_keep`, ambos espejos; los tests usan `contains` → solo se añade la aserción de presencia+formato | ya | ✅ **M85a** |
| **`packages/tz`** — hora local IANA | Parser **TZif v2** en raylang puro leyendo `/usr/share/zoneinfo` vía std/fs (cero deps; formato binario tamaño-DNS). Decisiones: (1) **la ambigüedad DST es API**: `to_utc(civil)` devuelve `enum LocalResult { Single(int), Ambiguous(int,int), Gap }` (estilo chrono; errores como valores); (2) zona del sistema sin primitivo: `env("TZ")` y fallback leer `/etc/localtime` POR CONTENIDO (es un TZif válido); (3) Windows honesto: `load` → Err claro, UTC sigue. Fixtures TZif commiteados + goldens de transiciones DST (determinista, ambos motores). Tier 2 (política §53). Embeber tzdata = decisión estilo ring, solo a demanda | siguiente | ✅ **M85** (`packages/tz/tz.ray`, ~370 líneas; `tests/tz_cli.rs` golden con fixtures Madrid/NY/UTC: invierno/verano, gap, solape con abreviaturas, round-trip, errores; ✅ **M85b**: footer TZ-string —parser POSIX `STD off DST[off],Mm.w.d[/t],Mm.w.d[/t]` + resolución por reglas perpetuas tras la última transición; golden 2100 incl. gap/solape en territorio del footer) |
| **`cron`** | dos mitades: `next_after(expr, civil) -> civil` PURO (goldens) + runner sobre spawn+sleep cooperativo. v1 **solo UTC** (la trampa: cron local correcto necesita tz — gap → siguiente hora válida, solape → solo la primera); tz-aware tras M85 | ✅ hecho: `packages/cron/local.ray` (`next_after_in(Schedule, tz.Zone, ms)`, política gap/solape) | tras tz (o antes, UTC-only) | ✅ **M86** (`packages/cron/cron.ray`; next_after salta por campos —mes→día→hora→minuto—, quirk vixie DOM/DOW=OR, alias `@…`, imposible=Err a ~5 años; golden `tests/cron_cli.rs` ambos motores. Diferido M86b: cron en hora local sobre tz) |
| **`ntp`** (SNTP v4 sobre net/udp, ~150 líneas, toy-server como DNS) | especificado | a demanda | ✅ **M90.7** (`packages/net/ntp.ray`: `query(host, port) -> Result<NtpResult, string>` con hora del servidor + offset + delay en ms Unix y stratum; cálculo clásico de 4 marcas t1–t4; rechaza kiss-of-death, modo foráneo, transmit a cero, respuesta corta; bloqueante como `udp.recv_from`. Toy-server determinista en `tests/ntp_cli.rs`, ambos motores) |
| **`dist`** (HLC ~40 líneas sobre now()) | especificado | multi-nodo real | 💤 |

---

## 43. DX del checker: diagnóstico del gotcha §55 (jul 2026) — M87

El punto de fricción de gramática MÁS recurrente (mordió 3 veces en una sola sesión
escribiendo raylang nuevo, y es la clase de error del compromiso literal-vs-bloque): una
cola que empieza con `(` o `[` tras un if/while/match-sentencia se parsea como LLAMADA /
INDEXACIÓN de su valor, y el error genérico ("no se puede llamar un valor de tipo unit")
despista. **M87** ✅: cuando el callee/indexado es una expresión de BLOQUE (if/match/
while/bloque), el error lleva la pista ("…se parsea como llamada a su valor — sepárala
con 'return' o 'let'"), **byte-idéntico en ambos checkers** (Rust + auto-alojado, con
casos nuevos en el corpus del oráculo). Cero semántica: solo el mensaje.

---

## 44. Microservicios nativos (distribuido-ready v1) — arco M88

**Objetivo (fijado con el usuario, jul 2026)**: que raylang sirva DESDE EL PRIMER DÍA para
microservicios y su comunicación, de forma nativa — **sin salirse del dominio del
lenguaje**. Base ya existente: transporte completo no bloqueante, webserver endurecido
(M56), gRPC/h2 cliente, DNS, protobuf/json, cripto, clientes de BD, log+metrics, actores
M:N y el modo determinista (simulation testing gratis).

**FUERA del arco a propósito** (dominios ajenos o a demanda): consenso/Raft (coordinación
= usa los clientes de Redis/Postgres: SET NX+TTL, advisory locks — patrón a documentar),
service discovery más allá de DNS, mTLS (diferido), orquestación, ntp/dist (§42).

| Pieza | Diseño | Hito |
|---|---|---|
| **Señales del SO + apagado ordenado** — el hueco nº1 (hoy un servicio no puede drenar al recibir SIGTERM) y el ÚNICO toque de runtime del arco. `signals() -> Channel<int>` (builtin, solo VM como toda la concurrencia): un canal que recibe SIGTERM/SIGINT — compone NATIVO con `select` (drenar el canal de trabajo O apagar). Host: handler `extern "C"` (precedente poll.rs, cero deps) async-signal-safe con **self-pipe** (escribe el signo; el fd del pipe se registra en el poller → despierta el scheduler incluso con todo aparcado; el EINTR ya se maneja de M17); el scheduler drena el pipe y hace send al canal. Fibras aparcadas en el canal de señales NO cuentan como deadlock (esperan al exterior). GC: el canal es raíz como cualquier canal. Intérprete: error limpio (como spawn). | ✅ **88.1** (`signals()` builtin+opcode; self-pipe con fcntl VARIÁDICO —declararla de aridad fija era UB en arm64, el bug de la sesión—; entrega en poll_next por bandera atómica + fd en el poller de io_wait; todo-aparcado-con-señales ≠ deadlock; 4 tests en `signals_cli` incl. el patrón select(trabajo, señales); ejemplo `senales.ray`). ✅ **88.1b**: apagado ordenado del webserver — `serve_graceful(host, port, drain_ms, handler)` (sobre `signals()`) y la forma general `serve_shutdown[_limits](…, stop: Channel<int>, drain_ms, …)` (testeable sin señales). `bucle_servidor_drenable`: el accept en una BOMBA (fibra) que entrega por un canal `conns` → el bucle principal hace `select(stop, conns, done)` (imposible sobre el accept bloqueante); contador de activos LOCAL a la fibra del serve + canal `done` (modelo de actores M38: cero estado compartido); al apagar cierra el listener (clientes nuevos: rechazo) y drena con plazo (canal `plazo` por timer-fibra); la bomba muere en silencio observando un canal `apagado` CERRADO (el gotcha de M12.4 a favor). 3 tests en `webserver_shutdown_cli` (stop por canal, SIGTERM drena la en-vuelo, el plazo no espera para siempre) |
| **Kit de resiliencia** `std/resilience` — retry con backoff exponencial + jitter (sobre sleep cooperativo + random), circuit breaker, helper de deadline por operación. Raylang puro, genérico sobre `fn() -> Result<T,E>` | ✅ **88.2** (`std/resilience` embebida: `policy`/`retry` —primer `Ok` o ÚLTIMO `Err`, backoff duplicando con tope + jitter uniforme—; `breaker`/`guard`/`is_open` —fail-fast con `err_open` del llamador porque `E` es suyo; semiabierto al vencer el cooldown—; `Deadline` como PRESUPUESTO consultable (`remaining`/`expired`, sin preempción: se aplica de verdad en la E/S vía `net.set_read_timeout`). 6 tests en `resilience_cli`, ambos motores) |
| **Tracing distribuido** — propagación W3C `traceparent` (cliente http + webserver: Request gana el trace-id entrante o genera uno; el cliente lo propaga) + correlación en `net/log` (campo trace_id). Librería pura | ✅ **88.3** (`net/trace`: `Trace`+`new_trace`/`child`/`traceparent`/`parse_traceparent` estricto (2-32-16-2, minúscula, versión 00, sin todo-ceros)/`from_headers`; ids del PRNG sembrable —identifican, no autentican, como uuid_v4—. `webserver.trace_of(req)` adopta o crea; `http.request_traced`/`fetch_traced` propagan un span HIJO por salto (copia el Map de cabeceras: no muta el del llamador); `log.with_trace` estampa `trace_id` tras `service` (omitido si "" → retrocompatible). Tests `trace_cli`: golden relacional ambos motores + e2e por sockets: el traceparent VIAJA) |
| **RPC raylang↔raylang** `packages/rpc` — framing con prefijo de longitud sobre TCP (payload protobuf o json), una fibra por conexión, request/response con id + deadline; servidor `rpc.serve(puerto, handler)` y cliente `rpc.call`. La "comunicación nativa" entre servicios sin el peso de h2-servidor (interop externo entrante: HTTP/1.1+JSON del webserver, que ya está) | ✅ **88.4** (`packages/rpc/rpc.ray`, raylang puro sobre std/net+std/json. Wire: frame 4B BE + sobre JSON `{"id","method","params"[,"deadline_ms","traceparent"]}` → `{"id","ok"\|"err"}`; payload protobuf DIFERIDO (el framing no cambia). Servidor: fibra por conexión, peticiones secuenciales por conexión, handler en su tarea (try_join → panic responde err), apagado ordenado DE SERIE (un solo bucle drenable: `serve` = `serve_shutdown` con canal que nunca llega; `serve_graceful` sobre signals()), `Limits.max_frame_bytes` 10 MiB. Cliente: `connect`/`call`/`call_deadline` (read-timeout; tras timeout la conexión queda desincronizada → reconectar)/`call_full` (traceparent W3C como string OPACO — rpc no depende del paquete net)/`disconnect`; id correlado y validado. Gotcha del checker: el esperado no cruza al interior de una TUPLA ni de un match sin anotar → `let x: Result<Json,string> = …`. Tests `rpc_cli`: DOS procesos `ray run` (valida el wire), batería golden + dos clientes concurrentes). **ARCO M88 COMPLETO** (88.1 señales + 88.1b apagado ordenado + 88.2 resiliencia + 88.3 tracing + 88.4 RPC) |

---

## 46. Operador ternario — considerado y DESCARTADO (jul 2026, decisión con el usuario)

Propuesta: `cond ? a : b` como azúcar del if. **Descartado** por:

1. **El if YA es expresión** (§0, orientación a expresiones): `let x = if (c) { a } else { b };`
   cubre el 100% de los casos — el ternario sería un segundo dialecto para lo mismo (misma
   razón por la que Rust/Kotlin lo rechazaron).
2. **Conflicto duro con `?`**: el token está ocupado por la propagación postfija (Try, M6.3).
   La desambiguación "si tras `?` arranca expresión, es ternario" NO funciona: `x? - 1` hoy es
   `(x?) - 1` y `-` también arranca expresión → misparse; resolverlo exige backtracking o
   lookahead no acotado ("¿hay un `:` más adelante?") en DOS parsers de descenso recursivo
   (Rust + selfhost) con errores byte-idénticos.
3. **Costo doble del self-hosting**: cada producción se paga en ambos front-ends + SPEC + fmt +
   LSP + resaltados, a perpetuidad — no se justifica para un alias.
4. **Dos formas canónicas** de lo mismo (contra la línea del proyecto: sin sobrecarga, una forma).

**Alternativa clasificada (💤 a demanda): if-expresión sin llaves para ramas simples** —
`if (c) a else b`. Precedente YA en el lenguaje (señalado por el usuario): los brazos de
`match` son expresiones simples sin llaves (`Option.Some(n) => n,`); esto alinearía el `if`
con lo que `match` ya hace, sin token nuevo ni conflicto con `?`. Matices a resolver si se
hace: dangling-else, interacción con el gotcha §55, formateador, y el mismo costo doble de
gramática (por eso queda a demanda, no comprometida).

## 47. Features de compilación — el binario slim (arco M89, jul 2026)

**Contexto (decisión de arquitectura, con el usuario)**: se evaluó separar el proyecto estilo
Rust (VM / gestor de paquetes / LSP como binarios o repos aparte) vs mantener el monolito.
**Decisión: mantener el binario único auto-contenido** — es una feature deliberada (M40.5,
prioridad DX; el modelo Deno/Zig/Go, no el de Rust, cuyo split fue histórico y le costó que
rust-analyzer reimplementara el front-end; aquí el LSP reusa el checker REAL y el version-skew
es irrepresentable). La separación lógica ya existe por disciplina (patrón "cliente externo"
desde M8) → la opción de partir en crates queda abierta y barata. Disparadores para revisitar:
compilación >30 s, consumidor real de embedding, colaborador regular. El paso intermedio con
mejor costo/beneficio: **features de Cargo** (precedentes: `interp`, y el build wasm que ya
excluye ring/rustls/rusqlite por target).

| Feature | Qué excluye | Estado |
|---|---|---|
| **`sqlite`** (default ON) | rusqlite bundled (el C de SQLite entero). Slim: `cargo build --release --no-default-features --features interp`. Un programa con `db/sqlite` contra un binario slim recibe **Err como valor** en `connect` ("este binario se compiló sin soporte de SQLite (recompila con la feature 'sqlite')"); el checker acepta el programa (la tabla BUILTINS se registra siempre; solo los stubs cambian — mismo molde que el playground wasm). Medido: **6,09 → 4,41 MB (−28%)**. El check `--no-default-features` del CI ya ejercita el build sin sqlite (guardia anti-bitrot gratis) | ✅ **89.1** |
| **`net-tls`** (rustls+ring+webpki: TLS + cripto de producción) | Mapeo previo hecho: TODO ring/rustls vive en builtins.rs (vm.rs no lo toca); el hash de integridad del lockfile es Rust puro (src/sha256.rs) → el gestor de paquetes con deps de ruta/git SIGUE funcionando en slim. Diseño por fallibilidad: lo FALIBLE degrada como **Err-valor** (tls_connect/accept/upgrade → el programa puede hacer fallback, como sqlite); lo INFALIBLE aborta con error claro vía guardia en ambos motores (sha/hmac/ed25519/chacha/random_bytes: NUNCA un hash vacío ni una firma que falla en silencio — el gotcha de los stubs wasm que devolvían Vec::new()); el CLI corta explícito (keygen/publish --sign/index-verify) y resolver un paquete FIRMADO da error honesto ("este binario no puede verificar firmas"), fail-closed. Traza M79 reposiciona al sitio del usuario, idéntica en ambos motores. **Slim total (sin sqlite ni net-tls): 6,09 → 2,90 MB (−52%)** | ✅ **89.2** |
| **`ffi`** (libloading + extern) | carga de librerías nativas — la propiedad "este binario NO puede cargar código nativo" es valiosa en contenedores endurecidos | ✅ **89.3** (la más simple: `ffi.rs` ya estaba partido para wasm y los motores ya tratan el Err de `ffi::call` como error de ejecución con posición → solo el cfg compuesto en la maquinaria de carga + stub con mensaje por motivo + libloading opcional. Un `extern fn` CHEQUEA igual en slim (el descriptor es puro); llamarlo → "este binario se compiló sin soporte de FFI (recompila con la feature 'ffi'): 'sqrt'". Slim total final: **2,88 MB**). **ARCO M89 COMPLETO** (89.1 sqlite + 89.2 net-tls + 89.3 ffi; binario default idéntico, slim −53%) |

Fuera del arco: multi-binario `ray-run` (solo si un deploy real lo pide; las features ya dan el
80%), workspace de crates (ver disparadores arriba).

## 48. Desarrollo con hot reload (`ray dev`) — arco M92 (jul 2026, diseño fijado con el usuario)

**Premisa medida que ordena todo el diseño**: el pipeline completo compila en MILISEGUNDOS y el
binario arranca en ~3 ms (M55) → *el hot reload no es un problema de runtime, es un problema de
no perder el listener*. Y los handles de I/O ya viven en el **host** (registro de proceso), no en
el heap del invitado → una instancia nueva del programa en el MISMO proceso puede heredar el
socket de escucha. Tres caminos analizados:

| Camino | Qué | Veredicto |
|---|---|---|
| **A. `ray dev` = watcher + restart** (fase 1) | Supervisor con polling de mtimes (~200 ms; portable, cero deps — mismo mecanismo que la regen de templates) sobre `.ray`/`.ray.html`/`ray.toml`; ante un cambio, SIGTERM al hijo (compone con `serve_graceful`: drena) y re-run. Reload percibido ~20–50 ms. Templates gratis (la regen de `ray run` ya existe) | ✅ **M92.1** |
| **B. Hot swap DENTRO de la VM** (estilo Erlang/Dart: generaciones de código, safepoints, solo-cuerpos) | Única opción que preserva el heap del invitado, pero: marcos vivos con ips viejos, formas de struct cambiadas rompen el heap, VM-only sin oráculo, y el restart ya cuesta ms → máximo coste para mínimo delta | 💤 aparcado (como §5); solo si aparece estado en memoria caro de reconstruir |
| **C. Swap de programa in-process conservando el listener** (era la fase 2) | Modo dev del webserver: el proceso retiene el handle de escucha (host-side), y ante un cambio recompila (ms) y despacha las peticiones siguientes contra el programa NUEVO — cero conexiones caídas, cero re-bind, downtime ≈ una compilación. Estado del invitado se RESETEA por reload (decisión: limpio y documentado). Es un **cliente externo** más (REPL/runner/LSP), cero cambios en la VM. | 💤 **aparcado** (re-análisis 16 jul, abajo): el teardown in-process es el problema irresuelto |

### Re-análisis (16 jul 2026, tras M92.1 en producción) — dos hechos del código que cambian el mapa

1. **A favor de C**: el registro de handles es **global de proceso** (`OnceLock<Mutex<FileRegistry>>`,
   `builtins.rs`) → una segunda instancia corrida en el mismo proceso vería *literalmente el mismo
   handle* del listener. La fontanería de "retener el listener" existe gratis.
2. **En contra de C, y decisivo**: cuando se fijó este diseño la VM era M:1 cooperativa en un hilo.
   Desde **M38 es M:N multicore con hilos de SO reales**, la cancelación es **cooperativa, no
   preemptiva** (diferido de M12.5), y no hay `catch_unwind` alrededor del invitado. Para recargar
   in-process hay que PARAR la instancia vieja: no existe forma fiable de detener N workers con
   fibras en vuelo (una fibra colgada = supervisor colgado = **listener perdido igualmente**), y un
   panic desmonta el proceso supervisor entero. **El teardown por proceso (el kernel como mecanismo
   de cancelación) es hoy la única parada fiable** → C tal como estaba diseñado queda aparcado.

**Opciones adicionales evaluadas** (con su relación coste/beneficio):

| Opción | Qué preserva | Complejidad | Veredicto |
|---|---|---|---|
| **A+. Endurecer el watch+restart** | — | **baja** | ✅ **M92.2** (check-before-restart + debounce): (1) ✅ **chequear ANTES de reiniciar** — `ray build <entry>` primero (ms), solo reiniciar en verde; en rojo imprimir el diagnóstico y dejar el programa viejo corriendo (ya no mata un servidor que funciona por un cambio roto). (2) ✅ **debounce** ~120 ms (coalesce guardado+formateador). (3) 💤 drenado graceful en Windows (hoy kill duro; unix-only por diseño, como todo el manejo de señales del proyecto). (4) ✅ (M139: `ray dev` vigila por eventos del kernel vía `ray_runtime::watch::FsWatcher`, polling solo como fallback / `--without watch`) latencia vía `kqueue EVFILT_VNODE` — Linux pediría inotify → el polling de ~200 ms se conserva (portable, cero deps) |
| **D. Herencia de fd** (socket-activation estilo systemd) | el listener | **media** | ✅ **M92.3**: el SUPERVISOR pre-abre y RETIENE el socket (`--port N`/`--listen host:port`/`[dev] listen` en ray.toml) y lo pasa a cada hijo (`pre_exec` dup2 al fd 3 + `RAY_LISTEN_FD`/`RAY_LISTEN_ADDR`); `tcp_listen` (builtins) ADOPTA con `from_raw_fd` si el env matchea (una vez, guardado por `AtomicBool`) → el mismo programa corre idéntico en dev y prod. Durante el reinicio el socket nunca se cierra: el kernel encola en el backlog → **cero conexiones rechazadas, cero re-bind**, conservando el aislamiento por proceso (SIGTERM+drenado como antes). Gotcha cazado: si el fd del listener ya era 3 (primer libre tras stdio), `dup2(3,3)` es no-op que NO limpia CLOEXEC → fix con `fcntl(F_SETFD,0)` explícito. Unix; no-unix cae al re-bind por reinicio. Test rigoroso: si el 2.º hijo no re-adoptara, su bind chocaría (EADDRINUSE) con el socket retenido |
| **E. `SO_REUSEPORT`** (blue/green local) | el puerto (solape de procesos) | media | descartada para dev: `std` no lo expone (setsockopt por FFI, factible), semántica de reparto difiere macOS/Linux, y durante el solape DOS versiones sirven a la vez (confuso en dev). Es la herramienta de *deploy* sin downtime, no de dev; D es más simple y suficiente |
| **F. Live-reload del navegador (SSE)** | — (UX) | baja-media | ✅ **M92.4**: hub SSE en el SUPERVISOR (puerto lateral, solo en sesión web con `--port`), un servidor SSE mínimo en Rust que emite `data: reload` a los navegadores en cada reinicio VÁLIDO (compone con check-before-restart). Vive en el supervisor porque es lo único vivo entre reinicios. El webserver, viendo `RAY_DEV_RELOAD`, inyecta el `<script>EventSource(...).onmessage=location.reload()</script>` antes de `</body>` en las respuestas text/html (Content-Length recalculado; no-op en producción). NO reemplaza el SSE del paquete (ese es de la app; este es solo-dev, lateral). Diferido: inyección para CUALQUIER programa (necesitaría un proxy, en tensión con la herencia de fd de D) — hoy solo el paquete webserver |
| **G. Estado del invitado entre reloads** | estado app | — | ~~NO construir maquinaria: documentar el patrón "estado de dev en SQLite de archivo"~~ **REABIERTA 21 jul 2026** (decisión con el usuario): para sesiones/config —el caso que hace diferenciador el DX del reload— SQLite es mucho; se construye un **KV persistido en raylang puro** (ver G-rev abajo). SQLite queda como el patrón para estado *de verdad* (relacional, consultas) |

**Contexto del ecosistema**: Go (air), Node (nodemon), Rails = watch+restart → M92.1 ya es el
estándar de la industria. Flutter/Vite hacen hot reload real porque su runtime lo soporta (clase B).
El nicho diferencial barato de raylang es D: *restart tan rápido (arranque ~3 ms) que, con el
listener retenido, se percibe como hot reload*.

Fases (revisadas 16 jul): **92.1** ✅ watcher+restart+drenado · **92.2** ✅ A+ (check-before-restart +
debounce; Windows-graceful aparcado) · **92.3** ✅ D (herencia de fd: `--port`/`--listen`/`[dev] listen`)
+ ✅ G (patrón de estado sqlite-de-archivo, documentado en el MANUAL) · **92.4** ✅ F (live-reload SSE
desde el supervisor). **ARCO M92 COMPLETO** (A+ + D + F + G; B y C aparcados con criterio — C revive solo
si la VM gana cancelación preemptiva/teardown fiable).

### G-rev — estado persistido en raylang puro (reabierta 21 jul 2026)

**Motivación**: el diferenciador de DX del reload es *no perder la sesión ni la config* al editar un
handler. La respuesta original (G: "usa sqlite de archivo") funciona pero es pesada para ese caso:
una DB entera para un puñado de pares clave/valor. Todas las piezas para hacerlo en raylang puro ya
existen: `bytes` + `bytes_of`/`sub_bytes`/`to_bytes`/`from_utf8`, `fs.read_file_bytes`/
`write_file_bytes`/`rename` (→ escritura atómica temp+rename), `Map<string, bytes>` con `keys()`
ordenadas (→ serialización determinista gratis).

**Diseño fijado**:
- **G.1 — `std/kv`** ✅ (21 jul, PR #43): `Store` = `Map<string, bytes>` respaldado por archivo.
  Formato binario propio versionado (magic + count + entradas `[u32 klen | clave utf8 | u32 vlen |
  valor]`, LE). API: `kv.open(path) -> Result<Store, string>` (archivo ausente → vacío; corrupto →
  error honesto) + **métodos del trait `StoreOps`** (`s.get(k)`/`set`/`delete`/`keys`/`count` +
  azúcar `get_string`/`set_string`, y `s.save() -> Result<int, string>` **atómico**: escribe
  `path.tmp` + `rename`). Por trait y no funciones libres: una libre `get(Store,…)` ganaría al
  builtin `get` del Map en UFCS (rompía `self.data.get(k)` dentro del módulo, cazado por el LSP);
  el despacho por receptor lo esquiva (precedente: `Matcher` de regex, M59.2) y los métodos SÍ
  cruzan módulos. Cadencia dev: cargar al boot,
  `save()` tras el drenado graceful (un write por reload, cero coste en caliente); quien quiera
  más, save-on-mutation. Módulo puro (ambos motores, sin primitivos nuevos).
- **G.2 — compartición multicore + session store** ✅ (21 jul, mismo arco): (a) **actor CSP** en
  `std/kv` — `SharedStore` (handle = canal de peticiones; patrón del actor de métricas M38),
  `kv.share(store)`/`kv.open_shared(path)`/`kv.stop(sh)`, y — la pieza elegante — **`impl
  StoreOps for SharedStore`**: la MISMA API sirve local y compartido (`sh.get(k)`, `sh.save()`);
  coherencia por FIFO, azúcar de strings del lado del cliente, `kv.empty(path)` para stores que
  arrancan limpios. Solo VM (spawn/canales). (b) **sesiones del framework web** —
  `sessions(path) -> Result<Sessions,string>` (bajo `RAY_DEV_RELOAD` carga del archivo y persiste
  tras cada escritura, best-effort; en producción memoria pura, cero disco), `session_of(ctx,res)`
  (cookie `ray_session` uuid v4, `Path=/; HttpOnly`, cacheada en locals) y `session_get/put/
  delete(sess, ctx, res, key[, val])` — "editas el handler y sigues logueado" verificado
  (tests/session_cli.rs: la sesión sobrevive al restart). Bonus: destapó el bug §52 (UFCS interno
  de módulo vs namespacing) — 3 sitios de framework.ray arreglados a llamadas libres.

**Impacto** (clasificación): 💤 acomodable — aditivo puro (módulo std + paquete); no toca VM ni
checker; el riesgo de drift de esquema entre reloads lo esquiva el KV de bytes por diseño
(deserializar es problema de la app; un valor viejo ilegible se descarta).

## 49. Recuperación de errores fatales (panic → valor, estilo `recover` de Go) — arco M97 (jul 2026)

**La pregunta**: ¿puede un programa raylang sobrevivir a un error fatal (`panic`, división por cero,
índice fuera de rango, overflow) y seguir corriendo, como hace Go con `panic`/`recover`?

**Estado real (auditado 19 jul 2026): el 80% YA EXISTE, en la frontera de tarea.** La infraestructura
se construyó por partes y nunca se nombró como "recover":

- **M12.3**: el error de una fibra hija NO aborta el proceso — se captura en su `Task` como
  `Failed(msg)` y se re-lanza recién en el `join`/`ScopeEnd` que lo observa. `fail_current_fiber`
  (`vm.rs`) captura **cualquier** `RuntimeError` (no solo `panic` explícito), con traza (M79).
- **M56.5**: **`try_join(t: Task<T>) -> Result<T, string>`** — el `join` que observa el fallo **sin
  re-lanzar**: el error fatal como valor. Existe en la VM (primitivo `__task_failed` + envoltorio del
  prelude) **y en el nativo** (H21-N2, sobre la contención de fallos de N1). El webserver lo usa:
  un handler que revienta → 500 + log, el servidor sigue (el caso `net/http` de Go, ya en producción).
- **M38** (heap por fibra/actor): recuperar es *sano* — el heap del actor fallido se descarta entero
  (estilo Erlang), sin estado compartido a medio mutar.

En esto raylang está **por delante de Go**: una goroutine sin recover mata el proceso; una tarea
raylang no. Lo que falta no es la maquinaria, es superficie, doc y el caso misma-fibra.

**Decisión de diseño (norte)**: NO copiar `panic`/`recover`/`defer` (raylang no tiene `defer` y la
magia posicional de `recover` es lo menos elegante de Go). La forma raylang es **el fallo como
`Result` en una frontera explícita** — compone con `?`/`match`/UFCS y respeta "errores como valores".

**Fases**:

- ✅ **M97.1 — nombrar y documentar lo que existe** (COMPLETA, 20 jul 2026): la verificación destapó
  que `try_join` dentro de un `scope` era INÚTIL (observabas el fallo y `ScopeEnd` lo re-lanzaba igual,
  cancelando hermanas). **Semántica fijada con el usuario: un fallo observado es un fallo manejado**
  (estilo errgroup de Go, no el fail-fast incondicional de coroutineScope de Kotlin) — flag `observed`
  en `VmTask` (lo pone el opcode `TaskFailed`), `ScopeEnd` salta los observados; `join` re-lanza
  siempre; el no-observado conserva M12.5 íntegra. Paridad en el nativo (`wait_observed`). Tests VM +
  nativo con salida exacta; espec en DESIGN §21.6 (refinamiento); MANUAL §15 "Recuperación de errores
  fatales" (patrón `spawn`+`try_join`, reglas, batch tolerante, el webserver como caso real).
- ✅ **M97.2 — `try_call(f: fn() -> T) -> Result<T, string>`** (COMPLETA, 27 jul 2026): recuperación
  en la MISMA fibra, sin `spawn`; el recover general, en los TRES motores. Implementado tal como se
  había planeado: primitivo `__try_call(f: fn()) -> [string]` (`[]` bien / `[msg]` falló — el mismo
  contrato que `__task_failed`) + envoltorio `try_call` en el prelude. **El valor NO viaja por el
  primitivo**: el envoltorio le pasa una closure que empuja el resultado a un array capturado, así el
  primitivo se queda con la firma mínima y no hay que construir un enum genérico desde el runtime.
  Por motor: **intérprete** captura el `Flow::Error` de `call_index`; **VM** pila de `TryMarker` por
  fibra (marcos/pila/scopes al entrar) — el `Return` que devuelve los marcos a la altura del marcador
  entrega `[]`, y el manejador de errores del bucle desenrolla hasta él (`unwind_to_try_marker`, con
  la misma cancelación de hijas huérfanas que `fail_current_fiber`); **nativo** `catch_unwind` en el
  mismo hilo. **Dos decisiones que la implementación obligó a tomar**: (1) el nativo captura
  CUALQUIER panic, no solo `__RayErr`, porque un índice fuera de rango allí es el bounds check de
  Rust — capturar solo `__RayErr` habría hecho DIVERGIR el flujo de control entre motores, que es la
  línea que no se cruza; el texto del mensaje sí difiere en esa clase de error (divergencia
  preexistente, documentada en MANUAL §15); (2) el hook de panic calla dentro de un `try_call`
  (contador thread-local) — un fallo que se va a recuperar no debe imprimir "thread panicked at". El
  marcador gana al `return Err` que aborta en `main`: si no, `try_call` no serviría donde más se usa.
  Tests: `tests/recover_cli.rs` (6, casi todos de ORÁCULO intérprete≡VM≡nativo — lo que
  `spawn`+`try_join` nunca pudo tener) + corpus nativo completo verde.
- ✅ **RESULTADO de aplicarlo al webserver (27 jul 2026, validado con generador remoto y 5
  repeticiones)**: `handle_http` pasa de `spawn`+`try_join` a `try_call` → hilos de SO con 100
  conexiones **198→97**; a 120k rps **p50 0.65→0.54 ms, p99 1.86→1.15, p99.9 6.59→1.88 (3.5×)**; techo
  **~129 500→~165 600 rps**. raylang deja de empatar con Go y le gana en las CUATRO métricas, con
  **1.33× su throughput sostenido bajo SLO** (160k contra 120k) y ventanas de p99 disjuntas por mucho.
  La cola profunda pasa de ser 2.5× PEOR que la de Go a ser mejor (1.88 vs 2.64 ms).
- **La justificación de RENDIMIENTO que lo movió de "planificado" a "hecho", medida contra terceros** (27 jul 2026, [docs/investigacion-p999-webserver-nativo.md](docs/investigacion-p999-webserver-nativo.md)):
  el `spawn`+`try_join` por petición de `handle_http` —que está ahí SOLO por el aislamiento de
  panic de M56.5— hace que en el nativo **cada petición cruce dos hilos de SO** (send al canal del
  pool + despertar de semáforo + join). Censo del perfil bajo 120k rps con `-c 100`: **198 hilos de
  SO** (101 sirviendo conexión + 96 workers aparcados + accept) sobre 11 cores. Es el mecanismo de
  la cola profunda: `benchmarks/web/` mide raylang **mejor que Go en p50 (0.65 vs 0.79), p99 (1.86
  vs 2.11) y techo (129.5k vs 120.4k)** pero **2.5× PEOR en p99.9 (6.59 vs 2.63 ms)** — el trabajo
  por petición es eficiente, lo que se paga es meter al scheduler del SO en cada petición. Con
  `try_call` el handoff desaparece y el censo baja a ~101. Validación ya montada: `webbench.py
  --only ray,go --reps 5`. Por motor: **intérprete** trivial (interceptar `Flow::Error`) — y a
  diferencia de `try_join` (solo-VM, porque `spawn` no corre en el intérprete), `try_call` tendría
  **oráculo VM↔intérprete completo**; **VM**: desenrollar los marcos de la fibra hasta el marcador
  (guardar `frames.len()`/altura de pila al entrar, restaurar al fallar — la mecánica que
  `fail_current_fiber` ya hace con la fibra entera, acotada a un tramo); **nativo**: el cuerpo bajo
  `catch_unwind` y `__ray_rt_err` haciendo `panic!` en vez de `exit(70)` dentro de ese dynamic scope
  (paridad de mensaje byte-idéntica, como siempre). ⚠️ Sharp edge a documentar: recupera con el heap
  de la PROPIA fibra posiblemente a medio mutar (mismo trade-off que `catch_unwind` de Rust); para
  aislamiento real, `spawn`+`try_join`.
- **M97.3 — supervisión de actores** (estilo Erlang/OTP, sobre M38): `supervise(f)` / política de
  reinicio (N reintentos, backoff) para workers de larga vida. Probablemente **librería raylang pura**
  (`packages/`): `loop { match (try_join(spawn(f))) { Err → log+reintentar } }` ya casi se escribe
  solo; la fase es el paquete + el patrón documentado, no runtime nuevo.
- **M97.4 (diferido, solo si 97.2 lo destapa como dolor real) — limpieza en unwind**: sin `defer`, un
  `try_call` que recupera deja recursos huérfanos (handles de archivo/socket viven en el registro
  global del host → fugan hasta el fin del proceso). Opciones: `defer`/`ensure` (gramática nueva) o
  recursos con ámbito (`with_file(ruta, fn(h) {...})`, librería pura). No construir hasta tener el
  caso de uso real.

**Impacto en el diseño actual**: aditivo, no bloquea nada. 97.1 es doc; 97.2 es un builtin (fila en
`BUILTINS` + opcode + impl por motor, patrón M11.4); 97.3 librería. **Restricción hoy**: ninguna —
la única decisión que conviene fijar pronto es la semántica de 97.1 (try_join vs cancelación de
hermanas), porque el webserver ya depende de ella en producción.

## 39. Posición-del-llamador — stack trace de runtime (jul 2026) — M79

El diferido de DX más transversal ([[§21]]/[[§25]]): `assert` fallido reporta la posición del
prelude; el trap de `factorial`/`ipow` apunta dentro de `std/math`. **Decisión (con el usuario):
mini stack trace general** en `RuntimeError` (no el intrinsic `@track_caller`, que solo cubre
funciones anotadas y un nivel). Diseño completo en DESIGN §83.

| Pieza | Coste | Sub-fase |
|---|---|---|
| `RuntimeError.trace` + captura en ambos motores (VM: al capturar el Err, frames intactos, coste cero en caliente; intérprete: pila explícita en `call_body`, TCO renombra la cima) + oráculo de trazas | Runtime acotado; `Display` NO cambia (oráculos/runner/selfhost intactos) | ✅ **79a** |
| Presentación en `cli.rs`: `en <fn> (<módulo> L:C)` / `desde …`, localización por bandas, fuera-de-banda = prelude, truncado 6+…+5, solo con ≥2 marcos | Solo cliente | ✅ **79b** |

| Reposición de la cabecera (y el `^`) al **primer marco de usuario** cuando el error cae en prelude/std — la mitad "intrinsic", barata sobre la traza (DESIGN §83.3) | Solo cliente | ✅ **79c** |

**M79 COMPLETO (a+b+c)** (546 lib + `stack_trace_oraculo` + 8 en `errors_cli`). Diferido:
la traza no cruza `Task::Failed`; saltar también paquetes/deps en la reposición; nombres
manglados tal cual.

Diferido: transportar la traza a través de `Task::Failed` (hoy solo cruza el mensaje); nombres
"bonitos" para métodos manglados (`Tipo#metodo` se muestra tal cual, honesto).

## 45. Optimización de la VM ronda 2 — análisis post-M88 (jul 2026)

**Datos** (best-of-15, M3 Pro; perfil `sample` con símbolos sobre release): fib35 1.97 s ·
loop10M 0.96 s · arrays 0.179 s · gcnested 0.282 s. Del CPU real de fib35: `run_loop` (match)
~53%, **preámbulo por instrucción ~20%** (`run_worker`: stop + should_collect + 3 lecturas de
marco + fuel + bounds + fetch + write-back de ip + cierre M12.3), `push` ~9% y `get_local` ~5%
(**no inlineadas** — símbolos propios en el perfil), coste por llamada (`new_locals`/`put_arg`/
`recycle`) ~8%, `const_to_heap` ~3%.

**Trabas estructurales** (acotan el espacio): (1) el safepoint del GC DEBE estar en frontera de
instrucción (temporales de Rust sin rootear a mitad de brazo → no se puede mover el check a
`allocate`); (2) oráculo + goldens = re-validación total ante cualquier backend nuevo; (3) las
trazas M79 exigen `frames`/`ip` coherentes en todo punto de error → registerizar `ip` obliga a
sincronizar en errores/cesiones; (4) `Rc` en `HeapValue` es `!Send` y la fibra migra entre
workers (M38) → strings compartidos = `Arc<str>` o handle del heap, no `Rc`; (5) fuel/
--deterministic/tope de heap viven en el lazo; (6) §27: solo sobrevive lo que supera el ruido
3-5%; (7) el nicho es SERVICIOS (I/O-bound) → el techo de valor de acelerar aritmética es
limitado.

| Opción | Qué | Esperado | Estado |
|---|---|---|---|
| **A2 Opt.14** inlines calientes | `#[inline(always)]` en push/pop/get_local/set_local/put_arg + reserve de la pila | 3-8% | ❌ **DESCARTADA por medición** (A/B espalda-con-espalda: fib +1,4%, resto ruido — presión de registros en el run_loop gigante; el codegen ya elegía bien) |
| **A5 Opt.15** constantes precomputadas | tabla `Vec<HeapValue>` en el Vm; `Constant` = clone directo | 1-3% | ❌ **DESCARTADA por medición** (A/B plano: el 3% del perfil era CONSTRUIR el HeapValue, que el clone paga igual; y añadía estado duplicado por worker) |
| **A6 Opt.16** `s[i]` sin collect | `Index` string hacía `chars().collect::<Vec<_>>()` POR ACCESO (alloc O(n)); `nth(i)` la elimina | grande solo string-heavy | ✅ **HECHA** (micro-bench patrón lexer: 0,22 → 0,04 s, **5,5×**; banco general neutro; ambos motores) |
| **A1 Opt.17** registerizar ip/marco-tope | cachear `(func, ip, chunk)` en locales del lazo; write-back solo en llamadas/saltos-de-fibra/errores | 10-20% | ❌ **DESCARTADA por medición, premisa refutada**. Implementada completa (whitelist rápida + protocolo legado para aparcados/TailCall; TODA la batería + self-hosting + metacircular verdes → la corrección no fue el problema). A/B: loop −3,3% pero fib **+6,5%**; experimento de atribución (reload por instrucción, sin whitelist): **+9-15% en todo el banco** → leer/escribir `frames[fi]` por instrucción es ~GRATIS en el M3 (store-forwarding+L1) y cualquier rama/reload añadido pierde. El ~20% de `run_worker` del perfil son las ramas fijas (stop/gc/fuel/bounds) + fontanería del outcome, NO las lecturas de marco |
| **A3** PGO | profile-generate → banco → profile-use; reordena el match gigante | 5-15% | ✅ **HECHA** (`tools/pgo.sh`: instrumentado → entrenamiento con banco+strings+iter+parse-selfhost+concurrencia → merge → build final en `target/release`). Medido intercalado best-of-15: **fib −5,2% · loop −5,4% · arrays −8,7% · gcnested −6,0%** — consistente, sobre el ruido; encaja con la atribución de Opt.17 (reordena las ramas fijas del lazo). Para cortar releases; el ciclo de dev sigue con cargo a secas (RUSTFLAGS invalida la caché). **Nota (13 jul 2026)**: el delta vs el plano depende del LAYOUT que le tocó al plano ese día — tras el renombrado ES→EN el plano cayó casi óptimo por azar y el delta bajó a ~0-4%, con el tiempo ABSOLUTO del PGO idéntico (fib ~1,59 s); la métrica estable es el absoluto, PGO es la *garantía* del layout bueno. `pgo.sh` acepta `--slim`/`--features` (compone con el arco M89); guía completa de builds en `docs/build.md` |
| **A4** superinstrucciones ronda 2 | elegidas por HISTOGRAMA dinámico de pares (instrumentación temporal, revertida): la guarda de todo if/while era `[GetLocalConst, Cmp, JumpIfFalse, Pop]` (30M en fib) y la asignación-sentencia emitía `[Unit, Pop]` (10M en loop) | 5-15% en bucles | ✅ **HECHA — el win grande de la ronda** (pase `fuse_round2`): `[Unit,Pop]` eliminado · `[Cmp,JumpIfFalse(t),Pop]` con `code[t]==Pop` → `CmpJump(op,t+1)` · `[GetLocalConst,Add\|Sub]` → `Add/SubLocalConst` (posición del error = la del Add/Sub → byte-idéntico). A/B: **fib −18,9% · loop −24,8% · arrays −27,5% · gcnested −26,7%**. Batería + selfhost + metacircular verdes |
| **B1** locales en pila (clox) | híbrido: solo fn sin capturas (`captured` ya existe); marco = base en la pila de la fibra | 10-20% call-heavy | clasificada |
| **B2** structs por índice | `GetField(String)` → `GetFieldIdx` (el checker anota pre-erasure); instancia `(struct_id, Vec<HeapValue>)` sin nombres repetidos | el estructural con mejor ROI para servicios | 🟡 medio hecha: la instancia ya va sin nombres (TA1, `VmStruct { struct_idx, fields }`); `GetFieldIdx` re-rastreado como P1.3 en PERFORMANCE.md |
| **B3** strings compartidos | revivir Opt.3 como `Arc<str>` o string-como-Obj (traba 4); re-medir con strings.ray, no fib | data-dependent | ❌ evaluada y descartada dos veces (Opt.3 `Rc<str>` y P1.4 SSO `compact_str`, revertidas por medición; PERFORMANCE.md) |
| **B4** throughput de canales | locks por canal / Condvar vs busy-poll 50µs; solo con contención real (send_heavy) | actor-heavy | a demanda |
| **C1** bytecode de registros | elimina el tráfico de pila (~20%); reescritura compiler+peepholes+revalidación total | 20-40% | 💤 solo si compite en CPU |
| **C2** JIT (cranelift; deps permitidas) | method-JIT numérico con deopt | 5-20× aritmética | 💤 NO recomendado: root-maps, fibras en código JIT, 2 backends × trazas/fuel/deterministic; el nicho es I/O-bound |
| **C3** GC generacional | pausas YA resueltas (0.12 ms, heap-por-fibra); sweep O(slots) no asoma en perfil | — | 💤 sin síntoma |

**Veredicto del paquete barato**: 1 de 3 sobrevive (Opt.16); las micro del preámbulo ya están exprimidas — lo que queda ahí es ESTRUCTURAL. **Veredicto de Opt.17**: cierra DEFINITIVAMENTE el tier "cachear estado del marco" — en Apple Silicon esos accesos son gratis; la única palanca que reduce el impuesto por instrucción es ejecutar MENOS instrucciones (A4 superinstrucciones) o reordenar las ramas fijas (A3 PGO).

**CIERRE DE LA RONDA 2 (jul 2026)**: sobreviven **Opt.16** (s[i] 5,5×), **A3 PGO** (−5 a −9%,
`tools/pgo.sh`) y **A4 superinstrucciones** (−19 a −28%). **Acumulado vs la baseline de
arranque: fib −25,5% · loop −28,0% · arrays −32,4% · gcnested −32,9%** (con PGO encima; la
baseline.json guarda el release PLANO post-A4). La moraleja que deja la ronda, confirmada dos
veces (Opt.17 refutada, A4 ganadora): en Apple Silicon los accesos a memoria caliente son
gratis y las ramas fijas del lazo son el impuesto — solo paga ejecutar MENOS instrucciones
(fusiones por histograma) o reordenar ramas por frecuencia real (PGO). Siguientes palancas si
alguna vez hacen falta: más fusiones del histograma (Call/Return-heavy), B1/B2 estructurales. **Secuencia**: → Opt.17
(registerizar ip) → PGO → superinstrucciones con histograma → reevaluar B/C. Branch:
`feature/opt-vm-ronda2`.

### 45.1 Ronda 3 — diagnóstico ante benchmark externo multi-lenguaje (14 jul 2026)

**Detonante**: benchmark del usuario contra 7 lenguajes (node/php/lua/python/ruby/perl) en
`fibrec` (fib recursivo) y `loopsum` (bucle 10M con `*`/`%`). Perfil de ray: **arranque
excelente** (~3 ms, top-3, casi como lua — binario nativo, sin warm-up de VM) pero **cómputo
lento** (fibrec 12,5× tras node; loopsum 8,3× tras php). Importante: esos números son el estado
**post-A4+PGO+Opt.16** (las palancas baratas YA aterrizadas), no código sin optimizar.

**Baseline fresco** (`measure.py` best-of-15, release plano sin PGO, M3): fib35 **1,67 s** ·
loop10M **0,755 s** · arrays2000x **0,134 s** · gcnested **0,211 s**. Consistente con el CIERRE
de la ronda 2 (fib ~1,59 s con PGO encima).

**Lectura estratégica** (honesta):
- El benchmark mide justo lo que raylang hace PEOR (aritmética/llamada puras) y lo que MENOS
  importa a su nicho (traba 7: servicios I/O-bound). Node gana fibrec por **JIT** — inalcanzable
  sin JIT (C2, 💤 no recomendado). El objetivo realista NO es alcanzar a node, sino **cerrar el
  hueco con lua/php/ruby en cómputo** (2-4× → ~1,5-2×).
- Las micro del preámbulo están EXPRIMIDAS y su ataque directo está REFUTADO (Opt.17). No
  reabrir ese tier.

**Palancas restantes, priorizadas** (todas oráculo-safe salvo C1):
1. **A4' — fusiones de histograma Call/Return-heavy** (la indicada por el propio cierre de r2).
   fibrec es call-heavy y las fusiones de r2 apuntaron a guardas if/while + asignación, NO a
   `Call`/`Return`. Instrumentar el histograma de pares sobre fib/gcd/selfhost (call-heavy),
   fusionar los pares calientes de llamada/retorno. **Mismo patrón probado** (−19 a −28% en r2),
   bajo riesgo, revalidación por oráculo+goldens. → **primer candidato**.
2. **B1 — locales en pila estilo clox** (10-20% call-heavy). Ataca el ~8% de `new_locals`/
   `put_arg`/`recycle` + framing de llamada que domina fibrec. Híbrido: solo fn sin capturas
   (`captured` ya existe). Más invasivo que A4' pero el ROI estructural más directo para fib.
3. **B2 — structs por índice** (`GetFieldIdx`). NO ayuda a fib/loop, pero es el estructural con
   mejor ROI para el **nicho real** (servicios que manosean structs). Si el objetivo es el
   producto y no el benchmark, sube de prioridad sobre B1.
4. **C1 — bytecode de registros** (20-40%): la palanca grande, pero reescritura de
   compiler+peepholes + revalidación total. Solo si raylang ha de competir en CPU de verdad.

**Recomendación**: si el objetivo es responder al benchmark → **A4' (Call/Return) primero**,
luego **B1**. Si el objetivo es el producto → **B2** antes que nada (el benchmark es un mal
proxy del nicho). Secuencia r3 sugerida: A4' → medir → B1 → medir → decidir B2/C1. Branch
propuesta: `feature/opt-vm-ronda3`.

## 50. Runtime embebido del transpilador: `include_str!` para los bloques estáticos (jul 2026)

**Qué**: en `src/transpile/runtime.rs`, el preámbulo de runtime que el backend nativo emite en el
`.rs` generado vive como strings (`out.push_str`/`concat!`). Los bloques **100% estáticos y
autocontenidos** (helpers de string/Map, `RayShow`, manejo de errores/panic) podrían migrar a
archivos aparte (p. ej. `src/transpile/runtime/*.rs.txt`) embebidos con `include_str!` — mismo
patrón que la stdlib embebida (`src/stdlib.rs`). Ganancia: edición con highlighting y diffs más
legibles, sin perder el binario único (el texto se incrusta en compile-time).

**Por qué strings hoy (y qué NO puede migrar)**: (1) el resultado debe ser un solo `.rs`
autocontenido (camino `rustc` pelado, docs/transpilador-nativo.md §4.5) — resuelto igual por
`include_str!`; (2) buena parte del texto es **condicional/interpolado** (`fast` vs checked,
bloques por `needs_*`, variantes `Tls`/`Sqlite` del registro de handles vía `format!`) — eso es
template, no archivo, y se queda como código; (3) los fragmentos **no parsean como Rust
independiente** (referencian `__RayErr`/`__RaySend`/nombres generados) — de ahí la extensión
`.txt`, para que rust-analyzer/cargo no los marquen en rojo.

**Impacto**: solo mantenibilidad; cero cambio de comportamiento (el output debe quedar
byte-idéntico — verificable con `tests/native_corpus.rs`). **Prioridad: baja**; hacerlo si se
vuelve a trabajar a fondo en `runtime.rs`. Coste: partir el runtime en dos regímenes
(archivos para lo estático, `format!` para lo condicional).

## 51. raylang para LLMs — contexto destilado + MCP (jul 2026)

**Problema**: un LLM no tiene raylang en su pretraining → *pattern-matchea* desde Rust/Go y
alucina (`match x {` sin paréntesis, `null`, `mut` en vez de `var`, sobrecarga, métodos de
string inexistentes). La SPEC no lo arregla: es **normativa** (446 líneas, EBNF, optimizada
para conformidad humana), cara en contexto, y los modelos aprenden sintaxis nueva de
**ejemplos contrastivos**, no de gramática formal. Además, aunque el contexto sea perfecto, el
modelo se equivocará — y sin bucle de verificación no se entera hasta que el humano ejecuta.

Dos piezas **complementarias** (no alternativas), en orden:

### Pieza A — contexto estático: "raylang para LLMs" destilado (~2-4k tokens, estilo llms.txt)

**✅ HECHA (21 jul 2026): `llms.txt` en la raíz del repo** (~190 líneas, inglés — es de cara al
modelo). Secciones: delta contra Rust · formas canónicas (del catálogo de snippets del LSP) ·
errores-como-valores · semántica (referencia, indeterminados, sin aritmética de char, `&`/`|`
vs `==`) · módulos · concurrencia CSP · mapa de stdlib + nombres congelados (SPEC §10) · tabla
de "error que provocarás → mensaje EXACTO → fix" · el bucle `ray run/build/test/fmt/doc`.
**Método anti-alucinación: el propio doc se VERIFICÓ contra el binario** — todos los ejemplos
compilados y corridos por ambos motores, y cada mensaje de la tabla provocado y cotejado
literal; cazó 5 errores del borrador (`return` no es expresión de brazo de match, `@derive(Ord)`
no existe, 2 mensajes mal citados, módulo duplicado en la lista). Bonus: SPEC §11 estaba
desactualizada (cabeceras en español; el binario emite las inglesas desde la regla del 21 jul)
— corregida. Cuando exista la pieza B (MCP), este archivo es el *resource* que servirá.

- La **delta contra Rust/Go**: "se parece a Rust PERO: `match (x) {` con paréntesis, `var` no
  `mut`, sin sobrecarga, sin `null`, UFCS universal, `let` inmutable/`var` mutable, firmas
  explícitas…".
- Los **errores típicos** con el mensaje EXACTO del checker (el modelo reconoce sus fallos).
- 10-15 **mini-ejemplos idiomáticos** destilados de `examples/` (el oro real ya existe).
- El **catálogo de snippets de construcciones del LSP** (jul 2026, rama
  `feature/lsp-code-snippets`: 26 snippets en `code_block_snippets()`, `src/lsp/features.rs`)
  comparte inventario con este destilado — mismas construcciones, mismos gotchas fijados
  (paréntesis en `if`/`match`, variantes calificadas `Option.Some`, `Channel.new()` anotado,
  `if let` sin paréntesis). Reusarlo como esqueleto de la sección de sintaxis.
- Las **decisiones de nombres congeladas** (SPEC §10: `index_of` vs `position`, `fetch` no
  `get`, `bytes_of` vs `to_bytes`…).
- Usos: CLAUDE.md/skill de Claude Code, `llms.txt` publicado, y el *resource* que serviría el
  MCP de la pieza B. **Coste: una tarde. Hacer PRIMERO.**

### Pieza B — el MCP: el bucle de feedback (el ROI grande)

**✅ HECHA (21 jul 2026): `ray mcp`** — subcomando del propio binario (`src/mcp.rs`, ~300
líneas), cliente 100% externo como LSP/REPL/runner: cero cambios en el core, **cero deps** (MCP
es JSON-RPC 2.0 por stdio delimitado por línea; el JSON reusa `lsp::json`, ahora `pub(crate)`).
Las 5 tools de la tabla; `ray_check/run/test/fmt` van por **subproceso del propio binario**
(`current_exe`): aislamiento por proceso, el stdout del invitado no toca el canal MCP, y el
confinamiento previsto — fuel 100M + heap 1M (M42) + plazo de pared 10 s con kill (lo que no
consume fuel: red/stdin) + salida truncada 64 KiB + `--deterministic`. `ray_doc` en-proceso
(registro de builtins: `signature()` + `doc()`). Resource `raylang://llms.txt` = la pieza A
embebida (`include_str!`). Un diagnóstico del compilador es resultado normal (isError=false);
isError=true solo para fallos del envoltorio. Guía + config de clientes: `docs/mcp.md`. Tests:
3 unitarios en memoria + `tests/mcp_cli.rs` e2e (handshake, 5 tools, stdin pipeado, bomba de
bucle cortada por FUEL, resource). **ARCO §51 COMPLETO (A + B).**

Ventaja inusual: **el tooling ya existe entero** — el servidor MCP es un envoltorio fino
(~200 líneas) sobre el binario `ray`. El bucle escribir→verificar→corregir convierte la
alucinación en iteración; los mensajes de error de raylang son idóneos (posicionados,
multi-error hasta 20 vía M33c, byte-idénticos). Es "el LSP para agentes" — encaja con la
prioridad DX (el tooling es parte del alcance).

| Tool MCP | Sobre qué | Qué le da al LLM |
|---|---|---|
| `ray_check(code)` | lex→parse→check (lo del LSP) | diagnósticos exactos con posición, hasta 20 errores — autocorrección sin ejecutar |
| `ray_run(code, stdin?)` | `ray run` (VM) | stdout + exit code — verificación conductual |
| `ray_test(code)` | runner `@test` | pasa/falla por test |
| `ray_fmt(code)` | `ray fmt` | código canónico |
| `ray_doc(symbol)` | raydoc/builtins | firma y doc — mata la alucinación de API |

**Seguridad**: `ray_run` ejecuta código arbitrario → correrlo con el **fuel** (M42.1) + límite
de heap ya existentes (exactamente el caso "embeber raylang confinado" para el que se
diseñaron).

**Fuera de alcance por ahora**: fine-tuning y eval-set formal (prematuro hasta medir cuánto
rinde A+B; si algún día, el eval reusa el runner `@test`: prompt → `.ray` → ¿compila/corre?).

## 52. UFCS interno de un módulo se rompe con el namespacing (bug latente del loader, jul 2026)

**Descubierto en G.2** (sesiones del framework): dentro de `packages/web/framework.ray`, `cors`
hacía `c.header_of(…)`/`r.status(204).header(…)` — llamadas UFCS a funciones del PROPIO módulo.
El sitio UFCS (`Call(Field)`) se resuelve en el **checker** por el nombre pelado (`header_of`)
contra el programa fusionado; pero el loader ya renombró la función a `web::framework::header_of`
y el **Resolver no reescribe los nombres de campo de un `Call(Field)`** (no puede sin tipos: no
distingue campo-de-struct de UFCS). Resultado: el sitio interno solo compila si la ENTRADA
casualmente trae el nombre pelado al programa (p. ej. `from web/framework import header_of`) —
**acoplamiento accidental a qué importa el consumidor**; el demo del framework importaba todo y
lo tapaba (los tests pasaban). Con un consumidor mínimo, error: `no field or function 'header_of'
applicable to web::framework::Ctx`.

**Mitigación aplicada (G.2)**: dentro de un módulo, las llamadas a funciones propias van
**libres** (`header_of(c, …)`, `text(res, …)`) — al ser `EIdent`, el Resolver las reescribe
siempre. Arreglados los 3 sitios de `framework.ray` (cors ×2, 405/404 ×2) con nota en el código.
Es la misma pauta ya documentada para el caso cross-módulo ("UFCS no cruza a módulos importados").

**Fix real ✅ HECHO (21 jul 2026, mismo día)**: el loader publica `Program.module_bands`
(inicio de banda → prefijo de funciones; las bandas disjuntas ya existían por L3) y el checker
resuelve el paso función-libre de UFCS en orden **builtin/local → `prefijo::nombre` por la banda
del sitio → pelado → alias from-import** (`module_local_fn` en `check_ufcs`; `name_is_callable`
absorbida). Semántica ganada: ámbito léxico real — con homónimas en módulo y entrada, cada sitio
usa la de SU módulo (cubre también privadas del módulo); archivo único sin bandas → idéntico a
antes. DESIGN §16 documenta el orden completo. Tests: 3 nuevos en `tests/modules_cli.rs` (repro
sin imports, prioridad módulo-vs-entrada con directorio, fallback al prelude). Alternativa
descartada: que el Resolver reescriba nombres de `Call(Field)` (rompería campo-de-struct
homónimo, que gana por diseño). La regla de estilo para paquetes ya no es necesaria (las
llamadas libres de framework.ray se conservan — equivalentes y válidas). **Diferido**: el espejo
selfhost no conoce módulos con namespacing (su loader M14.7 es más simple) → fuera del corpus.

---

## 53. Ejecución de comandos del SO — ✅ EJECUTADA como M100 (jul 2026)

Lanzar procesos del sistema (`git`, `ffmpeg`, `rustc`) desde raylang. Se diseñó a fondo en una
sesión de julio de 2026, se difirió, se revisó (§53.7) y finalmente **se construyó**: el contrato
v1 (§53.8) y el streaming v2 (§53.9) están **ejecutados** y son hoy `std/process` (crónica en
DESIGN §89, superficie en REFERENCE.md §10). Lo que sigue es el registro del diseño y de cómo
llegó a fijarse — incluidas las conclusiones que la segunda mirada invirtió.

### 53.1 Por qué se aparca

- **No hay demanda.** Cero entradas previas en este archivo; ningún paquete ni ejemplo bloqueado.
  En un backlog que clasifica hasta PTY, mirrors del registro y namespaces con dueño, la ausencia
  es evidencia, no descuido.
- **Hay válvula de escape.** El FFI con ABI C (M41, `dlopen`/`dlsym`) permite declarar `system()` o
  `posix_spawn` como `extern` hoy mismo. Es incómodo a propósito: si alguien se toma esa molestia,
  aparece la demanda que ahora falta.
- **Calendario.** M44 (distribución) es el único hito que queda para la 1.0, y **M34 ya congeló la
  API con semver**. Meter `exec` ahora congela superficie recién nacida y sin uso. La API de
  procesos es de las que nadie acierta a la primera: Python tardó quince años en llegar a
  `subprocess.run` y arrastra `os.system`/`popen`/`call`/`check_output`; Node lleva
  `spawn`/`exec`/`execFile`/`fork` con sus variantes `Sync` como verruga permanente. Ninguno pudo
  quitarlo después.
- **El self-hosting NO la pide.** `selfhost/` es el **front-end** (lexer/parser/checker/compiler/
  interpreter/loader) y nada de eso lanza procesos. Quien sí lo haría es la *toolchain* (`ray
  publish`→`git`, `ray build --native`→`rustc`/`cargo`, `ray dev`→se relanza a sí mismo), pero
  self-hostear el CLI no es objetivo declarado.

**Qué la reabre** (cualquiera de las tres): un servicio real en raylang que lo necesite · decidir
self-hostear la toolchain, no solo el front-end · alguien que llegue con el FFI puesto y la queja
de que es intragable.

### 53.2 La restricción que manda el diseño: TRES motores

raylang corre en **intérprete** (oráculo secuencial), **VM** (producto) y **nativo transpilado**,
con paridad byte a byte exigida. El propio código ya trazó la línea que decide el reparto:

> `"concurrency (spawn/channel/send/recv/join/scope/select) requires the VM; the interpreter is
> only the sequential oracle"` — `src/interpreter.rs`

| Capa | Motores | Por qué |
|---|---|---|
| `run()` — bloqueante, captura acotada | los **tres** | llamada secuencial; el oráculo la valida |
| streaming por canales | **solo VM** | necesita aparcar fibras; mismo precedente que `spawn` |

**Empezar por lo bloqueante.** Si se empieza por el streaming, el 90% de los casos de uso se queda
sin oráculo de desarrollo.

### 53.3 La API

```rust
enum Exit { Code(int), Signal(int) }

struct Output { exit: Exit, stdout: bytes, stderr: bytes, truncated: bool }
```

- **`Exit` es un enum, no un int.** El lenguaje tiene `enum`+`match`; aplanar una muerte por señal
  a `128+sig` es la convención del shell, no una verdad, y aquí no cuesta nada evitarla.
- **Salir con código ≠ error.** El `Result` distingue *no se pudo lanzar* (ENOENT/EACCES) de *lanzó
  y terminó*; que `grep` devuelva 1 es un dato. Norte del proyecto (DESIGN §0: errores como
  valores). Encima, un `check()` para el caso ergonómico.
- **`bytes`, no `string`.** El tipo ya existe (`Type::Bytes`, M16.1a). Un nombre de fichero POSIX es
  cualquier secuencia de octetos sin NUL; forzar UTF-8 en el borde es una mentira que explota tarde.
- **Tope de salida por defecto** (~16 MB) con `truncated: bool`. raylang apunta a servidores: ese
  `run()` acabará ejecutándose con input semi-controlado, y un `Vec` sin límite es vía de OOM.
- **Sin shell, ni siquiera opt-in en v1.** Quien quiera una tubería escribe `run("sh", ["-c", …])`
  explícitamente — honesto y visible en el código.
- **Streaming (v2, solo-VM): un `Channel<bytes>` ACOTADO**, no un tipo nuevo de concurrencia. El
  `send` que bloquea con el canal lleno **es** la contrapresión, y se propaga sola al pipe y de ahí
  al hijo. El orden causal ("el estado siempre tras todos los datos") sale **estructural**: el canal
  cierra en EOF → `recv` da `None` → entonces `join`. No hay que prometerlo en la spec.
- Intercalar stdout/stderr en orden real exige `dup2` de ambos al MISMO pipe (modo `Merge`
  explícito). Mezclar dos canales en userspace da orden arbitrario: los buffers del kernel son
  independientes.

### 53.4 Auditoría CLOEXEC — HECHA (27 jul 2026)

Se auditó **todo sitio del proyecto que crea un fd fuera de `std`** (que sí pone CLOEXEC por
defecto). Resultado: **dos fds sin CLOEXEC, ambos nuestros, ambos corregidos**; el resto limpio.

| Sitio | Veredicto |
|---|---|
| **Self-pipe de señales** (`builtins.rs`, M88.1) | ❌ **FUGA** → corregida. `pipe(2)` crea los fds sin `FD_CLOEXEC` y el código solo llamaba a `F_SETFL` (flags de ESTADO: `O_NONBLOCK`), nunca a `F_SETFD` (flags del DESCRIPTOR). Fix: `fcntl(fd, F_SETFD, FD_CLOEXEC)` en ambos extremos (`pipe2` sería atómico pero no existe en macOS) |
| **`epoll_create1(0)`** (`poll.rs`, M17) | ❌ **FUGA** (Linux) → corregida con `EPOLL_CLOEXEC`. Ventana estrecha (el epoll nace y muere dentro de `wait`), pero el flag es gratis |
| **`kqueue()`** (`poll.rs`) | ✅ limpio **por construcción**: kqueue(2) garantiza que el descriptor NO se hereda por `fork` |
| **SQLite** (`rusqlite`/`libsqlite3-sys` bundled) | ✅ limpio, verificado en la fuente vendorizada: `robust_open` usa `osOpen(z, f\|O_CLOEXEC, m2)` con fallback a `FD_CLOEXEC` por `fcntl` |
| **`ray dev`: `pre_exec`+`dup2` al fd 3** (`cli.rs`, M92.3) | ✅ **correcto**. El `fcntl(F_SETFD, 0)` que limpia CLOEXEC corre DENTRO de `pre_exec` — o sea en el hijo, tras el `fork` y antes del `exec` — así que el fd del supervisor conserva su CLOEXEC. La herencia es deliberada y acotada al hijo |
| **Sockets / ficheros / handles** (`std::net`, `std::fs`) | ✅ limpio: Rust pone CLOEXEC al crear |
| **FFI (`dlopen`/`dlsym`)** | ✅ sin fds propios. Lo que abra una función foránea queda fuera de nuestro control — documentado, no auditable |

**Exposición real HOY: ninguna.** Las dos fugas eran **latentes**, no vivas: los únicos `exec` del
proyecto son de nivel CLI (`git` desde `deps.rs`, `rustc`/`cargo` desde `build --native`, el
re-lanzamiento de `ray` en `mcp.rs` y `dev`), y ninguno de esos procesos sostiene el self-pipe (lo
crea la VM, que no lanza procesos) ni un epoll. El supervisor de `ray dev` tiene su propio handler
de señales **sin** self-pipe (reenvía SIGTERM al hijo directamente). Se corrigieron igual: el día
que exista `exec` habrían sido fugas silenciosas, y un hijo con el extremo de ESCRITURA del
self-pipe abierto impide para siempre el EOF de ese pipe.

**✅ HECHO (M163, DESIGN §156)** — la condición «cuando llegue `exec`» se cumplió con M100 y `adopt_or_bind` re-pone `FD_CLOEXEC` tras `from_raw_fd`. Texto original: el hijo de `ray dev` adopta el listener en el fd 3 con
`from_raw_fd`, y ese fd tiene `FD_CLOEXEC` a 0 **dentro del hijo** (necesario para que sobreviva al
exec). Si ese programa llegara a lanzar procesos, heredarían el socket de escucha → hay que
re-poner CLOEXEC tras la adopción en `tcp_listen`.

**No verificado**: el camino de `epoll` no se compiló (no hay target de Linux instalado en la
máquina de desarrollo); el cambio es un `const` + su paso como argumento, y lo cubre el CI.

### 53.5 Implementación, cuando toque

- **El bloqueo del pool es el problema propio de raylang.** Desde M38 el scheduler es multicore por
  defecto con `available_parallelism()` hilos: un `run()` bloqueante dentro de una fibra secuestra
  un hilo del pool, y ocho concurrentes lo dejan seco. Ningún runtime single-threaded tiene este
  problema. Solución sin maquinaria nueva: **aparcar la fibra en los fds del hijo** vía `src/poll.rs`
  (M17) — donde `IoParked` **ya lleva `deadline`**, así que los timeouts no son código nuevo. En
  intérprete y nativo, bloquear está bien (el intérprete no tiene fibras; el nativo tiene hilos).
- **SIGCHLD por self-pipe, reusando M88.1**, no `pidfd`/`EVFILT_PROC`. El patrón ya está en el árbol
  y probado (handler async-signal-safe → pipe → fd registrado en el mismo `poll::wait` que los
  sockets). Objeción previsible ("secuestra la señal globalmente"): el proyecto **ya** secuestra
  SIGTERM y SIGINT. Además `poll::wait()` toma y devuelve **fds** con `EVFILT_READ`/`WRITE` fijos, y
  `EVFILT_PROC` identifica por *pid* → no cabe en esa firma sin ensancharla.
- **Feature de Cargo, no sistema de permisos.** raylang no tiene capabilities y no conviene
  inventarlas aquí: tiene el precedente de `sqlite`/`net-tls`/`ffi` (arco M89), donde el binario slim
  da un `Err` claro. "Este binario no puede lanzar procesos" verificable por ausencia de código es
  más fuerte que un flag de runtime.
- **Reparto por tiers** (política de DESIGN §53): el primitivo es **builtin** (syscalls del host + impl en el
  transpilador nativo), el builder y la ergonomía van en **`std/process` escrito en raylang**.
- **Grupos de proceso desde el día uno**, aunque parezcan prematuros: en cuanto exista `timeout`,
  matar solo al PID directo deja vivos a los nietos de un `sh -c "a | b"`, y añadirlo después
  **cambia la semántica** de programas ya escritos. Escalera de apagado: cerrar stdin (deja hacer
  flush) → SIGTERM al grupo → SIGKILL al grupo.
- **Fuera de v1**: PTY (subsistema propio: cambia el buffering de los hijos), Windows (el CI compila
  `ray` para Windows → ahí `run` da un `Err` honesto, precedente de `packages/tz`), y cualquier
  abstracción de supervisión de procesos (`Task<T>` + `Channel` ya cubren lo que haría falta).

### 53.6 Orden de ataque, si se reabre

**(0)** auditoría CLOEXEC (independiente, hacer ya) · **(1)** SIGCHLD por self-pipe sobre M88.1 ·
**(2)** `run()` + `std/process` en los tres motores con golden VM≡nativo · **(3)** streaming sobre
canal acotado, solo-VM.

### 53.7 SEGUNDA MIRADA (28 jul 2026, post-arco de fibras) — dos conclusiones se INVIERTEN

Releído con ojos frescos tras cerrar el arco de concurrencia nativa (fibras M:N por default en el
nativo, #71-#79). Los pilares de API del §53.3 SOBREVIVEN enteros (Exit como enum, bytes, tope de
salida, sin shell, salir-con-código ≠ error, grupos de proceso desde el día uno). Pero la
restricción que ORGANIZABA el diseño — la asimetría VM-fibras / nativo-hilos — ya no existe, y
con ella caen dos conclusiones y aparecen cuatro piezas nuevas.

**Lo que se invierte:**

1. **"En el nativo, bloquear está bien (tiene hilos)" — FALSO hoy, y al revés.** El nativo tiene
   14 workers FIJOS: un `run()` bloqueante dentro de una fibra secuestra un worker, y 14
   shell-outs concurrentes congelan el binario entero (la lección del livelock de connects, ya
   pagada). `run()` DEBE aparcar la fibra también en el nativo. La buena noticia: la maquinaria
   ya existe y está en producción — pipes del hijo son fds → `wait_readable` del reactor;
   timeout → `wait_readable_timeout` (deadline en el park); espera de salida → pulso del
   self-pipe de SIGCHLD como fd + `waitpid(pid, WNOHANG)` en bucle (el despertar-de-todos del
   reactor es spurious-safe por diseño). Coste de implementación: una fracción del que el §53
   presupuestaba, porque el arco ya construyó el 80%.
2. **"Streaming solo-VM" — OBSOLETO.** La razón era la asimetría de motores. Hoy ambos motores de
   producto tienen fibras: el streaming por `Channel<bytes>` acotado va a **VM + nativo con
   paridad byte a byte** (el intérprete lo rechaza con su mensaje propio, precedente exacto de
   `spawn`). El 100% de la feature queda bajo oráculo o bajo paridad-entre-productos.

**Lo nuevo que la mirada fresca añade (no estaba en el §53):**

3. **`Command::process_group(0)` de Rust std (estable), no `pre_exec`.** Verificado en esta
   máquina: crea el grupo del hijo SIN closure `pre_exec`. Importa el doble ahora: el binario
   nativo es un proceso de 14+ hilos con mimalloc — un `fork` con `pre_exec` solo puede ejecutar
   código async-signal-safe entre fork y exec (un lock del asignador tomado por otro hilo =
   deadlock del hijo), y evitar `pre_exec` deja a std usar su camino `posix_spawn` (más rápido y
   sin esa clase de bug entera). La escalera de apagado del §53.5 (stdin → TERM al grupo → KILL
   al grupo) queda igual, pero su mecanismo de creación de grupo es este.
4. **stdin = /dev/null por defecto.** El §53 no lo decía. Un hijo que hereda el stdin del
   servidor puede colgarse leyéndolo (o leer lo que no debe). `.stdin(bytes)` escribe y cierra;
   heredar jamás. Es la opción moderna-y-segura para un lenguaje de servidores.
5. **Cosecha de zombis sin destructores.** raylang no tiene drop: en v1, `run()` SIEMPRE cosecha
   (incluso tras timeout: escalera + `waitpid` final). En v2 (streaming), el `Proc` es un hijo de
   scope como las `Task` (M97.1: consumido-o-cosechado-al-cerrar-el-scope) — la cancelación
   estructural del scope dispara la escalera de apagado. Eso es concurrencia estructurada DE
   PROCESOS, que ni Go ni Python ofrecen de serie: la ventaja de diseñar esto DESPUÉS del arco.
6. **El pulso de 10 ms ya existe** (F3, WaitList): la espera de salida del hijo hereda gratis la
   cadencia de cancelación cooperativa (H21-N3) — una fibra esperando un hijo y cancelada por su
   scope nota la cancelación en ≤10 ms y ejecuta la escalera. En el diseño del §53 esto habría
   sido código nuevo.

**Lo que NO cambia:** la cautela de API del §53.1 (nadie acierta una API de procesos a la
primera; M34 congeló con semver) sigue siendo el mejor argumento para una v1 MÍNIMA: `run()` +
builder acotado, streaming detrás, PTY jamás en v1. Y el reparto por tiers (primitivo builtin,
ergonomía en `std/process` raylang) sigue intacto. La feature de Cargo como gating también —
con un matiz nuevo: exec no trae NINGÚN crate (std::process basta), así que la exclusión es
puramente de política ("este binario no puede lanzar procesos"), igual de verificable.

**Demanda:** el disparador del §53.1 era "un servicio real que lo necesite / que el dueño
reabra el tema". Este apartado existe porque se reabrió. El hueco además cambió de naturaleza:
con el arco cerrado, raylang se posiciona como lenguaje de SERVICIOS de producción (92-93% de
hyper/axum), y los servicios reales lanzan procesos (git, ffmpeg, migraciones, backups).

### 53.8 CONTRATO de la v1 (fijado 28 jul 2026, aprobado por el dueño) — **v1 EJECUTADA**

> **Estado (28 jul 2026)**: el punto (1) del orden de ataque está COMPLETO (fases 1a–1d, rama
> `feat/process-exec-v1`; crónica en DESIGN.md §89): primitivo en `ray_runtime::process`, builtin
> `__run` en los tres motores, `std/process` con la superficie exacta de abajo, golden triple
> automatizado. Interinato consciente: VM y nativo bloquean el hilo del worker durante `run()`
> (como SQLite) — el aparcado de la fibra necesita un park multi-fd que aún no existe; es la
> siguiente fase de M100. El punto (2) (streaming v2) se ejecutó después (§53.9) y la v3 (§53.10) también.

Superficie EXACTA. Dos entradas y nada más; `stream()` llega en v2. Cada línea esquiva un error
documentado de otro lenguaje (tabla al final).

```rust
enum Exit { Code(int), Signal(int) }

struct Output {
    exit: Exit,
    stdout: bytes,
    stderr: bytes,
    timed_out: bool,   // la escalera actuó; exit será Signal(15|9)
    truncated: bool,   // se alcanzó max_output; lo capturado es el PREFIJO
}

// (1) El caso del 90 %:
process.run(program: string, args: [string]) -> Result<Output, string>

// (2) El builder, para todo lo demás:
process.cmd(program: string, args: [string]) -> Cmd
Cmd.dir(path: string) -> Cmd
Cmd.env(key: string, value: string) -> Cmd
Cmd.env_clear() -> Cmd
Cmd.stdin(data: bytes) -> Cmd          // se escribe y SE CIERRA
Cmd.timeout_ms(ms: int) -> Cmd
Cmd.max_output(bytes: int) -> Cmd      // default ~16 MB
Cmd.merge_output() -> Cmd              // dup2 al MISMO pipe → orden real del kernel
Cmd.run() -> Result<Output, string>
```

**Invariantes del contrato** (lo que el `Result`/los campos PROMETEN):

- `Err` significa **no se pudo lanzar** (ENOENT/EACCES/dir inválido). Un hijo que corrió y salió
  siempre es `Ok`, aunque su código sea ≠ 0 o muriera por señal.
- **Sin shell**, ni opt-in: `argv` tipado. Una tubería se escribe `run("sh", ["-c", …])`, visible.
- **stdin = `/dev/null`** si no se llama a `.stdin(…)`. Heredar el stdin del proceso: NUNCA.
- **Ambos pipes se drenan concurrentemente** aparcando fibras (VM y nativo) o con `poll(2)` en el
  intérprete → el deadlock clásico "wait antes de leer" es imposible por construcción; el usuario
  no ordena nada.
- **Timeout ⇒ NO es `Err`**: `timed_out: true` con el `Output` PARCIAL (diagnóstico con los datos).
  La escalera es: cerrar stdin → `SIGTERM` al **grupo** → margen → `SIGKILL` al **grupo**.
- **El grupo se crea con `Command::process_group(0)` de std** (sin `pre_exec`: en un proceso de
  14 hilos con mimalloc, el código entre `fork` y `exec` debe ser async-signal-safe).
- **`run()` SIEMPRE cosecha** (raylang no tiene destructores): también tras timeout.
- Salida capturada con **tope** y `truncated` explícito; nunca un `Vec` sin límite.
- `bytes` en todo el borde; decodificar es decisión del llamador (`from_utf8`).
- **Reparto por tiers**: primitivo `__run` builtin (host + transpilador), ergonomía en
  `std/process` escrito en raylang. Gating por `--without process` (política, no crate).

**v2 (fuera de este contrato, diseñado para no romperlo)**: `Cmd.stream() -> Proc` con
`Proc { out: Channel<bytes>, err: Channel<bytes> }` y `Proc.wait() -> Exit`; el canal ACOTADO es la
contrapresión; `Proc` es **hijo de scope** (cosechado o cancelado estructuralmente, como `Task`) →
concurrencia estructurada de procesos. VM **y nativo** (ambos tienen fibras), no solo-VM.

**Errores ajenos que cada decisión esquiva** (la razón de ser del contrato):

| Error histórico | Quién lo pagó | Decisión |
|---|---|---|
| Shell por defecto → inyección | `os.system`, `child_process.exec` | sin shell, ni opt-in |
| API multiplicada | Python `call/check_call/check_output/run/Popen`, Node `exec/execFile/spawn/fork`×`Sync` | dos entradas (+`stream` en v2) |
| `128+señal` aplana la muerte | POSIX shell y sus imitadores | `Exit` enum |
| Deadlock del pipe lleno | Go `cmd.Wait`, Python `Popen.wait` | drenaje concurrente; el usuario no ordena |
| Timeout ausente o añadido después | Python (13 años), Go (mata solo al hijo directo) | `timeout_ms` + escalera al GRUPO desde el día uno |
| Timeout = excepción que esconde el parcial | `subprocess.TimeoutExpired` | `timed_out` EN el Output |
| Captura sin límite → OOM | Rust `output()`, Python | tope + `truncated` |
| `maxBuffer` mata en silencio | Node | trunca y lo DICE |
| Texto forzado en el borde | Python 2/3, encodings de Node | `bytes` siempre |
| Exit ≠ 0 como excepción | `check_output`, `execSync` | salir con código no es error |
| stdin heredado → hijo colgado | casi todos | `/dev/null` por defecto |
| fds del padre filtrados | clásico universal | CLOEXEC auditado (§53.4) |
| `fork` en multihilo → deadlock del asignador | cualquiera con `pre_exec` | `process_group(0)`, sin `pre_exec` |
| Zombis sin `wait` | C, Node `detached` | `run()` cosecha; v2: hijo de scope |
| stdout/stderr con orden inventado | quien fusiona en userspace | `merge_output()` = un pipe (`dup2`) |

**Orden de ataque revisado** (sustituye al del §53.6):
**(1)** `run()` en los tres motores — interp bloquea (oráculo), VM y nativo APARCAN la fibra;
`Exit`/`Output`, tope, timeout con escalera, `process_group(0)`, stdin=/dev/null; golden
intérprete≡VM≡nativo (comandos deterministas: `sh -c 'echo hi; exit 3'`, muerte por señal) ·
**(2)** streaming VM+NATIVO por `Channel<bytes>` acotado (modo `Merge` incluido) con paridad
entre productos; `Proc` como hijo de scope · **(3)** menores: `env_clear`, Windows honesto,
rlimits si alguien los pide.

### 53.9 DISEÑO de la v2 (streaming), fijado 29 jul 2026 — **EJECUTADA COMPLETA** (fases 2a–2e,
29 jul; crónica en DESIGN §89 — la 2e resultó NO invasiva: kill-list en ScopeFrame en la VM y el
trait __RayScopeChild reutilizado en el nativo)

La superficie ya estaba en el contrato (§53.8): `Cmd.stream() -> Proc` con
`Proc { out: Channel<bytes>, err: Channel<bytes> }` y `Proc.wait() -> Exit`; canal ACOTADO =
contrapresión; `Proc` hijo de scope. Lo que se fija aquí es el CÓMO, tras auditar la maquinaria:

**La decisión central: las BOMBAS se escriben EN raylang.** `stream()` (en `std/process`) spawnea
una fibra por flujo que hace `loop { read(handle) → send(canal) }` y cierra el canal en EOF. Todo
lo difícil ya existe y se reusa tal cual:

- **Contrapresión**: `send` sobre `Channel.bounded(n)` lleno APARCA la fibra de la bomba
  (`vm/mod.rs` ChanSend / `__RayChan` nativo con cap) → la bomba deja de leer → el pipe del SO se
  llena → el hijo se bloquea en su write. La cadena entera es el diseño; no hay código nuevo.
- **Aparcado por fd**: la lectura no-bloqueante de un pipe aparca la fibra igual que un socket
  (VM: `IoParked` es fd+deadline, `poll::wait` acepta cualquier fd; nativo: `wait_readable`).
  **El interinato del "park multi-fd" de la v1 se DISUELVE**: cada bomba espera UN fd.
- **Estructura**: las bombas son `spawn` ordinarios → hijas del scope del llamador (join implícito
  en `ScopeEnd`, canceladas si una hermana falla). El precedente de `spawn` dentro de la std es
  `std/kv.share` (actor) y el webserver.

**Host nuevo, mínimo** (por motor: registro de la VM en `builtins.rs` + su gemelo emitido del
nativo, como se hizo con Udp/Sqlite):

1. Variante **`OpenHandle::Pipe(File)`** + brazo en `raw_fd` + brazo en la lectura no-bloqueante
   (reusa el camino de `__socket_read_bytes`; `close(h)` genérico ya funciona).
2. **`__proc_spawn(program, args, dir, env, env_clear, stdin, has_stdin, merge) -> [bytes]`**:
   lanza (mismo `Command` de la v1: process_group, /dev/null, merge por dup) y devuelve
   `[b"ok", pid, h_out, h_err]` con los pipes YA no-bloqueantes y registrados (con merge, h_err
   es -1 y el canal `err` nace cerrado). El stdin sigue siendo escribir-y-cerrar en el spawn
   (misma limitación documentada que la v1; un stdin por canal sería v3).
3. **`__proc_try_wait(pid) -> [bytes]`**: `waitpid(WNOHANG)` → `[b"running"]` o
   `[b"code"|b"signal", valor]`. `Proc.wait()` en raylang: bucle try_wait + `time.sleep(2)`
   (cooperativo en ambos motores). En el camino feliz no itera: se llama tras drenar los canales,
   y EOF de ambos pipes ≈ el hijo ya salió.
4. **`__proc_kill(pid) -> unit`**: SIGTERM/SIGKILL al GRUPO (para timeout/cancelación).

**Reparto de opciones del builder**: `stream()` honra `dir/env/env_clear/stdin/merge_output`.
`max_output` NO aplica (la contrapresión del canal ES el tope) y `timeout_ms` NO aplica en v2
(el llamador compone: `deadline` de std/resilience + `kill()`); documentado en el módulo.

**Cosecha y cancelación estructural, por fases**: la fase base entrega `Proc.wait()` explícito +
las bombas como hijas de scope (el scope no termina con bombas vivas). La cancelación que MATA al
grupo del hijo (hermana falla → `__proc_kill` + cosecha) necesita un gancho de host en
`cancel_task` — va en fase propia y si resulta invasiva se documenta como pendiente (el zombi es
finito: se cosecha al morir el programa).

**Intérprete**: fuera, como todo spawn/canal (mensaje limpio ya existente); el oráculo de la v2 es
VM≡nativo (golden con los mismos comandos deterministas de la v1).

**Orden de ataque v2**: **(2a)** host: `OpenHandle::Pipe` + `__proc_spawn`/`__proc_try_wait`/
`__proc_kill` en VM (+ tests unitarios) · **(2b)** `std/process.stream()` + `Proc` + bombas en
raylang; ejemplo determinista · **(2c)** gemelo nativo (registro emitido + helpers `__ray_proc_*`)
· **(2d)** golden VM≡nativo + docs (MANUAL/REFERENCIA/llms.txt/DESIGN) · **(2e)** cancelación
estructural con kill al grupo, si el gancho no es invasivo.

### 53.10 DISEÑO de la v3 (stdin escribible sobre un hijo VIVO), fijado 21 ago 2026 — impacto: MEDIO — ✅ EJECUTADA como M100 v3 (DESIGN §106: `Proc.write`/`close_stdin`, `stdin_pipe`)

**El caso real que lo desbloquea** (el criterio de promoción de este archivo): un **cliente MCP**
escrito en raylang. Un servidor MCP por stdio es un hijo JSON-RPC **vivo**: se le escriben
peticiones y se leen respuestas indefinidamente. Hoy es **imposible** — `spawn_streamed` crea el
pipe de stdin solo con `.stdin(bytes)`, lo escribe ENTERO y lo cierra antes de devolver (el hijo
ve EOF), `Proc` expone solo `out`/`err`, y `write_handle` rechaza los handles de proceso
(`src/builtins.rs`: "un stdin por canal sería v3"). No es un caso periférico: cliente MCP,
cliente LSP, drivers de REPL y toda herramienta interactiva caen en el mismo hueco.

**Superficie** (métodos, NO un canal — corrección sobre la nota original de v2): un canal es
simétrico y bonito (`send(p.stdin, b)`), pero **se traga los errores**: si el hijo muere a mitad
de sesión, un `send` a un canal no tiene dónde decir EPIPE, y para un cliente MCP ese es EL error
que importa. El norte del lenguaje es errores como valores →

- `Cmd.stdin_pipe()` — el stdin del hijo será un pipe ABIERTO (excluyente con `.stdin(data)`, que
  sigue siendo escribir-y-cerrar). Sin ninguno de los dos, `/dev/null` (invariante intacto: jamás
  se hereda el stdin del padre).
- `Proc.write(data: bytes) -> Result<int, string>` — escribe TODO el dato (EPIPE = el hijo cerró
  o murió → `Err`, visible).
- `Proc.close_stdin()` — el EOF explícito es parte del protocolo de muchos hijos (`sort`, `wc`),
  así que es superficie, no un efecto colateral del `Drop`.

**Implementación** (la fontanería está al 90 %; el cambio es *no cerrar* el pipe):
`RunOpts.stdin_open` + `SpawnedChild.stdin` (extremo de escritura, NO-bloqueante) ·
`OpenHandle::PipeW` en el registro (`close(h)` ya lo cierra → EOF gratis) · `__proc_write`
**reusa el opcode `SocketWriteBytes`** (como `__proc_read` reusa `SocketReadBytes`: cero opcodes
nuevos) → en la VM la contrapresión de un pipe lleno **reusa `park_write`** (aparcado por interés
de ESCRITURA, ya existente); en el nativo con fibras, `wait_writable` del reactor; el intérprete,
bloqueante.

**Invariantes que NO cambian**: sin shell, argv tipado, stdin nunca heredado, `Proc` sigue siendo
hijo de scope (un hijo con stdin abierto que nadie cierra muere con su scope, como hoy).

## 54. Carrera de builds nativos concurrentes del MISMO fuente (jul 2026, impacto: BAJO)

Dos `ray build --native` simultáneos del mismo archivo comparten el pkg de la caché Cargo (H14: el
nombre sale de la ruta canónica) → compiten por `~/.ray/native-cache/<profile>/<pkg>` y uno puede
copiar el binario mientras el otro lo reemplaza ("could not copy the binary"). Cazada al correr en
paralelo los dos corpus nativos (plano y `--fibers`), que compilan los mismos ejemplos; los tests
se serializaron con un mutex (`tests/native_corpus.rs`). El caso real (dos terminales/CI jobs
compilando el mismo fuente a la vez en una máquina) es raro y el fallo es ruidoso, no silencioso:
clasificación BAJO. Arreglo natural si se reabre: copiar con nombre temporal + rename atómico, o
un flock por pkg alrededor del `cargo build` + copia.

---

## 55. Constructores de tamaño — `kb`/`mb`/`gb` vía UFCS — ✅ EJECUTADA (jul 2026)

El hermano de los constructores de duración de `std/time` (DESIGN §91): `64.kb()` → bytes, como
funciones ordinarias vía UFCS, sin sintaxis nueva. Las dos decisiones que arrastraba, tomadas el
30 jul 2026: (1) **convención binaria `kb/mb/gb = 1024ⁿ`** documentada en grande (la lectura real
en código de sistemas: buffers, límites de memoria; se descartaron los nombres pedantes
`kib/mib/gib`); (2) **el hogar: `std/units`, PLANO** — sin submódulo `units/size` de arranque
(YAGNI: las duraciones ya viven en `std/time` y el catálogo realista de unidades restantes es
corto; un directorio con un único submódulo sería ceremonia). Si algún día llega otra familia
grande, entra como `std/units/<familia>` hermana o se reexporta al estilo `net/time` → `std/time`.
Vetos sintácticos anotados: ni el módulo ni un submódulo pueden llamarse `bytes` (palabra reservada
de tipo — `import ...bytes;` muere en el parser). Entregada junto a las duraciones (PR #98):
`std/units.ray` + `tests/units_cli.rs` (UFCS y forma calificada, ambos motores).

---

## 56. LSP: completion en posición de from-import — ✅ EJECUTADA (jul 2026)

Detectado al verificar `std/units`: tras `from std/M import ` el LSP devolvía `[]` — para TODOS
los módulos de la stdlib. El diagnóstico cambió al abrir el código: la feature YA existía (M45c,
`ImportCtx::Symbols`), pero `module_pub_symbols` resolvía el módulo **solo por disco**
(`resolve_module_path` + `read_to_string`) → los módulos **embebidos** (`std/…`, sin archivo fuera
del repo) devolvían `None` y la lista salía vacía. Era un BUG de resolución, no un hueco de
feature. Arreglo: helper `module_source` (stdlib embebida primero, disco después — el mismo orden
que el loader) usado en `module_pub_symbols`, en la clasificación de re-exports y en la de
from-imports del documento; además `loader::available_modules` ofrece también las rutas embebidas
(→ `from std/` completa `std/units` incluso en un buffer sin proyecto). El hueco picaba justo
donde más se escribe: la forma UFCS de los constructores de unidades exige el import sin
calificar. Tests: unitarios (`completion_of_from_import_symbols_of_embedded_std`,
`completion_of_module_path_includes_embedded_std`) + integración por protocolo real (`lsp_cli`).

**2ª tanda (mismo día): el 4º sitio.** Al probar el **signature help** con los constructores
apareció el mismo bug en `SigCtx::new` — el BFS del cierre de imports resolvía solo por disco →
las funciones de la stdlib embebida no tenían firma que mostrar (`units.kb(` y `64.kb(` daban
null). Mismo arreglo (`module_source` en el BFS); con él quedan alineados los CUATRO resolutores
de fuente de módulo del LSP. Test: `signature_help_of_embedded_std_functions` (calificada + UFCS
con receptor recortado).

---

## 57. Playground web: autocompletado e imports de la stdlib (jul 2026, impacto: BAJO — DX) — ✅ HECHA (imports de la stdlib vía el loader en `src/wasm.rs`; editor CodeMirror 6 + LSP real en wasm, `playground/editor/`)

Detectado al "probar el autocompletado en el playground": no existe — el editor es un `<textarea>`
plano (sin Monaco/CodeMirror ni puente con el LSP). Dos features separables, por orden de valor:
(1) **imports de la stdlib embebida**: el pipeline wasm es sin loader a propósito (un solo archivo,
núcleo), pero `stdlib::embedded` es puro (sin fs) — un merge mínimo de los `std/…` importados
haría funcionar `from std/time import seconds` en el navegador, donde hoy el from-import se ignora
en silencio y el error aparece en el USO (confuso); (2) **autocompletado**: exigiría un editor de
verdad (CodeMirror ~vendorizable) + exponer una función de completion del wasm (el LSP entero por
stdio no aplica en el navegador; la lógica de `lsp/features.rs` sí es reusable). Contexto: la
CADENA DE BUILD del playground se reparó en esta fecha (aHash/getrandom, handles de 32 bits, stub
de procesos — CHANGELOG, PR #102) y la guarda CI del target wasm quedó AÑADIDA (paso "Build wasm32
(playground)" en ci.yml + fila en PRODUCTION §4): lo pendiente de esta idea son solo las dos
features (imports de la stdlib embebida; autocompletado con editor de verdad).

---

## 58. Tests de producción: runner `@test` sobre el loader (jul 2026, impacto: ALTO — DX/producción) — arco M101

Auditoría (30 jul 2026): `@test` era un runner de **un archivo** heredado del self-hosting (M13.2) —
insuficiente para un proyecto real. Hallazgos, por severidad:

1. **El runner no pasaba por el loader** (`test_runner::run` lexeaba el fuente crudo): un archivo de
   tests con `import` fallaba con `name 'math' not declared` mientras `ray run` lo resolvía. Solo se
   podía testear código del mismo archivo → invalida el caso central (testear tus módulos, o usar
   `import std/...` en un test). **La brecha nº 1.**
2. **Sin descubrimiento a nivel proyecto**: un archivo por invocación; nada de barrer los módulos del
   proyecto ni una convención `tests/`.
3. **Exit code = `failures & 0xFF`**: 256 fallos → exit 0 → CI en verde (y >125 colisiona con los
   códigos de señal del shell).
4. **Fallos sin ubicación** (`assert_eq failed: 4 != 5`, sin archivo:línea) — contradice el principio
   "todo error reporta ubicación".
5. Coste O(n²) al escalar (re-check del programa completo por prueba) y faltan comodidades
   (`--list`, skip, should-panic, salida JUnit/JSON, paralelismo).

**Arco M101 (1–4; ejecutado):** el runner carga vía `loader::load_with_deps` (imports resuelven,
tests recolectados de TODOS los módulos fusionados con nombre calificado `math.t`, el main sintético
se construye como AST — un nombre global `math::t` no lexea — y esquiva la visibilidad `pub`
llamando por nombre global post-resolver); descubrimiento `tests/*.ray` como suites de integración
(cada una una entrada, con la raíz de `src/` como raíz extra de módulos); exit **0/1** (65/66 se
conservan); fallos con `at módulo:línea:col` (reposicionado al primer marco de usuario, estilo M79c)
y duración por prueba. **Diferido** (5): re-check incremental por prueba, `--list`/skip/should-panic,
salida machine-readable, ejecución paralela de la batería — a demanda cuando haya baterías grandes.

---

## 59. Diagnósticos de templates traducidos al `.ray.html` — ✅ EJECUTADA (jul 2026) — fase A2 de M102

Con M102 (templates compilados **en memoria** por el loader; DESIGN §93) el `.ray` generado ya no
existía en disco, pero un error de **tipos**/runtime dentro del módulo generado reportaba la línea
del generado, que el usuario no puede abrir. **Ejecutada el mismo día (30 jul)**: el loader guarda
por módulo-template su `TemplateOrigin` (fuente del `.ray.html` + line map de
`templ::generate_with_map`, el mismo que ya usaba el LSP), y `locate` — la vía única de
presentación de diagnósticos (CLI y test runner) — traduce línea, fuente y cursor: todo error de
un módulo-template (checker, runtime con traza, lex/parse del generado, imports de un include
roto) apunta a la línea real del template, a nivel de línea (col 1, subrayado completo — la
columna del generado no existe en el template). Detalle en DESIGN §93.

---

## 60. std/term + std/io — terminal real (ago 2026, impacto: MEDIO — runtime en ambos motores) — arco M107 ✅ COMPLETO (M107.0–.4; M107.5 sigue clasificado)

**El caso.** Construir una TUI real en raylang (raycode) hoy exige FFI a `getchar`, abrir
`/dev/stdout` en append para escribir sin salto, y `tput cols < /dev/tty` para el tamaño. Todo eso
son huecos de la stdlib, no del lenguaje. El arco los cierra con dos módulos (`std/io`, `std/term`)
sobre builtins, **sin FFI de usuario y sin dependencias nuevas**.

**Lo que el código ya tiene (y el plan aprovecha).** (a) La VM aparca fibras por fd en kqueue/epoll
(`IoParked` + patrón `SocketRead`: rebobinar ip, aparcar, re-ejecutar) — una lectura de stdin que
aparca NO pide `extern blocking` ni bloquea la VM. (b) El nativo expone `wait_readable(fd)` en
`ray_runtime::fibers`; sin fibras (`--without fibers`), un read bloqueante en su hilo es correcto.
(c) `signals()` ya existe TAMBIÉN en el nativo (`__ray_signals`, self-pipe) — la doc "VM only" está
rancia; añadir SIGWINCH (28 en macOS y Linux) es pequeño. (d) `IoParked` ya tiene `deadline`
(M56.4) → lectura con timeout gratis.

**Fases (un PR cada una, en este orden):**

- ✅ **M107.0 — bug: `unit` escrito en posición de tipo.** No hay token de tipo `unit`
  (`parse_type_inner`): `-> unit` llega como `Struct("unit")` y `resolve_type`
  (`checker/core.rs:1164`) no lo mapea → `extern fn free(p: ptr) -> unit` se rechaza con un mensaje
  que lo da por válido, y `fn f() -> unit` tampoco compila. SPEC lista `unit` entre los tipos → bug
  de implementación. Fix: `Struct("unit", [])` → `Type::Unit` en `resolve_type`, **en tándem con el
  espejo `selfhost/checker.ray`** y tests en ambos.
- ✅ **M107.1 — `std/io`: escribir sin salto + flush.** Builtins `__stdout_write(s)`,
  `__stderr_write(s)`, `__stdout_write_bytes(b)`, `__stdout_flush()` (convención `[string]`
  ok/err, como `__write_handle`); módulo `std/io` con `write/ewrite/write_bytes/flush ->
  Result`. Los cuatro consumidores del registro (checker/VM/interp/nativo) + entrada en
  `NATIVE_TRACKED_BUILTINS` con test que los EJECUTA (lección de los seis huecos).
- ✅ **M107.2 — lectura de stdin por bytes, que aparca.** `__stdin_read(max) -> bytes` (`b""` = EOF) y
  `__stdin_read_timeout(max, ms) -> [bytes]`. VM: patrón `SocketRead` sobre fd 0 — aparcar hasta
  readiness y LEER DESPUÉS (sin `O_NONBLOCK`: stdin comparte la open file description con el shell
  padre; volteársela sería grosero). Un solo lector a la vez (documentado). Interp: read bloqueante
  (oráculo M:1, correcto). Nativo: `wait_readable(0)` + read; sin fibras, read directo. wasm: error
  limpio. **El test que importa**: hijo con stdin=pipe alimentado con retardo; una fibra ticker
  imprime mientras main espera el byte → los ticks salen ANTES del byte (prueba el aparcamiento
  real), y paridad nativa del mismo programa.
- ✅ **M107.3 — `std/term`.** Builtins `__term_is_tty(fd)`, `__term_size() -> [int]` ([] si no tty;
  `ioctl(TIOCGWINSZ)` sobre `/dev/tty` con fallback a fd 1) y `__term_raw_on()/__term_raw_off()`
  (termios guardado en static; equivalente de `cfmakeraw` a mano). **Cero deps**: `extern "C"`
  declarados a mano (patrón `src/poll.rs`), structs termios `repr(C)` por SO (macOS ≠ Linux) →
  inventario de `unsafe` en SECURITY.md. Módulo: `is_tty()`, `size() -> Option<(int, int)>`,
  `raw(f: fn() -> T) -> Result<T, string>` (enciende, corre `f` bajo `try_call`, restaura SIEMPRE;
  red de seguridad extra: restaurar al salir la VM/binario y en el panic hook; `kill -9` queda
  documentado → `reset`), y `read_key() -> Option<Key>` con
  `enum Key { Char(char), Enter, Tab, Backspace, Esc, Up, Down, Left, Right, Home, End, PageUp,
  PageDown, Delete, Ctrl(char), F(int) }` — decodificador de secuencias ESC + UTF-8 multibyte en
  **raylang puro** → testeable por `@test` alimentando bytes, sin tty. Ejemplo `examples/term/`
  (visor con repintado). CI sin tty: paths no-tty + decoder puro; termios = smoke manual.
- ✅ **M107.4 — SIGWINCH en `signals()`.** Añadir 28 al self-pipe de la VM y del nativo; corregir la
  doc rancia ("VM only"). Con esto: `select` sobre `signals()` + `term.size()` = re-maquetado al
  redimensionar.
- **M107.5 — Buffer mutable en la frontera FFI (CLASIFICAR, no ejecutar en este arco).** El
  síntoma (un `read(0, buf, 8)` C que "no escribe") es el modelo, no un bug: `bytes` es inmutable y
  compartido (`Rc<[u8]>`); que C escribiera ahí sería corrupción. El arreglo real es un tipo
  `Buffer` (objeto de heap mutable con storage estable, pasable como `void*`): SPEC + checker +
  ambos motores + nativo + interacción con heap-por-fibra (cruza `spawn` por copia, coherente).
  Impacto: MEDIO-ALTO. **No lo necesita std/term** (que va por builtins); lo necesitan APIs C con
  out-params. Milestone propio si el caso real aparece.

**Fuera del arco** (backlog aparte): streaming/chunked del cliente `http` — ✅ **EJECUTADO como
M108** (ago 2026): `net/http.stream*` + cliente `net/sse` (crónica en DESIGN §99).

**Docs por fase**: SPEC (superficie estable: módulos y builtins nuevos, SIGWINCH), REFERENCE +
MANUAL, CHANGELOG "Sin publicar", SECURITY.md (unsafe de termios/ioctl/isatty), DESIGN (crónica al
cerrar el arco).

## 61. Valores-función thread-safe en el nativo — fn dentro de un dato cruzando fibras (ago 2026, impacto: MEDIO-ALTO — solo backend nativo)

**El caso** (destapado por un programa real, ago 2026): un valor **con funciones dentro** (campo
`fn` de un struct, payload de enum, elemento de array/Map/tupla) que cruza una fibra —canal,
captura de `spawn`, `Task`—. **No es un hueco del lenguaje**: el checker no lo restringe (no hay
noción de "enviable") y la **VM lo soporta** — su modelo de closure es *índice de función +
upvalues* y `vm/transfer.rs` copia `Obj::Closure` en profundidad entre heaps (M38), verificado en
vivo. Es una **divergencia del backend nativo**, hoy degradada a fallo limpio y guiado:

- fn **suelta** capturada por `spawn` → error en transpilación ("cannot cross threads… yet"),
  salvo por la vía N5c (abajo) y, desde DESIGN §553 (ray-sublime #584), salvo la clausura local
  inmutable `let f = fn(…) { … };`, que se reconstruye dentro de la fibra.
- fn **dentro de un compuesto** que cruza → el conversor `__to_send_N` del tipo entero se emite
  como stub que **panica en runtime** ("value of a type holding functions cannot cross a thread
  boundary… rebuild it inside the fiber").

**Lo que SÍ está resuelto** (H21-N5c): un **parámetro** de tipo fn que atraviesa un `spawn`
(directa o transitivamente, punto fijo sobre el grafo de llamadas) se emite como genérico Rust
(`__F: Fn + Send + Sync + Clone`) — así corre el patrón webserver completo en nativo. Lo que
falta es la fn **almacenada en un dato**.

**Por qué es un proyecto propio y no un fleco** (`docs/transpilador-nativo.md`, "modelo de
concurrencia thread-safe"): en el nativo una closure es una closure de Rust tras `Rc<dyn Fn>`
(no-`Send`), y en el punto de cruce el tipo `fn(int)->int` ya está **borrado** — no dice qué
closure es ni qué capturó, así que no hay reconstrucción genérica posible al otro lado. Dos vías:

1. **Repr thread-safe universal**: toda fn-valor pasa a `Arc<dyn Fn + Send + Sync>` con capturas
   copiables. Coste: cambio de repr pervasivo + posible impacto en los caminos calientes de
   closures (medir; el contrato de PERFORMANCE manda).
2. **Defuncionalización en el cruce**: replicar el modelo índice+upvalues de la VM — un registro
   de constructores de closures (id de forma + capturas convertidas a `__RaySend`) y un caso
   `Type::Fn` en el árbol de conversión. Más quirúrgico, pero exige rastrear qué closures pueden
   llegar a cada sitio de cruce (análisis estático o tabla global de formas).

**Semántica ya fijada** (no re-decidir): lo que cruza se **copia** (heap aislado M38); las
capturas mutables se re-crean como celdas locales → mutación aislada, como la VM y como ya hace
N5c con los params genéricos.

**Interacciones**: el contrato byte-idéntico VM≡nativo de PRODUCTION.md (esta es hoy su excepción
documentada); `web/framework` (`listen_app` existe precisamente como workaround: reconstruir el
valor dentro de la fibra); si algún día hay serialización de closures (no planeada), compartiría
la defuncionalización. **Workaround vigente**: reconstruir el valor con funciones dentro de la
fibra receptora (pasar los DATOS y rehacer las fns allí).

## 62. Acuerdo de claves — X25519/ECDH + HKDF en std/crypto — ✅ EJECUTADA como M114 (ago 2026, impacto: ALTO — superficie estable de cripto, dependencia nueva)

**El caso** (reporte de un usuario construyendo un p2p tipo IRC, ago 2026): `std/crypto` tiene
**identidad** (Ed25519) y **cifrado autenticado** (ChaCha20-Poly1305), pero **no tiene con qué
acordar la clave**. Sin X25519 no hay secreto compartido, así que las dos piezas que sí están no
se pueden unir: el usuario solo puede cifrar con claves precompartidas fuera de banda.

Un canal cifrado entre pares necesita **cuatro** piezas; hoy hay dos:

| pieza | primitiva | estado |
|---|---|---|
| identidad / autenticación | Ed25519 | ✅ M43.3 |
| **acuerdo de claves** | **X25519 (ECDH)** | ❌ |
| **derivación** (secreto DH → claves) | **HKDF-SHA256** | ❌ |
| cifrado autenticado | ChaCha20-Poly1305 | ✅ M43.4 |

HKDF **no es opcional**: la salida cruda de un DH no es una clave uniforme y jamás debe usarse
directa como clave AEAD. Si se entrega X25519 sin HKDF, el usuario hará exactamente eso.

**El bloqueo técnico — `ring` NO puede darlo con la forma que el proyecto necesita.** Verificado
sobre `ring` 0.17.14: `agreement::EphemeralPrivateKey` solo se construye con `generate(alg, rng)`;
no hay constructor desde octetos, `bytes()` es `#[cfg(test)]` + `#[deprecated]`, `agree_ephemeral`
**consume** la clave, y el truco de pasar un RNG determinista es imposible porque el trait
`rand::SecureRandom` está **sellado** (`sealed::SecureRandom`). Consecuencias, ambas fatales:

1. **No se puede persistir** la clave privada larga de un nodo — justo lo que un p2p necesita
   (la identidad sobrevive al reinicio).
2. **No es determinista** → rompe el oráculo byte-idéntico VM≡nativo, que es invariante del
   proyecto (PRODUCTION.md): no habría forma de probarlo en el corpus dorado.

Ojo con la formulación: `ring` **sí** trae X25519 como algoritmo (`agreement::X25519`) — lo que no
trae es esta FORMA de clave. Una API **"solo efímera"** (generar, acordar, tirar) evitaría la
dependencia y es **defendible**: la identidad la llevaría Ed25519 firmando el transcript, que es la
forma de Noise y de Signal. Se descartó por la API, no por la criptografía — obliga a una superficie
asimétrica (handle de sesión opaco donde Ed25519 tiene semilla→clave) y a un test relacional en vez
de vectores oficiales.

**Propuesta: `x25519-dalek` 3.0** bajo la feature `crypto` ya existente. Cae de lleno en la
cláusula de `SECURITY.md` ("una dependencia entra solo cuando hacerlo a mano sería peor
ingeniería": criptografía de curva elíptica en tiempo constante lo es). Árbol medido con
`--no-default-features --features static_secrets`: `curve25519-dalek` 5.0 + `subtle` + `cfg-if` +
`rand_core` — cuatro crates pequeños, sin `std` obligatorio, la base de todo Noise/WireGuard en
Rust. `StaticSecret::from([u8;32])` da la forma **semilla → determinista** que ya usa Ed25519.
Verificado contra los vectores de RFC 7748 §6.1 antes de proponerlo.

HKDF **no** trae dependencia: `ring::hkdf` ya está disponible.

**Superficie propuesta** (misma forma que Ed25519: semilla de 32 octetos, `Option` ante tamaño malo):

```ray
pub fn x25519_public_key(secret: bytes) -> Option<bytes>                       // 32 -> 32
pub fn x25519_shared_secret(secret: bytes, peer_public: bytes) -> Option<bytes> // 32,32 -> 32
pub fn hkdf_sha256(salt: bytes, ikm: bytes, info: bytes, len: int) -> Option<bytes>
pub fn constant_time_eq(a: bytes, b: bytes) -> bool
```

- **`x25519_shared_secret` devuelve `None` si el resultado no es contributorio** (clave pública de
  orden pequeño → salida toda-ceros). Es la comprobación que impide seguir con una clave nula, y
  `was_contributory()` la da hecha. Decisión: `None`, no ceros — el tipo obliga a mirarlo.
- **`constant_time_eq`**: hoy comparar dos `bytes` en raylang (`==`) NO es de tiempo constante;
  cualquier comparación de etiquetas/MAC escrita por el usuario filtra por temporización.
- HKDF con `salt` vacío = el `HashLen` ceros del RFC 5869, como manda el estándar.

**Lo que hay que documentar junto con la primitiva** (si no, el usuario se dispara en el pie —
esta es la mitad del valor del arco): la receta de canal seguro entre pares — X25519 efímero por
sesión, HKDF sobre el secreto con el **transcript** como `info`, **dos claves direccionales**
(`info` distinto por sentido) para que ningún nonce se reutilice entre los dos extremos, nonce =
contador por dirección, y una firma Ed25519 sobre el transcript para **ligar la identidad** al
intercambio (si no, hay man-in-the-middle: X25519 solo no autentica). Va a `MANUAL.md`.

**Alcance del arco**: `crates/ray-runtime/src/crypto.rs` (+ stubs sin la feature), registro de
builtins (4 opcodes), intérprete + VM + `transpile/`, `std/crypto.ray`, `SECURITY.md` (tabla de
dependencias + inventario), REFERENCE/MANUAL/SPEC, vectores de RFC 7748 §6.1 y RFC 5869 en el
corpus de 3 motores. Sin la feature `crypto` (build slim/wasm), stubs inofensivos como el resto.

**Interacciones**: es la pieza que faltaba para un Noise/handshake escrito **en raylang**; si
algún día hay un `std/noise`, se apoya exactamente en estas cuatro funciones.

**EJECUTADA como M114** (ago 2026, DESIGN §107): las cuatro funciones entregadas con la superficie de
arriba, en los tres motores byte-idénticos, con los vectores de RFC 7748 §6.1 y RFC 5869 A.1/A.3 en
`tests/key_agreement_cli.rs` y la receta de canal seguro en `MANUAL.md` §13 +
`examples/stdlib/key_agreement.ray`. Entró `subtle` además de `x25519-dalek` (para
`constant_time_eq`; `ring::constant_time` está deprecado para uso externo) — ya venía en el árbol
como transitiva de `curve25519-dalek`.


## 63. Hallazgos de raylogs — sort de floats roto en nativo, tail -f, regex con nombres, CSV streaming (ago 2026)

Dogfood de `ray-apps/raylogs` (analizador de logs en streaming: stdin/archivo → parse
JSON/CSV/regex → filtros → count-by/percentiles). Cuatro necesidades confirmadas con caso
concreto, en orden de impacto:

1. **[EJECUTADA — PR #140: `__ray_sort_float` (merge sort con `<`, paridad NaN)] BUG — `sort([float])` compila en la VM pero rompe el build nativo** (impacto: ALTO —
   corrección entre motores). El transpilador emite `__ray_sort<T: Ord + Clone>` y `f64` no es
   `Ord` en Rust → `error[E0277]` en el `cargo build` del usuario, con el error de Rust crudo como
   diagnóstico. Es una violación del contrato "los tres motores byte-idénticos": el mismo programa
   corre en `ray run` y no compila en `--native`. Repro: `let ys = sort([3.5, 1.2]);` +
   `ray build --native`. Arreglo natural: `total_cmp` para el caso float (o un bound propio
   `RayOrd` que f64 implemente). raylogs lo esquiva con un mergesort de floats propio
   (`src/agg.ray`), que además costó cero en el benchmark (200k floats dentro de 0.62 s totales).

2. ✅ (M115.4 `fs.watch`) **`tail -f` / watch de fs** (impacto: MEDIO — ya anotado en §2 transversal de IDEAS-APPS):
   `--follow` se compone con `fs.read_bytes` a EOF + `time.sleep(200)` y funciona, pero es la
   cuarta app que sondea (ray dev, raycode-dev, y lo que raysync/raysite necesitarán). La pieza
   mínima útil no es inotify completo: un `fs.poll_append(h)` o watch de mtime bastaría.

3. ✅ (M128: `(?P<name>)`, `group_names`, `captures_map`) **`std/regex` sin grupos con nombre** `(?P<name>...)` (impacto: MEDIO — ergonomía): para
   extraer campos de logs los índices g1..gN obligan a un side-channel (raylogs: flag
   `--fields ip,method,status`). `captures_str` ya devuelve las ranuras; falta solo el parseo del
   nombre y un mapa nombre→índice en `Regex`.

4. ✅ (M128: `csv.parser()`/`feed`/`finish`) **`std/csv` no es incremental** (impacto: BAJO): `parse_csv` traga el documento entero; un
   lector por líneas pierde los campos entrecomillados con `\n` dentro (raylogs lo documenta como
   fuera de v1). La forma streaming sería un parser push (chunk de bytes → filas completas).

**Señal de perf** (para PERFORMANCE.md): 200k líneas JSON parse+count-by — VM 16.5 s vs nativo
0.62 s (27×); regex 5 grupos — VM 8.75 s vs nativo 0.21 s (42×). El nativo queda al nivel de awk
(0.48 s con extracción cruda por split, sin parse JSON real). El hotspot de la VM en este workload
es el parser de `std/json` interpretado (mismo patrón que el 55× de `std/deflate` en store, §7
transversal de IDEAS-APPS: los parsers de la stdlib en el intérprete son candidatos a builtin).


## 64. Hallazgos de rayrelay — close cross-fibra roto en nativo, RefCell en constructores de variante, half-close, select (ago 2026)

Dogfood de `ray-apps/rayrelay` (rendezvous + relay ciego TCP para takeit/msg, con actor CSP,
traspaso de sockets entre fibras por canal, STUN-lite UDP y métricas). Es la primera app que opera
sockets de larga vida con fibras en el backend NATIVO, y destapó dos bugs de corrección entre
motores más varios huecos de expresividad. Repros mínimos en `ray-apps/rayrelay/docs/repros/`.

1. **[EJECUTADA — PR #140: `__ray_close` hace `shutdown(Both)` y el bucle de lectura re-verifica el handle al despertar/EOF] BUG — nativo: `close(h)` de un socket con un lector aparcado es un no-op silencioso**
   (impacto: ALTO — corrección entre motores, servicios de larga vida). Matriz medida:
   - misma fibra, sin lector: ✅ ambos motores (FIN llega, handle inválido después).
   - cross-fibra, socket OCIOSO: ✅ ambos motores.
   - cross-fibra con un lector APARCADO en `socket_read_bytes(h)`: **VM ✅** (el lector despierta
     con `Err(invalid handle)` y el peer recibe FIN) / **nativo ❌**: el close no surte efecto —
     ni FIN al peer, ni invalidación del handle; el lector sigue recibiendo `Err("read timeout")`
     para siempre (`closed_read.ray`), y sin timeout configurado queda colgado eternamente
     (`close_wake.ray`). El idiom estándar de proxies/relays "cierro el socket para despertar al
     pump del otro sentido" no es portable. Workaround de rayrelay: cada pump cierra su PROPIO src
     al salir (same-fiber) + suelo de read timeout para que el segundo pump se autolimpie.
2. **[EJECUTADA — PR #140: los args de literales compuestos con 2+ exprs se izan a temporales `let __rt_a{i}`] BUG — nativo: `Variant(b.campo, f(b), …)` con `f` mutando `b` panica con "RefCell already
   borrowed"** (impacto: ALTO — crash de runtime en código válido). El transpilador mantiene vivo
   el borrow del acceso a campo mientras evalúa el siguiente argumento del constructor de variante;
   si ese argumento llama a una función que muta el struct (borrow_mut), panic. En la VM funciona.
   Repro: `borrow_repro2.ray` (send(ch, Msg.Claim(b.n, steal_tag(b), reply))); la variante con
   llamada a función libre y struct-literal NO reproduce — es específico del constructor de
   variante. Workaround: izar los argumentos a locales. Emparenta con §61 (thread-safety del
   nativo), pero este es determinista, no una carrera.
3. ✅ (M130: `net.shutdown_write`, DESIGN §127) **Half-close: no hay `shutdown(SHUT_WR)`** (impacto: MEDIO). Sin él no se puede expresar el
   idiom netcat "aviso EOF de escritura y dreno hasta el FIN del peer"; el cliente de rayrelay usa
   un periodo de gracia de 2 s tras EOF de stdin como aproximación. Cualquier protocolo que
   termina por half-close (HTTP/1.0, pipes estilo nc) lo necesita.
4. **Composición canal↔socket: falta `try_recv` (o `recv_timeout`) y `select` heterogéneo**
   (impacto: MEDIO). `select` bloquea, solo acepta `[Channel<T>]` del MISMO T, y no hay recv no
   bloqueante → "espera datos del socket O una orden de control" en una fibra no se puede escribir;
   rayrelay lo rodea con fibras lectoras que vierten a canales del mismo tipo y un timer que envía
   `bytes` vacíos para poder entrar al select. Un `select` con timeout o sobre tipos mixtos
   (enum-ificado) cubriría el 90%.
   - **[EJECUTADA — M116 (DESIGN §112) `try_recv` + M116.1 (DESIGN §113) `select_timeout`]** recv no
     bloqueante (`Got`/`Empty`/`Closed`) y select con plazo (`Some(i)`/`None`; `ms=0` = poll),
     event-driven en los dos motores. **PENDIENTE menor**: `select` sobre tipos MIXTOS (hoy se
     enum-ifica en userland: un `Channel<MiEnum>` y se despacha por variante).
5. **[EJECUTADA — M121, DESIGN §118: `net.set_read_timeout` aplica a UDP; la nota "bloquea todas
   las fibras" resultó RANCIA (VM cede desde M20.11, nativo-fibras desde F4)] UDP**: confirmada la
   restricción documentada (recv bloquea TODAS las fibras en ambos motores
   → el respondedor STUN debe ser proceso aparte), y además `recv_from` no tiene timeout (un
   datagrama perdido cuelga al cliente `probe` sin remedio; `timeout_err.ray` muestra que TCP sí
   lo tiene y su error es el string estable `"read timeout"` — un enum de error tipado sería
   mejor contrato).
6. Menores: ✅ (M130) no hay `exit(code)` (terminar el proceso desde una fibra auxiliar obliga a
   reestructurar para que main decida); el error de read-timeout solo se distingue por string.

**Lo que funcionó bien de verdad** (vale la pena decirlo): el patrón actor + canales-en-mensajes
— incluidos canales DENTRO de variantes de enum y handles de socket cruzando fibras — es
byte-idéntico en VM y nativo bajo carga concurrente (`refcell_repro.ray`/`refcell_repro2.ray`
pasan en ambos); `signals()` compone limpio para apagado; y el par `net/metrics` + `net/log` deja
un servicio operable (scrape Prometheus + JSON lines) sin fricción.

## 65. Hallazgos de raygate — remote addr del Request, listeners zombis en ray test, [[toml]], forma de guard (ago 2026)

Dogfood de `ray-apps/raygate` (API gateway: rutas TOML, rate limit, breaker, JWT, retry+deadline,
proxy streaming, métricas, trace propagado). Es la app que ejercita webserver + cliente http A LA
VEZ y `std/resilience` completo. Cinco necesidades y una corrección de documentación:

1. **[EJECUTADA — M123, DESIGN §120: `Request.remote` + `remote_ip(req)` + `net.peer_addr(h)`] `webserver.Request` no expone la dirección remota del cliente** (impacto: MEDIO-ALTO —
   cualquier servidor real la necesita). Sin ella no hay rate limit por IP, ni `X-Forwarded-For`,
   ni logs de acceso con origen. Superficie natural: un campo `remote: string` (o `peer_addr(req)`)
   rellenado por el bucle de servicio.
2. ✅ (M129: drenado de handles del SO entre tests) **`ray test` deja listeners zombis entre tests** (impacto: MEDIO — DX de tests con servidores).
   El runner descarta las fibras del `@test` anterior pero los sockets de ESCUCHA del SO
   sobreviven: el siguiente test los ve aceptar conexiones que nadie atiende (read timeout en vez
   de connection refused). Un boot de servidores compartido entre tests se envenena; tampoco hay
   `var` top-level para un "boot once". Workaround: todo el E2E en UN `@test`. Arreglo natural:
   cerrar los handles vivos del test anterior al aislarlo (los listeners incluidos), o un hook de
   setup/teardown por archivo.
3. ✅ (M128) **`std/toml` sin arrays de tablas `[[route]]`** (ya documentado como diferido; aquí confirmado
   con el caso concreto: la config de un gateway/proxy es EL uso canónico de `[[...]]`). raygate
   usa tablas con nombre `[route.api]` como rodeo aceptable.
4. ✅ (M129: `admit`/`report`, campo `open_until`) **La forma de `resilience.guard` no compone con el patrón actor** (impacto: BAJO-MEDIO —
   API-shape). `guard(b, err, f)` exige que `f` corra en la fibra dueña del breaker; en cuanto el
   estado vive en un actor (lo obligado con fibras de heap aislado) hay que reimplementar las
   transiciones a mano sobre los campos del struct. Un par explícito `admit(b) -> bool` /
   `report(b, ok)` sería la primitiva componible (guard puede quedarse como azúcar). De regalo:
   el campo `abierto_hasta` del `Breaker` es spanglish en superficie pública.
5. ✅ (M128: `jwt_verify_claims`) `jwt_verify` deja `exp`/`nbf` como política del llamador (decisión documentada y razonable),
   pero todo gateway la reescribe igual: candidato a `jwt_verify_claims(secret, token, now_ms)`.
6. **Docs desactualizadas (positivo)**: `webserver.serve` dice "VM only", pero el gateway completo
   — accept concurrente, streaming chunked (`stream_response`), señales, fibras — funciona
   compilado a NATIVO y rinde ~5.5k req/s en el hop completo local (VM ~4.9k; generador de carga
   co-alojado, cota inferior). Y `stream_response` + `http.stream_with` componen un proxy
   streaming real con contrapresión (canal acotado): primer byte en 2 ms con un upstream que
   tarda 500 ms — el "¿puede el handler streamear?" de IDEAS-APPS §1.1 tiene respuesta: SÍ.

## 66. Hallazgos de rayq — fsync y file locks ausentes de std/fs, rename validado, rpc estrenado (ago 2026)

Dogfood de `ray-apps/rayq` (broker de colas persistente at-least-once: WAL por cola, visibility
timeout, backoff, DLQ, compactación, worker de procesos). Es la app que convierte "escribir
archivos" en "ser una base de datos" — exactamente el territorio que IDEAS-APPS §1.2 predijo.

1. **[EJECUTADA — M115.1, DESIGN §108: `fs.sync(h)`] `std/fs` no tiene `fsync`/flush** (impacto: ALTO — el techo de durabilidad de todo el
   lenguaje). Un append (`fs.write(h, …)`) llega al page cache del SO y ahí se queda hasta que el
   kernel quiera: durable ante crash del PROCESO (verificado con `kill -9` a mitad de carga: el
   replay recupera exactamente lo no-ackeado), NO ante corte de luz. Sin `fs.sync(h)` (o un modo
   `open(path, "as")` con fsync-on-write) ningún programa raylang puede prometer durabilidad
   real. Es LA pieza que falta para rayq/raykv/cualquier motor de almacenamiento.
2. **[EJECUTADA — M115.2, DESIGN §109: `fs.try_lock(h)`/`fs.unlock(h)`] No hay file locks** (impacto: MEDIO-ALTO). Dos brokers sobre el mismo directorio
   intercalan appends y doble-entregan sin ningún aviso; el patrón estándar (flock sobre un
   `LOCK` file al arrancar) no se puede expresar. Candidato: `fs.lock_exclusive(h) -> Result`.
3. ✅ (la trampa del handle viejo está documentada en `std/fs.ray`) **`fs.rename` existe y es el reemplazo atómico que promete** (positivo): la compactación
   entera de rayq (reescribir a `.tmp` + rename encima + reabrir handle) funciona a la primera;
   verificado en caliente con 2000 acks → log de 0 bytes sin perder el handle. Matiz aprendido:
   tras el rename, el handle de append viejo apunta al inode ANTIGUO — hay que cerrar y reabrir
   (documentarlo en fs.rename evitaría un footgun clásico). `truncate` no hizo falta gracias a
   este patrón.
4. **`packages/rpc` estrenado y funcionó a la primera** (positivo): serve_graceful, ids
   correlados, Err de handler → Err del cliente de punta a punta, una fibra por conexión.
   ~6.8k push/s (cliente único secuencial, broker nativo; cada push con append a disco) y
   ~7.3k RPC/s en el drenado. Su README dice "Solo VM (fibras)" y es la TERCERA nota "VM only"
   desactualizada (webserver §65, ahora rpc): el broker nativo sirve RPC perfectamente —
   toca barrer esas notas de una vez.
5. Patrón que salió gratis: ids `uuid_v7` + Map (claves ordenadas) = el replay del WAL
   reconstruye la cola en orden FIFO sin ordenar nada explícitamente.

## 67. Hallazgos de raytop — ancho de celdas, escapes \x/\u, literales hex; el patrón TUI validado (ago 2026)

Dogfood de `ray-apps/raytop` (monitor de procesos de pantalla completa: alt-screen, redibujado
diferencial, orden/filtro/scroll, resize en vivo, muestreo vía `ps`). Es el escalón de terminal
que IDEAS-APPS §1.3 señalaba — y el veredicto es mejor de lo esperado: el estruje encontró
carencias de ERGONOMÍA, no de runtime.

1. **[EJECUTADA — M117, DESIGN §114: `term.width`/`char_width`/`fit`/`fit_right`] No hay ancho de celdas Unicode** (impacto: MEDIO — todo TUI lo necesita; predicho por el
   catálogo §2.3). Alinear columnas con CJK/kana/emoji exige un wcwidth; raytop trae el suyo
   (`src/width.ray`, ~40 líneas de rangos) y es el candidato directo a `term.width(s: string) ->
   int` (+ `term.fit(s, cells)`), junto al decode que ya existe. Sin él, cada TUI copiará la
   misma tabla de rangos.
2. **[EJECUTADA — M118, DESIGN §115: escapes `\0`/`\xNN`/`\u{H…H}` en string y char] Los literales string no admiten `\x`/`\u`** (impacto: BAJO-MEDIO — ergonomía repetida):
   todo escape ANSI se construye con `char_from_code(27)` + concatenación. raycode ya lo
   sufría (su ui.ray lo comenta) y raytop lo repite — segunda app con el mismo helper. O un
   escape `\u{1b}` en el lexer, o un módulo `term/style` con las secuencias hechas.
3. **[EJECUTADA — M118, DESIGN §115: `0x`/`0o`/`0b` con la base preservada por `ray fmt`] No hay literales hexadecimales** (`0x1F300` no lexea; impacto: BAJO): las tablas de rangos
   Unicode/bits quedan en decimal, incontrastables con cualquier spec. `0x` en el lexer es
   barato y paga en todo código de protocolos.
4. **Lo VALIDADO** (positivo, cierra preguntas abiertas del catálogo): (a) el patrón
   tecla-o-plazo (`io.read_timeout` + `term.decode` + ESC-suelto-25ms) escala del line editor
   de raycode al TUI de pantalla completa SIN cambios; (b) `term.raw` restaura el terminal
   siempre, incluso saliendo con el alt-screen activo; (c) el sondeo de `term.size()` por vuelta
   aguanta perfectamente a 1 s (SIGWINCH-por-`signals()` queda como refinamiento, no necesidad);
   (d) perf: frame completo (filtro+sort+layout de 749 procesos, 120×40) en 0.29 ms nativo /
   5.2 ms VM — el render jamás es el cuello (lo es `ps`, ~60-70 ms). Verificado bajo pty real
   en ambos motores, con el diff repintando exactamente las líneas cambiadas.

## 68. Hallazgos de raykv — return-en-spawn rompe el nativo, fs.write solo string; 86% de Redis real (ago 2026)

Dogfood de `ray-apps/raykv` (servidor RESP2 compatible redis-cli/redis-benchmark/net-redis, con
AOF lógica y pub/sub). El benchmark honesto que IDEAS-APPS §1.8 pedía, y otro bug de motor.

1. **[EJECUTADA — PR #140: el cuerpo literal se emite como IIFE `(|| {…})()` y la conversión Send se aplica al resultado] BUG — nativo: un `return;` dentro de una clausura `spawn` no compila** (impacto: MEDIO-ALTO
   — patrón común). El transpilador emite el cierre con el `return` que fuerza tipo `()` y luego
   remata el cuerpo con `__RaySend::U` → E0308 en el cargo del usuario. Repro mínimo: `spawn(fn()
   { while (true) { match (x) { A => { return; }, … } } });`. Workaround: bandera de salida.
   Tercer bug del transpilador (con §63 sort-float y §64 RefCell-en-variante); los tres son
   "código válido en VM que no compila o panica en nativo" — el contrato tres-motores necesita
   un harness de fuzzing/differential propio más que arreglos puntuales.
2. **[EJECUTADA — M115.1, DESIGN §108: `fs.write_bytes(h, data)`] `fs.write(handle, string)` no tiene gemelo binario** (impacto: MEDIO): sockets tienen
   `socket_write_bytes` pero fs no tiene `write_bytes(h, bytes)` (solo `append_file_bytes` por
   RUTA, que no compone con un handle abierto ni con seek). Consecuencia real: la AOF de raykv
   no puede persistir valores binarios (v1 acepta solo UTF-8) y cualquier formato binario en
   disco (RDB, WAL binario, delta de bloques de raysync) está bloqueado igual. La simetría
   `fs.write_bytes(h, b)` es la pieza.
3. **El benchmark de oro para PERFORMANCE.md**: `redis-benchmark -t set,get -n 50000 -c 50`,
   misma máquina — raykv NATIVO 124k SET / 133k GET rps (p50 0.23 ms) vs Redis 7 real 145k/154k
   (p50 0.18 ms): **~86% de Redis**, con parser RESP incremental en raylang puro y un round-trip
   de canal por comando (actor del keyspace). La VM sola: 81k/84k (~55% de Redis). La AOF
   sin fsync cuesta <1%. Conclusión: el camino socket→bytes→actor→Map del nativo es de clase
   producción; el runtime no es la excusa.

## 69. Hallazgos de raysync — watch de fs (4ª vez), metadatos, hasher incremental; la cripto vuela (ago 2026)

Dogfood de `ray-apps/raysync` (sync unidireccional cifrado con delta por bloques fijos de 64 KiB,
reconstrucción verificada + rename, `--watch`, `--delete`).

1. **[EJECUTADA — M115.4, DESIGN §111: `fs.watch` + `next_event[_timeout]` por eventos de kernel] Watch de filesystem — CUARTA app sondeando mtimes** (ray dev, raycode-dev, raylogs
   `--follow`, ahora raysync `--watch`). El caso está sobre-demostrado; la pieza mínima
   (watch de mtime por árbol, o kqueue/inotify detrás de una API de eventos) paga en cuatro
   sitios ya escritos.
2. **[EJECUTADA — M115.3, DESIGN §110: `fs.stat(path)` lstat con kind/mode/size/mtime_ms] `fs` sin metadatos**: ni permisos ni symlinks (solo `is_dir`/`is_file`/`file_size`/`mtime`)
   → un sync fiel (modo rsync -a) es inexpresable; los symlinks ni siquiera se pueden DETECTAR
   (se siguen o se ignoran a ciegas). Candidato: `fs.stat(path) -> {kind, mode, mtime, size}`.
3. **[EJECUTADA — M126, DESIGN §123: `sha256_init`/`sha512_init` + `hash_update` + `hash_final`]** **Sin hasher incremental en `std/crypto`** — tercera app copiando el patrón takeit de
   sha256 encadenado por chunks para hashear archivos grandes sin cargarlos enteros. Un
   `sha256_init/update/final` (o un `crypto.Hasher`) elimina la variante casera y su
   incompatibilidad mutua (cada app elige su seed/encadenado).
4. La ausencia de `fs.write_bytes(handle)` (§68) definió el diseño: el delta NO puede escribir
   bloques in-place; reconstruye a `.tmp` con `append_file_bytes` + rename — que resultó MEJOR
   (atómico y verificable antes de pisar), pero fue obligado, no elegido.
5. **Perf (positivo)**: 50 MB fríos cifrados (ChaCha20-Poly1305) + hasheados en ambos lados en
   0.17 s nativo por localhost; push sin cambios 53 ms; 1 byte cambiado en 30 MB → 64 KiB al
   wire, resultado byte-idéntico. La cripto de `ring` y el camino fs streaming no son cuello.

## 70. Hallazgos de raywatch — el certificado del peer es invisible, dns hereda el UDP bloqueante (ago 2026)

Dogfood de `ray-apps/raywatch` (monitor: checks http/tcp/tls/redis/dns con fibra por check,
SQLite, dashboard SSE, webhooks al cambiar de estado).

1. **[EJECUTADA — M124, DESIGN §121: `net.tls_peer_cert(h) -> PeerCert{subject, issuer, not_before_ms, not_after_ms, san}`]** **No se puede leer el certificado del peer TLS** — predicción del catálogo confirmada:
   `tls_connect` devuelve solo el handle. El handshake de rustls ya valida cadena y fechas (así
   que "conecta por TLS" sí es un check honesto), pero **"expira en N días"** — el check de TLS
   que todo operador quiere — es inexpresable. Superficie candidata:
   `net.tls_peer_cert(h) -> {not_after_ms, subject, san, issuer}` (rustls ya tiene los DER a
   mano en el handshake).
2. **[EJECUTADA — M121, DESIGN §118: dns acota su espera a 5 s → `Err("recv: read timeout")`, no cuelgue] `net/dns` hereda el UDP bloqueante de §64 y lo agrava**: `query_a` hace `recv_from` sin
   timeout → cada consulta DNS congela TODAS las fibras del proceso mientras dura, y un paquete
   perdido cuelga el monitor ENTERO para siempre. En un monitor la diferencia entre "check
   lento" y "proceso muerto". El arreglo de fondo es el de §64 (UDP async + timeout); mientras,
   net/dns debería al menos documentarlo en su cabecera.
3. **[EJECUTADA — M122, DESIGN §119: `net.tcp_connect_timeout(host, port, ms)` → `"connect timeout"`]** `tcp_connect` sin timeout de conexión (queda el del SO, ~75 s en macOS): un host que tira
   SYNs bloquea la fibra del check mucho más que su `timeout_ms` configurado. Candidato:
   `tcp_connect_timeout(host, port, ms)`.
4. **Positivo**: fibra-por-check escala sin drama (la pregunta del catálogo §1.6); SSE se sirve
   con `stream_response` sin soporte dedicado; `db/sqlite` + actor + webhooks-en-fibra componen
   limpio e idéntico en VM y nativo.

## 71. Hallazgos de raymail + raysite + raypass — STARTTLS validado, markdown seguro, entrada oculta, chmod (ago 2026)

Tres apps del eje "texto y cripto" en una tanda: `raymail` (SMTP real + MIME + sink),
`raysite` (generador estático sobre `markdown.to_html`) y `raypass` (bóveda de secretos CLI).

**Validaciones (positivo, cierran preguntas del catálogo):**
- **`tls_upgrade` funciona a la primera en su estreno** (raymail): EHLO → STARTTLS → upgrade
  in-place del handle → EHLO → MAIL contra `smtp.gmail.com:587` real; el 530 de auth llega A
  TRAVÉS de la sesión TLS. STARTTLS deja de ser superficie sin dogfood.
- **El modelo de seguridad de `markdown.to_html` aguanta su primera app** (raysite): el HTML
  embebido en un post sale ESCAPADO (verificado con `<script>` en tests) — "seguro por diseño"
  sin sanitizador externo, tal como promete su doc.
- **La pila M114 compone** (raypass): X25519 efímero + HKDF + AEAD = sealed box en ~40 líneas;
  manipulación = fallo de autenticación. Y el patrón temp+`fs.rename` da atomicidad por tercera
  vez (rayq, raysync, raypass).

**Carencias confirmadas:**
1. **[EJECUTADA — M125, DESIGN §122: `term.read_hidden(prompt)` + el núcleo puro `hidden_feed`; de paso arregla el backspace-por-byte que rompía UTF-8]** **Entrada oculta de passphrase = artesanía sobre raw** (raypass; predicho por §1.12): ~30
   líneas de raw + byte a byte + backspace + decode que toda herramienta repetirá. Candidata:
   `term.read_hidden(prompt) -> Result<string, _>`.
2. **[EJECUTADA — M115.3, DESIGN §110: `fs.chmod(path, mode)`] Sin `fs.chmod`/permisos** (raypass): una bóveda de secretos queda con el umask del proceso
   y no puede restringirse a 600. Misma familia que el `fs.stat` de §69 — la superficie de
   metadatos de fs es EL hueco transversal de esta tanda (watch §69, stat §69, chmod aquí).
3. ✅ (documentada como limitación consciente en SECURITY.md) **Zeroización inexpresable** (raypass): secretos en strings del GC sin borrado garantizado.
   Decisión de diseño consciente, pero conviene dejarla escrita en SECURITY.md del lenguaje.
4. ✅ (M131: `encoded_word` en `packages/net/mail.ray`) **Codificaciones de correo a mano** (raymail; predicho por §1.7): RFC 2047 encoded-words,
   plegado a 78, base64 a 76 columnas, dot-stuffing — ninguna difícil, todas fáciles de hacer
   sutilmente mal → candidatas a un `std/mail` o al menos ejemplos canónicos.
5. ✅ (M131: `text.nfc`/`nfkd`; los mtimes los cubre `fs.watch`) **Sin normalización Unicode** (raysite): el slugify translitera a mano las vocales del
   castellano; NFD/NFKD no existen. Y **quinta app sondeando mtimes** (raysite serve).
6. **[EJECUTADA — M118, DESIGN §115: `'\0'` y `"\0"` ya lexean]** Menor (raymail): `'\0'` no es expresable como literal de char — el NUL de AUTH PLAIN se
   construye con `char_from_code(0)` (la misma familia que \x/\u de §67).

## 72. Hallazgos de raybot + raycall + raygame — websocket y M88 validados, sleep se pasa 6–10 ms (ago 2026)

La última tanda del catálogo de IDEAS-APPS (14 de 14 construidas). Tres apps de ejes distintos:
`raybot` (conexión websocket de larga vida), `raycall` (microservicios M88 completos) y
`raygame` (latencia de frame dura).

**Validaciones:**
- **`websocket_client` + `net/websocket` (lado servidor) funcionan a la primera en su estreno
  conjunto** (raybot): handshake, framing enmascarado, ping/pong automático en `read_message`.
  El test E2E fuerza CAÍDAS del gateway tras cada dispatch y el bot reconecta gen 1→2→3 con
  re-IDENTIFY y su contador SQLite intacto (1, 2, 3 a través de las caídas).
- **El arco M88 compone entero** (raycall): front HTTP → orders RPC → inventory RPC con el
  traceparent entrante adoptado, un span HIJO por salto (el test verifica mismo trace_id /
  span distinto en los TRES servicios — visible en un solo curl), deadline en cascada por
  `rpc.Req.deadline_ms` (el almacén lento muere en el salto correcto → 504), logs JSON con
  trace_id, y Err de handler → status HTTP honesto (409/502/504). Sin fricción alguna.
- **El patrón tecla-o-plazo aguanta 30 fps** (raygame): frame completo (lógica+layout+diff)
  en 21 µs nativo / 92 µs VM — 0.06% del presupuesto de 33 ms.

**Carencias:**
1. **[EJECUTADA — M119, DESIGN §116: `time.sleep` preciso vía `poll(2)`] `time.sleep` se pasa +6–10 ms consistentemente en AMBOS motores** (raygame; la predicción
   de §1.14 con número): `sleep(33)` duerme 39–40 ms de media y 43–44 ms en el peor caso.
   Dormir el presupuesto entero da ~25 fps, no 30. Workaround validado: reloj absoluto
   (`next += 33`) + `io.read_timeout` como única espera. Candidatos: afinar el timer del
   scheduler o documentar el patrón como canónico en MANUAL (juegos, pacing, muestreadores).
   → RESUELTO: la causa era `std::thread::sleep` (el `nanosleep` de macOS se pasa por *timer
   coalescing*); `poll(2)` con cero fds honra el timeout ajustado. Ambos motores a ~34 ms para
   `sleep(33)` (~1 ms de overshoot). El reloj absoluto sigue siendo la práctica para pacing
   sin deriva (documentado en MANUAL + el `///` de `sleep`).
2. **[EJECUTADA — M127, DESIGN §124: `rpc.pool(host, port, size)` + `pool_call*` — el canal acotado como cola, marcado perezoso, reconexión automática]** **El cliente `packages/rpc` es secuencial por conexión** (raycall): handlers concurrentes no
   pueden compartir uno → conexión por llamada. El hueco de producción de rpc es un pool o
   multiplexación por id (el streaming diferido de su README apunta ahí).
3. 🟡 `try_recv`/`select_timeout` ya existen (M116/M116.1); lo que sigue faltando es una primitiva de usuario para cancelar una fibra dormida (`cancel_task` es interno a Task/scope) (raybot): el patrón
   generación-en-el-canal deja una fibra de heartbeat huérfana latiendo por cada reconexión —
   inofensivo pero acumulativo en procesos de semanas. Refuerza §64.
4. **[EJECUTADA — M133, DESIGN §130]** `grpc_client` queda como la ÚNICA superficie de red del
   paquete sin dogfood (necesita un servicio gRPC externo real). → Dogfood contra grpc-go real:
   dos bugs cazados (HPACK sin Huffman; trailers-only roto), ambos arreglados con guardas.

**Cierre del catálogo**: con esta tanda, las 14 apps de IDEAS-APPS están construidas (§§63–72).
Los temas transversales que dejaron **están todos ejecutados y mergeados** (ago 2026):
- **fs de producción** — `fs.sync` (§66.1, M115.1), `fs.try_lock`/`unlock` (§66.2, M115.2),
  `fs.stat` (§69.2, M115.3), `fs.chmod` (§71.2, M115.3), `fs.watch` por eventos de kernel
  (§69.1, M115.4), `fs.write_bytes`-en-handle (§68.2, M115.1).
- **Los 4 bugs de divergencia VM/nativo** — sort-float (§63.1), close-con-lector (§64.1),
  RefCell-en-variante (§64.2), return-en-spawn (§68.1): los cuatro cerrados en el PR #140.
- **Concurrencia con-plazo** — `try_recv` (§64.4, M116) y `select_timeout` (§64.4, M116.1).
- **Terminal y tiempo** — `term.width`/`char_width`/`fit` (§67.1, M117), escapes `\0`/`\x`/`\u`
  (§67.2/§71.6, M118), literales hex/octal/binario (§67.3, M118) y `time.sleep` preciso
  (§72.1, M119).

**[EJECUTADA — M120, DESIGN §117]** El **harness diferencial VM/nativo** que §68 pedía existe:
`tests/native_differential.rs` — programas generados por clase de interacción, 3 motores byte a
byte, bisección automática, semillas reproducibles; humo en cada `cargo test`, campaña en cada
push, nocturna con presupuesto alto. Validación inmediata: su primera corrida cazó y dejó
corregidos TRES bugs nuevos del backend nativo (print de u*, genéricos acotados `T: Ord`, método
dyn en posición de argumento) — los tres de la clase §63/§64/§68 y ninguno cubierto por el corpus.

**[EJECUTADA — M121, DESIGN §118]** El timeout UDP/dns (§64.5/§70.2): `net.set_read_timeout`
aplica a UDP en los tres motores (espera vencida = `Err("read timeout")`) y `net/dns` acota su
respuesta a 5 s. La nota "UDP bloquea todas las fibras" resultó rancia (VM cede desde M20.11,
nativo-fibras desde F4) — el hueco real era solo el timeout.

**[EJECUTADA — M122, DESIGN §119]** `tcp_connect_timeout` (§70.3): el connect con plazo — el
intento vencido falla con `"connect timeout"` en vez de los ~75 s del SO.

**[EJECUTADAS — M123/M124, DESIGN §120/§121]** `Request.remote` + `net.peer_addr` (§65.1) y
`net.tls_peer_cert` (§70.1): la dirección del cliente y el certificado del peer.

**[EJECUTADA — M125, DESIGN §122]** `term.read_hidden` (§71.1): la passphrase sin eco, con núcleo
puro probeable sin tty.

**[EJECUTADA — M126, DESIGN §123]** El hasher incremental (§69.3): sha256_init/sha512_init +
hash_update + hash_final, digest idéntico al de una pasada, estado en el runtime compartido.

**[EJECUTADA — M127, DESIGN §124]** El pool de `packages/rpc` (§72.2): `pool(host, port, size)` +
`pool_call*` + `pool_close` — el canal acotado como cola del pool, marcado perezoso, checkout que
aparca (backpressure) y reconexión automática tras un fallo. (Se descartó multiplexar por id sobre
una conexión: el servidor procesa en serie por conexión — no compraría paralelismo.)

**[EJECUTADAS — M128, DESIGN §125]** El lote de menores de std: regex con grupos con nombre
(§63.3: `(?P<name>)`/`(?<name>)` + `group_names` + `captures_map`, la vía acelerada intacta), csv
incremental (§63.4: `parser`/`feed`/`finish`, `parse_csv` reescrito encima), `[[toml]]` (§65.3:
aplanado como `ruta.N.clave` + `toml_array_len`) y `jwt_verify_claims` (§65.5: firma + `exp`/`nbf`
en una llamada). De pasada, los errores de regex/csv pasan a inglés.

**[EJECUTADAS — M129, DESIGN §126]** El lote B: `admit(b)`/`report(b, ok)` en resilience (§65.4;
`guard` queda como azúcar; `abierto_hasta`/`hasta` → `open_until`/`until`), `ray test` drena TODOS
los handles del SO al aislar cada `@test` (§65.2; listeners incluidos, los hijos no se matan) y
`webserver.gzip(req, resp)` + `accepts_gzip` (negociación de Accept-Encoding, explícita por
handler: comprimir cuesta CPU en la VM).

**[EJECUTADAS — M130, DESIGN §127]** El lote C (motores): `net.shutdown_write(h)` — half-close
`shutdown(SHUT_WR)` (§64.3; el idiom netcat expresable al fin, solo TCP, errores estables en los
cuatro sabores) y `exit(code)` (§64.6; builtin núcleo que diverge como panic, termina el proceso
desde cualquier fibra, `try_call` no lo captura; SPEC y espejo selfhost en tándem).

**[EJECUTADAS — M131, DESIGN §128]** El lote D: `std/text` gana NFC/NFD/NFKC/NFKD (§71.5; crate
unicode-normalization vía ray-runtime, feature `unicode` por defecto/por-uso) y `net/mail` las
codificaciones de correo (§71.4; RFC 2047/5322/2045/5321 en raylang puro). El ítem "hora local
§42" resultó YA ejecutado (M85, packages/tz: TZif v2 + system() + DST como API) — la lista lo
arrastraba rancio.

**[EJECUTADO — M132, DESIGN §129]** El barrido final de spanglish: TODOS los errores de la
stdlib embebida en inglés (~110 strings: json, toml, inflate, base64, hex, url, huffman,
template, protobuf, time, fs), goldens en tándem; los paquetes Tier 2 ya estaban limpios. De
regalo cazó un bug real de M130: `exit(code)` nativo perdía la salida pendiente (flusheaba el
buffer equivocado; ahora drena el hilo escritor con `__ray_flush_prints()`).

**[EJECUTADA — M133, DESIGN §130]** El dogfood de gRPC (§72.4): `grpc_client` contra grpc-go
REAL (fixture Go reproducible, codec crudo sin protoc; `tests/grpc_real_cli.rs`, `#[ignore]` por
el toolchain de Go). Cazó dos bugs en la primera llamada: el decoder HPACK sin literales Huffman
(grpc-go comprime siempre; la tabla YA vivía en std/huffman — puente de 15 líneas + vectores
§C.4 como guarda) y la respuesta trailers-only de un error rota en `grpc_unframe(b"")`.

**Con esto, el backlog COMPLETO del dogfood de 14 apps está ejecutado — hitos y menores — la
superficie entera del lenguaje habla inglés, y TODA la superficie de red del paquete net tiene
dogfood.** Queda solo el VPS 24/7 de rayrelay (validación de operación, no de superficie).

## 73. El manejador de paquetes en escenario real — asperezas del estreno (ago 2026) — M134

Round-trip real contra github.com/ray-language (cápsula `greeting` + índice `ray-index`,
DESIGN §131): el flujo entero funciona; el bug del publish (identidad de cápsula) se arregló en
el propio M134. Quedan clasificadas dos mejoras:

1. **Shallow clone / clone parcial de deps** (impacto: MEDIO — coste de red y disco): cada
   dependencia clona el repo ENTERO (~4 s y decenas de MB para un paquete de 3 archivos si vive
   en un monorepo grande). `--depth 1` no compone con checkout de SHA arbitrario (el lockfile
   fija commits); diseño candidato: `clone --filter=blob:none` + checkout, o depth para tags y
   fallback a full para SHAs.
2. **Normalizar github-ssh→https al publicar** (impacto: BAJO — UX): sin `--repo`, la URL del
   índice sale del `origin` del publicador (ssh si empuja por ssh) y el consumidor anónimo no
   puede clonarla. Candidatos: reescritura `git@github.com:` → `https://github.com/` con aviso,
   o un warning duro al publicar URL no-anónima. (El error de un repo privado por https también
   podría explicarse mejor que el "could not read Username" crudo de git.)

## 74. El sitio del lenguaje — landing + SPEC + book + playground publicados (ago 2026)

**Problema**: raylang 1.3.x se publica (Releases, extensión VSCode) pero no tiene sitio web:
la SPEC, el book y el playground existen solo en el repo (el ítem "Libro y sitio publicados"
de RELEASE-1.0.md es lo único del lanzamiento aún pendiente). **Impacto: MEDIO** (visibilidad
y adopción; cero riesgo de bloqueo de features — es tooling/distribución, no lenguaje).

Plan por fases, con dogfooding como principio (el sitio lo genera raylang mismo, como el sitio
del registro de M84):

- **Fase 1 — ✅ HECHA (26 ago 2026): `site/`**, el generador estático en raylang puro
  (`site/site.ray` + templates nativos `.ray.html` del mismo directorio), con dogfooding
  doble: layout con herencia + landing + shell de la SPEC con `{{& body }}`, y la SPEC
  renderizada con `std/markdown`. Diseño con el **manual de marca**
  (`assets/branding/raylang-brand.pdf`): paleta océano, Space Grotesk/JetBrains Mono
  **embebidas** (las woff2 del playground → sitio 100% autocontenido, cero CDNs), símbolo en
  la nav, Manta en la banda final, modo claro/oscuro. La landing suma: muestra de código con
  efecto de tipeo (con fallback `noscript` y `prefers-reduced-motion`), sección de agentes
  LLM (llms.txt + `ray mcp`), el **playground WASM embebido** (iframe lazy + copia completa
  bajo `playground/`), nueve tarjetas de features y el ecosistema (apps de la organización +
  packages/ + registro). Salida determinista, byte-idéntica por ambos motores
  (`tests/site_cli.rs`). Previsualización local: servir la salida con cualquier estático
  (`python3 -m http.server -d <salida>`; el iframe del playground prefiere http a file://).
- **Fase 1b — ✅ HECHA (26 ago 2026): el playground con EDITOR REAL y el LSP embebido.**
  El despacho del Language Server se extrajo del bucle stdio (`lsp::handle_message`,
  independiente del transporte) y se exporta desde el wasm (`src/wasm.rs::lsp`: un mensaje
  JSON-RPC por llamada → el array de mensajes emitidos). El editor pasa del overlay
  textarea+pre a **CodeMirror 6** (`playground/editor/` → `editor.bundle.js` vía npm/esbuild;
  artefacto NO versionado, como el wasm — `build.sh` produce ambos): diagnósticos en vivo,
  **autocompletado** (símbolos + builtins + snippets), hover con tipos, **signature help**
  (tooltip CM propio con el parámetro activo) y **formateo** LSP (`ray fmt`), tema de marca.
  De paso se destapó y arregló que el build wasm32 llevaba roto desde M100 v3/M124/M126/M131
  (usos de ray_runtime sin guarda `cfg`). La guarda de CI EXISTÍA (IDEAS §57) pero vivía al
  final del job de tests: cualquier rojo anterior la dejaba sin ejecutar (y main llevaba en
  rojo por un enlace de docs) → ✅ promovida a job propio que corre siempre, en paralelo.
  La landing suma la sección de editores (VSCode marketplace, Sublime, Neovim/Helix).
- **Fase 1c — ✅ HECHA (26 ago 2026): benchmarks en el sitio.** `site/bench_chart.ray` parsea
  la tabla de resultados de `benchmarks/poly/README.md` con `std/markdown` (`Block.Table`) y
  genera barras CSS (raylang nativo = 1× vs rustc/go/node, tope 4×) — dogfooding triple: el
  sitio, sus templates y ahora sus gráficas los produce el lenguaje, con una sola fuente de
  verdad (re-medir el banco regenera todo). Banda "Medido, no prometido" en la landing +
  `bench.html` con el README completo renderizado; la fecha/hardware sale del encabezado
  "## Resultados (…)" del propio banco.
- **Fase 2 — ensamblado**: el sitio completo = landing + SPEC + book (`mdbook build`) +
  playground (WASM) bajo un mismo árbol de salida; enlaces internos de SPEC.md (DESIGN.md,
  MANUAL.md…) resueltos o neutralizados.
- **Fase 3 — ✅ HECHA (26 ago 2026): deploy a GitHub Pages.** `.github/workflows/pages.yml`:
  en cada push a main construye el playground (wasm release + wasm-opt -Oz + bundle CodeMirror),
  genera el sitio con `site/site.ray`, ASEVERA el sitio completo (wasm y bundle presentes — un
  deploy degradado no pasa en silencio) y publica con upload-pages-artifact/deploy-pages.
  El usuario activó Settings → Pages → Source: GitHub Actions. URL:
  https://ray-language.github.io/raylang/. Se eligió push-a-main (sitio = documentación viva);
  las releases conservan su workflow propio.

## 75. Linguist: highlighting de `.ray` en GitHub — bloqueado por base de usuarios (ago 2026)

**Qué es.** PR a [github-linguist/linguist](https://github.com/github-linguist/linguist) para que
GitHub coloree los `.ray` y los cuente en las estadísticas de lenguaje. El prerequisito técnico ya
está: la gramática TextMate canónica vive en `ray-language/raylang-grammar` (pública), y los
`examples/` del monorepo sirven como samples de código real (tutoriales/"hello world" no los
aceptan). El PR en sí es ~1 día: entrada en `languages.yml`, `script/add-grammar`, samples,
`script/update-ids`, y la búsqueda de evidencia en el template.

**Por qué está bloqueado (política verificada el 27 ago 2026, sin cambios).** Linguist rechaza
lenguajes nuevos sin uso real: *"we do not accept PRs for very new or hobby languages, and will
close any such PRs"*. El umbral vigente:

- **≥ 2.000 archivos `.ray` indexados en el último año** en GitHub público, **excluyendo forks**
  (el umbral de 200 es solo para filenames únicos por repo, tipo `Makefile` — no es nuestro caso).
- **Distribución entre usuarios distintos**, revisada a mano: filtran al dueño del lenguaje con
  `-user:ray-language`, así que **nuestros repos (monorepo, espejos, apps) no cuentan**.

**Estado medido (27 ago 2026):** ~418 archivos con `extension:ray` y contenido raylang en la
búsqueda de código — lejos del umbral. El camino es la base de usuarios (sitio, releases,
extensiones de editor, paquetes), no hay atajo legítimo (`.gitattributes` solo reasigna entre
lenguajes ya existentes).

**Disparador.** Re-medir cada pocos meses: `extension:ray -user:ray-language` (excluyendo forks)
en la búsqueda de GitHub; al acercarse a 2.000 con distribución sana, ejecutar el PR con el repo
ya preparado.

**Impacto:** ninguno sobre el lenguaje (todo externo). **Valor:** visibilidad — cada repo `.ray`
de terceros se vería como raylang en GitHub, y de paso el propio linguist referencia la gramática.

## 76. DX de `ray dev` — adyacentes tras el watcher por eventos (ago 2026)

Con el watcher de `ray dev` migrado a eventos de kernel (M139, DESIGN §137), quedan
clasificadas las dos mejoras vecinas que se evaluaron y NO entraron en ese arco:

- **`ray test --watch`** — ✅ HECHA completa: simple (M140, DESIGN §138) y **selectiva** (M141,
  DESIGN §139): re-corre solo las suites cuyo grafo de imports alcanza el cambio, con grafo
  calculado fresco por el loader en cada cambio (sin estado que invalidar) y vías de escape a
  correr-todo (ray.toml, borrados, desconocidos, suite rota).
- **Recarga de templates sin reinicio** (impacto MEDIO): hoy editar un `.ray.html` reinicia el
  proceso; los templates ya se compilan en memoria al cargar, así que un modo dev del webserver
  podría recompilar solo el template tocado y conservar el estado del proceso. Toca el borde
  loader/webserver (invalidación por archivo) y solo vale en dev — cuidar que el modo
  producción quede intacto y byte-idéntico.
- **Hot swap en la VM viva** (impacto ALTO, futuro lejano): reemplazar funciones en caliente
  exige soporte del checker y la VM (tabla de funciones, closures capturados, fibras vivas) y
  difumina la byte-identidad de los tres motores. El beneficio marginal sobre restart+drenado+
  socket-activation no lo justifica hoy; se anota para que ninguna decisión lo bloquee por
  accidente (la tabla de funciones de la VM ya es indirecta — buen augurio).

## 77. `ray build --native -o` sobrescribe in-place → SIGKILL en macOS (ago 2026) — ✅ HECHA (M163: `<out>.tmp` + rename en ambas vías, rustc y Cargo; DESIGN §156)

Hallado en `ray-apps/rallyx` (27 ago 2026): recompilar con `ray build --native src/main.ray
-o rallyx --release` sobre un binario `rallyx` YA existente produce un binario que macOS mata
al instante con SIGKILL (exit 137) — incluso `./rallyx --help`. Causa conocida de la
plataforma: sobrescribir el archivo de un binario firmado (mismo inode) invalida la caché de
firma ad-hoc del kernel (`CODESIGNING`), que mata el proceso al exec. El workaround es
`rm -f rallyx` antes de recompilar (o compilar a nombre temporal + `mv`, que reemplaza el
inode). Propuesta: que `ray build` haga **unlink del output antes de escribir** (o escriba a
`<out>.tmp` y renombre — `fs.rename` ya es atomic replace, §63); coste trivial, elimina un
fallo silencioso y desconcertante del ciclo edit-build-run en macOS. Repro: compilar dos
veces seguidas al mismo `-o` y ejecutar.

## 77b. `std/image` — decodificar PNG sobre el inflate existente (ago 2026) — ✅ HECHA (M144, DESIGN §141); codificar `encode_png` ✅ HECHA (M164, DESIGN §157 — queja del juego 1942: los sprites se generaban con Python)

Reporte desde un juego de demostración: "cargo un sprite.png" no se puede hoy. El diagnóstico
del reporte ("falta DEFLATE") era FALSO — `std/inflate` ya trae DEFLATE completo + envoltorios
zlib/gzip endurecidos (M64: input corrupto = `Err`, tope anti-bomba), así que el IDAT de un PNG
se descomprime hoy con `zlib_inflate`. La lección de discoverabilidad (buscó "zlib" y no lo
encontró) quedó saldada en REFERENCE §std/inflate.

**Lo que falta de verdad**: el parser PNG encima — `std/image` con `decode_png(bytes) ->
Result<Image, string>` (`Image { width, height, pixels: bytes /* RGBA8 */ }`):

- Chunks: IHDR/PLTE/IDAT (concatenados)/IEND/tRNS; CRC con el `crc32` ya existente.
- Des-filtrado por scanline: None/Sub/Up/Average/Paeth.
- Tipos de color 0/2/3/4/6 y profundidades 1/2/4/8 (16 → convertir a 8); interlace Adam7
  puede diferirse a v2 (raro en assets de juego) devolviendo `Err` claro.
- Raylang puro, cero runtime nuevo (mismo espíritu que inflate/markdown): 3 motores gratis.
- Vectores de prueba: la PngSuite de Willem van Schaik (el estándar de facto).

**Impacto**: MEDIO-ALTO en valor (sprites para juegos/TUIs gráficas — con §78 —, thumbnails,
raysite), BAJO en riesgo (módulo hoja). Encode PNG (con `std/deflate`) es la continuación
natural pero va después: decode desbloquea el caso real.

## 78. Terminal gráfico: capacidades y píxeles de celda en `std/term` (ago 2026) — ✅ HECHA (M143, DESIGN §140)

Del mismo reporte, las dos piezas para elegir "peldaño" gráfico (¿truecolor? ¿sixel? ¿kitty?)
y escalar imágenes al layout:

- **`term.cell_pixels()` (aperitivo, casi gratis)**: `TIOCGWINSZ` ya se lee en
  `builtins::term_host::size()` y su `WinSize` **ya trae `ws_xpixel`/`ws_ypixel` — hoy se
  descartan**. Exponer el tamaño en píxeles (superficie a decidir: `term.size_px() ->
  Option<(int, int)>` del área total, y el de celda = área/filas·columnas) es plomería mínima.
  Gotcha conocido: muchos terminales reportan 0 (no soportan) → `Option`/`None`, jamás un 0
  que divida.
- **`term.capabilities()` (el equivalente de `term.width` de M117)**: emitir queries (DA1
  `ESC [ c`, XTGETTCAP de kitty, `COLORTERM`/`TERM` como pista barata) y leer la respuesta con
  plazo — hoy se puede a mano con `term.raw` + `io.read_timeout`, y esa es justo la señal de
  que le toca a la stdlib (cada TUI lo reimplementará peor). Con su miga: terminales que no
  contestan (plazo corto y degradar), respuestas variopintas, y NO emitir queries si stdout no
  es tty. Forma sugerida: struct con lo decidible (`truecolor`, `sixel`, `kitty_graphics`,
  `colors_256`) y todo `false` como degradación segura.

**Impacto**: BAJO en riesgo (aditivo en `std/term`); el orden natural es píxeles → capacidades
→ (con §77b) imágenes en terminal.

## 79b. `std/audio` v2 — afinado de latencia (ago 2026) — ✅ EJECUTADA como M158 (DESIGN §152)

`open_latency(rate, channels, latency_ms)` (20–1000; 0 = default 200 ms; dimensiona anillo/
buffers/chunk) + `played_ms(h)` (posición real: GetCurrentTime — ¡SMPTETime son 24 bytes, no
16: el layout desalineaba flags! — / snd_pcm_delay / getFramesRead, refrescados por el
alimentador desde SU hilo — sin carreras) + backend **AAudio** para Android (dlopen patrón
ALSA; ≤50 ms pide LOW_LATENCY; el bundle --android ya no excluye audio). Diferido: validar
AAudio con sonido audible en dispositivo Android físico (el emulador tiene audio virtual).

## 79. `std/audio` — salida PCM al dispositivo (ago 2026) — ✅ HECHA (M145, DESIGN §142; la decisión cpal-vs-externs se volteó a EXTERNS al implementar: cpal exigía headers de ALSA en build)

Segundo reporte del juego de demostración (tras §77b/§78). De las cuatro piezas pedidas, DOS
partían de premisas falsas — verificado contra el código y corregido aquí para el registro:

- **"No hay forma de mantener un hijo vivo empujándole samples" — FALSO desde M100 v3**:
  `process.cmd(...).stdin_pipe().stream()` + `Proc.write(bytes)` (+ `close_stdin()` = EOF)
  alimentan un `ffplay -f s16le -i -` vivo, y `write` APARCA LA FIBRA si el pipe se llena →
  contrapresión = *pacing* gratis contra el consumo real. La música reactiva/síntesis en vivo
  funciona HOY por esta vía (REFERENCE §std/process, "Sesión persistente").
- **"Sin FFI no puedes bindear CoreAudio" — raylang tiene FFI desde M41.** Lo cierto de fondo:
  el FFI no soporta **callbacks C→raylang**, y CoreAudio es *pull* (render callbacks) → en
  macOS no es bindeable por el usuario; en Linux ALSA es *push* (`snd_pcm_writei`) y SÍ lo es.
  Esa asimetría es el mejor argumento del módulo dedicado. (Callbacks en FFI = arco de
  LENGUAJE aparte, impacto ALTO, no un prerequisito de esto.)

**Lo que falta de verdad**: `std/audio`, el análogo de `term.*` para sonido — primera clase,
sin proceso externo ni latencia de spawn:

- Superficie push mínima: `open(sample_rate, channels) -> Result<int, string>` ·
  `write(h, samples: bytes) -> Result<int, string>` (PCM entrelazado; formato a decidir:
  s16le como mínimo común) · `drain(h)` · `close(h)`.
- **Contrapresión por aparcado de fibra** (el patrón de todo el I/O de la VM): `write` con el
  buffer del dispositivo lleno aparca — el pacing del juego sale del propio dispositivo, sin
  relojes.
- **Decisión de diseño abierta — la dependencia**: `cpal` (el estándar Rust: CoreAudio/ALSA/
  WASAPI de una, precedente de foco-producción como ring/rusqlite/notify) tras feature
  excluible `--without audio`, vs. externs a mano por plataforma (cero deps, doble
  mantenimiento, Windows cuesta arriba). Inclinación: cpal. En nativo, vía `ray-runtime`
  enlazado bajo demanda, como TLS/sqlite.
- Interp = oráculo: misma superficie, puede ser bloqueante simple.

**Decoders MP3/OGG**: mismo cajón que PNG (§77b) — ports puros grandes (minimp3/vorbis),
clasificados LEJOS; WAV no necesita nada (cabecera + PCM a mano) y `stdin_pipe`→ffplay ya
decodifica cualquier formato mientras tanto.

**Impacto**: MEDIO en valor (juegos/TUIs con sonido, alertas, el arcade del reporte), MEDIO en
esfuerzo (runtime con-crate en 3 motores), BAJO en riesgo de diseño (superficie push pequeña).

## 80. Apps de escritorio nativas — el "Tauri de raylang" (ago 2026)

**Qué es.** Apps de escritorio multiplataforma: webview NATIVO del SO (no Chromium embebido) +
el backend en raylang + bundling. El 70% ya existe — Tauri es esencialmente *webview + backend
Rust + bundling*, y raylang ya tiene el backend entero: webserver (streaming/WS/SSE), templates
`.ray.html` tipados, sesiones, sqlite/fs/crypto, canales/fibras (actores = eventos de UI), y el
binario único de `ray build --native`.

**Fase 0 — funciona HOY, cero código nuevo** ✅ (28 ago 2026): binario que levanta el webserver
en `127.0.0.1` con puerto libre del SO (`tcp_listen(_, 0)` + `local_port`) y abre el navegador
del sistema cuando el servidor ya acepta (sondeo con `tcp_connect_timeout`); salir desde la UI
con `POST /quit` → `exit(0)` en fibra aparte. Documentado como patrón en MANUAL §14 + ejemplo
ejecutable `examples/web/desktop/` (verificado VM y nativo).

**Los cinco huecos reales, en orden de dureza:**

1. **`std/ui`: ventana + webview nativo** — el arco duro (~std/audio ×3). NO es FFI-able por el
   usuario (exige callbacks C→raylang, la limitación conocida): subsistema del runtime como
   audio/watch. La lección de cpal (M145) aplica: `wry` exige headers GTK/WebKit en BUILD en
   Linux → la vía coherente es A MANO — WKWebView por mensajes objc en macOS (frameworks
   siempre presentes, enlace limpio), WebKitGTK por `dlopen` en Linux, Windows DIFERIDO honesto
   (cerrado en M179, sep 2026: Win32 a mano + WebView2 por el crate `webview2-com`, DESIGN §171)
   (COM a mano es brutal; ahí se re-evaluaría un crate).
2. **Contrato del hilo principal**: AppKit/GTK exigen poseer el main thread y su loop. Diseño
   que encaja: `ui.run()` captura el hilo principal y los eventos llegan por un **`Channel`**
   (precedente exacto de `signals()`: self-pipe → canal → la fibra aparca). La app vive en
   fibras; la UI es un actor más — cero conceptos nuevos.
3. **IPC JS↔raylang — el atajo grande: NO inventar nada.** El webview carga del webserver
   embebido y habla fetch/WS con los handlers de `packages/web`: el framework ES el puente
   (127.0.0.1 + puerto aleatorio + token, el hardening estándar). Scheme custom (`app://`)
   después, si hace falta offline/sin-puerto.
4. **Assets embebidos**: los templates ya compilan al binario, y el patrón autocontenido
   existe (verificado en store: imágenes SVG GENERADAS en código + templates); pero los
   estáticos de archivo (el `dist` de Astro de store, css, fuentes) se sirven DESDE DISCO vía
   `static_files_cached` — deliberado allí ("editable sin recompilar"), insuficiente para el
   binario-único de una app de escritorio → `ray build --native --embed assets/` (útil mucho
   más allá de UI). El webserver ganaría un `static_embedded` que sirva de ese espacio.
5. **`ray bundle`**: `.app` con icono/Info.plist (barato: es una estructura de carpetas),
   `.desktop`/AppImage; firmado/notarización después. Tooling puro.

**Faseo**: F0 patrón navegador (documentar) → F1 `std/ui` macOS (ventana + webview + `eval_js`
+ canal de eventos) → F2 Linux por dlopen + embed + `ray bundle` → F3 menús/diálogos/tray/
updater.

**F1 ✅ (29 ago 2026, M146, DESIGN §143)**: `std/ui` entregada — open/eval_js/eventos/close,
tres motores byte-idénticos, headless para CI, ejemplo `examples/web/desktop_window/`. La
bifurcación (b) se resolvió con un tercero: NO hay `ui.run()` — el runtime captura el hilo 1
transparente (VM: estaba ocioso en el `join()`; nativo: el main emitido mueve el programa a un
hilo del SO — jamás a una fibra: payload de pánico, pila e `in_fiber()`). Diferidos de v1 a
dogfood: eval con retorno (ABI de blocks), más kinds de evento (resize/focus), scheme `app://`.

**F2 ✅ (29 ago 2026, M147/M147c/M147d, DESIGN §144)**: `std/embed` (+ `static_embedded` +
`ray dev` recarga assets sin reiniciar), `ray bundle` (.app/.desktop) y el backend GTK3+WebKitGTK
por dlopen — el contrato de std/ui en los DOS sistemas. ⚠️ PENDIENTE honesto: la ventana GTK
real no se ha visto en pantalla (validada por compilación cruzada + headless + negativo de CI);
primer usuario con desktop Linux = el dogfood.

**F3 v1 ✅ (29 ago 2026, M148, DESIGN §145)**: menús (estándar automático — el fix del
portapapeles del webview — + custom por datos con eventos `"menu"`+tag) y diálogos de archivo
(open/folder/save, modales, `RAY_UI_PICK` en headless). QUIRÚRGICO por doctrina — DIFERIDOS a
dogfood: **tray** (NSStatusItem barato, sin caso de uso aún), **notificaciones**
(UNUserNotificationCenter exige bundle+autorización → encaja tras `ray bundle` cuando un
dogfood lo pida), **updater de apps** (arco propio), **aceleradores de teclado GTK**
(GtkAccelGroup), **⌘Q como evento** (hoy `terminate:` sale directo, estándar de macOS; un
app-delegate lo convertiría en evento interceptable). Siguiente: §80b (móvil) cuando toque.

**DECISIÓN FIJADA (28 ago 2026, con el usuario): el camino es WEBVIEW, sin ambigüedad.** Bindear
toolkits nativos completos (AppKit/UIKit/GTK/WinUI) o construir renderer propio eclipsaría al
lenguaje y quedaría a medio hacer — no es opción para el tamaño del proyecto. Lo "nativo" se
invierte donde de verdad se SIENTE: menús, atajos del SO, diálogos de archivo, tray,
notificaciones, dock (superficies chicas, bindeables a mano — el patrón objc/dlopen de audio).
`std/ui` es una PRIMITIVA ventana+webview, no un framework: si un dogfood exige un widget
nativo concreto, se añade quirúrgicamente, no por doctrina.

**Bifurcaciones de diseño anotadas** (no decidir en solitario al ejecutar): (a) a-mano vs
wry/tao — la inclinación es a-mano por la lección cpal, pero Windows puede forzar el crate;
(b) el contrato exacto del main thread en el runtime de fibras (¿`ui.run` no retorna? ¿main
migra a fibra?); (c) IPC por webserver propio vs scheme custom (v1: webserver).

**Impacto**: ALTO en valor (el pitch "apps de escritorio en un binario con el framework web del
propio lenguaje como UI" es diferenciador real), ALTO en esfuerzo (F1 es el mayor subsistema de
runtime desde las fibras). Ninguna decisión pendiente lo bloquea; F4 (assets/bundle) son
independientes y pueden adelantarse.

**§80b — Móvil (iOS/Android), la extensión sobre los MISMOS cimientos** (el camino que Tauri
2.0 validó: mismo core, móvil encima). A favor desde ya: el nativo compila en principio a
`aarch64-apple-ios`/`aarch64-linux-android` (AOT puro — sin choque con la prohibición de JIT de
Apple; kqueue ES Darwin, epoll en Android; rustls/rusqlite/corosensei compilan); el webview de
iOS es WKWebView — la MISMA API que macOS, la F1 de escritorio paga el 80% del peaje de iOS; el
IPC por webserver embebido está permitido en ambas plataformas; `--embed` pasa de conveniencia
a REQUISITO (las stores prohíben descargar código/UI). Lo genuinamente nuevo: (1) el
transpilador debe poder emitir LIBRERÍA (`staticlib`/`cdylib` con entrada invocable), no un
`main` — una app móvil es un shell UIKit/Activity que llama a tu código; (2) shells por
plataforma generados por `ray bundle --ios/--android` (plantilla Xcode / Gradle+JNI); (3) el
puente de ciclo de vida (background/foreground/memoria) por el mismo canal de eventos; (4) la
muralla operativa (firmas, provisioning, emuladores, review). Android WebView vía JNI es la
única pieza de UI sin precedente en el arco. ORDEN: escritorio primero (feedback en segundos,
sin firmas) → iOS (reusa objc/WKWebView de F1) → Android.

**iOS ✅ (31 ago 2026, M149, DESIGN §146)**: `--lib` (staticlib + `ray_start()`) + backend
shell de std/ui (`ray_ui_set_handlers`/`ray_ui_push_event`) + `ray bundle --ios` (proyecto
Xcode generado: shell ObjC + xcconfig por SDK + pbxproj sintético). VERIFICADO EN SIMULADOR
Y EN DISPOSITIVO FÍSICO (dogfood del usuario, 31 ago: la app corriendo en su iPhone — el
camino Xcode+team de firma funciona tal como se documentó). Diferidos: asset catalog cableado
al pbxproj, x86_64-sim (Macs Intel), notificaciones/tray móviles. **Android ✅ EJECUTADA como M156**
(sep 2026, DESIGN §150): cdylib con los símbolos JNI dentro (vtable a mano, cero deps — ni
cargo-ndk: el NDK se inyecta por env), shell Gradle/Java + WebView, `ray bundle --android` con
`--android-abi`. Validado T3 en emulador (webserver embebido + el ciclo IPC completo en
pantalla). Hallazgo: bionic usa `__errno` (el brazo android-aware de M38 llevaba el símbolo de
glibc — jamás ejercitado). Diferidos: AAudio ✅ (M158), icono ✅ y keystore de
release ✅ (M160, DESIGN §153b: `--icon` genera los `mipmap-*/ic_launcher.png` multi-densidad
vía sips — legacy v1, el ADAPTIVE de capas sigue diferido — y la firma va por
`keystore.properties` condicional en el build.gradle generado, cero secretos en ray.toml,
con keystore+properties PRESERVADOS al regenerar). Siguen diferidos: adaptive icon, gradle
wrapper, x86_64 probado en emulador Intel, `versionCode` incremental (hoy fijo en 1 — Play
exige incrementos), sonido audible en dispositivo físico.

## 81. Hallazgos del dogfood raydesk — un LLM construyendo una app solo con el MCP (ago 2026)

**El experimento**: pedir a un LLM que construya una app de escritorio real (raydesk: ventana +
servidor local + persistencia) usando SOLO el MCP de raylang. Salieron 2 bugs (arreglados en el
PR de quick-wins: coma final en llamadas/params; docs de kv/mkdir + ray_doc con métodos de
trait + diagnóstico de colisión con builtins + límites del sandbox declarados en las
instructions/llms.txt) y estos huecos REALES, clasificados:

1. **`std/http` mínimo (lado servidor)** — el hallazgo gordo. El patrón de escritorio dice "tu
   webserver embebido", pero el único webserver vive en `packages/net` (Tier 2) y el sandbox
   del MCP no resuelve paquetes → el LLM reescribió a mano el parseo de request/Content-Length/
   respuestas… y cayó en la trampa clásica (leer por `socket_read` string-lossy y partir un
   UTF-8 multibyte entre trozos — bug latente en raydesk). DECISIÓN DEL USUARIO (31 ago): NI
   `std/http` nuevo NI embeber el Tier 2 — el camino es el FLUJO REAL: el agente descubre los
   paquetes en el índice público (github.com/ray-language/ray-index, `ray search`), los añade
   con [dependencies] y valida con el modo proyecto del MCP (punto 2) o el binario. Las
   instructions/llms.txt enseñan ese flujo ("work like a developer, not a snippet machine").
   `std/http` queda APARCADO: re-evaluar solo si el dogfood muestra que aún se reescribe
   boilerplate con el flujo nuevo.
2. **MCP modo proyecto — ✅ HECHO en el mismo PR** (decisión del usuario: "esa limitación
   debe desaparecer"): `ray_check`/`ray_run`/`ray_test` aceptan `path` (archivo o directorio)
   y corren con el cwd en la raíz del ray.toml más cercano — módulos propios y paquetes de
   [dependencies] resuelven como en `ray run`; un directorio corre la entrada por defecto o
   la suite entera. El modo `code` queda para experimentos autocontenidos. Confinamiento
   (fuel/heap/plazo) intacto.
3. **Puente IPC JS→raylang de primera clase en `std/ui`** — ✅ EJECUTADA como M152 (DESIGN
   §147; macOS + headless en el PR1, GTK + shell iOS en el PR2): `window.ray.send(text)` →
   evento `"message"` por el MISMO stream de `next_event()`/`events()` (el `ui.on_message()`
   del sketch se descartó razonado: consumidor único, un canal filtrado robaría eventos).
   Diferidos del arco: payload JSON ✅ y request/reply ✅ EJECUTADOS como M157 (DESIGN §151 —
   el reply NO exigía el ABI de blocks: Promise en el shim + eval_js de vuelta, cero nativo);
   fan-out ✅, aislamiento de frames ✅ y cap de cola ✅ EJECUTADOS como M159 (DESIGN §153):
   `ui.split_events() -> (messages, other)` (fibra-bomba única, puro raylang), guarda
   `isMainFrame` en macOS/iOS (GTK/Android quedan sin aislamiento del handler — límite de
   plataforma, documentado en MANUAL; el shim sí es main-frame-only en todas) y cota dura de
   la cola (65536; descarta el "message" más viejo, jamás un "closed"; aviso stderr
   throttled). Quedan: scheme `app://` (sigue en §80), evento sintético "dropped" (hoy solo
   stderr), aislamiento de frames en GTK/Android si sus APIs lo permiten algún día.
4. **`ray fmt` y la tupla-tras-bloque** — ✅ EJECUTADA como M153 (DESIGN §148, SPEC §5): se
   resolvió en la GRAMÁTICA (la regla de Rust — la forma-con-bloque en posición de sentencia
   termina en su `}`), no en fmt. Cero código real dependía del comportamiento viejo; el
   selfhost congelado conserva la regla vieja (divergencia latente registrada; portar al
   descongelar y no meter la forma nueva en examples/ hasta entonces). Seguimiento aparte:
   verificar la gramática tree-sitter (conflicto GLR declarado). Texto original: que `fmt`
   inserte el separador (o que el
   parser resuelva a favor de la tupla tras `if`/`while` SIN else). Tocarlo es tocar la
   gramática — clasificar como decisión de diseño, no quick-win. Impacto: BAJO-MEDIO.

5. **Helper de estado-de-app en `web`** — ✅ EJECUTADA como M154 (DESIGN §148b): `web.state`
   (gemelo de sessions sin cookies, mismo interruptor RAY_DEV_RELOAD + `state_memory()`) con
   `state_incr` ATÓMICO sobre el `incr`/`set_if` nuevos de `StoreOps` en std/kv (mensajes de
   datos al actor — `update(fn)` descartado por §61); receta actor en MANUAL §15 (cierra la
   promesa rota de REFERENCE §11); `web` a 0.3.0, REPUBLICADO al registro (1 sep 2026, verificado E2E con ray add).
6. **Ronda 2 — resueltos en M150**: split bind/serve (`listen_on` — mata la micro-carrera del
   puerto efímero), `ray_doc` con `path` (símbolos de proyecto y paquetes), REFERENCE §11 con
   el paquete `web` y kv completo. La republicación ✅ HECHA (31 ago 2026): `net@0.2.0` y
   `web@0.2.0` en los repos espejo (tags `v0.2.0`) e índice actualizado vía
   `tools/publish-packages.sh`; verificado E2E — `ray add web` en un proyecto fresco trae
   `static_embedded`/`listen_on` y el programa compila y sirve.

7. **Ronda 3 — resueltos en M151** (PRs #209/#210, 31 ago 2026): la firma iOS sobrevive a
   `ray bundle --ios` (`[ios] development_team` en ray.toml + preservación del xcconfig
   anterior — muere el `rebuild.sh` de raydesk); `ui.app_menu(name, items)` puebla el menú de
   aplicación de macOS (tag `"role:about"` = About nativo; `name` re-titula el menú bajo
   `ray run`); `ray_doc` con nombre de módulo a secas lista la superficie pública entera.
   También cayeron de esta ronda, en PRs previos: el terminal envenenado por SIGTERM en crudo
   (#207) y el shell iOS con UIScene (#206). Cerrados después: el puente IPC (3, M152) y el
   helper de estado (5, M154 `web.state`); la tupla-tras-if (4) sigue clasificada como decisión de gramática.

Contexto compartido de los 4: el MCP es ya la puerta de entrada real de los agentes al
lenguaje — lo que no se ve desde ahí (paquetes, proyectos, superficie por métodos) para un
agente NO EXISTE. La contramedida barata (declarar límites y el Tier 2 en instructions/
llms.txt) quedó hecha; estas cuatro son las estructurales.

## 82. CI por niveles + preparación para contribuidores (ago 2026)

Decisión del usuario (31 ago): seguir en **main única** (trunk-based, sin rama `dev`
intermedia — el doble merge y la pérdida de bisección no compensan).

1. **CI por niveles** — ✅ HECHO (31 ago 2026): en PRs, `ci.yml` salta corpus nativo, campaña
   diferencial y los dos builds de release (gate `if: github.event_name != 'pull_request'`);
   main post-merge corre todo; nightly (cron) lo prolongado (ya existía). DESVIACIÓN razonada
   del boceto: el PR conserva la batería completa de `cargo test` (los E2E son la red real —
   el bug del terminal crudo de #207 lo cazó un E2E; "tests dirigidos" en CI sería una
   selección sin el grafo del loader = huecos), así que el PR queda en ~la mitad, no en ~5
   min. Sigue habiendo job Linux completo en cada PR (el dev local es macOS).
2. **Path filters** — ✅ HECHO (mismo PR): `paths-ignore` de `**.md`, `book/`, `docs/`,
   `site/` y `LICENSE*` en push y PR (`examples/` y `packages/` NO se ignoran: son código que
   el corpus y las suites ejercitan). OJO futuro: si algún día se exigen checks obligatorios
   (branch protection), un PR solo-docs no tendrá corridas — GitHub lo trata como "pendiente";
   habrá que pasar a la pareja paths-ignore + workflow gemelo no-op, el patrón documentado de
   GitHub.
3. **Preparación para contribuidores** — ✅ EJECUTADA como M162 (2 sep 2026, DESIGN §155):
   CONTRIBUTING.md (inglés: quick start, tests dirigidos, SPEC-first, mapa de docs-contrato,
   la política bilingüe explicada, byte-identidad, Conventional Commits en español),
   CODE_OF_CONDUCT (Covenant 2.1, dev@rayala.org), CODEOWNERS (@roberto-ayala), plantillas
   de issues (bug con los 3 motores; feature apuntando al flujo de IDEAS) y las de PR
   migradas a inglés; branch protection en main CON BYPASS DE ADMIN (PR + checks requeridos
   `clippy · test · build` y `build wasm32 (playground)`, 0 aprobaciones,
   enforce_admins=off → el flujo docs-directo-a-main del mantenedor sigue) y el "OJO futuro"
   del punto 2 ejecutado: workflow gemelo no-op `ci-docs.yml` (mismos nombres de jobs,
   dispara solo en los paths ignorados) para que un PR solo-docs no quede colgado. DIFERIDO
   (cuando llegue el primer contribuidor real): subir a 1 aprobación + CODEOWNERS review,
   valorar merge queue (cubre el hueco de dos PRs verdes que chocan al juntarse),
   enforce_admins=on. Rama larga solo como release branch de mantenimiento (`v1.4.x`) cuando
   haga falta backportear, jamás por adelantado.

Impacto: BAJO (infra, reversible). Complemento local: `make ci`/hook pre-push como primera
línea, nunca como sustituto del CI.

## 83. Protocolo gráfico de terminal en `std/term` (sep 2026, pedido del juego 1942)

Emergió del dogfood del juego 1942 (TUI): dibujar SPRITES/imágenes reales en el terminal, no
solo celdas de texto. ✅ **EJECUTADA como M161** (sep 2026, DESIGN §154), decidida por el
usuario a **kitty-solo** (el moderno y flexible; lo hablan kitty/Ghostty/WezTerm):
`transmit_image`/`place_image` (el patrón de juego: subir una vez, colocar por frame) +
`draw_image`/`draw_png` + `clear_image(s)` + los ladrillos puros `kitty_chunks`/
`parse_graphics_reply` — todo raylang puro sobre M143 (cell_px) + M144 (Image RGBA8 = f=32) +
std/base64, cero builtins. Corrección de esta ficha: la afirmación original "capabilities()
ya detecta kitty_graphics por query APC real" era FALSA (M143b la dejó como heurística de
env, doc: "deferred") — M161 ejecutó esa sonda APC de verdad (con tty; bajo tmux da false,
correcto). Diferidos: **sixel** (el clásico DEC — xterm/mlterm/foot; exige cuantización a
paleta 256), iTerm2 inline images (OSC 1337, nicho mac), animación/z-index de kitty por
superficie propia (hoy: vía `kitty_chunks` a mano), passthrough tmux. Impacto restante: BAJO
(el nicho sixel).

## 84. raylang en Windows de verdad (sep 2026) — instalación ✅ HECHA (M165, DESIGN §158); runtime PENDIENTE

Antes de anunciar el lenguaje: la release publicaba `raylang-x86_64-pc-windows-msvc.zip`, pero
`install.sh` abortaba en Git Bash, `ray upgrade` decía "not supported", el sitio decía "descarga
el zip" y ningún job de CI probaba el binario de Windows. **Hecho en M165**: `install.ps1`,
`install.sh` delegando, `ray upgrade` con zip + apartado del `.exe`, job `windows-latest` en CI y
humo del instalador en `release.yml`; tabla de estado en PRODUCTION.md §Windows.

Primer bug real de un usuario en Windows (2 sep 2026, app `store`): el lock de dependencias no
verificaba por CRLF → ✅ M166 (DESIGN §159).

**Pendiente, por orden de valor** (impacto: MEDIO — plataforma, no lenguaje):

1. Distribución nativa: bucket propio de Scoop (`ray-language/scoop-bucket`, cero aprobaciones,
   actualizable desde `release.yml`); winget cuando lo pidan usuarios (PR a `microsoft/winget-pkgs`
   por versión).
2. ~~Build `aarch64-pc-windows-msvc` en la matriz de release~~ ✅ **M185** (DESIGN §177): **no**
   cruzada desde el x86_64 sino NATIVA en el runner `windows-11-arm` (rustup y clang se instalan en
   el job; `ring` exige clang en arm64-msvc), con el humo de `install.ps1` contra el zip recién
   subido. `install.ps1` y `ray upgrade` eligen la arquitectura solos; el instalador repliega a la
   x86_64 si se fija a mano una versión anterior a la primera con asset ARM64.
3. Los huecos del runtime: `std/process` (CreateProcess + pipes; el diseño de §53 asume fork/exec),
   `std/term` crudo (Console API / VT), ~~`signals()` (SetConsoleCtrlHandler)~~ ✅ M168 (W1 de
   docs/windows.md), `fs.chmod` (sin equivalente: documentar). Cada uno es un arco propio; ninguno bloquea a un usuario de servidor.
4. El poller: IOCP o `wepoll` para el p99 bajo carga; hoy fallback honesto.

## 85. Toolchain autocontenida para `ray build --native` — sin instalar Rust a mano (sep 2026) — 1 + 2a ✅ HECHAS (M171, DESIGN §163)

Pregunta de origen (3 sep 2026): en un equipo recién instalado, `ray build --native` falla porque
no hay `cargo`. Hoy `build_native_cargo` lanza el `cargo` del PATH; si no está, sale con 65 y
sugiere `--without mimalloc,ahash` para caer al `rustc` pelado — que tampoco está. Y aunque
estuviera, la primera compilación descarga crates (ring, rustls, corosensei): sin red también
falla. El usuario tiene que instalar rustup por su cuenta, contra la prioridad DX del proyecto
(la toolchain es parte del alcance de cada feature). Lo que NO desaparece en ninguna opción salvo
la 4: el **enlazador del sistema** (Xcode CLT / `build-essential` / MSVC Build Tools), que
`rustc` necesita igualmente.

**Opciones clasificadas** (impacto: MEDIO — tooling/CLI, cero cambios en el lenguaje ni en el
transpilador; todo vive en `src/cli.rs` y en `release.yml`):

1. ✅ M171 — **`ray toolchain install|status` — rustup privado bajo demanda** (recomendada, núcleo).
   Descarga `rustup-init` como ya hace `ray upgrade` con los assets de release y lo instala con
   perfil `minimal` en `~/.ray/toolchain` (`RUSTUP_HOME`/`CARGO_HOME` propios): no toca el Rust
   del usuario ni su PATH. `build_native_cargo`/`build_native_rustc` resuelven la herramienta en
   orden `RAY_CARGO`/`RAY_RUSTC` → PATH → `~/.ray/toolchain/bin`; si falta, `ray build --native`
   lo propone (o lo ejecuta con confirmación) en vez del error actual. Coste: ~200 MB la primera
   vez; el mensaje debe ser honesto sobre el enlazador del sistema (en macOS `xcode-select
   --install`; en Windows Build Tools o el target `-gnu`). Fija además la versión de rustc que
   raylang prueba en CI → habilita la 2b.
2. **Builds sin red tras la instalación** (complemento de la 1). ✅ M171 **2a** vendoring: un asset por
   release `ray-runtime-vendor-<versión>.tar` (`cargo vendor` de `crates/ray-runtime`) que
   `ray toolchain install` deja en caché y el proyecto Cargo generado usa vía `.cargo/config.toml`
   (`[source.crates-io] replace-with`). **2b** `libray_runtime.rlib` precompilado por triple en CI
   y enlace con `rustc --extern`: elimina Cargo del todo, pero el formato del rlib se acopla a la
   versión exacta de rustc → solo viable con la toolchain fijada de la 1. Preferir 2a (robusto);
   2b solo si el tiempo del primer build frío (ring+mimalloc) resulta inaceptable.
3. **Binario único VM + payload, sin toolchain** (entrega rápida, ortogonal a las anteriores).
   `ray build --bundle-vm` (o modo de `ray bundle`) copia el propio ejecutable `ray` y le anexa el
   programa (bytecode o fuente + módulos + `[native] embed`) al final con un marcador; al arrancar,
   `ray` detecta el payload y lo ejecuta en la VM. Un archivo, arranque inmediato, cero Rust,
   funciona en Windows hoy (evita la asimetría de docs/windows.md §4). Es lo que hacen `deno
   compile` y los self-extracting de Go. No es código máquina ni rendimiento nativo: se documenta
   como "distribuir sin compilar", no como sustituto de `--native`. Impacto: BAJO (loader de
   payload en `main`, ~1 día).
4. **Backend AOT sin rustc** (Cranelift enlazado en `ray`: `cranelift-object` emite `.o`, enlaza
   `ld`/`lld`). El único camino "mismo binario y nada más", pero significa reescribir el backend
   nativo (hoy transpilador a Rust apoyado en `ray-runtime`: fibras, TLS, SQLite — que seguiría
   necesitando precompilarse por triple). Mismos argumentos que descartaron C2 (JIT cranelift).
   💤 NO recomendado; solo como arco largo si el nativo deja de ser transpilador.

**Descartadas**: embeber rustc en `ray` (sin API estable de librería, cientos de MB); servicio de
compilación remota (rompe offline y el modelo de proyecto sin telemetría).

**Plan sugerido**: arco «toolchain autocontenida» = 1 + 2a (subcomando, resolvedor de
`cargo`/`rustc`, asset vendor en `release.yml`, tabla en docs/build.md y PRODUCTION.md) y la 3
como hito independiente previo o paralelo. **Ejecutado en M171** (DESIGN §163): 1 + 2a completas;
`install` no ejecuta `ray build` solo (propone), y la 3 (binario VM+payload) queda PENDIENTE como
hito propio. Encaja con Windows (§84): en la 1 el instalador puede
elegir `-gnu` para no exigir Build Tools.

## 86. Mejoras impulsadas por `ray-remote` — cliente RFB de escritorio (sep 2026)

Dogfood de `ray-apps/ray-remote` (4.500 líneas: RFB/VNC, DH de Apple sobre 4096 bits, cuatro
fibras, `std/ui` + `ray bundle`). Su `docs/raylang-feedback.md` deja 16 entradas verificadas
contra 1.6.4; el plan completo, con lotes, tamaños e hitos M188–M194, está en
[docs/plan-ray-remote.md](docs/plan-ray-remote.md). Resumen por impacto:

| Lote | Contenido | Impacto |
|---|---|---|
| A bugs | `ray test` dice "all passed" con 0 tests y un módulo sin compilar · `ray fmt` desprende comentarios trailing y colapsa `else if` a 300 columnas · `close` con emisor bloqueado revienta + falta `try_send` · mensajes (`!` sobre entero → `~`, `from`, `break`, `ray run --`) | **alta**: el formateador no es seguro de aplicar; los canales acotados no se pueden cerrar |
| B SPEC | ✅ M192 literales con sufijo + amplios `u64` · cuenta de desplazamiento `int` · `from` contextual | media: cripto a mano sin casts ni descomposiciones |
| C stdlib | ✅ M193 `std/inflate` incremental (ZRLE/Tight, permessage-deflate) · ✅ M194 `std/crypto/{md5,aes,des}` (MD5/DES/3DES/AES, código y vectores ya en la app) · ✅ M195 `std/bigint` con `modpow` en runtime (`num-bigint`; 5 s → ms al conectar) | **alta** para protocolos reales |
| D decisión | ✅ M191 `break`/`continue` en forma mínima (la bandera no corta el cuerpo: bug real ×3) · ✅ M196 `pub fn` con nombre de builtin en módulo cualificado (escape `builtin.f`) · closure sin anotación con valor | la decide el usuario |

Transversal: MANUAL en negrita "lo que `spawn` captura se copia; entre fibras solo se comparten
canales y handles" (bug real en la app), `bytes` `+` lineal vs `[int]`+`bytes_of`, y
`Channel.bounded` en `ray_doc`/MANUAL (hoy el manual cita `channel(n)`, que no existe).

## Cómo usar este archivo

- Cuando una idea madure y se comprometa, se **mueve** a [DESIGN.md](DESIGN.md) con su hito, y lo
  que quede aquí es su clasificación de impacto.
- Cuando aparezca una idea nueva, se **agrega aquí** con su clasificación de impacto, no
  directamente al diseño.
- Antes de cada arco grande, revisar este archivo: puede que alguna decisión "tardía" deba
  adelantarse por una restricción de arquitectura.
- El **orden de las secciones numeradas es cronológico** (por cuándo se clasificó la idea), no por
  importancia ni por estado: una sección puede estar ya ✅ ejecutada. Lo entregado se lee en
  [CHANGELOG.md](CHANGELOG.md); lo vigente, en [SPEC.md](SPEC.md) y [REFERENCE.md](REFERENCE.md).

## 87. Mejoras impulsadas por `ray-sublime` — editor con el ecosistema de Sublime Text (sep 2026)

Dogfood de `ray-apps/ray-sublime` (motor de regex con backtracking, lectores de YAML/plist/ZIP/
JSON relajado, motor de `.sublime-syntax`, `std/ui` + `web`). Su `IDEAS.md` deja 33 entradas por
etapa; verificadas contra 1.10.0 y ordenadas en [docs/plan-ray-sublime.md](docs/plan-ray-sublime.md)
(hitos M211–M219 + decisiones). Resumen por impacto:

| Lote | Contenido | Impacto |
|---|---|---|
| G bugs | `std/regex` acepta look-around/`\p{}`/backrefs y revienta (ICE) en la primera búsqueda — y el pánico en un worker **cuelga** el proceso · `impl Ord` + `sort` corre en la VM y rompe el nativo (`E0277`) | **alta**: ramas perdidas y procesos colgados |
| H checker/stdlib | `s[i]` cuadrático (370 ms vs 36 ms a 40 k chars) · `push(Option.None)` no infiere del parámetro · sin `sort_by` · sin `fs.remove_all`/`temp_dir` | media-alta: lo repite cualquier programa que procese texto |
| I tooling/docs | `ray check`, `ray doc std/x`, `RAY_UI_TRACE`/`RAY_UI_EXIT_AFTER_MS` en headless, `RAYLANG_MAX_DEPTH`, mensajes (`fn u32`, módulo que tapa un builtin), docs (fmt canónico, `trim`, `s[i]` vs `bytes`, `Set`) | media: barato y transversal |
| J formatos | `json.parse_relaxed` (1 876 archivos) · `std/zip` lectura (98) · yaml/plist a decidir | media |
| K decisión | `return` como expresión `never` · `@derive(Clone)` · intérprete embebible (§88 futuro) · trazas sin editar código | la decide el usuario |

Posterior: ray-sublime §85 (cada carga de un `bytes` copiaba el búfer; el 92 % del arranque) → ✅ M261
(`Arc<[u8]>` en la VM, DESIGN §248); ray-sublime §94 (el maestro del pty se heredaba sin `CLOEXEC`;
`Proc.pid`/`Proc.hangup`) → ✅ M264 (DESIGN §249); §95 (la vía MCP no dice que `fetch` es Tier-2 ni
que `ray_doc` resuelve dependencias con `path`) + §97 (`fs.real_path`) → ✅ M265 (DESIGN §250);
§96 (`std/keychain`) → ✅ M266 (DESIGN §251); §95.3 (`ray search` por palabra clave: pide
descripción/keywords en el índice) → pendiente (§92 de este archivo). Datos sin trabajo asociado: brecha VM/nativo 26× (bucle) y **121×** (Map + bytes + E/S); 39 % de
los 6 226 patrones reales de sintaxis usan look-around. La entrada 31 (`fmt` rompe parches) no se
reproduce con 1.10.0.

## 88. `Rc<str>` en la VM con aislamiento por fibra explícito (sep 2026) — 💤 pendiente de decisión

Origen: M233 (DESIGN §223) recuperó dos tercios del coste que M213 dejó en los bucles de strings,
pero el tercio restante es el propio `Arc<str>`: 3,9 ns por clon+drop (dos atómicas) frente a
0,1 ns de `Rc` y 8,3 ns del clon de `String` anterior (medido en Rust con mimalloc). En
jsonserialize son ~10 clones/drops por iteración → +27 % frente a 1.10.0 aún.

Qué haría falta para `Rc<str>`: (a) `unsafe impl Send` para la fibra/heap con la invariante "un
string nunca es alcanzable desde dos fibras": `transfer_value` copia los `Str` al cruzar heaps
(hoy comparte el `Arc`), y los valores aparcados en canales viajan ya transferidos; (b) las
constantes (`CompiledFn::consts`, compartidas entre workers) no pueden ser `Rc`: o se copian al
cargar (vuelve el memcpy de 1.10.0, 8 ns) o se representan sin refcount (`HeapValue::Lit(&'static
str)` con el programa filtrado, o un índice a la tabla); (c) la caché de `s[i]` (thread-local
que retiene el string) pasa a la fibra. Impacto: MEDIO (toca `gc`, `sched`, `transfer`, y un
`unsafe` nuevo que hay que inventariar en SECURITY). Ganancia esperada: el +10–25 % restante en
bucles de strings pequeños. Decisión del usuario; medir con `benchmarks/poly` antes y después.

## 89. Auto-actualización de apps: `std/update`, manifiesto firmado y `ray release` (sep 2026) — ✅ HECHA (M246–M249, DESIGN §235–§238; publicada en v1.21.0)

Origen: ray-sublime pidió "New Window" y el análisis mostró que un proceso nuevo necesita dos
cosas que raylang no tiene (saber cómo relanzarse y lanzar un hijo que sobreviva al padre); la
misma pareja es la mitad de un updater, y **toda app de escritorio construida con raylang va a
necesitar actualizarse**. Decisión (13 sep 2026, con el usuario): estandarizarlo en el lenguaje y
la toolchain, con firma y notarización en `ray bundle`. Cuatro hitos:

- **M246 — relanzarse y desacoplar** (S/M). `process.self_command() -> [string]`: la línea de
  comandos que reproduce este programa (nativo/bundle → `[exe]`; `ray run`/`ray dev` →
  `[ray, "run", entrada]`, honesto con el motor). `Cmd.spawn_detached() -> Result<int, string>`:
  lanza y se olvida (pid); Unix `setsid` + stdio a `/dev/null` sin bombas ni grupo compartido;
  Windows `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` y sin Job Object: el hijo sobrevive al
  padre. Tres motores; Windows verificado en la VM.
- **M247 — `std/update` y el manifiesto** (M). Formato `update.json`: `app` (id), `version`,
  `notes`, `min_version`, `artifacts` por `<platform>-<arch>` (`url`, `sha256`, `size`) y
  firma Ed25519 en el archivo hermano `update.json.sig` (hex, sobre los BYTES del manifiesto: sin
  canonicalizar); clave pública incrustada en la app (`[app] public_key` en ray.toml → bundle). Librería: `check(url, public_key) ->
  Result<Option<Release>, string>` (None = al día; compara con `current()`), `download(release)
  -> Result<Package, string>` (a temporal; verifica tamaño y sha256), `apply(pkg) -> Result<unit,
  string>` (macOS: `.app` nuevo junto al viejo + `rename` atómico; Windows: `app.exe →
  app.old.exe`, copiar, limpiar en el siguiente arranque; Linux: `rename` del directorio; bajo
  `ray run` → `Err("not a bundled app")`), `relaunch()` (M246), `current() -> Version` (la
  versión del bundle o `"dev"`). Política fuera: la app decide cuándo preguntar. Builtin
  `arch()` junto a `platform()`. Primer consumidor: `ray upgrade` reescrito encima (dogfood).
- **M248 — `ray release`** (M). `ray keygen` (clave Ed25519 en `~/.ray/keys/<app-id>`, la pública
  a `ray.toml [app] public_key`); `ray release` empaqueta por plataforma con nombre canónico
  (`<name>-<version>-<platform>-<arch>.zip`), calcula sha256, firma y escribe `update.json`;
  `--publish` opcional vía `gh release`. Cero infraestructura: el contrato termina en "estos
  archivos en una URL".
- **M249 — firma y notarización en `ray bundle`** (M/L). macOS: `codesign` con Developer ID
  (`[app] sign = "Developer ID Application: …"`, entitlements mínimos, hardened runtime) +
  `notarytool submit --wait` + `stapler` (credenciales por keychain profile: `[app] notary =
  "perfil"`); sin firma → ad-hoc como hoy, con aviso. Windows: `signtool` con certificado si `[app]
  sign` lo indica (opcional; sin él, SmartScreen avisa). Necesario para que `update.apply` en
  macOS 15+ no pida aprobación manual en cada versión.

Fuera de v1: deltas binarios, canales beta (segundo manifiesto: trivial después), rollback
automático (queda `app.old` en Windows y el bundle anterior renombrado en macOS/Linux hasta el
siguiente arranque). Riesgos: notarización exige cuenta Apple Developer y red en el CI de la app;
el reemplazo del bundle en macOS con la app abierta depende de que el Finder no la tenga
"traducida" (rename del directorio padre es atómico en APFS).

## 90. Tipos de ventana nativa: paneles flotantes, siempre encima, sin borde, pantalla completa (sep 2026) — ✅ HECHA (M260, DESIGN §247)

Pregunta del usuario tras M257: qué tipos de ventana de macOS tiene raylang y su equivalencia en
Windows/Linux. Hoy `std/ui` abre UN tipo: la ventana de documento (título, cerrar, minimizar y
redimensionar opcionales). Los tipos con equivalente limpio en los tres sistemas y que un editor
usa (paleta de comandos, panel de búsqueda flotante, modo presentación):

| tipo | macOS | Windows | Linux (GTK) |
|---|---|---|---|
| panel de utilidad flotante sobre la app | `NSPanel` utility, `setLevel: floating` | `WS_EX_TOOLWINDOW` + `WS_EX_TOPMOST` owned | `type_hint UTILITY` + `transient_for` + `keep_above` |
| siempre encima | `setLevel:` | `HWND_TOPMOST` | `gtk_window_set_keep_above` |
| sin borde / transparente | `borderless`, `opaque NO` | `WS_POPUP` + layered | `set_decorated(false)` + RGBA |
| pantalla completa | `toggleFullScreen:` | maximizar sin borde | `gtk_window_fullscreen` |

Plan (M260): `WindowOptions` gana `kind` (`"document"`, `"panel"`, `"borderless"`),
`always_on_top` y `parent` (el panel queda sobre su ventana dueña; es lo que degrada un sheet);
`__ui_window` (M257) gana ops en caliente: `fullscreen`, `always_on_top`, `set_size`,
`set_position`, `center`, `minimize`, `maximize`. Lo que es solo de macOS (sheet, popover, HUD,
pestañas, `NSToolbar`) degrada a diálogo normal o se hace en HTML dentro del webview — no se
emula. Impacto: MEDIO (solo `std/ui` y el runtime; ninguna decisión de lenguaje). Precedidos por
M258 (mensajes + filtros de archivo ✅) y M259 (menú contextual).

## 91. Frontend con bundler externo (Vite) integrado en `ray dev` (sep 2026) — ✅ HECHA (M263, DESIGN §249)

Petición del usuario: facilitar apps de escritorio y móvil con **el framework frontend que el
dev quiera** (React, Vue, Svelte, Solid…). Los assets ya se sirven y embeben sin problema
(`[native] embed`, `ray://app/`), así que el build nativo y el bundle no eran el reto: lo era la
**DX en desarrollo** — hot reload del frontend conviviendo con el reinicio de `ray dev`.

Opciones analizadas: **A** proxy inverso HTTP+WebSocket dentro de `net/webserver` hacia Vite (un
solo origen, cero config en Vite; pero implementar proxy+upgrade WS y pasar cientos de módulos
ESM por raylang); **B** la ventana apunta a Vite en dev y al build embebido en prod, el modelo
de Tauri (`beforeDevCommand`+`devUrl`+`frontendDist`); **C** un plugin de Vite que lance
`ray dev` (invierte la propiedad); **D** bundler propio en Rust (enorme, y no es "el framework
que quiera"). Decisión: **B**, con el contrato declarado en `ray.toml` **sin nombrar a Vite**
(`[frontend] dev/url/build/dist`: lo cumplen Vite, Parcel, Astro…). Cero crates nuevos; Node es
dependencia del proyecto del usuario, nunca de la toolchain. A queda como posible modo
"transparente" futuro encima de B si el proxy de Vite resulta molesto.

Alcance entregado: `[frontend]` en el manifiesto; `ray dev` lanza/espera/exporta/termina el dev
server (grupo de procesos propio: `npm`→`sh`→`node` mueren juntos; Job Object en Windows);
`RAY_FRONTEND_URL` → `__ui_frontend_url()` (vacío en el nativo, patrón de M231/M234: lo fija la
toolchain, un binario no mira el entorno); `ui.app_url` y `app://` en `open`/`open_with`;
`ray build --native`/`ray bundle` corren `build` y embeben `dist`; `ray new --frontend
<plantilla>` sin correr npm (solo instrucciones, decisión del usuario). Impacto: BAJO (ninguna
decisión de lenguaje; `std/ui` + CLI). Pendiente: iOS en dispositivo real (Vite `--host` + IP
de la LAN, como Tauri) y el modo proxy (A) si hiciera falta.

## 92. Pendientes menores tras el arco de ray-sublime §95–§97 (sep 2026)

- ✅ M268 (DESIGN §253) — **`ray search` por palabra clave** (ray-sublime §95.3): `cmd_search` casaba solo el NOMBRE del
  paquete contra los archivos del índice, y `<nombre>.toml` (una sección por versión con
  `git`/`hash`/`yanked`) no tiene descripción ni palabras clave: `ray search http` no devuelve
  `net`. Hace falta ampliar el esquema del índice público (ray-index) con `description` y
  `keywords`/`modules` por paquete, que `ray publish` los rellene desde `ray.toml`, y que `search`
  los mire. Impacto MEDIO: toca dos repos y el formato del índice. Decisión del usuario.
- ✅ M267 (DESIGN §252) — **Bug del intérprete: dos métodos de trait con el MISMO nombre encadenados** (cazado al escribir el
  test de M266): `r.unwrap_or(Option.Some("x")).unwrap_or("?")` con `r: Result<Option<string>,
  string>` falla en `--interp` con "no match branch matched" dentro de `Option#unwrap_or`; la VM
  y el nativo lo hacen bien. Pista: `ufcs_sites` se indexa por `(línea, col, nombre)` y un `Call`
  encadenado comparte posición con su receptor (CLAUDE.md, gotcha UFCS); con el mismo nombre en
  los dos eslabones la clave colisiona y el lowering del intérprete aplica el destino equivocado.
  Impacto BAJO en producto (la VM es el motor) pero rompe el oráculo: arreglar como hito propio.
- ✅ M269 (DESIGN §254) — **`for where in …` rompía el nativo** (ray-sublime §98): el transpilador
  escapaba el USO de un identificador que es palabra reservada de Rust (`r#where`) pero no su
  DECLARACIÓN como variable de `for` (rango, arreglo, `(k, v)` de mapa, chars, `split`); el `for`
  sobre iteradores sí lo hacía. Todas las declaraciones pasan ahora por `mangle`.

## 93. Hallazgos de raystream — servidor de medios en raylang (sep 2026)

Dogfood de `~/Devs/labs/stream` en el Mac mini (`NOTES-raylang.md`, 16 entradas contra 1.26.0 y
net 0.2.0, todas con repro y coste medido). Estado:

| # | Hallazgo | Estado |
|---|---|---|
| 1 | `pub fn get` en la raíz rompe `std/json` (el override del prelude se filtraba a la stdlib) | ✅ M270 |
| 2 | `static_mount` lee el archivo entero para servir un `Range` (1 GB de RSS por 11 bytes) | ✅ M271 |
| 3 | Sin streaming con `Content-Length` ni keep-alive (`send_stream_response` fuerza chunked) | ✅ M271 |
| 4 | El framework `web` no tiene salida a streaming (`stream: []`): sin SSE ni medios | ✅ M272 |
| 5 | Un handler con estado para `serve_raw` no compila en nativo (closure `Rc` sin `Send`) | ✅ M271 |
| 6 | `ray check` exigía `main` en un módulo de librería | ✅ M270 |
| 7 | `llms.txt` sin tipos de retorno, sin `b[i]` ni `m.get(k)` | ✅ M273 |
| 8 | `struct Sub` fallaba con posición sintética `1000000666:1` y mensaje invertido | ✅ M270 |
| 9 | `std/image` solo decodifica PNG (JPEG para miniaturas) | ❌ no en std (M274): JPEG es un formato de consumo y en la VM iría por píxel; miniaturas con `ffmpeg`/`sips` vía `std/process` (un servidor de medios ya depende de ffmpeg); si un 2º proyecto lo pide, paquete Tier-2 `image` con feature del runtime |
| 10 | Bucles por píxel 43× más lentos en la VM que en nativo | 📊 anotado en PERFORMANCE (M274): techo estructural del intérprete (~1 µs por operación sobre `bytes`); regla: píxeles → nativo o caché; primitivas de bloque para `bytes` solo si aparece un 2º caso |
| 11 | `==`/`assert_eq` sobre enums derivados: error en la VM y E0369 en nativo (structs también) | ✅ M270 |
| 12 | `to_string` no aceptaba `Show` aunque la referencia lo prometía | ✅ M270 |
| 13 | Funciones no soportadas en nativo → stubs que panican; pedir opción de error | ✅ M273 |
| 14 | `ray fmt` recorta `0x0D` a `0xD` | ✅ M273 |
| 15 | No hay constantes de tipo array | ✅ M274 (arreglo de literales con semántica de literal inyectado; SPEC §const) |
| 16 | `@derive(Show)` no soporta campos array | ✅ M274 |
| 17 | `llms.txt` decía `char_from_code(n) -> char` (es `Option<char>`), en la lista que existe para no adivinar | ✅ M275 (dato corregido + guarda de CI que coteja cada firma citada contra `ray doc`) |
| 18 | El productor de `serve_file` bufferizaba 1 MB por conexión (cola de 4 × 256 KB: 144 MB de RSS a 32 clientes y −11 % de caudal) | ✅ M276 (cola 1 por defecto; trozo y cola ajustables con `serve_file_with`/`static_mount_with`/`sendfile_with`) |

## 94. `ray check --native`: la paridad con el nativo antes del empaquetado (sep 2026)

Origen: ray-sublime §102 (y antes §27 y §98): un programa pasa `ray build` y `ray test` —los dos
motores lo ejecutan— y falla al compilar nativo. Se descubre al empaquetar, y en un proyecto sin
`check-native` en su CI eso es el día del release. ray-sublime lo mitiga compilando nativo en cada
PR, que tarda minutos.

Propuesta: `ray check --native` (o `ray build --check-native`): transpilar y pasar `rustc` en modo
comprobación (`--emit=metadata`, sin enlazar ni cargo) sobre el proyecto Cargo generado con la
caché compartida. Segundos, no minutos; y en `llms.txt` como paso recomendado tras `ray test`
para quien despliega nativo. Impacto: solo CLI; no toca el lenguaje. Lo que NO resuelve: las
divergencias en tiempo de ejecución, que siguen siendo cosa del corpus y del harness diferencial.


## 95. Plugins: apoyo desde el lenguaje a apps extensibles, en dos niveles (sep 2026)

Origen: conversación con el usuario a raíz de ray-sublime IDEAS §6 («no hay intérprete
embebible»): un programa raylang ya arrancado —y sobre todo uno compilado nativo— no puede
cargar código que no venía en el binario. ray-sublime lo rodeó con su modelo de tres capas
(PLAN §2: JS en el webview, servicios por JSON-RPC en proceso aparte, contribuciones
declarativas); ninguna capa ejecuta raylang dentro del editor. Es el deseo más transversal de
cualquier app con plugins (editor, servidor con hooks, bot). No confundir con hot reload ni hot
swap (§48): aquí el host no cambia; se le añade código ajeno.

**Lo que ya existe y lo que falta.** Actores con heap aislado y canales que cruzan heaps
copiando (M38); `run_program_with_limit` con combustible por instrucciones y tope de heap; un
loader que compila proyectos multi-módulo y un checker que valida el programa fusionado; el
registro único de builtins (`src/builtins.rs`); FFI por `dlopen` (M41) como plugin nativo con
ABI C, sin tipos ni aislamiento. Falta la costura: `run_program` toma UN `CompiledProgram`
inmutable —no hay forma de compilar y ejecutar un segundo programa en una VM viva— y un binario
`ray build --native` no lleva ni checker ni VM.

**Cómo lo hace la industria** (cuatro familias; la elección depende de qué toca el plugin):
proceso aparte por RPC (LSP, VS Code, go-plugin: kernel aísla, se mata, cualquier lenguaje,
decenas de µs por llamada); VM de scripting embebida (Lua en juegos/Redis/Neovim, Emacs Lisp,
Python en Sublime: ns por llamada, acceso directo al estado); WASM en sandbox (Zed, Lapce,
Figma, proxy-wasm, Extism: cualquier lenguaje, capacidades explícitas, cargar/descargar y matar
por combustible; coste = `wasmtime`); librerías nativas (VST, módulos de Apache: máximo
rendimiento, mínimo aislamiento = nuestro FFI). Neovim combina dos: Lua en proceso para lo de
confianza y plugins remotos por msgpack-RPC para el resto. Ese es el modelo que se adopta.

### Modelo de dos niveles

| Nivel | Qué corre | Aislamiento | Para quién |
|---|---|---|---|
| **N1 — en proceso, `std/plugin`** | un programa raylang compilado al cargar y ejecutado como **actor** con heap propio, conectado al host por canales | permisos estáticos + límites de la VM; **sin** aislamiento de memoria | extensiones de fábrica, plugins **firmados** o de fuentes que el usuario haya decidido confiar |
| **N2 — proceso aparte** | un binario cualquiera (raylang nativo, Python, Node…) por JSON-RPC (stdio o TCP local), como ya hace ray-sublime | kernel: memoria, muerte fiable, sandbox del SO opcional | todo lo demás: plugins de terceros, código no auditado |

Los dos niveles hablan **el mismo contrato**: un módulo raylang del host con sus tipos de
mensaje. N1 lo importa como dependencia y lo usa por canal; N2 lo recibe como esquema JSON-RPC
generado de esos mismos tipos (`@derive(ToJson)` ya existe). Escribir un plugin en N1 y bajarlo
a N2 —o al revés— no cambia su lógica, solo su transporte. WASM como host (`wasmtime` detrás
de una feature) sería un N1.5 futuro con el mismo contrato; no lo necesita ray-sublime para
arrancar y es una dependencia grande → arco aparte, si llega.

### N1 — `std/plugin` (contrato)

- **Contrato tipado por un módulo del host.** El host publica un módulo raylang normal
  (`api.ray`) con `pub enum Event` / `pub enum Request` (lo que quiera). El plugin lo importa
  como dependencia por ruta. Host y plugin comparten los tipos **por construcción** (el checker
  compila el plugin contra ese módulo): sin esquemas ni bindings.
- **Entrada fija.** `pub fn plugin(inbox: Channel<Event>, outbox: Channel<Request>)`. API del
  host: `plugin.load(dir, api_source, caps) -> Result<Plugin, string>` (compila; verifica la
  firma de entrada contra los nombres del módulo API; error honesto si no casa) y
  `plugin.spawn(p) -> (Channel<Event>, Channel<Request>)`. Nada más cruza la frontera: ni
  closures ni referencias, solo valores por mensaje (copia entre heaps, como entre actores).
  Consecuencia de diseño: el API se piensa **por eventos**, no por lecturas finas del buffer.
- **Permisos estáticos y dinámicos.** `caps` (`fs`, `net`, `process`, `ui`, `env`, …) se aplica
  DOS veces: en compilación, por el registro de builtins (un plugin sin `fs` no compila si usa
  `fs.read_file`) y rechazando `extern "lib"` siempre; y en ejecución, en el despacho del
  builtin, contra las capacidades del actor. Solo-compilación no basta: un bug del checker o de
  memoria lo saltaría.
- **Parar y recargar.** `plugin.stop(p)`: combustible/safepoint (cooperativo, como toda la
  cancelación de la VM). Recargar = parar el actor, recompilar, `spawn` de nuevo; el estado
  del host no se toca. Es el hot reload de §48 acotado a donde compensa.
- **DX gratis.** Un plugin es un proyecto raylang corriente (`ray.toml` + dependencia por ruta
  al módulo API): `ray check`, `ray test`, LSP, hover y raydoc funcionan sin tocar nada.
- **Nativo.** Un binario `ray build --native` que use `std/plugin` enlaza checker + VM como un
  subsistema más del proyecto Cargo generado (feature `plugins`, excluible con `--without
  plugins`), igual que TLS/SQLite. Es el binario **de la app** el que crece (unos pocos MB), no
  `ray`. Es una decisión de producto por app, no una imposición.

### Requisitos previos (bloqueantes: se resuelven ANTES de que exista `std/plugin`)

1. ✅ **M296** **Handles por actor.** (Resuelto como *dominios*: `spawn_isolated`; ver §96 #8.) Hoy el registro de archivos/sockets/procesos es **global del proceso**
   con claves `i64` correlativas (`FileRegistry` en `builtins.rs`): un plugin puede inventarse
   `7` y leer, escribir o cerrar el archivo, el socket o el pty del host sin ningún permiso. Los
   handles deben ser propiedad de un actor y la VM debe rechazar un handle ajeno. Es la
   vulnerabilidad concreta y el cambio de diseño de más calado.
2. **Bloqueo doble de las válvulas de escape** (arriba): builtins por capacidad en compilación
   Y en despacho; `extern` prohibido en plugins; `std/keychain`, `std/update`, `std/process`,
   `ui.eval_js`, `env()` detrás de capacidades explícitas.

### Amenazas de N1 que hay que asumir o mitigar (modelo de amenazas nuevo para SECURITY.md)

Hoy la VM asume programa **de confianza**; N1 ejecuta código de terceros en el proceso de la app.
- **DoS interno**: bucle infinito y memoria ya los cubren combustible y tope de heap. Faltan:
  bombas de `spawn`, inundación de canales hacia el host y **recursión profunda** (stack
  overflow de Rust = aborto del proceso entero → límite de profundidad de llamada en la VM).
- **Panic = caída de la app**: las fibras ya llevan `catch_unwind` y no se compila con
  `panic = abort`, pero `ice!` y los `unwrap` de builtins pasan a ser alcanzables por entrada
  hostil (60 `unsafe` en builtins + 11 en FFI). Sin aislamiento de memoria, un bug del runtime
  es un compromiso del host: **por eso N1 es solo para código de confianza**.
- **Compilador como superficie**: lexer/parser/checker sobre fuente hostil (hay fuzz nocturno y
  límite de profundidad del parser; la fusión de módulos y las tablas por posición nunca se
  pensaron adversarias). Cargar un plugin NO resuelve dependencias por red ni sigue `path:`
  fuera de su directorio.
- **Confused deputy por el API**: aunque el plugin no tenga `fs`, `Request.OpenFile(path)` lo
  abre el host con sus privilegios → toda petición con rutas/URLs/comandos se valida en el host
  como si viniera de la red; nada de un plugin llega a `eval_js` sin escapar.
- **Fugas**: rutas absolutas en errores, `args()`, cwd, variables `RAY_*` del supervisor.
- **Cadena de suministro** (el vector real de todos los ecosistemas): lockfile con hash (ya
  existe para paquetes, reutilizar), permisos declarados y visibles al instalar, firma para N1.

### Lo que esto aporta al modelo de tres capas de ray-sublime

N1 es una **capa 0**: la lógica de editor que hoy iría a `ui.js` por no poder correr raylang
pasa a un actor raylang con permisos estáticos, y el webview queda para presentación. Reduce la
capa 1, que es la más peligrosa de las tres (mismo origen = ninguna separación entre
extensiones ni con el core; la identidad del emisor debe fijarla el host por iframe, no un
campo del JS; phantoms/popups HTML son inyección directa). Las capas 2 y 3 siguen: la 2 es N2
tal cual; la 3 exige tratar los build systems como capa 2 (son comandos de shell), timeout por
regex en `.sublime-syntax` (ReDoS) y rutas confinadas al directorio de la extensión.

**Clasificación de impacto**: ALTO en runtime (handles por actor, capacidades en despacho,
límite de recursión, segundo programa en VM viva) · MEDIO en nativo (feature `plugins`) ·
BAJO en lenguaje (nada nuevo en sintaxis ni tipos: el contrato es un módulo ordinario). Fases
propuestas: **P1** requisitos previos 1–2 (valen por sí solos: endurecen la VM aunque
`std/plugin` no llegue) · **P2** `std/plugin` en VM con contrato, permisos, `stop` y recarga ·
**P3** feature `plugins` en nativo · **P4** medir en ray-sublime (latencia canal vs RPC, que
sigue pendiente en su IDEAS) y decidir si algo de N2 sube a N1. Antes de P1: **medir la
latencia RPC** de N2 en VM y nativo — si basta para el editor, P2 pierde urgencia.

## 96. Arco de endurecimiento: vulnerabilidades latentes en los bordes (sep 2026)

Origen: revisión con el usuario (24 sep 2026) de qué vulnerabilidades tiene el lenguaje en sí.
El núcleo que SECURITY.md promete se sostiene (aritmética checked, índices con rango, GC, actores
sin estado compartido, front-end sin pánicos con fuzz, combustible/heap, lockfile con hash y
firmas). Lo latente está en los **bordes**: donde el código «funciona» y ningún test funcional
ve el problema. Sondeado sobre el código, no sobre generalidades. Pasos, en orden de gravedad:

| # | Hallazgo | Estado |
|---|---|---|
| 1 | **Sesiones de `web` predecibles y fijables**: `session_of` usaba `uuid_v4()` → `random_int` (SplitMix64 sembrado del reloj); aceptaba cualquier valor de cookie; sin `SameSite`/`Secure` | ✅ **M289** (web 0.4.3): 128 bits de `crypto.random_bytes` en hex; `is_session_id` rechaza lo que no emitió el framework; `SameSite=Lax` + `Secure` tras `X-Forwarded-Proto: https`. Pendiente menor: `Request` no dice si la conexión propia era TLS → `Secure` solo detrás de proxy; añadir `tls: bool` a `Request` (net) cuando toque romper el literal |
| 2 | **Sin derivación de claves para contraseñas** en `std/crypto` (solo SHA/HMAC/HKDF): la stdlib induce `sha256(password)` | ✅ **M290**: `pbkdf2_hmac_sha256` (builtin `ring`, tres motores) + `password_hash`/`password_hash_with`/`password_verify` en raylang (formato `$pbkdf2-sha256$…`, sal CSPRNG, 600k iteraciones, `constant_time_eq`); MANUAL «Contraseñas: `password_hash`, nunca `sha256`» |
| 3 | **`ray_run` del MCP confina CPU/memoria/tiempo, no el I/O**: el snippet (escrito por un modelo) tiene disco, red y procesos del usuario | ✅ **M294** documentado en SECURITY.md («Confinamiento opcional» corregido: no acota I/O; sección «Herramientas de desarrollo»). `--deny fs,net,process` sigue PROPUESTO (misma pieza que §95 P1: capacidades en el despacho de builtins) |
| 4 | **`std/json` sin límite de profundidad**: en la VM lo corta el límite de marcos; en NATIVO no hay límite → `[[[[…` contra cualquier API nativa = stack overflow = aborto del proceso | ✅ **M291**: `json.max_depth()` = 200 (función, no `const`: el parser autoalojado no soporta constantes), `Err("nesting too deep (possible DoS): more than 200 levels")` en `parse`/`parse_relaxed`; medido antes: nativo 100 000 niveles → «has overflowed its stack» (aborto); golden en `tests/json_cli.rs` |
| 5 | **Máscara WebSocket con `std/random`** (RFC 6455 §5.3 pide impredecible: envenenamiento de cachés de proxies) | ✅ **M292** (net 0.3.4): máscara `crypto.random_bytes(4)` y nonce `Sec-WebSocket-Key` de 16 octetos del CSPRNG, en `net/websocket`+`websocket_client` y en las copias demo de `examples/web`; `std/random` fuera de ambos; test `tests/websocket_mask_cli.rs` |
| 6 | **`inflate` con `n <= 0` = sin tope** (bomba de descompresión si el llamador no pasa límite) | ✅ **M293**: `n <= 0` es tope CERO en `ray_runtime::deflate::op` (antes `usize::MAX`); vector real: `std/zip` pasa el `size` declarado como tope → un ZIP con `size = 0` sobre datos deflate descomprimía la bomba entera antes del check de tamaño (`tests/fixtures/bomb.zip`, test en `zip_cli`) |
| 7 | **`ray dev` ejecuta `[frontend] dev` con `sh -c`** (clonar y correr = ejecutar código; misma clase que scripts de npm) y **deps `path:` sin confinamiento** | ✅ **M294**: SECURITY.md «Herramientas de desarrollo» + «No son vulnerabilidades» |
| 8 | **Handles como enteros globales** (footgun en programa propio; vulnerabilidad con plugins) | ✅ **M296**: dominios de handles — cada handle nace en el dominio de su tarea; `spawn` hereda, `spawn_isolated` estrena; un handle ajeno se comporta como cerrado en los 98 sitios de acceso (VM+intérprete: `OpenHandles`; nativo: `__RayOpen`) sin tocarlos. Mitad 1 de §95 P1; queda la mitad 2 (capacidades en el despacho) |
| 9 | **Recursión profunda en nativo** (pilas de fibra de tamaño fijo; sin `RAYLANG_MAX_DEPTH`) | ✅ **M295**: medido — fibra de 128 KiB: SIGBUS mudo (exit 138) entre 500 y 1000 marcos; hilo principal: aborto de Rust pasados ~20 000. Ahora contador por fibra con el mismo límite/mensaje que la VM (`RAYLANG_MAX_DEPTH`, exit 70), solo en funciones que pueden recurrir (SCC del grafo de llamadas + closures + valores `fn`), soltado antes de las llamadas en cola (paridad con `TailCall`), pila de fibra 1 MiB; `--fast` lo quita. Coste: +1,3 ns/llamada recursiva (fib35 0,03→0,07 s), +0,3 ns en cola, 0 en el resto |
| 10 | **Servidor local de una app de escritorio/móvil expuesto a otros procesos y a páginas web** (pregunta del usuario, 25 sep): el puerto se adivina o se escanea; una página en el navegador envía POSTs y abre WebSockets (sin CORS) contra `127.0.0.1:puerto`; otra app del móvil conecta igual; el webserver no comprobaba `Origin`/`Host` ni tenía secreto | ✅ **M297** (net 0.3.5, web 0.4.4): `webserver.local_token()` + `local_limits(token)` (token por cabecera/cookie/query, cookie `SameSite=Strict`, + guarda de origen por loopback) + `web.listen_local`; `ray://app` documentado como camino por defecto; SECURITY.md «Servidores locales». Opt-in a propósito (una guarda siempre activa rompía CORS y proxies sin `X-Forwarded-For`) |

Lo que se revisó y está bien: framing HTTP (TE sobre CL, RFC 7230), límites de cabeceras/cuerpo/
conexiones/tiempo, `static_response` sin `..`, templates con autoescape (`{{& }}` explícito),
MySQL/PostgreSQL con sentencias preparadas reales, `ahash` con semilla aleatoria, saltos de
redirección acotados. Impacto: paquetes `web`/`net` y stdlib; ningún cambio en el lenguaje.

## 97. El barrido de `ray-apps` a 1.27.11: lo que queda tras los bugs (sep 2026)

Origen: `ray-apps/RAYLANG-FINDINGS.md` (25 sep 2026): 37 hallazgos al actualizar los 26 proyectos.
Los 9 bugs (#1, #8, #9, #10, #21, #22, #23, #36 → ✅ **M298**; los 8 repros nativos de rayrelay
ya estaban resueltos) salieron primero. El resto, por arcos:

| # | Hallazgo | Clase | Estado |
|---|---|---|---|
| 2 | `break`/`continue` como expresiones (`=> break,` en un brazo), simetría con `return e` (1.11) | lenguaje | ✅ **M300**: el mismo azúcar de bloque que `return e` (M220) en los dos parsers; `{ break }` como cola sin `;`; fmt lo conserva; tres motores |
| 3 | `while (true)` sin `break` como divergente (evita el `Result.Err("unreachable")` muerto) | checker | ✅ **M301**: `expr_diverges` + espejo selfhost; el nativo emite `loop` para `while (true)` (en Rust solo `loop` tiene tipo `!`) |
| 4 | `break` etiquetado | lenguaje | ✅ **M308**: `outer: while`/`outer: for` + `break outer`/`continue outer` (también como expresión) en parser, checker (etiquetas por función; divergencia), VM, intérprete, nativo (`'ray_outer:`), fmt y los espejos selfhost |
| 5 | `==`/`assert_eq` sobre tuplas | checker/runtime | ✅ **M302**: `==` ya existía; los bounds `Eq`/`Show` de una tupla se satisfacen por composición (closure sintetizado en `dict_for`, tres motores) |
| 6 | `Option.None` infiere `T` de la otra rama del `if` | checker | ✅ **M303**: la regla M204 de los brazos de `match` aplicada al `if` (también `[]`), Rust + selfhost |
| 7 | Constantes arreglo con tuplas y referencias a otras `const` | checker/compilador | ✅ **M307**: `is_const_literal` admite tuplas y nombres de constantes declaradas antes; los tres motores ya inyectaban la expresión. **Residuo DESCARTADO (29 sep 2026)**: expresiones en `const` (`[1 + 1, 3]`, `60 * 1000`) exigirían un const-eval en el checker (modelo Go: operadores sobre literales y consts, grafo de dependencias y ciclos), con espejo en el selfhost. Decisión del usuario: riesgo y carga desproporcionados para ahorrar líneas; la regla sigue siendo «literales, tuplas y consts declaradas antes» y `x()` nunca vale |
| 11 | `ray doc` de constantes de módulo | tooling | ✅ **M305**: `pub const` con firma, valor literal y `///`; también en los listados |
| 12 | El error por campos nuevos de `ui.MenuItem` sugiere `ui.item(...)` | diagnósticos | ✅ **M299**: todo campo ausente en un struct de módulo sugiere el constructor público del módulo que lo devuelve (Rust + selfhost) |
| 13 | `assert_eq` de enteros: mensaje/octal | tooling | menor — sin cambio: para permisos, `assert_eq(to_string(mode), "384")` o un `assert` con mensaje propio; un `assert_eq` con formato rompería la simetría `Show` |
| 14 | `set_read_timeout` no aplica a `tcp_accept` (la doc dice «cualquier espera») | runtime/doc | ✅ **M306**: aplica (VM: el opcode consume la marca del deadline; intérprete y nativo hilos: accept no bloqueante hasta el plazo; nativo fibras: `wait_readable_timeout`) → `"read timeout"` |
| 15 | `tcp_connect_timeout` que aparque la fibra | runtime | ✅ **M306**: el dial corre en un hilo auxiliar y la fibra aparca sobre un waker UDP (VM) / `run_blocking` (nativo fibras); el connect no-bloqueante puro (EINPROGRESS + SO_ERROR) queda para cuando haya sockets crudos |
| 16 | net: `local_token_ok(req, token)` público para servidores con accept propio | net | ✅ **M306** (net 0.3.6) |
| 17 | README de `web`: `listen` reconstruye la app por petición (fuga de recursos si el builder abre conexiones) | doc/web | ✅ **M299** aviso en el README (el builder corre por CONEXIÓN); `on_close` sigue PROPUESTO |
| 18 | gzip a nivel `web` (`app.gzip()` o en `static_mount`) | web | ✅ **M306** (web 0.4.5): `app.gzip()` aplica la negociación de `webserver.gzip` a toda respuesta terminada |
| 19 | README de `net`/`web` enseñan `git+https://…` en vez del índice | doc | ✅ **M299**: READMEs del monorepo y cabecera generada por `tools/publish-packages.sh` (`ray add` / `^ver` primero; git directo solo sin índice) — se refleja en los espejos en la próxima publicación |
| 20 | MANUAL §15: `try_send` para fan-out desde un actor (`send` sobre canal cerrado es fatal) | doc | ✅ **M299** («Fan-out desde un actor» en el patrón actor) |
| 24 | `json.Json` implementa `ToJson` (incrustar valores dinámicos/null en el builder) | stdlib | ✅ **M304** |
| 25 | `fs.symlink` | stdlib | ✅ **M304**: `symlink(target, link)` (primitivo `__symlink`, tres motores; Windows elige archivo/directorio por el destino) |
| 26 | `last_index_of` en string y bytes | stdlib | ✅ **M304** (en raylang, sobre `chars()`/`b[i]`) |
| 27 | `llms.txt`: los patrones anidados SÍ existen desde 1.27.6 | doc | ✅ **M299** (sigue vetado el literal dentro de un patrón de variante, que es lo que de verdad falla) |
| 28/37 | `ray://app` y `ui.reply_json` en los shells iOS/Android: confirmar y documentar | doc/móvil | ✅ **M307** documentado (MANUAL, llms): `ray://app`/`mount_embed` son de escritorio, el móvil carga por HTTP local (→ `listen_local`); `_deliver_json` desde 1.12.1, regenerar el bundle. `ray://app` en los shells móviles: ✅ **M322** (§99 #39) |
| 29 | Documentar los combinadores existentes de `Option`/`Result` en `llms.txt` y REFERENCE | doc | ✅ **M299**: tabla en REFERENCE §8 (+en), sección «Los métodos de `Option` y `Result`» en el MANUAL, línea en `llms.txt` (que además dice cuáles NO existen → #30) |
| 30 | `Result.map/and_then/map_err`, `Option.and_then/unwrap_or_else` | prelude | ✅ **M304** (+ `Result.unwrap_or_else`; `Option.map` ya existía) |
| 31 | `bytes.index_of_from(needle, start)` | stdlib | ✅ **M304** (sin copiar; O(n·m) simple sobre `b[i]`) |
| 32 | Deque con iteración e índice | stdlib | ✅ **M304**: `get`, `peek_back`, `to_array`, `iter` (instantánea) |
| 33 | `rpc` sirviendo en puerto efímero (`serve_on`) | rpc | ✅ **M306** (rpc 0.1.1): `serve_on[_shutdown[_limits]]`; todo `serve*` delega en el bucle sobre listener |
| 34 | `ray_doc` con módulos de colecciones y de paquetes | MCP | ✅ **M305**: `std/collections/deque` por ruta; con `path`, listado de un módulo del proyecto o de `.ray-deps` (`rpc/rpc`, `web/framework`) |
| 35 | Coste de `fs.sync` en APFS (`F_FULLFSYNC`, 4–5 ms): documentar u ofrecer `fdatasync` | doc/runtime | ✅ **M307**: `fs.sync_data(h)` (fdatasync; VM/intérprete/nativo) + aviso del coste en REFERENCE |

## 98. El segundo barrido de `ray-apps` (ray808, hot reload, raymart) (sep 2026)

Origen: `ray-apps/RAYLANG-FINDINGS.md` #38–#66 (25–26 sep 2026). Estado tras M309:

| # | Hallazgo | Estado |
|---|---|---|
| 38 | `ui.reply` nunca resuelve en iOS/Android (`window = 0`) | ✅ M309 en el runtime (`0` = la ventana del shell)… pero **seguía fallando en el binario nativo** (1.27.13–1.27.16): el envoltorio emitido `__ray_ui_reply`/`__ray_ui_eval_js` (y el builtin de la VM) rechazaba el 0 contra el registro del programa antes de llegar al runtime. ✅ **M323**: el 0 pasa al runtime en los tres motores; el driver C de `native_lib_cli` lo cubre |
| 39 | Los shells móviles no atienden `ray://app` | ✅ **M322**: ABI C `ray_ui_scheme_open/status/headers/read/close` en el runtime (el mismo resolver que escritorio), `WKURLSchemeHandler` en iOS, `shouldInterceptRequest` + alias `https://app.ray.invalid` en Android (Chromium no admite `fetch()` a un esquema propio); regenerar el bundle |
| 40 | Android sin directorio de datos | ✅ M309: el shell fija `HOME`/`TMPDIR` |
| 41 | Android: `<input type="file">` | ✅ M309: `onShowFileChooser` |
| 42 | `ray add` en el sitio equivocado | ✅ M309 |
| 43 | `ray fmt`: struct con closures / `const` largo | ✅ M309 |
| 44 | `Option`/`Result` sin `Eq`; patrones literales de string en `match` | ✅ `Eq`/`Show` (M309); patrones literales (`int`/`string`/`char`/`bool`, anidados) (M310) |
| 45 | iOS: objetos C con `minos` del SDK | ✅ M309: `IPHONEOS_DEPLOYMENT_TARGET` |
| 46 | Firma iOS: Xcode escribe en el pbxproj | ✅ M309: rescate + docs |
| 47 | `--ios-target sim` deja `libs/` vacío sin aviso | ✅ M309: aviso |
| 48 | Recompilar la librería basta | ✅ M309: README generado y MANUAL |
| 49 | Hot reload del frontend en el teléfono | ✅ niveles 1–3 (M309: docs, `dev:device`, `RAY_DEV_FRONTEND_URL` con `--devtools`); nivel 4 (`ray dev --device`) PROPUESTO |
| 50 | Hot reload del programa en el teléfono | 🔧 **EN CURSO — arco M330** (`docs/diseno-hot-reload-movil.md`): la VM como librería de desarrollo en la app (fiel al dispositivo; la ventana remota se descartó por no serlo). D1 parada cooperativa de la VM ✅ · D2 enlace `ray dev --device` + `ray dev-client` ✅ · D3 iOS `ray bundle --ios --dev` + emparejamiento ✅ (probado en el iPhone del usuario) · D3b Android `--android --dev` + `ray dev-lib` + asset prebuilt por release ✅ · D4 consola remota + delta por dispositivo + deps `path` ✅ · D5 QR en la terminal + esquema URL por app (`<id>.dev://`) en los dos shells ✅ (local; arco COMPLETO, pendiente PR) |
| 51 | iOS sin `NSLocalNetworkUsageDescription`; `[app.plist]` no llega a `--ios` | ✅ M309 |
| 52 | `dyn Trait` en campos; `dyn mod.Trait` / `impl mod.Trait for` no parsean | ✅ M310: campos `dyn` (pre-pasada de nombres de trait; `<dyn T>` opaco al mostrar) y rutas calificadas en `dyn`/`impl … for` |
| 53 | Patrones de tupla en `match`; exhaustividad anidada de `Result<Option<T>>` | ✅ M310: patrones de tupla y exhaustividad por matriz (recursiva) |
| 54 | Primitivos como nombres de función (doc); alias de tipo | ✅ documentado en llms; ✅ M311: `[pub] type Alias<T> = …;` (contextual; expansión en el checker, erasure) |
| 55 | `-o dir/app` sin `dir` | ✅ M309 |
| 56 | mysql `caching_sha2_password` en claro | ✅ M309 (db 0.1.1) |
| 57 | mongo contra MongoDB 6+ | ✅ M309 (db 0.1.1) |
| 58 | Los handlers reciben una copia | ✅ documentado (MANUAL §15, llms) |
| 59 | Nativo: struct con funciones cruza a `spawn` → panic | ✅ M309: error de transpilación con el rodeo |
| 60 | Nativo: E0308 con un param función en un mapa | ✅ M309 |
| 61 | Un paquete no se importa a sí mismo en sus tests | ✅ M309 |
| 62 | Dependencias no transitivas sin pista | ✅ M309: el error sugiere `ray add pkg` |
| 63 | Servidor gRPC en `net` | ✅ M321 (net 0.5.0): `net/grpc_server` (unario h2c, Router, flow control, deadlines, metadata, 4 MiB), `net/grpc_conn` (cliente persistente h2c/TLS), `net/grpc_status`, `net/grpc_h2` — subidos desde `libs/grpc` de raymart. PENDIENTE: generador de codecs desde `.proto` para `std/protobuf` (63b) |
| 63b | Generador de codecs `.proto` → raylang (`std/protobuf`) | PROPUESTO — hoy los codecs (`paymentpb.ray`) se escriben a mano; un `ray proto <archivo.proto> -o dir` que emita structs + `encode`/`decode` para proto3 (varint, string, bytes, submensajes, repeated, enums) |
| 64 | `signals()` entrega SIGWINCH | ✅ M309: `serve_graceful` filtra; `shutdown_signals()`; docs |
| 65 | HEAD y release con el mismo número | ✅ M309: `+dev.<sha>` y `[package] raylang` |
| 66 | `ray test --native` | ✅ M312: un binario por suite (`main` de despacho por nombre), una prueba por proceso; `--release`; combinable con `--watch` |

## 99. El tercer barrido de `ray-apps` (raymart y raygate) (sep 2026)

Hallazgos #67–#75 de `RAYLANG-FINDINGS.md` (raymart distribuido bajo carga y raygate como proxy).

| # | Hallazgo | Estado |
|---|---|---|
| 67 | Más distancia HEAD ↔ release 1.27.11 | ✅ lo publicado en 1.27.12/1.27.13 (`last_index_of`, `break` en brazo, `const` de arrays de tuplas) + `+dev.<sha>` (M309) |
| 68 | Pool de conexiones entre fibras en `db`/`net` (actor: N fibras dueñas + canal de operaciones) | ✅ M318: `net/pool` genérico + `pool*` en db/postgres, db/mysql, db/mongo y net/redis (reintento único, `pool_with`/`pool_tx`) |
| 69 | Pool keep-alive por host en `net/http` (raygate como proxy agota puertos) | ✅ M318: `http.pool(size)` keep-alive por host (`pool_fetch`/`pool_request*`) |
| 70 | `to_string` como valor; `slice` de arrays; comparador `bool` de `sort_by` | ✅ M315: builtins como valor donde se espera una función; `xs.slice(from, to)`; docs |
| 71 | Nativo: genéricos sobre `Channel<Enum<T>>` (E0425/E0283/E0392) | ✅ M313: conversión Send por trait, turbofish por tipo esperado, PhantomData |
| 72 | db/mysql: el búfer de lectura crece sin límite | ✅ M314 (db 0.1.2): `bytes` + compactación (1,09 GB → 22 MB en 3000 SELECT de 20 KB) |
| 73 | `rpc.pool` marca `size` conexiones antes de reutilizar la primera | ✅ M314 (rpc 0.1.3): el checkout prefiere una conexión `Ready` |
| 74 | `rpc.pool` no reintenta tras una conexión rota | ✅ M314 (rpc 0.1.3): reintento único por fallo de cable de una conexión reutilizada; `PoolCallOpts.retry = false` para métodos no idempotentes |
| 75 | Nativo: despertar una fibra desde otro hilo cuesta ~30 µs (pedir/responder entre actores) | ✅ M319: spin-then-park cediendo el hilo (10 µs) en los workers + cancelación que despierta a la cancelada (sin pulso de 10 ms por espera): pedir/responder 5,2× (medido en `benchmarks/actor_ask.ray`); `yield()` y atómicos quedan como filas propias |
| 75b | `yield()` como builtin (esperar sin bloquear el hilo) | PROPUESTO — con fibras, `recv`/`select` ya aparcan sin bloquear el hilo; solo tendría sentido para sondeos con `try_recv`, que hoy se resuelven con `select_timeout` |
| 75c | Estado compartido de solo lectura (celda publicada por un actor / atómicos) para decisiones por petición sin viaje al actor | MEDIDO (28 sep 2026, PERFORMANCE §8) y NO por ahora: tras M319 preguntar cuesta 1–3,5 µs (Linux) y una celda ahorraría un 3–10 % del trabajo por petición de raygate, lo mismo que una caché local con TTL (patrón recomendado, sin superficie). Si se reabre, la forma de menor riesgo es `send_replace` + `peek` sobre canales (un mensaje que se queda en el buzón), no atómicos: sin cosa compartida nueva ni cambio del aislamiento (M38). Criterio: un caso con decisiones mucho más frecuentes que peticiones, o `actor_ask rt` por encima de ~5 µs por decisión |
| 94 | La doc de `local_token_via` remitía a un `token_cookie` privado | ✅ M317 (net 0.3.9): pública |
| 95 | `net/pool` no reconoce el FATAL 57P01 de PostgreSQL (reinicio, `pg_terminate_backend`) como cierre | ✅ M320 (db 0.2.1): la clase 57P se redacta como «closed the connection» y el pool la descarta |
| 96 | `pool_tx`/`pool_with` no reintentan ni cuando el `BEGIN` falla en una conexión caducada | ✅ M320: `pool.run_tx` reintenta el preámbulo; `pool_tx` lo usa; `pool_with_retry` para bloques idempotentes; doc de `pool_with` |
| 97 | Móvil en 1.27.17: `ray://app` solo constaba en `llms.txt`; `ray_doc ui.mount_dir/mount_embed/UiEvent` y REFERENCE decían lo contrario, `[app.plist]` solo para macOS, y no había forma de saber con qué raylang se generó un shell | ✅ **M323**: docs alineadas (`std/ui` ///, REFERENCE+en, `ray bundle --help`); el shell declara `ray_ui_shell_capabilities(1)` (JNI `RayBridge.capabilities` en Android) y `ui.open("ray://app/…")` en un shell sin esa capacidad falla con «generated with raylang < 1.27.17 … regenerate it with `ray bundle`» |
| 98 | `ray_fmt` (MCP) rechazaba `path` aunque su esquema lo anunciaba | ✅ **M323**: `path` a un `.ray` devuelve el canónico sin tocar el archivo; un directorio se rechaza con el remedio (test en `mcp_cli`) |
| 99 | `ray fmt` saca de la lista el comentario escrito antes del último elemento de un arreglo (README de ray808 #10; seguía en 1.27.17) | ✅ **M323**: el trailing de una línea con varios elementos va al último de ellos, y las `const` pasan su rango de líneas a `retry_wrapped` (el emisor de nivel superior ya no consume su trailing antes de formatear el valor) |
| 100 | `mount_embed("", "frontend/dist")` conserva la clave: la plantilla de `ray new --frontend` abría `app://index.html` y era 404 fuera de `ray dev` (README de ray808 #11) | ✅ **M323**: `ui.mount_embed_at(prefix, embed_prefix)` recorta la clave; la plantilla y el MANUAL lo usan; `mount_embed` no cambia (ray-sublime depende de la clave entera) |
| 101 | Android inyecta `window.ray` en `onPageStarted`, tarde para una página servida por `ray://app` (README de ray808 #12) | ✅ **M323**: `WebViewCompat.addDocumentStartJavaScript` (androidx.webkit 1.12.1) con fallback a `onPageStarted` |
| 102 | Quitar la última dependencia deja `ray.lock` y `.ray-deps/` huérfanos (README de ray808 #13) | ✅ **M323**: `deps::clear_stale` en `ensure`, `ray fetch`/`update` y `ray remove`. **M324**: también desde `ray check`/`run`/`build`/`test` y desde `ray remove <no-declarado>` cuando no hay dependencias |
| 103 | `ray fmt` saca de la lista un comentario en LÍNEA PROPIA antes de un elemento (README de ray808 #10, variante que M323 no cubría) | ✅ **M324**: `has_inner_trailing` cuenta los de línea propia y `fmt_wrapped_list` los vuelca encima de su elemento; el trailing de la apertura se queda con ella |
| 104 | `ray bundle --ios --ios-target sim` preserva una librería de dispositivo anterior al shell regenerado → «Undefined symbol: _ray_ui_shell_capabilities» en Xcode (README de ray808 #14) | ✅ **M324**: `nm -gU` sobre el `.a` preservado; falta un símbolo del shell → aviso con el `ray build --native --lib … -o libs/libray_app.a` exacto |
| 105 | `ray bundle --ios` escribe el icono pero el pbxproj no lo compila (README de ray808 #15) | ✅ **M324**: fase `PBXResourcesBuildPhase` con `Assets.xcassets` + `ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon` en el xcconfig (solo con icono); `Assets.car` y `CFBundleIcons` verificados en el simulador |
| 106 | `llms.txt` enseña `args().slice(1, args().len())` como si `args()` incluyera el programa (README de ray808 #16) | ✅ **M324**: ejemplo neutro + regla explícita («`args()` is ONLY the program's arguments») |
| 107 | `ray dev --help` arranca el modo dev; `ray new --help` crea un proyecto `--help`; `ray upgrade --help` descarga `v--help` (README de ray808 #17) | ✅ **M324**: `ray <cmd> --help`/`-h` como primer argumento imprime el uso del subcomando desde la misma tabla de `ray help` (13 subcomandos sin ayuda propia) |
| 108 | No hay forma de que una app siga sonando en segundo plano: iOS sin `AVAudioSession` ni `UIBackgroundModes`, `[app.plist]` sin arrays, `std/audio` sin backend iOS y excluido por `--ios`, Android sin foreground service (README de ray808 #18) | ✅ **M324**: backend AudioQueue en iOS (`audio.open` → `Ok` en el simulador), `--ios` ya no excluye `audio`, `[ios] background_audio` (sesión `playback` + `UIBackgroundModes`), `[android] background_audio` (foreground service `mediaPlayback` en onPause/onResume), `[app.plist]` con arrays. Pendiente de medir en dispositivo real: la continuidad del audio al pasar a segundo plano |
| 110 | `pub const X: [int] = [B, 3]` falla en un módulo no raíz aunque `B` esté arriba (findings #100, reabre #7; app 1942) | ✅ **M326**: el loader resuelve el VALOR de cada `const` con `resolve_expr` (`B` → `mod::B`), como los cuerpos; test en `cli_cli` (VM) y verificado en nativo |
| 111 | `ray doc <archivo>` omite los `pub const` (findings #101, reabre #11; raypass) | ✅ **M326**: sección «Constantes» en raydoc con `const_signature` compartida con el MCP |
| 112 | La doc de `web.listen` y el README dicen «builder por conexión»; `serve_with` lo construye por PETICIÓN (findings #102, reabre #17; raydevbox) | ✅ **M326**: doc corregida (por petición; `net/pool` o fibra dueña para recursos); `web` 0.4.6. Handler por conexión sigue PROPUESTO (exige catch_unwind en nativo) |
| 113 | `audio.open_latency` encola ~3× la latencia: M298 acotó el socket a 1× y CoreAudio guardaba otro 1× + ¾ en buffers (findings #103, reabre #21; 1942, rallyx) | ✅ **M326**: reparto socket ½ / anillo ¼ / buffers ¼; sonda: 200 → 250 ms (22 050 mono), 170–210 ms (44 100 estéreo); suelos ~2 KiB por etapa a tasas bajas |
| 114 | `fs.sync_data` cuesta igual que `sync` en APFS: la std de Rust usa F_FULLFSYNC para ambos en Apple (findings #104, reabre #35; raykv, rayq) | ✅ **M326**: `fsync(2)` directo en Apple (builtins + espejo nativo): 210 → ~12 000 ops/s |
| 115 | `assert_eq` sin variante con mensaje (findings #105, reabre #13; msg) | ✅ **M326**: `assert_eq_msg(a, b, msg)` en el prelude (+ selfhost) |
| 116 | Hot reload del programa raylang en el teléfono (findings #106, reabre #50; ray808) | 🔧 **EN CURSO — arco M330** (ver fila 50): D1 ✅ parada cooperativa + reset del runtime; D2 ✅ `src/devlink.rs` (snapshot por TCP, `ray dev --device`, `ray dev-client`, entrada C `ray_dev_start`); D3 ✅ iOS: `ray bundle --ios --dev` (lib de desarrollo = toolchain como staticlib, `ray_start` = enlace; página de emparejamiento por `ray://app`; `.ray-dev` por proyecto); D3b ✅ Android (cdylib con los símbolos JNI) + `ray dev-lib` + job `dev-lib` de release (4 assets `ray-dev-lib-<target>.tar.gz`, descarga a `~/.ray/dev-lib/<versión>/`); D4 ✅ consola remota (`set_output_mirror` → `LOG`), delta por dispositivo (`HASHES`/`DELTA`), deps `path` bajo `.ray-path-deps/`; D5 ✅ QR (`qrcode`) + esquema `<id>.dev://` registrado por el shell (`ray_dev_link`/`devLink`), re-enlace en caliente |
| 117 | Ida y vuelta a un actor en nativo ~3,3 µs en macOS (~16 µs en Linux/Docker), `RAYLANG_THREADS=1` no cambia nada y la **VM lo hace en 1,8 µs** (findings #107, reabre #75; raygate, raymart) | ✅ **M329**: la causa no era el scheduler sino que `main` era un HILO del SO (cada `recv` lo dormía en una condvar y cada respuesta era una syscall de despertar, perfil con `sample`); ahora `main` corre como fibra (8 MiB de pila reservada) en los binarios normales: 3,2 → 1,1–1,4 µs, y 0,27–0,34 µs con `RAYLANG_THREADS=1` (10×); Linux (VM): 39 µs → 3,1–3,5 µs (12×), 1,0 µs con `RAYLANG_THREADS=1`. Entre fibras el nativo ya estaba en 0,9–1,2 µs y 0,2 µs en el mismo worker. El spin puro antes de ceder se probó y se descartó (−28 % en envío masivo). `--lib` y `std/ui` conservan el hilo |
| 118 | La ventana no tiene color de fondo propio: 180–250 ms en blanco (gris en apariencia oscura) antes de que la página pinte; `WindowOptions` solo tenía `titlebar_color` (ray-sublime, medido a 120 fps) | ✅ **M327**: `WindowOptions.background` + `ui.set_background(h, color)` en los tres backends; sin `background`, `titlebar_color` hace de fondo. Verificado en macOS: el píxel del centro es `#22242f` antes de que la página pinte (captura a los 900 ms) |
| 119 | `ray doc ui.mount_bytes` no dice qué manda cuando coincide con un directorio montado (ray-sublime) | ✅ **M327**: el archivo en memoria manda; doc + test de precedencia en `scheme` |
| 120 | Usar la barra de título para el contenido, como Chrome/VS Code (pedido del usuario con captura; `kind` solo tenía document/panel/borderless) | ✅ **M328**: `kind = "full_content"` en macOS (FullSizeContentView + barra transparente + título oculto), `window.ray.titlebar_height` y `data-ray-drag` en el shim (arrastre/zoom por mensaje de control; macOS y Windows, también `borderless`); Linux/Windows `full_content` = `document` hasta que una app lo pida |
| 109 | Regresión 1.27.19: `ray bundle --android` sin `[android] background_audio` no compila («cannot find symbol: variable RayPlaybackService»); con el flag, el diálogo de POST_NOTIFICATIONS al arrancar produce un `lifecycle` `background` fantasma (`RAYLANG-FINDINGS.md` #99) | ✅ **M325**: `RayPlaybackService.java` se escribe siempre; sin petición de permiso al arrancar (Android 13+ sin él: servicio sí, notificación no); `javac` con el flag en `false` y en `true` + `gradle assembleDebug` del proyecto sin flag |


## 100. Agentes LLM y MCP escritos EN raylang: ¿librería o patrón? (oct 2026)

**De dónde sale.** La auditoría de documentación (`docs/plan-handbook.md`, 1 oct 2026) dejó claro
que «nativo para agentes LLM» en la landing hoy significa dos piezas para que un LLM *escriba*
raylang (`llms.txt` + `ray mcp`). Para *escribir un agente* en raylang no hay nada de serie: ni
cliente de LLM ni cliente/servidor MCP. La única implementación es `ray-apps/raycode`, como código
de aplicación: `anthropic.ray` (467 l), `openai.ray` (388 l), `client.ray` (804 l: envío, streaming,
reintentos, `Retry-After`, lista de modelos), `message.ray` (63 l), `mcp.ray` (1218 l: cliente MCP
por stdio con sesión-actor y por Streamable HTTP, descubrimiento de tools/resources,
`instructions`). Unas **3.000 líneas probadas en producción** que cualquier segundo agente tendría
que copiar.

**¿Hace falta una librería?** Sí, si la landing quiere sostener la frase; no es imprescindible
para el handbook (que puede enseñar el patrón a mano con `net/http` streaming + `net/sse` +
`std/json` + `std/process`). La decisión de fondo es si raylang quiere que «agente» sea una
categoría de app de primera clase, como lo son hoy «API», «escritorio» o «móvil». El coste de no
tenerla: cada app repite el protocolo de mensajes, el bucle de tool-use, el streaming SSE y el
handshake MCP — exactamente lo que `web` evitó para los servidores.

**Qué se estandariza (propuesta, Tier-2 en `packages/`, no stdlib):**

| Paquete | Superficie | De dónde |
|---|---|---|
| `llm` | un tipo `Message`/`ToolCall`/`Reply` común; `send(cfg, tools, history) -> Result<Reply, _>`; `send_stream(...)` con callback por delta; proveedores `llm/anthropic` y `llm/openai` (y compatibles OpenAI: Ollama, vLLM) tras la misma interfaz; reintentos con `Retry-After`; `std/keychain` para la clave | `raycode/src/{client,anthropic,openai,message}.ray` |
| `mcp` | **cliente**: `mcp.connect_stdio(cmd, args)` / `mcp.connect_http(url)`, `discover`, `call`, `read_resource`, `instructions`; sesión como actor en su fibra (el patrón ya resuelto en raycode); **servidor**: `mcp.serve(tools, resources)` por stdio y por HTTP, para que una app raylang exponga sus propias tools a Claude Code/Desktop con diez líneas | `raycode/src/mcp.ray` + `src/mcp.rs` (el servidor de la toolchain, hoy en Rust, sirve de modelo de protocolo) |
| `agent` (opcional, después) | el bucle: `run(cfg, tools, prompt)` que alterna `llm.send` y ejecución de tools (locales o MCP) hasta `stop`, con presupuesto de pasos/tokens y hooks de aprobación | `raycode/src/agent.ray` (801 l) y `tools.ray` |

Formas canónicas que el handbook enseñaría encima: (1) chat con streaming a la terminal;
(2) agente con dos tools locales + un servidor MCP externo; (3) un servidor MCP propio que
expone datos de la app a un asistente; (4) `ray mcp` como tool del propio agente (el agente
escribe raylang y lo verifica).

**Lo que NO es:** no es «raylang habla con Claude»; es el protocolo de mensajes con tool-use tal
como lo exponen las APIs actuales (Anthropic Messages, OpenAI Chat/Responses) y MCP
(JSON-RPC 2.0; stdio y Streamable HTTP). Sin SDK oficial de ningún proveedor: `net/http` ya hace
el trabajo (raycode lo demuestra).

**Impacto.** Cero en el compilador; dos paquetes nuevos + espejos en `ray-index`; raycode pasa
a consumirlos (prueba de que la extracción es fiel: su suite debe seguir verde). Tamaño:
un arco de ~3 PRs (extraer `llm`, extraer `mcp` cliente, escribir `mcp` servidor + ejemplos).
Riesgo: la API del proveedor cambia (bloques de razonamiento firmados, nuevos tipos de
contenido) — por eso `raw` passthrough como ya hace raycode, y versionado semver del paquete.

**Dependencias con el handbook.** El capítulo «LLM y MCP» del handbook se escribe en dos tiempos:
primero el patrón a mano (sin citar raycode, decisión del 1 oct 2026) y, si este arco se aprueba,
se reescribe sobre `llm`/`mcp`. ~~**Estado: PROPUESTO, sin decidir.**~~

**Estado: ✅ EJECUTADO (2 oct 2026).** Los tres paquetes (`mcp`, `llm`, `agent`) están publicados en el índice en su 0.1.0 y el handbook se apoya en ellos. Aprobado ese mismo día: Lo que cambió la decisión: ya no es «un segundo
agente tendría que copiar». `ray-sublime` lleva su propio agente (unas 5.600 líneas, con un cliente
MCP de 1.342 y diez proveedores) y no comparte nada con el de `raycode` (4.900 líneas, cliente MCP
de 1.218): los dos clientes MCP coinciden en un 4 % de sus líneas y en 4 funciones públicas de 26
y 39. Cada uno tiene lo que al otro le falta (raycode el transporte HTTP; ray-sublime la
comprobación de capacidades y el abanico de proveedores). La interfaz de los paquetes se diseña
desde la **unión** de las dos, no extrayendo una.

Orden acordado, distinto del propuesto arriba: **`mcp` primero** (protocolo estable; `llm` es
donde las API de los proveedores cambian), y `agent` deja de ser «después»: ya hay dos apps.

| Fase | Qué | Estado |
|---|---|---|
| 1 | `mcp` cliente: stdio + Streamable HTTP, herramientas, recursos, instrucciones | ✅ M336 (DESIGN §322) |
| 2 | `mcp` servidor: que una app exponga sus herramientas, por stdio y por HTTP | ✅ M337 (DESIGN §323) |
| 3 | `llm`: tipos comunes, envío y streaming, proveedores | ✅ M338 (DESIGN §324) |
| 4 | `agent`: el bucle con presupuesto y aprobación | ✅ M339 (DESIGN §325) |
| 5 | reescribir el capítulo del handbook y `agent-cli` sobre los paquetes | ✅ hecho: `agent-cli` pasa de 380 líneas de protocolo a mano a tres módulos sobre los paquetes, y el capítulo gana una tercera parte con `notes-mcp`, un servidor MCP propio |

La migración de `raycode` y `ray-sublime` a los paquetes la hace quien lleva cada repositorio: el
arco los lee como referencia y no los toca.

## 101. Hallazgos del handbook (oct 2026)

Escribir los capítulos del handbook con apps reales, probadas en simulador y emulador, saca a la
luz huecos que la documentación por módulos no ve. Los arreglados van con su M-número; los demás
quedan aquí para decidir.

| # | Hallazgo | Estado |
|---|---|---|
| 1 | El shell de Android (targetSdk 35, de borde a borde) no reservaba las barras del sistema ni el teclado: la página quedaba bajo la barra de estado | ✅ **M334** (PR #450): FrameLayout con los insets `systemBars`/`displayCutout`/`ime` |
| 2 | `ray dev --device`: el dispositivo no configuraba `std/embed`; con `[frontend]` la página salía «not found» en el teléfono | ✅ **M335** (PR #451): `configure_embed` en el arranque del programa del snapshot |
| 3 | No hay una API portable de «carpeta de datos de la app». Cada app la deriva de `$HOME` a mano (`$HOME/Documents/…` vale en iOS, Android y escritorio, pero en escritorio ensucia `~/Documents` en lugar de `~/Library/Application Support`, `$XDG_DATA_HOME` o `%APPDATA%`) | PROPUESTO: `fs.app_data_dir(app_id) -> Result<string, string>` en `std/fs` (o `std/ui`), resuelto por plataforma, creando la carpeta. Impacto: superficie nueva pequeña, sin romper nada |
| 4 | `ray check <directorio>` falla («Is a directory»); hay que entrar en el proyecto y correr `ray check` sin argumentos. La tool MCP `ray_check` sí acepta un directorio | PROPUESTO: que `ray check`/`ray run`/`ray test` acepten un directorio de proyecto (su `src/main.ray` con su `ray.toml`), como `path` en MCP |
| 5 | `std/markdown` no trata los comentarios HTML como bloques invisibles: salen como texto | Rodeado en el generador del sitio (quita las marcas `check:`). PROPUESTO: soportar el bloque HTML tipo 2 de CommonMark (`<!-- … -->`) en `std/markdown` |
| 6 | Linux: los menús de `std/ui` no tienen atajos de teclado (GtkAccelGroup diferido, `ui.rs`); en macOS y Windows `cmd+n` funciona | PROPUESTO: aceleradores GTK para los `shortcut` de los menús, como el `AcceleratorKeyPressed` de Windows |
| 7 | El framework `web` no tiene cliente de pruebas en proceso: `dispatch(app, req)` es privada, así que probar un handler exige abrir un puerto. El ejemplo SSR lo rodea con handlers finos y páginas como funciones puras | PROPUESTO: exponer `web.dispatch(app, req) -> Response` (o un `web.test_request(build_app, method, path, body)`) para tests `@test` sin red |
| 8 | Rutas de las plantillas inconsistentes: `{% extends x %}` se resuelve respecto a la carpeta de la plantilla, mientras que `{% include x(…) %}` e `{% import x %}` se resuelven desde la raíz de módulos (`src/`). El MANUAL dice que los tres van desde la raíz del proyecto. Además `{% extends %}` debe ir antes que `{% import %}` | PROPUESTO: una sola convención (la de los `import`: desde la raíz de módulos) para los tres, y corregir el MANUAL |
| 9 | Un parámetro con el nombre de un builtin no lo oculta: `fn run(send: fn(string) -> …)` y luego `send(x)` da «send expects 2 arguments (channel, value)». El builtin gana al nombre local | PROPUESTO: que los nombres locales (parámetros, `let`) oculten a los builtins, como ocultan a las funciones libres; o, como mínimo, un diagnóstico que diga «`send` es un builtin; renombra el parámetro» |
| 10 | `ray doc std/crypto` (y `ray_doc` en MCP) falla con «Is a directory»: existen a la vez `std/crypto.ray` y la carpeta `std/crypto/` (md5, aes, des), y la resolución elige la carpeta | PROPUESTO: que `ray doc std/x` prefiera `x.ray` cuando existen ambos, como hace el loader con los imports |
| 11 | `std/crypto` no expone una comparación en tiempo constante (la tienen dentro `net/jwt` y `net/scram`); el ejemplo de la API trae la suya para comparar el token | PROPUESTO: `crypto.constant_time_eq(a: bytes, b: bytes) -> bool` sobre `ring` |
| 12 | Un montaje de estáticos en `/` (`static_embedded("/", dist)`) responde a TODOS los GET antes de las rutas: `/api/...` y el `not_found` nunca se alcanzan, sin aviso. Una SPA tiene que montar solo `/assets/` y servir `index.html` a mano | PROPUESTO: que un montaje deje pasar a las rutas lo que no encuentra (como Express), o un `web.spa(app, dist)` que monte los archivos y haga el respaldo a `index.html` |
| 13 | Los patrones de `match` no admiten arreglos (`Reply.Arr([Reply.Str(a), …])` es error de sintaxis) | PROPUESTO: patrones de arreglo de longitud fija, como los de tupla |
| 14 | Nativo: el mensaje de un índice fuera de rango capturado por `try_call` no es el de la VM. `try_call(fn() -> int { empty[3] })` da `index 3 out of range (length 0)` en la VM e `index out of bounds: the len is 0 but the index is 3` en el binario nativo (el pánico de Rust sin traducir). Rompe la identidad byte a byte en cualquier programa que muestre ese error (lo destapó el servidor MCP, que devuelve al modelo el fallo de una herramienta) | ✅ **M342**: todo indexado nativo (arreglo, string, bytes, escritura, split fusionado) pasa por `__ray_idx` y da el texto de la VM |
| 15 | Nativo: no compila una closure que captura un `Map` declarado con anotación y sin uso previo. `var m: Map<string, int> = Map.new(); try_call(fn() -> int { 10 / (m.len()) })` corre en la VM y en nativo falla en `rustc` con E0282 (`cannot infer type of the type parameter T` en el `RefCell` del mapa capturado) | ✅ **M342**: la celda `Rc<RefCell<T>>` de una `var` capturada lleva la anotación |
| 16 | Nativo: `==` y `!=` sobre un enum de la stdlib sin `Eq` derivado no compilan. `if (block != Json.JNull)` corre en la VM (igualdad estructural) y en nativo falla en `rustc` con E0369 (`Json` no implementa `PartialEq`). El checker lo acepta, así que el error aparece al construir el binario, con un mensaje de Rust | ✅ **M342**: `Json` (y todo tipo con `Map<K, V>` en una declaración) deriva `PartialEq`; de paso la VM comparaba los Map por `false` fijo y ahora es estructural como el intérprete |

## 102. Hallazgos de rayauth — un IdP (OIDC, TOTP, WebAuthn, forward-auth) en raylang (oct 2026)

rayauth (`ray-apps/rayauth`, `docs/RAYLANG-FINDINGS.md`) se diseñó solo con las herramientas MCP
de raylang y el toolchain; sus 28 hallazgos (R1–R28) se revisaron contra 1.27.30: R10 ya estaba
cerrado (M342) y los 27 restantes se reprodujeron uno a uno. Severidad: **B** bug · **D**
documentación · **E** hueco de API. La fase 11 de rayauth (5 oct) añadió R29–R33. El plan va en cuatro oleadas: M344 (bugs de front-end y
nativo), M345 (formateador y diagnósticos), M346 (docs y política del nativo), M347 (paquetes y
stdlib). Los grandes (SMTP, plantillas estructuradas, sesiones persistentes, XML) se deciden aparte.

| # | Sev. | Hallazgo | Estado |
|---|---|---|---|
| R1 | E | No hay RSA ni ECDSA en `std/crypto` (RS256 obligatorio en OIDC; ES256 en WebAuthn); tampoco ASN.1/DER/PEM. rayauth hace RSA y P-256 a mano sobre `std/bigint` | ✅ **M347**: `p256_*` completo, `rsa_pkcs1_*`/`rsa_pss_*` (firma y verificación, PKCS#8), `rsa_public_key(n, e)`/`rsa_public_components`, `std/pem`. ✅ **M348** `rsa_generate(bits)` sin dependencias nuevas (num-bigint + CSPRNG de ring → PKCS#8) |
| R2 | E | `bigint.modpow` no es de tiempo constante y se presenta como la primitiva de RSA | ✅ **M347**: la doc remite a `std/crypto` para firmar y reserva `modpow` a exponentes públicos |
| R3 | E | Solo `hmac_sha256`; TOTP necesita HMAC-SHA1 | ✅ **M347**: `hmac_sha1`/`hmac_sha384`/`hmac_sha512` y `hmac(alg, key, msg)` |
| R4 | E | `net/jwt`/`net/jwt_eddsa` no admiten cabeceras propias (`kid`) ni verifican `aud`/`iss` | ✅ **M347**: `jwt_sign_kid`/`jwt_eddsa_sign_kid`, `jwt_header`/`jwt_kid`, `jwt_check_claims(payload, iss, aud)` |
| R5 | D | La doc de `framework.listen` pide un builder top-level y la de `Sessions` pide capturar en handlers; el patrón real es la closure inline con captura, y la closure guardada en `let` no cruza a otra fibra en nativo | ✅ **M346**: `listen`/`Sessions` documentan la closure inline y la restricción nativa (llega a `ray_doc` con la publicación de `web`) |
| R6 | D/E | `sqlite.connect` no dice si un `Conn` sirve desde varias fibras; `query` convierte `NULL` en `""` | ✅ **M346** la doc (serialización por handle, una conexión por transacción, pool); ✅ **M347** `query_opt -> [[Option<string>]]` |
| R7 | E | No hay cliente SMTP (`net/mail` solo formatea) | ✅ **M351**: `net/smtp` (STARTTLS, TLS implícito, AUTH PLAIN, multipart) probado contra un servidor falso en los tres modos; destapó y arregló dos bugs de runtime (lecturas/escrituras string sobre TLS, escritura TLS duplicada en fibras) |
| R8 | E | No hay `std/xml` (bloquea SAML) | ✅ **M353**: `std/xml` básico (parser a árbol con namespaces resueltos, entidades, CDATA, consulta `find*`/`attr`/`text`, serialización y `pretty`; DTD rechazada). SAML (C14N + XML-DSig) queda para un paquete `net/saml` cuando una app lo necesite |
| R9 | E | Sesiones/estado de `web` sin backend persistente en producción | ✅ **M350**: `net/session_store` (protocolo + memoria con TTL), `db/sessions.sqlite`, `web.sessions_with`, `session_clear`; ✅ **M352**: `sessions.postgres`/`postgres_pool` (probado contra PostgreSQL 18) |
| R10 | B | Nativo: indexar con literal el resultado de `split()` no compilaba (también en `std/template`) | ✅ **M342** (v1.27.29) |
| R11 | D | `for (a, b) in [(string, int)]` → «cannot iterate over …»: el patrón de tupla solo vale para `Map` | ✅ **M345**: el patrón de tupla destructura arreglos de tuplas (bajada a `let (a, b)`); errores que dicen qué no encaja |
| R12 | E | `bytes_of([])` no toma el tipo del parámetro como contexto | ✅ **M345**: los builtins de parámetro fijo (`bytes_of`, `join`) dan contexto al `[]`, en checker y nativo |
| R13 | B | Una función del módulo de entrada se colaba en el UFCS de otro módulo (`fn text(n: int)` en main.ray capturaba `r.text("x")` sobre `fw::Res`) | ✅ **M344**: el nombre pelado solo es visible fuera del raíz si es prelude/builtin |
| R14 | E | `net/http`: `Response.headers` es un `Map` y pierde cabeceras repetidas (`Set-Cookie`) | ✅ **M347**: `Response.raw_headers`, `header_all(r, name)`, `set_cookies(r)` |
| R15 | E | `std/template` sin valores estructurados (`{{ u.name }}` imposible) | ✅ **M349**: `VMap` + rutas con punto (`u.name`, `u.roles`, `items.0`), `val_map`/`field`/`ctx_map`, `from_json` |
| R16 | E | `const` no admite expresiones (`8 * 3600 * 1000`) ni la `const` de otro módulo | ✅ **M345**: expresiones constantes plegadas en el checker (aritmética, bits, strings, otras `const` de cualquier módulo) |
| R17 | B/D | Un parámetro `status: int` tapaba el método UFCS `r.status(n)` («cannot call a value of type int») | ✅ **M344**: un local solo tapa si es función (el sitio baja al alias `nombre#free`); el error nombra al local cuando no hay función |
| R18 | E | `[string]` no implementa `ToJson` | ✅ **M347**: `impl<T: ToJson> ToJson for [T]` (y el mangling nativo de `[]#método`, que faltaba) |
| R19 | B | Nativo: `if (…) { Option.None } else { otro_modulo.f()? }` perdía el tipo y la función caía a stub | ✅ **M344**: el `then` con placeholder cede el tipo al `else` |
| R20 | E | Los stubs nativos que entran en pánico van por defecto; `--no-stubs` existe pero no está documentado | ✅ **M346**: `--release` y `ray bundle` rechazan los stubs (`--allow-stubs` los recupera); documentado en SPEC §1, REFERENCE, llms.txt y el handbook |
| R21 | B | `ray fmt` quita los paréntesis de `(if …) + "b"` y deja código que no parsea | ✅ **M345**: paréntesis obligatorios para la forma con bloque que arranca una sentencia; `ray fmt` reparsea su salida y se niega si no parsea |
| R22 | E | `net/cookie` sin `with_domain` | ✅ **M347** |
| R23 | E | No hay generador de QR (TOTP) | ✅ **M347**: `std/qr` (`encode`, `to_text`, `to_svg`, `to_png`) sobre `qrcode` en el runtime |
| R24 | E | `web`: no se combinan límites y apagado ordenado | ✅ **M347**: `listen_with(build, host, port, options().with_limits(l).with_drain(ms).with_tls(c, k))` y `webserver.serve_options` |
| R25 | E | Una asignación no podía ser brazo de `match` | ✅ **M344**: `patrón => lugar = valor,` azúcar de `{ lugar = valor; }`; `ray fmt` la conserva |
| R26 | B | `ray fmt` saca los comentarios de una lista de parámetros al cuerpo | ✅ **M345**: con comentarios dentro, un parámetro por línea y cada comentario con el suyo |
| R27 | D | `n as float` / `x as int` no están en `llms.txt` | ✅ **M346**: en «The delta» de `llms.txt` |
| R28 | B | Nativo: `let _ = try_send(ch, v)` convertía la función en stub («unknown return type of 'try_send'») | ✅ **M344**: filas `try_send`/`try_recv`/`send`/`close` en la tabla de tipos |
| R29 | D | `ray_doc framework.ListenOptions` no existía: los alias de tipo públicos no eran superficie para `ray_doc` | ✅ **M354**: los alias se documentan (`type X = …` con sus `///`) y, si el destino es de otro módulo, debajo va la doc del struct destino con sus campos |
| R30 | E | Un cuerpo mayor que `max_body_bytes` recibía 400 | ✅ **M354**: 413 Content Too Large; cabeceras grandes 431; plazo de lectura vencido 408 (`net` 0.9.0) |
| R31 | E | No se podían generar claves RSA | ✅ **M348** (`rsa_generate`) |
| R32 | B | `std/template` aceptaba `{% if a == "b" %}`/`{% if not x %}` y los daba por falsos en silencio | ✅ **M354**: gramática cerrada de condiciones (`x`, `not x`, `a == b`, `a != b`, rutas y literales); lo demás es error de `compile` |
| R33 | B | `fs.make_temp_dir` devolvía un directorio ya existente (pid reciclado) con su contenido | ✅ **M354**: creación exclusiva (`create_dir`) con sal y reintento, en VM y nativo |
| R34 | D | `bytes` no se recorre con `for`; `string` no tiene `strip_prefix`/`strip_suffix` | ✅ **M356**: `for b in bs` (octetos como `int`) y `strip_prefix`/`strip_suffix -> Option<string>` |
| R35 | D | La sintaxis de las dependencias por ruta (`net = "path:…"`) no está documentada; la tabla inline `{ path = … }` da «the value must be in double quotes» | ✅ **M360**: documentada (llms.txt, REFERENCE, handbook); el error enseña las tres formas y `"../x"` sugiere `path:` |
| R36 | D | Un paquete-librería sin `entry` no se puede probar | ✅ **M360**: `ray check`/`ray test` recorren sus módulos; `ray run`/`build` lo explican |
| R37 | E | `net` no cubre el lado cliente de OpenID Connect | ✅ **M362**: paquete `oidc` 0.1.0 (`provider`, `login`, `tokens`, `jose`), con proveedor de juguete en `tests/oidc_cli.rs` |
| R38 | B | net 0.10.0: el cliente HTTP no conectaba a `localhost` si el servidor solo escucha en IPv4 (el dial con plazo probaba solo la primera dirección; regresión de M355) | ✅ todas las direcciones bajo un plazo total, VM y nativo (PR tras 1.27.37) |
| R39 | D | Un `.ray-deps` de otra versión se toma por manipulación al cambiar la versión y borrar el lock | ⏳ |

---

## 103. Hallazgos de raylb — un balanceador de carga en raylang (oct 2026)

raylb (`ray-apps/raylb`, `RAYLANG-FINDINGS.md`) es un proxy inverso L7 con health checks, métricas
y recarga en caliente. Sus 19 hallazgos (L1–L19) se revisaron contra 1.27.36 y los **B** se
reprodujeron uno a uno. Llegó con una pregunta de rendimiento: 40,7k req/s frente a nginx 132k,
HAProxy 138k y Envoy 79k, en Docker con 2 núcleos.

**La lectura de los números.** No son comparables con los ~188k de `benchmarks/web` (servidor
puro, 11 núcleos, generador remoto): raylb es un proxy (dos conexiones y dos parseos por petición)
en 2 núcleos. Lo que sí miden es real y tiene tres capas:

1. **La pila de red de raylang rinde ≈ la mitad que nginx/HAProxy en un proxy.** El proxy nulo de
   raylb (sin lógica) da 72,7k–96,8k frente a 138k. Causa: UN hilo reactor para todos los workers;
   cada aparcado de E/S cuesta un mutex de buzón, una escritura al pipe de despertar, un registro
   en el poller y una señal de condvar — unas 4 syscalls y 2 cambios de hilo que un bucle de
   eventos por hilo no paga. Es de raylang: **M358** (reactor por worker), con prototipo medido.
2. **El `connect` bloqueaba al worker** (L19): es de raylang y era un bug. **M355**.
3. **El viaje de ida y vuelta a un actor por petición** (56 % del suelo de raylb) es diseño de la
   app: el estado compartido entre fibras pasa por un canal. Queda como discusión de lenguaje
   (¿atómicos compartidos?) para después de M358, no como bug.

Severidad: **B** bug · **D** documentación · **E** hueco de API. Plan en seis pasos, en este orden:

| Paso | Qué | Hallazgos |
|---|---|---|
| **M355** | `connect` no bloqueante + plazo de conexión en el cliente HTTP | L19, L5 (y la mitad de L14) |
| **M356** | Lote de correcciones de front-end y nativo | L2, L3, L9, L12, L16, L17, R34. (El cuelgue tras un ICE se reprodujo por fin en M359: solo con stderr en una tubería YA CERRADA —`2>&1 \| head -2`—; corregido en `with_big_stack_or_ice`) |
| **M357** | Scheduler y `scope` de la VM | L8, L14 (resto), L15, L1 |
| **M358** | Reactor por worker — ✅ **prototipo medido** (PERFORMANCE.md §10): `RAYLANG_REACTOR=local`, +5–8 % con 2–4 workers, ±0 con 11, p99 −15–60 %; el muestreo atribuye ~15 % de la CPU por petición a `peer_addr`/`Date`/mutex del registro (→ M361). Decisión del default pendiente (cifras delante) | la capa 1 de arriba |
| **M359** | Paquetes | L11 (métricas con índice/handle de serie), L13 (`trace`/`hex`), L6 (`serve_options_on` + canal de parada), L7 (opción `quiet`), L4 |
| **M360** | Documentación y tooling | L10, L18, R35, R36 |
| **M361** | Lo que el servidor hacía por petición sin necesidad (`peer_addr`, `Date`, mutex del registro, `getenv`) — ✅ hecho: +9–15 % servidor, +8 % proxy (PERFORMANCE.md §11) | la capa 1, segunda mitad |

| # | Sev. | Hallazgo | Estado |
|---|---|---|---|
| L1 | E/D | `SIGHUP` mata el proceso; `signals()` no lo entrega | ✅ **M357**: `process.listen_signal(sig)` (opt-in) para `SIGHUP`, `SIGQUIT`, `sigusr1()`, `sigusr2()`; `signals()` a secas no cambia |
| L2 | B | Un `const` `u64` se guarda como `int`: ICE en la VM y build nativo roto | ✅ **M356**: el tipo declarado es el contexto del valor y la bajada de literales sin signo cubre las constantes |
| L3 | E | `u8`/`u32`/`u64` no implementan `Eq`: `assert_eq` no sirve con ellos | ✅ **M356**: `Eq`/`Show`/`Ord`/`Hash` en el prelude; derivables en structs con campos sin signo |
| L4 | D | `toml.parse_toml` dice que no soporta arrays de tablas, y sí los soporta | ✅ **M359**: doc corregida; una tabla inline da un error que orienta |
| L5 | E/D | El cliente HTTP de `net` no tenía plazo de conexión: un host sin ruta colgaba 75 s | ✅ **M355**: el plazo de la petición acota el dial; `connect_timeout(base_url, ms)`; `DEFAULT_CONNECT_TIMEOUT_MS` (10 s) para `connect` y el pool (`net` 0.10.0) |
| L6 | E | No hay `serve_shutdown` sobre un listener ya abierto | ✅ **M359**: `serve_options_on(listener, opts, make_handler)` + `options().with_stop(ch)` |
| L7 | E | `net/webserver` escribe en stdout sin opción de silenciarlo | ✅ **M359**: `options().quiet()` (la línea por defecto se conserva para quien no lo pide) |
| L8 | B | VM: varias fibras en `select_timeout` a la vez pierden timeouts | ✅ **M357**: el plazo y su marca viven en la fibra, no en un mapa por handle del arreglo |
| L9 | B | Nativo: una local llamada `drop` rompe el build si la función tiene una closure | ✅ **M356**: `std::mem::drop` calificado |
| L10 | D | Los límites del subconjunto nativo con closures solo se ven al compilar | ✅ **M360**: sección «What does NOT compile to a native binary» en llms.txt (las tres reglas y su forma correcta) |
| L11 | E | `net/metrics`: cada actualización cuesta O(series) con render de etiquetas | ✅ **M359**: índices por `Map` + familia de histograma precalculada (113 → 7 µs) y handle `series(...)` O(1) |
| L12 | B | Nativo: el parámetro de una closure se toma por captura si la función declara después una local homónima | ✅ **M356**: las capturas excluyen los parámetros propios y lo que aún no está en ámbito |
| L13 | E | `net/trace` y `std/hex` son caros en la VM (~180 µs por `traceparent`) | ✅ **M359**: `random_hex` por octetos y `hex_encode` en una conversión (medido sin perfilador: 8,6 → 5,0 µs y 4,7 → 2,4 µs; los 180 µs del hallazgo llevaban el sesgo del perfilador, L18) |
| L14 | B | VM: una fibra bloqueada en `tcp_connect` retenía la salida del proceso | ✅ **M355** para el `connect` (ya no bloquea: aparca); revisado en M357: no queda otra llamada de red que retenga la salida |
| L15 | B/D | Un `scope` que sale por error espera a sus procesos hijos en vez de matarlos | ✅ **M357**: un cuerpo que devuelve `Result.Err` mata y cosecha los procesos antes de unir las fibras (VM y nativo) |
| L16 | B | Nativo: `let r = scope(fn() -> Result<T, E> { … })` no infiere el tipo | ✅ **M356**: el cierre de `scope` declara su retorno |
| L17 | B | Nativo: lo que captura la closure de un `scope` se mueve y no se puede usar después | ✅ **M356**: el cierre de `scope` no es `move` (corre en línea) |
| L18 | D | El perfilador de la VM infla las funciones con muchas llamadas internas | ✅ **M360**: calibra su coste por llamada y lo descuenta por marco; la cabecera lo indica |
| L19 | B | Nativo: un `connect` a un host que descarta paquetes bloqueaba el hilo worker, no la fibra | ✅ **M355**: `tcp_connect`/`tls_connect` corren en el pool bloqueante (nativo) o en un hilo auxiliar con waker (VM) y la fibra aparca |

## 104. Paquetes web de las dependencias (M369, oct 2026) — clasificación

`[web] package` (DESIGN §353) compromete dos nombres y un comportamiento:

- **`node_modules/` queda reservado** en el espacio embed y en `ray://app/`: ahí viven los
  paquetes web de las dependencias. **Impacto**: bajo (ninguna app embebía un `node_modules/`).
  **Restricción**: no dar otro significado a ese prefijo; un futuro «paquete web de la propia
  app» debe entrar por el mismo sitio.
- **Inyección del import map** en cada página HTML de `ray://app/`. **Impacto**: medio — una
  transformación de la respuesta. **Restricción**: debe seguir siendo idempotente y apagarse sola
  ante un import map propio; si algún día se sirve HTML con CSP estricta, el `<script>` inline
  necesitará un nonce/hash.
- **Pendiente, sin compromiso**: el mismo import map para páginas servidas por el webserver
  embebido (`net`/`web`), donde hoy la app lo escribe (`ui.import_map()` lo da); y la
  preferencia de condiciones en orden de objeto si un `Map` ordenado por inserción llega a
  `std/json`.

## 105. Canal de pre-releases para las versiones (oct 2026) — evolución anotada

**Motivo**: varias de las últimas versiones (1.27.19 → Android #99; 1.27.37 → inanición de raykv
#144, detectada en 1.27.44) salieron con regresiones que no cazó el CI sino las apps al re-medir
DESPUÉS de publicar. Con siete tags en tres días (1.27.40–1.27.46), una rama `unstable` de larga
vida duplicaría el coste (backports, dos CI, dos árboles de contrato) sin dar más detección: las
apps son el banco de pruebas y seguirían la rama que use el mantenedor.

**Propuesta (canal, no rama)**: cada tag nace como **pre-release** de GitHub (`gh release create
--prerelease` en `release.yml`, una palabra). `releases/latest` ignora las pre-releases por sí
solo, así que `ray upgrade` sin argumentos y el instalador siguen entregando la última estable sin
tocar código; `ray upgrade X`, `ray toolchain install` y las apps que pinean `raylang = "X"` van por
tag y las obtienen igual. **Promoción** = `gh release edit vX --prerelease=false` (reversible, sin
recompilar; envoltorio `make promote v=X`) cuando las apps hayan re-medido o tras un soak corto.
Rama `release/1.27.x` SOLO bajo demanda para un hotfix de la estable con `main` sin promover.
Complemento: job nocturno que construya raykv/raylb/ray-sublime contra `main`.

**Impacto**: bajo (operativo, sin tocar lenguaje ni superficie). **Restricciones** si se adopta:
la política va en PRODUCTION.md; `ray upgrade --unstable` tendría que resolver la última
pre-release vía API (no existe `latest-prerelease`); el sufijo SemVer `-rc` es independiente del
flag y no hace falta.

## 106. Selector de archivos nativo en iOS y Android (rayplay #152, oct 2026) — ✅ EJECUTADA como M382 (DESIGN §361; variante «copia al sandbox», sin carpetas ni guardar)

`ui.pick_file*`/`save_file*` devuelven `Err` en móvil (M381 lo documenta). La vía actual —
`<input type="file">` en la página y el contenido por `window.ray.request`— cruza el puente con el
archivo entero (viable desde M379/M380, pero sigue siendo una copia en texto). **Propuesta**:
`pick_file`/`pick_files` sobre `UIDocumentPickerViewController` (iOS) y `ACTION_OPEN_DOCUMENT`
(Android), devolviendo una ruta legible por `std/fs` (copia en el sandbox o security-scoped URL)
y `save_file` sobre el exportador equivalente. **Impacto**: medio — toca los dos shells y la
semántica de «ruta» en móvil (temporal, con permiso de alcance). **Restricción**: la firma
`Result<Option<string>, string>` se mantiene; en móvil la ruta puede ser efímera y hay que
documentar su vida útil.

## 107. Carpetas en móvil: `pick_folder*` en iOS y el montaje SAF en Android (oct 2026)

M382 (DESIGN §361) trajo los archivos; las carpetas quedan fuera y las dos plataformas no cuestan
lo mismo:

- **iOS — barato y real.** El mismo `UIDocumentPickerViewController` acepta `UTTypeFolder` y
  devuelve una URL con permiso de alcance: mientras el shell mantenga
  `startAccessingSecurityScopedResource`, la ruta es un directorio normal que `std/fs` lee y
  ESCRIBE en su sitio original (iCloud Drive, «En mi iPhone», otra app). Persistencia entre
  arranques = bookmark guardado y resuelto al arrancar. Cabe en una PR pequeña sin tocar
  `std/fs`: `pick_folder`/`pick_folder_with` devuelven la ruta y el shell retiene el acceso
  mientras viva el proceso (+ una llamada opcional para soltarlo).
- **Android — no hay ruta.** `ACTION_OPEN_DOCUMENT_TREE` devuelve un URI de árbol de Storage
  Access Framework; listar/leer/escribir va por `DocumentFile`/`ContentResolver`, que `std/fs`
  no habla. Salidas: (a) copiar el árbol al sandbox — simétrico con M382, vale para «importar»,
  no para trabajar sobre un proyecto (los cambios no vuelven); (b) **montaje virtual**: rutas
  bajo un prefijo (`saf://<id>/…`) que `std/fs` resuelve vía el shell en los tres motores, con
  `takePersistableUriPermission` — lo correcto, un arco propio; (c) lectura con copia perezosa,
  un híbrido que acaba siendo (b) a medias.

**Pregunta de diseño previa**: ¿en móvil una carpeta es «un proyecto donde trabajar» (→ montaje)
o «algo que importar» (→ copia)? Ninguna app lo ha pedido aún (rayplay pidió archivos).
**Impacto**: iOS bajo (solo shell + doc); Android medio-alto (toca `fs` y el puente).
**Restricción**: la firma `Result<Option<string>, string>` de `pick_folder*` se mantiene; en
Android, si se elige el montaje, la «ruta» devuelta llevará el prefijo virtual y hay que
documentar que no es un path del SO.

## 108. `()` como literal del valor `unit` (rayplay #158, oct 2026)

**Qué.** Hoy el valor `unit` se escribe `{ }` (el bloque vacío) y `Result.Ok(())` es un error de
sintaxis («expected an expression, found RParen»), que rayplay se comió dos veces. La doc ya lo dice
(REFERENCE tabla de tipos, `llms.txt` «Mistakes»). La idea: aceptar `()` como literal de `unit`,
que es lo que escribe cualquiera que venga de Rust/OCaml/Haskell.

**Cómo.** El parser ya entra por `LParen` para agrupación y tuplas: `()` sin elementos sería un
tercer caso → `ExprKind::Block` vacío (idéntico a `{ }` para checker, VM, intérprete y
transpilador: cero cambios aguas abajo) con un sitio registrado (`unit_sites`) para que `ray fmt`
conserve `()` en vez de reescribirlo a `{ }`. Espejo selfhost en tándem. SPEC §gramática:
`primario = … | '(' ')'`.

**Impacto.** Bajo: hoy `()` no parsea, así que ningún programa cambia de significado. Lo único que
compromete decidirlo ahora es la coherencia del formateador (un sitio más que recordar, como
`paren_sites`). **Restricción**: `()` como PATRÓN (`match (u) { () => … }`) queda fuera — `unit` no
se matchea.

## 109. `bytes` sin copias cuadráticas: `bytes_concat`, un builder y la stdlib sobre tramos (raykv #162, rayplay #161, oct 2026)

**Qué.** `out = out + chunk` sobre `bytes` copia TODO lo acumulado en cada `+` (8 MB en 65 536 trozos:
9 s en VM y nativo) y la REFERENCE decía «amortized linear». No hay forma lineal de juntar trozos:
`join` es solo `[string]`, `push` a `[int]` + `bytes_of` va octeto a octeto (5× más lento con pocos
trozos) y no hay builder. raykv une por pares a mano (n·log n) y aun así gasta ~19 % de CPU en
`memmove`. En paralelo, `base64_decode` solo acepta `string`: decodificar un tramo de una petición
obliga a copiarlo (rayplay se queda con su decodificador propio en raylang porque es más barato).

**Cómo.** Tres piezas, de menor a mayor:
1. `bytes_concat(parts: [bytes]) -> bytes` (una reserva del total + un `memcpy` por trozo): lineal,
   trivial en VM (`Arc<[u8]>` nuevo) y nativo (`Rc<[u8]>`). Es lo que raykv necesita para un lote de
   respuestas.
2. `std/collections/bytesbuilder` (`push(b: bytes)`, `push_byte`, `len`, `build() -> bytes`), el
   gemelo de `stringbuilder`, sobre un `[int]` interno con `bytes_of` al final o, mejor, un builtin
   `__bytes_builder` con `Vec<u8>` real (el `[int]` cuesta 8 B por octeto).
3. Tramos sin copia hacia la stdlib: `base64_decode_bytes(b, from, to)` (y `from_utf8_range`,
   `index_of_from` ya existe) — o, más general, que `sub_bytes` sea O(1) compartiendo el búfer
   (`Arc<[u8]>` + offset/len en la representación de `bytes`). Lo tercero cambia la representación
   del valor en dos motores y el FFI (`bytes` = puntero al búfer): es un arco propio.
   `+` en su sitio cuando el `bytes` no se comparte (contar el `Arc`/`Rc`) daría el «amortized
   linear» prometido, pero en la VM el valor es `Arc<[u8]>` (sin capacidad) y harían falta `Vec`
   + capacidad; con 1 y 2 el caso de uso está cubierto sin tocar la representación.

**Estado (M395, 1.27.50).** 1 y 2 entregados (`bytes_concat`, `std/collections/bytesbuilder`) y de 3 la
parte sin cambio de representación (`base64_decode_bytes`/`base64url_decode_bytes` sobre un tramo).
Queda abierto el `sub_bytes` O(1) con búfer compartido.

**Impacto.** 1 y 2 son superficie nueva de stdlib (SPEC §stdlib, REFERENCE, llms) sin romper nada; 3
es el que compromete: cambiar `bytes` a (búfer compartido, offset, len) toca VM, nativo, FFI y
`sub_bytes`/`to_string`. Mientras, la fila de `bytes` de la REFERENCE debe decir «`+` es O(total) por
llamada; para juntar trozos usa `bytes_concat`».

## 110. El reactor nativo por petición: `kevent` + pipe cada vez que una fibra aparca (raykv #163, raygate #75/#107, oct 2026) — ✅ EJECUTADA como M399 (DESIGN §371, PERFORMANCE §19)

> **Resultado (M399).** El techo de ~265k no era de raylang: es el de UN hilo de eventos en el Mac (Redis y un
> kqueue en Rust a mano dan lo mismo, y con 4 hilos Rust también baja a 209k en este banco cerrado por
> loopback). Los «3,6 µs de `kevent`» eran espera del hilo reactor contada por `sample`, no CPU. Lo que sí era
> nuestro: el modo compartido (7,8 µs de CPU por petición frente a 4,3), el giro del worker local que no veía su
> E/S y un sondeo a timeout 0 que en macOS cuesta 12 µs. Hecho: el punto 3 (reactor por worker por defecto) y el
> 4 (giro solo sin E/S armada, documentado); los puntos 1 y 2 no hacen falta en el modo local (el armado va en
> lote con el propio `kevent` y no hay tubería por aparcado).

**Qué.** Un servidor TCP mínimo en nativo (una fibra por conexión, `+PONG` por línea) se queda en
~200k peticiones/s frente a 260–270k de Redis, y con 11 workers rinde menos que con 1 y gasta 3× la
CPU. Por petición: 3,6 µs de `kevent` (todo en `ReactorState::wait`, hilo reactor) frente a 0,2 de
Redis, y un aviso por pipe (`to_reactor` → `read` del reactor) cada vez que una fibra aparca en su
socket; los workers pasan el 56 % de su tiempo en `swtch_pri` (el giro antes de aparcar,
`RAYLANG_SPIN_US`; con 0 la CPU baja de 402 % a 206 % sin perder rendimiento). Es la misma familia
que #75/#107 (despertar entre workers 1,75–5,5 µs frente a 0,2 en el mismo worker).

**Cómo (a medir, PERFORMANCE §17 cuando arranque).**
1. Interés por socket registrado UNA vez (`EV_CLEAR`/edge-triggered, o `EV_DISPATCH`) en vez de
   `EV_ADD`/`EV_ONESHOT` por aparcada: quita el `kevent` de registro por petición; el reactor solo
   recoge eventos.
2. Sin pipe por fibra: el worker que aparca una fibra no avisa al reactor (el interés ya está); el
   reactor despierta al worker dueño con el mecanismo de M363 (notify del worker), no al revés.
3. Reactor por worker (`kqueue` propio, sondeado cuando el worker no tiene trabajo listo, M358 ya lo
   dejó como opción en PERFORMANCE §10–§11): elimina el hilo reactor y el cruce de hilos por
   petición; es el diseño de Seastar/io_uring-per-core y el que hace que más workers escalen.
4. Giro por defecto: `RAYLANG_SPIN_US` para servidores de red dobla la CPU sin ganar nada; medir un
   default adaptativo (girar solo si el último despertar llegó dentro del giro) o 0 con fibras de
   red. Documentar el modelo del reactor y el valor por defecto en `llms.txt`/REFERENCE.

**Impacto.** Alto y transversal: es el camino caliente de toda la red nativa (raykv, raylb,
rayauth, web). Se hace solo con el banco de #163 (servidor mínimo + `redis-benchmark` × 2–4 clientes,
CPU del servidor) y los de M363/M365 (`actor_ask`, `actor_shard`, raylb p99) como guardas de no
regresión. Antes de 3 hay que decidir si el reactor por worker es el default (pendiente de M358).

## 111. `std/audio` v3: formatos s24/s32/f32 y descartar la cola (rayplay #166/#167, oct 2026) — ✅ EJECUTADA como M398 (DESIGN §370)

**Qué.** `std/audio` solo acepta s16le entrelazado: un reproductor de FLAC/ALAC a 24 bits tiene que
reducir con dither (rayplay lo hace con TPDF, siseo a −93 dBFS), y el volumen o las mezclas pierden
resolución. CoreAudio, AAudio y ALSA aceptan s24/s32 y float32 directamente. Además `close(h)` deja
sonar lo encolado con un fundido (M396 lo documenta) y no hay forma de DESCARTARLO: un salto o una
pausa obligan a mantener la salida abierta y fundir a mano.

**Cómo.** (1) `audio.open_format(rate, channels, format, latency_ms)` con `format` en `"s16le" |
"s24le" | "s32le" | "f32le"` (o un struct de opciones); el alimentador convierte al formato nativo
del backend solo donde haga falta (AudioQueue y AAudio aceptan los cuatro; ALSA según la tarjeta) y
`write` sigue siendo «octetos entrelazados», con el tamaño de muestra del formato. (2) `audio.flush(h)`
descarta el pipe y el anillo y corta con la rampa anti-clic ya existente: el salto llega sin solape.

**Impacto.** Superficie nueva de stdlib sin romper (`open` y `open_latency` siguen siendo s16le); toca
los tres backends de `crates/ray-runtime/src/audio.rs` y el `ring`; medible con `RAY_AUDIO_TRACE`.

## 112. «Now Playing» y controles del sistema para programas que suenan (`std/media`, rayplay #170, oct 2026) — ✅ EJECUTADA: macOS e iOS en M403 (DESIGN §375), Android y Linux en M404 (DESIGN §376), Windows en M405 (DESIGN §377)

**Qué.** Un programa con `std/audio` en iOS/Android no aparece en la pantalla de bloqueo ni en el
Centro de control, y los botones de reproducir/pausa/siguiente (y los auriculares) van a la última
app que sí lo hizo. Un reproductor necesita decir qué suena (título, artista, álbum, duración,
posición, carátula) y recibir las órdenes del sistema. El shell iOS solo configura la sesión
`playback` (`[ios] background_audio`); el servicio Android `mediaPlayback` saca una notificación
fija sin `MediaSession`; la página no puede usar `navigator.mediaSession` porque el sonido no sale
del webview y su JS se suspende en segundo plano.

**Cómo.** Un módulo `std/media`: `now_playing(NowPlaying { title, artist, album, duration_ms,
position_ms, playing, artwork: bytes })` y los controles como eventos del bucle de `std/ui`
(`media` con `play`, `pause`, `toggle`, `next`, `previous`, `seek(ms)`) o un canal. Backends:
`MPNowPlayingInfoCenter` + `MPRemoteCommandCenter` en iOS y macOS (en el shell ObjC generado y en la
app de escritorio), `MediaSession` en Android (que además da la notificación con controles) y MPRIS
por D-Bus en Linux. Las órdenes llegan por el mismo cauce que `lifecycle` (`ray_ui_push_event`).

**Impacto.** Arco de plataforma (cuatro backends, shells generados de iOS/Android, eventos nuevos en
`std/ui`), sin romper nada existente. Depende de §111 solo en la medida en que un reproductor real
querrá las dos cosas; son independientes.

## 113. Lo que dejaron abierto rayzip, raycron, raydata, raystat, rayffi y raymcp (#188–#221, oct 2026)

M411 (DESIGN §383) arregló lo que era del lenguaje. Esto pide diseño, un paquete o una release de
paquetes:

1. ✅ EJECUTADA como M418 (DESIGN §392, 1.27.73; decisión del usuario, 21 oct 2026). **`==` despacha a `impl Eq`** (raydata #206). Hoy `==` es estructural por SPEC §7 y un `impl Eq`
   a mano solo vale con `.eq()`. Rust, Swift y Kotlin hacen que `==` sea el `Eq` del tipo, y lo
   que espera quien escribe `impl Eq` es eso. Coste: cambio de semántica (un programa que hoy
   compara estructuralmente un tipo con `impl Eq` distinto cambiaría), bajada `a == b` →
   `a.eq(b)` en el checker cuando el tipo tiene impl de usuario, `contains` con el diccionario, y
   `==` sobre `T: Eq`. Impacto: **alto** (semántica de un operador); decisión del usuario.
2. ✅ EJECUTADA como M415 (DESIGN §387, 1.27.70). **Inflate incremental en el runtime** (rayzip #189): `stream_push` es raylang puro, 15× más lento
   que `inflate_raw` en nativo y 1350× en la VM. Un `InflateState` de miniz por handle exige
   liberarlo (`stream_close`) — los streams de un servidor WebSocket viven una sesión entera, y sin
   destructores un handle olvidado es memoria perdida. Diseño: handle explícito + liberación al
   terminar el stream + el respaldo raylang actual para `--without deflate`.
3. ✅ EJECUTADA como M419 (DESIGN §391, 1.27.72; paquete `zip` 0.1.0). **`std/zip` completo** (rayzip #193): lector sobre un handle de archivo (directorio central desde
   la cola, entradas por streaming, ZIP64) y escritor. rayzip ya tiene ~940 líneas que lo hacen;
   lo natural es un paquete `zip` a partir de ellas más que crecer la stdlib.
4. ✅ EJECUTADA como M416 (DESIGN §388, 1.27.71; `tz`/`cron` 0.2.0). **Hora local** (rayzip #200, raycron #202): `time.local_offset_ms(instant_ms)` (localtime_r /
   GetTimeZoneInformationForYear) en `std/time`, `tz.system()` en Windows por el nombre de zona de
   Windows y la tabla `windowsZones.xml` de CLDR, y `cron.next_after_in(s, zone, ms)` en el paquete
   `cron` con la política de raycron (salto de primavera: dispara en el salto; repetición de otoño:
   una vez si la hora es fija, en las dos pasadas si va cada hora).
5. ✅ EJECUTADA como M417 (DESIGN §389, 1.27.72). **FFI por plataforma** (rayffi #215): elegir el nombre de la biblioteca por SO (`extern "z"
   windows "zlib1" { … }` o una tabla en `ray.toml`) y comprobar si una biblioteca está
   (`ffi.library_available("z") -> bool`), para no descubrirlo con un pánico en la primera llamada.
6. ✅ EJECUTADA como M412 (DESIGN §384, 1.27.67; `llm`/`mcp`/`agent` 0.2.1). **Paquetes de agentes** (raymcp #219–#221): `ray registry mirror` fija cada dependencia hermana a
   su tag git del momento, así que `llm`/`mcp` 0.2.0 arrastran `net` v0.5.0. Opciones: publicar
   0.2.1 (pinneadas a `net` 0.10.x) y que el espejo escriba un rango del índice (`^0.10`) en vez de un
   tag; que `ray fetch` avise cuando un requisito exacto queda sustituido; `serve.write_tool` con
   `destructiveHint: false` que `agent.connect` lea como `WRITE` (#220); `llm/llm` reexportando
   `Config`/`ToolCall` y `ray doc` mostrando el módulo del tipo de retorno (#221).
7. ✅ EJECUTADA como M414 (DESIGN §386, 1.27.69). **`ray test` parado deja huérfano su binario de test** (raystat #207, nota): parar `ray test
   --native` por su PID no se lleva al hijo. Un grupo de procesos propio para el binario (y
   reenviar SIGTERM) lo resolvería.
8. ✅ EJECUTADA como M414 (DESIGN §386, 1.27.69). **`ray fmt` no es idempotente en un caso** (visto en M412): un `if (…) { a } else if (…) { b }
   else { c }` en una línea, como valor de un campo de un literal de struct que va de argumento
   (`xs.push(T { risk: if … })`), tarda DOS pasadas en estabilizarse: la primera expande el `if` y
   deja el literal con la envoltura larga, la segunda vuelve a pegar el literal a la llamada. La
   guarda `fmt_policy` lo detecta como «el formateador no converge». Bug de `src/fmt.rs`, chico.

## 114. Separadores `_` en literales numéricos (rayzip #224, oct 2026) — ✅ EJECUTADA como M421 (DESIGN §394, 1.27.75; decisión del usuario, 21 oct 2026)

rayzip copió `3_600_000` de una doc de la stdlib y no compiló: raylang no acepta `_` en los
literales (`1_000_000` es un error de sintaxis). La doc se corrigió (M420); queda la pregunta de
si el lenguaje debería aceptarlos, como Rust, Python, Java, Swift, Go y JS. Coste: lexer (y su
espejo selfhost), formateador (preservar la forma del usuario, como hace con `0xFF`), gramáticas de
editores (tree-sitter, Sublime, VS Code) y SPEC §1. Impacto: **bajo**, puramente aditivo (un
programa válido hoy sigue siéndolo). Pendiente de decisión del usuario.

## 115. Lo que dejó abierto raysec (#232, #234; oct 2026)

- **#232 — una tarea que falla y nadie espera muere en silencio.** Hoy: documentado en `spawn`,
  REFERENCE y `llms.txt`. Propuesta: escribir el fallo en stderr en el momento en que la tarea
  muere (`task <id> failed: <mensaje>`), como hace Rust con un hilo que entra en pánico, aunque
  después alguien la espere con `join`/`try_join`. Coste: los tres motores (VM, intérprete sin
  fibras no aplica, nativo), y una forma de silenciarlo para quien ya gestiona el error (el rpc y
  el webserver hacen `try_join` y registran por su cuenta: saldría dos veces). Impacto: **medio**,
  cambia lo que ve stderr en programas que hoy funcionan. Pendiente de decisión del usuario.
- **#234 — no hay timeout de escritura.** ✅ EJECUTADA (1.27.78, DESIGN §397): `net.set_write_timeout(h, ms)`
  en los tres motores (VM: `park_write` con plazo; nativo con fibras: `wait_writable_timeout` y
  `write_all_wait_timeout` en TLS; hilo-por-tarea e intérprete: `SO_SNDTIMEO`), error estable
  `"write timeout"`; el webserver de `net` 0.11.1 lo pone por conexión (`Limits.write_timeout_millis`,
  30 s).

## 116. Lo que dejó abierto rayreq (#245–#270; oct 2026) — ✅ EJECUTADA como M427 (DESIGN §402, 1.27.81; recomendaciones aprobadas por el usuario, 25 oct 2026)

Lo de rayreq que afecta a la toolchain y no entró en M426 (DESIGN §401), con su clasificación.
Todas se hicieron según la recomendación de cada entrada; queda abierta solo la de `as` entre
literales en constantes (impacto bajo, sin petición).

- **#259 — objetos JSON con orden de inserción.** `JObject` es un `Map` ordenado por clave. Opciones:
  (a) que `Map` conserve el orden de inserción (como los dict de Python): cambia el orden de
  iteración de TODO `Map` del lenguaje, y hay código y tests que dependen del orden por clave;
  (b) `json.parse_ordered -> JsonOrdered` con objetos como `[(string, JsonOrdered)]`: aditivo, pero
  duplica la API de acceso; (c) un `JObject` con un mapa ordenado propio: rompe los `match` sobre
  `Json`. **Impacto alto** (superficie estable). Recomendación: (b), junto con #257.
- **#257 (resto) — el número JSON como texto.** Un `JInt(int)` o un `JNum` que guarde el literal
  rompe los `match` exhaustivos de usuario sobre `Json`. Va con la decisión de #259: un `Json` v2
  aditivo (`parse_ordered`/`parse_exact`) que conserve orden y texto de números, sin tocar el
  actual. Mientras, `raw_at`/`compact` (1.27.80) cubren leer un id de 64 bits.
- **#260 — YAML.** rayreq ofrece su lector (800 líneas, contrastado con libyaml sobre las
  descripciones OpenAPI de GitHub y Stripe). Decidir: `std/yaml` en la stdlib (como `std/toml`) o
  un paquete `yaml` en el índice. Recomendación: paquete primero (no fija una API estable antes de
  usarla), tomando el código de rayreq con su permiso y su licencia.
- **#245 — posición de ventanas.** `x`/`y` en `WindowOptions`, `ui.frame(h) -> (x, y, w, h)` y
  quizá `cascade: bool` (AppKit `cascadeTopLeftFromPoint:`). Trabajo en los tres backends; Windows
  y Linux se prueban en las VMs. Impacto bajo (aditivo).
- **#252 — renombrar un menú.** `ui.rename_menu(old, new)` o un id estable por menú. Aditivo, tres
  backends.
- **#270 — barra de título más alta con `full_content`.** Una opción (`titlebar_height`) que centre
  los semáforos: en macOS, una `NSToolbar` vacía con estilo `unified` o mover los botones a mano;
  actualizar `window.ray.titlebar_height`. Aditivo.
- **#263 (resto) — `open_url` en móvil.** Un método nuevo en el puente de los shells (`Intent
  ACTION_VIEW` en Android, `openURL:` en iOS); exige regenerar el shell.
- **#258 (resto) — `as` entre literales en expresiones constantes** (`const R: char = 0xFFFD as char`).
  Con fmt conservando los escapes, `const R: char = '\u{FFFD}'` ya sirve. Impacto bajo.
- **#250 (resto) — desactivar la verificación TLS por petición.** Un cliente REST de desarrollo la
  necesita para certificados autofirmados. Toca el runtime TLS (rustls con un verificador que acepta
  todo) en los tres motores y es fácil de usar mal: si se hace, que el nombre lo diga
  (`insecure_skip_verify`), que no exista en `request`/`fetch` sino en una forma explícita, y que el
  error del certificado sugiera primero añadir la CA (`tls_trust_ca`). Decisión del usuario.
- **#248 (resto) — `NULL` como parámetro de SQLite.** Los parámetros son `[string]`; `query_opt` ya
  distingue `NULL` al leer. Para escribirlo hace falta un primitivo con máscara (como
  `__sqlite_query_nulls`) y una forma `exec_opt(c, sql, [Option<string>])`. Aditivo.


## 117. Segunda mirada a 1.27.80/1.27.81 (revisión de código, 25 oct 2026) — ✅ EJECUTADA como M428 (DESIGN §403, 1.27.82)

Desde 1.27.81 toda release pasa una revisión de código independiente antes del tag. La primera cazó
una divergencia VM/nativo (guardas de `match` no visitadas en `transpile/analysis.rs`, corregida en
la misma PR) y dejó estos pendientes, ninguno bloqueante:

- **TLS: `UnexpectedEof → Ok(0)` también en el servidor y durante el handshake**
  (`crates/ray-runtime/src/tls.rs`, y la VM hace lo mismo en `builtins::tls_read`). Correcto para el
  cliente tras el handshake (#250); un cliente que muere a medio handshake se ve como «petición
  vacía». Acotarlo al cliente post-handshake en AMBOS motores a la vez. Impacto bajo.
- **`headless_frames` no se vacía al cerrar** (`ui.rs`): guardar el marco en `WinState` y borrar
  la tabla paralela. Solo headless.
- **`ray fmt` y los escapes en patrones** (`fmt_literal_pattern` pasa un `keep` vacío): `match (s)
  { "\u{a0}" => …` vuelve a perder el escape; y `source_escapes` indexa por carácter, así que
  `"A\u{41}"` sale `"\u{41}\u{41}"`. Indexar por posición dentro del literal.
- **Una `String` por carácter** en `url.find_any` y en `yaml` (`",[]{}".contains(ch.to_string())`):
  comparar `char` directamente. Rendimiento, no corrección.

## 118. Arranque y memoria del nativo: lo que cuestan los workers (26 oct 2026)

Medido con el programa vacío del banco poliglota (M3 Pro, 11 cores): el binario nativo pasó de
1,8 MB (hasta 1.27.5) a 3,0 MB de RSS pico (1.27.83) porque `main` corre como fibra del scheduler
desde M329 y los N workers nacen al arrancar aunque el programa no haga `spawn`: ~86 KB por worker
(pila de hilo tocada, heap local de mimalloc, el `kqueue` por worker de M399) y 0,33 MB del
scheduler con un solo worker. `RAYLANG_THREADS=1` → 2,16 MB; `--without fibers` → 1,83;
`--without fibers,mimalloc,ahash` → 1,41 (= Rust). Arranque: 2,33 ms con 11 workers, 2,09 con uno,
1,87 Rust, 2,13 Go.

**Workers perezosos (levantarlos en el primer `spawn`/E/S) — evaluado y NO adoptado por ahora**:
ganaría 0,9 MB y 0,24 ms solo en programas que nunca lanzan tareas ni hacen E/S asíncrona; en los
demás el coste se mueve al primer `spawn` (p99 peor en el calentamiento) y añade un estado «aún no
hay workers» a los caminos más delicados de `fibers.rs` (M319, M363–M365, M399–M402, M413). Si
alguna vez pesa, la vía barata es **adelgazar el worker**, no cambiar cuándo nace: crear el reactor
`kqueue` en el primer uso del worker y reducir la reserva inicial del heap local. Impacto bajo; sin
fecha. La memoria y el arranque que sí importan están en la VM (16,6 MB / 6,7 ms por `ray run`,
regresión anotada en PERFORMANCE desde 1.14).

## 119. Lo que dejó abierto la tanda de apps nuevas (#280–#303; oct 2026)

Lo pequeño y lo roto se hizo en M434 (DESIGN §409). Quedan cuatro piezas que cambian una API o
piden un análisis nuevo; ninguna bloquea a las apps (todas tienen rodeo en su repo):

1. **[EJECUTADA — M436, DESIGN §411: `with_body_stream` + `next_body_chunk`/`read_body`, `pass_too_large` + `body_too_large`, net 0.15.0]** **`webserver`: cuerpo de petición en streaming y 413 propio (#284).** `Request.body` llega
   entero (un PUT de 64 MiB = 316–351 MiB de RSS, ~5× el cuerpo) y un cuerpo mayor que
   `max_body_bytes` responde 413 en texto plano antes del handler (rayblob no puede contestar el
   `EntityTooLarge` en XML de S3; además escribe en stderr con `no_stdout`). Propuesta: un
   `Request` con el cuerpo como `Channel<bytes>` (o `read_body(req, max)` por trozos con
   contrapresión) y un gancho para la respuesta de 413. Impacto: medio-alto (toca el lector de
   peticiones y el contrato de `serve_raw`); la copia 4,5× es la misma pieza que el `read_bytes`
   + copia por canal de PERFORMANCE/raystream.
2. **[EJECUTADA — M435, DESIGN §410: `net/sigv4` verifica (`Claim`, `verify`, `presign`, piezas públicas), net 0.14.0]** **`net/sigv4` como servidor (#285).** Solo firma como cliente y hashea siempre el cuerpo. Un
   servidor compatible con S3 necesita verificar con el hash que declaró el cliente
   (`UNSIGNED-PAYLOAD`, `STREAMING-…`), URLs prefirmadas (`X-Amz-*` en la query) y chunks
   firmados. Propuesta: exponer `canonical_request` (con el hash dado), `signing_key`,
   `string_to_sign`, más `presign` y `verify`; rayblob lleva ~300 líneas propias verificadas contra
   los siete ejemplos de la doc de S3 — candidatas a volver al paquete.
3. **[EJECUTADA — M435, DESIGN §410: módulo `net/dns_message` aparte (`Query`/`Answer`/`Response`, `Data` con SOA); `Record` intacto]** **`dns/message` de lectura y escritura (#287).** `net/dns` es cliente: `build_query`,
   `parse_records`, `query_*`. Un servidor necesita leer la pregunta (punteros, EDNS OPT), escribir
   las cuatro secciones con compresión, AA/TC/RCODE y truncar a `udp_limit`; `parse_records` no
   expone authority/additional ni el rcode y `Record` no tiene SOA. raydns lleva `src/wire.ray`
   (~400 líneas) probado en los dos sentidos contra `net/dns` y `dig`. Propuesta: `Message {
   header, question, answers, authority, additional }` + `parse`/`render` que use también el
   cliente.
4. **Mover la captura de `spawn` cuando no se usa después (#302).** Hoy se copia entera al heap de
   la fibra nueva (O(n) antes de arrancar) y el original sigue vivo: un estado de un millón de
   filas construido antes del `spawn` ocupa el doble (1161 vs 653 MiB en raysql). Documentada la
   receta (construirlo dentro de la fibra). Mover exige saber que la variable no se lee después del
   `spawn` en la fibra madre: un análisis de último uso sobre el AST (el de `split_consumed_only_by_for`
   es un primo pequeño) y, en la VM, trasladar el objeto entre heaps sin copiar. Impacto medio;
   ganancia solo en ese patrón.

Nota de M435: `ray doc` dentro de un proyecto resuelve las dependencias instaladas en `.ray-deps/`
(las del índice) pero NO una dependencia `path:` (`net = "path:../packages/net"` → «is not a
builtin…» para `sigv4.verify`), que es justo la forma de trabajar sobre un paquete sin publicarlo.
Bajo impacto; mismo arreglo que el MCP: resolver `path:` del `ray.toml` como una raíz más.

Y una nota de #296 que no es del lenguaje sino de `ray check`: un módulo chequeado SUELTO (`ray
check` en `packages/db`, «module without main») resuelve `send(c, 112, pl)` contra el builtin
`send` y falla, mientras cargado por el loader resuelve a `postgres.send` y pasa. Es la regla de
M196 vista desde el otro lado; `ray check` de un paquete debería chequear sus módulos como los
carga el loader. Bajo impacto (los tests de los paquetes van por el loader).

## 120. La caché nativa crecía sin límite (oct 2026) — ✅ EJECUTADA como M437 (DESIGN §412)

**Hecho.** `~/.ray/native-cache` pesaba 198 GB en la máquina del autor: 91 GB en `debug/deps`,
64–85 GB en `debug/incremental` (2.654 directorios) y 3,5 GB de binarios de 2.139 programas
distintos. Cada `ray build --native` genera un pkg Cargo con el hash de la ruta canónica del fuente
(H14) y Cargo no poda nunca: cada programa, y sobre todo cada fixture de la suite de tests (71
archivos con `--native`, en directorios temporales), dejaba para siempre su `incremental/` y sus
objetos en `deps/`. Las dependencias del runtime (lo caro) son 1–3 GB por target y perfil.

**Clasificación.** Tooling (CLI), sin tocar la SPEC ni la semántica del binario. Impacto bajo en
el lenguaje y alto en la experiencia: una caché que el usuario no debería ver no puede costarle el
disco.

**Decisiones** (la vara es *mantener el lenguaje simple*: lo mínimo visible, nada configurable):
1. `CARGO_INCREMENTAL=0` en los builds nativos. Medido: igual o más rápido (1,78 s vs 1,92 s por
   rebuild tras editar en debug; 4,1 s en ambos con `--release`, donde cargo ya no era
   incremental), y deja de escribir 25–30 MB por programa.
2. Poda automática al final de cada build: por perfil, conserva los programas tocados en los
   últimos 7 días y como mucho los 32 más recientes; el recién compilado siempre; las deps del
   runtime nunca. Sin configuración. Solo lista directorios.
3. `RAY_NATIVE_CACHE` reubica la caché; la suite del repo la fija en `target/ray-native-cache`
   (`.cargo/config.toml`), que cachea CI y borra `cargo clean`.
4. `ray clean [--dry-run]`: informe por target y borrado de la caché entera.

**Descartado.** Un tope configurable en bytes, LRU por tamaño, un demonio de limpieza, o quitar el
hash de ruta del pkg (resuelve una carrera real; con la poda su coste desaparece).

## 121. Notificaciones en móvil: locales, programadas y push (nov 2026) — fase 1 ✅ EJECUTADA como M442 (DESIGN §417); push (M443) y servidor (M444) pendientes

**Hecho.** Una app móvil nueva del usuario necesitará notificaciones y hoy `ui.notify`, `ui.badge`
y `ui.request_attention` devuelven `Err("ui: notifications are not available in the mobile shell
yet")` bajo el shell (ui.rs `app_op`). No hay entitlements en el bundle iOS, ni Firebase en el
Android, ni ningún evento de notificación que llegue al programa en móvil. El hallazgo saldrá
seguro; se investiga antes para que la primera versión sea la correcta.

**Qué ofrece cada plataforma** (verificado contra la documentación oficial, nov 2026):

| | iOS (UserNotifications, iOS 15+) | Android (NotificationManager, minSdk 24 / target 35) |
|---|---|---|
| Permiso | `requestAuthorization` con opciones `alert/sound/badge/provisional/timeSensitive/criticalAlert/providesAppNotificationSettings`; estados `notDetermined/denied/authorized/provisional/ephemeral`. `provisional` entrega en silencio sin diálogo. | `POST_NOTIFICATIONS` (API 33, en tiempo de ejecución); por debajo, sin permiso. `areNotificationsEnabled()`. Pedirlo en contexto, no al arrancar (M325: el diálogo pausa la Activity y produce un `lifecycle background` fantasma). |
| Contenido | title/subtitle/body, `sound` (`default`, archivo, crítico con volumen), `badge`, `threadIdentifier` (agrupación), `categoryIdentifier` (acciones), `userInfo`, adjuntos (imagen/vídeo), `interruptionLevel` (`passive/active/timeSensitive/critical`), `relevanceScore`. | title/text/subText, `BigTextStyle`/`BigPictureStyle`/`InboxStyle`/`MessagingStyle`, `ProgressStyle` (API 36, Live Updates), icono pequeño obligatorio, color, `group` + summary, `tag`+`id`, acciones con `RemoteInput`, `setOngoing`, `setTimeoutAfter`, `setAutoCancel`. |
| Importancia | Por notificación (`interruptionLevel`). `timeSensitive` requiere la capability; `critical` requiere entitlement concedido por Apple. | Por **canal** (`NotificationChannel`, API 26): `IMPORTANCE_MIN/LOW/DEFAULT/HIGH`, sonido, vibración, luces; el canal se crea una vez y el usuario lo controla en Ajustes. |
| Programadas | `UNTimeIntervalNotificationTrigger` (≥ 60 s si repite), `UNCalendarNotificationTrigger` (componentes de fecha, repetible), `UNLocationNotificationTrigger`. **Límite: 64 pendientes por app.** | No hay API de notificación programada: `AlarmManager` + `BroadcastReceiver` que la muestra. Inexacta (`setAndAllowWhileIdle`, ventana ≥ 10 min en API 31+) sin permiso; exacta con `SCHEDULE_EXACT_ALARM` (el usuario la concede en Ajustes, no pre-concedida en API 33+) o `USE_EXACT_ALARM` (solo alarmas/calendarios, política de Play). Se pierden al reiniciar: `RECEIVE_BOOT_COMPLETED` + persistir. |
| Primer plano | `willPresent` decide si se muestra el banner con la app delante. | Se muestra siempre; la app decide no emitirla. |
| Pulsación | `didReceiveResponse`: identificador, acción, texto introducido; el sistema arranca la app si estaba cerrada. | `PendingIntent` a la Activity con extras; `onNewIntent` si ya estaba viva. |
| Push | **APNs** directo: `registerForRemoteNotifications` → token en el `UIApplicationDelegate`; entitlement `aps-environment` (development/production, lo fija el perfil); `content-available` (push silencioso, ~30 s de fondo, `UIBackgroundModes remote-notification`); `mutable-content` requiere una Notification Service Extension (target aparte). | **FCM** (de facto; Play Services): SDK `firebase-messaging` + plugin `google-services` + `google-services.json`; `FirebaseMessagingService.onNewToken/onMessageReceived`; mensajes *notification* los muestra el sistema en segundo plano, *data* llegan siempre a la app. FCM está migrando de *registration tokens* a *Firebase Installation IDs* (modo opcional en 2026; los tokens siguen funcionando). Alternativa sin Google: UnifiedPush (distribuidor aparte, nicho F-Droid). |
| Servidor | HTTP/2 **obligatorio**, `api.push.apple.com/3/device/<token>`, JWT **ES256** (clave `.p8` PKCS#8, `kid`+`iss`=team, renovar cada 20–60 min), cabeceras `apns-topic/push-type/priority/expiration/collapse-id`, 4 KB, `410 Unregistered`. | HTTP/1.1 `POST fcm.googleapis.com/v1/projects/<id>/messages:send`, OAuth2 con cuenta de servicio (JWT **RS256** → `oauth2.googleapis.com/token`, 1 h), recurso `Message` con bloques `android`/`apns`/`webpush`; el mismo envío llega a iOS vía APNs si se quiere un solo proveedor. |

**Lo que raylang ya tiene y se reutiliza.** `mac::notify` (M371) con `UNUserNotificationCenter`,
`un_did_receive_response` y `un_will_present` es el mismo framework que iOS: se comparte casi
entero. El evento `"notification"` (tag al pulsar) y la cola de `std/ui` (`push_event`, ventana 0
en móvil) ya existen. En el shell Android hay canal (`ray_playback`), `PendingIntent` y
`RayBridge` con callbacks opcionales (`MID_*` con exception-clear: un shell viejo da un error
«regenerate the shell», no un crash). Del lado servidor: `std/crypto.p256_sign` (ring, firma fija
`r||s` = exactamente lo que ES256 necesita), `rsa_pkcs1_sign` (RS256), `tls.connect_h2` (ALPN h2)
y el framing HTTP/2 + HPACK de `net/grpc_h2` (M321). Ninguna crate nueva.

**Clasificación.** Stdlib + shells + bundle + paquete `net`. Sin tocar la SPEC. Impacto alto en
producto (una app móvil seria sin notificaciones no existe) y medio en mantenimiento (dos shells,
dos proveedores). Riesgo contenido si se hace por fases y con la misma forma que `std/media`
(módulo propio, túnel `__ui_window(0, "notify_*", …)`, eventos en la cola de `std/ui`, headless
con traza).

**Propuesta: módulo `std/notify`** (`ui.notify`/`notify_with` quedan como atajos sobre él):

```raylang
import std/notify

// Permiso (bloqueante como el picker: petición/respuesta por condvar; en Android se
// silencian los eventos lifecycle mientras el diálogo del sistema está delante — M325).
let st = notify.request_permission(notify.Options { provisional: false, time_sensitive: false })?
// -> "granted" | "denied" | "provisional" | "not_determined"; notify.status() lo consulta sin pedir.

// Canales (Android; iOS y escritorio los ignoran con Ok). Un canal "default" se crea solo.
notify.channel(notify.Channel { id: "orders", name: "Pedidos", importance: "high", sound: "default" })?

// Mostrar ahora
let n = notify.message("Pedido enviado", "Llega el viernes")
    .with_id("order-42").with_channel("orders").with_group("orders").with_data("{\"order\":42}")
    .with_interruption("time_sensitive").with_actions([notify.action("track", "Seguir")])
notify.show(n)?

// Programar (iOS: trigger nativo, 64 pendientes; Android: AlarmManager inexacto + receiver,
// persiste y se rearma al reiniciar; exacto solo con `[android] exact_alarms = true`)
notify.schedule(n, notify.Trigger.After(3600, false))?          // segundos, repetir
notify.schedule(n, notify.Trigger.Daily(9, 0))?                   // hora local
notify.cancel("order-42")?; notify.cancel_all()?; notify.pending()?; notify.clear_delivered()?
notify.set_badge(3)?                                              // = ui.badge en escritorio

// Eventos en la cola de std/ui:
//   ("notification", 0, "<id>\t<action>\t<text>")  → notify.event_tap(e) -> Option<Tap>
//   ("push_token", 0, "<hex|fcm-token>")           → tras notify.register_push()
//   ("push", 0, "<json>")                           → payload data (incl. push silencioso)
// Si la app arranca por una pulsación, el evento se encola ANTES de arrancar (como "open").
```

**Push en el manifiesto** (el bundle genera lo que haga falta; sin la clave, nada cambia):

```toml
[ios]
push = true                 # entitlement aps-environment (+ archivo .entitlements y
                            # CODE_SIGN_ENTITLEMENTS en el xcconfig); AppDelegate con
                            # didRegisterForRemoteNotifications… → ray_ui_push_token
background_push = true      # UIBackgroundModes += remote-notification (content-available)

[android]
push = "fcm"                # plugin google-services + firebase-messaging (BoM), servicio
google_services = "google-services.json"   # RayMessagingService, meta-data canal/icono por defecto
exact_alarms = true         # SCHEDULE_EXACT_ALARM para Trigger exactos (opcional)
```

**Servidor (paquete `net`, release propia):** `net/apns` (`Client.new(team, key_id, p8_pkcs8,
bundle_id, sandbox)`, `send(token, Payload, Headers) -> Result<Receipt, ApnsError>`, JWT ES256
cacheado 50 min, conexión HTTP/2 reutilizada sobre `tls.connect_h2` + `grpc_h2` refactorizado en
un `net/h2_client` genérico, errores tipados con `Unregistered`) y `net/fcm` (`Client.from_service_account(json)`,
token OAuth2 cacheado, `send(Message)`); `net/jwt` gana `sign_es256`/`sign_rs256`. **Verificar
antes con una `.p8` real** que ring acepta su PKCS#8 (ring exige la clave pública dentro del
`ECPrivateKey`; las de Apple la traen, pero hay que probarlo).

**Fases propuestas** (una PR y un M por fase; la app del usuario puede empezar con la 1):
1. **M442 — locales**: `std/notify` completo salvo push en iOS, Android y escritorio (mac/gtk
   sobre lo de M371; Windows sigue `Err`), permiso, canales, programación, eventos, badge, headless
   con traza y `RAY_UI_NOTIFY_CLICK`. Test en simulador iPhone y AVD `rayavd`.
2. **M443 — push en el cliente**: `[ios] push`, `[android] push = "fcm"`, `register_push`,
   eventos `push_token`/`push`, push silencioso, arranque por notificación. Prueba iOS
   extremo a extremo sin dispositivo con `xcrun simctl push <udid> <bundle> payload.apns`; Android
   con una imagen de AVD con Google APIs.
3. **M444 — `net/apns` y `net/fcm`** + ES256/RS256 en `net/jwt`, con un servidor APNs/FCM falso
   en los tests (como el Postgres falso de `postgres_v2_cli`).

**Fuera de la primera versión (apuntado, no descartado):** acciones con texto (`RemoteInput` /
`UNTextInputNotificationAction`), adjuntos de imagen, Live Activities / Live Updates
(`ProgressStyle`), alertas críticas (entitlement de Apple), Notification Service Extension
(`mutable-content`), UnifiedPush, modo FID de FCM, AlarmKit (iOS 26), notificaciones en Windows.

## 122. `std/alarm`: alarmas de verdad con la app cerrada (nov 2026) — ✅ EJECUTADA como M448 (DESIGN §421, Android + contrato) y M448b (iOS 26, AlarmKit)

**Hecho.** pepa (#341, re-medido con 1.27.91 en un iPhone 12): a la hora de la toma, la
notificación programada de `std/notify` llega y suena **una vez**, con el tono por defecto o
—desde M447— con la melodía de la app, hasta 30 s. Quien prueba la app pidió «que comience a
sonar la alerta de la app, no un simple clic», en bucle hasta responder, con la pantalla
bloqueada **y con la app cerrada**. Con la app cerrada no corre ningún código del programa: solo
el sistema puede sonar. El rodeo actual de pepa (`[ios] background_audio` + una salida de
`std/audio` abierta en silencio para que iOS no la suspenda, y la melodía a la hora) funciona
mientras nadie cierre la app desde el selector, y gasta batería.

**Qué ofrece cada plataforma** (verificado contra la documentación y la sesión 230 de la WWDC25,
nov 2026):

| | iOS 26+ (AlarmKit) | Android (AlarmManager + servicio en primer plano) |
|---|---|---|
| Permiso | `NSAlarmKitUsageDescription` en Info.plist (ya expresable con `[app.plist]`); `AlarmManager.shared.requestAuthorization()` o el sistema lo pide con la primera alarma; estados `notDetermined/authorized/denied`; revocable en Ajustes. | `SCHEDULE_EXACT_ALARM` (el usuario la concede en Ajustes) o `USE_EXACT_ALARM` (permiso normal, política de Play: solo apps de alarma/calendario — pepa lo es). `POST_NOTIFICATIONS` (API 33). |
| Programación | `Alarm.Schedule.fixed(Date)` (absoluta, no sigue cambios de zona) y `.relative(time: (hour, minute), repeats: .never | .weekly([días]))` (sigue la zona). Cuenta atrás opcional `CountdownDuration(preAlert:postAlert:)`. `schedule(id:configuration:)`, `cancel`, `stop`, `pause`, `resume`, `alarms` (lista). | `setAlarmClock(AlarmClockInfo, PendingIntent)`: exacta, visible en la barra de estado como alarma próxima, exenta de Doze. Un `BroadcastReceiver` recibe el disparo; `RECEIVE_BOOT_COMPLETED` rearma (como `RayNotifyReceiver`, M442). |
| Qué ve el usuario | Alerta **del sistema** (Lock Screen, Dynamic Island, StandBy, Apple Watch) con título, botón de parar (`AlarmButton`) y un botón secundario opcional (`secondaryButton`: `.countdown` = posponer con la cuenta atrás, o `.custom` → un `LiveActivityIntent`, p. ej. abrir la app). Atraviesa **silencio y Concentración** (por eso pide permiso). | Un **servicio en primer plano** (`foregroundServiceType="mediaPlayback"`; no existe tipo «alarm») que reproduce el sonido en bucle con `MediaPlayer`/`AudioAttributes USAGE_ALARM` (respeta el volumen de alarma, no el de medios, y suena en silencio) + una notificación `CATEGORY_ALARM` con `setFullScreenIntent` a una Activity de alarma (pantalla completa sobre el bloqueo, `setShowWhenLocked`/`setTurnScreenOn`). `USE_FULL_SCREEN_INTENT`: en Android 14+ Play lo concede por defecto solo a apps de alarma/llamadas; en otras, `canUseFullScreenIntent()` y el ajuste `ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT`. |
| Sonido | `AlertConfiguration.AlertSound.named("x")` — un archivo del **bundle** o de `Library/Sounds` del contenedor; por defecto el del sistema. Suena hasta que el usuario responde (es el sistema quien lo reproduce). | El servicio decide: bucle hasta «Detener», o `maxMinutes` y auto-silencio. Archivo de `res/raw/` (`[android] sounds`, M447). |
| Respuesta | El botón de parar lo gestiona el sistema; el secundario con `.custom` ejecuta un `LiveActivityIntent` (`openAppWhenRun = true`) cuyo `perform()` corre en el **proceso de la app** (la arranca si hace falta) → ahí la app sabe qué alarma y qué botón. | La Activity de alarma / las acciones de la notificación mandan Intents a la app (como el tap de M442: extra con el tag; `onNewIntent` y `onCreate`). |
| Dónde se escribe | **Swift**: AlarmKit no expone API a Objective-C. La shell iOS (ObjC) necesita un archivo Swift en el mismo target (puente por `@objc`). La **cuenta atrás** y las presentaciones `countdown/paused` exigen una **extensión de widget** con `ActivityConfiguration(for: AlarmAttributes<Meta>.self)`; la alerta sola no la necesita. | Java en la shell, como `RayNotify.java`. |
| Antes de iOS 26 | No hay nada equivalente: `Err` claro (`notify` + `sound_name` como alternativa, suena una vez). | API 24+: todo disponible (minSdk de la shell). |

**Piezas que ya existen.** La petición genérica shell↔runtime con respuesta (`shell::request`,
`onRequest`, M442) y su plazo (revisión 1.27.91); el evento con tag encolado antes de `main`
cuando la pulsación arranca la app (M442); `RayNotifyReceiver` + `SharedPreferences` + rearme
tras reinicio (M442) — la alarma usa el mismo almacén; `[ios] sounds` / `[android] sounds`
(M447) para el archivo; `[android] exact_alarms` (M442) para el permiso; `[app.plist]` para la
clave de uso de AlarmKit; la verificación en el simulador iPhone 15 Pro (iOS 26.5 disponible) y
en el AVD `rayavd` (Android 15).

**Clasificación.** Stdlib + shells + bundle. Sin tocar la SPEC. Impacto alto para apps de
recordatorios/salud (pepa), medio para el resto. Riesgo principal: la pieza Swift en la shell
iOS (hasta hoy toda en ObjC y C) y el entitlement implícito de Play para el full-screen intent
en Android.

**API propuesta: `std/alarm`.**

```rust
import std/alarm;

struct Alarm {
    id: string,            // generado si está vacío
    title: string,         // lo que muestra la alerta del sistema
    sound: string,         // "" = el del sistema; un archivo de [ios] sounds / [android] sounds
    snooze_minutes: int,   // 0 = sin «Posponer»; > 0 = botón secundario que pospone N minutos
    stop_label: string,    // "" = "Stop"
    data: string,          // vuelve en el evento
    max_minutes: int,      // Android: minutos máximos sonando (0 = hasta responder); iOS lo decide el sistema
}
fn message(title: string) -> Alarm                              // valores por defecto
fn request_permission() -> Result<string, string>               // "granted" | "denied"; espera
fn status() -> Result<string, string>                            // "not_determined" | "granted" | "denied" | "unsupported"
fn schedule(a: Alarm, when: Trigger) -> Result<string, string>   // Trigger.At(unix) | Daily(h, m) | Weekly([días], h, m)
fn cancel(id: string) -> Result<int, string>
fn cancel_all() -> Result<int, string>
fn pending() -> Result<[string], string>
fn event_response(e: UiEvent) -> Option<Response>               // evento "alarm": Response { id, action, data }
```

`action` es `"stop"`, `"snooze"` o `"open"`; el evento `"alarm"` llega por `ui.next_event`
(`tag` = `id\taction\tdata`), encolado antes de `main` si la alarma arrancó la app, como el
`"notification"` de M442. `Trigger` se comparte con `std/notify` (mismo enum; `Weekly` es nuevo
y también serviría a `notify`). `status()` da `"unsupported"` en iOS < 26, escritorio y Linux;
`schedule` devuelve `Err` ahí con el remedio (en iOS < 26: «use std/notify with sound_name»).

**Lo que hace cada shell.**

- **iOS**: un `RayAlarm.swift` en el target (la primera pieza Swift de la shell; el pbxproj gana
  `SWIFT_VERSION` y el puente `@objc class RayAlarm: NSObject`), que atiende las peticiones
  `alarm_*` del runtime por `onRequest` — como Android desde M442, en vez de más símbolos C — y
  programa con `AlarmManager.shared.schedule(id:configuration:)`: `AlarmPresentation.Alert(title,
  stopButton, secondaryButton: snooze ? .countdown : nil)`, `AlertSound.named(sound)` si hay
  archivo, `Schedule.fixed`/`.relative`. Un `LiveActivityIntent` (`RayAlarmOpenIntent`,
  `openAppWhenRun = true`) para el botón secundario cuando no es posponer; su `perform()` hace
  `ray_ui_push_event("alarm", 0, tag)`. Parar lo gestiona el sistema: la app lo sabe observando
  `AlarmManager.shared.alarmUpdates` (el estado pasa a terminado) y entonces emite `"alarm"` con
  `action = "stop"`. Sin cuenta atrás ni Live Activity propia en esta fase (evita la extensión
  de widget). `[app.plist]` debe traer `NSAlarmKitUsageDescription`; `ray bundle --ios` avisa si
  el programa importa `std/alarm` y falta. Con `IPHONEOS_DEPLOYMENT_TARGET = 15.0`, todo va bajo
  `if #available(iOS 26, *)`.
- **Android**: `RayAlarm.java` + `RayAlarmReceiver` + `RayAlarmService` (primer plano,
  `mediaPlayback`, `MediaPlayer` en bucle con `USAGE_ALARM`, se detiene a los `max_minutes`) +
  `RayAlarmActivity` (pantalla completa sobre el bloqueo: título, «Detener», «Posponer»). La
  programación con `setAlarmClock` (visible en la barra de estado) guarda la alarma en
  `SharedPreferences` (el mismo `ray_notify` de M442, otra clave) y el rearme tras reinicio reusa
  `RayNotifyReceiver`. Manifiesto: `USE_EXACT_ALARM` (en vez de pedir el ajuste), `USE_FULL_SCREEN_INTENT`,
  `FOREGROUND_SERVICE` + `FOREGROUND_SERVICE_MEDIA_PLAYBACK`, declarados solo cuando el programa
  importa `std/alarm` (la detección por uso que ya hace el bundle con `std/process`), para no
  cargar a las demás apps con permisos de alarma ante Play.
- **Headless**: traza `[ui] alarm …`, pendientes en memoria y `RAY_UI_ALARM_RESPONSE=stop|snooze`
  inyecta la respuesta — el contrato en un test de los tres motores, como `ui_notify_cli`.

**Fases propuestas.**

1. **M448a — Android + contrato.** `std/alarm`, headless, la shell Android completa (receiver,
   servicio, Activity de alarma, rearme), docs. Verificable entero en el AVD. En iOS, `status()`
   = `"unsupported"` y `schedule` → `Err` con el remedio.
2. **M448b — iOS 26 con AlarmKit.** La pieza Swift, el intent, `alarmUpdates`, el aviso del
   plist. Verificable en el simulador iOS 26.5. Requiere un Xcode con el SDK de iOS 26 en el
   runner de la release (comprobar `macos-15`).
3. **Mientras tanto (ya, en una PR de docs)**: el patrón de audio en segundo plano para mantener
   vivo el programa (`[ios] background_audio` + una salida de `std/audio` abierta), con sus
   límites escritos (no sobrevive a cerrar la app, gasta batería, y una sesión `playback` que
   solo reproduce silencio es un uso que la revisión de la App Store puede cuestionar).

**Fuera de la primera versión (apuntado, no descartado):** cuenta atrás y Live Activity propia
(extensión de widget), `Weekly` en `std/notify`, alarmas en macOS/Windows/Linux (no hay
equivalente de sistema; una ventana + `std/audio` del propio programa), `pause`/`resume`
de AlarmKit, varias alarmas simultáneas sonando en Android (el servicio atiende una).

## Rendimiento del nativo: lo que queda tras la interpolación y `index_of` (dic 2026) — sin hacer

PERFORMANCE §34 dejó `jsondeserialize` y `jsonserialize` por delante de Rust y Go. De los diez
programas del banco el nativo solo pierde ya en `fibrec` (1,96× Rust) y en `regex` contra un
Rust que parsea a mano. Pendiente, por orden:

- **Contador de profundidad** (`fibrec`): el rediseño de PERFORMANCE §27 (profundidad en un
  registro, guarda con `Drop` en las entradas), con los cuatro casos de divergencia como pruebas
  antes de escribir código. Techo medido: 26,7 → 17,3 ms. Es el único camino abierto: comprobar
  la dirección de pila en vez de contar (18,0 ms medidos, PERFORMANCE §34) quedó DESCARTADO el
  16 dic 2026 porque rompe la paridad con la VM — el corte tiene que ser en el mismo marco.
- **`clone` de `Rc`**: HECHO para un local string prestado a los helpers de cadenas
  (PERFORMANCE §35; `jsondeserialize` −3 %). Medido: fuera de ahí el patrón casi no existe. Lo
  que queda está concentrado en el comparador de `sort_by` — llega como `Rc<dyn Fn(T, T)>` con
  los elementos por valor, y `a.name < b.name` clona los dos `Rc<str>` para compararlos (−5 % a
  mano por referencia). Pediría comparar campos por referencia en el emisor y un comparador por
  referencia; sin hacer.
- **`last_index_of` con aguja de varios bytes** sigue por `str::rfind`: mismo arreglo que
  `index_of`, sin medir (el banco solo lo usa con un carácter).
- **La VM**: `index_of` y la interpolación tienen su propia implementación en `builtins`; no se
  ha medido si pagan el mismo buscador y el mismo formateador.
- **Un préstamo por struct fuera del `for`**: HECHO para `for p in xs` con cuerpo que solo toca
  campos de `p` (PERFORMANCE §37, `structs` −29 %). Falta el cuerpo de una función que recibe un
  struct y solo toca sus campos, y los `while` con índice. Sin medir.
- **Canal entre workers**: 125 ms contra 23 en el mismo worker y 26–30 de Go (un millón de
  envíos por un canal acotado de 64, PERFORMANCE §36). Es el arco propio que §26 dejó abierto
  (otra cola, entrega por lotes); sigue sin camino barato.
- **`spawn` + `join` en ráfagas con UN worker**: 257 ms contra 27 con `RAYLANG_STACK_CACHE=1024`
  (más fibras vivas que pilas en caché → `mmap`/`munmap` por tanda). Subir el default (256)
  retiene más memoria tras una ráfaga; sin decidir.
- **Profundidad de recursión, nativo contra VM** (medido el 16 dic 2026, decisión del usuario:
  NO perseguir la paridad exacta): el nativo corta en el mismo marco que la VM en recursión
  directa, métodos, `dyn`, clausuras y `for`, pero no cuando la recursión pasa por una función
  no recursiva intermedia (un marco de diferencia) ni por funciones del prelude que en el nativo
  son Rust directo — `map`, `Option.map`, `sort_by`: la VM corta a 340 niveles y el nativo a
  511; `filter`: 340 contra 1022; `fold`: 511 contra 1022. El nativo nunca corta antes.
- **Memoria base**: 3,4 MB frente a 1,6 de Rust (workers y mimalloc, IDEAS §118), sin tocar.

## Núcleo caliente de la VM: lo que queda tras el primer arco (dic 2026) — sin hacer

El primer arco (PERFORMANCE §32) dejó un bucle rápido aparte para ~35 instrucciones (locales,
aritmética, guardas, llamadas, lecturas del heap, construcción de structs y variantes) y bajó
el cómputo entre un 7 % y un 50 %. Dentro del núcleo el límite pasó a ser la latencia de la
pila de operandos, no la cantidad de código. Caminos siguientes, por orden:

- **Tres direcciones más allá de la aritmética pura**: HECHO para árboles de `+ - * / %` sobre
  locales y literales (PERFORMANCE §33, `loopsum` −28 %). Lo que hoy corta el árbol, medido el
  16 dic 2026 con un bucle de 10 M de vueltas, forma natural frente a la misma escrita a mano
  con temporales (la cota inferior de lo que daría el compilador); el bucle de solo locales
  tarda 129 ms:

  | Forma | Natural | A mano | Cambio |
  |---|---|---|---|
  | índice: `s = (s + a[k] * b[k]) % m` | 381 ms | 255 ms | −33 % |
  | campo: `s = (s + p.x * p.y) % m` | 334 ms | 225 ms | −33 % |
  | guarda: `if (i * x < s + y)` | 188 ms | 178 ms | −5 % |
  | llamada: `s = (s + id(i) + id(x)) % m` | 440 ms | 435 ms | −1 % |

  Orden: índice y campo primero; la guarda apenas rinde y los operandos de una llamada no son
  el coste (lo es la llamada). En el caso del campo, parte de la diferencia es que
  `GetLocalLocal` + `GetField` no está en el conjunto caliente: `GetField` sobre la cima de la
  pila sale del núcleo en cada vuelta.
- **Opcodes tipados desde el checker** (`AddInt`, `LessInt`): quitan las pruebas de etiqueta.
  Exige la tabla de tipos checker → compilador que §29 dejó sin construir. Sin medir.
- **Bytecode compacto**: `OpCode` ocupa 56 bytes (no 24–32, como decían las notas viejas). No
  afecta a bucles pequeños; medir en programas con mucho código.
- **`CallValue` de una función sin captura** y las instrucciones de cadenas más frecuentes
  dentro del núcleo. Sin medir.
- **Despacho por llamadas de cola** (`become`): sin comprobar si está en el Rust estable.

Descartado con medición: accesos sin comprobación de límites (`unsafe`) dentro del núcleo, que
bajan un 17 % las instrucciones y nada el tiempo.

Clasificación de impacto: todo interno a la VM y al compilador de bytecode, sin cambio de
lenguaje ni de superficie.

## Live Activity en iOS: la sesión en curso en la Dynamic Island y la pantalla de bloqueo, de rayround #609 (dic 2026) — arco candidato, sin hacer

rayround (cronómetro de rounds, iPhone 17 Pro, 1.27.135) publica la fase, el round y el tiempo
con `std/media`. Con `audio_session = "playback_mix"` y otra app sonando, la pantalla de bloqueo
enseña los controles de esa otra app (rayround #610, documentado): quien entrena con música no
ve ni el round ni el tiempo sin desbloquear. `std/notify` da avisos sueltos y `std/alarm` avisa
al final de un plazo; ninguno enseña una sesión que avanza. Ya estaba apuntado como «fuera de la
primera versión» en §122.

**Lo que pide la app:** un `std/activity` con plantilla fija, para no escribir SwiftUI:

- `start(a: Activity) -> Result<string, string>`, `update(id, a)`, `end(id)` y `status()`
  (`"unsupported"` donde no exista, como `std/alarm`).
- `Activity { title, subtitle, symbol, tint, starts_at, ends_at, paused, remaining_ms, progress }`.
  Con `starts_at`/`ends_at` el sistema mueve la cuenta atrás solo; el programa actualiza al
  cambiar de fase, en pausa o al saltar.
- Opcional: botones (pausar, saltar; iOS 17+) que lleguen como eventos de `std/ui`, como los de
  `"media"`.
- Android: notificación continua con cronómetro (y las Live Updates de Android 16). Escritorio:
  `"unsupported"`.

**Por qué es un arco propio:** ActivityKit exige un target de **extensión** (WidgetKit +
SwiftUI) en el proyecto de Xcode. `ray bundle --ios` genera hoy un solo target; `std/alarm`
inyecta Swift dentro de la app (`RayAlarm.swift`), no una extensión. Hace falta generar el
segundo target con su identificador, su firma y su perfil, `NSSupportsLiveActivities` solo si
el programa importa el módulo, y decidir cómo comparten estado la app y la extensión. También
le serviría a rayfocus (pomodoro y temporizadores).

**Impacto: aditivo** en la superficie (módulo nuevo); grande en `ray bundle --ios`.

**Estudio de coste (22 dic 2026), sobre el código de `src/bundle_ios.rs` — sin prototipo.**

Lo que resulta más barato de lo que decía la nota de arriba:

- *No hace falta estado compartido.* El contenido viaja por ActivityKit (`Activity.request` /
  `update` con un `ContentState` codificable): con plantilla fija no hay App Group ni
  entitlement. Para actividades locales basta `NSSupportsLiveActivities` en el Info.plist.
- *El sistema mueve la cuenta atrás.* `Text(timerInterval:)` y `ProgressView(timerInterval:)`
  avanzan solos; el programa actualiza solo al cambiar de fase, pausar o saltar.
- *Swift ya está en el shell.* `RayAlarm.swift` (419 líneas) ya importa ActivityKit, usa
  `LiveActivityIntent` para sus botones y habla con el runtime por el canal de peticiones
  (`ray_ui_set_request_handler`). El lado de la app es el mismo patrón.
- *API pública*: sin riesgo de revisión en la tienda.

Lo que cuesta de verdad:

| Pieza | Tamaño estimado | Riesgo |
|---|---|---|
| `std/activity` + runtime (`shell_request`, `"unsupported"` en escritorio, backend de prueba) + pruebas | ~400 líneas, como `alarm.rs` + `std/alarm.ray` (635) | bajo |
| Lado app en Swift (`start`/`update`/`end`, reconexión tras relanzar, atributos compartidos) | ~250 líneas | bajo |
| Extensión: `WidgetBundle` + `ActivityConfiguration` con la plantilla (pantalla de bloqueo y las cuatro presentaciones de la Dynamic Island), su Info.plist y su xcconfig | ~250 líneas de SwiftUI | medio: el diseño de la plantilla se juzga a ojo, en dispositivo |
| **Segundo target en `pbxproj`** (hoy una cadena a mano con ids fijos y UN target): `PBXNativeTarget` de tipo app-extension, sus fases, `PBXTargetDependency` + `PBXContainerItemProxy`, la fase «Embed Foundation Extensions» en la app, cuatro configuraciones más; todo condicional al import | ~200 líneas + pruebas de generación | **alto**: solo `xcodebuild` dice si está bien, y el CI no compila el shell de iOS |
| Firma: id `<app>.activity`, mismo equipo; con firma automática Xcode crea el perfil; quien firme con perfiles manuales necesita un segundo perfil | poco código, documentación | medio |
| Botones (pausar, saltar; iOS 17+) como eventos de `std/ui` | ~100 líneas, patrón de AlarmKit | bajo; separable |
| Android: notificación continua con cronómetro (`setUsesChronometer` + cuenta atrás; Live Updates en Android 16) | ~200 líneas en el shell | bajo; separable |
| Documentación (REFERENCE, MANUAL, handbook, llms) | — | — |

Referencia de tamaño: el arco de `std/alarm` fueron dos PRs y ~2200 líneas (#630, #632). Este
es parecido más el segundo target: **tres PRs** — (1) módulo + iOS con plantilla, comprobado en
el simulador; (2) botones; (3) Android.

Límites que hay que documentar, no resolver: iOS 16.2+ para la extensión (el shell sigue en
15.0 y contesta `"unsupported"` por debajo); Dynamic Island solo en iPhone 14 Pro o posterior
(el resto ve la pantalla de bloqueo); una actividad dura 8 h como mucho; actualizar con la app
suspendida exige push (APNs), fuera de alcance — rayround sigue viva por `background_audio`,
rayfocus no, y ahí la cuenta atrás avanza sola pero el cambio de fase no llega hasta que la app
vuelve.

La decisión de diseño que condiciona todo es la **plantilla fija**: cubre temporizadores
(rayround, rayfocus) con título, subtítulo, símbolo, color, cuenta atrás y progreso. Cada app
nueva pedirá otra disposición; conviene fijar de entrada que no habrá SwiftUI del usuario y
que la plantilla crece por campos opcionales.

Primer paso recomendado si se hace: un prototipo SOLO del segundo target (proyecto generado
a mano que compile y muestre una actividad en el simulador), porque es la única pieza cuyo
coste no se puede leer del código.

## 123. Dos huecos del binario nativo vistos en el arco de rendimiento (nov 2026) — PENDIENTE

Aparecieron al escribir el banco de sondeo (`PERFORMANCE.md` §26). Ya estaban en 1.27.94; no son
regresiones. Se anotan para decidir con calma, no se han tocado.

1. **Bound `T: Eq` instanciado con un arreglo.** `fn same<T: Eq>(a: T, b: T) -> bool { a == b }`
   llamado con `[int]` compila y corre en la VM; `ray build --native` lo rechaza con mensaje de
   raylang («builtin/function '[]#eq' is not supported in the native backend»). El diccionario
   `[]#eq` del prelude no se emite (`is_prelude_impl` lo salta para contenedores). **Impacto**:
   bajo — hay diagnóstico claro y rodeo (`a == b` directo sobre el arreglo sí compila). **Coste**:
   medio — emitir los impls de `Eq`/`Show`/`Ord` del prelude para `[T]`/`Map` como funciones
   genéricas. Clasificación: superficie del nativo, no bloquea nada.
2. ✅ HECHO (DESIGN §523): la posición va siempre, también en `--release`; medido, no cuesta.
   **El error de índice fuera de rango no lleva posición en nativo.** La VM dice `runtime error at
   39:22: index 10 out of range (length 10)` con la línea de fuente; el nativo, `runtime error:
   index 10 out of range (length 10)`. `panic`/`assert` sí la llevan (`__ray_rt_err_at`).
   **Impacto**: de diagnóstico, en producción (que es donde corre el nativo). **Coste**: pasar la
   posición a `__ray_idx` es una constante más por acceso en el camino FRÍO (el `#[cold]` del
   error), pero engorda el código de cada indexado; hay que medirlo contra `grid`/`matrixmul`
   antes de decidir. Alternativa barata: posición solo en builds sin `--release`. **Decisión del
   usuario pendiente** (rendimiento contra diagnóstico).

## 124. Claves de `Map`: lo que quedó fuera de M460/M461 (nov 2026) — PENDIENTE

M460 (bound `MapKey`) y M461 (tipos con `@derive(Eq, Hash)` como clave, DESIGN §437–§438)
cerraron #356. Lo que NO entró, por acotar el arco a lo que raysolve necesitaba:

1. **Tuplas como clave** — ✅ M462 (DESIGN §440).
2. **`Option<K>` como clave o campo** — ✅ M462: manda el orden convencional, `None < Some`.
   `Result` sigue fuera (no hay `Hash` para él ni un orden obvio entre `Ok` y `Err`).
3. **Tipos genéricos como clave** (`Pair<int, string>`): hoy `@derive` no admite genéricos.
4. **Enteros sin signo** (`u8`/`u32`/`u64`) como clave: `MapKey` del runtime no tiene variante.
5. **Nativo: literal de un ENUM genérico con parámetro `MapKey`**. Los structs y las llamadas
   llevan ya sus argumentos de tipo explícitos; un `enum E<K: MapKey> { V(Map<K, int>) }` no.
6. **La decisión pendiente de `contains`/`position`** (DESIGN §436) queda alineada con esta:
   las colecciones comparan por estructura. Falta llevar el nativo genérico a lo mismo.

Ninguno bloquea código existente: todos son rechazos del checker con mensaje, salvo el 5 (error
de `rustc` en el build nativo).

## 125. Entrada de audio y MIDI (ray-daw #422, #423) — fases 1 y 2 ✅ EJECUTADAS como M463 y M464 (DESIGN §441–§442); el resto de plataformas, pendiente

Decisiones del usuario (15 nov 2026): **macOS + iOS primero** para la entrada de audio, y
**`std/midi` en el núcleo** (CoreMIDI a mano en `ray-runtime`, como el audio: cero crates), también
macOS + iOS primero. La API se define para todas las plataformas; donde no hay backend,
`open_input` da `Err`.

Fases:

1. **Entrada de audio en macOS/iOS** — M463, hecha. `audio.open_input` / `read` / `recorded_ms`.
2. **`std/midi` en macOS/iOS** — M464, hecha (DESIGN §442). CoreMIDI: listar puertos, entradas y
   salidas reales y virtuales, y el aviso de conexión o desconexión. Probado con puertos
   virtuales; falta un dispositivo físico.
3. **Entrada de audio en Linux (ALSA), Android (AAudio) y Windows (WASAPI)** — M465, hecha
   (DESIGN §444). Android declara el permiso con `[android] record_audio = true`.
4. **MIDI en Linux (ALSA seq) y Windows (WinMM)** — M466, hecha (DESIGN §445). **Android** —
   M467, hecha (DESIGN §446) sobre `android.media.midi` en el shell, no AMidi; sin probar con
   un dispositivo.
5. **Elegir dispositivo** (#424) — M468, hecha (DESIGN §447): `audio.devices()`,
   `open_device` y `open_input_device` en macOS, Linux, Windows y Android. **Latencia baja** —
   M469, hecha en macOS (DESIGN §448): AudioUnit HAL para hints por debajo de 20 ms, salida y
   entrada. Queda la latencia baja del resto: ALSA con periodos pequeños, WASAPI por eventos
   (`IAudioClient3`), y RemoteIO en iOS.

**Impacto**: todo aditivo. **Riesgo**: los backends de las fases 3 y 4 no se pueden grabar ni
tocar de verdad en este equipo; se escribirían contra la fuente de pruebas.

## 126. Sueltas de archivos en Linux y Windows (ray-sublime #436) — ✅ EJECUTADO (DESIGN §453)

`ui.accept_drops` y el evento `drop` existen en macOS (DESIGN §450). Falta:

- **Linux**: WebKitGTK gestiona su propio arrastre; hay que conectar `drag-data-received` en el
  webview con `text/uri-list` antes del manejador por defecto y cortar la propagación.
- **Windows**: WebView2 recibe las sueltas en sus ventanas hijas; hace falta
  `AllowExternalDrop = false` en el controlador y un `IDropTarget` propio en la ventana
  (`RegisterDragDrop`), leyendo `CF_HDROP`.

**Impacto**: aditivo; hoy `accept_drops` devuelve `Err` allí. **Riesgo**: bajo; se prueba en las
VMs con una suelta real, que no se puede automatizar.

## 127. Un segundo botón propio en la alarma (pepa #435) — ✅ EJECUTADO (DESIGN §452)

Desde iOS 26.1 AlarmKit ignora `stopButton`: el sistema pone «Detener» y `stop_label` no se ve.
Para una app de medicación «Detener» no puede significar «ya la tomé». El hueco que queda es el
segundo botón, que hoy solo puede ser posponer.

**Propuesta**: dos campos en `alarm.Alarm`, `action` y `action_label`: con `action` puesto, el
segundo botón muestra `action_label` y la respuesta llega como `Response.action == action`. En
iOS ocupa el sitio de posponer (AlarmKit solo tiene un botón secundario); en Android la pantalla
de la alarma es nuestra y puede mostrar los tres.

**Impacto**: aditivo para quien construye la alarma con `alarm.message` (los campos nuevos rompen
un literal `Alarm { … }` escrito a mano). **Riesgo**: hay que probarlo en un iPhone con iOS 26 y
en Android con la app cerrada.

## 128. Lo que queda de los traits genéricos (raysolve #357)

Los bounds `S: Source<V>` están hechos (DESIGN §466). Tres cosas quedaron fuera a propósito:

- **`dyn Source<V>`**. Un trait object se baja a un struct sintetizado sin parámetros; haría
  falta uno por instancia (`__dyn_Source<int>`) o un struct genérico, y sustituir el parámetro
  del trait en las firmas de la vtable. **Impacto**: aditivo. Sin demanda todavía.
- **Bound nativo sobre un trait con métodos genéricos** (`I: Iterator<int>`). El paso de
  diccionarios no puede llevar una función polimórfica en Rust. Las salidas son generar un trait
  de Rust por trait de raylang (cambia cómo se bajan TODOS los bounds en nativo) o pasar al
  diccionario solo los métodos sin parámetros propios y rechazar el uso de los otros dentro del
  cuerpo. La segunda es barata y cubriría `it.next()`. **Impacto**: solo nativo; hoy es un error
  de build claro.
- **Varios impls del mismo trait genérico para un tipo** (`impl Source<int>` e
  `impl Source<string>` para `Both`). Exige manglar con el argumento y elegir impl por él en
  cada llamada. **Impacto**: rompe la regla «el tipo determina los argumentos», sobre la que se
  apoya la inferencia de §466. No hacerlo sin un caso real.

## 129. La forma por defecto de un struct con un campo tupla difiere entre la VM y nativo — INTENTADO y RETIRADO (DESIGN §524, §528); el arreglo de verdad es marcar la tupla en el runtime

**Dic 2026.** Se probó a sintetizar en el checker una función por tipo (no el `@derive(Show)`
de abajo, que rechaza campos tupla y genéricos). Dos tandas de revisión seguidas le encontraron
fallos graves (cuelgue del checker con recursión polimórfica, ICE en cadenas `a.to_string().f()`,
desbordamiento de pila al mostrar un valor recursivo de más de 1024 niveles, que antes se
imprimía) y dejaba fuera los genéricos, los tipos con `Map` o función y las constantes. Se
retiró; el trabajo está en la rama `exp/default-show-tuples`. La divergencia es más ancha que
este título: también payloads de enum, `Option<(int, int)>` en un campo, genéricos y `[H]`.
**El camino que queda**: que el valor del runtime de la VM (y del intérprete) distinga una
tupla de un arreglo, y el formateador por defecto imprima `(a, b)`. Toca los arreglos
especializados (`IntArray`, `FloatArray`) y cada operación que los trata; arco propio.

Visto en la revisión de 1.27.109. `struct H { t: (int, string) }` sin `Show`: `print(h)` (y desde
1.27.109 `to_string(h)` y `"${h}"`) da `H { t: [1, z] }` en la VM y el intérprete, y
`H { t: (1, z) }` en nativo. En el runtime de la VM una tupla es un arreglo (erasure), y el
formateador por defecto no tiene el tipo. `print` de una tupla suelta ya se arregló con el
diccionario `Show` sintetizado (M316); falta lo mismo para un struct o un enum SIN `Show` cuyos
campos contienen tuplas.

**Propuesta**: que el checker sintetice el `show` por defecto (el que genera `@derive(Show)`)
para un struct o un enum sin `Show` cuando alguno de sus campos, transitivamente, contiene una
tupla, y lo use en `print`/`to_string`/interpolación. **Impacto**: aditivo; cambia la salida de
la VM solo en ese caso. Mientras tanto, `@derive(Show)` da la misma forma en los tres motores.

## 130. `net`: validación completa del handshake de WebSocket y cabeceras repetidas

Visto en las revisiones previas a publicar `net` 0.17.2 (DESIGN §472). `websocket.accept` acepta
con 101 una petición sin `Connection: Upgrade` o con una `Sec-WebSocket-Version` distinta de 13,
y `webserver` guarda solo la última línea de una cabecera repetida (también el parser de
respuestas de `net/http`). Las tres cosas van juntas:

- Tratar las líneas repetidas como manda RFC 9110 §5.3 en los dos parsers, que distingue dos
  clases de cabecera. Las de **lista** (`Accept`, `Connection`, `Upgrade`, `Cache-Control`,
  `Via`, `X-Forwarded-For`…) pueden repetirse y se unen con comas. Las de **valor único**
  (`Host`, `Content-Length`, `Authorization`, `Content-Type`…) no pueden: repetidas, el mensaje
  está mal formado — dos `Host`, o dos `Content-Length` distintos, 400; en las demás, decidir
  entre 400 y quedarse con una, pero nunca unirlas. `Set-Cookie` (respuesta) es la excepción que
  se repite y no se puede unir (ya está en `Response.raw_headers`); `Cookie` en HTTP/1.1 va en
  una sola línea, y si llega partida (HTTP/2 lo permite) se une con `; `. Hace falta por tanto
  la tabla de cabeceras de lista. **Impacto**: cambia lo que ve quien lee una cabecera de lista
  repetida, y una petición con una de valor único repetida pasa a rechazarse; hay que revisar
  cada consumidor del monorepo, y es visible para los de fuera.
- `accept` valida el handshake entero (RFC 6455 §4.2.1) y devuelve un error tipado que diga si
  ya contestó (400, o 426 con `Upgrade: websocket` y `Sec-WebSocket-Version: 13`) o no escribió
  nada. **Impacto**: cambia el contrato de `accept`; versión menor.

Sin demanda de ninguna app todavía.

## 131. Callbacks C→raylang en la FFI (ray-daw #425) — ✅ EJECUTADO hasta el límite acordado (DESIGN §474); el resto, DIFERIDO

**Qué se pide.** Que una función de raylang pueda pasarse a C como puntero a función. Hoy
REFERENCE §13 lo deja fuera de contrato. Es la carencia grande de la FFI (§14 la anotó para
una «FFI v2 con libffi») y el gatillo ya llegó: ray-daw quiere alojar plugins AU/VST3 y usar
CoreMIDI.

**Estado de los tres motores (medido en el código, nov 2026).**

| Motor | Qué hay | Qué cuesta un callback |
|---|---|---|
| Nativo | cada `extern` es un wrapper Rust sobre `extern "C"` | poco: emitir un `extern "C" fn` por función usada como callback |
| Intérprete | tree-walking, reentrante por naturaleza | poco: evaluar el cuerpo desde el trampolín |
| VM | `ffi::call` transmuta el símbolo a un molde del catálogo; `run_loop` es un único bucle por fibra, sin reentrada desde Rust | **el coste real**: entrar al bucle desde un marco de C, con el heap de la fibra prestado a la llamada exterior |

**Dos clases de callback, con costes muy distintos.**

1. **Síncrono, mismo hilo**: C llama al callback DURANTE la llamada `extern` que lo recibió, o
   durante otra llamada posterior hecha desde raylang en el mismo hilo (`qsort`, `sqlite3_exec`,
   enumeradores, un bucle de eventos que raylang arranca, el callback de entrada de
   `AudioUnitRender`). El estado del programa está a mano: es una llamada anidada.
2. **Desde un hilo ajeno**: C guarda el puntero y lo llama cuando quiere desde un hilo suyo (el
   hilo de render de CoreAudio, el bloque de lectura de CoreMIDI, un manejador de señal). Ahí no
   hay fibra ni heap: habría que ejecutar el cuerpo en un heap aislado como un actor, sin poder
   aparcar, y en el caso del audio dentro de un hilo de tiempo real donde un GC no cabe.

**Propuesta: hacer la clase 1 y rechazar la clase 2 con un error claro.**

- **Superficie.** Un parámetro de una `extern fn` puede tener tipo función:
  `fn qsort(base: bytes, n: u64, size: u64, cmp: fn(ptr, ptr) -> int);`. Los tipos del callback
  son los marshalables que ya existen (`int`, `u64`, `float`, `bool`, `ptr`; retorno también
  unit). El argumento es cualquier valor función, también un closure. El puntero vale mientras
  dura la llamada. Para el que C guarda (registro + bucle de eventos), un valor explícito:
  `let cb = ffi.callback(f); … cb.ptr() … close(cb);`.
- **Mecanismo, sin libffi.** Una reserva fija de trampolines `extern "C"` (64, por macro), cada
  uno con su índice a una tabla donde vive el valor función. En SysV x86_64 y AAPCS64 los
  registros enteros y los de coma flotante son bancos independientes, así que UN trampolín que
  declara 6 enteros + 4 flotantes lee cualquier combinación; el retorno pide dos variantes
  (entero, flotante). Es el mismo espíritu que el catálogo de moldes de `ffi::call`. En Windows
  x64 los argumentos comparten posición entre bancos: ahí, solo argumentos enteros/puntero en la
  primera versión. El nativo usa la misma reserva (vive en `ray-runtime`), no un `extern "C"` por
  función, para que closures y límites sean idénticos en los dos motores.
- **Reentrada.** Dentro de un callback no se puede aparcar la fibra (canales, E/S de red, `sleep`,
  `join`): hay marcos de C en la pila. Error de ejecución con ese texto, igual en los tres
  motores. Un panic dentro del callback no cruza C: se guarda, el trampolín devuelve cero y la
  llamada `extern` exterior lo relanza al volver.
- **Hilo ajeno.** El trampolín comprueba que corre en el hilo que creó el callback; si no, escribe
  el motivo en stderr y aborta (no hay a quién devolver un error y seguir sería corromper el heap).

**Lo que esto NO da a ray-daw.** Con la clase 1 se alcanza `AudioUnitRender` con su callback de
entrada, pero alojar un plugin pide además: structs por puntero armados a mano en `bytes`,
vtables COM para VST3 (C++), el bloque de CoreMIDI (clase 2, y es un bloque de Objective-C, no un
puntero a función) y la ventana del editor. La otra salida del hallazgo, que el runtime aloje los
plugins y exponga `plugin.load(path)` / `process(h, in) -> bytes` / parámetros / editor, es un
subsistema como `std/audio`, no FFI, y se clasifica aparte si se quiere.

**Impacto.** ALTO en la VM (reentrada del bucle, raíces del GC para los argumentos `bytes` de la
llamada exterior mientras corre el callback); MEDIO en checker/SPEC (tipo función en firmas
`extern`, superficie nueva y estable desde que se publique); BAJO en nativo e intérprete. Aditivo:
ningún programa actual cambia. No cierra el camino a libffi ni a la clase 2 (el valor
`ffi.callback` podría crecer una variante «de hilo ajeno» con heap propio). `unsafe` nuevo →
SECURITY.md.

**Fases.** (1) SPEC + checker + intérprete + nativo con callbacks de alcance de llamada;
(2) VM; (3) `ffi.callback` retenido; (4) docs y ejemplo (`qsort`, `sqlite3_exec`).

**Decidido (usuario, 21 nov 2026):** el objetivo es la FFI general; la clase 2 queda fuera, con
aborto claro; reserva fija de trampolines, sin libffi. Hechas las fases 1 y 2 (los tres motores y el
nativo, callbacks de alcance de llamada) y la 4 (docs). 
**El límite de la FFI (usuario, 21 nov 2026).** La FFI se queda aquí: llamadas a símbolos con
nombre y callbacks que valen mientras dura la llamada. No se amplía hasta una nueva evaluación, y
esa evaluación pide lo de siempre: una librería C real que lo necesite, con su caso de uso guiando
el diseño. Lo que queda fuera, y por qué pesa:

| Ampliación | Para qué serviría | Riesgo que añade |
|---|---|---|
| Callback retenido, `ffi.callback(f)` (la fase 3) | «registrar y luego arrancar el bucle de eventos»; el callback de entrada de un Audio Unit de efecto | el programa decide cuándo se libera un puntero que C conserva: un error ahí es corrupción de memoria, no un error de ejecución. En el nativo con fibras, además, la fibra no puede cambiar de hilo entre el registro y la llamada |
| Callback desde un hilo ajeno (la clase 2) | render de CoreAudio, CoreMIDI, señales | ejecutar raylang sin fibra ni heap; GC en un hilo de tiempo real |
| Llamar a una función por su dirección (`ptr`) | objetos estilo COM: la tabla de métodos de un VST3 | cualquier entero pasa a ser código ejecutable; hoy un `ptr` solo se transporta |
| Memoria nativa con dirección estable y escritura de punteros en ella | montar tablas de punteros y structs con punteros anidados | aritmética de punteros con escritura: el resto de `unsafe` de C |
| El handle nativo de una ventana de `std/ui` | incrustar la vista del editor de un plugin | acopla la superficie estable a cada toolkit |
| Structs por valor, variádicas | APIs C que las usan | cada ABI las pasa distinto; piden libffi o un catálogo por plataforma |

**La respuesta a ray-daw #425.** Alojar plugins VST3/AU no pasa por ampliar la FFI sino por una
**librería puente** en C/C++ dentro de la app: aloja el plugin con el SDK oficial y expone una API
plana (`load(path)`, `process(in, out, frames)`, parámetros, abrir el editor) que ray-daw llama con
`extern` normales, sin callbacks. El audio encaja porque es el host quien llama a `process()`.
Escribir el host en raylang habría pedido las cuatro primeras filas de la tabla y la ventana del
editor, sobre punteros crudos. Si varias apps acabaran necesitando lo mismo, lo que se evaluaría es
un subsistema del runtime (`std/plugin`), no más FFI.

## 132. Cápsulas: tipos opacos y fachadas que muestran lo que no exportan (rayhotel #486, #487) — ✅ EJECUTADO (DESIGN §481)

Clasificación: **cambio de lenguaje, aditivo**. Decidido el 24 nov 2026: la segunda opción de
#486 (`pub from x import opaque T;`) y la propuesta de #487.

**#486 — tipos opacos.** Un struct que una cápsula exporta se construye y se modifica desde
fuera (`guests.Guest { id: -1, … }`, `b.nightly_cents = 0`): la cápsula no puede sostener un
invariante de sus valores. Hoy el rodeo es devolver un `dyn Trait`, que no lleva `==` ni
`ToJson` ni cruza a otra fibra en nativo. Opciones:

| Opción | Qué da | Coste |
|---|---|---|
| `pub opaque struct T` | Fuera del módulo: se nombra y se pasa; no se construye, no se desestructura, no se accede a campos | Una palabra contextual; el checker ya sabe en qué módulo está cada sitio (bandas) |
| `pub from x import opaque T;` | Lo mismo, decidido por la fachada y no por el tipo | El tipo es transparente dentro de la cápsula y opaco fuera: encaja con que `pub` ya significa «dentro de la cápsula» |
| Visibilidad por campo (`pub x: int`) | Granular | Cambia el significado de todos los structs existentes, o exige una edición |

Recomendación: la segunda. Es la fachada quien define el contrato (DESIGN §477), no rompe nada y
no toca los structs de fuera de las cápsulas.

**#487 — fachadas que muestran tipos que no exportan.** `pub fn raw() -> core.Account` sin
exportar `Account` compila; el llamante recibe un valor cuyo tipo no puede nombrar. Y
`pub type Invoice = model.Invoice;` sirve en firmas pero no construye ni casa patrones, sin que
el error sugiera `pub from`. Propuesta: (1) aviso del checker «`pub fn raw` shows
`core.Account`, which the capsule does not export»; (2) el error de construir o casar por un
alias de fachada dice «re-export it with `pub from …`».

## 133. `db/sqlite`: que esperar un candado no retenga el hilo (rayhotel #491) — ✅ EJECUTADO (DESIGN §483)

Clasificación: **runtime + paquete `db`, sin cambio de lenguaje**. El fallo sigue: con varios
escritores a la vez, el que espera el candado lo hace dentro de SQLite con el registro de handles
tomado, y el que lo tiene —si es otra fibra del proceso— no puede soltarlo (20 escrituras
simultáneas, más de 20 s).

Se intentó en el arco de 1.27.113 y se retiró tras cinco tandas de revisión; DESIGN §478 tiene las
cinco variantes, por qué falló cada una y los hechos que salieron por el camino. Los tests de
aquel intento (20 escritores, script a mitad, interbloqueo no esperado) están en la historia de
git: `tests/sqlite_busy_cli.rs` en el commit 1223c71e.

**Lo que pide el diseño, antes de escribir código:** un candado POR CONEXIÓN que una fibra pueda
esperar aparcada (hoy el único es el del registro entero, y es de hilo), para que una llamada que
aparca a mitad siga siendo atómica respecto a su conexión. Alternativa menor: arreglar solo la
llamada de una sentencia y documentar que un script espera como siempre.

**Mientras tanto, en una app:** `PRAGMA busy_timeout = 0` y reintentar en la app con
`time.sleep` entre intentos, que sí aparca la fibra.

## 134. VM: que el worker ocioso bloquee en el poller, no a intervalos — APLAZADO (25 nov 2026)

Clasificación: **runtime de la VM, sin cambio de lenguaje**. Desde 1.27.113 (DESIGN §482) un
worker sin trabajo gira 5 ms y luego duerme con un plazo de 1 ms, para atender temporizadores y
E/S de fibras aparcadas. Cuesta dos cosas: ~12 % de un núcleo en reposo (era 43 %; con plazo de
2 ms, 6 %, pero los temporizadores llegan hasta 2 ms tarde), y unos milisegundos en los bancos
de paso de mensajes (ping-pong 109 → 114 ms, `actor_ask` 174 → 180; PERFORMANCE §30), porque
despertar a un worker dormido es una llamada al sistema.

**Lo que resolvería las dos:** que el worker ocioso bloquee en el poller del SO (kqueue/epoll)
hasta el plazo más próximo —temporizador o E/S—, con un descriptor para despertarlo cuando entra
trabajo. Es lo que ya hace el scheduler del binario nativo (`ray_runtime::fibers`). Toca el
bucle `poll_next` y la cola de listos; Windows necesita su camino. Arco propio, con los bancos
de PERFORMANCE §30 y la medida de CPU en reposo de §482 como vara.

## 135. Controles nativos sobre la WebView en móvil (ray-elements #519) — barra de pestañas de iOS y Android ✅ (DESIGN §495–§496); el resto, PENDIENTE

El hallazgo pide cinco componentes sobre un mecanismo común. El mecanismo y el primero están
hechos para iOS. Lo que queda, en el orden del hallazgo, con lo que cada uno compromete:

| Pieza | Qué falta | Impacto |
|---|---|---|
| **R8 en todos los shells de Android** | Hoy solo con `[android] material`. Sin Material ahorraría ~1 MB por app (1,36 MB medidos), pero hay que probarlo con std/notify, alarmas y MIDI | cambia el build de release de todas las apps |
| Iconos | Hechos: `sf:<nombre>`, `ray://app/<ruta>` y ruta de archivo, con `\|` entre formas. Los mismos para el menú nativo en móvil. Los nombres de Material Symbols no: exigirían empaquetar la fuente | — |
| Minimizar al hacer scroll (iOS 26) | `tabBarMinimizeBehavior`; el scroll de la página ya está enlazado a la barra | aditivo, una opción |
| Navegación dentro de las pestañas (iOS) | `ui.nav_bar` existe (DESIGN §500) como barra aparte. La composición nativa —un controlador de navegación dentro de cada pestaña— daría la búsqueda integrada en la barra inferior de iOS 26 y, en iPad, las pestañas dentro de la barra | reestructura el shell de iOS (las dos barras dejan de ser independientes) |
| **Hojas inferiores** | `UISheetPresentationController` con otra página dentro: es una SEGUNDA webview en móvil, donde hoy hay una sola (`window == 0`) | toca el modelo de ventanas del shell; diseñar antes |
| Búsqueda: sugerencias, ámbitos, envío | Hoy solo el campo y el evento con el texto | aditivo |
| Menú contextual: estilo destructivo y ancla en escritorio | `popup_menu_at` existe (DESIGN §497). Falta el rojo de «Eliminar» (un campo más en `MenuItem`) y que en escritorio se ancle al punto en vez de al puntero | aditivo; el campo obliga a quien construya `MenuItem` con un literal |
| Compartir archivos en Android | `ui.share` existe (DESIGN §499) con texto y enlaces; los archivos necesitan un `FileProvider` en el manifiesto del shell. La hoja de acciones NO se hace: la cubren `popup_menu_at` y `confirm` | toca el manifiesto de todos los shells de Android |

## 136. `ray run <dependencia>`: que un paquete traiga un comando (rayhotel #502) — NO SE HACE por ahora (30 nov 2026)

El hallazgo pedía ejecutar el punto de entrada de una dependencia en la versión del lock
(`ray run <dep>` o `ray x`, con un `[package] bin`), como `cargo run -p`, `npx` o `go run`.

**Decisión del usuario:** no. Un paquete con herramientas es una librería que expone una
función, y la app la invoca desde un archivo puente de tres líneas (documentado en MANUAL §11).
Razones: un solo caso real (modulith); el puente es código visible, versionado, que sigue el
lock y funciona con el MCP; no se añade un subcomando ni un campo de manifiesto; y no se abre
otra vía para ejecutar código ajeno (hoy una dependencia solo corre si tu código la llama). Lo
que es verificación encaja mejor como `@test`.

**Lo que cuesta:** el archivo puente hay que escribirlo antes del primer comando (los
generadores como `init` son el caso incómodo), y cada paquete con herramientas repite el patrón.

**Reabrir si** aparece un segundo paquete real que lo necesite (migraciones de `db`,
generadores de `rpc`). El diseño estudiado queda aquí: `ray x <dep>` y no `ray run <dep>` (un
directorio y una dependencia del mismo nombre serían ambiguos), solo lo declarado en `bin`, solo
dependencias de `[dependencies]` en la versión del lock, un comando por paquete.

## Vista web embebida en una ventana (`ui.embed_view`), de ray-surf #537 (dic 2026)

Un navegador sobre `std/ui` usa hoy una ventana hija sin borde por pestaña, colocada sobre la
ventana madre. Funciona, pero cada pestaña es una ventana para el sistema (foco, Mission
Control, accesibilidad) y hay que seguir a mano la geometría de la madre. Lo natural es una
vista web dentro de la ventana: `ui.embed_view(h, x, y, w, h, url)` con su propio handle,
`eval_js`, eventos de página (§506) y puente (§505).

**Hecha** en los tres sistemas de escritorio (DESIGN §510, ray-surf #550): quedó como
`ui.add_view`, con vistas que llevan o no una página. Sigue abierto: el `corner_radius` de una
vista fuera de macOS, vistas dentro de vistas y controles nativos como contenido.

**Impacto**: superficie nueva y grande (un segundo tipo de objeto con handle en `std/ui`), en
tres backends; no bloquea nada de lo que hay. Con ella, `corner_radius` y `set_visible`
seguirían valiendo para ventanas, y el mundo aislado del script de usuario (§506) tendría su
sitio. No empezarla sin un consumidor que la pida de nuevo.


## La cámara y la lectura de códigos en el teléfono, de ray-giftcard #557 (dic 2026)

Una app que canjea un código (giftcards, entradas, emparejar un dispositivo) tiene que leer un
QR con la cámara. Hoy solo queda el webview: `getUserMedia` funciona en el shell de iOS (sin la
pregunta repetida de WebKit desde DESIGN §519; el webview de macOS aún no contesta esa
petición; una página en un servidor remoto propio necesitaría orígenes declarados, y una
servida por el servidor local del programa, que el runtime diga qué sockets escucha) con
`NSCameraUsageDescription` en `[app.plist]`, y la app trae su propio decodificador y mueve los
cuadros al programa por el puente (230 KB en base64 por cuadro).

Tres piezas, de menor a mayor:

1. **La cámara en el shell de Android**: HECHA (DESIGN §520): `[android] camera = true`
   declara `CAMERA` y el shell la concede a la página propia en `onPermissionRequest`.
2. **`qr.decode(image)`**, la pareja de `qr.encode`: puro, sin sistema, vale en los tres
   escritorios y en el teléfono. Coste: un decodificador (localizar, corregir perspectiva,
   Reed-Solomon) propio o una dependencia.
3. **`ui.scan_code(h, kinds)`**: el lector del sistema (VisionKit `DataScannerViewController` o
   `AVCaptureMetadataOutput` en iOS; ML Kit o CameraX en Android), que devuelve el texto y el
   tipo. La mejor experiencia y la más cara: una pantalla nativa más en cada shell, y en
   Android una dependencia de Google Play Services si se usa ML Kit.

**Impacto**: 2 y 3 son
superficie nueva; no se excluyen. Decidir cuál con un segundo consumidor (ray-elements #558 pide
un `ray-qr-scanner` que podría apoyarse en cualquiera de las dos).

## Un canal solo para el `user_script` en una ventana con web ajena (`bridge = "script"`), de ray-surf #551 (dic 2026) — macOS ✅ por mundo aislado (DESIGN §525); Linux y Windows, PENDIENTE

Un navegador hecho con `std/ui` inyecta un `user_script` en páginas que no escribió y necesita
que ese script hable con el programa sin que la página pueda hacerse pasar por él. La primera
versión (DESIGN §515) firmaba los mensajes del script con una clave guardada en una función,
dentro del mundo JavaScript de la página. La revisión previa a la 1.27.125 le encontró una
fuga distinta en seis tandas seguidas (DESIGN §517) y se retiró: la opción es `Err`. El código
sigue en el árbol con sus pruebas unitarias; nada lo enciende fuera de ellas.

**Impacto: aditivo.** Hoy `bridge = "script"` es un `Err`; hacerlo funcionar no rompe nada.

El camino, por coste:

1. ✅ HECHO (DESIGN §525). **macOS: `WKContentWorld`.** El user script y su `WKScriptMessageHandler` se registran en un
   mundo propio (`addScriptMessageHandler:contentWorld:name:`, macOS 11+). La página no ve ni el
   script ni el canal: no hace falta clave. Las respuestas, con
   `evaluateJavaScript:inFrame:inContentWorld:`. Es el arreglo de raíz y el de menor riesgo.
2. **Linux: mundo de script de WebKitGTK** (`webkit_user_content_manager_register_script_message_handler_in_world`
   y `webkit_user_script_new_for_world`, 2.22+), el mismo modelo. Hay que cargarlo por `dlsym`
   y decidir qué pasa en un WebKitGTK más viejo (`Err`).
3. **Windows: WebView2 no tiene mundos aislados.** Queda la clave, con lo aprendido: todo el
   script estricto, sin tocar nada si su función de entrega ya está en el global, peticiones
   pendientes anotadas. Aceptar que ahí la garantía es más débil y decirlo, o dejarlo en `Err`
   en Windows hasta tener algo mejor (un iframe de origen propio como intermediario).
4. **El shell del teléfono**: `WKContentWorld` vale igual en iOS; Android pide otra cosa
   (`addWebMessageListener` con reglas de origen no distingue el script de la página).

Antes de publicarlo: una revisión de seguridad dedicada, con páginas hostiles ejecutadas en los
tres motores reales, no solo en node.

## Autenticar al dueño del dispositivo, lo que falta (`ui.authenticate`), de ray-giftcard #566 (dic 2026)

`ui.authenticate` y `ui.authentication_kind` están en macOS, iOS y Android (DESIGN §518).
**Impacto de lo hecho: aditivo.** Quedan dos piezas, las dos aditivas también:

1. **Windows Hello** (`Windows.Security.Credentials.UI.UserConsentVerifier`, WinRT): pide la
   huella, la cara o el PIN de Windows. Hay que activar una API de WinRT desde el crate
   `windows` y darle la ventana dueña (`IUserConsentVerifierInterop`). Hoy `authenticate` es
   `Err` en Windows.
2. INTENTADO y RETIRADO de la 1.27.130 (DESIGN §526, §529; rama `exp/keychain-protected`).
   Tres tandas de revisión con graves, casi todos del mismo origen: el secreto protegido
   compartía nombre (`service`, `account`) con el corriente, en dos almacenes en macOS y en uno
   en iOS, y `set`/`delete` tenían que saber del otro. **Para la próxima**: un espacio de
   nombres propio (que `set`/`get`/`delete` no toquen nunca lo protegido, y un
   `delete_protected` aparte), `kSecUseDataProtectionKeychain` resuelto en ejecución (es de
   macOS 10.15 y como import fuerte impide cargar el binario en 10.13/10.14), una escritura
   que no pierda lo anterior, y probarlo en un iPhone antes de publicar (el simulador no hace
   cumplir el control de acceso).
   **Un secreto que solo sale tras la biometría**: `keychain.set_protected(service, account,
   secret)`, con `kSecAccessControlUserPresence` en macOS e iOS y una clave del Keystore con
   `setUserAuthenticationRequired` en Android. Es la protección de datos de verdad: lo que
   `ui.authenticate` no da (SECURITY.md). Pide decidir qué devuelve `keychain.get` cuando el
   usuario cancela, y qué pasa al cambiar las huellas dadas de alta (el sistema invalida la
   clave).

Linux queda fuera: no hay un equivalente de escritorio para una app sin privilegios (polkit
autentica para acciones del sistema, no para una app).


## TLS en la VM: flecos vistos al revisar la escritura que conduce el handshake (dic 2026) — sin hacer

De las dos tandas de revisión de DESIGN §535; comprobados, ninguno nace de ese arco salvo el
primero, que es la VM igualándose al nativo:

- **El 408 de `net/webserver` tras un handshake que nunca empezó tarda otro plazo.** Un cliente
  que abre el TCP y calla: la lectura vence a los 10 s y el servidor contesta 408; esa
  escritura ahora espera el handshake otros 10 s (el nativo ya lo hacía). La fibra y su hueco
  de `max_conns` duran 20 s. Salida candidata: no contestar 408 a una conexión de la que no
  llegó ni un octeto (tampoco sirve de nada en HTTP plano).
- **Las LECTURAS que conducen el handshake renuevan el plazo en cada re-aparcado.** Lo que §535
  arregló para las escrituras (espera en la fibra, instante absoluto) sigue pendiente en
  `SocketRead`, `SocketReadBytes` y `TlsAlpn`: un peer que gotea un registro TLS octeto a
  octeto no dispara nunca el `read timeout`. En general, una lectura TLS mide inactividad del
  socket, no la espera de la llamada.
- **`is_nonblocking(h)` no vale para los handles de `tls_connect_h2`/`tls_connect_opts`**
  (`tls_set_nonblocking` no los apunta): con plazo de escritura, el primer `WouldBlock` de
  una subida grande sale como `write timeout` inmediato.
- **El giro de la escritura TLS ocurre con el registro de handles tomado** (`yield_now` en
  `tls_flush_writes`, y `tls_finish_handshake` hasta 10 s en ALPN y en el certificado del
  peer): mientras dura, ninguna otra fibra toca
  un handle. Pide sacar la sesión del registro mientras se espera.
- **Nativo SIN fibras: el plazo de escritura no corta una escritura TLS grande a un peer que
  dejó de leer.** Reproducido con la 1.27.131 publicada (8 MB con `set_write_timeout(h, 800)`
  tras el handshake: no vuelve). La VM, el intérprete y el nativo con fibras cortan a los
  800 ms (`tests/tls_deadline_cli.rs` lo prueba en esos tres). BUG, sin arreglar.
- **Una primera escritura TLS dentro de un callback de la FFI es un error fatal** (la espera
  del handshake no puede aparcar ahí; antes de §535 el texto quedaba en cola). Igual que una
  lectura que bloquea en un callback. Sin caso real.
- **Cuatro bucles de handshake** en `builtins.rs` con bordes distintos: uno compartido.

## TLS: `close` corta la sesión sin despedirse y puede tirar lo recién escrito (dic 2026) — sin decidir

Visto al arreglar la escritura TLS de la VM (DESIGN §535), en TODOS los motores. `close(h)` de
una sesión TLS suelta el socket sin más: no manda `close_notify`, no hace `shutdown` de
escritura y no lee lo que queda por llegar. Un cliente que escribe y cierra EN EL ACTO pierde
los datos una parte de las veces (medido contra un servidor de Python en local, ocho intentos:
el binario nativo entregó en cuatro). La causa es TCP: en TLS 1.3 el servidor manda sus
tickets de sesión tras el handshake; si llegan cuando el cliente ya cerró, el sistema del
cliente contesta con un RST, y el RST puede tirar en el servidor lo que aún no había leído.
Esperar antes de cerrar lo evita (es lo que hace la prueba), y leer la respuesta también.

Opciones: (a) que `net.shutdown_write(h)` valga para TLS (hoy «solo TCP»): `close_notify` más
el FIN, y el programa lee hasta el fin de conexión antes de cerrar — explícito, sin esperas
ocultas; (b) un cierre con gracia automático: `close` manda `close_notify`, cierra la
escritura y deja el socket a un recolector que lo vacía hasta el fin de conexión o un tope,
y el proceso espera a ese recolector al salir. (a) es pequeño; (b) cambia cuánto tarda un
`close` y una salida. Impacto: aditivo en (a); de comportamiento en (b).

## VM: un cliente TLS que escribe y cierra sin leer PIERDE los datos (dic 2026) — ARREGLADO (DESIGN §535)

Visto al revisar los plazos tras `tls_upgrade` (DESIGN §534) y reproducido con la 1.27.132:

```ray
let h = net.tls_connect("localhost", port).unwrap();
print(net.socket_write(h, "hello\n"));   // Result.Ok(6) en los tres motores
close(h);
```

En la VM y en el intérprete el servidor no recibe nada: ve un cierre a medio handshake. En el
binario nativo recibe el texto. La causa: tras `tls_connect`/`tls_upgrade` el handshake lo
conduce la primera E/S; la escritura de la VM (`builtins::tls_write_nb`) encola el texto en
rustls (hasta 64 KiB), envía solo el `ClientHello` y devuelve `Ok` sin esperar al peer, y el
handshake solo avanza en una LECTURA. Si el programa cierra sin leer, lo encolado se descarta.
El nativo conduce el handshake entero en la escritura.

Quien lo sufre: un emisor de solo escritura sobre TLS (syslog, métricas, un webhook del que no
se lee la respuesta) ejecutado con `ray run`. Con un `socket_read` después funciona.

Efecto asociado: contra un servidor que calla, el `read timeout` lo devuelve la lectura en la
VM y la escritura en el nativo (MANUAL lo dice).

Hecho lo primero: la escritura de la VM aparca la fibra hasta completar el handshake, como el
nativo, con la misma regla de plazos. Queda de esta entrada: `tls_peer_cert`, `tls_alpn` y `tls_peer_chain` usan un tope fijo de 10 s en vez del
plazo del handle, y WebSocket, HTTP/2 y gRPC escriben primero tras `tls_connect` sin plazo de
lectura. Impacto: cambia cuándo vuelve la primera escritura TLS en la VM.

Del mismo origen, en `net/http` (reproducido, anterior a §534): sobre una conexión persistente
sin estrenar, un error del handshake —un certificado inválido— sale en el binario nativo como
«the persistent connection closed» tras un reintento, porque ahí lo destapa la escritura y el
cliente toma todo fallo de escritura por conexión caída; la VM da el error real. Un intento de
distinguirlo con una marca en la conexión se retiró (rompía la reconexión de una conexión
cerrada en el ocio antes de usarse). La solución de fondo: que `dial` complete el handshake,
acotado por el plazo de conexión, y que ese fallo salga como «could not connect: …» en los
tres motores; con eso sobran `arm_deadline` y la excepción de los plazos vencidos. Y en la VM,
una primera escritura de más de 64 KiB contra un servidor que calla gira sin ceder
(`tls_write_nb`) si no hay plazo de escritura.

## Nativo: los plazos de un socket no sobreviven a `tls_upgrade` (dic 2026) — ARREGLADO (DESIGN §534)

Visto en la revisión de db 0.12.0 (DESIGN §533) y reproducido. `net.set_read_timeout(h, ms)`
seguido de `net.tls_upgrade(h, host)`:

- **VM**: el plazo sigue en el handle y acota el handshake y las lecturas siguientes.
- **Nativo con fibras** (por defecto): `__ray_tls_take_tcp` borra los plazos del handle
  (`__ray_rd_to_clear`, `__ray_wr_to_clear`), y la escritura que conduce el handshake espera con
  el plazo de escritura, que no hay. Un servidor que acepta el TLS y calla cuelga la fibra.
- **Nativo sin fibras**: `__ray_set_read_timeout` solo conoce TCP, UDP y listeners; sobre un
  handle TLS no hace nada, así que no se puede quitar ni cambiar el plazo tras subir a TLS.

Lo sufren `connect_tls_timeout` de `db/mysql`, `db/postgres` y `db/mongo`, y cualquier STARTTLS
con plazo (`net/smtp` con `with_timeout`). Es una divergencia VM/nativo.

Arreglo a estudiar: no borrar los plazos al subir a TLS; que la escritura de una sesión que aún
negocia use el plazo de lectura cuando no hay uno de escritura, con el mismo texto de error que
la VM (`read timeout`); y que el `set_read_timeout` sin fibras alcance el socket de un handle
TLS. Con pruebas en los tres motores contra un servidor que calla tras aceptar. Impacto:
programas nativos que hoy pierden el plazo en silencio empezarían a recibirlo.

## Cifrado post-cuántico: TLS híbrido primero (dic 2026) — EN TRABAJO en la rama `exp/tls-hybrid-kx`; fusionado el 10 dic (#750) y RETIRADO de main el mismo día, sin release (DESIGN §532)

Un ordenador cuántico rompe el intercambio de claves y las firmas de hoy (X25519, Ed25519,
P-256, RSA); lo simétrico aguanta (ChaCha20-Poly1305, SHA-2, HMAC, HKDF). Lo urgente es el
intercambio de claves, porque el tráfico grabado hoy se descifra el día que exista la máquina.
Las firmas pueden esperar: la WebPKI todavía no emite certificados post-cuánticos.

Los estándares: ML-KEM (FIPS 203) para el intercambio, ML-DSA (FIPS 204) y SLH-DSA (FIPS 205)
para firmas. En TLS 1.3 lo desplegado es el grupo híbrido `X25519MLKEM768`
(draft-ietf-tls-ecdhe-mlkem): X25519 y ML-KEM-768 a la vez, y el secreto es la concatenación,
así que nunca es más débil que el X25519 solo.

**El lenguaje no necesita nada.** Todo son funciones sobre `bytes`. Lo que hay que cuidar es
la superficie de las librerías (ver «Preparación» abajo).

### El experimento: `X25519MLKEM768` sin cambiar de proveedor

`ring` no trae ML-KEM. El otro proveedor de rustls, `aws-lc-rs`, sí, pero pide cmake y un
compilador de C en cada destino, que es lo que se evitó al elegir `ring` (y el nativo se
compila en la máquina del usuario). El experimento mantiene `ring` y añade a rustls un grupo
propio (`crates/ray-runtime/src/pqkx.rs`, unas 150 líneas): el X25519 es el de `ring` y
ML-KEM-768 lo pone el crate `ml-kem` de RustCrypto, Rust puro. El grupo va primero en el
proveedor, para cliente y servidor, en la VM y en el binario nativo. `RAY_TLS_PQ=0` lo quita.

El cliente manda en el mismo `ClientHello` el híbrido y un X25519 suelto con la misma clave
(rustls lo hace solo si el grupo declara su mitad clásica): un servidor que no conoce el
híbrido contesta al clásico sin ida y vuelta extra.

**Medido (macOS arm64, 8–9 dic 2026):**

| Qué | Antes | Con el híbrido |
|---|---|---|
| `kex` que reporta Cloudflare (`pq.cloudflareresearch.com`) | `X25519` | `X25519MLKEM768` |
| Intercambio, cliente (generar + completar) | 36 µs | 61 µs |
| Intercambio, servidor | 37 µs | 50 µs |
| `ClientHello` | 236 bytes | 1458 bytes |
| Binario `ray` (release) | 16,87 MB | 16,92 MB (+52 KB) |
| Nativo de un cliente HTTPS (release) | 2,12 MB | 2,21 MB (+86 KB) |
| Crates nuevos en el lock | — | 13 |

- Contra OpenSSL 3.5 en los dos sentidos: el servidor raylang negocia el híbrido con un
  cliente que lo ofrece y sigue atendiendo a uno que solo trae X25519 o P-384; el cliente
  raylang conecta con un servidor que solo acepta el híbrido, con uno que solo acepta X25519
  y con uno que solo acepta P-256 (con `HelloRetryRequest`).
- Diez sitios reales (Google, GitHub, AWS, Let's Encrypt…) responden igual que antes.
- Las suites `tls_*_cli` pasan en la VM y en nativo. Compila para iOS.

**Lo que frena fusionarlo, por orden:**

1. **`ml-kem` no tiene auditoría independiente** (lo dice su README). `ring` sí es código
   auditado, y la política de SECURITY.md es esa. El riesgo está acotado por el híbrido: un
   fallo en ML-KEM deja la sesión con la seguridad del X25519 de hoy, no por debajo. Lo que
   un fallo sí podría dar es un canal lateral de tiempo sobre la clave efímera de ML-KEM, que
   solo vale para esa sesión.
2. **El `ClientHello` de 1458 bytes** queda al borde de un segmento TCP (1460 con MTU 1500;
   con marcas de tiempo son 1448 y se parte en dos). Chrome y Firefox ya mandan uno así, de
   modo que la red pública lo tolera, pero una caja intermedia vieja en una red corporativa
   puede cortarlo. Para eso está `RAY_TLS_PQ=0`; falta decidir si además debe ser una opción
   por conexión.
3. **Trece crates nuevos** (`ml-kem`, `kem`, `module-lattice`, `sha3`, `shake`, `keccak`,
   `hybrid-array`, `typenum`…), todos de RustCrypto y Rust puro. El primer build nativo con
   TLS los descarga. `ml-kem` pide Rust 1.87.
4. Sin probar: Linux, Windows y Android (solo se compiló para iOS), el camino no bloqueante
   de la VM bajo carga, y un servidor real de `net` con clientes de navegador.

**Alternativas a `ml-kem`**, si el punto 1 decide: `aws-lc-rs` solo para ML-KEM (misma
objeción de cmake), `libcrux-ml-kem` (verificado formalmente con hax/F*, Rust puro; habría
que mirar su tamaño y su API), o esperar a que `ring` lo traiga.

**Impacto: aditivo.** No cambia ninguna firma ni ningún programa; cambia lo que se negocia
por el cable, con vuelta atrás por variable de entorno.

### Después, si el híbrido entra

- **`std/crypto` con ML-KEM-768**: `mlkem768_generate() -> (dk, ek)`,
  `mlkem768_encapsulate(ek) -> (ciphertext, secret)`, `mlkem768_decapsulate(dk, ciphertext)`.
  No encaja como variante de `x25519_*`: encapsular devuelve dos cosas y no hay «clave
  pública del otro lado» que combinar. Aditivo.
- **ML-DSA** solo cuando haya quien la consuma (JWT u `oidc` con algoritmos nuevos,
  certificados). Hoy no lo hay.

### Preparación de la superficie (vale aunque no se haga nada de lo anterior)

- **Tamaños**: no asumir 32 o 64 bytes en claves y firmas. Una clave de ML-KEM-768 son 1184
  bytes y una firma ML-DSA-65, unos 3,3 KB. Columnas de base de datos, cabeceras y cookies
  que guarden claves o firmas tienen que aguantarlo.
- **Algoritmo por nombre**: lo que elige algoritmo lo recibe como dato, como ya hace
  `hmac(alg, …)` y `ecdsa_verify(curve, …)`, no con el algoritmo grabado en el formato.
- **Formatos propios versionados**: sesiones, tokens y cualquier sobre cifrado que definan
  los paquetes (`web`, `oidc`, `db`) llevan un identificador de versión o de algoritmo, para
  poder rotar sin romper lo ya emitido.

## Banco políglota con 1.27.135: memoria base y arranque (dic 2026) — nativo ARREGLADO (DESIGN §545); para la VM, caché en disco del bytecode como mejora elegida, sin hacer

Corrida completa del 14 dic 2026 (M3 Pro sin carga y enchufado, binario oficial de la release;
archivada en `benchmarks/poly/results/2026-12-14-v1.27.135.md`), comparada con la de 1.27.85 del
27 oct. Go, Rust y node quedan entre −2 % y +5 % de octubre: ese es el ruido entre las dos
corridas, y el cómputo del nativo se mueve lo mismo que ellos.

### El binario nativo: CoreFoundation en todo programa — ARREGLADO

`empty` nativo por release (mediana de 200 arranques, RSS pico):

| Release | Arranque | RSS pico |
|---|---|---|
| 1.27.85 – 1.27.98 | 1.73–1.76 ms | 3.26 MB |
| 1.27.99 – 1.27.135 | 2.55–2.59 ms | 7.62 MB |
| con el arreglo | 1.75 ms | 3.26 MB |

La 1.27.99 trajo `std/locale`, cuyo `#[link]` a CoreFoundation viajaba con el crate del runtime:
todo binario nativo de macOS cargaba el framework al arrancar, usara o no `std/locale`. Detalle
en DESIGN §545.

### La VM: dónde se van los 6.7 ms y los 18.3 MB de `ray empty.ray`

Medido con el binario de la release (mediana de 100 arranques) y una sonda temporal por fases:

| Tramo | Tiempo | RSS pico |
|---|---|---|
| Proceso vacío de Rust, sin frameworks | 1.4 ms | 1.5 MB |
| + los frameworks que `ray` enlaza (AppKit, WebKit, MediaPlayer, Foundation, Security, audio…) | +1.6 ms | +8.3 MB |
| + lo propio de `ray` hasta `ray version` | +0.9 ms | +1.9 MB |
| + lexer y parser del prelude (1683 líneas, 155 funciones) | +0.8 ms | |
| + checker (casi todo, el prelude) | +1.1 ms | |
| + bajada a bytecode | +0.4 ms | |
| + carga del programa y ejecución | +0.15 ms | |
| **`ray empty.ray`** | **6.7 ms** | **18.3 MB** (+6.6 MB sobre `ray version`) |

Cada framework por separado, sobre el proceso vacío: CoreFoundation solo, +0.7 ms y +4.3 MB;
AppKit, +1.2 ms y +7.0 MB; WebKit, +1.3 ms y +7.6 MB; MediaPlayer, +1.4 ms y +7.9 MB.

Entre 1.27.85 y 1.27.135 la VM se movió poco: 6.2 → 6.7 ms y 17.6 → 18.3 MB (el prelude y la
stdlib crecieron). Los 8.6 ms de `empty` en la corrida completa del banco fueron ruido de esa
pasada; con el mismo arnés y alternando binarios da 6.9–7.2 frente a 7.3 ms.

Medido después, la parte del prelude: con un prelude mínimo el chequeo del programa vacío baja
de 820 µs a 4 µs y el bytecode de 262 µs a 1 µs, así que los 2.3 ms son prelude puro. En
caliente (2000 pasadas en el mismo proceso) suman 1.7 ms: lexer 0.22, parser 0.35, checker 0.82
y bytecode 0.27; los otros 0.6 ms son arranque en frío. El perfil sale plano, sin un punto
caliente: lo más gordo es el SipHash de las tablas del checker, cerca del 9 %.

**La opción elegida para mejorar la VM, sin hacer: caché en disco del programa ya compilado**
(decisión del usuario, 14 dic 2026). Guardar el bytecode por huella de la versión de `ray` y de
las fuentes de todos los módulos, y en la siguiente ejecución leerlo en vez de rehacer lexer,
parser, checker y bajada. Es la única vía que se acerca al techo (hasta ~2 ms de 6.7 en la
segunda ejecución) y la única que también ayuda a los programas grandes, donde pesa más el
chequeo del código propio que el prelude. Lo que hay que diseñar: serializar `CompiledProgram`
(no existe), la huella y la invalidación, dónde vive la caché (`fs.cache_dir`), qué pasa con
una caché corrupta o de otra versión (se ignora y se recompila), y que `ray check`, `ray test`
y los errores sigan viendo las fuentes. **Impacto: ninguno en la superficie; mecanismo nuevo en
la toolchain.**

Descartadas por ahora, con su medición:

- **Podar del prelude lo que el programa no usa**: quitando las funciones de librería y los
  métodos por defecto de los traits de librería, el chequeo baja de 0.82 a 0.45 ms y el bytecode
  de 0.27 a 0.13 ms en el programa vacío, y menos en uno real. Toca el núcleo del checker: las
  bajadas referencian funciones del prelude de forma implícita (operadores, `for`,
  interpolación, `@derive`, diccionarios de bounds), y una referencia que se escape es un
  programa que deja de compilar.
- **Hasher rápido en checker, compilador y loader**: entre 0.15 y 0.4 ms, a cambio de un cambio
  mecánico en unos 120 sitios.
- **Cargar los frameworks al primer uso** (`dlopen` + `dlsym` en `std/ui`, `std/audio`,
  `std/keychain`, `std/locale` del runtime): techo de 1.6 ms y 8.3 MB, la única que baja la
  memoria. El enlazador actual acepta `-lazy_framework` pero carga igual al arrancar (medido),
  así que es trabajo a mano, módulo por módulo. Sin decidir.

### Sin investigar todavía

- **VM, `fibrec` y `wordcount`**: investigado (PERFORMANCE §31). No era de esos dos programas
  ni de la 1.27.135: la 1.27.112 frenó toda la VM entre un 7 % y un 14 % en los binarios
  oficiales. Recuperada una parte sacando la llamada a C del bucle de despacho. Decidido
  (15 dic 2026): las releases siguen con el último Rust estable, sin fijar versión y sin PGO
  (con el 1.100.1 el PGO no gana nada; con el 1.96.0, entre un 6 % y un 18 %).
- **`tools/pgo.sh` con el Rust 1.100.1** (visto al medir, sin caso de usuario): el binario
  instrumentado se cae al arrancar dentro del C de mimalloc (`cc` le pasa `-fprofile-generate`
  al clang del sistema y no casa con el runtime de perfiles de LLVM 23), y el script no lo
  nota porque entrena con `|| true`: sale un perfil vacío sin aviso. Arreglo conocido:
  `CFLAGS=-fno-profile-generate` en el build instrumentado y fallar si una carga de
  entrenamiento muere por señal.
- **Nativo, `jsonserialize`**: 25.6 → 27.4 ms; sigue por delante de Go y queda detrás de Rust.
- **`ray check empty.ray`** tarda 22 ms y 31.8 MB, más que ejecutarlo (ya en 1.27.85).

Salvedad de la comparación con octubre: aquella corrida usó un build local del árbol.

## Hallazgos 611–615 sobre la 1.27.137 (dic 2026): lo que queda tras `audio.underruns` y el menú sin «Reload» — arcos candidatos, sin hacer

Entregado de esta tanda: `audio.underruns` y la traza del sumidero de pruebas (#611, DESIGN
§546), el menú contextual sin navegación en macOS (#614, DESIGN §547) y dos frases en la
referencia (#612, #613). Lo que sigue pide superficie nueva o trabajo en tres plataformas.

- **`ui.print_to_pdf`** (resto del #613). `ui.print(h)` y el `window.print()` de la página están
  hechos en macOS (DESIGN §548) y en Linux y Windows (DESIGN §551). `ui.print_to_pdf(h, path)`
  (`createPDF` en WKWebView, `PrintToPdf` en WebView2, `webkit_print_operation_print` con un
  archivo de destino en WebKitGTK) exportaría sin pasar por el diálogo; el hallazgo lo daba como
  opcional.
- **Elementos del menú contextual según dónde se hizo el clic.** Hoy son fijos por ventana y
  hay que ponerlos antes del clic derecho. Que la página los decida en su `contextmenu`
  pediría retener el menú hasta que conteste; sin caso todavía.
- **Frecuencia de muestreo del dispositivo** (ray-daw #612): hecho en macOS con
  `audio.set_sample_rate(device, rate)` (DESIGN §552). Queda abierto, sin caso: lo equivalente
  en iOS (`AVAudioSession.setPreferredSampleRate`, que es una preferencia y no una orden) y un
  `audio.sample_rates(device)` que liste las admitidas (hoy van en el mensaje de `Err`).
- **`audio.underruns` en ALSA, AAudio y WASAPI** (resto del #611): hoy dan `Err`. ALSA avisa
  con `EPIPE` y AAudio tiene `getXRunCount`; sin caso de usuario todavía.
