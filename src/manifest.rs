//! El manifiesto de proyecto `ray.toml` (M39b).
//!
//! Un proyecto raylang es un directorio con un `ray.toml` en su raíz. El manifiesto declara
//! el paquete (`name`, `version`, `entry` opcional), sus dependencias y, opcionalmente, el estilo
//! de indentación del formateador (`[fmt] indent_style`/`indent_size`, que `ray fmt` respeta como
//! *fallback* de `.editorconfig`). Este módulo lo **encuentra** (subiendo desde el directorio actual,
//! como `cargo`/`git`) y lo **parsea**.
//!
//! **El parser es un lector TOML mínimo en Rust**, no la librería `toml.ray` de M32.2: el CLI
//! necesita leer la config *antes* de ejecutar nada, así que arrancar el intérprete solo para
//! parsear un archivo de configuración sería circular. El subconjunto soportado —secciones
//! `[tabla]`, `clave = "cadena"`, comentarios `#`— es todo lo que `ray.toml` usa; nada de
//! tablas anidadas, arrays ni tipos no-string (las specs de dependencia son cadenas).
//!
//! Las **dependencias** se parsean pero aún no se resuelven (eso es M39c); un manifiesto con
//! dependencias no vacías produce un aviso claro al construir/ejecutar.

use std::path::{Path, PathBuf};

/// El manifiesto parseado de un proyecto.
/// Un valor de `[app.plist]` (M209): cadena, booleano o, desde M324 (ray808 #18), un array de
/// cadenas (`UIBackgroundModes = ["audio"]`).
#[derive(Debug, Clone, PartialEq)]
pub enum PlistValue {
    Str(String),
    Bool(bool),
    Array(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    /// M309 (findings #65): `[package] raylang = "1.27.12"` — la versión MÍNIMA del lenguaje que el
    /// proyecto exige. Un toolchain más viejo se niega; uno de desarrollo (`+dev.<sha>`) avisa de
    /// que lo que compila aquí puede no compilar con esa release.
    pub raylang: Option<String>,
    /// El archivo de entrada del programa, relativo a la raíz. Por defecto `src/main.ray`.
    pub entry: String,
    /// M360 (rayauth R36): ¿`[package] entry` venía ESCRITO en el manifiesto? Sin él y sin
    /// `src/main.ray` el paquete es una LIBRERÍA: `check`/`test` recorren sus módulos y
    /// `run`/`build` lo explican en vez de «nonexistent entry».
    pub entry_declared: bool,
    /// M268: `[package] description` — una línea que dice qué es el paquete; va al índice
    /// (`<nombre>.meta.toml`) al publicar y la muestra `ray search`.
    pub description: Option<String>,
    /// M268: `[package] keywords` — palabras por las que `ray search` encuentra el paquete
    /// (`["http", "sse"]` o `"http, sse"`).
    pub keywords: Vec<String>,
    /// `(nombre, spec)` de cada dependencia declarada (spec = URL git + tag, resuelto en M39c).
    pub dependencies: Vec<(String, String)>,
    /// El directorio que contiene el `ray.toml` (la raíz del proyecto).
    pub root: PathBuf,
    /// `[fmt] indent_style` — `"space"` o `"tab"`. Lo usa `ray fmt` para la sangría. `None` = no
    /// declarado (cae a `.editorconfig` o al canónico de 4 espacios).
    pub indent_style: Option<String>,
    /// `[fmt] indent_size` — nº de espacios por nivel (si `indent_style = "space"`). `None` = no declarado.
    pub indent_size: Option<usize>,
    /// `[registry] index` — el **índice de paquetes** para resolver dependencias por nombre (M51). Un
    /// directorio local (M51a) o una URL git del repo del índice (M51c). Relativo a la raíz del
    /// proyecto si no es absoluto. `None` = no declarado → se usa el índice **oficial** por defecto
    /// (M136, `deps::OFFICIAL_INDEX`); `Some("")` (`index = ""`) = opt-out explícito (sin índice,
    /// solo deps git/`path:`). Lo puede sobrescribir la variable de entorno `RAY_INDEX`.
    pub registry_index: Option<String>,
    /// `[registry] mirror` — **mirror de paquetes** (M90.1): un prefijo de URL que reescribe la URL
    /// git de cada paquete al descargarlo (`prefijo/<url-sin-esquema>`). NO es otro índice (mismo
    /// índice, otra URL de descarga); el hash publicado verifica igual. Si el mirror falla, se cae a
    /// la URL original. Lo puede sobrescribir la variable de entorno `RAY_MIRROR`.
    pub registry_mirror: Option<String>,
    /// `[native] without` — subsistemas con-crate (crypto/tls/sqlite/mimalloc/ahash) a EXCLUIR del binario nativo
    /// (`ray build --native`), como política estable del proyecto. Equivale a `--without` pero versionado
    /// con el repo (builds herméticos/policy). El flag `--without` de CLI se UNE a esta lista. Vacío = sin
    /// exclusión. Ver docs/transpilador-nativo.md §3.3.
    pub native_without: Vec<String>,
    /// M147: `[native] embed` — directorios de assets embebidos en el binario nativo (y el
    /// espacio de nombres de `std/embed` en todos los motores). Vacío si no hay `[native]`.
    pub native_embed: Vec<String>,
    /// ray-daw #478: `[native] link_dirs` — carpetas (relativas a la raíz) donde el enlazador
    /// del binario nativo —y el cargador de la VM— buscan las librerías de un `extern "lib"`
    /// propias del proyecto (un puente en C compilado junto a la app). Vacío si no hay.
    pub native_link_dirs: Vec<String>,
    /// DESIGN §532: `[tls] post_quantum` — `false` quita del handshake TLS el intercambio de claves
    /// híbrido post-cuántico; sin la clave, va encendido.
    pub tls_post_quantum: Option<bool>,
    /// El `ray.toml` declara la sección `[native]`: el proyecto se construye como binario nativo,
    /// así que `ray check` avisa también de lo que el nativo no soporta (ray-sublime #584).
    pub has_native: bool,
    /// M369: `[web] package = "web"` — el directorio (relativo a la raíz) con un paquete npm
    /// (`package.json` con `name` y `exports`) que el PAQUETE ofrece a las apps que dependen de
    /// él: entra al espacio embed como `node_modules/<nombre npm>/…`, `std/ui` lo sirve en
    /// `ray://app/node_modules/<nombre npm>/` con un import map, y la CLI lo enlaza en
    /// `node_modules/` de la app para el editor. `None` = el paquete no trae paquete web.
    pub web_package: Option<String>,
    /// `[dev] listen` — dirección `host:port` que `ray dev` **pre-abre y retiene** entre reinicios
    /// (socket-activation, M92.3): el hijo la ADOPTA en vez de re-bind → cero conexiones rechazadas. El
    /// flag `--port`/`--listen` de la CLI la sobrescribe. `None` = sin socket retenido (bind por reinicio).
    pub dev_listen: Option<String>,
    /// M263 (IDEAS §91): `[frontend]` — el frontend web del proyecto construido con un bundler
    /// externo (Vite, Parcel, …). `None` = sin sección. Ver `Frontend`.
    pub frontend: Option<Frontend>,
    /// M156: `[android] application_id` — el identificador de la app Android que `ray bundle
    /// --android` escribe en el build.gradle generado. `None` = `org.raylang.<name>`.
    pub android_application_id: Option<String>,
    /// M155: `[app] copyright` — la línea de copyright del panel About (el bundle la escribe
    /// como `NSHumanReadableCopyright` en el Info.plist del .app). `None` = sin copyright.
    pub app_copyright: Option<String>,
    /// M208 (feedback 25 de ray-remote): `[app] name` / `icon` / `id` — lo que `ray bundle` tomaba
    /// solo de la línea de órdenes (`--name`, `--icon`, `--id`) se declara UNA vez aquí; los flags
    /// siguen mandando si se dan. `icon` es relativo a la raíz del proyecto.
    pub app_name: Option<String>,
    /// ray-sublime #454: `[app] display_name` — el nombre VISIBLE de la app (barra de menú, Dock,
    /// lanzador, propiedades del exe, etiqueta en el móvil) cuando difiere del identificador:
    /// `name` sigue dando el binario, la carpeta del bundle, los artefactos y el id por defecto.
    pub app_display_name: Option<String>,
    pub app_icon: Option<String>,
    /// pepa #525: `[app] accent = "#rrggbb"` (y `accent_dark`) — el color de marca con el que
    /// nacen las piezas nativas del teléfono (iOS: el `AccentColor` del catálogo; Android: la
    /// pestaña elegida). `ui.set_accent` lo cambia en ejecución.
    pub app_accent: Option<String>,
    pub app_accent_dark: Option<String>,
    /// ray-daw #452: `[app.macos] icon` — un `.icns` o un `.iconset` hechos a mano para el `.app`
    /// (cada tamaño por separado: la versión simplificada de 16 y 32 px); gana a `icon` en macOS.
    pub app_icon_macos: Option<String>,
    pub app_id: Option<String>,
    /// M247 (IDEAS §89): `[app] public_key` — la clave pública Ed25519 (hex) con la que la app
    /// verifica el manifiesto de actualización (`std/update`); `ray bundle`/`build --native` la
    /// hornean en el binario y `ray run` la lee de aquí. `None` = la app no verifica firmas.
    pub app_public_key: Option<String>,
    /// M249 (IDEAS §89): `[app] sign` — la identidad de firma del bundle: en macOS el nombre del
    /// certificado (`"Developer ID Application: Nombre (TEAM)"`), en Windows el sujeto del
    /// certificado o la ruta de un `.pfx` (contraseña en `RAY_SIGN_PFX_PASSWORD`). Sin ella, el
    /// `.app` va con firma ad-hoc y el `.exe` sin firmar. `RAY_SIGN_IDENTITY` / `--sign` la pisan.
    pub app_sign: Option<String>,
    /// M249: `[app] notary` — el perfil de keychain de `notarytool` (`xcrun notarytool
    /// store-credentials <perfil>`) con el que `ray bundle` notariza y grapa el `.app` firmado.
    /// `RAY_NOTARY_PROFILE` / `--notary` lo pisan.
    pub app_notary: Option<String>,
    /// M249: `[app] entitlements` — ruta (relativa al proyecto) de un plist de entitlements para
    /// la firma con hardened runtime; sin ella, uno vacío (lo que una app raylang necesita).
    pub app_entitlements: Option<String>,
    /// M440 (rayreq #309): `[app.macos] sign / notary / entitlements` — la firma SOLO para el
    /// bundle de macOS. Un proyecto que se libera desde varios sistemas lleva aquí la identidad
    /// de codesign y en `[app.windows] sign` la de signtool; `[app] sign` queda como valor
    /// común (cada plataforma mira primero el suyo y después el común).
    pub app_macos_sign: Option<String>,
    pub app_macos_notary: Option<String>,
    pub app_macos_entitlements: Option<String>,
    /// ray-daw #478: `[app.macos] frameworks` — librerías dinámicas (rutas relativas a la raíz)
    /// que `ray bundle` copia a `Contents/Frameworks` del `.app`, antes de firmar.
    pub app_macos_frameworks: Vec<String>,
    /// M440: `[app.windows] sign` — sujeto del certificado o ruta de un `.pfx` para signtool.
    pub app_windows_sign: Option<String>,
    /// M209 (feedback 26 de ray-remote): `[app.plist]` — claves extra que `ray bundle` vuelca tal
    /// cual al `Info.plist` del `.app` (macOS), en orden de declaración. `"texto"` → `<string>`,
    /// `true`/`false` sin comillas → `<true/>`/`<false/>`. Sin ella, `ray bundle` no daba forma de
    /// declarar `NSLocalNetworkUsageDescription` y el rodeo era `plutil` + `codesign`.
    pub app_plist: Vec<(String, PlistValue)>,
    /// M370 (ray-sublime #120): `[app] opens` — lo que la app sabe abrir, para que el sistema le
    /// entregue archivos y carpetas (soltar sobre el icono, «Abrir con», `open -a App ruta`):
    /// alias (`folder`, `text`, `image`, `any`), extensiones (`.ray`) o UTIs/MIME literales.
    /// `ray bundle` lo escribe como `CFBundleDocumentTypes` (macOS) y `MimeType=` (Linux); lo
    /// abierto llega como eventos `"open"` de `std/ui`.
    pub app_opens: Vec<String>,
    /// M155: `[app] description` — la descripción corta de la app (hoy la usa `ui.set_about`
    /// como referencia documental; el panel la recibe por código). `None` = sin descripción.
    pub app_description: Option<String>,
    /// M151 (raydesk #9): `[ios] development_team` — el team de firma de Apple que `ray bundle
    /// --ios` escribe en el `App.xcconfig` generado (con `CODE_SIGN_STYLE = Automatic`). Sin él,
    /// cada regeneración borraba el team elegido en Xcode. `None` = sin firma declarada (el
    /// bundle además PRESERVA la firma de un xcconfig existente).
    pub ios_development_team: Option<String>,
    /// M324 (ray808 #18): `[ios] background_audio = true` — el shell activa la sesión de audio
    /// `playback` al arrancar y el Info.plist declara `UIBackgroundModes = ["audio"]`: el programa
    /// (y su `std/audio`) sigue sonando con la app en segundo plano y con el interruptor de silencio.
    pub ios_background_audio: bool,
    /// M447 (pepa #334): `[ios] background = "#rrggbb"` (y `background_dark`) — el color de la
    /// pantalla de arranque y de la vista bajo la página (catálogo `LaunchBackground`).
    pub ios_background: Option<String>,
    pub ios_background_dark: Option<String>,
    /// M447 (pepa #336): `[ios] audio_session = "playback" | "playback_mix"` — la categoría de la
    /// sesión de audio que el shell activa al arrancar, separada del modo en segundo plano.
    pub ios_audio_session: Option<String>,
    /// M447 (pepa #331): `[ios] sounds = ["assets/alarm.caf"]` — archivos de sonido copiados al
    /// bundle, para `Notification.sound_name` de std/notify.
    pub ios_sounds: Vec<String>,
    /// M458 (pepa #412): `[app] build = 42` — el número de compilación: `CFBundleVersion` en iOS y
    /// `versionCode` en Android. Las tiendas exigen uno nuevo en cada subida de la misma versión.
    /// `None` = 1.
    pub app_build: Option<u32>,
    /// M458 (pepa #414): `[ios] devices = ["iphone"]` — las familias que declara el shell
    /// (`iphone`, `ipad`). Vacío = las dos, como hasta ahora.
    pub ios_devices: Vec<String>,
    /// M458 (pepa #414): `[ios] orientations = ["portrait"]` — `portrait`, `upside_down`,
    /// `landscape_left`, `landscape_right`. Vacío = las que pasan la validación de la tienda.
    pub ios_orientations: Vec<String>,
    /// M458 (pepa #413): `[ios] privacy_manifest = "assets/PrivacyInfo.xcprivacy"` — sustituye al
    /// manifiesto de privacidad que `ray bundle --ios` genera con lo que usa el runtime.
    pub ios_privacy_manifest: Option<String>,
    /// M458 (pepa #417): `[app.plist.<idioma>]` — los textos del Info.plist en ese idioma
    /// (`<idioma>.lproj/InfoPlist.strings`), en orden de declaración.
    pub app_plist_localized: Vec<(String, Vec<(String, String)>)>,
    /// M447 (pepa #331): `[android] sounds = ["assets/alarm.ogg"]` — a `res/raw/`, para `Channel.sound`.
    pub android_sounds: Vec<String>,
    /// M324 (ray808 #18): `[android] background_audio = true` — al pasar a segundo plano el shell
    /// arranca un *foreground service* de reproducción (notificación mientras dura) para que el
    /// sistema no mate el proceso; lo para al volver.
    pub android_background_audio: bool,
    /// M442 (IDEAS §121): `[android] exact_alarms = true` — el shell declara `SCHEDULE_EXACT_ALARM`
    /// y las notificaciones programadas con `std/notify` usan alarmas exactas cuando el usuario lo
    /// permite («Alarmas y recordatorios» en Ajustes); sin la clave, alarmas inexactas (ventana de
    /// minutos, sin permiso especial). Solo para apps cuya función lo exige (política de Play).
    pub android_exact_alarms: bool,
    /// M465: `[android] record_audio = true` — el shell declara `RECORD_AUDIO` (el micrófono, para
    /// `audio.open_input`); el diálogo de permiso sale la primera vez que el programa abre una entrada.
    pub android_record_audio: bool,
    /// ray-giftcard #557: `[android] camera = true` — el shell declara `CAMERA` y concede la
    /// cámara de `getUserMedia` a la página del programa; el diálogo de permiso sale la primera
    /// vez que la página la pide.
    pub android_camera: bool,
    /// ray-elements #519: `[android] material = true` — el shell enlaza la librería Material
    /// Components de Google y trae los controles nativos que la necesitan (`ui.tab_bar`: la
    /// NavigationBar de Material 3, que no está en el framework de Android). Opt-in porque
    /// añade peso al APK; con ella el build de release pasa por R8.
    pub android_material: bool,
}

impl Manifest {
    /// Busca la raíz del proyecto que contiene `dir`: sube por los ancestros hasta hallar un
    /// `ray.toml`. Devuelve la ruta del `ray.toml`, o `None` si no hay proyecto por encima.
    pub fn find(dir: &Path) -> Option<PathBuf> {
        let mut current = Some(dir);
        while let Some(d) = current {
            let candidate = d.join("ray.toml");
            if candidate.is_file() {
                return Some(candidate);
            }
            current = d.parent();
        }
        None
    }

    /// Carga el manifiesto del proyecto que contiene `dir` (subiendo). `Ok(None)` si no hay
    /// proyecto; `Err` si el `ray.toml` existe pero está mal formado o le falta algo.
    pub fn load(dir: &Path) -> Result<Option<Manifest>, String> {
        let Some(path) = Manifest::find(dir) else {
            return Ok(None);
        };
        let root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let source = std::fs::read_to_string(&path)
            .map_err(|e| format!("could not read '{}': {e}", path.display()))?;
        parse(&source, root).map(Some)
    }

    /// La ruta absoluta del archivo de entrada (raíz + `entry`).
    pub fn entry_path(&self) -> PathBuf {
        self.root.join(&self.entry)
    }
}

/// M263: la sección `[frontend]` del manifiesto — el contrato genérico con un bundler externo
/// (Vite, Parcel, Astro, …; el mismo que Tauri: comando dev + URL, comando build + carpeta):
///
/// ```toml
/// [frontend]
/// dev   = "npm --prefix frontend run dev -- --strictPort --port 5173 --clearScreen false"
/// url   = "http://localhost:5173"   # opcional: por defecto la URL de Vite
/// build = "npm --prefix frontend run build"
/// dist  = "frontend/dist"           # se embebe como [native] embed en el binario/bundle
/// ```
///
/// `ray dev` lanza `dev`, espera a que `url` responda y exporta `RAY_FRONTEND_URL` al programa
/// (`ui.app_url` / `app://` resuelven ahí); `ray build --native` y `ray bundle` corren `build`
/// y embeben `dist`. Cada comando corre por el shell del sistema en la raíz del proyecto.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Frontend {
    /// `[frontend] dev` — el comando del servidor de desarrollo. `None` = `ray dev` no lanza nada.
    pub dev: Option<String>,
    /// `[frontend] url` — la URL que sirve `dev`. Por defecto `http://localhost:5173` (Vite).
    pub url: String,
    /// `[frontend] build` — el comando que produce `dist`. `None` = no se corre nada.
    pub build: Option<String>,
    /// `[frontend] dist` — la carpeta construida (relativa a la raíz), embebida en el nativo y
    /// vigilada como asset bajo `ray dev`. `None` = nada que embeber.
    pub dist: Option<String>,
}

/// La URL por defecto de `[frontend] url`: la de Vite.
pub const DEFAULT_FRONTEND_URL: &str = "http://localhost:5173";

/// Parsea el subconjunto de TOML que `ray.toml` usa. `root` es el directorio del manifiesto.
pub(crate) fn parse(src: &str, root: PathBuf) -> Result<Manifest, String> {
    let mut section = String::new();
    let mut name = None;
    let mut version = None;
    let mut entry = None;
    let mut description = None;
    let mut keywords: Vec<String> = Vec::new();
    let mut dependencies = Vec::new();
    let mut indent_style = None;
    let mut indent_size = None;
    let mut registry_index = None;
    let mut registry_mirror = None;
    let mut native_without = Vec::new();
    let mut native_embed = Vec::new();
    let mut native_link_dirs = Vec::new();
    let mut tls_post_quantum = None;
    let mut has_native = false;
    let mut app_macos_frameworks = Vec::new();
    let mut web_package = None;
    let mut dev_listen = None;
    let mut frontend: Option<Frontend> = None;
    let mut ios_development_team = None;
    let mut ios_background_audio = false;
    let mut android_background_audio = false;
    let mut android_exact_alarms = false;
    let mut android_record_audio = false;
    let mut android_camera = false;
    let mut android_material = false;
    let mut ios_background = None;
    let mut ios_background_dark = None;
    let mut app_accent = None;
    let mut app_accent_dark = None;
    let mut ios_audio_session = None;
    let mut ios_sounds = Vec::new();
    let mut app_build = None;
    let mut ios_devices: Vec<String> = Vec::new();
    let mut ios_orientations: Vec<String> = Vec::new();
    let mut ios_privacy_manifest = None;
    let mut app_plist_localized: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut android_sounds = Vec::new();
    let mut app_copyright = None;
    let mut app_name = None;
    let mut app_display_name = None;
    let mut app_icon = None;
    let mut app_icon_macos = None;
    let mut app_id = None;
    let mut app_public_key = None;
    let mut app_sign = None;
    let mut app_notary = None;
    let mut app_entitlements = None;
    let mut app_macos_sign = None;
    let mut app_macos_notary = None;
    let mut app_macos_entitlements = None;
    let mut app_windows_sign = None;
    let mut app_plist: Vec<(String, PlistValue)> = Vec::new();
    let mut app_opens: Vec<String> = Vec::new();
    let mut raylang_min: Option<String> = None;
    let mut android_application_id = None;
    let mut app_description = None;

    for (num, line) in logical_lines(src) {
        let line = line.as_str();
        // Cabecera de sección `[tabla]`.
        if let Some(rest) = line.strip_prefix('[') {
            let name = rest
                .strip_suffix(']')
                .ok_or_else(|| err(num, "section header without ']'"))?;
            section = name.trim().to_string();
            has_native |= section == "native";
            continue;
        }
        // Par `clave = valor`.
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| err(num, "expected 'key = value' or '[section]'"))?;
        let key = key.trim();
        let value_raw = value.trim();
        // La mayoría de valores son cadenas `"..."`; `[fmt] indent_size` admite un entero sin comillas.
        let as_string = || unquote_string(value_raw)
            .ok_or_else(|| err(num, "the value must be in double quotes"));
        let as_bool = || match value_raw {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(err(num, "the value must be true or false")),
        };
        match section.as_str() {
            "package" => match key {
                "name" => name = Some(as_string()?),
                "raylang" => raylang_min = Some(as_string()?),
                "version" => version = Some(as_string()?),
                "entry" => entry = Some(as_string()?),
                // M268: metadatos de búsqueda del índice.
                "description" => description = Some(as_string()?),
                "keywords" => {
                    keywords = match parse_string_array(value_raw) {
                        Some(list) => list,
                        None => as_string()?.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect(),
                    };
                }
                _ => {} // claves desconocidas de [package] se ignoran (extensibilidad)
            },
            // M360 (rayauth R35): una dependencia es SIEMPRE una cadena; la tabla inline de Cargo
            // (`{ path = "../x" }`) decía «the value must be in double quotes», que no orienta.
            "dependencies" => match unquote_string(value_raw) {
                Some(v) => dependencies.push((key.to_string(), v)),
                None => {
                    return Err(err(num, "a dependency is a quoted string: \"1.2.3\" (a version from the index), \"path:../dir\" (a local directory) or \"git+<URL>@<ref>\"; inline tables like { path = \"…\" } are not supported"));
                }
            },
            "fmt" => match key {
                "indent_style" => indent_style = Some(as_string()?),
                // `indent_size = 2` (entero) o `"2"` (cadena); ambos se aceptan.
                "indent_size" => {
                    let s = unquote_string(value_raw).unwrap_or_else(|| value_raw.to_string());
                    indent_size = s.parse::<usize>().ok();
                }
                _ => {}
            },
            "registry" => match key {
                "index" => registry_index = Some(as_string()?),
                "mirror" => registry_mirror = Some(as_string()?),
                _ => {} // otras claves del registro se ignoran por ahora (extensibilidad)
            },
            "native" => match key {
                // `without = ["tls", "sqlite"]` — array de subsistemas a excluir del binario nativo.
                "without" => {
                    native_without = parse_string_array(value_raw)
                        .ok_or_else(|| err(num, "the value must be an array of strings, e.g. [\"tls\", \"sqlite\"]"))?;
                }
                // M147: `embed = ["assets"]` — directorios (relativos a la raíz) cuyo contenido
                // viaja DENTRO del binario nativo y define el espacio de nombres de std/embed.
                "embed" => {
                    native_embed = parse_string_array(value_raw)
                        .ok_or_else(|| err(num, "the value must be an array of strings, e.g. [\"assets\"]"))?;
                }
                // ray-daw #478: `link_dirs = ["out"]` — dónde buscar las librerías C del proyecto.
                "link_dirs" => {
                    native_link_dirs = parse_string_array(value_raw)
                        .ok_or_else(|| err(num, "the value must be an array of strings, e.g. [\"out\"]"))?;
                }
                _ => {} // otras claves de [native] se ignoran por ahora (extensibilidad)
            },
            "tls" => match key {
                // DESIGN §532: la salida para una app empaquetada, que no recibe `RAY_TLS_PQ`.
                "post_quantum" => tls_post_quantum = Some(as_bool()?),
                // A diferencia de otras secciones, una clave desconocida es un error: esta sección
                // es un interruptor de seguridad y `post_quantun = false` no puede pasar en silencio.
                _ => return Err(err(num, "unknown key in [tls] (the only one is post_quantum)")),
            },
            "web" => match key {
                // M369: `package = "web"` — el paquete npm que este paquete ofrece a sus apps.
                "package" => web_package = Some(as_string()?.trim_matches('/').to_string()),
                _ => {} // otras claves de [web] se ignoran por ahora (extensibilidad)
            },
            "dev" => match key {
                // `listen = "127.0.0.1:8080"` — socket que `ray dev` retiene entre reinicios (M92.3).
                "listen" => dev_listen = Some(as_string()?),
                _ => {} // otras claves de [dev] se ignoran por ahora (extensibilidad)
            },
            "frontend" => {
                // M263: el bundler externo del frontend (Vite y compañía). La sección existe en
                // cuanto aparece; las claves que falten quedan en su default.
                let f = frontend.get_or_insert_with(|| Frontend { url: DEFAULT_FRONTEND_URL.to_string(), ..Frontend::default() });
                match key {
                    "dev" => f.dev = Some(as_string()?),
                    "url" => f.url = as_string()?.trim_end_matches('/').to_string(),
                    "build" => f.build = Some(as_string()?),
                    "dist" => f.dist = Some(as_string()?),
                    _ => {} // otras claves de [frontend] se ignoran por ahora (extensibilidad)
                }
            }
            "app" => match key {
                // M155: metadatos de la app para el panel About / el bundle.
                "copyright" => app_copyright = Some(as_string()?),
                "description" => app_description = Some(as_string()?),
                // M208: nombre/icono/id de la app para `ray bundle`.
                "name" => app_name = Some(as_string()?),
                "display_name" => app_display_name = Some(as_string()?),
                "icon" => app_icon = Some(as_string()?),
                // pepa #525: el color de marca de las piezas nativas (y su variante oscura).
                "accent" | "accent_dark" => {
                    let c = as_string()?;
                    if !(c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())) {
                        return Err(err(num, "the color must be #rrggbb"));
                    }
                    if key == "accent" { app_accent = Some(c) } else { app_accent_dark = Some(c) }
                }
                "id" => app_id = Some(as_string()?),
                // M458 (pepa #412): el número de compilación de las tiendas.
                "build" => {
                    app_build = Some(
                        value_raw
                            .parse::<u32>()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or_else(|| err(num, "build must be a positive integer without quotes, e.g. build = 42"))?,
                    );
                }
                // M247: clave pública Ed25519 (hex) del manifiesto de actualización.
                "public_key" => app_public_key = Some(as_string()?),
                // M249: firma y notarización del bundle.
                "sign" => app_sign = Some(as_string()?),
                "notary" => app_notary = Some(as_string()?),
                "entitlements" => app_entitlements = Some(as_string()?),
                // M370: los tipos que la app abre (eventos "open").
                "opens" => {
                    app_opens = parse_string_array(value_raw)
                        .ok_or_else(|| err(num, "the value must be an array of strings, e.g. [\"folder\", \".ray\"]"))?;
                }
                _ => {} // otras claves de [app] se ignoran por ahora (extensibilidad)
            },
            "android" => match key {
                // M156: `application_id = "com.tuorg.app"` — el id del APK generado.
                "application_id" => android_application_id = Some(as_string()?),
                // M324 (ray808 #18): foreground service de reproducción en segundo plano.
                "background_audio" => android_background_audio = as_bool()?,
                // M442: alarmas exactas para las notificaciones programadas de std/notify.
                "exact_alarms" => android_exact_alarms = as_bool()?,
                // M465: el micrófono (RECORD_AUDIO) para audio.open_input.
                "record_audio" => android_record_audio = as_bool()?,
                // ray-giftcard #557: la cámara (CAMERA) para getUserMedia en la página.
                "camera" => android_camera = as_bool()?,
                // ray-elements #519: Material Components en el shell (ui.tab_bar).
                "material" => android_material = as_bool()?,
                // M447 (pepa #331): sonidos de notificación → res/raw/.
                "sounds" => android_sounds = parse_string_array(value_raw).ok_or_else(|| err(num, "sounds must be an array of paths"))?,
                _ => {} // otras claves de [android] se ignoran por ahora (extensibilidad)
            },
            "ios" => match key {
                // M151: `development_team = "ABCDE12345"` — el team de firma para `ray bundle --ios`.
                "development_team" => ios_development_team = Some(as_string()?),
                // M324 (ray808 #18): sesión `playback` + UIBackgroundModes audio en el shell.
                "background_audio" => ios_background_audio = as_bool()?,
                // M447 (pepa #334): el color de arranque (y su variante oscura).
                "background" | "background_dark" => {
                    let c = as_string()?;
                    if !(c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())) {
                        return Err(err(num, "the color must be #rrggbb"));
                    }
                    if key == "background" { ios_background = Some(c) } else { ios_background_dark = Some(c) }
                }
                // M447 (pepa #336): la categoría de la sesión de audio.
                "audio_session" => {
                    let v = as_string()?;
                    // M463: `play_and_record` — la que permite GRABAR (`audio.open_input`).
                    if v != "playback" && v != "playback_mix" && v != "play_and_record" {
                        return Err(err(num, "audio_session must be \"playback\", \"playback_mix\" or \"play_and_record\""));
                    }
                    ios_audio_session = Some(v);
                }
                // M447 (pepa #331): sonidos de notificación copiados al bundle.
                "sounds" => ios_sounds = parse_string_array(value_raw).ok_or_else(|| err(num, "sounds must be an array of paths"))?,
                // M458 (pepa #414): familias de dispositivo y orientaciones del shell.
                "devices" => {
                    ios_devices = parse_string_array(value_raw).ok_or_else(|| err(num, "devices must be an array, e.g. [\"iphone\"]"))?;
                    if ios_devices.is_empty() || ios_devices.iter().any(|d| d != "iphone" && d != "ipad") {
                        return Err(err(num, "devices takes \"iphone\" and/or \"ipad\""));
                    }
                }
                "orientations" => {
                    ios_orientations = parse_string_array(value_raw).ok_or_else(|| err(num, "orientations must be an array, e.g. [\"portrait\"]"))?;
                    let known = ["portrait", "upside_down", "landscape_left", "landscape_right"];
                    if ios_orientations.is_empty() || ios_orientations.iter().any(|o| !known.contains(&o.as_str())) {
                        return Err(err(num, "orientations takes \"portrait\", \"upside_down\", \"landscape_left\" and/or \"landscape_right\""));
                    }
                }
                // M458 (pepa #413): un manifiesto de privacidad propio.
                "privacy_manifest" => ios_privacy_manifest = Some(as_string()?),
                _ => {} // otras claves de [ios] se ignoran por ahora (extensibilidad)
            },
            // M440 (rayreq #309): firma por plataforma.
            "app.macos" => match key {
                "sign" => app_macos_sign = Some(as_string()?),
                "icon" => app_icon_macos = Some(as_string()?),
                "notary" => app_macos_notary = Some(as_string()?),
                "entitlements" => app_macos_entitlements = Some(as_string()?),
                // ray-daw #478: `frameworks = ["out/libhost.dylib"]` → `Contents/Frameworks`.
                "frameworks" => {
                    app_macos_frameworks = parse_string_array(value_raw)
                        .ok_or_else(|| err(num, "the value must be an array of strings, e.g. [\"out/libhost.dylib\"]"))?;
                }
                _ => {} // otras claves de [app.macos] se ignoran por ahora (extensibilidad)
            },
            "app.windows" => match key {
                "sign" => app_windows_sign = Some(as_string()?),
                _ => {} // otras claves de [app.windows] se ignoran por ahora (extensibilidad)
            },
            // M209: `[app.plist]` — cada clave va al Info.plist tal cual (cadena, bool o, M324,
            // array de cadenas).
            "app.plist" => {
                let value = match value_raw {
                    "true" => PlistValue::Bool(true),
                    "false" => PlistValue::Bool(false),
                    v if v.starts_with('[') => PlistValue::Array(
                        parse_string_array(v).ok_or_else(|| err(num, "the value must be an array of strings, e.g. [\"audio\"]"))?,
                    ),
                    _ => PlistValue::Str(as_string()?),
                };
                app_plist.push((key.to_string(), value));
            }
            // M458 (pepa #417): `[app.plist.es]` — los textos del Info.plist en ese idioma.
            localized if localized.starts_with("app.plist.") => {
                let lang = &localized["app.plist.".len()..];
                if lang.is_empty() || !lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    return Err(err(num, "the section is [app.plist.<language>], e.g. [app.plist.es]"));
                }
                let text = as_string()?;
                match app_plist_localized.iter_mut().find(|(l, _)| l == lang) {
                    Some((_, keys)) => keys.push((key.to_string(), text)),
                    None => app_plist_localized.push((lang.to_string(), vec![(key.to_string(), text)])),
                }
            }
            "" => return Err(err(num, "key outside any section (missing '[package]')")),
            _ => {} // otras secciones se ignoran por ahora
        }
    }

    // M447: `background_dark` sin `background` no pintaría nada — mejor decirlo que ignorarlo.
    if ios_background_dark.is_some() && ios_background.is_none() {
        return Err("ray.toml: [ios] background_dark needs [ios] background (the light color)".to_string());
    }
    if app_accent_dark.is_some() && app_accent.is_none() {
        return Err("ray.toml: [app] accent_dark needs [app] accent (the light color)".to_string());
    }
    Ok(Manifest {
        name: name.ok_or("ray.toml: missing 'name' in [package]")?,
        version: version.ok_or("ray.toml: missing 'version' in [package]")?,
        entry_declared: entry.is_some(),
        entry: entry.unwrap_or_else(|| "src/main.ray".to_string()),
        description,
        keywords,
        dependencies,
        root,
        indent_style,
        indent_size,
        registry_index,
        registry_mirror,
        native_without,
        native_embed,
        native_link_dirs,
        tls_post_quantum,
        has_native,
        app_macos_frameworks,
        web_package,
        dev_listen,
        frontend,
        ios_development_team,
        ios_background_audio,
        ios_background,
        ios_background_dark,
        app_accent,
        app_accent_dark,
        ios_audio_session,
        ios_sounds,
        app_build,
        ios_devices,
        ios_orientations,
        ios_privacy_manifest,
        app_plist_localized,
        android_sounds,
        android_background_audio,
        android_exact_alarms,
        android_record_audio,
        android_camera,
        android_material,
        android_application_id,
        app_copyright,
        app_name,
        app_display_name,
        app_icon,
        app_icon_macos,
        app_id,
        app_plist,
        app_opens,
        raylang: raylang_min,
        app_description,
        app_public_key,
        app_sign,
        app_notary,
        app_entitlements,
        app_macos_sign,
        app_macos_notary,
        app_macos_entitlements,
        app_windows_sign,
    })
}

/// El texto de la línea sin su comentario: el primer `#` fuera de una cadena entre comillas.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Parsea un array TOML de cadenas ya unido en una línea lógica (`logical_lines`): `["a", "b"]` →
/// `["a","b"]`; `[]` → vacío; admite coma final. `None` si no tiene la forma `[ … ]` o algún
/// elemento no está entre comillas.
fn parse_string_array(s: &str) -> Option<Vec<String>> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?.trim();
    // pepa #344: TOML admite la coma final (`["a", "b",]`).
    let inner = inner.strip_suffix(',').unwrap_or(inner).trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    inner.split(',').map(|part| unquote_string(part.trim())).collect()
}

/// Las líneas LÓGICAS del manifiesto, sin comentarios ni blancos, con el número de la primera
/// línea física de cada una. pepa #344: un array abierto (`clave = [` sin su `]`) sigue en las
/// líneas siguientes, como en TOML — antes era «must be an array» sin decir por qué. Un `#`
/// DENTRO de comillas no es comentario (M447: los colores `"#f1f3f5"`).
fn logical_lines(src: &str) -> Vec<(usize, String)> {
    // Corchetes abiertos menos cerrados, fuera de cadenas.
    fn depth(text: &str) -> i32 {
        let (mut d, mut quoted, mut escaped) = (0, false, false);
        for c in text.chars() {
            match c {
                _ if escaped => escaped = false,
                '\\' if quoted => escaped = true,
                '"' => quoted = !quoted,
                '[' if !quoted => d += 1,
                ']' if !quoted => d -= 1,
                _ => {}
            }
        }
        d
    }
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for (i, raw) in src.lines().enumerate() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        match open.take() {
            Some((num, mut acc)) => {
                acc.push(' ');
                acc.push_str(line);
                if depth(&acc) > 0 { open = Some((num, acc)) } else { out.push((num, acc)) }
            }
            // Solo un VALOR abre un array: una cabecera `[sección]` no lleva `=`.
            None if line.split_once('=').is_some_and(|(_, v)| depth(v) > 0) => open = Some((i + 1, line.to_string())),
            None => out.push((i + 1, line.to_string())),
        }
    }
    // Un array que nunca cierra: se entrega tal cual y el lector de la clave da su error.
    out.extend(open);
    out
}

/// Inserta o actualiza `nombre = "<req>"` en la sección `[dependencies]` del fuente de un `ray.toml`
/// (para `ray add`, M51a). Si el nombre ya está, reemplaza su requisito; si no, lo añade al final de
/// la sección. Si no hay sección `[dependencies]`, la crea al final del archivo. Preserva el resto
/// (comentarios, otras secciones) — es una edición mínima línea a línea, no un reserializado.
pub fn upsert_dependency(src: &str, name: &str, req: &str) -> String {
    let new_line = format!("{name} = \"{req}\"");
    let mut lines: Vec<String> = src.lines().map(str::to_string).collect();
    // ¿Existe ya la sección [dependencies]? Localiza su rango [inicio+1, fin_exclusivo).
    let dep_header = lines.iter().position(|l| l.trim() == "[dependencies]");
    if let Some(start) = dep_header {
        // Fin de la sección: la siguiente cabecera `[...]`, o el final del archivo.
        let end = lines[start + 1..]
            .iter()
            .position(|l| l.trim().starts_with('['))
            .map(|off| start + 1 + off)
            .unwrap_or(lines.len());
        // ¿Ya existe una entrada para `name`? (clave antes del `=`, ignorando espacios).
        let existing = lines[start + 1..end].iter().position(|l| {
            l.split_once('=').is_some_and(|(k, _)| k.trim() == name)
        });
        match existing {
            Some(off) => lines[start + 1 + off] = new_line, // reemplaza el requisito
            None => {
                // Inserta tras la última línea no vacía de la sección (antes de los blancos finales
                // y de los COMENTARIOS que encabezan la tabla siguiente — M309, findings #42: `ray add
                // web` se colaba entre el comentario de `[frontend]` y su cabecera).
                let mut insert_at = end;
                while insert_at > start + 1
                    && (lines[insert_at - 1].trim().is_empty() || lines[insert_at - 1].trim().starts_with('#'))
                {
                    insert_at -= 1;
                }
                lines.insert(insert_at, new_line);
            }
        }
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("[dependencies]".to_string());
        lines.push(new_line);
    }
    let mut out = lines.join("\n");
    if src.ends_with('\n') && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Elimina la entrada `nombre = "…"` de la sección `[dependencies]` (para `ray remove`, M51f).
/// Devuelve el fuente editado, o `None` si el nombre no estaba declarado. Edición mínima línea a
/// línea, como `upsert_dependency` (preserva comentarios y el resto de secciones).
pub fn remove_dependency(src: &str, name: &str) -> Option<String> {
    let mut lines: Vec<String> = src.lines().map(str::to_string).collect();
    let start = lines.iter().position(|l| l.trim() == "[dependencies]")?;
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim().starts_with('['))
        .map(|off| start + 1 + off)
        .unwrap_or(lines.len());
    let off = lines[start + 1..end]
        .iter()
        .position(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == name))?;
    lines.remove(start + 1 + off);
    let mut out = lines.join("\n");
    if src.ends_with('\n') && !out.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

/// Desenrolla una cadena TOML `"..."` a su contenido. `None` si no está entre comillas.
/// (Subconjunto: sin escapes; ni las URLs ni los nombres los necesitan.)
fn unquote_string(s: &str) -> Option<String> {
    s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).map(str::to_string)
}

fn err(line: usize, msg: &str) -> String {
    format!("ray.toml:{line}: {msg}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_src(src: &str) -> Result<Manifest, String> {
        parse(src, PathBuf::from("/proj"))
    }

    /// M309 (findings #42): `ray add` no se cuela entre el comentario que encabeza la tabla
    /// siguiente y su cabecera; y `[package] raylang = "…"` se lee.
    #[test]
    fn upsert_keeps_the_next_tables_comment_with_its_header_and_raylang_key_parses() {
        let base = "[package]\nname = \"x\"\nversion = \"0.1.0\"\nraylang = \"1.27.12\"\n\n[dependencies]\nnet = \"^0.3\"\n\n# El frontend (Vite)\n[frontend]\ndev = \"npm run dev\"\n";
        let out = upsert_dependency(base, "web", "^0.4");
        assert!(out.contains("net = \"^0.3\"\nweb = \"^0.4\"\n\n# El frontend (Vite)\n[frontend]\n"), "{out}");
        let m = parse_src(base).unwrap();
        assert_eq!(m.raylang.as_deref(), Some("1.27.12"));
    }

    #[test]
    fn minimal_manifest() {
        let m = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\n").unwrap();
        assert_eq!(m.name, "demo");
        assert_eq!(m.version, "0.1.0");
        assert_eq!(m.entry, "src/main.ray"); // por defecto
        assert!(m.dependencies.is_empty());
        assert!(m.native_without.is_empty()); // sin [native] → sin exclusión
        assert_eq!(m.entry_path(), PathBuf::from("/proj/src/main.ray"));
    }

    #[test]
    fn web_package_section_names_the_directory() {
        // M369: [web] package — el paquete npm que un paquete raylang ofrece a sus apps.
        let m = parse_src("[package]\nname = \"ds\"\nversion = \"0.1.0\"\n\n[web]\npackage = \"web/\"\n").unwrap();
        assert_eq!(m.web_package.as_deref(), Some("web"));
        let m = parse_src("[package]\nname = \"ds\"\nversion = \"0.1.0\"\n").unwrap();
        assert_eq!(m.web_package, None);
    }

    #[test]
    fn frontend_section_is_parsed_with_defaults() {
        // M263: [frontend] — comandos y carpeta del bundler externo; la URL default es la de Vite.
        let m = parse_src(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[frontend]\ndev = \"npm run dev\"\nbuild = \"npm run build\"\ndist = \"frontend/dist\"\n",
        )
        .unwrap();
        let f = m.frontend.expect("sección [frontend]");
        assert_eq!(f.dev.as_deref(), Some("npm run dev"));
        assert_eq!(f.build.as_deref(), Some("npm run build"));
        assert_eq!(f.dist.as_deref(), Some("frontend/dist"));
        assert_eq!(f.url, DEFAULT_FRONTEND_URL);
        // `url` explícita: se normaliza sin la barra final (se concatenan rutas detrás).
        let m = parse_src("[package]\nname = \"d\"\nversion = \"0.1.0\"\n[frontend]\nurl = \"http://localhost:3000/\"\n").unwrap();
        let f = m.frontend.unwrap();
        assert_eq!(f.url, "http://localhost:3000");
        assert!(f.dev.is_none() && f.build.is_none() && f.dist.is_none());
        // Sin la sección, `None`.
        let m = parse_src("[package]\nname = \"d\"\nversion = \"0.1.0\"\n").unwrap();
        assert!(m.frontend.is_none());
    }

    #[test]
    fn app_metadata_is_parsed() {
        // M155: [app] copyright/description — el panel About y el Info.plist del bundle.
        let m = parse_src(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\ncopyright = \"(c) 2026 Demo\"\ndescription = \"A demo\"\n",
        )
        .unwrap();
        assert_eq!(m.app_copyright.as_deref(), Some("(c) 2026 Demo"));
        assert_eq!(m.app_description.as_deref(), Some("A demo"));
        let bare = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n").unwrap();
        assert!(bare.app_copyright.is_none() && bare.app_description.is_none());
        // M208: [app] name/icon/id — lo que antes solo entraba por --name/--icon/--id.
        let m = parse_src(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\nname = \"Demo App\"\ndisplay_name = \"Demo\"\nicon = \"assets/icon.png\"\nid = \"org.example.demo\"\n",
        )
        .unwrap();
        assert_eq!(m.app_name.as_deref(), Some("Demo App"));
        assert_eq!(m.app_display_name.as_deref(), Some("Demo"));
        assert_eq!(m.app_icon.as_deref(), Some("assets/icon.png"));
        assert_eq!(m.app_id.as_deref(), Some("org.example.demo"));
        assert!(bare.app_name.is_none() && bare.app_icon.is_none() && bare.app_id.is_none());
        // M370: [app] opens — lo que la app abre (eventos "open").
        let m = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\nopens = [\"folder\", \".ray\"]\n").unwrap();
        assert_eq!(m.app_opens, vec!["folder".to_string(), ".ray".to_string()]);
        assert!(bare.app_opens.is_empty());
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\nopens = \"folder\"\n").is_err());
        // M209: [app.plist] — claves extra del Info.plist, cadena o bool, en orden.
        let m = parse_src(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app.plist]\nNSLocalNetworkUsageDescription = \"Talks to devices nearby\"\nLSUIElement = true\nUIBackgroundModes = [\"audio\", \"fetch\"]\n\n[ios]\nbackground_audio = true\n\n[android]\nbackground_audio = false\n",
        )
        .unwrap();
        assert_eq!(
            m.app_plist,
            vec![
                ("NSLocalNetworkUsageDescription".to_string(), PlistValue::Str("Talks to devices nearby".to_string())),
                ("LSUIElement".to_string(), PlistValue::Bool(true)),
                // M324 (ray808 #18): arrays de cadenas.
                ("UIBackgroundModes".to_string(), PlistValue::Array(vec!["audio".to_string(), "fetch".to_string()])),
            ]
        );
        assert!(m.ios_background_audio && !m.android_background_audio);
        assert!(bare.app_plist.is_empty() && !bare.ios_background_audio && !bare.android_background_audio);
        // M442 (IDEAS §121): `[android] exact_alarms` para las programadas de std/notify.
        assert!(!m.android_exact_alarms && !bare.android_exact_alarms);
        let exact = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[android]\nexact_alarms = true\n").unwrap();
        assert!(exact.android_exact_alarms);
        // ray-elements #519: `[android] material` es opt-in.
        assert!(!m.android_camera && !bare.android_camera);
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[android]\ncamera = true\n").unwrap().android_camera);
        assert!(!m.android_material && !bare.android_material);
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[android]\nmaterial = true\n").unwrap().android_material);
        // pepa #525: `[app] accent` y su variante oscura; mal formado o la oscura sola, error.
        let m = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\naccent = \"#2e7d32\"\naccent_dark = \"#81c784\"\n").unwrap();
        assert_eq!((m.app_accent.as_deref(), m.app_accent_dark.as_deref()), (Some("#2e7d32"), Some("#81c784")));
        assert!(bare.app_accent.is_none());
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\naccent = \"green\"\n").unwrap_err().contains("#rrggbb"));
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\naccent_dark = \"#81c784\"\n").unwrap_err().contains("accent_dark needs"));
        let bad = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\nbackground_audio = \"yes\"\n");
        assert!(bad.unwrap_err().contains("must be true or false"));
    }

    /// M440 (rayreq #309): `[app.macos] sign/notary/entitlements` y `[app.windows] sign` se leen
    /// aparte de `[app] sign`.
    #[test]
    fn per_platform_signing_keys_parse() {
        let m = parse_src(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\nsign = \"common\"\n\n[app.macos]\nsign = \"Developer ID Application: X (T)\"\nnotary = \"rayala\"\nentitlements = \"ent.plist\"\n\n[app.windows]\nsign = \"CN=Rayala\"\n",
        )
        .unwrap();
        assert_eq!(m.app_sign.as_deref(), Some("common"));
        assert_eq!(m.app_macos_sign.as_deref(), Some("Developer ID Application: X (T)"));
        assert_eq!(m.app_macos_notary.as_deref(), Some("rayala"));
        assert_eq!(m.app_macos_entitlements.as_deref(), Some("ent.plist"));
        assert_eq!(m.app_windows_sign.as_deref(), Some("CN=Rayala"));
        let bare = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n").unwrap();
        assert!(bare.app_macos_sign.is_none() && bare.app_windows_sign.is_none());
        // ray-daw #452: el icono propio de macOS convive con el PNG común.
        let icons = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[app]\nicon = \"brand/icon.png\"\n\n[app.macos]\nicon = \"brand/Icon.iconset\"\n").unwrap();
        assert_eq!((icons.app_icon.as_deref(), icons.app_icon_macos.as_deref()), (Some("brand/icon.png"), Some("brand/Icon.iconset")));
        assert!(bare.app_icon_macos.is_none());
    }

    /// M447 (pepa #334/#336/#331): las claves nuevas de `[ios]` y `[android]`, con su validación.
    #[test]
    fn store_keys_are_parsed() {
        // M458 (pepa #412/#413/#414/#417): número de compilación, dispositivos, orientaciones,
        // manifiesto de privacidad y textos localizados del Info.plist.
        let m = parse(
            "[package]\nname = \"demo\"\nversion = \"1.0.0\"\n\n[app]\nbuild = 42\n\n[ios]\ndevices = [\"iphone\"]\norientations = [\"portrait\", \"landscape_left\"]\nprivacy_manifest = \"assets/PrivacyInfo.xcprivacy\"\n\n[app.plist]\nNSCameraUsageDescription = \"Scan\"\n\n[app.plist.es]\nNSCameraUsageDescription = \"Escanear\"\nCFBundleDisplayName = \"Demo\"\n\n[app.plist.pt-BR]\nNSCameraUsageDescription = \"Digitalizar\"\n",
            PathBuf::from("/x"),
        )
        .unwrap();
        assert_eq!(m.app_build, Some(42));
        assert_eq!(m.tls_post_quantum, None);
        assert_eq!(m.ios_devices, vec!["iphone"]);
        assert_eq!(m.ios_orientations, vec!["portrait", "landscape_left"]);
        assert_eq!(m.ios_privacy_manifest.as_deref(), Some("assets/PrivacyInfo.xcprivacy"));
        assert_eq!(m.app_plist.len(), 1);
        assert_eq!(
            m.app_plist_localized,
            vec![
                ("es".to_string(), vec![("NSCameraUsageDescription".to_string(), "Escanear".to_string()), ("CFBundleDisplayName".to_string(), "Demo".to_string())]),
                ("pt-BR".to_string(), vec![("NSCameraUsageDescription".to_string(), "Digitalizar".to_string())]),
            ]
        );
        let bad = |text: &str| parse(&format!("[package]\nname = \"d\"\nversion = \"1.0.0\"\n\n{text}\n"), PathBuf::from("/x")).unwrap_err();
        assert!(bad("[app]\nbuild = \"42\"").contains("build must be a positive integer"));
        assert!(bad("[app]\nbuild = 0").contains("build must be a positive integer"));
        assert!(bad("[ios]\ndevices = [\"watch\"]").contains("devices takes"));
        assert!(bad("[ios]\norientations = [\"sideways\"]").contains("orientations takes"));
    }

    #[test]
    fn ios_launch_background_audio_session_and_sounds_are_parsed() {
        let m = parse_src(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\nbackground = \"#f1f3f5\"\nbackground_dark = \"#141414\"\naudio_session = \"playback_mix\"\nsounds = [\"assets/alarm.caf\", \"assets/ding.wav\"]\n\n[android]\nsounds = [\"assets/alarm.ogg\"]\n",
        )
        .unwrap();
        assert_eq!((m.ios_background.as_deref(), m.ios_background_dark.as_deref(), m.ios_audio_session.as_deref()), (Some("#f1f3f5"), Some("#141414"), Some("playback_mix")));
        assert_eq!(m.ios_sounds, vec!["assets/alarm.caf", "assets/ding.wav"]);
        assert_eq!(m.android_sounds, vec!["assets/alarm.ogg"]);
        let bare = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n").unwrap();
        assert!(bare.ios_background.is_none() && bare.ios_audio_session.is_none() && bare.ios_sounds.is_empty() && bare.android_sounds.is_empty());
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\nbackground = \"red\"\n").unwrap_err().contains("#rrggbb"));
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\naudio_session = \"ambient\"\n").unwrap_err().contains("playback_mix"));
        assert!(parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\nbackground_dark = \"#141414\"\n").unwrap_err().contains("needs [ios] background"));
        // pepa #344: un array en varias líneas, con comentarios y coma final, como en TOML.
        let m = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\nsounds = [\n    \"sounds/a.wav\", \"sounds/b.wav\", # dos\n    \"sounds/c#1.wav\",\n]\nbackground = \"#101010\"\n\n[native]\nembed = [\n  \"www\"\n]\n").unwrap();
        assert_eq!(m.ios_sounds, vec!["sounds/a.wav", "sounds/b.wav", "sounds/c#1.wav"]);
        assert_eq!((m.ios_background.as_deref(), m.native_embed.len()), (Some("#101010"), 1));
        let unclosed = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\nsounds = [\n  \"a.wav\"\n").unwrap_err();
        assert!(unclosed.contains("ray.toml:6:") && unclosed.contains("sounds must be an array"), "{unclosed}");
        // Un `#` entre comillas (también tras una comilla escapada) no es comentario.
        let m = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"say \\\"hi\\\" #1\" # real comment\n").unwrap();
        assert!(m.description.as_deref().is_some_and(|d| d.ends_with("#1")), "{:?}", m.description); // (las secuencias \\" se conservan tal cual, como siempre)
    }

    #[test]
    fn ios_development_team_is_parsed() {
        // M151 (raydesk #9): [ios] development_team — la firma que `ray bundle --ios` persiste.
        let m = parse_src(
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[ios]\ndevelopment_team = \"ABCDE12345\"\n",
        )
        .unwrap();
        assert_eq!(m.ios_development_team.as_deref(), Some("ABCDE12345"));
        let without = parse_src("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n").unwrap();
        assert!(without.ios_development_team.is_none());
    }

    #[test]
    fn native_without_is_an_array_of_subsystems() {
        // [native] without = ["tls", "sqlite"] → la política estable de exclusión del binario nativo.
        let src = "[package]\nname = \"svc\"\nversion = \"1.0.0\"\n\n[native]\nwithout = [\"tls\", \"sqlite\"]\n";
        let m = parse_src(src).unwrap();
        assert_eq!(m.native_without, vec!["tls".to_string(), "sqlite".to_string()]);
        // Array vacío → sin exclusión (equivalente a no declararlo).
        let empty = parse_src("[package]\nname=\"x\"\nversion=\"1\"\n[native]\nwithout = []\n").unwrap();
        assert!(empty.native_without.is_empty());
        // Un valor mal formado (no-array) es un error claro, no un ignorado silencioso.
        let bad = parse_src("[package]\nname=\"x\"\nversion=\"1\"\n[native]\nwithout = \"tls\"\n");
        assert!(bad.is_err(), "un `without` no-array debe fallar: {bad:?}");
    }

    #[test]
    fn entry_y_dependencies_y_comments() {
        let src = "\
# mi project
[package]
name = \"app\"          # el name
version = \"1.2.3\"
entry = \"src/app.ray\"

[dependencies]
geo = \"git+https://ejemplo/geo@v1.0\"
util = \"git+https://ejemplo/util@v2.1\"
";
        let m = parse_src(src).unwrap();
        assert_eq!(m.entry, "src/app.ray");
        assert_eq!(m.dependencies.len(), 2);
        assert_eq!(m.dependencies[0], ("geo".into(), "git+https://ejemplo/geo@v1.0".into()));
    }

    #[test]
    fn upsert_añade_reemplaza_y_crea_seccion() {
        // Añade a una sección [dependencies] existente (vacía).
        let base = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n";
        let a = upsert_dependency(base, "geo", "^1.2");
        assert!(a.contains("[dependencies]\ngeo = \"^1.2\""), "añade a la sección:\n{a}");
        // Reemplaza el requisito de una dep existente, sin duplicar.
        let b = upsert_dependency(&a, "geo", "2.0.0");
        assert!(b.contains("geo = \"2.0.0\""), "reemplaza:\n{b}");
        assert!(!b.contains("^1.2"), "sin duplicate:\n{b}");
        assert_eq!(b.matches("geo =").count(), 1);
        // Crea la sección si no existe.
        let c = upsert_dependency("[package]\nname = \"x\"\nversion = \"0.1.0\"\n", "util", "1.0.0");
        assert!(c.contains("[dependencies]\nutil = \"1.0.0\""), "crea la sección:\n{c}");
        // No mete la dep en otra sección posterior.
        let d = upsert_dependency("[package]\nname=\"x\"\nversion=\"1\"\n\n[dependencies]\na = \"1.0.0\"\n\n[fmt]\nindent_size = 2\n", "b", "2.0.0");
        let deps_idx = d.find("[dependencies]").unwrap();
        let fmt_idx = d.find("[fmt]").unwrap();
        let b_idx = d.find("b = ").unwrap();
        assert!(deps_idx < b_idx && b_idx < fmt_idx, "b va inside de [dependencies], antes de [fmt]:\n{d}");
    }

    #[test]
    fn remove_removes_the_dep_and_preserves_the_rest() {
        // Quita solo la línea de la dep pedida, sin tocar otras secciones (M51f).
        let src = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngeo = \"^1.2\"\nutil = \"1.0.0\"\n\n[fmt]\nindent_size = 2\n";
        let out = remove_dependency(src, "geo").unwrap();
        assert!(!out.contains("geo ="), "geo eliminada:\n{out}");
        assert!(out.contains("util = \"1.0.0\"") && out.contains("[fmt]"), "el rest intacto:\n{out}");
        // Un nombre no declarado devuelve None (y una clave igual en OTRA sección no cuenta).
        assert!(remove_dependency(src, "nada").is_none());
        assert!(remove_dependency("[fmt]\ngeo = \"x\"\n", "geo").is_none());
    }

    #[test]
    fn errors_claros() {
        assert!(parse_src("name = \"x\"\n").unwrap_err().contains("outside any section"));
        assert!(parse_src("[package]\nname = x\n").unwrap_err().contains("quotes"));
        assert!(parse_src("[package]\nname = \"x\"\n").unwrap_err().contains("missing 'version'"));
        assert!(parse_src("[package\n").unwrap_err().contains("without ']'"));
    }

    #[test]
    fn the_tls_section_reads_post_quantum_as_a_bool() {
        let base = "[package]\nname = \"demo\"\nversion = \"1.0.0\"\n\n[tls]\n";
        let m = parse(&format!("{base}post_quantum = false\n"), PathBuf::from("/x")).unwrap();
        assert_eq!(m.tls_post_quantum, Some(false));
        let m = parse(&format!("{base}post_quantum = true\n"), PathBuf::from("/x")).unwrap();
        assert_eq!(m.tls_post_quantum, Some(true));
        assert!(parse(&format!("{base}post_quantum = \"no\"\n"), PathBuf::from("/x")).is_err());
        assert!(parse(&format!("{base}post_quantun = false\n"), PathBuf::from("/x")).is_err());
        // El nombre de la clave no es especial fuera de `[tls]`: un paquete puede llamarse así.
        let text = "[package]\nname = \"demo\"\nversion = \"1.0.0\"\n\n[dependencies]\npost_quantum = \"path:../post_quantum\"\n";
        assert_eq!(parse(text, PathBuf::from("/x")).unwrap().tls_post_quantum, None);
    }
}
