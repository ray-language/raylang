//! Bytecode de raylang: el lenguaje intermedio que ejecuta la VM (M2).
//!
//! En vez de recorrer el AST en cada evaluación (como el intérprete de M1), lo
//! **compilamos una vez** a una secuencia de instrucciones simples y planas, y la
//! VM las ejecuta sobre una pila. Esa secuencia, junto a sus constantes, vive en un
//! `Chunk`.
//!
//! ## Nota de representación
//!
//! Una VM "de verdad" (como la de Lua o la de CPython) empaqueta las instrucciones
//! en **bytes** para densidad de caché. Aquí usamos un `enum` por instrucción
//! (`Vec<OpCode>`): es lo idiomático en Rust y muchísimo más claro para aprender,
//! a costa de algo de densidad. Empaquetar a bytes sería una optimización posterior.

use crate::runtime::Value;

/// M67: las operaciones de fs etiquetadas del opcode `FsTagged` (la aridad la da `argc`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FsOp {
    Mkdir,
    RemoveDir,
    FileSize,
    Rename,
    CopyFile,
    Mtime,
    /// M115.3: metadatos SIN seguir symlinks (lstat) → ["ok", kind, mode, size, mtime_ms].
    Stat,
    /// M216 (ray-sublime #26): borrado recursivo (`fs.remove_all`).
    RemoveAll,
    /// M216: el directorio temporal del sistema (`fs.temp_dir`, sin argumentos).
    TempDir,
    /// M216: un directorio temporal NUEVO y único (`fs.make_temp_dir(prefix)`).
    MakeTempDir,
    /// M265 (ray-sublime #97): la ruta real — symlinks seguidos, `.`/`..` resueltos (`fs.real_path`).
    RealPath,
    /// M304 (IDEAS §97 #25): crea un enlace simbólico `link` → `target` (`fs.symlink`).
    Symlink,
    /// rayzip #195: el texto de un enlace simbólico (`fs.read_link`, readlink).
    ReadLink,
    /// rayzip #194: fija la fecha de modificación (`fs.set_mtime(path, ms)`; el ms viaja como texto).
    SetMtime,
    /// raycert #382: crea (o trunca) un archivo con sus bits de permiso (`fs.write_file_mode`;
    /// el modo viaja como texto).
    CreateMode,
    /// raycert #382: `mkdir -p` con los bits de permiso de lo que crea (`fs.mkdir_mode`).
    MkdirMode,
}

impl FsOp {
    /// Nº de argumentos string (rutas) que saca de la pila.
    pub fn argc(self) -> usize {
        match self {
            FsOp::Mkdir | FsOp::RemoveDir | FsOp::FileSize | FsOp::Mtime | FsOp::Stat | FsOp::RemoveAll | FsOp::MakeTempDir | FsOp::RealPath | FsOp::ReadLink => 1,
            FsOp::Rename | FsOp::CopyFile | FsOp::Symlink | FsOp::SetMtime | FsOp::CreateMode | FsOp::MkdirMode => 2,
            FsOp::TempDir => 0,
        }
    }
}

/// M67: los tests totales de fs del opcode `FsTest`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FsTest {
    IsDir,
    IsFile,
}

/// Las funciones matemáticas unarias `float -> float` (M15.1a). Van todas bajo el mismo opcode
/// `OpCode::MathF(MathFn)`: el opcode dice "aplica una función matemática" y este enum **cuál**.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MathFn {
    Sqrt,
    Sin,
    Cos,
    Tan,
    Ln,
    Log10,
    Exp,
    Floor,
    Ceil,
    Round,
    // M65.2: trig inversa y compañía.
    Asin,
    Acos,
    Atan,
    Log2,
    Trunc,
    // ray-daw #616: hiperbólicas y sus inversas.
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
}

/// Una instrucción de la VM. Las que llevan operando (como `Constant`) lo guardan
/// inline.
/// El tipo destino de un `as` (M27.4). El opcode `Cast` convierte según el valor en runtime.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CastTarget {
    Int,
    Float,
    Char,
    UInt(u8), // M28.3: u8/u32/u64 (el u8 es el ancho en bits)
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpCode {
    /// Empuja `constants[idx]` a la pila.
    Constant(usize),
    /// Empuja un booleano literal.
    True,
    False,

    // Aritmética: sacan 2 operandos, empujan 1 resultado.
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    /// Niega el número en la cima (`-x`).
    Negate,
    /// Niega el booleano en la cima (`!b`).
    Not,

    // Bit a bit (M19.3a): operandos int. Las binarias sacan 2 y empujan 1; `BitNot` saca 1.
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    /// Complemento a uno del int en la cima (`~x`).
    BitNot,

    // Comparación: sacan 2, empujan un bool.
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,

    // --- Pila y control de flujo ---
    /// Descarta el valor de la cima.
    Pop,
    /// Empuja el valor unit `()`.
    Unit,
    /// M391 (rayplay #157): empuja el arreglo COMPARTIDO de la constante compuesta `k`
    /// (`CompiledProgram::shared_consts[k]`): la primera vez en cada fibra lo materializa en su heap y
    /// lo guarda en la caché de la fibra (raíz del GC); después es un handle. Solo lo emite el
    /// compilador para LECTURAS que no pueden mutar ni retener el arreglo (`CONST[i]`, `CONST.len()`,
    /// `CONST.contains(x)`) sobre constantes de escalares; todo otro uso sigue construyendo un
    /// arreglo fresco (semántica de literal inyectado, M274).
    SharedConst(usize),
    /// Salta incondicionalmente a la instrucción en el índice dado.
    Jump(usize),
    /// Si la cima es `false`, salta al índice dado. **No** saca la condición de la
    /// pila (la "ojea"); el compilador emite un `Pop` explícito donde corresponde.
    /// Esto es lo que permite el cortocircuito de `&&`/`||`.
    JumpIfFalse(usize),

    // --- Variables locales y llamadas (M2.3) ---
    /// Empuja a la pila el valor del slot local `slot` del marco actual.
    GetLocal(usize),
    /// Saca la cima y la guarda en el slot local `slot` del marco actual.
    SetLocal(usize),
    /// **Superinstrucción** (M36.1): empuja `local[s]` y luego `local[t]` en una sola instrucción.
    /// Fusiona el par `GetLocal(s); GetLocal(t)` que produce el compilador para cargar los dos operandos
    /// de un binario `a op b` → una iteración del lazo de despacho en vez de dos. Semántica idéntica.
    GetLocalLocal(usize, usize),
    /// **Superinstrucción** (M36.1): empuja `local[s]` y luego `constants[c]`. Fusiona `GetLocal(s);
    /// Constant(c)` (el patrón de `x op <literal>`, `i < N`, …). Semántica idéntica.
    GetLocalConst(usize, usize),
    /// A4 (ronda 2): comparación + salto-si-falso + pop, en UNA instrucción. Fusiona el
    /// patrón de TODA guarda de `if`/`while` (`[Cmp, JumpIfFalse(t), Pop]` con `code[t] == Pop`):
    /// saca los dos operandos, compara, y si es falso salta a `t+1` (tras el Pop del lado else,
    /// que la fusión ya consumió conceptualmente — el bool nunca llega a la pila).
    CmpJump(CmpOp, usize),
    /// P0.6 (ronda 3): la guarda ENTERA de `if`/`while` sobre `local op const` en una instrucción
    /// (`[GetLocalConst(slot, const), CmpJump(op, target)]`): lee `local[slot]` y `const[const]`,
    /// compara, y si es falso salta a `target` — sin apilar ni sacar los operandos. Es el par de
    /// opcodes más ejecutado en fib/bucles (la guarda `n < 2`, `i < N`). Campos: `(slot, const, op, target)`.
    GetLocalConstCmpJump(usize, usize, CmpOp, usize),
    /// MM2 (ronda 4, bench matrixmul): indexación con base e índice LOCALES en una instrucción
    /// (`[GetLocalLocal(s, t), Index]` → `IndexLL(s, t)`): empuja `local[s][local[t]]`. Es la forma
    /// `a[i]` — el patrón dominante de los bucles numéricos sobre arreglos. Misma semántica que
    /// `Index` (arrays/IntArray/string/bytes, bounds).
    IndexLL(usize, usize),
    /// MM2 (ronda 4): `[GetLocal(t), Index]` → `IndexLocal(t)`: saca la base de la pila e indexa por
    /// `local[t]`. Es el segundo nivel de `a[i][k]` (la base ya está en la pila) y el `x[k]` suelto.
    IndexLocal(usize),
    /// V9 (ronda 5): la guarda entera de `if`/`while` sobre DOS locales en una instrucción
    /// (`[GetLocalLocal(a, b), CmpJump(op, target)]`): compara `local[a] op local[b]` y si es
    /// falso salta a `target`, sin apilar ni sacar operandos. Es la guarda `i < n` con tope en
    /// VARIABLE — el patrón de todo for-range cuyo límite no es constante (la ronda 3 solo
    /// cubría `local op const`).
    LocalLocalCmpJump(usize, usize, CmpOp, usize),
    /// V9 (ronda 5): `local[s] = local[s] + const[c]` sin pasar por la pila
    /// (`[AddLocalConst(s, c), SetLocal(s)]`): el incremento de todo bucle contado.
    IncLocalConst(usize, usize),
    /// V9 (ronda 5): el CIERRE completo de un bucle contado en una instrucción
    /// (`[AddLocalConst(s, c), SetLocal(s), Jump(target)]`): incrementa el índice y salta
    /// atrás a la guarda. Junto a las guardas fusionadas deja el overhead de bucle en 1+1
    /// instrucciones por iteración.
    IncJump(usize, usize, usize),
    /// A4 (ronda 2): `local[slot] + const` en una instrucción (`[GetLocalConst, Add]`).
    AddLocalConst(usize, usize),
    /// A4 (ronda 2): `local[slot] - const` en una instrucción (`[GetLocalConst, Sub]`).
    SubLocalConst(usize, usize),
    /// **Declara** un slot local (M4.2): saca la cima y la guarda inicializando el
    /// slot. Distinto de `SetLocal` porque si el slot está *boxeado* (capturado por
    /// una closure), crea una **celda nueva** — cada declaración estrena celda, lo
    /// que hace seguro el shadowing.
    InitLocal(usize),
    /// Llama a `functions[idx]` tomando `argc` argumentos de la pila.
    Call(usize, usize),
    /// **Llamada en cola** (M13.3b): como `Call`, pero **reutiliza el marco actual** en vez de
    /// apilar uno nuevo (recursión de cola en O(1) marcos). Lo emite un *peephole* del compilador
    /// cuando una llamada va seguida —directa o vía saltos— de un `Return`.
    TailCall(usize, usize),
    /// **Llamada a función externa** (M41, FFI): `CallExtern(extern_idx, argc)`. Saca `argc`
    /// argumentos de la pila, los marshala, llama a la función C descrita por `externs[extern_idx]`
    /// (`dlopen`/`dlsym` + transmutación de firma) y empuja el resultado. La frontera insegura.
    CallExtern(usize, usize),
    /// Builtin `__ffi_errno` (std/ffi.errno): empuja el `errno` del hilo actual como int — el
    /// motivo del último fallo de una extern C estilo POSIX. Leer inmediatamente tras la llamada.
    FfiErrno,
    /// Builtin `__ffi_lib_available` (std/ffi.library_available, M417): saca el nombre corto de una
    /// librería (string) y empuja si se puede cargar en este sistema (bool).
    FfiLibAvailable,
    /// Builtin `__ffi_null` (std/ffi.null, rayserial #394): empuja el `ptr` NULL. Ningún builtin
    /// convierte un entero en `ptr`: un puntero no NULL solo sale de una `extern`.
    FfiNull,
    /// Builtin `__ffi_offset` (std/ffi.offset): saca `(ptr, n)` y empuja el `ptr` `n` octetos
    /// más allá. Sobre NULL es error de ejecución (no se fabrican direcciones).
    FfiOffset,
    /// Builtin `__ffi_addr` (std/ffi.is_null/addr): saca un `ptr` y empuja su dirección (int).
    FfiAddr,
    /// Builtin `__ffi_read` (std/ffi.read): saca `(ptr, n)` y empuja los `n` octetos a los que apunta.
    FfiRead,
    /// Builtin `print`: saca un valor, lo imprime, y empuja unit.
    Print,

    // --- Funciones de primera clase (M4.1) ---
    /// Empuja un valor-función: `functions[idx]` como dato (sin llamarla). Solo para
    /// funciones **sin** captura.
    Function(usize),
    /// Llamada indirecta: en la pila están el valor-función y luego `argc`
    /// argumentos encima. Saca los argumentos y la función, y empuja un marco.
    CallValue(usize),
    /// **Llamada indirecta en cola** (M13.3b): como `CallValue`, pero reutiliza el marco actual.
    TailCallValue(usize),

    // --- Closures (M4.2) ---
    /// Construye una closure de `functions[idx]`: arma su arreglo de upvalues
    /// tomando las celdas que indica `functions[idx].upvalues` del marco actual, y
    /// empuja el valor closure.
    Closure(usize),
    /// Empuja el valor del upvalue `i` de la closure en ejecución (lee su celda).
    GetUpvalue(usize),
    /// Saca la cima y la escribe en el upvalue `i` (muta su celda compartida).
    SetUpvalue(usize),

    // --- Arreglos (M3) ---
    /// Saca `n` valores de la pila y construye un arreglo con ellos (en orden);
    /// empuja el arreglo.
    MakeArray(usize),
    /// Saca el índice y el arreglo; empuja el elemento (chequea límites).
    Index,
    /// Saca valor, índice y arreglo; asigna `arreglo[índice] = valor`.
    SetIndex,
    /// Saca un arreglo **o string**; empuja su longitud (int). Builtin `len`. (M11.1a: string
    /// → nº de caracteres.)
    Len,
    /// M27.4: conversión numérica `as`. Saca un valor y empuja su conversión al tipo destino (según el
    /// tipo del valor en runtime: int↔float, char↔int).
    Cast(CastTarget),
    /// Saca valor y arreglo; agrega el valor al final; empuja unit. Builtin `push`.
    Push,

    // --- Stdlib de string (M11.1) ---
    /// Saca un valor primitivo; empuja su representación textual (string). Builtin `to_string`.
    ToString,
    /// V2 (bench políglota): concatenación **n-aria** de strings. Saca `n` strings y empuja su
    /// concatenación, construida UNA vez con la capacidad exacta (suma de longitudes) — frente a la
    /// cadena de `Add` par a par, que creaba n−1 strings intermedios. Lo emite el compilador para el
    /// primitivo interno `__concat(a, b, …)`, que genera el checker (`lower_concat`) aplanando las
    /// cadenas de `+`/interpolación de strings.
    ConcatN(usize),
    /// V5 (bench políglota): ordena un arreglo de PRIMITIVOS (int/string/char) con el sort de Rust
    /// y empuja un arreglo NUEVO (como el `sort` del prelude, que no muta). Lo emite el compilador
    /// para `__sort_prim(a)`, que genera el checker (`lower_sort_prim`) cuando el `sort` genérico
    /// resuelve con el `impl Ord` de un primitivo del prelude (sin overrides del usuario).
    SortPrim,
    /// D3 (jsondeserialize): `index_of(s, sub).unwrap_or(d)` FUSIONADO — saca `d`, `sub`, `s` y
    /// empuja el índice (por carácter) o `d`. Cero arreglo etiquetado, cero Option, cero marcos de
    /// wrapper (el camino sin fusión pagaba ~3 allocs de heap + 2 llamadas por uso). Lo genera el
    /// checker (`lower_prelude_fusions`) cuando wrapper y `unwrap_or` son los del prelude.
    IndexOfOr,
    /// D3: `parse_int(s).unwrap_or(d)` fusionado — saca `d` y `s`, empuja el int parseado
    /// (`trim().parse::<i64>()`, la misma semántica que el primitivo `__parse_int`) o `d`.
    ParseIntOr,
    /// M431: `last_index_of(s, sub).unwrap_or(d)` fusionado — espejo de `IndexOfOr` para la ÚLTIMA
    /// ocurrencia (`__last_index_of_or`). Sin ella la VM pagaba el wrapper del prelude, el arreglo
    /// etiquetado y el Option en cada llamada (jsondeserialize justo: 475 ms frente a 269).
    LastIndexOfOr,
    /// Saca un string; empuja el mismo sin espacio en blanco en los extremos. Builtin `trim`.
    Trim,
    /// Saca el separador y el string; empuja un arreglo de strings con los trozos. Builtin
    /// `split`. (El arreglo es un objeto del heap → lo traza el GC.)
    Split,
    /// M433 (N-D4 en la VM): un paso del iterador de `split` SIN materializar el arreglo. Lee el
    /// string, el separador y el cursor de los LOCALES `text`/`sep`/`pos` en el sitio (sin clonar
    /// los `Arc`: eran dos pares de atómicos por trozo), avanza `pos` y empuja el trozo; si no
    /// quedan, salta a `target` sin empujar nada. Mismos trozos, en el mismo orden, que
    /// `str::split` (`builtins::split_step`). Lo emite el compilador para `for x in s.split(sep)`
    /// y para `let f = s.split(sep)` consumido solo por un `for x in f`: un JSONL de 8 M de líneas
    /// dejaba de ocupar 640 MB de `Arc<str>` + arreglo.
    SplitNext { text: usize, sep: usize, pos: usize, target: usize },
    /// Saca la subcadena y el string; empuja un `bool`: ¿el string la contiene? Builtin `contains`.
    Contains,
    /// Saca `a`, `de` y el string; empuja el string con **todas** las ocurrencias de `de`
    /// reemplazadas por `a`. Builtin `replace`. (El string nuevo es un objeto del heap en la VM.)
    Replace,
    /// Saca un string; empuja un arreglo `[char]` con sus caracteres. Builtin `chars` (M11.4c-2).
    /// (El arreglo es un objeto del heap → lo traza el GC.)
    Chars,
    /// Saca un char; empuja su code point Unicode como `int`. Builtin `char_code` (M40.3a).
    CharCode,
    /// ray-surf #532: `__char_is(c, kind)` → `bool`, la clase Unicode del carácter.
    CharIs,
    /// Saca un string; empuja sus octetos UTF-8 como `bytes`. Builtin `to_bytes` (M16.1b).
    ToBytes,
    /// Saca `bytes`; empuja un `[string]` etiquetado (`["ok", s]`/`["err", msg]`) según decodifique
    /// como UTF-8. Primitivo `__from_utf8`; el prelude → `Result<string, string>` (M16.1b).
    FromUtf8,
    /// M43: hashes de PRODUCCIÓN vía `ring` (bytes -> bytes). Sacan `bytes`, empujan el digest.
    /// M68.2: saca un `int` (n) y empuja `n` octetos criptográficamente seguros (`bytes`;
    /// CSPRNG del SO vía ring). Primitivo `__crypto_random_bytes` (→ `crypto.random_bytes`).
    CryptoRandomBytes,
    /// M126: hasher incremental (new -> update* -> final; final consume el handle).
    /// M195: `__bigint_op(op, a, b, c)` → `[bytes]` (`["ok", r]` / `["err", msg]`). Solo VM.
    BigIntOp,
    /// M446: `__charset_op(op, label, data)` → `[bytes]` (`["ok", r]` / `["err", msg]`). Solo VM.
    CharsetOp,
    /// M464: `__midi_op(op, name, id)` → `[bytes]` (`["ok", r]` / `["err", msg]`): los puertos
    /// MIDI del sistema (`std/midi`). Las aperturas registran un handle y devuelven su número.
    MidiOp,
    /// M253: `__deflate_op(op, data, n)` → `[bytes]` (`[r]` / `[]` = no disponible). Solo VM.
    DeflateOp,
    /// M347 (rayauth R23): `__qr_matrix(text, ecl)` → `[string]` (filas de '1'/'0'; vacío si no cabe).
    QrMatrix,
    /// M266: `__keychain(op, service, account, secret)` → `[string]` (llavero del sistema). Solo VM.
    Keychain,
    HasherNew,
    HasherUpdate,
    HasherFinal,
    /// takeit #179: `__hasher_clone(h)` → `[string]` (un handle nuevo con el mismo estado).
    HasherClone,
    Sha256,
    Sha512,
    Sha1,
    /// M43.2: HMAC-SHA256. Saca `msg` y `key` (bytes); empuja la etiqueta de 32 octetos.
    HmacSha256,
    /// M347 (rayauth R3): `__hmac(alg, key, msg)` → `[bytes]` (vacío si `alg` no existe).
    Hmac,
    /// M347 (rayauth R1): `__pk_op(op, a, b, c)` → `[bytes]` etiquetado (clave pública: P-256, RSA).
    PkOp,
    /// M43.3: Ed25519. Los dos primeros empujan `[bytes]` etiquetado (`[]`/`[valor]`; el prelude →
    /// `Option<bytes>`); `verify` empuja un `bool` (total).
    /// M88.1: signals() — el canal de señales del SO (singleton; solo VM).
    Signals,
    Ed25519PublicKey,
    Ed25519Sign,
    Ed25519Verify,
    /// M43.4: ChaCha20-Poly1305 AEAD. Sacan 4 `bytes` (clave, nonce, aad, dato); empujan `[bytes]`
    /// etiquetado (el prelude → `Option<bytes>`).
    ChaChaPolySeal,
    ChaChaPolyOpen,
    /// M114: acuerdo de claves X25519. Ambos sacan `bytes` (privada de 32; `SharedSecret` además la
    /// pública del par) y empujan `[bytes]` etiquetado (el prelude → `Option<bytes>`). `SharedSecret`
    /// da `[]` también cuando el resultado no es contributorio (pública de orden pequeño).
    X25519PublicKey,
    X25519SharedSecret,
    /// M114: HKDF-SHA256 (RFC 5869). Saca `len` (int) y salt/ikm/info (bytes); empuja `[bytes]`
    /// etiquetado. M114: comparación en tiempo constante — saca dos `bytes`, empuja `bool` (total).
    HkdfSha256,
    /// M290: PBKDF2-HMAC-SHA256 (RFC 8018, contraseñas). Saca `len` e `iterations` (int) y salt/
    /// password (bytes); empuja `[bytes]` etiquetado.
    Pbkdf2HmacSha256,
    ConstantTimeEq,

    /// Diferido TLS (STARTTLS): envuelve un socket TCP plano YA CONECTADO en una sesión TLS de
    /// CLIENTE (el simétrico de `TlsAccept`). Saca host (string) y handle (int); empuja
    /// `["ok", handle]`/`["err", msg]`. Reusa el mismo handle → el I/O existente se desvía solo a
    /// TLS. Primitivo `__tls_upgrade`; `std/net` → `tls_upgrade`. Habilita STARTTLS (Postgres
    /// sslRequest, MySQL caching_sha2 full-path, SMTP…).
    TlsUpgrade,
    /// rayreq #250: como `TlsUpgrade` sin verificar el certificado. Primitivo `__tls_upgrade_insecure`.
    TlsUpgradeInsecure,
    /// raygrpc #384: como `TlsAccept`, con los protocolos ALPN (string separado por comas) encima.
    /// Primitivo `__tls_accept_alpn`.
    TlsAcceptAlpn,
    /// raygrpc #384: saca un handle; empuja `["ok", protocolo ALPN negociado]` (`""` = ninguno)
    /// o `["err", msg]`. Primitivo `__tls_alpn`.
    TlsAlpn,
    /// Diferido JSON-1: el inverso de `char_code`. Saca un `int`; empuja `[char]` de 0/1 elementos
    /// (vacío si no es un code point válido: surrogates D800–DFFF o fuera de rango). Primitivo
    /// `__char_from_code`; el prelude → `char_from_code -> Option<char>`. Habilita los escapes
    /// `\uXXXX` de `std/json`.
    CharFromCode,
    /// M54.1: bits IEEE 754 de un float. Saca un `float`; empuja sus 64 bits como `int` (dos
    /// complemento). Primitivo `__float_bits`; `std/math` → `float_bits`. Lo pide el `double` de
    /// BSON (y serviría a protobuf).
    FloatBits,
    /// raygrpc #390 / ray-daw #426: el binary32 de un float. `__float32_bits(f)` → los 32 bits
    /// (0..2^32) del `f` redondeado a precisión simple; `__float32_from_bits(n)` → el float que
    /// esos 32 bits (los bajos de `n`) representan.
    Float32Bits,
    Float32FromBits,
    /// ray-sublime #397: `__self_pid()` → el pid del proceso en curso.
    SelfPid,
    /// raysql #299: `__format_float(f, mode, precision)` → string.
    FormatFloat,
    /// rayblob #282: `__md5(bytes)` → bytes (16).
    Md5,
    /// M54.1: el inverso — saca un `int` (los 64 bits) y empuja el `float`. Total (cualquier patrón
    /// de bits es un f64 válido, incl. NaN/Inf). Primitivo `__float_from_bits`.
    FloatFromBits,

    // --- SQLite embebido (M53.3, vía rusqlite). El handle es un `int` en el registro de proceso
    // (como archivos/sockets); `close(h)` lo cierra. Resultados como arreglo etiquetado. ---
    /// Saca la ruta (string; `":memory:"` = en memoria); empuja `["ok", handle]`/`["err", msg]`.
    /// Primitivo `__sqlite_open`; el paquete `db/sqlite` → `Result<Conn, string>`.
    SqliteOpen,
    /// Saca params (`[string]`), sql (string) y handle (int); ejecuta una sentencia sin filas y
    /// empuja `["ok", n_afectadas]`/`["err", msg]`. Primitivo `__sqlite_exec`.
    SqliteExec,
    /// Como `SqliteExec` pero para consultas con filas: empuja `["ok", ncols, v0, v1, …]` (las celdas
    /// aplanadas por fila; NULL = "") o `["err", msg]`. Primitivo `__sqlite_query`.
    SqliteQuery,
    /// M347 (rayauth R6): `__sqlite_query_nulls` — como SqliteQuery con máscara de NULL.
    SqliteQueryNulls,
    /// ray-sublime #581: `__sqlite_query_columns` — como SqliteQueryNulls con los nombres de columna.
    SqliteQueryColumns,
    /// rayreq #248: como `SqliteExec` con una máscara `n`/`v` de parámetros NULL (4 operandos).
    SqliteExecOpt,

    // --- I/O binaria (M16.1c). Lecturas → [bytes] etiquetado; escrituras → [string]. ---
    /// Saca la ruta (string); lee el archivo y empuja `[bytes]` (`[b"ok", datos]`/`[b"err", msg]`).
    /// Primitivo `__read_file_bytes`; el prelude → `Result<bytes, string>`.
    ReadFileBytes,
    // M380: base64 en Rust (rayplay #151).
    Base64Decode,
    Base64Encode,
    /// M395 (rayplay #161): saca `url`, `to`, `from` y los `bytes`; decodifica el tramo `[from, to)`
    /// (con clamp) y empuja el `[bytes]` etiquetado de `Base64Decode`. Primitivo `__base64_decode_bytes`.
    Base64DecodeBytes,
    /// Saca `datos` (bytes) y la ruta (string); escribe el archivo y empuja `[string]` etiquetado.
    /// Primitivo `__write_file_bytes`; el prelude → `Result<int, string>`.
    WriteFileBytes,
    /// Saca un handle (int); lee del socket (no bloqueante en la VM → cede al scheduler como
    /// `SocketRead`) y empuja `[bytes]` etiquetado. Primitivo `__socket_read_bytes`.
    SocketReadBytes,
    /// Saca `datos` (bytes) y el handle (int); escribe en el socket y empuja `[string]` etiquetado.
    /// Primitivo `__socket_write_bytes`; el prelude → `Result<int, string>`.
    SocketWriteBytes,

    // --- Más string (M11.7a) ---
    /// Saca el prefijo y el string; empuja un `bool`: ¿empieza con él? Builtin `starts_with`.
    StartsWith,
    /// Saca el sufijo y el string; empuja un `bool`: ¿termina con él? Builtin `ends_with`.
    EndsWith,
    /// Saca un string; empuja el mismo en MAYÚSCULAS. Builtin `to_upper`. (String nuevo en el heap.)
    ToUpper,
    /// Saca un string; empuja el mismo en minúsculas. Builtin `to_lower`. (String nuevo en el heap.)
    ToLower,
    /// Saca `j`, `i` y el string; empuja la subcadena `[i, j)` por índice de **carácter** (con
    /// *clamp* al rango válido). Builtin `substring`. (String nuevo en el heap.)
    Substring,
    /// Saca `j`, `i` y los `bytes`; empuja la sub-secuencia `[i, j)` por índice de **octeto** (con
    /// *clamp*). Builtin `sub_bytes` (M19.2). Análogo binario de `Substring`; lo usa el HTTP sobre bytes.
    SubBytes,
    /// Saca la aguja y los `bytes`; empuja `[i]` (índice de octeto de la primera ocurrencia) o
    /// `[]`. Primitivo `__bytes_index_of` (M245); el prelude → `Option<int>`. Búsqueda por
    /// subsecuencia sin asignar (lo que un reensamblado de tramas hace por cada byte que llega).
    BytesIndexOf,
    /// Saca el prefijo y los `bytes`; empuja `bool`. Primitivo `__bytes_starts_with` (M245).
    BytesStartsWith,
    /// Saca un `[int]` (objeto del heap); empuja `bytes` con cada elemento truncado a octeto
    /// (`& 255`). Builtin `bytes_of` (M19.3c); dual del indexado, para construir tramas/cabeceras.
    BytesOf,
    /// M395 (raykv #162): saca un `[bytes]` (objeto del heap); empuja la concatenación de todos sus
    /// trozos en UNA reserva (lineal en el total). Builtin `bytes_concat`; `+` copia el acumulado por llamada.
    BytesConcat,
    /// rayreq #261: saca `j`, `i` y un `[char]`; empuja el string de los caracteres `[i, j)` (con
    /// clamp, como `substring`). Builtin `chars_to_string`: cortar en O(j − i) sobre un texto ya
    /// partido con `chars()`, en vez de `substring`, que recorre el texto desde el principio.
    CharsToString,
    /// Saca `n` y el string; empuja el string repetido `n` veces (`n<=0` → `""`). Builtin `repeat`.
    Repeat,
    /// Saca la subcadena y el string; empuja un `[int]` con **0 o 1** elementos: el índice de
    /// **carácter** de la primera ocurrencia, o vacío. Primitivo `__index_of`; el prelude → `Option`.
    IndexOf,
    /// M431: como `IndexOf` pero la ÚLTIMA ocurrencia (`[len]` con subcadena vacía). Primitivo
    /// `__last_index_of`; el prelude → `Option`. Antes era raylang puro sobre `[char]` (dos `Vec<char>`
    /// por llamada: 52 ms nativo / 500 ms VM en jsondeserialize).
    LastIndexOf,
    /// Saca el separador y un arreglo `[string]`; empuja un string con los trozos unidos por el
    /// separador. Builtin `join`. (String nuevo en el heap.)
    Join,

    // --- Más arreglos (M11.7b) ---
    /// Saca un arreglo; **lo muta** quitando el último elemento y empuja un `[T]` con **0 o 1**
    /// elementos (el quitado). Primitivo `__pop`; el prelude → `Option<T>`.
    ArrayPop,
    /// raysql #303: `__array_remove_at(a, i)` → T / `__array_insert_at(a, i, x)` → unit (mutan).
    ArrayRemoveAt,
    ArrayInsertAt,
    /// Saca un arreglo; empuja uno nuevo con los elementos en orden inverso. Builtin `reverse`.
    /// (El arreglo es un objeto del heap → lo traza el GC.)
    Reverse,
    /// Saca `x` y un arreglo; empuja un `[int]` con **0 o 1** elementos: el índice de la primera
    /// ocurrencia de `x` (por igualdad estructural), o vacío. Primitivo `__position`; prelude → `Option`.
    Position,

    // --- Mapas Map<K,V> (M13.1) ---
    /// No saca nada; asigna un **mapa vacío** en el heap y lo empuja. Builtin `map_new`.
    MapNew,
    /// Saca valor, clave y mapa; **inserta** (clave→valor) mutando el mapa, y empuja unit.
    /// Builtin `insert`.
    MapInsert,
    /// Saca clave y mapa; empuja un arreglo `[V]` con **0 o 1** elementos (el valor asociado,
    /// o vacío). Primitivo `__map_get`; el prelude lo envuelve en `Option<V>`.
    MapGet,
    /// Saca `default`, clave y mapa; empuja el valor asociado a la clave, o `default` si no está —
    /// **sin alocar** (a diferencia de `MapGet`+`Option`+`unwrap_or`, que aloca el arreglo y el enum).
    /// Primitivo `__get_or`; el prelude expone `get_or(m, k, default) -> V` (P0.2, perf).
    MapGetOr,
    /// Saca `delta`, clave y mapa; hace `m[k] += delta` (o `m[k] = delta` si la clave no está) en un
    /// **único lookup** vía la *entry-API* — a diferencia de `get_or(k,0)+insert(k,...)`, que hashea y
    /// busca dos veces y clona la clave dos veces. Valor int o float (checked como `+`). Builtin
    /// `add_to(m, k, delta) -> unit`; el idioma de conteo/acumulación de servicios (P0.3, perf).
    MapAdd,
    /// Saca clave y mapa; empuja un `bool`: si la clave está presente. Builtin `contains_key`.
    MapContainsKey,
    /// Saca clave y mapa; **quita** la clave (mutando el mapa) y empuja un arreglo `[V]` con **0 o
    /// 1** elementos (el valor que había, o vacío). Primitivo `__map_remove`; el prelude → `Option`.
    MapRemove,
    /// Saca un mapa; empuja un arreglo `[K]` con sus **claves**, **ordenadas** (determinista).
    /// Builtin `keys`.
    MapKeys,
    /// Saca un mapa; empuja un arreglo `[V]` con sus **valores**, en orden de **clave ordenada**
    /// (para que case posición a posición con `keys` y sea determinista). Builtin `values`.
    MapValues,

    // --- Concurrencia: CSP sobre la VM (M12.1) ---
    /// Saca un **valor-función** (`fn() -> T`); crea una **fibra** (green thread) nueva que lo ejecuta y
    /// la encola en el scheduler, y empuja un **`Task<T>`** (M12.3; en M12.1/M12.2 era unit). Si hay un
    /// `scope` activo en la fibra que llama, adscribe la tarea a él. Builtin `spawn`. Solo la VM.
    Spawn,
    /// M98.1: `Spawn` **fire-and-forget** — un `spawn(f);` como sentencia cuyo handle se descarta
    /// (peephole `[Spawn, Pop]` → `[SpawnDiscard, Pop]`). Fuera de un `scope` no aloja entrada en el
    /// almacén de tareas (la fibra corre con `task: None` → nada que retener ni liberar); dentro de un
    /// scope se comporta como `Spawn` (el scope necesita rastrear a la hija y la consume al cerrar).
    /// Empuja `unit` (el `Pop` que sigue lo tira). Solo la VM.
    /// M296: `spawn_isolated(f)` — como `Spawn`, pero la fibra hija estrena un dominio de handles.
    SpawnIsolated,
    /// M365: como Spawn, fijando la fibra al worker actual (nativo); pista en la VM.
    SpawnLocal,
    /// M365: índice del worker actual / número de workers.
    WorkerId,
    WorkerCount,
    SpawnDiscard,
    /// Saca un `Task<T>`; **une** la tarea: si terminó, empuja su valor; si falló (panic), re-lanza ese
    /// fallo; si sigue pendiente, **bloquea** la fibra hasta que termine (M12.3). Builtin `join` de 1
    /// argumento (el de 2 args es el `Join` de strings); el compilador elige por aridad. Solo VM.
    TaskJoin,
    /// Saca un `Task<T>`; espera a que la tarea termine y empuja un `[string]`: `[]` si acabó bien,
    /// `[msg]` si falló — el fallo como VALOR, sin re-lanzar (M56.5). Primitivo `__task_failed`; el
    /// prelude lo envuelve en `try_join(t) -> Result<T, string>` (que reusa `join` para el valor). Solo VM.
    TaskFailed,
    /// M97.2: saca una closure `fn()` y la llama en la **MISMA fibra**, con un marcador de
    /// recuperación. Al volver bien empuja `[]`; si el cuerpo falla, se desenrollan los marcos hasta
    /// el marcador y empuja `[msg]` — el fallo como VALOR, sin `spawn` ni cambio de hilo. Primitivo
    /// `__try_call`; el prelude lo envuelve en `try_call(f) -> Result<T, string>`. Los TRES motores
    /// (a diferencia de `TaskFailed`, que es solo-VM porque `spawn` no corre en el intérprete).
    TryCall,
    /// Saca un **arreglo de canales** `[Channel<T>]`; espera a que **alguno** esté listo para recibir (cola
    /// no vacía, emisor bloqueado, o cerrado) y empuja el **índice** (int) del primero listo. Si ninguno
    /// lo está, **bloquea** la fibra hasta que alguno lo esté (M12.4). Builtin `select`. Solo VM.
    Select,
    /// M116.1: `select` con PLAZO. Saca `ms` (int) y un arreglo de canales; si alguno está listo empuja
    /// `[i]` (índice), si vence el plazo (`ms > 0`) empuja `[]`; `ms <= 0` = poll no bloqueante (`[]`
    /// inmediato si ninguno listo). El prelude lo envuelve en `Option<int>`. Primitivo `__select_timeout`.
    /// Solo VM.
    SelectTimeout,
    /// Apila un **marco de scope** (vacío) en la fibra actual: las tareas `spawn`eadas mientras esté
    /// activo quedan adscritas a él (M12.3 structured concurrency). El compilador lo intercala antes de la
    /// llamada al cuerpo de `scope`. No toca la pila de operandos. Solo VM.
    ScopeBegin,
    /// Desapila el marco de scope: **espera a todas** sus tareas (las une una a una, bloqueando si hace
    /// falta) y, al estar todas, propaga el primer fallo o deja el valor del cuerpo en la pila (M12.3). El
    /// compilador lo intercala tras la llamada al cuerpo de `scope`. Solo VM.
    ScopeEnd,
    /// No saca nada; asigna un **canal no acotado** en el heap y empuja su handle. Builtin `channel()`
    /// sin argumentos (la cola crece sin límite). Solo VM.
    ChannelNew,
    /// Saca un `int` (la capacidad ≥ 0); asigna un **canal acotado** a esa capacidad y empuja su handle.
    /// Builtin `channel(n)` (M12.2; `n = 0` rendezvous). El compilador elige entre este y `ChannelNew`
    /// según haya argumento. Solo VM.
    ChannelNewBounded,
    /// Saca valor y canal; **envía** el valor (lo entrega a un receptor bloqueado, lo encola si hay hueco,
    /// o **bloquea** al emisor si la cola está llena → backpressure, M12.2) y empuja unit. Error si el
    /// canal está cerrado. Builtin `send`. Solo VM.
    ChanSend,
    /// Saca un canal; empuja un arreglo `[T]` con **0 o 1** elementos (el valor recibido, o vacío si el
    /// canal está cerrado y vacío). Si está vacío y abierto, **bloquea** la fibra; al recibir despierta a
    /// un emisor bloqueado (M12.2). Primitivo `__recv`; el prelude lo envuelve en `Option<T>`. Solo VM.
    ChanRecv,
    /// M116: recepción NO bloqueante. Saca un canal; empuja el enum del prelude `Received<T>`:
    /// `Got(v)` si había un valor listo (lo consume y despierta a un emisor bloqueado, como `ChanRecv`),
    /// `Closed` si el canal está cerrado y vacío, `Empty` si está abierto y vacío. Nunca bloquea.
    /// Primitivo `try_recv`. Solo VM.
    ChanTryRecv,
    /// M190: envío NO bloqueante. Saca valor y canal; empuja `bool`: `true` si lo entregó a un receptor
    /// bloqueado o lo encoló (había hueco), `false` si el canal está cerrado (o liberado) o lleno. Nunca
    /// bloquea ni falla. Builtin `try_send`. Solo VM.
    ChanTrySend,
    // (cerrar un canal reusa el opcode `Close` de M11.8, ad-hoc polimórfico: handle de archivo o canal.)

    // --- Aserciones (M13.2a) ---
    /// Saca un string (el mensaje) y **aborta** la ejecución con un error de runtime que lo lleva,
    /// en la posición de la llamada. Builtin `panic`; el prelude lo usa para `assert`/`assert_eq`.
    Panic,
    /// M130: saca un int (el código) y **termina el proceso** con él, desde cualquier fibra
    /// (flushea stdout/stderr antes). Builtin `exit`; diverge como `panic`.
    Exit,
    /// M131: saca `form` (string: "nfc"/"nfd"/"nfkc"/"nfkd") y `s` (string) y empuja `s`
    /// normalizado. Primitivo `__unicode_normalize`; los wrappers `std/text` (`nfc`…) lo llaman.
    UnicodeNormalize,

    // --- I/O y API de runtime (M11.2) ---
    /// Saca un valor primitivo; lo escribe a **stderr** y empuja unit. Builtin `eprint`.
    EPrint,
    /// Saca un string; empuja un arreglo `[int]` con **0 o 1** elementos: el entero parseado,
    /// o vacío si no parsea. Primitivo `__parse_int`; el prelude lo envuelve en `Option<int>`.
    ParseInt,
    /// Saca un string; empuja un arreglo `[float]` con **0 o 1** elementos: el flotante parseado,
    /// o vacío si no parsea. Primitivo `__parse_float`; el prelude → `Option<float>` (M14, lo pide
    /// el lexer auto-alojado).
    ParseFloat,
    /// No saca nada; lee una línea de **stdin** (sin el `\n`) y empuja un `[string]` con **0 o
    /// 1** elementos: vacío en EOF. Primitivo `__read_line`; el prelude lo envuelve en `Option`.
    ReadLine,
    /// Saca un string (el nombre); empuja un `[string]` con **0 o 1** elementos: el valor de la
    /// variable de entorno, o vacío si no existe. Primitivo `__env`; el prelude → `Option<string>`.
    Env,
    /// No saca nada; empuja un `[string]` con los **argumentos del programa** (sin el binario ni
    /// las flags de raylang). Builtin `args`. Los args vienen de un almacén de proceso.
    Args,
    /// Saca un string (la ruta); empuja un `[string]` **etiquetado**: `["ok", contenido]` si se
    /// pudo leer, `["err", mensaje]` si no. Primitivo `__read_file`; el prelude → `Result`.
    ReadFile,
    /// Saca el contenido y la ruta; escribe el archivo y empuja un `[string]` etiquetado: `["ok"]`
    /// si se pudo, `["err", mensaje]` si no. Primitivo `__write_file`; el prelude → `Result`.
    WriteFile,
    /// Saca una ruta; empuja un `bool`: ¿existe esa ruta? Builtin `exists` (total, no falla).
    Exists,
    /// Saca el contenido y la ruta; **añade** al final del archivo (lo crea si no existe) y empuja un
    /// `[string]` etiquetado `["ok"]`/`["err", mensaje]`. Primitivo `__append_file`; el prelude → `Result`.
    AppendFile,
    /// Saca una ruta; **borra** el archivo y empuja un `[string]` etiquetado `["ok"]`/`["err", msg]`.
    /// Primitivo `__remove_file` (M11.7c); el prelude → `Result<int,string>`.
    RemoveFile,
    /// Saca una ruta; empuja un `[string]` etiquetado: `["ok", n0, n1, …]` con los nombres del
    /// directorio, o `["err", msg]`. Primitivo `__list_dir` (M11.7c); el prelude → `Result<[string],…>`.
    ListDir,
    /// M67: operación de fs etiquetada — saca `op.argc()` strings (rutas) y empuja el `[string]`
    /// etiquetado `["ok"(, dato)]`/`["err", msg]`. **Un opcode parametrizado** (como `MathF`) para
    /// las cinco: mkdir/remove_dir/file_size/rename/copy_file; delega en `builtins::fs_tagged`.
    FsTagged(FsOp),
    /// M67: test total de fs — saca una ruta y empuja un `bool` (is_dir/is_file, como `Exists`).
    FsTest(FsTest),
    /// M67: saca los datos (`bytes`) y la ruta; **añade** al final del archivo y empuja el
    /// `[string]` etiquetado. Primitivo `__append_file_bytes` (gemelo binario de `AppendFile`).
    AppendFileBytes,

    // --- I/O con buffering: handles de archivo (M11.8) ---
    /// Saca el modo y la ruta; abre el archivo y empuja un `[string]` etiquetado `["ok", handle]`
    /// (handle como decimal) o `["err", msg]`. Primitivo `__open`; el prelude → `Result<int,string>`.
    Open,
    /// Saca un handle (int); lee la siguiente línea (sin `\n`) y empuja un `[string]` con **0 o 1**
    /// elementos (vacío en EOF/handle inválido). Primitivo `__read_line_handle`; prelude → `Option`.
    ReadLineHandle,
    /// Saca el contenido y un handle (int); escribe y empuja un `[string]` etiquetado
    /// `["ok"]`/`["err", msg]`. Primitivo `__write_handle`; el prelude → `Result<int,string>`.
    WriteHandle,
    /// M113: saca `max` y un handle (int); lee hasta `max` octetos desde la posición actual y
    /// empuja un `[bytes]` etiquetado `[b"ok", datos]` / `[b"eof"]` / `[b"err", msg]`.
    /// Primitivo `__read_bytes_handle`; `std/fs` → `Result<Option<bytes>, string>`.
    ReadBytesHandle,
    /// M113: saca `pos` y un handle (int); mueve la posición del archivo a `pos` octetos desde el
    /// inicio y empuja `["ok", nueva_pos]` / `["err", msg]`. Primitivo `__seek_handle`;
    /// `std/fs` → `Result<int, string>`.
    SeekHandle,
    /// M115.1: saca los datos (bytes) y un handle (int); escribe los octetos crudos en la posición
    /// actual y empuja `["ok"]` / `["err", msg]`. Primitivo `__write_bytes_handle`;
    /// `std/fs` → `Result<int, string>`. Gemelo binario de `WriteHandle`.
    WriteBytesHandle,
    /// M115.1: saca un handle (int); vuelca los búferes y fuerza el archivo a almacenamiento
    /// estable (fsync) y empuja `["ok"]` / `["err", msg]`. Primitivo `__sync_handle`;
    /// `std/fs` → `Result<int, string>`.
    SyncHandle,
    /// M307 (IDEAS §97 #35): `fs.sync_data` — fdatasync: datos a disco sin el vuelco completo
    /// de metadatos/caché (en APFS `sync_all` es F_FULLFSYNC, 4–5 ms por llamada).
    SyncDataHandle,
    /// M115.3: saca `mode` (int) y `path` (string); cambia los bits de permiso del archivo
    /// (chmod, solo los 12 bits bajos) y empuja `["ok"]` / `["err", msg]`. Primitivo `__chmod`;
    /// `std/fs` → `Result<int, string>`.
    Chmod,
    /// M115.4: saca la ruta (string); abre un watch de filesystem por eventos de kernel
    /// (directorio → recursivo) y empuja `["ok", handle]` / `["err", msg]`. Primitivo
    /// `__watch`; `std/fs` → `Result<int, string>`.
    WatchOpen,
    /// M115.4: saca `ms` y un handle (int); el siguiente evento del watch — `["ok", kind, path]`
    /// / `["timeout"]` / `["err", msg]`; `ms <= 0` = sin plazo. En la VM APARCA la fibra en el
    /// fd del watcher (patrón StdinRead). Primitivo `__watch_next`.
    WatchNext,
    /// M115.2: saca un handle (int); intenta el candado consultivo EXCLUSIVO del archivo sin
    /// bloquear (flock) y empuja `["ok", "1"]` (adquirido) / `["ok", "0"]` (lo tiene otro) /
    /// `["err", msg]`. Primitivo `__try_lock_handle`; `std/fs` → `Result<bool, string>`.
    TryLockHandle,
    /// M115.2: saca un handle (int); suelta el candado consultivo del archivo y empuja
    /// `["ok"]` / `["err", msg]`. Primitivo `__unlock_handle`; `std/fs` → `Result<int, string>`.
    /// `close(h)` también lo suelta (el candado vive en la open file description).
    UnlockHandle,
    /// M107.1 (std/io): escribe el string a stdout SIN salto de línea → `["ok"]`/`["err", msg]`.
    /// Primitivo `__stdout_write`; `std/io` → `Result<int,string>`.
    StdoutWrite,
    /// M107.1 (std/io): como `StdoutWrite`, a stderr. Primitivo `__stderr_write`.
    StderrWrite,
    /// M107.1 (std/io): escribe bytes crudos a stdout (secuencias de escape, salida binaria) →
    /// `["ok"]`/`["err", msg]`. Primitivo `__stdout_write_bytes`.
    StdoutWriteBytes,
    /// M107.1 (std/io): vacía el buffer de stdout → `["ok"]`/`["err", msg]`. Primitivo
    /// `__stdout_flush`; sin él, un `write` sin salto puede no verse hasta el fin del proceso
    /// (stdout va line-buffered).
    StdoutFlush,
    /// M107.2 (std/io): lee hasta `max` octetos de stdin → `[datos]` o `[]` (EOF). En la VM
    /// APARCA la fibra si no hay nada que leer (poller sobre el fd 0, patrón `SocketRead`).
    /// Primitivo `__stdin_read`; `std/io` → `Option<bytes>`.
    StdinRead,
    /// M107.2 (std/io): como `StdinRead` con plazo → `[b"data", datos]`/`[b"eof"]`/`[b"timeout"]`.
    /// Primitivo `__stdin_read_timeout`; el deadline reusa la maquinaria de M56.4 con el
    /// pseudo-handle 0 de stdin.
    StdinReadTimeout,
    /// M107.3 (std/term): ¿el fd (0/1/2) es una terminal? Primitivo `__term_is_tty`.
    TermIsTty,
    /// M357 (raylb L1): pide que una señal EXTRA (SIGHUP, SIGQUIT, SIGUSR1/2) llegue también por
    /// `signals()`; empuja si quedó instalada. Primitivo `__signal_listen`.
    SignalListen,
    /// M107.3 (std/term): tamaño del terminal → `[cols, rows]` o `[]`. Primitivo `__term_size`.
    TermSize,
    /// M107.3 (std/term): entra al modo crudo (termios) → `["ok"]`/`["err", msg]`; la restauración
    /// queda registrada con `atexit`. Primitivo `__term_raw_on`.
    TermRawOn,
    /// M107.3 (std/term): restaura el terminal → `["ok"]`/`["err", msg]`. Primitivo `__term_raw_off`.
    TermRawOff,
    /// M143: `__term_size_px()` — el área del terminal en píxeles ([w, h] o []).
    TermSizePx,
    /// M145: `__audio_open(rate, channels)` — abre una salida PCM (['ok', h] / ['err', msg]).
    AudioOpen,
    /// M145: `__audio_drain(h)` — espera a que todo lo escrito suene.
    AudioDrain,
    /// M158: `__audio_played(h)` — la posición real de reproducción en ms (['ok', ms] / ['err', msg]).
    AudioPlayed,
    /// M398: `__audio_flush(h)` — descarta lo encolado sin cerrar la salida (['ok', ''] / ['err', msg]).
    AudioFlush,
    /// M146: `__ui_open(title, url, w, h)` — abre una ventana con webview (['ok', h] / ['err', msg]).
    UiOpen,
    /// M210: `__ui_open_with` — 9 argumentos (título, url, ancho, alto, mínimo ancho/alto,
    /// redimensionable, centrada, autosave); empuja el `[string]` etiquetado como `UiOpen`.
    UiOpenWith,
    /// M146: `__ui_eval_js(h, js)` — ejecuta JS en la página, fire-and-forget (['ok'] / ['err', msg]).
    UiEvalJs,
    /// M225: `__ui_reply(h, id, value, as_json)` — resuelve la Promise `id` de la página; el
    /// literal JS se escapa en el runtime en una pasada (['ok'] / ['err', msg]).
    UiReply,
    /// M226: `__ui_mount(kind, prefix, source)` / `__ui_mount_bytes(path, data)` — montajes del
    /// esquema `ray://app/…` (['ok'] / ['err', msg]).
    UiMount,
    UiMountBytes,
    /// M229: `__ui_focus(h)` — trae al frente y da el foco (['ok'] / ['err', msg]).
    UiFocus,
    /// M257: `__ui_window(h, op, arg)` — título, punto de modificado e interceptar cierre/salida.
    UiWindow,
    /// M239: `__ui_set_titlebar(h, color)` (['ok'] / ['err', msg]).
    UiSetTitlebar,
    /// M327: `__ui_set_background(h, color)` (['ok'] / ['err', msg]).
    UiSetBackground,
    /// M235: `platform()` — el SO ("macos" | "linux" | "windows" | …).
    Platform,
    /// M235: `__ui_desktop(kind, path)` — abrir/revelar en el escritorio (['ok'] / ['err', msg]).
    UiDesktop,
    /// M235: `__ui_clipboard(op, text)` — portapapeles (['ok', texto] / ['err', msg]).
    UiClipboard,
    /// M236: `__ui_menu_at(position, title, items)` (['ok'] / ['err', msg]).
    UiMenuAt,
    /// M250: `__ui_replace_menu(title, items)` — reemplaza el contenido de un menú existente.
    UiReplaceMenu,
    /// M236: `__ui_set_menu_item(tag, enabled, checked)` (['ok'] / ['err', msg]).
    UiSetMenuItem,
    /// M232: `__onig_compile(pattern)` — dialecto Oniguruma (['ok', id, nombres…] / ['err', msg]).
    OnigCompile,
    /// M232: `__onig_search(id, text, from, anchored)` — spans por carácter ([] sin match, [-1] abortado).
    OnigSearch,
    /// M146: `__ui_next_event(ms)` — el siguiente evento de UI; en la VM APARCA la fibra en el
    /// self-pipe de la cola global (patrón WatchNext).
    UiNext,
    /// M148: `__ui_menu(title, items)` — añade un menú custom (['ok'] / ['err', msg]).
    UiMenu,
    /// M151: `__ui_app_menu(name, items)` — items en el menú de APLICACIÓN (macOS) y su
    /// título opcional (['ok'] / ['err', msg]).
    UiAppMenu,
    /// M155: `__ui_set_about(name, version, description, copyright)` — el contenido del panel
    /// About nativo (['ok'] / ['err', msg]).
    UiSetAbout,
    /// M148: `__ui_dialog(kind, arg)` — diálogo de archivo MODAL (['ok', path] / ['none'] / ['err', msg]).
    UiDialog,
    /// M258: `__ui_dialog_with(kind, title, dir, suggested, filters, multiple)` — con opciones (['ok', path…] / ['none'] / ['err', msg]).
    UiDialogWith,
    /// M258: `__ui_message(title, text, style, buttons)` — diálogo de mensaje MODAL (['ok', index] / ['err', msg]).
    UiMessage,
    /// M259: `__ui_popup_menu(h, items)` — menú contextual en el puntero (['ok'] / ['err', msg]).
    UiPopupMenu,
    /// M147: `__embed_read(path)` — un asset del espacio `[native] embed` ([b'ok', datos] / [b'err', msg]).
    EmbedRead,
    /// M147: `__embed_list()` — las claves del espacio embed, orden lexicográfico (['ok', …] / ['err', msg]).
    EmbedList,
    /// M237: `__proc_spawn_pty(program, args, dir, env, env_clear, cols, rows)` → handles.
    ProcSpawnPty,
    /// M246: `__proc_spawn_detached(program, args, dir, env, env_clear)` → `["ok", pid]` /
    /// `["err", msg]`: el hijo sobrevive al padre (sesión propia, stdio a null, sin scope).
    ProcSpawnDetached,
    /// M247: `arch()` → `"aarch64"` / `"x86_64"` (como lo nombra Rust); junto a `platform()`.
    Arch,
    /// M247: `__app_info()` → `[id, version, public_key, build]` de la app (del `ray.toml` bajo `ray run`;
    /// horneado como literal en el nativo/bundle; vacíos = programa suelto).
    AppInfo,
    /// M263: `__ui_frontend_url()` → la URL del dev server del frontend (`[frontend] url`) que
    /// `ray dev` exporta; vacía bajo `ray run` y en el nativo (literal `""`).
    UiFrontendUrl,
    /// M246: `__self_command()` → la línea de comandos que reproduce este programa (la fija la
    /// toolchain: `[ray, "run", entrada]` bajo `ray run`; el nativo emite `[exe]`).
    SelfCommand,
    /// M458 (pepa #418): `__preferred_languages() -> [string]` (std/locale).
    PreferredLanguages,
    /// M237: `__proc_resize(h_pty, cols, rows)` (['ok'] / ['err', msg]).
    ProcResize,
    /// M264: `__proc_pid(h)` → el pid del SO del hijo (-1 si ya cosechado).
    ProcPid,
    /// M264: `__proc_hangup(h_child, h_pty)` → SIGHUP al grupo / cierre de la pseudoconsola.
    ProcHangup,
    /// M234: `__embed_root()` — raíz en disco de los embebidos bajo la toolchain ("" si horneados).
    EmbedRoot,
    /// Saca un handle (int); cierra el archivo (lo quita del registro) y empuja `0`. Builtin `close`.
    Close,

    // --- Matemáticas (M15.1a) ---
    /// Saca un `float`; empuja `f(x)` donde `f` es la función `MathFn`. Builtins `sqrt`/`sin`/`cos`/
    /// `tan`/`ln`/`log10`/`exp`/`floor`/`ceil`/`round`. **Un solo opcode parametrizado** (en vez de
    /// uno por función) para no inflar el `match` de la VM; delega en `builtins::apply_mathf`.
    MathF(MathFn),
    /// Saca el exponente y la base (`float`, `float`); empuja `base.powf(exp)`. Primitivo `__pow`
    /// (envuelto por `math.pow`). M49.1b: `abs`/`min`/`max`/`pi`/`e` dejaron de tener opcode (son
    /// funciones puras en `std/math`).
    Pow,
    /// M65.2: saca `x` y `y` (`float`, `float`); empuja `atan2(y, x)` — el ángulo de (x, y) en
    /// (-π, π]. Binaria como `Pow` (no cabe en `MathF`). Primitivo `__atan2` (→ `math.atan2`).
    Atan2,

    // --- Reloj y aleatoriedad (M15.1b) ---
    /// No saca nada; empuja los milisegundos desde la época Unix (`int`). Builtin `now`.
    Now,
    /// No saca nada; empuja los milisegundos de un reloj monótono (`int`). Builtin `monotonic`.
    Monotonic,
    /// No saca nada; empuja los nanosegundos del mismo reloj monótono (`int`, misma ancla que
    /// `Monotonic`). Builtin `monotonic_nanos`.
    MonotonicNanos,
    /// Saca `ms` (int, epoch-ms UTC); empuja el desplazamiento de la zona horaria LOCAL del
    /// sistema en ese instante, en ms (DST incluido). Builtin `__local_offset` (M416).
    LocalOffset,
    /// Saca `ms` (int); duerme el hilo ese tiempo y empuja unit. Builtin `sleep`.
    Sleep,
    /// No saca nada; empuja un `float` en `[0, 1)`. Builtin `random`.
    Random,
    /// Saca `n` (int); empuja un entero en `[0, n)` (`n<=0` → `0`). Builtin `random_int`.
    RandomInt,
    /// M68.1: saca un `int` (la semilla) y fija el estado del PRNG; empuja unit. Primitivo
    /// `__random_seed` (→ `random.seed`): misma semilla, misma secuencia (reproducibilidad).
    RandomSeed,

    // --- Cliente TCP (M15.2) ---
    /// Saca `port` (int) y `host` (string); conecta y empuja un `[string]` etiquetado
    /// (`["ok", handle]`/`["err", msg]`). Primitivo `__tcp_connect`; el prelude → `Result<int,string>`.
    TcpConnect,
    /// M122: como TcpConnect con PLAZO (host, port, ms) — el intento vencido = "connect timeout".
    TcpConnectTimeout,
    /// M123: la dirección del peer ("ip:puerto") de una conexión TCP/TLS.
    PeerAddr,
    /// M130: half-close — shutdown(SHUT_WR) de una conexión TCP (el peer ve EOF; se sigue
    /// pudiendo LEER). Primitivo `__socket_shutdown_write`; std/net → `Result<int, string>`.
    SocketShutdownWrite,
    /// M124: el resumen del certificado del peer de una conexión TLS.
    TlsPeerCert,
    /// raycert #379: `__tls_peer_chain(h)` → `[b"ok", der…]` / `[b"err", msg]` (la cadena del
    /// peer en DER, la hoja primero).
    TlsPeerChain,
    /// Saca `port` (int) y `host` (string); abre una conexión **TLS** (rustls) y empuja un `[string]`
    /// etiquetado. Primitivo `__tls_connect` (M19.4a); el prelude → `Result<int,string>`. El handle se
    /// lee/escribe con los mismos `socket_*` (desvían a TLS) y se cierra con `close`.
    TlsConnect,
    /// Como `TlsConnect` pero ofreciendo **ALPN `h2`** (HTTP/2) y exigiendo que el servidor lo negocie
    /// (M31.2a). Primitivo `__tls_connect_h2`; el prelude → `Result<int,string>`.
    TlsConnectH2,
    /// raygrpc #387: TLS de cliente con opciones por conexión (ALPN, CA propia, sin verificar).
    /// Saca `insecure` (bool), `ca_pem`, `protocols`, `port` y `host`. Primitivo `__tls_connect_opts`.
    TlsConnectOpts,
    /// Saca la clave, el cert (strings) y el handle (int); envuelve un socket TCP aceptado en una sesión
    /// **TLS de servidor** y empuja un `[string]` etiquetado. Primitivo `__tls_accept` (M19.4b); prelude
    /// → `Result<int,string>`. Habilita servir `https`/`wss`.
    TlsAccept,
    /// Saca un handle (int); hace una lectura del socket y empuja un `[string]` etiquetado
    /// (`["ok", datos]`/`["err", msg]`). Primitivo `__socket_read`; el prelude → `Result<string,string>`.
    SocketRead,
    /// Saca `s` (string) y el handle (int); escribe y empuja un `[string]` etiquetado
    /// (`["ok", ""]`/`["err", msg]`). Primitivo `__socket_write`; el prelude → `Result<int,string>`.
    SocketWrite,

    // --- Servidor TCP (M15.3) ---
    /// Saca `port` (int) y `host` (string); hace bind+listen y empuja un `[string]` etiquetado
    /// (`["ok", handle]`/`["err", msg]`). Primitivo `__tcp_listen`; el prelude → `Result<int,string>`.
    TcpListen,
    /// Saca un handle de escucha (int); bloquea hasta una conexión y empuja un `[string]` etiquetado
    /// (`["ok", handle]`/`["err", msg]`). Primitivo `__tcp_accept`; el prelude → `Result<int,string>`.
    TcpAccept,
    /// Saca un handle (int); empuja su puerto local (`int`, `0` si no es un socket). Builtin `local_port`.
    LocalPort,
    /// Saca `ms` (int) y el handle (int); fija (ms > 0) o quita (ms <= 0) el timeout de lectura del
    /// socket y empuja `unit`. Total. Primitivo `__socket_set_read_timeout` (M56.4); envoltorio
    /// `net.set_read_timeout` en std/net.
    SocketSetReadTimeout,
    /// Saca `ms` (int) y el handle (int); fija (ms > 0) o quita (ms <= 0) el timeout de ESCRITURA
    /// del socket y empuja `unit`. Total. Primitivo `__socket_set_write_timeout` (raysec #234);
    /// envoltorio `net.set_write_timeout`.
    SocketSetWriteTimeout,
    /// Saca `on` (bool) y el handle (int); activa/desactiva `TCP_NODELAY` (Nagle) en el socket y
    /// empuja `unit`. Total. Primitivo `__socket_set_nodelay` (M203); envoltorio `net.set_nodelay`.
    SocketSetNodelay,
    /// Saca `on` (bool) y el handle (int); activa/desactiva `SO_KEEPALIVE` en el socket y empuja
    /// `unit`. Total. Primitivo `__socket_set_keepalive` (M207); envoltorio `net.set_keepalive`.
    SocketSetKeepalive,
    /// Saca `bytes` (int), `send` (bool) y el handle (int); fija SO_SNDBUF/SO_RCVBUF y empuja el
    /// tamaño efectivo (int, -1 si no se pudo). Primitivo `__socket_set_buffer` (raystat #208).
    SocketSetBuffer,
    /// Saca `port` (int) y `host` (string); enlaza un socket UDP y empuja un `[string]` etiquetado.
    /// Primitivo `__udp_bind`; la lib udp.ray → `Result<int,string>` (M20.8).
    UdpBind,
    /// Saca `datos` (bytes), `port` (int), `host` (string) y el handle (int); envía un datagrama y
    /// empuja un `[string]` etiquetado con los octetos enviados. Primitivo `__udp_send_to` (M20.8).
    UdpSendTo,
    /// Saca un handle (int); bloquea hasta recibir un datagrama y empuja un `[bytes]` etiquetado
    /// (`[b"ok", host, puerto, datos]`/`[b"err", msg]`). Primitivo `__udp_recv_from` (M20.8).
    UdpRecvFrom,

    // --- Procesos del SO (M100, IDEAS §53.8) ---
    /// Saca (en orden inverso al empuje) merge_output (bool), max_output (int), timeout_ms (int),
    /// has_stdin (bool), stdin (bytes), env_clear (bool), env ([string], pares clave/valor
    /// aplanados), dir (string, "" = heredado), args ([string]) y program (string); ejecuta el
    /// proceso y empuja un `[bytes]` etiquetado (ver `builtins::run_encoded`):
    /// `[b"ok", b"code"|b"signal", valor, timed_out, truncated, stdout, stderr]` / `[b"err", msg]`.
    /// Primitivo `__run`; la ergonomía (`Cmd`/`Output`/`Exit`) vive en `std/process` (fase 1c).
    Run,
    /// M100 v2: saca (en orden inverso) merge_output (bool), has_stdin (bool), stdin (bytes),
    /// env_clear (bool), env ([string]), dir (string), args ([string]) y program (string); lanza el
    /// hijo en modo STREAMING (pipes registrados como handles no-bloqueantes) y empuja
    /// `[b"ok", h_child, h_out, h_err]` (`h_err = -1` con merge) / `[b"err", msg]`.
    /// Primitivo `__proc_spawn`; las bombas viven en `std/process` (IDEAS §53.9).
    ProcSpawn,
    /// Saca el handle del hijo (int); `waitpid(WNOHANG)` y empuja `[b"running"]`,
    /// `[b"code"|b"signal", n]` (cosechado; el handle se elimina) o `[b"err", msg]`.
    /// Primitivo `__proc_try_wait`.
    ProcTryWait,
    /// Saca `force` (bool) y el handle del hijo (int); SIGTERM/SIGKILL al GRUPO y empuja unit.
    /// Total e idempotente (handle cosechado = no-op). Primitivo `__proc_kill`.
    ProcKill,

    // --- Aritmética con operandos direccionados (M454) ---
    /// `a op b` leyendo los dos operandos EN SU SITIO (local o constante), sin clonarlos ni
    /// pasarlos por la pila; empuja el resultado. Funde `[GetLocalLocal|GetLocalConst, op]`.
    Arith(ArithOp, Src, Src),
    /// Como `Arith`, y deja el resultado en el local `dst`: `s = s + i` en UNA instrucción
    /// (antes `GetLocalLocal`, `Add`, `SetLocal`).
    ArithSet(ArithOp, Src, Src, usize),
    /// El operando izquierdo es la cima de la pila; el derecho, direccionado. Funde
    /// `[GetLocal|Constant, op]` (el `… + x`, `… * 2.0` de una expresión mayor).
    ArithStack(ArithOp, Src),

    // --- Enums y locales sin pasar por la pila (M454) ---
    /// La prueba de un brazo de `match` sobre un local: si la variante del enum en `slot` NO es
    /// `tag`, salta a `target`. Funde `[GetLocal, EnumTagEq, JumpIfFalse, Pop]`.
    LocalTagJump(usize, usize, usize),
    /// `dst = payload[i]` del enum en el local `slot` (declaración, como `InitLocal`). Funde
    /// `[GetLocal, GetEnumField, InitLocal]`.
    EnumFieldToLocal(usize, usize, usize),
    /// `dst = src` entre locales (declaración, como `InitLocal`). Funde `[GetLocal, InitLocal]`.
    CopyLocal(usize, usize),

    /// Empuja el campo `field_names[id]` del struct que guarda el local `slot`. Funde
    /// `[GetLocal, GetField]` (`p.x`, `self.x`).
    LocalField(usize, usize),
    /// La guarda de un `if`/`while` con el operando derecho direccionado: saca el izquierdo de la
    /// pila, lo compara con el local o la constante y salta a `target` si es falso. Funde
    /// `[GetLocal|Constant, CmpJump]`.
    CmpJumpSrc(CmpOp, Src, usize),

    /// Devuelve el valor del local `slot`. Funde `[GetLocal, Return]`: el marco muere aquí, así
    /// que el valor SALE del local en vez de clonarse.
    ReturnLocal(usize),

    // --- Structs (M3.2) ---
    /// Construye el struct definido en `structs[idx]`: saca tantos valores como
    /// campos tenga (estaban en orden de declaración) y empuja el struct.
    MakeStruct(usize),
    /// Saca un struct; empuja el valor de su campo. M454: el operando es el id del NOMBRE del
    /// campo (`CompiledProgram.field_names`); la posición sale de `CompiledProgram::field_at`, una o dos
    /// cargas en vez de comparar el nombre contra cada campo de la definición.
    GetField(usize),
    /// Saca valor y struct; asigna `struct.campo = valor` (mismo operando que `GetField`).
    SetField(usize),

    // --- Enums (M5) ---
    /// Construye una variante de enum: `(enum_id, variant_id)` indexan
    /// `program.enums`. Saca de la pila tantos valores como aridad tenga la variante
    /// (el payload, en orden) y empuja el valor de enum.
    MakeEnum(usize, usize),

    // --- match (M5.3) ---
    /// Saca un enum de la pila y empuja `Bool(tag == arg)`: ¿es esta la variante?
    /// La cadena de brazos compara con esto y salta con `JumpIfFalse`.
    EnumTagEq(usize),
    /// Saca un enum y empuja el valor en la posición `i` de su payload (para ligar
    /// los sub-patrones de un brazo).
    GetEnumField(usize),
    /// El `match` no casó ningún brazo: error de ejecución. Es un **trap defensivo**:
    /// el checker garantiza exhaustividad, así que es inalcanzable en programas
    /// válidos.
    MatchFail,

    // --- MM4: kernel de bucle con deopt ---
    /// El PRODUCTO PUNTO `for k in lo..hi { acc = acc + a[k] * b[k]; }` como un solo opcode,
    /// emitido justo ANTES de la guarda del bucle (que sigue emitido completo detrás). En
    /// runtime, si los locales tienen la forma rápida (acc Float, a/b FloatArray, k/end Int,
    /// `0 <= k` y `end <= len` de ambos), ejecuta el bucle entero en Rust —misma secuencia
    /// mul→add, mismo orden: resultado bit a bit idéntico— , deja `k = end` y salta a `exit`
    /// (justo después del bucle). Si NO (arrays degradados/de ints, locales boxeados, rango
    /// que se saldría), NO hace nada y cae al bucle interpretado de siempre: la semántica de
    /// errores (índice fuera de rango, overflow de int) la da el bytecode normal — deopt, no
    /// una segunda implementación.
    DotRange { acc: usize, a: usize, b: usize, k: usize, end: usize, exit: usize },

    // --- R7: std/regex sobre el crate `regex` (feature `regex`) ---
    /// El CUERPO completo de una de las 7 funciones internas `run_*` de std/regex: lee sus
    /// argumentos de los locales del marco (slot 0 = el `Prog`, cuyo campo `pat` retiene el
    /// patrón FUENTE ya validado; slot 1 = el texto; slot 2 = el reemplazo en `replace_all`),
    /// ejecuta el crate `regex` vía ray-runtime (la MISMA traducción de dialecto que el binario
    /// nativo, R5) y empuja el resultado. Le sigue siempre un `Return`. `opt` trae los índices
    /// `(enum_id, tag_some, tag_none)` de `Option`, resueltos al compilar, para construir los
    /// retornos `Option<...>` sin buscar por nombre en caliente.
    RegexNative { f: RegexNativeFn, opt: (usize, usize, usize) },

    /// Termina la ejecución del chunk; el valor de retorno es la cima de la pila.
    Return,
}

/// R7: cuál de las 7 `run_*` de std/regex despacha una `RegexNative` (misma lista que
/// intercepta el transpilador nativo desde R5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RegexNativeFn {
    Full,
    Search,
    Find,
    FindAll,
    ReplaceAll,
    Captures,
    CapturesStr,
}

/// M454: la operación de una instrucción aritmética con operandos direccionados (`Arith*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl ArithOp {
    /// El opcode genérico equivalente (el camino lento reutiliza `apply_binary`).
    pub fn generic(self) -> OpCode {
        match self {
            ArithOp::Add => OpCode::Add,
            ArithOp::Sub => OpCode::Sub,
            ArithOp::Mul => OpCode::Mul,
            ArithOp::Div => OpCode::Div,
            ArithOp::Rem => OpCode::Rem,
        }
    }
}

/// M454: un operando direccionado: un local del marco o una constante del chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Src {
    Local(usize),
    Const(usize),
}

/// A4: el comparador de una `CmpJump` (los seis de la familia de comparación).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CmpOp {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
}

/// Un bloque de bytecode compilado: las instrucciones, la tabla de constantes, y
/// la posición fuente de cada instrucción (para errores con ubicación).
#[derive(Debug, Default, Clone)]
pub struct Chunk {
    pub code: Vec<OpCode>,
    pub constants: Vec<Value>,
    /// `lines[i]` es la `(línea, columna)` de la instrucción `code[i]`. Paralela a
    /// `code`. Es el equivalente a la "line table" de un compilador real: el
    /// bytecode pierde el texto fuente, pero conservamos de dónde vino cada
    /// instrucción para poder reportar errores de ejecución con su ubicación.
    pub lines: Vec<(usize, usize)>,
}

impl Chunk {
    pub fn new() -> Self {
        Chunk::default()
    }

    /// Emite una instrucción con su posición fuente. Devuelve su índice (útil para
    /// el parcheo de saltos en M2.2).
    pub fn emit(&mut self, op: OpCode, line: usize, col: usize) -> usize {
        self.code.push(op);
        self.lines.push((line, col));
        self.code.len() - 1
    }

    /// Registra una constante y devuelve su índice. M29.3: **dedup** — si ya hay una constante
    /// idéntica en el pool, reutiliza su índice en vez de añadir un duplicado. Los literales se
    /// repiten muchísimo (los enteros pequeños `0`/`1`/`2`, strings, nombres de campo), así que el
    /// pool encoge notablemente. La búsqueda es lineal, pero solo ocurre en **compilación** (una vez).
    pub fn add_constant(&mut self, value: Value) -> usize {
        // raysql #298: los float se deduplican por sus BITS, no por `==` (`0.0 == -0.0` juntaba las
        // dos constantes y la segunda salía con el signo de la primera; NaN nunca es igual a sí mismo).
        let same = |c: &Value| match (c, &value) {
            (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
            _ => c == &value,
        };
        if let Some(i) = self.constants.iter().position(same) {
            return i;
        }
        self.constants.push(value);
        self.constants.len() - 1
    }

    /// Desensambla el chunk a texto legible. Herramienta para *ver* el bytecode
    /// mientras aprendemos y depuramos.
    pub fn disassemble(&self, name: &str) -> String {
        let mut out = format!("== {} ==\n", name);
        for (i, op) in self.code.iter().enumerate() {
            let (line, col) = self.lines[i];
            // Para Constant mostramos también el valor al que apunta el índice.
            let detail = match op {
                OpCode::Constant(idx) => format!("Constant   {} -> {}", idx, self.constants[*idx]),
                other => format!("{:?}", other),
            };
            out.push_str(&format!("{:04}  {:>3}:{:<3}  {}\n", i, line, col, detail));
        }
        out
    }
}

/// De dónde sale la celda de un upvalue al construir una closure (M4.2). La
/// resolución la hace el compilador al estilo clox.
#[derive(Debug, Clone, PartialEq)]
pub enum UpvalueSource {
    /// Una variable **local** del marco que crea la closure, en este slot.
    Local(usize),
    /// Un **upvalue** del marco que crea la closure (captura transitiva), en este
    /// índice de su propio arreglo de upvalues.
    Upvalue(usize),
}

/// Un upvalue de una función: su nombre (para el intérprete/depuración) y de dónde
/// tomar su celda en el marco que la cierra.
#[derive(Debug, Clone, PartialEq)]
pub struct UpvalueRef {
    pub name: String,
    pub source: UpvalueSource,
}

/// Una función compilada a bytecode.
pub struct CompiledFn {
    pub name: String,
    pub arity: usize,
    /// Tamaño del arreglo de slots locales que necesita un marco de esta función.
    pub num_locals: usize,
    /// `captured[s] == true` si el slot local `s` es capturado por alguna closure
    /// anidada y, por tanto, debe **boxearse** (vivir en una celda) (M4.2).
    pub captured: Vec<bool>,
    /// V9: ¿algún slot capturado? Precomputado al compilar — el camino de llamada de la VM
    /// decide con UN bool (lo común: ninguno → locales y argumentos van directos, sin mirar
    /// `captured` slot a slot).
    pub has_captured: bool,
    /// Los upvalues de esta función: cómo construir su entorno al crearla (M4.2).
    pub upvalues: Vec<UpvalueRef>,
    pub chunk: Chunk,
    /// M233: `chunk.constants` ya convertidas a valores de la VM (los strings como `Arc<str>`
    /// compartidos): `LoadConst` clona el `Arc` en vez de reconstruir el string en cada carga.
    pub consts: Vec<crate::gc::HeapValue>,
}

// `Debug` a mano: `consts` (HeapValue) no lo implementa y en un volcado sobra (es `chunk.constants`).
impl std::fmt::Debug for CompiledFn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledFn")
            .field("name", &self.name)
            .field("arity", &self.arity)
            .field("num_locals", &self.num_locals)
            .field("captured", &self.captured)
            .field("has_captured", &self.has_captured)
            .field("upvalues", &self.upvalues)
            .field("chunk", &self.chunk)
            .finish()
    }
}

impl CompiledFn {
    /// La tabla `consts` de un chunk (ver el campo).
    pub fn consts_of(chunk: &Chunk) -> Vec<crate::gc::HeapValue> {
        chunk.constants.iter().map(crate::gc::HeapValue::from_const).collect()
    }
}

/// La definición de un struct, compilada: su nombre y sus campos en orden.
#[derive(Debug)]
pub struct CompiledStruct {
    pub name: String,
    pub fields: Vec<String>,
}

/// La definición de un enum, compilada: su nombre y sus variantes **en orden**. El
/// índice de una variante en `variants` es su *tag* (lo usará el `match` de M5.3).
#[derive(Debug)]
pub struct CompiledEnum {
    pub name: String,
    pub variants: Vec<CompiledVariant>,
}

/// Una variante compilada: su nombre y su aridad (cuántos valores de payload lleva).
#[derive(Debug)]
pub struct CompiledVariant {
    pub name: String,
    pub arity: usize,
}

/// Un programa compilado: sus structs, enums, funciones (indexadas) y el índice de
/// `main`.
#[derive(Debug)]
pub struct CompiledProgram {
    pub functions: Vec<CompiledFn>,
    pub structs: Vec<CompiledStruct>,
    pub enums: Vec<CompiledEnum>,
    pub main: usize,
    /// M391: los `const` de tipo arreglo de escalares, ya plegados (sus elementos), indexados por el
    /// `SharedConst(k)` que los lee sin reconstruirlos.
    pub shared_consts: Vec<Vec<crate::runtime::Value>>,
    /// Descriptores de las funciones externas (M41, FFI), indexados por el `CallExtern(idx, _)`.
    pub externs: Vec<crate::ffi::ExternDesc>,
    /// M454: los nombres de campo que el programa lee o escribe, indexados por el operando de
    /// `GetField`/`SetField`.
    pub field_names: Vec<String>,
    /// M454: `field_same[id]` = la posición del campo `field_names[id]` cuando es la MISMA en
    /// todos los structs que lo tienen (lo habitual: un nombre suele vivir en un solo struct);
    /// `NO_FIELD` si difiere, y entonces manda `field_pos`.
    pub field_same: Vec<u32>,
    /// M454: solo para los nombres con posiciones distintas: `field_pos[id][struct_idx]` (`NO_FIELD`
    /// si ese struct no lo tiene). Vacío para los demás — la tabla no crece con campos × structs.
    pub field_pos: Vec<Vec<u32>>,
}

/// M454: marca de «sin posición» en las tablas de campos de `CompiledProgram`.
pub const NO_FIELD: u32 = u32::MAX;

impl CompiledProgram {
    /// M454: la posición del campo `id` en el struct `struct_idx`. El checker garantiza que el
    /// receptor tiene el campo; si no fuera así es un error interno, no una lectura fuera de rango.
    #[inline(always)]
    pub fn field_at(&self, id: usize, struct_idx: usize) -> usize {
        let same = self.field_same[id];
        if same != NO_FIELD {
            return same as usize;
        }
        let pos = self.field_pos[id][struct_idx];
        if pos == NO_FIELD {
            crate::ice!("field access on a struct without that field (the checker guarantees it)");
        }
        pos as usize
    }
}

/// M454: las tablas de posiciones de campo de un programa (`field_same`, `field_pos`). Un
/// recorrido de los campos de cada struct: lineal en el total de campos.
pub fn field_positions(field_names: &[String], structs: &[CompiledStruct]) -> (Vec<u32>, Vec<Vec<u32>>) {
    let ids: std::collections::HashMap<&str, usize> = field_names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut owners: Vec<Vec<(usize, u32)>> = vec![Vec::new(); field_names.len()];
    for (si, s) in structs.iter().enumerate() {
        for (pos, f) in s.fields.iter().enumerate() {
            if let Some(&id) = ids.get(f.as_str()) {
                owners[id].push((si, pos as u32));
            }
        }
    }
    let mut same = vec![NO_FIELD; field_names.len()];
    let mut table = vec![Vec::new(); field_names.len()];
    for (id, own) in owners.iter().enumerate() {
        match own.first() {
            Some(&(_, first)) if own.iter().all(|&(_, p)| p == first) => same[id] = first,
            Some(_) => {
                let mut row = vec![NO_FIELD; structs.len()];
                for &(si, p) in own {
                    row[si] = p;
                }
                table[id] = row;
            }
            // Ningún struct lo tiene: no es alcanzable tras el checker; queda sin posición.
            None => table[id] = vec![NO_FIELD; structs.len()],
        }
    }
    (same, table)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Value;

    /// M29.3: `add_constant` deduplica — una constante idéntica reutiliza su índice.
    #[test]
    fn add_constant_deduplicates() {
        let mut c = Chunk::new();
        let i0 = c.add_constant(Value::Int(7));
        let i1 = c.add_constant(Value::Int(7)); // duplicado → mismo índice
        let i2 = c.add_constant(Value::Int(9)); // distinto → índice nuevo
        let i3 = c.add_constant(Value::Str("a".into()));
        let i4 = c.add_constant(Value::Str("a".into())); // duplicado
        assert_eq!(i0, i1);
        assert_ne!(i0, i2);
        assert_eq!(i3, i4);
        assert_eq!(c.constants.len(), 3); // 7, 9, "a" — sin duplicados
    }

    /// raysql #298: `0.0` y `-0.0` son constantes DISTINTAS (antes `==` las juntaba y la segunda salía
    /// con el signo de la primera); dos `NaN` sí comparten entrada (mismos bits).
    #[test]
    fn float_constants_deduplicate_by_bits() {
        let mut c = Chunk::new();
        let pos = c.add_constant(Value::Float(0.0));
        let neg = c.add_constant(Value::Float(-0.0));
        assert_ne!(pos, neg);
        assert_eq!(c.add_constant(Value::Float(-0.0)), neg);
        let nan = c.add_constant(Value::Float(f64::NAN));
        assert_eq!(c.add_constant(Value::Float(f64::NAN)), nan);
        assert_eq!(c.constants.len(), 3);
    }
}
