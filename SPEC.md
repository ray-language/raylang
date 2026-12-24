# Especificación del lenguaje raylang

**Versión del lenguaje: 1.27.140** (esta especificación versiona con el lenguaje; ver §12).

Este documento es **normativo**: define qué es un programa raylang válido y qué hace. Los otros
dos documentos del proyecto no lo son: [DESIGN.md](DESIGN.md) es la *crónica de diseño* (el
porqué de cada decisión, fase a fase) y el libro (`book/`) es la *pedagogía* (cómo se construyó).
Ante un conflicto, manda esta SPEC; un conflicto entre la SPEC y la implementación es un bug de
una de las dos y debe resolverse explícitamente.

**Conformidad.** raylang tiene **tres motores** que deben producir **comportamiento observable
idéntico** (stdout, errores, código de salida) para todo programa determinista:

1. la **máquina virtual de bytecode** — el motor de producto (`ray run`);
2. el **binario nativo** (`ray build --native`), que transpila el programa a Rust y lo compila a
   código máquina — su salida es **byte-idéntica** a la de la VM (corpus de paridad en la suite);
3. el **intérprete de árbol** (`ray run --interp`), que es el **oráculo secuencial** de desarrollo.

La suite lo verifica por oráculo cruzado en las tres direcciones. Las excepciones están acotadas
y listadas: la concurrencia (§9) y la E/S asíncrona **no existen en el intérprete** (da un error
limpio "requires the VM"), y los subsistemas que un binario nativo excluye a propósito
(`--without …`, ver [REFERENCE.md](REFERENCE.md) §14) responden con un error de ejecución
explícito en vez de silencio. Una función que el transpilador **no sabe traducir** no rompe la
paridad en silencio: en un build de desarrollo se emite como *stub* que falla al llamarse (con
aviso al compilar) y en **`--release`** —y en `ray bundle`— es un **error de compilación** (M346;
`--no-stubs` fuerza el error en dev, `--allow-stubs` admite los stubs en release).

Notación de gramática: EBNF con `{ x }` = cero o más, `[ x ]` = opcional, `|` = alternativa,
`'x'` = literal. Las producciones léxicas (§1) operan sobre caracteres; las sintácticas (§2, §4–
§6) sobre tokens.

---

## 1. Léxico

La entrada es texto **UTF-8** (una entrada con UTF-8 inválido se rechaza al leer el archivo). Un
**BOM** inicial (`U+FEFF`) se ignora y no ocupa columna; en cualquier otra posición es un carácter
inesperado. El lexer produce tokens; cada token lleva posición 1-basada `(línea, columna)` y su
longitud en caracteres. **Ningún token cruza líneas.**

- **Comentarios**: `//` hasta el fin de línea. No hay comentarios de bloque.
- **Identificadores**: `[A-Za-z_][A-Za-z0-9_]*`, excluidas las palabras clave. Los nombres con
  `#` o `::` no son escribibles por el usuario (los usan las bajadas internas y los módulos).
- **Palabras clave** (reservadas):
  `let var fn return if else while for in true false struct const enum match trait impl dyn
  pub import from extern as` y las de tipo `int float bool string char bytes ptr u8 u32 u64`.
- **Literales**:
  - *Entero*: dígitos decimales (`42`) o con **prefijo de base** (M118): `0x`/`0X` hexadecimal
    (`0x1F`), `0o`/`0O` octal (`0o755`), `0b`/`0B` binario (`0b1010`). Al menos un dígito tras el
    prefijo (`0x` solo es error léxico). **Separadores** `_` (1.27.75) entre dos dígitos de la base,
    en enteros y flotantes (también en la fracción y el exponente): `1_000_000`, `0xFFFF_FFFF`,
    `0b1010_0101`, `1_000.5`; no cambian el valor. `1_`, `1__0`, `0x_FF` y `1_.5` son error léxico. **Sufijo** opcional `u8`/`u32`/`u64` pegado a los
    dígitos (`255u8`, `0xFFu32`): el literal es de ese tipo sin contexto, y debe caber en él
    (si no, error léxico). Sin sufijo, un literal que cabe en `int` (i64) es `int` (y se coerciona
    al `u*` del contexto, §5); uno que **no cabe en `int` pero sí en `u64`** (`0xFFFFFFFFFFFFFFFF`)
    es **amplio**: vale `u64` sin contexto. Más allá de `u64`, error léxico. Sin separador `_`
    (diferido).
  - *Flotante*: siempre decimal (los prefijos de base son solo para enteros).
  - *Flotante*: `dígitos '.' dígitos` (`3.14`), con **exponente** opcional `e|E [+|-] dígitos`
    (`1e21`, `1.5e-3`, `2E+10`); un exponente hace el literal flotante aunque no lleve punto.
    Justo tras el `.` de un acceso a campo, una tira de dígitos es siempre un **índice de
    tupla** (entero decimal, sin punto, exponente ni prefijo de base): `r.0.1` son dos
    accesos, no `r` seguido del flotante `0.1`. Tras `..` sí empieza un número (`0..1.5`).
    Un `.` sin dígito decimal no es flotante; un `e` sin dígito (o sin dígito tras el signo) no
    es exponente (`1eabc` = entero `1` + identificador).
  - *Cadena*: `"…"` con escapes `\n \t \r \0 \\ \" \` \$`, más `\xNN` (dos dígitos hex → el code
    point `U+00NN`, 0–255) y `\u{H…H}` (1–6 dígitos hex → un code point Unicode; error si excede
    `U+10FFFF` o es un surrogate). No admite saltos de línea literales.
  - *Cadena plantilla* (M95): `` `…` `` — mismo valor y mismo token que `"…"`, con dos
    diferencias: la comilla doble `"` es **literal** (no se escapa) y los **saltos de línea**
    están permitidos (multilínea, literales). El backtick literal se escapa `` \` ``. Interpola
    igual que cualquier cadena.
  - *Cadena interpolada*: cualquier cadena (`"…"` o `` `…` ``) con `…${expr}…`. `${expr}`
    contiene **una** expresión; el `$` solo es especial seguido de `{` (`"$5"`, `"{n}"` son
    literales; `\${` es un `${` literal). Azúcar: se desazucara a concatenación con
    `to_string(expr)` (§6.6).
  - *Carácter*: `'a'` con escapes `\n \t \r \0 \\ \'`, más `\xNN` y `\u{H…H}` (como en cadena). Un
    code point Unicode.
  - *Bytes*: `b"…"` con los escapes de cadena más `\xNN` (octeto arbitrario, dos dígitos hex).
  - *Booleano*: `true` / `false`.
- **Operadores y puntuación**: `+ - * / % == != < <= > >= && || ! = & | ^ ~ << >> ( ) { } [ ]
  , ; : . .. -> => ? |> @`. El lexer siempre emite `>>` como un token; el parser lo **parte**
  en dos `>` al cerrar argumentos de tipo (`Caja<Caja<int>>` es válido).

## 2. Programas, módulos e ítems

```ebnf
programa    = { item } ;
item        = import | from_import | [ anotaciones ] [ 'pub' ] declaracion ;
declaracion = funcion | struct | enum | trait | impl | const | alias_tipo ;
import      = 'import' ruta_modulo [ 'as' IDENT ] ';' ;
from_import = [ 'pub' ] 'from' ruta_modulo 'import' nombre [ 'as' IDENT ]
              { ',' nombre [ 'as' IDENT ] } [ ',' ] ';' ;
ruta_modulo = IDENT { '/' IDENT } ;
anotaciones = { '@' IDENT [ '(' IDENT { ',' IDENT } ')' ] } ;
```

- **Módulo = archivo**; su identidad es su **ruta** desde la raíz del proyecto (el directorio del
  archivo de entrada). `import a/b/c;` liga el *leaf* (`c`; `as` renombra). El acceso es
  calificado: `c.f(...)`, `c.Tipo`, `c.Enum.Variante`. El separador `/` solo existe en el
  `import`.
- La lista de un `from … import` puede repartirse en **varias líneas** (el léxico ignora los saltos
  de línea) y admite **coma final**. `ray fmt` la deja en una línea si cabe en **100 columnas** y la
  envuelve a un nombre por línea si no —sin coma final, que dejaría el `;` colgando. Con el mismo
  umbral reparte una **cadena de métodos** de dos o más eslabones (el receptor se queda en su sitio y
  cada `.metodo(…)` baja una línea) y las **listas delimitadas**: argumentos de llamada, parámetros de
  `fn` y literales de arreglo, tupla, struct y Map. Una lista delimitada cierra su delimitador **en
  línea propia**; una forma sin delimitador propio (el `;` del import, el `)` que no es de la cadena)
  lo pega al último elemento.
- **`pub`** exporta funciones, structs, enums, traits y consts. Referenciar un ítem no-`pub` de
  otro módulo es error. `pub from M import x;` **reexporta** (construye la cara pública).
- **Nombres de builtin en módulos** (M196): un módulo puede definir una función `pub` con el
  nombre de un builtin (`pub fn close(c: Conn)`), porque se consume calificada (`proto.close(c)`).
  Dentro de ese módulo el nombre pelado es la función propia; el builtin queda alcanzable por el
  pseudo-módulo **`builtin`** (`builtin.close(c.sock)`; `builtin.x` con un `x` que no existe es
  el error normal de nombre no declarado). El archivo de **entrada** no puede redefinir un builtin (su nombre pelado se resuelve
  antes que cualquier función de usuario), y `from M import close;` sin alias es error por la misma
  razón: `import M;` + `M.close(...)`, o `from M import close as cerrar;`. El UFCS `x.close()` sigue
  resolviendo al builtin fuera del módulo (el builtin va antes que el paso 5 de §6.3): la forma
  calificada es la canónica.
- **Cápsulas**: la presencia de `P/mod.ray` vuelve `P/` direccionable (`import P;` carga
  `P/mod.ray`) y **encapsula** su subárbol: importar `P/interno` desde fuera de `P/` es error.
  `P.ray` y `P/mod.ray` a la vez es error (forma canónica única). La regla va sobre el ARCHIVO,
  no sobre el texto del import: el mismo módulo interno nombrado por otra ruta (`import
  src/P/interno;`) es el mismo error. La fachada arma su cara pública con lo que declara `pub` y
  con `pub from P/interno import a, B as c;` (reexportar). Un struct se puede reexportar
  **opaco** — `pub from P/interno import opaque T;` (`opaque` es contextual: solo delante de un
  nombre) —: fuera de la cápsula `T` se nombra, se pasa y se usa con lo que la cápsula exporta,
  pero no se construye con un literal, no se desestructura y no se accede a sus campos; dentro
  es un struct corriente. Solo una fachada puede hacerlo, y solo de un struct. Las cápsulas anidan: `P/Q/mod.ray` es
  interna a `P`; quien está dentro de `P` la usa por su fachada. Dentro de un paquete, sus
  módulos se importan por el `[package] name`, sea cual sea la clave con que lo declare quien lo
  consume.
- Los **tipos** se namespacan por módulo (dos módulos pueden definir `Node`); las funciones
  también, y las `extern fn` (1.27.66): cada una es del módulo que la declara —se llama por su
  nombre dentro y calificada desde fuera— y su símbolo C es aparte, así que dos módulos pueden
  declarar la misma función C. `main` vive en el módulo de entrada.
- **Anotaciones** (conjunto cerrado): `@test` sobre funciones `() -> bool` o `() -> unit`;
  `@derive(Eq, Show, Hash, ToJson, Clone)` sobre structs/enums **no genéricos** — `Clone` genera
  `clone(self) -> Self`, una copia **superficial** (M221: los campos por valor se copian; los de
  referencia —arreglos, mapas, structs, canales— se comparten, igual que al escribir el literal a
  mano); `Hash` genera
  `hash(self) -> int` combinando el `.hash()` de los campos (un campo `float`/array no es
  hashable) y `ToJson` genera `to_json(self) -> string` (su trait vive en `std/json` y debe estar
  en ámbito para derivarlo; campos: primitivos, structs/enums con `ToJson`, `[T]`, `Option<T>` →
  `null` y `Map<string, T>`, anidados — M445). `Ord` **no** es derivable: se implementa a mano. Cualquier otra
  anotación es error.
- **`main`** es obligatoria en el programa de entrada: sin parámetros, retorno `int` o `unit`.
  El código de salida del proceso es ese `int` (`& 0xFF`) o `0`. Excepción: si `print`/`eprint`
  —o la salida del propio CLI (`ray fmt`, `ray doc`…)— encuentran su destino **cerrado** (un pipe
  roto, `programa | head`), el proceso termina en silencio con código **141** (128+SIGPIPE, la
  convención Unix); `io.write`/`io.flush` en cambio devuelven `Err` y el programa decide.

## 3. Tipos

```ebnf
tipo = 'int' | 'float' | 'bool' | 'string' | 'char' | 'bytes' | 'ptr'
     | 'u8' | 'u32' | 'u64'
     | '[' tipo ']'
     | '(' tipo ',' tipo { ',' tipo } ')'
     | 'fn' '(' [ tipo { ',' tipo } ] ')' [ '->' tipo ]
     | 'dyn' nombre_trait { '+' nombre_trait }
     | IDENT [ '<' tipo { ',' tipo } '>' ]        (* struct/enum/Map/Channel/Task/param de tipo *)
     | IDENT '.' IDENT [ '<' … '>' ] ;            (* tipo calificado por módulo: M.Punto *)
nombre_trait = IDENT [ '.' IDENT ] ;                (* trait local o calificado por módulo: M.Trait (M310) *)
```

- **Primitivos**: `int` (entero con signo de 64 bits), `float` (IEEE-754 doble), `bool`,
  `string` (secuencia inmutable de caracteres Unicode; se indexa y mide **por carácter**),
  `char` (code point), `bytes` (secuencia inmutable de octetos), `unit` (el tipo del bloque
  vacío y del retorno omitido; **escribible** en posición de tipo — `fn f() -> unit`, útil sobre
  todo en firmas `extern` (§FFI) y tipos `fn`; no es palabra clave: se resuelve como nombre de
  tipo, igual que `Map`/`Channel`/`Task`, y **sombrea** cualquier struct/enum del usuario que se
  llame así).
- **Enteros sin signo** `u8`/`u32`/`u64`: aritmética, comparación y bits **con wrapping** al
  ancho (por diseño). Implementan `Eq`/`Show`/`Ord`/`Hash` como `int` (M356). Solo operan con su mismo ancho, salvo la **cuenta de un desplazamiento**
  (`<<`/`>>`), que puede ser `int` o el mismo ancho (es un conteo, no un valor del dominio; el
  resultado es el tipo del operando izquierdo, y una cuenta fuera de rango envuelve). La
  conversión es explícita con `as`. Un **literal entero** sin sufijo adopta el ancho del contexto
  si cabe (fuera de rango = error de tipos); con sufijo ya tiene ancho (§3) y un contexto de otro
  ancho es error.
- **Arreglos `[T]`**, **`Map<K,V>`** (claves *hashables*: `int`, `string`, `char`, `bool`,
  `bytes` — `float` no —, las **tuplas** y los **`Option`** de claves, y los structs y enums
  **no genéricos** con `@derive(Eq, Hash)` cuyos campos son a su vez claves. Son los tipos que cumplen el trait marcador **`MapKey`**, que no
  tiene métodos ni admite un `impl` a mano. Un parámetro de tipo solo puede ser clave con el
  bound `P: MapKey`, y cada instanciación lo verifica. La igualdad y el orden de las claves son
  **estructurales** (campo a campo en orden de declaración; una tupla, elemento a elemento;
  las variantes de un enum, en su orden de declaración; en `Option`, `None` antes que `Some`) y la clave se **copia** al usarla: mutar después el valor, o el que
  devuelve `keys()`, no cambia el mapa), **structs** y **enums**: **semántica de referencia** (§8). Tuplas
  `(A, B, …)`: acceso posicional `t.0` (encadenable en tuplas anidadas: `t.0.1`) y desestructuración; las posiciones son de **solo
  lectura** (`t.0 = v` es error de tipos: la tupla es un agregado inmutable — para mutar,
  desestructura o usa un arreglo), así que la tupla se comporta como **valor**.
- **Funciones de primera clase** `fn(T…) -> R`; los closures capturan **por referencia**.
- **Genéricos** con **erasure total**: `Type` de runtime no existe; la inferencia es del checker
  (§7). Bounds `T: A + B` en funciones, structs, enums e impls.
- **Trait objects** `dyn A + B`: conjunto canónico (ordenado, sin duplicados); *upcasting* a un
  subconjunto; un método que usa `Self` fuera del receptor no es invocable sobre el objeto. Vale
  como tipo de **campo** de struct/enum (M310; los nombres de trait se conocen antes de validar
  los campos, así que el trait puede declararse después) y el nombre puede ir calificado por
  módulo (`dyn M.Trait`, `impl M.Trait for T`). Un valor `dyn` se muestra opaco (`<dyn A + B>`).
- **`Channel<T>`** y **`Task<T>`**: tipos de la concurrencia (§9); `Self` solo dentro de
  traits/impls.

## 4. Declaraciones

```ebnf
funcion  = 'fn' IDENT [ genericos ] '(' [ param { ',' param } ] ')' [ '->' tipo ] bloque ;
param    = IDENT ':' tipo ;
genericos= '<' IDENT [ ':' cota { '+' cota } ] { ',' … } '>' ;
cota     = IDENT [ '.' IDENT ] ;   (* `Trait`, o `modulo.Trait` como en `impl modulo.Trait for T` *)
struct   = 'struct' IDENT [ genericos ] '{' { IDENT ':' tipo ',' } '}' ;
enum     = 'enum' IDENT [ genericos ] '{' variante { ',' variante } [ ',' ] '}' ;
variante = IDENT [ '(' tipo { ',' tipo } ')' ] ;
trait    = 'trait' IDENT [ '<' IDENT { ',' IDENT } '>' ] [ ':' nombre_trait { '+' nombre_trait } ]
           '{' { firma_metodo } '}' ;
firma_metodo = 'fn' IDENT '(' 'self' { ',' param } ')' [ '->' tipo ] ( ';' | bloque ) ;
impl     = 'impl' [ genericos ] nombre_trait [ '<' tipo … '>' ] 'for' tipo '{' { metodo } '}' ;
const    = 'const' IDENT ':' tipo '=' const_valor ';' ;
alias_tipo = 'type' IDENT [ '<' IDENT { ',' IDENT } '>' ] '=' tipo ';' ;   (* 'type' es contextual: solo abre ítem (M311) *)
const_valor = expresion_constante ;   (* literal, aritmética/bits/concatenación sobre literales y otras const, arreglo/tupla de ellas; M345 *)
extern   = 'extern' STRING { PLATAFORMA STRING } [ 'blocking' ] '{' { firma_extern } '}' ;
PLATAFORMA = 'windows' | 'macos' | 'linux' | 'android' | 'ios' | 'freebsd' ;   (* contextuales *)
firma_extern = 'fn' IDENT '(' [ param { ',' param } ] ')' [ '->' tipo ] ';' ;
```

- Las **firmas son explícitas** (parámetros y retorno); la inferencia es solo local (§5).
- Un método de trait puede traer **cuerpo por defecto**; un impl lo redefine u omite. La
  cobertura del impl debe ser exacta (ni métodos de más ni de menos, firmas idénticas con
  `Self` sustituido). Un impl puede ser **genérico** (`impl<T: B> Trait for Caja<T>`), aplicado
  exactamente a los parámetros propios; a lo sumo un impl por `(constructor, trait)`.
- Un método (de trait o de impl) puede tener **parámetros de tipo propios** (M40.2c):
  `fn map<U>(self, f: fn(T) -> U) -> Iter<U>`. Se suman a los del impl al resolver la llamada;
  la inferencia los fija por los argumentos. Habilita p. ej. los adaptadores de `Iterator` (§10).
- **Supertraits** (raysolve #357): `trait Version: Ord + Show { … }`. Quien implementa
  `Version` debe implementar también `Ord` y `Show` (si no, error en el `impl`), y un bound
  `V: Version` equivale a `V: Version + Ord + Show` (cierre transitivo): sobre un `V` se pueden
  llamar los métodos de los tres, y un método por defecto del trait puede llamar los de sus
  supertraits sobre `self`. Un trait object no los arrastra: `dyn Version` solo declara los
  métodos de `Version`; para los demás se escribe `dyn Version + Show`.
- Los **traits con parámetros de tipo** (`trait From<S>`, `trait Iterator<T>`) existen con
  semántica limitada: `From<S> { fn convert(origen: S) -> Self; }` alimenta la conversión de `?`
  (§6.7), e `Iterator<T> { fn next(self) -> Option<T>; }` habilita `for x in it` (§5) por despacho
  por punto ordinario. Un trait propio también puede llevarlos (`trait Source<V> { fn get(self)
  -> V; }`), y se implementa con sus argumentos: `impl Source<int> for Seven`,
  `impl<V> Source<V> for Fixed<V>`. **Un tipo implementa un trait una sola vez**: no caben
  `impl Source<int>` e `impl Source<string>` para el mismo tipo, así que el tipo determina los
  argumentos del trait.
- **Bounds sobre un trait con parámetros de tipo** (raysolve #357): `fn first<V, S: Source<V>>(s:
  S) -> V`. El bound lleva exactamente los argumentos que el trait declara (`S: Source` a secas,
  o `S: Eq<int>`, son error) y pueden ser cualquier tipo: un parámetro de tipo del dueño
  (`Source<V>`), uno concreto (`Source<int>`) o uno compuesto (`Source<[V]>`). Dentro del cuerpo,
  los métodos de `S` se tipan con esos argumentos en lugar de los parámetros del trait. En una
  llamada, el impl del tipo que instancia `S` debe implementar el trait **con esos argumentos**:
  si un parámetro de tipo solo aparece en el bound (`V` en `first`), se infiere del impl; si ya
  estaba fijado y no casa, es error. Lo mismo al construir un `struct`/`enum` acotado y en los
  bounds de un `impl`. Un parámetro del llamador con el bound `T: Source<int>` satisface
  `S: Source<V>` con `V = int`. Tras `dyn`, un trait con parámetros de tipo sigue siendo error.
  El binario nativo no admite un bound sobre un trait cuyos métodos declaran parámetros de tipo
  propios (`Iterator<T>`, por `map<U>`): es error de `ray build --native`; en la VM funciona.
- **Alias de tipo** (M311): `[pub] type Nombre[<T, …>] = tipo;` da un nombre a un tipo en
  posición de tipo. **No es un tipo nuevo**: `type Id = int` es `int` en todas partes (`Id` e
  `int` son intercambiables; un `Pair<T> = (T, T)` casa con la tupla). Los parámetros se
  sustituyen por los argumentos de cada uso (aridad exacta; sin bounds — van en la función o el
  struct que lo usa). Se expande en el checker (`resolve_type`) y se borra del AST tras el
  chequeo: ningún motor lo ve; los diagnósticos muestran el tipo expandido. Un alias puede nombrar
  otro alias; un ciclo (`type A = [B]; type B = A;`) es error, como un nombre que ya es
  struct/enum/trait. `pub type` se exporta y califica como un tipo (`geo.Pt`, `from geo import
  Pt`); un alias privado no se ve desde fuera. `type` es palabra clave **contextual**: solo abre
  un ítem seguido de un nombre; en cualquier otra posición es un identificador (campo `type`,
  variable `type`). La construcción va por el nombre real (`Enum.Variante`, `Struct { … }`), no
  por el alias.
- `const` de nivel superior: el valor es una **expresión constante** (M345): un literal; `+ - * /
  % & | ^ << >>` y la negación sobre `int`, `+ - * / %` sobre `float`, `+` sobre `string`, `!`
  sobre `bool`, con operandos literales u **otras constantes** (de cualquier módulo, también
  declaradas después; un ciclo es error); o un **arreglo o una tupla de valores constantes**
  (anidable; M274/M307: `const IDS: [int] = [ID_A, ID_B];`, `const TABLE: [(int, string)] =
  [(ID_A, "a")]`). El checker **pliega** la expresión a su literal antes de verificar (`8 * 3600 *
  1000` es el literal `28800000` para los tres motores); una división por cero o un
  desbordamiento entero en el plegado es error de compilación con posición. Lo que no se pliega
  (una llamada, una variable) es error: «must be a constant expression». El **tipo declarado es
  el contexto** del valor, como en un `let` tipado (M356): `const A: u64 = 5;` coerciona el
  literal a `u64` (y `const T: [u8] = [1, 2];` cada elemento), con el rango comprobado. Un `const` arreglo tiene
  semántica de **literal inyectado**: cada uso del nombre
  evalúa el arreglo de nuevo (un arreglo fresco por evaluación), así que mutarlo a través de un
  alias no afecta a otros usos; en un bucle caliente conviene izarlo a un local.
- **FFI** (`extern "lib" { … }`, M41): declara funciones de una librería C. Cada firma va **sin
  cuerpo**; su nombre es el identificador en raylang (del módulo, §2) y el símbolo a resolver. En la
  VM la librería se carga con `dlopen` y los símbolos con `dlsym` en tiempo de ejecución (el nombre
  corto `"m"` se resuelve al archivo de plataforma o al proceso); el binario nativo la enlaza al
  compilar con el nombre corto (`"libz.1.dylib"` → `z`). **Nombres por plataforma** (1.27.72): tras el
  nombre general caben pares `plataforma "nombre"` —`extern "z" windows "zlib1" { … }`—, con las
  palabras contextuales de `platform()` (`windows macos linux android ios freebsd`); el sistema en
  curso usa el suyo y, sin entrada, el general. Una plataforma desconocida o repetida es error de
  sintaxis. `std/ffi.library_available(lib) -> bool` dice si la librería se puede cargar en este
  sistema (los mismos nombres de archivo que probaría la `extern`; `"c"`/`"m"` siempre). Los tipos deben ser **marshalables**: los primitivos
  `int`↔C `int` (32 bits, con signo), `u64`↔C `long`/`size_t` (64 bits), `float`↔double, `bool`↔int
  (aridad 0..=6 — límite del checker, idéntico en todos los motores), y como **argumento** `string`↔`char*` (NUL-terminado) y `bytes`↔puntero al buffer
  (M41.2). Un puntero opaco (`FILE*`, handle) se pasa como `u64` o, con seguridad de tipos, como **`ptr`**
  (M41.4b: un puntero **opaco** para el lenguaje — se recibe/pasa/compara por identidad y no tiene
  operadores ni `as`; `std/ffi` da `null()`, `is_null`, `offset`, `addr` y `read(p, n) -> bytes`, que
  confía en la dirección como una `extern` confía en su firma). Un argumento `Option<ptr>` pasa `None`
  como `NULL`.
  Un parámetro de **tipo función** (`cmp: fn(ptr, ptr) -> int`) es un **callback**: el argumento —una
  función con nombre o un closure— llega a C como un puntero a función, y C puede llamarlo
  **mientras dura esa llamada `extern` y desde el mismo hilo**. Los parámetros del callback son
  `int`/`u64`/`float`/`bool`/`ptr`/`Option<ptr>` (`NULL → None`) —hasta 6 enteros o punteros y 4
  `float`— y su retorno, esos mismos o `unit` (`None → NULL`); otro tipo es error de compilación,
  igual que un callback en un bloque `blocking`. Dentro del callback el programa corre normal, salvo
  que **no puede esperar**: una operación que tendría que ceder (recibir de un canal vacío, enviar
  a uno lleno o sin búfer, `time.sleep` con plazo, `join`, E/S de red) es error de ejecución; la
  que no necesita esperar funciona. El intento fallido no deja efecto en canales ni tareas; una
  escritura de red sí puede haber enviado ya una parte. (El binario nativo no lo comprueba fuera de una
  fibra —`--without fibers`, o el hilo principal de una app `std/ui` o de una librería `--lib`—:
  ahí esperar bloquea el hilo.) Lo que solo tarda —un proceso, `fs.sync`, una
  `extern` de un bloque `blocking`— no es esperar: corre hasta terminar. Un error de ejecución dentro
  del callback no atraviesa C: C recibe cero de ese callback **y de las invocaciones siguientes,
  que ya no ejecutan nada**, y cuando la función C retorna la llamada `extern` falla con ese error
  (recuperable con `try_call`, salvo que sea de los que nada recupera, como el tope de memoria).
  Un parámetro `int` de un callback es el `int` de C (32 bits, con signo); un `long`/`size_t`
  se declara `u64`. Usar el puntero **después**
  de que la llamada retorne, o desde otro hilo, está **fuera de contrato**: lo habitual es que el
  programa escriba el motivo y aborte, pero no se garantiza detectarlo.
  Hasta 64 callbacks vivos a la vez por hilo. En Windows x64 un callback con parámetros `float`
  es error de ejecución.
  El **retorno** admite `int`/`u64`/`float`/`bool`/`unit`, `ptr`/`Option<ptr>` (`NULL → None`, p. ej.
  `fopen`), y para un `char*`, **`Option<bytes>`** (`NULL → None`; la frontera copia los bytes hasta el NUL
  y no libera el puntero) o **`Option<string>`** (azúcar que valida UTF-8; bytes inválidos → error de
  ejecución) (M41.3). Un `string`/`bytes` **pelado** de retorno es error (un `char*` puede ser NULL y no
  hay `null`). Una firma fuera del catálogo, o un tipo no marshalable, es error.
  Un argumento `bytes` pasa como puntero a su búfer, sin copia: C puede escribir en él (parámetro de
  salida) y la escritura la ven el valor y sus alias; cada evaluación de un literal `b"…"` es un
  búfer propio. Un `ptr` cruza tareas y canales como un entero (la dirección).
  Llamar a una `extern fn` se ve como cualquier llamada. **Declarar una `extern fn` es la única
  operación insegura del lenguaje**: cruzar a C anula las garantías (memoria, firmas); todo lo demás es
  seguro por construcción.
- **`extern "lib" blocking { … }`**: marca todas las firmas del bloque como llamadas **bloqueantes de
  verdad** (E/S, librerías C lentas). `blocking` es una palabra **contextual** (no reservada: sigue
  siendo un identificador válido). La marca **no cambia los valores** — tipos, marshalling y resultado
  son idénticos a un bloque sin marcar —; es una directiva de **planificación**: en el binario nativo
  con fibras (el default), la llamada se descarga a un hilo de un pool bloqueante y la fibra queda
  aparcada, de modo que el worker M:N no se bloquea ni vara a las fibras hermanas fijadas a él. Donde
  no hay scheduler que proteger (la VM, el intérprete, un binario `--without fibers`, o una llamada
  fuera de fibra) la marca es inerte y la llamada es directa.

## 5. Sentencias

```ebnf
bloque    = '{' { sentencia } [ expresion ] '}' ;   (* la expresión final sin ';' es el valor *)
sentencia = 'let' ( IDENT | '(' IDENT ',' IDENT { ',' IDENT } ')' ) [ ':' tipo ] '=' expresion ';'
          | 'var' IDENT [ ':' tipo ] '=' expresion ';'
          | destino '=' expresion ';'
          | 'return' [ expresion ] ';'
          | 'break' [ IDENT ] ';'
          | 'continue' [ IDENT ] ';'
          | [ IDENT ':' ] 'while' '(' expresion ')' bloque
          | [ IDENT ':' ] 'for' patron_for 'in' iterable bloque
          | expresion ';'
          | expresion_con_bloque ;                   (* if/match/bloque como sentencia, sin ';' *)
expresion_con_bloque = expresion_if | expresion_while | expresion_match | bloque ;
destino   = IDENT | expresion_postfija '.' IDENT | expresion_postfija '[' expresion ']' ;
patron_for= IDENT | '(' ( IDENT | '_' ) { ',' ( IDENT | '_' ) } ')' ;   (* la tupla, sobre Map, [(…)] o un Iterator de tuplas; M345 *)
iterable  = expresion [ '..' expresion ] ;
```

- **`let` es inmutable, `var` mutable**; los parámetros son inmutables. Reasignar un `let` es
  error de tipos; *shadowing* permitido en ámbitos internos. La anotación de tipo es opcional si
  el inicializador determina el tipo; `[]`, `None`, `Map.new()`, `Channel.new()` y `Caja.Vacia` son
  **indeterminados** y exigen anotación o contexto (§7).
- La **mutación interior no exige `var`**: `obj.campo = v` y `arr[i] = v` mutan el objeto
  referenciado (§8); `var` gobierna la *ligadura*, no el objeto. `s[i] = c` sobre string y
  `b[i] = v` sobre `bytes` son error (valores inmutables; 1.27.76 para `bytes`).
- **`for`** itera: arreglo (elemento), rango `a..b` (enteros, `a` inclusivo, `b` exclusivo; el
  rango solo existe en la cabecera del `for`), string (`char`), `bytes` (cada octeto como `int`,
  igual que `b[i]`; M356), `Map` (tupla `(clave, valor)`
  en orden de clave — determinista) y cualquier tipo que implemente **`Iterator<T>`** (§7): el
  bucle llama a `next(self) -> Option<T>` hasta `None`, ligando cada elemento. El **patrón de
  tupla** `for (a, b) in xs` destructura el elemento cuando `xs` es un `Map`, un **arreglo de
  tuplas** `[(A, B)]` (M345; equivale a `for t in xs { let (a, b) = t; … }`) o un `Iterator` de
  tuplas (`enumerate()`); `_` descarta una posición y la aridad debe coincidir.
- **`return`** sale de la función envolvente; `return;` devuelve unit. El valor de una función
  también puede *caer* del bloque (retorno implícito: la expresión final sin `;`). Además de
  sentencia, **`return [e]` es expresión** (M220): en un brazo de `match`, en el valor de un
  `let` o donde vaya una expresión, `Option.None => return code,` equivale a
  `Option.None => { return code; }` — **diverge** (§7), así que cede el tipo al resto (el brazo
  `Some(v) => v` fija el tipo del `match`). Es azúcar: el parser lo desazucara a ese bloque.
- **`break;`** sale del `while`/`for` más interno y **`continue;`** salta a su siguiente
  iteración (en un `for`, avanza el iterable). Son **sentencias** (no producen valor; el bucle
  sigue valiendo unit) y solo son válidas **dentro del cuerpo de un bucle de la misma función**
  (una función anónima corta el ámbito: `break` dentro de un `fn() { … }` dentro de un bucle es
  error). Dentro del cuerpo pueden anidarse en `if`/`else`, brazos de `match`, bloques y valores
  de `let`/asignación/`return` —la **espina de sentencias**—, pero **no** dentro de una
  expresión que no sea forma-con-bloque (argumento de llamada, operando, elemento de literal,
  índice): ahí es error de tipos (la expresión envolvente quedaría a medio evaluar). Ambas
  **divergen** (§7: una rama que termina en `break`/`continue` cede su tipo al resto). Un
  **`while (true)`** sin un `break` que salga de él **diverge** (M301): solo termina por
  `return`, así que puede ser la cola de una función con retorno declarado (`fn f() -> Result<…>
  { while (true) { … return Result.Ok(x); … } }`); un `break` de un bucle anidado no cuenta. Como
  `return`, también son **expresión** (M300): `Result.Err(e) => break,` en un brazo de `match`
  o `if (c) { continue } else { v }` equivalen a `{ break; }` / `{ continue; }` — el mismo azúcar
  del parser, con la misma restricción a la espina de sentencias; como cola de un bloque no
  necesitan `;`. **Bucles etiquetados** (M308): `outer: while (c) { … }` / `outer: for x in xs {
  … }` en posición de sentencia; `break outer;` y `continue outer;` (también como expresión)
  salen de / reanudan ese bucle desde cualquier bucle interior de la **misma función** (una
  función anónima corta el ámbito, como sin etiqueta). Una etiqueta desconocida es error de
  tipos; un `break outer` desde un bucle interior cuenta como salida de `outer` para la
  divergencia del `while (true)`. La etiqueta solo precede a un bucle: `x: 1;` sigue siendo
  error de sintaxis.
- **Expresión-con-bloque en posición de sentencia** (M153): dentro de un bloque, una expresión
  que COMIENZA con `if`/`while`/`match`/`{` se parsea exactamente como esa forma-con-bloque —
  ningún operador postfijo (`(`, `[`, `.`, `?`) ni binario la extiende; el token siguiente
  inicia una sentencia nueva o la cola del bloque. Así `if (c) { … }` seguido de `(a, b)` en
  la línea siguiente es el `if` como sentencia y la tupla como cola — no una llamada del valor
  del bloque. Para aplicar postfijos o binarios al VALOR de una forma-con-bloque, ponla en
  posición de expresión: paréntesis o un `let` (`let x = if (c) { f } else { g }(1);` sigue
  siendo una llamada). La resolución es la misma familia que la del struct-literal (§6.2):
  ante la ambigüedad, en posición de sentencia gana la lectura de sentencia.

## 6. Expresiones

### 6.1 Precedencia (de menor a mayor)

| Nivel | Operadores | Asociatividad |
|---|---|---|
| 1 | `\|>` (pipeline) | izquierda |
| 2 | `\|\|` | izquierda |
| 3 | `&&` | izquierda |
| 4 | `\|` (OR bit a bit) | izquierda |
| 5 | `^` (XOR) | izquierda |
| 6 | `&` (AND) | izquierda |
| 7 | `==` `!=` | izquierda |
| 8 | `<` `<=` `>` `>=` | izquierda |
| 9 | `<<` `>>` | izquierda |
| 10 | `+` `-` | izquierda |
| 11 | `*` `/` `%` | izquierda |
| 12 | `as` (cast) | izquierda |
| 13 | `-` `!` `~` (unarios) | prefijo |
| 14 | llamada `f(…)`, campo/método `x.f`, índice `x[i]`, `?` | postfijo, izquierda |
| 15 | primarios | — |

`&&` y `||` **cortocircuitan**. Los operandos se evalúan de **izquierda a derecha**.

- **Coma final**: toda lista delimitada la admite — argumentos de llamada `f(a, b,)`,
  parámetros de `fn`, literales de arreglo/tupla/struct/Map y la lista de un `from … import`
  (§2). `ray fmt` la elimina (la forma canónica no la lleva). Cerrada la inconsistencia del
  dogfood raydesk: llamadas y parámetros la rechazaban mientras arrays/structs la aceptaban.

### 6.2 Primarios

Literales (§1), identificadores, `(expr)` (agrupación), tuplas `(a, b, …)`, arreglos
`[a, b, c[,]]`, literales de struct `Nombre { campo: expr, … }` (también calificado
`M.Nombre { … }`), funciones anónimas `fn(params) [-> R] bloque`, `if`, `match`, bloques.

- **`if (cond) bloque [else (bloque | if …)]`** es **expresión**: con `else`, ambas ramas deben
  converger en tipo (una rama que **diverge** —`return`, `panic`— cede el tipo a la otra); sin
  `else`, unit. Sin tipo esperado, una rama cuyo valor no determina sus parámetros de tipo
  (`Option.None`, `[]`) toma el tipo que fija la otra rama (M303, la regla M204 de los brazos
  de `match`); si ninguna lo fija, es error de inferencia.
- **`if let patrón = expr bloque [else (bloque | if …)]`** (M40.1b) es azúcar de **`match (expr) {
  patrón => bloque, _ => else }`** (sin `else`, el brazo `_` es unit). El patrón usa la misma
  gramática que el match (variantes calificadas). El escrutinio va sin paréntesis, hasta el `{`.
- **`while let patrón = expr bloque`** (raysolve #357) es azúcar de **`while (true) { match
  (expr) { patrón => bloque, _ => { break; } } }`**: repite mientras `expr` case con el patrón.
  `break`/`continue` del cuerpo se refieren a ese bucle, y admite etiqueta (`fila: while let …`).
  El escrutinio va sin paréntesis, como en `if let`.
- **`match (expr) { patrón [if guarda] => (expr | bloque | for …), … }`** es expresión (un `for`
  como brazo baja a un bloque `{ for … }` de valor `unit`, como la asignación de M344); brazos convergentes
  (misma regla de divergencia; todos divergentes → unit). Un brazo cuyo valor no determina sus
  parámetros de tipo (`Result.Err(e)` sin tipo esperado) toma el tipo que fijan los demás brazos,
  vaya antes o después (M204); si ninguno lo fija, es error de inferencia. **Exhaustivo**. El escrutinio
  es un enum, una **tupla**, un **struct** o un `int`/`string`/`char`/`bool`/`uN` (M310; una función,
  unit, canal o tarea no se matchean). Patrones `Enum.Variante(sub-patrón…)` (también
  `M.Enum.Variante`), binding suelto, `_`, **tupla** `(p1, p2, …)` (M310: dos o más sub-patrones, uno
  por posición, anidables) y **literal** (M310: `int` con signo opcional, `string`, `char`, `bool`;
  el literal debe tener el tipo del valor que casa). No hay **patrones alternativos** (`"a" | "b"
  =>`): el parser lo rechaza con un error que remite a un brazo por patrón o a una guarda. **Patrones anidados**
  (M40.1c): cada posición del payload es un sub-patrón completo, recursivo (`Result.Ok(Option.Some(v))`).
  **Guardas** (M40.1a): `patrón if <cond>` casa solo si el patrón liga Y la `cond` (`bool`, con los
  bindings del patrón en ámbito) es `true`; si no, se sigue al siguiente brazo. **Patrón de struct**
  (M40.1d): `Nombre { campo [: sub-patrón], … }` destructura un struct (forma corta `{ x, y }` =
  `{ x: x, y: y }`), anidado o como patrón de primer nivel sobre un escrutinio struct (M310).
  **Brazo de asignación** (M344): `patrón => lugar = valor,` es azúcar de `patrón => { lugar =
  valor; },` (valor `unit`; `lugar` debe ser asignable). `ray fmt` lo conserva en su forma corta.
  **Exhaustividad por matriz** (M310): los brazos sin guarda deben agotar el tipo del escrutinio,
  **recursivamente** por variantes y posiciones — `Ok(Some(v)) / Ok(None) / Err(e)` es exhaustivo
  sin `_`; `Some(Some(_)) / None` no lo es (falta `Some(None)`). Un `int`/`string`/`char` solo lo
  agota un `_`/binding; un `bool` también `true` y `false`. Un brazo con guarda nunca cuenta. Un
  brazo cuya variante ya cubría entera un brazo anterior es «inalcanzable» (error); la
  inalcanzabilidad de patrones de tupla/literal no se diagnostica.
- **Ambigüedad struct-literal/bloque**: `Nombre { … }` se reconoce como literal solo si el
  receptor es un identificador (o `M.Nombre`) en posición de expresión; en la cabecera de un
  `for`/`if`/`while` sin paréntesis el `{` abre el cuerpo. El escrutinio de `match` y las
  condiciones van **entre paréntesis** por esta razón.

### 6.3 Llamadas, UFCS y métodos

`recv.f(args)` resuelve, en orden: (1) construcción de variante de enum, (2) **campo** del
struct de tipo función, (3) **método de trait** del tipo del receptor (incluye el trait object y
el parámetro acotado), (4) **UFCS**: `f(recv, args)` con `f` función libre o builtin (el
receptor participa en la inferencia de genéricos), (5) **UFCS dirigido por el tipo** (M206): si
`recv` es un struct o enum declarado en un módulo `M` y existe `M.f` **pública** cuyo primer
parámetro admite el receptor, la llamada es `M.f(recv, args)` — sin importar `f` por nombre
(`import M;` basta; el tipo dice dónde mirar, como un método inherente). No aplica a tipos del
prelude (`Option`, `Result`, `Map`…) ni a primitivos, ni alcanza funciones privadas de `M`; una
función libre en el ámbito con ese nombre (paso 4) sigue ganando **si su primer parámetro admite
el receptor**; si no lo admite —el `get` de `Map` del prelude ante un `Deque`— gana `M.f`
(rayq #605; un builtin o un local de tipo función ganan siempre, como en el paso 4). Si `M` es interno a una
**cápsula** y la llamada está FUERA de ella, el paso 5 mira la cara pública de la cápsula (la más
externa que contiene al tipo y no a la llamada): alcanza lo que la fachada declara o reexporta y
nada más — los `pub` de un módulo interno son públicos dentro de su cápsula, no fuera. Lo mismo rige el paso 3: el método de un **trait declarado dentro de una cápsula que su fachada no exporta** no se alcanza desde fuera de ella (el de un trait que la fachada exporta, o de un trait de fuera de la cápsula, sí). Todo se resuelve
**estáticamente** en el checker (salvo el despacho de `dyn`, que es una llamada a través del objeto).

Dos precisiones sobre el paso 4 (M344): **un local solo tapa al método si es una función** —
`fn fail(r: Res, status: int) { r.status(status) }` llama a la función libre `status(Res, int)`,
porque un `int` no puede ser el callee de `r.status(…)` (en una llamada directa `status(…)` el
local sí tapa, como siempre); y **el ámbito de las funciones del módulo de entrada es léxico**:
desde otro módulo, `recv.f(args)` nunca resuelve a una `f` definida en el archivo de entrada por su
nombre pelado (solo el prelude y los builtins son visibles pelados desde un módulo; lo demás va
por `from M import`, por el módulo propio o por el tipo del receptor, paso 5).

### 6.4 Pipelines

`x |> f(a, b)` ≡ `f(x, a, b)`; `x |> f` ≡ `f(x)`. Precedencia mínima, asociativo a la
izquierda; el operando derecho es un objetivo de llamada (nivel 14). Azúcar puro del parser.

### 6.5 Casts

`e as T` con `T ∈ {int, float, char, u8, u32, u64}`: `float as int` **trunca hacia cero**
(saturando en los extremos de `int`); `int as float` es la conversión IEEE más cercana;
`char as int`/`u*` es el code point; `int as char` **valida** el code point (error de ejecución
si no lo es); `int`↔`u*` y `u*`↔`u*` truncan al ancho destino (bits bajos).

### 6.6 Interpolación

`"a${x}b"` ≡ `"a" + to_string(x) + "b"`. Cada `${expr}` debe ser de tipo imprimible (§10). El `$`
solo interpola seguido de `{`; en cualquier otra posición es un carácter literal.

### 6.7 El operador `?`

`e?` con `e: Result<T, E>` en función que devuelve `Result<U, E2>`: si `Ok(v)` produce `v`; si
`Err(err)`, retorna `Err(err)` si `E == E2`, o `Err(E2.desde(err))` si existe `impl From<E>
for E2` (si no, error de tipos). Análogo para `Option<T>` en función que devuelve `Option<U>`.
`?` no cruza `Option`↔`Result`.

## 7. Sistema de tipos (reglas)

- **Inferencia local**: `let x = e;` toma el tipo de `e`. **Bidireccional**: un tipo esperado
  (anotación, tipo de retorno, parámetro) fija los indeterminados (`[]`, `None`, `Map.new()`,
  `Channel.new()`, construcción de enum genérico) y la **coerción de literal entero a `u*`**
  (también en asignación y elementos de arreglo). El tipo esperado de un campo de struct o del
  payload de una variante también lo es cuando menciona un parámetro de tipo del ámbito
  (dentro de `fn c<V>`, `Seg { lo: Bound.Incl(v), hi: Bound.Unbounded }` fija `Bound<V>`). En un
  literal de arreglo sin tipo esperado, el tipo es el del primer elemento que se determina
  solo, y los indeterminados lo toman (`[[1, 2], []]` es `[[int]]`); si ninguno se determina,
  se exige anotación.
- **Genéricos**: la instanciación se **infiere de los argumentos** por unificación (las
  variables de la firma llamada son incógnitas; las del llamador, rígidas). Dos usos
  incompatibles de `T` en una llamada son error; un parámetro no determinado exige anotación.
- **Bounds**: `x.m()` con `x: T` y `T: Trait` se verifica contra la firma del trait; en cada
  llamada a una función acotada, el tipo que instancia `T` debe **implementar** el trait (o ser
  un parámetro rígido del llamador con el mismo bound). La construcción de un
  `struct`/`enum` acotado exige lo mismo. (Implementación por diccionarios; semánticamente es
  despacho estático.)
- **Operadores sobrecargables**: `+ - * /` binarios y `-` unario sobre un tipo de usuario que
  implemente `Add/Sub/Mul/Div/Neg` (`fn add(self, otro: Self) -> Self`, etc.), ambos operandos
  del mismo tipo. `<` no es sobrecargable (usar `less` de `Ord`); `==`/`!=` despachan a `Eq` según
  el punto siguiente.
- **Igualdad `==`/`!=`**: primitivos, `string`, `char`, `bytes`, `u*` (mismo ancho) y
  **estructural** para arreglos, tuplas, structs (mismo tipo, campo a campo) y enums (misma
  variante, payload a payload). Un `Map` suelto no se compara con `==`; dentro de un struct/enum
  (`Json.JObject`) se compara estructuralmente, sin orden. Un tipo con funciones dentro no es
  comparable. **`impl Eq` a mano** (1.27.73): sobre un struct o enum cuyo `impl Eq` escribió el
  programa, `a == b` ES `a.eq(b)` y `a != b` es `!a.eq(b)` (los operandos directos; un arreglo o
  tupla que los contenga sigue comparándose estructuralmente, y también `contains`/`index_of`); un
  `@derive(Eq)` y los impls del prelude (`Option`, `Result`) son estructurales por construcción y el
  operador no pasa por ellos. Sobre un parámetro de tipo `T: Eq`, `a == b` es la igualdad del bound;
  sin el bound, `T` no es comparable (error). `@derive(Eq)`/`impl Eq` sirven además para los
  *bounds* (`T: Eq`), vía `eq`. Una
  **tupla** satisface los bounds `Eq` y `Show` cuando todos
  sus elementos los satisfacen (M302: `assert_eq(f(), ("h", 81))`; `show` da `(h, 81)`); no
  tiene impl propio ni satisface otros traits. **Orden** `< <= > >=`: `int`, `float`, `string` (lexicográfico),
  `char` (code point), `u*`.
- **Divergencia**: `return`, `break`, `continue`, `panic(…)`, `exit(…)` y las ramas que
  terminan en ellos tipan como "cede el tipo al resto". Un bloque **sin** expresión final
  diverge si lo hace alguna de sus sentencias; un bloque **con** expresión final diverge solo si
  lo hace ella. Así, un cuerpo de función que diverge no necesita expresión final, pero si la
  escribe y esa expresión no diverge, su tipo cuenta aunque sea inalcanzable: `exit(n); n` en
  una función `-> Result<…>` es un error de tipos, y lo mismo en la rama de un `if`, en el
  brazo de un `match` o en un bloque anidado (`if (c) { exit(1); n } else { "a" }` no converge).

## 8. Semántica de evaluación

- **Orden**: estricta, izquierda a derecha (argumentos incluidos).
- **Valores de referencia**: arreglos, structs, enums con payload, `Map`, `Channel`, `Task` —
  los alias comparten el objeto; la mutación se observa a través de cualquier alias. `string`,
  `bytes`, los primitivos y las tuplas (§3) se comportan como **valores** (inmutables). Los
  closures capturan las **celdas** de las variables (la mutación posterior se ve).
- **Aritmética**:
  - `int`: **el desbordamiento es error de ejecución** ("desbordamiento aritmético en int"):
    `+ - * /`(solo `MIN / -1`)` %`(solo `MIN % -1`) y `-` unario (`-MIN`). División y módulo
    por cero son errores de ejecución.
  - `u8/u32/u64`: **wrapping** al ancho, por diseño (también los bits `& | ^ ~ << >>`).
  - Los operadores **bit a bit sobre `int`** operan sobre los 64 bits con wrapping (los
    desplazamientos enmascaran el contador, semántica de Rust).
  - `float`: IEEE-754 (división por cero da `inf`/`NaN`; `NaN != NaN`).
- **Índices**: `arr[i]`/`s[i]`/`b[i]` con `i` fuera de rango es **error de ejecución** con
  posición.
- **Recursión**: profundidad máxima de llamadas `MAX_CALL_DEPTH = 1024` (error limpio de
  "desbordamiento de pila"), con **TCO garantizado**: una llamada en *posición de cola*
  (cuerpo de función, ramas de `if`/`match` en cola, expresión final de bloque, valor de
  `return`) reutiliza el marco — la recursión de cola corre en O(1) de pila. Los builtins no
  son posiciones de cola.
- **Límites del parser**: anidamiento máximo `MAX_PARSE_DEPTH = 1000` (error de sintaxis).
- **`panic(msg)`** aborta la ejecución con "pánico: msg" y la posición de la llamada; el
  proceso sale con 70.
- **`exit(code)`** termina el proceso con ese código, desde cualquier fibra, flusheando
  stdout/stderr. No es un error: sin mensaje ni traza (y `try_call` NO lo captura — el proceso
  muere).

## 9. Concurrencia (VM y binario nativo; no en el intérprete)

Modelo **CSP → actores con aislamiento de heap**: cada fibra tiene su propio heap y la única
comunicación entre fibras son los **canales**, que **transfieren** el valor. No hay estado
mutable compartido → *data-race freedom* **por construcción**, sin *ownership* en el sistema de
tipos. En el intérprete estas primitivas dan un error limpio ("requires the VM").

**Ejecución.** El scheduler es **M:N**: M fibras sobre N hilos worker.

- En la **VM**, N se decide así, en orden: `--deterministic` → **1**; `RAYLANG_THREADS=N`
  explícito → **N**; el programa **no usa `spawn`** → **1**; en otro caso →
  `available_parallelism()` (**multicore por defecto**). N se acota a `1..=256`.
- En el **binario nativo**, las fibras son corrutinas de pila propia sobre un reactor del SO
  (por defecto); `ray build --native --without fibers` recupera el modelo hilo-por-tarea.
- En `wasm32` (playground) N es siempre **1**: no hay hilos del sistema.

**Garantías, y qué depende de N.** La semántica de cada primitiva (abajo) es la misma con
cualquier N. Lo que **solo** se garantiza con **N = 1** (`--deterministic` o `RAYLANG_THREADS=1`)
es el **orden observable** entre fibras: intercalado de la salida, orden de despertar y el
resultado de `select` entre varios canales listos a la vez. Un programa cuya salida deba ser
reproducible debe fijar N = 1 o sincronizar por canales. La cancelación es **cooperativa** (actúa
en los puntos de cesión), nunca preemptiva.

**Plazos y fibras ocupadas.** No hay preempción: una fibra que computa sin ceder ocupa su worker
hasta que cede (E/S, canal, `sleep`, `yield`). Los **plazos** de las demás fibras (`time.sleep`,
`select_timeout`, `io.read_timeout`, `net.set_read_timeout`, `net.set_write_timeout`,
`ui.next_event_timeout`) y sus
despertares por E/S **no dependen** de que esa fibra ceda mientras haya **otro worker** que pueda
reanudarlas: en la VM, cualquier worker ocioso atiende los plazos vencidos y la E/S lista (con
precisión de ~1 ms); en el binario nativo, cada worker atiende con su propio poller los plazos y la
E/S de las fibras que tiene fijadas (en Windows, y con `RAYLANG_REACTOR=shared`, lo hace un hilo
reactor único) y la fibra reanuda en su worker de origen, que se elige al nacer entre los de
**menos fibras vivas**. Con
**N = 1**, o cuando hay más fibras ocupadas en CPU que workers, una fibra que no cede sí retrasa a
las que comparten su worker: un trabajo largo de CPU que conviva con un bucle de eventos debe
**ceder periódicamente** (`time.sleep(1)` o `yield`). Las operaciones de **canal** que completan sin
aparcar (recibir con dato, enviar con hueco) son además **puntos de cesión cooperativos** en el
binario nativo: cada 32 de ellas, si hay otras fibras listas en el mismo worker, la fibra cede el
turno. Así un actor cuyo buzón nunca se vacía —y que bloquea el hilo en cada operación (un `fsync`
por mensaje)— no deja sin correr a las fibras que nacieron en su worker: esperan a lo sumo 32
mensajes, no a que el buzón se vacíe. Una llamada bloqueante del sistema (`fs.sync_data`, un
`fsync`) sí ocupa el worker mientras dura; no hay migración de fibras entre workers.

- `spawn(f: fn() -> T) -> Task<T>` lanza una fibra (no cede). `join(t: Task<T>) -> T` bloquea
  hasta que termina y **re-lanza** su fallo; `try_join(t) -> Result<T, string>` lo devuelve como
  valor en vez de re-lanzarlo.
- **Dominios de handles** (M296). Todo handle del runtime (archivo, socket, proceso, ventana…) nace
  en el **dominio** de la tarea que lo crea. `spawn` hereda el dominio del padre; `spawn_isolated(f:
  fn() -> T) -> Task<T>` es `spawn` con un dominio **nuevo**: la tarea aislada, y las que ella
  lance, no pueden usar los handles de otros dominios —se comportan exactamente como un handle
  cerrado (`invalid handle`)— y sus handles son invisibles fuera. Los valores (canales, mensajes)
  cruzan dominios con normalidad; solo los handles están confinados. El intérprete, sin fibras,
  vive en un único dominio.
- **Afinidad de worker** (M365). `spawn_local(f: fn() -> T) -> Task<T>` es `spawn` con una
  **pista de colocación**: en el binario nativo la fibra nueva queda fijada al worker que la lanza
  (corre cuando la madre cede, sin despertar a otro hilo); en la VM, cuya cola de listas es
  compartida, es exactamente `spawn`. `worker_id() -> int` es el índice del worker que ejecuta la
  tarea actual, en `0..worker_count()`, estable durante toda la vida de la tarea en el binario
  nativo (las fibras no migran) y el del hilo que la ejecuta en ese momento en la VM;
  `worker_count() -> int` es N. En el intérprete valen `0` y `1`. Semántica y aislamiento son los
  de `spawn` (dominio heredado, heap propio): `spawn_local` solo decide **dónde** vive la fibra.
  Un programa correcto con `spawn` lo es con `spawn_local`; la afinidad es rendimiento, nunca
  corrección.
- `scope(body: fn() -> R) -> R` **posee** las tareas lanzadas dentro: al salir las une; si una
  falla, **cancela** a las hermanas pendientes (transitivo) y propaga el fallo original. Un fallo
  del propio cuerpo las cancela igual. La cancelación es cooperativa: la tarea cancelada se
  detiene en su siguiente **punto de espera** (`send`/`recv`/`select`, `join`, la salida de un
  `scope`, `time.sleep`, E/S de socket o de tubería) y no vuelve a ejecutarse; una tarea que
  nunca espera corre hasta su final. El `scope` no espera a las tareas canceladas. La
  cancelación **no es recuperable**: el `try_call` de la tarea cancelada no la convierte en `Err`.
  En un binario nativo una tarea aparcada en E/S de socket se detiene cuando la E/S la
  despierta (datos, plazo o cierre), no antes; las esperas de TLS, la E/S de un build sin
  fibras y las de tubería, consola y eventos de UI en Windows no son puntos de cancelación.
- `Channel.new() -> Channel<T>` (no acotado), `Channel.bounded(n)` (acotado; `n = 0` rendezvous).
  `send(ch, v)` bloquea con la cola llena; `recv(ch) -> Option<T>` bloquea vacío-y-abierto,
  `None` cerrado-y-vacío; `close(ch)` despierta a los receptores (reciben `None`) **y a los
  emisores bloqueados** (su `send` falla con `send on a closed channel`); es idempotente. Un
  `send` sobre un canal cerrado es error de ejecución; `try_send(ch, v) -> bool` envía **sin
  bloquear ni fallar**: `true` si entregó o encoló, `false` si el canal está cerrado o lleno.
  `select(chs: [Channel<T>]) -> int` bloquea hasta
  que alguno esté listo para recibir y devuelve el **menor índice listo en el momento de la
  comprobación** (un canal cerrado está listo para siempre). `try_recv(ch: Channel<T>) ->
  Received<T>` recibe **sin bloquear**: `Received.Got(v)` si había un valor listo (lo consume,
  como `recv`), `Received.Empty` si el canal está abierto y vacío, `Received.Closed` si está
  cerrado y drenado — el `enum Received<T> { Got(T), Empty, Closed }` del prelude.
  `select_timeout(chs: [Channel<T>], ms: int) -> Option<int>` es `select` con **plazo**: `Some(i)`
  con el menor índice listo, `None` si vencen los `ms` milisegundos antes; `ms <= 0` = poll no
  bloqueante (`None` inmediato si ninguno listo).
- `signals() -> Channel<int>` devuelve el canal **singleton** de señales del proceso (`SIGTERM`
  = 15, `SIGINT` = 2 y `SIGWINCH` = 28 —cambio de tamaño del terminal— llegan como enteros),
  para apagado ordenado y re-maquetado de TUIs; compone con `recv`/`select`. Solo unix (VM y
  binario nativo). `SIGHUP`, `SIGQUIT` y `SIGUSR1`/`SIGUSR2` conservan la acción por defecto del
  SO salvo que el programa las pida con `process.listen_signal(sig)` (`std/process`, M357): desde
  entonces llegan por el mismo canal.
- Un **`scope` cuyo cuerpo devuelve `Result.Err`** es un scope fallido para sus procesos hijos
  (`std/process`, `stream()`): se matan y cosechan **antes** de unir las fibras (M357). Un scope
  que termina bien espera, como siempre, a que los flujos del hijo se cierren.
- El programa termina cuando **`main` retorna** (las fibras pendientes se abandonan). Si todas
  las fibras quedan bloqueadas y ninguna puede progresar: error "deadlock" (las que esperan E/S
  del exterior o el reloj no cuentan como bloqueadas).

## 10. Builtins y prelude (superficie estable)

La superficie estable tiene **tres capas**, y solo las dos primeras las fija esta SPEC:

1. **Global** (sin importar nada): los builtins visibles y las funciones/traits del **prelude**
   (escritas en raylang e inyectadas salvo redefinición del usuario, que puede hacer *override*).
2. **`std/…`** (opt-in con `import std/…;`): la biblioteca estándar, **embebida en el binario**
   y versionada con el lenguaje. Importar un módulo es además una *pista de capacidad* legible
   ("este archivo toca disco / red / procesos").
3. **Paquetes** (`net`, `db`, `web`, `rpc`, …): fuera de esta SPEC; versionan por separado y se
   instalan con el gestor de paquetes.

Los primitivos `__nombre` son **internos e inestables** (no los uses): son el borde con el host
sobre el que se escriben las capas 1 y 2.

### 10.1 Global

- **Núcleo**: `print eprint to_string len panic exit assert assert_eq` · tipos imprimibles: `int
  float bool string char bytes u*` y (vía `show`) tipos con `Show`; un struct o un enum sin
  `Show` se muestra con su forma por defecto (`Kind.Past`, `P { x: 1 }`), igual en `print`,
  `to_string` y la interpolación. Límite conocido: un campo TUPLA dentro de esa forma por
  defecto sale `[1, z]` en la VM y `(1, z)` en nativo; con `@derive(Show)` es `(1, z)` en todos.
- **Recuperación de fallos** (M97): `try_call(f: fn() -> T) -> Result<T, string>` ejecuta `f` y
  convierte un `panic` o error de ejecución en `Err(mensaje)` — el fallo **como valor**, sin
  excepciones. La recuperación ocurre en la **misma fibra**: lo que `f` mutó antes de fallar
  sigue mutado (mismo compromiso que `catch_unwind` de Rust); para aislamiento real, `spawn` +
  `try_join(t) -> Result<T, string>` (§9, VM y binario nativo). `try_call` funciona en los tres
  motores. No recupera la **cancelación** de la tarea por un `scope` que falla (§9): una tarea
  cancelada no sigue.
- **Caracteres**: `char_code(c) -> int` (code point Unicode) y `char_from_code(n) -> Option<char>`
  (su inversa; `None` si `n` no es un code point válido); métodos de `char`: `is_digit` (ASCII
  `0`–`9`), `is_alphabetic`, `is_alphanumeric`, `is_whitespace`, `is_uppercase`, `is_lowercase`
  (Unicode) → `bool`, y `to_upper` / `to_lower` → `char` (el propio carácter si no tiene esa
  forma o si ocupa más de un carácter). — **String**: `trim split chars contains
  replace starts_with ends_with to_upper to_lower substring repeat index_of join to_bytes
  parse_int parse_float` · **Arreglos**: `push pop remove_at insert_at reverse contains position sort map filter fold
  any all iter` (+ `a + b` concatena; `remove_at(i) -> T` e `insert_at(i, x)` mutan en el sitio y
  fuera de rango son error de ejecución como `a[i]`) · `chars_to_string(cs: [char], i, j) -> string` (el tramo
  `[i, j)` de un `[char]`, con clamp; la vuelta de `chars`) · **Bytes**: `bytes_of bytes_concat sub_bytes index_of starts_with from_utf8` (+ `b1 + b2`,
  `to_string` → hex).
- **Entrada/entorno**: `args() -> [string]` (argumentos del programa), `env(name) ->
  Option<string>`, `input() -> Option<string>` (una línea de stdin), `read_int() ->
  Option<int>`. El disco vive en `std/fs`, no aquí.
- **Iteradores** (M40.2b–f): `xs.iter()` y `range(a, b)` (semi-abierto) son iteradores de primera
  clase (`Iter<T>`, respaldados por un closure) recorribles con `for x in …`. **Adaptadores
  perezosos** (métodos de `Iterator`): `.map(f)`, `.filter(pred)`, `.take(n)`, `.skip(n)`,
  `.enumerate()` (pares `(int, T)`) y `.zip(otra)` (empareja dos iteradores en `(T, U)`, se agota con
  el más corto) devuelven otro iterador que solo calcula al recorrerse, encadenables
  (`range(0,n).map(f).filter(p).take(k)`). **Terminales**: `.fold(init, f)` reduce a un valor,
  `.collect()` materializa a `[T]`, y `sum(it)` (función libre sobre `Iter<int>`, vía UFCS `it.sum()`)
  suma enteros. `enumerate`/`zip` se consumen con **patrón de tupla** en el `for`:
  `for (i, x) in it.enumerate() { … }`. No colisionan con el `map`/`filter`/`fold` **eager** de
  arreglos (`xs.map(f) -> [U]`): se desambigua por el tipo del receptor.
- **Map** (`Map<K, V>`, claves: `int string char bool bytes`, tuplas y `Option` de claves, y
  los tipos con `@derive(Eq, Hash)` de campos clave; en código genérico, `K: MapKey`): `Map.new() insert get
  get_or remove contains_key keys values clear len` — `keys()`/`values()` recorren en **orden de
  clave** (el almacén interno no expone su orden). Para una igualdad a medida (un `Eq`/`Hash`
  escritos a mano), `std/collections/dict`.
- **Handles**: `close(h)` cierra un archivo, socket o canal (el mismo nombre para los tres).
- **Concurrencia**: §9 (`spawn join try_join scope channel send recv close select signals`).
- **Traits del prelude** (los métodos son los que se implementan y se llaman por UFCS):
  `Eq(eq)` · `Show(show)` · `Ord(less)` · `Hash(hash)` · `Len(len)` · `Push(push)` ·
  `Reverse(reverse)` · `Contains(contains)` · `From<S>(convert)` · `Iterator<T>(next)` ·
  `Add(add)`/`Sub(sub)`/`Mul(mul)`/`Div(div)`/`Neg(neg)` (sobrecarga de operadores) ·
  `StrOps`/`BytesOps`/`MapOps`/`OptionOps`/`ResultOps` (los métodos de string, bytes, `Map`,
  `Option<T>` y `Result<T,E>`). **Derivables** con `@derive(…)`: `Eq`, `Show`, `Hash`, `ToJson` y
  `Clone` — y solo esos cinco (`Ord` se implementa a mano).

### 10.2 La biblioteca estándar `std/`

Va **embebida en el binario**: `import std/math;` funciona sin que `std/` exista en disco. Se usa
**calificada** por el último segmento de la ruta (`math.sqrt(2.0)`, `set.add(s, x)`).

| Módulo | Qué cubre |
|---|---|
| `std/fs` | disco: leer/escribir (texto y `bytes`), `append`, `exists`, `list_dir`, metadatos, copiar/renombrar/borrar, directorios, la carpeta de datos y la de caché de la app en cada sistema (`data_dir`/`cache_dir`), handles con `read_line`/`write`/`write_bytes`/`read_bytes`/`seek`/`sync` (durabilidad: fsync) candados consultivos `try_lock`/`unlock` (flock), `stat` (lstat: detecta symlinks), `chmod`, y `watch`/`next_event` (cambios por eventos de kernel; la fibra aparca) |
| `std/net` | transporte: TCP (`tcp_connect`/`tcp_listen`/`tcp_accept`/`local_port`), I/O de sockets en texto y `bytes`, TLS (`tls_connect`/`tls_accept`/`tls_upgrade`) |
| `std/process` | ejecución de procesos del SO **sin shell** (argv tipado): `run`, el builder `cmd` y el modo *streaming* `stream` —con stdin escribible sobre un hijo vivo (`stdin_pipe`/`write`/`close_stdin`) para sesiones persistentes— (§ REFERENCE.md §10) |
| `std/math` | `PI`/`E`, `sqrt pow sin cos tan asin acos atan atan2 sinh cosh tanh asinh acosh atanh ln log2 log10 exp floor ceil round trunc`, y `abs`/`min`/`max` genéricos |
| `std/time` | reloj (`now`, `monotonic`), `sleep`, fechas UTC y formateo (ISO 8601/RFC 1123), constructores de duración a ms (`millis`/`seconds`/`minutes`/`hours`/`days`) |
| `std/random` | PRNG del proceso: `next`, `below`, `between`, `choice`, `shuffle` y `seed` (semilla explícita → secuencia reproducible) |
| `std/crypto` | cripto de **producción** respaldada por `ring` (tiempo constante): `sha256 sha512 sha1`, `hmac_sha256`, `ed25519_public_key`/`ed25519_sign`/`ed25519_verify`, `chacha20poly1305_seal`/`_open`, `random_bytes` (CSPRNG) y —acuerdo de claves— `x25519_public_key`/`x25519_shared_secret` (respaldados por `x25519-dalek`), `hkdf_sha256` y `constant_time_eq`. Las versiones escritas en raylang puro (`examples/web/`) son **demostración del lenguaje**, no producción |
| `std/collections/{set,deque,stringbuilder,bytesbuilder,dict}` | `Set<T>` y `Dict<K,V>` (claves de usuario vía `Hash`+`Eq`), `Deque<T>` y los constructores de strings y de `bytes` que evitan el O(n²) de concatenar en bucle |
| `std/text`, `std/sort`, `std/regex`, `std/csv`, `std/toml`, `std/json`, `std/template`, `std/markdown` | procesamiento de texto y datos (`markdown`: `parse -> [Block]` —AST tipado— y `to_html`; subconjunto CommonMark con tablas GFM, HTML embebido **escapado** y URLs `javascript:` neutralizadas por diseño) |
| `std/hex`, `std/base64`, `std/url`, `std/uuid`, `std/protobuf` | codificaciones e identificadores |
| `std/inflate`, `std/deflate`, `std/huffman` | compresión (gzip/zlib/DEFLATE) |
| `std/kv`, `std/resilience` | almacén clave-valor persistente (compartible entre fibras) y utilidades de resiliencia: reintentos con política, *circuit breaker* y plazos (`deadline`/`expired`) |
| `std/ffi` | helpers de la frontera C: `errno()` (el `errno` del hilo tras una extern estilo POSIX; leerlo inmediatamente tras la llamada) |
| `std/io` | consola **por bytes**: `write`/`ewrite`/`write_bytes` (→ `Result<int,string>`, sin salto de línea) y `flush()`; `read(max) -> Option<bytes>` (`None` = EOF) y `read_timeout(max, ms) -> ReadResult` (`Data`/`Eof`/`TimedOut`). stdout va con buffer; stderr no. En la VM, una lectura sin datos **aparca la fibra** (las demás siguen); un solo lector de stdin a la vez, y no se mezcla con `input()`/lecturas por línea (buffers distintos). El **orden** entre `print` e `io.write` es el de programa en los tres motores |
| `std/units` | constructores de tamaño a bytes, convención binaria 1024ⁿ (`kb`/`mb`/`gb`) |
| `std/term` | el terminal: `is_tty(fd)`, `size() -> Option<(int, int)>`, `raw(f)` (modo crudo con restauración garantizada — también al salir el proceso; no ante señal fatal/`kill -9`), `read_key() -> Option<Key>` y el decodificador **puro** `decode(bytes) -> Option<(Key, int)>` (`None` = secuencia incompleta). `enum Key`: `Char/Enter/Tab/Backspace/Esc/Up/Down/Left/Right/Home/End/PageUp/PageDown/Insert/Delete/Ctrl(char)/F(int)`. Unix; fuera: `is_tty` false, `size` `None`, `raw` `Err`. **Ancho en celdas** (portable, sin tty): `width(s) -> int`, `char_width(c) -> int` (wcwidth: control/combinantes 0, CJK/fullwidth/emoji 2, resto 1), `fit(s, cells)`/`fit_right(s, cells)` (trunca sin partir un carácter ancho y rellena a `cells`) |

Un módulo `std/…` puede depender de que el binario incluya un subsistema (TLS/cripto necesitan
`net-tls`; un binario *slim* o `--without` responde con un error de ejecución explícito). El
catálogo con firmas está en [REFERENCE.md](REFERENCE.md) §10.

**Decisiones de nombres, congeladas** (raylang **no tiene sobrecarga**; cada firma un nombre):
`index_of` (string) vs `position` (arreglos); `fetch` (el cliente HTTP del paquete `net`) porque
`get` es de `Map` y colisionaría bajo UFCS; `bytes_of([int])` vs `to_bytes(string)` (entradas
distintas);
`join(arr, sep)` vs `join(task)` es la única dualidad *ad-hoc* (aridad), junto a `close`
(handle/canal) y `len`/`contains`/`+` (polimórficos por tipo).

## 11. Diagnósticos y códigos de salida

- Formatos de cabecera (estables, **en inglés** — regla del 21 jul 2026: todo lo que el
  lenguaje entrega al usuario va en inglés): `lex error at L:C: msg` · `syntax error at L:C:
  msg` · `type error at L:C: msg` · `runtime error at L:C: msg`. El render añade la
  línea de fuente (acotada a una ventana si es larguísima) y el subrayado `^…` del span; en
  multi-módulo se antepone `[módulo]` y la línea es la local del archivo.
- El compilador reporta **múltiples errores** (hasta 20) con recuperación; el primer error es
  siempre el mismo que en modo fail-fast.
- Un **ICE** (bug del compilador) imprime "error interno del compilador (ICE): …" y pide
  reporte; **ningún programa de usuario debe provocarlo**.
- **Avisos** (M445): `warning at L:C: msg`, mismo render que los errores, en stderr tras una
  compilación correcta; **no invalidan el programa ni cambian el código de salida** y el LSP los
  publica con severidad *Warning*. El primero: el resultado **descartado** de una función del
  prelude que devuelve un valor nuevo sin tocar su argumento (`sort(xs);`, `xs.sort();`,
  `s.trim();`, `xs.map(f);`…), salvo que el usuario la haya redefinido. El segundo: un
  `extern "c"` que declara con su argumento variádico una función variádica de libc (`fcntl`,
  `ioctl`, `open` con modo, `printf` y familia): la llamada está fuera de contrato (§13 de la
  referencia).
- **Códigos de salida**: el `int` de `main` (`& 0xFF`, 0 si unit) · **64** uso incorrecto del
  CLI · **65** error de compilación (léxico/sintaxis/tipos/carga de módulos) · **66** archivo
  ilegible · **69** el binario no incluye el subsistema que el comando necesita (build *slim*) ·
  **70** error de ejecución · **73** no se pudo crear un archivo · **101** ICE. `ray test` sale
  con **0** (todo pasó), **1** (alguna prueba falló) o **65** (alguna suite no compila).

## 12. Versionado y estabilidad

- El lenguaje versiona con **SemVer**: `MAYOR.MENOR.PARCHE[-pre]`. La versión vive en el
  binario (`raylang --version`) y en la cabecera de esta SPEC; **cambia con esta SPEC**.
  - **MAYOR**: cambios incompatibles en algo declarado estable por esta SPEC.
  - **MENOR**: superficie nueva compatible (sintaxis, builtins, stdlib).
  - **PARCHE**: correcciones sin cambio de superficie.
- **Estable** = todo lo definido en §§1–11, salvo lo marcado como interno/inestable:
  los primitivos `__nombre`, el formato del bytecode y del texto del LSP interno, los detalles
  del GC y del scheduler más allá de lo garantizado en §9, y los mensajes de error **más allá
  de la cabecera** (la línea/ventana/subrayado pueden mejorar en MENOR).
- **Deprecación**: un elemento estable se marca *deprecado* en esta SPEC (con reemplazo) al
  menos una versión MENOR antes de retirarse en la siguiente MAYOR.
- **Qué versiona con el lenguaje y qué no.** El núcleo (§§1–11) y la **biblioteca estándar
  `std/`** (§10.2) versionan **juntos**: van embebidos en el mismo binario y una SPEC dada
  describe ambos. Los **paquetes** (`net`, `db`, `web`, `rpc`, …) versionan por separado con
  semver propio y se resuelven por el gestor de paquetes; las librerías de `examples/` son
  material de demostración y **no** tienen garantía de estabilidad, aunque algunas sean la
  fuente de un módulo `std/` (en cuyo caso manda lo que dice §10.2, no el ejemplo).

## 13. Notas de implementación (informativas)

Tres motores compartiendo el mismo front-end (§Conformidad); los genéricos/traits/bounds/dyn se
**borran** en compilación (el runtime no conoce tipos); las posiciones `(línea, col)` acompañan a
todo token, nodo y error. El programa corre en un hilo de **pila grande** (256 MiB), para que la
recursión profunda sea robusta, y la **recursión de cola se elimina** (TCO) tanto en el
intérprete como en la VM; en el binario nativo cada fibra reserva su propia pila (128 MiB de
reserva virtual por defecto, ajustable). El compilador auto-alojado (`selfhost/`) implementa este mismo lenguaje y sirve de
validador cruzado de esta gramática: el parser de Rust y el auto-alojado producen el mismo AST
nodo a nodo sobre el corpus del repo.
