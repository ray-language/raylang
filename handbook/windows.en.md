# Windows in depth

[Español](windows.md) · English

The [cross-platform](cross-platform.en.md) chapter opens a window and gives it menus. This one
walks through everything `std/ui` offers a desktop app: how the page is served, the bridge to the
program, menus, dialogs, window kinds, the life of a document with unsaved changes, and the
differences between systems.

The example is **Pad**, a minimal text editor, in
[`examples/apps/pad-desktop`](../examples/apps/pad-desktop/). The raylang blocks are copied from it
and CI checks that they still are.

## 1. A window

A raylang window is a native system window with the system webview inside. The interface is HTML,
CSS and JavaScript; the raylang program lives in the same process.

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

- `ui.options(width, height)` gives the default options, and `open_with` applies them.
  `ui.open(title, url, width, height)` is the shortcut without options.
- `autosave` makes macOS remember size and position between runs. Linux and Windows ignore it.
- `titlebar_color` paints the title bar in the page's colour: on macOS the bar becomes
  transparent, on Windows 11 the bar colour changes, and Linux ignores it. A value that is not
  `#rrggbb` is an error.
- `background` is the colour shown until the page finishes painting. Without it, a dark app shows
  a white flash on opening.

There is no blocking `run()` function: the runtime takes the main thread when the first window
opens, and the program carries on in its fibers.

## 2. Where the page comes from

**No server: `ray://app/`.** The page is served from the process itself, with no port and no
HTTP. No other app on the machine and no page in the browser can talk to it.

| Mount | Serves | At |
|---|---|---|
| `ui.mount_embed("", "assets")` | the embedded files (`[native] embed`) | `ray://app/assets/…` |
| `ui.mount_embed_at("", "frontend/dist")` | a frontend build, at the root | `ray://app/…` |
| `ui.mount_dir("files", folder)` | a folder on disk, with range reads | `ray://app/files/…` |
| `ui.mount_bytes(path, data)` | bytes in memory | `ray://app/<path>` |
| (by itself, on open or mount) | the npm package of a dependency with `[web] package`, with an import map in every page | `ray://app/node_modules/<npm name>/…` |

`mount_dir` never serves anything outside its folder, and it supports `Range` requests: a video or
a large file is read in chunks, never loaded whole.

**With Vite: `app://`.** With a `[frontend]` section in `ray.toml`, `app://index.html` points at
the Vite server under `ray dev` and at the embedded build in production. The
[mobile](mobile.en.md) and [cross-platform](cross-platform.en.md) chapters use it.

**With a local server.** If the interface needs real HTTP, the `web` framework can listen for the
window only: `web.listen_local(build_app, listener, token)` requires a token passed in the URL,
and refuses any other process or page.

## 3. Events

The program receives everything that happens in a single stream: `ui.next_event()` waits for the
next one without using CPU.

| `kind` | When | `tag` |
|---|---|---|
| `"message"` | the page called `window.ray.send` or `request` | the text sent |
| `"menu"` | a menu item was chosen | the item's tag |
| `"closed"` | a window closed | |
| `"close_requested"` | the user tried to close (with `intercept_close`) | |
| `"quit_requested"` | the user tried to quit (with `intercept_quit`) | |
| `"open"` | the system asked to open something: a file or folder dropped on the icon, "Open with", `open -a App path` (also while running; needs `[app] opens`) | the path, one event per item |

On Linux and Windows what the user opens arrives as the arguments of a **new process**. For it
to reach the running app too, call `ui.single_instance()` first: the first instance returns
`true` and receives its `args()` and every later launch's arguments as `"open"` events; the later
one returns `false` and returns from `main`. That way `myapp folder/` from a terminal and "Open
with" behave like dropping on the Dock icon on macOS.
| `"focused"` | a window came to the front | |
| `"frame"` | the user finished moving or resizing the window | `"x,y,width,height"`; `ui.event_frame(e)` parses it |
| `"notification"` | the user clicked a notification from `ui.notify` | the notification's tag |
| `"lifecycle"` | on mobile, the app went to the background or came back | `"background"` / `"foreground"` |

Every event carries its window in `window`. There is a single consumer: use `next_event()`, or
`ui.events()` if you want the stream as a channel to combine with others in a `select`, or
`ui.split_events()` to separate the messages from the rest into two channels. Do not mix them.

## 4. The bridge to the page

The page has `window.ray` in every document the webview loads:

- `window.ray.send(value)` sends a message without waiting for an answer.
- `window.ray.request(value)` returns a Promise that the program resolves.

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

`ui.as_request` tells the two cases apart. `ui.reply_json` hands the page an object, and
`ui.reply` a text. In the other direction, the program runs JavaScript in the page with
`ui.eval_js`:

<!-- check: project=examples/apps/pad-desktop -->
```rust
// Sends the document to the page and refreshes everything the window shows about it.
fn show(w: int, d: Doc, on_top: bool) {
    let _ = ui.eval_js(w, "setText(" + json.stringify(Json.JStr(d.text)) + ")");
    refresh(w, d, on_top);
}
```

`json.stringify` turns the text into a safe JavaScript literal, with its quotes and line breaks
escaped. Never concatenate user text straight into the JavaScript.

What is worth knowing about the bridge:

- Values that are not text travel as JSON.
- Answering with a megabyte costs about 4 ms. For large or binary files, serve them through
  `ray://app/` with `mount_dir` instead of putting them in a message.
- The event queue has a limit of 65,536. If the page sends non-stop and the program does not
  read, the oldest messages are dropped, never a `"closed"`.
- On macOS and iOS only the main document reaches the bridge, not iframes.

## 5. Menus

Menus are declared as data, before opening the window:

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

- **Roles.** An item tagged `role:undo`, `role:cut`, `role:copy`, `role:paste`,
  `role:select_all` or `role:close` does what the system's own would and emits no event. With an
  empty title and shortcut it takes the standard ones. On macOS, without the Edit menu neither ⌘C
  nor ⌘V work in the page's fields: that is why the roles are kept when adding your own items.
- **Shortcuts.** `cmd+s`, `cmd+shift+s`, `ctrl+alt+p`, `f5`. `cmd` is Command on macOS and Ctrl on
  Windows. A command the app binds in its own keyboard layer, such as a two-chord sequence, shows
  its keys with `shortcut_label`, a text that binds nothing: `var it = ui.item("upper", "Upper
  Case", ""); it.shortcut_label = "Ctrl+K, Ctrl+U";`.
- **The application menu.** `ui.app_menu` adds items to the first menu on macOS, and `role:about`
  shows the native About panel, whose content `ui.set_about` sets.

Enabling, disabling or checking an item goes by its tag:

<!-- check: project=examples/apps/pad-desktop -->
```rust
/// "Show in Folder" only makes sense once the document has a file.
pub fn sync(has_file: bool, on_top: bool) {
    let _ = ui.set_menu_item("reveal", has_file, false);
    let _ = ui.set_menu_item("on_top", true, on_top);
}
```

The **context menu** uses the same items. The right click happens in the page, so the page says so
and the program shows the menu at the pointer:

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

A menu of your own replaces the system's. Over text, the webview's menu carries Look Up,
Translate, Writing Tools and Services, and `popup_menu` loses them. To add items to that menu
instead of replacing it, `ui.context_menu_items(w, items)`: they go at the end, below a
separator, and the choice arrives as the same `"menu"` event. Set them before the right click;
they stay until the next call (`[]` takes them out). `Err` on the phone.

`ui.print(w)` opens the system's print dialog for the window's page, with "Save as PDF", and the
page's `window.print()` does the same. On Linux the dialog is GTK's and on Windows it is
WebView2's print preview.

`ui.replace_menu(title, items)` rebuilds a whole menu, and `ui.submenu(title, items)` is an item
that opens a submenu. Together they make the "Open Recent" of any document app, and `std/ui`
keeps the list: `ui.note_recent(path)` every time you open or save, `ui.recent_documents()` to
read it and `ui.clear_recent()` to empty it.

```ray
fn file_menu() -> Result<int, string> {
    var recent: [ui.MenuItem] = [];
    for path in ui.recent_documents()? {
        recent.push(ui.item("recent:" + path, path, ""));
    }
    recent.push(ui.separator());
    recent.push(ui.item("recent:clear", "Clear Menu", ""));
    ui.replace_menu("File", [
        ui.item("open", "Open…", "cmd+o"),
        ui.submenu("Open Recent", recent),
    ])
}
```

On macOS that list is the system's: it also shows in the Dock menu and in Recent Items, and
picking a document there arrives as an `"open"` event. On Linux and Windows `std/ui` keeps the
last ten and tells the system so they show up among its recents.

## 6. Dialogs

Dialogs are the system's, and the call waits until the user answers.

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

- `ui.message` takes up to three buttons and returns the index of the one pressed. Closing with
  Esc counts as the **last** button: put "Cancel" last.
- `ui.alert` is the one-button version and `ui.confirm` the two-button one, which returns a
  `bool`.
- `ui.message_styled` adds the `"warning"` or `"error"` style.
- `ui.authenticate("Unlock the settings")` asks the **owner of the device** to authenticate
  with Touch ID, Face ID, or the passcode or password, and returns `true` if they did. It tells
  you who is holding the device now; it does not protect what the app stored, which stays
  readable where it was. `ui.authentication_kind()` says which one it would be (`"face"`,
  `"touch"`, `"passcode"` or `"none"`) for the label of the button. macOS, iOS and Android;
  `Err` on Linux and Windows, so keep another way in (a PIN of your own).

The file dialogs take a title, a starting folder, a suggested name and extension filters:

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

`None` means the user cancelled. `ui.pick_files` returns several, `ui.pick_folder` a folder and
`ui.save_file_with` a target to save to.

## 7. A document with unsaved changes

A document app needs three things from the window: the title follows the document, unsaved changes
are visible, and closing with changes asks first.

<!-- check: project=examples/apps/pad-desktop -->
```rust
// The title, the "edited" dot of the close button (macOS) and the menu items that depend on it.
fn refresh(w: int, d: Doc, on_top: bool) {
    let _ = ui.set_title(w, doc.title(d));
    let _ = ui.set_edited(w, d.dirty);
    menus.sync(d.path != "", on_top);
}
```

`set_edited` puts the dot in the macOS close button. With `intercept_close` and `intercept_quit`
(section 1), closing the window or quitting the app no longer just happens: an event arrives, and
the window stays open until the program calls `close`.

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

The question is a single function, which "New" and "Open" use too:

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

## 8. More windows

There are four kinds, chosen with `kind`:

| `kind` | What it is |
|---|---|
| `"document"` | the normal window |
| `"panel"` | a palette floating above the app's windows |
| `"borderless"` | no frame and no title: a splash, a HUD |
| `"full_content"` | the page takes the title bar area too, as in a browser |

Pad's find panel is a `panel` that belongs to the document window:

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

`parent` keeps the window above its owner and makes it follow. On Linux and Windows the menu
bar belongs to each window, and a `panel` or a window with a `parent` carries none: the Find
panel has no File, Edit, View above it, while the menus' shortcuts keep working there (Windows).
`o.menu_bar = "show"` gives the bar to such a window and `"hide"` takes it from any other; on
macOS the bar is the app's and nothing changes. On an open window:
`set_fullscreen`, `set_always_on_top`, `set_size`, `set_position`, `center`, `minimize`,
`maximize` and `focus`, which brings it to the front. `is_fullscreen(h)` tells whether it is
in full screen, and every entry or exit arrives as a `fullscreen` event with `tag` `"true"` or
`"false"`, whether `set_fullscreen` asked for it or the user did with the green button: that is
the moment for the page to take back the room it reserves for the window's buttons. `frame(h)` tells where it is and how big,
and `screens()` gives the usable area of each screen (the main one first): with both, an app
remembers each window's frame and checks that it still fits before reopening it with `place_at`.
If the page carries its own light/dark theme, `set_appearance(h, "light" | "dark" | "system")`
makes the native popup menus, dialogs and title bar follow it; with `h = 0` it applies to the
whole app. `set_visible(h, false)` hides a window without closing it and `set_visible(h, true)`
shows it again without giving it the keyboard: keep several ready and show one, like the tabs of
a browser.

### Views inside a window

A window can hold several **views**: rectangles of its content area, each with its own handle. A
view shows a page or, with no page, just its background. They do what used to take a stack of
child windows: the tabs of a browser, a side panel, a card floating over the content.

```rust
import std/ui;

fn main() {
    let w = ui.open_with("Browser", "ray://app/chrome.html", ui.options(1100, 720)).unwrap();
    var tab = ui.view_options(240, 48, 860, 672);
    tab.url = "https://example.org";
    tab.anchor = "left,top,right,bottom";   // stretches with the window
    tab.bridge = "off";                      // foreign web
    tab.page_events = true;
    let view = ui.add_view(w, tab).unwrap();
    print(ui.is_view(view));
}
```

- **Position and anchors.** `x`, `y`, `width` and `height` are in points from the top-left corner
  of the content. `anchor` says which window edges the view stays attached to: with two opposite
  edges it stretches, with one it keeps its distance to it. The system moves it when the window
  is resized, without going through your program. `set_view_frame` moves it by hand.
- **Order.** Views stack in the order they are added, the newest on top, and over the window's
  own page. `raise_view` and `lower_view` change that; `set_visible` hides one without closing it.
- **Content.** With `url`, a page: its `eval_js`, its `reply` and its `message` events use the
  view's handle. Without `url`, the background: `background` or, by default, the theme's.
- **Window with no page.** `ui.open_with(title, "", o)` opens a window that only holds views.
- **What a handle is.** A view's handle is the same kind as a window's: `ui.is_view(h)` and
  `ui.view_window(view)` tell what you have and which window it belongs to. Window-only calls
  (title, menus, full screen) are an `Err` on a view.

Closing a window closes its views first, and each one emits its `closed`. Views exist on macOS,
Linux and Windows; a view's rounded corners (`corner_radius`) and the transparent view
(`transparent = true`: it paints no background and shows what lies under it wherever its page is
transparent, for a card with its shadow), on macOS only. `ui.focus(view)` gives the keyboard to
the view and `ui.focus(window)` gives it back to the window's own page.

### Windows that show foreign web

A window can load pages you did not write: a browser tab, an OAuth login, a reader. These
`WindowOptions` are made for that:

- **`bridge = "off"`.** By default every page the window loads gets `window.ray`, also a page of
  another origin it navigates to, and whatever it sends reaches your program as a `message`
  event. With `"off"` the page gets no `window.ray` and what it sends is dropped. Set it on any
  window with foreign web, and never pass the events of such a window to code that acts on them,
  like the `elements` bridge.
- **`bridge = "script"`.** A channel only for a `user_script` of yours inside foreign web. On
  macOS the script runs in a JavaScript world of its own, with its `window.ray` (`send`,
  `request`): the page does not see it, cannot post a `message` and cannot read a reply. The
  script shares the DOM with the page (what it reads there is the page's word) but not its
  globals, and `eval_js` keeps running in the page's world. On Linux and Windows opening with
  it is still an `Err`. Deleting `window.ray` by hand under the default bridge is not a
  substitute: the native channel under it stays within the page's reach.
- **`page_events = true`.** The window reports what its page does: `load` with tag `start`,
  `finish` or `fail`; `navigation` with the URL, also when the page changes it without reloading
  (`history.pushState`); and `title` with the title every time it changes.
- **`user_script`.** JavaScript that runs at the start of every document the window loads, in
  the main frame and before the page's own scripts. It runs inside a block: what the page should
  see goes on `window` or is declared with `var`; a `let`, a `const` or a `class` stays inside
  the script.
- **`transparent` and `corner_radius`** (macOS only; ignored on Linux and Windows). A
  transparent window paints no background, and `corner_radius` with `corners = "bl,br"` rounds
  the corners of its content: a child window laid over its parent no longer covers the parent's
  rounded corners.

All of them are desktop only.

With `full_content`, on macOS, the page reserves the title bar strip with
`window.ray.titlebar_height` and marks the element that drags the window with the `data-ray-drag`
attribute. In full screen the bar hides and comes back with the menu bar when the pointer
reaches the top (a `compact`/`tall` bar may stay in view if the system keeps the menu bar always
visible); `titlebar_height` does not change. On Linux and Windows it behaves like
`document`.

## 9. The rest of the system

- `ui.clipboard_write(text)` and `ui.clipboard_read()` use the clipboard.
- `ui.open_path(path)` opens a file with its default application, and `ui.reveal(path)` shows it
  in the file manager.
- `std/keychain` stores secrets in the system keychain.
- **Notifications.** `ui.notify("Mail", "3 new messages")` shows a system notification with the
  app's icon, no buttons; `ui.notify_with(title, body, tag, sound)` tags it, and a click arrives
  as a `"notification"` event with that tag. On macOS the real thing (own icon, click, the
  permission the system asks for the first time) needs an app packaged with `ray bundle`; under
  `ray run` the notification shows all the same, but with no own icon and no click. Linux uses
  `notify-send`; Windows is not there yet.
- **Badge and attention.** `ui.badge("3")` puts the count on the Dock icon (`""` clears it; Linux
  has none and ignores it) and `ui.request_attention()` bounces the icon or highlights the window
  in the taskbar without stealing focus.

None of that goes through a shell, except `notify-send` on Linux.

## 10. Developing and testing

- **`ray dev`** restarts the program on save and reloads the windows. Closing the window ends
  development mode.
- **The webview inspector** is available under `ray dev` and with `ray run --devtools`. A native
  binary only carries it when built with `--devtools`: in a release it does not exist.
- **Tests without a display.** `ray test` uses a headless backend: opening windows, installing
  menus and calling dialogs work in CI. A dialog answers its first button, or the index in
  `RAY_UI_ANSWER`; `RAY_UI_PICK` gives the path for file dialogs, and `RAY_UI_MSG` injects a
  message from the page. `ui.authenticate` is an `Err` there (there is nobody to ask) unless
  `RAY_UI_AUTH` is `ok` or `cancel`; `RAY_UI_AUTH_KIND` (`face`, `touch`) then sets what
  `ui.authentication_kind` answers. `RAY_UI_BACKEND=headless` turns that backend on for any run.
- **The page in a browser.** With `RAY_UI_BACKEND=http` the program runs without windows and
  serves its `ray://app` pages on `http://127.0.0.1:<port>/`, with `window.ray` working. Open
  that address in a browser, or drive it with a headless one (Playwright), and you test the page
  end to end against the real program. The address goes to stderr and `RAY_UI_HTTP_PORT` fixes
  the port. Nothing native is shown there: a dialog answers `RAY_UI_ANSWER` at once and a menu
  never emits its event. `ui.backend()` returns `"http"` (and the page reads
  `window.ray.backend`), so the page can draw its own dialogs and menus in that case.

## 11. Differences between systems

| | macOS | Linux | Windows | iOS and Android |
|---|---|---|---|---|
| Webview | WKWebView | WebKitGTK | WebView2 | the system's |
| Menu bar | global | per window | per window | none |
| Menu shortcuts | yes | no, click only | yes | |
| Declaring menus | at any time | before opening the window | before opening the window | |
| `autosave` | yes | no | no | |
| `titlebar_color` | yes | no | Windows 11 | |
| `full_content` | yes | like `document` | like `document` | |
| `window` in events | the handle | the handle | the handle | always 0 |

Linux needs GTK 3 and WebKitGTK installed, and Windows the WebView2 Runtime, which Windows 11
already ships. If they are missing, `ui.open` returns a clear error. `--without ui` leaves the
subsystem out of a binary that opens no windows.

## Next step

The notes leave the device: a [**server-rendered site**](ssr.en.md).

<!-- sync: sha256:b884aa52e41c -->
