# Ventanas a fondo

Español · [English](windows.en.md)

El capítulo [multiplataforma](cross-platform.md) abre una ventana y le pone menús. Este recorre
todo lo que `std/ui` ofrece a una app de escritorio: cómo se sirve la página, el puente con el
programa, menús, diálogos, tipos de ventana, el ciclo de un documento con cambios sin guardar, y
las diferencias entre sistemas.

El ejemplo es **Pad**, un editor de texto mínimo, en
[`examples/apps/pad-desktop`](../examples/apps/pad-desktop/). Los bloques de raylang están copiados
de él y el CI comprueba que sigan siéndolo.

## 1. Una ventana

Una ventana de raylang es una ventana nativa del sistema con el webview del sistema dentro. La
interfaz es HTML, CSS y JavaScript; el programa raylang vive en el mismo proceso.

<!-- check: project=examples/apps/pad-desktop -->
```rust
    // The embedded assets become ray://app/assets/…: no HTTP server, no port.
    match (ui.mount_embed("", "assets")) {
        Result.Ok(_) => { },
        Result.Err(e) => {
            eprint("pad: " + e);
            return 1;
        },
    }
    match (menus.install()) {
        Result.Ok(_) => { },
        Result.Err(e) => eprint("pad: menus: " + e),
    }
    // A minimum size, remembered geometry, and the title bar in the page's colour.
    var o = ui.options(900, 640);
    o.min_width = 420;
    o.min_height = 300;
    o.autosave = "pad-main";
    o.titlebar_color = DARK;
    o.background = DARK;
    let w = match (ui.open_with("Untitled — Pad", PAGE, o)) {
        Result.Ok(w) => w,
        Result.Err(e) => {
            eprint("pad: " + e);
            return 1;
        },
    };
    // Closing and quitting ask first: the attempt arrives as an event and the window stays.
    let _ = ui.intercept_close(w, true);
    let _ = ui.intercept_quit(true);
```

- `ui.options(ancho, alto)` da las opciones por defecto, y `open_with` las aplica. `ui.open(título,
  url, ancho, alto)` es el atajo sin opciones.
- `autosave` hace que macOS recuerde tamaño y posición entre ejecuciones. Linux y Windows lo
  ignoran.
- `titlebar_color` pinta la barra de título del color de la página: en macOS la barra se vuelve
  transparente, en Windows 11 cambia el color de la barra, y Linux lo ignora. Un valor que no sea
  `#rrggbb` es un error.
- `background` es el color que se ve hasta que la página termina de pintarse. Sin él, una app
  oscura muestra un destello blanco al abrir.

No hay una función `run()` que bloquee: el runtime toma el hilo principal al abrir la primera
ventana, y el programa sigue en sus fibras.

## 2. De dónde sale la página

**Sin servidor: `ray://app/`.** La página se sirve desde el propio proceso, sin puerto ni HTTP.
Ninguna otra app de la máquina ni ninguna página del navegador puede hablar con ella.

| Montaje | Sirve | En |
|---|---|---|
| `ui.mount_embed("", "assets")` | los archivos embebidos (`[native] embed`) | `ray://app/assets/…` |
| `ui.mount_embed_at("", "frontend/dist")` | un build de frontend, en la raíz | `ray://app/…` |
| `ui.mount_dir("files", carpeta)` | una carpeta del disco, con lecturas por tramos | `ray://app/files/…` |
| `ui.mount_bytes(ruta, datos)` | unos bytes en memoria | `ray://app/<ruta>` |
| (solo, al abrir o montar) | el paquete npm de una dependencia con `[web] package`, con un import map en cada página | `ray://app/node_modules/<nombre npm>/…` |

`mount_dir` nunca sirve nada de fuera de su carpeta, y admite peticiones `Range`: un vídeo o un
archivo grande se leen por trozos, sin cargarlos enteros.

**Con Vite: `app://`.** Con una sección `[frontend]` en el `ray.toml`, `app://index.html` apunta
al servidor de Vite bajo `ray dev` y al build embebido en producción. Lo usan los capítulos
[móvil](mobile.md) y [multiplataforma](cross-platform.md).

**Con un servidor local.** Si la interfaz necesita HTTP de verdad, el framework `web` puede
escuchar solo para la ventana: `web.listen_local(build_app, listener, token)` exige un token que
se pasa en la URL, y rechaza a cualquier otro proceso o página.

## 3. Los eventos

El programa recibe todo lo que pasa en un solo flujo: `ui.next_event()` espera el siguiente sin
consumir CPU.

| `kind` | Cuándo | `tag` |
|---|---|---|
| `"message"` | la página llamó a `window.ray.send` o `request` | el texto enviado |
| `"menu"` | se eligió un elemento de menú | la etiqueta del elemento |
| `"closed"` | una ventana se cerró | |
| `"close_requested"` | el usuario intentó cerrar (con `intercept_close`) | |
| `"quit_requested"` | el usuario intentó salir (con `intercept_quit`) | |
| `"open"` | el sistema pidió abrir algo: un archivo o carpeta soltado sobre el icono, «Abrir con», `open -a App ruta` (también con la app abierta; requiere `[app] opens`) | la ruta, un evento por elemento |

En Linux y Windows lo que el usuario abre llega como argumentos de un **proceso nuevo**. Para que
también acabe en la app ya abierta, llama a `ui.single_instance()` al empezar: la primera
instancia devuelve `true` y recibe sus `args()` y los de cada lanzamiento posterior como eventos
`"open"`; la posterior devuelve `false` y retorna de `main`. Así `miapp carpeta/` desde la
terminal y «Abrir con» se tratan igual que el arrastre al icono en macOS.
| `"focused"` | una ventana pasó al frente | |
| `"frame"` | el usuario terminó de mover o redimensionar la ventana | `"x,y,ancho,alto"`; `ui.event_frame(e)` lo parsea |
| `"notification"` | el usuario pulsó una notificación de `ui.notify` | la etiqueta de la notificación |
| `"lifecycle"` | en móvil, la app pasó a segundo plano o volvió | `"background"` / `"foreground"` |

Cada evento lleva la ventana en `window`. Hay un único consumidor: usa `next_event()`, o
`ui.events()` si quieres el flujo como canal para combinarlo con otros en un `select`, o
`ui.split_events()` para separar los mensajes del resto en dos canales. No los mezcles.

## 4. El puente con la página

La página tiene `window.ray` en cualquier documento que cargue el webview:

- `window.ray.send(valor)` envía un mensaje sin esperar respuesta.
- `window.ray.request(valor)` devuelve una Promise que el programa resuelve.

<!-- check: project=examples/apps/pad-desktop -->
```rust
        if (e.kind == "message") {
            match (ui.as_request(e)) {
                Option.Some(request) => {
                    let (id, body) = request;
                    let req = json.parse(body).unwrap_or(Json.JNull);
                    let op = json.get_string(req, "op").unwrap_or("");
                    if (op == "changed") {
                        d.text = json.get_string(req, "text").unwrap_or("");
                        d.dirty = true;
                        refresh(w, d, on_top);
                        let _ = ui.reply_json(e.window, id, `{"ok": true}`);
                    }
                    if (op == "find") {
                        let n = doc.count_matches(d, json.get_string(req, "query").unwrap_or(""));
                        let _ = ui.reply_json(e.window, id, `{"count": ${n}}`);
                    }
                },
                // A plain window.ray.send("context"): show the context menu at the pointer.
                Option.None => {
                    if (e.tag == "context") {
                        let _ = menus.context(e.window, d.path != "");
                    }
                },
            }
        }
```

`ui.as_request` distingue los dos casos. `ui.reply_json` entrega a la página un objeto, y
`ui.reply` un texto. En sentido contrario, el programa ejecuta JavaScript en la página con
`ui.eval_js`:

<!-- check: project=examples/apps/pad-desktop -->
```rust
// Sends the document to the page and refreshes everything the window shows about it.
fn show(w: int, d: Doc, on_top: bool) {
    let _ = ui.eval_js(w, "setText(" + json.stringify(Json.JStr(d.text)) + ")");
    refresh(w, d, on_top);
}
```

`json.stringify` convierte el texto en un literal de JavaScript seguro, con sus comillas y saltos
de línea escapados. Nunca concatenes texto del usuario directamente en el JavaScript.

Lo que conviene saber del puente:

- Los valores que no son texto viajan como JSON.
- Responder con un megabyte cuesta unos 4 ms. Para archivos grandes o binarios, sírvelos por
  `ray://app/` con `mount_dir` en vez de meterlos en un mensaje.
- La cola de eventos tiene un límite de 65 536. Si la página envía sin parar y el programa no
  lee, se descartan los mensajes más viejos, nunca un `"closed"`.
- En macOS y iOS solo el documento principal alcanza el puente, no los iframes.

## 5. Menús

Los menús se declaran como datos, antes de abrir la ventana:

<!-- check: project=examples/apps/pad-desktop -->
```rust
/// The menu bar: the application menu, File, Edit and View.
pub fn install() -> Result<int, string> {
    // The application menu (macOS: the bold one). "role:about" is the native About panel.
    ui.app_menu("Pad", [ui.item("role:about", "", ""), ui.item("settings", "Settings…", "cmd+,")])?;
    ui.set_about("Pad", "Version 0.1", "A tiny editor written in raylang", "")?;
    ui.menu(
        "File",
        [
            ui.item("new", "New", "cmd+n"),
            ui.item("open", "Open…", "cmd+o"),
            ui.separator(),
            ui.item("save", "Save", "cmd+s"),
            ui.item("save_as", "Save As…", "cmd+shift+s"),
            ui.separator(),
            ui.item("reveal", "Show in Folder", ""),
            ui.item("role:close", "", "")
        ]
    )?;
    // Edit keeps the system roles (undo, clipboard, select all) and adds one item of ours.
    ui.edit_menu(
        [
            ui.item("role:undo", "", ""),
            ui.item("role:redo", "", ""),
            ui.separator(),
            ui.item("role:cut", "", ""),
            ui.item("role:copy", "", ""),
            ui.item("role:paste", "", ""),
            ui.item("role:select_all", "", ""),
            ui.separator(),
            ui.item("find", "Find…", "cmd+f")
        ]
    )?;
    ui.menu(
        "View",
        [
            ui.item("fullscreen", "Enter Full Screen", "cmd+ctrl+f"),
            ui.item("on_top", "Keep on Top", "")
        ]
    )
}
```

- **Roles.** Un elemento con etiqueta `role:undo`, `role:cut`, `role:copy`, `role:paste`,
  `role:select_all` o `role:close` hace lo que haría el del sistema y no genera evento. Con el
  título y el atajo vacíos toma los estándar. En macOS, sin el menú Edición no funcionan ni
  ⌘C ni ⌘V en los campos de la página: por eso se conservan los roles al añadir elementos propios.
- **Atajos.** `cmd+s`, `cmd+shift+s`, `ctrl+alt+p`, `f5`. `cmd` es Comando en macOS y Ctrl en
  Windows. Una orden que la app enlaza en su propia capa de teclado, como una secuencia de dos
  acordes, muestra sus teclas con `shortcut_label`, un texto que no enlaza nada: `var it =
  ui.item("upper", "Upper Case", ""); it.shortcut_label = "Ctrl+K, Ctrl+U";`.
- **El menú de la aplicación.** `ui.app_menu` añade elementos al primer menú de macOS, y
  `role:about` muestra el panel «Acerca de» nativo, cuyo contenido fija `ui.set_about`.

Activar, desactivar o marcar un elemento se hace por su etiqueta:

<!-- check: project=examples/apps/pad-desktop -->
```rust
/// "Show in Folder" only makes sense once the document has a file.
pub fn sync(has_file: bool, on_top: bool) {
    let _ = ui.set_menu_item("reveal", has_file, false);
    let _ = ui.set_menu_item("on_top", true, on_top);
}
```

El **menú contextual** usa los mismos elementos. El clic derecho ocurre en la página, así que la
página avisa y el programa muestra el menú en el puntero:

<!-- check: project=examples/apps/pad-desktop -->
```rust
/// The context menu, at the pointer, over window `w`. The choice arrives as a "menu" event.
pub fn context(w: int, has_file: bool) -> Result<int, string> {
    var items = [
        ui.item("role:cut", "", ""),
        ui.item("role:copy", "", ""),
        ui.item("role:paste", "", "")
    ];
    if (has_file) {
        items.push(ui.separator());
        items.push(ui.item("copy_path", "Copy File Path", ""));
        items.push(ui.item("reveal", "Show in Folder", ""));
    }
    ui.popup_menu(w, items)
}
```

Un menú tuyo sustituye al del sistema. Sobre texto, el del webview trae Buscar, Traducir,
Herramientas de Escritura y Servicios, y con `popup_menu` se pierden. Para sumar elementos a ese
menú en vez de reemplazarlo, `ui.context_menu_items(w, elementos)`: van al final, tras un
separador, y la elección llega como el mismo evento `"menu"`. Se ponen antes del clic derecho y
quedan hasta la siguiente llamada (`[]` los quita). En el teléfono da `Err`.

`ui.print(w)` abre el diálogo de impresión del sistema para la página de la ventana, con «Guardar
como PDF», y el `window.print()` de la página hace lo mismo. En Linux el diálogo es el de GTK y
en Windows la vista previa de impresión de WebView2.

`ui.replace_menu(título, elementos)` rehace un menú entero, y `ui.submenu(título, elementos)` es un
elemento que abre un submenú. Con los dos se hace el «Abrir reciente» de cualquier app de
documentos, y `std/ui` lleva la lista: `ui.note_recent(ruta)` cada vez que abres o guardas,
`ui.recent_documents()` para leerla y `ui.clear_recent()` para vaciarla.

```ray
fn file_menu() -> Result<int, string> {
    var recent: [ui.MenuItem] = [];
    for path in ui.recent_documents()? {
        recent.push(ui.item("recent:" + path, path, ""));
    }
    recent.push(ui.separator());
    recent.push(ui.item("recent:clear", "Vaciar menú", ""));
    ui.replace_menu("Archivo", [
        ui.item("open", "Abrir…", "cmd+o"),
        ui.submenu("Abrir reciente", recent),
    ])
}
```

En macOS esa lista es la del sistema: sale también en el menú del Dock y en «Ítems recientes», y
elegir un documento ahí llega como un evento `"open"`. En Linux y Windows `std/ui` guarda los diez
últimos y avisa al sistema para que aparezcan en sus recientes.

## 6. Diálogos

Los diálogos son los del sistema, y la llamada espera hasta que el usuario responde.

<!-- check: project=examples/apps/pad-desktop -->
```rust
/// "Save changes?" with three buttons. Esc counts as the LAST button, so Cancel goes last.
pub fn ask_save(name: string) -> Choice {
    let answer = ui.message_styled(
        "Save changes to " + name + "?",
        "Your changes will be lost if you don't save them.",
        "warning",
        ["Save", "Don't Save", "Cancel"]
    );
    match (answer) {
        Result.Ok(0) => Choice.Save,
        Result.Ok(1) => Choice.Discard,
        _ => Choice.Cancel,
    }
}
```

- `ui.message` admite hasta tres botones y devuelve el índice del pulsado. Cerrar con Esc cuenta
  como el **último** botón: pon «Cancelar» al final.
- `ui.alert` es la versión de un botón y `ui.confirm` la de dos, que devuelve un `bool`.
- `ui.message_styled` añade el estilo `"warning"` o `"error"`.
- `ui.authenticate("Desbloquear los ajustes")` pide al **dueño del dispositivo** que se
  autentique con Touch ID, Face ID, o el código o la contraseña, y devuelve `true` si lo hizo.
  Dice quién tiene el dispositivo ahora; no protege lo que la app guardó, que sigue legible
  donde estaba. `ui.authentication_kind()` dice con qué sería (`"face"`, `"touch"`,
  `"passcode"` o `"none"`) para rotular el botón. macOS, iOS y Android; `Err` en Linux y
  Windows, así que deja otra entrada (un PIN propio).

Los de archivo aceptan título, carpeta inicial, nombre sugerido y filtros por extensión:

<!-- check: project=examples/apps/pad-desktop -->
```rust
fn text_files() -> ui.FileDialogOptions {
    var o = ui.file_options();
    o.filters = [ui.filter("Text", ["txt", "md"]), ui.filter("Source", ["ray", "toml", "json"])];
    o
}

/// The system "Open" panel. `None`: the user cancelled.
pub fn pick_document() -> Option<string> {
    var o = text_files();
    o.title = "Open a document";
    ui.pick_file_with(o).unwrap_or(Option.None)
}
```

`None` significa que el usuario canceló. `ui.pick_files` devuelve varios, `ui.pick_folder` una
carpeta y `ui.save_file_with` un destino para guardar.

## 7. Un documento con cambios sin guardar

Una app de documentos necesita tres cosas de la ventana: que el título siga al documento, que se
vea que hay cambios, y que cerrar con cambios pregunte antes.

<!-- check: project=examples/apps/pad-desktop -->
```rust
// The title, the "edited" dot of the close button (macOS) and the menu items that depend on it.
fn refresh(w: int, d: Doc, on_top: bool) {
    let _ = ui.set_title(w, doc.title(d));
    let _ = ui.set_edited(w, d.dirty);
    menus.sync(d.path != "", on_top);
}
```

`set_edited` pone el punto en el botón de cerrar de macOS. Con `intercept_close` e
`intercept_quit` (sección 1), cerrar la ventana o salir de la app ya no ocurre solo: llega un
evento, y la ventana sigue abierta hasta que el programa llama a `close`.

<!-- check: project=examples/apps/pad-desktop -->
```rust
        if (e.kind == "closed") {
            if (e.window == find) {
                find = 0;
            }
            if (e.window == w) {
                return 0;
            }
        }
        if (e.kind == "close_requested" && may_discard(d)) {
            let _ = close(e.window);
        }
        if (e.kind == "quit_requested" && may_discard(d)) {
            return 0;
        }
```

La pregunta es una sola función, que también usan «Nuevo» y «Abrir»:

<!-- check: project=examples/apps/pad-desktop -->
```rust
// Before losing the document (new, open, close, quit): true if it is safe to go on.
fn may_discard(d: Doc) -> bool {
    if (!d.dirty) {
        return true;
    }
    match (dialogs.ask_save(doc.name(d))) {
        Choice.Save => save(d, false),
        Choice.Discard => true,
        Choice.Cancel => false,
    }
}
```

## 8. Más ventanas

Hay cuatro tipos, que se eligen con `kind`:

| `kind` | Qué es |
|---|---|
| `"document"` | la ventana normal |
| `"panel"` | una paleta flotante sobre las ventanas de la app |
| `"borderless"` | sin marco ni título: un splash, un HUD |
| `"full_content"` | la página ocupa también la barra de título, como en un navegador |

El panel de búsqueda de Pad es un `panel` hijo de la ventana del documento:

<!-- check: project=examples/apps/pad-desktop -->
```rust
// The Find panel: a floating utility window that belongs to the document window.
fn open_find(parent: int) -> int {
    var o = ui.options(320, 96);
    o.kind = "panel";
    o.parent = parent;
    o.resizable = false;
    o.minimizable = false;
    o.background = "#2a3040";
    ui.open_with("Find", FIND, o).unwrap_or(0)
}
```

`parent` hace que la ventana quede encima de su dueña y la siga. En Linux y Windows la barra
de menús es de cada ventana, y un `panel` o una ventana con `parent` no la llevan: el panel de
búsqueda no tiene File, Edit, View encima, y los atajos de los menús siguen funcionando en él
(Windows). `o.menu_bar = "show"` le da la barra a una ventana así y `"hide"` se la quita a
cualquier otra; en macOS la barra es de la app y nada cambia. Sobre una ventana abierta:
`set_fullscreen`, `set_always_on_top`, `set_size`, `set_position`, `center`, `minimize`,
`maximize` y `focus`, que la trae al frente. `is_fullscreen(h)` dice si está en pantalla
completa, y cada entrada o salida llega como un evento `fullscreen` con `tag` `"true"` o
`"false"`, la pida `set_fullscreen` o el usuario con el botón verde: es el momento de que la
página recupere el hueco que reserva a los botones de la ventana. `frame(h)` dice dónde está y qué tamaño tiene, y
`screens()` da el área útil de cada pantalla (la principal primero): con las dos, una app
recuerda el marco de cada ventana y comprueba que sigue cabiendo antes de reabrirla con
`place_at`. Si la página lleva su propio tema claro/oscuro, `set_appearance(h, "light" | "dark" |
"system")` hace que los menús contextuales, los diálogos y la barra de título nativos lo sigan;
con `h = 0` vale para toda la app. `set_visible(h, false)` oculta una ventana sin cerrarla y
`set_visible(h, true)` la vuelve a mostrar sin darle el teclado: sirve para tener varias listas
y enseñar una, como las pestañas de un navegador.

### Vistas dentro de una ventana

Una ventana puede llevar dentro varias **vistas**: rectángulos de su área de contenido, cada uno
con su propio handle. Una vista enseña una página o, sin página, solo su fondo. Sirven para lo que
antes obligaba a apilar ventanas hijas: las pestañas de un navegador, un panel lateral, una
tarjeta que flota sobre el contenido.

```rust
import std/ui;

fn main() {
    let w = ui.open_with("Navegador", "ray://app/chrome.html", ui.options(1100, 720)).unwrap();
    var tab = ui.view_options(240, 48, 860, 672);
    tab.url = "https://example.org";
    tab.anchor = "left,top,right,bottom";   // se estira con la ventana
    tab.bridge = "off";                      // web ajena
    tab.page_events = true;
    let view = ui.add_view(w, tab).unwrap();
    print(ui.is_view(view));
}
```

- **Posición y anclajes.** `x`, `y`, `width` y `height` van en puntos desde la esquina superior
  izquierda del contenido. `anchor` dice a qué bordes de la ventana queda anclada la vista: con
  dos bordes opuestos se estira, con uno conserva su distancia a él. El sistema la recoloca al
  cambiar el tamaño de la ventana, sin pasar por tu programa. `set_view_frame` la mueve a mano.
- **Orden.** Las vistas se apilan en el orden en que se añaden, la más nueva encima, y sobre la
  página de la ventana. `raise_view` y `lower_view` lo cambian; `set_visible` oculta una sin
  cerrarla.
- **Contenido.** Con `url`, una página: su `eval_js`, su `reply` y sus eventos `message` usan el
  handle de la vista. Sin `url`, el fondo: `background` o, por defecto, el del tema.
- **Ventana sin página.** `ui.open_with(título, "", o)` abre una ventana que solo contiene vistas.
- **Qué es un handle.** El handle de una vista es del mismo tipo que el de una ventana:
  `ui.is_view(h)` y `ui.view_window(vista)` dicen qué tienes y a qué ventana pertenece. Lo que es
  de ventana (título, menús, pantalla completa) da `Err` sobre una vista.

Cerrar una ventana cierra antes sus vistas, y cada una emite su `closed`. Las vistas existen en
macOS, Linux y Windows; las esquinas redondeadas de una vista (`corner_radius`) y la vista
transparente (`transparent = true`: no pinta fondo y deja ver lo que tiene debajo donde su página
es transparente, para una tarjeta con su sombra), solo en macOS. `ui.focus(vista)` le da el
teclado a la vista y `ui.focus(ventana)` se lo devuelve a la página de la ventana.

### Ventanas que muestran web ajena

Una ventana puede cargar páginas que no escribiste: la pestaña de un navegador, un inicio de
sesión OAuth, un lector. Estas opciones de `WindowOptions` están pensadas para eso:

- **`bridge = "off"`.** Por defecto toda página que la ventana cargue recibe `window.ray`,
  también una de otro origen a la que navegue, y lo que mande llega a tu programa como evento
  `message`. Con `"off"` la página no recibe `window.ray` y lo que envíe se descarta. Ponlo en
  cualquier ventana con web ajena, y no pases los eventos de una ventana así a código que actúe
  sobre ellos, como el puente de `elements`.
- **`bridge = "script"`.** Un canal solo para un `user_script` tuyo dentro de web ajena. En
  macOS el script corre en un mundo JavaScript propio, con su `window.ray` (`send`, `request`):
  la página no lo ve, no puede mandar un `message` ni leer una respuesta. El script comparte el
  DOM con la página (lo que lea de ahí es palabra de la página) pero no sus variables globales,
  y `eval_js` sigue evaluando en el mundo de la página. En Linux y Windows abrir con él es
  todavía un `Err`. Borrar `window.ray` a mano con el puente por defecto no lo sustituye: el
  canal nativo que hay debajo sigue al alcance de la página.
- **`page_events = true`.** La ventana cuenta lo que hace su página: `load` con tag `start`,
  `finish` o `fail`; `navigation` con la URL, también cuando la página la cambia sin recargar
  (`history.pushState`); y `title` con el título cada vez que cambia.
- **`user_script`.** JavaScript que corre al inicio de cada documento que la ventana cargue, en
  el marco principal y antes que los scripts de la página. Va dentro de un bloque: lo que quieras
  dejar a la vista de la página, ponlo en `window` o declara con `var`; un `let`, un `const` o
  una `class` no salen del script.
- **`transparent` y `corner_radius`** (solo macOS; en Linux y Windows se ignoran). Una ventana
  transparente no pinta fondo, y `corner_radius` con `corners = "bl,br"` redondea las esquinas
  de su contenido: una ventana hija puesta sobre la madre ya no tapa sus esquinas redondeadas.

Todas son solo de escritorio.

Con `full_content`, en macOS, la página reserva la franja de la barra con
`window.ray.titlebar_height` y marca con el atributo `data-ray-drag` el elemento que arrastra la
ventana. En pantalla completa la barra se esconde y vuelve con la barra de menús al llevar el
puntero arriba (una barra `compact`/`tall` puede seguir a la vista si el sistema deja la barra
de menús siempre visible); `titlebar_height` no cambia. En Linux y Windows se comporta como `document`.

## 9. El resto del sistema

- `ui.clipboard_write(texto)` y `ui.clipboard_read()` usan el portapapeles.
- `ui.open_path(ruta)` abre un archivo con su aplicación por defecto, y `ui.reveal(ruta)` lo
  muestra en el gestor de archivos.
- `std/keychain` guarda secretos en el llavero del sistema.
- **Notificaciones.** `ui.notify("Correo", "3 mensajes nuevos")` muestra una notificación del
  sistema con el icono de la app, sin botones; `ui.notify_with(título, cuerpo, etiqueta, sonido)`
  le pone una etiqueta, y pulsarla llega como evento `"notification"` con esa etiqueta. En macOS
  la versión real (icono propio, clic, permiso que el sistema pide la primera vez) es la de una
  app empaquetada con `ray bundle`; bajo `ray run` la notificación se ve igual, pero sin icono
  propio ni clic. En Linux usa `notify-send`; en Windows aún no está.
- **Badge y atención.** `ui.badge("3")` pone el contador en el icono del Dock (`""` lo quita; en
  Linux no existe y se ignora) y `ui.request_attention()` hace saltar el icono o resalta la
  ventana en la barra sin robar el foco.

Nada de eso pasa por una shell, salvo `notify-send` en Linux.

## 10. Desarrollar y probar

- **`ray dev`** reinicia el programa al guardar y recarga las ventanas. Cerrar la ventana termina
  el modo de desarrollo.
- **El inspector del webview** está disponible bajo `ray dev` y con `ray run --devtools`. Un
  binario nativo solo lo lleva si se compila con `--devtools`: en un release no existe.
- **Tests sin pantalla.** `ray test` usa un backend sin interfaz: abrir ventanas, instalar menús
  y llamar a diálogos funciona en CI. Un diálogo responde su primer botón, o el índice de
  `RAY_UI_ANSWER`; `RAY_UI_PICK` da la ruta de los diálogos de archivo, y `RAY_UI_MSG` inyecta un
  mensaje de la página. `ui.authenticate` es `Err` ahí (no hay a quién preguntar) salvo que
  `RAY_UI_AUTH` sea `ok` o `cancel`; entonces `RAY_UI_AUTH_KIND` (`face`, `touch`) da lo que
  contesta `ui.authentication_kind`. `RAY_UI_BACKEND=headless` activa ese backend en cualquier ejecución.
- **La página en un navegador.** Con `RAY_UI_BACKEND=http` el programa corre sin ventanas y sirve
  sus páginas de `ray://app` en `http://127.0.0.1:<puerto>/`, con `window.ray` funcionando. Abre
  esa dirección en un navegador, o condúcela con uno headless (Playwright), y pruebas la página
  de extremo a extremo contra el programa de verdad. La dirección sale por stderr y
  `RAY_UI_HTTP_PORT` fija el puerto. Ahí no se muestra nada nativo: un diálogo contesta
  `RAY_UI_ANSWER` al instante y un menú no emite nunca su evento. `ui.backend()` devuelve
  `"http"` (y la página lo lee en `window.ray.backend`), así que la página puede dibujar sus
  propios diálogos y menús en ese caso.

## 11. Diferencias entre sistemas

| | macOS | Linux | Windows | iOS y Android |
|---|---|---|---|---|
| Webview | WKWebView | WebKitGTK | WebView2 | el del sistema |
| Barra de menús | global | por ventana | por ventana | no hay |
| Atajos de menú | sí | no, solo clic | sí | |
| Menús declarados | en cualquier momento | antes de abrir la ventana | antes de abrir la ventana | |
| `autosave` | sí | no | no | |
| `titlebar_color` | sí | no | Windows 11 | |
| `full_content` | sí | como `document` | como `document` | |
| `window` en los eventos | el identificador | el identificador | el identificador | siempre 0 |

En Linux hacen falta GTK 3 y WebKitGTK instalados, y en Windows el WebView2 Runtime, que
Windows 11 ya trae. Si faltan, `ui.open` devuelve un error claro. `--without ui` deja el
subsistema fuera de un binario que no abre ventanas.

## Siguiente paso

Las notas salen del dispositivo: un [**sitio con plantillas**](ssr.md) renderizado en el servidor.
