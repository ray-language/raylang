//! Guarda (DESIGN §532): toda configuración TLS del producto sale de `ray_runtime::pqkx`
//! (`client_builder` / `server_builder`), que es quien pone el intercambio de claves híbrido
//! post-cuántico. Un `rustls::ClientConfig::builder()` suelto compila, funciona y negocia el X25519
//! clásico sin que nada lo note; esta prueba lo nota.

use std::path::{Path, PathBuf};

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn every_tls_config_is_built_through_pqkx() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_files(&root.join("src"), &mut files);
    collect_files(&root.join("crates/ray-runtime/src"), &mut files);
    assert!(files.len() > 20, "no se encontraron las fuentes");

    // El prefijo cubre `builder()`, `builder_with_provider`, `builder_with_details` y
    // `builder_with_protocol_versions`.
    let needles = ["ClientConfig::builder", "ServerConfig::builder"];
    let mut offenders = Vec::new();
    for file in files {
        if file.ends_with("crates/ray-runtime/src/pqkx.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for (index, line) in text.lines().enumerate() {
            // Sin exigir `rustls` en la línea: `use rustls::ClientConfig;` + `ClientConfig::builder()`
            // es la forma habitual y también cuenta.
            if !line.trim_start().starts_with("//") && needles.iter().any(|n| line.contains(n)) {
                offenders.push(format!("{}:{}: {}", file.strip_prefix(root).unwrap().display(), index + 1, line.trim()));
            }
        }
    }
    // Toda config de CLIENTE lleva además `Resumption::disabled()` (DESIGN §532: sin reanudación el
    // certificado se verifica en cada conexión y rustls no recuerda el grupo de un servidor). El
    // builder no puede fijarlo, así que se exige una asignación por cada `client_builder()`.
    let tls = std::fs::read_to_string(root.join("crates/ray-runtime/src/tls.rs")).unwrap();
    let builders = tls.matches("pqkx::client_builder()").count();
    let disabled = tls.matches(".resumption = client_resumption();").count();
    assert!(builders > 0 && builders == disabled, "tls.rs: {builders} client_builder() pero {disabled} `.resumption = client_resumption();`");
    assert!(tls.contains("fn client_resumption() -> rustls::client::Resumption {\n        rustls::client::Resumption::disabled()"));
    for file in ["src/builtins.rs", "src/cli.rs"] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(!text.contains("pqkx::client_builder()"), "{file}: las configs de cliente se arman en ray_runtime::tls");
    }

    assert!(
        offenders.is_empty(),
        "estas configuraciones TLS no pasan por ray_runtime::pqkx (client_builder/server_builder):\n{}",
        offenders.join("\n")
    );
}
