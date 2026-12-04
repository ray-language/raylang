//! Descarga de dependencias (M39c-2a).
//!
//! Una dependencia se declara en `ray.toml` como `nombre = "git+<URL>@<ref>"`. Este módulo la
//! **descarga** clonando el repositorio git en la caché `.ray-deps/<nombre>/`, donde el loader la
//! encuentra como cápsula (M39c-1). Un paquete publicable tiene su `mod.ray` en la **raíz** del
//! repositorio (su cara pública como cápsula).
//!
//! **Cómo se clona: se delega en el binario `git` del sistema** (`std::process::Command`). Es la
//! única forma sensata de hablar el protocolo de git (packfiles, smart-HTTP, resolución de refs…)
//! sin reimplementarlo a mano, y **no rompe la invariante cero-dependencias de Cargo**: `git` es
//! una dependencia del *entorno* de desarrollo, no una librería enlazada en el binario. (Igual que
//! *shelling out* nunca añade crates al árbol de compilación.)
//!
//! La verificación de integridad (lockfile + hashes de contenido, *supply-chain*) llega en M39c-2b.

use std::path::{Path, PathBuf};
use crate::loader::DepRoots;
use std::process::Command;

use crate::manifest::Manifest;

/// Una especificación de dependencia git ya parseada: de dónde clonar y qué ref sacar.
#[derive(Debug, Clone, PartialEq)]
pub struct GitSpec {
    pub url: String,
    pub git_ref: String,
}

/// ¿Es un **nombre de paquete** válido? (M51d) Solo letras/dígitos ASCII, `-` y `_`, empezando por
/// alfanumérico. La regla importa por **seguridad**, no por estética: el nombre viene del `ray.toml`
/// —incluido el de paquetes transitivos NO confiables— y se usa para construir rutas
/// (`.ray-deps/<nombre>`, `<índice>/<nombre>.toml`); sin esta valla, un nombre como `../../x`
/// escaparía de la caché (y el camino de re-descarga hace `remove_dir_all` sobre esa ruta).
pub fn valid_package_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// El error estándar para un nombre de paquete inválido, con el contexto de dónde apareció.
fn bad_name_err(name: &str, origin: &str) -> String {
    format!(
        "invalid package name '{name}' ({origin}): only letters, digits, '-' and '_', \
         starting with a letter or digit"
    )
}

/// Si el spec es una **dependencia por ruta local** (`path:<dir>`), devuelve el `<dir>` (relativo a la
/// raíz del proyecto, o absoluto). A diferencia de las git, no se descargan ni se bloquean/hashean (son
/// locales y mutables, pensadas para desarrollo o un paquete que vive en el mismo repo): el CLI registra
/// su carpeta como raíz de módulos. `None` si no es una path-dep. (M40.8a)
pub fn path_of_path_dep(spec: &str) -> Option<&str> {
    spec.strip_prefix("path:").map(str::trim)
}

/// Parsea `git+<URL>@<ref>`. El prefijo `git+` marca el esquema (por ahora el único), y el
/// `@<ref>` es **obligatorio**: fijar una versión concreta (un tag o commit) es lo que hace el
/// build reproducible. Se parte por el **último** `@` para no romper URLs con `usuario@host`.
pub fn parse_spec(spec: &str) -> Result<GitSpec, String> {
    let without_prefix = spec.strip_prefix("git+").ok_or_else(|| {
        format!("unsupported dependency spec: '{spec}' (expected 'git+<URL>@<ref>')")
    })?;
    let (url, git_ref) = without_prefix.rsplit_once('@').ok_or_else(|| {
        format!(
            "the dependency '{spec}' does not fix a version (missing '@<tag>'); \
             a fixed version makes the build reproducible"
        )
    })?;
    if url.is_empty() || git_ref.is_empty() {
        return Err(format!("malformed dependency spec: '{spec}'"));
    }
    Ok(GitSpec { url: url.to_string(), git_ref: git_ref.to_string() })
}

/// Clona `spec` en `dest` y hace checkout de su ref. Devuelve el **commit resuelto** (SHA, para el
/// lockfile de M39c-2b). Precondición: `dest` no existe (el llamador salta las ya descargadas).
pub fn fetch(name: &str, spec: &GitSpec, dest: &Path) -> Result<String, String> {
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent); // asegura `.ray-deps/`
    }
    // Fin de línea FORZADO a LF (M166): en Windows, `core.autocrlf=true` (el default del instalador
    // de Git) reescribe los archivos a CRLF en el checkout y el hash del lock —calculado sobre LF
    // por quien publicó— dejaba de coincidir ("possible tampering"). `core.eol=lf` cubre también
    // los repos con `text=auto` en .gitattributes. El paquete es el que publicó su autor, byte a byte.
    git(
        &["-c", "core.autocrlf=false", "-c", "core.eol=lf", "clone", "--quiet", &spec.url, &dest.to_string_lossy()],
        None,
    )
    .map_err(|e| format!("could not clone dependency '{name}' ({}): {e}", spec.url))?;
    // Checkout de la ref fijada. Sirve para tags, ramas y SHAs (a diferencia de `clone --branch`).
    if let Err(e) = git(&["checkout", "--quiet", &spec.git_ref], Some(dest)) {
        let _ = std::fs::remove_dir_all(dest); // deja la caché limpia si la ref no existe
        return Err(format!("could not check out '{}' in '{name}': {e}", spec.git_ref));
    }
    rev_parse(dest)
}

/// El commit al que apunta HEAD en un clon (`git rev-parse HEAD`).
fn rev_parse(dest: &Path) -> Result<String, String> {
    git(&["rev-parse", "HEAD"], Some(dest)).map(|s| s.trim().to_string())
}

/// Corre `git [-C <cwd>] <args>`; devuelve su stdout, o el stderr como error si el estado no es 0.
fn git(args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new("git");
    if let Some(d) = cwd {
        cmd.arg("-C").arg(d);
    }
    cmd.args(args);
    let output = cmd
        .output()
        .map_err(|e| format!("could not run 'git': {e} (is it installed?)"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Asegura que **todo el grafo** de dependencias (directas y **transitivas**, M39c-3) esté en la
/// caché `.ray-deps/` y **verifica su integridad** contra `ray.lock` (M39c-2b). Es un BFS sobre el
/// grafo: por cada paquete descargado se lee su propio `ray.toml` y se encolan SUS dependencias.
/// Ciclos seguros (mapa de elegidos). Conflictos (mismo nombre, distinto spec): **MVS ligero** —el
/// mayor tag semver de la misma URL, o error si no son comparables (caché plana: un slot por nombre)—.
/// Para cada paquete recomputa el hash y lo compara con el bloqueado; un desajuste = *supply-chain*.
/// El directorio del **índice de paquetes** (M51a), para resolver deps por nombre. Precedencia
/// (M136): la variable de entorno `RAY_INDEX`, luego `[registry] index` del `ray.toml` (relativo a
/// la raíz si no es absoluto), y si ninguno está, el índice **oficial** (`OFFICIAL_INDEX`).
/// `Ok(None)` = opt-out explícito (valor vacío; solo deps git/`path:`). Un índice remoto por git → M51c.
pub(crate) fn index_dir(manifest: &Manifest) -> Result<Option<std::path::PathBuf>, String> {
    let Some(raw) = index_raw(manifest) else {
        return Ok(None);
    };
    // Índice remoto por git (M51c): se clona/cachea en `.ray-deps/.index` y se usa como dir local.
    if raw.strip_prefix("git+").is_some() {
        let cache = manifest.root.join(".ray-deps").join(".index");
        ensure_index_clone(&raw, &cache)?;
        return Ok(Some(cache));
    }
    let p = Path::new(&raw);
    Ok(Some(if p.is_absolute() { p.to_path_buf() } else { manifest.root.join(&raw) }))
}

/// El índice de paquetes **oficial** (M136): el default cuando ni `RAY_INDEX` ni
/// `[registry] index` lo configuran — modelo crates.io/proxy.golang.org: `ray add <pkg>`
/// funciona out-of-the-box en un proyecto recién creado.
pub(crate) const OFFICIAL_INDEX: &str = "git+https://github.com/ray-language/ray-index@main";

/// La spec cruda del índice configurado. Precedencia (M136): `RAY_INDEX` → `[registry] index`
/// del `ray.toml` → el índice **oficial** (`OFFICIAL_INDEX`). Un valor **vacío** en cualquiera
/// de los dos niveles es el *opt-out* explícito (`None` = sin índice, solo deps git/`path:`).
fn index_raw(manifest: &Manifest) -> Option<String> {
    resolve_index_raw(std::env::var("RAY_INDEX").ok(), manifest.registry_index.as_deref())
}

/// La lógica pura de `index_raw` (separada para poder testearla sin tocar el entorno del proceso).
fn resolve_index_raw(env: Option<String>, toml: Option<&str>) -> Option<String> {
    if let Some(v) = env {
        // La variable declarada decide: un valor vacío es el opt-out por entorno (CI hermético).
        return Some(v).filter(|s| !s.trim().is_empty());
    }
    match toml {
        // `index = ""` en ray.toml = opt-out explícito del índice (incluido el oficial).
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(s.to_string()),
        None => Some(OFFICIAL_INDEX.to_string()),
    }
}

/// El **mirror de paquetes** configurado (M90.1): `RAY_MIRROR`, o `[registry] mirror` del `ray.toml`.
/// Un mirror NO es otro índice (mismo índice, otra URL de descarga): la identidad del paquete —la URL
/// que ven el lock y el MVS— sigue siendo la original; el mirror es solo transporte.
fn mirror_raw(manifest: &Manifest) -> Option<String> {
    std::env::var("RAY_MIRROR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| manifest.registry_mirror.clone())
}

/// Reescribe la URL de un paquete al mirror: `prefijo/<url-sin-esquema>` (estilo proxy de Go: el
/// mirror sirve los mismos repos bajo su prefijo, direccionados por host+ruta originales).
pub(crate) fn mirror_url(url: &str, prefix: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    format!("{}/{}", prefix.trim_end_matches('/'), rest.trim_start_matches('/'))
}

/// Descarga `spec` intentando primero el mirror (si hay) y cayendo a la URL original si falla —
/// el hash del lock/índice verifica el contenido venga de donde venga (mirror *trustless*).
fn fetch_mirrored(
    name: &str,
    spec: &GitSpec,
    dest: &Path,
    mirror: Option<&str>,
) -> Result<String, String> {
    if let Some(prefix) = mirror {
        let mirrored =
            GitSpec { url: mirror_url(&spec.url, prefix), git_ref: spec.git_ref.clone() };
        match fetch(name, &mirrored, dest) {
            Ok(commit) => return Ok(commit),
            Err(e) => {
                let _ = std::fs::remove_dir_all(dest); // deja la caché limpia para el reintento
                eprintln!("  warning: the mirror did not serve '{name}' ({e}); the original URL is used");
            }
        }
    }
    fetch(name, spec, dest)
}

/// Parte una spec de índice remoto `git+URL[@ref]` en `(url, ref)`. La ref es opcional y no debe
/// confundirse con un `/` de la ruta (por eso el filtro `!r.contains('/')`).
fn parse_index_spec(raw: &str) -> (&str, Option<&str>) {
    let without = raw.strip_prefix("git+").unwrap_or(raw);
    match without.rsplit_once('@') {
        Some((u, r)) if !u.is_empty() && !r.contains('/') => (u, Some(r)),
        _ => (without, None),
    }
}

/// El archivo hermano de la caché del índice que registra **con qué spec** se clonó (M51d): si la
/// spec configurada cambia (otra URL u otra ref), la caché se descarta y se re-clona — antes se
/// quedaba obsoleta en silencio.
fn index_spec_file(cache: &Path) -> std::path::PathBuf {
    cache.with_extension("spec")
}

/// Clona el repo del índice en `cache` si aún no está (M51c). No re-clona en cada resolución (sería
/// lento y no determinista); `ray update` refresca (`refresh_index`). Con `@ref` en la spec, hace
/// checkout de él. M51d: registra la spec usada y **re-clona si cambió** desde el último clon.
fn ensure_index_clone(raw: &str, cache: &Path) -> Result<(), String> {
    let spec_file = index_spec_file(cache);
    if cache.exists() {
        if std::fs::read_to_string(&spec_file).is_ok_and(|s| s.trim() == raw) {
            return Ok(()); // cacheado con la misma spec; `ray update` lo refresca
        }
        // La spec cambió (URL o ref distinta) → descartar la caché y volver a clonar.
        let _ = std::fs::remove_dir_all(cache);
    }
    let (url, git_ref) = parse_index_spec(raw);
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    git(&["-c", "core.autocrlf=false", "-c", "core.eol=lf", "clone", "--quiet", url, &cache.to_string_lossy()], None)
        .map_err(|e| format!("could not clone the package index ({url}): {e}"))?;
    if let Some(r) = git_ref
        && let Err(e) = git(&["checkout", "--quiet", r], Some(cache))
    {
        let _ = std::fs::remove_dir_all(cache);
        return Err(format!("could not check out '{r}' in the index: {e}"));
    }
    std::fs::write(&spec_file, raw)
        .map_err(|e| format!("could not register the index spec: {e}"))?;
    Ok(())
}

/// Refresca el índice remoto cacheado, si existe — para `ray update` (M51c). No-op para un índice
/// local (directorio) o si no hay caché. M51d: un índice **pinneado** (`@ref`) queda en checkout
/// *detached* donde `git pull` no funciona → se refresca con `fetch` + re-checkout de la ref
/// (`origin/<ref>` si es una rama; la ref a secas si es un tag/SHA).
pub fn refresh_index(manifest: &Manifest) -> Result<(), String> {
    let Some(raw) = index_raw(manifest).filter(|r| r.starts_with("git+")) else {
        return Ok(()); // índice local o sin índice → nada que refrescar
    };
    let cache = manifest.root.join(".ray-deps").join(".index");
    if !cache.exists() {
        return Ok(());
    }
    let (_url, git_ref) = parse_index_spec(&raw);
    match git_ref {
        None => git(&["pull", "--quiet"], Some(&cache))
            .map(|_| ())
            .map_err(|e| format!("could not refresh the package index: {e}")),
        Some(r) => {
            git(&["fetch", "--quiet", "--tags", "--force", "origin"], Some(&cache))
                .map_err(|e| format!("could not refresh the package index: {e}"))?;
            // Rama → seguir la punta remota; tag/SHA → la ref tal cual (posiblemente actualizada).
            let remote = format!("origin/{r}");
            if git(&["checkout", "--quiet", "--detach", &remote], Some(&cache)).is_err() {
                git(&["checkout", "--quiet", "--detach", r], Some(&cache)).map_err(|e| {
                    format!("could not re-check out '{r}' when refreshing the index: {e}")
                })?;
            }
            Ok(())
        }
    }
}

/// Resuelve la spec de una dependencia a una `GitSpec` descargable: `git+…` se parsea directo;
/// un **requisito de versión** (`1.2.0`/`^1.2`/…) se resuelve **por el índice** (M51a), respetando
/// el lock salvo `update` (M51c). Las `path:` se filtran antes de llegar aquí. Devuelve también el
/// **hash publicado** en el índice para la versión elegida (M51d; `None` para deps git directas o
/// sin hash publicado): `ensure` lo verifica contra el contenido descargado.
fn to_gitspec(
    name: &str,
    spec: &str,
    index: &mut LazyIndex<'_>,
    locked: Option<&GitSpec>,
    update: bool,
) -> Result<(GitSpec, Option<String>), String> {
    if crate::index::is_registry_spec(spec) {
        let dir = index.get()?.map(Path::to_path_buf).ok_or_else(|| {
            format!(
                "the dependency '{name} = \"{spec}\"' resolves by name, but the package index \
                 is disabled ('index = \"\"' or empty RAY_INDEX): configure one with \
                 '[registry] index = \"<dir>\"' in ray.toml or export RAY_INDEX"
            )
        })?;
        match crate::index::resolve_pinned(&dir, name, spec, locked, update) {
            // M298 (#8): la copia cacheada del índice no conoce el paquete o la versión → se
            // refresca UNA vez y se reintenta. Antes solo `rm -rf .ray-deps` o `ray update` lo
            // arreglaban, y el mensaje no decía que el índice local podía estar viejo.
            Err(e) if may_be_stale_index(&e) && index.refresh_once() => {
                crate::index::resolve_pinned(&dir, name, spec, locked, update)
            }
            r => r,
        }
    } else {
        parse_spec(spec).map(|s| (s, None))
    }
}

/// El directorio del índice, localizado **perezosamente** (M136): con el índice oficial por
/// defecto, `index_dir` puede implicar un clon por red — un proyecto cuyas deps son todas
/// git/`path:` no debe tocarlo. Solo la primera dep **por nombre** dispara la localización.
struct LazyIndex<'a> {
    manifest: &'a Manifest,
    dir: Option<Option<std::path::PathBuf>>,
    /// M298 (findings 1.27.11 #8): ¿ya se refrescó el clon remoto en esta resolución? Se
    /// refresca UNA vez, y solo cuando un requisito no se satisface con la copia cacheada.
    refreshed: bool,
}

impl<'a> LazyIndex<'a> {
    fn new(manifest: &'a Manifest) -> Self {
        LazyIndex { manifest, dir: None, refreshed: false }
    }

    fn get(&mut self) -> Result<Option<&Path>, String> {
        if self.dir.is_none() {
            self.dir = Some(index_dir(self.manifest)?);
        }
        Ok(self.dir.as_ref().unwrap().as_deref())
    }

    /// Refresca el clon remoto cacheado una sola vez por resolución; `Ok(false)` si ya se hizo
    /// o si el índice es local (nada que refrescar). Un fallo de red NO es fatal: el llamador
    /// devuelve el error original de resolución (con la copia cacheada).
    fn refresh_once(&mut self) -> bool {
        if self.refreshed || !index_is_remote(self.manifest) {
            return false;
        }
        self.refreshed = true;
        match refresh_index(self.manifest) {
            Ok(()) => {
                eprintln!("  refreshing the package index");
                true
            }
            Err(e) => {
                eprintln!("warning: could not refresh the package index ({e}); using the cached copy");
                false
            }
        }
    }
}

/// ¿El índice configurado es un clon remoto (`git+…`) cacheado en `.ray-deps/.index`?
fn index_is_remote(manifest: &Manifest) -> bool {
    index_raw(manifest).is_some_and(|r| r.starts_with("git+"))
}

/// M298 (findings 1.27.11 #8): un error de resolución que puede deberse a un clon del índice
/// VIEJO (el paquete o la versión existen ya en el índice real, pero no en la copia cacheada).
fn may_be_stale_index(err: &str) -> bool {
    err.contains(" satisfies ") || err.contains("is not in the index")
}

/// Refresco *best-effort* del índice remoto para los comandos que le PREGUNTAN al índice
/// (`ray add`, `ray search`): buscar sobre una copia vieja daba versiones que ya no eran las
/// últimas (`ray search net` → 0.2.0 con 0.3.5 publicada). Sin red se sigue con la caché.
pub fn refresh_index_best_effort(manifest: &Manifest) {
    if !index_is_remote(manifest) {
        return;
    }
    if let Err(e) = refresh_index(manifest) {
        eprintln!("warning: could not refresh the package index ({e}); using the cached copy");
    }
}

/// Asegura las dependencias respetando el lock (build reproducible). Ver `ensure` / `update`.
pub fn ensure(manifest: &Manifest) -> Result<usize, String> {
    ensure_impl(manifest, false)
}

/// Como `ensure`, pero **re-resuelve** las deps del índice a la versión más alta que satisface su
/// requisito (ignora el lock previo) y refresca el índice remoto — `ray update` (M51c).
pub fn update(manifest: &Manifest) -> Result<usize, String> {
    refresh_index(manifest)?;
    ensure_impl(manifest, true)
}

/// M323 (ray808 #13): un proyecto SIN dependencias no tiene nada que bloquear — un `ray.lock` y un
/// `.ray-deps/` que sobrevivieron a quitar la última dependencia se retiran (el lock listaba paquetes
/// que el manifiesto ya no declara y `ray remove` se negaba porque «no está declarada»). `true` si
/// se retiró algo.
pub fn clear_stale(root: &Path) -> bool {
    let lock = root.join("ray.lock");
    let cache = root.join(".ray-deps");
    let had = lock.is_file() || cache.is_dir();
    let _ = std::fs::remove_file(&lock);
    let _ = std::fs::remove_dir_all(&cache);
    had
}

/// M324 (ray808 #13, segunda pasada): como `clear_stale`, pero SOLO si hay un `ray.lock` — la prueba
/// de que la caché la dejó el resolutor. Un `.ray-deps/` poblado a mano sin lock ni manifiesto es
/// vendoring local (los tests lo usan) y las vías que no gestionan dependencias (check/run/build/
/// test, `ray remove` de algo no declarado) no deben tocarlo.
pub fn clear_stale_if_locked(root: &Path) -> bool {
    root.join("ray.lock").is_file() && clear_stale(root)
}

fn ensure_impl(manifest: &Manifest, update: bool) -> Result<usize, String> {
    if manifest.dependencies.is_empty() {
        clear_stale(&manifest.root);
        return Ok(0);
    }
    let cache = manifest.root.join(".ray-deps");
    let locked = read_lock(&manifest.root)?;
    let mut index = LazyIndex::new(manifest);
    let mirror = mirror_raw(manifest);
    // El `GitSpec` bloqueado por nombre (para `resolve_pinned`): reproducibilidad de los requisitos.
    let locked_spec = |name: &str| -> Option<GitSpec> {
        locked.get(name).map(|e| GitSpec { url: e.url.clone(), git_ref: e.git_ref.clone() })
    };

    // BFS del grafo. `chosen` = spec resuelto por nombre (tras MVS); `cached` = spec que esta
    // ejecución dejó en la caché (para re-descargar si un conflicto lo actualiza).
    let mut chosen: std::collections::HashMap<String, GitSpec> = std::collections::HashMap::new();
    let mut cached: std::collections::HashMap<String, GitSpec> = std::collections::HashMap::new();
    // M51d: hash **publicado en el índice** por paquete (con la spec a la que corresponde), para
    // verificar el contenido descargado contra lo que el índice avala (cierra el TOFU del lock).
    let mut index_hash: std::collections::HashMap<String, (GitSpec, String)> =
        std::collections::HashMap::new();
    // raymcp #219: cada entrada de la cola lleva QUIÉN la pidió (`ray.toml` o el nombre de la
    // dependencia) y con qué requisito, para avisar cuando el MVS sube una versión por encima de
    // lo que uno de ellos pidió (antes `llm` pedía `net@v0.5.0`, el proyecto `^0.10.1`, y la
    // sustitución ocurría en silencio).
    let mut queue: std::collections::VecDeque<(String, GitSpec, String, String)> = std::collections::VecDeque::new();
    let mut requested: std::collections::HashMap<String, (String, String)> = std::collections::HashMap::new();
    // #405: TODOS los requisitos vistos por nombre (quién y qué pidió), para avisar al final de
    // los rangos que la versión elegida no cumple.
    let mut all_requests: std::collections::HashMap<String, Vec<(String, String)>> = std::collections::HashMap::new();
    let mut downloaded = 0usize;
    let enqueue = |n: &str,
                   s: &str,
                   by: &str,
                   queue: &mut std::collections::VecDeque<(String, GitSpec, String, String)>,
                   index_hash: &mut std::collections::HashMap<String, (GitSpec, String)>,
                   index: &mut LazyIndex<'_>|
     -> Result<(), String> {
        let (gs, h) = to_gitspec(n, s, index, locked_spec(n).as_ref(), update)?;
        if let Some(h) = h {
            index_hash.insert(n.to_string(), (gs.clone(), h));
        }
        queue.push_back((n.to_string(), gs, by.to_string(), s.to_string()));
        Ok(())
    };
    for (n, s) in &manifest.dependencies {
        if !valid_package_name(n) {
            return Err(bad_name_err(n, "declared in ray.toml"));
        }
        if path_of_path_dep(s).is_some() {
            continue; // M40.8a: las path-deps son locales; no se descargan (las registra el CLI)
        }
        enqueue(n, s, "ray.toml", &mut queue, &mut index_hash, &mut index)?;
        all_requests.entry(n.clone()).or_default().push(("ray.toml".to_string(), s.clone()));
    }

    while let Some((name, spec, by, req)) = queue.pop_front() {
        // Elegir el spec: nuevo, o MVS con el ya elegido si difieren (conflicto).
        let chosen_spec = match chosen.get(&name) {
            None => spec,
            Some(prev) if *prev == spec => prev.clone(),
            Some(prev) => {
                let picked = mvs(&name, prev, &spec)?;
                // Un requisito EXACTO (`git+…@vX`, `=X`) que queda por debajo de lo elegido se
                // sustituye: se dice quién lo pedía y qué se usa, para que no sea una sorpresa.
                let (prev_by, prev_req) = requested.get(&name).cloned().unwrap_or_default();
                let (lost_by, lost_req, lost) = if picked == *prev { (by.as_str(), req.as_str(), &spec) } else { (prev_by.as_str(), prev_req.as_str(), prev) };
                if is_exact_requirement(lost_req) {
                    eprintln!(
                        "  note: '{name}' is pinned to {} by {lost_by} ('{lost_req}') but {} is used (the newest version requested; the other requester was {})",
                        lost.git_ref, picked.git_ref, if picked == *prev { prev_by.as_str() } else { by.as_str() }
                    );
                }
                picked
            }
        };
        if !chosen.contains_key(&name) || chosen.get(&name) != Some(&chosen_spec) {
            requested.insert(name.clone(), (by.clone(), req.clone()));
        }
        let unchanged = chosen.get(&name) == Some(&chosen_spec);
        chosen.insert(name.clone(), chosen_spec.clone());
        if unchanged && cached.get(&name) == Some(&chosen_spec) {
            continue; // ya procesado con este spec (dedup / ciclo)
        }

        // Descargar (o re-descargar si esta ejecución tenía otra versión por un conflicto, o si lo
        // que hay EN DISCO —según el lock previo— no es la versión ya elegida: pasa al resolver por
        // el índice cambiando de versión entre ejecuciones, p. ej. tras `ray update` o un yank).
        let dest = cache.join(&name);
        // R39 (rayauth): SIN lock (borrado a mano al cambiar la versión en ray.toml) el lock no
        // puede delatar la caché vieja, y la versión antigua se comparaba contra el hash publicado
        // de la nueva → «possible tampering» por un `.ray-deps` rancio. Se mira también lo que hay
        // en disco: si el `ray.toml` del paquete descargado dice otra versión que el ref elegido
        // (semver), es una caché de otra versión y se vuelve a descargar.
        let on_disk_stale = dest.exists()
            && (locked.get(&name).is_some_and(|e| e.git_ref != chosen_spec.git_ref || e.url != chosen_spec.url)
                || cached_version_differs(&dest, &chosen_spec));
        if cached.get(&name) != Some(&chosen_spec) {
            if (cached.contains_key(&name) || on_disk_stale) && dest.exists() {
                let _ = std::fs::remove_dir_all(&dest); // upgrade dentro de esta resolución o vs. disco
            }
            if !dest.exists() {
                eprintln!("  downloading {name} ({}@{})", chosen_spec.url, chosen_spec.git_ref);
                fetch_mirrored(&name, &chosen_spec, &dest, mirror.as_deref())?;
                downloaded += 1;
            }
            cached.insert(name.clone(), chosen_spec.clone());
        }

        // Dependencias transitivas: leer el `ray.toml` del paquete y encolarlas (saltando path-deps).
        // Una transitiva también puede ser del índice (`foo = "^1.2"`) → se resuelve igual.
        let (pkg_deps, pkg_registry) = package_deps(&dest)?;
        // M51e (aviso de *dependency confusion*, DESIGN §54.7): las deps por nombre de una
        // transitiva se resuelven contra el índice de ESTE proyecto. Si el paquete declara su
        // PROPIO índice y difiere, el mismo nombre podría referirse a otro paquete allí → avisar
        // (solo si de verdad tiene deps por nombre; el lock + hash del índice mitigan después).
        if let Some(pr) = &pkg_registry
            && index_raw(manifest).as_deref() != Some(pr.as_str())
            && pkg_deps.iter().any(|(_, s)| crate::index::is_registry_spec(s) && path_of_path_dep(s).is_none())
        {
            eprintln!(
                "  warning: '{name}' declares its own index ('{pr}'); its dependencies by name \
                 are resolved against THIS project's index (risk of dependency confusion \
                 if the names differ between indexes)"
            );
        }
        // Lo que pedía OTRA versión de este paquete (la que el MVS acaba de sustituir) ya no
        // cuenta: solo avisan los rangos del `ray.toml` de la versión en uso.
        for requests in all_requests.values_mut() {
            requests.retain(|(by, _)| *by != name);
        }
        for (dn, ds) in pkg_deps {
            // M51d: el `ray.toml` de una transitiva NO es confiable — validar su nombre ANTES de
            // usarlo en cualquier ruta (es la valla contra `../../x` → escape de la caché).
            if !valid_package_name(&dn) {
                return Err(bad_name_err(&dn, &format!("declared by dependency '{name}'")));
            }
            if path_of_path_dep(&ds).is_some() {
                continue;
            }
            enqueue(&dn, &ds, &name, &mut queue, &mut index_hash, &mut index)?;
            all_requests.entry(dn.clone()).or_default().push((name.clone(), ds.clone()));
        }
    }

    // #405: la caché es plana (una versión por nombre) y ante un conflicto gana la más alta
    // pedida. Si esa versión queda FUERA del rango de otro solicitante (`db` pide `net = "^0.13"`
    // y el proyecto `^0.15`), ese paquete se compila contra algo que declaró incompatible: se
    // avisa, que antes pasaba en silencio («dependencies up to date»).
    // ray-surf #533: solo cuando esta resolución cambia algo (trajo un paquete, o lo elegido
    // difiere de lo bloqueado) o es un `ray update`. Con todo igual que en `ray.lock` el aviso
    // se repetía en cada `ray check`/`run`/`test` y tapaba los útiles.
    let lock_changed = chosen.len() != locked.len()
        || chosen.iter().any(|(name, spec)| !locked.get(name).is_some_and(|l| l.url == spec.url && l.git_ref == spec.git_ref));
    let mut names: Vec<&String> = if update || downloaded > 0 || lock_changed { chosen.keys().collect() } else { Vec::new() };
    names.sort();
    for name in names {
        let requests = all_requests.get(name).map(Vec::as_slice).unwrap_or(&[]);
        for (by, req) in unsatisfied_ranges(requests, &chosen[name].git_ref) {
            eprintln!(
                "  warning: '{name}' resolves to {} (the newest version requested), outside the range '{req}' that {by} asks for; {by} may not work with it",
                chosen[name].git_ref
            );
        }
    }

    // Verificar el hash de cada paquete elegido contra el lock y reescribir `ray.lock`.
    let mut new_lock: Vec<LockEntry> = Vec::new();
    for (name, spec) in &chosen {
        let dest = cache.join(name);
        let commit = rev_parse(&dest).unwrap_or_default();
        let hash = hash_package(&dest)?;
        if let Some(b) = locked.get(name)
            && b.url == spec.url
            && b.git_ref == spec.git_ref
            && b.hash != hash
        {
            return Err(format!(
                "the dependency '{name}' does not match 'ray.lock': its content changed from what \
                 was locked (possible tampering).\n  expected: {}\n  actual:   {}\n  If the change is \
                 legitimate, delete '.ray-deps/{name}' and 'ray.lock' and resolve again.",
                b.hash, hash
            ));
        }
        // M51d: verificar contra el hash **publicado en el índice** (si esa versión lo trae). A
        // diferencia del lock (TOFU: confía en la primera descarga), esto ancla la confianza en el
        // índice: lo descargado debe ser EXACTAMENTE lo que el autor publicó.
        if let Some((ispec, ihash)) = index_hash.get(name)
            && ispec == spec
            && *ihash != hash
        {
            return Err(format!(
                "the dependency '{name}' does not match the hash published in the index (possible \
                 tampering of the package repository).\n  published: {ihash}\n  downloaded: {hash}"
            ));
        }
        new_lock.push(LockEntry {
            name: name.clone(),
            url: spec.url.clone(),
            git_ref: spec.git_ref.clone(),
            commit,
            hash,
        });
    }
    write_lock(&manifest.root, &mut new_lock)?;
    Ok(downloaded)
}

/// R39: ¿el paquete en `dest` es de OTRA versión que la del ref semver de `spec`? `false` si el ref
/// no es semver o el paquete no declara versión (entonces decide el lock, como siempre).
fn cached_version_differs(dest: &Path, spec: &GitSpec) -> bool {
    let Some(wanted) = semver(&spec.git_ref) else { return false };
    // Solo el `ray.toml` DEL PAQUETE (`Manifest::load` subiría hasta el del proyecto).
    let Ok(source) = std::fs::read_to_string(dest.join("ray.toml")) else { return false };
    let Ok(m) = crate::manifest::parse(&source, dest.to_path_buf()) else { return false };
    match crate::semver::parse_version(&m.version) {
        Some(have) => have != wanted,
        None => false,
    }
}

/// Selección de versión ante un conflicto (mismo nombre, distinto spec): con la **misma URL** y
/// refs **semver** (`vX.Y.Z`/`X.Y.Z`), gana el mayor (la mínima versión que satisface a ambos, estilo
/// Go-MVS reinterpretando `@vX` como "al menos vX"). Si las URLs difieren o los refs no son semver
/// comparables, es error: la caché es plana (un solo slot por nombre) y no se puede reconciliar.
fn mvs(name: &str, a: &GitSpec, b: &GitSpec) -> Result<GitSpec, String> {
    if a.url == b.url
        && let (Some(va), Some(vb)) = (semver(&a.git_ref), semver(&b.git_ref))
    {
        return Ok(if vb > va { b.clone() } else { a.clone() });
    }
    Err(format!(
        "version conflict for dependency '{name}': '{}@{}' and '{}@{}' are requested, \
         irreconcilable (different URLs or non-semver refs). Pin a single version.",
        a.url, a.git_ref, b.url, b.git_ref
    ))
}

/// #405: de los requisitos `(quién, qué)` de un paquete, los RANGOS del índice (`^1.2`, `~1.2`)
/// que la versión elegida `git_ref` no cumple. Los exactos no entran: el MVS ya deja su nota al
/// sustituirlos. Sin ref semver (un commit, una rama) no hay nada que comparar.
fn unsatisfied_ranges<'a>(requests: &'a [(String, String)], git_ref: &str) -> Vec<(&'a str, &'a str)> {
    let Some(version) = semver(git_ref) else { return Vec::new() };
    requests
        .iter()
        .filter(|(_, req)| crate::index::is_registry_spec(req) && !is_exact_requirement(req))
        .filter(|(_, req)| crate::semver::VersionReq::parse(req).is_ok_and(|r| !r.matches(&version)))
        .map(|(by, req)| (by.as_str(), req.as_str()))
        .collect()
}

/// ¿El requisito fija UNA versión (una dep git `git+…@ref`, o `=X.Y.Z`/`X.Y.Z` del índice), en vez
/// de un rango (`^1.2`, `~1.2`, `>=…`)? Solo esos merecen la nota al ser sustituidos por el MVS.
fn is_exact_requirement(spec: &str) -> bool {
    if spec.starts_with("git+") {
        return true;
    }
    let s = spec.trim().trim_start_matches('=').trim();
    !s.is_empty() && s.chars().next().is_some_and(|c| c.is_ascii_digit()) && !s.contains('*')
}

/// Parsea un ref semver `vX.Y.Z[-pre]` / `X.Y.Z[-pre]` a una [`crate::semver::Version`] completa
/// (M51e: la pre-release ya NO se recorta — `v2.0.0-rc1 < v2.0.0` en el orden de `mvs`, y el
/// lock-pinning de una rc casa solo contra un requisito que la mencione). `None` si no es semver
/// (un commit, una rama…).
pub(crate) fn semver(git_ref: &str) -> Option<crate::semver::Version> {
    let core = git_ref.strip_prefix('v').unwrap_or(git_ref);
    crate::semver::parse_version(core)
}

/// Las dependencias declaradas en el `ray.toml` de un paquete descargado (su `[dependencies]`),
/// para la resolución transitiva, más el índice `[registry] index` que ese paquete declare (M51e:
/// solo para AVISAR de una posible *dependency confusion*; las transitivas se resuelven contra el
/// índice del CONSUMIDOR). Vacío si el paquete no tiene `ray.toml` (paquete hoja). Lenient: no
/// exige `name`/`version` (a un paquete-dependencia solo le miramos sus dependencias).
type PackageMeta = (Vec<(String, String)>, Option<String>); // (dependencias, índice propio)

fn package_deps(pkg_dir: &Path) -> Result<PackageMeta, String> {
    let Ok(source) = std::fs::read_to_string(pkg_dir.join("ray.toml")) else {
        return Ok((Vec::new(), None));
    };
    let mut deps = Vec::new();
    let mut registry = None;
    let mut section = String::new();
    for line in source.lines() {
        let line = line.split_once('#').map_or(line, |(a, _)| a).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = s.trim().to_string();
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && let Some(val) = value.trim().strip_prefix('"').and_then(|v| v.strip_suffix('"'))
        {
            match (section.as_str(), key.trim()) {
                ("dependencies", k) => deps.push((k.to_string(), val.to_string())),
                ("registry", "index") => registry = Some(val.to_string()),
                _ => {}
            }
        }
    }
    Ok((deps, registry))
}

// ── Hash de contenido de un paquete ──────────────────────────────────────────────────

/// El **hash de contenido** de un paquete descargado en `dir`: un SHA-256 sobre el resumen de
/// `ruta_relativa:sha256(contenido)` de cada archivo (ordenados por ruta) — un árbol de hashes tipo
/// Merkle. Detecta cualquier cambio de contenido o de rutas; ignora `.git` (el historial no es parte
/// del paquete). Devuelve `sha256:<hex>`. Memoria acotada (no concatena los contenidos).
///
/// **Insensible al fin de línea** (M166): cada `\r\n` cuenta como `\n` antes de hashear, así que
/// un checkout convertido a CRLF por git en Windows —o un paquete publicado desde Windows— produce
/// el MISMO hash que el árbol con LF. Un paquete sin `\r\n` (todos los oficiales) conserva su hash
/// histórico. Un `\r` suelto NO se toca: solo se normaliza la secuencia CRLF.
pub fn hash_package(dir: &Path) -> Result<String, String> {
    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    collect_files(dir, dir, &mut files)?;
    files.sort();
    let mut summary = String::new();
    for (rel, abs) in &files {
        let content = std::fs::read(abs)
            .map_err(|e| format!("could not read '{}': {e}", abs.display()))?;
        summary.push_str(rel);
        summary.push(':');
        summary.push_str(&crate::sha256::sha256_hex(&normalize_newlines(&content)));
        summary.push('\n');
    }
    Ok(format!("sha256:{}", crate::sha256::sha256_hex(summary.as_bytes())))
}

/// `\r\n` → `\n`, byte a byte (sin tocar `\r` sueltos ni exigir UTF-8). Devuelve el mismo buffer
/// prestado si no hay nada que normalizar (el caso de todo paquete publicado desde unix).
fn normalize_newlines(content: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if !content.contains(&b'\r') {
        return std::borrow::Cow::Borrowed(content);
    }
    let mut out = Vec::with_capacity(content.len());
    let mut i = 0;
    while i < content.len() {
        if content[i] == b'\r' && content.get(i + 1) == Some(&b'\n') {
            i += 1; // salta el \r; el \n se copia en la vuelta siguiente
            continue;
        }
        out.push(content[i]);
        i += 1;
    }
    std::borrow::Cow::Owned(out)
}

/// Recolecta recursivamente los archivos bajo `dir` como `(ruta_relativa_a_base, ruta_absoluta)`,
/// saltando `.git`. Las rutas usan `/` (portable y determinista entre plataformas).
pub(crate) fn collect_files(
    base: &Path,
    dir: &Path,
    out: &mut Vec<(String, std::path::PathBuf)>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("could not list '{}': {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("error listando '{}': {e}", dir.display()))?;
        if entry.file_name() == *".git" {
            continue; // el historial de git no es parte del contenido del paquete
        }
        let path = entry.path();
        if path.is_dir() {
            collect_files(base, &path, out)?;
        } else {
            let rel = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

// ── Lockfile `ray.lock` ───────────────────────────────────────────────────────────────

/// Una entrada de `ray.lock`: qué se descargó (url + ref), a qué commit resolvió, y el hash de su
/// contenido (para verificar la integridad en cada build, M39c-2b).
#[derive(Debug, Clone, PartialEq)]
pub struct LockEntry {
    pub name: String,
    pub url: String,
    pub git_ref: String,
    pub commit: String,
    pub hash: String,
}

/// Lee `ray.lock` de `root` a un mapa `nombre → entrada`. Vacío si no existe. Formato: secciones
/// `[nombre]` con `clave = "valor"` (el mismo subconjunto de TOML que `ray.toml`).
fn read_lock(root: &Path) -> Result<std::collections::HashMap<String, LockEntry>, String> {
    let path = root.join("ray.lock");
    let Ok(source) = std::fs::read_to_string(&path) else {
        return Ok(std::collections::HashMap::new()); // sin lock aún → mapa vacío
    };
    let mut map = std::collections::HashMap::new();
    let mut current: Option<LockEntry> = None;
    let close = |current: &mut Option<LockEntry>, map: &mut std::collections::HashMap<String, LockEntry>| {
        if let Some(e) = current.take() {
            map.insert(e.name.clone(), e);
        }
    };
    for (i, line) in source.lines().enumerate() {
        let line = line.split_once('#').map_or(line, |(a, _)| a).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            close(&mut current, &mut map);
            let name = rest.strip_suffix(']')
                .ok_or_else(|| format!("ray.lock:{}: header without ']'", i + 1))?;
            current = Some(LockEntry {
                name: name.trim().to_string(),
                url: String::new(), git_ref: String::new(), commit: String::new(), hash: String::new(),
            });
            continue;
        }
        let (key, value) = line.split_once('=')
            .ok_or_else(|| format!("ray.lock:{}: expected 'key = value'", i + 1))?;
        let value = value.trim().strip_prefix('"').and_then(|v| v.strip_suffix('"'))
            .ok_or_else(|| format!("ray.lock:{}: the value must be in quotes", i + 1))?;
        let Some(e) = current.as_mut() else {
            return Err(format!("ray.lock:{}: key outside a [name] section", i + 1));
        };
        match key.trim() {
            "url" => e.url = value.to_string(),
            "ref" => e.git_ref = value.to_string(),
            "commit" => e.commit = value.to_string(),
            "hash" => e.hash = value.to_string(),
            _ => {} // claves desconocidas se ignoran (extensibilidad)
        }
    }
    close(&mut current, &mut map);
    Ok(map)
}

/// Los nombres presentes en `ray.lock` (M51f): tras `ray remove` + re-resolver, dice si la caché
/// `.ray-deps/<nombre>` sigue en uso (el paquete puede seguir siendo transitiva de otra dep).
pub fn locked_names(root: &Path) -> Vec<String> {
    read_lock(root).map(|m| m.keys().cloned().collect()).unwrap_or_default()
}

/// M367: las dependencias del proyecto `m` PRESENTES en disco, como `(nombre, directorio)`:
/// cada `nombre = "path:<dir>"` (o su copia `.ray-path-deps/<dir>` en un dispositivo de
/// `ray dev --device`) y cada paquete cacheado en `.ray-deps/<nombre>/` (git/registro, incluidas
/// las transitivas; sin el `.index`). Un paquete por ruta gana al cacheado del mismo nombre. Las
/// consulta `[native] embed`: los assets de una dependencia entran al espacio embed bajo su
/// nombre. No descarga nada.
pub fn dependency_packages(m: &Manifest) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for (name, spec) in &m.dependencies {
        if let Some(p) = path_of_path_dep(spec) {
            let mut dir = m.root.join(p);
            if !dir.is_dir()
                && let Some(base) = Path::new(p).file_name()
            {
                dir = m.root.join(".ray-path-deps").join(base);
            }
            if dir.join("ray.toml").is_file() {
                out.push((name.clone(), dir));
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(m.root.join(".ray-deps")) {
        let mut cached: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        cached.sort();
        for dir in cached {
            let Some(name) = dir.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            if name.starts_with('.') || !dir.join("ray.toml").is_file() || out.iter().any(|(n, _)| *n == name) {
                continue;
            }
            out.push((name, dir));
        }
    }
    out
}

/// M369: el paquete web (`[web] package`) de una dependencia: su nombre npm (el `name` de su
/// `package.json`) y el directorio que lo contiene.
#[derive(Debug, Clone, PartialEq)]
pub struct WebPackage {
    /// El nombre de la dependencia en `[dependencies]` (`ray_ds`).
    pub dependency: String,
    /// El nombre npm (`@ray-ds/elements`): la ruta bajo `node_modules/` en el espacio embed, en
    /// `ray://app/` y en el disco de la app.
    pub name: String,
    /// El directorio del paquete web (el que contiene su `package.json`).
    pub dir: PathBuf,
}

/// M369: el paquete web que declara el `ray.toml` `dm` de la dependencia `dependency` (en `dir`),
/// o `None` si no declara `[web] package`. Un directorio que no existe, sin `package.json` o con
/// un `name` que no es un nombre npm válido es un error del paquete.
pub fn web_package_of(dependency: &str, dir: &Path, dm: &Manifest) -> Result<Option<WebPackage>, String> {
    let Some(rel) = &dm.web_package else { return Ok(None) };
    let web = dir.join(rel);
    let pj = web.join("package.json");
    let text = std::fs::read_to_string(&pj).map_err(|_| {
        format!("the [web] package of dependency '{dependency}' has no package.json: '{}'", pj.display())
    })?;
    let json = crate::lsp::json::parse(&text)
        .map_err(|e| format!("the package.json of dependency '{dependency}' is not valid JSON ({e}): '{}'", pj.display()))?;
    let name = json.get("name").and_then(|n| n.as_str()).unwrap_or("");
    if !valid_npm_name(name) {
        return Err(format!("the package.json of dependency '{dependency}' needs a valid npm \"name\" (got '{name}'): '{}'", pj.display()));
    }
    let dir = web.canonicalize().unwrap_or(web);
    Ok(Some(WebPackage { dependency: dependency.to_string(), name: name.to_string(), dir }))
}

/// M369: los paquetes web de las dependencias del proyecto `m` presentes en disco, y los errores
/// de los que están rotos (que se omiten).
pub fn web_packages(m: &Manifest) -> (Vec<WebPackage>, Vec<String>) {
    let (mut out, mut errors) = (Vec::new(), Vec::new());
    for (name, dir) in dependency_packages(m) {
        let Ok(Some(dm)) = Manifest::load(&dir) else { continue };
        match web_package_of(&name, &dir, &dm) {
            Ok(Some(w)) => out.push(w),
            Ok(None) => {}
            Err(e) => errors.push(e),
        }
    }
    (out, errors)
}

/// M369: ¿`name` es un nombre de paquete npm (`pkg` o `@scope/pkg`; minúsculas, dígitos y
/// `-._~`, sin empezar por `.` o `_`)? Es una ruta bajo `node_modules/`: nunca sube de nivel.
pub fn valid_npm_name(name: &str) -> bool {
    fn part(p: &str) -> bool {
        !p.is_empty()
            && !p.starts_with('.')
            && !p.starts_with('_')
            && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-._~".contains(c))
    }
    if name.is_empty() || name.len() > 214 {
        return false;
    }
    match name.strip_prefix('@') {
        Some(scoped) => matches!(scoped.split_once('/'), Some((scope, pkg)) if part(scope) && part(pkg)),
        None => part(name),
    }
}

/// M369: enlaza cada paquete web en `<root>/node_modules/<nombre npm>` (symlink; junction en
/// Windows) para que el editor y las herramientas de JS resuelvan `import "@ray-ds/elements/…"`
/// con sus tipos, igual que en un proyecto npm — la misma ruta sin importar si la dependencia es
/// `path:` o está en `.ray-deps/`, y siempre al día porque no es una copia. Un enlace a otro sitio
/// se rehace; algo que NO es un enlace (un paquete instalado con npm) no se toca. Los enlaces
/// colgantes que quedan en `node_modules/` (una dependencia quitada) se retiran. Devuelve avisos.
pub fn link_web_packages(root: &Path, packages: &[WebPackage]) -> Vec<String> {
    let mut notes = Vec::new();
    let modules = root.join("node_modules");
    prune_dangling_links(&modules);
    for p in packages {
        let link = modules.join(&p.name);
        match std::fs::symlink_metadata(&link) {
            Ok(meta) if is_link(&meta) => {
                if std::fs::canonicalize(&link).ok().as_deref() == Some(p.dir.as_path()) {
                    continue;
                }
                if let Err(e) = remove_link(&link) {
                    notes.push(format!("could not replace the link '{}': {e}", link.display()));
                    continue;
                }
            }
            Ok(_) => {
                notes.push(format!(
                    "node_modules/{} is not a link made by ray (installed with npm?): left as is; the editor sees that copy, not dependency '{}'",
                    p.name, p.dependency
                ));
                continue;
            }
            Err(_) => {}
        }
        if let Some(parent) = link.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            notes.push(format!("could not create '{}': {e}", parent.display()));
            continue;
        }
        if let Err(e) = make_dir_link(&p.dir, &link) {
            notes.push(format!("could not link '{}' to '{}': {e}", link.display(), p.dir.display()));
        }
    }
    notes
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        // Una junction no es symlink para std: se reconoce por el atributo de punto de reanálisis.
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        return meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    }
    #[allow(unreachable_code)]
    false
}

fn remove_link(link: &Path) -> std::io::Result<()> {
    // Un symlink a directorio se borra como archivo en Unix y como directorio en Windows (también
    // la junction); `remove_dir` sobre un enlace nunca toca el contenido del destino.
    std::fs::remove_file(link).or_else(|_| std::fs::remove_dir(link))
}

#[cfg(unix)]
fn make_dir_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn make_dir_link(target: &Path, link: &Path) -> std::io::Result<()> {
    // Un symlink pide modo desarrollador o privilegios; la junction no, y basta para un dir local.
    if std::os::windows::fs::symlink_dir(target, link).is_ok() {
        return Ok(());
    }
    let status = Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(link).arg(target).output()?;
    if status.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(String::from_utf8_lossy(&status.stderr).trim().to_string()))
    }
}

#[cfg(not(any(unix, windows)))]
fn make_dir_link(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("links are not supported on this platform"))
}

/// Retira de `node_modules/` (y de cada `@scope/`) los enlaces cuyo destino ya no existe.
fn prune_dangling_links(modules: &Path) {
    let Ok(rd) = std::fs::read_dir(modules) else { return };
    for e in rd.flatten() {
        let path = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if is_link(&meta) {
            if !path.exists() {
                let _ = remove_link(&path);
            }
        } else if meta.is_dir() && e.file_name().to_string_lossy().starts_with('@') {
            prune_dangling_links(&path);
            let _ = std::fs::remove_dir(&path); // solo si quedó vacío
        }
    }
}

/// Las raíces de módulos de dependencias para el proyecto que contiene `dir`: el caché
/// `.ray-deps/` (git/registro, si existe) y el **padre** de cada dependencia por ruta
/// (`nombre = "path:<dir>"` — el loader busca `<raíz>/<nombre>/…`). No descarga nada: usa lo que
/// haya en disco (por eso sirve también para el LSP, que no debe tocar la red al diagnosticar).
/// Compartida por el CLI (`ray run/build/…`) y el LSP → un archivo diagnostica con las MISMAS
/// raíces con las que corre.
pub fn dependency_roots_for(dir: &Path) -> DepRoots {
    let root = Manifest::find(dir)
        .and_then(|toml| toml.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| dir.to_path_buf());
    let cache = root.join(".ray-deps");
    let mut roots = DepRoots::default();
    if cache.is_dir() {
        roots.push_dir(cache);
    }
    if let Ok(Some(m)) = Manifest::load(dir) {
        for (name, spec) in &m.dependencies {
            if let Some(p) = path_of_path_dep(spec) {
                let mut pdir = m.root.join(p);
                // En un dispositivo de `ray dev --device` la dependencia viaja copiada bajo
                // `.ray-path-deps/<dir>` (D4).
                if !pdir.is_dir()
                    && let Some(base) = Path::new(p).file_name()
                {
                    pdir = m.root.join(".ray-path-deps").join(base);
                }
                if pdir.exists() {
                    // M383 (ray-elements #135): la dependencia se importa por su CLAVE
                    // (`ray_ds = "path:../lib/ray-ds"` → `import ray_ds/bridge;`), se llame como se
                    // llame el directorio. El padre sigue entrando como directorio-raíz (los
                    // imports por nombre de directorio y las hermanas de un monorepo).
                    roots.push_package(name, pdir.clone());
                    // rayhotel #490: si el paquete se llama de otra forma que su clave, sus
                    // módulos (que se importan entre sí por el nombre) se traducen a la clave.
                    if let Ok(Some(dep_manifest)) = crate::manifest::Manifest::load(&pdir) {
                        roots.push_own_name(name, &dep_manifest.name);
                    }
                    if let Some(parent) = pdir.parent().map(Path::to_path_buf) {
                        roots.push_dir(parent);
                    }
                }
            }
        }
        // M383 (ray-elements #142): el propio proyecto, por su `[package] name`: dentro de un
        // paquete, `import pkg/version;` resuelve a su raíz aunque el clon se llame `checkout/`
        // — la misma forma con que lo importa un consumidor, válida siempre.
        roots.push_package(&m.name, m.root.clone());
        // Un ray.toml cuyo `entry` NO existe es un PAQUETE-LIBRERÍA (packages/net, packages/web…):
        // sus archivos se importan por el nombre del paquete (`import net/trace` desde dentro de
        // packages/net) y entre hermanas del monorepo (`import net/webserver` desde packages/web).
        // Se resuelven añadiendo el PADRE del paquete como raíz — la misma forma que ya tiene la
        // caché `.ray-deps/` (raíz que contiene los paquetes por nombre). Un proyecto-aplicación
        // (entry presente) no se ensancha.
        if !m.entry_path().is_file()
            && let Some(parent) = m.root.parent().map(Path::to_path_buf)
        {
            roots.push_dir(parent);
        }
        // M309 (findings #61): un paquete cuyo directorio se llama como él (`libs/grpc` con
        // `name = "grpc"`) se resuelve por su propio nombre desde dentro — sus módulos se importan
        // entre sí como `grpc/h2`, igual que los ve un consumidor — aunque declare `entry` (la
        // heurística "entry = aplicación" lo dejaba fuera y el rodeo era depender de sí mismo).
        if m.root.file_name().is_some_and(|n| n == m.name.as_str())
            && let Some(parent) = m.root.parent().map(Path::to_path_buf)
        {
            roots.push_dir(parent);
        }
        // M138: un paquete DESCARGADO —su `ray.toml` vive directamente bajo una caché
        // `.ray-deps/`— resuelve a sus dependencias hermanas por la CACHÉ PLANA: el padre entra
        // como raíz aunque el paquete declare `entry` (la cara publicable, M135). Sin esto, la
        // heurística de arriba ("entry presente = aplicación, no se ensancha") dejaba al LSP sin
        // raíz para `import net/…` al abrir un fuente de `.ray-deps/web/` (el paquete espejado
        // declara `entry = "framework.ray"`, que existe) → "module not found" sobre código que
        // `ray run` resuelve bien desde el proyecto consumidor.
        if let Some(parent) = m.root.parent().map(Path::to_path_buf)
            && parent.file_name().is_some_and(|n| n == ".ray-deps")
        {
            roots.push_dir(parent);
        }
        // M113b: en un proyecto-APLICACIÓN, el directorio de la entrada (típicamente `src/`) entra
        // como raíz de RESPALDO. Es la convención que `ray test` ya aplicaba a mano ("la raíz de
        // la entrada como raíz extra") para que un `tests/*.ray` importe los módulos del proyecto
        // (`import fileread;`); al vivir aquí, el LSP (que diagnostica con estas mismas raíces) y
        // `ray run tests/x.ray` resuelven IGUAL que `ray test` — antes el editor marcaba "module
        // not found" sobre un test que corría en verde. Va al final: para un archivo de `src/` la
        // raíz de su propia entrada ya manda, esto solo alcanza a los archivos de fuera.
        // (`entry_dir == dir` se salta: es la raíz propia del archivo que pregunta — el loader ya
        // la tiene primera, y repetirla solo duplicaba la lista en los mensajes de error.)
        if m.entry_path().is_file()
            && let Some(entry_dir) = m.entry_path().parent().map(Path::to_path_buf)
            && entry_dir != dir
        {
            roots.push_dir(entry_dir);
        }
    }
    roots
}

/// Escribe `ray.lock` en `root` con las entradas **ordenadas por nombre** (determinista → diffs
/// limpios en control de versiones). El lockfile SÍ se commitea (fija las versiones para el equipo).
fn write_lock(root: &Path, entries: &mut [LockEntry]) -> Result<(), String> {
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut s = String::from(
        "# ray.lock — locked versions and hashes of the dependencies (generated by 'ray').\n\
         # Committed to the repository. Do not edit by hand.\n",
    );
    for e in entries.iter() {
        s.push_str(&format!(
            "\n[{}]\nurl = \"{}\"\nref = \"{}\"\ncommit = \"{}\"\nhash = \"{}\"\n",
            e.name, e.url, e.git_ref, e.commit, e.hash
        ));
    }
    // M183: idempotente — si el contenido no cambia no se toca el archivo (con `core.autocrlf` git
    // marcaba `ray.lock` modificado en cada `ray run` aunque el blob fuera idéntico).
    let path = root.join("ray.lock");
    if std::fs::read_to_string(&path).is_ok_and(|old| old == s) {
        return Ok(());
    }
    std::fs::write(&path, s).map_err(|e| format!("could not write 'ray.lock': {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M369: nombres npm válidos (una ruta bajo node_modules/ que nunca sube de nivel).
    #[test]
    fn npm_names_are_validated() {
        for ok in ["elements", "@ray-ds/elements", "a.b-c_d~e", "x1"] {
            assert!(valid_npm_name(ok), "{ok}");
        }
        for bad in ["", "@ray-ds", "@/x", "@a/", "../x", "@a/../b", "Upper", ".hidden", "_x", "a/b", "@a/b/c", "a b"] {
            assert!(!valid_npm_name(bad), "{bad}");
        }
    }

    /// M369: el paquete web de una dependencia se enlaza en node_modules/<nombre npm>; enlazar de
    /// nuevo no cambia nada, un directorio real (npm) no se toca y un enlace colgante se retira.
    #[cfg(unix)]
    #[test]
    fn web_packages_are_linked_into_node_modules() {
        let base = std::env::temp_dir().join(format!("ray_web_link_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let app = base.join("app");
        let ds = base.join("ds");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(ds.join("web")).unwrap();
        std::fs::write(ds.join("ray.toml"), "[package]\nname = \"ds\"\nversion = \"0.1.0\"\n\n[web]\npackage = \"web\"\n").unwrap();
        std::fs::write(ds.join("web/package.json"), r#"{"name": "@ds/elements", "exports": {".": "./index.js"}}"#).unwrap();
        std::fs::write(app.join("ray.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nds = \"path:../ds\"\n").unwrap();
        let m = Manifest::load(&app).unwrap().unwrap();
        let pkgs = web_packages(&m).0;
        assert_eq!(pkgs.len(), 1);
        assert_eq!((pkgs[0].dependency.as_str(), pkgs[0].name.as_str()), ("ds", "@ds/elements"));
        assert!(link_web_packages(&app, &pkgs).is_empty());
        assert!(link_web_packages(&app, &pkgs).is_empty());
        let link = app.join("node_modules/@ds/elements");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert!(link.join("package.json").is_file());
        // Quitada la dependencia, su enlace colgante (y el @scope vacío) se retiran.
        std::fs::remove_dir_all(ds.join("web")).unwrap();
        assert!(link_web_packages(&app, &[]).is_empty());
        assert!(!app.join("node_modules/@ds").exists());
        // Un paquete instalado con npm (un directorio real) se respeta, con un aviso.
        std::fs::create_dir_all(ds.join("web")).unwrap();
        std::fs::write(ds.join("web/package.json"), r#"{"name": "@ds/elements"}"#).unwrap();
        std::fs::create_dir_all(&link).unwrap();
        let notes = link_web_packages(&app, &web_packages(&m).0);
        assert!(notes.len() == 1 && notes[0].contains("not a link made by ray"), "{notes:?}");
        // Un package.json sin nombre npm válido es un error del paquete.
        std::fs::write(ds.join("web/package.json"), r#"{"name": "../x"}"#).unwrap();
        let (pkgs, errors) = web_packages(&m);
        assert!(pkgs.is_empty() && errors.len() == 1 && errors[0].contains("valid npm"), "{errors:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// M166: el hash de contenido no cambia si git reescribió los saltos de línea a CRLF (Windows,
    /// `core.autocrlf=true`); y un `\r` suelto (no seguido de `\n`) sí cuenta como contenido.
    #[test]
    fn hash_package_ignores_crlf_line_endings() {
        let base = std::env::temp_dir().join(format!("ray_hash_crlf_{}", std::process::id()));
        let lf = base.join("lf");
        let crlf = base.join("crlf");
        let cr_only = base.join("cr");
        for d in [&lf, &crlf, &cr_only] {
            let _ = std::fs::remove_dir_all(d);
            std::fs::create_dir_all(d.join("src")).unwrap();
        }
        std::fs::write(lf.join("src/a.ray"), "fn main() {\n  print(1);\n}\n").unwrap();
        std::fs::write(crlf.join("src/a.ray"), "fn main() {\r\n  print(1);\r\n}\r\n").unwrap();
        std::fs::write(cr_only.join("src/a.ray"), "fn main() {\r  print(1);\r}\r").unwrap();
        let h_lf = hash_package(&lf).unwrap();
        let h_crlf = hash_package(&crlf).unwrap();
        let h_cr = hash_package(&cr_only).unwrap();
        assert_eq!(h_lf, h_crlf, "CRLF y LF hashean igual");
        assert_ne!(h_lf, h_cr, "un \\r suelto es contenido distinto");
        assert_eq!(normalize_newlines(b"a\r\nb\rc\n").as_ref(), b"a\nb\rc\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn downloaded_package_resolves_siblings_via_the_flat_cache() {
        // M138: el ray.toml de un paquete bajo `.ray-deps/` declara `entry` (la cara publicable),
        // pero sus deps hermanas viven en la caché PLANA → el padre `.ray-deps` debe ser raíz.
        let base = std::env::temp_dir().join(format!("ray-deps-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let web = base.join("store/.ray-deps/web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(base.join("store/.ray-deps/net")).unwrap();
        std::fs::write(
            web.join("ray.toml"),
            "[package]\nname = \"web\"\nversion = \"0.1.0\"\nentry = \"framework.ray\"\n\n\
             [dependencies]\nnet = \"git+https://example/net@v0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(web.join("framework.ray"), "import net/webserver;\n").unwrap();
        std::fs::write(base.join("store/.ray-deps/net/webserver.ray"), "pub fn listen() {}\n").unwrap();

        let roots = dependency_roots_for(&web);
        let cache = base.join("store/.ray-deps");
        assert!(roots.dirs.contains(&cache), "la caché plana es raíz (hermanas por nombre): {roots:?}");
        // La raíz propia del archivo que pregunta no se repite (antes salía duplicada en los
        // mensajes de error del loader: "in: …/web, …/web").
        assert!(!roots.dirs.contains(&web), "sin duplicar la raíz propia: {roots:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// M383 (ray-elements #135/#142): una dependencia `path:` se importa por su CLAVE aunque el
    /// directorio se llame distinto (`ray_ds = "path:../lib/ray-ds"` → `import ray_ds/bridge;`), y
    /// dentro de un paquete `import <name>/x;` resuelve a su raíz aunque el clon se llame `checkout/`.
    #[test]
    fn path_dependencies_import_by_key_and_a_package_by_its_name() {
        let base = std::env::temp_dir().join(format!("ray-deps-by-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = base.join("lib/ray-ds");
        let app = base.join("app");
        std::fs::create_dir_all(lib.join("internal")).unwrap();
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(lib.join("ray.toml"), "[package]\nname = \"ray_ds\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(lib.join("version.ray"), "pub fn version() -> string { \"0.1.0\" }\n").unwrap();
        std::fs::write(lib.join("bridge.ray"), "import ray_ds/version;\npub fn tag() -> string { version.version() }\n").unwrap();
        std::fs::write(lib.join("internal/mod.ray"), "pub fn secret() -> int { 1 }\n").unwrap();
        std::fs::write(lib.join("internal/deep.ray"), "pub fn x() -> int { 2 }\n").unwrap();
        std::fs::write(app.join("ray.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.ray\"\n\n[dependencies]\nray_ds = \"path:../lib/ray-ds\"\n").unwrap();
        std::fs::write(app.join("src/main.ray"), "import ray_ds/bridge;\nfn main() -> int { bridge.tag().len() }\n").unwrap();

        let roots = dependency_roots_for(&app);
        let same = |a: &Path, b: &Path| a.canonicalize().ok() == b.canonicalize().ok();
        assert!(roots.packages.iter().any(|(n, d)| n == "ray_ds" && same(d, &lib)), "{roots:?}");
        assert!(roots.packages.iter().any(|(n, d)| n == "app" && same(d, &app)), "{roots:?}");
        let loaded = crate::loader::load_with_deps(&app.join("src/main.ray"), &roots);
        assert!(loaded.is_ok(), "{:?}", loaded.err().map(|e| e.message));
        // La cápsula del paquete sigue cerrada por la clave.
        std::fs::write(app.join("src/main.ray"), "import ray_ds/internal/deep;\nfn main() -> int { deep.x() }\n").unwrap();
        let e = crate::loader::load_with_deps(&app.join("src/main.ray"), &roots).err().expect("debe fallar");
        assert!(e.message.contains("internal to capsule 'ray_ds/internal'"), "{}", e.message);
        // Un módulo inexistente lista el paquete declarado y dónde se buscó.
        std::fs::write(app.join("src/main.ray"), "import ray_ds/nope;\nfn main() -> int { 0 }\n").unwrap();
        let e = crate::loader::load_with_deps(&app.join("src/main.ray"), &roots).err().expect("debe fallar");
        assert!(e.message.contains("packages: ray_ds=") && e.message.contains("app="), "{}", e.message);

        // Dentro de un clon del paquete con otro nombre de directorio, `import ray_ds/version;` vale.
        let checkout = base.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        for f in ["ray.toml", "version.ray", "bridge.ray"] {
            std::fs::copy(lib.join(f), checkout.join(f)).unwrap();
        }
        let roots = dependency_roots_for(&checkout);
        assert!(roots.packages.iter().any(|(n, d)| n == "ray_ds" && same(d, &checkout)), "{roots:?}");
        let loaded = crate::loader::load_with_deps(&checkout.join("bridge.ray"), &roots);
        assert!(loaded.is_ok(), "{:?}", loaded.err().map(|e| e.message));
        // El completion de imports ofrece los módulos del paquete por su clave.
        let mods = crate::loader::available_modules(&dependency_roots_for(&app), &app.join("src/main.ray"));
        assert!(mods.iter().any(|m| m == "ray_ds/bridge"), "{mods:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn index_precedence_env_toml_official_default() {
        // M136: RAY_INDEX → [registry] index → índice oficial. Vacío = opt-out en ambos niveles.
        let s = |v: &str| Some(v.to_string());
        // Sin nada configurado → el índice oficial por defecto.
        assert_eq!(resolve_index_raw(None, None), s(OFFICIAL_INDEX));
        // El ray.toml decide sobre el default; la variable decide sobre ambos.
        assert_eq!(resolve_index_raw(None, Some("./idx")), s("./idx"));
        assert_eq!(resolve_index_raw(s("/env/idx"), Some("./idx")), s("/env/idx"));
        // Opt-out explícito: `index = ""` en ray.toml, o RAY_INDEX declarado vacío.
        assert_eq!(resolve_index_raw(None, Some("")), None);
        assert_eq!(resolve_index_raw(None, Some("  ")), None);
        assert_eq!(resolve_index_raw(s(""), Some("./idx")), None);
        // El default oficial es una spec remota git (se clona/cachea como cualquier M51c).
        assert!(OFFICIAL_INDEX.starts_with("git+https://"));
    }

    #[test]
    fn validates_package_names() {
        // M51d: el nombre construye rutas (caché/índice) → charset estricto.
        assert!(valid_package_name("geo"));
        assert!(valid_package_name("mi-package_2"));
        assert!(valid_package_name("9lives"));
        assert!(!valid_package_name(""));
        assert!(!valid_package_name("../evil"));
        assert!(!valid_package_name("a/b"));
        assert!(!valid_package_name("a.b"));
        assert!(!valid_package_name("-a")); // no empieza por alfanumérico
        assert!(!valid_package_name("with spaces"));
    }

    #[test]
    fn rewrites_url_to_the_mirror() {
        // M90.1: `prefijo/<url-sin-esquema>`; el prefijo puede llevar `/` final y la URL puede no
        // tener esquema (se usa tal cual).
        assert_eq!(
            mirror_url("https://github.com/u/geo", "https://mirror.corp/git"),
            "https://mirror.corp/git/github.com/u/geo"
        );
        assert_eq!(
            mirror_url("ssh://git@host/geo", "https://mirror.corp/git/"),
            "https://mirror.corp/git/git@host/geo"
        );
        assert_eq!(
            mirror_url("file:///tmp/repos/geo", "file:///tmp/mirror"),
            "file:///tmp/mirror/tmp/repos/geo"
        );
    }

    #[test]
    fn parses_spec_git() {
        let s = parse_spec("git+https://ejemplo/geo@v1.0").unwrap();
        assert_eq!(s.url, "https://ejemplo/geo");
        assert_eq!(s.git_ref, "v1.0");
    }

    #[test]
    fn distinguishes_path_dep_from_git() {
        // M40.8a: una path-dep se reconoce por el prefijo `path:` y NO es una git spec.
        assert_eq!(path_of_path_dep("path:../pkgs/net"), Some("../pkgs/net"));
        assert_eq!(path_of_path_dep("path:  packages/web  "), Some("packages/web"));
        assert_eq!(path_of_path_dep("git+https://x/geo@v1"), None);
        assert!(parse_spec("path:../pkgs/net").is_err()); // no es git → parse_spec la rechaza
    }

    #[test]
    fn spec_con_arroba_en_la_url() {
        // Se parte por el ÚLTIMO `@`: `usuario@host` no confunde a la ref.
        let s = parse_spec("git+ssh://git@host/geo@v2").unwrap();
        assert_eq!(s.url, "ssh://git@host/geo");
        assert_eq!(s.git_ref, "v2");
    }

    #[test]
    fn spec_errors() {
        assert!(parse_spec("https://x/geo@v1").unwrap_err().contains("git+"));
        assert!(parse_spec("git+https://x/geo").unwrap_err().contains("does not fix a version"));
        assert!(parse_spec("git+@v1").unwrap_err().contains("malformed"));
    }

    #[test]
    fn parses_semver() {
        use crate::semver::Version;
        assert_eq!(semver("v1.2.3"), Some(Version::new(1, 2, 3)));
        assert_eq!(semver("1.2"), Some(Version::new(1, 2, 0)));
        // M51e: la pre-release ya NO se recorta (v2.0.0-rc1 < v2.0.0 para mvs/lock-pinning).
        assert_eq!(
            semver("v2.0.0-rc1"),
            Some(Version { major: 2, minor: 0, patch: 0, pre: Some("rc1".to_string()) })
        );
        assert!(semver("v2.0.0-rc1") < semver("v2.0.0"));
        assert_eq!(semver("main"), None);
        assert_eq!(semver("abc123def"), None); // un commit no es semver
    }

    #[test]
    fn a_version_outside_a_requested_range_is_reported() {
        // #405: `db` pide `net = "^0.13.0"` y el proyecto `^0.15.0` → se usa 0.15 y `db` se entera.
        let requests = vec![
            ("ray.toml".to_string(), "^0.15.0".to_string()),
            ("db".to_string(), "^0.13.0".to_string()),
            ("llm".to_string(), "0.5.0".to_string()), // exacto: lo cubre la nota del MVS
            ("geo".to_string(), "git+https://host/net@v0.1.0".to_string()),
            ("web".to_string(), "*".to_string()),
        ];
        assert_eq!(unsatisfied_ranges(&requests, "v0.15.0"), vec![("db", "^0.13.0")]);
        assert_eq!(unsatisfied_ranges(&requests, "v0.13.4"), vec![("ray.toml", "^0.15.0")]);
        // Un ref que no es semver no se compara.
        assert!(unsatisfied_ranges(&requests, "main").is_empty());
    }

    #[test]
    fn mvs_picks_or_fails() {
        let a = GitSpec { url: "u".into(), git_ref: "v1.0.0".into() };
        let b = GitSpec { url: "u".into(), git_ref: "v2.1.0".into() };
        // Misma URL, semver → gana el mayor.
        assert_eq!(mvs("x", &a, &b).unwrap(), b);
        assert_eq!(mvs("x", &b, &a).unwrap(), b);
        // URLs distintas → error (caché plana, un slot por nombre).
        let c = GitSpec { url: "other".into(), git_ref: "v3.0.0".into() };
        assert!(mvs("x", &a, &c).unwrap_err().contains("conflict"));
        // Ref no semver → error.
        let d = GitSpec { url: "u".into(), git_ref: "main".into() };
        assert!(mvs("x", &a, &d).unwrap_err().contains("conflict"));
    }
}
