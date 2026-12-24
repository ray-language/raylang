# Manual de raylang

Una guía **práctica** para escribir programas en raylang: el lenguaje de un vistazo, sus idiomas, y
recomendaciones. Complementa a los otros documentos:

- **`SPEC.md`** — la referencia **normativa** (gramática y semántica exactas). Cuando el manual y la SPEC
  discrepen, manda la SPEC.
- **[`REFERENCE.md`](REFERENCE.md)** — el **catálogo exhaustivo**: todas las palabras clave, símbolos,
  operadores con precedencia, builtins, prelude, módulos `std/` y paquetes, con sus firmas.
- **`book/`** — el libro *Construyendo raylang*: cómo se **construyó** el lenguaje, fase a fase (pedagogía de
  implementación).
- **[`handbook/`](handbook/index.md)** — el **handbook**: guías para construir apps completas (móvil,
  escritorio, sitios, APIs, herramientas de terminal, agentes), publicado en
  [raylang.dev/handbook](https://raylang.dev/handbook/). El manual explica el lenguaje; el handbook, qué
  construir con él.
- **[`PUBLISH.md`](PUBLISH.md)** — la guía del **publicador**: empaquetar, versionar y publicar
  en el registro (`ray registry publish`, índice, yank, garantías del lock).
- **Este manual** — cómo **usar** raylang para programar.

## Índice

1. [Primeros pasos](#1-primeros-pasos)
2. [Fundamentos](#2-fundamentos)
3. [Operadores y números](#3-operadores-y-números)
4. [Control de flujo](#4-control-de-flujo)
5. [Datos compuestos](#5-datos-compuestos)
6. [Strings, chars y bytes](#6-strings-chars-y-bytes)
7. [Errores como valores](#7-errores-como-valores)
8. [Funciones de orden superior e iteradores](#8-funciones-de-orden-superior-e-iteradores)
9. [Genéricos y traits](#9-genéricos-y-traits)
10. [Pattern matching](#10-pattern-matching)
11. [Módulos y paquetes](#11-módulos-y-paquetes)
12. [La biblioteca estándar](#12-la-biblioteca-estándar)
13. [I/O y sistema](#13-io-y-sistema)
14. [Red y bases de datos](#14-red-y-bases-de-datos)
15. [Concurrencia](#15-concurrencia)
16. [FFI: llamar a C](#16-ffi-llamar-a-c)
17. [Herramientas](#17-herramientas)
18. [Recomendaciones y mejores prácticas](#18-recomendaciones-y-mejores-prácticas)
19. [Gotchas](#19-gotchas)

---

## 1. Primeros pasos

Instala el binario (`ray`, con su alias `raylang`):

```sh
curl -sSfL https://raylang.dev/install.sh | sh
```

En Windows, desde PowerShell (deja `ray.exe` en `%LOCALAPPDATA%\Programs\raylang\bin` y lo añade
a tu PATH de usuario; `ray upgrade` funciona igual que en unix):

```powershell
irm https://raylang.dev/install.ps1 | iex
```

Si `raylang.dev` no responde, los mismos scripts están en el repositorio:
`https://raw.githubusercontent.com/ray-language/raylang/main/install.sh` (y `install.ps1`).

Para actualizarlo después basta `ray upgrade` (descarga la última release y reemplaza los
binarios instalados; `--check` solo informa, `ray upgrade v1.2.0` fija un tag concreto).

Para compilar programas a binario nativo (`ray build --native`) hace falta Rust. Si el equipo no
lo tiene, `ray toolchain install` instala una toolchain privada bajo `~/.ray/toolchain` (no toca
tu PATH ni un Rust que ya tengas) junto con las dependencias del runtime de esta versión, de modo
que el primer build no necesita red. Para `ray bundle --ios`/`--android` hacen falta además los
targets móviles: `ray toolchain add-target ios` o `android` los añade a esa toolchain (o
`ray toolchain install --targets ios,android` de una vez); `ray toolchain status` dice qué usaría el build y si falta
el enlazador del sistema (Xcode Command Line Tools, `build-essential` o las Build Tools de
Visual Studio, que ninguna toolchain de Rust sustituye).

Los builds nativos guardan lo compilado en `~/.ray/native-cache` (las dependencias del runtime se
compilan una vez por máquina y target). La caché se cuida sola: cada build retira los programas
que llevan 7 días sin compilarse. `ray clean` la vacía entera (`--dry-run` solo dice cuánto
ocupa) y `RAY_NATIVE_CACHE` la reubica.

Crea y ejecuta un proyecto:

```sh
ray new hola
cd hola
ray run          # ejecuta src/main.ray
```

Un programa es un archivo `.ray` con una función `main`. `main` devuelve `int` (su código de salida) o
`unit` (0):

```rust
fn main() -> int {
    print("hola, raylang");
    0
}
```

`print` es un **builtin** (imprime cualquier valor imprimible + un salto de línea). Un archivo suelto se
ejecuta con `ray run archivo.ray`; los argumentos tras el archivo llegan al programa vía `args()`
(solo ellos: ni `ray` ni el archivo). `ray help` lista los subcomandos y `ray <subcomando> --help`
imprime el uso de uno:

```sh
ray run saluda.ray Ada Grace     # args() == ["Ada", "Grace"]
ray run -- --verbose             # `--` separa los argumentos: entrada del proyecto con ["--verbose"]
```

Estructura de un proyecto:

```
hola/
├── ray.toml        # manifiesto: nombre, versión, dependencias
├── ray.lock        # lockfile (lo genera ray; se commitea)
├── src/main.ray    # entrada
└── .ray-deps/      # caché de dependencias (gitignoreada)
```

## 2. Fundamentos

### Valores y tipos primitivos

| Tipo | Ejemplo | Notas |
|------|---------|-------|
| `int` | `42`, `-7`, `0xFF`, `0o755`, `0b1010`, `1_000_000` | entero de 64 bits con signo; decimal o prefijo `0x`/`0o`/`0b` (hex/octal/binario); `_` entre dígitos para agrupar (para tiempos y tamaños, mejor `1.hours()`/`64.kb()`); el desbordamiento es **error de ejecución** (no envuelve en silencio) |
| `u8`, `u32`, `u64` | `let x: u8 = 255;` | sin signo; la aritmética **envuelve** por diseño (para hashes, protocolos, bits) |
| `float` | `3.14`, `2.0` | coma flotante de 64 bits |
| `bool` | `true`, `false` | |
| `string` | `"hola"` | inmutable; con interpolación `${…}` (§6) |
| `char` | `'a'`, `'\n'` | un code point Unicode |
| `bytes` | `b"\x00\xff"` | octetos crudos, inmutable |
| `unit` | | "sin valor útil"; lo que devuelve p. ej. `print` |

raylang **no tiene `null`**: la ausencia se modela con `Option` (§7).

### Variables: `let` y `var`

`let` declara un binding **inmutable**; `var`, uno **mutable**. Prefiere `let`.

```rust
fn main() -> int {
    let x = 10;          // inmutable; tipo inferido (int)
    var total = 0;       // mutable
    total = total + x;
    let y: float = 2.5;  // con anotación explícita
    print(total);
    0
}
```

Los **parámetros son inmutables**. Las **firmas de función se anotan siempre**; los **locales** se infieren
(salvo casos indeterminados como `[]` vacío, `Option.None` o `Map.new()`, que piden anotación o contexto).

La asignación es una **sentencia**, no una expresión (`x = y = 5` no existe). Para descartar un valor:
`let _ = f();`.

Constantes globales con `const`: su valor es una **expresión constante** — un literal, aritmética
sobre literales y otras constantes (también de otro módulo: `ops.VERSION`), o un **arreglo de
constantes** (que se evalúa de nuevo en cada uso: un arreglo fresco por evaluación, sin estado
compartido; en un bucle caliente ízalo a un local). El compilador la pliega a un literal; una
llamada o una variable no valen.

```rust
const GRAVEDAD: float = 9.81;     // para π/e usa `math.PI`/`math.E` (import std/math), no una const
const MAX_INTENTOS: int = 3;
const IDLE_MS: int = 8 * 3600 * 1000;           // aritmética constante: se pliega a 28800000
const MASK: int = (1 << 4) | 3;
const AGENT: string = "rayauth/" + VERSION;      // otra const (declarada donde sea; sin ciclos)
const EXTENSIONES: [string] = ["srt", "vtt"];   // tabla de consulta con nombre
const BITRATES: [[int]] = [[32, 64, 96], [128, 192, 256]];
```

### Funciones

Orientado a **expresiones**: el último valor de un bloque es su resultado (retorno implícito); `return` es
opcional (útil para salir antes).

```rust
fn cuadrado(x: int) -> int { x * x }          // retorno implícito

fn signo(x: int) -> int {
    if (x > 0) { return 1; }                  // retorno explícito temprano
    if (x < 0) { return 0 - 1; }
    0
}
```

Las funciones son **valores de primera clase** (se pasan, se devuelven, se guardan):

```rust
fn aplica(f: fn(int) -> int, x: int) -> int { f(x) }

fn main() -> int {
    print(aplica(cuadrado, 7));    // 49
    0
}
```

### Comentarios

```rust
// comentario de línea
/// comentario de documentación (lo leen `ray doc` y el hover del editor)
```

## 3. Operadores y números

La tabla completa de precedencia (15 niveles) está en [`REFERENCE.md` §2](REFERENCE.md#2-símbolos-y-operadores).
Lo esencial:

```rust
// Aritmética: + - * / % (división/módulo por cero = error de ejecución)
// Comparación: == != < <= > >=   (strings: lexicográfica; chars: por code point)
// Lógicos: && || !               (cortocircuitan)
// Bit a bit: & | ^ ~ << >>       (sobre int/u8/u32/u64; semántica wrapping)
let mezcla = (hash << 5) ^ (hash >> 2);
```

> **Precedencia estilo C**: los bit a bit ligan más flojo que `==`. Escribe `(flags & 32) != 0` — sin los
> paréntesis, se parsea como `flags & (32 != 0)` y es error de tipos.

### int vs u8/u32/u64

`int` es el entero de trabajo; su desbordamiento **aborta** (mejor un error que un número corrupto). Los
sin signo (`u8`/`u32`/`u64`) **envuelven** — son para el código que quiere esa semántica: hashes, checksums,
protocolos binarios. Los literales se adaptan al contexto sin cast:

```rust
let b: u8 = 200;               // literal coercionado
let h: u32 = 2166136261;       // FNV offset basis
let k: u64 = 0x428A2F98D728AE22;  // cabe en int: coercionado
let all = 0xFFFFFFFFFFFFFFFF;  // no cabe en int → literal AMPLIO: es u64 sin anotar
let m = 0xFFu32;               // sufijo u8/u32/u64: el literal tiene ese tipo sin contexto
fn rotl(v: u32, n: int) -> u32 { (v << n) | (v >> (32 - n)) }   // la cuenta del shift es int
var acc: u32 = h;
acc = (acc ^ b as u32) * 16777619;   // aritmética u32, envuelve
```

### Casts con `as`

Nunca hay conversión implícita entre tipos numéricos; siempre `as`:

```rust
let f = 3.99;
print(f as int);        // 3   (trunca hacia cero; satura en el borde)
print(7 as float);      // 7
print('A' as int);      // 65  (code point)
print(66 as char);      // 'B' (valida el code point)
let w = 300 as u8;      // 44  (enmascara al ancho)
print(w);               // los u8/u32/u64 se imprimen directo (decimal sin signo)
```

### Conversiones con string

`as` no convierte hacia ni desde `string` — a propósito: sus casts son totales (truncar, enmascarar,
validar), mientras que parsear un string **puede fallar** y formatear un valor es otra operación.
Cada dirección tiene su herramienta:

**Hacia string** (formateo, nunca falla): `to_string(v)` o interpolación `"${v}"` — que es azúcar
del mismo `to_string`, con la misma representación que `print`:

```rust
let s = to_string(42);          // "42"
let msg = "total: ${3.5}";      // "total: 3.5"
```

Para tus propios tipos, implementa (o deriva) el trait `Show` y `print`/`to_string`/`${}` usan
tu `show` (§9). Sin `Show`, un struct o un enum se muestra con su forma por defecto
(`Kind.Past`, `P { x: 1 }`): basta para registrar un enum en un log.

**Desde string** (parseo, puede fallar): `parse_int` / `parse_float` devuelven `Option` — el fallo
es un valor, no una excepción ni un cero silencioso:

```rust
let n = "42".parse_int();               // Some(42) : Option<int>
let m = "abc".parse_int();              // None
let k = entrada.parse_int().unwrap_or(0);
let f = "2.5".parse_float();            // Some(2.5) : Option<float>
```

Para el caso interactivo, `read_int()` ya combina `input` + `parse_int` (→ `Option<int>`).

### Los métodos de `Option` y `Result`

Un `Option`/`Result` se desenvuelve con `match`, pero para los casos de siempre hay métodos (traits
del prelude, disponibles sin importar nada) y ahorran el `match` de cinco líneas:

```rust
let n = "42".parse_int().unwrap_or(0);          // valor por defecto
let ok = o.is_some();  let none = o.is_none();
let v = o.expect("port is required");           // panic con contexto si es None (mejor que unwrap)
let r: Result<int, string> = o.ok_or("missing"); // Option → Result

let x = r.unwrap_or(0);  let good = r.is_ok();  let bad = r.is_err();
let back: Option<int> = r.ok();                 // Result → Option (descarta el error)
let y = r.expect("config");                     // panic con contexto si es Err
```

Y para ENCADENAR sin desenvolver, los combinadores:

```rust
let port = env("PORT").and_then(fn(s: string) -> Option<int> { s.parse_int() }).unwrap_or(8080);
let n = "42".parse_int().map(fn(x: int) -> int { x * 2 });          // Some(84)
let cfg = fs.read_file(path).map_err(fn(e: string) -> string { "config: " + e });
let v = r.and_then(fn(x: int) -> Result<int, string> { check(x) }).unwrap_or_else(fn(e: string) -> int { 0 });
```

Para PROPAGAR un fallo, el operador `?` (§5) sigue siendo la herramienta: `let v = r?;`.

### Sobrecarga de operadores

`+ - * /` y el `-` unario se sobrecargan implementando los traits `Add`/`Sub`/`Mul`/`Div`/`Neg`:

```rust
struct Vec2 { x: float, y: float }

impl Add for Vec2 {
    fn add(self, other: Vec2) -> Vec2 { Vec2 { x: self.x + other.x, y: self.y + other.y } }
}

fn main() -> int {
    let v = Vec2 { x: 1.0, y: 2.0 } + Vec2 { x: 3.0, y: 4.0 };
    print(v.x);      // 4
    0
}
```

## 4. Control de flujo

Todo `if`, bloque y `match` **produce un valor**.

```rust
let max = if (a > b) { a } else { b };        // if como expresión
```

`while` (con `break;`/`continue;` como sentencias; ver "Salir temprano" más abajo):

```rust
var i = 0;
while (i < 5) { print(i); i = i + 1; }
```

`for` sobre cualquier iterador (arreglos, rangos, `Map`, strings vía `.chars()`, los tuyos — §8):

```rust
for x in [10, 20, 30] { print(x); }
for i in 0..5 { print(i); }                   // rango semiabierto: 0,1,2,3,4
for (k, v) in edades { print("${k}: ${v}"); } // Map, en orden de clave
for (name, n) in [("a", 1), ("b", 2)] { print("${name}=${n}"); } // arreglo de tuplas: se destructura
```

### Salir temprano: `break`, `continue` y sus alternativas

`break;` sale del `while`/`for` más interno y `continue;` pasa a la siguiente iteración (en un
`for`, avanza el iterable). Son sentencias: no producen valor, y solo valen dentro de un bucle de la
**misma función** (una función anónima corta el ámbito). Dentro del cuerpo pueden ir en ramas de
`if`/`else`, brazos de `match`, bloques y valores de `let`/asignación; no dentro de un argumento,
operando, literal o índice (el compilador lo rechaza con un mensaje propio). Una rama que termina en
`break`/`continue` **diverge**: cede el tipo al resto, así que sirve como brazo de un `match` que
produce valor:

```rust
// el bucle de lectura de un protocolo: "lee hasta que se cierre"
while (true) {
    let frame = match (try_recv(ch)) {
        Received.Got(f) => f,
        Received.Closed => { break; },          // la rama que rompe no necesita tipo
        Received.Empty => { time.sleep(1); continue; },
    };
    handle(frame);
}
```

Antes de escribir un bucle con `break`, mira si uno de estos lo evita — suelen dejar código con
mejor nombre:

**1. Extrae el bucle a una función: `return` también es una salida.**

```rust
fn primer_negativo(xs: [int]) -> Option<int> {
    for x in xs {
        if (x < 0) { return Option.Some(x); }   // sale con el resultado en la mano
    }
    Option.None
}
```

**2. Muchas búsquedas ya están resueltas: ni siquiera escribas el bucle.**

```rust
xs.position(99);          // Option<int>: índice de la primera ocurrencia
s.index_of("clave");      // Option<int>: lo mismo en strings
xs.any(es_par);           // bool: ¿alguno cumple?
xs.all(es_par);           // bool: ¿todos cumplen?
```

**3. `continue` ≈ invertir la condición** cuando el cuerpo es corto: `if (x >= 0) { procesar(x); }`
en vez de `if (x < 0) { continue; } procesar(x);`.

**4. Corta el iterador:** `for x in xs.iter().take(3) { … }`.

Lo que NO conviene: una bandera `var seguir = true; while (seguir) { … seguir = false; … }`. No
corta el cuerpo — todo lo que venga después de `seguir = false` sigue ejecutándose esa vuelta —, y
es una fuente de errores silenciosos justo en los bucles de red. Con `break` la salida es en el
punto en que se decide.

`match` **destructura enums** (`Option`/`Result`/los tuyos), tuplas y structs, y casa literales
`int`/`string`/`char`/`bool`, como expresión (§10 a fondo). El escrutinio va **entre paréntesis**.
Sobre un primitivo hace falta el brazo `_`; para rangos o condiciones, guardas o `if/else`:

```rust
let etiqueta = match (buscar(k)) {
    Option.Some(v) => "encontrado",
    Option.None => "no está",
};

let clase = if (n == 0) { "cero" } else if (n < 0) { "negativo" } else { "positivo" };  // rangos → if/else
let nombre = match (n) { 0 => "cero", 1 => "uno", _ => "muchos" };                     // literales → match
```

## 5. Datos compuestos

### Arreglos `[T]`

Homogéneos, dinámicos, con semántica de **referencia** (se comparten al pasarlos/asignarlos).

```rust
var xs: [int] = [1, 2, 3];
xs.push(4);                    // muta en el sitio
xs[0] = 99;
print(xs.len());               // 4
print(xs.contains(4));         // true
print(xs.position(99));        // Some(0)
print(xs.pop());               // Some(4) — y xs queda [99, 2, 3]
xs.insert_at(0, 5);            // inserta en el índice (desplaza el resto): [5, 99, 2, 3]
print(xs.remove_at(1));        // 99 — quita por índice; fuera de rango es error, como xs[i]
let ys = xs + [7, 8];          // concatenación (copia nueva)
let z = xs.sort();             // copia ordenada (T: Ord)
let rest = xs.slice(1, xs.len());          // copia de [1, len): sin el primero
let desc = xs.sort_by(fn(a: int, b: int) -> bool { a > b });  // el comparador devuelve bool: "a va antes"
let strs = xs.map(to_string);              // un builtin como valor, donde se espera una función
```

El comparador de `sort_by` es **`bool`** («`a` va antes que `b`»), no un entero de tres valores como
en C o JavaScript. Y un builtin (`to_string`, `char_code`…) se puede pasar como función allí donde
el tipo esperado es una función; `let g = to_string` a secas no sabe qué firma darle (anota
`let g: fn(int) -> string = to_string`).

### Tuplas

Agregados **inmutables** de tipos mixtos; se copian como valor.

```rust
let par = (1, "uno");
print(par.0);                  // 1
let (a, b) = (10, 20);         // destructuring

fn min_max(xs: [int]) -> (int, int) {          // retorno múltiple
    // …
    return (lo, hi);
}
let (lo, hi) = min_max(datos);
```

### Structs

Campos nombrados; semántica de **referencia** (un alias muta el mismo objeto).

```rust
struct Punto { x: int, y: int }

fn main() -> int {
    var p = Punto { x: 1, y: 2 };
    let alias = p;
    alias.x = 10;              // p.x también es 10 (mismo objeto)
    print(p.x);
    0
}
```

### Enums (tipos suma)

Variantes con o sin payload; se consumen con `match` (exhaustivo):

```rust
import std/math;

enum Figura { Circulo(float), Rect(float, float), Nada }

fn area(f: Figura) -> float {
    match (f) {
        Figura.Circulo(r) => math.PI * r * r,
        Figura.Rect(w, h) => w * h,
        Figura.Nada => 0.0,
    }
}
```

Un `float` se imprime con los dígitos más cortos que se releen igual, siempre en posicional
(`3.0` → `3`, `1e100` → un 1 y cien ceros). Para elegir el formato está
`math.format_float(f, mode, precision)`: `"f"` (decimales fijos), `"e"` (exponente, `1.235e+02`),
`"g"` (el más corto de los dos, como `printf`) y `"shortest"` (los dígitos más cortos, con
exponente cuando es menor que -4 o al menos 15: `1e+15`, `1e-05`, lo que imprime PostgreSQL).

Los enums pueden ser **recursivos** (a través de payloads con arreglos u otros enums) y **genéricos**
(`enum Arbol<T> { Hoja, Nodo(T, [Arbol<T>]) }`).

### `Map<K, V>`

Tabla clave→valor. Claves *hashables*: int/string/char/bool/bytes (**no** float ni `u*`). Los recorridos van
**en orden de clave** — deterministas.

Un tipo propio también es clave si lleva `@derive(Eq, Hash)` y sus campos son claves:

```rust
@derive(Eq, Hash)
struct Pos { x: int, y: int }

fn main() {
    var seen: Map<Pos, string> = Map.new();
    seen.insert(Pos { x: 1, y: 2 }, "start");
    print(seen.get(Pos { x: 1, y: 2 }).unwrap_or("?"));   // start
}
```

El mapa compara por estructura (campo a campo) y guarda una **copia** de la clave: cambiar
después el struct que insertaste no mueve la entrada. Vale para structs y enums no genéricos,
anidados también.

Una tupla o un `Option` de claves también es clave, sin declarar nada: `Map<(int, int), Cell>`
para una rejilla, `Map<(string, Pos), int>`, `Map<Option<int>, string>`. Las tuplas ordenan
elemento a elemento y `None` va antes que `Some`. Un `Eq` o un `Hash` escritos a mano no cuentan (el mapa no los llamaría);
para una igualdad a medida está `std/collections/dict`.

En código genérico, el parámetro que hace de clave lo declara con el bound `MapKey`:

```rust
fn count<P: MapKey>(xs: [P]) -> int {
    var seen: Map<P, int> = Map.new();
    for x in xs { seen.insert(x, 1); }
    seen.len()
}
```

`MapKey` es un trait marcador: no tiene métodos y no se implementa a mano. Lo cumplen los
primitivos de arriba y los tipos con `@derive(Eq, Hash)`. Llamar a `count` con un tipo que no es
clave es un error de tipos en la llamada.

```rust
var edades: Map<string, int> = Map.new();
edades.insert("ana", 30);
edades.insert("luis", 25);
match (edades.get("ana")) {            // get -> Option<V>
    Option.Some(e) => print(e),
    Option.None => print("no está"),
}
print(edades.keys());                  // ["ana", "luis"] — ordenadas
for (nombre, edad) in edades { print("${nombre}: ${edad}"); }
edades.remove("luis");                 // -> Option<V>
```

### `Set<T>`, `Dict<K,V>`, `Deque<T>`, `Heap<T>`, `StringBuilder`

En `std/collections` (se usan calificados por el leaf):

```rust
import std/collections/set;
import std/collections/dict;
import std/collections/deque;
import std/collections/stringbuilder;

fn main() -> int {
    var vistos: set.Set<int> = set.new();      // el tipo, calificado; T necesita Hash + Eq
    set.add(vistos, 7);
    print(set.has(vistos, 7));                 // true

    // Dict<K,V>: claves de USUARIO vía Hash + Eq (p. ej. @derive(Hash, Eq)).
    // Para claves primitivas prefiere el Map<K,V> builtin (más rápido, keys() ordenadas).
    var indice: dict.Dict<string, int> = dict.new();
    dict.insert(indice, "ada", 1815);
    print(dict.get(indice, "ada"));            // Some(1815)

    var cola: deque.Deque<int> = deque.new();
    deque.push_back(cola, 1);
    deque.push_front(cola, 0);
    print(deque.pop_front(cola));              // Some(0)

    var sb = stringbuilder.new();              // evita el O(n²) de `+` en bucle
    for i in 0..3 { stringbuilder.push(sb, to_string(i)); }
    print(stringbuilder.build(sb));            // "012"
    0
}
```

`std/collections/heap` es la cola de prioridad: un montículo binario al que le dices quién sale
antes. Sirve para un planificador por fecha, Dijkstra o quedarte con los k mejores sin ordenar todo.

```rust
import std/collections/heap;

fn main() -> int {
    // before(a, b): ¿`a` sale antes que `b`? Con `<`, el menor arriba.
    let pendientes: heap.Heap<int> = heap.new(fn(a: int, b: int) -> bool { a < b });
    for x in [5, 3, 9, 1] { pendientes.push(x); }
    print(pendientes.pop());                   // Some(1)

    // Los 3 mayores de una lista: el montículo guarda 3, con el menor de ellos arriba;
    // un candidato mejor que la cima la reemplaza (una criba, no pop + push).
    let top: heap.Heap<int> = heap.new(fn(a: int, b: int) -> bool { a < b });
    for x in [12, 5, 40, 7, 33, 21, 2] {
        if (top.len() < 3) {
            top.push(x);
        } else if (x > top.peek().unwrap_or(x)) {
            let _ = top.replace_top(x);
        }
    }
    print(top.into_sorted());                  // [21, 33, 40]
    0
}
```

### Alias de tipo `type`

Un alias da nombre a un tipo que se repite. No crea un tipo nuevo: `Id` **es** `int`, y
un valor `Pair<int>` es una tupla `(int, int)` — nada que envolver ni desenvolver. Los alias
genéricos toman sus argumentos en cada uso, y `pub type` se exporta del módulo como un struct.

```rust
type Id = int;
type Pair<T> = (T, T);
type Handler = fn(Req) -> Result<Json, string>;
pub type Lookup<V> = Map<string, V>;

fn swap<T>(p: Pair<T>) -> Pair<T> { (p.1, p.0) }
fn route(h: Handler) { … }
let users: Lookup<Id> = Map.new();
```

Los diagnósticos muestran el tipo expandido (`expected int, got string`, no `Id`). Un alias no
lleva bounds (van en la función o el struct que lo usa) ni puede ser recursivo; la construcción
sigue usando el nombre real (`Shape.Circle(1)`, `Point { … }`), y `type` sigue siendo un nombre
válido para campos y variables (`r.type`): solo abre un ítem cuando va seguido de un nombre.

## 6. Strings, chars y bytes

### Strings

Inmutables, indexables **por carácter** (`s[i] -> char`), con interpolación `${expr}`:

```rust
let nombre = "raylang";
let n = 3;
print("hola ${nombre}, ${n * 2} veces");  // una expresión por hueco; "\${" = literal

print("Hola".to_upper());                // "HOLA"
print("a,b,c".split(","));               // ["a", "b", "c"]
print("  x  ".trim());                   // "x"
print("café".len());                     // 4 (por carácter, no por byte)
print("café"[3]);                        // 'é'
print("abc" + "def");                    // concatenación
print("banana".replace("na", "NA"));     // "baNANA"
print("hola.ray".ends_with(".ray"));     // true
print("hola".substring(1, 3));           // "ol"  (con clamp: nunca falla)
print("ab".repeat(3));                   // "ababab"
print("banana".index_of("na"));          // Some(2)
print("banana".index_of_from("na", 3));  // Some(4): desde el carácter 3 (todas las apariciones sin recortar)
print("uno dos".chars().len());          // 7
```

Un string **no se muta** (`s[i] = c` es error): construye uno nuevo, o usa `StringBuilder` para acumular.

Indexar y cortar van por **carácter**, y recorrer un texto en orden es barato: `s[i]` y
`s.substring(i, j)` cuestan O(1) en ASCII y O(1) amortizado avanzando por un texto no-ASCII, así
que un lector que corta tokens de un documento grande no se vuelve cuadrático. Si ya trabajas con
`let cs = s.chars();`, `cs.chars_to_string(i, j)` devuelve el tramo como string.

#### Cadenas plantilla: multilínea y comillas sin escapar

Un literal `"…"` **no puede cruzar líneas** (`lex error: newline inside an unterminated string`).
Para texto de varias líneas, o con muchas comillas dobles dentro (JSON, SQL, HTML), se usan los
**acentos graves** `` `…` ``: mismo valor y mismo tipo `string`, pero la comilla doble es
literal y los saltos de línea se conservan tal cual. La interpolación `${expr}` funciona igual:

```rust
let id = 7;
let name = "Ada";
let json = `{"id": ${id}, "name": "${name}"}`;   // sin \" por cada comilla
let sql = `SELECT id, name
FROM users
WHERE name = "${name}"
ORDER BY id`;                                      // multilínea: los saltos son literales
print(json);
print(sql);
```

Los escapes siguen activos dentro de los acentos graves (`\n`, `\t`, `\u{…}`), más dos propios:
`` \` `` para un acento grave literal y `\$` para un `${` que no debe interpolar. No hay sangría
automática: el texto empieza justo tras el acento grave y las líneas siguientes se toman desde la
columna cero, así que un bloque sangrado dentro de una función arrastra su sangría al valor. No hay
comillas triples, *heredocs* ni cadenas *raw*. Demo: `examples/basics/plantillas.ray`.

### Chars

```rust
let c = 'ñ';
print(char_code(c));                     // 241
print(char_from_code(65));               // Some('A')  — None si el code point es inválido
print('a' < 'b');                        // true (por code point)
print('7'.is_digit());                   // true  — solo ASCII 0–9
print(c.is_alphabetic());                // true  — Unicode: también 'ñ', '中'
print(' '.is_whitespace());              // true
print(c.to_upper());                     // Ñ
```

La clase de un carácter se pregunta con `is_digit`, `is_alphabetic`, `is_alphanumeric`,
`is_whitespace`, `is_uppercase` e `is_lowercase`; `to_upper` y `to_lower` devuelven un `char`
(el mismo si no tiene esa forma, o si su mayúscula son dos caracteres, como la de `'ß'`).

No hay aritmética de chars (`'a' + 1` es error): pasa por `char_code`/`char_from_code`.

### Bytes

Datos binarios crudos, inmutables. El puente con strings es explícito (UTF-8):

```rust
let b = "señal".to_bytes();              // string -> bytes (UTF-8)
print(b.len());                          // 6 (¡octetos, no caracteres!)
print(b[0]);                             // 115 — indexar da el octeto como int
let s = from_utf8(b);                    // bytes -> Result<string, string>
let corte = b.sub_bytes(0, 3);           // rebanada [0, 3)
let fin = b.index_of("\r\n\r\n".to_bytes()); // Option<int>: índice de octeto, sin asignar
let es_http = b.starts_with("HTTP/".to_bytes());
let crudo = bytes_of([72, 111, 108, 97]); // [int] -> bytes
print(crudo);                            // se imprime en hex: 486f6c61
let dos = b"AB" + b"\x00\xff";           // literal b"…" y concatenación
```

## 7. Errores como valores

No hay excepciones: los fallos son **valores** de `Option<T>` (ausencia) o `Result<T, E>` (éxito/error).

```rust
fn dividir(a: int, b: int) -> Result<int, string> {
    if (b == 0) { Result.Err("división por cero") } else { Result.Ok(a / b) }
}

fn buscar(m: Map<string, int>, k: string) -> Option<int> { m.get(k) }
```

El operador **`?`** desempaqueta el `Ok`/`Some`, o **retorna** el `Err`/`None` de inmediato:

```rust
fn calc() -> Result<int, string> {
    let x = dividir(10, 2)?;       // si Err, calc retorna ese Err
    let y = dividir(x, 0)?;        // aquí retorna Err("división por cero")
    Result.Ok(x + y)
}
```

`?` exige que el tipo de error **case** con el retorno de la función envolvente — o que exista una
conversión vía el trait `From`:

```rust
struct ErrorApp { detalle: string }

impl From<string> for ErrorApp {
    fn convert(source: string) -> ErrorApp { ErrorApp { detalle: source } }  // `from` es keyword → `convert`
}

fn correr() -> Result<int, ErrorApp> {
    let x = dividir(10, 0)?;       // el Err(string) se convierte a ErrorApp automáticamente
    Result.Ok(x)
}
```

Para abortar de verdad (bug, invariante rota — no para entrada del usuario):

```rust
panic("estado imposible");         // aborta con mensaje y posición
assert(x > 0);                     // aborta si es falso
assert_eq(resultado, esperado);    // aborta mostrando ambos (T: Eq + Show)
assert_eq_msg(modo, 384, "permission bits"); // «assert_eq failed: permission bits: 420 != 384»
```

Y para **terminar el proceso a propósito** (no es un error): `exit(code)` sale con ese código
desde cualquier punto — cualquier fibra incluida — flusheando la salida pendiente. Diverge como
`panic` (`Option.None => exit(1)` cuadra de tipo), pero sin mensaje ni traza, y `try_call` no lo
captura.

Un error de ejecución imprime, además de la cabecera con su posición, la **traza de
llamadas** (`en <fn> … desde <fn> …`). Si el error nace en el prelude o en la `std`
(p. ej. un `assert` fallido), la cabecera y el `^` apuntan a **tu** llamada — el sitio
real queda igualmente en la traza:

```text
error en ejecución en 2:5: aserción falló
  2 |     assert(x > 0);
    |     ^
  en assert (prelude:836:9)
  desde helper (mi_prog:2:5)
  desde main (mi_prog:8:13)
```

## 8. Funciones de orden superior e iteradores

**Closures** (funciones anónimas con captura por referencia del ámbito — **dentro de una fibra**:
lo que captura una closure pasada a `spawn` se **copia** al arrancar la fibra, ver §Concurrencia):

```rust
let doblar = fn(x: int) -> int { x * 2 };
print(doblar(21));                     // 42

fn contador() -> fn() -> int {
    var n = 0;
    fn() -> int { n = n + 1; n }       // captura `n` viva entre llamadas
}
```

**UFCS** (`recv.f(args)` ≡ `f(recv, args)`) y **pipelines** (`x |> f(a)` ≡ `f(x, a)`) para encadenar legible:

```rust
let r = [1, 2, 3, 4]
    |> map(fn(x: int) -> int { x * x })
    |> filter(fn(x: int) -> bool { x > 4 });
```

`f` puede ser un builtin, una función del ámbito (propia, del prelude o `from`-importada) y
**una función pública del módulo que declara el tipo del receptor**: si `c` es un
`proto.Conn`, `c.set_encodings(x)` es `proto.set_encodings(c, x)` con solo `import rfb/proto;`. Es
lo que hace encadenables a los builders (`json.obj().field("host", h).field("port", p)`) sin listar
sus funciones en un `from … import`. Límites: el tipo tiene que ser un struct o enum de ese módulo
(los del prelude —`Option`, `Result`, `Map`— y los primitivos no tienen módulo), la función tiene
que ser `pub` y recibir el tipo como **primer** parámetro, y una función libre en el ámbito con ese
nombre sigue ganando.

### Eager vs perezoso

Sobre arreglos, `map`/`filter`/`fold` son **eager** (materializan un arreglo por paso). La cadena
**perezosa** (`.iter()`, `range`) fusiona todo en una pasada y no materializa hasta un terminal:

```rust
let suma = [1, 2, 3, 4, 5]
    .iter()
    .map(fn(x: int) -> int { x * x })
    .filter(fn(x: int) -> bool { x % 2 == 1 })
    .sum();                            // 1 + 9 + 25 = 35, sin arreglos intermedios

for (i, x) in ["a", "b"].iter().enumerate() { print("${i}: ${x}"); }
let pares = xs.iter().zip(ys.iter());  // (T, U); se agota con el más corto
```

Adaptadores: `map` `filter` `take` `skip` `zip` `enumerate`. Terminales: `fold` `collect` `sum`, y el
propio `for`.

### Tu propio iterador

Cualquier tipo con `impl Iterator<T>` (solo `next`) es recorrible con `for` y hereda todos los adaptadores:

```rust
struct Cuenta { hasta: int, actual: int }

impl Iterator<int> for Cuenta {
    fn next(self) -> Option<int> {
        if (self.actual >= self.hasta) { return Option.None; }
        self.actual = self.actual + 1;
        Option.Some(self.actual - 1)
    }
}

fn cuenta(hasta: int) -> Cuenta { Cuenta { hasta: hasta, actual: 0 } }

fn main() -> int {
    for i in cuenta(3) { print(i); }           // 0, 1, 2
    // (la cabecera del for no admite un literal de struct — usa un constructor)
    0
}
```

## 9. Genéricos y traits

**Funciones genéricas** (inferencia desde los argumentos):

```rust
fn id<T>(x: T) -> T { x }
fn primero<T>(xs: [T]) -> T { xs[0] }
fn pares<A, B>(a: A, b: B) -> (A, B) { (a, b) }
```

**Tipos genéricos**, con **bounds** opcionales que se comprueban al construir:

```rust
struct Caja<T> { valor: T }
enum Arbol<T: Show> { Hoja, Nodo(T) }
```

**Traits** (comportamiento sobre tipos), con `impl` y despacho estático:

```rust
import std/math;

trait Area { fn area(self) -> float; }        // firma: termina en ';'

struct Circulo { r: float }
impl Area for Circulo {
    fn area(self) -> float { math.PI * self.r * self.r }
}

fn imprime_area<T: Area>(x: T) {              // bound: T debe implementar Area
    print(x.area());
}
```

Más allá de lo básico:

- **Métodos por defecto**: una firma del trait puede traer cuerpo; el impl lo hereda si no lo redefine.
- **Bounds múltiples**: `fn f<T: Eq + Show>(x: T)`.
- **Impls genéricos**: `impl<T: Show> Area for Caja<T> { … }`.
- **Trait objects** (`dyn`): despacho dinámico para colecciones heterogéneas —
  `let figuras: [dyn Area] = […];` — incluso multi-trait (`dyn Area + Show`) y *upcasting* a un
  subconjunto.
- **Supertraits**: `trait Version: Ord + Show { … }`. Quien implementa `Version` tiene que
  implementar también `Ord` y `Show`, y sobre un `V: Version` puedes llamar los métodos de los
  tres (también desde un método por defecto del propio trait). Un trait object no los trae:
  si los necesitas, escribe `dyn Version + Show`.
- **Traits genéricos**: `trait From<S>` (§7), `trait Iterator<T>` (§8), o uno tuyo. Sirven de
  bound con sus argumentos, y el parámetro que solo aparece en el bound se saca del impl:

  ```rust
  trait Source<V> {
      fn get(self) -> V;
  }

  struct Seven { }

  impl Source<int> for Seven {
      fn get(self) -> int { 7 }
  }

  fn first<V, S: Source<V>>(s: S) -> V { s.get() }

  fn main() {
      print(first(Seven { }) + 1);   // V = int, por el impl de Seven
  }
  ```

  El argumento puede ser concreto (`S: Source<int>`) o compuesto (`S: Source<[V]>`), y el bound
  vale igual en un struct (`struct Solver<V, S: Source<V>>`) o en un impl. Un tipo implementa
  un trait una sola vez, así que no hay ambigüedad sobre qué `V` le toca. Dos límites: un trait
  genérico no va tras `dyn`, y el binario nativo no admite acotar por un trait cuyos métodos
  tienen parámetros de tipo propios (`I: Iterator<int>`, por `map<U>`); en la VM sí funciona.

Traits derivables con `@derive` (struct/enum no genéricos):

```rust
from std/json import ToJson;      // ToJson vive en std/json: derivarlo exige tenerlo en ámbito

@derive(Eq, Show, Hash, ToJson, Clone)
struct Par { a: int, b: int }

// Clone  → clone(self) -> Self, copia SUPERFICIAL: los campos por valor se copian y los
//          de referencia (arreglos, mapas, structs) se comparten — lo que hace el literal a mano
// Eq     → habilita == y assert_eq
// Show   → habilita print/to_string ("Par { a: 1, b: 2 }")
// Hash   → habilita usarlo como elemento de Set (o clave de Dict)
// ToJson → genera to_json(self) -> string (respuestas JSON tipadas del framework web);
//          campos primitivos, structs/enums con ToJson, [T], Option<T> (null) y Map<string, T>
```

Son las **cinco** derivables. `Ord` no lo es: se implementa a mano (`fn less(self, other: Self)
-> bool`), porque el criterio de orden rara vez es "campo a campo en el orden declarado".

## 10. Pattern matching

`match` es exhaustivo (el checker exige cubrir todos los casos). El escrutinio va entre paréntesis; los
brazos con cuerpo de **bloque** llevan **coma** detrás.

```rust
match (opt) {
    Option.Some(v) => print(v),
    Option.None => print(0),
}
```

Patrones disponibles:

```rust
match (r) {
    Result.Ok(Option.Some(v)) => v,          // anidado
    Result.Ok(Option.None) => 0,
    Result.Err(_) => 0 - 1,                  // comodín en el payload
}

match (evento) {
    Evento.Click(Punto { x, y }) => x + y,   // patrón de struct (forma corta {x, y} ≡ {x: x, y: y})
    Evento.Tecla(c) if c == 'q' => 0 - 1,    // guarda: patrón if condición
    Evento.Tecla(_) => 0,
    otro => procesar(otro),                  // binding suelto (captura el valor entero)
}
```

**Patrones de tupla y literales**. El escrutinio no tiene por qué ser un enum: una tupla se
destructura posición a posición, y un `int`/`string`/`char`/`bool` (también anidados en un payload)
casan contra un literal. La exhaustividad es real, no conservadora: cubre cada combinación y no hace
falta el `_`; sobre un `int`/`string`/`char` sí (solo el comodín los agota; un `bool` también con
`true` y `false`).

```rust
match ((method, path)) {
    ("GET", "/") => home(),
    ("GET", p) => page(p),
    (m, _) => not_allowed(m),                // el comodín final: string no se agota con literales
}

match (r) {                                  // exhaustivo SIN `_`: la matriz cubre los tres casos
    Result.Ok(Option.Some(v)) => v,
    Result.Ok(Option.None) => 0,
    Result.Err(_) => 0 - 1,
}

match (shape) {
    Shape.Rect(w, 0) => "line " + w.to_string(),   // literal dentro del payload
    Shape.Rect(w, h) => "rect",
    Shape.Circle(_) => "circle",
}
```

Un brazo puede **salir de la función** con `return` como expresión: `Option.None =>
return 0 - 1,` equivale a `Option.None => { return 0 - 1; }` — diverge, así que no fija el tipo del
`match` (lo fija el otro brazo). Lo mismo en un `else` (`let v = if (ok) { x } else { return 99 };`).
Y dentro de un bucle, **`break` y `continue`** son expresión igual: `Result.Err(e) => break,`
en el brazo de un `match`, `let w = if (v < 0) { continue } else { v };`.

Un brazo también puede ser una **asignación** sin llaves: `Option.Some(w) => link = w.user.id,`
equivale a `Option.Some(w) => { link = w.user.id; },` (el brazo vale `unit`; `ray fmt` conserva la
forma corta).

```rust
var label = "";
match (who) {
    Option.Some(w) if w.admin => label = "admin",
    Option.Some(w) => label = w.name,
    Option.None => label = "anonymous",
}
```

**Bucles etiquetados**: para salir de (o reanudar) un bucle EXTERIOR desde uno interior,
etiquétalo — `nombre:` delante del `while`/`for` — y nombra la etiqueta en el `break`/`continue`.
Sin la bandera que raycode arrastraba para salir de dos bucles:

```rust
rows: for row in grid {
    for cell in row {
        if (cell < 0) { continue rows; }     // siguiente fila
        if (cell == target) { break rows; }  // fuera de los dos bucles
    }
}
```

Y azúcar `if let` para un solo caso:

```rust
if let Option.Some(v) = buscar(k) { print(v); }
```

Y `while let` para repetir mientras case: el bucle termina cuando la expresión deja de
encajar con el patrón. Admite `break`, `continue` y etiqueta, como cualquier `while`.

```rust
let it = [1, 2, 3].iter();
while let Option.Some(x) = it.next() { print(x); }
```

Aprovecha la exhaustividad: si añades una variante al enum, el compilador señala cada `match` que falta
actualizar — **evita el `_` catch-all** cuando quieras esa red de seguridad.

## 11. Módulos y paquetes

Un módulo es un archivo; se importa por su ruta desde la raíz. `pub` expone lo que otros módulos pueden ver.

```rust
// geo/punto.ray  — el struct entero es `pub` (el `pub` por campo aún no existe)
pub struct Punto { x: int, y: int }
pub fn origen() -> Punto { Punto { x: 0, y: 0 } }

// main.ray
import geo/punto;                 // referencia calificada por el LEAF: punto.f()
from geo/punto import origen;     // ...o trae nombres al ámbito
import geo/punto as pt;           // ...o con alias (si el leaf colisiona)

fn main() -> int {
    let p = origen();             // por el from-import
    let q = punto.origen();       // calificado — se usa el LEAF (`punto`), no la ruta
    print(p.x + q.x);
    0
}
```

Un módulo puede llamar a sus funciones como quiera, **incluido el nombre de un builtin** (`pub fn
close(c: Conn)`, `pub fn len(c: Conn)`): se consumen calificadas (`proto.close(c)`), que es como
se leen mejor. Dentro del módulo, el nombre pelado es la función propia; para el builtin está el
pseudo-módulo `builtin`: `builtin.close(c.sock)`. La entrada (`main.ray`) no puede redefinir un
builtin, y `from proto import close;` sin `as` tampoco (el builtin ganaría en silencio).

Los **tipos** también cruzan módulos: `from geo/punto import Punto;`, o calificado `punto.Punto { x: 1, y: 2 }`
y `punto.Color.Rojo` (en anotaciones, literales y patrones).

Una lista larga de nombres se puede repartir en **varias líneas** —el léxico ignora los saltos— y admite
**coma final**. `ray fmt` lo decide por ancho: deja el import en una línea si cabe en 100 columnas y lo
envuelve a un nombre por línea si no.

```ray
from web/framework import
    new_app,
    GET,
    POST,
    listen_graceful,
    static_files_cached;

from std/json import obj, field, list;   // cabe en 100 columnas → una línea
```

El mismo umbral reparte una **cadena de métodos** (el patrón *builder*) de dos o más eslabones: el
receptor se queda en su sitio y cada `.metodo(…)` baja una línea.

```ray
fn to_json(self) -> string {
    render(obj()
        .field("id", self.id)
        .field("slug", self.slug)
        .field("name", self.name))
}

print(s.trim().to_lower());   // cabe → una línea
```

Y reparte las **listas delimitadas** que no quepan —argumentos, parámetros de `fn`, literales de
arreglo, tupla, struct y Map—, con el delimitador de cierre **en su propia línea** (como ya hacían
`struct`, `enum`, `match` y los bloques) y **sin coma final**:

```ray
Result.Ok(
    Reply.Html(
        home.render(
            frame,
            featured[0],
            respond.or_empty(catalog.on_sale(conn, 4)),
            schema.product_count(conn)?
        )
    )
)
```

La regla que separa los dos cierres: **si la forma tiene delimitador propio, cierra en línea propia**;
si no lo tiene —el `;` de un import es un terminador, y el `)` final de una cadena pertenece a la
llamada que la envuelve— el terminador va pegado al último elemento.

### Cápsulas (`mod.ray`)

Un directorio con un `mod.ray` es una **cápsula**: `import geo;` carga `geo/mod.ray`, que define la **cara
pública** del directorio reexportando ítems de sus submódulos. Los submódulos internos quedan **protegidos**
—importarlos desde fuera es un error—, así que la cápsula es una frontera de encapsulación, no solo ergonomía.

```rust
// geo/mod.ray  — su presencia convierte `geo/` en una CÁPSULA. Arma la cara pública
//                reexportando lo que otros pueden usar (el resto queda interno).
pub from geo/formas/circulo import Circulo, area;

// geo/formas/circulo.ray  — submódulo INTERNO de la cápsula
import geo/util;                             // un vecino interno: permitido (vive bajo `geo/`)
pub struct Circulo { radio: int }
pub fn area(c: Circulo) -> int { 3 * util.cuadrado(c.radio) }

// geo/util.ray  — otro submódulo interno; NO se reexporta → privado a la cápsula
pub fn cuadrado(n: int) -> int { n * n }

// main.ray  — desde FUERA solo se ve la cara pública de `geo`
import geo;                                  // carga geo/mod.ray
fn main() -> int {
    let c = geo.Circulo { radio: 4 };        // Circulo, reexportado por la cápsula
    geo.area(c)                              // 3 * 16 = 48  → código de salida
    // import geo/util;  → ERROR: 'geo/util' es interno a la cápsula 'geo'; impórtalo con 'import geo;'
}
```

Un `pub from … import …` (con `pub`) **reexporta**: trae nombres de un submódulo interno y los añade a la
cara pública de la cápsula. Sin `pub`, el `from`-import es privado al `mod.ray`. El ejemplo completo está en
[`examples/capsula/`](examples/capsula/).

Lo que conviene saber al montar un programa por módulos con cápsulas:

- **Los internos se importan por la ruta completa** (`import geo/util;`, no `import util;`), también entre
  hermanos. Un interno puede importar su propia fachada, y dos cápsulas pueden importarse entre sí.
- **Desde fuera, `x.f()` alcanza el contrato.** Una llamada como método sobre un tipo de la cápsula resuelve
  contra lo que la fachada declara o reexporta. Un `pub fn` de un módulo interno es público dentro de la
  cápsula, no fuera.
- **Anidamiento.** `geo/formas/mod.ray` es una cápsula interna a `geo`: desde `geo` se usa por su fachada.
  Un `mod.ray` oculta todos los directorios que tiene debajo; `src/mod.ray` no hace nada.
- **Pruebas.** `tests/*.ray` ven solo el contrato. Las de caja blanca van en un `*_test.ray` dentro de la
  cápsula (`src/geo/util_test.ray`): `ray test` descubre todos los `*_test.ray` de `src/`.
- **Tipos opacos.** `pub from geo/formas import opaque Circulo;` reexporta el struct sin su forma: fuera de
  la cápsula se nombra, se pasa, se compara y se usa con las funciones que la fachada exporta
  (`c.area()`), pero no se construye con un literal, no se desestructura y sus campos no se leen ni se
  escriben. Dentro de la cápsula es un struct corriente. Sin `opaque`, un struct exportado queda abierto
  del todo: no hay visibilidad por campo.
- **El contrato debe poder nombrarse.** Una función exportada que devuelve o recibe un tipo que la cápsula
  no exporta recibe un aviso. Un alias `pub type` en la fachada solo sirve en firmas; para construir o
  casar el tipo hay que reexportarlo con `pub from`.
- **Herramientas.** `ray check` y `ray doc` aceptan el archivo de una fachada o de un interno; `ray doc geo`
  muestra el contrato con lo reexportado.

### Paquetes y dependencias (`ray.toml`)

```toml
[package]
name = "hola"
version = "0.1.0"
description = "Saludos en varios idiomas"        # opcional: lo muestra `ray search`
keywords = ["saludo", "i18n"]                    # opcional: por lo que `ray search` lo encuentra
license = "Apache-2.0"                           # opcional: identificador SPDX (los paquetes oficiales van bajo Apache-2.0)

[dependencies]
textutils = "^1.2"                              # del registro central (rangos semver: 1.2.0, ^1.2, ~1.2.3, *)
geo = "git+https://github.com/user/geo@v1.0.0"  # git directo (ref obligatoria → reproducible)
util = "path:../util"                           # local (no se bloquea; para desarrollo)
```

`ray build`/`run`/`test` resuelven y cachean las dependencias en `.ray-deps/` (con dependencias
**transitivas** y resolución "gana la mayor compatible"). Los rangos: `1.2.0` es esa versión
exacta; `^1.2` admite desde 1.2.0 hasta antes de 2.0.0; `~1.2.3` admite 1.2.x desde 1.2.3; `*`,
cualquiera. El `^` conserva el primer componente distinto de cero, así que en las versiones
`0.x` es más estrecho: `^0.13` admite 0.13.x y **no** 0.15. De cada paquete se instala una sola
versión. Si dos requisitos piden rangos distintos del mismo paquete (tu proyecto `net = "^0.15"`
y una dependencia `net = "^0.13"`), gana la mayor pedida y `ray` avisa de que queda fuera del
rango del otro, que puede no compilar o no funcionar con ella. El lockfile `ray.lock` fija cada dependencia con
su **hash SHA-256** — un contenido alterado se detecta como error de supply-chain.

**Qué proyecto es**: el del `ray.toml` más cercano **subiendo desde el directorio actual**. Si el
directorio actual no está dentro de ningún proyecto y el archivo de la línea de comandos sí
(`ray run tools/src/main.ray` desde la raíz de un repo cuyo proyecto raylang vive en `tools/`),
el proyecto es el del **archivo**: se leen su manifiesto y sus `[dependencies]` igual que desde
dentro. Gestión desde el CLI:

```sh
ray add textutils@^1.2      # añade al manifiesto y descarga
ray add web net db          # varios a la vez: o entran todos o ninguno
ray search json             # busca en el registro (nombre, descripción, palabras clave y módulos)
ray update                  # re-resuelve a las más nuevas compatibles
ray remove textutils
ray registry publish                 # publica TU paquete en el registro (valida + chequea + hashea)
```

Las dependencias **por nombre** se resuelven contra el **índice oficial**
(`github.com/ray-language/ray-index`) **por defecto** — un proyecto recién creado puede hacer
`ray add web` sin configurar nada. Precedencia: `RAY_INDEX` (entorno) → `[registry] index`
(ray.toml) → el oficial. Opt-out explícito (solo deps git/`path:`, sin tocar la red):

```toml
[registry]
index = ""            # sin índice (o exporta RAY_INDEX vacía)
```

El índice solo se consulta al resolver deps por nombre (`ray add`/`search`/`update`, o un
requisito semver en `[dependencies]`); `ray run`/`build` con deps git/`path:` nunca lo tocan.

**Un paquete es la raíz de un repo.** Una dependencia `git+URL@ref` descarga el repo entero a
`.ray-deps/<nombre>/` y lo importa por ese nombre: no hay forma de apuntar a un subdirectorio,
ni el índice la tiene. Un paquete que vive dentro de otro repo (el `packages/web` del monorepo
de raylang, el `elements/` de un design system) se publica como **espejo**: un repo propio con el
paquete en la raíz y un tag por versión, que `ray registry mirror` escribe y etiqueta por ti
(y registra en el índice con `--index`). Es como se publican `net`, `web`, `db`… desde
`packages/`.

**Un paquete que trae una herramienta** (un generador, un verificador, migraciones) la expone
como una función, y la app la invoca desde un archivo puente de tres líneas. `ray run` solo
ejecuta archivos del proyecto, así que no hay un `ray run <dependencia>`: el puente es código
tuyo, se versiona contigo, usa la versión que fija `ray.lock` y corre igual con `ray_run` del
servidor MCP.

```raylang
// tools/modulith.ray — se ejecuta con: ray run tools/modulith.ray check
import modulith/tool;

fn main() -> int { tool.run(args()) }
```

Lo que sea una verificación (el paquete comprueba algo y falla si no se cumple) encaja mejor
como un `@test` que llama a esa función: corre con `ray test`, en CI, sin comando propio.

El flujo completo del **publicador** (empaquetar, el índice, versionado, `yank`, garantías,
espejos desde un monorepo y receta de punta a punta) está en [`PUBLISH.md`](PUBLISH.md).

## 12. La biblioteca estándar

Tres capas (catálogo completo en [`REFERENCE.md`](REFERENCE.md#10-la-biblioteca-estándar-std)):

1. **Builtins + prelude** — disponibles sin `import`: `print`, `to_string`, los métodos de
   string/arreglo/Map, `Option`/`Result`, `parse_int`, `sort`, `assert`…
2. **`std/`** — embebida en el binario, se importa por ruta y se usa calificada:

   ```rust
   import std/math;          // math.gcd(12, 18), math.PI, math.clamp(x, 0, 10)
   import std/text;          // text.capitalize("hola"), text.nfd("café") — normalización Unicode
   import std/charset;       // charset.decode(b, "windows-1252"), encode(s, "shift_jis"), labels() — tablas WHATWG
   import std/sort;          // sort.binary_search(xs, 42), sort.dedup(xs)
   import std/fs;            // fs.read_file("x.txt") -> Result<string, string>, fs.copy_all(src, dst)
   import std/json;          // json.parse(s) -> Result<Json, string>, json.stringify(j)
   import std/regex;         // regex.find_all("\\d+", texto)
   import std/csv;           // csv.parse_csv(src) -> Result<[[string]], string>
   import std/random;        // random.below(6)
   import std/crypto;        // crypto.sha256(b), crypto.hmac_sha256(key, msg), crypto.ed25519_sign(seed, msg)
   ```

   El catálogo: `io` `term` `fs` `process` `time` `units` `random` `math` `bigint` `text` `sort`
   `kv` `keychain` `crypto` (+ `crypto/{md5,aes,des}`) `resilience` `net` `json` `hex` `base64`
   `url` `regex` `csv` `toml` `template` `markdown` `inflate` `deflate` `zip` `huffman` `protobuf`
   `uuid` `collections/{set,deque,stringbuilder,bytesbuilder,dict}` `image` `audio` `media` `ui` `embed`
   `update` `ffi` `pem` `xml` `qr` `charset` `binary` `locale` `midi`
   (firmas en [`REFERENCE.md`](REFERENCE.md#10-la-biblioteca-estándar-std)).

   Una app de escritorio (`std/ui`) habla con el sistema sin rodeos: `platform()` en la
   prelude dice en qué SO corre (`"macos"`/`"linux"`/`"windows"`), `ui.open_path(p)` abre un
   archivo con su aplicación, `ui.open_url(u)` abre una web `http(s)` o un `mailto:` en el
   navegador del sistema (el inicio de sesión OAuth de una app), `ui.haptic("success")` hace vibrar
   el teléfono (y el trackpad Force Touch en macOS; en Linux/Windows no hace nada),
   `ui.system_sounds("alarm")` lista los tonos del sistema y `ui.play_system_sound(id)` toca uno
   (solo en Android: iOS no deja usarlos, allí la app trae su propio archivo), `ui.reveal(p)` lo muestra en el gestor de archivos y
   `ui.clipboard_write`/`clipboard_read` mueven texto por el portapapeles (también desde una
   app de terminal en macOS y Windows). Nada de eso pasa por una shell. Una ventana se abre
   donde se le pida, sin saltar después: `ui.place_at(ui.options(800, 600), x, y)` o
   `ui.cascade(o)`, escalonada respecto a la anterior como hace una app de documentos; y
   `ui.frame(h)` dice dónde está. Para recordar el marco de cada ventana no hace falta sondear:
   el evento `"frame"` llega cuando el usuario termina de moverla o redimensionarla
   (`ui.event_frame(e)` da la tupla), y `ui.screens()` dice el área útil de cada pantalla, la
   principal primero, para comprobar que un marco guardado sigue cabiendo antes de reabrir con
   `place_at`. Si la página lleva su propio tema claro/oscuro, `ui.set_appearance(h, "dark")`
   (o `"light"`/`"system"`; `h = 0` para toda la app) hace que los menús contextuales, los
   diálogos y la barra de título nativos lo sigan. `ui.rename_menu("File", "Archivo")` traduce la
   barra de menús sin reiniciar. Los colores que piden el fondo, la barra de título y el acento
   pueden ser los que calcula la página (`getComputedStyle(el).backgroundColor` tal cual:
   `rgb()`, `hsl()`, `oklch()`…). Una ventana avisa con el evento `"fullscreen"` cuando entra o
   sale de pantalla completa, y `ui.is_fullscreen(h)` lo dice en cualquier momento.
   `ui.backend()` dice con qué se abren las ventanas (`"native"`, `"headless"` o `"http"`), y la
   página lo lee en `window.ray.backend`: con `RAY_UI_BACKEND=http` los diálogos y menús nativos
   no se ven en el navegador y conviene dibujarlos en la página.

   Lo que un programa suele acabar escribiendo a mano ya está: `regex.escape(s)` vuelve literal
   un texto dentro de un patrón; `url.normalize(s)` deja dos grafías del mismo recurso iguales
   (esquema y host en minúsculas, sin el puerto por defecto, sin `.`/`..`) y `url.escape_unsafe`
   escapa solo lo que no puede ir en una URL; `resilience.retry_if(p, is_retryable, f)` reintenta
   solo los errores que lo merecen y `retry_with` deja al llamador decidir la espera (un
   `Retry-After`) o rendirse con `resilience.STOP`; `std/binary` lee y escribe enteros y floats
   de 16/32/64 bits en los dos órdenes de octetos (`binary.u32be(data, 4)`,
   `binary.push_u16le(b, n)`); `charset.decode_lossy` sustituye lo indescifrable y dice cuántas
   veces; y `std/locale` da los idiomas del usuario (`locale.preferred_languages()`,
   `locale.pick(["es", "en"], "en")`) para los textos que salen del programa y no de la página.

   `std/url` trocea y resuelve URLs según la RFC 3986: `url.parse(s)` da esquema, host, puerto,
   ruta, query y fragmento tal como se escribieron, y `url.resolve("https://api.x/v1/users",
   "../health")` hace lo que un navegador con un enlace relativo o un `Location`. Para las query
   strings con claves repetidas, `url.parse_query_pairs` conserva el orden. En `std/json` un número
   es un `float`: un id de 64 bits no cabe exacto, así que `json.get_int` da `None` por encima de
   2^53 − 1 y `json.raw_at(text, "/data/0/id")` lee el TEXTO del valor con todos sus dígitos.
   Cuando el orden de las claves o los números exactos importan (un documento que escribe una
   persona, como un OpenAPI), `json.parse_doc` devuelve un `json.Doc`: los miembros en orden, cada
   número con su texto, y `render_doc` lo devuelve tal cual. El paquete `yaml` lee YAML a ese mismo
   tipo, así que el mismo código sirve para las dos formas.

   `std/regex` trae **dos dialectos**: el propio (`compile`/`search`/…, motor lineal escrito en
   raylang, sin look-around) y el **Oniguruma** de `regex.onig` — el que usan los
   `.sublime-syntax`, Ruby y TextMate — con look-around, backreferences, `\G`, grupos atómicos y
   posesivos, `\p{…}`, flags en línea. Va sobre el motor nativo (`fancy-regex`) en los tres
   motores y está pensado para el bucle de un tokenizador: compila una vez y pregunta por posición.

   ```rust
   import std/regex;
   let re = regex.onig("(?<key>\\w+)\\s*=\\s*(?=\\d)(\\d+)").unwrap();   // Err si el patrón es inválido
   match (re.search_from(linea, 0)) {            // desde el carácter 0; \G casa ahí
       Option.Some(m) => {
           let clave = regex.group_str(m, linea, 1).unwrap_or("");
           print("${m.start}-${m.end} ${clave}");
       },
       Option.None => print("sin match"),
   }
   re.match_at(linea, 4)                          // anclado: el match debe EMPEZAR en 4 (lo que quiere un tokenizador)
   ```

   Ojo a la semántica Oniguruma: `^`/`$` son anclas de **línea** y `.` no casa `\n` (salvo `(?m)`).
   Un patrón catastrófico no cuelga el programa: al superar el presupuesto de backtracking la
   búsqueda panica con `regex: backtrack limit exceeded …`. En el binario nativo `onig` exige la
   feature `regex` del runtime (con `--without regex` la función cae en el stub nativo).

3. **Paquetes** (`net`, `web`, `rpc`, `db`, `tz`, `cron`, `mcp`, `llm`, `agent`, `oidc`, `yaml`, `zip`) — no embebidos; se declaran como dependencia (§14).

## 13. I/O y sistema

### Consola sin salto de línea (`std/io`)

`print`/`eprint` siempre añaden `\n`. Para prompts, barras de progreso o secuencias de escape de
terminal está `std/io`:

```rust
import std/io;

fn main() -> int {
    let _ = io.write("¿Continuar? [s/n] ");   // sin salto…
    let _ = io.flush();                       // …y flush: stdout va con buffer
    match (input()) {
        Option.Some(r) => print("dijiste: " + r),
        Option.None => print("EOF"),
    }
    let _ = io.write_bytes(b"\x1b[1mnegrita\x1b[0m\n"); // bytes crudos (escapes ANSI)
    let _ = io.ewrite("aviso sin salto en stderr");        // stderr: sin buffer, sin flush
    0
}
```

Las tres escrituras devuelven `Result<int, string>` (nº de caracteres/bytes). Regla práctica: tras
`write`/`write_bytes` sin `\n`, llama `io.flush()` si necesitas ver la salida ya; `ewrite` no lo
necesita. El orden entre `print` e `io.write` es siempre el del programa, también en el binario
nativo.

### Leer stdin por bytes (`io.read`)

`input()` lee líneas; `io.read` lee **octetos** — la pieza para teclas, protocolos por stdin o
consumir un pipe a trozos:

```rust
import std/io;

fn main() -> int {
    // Bloquea LA FIBRA (las demás siguen corriendo), no la VM:
    match (io.read(64)) {                       // hasta 64 octetos; None = EOF
        Option.Some(b) => print("llegaron " + to_string(b.len())),
        Option.None => print("fin de la entrada"),
    }
    // Con plazo (0 = sondeo puro): tres desenlaces distintos.
    match (io.read_timeout(64, 50)) {
        io.ReadResult.Data(b) => print(b.len()),
        io.ReadResult.Eof => print("eof"),
        io.ReadResult.TimedOut => print("nada en 50 ms"),
    }
    0
}
```

Dos reglas: **un solo lector** de stdin a la vez, y no mezclar `io.read` con `input()`/
`fs.read_line` sobre stdin en el mismo programa (aquéllos leen con buffer de líneas; esto lee el fd
crudo — cada uno dejaría de ver lo que retiene el otro).

### El terminal (`std/term`)

La pieza para TUIs: modo crudo, tamaño y teclas decodificadas. `examples/term/keys.ray` es la
demo completa; el esqueleto:

```rust
import std/io;
import std/term;

fn main() -> int {
    if (!term.is_tty(0)) { print("necesito una terminal"); return 1; }
    match (term.size()) {
        Option.Some(wh) => print("terminal de ${wh.0}x${wh.1}"),
        Option.None => { },
    }
    let r = term.raw(fn() -> int {          // modo crudo; restaura SIEMPRE (también si f falla)
        var go = true;
        while (go) {
            match (term.read_key()) {        // bloquea la FIBRA, no la VM
                Option.Some(k) => {
                    match (k) {
                        term.Key.Char(c) => { if (c == 'q') { go = false; } },
                        term.Key.Up => { let _ = io.write("↑\r\n"); let _ = io.flush(); },
                        _ => { },
                    }
                },
                Option.None => { go = false; },
            }
        }
        0
    });
    0
}
```

Tres cosas que saber del modo crudo: no hay eco ni Ctrl-C (decide tu programa: `read_key` los
entrega como `Key.Char`/`Key.Ctrl`); no hay OPOST, así que las líneas terminan con `\r\n`
explícito; y la restauración está garantizada al salir del proceso — también ante `SIGHUP`/
`SIGINT`/`SIGTERM` con disposición por defecto (se restaura y la señal sigue su curso; si tu
programa las maneja con `signals()`, la restauración vuelve a ser cosa de su salida normal) —
salvo `kill -9`, como en cualquier programa de terminal (`reset` lo arregla). Para redimensionamiento,
`select` sobre `signals()` + `term.size()`: SIGWINCH (28) llega por el canal de señales al
redimensionar la ventana.

Para **alinear columnas** cuando el texto puede llevar CJK, kana o emoji, `s.len()` (cuenta
caracteres) da la respuesta equivocada — un `日` ocupa DOS celdas, un combinante cero. `term.width`
da el ancho real en celdas, y `term.fit`/`term.fit_right` construyen la columna (truncan sin partir
un carácter ancho y rellenan a la anchura exacta):

```rust
for row in rows {
    // nombre a 20 celdas (izquierda), tamaño a 8 (derecha) — cuadra con CJK o emoji dentro
    print(term.fit(row.name, 20) + term.fit_right(to_string(row.size), 8));
}
```

Y la **entrada oculta** para passphrases/tokens, sin artesanía sobre `raw`:

```rust
match (term.read_hidden("passphrase: ")) {   // prompt a stderr; nada se ecoa
    Result.Ok(secret) => open_vault(secret), // Backspace edita (un carácter UTF-8 completo)
    Result.Err(e) => print(e),               // Ctrl-C = "interrupted"; sin tty = Err limpio
}
```

Es un wcwidth pragmático (control/combinantes → 0, ancho-Este-Asiático y emoji → 2, resto → 1); no
intenta resolver secuencias emoji ZWJ/VS16, cuyo ancho depende del terminal. Portable: no necesita
un tty (es cálculo puro), así que sirve también para medir texto que no vas a imprimir.

**Terminal gráfico**: para dibujar imágenes (sixel/kitty) hace falta saber cuánto mide una
celda y qué soporta el terminal. `term.size_px()` da el área en píxeles (`None` si el terminal no
la reporta — muchos dejan los campos en 0) y `term.cell_px()` el tamaño de una celda (área ÷
rejilla). `term.capabilities()` devuelve `{ truecolor, colors_256, sixel, kitty_graphics }`:
con stdin y stdout en tty pregunta al PROPIO terminal (una query DA1 para sixel y la sonda APC
de gráficos kitty en la misma sesión raw, plazo ~150 ms; bajo tmux la sonda responde
`false`, que es lo correcto: el multiplexor se traga los APC y no podrías dibujar); sin tty,
`kitty_graphics` cae a la pista de entorno (`TERM`/`KITTY_WINDOW_ID`) y truecolor/256 siempre
salen de `COLORTERM`/`TERM`. Todo lo indetectable es `false`: elige el peldaño más alto
disponible y degrada sin adivinar. Los parsers de las respuestas (`parse_device_attributes`,
`parse_graphics_reply`) son puros, por si hablas con el terminal por tu cuenta.

### Imágenes (`std/image`)

"Cargo un sprite.png" en tres líneas — la salida siempre es RGBA8 (4 octetos por píxel), venga
lo que venga en el archivo:

```rust
import std/image;
import std/fs;

let data = fs.read_file_bytes("sprite.png")?;
let img = image.decode_png(data)?;          // Image { width, height, pixels: bytes RGBA8 }
let alpha = img.pixels[(y * img.width + x) * 4 + 3];
```

Soporta los tipos de color y profundidades del formato (paleta con transparencia incluida; los
canales de 16 bits se reducen a 8), verifica el CRC de cada chunk y acota la descompresión
(anti-bomba). Un PNG corrupto o truncado es un `Err` con mensaje, nunca un crash; el entrelazado
Adam7 (raro en assets) se rechaza con error claro. Combinado con `term.cell_px()` y
`term.capabilities()` tienes las tres piezas para dibujar sprites en un terminal sixel/kitty.

El camino inverso también existe: `encode_png(img)` escribe un `Image` RGBA8 como PNG, así
que un sprite generado por código (o una captura del framebuffer de tu juego) se guarda sin
salir de raylang:

```rust
var px: [int] = [];
// … 4 octetos por píxel (R, G, B, A), filas de arriba a abajo …
let sprite = image.Image { width: 16, height: 16, pixels: bytes_of(px) };
fs.write_file_bytes("sprite.png", image.encode_png(sprite)?)?;
```

Lo que sale es el mismo formato que `decode_png` produce (RGBA de 8 bits, sin entrelazado),
de modo que decodificar lo codificado devuelve los píxeles exactos; el tamaño de `pixels`
tiene que ser `width * height * 4` o la llamada devuelve `Err`.

### Sprites en el terminal (kitty graphics, `std/term`)

Con las tres piezas juntas, dibujar es una llamada (protocolo kitty graphics: kitty,
Ghostty, WezTerm):

```rust
import std/term;
import std/image;
import std/fs;

let caps = term.capabilities();
if (caps.kitty_graphics) {
    let img = image.decode_png(fs.read_file_bytes("sprite.png")?)?;
    let _ = term.draw_image(1, 10, 5, img);      // id 1, celda (col 10, fila 5), 1-based
}
```

El patrón de juego es **transmitir una vez, colocar por frame**: `transmit_image(id, img)`
sube los píxeles al terminal (una vez, al cargar el nivel) y `place_image(id, col, row,
cols, rows)` los muestra — son ~30 octetos por frame, y `cols`/`rows` escalan a celdas (`0` =
tamaño natural). `draw_image` es la conveniencia que hace ambas; `draw_png(id, col, row,
data)` manda el PNG tal cual (el terminal lo decodifica — los bytes viajan comprimidos: lo
suyo para assets de `std/embed` o disco). `clear_image(id)` quita la imagen de pantalla (el
terminal CONSERVA los píxeles: re-colócala sin retransmitir) y `clear_images()` limpia todas.
Los ids los eliges tú (`> 0`) — estables entre frames, como los assets de tu juego.

Tres cosas del contrato: las funciones **emiten aunque no haya tty** (un pipe puede ser una
captura o un replay) — consulta `capabilities().kitty_graphics` antes de dibujar; todos los
comandos van en silencio (`q=2`) y sin mover el cursor, así que conviven con una TUI en modo
crudo; y bajo tmux/screen no hay dibujo (los multiplexores se tragan los APC — la sonda de
capabilities ya lo detecta). Para lo que la superficie no cubre (animación, z-index),
`kitty_chunks(control, payload)` es el ladrillo puro: monta cualquier comando del protocolo
con el troceo reglamentario. Demo: `ray run examples/term/sprite.ray`.

### «Now Playing» y controles del sistema (`std/media`)

Un reproductor no solo suena: aparece en la pantalla de bloqueo y el Centro de control, y
obedece a los botones de los auriculares y del teclado. Dos llamadas y un evento:

```rust
import std/ui;
import std/media;

media.controls(["play", "pause", "next", "previous", "seek"])?;   // una vez, antes de sonar
var t = media.track("Blue in Green", "Miles Davis", "Kind of Blue");
t.duration_ms = 337000;
t.artwork = cover_png;                 // PNG/JPEG; vacío = sin carátula
media.now_playing(t)?;                 // y otra vez en cada cambio: pausa, salto, pista nueva
// En el bucle de eventos de std/ui:
match (ui.next_event()) {
    Result.Ok(e) => if (e.kind == "media") {
        match (e.tag) {              // "play" | "pause" | "toggle" | "next" | "previous" | "stop" | "seek:<ms>"
            "toggle" => toggle_pause(),
            "next" => next_track(),
            _ => if (e.tag.starts_with("seek:")) { seek_to(e.tag.substring(5, e.tag.len())) },
        }
    },
    Result.Err(_) => {},
}
```

El sistema extrapola la posición mientras `playing` es `true`: no hace falta publicar cada
segundo, solo cuando algo cambia. Funciona en macOS e iOS (en iOS con
`[ios] background_audio = true`, que activa la sesión `playback`; con
`audio_session = "playback_mix"` iOS deja los controles de la pantalla de bloqueo a la otra app
que esté sonando), en Android (una `MediaSession`
y la notificación de reproducción del shell de `ray bundle --android`; regenera el shell si es de
antes de 1.27.59) y en Linux (MPRIS por D-Bus: `playerctl`, los applets del escritorio y las
teclas multimedia; hace falta GLib y un bus de sesión) y en Windows (los System Media Transport
Controls: el panel que aparece junto al volumen y las teclas multimedia).

### Notificaciones (`std/notify`)

Una notificación del sistema, ahora o programada, en el teléfono y en el escritorio con el mismo
código. Pide el permiso cuando el usuario active lo que lo necesita, no al arrancar; comprueba
`status()` antes de fiarte, porque puede revocarlo en Ajustes.

```rust
import std/ui;
import std/notify;

if (notify.status()? != "granted") {
    print(notify.request_permission()?);          // "granted" | "denied" | "provisional"; espera al usuario
}
notify.create_channel(notify.Channel { id: "orders", name: "Pedidos", description: "", importance: "high", sound: "" })?; // Android; Ok en los demás
// Sonido propio: `n.sound_name = "alarm"` (iOS, un archivo de `[ios] sounds`) o `sound: "alarm"` en el canal
// (Android, un archivo de `[android] sounds`, sin extensión).
var n = notify.message("Pedido enviado", "Llega el viernes");
n.id = "order-42";                                 // repetir el id sustituye la anterior
n.channel = "orders";
n.data = "{\"order\":42}";                        // vuelve en la pulsación
n.actions = [notify.action("track", "Seguir")];    // botones; su id vuelve en la pulsación
notify.show(n)?;                                   // ahora
notify.schedule(n, notify.Trigger.After(3600, false))?;   // o dentro de una hora…
notify.schedule(n, notify.Trigger.Daily(9, 0))?;          // …o cada día a las 9 (hora local)
// En el bucle de eventos de std/ui:
match (ui.next_event()) {
    Result.Ok(e) => if let Option.Some(t) = notify.event_tap(e) {
        open_order(t.id, t.action, t.data);        // action "" = la notificación; "track" = el botón
    },
    Result.Err(_) => {},
}
```

Las claves por plataforma: en iOS y en un `.app` de macOS es `UNUserNotificationCenter` (si nunca
pediste el permiso, `show` y `schedule` lo piden sin esperar y la notificación sale —o queda
programada— cuando el usuario acepta; hasta entonces `pending()` no la lista); en
Android las programadas se muestran con la app cerrada y sobreviven al reinicio, y son inexactas
—minutos de margen— salvo que `ray.toml` declare `[android] exact_alarms = true` (para apps cuya
función lo exige: alarmas, recordatorios); en Linux y en un binario suelto de macOS solo hay
`show` inmediato; Windows aún no. Una pulsación que abre la app desde cero queda encolada antes de
`main`, así que lee los eventos pronto. Para probar sin ventanas: `RAY_UI_BACKEND=headless` traza
cada llamada y `RAY_UI_NOTIFY_CLICK=1` «pulsa» cada notificación al mostrarla.

Los errores son texto, pero no hace falta leerlo: `notify.error_kind(e)` dice si es que aquí no se
puede (`Unavailable`: programar en Linux o desde un binario suelto), que el usuario no lo permite
(`Denied`), que la hora ya pasó (`Past`) o que la notificación está mal formada (`Invalid`).

### Alarmas (`std/alarm`)

Una notificación suena una vez. Una **alarma** suena en bucle, con el volumen de alarma del
teléfono, hasta que alguien responde — también con la pantalla bloqueada y con la app cerrada,
porque quien la hace sonar es el sistema:

```rust
import std/alarm;
import std/ui;

fn run() -> Result<int, string> {
    let w = ui.open("Pastillas", "ray://app/index.html", 400, 700)?;
    alarm.request_permission()?;                 // Android 13+: el diálogo de notificaciones
    var a = alarm.message("Hora de tu medicamento");
    a.id = "med-8";
    a.sound = "melody";                          // un archivo de [android] sounds, sin extensión
    a.snooze_minutes = 10;
    a.stop_label = "Ya la tomé";
    a.snooze_label = "Posponer";
    a.data = "dose-1";
    alarm.schedule(a, alarm.Trigger.Daily(8, 0))?;   // también At(unix) y Weekly([1, 3, 5], 8, 0)
    while (true) {
        let e = ui.next_event()?;
        match (alarm.event_response(e)) {
            Option.Some(r) => print(r.id + ": " + r.action),   // "stop", "snooze", "timeout", "missed" o tu `action`
            Option.None => {},
        }
    }
    Result.Ok(0)
}
```

Una alarma puede llevar además **un botón propio**: `a.action = "taken"` y `a.action_label =
"Ya la tomé"` lo añaden, y su respuesta llega como `r.action == "taken"`, distinta de «detener».
En Android es el primer botón; en iOS ocupa el sitio de posponer. Con `a.action_opens = true`
el botón además abre la app.

- **Android**: funciona con el shell de `ray bundle --android`. La respuesta de una alarma que
  sonó con la app cerrada espera en la cola y llega en el siguiente arranque. El shell declara
  los permisos de alarma solo si el programa importa `std/alarm` (Google Play los reserva a
  apps de alarma y calendario). En Android 14+ la pantalla completa sobre el bloqueo depende de
  que el sistema conceda el «full-screen intent»; si no, la alarma suena igual y se responde
  desde la notificación.
- **iOS 26 o posterior**: AlarmKit. La alerta la pinta y la hace sonar el sistema, también en
  silencio y con un modo de concentración activo, con los botones de la alarma; el permiso es
  un diálogo del sistema (`alarm.request_permission()`, con la app en primer plano) y su texto
  sale de `NSAlarmKitUsageDescription` (`ray bundle` pone uno por defecto; el tuyo va en
  `[app.plist]`). `sound` nombra un archivo de `[ios] sounds`. Las respuestas son `"stop"` y
  `"snooze"`; `max_minutes` no aplica (lo decide el sistema). Si la alarma suena con la app
  cerrada, el sistema la despierta en segundo plano al tocar un botón y el programa recibe el
  evento ahí mismo. Los botones solo llegan al programa en una app **firmada con un team**
  (`[ios] development_team`): un build de simulador sin firma (`CODE_SIGNING_ALLOWED=NO`)
  suena y se detiene, pero no entrega la respuesta.
- **iOS anterior a 26**: no hay alarmas de sistema. `alarm.status()` devuelve `"unsupported"` y
  `schedule` un `Err`: comprueba el estado y cae a `std/notify` con `sound_name`, que suena una vez.
- **En un iOS sin alarmas**, el rodeo para que una melodía suene a su hora es mantener
  vivo el programa: `[ios] background_audio = true` y una salida de `std/audio` abierta (aunque
  reproduzca silencio) mientras la app está en segundo plano, y tocar la melodía desde el
  programa. Límites: no sobrevive a que el usuario cierre la app desde el selector ni a que iOS
  la termine, gasta batería, y una sesión de audio que solo reproduce silencio es un uso que la
  revisión de la App Store puede cuestionar.

### Sonido (`std/audio`)

Salida PCM al dispositivo, con la **contrapresión como pacing**: `write` aparca la fibra cuando
el dispositivo va lleno, así que sintetizas tan rápido como puedas y el tempo lo pone el
hardware — sin relojes, sin `sleep`:

```rust
import std/audio;

let h = audio.open(44100, 2)?;        // s16le entrelazado, dispositivo por defecto
while (playing) {
    let chunk = synthesize_next();    // bytes s16le — p. ej. 50 ms por iteración
    audio.write(h, chunk)?;           // aparca si el dispositivo va lleno: el pacing es este
}
audio.drain(h)?;                      // espera a que suene lo escrito (final sin corte)
let _ = close(h);
```

Si el juego es rítmico, pide la latencia que necesitas: `audio.open_latency(44100, 2, 30)` (en
ms, 3–1000; `0` = el default de `open`) dimensiona el anillo, los buffers del dispositivo, el
chunk del alimentador y la cola entre tu programa y el dispositivo: `write` aparca cuando hay
~esa latencia encolada EN TOTAL (el presupuesto se reparte entre las etapas: la cola
del programa ½, el anillo del backend ¼ y los buffers del dispositivo ¼). A tasas bajas mandan los
suelos de ~2 KiB por etapa (22050 Hz mono con 30 ms ≈ 120–140 ms en cola). Y para sincronizar visuales con lo que SUENA, `audio.played_ms(h)`
devuelve la posición real de reproducción según el backend — siempre algo por detrás de lo
escrito, que es lo que hace falta para pintar el compás exacto. `audio.queued_ms(h)` dice
cuánto de lo escrito aún no ha sonado: la muestra que suena es «escritas − queued», también
después de un `flush` o de un hueco.

«Sonado» quiere decir entregado al dispositivo. Entre el dispositivo y el altavoz queda la
latencia del propio dispositivo (su conversor, su procesado), y lo mismo entre el micrófono y lo
que entrega `audio.read`. `audio.device_latency_ms(h)` dice cuánta declara el dispositivo de una
salida o de una entrada abierta; un programa que graba sobre lo que suena alinea la toma
restando las dos. Hoy la da macOS; en los demás sistemas devuelve `Err`, que hay que leer como «desconocida», no
como cero. Es lo que el dispositivo
dice de sí mismo —unos auriculares Bluetooth o un conversor externo pueden tardar más—, así que
conviene dejarle además al usuario un ajuste manual.

En el teléfono, una alarma o una indicación hablada suele sonar encima de la música de otra app.
`audio.duck_others(true)` le baja el volumen a esa música mientras suena lo tuyo y
`audio.duck_others(false)` se lo devuelve; en el escritorio no hace nada.

Backends: AudioQueue en macOS, ALSA en Linux (cargada en runtime: sin `libasound` el `open` da
un `Err` claro) y AAudio en Android (≤50 ms de latencia pide el modo LOW_LATENCY). Con `RAY_AUDIO_SINK=null` en el entorno, un sumidero de tiempo real "reproduce"
en silencio — para tests y CI sin tarjeta de sonido. `audio.underruns(h)` dice cuántas veces se
quedó la salida sin datos (cada una es un corte audible): un test lo comprueba tras `drain` y
exige 0; lo cuentan ese sumidero y macOS/iOS, y en el resto da `Err`. En el binario nativo, `--without audio` lo
excluye. La música reactiva de un juego es el caso de diseño: cada iteración del bucle sintetiza
lo que toca según el estado, y el dispositivo marca el compás.

**Grabar** es el espejo: `open_input` abre el micrófono (o la interfaz de audio por defecto) y
`read` devuelve lo capturado, aparcando la fibra hasta que haya datos — el bucle de grabación
tampoco necesita reloj:

```rust
import std/audio;
import std/collections/bytesbuilder;

let mic = audio.open_input(48000, 1, "s16le", 0)?;   // mono, s16le, bloques por defecto
let take = bytesbuilder.new();
while (recording) {
    let block = audio.read(mic)?;     // frames enteros; aparca hasta que llegan
    take.push(block);
}
let _ = close(mic);                   // para la captura
```

El dispositivo captura a su ritmo, lo leas o no: lo que no se lee en cosa de un segundo se
descarta (por frames enteros, sin desalinear el flujo). `audio.recorded_ms(mic)` es el reloj de
captura; junto con el `played_ms` de una salida sirve para alinear una toma con lo que sonaba.
Funciona en macOS, iOS (con `[ios] audio_session = "play_and_record"`), Linux (ALSA), Android
(con `[android] record_audio = true`) y Windows. La primera vez el sistema pide permiso de
micrófono: sin él, en macOS e iOS la entrada entrega silencio, y en Android y Windows
`open_input` da `Err`. Una app de macOS empaquetada con `ray bundle` debe declarar el texto del
permiso en `[app.plist]` (`NSMicrophoneUsageDescription = "…"`), y si va firmada con el runtime
endurecido, el entitlement `com.apple.security.device.audio-input`. Para tests, `RAY_AUDIO_SOURCE=tone` (un La de 440 Hz) o `=null` (silencio)
sustituyen al dispositivo.

**Tocar en directo.** Un hint por debajo de 20 ms pide baja latencia. En macOS la salida va
entonces directa al dispositivo, con búferes de 32 a 128 frames, y la cola entre `write` y el
altavoz queda en torno al hint: unos 4 ms con `5`, 8 ms con `10`. La entrada hace lo mismo:
`open_input(48000, 1, "f32le", 5)` entrega bloques de 32 frames cada milisegundo, si pides la
frecuencia y los canales del dispositivo (`audio.devices()` los dice). A cambio no hay rampas
anti-clic ni margen: escribe bloques pequeños (64–256 frames) y a tiempo, y mira `underruns` en
`RAY_AUDIO_TRACE=1`. En el resto de sistemas el hint se acepta y cada uno lo sube a su suelo.

**Elegir el dispositivo.** `open` y `open_input` usan el dispositivo por defecto del sistema.
`audio.devices()` lista los que hay, y `open_device` / `open_input_device` abren uno concreto
por su `id`:

```rust
for d in audio.devices() {
    print("${d.name}: ${d.input_channels} in, ${d.output_channels} out, ${d.transport}");
}
let usb = audio.devices().filter(
    fn(d: audio.Device) -> bool { d.transport == "usb" && d.output_channels > 0 }
);
let out = audio.open_device(usb[0].id, 48000, 2, "s24le", 40)?;
```

`transport` dice cómo está conectado (`"builtin"`, `"usb"`, `"bluetooth"`…): una salida
Bluetooth necesita una latencia mayor que una por cable — por debajo de unos 80 ms crepita —,
y con este campo el programa puede elegirla. En iOS la lista sale vacía: el sistema decide por
dónde suena.

Para reaccionar cuando se enchufa o se desenchufa algo, `audio.watch()` da un handle y
`audio.next_change(h)` aparca la fibra hasta que la lista cambia; entonces se vuelve a llamar a
`audio.devices()`. Si desaparece el dispositivo de una salida, en macOS depende de cómo se
abrió. Una abierta sin elegir dispositivo se muda sola al nuevo por defecto (lo que estaba
encolado en el viejo se pierde y la posición sigue su cuenta): el programa no tiene que hacer
nada, y si por un momento no hay ningún dispositivo la salida calla hasta que aparezca uno. Una
abierta con `open_device` termina: `write` da `Err("audio: the output device was disconnected")`
y el programa abre otra. En los demás sistemas la salida no avisa: allí hay que enterarse por
`next_change`. En los tests, `RAY_AUDIO_DEVICES=a,b` declara los dispositivos
que lista `devices()`, y abrir otro id con el sumidero de pruebas es `Err`.

La baja latencia necesita que el flujo vaya a la frecuencia del propio dispositivo
(`Device.sample_rate`); si otra app se la cambia, el sistema convierte y los bloques pasan a ser
los del ciclo del dispositivo. En macOS `audio.set_sample_rate(id, 48000)` la fija, como hace un
DAW al abrir un dispositivo: es el ajuste del sistema, lo comparten las demás apps y se queda
puesto. Se llama antes de abrir, y `next_change` avisa también cuando la frecuencia cambia. En
los demás sistemas devuelve `Err`: allí se abre a la frecuencia que diga `devices()`.

### MIDI (`std/midi`)

Un teclado, un controlador o un sintetizador conectados al equipo son puertos MIDI: `inputs()` y
`outputs()` los listan, y cada uno se abre por su `id`. Leer aparca la fibra hasta que llega un
mensaje, así que un bucle sobre `read` no sondea nada:

```rust
import std/midi;

for p in midi.inputs() { print("${p.id}  ${p.name}"); }

let keys = midi.open_input(midi.inputs()[0].id)?;
while (true) {
    let msg = midi.read(keys)?;               // aparca hasta el siguiente mensaje
    if (msg.data[0] & 0xf0 == 0x90 && msg.data[2] > 0) {
        print("nota ${msg.data[1]} a los ${msg.timestamp_ns / 1000000} ms");
    }
}
```

`msg.data` son los octetos MIDI tal cual (el de estado primero) y `msg.timestamp_ns` es cuándo
los recibió el sistema, en un reloj monótono: sirve para medir el tiempo entre notas, no para
compararlo con la hora. Enviar es `midi.send(out, b"\x90\x3c\x64")` sobre un `open_output`.

Un programa también puede **ofrecer** puertos: `midi.create_output("Mi secuenciador")` aparece
en los demás programas como una fuente MIDI, y `midi.create_input("Mi sinte")` como un destino.
Para enterarse de que se enchufó o se quitó un dispositivo, `midi.watch()` y
`midi.next_change(h)`, que aparca hasta que cambia la lista. `close(h)` cierra cualquiera de
estos handles.

Funciona en macOS, iOS, Linux (el secuenciador de ALSA) y Windows. Windows no tiene puertos
virtuales: `create_input` y `create_output` dan `Err`, y para conectar dos programas hace falta un
driver de bucle (loopMIDI). En Android funciona dentro de la app empaquetada, con los
dispositivos USB y los Bluetooth que el sistema ya tenga emparejados; tampoco hay puertos
virtuales.

### Assets del proyecto (`std/embed`)

Los archivos que tu programa necesita llevar consigo (css, imágenes, fuentes, el `dist` de un
frontend): declara los directorios en el `ray.toml` y léelos por clave — **el mismo espacio de
nombres en todos los motores**:

```toml
[native]
embed = ["assets"]
```

```rust
import std/embed;

let css = embed.read("assets/app.css")?;   // bytes; clave = ruta desde la raíz, con "/"
let keys = embed.list()?;                  // orden lexicográfico (parte del contrato)
```

En `ray run` los archivos se leen **en vivo del disco** (editas y recargas — dev); `ray build
--native` los **hornea dentro del binario** (`--embed dirs` añade directorios ad-hoc): el
binario es autocontenido y corre desde cualquier directorio — lo que una app de escritorio
empaquetada necesita (Finder lanza con `cwd=/`). Las claves son strings exactos: sin `..`, sin
plegado de mayúsculas, ocultos excluidos. Para servirlos por HTTP, el framework web trae
`app.static_embedded("/static/", "assets")` — mismo saneo, ETag (de contenido: idéntico entre
motores), 304 y Range que `static_files`. Bajo `ray dev`, un cambio en un asset **no
reinicia** el programa (la lectura ya es en vivo): el supervisor recarga el navegador directo
por el hub de live-reload.

**Un paquete también lleva assets.** El `[native] embed` de cada dependencia (por `path:` o
descargada en `.ray-deps/`) entra al mismo espacio **bajo el nombre del paquete**: un design
system `elements` con `embed = ["assets"]` aporta `elements/assets/index.js`, que la app lee con
`embed.read` y sirve en su ventana con `ui.mount_embed_at("ray-elements", "elements/assets")` — en
vivo con `ray run`, horneado en el binario nativo y en el bundle, sin copiar nada. El propio
paquete lee sus archivos por esa misma clave.

**Un paquete también puede traer un paquete npm para las páginas.** Si su `ray.toml` declara

```toml
[web]
package = "web"   # un directorio con su package.json: name + exports
```

las páginas de la app lo importan **por su nombre npm**, igual que con un bundler —
`import "@raylang/elements/button"`, `import { enableRaylang } from "@raylang/elements/core"` —
sin que la app escriba nada:

- `std/ui` lo sirve en `ray://app/node_modules/<nombre npm>/` (donde lo pondría npm; las hojas
  de estilo se enlazan por esa ruta: `href="/node_modules/@raylang/elements/tokens.css"`) y a cada
  página HTML de `ray://app/` le inyecta, justo tras `<head>`, un **import map** construido con
  los `exports` del `package.json` (un patrón como `"./strings/*": "./strings/*.js"` da una entrada
  por archivo). `ui.import_map()` lo devuelve; una página con su propio
  `<script type="importmap">` se sirve tal cual (copia ahí las entradas). En vivo con `ray run`,
  horneado en el binario nativo y en el bundle: el espacio embed lo lleva como
  `node_modules/<nombre npm>/…`.
- `ray run`, `ray fetch` y `ray update` lo **enlazan** en `node_modules/<nombre npm>` de la app
  (symlink; junction en Windows), siempre a la copia de la dependencia — `path:` o `.ray-deps/`
  —, así que el editor resuelve los mismos imports con sus tipos y va a su definición. Añade
  `node_modules/` al `.gitignore` (`ray new` ya lo trae). Como en cualquier plantilla de Vite,
  dos archivos fijos hacen que todos los editores lo vean: un `tsconfig.json` con
  `"allowJs": true`, `"moduleResolution": "bundler"` y la lib `dom` (lo leen TypeScript y Deno), y
  un `package.json` que declare la dependencia (`"dependencies": { "@raylang/elements": "*" }`):
  el servidor de lenguaje de Deno solo resuelve por `node_modules` lo que el proyecto declara. Un
  `node_modules/<nombre>` real (instalado con npm) no se toca.

### Apps de escritorio y móvil (`std/ui`, `ray bundle`)

Las ventanas, el empaquetado y todo lo que rodea a una app de escritorio o móvil se explican en el
**handbook**, con apps completas y probadas:

| Tema | Capítulo |
|---|---|
| App para iOS y Android, `ray bundle --ios`/`--android`, recarga en caliente en el teléfono | [App móvil](handbook/mobile.md) |
| La misma app en macOS, Linux y Windows; menús y diálogos; `ray bundle` | [App multiplataforma](handbook/cross-platform.md) |
| Vistas dentro de una ventana (`ui.add_view`, `ui.view_options`, `set_view_frame`, `raise_view`/`lower_view`, `is_view`/`view_window`), ventanas sin página, y ventanas que muestran web ajena (`bridge`, `page_events`, `user_script`) | [Ventanas](handbook/windows.md) |
| Controles nativos en el teléfono: `ui.tab_bar`/`hide_tab_bar`, `ui.nav_bar`/`hide_nav_bar`/`remove_nav_bar`, `ui.popup_menu_at`, `ui.share`, `ui.authenticate` (Face ID, Touch ID o el código), los diálogos de `ui.message`, `[android] material`, la cámara en la página (`getUserMedia`, `NSCameraUsageDescription` y `[android] camera`), el color de marca con `ui.set_accent`; y `ui.reduce_transparency` (también en escritorio) | [App móvil](handbook/mobile.md) |
| `std/ui` entero: el puente con la página, `ray://app`, menús, diálogos, tipos de ventana, eventos | [Ventanas a fondo](handbook/windows.md) |
| Frontend con Vite (React, Vue, Svelte) y `ray dev` | [App móvil](handbook/mobile.md) y [Sitio con frontend React](handbook/web-react.md) |
| Firma, notarización, tiendas y auto-actualización (`std/update`, `ray release`) | [Distribuir](handbook/shipping.md) |

Para **subir a las tiendas**, el `ray.toml` lleva lo que la validación exige: `[app] build`
(el número de compilación, o `ray bundle --build N` desde CI), `[ios] devices` y
`[ios] orientations`, los textos de permisos por idioma en `[app.plist.<idioma>]` y, si la app
recoge datos, su propio `[ios] privacy_manifest` (el shell genera uno con lo que usa el runtime).
El detalle de cada clave está en la tabla de [App móvil](handbook/mobile.md) y en
[`REFERENCE.md`](REFERENCE.md).

Para **mostrar la versión** en la propia app (un «Acerca de», la pantalla de ajustes), no la
copies en una constante: `process.app_version()` devuelve `[package] version`,
`process.app_build()` el número de compilación y `process.app_id()` el `[app] id`. Un bundle y
un binario nativo los llevan dentro; bajo `ray run`, `ray dev` y `ray test` salen del `ray.toml`.

```ray
import std/process;

fn about() -> string {
    "Notes " + process.app_version() + " (" + to_string(process.app_build()) + ")"
}
```

Las firmas de `std/ui` y `std/update` están en [`REFERENCE.md`](REFERENCE.md#10-la-biblioteca-estándar-std),
y `ray doc std/ui` las da con su documentación.

### Markdown (`std/markdown`)

Markdown → HTML (o el AST, si quieres renderizar tú — una TUI, un índice):

```rust
import std/markdown;

fn main() -> int {
    print(markdown.to_html("# Hola\n\nUn *saludo* con [enlace](https://x.dev)."));
    // <h1>Hola</h1>\n<p>Un <em>saludo</em> con <a href="https://x.dev">enlace</a>.</p>

    // El AST tipado, para consumirlo directamente:
    for b in markdown.parse("# T\n\ntexto").iter() {
        match (b) {
            markdown.Block.Heading(lvl, _) => print("h" + to_string(lvl)),
            _ => { },
        }
    }
    0
}
```

Dos decisiones de seguridad, pensadas para servir la salida tal cual: el HTML embebido en el
documento **se escapa** (no se interpreta), y las URLs `javascript:`/`vbscript:`/`data:` no-imagen
de enlaces e imágenes se neutralizan a `#`.

Dos detalles CommonMark que importan al escribir prosa técnica: el `_` **intra-palabra** no crea
énfasis (`snake_case_name` queda intacto; `*` sí funciona dentro de una palabra), y una lista
ordenada conserva su número inicial (`2. dos` → `<ol start="2">`; el AST lo lleva en
`Block.List(ordered, start, items)`).

### Archivos (`std/fs` — todo con errores como valores)

```rust
import std/fs;

fn main() -> int {
    let _ = fs.write_file("saludo.txt", "hola\n");        // Result<int, string>
    match (fs.read_file("saludo.txt")) {
        Result.Ok(contenido) => print(contenido.trim()),
        Result.Err(e) => { print("error: ${e}"); return 1; },
    }
    let _ = fs.append_file("saludo.txt", "otra línea\n");
    print(fs.exists("saludo.txt"));                       // true
    match (fs.list_dir(".")) {                            // nombres ordenados (determinista)
        Result.Ok(nombres) => { for n in nombres { print(n); } },
        Result.Err(e) => print(e),
    }
    let _ = fs.remove_file("saludo.txt");

    // Streaming con handles (lectura bufferizada línea a línea):
    match (fs.open("grande.log", "r")) {                  // modos "r" / "w" / "a"
        Result.Ok(h) => {
            var seguir = true;
            while (seguir) {
                match (fs.read_line(h)) {
                    Option.Some(linea) => print(linea),
                    Option.None => { seguir = false; },   // EOF
                }
            }
            close(h);
        },
        Result.Err(e) => print(e),
    }
    0
}
```

Variantes binarias: `fs.read_file_bytes`/`fs.write_file_bytes` (→ `bytes`).

**Dónde guarda sus datos una app.** `fs.data_dir("MiApp")` devuelve la carpeta de datos de la app
en el sistema donde corre, ya creada, y `fs.cache_dir("MiApp")` la de lo que se puede regenerar
(el sistema puede vaciarla). Las dos devuelven `Result<string, string>`.

| Sistema | `fs.data_dir("MiApp")` | `fs.cache_dir("MiApp")` |
|---|---|---|
| macOS | `~/Library/Application Support/MiApp` | `~/Library/Caches/MiApp` |
| iOS | `<contenedor>/Library/Application Support/MiApp` | `<contenedor>/Library/Caches/MiApp` |
| Android | `files/MiApp`, en la carpeta privada de la app | `cache/MiApp` |
| Windows | `%APPDATA%\MiApp` | `%LOCALAPPDATA%\MiApp\Cache` |
| Linux | `$XDG_DATA_HOME/MiApp`, o `~/.local/share/MiApp` | `$XDG_CACHE_HOME/MiApp`, o `~/.cache/MiApp` |

En el teléfono (`ray bundle --ios`/`--android`) `$HOME` apunta dentro del sandbox de la app y el
directorio actual es `/`. En iOS `$HOME` es el contenedor: su raíz es de solo lectura, y se escribe
en `Documents/`, `Library/` y `tmp/`. En Android `$HOME` es la carpeta privada `files`, y
`fs.temp_dir()` la de caché. Una ruta armada a mano con `$HOME/.config` falla en iOS.

Un secreto (una llave privada, un token) se crea ya con sus permisos, sin una ventana en la que
otro usuario pueda leerlo: `fs.write_file_mode(path, text, 384)` y `fs.write_file_bytes_mode`
(384 = `0o600`), y `fs.mkdir_mode(path, 448)` para el directorio. En Windows el modo se ignora.

Para archivos **grandes** (transferencias, backups), el handle también lee **por trozos de
bytes**, con la memoria acotada por el trozo — y `seek` permite **reanudar** en un offset:

```rust
match (fs.open("video.bin", "r")) {
    Result.Ok(h) => {
        let _ = fs.seek(h, 1048576);                     // reanudar en el byte 1 MiB
        var go = true;
        while (go) {
            match (fs.read_bytes(h, 65536)) {            // trozos de 64 KiB exactos
                Result.Ok(opt) => match (opt) {
                    Option.Some(chunk) => { /* enviar el trozo */ },
                    Option.None => { go = false; },      // EOF
                },
                Result.Err(e) => { print(e); go = false; },
            }
        }
        close(h);
    },
    Result.Err(e) => print(e),
}
```

Para **escribir** binario sobre un handle está `fs.write_bytes(h, data)` (el gemelo de
`fs.write`), y `fs.sync(h)` fuerza lo escrito a **almacenamiento estable** (fsync; en macOS/APFS
es `F_FULLFSYNC`, 4–5 ms por llamada — `fs.sync_data(h)` entrega solo los datos sin vaciar la
caché de la unidad, ~50× más barato allí, para un log o AOF por registro). La
distinción importa: un `write`/`append` llega al *page cache* del SO — sobrevive a un crash
del **proceso**, pero no a un corte de luz. Un log de escritura anticipada (WAL/AOF) durable
es el patrón de las tres piezas juntas:

```rust
match (fs.open("queue.wal", "a")) {
    Result.Ok(h) => {
        let entry: bytes = encode_entry();               // registro binario propio
        let _ = fs.write_bytes(h, entry);                // octetos crudos, \x00/\xff intactos
        match (fs.sync(h)) {                             // fsync: ahora sí es durable
            Result.Ok(_) => { /* confirmar al cliente */ },
            Result.Err(e) => print(e),
        }
    },
    Result.Err(e) => print(e),
}
```

`sync` solo aplica a handles de escritura (`"w"`/`"a"`); sobre un lector devuelve
`Err("the handle is open for reading, not writing")`. Y recuerda el patrón de escritura
atómica: escribir a un `.tmp`, `sync`, y `fs.rename` encima del destino.

Para garantizar **un solo proceso** sobre un directorio de datos (un broker, una bóveda), el
patrón LOCK-file con candados consultivos — `fs.try_lock` es no bloqueante y el candado se
suelta con `unlock`, con `close`, o al morir el proceso:

```rust
match (fs.open("data/LOCK", "w")) {
    Result.Ok(h) => match (fs.try_lock(h)) {
        Result.Ok(true) => { /* somos el dueño; NO cerrar h mientras vivamos */ },
        Result.Ok(false) => { print("another instance is already running"); },
        Result.Err(e) => print(e),
    },
    Result.Err(e) => print(e),
}
```

El candado es **consultivo** (flock): protege frente a otros procesos que también lo piden, no
frente a quien escribe sin pedirlo.

Los **metadatos** completos de una ruta los da `fs.stat`, que a diferencia de
`is_dir`/`is_file`/`mtime` **no sigue symlinks** — un symlink se detecta en vez de seguirse:

```rust
match (fs.stat(path)) {
    Result.Ok(st) => match (st.kind) {          // "file" | "dir" | "symlink" | "other"
        "symlink" => print("link (" + to_string(st.size) + " bytes de destino)"),
        _ => print(st.kind + " mode=" + to_string(st.mode) + " " + to_string(st.size) + "b"),
    },
    Result.Err(e) => print(e),
}
```

`st.mode` son los 12 bits de permiso. Con los literales octales se escriben directamente:
`0o600` (dueño rw), `0o755` (rwxr-xr-x). `fs.chmod(path, mode)` los cambia — el gesto de una
bóveda de secretos: `fs.chmod("vault.db", 0o600)` la restringe a su dueño. En Windows no hay bits
POSIX: `chmod` es siempre `Err` y `st.mode` vale 0, así que un programa portable lo salta allí.

Un extractor o un sincronizador que quiera reproducir el árbol tal cual tiene dos piezas más:
`fs.set_mtime(path, ms)` devuelve a un archivo (o directorio) su fecha de modificación —en epoch-ms
UTC, la misma unidad de `st.mtime_ms`— y `fs.read_link(path)` da el texto de un symlink tal como se
escribió (`"../lib/a.so"`), sin resolverlo como hace `real_path`. Con `fs.symlink(target, link)`
se vuelve a crear; en Windows un `/` del destino se traduce a `\`.

Para **reaccionar a cambios** (rebuilds, `tail -f`, sync) está `fs.watch`: eventos de **kernel**
(FSEvents/inotify/ReadDirectoryChangesW), no sondeo de mtimes — la fibra aparca en `next_event` y el proceso duerme de
verdad hasta el cambio. El patrón rebuild-con-agrupado (una ráfaga de guardados = un rebuild):

```rust
match (fs.watch("src")) {                       // directorio → recursivo; close(h) lo detiene
    Result.Ok(h) => {
        while (true) {
            match (fs.next_event(h)) {           // duerme hasta el primer cambio
                Result.Ok(ev) => {
                    // agrupa la ráfaga: espera 200 ms de calma antes de reconstruir
                    var quiet = false;
                    while (!quiet) {
                        match (fs.next_event_timeout(h, 200)) {
                            Result.Ok(opt) => match (opt) {
                                Option.Some(_) => { },       // otro cambio: sigue esperando
                                Option.None => { quiet = true; },
                            },
                            Result.Err(e) => { quiet = true; },
                        }
                    }
                    rebuild();
                },
                Result.Err(e) => { print(e); return; },
            }
        }
    },
    Result.Err(e) => print(e),
}
```

Los `kind` (`"create"`/`"modify"`/`"remove"`/`"rename"`/`"other"`) pueden ser gruesos según la
plataforma: trata cada evento como "algo cambió en `ev.path`" y re-examina, no como una bitácora
exacta.

### Stdin, entorno y argumentos

```rust
let linea = input();               // Option<string> (None en EOF)
let n = read_int();                // Option<int>
let home = env("HOME");            // Option<string>
let argv = args();                 // [string]
```

Para una herramienta de línea de comandos completa (opciones, tuberías, colores, códigos de salida),
el capítulo [Herramienta de terminal](handbook/cli.md) del handbook.

### Profundidad de recursión

Los tres motores cortan una recursión demasiado profunda con un error limpio en vez de
reventar la pila de Rust: `stack overflow (recursion too deep: 1024 frames; RAYLANG_MAX_DEPTH
raises the limit)`. El límite por defecto es 1024 marcos; `RAYLANG_MAX_DEPTH=N` en el entorno lo
cambia (mínimo 16). Un compilador que recorre árboles de profundidad arbitraria conviene que lo
suba a sabiendas —o que convierta la recursión en bucle—; el mensaje dice siempre el límite
vigente. La recursión **en cola** no cuenta marcos en ninguno de los tres (la VM reutiliza
el marco; el nativo suelta el contador antes de la llamada): un bucle escrito por recursión en
cola corre sin límite. En el binario nativo el contador lo llevan solo las funciones que pueden
recurrir (`--fast` lo quita del todo, como quita la aritmética checked): una cadena no
recursiva entre dos de ellas no se cuenta, así que el corte puede llegar unos marcos más tarde
que en la VM, nunca antes.

### Procesos del SO (`std/process`)

Ejecuta comandos externos **sin shell**: el `argv` es tipado, así que la inyección clásica no es
posible por construcción (una tubería se escribe `run("sh", ["-c", …])`, visible en el código).
La regla central: **`Err` significa "no se pudo lanzar"** (binario inexistente, permisos). Un hijo
que corrió y salió con código ≠ 0 —o murió por señal— es `Ok`: el estado va DENTRO del `Output`.

```rust
import std/process;

fn main() -> int {
    // El caso del 90 %:
    match (process.run("git", ["rev-parse", "HEAD"])) {
        Result.Ok(o) => {
            match (o.exit) {
                process.Exit.Code(c) => {
                    if (c == 0) {
                        match (from_utf8(o.stdout)) {           // stdout/stderr son bytes
                            Result.Ok(s) => print(s.trim()),
                            Result.Err(e) => print("salida no UTF-8"),
                        }
                    } else {
                        print("git salió con ${c}");
                    }
                },
                process.Exit.Signal(s) => print("git murió por la señal ${s}"),  // nunca 128+sig
            }
        },
        Result.Err(e) => print("no se pudo lanzar: ${e}"),
    }

    // El builder, para todo lo demás:
    let r = process.cmd("wc", ["-l"])
        .dir("/tmp")                       // directorio de trabajo
        .env("LC_ALL", "C")                // añade/pisa sobre el entorno heredado (.env_clear() lo vacía)
        .stdin("a\nb\n".to_bytes())        // se escribe entero y se CIERRA (el hijo ve EOF)
        .timeout_ms(5000)                  // presupuesto total; al vencer, mata al GRUPO del hijo
        .max_output(1048576)               // tope de captura por flujo (default ~16 MB)
        .run();
    match (r) {
        Result.Ok(o) => {
            if (o.timed_out) { print("se pasó del plazo (salida parcial abajo)"); }
            if (o.truncated) { print("salida truncada al tope"); }
        },
        Result.Err(e) => print(e),
    }
    0
}
```

Detalles que evitan los errores clásicos de otras plataformas:

- **stdin es `/dev/null`** salvo que llames a `.stdin(…)` — el hijo jamás hereda el stdin de tu
  proceso (un `cat` accidental no se queda colgado esperando tu terminal).
- **Los dos flujos se drenan a la vez**: el deadlock de "esperar antes de leer con el pipe lleno"
  no puede ocurrir, produzca lo que produzca el hijo.
- **El timeout no es una excepción**: devuelve el `Output` PARCIAL con `timed_out: true` (puedes
  diagnosticar con lo que el hijo alcanzó a imprimir). La escalera de apagado mata al **grupo**
  completo (los nietos de un `sh -c "a | b"` también).
- **`.merge_output()`** manda stderr al MISMO pipe que stdout: el entrelazado es el orden real
  en que el hijo escribió (fusionar después inventa un orden); `stderr` vuelve vacío.
- macOS, Linux y Windows (`CreateProcess` + Job Objects; `Exit.Signal` no ocurre en Windows).

**Hablar con el sistema sin FFI.** El patrón se repite en cualquier app de escritorio: el llavero,
el portapapeles, "abrir con la app por defecto". Un proceso con `argv` tipado, salida como `bytes`
y código de salida como valor es la forma correcta — sin `unsafe`, sin cadenas de shell y sin
depender de que el usuario tenga otra cosa instalada:

El llavero ya no necesita ni eso: `std/keychain` habla con Keychain Services (macOS e iOS), Secret
Service (Linux) y Credential Manager (Windows) directamente, con la misma firma en todos. En iOS
la app tiene que ir firmada (un build de simulador con `CODE_SIGNING_ALLOWED=NO` recibe `Err`), y
en Android todavía no hay backend: las tres funciones devuelven `Err`.

```rust
import std/keychain;

// Un secreto del llavero del sistema: Ok(None) si no existe, Err si el llavero falla.
fn api_key() -> Result<Option<string>, string> {
    keychain.get("mi-app", "anthropic_api_key")
}
keychain.set("mi-app", "anthropic_api_key", "sk-…")?;   // crea o reemplaza
keychain.delete("mi-app", "anthropic_api_key")?;        // Ok(true) si existía
```

El resto del sistema sigue siendo un proceso:

```rust
import std/process;

// Al portapapeles: `pbcopy` (macOS), `xclip`/`wl-copy` (Linux), `clip` (Windows).
fn copy_to_clipboard(text: string) -> bool {
    match (process.cmd("pbcopy", []).stdin(text.to_bytes()).run()) {
        Result.Ok(o) => exited_zero(o.exit),
        Result.Err(_) => false,
    }
}

// Abrir una URL o un archivo con la aplicación por defecto: `open` (macOS), `xdg-open` (Linux),
// `cmd /c start` (Windows). El hijo se lanza y ya: no se espera su salida.
fn open_default(target: string) -> bool {
    match (process.run("open", [target])) {
        Result.Ok(o) => exited_zero(o.exit),
        Result.Err(_) => false,
    }
}

fn exited_zero(e: process.Exit) -> bool {
    match (e) {
        process.Exit.Code(c) => c == 0,
        process.Exit.Signal(_) => false,
    }
}
```

**Streaming** (`.stream()`): para consumir la salida MIENTRAS el hijo corre (logs largos, un
`tail -f`, un proceso que no termina), en vez de esperar el `Output` final. Devuelve un `Proc`
con dos canales acotados (`out`/`err`, trozos `bytes`; su cierre marca el fin del flujo) y
`wait()`/`kill(force)`:

```rust
import std/process;

fn main() -> int {
    let p = match (process.cmd("sh", ["-c", "echo uno; echo dos"]).stream()) {
        Result.Ok(p) => p,
        Result.Err(e) => { print("no se pudo lanzar: ${e}"); return 1; },
    };
    var going = true;
    while (going) {
        match (recv(p.out)) {                       // bloquea hasta el siguiente trozo
            Option.Some(chunk) => {
                match (from_utf8(chunk)) {
                    Result.Ok(s) => print("chunk: ${s.trim()}"),
                    Result.Err(e) => print("chunk binario"),
                }
            },
            Option.None => { going = false; },      // el canal cerró: fin de stdout
        }
    }
    match (p.wait()) {                              // cosecha SIEMPRE al final
        process.Exit.Code(c) => print("salió con ${c}"),
        process.Exit.Signal(s) => print("señal ${s}"),
    }
    0
}
```

- La **contrapresión** es parte del diseño: si dejas de recibir, el canal (acotado) se llena, la
  bomba deja de leer, el pipe del SO se llena y el hijo se bloquea en su `write` — nadie acumula
  memoria sin límite. Por eso `stream()` **no tiene** `timeout_ms` ni `max_output`: el tope ES el
  canal, y un plazo lo compones tú (`deadline` de `std/resilience` + `p.kill(false)`).
- `p.kill(force)` manda `SIGTERM` (o `SIGKILL` con `force`) al **grupo** del hijo; tras `wait()`
  es un no-op (jamás una señal a un pid reciclado). `wait()` se llama una vez, tras drenar.
- Con `.merge_output()`, todo llega por `p.out` y `p.err` nace cerrado.
- El proceso es **hijo del scope**, como una tarea: si una hermana falla, el grupo del hijo se
  mata y cosecha con la cancelación; y un proceso al que nunca llamaste `wait()` **no sobrevive a
  su scope** (se mata y cosecha al salir). Si el cuerpo del scope devuelve `Result.Err`, los
  procesos hijos se matan **antes** de unir las fibras: un error temprano no espera a que el hijo
  termine. Fuera de un `scope`, el ciclo de vida es tuyo (`wait`/`kill`).
- **Señales extra**: `process.listen_signal(process.SIGHUP)` hace que `SIGHUP` llegue por
  `signals()` (también `SIGQUIT`, `sigusr1()` y `sigusr2()`); es el patrón de «recargar la
  configuración» de un daemon. Sin pedirlo, esas señales conservan la acción por defecto del SO.

**Sesión persistente** (`.stdin_pipe()`): `.stdin(datos)` escribe y **cierra** — vale para
alimentar a `wc` o `sort`, no para hablar con un hijo que sigue vivo. Para eso está `stdin_pipe`:
el stdin queda abierto y se escribe con `p.write(...)` cuando haga falta. Es lo que necesita un
cliente **MCP** o **LSP**, o un driver de REPL: petición → respuesta → petición.

```rust
let p = process.cmd("mi-servidor-mcp", []).stdin_pipe().stream()?;
let _ = p.write(peticion.to_bytes());          // Result<int, string>
match (recv(p.out)) {                          // la respuesta de ESA petición
    Option.Some(chunk) => procesar(chunk),
    Option.None => { },
}
// … más vueltas mientras el hijo vive …
p.close_stdin();                               // el EOF que cierra la sesión
let estado = p.wait();
```

- `write` escribe **todo** el dato; si el pipe del SO se llena (hijo lento), **aparca la fibra**
  hasta que lea — contrapresión, no pérdida ni giro en vacío.
- Si el hijo cerró su stdin o murió, `write` devuelve **`Err`** (EPIPE) — el error que un cliente
  de sesión necesita ver, nunca un silencio.
- `close_stdin()` es el **EOF explícito**: lo que espera `sort`/`wc` para emitir, y lo que cierra
  la sesión de un servidor. Es idempotente.
- Solo **VM y binario nativo** (usa fibras y canales, como todo `spawn`); el intérprete lo
  rechaza con su error de concurrencia.

### Criptografía y canal seguro (`std/crypto`)

Para un Diffie-Hellman clásico, RSA o un JWT RS256 hace falta aritmética de enteros grandes:
`std/bigint` la hace sobre `bytes` big-endian con el runtime detrás (`bigint.modpow(base,
exp, m)`, `modinv`, `mul`…; una exponenciación de 4096 bits tarda milisegundos). No es de tiempo
constante: vale para el lado cliente.

Para hablar con un protocolo que exige MD5, DES/3DES o AES en ECB/CBC (VNC, Apple Remote Desktop,
Kerberos, digest auth, el ETag de S3) están `std/crypto/md5`, `std/crypto/aes` y `std/crypto/des`:
sin tiempo constante, y solo para eso — no elijas esos algoritmos para nada nuevo. `md5.md5(bytes)`
hace una pasada en Rust sin copiar la entrada, y `md5.md5_init()` abre un hasher incremental que se
alimenta con `crypto.hash_update` y se cierra con `crypto.hash_final`, igual que `sha256_init`
(el incremental vive en `ray-runtime`: un nativo con `--without crypto` conserva solo `md5.md5`).

`std/crypto` es criptografía de **producción** (tiempo constante, respaldada por `ring` y
`x25519-dalek`), no una demostración. Tiene cuatro familias, y hacen falta las cuatro para montar un
canal cifrado entre dos pares:

| para qué | funciones |
|---|---|
| identidad (firmar y verificar) | `ed25519_public_key(seed)`, `ed25519_sign(seed, msg)`, `ed25519_verify(pk, msg, sig)` |
| **acuerdo de claves** | `x25519_public_key(secret)`, `x25519_shared_secret(secret, peer_public)` |
| **derivación** | `hkdf_sha256(salt, ikm, info, len)` |
| cifrado autenticado | `chacha20poly1305_seal(key, nonce, aad, plain)`, `..._open(…)` |
| hashing (una pasada e **incremental**) | `sha256(b)`/`sha512(b)`; por trozos (archivos grandes sin cargarlos enteros): `sha256_init()` → `hash_update(h, chunk)`* → `hash_final(h)` — digest idéntico al de una pasada; `hash_clone(h)` bifurca el hasher (el digest de un prefijo y el del total en una sola pasada, para reanudaciones y checkpoints) |

Las claves privadas —la semilla Ed25519 y el secreto X25519— son **32 octetos cualesquiera**, así que
se crean con `crypto.random_bytes(32)` y se pueden guardar: la identidad de un nodo sobrevive al
reinicio.

```rust
import std/crypto;

// Cada lado combina SU privada con la pública del OTRO, y los dos llegan al mismo secreto
// sin que ese secreto haya viajado nunca por el canal.
let my_secret = crypto.random_bytes(32);
let my_public = crypto.x25519_public_key(my_secret);       // esto sí se envía
let shared = crypto.x25519_shared_secret(my_secret, peer_public);
```

**El secreto que sale de ahí NO es una clave.** Es la salida cruda del Diffie-Hellman: no es uniforme
y nunca debe entrar directa en `chacha20poly1305_seal`. Pasa por `hkdf_sha256`, que además es lo que
te deja sacar **varias** claves independientes del mismo secreto cambiando el `info`.

#### Las cuatro reglas

Un `x25519_shared_secret` pelado no es un canal seguro. Estas cuatro reglas sí lo son, y ninguna
sobra — el ejemplo completo, con vectores oficiales, está en `examples/stdlib/key_agreement.ray`:

1. **La clave AEAD sale siempre de HKDF**, nunca del DH crudo.
2. **Una clave por sentido de la conversación** (`info` distinto para "yo→tú" y "tú→yo"). Con una sola
   clave compartida los dos extremos numeran nonces por su cuenta y tarde o temprano repiten uno; un
   nonce repetido en ChaCha20-Poly1305 rompe la confidencialidad **y** la autenticación. Dos claves lo
   hacen imposible por construcción.
3. **El nonce es un contador** por sentido — no aleatorio, y no se reinicia mientras viva la clave.
4. **X25519 da secreto, no identidad.** Cualquiera puede hacer un intercambio contigo, así que firma tu
   clave efímera con tu identidad Ed25519 y verifica la del otro. Sin ese paso, un intermediario hace
   un intercambio con cada lado, lee todo y reenvía; el canal parece perfecto y no lo es.

```rust
// Regla 2 en tres líneas: mismo secreto, dos claves. El transcript (las dos públicas) ata las
// claves a ESTE intercambio, para que no se puedan reusar en otro.
let transcript = crypto.sha256(my_public + peer_public);
let send_key = crypto.hkdf_sha256(transcript, shared, "a2b".to_bytes(), 32);
let recv_key = crypto.hkdf_sha256(transcript, shared, "b2a".to_bytes(), 32);
```

Dos cosas más devuelven `None` a propósito y conviene no taparlas: `x25519_shared_secret` con una
clave pública de **orden pequeño** (fuerza un secreto todo-ceros que el atacante ya conoce) y
`hkdf_sha256` con un `len` fuera de `1..=8160`.

Por último, para comparar cualquier secreto —una etiqueta MAC, un token de sesión— usa
`constant_time_eq(a, b)` y no `==`: el `==` corta en el primer octeto distinto, y esa diferencia de
tiempo revela el valor correcto octeto a octeto.

#### Contraseñas: `password_hash`, nunca `sha256`

Un hash rápido (`sha256`, `hkdf_sha256`) es exactamente lo que NO quieres para una contraseña: quien
robe la tabla prueba miles de millones por segundo. `std/crypto` trae la derivación **lenta a
propósito** (PBKDF2-HMAC-SHA256, RFC 8018) ya empaquetada:

```rust
import std/crypto;

// Al registrar: guarda la cadena entera (sal del CSPRNG + iteraciones + clave, autodescriptiva).
let stored = crypto.password_hash(password);      // "$pbkdf2-sha256$600000$<sal hex>$<clave hex>"

// Al entrar: compara en tiempo constante; `false` también ante un hash malformado.
if (crypto.password_verify(password, stored)) { /* dentro */ }
```

`password_hash` usa `PASSWORD_ITERATIONS` (600 000, la recomendación OWASP para PBKDF2-SHA256,
unas décimas de segundo por intento) y una sal fresca de 16 octetos; como las iteraciones viajan en
la cadena, subirlas más adelante no invalida lo guardado. `password_hash_with(p, n)` fija el factor
(bájalo solo en tests). La primitiva cruda es `pbkdf2_hmac_sha256(password, salt, iterations, len)
-> Option<bytes>` (`None` con `iterations` fuera de `1..=4294967295` o `len` fuera de `1..=1024`).

Verificar lo que firmó otro (un certificado, un JWT, un webhook) no pide la llave privada:
`crypto.ecdsa_verify(curve, public, msg, sig)` y `ecdsa_verify_asn1(curve, hash, …)` cubren
P-256 y P-384, y `rsa_pkcs1_verify_with(hash, …)` / `rsa_pss_verify_with` aceptan SHA-256,
SHA-384 y SHA-512. Una llave Ed25519 entra y sale en PKCS#8 (lo que escribe OpenSSL):
`ed25519_generate()` la crea, `ed25519_seed_of(pkcs8)` y `ed25519_pkcs8_of(seed)` convierten, y
`ed25519_sign`/`ed25519_public_key` aceptan cualquiera de las dos formas.

### Tiempo y duraciones (`std/time`)

Relojes (`now()` epoch-ms, `monotonic()` para medir intervalos), `sleep(ms)` cooperativo, y las
fechas civiles UTC (`DateTime`, ISO 8601/RFC 1123). La **moneda de duración** de toda la stdlib es
el `int` en **milisegundos**; para no escribir `300000` a mano están los **constructores de
duración**, pensados para leerse en UFCS:

```rust
import std/time;
from std/time import seconds, minutes, hours;

fn main() {
    time.sleep(2.seconds());                      // 2000 ms
    let ttl = 15.minutes();                       // 900000
    print(time.format_duration(1.hours() + 30.minutes()));  // 1h30m
}
```

`millis(n)` (identidad, para explicitar la unidad), `seconds`, `minutes`, `hours` y `days` (de 24
horas exactas; los calendarios son asunto de `DateTime`). Nota: la forma `2.seconds()` requiere el
import **sin calificar** (`from std/time import seconds`); con `import std/time;` se usa
`time.seconds(2)`.

**Pacing (juegos, animaciones, muestreadores).** `sleep` es **preciso** (espera por `poll(2)`,
~1 ms de desvío), así que dormir un presupuesto de frame mantiene el ritmo. Pero sumar sleeps
**acumula deriva**: cada vuelta añade el tiempo del propio trabajo más el ~1 ms de desvío. Para un
ritmo estable a lo largo de muchos frames, duerme contra un **reloj absoluto** en vez de sumar:

```rust
import std/time;

fn main() {
    let budget = 33;                       // ~30 fps
    var next = time.monotonic() + budget;
    while (true) {
        // ...lógica del frame...
        let now = time.monotonic();
        if (next > now) { time.sleep(next - now); }
        next = next + budget;              // el objetivo avanza fijo, sin arrastrar el desvío
    }
}
```

El hermano para los **tamaños** es `std/units`: `kb`, `mb`, `gb` → bytes, en convención **binaria**
(1 KB = 1024 bytes, la lectura habitual en código de sistemas — buffers, límites de memoria):

```rust
from std/units import kb, mb;

let buf_max = 64.kb();     // 65536
let upload_cap = 16.mb();  // 16777216
```

## 14. Red y bases de datos

### Sockets y TLS (`std/net`, embebida)

```rust
import std/net;

let h = net.tcp_connect("example.com", 80)?;      // Result<int, string> (handle)
let _ = net.socket_write_bytes(h, peticion.to_bytes())?;
let respuesta = net.socket_read_bytes(h)?;        // un trozo; repite hasta tener el mensaje
close(h);
```

TLS: `net.tls_connect(host, 443)` (verifica el certificado; CAs extra vía `SSL_CERT_FILE`),
`net.tls_upgrade(h, host)` (STARTTLS sobre un socket ya abierto), `net.tls_accept` (lado servidor;
`net.tls_accept_alpn(h, cert, key, ["h2"])` anuncia ALPN, que es lo que exige un cliente gRPC, y
`net.tls_alpn(h)` dice qué protocolo se negoció),
`net.tls_connect_opts(host, port, opts)` (opciones POR CONEXIÓN, desde `net.tls_options()`:
`opts.ca_pem` = el PEM de tu propia CA, y entonces solo se confía en ella para esa conexión;
`opts.alpn` = los protocolos a ofrecer; `opts.insecure = true` no verifica el certificado, solo
para desarrollo),
`net.tcp_listen`/`net.tcp_accept` para servir.

**Los plazos y la identidad del otro extremo** (lo que un servicio real necesita el
primer día):

- `net.tcp_connect_timeout(host, port, ms)` — el connect con plazo: un host que descarta los SYN
  falla con `"connect timeout"` en `ms`, no en los ~75 s del SO. Sin plazo, `net.tcp_connect` y
  `net.tls_connect` esperan lo que diga el SO, pero aparcan la fibra: el resto del programa sigue.
  El cliente `net/http` ya acota sus diales (el plazo de la petición, o 10 s; `http.connect_timeout`).
- `net.set_read_timeout(h, ms)` — la lectura que espere más falla con `"read timeout"`. Aplica a
  TCP, TLS **y UDP** (`udp.recv_from`: un datagrama perdido ya no cuelga la fibra).
  El plazo es del handle y sigue valiendo si después lo subes a TLS con `net.tls_upgrade`: acota
  también el handshake, que ocurre en la primera lectura o escritura. Si es una escritura, se
  completa el handshake antes de escribir; contra un servidor que acepta la conexión y calla,
  esa escritura falla con `"read timeout"`. Pon el plazo ANTES de la primera escritura, no solo
  antes de leer.
- `net.set_write_timeout(h, ms)` — la escritura que no logre entregar todos sus octetos en `ms`
  (el peer dejó de leer y su ventana está llena) falla con `"write timeout"`. El plazo es de la
  escritura entera: un peer que acepta un octeto cada tanto no lo renueva. El webserver lo pone
  por conexión (`Limits.write_timeout_millis`, 30 s).
  Una escritura sobre una sesión TLS que aún negocia cuenta el handshake dentro de ese plazo;
  si además hay plazo de lectura, corta el que venza antes y el error dice cuál
  (`"read timeout"` o `"write timeout"`).
- `net.peer_addr(h)` — `"ip:puerto"` del otro extremo (TCP o TLS): logs con origen, rate-limit
  por IP. El webserver la expone directa en `Request.remote` (+ `webserver.remote_ip(req)`).
- `net.tls_peer_cert(h) -> Result<PeerCert, _>` — el certificado del peer: **"expira en N días"**
  por fin se escribe: `(cert.not_after_ms - time.now()) / 86400000`.
- `net.tls_peer_chain(h) -> Result<[bytes], _>` — la cadena entera que presentó el peer, cada
  certificado en DER y la hoja primero: para inspeccionar o fijar (pinning) un intermedio.
- `net.shutdown_write(h)` — **half-close** (`SHUT_WR`): el peer ve EOF en su lectura y este lado
  sigue leyendo hasta su FIN. El idiom netcat/HTTP-1.0: "terminé de enviar, dreno la respuesta".
  Solo TCP (en TLS el close_notify viaja con `close`).

### La pila de protocolos (`packages/net`, dependencia)

más de 30 módulos en raylang puro: HTTP(S) cliente (`http.fetch` con redirects/chunked/gzip), **servidor web**
async con SSE (`webserver`; respuestas comprimidas con `webserver.gzip(req, resp)` — negocia
`Accept-Encoding` por handler), WebSocket (cliente y servidor, ws/wss), HTTP/2 + gRPC, DNS (7 tipos de
registro + caché), Redis, OAuth2, JWT (HS256/EdDSA), SCRAM, AWS SigV4, cookies, logging JSON, métricas
Prometheus, fechas UTC, tracing distribuido W3C (`trace`), y las codificaciones de correo (`mail`: RFC 2047 encoded-words, plegado de cabeceras, base64 a 76 columnas, dot-stuffing — lo que un cliente SMTP escribe al socket). Se declara como dependencia (`net = "path:…"` o git) y:

```rust
import net/http;

fn main() -> int {
    match (http.fetch("https://example.com/")) {
        Result.Ok(resp) => print(resp.body),
        Result.Err(e) => print(e),
    }
    0
}
```

### El framework web (`packages/web`, dependencia)

Sobre el `webserver` de `net`, el paquete `web` trae un **framework de aplicación estilo Express**
(`web/framework`): rutas por método con parámetros (`/users/:id`), catch-all (`*resto`) y regex,
middleware (global, por prefijo o por ruta), hooks `after`, CORS en una línea, archivos estáticos
con ETag/304 y `Cache-Control`, cookies, redirects, 404 personalizable, sub-aplicaciones (`mount`),
logging JSON por petición con trace-id, y respuestas JSON tipadas vía el trait `ToJson`:

```rust
from web/framework import new_app, listen, GET, json_of, text, App, Ctx, Res, ToJson;

fn build_app() -> App {
    var app = new_app();
    app.GET("/hola/:nombre", fn(c: Ctx, r: Res) {
        r.text("hola, " + c.param("nombre"));
    });
    app.GET("/yo", fn(c: Ctx, r: Res) {
        r.json_of(User { id: 7, name: "Ada" });   // User implementa ToJson
    });
    app
}

fn main() -> int {
    match (listen(build_app, "127.0.0.1", 8080)) {   // keep-alive + límites + panic→500 heredados
                                                     // build_app() corre POR PETICIÓN: sin
                                                     // recursos dentro — fibra dueña o net/pool
        Result.Ok(_) => 0,
        Result.Err(e) => { eprint(e); 1 },
    }
}
```

El mismo fuente corre en la VM (`ray run`/`ray dev`) y compila a binario nativo (`ray build
--native`). Variantes: `listen_tls` (HTTPS), `listen_graceful` (drena al recibir SIGTERM),
`listen_limits` y `listen_on(build_app, listener)` — el split bind/serve: bindea tú al puerto 0
con `net.tcp_listen`, lee el puerto con `net.local_port` y sirve sobre ese listener, así el
programa conoce su puerto sin carrera y el backlog acepta desde el bind (el patrón de una app de
escritorio que abre su propia ventana). Para **estado compartido entre handlers** (cada conexión
corre en su fibra con heap aislado) está `web.state`: `state(path)` (persiste bajo `ray dev`,
memoria pura en producción) o `state_memory()`, con `state_get`/`state_put`/`state_delete` y el
contador atómico `state_incr`; la receta del actor para estado tipado está en §15. La **guía
completa** (composición de middleware, formularios, `json_body`, SSR con templates, estado
compartido, deploy) está en [`docs/web-framework.md`](docs/web-framework.md);
el demo en [`examples/web/framework/`](examples/web/framework/).

### Una app de escritorio sin ventana propia (patrón)

El camino más corto hacia una app de escritorio, con la superficie que ya existe: el binario
levanta el framework web en `127.0.0.1` con un **puerto libre asignado por el SO** y abre el
**navegador por defecto**. La "ventana" es una pestaña; el IPC JS↔raylang no se inventa: es
`fetch` contra los handlers — el framework ES el puente. Las tres piezas:

```rust
// 1. Puerto libre, sin choques entre instancias: bindear al 0, leer, soltar.
fn free_port() -> Result<int, string> {
    match (net.tcp_listen("127.0.0.1", 0)) {
        Result.Err(e) => Result.Err(e),
        Result.Ok(h) => {
            let port: int = net.local_port(h);
            let _ = close(h);
            Result.Ok(port)
        },
    }
}

// 2. Abrir el navegador SOLO cuando el servidor ya acepta: una fibra sondea el puerto
//    (tcp_connect_timeout + close) y entonces lanza `open` (macOS) / `xdg-open` (Linux).
// 3. Salir desde la UI: un POST /quit responde y termina con exit(0) desde otra fibra
//    (la respuesta llega al navegador antes de morir).
```

Con `ray build --native` queda un **binario único** que al ejecutarse abre su propia UI — una
app de escritorio sin instalación ni runtime aparte. El ejemplo completo y ejecutable está en
[`examples/web/desktop/`](examples/web/desktop/). La **ventana propia** es la evolución directa:
`std/ui` abre la interfaz en un webview nativo, los assets van dentro del binario con `std/embed`
y `ray bundle` produce la app instalable. Lo explican los capítulos
[App multiplataforma](handbook/cross-platform.md) y [Ventanas a fondo](handbook/windows.md) del
handbook.

### RPC entre servicios (`packages/rpc`, dependencia)

La comunicación **nativa** servicio-a-servicio, sin el peso de HTTP: framing con prefijo
de longitud sobre TCP + JSON, request/response con id correlado, deadline y traceparent en el
sobre. Servidor con una fibra por conexión y **apagado ordenado de serie**:

```rust
import rpc/rpc;
from std/json import Json;

// Servidor: rpc.serve_graceful("0.0.0.0", 7070, 5000, handler)  (SIGTERM → drena y devuelve)
// Cliente:
fn main() -> int {
    let c = match (rpc.connect("127.0.0.1", 7070)) {
        Result.Ok(x) => x,
        Result.Err(e) => { print(e); return 1; },
    };
    match (rpc.call(c, "ping", Json.JNull)) {              // → Result<Json, string>
        Result.Ok(j) => print("respuesta ok"),
        Result.Err(e) => print("err: " + e),
    }
    let r = rpc.call_deadline(c, "consulta", Json.JNull, 500);  // espera acotada a 500 ms
    rpc.disconnect(c);
    0
}
```

Un handler que devuelve `Err` (o que panica) llega al cliente como `Err` del `call`, sin matar
la conexión. Interop externo entrante: el webserver (HTTP/1.1 + JSON), que ya está.

Para **llamadas concurrentes** (varias fibras a la vez), el **pool**: hasta `size`
llamadas en vuelo, con reconexión automática tras un timeout —

```rust
let p = rpc.pool("127.0.0.1", 7070, 8);
let r = rpc.pool_call(p, "consulta", params);   // desde cualquier fibra; aparca si está agotado
rpc.pool_close(p);
```

### Herramientas de un servidor MCP (`packages/mcp`, dependencia)

El [Model Context Protocol](https://modelcontextprotocol.io) es la forma estándar de que un
programa ofrezca herramientas a un modelo. El paquete `mcp` es el lado cliente: conecta con un
servidor, pregunta qué herramientas tiene y las llama. Es lo que usa un agente para darle al
modelo herramientas que no ha escrito él.

```rust
import mcp/mcp;

fn main() -> int {
    let c = match (mcp.connect_stdio("ray", ["mcp"])) {
        Result.Ok(c) => c,
        Result.Err(e) => {
            eprint(e);
            return 1;
        },
    };
    for t in mcp.tools(c).unwrap_or([]) {
        print("${t.name}: ${t.description}");
    }
    print(mcp.call_json(c, "ray_run", `{"code": "fn main() { print(6 * 7); }"}`));
    mcp.close(c);
    0
}
```

`connect_stdio` lanza el servidor como proceso; `connect_http(url)` habla con uno remoto. Una
`Session` se puede pasar a otras fibras: todas las copias usan el mismo servidor. Si el servidor
muere, la petición devuelve `Err` y la siguiente lo relanza.

El otro lado es `mcp/serve`: tu app ofrece sus propias herramientas a un asistente. Cada
herramienta es una función que recibe sus argumentos como `Json` y devuelve el texto que lee el
modelo:

```rust
import std/json;
import mcp/serve;
from std/json import Json;

fn main() -> int {
    var p = serve.provider("demo", "0.1.0");
    serve.read_only_tool(
        p,
        "shout",
        "Upper-cases a text",
        `{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}`,
        fn(args: Json) -> Result<string, string> {
            match (json.get_string(args, "text")) {
                Option.Some(t) => Result.Ok(t.to_upper()),
                Option.None => Result.Err("'text' is required"),
            }
        }
    );
    serve.stdio(p)
}
```

`serve.stdio` habla por la entrada y la salida estándar, que es como un asistente lanza un
servidor local (`claude mcp add demo -- ./demo`); `serve.http` lo sirve por HTTP. Los detalles y
la superficie completa están en el README del paquete y en la referencia.

### Hablar con un modelo de lenguaje (`packages/llm`, dependencia)

El paquete `llm` es una conversación con un modelo: le envías el historial y te devuelve el
turno del asistente. Vale igual para Claude, para OpenAI y para cualquier servidor que hable su
dialecto, incluido uno local.

```rust
import llm/llm;

fn main() -> int {
    var c = llm.for_anthropic("claude-opus-5-5", env("ANTHROPIC_API_KEY").unwrap_or(""));
    c.system = "Answer in one sentence.";
    match (llm.send(c, [], [llm.user("What is raylang?")])) {
        Result.Ok(reply) => {
            print(reply.message.text);
            0
        },
        Result.Err(e) => {
            eprint(e);
            1
        },
    }
}
```

`llm.send_stream` entrega el texto según llega. Si la respuesta trae llamadas a herramientas
(`llm.tool_calls(reply)`), tu programa las ejecuta, añade al historial el turno del asistente y
un `llm.tool_result` por llamada, y vuelve a enviar: el bucle es tuyo. Los fallos pasajeros (un
429, un 5xx, una conexión cortada) se reintentan solos. El README del paquete trae el bucle
completo y todos los parámetros.

### Un agente (`packages/agent`, dependencia)

El paquete `agent` es el bucle que une los dos anteriores: un modelo (`llm`), herramientas
tuyas y, si quieres, las de un servidor MCP (`mcp`). El modelo pide una herramienta, el agente la
ejecuta, le devuelve el resultado y repite hasta que conteste.

```rust
import std/json;
import agent/agent;
import llm/llm;
from std/json import Json;

fn main() -> int {
    let a = agent.new(llm.for_anthropic("claude-opus-5-5", env("ANTHROPIC_API_KEY").unwrap_or("")));
    agent.tool(
        a,
        "add",
        "Adds two integers",
        `{"type":"object","properties":{"a":{"type":"integer"},"b":{"type":"integer"}},"required":["a","b"]}`,
        agent.READ,
        fn(args: Json) -> Result<string, string> {
            let sum = json.get_int(args, "a").unwrap_or(0) + json.get_int(args, "b").unwrap_or(0);
            Result.Ok(to_string(sum))
        }
    );
    match (agent.run(a, "What is 19 + 23?")) {
        Result.Ok(outcome) => {
            print(outcome.text);
            0
        },
        Result.Err(e) => {
            eprint(e);
            1
        },
    }
}
```

Cada herramienta declara su riesgo (`READ`, `WRITE` o `EXEC`) y el agente tiene un nivel de
autonomía (`ASK`, `EDITS` o `AUTO`). Lo que solo lee corre siempre; lo que cambia cosas se
pregunta primero, con `agent.on_approve`, salvo que el nivel lo deje pasar. Sin nadie a quien
preguntar, no corre. `agent.connect(a, "nombre", sesión)` añade las herramientas de un servidor
MCP (de solo lectura → `READ`, reversibles —`serve.write_tool`— → `WRITE`, el resto → `EXEC`), y
`agent.on_event` cuenta lo que va pasando para que lo muestres como quieras. El README del
paquete trae la tabla de qué corre solo en cada nivel.

### Bases de datos (`packages/db`, dependencia)

Clientes para **MySQL**, **PostgreSQL**, **SQLite** (embebido, sin servidor) y **MongoDB**, con API
uniforme y **binding de parámetros** (anti-inyección) en los cuatro:

```rust
import db/sqlite;

fn main() -> int {
    var c = match (sqlite.connect(":memory:")) {
        Result.Ok(conn) => conn,
        Result.Err(e) => { print(e); return 1; },
    };
    let sin: [string] = [];
    let _ = sqlite.exec(c, "CREATE TABLE u (id INTEGER PRIMARY KEY, nombre TEXT)", sin);
    let _ = sqlite.exec(c, "INSERT INTO u (nombre) VALUES (?1)", ["ada"]);   // ?1 enlazado
    match (sqlite.query(c, "SELECT id, nombre FROM u", sin)) {
        Result.Ok(rows) => { for fila in rows { print(fila.join(" | ")); } },
        Result.Err(e) => print(e),
    }
    sqlite.disconnect(c);
    0
}
```

Con varios escritores sobre el mismo archivo SQLite, una llamada que encuentra el candado de otra
conexión lo espera con la fibra aparcada —las demás siguen corriendo— hasta el plazo de la
conexión: 5 s por defecto, `sqlite.busy_timeout(c, ms)` o `PRAGMA busy_timeout = N` para
cambiarlo (`db` 0.11 sobre raylang 1.27.114). Una conexión por transacción, y `BEGIN IMMEDIATE`
si la transacción va a escribir.

MySQL/PostgreSQL/MongoDB hablan su protocolo wire en raylang puro, con variantes `connect_tls` (canal
cifrado) — placeholders `?` (mysql), `$1` (postgres), documentos BSON (mongo). Demos en
[`examples/db/`](examples/db/).

### Tracing distribuido (`net/trace`, en el paquete `net`)

Para seguir UNA petición a través de varios servicios: el contexto W3C Trace Context
(`traceparent`) se adopta en el servidor, se estampa en los logs y se propaga en las llamadas
salientes — cada salto como un *span* hijo (mismo `trace_id`, `span_id` fresco):

```rust
import net/webserver;
import net/http;
import net/log;

fn handler(req: webserver.Request) -> webserver.Response {
    let t = webserver.trace_of(req);              // adopta el traceparent entrante (o crea uno)
    let lg = log.with_trace(log.logger("mi-svc"), t.trace_id);
    log.emit(log.info(lg, "procesando"));         // …,"trace_id":"4bf9…","msg":"procesando"…
    let r = http.request_traced("GET", "http://otro-svc/dato", "", Map.new(), t);
    webserver.ok("hecho")                          // el agregador junta los logs por trace_id
}
```

### Resiliencia (`std/resilience`, embebida)

En un servicio los fallos parciales son lo normal; el kit da las tres piezas estándar, genéricas
sobre cualquier `fn() -> Result<T, E>`:

```rust
import std/resilience;

fn main() -> int {
    // Retry con backoff exponencial + jitter (duerme cediendo la fibra).
    let p = resilience.policy(4, 100, 2000);      // 4 intentos: ~100, 200, 400 ms + jitter
    let r = resilience.retry(p, fn() -> Result<string, string> { llamada_flaky() });

    // Circuit breaker: 5 fallos seguidos lo ABREN 10 s (falla en seco sin llamar).
    let b = resilience.breaker(5, 10000);
    let r2 = resilience.guard(b, "circuito abierto", fn() -> Result<string, string> {
        llamada_flaky()
    });

    // Deadline: un presupuesto de tiempo que se enhebra por las llamadas.
    let d = resilience.deadline(1500);
    if (!resilience.expired(d)) {
        // … y a la E/S de verdad: net.set_read_timeout(h, resilience.remaining(d))
    }
    0
}
```

Sin preempción (el modelo es cooperativo), un deadline no corta una llamada bloqueada "desde
fuera": es un **presupuesto** que consultas (`remaining`/`expired`) y aplicas de verdad en la E/S
con `net.set_read_timeout`.

Cuando la llamada NO corre en la fibra dueña del breaker (el estado en un actor, la petición al
otro lado de un canal), `guard` no compone: usa el par suelto **`admit`/`report`** —
`if (resilience.admit(b)) { … } ` antes de intentar, `resilience.report(b, ok)` con el
desenlace. `guard` es azúcar sobre ese par.

## 15. Concurrencia

Modelo de **actores con aislamiento de heap**: fibras (`spawn`) que se comunican por **canales** tipados. No
hay estado mutable compartido entre fibras; corre en **multicore** por defecto (los programas sin `spawn` no
pagan nada).

```rust
fn main() -> int {
    let ch: Channel<int> = Channel.new();
    spawn(fn() {
        var i = 0;
        while (i < 5) { send(ch, i * i); i = i + 1; }
        close(ch);
    });
    var total = 0;
    var seguir = true;
    while (seguir) {
        match (recv(ch)) {                 // recv -> Option<T>; None al cerrar+vaciar
            Option.Some(v) => { total = total + v; },
            Option.None => { seguir = false; },
        }
    }
    print(total);                          // 0+1+4+9+16 = 30
    0
}
```

### Canales

- `Channel.new()` — sin límite (send nunca bloquea).
- `Channel.bounded(n)` — acotado: con la cola llena, `send` **bloquea** (backpressure). `n = 0` =
  rendezvous síncrono.
- `close(ch)` — los valores pendientes aún se reciben; después `recv` da `None`. Un emisor
  dormido en `send` (canal acotado lleno) **despierta y su `send` falla** ("send on a closed
  channel"): cerrar es la forma canónica de apagar a productores y consumidores a la vez.
  Idempotente (cerrar dos veces es no-op).
- `try_send(ch, v) -> bool` — envía **sin bloquear ni fallar**: `true` si entregó o encoló,
  `false` si el canal está cerrado o lleno. Es la vía para "la otra parte se fue antes que yo",
  que en un programa con fibras es normal, no excepcional (el `send` a secas es error).
- `signals() -> Channel<int>` — el canal de **señales del SO** (SIGTERM=15, SIGINT=2, y
  SIGWINCH=28 para el re-maquetado de TUIs), para el **apagado ordenado** de un servicio: compone
  con `recv`/`select` (drena tu canal de trabajo O apaga). ⚠️ Comprueba el VALOR: un servidor que
  se apaga «con cualquier señal» se para al redimensionar la terminal (SIGWINCH llega por el
  mismo canal; `serve_graceful` ya lo filtra). Singleton del proceso; unix (VM y
  binario nativo). Ejemplo completo en
  [`examples/concurrency/senales.ray`](examples/concurrency/senales.ray). Para un servidor web no
  hace falta cablearlo a mano: `webserver.serve_graceful(host, port, drain_ms, handler)` ya lo
  hace — con SIGTERM deja de aceptar, **drena las peticiones en vuelo** con plazo y devuelve 0
  (cero peticiones perdidas al desplegar); `serve_shutdown` es la forma general con cualquier
  canal `stop`.
- `select([ch1, ch2, …]) -> int` — espera al primero listo y devuelve su índice (el menor listo;
  determinista). Sigue con `recv(chs[i])`. Ojo: un canal cerrado queda "listo" para siempre — sácalo de
  la lista.
- `try_recv(ch) -> Received<T>` — recepción **sin bloquear**, para "haz trabajo O atiende una orden
  de control, sin quedarte esperando". Distingue los tres estados que `recv` (que bloquea) colapsa:

  ```rust
  fn main() -> int {
      let ctrl: Channel<int> = Channel.new();
      // ... otra fibra manda órdenes por ctrl ...
      var working = true;
      while (working) {
          match (try_recv(ctrl)) {          // Received<int>, no bloquea
              Received.Got(cmd) => { if (cmd == 0) { working = false; } },
              Received.Empty => { do_one_unit_of_work(); },   // nada pendiente: sigue currando
              Received.Closed => { working = false; },        // el emisor cerró: para
          }
      }
      0
  }
  ```

  `Received.Got(v)` consume el valor (como `recv`); `Empty` = abierto pero sin nada ahora mismo;
  `Closed` = cerrado y drenado. Combínalo con `time.sleep` para un sondeo con respiro.
- `select_timeout(chs, ms) -> Option<int>` — `select` con **plazo**: `Some(i)` con el índice del
  canal listo, o `None` si pasan `ms` milisegundos sin que ninguno lo esté. Es **event-driven**
  (despierta en cuanto llega un canal, no sondea) y con `ms = 0` es un poll no bloqueante del
  conjunto. Reemplaza el rodeo de "un timer que envía a un canal para poder salir del `select`":

  ```rust
  match (select_timeout([work, ctrl], 500)) {   // espera a work O ctrl, máx 500 ms
      Option.Some(0) => handle(recv(work)),
      Option.Some(1) => handle(recv(ctrl)),
      Option.Some(_) => {},
      Option.None => tick(),                     // nada en 500 ms: latido periódico
  }
  ```

### Tareas y concurrencia estructurada

`spawn` devuelve un `Task<T>`; `join` espera su resultado. `scope` ata el ciclo de vida.
`spawn_isolated` es `spawn` en un **dominio de handles** propio: la tarea aislada no puede
usar los archivos, sockets, procesos ni ventanas que abrieron otras tareas —para ella se comportan
como cerrados— y las suyas quedan invisibles fuera; las tareas que ella lance heredan su dominio.
Es la pieza para correr un plugin o código de menos confianza dentro del proceso: los valores y
los canales cruzan con normalidad, los handles no. En el día a día no hace falta: `spawn` hereda
el dominio del padre, así que un servidor sigue repartiendo conexiones a sus fibras.

**Lo que captura `spawn` se copia.** La closure que pasas a `spawn` recibe una **copia profunda** de
cada variable que captura, hecha al arrancar la fibra (O(n) en el tamaño del valor), y el original
sigue vivo en la fibra que lo creó mientras ella lo tenga en ámbito. Un estado grande construido
ANTES del `spawn` ocupa el doble: construye ese estado **dentro** de la fibra que lo va a poseer
(`spawn(fn() { let db = load(); serve(db); })`), o pásalo por un canal justo cuando deje de usarse.
Medido en raysql con un millón de filas: 1161 MiB capturándolo, 653 construyéndolo dentro (y el
arranque de 1,54 a 0,93 s).

`spawn_local` es `spawn` con afinidad: en el binario nativo la fibra queda en el **mismo worker**
que la lanza, así que corre en cuanto la madre cede y nadie tiene que despertar a otro hilo (en la
VM es un `spawn` normal). Con `worker_id()` y `worker_count()` permite el patrón **un actor por
worker**: un servidor que consulta a un actor central en cada petición (rate limit, breaker,
métricas) paga un cruce de hilos y comparte un único buzón; con un actor por worker, cada
petición consulta al suyo en ~0,2 µs y el conjunto escala con los núcleos (medido: 3–13× en
consultas por segundo). El precio es que el estado queda partido por worker: vale para decisiones
aproximadas o agregables, no para un contador global exacto.

```rust
// Un actor por worker: cada handler consulta al de su worker, sin cruzar hilos.
fn main() -> int {
    let n = worker_count();
    var inboxes: [Channel<Msg>] = [];
    for _ in 0..n { inboxes.push(Channel.bounded(1024)); }
    // Colocación: una fibra por worker, cada una fija su actor con spawn_local.
    // (ver benchmarks/actor_shard.ray para la colocación garantizada con tokens)
    // ...
    // En un handler:
    let reply: Channel<int> = Channel.bounded(1);
    send(inboxes[worker_id()], Msg.Ask(1, reply));
    recv(reply).unwrap_or(0)
}
```

```rust
fn main() -> int {
    let total = scope(fn() -> int {
        let a = spawn(fn() -> int { calcular(1) });
        let b = spawn(fn() -> int { calcular(2) });
        join(a) + join(b)
        // al salir del scope: une TODO lo lanzado dentro; si una tarea falló,
        // cancela a sus hermanas y propaga el primer fallo
    });
    print(total);
    0
}
```

Cuando un `scope` falla, cancela a las tareas que lanzó. Una tarea cancelada se detiene en su
siguiente punto de espera (un canal, `join`, `time.sleep`, E/S de socket o de tubería) y no
vuelve a correr: su propio `try_call` no la recupera, y no hay `defer`. Lo que tenga que
liberarse pase lo que pase (una transacción, un candado) va en el código dueño del `scope`, no
en la hija. Una tarea que nunca espera corre hasta su final, y el `scope` no espera a las
canceladas.

### Recuperación de errores fatales (`try_call` y `try_join`)

Un error fatal (`panic`, división por cero, índice fuera de rango, overflow) aborta el programa… salvo
que lo envuelvas. Hay dos formas, y la diferencia entre ellas es cuánto aíslan:

| | qué hace | aislamiento | motores |
|---|---|---|---|
| **`try_call(f)`** | corre `f` **aquí mismo** y devuelve `Result<T, string>` | ninguno: lo que `f` mutó antes de fallar sigue mutado | los tres |
| **`try_join(spawn(f))`** | corre `f` en una **tarea** y observa su desenlace | total: heap propio, se descarta entero al fallar | solo VM y nativo (`spawn` no corre en el intérprete) |

**Empieza por `try_call`**: es el `recover` general, no necesita tarea, y no paga ni un cambio de hilo.

```rust
fn main() -> int {
    match (try_call(fn() -> int { procesar_entrada_dudosa() })) {
        Result.Ok(v) => print("resultado: " + to_string(v)),
        Result.Err(msg) => eprint("fallo, sigo con el resto: " + msg),
    }
    0
}
```

⚠️ `try_call` recupera **en la misma fibra**, así que el estado que el cuerpo mutó antes de fallar
sigue ahí (el mismo trade-off que `catch_unwind` en Rust, o que un `except` en Python). Si lo que
necesitas es que un fallo no deje nada a medias, usa una tarea:

Un error fatal dentro de una **tarea** queda capturado en su `Task<T>` y raylang te deja decidir.
`join` lo **re-lanza** (propagación por defecto: un fallo no se pierde en silencio); **`try_join` lo
devuelve como valor** — `Result<T, string>` con el mensaje del fallo — y el programa sigue. Es el
`recover` de Go, pero sin magia posicional: el fallo es un `Result` ordinario que se maneja con
`match`/`?`.

```rust
fn main() -> int {
    let t = spawn(fn() -> int { procesar_entrada_dudosa() });
    match (try_join(t)) {
        Result.Ok(v) => print("resultado: " + to_string(v)),
        Result.Err(msg) => eprint("fallo, sigo con el resto: " + msg),
    }
    0
}
```

Reglas:

- Los dos capturan **cualquier** error de ejecución, no solo `panic` explícito: división por cero,
  índice fuera de rango, overflow.
- `try_call` **anida**: el `try_call` más interno gana, y un fallo posterior en el cuerpo de fuera lo
  recupera el de fuera.
- Lo que llega al `Err` es el mensaje, sin la posición, en los tres motores. Sin `try_call`, un
  índice fuera de rango termina el programa diciendo dónde: `runtime error at 8:19: index 10 out
  of range (length 3)` en la VM, y en el binario nativo el mismo mensaje seguido de
  `at módulo:8:19`.
- **Una tarea es de un solo consumidor**: `join`/`try_join` la *consumen* (liberan su resultado — así
  un servidor de larga vida no acumula memoria por tarea terminada). Unirla dos veces, o unir una
  tarea cuyo `scope` ya cerró, es un error de ejecución (`task already consumed`).
- **Un fallo observado es un fallo manejado**: dentro de un `scope`, una tarea cuyo fallo ya
  observaste con `try_join` cuenta como terminada — el scope no cancela a sus hermanas ni re-lanza.
  Un fallo **no** observado conserva el comportamiento estructurado: cancela hermanas y propaga.
- `join` re-lanza siempre (observar ≠ unir). Un deadlock del scheduler no es recuperable (no queda
  ninguna fibra viva que pueda observarlo).
- Para lotes tolerantes a fallos: lanza una tarea por ítem y acumula los `Err` — un ítem corrupto no
  aborta el lote. El webserver ya usa este mecanismo por dentro: un handler que revienta responde
  500 (con su `trace_id` en el log) y el servidor sigue sirviendo.
- La tarea aísla el fallo también en memoria: su heap es propio (modelo de actores) y se descarta
  entero al fallar — no hay estado compartido a medio mutar que quede visible.

### El patrón actor (estado compartido entre fibras)

**Los heaps de fibra están aislados: lo que una closure de `spawn` captura se COPIA al arrancar
la fibra.** Un `var` o un campo de `struct` capturado **no** se comparte — cada fibra recibe su
copia profunda, y el mismo texto que dentro de una fibra significa "comparte" (los `struct` tienen
semántica de referencia) en un `spawn` significa "copia". Nada avisa: compila y arranca igual.
Regla: **entre fibras solo se comparten los canales y los handles**; una bandera `s.live = false`
que la fibra lectora debe ver es un bug — la señal es un canal que se cierra. El estado compartido de verdad tiene UNA forma: una **fibra dueña** del dato y un
**canal de peticiones** (el id de canal sí se comparte al transferir). Las peticiones con
respuesta llevan su canal de reply *dentro* del mensaje:

```rust
enum CounterMsg {
    Add(int),
    Read(Channel<int>),        // el reply viaja dentro del mensaje
}

fn counter_actor(ch: Channel<CounterMsg>) {
    var total = 0;
    var running = true;
    while (running) {
        match (recv(ch)) {
            Option.Some(m) => match (m) {
                CounterMsg.Add(n) => total = total + n,
                CounterMsg.Read(reply) => send(reply, total),
            },
            Option.None => running = false,   // canal cerrado → el actor termina
        }
    }
}

// Uso: crear el canal, spawn del actor, y cualquier fibra habla con él.
let ch: Channel<CounterMsg> = Channel.new();
spawn(fn() { counter_actor(ch); });
send(ch, CounterMsg.Add(5));
let reply: Channel<int> = Channel.new();
send(ch, CounterMsg.Read(reply));
```

El orden FIFO del canal da la coherencia (un `Read` ve todos los `Add` enviados antes por el
mismo emisor), y una operación servida entera por el actor es **atómica** — así se hace un
read-modify-write sin carreras. Dos reglas: los mensajes llevan **datos, jamás funciones**
(una closure dentro de un mensaje que cruza fibras no es transportable en el binario nativo),
y el actor muere cuando su canal se cierra (`close(ch)`).

**Lo que captura un handler es una COPIA**. Un servidor `web`, `rpc` o gRPC
corre cada conexión en su fibra, y lo que el handler captura del ámbito exterior (un `Map` de
estado, un contador) se copia al arrancar la fibra: mutarlo dentro del handler no persiste fuera.
Con `web`, además, el builder corre **en cada petición** (VM y nativo por igual), así que ni
siquiera una conexión keep-alive conserva el valor entre dos peticiones.
El estado compartido de un servicio vive en una base de datos o en un actor (esta sección):
nunca en un valor capturado.

**Fan-out desde un actor** (un suscriptor por canal: SSE, WebSockets, notificaciones): el actor
NO debe usar `send` a secas hacia sus suscriptores — `send` sobre un canal **cerrado** es un
error fatal (tumba la fibra del actor) y sobre uno acotado y **lleno** bloquea al actor entero
por un suscriptor lento. La forma correcta es `try_send(sub, v)`: `false` = ese suscriptor está
cerrado o saturado, y el actor lo da de baja (o descarta el evento) y sigue con los demás.

Las formas empaquetadas de este patrón, para no recablearlo: `kv.share`/`kv.open_shared` (un
`Store` clave/valor compartido, con `incr`/`set_if` atómicos servidos por el actor), y en el
framework `web`: `web.sessions` (estado por-sesión con cookie) y `web.state` (estado de
aplicación — ver la guía del framework).

### Determinismo y límites

- `ray run --deterministic` (o `RAYLANG_THREADS=1`): un solo hilo, orden FIFO — salida reproducible
  (tests). Con un solo worker no hay quien reanude a las demás mientras una fibra computa: un
  trabajo largo de CPU que conviva con un bucle de eventos (`select_timeout`, `ui.next_event_timeout`)
  debe ceder de vez en cuando (`time.sleep(1)`). Con varios workers los plazos de las otras fibras
  se cumplen aunque una no ceda.
- `ray run --fuel N` / `--heap N`: límites de instrucciones y de objetos vivos, para embeber raylang
  confinado (un bucle infinito o una fuga no cuelgan al anfitrión).
- La concurrencia corre en la **VM** (el default) y en el binario nativo (fibras M:N por defecto);
  `--interp` es el oráculo secuencial de desarrollo y rechaza `spawn`/canales con un error limpio.

## 16. FFI: llamar a C

`extern "lib" { … }` declara funciones C que se cargan dinámicamente y se llaman como cualquier función.
**Es la única frontera insegura del lenguaje**: la firma declarada se confía (una firma equivocada es
comportamiento indefinido).

```rust
extern "m" {                                   // "m" → libm (o el propio proceso si ya está enlazada)
    fn sqrt(x: float) -> float;
    fn pow(base: float, exp: float) -> float;
}

extern "c" {
    fn strlen(s: string) -> int;               // string → char* NUL-terminado (copia temporal)
    fn getenv(name: string) -> Option<string>; // char* de retorno: NULL → None; si no, copia
    fn fopen(path: string, mode: string) -> Option<ptr>;   // puntero opaco (no desreferenciable)
    fn fgetc(f: ptr) -> int;
    fn fclose(f: ptr) -> int;
    fn free(p: ptr) -> unit;                   // void de C → unit (también puede omitirse el retorno)
}

fn main() -> int {
    print(sqrt(2.0));
    print(strlen("hola"));       // 4
    0
}
```

Reglas (tabla completa en [`REFERENCE.md` §13](REFERENCE.md#13-ffi-tipos-marshalables)):

- Aridad 0 a 6 (el checker rechaza más parámetros); tipos: `int` (C `int`), `u64` (C `long`/`size_t`), `float`, `bool`, `string`/`bytes`
  (solo argumento), `ptr`, `unit`; retornos falibles como `Option<string>`/`Option<bytes>`/`Option<ptr>`.
- Los `bytes` que pases NUL-termínalos tú si el C lo espera (`b"texto\x00"`).
- Fuera de contrato: variádicas (`printf`) y structs por valor. Los callbacks valen mientras dura
  la llamada (abajo).
- No disponible en el playground web (wasm).

**¿La biblioteca se llama distinto en cada sistema?** Nómbrala por plataforma tras el nombre general:
`extern "z" windows "zlib1" { … }` (palabras `windows macos linux android ios freebsd`); el sistema en
curso usa la suya. Y antes de llamar a una biblioteca opcional, pregunta: `ffi.library_available("z")`
(`import std/ffi;`) dice si se puede cargar — una llamada a una biblioteca ausente es un error de
ejecución. El binario nativo enlaza sus bibliotecas **al compilar** (`-l<nombre>`): necesita los
archivos de desarrollo en la máquina que compila.

**¿La función C bloquea?** Márcala: `extern "c" blocking { … }`. En el binario nativo la concurrencia
corre sobre fibras fijadas a pocos workers; una llamada C que bloquea (E/S, una C-lib lenta) dejaría
varadas a las demás fibras de su worker. Con `blocking`, la llamada corre en un hilo de un pool aparte
y la fibra espera aparcada — mismo resultado, worker libre:

```rust
extern "c" blocking {
    fn sleep(seconds: int) -> int;             // bloquea de verdad → al pool
}
```

La marca no cambia valores ni tipos; donde no hay fibras (VM, `--without fibers`, fuera de una tarea
`spawn`) es inerte. Para llamadas cortas de CPU (`sqrt`, `strlen`) no la uses: el viaje al pool cuesta
más que la llamada.

**¿C te llama de vuelta?** Muchas APIs C piden un puntero a función: el comparador de `qsort`, la
fila de `sqlite3_exec`, el visitante de un enumerador. Declara el parámetro con tipo función y pasa
una función de raylang, con nombre o closure:

```rust
import std/ffi;

extern "c" {
    fn qsort(base: bytes, n: u64, size: u64, cmp: fn(ptr, ptr) -> int);
}

fn main() {
    let data = bytes_of([5, 3, 9, 1, 7]);
    var comparisons = 0;
    qsort(data, 5 as u64, 1 as u64, fn(a: ptr, b: ptr) -> int {
        comparisons = comparisons + 1;                       // el closure captura como siempre
        (ffi.read(a, 1)[0] as int) - (ffi.read(b, 1)[0] as int)
    });
    print(data);                                             // 0103050709
}
```

Tres reglas. El callback vale **mientras dura la llamada** y en el mismo hilo: si C guarda el
puntero para llamarlo después, o lo llama desde un hilo suyo, estás fuera de contrato (lo habitual
es que el programa aborte diciendo por qué).
Dentro del callback **no se puede esperar** (un canal vacío, `time.sleep`, `join`, la red): es un
error de ejecución. Y un error dentro del callback no se pierde: C recibe cero de ese callback y
la llamada `extern` falla con ese error cuando C retorna, así que `try_call` alrededor lo recupera.

**¿La función C falló y quieres saber por qué?** Las APIs POSIX dejan el motivo en `errno`:

```rust
import std/ffi;

extern "c" {
    fn fopen(path: string, mode: string) -> Option<ptr>;
}

fn main() -> int {
    match (fopen("/no/existe.txt", "r")) {
        Option.Some(f) => print("open ok"),
        Option.None => print(ffi.errno()),   // 2 = ENOENT; leerlo JUSTO tras la llamada
    }
    0
}
```

La regla: lee `ffi.errno()` **inmediatamente** después de la extern, sin E/S de raylang en medio
(cualquier operación que aparque la fibra deja correr a sus hermanas, que pueden pisarlo). Funciona
igual tras una extern `blocking` (el runtime trae el errno del hilo del pool de vuelta), en la VM y
en nativo.

**Parámetros de salida.** Muchas APIs C devuelven datos escribiendo en un búfer que les pasas (el
`dest` y el `destLen` de `compress` de zlib). Un `bytes` va como puntero a su propio búfer, sin
copia, así que C puede escribir ahí y el programa lo ve después. `ffi.buffer(n)` reserva n octetos
a cero para eso:

```rust
import std/ffi;

extern "z" {
    fn compress(dest: bytes, dest_len: bytes, src: bytes, src_len: u64) -> int;
    fn compressBound(n: u64) -> u64;
}

// Un uLongf de 64 bits little-endian: entrada (la capacidad) y salida (lo escrito).
fn u64_le(n: int) -> bytes {
    bytes_of([n & 255, n >> 8 & 255, n >> 16 & 255, n >> 24 & 255, 0, 0, 0, 0])
}

fn zlib_compress(src: bytes) -> Result<bytes, string> {
    let cap = compressBound(src.len() as u64) as int;
    let dest = ffi.buffer(cap);
    let len = u64_le(cap);
    if (compress(dest, len, src, src.len() as u64) != 0) {
        return Result.Err("compress failed");
    }
    let n = len[0] | len[1] << 8 | len[2] << 16 | len[3] << 24;   // C escribió el tamaño aquí
    Result.Ok(dest.sub_bytes(0, n))
}
```

**Punteros.** Un `ptr` no admite operadores ni `as`. `std/ffi` trae lo que hace falta: `ffi.null()`
para pasar NULL (o declara el parámetro `Option<ptr>` y pasa `Option.None`), `ffi.is_null(p)`,
`ffi.offset(p, n)` para apuntar `n` octetos más allá, `ffi.addr(p)` para la dirección como `u64` y
`ffi.read(p, n)` para copiar a un `bytes` lo que hay en esa dirección:

```rust
import std/ffi;

extern "c" {
    fn opendir(path: string) -> Option<ptr>;
    fn readdir(dir: ptr) -> Option<ptr>;   // struct dirent*, memoria de libc
    fn closedir(dir: ptr) -> int;
}

// La entrada cruda: los primeros `n` octetos de la struct dirent.
fn first_entry(path: string, n: int) -> Option<bytes> {
    let dir = opendir(path)?;
    let entry = readdir(dir).map(fn(e: ptr) -> bytes { ffi.read(e, n) });
    closedir(dir);
    entry
}
```

`ffi.read` confía en la dirección como una extern confía en su firma: leer donde no hay memoria
tumba el proceso. Solo NULL y una longitud negativa son error de ejecución.

Lo que C escriba lo ven también los alias del valor (`let d2 = dest;` comparte el búfer), y cada
evaluación de un literal `b"…"` es un búfer propio. C no debe escribir más allá de la longitud ni
quedarse con el puntero.

**Módulos y bibliotecas.** Una `extern fn` es del módulo que la declara, como una `fn`: fuera se
llama calificada (`zlib.compress(…)`), y dos módulos o dos paquetes pueden declarar la misma
función C. La VM carga la biblioteca al ejecutar (acepta `"z"`, `"libz"`, `"libz.dylib"` o una ruta);
el binario nativo la **enlaza al compilar** con `-l<nombre>`, así que necesita los archivos de
desarrollo de la biblioteca en la máquina que compila.

**Una biblioteca tuya.** Lo que la FFI no cubre (un callback que C guarda y llama más tarde, un
struct por valor, una función variádica) se envuelve en una biblioteca puente en C, compilada en
el proyecto, con una API plana. `[native] link_dirs = ["out"]` en `ray.toml` dice dónde queda:
`ray run` la carga de ahí y `ray build --native` enlaza contra ella, sin variables de entorno. Para
distribuir en macOS, `[app.macos] frameworks = ["out/libpuente.dylib"]` hace que `ray bundle` la
copie a `Contents/Frameworks` antes de firmar; compílala con `-install_name
@rpath/libpuente.dylib`.

**Pila**: en el binario nativo con fibras, tu llamada C corre sobre la pila de la fibra. Con externs
declaradas, el default sube solo a **1 MiB** por fibra (de los 128 KiB habituales; reserva virtual,
solo cuestan las páginas que se tocan). Si una C-lib necesita aún más, `RAY_FIBER_STACK_KIB=4096`
manda — la variable siempre gana al default.

## 17. Herramientas

```sh
ray dev [archivo]        # modo desarrollo: recompila y REINICIA ante cambios (solo si compila)
ray fmt archivo.ray      # formatea (canónico e idempotente); --write / -w reescribe en el sitio
ray fmt .                # un directorio: comprueba todos sus .ray (lista los que cambiarían, sale 1); con --write los reescribe
                         # conserva tus paréntesis y los comentarios pegados a cada operando/argumento
ray test [archivo]       # corre las funciones @test (filtro opcional por nombre); --watch re-corre ante cambios; --native [--release] sobre el binario nativo
ray doc archivo.ray      # documentación Markdown desde ///; `ray doc std/ui`, `ray doc ui.MenuItem`, `ray doc crypto.PASSWORD_ITERATIONS`;
                         # `ray doc bytes.index_of_from` / `Result.map` (Tipo.metodo) y, dentro de un proyecto, sus módulos y dependencias
ray check [archivo|dir]  # alias de `ray build`: chequea sin ejecutar (un directorio = el proyecto que vive ahí; también run/test/fmt)
                         # qué proyecto usa un comando: el ray.toml más cercano subiendo desde el DIRECTORIO ACTUAL; si no hay,
                         # el más cercano al archivo. Un archivo de un proyecto ANIDADO se corre desde dentro de él
                         # (`cd server && ray run sqlite.ray`) o por su directorio (`ray run server/`)
ray run --project server server/sqlite.ray   # o se dice cuál: --project <dir> fija el proyecto sin importar el directorio actual
                         # (también build/check/test/dev/profile/bundle/doc); va ANTES del archivo: detrás son argumentos del programa
ray check --native       # además avisa de lo que el binario nativo no soporta, sin compilar (automático si el ray.toml declara [native])
ray serve [dir]          # sirve un directorio estático por HTTP para previsualizar (127.0.0.1:8000; --host/--port)
ray build --templates-only vistas/        # compila templates .ray.html a funciones raylang tipadas (ver abajo)
ray repl                 # REPL interactivo
ray lsp                  # servidor LSP (diagnósticos, hover, definición, rename, completion…)
ray mcp                  # servidor MCP: expone check/run/test/fmt/doc a un agente LLM (docs/mcp.md)
ray build                # chequea + compila sin ejecutar (para CI: 0 ok / 65 error)
ray build --native       # transpila a Rust y compila un binario nativo (deploy)
```

**raylang con agentes LLM.** Si un modelo va a escribir raylang por ti, dale las dos piezas que
el proyecto trae de serie. Primero el contexto: **`llms.txt`** (raíz del repo) es el destilado
para LLMs — el delta contra Rust, las formas canónicas y los mensajes de error exactos; pégalo
en tu prompt o `CLAUDE.md`. Después el bucle de verificación: **`ray mcp`** expone al agente las
tools `ray_check`/`ray_run`/`ray_test`/`ray_fmt`/`ray_doc` con el código confinado (fuel + heap +
plazo, en subproceso), sirve `llms.txt` y el catálogo REFERENCE.md como resources
(`raylang://llms.txt`, `raylang://reference.md`) y, vía las *instructions* del `initialize`,
le dice al modelo desde el primer mensaje que los lea antes de asumir que algo falta (la stdlib
va embebida: una búsqueda de archivos no la encuentra). Las tools trabajan en **modo proyecto**:
`ray_check`/`ray_run`/`ray_test`/`ray_doc` aceptan `path` (archivo o directorio) y corren con el
proyecto real como contexto — tus módulos y las `[dependencies]` resuelven como en `ray run`;
el modo `code` (un snippet suelto) queda para experimentos autocontenidos. `ray_run` y `ray_test`
aceptan además `native: true`: compilan a binario nativo y corren ese, sin fuel ni tope de heap,
solo con plazo (`RAYLANG_MCP_NATIVE=0` lo niega). Con
Claude Code basta `claude mcp add raylang -- ray mcp`; para cualquier otro cliente MCP y el
detalle del confinamiento, `docs/mcp.md`.

**Compilación a binario nativo** (`ray build --native`): además de correr sobre la VM, un programa se
puede **transpilar a Rust** y compilar a un ejecutable de código máquina — el modelo *dev = VM / deploy =
nativo*, como el ciclo dev/release de Rust. El binario es **byte-idéntico a la VM** (verificado con
oráculos) y mucho más rápido: **2–6× la VM** en casi todo y **14×** en recursión y alocación. En el
banco poliglota, con Go y Rust en igualdad de condiciones, le gana a node en 8 de los 10 programas de
cómputo, va a la par de Go 1.27 (gana cinco, empata uno, pierde cuatro) y frente a Rust empata en
aritmética y queda entre 1,3× y 2,7× por detrás en cadenas y mapas (medido 17 dic 2026; tablas en
`benchmarks/poly/README.md`).

```sh
ray build --native fib.ray            # → binario './fib' (rustc -O, ~0,2 s, portable)
ray build --native fib.ray -o bin/fib # nombre de salida a medida
ray build --native fib.ray --release  # tier opt3+lto (~10% extra en alloc; corre en toda máquina del target)
ray build --native fib.ray --release --cpu native  # además, las extensiones de ESTA CPU (no portable)
```

Transpila el **lenguaje completo** (genéricos, traits, `dyn`, closures, `Map`, `match`…) + toda la I/O de
`std/fs`, sockets TCP/UDP, procesos del SO, FFI y la concurrencia: por defecto sobre el **scheduler M:N
de fibras** (corrutinas de pila propia + reactor `kqueue`/`epoll`, el mismo modelo que la VM), con
`--without fibers` como escape al modelo hilo-por-tarea. Los subsistemas con un
**crate de producción** —TLS (`rustls`), criptografía (`ring`), SQLite (`rusqlite`), regex acelerada— se enlazan **solo
cuando el programa los usa**: el transpilador genera un proyecto Cargo y compila con `cargo` enlazando solo
ese crate (mensaje `ok: … [ray-runtime: crypto]`). Si tu programa no toca ninguno, se compila con `rustc`
pelado (rápido, sin red). El binario nativo llama **al mismo código** que la VM (vía el crate compartido
`ray-runtime`) → paridad por construcción.

Para excluir un subsistema (build hermético, *cross-compile*, contenedor endurecido, o cuando el camino
con-crate es inalcanzable), `--without` lo deja fuera: los detectados por uso (`crypto`, `tls`, `sqlite`)
caen en un *stub* con error claro, `regex` vuelve al motor escrito en raylang, y los que van **por
defecto** (`mimalloc`, `ahash`, `fibers`, `process`) se desactivan — quitar los tres primeros devuelve el
binario a la vía rápida de `rustc` pelado con hilo-por-tarea:

```sh
ray build --native app.ray --without tls,sqlite
ray build --native app.ray --without mimalloc,ahash,fibers   # rustc pelado, sin proyecto Cargo
```

Cuando es una **política estable** del proyecto, decláralala en `ray.toml` (el `--without` de CLI se
**une** a ella):

```toml
[native]
without = ["tls", "sqlite"]   # este servicio nunca enlaza TLS ni SQLite en el binario nativo
```

**Modo desarrollo** (`ray dev`): vigila los fuentes del proyecto (`.ray`, `.ray.html`, `ray.toml`)
por **eventos de kernel** (FSEvents/inotify/ReadDirectoryChangesW — la misma maquinaria de `fs.watch`; cero coste en
reposo, y con fallback a sondeo de mtimes en builds `--without watch`) y ante un cambio reinicia
el programa — un template editado se regenera al relanzar, y un servidor con `serve_graceful`
**drena** sus conexiones antes de morir (el reinicio manda SIGTERM). Con la compilación en
milisegundos, el ciclo editar→ver es de decenas de ms desde el guardado. Al terminar el programa,
`ray dev` distingue: una app **interactiva** (una TUI que entró a modo crudo) que salió limpia la
cerraste tú con su propia tecla → `ray dev` **sale con ella**, sin teclas extra; un **script** que
termina queda a la espera del siguiente cambio para re-correr (el contrato del modo watch; una
sola **`q`** sale), y un programa que **crashea** también espera — editas el fix y se relanza
solo. El hub de live-reload arranca siempre pero es **inerte para una app de consola**: lo usan
el webserver (inyecta el snippet al servir HTML) y las ventanas de `std/ui` (el runtime se
suscribe al hub y recarga la página; `mount_embed` sirve los assets del disco en vivo, así que
un cambio en `assets/` se ve sin reiniciar el proceso ni perder el estado del backend).

**`ray test --watch`** es el mismo bucle aplicado al runner: re-corre **solo las suites cuyo
grafo de imports alcanza el archivo cambiado** (el anuncio lleva el conteo; `ray.toml`, un
archivo borrado o desconocido, o una suite rota re-corren todo — la vía segura), limpia la
pantalla entre corridas en un terminal, un cambio a mitad de corrida la corta y re-corre, un
guardado sin cambios reales se ignora, y `q` sale. No hay check-before-restart: la propia
corrida muestra el diagnóstico si algo no compila. `ray test` acepta además varias suites
explícitas (`ray test a.ray b.ray [filtro]`).

**`ray profile archivo.ray`** corre el programa en la VM con el perfilador por función y,
al terminar, imprime en stderr una tabla ordenada por **tiempo propio** (la función sin sus
hijos): propio, %, inclusivo, llamadas y media por llamada. Es la herramienta para el "¿dónde
se va el tiempo?" que antes había que hacer a mano con `time.monotonic_nanos()`: los
builtins (`split`, `to_string`, `get`…) no son funciones y su coste aparece en el propio de
quien los llama, así que una función con mucho propio y pocas llamadas es un bucle caro, y
una con muchas llamadas y poco propio es candidata a llamar menos. `--json --out perfil.json`
deja el informe en un archivo para compararlo entre corridas; `--top N` acorta la tabla. El
perfilador **descuenta su propio coste** (dos lecturas de reloj y un mutex por llamada, calibrados
al arrancar y restados a cada marco por sus llamadas de dentro); la cabecera dice cuánto. Solo VM
(en el nativo usa `perf`/Instruments); el informe sale también tras `exit()` o un error. El capítulo [Rendimiento](handbook/performance.md) del handbook lo usa en un caso real, de la medición a la versión optimizada.

Antes de reiniciar, `ray dev` **compila primero** (chequeo en ms) y **solo reinicia si el cambio
compila**: un error a medio escribir imprime su diagnóstico y **deja el programa anterior en marcha**
(no tira un servidor que funciona por un cambio roto). Además hace **debounce** de una ráfaga de
guardados (p. ej. tu editor + un formateador) en un solo reinicio.

**Sin conexiones caídas entre reinicios** (unix): con `ray dev --port 8080` (o `--listen host:port`,
o `[dev] listen = "127.0.0.1:8080"` en `ray.toml`) el supervisor **retiene el socket de escucha** y
cada reinicio lo **adopta** en vez de re-vincularlo — el puerto nunca se cierra, así que una petición
que llega durante el reinicio **se encola** (no se rechaza) y la atiende el programa nuevo. El downtime
percibido es el de una compilación (ms). Tu `tcp_listen`/`serve` no cambia: adopta el socket heredado
de forma transparente cuando el `host:port` coincide. (El estado en memoria del programa **se resetea**
por reload; si quieres estado persistente entre reloads, guárdalo en un `sqlite.connect("dev.db")`.)

Y **live-reload del navegador**: `ray dev` levanta un canal SSE lateral e
**inyecta** en tus respuestas HTML (del paquete `webserver`) un `<script>` que **refresca la página**
sola cuando un cambio compila y reinicia; una app de escritorio de `std/ui` (sin servidor, por
`ray://app`) se suscribe sola desde el runtime y recarga sus ventanas igual. No tocas nada;
en producción no se inyecta ni se suscribe. (Es un canal
solo-de-dev, distinto del SSE de tu aplicación: tu `sse_open`/`sse_event` sigue en tu puerto, intacto.)

Pruebas con `@test` (una función `() -> bool` o `() -> unit` que usa `assert`); cada test corre
**aislado** (un panic no tumba la batería):

```rust
@test
fn suma_ok() -> bool { 2 + 2 == 4 }

@test
fn con_assert() {
    assert(1 < 2);
    assert_eq(cuadrado(3), 9);
}
```

Las `@test` pueden vivir **en cualquier módulo** del proyecto (junto al código que prueban): `ray
test` corre las de la entrada y las de todos los módulos que importa, calificadas por su módulo
(`math.suma_ok`). Además, cada archivo `tests/*.ray` junto al `ray.toml` es una **suite de
integración**: importa los módulos del proyecto (`import math;`) y sus `@test` corren como una
suite aparte. Un fallo reporta su mensaje **y su ubicación** (`at módulo:línea:col`, apuntando a tu
`assert`, no al prelude).

`ray test` sale con **0** (todo verde) o **1** (hubo fallos) — ideal para CI; 65 si algo no
compila. Un filtro (`ray test suma`, o `ray test archivo.ray suma`) selecciona por subcadena del
nombre.

**`ray test --native [--release]`** corre las mismas pruebas sobre el **binario nativo**:
cada suite se compila una vez a un ejecutable cuyo `main` despacha por el nombre de la prueba, y
cada prueba corre como un proceso aparte (aislada, como en la VM). El informe y los códigos de
salida son los mismos; la única diferencia es que un fallo no trae la línea `at módulo:línea:col`
(el nativo no lleva traza). Honra `[native] without`, los assets embebidos y `[app]` del
proyecto; `--release` usa el perfil optimizado. Úsalo en CI junto al `ray test` normal: es la
forma de cazar una divergencia VM/nativo antes de que la vea un usuario del binario. Parar el
runner (Ctrl-C, o SIGTERM a su pid) termina también el binario de prueba en curso: una prueba
colgada no deja un proceso huérfano.

### Templates compilados (`.ray.html`)

Para SSR, además del motor runtime (`std/template`, §12), un template puede **compilarse a una
función raylang tipada**: el archivo `vistas/lista.ray.html` declara su firma en la primera línea y
**es un módulo importable tal cual** — el loader lo compila en memoria al resolver `import
vistas/lista;`, sin generar ningún archivo en el proyecto. Reparto de roles: los compilados son
la opción por defecto (tipados, y solo ellos soportan `{% include %}`/`{% extends %}`/`{% block %}`/
`{% let %}`); el motor runtime es un subconjunto (interpolación + `if`/`for`) para plantillas
**dinámicas** — cargadas de disco o BD en caliente — que no existen en build time:

```html
{% params titulo: string, filas: [string] %}
<h1>{{ titulo }}</h1>
<ul>{% for fila in filas %}<li>{{ fila }}</li>{% endfor %}</ul>
```

No hay nada que regenerar ni commitear: `ray run`/`ray build`/`ray test` compilan el template al
vuelo cada vez (el template es la única fuente de verdad), y **los errores apuntan al template**:
un typo en `{{ titluo }}`, una expresión mal formada o un error de runtime se reportan con la
línea y el fuente del `.ray.html`. Para **inspeccionar** el módulo generado,
`ray build --templates-only vistas/` lo materializa al lado
(`vistas/lista.ray`, `pub fn render(...) -> string`); si ese `.ray` queda en el proyecto, el
loader lo ignora y sigue prefiriendo el template.

```rust
import vistas/lista;
let html = lista.render("Informe", filas);
```

Los `{{ expr }}` admiten expresiones raylang (`{{ p.nombre }}`, `{{ n + 1 }}`) con autoescape HTML
(`{{& expr }}` crudo); `{% if/elif/else %}`, `{% for %}` y `{% let nombre = expr %}` (local
inmutable) son los de raylang. Los templates **componen**: `{% include vistas/tarjeta(n) %}`
incluye otro template **por su ruta** — sin conocer el nombre de la función generada ni importar
nada (el generador importa y llama al `render` él) — y empalma su HTML **sin re-escapar** (el
partial ya escapó sus datos). Un `{% include expr %}` sin la forma `ruta(args)` empalma la
expresión cruda (p. ej. el `contenido` de un layout); `{% import ruta [as x] %}` sigue disponible
para usar funciones de otro módulo en las expresiones. Y **heredan** (estilo Jinja, resuelto en
compilación): el layout marca huecos con `{% block cuerpo %}defecto{% endblock %}` y el hijo hace

```html
{% params titulo: string, precios: [int] %}
{% extends vistas/base %}
{% block cuerpo %}<p>{{ precios.len() }} precios</p>{% endblock %}
```

Las rutas de `{% include %}`, `{% import %}` y `{% extends %}` siguen **una sola convención**:
desde la **raíz del proyecto** (donde vive `ray.toml`), como los `import` de raylang.

— la firma es la del hijo (las variables que use el layout deben estar en sus params: el checker
lo exige), un bloque no sobreescrito conserva su defecto, y el layout compila también standalone.
La ventaja sobre el
motor runtime: **un typo en una variable es error de compilación** (no un `""` silencioso) y el
render es ~2× más rápido (cero parseo en runtime). El motor runtime queda para plantillas dinámicas
(cargadas de disco/BD en caliente). En el editor (VSCode/Sublime + `ray lsp`), un `.ray.html` tiene
diagnósticos en vivo (errores del template y de tipos, mapeados a su línea), **autocompletado
dentro de `{{ }}`/`{% %}`** (los params tipados de la cabecera, las variables de los `{% for %}`
en ámbito, y tras un `.` los métodos/builtins del receptor), **hover** con el tipo real de la
expresión, **ir-a-definición** (un param lleva a su `{% params %}`), **signature help** al
escribir los argumentos de una llamada, y **formateo** (también `ray fmt archivo.ray.html`):
cada `{% %}` en su línea con indentación por bloques, `{{ }}` inline.

**Editores**: extensión de VSCode (`editors/vscode`), paquete de Sublime Text (`editors/sublime`) y
extensión de Zed ([ray-language/zed-raylang](https://github.com/ray-language/zed-raylang), gramática
tree-sitter en [ray-language/tree-sitter-raylang](https://github.com/ray-language/tree-sitter-raylang)),
todos sobre `ray lsp`; Neovim/Helix lo usan directo. **Playground web**: la VM compilada a WASM corre el lenguaje
núcleo en el navegador (sin red/FFI/cripto).

Documenta con `///` (en la línea anterior a `fn`/`struct`/`enum` públicos): lo leen `ray doc` y el hover
del editor.

## 18. Recomendaciones y mejores prácticas

- **`let` por defecto, `var` solo si mutas.** Un binding inmutable comunica intención y evita bugs.
- **Errores como valores, no `panic`.** Devuelve `Result`/`Option` y propaga con `?`. Reserva
  `panic`/`assert` para invariantes internas (bugs), no para entrada del usuario.
- **Deja que el checker trabaje por ti.** Los `match` son exhaustivos: si añades una variante a un enum, el
  compilador te señala cada `match` que falta actualizar. Aprovecha eso — evita el brazo `_` cuando quieras
  esa red de seguridad.
- **Anota las firmas, infiere los locales.** Las firmas son documentación y frontera de tipos; los locales
  (`let x = …`) se leen mejor sin anotación salvo que sea indeterminado.
- **UFCS y pipelines para legibilidad.** `datos.filtra().mapea()` o `datos |> filtra() |> mapea()` se leen de
  izquierda a derecha, en el orden en que ocurren.
- **Iteradores perezosos para transformar colecciones.** `.iter().map().filter().collect()` no crea arreglos
  intermedios; fusiona el trabajo en una sola pasada.
- **`StringBuilder` para acumular strings en bucle.** `s = s + trozo` en un bucle es O(n²).
- **Módulos: `pub` mínimo + cápsulas.** Expón solo la superficie que otros necesitan; usa `mod.ray` para que
  los internos de un paquete queden protegidos.
- **Concurrencia por canales, no por estado compartido.** El modelo de actores lo hace natural: pasa datos por
  un canal en vez de compartir una estructura mutable. Canales acotados donde haya productores rápidos.
- **SQL siempre con parámetros.** Los cuatro clientes de `db` enlazan (`?`/`$1`/BSON); no interpoles valores
  en el SQL.
- **Prueba con `@test` + `assert_eq`.** Barato y va con el código; `ray test` en tu CI.
- **Formatea con `ray fmt`.** Un estilo único, sin discusiones.
- **Nombres sin sobrecarga.** raylang no tiene sobrecarga de funciones, así que la stdlib desambigua por
  nombre: p. ej. `index_of` (buscar en string) vs `position` (buscar en arreglo). Sigue esa convención.
- **La cripto de producción es `std/crypto`** (`crypto.sha256`, `crypto.hmac_sha256`, …, respaldada por
  `ring`, tiempo constante). Las implementaciones en raylang de `examples/web/` son demostración del lenguaje.

## 19. Gotchas

Cosas que sorprenden viniendo de otros lenguajes:

- **`break`/`continue` son sentencias y solo valen en la espina del cuerpo del bucle** (ramas de
  `if`, brazos de `match`, bloques, valores de `let`): dentro de un argumento u operando el
  compilador los rechaza, y dentro de una función anónima están "fuera del bucle". Los patrones
  que suelen evitarlos (extraer a función, búsquedas de la stdlib, `.take(n)`) están en §4, "Salir
  temprano".
- **`match` casa enums, tuplas, structs y primitivos**: `match (n) { 0 => …, _ => … }`,
  `match ((m, p)) { ("GET", "/") => …, _ => … }` y literales dentro de un payload
  (`Shape.Rect(w, 0)`). Un `int`/`string`/`char` siempre necesita el brazo `_` (los literales no
  los agotan); las guardas (`patrón if cond`) siguen valiendo para el resto de condiciones.
- **Los brazos de `match` con cuerpo de bloque llevan coma.** `Option.Some(v) => { hacer(v); },` — la coma
  detrás de `}` es necesaria.
- **El escrutinio de `match` va entre paréntesis** (`match (e) { … }`), como `if`/`while`. Evita la
  ambigüedad con el literal de struct.
- **La asignación no es expresión** (`x = y = 5` no existe). En un brazo de `match` vale la forma corta
  `=> x = y,`, azúcar de `=> { x = y; },` (vale `unit`).
- **Precedencia estilo C en los bit a bit**: `(flags & 32) != 0`, con paréntesis — `&`/`|`/`^` ligan más
  flojo que `==`/`!=`.
- **Un literal en cola tras un `if`/`while` de sentencia YA FUNCIONA**: `if (c) { … }`
  seguido de `(a, b)` o `[1, 2]` en la línea siguiente es el `if` como sentencia y el literal
  como valor del bloque — antes se parseaba como llamada/indexación del valor del `if` y había
  que esquivarlo con `return`. La regla (SPEC §5): en posición de sentencia, una forma-con-
  bloque termina en su `}`; para aplicar postfijos a su VALOR, ponla tras un `let` o entre
  paréntesis (`let x = if (c) { f } else { g }(1);` sigue siendo una llamada).
- **Firmas explícitas siempre.** Los parámetros y el retorno de una función se anotan; no se infieren.
- **Lo indeterminado pide contexto.** `[]`, `Option.None`, `Map.new()`, `Arbol.Hoja` (variante sin payload
  de un enum genérico) no pueden inferir su tipo solos → anótalo (`let t: Arbol<int> = …`) o dáselo el
  contexto (argumento, retorno).
- **Semántica de referencia** en arreglos/structs/`Map`: al asignarlos o pasarlos a una función, comparten el
  objeto (mutar uno muta el otro). Los primitivos (int/float/bool/char/u\*) y las tuplas se copian.
- **No hay `null`.** Usa `Option<T>` y `match`/`?`.
- **No hay excepciones ni sobrecarga de funciones.** Errores como valores (§7); un nombre, una firma.
- **Nombres de builtin.** El archivo de entrada no puede redefinir un builtin (es error), ni `from M import
  close;` sin `as`. Un módulo sí puede (`pub fn close(c: Conn)`): se consume calificado (`proto.close(c)`)
  y dentro del módulo el builtin queda en `builtin.close`.
- **`from` es palabra clave** (del sistema de módulos): no vale como nombre de variable o parámetro.
- **Sin aritmética de `char`.** `'a' + 1` es error; usa `char_code`/`char_from_code`.
- **Los strings se indexan por carácter y son inmutables.** `s[i]` da `char` (no byte); `s[i] = c` es
  error. Para bytes crudos: `s.to_bytes()`.
- **En una ruta calificada de módulo se usa el nombre del archivo (leaf)**, no la ruta completa: importas
  `geo/formas/circulo` y lo usas como `circulo.area(...)`. Con colisión de leafs, `import … as otro;`.
- **La interpolación es `"${expr}"` en strings normales** (no hay prefijo `f"…"`). Un `$` sin `{` es
  literal; `\${` escapa.

---

¿Falta algo o quieres el detalle exacto de una construcción? Mira **[`REFERENCE.md`](REFERENCE.md)**
(el catálogo completo), **`SPEC.md`** (normativa) o los **160+ ejemplos** en `examples/`.
