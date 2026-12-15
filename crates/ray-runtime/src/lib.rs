//! **`ray-runtime`** — el runtime compartido de raylang con dependencias de crates externos.
//!
//! Ver `docs/transpilador-nativo.md` §4. Cada módulo envuelve un crate de producción tras una **feature**
//! (bajo demanda): lo consumen tanto la VM (el binario `ray`) como el binario **transpilado** a Rust, con
//! el MISMO código → paridad byte-idéntica por construcción. Las firmas son de tipos simples (`&[u8]`,
//! `Vec<u8>`, `i64`, `String`), sin `Value` ni GC: el borde (opcode / marshalling) vive en cada consumidor.
//!
//! Sin ninguna feature activa, el crate compila sin dependencias externas (cada función tiene un *stub*):
//! así un build "slim" de raylang (sin `net-tls`) no arrastra nada.

pub mod audio;
pub mod b64;
pub mod bigint;
pub mod charset;
pub mod color;
pub mod keychain;
pub mod md5;
pub mod midi;
pub mod ffi_callback;
pub mod float_fmt;
// Tras feature: su `#[link]` a CoreFoundation carga el framework al arrancar CUALQUIER binario que
// enlace este crate (+4 MB de RSS y +0,8 ms medidos en `empty`, 1.27.99–1.27.135). La toolchain la
// activa; el binario nativo pega `locale.rs` solo si el programa usa `std/locale`.
#[cfg(feature = "locale")]
pub mod locale;
pub mod media;
#[cfg(all(feature = "ui", any(unix, windows)))]
pub mod notify;
#[cfg(all(feature = "ui", any(unix, windows)))]
pub mod owner_auth;
#[cfg(all(feature = "ui", any(unix, windows)))]
pub mod alarm;
pub mod deflate;
pub mod qr;
pub mod rsa_keygen;
pub mod crypto;
// F1 (arco de concurrencia nativa): a diferencia del resto de módulos, `fibers` NO tiene stub sin
// feature — el runtime emitido solo lo referencia cuando la feature va activa (el modelo de respaldo
// es el hilo-por-conexión actual), así que el cfg evita compilar el scheduler en builds que no lo usan.
#[cfg(feature = "fibers")]
pub mod fibers;
// M100 (IDEAS §53.8): ejecución de procesos del SO. Como `fibers`, sin stub sin-feature: los
// consumidores solo lo referencian con la feature activa (`builtins.rs` la activa siempre para el
// binario `ray`; el transpilado la empuja a `rt_features` cuando el programa usa `__run`).
#[cfg(feature = "process")]
pub mod process;
pub mod regex;
pub mod sqlite;
pub mod tls;
#[cfg(feature = "tls")]
pub mod pqkx;
pub mod ui;
pub mod unicode;
pub mod watch;
pub mod x509;

// N1 — reexport de `MiMalloc` para el binario transpilado. El `#[global_allocator]` lo declara el
// `main.rs` GENERADO (no este crate): una dep que el binario no referencia NO se enlaza, y un
// `#[global_allocator]` aquí podría quedarse silenciosamente fuera. El reexport fuerza la referencia
// y deja la declaración a la vista en el Rust generado.
#[cfg(feature = "mimalloc")]
pub use mimalloc::MiMalloc;

// N2 — reexport del `RandomState` de aHash para los `Map` del binario transpilado (mismo hasher que el
// `MapStore` de la VM, P0.1). El alias `__RayMap` del Rust generado lo usa como tercer parámetro del
// `HashMap` std; el reexport evita que el programa generado dependa del crate `ahash` por su nombre.
#[cfg(feature = "ahash")]
pub use ahash::RandomState;
