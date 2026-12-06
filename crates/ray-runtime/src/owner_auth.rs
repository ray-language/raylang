//! ray-giftcard #566: autenticar al DUEÑO del dispositivo con lo que el sistema tenga (Face ID,
//! Touch ID, el código o la contraseña), para `ui.authenticate` y `ui.authentication_kind`.
//!
//! Aquí vive solo macOS: `LAContext` de LocalAuthentication, por mensajes objc a mano como el
//! resto del runtime. iOS y Android lo hacen en su shell (`bundle_ios.rs`, `bundle_android.rs`),
//! que es quien tiene la Activity o el view controller; el reparto está en `ui::authenticate`.
//!
//! Lo que esto garantiza y lo que no (SECURITY.md): dice que quien tiene el dispositivo en la
//! mano es su dueño AHORA. No cifra ni protege ningún dato: lo que la app guarde sigue donde
//! estaba.

/// No hay forma de autenticar: ni biometría ni código o contraseña configurados.
pub const NO_WAY: &str = "ui: this device has no way to authenticate its owner (no passcode, password or biometrics set up)";

/// `LAPolicyDeviceOwnerAuthenticationWithBiometrics`.
#[cfg(target_os = "macos")]
const POLICY_BIOMETRICS: i64 = 1;
/// `LAPolicyDeviceOwnerAuthentication`: biometría y, si falla o no hay, el código o la contraseña.
#[cfg(target_os = "macos")]
const POLICY_OWNER: i64 = 2;

/// Lo que hace el sistema con el código de un `LAError`: `Some(false)` = el usuario no se
/// autenticó (canceló, o falló sus intentos); `None` = no se pudo ni preguntar. Los códigos son
/// los mismos en macOS e iOS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn outcome_of_error(code: i64) -> Option<bool> {
    match code {
        // AuthenticationFailed, UserCancel, UserFallback, SystemCancel, AppCancel.
        -1 | -2 | -3 | -4 | -9 => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
pub mod mac {
    use super::{NO_WAY, POLICY_BIOMETRICS, POLICY_OWNER};
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::{Condvar, Mutex};

    type Id = *mut c_void;
    type Sel = *mut c_void;

    #[repr(C)]
    struct BlockLiteral {
        isa: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: *const c_void,
        descriptor: *const BlockDescriptor,
    }
    #[repr(C)]
    struct BlockDescriptor {
        reserved: u64,
        size: u64,
    }
    // SAFETY: el bloque es global e inmutable: sin capturas, nada que compartir.
    unsafe impl Sync for BlockLiteral {}
    const BLOCK_IS_GLOBAL: i32 = 1 << 28;
    static BLOCK_DESCRIPTOR: BlockDescriptor = BlockDescriptor { reserved: 0, size: std::mem::size_of::<BlockLiteral>() as u64 };

    #[link(name = "objc")]
    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {
        fn objc_getClass(name: *const u8) -> Id;
        fn sel_registerName(name: *const u8) -> Sel;
        fn objc_msgSend();
        static _NSConcreteGlobalBlock: c_void;
        fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    }

    type MsgId = unsafe extern "C" fn(Id, Sel) -> Id;
    type MsgVoid = unsafe extern "C" fn(Id, Sel);
    type MsgI64 = unsafe extern "C" fn(Id, Sel) -> i64;
    type MsgCStr = unsafe extern "C" fn(Id, Sel) -> *const c_char;
    type MsgInitBytes = unsafe extern "C" fn(Id, Sel, *const u8, usize, u64) -> Id;
    type MsgCanEvaluate = unsafe extern "C" fn(Id, Sel, i64, *mut Id) -> u8;
    type MsgEvaluate = unsafe extern "C" fn(Id, Sel, i64, Id, *const BlockLiteral);

    fn msg_send() -> *const c_void {
        objc_msgSend as unsafe extern "C" fn() as *const c_void
    }
    fn sel(name: &[u8]) -> Sel {
        // SAFETY: literal NUL-terminado.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    /// Un `LAContext` nuevo (retenido: quien lo pide lo suelta), o `None` si el sistema no trae
    /// LocalAuthentication. El framework se carga al primer uso: el runtime no lo enlaza, para
    /// que un programa que nunca autentica no lo arrastre.
    fn new_context() -> Option<Id> {
        const RTLD_LAZY: i32 = 1;
        // SAFETY: literales NUL-terminados; mensajes estándar a una clase del sistema.
        unsafe {
            dlopen(c"/System/Library/Frameworks/LocalAuthentication.framework/LocalAuthentication".as_ptr(), RTLD_LAZY);
            let class = objc_getClass(b"LAContext\0".as_ptr());
            if class.is_null() {
                return None;
            }
            let send: MsgId = std::mem::transmute(msg_send());
            let context = send(send(class, sel(b"alloc\0")), sel(b"init\0"));
            (!context.is_null()).then_some(context)
        }
    }

    fn release(obj: Id) {
        // SAFETY: `obj` es un objeto retenido por este módulo.
        unsafe {
            let send: MsgVoid = std::mem::transmute(msg_send());
            send(obj, sel(b"release\0"));
        }
    }

    fn can_evaluate(context: Id, policy: i64) -> bool {
        // SAFETY: `canEvaluatePolicy:error:` con un puntero de salida nulo (permitido): aquí
        // solo importa el sí o el no, y así no se crea un NSError que nadie lee.
        unsafe {
            let send: MsgCanEvaluate = std::mem::transmute(msg_send());
            send(context, sel(b"canEvaluatePolicy:error:\0"), policy, std::ptr::null_mut()) != 0
        }
    }

    /// `None` si la política se puede evaluar; si no, el código y el texto del `NSError`.
    fn why_not(context: Id, policy: i64) -> Option<(i64, String)> {
        let mut error: Id = std::ptr::null_mut();
        // SAFETY: `canEvaluatePolicy:error:` escribe en `error` un NSError autoliberado (o lo
        // deja nulo); se lee enseguida, en este mismo hilo.
        unsafe {
            let send: MsgCanEvaluate = std::mem::transmute(msg_send());
            if send(context, sel(b"canEvaluatePolicy:error:\0"), policy, &mut error) != 0 {
                return None;
            }
            Some(error_details(error))
        }
    }

    /// El código y el texto de un `NSError` (0 y vacío si es nulo).
    ///
    /// # Safety
    /// `error` es nulo o un `NSError` vivo.
    unsafe fn error_details(error: Id) -> (i64, String) {
        if error.is_null() {
            return (0, String::new());
        }
        // SAFETY: (del llamador) un NSError vivo; el texto se copia.
        unsafe {
            let get_code: MsgI64 = std::mem::transmute(msg_send());
            let get_id: MsgId = std::mem::transmute(msg_send());
            let get_text: MsgCStr = std::mem::transmute(msg_send());
            let code = get_code(error, sel(b"code\0"));
            let mut description = String::new();
            let text = get_id(error, sel(b"localizedDescription\0"));
            if !text.is_null() {
                let utf8 = get_text(text, sel(b"UTF8String\0"));
                if !utf8.is_null() {
                    description = CStr::from_ptr(utf8).to_string_lossy().into_owned();
                }
            }
            (code, description)
        }
    }

    /// El `Err` de una autenticación que no se pudo ni intentar. «No hay código» y «no hay
    /// biometría» (sin código tampoco) son «no hay con qué»; lo demás (sin sesión gráfica, una
    /// política de la organización) se dice tal cual, para no mandar a nadie a configurar una
    /// contraseña que ya tiene.
    fn cannot_ask(code: i64, description: &str) -> String {
        match code {
            // PasscodeNotSet, BiometryNotAvailable, BiometryNotEnrolled.
            -5 | -6 | -7 => NO_WAY.to_string(),
            _ => format!("ui: the system could not authenticate the owner: {description} (LAError {code})"),
        }
    }

    /// "face" | "touch" | "passcode" | "none": con qué se autenticaría ahora.
    pub fn kind() -> &'static str {
        let Some(context) = new_context() else { return "none" };
        let kind = if can_evaluate(context, POLICY_BIOMETRICS) {
            // SAFETY: `biometryType` (NSInteger) solo vale tras `canEvaluatePolicy`, que ya se llamó.
            let biometry = unsafe {
                let send: MsgI64 = std::mem::transmute(msg_send());
                send(context, sel(b"biometryType\0"))
            };
            // LABiometryTypeTouchID = 1; FaceID = 2 (y lo que venga después, que también mira).
            if biometry == 1 { "touch" } else { "face" }
        } else if can_evaluate(context, POLICY_OWNER) {
            "passcode"
        } else {
            "none"
        };
        release(context);
        kind
    }

    /// La respuesta del sistema a la petición en curso: (autenticó, código de error, descripción).
    static ANSWER: Mutex<Option<(bool, i64, String)>> = Mutex::new(None);
    static ANSWERED: Condvar = Condvar::new();
    /// Una petición a la vez: la respuesta viaja por un único hueco.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// El bloque de respuesta de `evaluatePolicy:localizedReason:reply:` (`void (^)(BOOL,
    /// NSError *)`). El sistema lo llama en una cola suya.
    extern "C" fn reply(_block: *const BlockLiteral, success: u8, error: Id) {
        // SAFETY: `error` es nulo o un NSError vivo durante la llamada.
        let (code, description) = if success == 0 { unsafe { error_details(error) } } else { (0, String::new()) };
        *ANSWER.lock().unwrap() = Some((success != 0, code, description));
        ANSWERED.notify_all();
    }

    static REPLY_BLOCK: BlockLiteral = BlockLiteral {
        // SAFETY: la dirección de un símbolo del runtime de bloques, válida todo el proceso.
        isa: unsafe { &_NSConcreteGlobalBlock as *const c_void },
        flags: BLOCK_IS_GLOBAL,
        reserved: 0,
        invoke: reply as extern "C" fn(*const BlockLiteral, u8, Id) as *const c_void,
        descriptor: &BLOCK_DESCRIPTOR,
    };

    /// Pide al dueño que se autentique, con `reason` en el diálogo del sistema. Espera lo que
    /// el usuario tarde. `Ok(true)` si se autenticó, `Ok(false)` si canceló o falló, `Err` si no
    /// se pudo preguntar.
    pub fn authenticate(reason: &str) -> Result<bool, String> {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        let Some(context) = new_context() else { return Err(NO_WAY.to_string()) };
        if let Some((code, description)) = why_not(context, POLICY_OWNER) {
            release(context);
            return Err(cannot_ask(code, &description));
        }
        *ANSWER.lock().unwrap() = None;
        // SAFETY: un NSString propio (se suelta tras la llamada: el sistema copia el texto) y un
        // bloque global sin capturas; el contexto sigue retenido hasta que llega la respuesta.
        unsafe {
            const NS_UTF8: u64 = 4;
            let alloc: MsgId = std::mem::transmute(msg_send());
            let init: MsgInitBytes = std::mem::transmute(msg_send());
            let text = init(alloc(objc_getClass(b"NSString\0".as_ptr()), sel(b"alloc\0")), sel(b"initWithBytes:length:encoding:\0"), reason.as_ptr(), reason.len(), NS_UTF8);
            let evaluate: MsgEvaluate = std::mem::transmute(msg_send());
            evaluate(context, sel(b"evaluatePolicy:localizedReason:reply:\0"), POLICY_OWNER, text, &REPLY_BLOCK);
            if !text.is_null() {
                release(text);
            }
        }
        let mut answer = ANSWER.lock().unwrap();
        while answer.is_none() {
            answer = ANSWERED.wait(answer).unwrap();
        }
        let (ok, code, description) = answer.take().unwrap();
        drop(answer);
        release(context);
        if ok {
            return Ok(true);
        }
        match super::outcome_of_error(code) {
            Some(outcome) => Ok(outcome),
            None => Err(cannot_ask(code, &description)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cancelar o fallar es «no se autenticó»; lo demás, que no se pudo preguntar.
    #[test]
    fn la_errors_split_into_not_authenticated_and_could_not_ask() {
        for code in [-1, -2, -3, -4, -9] {
            assert_eq!(outcome_of_error(code), Some(false), "{code}");
        }
        for code in [-5, -6, -7, -8, -1004, 0, 7] {
            assert_eq!(outcome_of_error(code), None, "{code}");
        }
    }
}
