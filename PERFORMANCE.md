# PERFORMANCE.md — plan para llevar raylang a la liga de Node/Go

> **Decisión (14 jul 2026, fijada con el usuario)**: el lenguaje está completo y gusta;
> el perfil académico queda atrás del todo. **De ahora en adelante el objetivo nº 1 es
> RENDIMIENTO.** Este documento recoge todas las propuestas — de la más barata a la más
> radical — ordenadas en arcos ejecutables. La disciplina de siempre se mantiene:
> **incremental, midiendo** (benchmarks + oráculo), se conserva solo lo que supera el ruido.

## 0. Dónde estamos (resumen, jul 2026)

⚠️ **La tabla de §1 es el PUNTO DE PARTIDA del 14 de julio, no el estado actual.** Se conserva
porque es la línea base contra la que se mide todo lo demás. Lo conseguido desde entonces, arco a
arco (el detalle y las mediciones, en §3):

| Frente | Dónde estábamos | Dónde estamos |
|---|---|---|
| **Motor** | solo la VM | **binario nativo** (`ray build --native`), byte-idéntico: 3–5× la VM (release plana) en cargas de servicio y 16–25× en cómputo puro; gana a node en 8 de 10 programas, a Go en 7 y a `rustc -O` en 5 (27 oct 2026, 1.27.85, `benchmarks/poly/README.md`) |
| **VM** | `Map` alocando en el camino caliente, SipHash | aHash + `get_or`/`add_to`, superinstrucciones por histograma (−19/−28%), PGO (−5/−9%), `ConcatN`, fusión de `Option`, fast-paths ASCII, `IntArray` (−68% RSS) |
| **Concurrencia nativa** | hilo por tarea (~265 KB/conexión) | **fibras M:N** por defecto (corosensei + reactor), ~21 KB/conexión y 350× menos CPU en esperas ociosas |
| **Web** | servidor propio sin cifra comparable | framework a **~188k req/s** — 93% de axum, p50/p99.9 empatadas, 1,5× Go+chi |
| **Memoria** | fuga de ~1 KB por request en la VM | almacenes de tareas y canales que liberan; gate de RSS en el banco |
| **Banco** | script del usuario, fuera del repo | `benchmarks/poly/` + banco de carga web con generador remoto, medianas y MAD, y gates de regresión de tiempo y memoria |

### 0.1 Medición de referencia — suite poliglota completa (29 jul 2026, post-fibras)

Primera corrida completa de los 14 programas con el arnés actual **después** del arco F (fibras
por defecto en el binario nativo). M3 Pro, mediana de 10 corridas + 5 de calentamiento; los 12
programas de cómputo se **auto-cronometran** (no cuentan el arranque del runtime), `empty`/`print`
miden proceso completo. Tablas completas en `benchmarks/poly/README.md`.

| Programa | native | vs node | vs go | vs rustc -O | VM ÷ native |
|---|---|---|---|---|---|
| `loopsum` | **29.9 ms** 🥇 | 9.01× | 1.00× (empate) | 1.00× (empate) | 13.9× |
| `fibrec` | 19.5 ms | 2.10× | 0.89× | 0.81× | 28× |
| `wordcount` | **40.3 ms** 🥇 | 3.22× | **1.18×** | **1.55×** | 4.0× |
| `jsonserialize` | 32.1 ms | 2.35× | 0.90× | 0.88× | 2.6× |
| `jsondeserialize` | 79.2 ms | 1.22× | 0.59× | 0.63× | 3.1× |
| `logparse` | **23.9 ms** 🥇 | 2.17× | 1.00× (empate) | **1.36×** | 2.8× |
| `treealloc` | **19.6 ms** 🥇 | 1.12× | **1.56×** | **1.47×** | 26× |
| `sortnums` | **20.6 ms** 🥇 | 22.68× | **3.85×** | **1.18×** | 6.5× |
| `matrixmul` | **6.5 ms** 🥇 | **4.05×** | **1.33×** | 0.99× (empate) | 2.8× |
| `regex` | 68.4 ms | 0.97× | **1.19×** | 0.40× | 4.0× |

*(× = veces más lento que `native`; <1 = nos gana. Las filas de `matrixmul` —Fase 67— y de
`wordcount`/`jsondeserialize`/`logparse`/`regex` —Fase 68— son las re-mediciones tras N6 y las
fusiones N-D/R6, del mismo día y el mismo arnés; la corrida original está en el historial. El
`VM ÷ native` de `regex` era 284× hasta R7 —Fase 69: la VM despacha al crate `regex` como el
nativo— que lo dejó en 5.5× (18.05 s → 348 ms, arnés del banco); el de `matrixmul` era 117×
hasta MM4 —Fase 70: kernel `DotRange` con deopt— que lo dejó en 4.1× (664 → 23.9 ms, empate
estadístico con node); la columna entera se re-midió tras V9
—Fase 71: ronda 5 de superinstrucciones + camino de llamada— y V10 —Fase 72: el cuerpo del
despacho inlineado (la closure por instrucción que LLVM no fundía)— que juntas la bajaron un
25–45% en toda la tabla.)*

- **Gana a node en 9 de 10**; el décimo (`regex`) queda a un 3% (0.97×) contra el motor C++ de V8,
  y la variante rust de ese bench parsea A MANO (con el crate `regex`, Rust puro cuesta ~49 ms —
  el 0.40× de la tabla no es motor contra motor).
- **Gana a Go en cinco** (`sortnums` 3.85×, `treealloc` 1.56×, `matrixmul` 1.33×, `regex` 1.19×,
  `wordcount` 1.18×) **y empata en dos** (`loopsum`, `logparse`); **a `rustc -O` en cuatro**
  (`wordcount` 1.55×, `treealloc` 1.47×, `logparse` 1.36×, `sortnums` 1.18×) **y empata en dos**
  (`loopsum`, `matrixmul`). El hueco que queda es `jsondeserialize` (0.59× de Go — la construcción
  de la línea y el slicing sin vistas).
- **Arranque**: `empty` **1.96 ms, #1 de 10** (rustc 2.10, Go 2.17), 1.8 MB de RSS.
- **Ranking combinado tiempo×memoria: #1 o #2 en 11 de los 12 programas** (#1 en `wordcount` y `logparse`), #3 en el restante (`jsonserialize`).
- **Re-medición del 22 sep 2026 (1.27.5)**: las razones frente a node/Go/rustc son las de julio
  dentro del ruido (la máquina dio ese día un 8–15 % más lento en TODO, Go y rustc incluidos). La
  VM se mide con build **PGO** (`make pgo`, docs/build.md §3): la release plana rinde un 10–26 %
  menos en cómputo puro (`loopsum` 473 → 395 ms, `fibrec` 721 → 532 ms con PGO), y con PGO iguala
  la corrida de sep 10 en cómputo y mejora un 14–27 % en cargas de servicio (`wordcount`,
  `jsonserialize`, `logparse`). La única regresión real que queda es el **arranque de la VM**:
  4.1 ms (1.0.0) → 6.4 ms (desde 1.14), pendiente de arco.
- **Re-medición del 26 oct 2026 (1.27.84, `benchmarks/poly/results/2026-10-26-v1.27.84.md`)**: todo
  mejora o se mantiene frente al 22 sep salvo lo que paga el contador de profundidad de M295 (§7,
  §23): `fibrec` nativo 19,5 → 28,5 ms (43,6 en 1.27.83, antes de M430) y `treealloc` 19,6 → 23,9,
  que con un node 26 más rápido (21,9 → 17,4) pasa de ganarle a perder 0,73×. Arranque: `empty`
  nativo 2,06 ms, #3 tras rustc 1,73 y Go 1,83 (toolchains nuevos; en sep era #1). La VM, 6,55 ms.
- **Re-medición del 27 oct 2026 (1.27.85, `benchmarks/poly/results/2026-10-27-v1.27.85.md`)**, tras
  M431–M433 (§24–§25): `jsondeserialize` nativo 77,6 → 62,1 ms (0,57× → 0,70× de Go) con la variante
  `.ray` que busca como Go/Rust, `jsonserialize` 27,0 → 25,6 (gana a Go y a Rust; antes empate),
  `logparse` 20,9 → 19,5, `wordcount` 35,4 → 34,7 (VM 173 → 141); el resto ±3 %. Memoria pico del
  banco sin cambio. Global (media geométrica del score tiempo × memoria sobre 14 programas): Rust
  1,11, nativo 1,64, Go 1,97; VM 7,82.

**Las fibras salen gratis en cómputo** (A/B del mismo programa con y sin `--without fibers`,
mediana de 15 corridas): `fibrec` +0.4%, `wordcount` +1.9%, `treealloc` −2.3% — ruido — y el
arranque de `empty` **mejora** (1.57 vs 1.97 ms: el modelo de fibras no levanta el hilo worker que
sí crea el de hilo-por-tarea). Su beneficio vive en concurrencia/IO (F1–F5), y no lo pagan los
programas secuenciales.

> ⚠️ **Corrección de una cifra publicada.** Hasta hoy se citaba "el nativo le gana a node por
> **4.2×** en cómputo puro" (§3, re-medición del 19 jul con hyperfine). Ese número medía el
> **proceso completo**, así que incluía los ~45 ms de arranque de node. Con el arnés actual, que
> cronometra solo el workload, la ventaja real en `fibrec` es **2.21×**; la ventaja de arranque
> sigue siendo real pero se cuenta aparte, en `empty`/`print`. La cifra vigente para cómputo puro
> es **2.2× (fibrec) y 9.1× (loopsum)**.

Lo que **sigue abierto** está en §3 (arcos no cerrados) y §4 (ideas fuera de la caja).

## 1. Punto de partida (medido, jul 2026)

Benchmark poliglota (M3) contra node/php/lua/python/ruby/perl/go/rust. El arnés vive **en el
repo**: `benchmarks/poly/` (importado el 27 jul 2026 desde el directorio de trabajo del usuario,
donde estas cifras se midieron con hyperfine/best-of-N; el arnés actual ya no usa hyperfine —
ver `benchmarks/poly/README.md` §Metodología). Las cifras de esta tabla y las de §6 son
anteriores a la importación y no se han vuelto a medir con el arnés nuevo:

| Workload | Qué mide | ray vs líder | Puesto |
|---|---|---|---|
| arranque | binario nativo, sin warm-up | **~3 ms, top-3** | 🥉 |
| `fibrec` (fib 34) | llamada/despacho puros | 12.5× tras node | 6/7 |
| `loopsum` (10M) | aritmética | 8.3× tras php | 7/7 |
| `jsonserialize` | **servicios**: construir respuestas | 2.9× tras perl (bate a ruby 3×) | 6/7 |
| `logparse` | **servicios**: parsear entrada | 4.9× | 7/7 |
| `wordcount` | **servicios**: agregación en map | **9.7×** | 7/7 |

**Atribución medida** (experimento de aislamiento): en `wordcount`, el **Map se come el
68 %** (1002→321 ms al quitarlo); el resto es el impuesto general de intérprete (~2–3×,
el mismo múltiplo de `jsonserialize`). Node gana `fibrec` por JIT.

**Causas raíz confirmadas en el código** (no especulación):
- `m.get(k)` = **2 alocaciones de GC por acceso** (el opcode `MapGet` construye
  `Vec`+`Obj::Array`, `src/vm.rs:991`; el prelude lo envuelve en `Option` = otra) + clon
  de la clave (`heap_to_key`) + el `insert` re-hashea la misma clave. Un contador
  `m.insert(k, m.get(k).unwrap_or(0)+1)` paga ~4 allocs + 3 hashes por palabra.
- El Map usa el **SipHash** por defecto de Rust (`src/gc.rs:150`) — anti-DoS, 2–5× más
  lento que FxHash/aHash sobre claves string cortas.
- El lazo de la VM ya está exprimido en su forma actual: el ledger de IDEAS.md §11/§45
  refutó por medición los inlines (Opt.14), registerizar ip (Opt.17), etc. Lo que queda
  es **estructural**: representación de datos y codegen.

## 2. El activo estratégico: tipos estáticos + erasure

La carta que ray tiene y ningún rival del benchmark tiene: **es estáticamente tipado**.
Todo lo que hace difícil un JIT/optimizador de JS/Ruby/PHP — especular tipos, hidden
classes, inline caches polimórficas, deopt storms — aquí es **casi gratis o innecesario**:

- `fn fib(n: int)` puede compilar a enteros nativos con **cero guardas de tipo**.
- El offset de cada campo de struct se conoce **en compilación** (no hay shapes dinámicas).
- El checker ya calcula la sustitución σ en cada sitio de llamada genérica → puede
  **monomorfizar** selectivamente (hoy borra; podría especializar).
- `[int]` puede ser un `Vec<i64>` plano (unboxed), no un arreglo de valores etiquetados.

Además el proyecto tiene la infraestructura de validación perfecta para un backend
nuevo: **dos motores + oráculo conductual + goldens + self-hosting como test de estrés**.
Un backend nativo se valida contra todo eso "gratis". Y las **deps de Cargo son
aceptables** (precedente ring/rusqlite) → Cranelift/ahash están sobre la mesa.

## 3. Los arcos, por ROI

### Arco P0 — matar las alocaciones tontas del camino caliente (barato, semanas)

El 68 % de `wordcount` no es "el intérprete es lento", es **basura por acceso**. Nada de
esto toca la semántica; oráculo intacto.

| # | Propuesta | Detalle | Gana |
|---|---|---|---|
| P0.1 | **aHash en `Obj::Map`** ✅ **HECHA** (14 jul) | alias `MapStore` con `ahash::RandomState` en ambos motores (dep `ahash`, ya transitiva; runtime-rng → resistencia a hash-flooding intacta). **Medido**: neutra sobre el camino con-allocs (el hashing NO dominaba), pero **−4.5% aislada** sobre el camino sin allocs (get_or) — enmascarada por las allocs, aflora al quitarlas (crecerá con P0.3+). Se conserva | −4.5% (crece) |
| P0.2 | **`get_or` sin alocar** ✅ **HECHA** (14 jul) | opcode `MapGetOr` + primitivo `__get_or` + método de prelude `get_or(m,k,d) -> V`: lookup único, **cero allocs** (vs `get(k).unwrap_or(d)`, que aloca el `[V]` + el `Option`). Es la forma idiomática justa (= `dict.get(k,0)` de Python / `Hash.new(0)` de Ruby). **Medido**: wordcount 1011→618 ms SipHash, **590 ms con aHash (−42% del baseline)** | mata 2 allocs/acceso |
| P0.3 | **Upsert en 1 lookup** ✅ **HECHA** (14 jul) | opcode `MapAdd` + builtin público `add_to(m, k, delta)` (ad-hoc int/float, entry-API): `m[k] += delta` en UN lookup, frente a `get_or(k,0)+insert(k,...)` que hashea/busca/clona-la-clave dos veces. Es la acumulación de servicios (contar/sumar), = `h[k]+=1` de Ruby / `$h{k}++` de Perl. **Medido**: wordcount 572→338 ms (**−41%**), logparse 214→169 ms (−21%). Oráculo `map_add_to_oracle` | 2× en agregación |
| P0.4 | **Allocador mimalloc** ✅ **HECHA** (14 jul) — *el interning se descartó por medición* | Atribución tras P0.3: en `wordcount` el **`split` es el 82%** (279 de 340 ms) y el Map solo 30 ms → el interning (que ayuda a comparar/almacenar en el Map, no a trocear) **no** era el lever. El `split` es puro **malloc churn** (1.8M `String` pequeños; el libmalloc de macOS es lento). `#[global_allocator] mimalloc` (cfg no-wasm) lo ataca de raíz, **sin cambio semántico** (oráculo intacto). **Medido**: wordcount −18%, logparse −17%, **jsonserialize −21%** (todos), arranque intacto (3.8 ms) | −17 a −21% global |
| P0.5 | **Hash memoizado** | guardar el hash junto a la string del heap (se calcula 1 vez) | compone con P0.1-4 |
| P0.6 | **Superinstrucciones ronda 3** ✅ **HECHA** (14 jul) | Histograma dinámico de pares ejecutados (instrumentación temporal, revertida): el par MÁS caliente era la **guarda** `[GetLocalConst, CmpJump]` (fib: **18.5M**; A4 fusionó `Cmp;JumpIfFalse;Pop`→`CmpJump` pero no el `GetLocalConst`). Nuevo opcode `GetLocalConstCmpJump` (lee local+const, compara y salta sin apilar) + pase `fuse_guard_round3` (tras `fuse_round2`, mismo remapeo de saltos). Solo VM → oráculo intacto (test `guard_fusion_round3_oracle`). **Medido (A/B fusión on/off)**: **fibrec +11%**, loopsum +2.5%; servicios neutros (±2% ruido de LAYOUT del match — el op apenas se ejecuta ahí; PGO lo absorbe) | +11% fib |

**Meta P0**: `wordcount` 9.7× → **~3–4×**; `logparse` 4.9× → **~3×**. Sin tocar el modelo.

### Arco P1 — representación de datos (estructural, el "B" del plan viejo)

| # | Propuesta | Detalle | Gana |
|---|---|---|---|
| P1.1 | **NaN-boxing / `HeapValue` más pequeño** ❌ **EVALUADO y DESCARTADO** (14 jul, medido) | Dos hallazgos: (1) **inviable** — `HeapValue` mide **32 B** (no 16; lo domina el `String`/`Vec` inline de `Str`/`Bytes`), y raylang tiene **`int` de 64 bits** → un `i64` NO cabe en los ~48 b del payload NaN (habría que romper la semántica a 63 b o mover `Str` al heap, que *sube* el GC en el nicho string-heavy). (2) **no ayudaría** — experimento de sensibilidad (variante de padding, `HeapValue` 32→40 B): **agrandarlo NO ralentizó** (fib incluso −4%, resto ±ruido). El tamaño del valor NO es el cuello: mover 32 B por push/pop es gratis en el M3 (L1 caliente), la misma verdad de HW que refutó Opt.17. |
| P1.2 | **Arreglos unboxed tipados** | el checker SABE que `[int]` es de ints → `Obj::IntArray(Vec<i64>)` sin etiqueta por elemento (ídem float). Indexar/sumar sin desempaquetar | grande en datos |
| P1.3 | **Structs por índice (B2)** | `GetField(String)` → `GetFieldIdx(u16)` anotado por el checker pre-erasure; instancia = `Vec<HeapValue>` sin nombres | el ROI del nicho |
| P1.4 | **SSO de strings (`compact_str`)** ❌ **EVALUADO y DESCARTADO** (14 jul, medido) | Se implementó entero: `HeapValue::Str(CompactString)` (VM), inline ≤24 B, `Send` (sortea la traba 4 de Opt.3). **Medido (A/B vs no-SSO, best-of-15)**: wordcount **+2.7%**, split-aislado +5.9%, pero **jsonserialize −9%**. Neto negativo. **Causa**: **mimalloc (P0.4) ya se comió el almuerzo** — el malloc ya es barato (~30 ns), así que evitarlo apenas gana; y el branching inline-vs-heap de `CompactString` penaliza los strings **medianos** (los registros JSON de ~40 B van al heap igual y se construyen más lento). Espeja el rechazo de Opt.3 (`Rc<str>`). Revertido (churn de 119 sitios + dep, sin premio). |
| P1.5 | **Monomorfización selectiva** | para funciones genéricas calientes (sort, map/filter/fold), emitir la versión especializada por σ en vez de despachar diccionarios | HOF + sort |

**Meta P1**: servicios a **~2× del líder** (liga php/lua); fib/loop ~2× mejor que hoy.

**VEREDICTO DEL ARCO P1 (14 jul, medido)**: la **representación de datos es un callejón sin salida en
este hardware**. P1.4 (SSO) salió neto-negativo (mimalloc ya comió la asignación) y P1.1 (encoger
`HeapValue`) no ayuda (el tamaño del valor no es el cuello; mover 32 B es gratis en el M3) además de
ser inviable con `i64`. Confirmado tres veces (Opt.17, P1.4, P1.1): **en Apple Silicon los accesos a
memoria caliente y el tráfico de valores son gratis**; lo único que mueve la aguja es ejecutar **MENOS
instrucciones** (superinstrucciones — P0.6 dio fib +11%, el único win real de este tier) o cambiar el
**modelo de ejecución** entero. Quedan como *quizá* solo los que cambian el MECANISMO, no el tamaño:
- **P1.2 arreglos unboxed** (`Obj::IntArray(Vec<i64>)`): evita construir/destruir un `HeapValue` por
  elemento en bucles numéricos sobre `[int]`/`[float]` — pero eso es cómputo, no el nicho de servicios.
- **P1.3 structs por índice** (`GetFieldIdx`): cambia el acceso a campo de buscar-por-nombre a
  indexar — mecanismo distinto, no tamaño; el único P1 con ROI plausible para servicios.

Pero el salto real de aquí en adelante es **P2** (nativo/JIT): borra el bucle de despacho entero, que
es lo único que el hardware SÍ cobra. **Recomendación**: no invertir más en P1 salvo P1.3 puntual;
evaluar P2 (transpile-a-Rust primero, menor I+D que el JIT).

### Arco P2 — codegen nativo: la apuesta grande (la liga de Node/Go de verdad)

Sin esto, el techo es "liga de Python/Ruby buena". Con esto, el techo desaparece. Dos
rutas complementarias — y la (b) es la idea fuera-de-la-caja con mejor razón coste/beneficio:

**P2.a — Method-JIT con Cranelift (tiered)**
- Interpretar en frío; contador de calor por función; JITear las calientes.
- Gracias a los tipos estáticos: **sin especulación ni deopt por tipos** — el JIT de
  raylang es una fracción del coste del de un lenguaje dinámico.
- MVP pragmático: solo funciones **sin puntos de cesión** (hoja numérica: fib, bucles) —
  esquiva fibras-en-código-nativo, lo duro. La VM sigue siendo el motor de todo lo demás
  y el destino de fallback.
- Lo duro de verdad: **root maps** (el GC debe hallar raíces en marcos nativos →
  stackmaps de Cranelift en safepoints) y mantener trazas M79/fuel coherentes (los
  marcos JIT pueden reportar "función JIT" — degradación honesta).
- Esperado: **5–20× en aritmética/llamadas** → `fibrec`/`loopsum` a distancia de node.

**P2.b — AOT: transpilar a Rust (`ray build --native`)** ★ fuera de la caja
- raylang mapea casi 1:1 a Rust: estático, orientado a expresiones, sin null, Result y
  `?` nativos, closures, enums+match. El checker tiene TODA la información de tipos.
- Emitir un crate Rust + `rustc -O` → **binario nativo con la velocidad de Rust**, la
  liga de **Go**, sin escribir un codegen de máquina ni un JIT: rustc hace el 99 % del
  trabajo (registros, inlining, vectorización). GC: `Rc`/arena (el intérprete ya
  demuestra la semántica con `Rc`).
- Se valida con la infraestructura existente: **el oráculo conductual + los 33 ejemplos +
  self-hosting** corren idénticos por el tercer backend, igual que se validó la VM.
- Trade-off honesto: compilar deja de ser instantáneo (necesita rustc) y la concurrencia
  M12/M38 exige diseño (tokio/threads o "no en v1: los programas con spawn corren en la
  VM"). Pero para el nicho servicios —donde el binario se construye una vez y corre
  semanas— es el ajuste perfecto: **dev = VM (arranque 3 ms, ciclo rápido); deploy =
  nativo**. Exactamente el modelo dev/release de… Rust.
- Esperado: benchmarks CPU **por delante de node** (nativo sin warm-up); servicios en la
  liga de Go para cómputo.

**Recomendación**: P2.b primero. Menos I+D que el JIT (nada de root maps ni stackmaps),
reusa un optimizador de clase mundial, y deja el JIT (P2.a) solo si el ciclo
editar-correr nativo importara — que para servicios no.

#### ✅ SPIKE de P2.b COMPLETO (14 jul 2026) — tesis PROBADA

Prueba de concepto en `src/transpile.rs` (+ flag `ray --emit-rust <archivo>`, + 3 tests): transpila el
**subconjunto escalar** de raylang (funciones, `int`/`float`/`bool`, aritmética, `if`/`while`/`for`-rango,
recursión, `print`) a Rust, se compila con `rustc -O` y se ejecuta. Salida byte-idéntica a la VM.

**Medido** (best-of-7, M3; ray-native = transpilado+`rustc -O`):

| | ray-native | node | php | ray-VM |
|---|---|---|---|---|
| **fibrec** | **16 ms 🥇** | 89 ms (5.4×) | 272 ms (17×) | 1000 ms (**61×**) |
| **loopsum** | **33 ms 🥇** | 324 ms (9.8×) | 93 ms (2.8×) | 808 ms (**24×**) |

El nativo es **24–61× más rápido que la propia VM** y en fib **le gana a node (V8 JIT) por 5.4×**. raylang
pasa de peor-de-la-clase (fib 12.5× tras node) a **mejor-de-la-clase** — un giro de ~68×. `rustc -O` de
un programa pequeño: **0.03 s** (el modelo dev=VM / deploy=nativo, como Rust). Es código máquina real.

> **Re-medido 19 jul 2026 (post-H6)**: la auditoría hizo la aritmética de int **checked por defecto**
> (paridad de semántica con la VM; commit e76c332) y eso cuesta ~25% justo en fib (una suma y dos restas
> por llamada). Entonces (hyperfine, M3 Pro, `ray build --native --release`): default **21.5 ms = 4.2×
> sobre node** (89.3 ms); con `--fast` (aritmética envolvente, la semántica del spike) **17.6 ms = 5.1×**.
>
> ⚠️ **Superado por §0.1 (29 jul 2026)**: aquellas cifras median el **proceso completo**, así que el
> 4.2× incluía los ~45 ms de arranque de node. Con la auto-medición del arnés actual (solo el
> workload), la ventaja en cómputo puro es **2.21× en `fibrec`** y **9.06× en `loopsum`**; el arranque
> se contabiliza aparte, y ahí el nativo es **#1 de la mesa**. Esta tabla y la del spike quedan como
> registro histórico.

**Conclusión**: P2.b es EL camino, validado. La tesis "raylang mapea a Rust → velocidad nativa" es cierta
y espectacular para el núcleo de cómputo. Confirma el veredicto de P0/P1: lo único que el HW cobra es el
bucle de despacho, y P2.b lo **borra**.

#### 🏁 ARCO P2.b CONSOLIDADO (15 jul 2026) — 33 fases, todo medido / byte-idéntico a la VM

Del spike escalar al producto: `src/transpile.rs` (~2.6k líneas) + `ray build --native [--release]`. El
transpilador cubre el **lenguaje completo** del corpus (37/37 ejemplos deterministas byte-idénticos) +
**multi-módulo/cápsulas → un binario** + **toda la I/O de `std/fs`** (texto/binaria/handles/dirs/stdin/env)
+ **concurrencia CSP con hilos de SO reales** (spawn/canales/Task/join/scope/select/signals; canales de
int/float/bool/char/string/bytes). Método invariante en las 33 fases: **verificar contra la VM, no asumir**
(el oráculo cazó los bugs de multi-módulo namespacing, `$`-temps, concat-no-Display, colisión del `.rs`
temporal…), y **medir antes de optimizar** (LTO ~10% solo en alloc/Map; PGO descartado). Estado: **581
tests lib + 32 del transpilador + 9 `build_native` verdes**, working tree limpio. **Diferido consciente**
(proyectos grandes con tradeoffs, no huecos): canales de tipos MUTABLES (struct/arreglo/Map → el modelo de
valores thread-safe con el aislamiento de borrows), `try_join`/`Selected`/`cancel`/cancelación M12.5, y la
VM auto-alojada del propio transpilador. **Punto de consolidación**: se retoma el núcleo del lenguaje/VM;
el transpilador queda como un tercer backend de producto, estable y extensible fila-a-fila.

#### Fase 34 — cobertura de builtins de las librerías (eprint + string + bytes_of)

Tras consolidar, se retoma "las implementaciones nativas que faltan" para que **los ejemplos de librería**
(`stdlib/`/`web/`/`net/`/`io/`) transpilen. Escaneo de bloqueos → el nº1 era **`eprint`** (17 ejemplos):
añadido (→ `eprintln!`, stderr; comparte el arm con `print`). Luego **`bytes_of([int]) -> bytes`** (5) y
el resto de **string builtins** que estaban en la lista de skip pero nunca se emitían (el corpus no los
ejercitaba): `trim` (→ `str::trim`), `to_upper`/`to_lower` (Unicode, `to_uppercase`/`to_lowercase`),
`starts_with`/`ends_with` (→ bool), `repeat` (n≤0→""), `replace`, `substring` (corte por carácter con
clamp). Todos mapean 1:1 a métodos de `str`/`String` de Rust con la misma semántica que la VM (verificado
byte a byte). **Ejemplos que transpilan: 40 → 62** (de `stdlib/web/net/io`; los `missing main` restantes son
archivos-LIBRERÍA sin `main`, se importan, no aplican). Corpus 37/37 intacto. Restan bloqueos menores:
`indexar bytes` (`b[i]`), protocolo `Iterator<T>`, `spawn` no-literal, canales de tipos mutables.

#### Fase 35 — indexar bytes (`b[i]`)

`b[i]` sobre `bytes` → el octeto como **int** (checker: `Type::Bytes` indexado → `Int`). Como `bytes` es
`Rc<[u8]>` (sin `RefCell`), se indexa directo: `(<b>[<i> as usize] as i64)` — con paréntesis porque el
`as i64` no puede ir seguido de un método (`.ray_show()`), y sin `.borrow()` (a diferencia de arreglos).
OOB → pánico (equivale al error de runtime de la VM; el camino feliz casa byte a byte). Verificado
(recorrer `"Hi!".to_bytes()` → 72/105/33, suma 210). Librería emit OK: 62 → 63 (desbloquea el ejemplo de
hash que indexa bytes). Corpus 37/37 intacto.

#### Fase 36 — time/RNG + char_code (y `std/time` transpila entero)

Builtins de reloj y aleatoriedad, **no deterministas** → el nativo casa por PROPIEDADES (rango/tipo), no
byte a byte (como en la VM: la semilla del PRNG viene del reloj). `std::time::now`/`monotonic` → int
(millis; `SystemTime`/`Instant`), `sleep(ms)` → `thread::sleep`; `std::random::next` → float [0,1),
`below(n)` → int [0,n), `seed(n)` fija la semilla — con un **PRNG SplitMix64 propio** (el MISMO que la VM)
de estado global (`Mutex<u64>` sembrado del reloj), emitido bajo `needs_time_rng`. Interceptados por
prefijo como `std::math`/`std::fs`, pero **solo las funciones-primitivo**; el resto de `std/time`/
`std/random` (helpers de `DateTime` en raylang puro) se emiten normal. **Bug de cadena cazado**: `import
std/time` arrastra TODO el módulo; una función (`campo`) usaba **`char_code`** (no soportado), y por el
diseño de *silent-skip* (una función no-main que no transpila se salta callada) quedaba una **llamada
colgante** desde una función SÍ emitida (`parse_iso8601` → `campo`/`parse_iso8601_millis`) → `rustc`
fallaba. Fix: soportar **`char_code(c)` → `(c as u32 as i64)`** y **`char_from_code(n)` →
`char::from_u32(n as u32)`** (Option<char>). Con eso **`std/time` transpila y compila ENTERO** (verificado
end-to-end). Nota sobre la cola larga: de 63 ejemplos de librería que EMITEN, 18 COMPILAN — el resto tiene
llamadas colgantes de funciones con builtins aún no soportados (sockets/crypto/regex…), cola larga aparte.
Corpus 37/37 intacto.

#### Fase 37 — sockets TCP (`std/net`)

Red real: `std::net::{tcp_connect,tcp_listen,tcp_accept,socket_read,socket_write,socket_read_bytes,
socket_write_bytes,local_port}` → `std::net::TcpStream`/`TcpListener` de Rust (cero deps). Se **extiende el
registro de handles** (M11.8, compartido con archivos) con dos variantes `Tcp(TcpStream)`/
`Listener(TcpListener)`; el bloque del registro se refactoriza (base común `__RayHandle`/`__RayReg`/
`__ray_reg_insert`/`__ray_close` bajo `needs_handles||needs_net`; ops de archivo bajo `needs_handles`; ops
de socket bajo `needs_net`). Como la VM, los ops de socket **clonan el stream** (`try_clone`) para no
retener el lock del registro durante la I/O bloqueante; `socket_read` lee ≤64 KiB (UTF-8 lossy, EOF→"");
`socket_write` escribe todo (Ok(nº bytes)). `close` de un socket ya funcionaba (handle int → `__ray_close`
→ el `Drop` cierra). Interceptados por prefijo `std::net::` (solo las 8 TCP; TLS/rustls quedan fuera —
dep externa, imposible en un `.rs` standalone). **Verificado end-to-end con binarios nativos**: un servidor
transpilado (listen puerto 0 → imprime el puerto → accept → read → eco → close) y un cliente que conecta,
envía y lee la respuesta — real TCP, round-trip `eco: hola`. Test de integración
`build_native_servidor_tcp_hace_eco` (el test hace de cliente con `std::net`). Librería rustc OK: 18 → 21
(desbloquea los ejemplos TCP-sin-TLS). Corpus 37/37 intacto. Diferido: TLS (rustls), UDP,
`set_read_timeout`, y la cesión no-bloqueante de M15.5 (innecesaria con hilos de SO reales).

#### Fase 38 — `index_of` (desbloquea hex/base64/url/uuid/json…)

`index_of(s, sub) -> Option<int>`: índice **por CARÁCTER** de la primera aparición de la subcadena (sub
vacío → Some(0); no encontrado → None). Rust `str::find` da índice de BYTE, así que el helper de preámbulo
`__ray_index_of` compara por `char` (como la VM `char_index_of`). Estaba en la lista de skip pero nunca se
emitía en los sitios de llamada (como trim/substring). **El mayor desbloqueo de la cola larga hasta ahora**:
`index_of` es el bloque nº1 (18+ referencias) — lo usan hex/base64/url/uuid/json y sus demos para decodificar
caracteres (`match (index_of("0123…", c)) …`). Como esas funciones (`hex_val`, `dec_char_std`…) fallaban al
transpilar, el *silent-skip* dejaba llamadas colgantes en cadena. Con index_of, **librería rustc OK: 21 →
32** (+11). Verificado byte a byte (incl. por carácter: `index_of("murciélago","élago")` → 5;
`base64_demo` completo ≡ VM). `uuid` compila pero difiere (genera un UUID ALEATORIO → no determinista, como
random). Corpus 37/37 intacto.

#### Fase 39 — diagnóstico de la cola larga + contains/parse_float/set_read_timeout + fix ICE

Para atacar la cola larga con datos, se añade **`RAYLANG_TRANSPILE_DEBUG`**: reporta cada función no-main
que el *silent-skip* descarta y por qué (`[transpile skip] <fn> — <error>`). El escaneo reveló los bloqueos
top: `__tls_*` (fuera, rustls), `__contains` (19), `__socket_set_read_timeout` (19), `parse_float` (bug),
UDP, crypto. Añadidos: **`contains`** ad-hoc (string→subcadena `str::contains`, arreglo→pertenencia
`.iter().any(== )`, bytes→subsecuencia `windows`), **`parse_float`** (faltaba en emit_call —solo estaba en
type_of— → `.parse::<f64>().ok()`), **`set_read_timeout`** (socket op → `TcpStream::set_read_timeout`).
**Bug real (ICE) cazado y arreglado**: `get_or(q, "x")` con **2 args** (no el del prelude, que lleva 3)
hacía `panic` por `eff[2]` inexistente → ahora el arm se guarda con `eff.len() == 3` y una aridad distinta
cae al fallback (error limpio, no crash). Test de regresión. Librería rustc OK: 32 → 33 (los que usan
`contains` suelen usar además TLS/crypto). Corpus 37/37 intacto.

#### Fase 40 — UDP (`std::net::UdpSocket`)

Sockets UDP: los primitivos `__udp_bind`/`__udp_send_to`/`__udp_recv_from` (que envuelven los wrappers de
raylang de `udp.ray`) → `std::net::UdpSocket`. Se extiende `__RayHandle` con `Udp(UdpSocket)` (5.ª variante)
y `local_port` cubre las tres (Tcp/Listener/Udp). Los primitivos devuelven **arreglos etiquetados** (como
`__read_file`): `bind`/`send_to` → `["ok", n]`/`["err", msg]` (strings); `recv_from` → `[b"ok", host, port,
data]`/`[b"err", msg]` (bytes, que los wrappers decodifican a un `Packet`). `recv_from` es **BLOQUEANTE**
(con hilos de SO reales, un hilo bloqueado en `recv_from` es gratis; la VM usa no-bloqueante + scheduler
para no atascar su M:1 → mismo efecto observable). Clonan el socket (`try_clone`) para no retener el lock.
**Verificado end-to-end**: un servidor UDP transpilado (bind puerto 0 → imprime el puerto → recv → eco al
remitente) y un cliente `UdpSocket` — datagrama de ida y vuelta `hola udp`. Test de integración
`build_native_udp_hace_eco` (el test es el cliente). Librería rustc OK: 33 → 34. Corpus 37/37 intacto.
Diferido en red: TLS (rustls), crypto (`ring`) — deps externas, techo estructural de los ejemplos web.

#### Fase 41 — crypto en raylang puro (fix del doble-borrow en `push`)

Exploración: sha1/sha256/sha512/hmac/chacha20/poly1305 están escritos en **raylang PURO** (cero primitivos
`__`, cero `ring`) → deberían transpilar. `chacha20_demo` ya salía idéntico; pero **sha256/sha512/hmac
COMPILABAN pero PANICABAN en runtime** con `RefCell already mutably borrowed`. **Bug de corrección real
cazado**: `w.push(w[i] + w[j])` (patrón ubicuo en cripto) se emitía `w.borrow_mut().push(<arg>)`, y Rust
evalúa el **receptor primero** → `borrow_mut()` retiene el préstamo mientras el `<arg>` hace `w.borrow()`
→ pánico (doble borrow del RefCell). Fix (como en las asignaciones `a[i]=a[j]`): el valor de `push` se
evalúa a un **temp ANTES** del `borrow_mut` (`{ let __v = <arg>; a.borrow_mut().push(__v); }`). Con eso
**sha256/sha512/hmac/chacha20 → byte-idénticos a la VM** (hashes correctos): crypto de verdad en el binario
nativo, sin deps. Es un fix de RUNTIME (esos demos ya *compilaban*), no cambia el conteo de rustc pero sí la
CORRECCIÓN. Test de regresión `push_que_lee_el_mismo_arreglo_no_doble_borra`. Corpus 37/37 intacto.
Diferido: crypto vía `ring` (ed25519, aead con nonce del SO), TLS.

#### Fase 42 — enteros con tamaño (`u64`) sin corromper el prelude (colisión de posiciones)

`poly1305_demo` (MAC con aritmética `u64`, *showcase* de enteros con tamaño) COMPILABA mal: `rustc`
rechazaba `string#hash` del prelude (`let mut h = (17i64 as u64)` mezclado con `i64`). Causa raíz —
**colisión de posiciones**, misma clase que el bug de L3 (loader): la lowering de literales uint del
checker (M28.3b) indexa por `(línea, col)` sobre el programa **fusionado**. El loader ya da a cada
módulo de usuario una **banda de líneas disjunta** (`shift_program`), pero **el prelude se inyecta
DESPUÉS con sus líneas propias** (1..). Un literal `u64` de `poly1305.ray` (desplazado) caía en la misma
`(260, 17)` que el `17` de `var h = 17` de `string#hash` del prelude → la lowering por posición lo
envolvía como `u64`. El transpiler lo destapó porque **emite TODAS las funciones** (incluidas las
muertas: el `string#hash` del prelude nunca se llama en poly1305, así la VM lo toleraba). Era además un
bug latente en la VM/intérprete: si `string#hash` se usara (p. ej. `Set<string>`) con la colisión,
hashearía con semántica `u64` errónea. **Fix**: el prelude se desplaza a su **banda disjunta**
(`prelude::LINE_BASE = 1e9`, `loader::shift_program` hecho `pub`) al parsearse → posiciones globalmente
únicas; arregla de golpe TODAS las lowerings por posición (uint + UFCS/dicts/`dyn` de M9). Con esto
**poly1305 transpila byte-idéntico a la VM** → **todo el crypto en raylang puro nativo** (19/19 de los
web-demos deterministas no-servidor: sha256/512, hmac, chacha20(+poly1305 AEAD), ed25519, poly1305,
scram, sigv4). Tests: `el_prelude_va_en_su_banda_de_lineas_disjunta` (invariante) +
`build_native_enteros_con_tamano_no_corrompen_el_prelude` (poly1305 nativo ≡ VM). 591 tests lib + corpus
37/37 intactos. Restan sin transpilar (no crypto): json/jwt/jwt_eddsa/protobuf/framework (rustc) y
url_demo (emit).

#### Fase 43 — `RayShow` para `Map` (desbloquea JSON + JWT)

`json_demo`/`jwt_demo`/`jwt_eddsa_demo` no compilaban: `error: no method named 'ray_show' for
Rc<RefCell<HashMap<Rc<str>, Rc<json::Json>>>>`. Causa — el enum `Json` tiene la variante `JObject(Map<
string, Json>)`, y el transpiler **emite el `RayShow` de TODOS los enums de usuario** (aunque no se
impriman; mismo patrón de "código muerto emitido"): el de `Json` recurre a `.ray_show()` sobre el campo
Map, pero **no existía `impl RayShow for Map`**. `print(map)` directo lo veta el checker, PERO el
runtime SÍ renderiza un Map contenido en un struct/enum (`Value::Map` Display): `Map{k: v, …}` con los
pares (renderizados) **ordenados como cadena** → determinista pese al `HashMap`. **Fix**: emitir
`impl<K: RayShow + Hash + Eq, V: RayShow> RayShow for Rc<RefCell<HashMap<K,V>>>` con ese formato exacto
(clave vía `k.ray_show()` = string sin comillas, como `k.to_value().to_string()` de la VM). Verificado
conductualmente (imprimir `Json.JObject`/Map con claves string e int → byte-idéntico a la VM, no solo
que compile). Con esto **json/jwt/jwt_eddsa transpilan byte-idénticos** → 22/22 web-demos deterministas
no-servidor. Tests: `emite_rayshow_para_map` (unit) + `build_native_json_con_map_coincide_con_la_vm`
(json nativo ≡ VM). Corpus 37/37 intacto. Restan (no JSON/crypto): `framework`/`protobuf` (rustc),
`url_demo` (emit).

#### Fase 44 — protobuf + url (concat de bytes/arreglos, override de builtin, `len` por caracteres, Map de función, `<fn>`)

Cerrando el lote web. Cinco arreglos, cada uno **verificado aislado contra la VM** (no solo que compile):
- **Concat de bytes y arreglos** (`a + b`): caían al `+` genérico, que Rust rechaza (`Rc<[u8]>`/`Vec` no
  tienen `Add`). Bytes → `Rc::<[u8]>::from([&*a, &*b].concat())`; arreglos → arreglo nuevo con los
  elementos clonados de ambos. Desbloquea **`protobuf_demo`** (codec lleno de concat de bytes). ✓ ≡ VM.
- **Override de un builtin del prelude**: si el usuario **redefine** una función homónima de un builtin
  manejado (p. ej. su propio `get_or(m, k)` de 2 args), antes se descartaba como si fuera el del prelude
  → la llamada quedaba sin destino (`'get_or' no soportada`). Ahora `skip_fn_def` solo salta la versión
  del **prelude** (`line >= LINE_BASE`); una redefinición de usuario (línea normal) se emite. Los `std::*`
  (con `::`) siguen saltándose siempre.
- **`len(string)` cuenta CARACTERES, no bytes** (`.chars().count()`): con UTF-8 multibyte (`más`, `ñ`) el
  `.len()` en bytes hacía que `while i < len { s[i] }` se pasara e indexara fuera de rango (panic). Bytes
  sí cuenta octetos.
  Estos dos desbloquean **`url_demo`** (redefine `get_or` + recorre strings UTF-8). ✓ ≡ VM.
- **`get`/`remove`/… sobre un Map de una FUNCIÓN**: `type_of` devolvía el retorno guardado **sin
  normalizar** → `get(mkmap(), k)` veía `Struct("Map")` (no `Type::Map`) y hacía silent-skip. Se
  normalizan los tipos de la firma (`normalize_type`) al registrar `self.funcs`. Win general.
- **Campo/payload de tipo función → `<fn>`**: el `RayShow` generado de un struct/enum con un campo función
  llamaba `.ray_show()` sobre `Rc<dyn Fn…>` (inexistente). Ahora esos campos se renderizan con el literal
  `<fn>` (como el Display del runtime; las firmas variadas impiden un impl único). Win general.

Resultado: **24/25 web-demos deterministas no-servidor byte-idénticos** (0 DIFF, 0 CRASH). Único restante:
**`framework_demo`** — **techo estructural TLS**: usa `std::net::tls_accept`/`tls_connect` (rustls, crate
externo) → imposible en un `.rs` autónomo, como la nota TLS/ring. (Sus sub-gaps residuales —`ray_show`
de un `[fn]`, llamada a un handler-closure— quedan tras ese techo.) Tests: 4 unit (`concat_de_bytes_y_
arreglos`, `len_de_string_cuenta_caracteres`, `una_funcion_de_usuario_gana_a_un_builtin_del_prelude`,
`campo_funcion_se_muestra_como_marcador`) + 2 integración (`build_native_protobuf…`/`build_native_url…`
nativo ≡ VM). 597 tests lib + corpus 37/37 intactos.

#### Fase 45 — stubs que panican para funciones no transpilables (dead-code) — el mayor desbloqueo

Antes, una función no-main que no transpilaba (usa un primitivo TLS, `for` sobre iterador, etc.) se
**OMITÍA**, y sus llamadas quedaban **colgantes** → rustc fallaba **aunque el flujo real nunca la llamara**.
Caso testigo: `http_demo` habla **HTTP plano** (ya soportado) pero importa el módulo `http`, que arrastra
`std::net::tls_connect`; una sola referencia colgante a esa función tumbaba TODO el binario. **Fix**:
`emit_stub` emite la función con su **firma declarada** y cuerpo `panic!(...)` (el `!` de `panic!` encaja
con cualquier retorno). Así el programa **COMPILA**; si el flujo real no alcanza el código no soportado,
corre **idéntico a la VM**; si lo alcanza, **panica con un mensaje claro** en runtime (mejor que un error
críptico de rustc por llamada colgante). Si ni la firma es representable (raro), se omite como antes.
**Impacto medido** (web-demos deterministas): **de 24 → 38 byte-idénticos**, **0 DIFF, 0 CRASH** (ninguno
de los previamente-idénticos regresó → confirma que lo que se convierte en stub es genuinamente inalcanzable
en los caminos deterministas). Los 14 nuevos son "servidores"/clientes self-contained que en realidad
computan protocolo/encoding sin peer vivo: `http`/`http2`(×4)/`https`/`websocket`(+client)/`grpc_call`/
`oauth2`/`dns`(+cache)/`redis`/`postgres`/`udp`. Tests: `una_funcion_no_transpilable_queda_como_stub_que_
panica` (unit) + `build_native_http_con_tls_no_alcanzado_coincide_con_la_vm` (integración). Corpus 37/37
intacto. Restan fuera del subconjunto en su **`main`** (el stub no aplica): `metrics_server_demo` (canal de
struct no-Send), `udp_yield_demo` (`spawn` de fn nombrada), y por rustc: `framework`/`webserver`/
`https_server` (bug de captura `t` en spawn + `ray_show` de un `[fn]`; + techo TLS de `webserver`/`https`).

#### Fase 46 — closures que MUTAN su captura (celdas `Rc<RefCell>`, B1)

En raylang una closure captura POR REFERENCIA y puede **mutar** la variable capturada (patrón contador:
`var n` que la closure incrementa entre llamadas; `contador()` da contadores independientes). En Rust un
`move ||` es `Fn` inmutable → mutar una captura no compila (`cannot assign to captured variable`). **Fix**
(espejo de la semántica M4): una `var` **capturada por una closure** vive en una celda `Rc<RefCell<T>>` —
se lee con `.borrow().clone()`, se escribe con `.borrow_mut()` (el RHS a un temp antes, para no doble-
borrar en `n = n + 1`), y la closure **pre-clona** el `Rc` antes del `move` (`{ let n = n.clone(); Rc::new(
move || …) }`) → mutación **compartida bidireccional** (el enclosing ve la mutación de la closure y
viceversa). Análisis: `cell_vars(body)` = { `var` declaradas } ∩ { idents referenciados dentro de alguna
closure } (recorre `statements` **y el `tail`** del bloque; no desciende a cuerpos de closures anidadas,
que tienen su propio análisis). Una `var` **no capturada** sigue como `let mut` normal (cero coste).
Desbloquea `examples/stdlib/closures.ray` (contadores + captura transitiva) → byte-idéntico a la VM.
Verificado además: mutación compartida bidireccional + contadores independientes + var no-capturada
plana. Tests: `var_capturada_y_mutada_por_closure_va_en_una_celda`, `var_mutable_no_capturada_sigue_
siendo_local_normal` (unit) + `build_native_closures_con_estado_mutable_coincide_con_la_vm` (integración).
598 tests lib + corpus 37/37 + 38 web-demos idénticos, 0 regresiones.

#### Fase 47 — `for` sobre iteradores (B2): Iterator de usuario + adaptadores escalares del prelude

`for x in it` sobre un `impl Iterator<T>` (M40.2) no transpilaba. **Fix** en varias piezas, todas
verificadas contra la VM:
- **`ForIter::Iter`**: `for x in it` baja a `{ let __it = it; loop { match next(__it.clone()) { Some(x) =>
  {cuerpo}, None => break } } }`. El tipo del elemento sale de unificar el tipo del iterador con el `self`
  de `next` y sustituir en su retorno `Option<T>` (funciona para adaptadores genéricos). Variante de
  patrón-tupla para `Some((a, b))`.
- **Campo-closure** (`self.step()`): llamar un campo de tipo función → `(r.borrow().f.clone())(args)`
  (prioridad campo→método). Es el linchpin del `Iter<T>` del prelude (`{ step: fn() -> Option<T> }`, cuyo
  `next` es `self.step()`).
- **`Iter<T>` del prelude se EMITE** (antes se omitía): ahora `iter`/`range` (que capturan+mutan su cursor)
  son transpilables gracias a B1; se quitan de la lista de builtins-omitidos y los métodos `Iter#*` dejan
  de saltarse. Guardas `!name.contains('#')` en `map`/`filter`/`fold` para NO confundir la función libre
  sobre `[T]` con el método `Iter#map` (que cae al despacho de método).
- **`'static` en los genéricos** (`<T: Clone + RayShow + 'static>`): un valor genérico puede acabar en un
  `Rc<dyn Fn…>` (el `Iter<T>`) que lo exige; SIEMPRE cierto en raylang (todo es `Rc`/`Copy`, sin préstamos).
- **`RayShow` para tuplas** (2/3): satisface el bound de un `Iter<(k, v)>` (aun cuando `enumerate`/`zip`
  queden como stubs).
Cubre: `impl Iterator` de usuario + `.iter()`/`range`/`.map()`/`.filter()`/`.take()`/`.skip()` (escalares),
byte-idéntico a la VM (`examples/stdlib/iterador_escalar.ray`). **Diferido**: `.enumerate()`/`.zip()`
(entregan tuplas; la inferencia genérica a través de la cadena de adaptadores no resuelve el tipo del
elemento — el `iterador.ray` completo los usa). Tests: `for_sobre_iterador_de_usuario_baja_a_un_loop_con_
next`, `campo_closure_se_llama_desenvolviendolo` (unit) + `build_native_iteradores_coinciden_con_la_vm`
(integración). 602 tests lib + corpus 37/37 + 38 web idénticos, 0 regresiones. **B COMPLETO** (B1 + B2).

#### Fase 48 — enumerate/zip: inferencia genérica a través de la cadena de adaptadores

Cierra el diferido de la Fase 47. `for (i, x) in it.enumerate()` (y `zip`) fallaba porque el tipo del
elemento (`Struct("T", [])`, sin resolver) no cruzaba la cadena de adaptadores. **Causa raíz**:
`unify`/`subst_type` (la inferencia genérica del transpilador) **no recurrían en structs genéricos con
args, enums ni tuplas** — sólo en Array/Map/Fn. Así `unify(Iter<T>, Iter<(int, string)>)` no ligaba `T`,
y `subst_type(Option<(int, T)>)` no sustituía dentro de la tupla. **Fix**: ambas funciones recurren ahora
en `Struct(n, args)` (genérico), `Enum(n, args)`, `Tuple(ts)` (y `Channel`/`Task` en subst). Además se
emiten los terminales `sum`/`sum_float` (se quitan de la lista de builtins-omitidos). Con esto **el
`examples/stdlib/iterador.ray` COMPLETO transpila byte-idéntico** — `impl Iterator` de usuario + TODOS los
adaptadores del prelude: `.iter()`/`range`/`.map()`/`.filter()`/`.take()`/`.skip()`/`.enumerate()`/
`.zip()`/`.sum()`/`.fold()`/`.collect()`. El fix de `unify`/`subst_type` es en la inferencia CORE (afecta
toda llamada genérica) → verificado sin regresión: corpus 37/37, 38 web idénticos, 604 tests lib. Tests:
`for_sobre_enumerate_destructura_la_tupla` (unit) + `build_native_iteradores_coinciden_con_la_vm`
(integración, ahora sobre el `iterador.ray` completo). **B2 sin diferidos.**

#### Fase 49 — FFI (M41): llamar a funciones C nativas (`extern "lib" { … }`)

Un `extern "lib" { fn name(params) -> ret; }` declara funciones de una librería C (la VM las resuelve con
dlopen/dlsym). **Transpilación**: por cada extern se emite (1) una declaración `extern "C"` del símbolo
(`__ffi_name` con `#[link_name = "name"]`, tipos de ABI) agrupada por librería con su `#[link(name =
"lib")]` (libc va implícita), y (2) un **wrapper** `fn name(...)` con la firma raylang que **marshala**:
argumentos (string→`CString` VIVO durante la llamada, bool→`c_int`, bytes→`*const u8`, ptr→`*mut
c_void`), llama al símbolo en `unsafe`, y marshala el retorno (`c_int`→bool, `char*`→`Option<bytes>`/
`Option<string>` copiando hasta el NUL y validando UTF-8, `ptr`→`Option<ptr>`). rustc enlaza libm/libc.
**Gotcha de ABI cazado**: un retorno `int` es C **`int` de 32 bits** (como la VM, `RetMold::I32`), NO
`long` — declararlo `i64` deja los 32 bits altos de `rax` con basura y el **EOF -1 de `fgetc` se ve
positivo → bucle infinito**; se declara `c_int` y se extiende el signo (`__r as i64`). Cubre
`examples/ffi/libm.ray` (sqrt/pow/cbrt/hypot de libm + abs/strlen/atoi de libc, con string→char*) y
`examples/ffi/cstrings.ray` (strstr→`Option<string>`, strchr→`Option<bytes>`, fopen→`Option<ptr>`,
fgetc/fclose leyendo un archivo real), byte-idénticos a la VM. `Type::Ptr` → `i64` (dirección opaca).
Tests: `ffi_emite_extern_c_y_wrapper_con_marshalling`, `ffi_retorno_int_es_c_int_de_32_bits` (unit) +
`build_native_ffi_libc_libm_coincide_con_la_vm` (integración). 605 tests lib + corpus 37/37 intactos
(el FFI solo afecta a programas con `extern`). Diferido: `print` de un `ptr` (se vería la dirección, no
`<ptr>`), arreglos/structs por FFI (aridad 0..=3 primitivos, como M41).

#### Fase 50 — flecos no-crate (Paso previo del crate `ray-runtime`, 15 jul)

Antes de la extracción a `ray-runtime` (ver `docs/transpilador-nativo.md`), se cierran los flecos del
transpilador que **no** dependen de crates externos (la lista de la Fase 45). Tres fixes:

1. **Leak de estado al caer a stub**: cuando el cuerpo de una función no transpila, `emit_function`
   propagaba el `Err` con `?` **sin popear los scopes ni deshacer las cells** que ya había declarado →
   sus locales (p. ej. un `Task t`) se **filtraban** al siguiente `emit_function`, cuyo `spawn` capturaba
   ese `t` fantasma (`in_scope_channels`) y emitía `let t = t.clone()` con `t` inexistente en Rust
   (`cannot find value t`). Fix: `emit_function` envuelve a `emit_function_inner` y **restaura el estado
   (scopes/tparams/cells) en TODOS los caminos**. Bug de corrupción real (código roto emitido), no solo
   un hueco de cobertura.
2. **RayShow de un tipo-función dentro de un contenedor** (`[fn]`, `Map<_, fn>`, `(fn, …)`): el `impl`
   genérico de `Vec`/`Map`/tupla exige `T: RayShow` y no había RayShow para `Rc<dyn Fn>` (el caso
   directo `campo: fn` ya se renderizaba `<fn>`, pero no anidado). Fix: se emite un `impl RayShow`
   **concreto** (render `<fn>`, como el Display del runtime) por firma concreta distinta
   (`collect_fn_rayshow` recorre arrays/maps/tuplas/fn; `ty_mentions_tparam` salta las que mencionan un
   param de tipo, no representables como impl concreto). Desbloquea el RayShow de `framework` (campo
   `middlewares: [fn(Ctx, Res) -> bool]`).
3. **`spawn`/`scope` de una función NOMBRADA** de aridad 0 (`spawn(worker)`, no solo un literal
   `fn(){}`): se baja a `move || worker()` (sin captura del ámbito, es top-level); `type_of` resuelve el
   retorno desde la firma. Desbloquea `udp_yield` (que ahora compila y corre byte-idéntico en un caso
   determinista de prueba).

**Estado de los 4 demos del Paso previo**: `udp_yield` → **compila** ✓. `framework`/`webserver` → los dos
bugs nombrados (leak de `t` + RayShow de `[fn]`) **corregidos**; ahora topan con el **límite compartido**
de un `Rc<dyn Fn>` no-`Send` capturado por `spawn` (los closures `preparar`/`atender_conn` que recibe
`bucle_servidor`). `metrics_server` → sigue en el canal de un struct no-`Send`. Estos dos últimos son el
**modelo de valores/closures thread-safe** (mismo cubo), no flecos → se difieren conscientemente.
605 tests lib + 19 `build_native` (serial) verdes; test nuevo `build_native_spawn_de_funcion_nombrada`.
(El check `naming_policy` ya estaba rojo en la rama antes de esta fase — nombres de test en español del
arco P2.b; fuera de alcance aquí.)

#### Fase 51 — el crate `ray-runtime` + cripto nativa bajo demanda (Paso 0, 15 jul)

Primer paso del **crate `ray-runtime`** (docs/transpilador-nativo.md §4): el runtime con dependencias de
crates de producción, que consumen la VM y el binario transpilado con el **mismo código** → paridad
byte-idéntica por construcción, no verificada a mano. Quita el techo de los crates (rustls/ring/rusqlite)
que el `rustc` pelado no podía enlazar.

**Hallazgo que fijó el orden**: la doc asumía extraer crypto/tls/sqlite uniformemente, pero los handles
TLS y SQLite comparten el `enum OpenHandle` con archivos/TCP/UDP (registro común; `close(h)` no distingue)
→ extraerlos es un **split de registro** (diseño propio de sus Pasos). **Crypto, en cambio, es puro**
(10 funciones sin estado, único uso directo de `ring::`) → se extrae limpio y valida el mecanismo con
riesgo cero. Por eso el Paso 0 = crypto.

**0a — extracción** (commit `d199b93`): nuevo workspace member `crates/ray-runtime` con módulo `crypto`
tras la feature `crypto` (ring 0.17): sha256/sha512/sha1/hmac/ed25519_*/chacha20poly1305_*/crypto_random.
Firmas de tipos simples (`&[u8]`/`Vec<u8>`); sin la feature, stubs (compila sin ring). `builtins.rs`
**delega** (una línea por función) conservando su gating cfg (net-tls/wasm) → todos los call sites
(vm/interpreter/cli/index) intactos. `Cargo.toml`: `[workspace]`; ray-runtime opcional (no-wasm), enlazado
por `net-tls` vía `ray-runtime?/crypto` (deps target-gated en features); `ring` ya no se declara directo en
raylang. Verificado: build default + slim (`--no-default-features`) OK; wasm no arrastra ray-runtime/ring
(`cargo tree`: ausentes; el fallo getrandom/wasm es preexistente y ajeno).

**0b — la fontanería + cripto nativa** (commit `cf8a8e5`): `build_native` **bifurca**. `transpile()`
devuelve `Transpiled { source, rt_features }`: las features que el programa necesita, activadas **bajo
demanda** al interceptar un builtin con-crate. El transpilador intercepta los primitivos de cripto
(`__sha256`/…/`__chacha20poly1305_*`) → `ray_runtime::crypto::*` (marshalling: `bytes`=`Rc<[u8]>`, `&expr`
deref-coerce a `&[u8]`; `Vec<u8>`→`Rc<[u8]>`; `Option<Vec<u8>>`→`[bytes]` etiquetado) y activa
`needs_rt_crypto`. `build_native`: sin features → `rustc` pelado (camino rápido de siempre, sin red); con
features → genera un **proyecto Cargo** temporal (`src/main.rs` + `ray-runtime` con las fuentes
**incrustadas** vía `include_str!` → paridad con la VM por construcción) y compila con `cargo`, activando
SOLO lo detectado; `CARGO_TARGET_DIR` compartido → ring compila una vez por máquina. Gotcha cazado: la
resolución de nombre recorta el prefijo `__` antes del match → se interceptan los nombres pelados
(`sha256`) con guarda `name` empieza por `__` (no pisar un método de usuario homónimo).

**Vertical slice end-to-end**: un programa con `std/crypto` (sha256/sha512/hmac/ed25519/chacha20poly1305)
transpila a **NATIVO por primera vez**, byte-idéntico a la VM (antes: stub que panica). Camino rápido
intacto. 605 tests lib + 22 `build_native` (serial) verdes; tests nuevos
`build_native_crypto_de_produccion_via_ray_runtime` + `build_native_sin_crate_externo_usa_la_via_rapida`.
**Siguiente**: Paso 1 = `rustls` (TLS, el de mayor valor — desbloquea https/webserver + clientes de DB),
que estrena el split del registro de handles. Luego rusqlite, ring-extra.

#### Fase 52 — TLS nativo vía `ray-runtime` (Paso 1 — rustls, 15 jul)

Paso 1 del crate `ray-runtime`: **TLS de producción** en el binario transpilado (el subsistema de mayor
valor — desbloquea https/webserver + clientes de DB sobre TLS). Estrena el **split del registro de
handles** que el Paso 0 identificó (TLS comparte el `enum OpenHandle` con archivos/TCP/UDP).

**Decisión de diseño clave**: el binario transpilado usa **hilos de SO reales**, así que hace I/O TLS
**BLOQUEANTE** (`ray_runtime::tls::TlsStream` sobre `rustls::StreamOwned`) — mucho más simple que el pump
no-bloqueante + fibras de la VM (que necesita ceder el hilo del scheduler). El registro de handles inline
gana una variante `Tls` tras un **`Arc<Mutex<TlsStream>>` propio**: así el I/O TLS bloqueante NO retiene el
lock global del registro → varias conexiones concurrentes (cada una en su hilo) no se serializan ni
deadlockean (el hazard que el modelo bloqueante+lock-global habría causado).

- `crates/ray-runtime/src/tls.rs` (feature `tls`): `TlsStream` (enum cliente/servidor, porque
  `StreamOwned` exige el tipo de sesión CONCRETO — el enum unificado `rustls::Connection` no cumple los
  bounds) + `connect`/`connect_h2`/`upgrade`/`accept`. Espeja la config de la VM (raíces Mozilla +
  `SSL_CERT_FILE`). Sin la feature, stubs.
- El transpilador intercepta `__tls_connect`/`__tls_connect_h2`/`__tls_accept`/`__tls_upgrade` → helpers
  `__ray_tls_*` y activa `needs_rt_tls` (implica `needs_net`). Emite CONDICIONALMENTE la variante `Tls`
  del `__RayHandle` y el despacho TLS en `socket_read_bytes`/`socket_write` (**como la VM: solo las
  variantes `_bytes` desvían a TLS**; accept/upgrade parten de un handle TCP, sacan su `TcpStream` del
  registro y reinsertan la conexión TLS con el MISMO handle). `build_native` incrusta `tls.rs`.

**Verificado** (oráculo conductual — TLS es I/O de red no determinista, como los tests TCP): cliente TLS
**NATIVO** ↔ servidor TLS del VM = `eco: hola tls`; servidor TLS **NATIVO** ↔ cliente VM = ídem (tests
`build_native_tls_cliente_contra_servidor_vm` + `build_native_tls_servidor_contra_cliente_vm`, con los
fixtures `tests/fixtures/tls_*.pem`). 605 tests lib + 24 `build_native` verdes; slim + wasm sin regresión
(la VM compila rustls directo; `ray-runtime/tls` solo vive en el proyecto generado del binario transpilado).
**Siguiente**: Paso 2 = `rusqlite` (DB embebida, superficie pequeña, determinista → oráculo directo).

#### Fase 53 — SQLite nativo vía `ray-runtime` (Paso 2 — rusqlite) + fix de `type_of(match)` (15 jul)

Paso 2 del crate `ray-runtime`: **SQLite embebido** (rusqlite `bundled`) en el binario transpilado. Más
simple que TLS (Paso 1): la conexión es **propia** (no muta un handle TCP) y el I/O es local y rápido → se
opera reteniendo el lock global del registro (como la VM), sin el `Arc<Mutex>` por-conexión de TLS.
Resultados **deterministas** → oráculo por **byte-identidad** VM↔nativo (a diferencia de TLS, red no
determinista).

- `crates/ray-runtime/src/sqlite.rs` (feature `sqlite`, rusqlite 0.32 bundled): `Conn` + `open`/`exec`/
  `query` (celdas a texto: INTEGER/REAL decimal, NULL `""`, BLOB hex; ncols + celdas aplanadas fila a
  fila), espejando el host de la VM. Sin la feature, stubs.
- El transpilador intercepta `__sqlite_open`/`__sqlite_exec`/`__sqlite_query` → helpers `__ray_sqlite_*` y
  activa `needs_rt_sqlite`. El `__RayHandle` inline gana una variante `Sqlite` condicional; exec/query
  colectan los params `[string]` a `Vec<String>`. El registro se emite también con `needs_rt_sqlite`
  (sqlite no implica net). `build_native` incrusta `sqlite.rs`.

**Bug preexistente cazado y arreglado** (bloqueaba sqlite y cualquier `var x = match {…}` con struct):
`type_of(match)` tomaba el tipo del PRIMER brazo que resolviera, pero un brazo **divergente** (`Err(e) => {
…; return }`) resuelve a `Unit` y ganaba, mientras el brazo real (`Ok(conn) => conn`) fallaba porque el
binding `conn` no está en ámbito para `type_of` → el `var c` se declaraba `Unit`, no se clonaba al leer
(no-heap) → **move error** en rustc al pasar `c` a `exec`/`query` varias veces. Ahora `arm_type` salta los
brazos divergentes (`expr_diverges`) y resuelve el tipo de un binding del patrón desde el tipo del
escrutinio + el patrón (`pattern_binding_types`, reusa la sustitución de payload de `emit_pattern`).

**Verificado**: el demo real `examples/db/sqlite_demo.ray` (`:memory:`, determinista) transpila a **NATIVO**
y da salida **byte-idéntica** a la VM (test `build_native_sqlite_via_ray_runtime`). 605 tests lib + 25
`build_native` (serial) verdes; slim sin regresión (`ray-runtime/sqlite` solo vive en el proyecto generado).
**El techo de los crates está quitado**: crypto (ring) + TLS (rustls) + DB (rusqlite) transpilan a nativo,
bajo demanda, con paridad por construcción. Siguiente posible: `ring`-extra (crypto avanzada) donde los
ejemplos lo pidan, o retomar otros frentes.

#### Fase 54 — N1: mimalloc POR DEFECTO en el binario nativo (22 jul, bench políglota)

La investigación del bench políglota (`docs/bench-poliglota-optimizacion.md`) atribuyó el grueso del gap
nativo-vs-Go en los servicios string-heavy al **malloc del sistema**: el binario `ray` lleva mimalloc desde
P0.4, pero el TRANSPILADO caía al libmalloc de macOS (lento en churn de strings pequeños). Fix: cuarta
feature de `ray-runtime` (`mimalloc`, mismo crate/versión que el binario `ray`), activada **siempre** salvo
`--without mimalloc` — no es un subsistema de uso detectable como crypto/tls/sqlite. El crate solo
**reexporta** `MiMalloc`; el `#[global_allocator]` se emite en el `main.rs` generado (una dep no
referenciada no se enlaza — el allocator dentro del crate podría quedar fuera en silencio). **Medido**
(hyperfine, M3, `--release`): wordcount **86.8 → 52.5 ms (−40 %)**, logparse **50.3 → 30.4 ms (−40 %)**,
jsonserialize **42.4 → 34.6 ms (−18 %)** — wordcount pasa de 2.03× a ~1.15× de Go (y con N2/ahash, a ~1.05×).
Consecuencia asumida: el build nativo por defecto va por el camino Cargo (mimalloc se compila una vez por
máquina en la caché compartida); `--without mimalloc` recupera el `rustc` pelado y es el escape
hermético/cross. Tests `build_native` actualizados al contrato nuevo.

#### Fase 55 — N2: aHash en los `Map` del binario nativo (22 jul, bench políglota)

Segunda pieza del plan del bench políglota: el `HashMap` std del Rust generado usa SipHash 1-3 —
lento en claves string — mientras la VM usa **aHash desde P0.1**. Quinta feature de `ray-runtime`
(`ahash`, misma versión 0.8 que el binario `ray`), siempre-on como mimalloc, escape `--without
ahash`; da además **paridad de motor de hashing** VM↔nativo. Mecánica: el alias `__RayMap` del
preámbulo cambia entre `type __RayMap<K,V> = HashMap<K,V, ray_runtime::RandomState>` y el `use`
de std; todo el codegen construye con `default()`/`from_iter` (valen para cualquier `S: Default`)
y las posiciones de tipo emiten `__RayMap<K, V>`. **Medido** (hyperfine, M3, `--release`, A/B
aislado): wordcount **58.0 → 53.2 ms (−8.5 %)** sobre mimalloc solo; logparse/jsonserialize
neutros (el Map no domina). Con N1+N2, wordcount nativo queda a **~1.1× de Go** (era 2.03×).
Hallazgo colateral (medido): materializar `let s = to_string(i)` en el fuente — el ajuste "como
Go" del bench — AYUDA a la VM pero CUESTA ~9 ms al nativo (el `to_string` inline se fusionaba
gratis en el `format!` del concat; materializado son 2 allocs/iteración). Optimizarlo (emitir el
`let` de un `to_string` como `String` y coste 1 alloc, o CoW al concat) queda anotado para N4.

#### Fase 56 — N3+V1: `join` sin recopia en AMBOS backends (22 jul, bench políglota)

El pico de memoria de jsonserialize lo dominaba el `join` en los dos motores, cada uno con su
desperdicio: el **nativo** (`__ray_join`) hacía `Vec<&str>` + `join` a `String` + **recopia entera**
a `Rc<str>` (el resultado vivía DOBLE en el pico); la **VM** (opcode `Join`) clonaba **cada elemento**
a un `Vec<String>` intermedio con el arreglo aún vivo. Fix: (a) nativo — construir el `Rc<str>` UNA
vez (`Rc::<[u8]>::new_uninit_slice(total)` + copiar los trozos + cast `Rc<[u8]>`→`Rc<str>`; unsafe
acotado y comentado: mismo layout, UTF-8 por construcción, `total` del mismo borrow); (b) VM — sumar
longitudes → `String::with_capacity(exacto)` → `push_str` de los `&str` directo del heap. **Medido**
(jsonserialize con interpolación): pico nativo **75.5 → 51.4 MB (−32 %**, Go: 47.0) y tiempo −3 %;
pico VM **88 → 76 MB (−14 %)**. Salida byte-idéntica; 615 lib + 51 native + **corpus nativo entero**
verdes. Colateral medido (pregunta del usuario sobre la Fase 0 del bench): la **interpolación** es la
mejor forma del fuente en AMBOS motores (VM 135.3 ms vs 136.8 concat-inline vs 142.9 `let s`; nativo
35.2/35.5/42.1) — se desazucara a la misma cadena de `Add` y el transpilador la aplana en un
`format!` con los `to_string` inlineados gratis.

#### Fase 57 — V2: opcode `ConcatN` — concatenación n-aria en la VM (22 jul, bench políglota)

El lever de tiempo grande de la VM que quedaba en jsonserialize: una cadena `a + b + c + …` (y la
interpolación, que el parser desazucara a `+`) se ejecutaba como `Add` par a par — n−1 strings
intermedios, cada uno con su alloc/realloc y su vuelta por el bucle de despacho. **Mecánica**
(front-end, patrón de las bajadas de M9): el checker registra la posición de cada `Add` tipado
`string+string` (`concat_sites`) y una pasada **final** (`lower_concat`, tras todas las demás para
no interferir con sus tablas por posición) aplana cada cadena en una llamada al primitivo interno
**`__concat(a, b, …)`** — un `Call` ordinario, cero variantes de AST nuevas. El compilador lo baja
al opcode **`ConcatN(n)`** (special-case por aridad variable, como `channel`): saca n strings y
construye el resultado UNA vez con la capacidad exacta, operando sobre el tramo superior de la pila
sin Vec temporal. El intérprete lo implementa en `eval_builtin` (misma semántica → **oráculo
intacto**, test `concat_chain_lowering_oracle`); el transpilador lo intercepta con su mismo
`format!` único (los operandos le llegan ya aplanados) → **nativo neutro** (verificado). **Medido**
(A/B estricto, mismo binario con la bajada on/off): jsonserialize **143.1 → 105.0 ms (−27 %)**,
logparse **152.4 → 136.6 ms (−10 %)**, wordcount **315.1 → 306.4 ms (−3 %)**. Gotcha de la sesión:
el primer A/B (contra el `ray` instalado, que resultó ser un build PGO) daba "neutro" — la
atribución honesta exigió el toggle en el MISMO binario.

#### Fase 58 — V4: clave de Map sin clon; V3 (split) DESCARTADA (22 jul, bench políglota)

Dos candidatas del plan, resueltas por medición con A/B estricto (binario baseline de main vs
binario con el cambio, mismo perfil de build — la lección de la Fase 57):

- **V4 ✅ — `heap_to_key` consume el valor**: los 6 sitios (insert/get/get_or/contains/remove/
  add_to) la llamaban con el valor recién sacado de la pila y aun así **clonaba** el String/Bytes
  de la clave. Ahora toma el `HeapValue` por valor y la clave se **mueve** (−1 alloc+copia por
  operación de Map con clave string). Medido: wordcount **313.4 → 300.0 ms (−4.3 %)**, micro de
  inserciones −3 %, logparse neutro. Cambio de 2 archivos, semántica intacta.
- **V3 ❌ — fast-path del `split` EVALUADA y DESCARTADA** (dos variantes, ambas neto-negativas):
  (1) separador de 1 carácter por patrón `char` → **+9 % MÁS LENTO** — el `StrSearcher` de std
  (patrón `&str`) ya acelera con memchr sobre el primer byte, mientras `CharSearcher` decodifica
  UTF-8 carácter a carácter (quirk conocido de std; el `TwoWaySearcher` del perfil ya ERA el
  camino rápido); (2) preconteo de separadores para preasignar el Vec → **+4 %** (el barrido extra
  cuesta más que los reallocs amortizados). Queda anotado en el propio opcode `Split` para no
  reabrirla sin re-medir.

#### Fase 59 — N4: concat nativo pre-dimensionado (22 jul, bench políglota)

`emit_concat` emitía `Rc::<str>::from(format!("…"))`: el `format!` construye el `String` creciendo
por duplicación (reallocs) porque no conoce la longitud final. Ahora emite un bloque que (1) **iza
cada operando no-literal a un temp** `__rt_c<i>` — una sola evaluación, mismo orden
izquierda→derecha que la cadena de `+` —, (2) suma la **capacidad**: bytes exactos de los
literales + `.len()` de los temps string + cota fija para los primitivos inlineados (int 20,
float 24, bool 5, char 4; sobrar unos bytes es solo memoria transitoria, el `Rc` final copia lo
exacto), y (3) escribe con `write!` sobre `String::with_capacity(total)` → cero reallocs.
**Medido** (A/B estricto, baseline de main vs N4, `--release`): logparse **32.2 → 28.8 ms
(−10.6 %)**, jsonserialize **35.8 → 33.8 ms (−5.6 %)**, wordcount **53.7 → 52.2 ms (−2.8 %)** —
los tres nativos quedan a **~1.1× de Go** (arrancaron el 21 jul en 2.03×/2.11×/1.45×). Bonus:
recupera parte del coste de materializar `let s = to_string(i)` (el hallazgo de la Fase 55).
Colateral: arreglado un flake real de la suite — dos tests compartían el dir temporal
`ray_cli_build_native_fast` y en paralelo se borraban mutuamente.

#### Fase 60 — V5+V6 aplicadas, V7 descartada — CIERRE del arco bench políglota (22 jul)

Los tres puntos restantes del plan, resueltos por medición ("solo si vale la pena se aplica"):

- **V5 ✅ — sort nativo para `[int]`/`[string]`/`[char]`**: el `sort<T: Ord>` del prelude paga 2
  clones de String por comparación vía `Index` — micro de 100k strings: **630 ms**. Bajada
  `lower_sort_prim`: tras `lower_dict_calls`, un `sort(a, <prim>#less)` se reescribe a
  `__sort_prim(a)` (opcode `SortPrim`, sort de Rust) **solo si** el `fn sort` Y el `impl Ord` del
  primitivo son los del prelude (`PreludeOrigin`, calculado en la inyección — un override del
  usuario, p. ej. orden inverso, sigue por el camino genérico; oráculo `sort_prim_lowering_oracle`
  lo fija). `float` excluido (`<` con NaN no es orden total). **Medido: 630 → 27.9 ms (23×)**;
  bonus wordcount −3.6 % (sus 1000 claves). En nativo ambos caminos ya eran `__ray_sort`.
- **V6 ✅ — GC consciente de BYTES**: el umbral por Nº de objetos es ciego a los buffers — micro
  patológico (split grande por iteración, ~3 MB vivos): **536 MB de pico**. Ahora cada `Slot`
  lleva su estimación de bytes (`obj_bytes`: Vec del contenedor + capacidades de String/Bytes),
  `allocate` suma, `sweep` recomputa de los supervivientes (corrige la deriva por push/insert
  entre GCs) y `should_collect` también dispara por `live_bytes >= next_gc_bytes` (doblado por
  vivos, suelo 16 MiB → los programas pequeños JAMÁS disparan por bytes: coste cero). **Medido:
  pico 536 → 40.5 MB (−92 %) y −6 % de tiempo en la patología** (el baseline pagaba 36 ms de
  sistema tocando 536 MB); benchmarks del servicio sin regresión.
- **V7 ❌ — constantes string sin clon por push — DESCARTADA**: techo ~4–5 % (perfil:
  `const_to_heap` + su parte de `String::clone`), y TODA implementación exige cambiar la
  representación (`Rc<str>`/CoW/interning) — medida y rechazada tres veces (Opt.3, P1.4, y el
  interning en P0.4). No se reabre sin nueva evidencia.

Colateral (flake real de la batería): el `ray_check` del MCP escribía el snippet a pelo en el
temp_dir compartido → la regeneración de templates escaneaba desde ahí y un `.ray.html` ROTO
residual de otro test (templ_cli los deja a propósito) abortaba el check. El MCP ahora usa un
subdirectorio propio por proceso; templ_cli además limpia su dir. **El arco bench políglota queda
CERRADO** (N1–N4 + V1–V7, cada punto aplicado o descartado con números).

#### Fase 61 — D3: fusión del envoltorio Option (`…unwrap_or(d)`) en la VM (22 jul, jsondeserialize)

La segunda capa del gap de jsondeserialize (tras el fast-path ASCII de la Fase D1/D2, PR #56): cada
`index_of(…)`/`parse_int(…)` paga el **impuesto del envoltorio Option** — el primitivo devuelve un
arreglo etiquetado en el heap, el wrapper del prelude lo traduce a `Option` (otro alloc + match) y
`.unwrap_or(d)` es una tercera llamada con su marco. **Fix**: la pasada `lower_prelude_fusions`
(generaliza la de V5; misma guardia `PreludeOrigin` — solo si `index_of`/`parse_int` y el
`unwrap_or` de `OptionOps` son los del prelude, sin overrides) reescribe
`Option#unwrap_or(index_of(s, sub), d)` → `__index_of_or(s, sub, d)` y
`Option#unwrap_or(parse_int(s), d)` → `__parse_int_or(s, d)` (opcodes `IndexOfOr`/`ParseIntOr`,
semántica byte-idéntica: mismo `char_index_of`/`trim().parse::<i64>()`). Cero arreglo etiquetado,
cero Option, cero marcos — el patrón P0.2 (`get_or`), ahora sobre wrappers de Option. **Medido**
(A/B, misma máquina): jsondeserialize VM **853 → 413 ms (−52 %)** con el `.ray` original y
**784 → 321 ms (−59 %)** con la variante B — muy por encima del estimado (−25–40 %): la fusión
también mata el enum, los `len()`/`[0]` del wrapper y el despacho genérico. Nativo neutro (su
Option ya era barato). Oráculo `option_unwrap_or_fusion_oracle` (casos fusionados, no-fusionados
—`unwrap_or` sobre otros Option, wrapper sin `unwrap_or`— y override del usuario, que NO se
fusiona). **Total jsondeserialize** desde la foto del bench: VM 998 → 321 ms (3.1×; de 20.8× a
6.7× de Go), nativo 224 → 84 ms (2.7×; a ~1.7× de Go). Plan/crónica del caso:
`docs/bench-jsondeserialize-plan.md`.

#### Fase 62 — R1/R2/R4a: la Pike VM de std/regex, 3.2–3.4× (22 jul, bench regex)

La comparación del bench políglota `regex` con el motor REAL (`import std/regex`, patrón compilado
una vez) daba VM 55.9 s / nativo 1.95 s (Go `regexp`: 77 ms; todos los demás lenguajes bindean
motores C/JIT — `std/regex` es el único escrito EN el lenguaje del bench). El perfil del nativo
nombró los hotspots DE LA LIBRERÍA y se atacaron ahí (raylang puro, cero cambios de motor):
**R1** — el set `seen` por GENERACIONES (un `[int]` por ejecución + contador) en vez de re-alocar
y re-llenar un `[bool]` con pushes POR POSICIÓN del texto (el nº 1 del perfil, ~7.4 M allocs);
**R2** — `is_anchored(prog)` (cadena Save/Jmp→AssertStart sin Splits) apaga la siembra de un hilo
por posición bajo `^` (moría en la aserción, pero pagaba `new_saves`+`add_thread` cada vez);
**R4a** — `copy_saves` por la concatenación nativa (`s + []`, un opcode que clona en Rust) en vez
del bucle de push. **R3** (saves copy-on-write) ya estaba implementada. **R4b** (reusar las listas
de hilos vía struct con longitud manual) EVALUADA y DESCARTADA por medición: nativo −9 % pero
**VM +17 %** — el GetField por nombre por hilo cuesta más que las 2 allocs/posición que ahorra
(reevaluar si P1.3/`GetFieldIdx` aterriza). **Medido** (checksum idéntico en cada paso): VM
**55.9 → 17.6 s (3.2×)**, nativo **1.95 s → 580 ms (3.4×; de 25× a 7.5× de Go)**. Análisis y
comparación completa: `docs/bench-regex-plan.md`; R5 (crate `regex` como feature de ray-runtime,
la liga de los 27 ms de Rust) queda dormida hasta demanda real.

#### Fase 63 — R5: el crate `regex` como motor de std/regex en el NATIVO (22 jul, bench regex)

Sexta feature de `ray-runtime` (`regex`, detectada POR USO como crypto/tls/sqlite). El diseño
preserva las dos garantías del proyecto: (1) **paridad de errores** — el parseo/validación del
patrón sigue siendo el parser raylang de std/regex (transpilado): al crate solo llegan patrones YA
validados, y `compile()`/los panics de las funciones libres dan los mensajes de siempre; el `Prog`
gana el campo `pat` (el fuente) y el transpilador intercepta las 7 funciones internas `run_*` →
`ray_runtime::regex::*`. (2) **paridad de comportamiento** — la ejecución traduce el DIALECTO de
std/regex al del crate: `\d\w\s` son sus clases ASCII fijas (no las Unicode del crate), cualquier
otro `\X` es el carácter literal (`\b` es la letra b), `.` casa también `\n`
(`dot_matches_new_line`), los índices se convierten a CARÁCTER (fast-path ASCII), `replace_all` es
literal (sin `$1`), y los matches VACÍOS siguen el bucle exacto de std/regex vía `find_at` (el
`find_iter` del crate omite el vacío adyacente al match anterior; std no — la tortura lo cazó:
`a*` sobre "baa" es `["", "aa", ""]`). Caché de compilación por hilo. `--without regex` NO
stubbea: el fallback es la Pike VM raylang transpilada tal cual — la implementación real.
**Medido** (bench regex 200k líneas): nativo **570 → 70.7 ms — POR DELANTE de Go** (`regexp`:
76.1) y a 2.6× del crate de Rust a pelo (27.1); la cadena completa del arco regex: VM 55.9 s →
17.6 s (Pike VM optimizada) y nativo 1.95 s → 70.7 ms (**27×**). Oráculo e2e nuevo
(`build_native_regex_via_ray_runtime_matches_the_vm`): tortura del dialecto byte a byte VM↔nativo
+ fallback. La VM conserva la Pike VM (el motor escrito en raylang, showcase intacto).

#### Fase 64 — TA1/TA2/TA4: la VM en cargas de muchos objetos (22 jul, bench treealloc)

El bench `treealloc` (binary-trees) puso a la VM en ~900 ms / decenas de MB donde el NATIVO corre en
20 ms — por delante de Go (30) y de la variante Rust (30). Tres hallazgos y tres fixes, todo medido
(análisis completo: `docs/bench-treealloc-plan.md`):

- **Lección metodológica**: el RSS y hasta el peak-commit de mimalloc son ADAPTATIVOS (el mismo
  binario daba 78 y 45 MB en tandas distintas; los A/B salían "idénticos" por compensaciones — la V6
  además se auto-compensa: mejorar la repr baja también los bytes contabilizados y retrasa el
  disparo). La memoria de la VM se mide ahora con una **sonda determinista** permanente
  (`RAY_HEAP_STATS=1`: picos exactos de objetos/bytes, slots, allocs).
- **TA1 — structs sin metadatos por instancia**: `VmStruct` pasa de `name: String + Vec<(String,
  HeapValue)>` (¡el nombre del struct y el de CADA campo se clonaban por instancia!) a
  `struct_idx + Vec<HeapValue>` (los nombres, en la tabla del programa). Churn de treealloc
  230→154 MB (−33 %).
- **TA2 — Slot 88→48 B**: `Obj::Map` BOXEADO (la variante de 64 B dimensionaba todo el enum `Obj` y
  con él cada ranura del heap), ids de `VmEnum` a u32, `Slot.bytes` u32 saturado. El vector de slots
  es el mayor componente del pico en cargas de muchos objetos: −45 % por ranura. Guardia de
  regresión `slot_stays_small` (≤48 B).
- **TA4 — singleton por variante de enum SIN payload**: `Option.None` asignaba un objeto de heap POR
  construcción (binary-trees: 2 por hoja); una variante vacía es inmutable y sin identidad
  observable → un handle canónico por fibra (raíz del GC). **Allocs totales 4.82 M → 3.20 M
  (−34 %)**; slots 524 k → 262 k entradas (46 → 12.6 MB acumulado, −73 %).

**Tiempo**: treealloc ~945 → ~805 ms (−15 %); benches de servicios +1–2 % (borde del ruido; el
deref del Map boxeado + los contadores de la sonda) — asumido. Batería completa + corpus nativo +
concurrencia verdes. Pendientes documentados: TA5 (niche de Option: 2 objetos por nodo → 1, cambio
de repr GRANDE), TA6 (marcos sin alloc por llamada — junto a P2.a), TA7 (payload inline aridad 1).

#### Fase 65 — MM1/MM2/MM3: aritmética flotante, fusión de indexado y FloatArray (22 jul, matrixmul)

El bench `matrixmul` (el único flotante de la suite) puso a la VM en 1.43 s (nativo: 31 ms, 3.2× Go).
Tres fixes medidos (análisis: `docs/bench-matrixmul-plan.md`): **MM1** — fast-path FLOTANTE en el
bucle de despacho (la aritmética float caía SIEMPRE a `apply_binary`; gemelo del fast-path entero de
Opt.4, semántica IEEE intacta) → −7.6 %. **MM2** — fusión de INDEXACIÓN (ronda 4 de
superinstrucciones): `[GetLocalLocal, Index]` → `IndexLL(s,t)` y `[GetLocal, Index]` →
`IndexLocal(t)`, con la semántica completa del índice factorizada en `do_index` (compartida por los
tres opcodes: arrays/IntArray/FloatArray/string/bytes + bounds) → acumulado −31 %; el patrón es
general y regala wordcount −5 %, sortnums −4.3 %, logparse −2.5 %. **MM3** — **`FloatArray`** (la
P1.2 diferida del arco P1, que descartó la representación "por tamaño" pero dejó viva la de
"mecanismo": este bench ES el cómputo que aquella preveía): arreglo homogéneo de floats a
8 B/elemento, gemelo completo de `IntArray` (specialize/promoción/degradación por el mismo embudo,
GC O(1)) → acumulado **1.43 → 0.93 s (−35 %)** y la matriz de 3.8 MB a ~1 MB. Restante: ~64 % es el
bucle de despacho (P2.a); en el NATIVO el gap con Go son los `borrow()` de RefCell por acceso —
candidato N6 (izar el préstamo de fila, loop-invariant) documentado para su propia medición.

#### Fase 66 — SN1/SN2: el nativo gastaba MÁS memoria que la VM (22 jul, sortnums)

Caso especial cazado por el usuario: en `sortnums` (ordenar 1M de ints) el binario NATIVO usaba más
pico que la VM (34.1 vs 28.8 MB; Go 11.1, Rust 17.1). El `--emit-rust` lo delató (análisis:
`docs/bench-sortnums-plan.md`): (1) **`for v in xs` clonaba el `Vec` ENTERO para iterar** (+8.4 MB
en 1M; además, divergencia latente con la VM, que itera por índice sobre el arreglo VIVO con la
longitud tomada al entrar); (2) **`__ray_sort` usa el sort ESTABLE** de Rust (buffer temporal n/2 =
+4.2 MB), donde la VM ordena primitivos con `sort_unstable` desde V5. Fixes: **SN1** — la forma
fusionada `__sort_prim` (solo primitivos, lo garantiza el checker) → `__ray_sort_unstable`
(idéntico observable; los tipos de usuario siguen en el estable); **SN2** — `for-in` sobre arreglos
por ÍNDICE sobre el arreglo vivo (la semántica de la VM), préstamo por elemento soltado antes del
cuerpo e incremento antes del cuerpo (`continue` correcto). **Medido**: pico nativo **34.1 →
26.1 MB (−24 %)** y tiempo **23.3 → 20.4 ms (−12 %)**, salida idéntica; el nativo vuelve a quedar
por debajo de la VM. Resto del gap con Rust (26 vs 17 MB): la semántica de `sort` (arreglo nuevo →
original+ordenado vivos a la vez) — compartida con la VM, documentada sin acción.

#### Fase 67 — N6: hoist de préstamos en loops puro-escalares del NATIVO (29 jul, matrixmul)

La re-medición post-fibras (§0.1) dejó `matrixmul` como el hueco más claro del nativo (11.6 ms,
2.0× rustc). El `--emit-rust` enseñó el porqué en una línea — el loop interno emitía
`ai.clone().borrow()[k].clone() * bj.clone().borrow()[k].clone()`: dos `Rc::clone` + dos
`RefCell::borrow` + dos bounds checks **por elemento**, y el guard del RefCell bloquea la
autovectorización de LLVM. Micro-A/B aislado: izar los `borrow()` fuera del loop da **5.5× y
alcanza el techo** del `Vec` plano (4.93 vs 4.91 ms) — el RefCell por elemento ERA todo el gap.

Dos piezas en el emisor (`src/transpile/emit.rs`):

- **N6a** — lectura `a[i]` sobre variable local no-celda → `a.borrow()[i]` directo, sin el
  `Rc::clone` intermedio (solo movía refcounts; `borrow` toma `&self`). Universal.
- **N6b** — en un `for` de rango cuyo cuerpo es **puro-escalar** (análisis conservador: solo
  `let`/asignación a escalares y aritmética/casts/lecturas `a[i]` de arreglos-de-escalar locales
  no-celda; una llamada, un `push`, un string o control de flujo lo desactivan), se IZAN los
  `borrow()` a guards antes del loop y se indexa el guard. Los extremos del rango se evalúan a
  temporales ANTES de crear los guards (si mutaran un arreglo, sería antes del préstamo). El
  recorte importa: izar un préstamo compartido por encima de un `borrow_mut` convertiría código
  válido en pánico — por eso "sin llamadas y sin mutación" es la condición, no una heurística.

**Medido** (M3 Pro, mediana intercalada, salida byte-idéntica): `matrixmul` nativo **11.24 →
5.72 ms (1.97×)** — **#1 de la mesa en tiempo** (rustc -O 5.70, empate estadístico; Go 7.59 queda
1.35× detrás; node pasa de 2.05× a **4.12×**). Resto del banco neutro (±0.3% intercalado;
sortnums/wordcount/jsonserialize/fibrec/loopsum/treealloc idénticos en salida). Corpus de paridad
completo verde en ambas variantes (fibras e hilos). Tests de forma emitida: dispara en el loop
puro-escalar, NO dispara con llamadas/push/strings.

#### Fase 68 — N-D/R6: fusiones de substring/split y el borde de capturas (29 jul, jsondeserialize/logparse/wordcount/regex)

La segunda mitad del análisis post-fibras: los cuatro benches de parsing pagaban **allocs que el
programa no pide**. Tres familias de fusión en el emisor + una en el borde regex, cada una con su
micro-A/B previo y su medición final (salida idéntica en todas; corpus de paridad verde ×2):

- **N-D1/N-D2** (`calls.rs`): `parse_int(s.substring(a,b))` e `index_of(s.substring(a,b), aguja)`
  — incluidas las formas `_or` que ya fusionaba D3 — trabajan sobre el **slice** `&s[lo..hi]` en el
  camino ASCII, sin materializar el `Rc<str>` (el `after_name` del parsing manual copiaba toda la
  cola de la línea solo para buscar en ella). El clamp espeja `__ray_substring` exactamente.
- **N-D4a/N-D4b** (`emit.rs`): `for w in s.split(sep)` itera el iterador de split **directo**; y
  `let f = s.split(sep)` consumido solo por `f[const]` se emite como **una pasada** que extrae
  únicamente los campos usados + la longitud (el pánico OOB replica byte a byte el del indexado de
  `Vec`, con la longitud real, en el punto de USO). El análisis es conservador: cualquier uso no
  const-index —iterarlo, pasarlo, `len`, índice variable, sombras— lo desactiva.
- **R6** (`ray-runtime/regex.rs` + borde): `captures_str` construye los `Rc<str>` **directo de los
  rangos de bytes** del match (un alloc por grupo), sin el `Vec<Option<String>>` intermedio ni su
  recopia. (R6b —reusar `CaptureLocations` por patrón— midió PEOR (+3 ms/200k, intercalado) y se
  descartó: el hash extra del patrón por llamada comía el ahorro.)
- **De regalo, un bug de paridad**: el `parse_int`/`parse_float` del nativo **no trimeaba** y la VM
  sí (`parse_int(" 42 ")`: VM `Some(42)`, nativo `None`). Cazado al escribir N-D1; arreglado, y el
  ejemplo nuevo `examples/stdlib/parse_fusion.ray` lo fija en el corpus para los tres motores.
- Dos fuentes del banco pasan a la forma **inline** (`index_of(line.substring(…), tail)`,
  `for w in line.split(" ")`) — la directa que fusiona el emisor y la que ya usaban las variantes
  de Go/Rust/JS (el mismo movimiento que hizo D4); checksums idénticos.

**Medido** (M3 Pro, mediana; fila completa re-corrida con el arnés):

| bench | antes | después | y la mesa |
|---|---|---|---|
| `logparse` | 27.1 ms | **21.5 ms (−20%)** | **#1 — bate a Go** (22.6) y el combinado tiempo×memoria también es #1 |
| `wordcount` | 46.7 ms | **38.4 ms (−19%)** | **#1 — bate a Go** (44.5) por 1.16×; combinado #1 |
| `jsondeserialize` | 83.2 ms | **74.4 ms (−12%)** | del 0.52× al 0.60× de Go; el hueco restante es la construcción de la línea y el slicing sin vistas |
| `regex` | 74.1 ms | **65.2 ms (−12%)** | pasa a **ganar a Go** (76.4); node conserva un 5% (0.95×) — motor contra motor, ver la nota del banco |

#### Fase 69 — R7: el crate `regex` como motor de std/regex también en la VM (29 jul, bench regex)

El último 284× de la tabla. El perfil del día lo descompuso limpio: 18.05 s del bench regex en la
VM = 65 ms del motor nativo × **~9× de algoritmo** (la Pike VM raylang con capturas copy-on-write
vs el crate, ambos compilados: 54 ms/20k con `--without regex`) × **~33× de interpretación** — y
ese 33× es la maquinaria genérica del intérprete repartida (despacho ~50%, push/pop ~15%,
get_local ~10%, GetField con búsqueda lineal por nombre solo ~4% → P1.3/GetFieldIdx no salva este
bench). Sin hotspot único que optimizar, se cerró por el mismo camino que el nativo (R5): la
**feature `regex` de la toolchain** (default; `ray-runtime/regex`) hace que el compilador de
bytecode intercepte las 7 `run_*` internas de std/regex — su cuerpo pasa a ser
`[RegexNative, Return]`, un opcode que lee el `Prog` (campo `pat`: el patrón fuente YA validado
por el parser raylang) y el texto de los locales del marco **sin clonar strings**, y despacha al
MISMO borde de ray-runtime que el binario nativo (idéntica traducción de dialecto, caché por
hilo). Los índices de `Option` se resuelven al compilar (nada se busca por nombre en caliente);
`Some((a,b))` se materializa como `IntArray` (la misma representación que daría `MakeArray`
especializado). El reparto de oráculos queda: **intérprete = Pike VM siempre** (el test nuevo
`regex_native_vm_matches_pike_interp` tortura el dialecto VM↔interp en cada `cargo test`, sin
rustc); build slim sin la feature o `RAYLANG_REGEX_PIKE=1` → la Pike VM interpretada tal cual
(fallback real, sin stubs). **Medido** (arnés del banco, ray PGO, checksum idéntico): VM
**18.05 s → 347.8 ms (52×)** — de 284× a **5.5× del nativo** (62.8 ms esa corrida) — y en el
**combinado tiempo×memoria sube del #10 al #8** (9.7 MB de pico, +0.9 sobre la Pike VM: la caché
del crate). El resto ya no es regex, es el bucle del bench interpretado (plantilla de string +
4 `parse_int` por línea); en tiempo puro sigue detrás de los scripting (todos bindean motores C).

#### Fase 70 — MM4: kernel `DotRange` con deopt — el bucle del producto punto en un opcode (29 jul, bench matrixmul)

El 117× de `matrixmul` no tenía hotspot: el bucle interno (`s = s + ai[k] * bj[k]`, 8M
iteraciones) eran **11 opcodes por iteración** (~79 ns) de pura maquinaria — otro peephole habría
dado ~2×, no órdenes de magnitud. El movimiento nuevo es un **kernel de bucle con deopt**, el
primer opcode que ejecuta un BUCLE entero: el compilador de bytecode reconoce el cuerpo exacto
`s = s + A[k] * B[k];` de un `for k in lo..hi` (s/A/B locales distintos entre sí y del índice) y
emite `DotRange` **delante de la guarda**, dejando el bucle completo emitido detrás. En runtime,
si los locales tienen la forma rápida (acc `Float` sin boxear, `A`/`B` `FloatArray`, rango dentro
de AMBOS arreglos), el producto punto corre en Rust —misma secuencia mul→add, mismo orden: el
float es **bit a bit idéntico**— y salta al final del bucle; si NO (arreglos de ints o degradados,
acumulador capturado, rango que se saldría), **no hace nada y cae al bytecode de siempre**: la
semántica de errores (índice fuera de rango con su posición, overflow checked del int) la da el
bucle normal — deopt de verdad, no una segunda implementación que pueda divergir. Los pases de
fusión aprenden que `DotRange.exit` es un destino de salto más (marcado + remapeo en los 4 pases
con desplazamiento). Tests: oráculo bit a bit del camino rápido, dot(a,a), rango vacío, y los
cuatro deopts (ints, OOB con paridad de error, overflow, acumulador boxeado); de paso quedó
documentada una divergencia PREEXISTENTE de columna en el error de un indexado fusionado
(`IndexLL` registra la posición del primer opcode del par — verificada sin kernel).
**Medido** (arnés del banco, ray PGO): `matrixmul` VM **664 → 23.9 ms (28×)** — de 117× a
**4.1× del nativo**, **empate estadístico con node** (23.87 ms, el JIT de V8) y **#4 del
combinado** tiempo×memoria (tras rs/native/go, por delante de lua/js/py). El límite ya no es el
bucle interno: es el resto del programa interpretado (construcción de filas con push, transpuesta,
checksum).

#### Fase 71 — V9: revisión del intérprete — ronda 5 de superinstrucciones y camino de llamada (29 jul, todo el banco)

Revisión general de la VM tras R7/MM4, guiada por perfil (sample con símbolos sobre
loopsum/fibrec/treealloc/sortnums): el tiempo está repartido entre el despacho (~50%), el
andamiaje por instrucción (~20-27% en top-of-stack de `run_worker`) y los accesores
(`push`/`pop`/`get_local`). Sin hotspot único, se atacó el NÚMERO de despachos y el camino de
llamada, con A/B intercalado del mismo binario en cada paso (gotcha de la Fase 57):

- **Ronda 5 de superinstrucciones** (el overhead de bucle a 2 instrucciones/iteración):
  `[GetLocalLocal, CmpJump]` → `LocalLocalCmpJump` (la guarda `i < n` con tope en VARIABLE —
  la ronda 3 solo cubría `local op const`); `[AddLocalConst(s,c), SetLocal(s), Jump]` →
  `IncJump` (el cierre completo del bucle contado en UNA instrucción) y sin salto detrás →
  `IncLocalConst`. El bucle de loopsum pasa de 10 a 7 despachos por iteración.
- **Camino de llamada**: `CompiledFn.has_captured` precomputado al compilar → `new_locals`
  decide con UN bool y rellena plano (`resize_with`), sin consultar `captured` slot a slot ni
  tocar el heap en el caso común (ninguna captura).
- **DESCARTADO por medición** (dos veces, no reabrir sin re-medir): `#[inline(always)]` en los
  accesores calientes (push/pop/get_local/…) — loopsum mejoraba pero fibrec/treealloc/
  jsondeserialize pagaban +4-7% (el `run_loop` gigante pierde layout/registros); el llenado de
  argumentos vía `drain`/helper `fill_args` (jsondeserialize +6-8% consistente); y el
  adelgazamiento del preámbulo del despacho (una indexación del marco, fetch con `get`, fuel
  condicional) — neutro donde debía ganar y +3% en jsondeserialize.

**Medido** (A/B intercalado, release plano): loopsum **−22.8%**, sortnums **−16.3%**, wordcount
**−13.4%**, matrixmul **−10.6%**, treealloc −2.2%, jsondeserialize 0%, fibrec +3% (layout: sus
opcodes no cambian... y bajo PGO se vuelve MEJORA). **Con el arnés del banco (ray PGO)**:
loopsum 623 ms (28× → **23×** del nativo), sortnums 178 (12× → **9.9×**), wordcount 217
(7.4× → **5.6×**), treealloc 682 (42× → **37×**), fibrec 878 (54× → **46×**), matrixmul 22.4
(4.1× → **3.9×**). El siguiente escalón del despacho (ip local al bucle con sync en los saltos
de marco, o punteros directos al chunk) queda anotado como el arco estructural pendiente.

#### Fase 72 — V10: el cuerpo del despacho, inlineado — la llamada oculta por instrucción (29 jul, todo el banco)

La continuación estructural de la Fase 71. El plan era el "ip local al bucle de despacho", pero
el perfil a nivel de INSTRUCCIÓN lo desmontó: el 23% de top-of-stack en `run_worker` era **un
único PC — el retorno de un `bl`**. El desensamblado lo dejó desnudo: el cuerpo del `match` de
instrucciones vivía en una **closure inmediatamente invocada** (M12.3: el `?` de los brazos
produce el `outcome` sin abortar el bucle, para capturar el fallo de una fibra hija), y LLVM
**no la inlineaba** — con lo que CADA instrucción del bytecode pagaba una llamada de función
real: ~12 stores para armar el entorno de la closure en la pila, `bl`, y la decodificación del
`outcome` al volver. La VM llevaba así desde M12.3, invisible hasta mirar el PC.

El fix es mínimo y mecánico: la closure pasa a ser un método `exec_instr(&mut self, instr, fi,
func, ip)` con `#[inline(always)]` y un ÚNICO call-site — el inliner lo funde en el bucle
(siempre honra `alwaysinline` con un solo sitio) y la capa desaparece entera. La semántica es
idéntica: `Ok(Some(v))` = fin, `Ok(None)` = seguir, `Err` = fallo capturable; `pos!()` se muda
con el cuerpo. Cero cambios en opcodes, compilador o modelo de errores.

**Medido** (A/B intercalado, release plano): **−16% a −27% en TODO el banco** — loopsum −25%,
sortnums −27%, treealloc −24%, fibrec −23%, matrixmul −19%, jsondeserialize −18%, wordcount −16%.
**Con el arnés (ray PGO), la tabla completa vs lo publicado esta mañana**: loopsum 421 ms
(28× → **15×**), fibrec 636 (54× → **36×**), sortnums 121 (12× → **6.8×**), wordcount 183
(7.4× → **4.8×**), treealloc 502 (42× → **27×**), jsondeserialize 269 (4.9× → **3.6×**),
logparse 67 (4.4× → **3.2×**), jsonserialize 74 (3.4× → **2.7×**), matrixmul 16.8 (→ **2.9×**),
regex 271 (→ **4.2×**). ⚠ Las cifras de loopsum/fibrec/treealloc de esta corrida las
infravaloraba el sesgo de prefijo del presupuesto del arnés — corregidas en la **Fase 73**
(439 ms/16×, ~755 ms/43×, 571 ms/33×). El "ip local" original queda sin motivo aparente tras esto (los reads
del marco ya no cruzan una frontera de llamada); si se reabre, que sea con un perfil nuevo.

#### Fase 73 — el arnés: el presupuesto cortaba por prefijo y sesgaba (30 jul, benchmarks/poly)

Bug del ARNÉS cazado por el usuario, no del lenguaje: el presupuesto de 5 s por variante
(`budget_s`, estilo hyperfine) cortaba la **cola** — la variante corría las primeras N rondas y
paraba (contador `8/15`, `12/15`), de forma aleatoria (el ruido decidía cuántas cabían) y **sin
marcarlo en las tablas**: la mediana sobre 5 muestras del prefijo se presentaba igual que una
sesión completa. Bajo deriva dentro de la sesión eso sesga: la variante recortada muestrea un
entorno distinto del de las completas. **Medido el sesgo** (mismo binario, controles `.native`
idénticos entre sesiones): `fibrec.ray` daba 636 ms con corte por prefijo y **750–762 ms** con
muestreo repartido o completo (`--budget 0`) — un −17% FICTICIO a favor de la variante lenta.

El fix, en `benchlib.run_variants`: el presupuesto ya no corta — **planifica**. Al coste
observado (pared ÷ corridas, en vivo) se calcula cuántas muestras caben (mínimo 5) y se
**reparten uniformemente entre las rondas** de la sesión (la variante salta las rondas que no le
tocan y sigue activa hasta el final): una recortada muestrea el MISMO entorno que las completas.
Y la honestidad: columna **Corridas** (`n/runs`, con ⚠ si hubo recorte) en todas las tablas
(CLI, TUI y exports) + un aviso al pie por cada variante recortada. Verificado con un arnés
sintético (la lenta cae en las rondas 0/3/6/9/12/15, no en el prefijo) y en vivo.

**Corrección de cifras publicadas** (Fase 72, filas `.ray` que excedían el presupuesto):
loopsum **439 ms (16×)** —se citó 421/15×—, fibrec **~755 ms (43×)** —se citó 636/36×—,
treealloc **571 ms (33×)** —se citó 502/27×—. El resto de filas `.ray` no se recortaba (coste ×
15 corridas < 5 s) y sus cifras siguen vigentes; los recortes en variantes de OTROS lenguajes
(p. ej. `sortnums.js`, `matrixmul.rb/pl`) también quedan ahora repartidos y visibles.

#### Fase 74 — V11: camino de llamada e inlining selectivo — fibrec 43× → 26× (30 jul, todo el banco)

Tras V10, el perfil de fibrec repartía ~30% en helpers fuera de línea (`get_local` 12%,
`new_locals` 7%, `push` 6%, `recycle_locals` 5%, `const_to_heap` 3%). La lección de la Fase 71
(inline(always) global = regresión por layout) se refinó a REGLA: **inlinear por número de
call-sites, no por frecuencia** — probado en ambos sentidos con A/B:

- `#[inline(always)]` en `new_locals`/`recycle_locals` (≤8 sitios): −3/−5% transversal ✓.
- `#[inline(always)]` en `get_local` (~30 sitios dentro del exec_instr gigante): +2/+4% ✗
  (mismo veredicto que en la Fase 71 — el tamaño manda).
- La alternativa para lo frecuente: **fast-paths por REFERENCIA escritos a mano en los brazos
  calientes** — helpers mínimos `local_int`/`const_int` (`Option<i64>` sin clonar el HeapValue
  ni materializar la constante con `const_to_heap`) en las dos guardas fusionadas
  (`GetLocalConstCmpJump`, `LocalLocalCmpJump`), la aritmética local-const (`Add/SubLocalConst`)
  y los incrementos (`IncLocalConst`/`IncJump`, con escritura directa Plain→Plain); y el caso
  Plain inline en los tres opcodes de carga (`GetLocal`/`GetLocalLocal`/`GetLocalConst`). El
  camino general (celdas boxeadas, floats, strings) queda tal cual debajo — misma semántica y
  los MISMOS errores (overflow con su posición).
- La sonda de picos del heap (`probe_*`, 4 contadores por `allocate`) pasa tras un bool leído
  de `RAY_HEAP_STATS` al crear el heap (la sonda es diagnóstico; el camino caliente paga una
  rama predecible).
- **DESCARTADO por medición (tercera vez — no reabrir)**: mover operandos con `drain` en
  MakeStruct/MakeEnum (+2% vs pop+reverse).

**Medido** (A/B intercalado, release plano): fibrec −10%, loopsum −12%, sortnums −7.5%,
wordcount −6%, matrixmul −5%, jsonserialize −4%, logparse −3%, treealloc −3%, resto ~0. **Con
el arnés (PGO, que amplifica los fast-paths): fibrec 490 ms (43× → 26×), treealloc 465
(33× → 25×), loopsum 346 (16× → 13×), sortnums 109 (6.0×), wordcount 177 (4.6×), matrixmul
15.8 (2.7×), regex 261 (4.0×), jsonserialize 69.6 (2.4×), jsondeserialize 255 (3.4×), logparse
66 (3.0×)**. El perfil de fibrec queda con run_loop al 76% y los helpers fuera del top — lo
que resta del 26× es la maquinaria de marco (push/pop de CallFrame, locals del pool) y el
despacho: el siguiente escalón sería el layout del marco (locals inline en el CallFrame para
aridades pequeñas), anotado sin abrir.

#### Fase 75 — V12: register file por fibra — los locales de todos los marcos, contiguos (30 jul, banco)

El escalón anotado en la Fase 74. Los locales dejan de ser un `Vec<Local>` POR MARCO (con pool
de reciclaje, Opt.2) y pasan a un **register file por fibra**: una sola pila contigua
(`Fiber.locals`) donde cada `CallFrame` guarda solo su `locals_base`. Entrar a una función =
`resize_with` al final; salir = `truncate` a la base — el camino de llamada no aloca NADA y los
locales de la cadena viva comparten líneas de caché. La base del marco se lee UNA vez por
instrucción (parámetro de `exec_instr`); el GC rootea los locales con un solo recorrido lineal
(antes: un Vec por marco); el pool (`locals_pool`) desaparece. `TailCall` trunca su propia
ventana (es el tope) y abre la nueva en el mismo sitio — los argumentos viven en la pila de
operandos, aparte, y sobreviven al truncado. El spawn construye la ventana de la fibra hija con
`build_locals` (mismo comportamiento que antes, celdas incluidas); el desenrollado de
`try_call` y `fail_current_fiber` truncan el register file con los marcos.

**Medido** (A/B intercalado, release plano): fibrec **−5.0%**, sortnums −3.3%, loopsum −2.9%,
wordcount −2.9%, treealloc −2.4%, matrixmul −1.7%; jsonserialize/jsondeserialize/regex oscilan
+0-3% entre corridas (dentro del ruido de layout; los controles `.native` bailan lo mismo). Con
el arnés (PGO): fibrec 470 ms, loopsum 339, treealloc 464 — mejoras de un dígito. La hipótesis
del escalón era buena pero V11 ya había comido casi todo el margen del camino de llamada: lo
que queda del 26× de fibrec es el despacho en sí y el push/pop del `CallFrame`. El valor
duradero de V12 es ESTRUCTURAL: cero allocs por llamada, GC roots lineal y una representación
lista para futuros pasos (marcos sin Vec de upvalues, bytecode con offsets absolutos).

#### Fase 2 — strings (14 jul, arco P2.b en marcha)

Extendido el transpilador a **strings** (`Type::String` → `Rc<str>`; concat, `to_string`, `len`, params/
retorno). El modelo de valores: escalares *unboxed*, heap en `Rc` (clon-al-leer = bump O(1), *sound* para
la semántica de valor de raylang sobre la de movimiento de Rust). Entorno de tipos propio (params + `let`
inferido) decide qué clonar. UFCS/métodos manglados (`__len`, `string#…`) se normalizan al método real.

**Lección de codegen (medir-primero también aquí)**: la bajada NAÍF de strings (`Rc::from(format!())` por
cada `+`, ~2N allocs por cadena) salió **0.7× — más LENTA que la VM** (mimalloc + opcodes de string son
eficientes). El fix decisivo: **aplanar la cadena de concat en UN solo `format!`** (`"user"+to_string(i)+
"-" → format!("user{}-", i)`, inlineando `to_string`) → 2 allocs por cadena en vez de ~2N. Resultado:

| `strbuild` (300k cadenas) | naíf | **aplanado** |
|---|---|---|
| ray-native vs VM | 0.7× (más lento) | **2.4× más rápido** (32 vs 76 ms) |

Un giro de 3.4× por el codegen. **Los strings van nativos y más rápidos que la VM** → P2.b sirve también
al nicho de servicios, no solo al cómputo — PERO requiere lowering LISTO (folding, y a futuro move-analysis
para evitar clones, SSO). El coste de P2.b completo está en esa optimización de codegen, no en la viabilidad.

#### Fase 3 — arreglos → `jsonserialize` ENTERO en nativo (14 jul)

`Type::Array(T)` → `Rc<RefCell<Vec<T>>>` (semántica de referencia + mutación, como el intérprete). Cubre:
literal `[…]`/`[]`, índice lectura/escritura (`a[i]` / `a[i]=v` → `borrow`/`borrow_mut`), `push`, `len`
(rama por tipo), `split`/`join` (helpers del preámbulo generado), `for x in <arreglo>` (itera una copia
del Vec para no retener el borrow) y `for c in <string>` (chars). Bug latente cazado: los *lvalues* ident
no deben clonarse (el `Assign` ahora los emite crudos). Escapado correcto de `format!` (`{`/`}`/`"`/`\`).

**Con esto se transpila `jsonserialize` ENTERO** (arreglos + strings + `to_string` + `join` + for-rango,
sin Map). Salida byte-idéntica a la VM. **Medido — un workload de SERVICIO real (serializar respuestas):**

| `jsonserialize` | ray-native | perl | node | ray-VM | ruby |
|---|---|---|---|---|---|
| tiempo | **41 ms 🥇** | 65 ms | 118 ms | 139 ms | 611 ms |
| vs líder | **1.0× (#1 de 8)** | 1.6× | 2.9× | 3.4× | 14.7× |

**El nativo transpilado es #1 de los 8 lenguajes** —bate a perl/node/php— y **3.4× la propia VM**.

#### Fase 4 — Map → LOS TRES benchmarks de servicio en nativo, #1 de 8 (14 jul)

`Map<K,V>` → `Rc<RefCell<HashMap<K,V>>>`. Cubre: `Map.new`, `insert`, **`add_to`** (`*entry(k).or_insert(0)
+= d`, el upsert de la VM), `get`/`get_or` (→ `Option` nativo, fusionado con `unwrap_or`), `contains_key`,
`keys`/`values` (ordenadas por clave → deterministas, helpers del preámbulo), `sort`, `len`, y
`parse_int(x).unwrap_or(d)` (→ `x.parse::<i64>().ok().unwrap_or(d)`). Gotcha: el parser deja `Map<K,V>`
como `Struct("Map",[K,V])` (el checker lo reclasifica en su tabla, no en la anotación) → `normalize_type`.

**Con esto se transpilan `wordcount` y `logparse` ENTEROS.** Salida byte-idéntica a la VM. **Medición
final del nicho de servicios completo (best-of-7, ray-native = transpilado + `rustc -O`):**

| Benchmark | ray-native | mejor rival | ray-VM | inicio (VM) |
|---|---|---|---|---|
| **jsonserialize** | **41 ms 🥇 #1** | perl 65 | 139 (3.4×) | 2.9× |
| **wordcount** | **93 ms 🥇 #1** | php 108 | 291 (3.1×) | **9.7×** |
| **logparse** | **53 ms 🥇 #1** | perl 63 | 145 (2.7×) | 4.9× |

**LOS TRES benchmarks de servicio: ray-native es #1 de los 8 lenguajes.** `wordcount` —el PEOR al empezar
(9.7× tras php)— ahora **le gana a php**: un giro de ~9×. P2.b lleva el nicho de servicios **entero** de
peor-de-la-clase a mejor-de-la-clase, con salida idéntica a la VM y tests verdes.

**Cobertura del transpilador tras 4 fases**: escalares · control (`if`/`while`/`for`) · recursión ·
strings (`Rc<str>`, concat aplanado) · arreglos (`Rc<RefCell<Vec>>`) · Map (`Rc<RefCell<HashMap>>`) ·
UFCS/métodos manglados · entorno de tipos propio.

#### Fase 5 — structs + enums + match (14 jul)

Tipos de usuario: **struct** → `Rc<RefCell<S>>` (referencia + mutación); **enum** → `Rc<E>` (inmutable,
permite recursión). Cubre: definiciones (Rust `struct`/`enum`), literal de struct, acceso/asignación de
campo (`p.x` / `p.x = v` → `borrow`/`borrow_mut`), construcción de variante (`Rc::new(E::V(..))`),
**`match`** (sobre `&*scrutinee`, bindings clonados a valores propios al inicio del brazo, patrones
variante anidados, `_`, binding-total), y **`impl Display`** por tipo (= el `Show` de raylang: `Name {
f: v }` / `Name.Variant(payload)`) para `print`. Gotcha: el parser deja el tipo enum como `Struct(n)` →
`declare` lo reclasifica a `Enum(n)`. Diferido: `@derive(Eq/Ord)`, patrones struct, guardas de `match`.

**Verificado — 9 ejemplos reales transpilan y dan salida byte-idéntica a la VM**: `structs` (campos,
mutación, **aliasing** por referencia, structs anidados), `inventario` (structs en arreglos), **`enums`**,
**`match_figuras`** (match con payload), **`lista_enlazada`/`lista_recorrido` (enums RECURSIVOS = listas
enlazadas)** + fib/gcd/primes/fizzbuzz. Los ejemplos que aún fallan son de OTRAS features (print de
arreglos, `const` de nivel superior, indexar strings), no de structs/enums.

**Cobertura tras 5 fases**: escalares · control · recursión · strings · arreglos · Map · structs/enums/
match · UFCS.

#### Fase 6 — cierre de flecos (14 jul)

Barrido de huecos pequeños para que **casi todos los ejemplos** transpilen y den salida byte-idéntica a
la VM: literales `char` (`{:?}` de char), casts `as` (int↔float, char↔int), `const` de nivel superior
(→ funciones `NAME()`), **print de arreglos** (`[e0, e1, …]` recursivo para anidados, vía `show_expr`),
indexar strings `s[i]`→char, `chars()`, `assert`/`assert_eq`, literal de Map `[k: v]`, `remove`. Y **dos
bugs reales de aliasing/inferencia**: (1) `p.x = p.x + 1` generaba `borrow_mut()… = …borrow()…` sobre el
MISMO RefCell → doble borrow en runtime; fix: el RHS a un temporal antes del `borrow_mut`. (2)
`type_of(match)` fallaba si el primer brazo usaba un binding del patrón; fix: primer brazo que resuelva.

**Resultado: 15 de 24 ejemplos** (`examples/data` + `examples/basics`) transpilan y coinciden con la VM
byte a byte — TODOS los de estructuras de datos (arreglos, matrices, structs, enums, pilas, **listas
enlazadas**) y básicos (casts, constantes, fizzbuzz, gcd, palíndromo, primes). Los 9 restantes necesitan
**fases de features grandes, no flecos**: Option/Result como enums reales (match sobre `get()`), closures,
genéricos de usuario (monomorfizar `Caja<T>`), tuplas, interpolación de strings, builtins de `std::math`,
`args()`, y el `for (k,v)` sobre Map.

#### Fase 7 — Option/Result + `?` (14 jul)

Estilo idiomático de errores en nativo, **mapeando `Option<T>`/`Result<T,E>` a los NATIVOS de Rust**
(genéricos gestionados por rustc, sin monomorfizar): `Option.Some(x)`→`Some(x)`, `Option.None`→`None`,
`Result.Ok/Err`→`Ok/Err`; `match` sobre Option/Result (patrones `Some`/`None`/`Ok`/`Err`, sobre `&opt`
sin `Rc`); operador **`?`** → el `?` de Rust; `get`/`remove`/`parse_int` devuelven el `Option` nativo;
`unwrap`/`unwrap_or` nativos. Gotcha clave: el checker inyecta las funciones del prelude (`parse_int`,
`read_int`, `get`, …) en `program.functions`; con `?` ya soportado, `read_int` transpilaba y referenciaba
`input()` (no soportado) → **`is_handled_builtin`** salta TODA función del prelude (lista extraída de
`src/prelude.ray`). Y las colecciones vacías (`[:]`/`[]`/`Map.new()`) no infieren K/V → se **emite la
anotación del `let`** (`let x: T = …`) para pinar la inferencia de Rust.

**17 de 24 ejemplos** transpilan y coinciden con la VM (añade `mapa`, `mapa_literal`). `?` verificado
end-to-end (mismo exit que la VM). Los 7 restantes necesitan **fases grandes**: genéricos de usuario
(`Caja<T>`), closures, tuplas, interpolación de strings, `std::math`, `args()`, `for (k,v)` sobre Map.

#### Fase 8 — closures + map/filter/fold (14 jul)

Estilo funcional en nativo: función-valor `fn(int)->int` → **`Rc<dyn Fn(i64)->i64>`** (invocable directo,
clon barato); función anónima → **closure `move` de Rust** (captura por valor: para los `Rc<RefCell>`
comparte el estado como las celdas del intérprete; los escalares se copian). Llamar a un closure en ámbito
→ `f(args)`. **`map`/`filter`/`fold`** (prelude) → **iteradores de Rust** (`iter().map/filter/fold`, la
closure ligada una vez a `__f`). `print` de una función → `<fn>` (como la VM).

**18/24 ejemplos** (añade `funciones`) + `stdlib` (map/filter/fold) — nativo ≡ VM byte a byte. **Diferido**:
la captura MUTABLE de un escalar (`contador()` que muta `n` capturado, `closures.ray`) diverge — necesita
el análisis de celdas (boxear en `Rc<RefCell>` los locales capturados-y-mutados), como el `captured_slots`
de la VM.

#### Fase 9 — genéricos (funciones + tipos) (14 jul)

**Genéricos vía los genéricos de Rust** (rustc monomorfiza → nativo, sin erasure): `fn id<T>(x: T) -> T`
→ `fn id<T: Clone + Display>(mut x: T) -> T`; `struct Par<A,B>`/`enum Caja<T>`/`enum Lista<T>` (recursivo)
→ structs/enums genéricos de Rust; `Struct(T)` con `T` en ámbito → el genérico `T` (no Rc-envuelto).
**Inferencia de llamadas genéricas por unificación** (`unify`/`subst_type`: liga los params de tipo de la
firma con los tipos de los args, sustituye en el retorno) — para los sitios sin anotación. **Función como
valor** (`aplicar(negar, …)`) → `Rc::new(fn)` (coerciona a `Rc<dyn Fn>`). Sustitución de los params de
tipo del enum/struct en los bindings de `match` y en el acceso a campos (`Caja<int>` → T=int). Bounds de
raylang (`T: Show`) → se emiten `Clone + Display`; los bounds de usuario (traits) → fase futura.

**23/37 ejemplos** (añade `genericos`, `tipos_genericos`, `inferencia`, `errores`, `opcional`) — nativo ≡
VM byte a byte. Los restantes necesitan el **sistema de traits** (`bounds`, `impls_genericos`, `traits`,
`trait_objects`, `metodos_por_defecto`, `operadores`, `anotaciones`/`@derive`) o misc (tuplas,
interpolación, `std::math`, `args()`, enteros con tamaño).

#### Fase 10 — traits (despacho estático + RayShow) (14 jul)

**Traits vía la ERASURE de M9**: el checker ya baja los métodos de trait a funciones mangladas
(`Punto#valor`) + paso de diccionarios (params función-valor); el runtime no sabe de traits. El
transpilador **emite el programa bajado** renombrando `#`/`::` a idents Rust (`mangle`) — los métodos son
funciones, los diccionarios son closures (`Rc<dyn Fn>`, ya soportados). Cubre: traits de usuario, impls
(sobre structs/enums Y builtins como `int`), **despacho estático**, **métodos por defecto**, **bounds**
(dictionary-passing), **impls genéricos**. Se saltan los impls del PRELUDE (Len/StrOps/MapOps sobre
builtins, el struct `Iter`); `eq`/`show`/`less` (Eq/Show/Ord) → `==`/`ray_show`/`<` nativos (guard
`name.contains('#')` para no chocar con una función de usuario homónima). Pieza clave: **`RayShow`** —
un trait propio (Display no vale: los structs son `Rc<RefCell<..>>` y `RefCell` no es Display, y un bound
`T: Display` fallaría) impl'd para todo tipo (builtins + structs/enums generados, recursivo, genérico-
consciente); `print`/`to_string` lo usan y los genéricos lo llevan como bound.

**27/37 ejemplos** (añade `traits`, `bounds`, `metodos_por_defecto`, `impls_genericos`) — nativo ≡ VM byte
a byte. Diferido (features avanzadas): `@derive(Eq)` con diccionarios, operator-overloading (`operadores`),
trait objects (`dyn`, `trait_objects`), `From`-conversion (`?`); + misc (tuplas, interpolación,
`std::math`, `args()`, enteros con tamaño, captura mutable, concurrencia).

#### Fase 11 — tuplas (14 jul)

`(a, b, …)` → **tuplas NATIVAS de Rust** (`(A, B,)`, heterogéneas, por valor — a diferencia del `Vec<T>`
homogéneo; el checker las borra a arreglos en runtime, pero el AST conserva `TupleLit`/`LetTuple`/
`Type::Tuple`, que bajo directo). Cubre: retorno de tupla, literal, acceso `t.0`/`t.1` (llega como `Field`
con nombre numérico → campo nativo, sin borrow), y **desestructuración** `let (q, r) = e;` (`_` descarta,
`var`→`mut`). **29/37 ejemplos** (añade `tuplas`, `interpolacion`).

#### Fase 12 — trait objects (`dyn`) (14 jul)

**El reto arquitectónico del arco**: el checker baja `dyn Trait` a un struct sintetizado `__dyn_T { data,
métodos… }` donde **`data` está tipado `Unit`** (placeholder; en runtime guarda el valor concreto — la VM
lo maneja con su `Value` universal). Ese **borrado de tipos por runtime choca de frente con los tipos
estáticos de Rust** (`data: ()` no puede guardar un `Cuadrado`). Es el ÚNICO sitio donde "emitir el
programa bajado" no basta. **Solución limpia (sin `Box<dyn Any>` ni downcast)**: el objeto dinámico se baja
a un **struct de CLOSURES que capturan el concreto** — un campo `Rc<dyn Fn(args)->ret>` por método (sin
`data`); la coerción envuelve cada método `m: { let __c=<concreto>; move |a| m_concreto(__c.clone(), a) }`,
y el despacho `(r.m)(r.data, a)` → `(r.borrow().m.clone())(a)` (se descarta el arg `data`). Firmas de los
métodos desde `prog.traits`. Cubre métodos por defecto sobre el objeto y `[dyn Trait]`.

**30/37 ejemplos** (añade `trait_objects`) — nativo ≡ VM byte a byte.

#### Fase 13 — `std::math` (14 jul)

El módulo `std/math` (`import std/math; math.sqrt(x)`, `math.PI`) mapea 1:1 a `f64` de Rust — **la VM ya
usa la impl de Rust** (`__sqrt`→`f64::sqrt`), así que emitir el método nativo da el MISMO resultado por
construcción. Las funciones float (`sqrt`/`pow`/`floor`/`sin`/`ln`/…) son wrappers `pub fn` sobre
primitivos `__*`; abs/min/max son **genéricas** (`T: Signed`/`Ord`, con diccionarios). Solución:
**interceptar `std::math::*` en el sitio de llamada** (`emit_math`) → método de `f64`
(`(x).sqrt()`, `(b).powf(e)`, `(x).abs()`, `(a).min(b)`; abs/min/max preservan int|float, ambos con esos
métodos en Rust), y las constantes `PI`/`E` → `std::f64::consts::{PI,E}`. Se **saltan** las funciones/
consts del módulo (`is_handled_builtin`/la emisión de const-fns) — sus wrappers llamarían al primitivo
`__sqrt` inexistente y las genéricas arrastrarían params-diccionario. `type_of` también mapea
`std::math::*` **antes** de la ruta genérica (su FnSig lleva el arg-diccionario `int#less`, que no
tiparíamos). `matematicas.ray` transpila y da salida byte-idéntica a la VM.

**31/37 ejemplos** (añade `matematicas`) — nativo ≡ VM byte a byte.

#### Fase 14 — `args()` (14 jul)

Argumentos de línea de comandos: `args() -> [string]`. Mapea a
`std::env::args().skip(1)` → `Vec<Rc<str>>` en la repr de arreglo (`Rc<RefCell<…>>`). El `skip(1)`
salta el nombre del binario; la VM salta el binario **y** el `.ray` (`argv` tras el archivo) → **equivalen**
(el usuario pasa los mismos argumentos posicionales en ambos). Verificado con `fib.ray` (que lee
`args()[0]` como nº de pasos vía `parse_int`): idéntico a la VM **sin** args (default 10) y **con** arg
(`fib 5`). El resto (`a.len()`, `a[0]`, `parse_int`, `match`) ya estaba soportado.

**32/37 ejemplos** (añade `fib`) — nativo ≡ VM byte a byte.

#### Fase 15 — `for` sobre Map (14 jul)

`for (k, v) in map` (destructuring de pares). El reto es el **orden**: la VM itera un Map por **clave
ordenada** (determinista, como keys()/values()), así que el nativo debe hacer lo mismo. Helper de
preámbulo **`__ray_pairs`** que materializa un `Vec<(K, V)>` ordenado por clave (suelta el `borrow` antes
del cuerpo, que podría mutar el Map — como el `for` sobre arreglo). El patrón tupla baja a `for (k, v) in
__ray_pairs(&map)`; un binder `_` (wildcard) → `_` de Rust. `for_bucles.ray` transpila y da salida
byte-idéntica a la VM (kiwis/manzanas/peras en orden alfabético).

**33/37 ejemplos** (añade `for_bucles`) — nativo ≡ VM byte a byte.

#### Fase 16 — `@derive(Eq)` (14 jul)

Igualdad derivada + bound `T: Eq`. **Decisión clave**: el checker ya baja los bounds de traits de USUARIO
(`T: Valor`) por **paso de diccionarios** —params ocultos `T#Trait#m` (valores función) + el impl manglado
`Tipo#m` como función ordinaria—, y el transpilador **ya lo emite tal cual** (así funcionan bounds.ray/
impls_genericos.ray). Eq es un trait más: en vez de un trait `RayEq` a la medida (que obligaría a DESCARTAR
los diccionarios y rompería los traits de usuario), se **reusa esa misma maquinaria**. Solo hacía falta
**dejar de saltar la emisión de `eq`**: el impl derivado `Punto#eq`/`Color#eq` (que genera `@derive`) y el
`int#eq` del prelude (`self == other`) se emiten como funciones ordinarias; `x.eq(y)` deja de mapearse a
`==` (que fallaba sobre `Rc<Struct>`) y fluye como llamada normal/al diccionario. Se sigue saltando `eq`
sobre contenedores (`[]`/Map/Channel/Task/…: clave no-identificador o `impl` no transpilable). `show`/`less`
siguen directos (RayShow / `<`). `anotaciones.ray` (`@derive(Eq, Show)` sobre Color/Punto/Forma +
`cuenta_iguales<T: Eq>`) transpila y da salida byte-idéntica a la VM.

**34/37 ejemplos** (añade `anotaciones`) — nativo ≡ VM byte a byte.

#### Fase 17 — `From`-conversion en `?` (14 jul)

El `?` que **convierte el error** vía `impl From<E1> for E2` (`fn convert`). El checker ya baja `leer()?`
—cuando el error de la función difiere del devuelto— a un `match` que en el brazo `Err` llama a la
conversión manglada `AppError#from#string`, con **temporales sintéticos `$to`/`$te`** como bindings. El
transpilador ya emite la función de conversión (es un `impl` de usuario, no se salta) y baja el `match`;
solo faltaba que el `$` (que el checker usa para temps y no es identificador Rust válido) se **manglara**
a `_D_`. Dos ajustes: `mangle` reemplaza `$`→`_D_`, y `emit_match`/`emit_pattern` aplican `mangle` en los
**sitios de binding** (antes crudos; los usos ya manglaban → ahora casan). `conversion_error.ray` transpila
y da salida byte-idéntica a la VM.

**35/37 ejemplos** (añade `conversion_error`) — nativo ≡ VM byte a byte.

#### Fase 18 — operator-overloading + `impl Show` custom (14 jul)

`a + b`/`a - b`/`a * b`/`-a` con `impl Add/Sub/Mul/Neg for Vec2`. Los **valores** ya salían bien: el
checker baja el operador sobrecargado a una llamada al método (`Vec2#add`), que el transpilador ya emite
(como cualquier impl de usuario). El bug real era el **`impl Show` CUSTOM**: `.show()` se mapeaba a
`.ray_show()` (el render default auto-generado `Vec2 { x, y }`), ignorando el `impl Show for Vec2` del
usuario (`(x, y)`). Fix (espejo de Eq): dejar de saltar la emisión de `show` (impl custom/derivado
`Tipo#show` + prelude `int#show` = `to_string(self)`) y dejar de interceptar `.show()` EXPLÍCITO → fluye
como llamada al impl / al diccionario del bound. **Sutileza semántica clave** (verificada contra la VM):
`print(x)`/`to_string(x)` usan el **render default** (RayShow), NO el `impl Show`; solo `.show()`
explícito usa el impl — así que `print`/`to_string` se dejan en `.ray_show()` y solo se cambia `.show()`.
Los tipos `@derive(Show)` (cuyo `Tipo#show` derivado produce el mismo formato) siguen intactos; el impl
custom de `Vec2` ahora se respeta. `operadores.ray` transpila y da salida byte-idéntica a la VM.

**36/37 ejemplos** (añade `operadores`) — nativo ≡ VM byte a byte.

#### Fase 19 — enteros con tamaño (`u8`/`u32`/`u64`) — CIERRA el corpus (14 jul)

Enteros de ancho fijo → los nativos de Rust (`Type::UInt(w)` → `u8`/`u32`/`u64`). Tres piezas: (1)
**literales tipados por contexto** — Rust no coacciona `i64`→`u8`; el checker ya inserta un `Cast`
explícito por cada coerción de literal (`200`→`(200i64 as u8)`), que el transpilador emite (helper
`emit_typed` como red de seguridad para literales sin cast: sufijo `200u8`, propagación al tipo de
elemento de un arreglo, o `(e) as uW`). (2) **aritmética ENVOLVENTE**: `a + b` sobre `u8` con `a,b`
sized → `a.wrapping_add(b)` (Rust **deniega en compilación** el overflow constante `200u8 + 100u8`, y el
`-O` solo desactiva el chequeo en *runtime*; `wrapping_*` garantiza mod 2^N como la VM). Solo `+`/`-`/`*`
entre operandos sized; `^`/`&`/`|` (bitwise) y los casts no desbordan. (3) **casts** `x as u32`/`as int`
vía el `as` de Rust (trunca/envuelve a N bits, igual que la VM). `enteros.ray` (hash FNV-1a con
wrap a 32 bits, `~0u8`, `u64` de 10^12) transpila y da salida byte-idéntica a la VM.

**37/37 ejemplos** (añade `enteros`) — **el corpus determinista COMPLETO** transpila y da salida
byte-idéntica a la VM.

**Cobertura tras 19 fases — ARCO P2.b (transpilar-a-Rust) COMPLETO**: escalares · control · recursión ·
strings · arreglos · Map · structs/enums/match · Option/Result/`?` (+ From-conversion) ·
closures/map/filter/fold · genéricos (fns + tipos) · traits (estático + defaults + bounds) · tuplas ·
trait objects (`dyn`) · `std::math` · `args()` · `for` sobre Map · `@derive(Eq)` · operator-overloading +
`impl Show` custom · **enteros con tamaño** · const/char/cast · UFCS. **El transpilador cubre el lenguaje
COMPLETO** del corpus con salida byte-idéntica a la VM (**37/37 ejemplos deterministas**). Fuera del
corpus determinista quedan solo features no-transpilables por naturaleza (I/O no determinista: stdin/env;
concurrencia M12: `spawn`/canales → "caen a la VM" en v1) y limitaciones acotadas conocidas (captura
mutable en closures → `FnMut`, `.show()` de una función, protocolo `Iterator<T>`). La tesis de P2.b queda
**probada de punta a punta**: `ray build --native` transpila todo el lenguaje a Rust nativo, y la medición
del spike (fibrec 5.4× más rápido que node, 61× que la VM) se generaliza a programas reales.

#### Fase 20 — `ray build --native` (el subcomando de producto)

El flag oculto `--emit-rust` (spike) se cablea en el subcomando de producto: **`ray build --native [-o
<salida>]`** carga+chequea, transpila a Rust (`transpile::transpile`), escribe un `.rs` temporal e invoca
**`rustc -O -A warnings`** → binario nativo (nombre por defecto = *stem* del archivo; `-o` lo cambia).
Requiere `rustc` en el PATH; el test de integración lo salta limpiamente si no está. **Modelo dev=VM /
deploy=nativo**, como Rust: `ray run` (VM, arranque ≤5 ms, iteración rápida) para desarrollar; `ray build
--native` para el binario de producción.

**Medición end-to-end (14 jul, fib(35) recursivo, best-of-3, release+`-O`)**:

| motor | tiempo | vs node |
|-------|--------|---------|
| raylang **nativo** (`ray build --native`) | **0.02 s** | **5× más rápido** |
| node v26 | 0.10 s | — (referencia) |
| raylang VM (release) | 1.53 s | 15× más lento |

El nativo bate a node **5×** y a la propia VM **~76×**. **raylang pasa de peor-de-la-clase** (la VM era
12.5× más lenta que node en el banco original) **a mejor-de-la-clase** en cómputo — el giro ~68× del spike
se confirma en el pipeline real. Test de integración `build_native_produce_un_binario_que_corre_como_la_vm`
(`tests/cli_cli.rs`): el binario nativo da salida idéntica a la VM.

#### Fase 21 — el nicho de servicios en nativo + I/O de entrada transpilable

**El nicho de servicios, medido en nativo** (14 jul, best-of-3): los 3 benchmarks del banco poliglota
(wordcount/jsonserialize/logparse) **ya transpilaban** (generan datos sintéticos en memoria: split + Map +
sort, sin I/O). Compilados con `ray build --native` y comparados con los líderes del nicho:

| bench | ray-nativo | node | php | python | ray vs líder |
|-------|-----------|------|-----|--------|--------------|
| wordcount | **0.09 s** | 0.16 | 0.10 | 0.17 | ~1.1× (empata php) |
| jsonserialize | **0.04 s** | 0.11 | 0.08 | 0.15 | **2× más rápido** |
| logparse | **0.05 s** | 0.09 | 0.07 | 0.10 | **1.4× más rápido** |

El nicho de servicios era donde raylang iba **2.9–9.7× por detrás** del líder (banco original) → **1.9–2.5×**
tras P0 → ahora **el más rápido o empatado** en nativo. El giro se completa en los DOS perfiles (cómputo y
servicios).

**I/O de entrada transpilable** (para programas reales, no solo los benchmarks sintéticos): se añaden al
transpilador los builtins de **lectura**. Del prelude (nombre pelado): `input() -> Option<string>` (una
línea de stdin, quita `\n`/`\r` finales, `None` en EOF — byte-idéntico a la VM), `read_int() -> Option<int>`
(input + parse). Del módulo `std/fs` (cualificado `std::fs::*`, interceptado por prefijo como `std::math`):
`read_file -> Result<string,string>` (`std::fs::read_to_string`), `write_file -> Result<int,string>`,
`exists -> bool`. No deterministas → sin oráculo; se prueban por subproceso (nativo vs VM con el mismo
stdin/archivo) en `tests/io_cli.rs::native_io_de_entrada_coincide_con_la_vm`. Diferido (aún fuera):
handles de archivo (`open`/`read_line`/`write`/`close`), `env`/`args`-de-entorno, `list_dir`/`remove_file`.

#### Fase 22 — handles de archivo (`open`/`read_line`/`write`/`close`)

I/O bufferizada con handles (M11.8): un servidor/parser que streamea un archivo. `open`/`read_line`/`write`
viven en `std/fs` (cualificados `std::fs::*`, por `emit_fs`); `close(h)` es un builtin pelado ad-hoc (para
un handle de archivo, int → 0). La VM guarda los archivos abiertos en un **registro global de proceso**
(`Mutex<HashMap<i64, OpenHandle>>` + contador); el transpilador **emite el mismo registro** en Rust
(`__RayHandle` = Reader(BufReader)/Writer(File), `__RayReg` tras `Mutex`/`OnceLock`, `__ray_open/read_line/
write/close`) — mensajes de error **byte-idénticos** a la VM (`invalid open mode…`, `invalid file handle:
N`, `the handle is open for reading, not writing`). El registro se **anexa al final** del `.rs` (Rust
permite items top-level en cualquier orden) y **solo si el programa usa handles** (flag `needs_handles`,
activado al emitirlos) → los programas sin handles no lo arrastran. `open`→`Result<int,string>`,
`read_line`→`Option<string>` (bufferizada, sin `\n`), `write`→`Result<int,string>` (nº de caracteres,
como `s.len()` de la VM), `close`→`int` (0). Verificado nativo ≡ VM (escribir + releer línea a línea + los
3 casos de error) por subproceso en `tests/io_cli.rs::native_handles_de_archivo_coinciden_con_la_vm`.
Diferido (aún fuera): `env`/`args`-de-entorno no determinista, `list_dir`/`remove_file`, sockets/TLS.

#### Fase 23 — `list_dir`/`remove_file` (gestión de archivos)

Cierra la gestión de archivos común: `remove_file(path) -> Result<int,string>` (`std::fs::remove_file` →
`Ok(0)`/`Err(msg)`) y `list_dir(path) -> Result<[string],string>` (`std::fs::read_dir`, nombres
**ORDENADOS** → determinista, como la VM). Ambos en `std/fs` (cualificados, por `emit_fs`); `list_dir`
reconstruye el `[string]` en la repr del transpilador (`Rc<RefCell<Vec<Rc<str>>>>`). Mensajes de error
byte-idénticos a la VM (el `e.to_string()` del OS: `No such file or directory (os error 2)`, …). Verificado
nativo ≡ VM (listar ordenado + borrar ok/inexistente + dir inexistente) por subproceso en
`tests/io_cli.rs::native_list_dir_y_remove_file_coinciden_con_la_vm`.

#### Fase 24 — directorios + metadatos (`mkdir`/`rename`/`copy_file`/`is_dir`/`file_size`…)

Cierra el módulo `std/fs` (M67): `mkdir` (`create_dir_all`), `remove_dir` (solo vacío), `rename`,
`copy_file` (`std::fs::copy(..).map(|_|())`) → `Result<int,string>` (Ok(0)/Err); `is_dir`/`is_file` →
`bool` (`Path::is_dir`/`is_file`); `file_size` → `Result<int,string>` (`metadata`; un directorio es error
con el mensaje byte-idéntico a la VM `no es un file`). Los cuatro de resultado unitario comparten un solo
brazo parametrizado (nombre de la fn de Rust + aridad + si mapea el retorno). La **escritura atómica**
(temp + `rename`) ya es transpilable. Verificado nativo ≡ VM (ciclo completo mkdir→escribir→copiar→
renombrar→borrar + errores) por subproceso en `tests/io_cli.rs::native_directorios_coinciden_con_la_vm`.
**La I/O de archivos del transpilador queda COMPLETA — TODO `std/fs`**: leer/escribir entero
(`read_file`/`write_file`), consultar (`exists`/`is_dir`/`is_file`/`file_size`), streaming con handles
(`open`/`read_line`/`write`/`close`), stdin (`input`/`read_int`), gestión de archivos (`list_dir`/
`remove_file`) y de directorios (`mkdir`/`remove_dir`/`rename`/`copy_file`). Diferido (aún fuera):
`env`/`args`-de-entorno no determinista, I/O binaria (`*_bytes`), sockets/TLS.

#### Fase 25 — proyectos multi-módulo / cápsulas → UN binario nativo

`ray build --native` sobre un `main.ray` que importa otros módulos/cápsulas produce **un solo binario**:
el loader ya aplana `main` + sus `import`/`from`/cápsulas (transitivos) en **un `Program`** antes de
transpilar (mismo camino que `ray run`). **Bug encontrado y arreglado**: el loader namespaca los nombres a
`modulo::nombre`; el transpilador manglaba las FUNCIONES (`geo::area`→`geo_CC_area`) pero **no los TIPOS**
(`struct geo::Punto` → `::` ilegal en un identificador Rust → `rustc` fallaba). Fix: aplicar `mangle` a los
nombres de tipo en los ~9 sitios de emisión (def de struct/enum, referencias en `rust_ty`, literal de
struct, construcción de enum, target + arms de los impls de RayShow, patrones de match). **Sutileza de
render** (verificada contra la VM): el `print(x)` default (RayShow) muestra el nombre **COMPLETO**
namespacado (`geo::Punto { … }`), mientras que el `.show()` de `@derive(Show)` muestra el **LOCAL**
(`Punto`) — el derivado ya lo trae bien (string literal del codegen del checker), y RayShow usa el completo.
`@derive(Eq)` cruza módulos sin cambios (diccionarios). Los 3 proyectos reales (`examples/modulos`,
`examples/capsula`, `examples/proyecto`) transpilan y dan salida byte-idéntica a la VM. Archivo único
(sin `import`) intacto (`mangle` es la identidad sin `::`). Tests: unitario (los tipos se manglan, Display
completo) + integración (`build_native_de_un_proyecto_multi_modulo_es_un_solo_binario`, `tests/cli_cli.rs`).

#### Fase 26 — I/O binaria (el tipo `bytes`)

Primer tipo nuevo del transpilador desde los enteros con tamaño: **`bytes`** (secuencia INMUTABLE de
octetos) → **`Rc<[u8]>`** (clon barato/compartible, como `Rc<str>`). Piezas: (1) literal `b"..."` →
`Rc::<[u8]>::from(vec![…u8])`; (2) `impl RayShow for Rc<[u8]>` → **hex** minúsculas sin separador
(`{:02x}` por octeto, como `bytes_to_hex` de la VM) → `print`/`to_string` dan lo mismo; (3) `==` gratis
(`Rc<[u8]>` compara contenido); (4) builtins: `to_bytes` (UFCS, `s.as_bytes()`), `from_utf8`
(`std::str::from_utf8` → `Result<string,string>`), `sub_bytes` (corte `[i,j)` con clamp, nunca falla),
`len`; (5) **I/O**: `read_file_bytes` (`std::fs::read`) / `write_file_bytes` (`std::fs::write`, Ok(len)) /
`append_file_bytes` (`OpenOptions::append`) → abre parsear/generar formatos binarios en nativo. **Bug de
concatenación cazado y arreglado**: `"x: " + to_string(b)` inlinaba `b` como `{}` (Display), pero `[u8]`
(y struct/enum/array) NO son Display → ahora el inline solo aplica a primitivos Display; el resto pasa por
`ray_show`. Al cubrir `bytes` el `match` de `emit_expr`/`type_of` pasó a ser **exhaustivo sobre `ExprKind`**
(se quitaron los `_ =>` muertos → una variante nueva del AST rompe la compilación, mejor que un error en
runtime). Verificado nativo ≡ VM (hex, sub_bytes, from_utf8, round-trip de archivo) por subproceso en
`tests/io_cli.rs::native_io_binaria_coincide_con_la_vm`. Corpus 37/37 + multi-módulo intactos. Diferido:
`env`/`args`-de-entorno, sockets/TLS.

#### Fase 27 — `env` de entorno (cierra la I/O de proceso)

`env(name) -> Option<string>` → `std::env::var(&*name).ok().map(Rc::<str>::from)` (`Some` si está,
`None` si no — como la VM). Con `args()` (ya soportado, Fase 14) el **entorno de proceso queda cubierto**:
un programa nativo lee las mismas variables de entorno y argumentos posicionales que bajo la VM. Determinista
si el harness controla el entorno → test de integración `build_native_env_y_args_coinciden_con_la_vm`
(`tests/cli_cli.rs`): el binario nativo con `RAY_IT_VAR=hola` y args `uno dos` da la salida de `ray run
prog.ray uno dos` con el mismo env. El test `rechaza_` pasa a usar `spawn` (concurrencia, aún fuera). Corpus
37/37 intacto. **Diferido restante**: concurrencia (`spawn`/canales → "cae a la VM" en v1) y red
(sockets/TLS) — ambos requieren runtime propio, no I/O simple.

#### Fase 28 — concurrencia CSP (spawn + canales) — hilos de SO reales

**Decisión de modelo (con el usuario): hilos de SO reales** (paralelismo de verdad), no el scheduler
cooperativo determinista de la VM. La VM ya corre multicore no-determinista por default (M38); su salida
casa con `--deterministic` porque los programas concurrentes bien hechos son **deterministas por diseño**
(pipelines FIFO). Primera fase: el **slice CSP** (M12.1/M12.2). `Channel<T>` → **`__RayChan<T>`**, un canal
**MPMC thread-safe propio** (`Arc<(Mutex<VecDeque>, Condvar)>` — sin deps, el `.rs` es standalone) con
backpressure (bounded), cierre y FIFO. `Channel.new()` (no acotado) / `Channel.bounded(n)`; `send`/`recv`
(→ `Option<T>`) / `close` (ad-hoc: canal → `.close()`, handle de archivo → int); `spawn(fn(){…})` →
**`std::thread::spawn(move || …)`** (fire-and-forget; el `Task<T>` se descarta — `join` es la fase
siguiente). **Gotcha clave**: el closure captura por `move`, pero varios spawns/main comparten el mismo
canal → antes de cada `spawn` se **clonan** los canales en ámbito (`in_scope_channels`, Arc bump) para que
el closure mueva un clon y el original siga usable. `T: Send` (primitivos en v1; canales de string/struct →
diferido, necesitarían el modelo de valores thread-safe). **Verificado**: `examples/concurrency/
concurrencia.ray` (pipeline productor→cuadrador→main) transpila a un binario nativo con hilos reales y da
salida byte-idéntica a la VM (`1 4 9 16 25 55`), **estable en 10/10 corridas** pese al paralelismo real.
Test de integración `build_native_concurrencia_csp_coincide_con_la_vm` (`tests/cli_cli.rs`). El test
`rechaza_` pasa a usar `select`. Corpus 37/37 + multi-módulo intactos. **Diferido**: `select`, structured
(`scope`/`join`/`Task`), cancelación; canales de tipos no-Send.

#### Fase 29 — structured concurrency (`Task`/`join`/`scope`)

Segundo slice (M12.3): spawn tareas, recoge resultados. `Task<T>` → **`__RayTask<T>`** = un
`JoinHandle<T>` envuelto en `Arc<Mutex>` que **cachea el resultado** (join una vez ejecuta el hilo; joins
posteriores devuelven el clon cacheado → una tarea se une explícitamente **o** por el scope, no dos veces).
`spawn(fn()->T)` pasa de fire-and-forget a **`__ray_spawn`** → devuelve el `Task` **y** se registra en el
scope activo; `join(t)` → `t.join()` (espera + re-lanza si falló; ad-hoc con el `join(arr,sep)` de strings,
se distingue por el tipo del primer arg); `scope(fn()->R)` → **`__ray_scope`**, que corre el cuerpo y al
salir **une todas** las tareas lanzadas dentro. Mecánica: un **thread-local** `__SCOPES` = pila de frames;
cada frame acumula clausuras-de-join; `__ray_spawn` empuja la suya al frame más interno; `__ray_scope`
las ejecuta al salir. `T: Send + Clone` (primitivos). Verificado: `examples/concurrency/structured.ray`
(3 tareas `cuadrado(3/4/5)` unidas con `join`, + un scope que espera un `spawn` sin join explícito)
transpila con hilos reales y da salida byte-idéntica a la VM (`50`, `7`), estable 10/10. `spawn`
fire-and-forget (concurrencia.ray, sin scope) sigue funcionando (sin scope activo → tarea detached). Test
de integración `build_native_structured_concurrency_coincide_con_la_vm`. **Diferido**: `select` (M12.4),
cancelación (M12.5); canales de tipos no-Send.

#### Fase 30 — `select` sobre varios canales

Tercer slice (M12.4): `select(chs: [Channel<T>]) -> int` → índice del PRIMER canal listo para recibir
(cola no vacía ∨ cerrado). Runtime `__ray_select` = **poll con backoff** del índice menor listo (std no
tiene un select multi-condvar; un `sleep(50µs)` entre rondas evita el busy-spin; el resultado es correcto).
`select(chs)` → `__ray_select(&chs.borrow()[..])`. **Hallazgo importante** (verificado): el **orden** de
`select` es inherentemente **no-determinista bajo paralelismo real** — la VM misma, en su default multicore,
ya alterna entre `100 101 200 201` y `200 100 101 201` (solo `--deterministic` lo fija). Así que el nativo
**no** casa byte-a-byte con una corrida única, pero SÍ el **invariante**: el multiset de valores
`{100,101,200,201}`, el `total` (602) y el **exit code** (90 = 602&0xFF) — todos order-independientes.
El test de integración `build_native_select_invariante_coincide_con_la_vm` verifica ese invariante (multiset
ordenado + exit), no un orden fijo — honesto con la semántica. `examples/concurrency/select.ray` transpila.
Corpus 37/37 intacto. El test `rechaza_` pasa a usar `signals()` (canal de señales del SO, M88.1). **Queda
en concurrencia**: `signals()` (señales del SO — runtime de señales aparte), cancelación de hermanas M12.5
(automática), `try_join`/`Selected<T>`/`cancel(t)` explícito; y canales de tipos no-Send.

#### Fase 31 — `signals()` — el apagado ordenado (patrón microservicio)

Cierra el ejemplo `senales.ray` (M88.1): `signals() -> Channel<int>` = el canal de señales del SO
(SIGTERM=15/SIGINT=2 llegan como int; singleton). Réplica del truco del **self-pipe** de la VM, con
**FFI a libc sin crates** (el `.rs` es standalone; `pipe`/`write`/`read`/`signal` viven en libSystem/libc,
siempre enlazadas): el handler `__ray_on_signal` (async-signal-safe: solo un `write` + un store atómico)
escribe el nº de señal a un pipe; un **hilo lector** lo lee (bloqueante, sin poll) y lo `send`ea al
`__RayChan<i64>`. `signals()` → `__ray_signals()`, singleton vía `OnceLock` (instala los handlers una vez).
Unix-only (el diferido no-unix se documenta). Verificado nativo ≡ VM byte a byte: corriendo `senales.ray`,
procesa 3 items de `trabajo` y al recibir **SIGTERM** (o **SIGINT**) imprime `señal 15/2: drenando y
apagando` y sale limpio — estable en varias corridas. Test de integración (unix)
`build_native_signals_apagado_ordenado` (`tests/cli_cli.rs`): lanza el binario, envía `kill -TERM`, verifica
el apagado. **Los 4 ejemplos de concurrencia transpilan** (`concurrencia`/`structured` byte-idénticos;
`select`/`senales` con el invariante correcto). El `rechaza_` pasa a usar `try_join`. Corpus 37/37 intacto.
**Diferido restante en concurrencia**: `try_join`/`Selected<T>`/`cancel(t)` explícito, cancelación
automática de hermanas M12.5, canales de tipos no-Send.

#### Fase 32 — canales/tasks de `string` y `bytes` (tipos heap inmutables)

`Channel<string>`/`Channel<bytes>` (y `Task<…>`). **El obstáculo**: los valores del transpilador son
`Rc`/`RefCell` (mono-hilo, `!Send`), y cruzar un hilo exige `Send`. El **modelo de valores thread-safe
completo** (Arc/Mutex para todo) NO es un drop-in: `a[i] + a[j]` (dos lecturas del mismo arreglo) emite dos
`.borrow()`, legal en `RefCell` (lecturas compartidas) pero **deadlock** con `Mutex`/`RwLock` (re-lock
mismo hilo, no-portable) → requeriría aislar cada borrow. **Subconjunto limpio y seguro**: los heap
**INMUTABLES** (`string`/`bytes`) se mandan **copiando al BORDE** a una repr Send (`Arc<str>`/`Arc<[u8]>`)
y de vuelta al recibir — **sin tocar el modelo de valores** (todo sigue `Rc`, mono-hilo). Como son
inmutables, copiar es semánticamente idéntico. `send_type(T)` da la repr del canal (primitivos igual,
string/bytes→Arc, structs/arreglos/Map→error claro); `send` convierte con `Arc::from(&*v)`, `recv` con
`.map(|x| Rc::from(&*x))`, `spawn(fn()->string)` envuelve el retorno del closure (corre en otro hilo),
`join` desenvuelve. Verificado nativo ≡ VM: `Channel<string>` (pipeline de saludos), `Task<string>`,
`Channel<bytes>` — byte-idénticos, estables. Int/float/bool/char intactos (sin conversión); struct/arreglo
por canal → error `canal/tarea de tipo no-Send`. Test de integración
`build_native_canal_de_string_coincide_con_la_vm`. Corpus 37/37 intacto. **Diferido**: canales de
structs/arreglos/Map (mutables → el modelo thread-safe con sus hazards); `try_join`/`Selected`/`cancel`,
cancelación M12.5.

#### Fase 33 — tier de optimización `ray build --native --release` (medido)

Optimización del BINARIO nativo, con el método **medir-primero**. Medición (best-of-6, sobre el binario
transpilado):

| flags de rustc | fibrec (cómputo) | wordcount (Map/alloc) | compilación |
|----------------|-----------------|-----------------------|-------------|
| `-O` (opt2, default) | 0.10 s | 0.10 s | 0.21 s |
| `opt3 + lto=fat + codegen-units=1 + target-cpu=native` | 0.10 s | **0.09 s** | 1.83 s |

**Conclusión**: los flags agresivos dan **~10 %** en cargas de asignación/Map (wordcount), **nada** en
cómputo puro (fibrec — rustc ya lo deja óptimo en opt2, un solo archivo/crate → inlining completo), a
cambio de **~9× de tiempo de compilación** y un binario **no portable** (features de la CPU del host).
**PGO se DESCARTÓ** (como el NaN-boxing de P1): con `-Cprofile-generate`+entrenamiento+`llvm-profdata`+
`-Cprofile-use`, wordcount quedó en 0.08 s **igual que sin PGO** — sin ganancia medible y con alta
complejidad (requiere un run de entrenamiento con input representativo). Decisión de producto: un **tier**,
como cargo dev/release. `ray build --native` → `-O` (rápido, portable, el mejor equilibrio para dev/deploy
general); `ray build --native --release` → `opt3+lto+cgu1+target-cpu=native` (el ~10 % extra cuando importa,
asumiendo compilación lenta y binario no portable). Ambos dan salida byte-idéntica (solo cambian los flags
de rustc). Test de integración `build_native_release_produce_binario_correcto`. Ayuda + module-doc
actualizados.

**Lo que el spike NO cubre (= el trabajo real de P2.b completo)**: strings, arreglos, structs, enums,
closures, genéricos, `Map`, y sobre todo la **semántica de referencia + GC** (raylang: mark-sweep;
Rust: `Rc<RefCell>`/arena) y la **concurrencia** M12/M38. raylang mapea 1:1 en lo estructural
(struct→struct, enum→enum, `?`→`?`, genéricos→genéricos); lo duro es el GC/aliasing y el runtime de
fibras. Estimación: es un arco grande (comparable a la VM o al self-hosting), pero **sin incógnitas de
viabilidad** tras el spike — es ingeniería, no investigación. Orden sugerido del arco completo: escalares
(hecho) → datos con `Rc` → control (match/closures/`?`) → genéricos (monomorfizar) → GC/aliasing →
concurrencia (o "spawn cae a la VM en v1"). Validación gratis: oráculo conductual + 33 ejemplos +
self-hosting por el tercer backend.

### Arco P3 — runtime (cuando asome en el perfil)

- **GC**: nursery/bump-allocation para la basura joven (los `Option`/arrays temporales).
  *Nota: si P0 elimina esas alocaciones, puede no hacer falta.* Pausas ya resueltas
  (heap-por-fibra, 0.12 ms).
- **Canales**: Condvar vs busy-poll, sharding — solo con contención real (send_heavy).
- **Multicore ya existe** (M38, pool M:N 3.84×): los benchmarks poliglota son
  single-thread; para throughput de servicio real ray ya escala por fibras — contarlo
  (benchmark de servicio concurrente vs node single-thread sería favorable).
- **✅ `time.sleep` preciso** (M119, DESIGN §116; latencia, no throughput). El dogfood de
  raygame midió `sleep(33)` durmiendo ~37 ms en los tres motores (overshoot 4–6 ms → pacing de
  ~25 fps en vez de 30). La causa era `std::thread::sleep`: el `nanosleep` de macOS se pasa por
  *timer coalescing*. `poll(2)` con cero descriptores honra el timeout por la vía de eventos del
  kernel (medido: 33.96 ms vs 37.3 de `nanosleep`) — el mismo camino que ya usaba `read_timeout`.
  Tras el cambio: ~34 ms en VM/intérprete/nativo (~1 ms de overshoot). Sin coste de CPU (no es
  spin-sleep): es la misma syscall bloqueante, solo la precisa.

### Strings compartidos e indexación amortizada (M213, sep 2026)

Origen: `ray-sublime` midió que `for i in 0..s.len() { s[i] }` era cuadrático (40 000 caracteres:
72 ms frente a 2 ms con `chars()`, en release; en debug 362 ms frente a 37). Dos costes O(n) por
acceso: `HeapValue::Str` era un `String` propio que se **copiaba entero** al cargar la variable, y
el fast-path ASCII de `s[i]` recorría la cadena para decidir si era ASCII. Cambios: `Str(Arc<str>)`
(un incremento atómico por carga en vez de un `memcpy`; `Arc` porque el scheduler M:N mueve fibras
entre hilos) y una caché de una entrada por hilo, retenida por el propio `Arc`, con ASCII-ness,
longitud en caracteres y la última pareja (carácter, byte) — el acceso secuencial hacia delante o
hacia atrás en UTF-8 es O(1) amortizado; el aleatorio en no-ASCII, O(distancia). `len()` de string
usa la misma caché.

| Bucle (debug, 40 000 chars ASCII / 20 000 no-ASCII) | antes | después |
|---|---|---|
| `s[i]` ascendente, ASCII | 362 ms | **36 ms** (= `chars()` + índice) |
| `s[i]` ascendente, UTF-8 | — | 26 ms |
| `s[j]` descendente, UTF-8 | 655 ms (tras el Arc, sin retroceso) | **24 ms** |

Sin cambio observable: los tres motores dan lo mismo; el intérprete (oráculo) mantiene `String`.

**Nativo (M223).** El mismo bench en `ray build --native --release` seguía cuadrático (`chars().nth`)
hasta que el runtime generado recibió la misma caché (`__ray_char_at`/`__ray_char_len`, DESIGN §215):

| Bucle (release, nativo) | 1.11.2 | M223 |
|---|---|---|
| `s[i]` ascendente, ASCII 288k | 1,32 s | **0,04 s** |
| `s[j]` descendente, UTF-8 120k | 0,40 s | **0,02 s** |

Ambos casos viven en `benchmarks/str_index.ray` y `str_index_utf8.ray` y en el gate de regresión.

### Lo que costó el `Arc<str>` y cómo se recuperó (M233, sep 2026)

La corrida completa del banco políglota del 10 sep (`results/2026-09-10-v1.14.0.md`) destapó el
precio de M213 en la VM, atribuido por A/B de builds planos: v1.10.0→v1.11.2 = jsonserialize
**+48 %**, logparse **+24 %**, wordcount **+15 %**; aritmética y árboles ±0. Perfilando con
micro-bucles de 2 M iteraciones salieron TRES causas, ninguna era "el Arc" en sí:

1. **`LoadConst` de string** clonaba el `String` de la constante y lo copiaba OTRA vez a `Arc<str>`
   (dos asignaciones por carga). Ahora `CompiledFn::consts` guarda las constantes ya como
   `HeapValue` (un `Arc` por programa) y cargar es un clon del `Arc`: 63→56 ms por 2 M cargas,
   mejor que antes de M213.
2. **Todo string construido** (`ConcatN`, `Add`, `join`, `to_string`, `split`, `trim`, `substring`)
   nacía como `String` y se recopiaba al `Arc`. `build_str` escribe en un buffer por hilo
   reutilizado y copia UNA vez; `split`/`trim`/`substring` ASCII toman el tramo prestado;
   `to_string(int)` formatea en un buffer de pila (`int_to_str`), sin `fmt`.
3. **`MapKey::Str` era `String`**: cada `get`/`insert`/`keys()` copiaba la clave. Ahora es el mismo
   `Arc<str>` que el valor (cero copias; el intérprete-oráculo convierte desde su `String`).

| VM release, banco políglota (mediana de 10) | v1.10.0 | v1.14.0 | M233 |
|---|---|---|---|
| jsonserialize | 78 ms | 116 ms | **100 ms** |
| logparse | 76 ms | 94 ms | **83 ms** |
| wordcount | 188 ms | 214 ms | **207 ms** |
| jsondeserialize | 303 ms | 349 ms | **294 ms** |
| `s[i]` 288k ASCII (gate) | 4,04 s | 0,09 s | **0,08 s** |

Queda un suelo de ~+10–25 % en los bucles que crean muchos strings pequeños: medido en Rust con
mimalloc, `Arc<str>` clone+drop cuesta 3,9 ns (dos operaciones atómicas) frente a 0,1 ns de `Rc`
y 8,3 ns del clon de `String` de antes; en una interpolación de seis piezas son ~10 clones/drops.
Bajarlo exige `Rc<str>` con las invariantes de aislamiento por fibra explícitas (transferencia por
copia entre heaps, constantes sin refcount compartido) — anotado como arco propio en IDEAS §88.

### Bucles sobre `bytes` en la VM: el caso `std/deflate` (M253, sep 2026)

Dato para el arco P3: el LZ77 de `std/deflate` en la VM comprimía 500 KB en **241 s** frente a
**64 ms** del mismo programa transpilado (~4000×), y `crc32` 4 s frente a 1 ms. El perfil señala
`match_len` (un millón de llamadas a 4,4 µs: un `while` de comparación `data[p+l] == data[i+l]`
sobre `bytes`), es decir, el coste por llamada + indexación de `bytes` + aritmética en el bucle
interno. Se resolvió por runtime (`miniz_oxide`, DESIGN §241) porque era el cuello de `ray
release`, pero la medida queda como referencia de lo que cuesta un bucle de octetos en la VM
hoy: es el tipo de micro-bucle que una superinstrucción de indexación/comparación de `bytes` o
el inlining de funciones pequeñas atacarían.

### `bytes` compartido: cargar un búfer ya no lo copia (M261, sep 2026)

Origen: ray-sublime §85 (`zip::le32` a 70 µs por llamada; 4,5 s de 4,6 s de arranque eran copias
del archivo). `HeapValue::Bytes` era un `Vec<u8>` inline que cada carga de variable clonaba —el
defecto que M213 quitó a `Str`—; pasa a `Arc<[u8]>`. De paso `HeapValue` baja de 32 a 24 bytes.

| VM release (M3 Pro), 100 000 iteraciones | antes | M261 |
|---|---|---|
| `data.len()`, búfer 4 KiB / 480 KiB | 8 / 590 ms | 2 / **3 ms** |
| `le32(data, i)` (4 índices), 4 KiB / 480 KiB | 47 / 3 123 ms | 19 / **20 ms** |
| `send` de 1,3 MB por canal (×20 000) | 3 284 ms | **27 ms** |
| `acc = acc + chunk` (×20 000) · `Map<bytes,int>` | 384 · 39 ms | 384 · 38 ms |
| gate (`fib35`, `loop10M`, `arrays`, `gcnested`) | — | **−5 a −8 %** |

Caso en `benchmarks/bytes_index.ray` y en el gate. Nativo e intérprete ya compartían: sin cambio.

### Bucles por píxel en la VM (raystream [10], sep 2026): dato, no arco

raystream midió una miniatura de 480×480 (aritmética entera sobre `bytes`, ~1 µs por
operación-píxel en la VM): **706 ms en la VM, 16 ms en nativo, 0,4 ms cacheada en disco** — 43×.
Es el techo estructural de un intérprete de bytecode, no un bug: sin JIT no se cierra. Regla
práctica documentada: procesamiento de píxeles → binario nativo o caché en disco (raystream cachea:
se paga una vez por archivo). Si un segundo proyecto lo necesita en la VM, la vía son dos o tres
primitivas de bloque para `bytes` en el runtime (mapa de octetos, copia por rango, reducción), no
optimizar el intérprete.

## 4. Más ideas fuera de la caja (backlog abierto)

- **Caché de bytecode `.rayc`**: serializar el chunk compilado → arranque de programas
  grandes aún más imbatible (hoy re-parsea todo).
- **Perfilador integrado** `ray run --profile`: histograma de opcodes/funciones del
  usuario (la instrumentación del histograma A4 ya existió; hacerla producto).
- **Arena por request** (estilo frameworks PHP): un scope/fibra cuya basura se libera de
  golpe al terminar — encaja con heap-por-fibra de M38.
- **Escape analysis en el checker**: structs que no escapan → stack, no heap.
- **`const fn` / eval en compilación**: plegar llamadas puras sobre literales (el
  plegado de constantes Opt.12 ya existe; subirlo a funciones).
- **Backend WASM**: mismo esqueleto que P2.b (transpilar) con target wasm32 — abre
  edge/browser y es otro mercado del nicho servicios.
- **BOLT sobre el binario PGO** (post-link layout): PGO ya dio −5/−9 %; BOLT suele
  añadir otro tanto en intérpretes.

## 5. Gobernanza: cómo se trabaja este objetivo

1. **El banco poliglota es el juez** (`benchmarks/poly/`, `./bench.py`): fibrec ·
   loopsum · jsonserialize · logparse · wordcount + arranque. Tabla completa antes/después
   de cada arco (`--export-md` deja el bloque de entorno —fecha, CPU, versiones— junto a los
   números; sin él un resultado no es comparable con el de la sesión siguiente).
2. **Presupuesto de arranque**: ≤ 5 ms es un activo de marca — gate de regresión.
3. **Oráculo y goldens siempre verdes**; cada optimización = commit propio con su
   medición (formato del ledger §11/§45 de IDEAS.md).
4. **Secuencia propuesta**: P0 (semanas, mata el 68 % del Map) → P1.2+P1.3 (datos) →
   **decisión P2.b** (el salto de liga) → P1.1/P2.a solo si aún hacen falta.

## 6. Metas numéricas (contra el benchmark del usuario)

| Hito | fibrec | loopsum | wordcount | jsonserialize | logparse |
|---|---|---|---|---|---|
| hoy | 12.5× | 8.3× | 9.7× | 2.9× | 4.9× |
| **P0.1+P0.2 (medido 14 jul)** | — | — | **5.4×** | 2.8× | **3.5×** |
| **P0.1+P0.2+P0.3 (medido 14 jul)** | — | — | **3.2×** | 2.7× | **2.7×** |
| **+P0.4 mimalloc (medido 14 jul)** | — | — | **2.7×** | **2.1×** | **2.0×** |
| **+P0.6 guarda + PGO release (medido 14 jul)** | **10.1×** | **8.0×** | **2.5×** | **1.9×** | **2.0×** |

**Arco P0 CERRADO** (release/PGO, cada lenguaje con su acumulador idiomático): en la niche de
servicios ray va **1.9–2.5×** y **bate a Ruby en los tres**, a Python/Lua en dos (puestos 5–6 de 7).
Los micro-CPU (fibrec 10.1×, loopsum 8.0×) mejoraron pero siguen capados: solo los mueve **P2**
(nativo/JIT). Seis pasos, todos medidos, oráculo intacto: aHash · get_or · add_to · mimalloc ·
superinstrucción de guarda (P0.5 no llegó a existir). El método medir-primero redirigió dos de ellos
(aHash no era el cuello; el interning de P0.4 se descartó por `split`=malloc).
| post-P1 | ~6× | ~4× | ~2.5× | ~2× | ~2× |
| post-P2.b (nativo) | **<1× (bate a node)** | **<1×** | **~1×** | **~1×** | **~1×** |

*(post-P2.b se compara el binario `--native`; el modo VM conserva su perfil para dev.)*

## 7. Nota M295 (sep 2026): el contador de profundidad del nativo

El endurecimiento (IDEAS §96 #9) añade al binario nativo un contador de marcos por fibra para
cortar la recursión profunda como la VM. Medido en release, nativo, Apple Silicon: fib35 (30 M
llamadas recursivas) 0,03 → 0,07 s (+1,3 ns/llamada; ~1 ns es el thread-local de macOS), bucle
por recursión en cola de 100 M iteraciones 0,05 → 0,08 s (+0,3 ns), bucles `while` y código no
recursivo: sin cambio (no llevan prólogo). `--fast` lo quita. Si algún día el TLS de macOS
importa en un benchmark de cabecera, la vía es un contador estático por worker con la fibra
guardando el suyo (0,04 s en el experimento), no quitar la cota.

> **Revisado en M430 (§23, oct 2026)**: al medir por piezas, el TLS valía ~1,4 ms de los 27 ms de
> fib(34) (18 M llamadas, <0,1 ns cada una) y el coste real era el `OnceLock` del límite consultado
> en cada llamada (16 ms). Resuelto sin tocar el modelo.


## 8. M319 (sep 2026): despertar fibras entre hilos en el scheduler nativo

`RAYLANG-FINDINGS.md` #75 (raygate): el patrón pedir/responder entre un actor y sus clientes
(fibras en workers distintos) pagaba ~30 µs por ida y vuelta en Docker (1,4 µs con
`RAYLANG_THREADS=1`). El canal es barato; lo caro es dormir un worker en su condvar y despertarlo
por futex. `benchmarks/actor_ask.ray` mide el patrón: un actor que responde `Ask(x, reply)` por
un `Channel.bounded(1)` nuevo por petición; `fibers` peticionarios; y un envío de un solo
sentido (`oneway`). Mac M4 (11 cores), binario `--release`, mediana de 5 rondas intercaladas
(MAD < 4 %):

| carga | antes (`RAYLANG_SPIN_US=0`) | **M319** (spin-then-park cediendo, 10 µs) | `RAYLANG_THREADS=1` |
|---|---|---|---|
| ida y vuelta, 1 peticionario | 158 k/s (6,3 µs) | **824 k/s (1,2 µs), 5,2×** | 3,4 M/s |
| ida y vuelta, 8 peticionarios | 465 k/s | 375 k/s (−19 %) | 4,3 M/s |
| ida y vuelta, 64 peticionarios | 663 k/s | 625 k/s (−6 %, dentro del ruido) | 4,2 M/s |
| un sentido, 1 emisor | 8,3 M/s | 8,1 M/s | 23 M/s |
| un sentido, 8 emisores | 756 k/s | **1,06 M/s (+41 %)** | 21,8 M/s |

Lecciones (crónica en DESIGN §301):

- **Girar en seco no sirve**: 5,7× en el caso de latencia pero −36 % en el envío masivo (el
  girador roba CPU a quien trabaja); un presupuesto adaptativo no lo arregla. **Ceder el hilo
  entre miradas** conserva el 5,2× y convierte el envío masivo en +41 %.
- El caso de 8 peticionarios pierde un 19 %: con despertares rápidos los ocho compiten a la vez
  por el mutex del ÚNICO canal caliente (el buzón del actor) — propiedad de la carga (un canal
  compartido por muchos emisores), no del planificador; con 64 peticionarios la diferencia
  entra en el ruido.
- La columna `RAYLANG_THREADS=1` es el techo del modelo: en un solo hilo no hay despertares
  entre hilos y el mismo actor sirve 3–5 M idas y vueltas/s. Un programa dominado por actores
  (poco cómputo por mensaje) rinde más con menos workers; el número de hilos sigue siendo un
  mando del usuario, no una heurística del runtime.
- La cancelación dejó de costar un op del reactor por park (el pulso de 10 ms): no mueve estas
  cifras en macOS (la tubería es barata), pero es un syscall menos por espera y la cancelación
  pasa de ≤10 ms a inmediata.

**Linux** (28 sep 2026; Ubuntu 24.04 aarch64 en VM de 4 cores, `ray` 1.27.16 de la release,
mismo protocolo). Es donde corre raygate y donde el despertar por futex era caro de verdad: la
cifra sin M319 reproduce la del hallazgo (~30–40 µs en Docker).

| carga | sin M319 (`RAYLANG_SPIN_US=0`) | **M319** | `RAYLANG_THREADS=1` |
|---|---|---|---|
| ida y vuelta, 1 peticionario | 42,7 µs | **3,5 µs (12×)** | 1,0 µs |
| ida y vuelta, 8 peticionarios | 11,4 µs | **1,04 µs (11×)** | 0,84 µs |
| ida y vuelta, 64 peticionarios | 1,43 µs | 1,30 µs | 0,84 µs |
| un sentido, 8 emisores | 0,64 µs | 0,63 µs | 0,32 µs |

**IDEAS 75c, medido y decidido.** Las dos alternativas a preguntar al actor por petición, en el
mismo benchmark (modos `ttl` y `peek`): una caché local con TTL de 20 ms cuesta ~0,01 µs por
decisión; una celda compartida (proxy: `try_recv` + `try_send` sobre un canal de capacidad 1,
cota superior de un `peek`) 0,16 µs en Linux y 0,04–0,12 µs en macOS con 64 fibras. Frente a
los 1–3,5 µs que cuesta preguntar tras M319, una celda ahorraría un 3–10 % del trabajo por
petición de raygate (~29 µs) — lo mismo que da la caché TTL sin superficie nueva. No se
implementa; la fila de IDEAS conserva el criterio para reabrirla.

## 9. M329 (sep 2026): `main` como fibra en el binario nativo (findings #107)

Origen: `RAYLANG-FINDINGS.md` #107 (reabre #75): una ida y vuelta a un actor costaba ~3,3 µs
en macOS y ~16 µs en Linux/Docker con 1.27.20, `RAYLANG_THREADS=1` no cambiaba nada, y la VM
hacía lo mismo en 1,8 µs. El microbenchmark preguntaba **desde `main`**.

**Diagnóstico.** Dos sondas (100 000 idas y vueltas, macOS, M4) separan el caso:

| par | nativo (N workers) | nativo `RAYLANG_THREADS=1` | VM |
|---|---|---|---|
| `main` ↔ actor (1.27.23) | 3,2 µs | 3,2 µs | 1,7 µs |
| fibra ↔ fibra (1.27.23) | 0,9–1,2 µs | **0,21 µs** | 1,07 µs |

El scheduler no era el problema: entre fibras el nativo ya iguala o bate a la VM. `main` era el
único HILO del SO del modelo (el runtime emitido lo decía: «el hilo main sigue en la condvar»):
cada `recv` lo dormía en `Condvar::wait_timeout` y cada `send` del actor hacía
`pthread_cond_broadcast` → `__psynch_cvbroad`, una syscall por respuesta. El perfil con `sample`
lo muestra tal cual: 86 % de las muestras de `main` en `__psynch_cvwait` y el worker del actor
en `__psynch_cvbroad`; en la sonda fibra↔fibra no aparece ninguna syscall y el tiempo se va al
worker que espera cediendo con `sched_yield` (spin-then-park de M319).

**Cambio.** El transpilador emite el programa como una fibra del scheduler
(`fibers::spawn_with_stack(8 MiB, …)`, reserva virtual: solo cuestan las páginas tocadas) y el
hilo 1 solo espera su fin. Los modos `--lib` (el shell posee el hilo) y con `std/ui` (AppKit
exige el hilo 1 y el programa corre en un hilo con pila explícita) no cambian.

| par | antes | **M329** | `RAYLANG_THREADS=1` |
|---|---|---|---|
| `main` ↔ actor, dev | 3,2 µs | **1,1–1,4 µs** | **0,34 µs** |
| `main` ↔ actor, release | 3,1 µs | **1,1–1,4 µs** | **0,27 µs** |
| `benchmarks/actor_ask.ray rt 1` | 824 k/s (M319) | 844 k/s | 3,5 M/s |

**Lo que se probó y se descartó.** Un spin PURO (`spin_loop`, ~200 iteraciones) antes del bucle
de `sched_yield` del worker: +11 % en ida y vuelta con 1 peticionario, +16 % con 8, −2 % con 64
(ruido), +9 % en envío de un sentido con 1 emisor… y **−28 % con 8 emisores** (963 k/s →
690 k/s): con los cores saturados el girador roba CPU a quien trabaja, la misma lección de M319.
No entra. El tramo entre workers se queda en ~1 µs; el suelo real es el del mismo worker (0,2 µs).

**Linux** (VM UTM, 4 cores, mismo binario `ray` de la rama; línea base = misma build con la
emisión y `fibers.rs` de 1.27.23):

| par | antes (1.27.23) | **M329** | `RAYLANG_THREADS=1` |
|---|---|---|---|
| `main` ↔ actor, release | **38,5–40 µs** | **3,1–3,5 µs (12×)** | 1,0 µs (39×) |
| fibra ↔ fibra, release | — | 2,1–2,5 µs | 0,9 µs |
| `actor_ask rt 1` / `rt 8` / `oneway 8` | — | 295 k/s / 946 k/s / 1,6 M/s | — |

En Linux la condvar del hilo `main` costaba aún más que en macOS (futex + planificador de la
VM: 39 µs, peor que los 16 de ray-apps en Docker); como fibra, `main` paga lo que cualquier
fibra. El tramo entre workers en esa VM (2,1–2,5 µs) dobla el de macOS: es el `sched_yield` del
spin-then-park bajo un hipervisor, no algo de M329.

## 10. M358 (oct 2026): reactor por worker — prototipo medido (raylb, IDEAS §103)

Origen: raylb (un balanceador L7 en raylang) daba 40,7k req/s frente a nginx 132k y HAProxy 138k
en Docker con 2 núcleos; su proxy nulo —servidor → pool keep-alive → respuesta— 72,7k. La
hipótesis del análisis (IDEAS §103, capa 1): el hilo reactor ÚNICO del scheduler nativo. Cada
aparcado de E/S pasaba por un buzón con mutex, un byte por la tubería de despertar, el registro en
el poller y una condvar para devolver la fibra a su worker: ~4 syscalls y 2 cambios de hilo por
E/S que un bucle de eventos por hilo no paga.

**El prototipo** (`RAYLANG_REACTOR=local`, en `crates/ray-runtime/src/fibers.rs`): cada worker
tiene su propio kqueue/epoll y sus temporizadores (`ReactorState`, compartido con el hilo reactor
del modo `shared`); como la fibra está fijada a su worker, el aparcado es un `kevent` local y el
despertar llega al hilo que la reanuda. Lo que cruza hilos (`spawn` a otro worker, el despertar
de un canal, el pool bloqueante) entra por la cola del worker y, si el dueño duerme en su poller,
le toca su tubería (Dekker sobre `pending`/`polling`). Equidad: sondeo con timeout 0 cada ~1 ms
entre tareas, para que los plazos no esperen a que la cola se vacíe.

**Medición** (macOS, M4 11 núcleos, 5 oct 2026; `oha -c 64`, 6 s, generador en la misma máquina;
servidor = `benchmarks/web/plaintext` sobre `net/webserver`; proxy nulo = `serve_with` → `http.pool`
→ ese servidor; binarios `--release`, mismo binario para ambos modos):

| workers | modo | servidor | proxy nulo |
|---|---|---|---|
| 2 | shared | 142,2k (p99 0,70 ms) | 71,9k (p99 1,39 ms) |
| 2 | **local** | **152,5k** (p99 0,59 ms) · **+7 %** | **77,6k** (p99 1,12 ms) · **+8 %** |
| 4 | shared | 148,8k | 77,1k |
| 4 | **local** | **156,0k** · +5 % | **79,5k** · +3 % |
| 11 | shared | 155,5k (p99 1,30 ms) | 82,0k (p99 2,87 ms) |
| 11 | local | 155,1k (p99 0,78 ms) · ±0 | 78,7k (p99 1,19 ms) · −4 % |
| techo | hyper (tokio, todos los núcleos) | 181,4k (p99 0,52 ms) | — |

Lectura: el reactor local ayuda donde los núcleos escasean (el caso de raylb en Docker) y
recorta la cola de latencia (p99 −15 a −60 %), pero **no es la mitad que faltaba**: con 11
núcleos no mueve el throughput y el generador local ya satura hacia los 180k de hyper. La
hipótesis de los «4 syscalls por E/S» era cierta y su peso no.

**Dónde se va el tiempo de un worker** (`sample` de 3 s sobre el servidor en modo local con 2
workers; porcentaje del tiempo del worker):

| qué | % | nota |
|---|---|---|
| `recvfrom` + `sendto` | 45 % | las syscalls de verdad; hyper las paga igual |
| `kevent` | 10,5 % | inherente a un bucle de eventos |
| **`peer_addr` por PETICIÓN** | **7,3 %** | `read_request_carry` lo pide en cada petición keep-alive: 2,9 % de `getpeername` + 4,4 % esperando el mutex del registro de handles |
| mutex del registro en `__ray_handle_open` | 2,9 % | la comprobación «¿sigue abierto?» por lectura toma el mutex global |
| `to_rfc1123` (cabecera `Date`) | 3,9 % | se formatea por respuesta; cambia una vez por segundo |
| `yield_now` del spin ocioso | 5,3 % | CPU que no es throughput (el worker ocioso cede) |
| `getenv` en `send_response_keep` | 0,7 % | una variable de entorno leída por respuesta |
| asignación y copias (`mi_malloc`/`mi_free`/`memmove`/`Rc`) | ~7 % | |

Lo que sí separa a raylang de hyper está ahí: unos **15 % de CPU por petición** en cosas que no
necesitan hacerse por petición (`peer_addr` y `Date` por conexión o por segundo, la comprobación
de handle sin mutex global) — más que lo que da el reactor local — y son cambios de paquete y de
runtime sin riesgo de diseño. Propuesta (a decidir): (1) esos tres cambios ahora; (2) el reactor
local como DEFAULT en unix una vez pase el CI completo en Linux, con `RAYLANG_REACTOR=shared` como
retirada; (3) re-medir con el generador en otra máquina (Mac mini por Thunderbolt, como los 188k
de `benchmarks/web`), que es la única medida que vale para el techo.

## 11. M361 (oct 2026): lo que un servidor keep-alive hacía por petición sin necesidad

Los tres costes que el muestreo de §10 atribuyó al worker: `peer_addr` en cada petición (7,3 %),
la cabecera `Date` formateada por respuesta (3,9 %), la comprobación de handle con mutex global
antes de cada aparcado de lectura (2,9 %) y un `getenv` por respuesta (0,7 %). Arreglo: un
`ConnCtx` por conexión en `net/webserver` (dirección remota una vez; `Date` a lo sumo una vez por
segundo; la variable del live-reload leída al abrir) y, en el runtime nativo, la comprobación
«¿sigue abierto?» solo al EOF (`__ray_close` hace `shutdown(Both)`, así que un handle cerrado
mientras la fibra aparca despierta con EOF y da el mismo «invalid handle»).

Misma medición que §10 (mismo día, mismo banco local):

| workers | modo | servidor §10 → M361 | proxy nulo §10 → M361 |
|---|---|---|---|
| 2 | shared | 142,2k → **164,1k** (+15 %) | 71,9k → **77,4k** (+8 %) |
| 2 | local | 152,5k → **170,5k** (+12 %; +20 % sobre el punto de partida) | 77,6k → **83,5k** (+8 %; +16 %) |
| 11 | shared | 155,5k → **168,8k** (+9 %) | 82,0k → **83,8k** (+2 %) |
| 11 | local | 155,1k → 163,0k (+5 %) | 78,7k → 79,0k |
| techo | hyper | 181,4k | — |

Con dos workers y reactor local el servidor pelado queda al **94 % de hyper** en el banco local
(partía del 78 %). El proxy nulo sigue limitado por su propio modelo: dos conexiones y dos parseos
por petición y el `http.pool` compartido entre fibras (un canal). Lo que queda de la lista de §10:
las asignaciones por petición (~7 %) y, para el proxy, el camino del cliente HTTP.


## 12. M363 (oct 2026): el camino de despertar entre workers, medido con `strace`

Pregunta (tras #75/#107 y M319/M329): cuánto queda por ganar en el despertar de una fibra en otro
hilo y dónde se va. Herramientas: `benchmarks/actor_ask.ray` (mediana de 5), `strace -c` en una
VM Linux de 4 vCPU (Ubuntu 24.04, `aarch64`), el micro y el A/B de raylb (`bench/micro.ray`,
`bench/ab.ray`). Lo que aquí se describe es lo que entró en main; el resto del experimento
(spin híbrido, `pick_home` con preferencia por workers despiertos, `spawn_local`) vive en las
ramas `exp/wake-path` y `exp/spawn-local` con sus propias cifras.

**Diagnóstico.** Base 1.27.39 en Linux, `rt 1`: **10,7 `futex` y 2 `sched_yield` por ida y
vuelta**, con tres fuentes: (a) `Scheduler::enqueue` notificaba la condvar del worker siempre, y
`Condvar::notify_one` de std es un `futex_wake` incondicional en Linux; (b) `__ray_notify` del canal
emitido hacía `notify_all` incondicional (otro `futex_wake` por `send`/`close`), para hilos que
desde M329 casi nunca esperan; (c) los dos workers se dormían en cada vuelta (ver abajo).

**Bug que explica una medida vieja.** `flush_batches` —los despertares de E/S que entrega el
reactor— encolaba SIN sumar a `pending`, y el pop del worker lo restaba: `pending` desbordaba en
el primer despertar de E/S y el spin-then-park de M319 (que mira `pending == 0`) quedaba apagado
para siempre en ese worker; además un spinner no veía llegar la E/S. En un servidor, el spin
estaba muerto desde la primera conexión: es lo que raylb midió como «`RAYLANG_SPIN_US=0` sin
efecto» (su PERFORMANCE §1). Test: `reactor_wakeups_keep_pending_balanced`.

**Arreglos (M363)**: flag `sleeping` por worker puesto bajo el lock de su cola justo antes de
`wait` (quien encola solo notifica si está a `true`; el push va bajo el mismo lock, así que no hay
despertar perdido); contador de hilos esperando por canal y `notify_all` solo con alguno;
`pending` cuenta también la E/S; y una **caché global de pilas de fibra** (`RAYLANG_STACK_CACHE`,
256 por defecto; solo el tamaño por defecto se recicla): cada `spawn` hacía `mmap` + `mprotect` y
cada fin `munmap`, y la pila nueva pagaba sus fallos de página; una reciclada llega mapeada y
caliente (Go y BEAM reciclan pilas igual). Residencia acotada: tope × páginas tocadas (4–12 KiB
medidos en `net/webserver`). Test: `finished_fibers_recycle_their_stacks`.

| `actor_ask`, ops/s | Linux VM base | **Linux VM M363** | macOS M3 base | macOS M3 M363 |
|---|---:|---:|---:|---:|
| ida y vuelta, 1 peticionario | 299 k (3,4 µs) | **506 k (2,0 µs), 1,7×** | 873 k | 948 k (+9 %) |
| 8 peticionarios | 995 k | **2,11 M, 2,1×** | 362 k | 362 k |
| 64 peticionarios | 790 k | **2,15 M, 2,7×** | 631 k | 632 k |
| un sentido, 8 emisores | 1,62 M | **5,67 M, 3,5×** | 932 k | 995 k (+7 %) |
| `RAYLANG_THREADS=1` | 1,03 M | **3,45 M, 3,4×** | 3,45 M | 3,51 M |

`futex` por 100 k vueltas en Linux: 1,07 M → 45 k. macOS apenas se mueve porque
`pthread_cond_signal` ya era barato sin esperadores; la ganancia es de Linux, donde corren raygate
y raylb en producción.

**`spawn`** (micro de raylb «spawn + canal»): macOS 10,5 → 5,6 µs; Linux con 2 workers 1,3 µs.
Con 4 workers en la VM de 4 vCPU sigue en ~40 µs: ahí el coste es que la fibra nueva cae en un
worker distinto y DORMIDO (desempate round-robin de `pick_home`), que es lo que resuelve el
`pick_home` de la rama experimental (44–58 → 1,8 µs) y queda pendiente de decisión.

**Lo que NO entró y por qué** (medido en las ramas `exp/`): el spin híbrido (ráfagas de
`spin_loop` antes de ceder) sube `rt1` en Linux a 641 k pero cuesta ~5 % de CPU con los núcleos
llenos y −11 % en envío masivo de un sentido en macOS; el reactor por worker (M358) como default
hunde la ida y vuelta en macOS a 16 µs (despertar por tubería + `kevent`); las colas sin lock no
hacen falta: el residuo son sueños de condvar, no contención de mutex. En raylb (A/B 64
conexiones, 3 réplicas) la versión completa de la rama dio p99 −33 % en el Mac mini y +4–8 % de
req/s por núcleo en Linux con throughput plano: para un proxy HTTP el techo es el kernel.

### raygate A/B, 1.27.39 → 1.27.40 (9 oct 2026)

raygate es la app donde el patrón pedir/responder pesa (un `admit` de ida y vuelta al actor de
control por petición, más un `report` de un sentido). Arnés propio: upstream = `backend` del
bench de raylb (0 ms, 128 B), `oha` con 64 conexiones, 5 s por corrida, orden A B B A, una ruta
sin rate limit (el `admit` se consulta igual). Mediana de 3–4 corridas por lado.

| máquina | req/s | p99 | CPU de raygate |
|---|---:|---:|---:|
| Linux VM 4 vCPU, `RAYLANG_THREADS=2` (saturado: 2,1 núcleos) | 46,6 k → 49,3 k (**+6 %**) | 2,63 → 2,49 ms (−5 %) | igual (10,6 s) |
| Linux VM, 4 workers | 44,2 k → 45,5 k (+3 %) | 4,4 → 3,95 ms (**−11 %**) | igual |
| macOS M3 Pro (11 núcleos, no saturado) | 52,3 k → 53,5 k (+2 %) | 2,0 → 1,78 ms (**−11 %**) | 24,5 → 27,6 s (**+13 %**) |

El +13 % de CPU en macOS es el spin de M319 **revivido** por el fix de `pending`: en todo
servidor estaba apagado desde la primera conexión, y el bug ahorraba CPU sin que nadie lo
supiera. Comprobado con `RAYLANG_SPIN_US=0` sobre 1.27.40 en la misma máquina: la CPU vuelve a
23,9 s y la p99 sube a 2,0 ms (+12 %), con −3 % de req/s. En Linux saturado el spin no cambia
nada (no hay ciclos ociosos que quemar) y la ganancia de las guardas se queda: +6 % req/s con la
misma CPU. Decisión pendiente, para la rama experimental: un spin ADAPTATIVO (girar solo cuando
el worker acaba de ser despertado dentro de la ventana, el patrón ping-pong; dormir directo si
lleva tiempo ocioso), que debería conservar la p99 sin pagar la CPU en servidores con holgura.
Arnés: `$CLAUDE_JOB_DIR/tmp/ab_raygate.sh` (pendiente de convertirlo en `bench/` de raygate).

### Spin adaptativo: probado y descartado (9 oct 2026, rama `exp/adaptive-spin`)

Hipótesis: armar el spin solo cuando el último ocio del worker fue corto (ping-pong) y dormir
directo tras un ocio largo, para recuperar la CPU del spin en servidores con holgura sin perder
la p99. Mac mini M4 (limpio), raygate con `oha` a 64 conexiones, 3–4 rondas A B B A, contra
1.27.39 (spin apagado por el bug de `pending`):

| raygate | req/s | p99 | CPU por petición |
|---|---:|---:|---:|
| 1.27.40 (spin 10 µs cediendo, siempre) | **+5 %** | **−9 %** | +13 % |
| adaptativo, umbral 4 ventanas | +1 % | −5 % | +9 % |
| adaptativo, umbral 1 ventana | +0,5 % | −5 % | +10 % |
| 1.27.40 con `RAYLANG_SPIN_US=5` / `=2` | +3 % / +1 % | −8 % / −6 % | +12 % / +10 % |
| solo pausas de CPU (sin ceder), 2 µs / 5 µs | −9 % / −11 % | +15 % / +27 % | +12 % / +30 % |

Lecturas: (1) la duración del ocio anterior NO predice la del siguiente en un proxy (huecos de
10–200 µs sin patrón), así que el adaptativo solo recorta la mitad del coste y pierde casi toda
la ganancia; (2) el coste del spin no es proporcional a la ventana: con 2 µs sigue costando
+10 % por petición, porque lo caro es el `sched_yield` de cada evento de ocio y una petición
pasa por varios traspasos; (3) girar sin ceder es peor en todo: roba núcleos a quien trabaja y no
engancha nada que el kernel no tuviera que hacer igual. Y (4) en Linux saturado (donde corre
raygate) el spin cediendo es gratis: el hilo que cede entrega el núcleo y la ganancia de las
guardas se queda (+6 % req/s con la misma CPU, tabla anterior).

Decisión: el default de M319/1.27.40 se queda (10 µs cediendo). El mando ya existe:
`RAYLANG_SPIN_US=0` cambia −9 % de p99 por −13 % de CPU en máquinas con holgura, y conviene
decirlo en la doc de despliegue de raygate/raylb. La rama queda sin fusionar, con las dos
palancas (`RAYLANG_SPIN_ARM`, `RAYLANG_SPIN_PAUSES`) por si un caso futuro las reabre.

### `pick_home` prefiere un worker despierto (9 oct 2026, rama `exp/pick-home-awake`)

Cambio de una función: entre los workers de carga MÍNIMA (fibras vivas, M254), `pick_home`
elige uno que esté despierto (corriendo o en su spin) antes que el siguiente del round-robin,
que con cargas iguales caía casi siempre en un worker dormido. El reparto por fibras vivas
sigue mandando: la preferencia solo rompe empates, así que el desequilibrio máximo es el mismo
que antes (±1 fibra).

| medida | 1.27.40 | `pick_home` despierto |
|---|---:|---:|
| `spawn` + respuesta, Linux VM 4 vCPU con 4 workers (micro de raylb) | 42 µs | **1,8 µs (23×)** |
| ídem, macOS M3 Pro | 5,6 µs | **1,0 µs** |
| `deadline.within` (spawn + timer), macOS | 6,7 µs | 1,45 µs |
| raygate, Mac mini, 64 conexiones | 57,4 k req/s, p99 1,48 ms | igual (ruido) |
| raygate, Linux VM, 4 workers | 45,4 k, p99 4,0 ms | 44,5 k (−2 %, ruido), p99 4,3 |
| raylb, Linux VM, lazo cerrado (4 y 2 workers) | — | 0 % / +0,7 % |
| raylb, Linux VM, lazo abierto a 2 000 req/s | p99 3,82 ms | **3,63 ms (−5 %)** |
| raylb, lazo abierto a 10 000 req/s | p99 3,31 ms | 3,21 ms (−3 %) |
| `actor_ask` (sin spawn en el camino) | — | igual |

Lectura: bajo carga todos los workers están despiertos y el desempate no decide nada; el efecto
está en la cola de latencia con poca carga (una petición aislada ya no paga el despertar por
futex de un worker dormido al lanzar su ayudante) y en cualquier programa que lance fibras de
vida corta desde una sola (pipelines, `deadline.within`, `scope`). Sin coste de CPU ni cambio
de semántica. Candidato a main como mejora de bajo riesgo; queda a decisión.
- **Sin compromiso, por PR propio**: el arreglo de `pending` en `flush_batches` (bug), las dos
  guardas de notificación (`sleeping`, hilos esperando por canal) y la caché de pilas.
- **Con decisión**: el spin híbrido (ganancia grande en Linux, −11 % en `oneway8` macOS con
  núcleos llenos; alternativa: ráfaga más corta o adaptativa) y el desempate de `pick_home`
  (ganancia enorme en spawn corto; vigilar el reparto en servidores con fibras largas).
- **Fuera de la caja, pendiente**: `spawn_local`/actor por worker (Seastar) para quitar el techo
  del buzón de un actor central; desfijar fibras (robo + runnext de Go) exige la auditoría del TLS.

## 13. M365 (oct 2026): `spawn_local`, actor por worker al estilo Seastar

Nació en la rama `exp/spawn-local` (derivada de `exp/wake-path`) y entró en main como M365. Tres builtins: `spawn_local(f)`
(la fibra queda fijada al worker que la lanza: sin despertar entre hilos, corre cuando la madre
cede), `worker_id()` y `worker_count()`. En la VM `spawn_local` es un `spawn` (cola `ready`
compartida, sin fijación) y `worker_id` es el índice del hilo worker; en el oráculo, 0 y 1.
`benchmarks/actor_shard.ray` compara un actor CENTRAL consultado desde todos los workers con un
actor POR WORKER: modo `local` (cada peticionario con su actor) y modo `mixed` (el patrón de un
servidor: peticionarios repartidos por `spawn` normal que consultan al actor de su `worker_id()`;
la colocación de un actor por worker usa un token por worker y `spawn_local`).

| máquina | peticionarios | central (ops/s) | por worker, `mixed` | `local` | ganancia |
|---|---:|---:|---:|---:|---:|
| Linux VM 4 vCPU (4 workers) | 1 | 579 k | 2,70 M | 2,78 M | 4,7× |
| | 8 | 1,72 M | 4,26 M | 3,74 M | 2,5× |
| | 64 | 1,78 M | 4,94 M | 3,60 M | 2,8× |
| Linux VM, `RAYLANG_THREADS=2` | 64 | 2,22 M | 3,70 M | 2,82 M | 1,7× |
| macOS M3 Pro (11 workers) | 1 | 1,01 M | 3,17 M | 3,20 M | 3,1× |
| | 8 | 387 k | 4,88 M | 5,41 M | 12,6× |
| | 64 | 593 k | 6,25 M | 5,41 M | 10,5× |

Lecturas:
- El actor central tiene TECHO: su buzón serializa y cada consulta cruza hilos (387–593 k/s en
  macOS con 8–64 peticionarios, 1,7–1,8 M/s en Linux tras la palanca 1). El actor por worker
  escala con los workers (6 M/s en macOS) porque ninguna consulta cruza hilos ni comparte buzón.
- Una consulta local cuesta ~0,16–0,3 µs: dos cambios de contexto en el mismo worker. Es la cifra
  de `RAYLANG_THREADS=1` de §8, ahora disponible en un programa multicore.
- El precio es del programa: el estado queda PARTIDO por worker (rate limit, breaker, métricas
  aproximados por shard, o con agregación periódica). Para raygate es natural (las decisiones por
  petición son locales); para un contador global exacto no sirve.
- Semántica preservada: cada actor sigue con su heap; `spawn_local` solo elige DÓNDE vive. En la VM
  el patrón funciona (sin garantía de localidad), así que un programa corre igual en ambos motores.

Bug cazado por el camino (del benchmark, no del runtime): la primera versión de `mixed` marcaba
el worker con una fibra y fijaba el actor con OTRA, que con el `pick_home` de §12 podía caer en un
worker distinto → un worker sin actor y sus peticionarios colgados para siempre (deadlock en la VM
Linux). La colocación por token lo hace imposible.

**Re-medido sobre 1.27.41** (9 oct 2026, rama reconstruida sobre main con M363 y M364 dentro): las
cifras se mantienen — Linux VM 4 workers: central 549 k / 1,78 M / 1,73 M frente a por worker
2,72 M / 4,26 M / 4,88 M (1, 8 y 64 peticionarios: 5,0× / 2,4× / 2,8×); macOS: 883 k / 360 k /
607 k frente a 3,17 M / 4,82 M / 6,15 M (3,6× / 13,4× / 10,1×). El actor central ya tiene en main
las guardas de M363 y aun así su techo es el mismo: lo que lo limita es el buzón único y cruzar
hilos, no las syscalls.

Pendiente si se decide llevar a main: SPEC (semántica de `spawn_local` en VM/nativo), REFERENCE y
llms.txt, selfhost, `raydoc`; y probar el patrón en raygate/raylb (su actor Pick+Done) con el A/B.

## 14. M372 (oct 2026): equidad cooperativa en los canales — la regresión de raykv

**Síntoma (raykv #144)**: `redis-benchmark -t set -c 50` con AOF (`fs.sync_data` por `SET`): peor
latencia 7–9 ms en 1.27.21 → ~1,1 s en 1.27.44; p99 1,3 ms. Siempre la primera petición de las
conexiones nacidas en el worker del actor del AOF.

**Bisección** (repro del hallazgo: actor con `write_bytes`+`sync_data` por petición, 50 conexiones
× 1000 líneas, binarios de las releases, Apple M3 Pro):

| release | peor latencia | conexiones > 100 ms |
|---|---|---|
| 1.27.21 / .24 / .28 / .31 / .34 / .35 / .36 | 7–15 ms | 0 |
| 1.27.37 / .38 / .39 / .40 / .41 / .42 / .44 | 1,0–1,15 s | 3–4 |

El salto es 1.27.37 (arco raylb, M355–M361): el reactor más rápido hace que el buzón del actor no
se vacíe nunca y el actor no aparca; sin preempción ni migración, las fibras nuevas de su worker
esperan al final de la carga. No es el arco del despertar (1.27.40–42).

**Arreglo**: cada 32 operaciones listas de un canal, si hay fibras listas en el worker, la fibra
cede (`fibers::coop`, DESIGN §356). Coste medido (mediana de 5, `benchmarks/actor_ask.ray` y
`actor_shard.ray`, main vs arreglo, binarios `--release`):

| | main | arreglo |
|---|---|---|
| actor_ask rt1 | 926–961k | 885–889k (−5 %) |
| actor_ask rt8 / rt64 / oneway8 | 371k / 638k / 1,01M | 367k / 616k / 0,99M (−1 / −3 / −2 %) |
| actor_shard 64 fibras: central / mixed / local | 614–619k / 6,06–6,15M / 5,33–5,41M | 594k / 6,35–6,56M / 5,71–6,15M |
| repro raykv (sync) peor latencia | 1,1 s | 10–17 ms |
| repro raykv (sin sync) | 1,2 ms, 120k req/s | 2,3 ms, 120k req/s |

Lo que costó llegar: la comprobación por operación con thread-locals costaba −20 % en
`actor_shard` aunque se ejecutara 1 de cada 64 veces si el thread-local era nuevo; reutilizando
`WORKER`/`CURRENT` y amortizando el contador en el estado del canal, paridad. `RAYLANG_COOP=0` lo
apaga.

## 15. M391 (oct 2026): `const` arreglos leídos sin reconstruir — rayplay #157

**Síntoma.** `const BIG: [int]` de 2000 elementos; `BIG[i % 2000]` 10 M veces: 2184 ms en nativo y
134 s en la VM, frente a 5 ms y 0,46 s con `let tab = BIG;`. Cada acceso construía el literal entero
(M274: semántica de literal inyectado).

**Cambio.** Las lecturas `C[i]`/`C.len()`/`C.contains(x)` sobre un `const` de arreglo de escalares
leen un arreglo compartido (VM: `SharedConst(k)` + caché por fibra, plegado en compilación; nativo:
`NAME__shared()` sobre un `thread_local`). El resto de usos no cambia (DESIGN §364).

| medición (Apple M3 Pro) | antes | después | copia local (`let tab = C`) |
|---|---:|---:|---:|
| nativo `--release`, 10 M lecturas | 2234 ms | 31 ms | 10 ms |
| VM, 1 M lecturas | 12 958 ms | 60 ms | 39 ms |
| VM, 10 M lecturas | — | 408 ms | 399 ms |

Los ~2 ns por lectura del nativo son el acceso al `thread_local` (la copia local evita hasta eso);
en la VM el coste restante es el propio `Index`. El intérprete no cambia (oráculo).

## 16. M392 (oct 2026): `fs.sync` fuera del worker — raykv #155

**Síntoma.** Actor con `write_bytes` + `fs.sync` (F_FULLFSYNC, ~4,5 ms) por petición; 50 conexiones ×
60 líneas. La cesión cada 32 operaciones (M372) no cubre una syscall de 5 ms: en 1 de cada 4 corridas
las conexiones del worker del actor quedaban paradas 0,5–10,7 s.

**Cambio.** Con fibras, `fs.sync` corre en el pool bloqueante (`run_blocking`) sobre un `try_clone`
del descriptor; la fibra aparca. `sync_data` sigue inline (DESIGN §365).

| 50 × 60 `fs.sync`, nativo `--release` (M3 Pro) | antes (5 corridas) | después (5 corridas) |
|---|---:|---:|
| peor latencia, worker del actor | 1,4 / 1,6 / 1,9 / 2,3 / **7,9** s | 242–263 ms |
| peor latencia, resto de workers | 1,1–3,4 s | 247–265 ms |
| total | 12,4–15,0 s | 12,6–13,0 s |

Después, la peor latencia es la cola (50 clientes × 4,5 ms ≈ 225 ms) y es igual en todos los
workers: el worker del actor ya no es especial.

## 17. M395 (oct 2026): unir `bytes` en tiempo lineal — raykv #162, rayplay #161

**Síntoma.** `acc = acc + chunk` copia todo lo acumulado en cada `+` (el valor es `Arc<[u8]>` sin
capacidad): 8 MB en 65 536 trozos, 8,2 s en ambos motores. REFERENCE decía «lineal amortizado».

**Cambio.** `bytes_concat([bytes])` (una reserva del total) y `std/collections/bytesbuilder`;
`base64_decode_bytes(b, from, to)` decodifica un tramo sin copiarlo (DESIGN §367).

| 8 MB en 65 536 trozos de 128 B (M3 Pro, `--release`) | VM | nativo |
|---|---:|---:|
| `acc = acc + chunk` | 8239 ms | 8242 ms |
| `bytes_concat(parts)` | 3 ms | 1 ms |
| `BytesBuilder` (`push` × 65 536 + `build`) | 13 ms | 1 ms |
| `[int]` + `bytes_of` (octeto a octeto) | 252 ms | 20 ms |

| cuerpo base64 de 78 MB tras `add:ñame\n` | VM | nativo |
|---|---:|---:|
| `sub_bytes` + `from_utf8` + `base64_decode` | 149 ms | 142 ms |
| `base64_decode_bytes(req, cut, req.len())` | 143 ms | 130 ms |

El decode domina el segundo caso; el ahorro es la copia del tramo (78 MB) y su validación UTF-8. El
`sub_bytes` O(1) con búfer compartido (IDEAS §109 parte 3) queda para un arco propio.

## 18. M396 (oct 2026): el `const` arreglo como argumento — rayplay #168

**Síntoma.** `first(TAB, i)` con `const TAB: [int]` de 180 enteros reconstruía la tabla en cada
llamada (M391 solo compartía las lecturas directas). 100 000 llamadas: 127 ms en la VM frente a 6 con
una copia local.

**Cambio.** Análisis de solo lectura por parámetro (`src/readonly.rs`, DESIGN §368): si la callee no
puede mutar ni retener su `[T]`, la llamada pasa la copia compartida (`SharedConst`).

| 100 000 × `first(t, i)`, tabla de 180 (M3 Pro) | antes | después |
|---|---:|---:|
| VM, `first(TAB, …)` | 127 ms | 6 ms |
| VM, `first(local, …)` | 7 ms | 7 ms |
| nativo `--release`, `first(TAB, …)` | 3–4 ms | 3–4 ms (sin cambio en 1.27.51; ver abajo) |

El intérprete no cambia (sigue copiando: es el oráculo que comprueba que el const no se corrompe).

**M397 (1.27.52): también en nativo.** rayplay re-midió 1.27.51 con 1 M llamadas: el coste nativo
era lineal en el tamaño de la tabla (una copia entera por llamada), no «3–4 ms» fijos. Compartir allí
es seguro porque una fibra ejecuta SIEMPRE en su worker de origen (DESIGN §369), así que el
`thread_local` no cruza hilos; la llamada pasa `NAME__shared()` al parámetro de solo lectura.

| 1 M × `first(t, i)`, nativo `--release` (M3 Pro) | `const` antes (rayplay) | `const` después | copia local |
|---|---:|---:|---:|
| tabla de 180 | 35 ms | 4 ms | 5 ms |
| tabla de 1800 | 157 ms | 4 ms | 5 ms |

## 19. M399 (oct 2026): el reactor por worker como default — raykv #163, el «techo» de 265k

**Síntoma (raykv #163).** Un servidor TCP mínimo en nativo (una fibra por conexión, `+PONG` por
línea) se quedaba en ~200k peticiones/s frente a 260–270k de Redis; con 11 workers rendía menos que
con 1 y gastaba 3× la CPU; el perfil atribuía 3,6 µs por petición a `kevent` en el hilo reactor.

**Banco.** El mismo programa compilado con `ray build --native --release`, `redis-benchmark -t
ping_inline`, 50 conexiones repartidas en 2–4 clientes, M3 Pro de 11 núcleos. Dos referencias en
Rust puro para separar lo que es de raylang de lo que es de la máquina: un servidor kqueue de un
hilo y uno con un kqueue por hilo (el principal acepta y reparte round-robin, fd por canal y un
byte por tubería para despertar al hilo si duerme), la misma forma que el reactor local.

| servidor | req/s | CPU servidor |
|---|---:|---:|
| Redis 8 (un hilo) | 265k | 100 % |
| Rust kqueue, 1 hilo (`EV_CLEAR` o re-armado por evento: igual) | 250–265k | 100 % |
| Rust kqueue, 2 hilos | 248k | 141 % |
| Rust kqueue, 4 hilos | **209k** | 183 % |
| raylang 1.27.53 (`shared`, el default), 1 worker | 194k | 152 % |
| raylang 1.27.53, 11 workers | 192k | 496 % |
| raylang 1.27.53 `RAYLANG_REACTOR=local`, 1 worker | 220k | 99 % |
| **raylang M399 (local, default), 1 worker** | **233k** | 100 % |
| raylang M399, 2 workers | **245k** | 157 % |
| raylang M399, 4 workers | 208k | 216 % |
| raylang M399, 11 workers (2 clientes) | 182–204k | 350 % |
| raylang M399, 11 workers, 1 cliente | 157–164k (1.27.53: 161k) | **131 %** (1.27.53: 406 %) |

**Lecturas.**

1. **El techo es del hilo único y del banco, no de raylang.** Redis es monohilo y un kqueue en Rust
   escrito a mano queda en el mismo sitio. «Más hilos rinden menos» le pasa igual a Rust con 4: es
   el banco cerrado por loopback —con poca carga por hilo cada `kevent` duerme y despierta por
   petición y manda la latencia de despertar—. Los clientes no eran el límite (45–55 % cada uno).
2. **Los «3,6 µs de `kevent`» eran una lectura equivocada de `sample`**, que cuenta también los
   hilos bloqueados: el hilo reactor pasa casi todo el tiempo esperando. El coste real del modo
   compartido es el viaje buzón + tubería + condvar por aparcado: **7,8 µs de CPU por petición
   frente a 4,3** en el local (152 % de CPU para 194k frente a 99 % para 220k). Con un worker local
   los `recvfrom`/`sendto` cuestan lo mismo que en Rust (2,0 + 1,6 µs); el resto es `kevent` por
   petición (0,27), el giro ocioso (0,28) y el código por petición de la fibra (0,35).
3. **El giro del worker local no veía su E/S.** `worker_loop_local` giraba `RAYLANG_SPIN_US` (10 µs)
   mirando SOLO `pending` (la cola entre workers) antes de ir al kqueue: un socket listo durante el
   giro esperaba a que venciera. Con `RAYLANG_SPIN_US=0`: +5 % de req/s y −15 % de CPU con un worker;
   con 4 workers, 191k → 211k. Ahora el worker **no gira si tiene E/S armada** (fds o plazos en su
   `ReactorState`): la cola solo la ve el giro y la E/S solo la ve el poller, y un worker de red casi
   siempre tiene fds. Un worker sin E/S (actores puros) gira como siempre: ahí el giro es lo que
   convierte el despertar entre workers de 3 µs en 0,5.
4. **Un `kevent` con timeout 0 y nada listo cuesta ~12 µs en macOS** (XNU pasa por el planificador
   aunque no espere; con algo listo, 0,19 µs; `poll(2)` a cero, 6,5 µs; `epoll_wait(0)` en Linux es
   barato en ambos casos). El worker local lo pagaba tras CADA acierto del giro (y mi primer intento
   —sondear el kqueue dentro del giro— lo habría pagado por vuelta). Era el 40 % del tiempo del
   worker en el ping-pong de actores entre workers: `actor_ask rt 1` daba **64k ops/s en local frente
   a 914k en shared** (17 µs/op: 1,4 s de giro + 1,3 s de `kevent(0)` + 0,6 s de `kevent` bloqueado
   + 0,1 s de trabajo en 3,4 s). Ahora, con trabajo ya visible (cola o plazos vencidos) el worker no
   duerme NI sondea; la E/S armada la recoge el sondeo de equidad (≤ 1 ms si la cola no se vacía) o
   el siguiente ocioso real.
5. **Una fibra que cedía (`coop`) volvía a la lista local de listas**, que se sirve antes que la
   cola compartida donde esperaba su hija de `spawn_local`: la hija no corría hasta que la madre
   terminaba (`a_busy_fiber_yields_to_its_worker_siblings_at_coop_points` fallaba en modo local
   desde M372). Ahora `Park::Yield` encola al final de la cola, como en el modo compartido.

**Actores, antes/después** (`benchmarks/actor_ask.ray` y `actor_shard.ray`, nativo `--release`,
11 workers, mediana de 3; ops/s):

| caso | 1.27.53 shared (default) | 1.27.53 local | **M399 local (default)** |
|---|---:|---:|---:|
| `ask rt 1 200000` (ping-pong entre workers) | 914k | **64k** | **873k** |
| `ask rt 64 20000` | 604k | 687k | 608k |
| `ask oneway 1 200000` | 9,1M | 9,5M | 9,1M |
| `shard central 8 50000` | 361k | 228k | 358k |
| `shard local 8 50000` (`spawn_local`) | 6,35M | 6,35M | 6,35M |
| `shard mixed 8 50000` | 5,97M | 5,88M | 5,88M |

**Decisión.** El reactor por worker es el default en unix (`RAYLANG_REACTOR=shared` lo retira;
Windows sigue con el hilo único de `WSAPoll`). El servidor mínimo pasa del 73 % al 88 % de Redis
con un worker y al 93 % con dos (igual que la referencia Rust con dos hilos), y la CPU de un
servidor con 11 workers y un cliente baja de 406 % a 131 %. Guardas: la prueba
`both_reactor_modes_serve_keep_deadlines_and_schedule_siblings` (servir y apagar, `select_timeout`,
la hija de `spawn_local`, red + actores + plazos en el mismo programa; en ambos modos con 1 y 2
workers y en el default), las unitarias de `fibers` y estos dos bancos. Banco de #163 reproducible
con el programa del hallazgo (`ray-apps/findings/open/raykv-1.27.49.md`).

## 20. M401 (oct 2026): el `poke` de `close` a todos los workers — raygate #175

**Síntoma.** raygate, migrado a 1.27.55, medía en su ruta `cart` (JWT + upstream de 3–25 ms) un
126–146 % de CPU frente a 27–47 % con 1.27.19, sin despachar más; `browse` (upstream de ~1 ms) no
cambiaba; `RAYLANG_REACTOR=shared` lo quitaba del todo. Es decir: el reactor por worker de M399.

**Repro mínimo** (`~/.claude/jobs/62a6eff2/tmp/f175/`): un upstream `net/webserver` que duerme 10 ms
por petición y delante un proxy `net/webserver` + `http.fetch` (una conexión al upstream por
petición, como raygate con net 0.4); `oha -z 8s -c N` keep-alive contra el proxy; CPU del proxy a
mitad de carga (`ps`). Nativo `--release`, M3 Pro, 11 workers. Mediana de 3:

| conexiones | 1.27.55 local | **M401 local** | M401 `shared` |
|---:|---:|---:|---:|
| 8 (~660 req/s) | 27 % | **20 %** | 22 % |
| 32 (~2300 req/s) | 53 % | **32 %** | 45 % |

**Dónde se iba.** Contadores en el bucle del worker local: cada worker hacía ~1300 `kevent`/s y el
60 % volvían SOLO con el byte de la tubería; incluso los workers sin ninguna fibra despertaban
~800 veces por segundo — la tasa de `close` del proxy. `__ray_close` llama a `fibers::poke()` para
que el reactor re-arme sus intereses (el knote de un fd cerrado muere en silencio y una fibra
aparcada en él no despertaría nunca); en modo local, `poke()` escribía en la tubería de TODOS los
workers y cada uno re-armaba TODOS sus fds (`rearm_all`, O(fds armados)). Con una conexión por
petición: N despertares de hilo + N re-armados por petición, y el re-armado crece con las fibras
aparcadas — por eso `cart` (muchas esperas largas) y no `browse`. Comprobado apagando el poke:
64 % → 30 % con 32 conexiones.

**Arreglo.** Una tabla global `fd → máscara de reactores con fibras aparcadas` (64 Ki entradas de
`AtomicU64`; el bit lo pone y quita solo el reactor dueño al armar y al vaciar la lista del fd) y
`poke_fd(fd)` desde `__ray_close`, que avisa solo a esos reactores — a ninguno en el caso normal
(cerrar un fd en el que nadie espera). Handles sin fd conocido conservan el poke global; los
archivos no se arman y no avisan. Segundo coste, menor: un worker que no iba a dormir porque ya
tenía trabajo visible dejaba en su tubería el byte de un encolador que lo vio en `polling`, y el
siguiente `kevent` bloqueante volvía vacío (el 70 % de los despertares): ahora drena la tubería al
saltarse la espera (`drain_wake`).

**Guardas.** `a_parked_fiber_marks_its_fd_and_the_mark_clears_on_wake` (la máscara sube al aparcar y
baja al despertar; un fd sin esperas vale 0) y el caso `reactor_close_parked` de
`both_reactor_modes_serve_keep_deadlines_and_schedule_siblings` (otra fibra cierra el socket en el
que una lectora aparca: despierta con error en seguida, en ambos modos y con 1 y 2 workers), más
200 conexiones de ida y vuelta cerradas sin que nadie espere.

## 21. M402 (oct 2026): el plazo a menos de 1 ms que no dejaba dormir al worker — raygate #175, la causa real

**Qué faltaba.** raygate re-midió 1.27.56 y seguía en 124–141 % de CPU (1.27.19: 39–42 %). M401
(§20) había quitado un coste real —el `poke` de `close` a todos los workers— pero no el suyo: su
ruta `cart` va al upstream por un `http.Pool` keep-alive y no cierra un socket por petición. El
repro de §20 (una conexión por petición) no era el de raygate, y en el Mac el repro con pool no
mostraba nada: local 33 % frente a shared 39 %.

**Repro en Linux** (`~/.claude/jobs/62a6eff2/tmp/f175/`, contenedor Docker arm64 `rust:1-slim-trixie`
con 6 CPU, release 1.27.56 de Linux): el mismo upstream de 10 ms, un proxy `net/webserver` +
`http.pool(64)` + `pool_request_bytes(…, 5000)` como raygate, y un generador keep-alive en raylang
(`conns` fibras sobre un pool). CPU del proxy por `/proc/<pid>/stat` en 5 s:

| conexiones | 1.27.56 `local` | 1.27.56 `shared` | **M402 `local`** | M402 `shared` |
|---:|---:|---:|---:|---:|
| 8 | 14 % | 9 % | **7 %** | 9 % |
| 32 | **43 %** | 15 % | **16 %** | 17 % |

**Dónde se iba.** `strace -c` no lo veía: casi los mismos syscalls en los dos modos (149k frente a
184k en 5 s, `futex` el 80 %). Por hilo (`/proc/<pid>/task/*/stat`): cada worker local gastaba 4×
el user Y el sys de uno del modo compartido con MENOS cambios de contexto — trabajaba más por
despertar, no despertaba más. `perf` (contenedor `--privileged`; sin él `perf_event_open` falla):
en local, el 20 % en `__kernel_clock_gettime` (vdso) y el 23 % en la entrada de syscall, sin
`sched_yield`: un bucle apretado de `Instant::now()` + `epoll_wait`. Es el camino ocioso del worker:
`next_timeout_ms` truncaba a milisegundos, un plazo a 0,3 ms daba `0`, `epoll_wait(0)` volvía al
instante, se recalculaba `0`… hasta que el plazo vencía. Y los plazos de E/S CANCELADOS (`http` arma
uno de 5 s por lectura y el dato llega antes) seguían en el heap fijando ese timeout. A ~3 000
peticiones/s, con 5 s de plazo, hay ~15 000 plazos vivos en los heaps: siempre uno a menos de 1 ms.
La comprobación directa: con `pool_request_bytes(…, 60000)` o sin plazo (`0`), el proxy de 1.27.56
en local baja a 15–16 %.

**Arreglo.** `next_timeout_ms` redondea hacia arriba (un plazo a 0,3 ms → 1 ms; `0` solo si ya
venció) y retira los plazos cancelados de la cima del heap antes de mirar el próximo
(`drop_cancelled_deadlines`). Vale para los dos conductores del `ReactorState` (worker local e hilo
reactor único). Test: `the_poller_timeout_rounds_up_and_ignores_cancelled_deadlines`.

**Por qué el modo compartido no lo sufría tanto** no quedó medido: el hilo reactor pasa por el mismo
cálculo. Lo que sí: con el arreglo los dos modos quedan iguales en CPU y el local despacha lo mismo.

## 22. M415 (oct 2026): el inflate incremental al runtime — rayzip #189

`stream_push` de `std/inflate` era raylang puro (el port de `puff.c`, M193) mientras `inflate_raw`
ya pasaba por miniz (M253). rayzip lo midió en 15× (nativo) y 1350× (VM) respecto a `inflate_raw`.
M415 le da al stream un `InflateState` de miniz por handle (DESIGN §387). Banco: un stream zlib de
2000 mensajes terminados en `Z_SYNC_FLUSH` (387 KB comprimidos, 2,8 MB en claro), alimentado en
pushes de 4 KiB, Mac M-series, `ray run` y `ray build --native`:

| | antes (raylang) | M415 (runtime) |
|---|---|---|
| VM | 2140 ms | 16 ms |
| nativo | 169 ms | 23 ms |

El nativo queda por detrás de la VM por la concatenación `out = out + b` del banco (una copia por
push sobre `Rc<[u8]>`), no por el decodificador. Sin `deflate` en el build el camino raylang sigue
siendo el de siempre.

## 23. M430 (oct 2026): el límite del contador de profundidad, fuera del camino caliente

La corrida del banco poliglota con 1.27.83 (`benchmarks/poly/results/2026-10-26-v1.27.83.md`, M3
Pro, mediana de 10) mejora o mantiene todo frente a la referencia de 1.27.5 salvo dos nativos:
`fibrec` 19,5 → 43,6 ms y `treealloc` 19,6 → 23,5 ms. El primero es el contador de marcos de M295
(§7), que la referencia de septiembre no llevaba. Piezas del prólogo en fib(34) (18 M llamadas,
mediana de 7, `--emit-rust` + `rustc` con los flags de `--release`):

| variante del prólogo | fib(34) |
|---|---|
| 1.27.83 (TLS + `OnceLock` del límite en cada llamada) | 43,6 ms |
| TLS + límite constante | 27,3 ms |
| celda `static` (sin TLS) + `OnceLock` | 29,4 ms |
| celda `static` + límite constante | 25,9 ms |
| TLS + límite en `static` rellenado al arrancar (`__ray_init_depth_limit`), camino frío `-> !` (**M430**) | 27,5 ms |
| ídem pero inicialización perezosa desde un camino frío que retorna | 44,2 ms |
| cuenta atrás (comparar con 0) | 27,2 ms |
| sin contador (`--fast`) | 17,6 ms |

Lecciones: (1) el thread-local de macOS, señalado en §7, cuesta ~1,4 ms de 27 — el `get_or_init`
del `OnceLock` en el camino caliente costaba 16; (2) un camino frío que puede VOLVER cuesta lo
mismo que el `OnceLock` aunque el camino caliente sea instrucción por instrucción el mismo: LLVM
reorganiza la función alrededor de la llamada recursiva; el camino frío del prólogo debe divergir;
(3) los ~9 ms que quedan son el contador mismo (incremento, guardado, decremento en el `Drop`) y
solo se van cambiando de modelo (profundidad como argumento oculto), que no compensa hoy. Build
real con fibras (`ray build --native --release`): **fibrec 45,5 → 29,2 ms**; frente a Go (15,6) y
Rust (14,2) el nativo pasa de 2,9× a 1,9× más lento; node (35,2) vuelve a quedar detrás.

`treealloc` (+20 %) no cambia con M430 (23,3 → 24,0 ms): su `make_tree` recurre, así que parte de
esos 4 ms es el prólogo de M295 que la referencia no llevaba (pero la carga del límite ya no pesa);
el resto es ruido de máquina (node varía 17,4 ↔ 21,9 ms entre las dos corridas). Sin acción.

## 24. M431/M432 (oct 2026): por qué `jsondeserialize` está lejos de rustc

Pregunta sobre la corrida de 1.27.84: nativo 77,6 ms, rustc -O 46,8, Go 43,6. Medido por piezas
(mediana de 7–9, M3 Pro; variantes del Rust emitido con `--emit-rust` compiladas con `rustc` y los
flags de `--release`, SIN mimalloc —el nativo real sale ~9 ms mejor en todas las filas—, y versiones
en Rust puro):

| Variante | ms | Delta |
|---|---|---|
| Rust de referencia (`find(':')`, `rfind`, una `String` por línea) | 46,5 | |
| Rust puro con el algoritmo del `.ray` original (dos búsquedas de subcadena de 9–10 bytes) | 59,2 | +12,7 |
| ídem con la línea copiada a `Rc<str>` tras formatearla | 66,2 | +7,0 |
| ídem con `name_val` materializado en un tercer `Rc<str>` | 73,6 | +7,4 |
| nativo emitido por 1.27.84 (`.ray` original) | 84,1 | +10,5 |

**La variante justa destapó `last_index_of`** (M431, DESIGN §406). Con `:`/`,`/`"`/`}` como agujas
(lo que buscan las otras nueve variantes), el nativo subió a 135 ms y la VM a 825: `last_index_of`
era raylang del prelude sobre `[char]` (dos `Vec<char>` por llamada: 52 ms nativo, ~500 ms VM por dos
llamadas por línea) y, en el nativo, cada aguja literal dentro del bucle era un `Rc::<str>::from`
nuevo (5 ms). Builtin `__last_index_of` con `rfind`, fusión `__last_index_of_or`, literales como
`&str`: justo 132 → 81 ms nativo, 843 → 314 VM. Buscar caracteres sueltos **no** sale más barato que
buscar subcadenas en raylang (81 frente a 77): cada llamada paga lo mismo.

**Las piezas restantes, una por una** (M432, DESIGN §407; base = justa + M431):

| Opción (aislada sobre la base) | ms | Delta |
|---|---|---|
| Base: justa + M431 | 90,5 | |
| O1 prestar `line` en vez de `clone()` del `Rc` | 89,4 | −1,1 |
| **O2 `substring(a, b).len()` sin materializar** | 81,9 | **−8,5** |
| **O3 interpolación en `String` reutilizado, un solo alloc** | 84,7 | **−5,8** |
| O4 `index_of` sin `is_ascii` del pajar (solo el prefijo) | 89,5 | 0 |
| **O5 `char_range`/`char_len` sin la caché `RefCell` en ASCII** | 86,7 | **−3,8** |
| O6 aritmética sin checked (lo que hace `--fast`) | 92,1 | 0 |
| O7 agujas sin `clone()` (sobre O1–O5) | 72,5 | 0 |
| O8 `parse` sin `trim` (sobre O1–O5) | 71,8 | 0 |
| **O9 aguja de 1 byte: barrido por bytes** en `index_of`/`last_index_of` | 77,0 | **−14,4** |
| O9b ídem con `find(char)` de std (memchr) (sobre O1–O5) | 67,6 | peor que O9 |
| O1+O2+O3+O5 | 71,7 | −18,8 |
| O1+O2+O3+O5+O9 | 57,6 | −32,9 |
| + O10 `char_range` inline + O13 flag ASCII memorizado | 56,4 | −34,1 |
| Suelo del modelo: la referencia `.rs` con la línea en `Rc<str>` | 47,9 | |
| Referencia `rustc -O` | 49,5 | |

El frame más caliente del perfil (`sample`) era `StrSearcher::new`: `str::find(&str)` construye el
buscador two-way en cada llamada aunque la aguja sea `":"`. En líneas de 40 bytes el barrido simple
por bytes gana incluso a `memchr`. El suelo del modelo dice que `Rc<str>` no es lo que cuesta.

**Nativo real** (`ray build --native --release`, fibras + mimalloc, mediana de 9):

| jsondeserialize | nativo | VM |
|---|---|---|
| `.ray` original (dos subcadenas), 1.27.84 | 77,2 ms | 278 ms |
| `.ray` original, M431+M432 | 71,5 ms | 283 ms |
| `.ray` justo, 1.27.84 | 135,9 ms | 842 ms |
| `.ray` justo, M431+M432 | **61,8 ms** | **268 ms** |
| rustc -O / Go / node | 49,7 / 45,0 / 87,3 | |

**Escalado con archivo grande.** Un programa que lee un JSONL real (`fs.read_file`), lo parte con
`split("\n")` y parsea cada línea igual que el banco, frente al mismo programa en Rust
(`read_to_string` + `split('\n').collect()`). Tiempos totales (lectura + split + parseo), mediana
de 3:

| líneas (MB) | rustc -O | nativo 1.27.84 | nativo M431/432 | VM 1.27.84 | VM M431/432 |
|---|---|---|---|---|---|
| 400 k (17) | 35 ms | 139 ms | **58 ms** | 854 ms | **268 ms** |
| 2 M (88) | 181 ms | 682 ms | **296 ms** | 4,29 s | **1,34 s** |
| 8 M (366) | 743 ms | 2,74 s | **1,22 s** | 17,4 s | **5,34 s** |

Lineal en los tres motores (×5 de datos → ×5,1; ×4 → ×4,1). Por fases a 8 M: lectura 40 / 61 / 61
ms; **split 108 / 315 / 324 ms**; parseo 594 / 2362 / **836 ms**. Tras M432 el parseo queda a 1,4× de
Rust; el `split` a 3×, porque materializa un `Rc<str>` por línea (8 M asignaciones) donde Rust
colecciona slices del texto. Memoria pico: Rust 481 MB, nativo 975 MB, VM 1046 MB — el texto más la
copia de cada línea. Esa es la siguiente frontera y es el modelo de valores (las cadenas poseen sus
bytes), no un bug: una vista `&str` sobre el texto exige cadenas prestadas en el lenguaje.

Lecciones: (1) `str::find(&str)` con aguja corta es una trampa en Rust: construye el searcher cada
vez; (2) una función «del prelude» que colecciona `chars()` es una trampa en los tres motores a la
vez — revisar las que quedan (`position`, `reverse`…) con el mismo criterio; (3) en la VM, una fusión
`_or` que falte se nota tres veces más que en el nativo; (4) el `RefCell` de una caché thread-local
cuesta más que lo que ahorra en cadenas cortas: la puerta rápida va en `Cell` con el `Rc` pineado.

**Afinado por la revisión de la PR (#600).** El barrido escalar por bytes gana a memchr en líneas
cortas (sin el arranque del buscador), pero pierde de largo en cadenas grandes: la revisión señaló
que `index_of(text, "\n")` sobre el JSONL de 373 MB recién leído recorría cientos de MB byte a byte.
Ahora manda el tramo (`builtins::byte_find`/`byte_rfind` y sus espejos `__ray_byte_find`/`_rfind` en
el nativo): hasta 128 bytes barrido escalar, por encima `str::find(char)`/`rfind(char)` (memchr).
Medido con un programa que lee el JSONL de 373 MB y hace `index_of("#")`, `last_index_of("#")`
(aguja ausente: barrido completo) y `last_index_of("\n")`:

| | nativo | VM |
|---|---|---|
| 1.27.84 (`find(&str)`; `last_index_of` del prelude sobre `[char]` en la VM) | 896 ms | 51,2 s |
| 1.27.85 (umbral 128 → memchr) | **33 ms** | **32 ms** |

`jsondeserialize` no se mueve (líneas < 128 bytes: 62,3 → 63,6 ms, ruido de ±2 %).

## 25. M433 (oct 2026): memoria con archivos grandes

El JSONL de 8 M de líneas (366 MB) de §24, RSS pico por fases (`/usr/bin/time -l`):

| | Rust | nativo 1.27.84 | nativo M433 | VM 1.27.84 | VM M433 |
|---|---|---|---|---|---|
| solo `read_file` | 357 MB | 718 MB | **363 MB** | 729 MB | **373 MB** |
| `let lines = split; for line in lines` (completo) | 481 MB | 975 MB | **363 MB** | 1759 MB | **374 MB** |
| `split` guardado y usado (`lines.len()`) | 481 MB | 975 MB | 975 MB | 1045 MB | 1045 MB |

Las dos palancas (DESIGN §408): la lectura en un solo buffer (−366 MB: `read_to_string` + copia al
`Rc`/`Arc` tenía las dos copias vivas) y el `split` consumido por un `for` sin materializar el
arreglo (−612 MB: 8 M de `Rc<str>` de 64 B + 128 MB de punteros; en la VM, `OpCode::SplitNext`). Por
tamaños, la VM: 400 k líneas 116 → 35 MB; 2 M 272 → 106; 8 M 1046 → 374. El tiempo no cambia
(400 k / 2 M / 8 M: nativo 60 / 322 / 1237 ms, VM 281 / 1393 / 6103, Rust 36 / 198 / 764): el
coste del `split` se reparte en el bucle. Lo que sigue por encima de Rust (1,6× en tiempo) es el
parseo (§24) — en memoria ya estamos por debajo.

Cuando las líneas SÍ se guardan, el arreglo cuesta lo mismo que antes: 64 B por línea de `Rc<str>`
frente a los 16 B del `&str` de Rust. Es el modelo de valores; una representación de subcadena
compartida (puntero al texto + offset + longitud) sería un cambio de lenguaje, no de runtime.

**Memoria en el banco poliglota** (misma corrida de M433, `ru_maxrss` del arnés, mediana de 10; los
programas del banco no leen archivos ni guardan splits grandes, así que M433 no los mueve — esta es
la foto de dónde estamos):

| programa | rustc -O | go | nativo | VM | node |
|---|---|---|---|---|---|
| `empty` | 1.4 MB | 3.0 | 3.1 | 16.6 | 38.2 |
| `wordcount` | 1.8 | 9.1 | 3.5 | 18.2 | 46.2 |
| `jsonserialize` | 52.1 | 48.4 | 50.8 | 84.1 | 217.2 |
| `jsondeserialize` | 1.6 | 8.9 | 3.2 | 17.9 | 61.7 |
| `logparse` | 1.7 | 8.6 | 3.4 | 17.9 | 46.4 |
| `treealloc` | 2.6 | 9.9 | 6.3 | 43.4 | 54.3 |
| `sortnums` | 16.8 | 11.9 | 26.6 | 40.8 | 100.4 |
| `matrixmul` | 2.6 | 4.7 | 4.8 | 19.3 | 47.2 |
| `regex` | 1.5 | 9.4 | 4.1 | 21.4 | 54.5 |

El nativo arranca en 3 MB (Rust 1,4; Go 3,0) y queda por debajo de Go en todo salvo `sortnums` y
`matrixmul`. Las dos excepciones frente a Rust: `sortnums` (26,6 frente a 16,8): el arreglo crece por
`push` (capacidad doblada, 16 MB para 1 M de ints) y `arr.sort()` devuelve una COPIA ordenada — Rust
ordena in place sobre un `with_capacity`; `treealloc` (6,3 frente a 2,6): cada nodo es
`Rc<RefCell<struct>>` (48 B con cabecera y flag) donde Rust usa `Box` (16 B). Ninguna es un bug: son
el `sort` funcional y el modelo de valores. La VM parte de ~17 MB de runtime (bytecode, prelude,
heap inicial) y en `treealloc` paga el slot del heap por objeto (43 MB).

**`SplitNext` con operandos en registros.** La primera forma del opcode (pila: string, sep, pos)
clonaba dos `Arc` por trozo (cuatro atómicos) y costaba a `wordcount` en la VM +9 % (173 → 188 ms).
Leyendo los tres locales en el sitio y escribiendo el cursor sin pasar por la pila, `wordcount` queda
en **140 ms (−19 %)** y `jsondeserialize` en 303; el resto de la VM, dentro del ruido (±2 %).


## 26. M451 (nov 2026): el coste de las abstracciones en el nativo — el banco de sondeo

**Por qué.** El banco poliglota (`benchmarks/poly/`) mide diez programas afinados durante meses, y
el nativo empata o gana en casi todos. Lo que NO mide son los rasgos del lenguaje que esos programas
no tocan. Para ver dónde estaba flojo se escribió un segundo banco, `benchmarks/probe/`: quince
programas (clausuras, structs, enums, traits, strings, mapas, flotantes, `Result`, bytes, canales,
ordenación…) en raylang, Go y Node, más `micro.ray`, que da los nanosegundos por operación en
nativo y en VM. Máquina: M3 Pro, Go 1.23.1, Node 26; mediana de 7 corridas.

**Lo que salió** (nativo ÷ Go, 1.27.95): `chan` 4,69×, `grid` 1,97×, `structs` 1,64×, `enums`
1,57×, `sortst` 1,43×, `strscan` 1,27×, `queens` 1,26×, `results` 1,16×; por debajo de 1× (gana el
nativo) `mapstruct` 0,28×, `strbuild` 0,59×, `hof` 0,67×, `strappend` 0,69×. Y en el micro, cuatro
costes que el código generado pagaba sin necesidad:

| Operación | Antes | Ahora | Causa |
|---|---|---|---|
| comparar con un literal (`s == "x"`) | 7,6 ns | 0,6 ns | el literal se creaba (`Rc::<str>::from`) en cada uso |
| literal como argumento | ~11 ns | ~1,8 ns | ídem |
| `contains("x")` / `m.get("k")` | 7,5 ns | 5,0 ns | ídem (ahora igual que con una variable) |
| llamada a `fn f<T: Trait>` | 6,6 ns | 4,3 ns | el diccionario del bound era un `Rc<dyn Fn>` reservado por llamada |
| crear un enum y hacer `match` | 5,1 ns | 0,6 ns | todo enum iba al heap (`Rc<E>`) |
| `match` sobre un arreglo de enums | 1,4 ns | 0,6 ns | ídem |

**Cuatro pasos, cada uno byte-idéntico a la VM** (`tests/native_perf_cli.rs`, corpus nativo y
harness diferencial):

1. **Literales de string.** Como valor salen de una tabla por hilo (`__ray_lit(i)`: un `Rc<str>`
   creado una vez por hilo y luego solo clonado; una entrada por literal distinto). Donde basta el
   texto — `==`/`!=`, `contains`, la clave de `get`/`get_or`/`contains_key` — va como `&str`. La
   tabla sola rinde poco en macOS (el acceso por hilo cuesta casi lo que la reserva de mimalloc que
   evita): la ganancia grande es no crear el string.
2. **Diccionarios de bound monomorfizados.** El parámetro oculto `T#Trait#metodo` se emite como
   genérico de Rust (`__D: Fn(…) + Clone`) y el impl viaja como ítem de función: rustc lo inlinea.
   Siguen por `Rc<dyn Fn>` los que cruzan un `spawn` y la recursión polimórfica (una función que
   recurre pasando un diccionario construido). Lo que queda de los 4,3 ns es tráfico de contadores
   del argumento, no despacho.
3. **Enums de valor.** Un enum sin parámetros de tipo cuyas variantes solo llevan escalares (o
   nada) se emite como `__RayVal<E>`, un envoltorio `Copy` con la forma de uso de `Rc` (`::new`,
   `Deref`). Los que llevan strings u otros objetos siguen por `Rc`: clonarlos por valor costaría
   un contador por dato en vez de uno.
4. **Préstamos izados.** La optimización N6b (izar el `borrow()` de un arreglo fuera de un bucle
   puro-escalar) solo cubría lecturas en cuerpos sin control de flujo. Ahora admite `if`/`else`,
   `while` y `for` anidados, `break`/`continue`, la escritura `a[i] = v` (préstamo izado como
   `borrow_mut`) y las filas `g[e][i]` de un arreglo de arreglos cuando `e` no cambia en el bucle.
   Con escrituras o filas se emite una guarda en ejecución — lo izado son objetos distintos y cada
   fila existe — y el bucle sin izar como alternativa, así que dos nombres del mismo arreglo o un
   índice de fila inválido se comportan como antes. El índice de una fila izada se evalúa con
   aritmética que no puede fallar (`checked_*` → no izar): adelantarlo no adelanta un error.
   Además `xs.push(v)`, `p.campo` y `p.campo = v` sobre una variable local ya no clonan su `Rc`.

**Por secciones contra Go** (`grid` + `structs`, ms): rellenar un arreglo 6,28 → 2,2 (Go 2,25);
criba, lectura + escritura 8,56 → 3,7 (2,91); rejilla 2D `g[y][x]` 18,9 → 12,7 (8,53); actualizar
campos de structs 5,25 → 4,05 (2,65).

**El banco de sondeo después** (nativo ms, nativo ÷ Go): `enums` 8,8 → 6,9 (1,57× → 1,22×), `grid`
18,5 → 11,6 (1,97× → 1,26×), `structs` 6,2 → 4,9 (1,64× → 1,40×); el resto, dentro del ruido. El
banco poliglota no cambia (sus programas no pasaban por estos caminos).

**Lo que queda abierto.**
- **Canales y `spawn` entre workers** (`chan` 4,7× Go): un mensaje entre dos workers cuesta
  ~140 ns contra 23 ns en el mismo worker; `spawn` + `join`, 1,1 µs contra 0,3. Diagnóstico
  (12 nov, productor y consumidor en workers distintos, 10 M de mensajes):

  | Canal | macOS M3 Pro | Linux aarch64 (VM, 4 vCPU) |
  |---|---|---|
  | `Channel.bounded(64)` | 137–144 ns/msg | 234–240 ns/msg |
  | `Channel.bounded(4096)` | 44 ns/msg | — |
  | `Channel.new()` (sin límite) | 41 ns/msg | — |
  | cualquiera, `RAYLANG_THREADS=1` | 23 ns/msg | 31 ns/msg |

  No es el receptor aparcando en vacío sino el **traspaso del cerrojo del canal** entre dos hilos
  con un búfer pequeño: con 64 huecos el canal vive lleno, emisor y receptor se turnan mensaje a
  mensaje y cada turno es un mutex disputado (en el perfil: `psynch_mutexwait`/`swtch_pri` en
  ambos workers); con 4096 huecos el emisor aparca rara vez y cada lado trabaja a ráfagas sin
  disputa. **Probado y descartado**: unas vueltas de espera activa en `recv` (canal vacío) y en
  `send` (canal lleno) antes de aparcar, solo con la fibra sola en su worker — 137 → 136 ns, sin
  efecto: la espera activa también pasa por el cerrojo disputado. La palanca real es otra cola
  (camino rápido sin cerrojo, o entrega por lotes), que toca rendezvous, cancelación, `select` y
  los contadores de cesión: arco propio, con `actor_ask`/`actor_shard` como jueces. Mientras
  tanto, la guía práctica: **un canal entre dos fibras de mucho tráfico rinde 3× más con un búfer
  grande o sin límite que con uno de 64**. En Linux, `spawn` + `join` secuencial salió a 35 µs en
  la VM (0,43 µs con un worker): es el despertar de un worker dormido, y hay que repetirlo en
  metal antes de darlo por bueno.
- **Recursión y aritmética comprobada**: `fibrec` 28,6 ms, 14,1 con `--fast`, Go 16,2. El 2× es
  la comprobación de desbordamiento más el contador de profundidad.
- **`dyn Trait`**: 12,7 ns cuando la conversión a `dyn` ocurre en cada llamada (reserva el objeto
  y una clausura por método); guardado en un `[dyn T]` empata con Go.
- **`sort_by` con clausura** (1,36× Go, 48 MB contra 30) y la iteración de structs (lo que queda
  es el `RefCell` por campo y el contador por elemento).
- **La VM**, en arco propio: un bucle entero simple cuesta ~25 ns por vuelta (0,2 en nativo); una
  llamada 51 ns, `Result` con `?` ~300 ns, `map.get` 300–400 ns. Frente a Node, 18–75× más lenta
  en el sondeo. El perfil muestra `push`/`pop` de la pila como llamadas reales, clonado y
  destrucción de valores por instrucción y campos de struct buscados por nombre.

## 27. M452 (nov 2026): la recursión sin contador en memoria — medida, hecha y RETIRADA

**La medición (sigue valiendo).** `fibrec` nativo iba a 2× de `--fast` y a 1,8× de Go, y se daba
por hecho que era el precio de la aritmética comprobada. Aislando cada pieza en una réplica del
código generado (`fib(34)`, M3 Pro y Linux aarch64 — mismas cifras en ambos):

| Variante | ms |
|---|---|
| hoy: contador de profundidad en memoria + aritmética comprobada | 26,7 |
| solo aritmética comprobada | 17,3 |
| solo contador | 26,7 |
| comprobada + profundidad como parámetro | 17,3 |
| comprobada + parámetro + escribir el contador tras cada llamada | 21,8 |
| comprobada + parámetro + UNA escritura del contador al entrar | 26,8 |

La aritmética comprobada es gratis; un tercio del tiempo es el contador (M295): leerlo, sumarlo,
escribirlo, compararlo y volver a escribirlo al salir, en cada llamada. Basta UNA escritura por
marco para perder la ganancia: la profundidad tiene que vivir en un registro.

**Lo que se hizo (#637).** Cada función que puede recurrir se emitía como un cuerpo
`nombre__d(…, __rt_dp)` más una entrada `nombre(…)` que tomaba la base del contador en memoria;
las llamadas directas pasaban `__rt_dp` y las que podían volver a entrar en código raylang
publicaban antes la profundidad. Medido: `fibrec` 28,5 → 18,7 ms (Go 16,8), `treealloc` 22,8 →
19,1.

**Por qué se retiró.** La revisión previa a 1.27.97 reprodujo cuatro divergencias con la VM, todas
de la misma raíz — el contador se publicaba «antes de la llamada», y hay demasiadas formas de que
deje de valer lo publicado antes de que la llamada ocurra:

1. Los argumentos se evalúan DESPUÉS de publicar: una llamada directa dentro de ellos deja el
   contador en la profundidad de su subárbol (`run(f, walk(600))` → «stack overflow» falso), y en
   una llamada de cola por valor una publicación anidada pisa el `__rt_dp - 1` (un trampolín de
   5000 vueltas cortaba en 1024).
2. `for x in <iterador>` llama a `next` sin publicar.
3. Un campo de tipo función llamado como un builtin (`n.len(k)`) se clasificaba como builtin y no
   publicaba: recursión sin contar.
4. La entrada solo restauraba el contador al volver normalmente: en el modo sin fibras, una tarea
   que falla dejaba sucio el contador del hilo del pool, y se acumulaba entre tareas.

Ninguna llegó a publicarse: #637 se revirtió en la PR de la release.

**Para reintentarlo.** El invariante no puede depender de cada sitio de llamada. Diseño propuesto:
(a) una guarda con `Drop` en las ENTRADAS y en toda función que publica o que llama directamente
(transitivamente) a una que publica — restaura el contador a la profundidad de su llamador al
salir por cualquier vía, también por un error que desenrolla —; las funciones que solo se llaman
entre sí sin tocar nada más (`fib`, recorrer un árbol) no la llevan y conservan la ganancia;
(b) en posición de cola la guarda se suelta antes de llamar; (c) una llamada «de fuera» en cola
con argumentos que llaman iza esos argumentos a temporales y publica después; (d) la
clasificación de qué puede volver a entrar la da `emit_call` (que ya sabe por qué rama fue), no
un segundo clasificador por nombre. Y el test tiene que cubrir los cuatro casos de arriba antes
de escribir la primera línea.

## 28. M453 (nov 2026): la VM, primera pasada — lo acotado, y dónde está el coste de fondo

El banco de sondeo (§26) dejó a la VM entre 20× y 360× del nativo y entre 18× y 75× de Node.
Antes de plantear un rediseño se atacó lo que tenía pinta de anomalía.

**Lo que se hizo** (ns por operación en la VM, `benchmarks/probe/micro.ray`, mediana de 3):

| Cambio | Antes | Ahora |
|---|---|---|
| `m.get(k).unwrap_or(d)`, clave `int` | 414 | 140 |
| `m.get(k).unwrap_or(d)`, clave `string` | 308 | 81 |
| las 43 operaciones del micro (media geométrica) | 1,000 | 0,944 |

- **`get` + `unwrap_or` fundidos.** `get` es una función del prelude escrita en raylang: llama a
  `__map_get` (que devuelve un arreglo), mira su longitud, construye un `Option`, y `unwrap_or` lo
  desmonta con un `match` — dos marcos y dos reservas por lectura. El pase de fusiones D3 (que ya
  cubría `index_of(…).unwrap_or(d)`) reescribe ahora `get(m, k).unwrap_or(d)` a `__get_or(m, k,
  d)`, el primitivo de `get_or`. Solo con un default SIN llamadas: la forma fundida evalúa `d`
  antes de buscar, y un default que modificara el mapa cambiaría el resultado. Vale para los tres
  motores (la bajada es del checker).
- **La cabecera del bucle de despacho.** Cada instrucción escribía `pending_error` (un `take()`
  incondicional), descontaba `fuel` aunque no hubiera límite, leía el marco en curso con tres
  comprobaciones de límites y volvía a indexar el código de la función dos veces. Ahora: `is_some`
  antes de `take`, sin descuento cuando `fuel` es ilimitado, el marco y el código leídos una vez; y
  `push`/`pop`/locales con `#[inline(always)]` (eran llamadas reales desde cientos de sitios).
  Todo junto, −5,6 %.

**Lo que NO es una anomalía.** Un `while (i < n) { s = s + i; i = i + 1; }` son cinco
instrucciones por vuelta (`LocalLocalCmpJump`, `GetLocalLocal`, `Add`, `SetLocal`, `IncJump`) y
cuesta 26 ns: ~5 ns por instrucción, unos 18 ciclos, donde un intérprete de bytecode afinado gasta
3–5. No hay un sitio que lo explique: es la suma de la cabecera por instrucción, el `Result<Option
<HeapValue>>` que devuelve cada una, y sobre todo mover valores con etiqueta — `HeapValue` no es
`Copy` (lleva `Arc<str>`/`Arc<[u8]>`), así que cada lectura de local es un `clone()` fuera de
línea y cada escritura un `drop`, y cada operación aritmética vuelve a mirar la etiqueta de sus
operandos. Una función que devuelve `Option`/`Result` (200–300 ns) es simplemente muchas de esas
instrucciones.

**La palanca que queda** es la del §2 («el activo estratégico: tipos estáticos + erasure»): el
checker conoce el tipo de cada expresión y el compilador de bytecode no lo usa. Con él se pueden
emitir instrucciones especializadas (`AddInt` sobre locales enteros sin etiqueta ni clon, campos
por posición en vez de por nombre — hoy `GetField` compara strings contra la definición del
struct, ~15 ns por acceso). Es un cambio de formato del bytecode del compilador de Rust. (El
espejo en raylang, `selfhost/compiler.ray` + `selfhost/vm.ray`, tiene su PROPIO bytecode y la
paridad con él es de comportamiento — misma salida, mismo código de salida —, así que no hay que
tocarlo; una primera versión de esta nota decía lo contrario.) Arco propio, con plan; no se ha
empezado.

## 29. M454 (nov 2026): la VM, segunda pasada — instrucciones que no pasan por la pila

El §28 dejó escrita la palanca como «instrucciones especializadas por tipo». Antes de construir la
tabla de tipos checker → compilador se midió qué parte del coste era el tipo:

| Bucle (100 M de vueltas) | instrucciones por vuelta | ns por vuelta |
|---|---|---|
| `while (i < n) { i = i + 1; }` | 2 (`LocalLocalCmpJump`, `IncJump`) | 7,0 |
| `while (i < n) { s = s + i; i = i + 1; }` | 5 (+ `GetLocalLocal`, `Add`, `SetLocal`) | 22,7 |

Las dos instrucciones del primer bucle ya leían sus locales por referencia (V11) y cuestan 3,5 ns;
las tres que añade el segundo cuestan 5,2 ns cada una. Lo caro no es mirar la etiqueta del valor
sino moverlo: clonar el local a la pila, sacarlo, y volver a escribirlo. Y eso no lo arregla
conocer el tipo (sin `unsafe`, el `clone` y el `drop` siguen ahí) sino no moverlo.

**Lo que se hizo** — todo como rondas de mirilla sobre el bytecode de pila; el detalle del diseño
en `DESIGN.md` §430:

1. **Aritmética y guardas con operandos direccionados**: `s = s + i` es una instrucción
   (`ArithSet`); `a * b` entre locales o con una constante, otra (`Arith`); `… + x` con el
   izquierdo ya en la pila, `ArithStack`; `… < 4.0`, `CmpJumpSrc`. `CmpJump` no tenía camino
   rápido de `float`.
2. **Campos por posición** (`CompiledProgram::field_at`) y `LocalField` para `p.x`.
3. **`match` sobre enum sin pila**: `LocalTagJump`, `EnumFieldToLocal`, `CopyLocal`, y el `unit`
   de cada brazo que ya no se empuja.

**Micro** (`benchmarks/probe/micro.ray`, ns por operación en la VM, mediana de 3; M3 Pro):

| Operación | 1.27.97 | M454 | |
|---|---|---|---|
| `while` / `for` sobre enteros | 25,8 | 15,4 | 0,60× |
| aritmética `float` | 36,7 | 25,3 | 0,69× |
| guarda `float` (`zr*zr + zi*zi < 4.0`) | 76,6 | 46,5 | 0,61× |
| leer un campo | 63,5 | 45,1 | 0,71× |
| escribir un campo | 48,7 | 36,3 | 0,75× |
| leer y escribir campos `float` | 74,9 | 46,7 | 0,62× |
| `match` sobre un enum | 171,0 | 76,3 | 0,45× |
| crear un enum y hacer `match` | 213,0 | 110,1 | 0,52× |
| `match` sobre `Option` | 169,4 | 111,1 | 0,66× |
| `?` sobre `Result` | 297,0 | 201,7 | 0,68× |
| `for x in arr` | 40,1 | 30,4 | 0,76× |
| structs en un arreglo, leer y escribir | 100,0 | 79,8 | 0,80× |
| método de trait (estático / `dyn`) | 143,2 / 228,6 | 122,4 / 170,7 | 0,85× / 0,75× |
| llamar a una función / a una closure | 48,0 / 64,4 | 49,0 / 66,2 | = |
| las 43 operaciones (media geométrica) | 1,000 | 0,849 | |

Strings, mapas, arreglos indexados, canales y `spawn` quedan dentro del ruido (±3 %): su coste
está en el primitivo, no en el despacho.

**Programas completos** (`benchmarks/probe/`, ms en la VM, mediana de 5):

| sonda | 1.27.97 | M454 | |
|---|---|---|---|
| structs | 680 | 433 | 0,64× |
| mandel | 2359 | 1645 | 0,70× |
| results | 2151 | 1532 | 0,71× |
| enums | 1124 | 825 | 0,73× |
| traits | 1978 | 1467 | 0,74× |
| bytesum | 629 | 498 | 0,79× |
| mapstruct | 1001 | 792 | 0,79× |
| queens | 254 | 215 | 0,84× |
| sortst | 3259 | 2787 | 0,86× |
| strbuild | 76 | 68 | 0,90× |
| grid | 789 | 720 | 0,91× |
| chan | 978 | 899 | 0,92× |
| hof | 2694 | 2478 | 0,92× |
| strappend | 170 | 167 | 0,98× |
| strscan | 513 | 500 | 0,98× |
| **media geométrica** | | | **0,82×** |

**Segunda tanda: las llamadas, medidas por partes.** Un bucle que llama a `fn f0() -> int { 1 }`
cuesta 26 ns más que el bucle solo, pero `Call` + `Return` son ~12 ns de eso: el resto es lo de
alrededor. Cada argumento añade 4–6 ns y cada `let b = a` del cuerpo, 8. Tres cambios:

- **Una ligadura de patrón ES su local.** `Variant(v)`, `P { x }` y `(a, b)` extraían cada
  posición a un temporal `$sub` y lo copiaban al nombre: una instrucción y un clon por ligadura.
- **`ReturnLocal`**: `[GetLocal, Return]` saca el valor del local (el marco muere ahí) en vez de
  clonarlo.
- **`CallValue` sin `Vec`**: llamar a una closure reservaba un vector por llamada para invertir
  los argumentos; ahora el llamado se lee bajo ellos y pasan directos a los locales.

En el micro, `match` sobre enum 76,3 → 67,1 y `Option` 111,1 → 105,2; el resto, plano. En las
sondas completas (contra 1.27.97, con todo el arco y las correcciones de la revisión): `structs`
0,64×, `results` 0,66×, `traits` 0,68×, `mandel` 0,70×, `enums` 0,71×, `hof` 0,83× (era 0,92×),
`sortst` 0,85×; **media geométrica 0,81×**. Micro: 0,84×.

**Medido y descartado:**

- *Mover los argumentos en bloque* (`locals.extend(stack.drain(..))`): la llamada directa empeora
  (48 → 52 ns); el `pop` + escritura por argumento es más barato que el iterador.
- *Despacho en dos niveles* (las ~20 instrucciones más ejecutadas en una función compacta, el
  resto fuera de línea): las calientes mejoran un 10–17 %, pero todo lo demás paga la llamada
  (+8–15 ns por instrucción: `array_index` 1,56×, `bytes_index` 1,49×). Media geométrica 1,12×.
- *`Return` fuera de línea*: +5–10 % en operaciones que ni siquiera retornan.

Estos dos últimos enseñan lo mismo: a esta escala la colocación del código dentro del bucle de
despacho mueve ±10 % operaciones que no se han tocado. Una operación suelta del micro no es
evidencia; se juzga por la media geométrica y por las sondas completas.

**Lo que queda.** (1) La cabecera del bucle de despacho (3,5 ns por instrucción: `stop`, error
pendiente, GC, marco, combustible, fin de chunk). Es ya la mayor parte del coste de las
instrucciones fundidas, y bajarla exige otra forma de bucle (marco cacheado entre instrucciones),
no más fusiones. (2) No abrir marco para funciones diminutas — cambia las trazas de error, así
que solo vale para cuerpos que no pueden fallar. (3) La tabla de tipos del checker sigue sin
hacer falta; se construirá si una instrucción la necesita de verdad.

## 30. La regresión del paso de mensajes en la VM (nov 2026): bisecada a los callbacks de la FFI

**El síntoma.** Al cerrar 1.27.113, el ping-pong entre dos fibras por canales sin búfer (100 000
idas y vueltas) salía un 7 % más lento que con la 1.27.111 instalada, y no era del cambio del
scheduler de esa release.

**Primero, igual con igual.** El binario instalado lo compila el CI. Compilada en local, la
1.27.111 da lo mismo (109 ms frente a 112): la diferencia es de código.

**Bisección por binarios** (un árbol por commit con `git archive`, el `target` clonado para no
recompilar dependencias; medianas de 8 pasadas intercaladas):

| Commit | Ping-pong |
|---|---:|
| 1.27.111 | 108 ms |
| 07cbd188, antes de los callbacks de la FFI | 108–109 ms |
| 4f6a9ef3, callbacks de la FFI (#684) | 114 ms |
| 6c423d0e, release 1.27.112 | 115–116 ms |
| main en 1.27.113 (con el scheduler de #694) | 118 ms |

Gotcha de la bisección: `git archive` pone a cada archivo la fecha de su commit, y cargo, con un
`target` clonado más reciente, no recompila nada — el binario «del commit» era el de la base. Hay
que tocar las fuentes tras extraer, y comprobar que los binarios difieren antes de medir.

**La causa.** #684 hizo que `take_current_fiber` —lo que aparca la fibra en curso, 22 sitios—
devolviera `Result<Fiber, &str>` para negarse dentro de un callback. Una `Fiber` es grande (lleva
su heap, su pila y sus marcos por valor) y envuelta en un `Result` con `map_err` + `?` se mueve
una vez más en CADA cambio de fibra. La comprobación va ahora aparte (`ensure_parkable`, que
devuelve `Result<(), &str>`) y `take_current_fiber` vuelve a devolver la fibra.

| | antes de #684 | main | con el arreglo |
|---|---:|---:|---:|
| Ping-pong | 109 ms | 118 ms | 114 ms |
| `actor_ask` | 174 ms | 187 ms | 180 ms |
| `fib35` | 1060 ms | 1106 ms | 1044 ms |
| `loop` | 347 ms | 344 ms | 328 ms |

**Lo que queda y por qué no se persigue.** Los ~4 ms restantes del ping-pong y los ~6 de
`actor_ask` son, casi todos, de #694: un worker que se durmió hay que despertarlo con una
llamada al sistema, donde antes giraba. Es el precio de no gastar un 40 % de CPU en reposo, y la
salida de fondo es la que §482 de DESIGN deja apuntada (bloquear en el poller). `fib35` y `loop`
no cambian de fibra: que se muevan ±4 % entre binarios con el MISMO bucle es disposición del
código, y fija el suelo de ruido de este método — una diferencia menor que eso entre dos commits
no es una regresión demostrada.

**Lección.** Un tipo grande que se devuelve por valor en el camino caliente no admite envoltorios
gratis: la comprobación que puede fallar va antes y aparte.

## 31. La VM se frenó en la 1.27.112, y solo en los binarios oficiales (dic 2026)

**El síntoma.** El banco políglota con la 1.27.135 daba `fibrec` 733 ms y `wordcount` 159 ms en
la VM, contra 644 y 141 archivados para la 1.27.85.

**Primero, igual con igual.** El 644 de octubre salió de un build local; el binario oficial de la
1.27.85 da 720. Medidos hoy los binarios oficiales de 32 releases en la misma máquina (M3 Pro,
tiempo que cronometra el propio programa, mediana de 5–7 pasadas):

| Release | `fibrec` | `wordcount` |
|---|---:|---:|
| 1.14.0 | 735 ms | 210 ms |
| 1.20.0 | 715 ms | 185 ms |
| 1.27.0 – 1.27.84 | 658–703 ms | 171–177 ms |
| 1.27.85 – 1.27.96 | 696–720 ms | 147–150 ms |
| 1.27.97 – 1.27.111 | 647–684 ms | 137–145 ms |
| 1.27.112 – 1.27.119 | 727–771 ms | 156–161 ms |
| 1.27.120 – 1.27.135 | 766–786 ms | 156–163 ms |

El salto es de la 1.27.111 a la 1.27.112, la de los callbacks de la FFI (#684, el mismo commit
de §30), y no es de dos programas: es toda la VM.

**El compilador decide cuánto.** El CI instala el Rust estable del día: las 1.27.98–112 salieron
con uno intermedio y las 1.27.120+ con el 1.100.1; esta máquina tiene el 1.96.0. Las mismas
fuentes, con los dos:

| Fuentes | Rust 1.96.0 | Rust 1.100.1 |
|---|---:|---:|
| 1.27.111, `fibrec` | 662 ms | 640 ms |
| 1.27.112, `fibrec` | 696 ms | 730 ms |
| main, `fibrec` | 657 ms | 731 ms |
| main, `loopsum` | 316 ms | 378 ms |
| main, `sortnums` | 96 ms | 111 ms |

Con el 1.96.0 el cambio de #684 cuesta un 5 % y main ya lo había recuperado. Con el 1.100.1
cuesta un 13 % y se queda. Las fuentes de la 1.27.111 con el 1.100.1 dan lo mismo que su binario
oficial, así que el compilador nuevo no es más lento por sí solo: es cómo ordena `exec_instr`
(el `match` de todo el despacho, en una sola función) cuando lleva dentro el brazo de
`CallExtern` con los callbacks.

**Qué se probó**, cada cosa sola, con el 1.100.1 (`fibrec` / `loopsum` / `sortnums` /
`treealloc`; referencia 640 / 330 / 100 / 443, main 731 / 378 / 111 / 481):

| Variante | Resultado |
|---|---|
| El brazo `CallExtern` fuera de línea (`call_extern`, `#[inline(never)]`) | 692 / 339 / 102 / 459 |
| + una sola rama de error en el bucle (el fatal, dentro de `dispatch_error`) | sin cambio |
| + `Return` sin la comprobación del suelo del callback | sin cambio |
| + `RuntimeError` con el tamaño anterior (sin `fatal`) | sin cambio |
| + `Fiber` con el orden de campos fijado (`repr(C)`) | sin cambio |
| + una copia del bucle para el callback (`run_loop` genérico en una constante) | 675 / 348 / 105 / 452: mezcla, dentro del ruido |

Se queda solo la primera. Los diez programas de cómputo, con el 1.100.1, antes y después:
`loopsum` 378 → 339 ms, `sortnums` 111 → 102, `fibrec` 736 → 692, `treealloc` 481 → 459,
`matrixmul` 17.9 → 17.0, `regex` 252 → 243, `jsondeserialize` 290 → 281, `wordcount` 161 → 156;
`logparse` y `jsonserialize`, igual. Con el 1.96.0 no cambia nada (±1 %).

**Lo que queda.** Con el 1.100.1 la VM sigue entre un 3 % y un 13 % por detrás de la 1.27.111
según el programa, y con el 1.96.0 no. Había dos salidas: fijar en `release.yml` la versión de
Rust con que se compilan las releases (hoy cambia sola de una release a otra, y con ella el
rendimiento), o compilarlas con PGO.

**PGO medido con los dos compiladores (15 dic 2026).** Mismo árbol (main con `call_extern`),
entrenamiento de `tools/pgo.sh`, mediana de 9 corridas en ms:

| Programa | 1.27.111 oficial | 1.27.135 oficial | 1.100.1 | 1.100.1 + PGO | 1.96.0 | 1.96.0 + PGO |
|---|---|---|---|---|---|---|
| `fibrec` | 638.5 | 733.0 | 693.8 | 739.8 | 650.9 | 532.2 |
| `loopsum` | 328.3 | 379.6 | 338.6 | 359.3 | 315.7 | 267.6 |
| `treealloc` | 443.3 | 478.8 | 466.7 | 478.9 | 456.1 | 403.2 |
| `jsondeserialize` | 270.3 | 288.7 | 279.0 | 269.7 | 263.2 | 229.9 |
| `regex` | 233.0 | 249.4 | 243.6 | 245.7 | 234.7 | 217.4 |
| `wordcount` | 137.2 | 157.4 | 152.8 | 151.6 | 146.4 | 133.8 |
| `sortnums` | 100.0 | 112.1 | 102.1 | 105.3 | 96.6 | 83.1 |
| `jsonserialize` | 80.0 | 89.0 | 87.5 | 86.4 | 83.3 | 74.0 |
| `logparse` | 64.5 | 72.7 | 73.1 | 71.3 | 69.7 | 65.2 |
| `matrixmul` | 16.5 | 18.2 | 17.3 | 17.0 | 16.8 | 15.1 |

Con el 1.96.0 el PGO baja entre un 6 % y un 18 % sobre el mismo compilador sin perfil; con el
1.100.1 no gana nada (y `fibrec` y `loopsum` empeoran), aunque el perfil se aplica (`run_loop`
es la función más caliente del `.profdata`). El binario crece un 2,5 % (16,95 → 17,37 MB).
Además, con el 1.100.1 el binario instrumentado se cae al arrancar: el crate `cc` le pasa
`-fprofile-generate` al clang del sistema para el C de mimalloc y esa instrumentación no casa
con el runtime de perfiles de LLVM 23; se evita con `CFLAGS=-fno-profile-generate`.

**Decisión (15 dic 2026): las releases siguen con el último Rust estable, sin fijar versión y
sin PGO.** Se acepta la distancia de 3–13 % con la 1.27.111. El PGO queda como palanca
conocida que hoy solo rinde con un compilador fijado en el 1.96.0; volver a medirlo cuando
cambie el LLVM del estable.

**Lección.** Un binario oficial y un build local no son comparables si no salen del mismo
compilador: la primera pregunta ante una regresión de la VM es con qué `rustc` se hizo cada uno
(`strings ray | grep -o '/rustc/[0-9a-f]*'`). Y `exec_instr` no admite brazos fríos y grandes
dentro: van fuera de línea.

## 32. El núcleo caliente de la VM (dic 2026): un bucle rápido aparte del despacho general

**El punto de partida.** En el banco políglota la VM iba 5× por detrás de Lua en `loopsum` y
3× en `fibrec`. Antes de tocar nada se contó qué ejecuta el procesador (`/usr/bin/time -l` da
instrucciones retiradas y ciclos; una traza paso a paso con lldb las atribuye a líneas):

- `loopsum` ejecuta 123 instrucciones de máquina por instrucción de bytecode y `fibrec` 145.
  Lua hace la vuelta entera de `loopsum` con 140; raylang, con 866.
- El procesador va a 6,7 instrucciones por ciclo: no hay fallos de caché ni de predicción que
  arreglar. Solo se gana ejecutando menos instrucciones.
- Una `Add` son ~135: ~45 de cabecera del bucle (parada, error pendiente, GC, marco, fuel,
  límites), 7 de despacho y ~60 de cuerpo (operandos que pasan por memoria, un segundo salto
  por tabla para el operador, comprobaciones de drop). `Call` son 203 y `Return` 197.
- `exec_instr` es una sola función con ~300 brazos y un marco de pila de más de 8 KB; `OpCode`
  ocupa 56 bytes, `HeapValue` 24, `CallFrame` 56.

**Lo que no sirvió.** Saltarse la cabecera en las instrucciones puras, dentro de la función
actual (un bucle interior en `run_loop`): `loopsum` 358 → 375 ms. El compilador devuelve lo
ahorrado en guardado y recarga de registros alrededor de `exec_instr`. Es la misma conclusión
de las pasadas anteriores (§29): dentro de la función grande, retocar la forma del bucle no
rinde.

**Lo que sí.** Un bucle pequeño en una función APARTE (`Vm::run_hot`) para el conjunto
caliente, elegido con el histograma de opcodes de los diez programas: cargas y escrituras de
locales, constantes, aritmética, guardas y saltos (~25 instrucciones), más `Call` directa y
`Return`. Las reglas:

- Entra solo si la instrucción en curso es del conjunto (`is_hot`, una prueba de máscara). Sin
  esa compuerta el prototipo ganaba en `loopsum` y perdía entre un 7 % y un 40 % en el resto:
  cada instrucción lenta pagaba una entrada fallida.
- Atiende el caso común (locales sin boxear, dos `int` o dos `float`) y **se rinde sin haber
  tocado nada** en cualquier otro: local capturado, strings, uint, desborde, división por cero.
  El camino general ejecuta esa instrucción entera y arma el error con su posición.
- Lo que depende de la función en curso es inmutable dentro del bucle interior; `Call` y
  `Return` dan un giro al exterior. Con todo mutable en un solo bucle, añadir las llamadas
  empeoraba los bucles simples (`loopsum` 196 → 217 ms).
- Los argumentos de una llamada se mueven uno a uno (`pop`); con `extend(drain)` `fibrec`
  quedaba en 480 ms y así en 410.
- No entra con fuel ni con el GC en modo estrés (ambos cuentan instrucción a instrucción). El
  salto atrás que toca consultar la parada cooperativa lo hace el camino general, y cada 4096
  llamadas encadenadas el núcleo vuelve a la cabecera, donde se ve la parada de otro worker.
- El fin de la fibra, el de un callback de la FFI, el cierre de un `try_call`, el perfilador
  y el límite de marcos siguen en el camino general.

**Segundo paso: el heap.** Entran también la prueba de variante, el campo de struct, el
payload de una variante, el índice de un arreglo dentro de rango y la construcción de structs
y variantes con payload. Tras reservar se consulta el disparo del GC y, si toca, se vuelve a
la cabecera (el punto seguro). `treealloc` 430 → 341 ms, `sortnums` 74 → 61, `matrixmul`
15.5 → 13.7, `logparse` 65 → 60, `regex` 228 → 208. `jsonserialize` devuelve parte (77 → 84)
con las mismas instrucciones retiradas: es colocación del código, no trabajo nuevo.

**Medición final** (mediana de 9 corridas, ms, Rust 1.100.1, máquina con carga ~5):

| Programa | main | llamadas y locales | + heap | Cambio sobre main |
|---|---|---|---|---|
| `loopsum` | 357.6 | 189.0 | 179.5 | −50 % |
| `fibrec` | 707.8 | 424.4 | 408.9 | −42 % |
| `sortnums` | 103.4 | 75.0 | 61.3 | −41 % |
| `treealloc` | 482.0 | 447.8 | 334.4 | −31 % |
| `matrixmul` | 17.9 | 15.9 | 14.0 | −22 % |
| `logparse` | 76.9 | 66.9 | 61.8 | −20 % |
| `regex` | 244.9 | 245.2 | 207.8 | −15 % |
| `jsondeserialize` | 280.5 | 246.1 | 250.3 | −11 % |
| `wordcount` | 154.7 | 142.1 | 144.3 | −7 % |
| `jsonserialize` | 91.2 | 77.9 | 85.1 | −7 % |

El arranque no cambia (un programa vacío: 77,5 → 77,8 millones de instrucciones, 18,4 MB), la
memoria pico de `treealloc` tampoco (55 MB) y el binario crece unos 30 KB.

**Lo que se probó después y no rindió** (dentro del núcleo, sobre lo anterior):

| Variante | Resultado |
|---|---|
| Copia rápida de escalares en las cargas (sin el `clone` general, que despacha por tabla) | −1 % a −4 %; se queda |
| La ventana de locales del marco como rebanada, una vez por giro | sin cambio; fuera |
| Locales y `push` sin comprobación de límites (`unsafe`, prototipo) | −17 % de instrucciones en `loopsum`, 0 % de tiempo; fuera |

La última es la que orienta lo siguiente: quitando comprobaciones baja el número de
instrucciones y el tiempo no se mueve. Dentro del núcleo el límite ya no es la cantidad de
código sino la **latencia**: cada operando pasa por la pila de operandos (escribir y volver a
leer de memoria), y eso encadena la dependencia de una vuelta con la siguiente. No hace falta
`unsafe`. Comprobado a mano: el mismo bucle de `loopsum` escrito con temporales
(`t = i * i; t = acc + t; acc = t % M`), que el compilador ya baja a instrucciones con
operandos direccionados, tarda 138 ms en vez de 185 con la misma VM.

**Lo que queda** (IDEAS): que el compilador baje las expresiones a instrucciones de tres
direcciones con temporales en locales, en vez de pasar por la pila (−25 % en el bucle de
prueba); opcodes tipados desde el checker; bytecode compacto. Lua hace la vuelta de `loopsum`
en 76 ms.

**Lección.** Contar instrucciones retiradas antes de perfilar por tiempo: decía desde el
primer minuto que el problema era de cantidad de código y no de latencia. Y una optimización
del despacho que no rinde dentro de la función grande puede rendir el doble fuera de ella.

## 33. Expresiones a tres direcciones (dic 2026): la pila de operandos era la latencia

**El punto de partida** (§32): dentro del núcleo caliente, quitar comprobaciones bajaba las
instrucciones y no el tiempo. Lo que limita es que cada resultado intermedio se escribe en la
pila de operandos y se vuelve a leer, y esa cadena une una vuelta del bucle con la siguiente.
`acc = (acc + i * i) % M` eran cinco instrucciones (`GetLocalLocal`, `ArithStack`, `Add`,
`ArithStack`, `SetLocal`) con ocho idas y vueltas por memoria.

**Medir antes.** El mismo bucle escrito a mano con temporales (`t = i * i; t = acc + t;
acc = t % M`), que el compilador ya bajaba a `ArithSet`, tardaba 138 ms en vez de 185 con la
misma VM. Eso fijó el objetivo sin tocar el compilador.

**El cambio**, en el compilador de bytecode (`emit_arith_tree`): un árbol hecho solo de
`+ - * / %` sobre locales de la función y literales numéricos, con al menos una operación
anidada, se baja a tres direcciones. Cada operación interior deja su resultado en un temporal
(un slot por encima de los locales vivos, reutilizado en cuanto se consume); la raíz escribe
en el local de la asignación (`ArithSet`) o, si no hay destino, en la pila (`Arith`). Son
puros, así que leer una hoja en el momento de operar no cambia nada; el orden de las
operaciones es el mismo postorden, y con él la operación y la posición donde nace un error.
Vale para cualquier tipo que admita esos operadores (strings y arreglos concatenan con `+`):
las instrucciones direccionadas ya caían al camino general fuera de int y float. Los árboles
con llamadas, índices o campos siguen como estaban.

**Medición** (mediana de 7, ms, sobre §32): `loopsum` 183.9 → 132.4 (−28 %). Los otros nueve
programas no cambian (±2 %): no tienen árboles aritméticos profundos en su camino caliente.
Desde main, `loopsum` va de 358 a 132 ms; Lua lo hace en 76.

**Lo que queda**: la misma idea para las hojas que hoy cortan el árbol (un índice, un campo,
el resultado de una llamada) y para las guardas (`i * i < n`), que pide instrucciones
direccionadas nuevas con destino en un local.

## 34. El nativo tras la 1.27.136 (dic 2026): interpolación de enteros y búsqueda en textos cortos

**Línea base** (banco políglota, mediana de 7, ms; binarios de la 1.27.136 oficial, Rust 1.100.1,
Go 1.23.1). El nativo empata o gana a Rust y a Go en siete de diez programas; pierde en tres:

| Programa | nativo | Rust | Go | nativo ÷ Rust |
|---|---|---|---|---|
| `fibrec` | 28.0 | 14.3 | 15.8 | 1.96× |
| `regex` | 54.7 | 27.0 | 72.5 | 2.03× (el Rust parsea a mano, sin motor) |
| `jsondeserialize` | 61.1 | 47.3 | 43.1 | 1.29× |

`fibrec` es el contador de profundidad (§27: medido, hecho y retirado; el rediseño sigue
pendiente). Este arco fue por `jsondeserialize`.

**Método.** El Rust que emite `ray --emit-rust` se compila en un proyecto Cargo aparte con el
mismo perfil que `--release` (opt 3, LTO, una unidad) contra `crates/ray-runtime`: reproduce el
binario real (61 ms) y deja editar el código generado a mano para probar una idea en un minuto.
La traza paso a paso con lldb reparte las instrucciones por función.

**Dónde estaba el tiempo** (instrucciones de una vuelta de `jsondeserialize`):

- `StrSearcher::new`, 15 %: `index_of` con una aguja de varios bytes llamaba a `str::find`, que
  monta un buscador de dos vías en cada llamada. Para una línea de 45 bytes es casi todo
  preparación.
- El formateo de la interpolación, ~21 %: `write!` de `{}` sobre un `i64` entra en
  `core::fmt::write` y en `Formatter::pad_integral` por cada operando.
- Los `clone` de `Rc` redundantes sobre locales pasados por referencia: quitarlos a mano dio
  un 4 %. No se tocó.

**Lo que se hizo**, las dos cosas en el código generado, sin `unsafe`:

1. `__ray_index_of` barre por bytes cuando el texto mide hasta 256 bytes. Una coincidencia por
   bytes de UTF-8 válido cae en frontera de carácter, así que vale fuera de ASCII; el índice se
   convierte a caracteres al final, como antes.
2. Una concatenación o interpolación con algún `int` se emite tramo a tramo: el texto y los
   strings con `push_str`, los enteros con `__ray_push_int`, y solo lo demás (float, bool, char,
   uint) con `write!`. Sin ningún `int` queda el `write!` único de siempre.

`__ray_push_int`, medido en el arnés sobre `jsondeserialize`: con `str::from_utf8` sobre el
buffer de dígitos 48 ms (la validación no deja inlinear); con `from_utf8_unchecked` 42.5; con
un `push` por dígito 46; **de dos en dos dígitos desde una tabla `"000102…99"`, 41.5**, sin
`unsafe`. Se queda la tabla.

**Medición** (mediana de 9, ms; instrucciones retiradas en millones):

| Programa | antes | ahora | Cambio | instr. antes → ahora | Rust | Go |
|---|---|---|---|---|---|---|
| `jsonserialize` | 27.7 | 14.0 | −49 % | 492 → 287 | 27.5 | 26.4 |
| `jsondeserialize` | 64.1 | 42.2 | −34 % | 1387 → 951 | 49.9 | 44.8 |
| `logparse` | 18.9 | 14.4 | −24 % | 392 → 296 | 29.3 | 22.4 |
| `regex` | 57.6 | 50.7 | −12 % | 1146 → 1000 | 26.6 | 75.7 |
| `wordcount` | 35.0 | 32.5 | −7 % | 712 → 675 | 60.9 | 44.7 |

`loopsum`, `fibrec`, `treealloc`, `sortnums` y `matrixmul` no cambian (mismas instrucciones).
La memoria pico no cambia en ninguno. `jsondeserialize` pasa de perder con Rust y Go a ganarles;
`jsonserialize` queda al doble de rápido que ambos.

**Lo que queda del nativo**, por orden de lo medido: el contador de profundidad de `fibrec`
(el 1,96× entero; §27 tiene el diseño para reintentarlo); los `clone` de `Rc` redundantes (4 %
en este programa); `__ray_last_index_of` con aguja de varios bytes, que sigue por `rfind`; la VM
tiene sus propios `index_of` e interpolación y no se ha medido si les pasa lo mismo.

**Caminos nunca medidos en el nativo, medidos ahora** (16 dic 2026; mismo arnés, los diez
programas salvo donde se dice; mediana de 9):

| Camino | Resultado |
|---|---|
| `panic = "abort"` (se había descartado por diseño, sin medir) | sin cambio en nueve; `matrixmul` 5.8 → 4.6 ms (137 → 50 M de instrucciones: sin aristas de desenrollado el bucle vectoriza mejor) |
| `-C target-cpu=native` sobre `--release` | sin cambio o hasta +8 % (`wordcount`) |
| LTO `thin` con 16 unidades en vez de `fat` con una | entre +3 % y +12 % (peor) |
| PGO por programa, entrenado con el propio programa (el mejor caso) | `fibrec`, `treealloc`, `sortnums` sin cambio; `wordcount` −11 %, `jsondeserialize` −15 %, `regex` −16 % |
| Quitar los `clone` de `Rc` redundantes (a mano, `jsondeserialize`) | −4 % |

Ninguno de los perfiles de compilación justifica cambiar el `--release` de hoy. El PGO rinde
en los programas de cadenas, pero pide un flujo de usuario (compilar, entrenar, recompilar).

**El prólogo de llamada, otra vez** (`fib(34)` en el arnés, mediana de 5, ms):

| Prólogo | ms |
|---|---|
| hoy: contador de profundidad en memoria (M295/M430) | 29.0 |
| ninguno (el techo) | 17.6 |
| solo lectura: la dirección de un local contra un límite en un `static` | 18.0 |
| solo lectura: lo mismo con el límite en un `thread_local` | 18.0 |

Comparar la dirección de la pila con un límite no escribe en memoria y cuesta lo que no
comprobar nada: es el techo de §27 (17,3) sin pasar la profundidad como parámetro ni publicarla
en cada sitio de llamada, que fue lo que hizo retirar M452. Lo que cambia es el contrato: el
corte deja de ser a un número exacto de marcos (hoy el nativo corta en el mismo marco que la
VM, y `tests/native_depth_cli.rs` lo asevera) y pasa a ser por bytes de pila.

**DESCARTADO (16 dic 2026, decisión del usuario): rompe la paridad con la VM.** Un programa
que recurre a una profundidad dada tiene que dar el mismo veredicto en los dos motores, y
con el corte por bytes la profundidad dependería del tamaño de los marcos de cada función.
Solo se midió el coste de la comprobación (con un límite que nunca dispara); no se llegó a
implementar el corte. Para `fibrec` queda el rediseño de §27, que conserva el marco exacto.

## 35. El nativo: clones de `Rc` que solo se prestan, y `sort_by` (dic 2026)

**La pregunta.** Leer un local de heap en el código generado lo clona (`x.clone()`: un
incremento y un decremento del contador). ¿Cuánto cuesta ese tráfico, y dónde?

**Medir antes.** Un filtro mecánico sobre el Rust emitido quitó los `clone` cuyo resultado solo
se presta (`&x.clone()`, `&*x.clone()`, `&(x.clone())`) y se compiló en el arnés:

- Banco políglota: solo `jsondeserialize` los tiene en su camino caliente (15 por vuelta):
  41.9 → 38.5 ms. Los otros nueve, sin cambio.
- Suite de sondeo (14 programas): ninguno cambia. Ese patrón casi no aparece fuera de los
  helpers de cadenas.

Lo que sí apareció al mirar el sondeo: `sort_by` en el nativo era el merge del prelude
TRANSPILADO — cada elemento movido pasa por un `borrow()`, un `clone` y un `borrow_mut().push`.
Tres variantes sobre `sortst` (300 000 filas, dos ordenaciones; mediana de 5, ms):

| Variante | ms |
|---|---|
| el merge del prelude transpilado (hoy) | 158 |
| el mismo merge escrito en Rust sobre `Vec<T>` | 139 |
| el merge sobre índices `u32`, armando el resultado una vez | 152 (peor: la indirección) |
| índices + el comparador comparando los campos string por referencia | 144 |

**Lo que se hizo.**

1. `emit_borrowed`: un local de tipo `string` que se presta a `index_of`, `last_index_of`,
   `substring` o `len` va como `&x`, sin clonar. Solo si los operandos que se evalúan DESPUÉS en
   la misma llamada no pueden reasignarlo (literales, identificadores y aritmética sobre ellos):
   `index_of(s, { s = otro; aguja })` sigue clonando, y la prueba lo cubre.
2. El `sort_by` del prelude se emite en el nativo como una llamada a `__ray_merge_sort_by`: el
   MISMO merge ascendente (anchos 1, 2, 4…; en cada mezcla se pregunta `less(derecha,
   izquierda)`), así que las comparaciones ocurren en el mismo orden y el resultado es el de la
   VM con cualquier comparador, también uno que no sea un orden estricto (`<=`, o uno
   inconsistente). No se usó el `sort_by` de Rust: con un comparador así daría otro orden, o
   abortaría. `sort_by_key` pasa por él.

**Medición** (binarios reales, mediana de 9 y de 7, ms):

| Programa | antes | ahora | Cambio | instr. (M) | Go |
|---|---|---|---|---|---|
| `sortst` | 168.8 | 146.6 | −13 % | 2068 → 1563 | 130.0 |
| `jsondeserialize` | 42.5 | 41.3 | −3 % | 951 → 907 | 45.7 |

`sortst` baja además de 48.4 a 44.0 MB de pico. `regex`, `wordcount`, `logparse` y
`jsonserialize` no cambian.

**Lo que queda.** En `sortst` el resto es el comparador: llega como `Rc<dyn Fn(T, T)>` con los
dos elementos por valor (dos `clone` por comparación) y cada lectura de campo string clona el
`Rc` solo para compararlo (−5 % medido a mano comparando por referencia). El tráfico de
contadores en general no es un coste repartido: está concentrado en sitios como estos.

## 36. El nativo contra Go en el sondeo, y la caché de pilas de fibra (dic 2026)

**Dónde está el nativo contra Go** (suite de sondeo, mediana de 7, ms): gana en `mapstruct`
(15.8 contra 63.4), `strbuild` (10.8 / 30.7), `hof` (25.7 / 38.3) y `strappend` (141 / 198);
empata en `bytesum`, `mandel` y `traits`; pierde por poco en `structs` (4.75 / 3.29), `strscan`
(7.95 / 5.83), `queens` (7.38 / 5.71), `grid` (11.2 / 9.0), `sortst`, `enums` y `results`; y
pierde por mucho en `chan`: 255 contra 52.

**`chan` por partes** (canal acotado de 64 con un millón de envíos; después 100 000 `spawn` +
`join` en tandas de 1000), en ms:

| | canal | spawn + join |
|---|---|---|
| Go | 26–30 | 19 |
| nativo, workers por defecto (11) | 125 | 125 |
| nativo, `RAYLANG_THREADS=2` | 123 | 44 |
| nativo, `RAYLANG_THREADS=1` | 23 | 257 |

Son dos problemas distintos. Con un worker el canal ya gana a Go; lo que cuesta es cruzar de
worker. Y `spawn` + `join` no escala ni hacia arriba ni hacia abajo.

**`spawn` + `join`, un worker.** Las 1000 fibras de cada tanda están vivas a la vez y la caché
de pilas guarda 256: las otras 744 se mapean y se sueltan en cada tanda. Con
`RAYLANG_STACK_CACHE=1024`, 257 → 27 ms, con el mismo pico de memoria (20 MB: son las 1000 pilas
vivas). El default no se tocó: subirlo retiene hasta cuatro veces más pilas después de una
ráfaga. Queda como mando documentado.

**`spawn` + `join`, varios workers.** `sample` sobre 2 M de `spawn` + `join`: todo el tiempo en
`__psynch_mutexwait` salía de `recycle_stack` y `take_stack`. La caché de pilas era UN `Mutex`
global: el que lanza saca una pila por fibra y cada worker que termina una devuelve la suya.

**Lo que se hizo.** Delante de la global, una caché por hilo (`LOCAL_STACKS`): cada worker toma y
deja en la suya sin cerrojo y solo va a la global por lotes, cuando la suya se vacía o cuando
pasa de `2 × STACK_BATCH`. El tamaño del lote, medido en `chan` (mediana de 9):

| Lote | ms | MB pico |
|---|---|---|
| sin caché por hilo | 255.4 | 5.4 |
| 4 | 194.0 | 6.8 |
| 8 | 186.5 | 8.0 |
| 16 | 185.6 | 10.4 |
| 32 | 187.0 | 15.2 |

Con 8 está toda la ganancia y la memoria sube 2,6 MB (hasta 16 pilas retenidas por worker). Se
queda en 8. `chan` baja un 27 %; la fase de `spawn` + `join`, de 111 a 55 ms. Los otros bancos de
concurrencia (`task_churn`, `chan_churn`, `actor_ask`, `actor_shard`, `send_heavy`, `parallel`)
no empeoran; `actor_shard` 1100 → 1040 ms.

**Lo que queda.** El canal entre workers: 125 ms contra 23 en el mismo worker. Es el relevo
entre dos hilos que se duermen y se despiertan, ya estudiado (§26) y sin camino barato: pide
otra cola o entrega por lotes. Y `spawn` + `join` sigue a 2,9× de Go con los workers por defecto.

## 37. El nativo: un préstamo por struct y por vuelta en `for p in xs` (dic 2026)

**El caso.** `structs` del sondeo (1000 partículas, 3000 pasos; cada paso lee y escribe cuatro
campos por partícula): 4.0 ms contra 2.6 de Go, con 145 M de instrucciones contra 84. El cuerpo
emitido pedía un préstamo del `RefCell` por CADA lectura o escritura de campo (unas diez por
partícula) y clonaba el `Rc` del elemento en cada vuelta.

**Medir antes**, a mano sobre el Rust emitido (mediana de 7, ms):

| Variante | ms |
|---|---|
| hoy | 3.9 |
| el elemento prestado del arreglo, sin clonar su `Rc` | 4.2 (sin ganancia sola) |
| + UN `borrow_mut` del struct para todo el cuerpo | 2.3 |

La primera versión que se llevó al transpilador hacía solo la segunda mitad (la guarda del
struct, clonando todavía el elemento) y el binario real no mejoró: 3.9 → 4.8. Hacen falta las
dos cosas juntas; es la lección de no implementar la mitad de lo medido.

**Lo que se hizo.** En `for p in xs` sobre un arreglo de structs, si el cuerpo solo toca los
campos de `p` y escalares (`struct_guard_mode`), el arreglo se presta para todo el bucle y cada
struct una vez para todo el cuerpo (`borrow_mut` si escribe algún campo, `borrow` si solo lee);
las lecturas y escrituras de `p.campo` van por esa guarda. «Solo toca» es estricto, porque con
el struct prestado cualquier otro camino hacia él sería un préstamo doble en ejecución: nada de
llamadas, índices, closures, `match` ni bucles dentro; `p` aparece únicamente como `p.campo`; y
no se lee ni escribe el campo de ningún otro objeto (podría ser el mismo struct con otro
nombre). Todo lo demás sigue por el camino de siempre. El mismo struct repetido en el arreglo
no es problema: la guarda se suelta al final de cada vuelta.

**Medición** (binario real, mediana de 9): `structs` 4.08 → 2.91 ms, 145 → 85 M de
instrucciones (Go: 2.62 ms, 84 M). El resto del sondeo y del banco, sin cambio.

**Lo que queda.** La misma idea fuera del `for`: el cuerpo de una función que recibe un struct y
solo toca sus campos, y los `while` con índice (`let p = ps[i]`). Sin medir.

## 38. El nativo: `for c in s.chars()`, y `strscan`, `grid`, `enums` y `queens` contra Go (dic 2026)

Los cuatro programas del sondeo donde Go ganaba por poco, uno por uno. La columna que manda es
la de instrucciones retiradas: la máquina estaba cargada y los tiempos bailan.

**`strscan`** (recorrer 40 000 veces una línea de 104 caracteres): 178 M de instrucciones contra
121 de Go. `for c in line.chars()` materializaba el `[char]` en cada vuelta exterior (un
`Vec<char>` dentro de un `Rc<RefCell>`) y lo recorría por índice con un préstamo por elemento.
Ahora, con la llamada a `chars()` en el propio `for`, itera los caracteres del string directo;
el string se liga a un temporal antes, así que el bucle ve el de la entrada aunque el cuerpo lo
reasigne, igual que antes. 178 → 85 M de instrucciones; 7.40 → 3.35 ms en reposo (Go 5.00).

**`enums`** (un intérprete de pila con `match` sobre un enum): 167 M contra 92. `xs.pop()` y
`xs.len()` clonaban el `Rc` del arreglo antes de pedir el préstamo. `emit_borrowed` cubre ahora
también el receptor arreglo: 167 → 151 M (−10 %), unos 0.3 ms. Lo que queda es un préstamo
de `RefCell` por cada `push`/`pop` de la pila; Go no tiene equivalente.

**`grid`** (criba y programación dinámica sobre `[[int]]`): MISMAS instrucciones que Go (183 M
contra 181–214 según la corrida) con los préstamos ya izados (M451). La diferencia de tiempo
(11 contra 9 ms) no está en el código generado; no se encontró palanca.

**`queens`** (vuelta atrás con tres `[bool]`): no clonar el `Rc` del arreglo en cada `x[i] = v`
baja las instrucciones un 8 % y el tiempo nada (7.0 ms en ambos; Go 5.3). No se implementó. Lo
que queda es la recursión (el contador de profundidad) y un préstamo por lectura.

**Medición final del sondeo** (instrucciones retiradas, millones; antes → ahora, y Go):
`strscan` 178 → 85 (121), `structs` 145 → 85 (84), `enums` 167 → 151 (92); el resto, igual. El
banco políglota no cambia.


## 39. El nativo, medido de nuevo contra Rust y Go: el trozo de `split` prestado y el canal que solo despierta a quien espera (dic 2026)

Medición nueva del banco políglota (`benchmarks/poly`) y del sondeo, con la 1.27.140, en un Mac
cargado (por eso mandan las instrucciones retiradas). Tiempos en ms, mediana:

| Programa | raylang | Rust | Go |
|---|---|---|---|
| loopsum | 34,9 | 44,2 | 36,4 |
| matrixmul | 10,3 | 9,6 | 12,4 |
| sortnums | 24,9 | 22,1 | 71,8 |
| jsonserialize | 20,2 | 16,7 | 23,3 |
| wordcount | 40,4 | 21,2 | 40,9 |
| regex | 58,2 | 27,6 | 67,3 |
| logparse | 18,9 | 10,1 | 15,2 |
| treealloc | 28,4 | 17,8 | 21,3 |
| fibrec | 45,9 | 19,5 | 21,2 |
| jsondeserialize | 49,7 | 33,5 | 24,5 |

**Método.** Antes de tocar el transpilador, cada idea se midió a mano sobre el Rust emitido
(`ray --emit-rust`, compilado con el perfil de release contra `crates/ray-runtime`): si el techo
no compensa, no se implementa. `RAY_EMIT_FIBERS=1` hace que `--emit-rust` emita la variante con
fibras, la del build por defecto; sin ella emitía la de hilos y el arnés no reproducía los
binarios reales en los programas concurrentes.

**Implementado.**

- **El trozo de un `split` que solo es clave de `add_to` se presta.** `for w in s.split(sep)`
  creaba un `Rc<str>` por vuelta aunque el cuerpo solo usara `w` como clave de `m.add_to(w, d)`.
  Ahora la variable es un `&str` del string partido y el mapa se consulta antes de insertar: el
  `Rc<str>` solo se crea para una clave nueva. La condición es estricta (todas las apariciones de
  la variable son la clave de un `add_to` sobre un mapa de clave string; sin closures, `match`,
  `for` anidados ni `let` homónimos): cualquier otro uso se queda en el camino de siempre.
  `wordcount` 38,0 → 22,8 ms, 677 → 401 M de instrucciones (Rust 20,9; Go 40,2).
- **El canal solo despierta si hay alguien esperando.** `send` y `recv` llamaban a `wake_all` en
  cada mensaje, y eso toma el cerrojo de la lista de esperas aunque esté vacía. `rwait` cuenta
  los receptores aparcados y `senders` los emisores en curso, bajo el mutex del canal que ya se
  tiene. 3 M de mensajes en un worker: 1785 → 1034 M de instrucciones, 80 → 50 ms.
  `actor_shard` 1074 → 880 ms; `actor_ask` 136 → 132.

Los 25 programas (políglota y sondeo) dan la misma salida que con la 1.27.140 y ninguno empeora.

**Medido a mano y sin implementar** (el techo de cada vía, para decidir después):

| Vía | Resultado | Coste |
|---|---|---|
| Profundidad de llamada como parámetro, no como contador en memoria | `fibrec` 33,9 → 22,7 ms (708 → 367 M); `treealloc` 26,9 → 22,9 | Solo para funciones cuyas llamadas son todas directas a otras del mismo conjunto; el resto conserva el contador, así la cuenta de marcos sigue siendo exacta (§27, §34) |
| Sin clonar el escrutinio de `match` ni el `Rc` de un parámetro que solo se lee | `treealloc` → 22,6 ms; con la anterior, 19,1 (Go 19,6) | Análisis de escape |
| Celda sin bandera de préstamo (`UnsafeCell` en vez de `RefCell`) | `queens` −10 %, `enums` −9 %, `traits` −10 %, `sortst` −5 % | `unsafe` y se pierde el pánico «already borrowed»: no se recomienda |
| Strings ASCII conocidos (atajo en el acceso por índice de carácter) | `jsondeserialize` 45,8 → 34,1 ms, las instrucciones de Rust | Inferencia estática, o una bandera en la cabecera del string |
| Trozos prestados con más usos que `add_to` (comparar, `parse_int`) | `logparse` 17,7 → 12,5 ms (Go 14,0) | Ampliar el análisis de arriba |

No se miró `regex` (2× Rust; va por la librería del runtime), ni lo que queda de `traits` y del
comparador de `sortst`.

## 40. El nativo: concurrencia entre workers — canales, `join` y pilas de fibra (dic 2026)

El sondeo de §39 dejó la concurrencia como la mayor distancia con Go: 3 M de mensajes por un
canal acotado entre dos fibras, 424 ms contra 94; 300 000 `spawn` + `join`, 168 contra 63. En
un solo worker el mismo canal tarda 50 ms: el coste está en cruzar de hilo, no en el canal.

**Lo que no se puede hacer.** Go resuelve el caso moviendo la goroutine despertada al hilo de
quien la despierta. Aquí una fibra arrancada no cambia de worker jamás (es corrección: LLVM
cachea direcciones de thread-locals a través del cambio de contexto, ver el doc de `fibers.rs`).
Todo lo de esta sección actúa ANTES de que la fibra arranque, o abarata el cruce.

**1. Una fibra no toma pila hasta que arranca.** Lanzada y sin arrancar es solo su clausura; la
corrutina y su pila se crean en el worker que la reanuda por primera vez. Mil `spawn` seguidos
ya no piden mil pilas a la vez (la caché es de 256). 300 000 `spawn` + `join` con un worker:
0,81 → 0,07 s y 19,9 → 3,4 MB.

**2. El cerrojo del canal reintenta antes de bloquear.** El perfil de un productor/consumidor
daba el 40 % del tiempo activo en `__psynch_mutexwait` + `mutexdrop`: el `Mutex` de std en macOS
manda al núcleo a quien lo encuentra tomado, por una sección crítica de ~20 ns. Ahora se
reintenta con espera creciente (1, 2, 4… 32 pausas). Seguido y no espaciado es peor: quien
reintenta le quita la línea de caché a quien tiene el cerrojo (64 intentos seguidos: +31 % en
`chan`). El despertar se hace ya sin el cerrojo del canal.

**3. Giro adaptativo antes de aparcar.** El receptor que encuentra el canal vacío gira ~1 µs
soltando el cerrojo. Ayuda a pedir/responder (`actor_ask` −32 %) y PERJUDICA a un flujo continuo
(+40 %: aparcado, el receptor despierta con un lote; girando, se lleva los mensajes de uno en
uno peleando el cerrojo). El canal lo aprende: un despertar que encuentra más de un mensaje
apaga el giro 63 esperas, y 1 de cada 16 aparca sin girar para sondearlo. Solo gira si en la
cola del worker no espera nadie. `RAYLANG_CHAN_SPIN=0` lo apaga.

**4. El relevo de `join`** (Cilk, ForkJoin). Quien va a esperar a una fibra que aún no arrancó
se la trae a su cola: la hija corre en el worker de la madre en cuanto esta aparca y la
despierta sin salir del hilo. Solo si la cola propia está vacía: sin esa condición, con cuatro
tareas de CPU en cuatro núcleos la madre se traía una teniendo ya otra en cola y dejaba un
worker ocioso (`parallel` 33 → 63 ms en Linux).

**5. Sin cerrojos por fibra cuando nadie espera.** `wake_all` no toma el cerrojo de una lista de
esperas sin registrados (contador + generación, protocolo de Dekker), y la celda de fin de una
fibra es un `OnceLock`: su `Mutex` y su `Condvar` solo se tocan si alguien usa el `JoinHandle`.
En macOS cada `Mutex` de std se crea en su primer `lock`; eran cuatro por tarea.

**Medición** (ms, mediana de 5, rondas intercaladas; macOS = M3 Pro cargado, Linux = VM arm64
de 4 núcleos sin carga):

| Banco | macOS antes | macOS ahora | Linux antes | Linux ahora |
|---|---|---|---|---|
| canal productor/consumidor, 3 M | 407 | 250 | 790 | 290 |
| `chan` (sondeo) | 188 | 147 | 322 | 146 |
| `actor_ask` | 128 | 86 | 300 | 130 |
| `actor_shard` | ~1000 | ~500 | 212 | 187 |
| `task_churn` (20 000 `spawn` + `join`) | 32 | 15 | 340 | 29 |
| 300 000 `spawn`, luego `join` | 176 | ~155 | 115 | 103 |
| ídem con un worker | 810 | 70 | 950 | 118 |
| `parallel`, `send_heavy`, `chan_churn` | = | = | = | = |

Las columnas de Linux son anteriores al punto 5. El punto 5 se midió aparte contra el paso
anterior (ráfaga 157 → 138 ms, canal 265 → 250), y las dos últimas filas de macOS lo llevan
aplicado en proporción. Go hace el canal en 94 ms y la ráfaga de `spawn` en 63 (macOS):
quedamos a 2,7× y ~2,5×.

**Validación con aplicaciones** (Mac mini M4, todo en la misma máquina, tres rondas):

- **raykv** (`redis-benchmark`, 50 conexiones, sin AOF): sin pipelining, igual (~200 k/s, manda
  el cliente). Con `-P 16`: SET 2,14 → 2,21 M/s (+3,5 %), GET 2,42 → 2,56 M/s (+5,5 %).
- **raylb** (su banco, bucle cerrado, 64 conexiones, 3 backends): caudal 101,4 → 99,0 k req/s
  (−2,4 %); p99 igual (5,7 ms) y p99.9 17,4 → 14,9 ms. Con registro de accesos: 97,9 → 95,4 k y
  p99 4,2 → 5,0 ms. A ritmo fijo (2000 req/s) las latencias no cambian. La bisección por commit
  no da un culpable: cada paso resta menos de un 1 %, dentro del ruido de una ronda. Queda
  anotado como coste conocido; el reparto p2c entre backends también cambia (uno recibe menos),
  lo que apunta a competencia por CPU en la misma máquina más que a un camino más lento.

- **raylb a ritmo fijo** (misma máquina, por debajo de la saturación; CPU de raylb en 12 s de
  carga, mediana de 3 rondas): a 20 k req/s 22,6 → 23,0 s; a 50 k, 32,2 → 33,1 s; a 80 k,
  52,4 → 52,0 s. El coste por petición es el mismo dentro de ±3 %, y p50/p90 no cambian. El p99
  a 50 k oscila entre 3 y 7,5 ms en las dos versiones (cuatro rondas más, también con
  `RAYLANG_CHAN_SPIN=0`): sin diferencia medible. La pérdida de caudal solo aparece con la
  máquina saturada en bucle cerrado.
- Con el generador en otra máquina no se pudo medir: el enlace disponible era Wi-Fi y satura a
  3–4 k req/s. Queda pendiente repetirlo con el enlace Thunderbolt.

**Descartado.**

- Colocar por defecto la hija en el worker de la madre. Tubería de dos etapas con trabajo W por
  mensaje en cada punta, `spawn` contra `spawn_local`: con W ≈ 0–50 ns gana el mismo worker
  (46 → 9 ms); desde ~150 ns gana repartir (149 → 86 ms, y 2× con W ≈ 1,8 µs). Ningún default
  acierta en los dos casos y la fibra no se puede mover después: `spawn_local` sigue siendo la
  elección explícita.
- Despertar al emisor solo cuando el búfer baja a la mitad; cambiar `RAYLANG_SPIN_US` o el modo
  del reactor: sin efecto en el canal.
- Giro en el emisor que encuentra el canal lleno: se retiró junto con el giro no adaptativo del
  receptor (la variante con ambos daba +40 % en flujo); no se midió por separado.

**Lo que queda.** La ráfaga de `spawn` con varios workers: el hilo que lanza es el cuello (cada
tarea cruza de hilo dos veces y sus objetos se liberan en otro hilo), y los workers ociosos
giran cediendo el hilo (`swtch_pri` domina el perfil en CPU, no en tiempo). Robar fibras SIN
arrancar es legal y sería el siguiente paso, con el riesgo de apilar en un worker las fibras de
vida larga que arrancan y aparcan enseguida.
