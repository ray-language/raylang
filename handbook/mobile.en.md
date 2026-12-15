# Mobile app for iOS and Android

[Español](mobile.md) · English

In this chapter you build **Notes**, a notes app that runs on the iPhone and on Android with a
React + TypeScript interface and its data stored on the phone itself with `std/kv`. It is a single
raylang program: the same code opens a desktop window while you develop and is packaged as a
native app for each phone.

The complete project is in
[`examples/apps/notes-mobile`](../examples/apps/notes-mobile/), with its tests. Every raylang
block on this page is copied from that project, and CI checks that it still is.

## What you need

| For | You need |
|---|---|
| Any target | raylang and Node.js with npm, for the frontend |
| Compiling to native | a Rust toolchain (`ray toolchain install` installs a private one) |
| iOS | a Mac with Xcode, and the iOS targets: `ray toolchain add-target ios` |
| Android | the Android SDK and NDK (Android Studio installs them), Gradle 9 with JDK 17 or later, and the Android targets: `ray toolchain add-target android` |

`ray toolchain add-target` installs the Rust standard library for those targets into the toolchain
`ray` uses, whether your own or the private one `ray toolchain install` sets up (which is not on the
PATH, so a manual `rustup target add` does not reach it). Installing the private one from scratch is
one step: `ray toolchain install --targets ios,android`.

None of that is needed to start: up to section 7 the app is developed and tested on the desktop,
with just raylang and Node.js.

## 1. How a raylang mobile app is built

A raylang app on the phone has two parts that live **in the same process**:

- **The shell** is a minimal native app that `ray bundle` generates: an Xcode project on iOS and
  a Gradle project on Android. It shows a full-screen webview and starts your program.
- **Your raylang program**, compiled to machine code as a library. It opens the interface with
  `ui.open`, answers the page through a message bridge and stores its data wherever it wants.

The page does not talk HTTP to the program: it calls `window.ray.request(...)`, the message
reaches the program as an event, and the answer resolves the page's Promise. There is no server
and no open port, so no other app on the phone can talk to yours.

```text
                          the app: one process
┌────────────────────┐   window.ray.request(…)   ┌────────────────────┐
│ the shell's webview│ ────────────────────────▶ │  raylang program   │
│ React + TypeScript │ ◀──────────────────────── │  (machine code)    │
└────────────────────┘     ui.reply_json(…)      └────────────────────┘
  page served from                                 data: std/kv,
  ray://app/ (embedded)                            files, network
```

The split of work follows from that: the page draws and collects what the user does; the program
stores the data and talks to the network and the system. The page never touches the disk.

The interface is served from inside the binary through the `ray://app/` scheme. During
development, the Vite server loads it instead, with hot reload.

## 2. Create the project

`ray new` has a template with a Vite frontend. Any `npm create vite` template works; here, React
with TypeScript:

```sh
ray new notes-mobile --frontend react-ts
cd notes-mobile
npm create vite@latest frontend -- --template react-ts
npm --prefix frontend install
```

The resulting `ray.toml` declares the frontend, and we add the app's identity:

```toml
[package]
name = "notes-mobile"
version = "0.1.0"

[app]
name = "Notes"               # the name under the icon
id = "dev.raylang.notes"     # the iOS bundle id and the Android application id

[dependencies]

[frontend]
dev = "npm --prefix frontend run dev -- --strictPort --port 5173 --clearScreen false"
url = "http://localhost:5173"
build = "npm --prefix frontend run build"
dist = "frontend/dist"
```

With `[frontend]`, `ray dev` starts Vite for you, and `ray build --native` and `ray bundle` build
the frontend and put `frontend/dist` inside the binary.

## 3. The model and the store

Each note is a struct. `@derive(ToJson)` generates its `to_json()`, which serves both to store it
and to send it to the page:

<!-- check: project=examples/apps/notes-mobile -->
```rust
/// A note as it is stored and as the page receives it.
@derive(ToJson)
pub struct Note {
    id: string,
    title: string,
    body: string,
    updated_ms: int,
}
```

The data goes into `std/kv`, a key-value store in a single file. Each note is one key (its id, a
uuid v7, which sorts by creation time) and its JSON is the value. `save()` writes the file
**atomically**: first a temporary file, then a rename. If the system kills the app halfway through
a write, the previous file stays intact. On a phone that is not a detail: iOS and Android close
background apps without warning.

<!-- check: project=examples/apps/notes-mobile -->
```rust
/// Creates a note (empty `id`) or replaces an existing one, and persists the store.
pub fn save(
    store: kv.Store,
    id: string,
    title: string,
    body: string,
    now_ms: int
) -> Result<Note, string> {
    let clean = title.trim();
    if (clean.len() == 0) {
        return Result.Err("a note needs a title");
    }
    let key = if (id == "") { uuid.uuid_v7_at(now_ms) } else { id };
    if (id != "" && store.get(key).is_none()) {
        return Result.Err("no note with id " + id);
    }
    let note = Note { id: key, title: clean, body: body, updated_ms: now_ms };
    store.set_string(key, note.to_json());
    store.save()?;
    Result.Ok(note)
}
```

Errors are values: a note without a title returns `Err`, and `?` propagates a disk failure from
`store.save()` to the caller.

### Where the data lives

On the phone there is no useful working directory: the program starts with the current directory
at `/`. The right place depends on the system, and `$HOME` resolves it on both:

| System | `$HOME` is | The notes end up in | To look at them |
|---|---|---|---|
| iOS | the app container; its root is read-only, `Documents/` is writable | `<container>/Documents/Notes` | `xcrun simctl get_app_container booted dev.raylang.notes data` prints the path on the simulator |
| Android | the app's private folder, `files/` | `files/Documents/Notes` | `adb shell run-as dev.raylang.notes ls files/Documents/Notes` |
| Desktop | the user's home folder | `~/Documents/Notes` | the file manager |

Data in the private folder is deleted when the app is uninstalled, and no other app can read it.

<!-- check: project=examples/apps/notes-mobile -->
```rust
fn data_dir() -> string {
    match (env("NOTES_DIR")) {
        Option.Some(d) => d,
        Option.None => match (env("HOME")) {
            Option.Some(home) => home + "/Documents/Notes",
            Option.None => "notes-data",
        },
    }
}
```

`NOTES_DIR` lets tests or CI change the folder without touching the code.

`fs.data_dir("Notes")` saves you this table: it returns the app's data folder on each system,
already created. On iOS it is `Library/Application Support/Notes` inside the container, and on
Android `files/Notes`. The [next chapter](cross-platform.en.md) uses it.

## 4. The protocol with the page

Every request goes through one function: it receives the JSON the page sent and returns the JSON
of the answer. Since it does not depend on any window, `ray test` tests it like any other function.

<!-- check: project=examples/apps/notes-mobile -->
```rust
/// Answers one request from the page. `now_ms` comes from the caller so tests are deterministic.
pub fn handle(store: kv.Store, body: string, now_ms: int) -> string {
    let req = match (json.parse(body)) {
        Result.Ok(j) => j,
        Result.Err(e) => return fail("bad request: " + e),
    };
    let op = json.get_string(req, "op").unwrap_or("");
    if (op == "list") {
        return ok(notes.list(store));
    }
    if (op == "save") {
        let id = json.get_string(req, "id").unwrap_or("");
        let title = json.get_string(req, "title").unwrap_or("");
        let text = json.get_string(req, "body").unwrap_or("");
        return match (notes.save(store, id, title, text, now_ms)) {
            Result.Ok(_) => ok(notes.list(store)),
            Result.Err(e) => fail(e),
        };
    }
    if (op == "delete") {
        let id = json.get_string(req, "id").unwrap_or("");
        return match (notes.remove(store, id)) {
            Result.Ok(_) => ok(notes.list(store)),
            Result.Err(e) => fail(e),
        };
    }
    fail("unknown op '" + op + "'")
}
```

Every operation answers with the full list. For a notes app it is the simplest option: the
interface repaints from a single source of truth and there is no state to reconcile.

## 5. The program

`main` opens the store, mounts the embedded frontend, opens the window and handles events. The loop
receives three kinds of event:

<!-- check: project=examples/apps/notes-mobile -->
```rust
    while (true) {
        let e = match (ui.next_event()) {
            Result.Err(err) => {
                eprint("ui: " + err);
                return 1;
            },
            Result.Ok(e) => e,
        };
        // On the desktop, closing the window ends the app. On a phone it never arrives: the
        // system suspends or kills the process, which is why every change is already saved.
        if (e.kind == "closed" && e.window == window) {
            return 0;
        }
        if (e.kind == "lifecycle") {
            print("notes: app moved to the " + e.tag);
        }
        if (e.kind == "message") {
            match (ui.as_request(e)) {
                Option.Some(request) => {
                    let (id, body) = request;
                    let answer = api.handle(store, body, time.now());
                    let _ = ui.reply_json(e.window, id, answer);
                },
                Option.None => { },
            }
        }
    }
```

- `"message"` is a request from the page. `ui.as_request` decodes it and `ui.reply_json` answers:
  the page's Promise resolves with an object, not with text.
- `"lifecycle"` tells you when the app goes to the background (`tag == "background"`) or comes back
  (`"foreground"`). Notes has nothing to do, because every change is already saved.
- `"closed"` only arrives on the desktop. On the phone, the system suspends or kills the process
  without closing any window.

On the phone, `ui.open` does not create a new window: it hands the URL to the shell's webview. That
is why the same `main` works on the desktop and on mobile.

## 6. The interface in React

For the interface components —buttons, forms, dialogs, with light/dark theme and native dialogs
through the bridge— there is [ray-elements](https://elements.raylang.dev) (`ray add elements`),
which works in plain HTML, React or Vue; rayround and rayplay use it. Notes stays on bare React so
the whole bridge is visible.

The frontend is a normal React app. Everything it knows about raylang is in a small module that
wraps `window.ray.request` with types:

```ts
async function call(request: Record<string, string>): Promise<Note[]> {
  if (!window.ray) {
    throw new Error('No raylang program behind this page: open it with `ray dev`.')
  }
  const answer = (await window.ray.request(request)) as Answer
  if (!answer.ok) {
    throw new Error(answer.error)
  }
  return answer.notes
}

export const listNotes = () => call({ op: 'list' })

export const saveNote = (id: string, title: string, body: string) =>
  call({ op: 'save', id, title, body })

export const deleteNote = (id: string) => call({ op: 'delete', id })
```

The webview injects `window.ray` into every page it loads, both the Vite server during development
and the build embedded in the app. That is why the same code works in both cases. The main
component calls `listNotes()`, `saveNote()` and `deleteNote()` and repaints with the list they
return. It is in `frontend/src/App.tsx`.

Two CSS details matter on a phone:

- `viewport-fit=cover` in the `<meta name="viewport">` of `index.html`, together with
  `env(safe-area-inset-top)` and `env(safe-area-inset-bottom)` in the CSS, keeps the content away
  from the iPhone's dynamic island and home indicator.
- Text fields use `font-size: 16px` or more (Notes uses 17): below that, iOS zooms into the
  field when it gets focus and the page is left shifted.

## 7. Try it on the desktop

Before touching a phone, the whole app runs on the Mac, Linux or Windows:

```sh
ray test      # the model and the protocol, without a window
ray dev       # Vite + the program in a native window
```

`ray dev` starts the Vite server, waits until it answers and opens the window on it. If you edit a
React component, the page updates without reloading. If you edit a `.ray` file, only the program
restarts. The Notes tests create a store in a temporary folder and set the clock, so they are
deterministic:

<!-- check: project=examples/apps/notes-mobile -->
```rust
@test
fn notes_survive_reopening_the_store() {
    let dir = fs.make_temp_dir("notes-reopen").unwrap();
    let s = kv.open(dir + "/notes.kv").unwrap();
    let _ = notes.save(s, "", "Persisted", "", 1000).unwrap();
    let again = kv.open(dir + "/notes.kv").unwrap();
    assert_eq(notes.list(again)[0].title, "Persisted");
}
```

## 8. iOS

```sh
ray bundle --ios
```

`ray bundle --ios` builds the frontend, compiles the program as a static library for the iPhone
and the simulator, and generates an Xcode project in `Notes-ios/`. The **simulator** needs no
signing (unless the app uses `std/keychain`: then drop `CODE_SIGNING_ALLOWED=NO`, and Xcode signs
it locally without asking for a team):

```sh
cd Notes-ios
xcodebuild -project Notes.xcodeproj -target Notes -sdk iphonesimulator \
  -configuration Debug build CODE_SIGNING_ALLOWED=NO
xcrun simctl boot "iPhone 15 Pro"
xcrun simctl install booted build/Debug-iphonesimulator/Notes.app
xcrun simctl launch --console-pty booted dev.raylang.notes
```

With `--console-pty`, what the program prints shows up in your terminal: on start you will see
`notes: app moved to the foreground`. `--ios-target sim` builds only the simulator library, which
is quicker while you are not testing on a phone. The app icon comes from `[app] icon` in
`ray.toml`, a PNG.

For a **real iPhone**, declare your development team once in `ray.toml` and open the project in
Xcode:

```toml
[ios]
development_team = "ABCDE12345"
```

Every `ray bundle --ios` writes it into the project configuration. Picking the team only in Xcode
is not enough, because regenerating the bundle rewrites the project. If you only change the
program or the frontend there is no need to regenerate: the command that `ray bundle` prints
rebuilds the library and leaves the Xcode project as it was.

## 9. Android

```sh
ray bundle --android
```

It generates a Gradle project in `Notes-android/` with the program compiled as a `.so`. With an
emulator or a phone connected:

```sh
cd Notes-android
gradle assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n dev.raylang.notes/org.raylang.shell.MainActivity
adb logcat -s ray            # what the program prints
```

`--android-abi arm64|x86_64|all` picks the architecture: the emulator on an Apple Silicon Mac is
arm64. To **publish**, create a `release.jks` with `keytool` and a `keystore.properties` at the root
of the generated project; `gradle assembleRelease` produces the signed APK. Both files survive
regenerating the bundle and the passwords never go through `ray.toml`. The README the bundle
generates has the step-by-step.

On Android the data stays in the app's private folder. You can see it with
`adb shell run-as dev.raylang.notes ls files/Documents/Notes`.

## 10. Iterate on the phone without reinstalling

Rebuilding and installing the app for every change takes minutes. `ray dev --device` brings it down
to seconds: you install a **development app** once and, from then on, every time you save a `.ray`
file the new program is sent to the phone and restarts there.

| Step | How often |
|---|---|
| `ray bundle --ios --dev` (or `--android --dev`) and install the resulting app | once per phone |
| `ray dev --device` and scan the QR code | once per project |
| Save a file | every change |

### Install the development app

```sh
ray bundle --ios --dev        # or --android --dev
```

The app is called `Notes-dev` and lives next to the real one. It does not carry your program: it
carries the raylang VM and a pairing screen. Install it like the normal app (Xcode or `adb
install`), and from then on you never touch it again, however much the code changes.

### Pair the phone with the QR code

```sh
ray dev --device
```

The terminal prints the three steps and a **QR code**. Open the phone's camera, point it at the
code and tap the link that appears: `Notes-dev` opens already paired and receives the program. You
do not open the app first or type anything; the QR encodes your Mac's address on the local network,
the port and a token.

If you open `Notes-dev` by hand without scanning, it shows a screen with the same three steps and
asks you to use the camera. Below, folded, there is a field to **paste the link** the terminal
prints under the QR, for when the camera cannot read it (a low-contrast terminal, an emulator
without a camera).

The pairing is remembered on both sides: the app keeps the link, and the project keeps the port and
the token in `.ray-dev` (a hidden file that `ray new` already leaves out of git). Next time, run
`ray dev --device` and open `Notes-dev`; the terminal says "Already paired". The QR is still
printed, to pair a second phone.

### Save and see the change

The code runs **on the phone**, on its VM: files, network and permissions are the device's, and what
the program prints reaches your terminal. Every file you save is sent and the program restarts in
about a second. A change that does not compile is not sent: the diagnostic shows up in the terminal,
in amber, and the phone keeps the previous version.

On the desktop, `ray dev-client <url> <folder>` plays the phone's part, useful for testing the flow
in CI; the terminal prints the exact command at the foot of the banner.

### If something does not connect

- **The phone opens nothing when scanning.** Phone and Mac must be on the same Wi-Fi network, and
  the link is for *this* project's development app: `Notes-dev`, not another one.
- **"The computer stopped answering".** The app kept a link from an earlier session and `ray dev
  --device` is no longer running, or runs on another port (if the one in `.ray-dev` was busy, the
  terminal warns and asks you to pair again). Scan the new QR.
- **Version warning.** If the development app comes from a different raylang version than your
  Mac's, the terminal says so; the phone's toolchain compiles the program. Reinstall the app after
  updating raylang.

### The interface with hot reload

To iterate on the **interface** with hot reload too, the phone can load the Vite server on your
Mac:

1. start Vite listening on the network: `npm --prefix frontend run dev -- --host 0.0.0.0`;
2. build the app with `--devtools` (`ray bundle --ios --devtools`);
3. launch it with `RAY_DEV_FRONTEND_URL=http://<your-mac-ip>:5173` in the environment. In Xcode it
   is a scheme variable; on Android, `adb reverse tcp:5173 tcp:5173` and `http://127.0.0.1:5173`.

A release build always ignores that variable.

## 11. What changes compared to the desktop

The same `main` runs in all three places, but the system underneath does not behave the same:

| | Desktop | iOS | Android |
|---|---|---|---|
| The interface | a native window, with menus | the shell's webview, full screen | the shell's webview, full screen |
| `closed` event | when the window closes | never arrives | never arrives |
| `lifecycle` event | no | `background` and `foreground` | `background` and `foreground` |
| Current directory | where it was launched | `/` | `/` |
| `std/process` | yes | does not exist | does not exist |
| The page loads from | `ray://app/…` | `ray://app/…` | `https://app.ray.invalid/…` |
| What the program prints | the terminal | `simctl launch --console-pty`, or the Xcode console | `adb logcat -s ray` |
| Page errors and `console.error` | the inspector (`--devtools`) | the same console, prefixed `[page]` (shell from 1.27.65 on) | `adb logcat -s ray` |
| Inspecting the page | `ray dev`, or `ray run --devtools` | Safari, Develop menu, with `--devtools` | `chrome://inspect`, with `--devtools` |
| Light/dark mode | `prefers-color-scheme` follows the system | follows the system | follows the system, system bar icons included (shell from 1.27.64 on; regenerate an older shell) |
| Notifications (`std/notify`) | the notification center (in a `.app`) or libnotify | `UNUserNotificationCenter`: permission, scheduled, actions, badge | channels, the Android 13+ permission, scheduled ones that survive a reboot (shell from 1.27.91 on) |
| Alarms (`std/alarm`) | none (`"unsupported"`) | iOS 26+: AlarmKit, the system alert that breaks through silent mode and Focus (shell from 1.27.94 on); before iOS 26, `"unsupported"` | ring in a loop with the app closed: `setAlarmClock`, a foreground service and an alarm screen over the lock screen (shell from 1.27.93 on) |
| `ui.tab_bar(h, tabs, selected)` | none (`Err`): the page shows its own bar | the system tab bar (`UITabBarController`, Liquid Glass on iOS 26) over the page; taps arrive as `"tab"` events; shell from 1.27.120 on | the Material 3 NavigationBar below the page, with `[android] material = true` (`Err` without it) |
| `ui.nav_bar(h, bar)` | none (`Err`): the page shows its own bar | the system navigation bar (`UINavigationBar`): title, large title, back, buttons, buttons with a menu, search; events `"nav"`, `"back"`, `"search"`; shell from 1.27.120 on | the framework `Toolbar` above the page; no large title, every button on the right |
| `ui.set_accent(h, "#rrggbb")` | does nothing (`Ok`) | the tint of the window: the selected tab, the buttons of alerts and the caret of the page; the buttons of the navigation bar up to iOS 18 (iOS 26 draws them in one color); shell from 1.27.122 on | the selected tab of the tab bar (icon, label and indicator), with `[android] material = true`; shell from 1.27.122 on |
| `ui.popup_menu_at(h, x, y, items)` | opens at the pointer, like `ui.popup_menu` | the system menu (`UIMenu`, iOS 17.4+; Liquid Glass on iOS 26) anchored to a point of the page; the choice arrives as a `"menu"` event | the framework `PopupMenu` anchored to that point; same event |
| `ui.message` / `ui.alert` / `ui.confirm` | the native dialog of each desktop | the system alert (`UIAlertController`); the last button is the cancel one; shell from 1.27.120 on | the system `AlertDialog`; back or a tap outside answers the last button |
| `ui.authenticate(reason)` / `ui.authentication_kind()` | macOS: Touch ID or the password; `Err` on Linux and Windows | Face ID or Touch ID and, when they fail or there is none, the passcode; the shell writes `NSFaceIDUsageDescription` (`[app.plist]` replaces its text); shell from 1.27.126 on | the system `BiometricPrompt` with the PIN, pattern or password as the alternative (Android 10+; the system's credential screen on 7 to 9); shell from 1.27.126 on |
| `ui.share(h, text, files)` | none (`Err`): offer "copy" with `ui.clipboard_write` | the system share sheet (`UIActivityViewController`), text, links and files; shell from 1.27.120 on | the system chooser (`ACTION_SEND`), text and links only for now |
| `ui.clipboard_write(s)` / `ui.clipboard_read()` | the system clipboard | `UIPasteboard`, without the gesture `navigator.clipboard` asks for; reading text from another app makes iOS ask the user; shell from 1.27.123 on | `ClipboardManager`; reads only with the app in the foreground; shell from 1.27.123 on |
| `ui.reduce_transparency()` | macOS "Reduce transparency"; Windows "Transparency effects" off; `false` on Linux | "Reduce Transparency" in Accessibility; the change event needs a shell from 1.27.120 on | `false`: Android has no such setting |
| The camera in the page (`getUserMedia`) | the system's, as each desktop webview handles it | works in the program's page with `NSCameraUsageDescription` in `[app.plist]`; iOS asks once (shell from 1.27.127 on; before that WebKit asked again on every capture) | works in the program's page with `[android] camera = true`; Android asks once (shell from 1.27.128 on; before that the capture was always denied) |
| `ui.haptic(kind)` | the Force Touch trackpad on macOS; a no-op on Linux/Windows | the UIKit feedback generators | `HapticFeedbackConstants` on the view, following the "touch feedback" setting (shell from 1.27.91 on) |
| Safe areas | — | the webview fills the screen; the page reserves them with `env(safe-area-inset-*)` and `viewport-fit=cover` (shell from 1.27.91 on) | the page reserves them the same way |

What that forces you to do:

- **Save every change as soon as it happens.** The system suspends or kills the app without
  warning, so there is no "on exit" moment to save in. That is what Notes does.
- **Do not depend on the current directory.** Use `$HOME` (section 3) for data, and the embedded
  frontend or `std/embed` for resources.
- **Whatever must keep running in the background lives in the program.** JavaScript timers freeze
  when the app is not visible. An audio player plays from raylang, and
  `[ios] background_audio = true` and `[android] background_audio = true` keep it playing.
- **An alarm is not a notification.** A `std/notify` notification sounds once; for something
  that rings in a loop until the user answers, with the app closed, use `std/alarm` (Android,
  and iOS 26 or later). On an older iOS, the workaround is keeping the program alive with
  `[ios] background_audio = true` and a `std/audio` output open while the app is in the
  background, and playing the melody at its time: it does not survive closing the app, it
  drains the battery, and App Store review may question an audio session that only plays
  silence.
- **Do not write absolute URLs by hand.** On Android the page loads through
  `https://app.ray.invalid/…`, an alias of `ray://app/` that never reaches the network. Relative
  URLs and `fetch("/api/x")` work the same in all three places.
- **The camera is used from the page.** `std/ui` has no camera or code-scanner API: the page
  calls `navigator.mediaDevices.getUserMedia({video: true})` and shows the picture in a
  `<video playsinline muted autoplay>`. The permission has to be declared: on iOS,
  `NSCameraUsageDescription = "…"` in `[app.plist]` (the text the user will read); on Android,
  `[android] camera = true`. The system asks once, the first time the page opens the camera.
  Only the program's own page (`ray://app`) gets it with no further questions: for a remote
  site opened in the webview, iOS shows WebKit's prompt on every capture and Android denies it.
  Open it when the user taps the scan button, not at launch, and turn it off (`track.stop()`)
  when leaving that screen and on `lifecycle background`: on Android the page keeps capturing
  with the app in the background until the system cuts it off. The page's microphone works the same way with
  `NSMicrophoneUsageDescription` and `[android] record_audio = true`. The Android development
  app always declares both permissions, so a missing key only shows in the app generated with
  `ray bundle --android`: try it before publishing. To read a QR code,
  ray-elements ships `ray-qr-scanner`.
- **Ask for notifications in context.** `notify.request_permission()` opens the system dialog
  (iOS, Android 13+) and waits for the answer: call it when the user turns on what needs them,
  never at launch, and check `notify.status()` before relying on them. Whatever you schedule
  with `notify.schedule` shows with the app closed; a tap that opens it arrives as a
  `"notification"` event queued before `main` (`notify.event_tap`). Schedule with `std/notify`,
  not with the page's timers: they freeze in the background.

## 12. Options and configuration

The `ray bundle` options for the phone:

| Option | What it does |
|---|---|
| `--ios` | generates the Xcode project in `<Name>-ios/` |
| `--ios-target device\|sim\|both` | builds only the phone library or the simulator one; both by default |
| `--android` | generates the Gradle project in `<Name>-android/` |
| `--android-abi arm64\|x86_64\|all` | the architecture of the `.so`; arm64 by default |
| `--dev` | the development app, for `ray dev --device` |
| `--devtools` | allows inspecting the webview from Safari or Chrome |
| `--without list` | leaves subsystems out of the binary, for example `--without audio,sqlite` |

And what is declared in `ray.toml`:

| Key | Effect |
|---|---|
| `[app] name` | the name under the icon |
| `[app] id` | the iOS bundle id and, unless another is given, the Android application id |
| `[app] icon` | a PNG: the app icon on both systems |
| `[tls] post_quantum` | `false` removes the post-quantum hybrid key exchange from the app's TLS; it is on by default. A mobile app receives no environment variables, so this key is how you turn it off if your users' network does not tolerate the larger `ClientHello` |
| `[app.plist]` | keys that go as they are into the iOS `Info.plist`, for example the text of a permission |
| `[app] build` | the build number (`CFBundleVersion` and `versionCode`): the stores require a new one for every upload; `ray bundle --build N` overrides it. The app reads it with `process.app_build()`, and the version with `process.app_version()` |
| `[app.plist.<lang>]` | the `[app.plist]` keys with their text in that language (`[app.plist.en]`): permission texts and the name show in the phone's language |
| `[ios] devices` | `["iphone"]`, `["ipad"]` or both (both by default) |
| `[ios] orientations` | `"portrait"`, `"upside_down"`, `"landscape_left"`, `"landscape_right"` |
| `[ios] privacy_manifest` | your own `PrivacyInfo.xcprivacy`, instead of the one the shell generates (an app that collects data provides its own) |
| `[ios] development_team` | the development team, to install on a real iPhone |
| `[ios] background_audio` | audio keeps playing with the app in the background (`playback` session: opening the app stops other apps' music) |
| `[ios] audio_session` | `"playback"`, `"playback_mix"` (the app sounds with the silent switch on WITHOUT stopping other apps' music; while that music plays, the lock screen controls belong to the other app, not to `std/media`) or `"play_and_record"` (allows recording with `audio.open_input` and adds the microphone permission text), without the background mode |
| `[ios] background` / `background_dark` | the color (`#rrggbb`) of the launch screen and of the view under the page: no white flash; `background_dark` for dark mode |
| `[app] accent` / `accent_dark` | the brand color (`#rrggbb`) of the native pieces, and its dark variant: the selected tab of the tab bar on both systems, and on iOS also the buttons of alerts and the alert of `std/alarm`. On iOS it also tints the caret of the page (`caret-color` in CSS keeps your own). Without the key, the system's blue. `ui.set_accent` changes it at run time |
| `[ios] sounds` | files (caf/aiff/wav, ≤ 30 s) copied into the bundle for `std/notify`'s `Notification.sound_name` |
| `[android] application_id` | an application id different from `[app] id` |
| `[android] background_audio` | the same on Android, with a foreground service |
| `[android] record_audio` | declares the microphone permission, to record with `audio.open_input` and for the microphone of `getUserMedia` in the program's page; the dialog appears the first time the program opens an input or the page asks for it |
| `[android] camera` | declares the camera permission, for `getUserMedia` in the program's page; the dialog appears the first time the page opens the camera |
| `[android] material` | links Google's Material Components library and brings the native controls that need it (`ui.tab_bar`); opt-in, and with it the release build goes through R8 |
| `[android] sounds` | files (ogg/wav/mp3) copied to `res/raw/` for `std/notify`'s `Channel.sound` (the name, lowercase, without extension) |
| `[android] exact_alarms` | notifications scheduled with `std/notify` use exact alarms (the "Alarms & reminders" permission); without the key, inexact ones with minutes of slack |
| `[frontend]` | the frontend's commands and folder (section 2) |

## 13. Common problems

| Symptom | Cause and fix |
|---|---|
| `ray dev` exits with code 73 | the Vite port is taken by another process, usually an earlier session; the message says which |
| Xcode asks for a team after every `ray bundle --ios` | declare `[ios] development_team` in `ray.toml`: regenerating the bundle rewrites the project |
| The phone does not connect to `ray dev --device` | the link uses the local network: the phone and the computer must be on the same network |
| The development app shows "not found" | it was a bug up to 1.27.26; update raylang and regenerate the app with `ray bundle --ios --dev` or `--android --dev` |
| On Android the app sits under the status bar, or the keyboard covers the fields | the shell reserves the bars and the keyboard since 1.27.27; update raylang and regenerate the bundle |
| iOS zooms in when a text field is tapped | the field's font is smaller than 16px |
| The content sits under the dynamic island | `viewport-fit=cover` or the `env(safe-area-inset-*)` values are missing (section 6) |
| A change in `[app]` does not show up on the phone | the identity and the icon are written when the project is generated: run `ray bundle` again |

## Next step

The same Notes, now also on the **desktop**: macOS, Linux and Windows with native menus, dialogs
and SQLite, in the [cross-platform app](cross-platform.en.md).

<!-- sync: sha256:a2161ae3d90f -->
<!-- sync: sha256:a2161ae3d90f -->
