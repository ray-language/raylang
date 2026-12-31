# Changelog

Todas las versiones notables de raylang. El formato sigue el espíritu de
[Keep a Changelog](https://keepachangelog.com/) y el versionado es
[SemVer](https://semver.org/) (la versión del lenguaje y la de la stdlib van juntas; ver `SPEC.md` §12).

## Sin publicar

- **`std/json` escapa los textos largos por tramos** (ray-sublime #635). Serializar un texto de
  23 MB tardaba ~900 ms y ocupaba 2,3 GB; ahora ~100 ms y 0,4 GB, con los mismos bytes de
  salida. En la VM, un texto de 4,6 MB pasa de 1,2 s a 65 ms. Los textos cortos no cambian.

- **`ray release` y `std/update` conservan el permiso de ejecución de los programas auxiliares**
  (ray-daw #622). Un ejecutable fuera de `Contents/MacOS` —por ejemplo en
  `Contents/Frameworks`— salía sin permiso de ejecución en el zip, y `update.apply` lo
  instalaba sin él aunque el zip lo trajera. Ahora el zip lleva el permiso que el archivo tiene
  en el bundle y la instalación respeta el que el zip registra. `zip.Entry` tiene un campo
  nuevo, `mode`.

- **Binario nativo: un parámetro llamado `_` ya compila** (ray-daw #636). `fn quiet(_: int)`
  pasaba `ray check` y corría en la VM, pero `ray build --native` terminaba en un error de
  cargo.

- **Binario nativo: canales y actores entre hilos, más rápidos.** El cerrojo de un canal ya no
  manda al núcleo a quien lo encuentra tomado (reintenta unos nanosegundos antes), y quien
  espera una respuesta gira un instante antes de dormirse. Un productor y un consumidor en
  workers distintos pasan 3 M de mensajes en 250 ms en vez de 407 (en Linux, 290 en vez de
  790); pedir/responder a un actor, de 128 a 86 ms (Linux: 300 → 130); un actor por shard, la
  mitad. `RAYLANG_CHAN_SPIN=0` apaga el giro.
- **Binario nativo: `spawn` seguido de `join` ya no cruza de hilo.** Si la tarea que se espera
  aún no ha arrancado, corre en el worker de quien la espera. 20 000 `spawn` + `join` seguidos
  bajan de 32 a 15 ms en macOS y de 340 a 29 ms en Linux.
- **Binario nativo: una tarea no ocupa pila hasta que arranca.** Lanzar mil tareas y esperarlas
  después ya no reserva mil pilas a la vez: con un solo worker, 300 000 tareas pasan de 0,81 s y
  20 MB a 0,07 s y 3,4 MB.

- **Binario nativo: contar palabras con `split` y `add_to` va un 40 % más rápido.** En
  `for w in s.split(sep) { m.add_to(w, 1); }` cada palabra creaba un string nuevo aunque solo
  sirviera de clave. Ahora se usa el trozo del string original y solo se crea la clave la primera
  vez que aparece. El banco `wordcount` pasa de 38 a 23 ms (Rust 21, Go 40).
- **Binario nativo: canales más baratos cuando nadie espera.** `send` y `recv` ya no recorren la
  lista de esperas si no hay nadie aparcado en el canal. Un actor por shard gana un 18 %
  (`actor_shard` 1074 → 880 ms), y 3 M de mensajes en un mismo worker bajan de 80 a 50 ms.

## 1.27.140 — 2026-12-24

- **`std/update`: `download` ya baja artefactos grandes** (ray-daw #617). Juntaba el cuerpo en
  memoria trozo a trozo, copiándolo entero cada vez, bajo un plazo de 60 s para toda la
  descarga: un artefacto de 237 MB acababa siempre en `update: read timeout`. Ahora lo escribe
  en disco según llega y calcula el sha256 a la vez, y el plazo es de inactividad: 60 s sin
  recibir nada. Ese artefacto baja y verifica en ~5 s, lo mismo que `curl`, con 11 MB de memoria
  en un binario nativo. Además, una conexión que se corta antes del `Content-Length` es un
  error que dice cuánto llegó (`update: connection closed after N of M bytes`), y una descarga
  fallida no deja su directorio temporal. `http_get` comparte el plazo de inactividad.
- **`std/math`: funciones hiperbólicas** (ray-daw #616). `math.sinh`, `math.cosh`, `math.tanh` y
  sus inversas `math.asinh`, `math.acosh`, `math.atanh`, en la VM, el intérprete y el binario
  nativo. `tanh` satura en ±1 sin desbordar (escrita a mano desde `exp` había que recortarla),
  y fuera de dominio (`acosh(x < 1)`, `atanh(|x| > 1)`) dan NaN, como el resto del módulo.
- **`ray mcp`: `native: true` en `ray_run` y `ray_test`, y `ray_check` dice lo que cambia**
  (raycourier #601). Con `native: true` la tool compila el programa a binario nativo y corre
  ese —lo que se distribuye—, para ver lo que en la VM no se ve. Ahí no hay fuel ni tope de
  heap: acota el plazo (300 s de build, 10 s de ejecución), que al vencer para el proceso y sus
  hijos; `RAYLANG_MCP_NATIVE=0` lo niega. `ray_check` se anuncia con `destructiveHint: false` e
  `idempotentHint: true` (con una ruta puede descargar dependencias, nada más), así que un
  cliente como `agent` ya no la trata como ejecución. `ray_run` y `ray_test` siguen sin pista:
  el programa tiene el disco y la red del usuario.

## 1.27.139 — 2026-12-22

- **`db/sqlite`: una consulta ya no para al resto del programa** (ray-sublime #582). Una
  consulta corría con el registro interno de handles tomado, así que mientras duraba no
  avanzaba ninguna otra consulta —ni en otra conexión— ni nadie que abriera o cerrara un
  archivo, un socket o una base. Ahora la conexión sale del registro mientras corre su
  consulta. Medido en un binario nativo: 16 consultas de 1,1 s en 16 conexiones pasan de 17,5 s
  (en serie) a 3,6 s, y con una consulta larga en curso se frenan 4 de 24 fibras ajenas en vez
  de las 24. En la VM, de 19,7 s a 3,8 s. Las consultas cortas cuestan lo mismo. Dos fibras
  sobre la MISMA conexión siguen turnándose, y la fibra que hace la consulta sigue ocupando su
  hilo hasta que SQLite vuelve, salvo con el interruptor de abajo.
- **`sqlite.offload(c, true)`: las consultas de una conexión, fuera del hilo** (ray-sublime
  #582, paquete `db` 0.14.0). Con él encendido, en un binario nativo cada llamada de esa
  conexión corre en el pool de bloqueantes y la fibra se aparca, como `process.run`. Una
  consulta de segundos ya no frena a ninguna otra fibra, ni con un solo hilo (medido: 0 de 48
  fibras frenadas, frente a 8 de 48 sin él y 48 de 48 con un hilo). Cuesta un salto de hilo
  por llamada —una consulta corta pasa de ~1 µs a 5–10 µs—, así que está apagado por defecto:
  es para la conexión que corre SQL que no controlas o consultas que sabes largas. En la VM no
  cambia nada.

- **`audio.set_sample_rate(device, sample_rate)`** (ray-daw #612): fija la frecuencia nominal de
  un dispositivo de audio y devuelve la que quedó, como hace un DAW al abrirlo. Sirve para que la
  baja latencia no se pierda cuando otra app deja el dispositivo a otra frecuencia (a 44,1 kHz un
  programa a 48 kHz pasaba a bloques de ~11 ms). Es el ajuste del sistema: lo comparten las
  demás apps y se queda puesto. Solo macOS; en los demás sistemas devuelve `Err`. De paso,
  `audio.next_change` avisa también cuando cambia la frecuencia de un dispositivo, así que el
  programa ya no tiene que sondear `audio.devices()` para enterarse.
- **Nativo: una clausura local capturada por `spawn` ya compila** (ray-sublime #584).
  `let later = fn(text: string) -> unit { send(ch, text); }; spawn(fn() -> unit { later("hi"); });`
  funcionaba en la VM y en el binario nativo dejaba la función como stub, que abortaba al pasar
  por ahí. Ahora el binario hace lo mismo que la VM: la clausura se vuelve a construir dentro de
  la fibra y cruza lo que captura. Vale para `spawn`, `spawn_local` y `spawn_isolated`, y para
  una clausura guardada que se pasa a un parámetro que cruza de fibra. Siguen fuera, con el
  mismo aviso de antes: una función guardada en un `var`, la que devuelve una llamada, y la
  clausura cuyas capturas se redeclaran antes del `spawn`.
- **`--project <dir>`: di qué proyecto usa un comando** (ray-sublime #580).
  `ray run --project server server/sqlite.ray` usa el `ray.toml` de `server/` y sus
  dependencias, estés en la carpeta que estés. Sin el flag manda el `ray.toml` de encima del
  directorio actual, así que un editor que lanzaba el archivo de un proyecto anidado desde otra
  carpeta recibía `module 'db/sqlite' not found`. Vale en `run`, `build`, `check`, `test`, `dev`,
  `profile`, `bundle` y `doc`, y va antes del archivo. La regla por defecto no cambia.

- **`ui.print` y `ui.context_menu_items`, también en Linux y Windows** (ray-minutauro #613,
  ray-sublime #615). `ui.print(h)` abre el diálogo de impresión de GTK en Linux y la vista previa
  de impresión de WebView2 en Windows. `ui.context_menu_items(h, items)` añade tus elementos al
  final del menú contextual del webview, con submenús, marcas y elementos deshabilitados. En las
  dos salieron en la 1.27.138 solo para macOS y daban `Err` en el resto.

- **Linux y Windows: el menú contextual del webview ya no ofrece «Reload»** (ray-sublime #614).
  Tampoco «Back», «Forward» ni, en Linux, «Stop»: recargaban o cambiaban la página entera de la
  app. El resto del menú (copiar, pegar, «Inspect Element» con devtools) sigue igual. En macOS
  ya era así desde la 1.27.138.
- **`std/collections/heap`: una cola de prioridad en la biblioteca estándar** (rayvec #607).
  `Heap<T>` es un montículo binario con comparador: `heap.new(fn(a: int, b: int) -> bool { a < b })`
  da uno de mínimos y con `>` uno de máximos. Tiene `push`, `pop`, `peek`, `replace_top` (cambia
  la cima en una sola criba, el paso de un top-k acotado), `from_array` en O(n), `into_sorted`,
  `len`, `is_empty` y `clear`. Sirve para un planificador por fecha, Dijkstra o los k mejores
  sin ordenar todo; igual en la VM, el intérprete y el binario nativo.

## 1.27.138 — 2026-12-21

- **`ui.print(h)`: el diálogo de impresión del sistema para la página de una ventana**
  (ray-minutauro #613, macOS). Abre la hoja de impresión, con «Guardar como PDF», sobre la
  ventana o sobre una vista con página. El `window.print()` de la página, que en la ventana
  nativa no hacía nada, abre ahora el mismo diálogo. En Linux, Windows y el teléfono `ui.print`
  da `Err` por ahora.

- **`ui.context_menu_items(h, items)`: elementos de la app en el menú contextual del sistema**
  (ray-sublime #615, macOS). Añade tus elementos al final del menú propio del webview, el que
  trae Look Up, Translate, Writing Tools y Services, en vez de sustituirlo por uno tuyo. La
  elección llega como el evento `"menu"`. En Linux, Windows y el teléfono da `Err` por ahora.

- **Documentación de `std/audio`**: la referencia dice que una entrada de baja latencia cae a
  bloques del ciclo del dispositivo cuando este va a otra frecuencia que la pedida (ray-daw #612).

- **`d.get(i)` sobre un `Deque` ya no choca con el `get` de `Map`** (rayq #605). Una llamada en
  estilo método cuyo nombre coincide con una función del prelude que no admite al receptor
  resuelve ahora a la función pública del módulo que declara el tipo (`deque.get`), como ya
  hacían `push_back` y `peek_front`. Antes era un error de tipos. SPEC §6.3.

- **Binario nativo: un `match` sobre un enum cuyo payload es un `Map` o un arreglo ya tipa**
  (rayq #604). `match (j) { Json.JObject(m) => m.keys(), _ => [] }` dejaba la función como un
  stub (`could not infer the type of the match`), y con `--no-stubs` el build se negaba; en la
  VM corría bien.

- **macOS: el menú contextual del webview ya no ofrece «Reload»** (ray-sublime #614). El clic
  derecho sobre una zona de la página sin menú propio abría el menú de WebKit con «Reload» (y
  «Back» y «Forward» si había historial), que recargaba la página entera de la app y descartaba
  su estado. Esos tres elementos se quitan; el resto del menú del sistema (texto, Look Up,
  Translate, Services) y «Inspect Element» con devtools siguen igual. Windows y Linux no cambian.

- **`audio.underruns(h)`: los cortes de una salida, como valor** (ray-daw #611). Dice cuántas
  veces se quedó la salida sin datos desde que se abrió, para que un test exija 0 sin leer
  stderr. Lo cuentan el sumidero de pruebas (`RAY_AUDIO_SINK=null`) y macOS/iOS; en Linux,
  Android y Windows da `Err`. Además, con `RAY_AUDIO_TRACE=1` el sumidero de pruebas imprime al
  cerrar su línea `underruns N` (antes no imprimía nada), y la referencia dice qué backends
  trazan.

## 1.27.137 — 2026-12-16

- **Binario nativo: interpolar enteros y buscar en textos cortos es más rápido**: una cadena con
  `${n}` (o `+ to_string(n)`) ya no pasa por el formateador general de Rust, y `index_of` con una
  aguja de varios caracteres sobre un texto de hasta 256 bytes barre directo. En el banco:
  `jsonserialize` de 27.7 a 14.0 ms, `jsondeserialize` de 64.1 a 42.2, `logparse` de 18.9 a 14.4,
  `regex` de 57.6 a 50.7 (PERFORMANCE §34). Mismo texto de salida; no cambia ningún comportamiento.

- **Binario nativo: `sort_by` y `sort_by_key` más rápidos**: el orden por comparador corre como el
  mismo merge estable de siempre, pero sin un préstamo y un `push` por elemento. Ordenar 300 000
  structs dos veces baja de 168.8 a 146.6 ms y de 48 a 44 MB (PERFORMANCE §35). Mismas
  comparaciones en el mismo orden que la VM, también con un comparador que no sea un orden estricto.

- **Binario nativo: `spawn` + `join` con varios workers, la mitad de tiempo**: las pilas de fibra
  recicladas pasaban todas por un mismo cerrojo; ahora cada worker tiene su caché y va a la común
  por lotes. 100 000 `spawn` + `join` bajan de 111 a 55 ms, y el sondeo `chan` de 255 a 187, con
  2,6 MB más de pico (PERFORMANCE §36). `RAYLANG_STACK_CACHE` sigue fijando la caché común.

- **Binario nativo: recorrer un arreglo de structs tocando sus campos es más rápido**: en
  `for p in xs`, si el cuerpo solo lee y escribe campos de `p`, cada struct se toma una vez por
  vuelta en vez de una por campo. Actualizar 1000 partículas 3000 veces baja de 4.08 a 2.91 ms
  (PERFORMANCE §37). Mismo resultado que la VM.

- **Binario nativo: `for c in s.chars()` no construye el arreglo de caracteres**: recorre el
  string directo. Escanear 40 000 veces una línea de 104 caracteres baja de 7.40 a 3.35 ms
  (PERFORMANCE §38). `xs.len()` y `xs.pop()` sobre un arreglo local tampoco clonan ya su
  referencia.

## 1.27.136 — 2026-12-16

- **VM: entre un 7 % y un 50 % más rápida en cómputo**: las instrucciones más frecuentes
  (locales, aritmética, guardas, llamadas directas y retornos, campos, variantes, índices de
  arreglo y construcción de structs) corren en un bucle rápido aparte del despacho general.
  `loopsum` baja de 358 a 180 ms, `fibrec` de 708 a 409, `sortnums` de 103 a 61, `treealloc`
  de 482 a 334, `regex` de 245 a 208 (PERFORMANCE §32). No cambia ningún comportamiento: los
  errores salen con el mismo mensaje, posición y traza.

- **VM: las expresiones aritméticas anidadas no pasan por la pila**: `acc = (acc + i * i) % m`
  se compila a tres instrucciones con temporales en vez de cinco con idas y vueltas a la pila
  de operandos. `loopsum` baja otro 28 % (184 → 132 ms; 358 antes de los dos cambios). Mismo
  resultado y mismos errores (PERFORMANCE §33).

- **VM: recupera parte de lo que perdió en la 1.27.112**: los callbacks de la FFI dejaron
  dentro del bucle de despacho un código que, con las versiones recientes de Rust con que se
  compilan las releases, frenaba todos los programas entre un 7 % y un 14 %. Fuera de línea,
  `loopsum` baja de 378 a 339 ms, `sortnums` de 111 a 102 y `fibrec` de 736 a 692 (medido con
  Rust 1.100.1). No cambia ningún comportamiento.

- **Documentación de `std/media` y `[ios] audio_session`** (rayround #610): con
  `audio_session = "playback_mix"` iOS deja «Now Playing» y los controles de la pantalla de
  bloqueo a la otra app que esté sonando; hay que elegir entre mezclar con su música y tener
  los controles. Lo dicen ahora `std/media`, `audio.duck_others`, REFERENCE, MANUAL y el handbook.

- **Binario nativo en macOS: arranca como antes de la 1.27.99**: desde esa versión todo
  programa compilado con `ray build --native` cargaba CoreFoundation al arrancar, usara o no
  `std/locale`. Un programa vacío pasaba de 1.75 ms y 3.3 MB a 2.57 ms y 7.6 MB; vuelve a
  1.75 ms y 3.3 MB. El programa que usa `std/locale` sigue enlazando el framework.

## 1.27.135 — 2026-12-14

- **`std/update`: `cleanup()` ya no recorre la carpeta del binario ni sale de ella** (ray-daw
  #590): buscaba `*.old` por todo el árbol bajo la raíz y seguía los enlaces simbólicos. Con el
  binario en una carpeta de trabajo que tenía un enlace a `/Applications` tardó 100 s en
  arrancar, y habría borrado cualquier `*.old` que encontrara allí. Ahora, en macOS y Linux
  solo borra `<root>.old` (lo único que `apply` deja) y vuelve al instante; en Windows sigue
  borrando los `<archivo>.old` de la raíz, pero solo los que están junto a su `<archivo>`, y
  nunca cruza un enlace ni una unión. La documentación dice qué es `<root>` para un binario
  suelto: la carpeta donde está.
- **`std/time`: los instantes anteriores a 1970 dan fechas anteriores a 1970** (ray-minutauro
  #587): `from_epoch_millis` con un instante negativo devolvía el 1 de enero de 1970 con campos
  negativos, y `to_local(0)` en una zona al oeste de Greenwich decía «hora −3». La división
  va ahora hacia −∞: `from_epoch_millis(-1)` es 1969-12-31 23:59:59, con su día de la semana, y
  `to_epoch_millis` la devuelve al mismo instante. `parse_iso8601` sigue rechazando fechas
  anteriores a 1970.
- **`r.0.1` sobre una tupla anidada compila** (ray-minutauro #588): era un error de sintaxis
  porque el lexer leía `0.1` como un flotante. Tras el `.` de un acceso a campo, los dígitos
  son un índice de tupla; `t.0.1.0` y `"${t.0.1}"` también valen.
- **El error de tipo de un receptor nombra al receptor** (ray-sublime #586): `args.index_of("x")`
  sobre un `[string]` decía `argument 1 of 'index_of': expected string, got [string]`, que
  parecía culpar a `"x"`. Ahora dice `receiver of 'index_of': …`. La llamada con paréntesis,
  `index_of(args, "x")`, sigue diciendo `argument 1`.
- **`ray test` avisa de las pruebas que no corrió** (ray-daw #591): un módulo de `src/` con
  `@test` que la entrada no importa no se carga, y sus pruebas no corren; el resumen decía
  «all passed» sin mencionarlo. Ahora sale un `warning:` con el archivo y cómo correrlo. El
  código de salida no cambia. La referencia decía «cualquier módulo del proyecto»; dice ahora
  «los que la entrada alcanza».
- **`process.Proc` documenta sus campos** (ray-sublime #592): `child` es un identificador interno,
  no el PID; el PID es `proc.pid()`.
- **`std/regex`: `\b` y `\B` son el límite de palabra** (raymodelgate #594): el motor propio
  leía `\b` como la letra «b», sin error, así que `\bAKIA[0-9A-Z]{16}\b` no casaba nunca (un
  filtro de secretos que dejaba pasar las claves). Ahora es el límite de palabra, con las
  mismas letras de palabra que `\w` (ASCII), en el motor de raylang y en el acelerado.
  **Cambio de comportamiento**: una letra o un `0` escapados que el motor no conoce (`\q`,
  `\x41`, `\0`, y `\b` dentro de una clase) eran el carácter literal y ahora `compile` da
  `Err`; un patrón que usara `\b` para decir «b» deja de casar. La puntuación escapada
  (`\.`, `\-`, `\/`) sigue siendo el carácter literal. De paso, `find`/`find_all`/`replace_all`
  del motor de raylang seguían buscando solo mientras quedaban hilos vivos; con una aserción
  a mitad del patrón ahora siguen hasta el final del texto.
- **Nativo: un `var` capturado por `spawn` compila** (raymodelgate #593): un `var` entero,
  flotante, booleano o carácter que un `spawn` leía o escribía daba el error E0277 de rustc.
  La tarea recibe una copia del valor del momento del `spawn`, como en la VM.
- **Nativo: una función propia puede llamarse `write`** (rayeval #596): en un programa con
  `signals()` o `std/process` chocaba con la `write` de libc del runtime (E0428 de rustc, y
  `ray check --native` no lo veía). Lo mismo para `read`, `pipe` y `signal`.
- **Paquete `net` 0.18.4 (solo documentación)** (rayeval #597): `serve_on` y `serve_raw_on`
  dicen que imprimen `listening on port N` por stdout, y que la forma silenciosa es
  `serve_options_on(listener, options().quiet(), …)`.

## 1.27.134 — 2026-12-11

- **Paquete `db` 0.13.0 — `query_rows` da el tipo de cada columna** (ray-sublime #585): `Rows`
  gana `types: [string]`, en el orden de `columns`: el nombre del tipo como lo da el motor
  (`int4`, `numeric`, `timestamptz` en PostgreSQL; `int`, `bigint unsigned`, `decimal`,
  `varchar`, `datetime` en MySQL), para la cabecera de una tabla y para alinear y ordenar.
  `""` en `db/sqlite` y en un tipo de PostgreSQL que no es integrado. Quien construía un
  `Rows` a mano tiene que añadir el campo; leer `columns` y `rows` no cambia.
- **`std/ui`, macOS — evento `"fullscreen_starting"`** (ray-sublime #576): avisa cuando la
  ventana EMPIEZA a entrar o a salir de pantalla completa (`tag` `"true"`/`"false"`, el estado
  al que va), unos 650 ms antes del `"fullscreen"` del final. Los semáforos de una ventana
  `full_content` vuelven desde el primer fotograma de la salida, así que la página que les
  deja sitio se recoloca aquí. Si el sistema abandona la transición llega otro con el `tag`
  contrario. El evento `"fullscreen"` no cambia.
- **`std/ui` — `system_appearance()`** (ray-sublime #577): `"light"` o `"dark"`, la apariencia
  del sistema en macOS, Windows y Linux. Se puede preguntar ANTES de abrir una ventana, para
  que el primer frame y la barra de título salgan con el esquema que toca (la página solo lo
  sabe cuando ya cargó). Cuando el usuario la cambia con la app abierta llega el evento
  `"appearance"` (`tag` `"light"`/`"dark"`). En iOS y Android, siempre `"light"`.

- **`std/ui`, Linux — la marca de un item de menú es del programa, como en macOS y Windows**
  (ray-sublime #575): un clic en un item con marca la invertía en pantalla (lo hace GTK) sin
  que el programa lo hubiera pedido, y la siguiente llamada a `set_menu_item` sobre otro item
  la «devolvía». Ahora un clic solo emite el evento `"menu"`, en las tres plataformas; la
  marca cambia cuando el programa llama a `set_menu_item`. Quien ya la fijaba en respuesta al
  evento no nota nada.
- **Documentado** (ray-sublime #578, #580, #582): `set_menu_item` alcanza los items de dentro
  de un submenú, a cualquier profundidad; qué proyecto usa `ray run <archivo>` cuando el
  archivo es de un proyecto anidado (MANUAL y `llms.txt`; la regla ya estaba en REFERENCE); y
  que una consulta larga de `db/sqlite` retiene su hilo del scheduler en vez de aparcar la
  fibra (paquete `db` 0.12.2, solo documentación).

## 1.27.133 — 2026-12-11

- **TLS en la VM — una escritura ya no se queda en cola esperando una lectura**: tras
  `net.tls_connect` o `net.tls_upgrade`, `socket_write` devolvía `Ok` con el texto en cola y el
  handshake solo avanzaba en una lectura; un programa que escribía y no leía (un emisor de
  registros o de métricas) no entregaba nada bajo `ray run`, por mucho que esperase. Ahora la
  escritura completa el handshake antes de escribir, como el binario nativo. Contra un servidor
  que calla, el `"read timeout"` lo devuelve esa escritura (antes, la lectura siguiente), y el
  plazo es de la llamada entera: un servidor que gotea octetos no lo renueva.
  Ojo: cerrar la sesión EN EL ACTO tras escribir puede seguir perdiendo los datos, en todos
  los motores (`close` no se despide del peer); lee la respuesta o espera antes de cerrar.
- **Nativo — lo que el binario no soporta se sabe al comprobar** (ray-sublime #584): una
  función fuera del subconjunto nativo (p. ej. una clausura local capturada por la de un
  `spawn`) compila como un *stub* que aborta si se llama, y solo lo avisaba `ray build
  --native`. Ahora **`ray check --native`** da ese aviso sin compilar, y `ray check` lo hace
  solo en un proyecto cuyo `ray.toml` declara `[native]`; con `--no-stubs` o `--release` es un
  error. El error del binario, que decía solo `'f' is not supported in the native binary`,
  lleva ahora el motivo y la posición, y el de la clausura capturada propone el rodeo
  (definirla dentro de la función lanzada, o recibirla como parámetro de tipo función).
- **Binario nativo — los plazos de un socket sobreviven a `net.tls_upgrade`**: un
  `net.set_read_timeout` puesto antes de subir a TLS se perdía en silencio (con fibras) o ya no
  se podía quitar ni cambiar (sin fibras), y un servidor que aceptaba el TLS y callaba dejaba el
  programa colgado. Ahora el plazo acota el handshake y las lecturas siguientes, y se puede
  poner y quitar sobre un handle TLS, con el mismo `read timeout` que la VM. Afectaba a
  cualquier STARTTLS con plazo y a `connect_tls_timeout` de `db/mysql`, `db/postgres` y
  `db/mongo`. Un programa nativo que perdía el plazo sin saberlo empezará a recibirlo. En un
  nativo el handshake lo conduce la primera escritura: pon el plazo antes de escribir.
- **Paquete `net` 0.18.3 — `net/http` acota también el handshake TLS**: el plazo de una
  petición queda puesto antes de escribirla. En un binario nativo, una petición HTTPS con
  `timeout_millis` contra un servidor que aceptaba el TCP y no contestaba se quedaba colgada.
  Sobre una conexión persistente, ese plazo vencido se devuelve en vez de reintentarse, y una
  petición sin plazo no hereda el de la anterior. Pide además esta versión del lenguaje.
- **Paquete `db` 0.12.1** (solo documentación): `connect_tls_timeout` deja de anunciar un
  límite en binarios nativos y dice desde qué versión de raylang está corregido.

## 1.27.132 — 2026-12-10

- **`db/sqlite` puede devolver los nombres de las columnas**: el lenguaje gana el primitivo que
  usa `sqlite.query_rows` del paquete `db` 0.12.0 (ray-sublime #581). Sin cambios para quien no
  lo use.
- **Paquete `db` 0.12.0 — las filas con los nombres de sus columnas** (ray-sublime #581, #583):
  `query_rows(c, sql, params)` en `db/sqlite`, `db/postgres` y `db/mysql` devuelve
  `Rows { columns, rows }` (el mismo tipo en los tres: módulo `db/rows`), para mostrar una
  consulta que no se conoce de antemano; los nombres llegan aunque no haya filas.
  `pool_query_rows` en postgres y mysql. En `db/postgres`, un `COPY … FROM STDIN` devuelve un
  error en vez de dejar la conexión colgada (también con `query` y `exec`). En SQLite pide raylang
  1.27.132, que trae el primitivo.
- **Paquete `db` 0.12.0 — `db/postgres` pide `client_encoding = UTF8`**: en una base que no es
  UTF-8 (LATIN1, WIN1252) un texto con acentos se leía como cadena vacía y se escribía mal;
  ahora el servidor convierte en los dos sentidos.
- **Paquete `db` 0.12.0 — plazo de conexión en `db/postgres` y `db/mongo`** (ray-sublime #583,
  raycdc #477): `connect_timeout` y `connect_tls_timeout` (y las variantes `_auth` de mongo),
  como en `db/mysql`: un host que no contesta falla en ese plazo y no en el del sistema.
- **Paquete `db` 0.12.0 — `db/mongo` y `db/bson` devuelven errores en vez de abortar** (raycdc
  #476): un `Bson.Raw` mal formado es un `Err` en `insert`, `update` y `run_command*`;
  `bson.encode_checked` y `bson.check` para lo que viene de fuera; `mongo.write_error(reply)`
  saca el primer `writeErrors` de la respuesta de `run_command` y `run_command_seq`.

## 1.27.131 — 2026-12-09

- **`std/process` — la app lee su propia versión** (ray-giftcard #579): `process.app_version()`
  devuelve `[package] version` del `ray.toml`, `process.app_build()` el número de compilación
  (`ray bundle --build N`, o `[app] build`, o 1) y `process.app_id()` el `[app] id`. Un bundle y
  un binario nativo los llevan dentro; bajo `ray run`, `ray dev` y `ray test` salen del
  `ray.toml`. Ya no hace falta copiar la versión en una constante. `update.current()` no
  cambia: sigue valiendo `"dev"` fuera de un binario empaquetado.

## 1.27.130 — 2026-12-08

- **Build nativo — el fallo por una biblioteca C que el enlazador no encuentra dice el remedio**
  (ray-daw #478): tras el error de cargo (`ld: library 'x' not found`), `ray build --native`
  nombra la biblioteca y apunta a `[native] link_dirs` o a instalar sus archivos de desarrollo.
  Solo en la vía de cargo, que es la de por defecto.
- **`std/ui` — `bridge = "script"` vuelve, en macOS** (ray-surf #551): un `user_script` tuyo
  dentro de una ventana o una vista con web ajena recibe un `window.ray` (`send`, `request`) en
  un mundo JavaScript propio. La página no lo ve, no puede mandar un `message` ni leer una
  respuesta, y lo que haga con sus built-ins no afecta al script. Ya no hay clave: fue lo que
  falló en la 1.27.125. El script comparte el DOM con la página, y `eval_js` sigue evaluando en
  el mundo de la página. Necesita macOS 11; en Linux y Windows sigue siendo `Err`.
- **Nativo — el índice fuera de rango dice dónde**: `runtime error: index 10 out of range
  (length 3)` va seguido de `at módulo:línea:columna`, la misma posición que da la VM, también
  en `--release`. Vale para arreglos, cadenas, `bytes`, la escritura `a[i] = v`, `remove_at` e
  `insert_at`. Medido en nueve bancos: sin diferencia de tiempo fuera del ruido y +0,02 % de
  tamaño del binario.

## 1.27.129 — 2026-12-08

- **`ffi.library_available` mira en `[native] link_dirs`** (ray-daw #514): con `ray run` devolvía
  `false` para una biblioteca del proyecto que el `extern` sí cargaba desde esas carpetas. Usa la
  misma búsqueda que el `extern`, también con `ray run carpeta/src/main.ray` desde fuera del
  proyecto. Una biblioteca de `link_dirs` queda cargada el resto de la ejecución; una del sistema
  se abre y se suelta, como antes. En un binario nativo sigue
  preguntando al sistema por el nombre: una biblioteca enlazada estáticamente (`.a`) da `false`.
- **`--notary none` firma sin notarizar** (ray-daw #515): `ray bundle` y `ray release` aceptan
  `--notary none` (o `""`, o `RAY_NOTARY_PROFILE=none`) para apagar la notarización aunque
  `[app] notary` tenga valor, igual que `--sign none` apaga la firma. Una línea avisa de que la
  app sale firmada pero sin notarizar.

## 1.27.128 — 2026-12-07

- **La cámara funciona en la página de una app Android** (ray-giftcard #557). Con
  `[android] camera = true` en `ray.toml`, el shell declara el permiso `CAMERA` y concede
  `navigator.mediaDevices.getUserMedia` a la página del programa: Android pregunta una vez, la
  primera que la página abre la cámara. Antes la captura se negaba siempre (`NotAllowedError`).
  Solo la recibe la página propia (`ray://app`); el micrófono de la página va por
  `[android] record_audio = true`, que ahora declara también `MODIFY_AUDIO_SETTINGS` y el
  micrófono como no requerido (Play ya no oculta la app a los dispositivos que no lo tienen). Sin la clave se sigue negando, con un aviso en
  `adb logcat -s ray`. Hay que regenerar el proyecto con `ray bundle --android`.
- **La cámara en el teléfono está documentada**: el capítulo «App móvil» del handbook dice cómo
  se usa desde la página en iOS y en Android y qué hay que declarar, y `REFERENCE.md` lleva la
  clave nueva.
- Android: `notify.request_permission` y el permiso de micrófono de `audio.open_input` ya no
  abren su diálogo uno encima del otro (el segundo se cancelaba solo y quedaba como «denegado»
  sin que el usuario lo viera): el que llega con otro delante devuelve `Err`.

## 1.27.127 — 2026-12-06

- **iOS ya no vuelve a preguntar por la cámara en cada `getUserMedia`** (ray-giftcard #567). Con
  el permiso de iOS concedido, WebKit ponía además su propio diálogo («¿Permitir que la app use
  la cámara?») cada vez que la página abría la cámara, y otra vez tras cerrar y abrir la app. El
  shell contesta ahora esa petición por la página del propio programa (solo `ray://app`, los recursos
  montados; un servidor local en loopback o una web remota siguen con la pregunta): iOS pregunta
  una vez, la suya, y nada más. Lo mismo con el micrófono. Hay que regenerar el proyecto con
  `ray bundle --ios`.

## 1.27.126 — 2026-12-06

- **`ui.authenticate(reason)` y `ui.authentication_kind()`** (ray-giftcard #566). Piden al dueño
  del dispositivo que se autentique con lo que el sistema tenga: Face ID o Touch ID y, si
  fallan o no hay, el código o la contraseña. `Ok(true)` si se autenticó, `Ok(false)` si canceló,
  `Err` si no hay con qué. En macOS, iOS y Android (`Err` en Linux y Windows). Sirve para
  proteger una sección de la app de quien tiene el teléfono en la mano; no cifra ni protege los
  datos guardados. En iOS y Android hay que regenerar el proyecto con `ray bundle`.
- **`ray fmt` deja `else if let …` encadenado.** Tras un `if`, lo metía en un bloque `else { … }`
  con el cuerpo un nivel a la izquierda, y al formatear otra vez el resultado cambiaba: un
  proyecto con `ray fmt` en CI no llegaba a quedarse quieto. Y un `if let` que no cabe en su
  línea se expande como un `if`, lleve o no `else if` detrás (antes se quedaba en una línea
  larga).

## 1.27.125 — 2026-12-06

- **`ui.share` ya no devuelve `Err` en iOS cuando la hoja sí se muestra** (ray-giftcard #555).
  El shell daba la hoja por fallida justo después de presentarla, y la app no podía distinguir
  el éxito del fallo. Hay que regenerar el proyecto con `ray bundle --ios`.
- **Un `<video playsinline>` se queda dentro de la página en iOS** (ray-giftcard #559). El shell
  no activaba la reproducción en línea, y la cámara de `getUserMedia` se abría en el
  reproductor a pantalla completa. Hay que regenerar el proyecto con `ray bundle --ios`.
- **`fs.temp_dir()` no termina en separador** (ray-giftcard #556), como dice su documentación.
  En macOS e iOS devolvía `…/T/`, y `"${fs.temp_dir()}/x"` quedaba con dos barras.
- **`ui.set_background` vale también para una vista** (ray-surf #552). El fondo de una vista
  solo se podía elegir al crearla.
- **`ui.backend()` y `window.ray.backend`** (ray-webos #553): `"native"`, `"headless"` o
  `"http"` (`"none"` en una toolchain construida sin ventanas). Con `RAY_UI_BACKEND=http` los diálogos, menús y notificaciones nativos no se ven en
  el navegador y la página se quedaba esperándolos; ahora puede saberlo y dibujar los suyos. La
  documentación dice qué contesta cada pieza nativa sin pantalla.
- **`ray fmt` deja en su sitio un comentario escrito entre los eslabones de una cadena de
  métodos** (ray-webos #554). Antes juntaba la cadena en una línea y el comentario caía detrás
  de la expresión. Vale para la cadena más externa de la sentencia y solo si es sencilla: con
  una closure de varias líneas como argumento, o con un comentario dentro de los argumentos de
  una llamada de la cadena, la sentencia se formatea como antes.
- **El checker rechaza una expresión final del tipo equivocado aunque vaya tras un `exit(…);`,
  un `return` o un `panic`** (ray-surf #565). La aceptaba por inalcanzable, `ray run` iba bien
  y `ray build --native` fallaba en rustc. Un programa con ese patrón deja de compilar: se
  quita la expresión final o se le da el tipo de retorno. Vale igual dentro de la rama de un
  `if`, del brazo de un `match` y de un bloque anidado.
- **Documentado: la cámara en el teléfono** (ray-giftcard #557). `getUserMedia` funciona en el
  shell de iOS con `NSCameraUsageDescription` en `[app.plist]`; en el de Android todavía no.
- **`ui.focus(ventana)` devuelve el teclado a la página de la ventana** (ray-surf #550). Tras
  `ui.focus(vista)` o un clic en una vista, enfocar la ventana la traía al frente pero el
  teclado seguía en la vista.
- **`ViewOptions.transparent`** (ray-surf #550, solo macOS): una vista que no pinta fondo, para
  que una tarjeta dibujada por la página flote con su sombra sobre lo que hay debajo.
- **Las funciones de color de `std/ui` leen colores CSS** (ray-elements #546). El fondo, la
  barra de título y el acento solo aceptaban `#rrggbb`; ahora leen también `#rgb`, `rgb()`,
  `hsl()`, `color(srgb …)`, `color(display-p3 …)`, `oklch()`, `oklab()`, `lab()` y `lch()`: lo
  que devuelve `getComputedStyle` de la página se puede pasar tal cual, sin convertirlo en
  JavaScript. Las piezas nativas siguen pintando sRGB: un color fuera de él se recorta y el
  alfa se descarta, salvo un color del todo transparente (`rgba(0, 0, 0, 0)`, lo que da un
  elemento sin fondo), que es «sin color» como `""`.
- **`ui.is_fullscreen(h)` y el evento `fullscreen`** (ray-webos #542). Una ventana avisa cuando
  entra o sale de pantalla completa, la pida `ui.set_fullscreen` o el usuario (el botón verde o
  ⌃⌘F en macOS, el gestor de ventanas en Linux), con `tag` `"true"` o `"false"`; y
  `ui.is_fullscreen(h)` dice el estado en cualquier momento. La página ya no tiene que
  adivinarlo comparando su tamaño con el de la pantalla.
- **El hijo de un `.pty()` nace con las señales por defecto** (ray-webos #548). Un programa
  lanzado con `&` desde un `sh` no interactivo, o con `nohup`, hereda señales ignoradas, y sus
  hijos también: Ctrl-C en una terminal hecha con `.pty()` no interrumpía nada. Ahora el hijo de
  un pty las recibe todas con su acción por defecto y sin ninguna bloqueada, como bajo un
  emulador de terminal.
- **Paquetes `mcp` 0.3.2, `llm` 0.2.2, `agent` 0.2.2 y `oidc` 0.2.1** (ray-surf #540, #533): sin
  cambios de código; se publican de nuevo para que pidan las versiones actuales de sus hermanos
  (`net` 0.18, `mcp` 0.3) y `ray add` deje de avisar de rangos que ya no se cumplen.

## 1.27.124 — 2026-12-05

- **Windows: `close(h)` de una ventana emite `closed` una sola vez.** Salía dos veces.
- **El backend nativo tiene `any` y `all` de arreglo** (ray-webos #545). `xs.any(f)` y
  `xs.all(f)` funcionaban en la VM y en nativo dejaban la función como un stub que entraba en
  pánico (o no compilaban con `--no-stubs`).
- **Documentación de menús** (ray-webos #544): qué atajos trae el menú estándar de macOS, a quién
  le llega una tecla que es atajo de un menú en cada sistema, y qué teclas se queda el sistema.
  Sale la frase antigua que decía que un atajo era un solo carácter.
- **Vistas dentro de una ventana** (ray-surf #550), en macOS, Linux y Windows. Una ventana puede llevar varias
  vistas: rectángulos de su contenido, cada uno con su handle, con una página o solo su fondo,
  anclados a los bordes de la ventana, ordenables (`raise_view`, `lower_view`) y
  redimensionables (`set_view_frame`). `ui.add_view(ventana, ui.view_options(x, y, ancho, alto))`
  crea una; `eval_js`, `reply`, `focus`, `frame`, `set_visible` y `close` valen para ella, y
  `ui.is_view` / `ui.view_window` dicen qué es un handle. Una ventana abierta con url `""` no
  tiene página: es un contenedor de vistas. Un navegador ya no necesita una ventana hija por
  pestaña. Las esquinas redondeadas de una vista, solo en macOS.

## 1.27.123 — 2026-12-04

- **`fs.remove_all` quita también un archivo suelto o un enlace** (ray-webos #539), como `rm -r`.
  Sobre un archivo daba `Not a directory`; de un enlace quita el enlace, no su destino.
- **`ray fmt` ya no parte la cabecera de un `for` que cabe** (raynative #520). Cuando una línea
  del cuerpo pasaba del ancho y no se podía partir, el formateador repartía la llamada de la
  cabecera (`for ev in drain(\n    app\n) {`) y dejaba igual la línea larga.
- **El aviso de rangos de dependencias sale al resolver, no en cada orden** (ray-surf #533):
  `'net' resolves to … outside the range … that mcp asks for` se repetía en cada `ray check`,
  `run` y `test`. Ahora sale cuando la resolución descarga algo y en `ray update`.
- **Clase y caja de un `char`** (ray-surf #532): `c.is_digit()` (ASCII `0`–`9`),
  `is_alphabetic`, `is_alphanumeric`, `is_whitespace`, `is_uppercase`, `is_lowercase` (Unicode) y
  `c.to_upper()` / `c.to_lower()`, que devuelven un `char`. Cada app escribía
  `char_code(c) >= 48 && …` a mano, solo para ASCII. **Ojo si ya tenías los tuyos**: una función
  libre `is_digit(c: char)` sigue valiendo llamada como `is_digit(c)`, pero `c.is_digit()` llama
  ahora a la del lenguaje (un método gana a una función libre); y un trait propio que dé a
  `char` un método con uno de esos nombres es un error de «método ambiguo»: cámbiale el nombre.
- **`ui.set_visible(h, bool)`** (ray-surf #531): oculta una ventana sin cerrarla y la vuelve a
  mostrar. Antes había que aparcarla fuera de la pantalla con `set_position`. macOS, Linux y
  Windows; una ventana hija vuelve colgada de su madre.
- **El portapapeles funciona en iOS y Android** (ray-remote #522): `ui.clipboard_write` y
  `ui.clipboard_read` daban `Err` en el teléfono. Pasan por el shell y no piden un gesto en la
  página. Hay que regenerar el shell con `ray bundle --ios` / `--android`.
- **`RAY_UI_BACKEND=http`: la página de la app en un navegador** (ray-webos #527). El programa
  corre sin ventanas y sirve sus páginas de `ray://app` en `http://127.0.0.1:<puerto>/` con
  `window.ray` funcionando (`send`, `request`/`reply`, `eval_js`). Un navegador headless prueba
  la página de extremo a extremo contra el programa en marcha, sin tocar su bucle. Tres apps
  habían escrito su propio servidor de vista previa para esto. `RAY_UI_HTTP_PORT` fija el puerto.
- **Ventanas transparentes y con esquinas redondeadas, en macOS** (ray-surf #537).
  `WindowOptions.transparent = true` abre una ventana que no pinta fondo, y `corner_radius` con
  `corners` redondea las esquinas de su contenido. Una ventana hija puesta sobre la madre ya no
  tapa sus esquinas redondeadas. En Linux y Windows las opciones se ignoran por ahora.
- **Eventos de página y script de usuario en `std/ui`** (ray-surf #528). Con
  `WindowOptions.page_events = true` la ventana cuenta lo que hace su página: `load`
  (`start` / `finish` / `fail`), `navigation` (la URL, también la que la página cambia con
  `history.pushState`) y `title`. `WindowOptions.user_script` es JavaScript que corre al inicio
  de cada documento que la ventana cargue, antes que los scripts de la página. Un navegador, un
  lector o un cliente OAuth ya no tienen que sondear con `eval_js`. macOS, Linux y Windows. El
  script corre dentro de un bloque: lo que la página deba ver va en `window` o con `var`.
- **`WindowOptions.bridge = "off"`** (ray-surf #529): una ventana cuya página no recibe
  `window.ray` y cuyos mensajes se descartan, para mostrar web ajena (la pestaña de un
  navegador, un inicio de sesión OAuth). El puente es de la ventana, no del origen: sin la
  opción, cualquier página a la que la ventana navegue puede mandar eventos `message` al
  programa. Ahora está documentado. macOS, Linux y Windows.
- **macOS: una ventana abierta con la app ya activa emite su `focused`** (ray-surf #530). Solo
  lo emitía la primera; de la segunda en adelante el evento de apertura se perdía, y un
  `ui.focus` posterior sobre esa ventana tampoco lo daba porque ya tenía el foco.
- **Documentación**: `MenuItem.icon` remite a las formas de `TabItem.icon` y dice dónde vale cada
  una (raynative #521); `fs.WatchEvent` dice que `path` es la ruta real y que los eventos pueden
  repetirse o agruparse, y `fs.watch` remite a él (ray-sublime #523).

## 1.27.122 — 2026-12-03

- **`std/ui` — `set_accent(h, "#rrggbb")`: el color de la app en las barras nativas del teléfono**
  (pepa #525). La pestaña elegida de `tab_bar` salía en el azul del sistema y no había forma de
  cambiarlo. En iOS fija el tinte de la ventana, que siguen la pestaña elegida, los botones de
  `nav_bar` (hasta iOS 18; iOS 26 los dibuja monocromos) y los de las alertas, además del cursor de la página; en Android, con
  `[android] material = true`, pinta la pestaña elegida. `""` vuelve al color por defecto de la app; en
  escritorio es `Ok` sin efecto. Hay que regenerar el shell con `ray bundle --ios` / `--android`.
- **`[app] accent = "#rrggbb"` y `accent_dark` en `ray.toml`**: el color con el que nace la app,
  sin una línea de código. En iOS es el `AccentColor` del catálogo, que también pinta la alerta
  de `std/alarm`; en Android, la pestaña elegida. `ui.set_accent` lo cambia en ejecución y `""`
  vuelve a él.

## 1.27.121 — 2026-12-01

- **La librería de desarrollo de iOS vuelve a construirse.** `ui.reduce_transparency` llama a
  una función de UIKit sin declarar el enlace; el shell de `ray bundle --ios` lo trae por su
  proyecto Xcode, pero `ray dev-lib` enlaza sola y fallaba. La 1.27.120 salió sin
  `ray-dev-lib-aarch64-apple-ios` ni `-ios-sim`: para `ray dev --device` en iOS, usa esta.
## 1.27.120 — 2026-11-30

- **En el teléfono, la ventana `0` vale para los controles nativos.** Los eventos del shell
  llegan con `window = 0`; `ui.popup_menu_at`, `ui.share`, `ui.tab_bar` y `ui.nav_bar` la
  aceptan, como ya hacían `ui.eval_js` y `ui.reply`. En escritorio sigue siendo `Err`.
- **Un tag con U+0000 o U+001D–U+001F es `Err`** en `tab_bar`, `nav_bar` y `popup_menu_at`:
  son los separadores con que esos controles viajan al shell.
- **`std/ui` — `tab_bar` y `hide_tab_bar`: la barra de pestañas del sistema en iOS y Android**
  (ray-elements #519). `ui.tab_bar(h, [ui.tab("home", "Home", "sf:house.fill"), …], "home")`
  muestra sobre la página la barra real de la plataforma, un `UITabBarController` con su
  aspecto (Liquid Glass en iOS 26), su accesibilidad y lo que cada iOS haga de ella. La página
  sigue siendo la fuente de verdad: al tocar una pestaña llega un evento `"tab"` con su `tag`.
  Lo que la barra tapa se suma a la zona segura que lee la página (`env(safe-area-inset-bottom)`
  en el iPhone; `env(safe-area-inset-top)` en el iPad, donde el sistema la pone arriba), así
  que una página que ya reserva esas zonas no cambia. Hasta 5 pestañas, con `badge` y `enabled`; llamarla otra vez la
  actualiza y con `[]` la quita. En Android es la NavigationBar de Material 3, debajo de la
  página. Necesita el shell regenerado; en escritorio y con un shell anterior devuelve `Err` y
  la página muestra la suya.
- **`[android] material = true`** (ray-elements #519). La barra de pestañas de Android sale de
  la librería Material Components de Google, que no viene con el sistema: es un opt-in. Con él
  el APK de release pasa por R8, y medido en una app mínima queda en 2,42 MB frente a los
  2,32 MB del shell de hoy (sin R8 serían 5,96 MB). Sin la clave nada cambia en el APK y
  `ui.tab_bar` devuelve un `Err` que dice cómo activarla.
- **`std/ui` — `popup_menu_at`: el menú contextual del sistema en iOS y Android**
  (ray-elements #519). `ui.popup_menu_at(h, x, y, items)` abre en un punto de la página el menú
  real de la plataforma: un `UIMenu` en iOS 17.4+ (Liquid Glass en iOS 26) y un `PopupMenu` en
  Android, con iconos, marcas, items desactivados, separadores y submenús. La elección llega
  como el mismo evento `"menu"` del escritorio. Con el shell regenerado; `popup_menu` sin punto
  sigue siendo `Err` en móvil, y en escritorio `popup_menu_at` se abre en el puntero.
- **`ui.message`, `ui.message_styled`, `ui.alert` y `ui.confirm` en iOS y Android** (ray-remote
  #507). Devolvían `Err` sin mostrar nada; ahora abren la alerta del sistema (`UIAlertController`,
  `AlertDialog`) y devuelven el botón pulsado, como en escritorio. Con dos o más botones el
  último es el de cancelar: es el que iOS destaca y el que contestan el botón atrás de Android o
  un toque fuera. El estilo (`"warning"`, `"error"`) no cambia nada en móvil. Con el shell
  regenerado; uno anterior sigue devolviendo `Err`.
- **`std/ui` — `nav_bar`: la barra de navegación del sistema en iOS y Android** (ray-elements
  #519). `ui.nav_bar(h, bar)` muestra la barra real de la plataforma (`UINavigationBar`, la
  `Toolbar` de Android) con título, título grande (iOS), botón de volver, hasta 4 botones —un
  `ui.submenu` es un botón que abre su menú— y un campo de búsqueda. Los toques llegan como
  eventos `"nav"`, `"back"` y `"search"`. `ui.hide_nav_bar` la oculta y `ui.remove_nav_bar` la
  quita. En iOS lo que tapa se suma a `env(safe-area-inset-top)`.
- **`ui.set_appearance` llega a las piezas nativas de iOS.** Las barras, los menús y las alertas
  del sistema siguen el modo claro u oscuro del sistema; con una página de colores fijos, el
  título de la barra podía salir negro sobre fondo oscuro. `ui.set_appearance(h, "dark")` lo
  fija. No hacía nada en móvil.
- **`std/ui` — `share`: la hoja de compartir del sistema en iOS y Android** (ray-elements #519).
  `ui.share(h, "Mira esta nota: https://…", [])` abre la hoja de compartir para enviar un texto
  o un enlace a otra app (Mensajes, Mail, AirDrop, «Copiar»…). Devuelve `Ok` al mostrarse; lo
  que el usuario haga después no se informa. Archivos, solo en iOS por ahora. En escritorio es
  `Err`: ahí va un «copiar al portapapeles».
- **Documentado cómo trae una herramienta un paquete** (rayhotel #502): una función, y un
  archivo puente de tres líneas en la app (`ray run tools/x.ray …`). No hay `ray run <dependencia>`.
- **Un icono que no sirve en la plataforma queda dicho en el log.** Una pestaña o un item con
  `icon` pero sin ninguna forma utilizable ahí (solo `sf:` en Android, por ejemplo) salía sin
  icono en silencio.
- **Iconos de los controles nativos.** El `icon` de una pestaña admite `sf:<nombre>`, una
  imagen montada `ray://app/<ruta>` o una ruta de archivo, y varias formas separadas por `|`:
  gana la primera que la plataforma entiende (`"sf:house.fill|ray://app/icons/home.png"` es el
  símbolo en iOS y la imagen en Android). Una imagen propia es un PNG con transparencia que el
  sistema tiñe con sus colores.

- **Dependencias: `curve25519-dalek` 5.0.0 → 5.1.0** (RUSTSEC-2026-0620, que `cargo audit`
  señalaba). Solo cambia el `Cargo.lock`.
- **`std/ui` — `reduce_transparency()`** (ray-elements #518). Dice si el usuario pidió menos
  transparencia al sistema: «Reducir transparencia» en macOS e iOS, «Efectos de transparencia»
  apagados en Windows; `false` en Linux y Android. La página no puede saberlo sola dentro del
  webview (WebKit no implementa `prefers-reduced-transparency`). Si cambia con la app abierta
  llega un evento `"reduce_transparency"` con `tag` `"true"` o `"false"`; en iOS el evento
  necesita regenerar el shell con `ray bundle --ios`.

## 1.27.119 — 2026-11-28

- **Linux: una app de escritorio termina limpia tras cerrar su última ventana** (ray-sublime
  #512). El proceso esperaba de 2 a 7 s y moría con SIGABRT dentro de WebKitGTK, con código 134
  en vez del suyo; ahora sale al instante con su código, con `exit` o volviendo de `main`.
- **`std/ui` — `MenuItem.shortcut_label`** (ray-sublime #511). Un texto que se muestra donde va
  el atajo, alineado a la derecha, y que no enlaza nada: para una orden que la app atiende en su
  propia capa de teclado, como una secuencia de dos acordes (`⌘K ⌘U`, `Ctrl+K, Ctrl+U`). En
  macOS, Linux y Windows. Con `shortcut` puesto gana el atajo real donde se dibuja (en Linux,
  que no muestra atajos, se ve el texto). **Cambia:** `MenuItem` tiene
  un campo más; quien lo construya con un literal en vez de `ui.item` debe añadirlo.
- **Un tabulador en el título de un item ya no tumba el menú** (ray-sublime #511). Lo que iba
  detrás se leía como atajo y `ui.menu` devolvía `Err`; ahora se muestra como un espacio.
- **`std/ui` — `WindowOptions.menu_bar`** (ray-sublime #508). En Linux y Windows la barra de
  menús es de cada ventana, y un About o una paleta salían con File, Edit, View… encima. Ahora
  un `"panel"` y una ventana con `parent` no la llevan; `menu_bar = "show"` la fuerza y `"hide"`
  la quita de cualquier ventana. **Cambia** lo que ven esas dos clases de ventana; en macOS,
  nada. En Windows, una ventana sin barra conserva los atajos de los menús.
- **`ui.set_menu_item` marca cualquier item** (ray-sublime #509). En Linux, sobre un item
  declarado sin marca imprimía un `Gtk-CRITICAL` en cada llamada y nunca mostraba la marca; en
  Windows, una barra sin ningún item marcado de entrada no tenía columna de marcas. En Linux,
  además, fijar la marca desde el programa ya no llega como un evento `"menu"`.
- **Documentado: diálogos de mensaje y menús son de escritorio** (ray-remote #507). En iOS y
  Android `ui.message`, `message_styled`, `alert` y `confirm` devuelven `Err` sin mostrar nada, y
  las funciones de menús también; lo dicen `ray doc`, REFERENCE y `llms.txt`.
- **Paquete `net` 0.18.2 — `dns_message` lee y escribe PTR** (ray-remote #493). Un PTR llegaba
  como `Data.Other` con un puntero de compresión que ya no se podía resolver; ahora es
  `Data.Name`, hay constante `PTR` y `type_name(12)` da `"PTR"`. **Cambia** cómo se escribe un
  nombre con un punto o una `\` dentro de una etiqueta (una instancia DNS-SD, `HP LaserJet 4.2`):
  `read_name`, `parse_response` y `net/dns` lo devuelven escapado (`HP LaserJet 4\.2._ipp._tcp.local`)
  y lo aceptan así al escribir; antes ese punto partía la etiqueta en dos. `escape_label` y
  `split_name` son públicos.

## 1.27.118 — 2026-11-26

- **`std/fs` — `data_dir(app)` y `cache_dir(app)`** (ray-remote #506). La carpeta de datos de la
  app y la de caché en cada sistema, ya creadas: Application Support y Caches en macOS e iOS, la
  carpeta privada en Android, `%APPDATA%` y `%LOCALAPPDATA%` en Windows, XDG en Linux. Antes
  cada app armaba la ruta desde `env("HOME")`, y la forma habitual del escritorio falla en el
  iPhone, donde la raíz del contenedor no se puede escribir. `app` es un solo nombre de carpeta
  válido en todos los sistemas, y la variable de la que depende debe ser una ruta absoluta; si
  no, `Err`. El MANUAL, la REFERENCE y `llms.txt` dicen ahora qué es `$HOME` en el teléfono y
  dónde se puede escribir.

- **`ray test` — cada prueba de una biblioteca corre una vez** (rayhotel #501). En un paquete
  sin entrada cada archivo es una suite, y la primera ejecutaba además las pruebas de los
  módulos que importa: una cadena de tres módulos con una prueba cada uno daba 5, y el
  recuento no coincidía con las pruebas que hay. Ahora una prueba importada cuyo archivo es
  otra suite corre solo allí. Pidiendo un archivo (`ray test a/contract.ray`) sus importados
  siguen entrando. El filtro selecciona lo mismo que antes: `ray test scan.` encuentra la
  prueba aunque ahora corra, sin el nombre del módulo, en la suite de su archivo.
- **Cápsulas — un trait interno no da métodos fuera** (rayhotel #481). `shop.make(4).peek()`
  compilaba aunque `peek` fuera de un trait que la fachada no exporta. Ahora es un error de
  tipos, como ya lo eran las funciones internas; el método de un trait que la fachada sí
  exporta se llama igual, y dentro de la cápsula nada cambia. El editor tampoco lo ofrece al
  completar, ni se alcanza por un `dyn` o por un bound que lo traiga de supertrait.
- **El cuerpo de un método por defecto se resuelve en el módulo de su trait.** Una llamada
  `x.f()` dentro de él a una función privada del módulo, o a algo interno de su cápsula, se
  resolvía contra el último módulo cargado: según el orden de los `import` no compilaba o
  llamaba a una función homónima de otro módulo.
- **`ray doc` — lo que una fachada re-exporta nombra los tipos como el contrato** (rayhotel
  #485). Lo re-exportado se mostraba con la firma de su módulo interno
  (`-> Result<[model.Booking], string>`), que quien usa la cápsula no puede escribir. Ahora
  sale el nombre que la fachada exporta (`Booking`, o su alias), se nombre el tipo por un
  `import` o por un `from … import`. Un trait re-exportado lista
  sus métodos. Igual en `ray doc <módulo>`, `ray doc <módulo>.<símbolo>` y el `ray_doc` del MCP.

## 1.27.117 — 2026-11-26

- **Nativo — un `scope` que falla cancela a sus hijas, como la VM** (rayhotel #495). En un
  binario nativo las hijas seguían corriendo después de que el `scope` devolviera el fallo:
  si fallaba el cuerpo nadie las cancelaba, `time.sleep` no notaba la cancelación y un
  `try_call` de la hija la recuperaba. Ahora la hija se detiene en su siguiente punto de
  espera (canal, `join`, `time.sleep`, E/S de socket o tubería) y no vuelve a correr. Quedan
  dos límites: una hija aparcada en un socket se cancela cuando la E/S la despierta, no antes,
  y una lectura TLS o un build `--without fibers` no notan la cancelación en la red. La
  documentación de `scope` y `try_call` dice ahora qué hace la cancelación (rayhotel #492).
- **Nativo — dos `let _ = spawn(…)` en un bloque compilan** (rayhotel #496). El Rust generado
  intentaba capturar `_` y `rustc` lo rechazaba.
- **`ray add` acepta varios paquetes** (rayhotel #500). `ray add web net db` añadía solo el
  primero, callaba sobre el resto y salía con 0. Ahora los añade todos, cada uno con su
  `@versión` si la lleva; si uno no está en el índice no se añade ninguno y `ray.toml` no se
  toca. Un nombre repetido o una opción desconocida son error de uso (64). `ray remove` sigue
  quitando una por llamada, pero rechaza los argumentos de más en vez de ignorarlos.
- **`ray bundle` en Windows — el acceso directo lleva `display_name`** (rayreq #498). El menú
  Inicio y la búsqueda mostraban `[app] name`. El `.lnk` se llama ahora como el nombre
  visible; la carpeta y el `.exe` conservan `name`. `install.ps1` quita del menú Inicio el
  acceso directo antiguo si apunta al mismo `.exe`, y va con BOM para que un nombre con
  acentos o `Ñ` llegue bien a Windows PowerShell 5.1. `std/update` rehace ese acceso directo
  tras una auto-actualización aunque ya no se llame como el `.exe`.
- **`std/process` — el raydoc de `Cmd.pty` decía que no funciona en Windows** (ray-sublime
  #505). Funciona desde la 1.16.1, por ConPTY (Windows 10 1809 o posterior); la frase se
  había quedado vieja.

- **`std/keychain` funciona en iOS** (ray-remote #504, #503). En un iPhone o en el simulador,
  `get`, `set` y `delete` caían en el backend de Linux y devolvían siempre el error de
  libsecret. Ahora usan Keychain Services, como en macOS. La app tiene que ir firmada: un build
  de simulador hecho con `CODE_SIGNING_ALLOWED=NO` recibe un `Err` que lo dice. En Android
  todavía no hay backend, y las tres funciones devuelven `keychain: not supported on Android
  yet` en vez del mensaje de libsecret. La documentación dice ahora qué hace cada plataforma.

## 1.27.116 — 2026-11-26

- **`std/ui` — la barra `compact`/`tall` ya no tapa la página en pantalla completa** (rayreq
  #499, macOS). Una ventana `full_content` con `titlebar = "compact"` o `"tall"` dejaba en
  pantalla completa una franja del alto de la barra sobre el borde superior de la página, y
  los controles que la página pone ahí quedaban debajo. Ahora la barra se esconde como la
  estándar y vuelve con la barra de menús al llevar el puntero arriba. Depende de que el
  sistema esconda la barra de menús en pantalla completa (el ajuste por defecto); si la deja
  siempre visible, la barra puede seguir a la vista.

## 1.27.115 — 2026-11-25

- **`std/audio` — `device_latency_ms(h)`: la latencia que declara el dispositivo** (ray-daw
  #475). Un programa que graba sobre lo que suena no tenía cómo saber cuánto tarda cada
  dispositivo, y la documentación no decía si `queued_ms` y `read` ya lo contaban. No lo
  cuentan: «sonado» es entregado al dispositivo. `device_latency_ms` acepta una salida o una
  entrada abierta y devuelve lo que declara su dispositivo (en macOS: latencia, margen de
  seguridad y latencia del flujo según CoreAudio; las bocinas de un MacBook Pro declaran
  17 ms y unos AirPods Pro 160 ms). Un flujo sin dispositivo elegido sigue al por defecto, y
  el valor con él. En los demás sistemas devuelve `Err`: desconocida, no cero. La documentación de `queued_ms` y `read` dice ahora
  qué incluye cada uno.

## 1.27.114 — 2026-11-25

- **`db/sqlite` — esperar un candado ya no deja parado el servidor** (rayhotel #491; `db` 0.11.0
  sobre este runtime). Con varios escritores a la vez, el que esperaba el candado lo hacía
  dentro de SQLite y dejaba parado al que lo tenía. Medido con 20 escritores, cada uno con su
  conexión y 10 transacciones `BEGIN IMMEDIATE; INSERT; COMMIT`: antes 14 minutos y 156 de las
  200 fallaban con `database is locked`; ahora 0,3 s en la VM y 21 ms en el binario nativo, sin
  fallos. Una llamada que no encuentra candado cuesta lo mismo que antes (30 000 inserciones:
  38 → 38 ms en la VM, 23 → 24 ms en nativo). Lo que conviene saber:
  - El plazo es el de siempre: 5 s por defecto, `PRAGMA busy_timeout = N` (por `exec` o `query`,
    solo o dentro de un script) o `sqlite.busy_timeout(c, ms)`.
  - Un script de varias sentencias que encuentra el candado a mitad sigue desde la sentencia que
    lo encontró; las anteriores no se repiten.
  - Mientras una llamada espera, su conexión es suya: otra fibra que la comparta espera.
  - Una transacción que ya leyó y quiere escribir mientras otra conexión tiene el candado de
    escritura NO espera (SQLite lo ve como interbloqueo): `database is locked` en el acto, en
    vez de tras 5 s. Hay que deshacerla y reintentar, o empezarla con `BEGIN IMMEDIATE`.
  - Un proyecto con `db` ≤ 0.10 se comporta como antes, y `db` 0.11 sobre una toolchain anterior
    también.

- **VM — el cambio de fibra recupera lo que perdió en 1.27.112**: pasar mensajes entre fibras
  (`send`/`recv`, `ask` a un actor) era un 5 % más lento desde los callbacks de la FFI. Medido
  (ping-pong de 100 000 idas y vueltas): 109 ms en 1.27.111, 118 ms en 1.27.113, 114 ms ahora; lo
  que queda es el precio de que un worker ocioso duerma (1.27.113).

## 1.27.113 — 2026-11-24

- **VM — un worker ocioso deja de gastar CPU** (ray-daw #480): con `ray run`, esperar a un
  proceso hijo (`process.run`) gastaba ~40 % de un núcleo en tiempo de sistema durante toda la
  espera, porque los demás hilos del scheduler despertaban cada 50 µs a mirar si había trabajo.
  Ahora, pasados 5 ms sin trabajo, duermen hasta que lo hay o hasta 1 ms. Medido: de 43 % a
  12 %. El binario nativo no tenía el problema.
- **Editores — los usos de un tipo ya no cuentan como definiciones** (ray-sublime #479): las
  gramáticas de Sublime y VS Code marcaban cada uso de un tipo con el mismo scope que su
  definición (`entity.name.type`), y Sublime listaba cada uso en Goto Symbol. Ahora ese scope
  queda para el nombre que sigue a `struct`, `enum`, `trait` y `type`; los usos llevan
  `support.type`. Llega a los editores cuando se publiquen sus paquetes.

- **Binario nativo — patrones de struct en `match`** (rayhotel #489): `match (i) { Invoice { id,
  status: Status.Paid(n) } => … }` se rechazaba con «struct destructuring pattern is not
  supported» aunque la VM lo ejecuta y la documentación lo anuncia. Ahora compila: en el
  escrutinio, anidado en un `Option`, con sub-patrones y con guarda. Un `dyn Trait` capturado
  por `spawn` sigue sin cruzar hilos en nativo; `llms.txt` lo lista ahora entre los límites.
- **FFI — una biblioteca C propia del proyecto se enlaza y se empaqueta** (ray-daw #478). El
  puente en C es la salida para lo que la FFI no cubre, pero un build nativo solo lo encontraba
  con un `LIBRARY_PATH` sin documentar y `ray bundle` dejaba el `.app` sin la biblioteca.
  - `[native] link_dirs = ["out"]`: `ray run` la carga de ahí y `ray build --native` enlaza
    contra ella. El binario de desarrollo la encuentra donde se compiló; el de `--release` no
    lleva rutas de la máquina.
  - `[app.macos] frameworks = ["out/libpuente.dylib"]`: `ray bundle` la copia a
    `Contents/Frameworks` antes de firmar, y el binario la busca ahí por `@rpath`.
- **Cápsulas — tipos opacos** (rayhotel #486): `pub from shop/model import opaque Invoice;`
  reexporta un struct sin su forma. Fuera de la cápsula se nombra, se pasa, se compara, se
  serializa y se usa con las funciones que la fachada exporta; no se construye con un literal,
  no se desestructura y sus campos no se leen ni se escriben. Dentro es un struct corriente.
  Hasta ahora cualquier struct exportado se podía falsificar y modificar desde fuera.
- **Cápsulas — el contrato debe poder nombrarse** (rayhotel #487): aviso cuando una función
  exportada muestra un tipo que la cápsula no exporta, y un consejo (`pub from`) cuando se
  intenta construir o casar un tipo por un alias `pub type` de la fachada.

- **Cápsulas (`dir/mod.ray`) — la frontera cierra y las herramientas la entienden** (rayhotel
  #481–#490):
  - Una llamada como método desde fuera (`x.f()`) alcanzaba cualquier `pub fn` del módulo
    interno que declara el tipo, y no las que declara la fachada. Ahora resuelve contra lo que la
    fachada declara o reexporta. **Cambia**: código que llamaba así a una función interna no
    exportada deja de compilar; hay que reexportarla con `pub from`.
  - `import src/<cápsula>/<interno>;` se saltaba la cápsula; es el mismo error que por su nombre.
  - `ray check` y `ray test` fallaban sobre un `mod.ray` y sobre un paquete-librería con
    cápsulas (la fachada se trataba como ajena a su cápsula). El LSP, igual.
  - `ray test` descubre los `*_test.ray` de dentro de `src/`: las pruebas de caja blanca de una
    cápsula viven junto a lo interno.
  - Un paquete se importa a sí mismo por su `[package] name` aunque quien lo consume lo declare
    con otra clave.
  - `ray doc` muestra el contrato de una cápsula: lo reexportado con `pub from`, el título con
    el nombre de la cápsula, `ray doc <dir>` y `ray doc <dir>.<símbolo>`, también en dependencias
    `path:`. Los encabezados salen en inglés (`## Functions`, `## Constants`).
  - Documentadas en `llms.txt` (sección «Capsules»), el manual y la SPEC.

- **Binario nativo — programas que la VM ejecuta y `ray build --native` no compilaba o hacía
  morir** (los encontró el harness diferencial al sortear el tipo de cada sonda, no una app):
  - Leer un contenedor y mutarlo en la misma expresión (`xs.len() + grow(xs)`,
    `m.contains_key(k) || put(m, k)`, `xs.reverse().len() + grow(xs)`) terminaba con
    «RefCell already borrowed».
  - `map`, `filter` y `fold` con un closure que toca el arreglo que recorren (`xs.map(fn(x) {
    xs.push(…); … })`) también; ahora ven lo añadido, como en la VM.
  - Un closure guardado en una variable y usado como valor dentro de un array, una tupla, un
    `Option` o las ramas de un `if`/`match` (`[f, g]`, `if (c) { f } else { g }`) daba un error
    de rustc.
  - Llamar a una expresión de tipo función (`get(table, k).unwrap()(x)`, `make(d)(x)`,
    `fs[i](x)`) se rechazaba con «call to an expression … is not supported».
  - Una función genérica cuyo parámetro de tipo solo aparece dentro de un `Channel<…>`
    (`fn drain<P>(ch: Channel<Msg<P>>)`) daba un error de rustc.
  - Un `[]` como argumento de una función genérica (`first_or([], d)`) dejaba la función entera
    fuera del binario, y `xs + []` daba un error de rustc.

- **Paquete `net` 0.18.0 y 0.18.1 — encuadre HTTP/1.1 según la RFC 9112**, contra una tabla de
  conformidad de octetos crudos (0.18.1: el recorte del espacio de un valor de cabecera era
  cuadrático sobre entrada del otro extremo; ahora es una pasada):
  - El servidor (`net/webserver`) responde 400 y cierra ante lo que antes servía: un
    `Transfer-Encoding` que no es exactamente `chunked` (`xchunked`, `chunked, gzip`, repetido —
    bastaba con que contuviera «chunked»), más de un `Host`, una cabecera sin `:`, un valor con
    NUL, CR u otro control (también pegado a un extremo: `Transfer-Encoding: \\x0bchunked`), y
    una línea de petición que no es `método SP destino SP versión`. **Cambia**: una petición
    `GET /` sin versión ya no se acepta, y una petición HTTP/1.1 **sin `Host`** tampoco (400).
  - El servidor acepta lo que antes rechazaba o perdía: los trailers tras el último chunk, y una
    petición con `Content-Length` seguida de otra en la misma escritura (la segunda se perdía), también con un CRLF de más entre las dos.
  - El cliente (`net/http`) da `Err` ante un `Content-Length` que no son dígitos o que se repite
    con valores distintos, un `Transfer-Encoding` que no es `chunked` y una línea de estado mal
    formada. Un tamaño de chunk de 17 dígitos hexadecimales abortaba el programa; ahora es un
    `Err`. Un `100 Continue` ya no se devuelve como la respuesta, tampoco en `http.stream`.

## 1.27.112 — 2026-11-22

- **Callbacks en la FFI** (ray-daw #425): un parámetro de tipo función en una `extern fn` pasa una
  función de raylang —con nombre o closure— a C como puntero a función:
  `fn qsort(base: bytes, n: u64, size: u64, cmp: fn(ptr, ptr) -> int);`. Vale mientras dura la
  llamada y en el mismo hilo (`qsort`, `bsearch`, `sqlite3_exec`, enumeradores); igual en la VM,
  el intérprete y el binario nativo. Lo que hay que saber:
  - Dentro del callback no se puede **esperar** a otra fibra (canal vacío o lleno, `time.sleep`
    con plazo, `join`, red): es un error de ejecución. Lo que solo tarda (un proceso, `fs.sync`)
    sí vale.
  - Un error dentro del callback lo ve la llamada `extern` cuando C retorna, con la posición de
    donde ocurrió; `try_call` lo recupera. Tras fallar, el callback no vuelve a ejecutarse aunque
    C lo siga llamando.
  - En un callback `int` es el `int` de C (32 bits); un `long` o `size_t` se declara `u64`.
  - Queda fuera el callback que C guarda y llama más tarde o desde un hilo suyo (el render de
    CoreAudio, CoreMIDI): fuera de contrato, y lo habitual es que el programa aborte con el
    motivo. La FFI se queda en este límite (IDEAS §131).
  - En Windows x64 un callback con parámetros `float` aún no se admite.
  REFERENCE §13, MANUAL §16.
- **`extern fn`: dos errores internos menos.** Un alias de tipo en la firma
  (`type Cmp = fn(ptr, ptr) -> int`), también en un módulo importado, y una `extern` usada como
  valor (`qsort(d, n, 1, strcmp)`, `let g = labs;`) rompían el compilador. Lo primero ya funciona;
  lo segundo es un error de tipos que dice cómo envolverla. En el intérprete, una `extern` en
  posición de cola ya no falla.
- **Inferencia dentro de una función genérica** (raysolve #358): el parámetro de tipo del
  llamador da contexto igual que un tipo concreto. `fn h<V>(a: [V]) { count(a, empty()) }`,
  `sat(t, any(p))` con `t: T<P, V>` y `if (c) { full() } else { at_least(v) }` con `v: V` ya
  compilan sin anotar el `let`; lo mismo entre los brazos de un `match` y en los builtins de
  contenedor (`out.push(none())` con `out: [Option<V>]`). Un parámetro que ningún argumento
  fija sigue siendo un error de inferencia.
- `llms.txt` dice que `audio.played_ms` bajo `RAY_AUDIO_SINK=null` es un reloj de tiempo real.
- **Paquete `net` 0.17.2, como se publica**: de lo anunciado en 1.27.111 queda solo que
  `websocket.is_upgrade` busca `websocket` como token de `Upgrade`. `websocket.accept` **no**
  contesta `426` ni valida la versión: sigue como en 0.17.1 (con `Err` por no ser un upgrade no
  ha escrito nada). La validación completa del handshake queda para una versión menor. La doc
  del handler crudo usa `match` (el `?` que mostraba no compila en un handler que devuelve unit).

## 1.27.111 — 2026-11-21

- **`RAY_AUDIO_SINK=null` lleva tiempo real** (ray-daw #465): el sumidero nulo dormía la duración
  de cada trozo y `played_ms` avanzaba a 0,82–0,85× el reloj; ahora se acompasa contra un reloj
  absoluto y va a 0,999×. Las pruebas que alinean contra `played_ms` con la salida nula dejan de
  derivar.

- **El aviso de `extern` variádico sale en todos los módulos** (rayserial #473): antes solo si la
  declaración estaba en el archivo de entrada, y lo normal es tener los `extern` en un módulo
  aparte.
- **`url.escape_unsafe` limpia un `href` como el navegador** (raycrawl #469): quita espacios y
  controles de los extremos y los tabuladores y saltos de línea de dentro, en vez de
  codificarlos. Un `href` absoluto indentado en el HTML ya no se resuelve como relativo.
  **Cambio**: `escape_unsafe("  /a b\n")` da `/a%20b`, no `%20%20/a%20b%0A`.
- **Documentación**: `close(h)` de un `audio.open_input` es el del preludio, y su doc nombra las
  entradas de audio (ray-daw #466).
- **Paquete `db` 0.10.1**: `db/mysql` da el mismo texto con y sin parámetros para DOUBLE, FLOAT,
  DATETIME(n) y TIME(n) (raycdc #467) y gana `connect_timeout` / `connect_tls_timeout` (#472);
  `bson.decimal128_from_string` acepta 34 cifras seguidas de ceros (#470); `Bson.Raw` y
  `mongo.run_command_seq` para lotes ya codificados (#471).
- **Paquete `net` 0.17.1**: `websocket.is_upgrade(headers)` y `websocket.accept(headers, conn)`
  (raycdc #468).
- **Paquete `db` 0.10.2** (revisión previa a la release): un `connect` de `db/mysql` cuyo
  handshake falla o vence cierra el socket (antes un bucle de reconexión perdía un descriptor
  por intento); con parámetros, un DOUBLE de 1e15 o más con parte fraccionaria sale en decimal
  (`1000000000000000.5`) y el cero negativo sale `-0`, como en el protocolo de texto —
  comprobado contra MySQL 8.0—; un DATETIME/TIME sin decimales declarados que trae
  microsegundos ya no los pierde; el manifiesto declara el mínimo real, raylang 1.27.110 (decía
  1.27.81 y `db/mysql` usa `math.format_float`); `mongo.run_command_seq` arma el mensaje con una sola copia
  del lote.
- **Paquete `net` 0.17.2** (revisión): `websocket.is_upgrade` busca `websocket` como token de
  `Upgrade`, no como subcadena, y `websocket.accept` contesta `426 Upgrade Required` con
  `Sec-WebSocket-Version: 13` a una petición de otra versión (RFC 6455 §4.4).

## 1.27.110 — 2026-11-20

- **`net.tls_connect_opts(host, port, opts)`** (raygrpc #387): TLS de cliente con opciones por
  conexión. `TlsOptions { alpn, ca_pem, insecure }` (se parte de `net.tls_options()`): los
  protocolos ALPN a ofrecer, una CA propia en PEM —solo se confía en ella para esa conexión, sin
  tocar `SSL_CERT_FILE`, que es de todo el proceso— y el modo sin verificación, para desarrollo.
- **Nativo: una función de la raíz con el nombre de una del prelude ya no rompe los módulos.**
  Con un `fn try_call(…)` propio en `main.ray`, las funciones de un módulo o paquete que llamaban
  al `try_call` del prelude se compilaban como stubs que fallaban al ejecutarse (el build avisaba
  «emitted as stubs»). La VM no estaba afectada.

- **Paquete `net` 0.17.0 — gRPC con streaming, metadatos de respuesta, TLS y reflexión**
  (raygrpc #385, #386, #387):
  - Servidor: `route_stream` registra un handler `fn(ServerStream) -> Status` para
    server-streaming, client-streaming y bidireccional (`recv`, `send`, `idle`). Un handler que
    espera no bloquea las demás llamadas de su conexión.
  - Cabeceras y trailers de respuesta: `set_header` / `set_trailer` en un handler unario,
    `stream_header` / `stream_trailer` en uno de streaming.
  - `bind_tls(host, port, cert_pem, key_pem)`: gRPC sobre TLS con ALPN `h2`.
  - `net/grpc_reflection`: `enable(r, files)` añade la reflexión (`grpcurl list` y `describe`).
  - Cliente (`grpc_conn`): `Reply.headers` y `Reply.trailers` por separado; streams con
    `open_stream`, `stream_send`, `stream_close_send`, `stream_recv`, `stream_reply`,
    `stream_cancel`; `call_once_tls`; `connect_tls_opts` (una CA propia o sin verificación para
    una conexión). El paquete pide raylang 1.27.110.
  - **Cambio**: `Call` gana dos campos y `Reply` otros dos; un literal `Call { … }` o
    `Reply { … }` escrito a mano hay que completarlo.

- **Paquete `net` 0.16.0 — streaming sobre una conexión persistente** (raycrawl #370):
  `http.conn_stream` y `http.pool_stream` devuelven el `Stream` de siempre sobre una conexión
  keep-alive. Leído el cuerpo hasta el final, la conexión se reutiliza; cortar antes la descarta.
  Un crawler ya no abre un socket por página.
- **Paquete `db` 0.10.0 — comandos crudos en `db/mysql`** (raycdc #401): `command`,
  `next_packet`, `packet_error` y `socket` sobre la sesión ya autenticada. Una réplica de binlog
  se escribe sin repetir el handshake ni la autenticación.

- **`ray check` de un módulo suelto con una función de nombre de prelude**: `ray check
  packages/db/bson.ray` fallaba («argument 1 of 'get': expected [Field], got Map<…>») porque el
  `get` del módulo redefinía el del prelude para todo el archivo. Ahora da el mismo veredicto que
  dentro del proyecto, como ya pasaba con los nombres de builtin (raycdc #407).

- **Paquete `db` 0.9.0 — `db/bson` con `Decimal128` y subtipos binarios** (raycdc #402):
  - `Bson.Decimal128(bytes)` con `decimal128_to_string` y `decimal128_from_string`. Un
    `NumberDecimal` ya no hace fallar `mongo.find` (`unsupported BSON type: 19`).
  - `Bson.BinSub(subtipo, bytes)` para los binarios con subtipo (un UUID es `BinSub(4, …)`).
    **Cambio**: al decodificar, un binario de subtipo distinto de 0 llega como `BinSub` y no como
    `Bin`.
  - El codificador escribe sobre `bytesbuilder`: 2000 documentos de 11 KB, de 2141 ms a 66 ms en
    la VM.

- **Paquete `net` 0.15.1** (hallazgos de la re-medición de 1.27.108):
  - `webserver.serve_raw_on(listener, handler)`, `serve_raw_on_limits` y `serve_raw_with_on`
    (raycdc #406): el handler crudo sobre un listener ya abierto, para un WebSocket o un SSE en
    el puerto 0.
  - Con `quiet()`, el cliente que corta a mitad de la respuesta ya no deja
    `response: Broken pipe` en stderr (raycrawl #371).
  - `net/scram` deriva la clave con `crypto.pbkdf2_hmac_sha256` (raycdc #408).
  - `net/grpc_server` responde UNIMPLEMENTED a una ruta sin handler al llegar las cabeceras
    (raygrpc #385); antes un stream que no cerraba su lado esperaba hasta el plazo del cliente.

## 1.27.109 — 2026-11-20

- **`[app] display_name`** (ray-sublime #454): el nombre visible de la app aparte del identificador.
  Con `[package] name = "ray-sublime"` y `[app] display_name = "Ray Sublime"`, `ray bundle` nombra
  así la carpeta `.app`, `CFBundleName`/`CFBundleDisplayName`, el `Name=` del `.desktop`,
  `FileDescription`/`ProductName` del `.exe` y la etiqueta en iOS y Android; el binario, el id por
  defecto y los zips de `ray release` siguen con el nombre del paquete. Una instalación anterior
  conserva el nombre de su carpeta al actualizarse.
- **Interpolar un struct o un enum sin `Show`** (rayfocus #459): `"${kind}"` y `to_string(kind)`
  dan la forma por defecto (`Kind.Past`, `P { x: 1 }`), la misma que `print`. Antes era un error
  de tipo y obligaba a un `match` solo para registrar un enum. `q.to_string()` sobre un tipo con
  `Show` usa su `show`, igual que `to_string(q)`.
- **`std/protobuf`** (raygrpc #463): un varint de 10 octetos cuyo décimo octeto pasa de 1 no cabe
  en 64 bits y ahora es `Err` (se aceptaba descartando bits). El error del tipo wire no soportado
  sigue el formato del resto: `protobuf: unsupported wire type 3 of field 1 at byte 0`.
- **Aviso al declarar una variádica de libc** (rayserial #460): `extern "c" { fn fcntl(fd: int,
  cmd: int, arg: int) -> int; }` compila con un aviso (`fcntl`, `ioctl`, `open` con modo, `printf`
  y familia). En Apple arm64 esas llamadas no hacen nada o, en la VM, dejan el descriptor con
  banderas basura; la referencia lo dice ahora.
- **`std/notify` en headless** (rayfocus #458): con `RAY_UI_NOTIFY_PERMISSION=not_determined` lo
  programado espera fuera de `pending()`, como en iOS y macOS, y
  `RAY_UI_NOTIFY_PERMISSION_ANSWER=granted|denied` simula la respuesta al pedir el permiso.
- **`ray release --help` y `ray keygen --help`** (ray-daw #455) explican cada opción y salen con 0.
- **Documentación**: la clave de `ed25519_sign` (semilla o PKCS#8; raycert #461); un socket se
  cierra con el `close(h)` del preludio (#462); lo que necesita un `.app` de macOS para grabar y
  la conversión de frecuencia en `open_input` (ray-daw #457); `scope` espera a `spawn_local` y un
  ejemplo de trabajador aislado con canales (raycrawl #368); headless concede las alarmas por
  defecto en cualquier plataforma (rayfocus #377); no existen los argumentos de tipo explícitos
  (raysolve #358).

- **`to_string` de un valor con `Show` dentro de una interpolación** (raysolve #456):
  `"${to_string(v)}"` con un `v` struct o enum con `Show` (derivado, escrito a mano o por un bound
  `V: Show`) daba un error interno en la VM y no compilaba en nativo, porque `show` se aplicaba dos
  veces. Ahora da lo mismo que `print(to_string(v))`. También con texto alrededor, con un método
  encadenado (`"${to_string(v).len()}"`) y con interpolaciones anidadas.

## 1.27.108 — 2026-11-20

- **Bounds sobre traits genéricos** (raysolve #357): `fn first<V, S: Source<V>>(s: S) -> V`. Un
  trait con parámetros de tipo ya se podía declarar e implementar, pero no acotar con él; había
  que pasar las funciones a mano en un struct de closures. Ahora el bound lleva sus argumentos
  (`S: Source<V>`, `S: Source<int>`, `S: Source<[V]>`) en funciones, structs, enums e impls, y
  el parámetro que solo aparece en el bound se infiere del impl del tipo que se pasa. Si el
  impl no casa, el error lo dice: `Seven implements 'Source<int>', but 'store' requires 'S:
  Source<string>'`. Igual en la VM, el intérprete y nativo. Quedan fuera `dyn Source<V>` y, solo
  en nativo, acotar por un trait con métodos genéricos propios (`I: Iterator<int>`), que da un
  error de build con nombres en vez de fallar en `rustc`.
- Un parámetro de un `impl` puede llamarse como el del trait sin ser él: con `trait Source<V>`,
  `impl<V: Show> Source<string> for Boxed<V>` daba un error de firmas («is Boxed<V>, but the
  trait requires Boxed<string>») y ahora compila.
- **Cambio que puede romper código**: un trait con parámetros de tipo se nombra siempre con sus
  argumentos. `impl Source for X` y el bound `S: Source` a secas (con `trait Source<V>`) son
  ahora error; antes se aceptaban y dejaban el parámetro del trait sin resolver. El mensaje
  dice qué escribir: `write the bound as 'S: Source<…>'`.
- `size([:], 1)` con `fn size<V>(m: Map<string, V>, v: V)` infiere el mapa vacío del otro
  argumento, como ya hacía con `[]` (raysolve #358).
- En la VM, `net.tls_alpn` sobre una conexión cuyo cliente aún no ha hablado aparca la fibra
  en vez de esperar con el hilo: un cliente mudo ya no para a las demás fibras del servidor.
- Windows: `ui.set_menu_item` sobre el tag de un submenú lo habilita o deshabilita en vivo.
- **`std/ffi`: punteros que se pueden usar** (rayserial #394): `ffi.null()`, `ffi.is_null(p)`,
  `ffi.offset(p, n)`, `ffi.addr(p) -> u64` y `ffi.read(p, n) -> bytes`, que copia lo que hay en
  la dirección (la `struct dirent` de `readdir`). Y un parámetro de `extern` puede declararse
  `Option<ptr>`: `Option.None` pasa NULL. Antes un `ptr` no se podía construir, comparar con
  NULL ni leer, y había que declarar los parámetros como `u64` o copiar con `memcpy`. Igual en
  la VM, el intérprete y nativo. Un puntero que no sea NULL solo sale de una `extern`:
  `ffi.offset` sobre NULL es error, así que un programa sin `extern` sigue sin poder leer
  memoria arbitraria.
- **`try_recv(signals())` ve la señal en un bucle que no aparca** (rayserial #392): en la VM, un
  bucle cuya única espera era una llamada FFI (`poll(2)` por `extern`) o que giraba sin esperar
  no recibía nunca SIGTERM: `try_recv` y `select_timeout(…, 0)` daban vacío hasta que el
  programa dormía con `time.sleep`. Ahora las señales pendientes se entregan antes de mirar el
  canal, como ya pasaba en nativo.
- **La inferencia no depende del orden de los argumentos** (raysolve #358): `count(empty(), a)`
  infiere el tipo de `empty()` de `a`, igual que `count(a, empty())`. Un argumento que no puede
  tiparse solo (una llamada genérica sin argumentos, `[]`, `Option.None`) espera a que los demás
  fijen el parámetro de tipo. En nativo, `p("s", empty())` con `p<B>(w: B, y: [B])` dejaba de
  compilar con «cannot find type `B`»; ya compila.

- **Submenús** (ray-daw #453): `ui.submenu(título, items)` es un item que abre un submenú. Se
  anidan, pueden ir vacíos y valen en la barra de menús, el menú de aplicación y los menús
  contextuales, en macOS, Linux y Windows. `MenuItem` gana dos campos (`children`,
  `opens_submenu`): quien lo construya con un literal de struct en vez de `ui.item` tiene que
  añadirlos.
- **Documentos recientes** (ray-daw #453): `ui.note_recent(ruta)`, `ui.recent_documents()` y
  `ui.clear_recent()`. En macOS es la lista del sistema (el menú del Dock, «Ítems recientes»,
  Finder); en Linux y Windows `std/ui` guarda los diez últimos y avisa al sistema.

- **ALPN en el lado servidor** (raygrpc #384): `net.tls_accept_alpn(h, cert, key, ["h2"])` anuncia
  los protocolos que habla el servidor y `net.tls_alpn(h)` dice cuál se negoció. `tls_accept` no
  anuncia ninguno, y por eso grpcurl y los clientes gRPC de `net` rechazaban un servidor raylang
  por TLS.
- **`std/process` y `std/update` en apps de móvil** (rayfocus #373): importar cualquiera de los dos
  impedía empaquetar para iOS y Android sin `--allow-stubs`. Allí los procesos del SO no existen,
  así que `process.run`, `stream`, `spawn_detached`, `update.relaunch` y `update.apply` devuelven
  `Err` al llamarse y el programa empaqueta sin más. Lo mismo con `--without process` en escritorio.
- `update.current()` y `update.app_id()` dan la versión y el id de `ray.toml` en los bundles de
  iOS y Android; valían `"dev"` y `""` (rayfocus #374).
- **`notify.error_kind(e)`** (rayfocus #376) clasifica el `Err` de `std/notify` en `Unavailable`,
  `Denied`, `Past`, `Invalid` u `Other`, para no tener que buscar palabras en el mensaje. La
  documentación de `schedule` cuenta lo que pasa con el permiso sin decidir: la notificación
  espera la respuesta del usuario y `pending()` no la lista hasta entonces.
- `ray check src/modulo.ray` da el mismo veredicto que `ray check` del proyecto cuando el módulo
  define una función con nombre de builtin (`fn send`): dentro de su módulo esa función tapa al
  builtin, y suelto el archivo ligaba la llamada al builtin. `ray_check` del MCP acepta un módulo
  sin `main` (raycdc #407).
- **Icono de macOS por tamaños** (ray-daw #452): `[app] icon` (o `--icon`) admite un `.icns` o un
  `.iconset` hechos a mano, y `[app.macos] icon` le da a macOS el suyo mientras los demás
  sistemas siguen con el PNG. `ray bundle --help` y `llms.txt` dicen qué tamaño pide el PNG.
- **Paquete `db` 0.8.1 — `db/mongo`** (raycdc #451): `run_command` corre en la base de la
  conexión (añade `$db` si falta) y una respuesta `ok: 0` es `Err`; antes el rechazo del servidor
  volvía como `Ok`.
- La referencia decía que `blocking` añade ~0,5 µs por llamada en la VM; allí es inerte y no
  añade nada (rayserial #396).

## 1.27.107 — 2026-11-18

- **std/audio: desenchufar el dispositivo de una salida** (ray-daw #450, macOS). Al desconectar
  los audífonos con una salida de baja latencia abierta, el audio seguía saliendo entrecortado y
  a un tercio de la velocidad, y `write` devolvía `Ok` como si nada. Ahora el runtime vigila el
  dispositivo: una salida abierta sin elegir dispositivo se muda sola al nuevo por defecto
  (también cuando el usuario lo cambia), y una abierta con `open_device` termina con
  `Err("audio: the output device was disconnected")` en `write`, `played_ms` y compañía. Antes
  esa salida descartaba el audio en silencio, con un aviso en stderr.
- **Documentación** (rayserial #393, raycdc #405): la referencia y `llms.txt` nombran las
  funciones variádicas que `extern` no puede llamar (`ioctl`, `fcntl`, `open` con `O_CREAT`) y
  cómo fallan en Apple arm64; el manual explica los rangos de versión (`^0.13` no admite 0.15) y
  qué pasa cuando dos requisitos del mismo paquete no coinciden.

## 1.27.106 — 2026-11-17

- **`while let`** (raysolve #357): `while let Option.Some(x) = it.next() { … }` repite mientras
  la expresión case con el patrón. Admite `break`, `continue` y etiqueta, y `ray fmt` lo conserva.
- **Supertraits** (raysolve #357): `trait Version: Ord + Show { … }`. Implementar `Version`
  exige implementar `Ord` y `Show`, y un bound `V: Version` deja llamar los métodos de los tres.
- Un `while let` cuyo patrón casa siempre (`while let (a, b) = par() { … }`) es un bucle que
  sale por `break`.
- Un trait con parámetros de tipo usado como bound (`S: Source<V>`) o tras `dyn` sigue sin
  estar soportado, pero el error ya lo dice en vez de «expected '>'».

- **La inferencia llega a dos sitios más** (raysolve #358): una variante sin datos dentro de un
  struct genérico, en una función genérica (`Seg { lo: Bound.Incl(v), hi: Bound.Unbounded }`),
  y un `[]` u `Option.None` dentro de un arreglo, que toman el tipo de sus hermanos
  (`[[1, 2], []]`). Antes pedían un `let` anotado.

- `ray test tests/x.ray` en un paquete-librería (sin `src/main.ray`) encuentra los módulos de
  `src/`, como ya hacía `ray test` a secas (raysolve #361).
- `kv.save()` crea la carpeta del archivo si falta, y un fallo dice qué ruta no se pudo
  escribir (rayfocus #375).
- `ray doc sleep` (y `floor`, `now`…) dice de qué módulo es la función y cómo importarla, en vez
  de presentarla como un global que el compilador no conoce (ray-sublime #411). `ray doc
  try_join` tiene texto, y el de `spawn_isolated` dice que los canales cruzan dominios.
- Aceptar sobre un listener de otro dominio da el mismo error en la VM y en nativo: `invalid
  handle` (raycrawl #369).
- `ray bundle --android` / `--ios` comprueba antes de compilar que los targets de Rust están
  instalados y dice cómo añadirlos, en vez de dejar salir el error de cargo (rayfocus #378).
- Documentación: un ejemplo de iterador propio en la referencia y en `llms.txt` (raysolve #362),
  el coste de una llamada FFI y cuándo declarar `blocking` (rayserial #396), y qué hace
  `notify.schedule` con el permiso sin decidir o una hora pasada (rayfocus #376).

## 1.27.105 — 2026-11-17

- **`std/midi`: varios `send` seguidos llegan todos, uno por lectura** (ray-daw #446). En macOS
  un acorde o un Note Off y un Note On del mismo instante llegaban juntos como un solo mensaje
  y la lectura siguiente no volvía nunca.
- **`std/audio` ya no crepita con hints de 20 a 40 ms en macOS** (ray-daw #449). Los búferes de
  la cola nunca son menores que un ciclo del dispositivo; con esos hints lo encolado sube unos
  35 ms (el suelo real pasa de ~50 a ~85 ms; por debajo de 20 ms sigue el camino de baja
  latencia). `RAY_AUDIO_TRACE=1` dice el tamaño de los búferes, y la línea de baja latencia
  dice `underruns` como la del camino normal.

## 1.27.104 — 2026-11-17

- **`audio.duck_others(on)` (pepa #346)**: baja el volumen de la música de otras apps mientras
  suena una alarma o una indicación, y lo devuelve al terminar. iOS (opciones de la sesión de
  audio) y Android (foco de audio, con un shell regenerado); en el escritorio es un `Ok` sin
  efecto.
- **Sonidos del sistema en Android (pepa #331)**: `ui.system_sounds(kind)` lista los tonos de
  notificación, alarma o llamada del teléfono, `ui.play_system_sound(id)` toca uno (o el que el
  usuario tiene por defecto) y `ui.stop_system_sound()` lo para. Solo Android, con un shell
  regenerado: iOS no deja usar los tonos del sistema y allí dan `Err`.
- **`ui.import_map` mapea los patrones de `exports` (pepa #421)**: `"./strings/*":
  "./strings/*.js"` da una entrada por cada archivo del paquete que encaja, así que
  `import "@raylang/elements/strings/es"` resuelve como con un bundler en vez de dar 404.
- **`audio.watch()` y `audio.next_change(h)`**: el programa se entera cuando se enchufa o se
  desenchufa un dispositivo de audio, o cambia el por defecto, sin tener que consultar la lista
  cada poco. La documentación dice además qué pasa con una salida abierta cuyo dispositivo
  desaparece.
- `RAY_AUDIO_DEVICES=a,b` declara dispositivos de prueba: `audio.devices()` lista esos y, con
  el sumidero o la fuente de pruebas, abrir un id que no está da `Err`. Así se puede probar la
  rama de error de un selector de dispositivo sin hardware.
- Con `RAY_AUDIO_TRACE=1`, el resumen de una salida ya no se pierde si el programa termina
  nada más cerrarla.
- **Cerrar un handle de lectura desde otra fibra despierta al lector** en Linux y Windows (VM
  y nativo) y en un binario nativo sin red de macOS (antes se quedaba esperando si no llegaban datos): una entrada
  de audio o MIDI, la salida de un proceso hijo o la vigilancia de dispositivos.

## 1.27.103 — 2026-11-17

- `ui.accept_drops` y el evento `"drop"` llegan a **Linux y Windows**: los archivos soltados
  sobre la ventana entregan su ruta también allí.
- **`audio.queued_ms(h)`**: lo que el programa ha escrito y aún no ha sonado. Con ello la muestra
  que suena es «escritas − queued», también después de un `flush` o de un hueco; `played_ms` es
  el reloj del dispositivo y en macOS e iOS cuenta además el silencio de relleno.
- **`std/alarm`: un botón propio en la alarma.** `a.action = "taken"` y `a.action_label = "Ya la
  tomé"` añaden un botón cuya respuesta llega como `action == "taken"`, distinta de «detener».
  En Android es el primer botón; en iOS ocupa el sitio de posponer. Con `a.action_opens = true`
  el botón además abre la app. Desde iOS 26.1 el sistema
  pone su propio botón de detener y no muestra `stop_label`: la documentación lo avisa.
- La traza `RAY_AUDIO_TRACE=1` de macOS dice `underruns N` (las veces que el flujo se quedó sin
  datos) en lugar de `gaps`, que marcaba 0 con el audio entrecortado.
- **`ui.accept_drops(h, true)`** (macOS): los archivos soltados sobre una ventana llegan al
  programa como evento `"drop"`, con sus rutas (`ui.drop_paths(e)`) y el punto donde cayeron
  (`ui.drop_point(e)`). La página sola recibía el archivo sin su ruta.
- **`ui.set_menu_title(tag, title)`** cambia el texto de un elemento de menú ya declarado, sin
  rehacer el menú ni perder su estado: «Deshacer» puede decir qué deshace.
- Usar una palabra reservada como nombre (`fn import(…)`, un parámetro `for`) da un error que lo
  dice: «'import' is a reserved word and cannot be used as an identifier».
- `std/midi`: la documentación explica que un programa puede leer lo que envía a sus propios
  puertos virtuales, que dentro de un sandbox sin acceso al servidor MIDI no llega nada, y que
  los ids de CoreMIDI pueden ser negativos.

## 1.27.102 — 2026-11-16

- `std/midi` en Android entrega un mensaje completo por lectura, como el resto de sistemas,
  aunque el sistema los traiga juntos o partidos.
- Una salida de audio de baja latencia en mono suena por los dos altavoces, y al cerrarse
  devuelve al dispositivo el tamaño de búfer que tenía.
- Si se desenchufa el dispositivo de una salida de baja latencia (o de una abierta con
  `open_device`), `write`, `drain` y `close` ya no se quedan colgados.
- `midi.next_change` devuelve `Err` cuando la vigilancia termina, en vez de avisar sin parar.
- **`std/audio` con baja latencia** (macOS): un hint de 3 a 19 ms lleva la salida directa al
  dispositivo, con búferes de 32 a 128 frames, y la cola entre `write` y el altavoz baja de
  ~55 ms a unos 4 ms (hint 5) u 8 ms (hint 10). La entrada entrega bloques de 32 frames cada
  milisegundo en vez de ráfagas cada 20 ms. Es lo que hace falta para tocar un instrumento en
  directo o escucharse al grabar. En el resto de sistemas el hint se acepta y sube a su suelo.
- Una salida Bluetooth en macOS recibe siempre 80 ms de latencia como poco: con menos
  crepitaba, y la traza no lo veía.
- **`std/audio` deja elegir el dispositivo**: `audio.devices()` lista los dispositivos con sus
  canales, su frecuencia y cómo están conectados (`transport`: integrado, USB, Bluetooth…), y
  `audio.open_device(id, …)` y `audio.open_input_device(id, …)` abren uno concreto en vez del
  por defecto. En macOS, Linux, Windows y Android; en iOS la lista sale vacía.
- En Linux, grabar directamente de una tarjeta (`plughw:` o `hw:`) no entregaba nada: la
  captura no llegaba a arrancar. Y si el dispositivo de entrada desaparece, `audio.read`
  devuelve el fin de flujo en vez de quedarse esperando.
- **`std/midi` en Android**: dentro de la app (`ray bundle --android`), con los dispositivos
  USB y los Bluetooth que el sistema ya tenga emparejados. Sin puertos virtuales. Hay que
  regenerar el shell.
- **`std/midi` en Linux y Windows**: el secuenciador de ALSA y WinMM, con la misma API. En
  Linux hay puertos virtuales y aviso de cambios como en macOS. Windows no tiene puertos
  virtuales (`create_input` y `create_output` devuelven un error que lo dice) y `watch` detecta
  los cambios comparando la lista de dispositivos una vez por segundo.
- **`std/audio` graba también en Linux, Android y Windows**: `audio.open_input` usa ALSA,
  AAudio y WASAPI, con la misma forma que en macOS e iOS. En Android la app declara el permiso
  con `[android] record_audio = true` y el diálogo sale la primera vez que se abre una entrada;
  sin permiso, `open_input` devuelve un error que lo dice. Si el dispositivo no captura en el
  formato pedido, se captura en s16le y se convierte.

## 1.27.101 — 2026-11-15

- **`std/midi`** (macOS e iOS): `midi.inputs()` y `midi.outputs()` listan los puertos,
  `midi.open_input(id)` + `midi.read(h)` leen mensajes con su marca de tiempo aparcando la fibra,
  y `midi.open_output(id)` + `midi.send(h, bytes)` envían. Un programa puede ofrecer puertos
  virtuales (`create_input`, `create_output`) y enterarse de que se conectó o desconectó un
  dispositivo (`watch`, `next_change`). En Linux, Windows y Android aún no hay backend.

- **`std/audio` graba** (macOS e iOS): `audio.open_input(rate, channels, format, latency_ms)`
  abre el micrófono o la interfaz de audio por defecto, `audio.read(h)` devuelve lo capturado
  aparcando la fibra hasta que haya datos, y `audio.recorded_ms(h)` es el reloj de captura, para
  alinear una toma con lo que sonaba. En iOS, `[ios] audio_session = "play_and_record"`. En
  Linux, Android y Windows `open_input` devuelve un error hasta que llegue su backend.
- **Una tupla o un `Option` son clave de `Map`**: `Map<(int, int), V>` para una rejilla,
  `Map<(string, Pos), int>`, `Map<Option<int>, string>`, y también como campo de un tipo con
  `@derive(Eq, Hash)`. Las tuplas ordenan elemento a elemento y `None` va antes que `Some`.
  `@derive(Hash)` acepta ya campos tupla y `Option`.

- **El binario nativo compila cuando una closure local se llama igual que una función
  genérica**: con un `fn f<T>(…)` en el programa, llamar a un parámetro `f: fn() -> …` fallaba
  en el build con un error de `rustc`.

## 1.27.100 — 2026-11-15

- **Un `Map` con clave genérica funciona en los tres motores, y lo que no es clave es un error
  de tipos**: `fn count<P: MapKey>(xs: [P])` declara que `P` sirve de clave con el bound nuevo
  `MapKey` (lo cumplen `int`, `string`, `char`, `bool` y `bytes`). Antes `Map<P, V>` se aceptaba
  con cualquier `P`: el binario nativo no compilaba ni con un `int`, y la VM terminaba con un
  error interno al usar un struct. **Cambio que puede romper**: un `Map<P, V>` genérico sin el
  bound deja de compilar; el error dice qué añadir.
- **Un tipo propio puede ser clave de `Map`**: basta `@derive(Eq, Hash)` y que sus campos sean
  claves (`Map<Pos, string>`, `Map<PkgVer, int>` con structs anidados, enums con payload). El
  mapa compara por estructura y guarda una copia de la clave. Antes solo valían
  `int`/`string`/`char`/`bool`/`bytes`, y en código genérico quedaba `std/collections/dict`,
  mucho más lento. Funciona igual con `ray run` y en el binario nativo.

## 1.27.99 — 2026-11-14

- **`ray fmt` ya no borra código tras una cadena interpolada**: `"id-${n}".to_upper() + "!"`
  quedaba en `"id-${n}"` y `"${x}".len()` en `"${x}"` — a veces el programa seguía compilando y
  hacía otra cosa. Se conservan la llamada, el índice y el `+` que siguen a la cadena.
- **Convertir a `dyn` el resultado de una llamada, un campo o un índice funciona**:
  `let s: dyn Shape = square(2)` daba un error interno, y con un campo (`let s: dyn Shape = b.sq`)
  el programa corría con un valor equivocado. También en binarios nativos.
- **`for` sobre un iterador propio cuyo `impl` lleva bounds** (`impl<V: Ord> Iterator<V> for …`):
  daba un error interno en `ray run` y no compilaba en nativo.
- **`print` usa el `impl Show` del tipo**: imprimía la forma por defecto (`Plain { n: 1 }`) aunque
  `to_string` y `"${x}"` usaran `show`; también dentro de arreglos, `Option` y `Result`. Y
  `to_string(p)` y `"${p}"` aceptan un `p: P` con `P: Show` en código genérico.
- **`std/protobuf`: `parse` nunca aborta el programa**: una entrada cortada o malformada (varint
  truncado o de más de 10 octetos, un valor que pasa del final, el campo 0) es siempre un `Err`
  que dice el byte, igual en `ray run` y en nativo. Antes un mensaje de la red podía tumbar un
  servidor, y un campo cortado se aceptaba con menos bytes.
- **Aviso cuando una dependencia queda fuera del rango que pide otro paquete**: si `db` pide
  `net = "^0.13.0"` y el proyecto `net = "^0.15.0"`, se usa 0.15 —hay una versión por paquete— y
  ahora `ray` lo dice en vez de «dependencies up to date». La referencia explica los rangos
  (`^0.13` excluye 0.15) y cómo se resuelve un conflicto.
- **Genéricos en binarios nativos**: `xs.contains(x)` y `xs.position(x)` dentro de una función
  genérica (`fn has<P: Eq>(xs: [P], x: P)`) y el valor que devuelve un campo función de un struct
  genérico (`prov.deps("x")` con `Provider<P>`) ya compilan con `ray build --native`; antes solo
  funcionaban con `ray run`.
- **Un trait de otro módulo vale como bound con su nombre calificado**: `fn twice<T: m.Codec>(v: T)`
  era un error de sintaxis y obligaba a `from m import Codec;`.
- **Los errores de `@derive` señalan el `@derive`**: un campo que no se puede derivar (un
  arreglo en `@derive(Hash)`, un `Map` en `@derive(Eq)`) daba el error en una línea inexistente
  (`50999995:1`) y a veces atribuido a otro módulo. Ahora dice el trait, el tipo y el campo.
- **Paquete `db` 0.8.0 — `db/mysql`**: la sesión negocia `utf8mb4` (los emoji volvían como `?`);
  `query_opt` distingue un `NULL` de `''` y `exec_opt` escribe un `NULL`, como en postgres y
  sqlite; `query_bytes` lee columnas BLOB/BINARY, y un valor que no es UTF-8 leído con `query`
  es un error en vez de una cadena vacía sin aviso; un `BIGINT UNSIGNED` ≥ 2^63 en una consulta
  con parámetros ya no aborta el programa.
- **Paquete `db` 0.8.0 — `db/mongo`**: `connect_auth` y `pool_auth` autentican contra una base
  (`admin`, el `authSource`) y operan en otra. Antes había que conectar con `"admin"` y las
  escrituras acababan en `admin.<colección>` sin aviso.
- La referencia ya no atribuye a `db/mongo` un `pool_tx` que no existe.
- **`ray bundle --ios` genera un proyecto que App Store Connect acepta**:
  - `[app] build = 42` (o `--build N`) es el número de compilación (`CFBundleVersion`; en Android,
    `versionCode`), que la tienda exige distinto en cada subida. Antes era siempre 1.
  - El proyecto lleva el manifiesto de privacidad (`PrivacyInfo.xcprivacy`) con lo que usa el
    runtime; `[ios] privacy_manifest` aporta uno propio.
  - `[ios] devices = ["iphone"]` y `[ios] orientations = ["portrait"]` eligen dispositivos y
    orientaciones. **Cambio**: el Info.plist declara ahora las orientaciones (en el iPhone,
    vertical y los dos apaisados; en el iPad, las cuatro), que antes no declaraba.
  - `[app.plist.en]`, `[app.plist.es]`… dan los textos de permisos y el nombre en cada idioma.
  - Una clave de `[app.plist]` que el shell ya escribe la sustituye; antes quedaba duplicada.
  - El icono sale sin canal alfa (compuesto sobre `[ios] background`, o blanco).
- **`std/locale`**: `locale.preferred_languages()` da los idiomas del sistema (`["es-CL", "en-US"]`)
  en macOS, iOS, Android, Windows y Linux, y `locale.pick(["en", "es"], "en")` elige entre los
  que el programa tiene. Para los textos que salen del programa y no de la página:
  notificaciones programadas, alarmas, menús.
- **`std/image`**: `image.encode_png_rgb(img, background)` escribe un PNG sin canal alfa.
- **`Result.err()`**: el gemelo de `ok()` — el error como `Option`, para mirarlo sin un `match`.
- **`std/resilience`: `retry_if` y `retry_with`**: se elige qué errores se reintentan (un 503 sí,
  un 404 no), se sabe en qué intento va y se puede dar la espera (un `Retry-After`) o registrar
  el reintento.
- **`regex.escape(s)`**: cita un texto para usarlo literal dentro de un patrón.
- **`std/url`: `normalize` y `escape_unsafe`**: la normalización del RFC 3986 (`HTTP://H:80/%7e`
  → `http://h/~`), para no tratar la misma URL como dos, y el escape de un `href` escrito a mano
  (espacios, no ASCII) sin tocar las barras.
- **`charset.decode_lossy`**: un octeto suelto ya no pierde la página entera: se sustituye por
  U+FFFD, como en un navegador, y la función dice cuántos sustituyó.
- **`text.words` corta en los mismos espacios que quita `trim`**: el espacio duro (U+00A0) y los
  demás espacios Unicode separan palabras; antes solo los ASCII.
- **`std/fs`: archivos y carpetas con permisos desde que nacen**: `write_file_mode(p, s, 384)`
  deja una clave privada en 0600 sin que exista un instante legible por todos, y
  `mkdir_mode(p, 448)` crea una carpeta 0700.
- **`net.tls_peer_chain(h)`**: la cadena de certificados que presentó el servidor, en DER —
  huellas, clave pública, extensiones e intermedios—, con TLS 1.2 y 1.3.
- **`std/crypto` verifica las firmas de las cadenas reales**: ECDSA P-384 (`ecdsa_verify`,
  `ecdsa_verify_asn1`) y RSA con SHA-384/512 (`rsa_pkcs1_verify_with`, `rsa_pss_verify_with`).
  **Ed25519 en PKCS#8**: `ed25519_sign` y `ed25519_public_key` aceptan la clave de
  `openssl genpkey` tal cual, y hay `ed25519_generate`, `ed25519_seed_of` y `ed25519_pkcs8_of`.
- **`std/protobuf` completo para mensajes reales**: `write_varint` acepta negativos (antes
  abortaba y aconsejaba `write_fixed64`, que es otro tipo y el receptor lo descarta); `write_sint`
  (zigzag), `write_float`/`write_double`, campos repetidos empaquetados, submensajes
  (`write_message`/`get_message`), `get_all`, `read_varint`; `PbField` se puede imprimir.
- **`std/binary` (nuevo)**: enteros de 16/24/32/64 bits y floats de 32/64 en `bytes`, little- y
  big-endian, para leer y para escribir sobre un `BytesBuilder` — WAV, AIFF, cabeceras de red.
  **`math.float32_bits`/`float32_from_bits`** convierten a precisión simple (el `float` de
  protobuf, una muestra `f32le`).
- **`process.self_pid()`**: el pid del proceso en curso, sin lanzar un shell para averiguarlo.
- La documentación de concurrencia dice lo que faltaba: los canales cruzan dominios (así se habla
  con una tarea de `spawn_isolated`), sus hijas heredan el dominio, `scope` espera también las de
  `spawn_local`, y qué devuelve `try_join`. `llms.txt` nombra las firmas P-256/RSA y explica
  `pem`, `keychain`, `qr` y `bigint`; `to_bytes` figura como método (`"RIFF".to_bytes()`).

- **Convertir a `dyn` el resultado de una llamada con punto o de un operador también funciona**:
  `let d: dyn Shape = foo.make()`, `total(q.grow(1))` y `let e: dyn Shape = q + q` terminaban en
  un error interno.
- **`"${x}"` con `x: T` solo sigue el bound `Show`**: otro trait con un método `show` daba un
  error de tipos confuso en vez de decir que `T` no se convierte a texto.
- **El error de `@derive` nombra solo los campos culpables** (antes, también uno cuyo tipo
  fuera parte del nombre de otro: `In` dentro de `Inner`).
- **El aviso de rango incumplido de una dependencia ya no culpa a una versión sustituida**: solo
  cuentan los rangos del `ray.toml` de la versión de cada paquete que queda en uso.
- **`url.normalize` deja en mayúsculas los escapes del host**, como los de la ruta y la query.

## 1.27.98 — 2026-11-14

- **La VM es más rápida en bucles, structs y `match` (M454)**. La aritmética sobre variables
  locales, las guardas de `if`/`while`, el acceso a campos y los brazos de un `match` sobre enum
  (también `Option` y `Result`) se ejecutan en menos instrucciones y sin copiar valores: un bucle
  entero cuesta un 40 % menos, un `match` sobre enum menos de la mitad, y leer un campo un 30 %
  menos; un programa completo, en torno a un 20 % menos. `ray run`, `ray test` y `ray dev` lo notan; los binarios nativos no cambian.

## 1.27.97 — 2026-11-14

- **`m.get(k).unwrap_or(d)` es 3–4× más rápido en la VM (M453)**: la lectura con valor por defecto
  ya no pasa por un `Option` intermedio cuando el default no lleva llamadas (igual que
  `m.get_or(k, d)`). El bucle de despacho de la VM va además un 5–6 % más ligero en general.
- **`m.get(k).unwrap_or(f(m))` ya no rompe un binario nativo**: cuando el valor por defecto
  modificaba el mismo mapa, el nativo moría con «RefCell already borrowed»; la VM lo permitía.

## 1.27.96 — 2026-11-13

- **Binarios nativos más rápidos en código con abstracciones (M451)**. Los literales de string ya
  no se crean en cada uso (comparar con un literal, 12× más rápido; `contains` y las consultas a
  un `Map` con clave literal, sin reserva); las funciones genéricas con bound (`fn f<T: Trait>`)
  se especializan en vez de despachar dinámicamente; los enums cuyos datos son escalares viajan por
  valor (crear uno y hacer `match`, 8× más rápido); y los bucles sobre arreglos con `if`,
  escrituras o rejillas `g[y][x]` evitan trabajo repetido por elemento (una rejilla 2D, 1,5× más
  rápida; rellenar un arreglo con `push`, casi 3×). El resultado de los programas no cambia.
- **Un tipo llamado como un tipo de Rust compila a nativo**: `struct Rc`, `struct Vec`,
  `struct String`, `enum Box`… rompían `ray build --native` con cientos de errores de rustc.
- **Los binarios del banco de sondeo ya no están en el repo**: con la PR de las closures se
  colaron 31 ejecutables compilados (42 MiB) en `benchmarks/probe/`; se dejan de versionar (los
  regenera `./run.py --build`).
- **El aviso de resultado descartado ya no salta con `join(tarea);`**: esperar una tarea se
  llama por su efecto; el aviso queda para el `join` de strings.
- **Una closure como valor de una rama compila a nativo**: `let f = if (c) { fn(x: int) -> int
  { … } } else { fn(x: int) -> int { … } };` (o en los brazos de un `match`) rompía `ray build
  --native` con un error de rustc sobre el código generado.

## 1.27.95 — 2026-11-11

- **`std/alarm`: el id de una alarma admite `|` (pepa #347)**, y cualquier texto sin tabuladores
  ni saltos de línea, igual que un id de `std/notify`. Antes `schedule` lo rechazaba sin que la
  documentación lo dijera. `schedule` documenta ahora sus motivos de `Err`. Una posposición en
  curso guardada por el shell de Android de 1.27.93/1.27.94 se migra al abrir la app.

## 1.27.94 — 2026-11-10

- **`ray.toml`: arrays en varias líneas, y las claves móviles en la referencia (pepa #344 y #345).**
  Un array del manifiesto puede partirse en líneas y llevar coma final, como en TOML (antes era
  «must be an array» sin decir por qué). `[ios] sounds` y `[android] sounds` admiten `*` en el
  nombre del archivo (`"tones/*.wav"`), y `ray bundle --ios` avisa de un sonido de más de 30 s
  o en un formato que iOS no reproduce. REFERENCE gana la tabla de claves de `ray.toml` para
  apps móviles (`audio_session` y cómo se combina con `background_audio`, `background`, `sounds`…).

- **`std/alarm` en iOS 26+ (M448 fase b, pepa #341)**: la shell de `ray bundle --ios` arma las
  alarmas con **AlarmKit** — la alerta la pinta y la hace sonar el sistema, en bucle, con la app
  cerrada y atravesando silencio y Concentración, con «detener» y, si se pide, «posponer». La
  respuesta llega como evento `"alarm"` (`"stop"` / `"snooze"`); con la app cerrada el sistema
  la despierta en segundo plano y el programa la recibe ahí. `request_permission` muestra el
  diálogo del sistema; `sound` es un archivo de `[ios] sounds`. El shell lleva una fuente Swift
  (`RayAlarm.swift`) y `NSAlarmKitUsageDescription` solo si el programa importa `std/alarm`.
  Antes de iOS 26 sigue siendo `"unsupported"`. Los botones requieren una app firmada con un
  team (`[ios] development_team`).

## 1.27.93 — 2026-11-10

`std/alarm`: alarmas del sistema que suenan con la app cerrada, en Android (M448, fase a).

- **`std/alarm`: alarmas del sistema que suenan con la app cerrada (M448, fase Android; pepa #341).**
  Una alarma suena en bucle, con el volumen de alarma, hasta que el usuario responde, también con
  la pantalla bloqueada y la app cerrada: `alarm.schedule(a, Trigger.At | Daily | Weekly)`,
  `cancel`, `pending`, y la respuesta (`"stop"`, `"snooze"`, `"timeout"`, `"missed"`) como evento `"alarm"`
  (`alarm.event_response(e)`), en cola para el siguiente arranque si la app estaba cerrada.
  Android: `setAlarmClock` + servicio en primer plano (`USAGE_ALARM`) + pantalla de alarma sobre
  el bloqueo, con rearme tras reiniciar; los permisos de alarma solo se declaran si el programa
  importa `std/alarm`. iOS y escritorio responden `"unsupported"` (AlarmKit de iOS 26 llegará
  después); la documentación explica el rodeo de audio en segundo plano y sus límites.

## 1.27.92 — 2026-11-10

Shell de iOS: fondo de arranque y de ventana, sesión de audio configurable y sonidos propios en `std/notify` (M447); `ui.next_event_timeout(0)` ya no espera (pepa #342).

- **`ui.next_event_timeout(0)` vuelve enseguida (pepa #342).** `0` significaba «sin plazo» y un bucle
  que «mira» la cola antes de su tick se quedaba esperando para siempre. Ahora `0` = sin esperar
  (como `select_timeout(chs, 0)`), un valor negativo = sin plazo, y `ui.try_next_event() ->
  Option<UiEvent>` da el evento ya encolado sin bloquear. Igual en VM, intérprete y nativo.

- **Shell de iOS: fondo, sesión de audio y sonidos propios (M447; pepa #334, #336 y #331).**
  `[ios] background = "#rrggbb"` (y `background_dark`) pintan la pantalla de arranque y la vista
  bajo la página, el webview es transparente y `ui.Options.background` también llega a la shell:
  se acabó el destello blanco al abrir. `[ios] audio_session = "playback" | "playback_mix"` elige
  la categoría de la sesión sin el modo en segundo plano; `playback_mix` añade `MixWithOthers`
  (la app suena con el interruptor de silencio sin cortar la música de otras). `std/notify`:
  `Notification.sound_name` (iOS, un archivo de `[ios] sounds`) y `Channel.sound` (Android, un
  archivo de `[android] sounds` en `res/raw`, por canal) para un sonido propio; `notify.channel(id,
  name)` construye un canal con los valores por defecto. **Cambio**: `Channel` gana el campo
  `sound` (un literal de struct debe darlo, `sound: ""`). El manifiesto ya no corta en un `#`
  dentro de comillas.

## 1.27.91 — 2026-11-10

Notificaciones locales y programadas (`std/notify`, M442), la ronda de pepa 1.27.90 (M445: avisos del compilador, `@derive(ToJson)` con contenedores, `Map.clear`, viewport iOS, `ui.haptic`, `ray dev --device`) y `std/charset` (M446), más la actualización de SQLite por `cargo audit`.

- **`std/charset`: codificaciones heredadas (M446, ray-sublime #317).** `decode(bytes, label)`,
  `encode(text, label)` y `labels()` con las tablas del WHATWG Encoding Standard (`encoding_rs`):
  Windows-125x, ISO-8859-x, KOI8-R/U, Shift_JIS, EUC-JP, EUC-KR, GBK, GB18030, Big5, UTF-16… Las
  etiquetas admiten los alias del estándar (`latin1`, `cp1252`, `sjis`); un octeto malformado o
  un carácter sin representación es `Err` con su posición. Idéntico en VM y nativo; feature
  `charset` (por defecto; `--without charset` → `Err`).
- **Ronda pepa 1.27.90 (M445; hallazgos #321, #322, #323, #328, #331 y #332).** El compilador
  **avisa** del resultado descartado de una función pura (`sort(xs);`, `xs.sort();`, `s.trim();`,
  `xs.map(f);`… devuelven un valor nuevo y no tocan su argumento): `warning at L:C: …` en stderr
  tras compilar, sin cambiar el código de salida, y severidad *Warning* en el LSP; `llms.txt` lo
  dice junto a la lista de las que sí mutan. `@derive(ToJson)` admite campos `[T]`, `Option<T>`
  (`null`) y `Map<string, T>`, anidados. `Map` gana `clear()`. El shell de iOS deja el webview a
  pantalla completa (`contentInsetAdjustmentBehavior = Never`): con `viewport-fit=cover` el
  viewport perdía las zonas seguras (93 pt en blanco bajo una barra inferior). `ui.haptic(kind)`
  hace vibrar el teléfono (iOS por UIKit, Android por `HapticFeedbackConstants` en un shell
  regenerado; macOS el trackpad; Linux/Windows no-op). Y `ray dev --device` dejaba de
  sincronizar tras cambiar la versión de un paquete web (`104 changed, 4 removed` /
  `4 changed, 104 removed` sin fin): el `node_modules/<paquete>` que el dispositivo enlazaba a
  `.ray-deps/` entraba en su inventario por dos rutas y el borrado atravesaba el enlace; el
  dispositivo ya no enlaza ni sigue enlaces, nunca borra a través de uno, y una conexión nueva del
  mismo teléfono reemplaza a la anterior.
- **`rusqlite` 0.32 → 0.41 (SQLite 3.54.1; RUSTSEC-2026-0459).** `cargo audit` señalaba
  `libsqlite3-sys` 0.30.1 por un CVE del SQLite embebido; la actualización lo cierra. Sin cambios
  de superficie: `db/sqlite` y `std/sqlite` se comportan igual en la VM y en nativo (el único
  ajuste interno es la iteración de `Batch`, que pasó a `FallibleIterator`).
- **`std/notify`: notificaciones del sistema, locales y programadas (M442, IDEAS §121; pepa #319 y #320).** El mismo
  programa muestra una notificación ahora o la programa (`After`, `At`, `Daily`) en iOS, Android,
  macOS y Linux: `request_permission()` pide el permiso en contexto y espera la respuesta,
  `status()` lo consulta, `create_channel` crea los canales de Android, `show`/`schedule` devuelven
  el id, `cancel`/`pending`/`clear_delivered`/`set_badge` completan el ciclo y la pulsación (la
  notificación o uno de sus botones `actions`) llega como evento `"notification"` que
  `event_tap(e)` convierte en `Tap { id, action, text, data }`, también cuando la pulsación arranca
  la app. iOS y un `.app` de macOS usan `UNUserNotificationCenter`; el shell Android nuevo
  (`ray bundle --android`) lleva canales, el diálogo `POST_NOTIFICATIONS` sin `lifecycle` fantasma y
  programadas con `AlarmManager` que se muestran con la app cerrada y sobreviven al reinicio,
  inexactas salvo `[android] exact_alarms = true`. `ui.notify`/`ui.badge` dejan de fallar en móvil.
  Windows sigue sin notificaciones.

## 1.27.90 — 2026-11-08

Firma por plataforma en el manifiesto (M440) y `std/ui` con apariencia clara/oscura, evento `frame` y pantallas (M441).

- **Firma por plataforma en `ray.toml` (M440, rayreq #309).** `[app.macos] sign / notary /
  entitlements` y `[app.windows] sign`: cada sistema mira primero su tabla y después `[app] sign`,
  que queda como valor común. Un proyecto que se libera desde macOS y Windows ya no necesita editar
  el manifiesto en una de las dos máquinas. Prioridad completa: flag → entorno → `[app.<host>]` →
  `[app]`.
- **`std/ui`: apariencia clara/oscura, evento `frame` y `screens()` (M441, rayreq #312 y #316).**
  `set_appearance(h, "system" | "light" | "dark")` hace que los menús contextuales, los diálogos
  `confirm`/`message`, la barra de título y las hojas nativas sigan el tema de la página (`h = 0` =
  toda la app; en macOS también el About). El evento `"frame"` llega cuando el usuario termina de
  mover o redimensionar una ventana (o lo hace `set_size`/`set_position`), con `"x,y,ancho,alto"`
  en `tag` y `event_frame(e)` para leerlo; los consecutivos sin leer se funden. `screens()` da el
  área útil de cada pantalla, la principal primero, para comprobar que un marco guardado sigue
  cabiendo antes de `place_at`. Abrir una ventana no emite `frame` (la colocación inicial es la
  línea base en todos los backends); en Linux la colocación del gestor de ventanas de los primeros
  750 ms tampoco. macOS y el nativo verificados a mano; Linux y Windows en compilación cruzada.

## 1.27.89 — 2026-11-08

Hallazgos de rayreq, raymcp y ray-sublime (#305–#311, #315): la clase RefCell-en-args cerrada de
raíz en nativo, directorios en la CLI, `string.index_of_from`, `--sign none` y el About de Finder.

- **Nativo: leer un campo de un struct ya no deja su `RefCell` prestado hasta el final de la
  sentencia (ray-sublime #315, M439).** `fs.write_file_bytes(sh.path, bytes_for(sh))`, con `bytes_for`
  asignando un campo de `sh`, cerraba la app nativa con «RefCell already borrowed» (la VM iba bien).
  La causa era general: `sh.path` se emitía como `sh.borrow().path.clone()` y ese guard temporal
  vivía mientras se evaluaba el argumento siguiente, la llamada entera o el resto de un `+`. Ahora la
  lectura va en su propio bloque (`({ sh.borrow().path.clone() })`, edition 2024: el guard muere al
  cerrarlo), lo mismo para las `var` capturadas, y la clase desaparece en las llamadas a la stdlib,
  en los builtins, en la concatenación y en los argumentos anidados, no solo en el caso del hallazgo.
  De paso, `write_file_bytes` ya no evalúa su segundo argumento dos veces.
- **`ray bundle`/`ray release`: `--sign none` desactiva la firma (rayreq #309).** `--sign none` (o
  `--sign ""`, o `RAY_SIGN_IDENTITY=none`) construye sin firmar aunque `[app] sign` tenga valor (una
  `RAY_SIGN_IDENTITY` vacía sigue siendo «sin valor» y cae al manifiesto), y en Windows una identidad
  de codesign de Apple en `[app] sign` se ignora con aviso en vez de hacer fallar signtool con el
  bundle ya construido.
- **`ui.edit_menu`: documentado cómo localizar su título (rayreq #311).** El menú se titula «Edit»
  en todas las plataformas; `rename_menu("Edit", "Edición")` tras la última llamada a `edit_menu` lo
  traduce, y después sus ítems se cambian con `replace_menu("Edición", …)`.
- rayreq #310 (el © del copyright como «c» en Windows) verificado en la VM: el recurso lleva U+00A9;
  es la consola de PowerShell con página de códigos 437 la que lo pinta como «c».

- **La CLI acepta un directorio de proyecto (raymcp #306).** `ray check .`, `ray run app/`,
  `ray build .`, `ray test .` y `ray fmt src/` toman el directorio como «el proyecto que vive ahí»
  (el `ray.toml` más cercano por encima, o el propio directorio si tiene `src/main.ray`), igual que
  el `path` de las herramientas MCP, desde dentro o desde fuera del proyecto. En `test` solo cuenta
  el primer argumento y solo si es una raíz de proyecto o `.` (`ray test tests` sigue siendo un
  filtro), y `--watch` vigila el proyecto adoptado; `fmt <dir>` recorre todos sus `.ray` (sin
  `.ray-deps/`, `target/`, `node_modules/` ni ocultos):
  con `--write` los reescribe y sin él **comprueba** (lista `would format …` y sale 1). Un directorio
  que no es proyecto sale 64 con un mensaje que orienta, en vez de «could not read module 'main'
  (.): Is a directory». La herramienta MCP `ray_fmt` acepta ahora un directorio (comprobación).
- **`s.index_of_from(sub, start)` en string (raymcp #307).** El simétrico de `bytes.index_of_from`:
  índice de carácter en o después de `start` (negativo = 0, `start > len` → `None`, aguja vacía →
  `Some(start)`). Recorrer todas las apariciones de una subcadena ya no obliga a ir recortando y
  llevar el desfase aparte.
- **`ui.set_about`: la descripción sale como el subtítulo de Finder (rayreq #305).** Los créditos
  del panel About de macOS iban como `NSAttributedString` sin atributos — a la izquierda, en
  Helvetica 12 — mientras nombre, versión y copyright iban centrados en la letra del sistema. Ahora
  van centrados, en la letra del sistema pequeña y en color secundario, como en Finder.

## 1.27.88 — 2026-10-31

La caché de builds nativos acotada (M437) y la documentación puesta al día con el modelo vigente.

- **Documentación puesta al día con el modelo vigente (revisión a fondo, 31 oct 2026).** La guía del
  framework web, los README y la doc de módulo (`///`) de `web`, `net`, `rpc` y `mcp`, el handbook
  (es/en), MANUAL, REFERENCE (es/en), `llms.txt`, `docs/build.md` y `docs/transpilador-nativo.md`
  decían cosas que ya no eran ciertas: «nativo: hilos con heap aislado» (el nativo corre sobre el
  scheduler M:N de fibras desde M254), la app del framework «por conexión» (es por petición, y el
  aislamiento panic→500 es `try_call` en la fibra de la conexión desde M97.2), `match` «solo sobre
  enums», la cripto «como builtins» (es `std/crypto`), pines de paquetes y versiones de §11 viejos,
  módulos de `net` sin catalogar (`dns_message`, `sigv4` servidor, `smtp`, `ntp`, `session_store`,
  cuerpo bajo demanda), trece features del binario en vez de cinco, y el ejemplo del README de `web`
  que no compilaba. La ayuda de `ray` lista ahora `dev-client`, `dev-lib`, `build --cpu`,
  `bundle --android/--android-abi/--dev/--entitlements` y los flags de `registry mirror`.

- **La caché de builds nativos deja de crecer sin límite (M437).** `~/.ray/native-cache` llegó a
  198 GB en una máquina de desarrollo: Cargo no poda nunca y cada programa (y cada fixture de la
  suite de tests) dejaba para siempre su directorio incremental y sus objetos. Ahora los builds
  nativos no son incrementales (igual o más rápidos, 25–30 MB menos por programa), cada build poda
  los programas sin usar en 7 días (y conserva como mucho 32 por perfil; las dependencias del
  runtime nunca se tocan), y `RAY_NATIVE_CACHE` reubica la caché (la suite del repo usa
  `target/ray-native-cache`). Nuevo **`ray clean [--dry-run]`**: informa de lo que ocupa cada
  target y vacía la caché; el siguiente build recompila las dependencias del runtime.
  Tras el code-review previo a release: `RAY_NATIVE_CACHE` relativa se absolutiza (cargo y `ray`
  la resolvían contra cwd distintos), `ray clean` se niega a borrar un directorio sin
  `CACHEDIR.TAG`, la poda normaliza el nombre del programa recién compilado (`-`→`_`) y vacía
  `incremental/` entero (peso muerto sin incremental).

## 1.27.87 — 2026-10-30

Segunda vuelta de la tanda de apps nuevas (rayblob, raysql, raydns): lo que las apps no podían
descubrir o les faltaba por el pool, más las tres piezas diferidas de IDEAS §119 (M435/M436).

- **Paquete `net` 0.15.0 — `webserver` con el cuerpo de la petición bajo demanda y el 413 por el
  handler (M436; rayblob #284).** `options().with_body_stream()` deja el cuerpo en la conexión y el
  handler tira de él (`next_body_chunk`, `read_body`, `declared_body_length`; `Request.body_stream`)
  con la contrapresión del socket: un PUT de 64 MiB baja de 281 a 9 MiB de RSS en el nativo y de 352
  a 42 en la VM. Content-Length y chunked, con plazo ocioso por lectura en vez del plazo total de la
  petición; los errores a mitad llegan al handler como `Err`; un cuerpo no agotado cierra la
  conexión (y la respuesta ya anuncia `Connection: close`), uno agotado deja pasar la petición
  pipelineada. El modo clásico drena el mismo `BodyStream`: una sola implementación del encuadre. Sin la opción
  nada cambia y el mismo handler sirve en los dos modos. `options().pass_too_large()` entrega al
  handler, marcada (`body_too_large(req)`), la petición cuyo `Content-Length` supera
  `max_body_bytes`, para responder el 413 en el formato de la API. `quiet()` deja de anotar en stderr
  las peticiones rechazadas (errores del cliente). `Request` gana el campo `body_stream`: un
  `Request` literal construido a mano (el micro-benchmark de raylb) tiene que añadirlo. Suite
  `tests/webserver_body_stream_cli.rs` (TCP crudo contra el servidor, VM y nativo).

- **Paquete `net` 0.14.0 — el lado servidor de dos protocolos (M435; rayblob #285, raydns #287),
  todo aditivo.** `net/sigv4` verifica además de firmar: `parse_authorization`/`parse_presigned_query`
  → `Claim`, `verify(claim, secret, method, raw_path, raw_query, headers, payload_hash, now_ms)` con
  el hash que el cliente declaró (`UNSIGNED-PAYLOAD`, streaming), sesgo de 15 min y caducidad de
  `X-Amz-Expires`, comparación en tiempo constante; `presign(cred, …)`; y las piezas públicas
  `canonical_request`, `canonical_query`, `signing_key`, `scope`, `string_to_sign`, `sign`, `hmac_hex`,
  `payload_hash`, `parse_amz_date`/`amz_date`, `encode_path` (chunks firmados). `authorization_header`
  no cambia de firma y pasa por las mismas piezas (la query canónica ahora decodifica y re-codifica
  cada par y ordena por clave y valor, como pide AWS). Nuevo `net/dns_message`: `parse_query` →
  `Query`/`Bad`, `write_response` con compresión, TC y OPT, `udp_limit`, `write_error`,
  `parse_response` → `Response` (rcode, AA/TC, authority/additional, SOA), `write_response` es
  `Result` (una etiqueta de 64+ octetos es `Err`, no un mensaje corrupto), `Data`/`Rr`,
  `parse_ipv4`/`parse_ipv6`, `type_name`. `net/dns` y su `Record` quedan intactos. Los dos vienen del
  código probado de rayblob (siete ejemplos de la doc de S3) y raydns (contra `net/dns` y `dig`);
  suites en `tests/fixtures/net_server/`, VM y nativo.

- **`ray doc`/LSP: la doc `///` de un tipo con `@derive(…)` ya se ve.** `ray fmt` deja la doc ENCIMA
  del atributo (`/// … ` → `@derive(Eq, Show)` → `pub struct`), y `doc_lines_above` solo leía las
  líneas contiguas a la declaración, así que el hover y `ray doc` de todo tipo derivado salían sin
  doc; la guarda `module_policy` lo contaba como «sin documentar». Un atributo entre la doc y la
  declaración se salta (raydoc y la guarda).
- **`ray doc` y el MCP ven los módulos `std/` anidados fuera de `collections/`.** `ray doc
  md5.md5_init`, `ray doc std/crypto/md5` (y `crypto/md5`, `aes.encrypt_cbc`, `std/crypto/des`…)
  respondían «is not a builtin, a prelude function, nor a public std/* function»: la resolución solo
  probaba `std/<m>` y `std/collections/<m>`. Ahora cualquier módulo embebido resuelve por su ruta
  completa o por su último segmento (rayblob #282: la API incremental de MD5 existía desde 1.27.86 y
  la app concluyó que no por esta respuesta). Un nombre a secas sigue siendo antes una función que
  un módulo (`ray doc md5` es `md5.md5`).
- **Documentado**: en el nativo el hasher incremental vive en `ray-runtime`, así que `--without
  crypto` conserva `md5.md5` (pegado al programa) pero no `md5.md5_init`.
- **Paquete `db` 0.7.2**: `postgres.pool_query_opt` y `pool_exec_opt` — las variantes con `Option`
  (`NULL` ≠ `""`) también a través del pool, con el mismo reintento que `pool_query` y sin él como
  `pool_exec` (raysql #300, tercera vuelta: la app consulta por el pool y tenía que pasar por
  `pool_with_retry` + `query_opt`).
- **Paquete `db` 0.7.1**: los `///` que quedaban en español en `postgres.ray` (`Conn`, `connect`) y
  `mysql.ray` (`Conn`, `connect`, `quit`, el búfer) pasan a inglés (raysql #300, segunda vuelta).

## 1.27.86 — 2026-10-29

Hallazgos de la tanda de apps nuevas con 1.27.85 — rayblob, raybus, raydns, rayobs, raysql y rayvault
(#280–#303; M434; issues #601–#607 para los de tipo B).

- **Nativo: cuatro programas que la VM corría y `ray build --native` no compilaba.** `send(ch,
  Result.Ok(0))` a un `Channel<Result<int, string>>` (E0282, #280: el valor se liga ya con el tipo del
  canal); `.unwrap()` sobre un `Result` cuyo error es un struct propio (E0277 «falta Debug», #281:
  el nativo ya no pasa por `Result::unwrap` de Rust, falla con el mismo texto que la VM, «unwrap of
  a Result.Err»); un brazo de `match` con guarda en una función con llamada de cola (E0382 «_f
  movido», #291: la guarda no es posición de cola); y un struct con un campo `[Channel<T>]` en un
  programa sin operaciones de canal (`cannot find type __RayChan`, #292 — le pasaba a cualquier
  programa sin canales que nombrara `webserver.Response`).
- **VM: `0.0` y `-0.0` son constantes distintas** (#298): el pool deduplicaba por `==` y la segunda
  salía con el signo de la primera (`fmt_float(-0.0)` daba `"0"` en la VM y `"-0"` en el nativo).
  Ahora por bits; NaN también se deduplica.
- **Arreglos: `remove_at(i) -> T` e `insert_at(i, x)`** (#303), por índice y mutando en el sitio
  (`insert_at(len, x)` = `push`; fuera de rango = error como `a[i]`), en los tres motores; y
  `xs.remove(0)` sobre un arreglo ya nombra las dos en su error.
- **`for` como cuerpo de un brazo de `match`** (#294): `Result.Ok(xs) => for x in xs { … },` vale
  sin llaves (baja a un bloque `unit`, como la asignación de M344); antes «expected an expression,
  found For».
- **`math.format_float(f, mode, precision)`** (#299): `"e"`, `"f"`, `"g"` como `printf` y
  `"shortest"` (los dígitos más cortos con exponente cuando `x < -4` o `x >= 15`, lo que imprime
  PostgreSQL); `to_string(f)` sigue siendo el más corto en posicional (`3.0` → `3`, `1e100` → 101
  caracteres), ahora documentado en `llms.txt`.
- **MD5 en Rust, incremental y sin copiar la entrada** (#282): `md5.md5(bytes)` pasa de raylang
  puro a `ray-runtime/src/md5.rs` (64 MiB: nativo 512 → 179 ms y 1715 → 137 MB de pico; la VM 166
  ms) y `md5.md5_init()` abre un hasher para `crypto.hash_update`/`hash_final` como `sha256_init`
  (`__hasher_new("md5")`, sin depender de ring). En el nativo el MD5 se pega al programa como módulo:
  vale con `--without crypto` y en el `rustc` pelado.
- **`ray test --native`: un `assert`/`assert_eq`/`panic` que falla dice dónde** (#297), `at
  módulo:línea:columna` como la VM; un binario suelto imprime la misma segunda línea.
- **Diagnósticos**: la función de un módulo que tapa un builtin (`lib::join` de 3 args frente al
  `join` del lenguaje) lo dice también en el error de aridad, con `builtin.join(…)` como vía (#296;
  antes solo en el de tipo); `net.tls_accept` documenta que `cert`/`key` son el TEXTO PEM y, si
  recibe una ruta que existe, el error lo dice (#301).
- **`ray doc Tipo.método` encuentra los métodos que vienen de un trait del módulo** (#295):
  `ray doc Proc.kill` (y `process.Proc.kill`) muestra `ProcOps.kill`.
- **`std/toml`: claves entre comillas en cualquier parte de la ruta**, también en una cabecera de
  tabla (`[record."db.legacy"]`, `[record."@"]`, #288).
- **Documentado** (#302): lo que captura `spawn` se copia entero al heap de la nueva fibra y el
  original sigue vivo en la que lo creó — un estado grande se construye DENTRO de la fibra que lo
  va a poseer (MANUAL §15, `llms.txt`); mover en vez de copiar queda en IDEAS §119.
- **Paquetes**: `net` 0.13.0 — un `Content-Length`/`Transfer-Encoding` puesto por el handler ya no
  sale repetido (el encuadre lo pone el servidor, #283), `dns.query_a`/`query_aaaa` devuelven solo
  direcciones (el destino de un CNAME ya no se cuela, #286) y `log.emit` estampa milisegundos
  (`2026-10-28T22:55:45.123Z`, #293, con el nuevo `time.to_iso8601_millis(ms)` de `std/time`); `db` 0.7.0 — `postgres.query_opt`/`exec_opt` distinguen `NULL`
  de `""` como en sqlite y la documentación del módulo va en inglés (#300); `oidc` 0.2.0 —
  `tokens.verify_access_token_for(p, token, audience, required, now_ms)` exige la audiencia (RFC
  9068 §4; `verify_access_token` documenta que no la comprueba, #289).
- **Checker: un tipo desconocido en una firma ya no es una ICE más adelante.** El fuzzer del CI
  (desde el 28 de octubre en `main`) cazó que, en el modo multi-error de `check_all` (LSP, `ray
  check`), `fn f() -> ui.Opts` sin importar `ui` seguido de `f().title` abortaba con «the struct
  'ui.Opts' is not in the checker table»; ahora es un error normal («unknown type … not declared»),
  también en un patrón de struct.
- Quedan en IDEAS §119, pendientes de decisión: cuerpo de petición en streaming y 413 propio en
  `webserver` (#284), piezas de servidor para `net/sigv4` (#285) y un `dns/message` de lectura y
  escritura (#287).

## 1.27.85 — 2026-10-27

- **`last_index_of` es un builtin** (M431): antes era raylang del prelude sobre `[char]` (dos
  `Vec<char>` por llamada en los tres motores); ahora va por `rfind` en el camino ASCII, con la
  misma fusión `….unwrap_or(d)` que `index_of`. Medido en el banco `jsondeserialize` con la variante
  que busca como Go/Rust (`last_index_of` dos veces por línea): nativo 132 → 81 ms, VM 843 → 314 ms.
  Semántica idéntica (`Some(len)` con aguja vacía; índices por carácter).
- **Nativo: una aguja literal no asigna** — `index_of(s, ":")`, `last_index_of`, `starts_with`,
  `ends_with` pasan el literal como `&str` en vez de construir un `Rc<str>` por evaluación (5 ms por
  cada 400 000 iteraciones con cinco agujas).
- **Búsqueda de un carácter 14 ms más rápida por cada 400 000 líneas** (M432): `index_of`/
  `last_index_of` con aguja de un byte barren por bytes en vez de construir el buscador two-way de
  `str::find(&str)` en cada llamada, en los tres motores.
- **Nativo: strings más baratos** (M432): `substring(s, a, b).len()` solo calcula el recorte (sin
  cortar ni asignar); la interpolación formatea en un buffer por hilo y asigna solo el `Rc<str>`
  final; `len`/`substring` de una cadena ASCII pasan por una puerta rápida sin `RefCell`. Banco
  `jsondeserialize` (variante que busca como Go/Rust): nativo 136 → 62 ms (Rust 50), VM 842 → 268;
  con un JSONL de 8 M de líneas (366 MB): nativo 2,74 → 1,22 s (Rust 0,74), VM 17,4 → 5,3 s.
- **Memoria de archivos grandes: la mitad, y luego un tercio** (M433). `fs.read_file` lee en UN solo
  buffer del tamaño del archivo en la VM y en el nativo (antes `String` + copia al `Rc`/`Arc`: un
  JSONL de 366 MB ocupaba 718 MB de pico; ahora 363). Y `for x in s.split(sep)` —también con
  `let f = s.split(sep)` consumido solo por ese `for`— itera los trozos sin materializar el arreglo,
  en la VM (opcode `SplitNext`) y en el nativo: el mismo programa que parsea las 8 M de líneas pasa de
  975 MB a **363 MB** en nativo (Rust: 481) y de 1759 MB a **374 MB** en la VM. Semántica idéntica
  (misma secuencia de trozos que antes, separador vacío incluido). De paso, `wordcount` en la VM baja
  un 19 % (172 → 140 ms).
- Banco poliglota completo re-medido con este árbol
  (`benchmarks/poly/results/2026-10-27-v1.27.85.md`): frente a 1.27.84, `jsondeserialize` nativo
  77,6 → 62,1 ms (0,57× → 0,70× de Go), `jsonserialize` 27,0 → 25,6 (pasa de empatar a ganar a Go y
  a Rust), `logparse`/`wordcount` −4/−7 %; el resto dentro del ruido. Memoria pico sin cambio en el
  banco (entradas pequeñas); el ranking combinado deja al nativo #1 en `jsonserialize`, #2 en ocho
  programas de cómputo y #3 en los tres recursivos.
- Banco poliglota: `jsondeserialize.ray` busca ahora lo mismo que las otras nueve variantes
  (caracteres sueltos con `index_of`/`last_index_of`), no dos subcadenas largas.

## 1.27.84 — 2026-10-26

- **Binario nativo: el contador de profundidad cuesta la mitad** (M430). El prólogo que corta la
  recursión profunda (M295) comparaba cada llamada contra el `OnceLock` de `RAYLANG_MAX_DEPTH`; ahora
  el límite se publica una vez al arrancar y el prólogo lo carga de un `static`. `fib(34)`
  (`benchmarks/poly/fibrec`) pasa de 45 a 29 ms (sin contador: 18); el límite, el mensaje y `--fast`
  no cambian.

## 1.27.83 — 2026-10-26

Hallazgos de rayreq con 1.27.82 (M429, #275–#277).

- **Los errores de `json.parse`/`parse_doc` dicen dónde** (#276): `JSON, line L column C: …`
  (columna en caracteres). Un BOM UTF-8 inicial se salta (RFC 8259 §8.1); lo que hay bajo el cursor
  se nombra — `unexpected ']'` ante `[1, 2,]`, `expected 'true', 'false' or 'null'` ante `tru` —
  en vez de «expected a number» para todo.
- **`net` 0.12.1**: la respuesta de `http.request*` termina al completar su `Content-Length` (o el
  último chunk) aunque el servidor no cierre (#275; antes «read timeout»); una cabecera `Host` o
  `Connection` del llamador sustituye a la del cliente, y un `Content-Length` que no cuadra con el
  cuerpo o un `Transfer-Encoding` son `Err` (#277; antes la petición llevaba las dos líneas).

## 1.27.82 — 2026-10-25

Los pendientes menores de la segunda mirada a 1.27.80/1.27.81 (M428, IDEAS §117).

- **TLS: cerrar durante el handshake es un error, no un fin de flujo.** Un peer que corta el TCP
  sin `close_notify` sigue siendo EOF limpio tras el handshake (servidores HTTP con
  `Connection: close`), pero si lo hace a medio saludo la lectura falla con
  `tls: the peer closed the connection during the handshake`, en la VM y en el nativo; antes
  ambos lo daban como respuesta vacía.
- **`ray fmt` conserva los escapes por posición y también en los patrones**: `"A\u{41}"` ya no
  sale `"\u{41}\u{41}"`, `match (s) { "\u{a0}" => … }` conserva el escape, y una interpolación
  que empieza por `${…}` también.
- `std/ui`: el marco de las ventanas headless vive en el estado de la ventana y se libera con ella
  (antes una tabla aparte crecía durante toda la vida del proceso).
- `std/url` y `yaml` 0.1.1 comparan caracteres sin crear una cadena por carácter en sus bucles de
  escaneo.

## 1.27.81 — 2026-10-25

Lo que dejó abierto rayreq, con las recomendaciones de IDEAS §116 aprobadas (M427).

- **`json.Doc`: JSON con orden y números exactos** (#259, #257). `json.parse_doc` conserva el
  orden de los miembros (y las claves repetidas) y el texto de cada número, así que
  `render_doc(parse_doc(s))` devuelve el documento tal cual y `doc_int` lee 64 bits exactos.
  Accesores `doc_get`, `doc_at`, `doc_members`, `doc_items`, `doc_text`, `doc_int`, `doc_float`,
  `doc_bool`, `doc_pointer` (JSON Pointer), y conversión `doc_of`/`json_of`. Es aditivo: `Json`
  no cambia. `parse` y `parse_doc` validan ahora la gramática de los números (RFC 8259): `+1`,
  `01`, `1.` o `.5` son un error.
- **Paquete `yaml` 0.1.0** (#260): lee YAML 1.2 al `json.Doc` ordenado y lo escribe de vuelta.
  Nace del lector de rayreq, contrastado con libyaml sobre los OpenAPI de GitHub y Stripe.
- **Ventanas donde se piden** (#245): `WindowOptions.place` abre en `x`/`y` (`ui.place_at`) o
  escalonada respecto a la anterior (`ui.cascade`) sin el salto de moverla después, y
  `ui.frame(h)` dice dónde está una ventana.
- **`ui.rename_menu(old, new)`** (#252): cambia el título de un menú de la barra, para una app
  que cambia de idioma en caliente.
- **Barra de título más alta con `full_content`** (#270): `WindowOptions.titlebar` `"compact"`
  (≈ 40 pt) o `"tall"` (≈ 52 pt) en macOS centra los semáforos en una cabecera más alta.
- **`ui.open_url` en iOS y Android** (#263): `UIApplication` en iOS y un intent `ACTION_VIEW` en
  Android (regenera el shell con `ray bundle --android`).
- **TLS sin verificar, de forma explícita** (#250): `net.tls_upgrade_insecure` y, en `net`
  0.12.0, `http.request_opts` con `Options.insecure_skip_verify`. La petición normal sigue
  verificando y su error de certificado sugiere primero confiar en la CA con `SSL_CERT_FILE`.
- **`sqlite.exec_opt`** (#248, `db` 0.6.0): parámetros `Option<string>`, `None` = SQL `NULL`.
- **Nativo**: un peer TLS que cierra sin `close_notify` es un fin de flujo, como en la VM; antes
  el cliente nativo lo daba como error al leer la respuesta.
- **Nativo: una variable usada solo en la guarda de un `match`** ya es una celda compartida con
  la closure que la captura: el binario veía el valor viejo (VM `false`, nativo `true`). Lo
  arrastraba 1.27.80 (#262 arregló el loader, no los recorredores del transpilador); el LSP
  tampoco miraba dentro de la guarda al completar.
- `json.raw_at` devuelve la **última** clave repetida, como `parse`, `doc_get` y `doc_pointer`.
- `sqlite.exec` cuenta las filas por el delta de `total_changes`: un `CREATE INDEX` tras un
  `INSERT` en el mismo lote ya no suma otra vez las filas del `INSERT`.
- `yaml`: un ancla o tag sobre la primera clave (`&k first: 1`) no corta el mapping; un tag ante
  un valor en bloque (`key: !!str\n  123`) se aplica; una colección o `null` como clave de flow
  es un error, no el miembro `""`.
- `net` 0.12.0, `db` 0.6.0 y `yaml` 0.1.0 piden raylang 1.27.81.

## 1.27.80 — 2026-10-25

Hallazgos de rayreq con 1.27.79 (M426, #245–#270, lo que afecta a la toolchain).

- **Una guarda de `match` ve los módulos importados** (#262): `Option.Some(n) if math.abs(n) > 1`
  daba «name 'math' not declared»; ahora la guarda resuelve nombres como el cuerpo del brazo, en
  los tres motores.
- **`ray fmt` conserva los escapes `\u{…}` y `\xNN`** (#258): un `"\u{a0}"`, `\u{FEFF}`,
  `\u{2028}` o `'\u{FFFD}'` salía como el carácter literal, indistinguible de un espacio o
  invisible. El programa era el mismo; el fuente ya no lo dejaba ver.
- **`ray fmt` reparte por argumentos una llamada con una closure de una expresión** (#256): antes
  partía una cadena `options().quiet()` en mitad de un argumento. Una closure como único argumento
  sigue compacta.
- **`substring` cuesta lo que `s[i]`** (#261): O(1) en ASCII y O(1) amortizado al recorrer un
  texto no-ASCII en orden, en la VM y en nativo. Antes cada llamada recorría el texto desde el
  principio: un lector que cortaba tokens de un documento de 1,3 M caracteres no-ASCII tardaba 9 s,
  ahora 4 ms. La caché de cadenas guarda dos entradas (el texto y el token recién cortado).
  Nuevo **`chars_to_string(cs, i, j)`**: el tramo de un `[char]` como string, la vuelta de `chars()`.
- **`std/url` trocea, recompone y resuelve URLs** (#251, RFC 3986): `url.parse`, `url.render`,
  `url.resolve(base, ref)` (lo que hace un navegador con un enlace relativo o un `Location`),
  `url.remove_dot_segments` y `url.parse_query_pairs`/`build_query_pairs`, que conservan orden y
  claves repetidas.
- **`std/json` no devuelve otro entero** (#257): `as_int`/`get_int` dan `None` por encima de
  2^53 − 1, donde un float ya no distingue enteros consecutivos. `json.raw_at(text, "/data/0/id")`
  da el texto de un valor por JSON Pointer, con todos sus dígitos; `json.compact(text)` y
  `reindent(text, 0)` compactan sin reordenar.
- **`ui.open_url(url)`** (#263): abre una URL `http`/`https`/`mailto` en el navegador del sistema,
  sin shell (el OAuth de una app nativa). En los shells móviles aún devuelve `Err`.
- **Documentación** (#253, #268, #270, #245): la gramática de los atajos de menú; que sin
  devtools el webview sigue mostrando su propio menú contextual y cómo quitarlo; que los semáforos
  de `full_content` no se mueven con una cabecera más alta; y dónde coloca `center` una ventana.
- **`net` 0.11.5 y `db` 0.5.2** (rayreq #246, #247, #249, #250, #255): `http.request_bytes("HEAD",
  …)` devolvía `truncated response` porque esperaba el cuerpo que anuncia `Content-Length`;
  `http.request_pairs` manda cabeceras repetidas en orden y `Stream.raw_headers` conserva los
  `Set-Cookie` repetidos; la doc de `request_bytes` dice lo que añade el cliente y que una
  respuesta gzip llega descomprimida. `sqlite.exec` corre todas las sentencias de un script sin
  parámetros (antes solo la primera, devolviendo `Ok`) y rechaza varias con parámetros antes de
  ejecutar nada; el arreglo está en el runtime de la toolchain. `db` 0.5.2 se publica con `net`
  como rango del índice, sin el aviso de `net` fijado a 0.9.0.
- **`net` 0.11.4 — ni *response splitting* ni respuestas encoladas** (raysec #243, #244). El
  webserver no escribe una cabecera de respuesta cuyo nombre no sea un token o cuyo valor lleve
  CR, LF u otro control (el caso de un proxy que copia las cabeceras del upstream): el cliente
  recibe un 500 con `Connection: close` y el error va a stderr. El cliente `net/http` rechaza en
  la respuesta las líneas plegadas (obs-fold), los nombres con espacio y los valores con
  controles; `Content-Length` junto a `Transfer-Encoding` es un error (encuadre ambiguo, también en
  `stream`); y una conexión keep-alive (`Conn`/`Pool`) a la que le sobran octetos tras una
  respuesta se cierra y se reabre en la siguiente petición, en vez de entregar esos octetos como
  su respuesta (en un proxy, la de otro cliente). Solo cambia el paquete.
- **`net` 0.11.3 — `jwt_verify_claims` falla en cerrado** (raysec #242): un `exp` o `nbf` presente
  pero no numérico (`"exp":"1700000000"`, `null`, una lista) invalida el token con
  `'exp' is not a NumericDate`. Antes se trataba como ausente y el token no caducaba nunca
  (RFC 7519 §2). Solo cambia el paquete; la toolchain no.

## 1.27.79 — 2026-10-23

Segunda ronda de raysec (M425, #238–#241).

- **`net` 0.11.2 — más encuadre estricto en el webserver**: un nombre de cabecera con espacios
  (`Content-Length : 5`, Go CVE-2019-16276) o una línea plegada que empieza por espacio (obs-fold)
  son un 400 (#238); la línea del tamaño de un chunk tiene un tope de 4 KiB, antes una extensión
  enorme se acumulaba en memoria hasta el plazo de lectura (#239, Puma CVE-2024-21647); un `Host`
  malformado (`localhost:1@evil.example:80`) es un 400 para todas las apps (#240), y
  `webserver.valid_host(h)` queda pública.
- **`mcp` 0.3.1**: el servidor HTTP valida el `Host` antes de compararlo y toma el puerto del
  último `:` (#240).
- **Intérprete: `set_write_timeout` vencía al doble del plazo** (#241): `SO_SNDTIMEO` es por
  llamada y la primera escritura parcial lo consumía entero. Ahora el plazo es de la escritura
  entera en los tres motores (antes de cada avance se fija a lo que resta). La escritura TLS del
  intérprete también vence con "write timeout".

## 1.27.78 — 2026-10-22

- **`net.set_write_timeout(h, ms)`** (M424, raysec #234): una escritura (`socket_write`,
  `socket_write_bytes`; TCP y TLS) que no logra entregar todos sus octetos en `ms` falla con el
  error estable `"write timeout"`, en los tres motores. El plazo es de la escritura entera: un
  peer que acepta un octeto cada tanto no lo renueva. Sin él, como hasta ahora, una escritura a un
  peer que dejó de leer espera sin plazo (la fibra aparca).
- **`net` 0.11.1**: el webserver pone `Limits.write_timeout_millis` (30 s por defecto) en cada
  conexión: un cliente que deja de leer su respuesta ya no retiene la fibra ni el cuerpo en
  memoria para siempre.

## 1.27.77 — 2026-10-22

Ronda de raysec, una revisión de seguridad de las apps (M423, #229–#237).

- **`net` 0.11.0 — el webserver rechaza el encuadre ambiguo** (#229, #230): un tamaño de chunk de
  más de 15 dígitos hex (antes desbordaba el `int`: la conexión se quedaba sin respuesta ni cierre
  y, con 1100 así, el servidor dejaba de contestar), dos `Content-Length` distintos, un
  `Content-Length` que no es solo dígitos (antes `abc` o `-5` daban «sin cuerpo» y lo que venía
  detrás se leía como otra petición) y `Transfer-Encoding` junto a `Content-Length` son un 400 y
  se cierra la conexión.
- **`net` 0.11.0 — `Request.raw_path`** (#237): la ruta tal como la mandó el cliente, sin
  descodificar, para que un proxy la reenvíe (reenviar `path` convertía `%0d%0a` en un salto de
  línea). ⚠️ Quien construya `webserver.Request { … }` a mano (tests) añade el campo. Y el cliente
  `net/http` (y `net/websocket_client`) devuelve `Err` ante una URL, un método o una cabecera con
  CR, LF, espacio u otro carácter de control, en vez de mandarlos.
- **`mcp` 0.3.0 — el servidor HTTP comprueba el `Host`** (#231): sin `token`, solo contesta a un
  `Host` de loopback o de la lista nueva `Provider.hosts`; la defensa anterior comparaba `Origin`
  con `Host`, que una página atacante manda iguales (DNS rebinding). Con `token`, cualquier `Host`.
- **`rpc` 0.2.0 — plazos en el servidor** (#235): `Limits.frame_timeout_ms` (30 s por defecto)
  corta un frame que se queda a medias, e `idle_timeout_ms` (0 = sin límite) la conexión ociosa.
- **`std/math`: `checked_add/sub/mul` (→ `Option<int>`), `saturating_add/sub/mul`, `MAX_INT` y
  `MIN_INT`** (#233), para cuando desbordar es una entrada esperada (el desbordamiento de `int`
  sigue siendo un error en tiempo de ejecución, ahora dicho también en `llms.txt`). De paso, las
  funciones puras de `std/math` (`gcd`, `lcm`, `clamp`, `iabs`, `sign`, `ipow`, `factorial`,
  `is_prime`) compilan en nativo: antes eran «not supported».
- **Doc** (#232, #234, #236): `spawn` dice que una tarea que falla y nadie espera termina en
  silencio; `socket_write_bytes`/`set_read_timeout`, que las escrituras no tienen plazo;
  `fs.is_file`/`fs.is_dir`, que siguen los symlinks (al contrario que `fs.stat`).

## 1.27.76 — 2026-10-22

- **`b[i] = v` sobre un `bytes` es un error de tipos** (M422, rayffi #228): `bytes` es inmutable
  como `string` (SPEC §3), pero el checker lo aceptaba y luego la VM caía en un error interno y el
  nativo no compilaba. Ahora `ray check` lo rechaza en su línea: «cannot assign to an octet of
  bytes (bytes are immutable; build them with bytes_of([…]) or a bytesbuilder)». Ningún programa
  que funcionara cambia: ese código nunca llegó a ejecutarse.
- **`ray doc` y raydoc muestran la doc de los campos de un struct** (M422, rayzip #199): `ray doc
  fs.Stat` lista cada campo con su `///` (así se ve que `mode` vale 0 en Windows), igual que el
  `ray_doc` del MCP y el Markdown de `ray doc` sobre un archivo. Las docs de `fs.stat` y `fs.Stat`
  lo dicen también en su resumen.
- **El LSP muestra la doc de los campos**: el hover sobre `st.mode` o `p.x` trae el `///` del
  campo (también de un módulo de la std), ir-a-definición salta a su declaración y el completado
  de `p.` la muestra para los structs del mismo archivo. Rename y references siguen sin tocar los
  campos.
- Un tipo desconocido en un campo de un struct de **otro módulo** se reportaba en el módulo de
  entrada y sin la línea de código; ahora sale en el suyo, con el fragmento.

## 1.27.75 — 2026-10-21

- **Separadores `_` en los literales numéricos** (M421, rayzip #224): `1_000_000`, `0xFFFF_FFFF`,
  `0b1010_0101`, `2_000u32`, `1_000.5`. Un `_` va siempre entre dos dígitos de la base (`1_`,
  `1__0`, `0x_FF` y `1_.5` son error léxico con un mensaje que lo dice). `ray fmt` conserva el
  agrupado de los enteros (reagrupa desde la derecha con el tamaño del último grupo) y normaliza
  los flotantes, como ya hacía. Puramente aditivo: ningún programa válido cambia. Gramáticas de
  Sublime y VS Code al día; el lexer selfhost también.

## 1.27.74 — 2026-10-21

Lo que encontró la re-medición de las apps con 1.27.73 (M420). `cron` **0.2.1** publicado.

- **Regresión de 1.27.70: `inflate.stream_push` perdía datos** con el stream en más de un trozo
  (rayzip #223): a veces `corrupt DEFLATE stream`, a veces salida truncada con `finished = true`.
  `inflate` de miniz vuelve en cuanto vacía la salida pendiente de su diccionario y el runtime lo
  tomaba por «falta entrada»; además la entrada sin consumir se descartaba. Arreglado en los dos
  sitios, con un test que trocea un stream muy comprimible en 1, 7, 100, 2000 y 64 KiB octetos. El
  paquete `zip` lee ahora una entrada de 100 MB (75 MB comprimidos) por trozos en ~480 ms.
- **`cron/local` cumple su política en el cambio de otoño** (raycron #226): una hora fijada dispara
  una vez, un schedule horario (`*/15`, `*/7`, `0 *`) recorre la hora repetida entera, y `*/7` en
  Santiago ya no da `Err`. Una sola regla, escrita igual en la doc y en el README.
- Doc: `time.local_offset_ms` sin literales con `_` (#224), `fs.read_link`/`symlink` dicen que en
  Windows el destino va con `\` (#225), `ray doc Eq` y `llms.txt` al día con `==` → `impl Eq`
  (#227), `Stat.mode` vale 0 en Windows (#199) y `process.run` no retiene el worker (#201).

## 1.27.73 — 2026-10-21

- **`==`/`!=` despachan al `impl Eq` escrito a mano** (M418, raydata #206; cambio de semántica,
  SPEC §7): sobre un struct o enum cuyo `impl Eq` escribió el programa, `a == b` es `a.eq(b)` y
  `a != b` es `!a.eq(b)`; sobre un `T: Eq`, `a == b` compila y usa el bound. Un `@derive(Eq)`,
  `Option`/`Result`, tuplas, arreglos y `contains` siguen siendo estructurales. Un programa con un
  `impl Eq` a mano distinto de la igualdad estructural que comparara con `==` cambia de resultado
  (es lo que la REFERENCE prometía hasta 1.27.66). La pista del `T` sin bound dice ahora «a type
  parameter compares with == only under an Eq bound (fn f<T: Eq>)».
- **Paquete `zip` 0.1.0** (M419, rayzip #193), publicado en el índice: lectura y escritura de ZIP
  sobre un handle de archivo (ZIP64, entradas por trozos, hora local del sistema, modo Unix,
  UTF-8/CP437), nacido del código de rayzip; `std/zip` sigue siendo el lector en memoria.

## 1.27.72 — 2026-10-21

La FFI por plataforma (M417, rayffi #215).

- **Nombres de biblioteca por plataforma** en los bloques `extern`: `extern "z" windows "zlib1"
  linux "z" { … }` (palabras contextuales `windows macos linux android ios freebsd`, las de
  `platform()`; desconocida o repetida = error de sintaxis). La VM y el intérprete eligen la del
  sistema en curso; el binario nativo emite un `#[cfg_attr(target_os = …, link(name = …))]` por
  plataforma y el nombre general bajo `not(any(…))`. El formateador los conserva en su orden.
- **`std/ffi.library_available(lib) -> bool`**: si la biblioteca se puede cargar en este sistema
  (los mismos nombres de archivo que probaría la `extern`; `c`/`m` siempre), sin llamar a nada —
  la forma de hacer opcional una dependencia C.
- **Mensaje de biblioteca ausente**: en la VM, llamar a una `extern` cuya biblioteca no existe dice
  `library 'x' not found (tried libx.dylib, x.dylib, x); symbol 'f' is not in the process either`
  (antes hablaba solo del símbolo).
- SPEC (gramática y §FFI), REFERENCE §13 y MANUAL §16 explican cómo se resuelve el nombre en cada
  motor y qué pide el nativo al compilar.

## 1.27.71 — 2026-10-21

Hora local del sistema (M416, rayzip #200 y raycron #202). `tz` y `cron` **0.2.0** publicados.

- **`std/time`**: `local_offset_ms(instant_ms) -> int` (el desplazamiento UTC de la zona local del
  SO en ese instante, con su DST: `localtime_r` en unix —honra `TZ`—, la zona activa en Windows),
  `to_local(ms) -> DateTime` y `now_local()`. `DateTime` sigue siendo UTC; esto es lo único que da
  hora local en Windows, donde `tz` no tiene zoneinfo. Los tres motores.
- **`tz` 0.2.0**: `from_os() -> Zone` (zona respaldada por el SO: `offset_at`, `to_utc` con
  `Gap`/`Ambiguous`, `is_dst_at`, abreviaturas `UTC±HH:MM`) y `system()` que ya no falla nunca
  (`TZ`, `/etc/localtime` y, sin TZif, `from_os()`). `load(name)` en Windows sigue dando `Err`.
- **`cron` 0.2.0**: `cron/local.next_after_in` dispara en las DOS pasadas del solape de otoño para
  un schedule horario (`0 * * * *`, `*/15 * * * *`) y solo en la primera si fija la hora.
- Test `release_cli` sin la carrera de la clave mutada (1 de cada 256 claves empezaba por `00`).

## 1.27.70 — 2026-10-21

- **`std/inflate` incremental en el runtime** (M415, rayzip #189): `inflate_stream`/`zlib_stream` +
  `stream_push` usan un decodificador de miniz por stream cuando el build trae `deflate` (el
  código raylang sigue de respaldo). Medido con un stream zlib de 2000 mensajes con `Z_SYNC_FLUSH`
  (387 KB → 2,8 MB, pushes de 4 KiB): VM 2140 ms → 16 ms; nativo 169 ms → 23 ms. Nuevo
  `stream_close(z)` para liberar un stream de sesión abandonado a medias (uno que terminó o falló se
  libera solo). Cambios visibles: `stream_push` devuelve lo decodificado hasta el momento (también
  de un bloque a medias; cada mensaje con `Z_SYNC_FLUSH` sigue saliendo entero en su push) y un
  stream corrupto dice `corrupt DEFLATE stream`.

## 1.27.69 — 2026-10-21

Las dos notas menores que dejó la revisión de las apps nuevas (IDEAS §113 #7 y #8, M414).

- **Parar `ray test --native` se lleva al binario de prueba** (raystat #207, nota): el runner
  corría cada prueba con un `Command::output` sin registrarla, así que un Ctrl-C o un SIGTERM a
  `ray test` dejaba el binario huérfano (colgado para siempre si la prueba lo estaba). Ahora corre
  bajo el mismo supervisor que `ray dev`: el pid se registra mientras vive y el handler de cierre
  le reenvía SIGTERM (CTRL_BREAK + Job Object en Windows) antes de salir con 130.
- **`ray fmt` converge en una pasada** con un literal de struct cuyo campo es un `if … else if …`
  dentro de una llamada (`xs.push(Item { risk: if … })`): la decisión de repartir la llamada miraba
  solo la forma del argumento, no lo que llevaba dentro, y el resultado dependía de si los bloques
  del `if` venían en una línea en la fuente (dos pasadas distintas). El literal se pega a la
  llamada desde la primera.

## 1.27.68 — 2026-10-21

- **Windows: una fibra en `net.tcp_accept` paraba su worker entero en el binario nativo x86_64
  (M413, raystat #222)**: `accept` corre sobre un `try_clone()` del listener y en Windows el
  duplicado no hereda el modo no bloqueante, así que bloqueaba el hilo y todas las fibras fijadas a
  él (cualquier servidor HTTP perdía un worker; censo 13/16). El clon repone `set_nonblocking`
  (también el de UDP). Medido en una VM emulando x86_64: 16/16.
- **Windows, VM: con un socket aparcado no se atendía la tubería de un proceso hijo** (raymcp, el
  mismo hallazgo): `mcp.connect` con un `webserver` esperando en otra fibra agotaba los 15 s del
  `initialize`. El poller de Windows esperaba a cuantos de 10 ms pero solo re-despertaba las
  esperas sin fd de UI y watch, nunca las de un pipe. Ahora mira la tubería (`PeekNamedPipe`):
  conecta en ~270 ms.

## 1.27.67 — 2026-10-21

Los paquetes de agentes (raymcp #219–#221, M412). `llm`, `mcp` y `agent` **0.2.1** publicados.

- **`ray registry mirror` escribe rangos del índice** (`net = "^0.10.1"`) para las dependencias
  hermanas, en vez de un tag git exacto: `ray add agent` ya no arrastra `net` v0.5.0, y el proyecto
  que pida `net ^0.10` comparte una sola copia (#219). `ray fetch` dice ahora **quién pedía qué**
  cuando una versión fijada por una dependencia queda sustituida por otra mayor («note: 'net' is
  pinned to v0.5.0 by llm … but v0.10.1 is used»).
- **`mcp/serve.write_tool`** declara una herramienta que cambia algo reversible
  (`destructiveHint: false`); el cliente lee `destructiveHint` en `Tool.destructive` y
  **`agent.connect` la trata como `WRITE`**: en `EDITS` corre sin preguntar (#220).
- **`llm` y `mcp` reexportan sus tipos**: `llm.Config`, `llm.ToolCall`, `llm.Reply`, `mcp.Tool`…
  valen como anotación sin adivinar el módulo (#221). **`ray doc`** muestra los tipos importados con
  su módulo: `for_anthropic(model, api_key) -> llm/config.Config`.

## 1.27.66 — 2026-10-21

Las seis apps nuevas de ray-apps (rayzip, raycron, raydata, raystat, rayffi, raymcp) ejercitan
la FFI, la compresión, UDP, los procesos y Windows ARM64 (M411, hallazgos #188–#221).

- **Binario nativo, lo que la VM ya hacía**: `ffi.errno()` (era un stub y `--release` no compilaba,
  rayffi #210); `u64` en una `extern fn` (rayffi #209); `parse_int` y demás funciones del prelude
  como valor, `.and_then(parse_int)` (rayffi #213); un `Option` de una tupla de 4 o más elementos
  (raymcp #218); un `ptr` —solo o dentro de un struct— por un canal o capturado por `spawn` (antes
  pánico en el runtime, rayffi #214); `worker_count()`/`worker_id()` sin fibras, en Windows ARM64
  (rayzip #197); `print` de un `Result<bytes, _>`; y `assert_eq` sobre un tipo con `impl Eq`/`Show`
  propio (raydata #206).
- **`process.run()` ya no bloquea el worker** en un binario nativo (raycron #201): espera al hijo en
  el pool bloqueante y la fibra aparca, como `fs.sync`. Antes, con un job largo en el mismo worker,
  el programador se congelaba mientras durase.
- **`net.set_read_timeout` es del handle** también en nativo (raystat #207): puesto en una fibra,
  `recv_from` en otra esperaba para siempre.
- **`ray build --native --release` es portable** (rayffi #216): ya no fija `target-cpu=native`, que
  rompía `ring` en el runner `macos-14` de GitHub y daba binarios que podían no arrancar en otra
  máquina. `--cpu native` (o un modelo concreto) lo pide.
- **`extern fn` por módulo** (rayffi #212): dos módulos —o dos paquetes— pueden declarar la misma
  función C; desde otro módulo se llama calificada (`zpool.compress2(…)`). El nativo acepta también
  `extern "libz"`/`"libz.1.dylib"` (rayffi #215). La REFERENCE §13 explica cómo se encuentra la
  biblioteca en cada motor, que C puede escribir en un `bytes` (parámetro de salida) y el nuevo
  `ffi.buffer(n)`; en la VM un literal `b"…"` ya no cambia si C escribe en él (rayffi #211).
- **Checker**: un `match` sobre una tupla con variantes del enum del propio módulo dejaba de compilar
  cuando otro módulo lo importaba (raydata #204); `@derive(ToJson)` sin el import señala el `@derive`
  y dice qué importar (raydata #203); `a == b` sobre un `T: Eq` sugiere `a.eq(b)`. `==`/`!=` siguen
  siendo estructurales: la REFERENCE decía que `impl Eq` los cambiaba y no era así (raydata #206).
- **`ray doc Ord`** (y `Eq`, `Hash`, `Show`, `ToJson`…) da la firma del trait y quién lo implementa
  (raydata #205).
- **Compresión**: `inflate.gunzip` lee archivos gzip de varios miembros, como `gzip -d`, y verifica
  CRC e ISIZE de cada uno (rayzip #188); `inflate_raw_consumed` dice cuánta entrada usó el stream y
  `stream_remaining` lo que siguió al bloque final (#191); `crc32_update` para sumar por trozos
  (#192); `deflate.deflate_raw_level` (nivel 0–10) y `deflate_raw_chunk`, trozos de un mismo stream
  con memoria acotada y comprimibles en paralelo (#190).
- **`std/fs`**: `read_link(path)` (#195) y `set_mtime(path, ms)` (#194); `symlink` en Windows con un
  destino con `/` creaba un enlace que no se podía seguir (#198); la doc de `chmod` dice que en
  Windows es `Err` y `Stat.mode` vale 0 (#199).
- **`std/net`**: `set_recv_buffer`/`set_send_buffer` (`SO_RCVBUF`/`SO_SNDBUF`) para absorber
  ráfagas UDP (raystat #208).
- **`ray test --native`**: `launch_mode()` dice `"test"` y `self_command()` es `[binario, "test"]`,
  como bajo `ray test` (raymcp #217).
- **Docs**: `llms.txt` con una sección de FFI, la nota de `ToJson` y la de `==` frente a `Eq`;
  `std/huffman` es solo el código estático de HPACK (rayzip #196).
- **Seguridad**: `rustls-webpki` 0.103.16 y `webpki-roots` 1.0.10 (RUSTSEC-2026-0382 y -0381:
  intermedios emSign desconfiados).

## 1.27.65 — 2026-10-17

- **Android: la barra de estado sigue al cambio de modo con la app abierta (M410, rayplay #181,
  segunda vuelta)**: con 1.27.64 los iconos cambiaban pero el fondo de la ventana —lo que se ve tras
  la barra con targetSdk 35— se quedaba con el color del arranque, y los iconos volvían a no verse.
  La shell vuelve a resolver `colorBackground` del tema vigente y lo fija en cada cambio de modo.
- **iOS: los errores de la página llegan a la consola sin `--devtools` (rayround #182)**: la shell
  reenvía a stderr los errores no capturados, los rechazos de promesas y `console.error`/`console.warn`
  con prefijo `[page] …` (mensaje y `archivo:línea:columna`), que es lo que muestran `simctl launch
  --console-pty` y Xcode. En Android ya salían en `adb logcat -s ray` por el propio WebView; se
  documenta. Handbook «App móvil» §11.
- **`min(a, b)`/`max(a, b)` explican el error (takeit #178, parte E)**: «'min' expects 1 argument(s),
  received 2 (min is the iterator terminal; for the smaller of two values use math.min after import
  std/math)». Mismo texto en el espejo selfhost.

## 1.27.64 — 2026-10-17

- **Android: los iconos de la barra de estado se ven en modo claro (M409, rayplay #181)**: la shell
  arrancada en claro pintaba la hora, la wifi y la batería en blanco sobre el fondo casi blanco. El
  tema claro no pedía iconos oscuros, y como desde 1.27.62 la Activity no se recrea al cambiar de
  modo, tampoco había quien los reaplicara. Ahora el tema claro lleva `windowLightStatusBar` y la
  shell fija la apariencia de las barras de estado y de navegación según el modo al arrancar y en
  cada cambio (API 30+ por `WindowInsetsController`, antes por los flags de systemUi). Regenera el
  shell (`ray bundle --android`) para recibirlo.

## 1.27.63 — 2026-10-17

- **`ray test <archivo>` con ruta relativa volvía «no tests (@test) in the project» (M408,
  takeit #180)**: `ray test src/util.ray` —y hasta `ray test src/main.ray`, la propia entrada— no
  corría nada aunque el archivo tuviera `@test`. El filtro de módulos ajenos (M390) buscaba el
  `ray.toml` subiendo desde la carpeta de la suite, pero con una ruta relativa no puede subir más
  allá de `src`, no lo encontraba y tomaba el propio proyecto por dependencia: todos sus tests se
  descartaban. Ahora la carpeta se canoniza antes de buscar.
- **`std/crypto.hash_clone(h)` (takeit #179)**: bifurca un hasher incremental — un handle nuevo con
  el mismo estado mientras el original sigue abierto. El digest de un prefijo y el del archivo
  entero salen de una sola pasada (transferencias reanudables, checkpoints), sin alimentar dos
  hashers ni releer el prefijo. Igual en los tres motores (ring `Context` es `Clone`).
- **`ray doc min`/`max` (y el MCP) describían «the smaller of two numbers» (takeit #178)**: eran
  entradas heredadas de cuando `min`/`max` eran builtins; hoy son los terminales de iterador del
  prelude (`Iter<T: Ord> -> Option<T>`) y `min(3, 5)` falla por aridad. La doc es ahora la del
  prelude, que remite a `math.min`/`math.max` para dos valores. De paso, `ray doc` no encontraba la
  doc `///` de NINGUNA función genérica del prelude (buscaba `fn min(` y la firma es `fn min<`):
  `min`, `max`, `sort`… salían solo con la firma.

## 1.27.62 — 2026-10-16

- **Android: la página sigue al modo claro/oscuro del sistema (M407, rayplay #177)**: el shell de
  `ray bundle --android` fijaba un tema claro (`Theme.Material.Light`), y el WebView deriva
  `prefers-color-scheme` del tema de la Activity, así que una página con tokens claro/oscuro
  (ray-elements, por ejemplo) se quedaba en claro con el sistema en oscuro; en iOS y el escritorio
  ya seguía al sistema. Ahora el tema es `RayTheme` (`values/` claro, `values-night/` oscuro), el
  cambio de modo en caliente no recrea la Activity (`uiMode` en `configChanges`: la página recibe el
  `change` de `matchMedia` sin recargarse) y en API 29–32 el WebView recibe force dark «solo tema
  web» según el modo noche, sin oscurecer algorítmicamente páginas sin tema oscuro. Regenera el
  shell (`ray bundle --android`) para recibirlo. Handbook «App móvil» §11.

## 1.27.61 — 2026-10-15

- **Android: `std/media` (y toda llamada del programa al shell) ya no tumba la app desde una fibra
  (M406, rayplay #176)**: las llamadas Rust → Java del shell (`onOpen`, `onEval`, `onPick`,
  `onMedia`) se hacían en el hilo que las pedía, y desde una fibra de `spawn` eso es ejecutar código
  Java/ART sobre la pila de la fibra (128 KiB por `mmap`, fuera de los límites que ART registró al
  adjuntar el hilo): SIGSEGV y «stack corruption detected». Ahora salen por un hilo propio (`ray-jni`),
  adjuntado una vez, en orden; el shell ya las posteaba a su main thread, así que nada cambia de cara
  al programa salvo que `media.now_playing` desde el actor de audio funciona.

## 1.27.60 — 2026-10-15

- **`std/media` en Windows (M405, IDEAS §112, rayplay #170, tercera entrega)**: System Media
  Transport Controls por WinRT desde una ventana oculta del hilo de `std/ui`: título, artista,
  álbum, carátula, estado y línea de tiempo en el panel del volumen del sistema, y las teclas
  multimedia y sus botones llegan como eventos `"media"` (Play/Pause como `toggle` si solo se declaró
  `toggle`; `seek:<ms>` desde la línea de tiempo). Verificado en Windows 11 ARM64 con el gestor de
  sesiones multimedia de WinRT. Con esto `std/media` cubre las cinco plataformas.

## 1.27.59 — 2026-10-15

- **`std/media` en Android y Linux (M404, IDEAS §112, rayplay #170, segunda entrega)**: en Android
  el shell de `ray bundle --android` publica una `MediaSession` con metadatos, estado y acciones, y
  una notificación `MediaStyle` ligada a ella (lo que pinta los controles en la pantalla de bloqueo y
  en los ajustes rápidos desde Android 13); las órdenes vuelven como eventos `"media"`. Regenera el
  shell: uno anterior devuelve `Err`. En Linux, MPRIS por D-Bus (`org.mpris.MediaPlayer2.<programa>.
  instance<pid>`) con GIO cargado en caliente y un hilo propio, sin GTK ni ventana: `playerctl`, los
  applets del escritorio y las teclas multimedia ven el programa (metadatos, posición extrapolada,
  carátula por `file://`) y le mandan `Play/Pause/PlayPause/Next/Previous/Stop/Seek/SetPosition`.
  Windows sigue en `Err`.

## 1.27.58 — 2026-10-15

- **`std/media`: «Now Playing» y controles multimedia del sistema (M403, IDEAS §112, rayplay #170)**:
  `media.now_playing(NowPlaying)` publica título, artista, álbum, duración, posición, estado y
  carátula en la pantalla de bloqueo, el Centro de control y el widget de Now Playing;
  `media.controls([...])` declara qué órdenes atiende el programa y desde entonces los botones de
  los auriculares, las teclas multimedia, el reloj o CarPlay llegan como eventos `"media"` de
  `std/ui` (`play`, `pause`, `toggle`, `next`, `previous`, `stop`, `seek:<ms>`); `media.clear()`
  retira el programa. Backend MediaPlayer en macOS e iOS (el shell de `ray bundle --ios` enlaza el
  framework; hace falta `[ios] background_audio = true`); Android y Linux devuelven `Err` hasta
  `MediaSession` y MPRIS. Headless: traza y el inyector `RAY_UI_MEDIA` para pruebas.

## 1.27.57 — 2026-10-15

- **Nativo: el worker ocioso ya no gira cuando un plazo está a menos de 1 ms (M402, raygate #175
  ⚠️, la causa real)**: el timeout del poller se calculaba truncando a milisegundos, así que un plazo
  a 0,3 ms daba `0` («no esperes») y el worker sondeaba el poller en bucle hasta que vencía; y los
  plazos de lectura CANCELADOS (el dato llegó antes) se quedaban en el heap y seguían fijando ese
  timeout. Con `http` armando un plazo de 5 s por lectura a miles por segundo, siempre había uno a
  menos de 1 ms y el worker no dormía nunca. Ahora el timeout redondea hacia arriba y los plazos
  cancelados se retiran del heap. Reproducido en Linux arm64 (Docker, 6 CPU) con un proxy
  `net/webserver` + `http.Pool` a un upstream de 10 ms y 32 conexiones: 43 % → 16 % de CPU
  (`shared` 17 %); con 8 conexiones, 14 % → 7 %. 1.27.56 (M401) había quitado otro coste real, el
  aviso de `close` a todos los workers, pero no era el de raygate, que usa un pool keep-alive.

## 1.27.56 — 2026-10-14

- **Nativo: `close` ya no despierta a todos los workers (M401, raygate #175 ⚠️ regresión de
  1.27.54)**: cerrar un socket avisaba al reactor para que re-armara sus intereses (el registro de un
  fd cerrado muere en silencio y una fibra aparcada en él no despertaría), y con el reactor por
  worker ese aviso iba a TODOS los workers, cada uno re-armando todos sus fds. Un proxy con una
  conexión al upstream por petición pagaba N despertares y N re-armados por petición: raygate medía
  3× la CPU de 1.27.19 en la ruta con upstream lento. Ahora cada fd lleva anotado qué reactores
  tienen fibras aparcadas en él y `close` solo avisa a esos (a nadie, en el caso normal); y un
  worker que no va a dormir vacía su tubería de despertar para no volver a despertarse en vano. El
  repro mínimo (proxy `net/webserver` + `http.fetch` a un upstream de 10 ms, 32 conexiones) pasa de
  53 % a 32 % de CPU en modo local, por debajo del modo compartido (45 %).

## 1.27.55 — 2026-10-14

- **`audio.flush` corta con el fundido anti-clic de verdad (M400, rayplay #171/#173)**: `flush`
  truncaba el anillo a la cola de la rampa y confiaba en que el callback de CoreAudio la fundiera al
  ver «solo queda la cola»; pero el programa escribe la nueva posición nada más volver `flush`, el
  callback encontraba cola + datos y cortaba en seco — un chasquido en cada seek a 44,1 y 48 kHz
  (y desde 1.27.54 a cualquier frecuencia, al cambiar el reparto de tiempos). Ahora `flush` funde la
  cola en el propio anillo y la siguiente escritura entra con rampa de subida justo detrás, aunque
  llegue antes de la siguiente vuelta del callback. La traza (`RAY_AUDIO_TRACE=1`) cuenta `flushes N`
  aparte de los fundidos del callback. Dos pruebas sobre las muestras, no sobre el contador.

## 1.27.54 — 2026-10-14

- **Nativo: reactor por worker por defecto (M399, IDEAS §110, raykv #163, raygate #75/#107)**: cada
  worker del scheduler sondea su propio kqueue/epoll, así que aparcar una fibra en su socket ya no
  cruza de hilo (buzón + tubería + condvar por cada E/S en el modelo anterior). El servidor TCP
  mínimo del hallazgo pasa de 194k a 233k peticiones/s con un worker y a 245k con dos (93 % de
  Redis, igual que un kqueue por hilo escrito en Rust), y un servidor con 11 workers gasta 131 % de
  CPU en vez de 406 % para el mismo caudal. `RAYLANG_REACTOR=shared` recupera el hilo reactor único;
  Windows lo conserva siempre. Tres arreglos del modo local que el prototipo de M358 no medía: un
  worker con E/S armada no gira (su E/S lista solo la ve su poller); con trabajo ya visible no
  sondea el poller a timeout 0 (en macOS cuesta 12 µs sin nada listo: el ping-pong de actores entre
  workers iba a 64k ops/s en vez de 873k); y una fibra que cede va al final de la cola, detrás de su
  hija de `spawn_local`. El modelo de actores no cambia. Documentado el reactor y el valor por
  defecto de `RAYLANG_SPIN_US` (10 µs) en REFERENCE y `llms.txt`.
- **Dependencias: `rustls` 0.23.45 → 0.23.46** (RUSTSEC-2026-0347..0350, publicados el 14 de octubre: datos
  en búfer tras un rechazo de ECH, descompresión Brotli de certificados sin cota, degradación del
  intercambio de claves por un `ServerHello` sin autenticar). raylang no usa ECH ni compresión de
  certificados; se actualiza porque `cargo audit` lo exige y por higiene.

## 1.27.53 — 2026-10-14

- **`std/audio`: `open_format(rate, channels, format, latency_ms)` con `"s16le" | "s24le" |
  "s32le" | "f32le"` (M398, IDEAS §111, rayplay #167)**: un reproductor de FLAC/ALAC de 24 bits ya
  no tiene que reducir con dither. El formato va nativo al dispositivo donde el backend lo acepta
  (CoreAudio en macOS/iOS los cuatro; ALSA y AAudio según dispositivo, con caída a s16le) y se
  convierte a s16le en el hilo alimentador donde no (WASAPI). `open`/`open_latency` siguen siendo
  s16le. Medido en macOS: los cuatro formatos suenan con un fundido y cero huecos.
- **`audio.flush(h)` (M398, rayplay #166)**: descarta lo escrito y aún no sonado (cola y anillo)
  sin cerrar la salida — lo que pide un salto o una pausa; antes había que cerrar y reabrir, y la
  posición vieja seguía sonando hasta la pista de latencia. El corte lleva la rampa anti-clic
  (CoreAudio); ALSA hace `drop` + `prepare`, AAudio `pause` → `flush` → `start`. El alimentador
  espera ahora con `poll` de 20 ms en vez de un `read` bloqueante, para atenderlo aunque el
  programa no escriba.

## 1.27.52 — 2026-10-14

- **Nativo: pasar un `const` arreglo a una función que no lo muta tampoco lo copia (M397, rayplay
  #168 ⚠️)**: 1.27.51 lo arregló solo en la VM alegando que la copia compartida por hilo no podía
  cruzar un aparque de fibra; una fibra ejecuta siempre en su worker de origen, así que es seguro
  y la llamada pasa `NAME__shared()` al parámetro de solo lectura. Medido (1 M llamadas,
  `--release`): tabla de 180, 35 → 4 ms; de 1800, 157 → 4 ms (la copia local, 5 ms).

## 1.27.51 — 2026-10-13

- **Nativo: un literal de array de miles de elementos ya compila (M396, rayplay #164, issue
  #530)**: los literales puros (`0`, `1.5`, `"a"`, `-3`) van en línea en el `vec![…]`; antes cada
  elemento se izaba a un `let` propio y 3000 de ellos en un bloque tumbaban a rustc con SIGBUS.
  En un literal mixto solo se izan los elementos que pueden tomar prestado. Medido: 3000 y 6400
  enteros compilan.
- **Un tipo desconocido en un campo señala el campo (M396, rayplay #165, issue #531)**: «unknown
  type» y «'Channel' is a builtin type… shadows your struct» salen en la línea del campo con el
  cursor en el tipo (y en la variante, en un enum), no en la cabecera del struct que lo usa.
- **Pasar un `const` arreglo a una función que no lo muta ya no lo copia (M396, rayplay #168)**:
  un análisis de solo lectura por parámetro (`src/readonly.rs`: índice, `for`, `len`/`contains`,
  `==`, paso a otra función que tampoco muta; `push`/`pop`/`t[i] = v`/alias lo descartan) deja
  pasar la copia compartida de M391 en la VM. 100 000 llamadas con una tabla de 180: 127 → 6 ms.
  El nativo ya costaba 3–4 ms y no cambia.
- **Docs (rayplay #166, #169)**: `close(h)` sobre una salida de audio no bloquea, lo encolado
  sigue sonando con un fundido y no se puede descartar (REFERENCE, `ray_doc close`, `std/audio`);
  la lista de `--without` es una sola en `ray build --help`, REFERENCE y `docs/build.md` (16
  subsistemas: `crypto,tls,sqlite,regex,bigint,qr,deflate,keychain,unicode,watch,audio,ui,
  process,mimalloc,ahash,fibers`), con un test que las compara. `std/audio` con otros formatos
  (#167) y «Now Playing»/controles del sistema (#170) quedan clasificados en IDEAS §111–§112.

## 1.27.50 — 2026-10-13

- **`bytes_concat([bytes]) -> bytes` y `std/collections/bytesbuilder` (M395, raykv #162)**: unir
  muchos trozos de `bytes` en tiempo lineal (una reserva del total). `+` sobre `bytes` copia todo lo
  acumulado en cada llamada: 8 MB en 65 536 trozos tardaban ~8,2 s en la VM y en nativo; con
  `bytes_concat`, 3 ms (VM) y 1 ms (nativo). `BytesBuilder` (`new push push_byte build len count`)
  es el gemelo de `StringBuilder`, con octetos sueltos sin coste cuadrático. Como todo builtin
  libre, el nombre queda reservado: un programa con su propia `fn bytes_concat` debe renombrarla
  (o borrarla: el builtin hace lo mismo con `[a, b]`). Las gramáticas de Sublime/VS Code lo colorean.
- **`base64_decode_bytes(b, from, to)` / `base64url_decode_bytes` (M395, rayplay #161)**:
  decodifican el tramo `[from, to)` de unos `bytes` (clamp de `sub_bytes`) sin copiarlo ni pasar
  por `string`; mismos errores y estrictez que `base64_decode`.
- **`substring` sobre un string con caracteres no ASCII ya no materializa el string entero (M394,
  rayplay #160, issue #527)**: el tramo `[i, j)` se corta recorriendo el UTF-8 hasta `j` y se copia
  una sola vez, en la VM y en el binario nativo. Antes el camino no-ASCII construía el `Vec<char>`
  completo y otro `String` (~6 B/carácter sobre todo el string: 78 MB → +474 MB y 137 ms por
  llamada); medido en la VM, 78 → 44 ms y ~110 MB menos de pico.
- **`ray doc string.index_of` / `string.last_index_of` ya dan su propia doc (rayplay #159)**: decían
  «Octet index» porque tomaban las `///` del método homónimo de `bytes`; la unidad (carácter) consta
  también en la fila de `index_of` de REFERENCE.
- **Bundle de Windows instalable en otra máquina (ray-sublime #119)**: `ray bundle` deja un
  `install.ps1` (gemelo del `install.sh` de Linux) que rehace `<name>.lnk` con destino, cwd e icono
  de su ubicación real y lo copia al menú Inicio; `std/update` rehace también el icono del acceso
  directo al instalar (antes quedaba apuntando al temporal de quien compiló).
- **Docs y avisos (raykv #162, rayplay)**: la fila de `bytes` dice que `+` copia el resultado entero
  en cada llamada (no «lineal amortizado») y cómo acumular muchos trozos; `ray dev --device` avisa
  una vez si el `.gitignore` no excluye `.ray-dev`, y `llms.txt` lo nombra.

## 1.27.49 — 2026-10-13

- **Nativo: `for i in 0..xs.len()` con `xs[i] = …` o `xs.push(…)` en el cuerpo ya no revienta
  (M388, rayplay #156, issue #521)**: los extremos del rango se evalúan a temporales antes del bucle.
  En Rust los temporales de la expresión del iterador viven todo el `for`, así que el `borrow()` del
  `.len()` se retenía durante el cuerpo y el `borrow_mut` moría con «RefCell already borrowed» — solo
  en el binario (la VM iba bien).
- **`[app] opens` traduce los MIME a su UTI en el bundle de macOS (M389, ray-sublime #153, issue
  #519)**: `image/png` → `public.png`, `text/markdown` → `net.daringfireball.markdown`, `audio/wav`
  → `com.microsoft.waveform-audio`… (unos 50 MIME corrientes); antes todos acababan en `public.data`
  («cualquier archivo») y la app aparecía en «Abrir con» para todo. Un MIME sin UTI conocido no
  entra en el plist y `ray bundle` lo avisa (Linux lo recibe tal cual en `MimeType=`);
  `LSItemContentTypes` y las extensiones salen sin duplicados.
- **`ray test` no corre las `@test` de las dependencias (M390, ray-remote #149)**: los módulos de un
  paquete por clave o de `.ray-deps/` no son del proyecto; sus pruebas son del paquete (`ray test`
  dentro de él). Antes entraban en la suite de la entrada que los importaba y se contaban como
  propias (ray-remote: 50 en vez de 38).
- **Docs (ray-remote #154, rayplay #158/#113/#111)**: qué proyecto usa un comando (el `ray.toml`
  por encima del directorio actual, si no el del archivo; un archivo suelto compilado desde otro
  proyecto hereda sus dependencias); el valor `unit` se escribe `{ }` y `()` no es una expresión
  (REFERENCE, `llms.txt` «Mistakes»; `()` como literal → IDEAS §108); la fila de `bytes` ya no dice
  que `push` + `bytes_of` sea dos órdenes más lento (medido: es lo más rápido en la VM); `ray dev
  --device` documenta `.ray-dev`.
- **Indexar un `const` arreglo ya no lo reconstruye en cada acceso (M391, rayplay #157, issue
  #522)**: las lecturas `C[i]`, `C.len()` y `C.contains(x)` de un `const` de tipo arreglo de escalares
  (`int`, `float`, `bool`, `string`, `char`, `bytes`) comparten UN arreglo por fibra (VM) o por hilo
  (nativo, `thread_local`), materializado la primera vez. 2000 elementos, 10 M lecturas: nativo 2234 →
  31 ms; VM (1 M) 12 958 → 60 ms — lo mismo que una copia local. Todo otro uso (`let t = C;`, pasarlo,
  `C.push`) sigue dando un arreglo fresco, así que mutar un alias no cambia lo que leen los demás; un
  `const` de tuplas o structs no cambia.

- **Nativo: `fs.sync` ya no para el worker de fibras (M392, raykv #155, issue #520)**: con fibras,
  `fs.sync` (F_FULLFSYNC en APFS, ~4–5 ms) corre en el pool bloqueante sobre un `try_clone` del
  descriptor y la fibra aparca; el worker sigue con sus otras fibras. Antes el actor del AOF
  bloqueaba el hilo 5 ms por petición y, en una de cada cuatro corridas, las conexiones nacidas en su
  worker esperaban de 0,5 s a toda la corrida (la cesión cada 32 operaciones no alcanza a una syscall
  de 5 ms). Repro de raykv (50 conexiones × 60 `fs.sync`): peor latencia 1,1–7,9 s → 242–265 ms,
  igual en todos los workers (la cola pura), mismo total. `sync_data` (decenas de µs) sigue inline.
- **Bundles de Linux y Windows medidos en las VMs (M393, ray-sublime #119)**: lo que el hallazgo
  pedía ya estaba (`install.sh` reescribe `Exec=`/`Icon=` al sitio real y registra el lanzador;
  `std/update` hace lo mismo con el `.desktop` y vuelve a crear el `.lnk` al instalar; el binario
  del zip de `ray release` lleva 755), y quedaban dos huecos: `install.sh` salía del zip con 644 y
  su `sed` de `Exec=` borraba el ` %F` de `[app] opens`. Ahora el `.sh` va ejecutable y el `sed`
  solo cambia la ruta.

## 1.27.48 — 2026-10-12

- **Selector de archivos del sistema en iOS y Android (M382, rayplay #152, IDEAS §106)**:
  `ui.pick_file`, `pick_files` y `pick_file_with` abren `UIDocumentPickerViewController` (modo
  copia) o `ACTION_OPEN_DOCUMENT` y devuelven copias dentro del sandbox de la app, legibles con
  `std/fs`; los filtros van por extensión. El shell lo presenta y responde por el puente nuevo
  (`ray_ui_set_pick_handler` / `ray_ui_pick_result`; en Android `RayBridge.onPick`/`pickResult`):
  hay que regenerar el shell con `ray bundle --ios`/`--android`; uno anterior responde `Err` con
  esa indicación. Carpetas y «guardar como» siguen sin existir en móvil. Verificado en el emulador
  Android de punta a punta (el filtro `wav,mp3` deja solo «Audio»/«Downloads», elegir un WAV
  devuelve su copia en `cache/ray-picked/…`) y en el simulador iOS (el selector se presenta; la
  vuelta con un archivo queda por verificar en un iPhone).
- **Las dependencias `path:` se importan por su clave (M383, ray-elements #135/#142)**: el primer
  segmento del `import` es la clave de `[dependencies]`, se llame como se llame el directorio
  (`ray_ds = "path:../lib/ray-ds"` → `import ray_ds/bridge;`; antes mandaba el nombre del directorio
  y la clave no contaba). Dentro de un paquete, `import <name>/x;` con su `[package] name` resuelve a
  su raíz en cualquier clon (antes solo si el directorio se llamaba igual). El «module not found» de
  una clave declarada dice dónde vive el paquete y que no tiene ese módulo, en vez de mandar a
  declararla; el completion de `import` del LSP ofrece los módulos por su clave. §11 de la
  REFERENCE y `llms.txt` cuentan la forma (y que una dependencia `git+` es la raíz del repo).
- **`[] + xs` y tuplas con `Option.None` (M384, ray-elements #133/#137)**: el `[]` de `[] + xs`
  toma el tipo del otro operando (la copia idiomática de un arreglo, también en nativo), y una
  tupla con tipo esperado lo pasa a sus elementos — `("error", Option.None)` toma `Option<string>`
  del otro brazo del `match`, del tipo de retorno o de la anotación.
- **Un nombre de tipo donde va un identificador dice por qué (M385, ray-elements #134)**: `bytes:
  int` en un struct o `rep.bytes` → «expected a field name, but 'bytes' is a type name and cannot
  be used as an identifier (rename it)». `llms.txt` lista los nombres reservados.
- **`data-ray-drag` ve el shadow DOM (M386, ray-elements #138)**: el shim busca la zona de
  arrastre y los hijos interactivos por `composedPath()`; un `<button>` dentro del shadow root de
  un host arrastrable recibe el clic y un `data-ray-drag` dentro de un componente arrastra.
- **`set_titlebar_color(h, "")` en una ventana `full_content` (M387, ray-elements #141)**: la barra
  sigue transparente (antes volvía opaca y la página perdía los 28 px con `titlebar_height` aún en
  28). La doc dice que la luminancia fija la apariencia de la ventana y que la página la hereda en
  `prefers-color-scheme`.
- **El error de versión mínima recomienda `ray upgrade` (ray-elements #143)**, no `ray update-self`.

## 1.27.47 — 2026-10-12

- **Doc de módulo `//!` (M376, ray-ds #126)**: las líneas `//!` con que empieza un archivo `.ray`
  son la documentación DEL MÓDULO (inglés, pública, como `///`): `ray doc` la pone bajo el título
  y el listado de un módulo (`ray_doc std/x` del MCP, `ray doc std/x`, módulos del proyecto) abre
  con ella. `std/template` la estrena contando lo que sus firmas no cuentan: la sintaxis común y
  las plantillas COMPILADAS `.ray.html` (`{% params %}` primero, `{% import %}`, `page.render(…)`).
- **`audio.open_latency` honra las pistas pequeñas (M378, 1942 #108, issue #512)**: a 22 050 Hz
  mono ninguna pista por debajo de 100 ms bajaba de ~130 ms en cola, porque los suelos de las tres
  etapas iban en octetos (2 KiB de socket, 4 KiB de anillo, 1 KiB por búfer) y en milisegundos
  eran 46 + 93 + 70. Ahora los suelos son de tiempo (socket 20 ms, búferes 5 ms, anillo = rampa
  anti-clic + 3 búferes; la rampa se acorta con la pista, lat/8 entre 2 y 10 ms), el socket fija
  `SO_SNDLOWAT` a un chunk (en macOS solo se reportaba escribible al vaciarse del todo) y la doc
  dice el rango 20–1000 y el suelo real (~50 ms en macOS). Medido en 22/44,1/48 kHz, mono y
  estéreo, VM y nativo: cero huecos; la cola sigue la pista desde 50 ms. `RAY_AUDIO_TRACE=1`
  imprime al cerrar el anillo, el silencio de keepalive, los fundidos y los huecos.
- **`json.parse` ya no cuesta 55× un string largo (M379, rayplay #150)**: el parser corría sobre
  `[char]` (un valor por carácter) y construía cada string carácter a carácter; un JSON con un
  string de 32 MB subía a 1,7 GB en nativo (y un WAV en base64 tumbaba la app en el iPhone). Ahora
  el cursor corre sobre `bytes` (`b[i]`, O(1)) y los strings salen en rachas (`sub_bytes` +
  `from_utf8`): el mismo JSON de 32 MB cuesta 142 MB y 0,11 s en nativo (8 MB: 747 → 67 MB en la
  VM). Mismos mensajes de error; UTF-8 inválido dentro de un string es `Err`.
- **`std/base64` en Rust (M380, rayplay #151)**: `base64_decode`/`base64url_decode`/`base64`/
  `base64url` llaman a los builtins `__base64_decode`/`__base64_encode` (`ray_runtime::b64`, el mismo
  archivo incluido textualmente en el binario nativo). 32 MB de base64: 2,2 s y 623 MB → 0,15 s y
  125 MB en nativo; 8 MB en la VM: 77 s y 306 MB → 0,12 s y 47 MB. API, estrictez (M59.3) y
  mensajes de error idénticos.
- **Los diálogos de archivo son solo de escritorio (M381, rayplay #152)**: la doc de `pick_file*`,
  `pick_folder*` y `save_file*` (y `llms.txt`) dice que en iOS/Android devuelven `Err("ui: file
  dialogs are not available on mobile (v1)")` y cuál es la vía allí (`<input type="file">` +
  `window.ray.request`, sin JSON para cargas grandes). Un selector nativo móvil queda en IDEAS §106.

## 1.27.46 — 2026-10-11

- **Nativo: un `match` cuyo primer brazo construye `Result.Ok(x)` sin contexto ya toma el tipo de los
  demás brazos (M373, ray-sublime #147)**: `match (o) { Some(v) => Result.Ok(Some(v)), None => f() }`
  tipa como el `Result<_, string>` de `f`, igual que el checker (y que el `if` desde M344); antes el
  hueco del primer brazo ganaba y un `"err ${e}"` posterior sacaba a `main` del subconjunto. Y el
  error «main is outside the supported subset: …» lleva ahora la posición `at L:C` de la sentencia
  más interna que lo produjo — antes había que bisecar `main` a mano.
- **`ui.launch_paths()` (M374, ray-sublime #148)**: lo que el sistema pidió abrir AL LANZAR la app
  —la carpeta soltada sobre el icono, «Abrir con»—, determinista y antes de cualquier ventana:
  arranca la app, espera a que termine de lanzarse (macOS `applicationDidFinishLaunching:`, que
  AppKit envía tras los `openURLs:` del lanzamiento) y devuelve las rutas sacándolas de la cola.
  `[]` = lanzada sin nada (restaurar la sesión solo entonces). Documentado además que los `"open"`
  del lanzamiento llegan al arrancar la app (primera ventana o menú), no antes. Verificado con un
  `.app` real en macOS 26 e igual en los tres motores (headless: `RAY_UI_OPEN`).
- **`[app] opens` con gramática documentada y aviso (M375, ray-sublime #146)**: los valores
  reconocidos —alias `folder`/`text`/`image`/`any`, extensión `.ext`, MIME `a/b`, UTI `com.x.y`—
  están en REFERENCE y `llms.txt`; cualquier otro (`"*"`, `"bogus"`) imprime un aviso en `ray
  bundle` en vez de colarse en silencio en `LSItemContentTypes`.

## 1.27.45 — 2026-10-10

- **Evento `"open"` y `[app] opens` (M370, ray-sublime #120)**: lo que el sistema pide abrir —
  soltar un archivo o carpeta sobre el icono del Dock, «Abrir con», `open -a App ruta` — llega a
  `ui.events()` como `"open"` con la ruta en `tag`, un evento por elemento, también con la app ya
  abierta (macOS, `application:openURLs:`). `[app] opens = ["folder", ".ray", "text"]` en
  `ray.toml` escribe `CFBundleDocumentTypes` en el `.app` y `MimeType=`/`%F` en el `.desktop`
  (alias `folder`/`text`/`image`/`any`, extensiones `.ext`, UTIs o MIME literales). En headless,
  `RAY_UI_OPEN=a:b` inyecta los eventos para probar el handler sin bundle. Verificado con un
  `.app` real: al arrancar y con la app corriendo.
- **`ui.single_instance()` (M370b)**: la primera instancia (`true`) atiende un socket local por
  `[app] id` y recibe sus propios `args()` y los argumentos de cada lanzamiento posterior como
  eventos `"open"` (rutas relativas existentes hechas absolutas); la posterior obtiene `false` y
  retorna de `main`. En Linux y Windows es lo que convierte «Abrir con» y `miapp ruta` desde la
  terminal en el mismo evento que el arrastre al icono en macOS.
- **Notificaciones, badge y atención (M371)**: `ui.notify(title, body)` / `notify_with(title, body,
  tag, sound)` muestran una notificación del sistema con el icono de la app, sin botones; pulsarla
  emite el evento `"notification"` con su `tag`. macOS: UNUserNotificationCenter en un `.app`
  (permiso la primera vez), `osascript` fuera de un bundle (visible en desarrollo, sin icono ni
  clic); Linux: `notify-send` (clic con libnotify ≥ 0.7.10); Windows: aún no (`Err`). `ui.badge`
  (icono del Dock) y `ui.request_attention()` (el Dock salta / la ventana se resalta). Headless:
  trazas y `RAY_UI_NOTIFY_CLICK=1` pulsa cada notificación.
- **Cesión cooperativa en los canales del nativo (M372, raykv #144)**: las operaciones de canal que
  completan sin aparcar ceden el turno cada 32 operaciones si hay otras fibras listas en el mismo
  worker. Arregla la inanición que raykv midió desde 1.27.37: con AOF (`fs.sync_data` por
  `SET`), las fibras de conexión nacidas en el worker del actor no arrancaban hasta que el buzón se
  vaciaba (peor latencia 1,1 s; ahora 10–17 ms, como en 1.27.21) — la regresión no estaba en el
  arco del despertar (1.27.40–42) sino en 1.27.37, cuyo reactor más rápido dejó de vaciar el
  buzón del actor. Coste medido en `actor_ask`/`actor_shard`: dentro del ruido (rt1 −3–5 %);
  `RAYLANG_COOP=0` lo apaga. SPEC §concurrencia documenta el modelo (fijación, bloqueo del
  worker en syscalls, cesión en canales); la doc de `spawn` deja de decir «Requires the VM
  engine» (#145).

## 1.27.44 — 2026-10-09

- **Paquetes web de las dependencias (M369, ray-ds)**: un paquete cuyo `ray.toml` declara
  `[web] package = "web"` (un directorio con su `package.json`) lleva ese paquete npm a las
  páginas de la app, que lo importan **por su nombre npm** como con un bundler —
  `import "@ray-ds/elements/button"` — sin que la app escriba nada: `std/ui` lo sirve en
  `ray://app/node_modules/<nombre npm>/` al abrir o montar, e inyecta en cada página HTML de
  `ray://app/` un import map construido con sus `exports` (`ui.import_map()` lo devuelve; una
  página con su propio import map se sirve tal cual). En vivo con `ray run`, horneado en el
  binario nativo y en el bundle. Y `ray run`/`fetch`/`update` lo enlazan en
  `node_modules/<nombre npm>` de la app (symlink; junction en Windows), la misma ruta sea la
  dependencia `path:` o de `.ray-deps/`: el editor resuelve los imports con sus tipos y va a su
  definición. `ray new` añade `/node_modules/` al `.gitignore`. Antes la página importaba
  `./ray-ds/components/button/button.js`, una ruta que solo existía en la ventana.

## 1.27.43 — 2026-10-09

- **El proyecto del archivo (M366, ray-ds)**: `ray run`/`check`/`build`/`test` con un archivo
  explícito, desde un directorio que no pertenece a ningún proyecto, toman el `ray.toml` del
  archivo (subiendo desde él): su manifiesto, sus `[dependencies]` y sus `path:` resuelven igual
  que desde dentro. Antes `ray run tools/src/main.ray` desde la raíz de un monorepo corría el
  programa sin proyecto y ray-ds copiaba a mano los módulos del paquete hermano. Un cwd dentro
  de un proyecto manda, como siempre.
- **Los assets de una dependencia (M367, ray-ds #139)**: el `[native] embed` de cada paquete
  (`path:` o `.ray-deps/`) entra al espacio de `std/embed` bajo su nombre
  (`ray_ds/assets/index.js`) — en vivo con `ray run`, horneado en el binario nativo, en el
  bundle y en el dispositivo de `ray dev --device`. `ui.mount_embed`/`mount_embed_at` montan ese
  prefijo en vivo desde el directorio del paquete; un prefijo que no es un directorio embebido
  (o `""` con dependencias) se monta por bytes, con las mismas claves en todos los motores. Un
  design system deja de necesitar un módulo generado con los archivos como constantes.
- **`ray registry mirror` (M368, ray-ds #140)**: publicar un paquete que vive dentro de otro repo
  (el `packages/web` del monorepo, el `ray_ds/` de un design system) como espejo de solo
  lectura — el paquete en la raíz de su repo, tag `v<versión>`, las dependencias hermanas
  `path:` reescritas a git pinneado, el README público con el bloque de instalación — y, con
  `--index`, su entrada en el índice (clon, `publish`, commit, push). `--readme-only` refresca
  solo el README/LICENSE. `tools/publish-packages.sh` queda como envoltura de una línea por
  paquete. Documentado en `PUBLISH.md` §8 y MANUAL §11: un paquete es la raíz de un repo; un
  monorepo publica espejos.

## 1.27.42 — 2026-10-09

- **`spawn_local`, `worker_id`, `worker_count` (M365)**: afinidad de worker en el binario nativo —
  la fibra nueva queda en el worker que la lanza y corre cuando la madre cede, sin despertar a
  otro hilo (en la VM es `spawn`). La pieza del estado por worker al estilo Seastar: un actor por
  worker consultado por los handlers de su `worker_id()`. Medido con `benchmarks/actor_shard.ray`:
  frente a un actor central, 2,4–5× consultas/s en Linux (4 workers) y 3,6–13× en macOS (11),
  a ~0,2 µs por consulta. Sin cambios para el código existente. SPEC §concurrencia,
  PERFORMANCE §13.

## 1.27.41 — 2026-10-09

- **Scheduler nativo: una fibra nueva prefiere un worker en spin (M364)**. Entre los workers de
  carga mínima, `spawn` elige uno que esté despierto y libre (en su spin-then-park) antes que el
  siguiente del round-robin, que solía estar dormido y costaba un despertar por futex; un worker
  despierto pero ocupado no se prefiere. El reparto por fibras vivas (M254) sigue mandando. Medido:
  `spawn` + respuesta 42 → 1,8 µs en una VM Linux de 4 vCPU con 4 workers (macOS 5,6 → 1,2);
  raylb en lazo abierto p99 −3–5 %; neutro bajo carga. PERFORMANCE §12.

## 1.27.40 — 2026-10-09

- **Scheduler nativo: despertar entre workers más barato (M363)**. Tres arreglos sin cambio de
  semántica: (1) los despertares de E/S que entrega el reactor no contaban en `pending`, que
  desbordaba y dejaba el spin-then-park de M319 apagado para siempre en ese worker desde la
  primera conexión (es lo que raylb midió como «`RAYLANG_SPIN_US=0` sin efecto»); (2) un worker
  solo se notifica si está dormido y el canal solo despierta hilos si hay alguno esperando (en
  Linux eran dos `futex_wake` por mensaje aunque nadie durmiera); (3) caché de pilas de fibra
  (`RAYLANG_STACK_CACHE`, 256 por defecto, `0` la apaga): un `spawn` ya no hace `mmap`/`munmap`
  ni paga los fallos de página de una pila fría. Medido con `benchmarks/actor_ask.ray` en Linux:
  ida y vuelta a un actor 1,7×, con 8–64 peticionarios 2,1–2,7×, envío de un sentido 3,5×, un
  solo hilo 3,4× (`futex` por 100 k vueltas: 1,07 M → 45 k); `spawn` + respuesta en macOS 10,5 →
  5,6 µs. Detalle en PERFORMANCE §12.

## 1.27.39 — 2026-10-07

Los hallazgos que las apps anotaron al revisar 1.27.38 (ray-apps/RAYLANG-FINDINGS.md #128–#132,
raylb L5/L21, rayauth R37/R40) y el paquete `oidc`.

- **Paquete `oidc` (0.1.0)**: el lado cliente de OpenID Connect — descubrimiento con JWKS y refresco
  por `kid`, inicio de sesión con código + PKCE S256 + nonce + `iss` (RFC 9207), canje y refresh,
  verificación de ID tokens y de access tokens RFC 9068 contra el JWKS (RS256, ES256, EdDSA),
  userinfo y logout iniciado por el RP. Nace del paquete que rayauth escribió para sus apps
  (rayauth R37); probado contra un proveedor de juguete en raylang, VM y nativo.
- **`ray registry publish` acepta paquetes-librería**: sin `mod.ray` ni `entry`, la cara del paquete
  son sus módulos `.ray` de la raíz, que se validan importándolos todos como haría un consumidor
  (antes: «has no package face»). Encontrado al publicar `oidc`.
- **`process.launch_mode()` / `under_test()` y `RAY_TEST=1`**: una forma estable de saber si el
  programa corre como binario, bajo `ray run` o bajo `ray test` (una suite que no debe tocar la
  configuración ni el llavero reales). La doc de `self_command` fija sus tres formas; 1.27.38 la
  había cambiado bajo `ray test` sin avisar (ray-sublime #130).
- **`std/toml`**: claves entre comillas simples (`'k' = 1`), y una clave entrecomillada que no
  podría ir desnuda (`"a.b"`, `"q k"`) conserva sus comillas en la ruta aplanada (`s."a.b"`), así
  que ya no choca con la clave `b` de `[s.a]` (ray-ds #121).
- **Plantillas compiladas `.ray.html`**: `{{ x | safe }}` da el mismo error claro que
  `render_template` («filters are not supported…») en vez de «name 'safe' not declared»; un `|`
  binario legítimo va entre paréntesis (ray-ds #131).
- **`match` sin patrones alternativos**: `"a" | "b" =>` es un error de sintaxis que remite a un
  brazo por patrón o a una guarda, y SPEC/llms.txt lo dicen (ray-ds #128).
- **Documentación**: `close(h)` del prelude cierra una ventana de `std/ui` (no hay `ui.close`), en
  `ui.open`, REFERENCE y llms.txt (ray-sublime #132).
- **`select_timeout` nativo con resolución de milisegundo**: el bucle esperaba un pulso fijo de
  10 ms sin mirar lo que le quedaba del plazo, así que 2 ms duraban 10 y 11 duraban 20 (en la VM ya
  era exacto). Ahora espera `min(restante, 10 ms)`; la doc fija la resolución (raylb L21).
- **net 0.10.1**: publica la doc de `request_bytes`/`pool_request_bytes`/`stream_with` que ya decía
  que el plazo acota también el connect (entró con R38 pero 0.10.0 se publicó antes; raylb L5).
- **Documentación**: `close(h)` sobre una ventana de `std/ui` en `ray doc close`; `template.compile`
  remite a las plantillas compiladas `.ray.html` y su forma (ray-ds #132, #126).
- **`ray profile`**: el tiempo propio descontaba solo la instrumentación de las llamadas hijas
  directas, cuando el inclusivo de las hijas ya venía descontado por todas sus descendientes; en
  macOS (coste calibrado mayor) salía `self > inclusive`. Ahora propio = inclusivo − hijas.
- **`update.check_with_version(url, current)`**: compara contra la versión que se le da, así una
  suite prueba la rama «al día» sin bundle; bajo `ray run`/`ray test` `current()` es `"dev"`, más
  viejo que cualquier versión, y la rama `Ok(None)` de `check` era inalcanzable (ray-sublime #129).
- **Tests**: el arnés de `webserver_stream_cli` anuncia su puerto efímero por stdout (una carrera
  de puertos ponía el CI en rojo), y el test del pool de `rpc` tras un reinicio deja más margen y
  muestra sus errores; la firma P-256 «manipulada» se comprueba contra otro mensaje (una de cada
  256 firmas empezaba por `0x00` y coincidía con la original).

## 1.27.38 — 2026-10-07

El barrido de hallazgos de ray-ds, ray-sublime, raylb y rayauth tras 1.27.37 (ray-apps/RAYLANG-FINDINGS.md
#110–#127, R38–R39, L5/L20).

- **Stdlib en inglés**: los 14 módulos de la stdlib que se embeben desde `examples/` (`std/uuid`,
  `std/regex`, `std/toml`, `std/template`, `std/markdown`, `std/inflate`, `std/json`,
  `std/protobuf`…) conservaban identificadores en español (`std::uuid::formato`, visible en un
  perfil de raylb); renombrados, y la guarda `naming_policy` vigila ahora todo lo que
  `src/stdlib.rs` embeba, viva donde viva.
- **`net.tcp_connect_timeout` prueba todas las direcciones resueltas** bajo un plazo total; 1.27.37
  solo probaba la primera, y como el cliente `net/http` pasó a dialar con plazo,
  `http://localhost:…` fallaba contra un servidor que solo escucha en IPv4 (regresión, rayauth R38).
  La doc de `request_bytes`/`stream_with`/`pool_request_bytes` dice ya que el plazo acota también la
  conexión (raylb L5).
- **`std/update` bajo `ray test`** se comporta como bajo `ray run`: `current()` es `"dev"`,
  `install_root()` es `None` y `apply`/`cleanup` no tocan nada. Antes tomaba el directorio del
  ejecutable `ray` por la raíz instalada y un test podía renombrar `~/.local/bin`. Además
  `apply_at` rechaza una raíz que contenga la toolchain (ray-sublime #114).
- **`ray release --publish`** toma la URL de descarga del repo **donde `gh` publica** (`--repo
  OWNER/NAME`, `GH_REPO` o el del directorio), no del remoto `origin`: con `GH_REPO` apuntando a otro
  repo el `update.json` nombraba un zip que no existía. Avisa si el repo destino es privado
  (ray-sublime #117).
- **Bundles de Linux y Windows instalables en otra máquina**: `std/update` reescribe al instalar el
  `Exec=`/`Icon=` del `.desktop` y vuelve a crear el `.lnk` apuntando a la raíz real; el bundle de
  Linux trae un `install.sh` que hace lo mismo para quien descomprime a mano. El zip de `ray release`
  guarda el ejecutable con modo 0755 (la comparación con la raíz del bundle nunca casaba y salía
  -rw-r--r--) (ray-sublime #119).
- **`std/toml`** acepta claves entre comillas (`"a.b" = 1`, `"0" = "0"`) y todo error dice la línea
  y, en una clave inválida, qué se encontró (ray-ds #121).
- **`std/template`**: un filtro al estilo Jinja (`{{ x | safe }}`) es error de compilación con la
  forma raylang (`{{& x }}`) en vez de un "" silencioso; la doc explica la verdad de una lista en
  cada motor (ray-ds #127).
- **`ray new`** escribe `raylang = "<versión del toolchain>"` en el `ray.toml` (ray-ds #125).
- Documentación: `ui.focus`/llms.txt sobre la ventana oculta fuera de la sesión gráfica (ray-ds
  #123); `ui.mount_dir` devuelve siempre 0 (rayplay #110); `update.http_get` solo `http(s)://` y
  cómo ensayar con `ray serve dist` (ray-sublime #115); las plantillas compiladas `.ray.html` en
  llms.txt (ray-ds #126); `.ray-dev` en `ray dev --help` (rayplay #111).
- **`std/json`**: `render_pretty(o, indent)`, `render_arr_pretty(a, indent)` y `reindent(texto,
  indent)` indentan respetando el orden de inserción de las claves (`stringify_pretty` las ordena
  porque un objeto parseado es un `Map`) (ray-ds #122).
- **`ray release --no-sign` y `ray release seal <dist>`**: un CI sin la clave privada empaqueta y
  escribe el manifiesto sin firma (y `--publish` se niega); quien publica comprueba cada artefacto
  (sha256 y tamaño) y lo firma después. Documentada la instalación de `ray` en una máquina limpia
  (install.sh/ps1 y los nombres de los assets) en llms.txt y REFERENCE (ray-sublime #118).
- **Dependencias**: una caché `.ray-deps/<pkg>` de otra versión (tras cambiar la versión en
  `ray.toml` y borrar `ray.lock`) se vuelve a descargar en vez de compararse contra el hash publicado
  de la nueva y acabar en «possible tampering» (rayauth R39).

## 1.27.37 — 2026-10-05

El arco de raylb (IDEAS §103, M355–M361): el `connect` que aparca, el lote de correcciones, el
scheduler y los `scope`, los paquetes, las herramientas, y la pila de red medida (reactor por
worker como prototipo, un contexto por conexión en el webserver).

- **`net.tcp_connect` y `net.tls_connect` ya no bloquean el hilo worker**: el dial corre aparte y
  la fibra aparca, como ya hacía `tcp_connect_timeout`. Antes, tantas fibras marcando a un host que
  descarta paquetes como hilos tenía el programa lo congelaban entero —temporizadores incluidos—
  hasta 75 s, y la VM no podía ni salir (M355, raylb L19/L14).
- **`net/http`** (`net` 0.10.0): el plazo de la petición acota también la conexión
  (`request_bytes`, `stream_with`, el pool); `connect` usa `DEFAULT_CONNECT_TIMEOUT_MS` (10 s) y
  `connect_timeout(base_url, ms)` lo elige. Un host sin ruta falla con «could not connect: connect
  timeout» en vez de colgar 75 s (M355, raylb L5).
- **Un `const` sin signo conserva su ancho**: `const A: u64 = 5;` compila (el tipo declarado es el
  contexto del literal) y `const K: u64 = 0xcbf29ce484222325;` ya no llega al runtime como `int`
  (antes: valor negativo al imprimir, error interno en la VM al operarlo y build nativo roto)
  (M356, raylb L2).
- **`u8`/`u32`/`u64` implementan `Eq`/`Show`/`Ord`/`Hash`**: `assert_eq` sobre un `u64`,
  `@derive(Eq, Show, Hash, ToJson)` en un struct con campos sin signo, `sort([u32])` (M356, raylb L3).
- **`for b in bs`** recorre los octetos de un `bytes` como `int`, y **`s.strip_prefix(p)` /
  `s.strip_suffix(p)`** devuelven `Option<string>` (M356, rayauth R34).
- **Nativo**: una local llamada `drop` junto a una closure ya no rompe el build; el parámetro de una
  closure no se confunde con una `var` homónima declarada más abajo; `let r = scope(fn() ->
  Result<T, E> { … })` infiere su tipo sin anotar; y lo que captura un `scope` se puede seguir
  usando después (M356, raylb L9/L12/L16/L17).
- **VM: varias fibras en `select_timeout` a la vez ya no pierden plazos.** El plazo se guardaba por
  un identificador que coincide entre fibras y solo despertaba la última; además podía marcar como
  vencida la lectura de un socket ajeno (M357, raylb L8).
- **Un `scope` que devuelve `Result.Err` mata a sus procesos hijos** antes de unir las fibras; antes
  esperaba a que el hijo terminara solo (para siempre, si era un servidor) (M357, raylb L15).
- **`process.listen_signal(sig)`**: `SIGHUP`, `SIGQUIT`, `SIGUSR1` y `SIGUSR2` llegan por `signals()`
  cuando el programa lo pide (`process.SIGHUP`, `process.sigusr1()`…) — recargar la configuración
  de un daemon sin reiniciarlo (M357, raylb L1).
- **`net/metrics`**: una búsqueda por actualización (antes recorría las series y renderizaba las
  etiquetas por bucket: 113 µs → 7 µs por `observe_l` + `inc`), y el handle `series(reg, name,
  labels)` con `inc`/`add`/`set`/`observe` en O(1) (M359, raylb L11).
- **`net/webserver`**: `serve_options_on(listener, opts, make_handler)` (listener propio + límites +
  apagado + TLS), `options().with_stop(ch)` (apagado por un canal) y `.quiet()` (nada en stdout)
  (M359, raylb L6/L7).
- **`net/trace`** genera los ids con un octeto aleatorio por cada dos dígitos y **`hex.hex_encode`**
  construye el string de una vez (`new_trace` 8,6 → 5,0 µs; `hex_encode` 4,7 → 2,4 µs) (M359, raylb L13).
- **`std/toml`**: la doc ya dice que los arreglos de tablas `[[a]]` se aplanan como `a.0.x`, y una
  tabla inline da «inline tables are not supported» en vez de «invalid int: {» (M359, raylb L4).
- **Intérprete**: `Map.new()` como expresión de cola de una función era un error interno (M359).
- **El proceso ya no se cuelga tras un error interno con stderr cerrado** (`ray run x 2>&1 | head`):
  el aviso se escribe sin poder fallar y el proceso sale con 101 (M359, raylb).
- **Paquetes-librería**: un proyecto sin `entry` ni `src/main.ray` se comprueba (`ray check`) y
  prueba (`ray test`) módulo a módulo; `ray run`/`ray build` explican que no hay programa (M360,
  rayauth R36).
- **`ray.toml`**: una tabla inline en `[dependencies]` (`x = { path = … }`) y un spec que parece una
  ruta (`"../x"`) dicen las formas aceptadas (`"1.2.3"`, `"path:../dir"`, `"git+<URL>@<ref>"`);
  documentadas en llms.txt, REFERENCE y el handbook (M360, rayauth R35).
- **`ray profile` descuenta su propia instrumentación** (coste por llamada calibrado al arrancar,
  restado por cada llamada hecha dentro de un marco) y lo dice en la cabecera; una función con
  muchas llamadas pequeñas ya no aparece inflada (M360, raylb L18).
- **llms.txt** describe qué closures no cruzan a un binario nativo y cómo escribirlas (M360, raylb L10).
- **Nativo (prototipo)**: `RAYLANG_REACTOR=local` da a cada worker del scheduler su propio poller
  y temporizadores (un aparcado de E/S ya no cruza de hilo); medido +5–8 % de req/s con 2–4
  workers y p99 más corta (PERFORMANCE.md §10). El default no cambia (M358, raylb).
- **`net/webserver` más barato por petición**: la dirección remota se pide una vez por conexión (no
  por petición keep-alive), la cabecera `Date` se formatea a lo sumo una vez por segundo y la
  variable del live-reload se lee al abrir la conexión; el runtime nativo ya no toma el mutex del
  registro antes de cada aparcado de lectura. Servidor pelado +9–15 % de req/s, proxy +8 %
  (PERFORMANCE.md §11) (M361, raylb).

## 1.27.36 — 2026-10-05

La fase 11 de rayauth (R29–R33) y `make install` por copia.

- **`std/template`**: las condiciones de `{% if %}` aceptan `not x`, `a == b` y `a != b` (rutas y
  literales); una condición que el motor no entiende es error de `compile` en vez de un falso
  silencioso (M354, rayauth R32).
- **`fs.make_temp_dir`** crea el directorio en exclusiva: ya no devuelve uno existente de otra
  ejecución con el mismo pid (M354, rayauth R33).
- **`ray doc` / `ray_doc`** documentan los alias de tipo públicos y resuelven su destino
  (`framework.ListenOptions` → `webserver.ServeOptions` y sus campos) (M354, rayauth R29).
- **`net/webserver`** (0.9.0): 413 para un cuerpo mayor que el límite, 431 para cabeceras grandes,
  408 al vencer la lectura (antes 400) (M354, rayauth R30). `db` 0.5.1: `sqlite.connect` habla de
  fibras (R6).
- **`make install` copia** `target/release/{ray,raylang}` a `~/.local/bin` en vez de enlazarlos: una
  compilación posterior ya no sustituye al binario instalado, y `ray upgrade` (que resuelve enlaces)
  gestiona la copia. Quien tuviera el enlace antiguo: `make install` una vez, o `ray upgrade`.

## 1.27.35 — 2026-10-05

`std/xml`: el último hallazgo de rayauth; los 28 de IDEAS §102 quedan cerrados.

- **`std/xml`**: parser a árbol (namespaces resueltos, entidades predefinidas y numéricas, CDATA,
  comentarios, PI; `DOCTYPE` rechazado a propósito), consulta (`child`, `find`, `find_all`, `find_ns`,
  `attr`, `text`, `text_of`), construcción y serialización (`serialize`, `serialize_doc`, `pretty`).
  Raylang puro (M353, rayauth R8).

## 1.27.34 — 2026-10-05

Correo saliente y sesiones en PostgreSQL: lo último del arco de rayauth.

- **`net/smtp`**: cliente SMTP de envío — STARTTLS (587), TLS implícito (465), AUTH PLAIN,
  mensajes de texto y HTML (multipart/alternative) con los helpers de `net/mail`, `send_raw` para
  MIME propio. Un servidor sin STARTTLS cuando se exige es error, no una degradación (M351,
  rayauth R7). Paquete `net` 0.8.0.
- **Sesiones en PostgreSQL**: `sessions.postgres(conn, ttl)` y `sessions.postgres_pool(pool, ttl)`
  con el mismo esquema y actor que SQLite; SQL portable a servidores antiguos (M352). Paquete `db`
  0.5.0.
- **Corregido (runtime TLS)**: `socket_read`/`socket_write` de string fallaban con «handle N is not a
  socket» sobre un handle TLS (tras `tls_upgrade`/`tls_connect`) en VM, intérprete y nativo; y en el
  nativo con fibras una escritura TLS cuyo `flush` devolvía `WouldBlock` se repetía y el peer recibía
  el texto duplicado (M351).

## 1.27.33 — 2026-10-04

Sesiones persistentes para `web` (rayauth R9).

- **Sesiones persistentes en `web`**: el almacén es enchufable (`net/session_store`) y `db/sessions`
  trae el backend SQLite — `sessions_with(sessions.sqlite(conn, 86400)?)` sobrevive a reinicios y
  réplicas, con TTL deslizante, barrido y `session_clear` (logout); `sessions(path)` sigue igual
  (M350, rayauth R9). Paquetes `net` 0.7.0, `web` 0.6.0, `db` 0.4.0.

## 1.27.32 — 2026-10-04

La cola del arco de rayauth: generar claves RSA y objetos en las plantillas.

- **`crypto.rsa_generate(bits)`**: claves RSA de 2048–4096 bits en PKCS#8, sin dependencias nuevas
  (`num-bigint` + el CSPRNG de ring; ~0,1–1 s); encadena con `rsa_pkcs1_sign`, `std/pem` y OpenSSL
  (M348, rayauth R1).
- **`std/template` con objetos**: `{{ user.name }}`, `{% if user.admin %}`, `{% for r in
  user.roles %}`, `{{ items.0 }}`; se construyen con `val_map([field("name", v)…])`/`ctx_map` o desde
  un JSON entero con `from_json` (M349, rayauth R15).

## 1.27.31 — 2026-10-04

El arco de rayauth (IDEAS §102): 24 de los 28 hallazgos de un proveedor de identidad escrito en
raylang, en cuatro oleadas (M344–M347).

- **Un local que no es función ya no tapa a un método UFCS.** `fn fail(r: Res, status: int) {
  r.status(status) }` llama a `status(Res, int)` en los tres motores (antes: «cannot call a value
  of type int»); si no hay función a la que ir, el error dice que el local no cuenta (M344, rayauth R17).
- **Una función del archivo de entrada ya no se cuela en el UFCS de otros módulos.** Definir
  `fn text(n: int)` en `main.ray` no rompe el `r.text("x")` que un módulo hace sobre el tipo de
  otro (M344, rayauth R13).
- **Nativo**: `let c = if (…) { Option.None } else { m.f()? }` con el struct en otro módulo, y
  `let _ = try_send(ch, v)` (también `try_recv`/`send`/`close` como valor) ya compilan en vez de
  dejar la función como stub (M344, rayauth R19 y R28).
- **Brazo de asignación en `match`**: `Option.Some(w) => x = w,` equivale a `=> { x = w; },`; `ray
  fmt` lo conserva (M344, rayauth R25).
- **`ray fmt` ya no rompe `(if …) + "b"`** ni saca los comentarios de una lista de parámetros al
  cuerpo; además reparsea su salida y se niega a escribir código que no parsea. Un cuerpo de una
  línea tras una línea en blanco ya no gana blancos entre sus sentencias (M345, rayauth R21/R26).
- **`const` con expresiones constantes**: `const IDLE_MS: int = 8 * 3600 * 1000;`, `"v" +
  ops.VERSION`, `(1 << 4) | 3`, otras `const` de cualquier módulo; se pliegan al compilar y la
  división por cero es error con posición (M345, rayauth R16).
- **`for (a, b) in xs`** también sobre un arreglo de tuplas (M345, rayauth R11).
- **`bytes_of([])` y `join([], sep)`** infieren el `[]` del parámetro (M345, rayauth R12).
- **Un build nativo de `--release` (y `ray bundle`) ya no lleva stubs.** Una función fuera del
  subconjunto nativo era un aviso y un `panic` en runtime; ahora en release es un error que la
  nombra, y `--allow-stubs` recupera el comportamiento anterior. En desarrollo sigue siendo un
  aviso, y `--no-stubs` lo convierte en error (M346, rayauth R20).
- **Docs**: `web.listen`/`Sessions` enseñan el patrón de closure inline y la restricción nativa de
  las closures guardadas en `let`; `db/sqlite` explica el uso desde varias fibras y el `NULL` → `""`;
  `llms.txt` documenta `as` entre `int` y `float` (M346, rayauth R5/R6/R27).
- **`std/crypto` con clave pública**: ECDSA P-256 completo (`p256_generate`, `p256_public_key`,
  `p256_sign`, `p256_verify`, `p256_verify_asn1`) y RSA firma/verificación PKCS#1 v1.5 y PSS
  (`rsa_pkcs1_sign`/`rsa_pss_sign`, `rsa_pkcs1_verify`/`rsa_pss_verify`, `rsa_public_key_of`,
  `rsa_public_key(n, e)`, `rsa_public_components`) sobre claves PKCS#8; **`std/pem`** nuevo. HMAC
  con otro hash: `hmac_sha1` (TOTP), `hmac_sha384`, `hmac_sha512`, `hmac(alg, key, msg)`
  (M347, rayauth R1/R2/R3).
- **`std/qr`** nuevo: `encode`, `to_text`, `to_svg`, `to_png` (feature `qr` del runtime;
  `--without qr` la excluye) (M347, rayauth R23).
- **`[T]` es `ToJson`** cuando `T` lo es; cualquier `impl Trait for [T]` compila ya en nativo
  (M347, rayauth R18).
- **Paquetes** (`net` 0.6.0, `web` 0.5.0, `db` 0.3.0): `jwt_sign_kid`/`jwt_eddsa_sign_kid`,
  `jwt_header`/`jwt_kid`, `jwt_check_claims(payload, iss, aud)`; `cookie.with_domain`;
  `http.Response.raw_headers` + `header_all`/`set_cookies` (cabeceras repetidas);
  `webserver.serve_options` y `framework.listen_with(…, options().with_limits().with_drain().with_tls())`;
  `sqlite.query_opt` distingue `NULL` (M347, rayauth R4/R6/R14/R22/R24).

## 1.27.30 — 2026-10-03

- **`ray dev --device` explica cómo emparejar el teléfono.** La terminal arranca con el logo de
  raylang, el nombre de la app y tres pasos (instalar la app de desarrollo una vez, emparejar con
  el QR una vez por proyecto, guardar), con el QR y el enlace de respaldo dentro del paso 2 y
  «Already paired» cuando el proyecto ya tiene `.ray-dev`; la conexión de un dispositivo sale en
  verde y los avisos en ámbar (`NO_COLOR` lo apaga; en una tubería, la salida plana de siempre). La
  pantalla de emparejamiento de la app de desarrollo lleva la misma estructura con la paleta de
  raylang: el mensaje principal es usar la cámara, y el campo para pegar el enlace queda plegado
  hasta que hace falta. El capítulo móvil del handbook cuenta el flujo completo (§10).

## 1.27.29 — 2026-10-03

- **Paquete `mcp` 0.1.0: un cliente del Model Context Protocol.** `import mcp/mcp;` conecta con un
  servidor MCP por stdio (`connect_stdio("ray", ["mcp"])`) o por Streamable HTTP
  (`connect_http(url)`), descubre sus herramientas y recursos (`tools`, `resources`) y los usa
  (`call`, `call_json`, `read_resource`, `instructions`). Una sesión por servidor en su propia
  fibra: la `Session` se copia entre fibras, un servidor caído se relanza en la siguiente
  petición y una sesión HTTP caducada se reabre sola. `mcp/protocol` lleva las piezas puras del
  protocolo.
- **Paquete `mcp`: el servidor.** `import mcp/serve;` deja que una app ofrezca sus propias
  herramientas y recursos a un asistente: `serve.provider`, `serve.tool` (una función que recibe
  `Json` y devuelve `Result<string, string>`), `serve.resource`, y `serve.stdio` o `serve.http`
  para servirlo. Una herramienta que aborta es una llamada fallida, no un servidor caído; por
  HTTP se rechaza un `Origin` ajeno y `token` exige `Authorization: Bearer`. Comprobado con el
  inspector oficial de MCP y contra su servidor de referencia.
- **Paquete `llm` 0.1.0: hablar con modelos de lenguaje.** `import llm/llm;` da una conversación
  con herramientas y con respuesta por partes sobre dos dialectos: Anthropic y el de OpenAI, que
  hablan también OpenRouter, Groq, Mistral, Gemini y los servidores locales (`llm.for_anthropic`,
  `llm.for_openai`, `llm.for_endpoint`, `llm.for_preset`). `llm.send` hace una ida y vuelta y
  `llm.send_stream` entrega el texto según llega. Reintenta los fallos pasajeros respetando
  `Retry-After`, corrige solo los parámetros que el proveedor rechaza, reenvía intactos los
  bloques de razonamiento de Anthropic y usa su caché de prompt.
- **Paquete `agent` 0.1.0: el bucle de un agente.** `import agent/agent;` une un modelo (`llm`),
  herramientas propias y las de servidores MCP (`mcp`): `agent.new`, `agent.tool`,
  `agent.connect` y `agent.run`. Cada herramienta declara su riesgo (`READ`, `WRITE`, `EXEC`) y
  el agente un nivel de autonomía (`ASK`, `EDITS`, `AUTO`); lo que el nivel no deja pasar se
  pregunta con `agent.on_approve`, y sin nadie a quien preguntar no corre. Un turno tiene un
  presupuesto de pasos, se puede cancelar, y cuenta lo que pasa por `agent.on_event`.
- **Handbook: el capítulo «LLM y MCP», reescrito sobre los paquetes.** El ejemplo `agent-cli` ya
  no implementa los protocolos a mano: usa `llm`, `mcp` y `agent`, elige proveedor por el entorno
  (Claude, OpenAI, un modelo local), tiene herramientas propias con su riesgo y pregunta antes de
  escribir. El capítulo gana una tercera parte, **tu propio servidor MCP**, con el ejemplo nuevo
  `notes-mcp`: unas notas ofrecidas como herramientas a Claude Code o a cualquier agente.
- **Paquetes `mcp`, `llm` y `agent` 0.2.0: registrar una herramienta ya no devuelve `Result`.**
  `serve.tool`, `serve.read_only_tool`, `serve.resource`, `llm.tool` y `agent.tool` fallaban por
  errores de programación (un nombre repetido, un esquema que no es JSON) y devolvían un `Result`
  que el código acababa descartando con `let _ =`. Ahora abortan el programa al arrancar con un
  mensaje que dice qué herramienta, y las llamadas quedan limpias. Cambio de firma: 0.2.0.
  Los ejemplos del handbook (`agent-cli`, `notes-mcp`) usan ya la 0.2.0 y el capítulo «LLM y MCP»
  queda sin un solo `let _ =`.
- **`ray toolchain add-target ios|android|<triple>` y `ray toolchain install --targets …`.** Instalan
  la biblioteca estándar de Rust de los targets que `ray bundle --ios`/`--android` compilan, también
  en la toolchain privada de `ray toolchain install`, que no está en el PATH y a la que un `rustup
  target add` a mano no llegaba. `ray toolchain status` lista los targets extra; las pistas de
  `bundle` y el capítulo móvil del handbook apuntan a la orden nueva.
- **Binario nativo: tres divergencias con la VM cerradas (IDEAS §101 #14–#16).** `==`/`!=` sobre
  `Json` (y cualquier enum o struct con un `Map` dentro) compila en nativo, y la VM compara esos
  mapas de forma estructural, como ya hacían el intérprete y el nativo. Un índice fuera de rango da
  en nativo el mismo texto que la VM (`index 3 out of range (length 0)`, también con índice
  negativo). Una colección vacía anotada (`var m: Map<string, int> = Map.new()`) capturada por una
  closure antes de usarse ya compila en nativo.
- **`ray mcp` declara `ray_fmt` y `ray_doc` como de solo lectura** (`readOnlyHint`), para que un
  cliente pueda ejecutarlas sin pedir permiso.
- **Sitio: menús como paneles deslizantes en pantallas estrechas.** El índice del handbook pasa a un
  botón flotante arriba a la izquierda que abre un panel desde ese lado, y el menú principal abre
  el suyo desde la derecha. Comparten velo, botón de cierre y gestos (tocar fuera, deslizar,
  Escape). El capítulo actual del handbook se resalta solo con el color del texto, como el enlace
  activo del menú. Un texto largo sin espacios ya no ensancha la página en el teléfono.

## 1.27.28 — 2026-10-01

- **Handbook: tres capítulos más y el MANUAL podado.** **Ventanas a fondo** (todo `std/ui` sobre un
  editor de texto de ejemplo, `pad-desktop`: el puente con la página, `ray://app`, menús, diálogos,
  tipos de ventana, cambios sin guardar y diferencias entre sistemas), **Herramienta de terminal**
  (`notes-cli`: opciones, entrada por tubería, salida para personas y `--json`, códigos de salida) y
  **Rendimiento** (`perf-lab`: medir, `ray profile`, algoritmo, nativo y fibras, con cifras). El
  MANUAL deja de duplicar lo que cubre el handbook (bundle, hot reload, ventanas, Vite y
  auto-actualización pasan a una tabla de enlaces) y ya no lleva M-números ni referencias internas.
- **Handbook: revisión de contenido de todos los capítulos.** Cada capítulo gana material de
  consulta al nivel de «Ventanas a fondo» y «Herramienta de terminal»: tablas de rutas, estados y
  variables de entorno, sesiones reales con `curl`, la forma de los mensajes de la API y de MCP, un
  `update.json` real, diferencias entre escritorio, iOS y Android, opciones de `ray bundle`,
  problemas frecuentes, y una lista de comprobación antes de publicar. «Empezar» corrige que
  `match` sí casa literales y añade la tabla «si vienes de otro lenguaje».
- **REFERENCE, `llms.txt` y README sin M-números** ni referencias internas (hallazgos, secciones de
  IDEAS), en español e inglés.
- **`ray help`, el `.gitignore` de `ray new` y el README del proyecto Android generado** ya no
  muestran M-números. Tampoco los comentarios de los shells iOS y Android generados, las entradas
  que `ray registry publish` escribe en el índice, ni las guías, diseños e investigaciones de
  `docs/` (quedan solo las especificaciones de hito y los planes, que se indexan por M-número).

## 1.27.27 — 2026-10-01

- **Handbook: siete capítulos con su app de ejemplo** (`handbook/`, `examples/apps/`), en español e
  inglés y con cada bloque de código comprobado por el CI contra su proyecto: **App móvil** (React +
  TypeScript, `std/kv`, iOS y Android, recarga en caliente en el teléfono), **App multiplataforma**
  (la misma app en macOS, Linux y Windows, con SQLite, menús y diálogos nativos, y actualizaciones
  firmadas), **Sitio con plantillas** (plantillas compiladas, formularios, Markdown, datos en
  archivos), **API web** (Postgres con pool, token Bearer, apagado ordenado), **Sitio con frontend
  React** (SPA embebida en el binario, notas en Redis), **LLM y MCP** (un agente en raylang que habla
  con Claude y usa `ray mcp`) y **Distribuir** (firma, tiendas móviles y auto-actualización). Los
  ejemplos usan los paquetes del registro con `ray add`. El código del handbook se colorea en el sitio con los colores
  de la landing, y los bloques de raylang se etiquetan `rust` en toda la documentación.
- **El handbook en raylang.dev/handbook** (fase 1 del plan, `docs/plan-handbook.md`): guías para
  construir apps reales, en español e inglés, generadas por `site/site.ray` desde `handbook/*.md`
  con barra lateral de capítulos y la navegación del sitio. Primer capítulo: **Empezar** (instalar,
  editor, proyecto, el lenguaje en quince minutos, concurrencia, asistentes LLM con `ray mcp`,
  herramientas), que sustituye a `docs/getting-started` (queda como puntero). Cada bloque de código
  compila: `tests/handbook.rs` pasa `ray check` sobre cada bloque ```rust, comprueba enlaces,
  índice y traducciones, y prohíbe M-números; el workflow `handbook.yml` lo corre en las PRs que
  solo tocan Markdown o el sitio, que `ci.yml` ignora.
- **Documentación coherente (fase 0 del handbook)**: un solo posicionamiento en README, PRODUCTION
  (ejes nuevos «Apps» y «Agentes», estado medido de oct 2026) y la web; cifras de rendimiento
  unificadas con `benchmarks/poly` (2,6–4× / 14–28× la VM; Go en 5, `rustc -O` en 4); la landing
  enlaza las secciones concretas del manual para escritorio/móvil. REFERENCE documenta `tz` y
  `cron`, el código de salida 74, los flags `--devtools`/`--lib`/`--embed`/`--no-stubs` y las
  variables de entorno que faltaban; se retira el «sin firma/notarización en v1» (contradicho por
  M249). El MANUAL enseña `std/keychain` en lugar de `security`, con el catálogo de `std/` al día.
  `docs/mcp.md` documenta el argumento `path`. `examples/README.md` usa `ray run` y marca las
  librerías de `examples/web` como históricas. Nuevo `editors/README.md` con Neovim y Helix. Plan
  del handbook en `docs/plan-handbook.md`; evaluación de paquetes `llm`/`mcp` en IDEAS §100.
- **Android: la app ya no queda bajo la barra de estado ni el teclado tapa los campos** (M334).
  El shell de `ray bundle --android` apunta a la API 35, donde Android dibuja de borde a borde, y
  no reservaba las barras del sistema. Ahora el WebView va dentro de un contenedor que recibe como
  relleno las barras, el recorte de la cámara y el teclado (Android 11+; en versiones anteriores
  el sistema ya reservaba esas zonas). Regenera el bundle para obtenerlo. Encontrado al escribir el
  capítulo móvil del handbook.
- **`ray dev --device`: el teléfono ya ve los recursos embebidos y el frontend** (M335). El
  lado dispositivo del enlace de desarrollo no configuraba `std/embed` como `ray run`: en una app
  con `[frontend]` la página salía «not found» en el teléfono, y `embed.read` daba «no embedded
  assets configured». Ahora el dispositivo fija los `[native] embed` y el `[frontend] dist` del
  snapshot, y la identidad de la app, al arrancar el programa. Hay que regenerar el shell de
  desarrollo (`ray bundle --ios --dev` / `--android --dev`). Encontrado al escribir el capítulo
  móvil del handbook.

## 1.27.26 — 2026-10-01

- **Audio sin clics en iPhone** (M332, rayplay): `std/audio` crepitaba en iOS con la latencia
  por defecto y hacía clic al parar, al cambiar de pista y al bloquear la pantalla. La salida
  CoreAudio aplica ahora una rampa de ~3 ms a la salida y a la entrada de cada hueco (sin mover
  un octeto de la línea de tiempo), el hilo alimentador corre con QoS interactiva en Apple, y en
  iOS la AudioQueue tiene un suelo de 25 ms por búfer y 100 ms de anillo independiente de la
  latencia pedida. macOS no cambia de latencia.

## 1.27.25 — 2026-09-30

- **Hot reload del programa en el teléfono, primeras fases** (M330, `RAYLANG-FINDINGS.md`
  #50/#106; `docs/diseno-hot-reload-movil.md`). `ray dev --device` no corre el programa en el
  Mac: vigila el proyecto, comprueba que compila y envía el snapshot del fuente a los
  dispositivos enlazados, que paran el programa en curso y arrancan el nuevo en su VM sin
  reinstalar — fiel al dispositivo (archivos, llavero, red, audio y permisos del teléfono). Los
  `print`/`eprint` del teléfono llegan a la terminal del Mac; a cada dispositivo viaja solo el
  delta; las dependencias `path = …` fuera de la raíz viajan también.
  `ray dev-client <url> <dir>` es el lado dispositivo en escritorio. **`ray bundle --ios --dev`**
  genera el shell de desarrollo para el iPhone (`<app>-dev`, bundle id `<id>.dev`): la misma
  app enlazando la librería de desarrollo (toolchain + VM) en vez del programa; se instala una
  vez, se empareja escaneando con la cámara el QR que imprime `ray dev --device` (el enlace
  lleva como esquema el id del shell, que lo registra: con varias apps en desarrollo cada QR
  abre la suya) o tecleando la URL en su página inicial (recordada; puerto y token persisten
  por proyecto en `.ray-dev`), y recarga el programa con cada guardado. `ray
  bundle --android --dev` es lo mismo para Android (el `.so` de desarrollo define los símbolos
  JNI del shell). La librería de desarrollo se compila desde el árbol de fuentes de la
  toolchain o se descarga prebuilt de la release (`ray-dev-lib-<target>.tar.gz`, cuatro
  targets móviles; `ray dev-lib` la construye suelta). Por dentro, la VM gana una
  parada cooperativa desde fuera del programa y un reset del runtime para correr otro programa
  en el mismo proceso (D1).

## 1.27.24 — 2026-09-30

- **`main` corre como fibra en el binario nativo** (M329, `RAYLANG-FINDINGS.md` #107): el
  programa era el único hilo del SO del modelo M:N — cada `recv`/`join`/`select` de `main` lo
  dormía en una condvar y cada respuesta de un actor costaba una syscall de despertar (~3,2 µs
  la ida y vuelta, 1,8 en la VM, y `RAYLANG_THREADS=1` no cambiaba nada). Ahora `main` es una
  fibra con 8 MiB de pila reservada (virtual): 1,1–1,4 µs entre workers y 0,27–0,34 µs con
  `RAYLANG_THREADS=1` en macOS; en Linux (VM, 4 cores) de 39 µs a 3,1–3,5 µs, y 1,0 µs con
  `RAYLANG_THREADS=1`. Los modos `--lib` (shells) y con `std/ui` conservan el hilo por contrato.

## 1.27.23 — 2026-09-30

- **`kind = "full_content"`: la página bajo la barra de título** (M328, pedido con la captura
  de Chrome): en macOS la barra se vuelve transparente y sin título, los semáforos flotan sobre
  la página y esta ocupa toda la altura (`NSWindowStyleMaskFullSizeContentView`). La página
  reserva la franja con **`window.ray.titlebar_height`** (px; 0 si no hay barra encima) y marca
  su asa con **`data-ray-drag`**: arrastra la ventana (hijos interactivos o `data-ray-no-drag`
  siguen clicables) y el doble clic hace zoom, como la barra del sistema — macOS
  (`performWindowDragWithEvent:`) y Windows (`WM_NCLBUTTONDOWN`), también para `borderless`.
  Linux y Windows tratan `full_content` como `document` por ahora.

## 1.27.22 — 2026-09-29

- **`WindowOptions.background` y `ui.set_background(h, color)`** (M327, ray-sublime): el color
  que la ventana muestra HASTA que la página pinta — adiós al flash blanco o gris de 180–250 ms
  mientras WebKit parsea una app grande. macOS: `underPageBackgroundColor` del webview y el fondo
  de la ventana (con `drawsBackground = NO`); Linux: `webkit_web_view_set_background_color`;
  Windows: `DefaultBackgroundColor` de WebView2 y el borrado de fondo del HWND. Sin `background`,
  `titlebar_color` hace de fondo (es el mismo color que la app quiere en los dos sitios), así que
  las apps que ya tiñen la barra lo ganan sin cambios. Un color que no sea `#rrggbb` es `Err`.
- **`mount_bytes` documentado frente a un directorio montado**: el archivo en memoria manda sobre
  el directorio en la misma ruta (así estaba; ahora lo dice `ray doc ui.mount_bytes` y lo guarda
  un test).

## 1.27.21 — 2026-09-29

- **Cuarto barrido de `RAYLANG-FINDINGS.md`** (M326, hallazgos #100–#105, que reabrían #7, #11,
  #17, #21, #35 y #13):
  - **Constantes de módulo** (#100, app 1942): `pub const X: [int] = [B, 3]` en un módulo no raíz
    compila; el loader cualifica las referencias dentro del valor de una `const` como hace en los
    cuerpos de función (antes solo funcionaba en `main.ray`).
  - **`ray doc <archivo>`** (#101, raypass) lista las `pub const` en una sección «Constantes» con
    su valor literal, como ya hacían `ray doc <símbolo>` y el MCP.
  - **`web.listen`** (#102, raydevbox): la documentación y el README decían «el builder corre por
    conexión»; corre **por petición** (`net/webserver.serve_with` crea el handler en la tarea de
    cada petición, keep-alive incluido). Doc corregida y `net/pool` como respuesta canónica;
    `web` 0.4.6.
  - **`audio.open_latency`** (#103, 1942 y rallyx) encola de verdad ~la latencia pedida: el
    presupuesto se reparte entre el socket del programa (½), el anillo del backend (¼) y los
    buffers del dispositivo (¼). Antes cada etapa recibía la latencia entera y `open_latency(…,
    200)` encolaba ~600 ms; ahora ~250 ms a 22 050 Hz mono y ~170–210 ms a 44 100 Hz estéreo
    (VM y nativo). A tasas bajas mandan los suelos por etapa (~2 KiB).
  - **`fs.sync_data`** (#104, raykv y rayq) es barato en macOS por fin: la std de Rust implementa
    `sync_data` con `F_FULLFSYNC` en Apple, igual que `sync`, así que M307 no abarataba nada
    (208 vs 210 ops/s); ahora llama a `fsync(2)` a secas: ~11 000–14 000 ops/s (VM y nativo).
  - **`assert_eq_msg(a, b, msg)`** (#105, msg): `assert_eq failed: <msg>: <a> != <b>`.

## 1.27.20 — 2026-09-29

- **Regresión de 1.27.19 en `ray bundle --android`** (M325, `RAYLANG-FINDINGS.md` #99): un
  proyecto sin `[android] background_audio` no compilaba («cannot find symbol: variable
  RayPlaybackService»): `MainActivity` referenciaba la clase pero solo se generaba con el flag.
  Ahora se genera siempre (el flag solo la activa). Y el permiso `POST_NOTIFICATIONS` ya no se
  pide al arrancar: su diálogo pausaba la actividad y el programa recibía un `lifecycle`
  `background` fantasma; sin el permiso el servicio corre igual, solo sin notificación visible.

## 1.27.19 — 2026-09-28

- **Móvil, cuarta pasada** (M324, README de ray808 #10, #13–#18):
  - **`std/audio` suena en iOS**: el backend AudioQueue de macOS sirve también para
    `aarch64-apple-ios*` (`audio.open(44100, 1)` → `Ok` en el simulador); `ray bundle --ios`
    ya no excluye `audio` y el shell enlaza `AudioToolbox`.
  - **Audio en segundo plano**: `[ios] background_audio = true` activa la `AVAudioSession`
    `playback` al arrancar y declara `UIBackgroundModes = ["audio"]` (el programa sigue
    corriendo y sonando al pasar a segundo plano y con el interruptor de silencio);
    `[android] background_audio = true` arranca un *foreground service* de reproducción mientras
    la app está en segundo plano (notificación «Playing in the background», para en `onResume`).
  - **`[app.plist]` admite arrays de cadenas** (`UIBackgroundModes = ["audio", "fetch"]`), en
    macOS e iOS.
  - **`ray bundle --ios` cablea el icono** (#15): `Assets.xcassets` entra en la fase Resources del
    pbxproj y el xcconfig fija `ASSETCATALOG_COMPILER_APPICON_NAME`; antes el catálogo se escribía
    pero Xcode no lo compilaba y el iPhone mostraba el icono genérico.
  - **Librería preservada comprobada** (#14): con `--ios-target sim|device`, el `.a` del otro
    lado que se conserva se examina con `nm` y, si le falta un símbolo que el shell nuevo llama
    (`ray_ui_shell_capabilities`…), el bundle avisa con el comando exacto para recompilarla.
  - **`ray fmt`** (#10, segunda pasada): un comentario en línea propia dentro de una lista que
    cabría en una línea ya no cae tras el `;` — la lista se reparte y el comentario va encima
    de su elemento; el comentario tras la apertura (`[  // c`) se queda con ella.
  - **Lock huérfano** (#13, segunda pasada): `ray check`/`run`/`build`/`test` y
    `ray remove <lo-que-listaba-el-lock>` también retiran un `ray.lock` (y la caché que dejó) que
    sobrevivió a borrar `[dependencies]` a mano (antes solo `fetch`/`update`); un `.ray-deps/` sin
    lock no se toca.
  - **`ray <subcomando> --help`** (#17) imprime el uso en TODOS los subcomandos; antes `ray dev
    --help` arrancaba el modo dev, `ray new --help` creaba un proyecto llamado `--help` y
    `ray upgrade --help` descargaba `v--help`.
  - **`llms.txt`** (#16): `args()` no incluye el programa; el ejemplo de `slice` ya no invita a
    saltarse el primer argumento.

## 1.27.18 — 2026-09-28

- **Móvil, tercera pasada** (M323, `RAYLANG-FINDINGS.md` #38, #97, #98):
  - `ui.reply(0, …)` y `ui.eval_js(0, …)` funcionan por fin en el **binario nativo** de los
    shells iOS/Android: el arreglo M309 vivía en el runtime, pero el envoltorio emitido por el
    transpilador (y el builtin de la VM) rechazaban la ventana `0` contra el registro del
    programa antes de llegar a él («ui: not an open window»). Ya no hace falta responder a
    «la única ventana» como rodeo.
  - El shell declara sus capacidades (`ray_ui_shell_capabilities`; `RayBridge.capabilities` en
    Android): `ui.open("ray://app/…")` sobre un shell generado con raylang < 1.27.17 falla con
    un mensaje que dice regenerarlo, en vez de cargar una URL muerta en silencio.
  - Docs alineadas con `llms.txt`: `ray doc ui.mount_dir`/`mount_embed`/`UiEvent` (los shells
    móviles, el alias de Android, el evento `lifecycle`, `window == 0`), REFERENCE y
    `ray bundle --help` (`[app.plist]` también en iOS).
  - `ray_fmt` (MCP) acepta `path` a un `.ray` como el resto de herramientas (devuelve el
    canónico, no toca el archivo); un directorio se rechaza con el remedio.
  - `ray fmt`: un comentario `// …` escrito antes del último elemento de un arreglo
    (`[0, 10, // c` + `25]`) vuelve a ese elemento al repartir la lista, en vez de pegarse al
    primero de la línea o de caer tras el `];` (también en una `const`); idempotente.
  - **`ui.mount_embed_at(prefix, embed_prefix)`** (README de ray808 #11): monta el CONTENIDO de
    un directorio embebido en `prefix`, recortando la clave — `mount_embed_at("", "frontend/dist")`
    deja `index.html` en `ray://app/index.html`, que es lo que espera `app://index.html`.
    `mount_embed` conserva la clave entera (`assets/app.css` → `ray://app/assets/app.css`), como
    siempre; la plantilla de `ray new --frontend` abría `app://index.html` con un `mount_embed`
    que dejaba la página en `ray://app/frontend/dist/index.html` (404 en toda build sin `ray
    dev`): ahora usa `mount_embed_at`.
  - Shell Android: el shim `window.ray` se instala como script de inicio de documento
    (`WebViewCompat.addDocumentStartJavaScript`, androidx.webkit), antes de cualquier `<script>`
    de la página — una página servida por `ray://app` ejecutaba el suyo antes de `onPageStarted`
    y veía `window.ray` indefinido (README de ray808 #12). Sin soporte en el WebView, fallback a
    `onPageStarted` como antes. Regenera el bundle.
  - Quitar la última dependencia (`ray remove`, o borrar `[dependencies]` y `ray fetch`/`ray
    update`/cualquier resolución) retira el `ray.lock` y el `.ray-deps/` huérfanos (README de
    ray808 #13).

## 1.27.17 — 2026-09-28

- **`ray://app` en los shells iOS y Android** (M322, `RAYLANG-FINDINGS.md` #39). `ui.open` con
  una URL `ray://app/…` y `ui.mount_embed`/`mount_dir`/`mount_bytes` funcionan ahora también en
  el móvil, sin servidor local ni puerto: el shell iOS registra un `WKURLSchemeHandler` y el de
  Android intercepta la petición en `shouldInterceptRequest`, ambos sobre la nueva ABI C del
  runtime (`ray_ui_scheme_open/status/headers/read/close`: el mismo resolver que los shells de
  escritorio — montajes, `Range`, ETag, MIME, cuerpo por trozos). En Android la página se carga
  por el alias `https://app.ray.invalid/…` (Chromium no admite `fetch()` hacia un esquema
  propio); las rutas relativas y un enlace absoluto `ray://app/…` funcionan igual. Regenera el
  bundle (`ray bundle --ios/--android`; firma, keystore e icono se preservan). El driver C de
  `native_lib_cli` ejercita la ABI; `bundle_ios_cli`/`android_lib_cli` (`--ignored`) compilan el
  shell ObjC y el cdylib con sus símbolos JNI.
- **Servidor gRPC en `net`** (M321, `RAYLANG-FINDINGS.md` #63; `net` 0.5.0). Subido desde
  `libs/grpc` de raymart (interop verificada con `grpcurl` y clientes Go/Java):
  - `net/grpc_server`: servidor gRPC unario sobre h2c (`bind`, `serve`/`serve_until`,
    `serve_router[_until]` con `Router`, `serve_conn`), control de flujo, `grpc-timeout` →
    deadline, metadata, `grpc-message` percent-encoded, tope de 4 MiB, UNIMPLEMENTED /
    RESOURCE_EXHAUSTED / DEADLINE_EXCEEDED.
  - `net/grpc_conn`: cliente sobre conexión persistente, h2c (`connect`) o TLS con ALPN `h2`
    (`connect_tls`); `call`, `call_once`, `into_result`, `outcome`; un plazo vencido cancela el
    stream y la conexión sigue usable.
  - `net/grpc_status` (códigos, `Status`, percent-encoding) y `net/grpc_h2` (el núcleo de
    conexión HTTP/2 compartido). `net/grpc_client.grpc_call` sigue igual.
- **Pools, segunda pasada** (M320, `RAYLANG-FINDINGS.md` #95/#96; `net` 0.4.1, `db` 0.2.1).
  - `db/postgres`: un FATAL de clase 57P (reinicio, `pg_terminate_backend`) se devuelve como
    «the server closed the connection (FATAL 57P01: …)»: el pool descarta la conexión y reintenta
    en vez de fallar una vez por conexión caliente (#95).
  - `net/pool.run_tx(p, dial, drop, begin, op)`: repite `begin` (y `op`) sobre una conexión fresca
    si `begin` falló por el cable sobre una reutilizada; `pool_tx` de postgres y mysql lo usa (el
    `BEGIN` se reintenta, el cuerpo nunca); `pool_with_retry(p, f)` en los tres drivers para
    bloques idempotentes; `pool_with` documenta que un fallo de cable dentro descarta la conexión (#96).

## 1.27.16 — 2026-09-27

- **Nativo: despertar fibras entre hilos** (M319, `RAYLANG-FINDINGS.md` #75). Los workers del
  scheduler M:N hacen spin-then-park cediendo el hilo (10 µs, `RAYLANG_SPIN_US`) antes de dormir:
  el patrón pedir/responder entre fibras de workers distintos pasa de ~6 µs a ~1,1 µs por ida y
  vuelta (5,2×); y la cancelación de una tarea despierta a la cancelada de inmediato en vez de
  que cada espera se despierte cada 10 ms por si acaso (una espera ya no cuesta nada al reactor).
  `benchmarks/actor_ask.ray` mide el patrón.
- **Pools de conexiones entre fibras** (M318, `RAYLANG-FINDINGS.md` #68/#69; `net` 0.4.0, `db` 0.2.0).
  - **`net/pool`**: el pool genérico (canal de huecos `Slot<T>`, Ready-first, aparca al agotarse,
    `run` con descarte ante fallo de cable y reintento único sobre una conexión fresca cuando la
    reutilizada falla) — lo que `rpc.pool` hacía para su cliente, para cualquier conexión.
  - **`db/postgres`, `db/mysql`, `db/mongo`**: `pool`/`pool_tls`, `pool_query`/`pool_find`
    (reintento único), `pool_exec`/`pool_insert`/`pool_run_command` (sin reintento), `pool_with`
    (una conexión para todo el closure), `pool_tx` (BEGIN/COMMIT/ROLLBACK), `pool_close`. El pool
    genera el `nonce` SCRAM de cada conexión.
  - **`net/redis`**: `pool`, `pool_command`/`pool_command_with(p, args, retry)`, `pool_close`.
  - **`net/http`**: `pool(size)` keep-alive por host — `pool_fetch`/`pool_request`/
    `pool_request_bytes`/`pool_close`; cada `Conn` recuerda su servidor.
- **`net` 0.3.9** (M317, `RAYLANG-FINDINGS.md` #94): `webserver.token_cookie(token)` es pública —
  la doc de `local_token_via` remitía a ella y ray-remote la escribía a mano.

## 1.27.15 — 2026-09-26

- **El cuarto barrido de `ray-apps`: la revisión de 1.27.13/1.27.14** (M316,
  `RAYLANG-FINDINGS.md` #76–#93).
  - **Nativo** (#92 —regresión de 1.27.14—, #93, #76, #78, #77, #79): un `let` sin anotar con el
    resultado de una función genérica que recibe un closure vuelve a compilar (la unificación
    normaliza `Result<T, E>` y el turbofish no emite genéricos del callee); un campo de ese valor
    concatenado ya no muere con «unknown return type of '__concat'»; un canal guardado en una tupla
    se usa y se cierra (`send(s.1, v)`); `if (c) { [] } else { [3, 4] }` toma el tipo de la otra
    rama; un valor-función calculado (`run(mk(2))`) hacia un parámetro que cruza a `spawn` se
    rechaza en raylang con el rodeo, no con tres E0277 de rustc; y `print` de un valor con tuplas
    muestra `(1, a)` también en la VM y el intérprete (antes `[[1, a]]`; el nativo ya lo hacía).
  - **Checker** (#86, #89): `f() == Option.None` (también `!=` y `Result.Err(...)`) toma `T` del
    otro operando; `"a".to_json()` sin importar dice «the trait 'ToJson' in std/json declares it;
    add `import std/json;`» (índice de los traits de la stdlib con impl sobre primitivos, con
    espejo selfhost).
  - **`ray fmt`** (#82, #88): al repartir una concatenación larga, una interpolación es un operando
    (ya no se reescribe como `+ to_string(mark)`); `json.obj()` (módulo importado) se queda con su
    receptor al repartir una cadena; un comentario tras un elemento interior de un arreglo reparte
    la lista en vez de saltar detrás del `;`.
  - **`ray doc`** (#83, #84): `string.last_index_of`, `bytes.index_of_from`, `Result.map`,
    `Option.and_then` (forma `Tipo.metodo`; el nombre a secas lista todas las variantes); desde un
    proyecto resuelve sus módulos y sus dependencias de `.ray-deps`; `ray doc --help` es ayuda.
  - **JSON, un solo formato** (#87): `json.obj()…render()`, `render_arr` y `@derive(ToJson)`
    escriben la forma compacta de `json.stringify` (`{"k":1,"a":[1,2]}`). Cambia los bytes para
    quien comparaba texto crudo.
  - **`net` 0.3.8** (#81, #85): el servidor atiende dos peticiones HTTP/1.1 pipelineadas en una
    escritura (`read_request_carry(conn, limits, carry) -> (Request, bytes)` para bucles propios);
    `local_token_via(req, token) -> (bool, bool)` dice si el token vino en `?ray_token=`.
  - **Móvil y docs** (#80, #90, #91): `ray bundle --ios` conserva `xcshareddata/` y `xcuserdata/`
    del `.xcodeproj`; el README de iOS lleva el nombre de la app (y va en inglés); `ui.app_url`
    documenta `RAY_DEV_FRONTEND_URL`/`--devtools` y `ui.reply` la ventana `0` de los shells;
    llms.txt ya no niega los alias de tipo.

## 1.27.14 — 2026-09-26

- **El tercer barrido de `ray-apps`: raymart bajo carga y raygate** (M313–M315,
  `RAYLANG-FINDINGS.md` #67–#75; lo pendiente, en IDEAS §99).
  - **Nativo — genéricos sobre canales de enums** (#71): `fn fill<T>(n: int) -> Channel<Slot<T>>`,
    `struct Pool<T> { slots: Channel<Slot<T>> }` y valores genéricos que cruzan un `spawn`
    compilan (antes E0425/E0283/E0392 en el Rust generado; la VM salía 0): la conversión Send de
    un tipo que menciona `T` va por un trait que rustc monomorfiza, el `T` que solo aparece en
    el retorno se emite en turbofish desde el tipo esperado, y un struct cuyo `T` solo vive en un
    canal lleva un `PhantomData`.
  - **`db` 0.1.2** (#72): `db/mysql` guarda el búfer de lectura como `bytes` y lo compacta — una
    conexión reutilizada (un pool) crecía sin límite (1,09 GB tras 3000 SELECT de 20 KB; ahora 22 MB).
  - **`rpc` 0.1.3** (#73, #74): el pool prefiere una conexión ya marcada a marcar otra (antes las
    primeras `size` llamadas abrían `size` conexiones), y una conexión reutilizada que falla por
    el cable (servidor reiniciado) se reemplaza y la llamada se repite una vez;
    `pool_call_with(p, m, params, opts)` con `PoolCallOpts { deadline_ms, traceparent, retry }`
    (`retry: false` para métodos no idempotentes).
  - **Lenguaje** (#70): un builtin se pasa como valor donde se espera un tipo función
    (`xs.map(to_string)`, `let f: fn(int) -> string = to_string`); `xs.slice(from, to)` en el
    prelude; docs del comparador `bool` de `sort_by`.

## 1.27.13 — 2026-09-26

- **El segundo barrido de `ray-apps`: móvil, distribuido y bases de datos** (M309,
  `RAYLANG-FINDINGS.md` #38–#66; lo pendiente, en IDEAS §98).
  - **`db` 0.1.1**: `db/mongo` se autentica contra MongoDB 6+ (`conversationId` como int32 —
    `Bson.Int32` —, y el `saslContinue` vacío hasta `done: true`), acepta servidores sin auth
    (`user = ""`) y devuelve `Err` en `insert`/`update`/`delete` con `writeErrors` (clave
    duplicada; antes `Ok(0)`). `db/mysql` completa el full-path de `caching_sha2_password` en
    claro con el intercambio RSA del protocolo (RSA-OAEP/SHA-1 sobre `std/bigint`): un
    `mysql:8.4` recién creado entra sin `--mysql-native-password`.
  - **Nativo**: capturar en un `spawn` un valor cuyo tipo guarda funciones es error de compilación
    con el rodeo (antes panic en ejecución, solo en nativo); un parámetro función que cruza un
    `spawn` puede guardarse en un mapa o pasarse como valor (E0308 antes).
  - **Móvil**: `ui.reply`/`eval_js` sobre la ventana `0` es la ventana del shell (la Promise de
    `window.ray.request` no resolvía nunca en iOS/Android); el shell Android fija `HOME`/`TMPDIR`
    al directorio de la app y atiende `<input type="file">`; `ray bundle --ios` exporta
    `IPHONEOS_DEPLOYMENT_TARGET` al compilar (los objetos C de `ring` declaraban el SDK
    instalado), escribe `NSLocalNetworkUsageDescription` y `[app.plist]` en el Info.plist,
    rescata el `DEVELOPMENT_TEAM` elegido en Xcode del pbxproj anterior y avisa cuando
    `--ios-target sim|device` deja el otro lado vacío. README generado y MANUAL: tras cambiar el
    programa basta `ray build --native --lib`.
  - **Frontend en el teléfono**: un build con `--devtools` honra `RAY_DEV_FRONTEND_URL` si
    responde (con respaldo a la build embebida); un release la ignora.
  - **Herramientas**: `ray version` dice `+dev.<sha>` en un toolchain de la HEAD y
    `[package] raylang = "X"` exige una versión mínima (y avisa en un toolchain de desarrollo);
    `ray build --native -o dir/app` crea `dir` antes de compilar; un paquete se importa a sí
    mismo por su nombre desde sus tests aunque declare `entry`; `ray add` ya no se cuela entre
    un comentario y la cabecera de la tabla siguiente; «module not found» sugiere `ray add`
    cuando el módulo es de un paquete (las dependencias no son transitivas); `ray fmt` reparte
    los `const` largos y los literales de struct con closures (un campo por línea).
  - **Lenguaje**: `Option`/`Result` implementan `Eq`/`Show` cuando sus parámetros lo hacen
    (`assert_eq(o, Option.Some(1))`).
  - **`net` 0.3.7 / `rpc` 0.1.2**: `serve_graceful` solo se apaga con SIGTERM/SIGINT (`signals()`
    también trae SIGWINCH y un servidor se paraba al redimensionar la terminal);
    `webserver.shutdown_signals()`.
  - **Docs**: los handlers reciben una copia de lo capturado (por conexión en la VM, por llamada en
    nativo) — el estado va a una base de datos o un actor; los primitivos no pueden nombrar
    funciones; `signals()` y SIGWINCH.

- **`ray test --native [--release]`** (M312, `RAYLANG-FINDINGS.md` #66): las mismas pruebas
  sobre el binario nativo — cada suite se compila una vez (un `main` que despacha por el nombre
  de la prueba) y cada prueba corre como proceso; mismo informe y códigos de salida, sin la
  línea `at módulo:línea:col` (el nativo no lleva traza). Honra `[native] without`, los assets
  embebidos y `[app]`; combinable con `--watch` y el filtro.
- **Alias de tipo** (M311, `RAYLANG-FINDINGS.md` #54): `[pub] type Nombre<T, …> = tipo;` —
  `type Id = int`, `type Pair<T> = (T, T)`, `type Handler = fn(Req) -> Result<Json, string>`.
  Un nombre para un tipo, no un tipo nuevo: se expande en el checker y ningún motor lo ve; los
  diagnósticos muestran el tipo expandido. `pub type` se exporta y califica como un tipo
  (`geo.Pt`, `from geo import Pt`). `type` es contextual (sigue valiendo como campo o variable).
  `ray fmt`, `ray doc` (sección «Type aliases») y el hover del LSP (`type Pair<T> = (T, T)`) lo
  conocen.
- **Patrones de tupla y literales, exhaustividad real y `dyn` en campos** (M310,
  `RAYLANG-FINDINGS.md` #44/#52/#53).
  - **`match` sobre tuplas, structs y primitivos**: `match ((method, path)) { ("GET", "/") => …,
    (m, _) => … }`, `match (n) { 0 => …, -1 => …, _ => … }`, y literales `int`/`string`/`char`/
    `bool` dentro de un payload (`Shape.Rect(w, 0)`). VM, intérprete, nativo y `ray fmt`.
  - **Exhaustividad por matriz**: `Ok(Some(v)) / Ok(None) / Err(e)` ya no exige un `_`; el checker
    señala qué falta con «some nested cases are not covered». Un `int`/`string`/`char` sigue
    necesitando `_`; un `bool`, `true` y `false`.
  - **`dyn Trait` como campo de struct** (el trait puede declararse después) y **rutas
    calificadas** `dyn m.Trait` / `impl m.Trait for T`. Un valor `dyn` se muestra `<dyn Trait>`
    en todos los motores (antes la VM enseñaba el struct interno `__dyn_…`).
  - Nativo: un `match` con patrones diferidos (variante anidada de usuario o literal de string) lleva
    su comodín inalcanzable (rustc no ve la cobertura que el checker probó).

## 1.27.12 — 2026-09-26

- **Los ocho bugs del barrido de `ray-apps` a 1.27.11** (M298, `RAYLANG-FINDINGS.md` del 25 sep
  2026; el resto de hallazgos —ergonomía y documentación— queda clasificado en IDEAS §97).
  - **Checker**: el override de una función del prelude en la raíz (`fn get(...)`) volvía a
    filtrarse a los módulos y paquetes por la vía **UFCS** (`headers.get(k)` en `net/trace` →
    «'get' expects 3 argument(s)»); la regla léxica de M270 se aplica ahora también ahí.
  - **Nativo**: un `var x` capturado por una closure en un brazo de `match` y un binding `x` de
    patrón capturado en OTRO brazo compartían nombre y el segundo se emitía como celda
    (`.borrow()` sobre `Rc<str>`, E0599). La celda es léxica: manda la declaración más interna.
  - **`ray build`/`run`**: el clon cacheado del índice (`.ray-deps/.index`) se refresca solo UNA
    vez y se reintenta cuando un requisito no se satisface o el paquete no está («no version of
    'net' satisfies '^0.3.3'» hasta `rm -rf .ray-deps`); `ray add` y `ray search` refrescan
    antes de preguntar (best-effort: sin red, la caché).
  - **`ray fmt`**: un `if` de valor simple como operando de una concatenación o valor de un campo
    de struct se queda en una línea (`if (c) { a } else { b }`) y el reparto lo hace la cadena de
    `+` o la lista de campos; antes las ramas se expandían con `} else {` en medio.
  - **`ray test`**: una suite con error de sintaxis (falla al cargar) cuenta en «N suite(s)
    failed to compile» (decía 0).
  - **`std/time`**: `parse_iso8601[_millis]` acepta las formas básicas que produce el propio
    módulo — `YYYYMMDD` (`date_stamp`), `YYYYMMDDTHHMMSS[Z|±HHMM]` (`to_iso8601_basic`) — y la
    fecha sola `YYYY-MM-DD` (medianoche UTC).
  - **`std/audio`**: la cola entre el programa y el alimentador es un `socketpair` acotado a la
    latencia pedida — a 22050 Hz mono con 30 ms, ~140 ms en cola en vez de 1580 (el pipe del SO
    ponía un suelo de 64 KiB); y `played_ms` ya no falla en una salida abierta justo después de
    cerrar otra (el alimentador viejo borraba la entrada de la nueva al heredar su fd).

- **Bucles etiquetados** (M308, IDEAS §97 #4). `outer: for row in grid { for x in row { if (x == 0)
  { break outer; } } }` — `break outer` / `continue outer` (también como expresión) salen de o
  reanudan un bucle exterior de la misma función; `outer: while` igual. Una etiqueta desconocida es
  error de tipos y `ray fmt` las conserva. El último hallazgo de lenguaje del barrido.

- **Constantes con tuplas, `fs.sync_data` y la verdad sobre el móvil** (M307, IDEAS §97 #7, #35,
  #28/#37). Una `const` puede ser una tupla, un arreglo de tuplas o referir a constantes declaradas
  antes (`const TABLE: [(int, string)] = [(ID_A, "a.png")]`). `fs.sync_data(h)` es el fdatasync
  barato (en macOS/APFS `sync` es F_FULLFSYNC, 4–5 ms; documentado). El MANUAL y `llms.txt` dicen
  que `ray://app` es de los shells de escritorio (el móvil carga por HTTP local → `listen_local`)
  y que `ui.reply_json` necesita un shell generado con ≥ 1.12.1.

- **Red: plazos que aparcan y huecos de `net`/`web`/`rpc`** (M306, IDEAS §97 #14, #15, #16,
  #18, #33). `set_read_timeout(listener, ms)` acota también `tcp_accept` (`"read timeout"`;
  la doc lo prometía y colgaba para siempre) en los tres motores. `tcp_connect_timeout`
  **aparca la fibra** en la VM y en el nativo con fibras (el dial corre en un hilo auxiliar): una
  malla que marca desde fibras ya no se congela. `net` 0.3.6: `webserver.local_token_ok(req,
  token)` pública para servidores con accept propio. `web` 0.4.5: `app.gzip()`. `rpc` 0.1.1:
  `serve_on[_shutdown[_limits]](listener, …)` para puertos efímeros.

- **`ray doc` / `ray_doc` más completos** (M305, IDEAS §97 #11, #34). Las constantes públicas
  de un módulo (`ray doc crypto.PASSWORD_ITERATIONS` → `const PASSWORD_ITERATIONS: int = 600000`
  + su `///`), los módulos de colecciones por su ruta (`ray doc std/collections/deque`) y, en el
  MCP con `path`, la superficie entera de un módulo del proyecto o de un paquete de `.ray-deps`
  (`ray_doc "rpc/rpc"`, `"web/framework"`).

- **La stdlib que las apps rodeaban** (M304, IDEAS §97 #24, #25, #26, #30, #31, #32).
  `s.last_index_of(sub)` y `b.last_index_of(needle)`; `b.index_of_from(needle, start)` sin
  copiar; los combinadores `Option.and_then/unwrap_or_else` y
  `Result.map/and_then/map_err/unwrap_or_else`; `Deque` con `get`, `peek_back`, `to_array` e
  `iter`; `fs.symlink(target, link)`; y `json.Json` implementa `ToJson`, así que
  `obj().field("d", Json.JNull)` y un valor parseado entran en el builder.

- **Tres huecos del checker que las apps rodeaban** (M301–M303, IDEAS §97 #3, #5, #6).
  `while (true)` sin un `break` propio **diverge**: una `fn -> Result<…>` puede terminar en él
  sin el `Result.Err("unreachable")` muerto (el nativo lo emite como `loop`). `assert_eq` (y
  cualquier bound `Eq`/`Show`) acepta **tuplas**, por composición de sus elementos:
  `assert_eq(f(), ("h", 81))`, con `(h, 81)` en el mensaje. Y sin anotación, la otra rama de un
  `if` fija el tipo de `Option.None`/`[]` (`let o = if (c) { Option.Some(1) } else { Option.None };`),
  como ya hacían los brazos de `match`. Espejos en el checker autoalojado.

- **`break` y `continue` como expresión** (M300, IDEAS §97 #2; lo pidieron tres apps).
  `Result.Err(e) => break,` en un brazo de `match` dentro de un bucle, o
  `let w = if (v < 0) { continue } else { v };`, valen sin llaves — el mismo azúcar de bloque que
  `return e` (1.11): divergen, ceden el tipo al resto y siguen limitados a la espina de
  sentencias del bucle. Como cola de un bloque no necesitan `;`. `ray fmt` los conserva.

- **El lote barato del barrido: diagnóstico y documentación** (M299, IDEAS §97 #12, #17, #19,
  #20, #27, #29). Un campo ausente en el literal de un struct de módulo sugiere el constructor
  público que lo devuelve (`missing field 'icon' in the literal of 'std::ui::MenuItem' (use the
  constructor ui.item(string, string, string) — …)`, también en el checker autoalojado). Los
  READMEs de `net`/`web` y la cabecera de los espejos enseñan el índice (`ray add`, `^ver`) antes
  que el `git+https://…`; el de `web` avisa de que el builder de `listen` corre por conexión. El
  MANUAL estrena «Los métodos de `Option` y `Result`» y «Fan-out desde un actor» (`try_send`);
  REFERENCE (+en) lista los métodos de `Option`/`Result`; `llms.txt` los lista, dice cuáles no
  existen aún y corrige que los patrones anidados sí existen desde 1.27.6.

## 1.27.11 — 2026-09-25

- **`net` 0.3.5 / `web` 0.4.4: servidores locales de apps cerrados a su ventana** (M297, arco de
  endurecimiento IDEAS §96 #10). Un servidor en `127.0.0.1` era un API abierto para cualquier
  página web del navegador (POSTs y WebSockets sin CORS) y para cualquier otro proceso o app del
  móvil. Nuevos `webserver.local_token()`, `local_limits(token)` (token obligatorio por
  `X-Ray-Token`, cookie `ray_local` o `?ray_token=`, más guarda de origen por loopback → 403),
  `serve_with_on_limits`, `cross_site_blocked` y `web.listen_local(build, listener, token)`.
  `ray://app` queda documentado como el camino por defecto sin puerto. SECURITY.md: «Servidores
  locales en apps de escritorio y móvil».

- **`spawn_isolated` y dominios de handles** (M296, arco de endurecimiento IDEAS §96 #8 y la
  mitad 1 de §95 P1). Todo handle del runtime (archivo, socket, proceso, ventana…) nace en el
  dominio de la tarea que lo crea; `spawn` lo hereda —nada cambia para el código existente— y
  `spawn_isolated(f)` estrena uno: la tarea aislada no puede usar los handles de otros dominios (se
  comportan como cerrados) ni exponer los suyos, y sus hijas heredan el confinamiento. Idéntico en
  VM y nativo (con y sin fibras); el intérprete vive en un único dominio.

- **Nativo: la recursión demasiado profunda es un error de ejecución, no una caída** (M295, arco
  de endurecimiento IDEAS §96 #9). Medido: dentro de una fibra el binario moría por SIGBUS mudo
  entre 500 y 1000 marcos —por debajo de los 1024 que la VM permite— y en el hilo principal
  abortaba con el mensaje de Rust. Ahora corta con el mismo error y límite que la VM (`stack
  overflow (recursion too deep: 1024 frames; RAYLANG_MAX_DEPTH raises the limit)`, exit 70),
  también en fibras y con `--without fibers`; la recursión en cola sigue sin contar marcos. Solo
  las funciones que pueden recurrir llevan el contador (~1,3 ns por llamada); `--fast` lo quita.
  La pila de fibra por defecto sube de 128 KiB a 1 MiB (reserva virtual; solo cuestan las páginas
  tocadas).

## 1.27.10 — 2026-09-24

- **SECURITY.md: la premisa de confianza y el modelo de amenazas de las herramientas** (M294,
  arco de endurecimiento IDEAS §96 #3 y #7). El confinamiento `--fuel`/`--heap` acota CPU, memoria
  y tiempo, **no el I/O** (también bajo `ray mcp`); `ray dev` ejecuta el `[frontend] dev` del
  proyecto por el shell; las dependencias `path:` no están confinadas. Nueva sección con lo que la
  stdlib y los paquetes garantizan tras M289–M293, y dos entradas nuevas en «qué cuenta como
  vulnerabilidad».
- **`std/inflate`: `max_out <= 0` es tope cero, no «sin tope»** (M293, arco de endurecimiento
  IDEAS §96 #6). El camino rápido del runtime tomaba `0` como ilimitado, y `std/zip` pasa como
  tope el `size` declarado en la cabecera: un ZIP con `size = 0` sobre datos deflate reales
  descomprimía la bomba entera antes de la comprobación de tamaño. Ahora es un `Err` inmediato;
  un stream vacío legítimo sigue leyéndose.

- **`net` 0.3.4: máscara WebSocket y nonce del handshake desde el CSPRNG** (M292, arco de
  endurecimiento IDEAS §96 #5). La clave de enmascarado de cada trama cliente→servidor y el
  nonce `Sec-WebSocket-Key` salían de `std/random` (predecible desde unas pocas tramas); RFC 6455
  §5.3 exige una máscara impredecible (envenenamiento de cachés de proxies). Ahora
  `crypto.random_bytes`, también en las copias demo de `examples/web`.

- **`std/json`: la profundidad como valor, no como desbordamiento** (M291, arco de endurecimiento
  IDEAS §96 #4). `parse`/`parse_relaxed` devuelven `Err("nesting too deep …")` pasados
  `json.max_depth()` (200) niveles de arreglo/objeto. Antes, un `[[[[…` de miles de niveles era un
  error de ejecución fatal en la VM y, en el binario nativo, un desbordamiento de la pila del
  proceso (100 000 niveles → «has overflowed its stack»).

## 1.27.9 — 2026-09-24

- **`std/crypto`: contraseñas con PBKDF2-HMAC-SHA256** (M290, arco de endurecimiento IDEAS §96 #2).
  La stdlib solo ofrecía hashes rápidos (SHA, HMAC, HKDF), que inducen `sha256(password)`. Nuevos
  `password_hash(p)` (formato autodescriptivo `$pbkdf2-sha256$<iter>$<sal>$<clave>`, sal del
  CSPRNG, 600 000 iteraciones), `password_verify(p, stored)` (tiempo constante, `false` ante un
  hash malformado), `password_hash_with` y la primitiva `pbkdf2_hmac_sha256`. Byte-idéntico en
  los tres motores (vectores RFC 7914 §11). MANUAL: «Contraseñas: `password_hash`, nunca `sha256`».

- **`web` 0.4.3: sesiones endurecidas** (M289, arco de endurecimiento IDEAS §96). El id de
  sesión eran `uuid_v4()` sobre el PRNG del runtime (SplitMix64 sembrado del reloj: predecible);
  ahora son 128 bits del CSPRNG del SO en hex. Una cookie `ray_session` con un valor que no
  emitió el framework se ignora (fin de la fijación de sesión; `is_session_id` es público) y la
  cookie lleva `SameSite=Lax` y, detrás de un proxy que anuncie `X-Forwarded-Proto: https`,
  `Secure`.

## 1.27.8 — 2026-09-24

- **LSP: hover e ir-a-definición de los tipos escritos en anotaciones, incluidos los calificados**
  (M288). Sobre `sqlite.Conn` (`import db/sqlite;`), o sobre un `Category` local en `-> Result<Category,
  string>`, el editor no mostraba nada: el AST `Type` no lleva posición y el checker solo registraba
  los tipos en literales de struct y patrones. Ahora el parser deja los sitios de los nombres de tipo,
  el loader los califica y el checker los vuelca al índice: hover (`struct sqlite.Conn` + sus `///`),
  ir-a-definición (salta al módulo, también a `.ray-deps/`) y `dyn Trait`.
- **LSP: el hover de un nombre calificado ya no depende de por dónde llega el ratón** (M288). Sobre
  `sqlite.exec(` el servidor devolvía el rango de `sqlite` aunque el cursor estuviera sobre `exec`,
  y el editor descartaba el popover al llegar por la derecha o al pasar sobre el `.`. El rango cubre
  ahora el camino entero `sqlite.exec`.

## 1.27.7 — 2026-09-22

- **`llms.txt` (recurso `raylang://llms.txt` del MCP): las cadenas multilínea, visibles donde un agente las busca** (acentos graves; sin triple comilla, heredoc ni raw). El MANUAL §6 gana la subsección de cadenas plantilla.

## 1.27.6 — 2026-09-22

- **Nativo: patrones de enum anidados y guardas `if` en `match`** (M287, ray-sublime §102).
  `Option.Some(Json.JBool(on)) => …` compilaba en la VM y el intérprete y fallaba en `ray build
  --native` (E0308); y una guarda `patrón if cond =>` era «not supported». Ahora ambos compilan,
  con cualquier profundidad de anidamiento, y salen byte-idénticos a la VM.

## 1.27.5 — 2026-09-21

- **La VM ya escribe más de 64 KiB seguidos por TLS** (M285, raycode «el techo de 64 KiB de
  TLS»). `socket_write_bytes` sobre una conexión TLS fallaba con «failed to write whole buffer»
  para todo envío mayor que 64 KiB sin una lectura entre medias (una petición HTTPS con unos
  cuantos archivos en el cuerpo). Ahora cifra por trozos, drena al socket entre medias y conduce
  el handshake si hace falta. El nativo y el intérprete no tenían el techo.

## 1.27.4 — 2026-09-21

- **`net/webserver` 0.3.3: `send_response_for(req, conn, r)`** (M283, raystream [23]). En el camino
  crudo (`serve_raw*`), `send_response` no conocía el método y escribía el cuerpo entero en un
  HEAD; la variante nueva manda las cabeceras completas y ningún cuerpo, también con streams y
  cuerpos-fichero.

## 1.27.3 — 2026-09-21

- **`ray fmt` ya no escribe bytes de control crudos en cadenas interpoladas** (M282, ray-sublime
  §99). `"${a}\u{1}${b}"` salía con un 0x01 dentro del fuente y el archivo dejaba de ser texto
  (`grep` lo omitía en silencio); ahora los controles se reemiten como `\0`/`\u{H…H}`, como ya
  hacía la cadena simple.

- **`import std/sort;` ya no impide compilar a nativo** (M280, raystream [21]). `sort(a)` sobre un
  `[T]` genérico ordena con el diccionario `less` del bound `T: Ord` en vez de exigir `Ord` de
  Rust; antes fallaba con E0277 dentro de la stdlib solo por importar el módulo, y de paso
  `sort_desc([float])` en nativo ahora funciona. Guarda de CI: toda la stdlib importada a la vez
  compila a nativo.
- **`ray fmt` ya no corrompe una interpolación anidada con `//`** (M280, raystream [22]).
  `"${f("http://${h}/x")}"` duplicaba el resto de la línea como comentario en cada pasada; el
  recolector de comentarios salta las interpolaciones como el lexer.
- **Los seis paquetes oficiales (`net`, `web`, `rpc`, `db`, `tz`, `cron`) llevan licencia Apache
  2.0** (M281): `LICENSE` en cada paquete, `license = "Apache-2.0"` en su `ray.toml` y sección
  «Licencia» en su README; los espejos de la organización lo reciben con
  `tools/publish-packages.sh --refresh-readme`.

- **`fs.read_bytes` reserva una sola vez sobre ficheros** (M278, raystream [18]/[19]). Un trozo de
  256 KB tocaba 768 KB (un `Vec` que crecía doblando más una copia al `bytes` final); ahora se
  reserva exacto (`min(max, lo que queda)`) y se lee sobre él, en la VM y en nativo. Servir un
  fichero por trozos con un bucle directo baja de 738 a 352 KB por conexión en el banco de
  raystream, con más caudal.
- **`net/webserver` 0.3.2 y `web` 0.4.2: `serve_file` sin fibra intermedia** (M279, raystream
  [18]/[19]). Con la cola por defecto, la fibra de la conexión lee y escribe el fichero trozo a
  trozo (la respuesta lleva un `FileBody`; `Response.file`, `Res.file`): 2,1 MB → 0,66 MB por
  conexión a 32 clientes en el banco de raystream, el mismo coste que un bucle a mano, con más
  caudal. `queue >= 2` en `serve_file_with`/`static_mount_with`/`sendfile_with` conserva el
  productor con lectura adelantada.

## 1.27.2 — 2026-09-21

- **Nativo: un tipo con `impl Ord` cuyos campos admiten `==` volvía a compilar** (M277). Desde
  1.27.0, `ray build --native` fallaba con E0119 (dos `impl PartialEq`) en cualquier struct/enum
  con `impl Ord` de usuario y campos comparables (p. ej. `examples/types/impl_ord_sort.ray`): el
  `PartialEq` derivado de M270 chocaba con el manual de M212. Ahora gana el derivado (igualdad
  estructural, la misma que la VM).

## 1.27.1 — 2026-09-20

- **`net/webserver` 0.3.1: el productor de `serve_file` deja de bufferizar 1 MB por conexión**
  (M276, raystream [18]). La cola del productor pasa de 4 trozos a 1 (memoria por conexión ≈ 2
  trozos de 256 KB), y el trozo y la cola son ajustables: `serve_file_with(file, req, chunk_bytes,
  queue)`, `static_mount_with(...)` y, en `web` 0.4.1, `r.sendfile_with(c, path, chunk_bytes, queue)`.

- **`llms.txt`: `char_from_code(n) -> Option<char>`** (M275, raystream [17]). La lista "Return types
  that surprise" —añadida en M273 justo para no adivinar— decía `-> char`. Corregido, y una guarda de
  CI (`tests/llms_signatures.rs`) coteja desde ahora cada firma con `->` citada en `llms.txt`
  contra `ray doc`.

## 1.27.0 — 2026-09-20

- **Constantes de tipo arreglo y `@derive(Show)` con campos arreglo** (M274, raystream [15], [16]).
  `const EXTENSIONES: [string] = ["srt", "vtt"];` (anidable) con semántica de literal inyectado:
  cada uso evalúa el arreglo de nuevo, así que no hay estado compartido que un alias pueda mutar.
  `@derive(Show)` acepta campos `[T]` (recursivo) por el `Show` de arreglos del prelude. JPEG no
  entra en `std/image` (miniaturas con `ffmpeg`/`sips` vía `std/process`) y el coste de los bucles
  por píxel en la VM queda anotado en PERFORMANCE.

- **Herramientas: `ray fmt` conserva el ancho de los literales, `--no-stubs` en el nativo y
  firmas en `llms.txt`** (M273, raystream [7], [13], [14]). `ray fmt` ya no recorta `0x0D` a
  `0xD` ni `0x00010000` a `0x10000`: los ceros a la izquierda escritos se conservan (hex, octal y
  binario). `ray build --native --no-stubs` convierte el aviso de funciones fuera del subconjunto
  nativo en un error, y `std::time::monotonic_millis` deja de aparecer como stub (estaba
  interceptado). `llms.txt` documenta `b[i]`, `m.get(k)` y los tipos de retorno que sorprenden
  (`Option`/`Result`).

- **`web` 0.4.0: salida a streaming del framework** (M272, raystream [4]). `r.stream(ch,
  content_type)` (SSE, cuerpos generados), `r.stream_len(ch, length, content_type)` (descargas
  con `Content-Length` y keep-alive) y `r.sendfile(c, path)` (un archivo como lo sirve un mount:
  ETag/304, MIME, Range/206, y por trozos desde disco a partir de 1 MB) — sin abandonar el
  enrutado, los middlewares ni las sesiones. `webserver.serve_file(path, req)` queda público.

- **`net/webserver` 0.3.0: medios sin cargar el archivo** (M271, raystream [2], [3], [5]).
  `static_mount` sirve un estático de disco de 1 MB o más por trozos desde el archivo (un `Range`
  de 11 bytes sobre un vídeo de 1 GB costaba 1 GB de RSS; ahora 256 KB). `stream_response_len`
  emite un stream de tamaño conocido con `Content-Length` y keep-alive (antes todo stream era
  chunked + close). `serve_raw_with` da estado a un handler crudo por fábrica, `handle` deja de
  lanzar el handler en un `spawn`, y el nativo dice con nombre y línea cuándo un closure guardado
  en una variable no puede cruzar a las fibras de conexión (antes tres E0277 de rustc).
- **Cinco arreglos del checker cazados por raystream** (M270, NOTES-raylang [1], [6], [8], [11],
  [12]). Una función de la raíz que redefine una del prelude (`get`, `sort`…) ya no se filtra a la
  stdlib ni a los módulos: el override es léxico a la raíz (antes `std/json` moría con "argument 1
  of 'get': expected Box"). Un tipo con el nombre de un trait del prelude (`Sub`, `Ord`…) se
  rechaza en el propio tipo, con su posición real (antes `1000000666:1` y el mensaje al revés).
  `==`/`!=` entre enums (igualdad estructural) en los tres motores, y `==` entre structs también
  compila en el nativo (antes E0369). `to_string(x)` acepta cualquier tipo con `Show`, como
  prometía la referencia. `ray check` verifica un módulo sin `main` como módulo.

- **`for where in …` compila en el nativo** (M269, ray-sublime §98). Un identificador legal de
  raylang que es palabra reservada de Rust (`where`, `use`, `mod`, `type`, `loop`…) como variable
  de `for` —rango, arreglo, `(k, v)` de mapa, chars de string, `split`— rompía `ray build
  --native`: el uso salía escapado (`r#where`) pero la declaración del bucle no. Ahora todas las
  declaraciones pasan por el mismo escape.
- **`ray search` por palabra clave** (M268, ray-sublime §95.3). El patrón casa, además del
  nombre, la descripción, las palabras clave y los módulos del paquete: `ray search http` devuelve
  `net`, con su descripción en la fila y `matches keyword 'http'` cuando no fue el nombre. Los
  metadatos viven en un sidecar `<nombre>.meta.toml` del índice que `ray registry publish` escribe
  desde `[package] description`/`keywords` de ray.toml (los módulos se derivan de los `.ray` del
  paquete); las toolchains anteriores lo ignoran.

- **Métodos de trait del mismo nombre encadenados** (M267, IDEAS §92). `r.unwrap_or(x).unwrap_or(y)`
  con `r: Result<Option<T>, E>` fallaba en el intérprete ("no match branch matched": aplicaba el
  `unwrap_or` de `Option` al `Result`) y la VM acertaba por accidente. Los dos eslabones comparten
  posición y nombre; el checker ahora distingue el sitio por su profundidad en la cadena. Los tres
  motores dan lo mismo.

## 1.26.0 — 2026-09-17

- **`std/keychain`: secretos en el llavero del sistema** (M266, ray-sublime §96). `keychain.get`/
  `set`/`delete(service, account)` sobre Keychain Services (macOS), Secret Service por libsecret
  (Linux, dlopen en runtime) y Credential Manager (Windows); cero crates. Antes una app guardaba
  sus claves de API en un archivo 0600, que en Windows no protege nada. `RAY_KEYCHAIN_FILE` da un
  archivo plano como llavero para tests y CI. Tres motores; `--without keychain` en el nativo.
- **`fs.real_path` e `fs.is_within_real`** (M265, ray-sublime §97). La ruta real (symlinks seguidos,
  `.`/`..` resueltos) y la comprobación de que una ruta vive bajo otra una vez resueltas ambas: un
  symlink dentro del proyecto que apunta a `/etc` deja de parecer interno. Antes había que hacer un
  `fs.stat` por segmento. Tres motores.
- **La vía MCP cuenta dónde vive HTTP** (M265, ray-sublime §95). `llms.txt` dice junto al nombre
  `fetch` que está en el paquete Tier-2 `net` (`ray add net`, `import net/http`), las instrucciones
  del servidor y el mensaje de "no es un builtin" de `ray_doc` dicen que con `path` resuelve los
  módulos del proyecto y sus dependencias Tier-2 (ya lo hacía; nadie lo contaba).

## 1.25.1 — 2026-09-17

- **El pty ya no se filtra a los hijos posteriores; `Proc.pid()` y `Proc.hangup()`** (M264,
  ray-sublime §94). El maestro y el esclavo de `Cmd.pty` nacían sin `FD_CLOEXEC`, así que cada
  hijo lanzado después (otro shell, `git`, un LSP) heredaba el maestro: el shell nunca recibía el
  hang-up al cerrar su terminal, los ptys no se liberaban hasta morir el último heredero (cinco
  días de `ray dev` dejaron 445 shells huérfanos y `openpty: Device not configured`) y cualquier
  hijo podía leer el terminal de otro. Ahora nacen `CLOEXEC` (en Linux, atómico con `O_CLOEXEC`).
  `Proc.pid()` da el pid del SO (`-1` tras `wait`) y `Proc.hangup()` cuelga la línea (`SIGHUP` al
  grupo; Windows cierra la pseudoconsola): un `bash` interactivo ignora SIGTERM, pero con SIGHUP
  sale y cuelga a sus trabajos.

## 1.25.0 — 2026-09-17

- **Frontend con Vite (o cualquier bundler) integrado en `ray dev`** (M263, IDEAS §91). Nueva
  sección `[frontend]` en `ray.toml` (`dev`, `url`, `build`, `dist`): `ray dev` lanza el dev
  server del frontend una vez por sesión, espera a que responda y hace que las URLs **`app://`**
  apunten a él —`ui.open("App", "app://index.html", …)` abre sobre Vite con hot module
  replacement, y editar un `.ray` reinicia solo el programa—; al salir, el dev server muere con
  todo su árbol de procesos. Fuera de `ray dev` la misma URL es `ray://app/…` (el build
  embebido), y `ray build --native`/`ray bundle` corren el `build` y embeben `dist`. Nuevo
  `ui.app_url(url)` para resolver a mano, y `ray new miapp --frontend react-ts` (cualquier
  plantilla de `npm create vite`) escribe el proyecto listo e imprime los pasos de npm sin
  correrlos. Un binario nativo nunca mira `RAY_FRONTEND_URL`.

## 1.24.1 — 2026-09-16

- **La página sobrevive a un redimensionado con el Web Inspector acoplado** (M262, ray-sublime).
  En macOS el inspector acoplado se añade como hermano del webview en su superview y reparte la
  altura de ese superview entre ambos; con el webview como `contentView` de la ventana el superview
  era el marco de la ventana (título incluido) y, al redimensionar, la página quedaba más alta que
  el área visible y cortada por arriba hasta cerrar el inspector. El webview vive ahora dentro de un
  NSView contenedor plano (la disposición de MiniBrowser/Safari) y sigue su tamaño.

- **Cargar un `bytes` grande ya no lo copia** (M261, ray-sublime §85). En la VM, cada lectura de
  una variable `bytes` —también pasarla como argumento, enviarla por canal o usarla de clave—
  copiaba el búfer entero: leer un archivo de 5 MB byte a byte era un memcpy de 5 MB por byte.
  Ahora el búfer se comparte (`Arc<[u8]>`, como los strings desde M213): 100 000 accesos a un
  búfer de 480 KiB pasan de 590 ms a 3 ms, un `send` de 1,3 MB de 160 µs a ~1 µs, y el resto de
  la VM gana un 5–8 % porque el valor encoge de 32 a 24 bytes. Semántica intacta (`bytes` ya era
  inmutable); el nativo y el intérprete ya compartían.

## 1.24.0 — 2026-09-16

- **Tipos de ventana y geometría en caliente** (M260). `WindowOptions` gana `kind`
  (`"document"`, `"panel"` — paleta de utilidad flotante sobre la app —, `"borderless"` — sin marco
  ni título), `always_on_top` y `parent` (ventana dueña: la nueva queda encima y la sigue). Sobre una
  ventana abierta: `ui.set_fullscreen`, `set_always_on_top`, `set_size`, `set_position`, `center`,
  `minimize` y `maximize`. macOS `NSPanel`/subclase borderless/`toggleFullScreen:`, GTK type hints y
  `gtk_window_*`, Windows `WS_EX_TOOLWINDOW`/`WS_POPUP`/topmost y pantalla completa sin marco.

## 1.23.1 — 2026-09-16

- **Un atajo de menú se dibuja tal como se declara** (M256, ray-sublime). En macOS 12+ el sistema
  "localizaba" los atajos de puntuación a la distribución del teclado: `cmd+/` aparecía como `⌘'`
  en un teclado latinoamericano y pasaba a responder a la tecla física de la `/` del teclado US.
  Los items de `menu`/`menu_at`/`replace_menu`/`app_menu` desactivan esa localización automática:
  muestran el carácter del spec y responden a ese carácter.

## 1.23.0 — 2026-09-16

- **Menú contextual nativo** (M259, ray-sublime). `ui.popup_menu(h, items)` muestra los mismos
  `MenuItem` de la barra (roles estándar incluidos) en la posición del puntero sobre la ventana `h`;
  la elección llega como evento `"menu"`. macOS `NSMenu` en el puntero, GTK
  `gtk_menu_popup_at_pointer`, Windows `TrackPopupMenuEx`.

- **Diálogos de mensaje nativos y opciones en los diálogos de archivo** (M258, ray-sublime).
  `ui.message(title, text, buttons)` muestra la alerta del sistema con 1 a 3 botones con tus
  etiquetas y devuelve el índice pulsado (cerrar con Esc = el último botón); `ui.message_styled`
  añade `"warning"`/`"error"`, `ui.alert` y `ui.confirm` son las formas cortas. Los diálogos de
  archivo ganan `FileDialogOptions` (título, carpeta inicial, nombre sugerido, filtros por
  extensión, selección múltiple): `pick_file_with`, `pick_files` (varias rutas), `pick_folder_with`,
  `save_file_with`. macOS `NSAlert`/`NSOpenPanel`, Linux GTK, Windows `TaskDialogIndirect`/`IFileDialog`.

- **Ciclo de vida de la ventana nativa** (M257, ray-sublime). `ui.set_title(h, title)` cambia el
  título de una ventana abierta; `ui.set_edited(h, bool)` muestra el punto de "modificado" en el
  botón de cerrar de macOS; `ui.intercept_close(h, true)` convierte el cierre pedido por el usuario
  (botón, ⌘W/Alt+F4, gestor de ventanas) en el evento `"close_requested"` — el programa pregunta,
  guarda y cierra con `close(h)` cuando quiere —; `ui.intercept_quit(true)` hace lo mismo con ⌘Q en
  macOS (`"quit_requested"`). Antes cerrar y salir eran inmediatos y el título se fijaba al abrir.

- **Roles estándar de edición y `ui.edit_menu`** (M255, ray-sublime). Un item de menú con tag
  `"role:undo"`, `"role:redo"`, `"role:cut"`, `"role:copy"`, `"role:paste"`, `"role:select_all"` o
  `"role:close"` se comporta como el del sistema (deshacer, portapapeles y seleccionar todo sobre el
  webview con el foco; cerrar la ventana clave) y no emite evento; título y atajo vacíos toman el
  estándar, propios lo renombran o re-asignan; `set_menu_item` por tag funciona igual.
  `ui.edit_menu(items)` rehace el menú Edit con tus items entre los roles: en macOS reemplaza el
  Edit estándar en su sitio (antes, `replace_menu("Edit", …)` perdía el portapapeles y el undo);
  en Linux y Windows lo crea la primera vez y lo reemplaza después.

## 1.22.1 — 2026-09-15

- **Los plazos de una fibra ya no dependen de que las demás cedan** (M254, cazado por ray-sublime).
  En la VM multicore, una sola fibra ocupada en CPU congelaba `time.sleep`, `select_timeout`,
  `ui.next_event_timeout`, las lecturas con plazo y los sockets aparcados de TODAS las demás hasta
  que ella misma cedía (`select_timeout(50)` junto a un cálculo de 1,5 s: un solo timeout, a los
  1500 ms): el worker ocioso ahora atiende plazos vencidos y E/S lista mientras otro ejecuta. En el
  binario nativo, el worker de origen de cada fibra se elige entre los de menos fibras vivas (antes
  round-robin ciego, que emparejaba una fibra con la ocupada aunque hubiera workers libres). Con
  `RAYLANG_THREADS=1` la espera sigue siendo inherente al modelo cooperativo (SPEC §concurrencia).

## 1.22.0 — 2026-09-14

- **`std/deflate` y `std/inflate` con runtime de producción** (M253). `ray release` comprimía el
  bundle con el LZ77 escrito en raylang corriendo en la VM: 500 KB tardaban 241 s (el CI de Linux
  pasó de 14 a 52 min por `tests/release_cli.rs`). Ahora `deflate_raw`, `inflate_raw` (y sus formas
  `_limit`), `crc32` y `adler32` llaman primero a la primitiva `__deflate_op` (miniz_oxide, Rust puro
  sin `unsafe`): 500 KB en 71 ms en la VM, bytes idénticos en los tres motores. El algoritmo en
  raylang sigue como respaldo (slim, wasm/playground, `--without deflate`, streams que miniz
  rechaza — así los mensajes de error no cambian). La API es la misma; el stream comprimido es
  otro (nivel 6 de miniz, ~13 % más pequeño) y sigue siendo DEFLATE estándar.

## 1.21.0 — 2026-09-14

- **Dependencias**: rustls 0.23.45 (RUSTSEC-2026-0285, aceptación de mensajes de handshake TLS 1.3 fuera de su nivel de cifrado; severidad media).
- **`std/ui`: evento `"focused"` y ventana en el evento `"menu"`** (M252, ray-sublime #76). Con
  varias ventanas, "Save" no sabía a cuál iba: ahora el evento `menu` lleva la ventana clave y
  hay un evento `focused` cada vez que una ventana pasa a ser la activa (al abrir, en `focus`,
  cuando el usuario la trae al frente) — también sirve para revisar cambios en disco al volver.
  macOS (`windowDidBecomeKey:`), Linux (`notify::is-active`), Windows (`WM_ACTIVATE`); headless
  lo emite en `focus` (abrir no produce eventos). Tres motores.
- **`ui.replace_menu(title, items)`** (M250, ray-sublime): el contenido de un menú nativo se
  puede cambiar después de creado — títulos, atajos e ítems (un preset de atajos, una lista de
  recientes). Los tags viejos dejan de existir y los nuevos quedan vivos para `set_menu_item`.
  En macOS opera sobre el mismo `NSMenu` (la posición en la barra no cambia); en Linux y
  Windows reconstruye la barra de cada ventana abierta y aplica a las siguientes. Tres motores.
- **Firma y notarización en `ray bundle`** (M249, IDEAS §89). `--sign IDENTIDAD` / `[app] sign` /
  `RAY_SIGN_IDENTITY`: `codesign` con hardened runtime, timestamp y entitlements (plist propio o
  vacío), verificado con `--strict` (un fallo es error 74, no un bundle "ok" a medias);
  `--notary PERFIL` / `[app] notary` / `RAY_NOTARY_PROFILE`: `notarytool submit --wait` +
  `stapler`. Windows: `signtool` con sujeto o `.pfx`. `ray release` acepta los mismos flags. Sin
  identidad, todo sigue como antes (ad-hoc).
- **`ray keygen` y `ray release`** (M248, IDEAS §89): el lado del publicador de `std/update`.
  `keygen` crea la clave Ed25519 de firma de la app (`~/.ray/keys/<app-id>.key`) y deja la
  pública en `[app] public_key`; `release` corre `ray bundle`, comprime el bundle en un zip con
  un solo directorio raíz, escribe `update.json` (conservando los artefactos de otras
  plataformas de la misma versión) y lo firma; `--publish` sube los tres archivos a la Release
  de GitHub del tag. Se niega a firmar con una clave distinta de la horneada. Escrito en raylang
  (programa embebido, como `ray serve`): zip/deflate, sha256 y Ed25519 son los de la stdlib.
- **`std/update`: auto-actualización de apps** (M247, IDEAS §89). Contrato estándar: manifiesto
  `update.json` (artefactos por `<platform>-<arch>`, `sha256`, `size`, `min_version`) firmado con
  Ed25519 en `update.json.sig`, clave pública horneada en la app (`[app] public_key` del ray.toml),
  y la librería `check` → `download` (verifica sha256 y tamaño) → `apply` (swap atómico del
  bundle en macOS/Linux; renombrado `*.old` + copia en Windows) → `relaunch`, con `current()`
  honesto (`"dev"` bajo `ray run`) y `cleanup()`. Builtin **`arch()`** junto a `platform()`.
  Tres motores; probado de punta a punta contra un servidor local (`tests/update_cli.rs`).
- **`std/process`: relanzarse y desacoplar** (M246, IDEAS §89, ray-sublime "New Window").
  `Cmd.spawn_detached() -> Result<int, string>` lanza un hijo que **sobrevive al padre** (sesión
  propia, stdio al dispositivo nulo, sin Job Object ni atadura a `scope`; devuelve el pid) y
  `process.self_command() -> [string]` da la línea de comandos que reproduce el programa, honesta
  con el motor (`[exe]` en nativo/bundle; `[ray, "run", entrada]` bajo la toolchain). Juntos:
  `cmd(c[0], resto).spawn_detached()` abre otra instancia o entrega el control a un updater.
  Idénticos en los tres motores; Unix y Windows.

## 1.20.0 — 2026-09-12

- **`bytes.index_of` / `bytes.starts_with` y `time.monotonic_millis`** (M245, ray-sublime #71).
  Búsqueda de subsecuencia y de prefijo sobre `bytes`, simétricas de las de `string` y sin
  asignar (el reensamblado de tramas `Content-Length`/`\r\n\r\n` de un cliente LSP era un bucle
  de `sub_bytes` por byte recibido); idénticas en los tres motores. `time.monotonic_millis()` es
  el alias con unidad de `monotonic()` (junto a `monotonic_nanos`).
- **Gramáticas de editor: una sola lista de builtins** (M244, ray-sublime #75). Las gramáticas de
  Sublime y VSCode pintaban como llamada normal once builtins libres (`exit`, `from_utf8`,
  `char_code`, `char_from_code`, `sort_by`, `sort_by_key`, `try_call`, `try_recv`, `try_join`,
  `select_timeout`, `signals`) y arrastraban tres nombres muertos; la regla de pipeline de
  VSCode tenía además su propia lista, desfasada. Ahora las dos gramáticas usan la misma
  alternancia (builtins libres de `llms.txt` + builtins de receptor) y el CI la contrasta con
  `llms.txt`.
- **Gramáticas de editor con aserciones** (M243, ray-sublime). `editors/sublime/tests/syntax_test_raylang.ray`:
  947 aserciones `// ^^^ scope` en el formato estándar de Sublime, que cubren todos los contextos
  y son a la vez un programa raylang válido (el CI lo compila y corre, verifica que cada scope
  exista en las dos gramáticas y que toda palabra clave del lexer tenga regla). Al escribirlas
  salieron huecos en las gramáticas de Sublime y VSCode, corregidos en tándem: `///` como
  `comment.line.documentation`, escapes `\u{…}`/`\xNN` completos en strings y chars, literales
  `0x`/`0o`/`0b`, sufijos `u8`/`u32`/`u64` y exponentes, tipos `unit`/`ptr`, `extern`/`blocking`,
  y los delimitadores de string con su `punctuation.definition.string` en VSCode. Se ejecutan en
  Sublime (Build) y en el tokenizador de ray-sublime.

## 1.19.0 — 2026-09-12

- **`std/markdown`: inlines CommonMark + GFM** (M242, ray-sublime). La capa inline es un port
  del algoritmo del spec: pila de delimitadores para `*`/`_`/`~~` (flanqueo, regla del
  múltiplo de 3, negrita anidada aplanada como cmark-gfm), code spans por tiras de backticks,
  escapes, las 2125 entidades HTML5 y referencias numéricas, enlaces e imágenes inline, por
  referencia (completa, colapsada, atajo) y con **título**, autolinks `<…>` y los extendidos
  de GFM (`www.`, `http(s)://`, `ftp://`, correos), saltos duros y blandos, notas al pie
  `[^x]`, URLs percent-encoded como cmark. Corpus: de 361 a **595/672**; lo que queda es HTML
  crudo (escapado a propósito) y dos casos de tabs. **Cambio visible**: `Inline.Link` e
  `Inline.Image` ganan un tercer campo, el título (`""` si no hay) — un `match` sobre ellos
  necesita el campo nuevo.
- **`std/markdown`: bloques CommonMark + GFM** (M241, ray-sublime). El parser de bloques es un
  port del algoritmo de CommonMark (contenedores abiertos, continuación perezosa, sangría real
  de los ítems, listas apretadas y sueltas, definiciones de referencia) con las extensiones
  GFM: setext, código sangrado, avisos `[!NOTE]`, ítems de tarea, notas al pie. Verificado
  contra el spec de cmark-gfm (672 ejemplos, trinquete en CI): de 193 a 361, con setext,
  citas, código sangrado, tablas y tareas al 100 %; los inlines llegan en M242.
  **Cambios visibles**: el AST gana variantes (`Block.Plain/Alert/FootnoteDef`,
  `Inline.Strike/HardBreak/Check/FootnoteRef`) — un `match` exhaustivo sobre el AST necesita
  brazos nuevos o `_` — y el HTML sigue las convenciones del spec (`<hr />`, `<img … />`,
  celdas de tabla en línea propia, `<li>` pegado en listas apretadas).

## 1.18.0 — 2026-09-12

- **`ray profile`** (M240, ray-sublime #67): perfilador por función de la VM. Corre el
  programa y, al terminar (también tras `exit()` o un error), imprime una tabla por función
  con tiempo propio, %, tiempo inclusivo, llamadas y media por llamada, ordenada por tiempo
  propio; `--json --out archivo` para comparar corridas, `--top N` para acortar. Instrumentado
  en el camino de llamada: apagado no cuesta nada; encendido, dos lecturas de reloj por
  llamada.

## 1.17.1 — 2026-09-11

- **Mapa destilado del MCP al día** (`raylang://llms.txt`): recoge la superficie entregada
  desde 1.11 — `platform()` (no existe un módulo `os`), `fs.copy_all`/`copy_file`/`list_dir`,
  el pseudo-terminal de `std/process`, `regex.onig` y `std/ui` (`ray://`, menús completos,
  `open_path`/`reveal`, portapapeles, `set_titlebar_color`, live-reload y devtools bajo
  `ray dev`). Los agentes que leen ese mapa antes que `ray_doc` volvían a "no existe".

## 1.17.0 — 2026-09-11

- **`ui.set_titlebar_color(h, color)`** (M239, ray-sublime): el color de la barra de título de
  una ventana ya abierta, en caliente — `"#rrggbb"` la tiñe como `WindowOptions.titlebar_color`
  y `""` devuelve la del sistema — para seguir al tema del editor sin reabrir la ventana
  (macOS y Windows 11; Linux lo ignora, como al abrir).

## 1.16.1 — 2026-09-11

- **ConPTY: el pseudo-terminal también en Windows** (M238). `Cmd.pty(cols, rows)` funciona
  igual que en Linux y macOS: `CreatePseudoConsole` + `CreateProcessW` con la pseudoconsola,
  Job Object para `kill`, `resize` con `ResizePseudoConsole`, y `out` cierra al terminar el
  hijo (un vigía cierra la pseudoconsola, porque ConPTY no cierra el pipe solo). Igual en VM y
  nativo. Por dentro, el runtime gana su propio tipo de hijo en Windows (`ChildProc`).

## 1.16.0 — 2026-09-11

- **Pseudo-terminal en `std/process`** (M237, ray-sublime: el terminal del editor):
  `process.cmd(sh, args).pty(cols, rows).stream()` lanza el hijo bajo un PTY real en Linux y
  macOS (`setsid` y terminal de control, `TERM`/`COLORTERM` puestos si faltan): `Proc.out` es
  el flujo del terminal con sus secuencias VT, `write` manda las teclas, `Proc.resize(cols,
  rows)` sigue a la ventana. Igual en VM y nativo. Windows devuelve un `Err` honesto hasta que
  llegue ConPTY.

## 1.15.0 — 2026-09-11

- **La app de escritorio habla con el sistema** (M235, ray-sublime #69): `platform()` en la
  prelude (`"macos"`/`"linux"`/`"windows"`); `fs.copy_all(src, dst)`, espejo de `remove_all`;
  y en `std/ui`: `open_path(path)` (la aplicación asociada), `reveal(path)` (Finder/Explorer/
  gestor freedesktop) y `clipboard_write`/`clipboard_read` (portapapeles del sistema, sin
  ventana en macOS y Windows). Sin shell en ningún caso; idéntico en los tres motores, con
  headless trazable.
- **Menús completos en `std/ui`** (M236, ray-sublime #70 y #68): `MenuItem` gana `icon`,
  `enabled` y `checked` (con `ui.item(tag, title, shortcut)` y `ui.separator()` para los
  defaults); `shortcut` acepta chords (`"cmd+alt+s"`, `"ctrl+shift+p"`, `"f5"`, `"cmd+enter"`)
  con `cmd` = Command en macOS y Ctrl en Linux/Windows; `ui.set_menu_item(tag, enabled,
  checked)` cambia el estado después de crear el menú; `ui.menu_at(position, title, items)`
  pone un menú donde quieras (`File` antes del Edit estándar de macOS). Iconos: ruta de
  imagen o `sf:` (SF Symbols) en macOS, `.bmp` en Windows, `GtkImageMenuItem` en Linux.
  **Cambio de superficie**: un literal `ui.MenuItem { … }` debe listar los tres campos nuevos
  (o usar `ui.item`).

## 1.14.2 — 2026-09-10

- **`ray dev` recarga las apps de `std/ui` sin servidor HTTP** (M234, ray-sublime): el
  live-reload solo llegaba a las páginas servidas por `net/webserver`; ahora el runtime se
  suscribe al hub del supervisor (puerto que fija la toolchain, nunca un binario nativo) y
  recarga todas las ventanas al emitirse `reload`. Y `ui.mount_embed` monta el directorio de
  assets **en vivo** bajo `ray run`/`ray dev` (en el nativo siguen horneados), así que un
  cambio en `assets/` se ve sin reiniciar el proceso. Nuevo builtin interno `__embed_root`.

## 1.14.1 — 2026-09-10

- **VM: strings y claves de `Map` sin copias de más** (M233). Recupera la mayor parte del coste
  que M213 (`Arc<str>`) dejó en la construcción de strings: constantes precompiladas como
  valores de la VM, `ConcatN`/`+`/`join`/`to_string`/`split`/`trim`/`substring` con una sola
  asignación, y `MapKey::Str` compartido con el valor (cero copias en `get`/`insert`/`keys`).
  Banco políglota (VM release): jsonserialize 116→100 ms, logparse 94→83, jsondeserialize
  349→294; `s[i]` intacto. Sin cambio observable en los tres motores.

## 1.14.0 — 2026-09-10

- **`regex.onig`: dialecto Oniguruma en `std/regex`** (M232). `onig(pattern) -> Result<Onig,
  string>` acepta look-around, backreferences, `\G`, grupos atómicos, posesivos, `\p{…}`, `\h`,
  flags en línea y `&&` — la sintaxis de los `.sublime-syntax`, Ruby y TextMate — con anclas de
  línea `^`/`$`. Trait `Scanner`: `search_from(text, from)`, `match_at(text, at)` (anclado) e
  `is_match`; `Match { start, end, groups }` por carácter, `group_str`, `group_index`. Motor
  `fancy-regex` (Rust puro, sobre el mismo crate `regex`) en intérprete, VM y nativo; un patrón
  catastrófico panica con nombre al superar 10⁶ pasos en vez de colgar. Con el corpus real de
  ray-sublime (6 226 patrones): compilan los 6 184 válidos y los 4 000 casos diferenciales
  coinciden con el oráculo. Con `--without regex` el nativo deja `onig` en el stub.

## 1.13.1 — 2026-09-10

- **Devtools del webview** (M231): bajo `ray dev` y con `ray run --devtools` el inspector va
  encendido ("Inspect Element", F12; en macOS también el menú Develop de Safari). Un binario
  nativo solo lo lleva si se construyó con `ray build --native --devtools` / `ray bundle
  --devtools`: sin el flag la llamada no existe y ningún entorno puede encenderlo (Windows lo traía
  encendido de fábrica: ahora va apagado). `--ios|--android --devtools` deja el shell móvil
  inspeccionable desde el escritorio (Safari Develop / chrome://inspect).

## 1.13.0 — 2026-09-10

- **`ui.focus(h)`** (M229, ray-sublime #65): trae al frente y da el foco a una ventana ya abierta
  (`makeKeyAndOrderFront` + activar la app en macOS, `gtk_window_present` en GTK, restaurar +
  `SetForegroundWindow` en Windows). `eval_js(h, "window.focus()")` solo enfocaba el documento.
- **`ui.WindowOptions.minimizable`** (M230, ray-sublime #66): `false` deshabilita el botón de
  minimizar (máscara de estilo en macOS, `WS_MINIMIZEBOX` en Windows; GTK lo ignora) para paneles
  secundarios como un About.
- **Esquema `ray://app/…`** (M226 macOS, M227 WebKitGTK, M228 WebView2): la página carga sus archivos directamente del proceso,
  sin servidor TCP local — sin puerto que otra app pueda alcanzar ni permiso de red local en el
  bundle — y en streaming (`Range`/206, `ETag`/304, MIME por extensión, trozos de 256 KiB).
  `ui.mount_dir(prefix, dir)`, `ui.mount_bytes(path, bytes)`, `ui.mount_embed(prefix, embed_prefix)`;
  `ui.open("App", "ray://app/index.html", …)` ya no necesita servidor. Linux: por dlopen (con
  WebKitGTK < 2.36 solo cuerpo+MIME); Windows: WebView2 ≥ 112, tramo pedido en memoria.

## 1.12.1 — 2026-09-09

- **Puente IPC lineal** (M225, ray-sublime): `ui.reply` escapaba el literal JS carácter a carácter
  en `std/ui.ray` (cuadrático: 100 KB 237 ms, 1 MB 16 s); ahora lo hace el runtime en una pasada
  (`__ui_reply`): 1 MB ≈ 4 ms y 8 MB ≈ 32 ms de ida y vuelta. `as_request` decodifica el sobre con
  `substring`. Nuevo **`ui.reply_json(window, id, json)`**: la página recibe `JSON.parse(json)`
  (un objeto) vía `window.ray._deliver_json`; los shells iOS/Android llevan el shim actualizado.

## 1.12.0 — 2026-09-09

- **`ui.WindowOptions.titlebar_color`** (M224, ray-sublime): la barra de título del sistema pintada
  con el color del tema (`"#1f2430"`), como Sublime — macOS: barra transparente sobre el fondo de
  la ventana con título claro u oscuro por luminancia; Windows 11: color de la caption; Linux lo
  ignora; `""` = barra del sistema; otra forma → `Err`. Los tres motores y headless.

## 1.11.3 — 2026-09-08

- **Nativo: `s[i]` y `len(s)` amortizados O(1)** (M223, par del M213 de la VM): `ray build --native`
  emitía `s[i]` como `chars().nth(i)` (cuadrático en un bucle sobre el texto) y `len` escaneaba la
  cadena en cada llamada; ahora ambos pasan por una caché por cadena (`__ray_char_at` /
  `__ray_char_len`) en el runtime generado: 1.32 s → 0.04 s el bucle ASCII de 288k caracteres,
  0.40 s → 0.02 s el descendente UTF-8 de 120k. Salida idéntica a la VM.
- **Gate de rendimiento**: `benchmarks/str_index.ray` y `str_index_utf8.ray` (indexación `s[i]`
  secuencial ASCII y descendente UTF-8, la ganancia de M213) entran en `regress.py`/`measure.py`;
  baseline regrabado en 1.11.2 (el anterior era de julio y ya no casaba en memoria).

## 1.11.2 — 2026-09-08

- **Strings compartidos e `s[i]` amortizado** (M213, ray-sublime #12): la VM representa los
  strings como `Arc<str>` (sin copiar la cadena en cada carga) y cachea por cadena si es ASCII, su
  longitud y la última posición: un bucle sobre 40 000 caracteres pasa de 362 ms a 36 ms, y el
  recorrido UTF-8 en ambos sentidos es O(1) amortizado. Sin cambio observable.

## 1.11.1 — 2026-09-08

- **Nativo: funciones con nombre como valor en ramas** (M222, ray-sublime): `if (b) { right } else
  { left }` (o un `match` que devuelve funciones) compilaba en la VM y en nativo fallaba con
  `E0308: different fn items have unique types`; el transpilador emite ahora la coerción explícita
  a `Rc<dyn Fn(…) -> …>`.

## 1.11.0 — 2026-09-08

- **`@derive(Clone)`** (M221, ray-sublime #14): `clone(self) -> Self` con copia superficial para
  structs y enums no genéricos (los campos por valor se copian, los de referencia se comparten);
  en los tres motores y en el selfhost.
- **`return e` como expresión** (M220, ray-sublime #13): `Option.None => return code,` en un brazo
  de `match` o `else { return 99 }` como cola; diverge y cede el tipo al resto. Azúcar de
  `{ return e; }` en los dos parsers (Rust y selfhost); `ray fmt` lo conserva.
- **`json.parse_relaxed`** (M218, ray-sublime #5): comentarios `//` `/* */` y comas finales — el
  dialecto de `tsconfig.json`, `.vscode/*.json` y `.sublime-settings`; `parse` sigue estricto.
- **`std/zip`** (M219, ray-sublime #4/#21): lectura de archivos ZIP en raylang puro sobre
  `std/inflate` — `open`, `entries`, `find`, `read`, `read_entry`; STORE y DEFLATE con CRC-32.
- **Herramientas y mensajes** (M217, ray-sublime #7–#11, #20, #22–#24, #29, #31, #33): `ray check`
  (alias de `build`) y "unknown subcommand" en vez de "could not read module"; `ray doc std/ui` y
  `ray doc ui.MenuItem` desde el CLI; headless de `std/ui` con `RAY_UI_TRACE=1` y
  `RAY_UI_EXIT_AFTER_MS=N`; `RAYLANG_MAX_DEPTH=N` y el límite en el mensaje de desbordamiento;
  `fn u32(…)` dice que el nombre es un tipo primitivo; el error de tipos de una función de módulo
  que tapa un builtin señala `builtin.f(…)`; REFERENCE con el coste de `s[i]`, qué quita `trim`,
  `b[i]` O(1) y las formas canónicas de `ray fmt`; "formatear al final" en `docs/mcp.md` y `llms.txt`.
- **`fs.remove_all`, `fs.temp_dir`, `fs.make_temp_dir`** (M216, ray-sublime #26): borrado recursivo
  y directorios temporales únicos, en los tres motores — lo que toda suite que toca el disco
  escribía a mano.
- **`sort_by(xs, less)` y `sort_by_key(xs, key)`** (M215, ray-sublime #18): orden por comparador o
  por clave, estables, en el prelude (idénticos en VM, intérprete y nativo).
- **`out.push(Option.None)` infiere del contenedor** (M214, ray-sublime #17): el argumento de una
  llamada genérica toma como tipo esperado el parámetro ya fijado por los anteriores (`push`,
  `contains`, `insert`, `send`, funciones de usuario); antes pedía una variable anotada.
- **`impl Ord` de usuario + `sort` ya compila en nativo** (M212, ray-sublime #27): el transpilador
  emite `PartialEq`/`Eq`/`PartialOrd`/`Ord` de Rust para el struct o enum delegando en su `less`;
  antes corría en la VM y el binario nativo fallaba con `E0277`.
- **`std/regex` rechaza lo que no implementa** (M211, ray-sublime #1–#3): look-around, grupos
  atómicos, flags en línea, `\p{…}`, backreferences, `\G`/`\A`/`\z`, `\h`, posesivos, clases
  POSIX y `&&` devuelven `Err` con nombre en `compile` — antes "compilaban" y reventaban (ICE) en
  la primera búsqueda, o casaban el carácter literal en silencio. Y un pánico en un hilo del
  scheduler ya no cuelga el proceso: sale como ICE con código 101.
- **`ui.open_with(title, url, WindowOptions)`** (M210, feedback 27 de ray-remote): tamaño mínimo,
  `resizable`, `center` y `autosave` (el sistema recuerda tamaño y posición en macOS); `ui.options(w, h)`
  da los defaults de `open`. Mínimo y `resizable` en los tres backends.
- **`[app.plist]` y permiso de red local** (M209, feedback 26 de ray-remote): claves extra del
  `Info.plist` desde el ray.toml (cadena o bool), y `NSLocalNetworkUsageDescription` por defecto
  cuando el programa importa `std/net`, `std/udp` o `net` — sin ella macOS denegaba en silencio y
  el `connect` fallaba con "No route to host".
- **`ray bundle` estricto** (M208, feedback 25 de ray-remote): un flag desconocido es error (antes
  `--bogus` o `--native` hacían un bundle normal en silencio), `--help` imprime el uso sin compilar
  (antes compilaba 17 s en release), y `[app] name`, `icon` e `id` del ray.toml alimentan el
  bundle (los flags los sobrescriben).

## 1.10.0 — 2026-09-07

- **`net.set_keepalive(h, on)`** (M207, feedback de ray-remote): `SO_KEEPALIVE` en TCP y TLS, en
  los tres motores; un túnel ocioso sobre una red caída ya no se queda en `recv` para siempre.
- **UFCS dirigido por el tipo del receptor** (M206, SPEC §6.3 paso 5): `c.set_encodings(x)?` con
  `c: proto.Conn` resuelve a `proto.set_encodings(c, x)` con solo `import rfb/proto;`, y los
  builders encadenan (`json.obj().field("host", h).field("port", p)`). Solo funciones `pub` del
  módulo que declara el struct/enum, con el tipo como primer parámetro; una función libre en el
  ámbito sigue ganando. Compatible hacia atrás: solo entra donde antes había error.

## 1.9.0 — 2026-09-07

- **Detalles** (M205, feedback 24 de ray-remote): `ray test <filtro>` sin resultados aclara que el
  filtro es por nombre de prueba, no de archivo; `(x >> b) & 1 == 1` explica la precedencia y
  sugiere `(a & b) == c`; el MANUAL trae el patrón de hablar con el sistema por `std/process`
  (`security`, `pbcopy`, `open`) sin FFI.
- **Los brazos de un `match` se infieren entre sí** (M204, feedback 18 de ray-remote):
  `Result.Ok(_) => f(), Result.Err(e) => Result.Err(e)` ya no exige anotar el `let`; el brazo que
  no determina sus parámetros de tipo toma el tipo de los demás, vaya antes o después.
- **`net.set_nodelay(h, on)`** (M203, feedback 23 de ray-remote): `TCP_NODELAY` en TCP y TLS, en
  los tres motores; sin Nagle un cliente interactivo ya no espera hasta 40 ms por cada escritura
  pequeña.
- **`ray_doc` resuelve tipos** (M202, feedback 21 de ray-remote): `ui.MenuItem` muestra
  `struct MenuItem { tag: string, title: string, shortcut: string }` con su `///`, y un enum sus
  variantes; el listado de un módulo trae los tipos con su forma y recuerda que UFCS no alcanza a
  los nombres calificados (feedback 20).
- **`ray fmt` conserva `if let`** (M201, feedback 22 de ray-remote): el parser lo desazucara a
  `match` y el formateador lo reescribía; ahora reemite `if let … { } [else …]` tal cual. Y las
  firmas se miden como la línea que sale (sangría + ` {`): una de 99 columnas ya no sale a 101.
- **`ray test` chequea también la entrada del proyecto** (M200, feedback 17 de ray-remote): toda
  suite se compila aunque no tenga `@test`, así que un `src/main.ray` con un error de tipos ya no
  pasa en verde (sale 65 con el veredicto "N suite(s) failed to compile").

## 1.8.0 — 2026-09-07

- **Documentación en inglés** (M197): `README.en.md`, `REFERENCE.en.md` y `docs/mcp.en.md`, con
  selector de idioma en cada par y una guarda de CI (`tests/docs_i18n.rs`) que detecta cuando el
  original cambia sin revisar la traducción (marcador `<!-- sync: sha256:… -->`; se refresca con
  `tools/docs_sync.py --update`). El MCP sirve `raylang://reference.md` en inglés.
- **`ray serve [dir] [--host H] [--port N]`** (M199): servidor de archivos estáticos para
  previsualizar (`_site/`, `playground/`, la salida de `ray doc`), escrito en raylang y embebido en
  el binario: `index.html` por directorio, MIME por extensión, `Cache-Control: no-store`, sin `..`.
  Sustituye a `python3 -m http.server` en el Makefile y en las guías.
- **Sitio bilingüe** (M198): `raylang.dev/en/` con la portada, los benchmarks y la especificación
  en inglés, generados desde los mismos templates; selector ES/EN en la navegación, `hreflang`
  alternos y el playground incrustado con su interfaz en inglés (`?lang=en`).
- **Guía de arranque** `docs/getting-started.md` (+ `docs/getting-started.en.md`): instalar, un
  proyecto, el lenguaje en quince minutos, concurrencia, un servidor web y las herramientas; todos
  los ejemplos se ejecutan tal cual.

## 1.7.0 — 2026-09-06

- **`ui.open` en Windows espera hasta 60 s por la ventana** (antes 15): crear el entorno de
  WebView2 en una máquina cargada superaba el plazo y fallaba con "the main thread did not respond".

- **Un módulo puede definir funciones con nombre de builtin** (M196, DESIGN §188; feedback de
  `ray-remote`): `pub fn close(c: Conn)` en `proto.ray` se consume como `proto.close(c)`, y dentro
  del módulo el builtin sigue alcanzable por el pseudo-módulo `builtin` (`builtin.close(c.sock)`).
  Un módulo chequeado suelto (`ray build proto.ray`, el LSP) ya no dispara "cannot be redefined"; la
  entrada sigue sin poder redefinir builtins, y `from M import close;` sin alias es error con
  mensaje (el builtin ganaría en silencio).

- **`std/bigint`** (M195, DESIGN §187; feedback de `ray-remote`): enteros grandes sin signo sobre
  `bytes` big-endian, con la aritmética en el runtime (`num-bigint`, feature `bigint`; `--without
  bigint` en el nativo): `modpow`, `modinv`, `add/sub/mul/div/rem/gcd/shl/shr/cmp`, `from_hex`/
  `to_hex`/`from_int`/`to_int`/`bit_len`. Una `modpow` de 4096 bits pasa de ~5 s (raylang puro) a
  milisegundos: es lo que separa "puede hablar Diffie-Hellman clásico, RSA o JWT RS256" de "puede,
  pero se nota". No es de tiempo constante (documentado en SECURITY.md).

- **`std/crypto/md5`, `std/crypto/aes`, `std/crypto/des`** (M194, DESIGN §186; feedback de
  `ray-remote`): criptografía LEGADA en raylang puro para hablar con protocolos que la exigen —
  MD5 (RFC 1321); AES-128/192/256 en ECB y CBC con descifrado (FIPS-197, SP 800-38A); DES y 3DES en
  ECB y CBC (FIPS 46-3, SP 800-67). Documentada como "no para diseñar" (sin tiempo constante;
  `std/crypto` con `ring` sigue siendo la de producción). Portada del cliente RFB y completada; las
  ~900 líneas de `src/crypto/` de la app se reducen a su `bignum.ray`.
- **`std/inflate` incremental** (M193, DESIGN §185; feedback de `ray-remote`): `zlib_stream()` /
  `inflate_stream()` + `stream_push(z, chunk) -> Result<bytes, string>` descomprimen un stream que
  dura toda la sesión — cada `push` devuelve lo que produjeron los bloques completados, la ventana
  LZ77 sobrevive entre llamadas y la entrada puede cortarse en cualquier octeto. Es lo que exigen
  los encodings ZRLE/Zlib/Tight de RFB y el `permessage-deflate` de WebSocket (un flush de
  sincronización por mensaje = un mensaje por `push`). raylang puro, cero runtime nuevo.

- **Literales enteros con sufijo y literales amplios `u64`** (M192, DESIGN §184, SPEC §3/§5;
  feedback de `ray-remote`): `255u8`, `0xFFu32`, `7u64` tienen su tipo sin contexto; un literal que
  no cabe en `int` pero sí en `u64` (`0xFFFFFFFFFFFFFFFF`, las tablas de SHA-512/DES copiadas del
  estándar) es `u64` sin anotar (antes: "integer out of range"). `ray fmt` los reemite tal cual.
- **La cuenta de un desplazamiento es `int`** (M192): `v << n` con `v: u32, n: int` ya no exige
  `as u32`; la cuenta envuelve como antes. Arreglado de paso un ICE latente: el tipo esperado de
  un binario dejaba coercionado un literal aunque el otro lado fallara.
- **`from` es palabra clave contextual** (M192): solo en la cabecera de `from M import …;`; como
  parámetro o variable es un identificador (`fn slice(bits, from, to)`). Sustituye el mensaje de
  M188.

- **`break` y `continue`** (M191, DESIGN §183, SPEC §5; feedback de `ray-remote`, decisión del
  usuario): sentencias sin valor que salen del `while`/`for` más interno o pasan a su siguiente
  iteración. Válidas solo dentro de un bucle de la misma función (una función anónima corta el
  ámbito) y en la espina de sentencias del cuerpo (ramas de `if`, brazos de `match`, bloques,
  valores de `let`/asignación/`return`); dentro de un argumento, operando, literal o índice es
  error de tipos con mensaje propio. Divergen (`Option.None => { break; }` cede el tipo). Los tres
  motores, el selfhost, `ray fmt`, el LSP y los editores. El MANUAL §4 pasa de "Salir temprano sin
  `break`" a "Salir temprano" y conserva los patrones (extraer a función, iteradores) como consejo.
- **Cerrar un canal acotado con un emisor bloqueado ya no es error: el emisor despierta y su
  `send` falla** (M190, DESIGN §182; feedback de `ray-remote`). Antes `close` reventaba con "close
  on a channel with a blocked sender", y "acotado" y "se cierra para terminar" eran incompatibles.
  Ahora `close` despierta a receptores (`None`) y a emisores ("send on a closed channel" en SU
  fibra, recuperable con `try_call`/`try_join`). VM y binario nativo.
- **`try_send(ch, v) -> bool`** (M190): envía sin bloquear ni fallar — `true` si entregó o
  encoló, `false` si el canal está cerrado o lleno. Simétrico de `try_recv`.
- **`ray_doc`/hover conocen `Channel.new`, `Channel.bounded` y `Map.new`** (M190): antes negaban el
  símbolo. La SPEC y el MANUAL dejan de citar `channel()`/`channel(n)`, que no existían.
- **Documentación** (M190): el MANUAL dice en negrita que lo que `spawn` captura se copia (entre
  fibras solo se comparten canales y handles); REFERENCE anota que `+` sobre `bytes` es lineal y
  `[int]`+`bytes_of` octeto a octeto no.
- **`ray fmt` ya no desprende los comentarios ni deja líneas de 300 columnas** (M189, DESIGN §181;
  feedback de `ray-remote`): (1) un comentario trailing en la línea de un operando (`&& f(x)  // …`)
  o de un elemento de una lista repartida vuelve con su operando/elemento — y una expresión cuyas
  líneas interiores llevan comentarios se mantiene repartida aunque cupiera en una; (2) las cadenas
  de `&&`/`||` y las concatenaciones de strings que no caben se reparten un operando por línea, con
  el operador abriendo la línea; (3) una cadena `if … { a } else if … { b } …` que no cabe se expande
  entera, y la condición se mide (antes se partía su primera llamada, `if (f(\n a,\n b\n))`, y no
  convergía); (4) los **paréntesis del usuario se conservan** aunque la precedencia los haga
  redundantes (`(n0 * x) % base()` documenta la intención). 65 archivos `.ray` del repo cambian de
  forma con esto (solo formato; comportamiento idéntico).
- **`ray test` ya no dice "all passed" cuando no ha corrido nada** (M188, DESIGN §180; feedback
  de `ray-remote`): con una suite que no compila, el veredicto es
  `result: no test ran — 1 suite(s) failed to compile ✗` (o `N test(s) ran, M failed; K suite(s)
  failed to compile ✗` si otras sí corrieron); `0 test(s) found` sin tick cuando no hay pruebas.
  El código de salida no cambia (65).
- **`ray run -- args`** (M188): `--` separa los argumentos del programa, como en cargo/npm/go —
  `ray run -- a b` corre la entrada del proyecto con `a b`; `ray run prog.ray -- a b` también. Solo
  se consume el primer `--` (antes era "could not read module '--'").
- **Dos mensajes que apuntaban mal** (M188): `!` sobre un entero añade `(for a bitwise NOT use
  '~')`; `from` en posición de nombre dice `but 'from' is a reserved word` en vez de solo
  "expected a parameter name".

## 1.6.4 — 2026-09-04

- **`ray upgrade` avisa cuando corre emulado** (M187, DESIGN §179): mantiene la arquitectura al
  actualizar —actualiza lo instalado, no lo sustituye—, pero si el proceso corre en una arquitectura
  distinta a la de la máquina y esa arquitectura tiene build publicada (Windows ARM64 ejecutando la
  x86_64), lo dice y da el comando de reinstalación. También con `--check`.
- **`ray build --native` produce un `.exe` en Windows** (M186, DESIGN §178): el binario se escribía
  sin extensión y el Explorador ofrecía "elegir con qué abrir" en vez de ejecutarlo. En un target
  Windows el artefacto acaba siempre en `.exe` (o `.lib` con `--lib`), tanto si el nombre lo elige
  ray como si lo pide `-o`; cruzar a Windows desde macOS o Linux también lo produce.

## 1.6.3 — 2026-09-04

- **Binario nativo de Windows ARM64** (M185, DESIGN §177): la release publica
  `raylang-aarch64-pc-windows-msvc.zip`, compilado en un runner nativo `windows-11-arm` y probado
  con el humo de `install.ps1` contra el zip recién subido. `install.ps1` elige la arquitectura por
  la del SISTEMA (y repliega a la x86_64 con aviso si se fija a mano una versión sin build ARM64) y
  `ray upgrade` deja de decir "not supported" en Windows ARM64.

## 1.6.2 — 2026-09-04

- **El target de un build nativo lo dice `rustc`, no la arquitectura del binario `ray`** (M184,
  DESIGN §176): un `ray.exe` x86_64 corriendo emulado en Windows ARM64 se creía en
  `x86_64-pc-windows-msvc` mientras rustc compilaba para `aarch64-pc-windows-msvc` — la
  comprobación previa de clang (M183) no disparaba y el build moría minutos después dentro del
  build script de `ring`. El triple sale ahora de `rustc -vV`; el respaldo sin rustc usa la
  arquitectura de la **máquina**, no la del proceso (afecta también a la búsqueda de las
  herramientas de MSVC y a la toolchain privada). `ray toolchain status` imprime el triple.
- **Si clang está instalado pero fuera del PATH, el build lo usa igual** (M184): `ray build
  --native` lo añade al PATH del cargo hijo (al final, sin tapar nada del usuario) en vez de
  fallar — como rustc hace con `link.exe`. Bloquea solo si LLVM no está.
- **Un fallo de compilación nativa por una herramienta ausente dice el remedio al final** (M184):
  la salida de cargo se retransmite en vivo y se traduce el `failed to find tool "..."` /
  `linker not found` a la acción concreta, en vez de dejarlo enterrado en el log.

## 1.6.1 — 2026-09-04

- **`std/ui` en Windows, afinado con una app real** (M183, DESIGN §175): `ui.next_event()` bloqueante ya
  despierta con sockets aparcados (el webserver de la app); `save_file`/`pick_folder` abren el diálogo
  correcto y modal de la ventana; los `shortcut` de `MenuItem` son aceleradores `Ctrl+X` reales y los
  menús van sin la columna de check.
- **`ray bundle`/`ray build --native` en Windows**: la puerta de fibras es la misma en ambos (en ARM64
  ya no intenta compilar corosensei); comprobación previa del compilador de C (y de clang para `ring`
  en ARM64) con el remedio en el mensaje; `ray toolchain status` informa del compilador de C y
  encuentra el linker de MSVC donde lo encuentra rustc.
- **`ray.lock` solo se escribe si cambia** (antes cada `ray run` lo reescribía y git lo marcaba con `autocrlf`).

## 1.6.0 — 2026-09-04

- **Fibras nativas en Windows x86_64** (M182, docs/windows.md 3.6, W7f): `ray build --native` en un
  target Windows x86_64 corre el scheduler M:N de fibras sobre un reactor `WSAPoll` (pipes, consola y
  watch por el pool bloqueante); en ARM64 sigue el hilo-por-tarea (corosensei no tiene backend).
- **FFI nativa en Windows: `extern "m"` ya no enlaza `m.lib`** (M182): la matemática vive en la CRT, que
  ya va enlazada — el `#[link]` de `m` se emite solo fuera de Windows (espejo de M165 en la VM).
- **Nativo hilo-por-tarea en Windows: el plazo de lectura TCP vence como "read timeout"** (M182): el
  `WSAETIMEDOUT` de Winsock se mapea al error estable de la VM, como ya hacía UDP.
- **`fs.watch` y el watcher de `ray dev` en Windows** (M181, docs/windows.md 3.2, W7e): eventos de
  kernel por `ReadDirectoryChangesW` (notify) con un puente por cola compartida; `ray dev` deja el
  sondeo de mtimes y `ray build --native` ya no excluye `watch` en Windows.
- **`ray bundle` en Windows** (M180, docs/windows.md 3.8, W7d): directorio con `<name>.exe` (subsistema
  WINDOWS — sin consola al doble clic —, icono y VERSIONINFO embebidos, sin crates ni `rc.exe`) y el
  acceso directo `<name>.lnk`; el arco de escritorio de Windows queda cerrado.
- **`std/ui` abre ventanas reales en Windows** (M179, docs/windows.md 3.8, W7c): Win32 + WebView2
  (crates `webview2-com` y `windows`, solo en Windows), menús, diálogos y el puente IPC del framework
  — el contrato de `std/ui` en macOS, Linux y Windows.
- **`std/audio` en Windows** (M178, docs/windows.md 3.8, W7b): salida PCM por WASAPI en modo
  compartido, COM a mano como los demás backends (sin crates); `audio.write` bloquea el hilo con el
  búfer lleno (pipe anónimo de Windows); `drain` y `played_ms` iguales. El gate de `ray build
  --native` queda vacío en Windows: todos los subsistemas compilan.
- **`std/ui` compila en Windows y el headless funciona ahí** (M177, docs/windows.md 3.8, W7 paso
  S): la cola de eventos ya no exige self-pipe; `RAY_UI_BACKEND=headless` sirve para pruebas y CI
  en Windows, una ventana real devuelve el `Err` de plataforma (VM y nativo), `ray build --native`
  deja de rechazar los programas que importan `std/ui`, y `ui.next_event_timeout` vence también
  sin poller (el scheduler solo despierta la espera de UI con un evento en cola).
- **Dos huecos pequeños de Windows** (M176): el LSP emite URIs `file:///C:/…` con barras hacia
  delante (VS Code no casaba `file://C:…` con su propio documento) y acepta la forma
  `file:///c%3A/…`; y el lexer ignora un BOM UTF-8 inicial (los archivos guardados por PowerShell 5 o
  el Bloc de notas clásico ya no fallan con "unexpected character" en 1:1; SPEC §1).
- **`std/process` en Windows** (M175, docs/windows.md 3.5, W6): `run`/`cmd`/`stream`/`stdin_pipe`
  funcionan en VM, intérprete y binario nativo — Job Object por hijo (los nietos mueren con el grupo),
  escalera `CTRL_BREAK` → `TerminateJobObject` en el timeout y en `kill`, `Exit.Signal` mapeado
  (9/15/2). El gate de `ray build --native` deja de rechazar `std/process`. Nuevo `.gitattributes`:
  checkout LF en todas las plataformas (adiós al CRLF de fixtures y ejemplos en Windows).
- **Poller de red real en Windows** (M174, docs/windows.md 3.6, W5): `WSAPoll` como backend de
  `src/poll.rs` — las fibras de red esperan en el poller en vez del busy-poll de 1 ms (menos CPU,
  mejor p99) y los `read_timeout` de sockets por fin vencen; el handshake TLS espera por el poller.
  `sleep_ms` usa un *waitable timer* de alta resolución: `time.sleep(1)` tarda ~1,5 ms en vez de
  ~15 (el tick del planificador). UDP sin el
  reset 10054 de Winsock (`SIO_UDP_CONNRESET`).
- **`std/term` y `std/io` de verdad en Windows** (M173, docs/windows.md 3.3–3.4, W4): `is_tty`,
  `size` y el modo crudo (`raw`, `read_key`, `read_hidden`, `capabilities`) por la Console API —
  antes `is_tty` era `false` siempre y `raw` un `Err`—, y stdin que no bloquea la VM: `io.read`
  aparca solo la fibra, `read_timeout` respeta el plazo (la disponibilidad se consulta de verdad
  en consola y pipes; la lectura es cruda, `ReadConsoleW` en UTF-8). VM y binario nativo. De
  paso, `ray build --native` en Windows ya no rechaza un programa solo por importar `std/fs`
  (`watch` se excluye solo y `fs.watch` devuelve el `Err` de la VM), y la salida del CLI a un
  pipe cerrado sale con 141 en silencio también en Windows.
- **`ray dev` de verdad en Windows** (M172, docs/windows.md 3.2, W3): el reinicio pide un cierre
  ordenado al programa (`CTRL_BREAK` al grupo del hijo; `serve_graceful` drena sus peticiones en
  vuelo, como con SIGTERM en unix) y escala a la terminación forzada a los 3 s; un Job Object
  mata al programa si el supervisor muere de cualquier forma (antes, matar `ray dev` dejaba al
  servidor vivo reteniendo el puerto); y `--port`/`--listen` retienen el socket entre reinicios
  (handle heredable) en vez de ignorarse. `ray test --watch` comparte la mejora. Nuevo
  `src/dev_host.rs` con las dos variantes; `tests/dev_cli.rs` corre en las tres plataformas.

## 1.5.2 — 2026-09-03

- **Los servidores funcionan en Windows** (M170, docs/windows.md 3.6): toda espera de red sin
  poller (accept, read, write parcial) colgaba para siempre — el scheduler tomaba por "durmiente"
  a la fibra aparcada sin fd y nunca la reintentaba. Un servidor TCP se quedaba mudo en el primer
  `accept`; `webserver`, `http.fetch` contra localhost y el par cliente/servidor del censo,
  igual. Ahora esas esperas caen al busy-poll cooperativo de 1 ms. Y la segunda mitad del mismo
  bug: las operaciones de socket clonan el socket (`try_clone`) y en Windows el clon nace
  BLOQUEANTE (`WSADuplicateSocket` no hereda el modo; en unix el fd duplicado sí) — el `accept`
  de un listener no bloqueante bloqueaba al único worker. Los clones re-aplican el modo. Test en
  las tres plataformas, con un hilo y en multicore.
- **`ray build --native` en un equipo sin Rust** (M171, IDEAS §85): `ray toolchain install`
  instala una toolchain de Rust privada bajo `~/.ray/toolchain` (rustup perfil `minimal`, sin
  tocar el Rust del usuario ni su PATH) y el vendor de dependencias de `ray-runtime` que cada
  release publica (`ray-runtime-vendor.tar.gz`), de modo que el primer build nativo no necesita
  red. El build resuelve `cargo`/`rustc` en orden `RAY_CARGO`/`RAY_RUSTC` → PATH → privada, y
  cuando faltan lo dice con la pista de instalación en vez de "is it on PATH?". `ray toolchain
  status` muestra qué usaría el build, el linker del sistema y el vendor. El enlazador del
  sistema (Xcode CLT / build-essential / MSVC Build Tools) sigue siendo del usuario, y el mensaje
  lo dice.

- **`ray build --native` es honesto en Windows** (M169, docs/windows.md W2): un programa que usa
  `std/process`, `fs.watch`, `std/audio` o `std/ui` ya no llega a `rustc` (sus módulos del runtime
  son unix y el usuario veía un backtrace de compilación): el build se rechaza antes de generar
  nada, con el mismo mensaje que la VM da en runtime y exit 69. Y `ray publish --sign` encuentra
  la clave en `%USERPROFILE%\.ray\publish.key` (antes solo miraba `HOME`).

- **`signals()` funciona en Windows** (M168, docs/windows.md W1): Ctrl-C y Ctrl-Break llegan
  como `2`, y el cierre de la ventana, el logoff y el apagado como `15`, vía el handler de
  control de la consola; el handler retiene su hilo unos segundos ante el cierre para que el
  programa drene. Con ello `webserver.serve_graceful` y `web.listen_graceful` arrancan en
  Windows (el fallo de la app `store`). Igual en la VM y en el binario nativo, cuyo runtime de
  señales ya compila en Windows; y `ray build --native` en un host Windows apaga las fibras
  solo (antes solo lo hacía con `--target`). SIGWINCH (28) queda para el arco de terminal.

## 1.5.1 — 2026-09-02

- **Las dependencias resuelven en Windows** (M166): `ray run` fallaba con "the dependency 'net'
  does not match 'ray.lock' … (possible tampering)" porque git, con `core.autocrlf=true`,
  reescribía los archivos a CRLF en el checkout y el hash del lock estaba calculado sobre LF.
  Dos capas: los clones fuerzan `core.autocrlf=false`/`core.eol=lf`, y el hash de contenido
  del paquete normaliza `\r\n` a `\n` antes de hashear (los paquetes sin CRLF, todos los
  oficiales, conservan su hash; un `.ray-deps` ya convertido vuelve a verificar sin borrarlo).

- **raylang se instala en Windows** (M165): `install.ps1` (`irm …/install.ps1 | iex`) descarga el
  zip de la release, deja `ray.exe` en `%LOCALAPPDATA%\Programs\raylang\bin` y lo añade al PATH de
  usuario sin administrador; `install.sh` bajo Git Bash delega en él. `ray upgrade` funciona en
  Windows (zip vía el `tar` del sistema; el `.exe` en ejecución se aparta a `.old`). CI gana un job
  `windows-latest` que construye, corre la VM y ejecuta el instalador real contra la última release,
  y `release.yml` prueba el instalador contra el zip recién subido. `PRODUCTION.md` documenta qué
  funciona y qué no en Windows.

## 1.5.0 — 2026-09-02

- **`image.encode_png`** (M164, pedido del juego 1942): el camino inverso de `decode_png` —
  un `Image` RGBA8 se escribe como PNG (8 bits, sin entrelazado) en raylang puro sobre
  `std/deflate`; generar sprites o guardar capturas ya no necesita Python. Round-trip exacto
  con `decode_png` y validado contra el zlib de Python como oráculo externo.

- **Dos arreglos del ciclo edit-build-run** (M163): `ray build --native -o out` ya no
  sobrescribe el binario in-place (en macOS eso invalidaba la firma ad-hoc y el binario nuevo
  moría con SIGKILL al arrancar): compila a `out.tmp` y renombra, así que un build fallido deja
  el binario anterior intacto. Y bajo `ray dev --port`, el listener que el programa adopta del
  supervisor vuelve a llevar `FD_CLOEXEC`: los procesos que lance con `std/process` ya no heredan
  el socket de escucha (un nieto vivo habría retenido el puerto tras un reinicio).

- **El repo queda listo para contribuidores** (M162, §82.3): `CONTRIBUTING.md` (quick start,
  tests dirigidos, flujo SPEC-first, la política bilingüe y la byte-identidad de los 3
  motores, todo en inglés), `CODE_OF_CONDUCT.md` (Covenant 2.1), `CODEOWNERS`, plantillas de
  issues (el bug report pide el programa mínimo y los 3 motores) y de PR en inglés;
  protección de `main` (PR + CI verde requeridos, con bypass de admin) y el workflow gemelo
  no-op para que los PRs solo-docs no queden colgados por los checks requeridos.

- **Sprites en el terminal** (M161, §83 — pedido del juego 1942): `std/term` habla el
  **protocolo kitty graphics** (kitty, Ghostty, WezTerm): `draw_image`/`draw_png` dibujan una
  imagen en una celda, `transmit_image` + `place_image` es el patrón de juego (subir el
  sprite una vez, colocarlo por frame en ~30 octetos, con escalado a celdas), y
  `clear_image`/`clear_images` limpian. Todo raylang puro — cero builtins. Y
  `capabilities().kitty_graphics` pasa de heurística de entorno a **sonda APC real** al
  propio terminal (bajo tmux responde `false`, que es la verdad: ahí no se puede dibujar).
  Demo: `ray run examples/term/sprite.ray`.

- **Android afina** (M160): `ray bundle --android --icon icon.png` genera el icono del
  launcher multi-densidad (`mipmap-*/ic_launcher.png`, vía sips; el manifest solo lo declara
  con los PNG logrados — nunca un proyecto que no compila), y la **firma de release** va por
  `keystore.properties` en la raíz del proyecto generado (condicional — sin él, el debug
  keystore sigue mandando; cero secretos en ray.toml): `keytool` + el properties +
  `gradle assembleRelease` → APK firmado. El keystore y el properties se **preservan** al
  regenerar el proyecto.
- **El puente IPC se endurece** (M159): la cola de eventos gana una **cota dura** (65536; al
  llenarse cae el `"message"` más viejo — nunca un `"closed"` — con aviso en stderr), solo el
  **main frame** puede hablar con el programa en macOS/iOS (un iframe de terceros ya no
  alcanza el puente ni con `postMessage` a mano; en Linux/Android el shim sigue siendo
  main-frame-only pero el handler no discrimina — nota de seguridad en el manual), y
  **`ui.split_events() -> (messages, other)`** parte el stream en dos canales — los
  `"message"` por uno, el resto por el otro — para consumirlos con `recv`/`select` sin
  filtrar a mano.

- **std/audio v2** (M158, §79b): `open_latency(rate, channels, latency_ms)` — el hint de
  latencia dimensiona anillo, buffers del dispositivo y chunk del alimentador (un juego
  rítmico pide 20-50 ms; una radio tolera 200-1000) — y **`played_ms(h)`**: la posición REAL
  de reproducción según el backend (AudioQueueGetCurrentTime / snd_pcm_delay /
  AAudioStream_getFramesRead), para sincronizar visuales con el audio. Y **Android gana
  audio**: backend **AAudio** por dlopen (≤50 ms pide el modo LOW_LATENCY) — `ray bundle
  --android` ya no excluye `audio`. Validado en dispositivo real de macOS (posición real por
  detrás de lo escrito) y batería de 3 motores sobre el sumidero de tiempo real.

- **El puente IPC gana payload JSON y petición-con-respuesta** (M157): `window.ray.send(v)`
  acepta no-strings (viajan como su JSON — parsear con `std/json`), y
  `window.ray.request(v)` devuelve una **Promise** que el programa resuelve con
  `ui.as_request(e)` + `ui.reply(window, id, valor)`. Cero maquinaria nativa nueva: el sobre
  viaja por el canal de mensajes existente y la respuesta por el `eval_js` fire-and-forget —
  el mismo contrato en macOS, Linux, iOS y Android (los 3 shims actualizados). Verificado el
  ciclo real en una ventana de macOS.

- **raylang corre en Android** (M156 fase 3 — §80b COMPLETO): `ray bundle --android` genera el
  proyecto Gradle (shell Java + WebView + el programa como `libray_app.so` con los símbolos
  JNI dentro). Validado en el emulador: webserver embebido sirviendo la UI, `window.ray.send`
  → evento `"message"` → `eval_js` de vuelta (el puente IPC completo), stdout en logcat (tag
  `ray`). `--android-abi arm64|x86_64|all` con preservación; `[android] application_id`;
  mismas exclusiones que iOS (process/audio). El MISMO fuente que escritorio/iOS.

- **El programa raylang compila a `.so` de Android** (M156 fase 2): `ray build --native --lib
  --target aarch64-linux-android` emite un **cdylib** con los símbolos JNI dentro
  (`JNI_OnLoad`, `Java_org_raylang_shell_RayBridge_*`) — el puente vive en el runtime (vtable
  JNI a mano, cero deps; MUTF-8 para los strings; stdout/stderr → logcat con tag `ray`). El
  build localiza el NDK solo (sin `cargo-ndk`) y alinea a 16KB (Android 15+). Verificado:
  `.so` arm64 de ~700KB con todos los símbolos en la tabla dinámica.

- **El runtime es Android-ready** (M156 fase 1): Android es unix pero no "linux" — nueve
  sitios con `cfg(target_os = "linux")` cuyo brazo contrario asumía Darwin quedaron en
  `any(linux, android)`; tres eran bugs latentes reales (el símbolo `__error` inexistente en
  bionic = error de link, y el RLIMIT emitido que en bionic habría subido el límite de
  PROCESOS en vez del de fds). Verificado: `ray-runtime` entero compila a
  `aarch64-linux-android` con todas las features (fibras epoll, tls, sqlite, shell).

- `ray bundle --ios` gana **`--ios-target device|sim|both`** (both por defecto): iterando
  contra un solo destino, el otro build (~15-20 s) sobra — y el `.a` del lado no construido
  se **preserva** del proyecto anterior (como la firma). El log además nombra cada build
  (`[bundle] device (aarch64-apple-ios)…`) — parecían un doble accidental.

- **El panel About nativo es personalizable** (M155): `ui.set_about(name, version,
  description, copyright)` llena el panel estándar de macOS que abre el item
  `"role:about"` — nombre en negrita, línea "Version …", descripción (como créditos, al
  estilo del Finder) y copyright; `""` omite un campo. Y en el `.app` de `ray bundle`,
  `[app] copyright = "…"` del ray.toml se escribe en el Info.plist (el panel lo muestra
  sin código). Declarado en ray_doc/REFERENCE/MANUAL — visible desde el MCP.

- **`web.state` — estado de aplicación compartido entre handlers** (M154, raydesk #8): el
  gemelo de `sessions` sin cookies — `state(path)` (persiste bajo `ray dev`, memoria pura en
  producción) o `state_memory()`, con `state_get/put/delete` y **`state_incr` atómico**. La
  base: `std/kv` gana `incr(key, delta)` y `set_if(key, expected, new)` (CAS) en `StoreOps` —
  sobre el `SharedStore` el read-modify-write corre ENTERO en la fibra dueña del actor
  (asertado: N incrementos concurrentes suman exacto N). El MANUAL §15 gana la receta del
  patrón actor que la referencia prometía. `web` sube a 0.3.0.

- **La tupla (o cualquier literal) en cola tras un `if`/`while`/`match` de sentencia ya
  funciona** (M153, SPEC §5): en posición de sentencia una forma-con-bloque termina en su
  `}` — `if (c) { … }` seguido de `(a, b)` es el `if` como sentencia y la tupla como valor
  del bloque, no una llamada. Muere el `return` defensivo del gotcha §55. En posición de
  expresión nada cambia (`let x = if (c) { f } else { g }(1);` sigue siendo llamada), y un
  `?`/`.` colgando de una forma-de-sentencia da un error dirigido ("wrap the expression in
  parentheses or bind it with 'let'").

- **El puente IPC llega a Linux y al iPhone** (M152 parte 2): el webview GTK se crea con un
  user content manager (shim + handler `"ray"`; con WebKitGTK sin los símbolos — <2.22 — la
  ventana nace sin puente, jamás falla `ui.open`), y el shell iOS instala el mismo puente en
  cada conexión de escena (`window` = 0 ahí: el shell no conoce el handle). Mismo contrato en
  las tres plataformas.

- **Puente IPC JS→raylang en `std/ui`** (M152, raydesk §81.1): cada webview trae
  `window.ray.send(text)` — el texto llega como evento
  `kind == "message"` (`tag` = texto, `window` = handle de la ventana) por el mismo stream de
  `next_event()`/`events()`; con `eval_js` de vuelta, una app chica ya no necesita webserver.
  Solo strings (otros tipos se ignoran; NULs eliminados); la vía de bajo nivel es
  `window.webkit.messageHandlers.ray.postMessage`. En headless, `RAY_UI_MSG` inyecta un
  mensaje por ventana (batería de 3 motores byte-idéntica). Sin opcodes nuevos: cero cambios
  en VM/intérprete/transpilador.

- **`ui.app_menu(name, items)`** (M151, raydesk #10): el menú de **aplicación** de macOS deja
  de ser intocable — tus items van encima de Hide/Quit (con separador), el tag `"role:about"`
  instala el **About nativo** (panel estándar), y un `name` no vacío re-titula el menú (bajo
  `ray run` salía "ray"; el `.app` ya mostraba su nombre). En Linux — sin menú de app global —
  los items van como menú normal y todos emiten el evento `"menu"` con su tag. Headless: no-op
  `Ok` (paridad de 3 motores en la batería).

- **La firma iOS sobrevive a `ray bundle --ios`** (M151, raydesk #9): declara tu team una vez
  con `[ios] development_team = "…"` en el ray.toml y cada regeneración lo escribe en el
  `App.xcconfig`; sin declararlo, el bundle **preserva** el `DEVELOPMENT_TEAM`/`CODE_SIGN_STYLE`
  que Xcode dejó en el xcconfig anterior (antes cada bundle los borraba y había que reponerlos
  a mano). Además `ray_doc` con un **nombre de módulo a secas** (`"std/kv"` o `"kv"`) lista la
  superficie pública completa — tipos, funciones y métodos de trait con firma — en vez de
  responder "usa module.function".

- **El terminal ya no queda "en escalera"** cuando una app en modo crudo muere por señal:
  `term.raw` arma un handler de `SIGHUP`/`SIGINT`/`SIGTERM` (solo si tenían la disposición por
  defecto — `signals()` manda si tu programa las maneja) que restaura el termios y re-lanza la
  señal, en los tres motores. Era la causa del terminal envenenado tras `ray dev` con una TUI:
  el relanzamiento mata con SIGTERM, `atexit` no corre, y el hijo siguiente guardaba el termios
  crudo como su "original". `ray dev` y `ray test --watch` además reponen su baseline del
  terminal si un hijo murió dejándolo cambiado (cinturón para SIGKILL/crash), y las suites de
  dev/watch corren con stdin nulo (no tocan el terminal del desarrollador y sus asserts de
  mensajes son deterministas con o sin tty).

- El shell iOS de `ray bundle --ios` adopta el ciclo de vida **`UIScene`** (manifest en el
  Info.plist + `SceneDelegate` con el webview y `ray_start`): desaparece el aviso de
  deprecación "`UIScene` lifecycle will soon be required" y la app queda a prueba del assert
  futuro de Apple. Los eventos `lifecycle` (`background`/`foreground`) llegan igual; si iOS
  reconecta la escena, el webview nuevo recarga la última URL de `ui.open` sin re-arrancar el
  programa.

- **Ronda 2 del dogfood raydesk** (M150): `web.listen_on(build, listener)` +
  `webserver.serve_on[_limits]/serve_with_on` — el **split bind/serve**: bindear al puerto 0
  primero (`net.local_port` da el puerto SIN carrera close/re-bind; el backlog acepta desde el
  bind) y servir después — el patrón de apps de escritorio, aplicado a los ejemplos. `ray_doc`
  acepta **`path`** y resuelve símbolos del PROYECTO y de sus paquetes de `.ray-deps`
  (`web.listen` con firma y doc — el agente leía el fuente a mano). REFERENCE: sección del
  paquete `web` en §11 (faltaba entera) y `std/kv` completado (`get_string`/`set_string`).
  **Republicados `net@0.2.0` y `web@0.2.0`** en el registro público (repos espejo + índice):
  `ray add web` entrega por fin `static_embedded`, sesiones, gzip y `listen_on`.

- **iOS** (§80b fase 1, M149): `ray build --native --lib` emite una **librería estática** con
  la entrada C `ray_start()` (el programa corre en su hilo; el shell posee el proceso), y
  `ray bundle --ios` genera el **proyecto Xcode** completo — shell WKWebView en ObjC,
  staticlibs de dispositivo y simulador elegidos por SDK, Info.plist con local networking.
  El MISMO fuente de escritorio corre en el iPhone (`ui.open` entrega la URL al webview del
  shell; ciclo de vida por eventos `lifecycle`). Verificado en el simulador Y en un iPhone
  físico. Android queda diferido (IDEAS §80b).

- **Quick-wins del dogfood raydesk** (un LLM construyendo una app solo con el MCP): la **coma
  final** vale ahora también en llamadas y parámetros de `fn` (consistencia con arrays/structs;
  SPEC §6); `ray_doc` cubre **métodos de trait** de la stdlib (la superficie de `std/kv` era
  invisible); el choque de un tipo de usuario con un builtin genérico lo dice claro (`'Task' is
  a builtin type (Task<T>) and shadows your struct…`); REFERENCE corrige `std/kv` (estilo
  método) y añade `fs.mkdir`.

- **MCP: modo PROYECTO** (la limitación de un-solo-archivo desaparece): `ray_check`/`ray_run`/
  `ray_test` aceptan **`path`** (archivo o directorio) y corren con el proyecto real como
  contexto — módulos propios y `[dependencies]` resuelven como en `ray run`; un directorio
  corre la entrada por defecto / la suite entera. Las instructions y llms.txt enseñan el flujo
  de DESARROLLADOR (proyecto + índice público github.com/ray-language/ray-index + `ray add`),
  no el de snippets; el modo `code` queda para experimentos autocontenidos. Lo estructural
  restante, clasificado en IDEAS §81.

## 1.4.0 — 2026-08-30

- **`std/ui`: menús y diálogos de archivo** (M148, F3 de IDEAS §80): el menú ESTÁNDAR
  (App/Edit) se instala solo — arregla que ⌘C/⌘V/⌘X no funcionaran en los campos de texto del
  webview en macOS (los atajos viajan por el menú) y añade ⌘Q/⌘W. `ui.menu(title, items)`
  declara menús custom cuyos clicks llegan como eventos `"menu"` con su `tag` (`UiEvent` gana
  el campo `tag`); `ui.pick_file()`/`pick_folder()`/`save_file(sugerido)` abren los diálogos
  nativos modales (`Ok(None)` = canceló; en headless los conduce `RAY_UI_PICK`). Linux por el
  mismo dlopen (menubar por-ventana, click-only en v1; chooser nativo exige GTK ≥ 3.20).

- **`std/ui` en Linux** (M147d): backend **GTK3 + WebKitGTK por `dlopen`** en runtime (cero
  headers de build, cero crates — patrón ALSA): mismo contrato que macOS (hilo principal
  capturado, eventos, `closed` exactamente una vez, cierre por el WM incluido). Sin las libs o
  sin display, `ui.open` da `Err` claro en ≤5 s. Nota honesta: validado por compilación y
  headless en CI; la ventana GTK real queda pendiente de un desktop Linux.

- **`ray bundle`** (M147c): empaqueta la app de escritorio — build nativo `--release` con los
  assets embebidos → `.app` en macOS (Info.plist mínimo + icns generado con sips/iconutil +
  codesign ad-hoc best-effort) o directorio + `.desktop` en Linux (Exec absoluto). Avisa si el
  proyecto no embebe assets (un .app lanza con cwd=/). Sin firma/notarización en v1.

- **`std/embed`** (M147): **assets del proyecto** — `[native] embed = ["assets"]` en ray.toml
  define un espacio de nombres idéntico en los tres motores (`read`/`list`; claves con `/`
  relativas a la raíz, orden lexicográfico, sin `..` ni ocultos). En `ray run` se leen en vivo
  del disco; `ray build --native` los hornea en el binario (`--embed dirs` ad-hoc) → binario
  autocontenido que corre desde cualquier cwd. El framework web gana
  `app.static_embedded(prefix, dir)` (ETag de contenido + 304 + Range, byte-idéntico entre
  motores). `ray dev` vigila también los dirs de embed: un cambio en un asset recarga el
  navegador SIN reiniciar el programa (la lectura en dev es en vivo). Y cerrar la VENTANA de
  una app `std/ui` bajo `ray dev` cierra también el modo dev (el contrato de las TUI: salida
  limpia = el usuario cerró la app).

- **`std/ui`** (M146): **ventana + webview** — la primitiva de apps de escritorio (IDEAS §80
  F1): `open(title, url, w, h)` abre una ventana nativa con el webview del SISTEMA cargando la
  URL (el patrón: tu webserver embebido; el IPC JS↔raylang es el framework web), `eval_js`
  (fire-and-forget), eventos con la fibra aparcada (`next_event`/`next_event_timeout`/
  `events() -> Channel<UiEvent>`; v1: `closed`, exactamente uno por ventana), `close(h)` cierra.
  Sin `ui.run()`: el runtime captura el hilo principal solo. macOS (AppKit/WKWebView por objc a
  mano, cero crates); `RAY_UI_BACKEND=headless` para tests/CI en cualquier OS (`ray test` lo usa
  por defecto); `--without ui` lo excluye del nativo. Ejemplo: `examples/web/desktop_window/`.

- **Fix** (`ray build --native`): `--without audio` era rechazado con exit 64 — `audio` faltaba
  en la lista de subsistemas válidos desde M145 aunque el help y los docs lo anunciaban.

- **Docs**: patrón "app de escritorio sin ventana propia" (fase 0 de IDEAS §80) — puerto libre
  del SO + abrir el navegador cuando el servidor ya acepta + salir desde la UI; el framework web
  es el IPC. Sección nueva en el MANUAL (§14) y ejemplo ejecutable `examples/web/desktop/`
  (VM y nativo, verificado end-to-end).

- **Fix** (nativo, hallazgo de raycode): `term.raw` drena el hilo escritor de `print` (M96f)
  antes de tocar el termios — la salida encolada en modo cocido ya no se escribe dentro de la
  siguiente sesión cruda (`\n` sin `\r`: la "escalera" intermitente). Cubre también
  `capabilities` y `read_hidden` (mismo punto único).

- **Fix** (`std/term`/nativo, hallazgo de rallyx): `raw()` es ahora **reentrante** —
  `capabilities()` (o cualquier helper que use raw) dentro de una sesión `term.raw` ya no deja
  el terminal cocinado a mitad (teclas muertas). De paso destapó y arregló una inversión en el
  `io.read_timeout` del binario nativo (M107.2): tras un primer vencimiento, los siguientes
  jamás entregaban el dato.

- **`std/audio`** (M145): salida PCM al dispositivo — `open`/`write`/`drain` + `close(h)`,
  s16le entrelazado; `write` **aparca la fibra** cuando el dispositivo va lleno (la
  contrapresión es el pacing). Backends sin crates: AudioQueue (macOS) y ALSA por dlopen
  (Linux); `RAY_AUDIO_SINK=null` para tests/CI. `--without audio` lo excluye del nativo.

- **`std/image`** (M144): `decode_png` — PNG a **RGBA8** en raylang puro sobre `std/inflate`:
  tipos de color 0/2/3/4/6, profundidades 1/2/4/8/16, paleta + `tRNS`, los cinco filtros, CRC
  por chunk y tope anti-bomba; corrupto/truncado = `Err`. "Cargo un sprite.png" funciona.

- **Terminal gráfico** (`std/term`, M143): `size_px()`/`cell_px()` — el área del terminal y el
  tamaño de una celda en píxeles (`ws_xpixel`/`ws_ypixel`, que ya se leían y se descartaban;
  un terminal que reporta 0 es `None`) — y `capabilities()` (`truecolor`/`colors_256`/`sixel`/
  `kitty_graphics`: entorno + query DA1 respondida por el propio terminal, con parser puro
  `parse_device_attributes`). La base para gráficos sixel/kitty escalados al layout.

- **MCP orientado desde el primer mensaje**: el `initialize` lleva *instructions* (el "system
  prompt" del servidor) que dirigen al modelo a leer `raylang://llms.txt` y el nuevo resource
  `raylang://reference.md` (el catálogo completo de firmas) antes de asumir que una feature
  falta — la stdlib va embebida y una búsqueda de archivos no la encuentra.

- **`ray test --watch`** (M140+M141): el bucle de desarrollo aplicado al runner — re-corre
  **solo las suites cuyo grafo de imports alcanza el archivo cambiado** (ray.toml/borrados/
  desconocidos re-corren todo), con eventos de kernel, debounce y guardados idénticos ignorados;
  un cambio a mitad de corrida la corta y re-corre, pantalla limpia entre corridas en un
  terminal, `q` sale. `ray test` acepta varias suites explícitas (`ray test a.ray b.ray`).

- **`ray dev` por eventos de kernel** (M139): el watcher del modo desarrollo deja el sondeo de
  mtimes (~200 ms de escaneo continuo) y reutiliza la maquinaria de `fs.watch`
  (FSEvents/inotify): reinicio a decenas de ms del guardado y cero coste en reposo, con
  fallback a sondeo en builds `--without watch`. Debounce, confirmación por contenido,
  check-before-restart, socket-activation y live-reload quedan idénticos. Además: con el
  programa terminado, `q` (o Ctrl-D) sale de `ray dev` limpio — útil tras cerrar una TUI con su
  propia tecla — y la línea del live-reload aclara que solo aplica a apps que sirven HTML.
- **Extensión para Zed**: gramática tree-sitter oficial
  ([ray-language/tree-sitter-raylang](https://github.com/ray-language/tree-sitter-raylang),
  validada en CI contra los 284 `.ray` del repo) + extensión
  ([ray-language/zed-raylang](https://github.com/ray-language/zed-raylang)): highlighting,
  outline, indentación y el servidor `ray lsp` cableado; enviada a la galería oficial
  (zed-industries/extensions#7361).
- **El sitio, publicado** (IDEAS §74 fase 3): deploy automático a GitHub Pages en cada push a
  main (`pages.yml`: wasm + bundle del editor + generación con `site/site.ray` + verificación
  del sitio completo) → https://ray-language.github.io/raylang/.
- **Benchmarks en el sitio** (IDEAS §74): sección "Medido, no prometido" en la landing y
  página `bench.html` — la gráfica de barras se **genera de la tabla real** de
  `benchmarks/poly/README.md` vía `std/markdown` (una sola fuente de verdad: re-medir el
  banco regenera el sitio), con fecha/hardware del propio README y el banco completo
  renderizado con enlace a la metodología reproducible.
- **Playground con editor real y LSP embebido** (IDEAS §74 fase 1b): el editor pasa a
  CodeMirror 6 y el **LSP de raylang corre dentro del wasm** (el mismo despacho de `ray lsp`,
  exportado como `lsp(msg)`): diagnósticos en vivo, autocompletado con snippets, hover con
  tipos, signature help y formateo (`ray fmt`), en el navegador y sin servidor. `playground/build.sh` produce ahora el wasm y el
  bundle del editor (npm/esbuild; artefactos no versionados).
- **Fix**: la compilación a `wasm32` llevaba rota desde M100 v3/M124/M126/M131 (usos de
  `ray_runtime` sin guarda de target); stubs honestos en wasm para procesos, hasher
  incremental, `tls_peer_cert` y normalización Unicode.

- **El sitio del lenguaje, fase 1** (IDEAS §74): `site/`, un generador estático en raylang
  puro — las páginas se autoran con los templates nativos `.ray.html` y siguen el manual de
  marca (paleta océano, fuentes woff2 embebidas → 100% autocontenido, símbolo y Manta) — que
  produce la landing (hero con efecto de tipeo, sección de agentes LLM/MCP, playground WASM
  embebido, ecosistema de apps y librerías) y la SPEC renderizada, con salida determinista y
  byte-idéntica por ambos motores. Previsualización: servir la salida con cualquier servidor
  estático.

## 1.3.1 — 2026-08-26

- **Fix LSP**: abrir un fuente de una dependencia descargada (`.ray-deps/<pkg>/…`) ya no
  marca "module not found" en los imports de sus dependencias hermanas (M138): la caché
  plana del proyecto es raíz de módulos aunque el paquete declare su `entry` publicable.

## 1.3.0 — 2026-08-26

- **`ray upgrade`** (M137): autoactualización del toolchain — descarga la última release
  (o un tag explícito) y reemplaza los binarios instalados, verificando el binario nuevo
  antes de tocar nada. `--check` solo informa (exit 0 = al día, 1 = hay versión nueva).

## 1.2.0 — 2026-08-26

- **El índice oficial de paquetes es el default** (M136): `ray add web` funciona en un
  proyecto recién creado sin configurar nada. Precedencia: `RAY_INDEX` → `[registry] index`
  → `git+https://github.com/ray-language/ray-index@main`. Opt-out explícito con
  `index = ""` (o `RAY_INDEX` vacía); el índice solo se contacta al resolver deps por
  nombre — `ray run`/`build` con deps git/`path:` siguen sin tocar la red.
- **La extensión de VSCode está en el Marketplace**: `ext install ray-language.raylang`
  (resaltado + cliente LSP). Publicación automatizable con el workflow `vscode-publish`
  (manual o tags `vscode-v*`; Open VSX opcional vía `OVSX_PAT`).

## 1.1.0 — 2026-08-25

La primera versión desde la casa nueva: el ecosistema entero vive en
[github.com/ray-language](https://github.com/ray-language) — el toolchain, los seis paquetes
instalables (`ray add net|db|web|rpc|tz|cron` contra `ray-index`), la gramática y las 17 apps de
dogfood, todo público. Los ejes del periodo: un **tercer motor** (el binario nativo), un salto de
**rendimiento** medido arco por arco, la capa de aplicación (framework web, procesos del SO,
herramientas de desarrollo), el **dogfood de 14 apps** que produjo M115–M133 (fs de producción,
timeouts de red, identidad del peer, half-close, `exit`, Unicode, correo…), la superficie entera
en **inglés**, y el **manejador de paquetes validado contra GitHub real**.

### Añadido — un tercer motor

- **Compilación a binario nativo** (`ray build --native`, arco P2.b): **transpila el programa a Rust** y
  lo compila a un ejecutable de código máquina — modelo *dev = VM / deploy = nativo*. Byte-idéntico a la
  VM (verificado con un corpus de paridad) y **3–4× más rápido que ella en cargas de servicio, 28–57× en
  cómputo puro**. En el banco poliglota (29 jul 2026) **gana a node en 9 de los 10 programas de cómputo**,
  a Go en seis y a `rustc -O` en cuatro (empatando con ambos en otros dos), y arranca en 1,80 ms — el
  más rápido de la mesa; en tiempo × memoria queda **#1 o #2 en 11 de los 12 programas**. Cubre el lenguaje completo (genéricos,
  traits, `dyn`, tuplas, closures
  con captura mutable, iteradores) + `std/fs`, sockets TCP/UDP, TLS, SQLite, procesos, FFI y toda la
  concurrencia.
- **Concurrencia nativa sobre fibras M:N** (arco F, `docs/diseno-concurrencia-nativa.md`): scheduler de
  corrutinas de pila propia (`corosensei`) + reactor `kqueue`/`epoll`, **el default** desde F-cierre
  (`--without fibers` recupera el hilo-por-tarea). Cubre sockets, TLS, UDP, `spawn`, `select`,
  cancelación de hermanas y esperas con plazo. Frente al hilo-por-conexión: de ~265 KB a ~21 KB por
  conexión y 350× menos CPU en esperas ociosas.
- **Crates de producción bajo demanda**: TLS (`rustls`), criptografía (`ring`), SQLite (`rusqlite`) y la
  regex acelerada se enlazan **solo cuando el programa los usa** (proyecto Cargo generado sobre el crate
  compartido `crates/ray-runtime`, del que también depende la VM → paridad por construcción).
  `mimalloc`, `ahash`, las fibras y los procesos van **por defecto**.
- **Control del build nativo**: `-o`, `--release` (opt3+lto+target-cpu=native), `--fast` (aritmética
  envolvente), `--target` (cross-compilation, con `Cargo.lock` reproducible) y
  `--without crypto,tls,sqlite,regex,mimalloc,ahash,fibers,process` — o `[native] without = […]` en
  `ray.toml` como política estable del proyecto.

### Añadido — lenguaje y stdlib

- **El repo vive en la organización** — `raylang` se transfirió de `roberto-ayala/raylang` a
  **`ray-language/raylang`** (M136): todo el ecosistema — toolchain, paquetes espejados,
  `ray-index`, apps — bajo un mismo techo. GitHub redirige las URLs viejas de forma permanente;
  los enlaces del repo, del instalador (`install.sh`), de los espejos y de las apps quedaron
  saneados al nuevo owner.
- **El ecosistema instalable: los seis paquetes espejados** (M135b) — `ray add
  net|db|web|rpc|tz|cron` funciona desde cualquier proyecto contra `ray-index`, con transitivas
  resolviendo solas (las path-deps entre hermanos se reescriben a git pinneado en el espejo).
  De paso: `cron` declara al fin su dependencia de `tz`, y el check de `ray registry publish`
  valida con una entrada sintética que IMPORTA la cara (la geometría real del consumidor —
  cazado porque el `fn send` privado de `db/postgres`, legal para todo consumidor, fallaba en
  falso como redefinición de builtin).
- **El piloto de espejos de paquetes** (M135) — decisión de forma del ecosistema: los paquetes
  viven en el monorepo (fuente de verdad, tándem con el lenguaje) y se PUBLICAN como espejos de
  solo-lectura en `github.com/ray-language` con tag inmutable por versión + entrada con hash en
  `ray-index` (`tools/publish-packages.sh`). Piloto: `rpc` — instalable con `ray add rpc` desde
  cualquier proyecto; e2e live en `deps_live_cli`.
- **El manejador de paquetes, validado contra GitHub real + la batería de admisión** (M134) —
  el flujo completo (dep `git+https@tag`, índice remoto, `ray add` por nombre con verificación
  de hash, lockfile reproducible) probado contra la organización `ray-language` (cápsula
  `greeting` + índice `ray-index`); harness vivo en `deps_live_cli` (nightly). De paso:
  **arreglado `ray registry publish`**, que validaba la cápsula con identidad de módulo
  equivocada y rechazaba imports internos calificados. Y el proceso de admisión de módulos queda
  ejecutable: `module_policy` en CI (doc `///` total, fila en REFERENCE, tests por módulo,
  README/manifest de paquetes), `CONTRIBUTING.md` y templates de PR (general + módulo nuevo).
- **El cliente gRPC, validado contra grpc-go real** (M133) — el dogfood pendiente de la única
  superficie de red sin peer real cazó dos bugs en la primera llamada: el decoder **HPACK ya
  acepta literales Huffman** (grpc-go comprime siempre sus cabeceras; la tabla del RFC 7541
  vivía en `std/huffman` sin puentear — vectores §C.4 como guarda) y una respuesta
  **trailers-only** (el error típico: UNIMPLEMENTED, sin DATA) ya devuelve su `grpc-status` en
  vez de romper como "frame too short". Arnés reproducible: servidor Go real como fixture
  (`cargo test --test grpc_real_cli -- --ignored`).
- **Los errores de la stdlib, en inglés** (M132) — el barrido final de la política de
  superficie-en-inglés: los ~110 `Result.Err` en español que quedaban en la stdlib embebida
  (json, toml, inflate, base64, hex, url, huffman, template, protobuf, time/ISO-8601, fs) pasan
  al inglés, alineados al estilo asentado ("unterminated string", "unexpected end of input",
  "gzip header truncated (unterminated FNAME)"…). De regalo: arreglado `exit(code)` en NATIVO,
  que bajo carga podía perder la salida pendiente de `print` (flusheaba el buffer equivocado —
  ahora drena el hilo escritor antes de terminar el proceso).
- **El lote D del dogfood** (M131) — **normalización Unicode en `std/text`**: `nfc`/`nfd`/
  `nfkc`/`nfkd` (crate `unicode-normalization` vía ray-runtime; VM por defecto, nativo por USO,
  slim = error claro) — el slug accent-insensitive por fin se escribe (NFD + descartar
  combinantes); y **`net/mail`**: las codificaciones de correo en raylang puro — `encoded_word`
  (RFC 2047), `header` (plegado a 78, RFC 5322), `base64_body` (76 columnas, RFC 2045),
  `dot_stuff` (RFC 5321) y `address` (mailbox con display-name).
- **El lote C del dogfood** (M130) — dos primitivos de motor en los TRES engines:
  **`net.shutdown_write(h)`** (half-close `shutdown(SHUT_WR)`: el peer ve EOF y este lado sigue
  leyendo — el idiom netcat/HTTP-1.0; solo TCP, errores estables byte-idénticos) y
  **`exit(code)`** (termina el proceso desde CUALQUIER fibra, flusheando salida; diverge como
  `panic` — `Option.None => exit(3)` cuadra de tipo — y `try_call` no lo captura).
- **El lote B del dogfood** (M129) — `admit(b)`/`report(b, ok)` en `std/resilience` (las
  transiciones del breaker sueltas, componibles con actores; `guard` queda como azúcar; los campos
  `abierto_hasta`/`hasta` pasan a `open_until`/`until`); **`ray test` aísla de verdad**: al
  terminar cada `@test` se cierran TODOS los handles del SO que dejó vivos — los LISTENERS
  incluidos, que antes sobrevivían y envenenaban el siguiente test (los procesos hijos no se
  matan); y **`webserver.gzip(req, resp)`** + `accepts_gzip(req)`: negociación de
  `Accept-Encoding` explícita por handler (umbral 512 octetos, `q=0` respetado, `Vary` correcto,
  streaming y `Content-Encoding` previos intactos).
- **El lote de menores de std** (M128) — cuatro cierres de dogfood en raylang puro:
  `std/regex` con **grupos con nombre** (`(?P<n>…)`/`(?<n>…)` + `group_names` +
  `captures_map(re, s) -> Option<Map<string, string>>`; la vía acelerada por crate sigue intacta);
  `std/csv` **incremental** (`parser`/`feed`/`finish` — los trozos pueden cortar por medio de un
  campo, de un `""` o de un CRLF; `parse_csv` reescrito encima); `std/toml` con **arreglos de
  tablas `[[ruta]]`** (aplanados como `ruta.N.clave` + `toml_array_len`); y
  **`jwt_verify_claims(secret, token, now_ms)`** en `packages/net` (firma + `exp`/`nbf` en una
  llamada; errores estables `"token expired"`/`"token not yet valid"`). De pasada, los errores de
  regex/csv pasan a inglés (`"regex: missing ')'"`…).
- **Pool de conexiones en `packages/rpc`** (M127) — `pool(host, port, size)` +
  `pool_call[_deadline/_full]` + `pool_close`: hasta `size` llamadas EN VUELO a la vez (una
  conexión por hueco = paralelismo real del lado servidor), checkout que aparca al agotarse
  (backpressure por canal acotado) y **reconexión automática** tras un timeout — el "disconnect
  y reconecta" manual desaparece.
- **Hasher incremental en `std/crypto`** (M126) — `sha256_init`/`sha512_init` + `hash_update` +
  `hash_final`: hashear un archivo grande POR TROZOS sin cargarlo entero, con digest idéntico al
  de una pasada. El patrón que tres apps copiaban a mano (cada una con su encadenado casero
  incompatible); el estado vive en el runtime compartido → byte-idéntico en los tres motores.
- **`term.read_hidden(prompt)`** (M125) — una línea SIN eco para passphrases: prompt a stderr
  (como getpass(3)), Backspace borra un carácter UTF-8 COMPLETO (la versión artesanal que las apps
  copiaban rompía una "ñ" a medias), Ctrl-C cancela con `Err("interrupted")`. Con su núcleo PURO
  `hidden_feed` (la filosofía de `term.decode`): probeable sin tty y byte-idéntico en los tres
  motores.
- **`net.tls_peer_cert(h)`** (M124) — el certificado del peer de una conexión TLS como
  `PeerCert { subject, issuer, not_before_ms, not_after_ms, san }`: **"expira en N días"** — EL
  check de TLS que todo operador quiere — deja de ser inexpresable
  (`(cert.not_after_ms - time.now()) / 86400000`). Conduce el handshake pendiente si hace falta
  (acotado a 10 s); el parseo X.509 (`x509-parser`, dependencia nueva anotada en SECURITY.md) es el
  mismo código en los tres motores → resumen byte-idéntico.
- **`Request.remote` + `net.peer_addr`** (M123) — el webserver expone por fin la dirección remota
  del cliente (`req.remote` = `"ip:puerto"`, `webserver.remote_ip(req)` sin el puerto, consciente
  de IPv6): rate-limit por IP, `X-Forwarded-For` y logs de acceso con origen dejan de ser
  inexpresables. Debajo, `net.peer_addr(h)` da la dirección del peer de cualquier conexión TCP o
  TLS en los tres motores.
- **`net.tcp_connect_timeout(host, port, ms)`** (M122) — el connect con plazo: un host que descarta
  los SYN (firewall, ruta negra) retenía el connect ~75 s (el timeout del SO); ahora el intento
  vencido falla con el error estable `"connect timeout"`. Espera acotada pero bloqueante, en los
  tres motores.
- **Timeout de lectura UDP** (M121) — `net.set_read_timeout(h, ms)` aplica ahora también a los
  sockets UDP en los tres motores: un `udp.recv_from` que espere más del plazo falla con el error
  estable `"read timeout"` en vez de esperar para siempre (UDP no retransmite: un datagrama
  perdido colgaba la fibra sin remedio). `net/dns` acota su espera a 5 s — una consulta perdida
  responde `Err("recv: read timeout")`, no un cuelgue del monitor. De paso, docs al día: la nota
  "UDP bloquea todas las fibras" estaba rancia (la VM cede desde M20.11 y el nativo-con-fibras
  desde F4; el hueco real era solo el timeout).
- **Harness diferencial de motores** (M120) — programas raylang **generados** (interacciones de
  features que los ejemplos no ejercitan: builtin×tipo, mutación-en-constructor, return-en-closure,
  valores cruzando fibras…) corren en intérprete, VM y binario nativo y deben producir exactamente
  el mismo stdout+exit; bisección automática al divergir, semillas reproducibles. Su primera
  corrida cazó y dejó corregidos **tres bugs del backend nativo**: `print` de `u8`/`u32`/`u64` no
  compilaba, los **genéricos acotados** (`fn largest<T: Ord>`) no compilaban (el diccionario
  `int#less` no se emitía), y llamar un método de un `dyn Trait` **como argumento**
  (`print(x.tag())`) fallaba el build. Corre en cada `cargo test` (humo), en cada push de CI
  (campaña) y en la nocturna con presupuesto alto.

- **Literales enteros en hex/octal/binario y escapes por code point** (M118, IDEAS §67, §71.6) —
  `0xFF`, `0o755`, `0b1010` (y en mayúsculas) para escribir máscaras de bits y permisos como lo que
  son (`fs.chmod("vault.db", 0o600)`, no `384`); y en cadenas/caracteres, `\0` (NUL), `\xNN` (octeto
  hex) y `\u{H…H}` (code point Unicode: `"\u{1F680}"` → 🚀, `'\u{00E9}'` → é). **`ray fmt` conserva
  la base** en que se escribió el literal en vez de canonizarlo a decimal — la base carga intención.
- **`std/term`: ancho en celdas de terminal** (M117, IDEAS §67) — la pieza que todo TUI copiaba a
  mano: `term.width(s)` da el ancho real en **celdas** (un `日` ocupa 2, un combinante 0), donde
  `s.len()` (cuenta caracteres) desalinea las columnas; `term.char_width(c)` para un carácter, y
  `term.fit(s, cells)`/`term.fit_right(s, cells)` truncan sin partir un carácter ancho y rellenan a
  la anchura exacta. wcwidth pragmático (control/combinantes → 0, CJK/kana/fullwidth/emoji → 2,
  resto → 1); raylang puro → byte-idéntico en los tres motores, y portable (no necesita tty).

- **Concurrencia: `select_timeout` — `select` con plazo** (M116.1, IDEAS §64) — `select_timeout(chs,
  ms)` devuelve `Some(i)` con el canal listo o `None` al vencer los `ms` milisegundos; `ms = 0` es
  un poll no bloqueante del conjunto. Es **event-driven** (despierta al llegar un canal, no sondea)
  y cierra el hueco "espera datos O una orden de control **con un límite de tiempo**": reemplaza el
  rodeo de un timer que enviaba a un canal solo para poder salir del `select`. Byte-idéntico entre
  VM y nativo (el scheduler M:N despierta el select aparcado por canal-listo **o** por deadline).

- **Concurrencia: `try_recv` — recepción de canal sin bloquear** (M116, IDEAS §64) — la pieza que
  tres apps rodearon con fibras lectoras + timers que enviaban bytes vacíos. `try_recv(ch)`
  devuelve el enum del prelude `Received<T>` (`Got(v)` / `Empty` / `Closed`), distinguiendo los
  tres estados que `recv` (que bloquea) colapsa a `Option`. Permite "haz trabajo O atiende una
  orden de control sin quedarte esperando" en una sola fibra. Solo VM/nativo (como el resto de la
  concurrencia); byte-idéntico entre ambos, con la misma conversión de valor que `recv`.

- **`std/fs`: watch de filesystem por eventos de kernel** (M115.4, IDEAS §69) — la pieza que
  CINCO apps reimplementaban sondeando mtimes (ray dev, raycode-dev, raylogs `--follow`, raysync
  `--watch`, raysite serve). `fs.watch(path)` (directorio → recursivo) + `fs.next_event(h)` — la
  fibra **aparca** hasta el cambio: el proceso duerme de verdad, no sondea — y
  `fs.next_event_timeout(h, ms)` para agrupar ráfagas. Detrás: FSEvents en macOS / inotify en
  Linux (crate `notify` en ray-runtime, feature `watch` por defecto; `--without watch` /
  build slim → error claro). Tres motores byte-idénticos; `close(h)` detiene el watch.

- **`std/fs`: metadatos y permisos** (M115.3, IDEAS §69/§71) — `fs.stat(path)` devuelve
  `Stat { kind, mode, size, mtime_ms }` **sin seguir symlinks** (lstat): un symlink por fin se
  puede DETECTAR (`kind "symlink"`) en vez de seguirse a ciegas — lo que un sync/backup fiel
  necesita; los helpers totales (`is_dir`/`is_file`/`mtime`) siguen resolviendo como siempre. Y
  `fs.chmod(path, mode)` cambia los bits de permiso (384 = 0o600): una bóveda de secretos ya
  puede restringirse a su dueño. Tres motores byte-idénticos.

- **`std/fs`: candados consultivos de archivo** (M115.2, IDEAS §66) — `fs.try_lock(h)` (candado
  EXCLUSIVO sin bloquear, flock; `Ok(true)` = adquirido, `Ok(false)` = lo tiene otro) y
  `fs.unlock(h)` (`close` también lo suelta). El patrón LOCK-file del proceso único: dos brokers
  sobre el mismo directorio ya no se doble-entregan en silencio. El lock bloqueante queda fuera a
  propósito (congelaría todas las fibras del proceso). Tres motores byte-idénticos.

- **`std/fs`: escritura binaria sobre handle + fsync** (M115.1, IDEAS §66/§68) — las dos piezas que
  el dogfood señaló como techo del eje almacenamiento. `fs.write_bytes(h, data)` es el gemelo
  binario de `fs.write` (octetos crudos en la posición actual; compone con `seek`; desbloquea WAL/
  AOF/formatos binarios en disco, que solo podían escribirse por ruta con `append_file_bytes`). Y
  `fs.sync(h)` fuerza lo escrito a **almacenamiento estable** (fsync): un append al page cache
  sobrevive al crash del proceso pero no a un corte de luz — con `sync` un programa raylang puede
  por fin **prometer durabilidad** real. Tres motores byte-idénticos; receta WAL en MANUAL.

- **`std/crypto`: acuerdo de claves X25519 + HKDF** (M114, IDEAS §62) — la pieza que faltaba para
  cifrar entre pares. Había **identidad** (Ed25519) y **cifrado** (ChaCha20-Poly1305), pero no había
  con qué unirlos: sin acuerdo de claves solo se podía cifrar con claves precompartidas fuera de
  banda. Ahora `crypto.x25519_public_key(secret)` y `crypto.x25519_shared_secret(secret, peer_public)`
  dan el secreto común sobre un canal público, `crypto.hkdf_sha256(salt, ikm, info, len)` (RFC 5869) lo
  convierte en claves usables —y las **separa** por `info`, que es como se tiene una clave por sentido
  y ningún nonce repetido— y `crypto.constant_time_eq(a, b)` compara secretos sin filtrar por
  temporización. Las privadas son 32 octetos cualesquiera (`random_bytes(32)`) y se pueden
  **persistir**: la identidad de un nodo sobrevive al reinicio. `x25519_shared_secret` devuelve `None`
  ante una clave pública de **orden pequeño** (forzaría un secreto todo-ceros que el atacante conoce).
  Detrás va `x25519-dalek` y no `ring`, cuya API solo entrega claves efímeras (ver `SECURITY.md`).
  Vectores de RFC 7748 §6.1 y RFC 5869 A.1/A.3 clavados en los tres motores; la receta completa de
  canal seguro —firmar la efímera, clave por sentido, nonce contador— en `MANUAL.md` §13 y en
  `examples/stdlib/key_agreement.ray`.

- **`std/process`: stdin escribible sobre un hijo VIVO** (M100 v3, IDEAS §53.10) — lo que faltaba
  para una **sesión persistente** por stdio (cliente MCP/LSP, driver de REPL): hasta ahora
  `.stdin(bytes)` escribía y CERRABA en el spawn, y `Proc` solo exponía `out`/`err`, así que
  "petición → respuesta → petición" era imposible. Ahora `.stdin_pipe()` deja el pipe abierto y
  `Proc.write(bytes) -> Result<int, string>` / `Proc.close_stdin()` lo alimentan mientras el hijo
  vive. `write` coloca TODO el dato y **aparca la fibra** si el pipe se llena (contrapresión real,
  reusando el aparcado por interés de escritura que ya tenían los sockets); si el hijo cerró su
  stdin o murió, devuelve **`Err`** (EPIPE visible — el error que un cliente de sesión necesita,
  y la razón de elegir métodos con `Result` en vez de un canal, que se lo tragaría);
  `close_stdin` ES el EOF que el hijo espera. En la VM y en el binario nativo (fibras e
  hilo-por-tarea), byte-idénticos.

- **`std/fs`: lectura por trozos + `seek`** (M113): `fs.read_bytes(h, max) ->
  Result<Option<bytes>, string>` lee hasta `max` octetos del handle desde su posición actual
  (trozos **exactos** salvo cerca del final; `None` = EOF; la memoria queda acotada por lo
  leído — la primitiva para transferir/trocear archivos grandes sin cargarlos enteros, que
  antes obligaba a lanzar un `cat` externo vía `std/process`) y `fs.seek(h, pos) ->
  Result<int, string>` mueve la posición absoluta (con `read_bytes` da transferencias
  **reanudables**). En los tres motores, byte-idénticos.

- **`std/markdown`: diagramas Mermaid** (M111.c): una cerca ` ```mermaid ` emite el contenedor
  que `mermaid.js` busca en la página (`<pre class="mermaid">`, texto escapado) en vez de
  `<pre><code class="language-mermaid">` — el render del diagrama es client-side, como en todos
  los generadores; en el AST sigue siendo `Code("mermaid", …)` para quien renderice distinto.

- **`std/markdown`: tablas GFM** (M111.b): cabecera + fila separadora (`|---|:--:|`) →
  `Block.Table(aligns, header, rows)` y `<table>` con `align`; `\|` escapado, filas cortas se
  rellenan, cabecera y separadora con distinto número de columnas no es tabla (párrafo intacto).

- **`std/markdown`** (M111): parser de Markdown en raylang puro — `parse(md) -> [Block]` (AST
  tipado: encabezados, párrafos, código cercado con lenguaje, listas anidadas, citas, regla;
  inline: énfasis/negrita/código/enlaces/imágenes/escapes) y `to_html(md)`. Subconjunto CommonMark
  pragmático con dos decisiones de seguridad: el HTML embebido se **escapa** (no se interpreta) y
  las URLs `javascript:`/`vbscript:`/`data:` no-imagen se neutralizan — la salida se puede servir
  sin sanitizador. Determinista: golden byte-idéntico en los tres motores.

- **Streaming del webserver + Range/206 en estáticos** (M110, el gemelo servidor del streaming de
  M108): `webserver.stream_response(status, ch)` — el cuerpo son los trozos que lleguen por un
  `Channel<bytes>` (el patrón de actores: el handler `spawn`ea al productor y devuelve ya), escritos
  al cliente en chunked según llegan, con backpressure vía canal acotado; la conexión cierra tras
  el stream y un HEAD drena el canal para no colgar al productor. Y `static_mount` gana **HTTP
  Range**: `Accept-Ranges` en los 200, `206 Partial Content` con `Content-Range` (rango cerrado,
  abierto y sufijo), `416` con el tamaño total, multi-rango → 200 completo (RFC), `If-Range`
  honrado contra el ETag y el `304` ganando al Range. De paso, `status_text` aprende 206 y 416.

### Corregido (bloque siguiente)

- **Los 4 bugs de divergencia VM/nativo del dogfood de IDEAS-APPS** (IDEAS §§63–72) — la clase
  "código válido en la VM que no compila o falla en nativo", cerrada de una tanda:
  - **`sort([float])` no compilaba en nativo** (§63): `f64` no es `Ord` en Rust y el
    `__ray_sort<T: Ord>` genérico moría con E0277 en el `cargo build` del usuario. El caso float
    va ahora por un helper que replica el merge sort bottom-up del prelude comparando con `<` —
    byte-idéntico a la VM incluso con NaN.
  - **`return` dentro del literal de `spawn` no compilaba** (§68): el `return;` fijaba `()` como
    retorno del closure de hilo y chocaba con la cola de conversión Send (E0308); `return s;` de
    un string era la misma familia. El cuerpo se emite como closure inmediatamente invocado: el
    `return` del usuario retorna de esa frontera y la conversión Send se aplica al resultado.
  - **`E.V(b.campo, f(b))` panicaba con "RefCell already borrowed"** (§64): la clase
    RefCell-en-args alcanzaba a TODOS los literales compuestos (variante, struct, arreglo, tupla,
    map), no solo a las llamadas ya arregladas: con 2+ exprs cada valor se iza a un temporal y los
    guards mueren entre argumentos, mismo orden de evaluación que la VM.
  - **`close(h)` cross-fibra con un lector aparcado era un no-op** (§64): ni FIN al peer ni
    despertar (el lector re-aparcaba para siempre). `__ray_close` hace ahora `shutdown(Both)` del
    stream TCP (el FIN llega y el fd despierta al lector vía el reactor) y el bucle de lectura
    re-verifica el registro al despertar y en EOF → `Err("invalid handle: h")`, byte-idéntico a la
    VM; el camino caliente con datos no paga ningún lock nuevo. Los 4 repros de rayrelay quedan en
    paridad.

- **Nativo: `http.stream_read` panicaba con "RefCell already borrowed"** — y con él toda la clase
  `f(s, s.campo)` donde `f` muta `s` (la destapó `stream_take(s, s.remaining)` del cliente HTTP
  en raycode; era LO ÚNICO que impedía usar el binario nativo allí). En Rust, el guard del
  `borrow()` de un argumento vive hasta el final de la sentencia — es decir, durante la llamada —
  y el `borrow_mut` del callee revienta. Arreglo estructural: **todos los argumentos de una
  llamada de usuario se izan a temporales** (cada `let` cierra sus guards; mismo orden de
  evaluación) en las DOS rutas de emisión (mismo módulo y calificada `mod::fn`), y el clon de un
  campo-closure/vtable-dyn también se iza antes de llamar. E2e nativo de streaming como guarda.

- **Nativo: un `match` sobre un método de trait con brazos compuestos se emitía como stub** —
  `let status = match (p.wait()) { Exit.Code(c) => "exit ${c}", … }` caía a "could not infer the
  type of the match" y la función entera panicaba al llamarse (raycode lo esquivaba extrayendo el
  match a otra función). Dos raíces, dos arreglos en el `type_of` del transpilador: el tipo del
  escrutinio se **clasifica** (un retorno `Type::Struct` crudo del AST ahora se reconoce como el
  enum que es) y los **bindings del patrón entran en ámbito** al tipar el cuerpo del brazo (antes
  solo el cuerpo-identificador pelado resolvía). De paso, la llamada a un **campo-closure**
  (`b.f(x)`) también se tipa (espejo del branch de emisión que ya existía).

- **El LSP resuelve los imports de un `tests/*.ray` como `ray test`** (M113b): el editor marcaba
  "module 'fileread' not found" sobre un test de integración que corría en verde — `ray test`
  añadía a mano la raíz de la entrada (`src/`) como raíz extra del loader y el LSP no. La regla
  vive ahora en `deps::dependency_roots_for` (compartida por CLI y LSP): en un proyecto-aplicación
  con `ray.toml`, el directorio de la entrada entra como raíz de **respaldo** — el editor y
  `ray run tests/x.ray` resuelven igual que `ray test`.

- **`std/markdown`: el `_` intra-palabra ya no crea énfasis** (regla 17 de CommonMark):
  `snake_case_name` en prosa quedaba mutilado a `snake<em>case</em>name` — especialmente dañino
  para agentes de código, que escriben identificadores en prosa constantemente. Un delimitador
  de `_`/`__` ahora solo abre si lo anterior no es "de palabra" y solo cierra si lo siguiente
  tampoco lo es (`intra__word__no` va literal; `__init__` sigue siendo negrita; `*` conserva el
  énfasis intra-palabra, como CommonMark).

- **`std/markdown`: la lista ordenada conserva su número de inicio**: `2. dos` emitía `<ol>`
  (se renderizaba como 1). El AST gana el campo — `Block.List(ordered, start, items)` (cambio
  de firma; `start` es el número del PRIMER marcador, los demás se ignoran como en CommonMark) —
  y el render emite `<ol start="2">` cuando no empieza en 1.

- **`ray fmt` borraba código en `"x ${n}" + " tail"`** (la misma familia de colisión de posición
  que el ConcatN de abajo, ahora en el formateador): el `+` exterior hereda la (línea, col) de la
  interpolación y el resurfacing del azúcar lo tomaba por la raíz de la cadena — imprimía solo la
  interpolación y **el resto de la expresión desaparecía**; con paréntesis (que RE-posicionan el
  nodo al `(`) el azúcar se duplicaba, y un pipeline parentizado (`(a |> to_string) + "!"`) se
  corrompía a `(a |> to_string)(a)`. Arreglo estructural: la tabla de interpolaciones se clava a
  la **hoja izquierda** del spine de `+` (inmune a los paréntesis) y se verifica por **conteo de
  piezas**; el pipeline verifica que el receptor guardado sea el primer argumento del `Call`. El
  corpus adversarial de `tests/fmt_policy.rs` (que asevera AST idéntico y comentarios intactos)
  gana los casos de toda la familia.

- **`("a" + "b").len() + 3` reventaba la VM** ("the checker guarantees strings"): los paréntesis
  son transparentes en posición, así que un `+` exterior no-string heredaba la (línea, col) del
  `+` de strings interior registrado para la superinstrucción `ConcatN` (V2) y `lower_concat`
  aplanaba la cadena equivocada. El sitio colisionado se des-registra (corrección antes que
  optimización: la cadena interior queda como `Add` normal). Lo destapó el framing chunked del
  streaming del webserver.

- **Streaming del cliente HTTP + cliente SSE** (M108, la otra mitad de "pintar mientras llegan
  tokens"): `net/http.stream[_with]` devuelve el status y las cabeceras en cuanto llegan y
  `stream_read` entrega el cuerpo **a trozos según llegan** (des-chunkeado incremental, plazo de
  ocio por lectura, truncado = error, fin limpio = `Ok(None)`; la petición no anuncia gzip — no
  hay gunzip incremental). Y `net/sse`: cliente Server-Sent Events sobre ese stream, con el
  decodificador **puro** `sse.decode` (bytes → evento, mismo patrón que `term.decode`): data
  multilínea, comentarios keep-alive, finales CR/CRLF/LF, y trozos que parten un evento — incluso
  un carácter UTF-8 — por cualquier octeto. El test de incrementalidad va por handshake: el
  servidor retiene el final del cuerpo hasta ver el primer trozo impreso por el cliente.

- **`signals()` entrega también SIGWINCH (28)** (M107.4, cierre del arco de terminal): con
  `select` sobre `signals()` + `term.size()`, una TUI se re-maqueta al redimensionar la ventana.
  El 28 coincide en macOS/BSD y Linux; VM y binario nativo (de paso se corrige la doc rancia que
  decía "solo VM": el nativo tiene el self-pipe desde M88.1).

- **`std/term` — el terminal** (M107.3): `is_tty(fd)`, `size() -> Option<(int, int)>`,
  `raw(f)` (modo crudo con restauración garantizada: al salir de `f` aunque falle, y al salir el
  proceso vía `atexit`), `read_key() -> Option<Key>` y el decodificador **puro**
  `decode(bytes) -> Option<(Key, int)>` — flechas, Home/End/PageUp/PageDown/Insert/Delete,
  F1..F12 (CSI y SS3), Ctrl+letra, Shift-Tab y UTF-8 multibyte, con los prefijos incompletos
  señalados para resolver un ESC suelto por plazo. Sin crates: termios como buffer opaco +
  `cfmakeraw(3)`/`ioctl(TIOCGWINSZ)`/`isatty(3)` declarados a mano, en la VM y en el binario
  nativo. Demo: `examples/term/keys.ray`.

- **`std/io` — lectura de stdin por bytes, que aparca la fibra** (M107.2): `io.read(max) ->
  Option<bytes>` (`None` = EOF) e `io.read_timeout(max, ms) -> ReadResult`
  (`Data`/`Eof`/`TimedOut`). En la VM, una lectura sin datos **aparca la fibra en el poller**
  (patrón de los sockets, sin tocar los flags del fd: `poll(2)` responde "¿hay algo ya?" y solo
  entonces se lee) — un programa puede animar/servir mientras espera teclas. En el nativo con
  fibras, por el reactor (`wait_readable`); sin fibras, lectura bloqueante en su hilo. El plazo
  reusa la maquinaria de deadlines de los sockets (M56.4) con el pseudo-handle 0 de stdin.

- **`std/io` — escritura sin salto de línea + flush** (M107.1, primera pieza del arco de terminal):
  `io.write(s)` / `io.ewrite(s)` / `io.write_bytes(b)` → `Result<int, string>` y `io.flush()`.
  Cubre prompts, barras de progreso y secuencias de escape (antes: abrir `/dev/stdout` en append
  por cada escritura). `write_bytes` entrega los octetos intactos, sin pasar por UTF-8. En el
  binario nativo, los writes van por el mismo canal que el `print` asíncrono (M96f) → el orden
  entre `print` e `io.write` es el de programa en los tres motores, verificado byte a byte.

- **Constructores de duración en `std/time`**: `millis seconds minutes hours days` convierten a la
  moneda de duración de la stdlib (int en **ms**) y, importados sin calificar, se leen en UFCS:
  `sleep(30.seconds())`, `2.hours() + 30.minutes()`. Sin sintaxis nueva: funciones ordinarias.
- **`std/units`**: constructores de tamaño a **bytes** en convención binaria (1 KB = 1024) — `kb mb
  gb`, la misma lectura UFCS: `64.kb()`, `16.mb()`.
- **FFI `blocking`**: `extern "lib" blocking { … }` marca llamadas C **bloqueantes de verdad** (E/S,
  C-libs lentas). En el binario nativo con fibras (el default) la llamada se descarga a un pool
  bloqueante y la fibra espera aparcada — el worker M:N no se vara; mismos tipos y valores en todos
  los motores (donde no hay scheduler que proteger, la marca es inerte). `blocking` es contextual
  (sigue valiendo como identificador).
- **FFI: aridad 0..=6 con paridad entre motores**: el catálogo de firmas de la VM se genera por macro
  hasta `MAX_ARITY` = 6 (antes 0..=3 a mano; cubre `mmap`/`sendto`/`recvfrom`) y el checker rechaza en
  compilación cualquier `extern fn` que lo exceda — antes un extern de 4+ argumentos compilaba en el
  binario nativo y fallaba en runtime solo en la VM.
- **FFI: pila de fibra dimensionada para C**: en el binario nativo con fibras, un programa con externs
  fija solo un default de **1 MiB** de pila por fibra (reserva virtual; antes 128 KiB, que el código C
  podía desbordar con SIGSEGV mudo). `RAY_FIBER_STACK_KIB` siempre gana al default.
- **`std/ffi` con `errno()`**: el `errno` del hilo tras una extern C estilo POSIX (`fopen` fallido →
  `ffi.errno()` = ENOENT), en los tres motores. Regla: leerlo inmediatamente tras la llamada. Con una
  extern `blocking`, el runtime nativo trae de vuelta el errno del hilo del pool — misma regla.
- **`try_call(f) -> Result<T, string>`** (M97): recuperación de un `panic`/error de ejecución **en la
  misma fibra**, el fallo como valor. En los tres motores. `try_join` hace lo propio con una tarea.
- **Cadenas plantilla con backticks** (M95): `` `…` `` es multilínea y admite `"` literal, con la misma
  interpolación que cualquier cadena.
- **`std/process`** (M100): ejecución de procesos del SO **sin shell** (argv tipado). `run` para el caso
  simple, un builder (`dir`/`env`/`stdin`/`timeout_ms`/`max_output`/`merge_output`) y **streaming** por
  canales acotados con contrapresión. `Err` solo significa "no se pudo lanzar"; el plazo devuelve la
  salida **parcial** con `timed_out`. El hijo corre en su propio grupo de procesos y es **hijo de
  scope**: una hermana que falla lo mata y lo cosecha, y uno que nadie esperó no sobrevive al scope.
- **`std/kv`** (G.1/G.2): estado clave-valor persistente en raylang puro, con un `SharedStore` por actor
  CSP — sobrevive al hot reload.
- **`std/collections/dict`** (M82): mapas con claves de **usuario** vía `Hash` + `Eq`.
- **`std/resilience`** (M88.2): reintentos con backoff y jitter, *circuit breaker* y plazos.
- **Señales del SO** (M88.1): `signals() -> Channel<int>` para apagado ordenado, y `serve_graceful` en el
  servidor web.
- **Stack trace de errores de ejecución** (M79) con la posición del llamador, en ambos motores.
- **Más superficie**: literales float con exponente (M80), `@derive(ToJson)` (M93.5), `monotonic_nanos`,
  `random.seed/between/choice/shuffle`, `crypto.random_bytes`, UUID v7, directorios y metadatos en
  `std/fs`, escapes `\uXXXX` en `std/json`, `find`/`chain`/`min`/`max` en iteradores, `clamp` genérica y
  trigonometría inversa en `std/math`.
- **Regex (M81/M59.2)**: Pike VM con grupos de captura, `{n,m}` y cuantificadores perezosos;
  `compile -> Result` y el trait `Matcher`.

### Añadido — ecosistema y aplicaciones

- **Tests a nivel proyecto** (M101): `ray test` ahora pasa por el loader — las `@test` pueden vivir
  en **cualquier módulo** (corren calificadas: `math.suma_ok`) y usar `import`; cada `tests/*.ray`
  junto al `ray.toml` corre como **suite de integración** que importa los módulos del proyecto. Un
  fallo reporta su **ubicación** (`at módulo:línea:col`, apuntando al assert del usuario) y cada
  prueba su duración. El código de salida pasa a **0/1** (antes era el número de fallos: 256 fallos
  daban exit 0 — un falso verde en CI); 65 si alguna suite no compila. `ray test <filtro>` filtra
  sin necesidad de dar el archivo.
- **Paquete `web`** (M93): framework de aplicación estilo Express sobre el servidor HTTP/1.1 —
  enrutado (parámetros, catch-all, `mount`, rutas regex, 405 + `Allow`), middleware componible, contexto
  (`header_of`/`cookie_of`/`form`/`json_body`), presets de CORS, `Cache-Control`, trace-id en el log y
  respuestas JSON tipadas vía `ToJson`. Compila también a binario nativo.
- **Servidor web de producción** (M56): límites anti-DoS, timeouts de lectura (anti-slowloris),
  keep-alive, HTTPS de servidor, `chunked` entrante, HEAD, estáticos con saneo, `static_mount` y caché
  ETag/304, varias cookies por respuesta y apagado ordenado.
- **Templates compilados `.ray.html`** (M55): `{% %}` con composición (`import`/`include`/`extends`/
  `block`/`let`), formateador propio y soporte completo de editor (completion, hover, references,
  rename, outline). `run`/`build`/`test` regeneran solos los desactualizados.
- **`ray dev`** (M92): modo desarrollo con watcher, *check-before-restart* (un error a medio escribir no
  tira el servidor que funciona), debounce, confirmación por contenido, retención del socket entre
  reinicios y **live-reload** del navegador por SSE.
- **`ray mcp`** (IDEAS §51): servidor MCP con las tools `check`/`run`/`test`/`fmt`/`doc` para agentes
  LLM, ejecutando el código confinado (fuel + heap + plazo). Junto a `llms.txt`, el contexto destilado
  del lenguaje.
- **Registro de paquetes multi-publicador** (M83/M84/M90.1): dueños de nombre y firmas Ed25519
  (`ray registry publish --sign`, `keygen`, `verify`), UI web estática generada **en raylang**, mirrors
  (`[registry] mirror`/`RAY_MIRROR`) y `ray remove`/`ray search`.
- **Clientes de base de datos** (`packages/db`, M53–M54, M76–M77): PostgreSQL (protocolo extendido,
  TLS), MySQL (prepared statements binarios, TLS, caching_sha2), SQLite (sobre `rusqlite`) y MongoDB
  (OP_MSG, SCRAM, BSON en raylang puro, cursores).
- **Más red**: RPC raylang↔raylang (`packages/rpc`, M88.4), tracing distribuido W3C (M88.3), keep-alive
  del cliente HTTP (M90.2), `tls_upgrade` (STARTTLS de cliente), cliente SNTP (M90.7), HTTP/2 con flow
  control y `grpc-status` (M58.3), lector de tramas WebSocket robusto (M58.1).
- **Tiempo local y planificación**: `packages/tz` (IANA/TZif, incluido el footer de reglas DST
  perpetuas) y `packages/cron` (expresiones cron y timers, UTC y hora local).
- **Builds a medida**: features `sqlite`, `net-tls` y `ffi` (activas por defecto) → un build *slim*
  ocupa un 53% menos y no puede cargar código nativo; PGO del binario de release (`tools/pgo.sh`);
  `Makefile` con todos los comandos del proyecto.

### Rendimiento

Cada cifra está medida y contada en [`PERFORMANCE.md`](PERFORMANCE.md).

- **`time.sleep` preciso** (M119) — `sleep(33)` dormía ~37 ms (overshoot de 4–6 ms → pacing de ~25 fps
  en vez de 30) porque los tres motores acababan en `std::thread::sleep`, cuyo `nanosleep` se pasa en
  macOS por *timer coalescing*. Ahora se duerme con `poll(2)` de cero descriptores (la misma espera
  precisa del kernel que usa `read_timeout`): ~34 ms en VM, intérprete y nativo, ~1 ms de overshoot,
  sin coste de CPU. Para pacing sin deriva sobre muchos frames sigue conviniendo un reloj absoluto.

- **VM (arcos P0/A/D/V/MM/TA)**: `Map` sin alocar en el camino caliente (aHash, `get_or`, `add_to`),
  allocador `mimalloc`, superinstrucciones guiadas por histograma (−19 a −28% en todo el banco), PGO
  (−5 a −9%), opcode `ConcatN` (jsonserialize −27%), fusión del envoltorio `Option` (jsondeserialize
  −52/−59%), fast-paths ASCII, `s[i]` sin materializar los chars (~33× en bucles), fast-path flotante y
  fusión de indexado (matrixmul −35%), structs sin metadatos y `Slot` de 88→48 B (treealloc −15%),
  arreglos homogéneos de ints (−68% de RSS) y GC con umbral amortizado por trabajo trazado (17× en un
  `iter` perezoso de 1M).
- **`std/regex` en la VM sobre el crate `regex`** (R7): la VM despacha las `run_*` internas al mismo
  borde de `ray-runtime` que el binario nativo (feature `regex` de la toolchain, activa por defecto) —
  bench regex **18,05 s → 348 ms (52×)**, misma salida byte a byte. El intérprete (`--interp`), los
  builds slim y `RAYLANG_REGEX_PIKE=1` conservan la Pike VM escrita en raylang (oráculo del dialecto).
- **Revisión del intérprete** (V9): ronda 5 de superinstrucciones — guarda `i < n` con tope en
  variable y el cierre del bucle contado en UNA instrucción — y el camino de llamada sin consultar
  capturas slot a slot. En el banco (ray PGO): loopsum −22%, sortnums −16%, wordcount −13%,
  fibrec −8%, treealloc −11% respecto a lo publicado; la columna VM÷native baja en toda la tabla.
- **La llamada oculta por instrucción, eliminada** (V10): el cuerpo del despacho era una closure
  que LLVM no inlineaba — cada opcode pagaba una llamada de función real desde M12.3. Como método
  `#[inline(always)]` de un solo call-site: **−16% a −27% en TODO el banco** (con V9: loopsum
  16× del nativo, sortnums 6.8×, wordcount 4.8×, matrixmul 2.9×, regex 4.2×, jsonserialize 2.7×).
- **Camino de llamada e inlining selectivo** (V11): fast-paths por referencia en las guardas,
  la aritmética local-const y los incrementos fusionados (sin clonar valores ni materializar
  constantes), `new_locals`/`recycle` inlineados y la sonda del heap tras `RAY_HEAP_STATS`.
  En el banco (PGO): **fibrec 43× → 26×, treealloc 33× → 25×, loopsum 16× → 13×** y mejoras
  del 3-7% en el resto.
- **Register file por fibra** (V12): los locales de todos los marcos en una sola pila contigua
  (el marco guarda su base) — el camino de llamada no aloca, el GC rootea lineal y el pool de
  locales desaparece. fibrec −5%, y mejoras de 2-3% en la mitad del banco.
- **Arnés del banco poliglota**: el presupuesto por variante ya no corta las últimas rondas
  (sesgaba la mediana de las variantes lentas hasta un −17% ficticio y sin marcarlo) — ahora
  reparte las muestras que caben por TODA la sesión, y la columna **Corridas** (`n/runs ⚠`) más
  un aviso al pie hacen visible cualquier recorte. Cifras afectadas corregidas (PERFORMANCE.md
  Fase 73): fibrec 43×, treealloc 33×, loopsum 16× del nativo.
- **Kernel `DotRange` con deopt en la VM** (MM4): el bucle del producto punto
  (`for k in lo..hi { s = s + a[k]*b[k]; }`) se ejecuta como UN opcode cuando los arreglos son de
  floats (resultado bit a bit idéntico); cualquier otra forma cae al bytecode normal, que conserva la
  semántica de errores. Bench matrixmul **664 → 23,9 ms (28×)** — de 117× a 4,1× del nativo, empate
  estadístico con node (V8).
- **Binario nativo (arcos N/R/M96/SN/F)**: `mimalloc` y aHash en el transpilado (wordcount/logparse
  −40%, −8,5% extra), `join` y `concat` sin recopia, `for` sin clonar, `std/regex` sobre el crate
  `regex` (570 → 71 ms), pool de hilos shardeado y `print` sin lock global (18k → 58k req/s antes de
  las fibras), y el reactor de fibras a **cero asignaciones por ciclo**.
- **Framework web**: **~188k req/s** de techo — 93% de axum, p50/p99.9 empatadas (0,48/1,05 ms frente a
  0,47/1,04) y 1,5× Go+chi, sirviendo con 14 hilos y ~21 KB por conexión.
- **Banco poliglota** importado al repo (`benchmarks/poly/`) y banco de **carga web** con generador
  remoto, medianas y MAD; gate de regresión de **memoria** (pico de RSS) además del de tiempo.

### Cambiado

- **Los templates `.ray.html` se compilan en memoria** (M102): un `vistas/x.ray.html` es
  directamente el módulo `vistas/x` — el loader lo compila al resolver el import, sin generar
  ningún `.ray` en el proyecto (y si queda uno viejo, lo ignora). Desaparecen la regeneración por
  mtime y los generados commiteados; `ray build --templates-only` queda como materialización
  opcional para inspección. Y **todos los diagnósticos apuntan al template** (A2): un error de
  tipos, de runtime (con su traza) o de sintaxis en una expresión empalmada se reporta con la
  línea y el fuente del `.ray.html`, no con los del módulo generado invisible.
- **La función generada de un template se llama `render`** (M103): `import vistas/lista;` →
  `lista.render(…)` — el módulo ya namespacea, el sufijo `render_<stem>` de M55 era un artefacto
  de la era del generado commiteado. Sin alias de compatibilidad (criterio M99).
- **Todos los mensajes que el lenguaje entrega al usuario están en inglés** (compilador, runtime,
  tooling y stdlib), incluidos los espejos del compilador auto-alojado. Los comentarios del código
  siguen en español.
- **La CLI se agrupa en subcomandos** (M99): `ray registry publish/yank/keygen/verify` y
  `ray build --templates-only` sustituyen a los comandos sueltos anteriores (la interfaz legada por
  flags se conserva).
- El código del compilador se reorganizó en módulos-directorio (`vm/`, `transpile/`, `checker/`,
  `lsp/`), documentado en `docs/organizacion-codigo.md`.

### Cambiado

- **`ray fmt` reparte las listas delimitadas largas** (M106): argumentos de llamada, parámetros de
  `fn` y literales de arreglo, tupla, struct y Map que pasen de **100 columnas** bajan a un elemento
  por línea, con el delimitador de cierre **en su propia línea** y sin coma final. La regla que separa
  este cierre del de M104/M105: **con delimitador propio, cierra en línea propia**; sin él (el `;` de
  un import, el `)` que pertenece a la llamada que envuelve una cadena), pegado al último elemento.
- **`ray fmt` reparte las cadenas de métodos largas** (M105): una cadena de dos o más eslabones que
  pase de **100 columnas** —el patrón *builder*: `obj().field(…).field(…)`— baja cada `.metodo(…)` a
  su línea, un nivel por debajo de la sentencia. Mismo umbral y misma regla que los imports.
- **`ray fmt --write`** (`-w`, M105): reescribe **en el sitio** en vez de imprimir a stdout, y admite
  varios archivos (`ray fmt -w src/*.ray`). Solo reescribe lo que cambia, así que no toca el mtime de
  lo que ya es canónico.
- **`ray fmt` envuelve los `from … import` largos** (M104): si la línea renderizada pasa de **100
  columnas**, la lista se reparte a **un nombre por línea**; si cabe, se queda en una. El parser
  acepta además **coma final** en la lista (el formateador no la emite: sin llaves que cierren, el
  `;` quedaría colgando). La forma multilínea ya se parseaba — lo que faltaba era que el
  formateador la respetara. La **completion de imports del LSP** reconstruye ahora el contexto desde
  el inicio de la sentencia, no de la línea: con el import envuelto, el cursor en una línea de
  continuación sigue ofreciendo los `pub` del módulo.

### Corregido

- **`ray fmt archivo | head` (la salida del propio CLI) también reventaba con el ICE de "Broken
  pipe"** — el residuo del arreglo de `print`/`eprint`: fmt, doc, diagnósticos y REPL usan los
  macros de la libstd, que paniquean con el pipe cerrado. La red central de ICEs distingue ahora
  ese pánico (y solo ese) y aplica la misma convención: exit 141 en silencio, sin traza ni banner.
  Un pánico real sigue mostrando el ICE completo.

- **`programa | head` reventaba con un ICE de "Broken pipe".** Rust ignora SIGPIPE y `println!`
  paniquea al escribir en un stdout cerrado; el pánico salía disfrazado de error interno del
  compilador. Ahora `print`/`eprint` siguen la convención Unix: el proceso termina **en silencio
  con código 141** (128+SIGPIPE — el mismo destino observable que un programa C matado por la
  señal), en los tres motores (el nativo, vía su hilo escritor). `io.write`/`io.flush` no cambian:
  tienen `Result` y el programa decide qué hacer con el pipe cerrado.

- **`unit` escrito en posición de tipo no compilaba** — `extern "c" {{ fn free(p: ptr) -> unit; }}`
  se rechazaba con un mensaje que lo daba por válido (y REFERENCE §13 lo documenta), y
  `fn f() -> unit` tampoco pasaba: no hay token de tipo `unit`, así que llegaba como un nombre
  cualquiera y el checker no lo resolvía. Era un conflicto SPEC↔implementación (la SPEC decía «no
  es escribible») que se resuelve del lado útil: **la SPEC ahora lo declara escribible** y se
  resuelve como `Map`/`Channel`/`Task` (sombrea un tipo del usuario llamado así). Vale en firmas,
  tipos `fn` y externs, en los tres motores; `unit<int>` sigue siendo tipo desconocido y un
  parámetro extern `unit` sigue sin ser marshalable. En tándem: el espejo `selfhost/checker.ray`
  (que además tenía una divergencia latente de mensaje, `type unknown:` por `unknown type:`).

- **`ray fmt` movía comentarios de sitio.** Tres formas, todas destapadas al dejar el repo
  fmt-clean: el blanco que separa un banner de sección del ítem de abajo se comía (y el banner pasaba
  a leerse como su doc-comment); el comentario al final de la línea de un **campo de struct** se
  volcaba **tras el `}`**, donde queda como doc del ítem siguiente (los campos no llevaban línea en
  el AST — ahora sí, `StructDef.field_lines`); y el comentario al final de la línea de una **firma**
  bajaba al interior del cuerpo, lo que además mueve su línea (y hay marcas que dependen de ella,
  como el `// es-ok` de la política de nombres). Con esto, `src/prelude.ray` y
  `tools/registry_site.ray` —los dos últimos archivos que `ray fmt` no dejaba en paz— quedan
  formateados: **todo el `.ray` del repo es ahora un punto fijo del formateador**, y una guarda de CI
  (`tests/fmt_policy.rs`) lo asevera de aquí en adelante — distinguiendo un archivo sin formatear (lo
  arregla `ray fmt --write`) de un formateador que no converge (bug de `src/fmt.rs`).

- **`ray fmt` rompía el contenido de una cadena interpolada.** El repartir por ancho se colaba dentro
  de un `${…}`: en un template multilínea (un documento SVG/HTML, que rebasa el umbral por
  construcción) la primera llamada interpolada salía partida en varias líneas **dentro del literal**,
  cambiando el texto que el programa produce. Lo de dentro de una interpolación es contenido, no
  código: el envuelto ahora se apaga al entrar a un `${…}` y se restaura al salir.

- **Backend nativo: una `var` mutada por un closure DENTRO de `spawn`/`scope` no compilaba.** Ambos
  emiten el cuerpo del literal directamente, sin pasar por la emisión de función anónima, y con ello
  se saltaban el registro de "celdas" (B1): la variable salía como `let mut` dentro de un
  `Rc<closure>` y `rustc` la rechazaba (`E0596: cannot borrow data in an `Rc` as mutable`). La VM sí
  lo ejecutaba → era una divergencia nativo≠VM. Ahora el cuerpo de `spawn`/`scope` registra sus
  propias celdas.

- **VM: caída del GC (`index out of bounds` en `Heap::mark`) en servidores de larga vida.** Al hacer
  `spawn`, las celdas de los locales **capturados** de la fibra hija se alojaban en el heap del
  *spawner* en vez del suyo. Con heap-por-fibra ese handle cruzaba heaps: desde el arranque de la
  hija y hasta que su `InitLocal` estrenaba celda propia era una raíz del GC resuelta contra la tabla
  de slots equivocada — otro objeto si el índice cabía, pánico si no. Se disparaba cuando el spawner
  tenía un heap grande (p. ej. un `main` que siembra una base de datos y **luego** sirve): a la
  decimoquinta petición, `the len is 64 but the index is 828`.

- **Backend nativo: seis huecos de superficie** que la VM ejecutaba y el binario nativo rechazaba —
  arreglos `reverse`/`pop`/`position`, `math.atan2`/`float_bits`/`float_from_bits` y
  `fs.append_file` (existía `append_file_bytes`). El checklist `NATIVE_TRACKED_BUILTINS` los daba por
  soportados: comprobaba que estuvieran clasificados, no que tuvieran brazo. La prueba pasa a ser
  ejecutarlos (nativo ≡ VM en un test dedicado). `min`/`max` de iterador siguen fuera —bound
  `T: Ord`, la misma limitación que cualquier genérico de usuario acotado— pero ahora lo dicen.

- Binario nativo: `for i in 0..s.len()` no compilaba. En Rust, `for x in EXPR {` toma un bloque
  inicial de `EXPR` como **cuerpo** del loop, y varios builtins emiten un bloque (`len` de string,
  concatenación, `push`); ahora los extremos del rango se emiten entre paréntesis.
- Binario nativo: `for c in <string>.chars()` no compilaba (el transpilador decidía el modo de
  iteración por el tipo del ELEMENTO —`char` → `.chars()`— y lo aplicaba al `Vec<char>` ya
  materializado). Ahora lo decide el tipo del contenedor: string → `.chars()`, `[char]` → vía de
  arreglo. La VM ya lo ejecutaba bien.
- Playground web: el build wasm estaba **roto desde P0.1/M100** (aHash arrastra `getrandom`, que no
  compila a wasm32; el empaquetado `gen << 32` de handles de tareas/canales desborda el `usize` de
  32 bits; un builtin de procesos sin stub) — recompilado y verificado (núcleo + concurrencia M:1 +
  diagnósticos en inglés); el `.wasm` embarcado llevaba desde el 7 jul con mensajes en español.
- LSP: la completion tras `from std/M import `, las rutas `std/…` en posición de import y el
  **signature help** de funciones importadas de la stdlib ahora funcionan también para los módulos
  **embebidos** (antes la resolución iba solo a disco y devolvía vacío fuera del repo) — el sitio
  clave de la forma UFCS de los constructores de unidades, que exige el import sin calificar.
- Contención de fallos por tarea y `try_join` en el backend nativo; un fallo observado con `try_join`
  cuenta como manejado por el scope (M97.1).
- El almacén de tareas y el de canales liberan al consumirse/cerrarse (M98.1–M98.3): fugas de memoria en
  servicios de larga vida.
- Errores de ejecución del binario nativo con **exit 70** y mensajes idénticos a la VM (H6).
- Tope de salida anti-bomba al descomprimir (M64.2) y endurecimiento de parseo en HPACK, DNS, JWT,
  SCRAM y los clientes de BD.
- Diagnóstico dedicado para el gotcha del checker de DESIGN §55, en ambos checkers (M87).

## 1.0.0 — 2026-07-03

Primera versión estable. raylang pasó de un lenguaje de juguete (un lexer + un intérprete tree-walking) a un
lenguaje **auto-alojado**, con una VM de bytecode como motor de producto, concurrencia multicore por actores,
un ecosistema de herramientas (`ray`, gestor de paquetes, LSP, formateador, doc) y un playground en el
navegador — manteniendo la invariante de **casi cero dependencias** (solo TLS/criptografía vía `rustls`/`ring`).

### El lenguaje

- **Estáticamente tipado, orientado a expresiones** (`if`/bloques/`match` producen valor; retorno implícito),
  sintaxis de llaves. `let` inmutable / `var` mutable; **sin `null`**.
- **Errores como valores**: `Option<T>`/`Result<T,E>` + el operador `?`.
- **Tipos suma** (`enum`) y **pattern matching** exhaustivo (`match`), con guardas, `if let`, patrones
  anidados y de struct.
- **Genéricos** (funciones y tipos, con inferencia y *erasure*) y **traits** con despacho estático, *bounds*
  (paso de diccionarios), impls genéricos, métodos por defecto y **trait objects** (`dyn A + B`, con
  upcasting).
- **UFCS** (`recv.f(args)`) y **pipelines** (`x |> f(a)`); closures con captura; **inferencia local**.
- **Protocolo `Iterator`** perezoso (`map`/`filter`/`take`/`skip`/`zip`/`enumerate` + `fold`/`collect`/`sum`)
  sobre el que se re-fundan las operaciones ansiosas.
- **Datos**: arreglos `[T]`, structs, `Map<K,V>`, `Set<T>`, `Deque<T>`, `char`, `bytes`, enteros con signo/
  tamaño y operadores bit a bit.
- **Módulos** multi-archivo por directorios, con cápsulas (`mod.ray`), `pub`, `import`/`from … import`,
  re-exports y tipos por módulo.
- **Anotaciones** (`@test`, `@derive(Eq, Show, Hash)`).

### El runtime

- **VM de bytecode** (pila y marcos explícitos) como **motor de producto**, con **GC mark-and-sweep**; el
  **intérprete** queda como oráculo de validación cruzada en desarrollo.
- **TCO** (recursión de cola en O(1) de pila) en ambos motores; recursión profunda robusta.
- **Confinamiento opcional** para embeber raylang: `--fuel` (límite de instrucciones) y `--heap` (tope de
  objetos vivos).

### Concurrencia

- Modelo **CSP → actores con aislamiento de heap**: `spawn`/canales tipados (`channel`/`send`/`recv`/
  `close`/`select`), *structured concurrency* (`scope`/`join`) y cancelación.
- **Scheduler M:N multicore real** (pool de hilos; ~3,84× en 4 tareas), con `--deterministic` para salida
  reproducible. *Data-race freedom* por construcción (heap por fibra; los canales transfieren la propiedad).

### Auto-alojado (self-hosting)

- El **lexer, parser, checker, intérprete y VM de raylang están escritos en raylang** (`selfhost/`), validados
  contra el toolchain de Rust como oráculo. **Meta-circularidad**: el compilador auto-alojado se ejecuta a sí
  mismo sobre el intérprete y la VM auto-alojados.

### Ecosistema y herramientas

- **CLI `ray`**: `new/run/build/test/fmt/doc/lsp/repl/version`.
- **Gestor de paquetes**: manifiesto `ray.toml`, lockfile `ray.lock` con hashes SHA-256 (supply-chain),
  dependencias git / ruta local / transitivas.
- **stdlib `std/`** embebida (matemáticas, texto, orden, colecciones, codificación, hashing…) + un paquete
  `net` (HTTP/HTTP2, DNS, WebSocket, TLS, gRPC, Postgres, Redis, OAuth2…) como paquete adicional.
- **LSP** (diagnósticos, hover, ir-a-definición, referencias, rename, completado, signature help),
  **formateador**, **raydoc**, y clientes de editor (VSCode, Sublime, Neovim/Helix).
- **FFI** con ABI C (`extern "lib" { fn … }`, sin `libffi`).

### Seguridad y calidad

- **Compilador sin pánicos**: toda entrada → error con posición o ICE reportable; **fuzzing continuo** del
  front-end (0 crashes). Política de seguridad en `SECURITY.md`.
- **Criptografía de producción** vía `ring` (SHA/HMAC/Ed25519/AEAD); las implementaciones puras en raylang
  quedan como demostración del lenguaje.
- Casi cero dependencias de Cargo (única excepción consciente: TLS/`ring`), auditadas en CI (`cargo audit`).

### Playground web

- La VM compilada a **WebAssembly** (`wasm32`, **sin `wasm-bindgen`**) → raylang corre **en el navegador**
  (`playground/`). Alcance: lenguaje núcleo (sin red/cripto/FFI/hilos).

### Distribución

- Instalador `curl | sh` (`install.sh`) y CI de releases con binarios por plataforma (macOS, Linux, Windows).
- Licencia **MIT OR Apache-2.0**.
