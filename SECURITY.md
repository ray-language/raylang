# Política de seguridad de raylang

raylang es un lenguaje pensado para **producción real**: el runtime es memory-safe por
construcción, el compilador no se cae ante ninguna entrada y el proyecto se endureció de forma
deliberada (M42–M43 y los arcos posteriores). Este documento explica el modelo de seguridad, qué
cuenta como vulnerabilidad y cómo reportarla.

## Versiones soportadas

| Versión | Soporte |
|---------|---------|
| `1.0.x` (línea actual) | ✅ correcciones de seguridad |
| `< 1.0.0` (betas) | ❌ |

Se soporta la última línea estable publicada. La versión del binario (`ray version`) es la del
lenguaje y la de [SPEC.md](SPEC.md): van juntas.

## Cómo reportar una vulnerabilidad

**No abras un issue público** para una vulnerabilidad. Repórtala en privado a:

- **dev@rayala.org** (asunto con el prefijo `[SECURITY]`)
- o, si el repositorio lo tiene habilitado, vía **GitHub Security Advisories** (pestaña *Security* →
  *Report a vulnerability*).

Incluye, en lo posible: una descripción del problema, un caso mínimo que lo reproduzca (un `.ray` y/o los
pasos), la versión/commit afectado, y el impacto que estimas.

**Compromiso de respuesta** (best-effort, al ser un proyecto de un solo mantenedor): acuse de
recibo en **72 h**, una primera evaluación en **7 días**, y divulgación **coordinada** (se acuerda
un embargo razonable hasta que haya corrección; se te dará crédito si lo deseas).

## Modelo de seguridad

Lo que raylang **garantiza por construcción**:

- **Memory safety.** El runtime está escrito en Rust *safe* (con las excepciones auditadas de más
  abajo); el lenguaje **no tiene `null`** (los errores son valores: `Option`/`Result`/`?`) y la
  memoria compuesta la gestiona un **GC mark-and-sweep** (sin use-after-free ni doble free en
  raylang puro). Los índices llevan comprobación de rango y la aritmética de `int` es *checked*:
  un desbordamiento es un **error de ejecución**, nunca un valor corrupto.
- **Sin data races por construcción.** El modelo de concurrencia es de **actores con aislamiento
  de heap** (M38): cada fibra tiene su propio heap y la única comunicación entre ellas son
  **canales** que transfieren la propiedad del valor. Vale igual con el scheduler M:N multicore
  —que es el default— y con el modo determinista de un solo hilo. No hay estado mutable
  compartido → *data-race freedom* sin necesidad de *ownership* en el sistema de tipos.
- **Confinamiento opcional.** Para embeber raylang como lenguaje de *scripts* no confiables, hay **límites de
  recursos** (`ray run --fuel N` acota las instrucciones; `--heap N` acota los objetos vivos): un bucle
  infinito o una entrada maliciosa **no cuelgan ni agotan la memoria** del anfitrión. El servidor
  MCP (`ray mcp`) ejecuta el código de sus tools con esos límites y un plazo, precisamente porque
  su entrada la escribe un modelo. **Lo que el confinamiento NO acota es el I/O**: un programa bajo
  `--fuel`/`--heap` sigue teniendo el disco, la red y los procesos del usuario que lo ejecuta (ver
  «Herramientas de desarrollo» más abajo). Es un límite de recursos, no una sandbox.
- **Compilador sin pánicos.** El front-end (lexer/parser/checker) convierte toda entrada del usuario en un
  **error con posición**, nunca en un *panic* de Rust. Los fallos de invariante interna se centralizan en un
  `ice!()` (Internal Compiler Error) que pide un reporte de bug. Esto se verifica con **fuzzing continuo**
  (`tests/fuzz_frontend.rs`, corre en cada `cargo test` + una campaña nocturna) y una política de ICE
  (`tests/ice_policy.rs`).
- **Cadena de suministro verificada.** El gestor de paquetes usa un **lockfile con hashes
  SHA-256** por dependencia (comprobados en cada resolución), **firmas Ed25519** por versión
  publicada con dueño de nombre fijado por TOFU (`ray registry publish --sign`,
  `ray registry verify` como check de CI del índice) e **índice único por proyecto** para mitigar
  la *dependency confusion*. Detalle en [PUBLISH.md](PUBLISH.md) §6.
  - **Autoactualización** (M137): `ray upgrade` descarga la release desde
    `github.com/ray-language/raylang/releases` — solo ante la orden explícita del usuario
    (mismo canal y confianza que `install.sh`), y el binario descargado se verifica
    ejecutándolo (`ray version` debe reportar el tag pedido) antes de reemplazar nada.
  - **Toolchain privada** (M171): `ray toolchain install` descarga y ejecuta `rustup-init`
    del canal oficial de Rust (`sh.rustup.rs`/`win.rustup.rs`, TLS) y el vendor de `ray-runtime`
    desde la release de la misma versión — solo ante la orden explícita del usuario, nunca desde
    `run`/`build`. Instala bajo `~/.ray/toolchain` sin tocar el Rust ni el PATH del usuario. El
    vendor lleva los `.cargo-checksum.json` de `cargo vendor`, que cargo verifica al compilar.
  - **Endpoint de red por defecto** (M136): el índice oficial
    (`github.com/ray-language/ray-index`) es el default cuando no hay `RAY_INDEX` ni
    `[registry] index`. Solo se contacta al resolver deps **por nombre** (nunca en
    `run`/`build` con deps git/`path:`), y el opt-out es explícito: `index = ""` en
    `ray.toml` o `RAY_INDEX` vacía (builds herméticos/CI sin red).

### La premisa: el programa es de confianza

Todas las garantías de arriba protegen a un programa raylang **de su entrada** (un cuerpo HTTP, un
archivo, una respuesta de red). Ninguna protege al anfitrión **del programa**: raylang no tiene un
modelo de capacidades — un programa que compila puede abrir cualquier archivo, socket o proceso que
pueda el usuario. Los handles del runtime (archivos, sockets, procesos, ventanas) son enteros, pero
desde M296 llevan **dominio**: una tarea lanzada con `spawn_isolated` no puede usar los handles de
otros dominios (se comportan como cerrados) ni exponer los suyos, y sus hijas heredan el
confinamiento. Es la primera de las dos piezas que exige ejecutar código de terceros dentro de un
proceso raylang (plugins, IDEAS §95 P1); la segunda —capacidades verificadas en el despacho de cada
builtin, no solo en compilación— sigue pendiente: hoy un plugin aislado no ve los archivos del
host, pero puede abrir los suyos.

### Herramientas de desarrollo: `ray dev`, dependencias `path:` y `ray mcp`

Tres comportamientos por diseño que conviene saber antes de abrir un proyecto ajeno:

- **`ray dev` ejecuta comandos del proyecto.** El `[frontend] dev` de `ray.toml` corre por el
  shell del sistema (`sh -c` / `cmd /C`) para que el usuario vea Vite tal cual. Clonar un repo y
  correr `ray dev` es ejecutar lo que ese repo diga — la misma clase de confianza que los scripts de
  `npm`, y por eso solo lo hace `ray dev`: el **LSP nunca** ejecuta nada del proyecto al abrirlo
  (diagnostica con el loader, sin red y sin procesos), y `ray run`/`build` no lanzan el frontend.
- **Las dependencias `path:` no están confinadas.** Un `ray.toml` puede apuntar a `../../lo-que-sea`
  y el loader compila esos archivos como módulos. Son parte del proyecto que decides compilar, igual
  que un submódulo git; el aislamiento de origen (índice único, hash, firma) aplica a las
  dependencias **por nombre**, no a las rutas locales.
- **`ray mcp` confina CPU, memoria y tiempo, no el I/O.** `ray_run`/`ray_test`/`ray_check` ejecutan
  el código que escribe el modelo en un subproceso con combustible, tope de heap, plazo con kill y
  un directorio temporal propio — pero con el disco, la red y los procesos **del usuario**. Un
  prompt inyectado puede pedirle al modelo un programa que lea `~/.ssh` o lance procesos, y raylang
  lo ejecutará. Úsalo como usarías cualquier herramienta que ejecute código generado: en una cuenta
  o contenedor con lo que estés dispuesto a exponer. Una lista de capacidades negables (`fs`, `net`,
  `process`) verificada en el despacho de builtins es la mitigación prevista (IDEAS §95 P1, §96 #3).

### Servidores locales en apps de escritorio y móvil (M297)

Una app que sirve su interfaz desde un webserver en `127.0.0.1:<puerto>` tiene **dos atacantes
locales** que no existen en un servidor normal, y el puerto no es un secreto (fijo se conoce;
aleatorio se escanea desde JavaScript en segundos):

- **Cualquier página web abierta en el navegador del usuario** puede enviar peticiones a ese
  puerto. CORS le impide leer la respuesta, pero el efecto secundario ocurre (un POST de formulario
  que borre o ejecute algo); los WebSockets no están sujetos a CORS, así que abre uno y habla con
  el servidor en las dos direcciones; con DNS rebinding además lee las respuestas.
- **Cualquier otro proceso de la máquina**, o cualquier otra app instalada en el móvil (ni Android
  ni iOS aíslan `localhost` entre apps), conecta al puerto como si fuera la ventana legítima.

Lo que raylang ofrece, en orden de preferencia:

1. **Sin puerto: `ray://app/…`** (M226). La ventana carga la interfaz por un esquema servido dentro
   del proceso; no hay socket que atacar. Es el camino por defecto para escritorio y móvil, y el
   que usan las apps de referencia (ray-sublime). Desde M322 también en los shells de iOS y
   Android (en Android por el alias `https://app.ray.invalid/…`, un nombre que nunca resuelve
   fuera del proceso).
2. **Con backend HTTP local: `web.listen_local(build, listener, token)`** o, en crudo,
   `webserver.local_limits(token)`. Activa las dos defensas: el **token local** de 128 bits del
   CSPRNG (`webserver.local_token()`), que la ventana recibe en la URL (`?ray_token=`) y conserva
   en una cookie `HttpOnly; SameSite=Strict` —otro proceso no lo conoce; otra página web tampoco—,
   y la **guarda de origen**: una petición que llega por loopback, sin cabeceras de proxy, con un
   `Origin` http(s) cuyo host no es el `Host`, es un navegador ajeno → 403, también para el
   handshake WebSocket. Las dos son **opt-in** a propósito: una guarda de origen «siempre activa»
   rompería un servidor real detrás de un proxy que no ponga `X-Forwarded-For`, y toda app con
   CORS configurado.
3. `0.0.0.0` es una decisión de servidor, no de app: expone el puerto a toda la red local.

Un servidor local sin `local_limits` es, para cualquier proceso de la máquina y para cualquier
página web hostil, un API abierto. No es una vulnerabilidad de raylang; es la razón de que exista
`ray://app`.

### Lo que la stdlib y los paquetes hacen por ti (endurecimiento, sep 2026)

Revisión de los bordes donde el código «funciona» y ningún test funcional ve el problema (IDEAS
§96). Lo cerrado, para que nadie lo reabra por accidente:

- **Secretos solo del CSPRNG.** `std/random` (SplitMix64 sembrado del reloj, reproducible con
  `random_seed`) es para simulación y *jitter*, nunca para un valor que un atacante no deba
  adivinar. Los ids de sesión del framework `web` (M289), la máscara de las tramas WebSocket y el
  nonce del handshake (M292) salen de `crypto.random_bytes`. Un módulo de la stdlib o de un paquete
  oficial que derive un secreto de `std/random` **es una vulnerabilidad a reportar**.
- **Sesiones que no se pueden fijar.** `web` acepta una cookie `ray_session` solo con la forma que
  él mismo emite (`is_session_id`); cualquier otro valor se ignora y se estrena una sesión. La
  cookie lleva `HttpOnly; SameSite=Lax` y `Secure` detrás de un proxy que anuncie
  `X-Forwarded-Proto: https`.
- **Contraseñas con derivación lenta.** `crypto.password_hash`/`password_verify` (PBKDF2-HMAC-SHA256,
  sal del CSPRNG, 600 000 iteraciones, formato autodescriptivo, comparación en tiempo constante,
  M290). `sha256(password)` es el error que la stdlib dejaba a mano; ahora hay una forma correcta
  con nombre obvio.
- **Entrada hostil acotada como valor, nunca como caída.** `std/json` rechaza más de
  `max_depth()` (200) niveles con un `Err` (M291: antes, un binario nativo abortaba por
  desbordamiento de pila con un cuerpo de 200 KB); `std/inflate` con `max_out <= 0` es tope cero
  y no «sin tope» (M293: un ZIP con `size = 0` sobre datos deflate descomprimía la bomba entera);
  `db/bson` corta a 200 niveles; el servidor HTTP limita cabeceras, cuerpo, conexiones y tiempo de
  lectura; `static_response` rechaza `..`; los templates escapan HTML por defecto; MySQL y
  PostgreSQL usan sentencias preparadas reales.
- **Encuadre HTTP sin ambigüedades** (raysec, oct 2026). El webserver de `net` responde 400 y
  cierra ante las formas que permiten *request smuggling*: dos `Content-Length` distintos, un
  `Content-Length` que no es solo dígitos, `Transfer-Encoding` junto a `Content-Length` y un
  tamaño de chunk que desbordaría el `int`; también un nombre de cabecera con espacios, una línea
  plegada, una línea de chunk de más de 4 KiB y un `Host` malformado; y nunca escribe una cabecera
  de respuesta con CR/LF u otro control (500 y cierre: un proxy que copia cabeceras del upstream
  no puede inyectar otras al cliente). El cliente `net/http` no manda una URL, un método o una
  cabecera con CR/LF ni otros caracteres de control, y `Request.raw_path` da a un proxy la ruta
  original para reenviarla (nunca `path`, que va descodificado); en la respuesta rechaza las líneas
  plegadas, los nombres con espacio y los valores con controles, trata `Content-Length` junto a
  `Transfer-Encoding` como error, y descarta una conexión keep-alive a la que le sobran octetos
  tras una respuesta (una respuesta no pedida nunca se entrega a la petición siguiente). El servidor HTTP de `mcp` sin
  token solo contesta a un `Host` de loopback o declarado en `hosts` (DNS rebinding), y el de `rpc`
  corta un frame que se queda a medias (`Limits.frame_timeout_ms`).

### El servidor de páginas de `RAY_UI_BACKEND=http` (ray-webos #527)

Solo existe si quien lanza el programa pone `RAY_UI_BACKEND=http`: es una herramienta de pruebas,
no un modo de producción. Sirve por HTTP lo mismo que el esquema `ray://app` (los montajes del
programa, con su guarda contra `..`) y lleva el puente `window.ray`. Lo que lo acota:

- escucha solo en `127.0.0.1`;
- rechaza (403) toda petición cuyo `Host` no sea de loopback, para que un dominio ajeno que
  resuelva a 127.0.0.1 no llegue a las páginas;
- el puente (`/__ray/send`, `/__ray/events`) exige un token aleatorio por proceso que solo
  conoce la página servida: otra web abierta en el mismo navegador puede mandar un POST a
  loopback, pero no leer la página para aprenderlo;
- cabeceras acotadas a 64 KiB y cuerpo de un mensaje a 16 MiB.

No hay TLS ni autenticación: cualquier proceso local puede leer las páginas, igual que puede leer
los archivos del proyecto. Un programa con secretos en sus páginas no debe correr en este modo
en una máquina compartida.

### El puente en modo script (`bridge = "script"`, ray-surf #551): mundo aislado en macOS

**Estado: disponible en macOS; `Err` en Linux y Windows.** En macOS el `user_script` del
programa, el shim (`window.ray`) y el manejador de mensajes viven en un mundo JavaScript propio
(`WKContentWorld`, macOS 11 o posterior; antes es `Err`):

- **Qué garantiza.** La página no puede hacer llegar un mensaje al programa (en su mundo no
  existe `window.webkit.messageHandlers.ray`) ni leer o falsificar la respuesta a una petición
  del script (`ui.reply` se evalúa en el mundo aislado, donde está el `window.ray` del script).
  Lo que la página haga con sus built-ins (`JSON`, `Promise`, `Object.prototype`) no llega al
  script: cada mundo tiene los suyos. No hay clave, así que no hay nada que robar.
- **Qué no garantiza.** El script y la página comparten el DOM: lo que el script lea de ahí es
  palabra de la página, y lo que escriba, la página lo ve. Un evento que el script escuche en
  el DOM puede dispararlo la página. `ui.eval_js` evalúa en el mundo de la página, como siempre:
  no sirve para hablar con el script (para eso, que el script pida con `ray.request`).
- **Comprobado** en un WKWebView real, en una ventana y en una vista, con una página hostil
  que intenta mandar por el canal nativo (directo y con forma de petición), desde un iframe
  propio, instalar un `window.ray` falso para recibir la respuesta, sustituir `JSON.stringify`
  y `Promise`, poner setters en `Object.prototype` y reescribir el documento con
  `document.open()`: al programa solo le llegan los mensajes del script y la página no recibe
  nada.
- **Dos cosas que el DOM compartido obligó a cerrar** (revisión previa a la 1.27.130). Las
  órdenes de arrastre y zoom de la ventana las dispara un oyente del DOM (`data-ray-drag`), y
  la página puede fabricar ese atributo y el clic: en este modo se descartan. Y el contador de
  peticiones del shim arranca en un número al azar en cada documento: con el de fábrica, una
  respuesta tardía a la petición 1 de la página anterior resolvería la petición 1 de la nueva.
- **`unsafe`** (`crates/ray-runtime/src/ui.rs`, macOS): `script_world`, `evaluate` y
  `remove_world_handler` mandan mensajes de `WKContentWorld` y de `WKUserContentController`
  con `objc_msgSend` moldeado a su firma, en el hilo principal y sobre objetos vivos, como el
  resto del backend.

Lo que sigue describe el mecanismo anterior, de clave, que sigue retirado y es el único
posible en Windows (WebView2 no tiene mundos aislados). La revisión previa a la
1.27.125 encontró, en seis tandas seguidas, una forma nueva de que la página consiguiera la
clave o un mensaje firmado; la última se reprodujo en un WKWebView real: WebKit reinyecta el
user script en el MISMO global tras `document.open()` + `document.write()`, cuando la página ya
ha sustituido `Function.prototype.bind`, y el script le entrega lo que firma. Cada una se
cerró, pero un mecanismo que protege un secreto dentro del mundo de la página no converge. La
pieza volverá sobre mundos aislados (`WKContentWorld`, los mundos de script de WebKitGTK), con
la clave solo para WebView2; ver IDEAS. El código sigue en el árbol con sus pruebas unitarias,
pero nada lo enciende fuera de ellas (ni una opción ni una variable de entorno): lo que sigue
describe ese código, no una promesa del producto.

Para una ventana con web ajena en la que un `user_script` del programa tiene que hablar con él.
El script corre en el mismo mundo JavaScript que la página (WebView2 no tiene mundos aislados, y
se eligió un solo mecanismo para los tres sistemas), así que la garantía es acotada y hay que
decir cuál es.

**Qué garantiza.** La página no puede hacer llegar un mensaje al programa ni falsificar la
respuesta a una petición del script.

- Cada ventana tiene una clave de 128 bits (la misma fuente que el token del servidor de
  páginas). Vive en una variable de la función que envuelve al script: la página no la alcanza.
- El script firma con concatenación de primitivos y llama a un `postMessage` nativo guardado
  ligado antes de que corra ningún script de la página: ni la clave ni el mensaje pasan por una
  función que la página pueda haber sustituido.
- El runtime descarta, en el punto común de entrada, todo lo que no llegue firmado: mensajes,
  peticiones, y también las órdenes de arrastre y zoom y las sueltas de archivos de Windows.
- Las respuestas (`ui.reply`) entran por una función de `window` no configurable ni escribible,
  definida antes que la página, que compara la clave. La página puede llamarla, pero sin la
  clave no hace nada; y no puede cambiarla por otra que lea la clave al evaluarse la respuesta.
- `ui.reply` solo contesta a una petición que llegó firmada de esa ventana y aún no se
  contestó; cualquier otra es `Err`. Un `user_script` con un error de sintaxis no instala nada
  (tampoco la función de entrega), y una respuesta evaluada entonces le daría la clave a la
  función que la página pusiera en su lugar: sin script no hay peticiones firmadas, y no se
  evalúa.
- Todo el script inyectado es de **modo estricto**, también el del programa. La página
  consigue que corra código suyo dentro de las funciones del script (un getter en
  `Object.prototype.then` o `.toJSON`, o en lo que el script lea de ella); desde una función no
  estricta eso bastaba para leer la clave (`arguments`, o la fuente de la función que la
  contiene vía `caller` y `Function.prototype.toString`), alcanzar el `send` privado o llamar a
  una función del script con argumentos propios. De una función estricta `caller` no da nada y
  `arguments` es un error. Lo cubre una prueba que ejecuta el script emitido contra una página
  que lo intenta (con node; V8).

**Qué no garantiza.** Lo que el script LEA de la página es palabra de la página: el DOM, y los
objetos del lenguaje que la página haya sustituido (`JSON.stringify` al serializar un objeto que
el script envía, `Promise.prototype.then` al esperar una respuesta). Un script que decide algo
sensible debe mandar cadenas que él mismo construye y decidir en el programa, no en la página.
Lo mismo vale para las funciones que el script ENTREGA a la página (un `addEventListener`, un
callback, algo que deje en `window`): la página puede llamarlas cuando quiera y con lo que
quiera, y si esa función envía un mensaje, el mensaje sale firmado. El programa debe tratar lo
que le llega de una ventana así como dato de la web, no como orden.
`ui.eval_js` sigue corriendo en la página. Un mundo aislado (`WKContentWorld`, los mundos de
script de WebKitGTK) cerraría también eso en macOS y Linux; queda anotado en DESIGN §515.

### Procesos que lanza `std/ui` (M235)

`ui.open_path`/`ui.reveal` arrancan el lanzador del escritorio (`open`, `xdg-open`, `dbus-send`,
`explorer`, `rundll32`) con la ruta como **argumento**, nunca por una shell: una ruta con espacios,
comillas o `;` no se interpreta. Se exige que la ruta exista antes de lanzar nada; qué aplicación
abre el sistema es decisión del escritorio del usuario, no del programa.
### Pseudo-terminales (M237)

`Cmd.pty(cols, rows)` no amplía lo que `std/process` ya permite (lanzar un programa con argv
tipado, sin shell): solo cambia los pipes por un terminal. Es el programa quien decide lanzar la
shell del usuario, como hace un editor con terminal integrado.

### El llavero del sistema (`std/keychain`, M266)

`keychain.get`/`set`/`delete(service, account)` guardan secretos en el almacén que el sistema ya
protege con la sesión del usuario: Keychain Services (macOS e iOS), Secret Service por libsecret
(Linux; gnome-keyring/KWallet) y Credential Manager (Windows). En iOS el ítem queda en el grupo
de acceso de la app, que sale de su firma: una app sin firmar no tiene llavero (`Err`, OSStatus
−34018) y otra app no lo lee. En Android no hay backend: las tres operaciones devuelven `Err`. raylang no cifra ni guarda nada por su
cuenta: hereda la política de acceso de cada llavero (en macOS, el ítem lo crea y lo lee el propio
binario; otro programa que lo pida pasa por el diálogo del sistema). `RAY_KEYCHAIN_FILE` sustituye
el llavero por un archivo plano (0600 en unix) SOLO para tests y CI: quien lo ponga en producción
está guardando secretos en claro. Sin llavero disponible el resultado es `Err`, nunca un
almacenamiento alternativo silencioso.

**Secretos protegidos (`keychain.set_protected` / `get_protected`, ray-giftcard #566; macOS e
iOS).** El ítem se guarda en el llavero de protección de datos con
`kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly` y un control de acceso
`kSecAccessControlUserPresence`: el SISTEMA, no la app, exige biometría o el código del
dispositivo en cada lectura, y enseña su diálogo con el motivo que da la app.

- **Qué garantiza.** Que el secreto no sale del llavero sin que alguien dado de alta en ese
  dispositivo se identifique en ese momento, aunque el código de la app esté alterado o se
  salte sus propias comprobaciones. No se sincroniza con iCloud ni pasa a otro dispositivo en
  una copia, y desaparece si se quita el código del dispositivo.
- **Qué no garantiza.** `get_protected` lee lo que haya bajo ese nombre: en iOS, donde los dos
  comparten almacén, un secreto guardado con `set` corriente sale sin preguntar. La garantía es
  de lo que guardó `set_protected`. Una vez leído, el secreto está en la memoria del programa
  como cualquier otro valor. No distingue personas: vale cualquier huella o cara dada de alta, y el
  código (`UserPresence`; se eligió que sobreviva a dar de alta huellas nuevas en vez de
  invalidarse). `RAY_KEYCHAIN_FILE` lo guarda como un secreto corriente, en claro.
- **Dónde no existe.** Linux, Windows y Android: `Err`. En macOS hace falta una app firmada
  con un grupo de llavero; un programa lanzado con `ray run` recibe `Err` (OSStatus −34018).
- **Sin comprobar todavía**: el diálogo en un dispositivo real. El simulador de iOS guarda y
  devuelve el secreto pero no hace cumplir el control de acceso (no pregunta).

### Autenticar al dueño del dispositivo (`ui.authenticate`, ray-giftcard #566)

`ui.authenticate(reason)` le pide al sistema que compruebe que quien tiene el dispositivo es su
dueño: Face ID o Touch ID y, si fallan o no hay, el código o la contraseña
(`LAPolicyDeviceOwnerAuthentication` en macOS e iOS; `BiometricPrompt` con la credencial del
dispositivo en Android 10+, la pantalla del código del sistema en 7 a 9).

**Qué garantiza.** Que el sistema autenticó a alguien dado de alta en ESE dispositivo en ese
momento. La app no ve la huella, la cara ni el código: solo el sí o el no.

**Qué no garantiza.**

- **No protege datos.** Es una puerta de interfaz. Lo que la app guardó (su base, sus archivos,
  lo que tenga en `std/keychain`) sigue legible para el propio programa y para quien pueda leer
  el almacenamiento de la app. Un secreto que solo deba salir tras la biometría necesita que el
  llavero lo exija al leer: `keychain.set_protected` (macOS e iOS; ver arriba).
- **No distingue personas.** Cualquier huella o cara dada de alta vale, y también el código:
  quien lo conozca pasa. En un teléfono compartido con el código compartido, no separa a nadie.
- **El resultado es un `bool` en el proceso.** Un dispositivo con jailbreak o root, o un
  depurador, lo puede cambiar. No sirve como prueba ante un servidor.
- **En Linux y Windows no existe** (`Err`): la app necesita otra entrada, y esa entrada es tan
  fuerte como la haga la app.
- **Sin pantalla falla cerrado.** En headless y con `RAY_UI_BACKEND=http` no hay a quién
  preguntar: es `Err`. En headless (que no enseña nada a nadie) las pruebas pueden conducir la
  respuesta con `RAY_UI_AUTH=ok` o `cancel`. Con el backend http, que sirve la app de verdad a
  un navegador, la variable no se atiende: el entorno no abre la puerta.

### Cámara y micrófono de la página en iOS y Android (ray-giftcard #567, #557)

El permiso lo da iOS, una vez, a la app. Además WebKit pregunta por cada captura de la página;
el shell contesta esa segunda pregunta solo por `ray://app`: los recursos que el programa
montó, servidos por el esquema del propio shell, que ninguna otra app ni web puede servir.
Tienen que serlo la página de arriba y el marco que pide.

Una web remota, aunque el programa la haya abierto, y cualquier `http` en loopback (iOS no
aísla `localhost` entre apps) siguen con la pregunta de WebKit.

Lo que esto deja a cargo del programa: **todo lo que sirva bajo `ray://app` hereda la cámara y
el micrófono de la app** (los dos: la concesión no distingue), igual que ya hereda el puente
`window.ray`. Montar ahí un directorio con contenido que no es suyo (descargas, archivos del
usuario) o cargar scripts de terceros en su página les da esa capacidad. Se mira la página de
arriba y el marco que pide, no los intermedios: un marco `ray://app` dentro de un iframe ajeno
que la propia página incrustó también recibe la concesión.

En Android es la misma regla con otra mecánica. Un WebView niega toda captura si el shell no
la contesta, y no tiene diálogo propio. El shell concede solo cuando el marco que pide y la
página de arriba son el alias de `ray://app` (`https://app.ray.invalid`, sin puerto, que el
shell intercepta y que nunca sale a la red), solo cámara y micrófono, y solo si el permiso de
Android está declarado (`[android] camera`, `[android] record_audio`) y el usuario lo dio;
cualquier otro origen o recurso se niega, con un aviso en logcat.

La diferencia entre los dos: una web remota abierta en el webview **no recibe la concesión
callada** en ninguno, pero en iOS WebKit le pregunta al usuario y, si acepta, la tiene; en
Android se le niega siempre.

### Política de dependencias

raylang **no** es cero-dependencias: es **dependencias escogidas, acotadas y justificadas**. La
regla es que una dependencia entra solo cuando hacerlo a mano sería **peor ingeniería**
(criptografía, TLS, SQLite, cambio de contexto en ensamblador) o cuando la mejora está **medida**
(allocador, hasher). Todo lo demás —HTTP/1.1 y HTTP/2, HPACK, JSON, TOML, DNS, WebSocket,
protobuf, los clientes de base de datos, el LSP, el poller de E/S— está escrito **en raylang** o
en el propio Rust del proyecto, sin crates.

| Dependencia | Para qué | Alcance |
|---|---|---|
| `ring` | criptografía de producción en tiempo constante (SHA, HMAC, Ed25519, ChaCha20-Poly1305, HKDF, CSPRNG; M347: ECDSA P-256 y RSA PKCS#1 v1.5/PSS, firma y verificación; M348: la GENERACIÓN RSA va en `ray-runtime/rsa_keygen.rs` sobre `num-bigint` — no es de tiempo constante, se usa una vez en el setup, y ring valida la clave antes de devolverla) | feature `net-tls` (vía `ray-runtime/crypto`) |
| `miniz_oxide` | M253: DEFLATE/INFLATE de `std/deflate`/`std/inflate` (y `ray release`). Rust puro sin `unsafe`, el backend de `flate2`; determinista. Los módulos raylang siguen como respaldo sin la feature | feature `deflate` (vía `ray-runtime/deflate`) |
| `encoding_rs` | M446: las tablas del WHATWG Encoding Standard de `std/charset` (Windows-125x, ISO-8859-x, Shift_JIS, GBK, Big5…). El motor de Firefox/Servo/Deno; Rust puro (su `unsafe` interno es de la propia biblioteca, auditada aguas arriba), sin I/O ni dependencias de runtime. Puro cómputo sobre bytes y strings | feature `charset` (vía `ray-runtime/charset`, activa por defecto; detectada por uso en el nativo) |
| `num-bigint` (+ `num-traits`, `num-integer`) | M195: enteros grandes de `std/bigint` (`modpow`/`modinv`/aritmética). Ya estaba en el árbol vía `x509-parser`. **No es de tiempo constante**: apto para el DH/RSA de un cliente, no para la clave privada de un servidor expuesto a medidas de tiempo | feature `bigint` (vía `ray-runtime/bigint`) |
| `x25519-dalek` (+ `curve25519-dalek`) | acuerdo de claves X25519 en tiempo constante. `ring` tiene el algoritmo pero **solo** entrega claves efímeras (`EphemeralPrivateKey::generate(alg, rng)`, sin constructor desde octetos, `SecureRandom` sellado): ni clave privada persistible —la identidad de un nodo p2p— ni determinismo para el oráculo VM≡nativo | feature `net-tls` (vía `ray-runtime/crypto`) |
| `subtle` | la comparación en tiempo constante (`constant_time_eq`); su razón de ser es que el compilador no pueda reducirla a un cortocircuito. Ya venía en el árbol como transitiva de `curve25519-dalek` | feature `net-tls` (vía `ray-runtime/crypto`) |
| `rustls` + `webpki-roots` + `rustls-pki-types` | TLS y verificación de certificados | feature `net-tls` |
| `rusqlite` (`bundled`) | SQLite embebido: sin dependencia del sistema, versión determinista | feature `sqlite` |
| `notify` | watch de filesystem por eventos de kernel (FSEvents en macOS, inotify en Linux, kqueue en BSD): la recursividad sobre árboles resuelta — kqueue crudo exige un fd por archivo. Los eventos corren en hilos del crate y se puentean por un self-pipe | feature `watch` |
| `qrcode` | M330 D5: el QR del enlace de `ray dev --device` en la terminal (bloques Unicode). M347: también la matriz de `std/qr` en el runtime (feature `qr`, por defecto; `--without qr` → `Err`). Rust puro, sin dependencias ni `unsafe`, sin features (ni `image` ni `svg`); solo codifica — nunca lee nada del exterior | toolchain (`ray dev --device`) y `ray-runtime/qr` |
| `unicode-normalization` (unicode-rs) | M131: NFC/NFD/NFKC/NFKD de `std/text` — las tablas de UnicodeData.txt generadas por el proyecto unicode-rs (lo usan rustc y servo), sin dependencias transitivas. Puro cómputo sobre strings; sin I/O ni unsafe | feature `unicode` (vía `ray-runtime/unicode`, activa por defecto; detectada por uso en el nativo) |
| `x509-parser` (rusticata) | M124: el resumen del certificado del peer (`net.tls_peer_cert` — subject/issuer/validez/SAN desde el DER que rustls ya tiene en mano). Parsear nombres X.500 + GeneralizedTime + GeneralNames es exactamente la clase de código seguridad-adyacente que no se escribe artesanal. Solo LEE certificados ya validados por rustls; no participa en la verificación | feature `net-tls` (vía `ray-runtime/x509`) |
| `libloading` | carga de librerías nativas del FFI — reemplazó a `dlopen`/`dlsym` a mano (arregla Windows y da los errores reales del cargador) | feature `ffi` |
| `webview2-com` (+ `webview2-com-sys`, `windows`, `windows-core`) | M179: el webview del sistema en **Windows** (`std/ui`): los bindings COM de WebView2 y el loader estático de Microsoft, y el Win32 de la ventana/menús/diálogos. Transcribir a mano la treintena de interfaces y handlers de WebView2 sería peor ingeniería (IDEAS §80 lo dejó previsto). Solo entra al árbol en Windows | feature `ui` (vía `ray-runtime/ui`, `[target.'cfg(windows)']`) |
| `corosensei` | cambio de contexto de las fibras del binario nativo: asm auditado de un solo crate en vez de `asm!` propio | binarios nativos con fibras |
| `regex` | motor de regex acelerado del binario nativo (R5) y de la VM (R7); la semántica de referencia sigue siendo `std/regex`, escrito en raylang (los patrones llegan ya validados por su parser) | feature `regex` de la toolchain (vía `ray-runtime/regex`) + binarios nativos que usan regex |
| `fancy-regex` | M232: el dialecto Oniguruma de `regex.onig` (look-around, backreferences, `\G`, atómicos, posesivos) por backtracking sobre el MISMO crate `regex`. Rust puro, sin C ni `unsafe` propio; `backtrack_limit` acota el peor caso (un patrón catastrófico aborta la búsqueda en vez de colgar). Es la fuente de verdad de ese dialecto en los tres motores (no hay espejo raylang) | feature `regex` (vía `ray-runtime/regex`) + binarios nativos que usan `onig` |
| `mimalloc`, `ahash` | allocador y hasher, ambos por mejora **medida** y sin cambio semántico | núcleo (no-wasm) |

Un build **slim** (`--no-default-features --features interp`) deja fuera TLS/cripto, SQLite y la
carga de código nativo: los builtins afectados devuelven un error explícito y el CLI lo dice —
nunca una verificación que "pasa" en silencio. (Excepción deliberada: sin la feature `regex` no
se pierde capacidad — `std/regex` cae a su implementación raylang, la Pike VM interpretada, con
la misma salida.) `cargo audit` corre en CI.

**Los shells móviles generados** tienen sus propias dependencias, que resuelve el build de la
app (Gradle, Xcode), no `cargo`, y que `cargo audit` no ve. El de iOS solo usa frameworks del
sistema. El de Android lleva `androidx.webkit` (inyectar `window.ray` antes de la página) y,
solo con `[android] material = true`, `com.google.android.material` (la barra de pestañas de
Material 3, que no está en el framework; ray-elements #519). Las dos son de Google, con versión
fijada en el `build.gradle` generado.

### La frontera insegura: FFI

La **única** vía por la que un programa raylang puede salirse de las garantías anteriores es el **FFI**
(`extern "lib" { fn … }`, M41): permite cargar y llamar a **código C arbitrario**.
**Declarar una función `extern` ES el acto que asume la responsabilidad de seguridad** (no hay un bloque
`unsafe {}` por llamada porque la declaración ya lo es). Todo lo que ocurra al otro lado de esa frontera
(corrupción de memoria, UB, etc.) **es responsabilidad de quien la declara**, exactamente como el `unsafe`
de Rust. Los punteros de `std/ffi` (rayserial #394) viven dentro de esa misma frontera: un `ptr`
que no sea NULL solo puede salir de una `extern` —`ffi.null()` da NULL, `ffi.offset` sobre NULL es
error de ejecución y ningún builtin convierte un entero en `ptr`—, y `ffi.read(p, n)` sobre NULL
es error. Un programa sin `extern` no puede, por tanto, leer una dirección; uno que sí la declara
responde de los punteros que recibe y de lo que lee de ellos.
El *playground* web y las builds `wasm32` **no** incluyen FFI (ni red/TLS/cripto), y un
binario construido sin la feature `ffi` no puede cargar código nativo en absoluto.

### Auto-actualización (`std/update`, M247)

La confianza es la **clave pública horneada** en la app (`[app] public_key`), no el transporte:
el manifiesto se acepta solo si su firma Ed25519 (`update.json.sig`, sobre los bytes crudos)
verifica con esa clave; sin clave o sin firma, `check` falla. El artefacto se verifica por
`sha256` y tamaño **antes** de escribirse en la instalación, y solo se aceptan `.zip` con un
único directorio raíz y sin rutas `..`. La clave privada nunca pasa por raylang en la app: vive
en la máquina que publica (`ray release`, M248). Lo que NO cubre: un atacante con la clave
privada (rotarla = publicar una versión con la clave nueva mientras la vieja siga vigente). La
firma ante el SO la pone `ray bundle` (M249): `codesign` con hardened runtime + notarización en
macOS, `signtool` en Windows; la identidad y el perfil de notaría se configuran por `ray.toml`,
flags o entorno, y las credenciales viven en el keychain/almacén del sistema, nunca en el repo.

### Ejecutar procesos del sistema (`std/process`)

`std/process` lanza procesos del SO, y está diseñado para que el error clásico no sea el camino
por defecto:

- **No hay shell.** El programa y sus argumentos son un **argv tipado**; una tubería hay que
  escribirla visiblemente (`run("sh", ["-c", …])`). No existe la interpolación de una cadena que
  un shell reinterprete → la clase entera de *command injection* por metacaracteres queda fuera
  del camino habitual. Sigue siendo responsabilidad del programa **no** pasar entrada no confiable
  a un binario que la interprete (incluido `sh -c`).
- **stdin es `/dev/null`** salvo que se pida explícitamente (`.stdin(bytes)`, que escribe y
  cierra): un hijo nunca hereda por accidente la entrada del padre.
- **El hijo va en su propio grupo de procesos**: el plazo (`.timeout_ms`) y `kill` actúan sobre el
  **grupo**, así que los nietos no sobreviven. Un proceso es además **hijo de scope**: una hermana
  que falla lo mata y lo cosecha, y uno que nadie esperó no sobrevive a su scope.
- La captura tiene **tope** (`truncated`) y el modo *streaming* usa canales acotados: un hijo
  parlanchín no agota la memoria del anfitrión, recibe contrapresión.

### Binarios nativos

`ray build --native` produce un ejecutable de código máquina con la **misma semántica** que la VM
(salida byte-idéntica, verificada por un corpus de paridad). Las garantías de arriba viajan con él
—memory safety, aislamiento de heap por fibra, errores como valores, aritmética *checked*— con
dos excepciones explícitas:

- El **confinamiento** `--fuel`/`--heap` es una facilidad de la VM y **no existe** en el binario
  nativo: para ejecutar código no confiable, usa la VM.
- `--fast` cambia a propósito la aritmética *checked* por **envolvente** y quita el **contador de
  profundidad de llamadas** (M295): es un modo de rendimiento para código propio y confiado, no
  para entrada hostil. Sin `--fast`, una recursión demasiado profunda es el mismo error de
  ejecución que en la VM (`stack overflow (recursion too deep: …)`, exit 70) — antes era un aborto
  del proceso en el hilo principal y un SIGBUS mudo dentro de una fibra, por debajo de los 1024
  marcos que la VM permite. La página de guarda de cada pila sigue siendo la última red para
  marcos gigantes.

El binario solo enlaza los subsistemas que el programa usa, y `--without …` permite excluirlos
explícitamente (builds herméticos, contenedores endurecidos).

### Bloques `unsafe` de Rust

El runtime contiene bloques `unsafe` acotados y auditados, cada uno con su invariante `SAFETY`
documentada:

- **`src/ffi.rs`** — la frontera FFI: `transmute` del puntero de función al tipo declarado por la
  firma y `CStr::from_ptr` sobre punteros no-NULL con la `CString` viva. La *carga* ya no lleva
  `unsafe` propio: la hace `libloading` (también en `library_available`, M417: carga la
  librería para saber si está, con la misma búsqueda que un `extern` —las carpetas `[native]
  link_dirs` del proyecto primero, ray-daw #514— ; la del proyecto queda cargada y la del sistema se suelta; cargarla ejecuta sus
  inicializadores, el mismo contrato que llamarla).
  rayhotel #491: `crates/ray-runtime/src/sqlite.rs` llama a `sqlite3_busy_handler` por la API
  de C (un bloque `unsafe` y una función `extern "C"`): instala un handler sin estado que no
  espera y solo anota que SQLite preguntó. `Connection::busy_handler` de rusqlite pide `&mut` y
  reserva memoria en cada instalación; aquí la conexión está prestada compartida. Los prefijos `/*ray-turn:N*/` y los
  PRAGMA `ray_busy_wait` que `db/sqlite` manda son comentarios y PRAGMA desconocidos para SQLite:
  quien los escriba a mano en su SQL solo altera la espera de SU conexión.
  ray-daw #478: con `[native] link_dirs` en el `ray.toml` del directorio actual, la VM prueba
  PRIMERO esas carpetas del proyecto (la misma llamada a `libloading`, con una ruta): una
  biblioteca de ahí con el nombre de una del sistema la tapa. Es configuración del propio
  proyecto, del mismo nivel de confianza que su código.
  El binario nativo emite para `ffi.library_available` un `dlopen`/`dlclose` (unix) o
  `LoadLibraryA`/`FreeLibrary` (Windows) declarados a mano sobre una `CString` propia viva durante la
  llamada (`__ray_ffi_lib_available`). `read_ptr` (rayserial #394, `std/ffi.read`) hace un
  `slice::from_raw_parts` sobre la dirección de un `ptr` no NULL y copia: la dirección viene de una
  `extern` y se confía como su firma; el nativo emite el mismo bloque en línea.
- **`crates/ray-runtime/src/ffi_callback.rs`** — callbacks C→raylang (IDEAS §131). Sin `unsafe`
  propio en producción: los trampolines son funciones `extern "C"` seguras cuyo puntero se entrega
  a C. Lo que se confía es lo de siempre en la FFI: que C los llame con la firma declarada (el
  trampolín lee 6 registros enteros y 4 de coma flotante; los que C no pasó son basura que nadie
  lee). Un trampolín sin manejador en el hilo que lo llama (hilo ajeno, o puntero usado tras la
  llamada) aborta el proceso en vez de ejecutar raylang sin heap; si la casilla ya volvió a
  ocuparse despacha al callback que la tiene ahora (uso fuera de contrato, como una firma
  `extern` equivocada; las casillas rotan para que sea raro). Los manejadores de la VM y del
  intérprete (`install_callback` en `src/vm/mod.rs` y `src/interpreter.rs`) sí llevan un
  `unsafe`: recuperan `&mut` del motor desde su dirección. El motor la publica (`ffi::set_engine`)
  justo antes de la llamada a C y no vuelve a usar su propio `&mut self` hasta que C retorna; el
  trampolín solo corre en ese hilo y dentro de esa llamada, así que el `&mut` reconstruido es el
  único en uso mientras corre el callback. El binario nativo pega este mismo archivo como módulo.
- **`src/builtins.rs` (`read_file_arc_str`, M433) y el runtime emitido del nativo (`__ray_read_file`,
  `__ray_join`)** — un `Arc<[u8]>`/`Rc<[u8]>` nacido a cero (`new_zeroed_slice().assume_init()`: todo
  octeto a cero es un `u8` válido) y, tras validar UTF-8 con `str::from_utf8`, el cast
  `from_raw(into_raw(bytes) as *const str)`: `str` y `[u8]` comparten representación y el puntero
  conserva longitud y asignación. Así `fs.read_file` ocupa el tamaño del archivo y no el doble.
- **`src/poll.rs`** — las llamadas al sistema del *poller* de E/S (`kqueue`/`epoll`), declaradas a
  mano para no traer `libc`; y (M119) `poll(2)` con lista **nula** y `nfds = 0` para dormir el hilo
  con precisión (`sleep_ms`): puntero nulo, ningún buffer que la llamada retenga. En Windows (M174):
  `WSAPoll` sobre un arreglo `WSAPOLLFD` propio del tamaño declarado, y el *waitable timer* de alta
  resolución (`CreateWaitableTimerExW`/`SetWaitableTimer`/`WaitForSingleObject`: handle por hilo,
  plazo en un `i64` vivo durante la llamada). En `src/builtins.rs`, `WSAIoctl(SIO_UDP_CONNRESET)`
  sobre un socket propio con un `u32` de entrada vivo durante la llamada.
- **`crates/ray-runtime/src/ui.rs` (mod `android`, M156)** — el puente JNI del shell Android:
  el vtable de `JNIEnv`/`JavaVM` se lee A MANO (puntero sin tipo + `transmute` por sitio a la
  firma exacta, el precedente de `objc_msgSend`), con los índices transcritos del `jni.h` del
  NDK r27 (ABI congelada desde JNI 1.6); `CStr::from_ptr` sobre los C-strings del contrato del
  shell (NUL-terminated, copiados durante la llamada); y el relay stdout/stderr→logcat
  (`pipe`/`dup2` sobre fds propios). Cero dependencias nuevas.
- **`src/builtins.rs`** — el canal de señales del proceso (`signals()`, un *self-pipe* con
  `pipe`/`sigaction`); la adopción del socket de escucha heredado del supervisor de `ray dev`
  (`from_raw_fd` sobre un fd que el padre garantiza, con toma de propiedad única, y `fcntl(F_SETFD,
  FD_CLOEXEC)` inmediato para que los procesos hijos del programa no hereden el listener); la lectura de
  stdin por bytes de `std/io` (M107.2: `poll(2)` + `read(2)` crudos sobre el fd 0, buffers propios
  bien formados que la llamada no retiene); `setsockopt`/`getsockopt` de `SO_KEEPALIVE` y (1.27.66,
  `net.set_recv_buffer`) `SO_RCVBUF`/`SO_SNDBUF` sobre el socket del registro, con `i32` locales del
  tamaño declarado; y el terminal de `std/term` (M107.3:
  `isatty`/`tcgetattr`/`tcsetattr`/`cfmakeraw`/`ioctl(TIOCGWINSZ)`/`atexit` — el `termios` se
  maneja como buffer opaco de 128 bytes, mayor que el de cualquier plataforma soportada, y el
  original solo se lee para restaurar tras publicarse completo). En Windows (M173), lo mismo por
  la Console API declarada a mano: `GetConsoleMode`/`SetConsoleMode` (u32 propios),
  `GetConsoleScreenBufferInfo` y `PeekConsoleInputW` sobre estructuras `repr(C)` propias con el
  layout de wincon.h, `ReadConsoleW`/`ReadFile`/`PeekNamedPipe` sobre buffers propios cuyo tamaño
  viaja en la llamada, y `atexit` del CRT para restaurar los modos. M416 (`time.local_offset_ms`):
  `tzset` + `localtime_r` sobre un `struct tm` propio con el layout común de glibc/musl/bionic/BSD/
  Darwin (los nueve `int` y detrás `tm_gmtoff`/`tm_zone`) y un `time_t` propio; en Windows
  `FileTimeToSystemTime`/`SystemTimeToTzSpecificLocalTime`/`SystemTimeToFileTime` sobre
  `SYSTEMTIME`/`FILETIME` `repr(C)` propios (zona nula = la activa). El binario nativo emite el
  mismo código (`__ray_local_offset_ms`).
- **`src/vm/stop.rs`** — la parada cooperativa de la VM (M330 D1): un *self-pipe* propio
  (`pipe`/`fcntl` no bloqueante + `FD_CLOEXEC` al crearlo; `write` de un octeto y `read` hasta EAGAIN
  sobre esos fds, buffers propios que la llamada no retiene), el mismo patrón que el canal de
  señales. Sin `libc`; sin fd en Windows/wasm.
- **`src/devlink.rs`** — las entradas C de la librería de desarrollo (M330 D2/D5, `ray_dev_start` y
  `ray_dev_link`): `CStr::from_ptr` sobre los C-strings del contrato del shell (NUL-terminated,
  copiados durante la llamada; NULL devuelve 1 o se ignora) y `signal(SIGPIPE, SIG_IGN)` como el
  `ray_start` emitido (un cdylib no pasa por el shim de main de Rust). El enlace en sí es `std::net`
  puro: sin `unsafe`.
- **`src/dev_host.rs`** — la capa de SO de ese supervisor (M172): en unix `dup2`/`pre_exec` para
  pasar el socket al hijo sin rechazar conexiones entre reinicios, `kill(pid, SIGTERM)` al hijo
  propio y el handler de muerte del padre (`signal` + `kill` + `_exit`, async-signal-safe); en
  Windows las llamadas a kernel32 declaradas a mano — Job Object (`CreateJobObjectW` +
  `SetInformationJobObject` con una estructura `repr(C)` a cero salvo el flag, `AssignProcessToJobObject`
  sobre el handle que posee `Child`), `GenerateConsoleCtrlEvent` al grupo del hijo (sin punteros),
  `SetHandleInformation` sobre el listener propio, `OpenProcess(SYNCHRONIZE)`/`WaitForSingleObject`
  con cierre inmediato del handle, y `ExitProcess` desde el hilo del handler de consola. En
  `src/builtins.rs`, la adopción Windows del listener heredado (`from_raw_socket` sobre el valor
  que el padre garantiza, validado con `local_addr` antes de usarlo; si no es un socket vivo se
  `forget` en vez de cerrar un handle ajeno).
- **`src/lib.rs`** — `setrlimit(RLIMIT_NOFILE)` para subir el límite de descriptores del proceso.
- **`src/vm/mod.rs`** — la aserción `Send`/`Sync` sobre la referencia **inmutable** al programa
  compilado (`ProgRef`), compartida entre los hilos worker sin mutación.
- **`src/wasm.rs`** — la ABI de memoria del *playground* (`alloc`/`run`/`dealloc` sobre la memoria
  lineal del módulo), solo en `wasm32`.
- **`crates/ray-runtime/src/fibers.rs`** — el scheduler de fibras del binario nativo: pilas con
  página de guarda y reactor `kqueue`/`epoll`. El cambio de contexto lo hace `corosensei`. En
  Windows x86_64 (M182) el reactor es `WSAPoll` (ws2_32) sobre un buffer propio de `WSAPOLLFD`, la
  tubería de despertar es un socket UDP conectado a sí mismo (`send`/`recv` de un octeto sobre un
  socket propio no-bloqueante) y el sueño fino usa un *waitable timer* (handles propios, cerrados).
  Los SOCKET viajan como i32 (valores pequeños de Winsock).
- **`crates/ray-runtime/src/process.rs`** (M246) — `spawn_detached`: `pre_exec` con `setsid` (async-signal-safe,
  no toca memoria del padre); el hijo queda FUERA de la cancelación estructural a propósito (es la
  única vía por la que un hijo sobrevive al padre, y se llama así para que se vea).
- **`crates/ray-runtime/src/process.rs`, hijo de un pty** (ray-webos #548) — el `pre_exec` del
  hijo de `spawn_pty` llama a `signal(sig, SIG_DFL)` para las señales 1 a 31 y a
  `sigprocmask(SIG_SETMASK, vacío)` (un búfer de ceros de 128 bytes, mayor que cualquier
  `sigset_t` soportado; solo se lee) antes de `setsid` y `ioctl(TIOCSCTTY)`: las cuatro son
  async-signal-safe, no asignan ni toman locks, y corren en el
  hijo entre `fork` y `exec` sin tocar memoria del padre. `signal` se declara con el manejador
  como entero (`SIG_DFL` es 0); sobre `SIGKILL` y `SIGSTOP` falla sin efecto.
- **`crates/ray-runtime/src/ui.rs`, pantalla completa en Linux** (ray-webos #542) — el manejador
  de `window-state-event` lee el `GdkEventWindowState` que GTK entrega (una `repr(C)` con el
  diseño de GDK 3: tipo, ventana, `send_event`, máscara cambiada y estado nuevo) tras comprobar
  que el puntero no es nulo y que la ventana sigue viva; solo lee dos enteros, no guarda el
  puntero.
- **`crates/ray-runtime/src/process.rs`** — `fcntl` variádico, `poll(2)` y `kill` al **grupo** del
  hijo (siempre un grupo creado por nosotros con `process_group(0)`). En Windows (M175): Job Object
  por hijo (`CreateJobObjectW`/`SetInformationJobObject` con estructura `repr(C)` a cero salvo el flag,
  `AssignProcessToJobObject`/`TerminateJobObject` sobre handles propios), `GenerateConsoleCtrlEvent` al
  grupo del hijo, `WaitForSingleObject` sobre el handle que posee `Child`, y `PeekNamedPipe` sobre un
  pipe propio pidiendo solo el contador de octetos.
- **`crates/ray-runtime/src/owner_auth.rs`** (ray-giftcard #566) — `ui.authenticate` en macOS:
  `LAContext` de LocalAuthentication por `objc_msgSend` (el framework se carga con `dlopen` al
  primer uso). El bloque de respuesta es GLOBAL y sin capturas (mismo patrón que `notify.rs`):
  recibe `(BOOL, NSError *)` en una cola del sistema, copia el código y el texto del error
  mientras el objeto vive, y deja el resultado en un hueco protegido por un mutex que la
  llamada espera; una petición a la vez. El contexto y el `NSString` del motivo son objetos
  propios, soltados tras usarlos.
- **`crates/ray-runtime/src/notify.rs`** (M442) — `std/notify` en macOS e iOS (`mod apple`): `objc_msgSend`
  tipado por sitio sobre `UNUserNotificationCenter` (framework cargado con `dlopen`, ruta fija del
  sistema), bloques globales (`_NSConcreteGlobalBlock`) para los manejadores de finalización y un
  condvar que espera su respuesta; solo construye contenido, peticiones y disparadores y encola
  eventos por `ui::push_event`; sin I/O. En **Android** no hay `unsafe` nuevo: cruza a Java por el
  `call_bridge` de M382 (`RayBridge.onRequest`) y el shell contesta por `requestResult`
  (`ui::shell::ray_ui_request_result`, la misma forma que `ray_ui_pick_result`).
- **`crates/ray-runtime/src/media.rs`** (M403) — «Now Playing» y controles del sistema de `std/media` en
  macOS e iOS: `objc_msgSend` tipado por sitio sobre `MPNowPlayingInfoCenter`/`MPRemoteCommandCenter`
  (MediaPlayer.framework, enlazado; mismo patrón que `ui.rs`), una clase ObjC creada en caliente con un
  método por orden (`class_addMethod`, firma `q@:@`), un bloque global (`_NSConcreteGlobalBlock`) que
  devuelve la carátula retenida, y `dispatch_async_f` a la cola principal. Solo toca estado propio
  (`Mutex`) y encola eventos por `ui::push_event`; sin I/O. **Linux** (M404, `mod linux`): MPRIS por
  D-Bus con GIO cargado por `dlopen` (`libgio-2.0.so.0`, patrón GTK de `ui.rs`; sin la lib → `Err`), un
  hilo propio con su `GMainContext`, y solo constructores NO variádicos de GVariant; la carátula se
  escribe en `$XDG_RUNTIME_DIR/raylang-media-<pid>.{png,jpg}` (la única escritura). En **Android** no
  hay `unsafe` nuevo: `std/media` cruza a Java por el `call_bridge` de M382 (`RayBridge.onMedia`). En
  **Windows** (M405, `mod smtc`): `RegisterClassW`/`CreateWindowExW` de una ventana oculta en el hilo 1 y
  `ISystemMediaTransportControlsInterop::GetForWindow` (WinRT por el crate `windows`, features `Media`,
  `Storage_Streams`, `Win32_System_WinRT`); el resto es API segura del crate.
- **`crates/ray-runtime/src/audio.rs`** — la salida PCM de `std/audio` (M145), **sin crates**: el
  pipe + `read`/`close`/`fcntl` variádico del hilo alimentador (M332: y `pthread_set_qos_class_self_np` sobre
  el propio hilo en Apple; M398: `poll(2)` de 20 ms sobre el propio fd para atender `flush`) e `ioctl(FIONREAD)` del drain; en
  macOS **e iOS** (M324: el mismo `mod coreaudio` bajo `cfg(any(macos, ios))`; el shell iOS
  enlaza el framework) las llamadas a **AudioQueue** (AudioToolbox.framework, enlazado — structs
  replicadas del header, el callback solo toca estado propio sincronizado); en Linux **ALSA por `dlopen`** en
  runtime (`transmute` de cada símbolo a la firma del header de ALSA, API estable; M158 añade
  **AAudio por `dlopen`** en Android con el mismo patrón — `libaaudio.so`, API 26+; sin la
  librería → `Err`, jamás un crash). La decisión sin-crates es deliberada: `cpal` habría exigido
  los headers de ALSA en *build* en todo Linux. En Windows (M178), **WASAPI por COM a mano**: vtables
  `repr(C)` transcritas de mmdeviceapi.h/audioclient.h y llamadas por puntero de método sobre objetos
  que poseemos (`CoCreateInstance`/`Activate`/`GetService` los crean, `Release` en orden inverso),
  `WAVEFORMATEX` empaquetado a 1 byte vivo durante `Initialize`, y `GetBuffer`/`ReleaseBuffer` con
  exactamente los frames prestados; `PeekNamedPipe` sobre el pipe propio para `drain`.
  M298: en unix la cola programa→alimentador es un `socketpair` (`socketpair`/`setsockopt`
  declarados a mano; `SO_SNDBUF`/`SO_RCVBUF` acotados a la latencia, `SO_NOSIGPIPE` en macOS).
- **`src/bundle_windows.rs`** — `ray bundle` en Windows (M180): `BeginUpdateResourceW`/`UpdateResourceW`/
  `EndUpdateResourceW` de kernel32 para inyectar icono y VERSIONINFO en el `.exe` recién copiado
  (ruta NUL-terminada y datos vivos durante la sesión; un fallo descarta la sesión sin tocar el
  archivo). Los enteros de tipo/id son `MAKEINTRESOURCE` (el puntero ES el número, por contrato
  de la API). El resto (subsistema PE, PNG, VERSIONINFO) es Rust seguro sobre bytes.
- **`crates/ray-runtime/src/ui.rs`, salida del proceso en Linux** (ray-sublime #512) — `on_exit`
  de glibc registra `leave_before_webkit`, un `extern "C" fn` sin estado que corre las funciones
  apuntadas con `ui::before_exit` (restaurar el terminal, la espera de la traza de audio),
  llama a `fflush(NULL)` y termina con `_exit(código)`: los manejadores de salida registrados
  antes (los de WebKitGTK, que abortaban) no corren. Solo se registra cuando un cierre deja el
  programa sin ventanas, y solo actúa si al salir no hay ninguna abierta.
- **`crates/ray-runtime/src/ui.rs`, «reducir transparencia»** (ray-elements #518) — lecturas
  sin estado de un ajuste del sistema: en macOS,
  `NSWorkspace.accessibilityDisplayShouldReduceTransparency` por `objc_msgSend` y un observador
  de su notificación en la clase del delegado; en iOS, `UIAccessibilityIsReduceTransparencyEnabled`
  (una función C sin argumentos); en Windows, `RegGetValueW` sobre `EnableTransparency`, con un
  búfer `u32` propio y su tamaño. Ninguna guarda punteros.
- **`crates/ray-runtime/src/ui.rs`, vistas dentro de una ventana** (ray-surf #550) — AppKit: un
  `NSBox` y, si la vista lleva página, un `WKWebView` y su delegate, creados por `objc_msgSend`
  en el hilo principal; las tres referencias son nuestras (+1) desde `add_view` hasta
  `remove_view_async`, que además quita observadores y el handler de mensajes antes de
  soltarlas. GTK: símbolos de `GtkOverlay` y de widget por `dlsym` (opcionales: sin ellos la
  ventana no admite vistas); el handler de `get-child-position` se castea al alias de
  `g_signal_connect_data` y escribe en el `GdkRectangle` de salida de la señal; toda orden
  sobre una vista re-chequea el `alive` de su VENTANA, y el `destroy` de la vista saca su marco
  del mapa. Windows: una ventana hija con su propio `WinCtx` (el mismo `Box` en
  `GWLP_USERDATA` que una ventana, liberado en su `WM_DESTROY`); los mapas de marcos y de foco
  guardan HWND como enteros y se consultan solo mientras la vista vive.
- **`crates/ray-runtime/src/ui.rs`, eventos de página** (ray-surf #528) — AppKit: el delegado de
  la ventana es también `WKNavigationDelegate` (referencia débil del webview) y observador KVO
  de `title` y `URL`; los observadores se quitan antes de que el webview muera, por los dos
  caminos de cierre, y un mapa evita quitarlos dos veces. GTK: cuatro señales del webview
  (`load-changed`, `load-failed`, `notify::title`, `notify::uri`) con un contexto en caja por
  señal, liberado por su `GClosureNotify`; dos handlers se castean al alias de
  `g_signal_connect_data` (misma función, otra aridad), y de `GError` solo se lee `code`.
  WebView2: cuatro handlers del crate. Las cadenas del sistema se copian dentro de la llamada.
- **`crates/ray-runtime/src/ui.rs`, texto de atajo de un item** (ray-sublime #511) — GTK:
  `gtk_bin_get_child`/`gtk_container_remove`/`gtk_label_new`/`gtk_label_set_text` y
  `g_object_set_data`/`g_object_get_data` (símbolos opcionales, por `dlsym`) sobre widgets
  recién creados en el hilo del loop; el puntero guardado es un descendiente del propio item.
  AppKit: `NSTextTab`, `NSMutableParagraphStyle` y `NSAttributedString` por `objc_msgSend` en
  el hilo principal, liberados tras entregarlos al item.
- **`crates/ray-runtime/src/ui.rs`, sueltas de archivos** (macOS) — `RayWebView`, una subclase de
  WKWebView creada en caliente que sobrescribe `draggingEntered:`, `draggingUpdated:` y
  `performDragOperation:`; lo que no intercepta lo delega con `objc_msgSendSuper` (casteado por
  sitio a la firma exacta, como `objc_msgSend`). Lee `NSURL` del pasteboard del arrastre, que
  AppKit entrega vivo durante la llamada, en el hilo principal. En Linux, una decena de símbolos
  de GTK/GDK/GLib por `dlsym` con su firma C (`gtk_drag_get_data`, `gtk_selection_data_get_uris`,
  `g_filename_from_uri`…); las cadenas de glib se liberan con `g_free`/`g_strfreev` y el dato de
  usuario de las señales es el id de la ventana, sin memoria propia. En Windows, COM de WebView2
  (`AdditionalObjects`, `ICoreWebView2File::Path`): la ruta es un `PWSTR` que se libera con
  `CoTaskMemFree`.
- **`crates/ray-runtime/src/ui.rs`** — la ventana + webview de `std/ui` (M146), **sin crates**
  (la misma decisión que audio: `wry` exigiría toolchains GTK/WebKit en *build*): el self-pipe de
  la cola de eventos (`pipe`/`read`/`write`/`fcntl` variádico) y, en macOS, **Objective-C a
  mano** — `objc_msgSend` casteado a la firma EXACTA de cada mensaje (arm64: jamás una llamada
  variádica), la clase delegate registrada una vez (`objc_allocateClassPair` tras `OnceLock`) y
  cuyo callback solo toca estado propio sincronizado, y `dispatch_async_f` (libdispatch C plano,
  sin blocks). Los punteros objc viajan como `usize` y SOLO se dereferencian en el hilo
  principal; las ventanas llevan `setReleasedWhenClosed:NO` + retención propia (el use-after-free
  clásico del NSWindow programático) y su liberación es explícita y en main. Frameworks
  AppKit/WebKit/Foundation enlazados con `#[link(kind = "framework")]` — siempre presentes.
  En Linux (M147d), **GTK3 + WebKitGTK por `dlopen`** en runtime (sonames `libgtk-3.so.0` y
  `libwebkit2gtk-4.1.so.0`/`-4.0.so.37`; sin las libs → `Err`, jamás un crash): `transmute` de
  cada símbolo a la firma del header (API C estable, anotado por sitio), `gtk_init_check` (no
  `gtk_init`, que ABORTA sin display), despacho al hilo del loop con `g_idle_add` y un flag
  `alive` por ventana que TODA closure re-chequea antes de tocar punteros (el WM puede destruir
  la ventana por debajo; el contexto del handler `destroy` se libera vía GClosureNotify).
  En Windows (M179/M183) la ventana es Win32 por el crate `windows` (COM de WebView2 por `webview2-com`): el
  estado de cada ventana cuelga de `GWLP_USERDATA` y SOLO se lee en el hilo 1 (también desde el handler
  de `AcceleratorKeyPressed`, que corre ahí); la tabla de aceleradores es propia y se destruye con la
  ventana; `GetKeyState` solo consulta modificadores.
  - M226: el esquema `ray://app/…` (`WKURLSchemeHandler`) sirve la interfaz y los archivos montados **sin socket**: no hay puerto local que otro proceso pueda alcanzar ni permiso de red local en el bundle; los montajes de directorio se canonicalizan y `..` nunca sale de ellos (403 antes de tocar el disco); solo GET/HEAD; sin cabeceras CORS, así que una página de otro origen no puede leer lo servido.
  - Submenús y documentos recientes (ray-daw #453): en macOS, los mismos `objc_msgSend` a firma
    exacta sobre `NSMenu`/`NSMenuItem` (`setSubmenu:`, recorrido recursivo `collect_items` en el
    hilo principal) y `NSDocumentController` (`noteNewRecentDocumentURL:`,
    `clearRecentDocuments:`). En Linux, `gtk_recent_manager_get_default`/`add_item` y
    `g_filename_to_uri`/`g_free` resueltos por `dlsym` y casteados a la firma del header, sobre
    `CString` propias vivas durante la llamada. En Windows, `SHAddToRecentDocs(SHARD_PATHW, …)`
    con un búfer UTF-16 propio terminado en NUL.
- **`crates/ray-runtime/src/keychain.rs`** — el llavero del sistema (`std/keychain`, M266), **sin
  crates**: en macOS e iOS (`target_vendor = "apple"`, el mismo código desde 1.27.117),
  `SecItemAdd`/`SecItemCopyMatching`/`SecItemUpdate`/`SecItemDelete` con
  diccionarios CoreFoundation propios (RAII sobre `CFRelease`, lectura de los estáticos `kSec*`);
  para los secretos protegidos (ray-giftcard #566), además `SecAccessControlCreateWithFlags`
  (la referencia devuelta y su `CFError` se sueltan por el mismo RAII) y las mismas llamadas
  sobre el llavero de protección de datos; `SecItemCopyMatching` bloquea ahí el hilo mientras
  el sistema enseña su diálogo;
  en Linux, `dlopen("libsecret-1.so.0")` + `transmute` de `secret_password_{store,lookup,clear}_sync`
  a sus firmas variádicas (lista de atributos terminada en NULL) y liberación con
  `secret_password_free`/`g_error_free`; en Windows, `CredWriteW`/`CredReadW`/`CredDeleteW` sobre un
  `CREDENTIALW` propio y `CredFree` del buffer devuelto. Todos los buffers viven durante la llamada.
- **`crates/ray-runtime/src/audio.rs`, entrada** (M463) — `audio.open_input`: un `socketpair` de
  datagramas con `setsockopt`/`fcntl` sobre fds propios; en macOS e iOS, `AudioQueueNewInput` con un
  callback que solo lee el búfer que AudioQueue le entrega (longitud `mAudioDataByteSize`) y escribe
  en su extremo no bloqueante; el estado del callback es un `Arc` filtrado como `user_data` que un
  hilo vigilante recupera tras `AudioQueueStop`/`Dispose` inmediatos (ya sin callbacks), y que
  detecta el cierre del programa con `getpeername` sobre el fd propio. M465 añade las fuentes de
  Linux (`snd_pcm_readi` de ALSA por `dlopen`, sobre un búfer propio del tamaño pedido), Android
  (`AAudioStream_read`, ídem) y Windows (WASAPI por COM a mano: `IAudioCaptureClient::GetBuffer`
  presta un tramo que se copia y se devuelve con `ReleaseBuffer`). En Windows el pipe es uno
  **con nombre** en modo mensaje (`\\.\pipe\ray-audio-in-<pid>-<n>`, una sola instancia con
  `FILE_FLAG_FIRST_PIPE_INSTANCE` y `PIPE_REJECT_REMOTE_CLIENTS`): el propio proceso abre el
  único extremo cliente en el acto, así que ningún otro proceso puede conectarse a él.
- **`crates/ray-runtime/src/audio.rs`, baja latencia** (M469, solo macOS) — el AudioUnit de la HAL
  (`AudioComponentInstanceNew`, `AudioUnitSetProperty` con valores propios del tamaño declarado):
  el callback de render copia del anillo al búfer que CoreAudio presta (`mDataByteSize` acota la
  copia) y el de entrada pide los frames con `AudioUnitRender` sobre un búfer propio; el estado
  de ambos es un `Arc` filtrado que se recupera tras `AudioOutputUnitStop` + `Uninitialize` (ya
  sin callbacks). `AudioObjectSetPropertyData` cambia el tamaño del búfer de E/S del dispositivo
  para este proceso.
- **`crates/ray-runtime/src/audio.rs`, sesión y vigilancia** (1.27.104; pepa #346, ray-daw
  #441/#442) — `duck_others` en iOS manda cuatro mensajes a `AVAudioSession` por `objc_msgSend`
  (`sharedInstance`, `category`, `categoryOptions`, `setCategory:withOptions:error:`,
  `setActive:error:`), cada uno con la firma de su cabecera y tras comprobar que la clase existe;
  no se guarda ningún puntero entre llamadas. La vigilancia de dispositivos pregunta si el lector
  sigue vivo con `getpeername` (macOS/iOS, búfer propio de 128 octetos) o `poll` con plazo 0
  (Linux/Android). La espera de la traza se registra con `atexit` de la libc: un `extern "C" fn`
  sin estado que solo duerme y lee un contador atómico.
- **`crates/ray-runtime/src/audio.rs`, dispositivos** (M468) — `audio.devices()`: en macOS, la HAL
  de CoreAudio (`AudioObjectGetPropertyData` sobre búferes propios del tamaño que la propia API
  dice, alineados a 8; los `CFString` devueltos se sueltan); en Linux, `snd_device_name_hint` (las
  cadenas son de alsa-lib y se liberan con `free`) y un `snd_pcm_open` sin bloquear para
  preguntar los canales; en Windows, `IMMDeviceCollection` e `IPropertyStore` por COM a mano (las
  cadenas y el formato de mezcla se liberan con `CoTaskMemFree`, el `PROPVARIANT` con
  `PropVariantClear`); en Android, una petición al shell (`AudioManager`).
- **`crates/ray-runtime/src/midi.rs`, Linux y Windows** (M466) — en Linux, `dlopen("libasound.so.2")`
  y `transmute` de una treintena de `snd_seq_*`/`snd_midi_event_*` a sus firmas (API estable de
  alsa-lib); cada puerto es un cliente del secuenciador usado por un solo hilo; `snd_seq_event_t`
  se transcribe como un struct de 28 octetos y solo se leen eventos que alsa-lib entrega, o se
  envían los que su codificador rellena. Se instala un manejador de errores mudo
  (`snd_lib_error_set_handler`), global al proceso. En Windows, `winmm.dll` enlazada: el callback
  de `midiInOpen` recibe un `Arc` filtrado que el hilo vigilante recupera tras `midiInClose` (ya
  sin callbacks); el búfer de SysEx es memoria propia prestada con `midiInAddBuffer` y recuperada
  con `midiInReset` antes de soltarla.
- **`crates/ray-runtime/src/midi.rs`, Android** (M467) — sin API nativa de MIDI: cada puerto es un
  `socketpair` (`SOCK_SEQPACKET`) que un hilo propio alimenta con lo que contesta el shell
  (`RayMidi.java`); el `unsafe` es solo libc (`socketpair`, `setsockopt`, `fcntl`, `poll`, `send`,
  `read`, `close`) sobre descriptores y búferes propios, y un `from_raw_fd` del extremo que se
  entrega al programa (que pasa a ser su dueño).
- **`crates/ray-runtime/src/midi.rs`** (M464) — `std/midi` sobre **CoreMIDI** (macOS e iOS; el
  framework se enlaza, **sin crates**): `MIDIClientCreate` en un hilo propio que se queda en
  `CFRunLoopRun`; los puertos y extremos virtuales son `UInt32` opacos que creamos y desmontamos
  (`MIDIPortDispose`/`MIDIEndpointDispose`); el callback de lectura recorre la `MIDIPacketList`
  que CoreMIDI entrega con lecturas **no alineadas** (`read_unaligned`: la struct va empaquetada a
  4) y avanza como `MIDIPacketNext` (alineado a 4 en arm64); su `refCon` es un `Arc` filtrado que
  el barrendero suelta solo después de desmontar el puerto; las listas de envío se construyen en
  un `Vec` propio con la misma disposición. `CFString` creados y liberados por nosotros
  (`CFStringCreateWithBytes`/`CFRelease`), `mach_absolute_time`/`mach_timebase_info` para la marca
  de tiempo, y `socketpair`/`setsockopt`/`fcntl`/`getpeername`/`read`/`write`/`close` sobre fds
  propios. Fuera de Apple el módulo no tiene `unsafe`: toda operación da `Err`.
- **`crates/ray-runtime/src/locale.rs`** — los idiomas del sistema (`std/locale`, M458), **sin
  crates**: en macOS e iOS, `CFLocaleCopyPreferredLanguages` y la copia de cada `CFString` a un
  búfer del tamaño que CoreFoundation pide (el arreglo se libera con `CFRelease`); en Android,
  `__system_property_get` sobre un búfer de `PROP_VALUE_MAX`; en Windows,
  `GetUserPreferredUILanguages` en dos llamadas (tamaño, luego datos). Solo lectura, sin
  punteros que sobrevivan a la llamada. El transpilador pega este mismo archivo en el binario
  nativo.
- **`src/transpile/`** — el mismo tipo de código, pero **emitido** dentro del binario nativo
  generado (FFI, poller, fibras, procesos). Se audita en la plantilla, que es única.

## Qué cuenta como vulnerabilidad

**Sí** son vulnerabilidades a reportar:

- Corrupción de memoria, *use-after-free* o UB alcanzable **sin usar FFI** (desde raylang puro).
- Un *panic*/ICE de Rust (crash del proceso) provocado por **una entrada al compilador o un programa
  válido** (el compilador debe dar un error limpio, no morir).
- Un **escape del confinamiento** de la VM (`--fuel`/`--heap`): un programa que los burla y cuelga
  o agota la memoria del anfitrión.
- Verificación de supply-chain rota: un hash del lockfile que no detecta una manipulación, o una
  firma que no casa con el dueño y aun así resuelve.
- Un fallo en la verificación de certificados TLS del cliente HTTP/red.
- Una **divergencia entre motores** con impacto de seguridad: que el binario nativo o el
  intérprete permitan algo que la VM impide (o al revés) en cualquiera de las garantías de arriba.
- Un módulo de la stdlib o de un paquete oficial (`net`, `web`, `db`, `rpc`) que derive un
  **secreto** (token, id de sesión, nonce, sal, clave) de `std/random` en vez del CSPRNG, o que
  acepte **entrada externa sin tope** (profundidad, tamaño descomprimido, cabeceras) de forma que
  un cuerpo pequeño agote la pila o la memoria.

**No** son vulnerabilidades (comportamiento por diseño, documentado):

- Que un programa que **declara y usa FFI** haga algo inseguro — es la frontera insegura por definición.
- Que un programa pase entrada no confiable a `sh -c` vía `std/process`: el argv es tipado
  precisamente para que eso sea una decisión visible de quien la escribe.
- Que `ray dev` ejecute el comando `[frontend] dev` del `ray.toml` del proyecto, que una
  dependencia `path:` compile archivos fuera del directorio del proyecto, o que un programa bajo
  `ray mcp` tenga acceso al disco y la red del usuario: las tres son decisiones de confianza
  documentadas arriba («Herramientas de desarrollo»).
- Que un **binario nativo** no respete `--fuel`/`--heap`, o que `--fast` no detecte desbordamientos.
- Que la criptografía **pura en raylang** (`examples/`, material de demostración, y los módulos
  LEGADOS `std/crypto/{md5,aes,des}` de M194) no sea de tiempo constante — por eso `std/crypto` se
  apoya en `ring`. Los legados existen para hablar con protocolos que los exigen (VNC, Apple Remote
  Desktop, Kerberos, digest auth); su documentación lo dice en la primera línea y no deben usarse
  para diseñar nada nuevo.
- Que un secreto en memoria **no se pueda borrar de forma garantizada** (zeroización). Los strings
  y bytes de raylang son inmutables y viven en un heap con GC: no hay forma de sobreescribir sus
  octetos ni de controlar cuándo se liberan, y el GC puede haberlos copiado. Es una **decisión de
  diseño consciente** (confirmada en el dogfood de raypass, ago 2026): el modelo de amenaza de
  raylang no incluye a un atacante leyendo la memoria del propio proceso — quien lo necesite
  (HSM-grade) debe mantener el secreto fuera del proceso o tras FFI con memoria propia.
- Que un programa mal escrito produzca un resultado incorrecto sin violar las garantías del runtime.

## Alcance

raylang es obra de un solo mantenedor: las garantías de arriba son reales y se verifican en CI en
cada cambio, pero el proyecto **no ha pasado una auditoría externa**. Evalúalo con ese contexto
antes de ponerlo en un sistema crítico. La corrección de una vulnerabilidad confirmada se prioriza
sobre el trabajo de features.
