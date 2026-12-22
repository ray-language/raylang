//! La biblioteca estándar `std/`, **embebida en el binario** (M40.5).
//!
//! A diferencia del **prelude** (que se inyecta automáticamente en cada programa), la `std/` es
//! **opcional**: solo se carga lo que se importa con `import std/…;`. Hasta M40.4 los módulos vivían
//! en disco (descubiertos por el CLI subiendo desde el ejecutable o vía `RAYLANG_STD`); esto ataba el
//! binario a un layout de archivos. M40.5 los **empaqueta** con `include_str!` —igual que el prelude—,
//! así el ejecutable es **auto-contenido**: `ray run prog.ray` con `import std/math;` funciona sin que
//! `std/` exista en disco.
//!
//! Los `std/*.ray` del repo siguen siendo la **única fuente de verdad**: `include_str!` los compila
//! dentro, y `ray doc std/math.ray` los lee directamente del disco (en el repo). Añadir un módulo =
//! una fila en [`MODULES`].
//!
//! El [`loader`](crate::loader) consulta [`embedded`] **antes** de tocar el disco: si el nombre de
//! módulo (`std/math`) está aquí, usa la fuente embebida y no busca en el filesystem. El prefijo
//! `std/` queda así **reservado**.

/// Los módulos embebidos: `(nombre de módulo, fuente)`. El nombre es la **ruta de import** sin `.ray`
/// (`import std/math;` → `"std/math"`). Las rutas de `include_str!` son relativas a este archivo
/// (`src/stdlib.rs` → `../std/…`).
const MODULES: &[(&str, &str)] = &[
    // Utilidades escritas para la stdlib (viven en `std/`).
    ("std/fs", include_str!("../std/fs.ray")), // M50.1
    ("std/io", include_str!("../std/io.ray")), // M107.1
    ("std/term", include_str!("../std/term.ray")), // M107.3
    ("std/net", include_str!("../std/net.ray")), // M50.3
    ("std/process", include_str!("../std/process.ray")), // M100 (IDEAS §53.8)
    // M50.2: colecciones puras en raylang, en submódulos (leaf-binding: set.new/deque.push_back/sb.push).
    ("std/collections/set", include_str!("../std/collections/set.ray")),
    ("std/collections/deque", include_str!("../std/collections/deque.ray")),
    ("std/collections/heap", include_str!("../std/collections/heap.ray")), // rayvec #607
    ("std/collections/stringbuilder", include_str!("../std/collections/stringbuilder.ray")),
    ("std/collections/bytesbuilder", include_str!("../std/collections/bytesbuilder.ray")), // M395
    // M194 (plan ray-remote C2): cripto LEGADA en raylang puro — para hablar con protocolos que la
    // exigen (MD5, DES/3DES, AES-ECB/CBC), no para diseñar. `std/crypto` (ring) sigue siendo la de
    // producción.
    // M195: enteros grandes sobre bytes (runtime num-bigint tras la feature `bigint`).
    ("std/bigint", include_str!("../std/bigint.ray")),
    ("std/keychain", include_str!("../std/keychain.ray")), // M266
    ("std/crypto/md5", include_str!("../std/crypto/md5.ray")),
    ("std/crypto/aes", include_str!("../std/crypto/aes.ray")),
    ("std/crypto/des", include_str!("../std/crypto/des.ray")),
    // M82: mapa hash genérico (claves de usuario vía Hash+Eq; el Map builtin queda para primitivas).
    ("std/collections/dict", include_str!("../std/collections/dict.ray")),
    ("std/math", include_str!("../std/math.ray")),
    ("std/random", include_str!("../std/random.ray")), // M49.2a
    ("std/time", include_str!("../std/time.ray")), // M49.2b
    ("std/crypto", include_str!("../std/crypto.ray")), // M49.3
    ("std/resilience", include_str!("../std/resilience.ray")), // M88.2
    ("std/text", include_str!("../std/text.ray")),
    ("std/sort", include_str!("../std/sort.ray")),
    // G-rev (IDEAS §48): estado clave/valor persistido en raylang puro (sesiones/config de dev).
    ("std/kv", include_str!("../std/kv.ray")),
    // M145: salida de audio PCM (pipe + hilo alimentador; contrapresión por aparcado).
    ("std/audio", include_str!("../std/audio.ray")),
    ("std/media", include_str!("../std/media.ray")),
    // M442 (IDEAS §121): notificaciones del sistema, locales y programadas.
    ("std/notify", include_str!("../std/notify.ray")),
    ("std/alarm", include_str!("../std/alarm.ray")), // M448 (IDEAS §122, pepa #341)
    // M146: ventana + webview (IDEAS §80 F1; AppKit/WKWebView a mano, headless para tests).
    ("std/ui", include_str!("../std/ui.ray")),
    // M147: assets del proyecto ([native] embed): en vivo en VM/interp, horneados en nativo.
    ("std/embed", include_str!("../std/embed.ray")),
    // M144: decodificación de imágenes (PNG sobre std/inflate).
    ("std/image", include_str!("../std/image.ray")),
    ("std/qr", include_str!("../std/qr.ray")), // M347 (rayauth R23)
    ("std/pem", include_str!("../std/pem.ray")), // M347 (rayauth R1)
    ("std/xml", include_str!("../std/xml.ray")), // M353 (rayauth R8)
    ("std/charset", include_str!("../std/charset.ray")), // M446 (ray-sublime #317)
    ("std/midi", include_str!("../std/midi.ray")), // M464 (ray-daw #423)
    ("std/binary", include_str!("../std/binary.ray")), // ray-daw #426
    ("std/locale", include_str!("../std/locale.ray")), // M458 (pepa #418)
    // Revisión FFI jul 2026: helpers de la frontera C (errno).
    ("std/ffi", include_str!("../std/ffi.ray")),
    // IDEAS §55: constructores de unidades (tamaños en bytes, convención binaria 1024ⁿ).
    ("std/units", include_str!("../std/units.ray")),
    // Librerías **promovidas** desde `examples/` (M40.7): se embeben apuntando al archivo original —fuente
    // ÚNICA, sin duplicar—; el ejemplo sigue siendo el artefacto pedagógico y a la vez la fuente de `std/`.
    // Solo se promueven así las **hojas** (sin `import`); las que tienen dependencias se namespacan (M40.7b+).
    ("std/hex", include_str!("../examples/web/hex.ray")),
    ("std/base64", include_str!("../examples/web/base64.ray")),
    ("std/url", include_str!("../examples/web/url.ray")),
    ("std/json", include_str!("../examples/web/json.ray")),
    // NOTA (M43.5b): la **criptografía** (sha1/sha256/sha512/hmac/chacha20/poly1305/chacha20poly1305/
    // ed25519) YA NO se embebe. La cripto de producción son los **builtins de `ring`** (tiempo constante,
    // auditados; M43); las implementaciones en raylang puro (`examples/web/sha256.ray`, etc.) se conservan
    // SOLO como demostración del lenguaje (correctas, pero sobre la VM no garantizan resistencia a canales
    // laterales). El paquete `net` las consume vía `net/crypto` (adaptadores sobre los builtins).
    // Compresión (M40.7c). `deflate` → `std/inflate` (namespacado en el ejemplo).
    ("std/inflate", include_str!("../examples/web/inflate.ray")),
    ("std/zip", include_str!("../std/zip.ray")), // M219
    ("std/update", include_str!("../std/update.ray")), // M247
    ("std/deflate", include_str!("../examples/web/deflate.ray")),
    ("std/huffman", include_str!("../examples/web/huffman.ray")),
    // Procesamiento de texto/datos (M40.7d): librerías puras de `examples/stdlib/` (todas hojas).
    ("std/regex", include_str!("../examples/stdlib/regex.ray")),
    ("std/csv", include_str!("../examples/stdlib/csv.ray")),
    ("std/toml", include_str!("../examples/stdlib/toml.ray")),
    ("std/template", include_str!("../examples/stdlib/template.ray")),
    ("std/markdown", include_str!("../examples/stdlib/markdown.ray")), // M111
    // Protobuf (M40.7e; la cripto que lo acompañaba se des-embebió, ver la nota de arriba).
    ("std/protobuf", include_str!("../examples/web/protobuf.ray")),
    // UUID (M40.7f): `uuid_v4` usa `random_int` (no determinista), `is_uuid_v4` valida. → `std/hex`.
    ("std/uuid", include_str!("../examples/web/uuid.ray")),
];

/// La fuente embebida del módulo `nombre` (`"std/math"`), o `None` si no es un módulo de la stdlib.
/// Los nombres de todos los módulos embebidos (para el descubrimiento del `ray_doc` del MCP).
pub fn names() -> Vec<&'static str> {
    MODULES.iter().map(|(n, _)| *n).collect()
}

pub fn embedded(name: &str) -> Option<&'static str> {
    MODULES.iter().find(|(n, _)| *n == name).map(|(_, src)| *src)
}

/// M316 (findings #89): `"a".to_json()` sin `import std/json;` moría con «no field or function
/// 'to_json' applicable to string» sin decir qué importar. Índice (perezoso) de los métodos de los
/// traits PÚBLICOS de la stdlib embebida que tienen `impl Trait for <primitivo>`: método + tipo
/// receptor → (módulo, trait). El espejo selfhost (`std_trait_hint` en `selfhost/checker.ray`)
/// lleva la misma tabla a mano; el test `primitive_trait_index_matches_the_selfhost_table` la fija.
pub fn primitive_trait_method(method: &str, recv: &str) -> Option<(&'static str, &'static str)> {
    static INDEX: std::sync::OnceLock<Vec<(String, String, &'static str, &'static str)>> = std::sync::OnceLock::new();
    let index = INDEX.get_or_init(|| {
        const PRIMITIVES: [&str; 6] = ["int", "float", "bool", "string", "bytes", "char"];
        let mut out = Vec::new();
        for (module, src) in MODULES {
            // Métodos por trait público: `pub trait X {` … `fn m(self` … `}` (cierre en columna 0).
            let mut traits: Vec<(String, Vec<String>)> = Vec::new();
            let mut current: Option<(String, Vec<String>)> = None;
            for line in src.lines() {
                if let Some(rest) = line.strip_prefix("pub trait ") {
                    let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                    current = Some((name, Vec::new()));
                } else if line == "}" {
                    if let Some(t) = current.take() {
                        traits.push(t);
                    }
                } else if let Some((_, methods)) = current.as_mut()
                    && let Some(rest) = line.trim_start().strip_prefix("fn ")
                    && let Some(open) = rest.find('(')
                    && rest[open + 1..].starts_with("self")
                {
                    methods.push(rest[..open].to_string());
                }
            }
            // `impl Trait for <primitivo> {` (sin genéricos: los impls sobre primitivos no los llevan).
            for line in src.lines() {
                let Some(rest) = line.strip_prefix("impl ") else { continue };
                let Some((trait_name, target)) = rest.split_once(" for ") else { continue };
                let target = target.trim_end_matches('{').trim();
                if !PRIMITIVES.contains(&target) {
                    continue;
                }
                if let Some((tname, methods)) = traits.iter().find(|(n, _)| n == trait_name.trim()) {
                    for m in methods {
                        out.push((m.clone(), target.to_string(), *module, tname.clone().leak() as &'static str));
                    }
                }
            }
        }
        out
    });
    index
        .iter()
        .find(|(m, t, _, _)| m == method && t == recv)
        .map(|(_, _, module, trait_name)| (*module, *trait_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M316: la tabla espejo `std_trait_hint` de selfhost/checker.ray lleva EXACTAMENTE estas
    /// entradas; si este test cambia, cambia la tabla en tándem.
    #[test]
    fn primitive_trait_index_matches_the_selfhost_table() {
        assert_eq!(primitive_trait_method("to_json", "string"), Some(("std/json", "ToJson")));
        assert_eq!(primitive_trait_method("to_json", "int"), Some(("std/json", "ToJson")));
        assert_eq!(primitive_trait_method("to_json", "float"), Some(("std/json", "ToJson")));
        assert_eq!(primitive_trait_method("to_json", "bool"), Some(("std/json", "ToJson")));
        assert_eq!(primitive_trait_method("abs", "int"), Some(("std/math", "Signed")));
        assert_eq!(primitive_trait_method("abs", "float"), Some(("std/math", "Signed")));
        assert_eq!(primitive_trait_method("to_json", "bytes"), None);
        assert_eq!(primitive_trait_method("run", "int"), None);
        // Nada más: cualquier trait público nuevo con impl sobre un primitivo aparece aquí.
        let all: Vec<(&str, &str)> = ["to_json", "abs", "get", "set", "run", "find", "search", "wait", "write", "kill", "pid"]
            .iter()
            .flat_map(|m| ["int", "float", "bool", "string", "bytes", "char"].iter().map(move |t| (*m, *t)))
            .filter(|(m, t)| primitive_trait_method(m, t).is_some())
            .collect();
        assert_eq!(all.len(), 6, "{all:?}");
    }

    #[test]
    fn known_modules_resolve() {
        assert!(embedded("std/math").is_some());
        assert!(embedded("std/text").is_some());
        assert!(embedded("std/sort").is_some());
        assert!(embedded("std/hex").is_some());
        assert!(embedded("std/json").is_some());
    }

    #[test]
    fn unknown_is_none() {
        assert!(embedded("std/nonexistent").is_none());
        assert!(embedded("math").is_none()); // sin el prefijo std/ no es de la stdlib
    }

    #[test]
    fn the_embedded_source_is_not_empty() {
        assert!(embedded("std/math").unwrap().contains("pub fn gcd"));
        assert!(embedded("std/text").unwrap().contains("pub fn capitalize"));
    }
}
