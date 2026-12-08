//! FFI: llamar a funciones C nativas desde raylang (M41).
//!
//! Es **la** frontera insegura del lenguaje: todo lo demás es seguro por construcción (sin `null`, GC,
//! límites comprobados), pero al cruzar a C raylang no puede garantizar nada. Declarar una `extern fn`
//! es el acto consciente de abrir esa puerta.
//!
//! **Sin libffi (invariante cero-deps de Cargo).** Llamar a una función C arbitraria en tiempo de
//! ejecución normalmente pide libffi, que armaría el marco según la ABI para cualquier firma. Como no
//! podemos depender de ella, raylang soporta un **catálogo acotado de firmas**: obtenemos el puntero
//! del símbolo con `dlsym` y lo **transmutamos** a un tipo `extern "C" fn(...)` concreto —uno por
//! combinación de aridad y clases de argumento que soportamos— y lo llamamos. Es una limitación honesta
//! (documentada): la mayoría de las APIs C útiles caen en unas pocas formas. El catálogo se genera
//! por macro hasta `MAX_ARITY` (= 6, cubre `mmap`/`sendto`/`recvfrom`), y el checker impone el mismo
//! límite en compilación — paridad con el nativo, que emitiría cualquier aridad.
//!
//! La **carga** de librerías va por `libloading` (endurecimiento jul 2026; antes `dlopen`/`dlsym`
//! declarados a mano, que no existían en Windows/MSVC → el binario no linkeaba allí): puro Rust
//! sobre las APIs de plataforma (dlopen en Unix, LoadLibrary en Windows), con los mensajes de error
//! reales del loader. El handle de cada librería se cachea. Un nombre de librería (`"m"`) se
//! resuelve al archivo de plataforma (`libm.dylib`/`libm.so`/`m.dll`) y, si falla, al **handle
//! global** del proceso, donde ya viven libc/libm enlazadas por el propio binario.

// M44a: estos imports solo los usa la maquinaria de carga (cfg(not wasm)); en wasm quedarían sin usar.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
use std::collections::HashMap;
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
use std::ffi::c_void;
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
use std::os::raw::c_char;
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
use std::sync::Mutex;

// IDEAS §131: la reserva de trampolines de los callbacks. Una sola fuente
// (`ray-runtime/src/ffi_callback.rs`): fuera de wasm llega por el crate; en wasm, donde
// `ray-runtime` no es dependencia, el archivo entra como módulo (como `float_fmt`). Allí
// ninguna `extern` se llega a llamar, pero los tipos compilan igual.
#[cfg(not(target_arch = "wasm32"))]
pub use ray_runtime::ffi_callback as callback_pool;
#[cfg(target_arch = "wasm32")]
#[path = "../crates/ray-runtime/src/ffi_callback.rs"]
pub mod callback_pool;

/// Aridad máxima de una `extern fn`. Es el **contrato entre motores**: el catálogo de moldes de la
/// VM se genera hasta esta profundidad (`catalog!` en `call`, con una unidad `()` por nivel), y el
/// checker rechaza en compilación cualquier extern que la exceda — así el nativo (que podría emitir
/// aridad libre) nunca acepta un programa que la VM rompería en runtime. Cubre las APIs C reales
/// (`mmap`, `sendto`, `recvfrom` = 6); subirla es añadir unidades a la invocación de `catalog!`
/// (el catálogo duplica su tamaño por nivel).
pub const MAX_ARITY: usize = 6;

// El puntero al `errno` del hilo actual (siempre válido). Mismo trío de plataformas que
// ray-runtime (process.rs): __errno_location en Linux, __error en el resto de unix, _errno en la
// CRT de Windows. Viven en la libc, siempre enlazada.
#[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
unsafe extern "C" {
    #[link_name = "__errno_location"]
    fn errno_ptr() -> *mut i32;
}
// M330 D3b: bionic (Android) usa `__errno` — cazado al cargar la librería de desarrollo en el
// emulador (`dlopen failed: cannot locate symbol "__error"`): este archivo entra a la toolchain
// entera, que antes nunca se compilaba para Android (el nativo solo lleva ray-runtime).
#[cfg(all(target_os = "android", not(target_arch = "wasm32")))]
unsafe extern "C" {
    #[link_name = "__errno"]
    fn errno_ptr() -> *mut i32;
}
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android")), not(target_arch = "wasm32")))]
unsafe extern "C" {
    #[link_name = "__error"]
    fn errno_ptr() -> *mut i32;
}
#[cfg(all(windows, not(target_arch = "wasm32")))]
unsafe extern "C" {
    #[link_name = "_errno"]
    fn errno_ptr() -> *mut i32;
}

/// El `errno` del hilo actual — builtin `__ffi_errno` (envuelto por `std/ffi.errno()`): el motivo
/// del último fallo de una extern C estilo POSIX (`fopen`/`unlink`/…). REGLA de uso (documentada):
/// leerlo INMEDIATAMENTE tras la llamada, sin E/S de raylang en medio — cualquier operación que
/// aparque la fibra deja correr a las hermanas del mismo hilo, que pueden pisarlo. En wasm no hay
/// FFI (ni libc): 0.
pub fn errno() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    // SAFETY: errno_ptr devuelve el puntero al errno del hilo actual, siempre válido.
    unsafe {
        *errno_ptr() as i64
    }
    #[cfg(target_arch = "wasm32")]
    0
}

/// La clase de un valor en la frontera FFI. `Bool` se marshala como entero C (`int`), pero se
/// conserva aparte para reconstruir un `bool` de raylang al volver. `Unit` solo como retorno (void).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CKind {
    /// `int` → C **`int`** (32 bits, con signo). El caso más común en C (fgetc/abs/atoi/…). Al volver se
    /// **extiende el signo** de 32 a 64 bits (M41.4).
    Int,
    /// `u64` → C **`long`/`size_t`** (64 bits). Para valores anchos: `strlen`, `off_t`, o un puntero
    /// tratado como entero (M41.4).
    U64,
    Float,
    Bool,
    Unit,
    /// `string` → `char*` (NUL-terminado). Como **argumento** (M41.2). A efectos de ABI es un puntero
    /// (banco de registros enteros).
    Str,
    /// `bytes` → puntero al buffer crudo (`void*`/`char*` sin NUL). Como argumento (M41.2).
    Bytes,
    /// **Retorno** `char*` → `Option<bytes>` (M41.3): `NULL → None`, no-NULL → `Some(bytes hasta el NUL)`.
    /// La frontera **copia** los bytes y **nunca libera** el puntero (seguro para prestados/estáticos como
    /// `getenv`/`strstr`; los retornos con propiedad `malloc`ados fugan — honesto, sin corromper el heap).
    OptBytes,
    /// **Retorno** `char*` → `Option<string>` (M41.3): azúcar sobre `OptBytes` que **valida UTF-8**
    /// (bytes inválidos → error de ejecución; para no asumir codificación, usa `Option<bytes>`).
    OptStr,
    /// `ptr` → puntero opaco foráneo (M41.4b), 64 bits. Como argumento (su dirección) o retorno (`void*`
    /// no-NULL).
    Ptr,
    /// **Retorno** `ptr` fallible → `Option<ptr>` (M41.4b): `NULL → None` (p. ej. `fopen`).
    OptPtr,
    /// **Argumento** de tipo función (IDEAS §131): viaja como el puntero de un trampolín C que
    /// despacha a la función de raylang. Su firma va aparte, en `ExternDesc::callbacks`.
    Callback,
}

/// La firma C de un parámetro callback: las clases de sus argumentos y de su retorno.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackSig {
    pub params: Vec<CKind>,
    pub ret: CKind,
}

/// Un argumento que C pasó a un callback, ya interpretado según la firma declarada.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CallbackArg {
    Int(i64),
    U64(u64),
    Float(f64),
    Bool(bool),
    Ptr(i64),
    /// `Option<ptr>`: NULL → `None`.
    OptPtr(Option<i64>),
}

/// El valor que un callback devuelve a C.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CallbackRet {
    Int(i64),
    Float(f64),
    Unit,
}

/// La firma de callback de un tipo función, o el motivo por el que no vale. Argumentos: `int`,
/// `u64`, `float`, `bool`, `ptr`, `Option<ptr>`; retorno: esos mismos o
/// unit (un `Option<ptr>` devuelto como `None` es NULL). Hasta 6 enteros/punteros y 4 flotantes: lo que lee un trampolín.
pub fn callback_sig(params: &[crate::ast::Type], ret: &crate::ast::Type) -> Result<CallbackSig, String> {
    let mut kinds = Vec::with_capacity(params.len());
    for p in params {
        match ckind(p) {
            Some(k @ (CKind::Int | CKind::U64 | CKind::Float | CKind::Bool | CKind::Ptr | CKind::OptPtr)) => kinds.push(k),
            _ => return Err(format!("a callback parameter of type {p} is not supported (int, u64, float, bool, ptr, Option<ptr>)")),
        }
    }
    let floats = kinds.iter().filter(|k| **k == CKind::Float).count();
    if floats > crate::ffi::callback_pool::MAX_FLOAT_ARGS || kinds.len() - floats > crate::ffi::callback_pool::MAX_INT_ARGS {
        return Err(format!(
            "a callback takes at most {} integer/pointer parameters and {} float parameters",
            crate::ffi::callback_pool::MAX_INT_ARGS,
            crate::ffi::callback_pool::MAX_FLOAT_ARGS
        ));
    }
    let ret = match ret_ckind(ret) {
        Some(k @ (CKind::Int | CKind::U64 | CKind::Float | CKind::Bool | CKind::Ptr | CKind::OptPtr | CKind::Unit)) => k,
        _ => return Err(format!("a callback returning {ret} is not supported (int, u64, float, bool, ptr, Option<ptr>, unit)")),
    };
    Ok(CallbackSig { params: kinds, ret })
}

/// Los argumentos de una invocación, ya interpretados. En la pila: un callback se llama muchas
/// veces (el comparador de `qsort`), y no debe alojar por llamada.
pub struct CallbackArgs {
    items: [CallbackArg; callback_pool::MAX_INT_ARGS + callback_pool::MAX_FLOAT_ARGS],
    len: usize,
}

impl CallbackArgs {
    pub fn as_slice(&self) -> &[CallbackArg] {
        &self.items[..self.len]
    }
}

/// Interpreta los registros que C pasó según la firma: cada argumento sale de su banco, en orden.
/// De un `int` de C solo valen los 32 bits bajos (se extiende el signo); de un `bool`, los 8.
pub fn callback_args(sig: &CallbackSig, regs: &callback_pool::Regs) -> CallbackArgs {
    let mut out = CallbackArgs { items: [CallbackArg::Int(0); callback_pool::MAX_INT_ARGS + callback_pool::MAX_FLOAT_ARGS], len: sig.params.len() };
    let (mut i, mut f) = (0, 0);
    for (slot, k) in out.items.iter_mut().zip(&sig.params) {
        *slot = if *k == CKind::Float {
            f += 1;
            CallbackArg::Float(regs.floats[f - 1])
        } else {
            i += 1;
            let reg = regs.ints[i - 1];
            match k {
                CKind::Int => CallbackArg::Int(reg as i32 as i64),
                CKind::U64 => CallbackArg::U64(reg as u64),
                CKind::Bool => CallbackArg::Bool(reg as u8 != 0),
                CKind::OptPtr => CallbackArg::OptPtr(if reg == 0 { None } else { Some(reg) }),
                _ => CallbackArg::Ptr(reg),
            }
        };
    }
    out
}

/// Los bits que el trampolín devuelve a C (registro entero, o `f64::to_bits`).
pub fn callback_ret_bits(ret: CallbackRet) -> u64 {
    match ret {
        CallbackRet::Int(n) => n as u64,
        CallbackRet::Float(x) => x.to_bits(),
        CallbackRet::Unit => 0,
    }
}

thread_local! {
    // El primer error de ejecución dentro de un callback: no puede cruzar los marcos de C, así
    // que se guarda aquí, el trampolín devuelve cero y la llamada `extern` exterior lo relanza.
    static CALLBACK_ERROR: std::cell::RefCell<Option<crate::runtime::RuntimeError>> = const { std::cell::RefCell::new(None) };
    // Cuántos callbacks hay en curso en este hilo. Solo lo lleva el intérprete, que no tiene
    // otra marca (la VM usa `Fiber.floor`; el nativo, un bit de `CURRENT`).
    static CALLBACK_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    // La dirección del motor (VM o intérprete) que hizo la llamada `extern` en curso en este
    // hilo: de ahí la recupera el trampolín para volver a entrar.
    static ENGINE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Guarda el error de un callback (solo el primero) para la llamada `extern` que lo recibió.
/// Entero: con la posición y la traza de DONDE falló, que es lo que el usuario necesita ver.
pub fn set_callback_error(err: crate::runtime::RuntimeError) {
    CALLBACK_ERROR.with(|e| {
        e.borrow_mut().get_or_insert(err);
    });
}

/// Abre el ámbito de errores de UNA llamada `extern` con callbacks: aparta el error pendiente de
/// una llamada exterior (esta puede estar corriendo dentro de un callback de aquella, que ya
/// falló en una invocación anterior) y lo devuelve para `end_callback_errors`.
pub fn begin_callback_errors() -> Option<crate::runtime::RuntimeError> {
    CALLBACK_ERROR.with(|e| e.borrow_mut().take())
}

/// Cierra el ámbito: devuelve el error de los callbacks de ESTA llamada, si lo hubo, y repone el
/// de la exterior para que lo relance ella al volver.
pub fn end_callback_errors(outer: Option<crate::runtime::RuntimeError>) -> Option<crate::runtime::RuntimeError> {
    CALLBACK_ERROR.with(|e| std::mem::replace(&mut *e.borrow_mut(), outer))
}

/// Publica la dirección del motor para los callbacks de la llamada `extern` que va a hacerse, y
/// devuelve la anterior (una llamada anidada la repone al volver). El motor la toma JUSTO antes
/// de `call` y no vuelve a usar su `&mut self` hasta que C retorna: así el `&mut` que el
/// trampolín reconstruye desde esta dirección es el único en uso mientras corre el callback.
pub fn set_engine(addr: usize) -> usize {
    ENGINE.with(|e| e.replace(addr))
}

/// La dirección del motor de la llamada `extern` en curso (0 si no hay ninguna).
pub fn engine() -> usize {
    ENGINE.with(|e| e.get())
}

/// ¿Hay un callback de la FFI en curso en este hilo? (Solo lo marca el intérprete.)
pub fn in_callback() -> bool {
    CALLBACK_DEPTH.with(|d| d.get() > 0)
}

/// Marca la entrada a un callback hasta que se suelta el valor devuelto.
pub fn enter_callback() -> CallbackGuard {
    CALLBACK_DEPTH.with(|d| d.set(d.get() + 1));
    CallbackGuard
}

pub struct CallbackGuard;

impl Drop for CallbackGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// El mensaje del error de ejecución al intentar aparcar la fibra dentro de un callback.
pub const BLOCKING_IN_CALLBACK: &str = callback_pool::WAIT_MESSAGE;

/// Instala el trampolín de un callback: `handler` recibe los argumentos ya interpretados y
/// devuelve el valor para C. En Windows x64 un callback con `float` no es alcanzable (los
/// argumentos comparten posición entre bancos de registros).
pub fn install_callback(
    sig: &CallbackSig,
    handler: impl Fn(&[CallbackArg]) -> CallbackRet + 'static,
) -> Result<crate::ffi::callback_pool::Callback, String> {
    if cfg!(all(windows, target_arch = "x86_64")) && sig.params.contains(&CKind::Float) {
        return Err(callback_pool::WINDOWS_FLOAT_MESSAGE.into());
    }
    let owned = sig.clone();
    crate::ffi::callback_pool::install(
        sig.ret == CKind::Float,
        std::rc::Rc::new(move |regs: &crate::ffi::callback_pool::Regs| {
            // La llamada `extern` ya falló (un callback suyo dio error): C puede seguir llamando
            // hasta que su función retorne, pero no se ejecuta más raylang; recibe ceros.
            if CALLBACK_ERROR.with(|e| e.borrow().is_some()) {
                return 0;
            }
            callback_ret_bits(handler(callback_args(&owned, regs).as_slice()))
        }),
    )
}

/// Descriptor de una función externa listo para llamar: qué librería, qué símbolo, y las clases de
/// sus argumentos y su retorno (para el molde de transmutación y la conversión de valores). Lo produce
/// el checker desde el `ExternFn` del AST y lo consultan ambos motores.
#[derive(Debug, Clone)]
pub struct ExternDesc {
    pub name: String,
    pub lib: String,
    pub arg_kinds: Vec<CKind>,
    pub ret_kind: CKind,
    /// Declarada en un bloque `extern "lib" blocking { … }`: la llamada es bloqueante de verdad.
    /// Solo scheduling (el backend nativo con fibras la descarga a un pool); los valores no cambian.
    pub blocking: bool,
    /// La firma de cada parámetro callback (`None` en los demás), en paralelo con `arg_kinds`.
    pub callbacks: Vec<Option<CallbackSig>>,
}

impl ExternDesc {
    /// ¿Algún parámetro es un callback? Las `extern` que no (casi todas) no pagan nada por ellos.
    pub fn has_callbacks(&self) -> bool {
        self.callbacks.iter().any(|c| c.is_some())
    }
}

/// Clasifica un tipo de raylang para la frontera FFI (M41.1: solo primitivos). `None` si el tipo no
/// es marshalable (arreglos, structs, `bytes`, `string`, … llegan en fases posteriores). Compartido
/// por el checker (validación) y por los motores (construcción del descriptor de llamada).
pub fn ckind(ty: &crate::ast::Type) -> Option<CKind> {
    use crate::ast::Type;
    match ty {
        Type::Int => Some(CKind::Int),
        Type::UInt(64) => Some(CKind::U64),
        Type::Float => Some(CKind::Float),
        Type::Bool => Some(CKind::Bool),
        Type::Unit => Some(CKind::Unit),
        Type::String => Some(CKind::Str),
        Type::Bytes => Some(CKind::Bytes),
        Type::Ptr => Some(CKind::Ptr),
        // IDEAS §131: un parámetro de tipo función es un callback (solo como argumento de la
        // `extern`; dentro de la firma de otro callback no vale: `callback_sig` lo rechaza).
        Type::Fn(params, ret) if callback_sig(params, ret).is_ok() => Some(CKind::Callback),
        // rayserial #394: `Option<ptr>` como ARGUMENTO: `None` viaja como NULL.
        Type::Struct(n, args) | Type::Enum(n, args) if n == "Option" && args.len() == 1 && args[0] == Type::Ptr => {
            Some(CKind::OptPtr)
        }
        _ => None,
    }
}

/// rayserial #394: el puntero `n` octetos más allá de `addr` (`std/ffi.offset`). NULL no se
/// desplaza: así un programa sin `extern` no puede fabricar una dirección.
pub fn offset_ptr(addr: i64, n: i64) -> Result<i64, String> {
    if addr == 0 {
        return Err("ffi.offset: the pointer is NULL".into());
    }
    Ok(addr.wrapping_add(n))
}

/// rayserial #394: copia `n` octetos desde la dirección `addr` (`std/ffi.read`). La dirección se
/// CONFÍA, como la firma de una extern: solo se rechazan NULL y una longitud negativa.
pub fn read_ptr(addr: i64, n: i64) -> Result<Vec<u8>, String> {
    if n < 0 {
        return Err("ffi.read: the length cannot be negative".into());
    }
    if n == 0 {
        return Ok(Vec::new());
    }
    if addr == 0 {
        return Err("ffi.read: the pointer is NULL".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    // SAFETY: contrato del llamador (frontera FFI): `addr` apunta a `n` octetos legibles.
    unsafe {
        Ok(std::slice::from_raw_parts(addr as usize as *const u8, n as usize).to_vec())
    }
    #[cfg(target_arch = "wasm32")]
    Err("ffi.read is not available in the web playground".into())
}

/// Clasifica el tipo de **retorno** de una extern fn. Admite los primitivos (`int/float/bool/unit`) y,
/// para un `char*` de retorno, `Option<bytes>` (→ `OptBytes`) y `Option<string>` (→ `OptStr`, azúcar con
/// validación UTF-8). Un `string`/`bytes` **pelado** de retorno NO se admite: un `char*` puede ser NULL y
/// raylang no tiene `null`, así que la ausencia se modela con `Option`. Acepta el tipo tanto en forma
/// cruda del parser (`Struct("Option", …)`) como resuelta por el checker (`Enum("Option", …)`).
pub fn ret_ckind(ty: &crate::ast::Type) -> Option<CKind> {
    use crate::ast::Type;
    match ty {
        Type::Int => Some(CKind::Int),
        Type::UInt(64) => Some(CKind::U64),
        Type::Float => Some(CKind::Float),
        Type::Bool => Some(CKind::Bool),
        Type::Unit => Some(CKind::Unit),
        Type::Ptr => Some(CKind::Ptr),
        // `-> unit` ESCRITO llega del parser como `Struct("unit", [])` (no hay token de tipo); los
        // motores llaman `desc_of` sobre el AST crudo, así que se acepta aquí igual que el `Option`
        // crudo de abajo (el checker ya lo resolvió a `Type::Unit` para la firma).
        Type::Struct(n, args) if n == "unit" && args.is_empty() => Some(CKind::Unit),
        Type::Struct(n, args) | Type::Enum(n, args) if n == "Option" && args.len() == 1 => {
            match &args[0] {
                Type::Bytes => Some(CKind::OptBytes),
                Type::String => Some(CKind::OptStr),
                Type::Ptr => Some(CKind::OptPtr),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Construye el descriptor de llamada de una función externa desde su AST. `None` si algún tipo no es
/// marshalable (el checker ya lo rechaza; los motores lo usan sobre externs ya validadas).
pub fn desc_of(ext: &crate::ast::ExternFn) -> Option<ExternDesc> {
    let arg_kinds: Option<Vec<CKind>> = ext.params.iter().map(|p| ckind(&p.ty)).collect();
    Some(ExternDesc {
        name: ext.symbol.clone(),
        lib: platform_lib(ext).to_string(),
        arg_kinds: arg_kinds?,
        ret_kind: ret_ckind(&ext.return_type)?,
        blocking: ext.blocking,
        callbacks: ext
            .params
            .iter()
            .map(|p| match &p.ty {
                crate::ast::Type::Fn(params, ret) => callback_sig(params, ret).ok(),
                _ => None,
            })
            .collect(),
    })
}

/// M417 (rayffi #215): la librería que toca en ESTE sistema — la entrada de `platform()` en los
/// nombres por plataforma del bloque (`extern "z" windows "zlib1"`) o, sin ella, el nombre general.
pub fn platform_lib(ext: &crate::ast::ExternFn) -> &str {
    let os = std::env::consts::OS;
    ext.libs.iter().find(|(o, _)| o == os).map(|(_, l)| l.as_str()).unwrap_or(ext.lib.as_str())
}

/// M417 (rayffi #215, `ffi.library_available`): ¿se puede cargar la librería `lib` en este
/// sistema? Prueba los mismos nombres de archivo que una `extern fn` (`lib<x>.dylib`/`.so`/`.dll`…),
/// sin caer al handle del proceso — salvo para `c`/`m`, que siempre están. Antes la única forma de
/// saberlo era llamar y recibir un pánico que hablaba del símbolo, no de la librería.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
pub fn library_available(lib: &str) -> bool {
    if lib == "c" || lib == "m" {
        return true;
    }
    // ray-daw #514: la MISMA búsqueda que el `extern`, en su orden: las carpetas `[native]
    // link_dirs` del proyecto y después los nombres del sistema.
    {
        let mut map = handles().lock().unwrap();
        if map.contains_key(lib) {
            // Un nombre que ya cayó al handle del proceso no es un archivo que se pudo cargar.
            return !fallbacks().lock().unwrap().contains(lib);
        }
        // Una librería del PROYECTO se queda cargada: es la que el programa va a llamar, y
        // soltarla correría su inicializador dos veces y descargaría una imagen a la que un hilo
        // o un callback suyo pueden seguir apuntando.
        if let Some(l) = load_project_lib(lib) {
            map.insert(lib.to_string(), Box::leak(Box::new(l)));
            return true;
        }
    }
    // Una del SISTEMA se abre y se suelta, como siempre (M417): preguntar por una librería que
    // luego no se usa no la deja mapeada ni, en Windows, con su archivo en uso.
    load_system_lib(lib).is_some()
}
#[cfg(any(not(feature = "ffi"), target_arch = "wasm32"))]
pub fn library_available(_lib: &str) -> bool {
    false
}

/// Un argumento en la frontera FFI. Los primitivos van por valor; `Str`/`Bytes` se toman **prestados**
/// del `Value`/`HeapValue` del motor (viven durante la llamada) y `ffi::call` los materializa a un
/// puntero C (una `CString` NUL-terminada para `Str`; el buffer crudo para `Bytes`).
#[derive(Debug, Clone, Copy)]
pub enum FfiVal<'a> {
    Int(i64),
    Float(f64),
    Str(&'a str),
    Bytes(&'a [u8]),
}

/// El resultado de una llamada FFI: un `FfiVal`, o `Unit` (void). El motor lo convierte al `Value`
/// que corresponda según `ret_kind` (un `i64` se vuelve `bool` si el retorno declarado era `bool`).
#[derive(Debug, Clone)]
pub enum FfiRet {
    Int(i64),
    Float(f64),
    Unit,
    /// Retorno `char*` (M41.3): los bytes copiados hasta el NUL, o `None` si el puntero era NULL. El
    /// motor lo envuelve en `Option<bytes>` o (validando UTF-8) `Option<string>`.
    OptBytes(Option<Vec<u8>>),
    /// Retorno `ptr` (M41.4b): la dirección opaca (no-NULL, por contrato).
    Ptr(i64),
    /// Retorno `Option<ptr>` (M41.4b): la dirección, o `None` si era NULL.
    OptPtr(Option<i64>),
}

// El molde de un **argumento** a efectos de la ABI: banco de registros enteros (`I`) o de flotantes
// (`F`). Aquí NO importa la anchura: la ABI pasa cada argumento entero por un registro y el callee lee
// los bits que necesite de los bajos, así que un `int` (32), un `u64`/puntero (64) y un `bool` van todos
// por el mismo molde `i64`. Por eso el catálogo de firmas no explota con la anchura (solo el retorno la
// distingue).
// M44a: los moldes de ABI y su uso viven solo en `call` (cfg(not wasm)) → gateados para no dar código
// muerto en el build del playground.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArgMold {
    I,
    F,
}

// El molde del **retorno**: aquí SÍ importa la anchura, porque leemos el registro de retorno con un
// tipo concreto. `I32` (C `int`, se extiende el signo a 64), `I64` (C `long`/`size_t`/puntero), `F`.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RetMold {
    I32,
    I64,
    F,
}

#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn arg_mold(k: CKind) -> ArgMold {
    match k {
        CKind::Float => ArgMold::F,
        _ => ArgMold::I,
    }
}

#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn ret_mold(k: CKind) -> RetMold {
    match k {
        CKind::Float => RetMold::F,
        // C `int` (32 bits): Bool también (un `bool` de C es int-sized).
        CKind::Int | CKind::Bool => RetMold::I32,
        // 64 bits: `u64`/`long`/`size_t`, los punteros de retorno (`char*`, `ptr`, y sus `Option`).
        CKind::U64 | CKind::OptBytes | CKind::OptStr | CKind::Ptr | CKind::OptPtr => RetMold::I64,
        // `void`: el valor no se lee; la anchura da igual.
        CKind::Unit | CKind::Str | CKind::Bytes | CKind::Callback => RetMold::I64,
    }
}

/// Interpreta el valor de retorno (ya un `i64`: extendido de 32 bits si el molde era `I32`, o directo si
/// `I64`) según el `ret_kind`: `Unit` es `void`; `OptBytes`/`OptStr` tratan el `i64` como `char*` (0 =
/// NULL → `None`; si no, **copian** los bytes hasta el NUL, sin liberar); el resto es un entero (el motor
/// decide `int` vs `u64`). La validación UTF-8 de `OptStr` la hace el motor.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn int_return(desc: &ExternDesc, raw: i64) -> FfiRet {
    match desc.ret_kind {
        CKind::Unit => FfiRet::Unit,
        CKind::OptBytes | CKind::OptStr => {
            if raw == 0 {
                FfiRet::OptBytes(None)
            } else {
                // SAFETY: el contrato de la extern fn dice que devuelve un `char*` válido NUL-terminado.
                let bytes = unsafe { std::ffi::CStr::from_ptr(raw as *const c_char) }.to_bytes().to_vec();
                FfiRet::OptBytes(Some(bytes))
            }
        }
        // Puntero opaco: NO se desreferencia; solo se transporta la dirección (M41.4b).
        CKind::Ptr => FfiRet::Ptr(raw),
        CKind::OptPtr => FfiRet::OptPtr(if raw == 0 { None } else { Some(raw) }),
        _ => FfiRet::Int(raw),
    }
}

// Caché de librerías abiertas (por nombre corto). `libloading::Library` es Send+Sync; NUNCA se
// dropea (fuga deliberada: las librerías —y los punteros a sus símbolos, que la VM puede retener—
// viven toda la ejecución).
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn handles() -> &'static Mutex<HashMap<String, &'static libloading::Library>> {
    static HANDLES: std::sync::OnceLock<Mutex<HashMap<String, &'static libloading::Library>>> =
        std::sync::OnceLock::new();
    HANDLES.get_or_init(|| Mutex::new(HashMap::new()))
}

// M417: las librerías que NO se encontraron como archivo y cayeron al handle del proceso (libc y
// libm viven ahí a propósito; cualquier otra es, casi seguro, una librería ausente — y el error
// de un símbolo que no aparece debe decirlo).
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn fallbacks() -> &'static Mutex<std::collections::HashSet<String>> {
    static FALLBACKS: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    FALLBACKS.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

// Nombres de archivo candidatos para una librería corta, según la plataforma.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn lib_filenames(short: &str) -> Vec<String> {
    if cfg!(target_os = "macos") {
        vec![format!("lib{short}.dylib"), format!("{short}.dylib"), short.to_string()]
    } else if cfg!(target_os = "windows") {
        // No hay libc/libm como archivos: los símbolos de la CRT (strlen, sqrt, abs…) viven en
        // ucrtbase.dll (Windows 10+) o msvcrt.dll. El handle del propio proceso NO los expone —
        // la CRT va enlazada estáticamente en el binario de release (M165: el oráculo FFI en CI).
        if short == "c" || short == "m" {
            return vec!["ucrtbase.dll".to_string(), "msvcrt.dll".to_string()];
        }
        vec![format!("{short}.dll"), format!("lib{short}.dll"), short.to_string()]
    } else {
        vec![format!("lib{short}.so"), format!("lib{short}.so.6"), short.to_string()]
    }
}

// La librería que representa el PROPIO proceso (símbolos ya enlazados: libc/libm). Es el fallback
// cuando el nombre corto no resuelve a un archivo.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn this_process() -> Result<libloading::Library, String> {
    #[cfg(unix)]
    {
        Ok(libloading::os::unix::Library::this().into())
    }
    #[cfg(windows)]
    {
        libloading::os::windows::Library::this().map(Into::into).map_err(|e| e.to_string())
    }
}

/// El directorio del proyecto que resolvió el CLI (M366), cuando no es el directorio actual: lo
/// usa el cargador para encontrar `[native] link_dirs`. Solo vale la primera llamada.
pub fn set_project_dir(dir: std::path::PathBuf) {
    let _ = PROJECT_DIR.set(dir);
}
static PROJECT_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

// Las carpetas `[native] link_dirs` del proyecto (el que adoptó el CLI o, si no, el del directorio
// actual: el `ray.toml` más cercano hacia arriba), absolutas. Se leen una vez; vacío si no hay
// proyecto o no declara ninguna.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn project_link_dirs() -> &'static [std::path::PathBuf] {
    static DIRS: std::sync::OnceLock<Vec<std::path::PathBuf>> = std::sync::OnceLock::new();
    DIRS.get_or_init(|| {
        // El proyecto que adoptó el CLI (`ray run tools/src/main.ray` desde un directorio sin
        // `ray.toml`) manda sobre el directorio actual: el mismo que ve `ray build --native`.
        let Some(start) = PROJECT_DIR.get().cloned().or_else(|| std::env::current_dir().ok()) else { return Vec::new() };
        let Some(root) = crate::manifest::Manifest::find(&start).and_then(|toml| toml.parent().map(std::path::Path::to_path_buf)) else {
            return Vec::new();
        };
        match crate::manifest::Manifest::load(&root) {
            Ok(Some(m)) => m.native_link_dirs.iter().map(|d| m.root.join(d)).collect(),
            _ => Vec::new(),
        }
    })
}

// Las dos mitades de la búsqueda de una librería como ARCHIVO, que comparten `open_lib` y
// `library_available` (ray-daw #514: eran dos búsquedas y se desviaron). Primero las carpetas
// `[native] link_dirs` del proyecto (ray-daw #478: una librería propia, compilada junto a la
// app; `ray run` la encuentra sin `DYLD_LIBRARY_PATH`/`LD_LIBRARY_PATH`)…
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn load_project_lib(lib: &str) -> Option<libloading::Library> {
    let names = lib_filenames(lib);
    project_link_dirs()
        .iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .filter(|file| file.is_file())
        // SAFETY: cargar una librería puede ejecutar sus inicializadores; es el contrato del FFI
        // (declarar la extern fn, o preguntar por su librería, es el acto consciente de abrir la
        // puerta).
        .find_map(|file| unsafe { libloading::Library::new(&file) }.ok())
}

// … y después los nombres de plataforma, que resuelve el sistema.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn load_system_lib(lib: &str) -> Option<libloading::Library> {
    // SAFETY: el mismo contrato que `load_project_lib`.
    lib_filenames(lib).iter().find_map(|name| unsafe { libloading::Library::new(name) }.ok())
}

// Abre (o recupera de caché) el handle de la librería `lib`. Prueba los nombres de plataforma y, si
// ninguno resuelve, cae al **handle global** del proceso (`dlopen(NULL)`), donde están libc/libm.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn open_lib(lib: &str) -> Result<&'static libloading::Library, String> {
    let mut map = handles().lock().unwrap();
    if let Some(l) = map.get(lib) {
        return Ok(l);
    }
    let l = match load_project_lib(lib).or_else(|| load_system_lib(lib)) {
        Some(l) => l,
        // Handle global del proceso: símbolos ya cargados (libc/libm que enlaza el propio binario).
        None => {
            fallbacks().lock().unwrap().insert(lib.to_string());
            this_process().map_err(|e| format!("could not load library '{lib}': {e}"))?
        }
    };
    // La librería vive para siempre (los punteros a símbolos que retiene la VM lo exigen).
    let l: &'static libloading::Library = Box::leak(Box::new(l));
    map.insert(lib.to_string(), l);
    Ok(l)
}

// Resuelve el puntero de un símbolo en una librería.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
fn resolve_symbol(lib: &str, symbol: &str) -> Result<*mut c_void, String> {
    let library = open_lib(lib)?;
    // SAFETY: pedimos el símbolo como puntero crudo y lo interpretará el catálogo de moldes según la
    // firma DECLARADA — el mismo contrato de confianza de siempre. La librería es 'static (leak).
    let sym: libloading::Symbol<'static, *mut c_void> = unsafe {
        library.get(symbol.as_bytes()).map_err(|e| {
            // M417 (rayffi #215): si la librería no se encontró como archivo, el problema es ella,
            // no el símbolo — se dice qué nombres se probaron.
            if lib != "c" && lib != "m" && fallbacks().lock().unwrap().contains(lib) {
                format!(
                    "library '{lib}' not found (tried {}); symbol '{symbol}' is not in the process either: {e}",
                    lib_filenames(lib).join(", ")
                )
            } else {
                format!("symbol '{symbol}' not found in library '{lib}': {e}")
            }
        })?
    };
    Ok(*sym)
}

/// Llama a la función externa descrita por `desc` con `args` (ya convertidos por el motor). Resuelve
/// el símbolo, transmuta el puntero al molde de la firma y ejecuta la llamada C. `Err` si la librería/
/// símbolo no resuelve o la firma no está en el catálogo soportado.
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
pub fn call(desc: &ExternDesc, args: &[FfiVal]) -> Result<FfiRet, String> {
    let sym = resolve_symbol(&desc.lib, &desc.name)?;
    let molds: Vec<ArgMold> = desc.arg_kinds.iter().map(|&k| arg_mold(k)).collect();

    // Materializar cada argumento a su valor de registro (i64 para int/bool/puntero, f64 para float).
    // Las `CString` de los argumentos `string` se **retienen vivas** en `keep` hasta el final de la
    // llamada (la función C recibe su puntero). Los `bytes` se pasan por el puntero del slice prestado.
    enum Reg {
        I(i64),
        F(f64),
    }
    let mut keep: Vec<std::ffi::CString> = Vec::new();
    let mut regs: Vec<Reg> = Vec::with_capacity(args.len());
    for a in args {
        regs.push(match a {
            FfiVal::Int(v) => Reg::I(*v),
            FfiVal::Float(v) => Reg::F(*v),
            FfiVal::Str(s) => {
                let cs = std::ffi::CString::new(*s)
                    .map_err(|_| format!("the string argument of '{}' contains an interior NUL", desc.name))?;
                let ptr = cs.as_ptr() as i64;
                keep.push(cs);
                Reg::I(ptr)
            }
            FfiVal::Bytes(b) => Reg::I(b.as_ptr() as i64),
        });
    }
    // Lectores en ORDEN de los registros materializados: los argumentos de una llamada Rust se
    // evalúan izquierda→derecha, así que `next_i`/`next_f` consumen `regs` posicionalmente sin que
    // la macro necesite aritmética de índices.
    fn next_i(it: &mut std::slice::Iter<Reg>) -> i64 {
        match it.next().expect("catalog and regs agree in arity") { Reg::I(v) => *v, Reg::F(v) => *v as i64 }
    }
    fn next_f(it: &mut std::slice::Iter<Reg>) -> f64 {
        match it.next().expect("catalog and regs agree in arity") { Reg::F(v) => *v, Reg::I(v) => *v as f64 }
    }

    // El tipo Rust de un molde de argumento.
    macro_rules! mold_ty { (I) => { i64 }; (F) => { f64 }; }
    // El valor de un molde: consume el siguiente registro (en orden).
    macro_rules! mold_val { (I, $it:ident) => { next_i(&mut $it) }; (F, $it:ident) => { next_f(&mut $it) }; }

    // Llama con UNA combinación concreta de moldes: transmuta el puntero al tipo `extern "C"
    // fn(...)` con la anchura de **retorno** correcta (i32→signo-extendido, i64, o f64) y llama;
    // `int_return` interpreta el i64 resultante según `ret_kind`. `unsafe`: confiamos en que la
    // firma declarada casa con la función real (el contrato del FFI).
    macro_rules! call_combo {
        ($($m:ident)*) => {{
            match ret_mold(desc.ret_kind) {
                RetMold::I32 => {
                    let g: extern "C" fn($(mold_ty!($m)),*) -> i32 = unsafe { std::mem::transmute(sym) };
                    let mut it = regs.iter(); let _ = &mut it;
                    int_return(desc, g($(mold_val!($m, it)),*) as i64)
                }
                RetMold::I64 => {
                    let g: extern "C" fn($(mold_ty!($m)),*) -> i64 = unsafe { std::mem::transmute(sym) };
                    let mut it = regs.iter(); let _ = &mut it;
                    int_return(desc, g($(mold_val!($m, it)),*))
                }
                RetMold::F => {
                    let g: extern "C" fn($(mold_ty!($m)),*) -> f64 = unsafe { std::mem::transmute(sym) };
                    let mut it = regs.iter(); let _ = &mut it;
                    FfiRet::Float(g($(mold_val!($m, it)),*))
                }
            }
        }};
    }

    // El catálogo COMPLETO hasta MAX_ARITY, generado por recursión: cada nodo del árbol binario de
    // moldes (extender con `I` o con `F`) es una firma; la lista de unidades `()` es la profundidad
    // restante (macro_rules no hace aritmética). 2^(n+1)−1 = 127 firmas con MAX_ARITY = 6.
    // Antes (M41→jul 2026) era un match escrito a mano hasta aridad 3, y un extern legítimo de 4+
    // argumentos compilaba en el nativo pero caía aquí en "not supported" — la paridad la cierra
    // este catálogo + el límite del checker (los DOS leen MAX_ARITY).
    macro_rules! catalog {
        // Caso base (sin profundidad restante): prueba esta combinación exacta.
        ([$($done:ident)*] []) => {
            {
                let want: &[ArgMold] = &[$(ArgMold::$done),*];
                if molds.as_slice() == want {
                    return Ok(call_combo!($($done)*));
                }
            }
        };
        // Paso: prueba la combinación con la longitud actual y extiende un nivel con I y con F.
        ([$($done:ident)*] [$_depth:tt $($rest:tt)*]) => {
            catalog!([$($done)*] []);
            catalog!([$($done)* I] [$($rest)*]);
            catalog!([$($done)* F] [$($rest)*]);
        };
    }
    catalog!([] [() () () () () ()]); // 6 unidades = MAX_ARITY (mantener en tándem)

    // Solo alcanzable por encima de MAX_ARITY (el checker ya lo rechaza; defensa en profundidad).
    Err(format!(
        "the signature of '{}' is not in the supported FFI catalog (int/u64/float/bool/pointer, arity 0..={})",
        desc.name, MAX_ARITY
    ))
}

/// M44a/M89.3: sin carga dinámica de librerías — en el playground web (wasm) o en un binario slim
/// (sin la feature `ffi`). Un `extern fn` chequea igual (su descriptor es puro), pero llamarlo da
/// un error de ejecución con el motivo. La propiedad del slim: este binario NO puede cargar código
/// nativo, verificable en compilación.
#[cfg(any(not(feature = "ffi"), target_arch = "wasm32"))]
pub fn call(desc: &ExternDesc, _args: &[FfiVal]) -> Result<FfiRet, String> {
    if cfg!(target_arch = "wasm32") {
        Err(format!("FFI not available in the web playground (wasm): '{}'", desc.name))
    } else {
        Err(format!("this binary was built without FFI support (rebuild with the 'ffi' feature): '{}'", desc.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(name: &str, args: Vec<CKind>, ret: CKind) -> ExternDesc {
        ExternDesc { name: name.into(), lib: "m".into(), arg_kinds: args, ret_kind: ret, blocking: false, callbacks: Vec::new() }
    }

    #[test]
    fn calls_libm_sqrt() {
        let d = desc("sqrt", vec![CKind::Float], CKind::Float);
        match call(&d, &[FfiVal::Float(2.0)]).unwrap() {
            FfiRet::Float(v) => assert!((v - std::f64::consts::SQRT_2).abs() < 1e-12),
            other => panic!("expected float, {other:?}"),
        }
    }

    #[test]
    fn llama_a_pow_arity_2() {
        let d = desc("pow", vec![CKind::Float, CKind::Float], CKind::Float);
        match call(&d, &[FfiVal::Float(2.0), FfiVal::Float(10.0)]).unwrap() {
            FfiRet::Float(v) => assert!((v - 1024.0).abs() < 1e-9),
            other => panic!("expected float, {other:?}"),
        }
    }

    // Truco de los tests de aridad alta: en SysV/AAPCS64 los argumentos van por registros y un
    // callee que declara menos simplemente NO LEE los sobrantes — llamar a `pow(x, y)` con moldes
    // de aridad 4..6 ejercita el despacho real de esas combinaciones (transmutación + paso por
    // los dos bancos de registros) con un resultado verificable.
    #[test]
    fn arity_4_mixed_molds_dispatch() {
        let d = desc("pow", vec![CKind::Float, CKind::Float, CKind::Int, CKind::Int], CKind::Float);
        match call(&d, &[FfiVal::Float(2.0), FfiVal::Float(10.0), FfiVal::Int(7), FfiVal::Int(9)]).unwrap() {
            FfiRet::Float(v) => assert!((v - 1024.0).abs() < 1e-9),
            other => panic!("expected float, {other:?}"),
        }
    }

    #[test]
    fn arity_6_all_int_molds_dispatch() {
        // `abs` lee solo el primer registro entero; los otros cinco moldes I van y se ignoran.
        let d = desc("abs", vec![CKind::Int; 6], CKind::Int);
        let args = [FfiVal::Int(-5), FfiVal::Int(1), FfiVal::Int(2), FfiVal::Int(3), FfiVal::Int(4), FfiVal::Int(5)];
        match call(&d, &args).unwrap() {
            FfiRet::Int(n) => assert_eq!(n, 5),
            other => panic!("expected int, {other:?}"),
        }
    }

    #[test]
    fn arity_above_max_is_a_catalog_error() {
        // Defensa en profundidad (el checker ya rechaza >MAX_ARITY en compilación).
        let d = desc("abs", vec![CKind::Int; MAX_ARITY + 1], CKind::Int);
        let args = vec![FfiVal::Int(1); MAX_ARITY + 1];
        let err = call(&d, &args).unwrap_err();
        assert!(err.contains("arity 0..=6"), "mensaje con el límite: {err}");
    }

    #[test]
    fn errno_reports_the_reason_of_the_last_failed_call() {
        // fopen de una ruta inexistente → NULL y errno = ENOENT (2 en Linux y macOS).
        let d = ExternDesc {
            name: "fopen".into(),
            lib: "c".into(),
            arg_kinds: vec![CKind::Str, CKind::Str],
            ret_kind: CKind::OptPtr,
            blocking: false,
            callbacks: Vec::new(),
        };
        match call(&d, &[FfiVal::Str("/nonexistent_ray_dir/nope.txt"), FfiVal::Str("r")]).unwrap() {
            FfiRet::OptPtr(None) => {}
            other => panic!("expected None, {other:?}"),
        }
        assert_eq!(errno(), 2, "ENOENT tras el fopen fallido");
    }

    #[test]
    fn nonexistent_symbol_is_an_error() {
        let d = desc("no_existe_este_simbolo_xyz", vec![], CKind::Int);
        assert!(call(&d, &[]).is_err());
    }

    #[test]
    fn strlen_marshala_string_a_char_ptr() {
        let d = ExternDesc { name: "strlen".into(), lib: "c".into(), arg_kinds: vec![CKind::Str], ret_kind: CKind::Int, blocking: false, callbacks: Vec::new() };
        match call(&d, &[FfiVal::Str("hello mundo")]).unwrap() {
            FfiRet::Int(n) => assert_eq!(n, 11),
            other => panic!("expected int, {other:?}"),
        }
    }

    #[test]
    fn strlen_marshals_nul_terminated_bytes() {
        let d = ExternDesc { name: "strlen".into(), lib: "c".into(), arg_kinds: vec![CKind::Bytes], ret_kind: CKind::Int, blocking: false, callbacks: Vec::new() };
        match call(&d, &[FfiVal::Bytes(b"abcde\x00")]).unwrap() {
            FfiRet::Int(n) => assert_eq!(n, 5),
            other => panic!("expected int, {other:?}"),
        }
    }

    #[test]
    fn strstr_returns_char_ptr_as_optbytes() {
        let d = ExternDesc { name: "strstr".into(), lib: "c".into(), arg_kinds: vec![CKind::Str, CKind::Str], ret_kind: CKind::OptBytes, blocking: false, callbacks: Vec::new() };
        // Encontrado → Some(bytes desde la coincidencia).
        match call(&d, &[FfiVal::Str("hello world"), FfiVal::Str("world")]).unwrap() {
            FfiRet::OptBytes(Some(b)) => assert_eq!(b, b"world"),
            other => panic!("expected Some, {other:?}"),
        }
        // No encontrado → NULL → None.
        match call(&d, &[FfiVal::Str("abc"), FfiVal::Str("z")]).unwrap() {
            FfiRet::OptBytes(None) => {}
            other => panic!("expected None, {other:?}"),
        }
    }

    #[test]
    fn strstr_returns_option_ptr() {
        // M41.4b: el mismo char* como puntero OPACO. No se desreferencia: solo Some(dirección≠0)/None.
        let d = ExternDesc { name: "strstr".into(), lib: "c".into(), arg_kinds: vec![CKind::Str, CKind::Str], ret_kind: CKind::OptPtr, blocking: false, callbacks: Vec::new() };
        match call(&d, &[FfiVal::Str("hello"), FfiVal::Str("ll")]).unwrap() {
            FfiRet::OptPtr(Some(p)) => assert_ne!(p, 0),
            other => panic!("expected Some, {other:?}"),
        }
        match call(&d, &[FfiVal::Str("hello"), FfiVal::Str("z")]).unwrap() {
            FfiRet::OptPtr(None) => {}
            other => panic!("expected None, {other:?}"),
        }
    }
}
