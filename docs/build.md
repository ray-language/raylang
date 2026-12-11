# Guía de construcción del binario

Todas las formas de construir `ray`/`raylang`, de la release normal al binario slim
para contenedores, y cómo combinar cada una con PGO (`tools/pgo.sh`). El contexto de
las decisiones está en [IDEAS.md](../IDEAS.md): PGO y features slim.

> Recuerda: `source "$HOME/.cargo/env"` antes de cualquier `cargo` (PATH).

## 1. Builds base

| Build | Comando | Resultado |
|---|---|---|
| Desarrollo | `cargo build` | `target/debug/{ray,raylang}` |
| Release normal | `cargo build --release` | `target/release/{ray,raylang}` (~6,1 MB) |
| Release PGO | `sh tools/pgo.sh` | el mismo `target/release`, optimizado por perfil |

El perfil release ya lleva `strip = "symbols"` (Cargo.toml): los símbolos se quitan
siempre, no hace falta `strip` manual. `make install` **copia** `target/release/{ray,raylang}` a
`~/.local/bin` (antes los enlazaba: cada compilación pisaba el binario instalado y `ray upgrade`,
que resuelve enlaces, habría escrito dentro de `target/`). Lo instalado es una foto; para probar
el árbol de trabajo, llama a `target/release/ray` por su ruta.

## 2. Features de compilación

Trece features, todas activas por defecto (el binario normal es idéntico a siempre).
Cada una se puede excluir para adelgazar el binario o reducir superficie de ataque;
un programa que use la capacidad excluida recibe un **error claro como valor** (nunca
un fallo silencioso) y el checker acepta el programa igual (la tabla BUILTINS se
registra siempre).

| Feature | Qué trae | Sin ella |
|---|---|---|
| `interp` | el intérprete de árbol (`--interp`, oráculo de desarrollo) | solo la VM (el motor de producto); `--interp` no disponible |
| `sqlite` | rusqlite `bundled` (el C de SQLite embebido) | `db/sqlite` → `Err` claro en `connect` |
| `net-tls` | rustls+ring+webpki: https/wss + sha/hmac/ed25519/chacha | TLS falible → `Err`-valor; cripto infalible → aborta con error claro; `ray registry publish --sign`/`ray registry verify` no disponibles (fail-closed, explícito). El hash del lockfile NO depende de esto (`src/sha256.rs` es Rust puro) |
| `ffi` | `libloading`: carga de librerías nativas (`extern fn`) | propiedad "no puede cargar código nativo" (contenedores endurecidos); llamar un `extern fn` → error de ejecución claro |
| `regex` | el crate `regex` vía `ray-runtime`: la VM despacha las `run_*` de `std/regex` al motor nativo (R7; mismo borde y dialecto que el binario transpilado, R5) | `std/regex` funciona IGUAL (misma salida): la Pike VM raylang se interpreta tal cual — más lenta (~30×), sin pérdida de capacidad. `RAYLANG_REGEX_PIKE=1` fuerza este camino aun con la feature |
| `watch` | `fs.watch` por eventos del kernel (crate `notify` vía `ray-runtime`) | `fs.watch` → `Err` claro |
| `unicode` | normalización NFC/NFD/NFKC/NFKD de `std/text` (unicode-normalization) | el builtin → `Err` claro |
| `audio` | salida PCM de `std/audio` (backends a mano, cero crates) | `std/audio` → `Err` claro |
| `ui` | ventana + webview de `std/ui` | `std/ui` → `Err` claro |
| `bigint` | `std/bigint` (num-bigint) | → `Err` claro |
| `charset` | `std/charset` (encoding_rs, tablas WHATWG) | → `Err` claro |
| `deflate` | DEFLATE/INFLATE de producción (miniz_oxide) | `std/deflate`/`std/inflate` caen a su algoritmo en raylang (mismo resultado, más lento) |
| `keychain` | el llavero del sistema (`std/keychain`, backends a mano) | → `Err` claro |
| `qr` | `std/qr` (qrcode) | → `Err` claro |

### Combos medidos (M3 Pro, jul 2026)

| Combo | Comando | Tamaño |
|---|---|---|
| Default | `cargo build --release` | 6,1 MB |
| Sin SQLite | `cargo build --release --no-default-features --features interp,net-tls,ffi,regex` | 4,4 MB (−28%; medido antes de la feature `regex`) |
| **Slim total** | `cargo build --release --no-default-features --features interp` | **2,9 MB (−53%)** |
| Slim sin oráculo | `cargo build --release --no-default-features` | el mínimo; solo VM |

El CI ya ejercita `--no-default-features` (guardia anti-bitrot del build slim).

## 3. PGO (`tools/pgo.sh`)

Tres pasos: build instrumentado → entrenamiento (banco + strings/iter + parser
auto-alojado + concurrencia) → build final con el perfil, en `target/release`.
Requiere `rustup component add llvm-tools`.

```sh
sh tools/pgo.sh                      # release default + PGO
sh tools/pgo.sh --slim               # slim total (interp solo) + PGO
sh tools/pgo.sh --features "interp,net-tls"   # combo a medida + PGO
```

El set de features se aplica a los DOS builds (instrumentado y final), así el perfil
casa función a función. Las cargas de entrenamiento no usan TLS/SQLite/FFI → valen
para cualquier combo.

**Qué esperar (medido, jul 2026)**: el binario PGO da tiempos estables
(fib(35) ~1,59 s en el M3 Pro). El delta contra el build plano **depende del layout
que le tocó al plano ese día**: se midió −5 a −10% en el cierre de la ronda 2 y ~0-4%
tras el renombrado ES→EN (un cambio masivo de símbolos rebaraja las codegen units y el
layout por defecto cayó casi óptimo por azar). La métrica estable es el **tiempo
absoluto del binario PGO**, no el % relativo; PGO es la *garantía* del layout bueno
para cortar releases. Medición: `python3 benchmarks/measure.py "etiqueta"` (mejor de 15).

**Gotcha de caché**: cambiar `RUSTFLAGS` (lo que hace el paso 3) invalida la caché de
`target/release` → el siguiente `cargo build --release` a secas recompila entero, y
viceversa. El script es para cortar releases; el ciclo de desarrollo sigue con cargo
a secas.

## 4. Flags extra de adelgazamiento (opcionales)

No están en el perfil por defecto (alargan la compilación o tienen trade-offs). Se
activan por variable de entorno, sin tocar Cargo.toml, y **componen con `pgo.sh`**
(el script hereda el entorno):

```sh
# LTO fat + 1 codegen unit: mejor inlining cruzado y algo menos de binario.
# Compilación notablemente más lenta; candidato natural para el corte de release.
CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 sh tools/pgo.sh --slim

# panic=abort: quita el código de unwinding (~100-300 KB).
# El hook del ICE banner corre antes del abort. UNA excepción desde 1.27.132: con la feature
# `sqlite`, `sqlite.query_rows` captura (catch_unwind) el pánico de rusqlite ante un nombre de
# columna que no es UTF-8 y lo devuelve como `Err`; con panic=abort ese caso aborta el proceso.
# El build slim de abajo no lleva sqlite. Revalidar si otro subsistema captura panics.
CARGO_PROFILE_RELEASE_PANIC=abort cargo build --release --no-default-features --features interp
```

`opt-level = "z"` (optimizar por tamaño) **no se recomienda**: el producto es una VM
y el lazo de despacho paga la des-optimización; el ahorro de tamaño es menor que el
de las features slim.

## 5. wasm (playground)

`cargo build --release --target wasm32-unknown-unknown` — el `cdylib` exporta
`alloc`/`run`/`dealloc`. ring/rustls/rusqlite quedan fuera solos (dependencias
condicionadas por target); el playground embarca solo el lenguaje núcleo.

## 6. Compilar un PROGRAMA a binario nativo (`ray build --native`, arco P2.b)

Todo lo anterior construye la **toolchain** (el binario `ray`/`raylang`: la VM + el
resto). Distinto es compilar un **programa de usuario** a un ejecutable nativo:
`ray build --native prog.ray` **transpila el programa a Rust** y lo compila (vía un proyecto Cargo generado con `ray-runtime`;
`rustc` pelado solo con `--without mimalloc,ahash,fibers`) a un binario de código máquina (24–61× la VM, byte-idéntico; ver el capítulo del libro
*Compilación a binario nativo* y `docs/transpilador-nativo.md` para el diseño).

```sh
ray build --native prog.ray            # opt-level 2, portable (vía Cargo por defecto)
ray build --native prog.ray --release  # opt3+lto+cu1, portable a todo el target (1.27.66)
ray build --native prog.ray --release --cpu native  # + target-cpu=native (no portable)
ray build --native prog.ray --fast     # int wrapping (sin check de overflow; div/0 sí se chequea)
ray build --native prog.ray -o bin/app # nombre de salida
ray build --native prog.ray --target x86_64-unknown-linux-gnu   # cross-compile (H20)
```

**Cross-compilation** (`--target <triple>`). El triple se pasa tal cual a `rustc`/`cargo`;
el target debe estar instalado (`ray toolchain add-target <triple>`, que es `rustup target add`
sobre la toolchain que `ray` usa) y, para targets con
linker cruzado (p. ej. Linux desde macOS), el linker configurado (`~/.cargo/config.toml`).
`--release` no fija `target-cpu` (desde 1.27.66; antes añadía `native`, y en un runner de CI
virtualizado sin las extensiones de la base `ring` no compilaba — rayffi #216): `--cpu <nombre>` lo
pide explícitamente, también con `--target`.

**Crates de producción bajo demanda.** El código de TLS/cripto/SQLite vive en el crate
del workspace `crates/ray-runtime` (features `tls`/`crypto`/`sqlite`), del que dependen
**tanto la VM como el binario transpilado** → paridad por construcción. Si el programa
usa uno de esos subsistemas, `build --native` genera un proyecto Cargo temporal con
`ray-runtime` (fuentes incrustadas vía `include_str!`) + la feature detectada y compila
con `cargo`; solo si no toca ninguno **y** se excluyen mimalloc/aHash/fibras (`--without
mimalloc,ahash,fibers`) compila con `rustc` pelado (rápido, sin red). La caché
de target es compartida y **persistente** (`~/.ray/native-cache/`, H14): ring/rustls se
compilan una vez por máquina. Ahí también se persiste el **`Cargo.lock` resuelto**
(`ray-native.Cargo.lock`, H20): los builds siguientes de esta máquina fijan las mismas
versiones de deps (reproducibilidad por máquina; entre máquinas puede variar dentro de
los rangos declarados).
La caché está **acotada** (M437): los builds no son incrementales (`CARGO_INCREMENTAL=0`;
medido igual o más rápido, y sin 25–30 MB por programa en `incremental/`), y al final de
cada build se podan los programas sin usar en 7 días (máximo 32 por perfil; las deps del
runtime nunca). `RAY_NATIVE_CACHE` la reubica (la suite del repo la pone en
`target/ray-native-cache` vía `.cargo/config.toml`) y `ray clean [--dry-run]` la vacía.

**mimalloc por defecto (N1, jul 2026).** El binario transpilado enlaza **mimalloc** como
`#[global_allocator]` (feature `mimalloc` de `ray-runtime`, mismo crate/versión que usa el
binario `ray` desde P0.4). Sin él, el binario caía al malloc del sistema — lento en churn
de strings pequeños (macOS). Medido (bench políglota, `docs/bench-poliglota-optimizacion.md`):
wordcount/logparse **−40 %**, jsonserialize **−18 %**. Consecuencia: el build nativo por
defecto va por el **camino Cargo** (con la caché compartida, mimalloc se compila una vez por
máquina); `--without mimalloc,ahash,fibers` recupera el `rustc` pelado (sin Cargo/red).
`--without bigint` deja `std/bigint` devolviendo `Err` en vez de enlazar `num-bigint`.
`--without charset` deja `std/charset` devolviendo `Err` en vez de enlazar `encoding_rs`.
`--without keychain` deja `std/keychain` devolviendo `Err` (sin Security/libsecret/advapi32).
El aviso "N function(s) not supported in the native subset — emitted as stubs" es solo eso, un
aviso, en un build de desarrollo; en **`--release`** (y en todo `ray bundle`) es un **error** (65):
un binario de producción no lleva minas en runtime. `--no-stubs` fuerza el error también en dev
(útil en CI); `--allow-stubs` recupera los stubs en release.
Para enterarte antes de compilar: **`ray check --native`** da ese mismo aviso —función, motivo,
posición y, cuando lo hay, el rodeo— en milisegundos y sin `rustc`; en un proyecto cuyo
`ray.toml` declara `[native]`, `ray check` lo hace solo. Y si un stub llega a ejecutarse, el
error del binario repite el motivo y la posición.
`--without qr` deja `std/qr` devolviendo `Err` (sin el crate `qrcode`).
`--without deflate` deja `std/deflate`/`std/inflate` con su algoritmo en raylang (mismo
resultado descomprimido, otro stream comprimido, mucho más lento) en vez de enlazar `miniz_oxide`.

**Regex acelerado (R5, jul 2026).** Si el programa usa `std/regex`, el nativo enlaza el crate `regex` de Rust vía `ray-runtime` (feature detectada por uso): mismo comportamiento que la Pike VM de la librería (dialecto traducido, validación raylang) a velocidad de Rust — medido 570→71 ms en el bench regex, por delante de Go. `--without regex` recupera la Pike VM transpilada (raylang puro).

**aHash por defecto (N2, jul 2026).** Los `Map` del binario transpilado usan **aHash**
(feature `ahash` de `ray-runtime`) — el mismo hasher que el `MapStore` de la VM desde P0.1;
el `HashMap` std con SipHash es lento en claves string. Medido: wordcount **−8.5 %**
adicional sobre mimalloc (neutro donde el Map no domina). La resistencia a hash-flooding
se conserva (RandomState con RNG de runtime, como la VM).

**Fibras (jul 2026).** La concurrencia del binario nativo corre POR DEFECTO sobre el scheduler
M:N de fibras (`ray_runtime::fibers`: corrutinas corosensei + reactor kqueue/epoll) en vez de un
hilo de SO por tarea/conexión — medido en el banco web: techo +16 %, y 14 hilos / 8 MB donde el
modelo antiguo levantaba un hilo por conexión (docs/diseno-concurrencia-nativa.md §7-§8).
`--without fibers` recupera el hilo-por-tarea (y es necesario para la vía `rustc` pelada). En
Windows x86_64 el reactor es `WSAPoll`; en Windows ARM64 se apaga solo (corosensei no tiene
backend para esa arquitectura).

**Exclusión.** `--without crypto,tls,sqlite,regex,bigint,qr,deflate,keychain,unicode,charset,watch,audio,ui,process,mimalloc,ahash,fibers` (la lista completa, la misma de `ray build --help` y de la fila `--without` de REFERENCE) — para los subsistemas de uso
(crypto/tls/sqlite) fuerza el *stub* que panica; `mimalloc`/`ahash` vuelven al malloc del
sistema / al HashMap std (→ con todo excluido, vía rápida `rustc`); `[native] without =
[...]` en el `ray.toml` fija la política estable del proyecto (la CLI se une a ella). Para
builds herméticos/cross-compile/policy.

**Empaquetado.** `ray bundle` compone este build (`--native --release` + embed) y lo
deja en el formato del SO: `.app` en macOS, directorio + `.desktop` en Linux, directorio + `.exe`
(icono, VERSIONINFO, sin consola) + `.lnk` en Windows. Ver REFERENCE §14.

**Assets embebidos.** `[native] embed = ["assets"]` en el `ray.toml` (o `--embed dirs`
ad-hoc) hornea los directorios dados DENTRO del binario (`include_bytes!`): `std/embed` los lee
por clave ("assets/app.css") con el mismo espacio de nombres que en `ray run` (donde se leen en
vivo del disco). Un dir configurado que no existe aborta el build (exit 64, nombrando el
origen). No es un subsistema de ray-runtime: `embed` no añade features ni fuerza por sí solo la vía
Cargo.

### 6.c Toolchain autocontenida: un equipo sin Rust

`ray build --native` necesita `cargo` (vía Cargo, la común) o `rustc` (vía pelada). En un equipo
recién instalado no hay ninguno. Tres piezas lo resuelven sin que el usuario instale Rust a mano:

- **Resolución** (`src/toolchain.rs`): `cargo`/`rustc` se buscan en orden `RAY_CARGO`/`RAY_RUSTC`
  → `PATH` → toolchain privada `~/.ray/toolchain` (`RAY_TOOLCHAIN_HOME` la mueve). El Rust del
  usuario, si existe, siempre gana. Si falta, el error nombra las tres fuentes y sugiere `ray
  toolchain install` (y, cuando solo faltan las features siempre-on, la vía `--without`).
- **`ray toolchain install [--rust <canal>] [--targets ios,android,<triple>…] [--force] [--no-vendor]`**: descarga `rustup-init`
  del canal oficial (`sh.rustup.rs` / `win.rustup.rs`) y lo instala con perfil `minimal`
  (`stable` por defecto) bajo `RUSTUP_HOME=~/.ray/toolchain/rustup` y
  `CARGO_HOME=~/.ray/toolchain/cargo`: no toca `~/.cargo`, `~/.rustup` ni el PATH. Las
  herramientas privadas se lanzan siempre con esas dos variables (los proxies de rustup buscan
  la toolchain en `RUSTUP_HOME`). Con `cargo` ya en el PATH no instala nada salvo `--force`
  (pero sí baja el vendor). Verifica `cargo --version` antes de declarar éxito. Medido (macOS
  arm64, 3 sep 2026): ~450 MB en disco. `--targets` añade la std de esos targets al terminar.
- **`ray toolchain add-target <ios|android|triple>…`**: `rustup target add` con el `rustup` que
  acompaña al `cargo` resuelto, así alcanza también a la toolchain privada (que no está en el PATH,
  y a la que un `rustup target add` a mano no llega). `ios` = `aarch64-apple-ios` +
  `aarch64-apple-ios-sim`, `android` = `aarch64-linux-android` + `x86_64-linux-android` (dispositivo
  y emulador). Sin `rustup` (Rust de Homebrew/distro) no hay cómo: exit 69 con la pista de instalar
  la privada con `--targets`.
- **Vendor de `ray-runtime`** (asset `ray-runtime-vendor.tar.gz` de cada release, producido por
  `tools/vendor-runtime.sh`: `cargo vendor` con TODAS las features + su `Cargo.lock`): `install`
  lo deja en `~/.ray/toolchain/vendor/<versión de ray>/`; si está, el proyecto Cargo generado
  lleva un `.cargo/config.toml` con `[source.crates-io] replace-with` hacia él y usa SU lock
  (no el cacheado en `native-cache`, que podría fijar versiones que el vendor no tiene). Medido:
  build frío de `hello` con `CARGO_NET_OFFLINE=true`, PATH pelado y toolchain privada → 4,6 s;
  con TLS (ring+rustls desde el vendor) también offline. Una versión de desarrollo sin release no
  tiene vendor: `install` lo dice y el build tira de crates.io como antes.
- **`ray toolchain status`**: qué usaría el build y de dónde, versiones, el **triple efectivo**
  (el que reporta `rustc -vV`, no la arquitectura del proceso `ray`), el linker del sistema
  (`xcode-select -p` / `cc` / `link.exe`), el compilador de C, los targets extra instalados
  (`rustup target list --installed`) y el vendor; exit 1 si falta `cargo`
  o `rustc`.

Lo que NO resuelve, a propósito y con mensaje: el **enlazador del sistema** (Xcode Command Line
Tools / `build-essential` / MSVC Build Tools). `rustc` lo necesita siempre; `install` lo avisa al
final y `status` lo lista. En Windows la toolchain privada es `-msvc` (la `-gnu` autocontenida de
rustup no trae `gcc`, y ring/mimalloc/rusqlite compilan C): las Build Tools siguen haciendo falta.
En Windows **ARM64** hace falta además **LLVM** (`winget install LLVM.LLVM`): `ring` compila su
ensamblador con clang. No hace falta ponerlo en el PATH — si está instalado donde lo dejan los
instaladores, `ray build --native` añade su `bin` al PATH del cargo hijo.

> El workspace: el `Cargo.toml` raíz declara `[workspace] members = ["crates/ray-runtime"]`.
> `ray-runtime` es dependencia **obligatoria** del binario `ray` (desde M100); cada feature de la
> VM activa la homónima de `ray-runtime` (`sqlite`, `tls`/`crypto`, `regex`, …): el mismo código
> que enlaza el binario transpilado.

### 6.b Android: el programa como `.so` (modo lib)

`ray build --native --lib --target aarch64-linux-android prog.ray -o libray_app.so` compila el
programa como **cdylib** cargable con `System.loadLibrary` (los símbolos JNI `JNI_OnLoad` /
`Java_org_raylang_shell_RayBridge_*` van en el propio `.so`). Requisitos: el target rustup
(`rustup target add aarch64-linux-android`) y el **NDK** — se localiza por `ANDROID_NDK_HOME`,
`$ANDROID_HOME/ndk/<versión>` o `~/Library/Android/sdk/ndk/<versión>` (instalable con
`sdkmanager "ndk;27.2.12479018"`). El build inyecta solo el toolchain del NDK como
linker/CC/AR (sin `cargo-ndk`) y alinea el `.so` a 16KB (requisito de Android 15+). minSdk de
referencia: 24 (el clang `aarch64-linux-android24-clang`).
