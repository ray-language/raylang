# Benchmarks poliglotas

14 programas, cada uno implementado en 9 variantes de lenguaje (js, lua, php, pl, py, ray,
rb, go, rust) — más los 3 binarios compilados (nativo de Raylang, Go, Rust) — **12 archivos
por directorio** en total, verificados a que produzcan **el mismo output determinista** (mismo
checksum, comparado por diff). Todos son **autocontenidos** (generan sus propios datos, sin
ficheros ni red): así el benchmark aísla el coste de cómputo del lenguaje, no la varianza del
disco/SO.

Cada programa vive en su propio directorio (`wordcount/`, `jsonserialize/`, `treealloc/`, …)
y se agrupa por categoría (ver tabla abajo) — el mismo agrupamiento que ves en
`./bench.py list` y en el menú de `./tui.py`. Se ejecutan con el arnés poliglota en Python
(ya no depende de `hyperfine`; usa `time.perf_counter` internamente y presenta los resultados
en una tabla):

```sh
./bench.py wordcount        # o cualquier otro programa
./bench.py all              # todos
./bench.py list             # listado agrupado por categoría, con descripción
```

## Los programas, agrupados por qué miden

### Arranque

Overhead puro de arrancar el runtime/intérprete, sin cómputo real — el piso de latencia de
cada lenguaje.

| Programa | Qué mide |
|---|---|
| **`empty`** | programa vacío |
| **`print`** | un solo `print` — arranque + I/O mínimo |

### CPU / aritmética-recursión

Aritmética y llamadas a función puras, sin tocar la stdlib. Es donde más se separan los dos
motores de raylang: el binario nativo empata con Rust y Go en `loopsum` y queda a 2× en `fibrec`
(el contador de profundidad por llamada), mientras que la VM, un intérprete de bytecode sin JIT,
va de 5× a 14× por detrás del nativo.

| Programa | Qué mide |
|---|---|
| **`loopsum`** | suma con módulo en un loop de 10M iteraciones |
| **`fibonacci`** | fibonacci recursivo para n=0..9 — llamadas a función, poco trabajo |
| **`fibrec`** | fibonacci recursivo profundo `fib(34)` — stress de llamadas a función |
| **`factorial`** | factorial recursivo para n=0..9 — recursión simple |

### Datos de servicio (stdlib string + hashmap)

El trabajo real de un **servicio** (I/O/datos-bound): parsear peticiones, agregar en tablas
hash y construir respuestas — ejercita la **stdlib**, no la aritmética.

| Programa | Modela | Primitivas ejercitadas |
|---|---|---|
| **`wordcount`** | Crunch de datos: contar frecuencias sobre líneas sintéticas | `split` + hash map `get`/`insert` + `sort` (agregación) |
| **`jsonserialize`** | Ruta de **salida**: serializar N registros a JSON | `to_string` + concatenación + `push`/`join` (construcción de strings) |
| **`jsondeserialize`** | Ruta de **entrada**, contraparte de `jsonserialize`: parsear los registros | búsqueda de caracteres (`index_of`/`last_index_of`) + `substring` + `parse_int`, sin librería de JSON; las diez variantes buscan lo mismo |
| **`logparse`** | Ruta de **entrada**: parsear N líneas de log | `split` + `parse_int` + agregación en **dos** maps |

- `wordcount`: 120 000 líneas, ~1 000 claves distintas, checksum sobre claves ordenadas.
- `jsonserialize` / `jsondeserialize`: 400 000 registros `{"id":…,"name":"user…","score":…}`.
- `logparse`: 150 000 líneas `GET /api/N STATUS MS`, cuenta por status + latencia por path.

### Estructuras de datos / GC

| Programa | Qué mide |
|---|---|
| **`treealloc`** | Presión de **GC/allocator**: construir, contar y descartar muchos árboles binarios pequeños (benchmark clásico "binary-trees"). Árboles completos, profundidad 4 a 15 (min_depth=4, max_depth=14, +stretch de 15). Sin hashmaps de por medio — mide alocación pura. |

### Numérico

| Programa | Qué mide |
|---|---|
| **`sortnums`** | Ordenar un array **numérico** grande (no claves de string como en `wordcount`/`logparse`): 1 000 000 de enteros generados con un LCG determinista (MINSTD, multiplicador 48271 mod 2³¹-1). |
| **`matrixmul`** | Multiplicación de matrices 200×200 — el único workload con **punto flotante** (todo lo demás en la suite es entero puro). Valores deterministas `(i·n+j) mod 13` / `(j·n+i) mod 17`. |

### Pattern matching

| Programa | Qué mide |
|---|---|
| **`regex`** | Extracción de campos con motor de **regex** (distinto del `split` ingenuo de `logparse`): 200 000 líneas `userN GET /api/M STATUS MSms`, patrón `^user(\d+) GET /api/(\d+) (\d+) (\d+)ms$`. |

> **Nota sobre `regex`**: todas las variantes compiten motor contra motor. `regex.ray` usa el
> motor de la stdlib (`import std/regex;`), que en el binario nativo y en la VM despacha al crate
> `regex` de Rust vía ray-runtime (PERFORMANCE.md Fases 63 y 69), y `regex.rs` usa ese mismo crate
> directamente. Hasta el 17 dic 2026 `regex.rs` parseaba el patrón a mano, porque las variantes de
> Rust se compilaban con `rustc` de un solo archivo; ya no.

## Cómo se compila cada variante

El banco compara **lenguajes en igualdad de condiciones**, no configuraciones por defecto:

| Variante | Build | Allocator | Hasher de mapas |
|---|---|---|---|
| `native` | `ray build --native --release` (opt-level 3, LTO, 1 unidad de codegen) | mimalloc | aHash |
| `rs` | `cargo build --release` con ese mismo perfil ([`Cargo.toml`](Cargo.toml)) | mimalloc | aHash |
| `go` | `go build`, toolchain fijada en [`go.mod`](go.mod) (1.27.5) | runtime de Go | runtime de Go |

Las variantes `.rs` y `.go` están escritas como las escribiría alguien con experiencia buscando
rendimiento: enteros con `itoa` / `strconv.AppendInt` en vez de `format!` / `fmt.Sprintf`, un
buffer de línea reutilizado, `get_mut` antes de insertar en el mapa, `sort_unstable`. Es **más**
de lo que hace el fuente `.ray`, que arma una cadena nueva por línea con interpolación (raylang no
tiene buffer reutilizable): en caso de duda, la duda va a favor de Rust y Go.

> **Por qué se cambió (17 dic 2026).** Hasta la tabla del 16 dic las variantes `.rs` se compilaban
> con `rustc -O` —`malloc` de macOS y SipHash— y estaban escritas en la forma directa (`format!`,
> `entry(k.to_string())`), y Go era la 1.23. Con eso el nativo aparecía hasta 2× por delante de
> Rust, y esa ventaja no era del lenguaje. Medido en esta máquina (ms): de los 29.8 ms de
> `logparse.rs`, igualar perfil, allocator y hasher lo deja en 17.8, y reescribirlo en 5.2;
> `wordcount.rs` 63.9 → 38.6 → 17.7; `treealloc.rs` 28.4 → 13.4 solo con mimalloc. Al revés, el
> nativo sin mimalloc ni aHash pasa de 14.6 a 23.4 ms en `logparse` y de 22.7 a 40.2 en
> `treealloc`. La corrida anterior queda archivada en
> [`results/2026-12-16-v1.27.137.md`](results/2026-12-16-v1.27.137.md).

## Resultados (17 dic 2026 — M3 Pro, 1.27.137, mediana de 10 corridas, 5 de calentamiento)

> Corrida archivada completa (export de `bench.py --export-md`, todas las tablas y el entorno):
> [`results/2026-12-17-v1.27.137.md`](results/2026-12-17-v1.27.137.md) — las 10 variantes en las
> mismas corridas, `ray` = **el binario oficial de la release 1.27.137**, node 26.15, go 1.27.5,
> rustc 1.100. Máquina en reposo y enchufada. Todas las variantes hicieron sus 10 corridas salvo
> perl en `fibrec` (5) y `treealloc` (6), recortado por el presupuesto de 5 s.
>
> **Alcance.** Una sola máquina y un solo sistema: Apple M3 Pro, macOS 26, arm64. No hay todavía
> una corrida en Linux ni en x86-64, y las proporciones pueden cambiar allí (otro `malloc` de
> sistema para Go y los intérpretes, otro planificador, otra CPU). Léase como «en esta máquina».
> Referencias anteriores: [`results/2026-12-16-v1.27.137.md`](results/2026-12-16-v1.27.137.md) (la
> misma release con las variantes de Rust y Go de antes; ver «Cómo se compila cada variante»),
> [`results/2026-12-14-v1.27.135.md`](results/2026-12-14-v1.27.135.md),
> [`results/2026-10-27-v1.27.85.md`](results/2026-10-27-v1.27.85.md),
> [`results/2026-10-26-v1.27.84.md`](results/2026-10-26-v1.27.84.md),
> [`results/2026-10-26-v1.27.83.md`](results/2026-10-26-v1.27.83.md)
> (la corrida que destapó el coste del contador de profundidad, M430),
> [`results/2026-09-22-v1.27.5.md`](results/2026-09-22-v1.27.5.md) y
> [`results/2026-09-22-v1.27.5-pgo.md`](results/2026-09-22-v1.27.5-pgo.md) (VM con build PGO),
> [`results/2026-09-10-v1.14.0.md`](results/2026-09-10-v1.14.0.md) y
> [`results/2026-07-30-arco-vm.md`](results/2026-07-30-arco-vm.md).

Suite completa con el arnés actual (auto-medición: los 12 programas de cómputo cronometran su
propio workload, así que **no** cuentan el arranque del runtime; `empty`/`print` sí lo miden, que
es justo lo que evalúan). `ray` = la VM; `native` = `ray build --native --release`, que desde el
arco F enlaza **fibras M:N** por defecto.

**Tiempo del binario nativo frente a los compilados y a node** (× = cuántas veces más lento que
`native`; <1 significa que nos gana):

| Programa | native | vs node | vs go | vs rust | VM ÷ native |
|---|---|---|---|---|---|
| `loopsum` | **27.5 ms** 🥇 | 9.01× | 1.00× (empate) | 1.00× (empate) | 4.8× |
| `fibrec` | 29.3 ms | **1.19×** | 0.56× | 0.49× | 13.9× |
| `wordcount` | 33.5 ms | 3.48× | **1.04×** | 0.51× | 4.2× |
| `jsonserialize` | 13.3 ms | **3.85×** | **1.22×** | 0.77× | 5.9× |
| `jsondeserialize` | 41.4 ms | **2.12×** | 0.46× | 0.67× | 5.9× |
| `logparse` | 14.2 ms | 3.13× | 0.76× | 0.37× | 4.1× |
| `treealloc` | 22.5 ms | 0.76× | 0.68× | 0.59× | 14.4× |
| `sortnums` | 18.1 ms | 5.02× | **3.50×** | 0.96× | 3.3× |
| `matrixmul` | 5.8 ms | **3.37×** | **1.44×** | 0.97× (empate) | 2.3× |
| `regex` | 50.6 ms | 1.01× (empate) | **1.15×** | 0.45× | 4.0× |

**Tiempos absolutos de la misma corrida** (mediana, ms):

| Programa | nativo | rust | go | node | VM |
|---|---|---|---|---|---|
| `loopsum` | 27.5 | 27.5 | 27.6 | 247.7 | 132.1 |
| `fibrec` | 29.3 | 14.2 | 16.4 | 34.8 | 408.0 |
| `wordcount` | 33.5 | 17.0 | 34.7 | 116.5 | 140.7 |
| `jsonserialize` | 13.3 | 10.2 | 16.2 | 51.2 | 78.0 |
| `jsondeserialize` | 41.4 | 27.7 | 19.2 | 87.7 | 246.3 |
| `logparse` | 14.2 | 5.2 | 10.8 | 44.5 | 58.6 |
| `treealloc` | 22.5 | 13.4 | 15.3 | 17.0 | 324.9 |
| `sortnums` | 18.1 | 17.4 | 63.4 | 90.9 | 59.6 |
| `matrixmul` | 5.8 | 5.6 | 8.4 | 19.5 | 13.6 |
| `regex` | 50.6 | 22.8 | 58.2 | 51.0 | 204.1 |

**Memoria pico del proceso** (RSS, mediana, MB; runtime incluido):

| Programa | nativo | rust | go | node | VM |
|---|---|---|---|---|---|
| `empty` (base del runtime) | 3.0 | 1.8 | 3.5 | 38.3 | 17.5 |
| `loopsum` | 3.3 | 1.9 | 4.0 | 44.3 | 18.9 |
| `fibrec` | 3.3 | 1.9 | 4.0 | 42.3 | 19.2 |
| `wordcount` | 3.5 | 2.2 | 9.1 | 45.4 | 19.3 |
| `jsonserialize` | 50.9 | 46.3 | 47.3 | 216.3 | 91.5 |
| `jsondeserialize` | 3.3 | 1.9 | 4.0 | 60.9 | 18.9 |
| `logparse` | 3.5 | 2.0 | 6.2 | 45.7 | 19.1 |
| `treealloc` | 6.3 | 2.9 | 10.3 | 53.6 | 52.7 |
| `sortnums` | 26.6 | 9.5 | 12.2 | 47.3 | 42.3 |
| `matrixmul` | 4.9 | 3.0 | 5.1 | 46.5 | 20.4 |
| `regex` | 4.2 | 2.8 | 10.2 | 53.6 | 22.8 |

Las diez variantes, con mínimo, máximo y dispersión, están en la corrida archivada.

> **Con qué build se mide la VM.** La columna **VM ÷ native** sale aquí de la **release plana**,
> la que instala cualquiera. Un build **PGO** de `ray` (`make pgo`; guía en
> [docs/build.md §3](../../docs/build.md#3-pgo-toolspgosh)) rendía entre un 10 % y un 26 % más en
> septiembre; con el Rust con que se construyen hoy las releases (1.100) ya no gana nada medible
> (PERFORMANCE.md §31), así que la release plana es la referencia. El binario **nativo** no
> depende del build de la toolchain: lo compila `rustc` con su propio LTO.

- **Frente a Rust, en igualdad de condiciones, el nativo empata o pierde.** Empata donde el
  programa es aritmética y bucles (`loopsum`, `matrixmul`) y queda a un 4 % en `sortnums`; en
  cadenas, mapas y alocación Rust es de 1.3× a 2.7× más rápido (`jsonserialize` 0.77×,
  `jsondeserialize` 0.67×, `treealloc` 0.59×, `wordcount` 0.51×, `logparse` 0.37×), y 2× en
  `fibrec` y `regex`. Es lo esperable de un lenguaje que se transpila a Rust: el techo es Rust, y
  la distancia es lo que cuestan las cadenas inmutables con conteo de referencias (`Rc<str>` nuevo
  por línea y por campo, donde Rust rebana sin copiar y reutiliza el buffer), la aritmética
  comprobada y el contador de profundidad.
- **Frente a Go 1.27: gana en cinco** (`sortnums` 3.50×, `matrixmul` 1.44×, `jsonserialize` 1.22×,
  `regex` 1.15×, `wordcount` 1.04×), **empata en uno** (`loopsum`) **y pierde en cuatro**
  (`logparse` 0.76×, `treealloc` 0.68×, `fibrec` 0.56×, `jsondeserialize` 0.46×).
- **Le gana a node en 8 de los 10** programas de cómputo (de 1.19× a 9×), empata en `regex` y
  pierde en `treealloc` (0.76×). `sortnums.js` ordena ahora un `Int32Array` (antes un `Array` con
  comparador: de 21× a 5×).
- **Qué movieron 1.27.136 y 1.27.137 en raylang** (frente a 1.27.85, misma máquina). En el nativo
  (PERFORMANCE.md §34–§38): `jsonserialize` 25.6 → 13.3 ms (la interpolación de enteros ya no pasa
  por `core::fmt`), `jsondeserialize` 62.1 → 41.4 ms (`index_of` sin buscador en textos cortos y
  cadenas prestadas sin clonar), `logparse` 19.5 → 14.2 ms y `regex` 59.4 → 50.6 ms. En la VM
  (§32–§33, el núcleo caliente y la aritmética a tres direcciones): `loopsum` 449 → 132 ms,
  `fibrec` 644 → 408, `treealloc` 597 → 325, `sortnums` 137 → 60, `regex` 298 → 204, `matrixmul`
  18.3 → 13.6, `jsondeserialize` 301 → 246, `logparse` 71.7 → 58.6; `wordcount` no se mueve.
- **El contador de profundidad pesa en dos de los diez programas**, `fibrec` y `treealloc`. Es
  lo que cuesta cortar la recursión profunda con el mismo error que la VM en vez de con un SIGBUS
  (incremento, guardado y decremento por llamada; PERFORMANCE.md §23). Medido con `--fast`, que
  quita el contador y la aritmética comprobada: `fibrec` 29.2 → 14.4 ms, lo mismo que Rust (14.6);
  `treealloc` 23.1 → 17.9 ms, que pasa de 0.57× a 0.71× de Rust (12.8) — ahí lo que queda es la
  alocación con conteo de referencias. La cifra de `--fast` es una cota superior del contador,
  porque también quita las comprobaciones de desbordamiento.
- **Arranque** (proceso completo, sin auto-medición): `empty` **2.5 ms, #3 de 10** — tras Rust
  (2.2 ms) y Go (2.3 ms) y por delante de lua (2.7 ms), con 3.0 MB de RSS pico (los workers del
  scheduler de fibras, M329; IDEAS §118); la VM arranca en 8.6 ms con 17.5 MB.

**Ranking combinado (tiempo × memoria, media geométrica)**. La cifra de referencia es la media
geométrica del score sobre **los 10 programas de cómputo** de la tabla: Rust 1.07,
**nativo 1.77**, Go 2.02, Lua 3.92, Perl 7.54, PHP 8.11, Node 8.56, **VM 8.61**, Python 9.86,
Ruby 11.65. Separada en sus dos mitades: en tiempo el nativo empata con Go (1.62× del líder ambos)
y Rust queda en 1.04×; en memoria el nativo usa menos que Go (1.93× contra 2.52×) y más que Rust
(1.11×). Quedan fuera de esa media, a propósito, `empty` y `print` (miden arranque, dato aparte:
ver arriba) y `fibonacci` y `factorial` (duran 20 µs y su orden es ruido); con los 14 programas
las cifras serían Rust 1.08, nativo 1.76, Go 1.97, VM 7.71, Python 7.95, Node 12.73 — el arranque
favorece a la VM y castiga a Node. Por programa, el nativo queda **#2 en ocho** de los diez
(`loopsum`, `wordcount`, `jsonserialize`, `logparse`, `treealloc`, `sortnums`, `matrixmul`,
`regex`) y #3 en `fibrec` y `jsondeserialize`.

### Lectura

- **El backend nativo cambió la categoría del proyecto.** La tabla de julio de este README (arco
  P0) medía la VM contra intérpretes y celebraba "2.0–2.7× del líder". Hoy la comparación
  relevante es contra **binarios compilados**: a la par de Go 1.27 en el conjunto, y entre 1× y
  2.7× de un Rust escrito con cuidado.
- **Lo que raylang pone por defecto importa.** mimalloc y aHash van enlazados sin que el usuario
  haga nada, y el código directo (interpolación, `split`, `Map.add_to`) ya sale por el camino
  rápido. Un Rust escrito igual de directo y compilado con `rustc -O` queda 1.1–2× **por detrás**
  del nativo (la tabla del 16 dic); llegar a los números de arriba exige en Rust elegir allocator
  y hasher y escribir el bucle a mano.
- **La VM sigue siendo el motor de desarrollo**, y su distancia al nativo dice para qué es cada
  uno: 2–6× en casi toda la suite (bucles, datos de servicio, numérico) y 14× solo donde manda la
  llamada recursiva o la alocación (`fibrec`, `treealloc`). En octubre los micro de cómputo puro
  estaban a 16–25×. El modelo *dev = VM / deploy = nativo* no es un eslogan: es esta tabla.
- **Las fibras M:N salen gratis en cómputo.** A/B del mismo programa con y sin `--without fibers`
  (mediana de 15 corridas, sep 2026): `fibrec` +0.4%, `wordcount` +1.9%, `treealloc` −2.3% — todo
  dentro del ruido — y el arranque de `empty` incluso mejora (1.57 vs 1.97 ms, porque el modelo de
  fibras no levanta el hilo worker que sí crea el de hilo-por-tarea). Su beneficio está en
  concurrencia e I/O, y no se paga en los programas secuenciales.
- **Dónde queda trabajo**: las cadenas (un `Rc<str>` nuevo por línea y por campo extraído es la
  distancia con Rust y Go en `logparse`, `wordcount` y `jsondeserialize`); `fibrec` y `treealloc`
  —dos de los diez— pagan además el contador de profundidad: la mitad del tiempo de `fibrec` y un
  23 % del de `treealloc` (PERFORMANCE.md §7 y §23: quitarlo del todo exige pasar la profundidad
  como argumento oculto, un cambio de modelo que hoy no compensa). Plan en
  `raylang/PERFORMANCE.md`.

### Reproducir

```sh
# compilar primero los binarios nativos (.ray), Go (.go) y Rust (.rs, con Cargo: la primera vez
# baja mimalloc, ahash, itoa y regex) de cada directorio:
./build-all.sh

# tiempo Y memoria de los tres, con export a markdown (una sola pasada: cada
# corrida cronometra y mide RSS a la vez, así ambas tablas son de las MISMAS
# corridas):
./bench.py wordcount --export-md /tmp/wc.md
./bench.py jsonserialize --export-md /tmp/js.md
./bench.py logparse --export-md /tmp/lp.md
```

## Scripts

| Script | Qué mide | Cómo |
|---|---|---|
| **`build-all.sh`** | — | Compila todos los `.ray` (`ray build --native --release`) y `.go` (`go build`) de cada subdirectorio, y las variantes `.rs` con Cargo (`Cargo.toml` de este directorio) |
| **`bench.py`** | Tiempo + memoria en un solo set de corridas | `time.perf_counter` alrededor de un spawn directo y `ru_maxrss` del `wait4` de ESA misma corrida; tablas con mediana/mín/máx/MAD/ratio más un ranking combinado |
| **`tui.py`** | Tiempo + memoria + ranking, interactivo | Interfaz de texto con `curses`: selector de programa/variantes/corridas con teclado, progreso en vivo y gráficos de barras finales |
| **`benchlib.py`** | — | Módulo compartido: descubrimiento de programas/variantes, formato de tabla, export a Markdown/CSV, config |
| **`settings.toml`** | — | Activa/desactiva variantes de lenguaje y fija defaults de `--runs`/`--warmup`, de forma persistente |

### Metodología de medición

- **Auto-medición del cómputo (marcador `bench_ns`)**: cada programa que no es de Arranque
  cronometra su propio workload con un reloj monotónico y emite `bench_ns=<int>` por stderr como
  última acción; el harness usa ese valor como tiempo. Así "tiempo" mide SOLO cómputo, sin el
  arranque del runtime (los ~45 ms de node, los ~16 ms de python, etc.). Los programas de
  Arranque (`empty`, `print`) no llevan marcador y siguen midiendo el proceso completo — esa
  categoría existe justamente para eso. stdout no participa, así que la verificación de output
  por diff sigue intacta. La memoria sigue siendo del proceso completo (RSS pico, runtime
  incluido). Asterisco: lua no tiene reloj de pared monotónico en su stdlib, usa `os.clock()`
  (tiempo de CPU) — equivalente en estos workloads single-thread CPU-bound.
- **Spawn directo, sin intermediarios**: cada corrida se lanza con `posix_spawnp` y se espera con
  `wait4`, sin shell ni wrapper (`/usr/bin/time`) en el medio — el overhead ajeno al programa es
  <1 ms (con wrapper eran ~3-5 ms, más que la señal de los binarios más rápidos). Del `rusage` del
  mismo `wait4` salen la memoria pico (`ru_maxrss`) y el tiempo de CPU: pared, memoria y CPU son
  siempre de la misma corrida. *(Nota: `ru_maxrss` no es idéntico al "peak memory footprint" que
  reportaba `/usr/bin/time -l` — los números de memoria no son comparables con exports anteriores
  a este cambio.)*
- **Presupuesto de tiempo por variante** (`budget_s` en `[bench]`, `--budget` en CLI, default
  5 s; 0 = sin límite): estilo hyperfine, el número de corridas se adapta al costo de cada
  variante. Al coste observado (pared ÷ corridas, warmup incluido) se planifican cuantas muestras
  quepan en el presupuesto —nunca menos de 5 medidas ni de 1 warmup— y se **reparten
  uniformemente entre las rondas de la sesión** (la variante salta las rondas que no le tocan).
  Las rápidas hacen sus `runs` completas; las lentas no marcan el ritmo de la sesión.
  *(Corrección, 30 jul 2026: hasta esa fecha el presupuesto cortaba la COLA — la variante corría
  las primeras N rondas y paraba — lo que bajo deriva de la sesión sesgaba su mediana respecto a
  las que muestreaban la sesión entera, de forma aleatoria y **sin marcarlo en la tabla**. Medido
  al arreglarlo: `fibrec.ray` daba 636 ms con el corte por prefijo y 750–762 ms con muestreo
  completo o repartido — un −17% ficticio. Las filas recortadas ahora muestrean el mismo entorno
  que las completas, la columna **Corridas** (`n/runs ⚠`) lo hace visible en todas las tablas, y
  el pie avisa por cada variante recortada.)* Para una medición que vaya a citarse en
  `PERFORMANCE.md`, sigue valiendo la regla de oro: `--budget 0` y que Corridas marque `n/n`.
- **Rondas intercaladas con rotación** (`A B C / B C A / ...`): el drift ambiental (térmico,
  procesos de fondo) se reparte entre todas las variantes en vez de caer entero sobre una, y la
  rotación elimina el sesgo de posición. El warmup son las primeras rondas completas.
- **Mediana y MAD**, no media y σ: en un workload determinista el ruido solo suma, así que un
  outlier arrastra la media pero no la mediana. El mínimo es el mejor estimador del costo sin
  interferencia.
- **Empates técnicos**: variantes cuyas ventanas `mediana ± max(2·MAD, 0.5%)` se solapan en tiempo
  y memoria comparten puesto en el ranking (`#1=`) — no se proclama ganador por diferencias del
  orden del ruido.
- **Avisos de sesión contaminada**: si >10% de las muestras son outliers (`> mediana+3·MAD`) o
  tienen pared ≫ CPU (desalojo del SO), la tabla lo marca con `⚠` — mejor repetir esa sesión.
- **Metadatos en los exports**: fecha, CPU, OS, versiones de cada runtime y `runs/warmup` quedan
  registrados en el Markdown/CSV; sin eso un resultado no es comparable con el del mes que viene.

`build-all.sh` compila en paralelo (un job por core): compilar no es medir, ahí el multicore
es gratis. Las corridas medidas son SIEMPRE seriales — variantes concurrentes se pelean por
caché/memoria/térmica y en Apple Silicon caen en E-cores: velocidad a cambio de exactitud, no.

Consejos de higiene al correr: equipo enchufado (sin Low Power Mode), sin compilaciones ni apps
pesadas en paralelo, y descartar la primera sesión tras un reboot (caches fríos).

`bench.py` (línea de comandos) y `tui.py` (interactivo) comparten el mismo arnés
(`benchlib.py`) y la misma interfaz:

```sh
./bench.py                 # lista los programas y pregunta cuál medir
./bench.py list            # solo lista
./bench.py <n>             # por número del listado
./bench.py <nombre>        # todas las variantes de <nombre>
./bench.py all             # todos los programas

# flags: --runs N --warmup N --exclude "a b c" --export-md FILE --export-csv FILE
#        --prepare CMD (o --clean, atajo de --prepare "sync")
```

### Interfaz interactiva (TUI)

`./tui.py` levanta una interfaz de texto (solo stdlib, `curses` — sin dependencias que instalar)
para no tener que memorizar flags:

```sh
./tui.py
```

El menú principal es solo **elegir programa** (o "ejecutar todos") — `enter` corre el benchmark
directo, sin pasos intermedios. La esquina superior derecha muestra un panel de configuración
persistente (`10r/5w/5s · 10/10 lenguajes`); presionando **`s`** en cualquier momento se abre la
pantalla de **Configuración** (lenguajes a incluir, corridas, calentamiento), que queda guardada
para las corridas siguientes hasta que se vuelva a cambiar o se cierre la TUI.

Al elegir un programa: corre con **barras de progreso en vivo** por variante → pantalla de
**resultados** con gráficos de barras (tiempo, memoria) coloreados por puesto (verde = mejor,
rojo = peor) y la tabla de **ranking combinado**, con scroll (`↑`/`↓`) si no entra en la terminal.
`q`/`esc` vuelve un paso atrás en cualquier pantalla; desde el menú principal sale del programa.

### Activar/desactivar lenguajes

`settings.toml` (raíz del proyecto) controla qué variantes participan en `list`/`choose`/`bench`,
de forma persistente (sin repetir `--exclude` en cada corrida):

```toml
native = true   # binario nativo (ray build --native)
go     = true   # binario compilado (go build)
rs     = true   # binario compilado (cargo --release: opt3 + LTO, mimalloc, aHash)
js     = true   # node
lua    = true   # lua
php    = true   # php
pl     = true   # perl
py     = true   # python3
ray    = true   # ray run (la VM, intérprete de bytecode)
rb     = true   # ruby

# Defaults de corridas/calentamiento (se pueden sobreescribir con --runs/--warmup).
[bench]
runs     = 10   # corridas medidas por variante (tope si hay presupuesto)
warmup   = 5    # corridas de calentamiento descartadas
budget_s = 5    # presupuesto de pared por variante en segundos (0 = sin límite)
```

Poner una clave de lenguaje en `false` la excluye en `bench.py` y en `tui.py`; se combina con
`--exclude` si también se pasa por línea de comandos. Un lenguaje habilitado cuyo intérprete no
esté instalado en la máquina no rompe la corrida: `variants_for` lo omite con un aviso, así que
el default commiteado deja los nueve activos y cada máquina mide lo que tiene.
La tabla `[bench]` fija los valores por defecto de `--runs`/`--warmup`; un flag explícito en la línea de comandos siempre gana sobre el config. Si el archivo no existe, todas
las variantes quedan habilitadas y se usan los mismos valores (10 corridas, 5 de calentamiento,
5 s de presupuesto): son los de todas las tablas de este README.
