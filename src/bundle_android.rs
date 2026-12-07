//! M156 (§80b) — `ray bundle --android`: el proyecto GRADLE generado de una app Android. La
//! app es un SHELL delgado en Java (Activity + WebView a pantalla completa) que carga el
//! programa como cdylib (`System.loadLibrary("ray_app")` — `ray build --native --lib
//! --target aarch64-linux-android` por dentro): `RayBridge.start()` entra al `.so`
//! (`Java_org_raylang_shell_RayBridge_start` → registra handlers + `ray_start()`), y el
//! programa manda — su webserver embebido sirve la UI y `ui.open` entrega la URL al WebView.
//! MISMO FUENTE que el escritorio y que iOS.
//!
//! Decisiones de plantilla (plan M156): Java puro (sin toolchain kotlin), SIN
//! externalNativeBuild (todo lo nativo va dentro del .so — cero cmake/ninja), el paquete
//! Java es SIEMPRE `org.raylang.shell` (los símbolos JNI del .so son estables e
//! independientes del applicationId), cleartext SOLO para 127.0.0.1/localhost (network
//! security config, no el flag global), sin Gradle wrapper en v1 (el Gradle del sistema;
//! README documenta `gradle wrapper` para pinnear), `configChanges` en la Activity (la
//! rotación no recrea el WebView; si el sistema la mata igual, `RayBridge.lastUrl` recarga —
//! el espejo de la reconexión de escena de iOS).

use std::path::Path;

const SETTINGS_GRADLE: &str = r#"pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositories {
        google()
        mavenCentral()
    }
}
include ':app'
"#;

const GRADLE_PROPERTIES: &str = r#"# Generado por `ray bundle --android`.
org.gradle.jvmargs=-Xmx2g
android.useAndroidX=true
"#;

/// El manifest del shell: INTERNET (el webserver embebido escucha en 127.0.0.1) + cleartext
/// acotado por la network security config. `configChanges`: la rotación no recrea la Activity.
/// M160: `android:icon` SOLO cuando los PNG multi-densidad se generaron de verdad — el
/// atributo con los mipmaps ausentes rompe el build en aapt (generar-primero-decidir-después).
fn android_manifest(icon: bool, background_audio: bool, url_scheme: Option<&str>, exact_alarms: bool, alarm: bool, record_audio: bool, camera: bool) -> String {
    let icon_attr = if icon { "\n      android:icon=\"@mipmap/ic_launcher\"" } else { "" };
    // M330 D5: el shell de desarrollo abre las URLs de su propio esquema (el QR del enlace);
    // `singleTask` para que un enlace con la app abierta llegue a `onNewIntent` de la actividad
    // viva (con `standard` se apilaría una segunda actividad con otro WebView).
    let launch_mode = if url_scheme.is_some() { "\n        android:launchMode=\"singleTask\"" } else { "" };
    let url_filter = match url_scheme {
        Some(scheme) => format!(
            "\n      <intent-filter>\n        <action android:name=\"android.intent.action.VIEW\" />\n        <category android:name=\"android.intent.category.DEFAULT\" />\n        <category android:name=\"android.intent.category.BROWSABLE\" />\n        <data android:scheme=\"{scheme}\" />\n      </intent-filter>"
        ),
        None => String::new(),
    };
    // M324 (ray808 #18): el foreground service de reproducción y sus permisos (FOREGROUND_SERVICE
    // desde API 28, su tipo mediaPlayback desde API 34, la notificación desde API 33).
    let (audio_perms, audio_service) = if background_audio {
        (
            "\n  <uses-permission android:name=\"android.permission.FOREGROUND_SERVICE\" />\n  <uses-permission android:name=\"android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK\" />",
            "\n    <service\n        android:name=\".RayPlaybackService\"\n        android:exported=\"false\"\n        android:foregroundServiceType=\"mediaPlayback\" />",
        )
    } else {
        ("", "")
    };
    // M442 (IDEAS §121): std/notify — POST_NOTIFICATIONS (API 33; se pide en tiempo de ejecución
    // desde el programa, nunca al arrancar) y RECEIVE_BOOT_COMPLETED (normal, sin diálogo) para
    // rearmar las programadas tras reiniciar; el receiver nace deshabilitado y RayNotify lo
    // enciende mientras haya alguna pendiente. `[android] exact_alarms` añade SCHEDULE_EXACT_ALARM.
    // M465: `[android] record_audio = true` — el micrófono para `audio.open_input`. Es un permiso
    // «peligroso»: además de declararse aquí, el shell lo pide en un diálogo la primera vez que el
    // programa abre una entrada (RayNotify.recordPermission).
    // `MODIFY_AUDIO_SETTINGS` (normal, sin diálogo): el WebView lo pide para el micrófono de
    // `getUserMedia`; sin él captura «con funcionalidad reducida». El micrófono, no requerido:
    // `RECORD_AUDIO` lo implica y Play ocultaría la app a los dispositivos que no lo tienen.
    let record_perm = if record_audio { "\n  <uses-permission android:name=\"android.permission.RECORD_AUDIO\" />\n  <uses-permission android:name=\"android.permission.MODIFY_AUDIO_SETTINGS\" />\n  <uses-feature android:name=\"android.hardware.microphone\" android:required=\"false\" />" } else { "" };
    // ray-giftcard #557: `[android] camera = true` — la cámara de `getUserMedia` en la página.
    // Otro permiso «peligroso»: el shell lo pide la primera vez que la página abre la cámara
    // (`rayMediaRequest`). `required="false"`: sin esto Play oculta la app a los dispositivos
    // sin cámara, y la app solo la usa si la hay. El permiso implica también el autoenfoque,
    // que deja fuera a las cámaras de foco fijo (tabletas, Chromebooks): va aparte.
    let camera_perm = if camera { "\n  <uses-permission android:name=\"android.permission.CAMERA\" />\n  <uses-feature android:name=\"android.hardware.camera\" android:required=\"false\" />\n  <uses-feature android:name=\"android.hardware.camera.autofocus\" android:required=\"false\" />" } else { "" };
    let exact_perm = if exact_alarms && !alarm { "\n  <uses-permission android:name=\"android.permission.SCHEDULE_EXACT_ALARM\" />" } else { "" };
    // M448 (IDEAS §122): std/alarm — SOLO si el programa lo importa (Google Play reserva estos
    // permisos a apps de alarma/calendario). `USE_EXACT_ALARM` (API 33+, sin diálogo) y
    // `SCHEDULE_EXACT_ALARM` hasta la 32 (concedido por defecto ahí); el full-screen intent de la
    // pantalla de alarma; el servicio en primer plano que suena; y sus tres componentes.
    let (alarm_perms, alarm_components) = if alarm {
        (
            format!(
                "\n  <uses-permission android:name=\"android.permission.USE_EXACT_ALARM\" />\n  <uses-permission android:name=\"android.permission.SCHEDULE_EXACT_ALARM\"{} />\n  <uses-permission android:name=\"android.permission.USE_FULL_SCREEN_INTENT\" />{}",
                if exact_alarms { "" } else { " android:maxSdkVersion=\"32\"" },
                if background_audio { "" } else { "\n  <uses-permission android:name=\"android.permission.FOREGROUND_SERVICE\" />\n  <uses-permission android:name=\"android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK\" />" }
            ),
            "\n    <activity\n        android:name=\".RayAlarmActivity\"\n        android:exported=\"false\"\n        android:showWhenLocked=\"true\"\n        android:turnScreenOn=\"true\"\n        android:excludeFromRecents=\"true\"\n        android:launchMode=\"singleInstance\"\n        android:taskAffinity=\"\"\n        android:theme=\"@style/RayTheme\" />\n    <service\n        android:name=\".RayAlarmService\"\n        android:exported=\"false\"\n        android:foregroundServiceType=\"mediaPlayback\" />\n    <receiver\n        android:name=\".RayAlarmReceiver\"\n        android:exported=\"false\" />",
        )
    } else {
        (String::new(), "")
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
  <uses-permission android:name="android.permission.INTERNET" />
  <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />
  <uses-permission android:name="android.permission.USE_BIOMETRIC" />
  <uses-permission android:name="android.permission.RECEIVE_BOOT_COMPLETED" />{exact_perm}{alarm_perms}{audio_perms}{record_perm}{camera_perm}
  <application
      android:label="@string/app_name"{icon_attr}
      android:networkSecurityConfig="@xml/network_security_config"
      android:theme="@style/RayTheme">
    <activity
        android:name=".MainActivity"
        android:exported="true"{launch_mode}
        android:configChanges="orientation|screenSize|screenLayout|keyboardHidden|uiMode">
      <intent-filter>
        <action android:name="android.intent.action.MAIN" />
        <category android:name="android.intent.category.LAUNCHER" />
      </intent-filter>{url_filter}
    </activity>{audio_service}{alarm_components}
    <receiver
        android:name=".RayNotifyReceiver"
        android:exported="false"
        android:enabled="false">
      <intent-filter>
        <action android:name="android.intent.action.BOOT_COMPLETED" />
        <action android:name="android.intent.action.TIMEZONE_CHANGED" />
        <action android:name="android.intent.action.TIME_SET" />
      </intent-filter>
    </receiver>
  </application>
</manifest>
"#
    )
}

/// rayplay #177: el tema de la Activity sigue al modo claro/oscuro del sistema por el
/// calificador `values-night/`. El WebView deriva `prefers-color-scheme` del atributo
/// `isLightTheme` del tema (API 33+), así que la página lo ve como en iOS y el escritorio.
const STYLES_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<resources>
  <style name="RayTheme" parent="@android:style/Theme.Material.Light.NoActionBar">
    <!-- rayplay #181: iconos oscuros en la barra de estado sobre el fondo claro -->
    <item name="android:windowLightStatusBar">true</item>
  </style>
</resources>
"#;

const STYLES_NIGHT_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<resources>
  <style name="RayTheme" parent="@android:style/Theme.Material.NoActionBar">
    <item name="android:windowLightStatusBar">false</item>
  </style>
</resources>
"#;

/// Cleartext SOLO para el loopback (el patrón del proyecto: el webserver embebido en
/// 127.0.0.1) — jamás `usesCleartextTraffic` global.
const NETWORK_SECURITY_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<network-security-config>
  <domain-config cleartextTrafficPermitted="true">
    <domain includeSubdomains="false">127.0.0.1</domain>
    <domain includeSubdomains="false">localhost</domain>
  </domain-config>
</network-security-config>
"#;

/// La Activity: WebView a pantalla completa + el shim del puente IPC (M152 — `window.ray.send`
/// llega como evento "message" con window 0, como en el shell iOS) + eventos lifecycle.
const MAIN_ACTIVITY_JAVA: &str = r#"package org.raylang.shell;

import android.app.Activity;
import android.content.Intent;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.Bundle;
import android.webkit.JavascriptInterface;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import androidx.webkit.WebSettingsCompat;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import java.util.Collections;

public class MainActivity extends Activity {
    // El puente IPC — el MISMO contrato que el user script de WKWebView (window.ray.send /
    // request / _deliver / _deliver_json).
    static final String RAY_SHIM =
        "(function(){var p={},n=0;function e(t){return typeof t==='string'?t:JSON.stringify(t)}"
            + "function q(s){RayAndroid.send(String(s).replace(/\\u0000/g,''))}"
            + "window.ray={send:function(t){q(e(t))},request:function(t){n=n+1;var i=n;"
            + "return new Promise(function(r){p[i]=r;q('\\u0001q\\u0001'+i+'\\u0001'+e(t))})},"
            + "_deliver:function(i,v){var r=p[i];if(r){delete p[i];r(v)}},"
            + "_deliver_json:function(i,t){var r=p[i];if(r){delete p[i];r(JSON.parse(t))}},backend:'native'}})()";

    // El <input type="file"> de la página abre el selector del sistema.
    private static final int RAY_FILE_CHOOSER = 7001;
    private ValueCallback<Uri[]> rayFileCallback = null;
    private WebView rayWeb = null;
    // M382: `ui.pick_file*` del programa → ACTION_OPEN_DOCUMENT; lo elegido se COPIA al cacheDir
    // de la app (un content:// no es una ruta) y las rutas vuelven por RayBridge.pickResult.
    private static final int RAY_PICK = 7002;
    private long rayPickId = 0;
    static MainActivity rayCurrent = null;

    void rayPick(String spec) {
        String[] f = spec.split("\n", -1); // id, kind, title, multiple, extensiones (a,b,c)
        long id = Long.parseLong(f[0]);
        if (rayPickId != 0) {
            RayBridge.pickResult(id, "", "ui: a file picker is already open");
            return;
        }
        rayPickId = id;
        Intent in = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        in.addCategory(Intent.CATEGORY_OPENABLE);
        in.setType("*/*");
        java.util.ArrayList<String> mimes = new java.util.ArrayList<>();
        for (String ext : f[4].split(",")) {
            if (ext.isEmpty()) continue;
            String m = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext.toLowerCase());
            if (m != null && !mimes.contains(m)) mimes.add(m);
        }
        if (!mimes.isEmpty()) in.putExtra(Intent.EXTRA_MIME_TYPES, mimes.toArray(new String[0]));
        if (f[3].equals("1")) in.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
        if (!f[2].isEmpty()) in.putExtra(Intent.EXTRA_TITLE, f[2]);
        try {
            startActivityForResult(in, RAY_PICK);
        } catch (Exception e) {
            rayPickId = 0;
            RayBridge.pickResult(id, "", "ui: no file picker on this device: " + e);
        }
    }

    private String rayDisplayName(Uri uri) {
        try (android.database.Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int i = c.getColumnIndex(android.provider.OpenableColumns.DISPLAY_NAME);
                if (i >= 0 && c.getString(i) != null) return c.getString(i);
            }
        } catch (Exception ignored) {
        }
        String last = uri.getLastPathSegment();
        return last == null ? "file" : last.replace('/', '_');
    }

    private void rayFinishPick(long id, int resultCode, Intent data) {
        java.util.ArrayList<Uri> uris = new java.util.ArrayList<>();
        if (resultCode == RESULT_OK && data != null) {
            if (data.getClipData() != null) {
                for (int i = 0; i < data.getClipData().getItemCount(); i++) uris.add(data.getClipData().getItemAt(i).getUri());
            } else if (data.getData() != null) {
                uris.add(data.getData());
            }
        }
        if (uris.isEmpty()) {
            RayBridge.pickResult(id, "", null); // cancelado
            return;
        }
        // Copiar fuera del hilo principal: un archivo de decenas de MB no debe congelar la UI.
        new Thread(() -> {
            StringBuilder paths = new StringBuilder();
            String err = null;
            java.io.File dir = new java.io.File(getCacheDir(), "ray-picked/" + System.currentTimeMillis());
            dir.mkdirs();
            for (Uri uri : uris) {
                try (java.io.InputStream src = getContentResolver().openInputStream(uri)) {
                    if (src == null) throw new java.io.IOException("no stream for " + uri);
                    java.io.File out = new java.io.File(dir, rayDisplayName(uri));
                    try (java.io.FileOutputStream dst = new java.io.FileOutputStream(out)) {
                        byte[] buf = new byte[1 << 16];
                        int n;
                        while ((n = src.read(buf)) > 0) dst.write(buf, 0, n);
                    }
                    paths.append(out.getAbsolutePath()).append('\n');
                } catch (Exception e) {
                    err = "ui: could not read the picked file: " + e;
                }
            }
            RayBridge.pickResult(id, paths.toString(), err);
        }).start();
    }
    // `[android] background_audio` — foreground service mientras la app está
    // en segundo plano, para que el sistema no mate el proceso (y con él std/audio).
    static final boolean RAY_BACKGROUND_AUDIO = /*RAY_BACKGROUND_AUDIO*/false;

    // #519: la columna del WebView y la barra nativa que lleva debajo (null = ninguna).
    private android.widget.LinearLayout rayColumn;
    private android.widget.FrameLayout rayFrame;
    private android.view.View rayBottomBar;
    private android.view.View rayTopBar;
    private android.view.View rayAnchor;
    private boolean rayNight; // el modo con el que se pintó lo nativo (rayApplyTheme)

    // #519: pone `bar` sobre el WebView (o la quita con null). No toca los insets: la barra de
    // estado ya la reserva el marco.
    void raySetTopBar(android.view.View bar) {
        if (rayColumn == null || bar == rayTopBar) {
            return;
        }
        if (rayTopBar != null) {
            rayColumn.removeView(rayTopBar);
        }
        rayTopBar = bar;
        if (bar != null) {
            if (bar.getParent() instanceof android.view.ViewGroup) {
                ((android.view.ViewGroup) bar.getParent()).removeView(bar);
            }
            rayColumn.addView(bar, 0, new android.widget.LinearLayout.LayoutParams(
                android.widget.LinearLayout.LayoutParams.MATCH_PARENT,
                android.widget.LinearLayout.LayoutParams.WRAP_CONTENT));
        }
    }

    // #519: una vista de 1 px en el punto (x, y) de la página (px de CSS = dp), para anclar un
    // menú del sistema. Los márgenes cuentan desde el relleno del marco; el WebView empieza
    // más abajo cuando lleva encima la barra de navegación.
    android.view.View rayAnchorAt(int x, int y) {
        float density = getResources().getDisplayMetrics().density;
        if (rayAnchor == null) {
            rayAnchor = new android.view.View(this);
            rayFrame.addView(rayAnchor);
        }
        android.widget.FrameLayout.LayoutParams lp = new android.widget.FrameLayout.LayoutParams(1, 1);
        lp.leftMargin = Math.round(x * density) + (rayWeb != null ? rayWeb.getLeft() : 0);
        lp.topMargin = Math.round(y * density) + (rayWeb != null ? rayWeb.getTop() : 0);
        rayAnchor.setLayoutParams(lp);
        return rayAnchor;
    }

    // Pone `bar` bajo el WebView (o la quita con null) y rehace los insets.
    void raySetBottomBar(android.view.View bar) {
        if (rayColumn == null || bar == rayBottomBar) {
            return;
        }
        if (rayBottomBar != null) {
            rayColumn.removeView(rayBottomBar);
        }
        rayBottomBar = bar;
        if (bar != null) {
            if (bar.getParent() instanceof android.view.ViewGroup) {
                ((android.view.ViewGroup) bar.getParent()).removeView(bar);
            }
            rayColumn.addView(bar, new android.widget.LinearLayout.LayoutParams(
                android.widget.LinearLayout.LayoutParams.MATCH_PARENT,
                android.widget.LinearLayout.LayoutParams.WRAP_CONTENT));
        }
        if (rayFrame != null) {
            rayFrame.requestApplyInsets();
        }
    }


    // rayplay #177: la página sigue al sistema con `prefers-color-scheme`, como en iOS y el
    // escritorio. Desde la API 33 el WebView lo deriva del atributo `isLightTheme` del tema
    // (RayTheme: `values/` claro, `values-night/` oscuro) y basta con no recrear la Activity
    // (`uiMode` en configChanges). En la 29–32 hay que pedirlo con force dark, y SOLO para las
    // páginas que traen tema oscuro propio: sin oscurecer algorítmicamente las demás.
    // rayplay #181: los iconos de las barras del sistema (hora, batería, navegación) siguen al
    // modo — oscuros sobre el fondo claro, claros sobre el oscuro. El tema lo pide al arrancar
    // (`windowLightStatusBar`), pero como la Activity no se recrea al cambiar de modo hay que
    // reaplicarlo a mano: API 30+ por WindowInsetsController; antes, por los flags de systemUi.
    @SuppressWarnings("deprecation")
    private void rayApplyTheme(Configuration cfg) {
        boolean night = (cfg.uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        rayNight = night;
        android.view.View decor = getWindow().getDecorView();
        // El fondo de la ventana (lo que se ve tras las barras del sistema con targetSdk 35) se
        // instanció con el tema del arranque y no sigue al cambio de modo: se vuelve a resolver
        // `colorBackground` del tema vigente y se fija a mano (rayplay #181, segunda vuelta).
        android.util.TypedValue tv = new android.util.TypedValue();
        if (getTheme().resolveAttribute(android.R.attr.colorBackground, tv, true)) {
            getWindow().setBackgroundDrawable(new android.graphics.drawable.ColorDrawable(tv.data));
        }
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            android.view.WindowInsetsController c = decor.getWindowInsetsController();
            if (c != null) {
                int light = android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                    | android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                c.setSystemBarsAppearance(night ? 0 : light, light);
            }
        } else {
            int flags = decor.getSystemUiVisibility();
            int light = android.view.View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
            if (android.os.Build.VERSION.SDK_INT >= 26) { light |= android.view.View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR; }
            decor.setSystemUiVisibility(night ? (flags & ~light) : (flags | light));
        }
        if (rayWeb != null) { rayApplyDarkMode(rayWeb, night); }
    }

    private static void rayApplyDarkMode(WebView web, boolean night) {
        if (android.os.Build.VERSION.SDK_INT >= 33) { return; }
        if (WebViewFeature.isFeatureSupported(WebViewFeature.FORCE_DARK_STRATEGY)) {
            WebSettingsCompat.setForceDarkStrategy(web.getSettings(), WebSettingsCompat.DARK_STRATEGY_WEB_THEME_DARKENING_ONLY);
        }
        if (WebViewFeature.isFeatureSupported(WebViewFeature.FORCE_DARK)) {
            WebSettingsCompat.setForceDark(web.getSettings(), night ? WebSettingsCompat.FORCE_DARK_ON : WebSettingsCompat.FORCE_DARK_OFF);
        }
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        boolean was = rayNight;
        rayApplyTheme(newConfig);
        if (was != rayNight) {
            // Las barras nativas se construyeron con los colores del modo anterior, y la
            // Activity no se recrea (`uiMode` en configChanges): se rehacen con el tema de ahora.
            RayNav.restore();
            /*RAY_TABS_RESTORE*/
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // El programa corre con cwd=/ y sin HOME — no tendría dónde escribir.
        // HOME = el directorio de datos privado de la app; TMPDIR = su caché (fs.temp_dir()).
        try {
            android.system.Os.setenv("HOME", getFilesDir().getAbsolutePath(), true);
            android.system.Os.setenv("TMPDIR", getCacheDir().getAbsolutePath(), true);
            // El nombre visible de la app, para la pantalla de emparejamiento de la librería de
            // desarrollo (la misma para todos los proyectos).
            android.system.Os.setenv("RAY_DEV_APP_NAME", getApplicationInfo().loadLabel(getPackageManager()).toString(), true);
        } catch (Exception e) { }
        WebView web = new WebView(this);
        web.getSettings().setJavaScriptEnabled(true);
        web.getSettings().setDomStorageEnabled(true);
        web.getSettings().setAllowFileAccess(true);
        rayWeb = web;
        /*RAY_DEVTOOLS*/
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(WebView v, ValueCallback<Uri[]> cb, FileChooserParams params) {
                if (rayFileCallback != null) { rayFileCallback.onReceiveValue(null); }
                rayFileCallback = cb;
                Intent intent = params.createIntent();
                try {
                    startActivityForResult(intent, RAY_FILE_CHOOSER);
                } catch (Exception e) {
                    rayFileCallback = null;
                    return false;
                }
                return true;
            }

            @Override
            public void onPermissionRequest(android.webkit.PermissionRequest request) {
                rayMediaRequest(request); // ray-giftcard #557: getUserMedia
            }

            @Override
            public void onPermissionRequestCanceled(android.webkit.PermissionRequest request) {
                rayMediaQueue.remove(request);
            }
        });
        web.addJavascriptInterface(new RayJs(), "RayAndroid");
        // El shim va como script de INICIO DE DOCUMENTO, antes de cualquier
        // <script> de la página — una página servida por ray://app ejecuta el suyo antes de que
        // llegue onPageStarted. Si el WebView del dispositivo no lo soporta, onPageStarted como antes.
        boolean shimAtStart = false;
        if (WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
            WebViewCompat.addDocumentStartJavaScript(web, RAY_SHIM, Collections.singleton("*"));
            shimAtStart = true;
        }
        final boolean shimInjected = shimAtStart;
        web.setWebViewClient(new WebViewClient() {
            @Override
            public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest req) {
                // ray://app/… (y su alias https) se sirve desde el programa.
                return RayScheme.intercept(req);
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest req) {
                // Un enlace ray://app/… navega por el alias https (origen y fetch() válidos).
                String u = req.getUrl().toString();
                if (u.startsWith("ray://app")) {
                    v.loadUrl(RayScheme.alias(u));
                    return true;
                }
                return false;
            }

            @Override
            public void doUpdateVisitedHistory(WebView v, String url, boolean isReload) {
                rayCommittedUrl = url; // #557: de quién es la página de arriba
                super.doUpdateVisitedHistory(v, url, isReload);
            }

            @Override
            public void onPageStarted(WebView v, String url, Bitmap favicon) {
                if (!shimInjected) {
                    v.evaluateJavascript(RAY_SHIM, null); // WebView sin DOCUMENT_START_SCRIPT
                }
            }
        });
        // El shell apunta a la API 35, donde Android dibuja de borde a borde: sin esto la
        // página queda bajo la barra de estado y el teclado tapa los campos. El WebView va dentro
        // de un FrameLayout que recibe como relleno las barras del sistema, el recorte de la
        // cámara y el teclado (API 30+; antes el sistema ya reserva esas zonas por su cuenta).
        android.widget.FrameLayout frame = new android.widget.FrameLayout(this);
        // #519: el WebView va en una columna, con sitio debajo para una barra nativa
        // (`raySetBottomBar`); sin barra, el WebView la ocupa entera.
        rayColumn = new android.widget.LinearLayout(this);
        rayColumn.setOrientation(android.widget.LinearLayout.VERTICAL);
        rayColumn.addView(web, new android.widget.LinearLayout.LayoutParams(
            android.widget.LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        frame.addView(rayColumn, new android.widget.FrameLayout.LayoutParams(
            android.widget.FrameLayout.LayoutParams.MATCH_PARENT,
            android.widget.FrameLayout.LayoutParams.MATCH_PARENT));
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            frame.setOnApplyWindowInsetsListener(new android.view.View.OnApplyWindowInsetsListener() {
                @Override
                public android.view.WindowInsets onApplyWindowInsets(android.view.View v, android.view.WindowInsets insets) {
                    android.graphics.Insets b = insets.getInsets(
                        android.view.WindowInsets.Type.systemBars()
                            | android.view.WindowInsets.Type.displayCutout()
                            | android.view.WindowInsets.Type.ime());
                    // #519: con barra inferior, la zona de la navegación del sistema es SUYA (la
                    // barra se extiende hasta el borde con su color); con el teclado abierto la
                    // barra se retira y el relleno vuelve al marco.
                    boolean keyboard = insets.isVisible(android.view.WindowInsets.Type.ime());
                    if (rayBottomBar != null) {
                        rayBottomBar.setVisibility(keyboard ? android.view.View.GONE : android.view.View.VISIBLE);
                        rayBottomBar.setPadding(0, 0, 0, keyboard ? 0 : b.bottom);
                    }
                    v.setPadding(b.left, b.top, b.right, rayBottomBar != null && !keyboard ? 0 : b.bottom);
                    return android.view.WindowInsets.CONSUMED;
                }
            });
        }
        rayFrame = frame;
        setContentView(frame);
        rayApplyTheme(getResources().getConfiguration()); // tras setContentView: ya hay decor view
        RayBridge.attach(web);
        rayCurrent = this;
        RayNav.restore(); // #519: la barra de navegación que había
        /*RAY_TABS_RESTORE*/
        if (RayBridge.lastUrl != null) {
            web.loadUrl(RayBridge.lastUrl); // recreación: el programa sigue vivo, recargar
        }
        RayBridge.startOnce();
        RayAlarm.catchUp(getApplicationContext()); // M448: lo que el reinicio dejó sin armar
        RayAlarm.deliverPending(getApplicationContext()); // M448: alarmas respondidas con la app cerrada
        rayNotificationIntent(getIntent()); // M442: la app arrancó por una notificación pulsada
        /*RAY_DEV_LINK_ONCREATE*/
    }

    // M442 (std/notify): la pulsación de una notificación llega como Intent a esta Activity (viva:
    // onNewIntent; cerrada: onCreate) con el tag del evento `"notification"` en un extra.
    private static void rayNotificationIntent(Intent intent) {
        String tag = intent != null ? intent.getStringExtra(RayNotify.EXTRA_TAP) : null;
        if (tag != null) {
            intent.removeExtra(RayNotify.EXTRA_TAP);
            RayBridge.pushEvent("notification", 0, tag);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        rayNotificationIntent(intent);
        /*RAY_DEV_LINK_NEWINTENT*/
    }

    // M442: el diálogo de POST_NOTIFICATIONS (Android 13+) lo abre std/notify.request_permission;
    // mientras está delante la Activity se pausa y NO debe salir un `lifecycle background`
    // fantasma (findings #99).
    boolean raySuppressLifecycle = false;
    // ¿Está pausada? Quien sube `raySuppressLifecycle` sin saber si el sistema llegará a pausar
    // la Activity (RayAuth) lo mira para bajarla él si no hubo pausa.
    boolean rayPaused = false;

    // ray-giftcard #557: la cámara y el micrófono de `getUserMedia`. Un WebView de Android niega
    // toda captura si su `WebChromeClient` no contesta `onPermissionRequest`, y no tiene diálogo
    // propio. El shell concede SOLO a la página del programa (`ray://app`, que aquí es su alias
    // https) cuando además es la página de arriba, y solo cámara y micrófono; lo demás se niega.
    // El permiso de verdad lo da Android, una vez, con su diálogo: `CAMERA` hay que declararlo
    // con `[android] camera = true`, y `RECORD_AUDIO` con `[android] record_audio = true`.
    //
    // Una Activity solo puede tener UN `requestPermissions` en vuelo (el siguiente se cancela
    // con resultados vacíos), y la página puede pedir dos veces seguidas: las peticiones que
    // esperan al diálogo hacen cola y se contestan todas con lo que el usuario decida. Si el
    // diálogo en vuelo es de `std/notify` o de `std/audio`, el de la cámara sale al cerrarse.
    static final int RAY_MEDIA_REQUEST = 7006;
    // La URL del último documento que el WebView CONFIRMÓ en el marco principal.
    private String rayCommittedUrl = null;
    private final java.util.ArrayList<android.webkit.PermissionRequest> rayMediaQueue = new java.util.ArrayList<android.webkit.PermissionRequest>();
    boolean rayMediaAsking = false;

    // ¿Declara el manifest este permiso? Pedir uno sin declarar se niega sin enseñar nada.
    static boolean rayDeclares(android.content.Context c, String permission) {
        try {
            String[] asked = c.getPackageManager().getPackageInfo(c.getPackageName(), android.content.pm.PackageManager.GET_PERMISSIONS).requestedPermissions;
            if (asked != null) {
                for (String p : asked) { if (permission.equals(p)) { return true; } }
            }
        } catch (Exception e) { }
        return false;
    }

    private static boolean rayOwnOrigin(Uri u) {
        return u != null && "https".equals(u.getScheme()) && RayScheme.ALIAS_HOST.equals(u.getHost()) && u.getPort() == -1;
    }

    // El permiso de Android de cada recurso pedido; null si alguno no es cámara ni micrófono.
    private static java.util.ArrayList<String> rayMediaPermissions(android.webkit.PermissionRequest request) {
        java.util.ArrayList<String> out = new java.util.ArrayList<String>();
        for (String resource : request.getResources()) {
            if (android.webkit.PermissionRequest.RESOURCE_VIDEO_CAPTURE.equals(resource)) {
                out.add("android.permission.CAMERA");
            } else if (android.webkit.PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(resource)) {
                out.add("android.permission.RECORD_AUDIO");
            } else {
                return null;
            }
        }
        return out;
    }

    private void rayMediaAnswer(android.webkit.PermissionRequest request, boolean grant) {
        try {
            if (grant) { request.grant(request.getResources()); } else { request.deny(); }
        } catch (Exception e) { } // la página ya no está
    }

    private void rayMediaRequest(android.webkit.PermissionRequest request) {
        // `rayCommittedUrl`, no `getUrl()`: este ya da la navegación PENDIENTE, y mientras carga
        // la página propia la de arriba sigue siendo la anterior.
        // Antes del primer documento confirmado no hay página anterior que pueda estar encima:
        // vale la URL del WebView (una petición en la carga misma llega antes que el aviso).
        String top = rayCommittedUrl != null ? rayCommittedUrl : (rayWeb != null ? rayWeb.getUrl() : null);
        if (!rayOwnOrigin(request.getOrigin()) || top == null || !rayOwnOrigin(Uri.parse(top))) {
            android.util.Log.w("ray", "getUserMedia: denied for " + request.getOrigin() + " under the page " + top + " (only the program's own page, ray://app, gets the camera or the microphone)");
            request.deny();
            return;
        }
        java.util.ArrayList<String> needed = rayMediaPermissions(request);
        if (needed == null || needed.isEmpty()) {
            android.util.Log.w("ray", "getUserMedia: denied, the page asked for something other than the camera or the microphone");
            request.deny();
            return;
        }
        boolean missing = false;
        for (String permission : needed) {
            if (checkSelfPermission(permission) == android.content.pm.PackageManager.PERMISSION_GRANTED) { continue; }
            if (!rayDeclares(this, permission)) {
                String key = permission.endsWith("CAMERA") ? "camera" : "record_audio";
                android.util.Log.w("ray", "getUserMedia: " + permission + " is not in the manifest (set [android] " + key + " = true in ray.toml)");
                request.deny();
                return;
            }
            missing = true;
        }
        if (!missing) { request.grant(request.getResources()); return; }
        rayMediaQueue.add(request);
        rayMediaAsk();
    }

    // Abre el diálogo de Android por lo que le falta a la cola, si no hay otro en vuelo.
    void rayMediaAsk() {
        if (rayMediaAsking || rayMediaQueue.isEmpty() || RayNotify.pendingPermission != 0 || RayNotify.pendingRecord != 0) { return; }
        java.util.LinkedHashSet<String> ask = new java.util.LinkedHashSet<String>();
        for (android.webkit.PermissionRequest request : rayMediaQueue) {
            for (String permission : rayMediaPermissions(request)) {
                if (checkSelfPermission(permission) != android.content.pm.PackageManager.PERMISSION_GRANTED) { ask.add(permission); }
            }
        }
        if (ask.isEmpty()) { rayMediaSettle(null); return; }
        rayMediaAsking = true;
        if (!rayPaused) { raySuppressLifecycle = true; } // pausada ya: no habría pausa que la baje
        requestPermissions(ask.toArray(new String[0]), RAY_MEDIA_REQUEST);
    }

    // Tras cerrarse un diálogo de permisos (el de la cámara o el de `std/notify`/`std/audio`):
    // concede lo que ya tiene todo, niega lo que dependía de un permiso que ESE diálogo preguntó
    // y el usuario no dio, y deja en cola lo que necesita otro permiso (saldrá su diálogo). Con
    // `asked` null se niega todo lo que no esté completo.
    private void rayMediaSettle(String[] asked) {
        java.util.ArrayList<android.webkit.PermissionRequest> queue = new java.util.ArrayList<android.webkit.PermissionRequest>(rayMediaQueue);
        rayMediaQueue.clear();
        for (android.webkit.PermissionRequest request : queue) {
            boolean ok = true;
            boolean refused = asked == null;
            for (String permission : rayMediaPermissions(request)) {
                if (checkSelfPermission(permission) == android.content.pm.PackageManager.PERMISSION_GRANTED) { continue; }
                ok = false;
                if (asked != null) {
                    for (String a : asked) { if (permission.equals(a)) { refused = true; } }
                }
            }
            if (ok) {
                rayMediaAnswer(request, true);
            } else if (refused) {
                android.util.Log.w("ray", "getUserMedia: denied, the user did not give the Android permission");
                rayMediaAnswer(request, false);
            } else {
                rayMediaQueue.add(request);
            }
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == RAY_MEDIA_REQUEST) { rayMediaAsking = false; }
        // Un resultado vacío es una petición que el sistema canceló: no se insiste.
        rayMediaSettle(requestCode == RAY_MEDIA_REQUEST && grantResults.length == 0 ? null : permissions);
        if (requestCode == RayNotify.PERMISSION_REQUEST) { RayNotify.permissionResult(this, grantResults); }
        if (requestCode == RayNotify.RECORD_REQUEST) { RayNotify.recordPermissionResult(grantResults); }
        // Lo que quedó en cola (pidió otro permiso mientras había un diálogo delante) sale
        // ahora, ya reanudada la Activity (el resultado llega con ella en pausa).
        if (!rayMediaQueue.isEmpty() && rayWeb != null) {
            rayWeb.post(new Runnable() { @Override public void run() { rayMediaAsk(); } });
        }
    }

    // Revisión 1.27.91: si la Activity muere con el diálogo de permiso abierto, la petición del
    // programa recibe su Err en vez de esperar para siempre (y la siguiente no ve «already open»).
    @Override
    public void onDestroy() {
        RayNotify.activityGone();
        RayDialog.activityGone(this);
        RayAuth.activityGone(this);
        for (android.webkit.PermissionRequest request : rayMediaQueue) { rayMediaAnswer(request, false); } // #557
        rayMediaQueue.clear();
        rayMediaAsking = false;
        super.onDestroy();
    }
    /*RAY_DEV_LINK_METHOD*/

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (requestCode == RAY_FILE_CHOOSER) {
            if (rayFileCallback != null) {
                rayFileCallback.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(resultCode, data));
                rayFileCallback = null;
            }
            return;
        }
        if (requestCode == RayAuth.REQUEST) { // ray-giftcard #566: la pantalla del código (Android 7 a 9)
            RayAuth.finished(resultCode == RESULT_OK);
            return;
        }
        if (requestCode == RAY_PICK) {
            long id = rayPickId;
            rayPickId = 0;
            if (id != 0) rayFinishPick(id, resultCode, data);
            return;
        }
        super.onActivityResult(requestCode, resultCode, data);
    }

    @Override
    protected void onPause() {
        super.onPause();
        rayPaused = true;
        if (raySuppressLifecycle) { return; } // el diálogo de permisos, no el usuario
        if (RAY_BACKGROUND_AUDIO) { RayPlaybackService.start(this); }
        RayBridge.pushEvent("lifecycle", 0, "background");
    }

    @Override
    protected void onResume() {
        super.onResume();
        rayPaused = false;
        if (raySuppressLifecycle) { raySuppressLifecycle = false; return; }
        if (RAY_BACKGROUND_AUDIO) { RayPlaybackService.stop(this); }
        RayBridge.pushEvent("lifecycle", 0, "foreground");
    }

    static final class RayJs {
        @JavascriptInterface
        public void send(String text) {
            RayBridge.pushEvent("message", 0, text == null ? "" : text);
        }
    }
}
"#;

/// M324 (ray808 #18): el foreground service de reproducción. Vive SOLO mientras la app está en
/// segundo plano (MainActivity lo arranca en onPause y lo para en onResume): la notificación
/// «playing» es el precio que Android pide por no matar el proceso. Tocarla vuelve a la app.
/// M325 (findings #99): la clase se escribe SIEMPRE (MainActivity la referencia tras la constante
/// `RAY_BACKGROUND_AUDIO`; sin ella el proyecto no compilaba) y el permiso POST_NOTIFICATIONS no
/// se pide al arrancar: el diálogo pausaba la actividad y el programa veía un `lifecycle`
/// `background` fantasma. Sin el permiso (Android 13+) el servicio corre igual, solo que sin
/// notificación visible; el usuario puede concederlo en Ajustes.
const RAY_PLAYBACK_SERVICE_JAVA: &str = r#"package org.raylang.shell;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

public class RayPlaybackService extends Service {
    static final String CHANNEL = "ray_playback";
    static final int NOTIFICATION_ID = 1;

    static void start(Context c) {
        Intent i = new Intent(c, RayPlaybackService.class);
        if (Build.VERSION.SDK_INT >= 26) { c.startForegroundService(i); } else { c.startService(i); }
    }

    static void stop(Context c) {
        c.stopService(new Intent(c, RayPlaybackService.class));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        CharSequence label = getApplicationInfo().loadLabel(getPackageManager());
        Notification.Builder b;
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationManager nm = getSystemService(NotificationManager.class);
            nm.createNotificationChannel(new NotificationChannel(CHANNEL, label, NotificationManager.IMPORTANCE_LOW));
            b = new Notification.Builder(this, CHANNEL);
        } else {
            b = new Notification.Builder(this);
        }
        Intent open = new Intent(this, MainActivity.class);
        open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        Notification n = b.setContentTitle(label)
            .setContentText("Playing in the background")
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE))
            .setOngoing(true)
            .build();
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(NOTIFICATION_ID, n);
        }
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        stopForeground(Service.STOP_FOREGROUND_REMOVE);
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
"#;

/// M404 (rayplay #170): `std/media` en Android — un `MediaSession` del framework (API 21, sin
/// AndroidX) con metadatos, estado y acciones, y una notificación `MediaStyle` ligada a la sesión:
/// es lo que pinta los controles en la pantalla de bloqueo y en los ajustes rápidos (desde
/// Android 13 solo aparecen por una notificación MediaStyle; las notificaciones de una sesión
/// activa están exentas del permiso POST_NOTIFICATIONS). Las órdenes vuelven como eventos
/// `("media", 0, tag)` por `RayBridge.pushEvent`; `KEYCODE_MEDIA_PLAY_PAUSE` llega como
/// onPlay/onPause según el estado, así que un programa que solo declara "toggle" lo recibe así.
/// Todo en el main thread (lo postea `RayBridge.onMedia`).
const RAY_MEDIA_JAVA: &str = r#"package org.raylang.shell;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.util.Base64;

final class RayMedia {
    static final String CHANNEL = "ray_media";
    static final int NOTIFICATION_ID = 2;

    private static MediaSession session;
    private static long actions = 0;
    private static boolean wantsPlay, wantsPause, wantsToggle;
    private static String title = "", artist = "", album = "";
    private static long durationMs = 0, positionMs = 0;
    private static boolean playing = false;
    private static Bitmap art;

    static void apply(String op, String arg) {
        MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            return;
        }
        Context c = a.getApplicationContext();
        switch (op) {
            case "media_controls": controls(c, arg); break;
            case "media_now_playing": nowPlaying(c, arg); break;
            case "media_clear": clear(c); break;
            default: break;
        }
    }

    private static MediaSession session(Context c) {
        if (session == null) {
            session = new MediaSession(c, "ray");
            session.setCallback(new MediaSession.Callback() {
                @Override public void onPlay() { RayBridge.pushEvent("media", 0, wantsPlay ? "play" : "toggle"); }
                @Override public void onPause() { RayBridge.pushEvent("media", 0, wantsPause ? "pause" : "toggle"); }
                @Override public void onSkipToNext() { RayBridge.pushEvent("media", 0, "next"); }
                @Override public void onSkipToPrevious() { RayBridge.pushEvent("media", 0, "previous"); }
                @Override public void onStop() { RayBridge.pushEvent("media", 0, "stop"); }
                @Override public void onSeekTo(long pos) { RayBridge.pushEvent("media", 0, "seek:" + pos); }
            });
            session.setActive(true);
        }
        return session;
    }

    private static void controls(Context c, String list) {
        long a = 0;
        wantsPlay = wantsPause = wantsToggle = false;
        for (String cmd : list.split(",")) {
            switch (cmd.trim()) {
                case "play": a |= PlaybackState.ACTION_PLAY; wantsPlay = true; break;
                case "pause": a |= PlaybackState.ACTION_PAUSE; wantsPause = true; break;
                case "toggle": a |= PlaybackState.ACTION_PLAY_PAUSE; wantsToggle = true; break;
                case "next": a |= PlaybackState.ACTION_SKIP_TO_NEXT; break;
                case "previous": a |= PlaybackState.ACTION_SKIP_TO_PREVIOUS; break;
                case "stop": a |= PlaybackState.ACTION_STOP; break;
                case "seek": a |= PlaybackState.ACTION_SEEK_TO; break;
                default: break;
            }
        }
        if (wantsToggle) { a |= PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE; }
        actions = a;
        updateState(c);
    }

    private static void nowPlaying(Context c, String arg) {
        String[] f = arg.split("\n", -1);
        title = f.length > 0 ? f[0] : "";
        artist = f.length > 1 ? f[1] : "";
        album = f.length > 2 ? f[2] : "";
        durationMs = f.length > 3 ? parseLong(f[3]) : 0;
        positionMs = f.length > 4 ? parseLong(f[4]) : 0;
        playing = f.length > 5 && "1".equals(f[5].trim());
        art = null;
        if (f.length > 6 && !f[6].isEmpty()) {
            try {
                byte[] png = Base64.decode(f[6], Base64.DEFAULT);
                art = BitmapFactory.decodeByteArray(png, 0, png.length);
            } catch (IllegalArgumentException e) {
                art = null;
            }
        }
        MediaMetadata.Builder m = new MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, title)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
            .putString(MediaMetadata.METADATA_KEY_ALBUM, album);
        if (durationMs > 0) { m.putLong(MediaMetadata.METADATA_KEY_DURATION, durationMs); }
        if (art != null) { m.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, art); }
        session(c).setMetadata(m.build());
        updateState(c);
        notifyNowPlaying(c);
    }

    private static void updateState(Context c) {
        if (session == null && title.isEmpty()) {
            return; // controls antes de now_playing: la sesión nace con los metadatos
        }
        PlaybackState st = new PlaybackState.Builder()
            .setActions(actions)
            .setState(playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED, positionMs, playing ? 1f : 0f)
            .build();
        session(c).setPlaybackState(st);
    }

    private static void notifyNowPlaying(Context c) {
        NotificationManager nm = (NotificationManager) c.getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm == null) {
            return;
        }
        Notification.Builder b;
        if (Build.VERSION.SDK_INT >= 26) {
            nm.createNotificationChannel(new NotificationChannel(CHANNEL, "Now Playing", NotificationManager.IMPORTANCE_LOW));
            b = new Notification.Builder(c, CHANNEL);
        } else {
            b = new Notification.Builder(c);
        }
        Intent open = new Intent(c, MainActivity.class);
        open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        b.setContentTitle(title)
            .setContentText(artist.isEmpty() ? album : (album.isEmpty() ? artist : artist + " — " + album))
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentIntent(PendingIntent.getActivity(c, 0, open, PendingIntent.FLAG_IMMUTABLE))
            .setOngoing(playing)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setStyle(new Notification.MediaStyle().setMediaSession(session(c).getSessionToken()));
        if (art != null) { b.setLargeIcon(art); }
        nm.notify(NOTIFICATION_ID, b.build());
    }

    private static void clear(Context c) {
        NotificationManager nm = (NotificationManager) c.getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm != null) { nm.cancel(NOTIFICATION_ID); }
        if (session != null) {
            session.setActive(false);
            session.release();
            session = null;
        }
        title = ""; art = null; playing = false;
    }

    private static long parseLong(String s) {
        try { return Long.parseLong(s.trim()); } catch (NumberFormatException e) { return 0; }
    }
}
"#;

/// El puente al `.so`: los natives resuelven contra los símbolos JNI emitidos DENTRO del
/// cdylib; onOpen/onEval llegan DESDE el hilo del programa raylang → Handler al main thread.
const RAY_BRIDGE_JAVA: &str = r#"package org.raylang.shell;

import android.os.Handler;
import android.os.Looper;
import android.webkit.WebView;

public final class RayBridge {
    static {
        System.loadLibrary("ray_app");
    }

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static WebView webView;
    static volatile String lastUrl;
    private static boolean started;

    static void attach(WebView w) {
        webView = w;
    }

    // M448: ¿corre ya el programa raylang? (RayAlarm guarda la respuesta de una alarma si no).
    static boolean isStarted() {
        return started;
    }

    static void startOnce() {
        if (!started) {
            started = true;
            /*RAY_CAPABILITIES*/
            start(); // registra los handlers y lanza el programa raylang en su hilo
        }
    }

    public static native void capabilities(int caps);

    public static native int start();

    public static native void pushEvent(String kind, long window, String tag);

    // M382: la respuesta del selector de archivos (ver MainActivity.rayPick).
    public static native void pickResult(long id, String paths, String err);

    // M442: la respuesta a una petición de std/notify (ver onRequest).
    public static native void requestResult(long id, String value, String err);
    /*RAY_DEV_NATIVE*/

    // El esquema ray://app/… (ver RayScheme).
    public static native long schemeOpen(String url, String method, String range, String ifNoneMatch);

    public static native int schemeStatus(long handle);

    public static native String schemeHeaders(long handle);

    public static native byte[] schemeRead(long handle);

    public static native void schemeClose(long handle);

    // Llamados desde NATIVO (el hilo del programa): siempre postear al main thread.
    public static void onOpen(String title, String url) {
        String target = RayScheme.alias(url); // ray://app/… carga por su alias https
        lastUrl = target;
        MAIN.post(() -> {
            if (webView != null) {
                webView.loadUrl(target);
            }
        });
    }

    public static void onEval(String js) {
        MAIN.post(() -> {
            if (webView != null) {
                webView.evaluateJavascript(js, null);
            }
        });
    }

    // rayreq #263: `ui.open_url` — la URL en el navegador del sistema (Intent ACTION_VIEW), en el
    // main thread. Sin una app que la abra, se anota en logcat (el programa ya recibió Ok).
    public static void onOpenUrl(String url) {
        MAIN.post(() -> {
            android.content.Context c = webView != null ? webView.getContext() : MainActivity.rayCurrent;
            if (c == null) {
                return;
            }
            android.content.Intent i = new android.content.Intent(android.content.Intent.ACTION_VIEW, android.net.Uri.parse(url));
            if (!(c instanceof android.app.Activity)) {
                i.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK);
            }
            try {
                c.startActivity(i);
            } catch (android.content.ActivityNotFoundException e) {
                android.util.Log.w("ray", "open_url: no app opens " + url);
            }
        });
    }

    // M445 (pepa #331): `ui.haptic` — una vibración corta por HapticFeedbackConstants sobre la
    // vista de la página (sigue el ajuste «respuesta táctil» del usuario), en el main thread.
    public static void onHaptic(String kind) {
        MAIN.post(() -> {
            android.view.View v = webView;
            if (v == null) {
                return;
            }
            int api = android.os.Build.VERSION.SDK_INT;
            int c;
            switch (kind) {
                case "light": case "soft": case "selection":
                    c = android.view.HapticFeedbackConstants.CLOCK_TICK; break;
                case "heavy": case "rigid":
                    c = android.view.HapticFeedbackConstants.LONG_PRESS; break;
                case "success":
                    c = api >= 30 ? android.view.HapticFeedbackConstants.CONFIRM : android.view.HapticFeedbackConstants.CONTEXT_CLICK; break;
                case "warning": case "error":
                    c = api >= 30 ? android.view.HapticFeedbackConstants.REJECT : android.view.HapticFeedbackConstants.LONG_PRESS; break;
                default:
                    c = android.view.HapticFeedbackConstants.CONTEXT_CLICK; break;
            }
            v.performHapticFeedback(c);
        });
    }

    // M404: `std/media` — Now Playing y controles del sistema (MediaSession), en el main thread.
    public static void onMedia(String op, String arg) {
        MAIN.post(() -> RayMedia.apply(op, arg));
    }

    // M442: una petición de `std/notify` (permiso, mostrar, programar…): RayNotify la atiende en el
    // main thread y contesta con requestResult. El id viaja como texto (el relay solo cruza Strings).
    public static void onRequest(String id, String op, String arg) {
        MAIN.post(() -> {
            android.content.Context c = webView != null ? webView.getContext().getApplicationContext()
                : (MainActivity.rayCurrent != null ? MainActivity.rayCurrent.getApplicationContext() : null);
            if (c == null) {
                requestResult(Long.parseLong(id), null, "notify: the shell has no context yet");
                return;
            }
            if (op.equals("message")) { // ray-remote #507: ui.message / alert / confirm
                RayDialog.apply(Long.parseLong(id), arg);
                return;
            }
            if (op.startsWith("nav_bar")) { // #519: ui.nav_bar
                RayNav.apply(Long.parseLong(id), op, arg);
                return;
            }
            if (op.equals("share")) { // #519: ui.share
                RayShare.apply(Long.parseLong(id), arg);
                return;
            }
            if (op.equals("authenticate")) { // ray-giftcard #566: ui.authenticate
                RayAuth.apply(Long.parseLong(id), arg);
                return;
            }
            if (op.equals("authentication_kind")) { // ray-giftcard #566: ui.authentication_kind
                String kind = "none"; // lo que el runtime ya entiende si algo falla
                try {
                    kind = RayAuth.kind(c);
                } catch (RuntimeException e) {
                    android.util.Log.w("ray", "ui.authentication_kind: " + e);
                }
                requestResult(Long.parseLong(id), kind, null);
                return;
            }
            if (op.startsWith("clipboard_")) { // ray-remote #522: ui.clipboard_write / clipboard_read
                try {
                    android.content.ClipboardManager cm = (android.content.ClipboardManager) c.getSystemService(android.content.Context.CLIPBOARD_SERVICE);
                    if (op.equals("clipboard_write")) {
                        cm.setPrimaryClip(android.content.ClipData.newPlainText("", arg));
                        requestResult(Long.parseLong(id), "", null);
                    } else {
                        // Android 10+: null si la app no tiene el foco.
                        android.content.ClipData clip = cm.getPrimaryClip();
                        CharSequence text = clip != null && clip.getItemCount() > 0 ? clip.getItemAt(0).coerceToText(c) : null;
                        requestResult(Long.parseLong(id), text != null ? text.toString() : "", null);
                    }
                } catch (RuntimeException e) {
                    requestResult(Long.parseLong(id), null, "ui: clipboard: " + e);
                }
                return;
            }
            if (op.equals("popup_menu")) { // #519: ui.popup_menu_at
                RayMenu.apply(Long.parseLong(id), arg);
                return;
            }
            /*RAY_TABS_REQUEST*/
            if (op.startsWith("midi_")) { // M467: std/midi
                RayMidi.apply(c, Long.parseLong(id), op, arg);
            } else if (op.startsWith("alarm_")) { // M448: std/alarm
                RayAlarm.apply(c, Long.parseLong(id), op, arg);
            } else {
                RayNotify.apply(c, Long.parseLong(id), op, arg);
            }
        });
    }

    // M382: `ui.pick_file*` — el programa pide el selector; la Activity lo presenta.
    public static void onPick(String spec) {
        MAIN.post(() -> {
            MainActivity a = MainActivity.rayCurrent;
            if (a == null) {
                pickResult(Long.parseLong(spec.split("\n", -1)[0]), "", "ui: no activity to present the file picker");
            } else {
                a.rayPick(spec);
            }
        });
    }
}
"#;

/// ray-elements #519: el icono de un control nativo (pestaña, item de menú), común a los
/// controles del shell. Siempre en el proyecto: no toca Material.
const RAY_ICONS_JAVA: &str = r#"package org.raylang.shell;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.drawable.BitmapDrawable;
import android.graphics.drawable.Drawable;
import java.io.ByteArrayOutputStream;

final class RayIcons {
    // Los iconos ya decodificados y escalados, por forma: cada `tab_bar` / `nav_bar` (cambiar
    // un badge, un título) los pide todos otra vez, en el main thread. Valen mientras los bytes
    // sean los mismos: un recurso montado puede cambiar.
    private static final java.util.HashMap<String, Object[]> cache = new java.util.HashMap<>();

    // `spec` lista formas separadas por `|` y gana la primera que Android entiende:
    // `ray://app/<ruta>` (un recurso montado) o la ruta de un archivo; `sf:` es de Apple y se
    // salta. Si pedía icono y ninguna sirve, queda dicho en el log (`adb logcat -s ray`).
    static Drawable load(Context c, String spec, String what) {
        for (String form : spec.split("\\|", -1)) {
            if (form.isEmpty() || form.startsWith("sf:")) {
                continue;
            }
            byte[] data = form.startsWith("ray://") ? mounted(form) : file(form);
            if (data == null) {
                continue;
            }
            Object[] cached = cache.get(form);
            if (cached != null && java.util.Arrays.equals((byte[]) cached[0], data)) {
                return new BitmapDrawable(c.getResources(), (Bitmap) cached[1]);
            }
            Bitmap bmp = BitmapFactory.decodeByteArray(data, 0, data.length);
            if (bmp != null && bmp.getHeight() > 0) {
                // Al tamaño de icono del sistema (24 dp de alto), tenga los píxeles que tenga:
                // un menú dibuja el bitmap a su tamaño propio.
                int h = Math.round(24 * c.getResources().getDisplayMetrics().density);
                int w = Math.max(1, Math.round((float) h * bmp.getWidth() / bmp.getHeight()));
                Bitmap scaled = Bitmap.createScaledBitmap(bmp, w, h, true);
                if (cache.size() >= 64) {
                    cache.clear();
                }
                cache.put(form, new Object[] {data, scaled});
                return new BitmapDrawable(c.getResources(), scaled);
            }
        }
        if (!spec.isEmpty()) {
            android.util.Log.w("ray", "ui: no usable icon for a " + what + " in '" + spec
                + "' (ray://app/<path> or an image file; sf: symbols exist on Apple systems only)");
        }
        return null;
    }

    // Los bytes de `ray://app/…`, del mismo resolvedor que sirve la página.
    private static byte[] mounted(String url) {
        long h = RayBridge.schemeOpen(url, "GET", null, null);
        if (h == 0) {
            return null;
        }
        try {
            if (RayBridge.schemeStatus(h) != 200) {
                return null;
            }
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            for (byte[] chunk; (chunk = RayBridge.schemeRead(h)) != null && chunk.length > 0;) {
                out.write(chunk, 0, chunk.length);
            }
            return out.toByteArray();
        } finally {
            RayBridge.schemeClose(h);
        }
    }

    // Los bytes de un archivo (null si no se puede leer).
    private static byte[] file(String path) {
        try (java.io.FileInputStream in = new java.io.FileInputStream(path)) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[16384];
            for (int n; (n = in.read(buf)) > 0;) {
                out.write(buf, 0, n);
            }
            return out.toByteArray();
        } catch (java.io.IOException e) {
            return null;
        }
    }

    private RayIcons() {}
}
"#;

/// ray-elements #519: el menú contextual del sistema (`ui.popup_menu_at`) — el `PopupMenu` del
/// framework, anclado a una vista de 1 px que `MainActivity` coloca en el punto pedido. La
/// elección vuelve como evento ("menu", 0, tag). Siempre en el proyecto: no toca Material.
const RAY_MENU_JAVA: &str = r#"package org.raylang.shell;

import android.graphics.drawable.Drawable;
import android.view.Menu;
import android.view.MenuItem;
import android.view.SubMenu;
import android.view.View;
import android.widget.PopupMenu;
import java.util.ArrayList;

final class RayMenu {
    // Una petición `popup_menu` de RayBridge.onRequest, en el main thread. `spec`: el punto
    // primero (`x` U+001F `y`, en px de CSS) y los items en preorden, separados por U+001E:
    // `profundidad·clase·tag·título·icono·enabled·checked`, clase `i`, `s` (separador) o `m`.
    static void apply(long id, String spec) {
        MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            RayBridge.requestResult(id, null, "ui: no activity to show the menu");
            return;
        }
        try {
            String[] records = spec.split("\u001e", -1);
            String[] point = records[0].split("\u001f", -1);
            View anchor = a.rayAnchorAt(Integer.parseInt(point[0]), Integer.parseInt(point[1]));
            PopupMenu popup = new PopupMenu(a, anchor);
            if (android.os.Build.VERSION.SDK_INT >= 29) {
                popup.setForceShowIcon(true);
            }
            if (android.os.Build.VERSION.SDK_INT >= 28) {
                popup.getMenu().setGroupDividerEnabled(true); // la línea entre grupos = separador
            }
            // Una plantilla: el icono toma el color del texto del menú.
            android.util.TypedValue tv = new android.util.TypedValue();
            int tint = a.getTheme().resolveAttribute(android.R.attr.textColorPrimary, tv, true) && tv.resourceId != 0
                ? a.getColor(tv.resourceId) : 0xff808080;
            final ArrayList<String> tags = new ArrayList<>();
            fill(popup.getMenu(), records, new int[] {1}, 0, new int[] {0}, tags, a, tint);
            popup.setOnMenuItemClickListener(new PopupMenu.OnMenuItemClickListener() {
                @Override
                public boolean onMenuItemClick(MenuItem item) {
                    int i = item.getItemId() - 1; // 0 = la cabecera de un submenú
                    if (i >= 0 && i < tags.size()) {
                        RayBridge.pushEvent("menu", 0, tags.get(i));
                    }
                    return true;
                }
            });
            anchor.post(new Runnable() { // con el ancla ya colocada
                @Override
                public void run() {
                    try {
                        popup.show();
                    } catch (RuntimeException e) { // la ventana se iba: sin menú, pero sin caída
                        android.util.Log.w("ray", "ui: popup_menu: " + e);
                    }
                }
            });
            RayBridge.requestResult(id, "", null);
        } catch (RuntimeException e) {
            RayBridge.requestResult(id, null, "ui: popup_menu: " + e);
        }
    }

    static void fill(Menu menu, String[] records, int[] index, int depth, int[] group,
                             ArrayList<String> tags, MainActivity a, int tint) {
        // Cada nivel lleva su grupo (un separador abre otro): compartir el contador con los
        // submenús cambiaría el grupo del padre y Android pintaría una raya que nadie pidió.
        int mine = ++group[0];
        while (index[0] < records.length) {
            String[] f = records[index[0]].split("\u001f", -1);
            if (f.length < 7 || Integer.parseInt(f[0]) < depth) {
                break;
            }
            index[0]++;
            if ("s".equals(f[1])) {
                mine = ++group[0];
                continue;
            }
            Drawable icon = RayIcons.load(a, f[4], "menu item");
            if (icon != null) {
                icon.mutate().setTint(tint);
            }
            if ("m".equals(f[1])) {
                SubMenu sub = menu.addSubMenu(mine, Menu.NONE, Menu.NONE, f[3]);
                sub.getItem().setIcon(icon);
                sub.getItem().setEnabled(!"0".equals(f[5]));
                if (android.os.Build.VERSION.SDK_INT >= 28) {
                    sub.setGroupDividerEnabled(true);
                }
                fill(sub, records, index, depth + 1, group, tags, a, tint);
                continue;
            }
            tags.add(f[2]);
            MenuItem item = menu.add(mine, tags.size(), Menu.NONE, f[3]);
            item.setIcon(icon);
            item.setEnabled(!"0".equals(f[5]));
            if ("1".equals(f[6])) {
                item.setCheckable(true);
                item.setChecked(true);
            }
        }
    }

    private RayMenu() {}
}
"#;

/// ray-remote #507: el diálogo de mensaje del sistema (`ui.message`, `ui.alert`, `ui.confirm`) —
/// el `AlertDialog` del framework. Contesta con el índice del botón pulsado; descartarlo (atrás,
/// tocar fuera) cuenta como el ÚLTIMO botón, como en escritorio. Siempre en el proyecto.
const RAY_DIALOG_JAVA: &str = r#"package org.raylang.shell;

import android.app.AlertDialog;
import android.content.DialogInterface;

final class RayDialog {
    // Los diálogos en pantalla. Una Activity que se destruye (pantalla dividida, idioma, tamaño
    // de letra…) se lleva su ventana sin avisar al `OnDismissListener`: `activityGone` los cierra
    // antes, y cada uno contesta con su último botón. `ui.message` espera sin plazo.
    private static final java.util.ArrayList<AlertDialog> open = new java.util.ArrayList<>();

    static void activityGone(android.app.Activity gone) {
        for (AlertDialog d : new java.util.ArrayList<>(open)) {
            if (d.getOwnerActivity() != gone) {
                continue; // de otra instancia, que sigue viva
            }
            try {
                d.dismiss();
            } catch (RuntimeException e) {
                // la ventana ya no estaba: el aviso de cierre llega igual
            }
        }
    }

    // Una petición `message` de RayBridge.onRequest, en el main thread. `spec`:
    // `título·texto·estilo` (U+001F) y un registro por botón (U+001E), de 1 a 3.
    static void apply(final long id, String spec) {
        MainActivity a = MainActivity.rayCurrent;
        if (a == null || a.isFinishing()) {
            RayBridge.requestResult(id, null, "ui: no activity to show the message");
            return;
        }
        try {
            String[] records = spec.split("\u001e", -1);
            String[] head = records[0].split("\u001f", -1);
            final int count = records.length - 1;
            final boolean[] answered = {false};
            DialogInterface.OnClickListener click = new DialogInterface.OnClickListener() {
                @Override
                public void onClick(DialogInterface d, int which) {
                    // Positivo = el primero, negativo = el último, neutro = el de en medio.
                    int index = which == DialogInterface.BUTTON_POSITIVE ? 0
                        : which == DialogInterface.BUTTON_NEGATIVE ? count - 1 : 1;
                    answered[0] = true;
                    RayBridge.requestResult(id, String.valueOf(index), null);
                }
            };
            AlertDialog.Builder b = new AlertDialog.Builder(a).setTitle(head.length > 0 ? head[0] : "");
            if (head.length > 1 && !head[1].isEmpty()) {
                b.setMessage(head[1]);
            }
            b.setPositiveButton(records[1], click);
            if (count >= 2) {
                b.setNegativeButton(records[count], click);
            }
            if (count >= 3) {
                b.setNeutralButton(records[2], click);
            }
            b.setOnDismissListener(new DialogInterface.OnDismissListener() {
                @Override
                public void onDismiss(DialogInterface d) {
                    open.remove(d);
                    if (!answered[0]) { // atrás, tocar fuera o la Activity que se va: el último botón
                        answered[0] = true;
                        RayBridge.requestResult(id, String.valueOf(count - 1), null);
                    }
                }
            });
            AlertDialog dialog = b.show();
            dialog.setOwnerActivity(a);
            open.add(dialog);
        } catch (RuntimeException e) {
            RayBridge.requestResult(id, null, "ui: message: " + e);
        }
    }

    private RayDialog() {}
}
"#;

/// ray-elements #519: la hoja de compartir del sistema (`ui.share`) — el selector de
/// `ACTION_SEND`. Solo texto y enlaces: compartir archivos exige un `FileProvider` en el
/// manifiesto, que el shell todavía no declara. Siempre en el proyecto.
const RAY_SHARE_JAVA: &str = r#"package org.raylang.shell;

import android.content.Intent;

final class RayShare {
    // Una petición `share` de RayBridge.onRequest, en el main thread. `spec`: el texto y luego
    // un registro por archivo (U+001E).
    static void apply(long id, String spec) {
        MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            RayBridge.requestResult(id, null, "ui: no activity to show the share sheet");
            return;
        }
        String[] records = spec.split("\u001e", -1);
        if (records.length > 1) {
            RayBridge.requestResult(id, null, "ui: sharing files is not available on Android yet (text and links only)");
            return;
        }
        try {
            Intent send = new Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, records[0]);
            a.startActivity(Intent.createChooser(send, null));
            RayBridge.requestResult(id, "", null);
        } catch (RuntimeException e) {
            RayBridge.requestResult(id, null, "ui: share: " + e);
        }
    }

    private RayShare() {}
}
"#;

/// ray-giftcard #566: `ui.authenticate` y `ui.authentication_kind` — el dueño del teléfono, con
/// su biometría y, si falla o no hay, el código, el patrón o la contraseña. Android 10+: el
/// `BiometricPrompt` del framework (la Activity del shell no es una `FragmentActivity`, así que
/// no vale el de androidx) con la credencial del dispositivo como alternativa. Android 7 a 9: la
/// pantalla del código del sistema (`createConfirmDeviceCredentialIntent`), porque el
/// `BiometricPrompt` de la 9 no admite la credencial. Siempre en el proyecto.
const RAY_AUTH_JAVA: &str = r#"package org.raylang.shell;

import android.app.KeyguardManager;
import android.content.Context;
import android.content.Intent;
import android.os.Build;

final class RayAuth {
    static final int REQUEST = 7005;
    private static final String NO_WAY = "ui: this device has no way to authenticate its owner (no passcode, password or biometrics set up)";
    // La petición que espera a la pantalla del código (Android 7 a 9): una a la vez, y la
    // Activity que la abrió.
    private static long pending = 0;
    private static MainActivity owner = null;

    // "face" | "touch" | "passcode" | "none": con qué se autenticaría el dueño ahora. Android no
    // dice qué biometría está dada de alta: con lector de huellas es "touch"; sin él, "face".
    static String kind(Context c) {
        KeyguardManager km = (KeyguardManager) c.getSystemService(Context.KEYGUARD_SERVICE);
        if (km == null || !km.isDeviceSecure()) return "none";
        if (Build.VERSION.SDK_INT >= 29) {
            android.hardware.biometrics.BiometricManager bm = c.getSystemService(android.hardware.biometrics.BiometricManager.class);
            int can = bm == null ? -1
                : Build.VERSION.SDK_INT >= 30
                    ? bm.canAuthenticate(android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_WEAK)
                    : bm.canAuthenticate();
            if (can == android.hardware.biometrics.BiometricManager.BIOMETRIC_SUCCESS) {
                return c.getPackageManager().hasSystemFeature(android.content.pm.PackageManager.FEATURE_FINGERPRINT) ? "touch" : "face";
            }
        }
        return "passcode";
    }

    // Una petición `authenticate` de RayBridge.onRequest, en el main thread. Contesta "1" (se
    // autenticó), "0" (canceló o falló) o un error (no se pudo preguntar).
    static void apply(long id, String reason) {
        MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            RayBridge.requestResult(id, null, "ui: no activity to authenticate the owner");
            return;
        }
        KeyguardManager km = (KeyguardManager) a.getSystemService(Context.KEYGUARD_SERVICE);
        if (km == null || !km.isDeviceSecure()) {
            RayBridge.requestResult(id, null, NO_WAY);
            return;
        }
        CharSequence app = a.getApplicationInfo().loadLabel(a.getPackageManager());
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                prompt(a, id, app, reason);
                return;
            }
            Intent in = km.createConfirmDeviceCredentialIntent(app, reason);
            if (in == null) {
                RayBridge.requestResult(id, null, NO_WAY);
                return;
            }
            if (pending != 0) {
                RayBridge.requestResult(id, null, "ui: another authentication is already on screen");
                return;
            }
            pending = id;
            owner = a;
            quiet(a);
            a.startActivityForResult(in, REQUEST);
        } catch (RuntimeException e) {
            if (pending == id) {
                pending = 0;
                owner = null;
            }
            // No llegó a abrirse nada: si la Activity no se pausó, la marca se baja aquí.
            if (!a.rayPaused) a.raySuppressLifecycle = false;
            RayBridge.requestResult(id, null, "ui: authenticate: " + e);
        }
    }

    // La pantalla del código del sistema es otra Activity y pausa la nuestra: no es el usuario
    // yéndose de la app, y el programa vería `lifecycle background` y `foreground` alrededor de
    // cada autenticación. La marca se la come el siguiente par pausa/vuelta (MainActivity). Si
    // la Activity ya está pausada no se sube: no habría pausa que comerse, y se comería la
    // vuelta de verdad. Límite conocido: si el usuario se va de la app con esa pantalla
    // abierta, esa ida tampoco se cuenta.
    private static void quiet(MainActivity a) {
        if (!a.rayPaused) a.raySuppressLifecycle = true;
    }

    // La vuelta de la pantalla del código (MainActivity.onActivityResult).
    static void finished(boolean ok) {
        long id = pending;
        pending = 0;
        owner = null;
        if (id != 0) RayBridge.requestResult(id, ok ? "1" : "0", null);
    }

    // La Activity que abrió la pantalla del código se acaba de verdad: nadie traerá su
    // resultado. Si solo se recrea (un cambio de configuración), el resultado le llega a la
    // nueva y la petición sigue pendiente.
    static void activityGone(MainActivity a) {
        if (a == owner && a.isFinishing()) finished(false);
    }

    @android.annotation.TargetApi(29)
    private static void prompt(MainActivity a, final long id, CharSequence app, String reason) {
        android.hardware.biometrics.BiometricPrompt.Builder b = new android.hardware.biometrics.BiometricPrompt.Builder(a)
            .setTitle(app)
            .setDescription(reason);
        if (Build.VERSION.SDK_INT >= 30) {
            b.setAllowedAuthenticators(android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_WEAK
                | android.hardware.biometrics.BiometricManager.Authenticators.DEVICE_CREDENTIAL);
        } else {
            b.setDeviceCredentialAllowed(true);
        }
        final MainActivity activity = a;
        // Desde Android 11 el diálogo lo pinta el sistema por encima y la Activity no se pausa:
        // no hay nada que callar, y una ida de verdad se sigue contando. En Android 10 la
        // alternativa del código es otra pantalla, como en 7 a 9.
        if (Build.VERSION.SDK_INT == 29) quiet(a);
        b.build().authenticate(new android.os.CancellationSignal(), a.getMainExecutor(),
            new android.hardware.biometrics.BiometricPrompt.AuthenticationCallback() {
                private boolean done = false;

                private void finish(String value, String err) {
                    if (done) return;
                    done = true;
                    // Si la Activity no llegó a pausarse, nadie bajó la marca: se baja aquí, para
                    // que la siguiente pausa de verdad sí cuente.
                    if (!activity.rayPaused) activity.raySuppressLifecycle = false;
                    RayBridge.requestResult(id, value, err);
                }

                @Override
                public void onAuthenticationSucceeded(android.hardware.biometrics.BiometricPrompt.AuthenticationResult result) {
                    finish("1", null);
                }

                // Un intento que no coincide no llega aquí (onAuthenticationFailed): el diálogo sigue.
                @Override
                public void onAuthenticationError(int code, CharSequence text) {
                    switch (code) {
                        case 3:  // BIOMETRIC_ERROR_TIMEOUT
                        case 5:  // BIOMETRIC_ERROR_CANCELED
                        case 7:  // BIOMETRIC_ERROR_LOCKOUT
                        case 9:  // BIOMETRIC_ERROR_LOCKOUT_PERMANENT
                        case 10: // BIOMETRIC_ERROR_USER_CANCELED
                        case 13: // BIOMETRIC_ERROR_NEGATIVE_BUTTON
                            finish("0", null);
                            return;
                        case 14: // BIOMETRIC_ERROR_NO_DEVICE_CREDENTIAL
                            finish(null, NO_WAY);
                            return;
                        default:
                            finish(null, "ui: the system could not authenticate the owner: " + text + " (BiometricPrompt " + code + ")");
                    }
                }
            });
    }

    private RayAuth() {}
}
"#;

/// ray-elements #519: la barra de navegación del sistema (`ui.nav_bar`) — la `Toolbar` y el
/// `SearchView` del framework, encima del WebView (en la columna de `MainActivity`). Los toques
/// vuelven como eventos: ("nav", 0, tag), ("back", 0, "") y ("search", 0, texto). Android no
/// tiene título grande ni botones a la izquierda: todos van a la derecha, los de `leading`
/// primero. Siempre en el proyecto: no toca Material.
const RAY_NAV_JAVA: &str = r#"package org.raylang.shell;

import android.view.Menu;
import android.view.MenuItem;
import android.view.View;
import android.widget.SearchView;
import android.widget.Toolbar;
import java.util.ArrayList;

final class RayNav {
    private static Toolbar bar;
    private static boolean hidden;
    private static String last;       // la última barra pedida (la Activity se recrea)
    private static String lastSearch = "";
    private static final ArrayList<String> tags = new ArrayList<>();
    private static final int SEARCH_ID = 60000; // el item de la búsqueda (los botones: 1..n)

    // Una petición `nav_bar` / `nav_bar_hidden` / `nav_bar_remove` de RayBridge.onRequest, en el
    // main thread.
    static void apply(long id, String op, String arg) {
        try {
            if ("nav_bar".equals(op)) {
                last = arg;
                show(arg);
            } else if ("nav_bar_remove".equals(op)) {
                last = null;
                bar = null;
                hidden = false; // una barra nueva nace a la vista
                sync();
            } else {
                hidden = "1".equals(arg);
                sync();
            }
            RayBridge.requestResult(id, "", null);
        } catch (RuntimeException e) {
            RayBridge.requestResult(id, null, "ui: nav_bar: " + e);
        }
    }

    // La Activity renació, o cambió el modo claro/oscuro: la barra que había. El campo de
    // búsqueda renace vacío, y la página lo sabe por su evento.
    static void restore() {
        bar = null;
        if (!lastSearch.isEmpty()) {
            lastSearch = "";
            RayBridge.pushEvent("search", 0, "");
        }
        if (last != null) {
            show(last);
        }
    }

    private static void sync() {
        MainActivity a = MainActivity.rayCurrent;
        if (a != null) {
            a.raySetTopBar(bar != null && !hidden ? bar : null);
        }
    }

    // `spec`: tres secciones separadas por U+001D — la cabecera
    // (`título·large·back·search(0/1)·texto de búsqueda`, U+001F) y los botones de cada lado
    // (los items aplanados de RayMenu, cada uno tras U+001E).
    private static void show(String spec) {
        final MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            return; // sin Activity todavía: `restore` la aplica al crearse
        }
        String[] sections = spec.split("\u001d", -1);
        String[] head = sections[0].split("\u001f", -1);
        if (bar == null) {
            bar = new Toolbar(a);
            lastSearch = "";
            bar.setOnMenuItemClickListener(new Toolbar.OnMenuItemClickListener() {
                @Override
                public boolean onMenuItemClick(MenuItem item) {
                    int i = item.getItemId() - 1; // 0 = la cabecera de un submenú o la búsqueda
                    if (i >= 0 && i < tags.size()) {
                        RayBridge.pushEvent("nav", 0, tags.get(i));
                    }
                    return true;
                }
            });
            bar.setNavigationOnClickListener(new View.OnClickListener() {
                @Override
                public void onClick(View v) {
                    RayBridge.pushEvent("back", 0, "");
                }
            });
        }
        bar.setTitle(head.length > 0 ? head[0] : "");
        if (head.length > 2 && "1".equals(head[2])) {
            android.util.TypedValue tv = new android.util.TypedValue();
            if (bar.getContext().getTheme().resolveAttribute(android.R.attr.homeAsUpIndicator, tv, true) && tv.resourceId != 0) {
                bar.setNavigationIcon(tv.resourceId);
            }
            // «Navigate up», en el idioma del sistema (el texto es del framework, no público).
            int up = android.content.res.Resources.getSystem().getIdentifier("action_bar_up_description", "string", "android");
            bar.setNavigationContentDescription(up != 0 ? a.getString(up) : "Back");
        } else {
            bar.setNavigationIcon(null);
        }
        android.util.TypedValue color = new android.util.TypedValue();
        int tint = a.getTheme().resolveAttribute(android.R.attr.textColorPrimary, color, true) && color.resourceId != 0
            ? a.getColor(color.resourceId) : 0xff808080;
        Menu menu = bar.getMenu();
        // Todo menos la búsqueda: quitarla con el campo abierto lo cerraría y borraría el texto
        // a media escritura (la página suele llamar a `nav_bar` al recibir cada "search").
        for (boolean again = true; again;) {
            again = false;
            for (int i = 0; i < menu.size(); i++) {
                if (menu.getItem(i).getItemId() != SEARCH_ID) {
                    menu.removeItem(menu.getItem(i).getItemId());
                    again = true;
                    break;
                }
            }
        }
        tags.clear();
        ArrayList<String> records = new ArrayList<>();
        for (int s = 1; s < sections.length; s++) {
            for (String r : sections[s].split("\u001e", -1)) {
                if (!r.isEmpty()) {
                    records.add(r);
                }
            }
        }
        RayMenu.fill(menu, records.toArray(new String[0]), new int[] {0}, 0, new int[] {0}, tags, a, tint);
        for (int i = 0; i < menu.size(); i++) { // en la barra, no en el desbordamiento
            MenuItem item = menu.getItem(i);
            if (item.getItemId() == SEARCH_ID) {
                continue;
            }
            item.setShowAsAction(item.getIcon() != null ? MenuItem.SHOW_AS_ACTION_ALWAYS
                : MenuItem.SHOW_AS_ACTION_ALWAYS | MenuItem.SHOW_AS_ACTION_WITH_TEXT);
        }
        MenuItem found = menu.findItem(SEARCH_ID);
        if (head.length > 3 && "1".equals(head[3]) && found != null) {
            ((SearchView) found.getActionView()).setQueryHint(head.length > 4 ? head[4] : "");
        } else if (head.length > 3 && "1".equals(head[3])) {
            SearchView search = new SearchView(bar.getContext());
            search.setQueryHint(head.length > 4 ? head[4] : "");
            search.setOnQueryTextListener(new SearchView.OnQueryTextListener() {
                @Override
                public boolean onQueryTextChange(String text) {
                    if (!text.equals(lastSearch)) { // solo un texto distinto del último
                        lastSearch = text;
                        RayBridge.pushEvent("search", 0, text);
                    }
                    return true;
                }

                @Override
                public boolean onQueryTextSubmit(String text) {
                    return true;
                }
            });
            MenuItem item = menu.add(Menu.NONE, SEARCH_ID, SEARCH_ID, a.getString(android.R.string.search_go)); // el orden: la última
            item.setIcon(android.R.drawable.ic_menu_search);
            if (android.os.Build.VERSION.SDK_INT >= 26) { // la lupa del framework es gris y con relieve
                item.setIconTintList(android.content.res.ColorStateList.valueOf(tint));
            }
            item.setActionView(search);
            item.setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS | MenuItem.SHOW_AS_ACTION_COLLAPSE_ACTION_VIEW);
        } else {
            menu.removeItem(SEARCH_ID);
            lastSearch = "";
        }
        sync();
    }

    private RayNav() {}
}
"#;

/// ray-elements #519: la barra de pestañas de Material 3 (`ui.tab_bar`). Solo entra al proyecto
/// con `[android] material = true`: es la única clase del shell que toca la librería Material.
/// La barra va DEBAJO del WebView (Material no la hace translúcida), en la columna que
/// `MainActivity` mantiene; la elección del usuario vuelve como evento ("tab", 0, tag).
const RAY_TABS_JAVA: &str = r#"package org.raylang.shell;

import android.view.ContextThemeWrapper;
import android.view.Menu;
import android.view.MenuItem;
import android.view.View;
import com.google.android.material.badge.BadgeDrawable;
import com.google.android.material.bottomnavigation.BottomNavigationView;
import com.google.android.material.navigation.NavigationBarView;

final class RayTabs {
    private static BottomNavigationView bar;
    private static String[] tags = new String[0];
    private static boolean hidden;
    private static boolean applying; // la selección la mueve el programa: sin evento
    private static String last;      // la última barra pedida (la Activity se recrea)
    private static Integer accent;   // ui.set_accent: el color de la pestaña elegida (null = el de ray.toml)
    // `[app] accent` / `accent_dark` de ray.toml: el color con el que nace la barra (null = el del tema).
    private static final Integer ACCENT_LIGHT = /*RAY_ACCENT_LIGHT*/null;
    private static final Integer ACCENT_DARK = /*RAY_ACCENT_DARK*/null;

    // El color que toca: el pedido en ejecución, o el de ray.toml para el modo claro u oscuro.
    private static Integer accentNow(android.content.Context c) {
        if (accent != null) {
            return accent;
        }
        boolean night = (c.getResources().getConfiguration().uiMode
            & android.content.res.Configuration.UI_MODE_NIGHT_MASK) == android.content.res.Configuration.UI_MODE_NIGHT_YES;
        return night && ACCENT_DARK != null ? ACCENT_DARK : ACCENT_LIGHT;
    }

    // Una petición `tab_bar` / `tab_bar_hidden` / `accent` de RayBridge.onRequest, en el main thread.
    static void apply(long id, String op, String arg) {
        try {
            if ("tab_bar".equals(op)) {
                last = arg;
                show(arg);
            } else if ("accent".equals(op)) {
                Integer next = arg.isEmpty() ? null : Integer.valueOf(android.graphics.Color.parseColor(arg));
                if (!java.util.Objects.equals(next, accent)) { // el mismo color: sin rehacer nada
                    accent = next;
                    if (bar != null) { // sin barra no hay nada que rehacer: la siguiente nace con él
                        restore(); // los colores del tema se leen al construir la barra
                    }
                }
            } else {
                hidden = "1".equals(arg);
                sync();
            }
            RayBridge.requestResult(id, "", null);
        } catch (RuntimeException e) {
            RayBridge.requestResult(id, null, "ui: " + ("accent".equals(op) ? "set_accent" : "tab_bar") + ": " + e);
        }
    }

    // La Activity renació (giro con recreación, proceso restaurado): la barra que había.
    static void restore() {
        bar = null;
        if (last != null) {
            show(last);
        }
    }

    private static void sync() {
        MainActivity a = MainActivity.rayCurrent;
        if (a != null) {
            a.raySetBottomBar(bar != null && !hidden ? bar : null);
        }
    }

    // `spec`: registros separados por U+001E, campos por U+001F; el tag seleccionado primero.
    private static void show(String spec) {
        MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            return; // sin Activity todavía: `restore` la aplica al crearse
        }
        String[] records = spec.isEmpty() ? new String[0] : spec.split("\u001e", -1);
        if (records.length < 2) {
            bar = null;
            tags = new String[0];
            hidden = false; // una barra nueva nace a la vista
            sync();
            return;
        }
        if (bar == null) {
            bar = new BottomNavigationView(new ContextThemeWrapper(a,
                com.google.android.material.R.style.Theme_Material3_DayNight_NoActionBar));
            bar.setLabelVisibilityMode(NavigationBarView.LABEL_VISIBILITY_LABELED);
            bar.setOnItemSelectedListener(new NavigationBarView.OnItemSelectedListener() {
                @Override
                public boolean onNavigationItemSelected(MenuItem item) {
                    if (!applying && item.getItemId() < tags.length) {
                        int rest = last == null ? -1 : last.indexOf(0x1e); // el tag elegido va primero
                        if (rest >= 0) {
                            last = tags[item.getItemId()] + last.substring(rest);
                        }
                        RayBridge.pushEvent("tab", 0, tags[item.getItemId()]);
                    }
                    return true;
                }
            });
            // Tocar la pestaña ya elegida también avisa (la app suele volver arriba).
            bar.setOnItemReselectedListener(new NavigationBarView.OnItemReselectedListener() {
                @Override
                public void onNavigationItemReselected(MenuItem item) {
                    if (!applying && item.getItemId() < tags.length) {
                        RayBridge.pushEvent("tab", 0, tags[item.getItemId()]);
                    }
                }
            });
            Integer color = accentNow(a);
            if (color != null) {
                // La pestaña elegida con el color de la app (icono, texto y, atenuado, su
                // indicador); las demás conservan el color del tema.
                android.content.res.ColorStateList base = bar.getItemIconTintList();
                int idle = base != null
                    ? base.getColorForState(new int[] {android.R.attr.state_enabled}, base.getDefaultColor())
                    : 0xff808080;
                // Una pestaña deshabilitada, atenuada (38 %, como en Material), elegida o no.
                android.content.res.ColorStateList tint = new android.content.res.ColorStateList(
                    new int[][] {{-android.R.attr.state_enabled}, {android.R.attr.state_checked}, {}},
                    new int[] {(idle & 0x00ffffff) | 0x61000000, color, idle});
                bar.setItemIconTintList(tint);
                bar.setItemTextColor(tint);
                bar.setItemActiveIndicatorColor(
                    android.content.res.ColorStateList.valueOf((color & 0x00ffffff) | 0x33000000));
            }
        }
        int count = records.length - 1;
        Menu menu = bar.getMenu();
        applying = true;
        try {
            if (menu.size() != count) { // mismas pestañas mientras se pueda: sin parpadeo
                menu.clear();
                for (int i = 0; i < count; i++) {
                    menu.add(Menu.NONE, i, i, "");
                }
            }
            String[] next = new String[count];
            int selected = 0;
            for (int i = 0; i < count; i++) {
                String[] f = records[i + 1].split("\u001f", -1);
                next[i] = f.length > 0 ? f[0] : "";
                if (next[i].equals(records[0])) {
                    selected = i;
                }
                MenuItem item = menu.findItem(i);
                item.setTitle(f.length > 1 ? f[1] : "");
                item.setIcon(RayIcons.load(a, f.length > 2 ? f[2] : "", "tab"));
                item.setEnabled(f.length <= 4 || !"0".equals(f[4]));
                String badge = f.length > 3 ? f[3] : "";
                if (badge.isEmpty()) {
                    bar.removeBadge(i);
                } else {
                    BadgeDrawable b = bar.getOrCreateBadge(i);
                    b.setText(badge);
                }
            }
            tags = next;
            bar.setSelectedItemId(selected);
        } finally {
            applying = false;
        }
        sync();
    }

    private RayTabs() {}
}
"#;

/// Las reglas de R8 del shell (`[android] material`): el runtime nativo llama a las clases del
/// shell POR NOMBRE (JNI: `RayBridge.onRequest`, `pushEvent`…) y el manifiesto las instancia;
/// R8 no ve esos usos y las borraría o renombraría.
/// Con `shrinkResources`, lo que el reductor no ve referenciado se vacía. Los sonidos de
/// `[android] sounds` se buscan por nombre en ejecución (`getIdentifier`), así que hay que
/// declararlos a mano: todo `res/raw` se conserva. (Un comentario XML no admite `--`.)
const RESOURCES_KEEP_XML: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- Generated by ray bundle. [android] sounds are looked up by name at run time. -->\n<resources xmlns:tools=\"http://schemas.android.com/tools\" tools:keep=\"@raw/*\" />\n";

const PROGUARD_RULES: &str = "# Generated by `ray bundle --android`. The native runtime calls the shell by name (JNI).\n-keep class org.raylang.shell.** { *; }\n";

/// M442 (IDEAS §121): `std/notify` en Android. TODO el trabajo vive aquí, en Java, para que las
/// notificaciones programadas se muestren también con el proceso raylang muerto: `AlarmManager`
/// despierta a `RayNotifyReceiver`, que lee la notificación guardada en `SharedPreferences`
/// (`ray_notify`: id → `disparo|intervalo|campos`) y la pinta; tras un reinicio el receiver
/// (BOOT_COMPLETED, habilitado solo mientras haya pendientes) las rearma. El permiso
/// POST_NOTIFICATIONS (API 33) se pide SOLO cuando el programa llama `request_permission` — nunca al
/// arrancar (findings #99) — y MainActivity silencia el `lifecycle` fantasma del diálogo. Las
/// alarmas son inexactas salvo `[android] exact_alarms = true` (SCHEDULE_EXACT_ALARM, si el usuario
/// lo permite). Una pulsación (la notificación o una de sus acciones) abre MainActivity con el tag
/// del evento en un extra; Android no tiene API de badge (`notify_badge` es `Ok` sin efecto).
/// M467 (IDEAS §125): `std/midi` en Android. `android.media.midi` solo existe en Java: `RayMidi`
/// abre los dispositivos (USB, y los Bluetooth que el sistema ya tenga emparejados) y el runtime
/// habla con él por las peticiones genéricas del puente. Una entrada se lee por sondeo largo: el
/// runtime pide `midi_read` y la respuesta llega con el siguiente mensaje (o vacía a los 300 ms,
/// para que el runtime pueda ver que el programa cerró). Los nombres de Android van al revés: un
/// «output port» del dispositivo es por donde ÉL envía — una entrada para el programa.
const RAY_MIDI_JAVA: &str = r#"package org.raylang.shell;

import android.content.Context;
import android.media.midi.MidiDevice;
import android.media.midi.MidiDeviceInfo;
import android.media.midi.MidiInputPort;
import android.media.midi.MidiManager;
import android.media.midi.MidiOutputPort;
import android.media.midi.MidiReceiver;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import java.util.ArrayDeque;
import java.util.HashMap;
import java.util.Map;

public final class RayMidi {
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final long POLL_MS = 300;
    private static final Map<Long, Port> PORTS = new HashMap<>();
    private static long nextToken = 1;

    // Un puerto abierto por el programa: una entrada (source), una salida (sink) o un watch.
    private static final class Port {
        MidiDevice device;
        MidiOutputPort source;
        MidiInputPort sink;
        MidiManager.DeviceCallback watch;
        final ArrayDeque<String> queue = new ArrayDeque<>();
        // El troceado de la entrada en mensajes (solo lo toca el hilo que entrega `onSend`).
        final byte[] message = new byte[3];
        int have = 0; // octetos de `message` ya recibidos (0 = sin estado en curso)
        int need = 0; // longitud del mensaje en curso
        java.io.ByteArrayOutputStream sysex; // un SysEx a medias, o null
        long waiting = 0; // la petición midi_read que espera, o 0
        Runnable timeout;
    }

    static void apply(Context c, long id, String op, String arg) {
        try {
            MidiManager manager = (MidiManager) c.getSystemService(Context.MIDI_SERVICE);
            if (manager == null) {
                RayBridge.requestResult(id, null, "midi: this device has no MIDI support");
                return;
            }
            switch (op) {
                case "midi_list":
                    RayBridge.requestResult(id, list(manager, arg.equals("in")), null);
                    return;
                case "midi_open_in":
                    open(manager, id, Long.parseLong(arg), true);
                    return;
                case "midi_open_out":
                    open(manager, id, Long.parseLong(arg), false);
                    return;
                case "midi_watch":
                    watch(manager, id);
                    return;
                case "midi_read":
                    read(id, Long.parseLong(arg));
                    return;
                case "midi_send": {
                    int space = arg.indexOf(' ');
                    send(id, Long.parseLong(arg.substring(0, space)), arg.substring(space + 1));
                    return;
                }
                case "midi_close":
                    close(manager, Long.parseLong(arg));
                    RayBridge.requestResult(id, "", null);
                    return;
                default:
                    RayBridge.requestResult(id, null, "midi: unknown operation '" + op + "'");
            }
        } catch (Throwable t) {
            RayBridge.requestResult(id, null, "midi: " + t);
        }
    }

    @SuppressWarnings("deprecation")
    private static MidiDeviceInfo[] devices(MidiManager manager) {
        return manager.getDevices();
    }

    private static String deviceName(MidiDeviceInfo info) {
        Bundle p = info.getProperties();
        String name = p.getString(MidiDeviceInfo.PROPERTY_NAME);
        if (name == null || name.isEmpty()) { name = p.getString(MidiDeviceInfo.PROPERTY_PRODUCT); }
        return name == null || name.isEmpty() ? "MIDI device " + info.getId() : name;
    }

    // Una línea `id\tnombre` por puerto; el id es `dispositivo << 8 | puerto`.
    private static String list(MidiManager manager, boolean inputs) {
        StringBuilder out = new StringBuilder();
        int wanted = inputs ? MidiDeviceInfo.PortInfo.TYPE_OUTPUT : MidiDeviceInfo.PortInfo.TYPE_INPUT;
        for (MidiDeviceInfo info : devices(manager)) {
            int count = inputs ? info.getOutputPortCount() : info.getInputPortCount();
            for (MidiDeviceInfo.PortInfo port : info.getPorts()) {
                if (port.getType() != wanted) { continue; }
                String name = deviceName(info);
                String portName = port.getName();
                if (count > 1) { name = name + " " + (portName == null || portName.isEmpty() ? String.valueOf(port.getPortNumber() + 1) : portName); }
                out.append(((long) info.getId() << 8) | port.getPortNumber()).append('\t').append(name.replace('\t', ' ').replace('\n', ' ')).append('\n');
            }
        }
        return out.toString();
    }

    private static void open(MidiManager manager, long id, long portId, boolean input) {
        int deviceId = (int) (portId >> 8);
        int portNumber = (int) (portId & 0xff);
        MidiDeviceInfo found = null;
        for (MidiDeviceInfo info : devices(manager)) {
            if (info.getId() == deviceId) { found = info; }
        }
        if (found == null) {
            RayBridge.requestResult(id, null, "midi: no " + (input ? "input" : "output") + " port with id " + portId + " (was it disconnected?)");
            return;
        }
        manager.openDevice(found, device -> {
            if (device == null) {
                RayBridge.requestResult(id, null, "midi: could not open the device");
                return;
            }
            Port port = new Port();
            port.device = device;
            try {
                if (input) {
                    port.source = device.openOutputPort(portNumber);
                    if (port.source != null) {
                        port.source.connect(new MidiReceiver() {
                            @Override
                            public void onSend(byte[] msg, int offset, int count, long timestamp) {
                                split(port, msg, offset, count, timestamp);
                            }
                        });
                    }
                } else {
                    port.sink = device.openInputPort(portNumber);
                }
            } catch (Throwable t) {
                port.source = null;
                port.sink = null;
            }
            if (port.source == null && port.sink == null) {
                try { device.close(); } catch (Throwable ignored) { }
                RayBridge.requestResult(id, null, "midi: could not open the port (is another app using it?)");
                return;
            }
            RayBridge.requestResult(id, String.valueOf(register(port)), null);
        }, MAIN);
    }

    private static void watch(MidiManager manager, long id) {
        Port port = new Port();
        port.watch = new MidiManager.DeviceCallback() {
            @Override
            public void onDeviceAdded(MidiDeviceInfo device) { deliver(port, "1"); }
            @Override
            public void onDeviceRemoved(MidiDeviceInfo device) { deliver(port, "1"); }
        };
        manager.registerDeviceCallback(port.watch, MAIN);
        RayBridge.requestResult(id, String.valueOf(register(port)), null);
    }

    private static synchronized long register(Port port) {
        long token = nextToken++;
        PORTS.put(token, port);
        return token;
    }

    // Android no entrega un mensaje por `onSend`: puede traer varios seguidos, estado en curso
    // (running status) o un SysEx partido. El programa lee UN mensaje completo por lectura,
    // como en el resto de sistemas, así que se trocea aquí.
    private static void split(Port port, byte[] data, int offset, int count, long timestamp) {
        for (int i = offset; i < offset + count; i++) {
            int b = data[i] & 0xff;
            if (b >= 0xf8) { // tiempo real: un octeto, puede ir en medio de otro mensaje
                deliver(port, timestamp + " " + hex(new byte[] { (byte) b }, 0, 1));
                continue;
            }
            if (port.sysex != null) {
                if (b < 0x80) { port.sysex.write(b); continue; }
                if (b == 0xf7) {
                    port.sysex.write(b);
                    byte[] whole = port.sysex.toByteArray();
                    port.sysex = null;
                    deliver(port, timestamp + " " + hex(whole, 0, whole.length));
                    continue;
                }
                port.sysex = null; // otro estado lo corta: el SysEx a medias se descarta
            }
            if (b == 0xf0) {
                port.sysex = new java.io.ByteArrayOutputStream();
                port.sysex.write(b);
                port.have = 0;
                port.need = 0;
                continue;
            }
            if (b >= 0x80) {
                int kind = b & 0xf0;
                port.message[0] = (byte) b;
                port.have = 1;
                port.need = b >= 0xf0 ? (b == 0xf2 ? 3 : (b == 0xf1 || b == 0xf3) ? 2 : 1) : (kind == 0xc0 || kind == 0xd0) ? 2 : 3;
            } else {
                if (port.need == 0) { continue; } // datos sin estado: se ignoran
                port.message[port.have++] = (byte) b;
            }
            if (port.have == port.need) {
                deliver(port, timestamp + " " + hex(port.message, 0, port.need));
                // Los mensajes de canal dejan su estado para los datos que sigan; los de sistema no.
                if ((port.message[0] & 0xff) >= 0xf0) { port.need = 0; }
                port.have = port.need == 0 ? 0 : 1;
            }
        }
    }

    // Un mensaje (o un aviso) para el programa: contesta la lectura que espera, o lo encola.
    private static void deliver(Port port, String line) {
        long waiting;
        synchronized (port) {
            if (port.queue.size() >= 4096) { return; } // nadie lee: se pierde, como en el resto de sistemas
            port.queue.add(line);
            waiting = port.waiting;
            if (waiting == 0) { return; }
            port.waiting = 0;
            if (port.timeout != null) { MAIN.removeCallbacks(port.timeout); }
        }
        RayBridge.requestResult(waiting, drain(port), null);
    }

    private static String drain(Port port) {
        StringBuilder out = new StringBuilder();
        synchronized (port) {
            String line;
            while ((line = port.queue.poll()) != null) { out.append(line).append('\n'); }
        }
        return out.toString();
    }

    // Sondeo largo: lo encolado ahora, o la respuesta cuando llegue algo; vacía a los POLL_MS.
    private static void read(long id, long token) {
        Port port;
        synchronized (RayMidi.class) { port = PORTS.get(token); }
        if (port == null) {
            RayBridge.requestResult(id, null, "midi: the port is closed");
            return;
        }
        synchronized (port) {
            if (port.queue.isEmpty()) {
                port.waiting = id;
                port.timeout = () -> {
                    synchronized (port) {
                        if (port.waiting != id) { return; }
                        port.waiting = 0;
                    }
                    RayBridge.requestResult(id, "", null);
                };
                MAIN.postDelayed(port.timeout, POLL_MS);
                return;
            }
        }
        RayBridge.requestResult(id, drain(port), null);
    }

    private static void send(long id, long token, String hex) throws java.io.IOException {
        Port port;
        synchronized (RayMidi.class) { port = PORTS.get(token); }
        if (port == null || port.sink == null) {
            RayBridge.requestResult(id, null, "midi: the port is closed");
            return;
        }
        byte[] data = new byte[hex.length() / 2];
        for (int i = 0; i < data.length; i++) {
            data[i] = (byte) Integer.parseInt(hex.substring(i * 2, i * 2 + 2), 16);
        }
        port.sink.send(data, 0, data.length);
        RayBridge.requestResult(id, "", null);
    }

    private static void close(MidiManager manager, long token) {
        Port port;
        synchronized (RayMidi.class) { port = PORTS.remove(token); }
        if (port == null) { return; }
        long waiting;
        synchronized (port) {
            waiting = port.waiting;
            port.waiting = 0;
            if (port.timeout != null) { MAIN.removeCallbacks(port.timeout); }
        }
        if (waiting != 0) { RayBridge.requestResult(waiting, "", null); }
        try {
            if (port.watch != null) { manager.unregisterDeviceCallback(port.watch); }
            if (port.source != null) { port.source.close(); }
            if (port.sink != null) { port.sink.close(); }
            if (port.device != null) { port.device.close(); }
        } catch (Throwable ignored) { }
    }

    private static String hex(byte[] data, int offset, int count) {
        StringBuilder out = new StringBuilder(count * 2);
        for (int i = offset; i < offset + count; i++) {
            out.append(Character.forDigit((data[i] >> 4) & 0xf, 16)).append(Character.forDigit(data[i] & 0xf, 16));
        }
        return out.toString();
    }
}
"#;

const RAY_NOTIFY_JAVA: &str = r#"package org.raylang.shell;

import android.app.AlarmManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.os.Build;
import java.util.ArrayList;
import java.util.Calendar;
import java.util.Map;

public final class RayNotify {
    static final boolean EXACT_ALARMS = /*RAY_EXACT_ALARMS*/false;
    static final String PREFS = "ray_notify";
    static final String STATE = "ray_notify_state";
    static final String EXTRA_TAP = "org.raylang.shell.NOTIFICATION";
    static final String ACTION_FIRE = "org.raylang.shell.NOTIFY_FIRE";
    static final String POST = "android.permission.POST_NOTIFICATIONS";
    static final String SEP = "\u001f";
    static final String ACT = "\u001e";
    static final String FIELD = "\u001d";
    static final int PERMISSION_REQUEST = 7003;
    static long pendingPermission = 0;

    // Una petición de std/notify (RayBridge.onRequest), en el main thread. Los campos de una
    // notificación: trigger, id, title, body, subtitle, channel, group, data, sound, badge,
    // interruption, actions (ver ray_runtime::notify).
    static void apply(Context c, long id, String op, String arg) {
        try {
            switch (op) {
                case "notify_permission":
                    permission(c, id);
                    return;
                case "audio_permission": // M465: el micrófono, para audio.open_input
                    recordPermission(c, id);
                    return;
                case "audio_devices": // M468: audio.devices()
                    RayBridge.requestResult(id, audioDevices(c), null);
                    return;
                case "audio_duck": { // pepa #346: audio.duck_others
                    String failure = duck(c, arg.equals("on"));
                    RayBridge.requestResult(id, failure == null ? "" : null, failure);
                    return;
                }
                case "sound_list": // pepa #331: ui.system_sounds
                    RayBridge.requestResult(id, systemSounds(c, arg), null);
                    return;
                case "sound_play": { // pepa #331: ui.play_system_sound
                    String failure = playSystemSound(c, arg);
                    RayBridge.requestResult(id, failure == null ? "" : null, failure);
                    return;
                }
                case "sound_stop":
                    stopSystemSound();
                    RayBridge.requestResult(id, "", null);
                    return;
                case "notify_status":
                    RayBridge.requestResult(id, status(c), null);
                    return;
                case "notify_channel": {
                    String[] f = arg.split(SEP, -1);
                    channel(c, f[0], f[1], f[2], f[3], f.length > 4 ? f[4] : "");
                    RayBridge.requestResult(id, "", null);
                    return;
                }
                case "notify_show": {
                    String[] f = arg.split(SEP, -1);
                    if (f[0].isEmpty() || f[0].equals("now")) { show(c, f); } else { schedule(c, f); }
                    RayBridge.requestResult(id, f[1], null);
                    return;
                }
                case "notify_cancel":
                    cancel(c, arg);
                    RayBridge.requestResult(id, "", null);
                    return;
                case "notify_cancel_all":
                    for (String k : new ArrayList<>(prefs(c).getAll().keySet())) { cancel(c, k); }
                    RayBridge.requestResult(id, "", null);
                    return;
                case "notify_pending":
                    RayBridge.requestResult(id, String.join("\n", prefs(c).getAll().keySet()), null);
                    return;
                case "notify_clear":
                    manager(c).cancelAll();
                    RayBridge.requestResult(id, "", null);
                    return;
                case "notify_badge":
                    RayBridge.requestResult(id, "", null); // sin API de badge en Android
                    return;
                default:
                    RayBridge.requestResult(id, null, "notify: unknown op '" + op + "'");
            }
        } catch (Exception e) {
            RayBridge.requestResult(id, null, "notify: " + e);
        }
    }

    static NotificationManager manager(Context c) {
        return (NotificationManager) c.getSystemService(Context.NOTIFICATION_SERVICE);
    }

    static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    static boolean granted(Context c) {
        return Build.VERSION.SDK_INT < 33 || c.checkSelfPermission(POST) == PackageManager.PERMISSION_GRANTED;
    }

    static String status(Context c) {
        if (!granted(c)) {
            return c.getSharedPreferences(STATE, Context.MODE_PRIVATE).getBoolean("asked", false) ? "denied" : "not_determined";
        }
        return manager(c).areNotificationsEnabled() ? "granted" : "denied";
    }

    static void permission(Context c, long id) {
        if (granted(c)) {
            RayBridge.requestResult(id, status(c), null);
            return;
        }
        MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            RayBridge.requestResult(id, "denied", null);
            return;
        }
        if (pendingPermission != 0 || pendingRecord != 0 || a.rayMediaAsking) {
            RayBridge.requestResult(id, null, "notify: a permission request is already open");
            return;
        }
        pendingPermission = id;
        c.getSharedPreferences(STATE, Context.MODE_PRIVATE).edit().putBoolean("asked", true).apply();
        a.raySuppressLifecycle = true;
        a.requestPermissions(new String[] { POST }, PERMISSION_REQUEST);
    }

    static void activityGone() {
        long id = pendingPermission;
        pendingPermission = 0;
        if (id != 0) { RayBridge.requestResult(id, null, "notify: the activity was destroyed before the user answered"); }
        long rec = pendingRecord;
        pendingRecord = 0;
        if (rec != 0) { RayBridge.requestResult(rec, null, "the activity was destroyed before the user answered"); }
    }

    // M465: el permiso de micrófono (RECORD_AUDIO) de audio.open_input. Contesta "granted",
    // "denied" o "undeclared" (el manifest no lo declara: falta `[android] record_audio = true`,
    // y pedirlo así se deniega sin mostrar nada).
    static final String RECORD = "android.permission.RECORD_AUDIO";
    static final int RECORD_REQUEST = 7004;
    static long pendingRecord = 0;

    static void recordPermission(Context c, long id) {
        if (c.checkSelfPermission(RECORD) == PackageManager.PERMISSION_GRANTED) {
            RayBridge.requestResult(id, "granted", null);
            return;
        }
        if (!MainActivity.rayDeclares(c, RECORD)) {
            RayBridge.requestResult(id, "undeclared", null);
            return;
        }
        MainActivity a = MainActivity.rayCurrent;
        if (a == null) {
            RayBridge.requestResult(id, "denied", null);
            return;
        }
        if (pendingRecord != 0 || pendingPermission != 0 || a.rayMediaAsking) {
            RayBridge.requestResult(id, null, "a permission request is already open");
            return;
        }
        pendingRecord = id;
        a.raySuppressLifecycle = true;
        a.requestPermissions(new String[] { RECORD }, RECORD_REQUEST);
    }

    // pepa #346: `audio.duck_others` — el foco de audio transitorio que deja a las otras apps
    // seguir sonando más bajo; soltarlo les devuelve su volumen. Devuelve el error, o null.
    static final android.media.AudioManager.OnAudioFocusChangeListener DUCK_LISTENER = change -> { };
    static android.media.AudioFocusRequest duckRequest; // API 26+
    static boolean ducking = false;

    static String duck(Context c, boolean on) {
        android.media.AudioManager am = (android.media.AudioManager) c.getSystemService(Context.AUDIO_SERVICE);
        if (am == null) { return "audio: this device has no audio service"; }
        if (ducking) {
            if (Build.VERSION.SDK_INT >= 26) {
                if (duckRequest != null) { am.abandonAudioFocusRequest(duckRequest); }
                duckRequest = null;
            } else {
                am.abandonAudioFocus(DUCK_LISTENER);
            }
            ducking = false;
        }
        if (!on) { return null; }
        int result;
        if (Build.VERSION.SDK_INT >= 26) {
            duckRequest = new android.media.AudioFocusRequest.Builder(android.media.AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK)
                .setAudioAttributes(new android.media.AudioAttributes.Builder()
                    .setUsage(android.media.AudioAttributes.USAGE_MEDIA)
                    .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SONIFICATION)
                    .build())
                .setOnAudioFocusChangeListener(DUCK_LISTENER)
                .build();
            result = am.requestAudioFocus(duckRequest);
        } else {
            result = am.requestAudioFocus(DUCK_LISTENER, android.media.AudioManager.STREAM_MUSIC,
                android.media.AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK);
        }
        if (result != android.media.AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
            duckRequest = null;
            return "audio: the system did not grant the audio focus (a call in progress?)";
        }
        ducking = true;
        return null;
    }

    // pepa #331: los sonidos del sistema (`RingtoneManager`). El id que ve el programa es
    // `<kind>:<uri>`: la clase decide por qué volumen suena (alarma, notificación o llamada).
    static android.media.Ringtone playingSound;

    static int soundType(String kind) {
        switch (kind) {
            case "alarm": return android.media.RingtoneManager.TYPE_ALARM;
            case "ringtone": return android.media.RingtoneManager.TYPE_RINGTONE;
            default: return android.media.RingtoneManager.TYPE_NOTIFICATION;
        }
    }

    // Una línea `id<TAB>título` por sonido de esa clase.
    static String systemSounds(Context c, String kind) {
        android.media.RingtoneManager rm = new android.media.RingtoneManager(c);
        rm.setType(soundType(kind));
        StringBuilder out = new StringBuilder();
        // Con un Context (no una Activity) el RingtoneManager no gestiona su cursor: se cierra aquí.
        android.database.Cursor cursor = rm.getCursor();
        try {
            while (cursor.moveToNext()) {
                String title = cursor.getString(android.media.RingtoneManager.TITLE_COLUMN_INDEX);
                android.net.Uri uri = rm.getRingtoneUri(cursor.getPosition());
                if (uri == null) { continue; }
                out.append(kind).append(':').append(uri).append('\t')
                    .append(title == null ? "" : title.replace('\t', ' ').replace('\n', ' ')).append('\n');
            }
        } finally {
            cursor.close();
        }
        return out.toString();
    }

    // Toca `id` una vez (parando el anterior). Devuelve el error, o null.
    static String playSystemSound(Context c, String id) {
        int colon = id.indexOf(':');
        String kind = colon < 0 ? id : id.substring(0, colon);
        android.net.Uri uri = colon < 0
            ? android.media.RingtoneManager.getActualDefaultRingtoneUri(c, soundType(kind))
            : android.net.Uri.parse(id.substring(colon + 1));
        if (uri == null) { return "ui: there is no default " + kind + " sound on this device"; }
        android.media.Ringtone r = android.media.RingtoneManager.getRingtone(c, uri);
        if (r == null) { return "ui: no system sound with id '" + id + "'"; }
        stopSystemSound();
        int usage = kind.equals("alarm") ? android.media.AudioAttributes.USAGE_ALARM
            : kind.equals("ringtone") ? android.media.AudioAttributes.USAGE_NOTIFICATION_RINGTONE
            : android.media.AudioAttributes.USAGE_NOTIFICATION;
        r.setAudioAttributes(new android.media.AudioAttributes.Builder()
            .setUsage(usage)
            .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build());
        r.play();
        playingSound = r;
        return null;
    }

    static void stopSystemSound() {
        if (playingSound != null) {
            playingSound.stop();
            playingSound = null;
        }
    }

    // M468 (ray-daw #424): los dispositivos de audio, una línea por dispositivo con los campos
    // de ray_runtime::audio::devices_text (id, nombre, canales de entrada, de salida, por
    // defecto de entrada, de salida, frecuencia, transporte). Android no dice cuál es el
    // dispositivo por defecto: lo decide el enrutado en cada momento.
    static String audioDevices(Context c) {
        android.media.AudioManager am = (android.media.AudioManager) c.getSystemService(Context.AUDIO_SERVICE);
        StringBuilder out = new StringBuilder();
        if (am == null) { return ""; }
        for (android.media.AudioDeviceInfo d : am.getDevices(android.media.AudioManager.GET_DEVICES_ALL)) {
            int channels = 0;
            for (int n : d.getChannelCounts()) { channels = Math.max(channels, n); }
            if (channels == 0) { channels = 2; } // lista vacía = cualquier número de canales
            int rate = 0;
            for (int r : d.getSampleRates()) { rate = Math.max(rate, r); }
            String kind;
            String transport;
            switch (d.getType()) {
                case android.media.AudioDeviceInfo.TYPE_BUILTIN_EARPIECE: kind = "earpiece"; transport = "builtin"; break;
                case android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER: kind = "speaker"; transport = "builtin"; break;
                case android.media.AudioDeviceInfo.TYPE_BUILTIN_MIC: kind = "microphone"; transport = "builtin"; break;
                case android.media.AudioDeviceInfo.TYPE_TELEPHONY: kind = "telephony"; transport = "builtin"; break;
                case android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET: kind = "wired headset"; transport = "wired"; break;
                case android.media.AudioDeviceInfo.TYPE_WIRED_HEADPHONES: kind = "wired headphones"; transport = "wired"; break;
                case android.media.AudioDeviceInfo.TYPE_LINE_ANALOG: kind = "line"; transport = "wired"; break;
                case android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO: kind = "Bluetooth call"; transport = "bluetooth"; break;
                case android.media.AudioDeviceInfo.TYPE_BLUETOOTH_A2DP: kind = "Bluetooth"; transport = "bluetooth"; break;
                case 26: case 27: case 30: kind = "Bluetooth LE"; transport = "bluetooth"; break; // BLE_HEADSET, BLE_SPEAKER, BLE_BROADCAST
                case android.media.AudioDeviceInfo.TYPE_HDMI: case android.media.AudioDeviceInfo.TYPE_HDMI_ARC: kind = "HDMI"; transport = "hdmi"; break;
                case android.media.AudioDeviceInfo.TYPE_USB_DEVICE: case android.media.AudioDeviceInfo.TYPE_USB_ACCESSORY: case 22: kind = "USB"; transport = "usb"; break; // 22 = USB_HEADSET
                case android.media.AudioDeviceInfo.TYPE_IP: kind = "network"; transport = "network"; break;
                default: kind = ""; transport = ""; break;
            }
            String name = String.valueOf(d.getProductName());
            if (!kind.isEmpty()) { name = name + " (" + kind + ")"; }
            out.append(d.getId()).append('\t').append(name.replace('\t', ' ').replace('\n', ' ')).append('\t')
                .append(d.isSource() ? channels : 0).append('\t').append(d.isSink() ? channels : 0)
                .append("\t0\t0\t").append(rate).append('\t').append(transport).append('\n');
        }
        return out.toString();
    }

    static void recordPermissionResult(int[] grantResults) {
        long id = pendingRecord;
        pendingRecord = 0;
        if (id == 0) { return; }
        boolean ok = grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED;
        RayBridge.requestResult(id, ok ? "granted" : "denied", null);
    }

    static void permissionResult(Context c, int[] grantResults) {
        long id = pendingPermission;
        pendingPermission = 0;
        if (id == 0) { return; }
        boolean ok = grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED;
        RayBridge.requestResult(id, ok ? "granted" : "denied", null);
    }

    // M447 (pepa #331): un sonido de `[android] sounds` (res/raw/<nombre>) como URI de recurso.
    static android.net.Uri soundUri(Context c, String sound) {
        if (sound.isEmpty()) { return null; }
        int dot = sound.lastIndexOf('.');
        if (dot > 0) { sound = sound.substring(0, dot); } // "alarm.caf" (forma de iOS) → recurso "alarm"
        int res = c.getResources().getIdentifier(sound.toLowerCase(), "raw", c.getPackageName());
        if (res == 0) {
            android.util.Log.w("ray", "notify: sound '" + sound + "' is not in res/raw (list the file in [android] sounds of ray.toml)");
            return null;
        }
        return android.net.Uri.parse("android.resource://" + c.getPackageName() + "/" + res);
    }

    static void channel(Context c, String id, String name, String description, String importance, String sound) {
        if (Build.VERSION.SDK_INT < 26) { return; }
        int imp = importance.equals("min") ? NotificationManager.IMPORTANCE_MIN
            : importance.equals("low") ? NotificationManager.IMPORTANCE_LOW
            : importance.equals("high") ? NotificationManager.IMPORTANCE_HIGH
            : NotificationManager.IMPORTANCE_DEFAULT;
        NotificationChannel ch = new NotificationChannel(id, name, imp);
        if (!description.isEmpty()) { ch.setDescription(description); }
        android.net.Uri uri = soundUri(c, sound);
        if (uri != null) {
            // El sonido del canal es fijo una vez creado (como la importancia): el usuario lo cambia en Ajustes.
            ch.setSound(uri, new android.media.AudioAttributes.Builder()
                .setUsage(android.media.AudioAttributes.USAGE_NOTIFICATION)
                .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SONIFICATION).build());
        }
        manager(c).createNotificationChannel(ch); // existente: actualiza nombre y descripción
    }

    static void ensureChannel(Context c, String id) {
        if (Build.VERSION.SDK_INT >= 26 && manager(c).getNotificationChannel(id) == null) {
            channel(c, id, id.equals("default") ? "Notifications" : id, "", "default", "");
        }
    }

    static int smallIcon(Context c) {
        int icon = c.getApplicationInfo().icon;
        return icon != 0 ? icon : android.R.drawable.ic_dialog_info;
    }

    @SuppressWarnings("deprecation")
    static void show(Context c, String[] f) {
        String id = f[1];
        String channel = f[5].isEmpty() ? "default" : f[5];
        ensureChannel(c, channel);
        Notification.Builder b = Build.VERSION.SDK_INT >= 26 ? new Notification.Builder(c, channel) : new Notification.Builder(c);
        b.setContentTitle(f[2]).setContentText(f[3]).setSmallIcon(smallIcon(c)).setAutoCancel(true);
        if (!f[3].isEmpty()) { b.setStyle(new Notification.BigTextStyle().bigText(f[3])); }
        if (!f[4].isEmpty()) { b.setSubText(f[4]); }
        if (!f[6].isEmpty()) { b.setGroup(f[6]); }
        int badge = -1;
        try { badge = Integer.parseInt(f[9].trim()); } catch (NumberFormatException ignored) { }
        if (badge >= 0) { b.setNumber(badge); }
        if (Build.VERSION.SDK_INT < 26) {
            android.net.Uri custom = f.length > 12 ? soundUri(c, f[12]) : null;
            if (custom != null) { b.setSound(custom); } else if (f[8].equals("1")) { b.setDefaults(Notification.DEFAULT_SOUND); }
            b.setPriority(f[10].equals("passive") ? Notification.PRIORITY_LOW : f[10].equals("active") ? Notification.PRIORITY_DEFAULT : Notification.PRIORITY_HIGH);
        }
        b.setContentIntent(tapIntent(c, id, "", f[7]));
        if (f.length > 11 && !f[11].isEmpty()) {
            for (String a : f[11].split(ACT, -1)) {
                if (a.isEmpty()) { continue; }
                String[] p = a.split(FIELD, -1);
                String title = p.length > 1 ? p[1] : p[0];
                android.graphics.drawable.Icon icon = android.graphics.drawable.Icon.createWithResource(c, android.R.drawable.ic_menu_info_details);
                b.addAction(new Notification.Action.Builder(icon, title, tapIntent(c, id, p[0], f[7])).build());
            }
        }
        manager(c).notify(id, 0, b.build());
    }

    // El tag del evento "notification": el id a secas, o `id\taction\ttext\tdata` (ver notify::tap_tag).
    static PendingIntent tapIntent(Context c, String id, String action, String data) {
        Intent i = new Intent(c, MainActivity.class);
        i.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        i.putExtra(EXTRA_TAP, (action.isEmpty() && data.isEmpty()) ? id : id + "\t" + action + "\t\t" + data);
        int code = (id + "\u0000" + action).hashCode();
        return PendingIntent.getActivity(c, code, i, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    // {instante del disparo (ms), intervalo (ms; 0 = una vez)} para `after:s:r`, `at:unix`, `daily:h:m`.
    static long[] nextTrigger(String trigger, long now) {
        String[] p = trigger.split(":", -1);
        switch (p[0]) {
            case "after": {
                long secs = Long.parseLong(p[1]);
                boolean repeat = p.length > 2 && p[2].equals("1");
                return new long[] { now + secs * 1000, repeat ? secs * 1000 : 0 };
            }
            case "at":
                return new long[] { Long.parseLong(p[1]) * 1000, 0 };
            case "daily": {
                Calendar cal = Calendar.getInstance();
                cal.setTimeInMillis(now);
                cal.set(Calendar.HOUR_OF_DAY, Integer.parseInt(p[1]));
                cal.set(Calendar.MINUTE, Integer.parseInt(p[2]));
                cal.set(Calendar.SECOND, 0);
                cal.set(Calendar.MILLISECOND, 0);
                if (cal.getTimeInMillis() <= now) { cal.add(Calendar.DAY_OF_YEAR, 1); }
                return new long[] { cal.getTimeInMillis(), 24L * 3600 * 1000 };
            }
            default:
                throw new IllegalArgumentException("unknown trigger '" + trigger + "'");
        }
    }

    static void schedule(Context c, String[] f) {
        String id = f[1];
        long[] t = nextTrigger(f[0], System.currentTimeMillis());
        prefs(c).edit().putString(id, t[0] + "|" + t[1] + "|" + String.join(SEP, f)).apply();
        arm(c, id, t[0]);
    }

    static PendingIntent firePending(Context c, String id) {
        Intent i = new Intent(c, RayNotifyReceiver.class);
        i.setAction(ACTION_FIRE);
        i.setData(android.net.Uri.parse("raynotify://" + android.net.Uri.encode(id))); // un PendingIntent por id
        i.putExtra("id", id);
        return PendingIntent.getBroadcast(c, id.hashCode(), i, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    static void arm(Context c, String id, long at) {
        bootReceiver(c, true);
        AlarmManager am = (AlarmManager) c.getSystemService(Context.ALARM_SERVICE);
        PendingIntent pi = firePending(c, id);
        boolean exact = EXACT_ALARMS && (Build.VERSION.SDK_INT < 31 || am.canScheduleExactAlarms());
        if (exact) { am.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi); } else { am.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi); }
    }

    static void cancel(Context c, String id) {
        AlarmManager am = (AlarmManager) c.getSystemService(Context.ALARM_SERVICE);
        am.cancel(firePending(c, id));
        prefs(c).edit().remove(id).apply();
        manager(c).cancel(id, 0);
        syncBootReceiver(c);
    }

    // Un disparo (desde el receiver): mostrar y, si repite, rearmar la siguiente.
    static void fire(Context c, String id) {
        String rec = prefs(c).getString(id, null);
        if (rec == null) { return; }
        String[] parts = rec.split("\\|", 3);
        long at = Long.parseLong(parts[0]);
        long interval = Long.parseLong(parts[1]);
        show(c, parts[2].split(SEP, -1));
        if (interval > 0) {
            long now = System.currentTimeMillis();
            long next = at + interval;
            while (next <= now) { next += interval; }
            prefs(c).edit().putString(id, next + "|" + interval + "|" + parts[2]).apply();
            arm(c, id, next);
        } else {
            prefs(c).edit().remove(id).apply();
            syncBootReceiver(c);
        }
    }

    // Tras reiniciar: lo vencido se dispara ya (y repite si toca), lo demás se rearma.
    static void rearm(Context c) {
        long now = System.currentTimeMillis();
        for (Map.Entry<String, ?> e : new java.util.HashMap<>(prefs(c).getAll()).entrySet()) {
            String[] parts = String.valueOf(e.getValue()).split("\\|", 3);
            long at = Long.parseLong(parts[0]);
            if (at <= now) { fire(c, e.getKey()); } else { arm(c, e.getKey(), at); }
        }
    }

    // M448: el receiver de arranque sigue encendido mientras quede algo que rearmar — una
    // notificación programada o una alarma de std/alarm.
    static void syncBootReceiver(Context c) {
        bootReceiver(c, !prefs(c).getAll().isEmpty() || !RayAlarm.prefs(c).getAll().isEmpty());
    }

    static void bootReceiver(Context c, boolean on) {
        c.getPackageManager().setComponentEnabledSetting(
            new ComponentName(c, RayNotifyReceiver.class),
            on ? PackageManager.COMPONENT_ENABLED_STATE_ENABLED : PackageManager.COMPONENT_ENABLED_STATE_DISABLED,
            PackageManager.DONT_KILL_APP);
    }
}
"#;

/// M448 (IDEAS §122, pepa #341): `std/alarm` en Android. `RayAlarm` programa con
/// `AlarmManager.setAlarmClock` (exacta, visible en la barra de estado, exenta de Doze), guarda
/// cada alarma en `SharedPreferences` (se rearma tras reiniciar por `RayNotifyReceiver`) y, al
/// vencer, `RayAlarmReceiver` arranca `RayAlarmService`: un servicio en primer plano que
/// reproduce el sonido en bucle con el volumen de ALARMA y publica la notificación con el
/// full-screen intent a `RayAlarmActivity`. La respuesta («stop», «snooze», «timeout») va al
/// programa como evento `"alarm"`; si el programa no está corriendo (app cerrada), se guarda y
/// se entrega en el siguiente arranque.
const RAY_ALARM_JAVA: &str = r#"package org.raylang.shell;

import android.app.AlarmManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.Build;
import java.util.ArrayList;
import java.util.Calendar;
import java.util.Map;
import java.util.TreeMap;

public final class RayAlarm {
    static final boolean ENABLED = /*RAY_ALARM*/false;
    static final String PREFS = "ray_alarm";
    static final String RESPONSES = "ray_alarm_responses";
    static final String ACTION_FIRE = "org.raylang.shell.ALARM_FIRE";
    static final String ACTION_STOP = "org.raylang.shell.ALARM_STOP";
    static final String ACTION_SNOOZE = "org.raylang.shell.ALARM_SNOOZE";
    static final String ACTION_CUSTOM = "org.raylang.shell.ALARM_ACTION";
    static final String ACTION_DONE = "org.raylang.shell.ALARM_DONE";
    static final String SEP = "\u001f";
    // La clave de la posposición: el separador de campos no puede ir en un id (pepa #347: `|` sí).
    static final String SNOOZE = "\u001fsnooze";

    // Una petición de std/alarm (RayBridge.onRequest), en el main thread. Los campos de una
    // alarma: trigger, id, title, sound, snooze_minutes, stop_label, data, max_minutes (ver
    // ray_runtime::alarm).
    static void apply(Context c, long id, String op, String arg) {
        try {
            if (!ENABLED) {
                if (op.equals("alarm_status")) {
                    RayBridge.requestResult(id, "unsupported", null);
                } else {
                    RayBridge.requestResult(id, null, "alarm: this shell was bundled without std/alarm (the program did not import it); regenerate it with `ray bundle --android`");
                }
                return;
            }
            switch (op) {
                case "alarm_permission":
                    if (RayNotify.granted(c)) { RayBridge.requestResult(id, status(c), null); } else { RayNotify.permission(c, id); }
                    return;
                case "alarm_status":
                    RayBridge.requestResult(id, status(c), null);
                    return;
                case "alarm_schedule": {
                    String[] f = arg.split(SEP, -1);
                    schedule(c, f);
                    RayBridge.requestResult(id, f[1], null);
                    return;
                }
                case "alarm_cancel":
                    cancel(c, arg.trim());
                    RayBridge.requestResult(id, "", null);
                    return;
                case "alarm_cancel_all":
                    for (String k : pending(c)) { cancel(c, k); }
                    RayAlarmService.stopAny(c); // también la que esté sonando ahora
                    RayBridge.requestResult(id, "", null);
                    return;
                case "alarm_pending":
                    RayBridge.requestResult(id, String.join("\n", pending(c)), null);
                    return;
                default:
                    RayBridge.requestResult(id, null, "alarm: unknown op '" + op + "'");
            }
        } catch (Exception e) {
            RayBridge.requestResult(id, null, "alarm: " + e.getMessage());
        }
    }

    static SharedPreferences prefs(Context c) {
        SharedPreferences p = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        if (!migrated) {
            migrated = true;
            migrate(c, p);
        }
        return p;
    }

    static volatile boolean migrated = false;

    // Un shell de 1.27.93/1.27.94 guardaba la posposición de `id` bajo `id|snooze`. Se reconoce
    // sin ambigüedad — el id del registro (f[1]) no es la clave — y se pasa a la clave nueva con
    // su disparo: así `cancel(id)` y `schedule(id)` la alcanzan y no queda como alarma aparte.
    static void migrate(Context c, SharedPreferences p) {
        final String old = "|snooze";
        for (Map.Entry<String, ?> e : new java.util.HashMap<>(p.getAll()).entrySet()) {
            String key = e.getKey();
            if (!key.endsWith(old)) { continue; }
            try {
                String rec = String.valueOf(e.getValue());
                String[] head = rec.split("\\|", 2);
                String[] f = head[1].split(SEP, -1);
                if (!key.equals(f[1] + old)) { continue; } // un id que de verdad termina así
                AlarmManager am = (AlarmManager) c.getSystemService(Context.ALARM_SERVICE);
                am.cancel(firePending(c, key));
                p.edit().remove(key).putString(f[1] + SNOOZE, rec).apply();
                arm(c, f[1] + SNOOZE, Long.parseLong(head[0]));
            } catch (RuntimeException ignored) { // un registro ilegible se deja como está
            }
        }
    }

    static ArrayList<String> pending(Context c) {
        // Una alarma pospuesta sigue pendiente aunque solo quede su clave de posposición (id + SNOOZE).
        java.util.TreeSet<String> ids = new java.util.TreeSet<>();
        for (String k : prefs(c).getAll().keySet()) {
            ids.add(k.endsWith(SNOOZE) ? k.substring(0, k.length() - SNOOZE.length()) : k);
        }
        return new ArrayList<>(ids);
    }

    static boolean canExact(Context c) {
        AlarmManager am = (AlarmManager) c.getSystemService(Context.ALARM_SERVICE);
        return Build.VERSION.SDK_INT < 31 || am.canScheduleExactAlarms();
    }

    static String status(Context c) {
        return canExact(c) ? RayNotify.status(c) : "denied";
    }

    // El siguiente instante (ms) de `at:unix`, `daily:h:m` o `weekly:d,d:h:m` (días ISO: 1 = lunes).
    static long next(String trigger, long now) {
        String[] p = trigger.split(":", -1);
        if (p[0].equals("at")) { return Long.parseLong(p[1]) * 1000; }
        boolean weekly = p[0].equals("weekly");
        int hour = Integer.parseInt(p[weekly ? 2 : 1]);
        int minute = Integer.parseInt(p[weekly ? 3 : 2]);
        String days = weekly ? "," + p[1] + "," : null;
        for (int offset = 0; offset <= 7; offset++) {
            Calendar cal = Calendar.getInstance();
            cal.setTimeInMillis(now);
            cal.add(Calendar.DAY_OF_YEAR, offset);
            cal.set(Calendar.HOUR_OF_DAY, hour);
            cal.set(Calendar.MINUTE, minute);
            cal.set(Calendar.SECOND, 0);
            cal.set(Calendar.MILLISECOND, 0);
            if (cal.getTimeInMillis() <= now) { continue; }
            int iso = (cal.get(Calendar.DAY_OF_WEEK) + 5) % 7 + 1; // Calendar: domingo = 1 → ISO 7
            if (days == null || days.contains("," + iso + ",")) { return cal.getTimeInMillis(); }
        }
        throw new IllegalArgumentException("no next time for '" + trigger + "'");
    }

    static void schedule(Context c, String[] f) {
        if (!canExact(c)) {
            throw new IllegalStateException("exact alarms are not allowed for this app (Settings > Alarms & reminders)");
        }
        // Sin notificaciones no habría pantalla ni botones: la alarma sonaría sin forma de pararla.
        String st = RayNotify.status(c);
        if (!st.equals("granted")) {
            throw new IllegalStateException("alarms are not authorized for this app (notifications: " + st + "; call request_permission)");
        }
        String id = f[1];
        long at = next(f[0], System.currentTimeMillis());
        AlarmManager am = (AlarmManager) c.getSystemService(Context.ALARM_SERVICE);
        am.cancel(firePending(c, id + SNOOZE)); // una posposición en curso de la anterior
        prefs(c).edit().putString(id, at + "|" + String.join(SEP, f)).remove(id + SNOOZE).apply();
        arm(c, id, at);
    }

    static PendingIntent firePending(Context c, String key) {
        Intent i = new Intent(c, RayAlarmReceiver.class);
        i.setAction(ACTION_FIRE);
        i.setData(android.net.Uri.parse("rayalarm://" + android.net.Uri.encode(key))); // un PendingIntent por clave
        i.putExtra("key", key);
        return PendingIntent.getBroadcast(c, key.hashCode(), i, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    static void arm(Context c, String key, long at) {
        RayNotify.bootReceiver(c, true);
        AlarmManager am = (AlarmManager) c.getSystemService(Context.ALARM_SERVICE);
        PendingIntent show = PendingIntent.getActivity(c, 0, new Intent(c, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        am.setAlarmClock(new AlarmManager.AlarmClockInfo(at, show), firePending(c, key));
    }

    static void cancel(Context c, String id) {
        AlarmManager am = (AlarmManager) c.getSystemService(Context.ALARM_SERVICE);
        am.cancel(firePending(c, id));
        am.cancel(firePending(c, id + SNOOZE));
        prefs(c).edit().remove(id).remove(id + SNOOZE).apply();
        RayAlarmService.stopIfRinging(c, id);
        RayNotify.syncBootReceiver(c);
    }

    // Un disparo (desde el receiver; `key` = el id, o id + SNOOZE para una posposición): rearmar
    // la siguiente si repite y hacer sonar.
    static void fire(Context c, String key) {
        fire(c, key, true);
    }

    // `ring = false` (rearme tras reiniciar): la hora pasó con el teléfono apagado. Android 15 no
    // deja arrancar un servicio en primer plano desde BOOT_COMPLETED, así que no suena: se rearma
    // la siguiente y se informa como `missed`.
    static void fire(Context c, String key, boolean ring) {
        String rec = prefs(c).getString(key, null);
        if (rec == null) { return; }
        String[] f = rec.split("\\|", 2)[1].split(SEP, -1);
        if (!key.endsWith(SNOOZE) && !f[0].startsWith("at:")) {
            long at = next(f[0], System.currentTimeMillis());
            prefs(c).edit().putString(key, at + "|" + String.join(SEP, f)).apply();
            arm(c, key, at);
        } else {
            prefs(c).edit().remove(key).apply();
        }
        RayNotify.syncBootReceiver(c);
        if (!ring) {
            respond(c, f[1], "missed", f[6]);
            return;
        }
        try {
            RayAlarmService.ring(c, f);
        } catch (RuntimeException e) { // el sistema no dejó arrancar el servicio
            android.util.Log.w("ray", "alarm: could not start ringing: " + e);
            respond(c, f[1], "missed", f[6]);
        }
    }

    static String snoozeLabel(String[] f) {
        return f.length > 8 && !f[8].isEmpty() ? f[8] : "Snooze";
    }

    // El botón propio de la alarma: lo que responde ("" = no tiene) y su texto.
    static String customAction(String[] f) {
        return f.length > 9 ? f[9].trim() : "";
    }

    // ¿Abre además la app el botón propio?
    static boolean customOpens(String[] f) {
        return f.length > 11 && f[11].trim().equals("1");
    }

    static String customLabel(String[] f) {
        return f.length > 10 && !f[10].isEmpty() ? f[10] : customAction(f);
    }

    static void snooze(Context c, String[] f) {
        int minutes = 0;
        try { minutes = Integer.parseInt(f[4].trim()); } catch (NumberFormatException ignored) { }
        if (minutes <= 0) { return; }
        String key = f[1] + SNOOZE;
        long at = System.currentTimeMillis() + minutes * 60000L;
        prefs(c).edit().putString(key, at + "|" + String.join(SEP, f)).apply();
        arm(c, key, at);
    }

    // Tras reiniciar: lo vencido suena ya, lo demás se rearma.
    static void rearm(Context c) {
        if (!ENABLED) { return; }
        long now = System.currentTimeMillis();
        for (Map.Entry<String, ?> e : new java.util.HashMap<>(prefs(c).getAll()).entrySet()) {
            long at = Long.parseLong(String.valueOf(e.getValue()).split("\\|", 2)[0]);
            if (at <= now) { fire(c, e.getKey(), false); } else { arm(c, e.getKey(), at); }
        }
    }

    // Al abrir la app: repasar lo guardado, por si el aviso de arranque del sistema aún no llegó
    // (o no llegó nunca). Lo vencido hace más de un minuto se da por perdido; lo que venció hace
    // nada se deja a su disparo (o se arma para ya, si el reinicio lo desarmó); lo futuro se rearma.
    static void catchUp(Context c) {
        if (!ENABLED) { return; }
        long now = System.currentTimeMillis();
        for (Map.Entry<String, ?> e : new java.util.HashMap<>(prefs(c).getAll()).entrySet()) {
            long at = Long.parseLong(String.valueOf(e.getValue()).split("\\|", 2)[0]);
            if (at <= now - 60000) { fire(c, e.getKey(), false); } else { arm(c, e.getKey(), Math.max(at, now + 2000)); }
        }
    }

    // El reloj o la zona horaria cambiaron: una `daily`/`weekly` se armó como un instante
    // absoluto en la zona de entonces — se recalcula para que suene a su hora LOCAL.
    static void retime(Context c) {
        if (!ENABLED) { return; }
        long now = System.currentTimeMillis();
        for (Map.Entry<String, ?> e : new java.util.HashMap<>(prefs(c).getAll()).entrySet()) {
            if (e.getKey().endsWith(SNOOZE)) { continue; }
            String[] f = String.valueOf(e.getValue()).split("\\|", 2)[1].split(SEP, -1);
            if (f[0].startsWith("at:")) { continue; }
            long at = next(f[0], now);
            prefs(c).edit().putString(e.getKey(), at + "|" + String.join(SEP, f)).apply();
            arm(c, e.getKey(), at);
        }
    }

    // La respuesta del usuario → evento "alarm" (`id\taction\tdata`). Con el programa corriendo,
    // ya; si no (la alarma sonó con la app cerrada), se guarda para el siguiente arranque.
    static void respond(Context c, String id, String action, String data) {
        String tag = id + "\t" + action + "\t" + data;
        if (RayBridge.isStarted()) {
            RayBridge.pushEvent("alarm", 0, tag);
        } else {
            SharedPreferences p = c.getSharedPreferences(RESPONSES, Context.MODE_PRIVATE);
            p.edit().putString(String.format(java.util.Locale.ROOT, "%020d-%03d", System.currentTimeMillis(), p.getAll().size()), tag).apply();
        }
    }

    // Al arrancar el programa (MainActivity.onCreate, tras startOnce): las respuestas guardadas, en orden.
    static void deliverPending(Context c) {
        SharedPreferences p = c.getSharedPreferences(RESPONSES, Context.MODE_PRIVATE);
        if (p.getAll().isEmpty()) { return; }
        for (Map.Entry<String, ?> e : new TreeMap<>(p.getAll()).entrySet()) {
            RayBridge.pushEvent("alarm", 0, String.valueOf(e.getValue()));
        }
        p.edit().clear().apply();
    }
}
"#;

/// M448: la alarma vencida (un `setAlarmClock` de `RayAlarm`).
const RAY_ALARM_RECEIVER_JAVA: &str = r#"package org.raylang.shell;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

public class RayAlarmReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context c, Intent intent) {
        if (RayAlarm.ACTION_FIRE.equals(intent.getAction())) {
            String key = intent.getStringExtra("key");
            if (key != null) { RayAlarm.fire(c, key); }
        }
    }
}
"#;

/// M448: el servicio que SUENA. Primer plano (`mediaPlayback`), `MediaPlayer` en bucle con
/// `USAGE_ALARM` (el volumen de alarma: suena con el teléfono en silencio), notificación
/// `CATEGORY_ALARM` con full-screen intent y los botones; se calla al responder, al cancelar la
/// alarma o a los `max_minutes` (60 como tope).
const RAY_ALARM_SERVICE_JAVA: &str = r#"package org.raylang.shell;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.media.AudioAttributes;
import android.media.MediaPlayer;
import android.media.RingtoneManager;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;

public class RayAlarmService extends Service {
    static final String CHANNEL = "ray_alarm";
    static final int NOTIFICATION_ID = 7448;
    static String[] current = null; // la alarma que está sonando (campos de RayAlarm)
    private MediaPlayer player;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Runnable timeout = () -> finishWith("timeout");

    static void ring(Context c, String[] f) {
        Intent i = new Intent(c, RayAlarmService.class);
        i.setAction(RayAlarm.ACTION_FIRE);
        i.putExtra("rec", String.join(RayAlarm.SEP, f));
        if (Build.VERSION.SDK_INT >= 26) { c.startForegroundService(i); } else { c.startService(i); }
    }

    static void stopAny(Context c) {
        if (current != null) { c.stopService(new Intent(c, RayAlarmService.class)); }
    }

    static void stopIfRinging(Context c, String id) {
        if (current != null && current[1].equals(id)) {
            c.stopService(new Intent(c, RayAlarmService.class));
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent != null ? intent.getAction() : null;
        if (RayAlarm.ACTION_FIRE.equals(action)) {
            begin(intent.getStringExtra("rec").split(RayAlarm.SEP, -1));
        } else if (RayAlarm.ACTION_STOP.equals(action)) {
            finishWith("stop");
        } else if (RayAlarm.ACTION_SNOOZE.equals(action)) {
            finishWith("snooze");
        } else if (RayAlarm.ACTION_CUSTOM.equals(action)) {
            String own = current != null ? RayAlarm.customAction(current) : "";
            finishWith(own.isEmpty() ? "stop" : own);
        } else if (current == null) {
            stopSelf();
        }
        return START_NOT_STICKY;
    }

    private PendingIntent self(String action) {
        Intent i = new Intent(this, RayAlarmService.class);
        i.setAction(action);
        return PendingIntent.getService(this, action.hashCode(), i, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private void begin(String[] f) {
        // Otra que estuviera sonando cede: se informa como `timeout` (nadie la respondió) y su
        // pantalla se cierra; la nueva abre la suya.
        String[] old = current;
        silence();
        if (old != null && !old[1].equals(f[1])) {
            RayAlarm.respond(this, old[1], "timeout", old[6]);
            sendBroadcast(new Intent(RayAlarm.ACTION_DONE).setPackage(getPackageName()));
        }
        current = f;
        int snooze = 0;
        int max = 0;
        try { snooze = Integer.parseInt(f[4].trim()); } catch (NumberFormatException ignored) { }
        try { max = Integer.parseInt(f[7].trim()); } catch (NumberFormatException ignored) { }
        String stop = f[5].isEmpty() ? "Stop" : f[5];
        NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        Notification.Builder b;
        if (Build.VERSION.SDK_INT >= 26) {
            // Canal propio y mudo: el sonido lo pone el MediaPlayer con el volumen de alarma.
            NotificationChannel ch = new NotificationChannel(CHANNEL, "Alarms", NotificationManager.IMPORTANCE_HIGH);
            ch.setSound(null, null);
            ch.setLockscreenVisibility(Notification.VISIBILITY_PUBLIC);
            nm.createNotificationChannel(ch);
            b = new Notification.Builder(this, CHANNEL);
        } else {
            b = new Notification.Builder(this);
        }
        Intent screen = new Intent(this, RayAlarmActivity.class);
        screen.setFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_NO_USER_ACTION);
        PendingIntent full = PendingIntent.getActivity(this, 0, screen, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        android.graphics.drawable.Icon icon = android.graphics.drawable.Icon.createWithResource(this, android.R.drawable.ic_lock_idle_alarm);
        b.setContentTitle(f[2])
            .setSmallIcon(android.R.drawable.ic_lock_idle_alarm)
            .setCategory(Notification.CATEGORY_ALARM)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOngoing(true)
            .setContentIntent(full)
            .setFullScreenIntent(full, true);
        if (!RayAlarm.customAction(f).isEmpty()) {
            // Si además abre la app, el botón pasa por la pantalla de la alarma: una actividad
            // lanzada por el toque sí puede abrir otra; un servicio no (trampolín de notificación).
            PendingIntent own = self(RayAlarm.ACTION_CUSTOM);
            if (RayAlarm.customOpens(f)) {
                Intent via = new Intent(this, RayAlarmActivity.class).setAction(RayAlarm.ACTION_CUSTOM);
                via.setFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_NO_USER_ACTION);
                own = PendingIntent.getActivity(this, RayAlarm.ACTION_CUSTOM.hashCode(), via, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            }
            b.addAction(new Notification.Action.Builder(icon, RayAlarm.customLabel(f), own).build());
        }
        b.addAction(new Notification.Action.Builder(icon, stop, self(RayAlarm.ACTION_STOP)).build());
        if (snooze > 0) {
            b.addAction(new Notification.Action.Builder(icon, RayAlarm.snoozeLabel(f), self(RayAlarm.ACTION_SNOOZE)).build());
        }
        if (Build.VERSION.SDK_INT >= 34 && !nm.canUseFullScreenIntent()) {
            android.util.Log.w("ray", "alarm: full-screen alarms are not allowed for this app (Settings > Apps > Special app access > Full screen intents); it rings with a notification");
        }
        Notification n = b.build();
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(NOTIFICATION_ID, n);
        }
        play(f[3]);
        handler.postDelayed(timeout, (max > 0 ? max : 60) * 60000L);
    }

    private void play(String sound) {
        try {
            Uri uri = RayNotify.soundUri(this, sound);
            if (uri == null) { uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM); }
            if (uri == null) { uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE); }
            if (uri == null) { return; }
            player = new MediaPlayer();
            player.setAudioAttributes(new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_ALARM)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build());
            player.setDataSource(this, uri);
            player.setLooping(true);
            player.prepare();
            player.start();
        } catch (Exception e) {
            android.util.Log.w("ray", "alarm: could not play the sound: " + e);
        }
    }

    private void silence() {
        handler.removeCallbacks(timeout);
        if (player != null) {
            try { player.stop(); } catch (IllegalStateException ignored) { }
            player.release();
            player = null;
        }
    }

    private void finishWith(String action) {
        String[] f = current;
        silence();
        current = null;
        if (f != null) {
            if (action.equals("snooze")) { RayAlarm.snooze(this, f); }
            RayAlarm.respond(this, f[1], action, f[6]);
        }
        stopForeground(Service.STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    @Override
    public void onDestroy() {
        silence();
        current = null;
        sendBroadcast(new Intent(RayAlarm.ACTION_DONE).setPackage(getPackageName()));
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
"#;

/// M448: la pantalla de la alarma, sobre el bloqueo (full-screen intent de `RayAlarmService`):
/// el título y los botones; se cierra sola cuando la alarma deja de sonar.
const RAY_ALARM_ACTIVITY_JAVA: &str = r#"package org.raylang.shell;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Build;
import android.os.Bundle;
import android.view.Gravity;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

public class RayAlarmActivity extends Activity {
    private BroadcastReceiver done;

    @Override
    @SuppressWarnings("deprecation")
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (Build.VERSION.SDK_INT >= 27) {
            setShowWhenLocked(true);
            setTurnScreenOn(true);
        } else {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED | WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON);
        }
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        String[] f = RayAlarmService.current;
        if (f == null) { // la alarma ya no suena (respondida desde la notificación)
            finish();
            return;
        }
        if (RayAlarm.ACTION_CUSTOM.equals(getIntent().getAction())) { // el botón propio de la notificación
            answerOwn(f);
            return;
        }
        int snooze = 0;
        try { snooze = Integer.parseInt(f[4].trim()); } catch (NumberFormatException ignored) { }
        float d = getResources().getDisplayMetrics().density;
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setGravity(Gravity.CENTER);
        box.setPadding((int) (32 * d), (int) (48 * d), (int) (32 * d), (int) (48 * d));
        TextView title = new TextView(this);
        title.setText(f[2]);
        title.setTextSize(28);
        title.setGravity(Gravity.CENTER);
        box.addView(title, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1));
        if (!RayAlarm.customAction(f).isEmpty()) {
            Button own = new Button(this);
            own.setText(RayAlarm.customLabel(f));
            own.setTextSize(20);
            own.setAllCaps(false);
            own.setOnClickListener(v -> answerOwn(f));
            LinearLayout.LayoutParams lp0 = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, (int) (64 * d));
            lp0.topMargin = (int) (12 * d);
            box.addView(own, lp0);
        }
        Button stop = new Button(this);
        stop.setText(f[5].isEmpty() ? "Stop" : f[5]);
        stop.setTextSize(20);
        stop.setAllCaps(false);
        stop.setOnClickListener(v -> answer(RayAlarm.ACTION_STOP));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, (int) (64 * d));
        lp.topMargin = (int) (12 * d);
        box.addView(stop, lp);
        if (snooze > 0) {
            Button later = new Button(this);
            later.setText(RayAlarm.snoozeLabel(f) + " (" + snooze + " min)");
            later.setTextSize(18);
            later.setAllCaps(false);
            later.setOnClickListener(v -> answer(RayAlarm.ACTION_SNOOZE));
            LinearLayout.LayoutParams lp2 = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, (int) (56 * d));
            lp2.topMargin = (int) (12 * d);
            box.addView(later, lp2);
        }
        setContentView(box);
        done = new BroadcastReceiver() {
            @Override
            public void onReceive(Context c, Intent i) { finish(); }
        };
        IntentFilter filter = new IntentFilter(RayAlarm.ACTION_DONE);
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(done, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(done, filter);
        }
    }

    private void answer(String action) {
        startService(new Intent(this, RayAlarmService.class).setAction(action));
        finish();
    }

    // El botón propio: responde y, si la alarma lo pide, abre la app.
    private void answerOwn(String[] f) {
        startService(new Intent(this, RayAlarmService.class).setAction(RayAlarm.ACTION_CUSTOM));
        if (RayAlarm.customOpens(f)) {
            // La actividad de la app que ya exista vuelve al frente tal cual (SINGLE_TOP): una
            // nueva recargaría la página y el programa perdería su pantalla.
            Intent main = new Intent(this, MainActivity.class);
            main.setFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            startActivity(main);
        }
        finish();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        recreate(); // otra alarma tomó el relevo: su título y sus botones
    }

    @Override
    protected void onDestroy() {
        if (done != null) { unregisterReceiver(done); }
        super.onDestroy();
    }
}
"#;

/// M442: el receiver de las notificaciones programadas (alarma vencida) y del reinicio.
const RAY_NOTIFY_RECEIVER_JAVA: &str = r#"package org.raylang.shell;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

public class RayNotifyReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context c, Intent intent) {
        String action = intent.getAction();
        if (Intent.ACTION_BOOT_COMPLETED.equals(action)) {
            RayNotify.rearm(c);
            RayAlarm.rearm(c); // M448: las alarmas de std/alarm
        } else if (Intent.ACTION_TIMEZONE_CHANGED.equals(action) || Intent.ACTION_TIME_CHANGED.equals(action)) {
            RayAlarm.retime(c); // M448: las diarias/semanales siguen la hora local
        } else if (RayNotify.ACTION_FIRE.equals(action)) {
            String id = intent.getStringExtra("id");
            if (id != null) { RayNotify.fire(c, id); }
        }
    }
}
"#;

/// M322: `ray://app/…` servido desde el programa. Chromium (el WebView) no permite `fetch()`/XHR
/// hacia un esquema propio ni le da un origen con localStorage, así que la página se carga por
/// el ALIAS `https://app.ray.invalid/…` (`.invalid` jamás resuelve: si el intercept faltara, no
/// hay sitio real detrás) y `shouldInterceptRequest` atiende las dos formas con el mismo
/// resolver que los shells de escritorio (montajes, Range, MIME). `If-None-Match` no se reenvía:
/// `WebResourceResponse` no admite un 304, así que cada petición se sirve completa.
const RAY_SCHEME_JAVA: &str = r#"package org.raylang.shell;

import android.net.Uri;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import java.io.InputStream;
import java.util.HashMap;
import java.util.Map;

final class RayScheme {
    static final String ALIAS_HOST = "app.ray.invalid";
    static final String ALIAS = "https://" + ALIAS_HOST;

    /** ray://app/x → https://app.ray.invalid/x; cualquier otra URL se devuelve tal cual. */
    static String alias(String url) {
        return url.startsWith("ray://app") ? ALIAS + url.substring("ray://app".length()) : url;
    }

    static WebResourceResponse intercept(WebResourceRequest req) {
        Uri u = req.getUrl();
        String scheme = u.getScheme();
        String host = u.getHost();
        boolean own = ("ray".equals(scheme) && "app".equals(host))
            || ("https".equals(scheme) && ALIAS_HOST.equals(host));
        if (!own) {
            return null;
        }
        String path = u.getEncodedPath();
        String url = "ray://app" + (path == null ? "" : path);
        String method = req.getMethod();
        Map<String, String> in = req.getRequestHeaders();
        String range = in == null ? null : in.get("Range");
        long handle = RayBridge.schemeOpen(url, method == null ? "GET" : method, range, null);
        if (handle == 0) {
            return null;
        }
        int status = RayBridge.schemeStatus(handle);
        String mime = "application/octet-stream";
        String encoding = null;
        Map<String, String> headers = new HashMap<>();
        String raw = RayBridge.schemeHeaders(handle);
        if (raw != null) {
            for (String line : raw.split("\n")) {
                int i = line.indexOf(": ");
                if (i < 0) {
                    continue;
                }
                String k = line.substring(0, i);
                String val = line.substring(i + 2);
                if (k.equalsIgnoreCase("Content-Type")) {
                    int semi = val.indexOf(';');
                    mime = (semi < 0 ? val : val.substring(0, semi)).trim();
                    int cs = val.toLowerCase().indexOf("charset=");
                    if (cs >= 0) {
                        encoding = val.substring(cs + "charset=".length()).trim();
                    }
                } else {
                    headers.put(k, val);
                }
            }
        }
        WebResourceResponse r = new WebResourceResponse(mime, encoding, new Body(handle));
        r.setStatusCodeAndReasonPhrase(status, reason(status));
        r.setResponseHeaders(headers);
        return r;
    }

    static String reason(int status) {
        switch (status) {
            case 200: return "OK";
            case 206: return "Partial Content";
            case 403: return "Forbidden";
            case 404: return "Not Found";
            case 405: return "Method Not Allowed";
            case 416: return "Range Not Satisfiable";
            default: return "Status " + status;
        }
    }

    /** El cuerpo, trozo a trozo desde el programa; cerrar libera el handle (también a medias). */
    static final class Body extends InputStream {
        private long handle;
        private byte[] chunk = null;
        private int pos = 0;

        Body(long handle) {
            this.handle = handle;
        }

        @Override
        public int read() {
            byte[] one = new byte[1];
            int n = read(one, 0, 1);
            return n <= 0 ? -1 : (one[0] & 0xff);
        }

        @Override
        public int read(byte[] b, int off, int len) {
            if (len == 0) {
                return 0;
            }
            if (chunk == null || pos >= chunk.length) {
                if (handle == 0) {
                    return -1;
                }
                chunk = RayBridge.schemeRead(handle);
                pos = 0;
                if (chunk == null || chunk.length == 0) {
                    close();
                    return -1;
                }
            }
            int n = Math.min(len, chunk.length - pos);
            System.arraycopy(chunk, pos, b, off, n);
            pos += n;
            return n;
        }

        @Override
        public void close() {
            if (handle != 0) {
                RayBridge.schemeClose(handle);
                handle = 0;
            }
        }
    }
}
"#;

/// build.gradle de la app: AGP pinneado, SIN externalNativeBuild (el .so viene hecho).
/// M160: firma de release CONDICIONAL a `keystore.properties` en la raíz del proyecto — cero
/// secretos en ray.toml ni en este archivo; sin el properties, el bloque no aplica y el debug
/// keystore de Gradle sigue mandando. `rootProject.file(...)` resuelve `storeFile` relativo a
/// la raíz (donde el README manda crear ambos; el bundle los preserva al regenerar).
fn app_build_gradle(app_id: &str, version: &str, build: u32, abis: &str, material: bool) -> String {
    // ray-elements #519: `[android] material` — la librería y, para que no pese 3,6 MB de más,
    // R8 en el build de release (con las reglas que conservan el shell, `proguard-rules.pro`).
    let (shrink, material_dep) = if material {
        (
            "\n            minifyEnabled true\n            shrinkResources true\n            proguardFiles getDefaultProguardFile('proguard-android-optimize.txt'), 'proguard-rules.pro'",
            "\n    // [android] material = true: los controles nativos de Material 3 (ui.tab_bar).\n    implementation 'com.google.android.material:material:1.12.0'",
        )
    } else {
        ("", "")
    };
    format!(
        r#"plugins {{
    id 'com.android.application' version '9.0.0' // compatible con Gradle 9.x (AGP 8.x usa una API interna retirada en 9.6)
}}

def keystorePropsFile = rootProject.file('keystore.properties')
def keystoreProps = new Properties()
if (keystorePropsFile.exists()) {{
    keystorePropsFile.withInputStream {{ keystoreProps.load(it) }}
}}

android {{
    namespace 'org.raylang.shell'
    compileSdk 35

    defaultConfig {{
        applicationId "{app_id}"
        minSdk 24
        targetSdk 35
        versionCode {build}
        versionName "{version}"
        ndk {{
            abiFilters {abis}
        }}
    }}

    signingConfigs {{
        if (keystorePropsFile.exists()) {{
            release {{
                storeFile rootProject.file(keystoreProps['storeFile'])
                storePassword keystoreProps['storePassword']
                keyAlias keystoreProps['keyAlias']
                keyPassword keystoreProps['keyPassword']
            }}
        }}
    }}

    buildTypes {{
        release {{{shrink}
            if (keystorePropsFile.exists()) {{
                signingConfig signingConfigs.release
            }}
        }}
    }}

    compileOptions {{
        sourceCompatibility JavaVersion.VERSION_17
        targetCompatibility JavaVersion.VERSION_17
    }}
}}

dependencies {{
    // WebViewCompat.addDocumentStartJavaScript (el shim window.ray antes de la página).
    implementation 'androidx.webkit:webkit:1.12.1'{material_dep}
}}
"#
    )
}

/// ray-sublime #454: la etiqueta visible de la app (`[app] display_name`) sobre un proyecto ya
/// escrito por [`write_project`], que la deja en el nombre.
pub fn write_label(dir: &Path, label: &str) -> Result<(), String> {
    let p = dir.join("app/src/main/res/values/strings.xml");
    std::fs::write(&p, strings_xml(label)).map_err(|e| format!("{}: {e}", p.display()))
}

/// El texto de un `<string>` de recursos de Android: escapes de XML y los propios de aapt2
/// (`'`, `"`, `\\`, y un `@`/`?` inicial, que serían una referencia).
fn android_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for (i, c) in text.chars().enumerate() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '@' | '?' if i == 0 => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn strings_xml(name: &str) -> String {
    let name = android_string(name);
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n  <string name=\"app_name\">{name}</string>\n</resources>\n"
    )
}

fn settings_gradle(name: &str) -> String {
    // El bloque pluginManagement debe ser LO PRIMERO del script (regla de Gradle).
    format!("{SETTINGS_GRADLE}rootProject.name = \"{name}\"\n")
}

const README: &str = r#"# App Android generada por `ray bundle --android`

- `app/src/main/jniLibs/<abi>/libray_app.so` es el programa raylang compilado como cdylib;
  para regenerarlo tras cambiar el programa: `ray bundle --android` de nuevo
  (`--android-abi arm64|x86_64|all` construye solo un ABI; el otro `.so` se conserva).
- Compilar el APK (Gradle del sistema + JDK 17+; `gradle wrapper` si quieres pinnear):
  `gradle assembleDebug` → `app/build/outputs/apk/debug/app-debug.apk`.
- Emulador/dispositivo: `adb install -r app/build/outputs/apk/debug/app-debug.apk` y lanza la
  app (o `adb shell am start -n <applicationId>/org.raylang.shell.MainActivity`). OJO: un APK
  solo-arm64 no instala en un emulador x86_64 (INSTALL_FAILED_NO_MATCHING_ABIS) — usa
  `--android-abi all`.
- stdout/stderr del programa van a **logcat** con tag `ray`: `adb logcat -s ray`.
- El puente IPC funciona igual que en escritorio/iOS: `window.ray.send(text)` llega
  como evento `"message"` (window 0). Los eventos `lifecycle` llegan en onPause/onResume.
- `ray://app/…`: `ui.open` con una URL `ray://app/…` la sirve desde el programa
  (`ui.mount_embed`/`mount_dir`/`mount_bytes`), sin puerto. El WebView la carga por el alias
  `https://app.ray.invalid/…` (Chromium no admite `fetch()` hacia un esquema propio); las
  rutas relativas y `fetch("/api/x")` de la página funcionan igual, y un enlace absoluto
  `ray://app/…` se reescribe al alias al navegar.
- `std/fs`/`std/kv`: escribe en el directorio privado de la app (el cwd no es tuyo); las
  rutas externas están restringidas (scoped storage) — también para `fs.watch`.
- Firma: el debug keystore de Gradle basta para instalar. **Release**: crea un
  keystore y un `keystore.properties` en ESTA raíz del proyecto —
  `keytool -genkeypair -v -keystore release.jks -alias app -keyalg RSA -keysize 2048 -validity 10000`
  y luego:

  ```
  storeFile=release.jks
  storePassword=...
  keyAlias=app
  keyPassword=...
  ```

  Con eso, `gradle assembleRelease` → `app/build/outputs/apk/release/app-release.apk`
  firmado. Ambos archivos se PRESERVAN al regenerar con `ray bundle --android`
  (`keystore.properties` y los `*.jks`/`*.keystore` de la raíz); no los subas al VCS.
- Icono: `ray bundle --android --icon icon.png` genera los `mipmap-*/ic_launcher.png`
  multi-densidad (necesita `sips`, macOS). Es el icono legacy: en Android 8+ el sistema lo
  enmascara a círculo (el adaptive icon con capas queda para v2).
"#;

/// Genera el árbol del proyecto en `dir` (ya creado). Los `.so` los copia el llamador a
/// `app/src/main/jniLibs/<abi>/`; `local.properties` lo escribe el llamador SOLO si no existe.
/// M160: `icon` = true SOLO si el llamador ya generó los PNG (los copia él a `mipmap-*/`).
#[cfg(test)]
mod devtools_tests {
    /// M231: `--devtools` deja `setWebContentsDebuggingEnabled(true)`; sin el flag, nada.
    #[test]
    fn devtools_flag_toggles_remote_debugging_in_the_shell() {
        let base = std::env::temp_dir().join(format!("ray_android_devtools_{}", std::process::id()));
        for (devtools, want) in [(true, true), (false, false)] {
            let _ = std::fs::remove_dir_all(&base);
            super::write_project(&base, "App", "org.example.app", "1.0.0", 1, "arm64-v8a", false, devtools, false, None, false, false, false, false, false, None).unwrap();
            let src = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/MainActivity.java")).unwrap();
            assert_eq!(src.contains("setWebContentsDebuggingEnabled(true)"), want, "devtools={devtools}");
            assert!(!src.contains("/*RAY_DEVTOOLS*/"), "el marcador no queda en el proyecto");
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

pub fn write_project(
    dir: &Path,
    name: &str,
    app_id: &str,
    version: &str,
    // M458 (pepa #412): `[app] build` → `versionCode` (Play exige uno mayor en cada subida).
    build: u32,
    abis: &str,
    icon: bool,
    devtools: bool,
    background_audio: bool,
    url_scheme: Option<&str>,
    exact_alarms: bool,
    alarm: bool,
    // M465: `[android] record_audio` → RECORD_AUDIO en el manifest (audio.open_input).
    record_audio: bool,
    // ray-giftcard #557: `[android] camera` → CAMERA en el manifest (getUserMedia en la página).
    camera: bool,
    // ray-elements #519: `[android] material` → Material Components y `RayTabs` (ui.tab_bar).
    material: bool,
    // pepa #525: `[app] accent` y `accent_dark` → el color con el que nace la pestaña elegida.
    accent: Option<(&str, Option<&str>)>,
) -> Result<(), String> {
    let write = |rel: &str, content: &str| -> Result<(), String> {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, content).map_err(|e| format!("{}: {e}", p.display()))
    };
    write("settings.gradle", &settings_gradle(name))?;
    write("gradle.properties", GRADLE_PROPERTIES)?;
    write("app/build.gradle", &app_build_gradle(app_id, version, build, abis, material))?;
    // Regenerar sin el opt-in no debe dejar atrás la clase que ya no compila.
    let _ = std::fs::remove_file(dir.join("app/src/main/java/org/raylang/shell/RayTabs.java"));
    let _ = std::fs::remove_file(dir.join("app/proguard-rules.pro"));
    let _ = std::fs::remove_file(dir.join("app/src/main/res/raw/ray_keep.xml"));
    if material {
        write("app/src/main/res/raw/ray_keep.xml", RESOURCES_KEEP_XML)?;
        let color = |hex: Option<&str>| hex.map_or("null".to_string(), |h| format!("Integer.valueOf(0xff{})", &h[1..]));
        let tabs = RAY_TABS_JAVA
            .replace("/*RAY_ACCENT_LIGHT*/null", &color(accent.map(|a| a.0)))
            .replace("/*RAY_ACCENT_DARK*/null", &color(accent.and_then(|a| a.1)));
        write("app/src/main/java/org/raylang/shell/RayTabs.java", &tabs)?;
        write("app/proguard-rules.pro", PROGUARD_RULES)?;
    }
    // Con Material el shell declara la capacidad 2 (barra de pestañas) y atiende sus peticiones.
    let (tabs_caps, tabs_request, tabs_restore) = if material {
        ("capabilities(959); // ray://app (1) + pestañas (2) + menú contextual (4) + diálogos (8) + compartir (16) + navegación (32) + acento (128) + portapapeles (256) + autenticar al dueño (512)", "if (op.startsWith(\"tab_bar\") || op.equals(\"accent\")) { RayTabs.apply(Long.parseLong(id), op, arg); return; } // #519, pepa #525", "RayTabs.restore(); // #519: la barra que había")
    } else {
        ("capabilities(957); // ray://app (1) + menú contextual (4) + diálogos (8) + compartir (16) + navegación (32) + acento (128) + portapapeles (256) + autenticar al dueño (512)", "if (op.equals(\"accent\")) { requestResult(Long.parseLong(id), \"\", null); return; } // pepa #525: sin barra de pestañas no hay nada que teñir", "")
    };
    write("app/src/main/AndroidManifest.xml", &android_manifest(icon, background_audio, url_scheme, exact_alarms, alarm, record_audio, camera))?;
    write("app/src/main/res/xml/network_security_config.xml", NETWORK_SECURITY_XML)?;
    write("app/src/main/res/values/strings.xml", &strings_xml(name))?;
    write("app/src/main/res/values/styles.xml", STYLES_XML)?;
    write("app/src/main/res/values-night/styles.xml", STYLES_NIGHT_XML)?;
    // M231: `--devtools` → depuración remota desde chrome://inspect (Chrome del escritorio).
    let devtools_line = if devtools { "WebView.setWebContentsDebuggingEnabled(true); // ray bundle --devtools" } else { "" };
    // M324 (ray808 #18): el flag de audio en segundo plano va como constante de la clase.
    let bg = if background_audio { "true" } else { "false" };
    // M330 D5: el shell de desarrollo entrega a la librería las URLs de su esquema (el QR).
    // (M442: `onNewIntent` existe siempre —las notificaciones pulsadas llegan por ahí— y el shell de
    // desarrollo solo añade su llamada dentro.)
    let (dev_oncreate, dev_newintent, dev_method, dev_native) = match url_scheme {
        Some(scheme) => (
            format!("rayDevLink(getIntent()); // Enlace recibido al arrancar ({scheme}://…)"),
            "rayDevLink(intent); // La app ya abierta recibe un enlace (QR escaneado con la cámara del sistema)".to_string(),
            format!(
                "private static void rayDevLink(Intent intent) {{\n        android.net.Uri data = intent != null ? intent.getData() : null;\n        if (data != null && \"{scheme}\".equals(data.getScheme())) {{\n            RayBridge.devLink(data.toString());\n        }}\n    }}"
            ),
            "public static native void devLink(String url); // Solo la librería de desarrollo lo define".to_string(),
        ),
        None => (String::new(), String::new(), String::new(), String::new()),
    };
    let main = MAIN_ACTIVITY_JAVA
        .replace("/*RAY_DEVTOOLS*/", devtools_line)
        .replace("/*RAY_BACKGROUND_AUDIO*/false", bg)
        .replace("/*RAY_DEV_LINK_ONCREATE*/", &dev_oncreate)
        .replace("/*RAY_DEV_LINK_NEWINTENT*/", &dev_newintent)
        .replace("/*RAY_DEV_LINK_METHOD*/", &dev_method)
        .replace("/*RAY_TABS_RESTORE*/", tabs_restore);
    write("app/src/main/java/org/raylang/shell/MainActivity.java", &main)?;
    // M325 (findings #99): siempre — MainActivity la referencia (tras la constante) y sin la clase
    // `gradle assembleDebug` fallaba con «cannot find symbol: variable RayPlaybackService».
    write("app/src/main/java/org/raylang/shell/RayPlaybackService.java", RAY_PLAYBACK_SERVICE_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayBridge.java", &RAY_BRIDGE_JAVA.replace("/*RAY_DEV_NATIVE*/", &dev_native).replace("/*RAY_CAPABILITIES*/", tabs_caps).replace("/*RAY_TABS_REQUEST*/", tabs_request))?;
    write("app/src/main/java/org/raylang/shell/RayScheme.java", RAY_SCHEME_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayMedia.java", RAY_MEDIA_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayMidi.java", RAY_MIDI_JAVA)?;
    // ray-elements #519: iconos y menú contextual nativos — siempre (framework, sin Material).
    write("app/src/main/java/org/raylang/shell/RayIcons.java", RAY_ICONS_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayMenu.java", RAY_MENU_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayDialog.java", RAY_DIALOG_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayShare.java", RAY_SHARE_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayAuth.java", RAY_AUTH_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayNav.java", RAY_NAV_JAVA)?;
    // M442 (IDEAS §121): std/notify — siempre (MainActivity y RayBridge las referencian); la
    // constante decide las alarmas exactas.
    let exact = if exact_alarms { "true" } else { "false" };
    write("app/src/main/java/org/raylang/shell/RayNotify.java", &RAY_NOTIFY_JAVA.replace("/*RAY_EXACT_ALARMS*/false", exact))?;
    write("app/src/main/java/org/raylang/shell/RayNotifyReceiver.java", RAY_NOTIFY_RECEIVER_JAVA)?;
    // M448 (IDEAS §122): std/alarm — las clases siempre (RayBridge/MainActivity las referencian);
    // la constante y el manifiesto solo las activan si el programa importa std/alarm.
    write("app/src/main/java/org/raylang/shell/RayAlarm.java", &RAY_ALARM_JAVA.replace("/*RAY_ALARM*/false", if alarm { "true" } else { "false" }))?;
    write("app/src/main/java/org/raylang/shell/RayAlarmReceiver.java", RAY_ALARM_RECEIVER_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayAlarmService.java", RAY_ALARM_SERVICE_JAVA)?;
    write("app/src/main/java/org/raylang/shell/RayAlarmActivity.java", RAY_ALARM_ACTIVITY_JAVA)?;
    write("README.md", README)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Revisión de 1.27.109: `[app] display_name` es texto libre y va a strings.xml.
    #[test]
    fn the_app_label_is_escaped_for_android_resources() {
        assert_eq!(super::android_string("Tom & Jerry's <Notes>"), "Tom &amp; Jerry\\'s &lt;Notes&gt;");
        assert_eq!(super::android_string("@home"), "\\@home");
        assert!(super::strings_xml("A & B").contains("<string name=\"app_name\">A &amp; B</string>"));
    }

    use super::*;

    #[test]
    fn the_templates_carry_the_load_bearing_pieces() {
        // Los invariantes del contrato: loadLibrary del nombre FIJO, los natives que casan
        // con los símbolos JNI emitidos, el shim M152, y el cleartext ACOTADO al loopback.
        // M382: el selector de archivos del sistema (onPick → MainActivity.rayPick → pickResult).
        assert!(RAY_BRIDGE_JAVA.contains("public static native void pickResult(long id, String paths, String err)"));
        assert!(RAY_BRIDGE_JAVA.contains("public static void onPick(String spec)"));
        assert!(MAIN_ACTIVITY_JAVA.contains("Intent.ACTION_OPEN_DOCUMENT") && MAIN_ACTIVITY_JAVA.contains("requestCode == RAY_PICK"));
        assert!(RAY_BRIDGE_JAVA.contains("System.loadLibrary(\"ray_app\")"));
        assert!(RAY_BRIDGE_JAVA.contains("public static native int start()"));
        assert!(RAY_BRIDGE_JAVA
            .contains("public static native void pushEvent(String kind, long window, String tag)"));
        assert!(MAIN_ACTIVITY_JAVA.contains("window.ray={send:function(t){q(e(t))}"));
        assert!(MAIN_ACTIVITY_JAVA.contains("Os.setenv(\"RAY_DEV_APP_NAME\", getApplicationInfo().loadLabel(getPackageManager()).toString(), true)"), "M343: the app label reaches the dev library");
        assert!(MAIN_ACTIVITY_JAVA.contains("request:function(t)"), "M157: request in the shim");
        // M323 (ray808 #12): el shim como script de inicio de documento, con fallback a onPageStarted.
        assert!(MAIN_ACTIVITY_JAVA.contains("WebViewCompat.addDocumentStartJavaScript(web, RAY_SHIM, Collections.singleton(\"*\"))"));
        assert!(MAIN_ACTIVITY_JAVA.contains("if (!shimInjected) {\n                    v.evaluateJavascript(RAY_SHIM, null);"));
        assert!(app_build_gradle("org.raylang.demo", "1.0.0", 1, "'arm64-v8a'", false).contains("implementation 'androidx.webkit:webkit:1.12.1'"));
        assert!(android_manifest(false, false, None, false, false, false, false)
            .contains("android:networkSecurityConfig=\"@xml/network_security_config\""));
        assert!(NETWORK_SECURITY_XML.contains("127.0.0.1"));
        assert!(!android_manifest(false, false, None, false, false, false, false).contains("usesCleartextTraffic"));
        let gradle = app_build_gradle("org.raylang.demo", "1.0.0", 1, "'arm64-v8a'", false);
        assert!(gradle.contains("namespace 'org.raylang.shell'"), "{gradle}");
        assert!(gradle.contains("applicationId \"org.raylang.demo\""), "{gradle}");
        assert!(gradle.contains("abiFilters 'arm64-v8a'"), "{gradle}");
        assert!(!gradle.contains("externalNativeBuild"), "todo lo nativo va dentro del .so");
    }

    /// M322: el shell intercepta `ray://app/…` y su alias https con los natives del esquema, y
    /// `onOpen` navega por el alias (fetch()/origen válidos en Chromium).
    #[test]
    fn the_shell_serves_the_ray_scheme_from_the_program() {
        for native in [
            "public static native long schemeOpen(String url, String method, String range, String ifNoneMatch)",
            "public static native int schemeStatus(long handle)",
            "public static native String schemeHeaders(long handle)",
            "public static native byte[] schemeRead(long handle)",
            "public static native void schemeClose(long handle)",
        ] {
            assert!(RAY_BRIDGE_JAVA.contains(native), "{native}");
        }
        assert!(RAY_BRIDGE_JAVA.contains("String target = RayScheme.alias(url);"));
        assert!(RAY_BRIDGE_JAVA.contains("/*RAY_CAPABILITIES*/\n            start();"));
        assert!(RAY_BRIDGE_JAVA.contains("public static native void capabilities(int caps)"));
        // ray-remote #522: el shell atiende el portapapeles.
        assert!(RAY_BRIDGE_JAVA.contains("if (op.startsWith(\"clipboard_\")) {") && RAY_BRIDGE_JAVA.contains("cm.setPrimaryClip("));
        assert!(MAIN_ACTIVITY_JAVA.contains("public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest req)"));
        assert!(MAIN_ACTIVITY_JAVA.contains("return RayScheme.intercept(req);"));
        assert!(RAY_SCHEME_JAVA.contains("static final String ALIAS_HOST = \"app.ray.invalid\";"));
        assert!(RAY_SCHEME_JAVA.contains("(\"ray\".equals(scheme) && \"app\".equals(host))"));
        // If-None-Match nunca viaja: WebResourceResponse no admite 304.
        assert!(RAY_SCHEME_JAVA.contains("RayBridge.schemeOpen(url, method == null ? \"GET\" : method, range, null)"));
        assert!(!android_manifest(false, false, None, false, false, false, false).contains("app.ray.invalid"), "the alias needs no manifest entry");
    }

    #[test]
    fn the_manifest_only_declares_the_icon_when_the_mipmaps_exist() {
        // M160: el atributo sin los PNG rompe aapt — solo con icon=true.
        assert!(android_manifest(true, false, None, false, false, false, false).contains("android:icon=\"@mipmap/ic_launcher\""));
        assert!(!android_manifest(false, false, None, false, false, false, false).contains("android:icon"));
    }

    /// M334: con targetSdk 35 Android dibuja de borde a borde; el shell reserva las barras del
    /// sistema, el recorte de la cámara y el teclado como relleno de un FrameLayout alrededor del
    /// WebView (si no, la página queda bajo la barra de estado y el teclado tapa los campos).
    #[test]
    fn the_shell_pads_the_webview_with_the_system_insets() {
        assert!(MAIN_ACTIVITY_JAVA.contains("setContentView(frame);"));
        assert!(!MAIN_ACTIVITY_JAVA.contains("setContentView(web);"));
        for kind in ["systemBars()", "displayCutout()", "ime()"] {
            assert!(MAIN_ACTIVITY_JAVA.contains(&format!("WindowInsets.Type.{kind}")), "{kind}");
        }
        assert!(MAIN_ACTIVITY_JAVA.contains("Build.VERSION.SDK_INT >= 30"), "la API de insets es de la 30");
    }

    /// rayplay #177: el tema sigue al sistema (claro/oscuro) y la Activity no se recrea al
    /// cambiar el modo; en API 29–32 el WebView recibe force dark «solo tema web».
    #[test]
    fn the_shell_theme_follows_the_system_dark_mode() {
        let manifest = android_manifest(false, false, None, false, false, false, false);
        assert!(manifest.contains("android:theme=\"@style/RayTheme\""));
        assert!(!manifest.contains("Theme.Material.Light.NoActionBar"), "el tema claro fijo era la causa de #177");
        assert!(manifest.contains("|uiMode\""), "sin uiMode en configChanges el cambio de modo recrea la Activity y recarga la página");
        assert!(STYLES_XML.contains("Theme.Material.Light.NoActionBar"));
        assert!(STYLES_NIGHT_XML.contains("Theme.Material.NoActionBar"));
        assert!(!STYLES_NIGHT_XML.contains("Theme.Material.Light"));
        assert!(MAIN_ACTIVITY_JAVA.contains("rayApplyTheme(getResources().getConfiguration());"));
        // rayplay #181: iconos de las barras del sistema según el modo, al arrancar y al cambiar.
        assert!(STYLES_XML.contains("android:windowLightStatusBar\">true"));
        assert!(STYLES_NIGHT_XML.contains("android:windowLightStatusBar\">false"));
        assert!(MAIN_ACTIVITY_JAVA.contains("APPEARANCE_LIGHT_STATUS_BARS"));
        assert!(MAIN_ACTIVITY_JAVA.contains("SYSTEM_UI_FLAG_LIGHT_STATUS_BAR"), "API 24–29");
        assert!(MAIN_ACTIVITY_JAVA.contains("rayApplyTheme(newConfig);"));
        assert!(MAIN_ACTIVITY_JAVA.contains("public void onConfigurationChanged(Configuration newConfig)"));
        assert!(MAIN_ACTIVITY_JAVA.contains("DARK_STRATEGY_WEB_THEME_DARKENING_ONLY"));
        assert!(MAIN_ACTIVITY_JAVA.contains("SDK_INT >= 33) { return; }"), "desde la 33 manda isLightTheme del tema");
    }

    /// M404 (rayplay #170): el shell trae `RayMedia.java` (MediaSession + notificación MediaStyle)
    /// y `RayBridge.onMedia`, el camino por el que `std/media` entra al shell.
    #[test]
    fn the_shell_ships_the_media_session_bridge() {
        assert!(RAY_BRIDGE_JAVA.contains("public static void onMedia(String op, String arg)"));
        // rayreq #263: `ui.open_url` entra al shell por `onOpenUrl` (Intent ACTION_VIEW).
        assert!(RAY_BRIDGE_JAVA.contains("public static void onOpenUrl(String url)"));
        // M445 (pepa #331): `ui.haptic` entra por `onHaptic` (HapticFeedbackConstants sobre la vista).
        assert!(RAY_BRIDGE_JAVA.contains("public static void onHaptic(String kind)"));
        assert!(RAY_BRIDGE_JAVA.contains("v.performHapticFeedback(c)"));
        assert!(RAY_BRIDGE_JAVA.contains("RayMedia.apply(op, arg)"));
        assert!(RAY_MEDIA_JAVA.contains("new MediaSession(c, \"ray\")"));
        assert!(RAY_MEDIA_JAVA.contains("Notification.MediaStyle().setMediaSession"));
        for tag in ["\"play\"", "\"pause\"", "\"next\"", "\"previous\"", "\"stop\"", "\"seek:\" + pos"] {
            assert!(RAY_MEDIA_JAVA.contains(&format!("RayBridge.pushEvent(\"media\", 0, {tag})")) || RAY_MEDIA_JAVA.contains(tag), "{tag}");
        }
        for op in ["media_controls", "media_now_playing", "media_clear"] {
            assert!(RAY_MEDIA_JAVA.contains(&format!("case \"{op}\"")), "{op}");
        }
    }

    /// M467: el shell trae `RayMidi.java` y `RayBridge.onRequest` le pasa las peticiones `midi_*`.
    #[test]
    fn the_shell_carries_the_midi_bridge() {
        assert!(RAY_BRIDGE_JAVA.contains("RayMidi.apply(c, Long.parseLong(id), op, arg);"));
        for op in ["midi_list", "midi_open_in", "midi_open_out", "midi_watch", "midi_read", "midi_send", "midi_close"] {
            assert!(RAY_MIDI_JAVA.contains(&format!("case \"{op}\"")), "{op}");
        }
    }

    /// M465: `[android] record_audio` declara el permiso de micrófono, y solo entonces; el shell
    /// lo pide en tiempo de ejecución y distingue «no declarado» de «denegado».
    #[test]
    fn record_audio_declares_the_microphone_permission_only_when_asked() {
        assert!(android_manifest(false, false, None, false, false, true, false).contains("android.permission.RECORD_AUDIO"));
        assert!(!android_manifest(false, false, None, false, false, false, false).contains("RECORD_AUDIO"));
        assert!(RAY_NOTIFY_JAVA.contains("case \"audio_permission\""));
        assert!(RAY_NOTIFY_JAVA.contains("RayBridge.requestResult(id, \"undeclared\", null)"));
        assert!(MAIN_ACTIVITY_JAVA.contains("RayNotify.recordPermissionResult(grantResults)"));
    }

    /// ray-giftcard #557: `[android] camera` declara la cámara, y solo entonces; el shell contesta
    /// la petición de captura de la página propia y niega la de cualquier otro origen.
    #[test]
    fn camera_declares_the_permission_and_the_shell_answers_its_own_page() {
        let with = android_manifest(false, false, None, false, false, false, true);
        assert!(with.contains("android.permission.CAMERA"));
        assert!(with.contains("<uses-feature android:name=\"android.hardware.camera\" android:required=\"false\" />"));
        assert!(with.contains("<uses-feature android:name=\"android.hardware.camera.autofocus\" android:required=\"false\" />"));
        assert!(!android_manifest(false, false, None, false, false, true, false).contains("CAMERA"));
        let mic = android_manifest(false, false, None, false, false, true, false);
        assert!(mic.contains("android.permission.MODIFY_AUDIO_SETTINGS"));
        assert!(mic.contains("<uses-feature android:name=\"android.hardware.microphone\" android:required=\"false\" />"));
        assert!(MAIN_ACTIVITY_JAVA.contains("rayMediaRequest(request);"));
        // Propio = el alias de `ray://app`, sin puerto: ni loopback ni «la URL que se abrió».
        assert!(MAIN_ACTIVITY_JAVA.contains("return u != null && \"https\".equals(u.getScheme()) && RayScheme.ALIAS_HOST.equals(u.getHost()) && u.getPort() == -1;"));
        let from = MAIN_ACTIVITY_JAVA.find("private void rayMediaRequest").unwrap();
        let body = &MAIN_ACTIVITY_JAVA[from..from + MAIN_ACTIVITY_JAVA[from..].find("void rayMediaAsk()").unwrap()];
        // El marco que pide Y la página de arriba, antes de cualquier concesión.
        let guard = body.find("if (!rayOwnOrigin(request.getOrigin()) || top == null || !rayOwnOrigin(Uri.parse(top))) {").unwrap();
        assert!(guard < body.find("request.grant(").unwrap());
        assert_eq!(body.matches("request.grant(").count(), 1);
        assert!(!body.contains("127.0.0.1") && !body.contains("localhost") && !body.contains("lastUrl"));
        // La página de arriba es el último documento confirmado, no la navegación pendiente.
        assert!(body.contains("String top = rayCommittedUrl != null ? rayCommittedUrl : (rayWeb != null ? rayWeb.getUrl() : null);"));
        assert!(MAIN_ACTIVITY_JAVA.contains("rayCommittedUrl = url;"));
        // Un diálogo cerrado solo niega lo que él mismo preguntó; lo demás sigue en cola.
        assert!(MAIN_ACTIVITY_JAVA.contains("rayMediaSettle(requestCode == RAY_MEDIA_REQUEST && grantResults.length == 0 ? null : permissions);"));
        assert!(RAY_NOTIFY_JAVA.contains("if (!MainActivity.rayDeclares(c, RECORD)) {"));
        // Las peticiones que esperan al diálogo hacen cola: ninguna se niega por llegar segunda.
        assert!(body.contains("rayMediaQueue.add(request);\n        rayMediaAsk();"));
        assert!(MAIN_ACTIVITY_JAVA.contains("if (rayMediaAsking || rayMediaQueue.isEmpty() || RayNotify.pendingPermission != 0 || RayNotify.pendingRecord != 0) { return; }"));
        assert!(MAIN_ACTIVITY_JAVA.contains("if (!rayPaused) { raySuppressLifecycle = true; }"));
        // std/notify y std/audio no abren su diálogo encima del de la cámara.
        assert_eq!(RAY_NOTIFY_JAVA.matches("a.rayMediaAsking").count(), 2);
    }

    /// ray-elements #519: `[android] material` es opt-in. Sin él, el shell no toca la librería
    /// Material (ni clase, ni dependencia, ni R8) y declara solo la capacidad 1; con él trae
    /// `RayTabs`, la dependencia, R8 con las reglas que conservan el shell y la capacidad 2.
    /// Regenerar sin el opt-in retira lo que el anterior dejó.
    #[test]
    fn material_is_opt_in_and_brings_the_native_tab_bar() {
        let base = std::env::temp_dir().join(format!("ray_android_material_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let read = |rel: &str| std::fs::read_to_string(base.join(rel)).unwrap();
        let java = "app/src/main/java/org/raylang/shell";
        write_project(&base, "App", "org.example.app", "1.0.0", 1, "'arm64-v8a'", false, false, false, None, false, false, false, false, true, None).unwrap();
        let gradle = read("app/build.gradle");
        assert!(gradle.contains("implementation 'com.google.android.material:material:1.12.0'") && gradle.contains("minifyEnabled true") && gradle.contains("'proguard-rules.pro'"), "{gradle}");
        assert!(read("app/proguard-rules.pro").contains("-keep class org.raylang.shell.** { *; }"));
        // `shrinkResources` vaciaría los sonidos de `[android] sounds`, que se piden por nombre.
        assert!(read("app/src/main/res/raw/ray_keep.xml").contains("tools:keep=\"@raw/*\""));
        // Revisión 1.27.120: un diálogo no deja colgado al programa si la Activity muere, el
        // ancla del menú cuenta la barra de navegación y la búsqueda sobrevive a un `nav_bar`.
        let main = read(&format!("{java}/MainActivity.java"));
        assert!(main.contains("RayDialog.activityGone(this);") && main.contains("+ (rayWeb != null ? rayWeb.getTop() : 0);"));
        assert!(read(&format!("{java}/RayDialog.java")).contains("dialog.setOwnerActivity(a);"));
        assert!(main.contains("if (was != rayNight) {") && read(&format!("{java}/RayMenu.java")).contains("int mine = ++group[0];"));
        assert!(read(&format!("{java}/RayIcons.java")).contains("java.util.Arrays.equals((byte[]) cached[0], data)"));
        assert!(read(&format!("{java}/RayTabs.java")).contains("last = tags[item.getItemId()] + last.substring(rest);"));
        assert!(read(&format!("{java}/RayNav.java")).contains("if (menu.getItem(i).getItemId() != SEARCH_ID) {"));
        let tabs = read(&format!("{java}/RayTabs.java"));
        for needle in ["new BottomNavigationView(new ContextThemeWrapper(a,", "RayBridge.pushEvent(\"tab\", 0, tags[item.getItemId()]);", "a.raySetBottomBar(bar != null && !hidden ? bar : null);", "item.setIcon(RayIcons.load(a, f.length > 2 ? f[2] : \"\", \"tab\"));"] {
            assert!(tabs.contains(needle), "{needle}");
        }
        let bridge = read(&format!("{java}/RayBridge.java"));
        assert!(bridge.contains("capabilities(959);") && bridge.contains("if (op.startsWith(\"tab_bar\") || op.equals(\"accent\")) { RayTabs.apply(Long.parseLong(id), op, arg); return; }"), "{bridge}");
        assert!(tabs.contains("bar.setItemIconTintList(tint);") && tabs.contains("if (!java.util.Objects.equals(next, accent)) {"));
        let main = read(&format!("{java}/MainActivity.java"));
        assert!(main.find("rayCurrent = this;").unwrap() < main.rfind("RayTabs.restore();").unwrap(), "la barra renace con la Activity ya publicada");
        // pepa #525: sin `[app] accent` la barra nace con el color del tema; con él, con el suyo
        // (y el del modo oscuro, si lo hay).
        assert!(tabs.contains("ACCENT_LIGHT = null;") && tabs.contains("ACCENT_DARK = null;") && tabs.contains("Integer color = accentNow(a);"));
        write_project(&base, "App", "org.example.app", "1.0.0", 1, "'arm64-v8a'", false, false, false, None, false, false, false, false, true, Some(("#2e7d32", Some("#81c784")))).unwrap();
        let tinted = read(&format!("{java}/RayTabs.java"));
        assert!(tinted.contains("ACCENT_LIGHT = Integer.valueOf(0xff2e7d32);") && tinted.contains("ACCENT_DARK = Integer.valueOf(0xff81c784);"), "{tinted}");
        // Sin el opt-in, sobre el MISMO directorio.
        write_project(&base, "App", "org.example.app", "1.0.0", 1, "'arm64-v8a'", false, false, false, None, false, false, false, false, false, None).unwrap();
        assert!(!base.join(format!("{java}/RayTabs.java")).exists() && !base.join("app/proguard-rules.pro").exists());
        assert!(!base.join("app/src/main/res/raw/ray_keep.xml").exists());
        let gradle = read("app/build.gradle");
        assert!(!gradle.contains("material") && !gradle.contains("minifyEnabled"), "{gradle}");
        let (bridge, main) = (read(&format!("{java}/RayBridge.java")), read(&format!("{java}/MainActivity.java")));
        assert!(bridge.contains("capabilities(957);") && bridge.contains("if (op.equals(\"accent\")) {") && !bridge.contains("RayTabs") && !main.contains("RayTabs"));
        // La barra de navegación (`ui.nav_bar`): Toolbar del framework, en el shell base.
        let nav = read(&format!("{java}/RayNav.java"));
        assert!(bridge.contains("if (op.startsWith(\"nav_bar\")) {") && main.contains("void raySetTopBar(android.view.View bar)") && main.contains("RayNav.restore();"));
        for needle in ["RayBridge.pushEvent(\"nav\", 0, tags.get(i));", "RayBridge.pushEvent(\"back\", 0, \"\");", "RayBridge.pushEvent(\"search\", 0, text);", "a.raySetTopBar(bar != null && !hidden ? bar : null);"] {
            assert!(nav.contains(needle) && !nav.contains("material"), "{needle}");
        }
        // Compartir (`ui.share`): el selector de ACTION_SEND, en el shell base.
        assert!(bridge.contains("if (op.equals(\"share\")) {") && read(&format!("{java}/RayShare.java")).contains("a.startActivity(Intent.createChooser(send, null));"));
        // Los diálogos de mensaje (ray-remote #507): AlertDialog del framework, en el shell base.
        let dialog = read(&format!("{java}/RayDialog.java"));
        assert!(bridge.contains("if (op.equals(\"message\")) {") && dialog.contains("RayBridge.requestResult(id, String.valueOf(count - 1), null);") && !dialog.contains("material"));
        // El menú contextual y los iconos son del shell base (PopupMenu del framework).
        assert!(bridge.contains("if (op.equals(\"popup_menu\")) {") && main.contains("android.view.View rayAnchorAt(int x, int y)"));
        let menu = read(&format!("{java}/RayMenu.java"));
        assert!(menu.contains("RayBridge.pushEvent(\"menu\", 0, tags.get(i));") && menu.contains("new PopupMenu(a, anchor)") && !menu.contains("material"));
        assert!(read(&format!("{java}/RayIcons.java")).contains("form.startsWith(\"ray://\") ? mounted(form) : file(form)"));
        assert!(!bridge.contains("/*RAY_") && !main.contains("/*RAY_TABS"), "sin marcadores");
        // La columna y la barra inferior son del shell base: no dependen de Material.
        assert!(main.contains("void raySetBottomBar(android.view.View bar)") && main.contains("rayColumn.addView(web,"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// M324 (ray808 #18): `[android] background_audio` declara el servicio de reproducción con sus
    /// permisos, escribe la clase y enciende el flag de MainActivity; sin él, nada de eso existe.
    #[test]
    fn background_audio_adds_the_foreground_service_only_when_asked() {
        let with = android_manifest(false, true, None, false, false, false, false);
        assert!(with.contains("android:name=\".RayPlaybackService\""), "{with}");
        assert!(with.contains("android:foregroundServiceType=\"mediaPlayback\""), "{with}");
        for perm in ["FOREGROUND_SERVICE", "FOREGROUND_SERVICE_MEDIA_PLAYBACK", "POST_NOTIFICATIONS"] {
            assert!(with.contains(&format!("android.permission.{perm}")), "{perm}");
        }
        // M442: POST_NOTIFICATIONS lo declara siempre std/notify (se pide en tiempo de ejecución).
        assert!(android_manifest(false, false, None, false, false, false, false).contains("android.permission.POST_NOTIFICATIONS"));
        let without = android_manifest(false, false, None, false, false, false, false);
        assert!(!without.contains("RayPlaybackService") && !without.contains("FOREGROUND_SERVICE"), "{without}");
        assert!(MAIN_ACTIVITY_JAVA.contains("if (RAY_BACKGROUND_AUDIO) { RayPlaybackService.start(this); }"));
        assert!(RAY_PLAYBACK_SERVICE_JAVA.contains("ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK"));
        let base = std::env::temp_dir().join(format!("ray_android_audio_{}", std::process::id()));
        for (bg, want) in [(true, true), (false, false)] {
            let _ = std::fs::remove_dir_all(&base);
            write_project(&base, "App", "org.example.app", "1.0.0", 1, "'arm64-v8a'", false, false, bg, None, false, false, false, false, false, None).unwrap();
            let main = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/MainActivity.java")).unwrap();
            assert_eq!(main.contains("RAY_BACKGROUND_AUDIO = true;"), want, "bg={bg}");
            assert!(!main.contains("/*RAY_BACKGROUND_AUDIO*/"), "sin marcador");
            // M325 (findings #99): la clase existe SIEMPRE (MainActivity la referencia).
            assert!(base.join("app/src/main/java/org/raylang/shell/RayPlaybackService.java").is_file(), "bg={bg}");
            // El único `requestPermissions` de la Activity es el de la cámara de la página, a
            // petición de `getUserMedia` (ray-giftcard #557): nunca en `onCreate`.
            assert_eq!(main.matches("requestPermissions(").count(), 1, "sin diálogo de permisos al arrancar (findings #99)");
            assert!(main.contains("requestPermissions(ask.toArray(new String[0]), RAY_MEDIA_REQUEST);"));
            let create = &main[main.find("protected void onCreate").unwrap()..main.find("private static void rayNotificationIntent").unwrap()];
            assert!(!create.contains("rayMediaAsk()"));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_release_signing_is_conditional_and_holds_no_secrets() {
        // M160: el bloque de firma existe pero SOLO aplica con keystore.properties presente;
        // ni una contraseña literal en la plantilla.
        let gradle = app_build_gradle("org.raylang.demo", "1.0.0", 1, "'arm64-v8a'", false);
        assert!(gradle.contains("rootProject.file('keystore.properties')"), "{gradle}");
        assert!(gradle.contains("signingConfigs"), "{gradle}");
        assert!(gradle.contains("signingConfig signingConfigs.release"), "{gradle}");
        assert!(gradle.contains("if (keystorePropsFile.exists())"), "{gradle}");
        assert!(gradle.contains("keystoreProps['storePassword']"), "{gradle}");
        assert!(!gradle.to_lowercase().contains("password '"), "sin secretos literales");
        // Y el README enseña el flujo completo.
        assert!(README.contains("keytool -genkeypair"), "release flow in README");
        assert!(README.contains("assembleRelease"));
    }

    /// M330 D5: el shell de desarrollo abre las URLs de su esquema (el QR del enlace) y las
    /// entrega a la librería; el shell normal no lleva nada de eso.
    #[test]
    fn the_dev_shell_registers_its_url_scheme_and_hands_links_to_the_library() {
        let with = android_manifest(false, false, Some("org.example.app.dev"), false, false, false, false);
        assert!(with.contains("<data android:scheme=\"org.example.app.dev\" />"));
        assert!(with.contains("android.intent.category.BROWSABLE"));
        assert!(with.contains("android:launchMode=\"singleTask\""));
        assert!(!android_manifest(false, false, None, false, false, false, false).contains("launchMode"));
        assert!(!android_manifest(false, false, None, false, false, false, false).contains("android.intent.action.VIEW"));
        let base = std::env::temp_dir().join(format!("ray-android-devlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        write_project(&base, "App", "org.example.app.dev", "1.0.0", 1, "'arm64-v8a'", false, true, false, Some("org.example.app.dev"), false, false, false, false, false, None).unwrap();
        let main = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/MainActivity.java")).unwrap();
        assert!(main.contains("rayDevLink(getIntent());"));
        assert!(main.contains("protected void onNewIntent(Intent intent)"));
        assert!(main.contains("\"org.example.app.dev\".equals(data.getScheme())"));
        let bridge = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/RayBridge.java")).unwrap();
        assert!(bridge.contains("public static native void devLink(String url);"));
        write_project(&base, "App", "org.example.app", "1.0.0", 1, "'arm64-v8a'", false, false, false, None, false, false, false, false, false, None).unwrap();
        let main = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/MainActivity.java")).unwrap();
        assert!(!main.contains("rayDevLink"));
        assert!(main.contains("protected void onNewIntent(Intent intent)"), "M442: onNewIntent existe siempre");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// M448 (IDEAS §122): std/alarm — las clases van siempre, pero los permisos de alarma, el
    /// servicio, la pantalla y el receiver solo entran al manifiesto (y `ENABLED` solo es true)
    /// cuando el programa importa `std/alarm`.
    #[test]
    fn the_alarm_components_are_declared_only_when_the_program_uses_std_alarm() {
        let with = android_manifest(false, false, None, false, true, false, false);
        for needle in [
            "android.permission.USE_EXACT_ALARM",
            "android.permission.SCHEDULE_EXACT_ALARM\" android:maxSdkVersion=\"32\"",
            "android.permission.USE_FULL_SCREEN_INTENT",
            "android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK",
            "android:name=\".RayAlarmActivity\"",
            "android:showWhenLocked=\"true\"",
            "android:name=\".RayAlarmService\"",
            "android:name=\".RayAlarmReceiver\"",
        ] {
            assert!(with.contains(needle), "{needle}\n{with}");
        }
        let without = android_manifest(false, false, None, false, false, false, false);
        for needle in ["USE_EXACT_ALARM", "USE_FULL_SCREEN_INTENT", "RayAlarm"] {
            assert!(!without.contains(needle), "{needle}");
        }
        // Con background_audio los permisos del servicio no se duplican; con exact_alarms, SCHEDULE sin tope.
        let both = android_manifest(false, true, None, true, true, false, false);
        assert_eq!(both.matches("android.permission.FOREGROUND_SERVICE\"").count(), 1, "{both}");
        assert_eq!(both.matches("android.permission.SCHEDULE_EXACT_ALARM").count(), 1, "{both}");
        assert!(!both.contains("maxSdkVersion"), "{both}");
        let base = std::env::temp_dir().join(format!("ray_android_alarm_{}", std::process::id()));
        for alarm in [true, false] {
            let _ = std::fs::remove_dir_all(&base);
            write_project(&base, "App", "org.example.app", "1.0.0", 1, "'arm64-v8a'", false, false, false, None, false, alarm, false, false, false, None).unwrap();
            let java = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/RayAlarm.java")).unwrap();
            assert_eq!(java.contains("static final boolean ENABLED = true;"), alarm);
            for f in ["RayAlarmReceiver.java", "RayAlarmService.java", "RayAlarmActivity.java"] {
                assert!(base.join("app/src/main/java/org/raylang/shell").join(f).is_file(), "{f}");
            }
        }
        let _ = std::fs::remove_dir_all(&base);
        // El contrato de las piezas: alarma de reloj, volumen de alarma, pantalla completa, respuesta.
        assert!(RAY_ALARM_JAVA.contains("am.setAlarmClock(new AlarmManager.AlarmClockInfo(at, show), firePending(c, key));"));
        assert!(RAY_ALARM_JAVA.contains("RayBridge.pushEvent(\"alarm\", 0, tag);") && RAY_ALARM_JAVA.contains("static void deliverPending(Context c)"));
        assert!(RAY_ALARM_SERVICE_JAVA.contains(".setUsage(AudioAttributes.USAGE_ALARM)") && RAY_ALARM_SERVICE_JAVA.contains(".setFullScreenIntent(full, true)"));
        assert!(RAY_ALARM_SERVICE_JAVA.contains("ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK") && RAY_ALARM_SERVICE_JAVA.contains("finishWith(\"timeout\")"));
        assert!(RAY_ALARM_ACTIVITY_JAVA.contains("setShowWhenLocked(true);") && RAY_ALARM_ACTIVITY_JAVA.contains("Context.RECEIVER_NOT_EXPORTED"));
        // Revisión 1.27.93: sin sonar desde BOOT_COMPLETED (Android 15), sin armar sin permiso de
        // notificaciones, las pospuestas cuentan como pendientes y las diarias siguen la hora local.
        assert!(RAY_ALARM_JAVA.contains("fire(c, e.getKey(), false)") && RAY_ALARM_JAVA.contains("respond(c, f[1], \"missed\", f[6]);"));
        assert!(RAY_ALARM_JAVA.contains("alarms are not authorized for this app (notifications: ") && RAY_ALARM_JAVA.contains("static void retime(Context c)"));
        assert!(RAY_ALARM_JAVA.contains("k.endsWith(SNOOZE) ? k.substring(0, k.length() - SNOOZE.length()) : k"));
        // pepa #347: el sufijo de la posposición no es imprimible (un id puede llevar `|`), y la
        // clave de un shell anterior se migra.
        assert!(RAY_ALARM_JAVA.contains("static final String SNOOZE = \"\\u001fsnooze\";"));
        assert!(RAY_ALARM_JAVA.contains("if (!key.equals(f[1] + old)) { continue; }"));
        assert!(with.contains("android.intent.action.TIMEZONE_CHANGED") && RAY_NOTIFY_RECEIVER_JAVA.contains("RayAlarm.retime(c);"));
        assert!(RAY_BRIDGE_JAVA.contains("if (op.startsWith(\"alarm_\")) {") && RAY_BRIDGE_JAVA.contains("static boolean isStarted()"));
        let (catch_up, deliver) = (MAIN_ACTIVITY_JAVA.find("RayAlarm.catchUp(getApplicationContext());").unwrap(), MAIN_ACTIVITY_JAVA.find("RayAlarm.deliverPending(getApplicationContext());").unwrap());
        assert!(catch_up < deliver, "el repaso de lo guardado va antes de entregar las respuestas");
        assert!(RAY_ALARM_JAVA.contains("if (at <= now - 60000) { fire(c, e.getKey(), false); } else { arm(c, e.getKey(), Math.max(at, now + 2000)); }"));
        assert!(RAY_NOTIFY_RECEIVER_JAVA.contains("RayAlarm.rearm(c);") && RAY_NOTIFY_JAVA.contains("static void syncBootReceiver(Context c)"));
    }

    /// M442 (IDEAS §121): std/notify en el shell — el manifest declara el permiso y el receiver
    /// (deshabilitado hasta que haya programadas), `exact_alarms` añade SCHEDULE_EXACT_ALARM y fija
    /// la constante de RayNotify, las pulsaciones entran por onCreate/onNewIntent, el diálogo de
    /// permisos no produce un `lifecycle` fantasma y RayBridge atiende las peticiones.
    #[test]
    fn the_shell_ships_the_notification_bridge_and_exact_alarms_are_opt_in() {
        let plain = android_manifest(false, false, None, false, false, false, false);
        assert!(plain.contains("android.permission.POST_NOTIFICATIONS"));
        assert!(plain.contains("android.permission.RECEIVE_BOOT_COMPLETED"));
        assert!(plain.contains("android:name=\".RayNotifyReceiver\"") && plain.contains("android:enabled=\"false\""), "{plain}");
        assert!(plain.contains("android.intent.action.BOOT_COMPLETED"));
        assert!(!plain.contains("SCHEDULE_EXACT_ALARM"));
        assert!(android_manifest(false, false, None, true, false, false, false).contains("android.permission.SCHEDULE_EXACT_ALARM"));
        assert!(MAIN_ACTIVITY_JAVA.contains("rayNotificationIntent(getIntent());"));
        assert!(MAIN_ACTIVITY_JAVA.contains("if (raySuppressLifecycle) { return; }"));
        assert!(MAIN_ACTIVITY_JAVA.contains("RayNotify.permissionResult(this, grantResults)"));
        assert!(MAIN_ACTIVITY_JAVA.contains("RayNotify.activityGone();") && RAY_NOTIFY_JAVA.contains("static void activityGone()"));
        assert!(RAY_BRIDGE_JAVA.contains("public static native void requestResult(long id, String value, String err);"));
        assert!(RAY_BRIDGE_JAVA.contains("public static void onRequest(String id, String op, String arg)"));
        assert!(RAY_NOTIFY_JAVA.contains("a.requestPermissions(new String[] { POST }, PERMISSION_REQUEST);"));
        // M447 (pepa #331): el sonido del canal viene de res/raw (`[android] sounds`).
        assert!(RAY_NOTIFY_JAVA.contains("ch.setSound(uri, new android.media.AudioAttributes.Builder()") && RAY_NOTIFY_JAVA.contains("getIdentifier(sound.toLowerCase(), \"raw\""));
        assert!(RAY_NOTIFY_JAVA.contains("setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP"));
        assert!(RAY_NOTIFY_RECEIVER_JAVA.contains("Intent.ACTION_BOOT_COMPLETED.equals(action)"));
        let base = std::env::temp_dir().join(format!("ray_android_notify_{}", std::process::id()));
        for (exact, want) in [(true, "EXACT_ALARMS = true;"), (false, "EXACT_ALARMS = false;")] {
            let _ = std::fs::remove_dir_all(&base);
            write_project(&base, "App", "org.example.app", "1.0.0", 1, "'arm64-v8a'", false, false, false, None, exact, false, false, false, false, None).unwrap();
            let notify = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/RayNotify.java")).unwrap();
            assert!(notify.contains(want) && !notify.contains("/*RAY_EXACT_ALARMS*/"), "exact={exact}");
            assert!(base.join("app/src/main/java/org/raylang/shell/RayNotifyReceiver.java").is_file());
            let main = std::fs::read_to_string(base.join("app/src/main/java/org/raylang/shell/MainActivity.java")).unwrap();
            assert!(!main.contains("/*RAY_DEV_LINK_NEWINTENT*/"), "sin marcadores");
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
