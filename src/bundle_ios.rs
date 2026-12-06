//! §80b — `ray bundle --ios`: el proyecto Xcode GENERADO de una app iOS. La app es un SHELL
//! delgado en Objective-C (UIWindow + WKWebView a pantalla completa) que linkea el staticlib
//! del programa (`ray build --native --lib`): registra sus handlers con `ray_ui_set_handlers`,
//! llama `ray_start()` y desde ahí el programa raylang manda — su webserver embebido sirve la
//! UI y `ui.open(title, url)` le entrega la URL al webview. MISMO FUENTE que el escritorio.
//!
//! Decisiones de plantilla (revisadas en el plan): xcconfig POR SDK para elegir el `.a`
//! (dispositivo y simulador son AMBOS arm64 — un lipo es imposible; el xcframework queda para
//! v2), pbxproj MÍNIMO con UUIDs sintéticos (24 hex, únicos en el archivo) y objectVersion 56,
//! todo lo afinable en el xcconfig; ciclo de vida `UIScene` (manifest en el Info.plist +
//! SceneDelegate: el camino clásico solo-AppDelegate ya avisa deprecación en consola y Apple
//! anuncia assert futuro) — el webview y `ray_start` viven en la escena porque el orden real
//! es didFinishLaunching → willConnectToSession; firma: el simulador no la necesita (el smoke
//! compila con CODE_SIGNING_ALLOWED=NO); dispositivo = abrir en Xcode y elegir team
//! (documentado).

use std::path::Path;

/// El main del shell: UIApplicationMain clásico con nuestro AppDelegate.
const MAIN_M: &str = r#"#import <UIKit/UIKit.h>
#import "AppDelegate.h"

int main(int argc, char *argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass([AppDelegate class]));
    }
}
"#;

const APP_DELEGATE_H: &str = r#"#import <UIKit/UIKit.h>

@interface AppDelegate : UIResponder <UIApplicationDelegate>
@property (strong, nonatomic) UIWindow *window;
@end
"#;

/// Con `UIScene`, el AppDelegate queda en el arranque del proceso; la ventana, el webview y
/// `ray_start` viven en el SceneDelegate (el ciclo real es didFinishLaunching → connect).
const APP_DELEGATE_M: &str = r#"#import "AppDelegate.h"
#import <UserNotifications/UserNotifications.h>
/*RAY_AUDIO_IMPORT*/

extern void ray_ui_will_terminate(void); // Apaga el audio con rampa antes de morir
extern void ray_ui_push_event(const char *kind, long long window, const char *tag);

// std/notify: el delegate del centro de notificaciones vive en el shell (debe existir antes de que
// termine didFinishLaunching para recibir la pulsación que ARRANCA la app); el runtime raylang
// crea y programa las notificaciones por su cuenta (UNUserNotificationCenter desde Rust).
@interface AppDelegate () <UNUserNotificationCenterDelegate>
@end

@implementation AppDelegate

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    [UNUserNotificationCenter currentNotificationCenter].delegate = self;
    /*RAY_AUDIO_SESSION*/
    return YES;
}

// Con la app delante la notificación se muestra igual (banner + lista + sonido).
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
    completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList
                      | UNNotificationPresentationOptionSound);
}

// Una pulsación (la notificación o una de sus acciones) → evento ("notification", 0, tag): el id a
// secas, o `id\taction\ttext\tdata` (lo deshace notify.event_tap). Si la app arrancó por ella, el
// evento queda encolado antes de que el programa empiece.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completionHandler {
    NSDictionary *info = response.notification.request.content.userInfo;
    NSString *ident = [info[@"tag"] isKindOfClass:[NSString class]] ? info[@"tag"] : response.notification.request.identifier;
    NSString *data = [info[@"data"] isKindOfClass:[NSString class]] ? info[@"data"] : @"";
    NSString *action = [response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier] ? @"" : response.actionIdentifier;
    NSString *text = [response isKindOfClass:[UNTextInputNotificationResponse class]] ? ((UNTextInputNotificationResponse *)response).userText : @"";
    NSString *tag = (action.length == 0 && text.length == 0 && data.length == 0)
        ? ident
        : [NSString stringWithFormat:@"%@\t%@\t%@\t%@", ident, action, text, data];
    ray_ui_push_event("notification", 0, tag.UTF8String);
    completionHandler();
}

// Cerrar la app desde el selector con el audio sonando mataba el proceso con la
// cola a mitad de onda (clic). Con la sesión de reproducción activa iOS avisa aquí antes.
- (void)applicationWillTerminate:(UIApplication *)application {
    ray_ui_will_terminate();
}

@end
"#;

const SCENE_DELEGATE_H: &str = r#"#import <UIKit/UIKit.h>

@interface SceneDelegate : UIResponder <UIWindowSceneDelegate>
@property (strong, nonatomic) UIWindow *window;
@end
"#;

/// El corazón del shell: registra los handlers ANTES de ray_start (contrato del staticlib:
/// strings NUL-terminated válidos solo durante la llamada → se COPIAN antes de despachar al
/// hilo principal, que es donde WebKit exige vivir). ray_start corre UNA vez (dispatch_once):
/// si iOS desconecta y reconecta la escena, el programa sigue vivo — el webview nuevo recarga
/// la última URL entregada por ui.open (rayLastURL), no re-arranca el programa. ray_open
/// también la guarda por si llega ANTES de que la escena conecte (programa madrugador).
const SCENE_DELEGATE_M: &str = r#"#import "SceneDelegate.h"
#import <WebKit/WebKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <LocalAuthentication/LocalAuthentication.h>

extern void ray_ui_set_handlers(void (*open)(const char *, const char *),
                                void (*eval)(const char *));
extern void ray_ui_push_event(const char *kind, long long window, const char *tag);
extern int ray_start(void);
extern long long ray_ui_scheme_open(const char *url, const char *method, const char *range,
                                    const char *if_none_match);
extern int ray_ui_scheme_status(long long h);
extern const char *ray_ui_scheme_headers(long long h);
extern long long ray_ui_scheme_read(long long h, unsigned char *buf, long long cap);
extern void ray_ui_scheme_close(long long h);
extern void ray_ui_shell_capabilities(int caps); // 1 = este shell sirve ray://app · 2 = barra de pestañas nativa · 4 = menú contextual nativo · 8 = diálogos de mensaje · 16 = compartir · 32 = barra de navegación · 64 = apariencia · 128 = color de acento · 256 = portapapeles · 512 = autenticar al dueño
// Peticiones del runtime con respuesta (`ui.tab_bar`; con std/alarm, también las `alarm_*`).
extern void ray_ui_set_request_handler(void (*handler)(long long, const char *, const char *));
extern void ray_ui_request_result(long long id, const char *value, const char *err);
// M447 (pepa #334): el `WindowOptions.background` de la ventana que ray_open está recibiendo (NULL = sin fijar).
extern const char *ray_ui_open_background(void);
/*RAY_ALARM_SHELL*/
// M382: el selector de archivos del sistema (`ui.pick_file*`).
extern void ray_ui_set_pick_handler(void (*pick)(long long, const char *, const char *, int,
                                                 const char *));
extern void ray_ui_pick_result(long long id, const char *paths, const char *err);
/*RAY_DEV_EXTERN*/

// `ray://app/…` servido desde el programa (WKURLSchemeHandler; el MISMO resolver que el
// shell de macOS: montajes, Range, ETag/304, MIME). El cuerpo se lee por trozos en una cola
// global y se entrega en el hilo principal; una tarea parada por WebKit queda en `_stopped`
// (consultado SOLO en el hilo principal, donde también llega stop) — entregar a una tarea parada
// lanza una excepción.
@interface RaySchemeHandler : NSObject <WKURLSchemeHandler>
@end

@implementation RaySchemeHandler {
    NSMutableSet *_stopped;
}

- (instancetype)init {
    if ((self = [super init])) {
        _stopped = [NSMutableSet set];
    }
    return self;
}

- (void)webView:(WKWebView *)webView startURLSchemeTask:(id<WKURLSchemeTask>)task {
    NSURLRequest *req = task.request;
    NSString *range = [req valueForHTTPHeaderField:@"Range"];
    NSString *inm = [req valueForHTTPHeaderField:@"If-None-Match"];
    long long h = ray_ui_scheme_open(req.URL.absoluteString.UTF8String,
                                     (req.HTTPMethod ?: @"GET").UTF8String,
                                     range.UTF8String, inm.UTF8String);
    if (h == 0) {
        [task didFailWithError:[NSError errorWithDomain:NSURLErrorDomain
                                                   code:NSURLErrorUnsupportedURL
                                               userInfo:nil]];
        return;
    }
    NSMutableDictionary *headers = [NSMutableDictionary dictionary];
    const char *raw = ray_ui_scheme_headers(h);
    NSString *text = raw ? [NSString stringWithUTF8String:raw] : @"";
    for (NSString *line in [text componentsSeparatedByString:@"\n"]) {
        NSRange sep = [line rangeOfString:@": "];
        if (sep.location != NSNotFound) {
            headers[[line substringToIndex:sep.location]] = [line substringFromIndex:sep.location + 2];
        }
    }
    NSHTTPURLResponse *resp = [[NSHTTPURLResponse alloc] initWithURL:req.URL
                                                          statusCode:ray_ui_scheme_status(h)
                                                         HTTPVersion:@"HTTP/1.1"
                                                        headerFields:headers];
    [task didReceiveResponse:resp];
    NSValue *key = [NSValue valueWithPointer:(__bridge void *)task];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
      const long long cap = 256 * 1024;
      unsigned char *buf = malloc(cap);
      __block BOOL stopped = NO;
      for (;;) {
          long long n = ray_ui_scheme_read(h, buf, cap);
          if (n <= 0) {
              break;
          }
          NSData *data = [NSData dataWithBytes:buf length:(NSUInteger)n];
          dispatch_sync(dispatch_get_main_queue(), ^{
            stopped = [self->_stopped containsObject:key];
            if (!stopped) {
                [task didReceiveData:data];
            }
          });
          if (stopped) {
              break;
          }
      }
      free(buf);
      ray_ui_scheme_close(h);
      dispatch_async(dispatch_get_main_queue(), ^{
        if (![self->_stopped containsObject:key]) {
            [task didFinish];
        }
        [self->_stopped removeObject:key];
      });
    });
}

- (void)webView:(WKWebView *)webView stopURLSchemeTask:(id<WKURLSchemeTask>)task {
    [_stopped addObject:[NSValue valueWithPointer:(__bridge void *)task]];
}

@end

// El puente IPC: window.ray.send(text) llega aquí y se empuja como evento "message"
// (window 0: el shell no conoce el handle del programa; documentado). Clase DEDICADA — el
// SceneDelegate como handler crearía un ciclo de retención
// window -> ... -> userContentController -> (strong) delegate -> window.
@interface RayMsgHandler : NSObject <WKScriptMessageHandler>
@end

@implementation RayMsgHandler
- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)message {
    if (!message.frameInfo.isMainFrame) {
        return; // Solo el main frame habla con el programa (paridad con macOS)
    }
    if (![message.body isKindOfClass:[NSString class]]) {
        return; // solo strings v1 (paridad con escritorio)
    }
    ray_ui_push_event("message", 0, [(NSString *)message.body UTF8String]);
}
@end

// El MISMO shim que inyecta el escritorio (ray_runtime::ui::RAY_JS_SHIM:
// send + request/Promise + _deliver).
static NSString *const rayJsShim =
    @"(function(){var p={},n=0;function e(t){return typeof t===\"string\"?t:JSON.stringify(t)}"
    @"function q(s){window.webkit.messageHandlers.ray.postMessage(String(s).replace(/\\u0000/g,\"\"))}"
    @"window.ray={send:function(t){q(e(t))},request:function(t){n=n+1;var i=n;"
    @"return new Promise(function(r){p[i]=r;q(\"\\u0001q\\u0001\"+i+\"\\u0001\"+e(t))})},"
    @"_deliver:function(i,v){var r=p[i];if(r){delete p[i];r(v)}},"
    @"_deliver_json:function(i,t){var r=p[i];if(r){delete p[i];r(JSON.parse(t))}},backend:\"native\"}})();";

// rayround #182: sin --devtools los errores de la página no se veían en ningún sitio. Los
// errores no capturados, los rechazos de promesas y console.error/warn llegan aquí y salen por
// stderr —la consola de `simctl launch --console-pty` y de Xcode— con prefijo `[page]`.
@interface RayLogHandler : NSObject <WKScriptMessageHandler>
@end

@implementation RayLogHandler
- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)message {
    if (![message.body isKindOfClass:[NSString class]]) {
        return;
    }
    fprintf(stderr, "%s\n", [(NSString *)message.body UTF8String]);
    fflush(stderr);
}
@end

static NSString *const rayLogShim =
    @"(function(){function l(s){window.webkit.messageHandlers.rayLog.postMessage(String(s))}"
    @"window.addEventListener('error',function(e){l('[page] '+(e.message||String(e.error||e))+' @'+(e.filename||'')+':'+(e.lineno||0)+':'+(e.colno||0))});window.addEventListener('unhandledrejection',function(e){var r=e.reason;l('[page] unhandled rejection: '+(r&&r.message||String(r))+(r&&r.stack?' @'+r.stack.split('\\n')[0]:''))});var ce=console.error,cw=console.warn;console.error=function(){l('[page] console.error: '+[].slice.call(arguments).join(' '));ce.apply(console,arguments)};console.warn=function(){l('[page] console.warn: '+[].slice.call(arguments).join(' '));cw.apply(console,arguments)};"
    @"})();";

static WKWebView *rayWebView = nil;
static NSString *rayLastURL = nil;
static UIColor *rayLastBackground = nil; // M447: el WindowOptions.background del programa (sobrevive a la escena)

// ray-giftcard #567: la cámara y el micrófono de `getUserMedia`. Sin este delegado WebKit
// pregunta él mismo en CADA `getUserMedia` nuevo («¿Permitir que "app" use la cámara?»), también
// con el permiso de iOS ya concedido, y no lo recuerda entre arranques. La página del propio
// programa recibe el permiso sin esa pregunta: el permiso de verdad lo da iOS, una vez, con
// `NSCameraUsageDescription` / `NSMicrophoneUsageDescription`.
//
// «Propia» es lo que el programa sirve DESDE el dispositivo: `ray://app` (sus recursos
// montados) o su servidor local, que es `http` en loopback Y en un puerto que el programa abrió
// con `ui.open` (iOS no aísla loopback entre apps: otro puerto puede ser de cualquiera). No es
// «la URL que abrió»: un programa que abre una web ajena (un login, un navegador) no le regala
// la cámara. Todo lo demás, y cualquier componente que falte, sigue con la pregunta de WebKit.
static NSMutableSet<NSNumber *> *rayOwnPorts = nil; // solo en el hilo principal

static BOOL rayLoopbackHost(NSString *host) {
    return [host isEqualToString:@"127.0.0.1"] || [host isEqualToString:@"localhost"]
        || [host isEqualToString:@"[::1]"] || [host isEqualToString:@"::1"];
}

// `ui.open` de una URL del servidor local del programa: su puerto pasa a ser propio.
static void rayNoteOwnPort(NSURL *url) {
    NSString *host = url.host.lowercaseString;
    if (host.length == 0 || ![url.scheme.lowercaseString isEqualToString:@"http"] || !rayLoopbackHost(host)) { return; }
    if (rayOwnPorts == nil) { rayOwnPorts = [NSMutableSet new]; }
    [rayOwnPorts addObject:@(url.port != nil ? url.port.integerValue : 80)];
}

static BOOL rayOwnOrigin(WKSecurityOrigin *origin) {
    NSString *scheme = origin.protocol.lowercaseString;
    NSString *host = origin.host.lowercaseString;
    if (scheme.length == 0 || host.length == 0) { return NO; }
    if ([scheme isEqualToString:@"ray"]) { return [host isEqualToString:@"app"]; }
    if (![scheme isEqualToString:@"http"] || !rayLoopbackHost(host)) { return NO; }
    return [rayOwnPorts containsObject:@(origin.port != 0 ? origin.port : 80)];
}

@interface RayUIDelegate : NSObject <WKUIDelegate>
@end

@implementation RayUIDelegate
- (void)webView:(WKWebView *)webView requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
    initiatedByFrame:(WKFrameInfo *)frame
    type:(WKMediaCaptureType)type
    decisionHandler:(void (^)(WKPermissionDecision decision))decisionHandler {
    // `origin` es el de la página de arriba; el marco que pide (ella misma o un iframe suyo)
    // tiene que ser propio también.
    BOOL own = rayOwnOrigin(origin) && frame != nil && rayOwnOrigin(frame.securityOrigin);
    decisionHandler(own ? WKPermissionDecisionGrant : WKPermissionDecisionPrompt);
}
@end

// El webview no retiene su `UIDelegate`.
static RayUIDelegate *rayUIDelegate = nil;

// M382: `ui.pick_file*` → UIDocumentPickerViewController en modo COPIA (`asCopy:YES`): el
// sistema deja una copia en el tmp de la app y las rutas que vuelven se leen con std/fs sin
// permisos de alcance. El delegate vive en una estática mientras el picker está en pantalla.
@interface RayPickDelegate : NSObject <UIDocumentPickerDelegate>
@property long long pickId;
@end

static RayPickDelegate *rayPickDelegate = nil;

@implementation RayPickDelegate
- (void)documentPicker:(UIDocumentPickerViewController *)controller
    didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
    NSMutableArray<NSString *> *paths = [NSMutableArray new];
    for (NSURL *u in urls) {
        if (u.isFileURL) { [paths addObject:u.path]; }
    }
    ray_ui_pick_result(self.pickId, [[paths componentsJoinedByString:@"\n"] UTF8String], NULL);
    rayPickDelegate = nil;
}
- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)controller {
    ray_ui_pick_result(self.pickId, "", NULL);
    rayPickDelegate = nil;
}
@end

static void rayWhenSettled(int attempt, void (^block)(void));

static void ray_pick(long long id, const char *kind, const char *title, int multiple,
                     const char *exts) {
    NSString *e = [NSString stringWithUTF8String:exts ? exts : ""]; // copiar ANTES de despachar
    // Tras elegir «Importar…» en un menú nativo, el menú aún se está cerrando: se espera.
    dispatch_async(dispatch_get_main_queue(), ^{ rayWhenSettled(0, ^{
      if (rayPickDelegate != nil) {
          ray_ui_pick_result(id, "", "ui: a file picker is already open");
          return;
      }
      UIViewController *root = rayWebView.window.rootViewController;
      if (root == nil) {
          ray_ui_pick_result(id, "", "ui: no window to present the file picker");
          return;
      }
      NSMutableArray<UTType *> *types = [NSMutableArray new];
      for (NSString *ext in [e componentsSeparatedByString:@","]) {
          if (ext.length == 0) { continue; }
          UTType *t = [UTType typeWithFilenameExtension:ext];
          if (t != nil) { [types addObject:t]; }
      }
      if (types.count == 0) { [types addObject:UTTypeItem]; }
      UIDocumentPickerViewController *picker =
          [[UIDocumentPickerViewController alloc] initForOpeningContentTypes:types asCopy:YES];
      picker.allowsMultipleSelection = multiple != 0;
      RayPickDelegate *d = [RayPickDelegate new];
      d.pickId = id;
      rayPickDelegate = d;
      picker.delegate = d;
      while (root.presentedViewController != nil) { root = root.presentedViewController; }
      [root presentViewController:picker animated:YES completion:nil];
      if (picker.presentingViewController == nil) { // UIKit no lo aceptó: el delegado no avisará
          rayPickDelegate = nil;
          ray_ui_pick_result(id, "", "ui: the system could not show the file picker");
      }
    }); });
}

// M447 (pepa #334): `#rrggbb` → UIColor (nil si no es un color).
static UIColor *rayColorFromHex(const char *hex) {
    if (hex == NULL || strlen(hex) != 7 || hex[0] != '#') { return nil; }
    unsigned int v = 0;
    if (sscanf(hex + 1, "%06x", &v) != 1) { return nil; }
    return [UIColor colorWithRed:((v >> 16) & 0xff) / 255.0 green:((v >> 8) & 0xff) / 255.0 blue:(v & 0xff) / 255.0 alpha:1.0];
}

static void ray_open(const char *title, const char *url) {
    NSString *u = [NSString stringWithUTF8String:url]; // copiar ANTES de despachar
    UIColor *bg = rayColorFromHex(ray_ui_open_background()); // válido solo durante la llamada
    dispatch_async(dispatch_get_main_queue(), ^{
      rayLastURL = u;
      rayNoteOwnPort([NSURL URLWithString:u]); // ray-giftcard #567
      if (bg != nil) { // pepa #334: lo que se ve hasta que la página pinta (y detrás de ella)
        rayLastBackground = bg;
        rayWebView.window.backgroundColor = bg;
        rayWebView.window.rootViewController.view.backgroundColor = bg;
      }
      [rayWebView loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:u]]];
    });
}

static void ray_eval(const char *js) {
    NSString *s = [NSString stringWithUTF8String:js];
    dispatch_async(dispatch_get_main_queue(), ^{
      [rayWebView evaluateJavaScript:s completionHandler:nil];
    });
}

// ── ray-elements #519: la barra de pestañas del SISTEMA sobre la página ────────────────────────
// Un UITabBarController de verdad (su aspecto, su accesibilidad y lo que cada iOS haga de él),
// superpuesto al webview: sus pantallas están vacías y son transparentes, la página sigue debajo
// a pantalla completa y solo la barra recibe toques. Lo que la barra tapa (abajo en el iPhone,
// arriba en el iPad) se suma a la zona segura de la pantalla de la página (`rayContent`), que es
// lo que WebKit publica como `env(safe-area-inset-*)`. El programa la pide con `ui.tab_bar` (petición `tab_bar`:
// registros separados por U+001E, campos por U+001F, el tag seleccionado primero) y la elección
// del usuario vuelve como evento ("tab", 0, tag).
@interface RayTabHost : UIView
@end

// Una pantalla vacía de la barra: avisa cuando UIKit le cambia la zona segura (giro, barra que
// cambia de sitio o de tamaño).
@interface RayTabPage : UIViewController
@end

@interface RayTabs : NSObject <UITabBarControllerDelegate>
@end

// La barra de navegación (más abajo) comparte el cálculo de la zona segura con la de pestañas.
@interface RayNavHost : UIView
@end
@interface RayNavPage : UIViewController
@end
static UINavigationController *rayNavController;
static RayNavHost *rayNavHost;
static RayNavPage *rayNavPage;
static BOOL rayNavHidden;

static UIViewController *rayContent;        // la pantalla que contiene el webview
static UITabBarController *rayTabController;
static RayTabHost *rayTabHost;
static RayTabs *rayTabsDelegate;
static NSArray<NSString *> *rayTabTags;
static NSString *rayTabLook;                // títulos e iconos de la barra viva
static NSString *rayLastTabs;               // la última barra pedida (reconexión de escena)
static BOOL rayTabsHidden;

// Lo que las barras tapan → zona segura de la página. La medida es la que UIKit da a las
// pantallas de cada barra: su zona segura menos la de la pantalla raíz, esté la barra abajo o
// arriba. Si la de pestañas va arriba (iPad), la de navegación se coloca debajo de ella.
static void rayUpdateTabInsets(void) {
    if (rayContent == nil) { return; }
    UIEdgeInsets extra = UIEdgeInsetsZero;
    UIEdgeInsets outer = rayContent.view.superview.safeAreaInsets;
    UIViewController *page = rayTabController.selectedViewController;
    if (page != nil && !rayTabsHidden) {
        UIEdgeInsets inner = page.view.safeAreaInsets;
        extra = UIEdgeInsetsMake(MAX(0, inner.top - outer.top), 0, MAX(0, inner.bottom - outer.bottom), 0);
    }
    if (rayNavController != nil) {
        if (fabs(rayNavController.additionalSafeAreaInsets.top - extra.top) > 0.5) {
            rayNavController.additionalSafeAreaInsets = UIEdgeInsetsMake(extra.top, 0, 0, 0);
        }
        if (!rayNavHidden) {
            extra.top = MAX(extra.top, rayNavPage.view.safeAreaInsets.top - outer.top);
        }
    }
    UIEdgeInsets now = rayContent.additionalSafeAreaInsets;
    if (fabs(now.top - extra.top) > 0.5 || fabs(now.bottom - extra.bottom) > 0.5) {
        rayContent.additionalSafeAreaInsets = extra;
    }
}

@implementation RayTabHost
// Los toques son de la página salvo los que caen en la barra: lo que no sea barra es una de las
// vistas que envuelven a la pantalla vacía (la del controlador, la de transición…).
- (UIView *)hitTest:(CGPoint)point withEvent:(UIEvent *)event {
    UIView *hit = [super hitTest:point withEvent:event];
    UIView *page = rayTabController.selectedViewController.view;
    if (hit == nil || hit == self || page == nil || [page isDescendantOfView:hit]) { return nil; }
    return hit;
}
@end

@implementation RayTabPage
- (void)viewSafeAreaInsetsDidChange {
    [super viewSafeAreaInsetsDidChange];
    rayUpdateTabInsets();
}
@end

@implementation RayTabs
// Solo los toques del usuario llegan aquí (también sobre la pestaña ya elegida).
- (void)tabBarController:(UITabBarController *)controller
    didSelectViewController:(UIViewController *)viewController {
    NSUInteger i = [controller.viewControllers indexOfObject:viewController];
    if (i != NSNotFound && i < rayTabTags.count) {
        NSRange rest = [rayLastTabs rangeOfString:@"\x1e"]; // el tag elegido va primero
        if (rest.location != NSNotFound) {
            rayLastTabs = [rayTabTags[i] stringByAppendingString:[rayLastTabs substringFromIndex:rest.location]];
        }
        ray_ui_push_event("tab", 0, rayTabTags[i].UTF8String);
    }
}
- (BOOL)tabBarController:(UITabBarController *)controller
    shouldSelectViewController:(UIViewController *)viewController {
    return viewController.tabBarItem.enabled;
}
@end

// El alto, en puntos, al que se dibuja una imagen propia en la barra (el de un SF Symbol).
static const CGFloat rayTabIconHeight = 25;

// Los bytes de `ray://app/…`, del mismo resolvedor que sirve la página (montajes y embebidos).
static NSData *rayMountedBytes(NSString *url) {
    long long h = ray_ui_scheme_open(url.UTF8String, "GET", NULL, NULL);
    if (h == 0) { return nil; }
    NSMutableData *data = nil;
    if (ray_ui_scheme_status(h) == 200) {
        data = [NSMutableData new];
        const long long cap = 64 * 1024;
        unsigned char *buf = malloc(cap);
        for (long long n; (n = ray_ui_scheme_read(h, buf, cap)) > 0;) { [data appendBytes:buf length:(NSUInteger)n]; }
        free(buf);
    }
    ray_ui_scheme_close(h);
    return data;
}

// El icono de un control nativo. `icon` lista formas separadas por `|` y gana la primera que
// este sistema entiende: `sf:<nombre>` (SF Symbol), `ray://app/<ruta>` (un recurso montado) o
// la ruta de un archivo. Una imagen propia es una plantilla (cuenta su transparencia; el color
// lo pone el sistema) y se dibuja a 25 pt de alto, tenga los píxeles que tenga.
static UIImage *rayNativeIcon(NSString *icon, NSString *what) {
    // Las imágenes ya leídas y escaladas: cada `nav_bar` y cada menú las pide todas otra vez,
    // en el hilo principal.
    // Vale mientras los bytes sean los mismos: un recurso montado puede cambiar.
    static NSCache<NSString *, NSArray *> *cache; // forma → [bytes, imagen]
    if (cache == nil) { cache = [NSCache new]; }
    for (NSString *form in [icon componentsSeparatedByString:@"|"]) {
        if (form.length == 0) { continue; }
        if ([form hasPrefix:@"sf:"]) {
            UIImage *symbol = [UIImage systemImageNamed:[form substringFromIndex:3]];
            if (symbol != nil) { return symbol; }
            continue;
        }
        NSData *data = [form hasPrefix:@"ray://"] ? rayMountedBytes(form) : [NSData dataWithContentsOfFile:form];
        NSArray *cached = [cache objectForKey:form];
        if (cached != nil && data != nil && [(NSData *)cached[0] isEqualToData:data]) { return cached[1]; }
        UIImage *raw = data != nil ? [UIImage imageWithData:data] : nil;
        if (raw == nil || raw.size.height <= 0) { continue; }
        CGFloat scale = raw.size.height * raw.scale / rayTabIconHeight;
        UIImage *image = [[UIImage imageWithCGImage:raw.CGImage scale:scale orientation:raw.imageOrientation]
            imageWithRenderingMode:UIImageRenderingModeAlwaysTemplate];
        [cache setObject:@[data, image] forKey:form];
        return image;
    }
    if (icon.length > 0) { // pedía icono y ninguna forma sirve aquí: que no pase en silencio
        NSLog(@"[ray] ui: no usable icon for a %@ in '%@' (sf:<symbol>, ray://app/<path> or an image file)", what, icon);
    }
    return nil;
}

static void rayRemoveTabBar(void) {
    if (rayTabController != nil) {
        [rayTabController willMoveToParentViewController:nil];
        [rayTabHost removeFromSuperview];
        [rayTabController removeFromParentViewController];
    }
    rayTabController = nil;
    rayTabHost = nil;
    rayTabsDelegate = nil;
    rayTabTags = nil;
    rayTabLook = nil;
    rayTabsHidden = NO; // una barra nueva nace a la vista
    rayUpdateTabInsets();
}

// Crea la barra o la actualiza con `spec` (vacío = quitarla). Sin escena todavía, queda
// guardada y se aplica al conectar.
static void rayApplyTabBar(NSString *spec) {
    rayLastTabs = spec;
    UIViewController *root = rayWebView.window.rootViewController;
    if (root == nil) { return; }
    NSArray<NSString *> *records = [spec componentsSeparatedByString:@"\x1e"];
    if (spec.length == 0 || records.count < 2) {
        rayRemoveTabBar();
        return;
    }
    NSUInteger count = records.count - 1;
    if (rayTabController == nil) {
        rayTabController = [UITabBarController new];
        rayTabsDelegate = [RayTabs new];
        rayTabController.delegate = rayTabsDelegate;
        rayTabController.view.backgroundColor = UIColor.clearColor;
        rayTabHost = [[RayTabHost alloc] initWithFrame:root.view.bounds];
        rayTabHost.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        rayTabHost.hidden = rayTabsHidden;
        [root addChildViewController:rayTabController];
        rayTabController.view.frame = rayTabHost.bounds;
        rayTabController.view.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        [rayTabHost addSubview:rayTabController.view];
        [root.view addSubview:rayTabHost];
        [rayTabController didMoveToParentViewController:root];
    }
    // Los títulos y los iconos van puestos ANTES de entregar las pantallas a la barra: UIKit mide
    // cada botón al crearlo, y cambiarlos después dejaba los títulos cortados («Ho…») y a
    // distinta altura. Si no cambian (solo la selección, un badge o `enabled`), las pantallas se
    // conservan y no hay parpadeo.
    NSMutableArray<NSString *> *tags = [NSMutableArray new];
    NSMutableArray<NSArray<NSString *> *> *items = [NSMutableArray new];
    NSMutableString *look = [NSMutableString new];
    NSUInteger selected = 0;
    for (NSUInteger i = 0; i < count; i++) {
        NSArray<NSString *> *f = [records[i + 1] componentsSeparatedByString:@"\x1f"];
        NSString *(^field)(NSUInteger) = ^NSString *(NSUInteger n) { return n < f.count ? f[n] : @""; };
        [items addObject:@[field(0), field(1), field(2), field(3), field(4)]];
        [tags addObject:field(0)];
        if ([field(0) isEqualToString:records[0]]) { selected = i; }
        [look appendFormat:@"%@\x1f%@\x1e", field(1), field(2)];
    }
    if (![look isEqualToString:rayTabLook]) {
        NSMutableArray<UIViewController *> *pages = [NSMutableArray new];
        for (NSUInteger i = 0; i < count; i++) {
            UIViewController *page = [RayTabPage new];
            page.view.backgroundColor = UIColor.clearColor;
            page.view.userInteractionEnabled = NO;
            // El scroll de verdad es el de la página: UIKit lo observa para decidir el fondo de
            // la barra (transparente al final del contenido, material cuando hay algo debajo).
            [page setContentScrollView:rayWebView.scrollView forEdge:NSDirectionalRectEdgeBottom];
            page.tabBarItem = [[UITabBarItem alloc] initWithTitle:items[i][1] image:rayNativeIcon(items[i][2], @"tab") tag:(NSInteger)i];
            [pages addObject:page];
        }
        [rayTabController setViewControllers:pages animated:NO];
        rayTabLook = look;
    }
    for (NSUInteger i = 0; i < count; i++) {
        UITabBarItem *item = rayTabController.viewControllers[i].tabBarItem;
        item.badgeValue = items[i][3].length > 0 ? items[i][3] : nil;
        item.enabled = ![items[i][4] isEqualToString:@"0"];
    }
    rayTabTags = tags;
    rayTabController.selectedIndex = selected;
    [rayTabHost setNeedsLayout];
    [rayTabHost layoutIfNeeded];
    rayUpdateTabInsets();
}

static void raySetTabBarHidden(BOOL hidden) {
    rayTabsHidden = hidden;
    rayTabHost.hidden = hidden;
    rayUpdateTabInsets();
}

// ── ray-elements #519: el menú contextual del SISTEMA (`ui.popup_menu_at`) ─────────────────────
// Un UIMenu de verdad, abierto por programa: UIKit solo presenta un UIMenu desde un control, así
// que el ancla es un botón invisible de 1 pt en el punto pedido, con el menú como acción
// primaria (`performPrimaryAction`, iOS 17.4+). La elección vuelve como evento ("menu", 0, tag).
static UIButton *rayMenuAnchor;

// Los items de `records[*index…]` con profundidad `depth`, como hijos de un UIMenu. Un
// separador parte el nivel en grupos, que UIKit dibuja con su línea (menús «inline»).
static NSArray<UIMenuElement *> *rayMenuLevel(NSArray<NSString *> *records, NSUInteger *index, NSInteger depth, const char *event) {
    NSMutableArray<NSMutableArray<UIMenuElement *> *> *groups = [NSMutableArray arrayWithObject:[NSMutableArray new]];
    while (*index < records.count) {
        NSArray<NSString *> *f = [records[*index] componentsSeparatedByString:@"\x1f"];
        NSString *(^field)(NSUInteger) = ^NSString *(NSUInteger n) { return n < f.count ? f[n] : @""; };
        if (field(0).integerValue < depth) { break; }
        (*index)++;
        NSString *kind = field(1);
        if ([kind isEqualToString:@"s"]) {
            [groups addObject:[NSMutableArray new]];
            continue;
        }
        UIImage *image = rayNativeIcon(field(4), @"menu item");
        if ([kind isEqualToString:@"m"]) {
            NSArray<UIMenuElement *> *children = rayMenuLevel(records, index, depth + 1, event);
            [groups.lastObject addObject:[UIMenu menuWithTitle:field(3) image:image identifier:nil options:0 children:children]];
            continue;
        }
        NSString *tag = field(2);
        UIAction *action = [UIAction actionWithTitle:field(3) image:image identifier:nil handler:^(UIAction *a) {
          ray_ui_push_event(event, 0, tag.UTF8String);
        }];
        if ([field(5) isEqualToString:@"0"]) { action.attributes = UIMenuElementAttributesDisabled; }
        if ([field(6) isEqualToString:@"1"]) { action.state = UIMenuElementStateOn; }
        [groups.lastObject addObject:action];
    }
    if (groups.count == 1) { return groups[0]; }
    NSMutableArray<UIMenuElement *> *out = [NSMutableArray new];
    for (NSArray<UIMenuElement *> *group in groups) {
        if (group.count > 0) {
            [out addObject:[UIMenu menuWithTitle:@"" image:nil identifier:nil options:UIMenuOptionsDisplayInline children:group]];
        }
    }
    return out;
}

// El ancla del menú: un botón de 1 pt en el punto pedido, que se queda en la página hasta el
// menú siguiente. No recibe toques (el menú se abre por programa): un toque en ese mismo punto,
// que es donde el usuario acaba de tocar, es de la página y no reabre el menú anterior.
@interface RayMenuAnchor : UIButton
@end

@implementation RayMenuAnchor
- (BOOL)pointInside:(CGPoint)point withEvent:(UIEvent *)event {
    return NO;
}
@end

// Abre el menú de `spec` (el punto primero, luego los items aplanados). Devuelve el error, o nil.
static NSString *rayPopupMenu(NSString *spec) {
    if (rayWebView == nil) { return @"ui: no window to show the menu"; }
    if (@available(iOS 17.4, *)) {
        NSArray<NSString *> *records = [spec componentsSeparatedByString:@"\x1e"];
        NSArray<NSString *> *point = [records[0] componentsSeparatedByString:@"\x1f"];
        if (point.count < 2) { return @"ui: malformed popup position"; }
        [rayMenuAnchor removeFromSuperview];
        rayMenuAnchor = [RayMenuAnchor buttonWithType:UIButtonTypeCustom];
        rayMenuAnchor.frame = CGRectMake(point[0].doubleValue, point[1].doubleValue, 1, 1);
        rayMenuAnchor.accessibilityElementsHidden = YES;
        NSUInteger index = 1;
        rayMenuAnchor.menu = [UIMenu menuWithTitle:@"" children:rayMenuLevel(records, &index, 0, "menu")];
        rayMenuAnchor.showsMenuAsPrimaryAction = YES;
        [rayWebView addSubview:rayMenuAnchor];
        [rayMenuAnchor performPrimaryAction];
        return nil;
    }
    return @"ui: a native menu needs iOS 17.4 or newer";
}

// ── ray-elements #519: la barra de navegación del SISTEMA (`ui.nav_bar`) ───────────────────────
// Un UINavigationController de verdad, superpuesto al webview como la barra de pestañas: su
// única pantalla está vacía y es transparente, y solo la barra recibe toques. Lo que tapa se
// suma a la zona segura de la página (`rayUpdateTabInsets`). El programa la pide con la petición
// `nav_bar`: tres secciones separadas por U+001D — la cabecera
// (`título·large·back·search·texto`), los botones de la izquierda y los de la derecha. Los
// toques vuelven como eventos: ("nav", 0, tag), ("back", 0, "") y ("search", 0, texto).
@implementation RayNavHost
- (UIView *)hitTest:(CGPoint)point withEvent:(UIEvent *)event {
    UIView *hit = [super hitTest:point withEvent:event];
    UIView *page = rayNavPage.view;
    if (hit == nil || hit == self || page == nil || [page isDescendantOfView:hit]) { return nil; }
    return hit;
}
@end

@implementation RayNavPage
- (void)viewSafeAreaInsetsDidChange {
    [super viewSafeAreaInsetsDidChange];
    rayUpdateTabInsets();
}
@end

@interface RayNav : NSObject <UISearchResultsUpdating>
@property (copy, nonatomic) NSString *lastSearch;
@end

static RayNav *rayNavTarget;
static NSArray<NSString *> *rayNavTags; // el tag de cada botón, por su `tag` numérico
static NSString *rayLastNav;            // la última barra pedida (reconexión de escena)
// `ui.set_appearance`: el estilo de la ventana, que siguen todas las piezas nativas (y la página,
// en su `prefers-color-scheme`, como en el escritorio).
static UIUserInterfaceStyle rayAppearance = UIUserInterfaceStyleUnspecified;
// `ui.set_accent`: el tinte de la ventana, que heredan la pestaña elegida, los botones de la
// barra de navegación (hasta iOS 18; iOS 26 los dibuja monocromos) y los de las alertas
// (nil = el del `AccentColor` del catálogo, `[app] accent`, o el del sistema).
static UIColor *rayAccent;

@implementation RayNav
- (void)button:(UIBarButtonItem *)sender {
    if (sender.tag >= 0 && (NSUInteger)sender.tag < rayNavTags.count) {
        ray_ui_push_event("nav", 0, rayNavTags[(NSUInteger)sender.tag].UTF8String);
    }
}
- (void)back:(id)sender {
    ray_ui_push_event("back", 0, "");
}
// UIKit llama aquí con cada cambio del texto, y también al activar y cancelar la búsqueda: solo
// un texto distinto del último produce el evento.
- (void)updateSearchResultsForSearchController:(UISearchController *)controller {
    NSString *text = controller.searchBar.text ?: @"";
    if ([text isEqualToString:(self.lastSearch ?: @"")]) { return; }
    self.lastSearch = text;
    ray_ui_push_event("search", 0, text.UTF8String);
}
@end

// Los botones de un lado de la barra (`section`: los items aplanados, cada uno tras U+001E). Un
// item con icono lo muestra, sin él muestra su título; un submenú es un botón que abre su menú.
static NSArray<UIBarButtonItem *> *rayNavButtons(NSString *section, NSMutableArray<NSString *> *tags) {
    NSMutableArray<NSString *> *records = [NSMutableArray new];
    for (NSString *r in [section componentsSeparatedByString:@"\x1e"]) {
        if (r.length > 0) { [records addObject:r]; }
    }
    NSMutableArray<UIBarButtonItem *> *out = [NSMutableArray new];
    NSUInteger index = 0;
    while (index < records.count) {
        NSArray<NSString *> *f = [records[index] componentsSeparatedByString:@"\x1f"];
        NSString *(^field)(NSUInteger) = ^NSString *(NSUInteger n) { return n < f.count ? f[n] : @""; };
        index++;
        UIImage *image = rayNativeIcon(field(4), @"nav bar button");
        UIBarButtonItem *button;
        if ([field(1) isEqualToString:@"m"]) {
            UIMenu *menu = [UIMenu menuWithTitle:@"" children:rayMenuLevel(records, &index, 1, "nav")];
            button = image != nil ? [[UIBarButtonItem alloc] initWithImage:image menu:menu]
                                  : [[UIBarButtonItem alloc] initWithTitle:field(3) menu:menu];
        } else {
            button = image != nil
                ? [[UIBarButtonItem alloc] initWithImage:image style:UIBarButtonItemStylePlain target:rayNavTarget action:@selector(button:)]
                : [[UIBarButtonItem alloc] initWithTitle:field(3) style:UIBarButtonItemStylePlain target:rayNavTarget action:@selector(button:)];
            button.tag = (NSInteger)tags.count;
            [tags addObject:field(2)];
        }
        button.accessibilityLabel = field(3);
        button.enabled = ![field(5) isEqualToString:@"0"];
        [out addObject:button];
    }
    return out;
}

static void rayRemoveNavBar(void) {
    if (rayNavController != nil) {
        [rayNavController willMoveToParentViewController:nil];
        [rayNavHost removeFromSuperview];
        [rayNavController removeFromParentViewController];
    }
    rayNavController = nil;
    rayNavHost = nil;
    rayNavPage = nil;
    rayNavTags = nil;
    rayNavHidden = NO; // una barra nueva nace a la vista
    rayUpdateTabInsets();
}

// Crea la barra o la actualiza con `spec` (nil = quitarla). Sin escena todavía, queda guardada
// y se aplica al conectar.
static void rayApplyNavBar(NSString *spec) {
    rayLastNav = spec;
    UIViewController *root = rayWebView.window.rootViewController;
    if (root == nil) {
        if (spec == nil) { rayNavHidden = NO; } // quitada sin escena: la siguiente nace a la vista
        return;
    }
    if (spec == nil) {
        rayRemoveNavBar();
        return;
    }
    NSArray<NSString *> *sections = [spec componentsSeparatedByString:@"\x1d"];
    NSArray<NSString *> *head = [sections[0] componentsSeparatedByString:@"\x1f"];
    NSString *(^field)(NSUInteger) = ^NSString *(NSUInteger n) { return n < head.count ? head[n] : @""; };
    if (rayNavController == nil) {
        if (rayNavTarget == nil) { rayNavTarget = [RayNav new]; }
        rayNavTarget.lastSearch = @"";
        rayNavPage = [RayNavPage new];
        rayNavPage.view.backgroundColor = UIColor.clearColor;
        rayNavPage.view.userInteractionEnabled = NO;
        // El scroll de verdad es el de la página: con él UIKit encoge el título grande y decide
        // el fondo de la barra.
        [rayNavPage setContentScrollView:rayWebView.scrollView forEdge:NSDirectionalRectEdgeTop];
        rayNavController = [[UINavigationController alloc] initWithRootViewController:rayNavPage];
        rayNavController.view.backgroundColor = UIColor.clearColor;
        rayNavHost = [[RayNavHost alloc] initWithFrame:root.view.bounds];
        rayNavHost.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        rayNavHost.hidden = rayNavHidden;
        [root addChildViewController:rayNavController];
        rayNavController.view.frame = rayNavHost.bounds;
        rayNavController.view.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        [rayNavHost addSubview:rayNavController.view];
        [root.view addSubview:rayNavHost];
        [rayNavController didMoveToParentViewController:root];
    }
    UINavigationItem *item = rayNavPage.navigationItem;
    item.title = field(0);
    BOOL large = [field(1) isEqualToString:@"1"];
    rayNavController.navigationBar.prefersLargeTitles = large;
    item.largeTitleDisplayMode = large ? UINavigationItemLargeTitleDisplayModeAlways : UINavigationItemLargeTitleDisplayModeNever;
    NSMutableArray<NSString *> *tags = [NSMutableArray new];
    NSMutableArray<UIBarButtonItem *> *left = [NSMutableArray new];
    if ([field(2) isEqualToString:@"1"]) {
        UIBarButtonItem *back = [[UIBarButtonItem alloc] initWithImage:[UIImage systemImageNamed:@"chevron.backward"]
                                                                 style:UIBarButtonItemStylePlain target:rayNavTarget action:@selector(back:)];
        // «Atrás» en el idioma del sistema: el texto de UIKit para su propio botón.
        back.accessibilityLabel = [[NSBundle bundleForClass:UINavigationBar.class] localizedStringForKey:@"Back" value:@"Back" table:nil];
        [left addObject:back];
    }
    [left addObjectsFromArray:rayNavButtons(sections.count > 1 ? sections[1] : @"", tags)];
    NSArray<UIBarButtonItem *> *right = rayNavButtons(sections.count > 2 ? sections[2] : @"", tags);
    rayNavTags = tags;
    item.leftBarButtonItems = left;
    // UIKit cuenta los de la derecha desde el borde: se invierten para leerlos en el orden pedido.
    item.rightBarButtonItems = right.reverseObjectEnumerator.allObjects;
    if ([field(3) isEqualToString:@"1"]) {
        if (item.searchController == nil) {
            UISearchController *search = [[UISearchController alloc] initWithSearchResultsController:nil];
            search.searchResultsUpdater = rayNavTarget;
            search.obscuresBackgroundDuringPresentation = NO; // los resultados son la página
            item.searchController = search;
            item.hidesSearchBarWhenScrolling = NO;
            // Siempre arriba, bajo el título. iOS 26 la bajaría al pie de la pantalla, donde
            // esta barra (que no es hija de la de pestañas) taparía a la de pestañas.
            if (@available(iOS 16.0, *)) { // en iOS 15 ya va bajo el título
                item.preferredSearchBarPlacement = UINavigationItemSearchBarPlacementStacked;
            }
        }
        item.searchController.searchBar.placeholder = field(4).length > 0 ? field(4) : nil;
    } else {
        item.searchController = nil;
        rayNavTarget.lastSearch = @"";
    }
    [rayNavHost setNeedsLayout];
    [rayNavHost layoutIfNeeded];
    rayUpdateTabInsets();
}

static void raySetNavBarHidden(BOOL hidden) {
    rayNavHidden = hidden;
    rayNavHost.hidden = hidden;
    rayUpdateTabInsets();
}

// ── ray-remote #507: el diálogo de mensaje del SISTEMA (`ui.message`, `ui.alert`, `ui.confirm`) ──
// Un UIAlertController: `spec` es `título·texto·estilo` y un registro por botón. La respuesta es
// el índice del botón pulsado. Con dos o más, el último es el de cancelar (el estilo que iOS
// destaca), como pide `ui.message`: «put Cancel last». iOS no pone icono: el estilo no cambia nada.
// Presentar algo mientras otra cosa se abre o se cierra (un menú, un selector, otra alerta) no
// funciona: UIKit lo descarta sin avisar, y `ui.message` esperaría para siempre. Típico: el
// usuario elige «Borrar» en un menú y el programa pide confirmación en el acto. Se espera a
// que la transición acabe (hasta unos 3 s).
static void rayWhenSettled(int attempt, void (^block)(void)) {
    BOOL busy = NO;
    for (UIViewController *c = rayWebView.window.rootViewController; c != nil && !busy; c = c.presentedViewController) {
        busy = c.isBeingDismissed || c.isBeingPresented;
    }
    if (busy && attempt < 30) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.1 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
          rayWhenSettled(attempt + 1, block);
        });
        return;
    }
    block();
}

static NSMutableDictionary<NSNumber *, NSNumber *> *rayOpenMessages; // id → índice de cancelar

// La escena se va con alertas en pantalla: cada una contesta con su último botón (el de
// cancelar), que es lo que ve el programa cuando el usuario la descarta. Sin esto `ui.message`,
// que espera sin plazo, dejaría colgado al hilo del programa.
static void rayAnswerOpenMessages(void) {
    NSDictionary<NSNumber *, NSNumber *> *open = [rayOpenMessages copy];
    [rayOpenMessages removeAllObjects];
    for (NSNumber *key in open) {
        ray_ui_request_result(key.longLongValue, open[key].stringValue.UTF8String, NULL);
    }
}

// La alerta se presenta sobre lo que haya encima (un menú abierto, la búsqueda activa); si eso
// se cierra, se la lleva sin llamar a ningún botón. Se vigila: vista dos veces seguidas sin
// presentador y sin respuesta, contesta con el botón de cancelar.
static void rayWatchMessage(long long id, __weak UIAlertController *alert, int gone) {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.5 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
      NSNumber *cancel = rayOpenMessages[@(id)];
      if (cancel == nil) { return; } // ya contestó
      UIAlertController *shown = alert;
      BOOL missing = shown == nil || (shown.presentingViewController == nil && !shown.isBeingPresented);
      if (missing && gone >= 1) {
          [rayOpenMessages removeObjectForKey:@(id)];
          ray_ui_request_result(id, cancel.stringValue.UTF8String, NULL);
          return;
      }
      rayWatchMessage(id, shown, missing ? gone + 1 : 0);
    });
}

static void rayMessage(long long id, NSString *spec) {
    UIViewController *top = rayWebView.window.rootViewController;
    while (top.presentedViewController != nil) { top = top.presentedViewController; }
    // Sin ventana, UIKit no presenta nada y tampoco avisa.
    if (top == nil || top.view.window == nil) {
        ray_ui_request_result(id, NULL, "ui: no window to show the message");
        return;
    }
    NSArray<NSString *> *records = [spec componentsSeparatedByString:@"\x1e"];
    NSArray<NSString *> *head = [records[0] componentsSeparatedByString:@"\x1f"];
    NSString *title = head.count > 0 ? head[0] : @"";
    NSString *text = head.count > 1 ? head[1] : @"";
    UIAlertController *alert = [UIAlertController alertControllerWithTitle:title
                                                                   message:(text.length > 0 ? text : nil)
                                                            preferredStyle:UIAlertControllerStyleAlert];
    NSUInteger count = records.count - 1;
    for (NSUInteger i = 0; i < count; i++) {
        UIAlertActionStyle style = (count > 1 && i == count - 1) ? UIAlertActionStyleCancel : UIAlertActionStyleDefault;
        [alert addAction:[UIAlertAction actionWithTitle:records[i + 1] style:style handler:^(UIAlertAction *a) {
          [rayOpenMessages removeObjectForKey:@(id)];
          ray_ui_request_result(id, [NSString stringWithFormat:@"%lu", (unsigned long)i].UTF8String, NULL);
        }]];
    }
    if (rayOpenMessages == nil) { rayOpenMessages = [NSMutableDictionary new]; }
    rayOpenMessages[@(id)] = @(count > 0 ? count - 1 : 0);
    [top presentViewController:alert animated:YES completion:nil];
    if (alert.presentingViewController == nil) { // UIKit no la aceptó: nadie pulsará un botón
        [rayOpenMessages removeObjectForKey:@(id)];
        ray_ui_request_result(id, NULL, "ui: the system could not show the message");
        return;
    }
    rayWatchMessage(id, alert, 0);
}

// ── ray-elements #519: la hoja de compartir del SISTEMA (`ui.share`) ───────────────────────────
// `spec`: el texto y luego un registro por archivo (U+001E). Un texto que es solo una URL http(s)
// se comparte como enlace. En el iPad la hoja es un popover y exige un ancla: el pie de la página.
static NSString *rayShare(NSString *spec) {
    UIViewController *top = rayWebView.window.rootViewController;
    while (top.presentedViewController != nil) { top = top.presentedViewController; }
    if (top == nil) { return @"ui: no window to show the share sheet"; }
    NSArray<NSString *> *records = [spec componentsSeparatedByString:@"\x1e"];
    NSMutableArray *items = [NSMutableArray new];
    NSString *text = records[0];
    if (text.length > 0) {
        NSURL *link = [NSURL URLWithString:text];
        BOOL isLink = link != nil && ([link.scheme isEqualToString:@"http"] || [link.scheme isEqualToString:@"https"])
            && [text rangeOfCharacterFromSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].location == NSNotFound;
        [items addObject:(isLink ? (id)link : (id)text)];
    }
    for (NSUInteger i = 1; i < records.count; i++) {
        if (![[NSFileManager defaultManager] isReadableFileAtPath:records[i]]) {
            return [NSString stringWithFormat:@"ui: share: cannot read '%@'", records[i]];
        }
        [items addObject:[NSURL fileURLWithPath:records[i]]];
    }
    UIActivityViewController *sheet = [[UIActivityViewController alloc] initWithActivityItems:items applicationActivities:nil];
    sheet.popoverPresentationController.sourceView = rayWebView;
    sheet.popoverPresentationController.sourceRect =
        CGRectMake(CGRectGetMidX(rayWebView.bounds), CGRectGetMaxY(rayWebView.bounds) - 1, 1, 1);
    // ray-giftcard #555: aquí no se mira `sheet.presentingViewController` tras presentar, como se
    // hace con una alerta: la hoja de compartir se presenta en diferido y en un iPhone sigue en
    // nil en este punto aunque la hoja salga. Lo que impide presentarla se comprueba antes.
    if (top.view.window == nil || top.isBeingDismissed) { return @"ui: the system could not show the share sheet"; }
    [top presentViewController:sheet animated:YES completion:nil];
    return nil;
}

// ray-giftcard #566: ui.authentication_kind — con qué se autenticaría el dueño ahora.
static NSString *rayAuthenticationKind(void) {
    LAContext *ctx = [LAContext new];
    if ([ctx canEvaluatePolicy:LAPolicyDeviceOwnerAuthenticationWithBiometrics error:nil]) {
        return ctx.biometryType == LABiometryTypeTouchID ? @"touch" : @"face";
    }
    return [ctx canEvaluatePolicy:LAPolicyDeviceOwnerAuthentication error:nil] ? @"passcode" : @"none";
}

// ray-giftcard #566: ui.authenticate — el dueño del teléfono, con Face ID o Touch ID y, si
// fallan o no hay, el código. Contesta "1" (se autenticó), "0" (canceló o falló) o un error
// (no se pudo preguntar). El sistema pone su propio diálogo: no hace falta ventana.
static void rayAuthenticate(long long id, NSString *reason) {
    LAContext *ctx = [LAContext new];
    NSError *why = nil;
    if (![ctx canEvaluatePolicy:LAPolicyDeviceOwnerAuthentication error:&why]) {
        // Sin código o sin biometría es «no hay con qué»; lo demás (una restricción de la
        // organización) se dice tal cual, para no mandar a nadie a poner un código que ya tiene.
        if (why == nil || why.code == LAErrorPasscodeNotSet || why.code == LAErrorBiometryNotAvailable || why.code == LAErrorBiometryNotEnrolled) {
            ray_ui_request_result(id, NULL, "ui: this device has no way to authenticate its owner (no passcode, password or biometrics set up)");
        } else {
            NSString *text = [NSString stringWithFormat:@"ui: the system could not authenticate the owner: %@ (LAError %ld)", why.localizedDescription, (long)why.code];
            ray_ui_request_result(id, NULL, text.UTF8String);
        }
        return;
    }
    [ctx evaluatePolicy:LAPolicyDeviceOwnerAuthentication localizedReason:reason reply:^(BOOL ok, NSError *error) {
      // El bloque retiene el contexto hasta que el sistema contesta: soltarlo antes lo
      // invalida y la evaluación acabaría sola, como cancelada.
      (void)ctx;
      if (ok) {
          ray_ui_request_result(id, "1", NULL);
          return;
      }
      switch (error.code) {
          case LAErrorAuthenticationFailed:
          case LAErrorUserCancel:
          case LAErrorUserFallback:
          case LAErrorSystemCancel:
          case LAErrorAppCancel:
              ray_ui_request_result(id, "0", NULL);
              return;
          case LAErrorPasscodeNotSet:
              ray_ui_request_result(id, NULL, "ui: this device has no way to authenticate its owner (no passcode, password or biometrics set up)");
              return;
          default: {
              NSString *text = [NSString stringWithFormat:@"ui: the system could not authenticate the owner: %@ (LAError %ld)", error.localizedDescription, (long)error.code];
              ray_ui_request_result(id, NULL, text.UTF8String);
          }
      }
    }];
}

// Las peticiones del runtime con respuesta (`ray_ui_set_request_handler`): llegan desde el hilo
// del programa, con strings válidos solo durante la llamada.
static void ray_request(long long id, const char *op, const char *arg) {
    NSString *o = [NSString stringWithUTF8String:op]; // copiar: válidos solo durante la llamada
    NSString *a = [NSString stringWithUTF8String:arg];
    /*RAY_ALARM_REQUEST*/
    if ([o isEqualToString:@"tab_bar"] || [o isEqualToString:@"tab_bar_hidden"]) {
        dispatch_async(dispatch_get_main_queue(), ^{
          if ([o isEqualToString:@"tab_bar"]) { rayApplyTabBar(a); } else { raySetTabBarHidden([a isEqualToString:@"1"]); }
          ray_ui_request_result(id, "", NULL);
        });
        return;
    }
    if ([o isEqualToString:@"authenticate"]) { // contesta cuando el usuario termina
        dispatch_async(dispatch_get_main_queue(), ^{ rayAuthenticate(id, a); });
        return;
    }
    if ([o isEqualToString:@"authentication_kind"]) {
        ray_ui_request_result(id, rayAuthenticationKind().UTF8String, NULL);
        return;
    }
    if ([o isEqualToString:@"message"]) { // contesta cuando el usuario pulsa un botón
        dispatch_async(dispatch_get_main_queue(), ^{ rayWhenSettled(0, ^{ rayMessage(id, a); }); });
        return;
    }
    if ([o isEqualToString:@"appearance"]) { // ui.set_appearance: claro/oscuro de las piezas nativas
        dispatch_async(dispatch_get_main_queue(), ^{
          rayAppearance = [a isEqualToString:@"dark"] ? UIUserInterfaceStyleDark
              : [a isEqualToString:@"light"] ? UIUserInterfaceStyleLight : UIUserInterfaceStyleUnspecified;
          rayWebView.window.overrideUserInterfaceStyle = rayAppearance;
          ray_ui_request_result(id, "", NULL);
        });
        return;
    }
    if ([o isEqualToString:@"clipboard_write"]) { // ui.clipboard_write
        dispatch_async(dispatch_get_main_queue(), ^{
          UIPasteboard.generalPasteboard.string = a;
          ray_ui_request_result(id, "", NULL);
        });
        return;
    }
    if ([o isEqualToString:@"clipboard_read"]) { // ui.clipboard_read: iOS pregunta si viene de otra app
        dispatch_async(dispatch_get_main_queue(), ^{
          NSString *text = UIPasteboard.generalPasteboard.string;
          ray_ui_request_result(id, (text ?: @"").UTF8String, NULL);
        });
        return;
    }
    if ([o isEqualToString:@"accent"]) { // ui.set_accent: el color de marca en lo nativo
        dispatch_async(dispatch_get_main_queue(), ^{
          rayAccent = rayColorFromHex(a.UTF8String);
          rayWebView.window.tintColor = rayAccent;
          ray_ui_request_result(id, "", NULL);
        });
        return;
    }
    if ([o hasPrefix:@"nav_bar"]) {
        dispatch_async(dispatch_get_main_queue(), ^{
          if ([o isEqualToString:@"nav_bar"]) {
              rayApplyNavBar(a);
          } else if ([o isEqualToString:@"nav_bar_remove"]) {
              rayApplyNavBar(nil);
          } else {
              raySetNavBarHidden([a isEqualToString:@"1"]);
          }
          ray_ui_request_result(id, "", NULL);
        });
        return;
    }
    if ([o isEqualToString:@"share"]) {
        dispatch_async(dispatch_get_main_queue(), ^{
          rayWhenSettled(0, ^{
            NSString *err = rayShare(a);
            ray_ui_request_result(id, "", err.UTF8String);
          });
        });
        return;
    }
    if ([o isEqualToString:@"popup_menu"]) {
        dispatch_async(dispatch_get_main_queue(), ^{
          rayWhenSettled(0, ^{
            NSString *err = rayPopupMenu(a);
            ray_ui_request_result(id, "", err.UTF8String);
          });
        });
        return;
    }
    ray_ui_request_result(id, NULL, "ui: this shell does not answer that request");
}

@implementation SceneDelegate

- (void)scene:(UIScene *)scene
    willConnectToSession:(UISceneSession *)session
                 options:(UISceneConnectionOptions *)connectionOptions {
    UIWindowScene *windowScene = (UIWindowScene *)scene;
    self.window = [[UIWindow alloc] initWithWindowScene:windowScene];
    UIViewController *vc = [UIViewController new];
    // M447 (pepa #334): el color de arranque (`[ios] background`, catálogo LaunchBackground) sigue
    // bajo la página hasta que esta pinta — sin él, el blanco del sistema.
    // Prioridad: el fondo que pidió el programa (reconexión), el color de arranque, el del sistema
    // (el webview es transparente: sin esto una app sin color vería negro donde antes había blanco).
    UIColor *launch = rayLastBackground ?: ([UIColor colorNamed:@"LaunchBackground"] ?: UIColor.systemBackgroundColor);
    self.window.backgroundColor = launch;
    vc.view.backgroundColor = launch;
    // El puente se (re)instala EN CADA conexión de escena — el webview muere y renace
    // con ella (sceneDidDisconnect lo anula), así que esto va fuera del dispatch_once.
    WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
    // ray-giftcard #559: en el iPhone es NO por defecto y WebKit ignora `playsinline`: un
    // <video> (la cámara de getUserMedia) se abría en el reproductor a pantalla completa.
    cfg.allowsInlineMediaPlayback = YES;
    [cfg setURLSchemeHandler:[RaySchemeHandler new] forURLScheme:@"ray"]; // ray://app/…
    [cfg.userContentController addScriptMessageHandler:[RayMsgHandler new] name:@"ray"];
    [cfg.userContentController
        addUserScript:[[WKUserScript alloc] initWithSource:rayJsShim
                                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                                          forMainFrameOnly:YES]];
    [cfg.userContentController addScriptMessageHandler:[RayLogHandler new] name:@"rayLog"];
    [cfg.userContentController
        addUserScript:[[WKUserScript alloc] initWithSource:rayLogShim
                                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                                          forMainFrameOnly:YES]];
    rayWebView = [[WKWebView alloc] initWithFrame:vc.view.bounds configuration:cfg];
    if (rayUIDelegate == nil) { rayUIDelegate = [RayUIDelegate new]; }
    rayWebView.UIDelegate = rayUIDelegate; // ray-giftcard #567: la cámara sin la pregunta de WebKit
    // pepa #328: UIKit ajustaba los insets del scroll por las zonas seguras y WebKit encogía el
    // viewport (759 pt en vez de 852 con la isla dinámica): la página ya reserva las zonas con
    // env(safe-area-inset-*) y viewport-fit=cover, así que el webview ocupa la pantalla entera.
    rayWebView.scrollView.contentInsetAdjustmentBehavior = UIScrollViewContentInsetAdjustmentNever;
    // pepa #334: el webview es transparente — el fondo lo pone la vista (color de arranque o el
    // `WindowOptions.background` del programa), nunca el blanco por defecto de WebKit.
    rayWebView.opaque = NO;
    rayWebView.backgroundColor = UIColor.clearColor;
    rayWebView.scrollView.backgroundColor = UIColor.clearColor;
    /*RAY_DEVTOOLS*/
    rayWebView.autoresizingMask =
        UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
    // #519: el webview vive en una pantalla hija, para que su zona segura (lo que la página lee
    // con env(safe-area-inset-*)) pueda crecer con la barra de pestañas sin mover la barra.
    rayContent = [UIViewController new];
    rayContent.view.backgroundColor = UIColor.clearColor;
    rayContent.view.frame = vc.view.bounds;
    rayContent.view.autoresizingMask =
        UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
    [vc addChildViewController:rayContent];
    [vc.view addSubview:rayContent.view];
    [rayContent didMoveToParentViewController:vc];
    [rayContent.view addSubview:rayWebView];
    self.window.rootViewController = vc;
    self.window.overrideUserInterfaceStyle = rayAppearance; // reconexión: la apariencia pedida
    self.window.tintColor = rayAccent;                      // y el color de acento
    [self.window makeKeyAndVisible];
    if (rayLastTabs != nil) { rayApplyTabBar(rayLastTabs); } // reconexión: la barra que había
    if (rayLastNav != nil) { rayApplyNavBar(rayLastNav); }
    if (rayLastURL != nil) { // reconexión: el programa ya entregó su URL
        [rayWebView loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:rayLastURL]]];
    }
    static dispatch_once_t rayOnce;
    dispatch_once(&rayOnce, ^{
      // El nombre visible de la app, para la pantalla de emparejamiento de la librería de desarrollo.
      NSString *rayLabel = [[NSBundle mainBundle] objectForInfoDictionaryKey:@"CFBundleDisplayName"]
          ?: [[NSBundle mainBundle] objectForInfoDictionaryKey:@"CFBundleName"];
      if (rayLabel != nil) { setenv("RAY_DEV_APP_NAME", [rayLabel UTF8String], 1); }
      // ray-elements #518: «Reducir transparencia» cambió → evento para el programa. iOS
      // repite el aviso varias veces por cambio: solo sale cuando el valor es otro.
      static BOOL rayReduceTransparency;
      rayReduceTransparency = UIAccessibilityIsReduceTransparencyEnabled();
      [[NSNotificationCenter defaultCenter]
          addObserverForName:UIAccessibilityReduceTransparencyStatusDidChangeNotification
                      object:nil queue:[NSOperationQueue mainQueue]
                  usingBlock:^(NSNotification *note) {
        BOOL now = UIAccessibilityIsReduceTransparencyEnabled();
        if (now == rayReduceTransparency) { return; }
        rayReduceTransparency = now;
        ray_ui_push_event("reduce_transparency", 0, now ? "true" : "false");
      }];
      ray_ui_set_handlers(ray_open, ray_eval);
      ray_ui_set_pick_handler(ray_pick); // M382
      ray_ui_set_request_handler(ray_request);
      ray_ui_shell_capabilities(1023);
      ray_start(); /*RAY_ALARM_STARTED*/
    });
    /*RAY_DEV_LINK_CONNECT*/
}
/*RAY_DEV_LINK_METHOD*/

- (void)sceneDidDisconnect:(UIScene *)scene {
    rayAnswerOpenMessages(); // las alertas mueren con la escena: que el programa no las espere
    if (rayPickDelegate != nil) { // el selector muere con la escena sin avisar a su delegado
        ray_ui_pick_result(rayPickDelegate.pickId, "", NULL);
        rayPickDelegate = nil;
    }
    if (rayNavTarget.lastSearch.length > 0) { // el campo renace vacío: que la página lo sepa
        rayNavTarget.lastSearch = @"";
        ray_ui_push_event("search", 0, "");
    }
    rayWebView = nil; // la vista muere con la escena; el programa sigue
    rayContent = nil;
    rayNavController = nil; // las barras renacen con la escena (rayLastNav, rayLastTabs)
    rayNavHost = nil;
    rayNavPage = nil;
    rayTabController = nil;
    rayTabLook = nil;
    rayTabHost = nil;
}

- (void)sceneDidEnterBackground:(UIScene *)scene {
    ray_ui_push_event("lifecycle", 0, "background");
}

- (void)sceneWillEnterForeground:(UIScene *)scene {
    ray_ui_push_event("lifecycle", 0, "foreground");
}

@end
"#;

/// M448b (IDEAS §122, pepa #341): `std/alarm` en iOS 26+ sobre **AlarmKit**, que solo existe en
/// Swift — la primera pieza Swift del shell, y solo entra al proyecto cuando el programa importa
/// `std/alarm`. Atiende las peticiones `alarm_*` del runtime (el canal genérico de M442,
/// `ray_ui_set_request_handler`), programa con `AlarmManager.shared.schedule` y recibe la
/// respuesta del usuario por dos `LiveActivityIntent` (detener y posponer): la alerta la pinta
/// y la hace sonar el SISTEMA, también con la app cerrada. El id de AlarmKit es un UUID; el del
/// programa es texto: el mapa vive en `UserDefaults` junto a los campos de la alarma. Sin cuenta
/// atrás ni Live Activity propia (no hace falta extensión de widget): posponer es otra alarma
/// de una vez. Todo bajo `#available(iOS 26.0, *)`: con un sistema anterior, `"unsupported"`.
const RAY_ALARM_SWIFT: &str = r#"// Generated by `ray bundle --ios` for std/alarm (AlarmKit, iOS 26+).
import ActivityKit
#if canImport(AlarmKit)
import AlarmKit
#endif
import AppIntents
import Foundation
import SwiftUI

// The runtime's C ABI (the static library of the program) and the shell's "has the program
// started?" flag (SceneDelegate.m).
@_silgen_name("ray_ui_request_result")
private func ray_ui_request_result(_ id: Int64, _ value: UnsafePointer<CChar>?, _ err: UnsafePointer<CChar>?)
@_silgen_name("ray_ui_push_event")
private func ray_ui_push_event(_ kind: UnsafePointer<CChar>, _ window: Int64, _ tag: UnsafePointer<CChar>?)
@_silgen_name("ray_shell_started")
private func ray_shell_started() -> Int32

@objc(RayAlarm) public final class RayAlarm: NSObject {
    static let sep = "\u{1f}"
    static let storeKey = "ray_alarm"
    static let responsesKey = "ray_alarm_responses"
    static let lock = NSLock()

    static func ok(_ id: Int64, _ value: String) {
        value.withCString { ray_ui_request_result(id, $0, nil) }
    }

    static func fail(_ id: Int64, _ message: String) {
        message.withCString { ray_ui_request_result(id, nil, $0) }
    }

    /// A request of std/alarm: `alarm_permission`, `alarm_status`, `alarm_schedule`,
    /// `alarm_cancel`, `alarm_cancel_all`, `alarm_pending` (see ray_runtime::alarm).
    @objc public static func handle(_ id: Int64, op: String, arg: String) {
        #if canImport(AlarmKit)
        if #available(iOS 26.0, *) {
            Task { await RayAlarmKit.handle(id, op: op, arg: arg) }
            return
        }
        #endif
        // No system alarms (iOS before 26, or an SDK without AlarmKit): like the desktop —
        // nothing to cancel or list, and scheduling says why.
        switch op {
        case "alarm_status":
            ok(id, "unsupported")
        case "alarm_cancel", "alarm_cancel_all", "alarm_pending":
            ok(id, "")
        default:
            fail(id, "alarm: system alarms need iOS 26 (AlarmKit); std/notify with sound_name rings once")
        }
    }

    /// The user's answer -> an "alarm" event (`id\taction\tdata`). With the program running, now;
    /// otherwise (the alarm rang with the app closed) it is kept for the next launch.
    static func respond(_ id: String, _ action: String, _ data: String) {
        let tag = "\(id)\t\(action)\t\(data)"
        // The lock orders this against deliverPending: an answer that sees "not started" is
        // stored before the start drains the list, never after.
        lock.lock()
        defer { lock.unlock() }
        var list = UserDefaults.standard.stringArray(forKey: responsesKey) ?? []
        list.append(tag)
        UserDefaults.standard.set(list, forKey: responsesKey)
        if ray_shell_started() != 0 {
            "alarm".withCString { kind in tag.withCString { ray_ui_push_event(kind, 0, $0) } }
            // The stored copy outlives the push by a moment: woken in the background for a
            // button, the process may be suspended and discarded before the program reads its
            // queue — then the answer is still there for the next launch.
            DispatchQueue.global().asyncAfter(deadline: .now() + 2) { forget(tag) }
        }
    }

    static func forget(_ tag: String) {
        lock.lock()
        defer { lock.unlock() }
        var list = UserDefaults.standard.stringArray(forKey: responsesKey) ?? []
        if let i = list.firstIndex(of: tag) {
            list.remove(at: i)
            UserDefaults.standard.set(list, forKey: responsesKey)
        }
    }

    /// When the program starts (SceneDelegate, after ray_start): the answers kept meanwhile, in order.
    @objc public static func deliverPending() {
        lock.lock()
        defer { lock.unlock() }
        let list = UserDefaults.standard.stringArray(forKey: responsesKey) ?? []
        if list.isEmpty { return }
        UserDefaults.standard.removeObject(forKey: responsesKey)
        for tag in list {
            "alarm".withCString { kind in tag.withCString { ray_ui_push_event(kind, 0, $0) } }
        }
    }
}

struct RayAlarmFailure: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

#if canImport(AlarmKit)
@available(iOS 26.0, *)
struct RayAlarmMeta: AlarmMetadata {}

@available(iOS 26.0, *)
enum RayAlarmKit {
    typealias Store = [String: [String: String]]

    static func store() -> Store {
        (UserDefaults.standard.dictionary(forKey: RayAlarm.storeKey) as? Store) ?? [:]
    }

    static func save(_ s: Store) {
        UserDefaults.standard.set(s, forKey: RayAlarm.storeKey)
    }

    static let storeLock = NSLock()

    /// Read-modify-write of the store in one step: requests and intents run concurrently, and
    /// none may write back a snapshot taken before an `await`.
    static func update<T>(_ body: (inout Store) -> T) -> T {
        storeLock.lock()
        defer { storeLock.unlock() }
        var s = store()
        let r = body(&s)
        save(s)
        return r
    }

    static func cancelSystem(_ rec: [String: String]?) {
        for key in ["uuid", "snooze"] {
            if let text = rec?[key], let uuid = UUID(uuidString: text) { try? AlarmManager.shared.cancel(id: uuid) }
        }
    }

    static func statusText() -> String {
        switch AlarmManager.shared.authorizationState {
        case .authorized: return "granted"
        case .denied: return "denied"
        case .notDetermined: return "not_determined"
        @unknown default: return "not_determined"
        }
    }

    static func handle(_ id: Int64, op: String, arg: String) async {
        do {
            switch op {
            case "alarm_status":
                RayAlarm.ok(id, statusText())
            case "alarm_permission":
                do {
                    let state = try await AlarmManager.shared.requestAuthorization()
                    RayAlarm.ok(id, state == .authorized ? "granted" : "denied")
                } catch {
                    // The system cancels the request when the app is not active (launching, or
                    // another app in front); the user's answer, if any, is in the state.
                    let now = statusText()
                    if now != "not_determined" {
                        RayAlarm.ok(id, now)
                    } else {
                        RayAlarm.fail(id, "alarm: the permission request was interrupted (the app must be in the foreground); ask again")
                    }
                }
            case "alarm_schedule":
                RayAlarm.ok(id, try await schedule(arg.components(separatedBy: RayAlarm.sep)))
            case "alarm_cancel":
                cancel(arg.trimmingCharacters(in: .whitespacesAndNewlines))
                RayAlarm.ok(id, "")
            case "alarm_cancel_all":
                for key in store().keys { cancel(key) }
                RayAlarm.ok(id, "")
            case "alarm_pending":
                RayAlarm.ok(id, pending().joined(separator: "\n"))
            default:
                RayAlarm.fail(id, "alarm: unknown op '\(op)'")
            }
        } catch {
            RayAlarm.fail(id, "alarm: \(error.localizedDescription)")
        }
    }

    /// `name[.ext]` -> `name.ext` if the file is in the main bundle (`[ios] sounds`).
    static func soundFile(_ name: String) -> String? {
        if name.isEmpty { return nil }
        // The same rule as std/notify (ray_runtime::notify::bundled_sound): the extension is
        // what follows the LAST dot; without one, these are tried in order.
        var stem = name
        var exts = ["caf", "aiff", "aif", "wav", "m4a", "mp3"]
        if let dot = name.lastIndex(of: "."), dot != name.startIndex {
            stem = String(name[..<dot])
            exts = [String(name[name.index(after: dot)...])]
        }
        for ext in exts where Bundle.main.url(forResource: stem, withExtension: ext) != nil {
            return "\(stem).\(ext)"
        }
        return nil
    }

    /// `at:unix` | `daily:h:m` | `weekly:d,d:h:m` (ISO weekdays: 1 = Monday ... 7 = Sunday).
    static func parseSchedule(_ trigger: String) throws -> Alarm.Schedule {
        let p = trigger.split(separator: ":", omittingEmptySubsequences: false).map(String.init)
        let week: [Locale.Weekday] = [.monday, .tuesday, .wednesday, .thursday, .friday, .saturday, .sunday]
        switch p.first ?? "" {
        case "at":
            guard p.count > 1, let unix = Double(p[1]) else { break }
            return .fixed(Date(timeIntervalSince1970: unix))
        case "daily":
            guard p.count > 2, let h = Int(p[1]), let m = Int(p[2]) else { break }
            return .relative(.init(time: .init(hour: h, minute: m), repeats: .weekly(week)))
        case "weekly":
            guard p.count > 3, let h = Int(p[2]), let m = Int(p[3]) else { break }
            let days = p[1].split(separator: ",").compactMap { Int($0) }.filter { (1...7).contains($0) }.map { week[$0 - 1] }
            if days.isEmpty { break }
            return .relative(.init(time: .init(hour: h, minute: m), repeats: .weekly(days)))
        default:
            break
        }
        throw RayAlarmFailure(message: "bad trigger '\(trigger)'")
    }

    /// The fields of an alarm: trigger, id, title, sound, snooze_minutes, stop_label, data,
    /// max_minutes, snooze_label, action, action_label. AlarmKit has ONE button besides the
    /// system's stop: the alarm's own action takes it when there is one, snooze otherwise.
    static func configuration(_ f: [String], uuid: UUID, schedule: Alarm.Schedule) -> AlarmManager.AlarmConfiguration<RayAlarmMeta> {
        let snooze = Int(f[4].trimmingCharacters(in: .whitespaces)) ?? 0
        let stopText = f[5].isEmpty ? "Stop" : f[5]
        let snoozeText = f.count > 8 && !f[8].isEmpty ? f[8] : "Snooze"
        let text = { (s: String) in LocalizedStringResource(String.LocalizationValue(s)) }
        let stop = AlarmButton(text: text(stopText), textColor: .white, systemImageName: "stop.circle")
        let own = f.count > 9 ? f[9].trimmingCharacters(in: .whitespaces) : ""
        let ownText = f.count > 10 && !f[10].isEmpty ? f[10] : own
        let later = !own.isEmpty
            ? AlarmButton(text: text(ownText), textColor: .white, systemImageName: "checkmark.circle")
            : (snooze > 0 ? AlarmButton(text: text(snoozeText), textColor: .white, systemImageName: "zzz") : nil)
        let alert = AlarmPresentation.Alert(title: text(f[2]), stopButton: stop, secondaryButton: later, secondaryButtonBehavior: later == nil ? nil : .custom)
        let attributes = AlarmAttributes<RayAlarmMeta>(presentation: AlarmPresentation(alert: alert), metadata: RayAlarmMeta(), tintColor: .accentColor)
        let sound: AlertConfiguration.AlertSound = soundFile(f[3]).map { .named($0) } ?? .default
        let opens = f.count > 11 && f[11].trimmingCharacters(in: .whitespaces) == "1"
        let ownIntent: any LiveActivityIntent = opens ? RayAlarmOpenIntent(alarmID: uuid.uuidString) : RayAlarmActionIntent(alarmID: uuid.uuidString)
        let secondary: (any LiveActivityIntent)? = !own.isEmpty
            ? ownIntent
            : (snooze > 0 ? RayAlarmSnoozeIntent(alarmID: uuid.uuidString) : nil)
        return .alarm(schedule: schedule, attributes: attributes, stopIntent: RayAlarmStopIntent(alarmID: uuid.uuidString), secondaryIntent: secondary, sound: sound)
    }

    static func schedule(_ f: [String]) async throws -> String {
        guard f.count >= 8 else { throw RayAlarmFailure(message: "malformed alarm") }
        guard AlarmManager.shared.authorizationState == .authorized else {
            throw RayAlarmFailure(message: "alarms are not authorized for this app (\(statusText()); call request_permission)")
        }
        if !f[3].isEmpty && soundFile(f[3]) == nil {
            throw RayAlarmFailure(message: "sound '\(f[3])' is not in the app bundle (list the file in [ios] sounds of ray.toml and regenerate the shell)")
        }
        let id = f[1]
        let uuid = UUID()
        _ = try await AlarmManager.shared.schedule(id: uuid, configuration: configuration(f, uuid: uuid, schedule: try parseSchedule(f[0])))
        // Scheduling with an existing id replaces it — once the new one is armed: a failure
        // above leaves the old alarm in place.
        let old = update { s -> [String: String]? in
            let before = s[id]
            s[id] = ["uuid": uuid.uuidString, "fields": f.joined(separator: RayAlarm.sep)]
            return before
        }
        cancelSystem(old)
        return id
    }

    static func cancel(_ id: String) {
        let rec = update { s -> [String: String]? in
            let before = s[id]
            s[id] = nil
            return before
        }
        cancelSystem(rec)
    }

    /// The armed alarms, reconciled with the system: a one-shot one that already rang is gone.
    static func pending() -> [String] {
        // Without the system's list there is nothing to reconcile against: keep the records.
        guard let alarms = try? AlarmManager.shared.alarms else { return store().keys.sorted() }
        let live = Set(alarms.map { $0.id.uuidString })
        return update { s -> [String] in
            for (id, rec) in s where !live.contains(rec["uuid"] ?? "") && !live.contains(rec["snooze"] ?? "") {
                s[id] = nil
            }
            return s.keys.sorted()
        }
    }

    /// A button of the system alert (from the intents): `action` is `stop` or `snooze`.
    static func answered(uuid: String, action: String) async {
        // Silence it whatever the store says: with a custom secondary button only this does.
        if let alarm = UUID(uuidString: uuid) { try? AlarmManager.shared.stop(id: alarm) }
        guard let (id, rec) = store().first(where: { $0.value["uuid"] == uuid || $0.value["snooze"] == uuid }) else { return }
        let f = (rec["fields"] ?? "").components(separatedBy: RayAlarm.sep)
        let minutes = f.count > 4 ? (Int(f[4].trimmingCharacters(in: .whitespaces)) ?? 0) : 0
        // The alarm's own button answers with the action the program named.
        let own = f.count > 9 ? f[9].trimmingCharacters(in: .whitespaces) : ""
        let action = action == "custom" ? (own.isEmpty ? "stop" : own) : action
        var next: UUID? = nil
        if action == "snooze" && minutes > 0 && f.count >= 8 {
            let candidate = UUID()
            let again = configuration(f, uuid: candidate, schedule: .fixed(Date().addingTimeInterval(Double(minutes) * 60)))
            if (try? await AlarmManager.shared.schedule(id: candidate, configuration: again)) != nil { next = candidate }
        }
        // A one-shot alarm that is neither snoozed nor repeating is done.
        let oneShot = (f.first ?? "").hasPrefix("at:")
        let kept = update { s -> Bool in
            guard var now = s[id], now["uuid"] == uuid || now["snooze"] == uuid else { return false }
            if now["snooze"] == uuid { now["snooze"] = nil }
            if let next { now["snooze"] = next.uuidString }
            if oneShot && now["snooze"] == nil { s[id] = nil } else { s[id] = now }
            return true
        }
        // Cancelled or replaced while the snooze was being armed: that snooze has no owner.
        if !kept, let next { try? AlarmManager.shared.cancel(id: next) }
        RayAlarm.respond(id, action, f.count > 6 ? f[6] : "")
    }
}

@available(iOS 26.0, *)
struct RayAlarmStopIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Stop alarm"
    static let openAppWhenRun: Bool = false

    @Parameter(title: "Alarm")
    var alarmID: String

    init() {
        self.alarmID = ""
    }

    init(alarmID: String) {
        self.alarmID = alarmID
    }

    func perform() async throws -> some IntentResult {
        await RayAlarmKit.answered(uuid: alarmID, action: "stop")
        return .result()
    }
}

@available(iOS 26.0, *)
struct RayAlarmSnoozeIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Snooze alarm"
    static let openAppWhenRun: Bool = false

    @Parameter(title: "Alarm")
    var alarmID: String

    init() {
        self.alarmID = ""
    }

    init(alarmID: String) {
        self.alarmID = alarmID
    }

    func perform() async throws -> some IntentResult {
        await RayAlarmKit.answered(uuid: alarmID, action: "snooze")
        return .result()
    }
}

@available(iOS 26.0, *)
struct RayAlarmActionIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Answer alarm"
    static let openAppWhenRun: Bool = false

    @Parameter(title: "Alarm")
    var alarmID: String

    init() {
        self.alarmID = ""
    }

    init(alarmID: String) {
        self.alarmID = alarmID
    }

    func perform() async throws -> some IntentResult {
        await RayAlarmKit.answered(uuid: alarmID, action: "custom")
        return .result()
    }
}

/// The alarm's own button when it also opens the app (`action_opens`).
@available(iOS 26.0, *)
struct RayAlarmOpenIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Answer alarm and open"
    static let openAppWhenRun: Bool = true

    @Parameter(title: "Alarm")
    var alarmID: String

    init() {
        self.alarmID = ""
    }

    init(alarmID: String) {
        self.alarmID = alarmID
    }

    func perform() async throws -> some IntentResult {
        await RayAlarmKit.answered(uuid: alarmID, action: "custom")
        return .result()
    }
}
#endif
"#;

/// Info.plist del shell (placeholders de build settings; `UILaunchScreen` vacío = pantalla de
/// lanzamiento por defecto sin storyboard; ATS con local networking como en el .app de mac).
/// M309 (findings #45): la versión mínima de iOS del proyecto generado (`App.xcconfig`) — y la que
/// `ray build --native --target *-apple-ios*` exporta como `IPHONEOS_DEPLOYMENT_TARGET` para que
/// los objetos C de las dependencias (ring) declaren el mismo `minos`.
pub const IOS_DEPLOYMENT_TARGET: &str = "15.0";

const INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>$(EXECUTABLE_NAME)</string>
  <key>CFBundleIdentifier</key><string>$(PRODUCT_BUNDLE_IDENTIFIER)</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>$(PRODUCT_NAME)</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$(MARKETING_VERSION)</string>
  <key>CFBundleVersion</key><string>$(CURRENT_PROJECT_VERSION)</string>
  <key>UILaunchScreen</key><dict/>
  <key>UIApplicationSceneManifest</key>
  <dict>
    <key>UIApplicationSupportsMultipleScenes</key><false/>
    <key>UISceneConfigurations</key>
    <dict>
      <key>UIWindowSceneSessionRoleApplication</key>
      <array>
        <dict>
          <key>UISceneConfigurationName</key><string>Default</string>
          <key>UISceneDelegateClassName</key><string>SceneDelegate</string>
        </dict>
      </array>
    </dict>
  </dict>
  <key>NSAppTransportSecurity</key>
  <dict><key>NSAllowsLocalNetworking</key><true/></dict>
</dict>
</plist>
"#;

/// M309 (findings #51): el Info.plist del shell con las claves extra (`[app.plist]` del ray.toml y
/// `NSLocalNetworkUsageDescription` cuando toca), insertadas antes del cierre del diccionario.
pub fn info_plist(extra: &[(String, crate::manifest::PlistValue)]) -> String {
    info_plist_with(&[], extra)
}

/// El mismo Info.plist con las claves que GENERA el bundle (orientaciones, idiomas) antes de
/// las del proyecto, que mandan si declaran la misma clave. Es el camino de `write_project`.
fn info_plist_with(generated: &[(String, crate::manifest::PlistValue)], extra: &[(String, crate::manifest::PlistValue)]) -> String {
    plist_with(plist_with(INFO_PLIST.to_string(), generated), extra)
}

/// Vuelca `extra` sobre `plist`. Una clave que el shell ya escribe en una sola línea
/// (`CFBundleDevelopmentRegion`, `CFBundleVersion`, las orientaciones…) se SUSTITUYE; el resto
/// se añade al final. M458 (pepa #415): antes se añadía siempre, y el Info.plist salía con la
/// clave dos veces — un diccionario ambiguo donde el valor que gana depende de quién lo lea.
fn plist_with(mut plist: String, extra: &[(String, crate::manifest::PlistValue)]) -> String {
    let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut keys = String::new();
    for (k, v) in extra {
        let value = match v {
            crate::manifest::PlistValue::Str(s) => format!("<string>{}</string>", esc(s)),
            crate::manifest::PlistValue::Bool(true) => "<true/>".to_string(),
            crate::manifest::PlistValue::Bool(false) => "<false/>".to_string(),
            crate::manifest::PlistValue::Array(xs) => {
                let items: String = xs.iter().map(|x| format!("<string>{}</string>", esc(x))).collect();
                format!("<array>{items}</array>")
            }
        };
        let line = format!("  <key>{}</key>{value}\n", esc(k));
        let head = format!("  <key>{}</key>", esc(k));
        // Solo las entradas de UNA línea (clave y valor juntos): las de varias líneas del shell
        // (`UIApplicationSceneManifest`, ATS) son su estructura y no se pisan desde ray.toml.
        let existing = plist.find(&head).and_then(|at| {
            let end = at + plist[at..].find('\n')? + 1;
            (end - 1 > at + head.len()).then_some((at, end))
        });
        match existing {
            Some((at, end)) => plist.replace_range(at..end, &line),
            None => keys.push_str(&line),
        }
    }
    if keys.is_empty() {
        plist
    } else {
        plist.replacen("</dict>\n</plist>", &format!("{keys}</dict>\n</plist>"), 1)
    }
}

/// M458 (pepa #414): las claves de orientación del Info.plist. App Store Connect rechaza una
/// app de iPad con multitarea que no declare las cuatro orientaciones o pantalla completa, y el
/// shell no declaraba ninguna. Sin `[ios] orientations`: en el iPhone, vertical y los dos
/// apaisados; en el iPad, las cuatro. Con ellas: las elegidas en los dos, y en el iPad
/// `UIRequiresFullScreen` si no son las cuatro.
fn orientation_keys(devices: &[String], orientations: &[String]) -> Vec<(String, crate::manifest::PlistValue)> {
    use crate::manifest::PlistValue;
    let ios_name = |o: &str| match o {
        "portrait" => "UIInterfaceOrientationPortrait",
        "upside_down" => "UIInterfaceOrientationPortraitUpsideDown",
        "landscape_left" => "UIInterfaceOrientationLandscapeLeft",
        _ => "UIInterfaceOrientationLandscapeRight",
    };
    let names = |list: &[&str]| PlistValue::Array(list.iter().map(|o| ios_name(o).to_string()).collect());
    let chosen: Vec<&str> = orientations.iter().map(String::as_str).collect();
    let has = |d: &str| devices.is_empty() || devices.iter().any(|x| x == d);
    let mut keys = Vec::new();
    if has("iphone") {
        let phone: &[&str] = if chosen.is_empty() { &["portrait", "landscape_left", "landscape_right"] } else { &chosen };
        keys.push(("UISupportedInterfaceOrientations".to_string(), names(phone)));
    }
    if has("ipad") {
        let all = ["portrait", "upside_down", "landscape_left", "landscape_right"];
        let pad: &[&str] = if chosen.is_empty() { &all } else { &chosen };
        keys.push(("UISupportedInterfaceOrientations~ipad".to_string(), names(pad)));
        if !all.iter().all(|o| pad.contains(o)) {
            keys.push(("UIRequiresFullScreen".to_string(), PlistValue::Bool(true)));
        }
    }
    keys
}

/// M458 (pepa #413): el manifiesto de privacidad del shell. Apple lo exige a toda app que use
/// una «required reason API», y el runtime de raylang usa una que la app no controla:
/// `stat`/`fstat` (marcas de tiempo de archivos, razón C617.1: archivos del contenedor de la
/// app). No rastrea ni recoge datos. `[ios] privacy_manifest` lo sustituye por uno propio.
pub const PRIVACY_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>NSPrivacyTracking</key><false/>
  <key>NSPrivacyTrackingDomains</key><array/>
  <key>NSPrivacyCollectedDataTypes</key><array/>
  <key>NSPrivacyAccessedAPITypes</key>
  <array>
    <dict>
      <key>NSPrivacyAccessedAPIType</key><string>NSPrivacyAccessedAPICategoryFileTimestamp</string>
      <key>NSPrivacyAccessedAPITypeReasons</key><array><string>C617.1</string></array>
    </dict>
  </array>
</dict>
</plist>
"#;

/// M458 (pepa #417): el `InfoPlist.strings` de un idioma (`"Clave" = "texto";`).
fn info_plist_strings(keys: &[(String, String)]) -> String {
    let esc = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    keys.iter().map(|(k, v)| format!("\"{}\" = \"{}\";\n", esc(k), esc(v))).collect()
}

/// M151 (raydesk #9): la firma que el xcconfig generado debe llevar. `team` viene de
/// `[ios] development_team` en ray.toml o, en su defecto, PRESERVADA del `App.xcconfig`
/// anterior (Xcode la escribe ahí al elegir el equipo; regenerar la borraba en cada bundle).
#[derive(Default, Clone)]
pub struct Signing {
    pub team: Option<String>,
    pub style: Option<String>,
}

impl Signing {
    /// Resuelve la firma final: el manifest manda; lo preservado rellena; con team y sin
    /// estilo, `Automatic` (lo que Xcode escribe al elegir equipo en Signing & Teams).
    pub fn resolve(manifest_team: Option<&str>, previous: &Signing) -> Signing {
        let team = manifest_team.map(str::to_string).or_else(|| previous.team.clone());
        let style = previous.style.clone().or_else(|| team.as_ref().map(|_| "Automatic".to_string()));
        Signing { team, style }
    }

    /// Extrae `DEVELOPMENT_TEAM`/`CODE_SIGN_STYLE` de un `App.xcconfig` existente (primer match
    /// de cada clave; formato `CLAVE = valor` del propio generador y de Xcode).
    pub fn from_xcconfig(text: &str) -> Signing {
        let grab = |key: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, v)| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Signing { team: grab("DEVELOPMENT_TEAM"), style: grab("CODE_SIGN_STYLE") }
    }
}

/// Las opciones del shell generado (M324): icono en el catálogo (ray808 #15) y audio en
/// segundo plano (ray808 #18); `devtools` = M231.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShellOptions {
    pub devtools: bool,
    pub icon: bool,
    pub background_audio: bool,
    /// M447 (pepa #334): el catálogo trae el color `LaunchBackground` (`[ios] background`).
    pub launch_color: bool,
    /// pepa #525: el catálogo trae el color `AccentColor` (`[app] accent`).
    pub accent_color: bool,
    /// M447 (pepa #336): `[ios] audio_session` — `"playback"` o `"playback_mix"` (MixWithOthers);
    /// M463: `"play_and_record"`, la que permite grabar.
    pub audio_session: Option<String>,
    /// M447 (pepa #331): archivos de `[ios] sounds`, copiados a `Shell/` y a la fase Resources.
    pub sounds: Vec<std::path::PathBuf>,
    /// M448b (IDEAS §122): el programa importa `std/alarm` → `RayAlarm.swift` (AlarmKit, iOS 26)
    /// entra al target y el shell atiende las peticiones `alarm_*`.
    pub alarm: bool,
    /// M458 (pepa #412): `[app] build` → `CURRENT_PROJECT_VERSION` (`CFBundleVersion`). `None` = 1.
    pub build: Option<u32>,
    /// M458 (pepa #414): `[ios] devices` (`iphone`, `ipad`; vacío = los dos) y `[ios] orientations`.
    pub devices: Vec<String>,
    pub orientations: Vec<String>,
    /// M458 (pepa #413): un `PrivacyInfo.xcprivacy` propio (`[ios] privacy_manifest`); sin él va
    /// el del runtime ([`PRIVACY_MANIFEST`]).
    pub privacy_manifest: Option<std::path::PathBuf>,
    /// M458 (pepa #417): `[app.plist.<idioma>]` → `<idioma>.lproj/InfoPlist.strings`.
    pub localizations: Vec<(String, Vec<(String, String)>)>,
    /// M330 D5: el shell de DESARROLLO registra este esquema URL (su bundle id) y entrega a la
    /// librería de desarrollo (`ray_dev_link`) toda URL con él — el QR de `ray dev --device`
    /// escaneado con la cámara del sistema abre exactamente esta app.
    pub url_scheme: Option<String>,
}

/// El xcconfig: TODO lo afinable vive aquí (el pbxproj solo lo referencia). La elección del
/// `.a` por SDK es la pieza clave: dispositivo y simulador son ambos arm64.
fn xcconfig(name: &str, bundle_id: &str, version: &str, signing: &Signing, opts: &ShellOptions) -> String {
    let mut sign = String::new();
    if let Some(style) = &signing.style {
        sign.push_str(&format!("CODE_SIGN_STYLE = {style}\n"));
    }
    if let Some(team) = &signing.team {
        sign.push_str(&format!("DEVELOPMENT_TEAM = {team}\n"));
    }
    // M324 (ray808 #15): el icono del catálogo lo compila Xcode solo si el ajuste lo nombra.
    if opts.icon {
        sign.push_str("ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon\n");
    }
    // pepa #525: el color de acento global: el tinte con el que nacen las ventanas de la app (y
    // el de la alerta de AlarmKit, que suena sin el programa).
    if opts.accent_color {
        sign.push_str("ASSETCATALOG_COMPILER_GLOBAL_ACCENT_COLOR_NAME = AccentColor\n");
    }
    // M324 (ray808 #18): std/audio en iOS es AudioQueue (AudioToolbox); la sesión de fondo, AVFoundation.
    // M403 (rayplay #170): std/media es MPNowPlayingInfoCenter/MPRemoteCommandCenter (MediaPlayer), siempre.
    // M442 (IDEAS §121): std/notify — el AppDelegate es el UNUserNotificationCenterDelegate (UserNotifications).
    let avf = if opts.background_audio { " -framework AVFoundation" } else { "" };
    // M448b: con std/alarm el target lleva un archivo Swift (AlarmKit no existe en Objective-C); el
    // nombre de su cabecera generada se fija para que SceneDelegate.m no dependa del nombre de la app.
    if opts.alarm {
        sign.push_str("SWIFT_VERSION = 5.0\nSWIFT_OBJC_INTERFACE_HEADER_NAME = RayShell-Swift.h\n");
    }
    // M458 (pepa #412/#414): número de compilación y familias de dispositivo.
    let build = opts.build.unwrap_or(1);
    let has = |d: &str| opts.devices.is_empty() || opts.devices.iter().any(|x| x == d);
    let family = match (has("iphone"), has("ipad")) {
        (true, false) => "1",
        (false, true) => "2",
        _ => "1,2",
    };
    format!(
        "// Generado por `ray bundle --ios` — ajusta aquí, no en el pbxproj.\n\
         PRODUCT_NAME = {name}\n\
         PRODUCT_BUNDLE_IDENTIFIER = {bundle_id}\n\
         MARKETING_VERSION = {version}\n\
         CURRENT_PROJECT_VERSION = {build}\n\
         IPHONEOS_DEPLOYMENT_TARGET = 15.0\n\
         // Solo arm64: dispositivo y simulador moderno (el .a no trae x86_64; un Mac Intel\n\
         // exigiría además el target x86_64-apple-ios — fuera del v1).\n\
         ARCHS = arm64\n\
         INFOPLIST_FILE = Shell/Info.plist\n\
         TARGETED_DEVICE_FAMILY = {family}\n\
         SDKROOT = iphoneos\n\
         CLANG_ENABLE_MODULES = YES\n\
         CLANG_ENABLE_OBJC_ARC = YES\n\
         // El staticlib del programa raylang: mismo nombre en ambos dirs, la RUTA elige por SDK\n\
         // (dispositivo y simulador son ambos arm64 — jamás un lipo).\n\
         LIBRARY_SEARCH_PATHS[sdk=iphoneos*] = $(PROJECT_DIR)/libs\n\
         LIBRARY_SEARCH_PATHS[sdk=iphonesimulator*] = $(PROJECT_DIR)/libs-sim\n\
         OTHER_LDFLAGS = -lray_app -framework WebKit -framework AudioToolbox -framework CoreMIDI -framework MediaPlayer -framework UserNotifications -framework Security -framework LocalAuthentication{avf} -lobjc\n\
         {sign}"
    )
}

/// El pbxproj sintético: UN target de app, tres fases (Sources/Frameworks/Resources), configs
/// Debug y Release colgando del xcconfig. UUIDs de 24 hex FIJOS (únicos dentro del archivo — es
/// todo lo que Xcode exige); objectVersion 56 (aceptado por Xcode 14+). M324 (ray808 #15): con
/// icono, `Assets.xcassets` entra en el grupo Shell y en la fase Resources — antes el catálogo se
/// escribía pero nada lo compilaba y la app salía con el icono genérico.
fn pbxproj(name: &str, assets: bool, sounds: &[String], alarm: bool, extra_resources: &[(String, &str)]) -> String {
    // M448b: `RayAlarm.swift` (std/alarm) como una fuente más del target.
    let (swift_build, swift_file, swift_source, swift_child) = if alarm {
        (
            "\t\t0000000000000000000000B5 /* RayAlarm.swift in Sources */ = {isa = PBXBuildFile; fileRef = 0000000000000000000000FA /* RayAlarm.swift */; };\n",
            "\t\t0000000000000000000000FA /* RayAlarm.swift */ = {isa = PBXFileReference; lastKnownFileType = sourcecode.swift; path = RayAlarm.swift; sourceTree = \"<group>\"; };\n",
            ", 0000000000000000000000B5",
            ", 0000000000000000000000FA",
        )
    } else {
        ("", "", "", "")
    };
    let (mut res_file, mut res_build, mut res_child, mut res_files) = if assets {
        (
            "\t\t0000000000000000000000F9 /* Assets.xcassets */ = {isa = PBXFileReference; lastKnownFileType = folder.assetcatalog; path = Assets.xcassets; sourceTree = \"<group>\"; };\n".to_string(),
            "\t\t0000000000000000000000B4 /* Assets.xcassets in Resources */ = {isa = PBXBuildFile; fileRef = 0000000000000000000000F9 /* Assets.xcassets */; };\n".to_string(),
            ", 0000000000000000000000F9".to_string(),
            "0000000000000000000000B4".to_string(),
        )
    } else {
        (String::new(), String::new(), String::new(), String::new())
    };
    // M447 (pepa #331): una referencia + un build file por sonido (ids fijos y únicos, como el resto).
    for (i, file) in sounds.iter().enumerate() {
        let fref = format!("00000000000000000000{:04X}", 0x5000 + i);
        let bfile = format!("00000000000000000000{:04X}", 0x6000 + i);
        res_file.push_str(&format!("\t\t{fref} /* {file} */ = {{isa = PBXFileReference; lastKnownFileType = audio; path = \"{file}\"; sourceTree = \"<group>\"; }};\n"));
        res_build.push_str(&format!("\t\t{bfile} /* {file} in Resources */ = {{isa = PBXBuildFile; fileRef = {fref} /* {file} */; }};\n"));
        res_child.push_str(&format!(", {fref}"));
        if !res_files.is_empty() {
            res_files.push_str(", ");
        }
        res_files.push_str(&bfile);
    }
    // M458 (pepa #413/#417): el manifiesto de privacidad y las carpetas `<idioma>.lproj`
    // (referencias de carpeta: se copian tal cual a la raíz del bundle, donde iOS las busca).
    for (i, (file, kind)) in extra_resources.iter().enumerate() {
        let fref = format!("00000000000000000000{:04X}", 0x7000 + i);
        let bfile = format!("00000000000000000000{:04X}", 0x8000 + i);
        res_file.push_str(&format!("\t\t{fref} /* {file} */ = {{isa = PBXFileReference; lastKnownFileType = {kind}; path = \"{file}\"; sourceTree = \"<group>\"; }};\n"));
        res_build.push_str(&format!("\t\t{bfile} /* {file} in Resources */ = {{isa = PBXBuildFile; fileRef = {fref} /* {file} */; }};\n"));
        res_child.push_str(&format!(", {fref}"));
        if !res_files.is_empty() {
            res_files.push_str(", ");
        }
        res_files.push_str(&bfile);
    }
    format!(
        r##"// !$*UTF8*$!
{{
	archiveVersion = 1;
	classes = {{
	}};
	objectVersion = 56;
	objects = {{
		0000000000000000000000B1 /* main.m in Sources */ = {{isa = PBXBuildFile; fileRef = 0000000000000000000000F1 /* main.m */; }};
		0000000000000000000000B2 /* AppDelegate.m in Sources */ = {{isa = PBXBuildFile; fileRef = 0000000000000000000000F3 /* AppDelegate.m */; }};
		0000000000000000000000B3 /* SceneDelegate.m in Sources */ = {{isa = PBXBuildFile; fileRef = 0000000000000000000000F8 /* SceneDelegate.m */; }};
{swift_build}{swift_file}{res_build}{res_file}		0000000000000000000000F1 /* main.m */ = {{isa = PBXFileReference; lastKnownFileType = sourcecode.c.objc; path = main.m; sourceTree = "<group>"; }};
		0000000000000000000000F2 /* AppDelegate.h */ = {{isa = PBXFileReference; lastKnownFileType = sourcecode.c.h; path = AppDelegate.h; sourceTree = "<group>"; }};
		0000000000000000000000F3 /* AppDelegate.m */ = {{isa = PBXFileReference; lastKnownFileType = sourcecode.c.objc; path = AppDelegate.m; sourceTree = "<group>"; }};
		0000000000000000000000F4 /* Info.plist */ = {{isa = PBXFileReference; lastKnownFileType = text.plist.xml; path = Info.plist; sourceTree = "<group>"; }};
		0000000000000000000000F7 /* SceneDelegate.h */ = {{isa = PBXFileReference; lastKnownFileType = sourcecode.c.h; path = SceneDelegate.h; sourceTree = "<group>"; }};
		0000000000000000000000F8 /* SceneDelegate.m */ = {{isa = PBXFileReference; lastKnownFileType = sourcecode.c.objc; path = SceneDelegate.m; sourceTree = "<group>"; }};
		0000000000000000000000F5 /* App.xcconfig */ = {{isa = PBXFileReference; lastKnownFileType = text.xcconfig; path = App.xcconfig; sourceTree = "<group>"; }};
		0000000000000000000000F6 /* {name}.app */ = {{isa = PBXFileReference; explicitFileType = wrapper.application; includeInIndex = 0; path = "{name}.app"; sourceTree = BUILT_PRODUCTS_DIR; }};
		0000000000000000000000E1 /* Frameworks */ = {{isa = PBXFrameworksBuildPhase; buildActionMask = 2147483647; files = (); runOnlyForDeploymentPostprocessing = 0; }};
		0000000000000000000000E2 /* Sources */ = {{isa = PBXSourcesBuildPhase; buildActionMask = 2147483647; files = (0000000000000000000000B1, 0000000000000000000000B2, 0000000000000000000000B3{swift_source}); runOnlyForDeploymentPostprocessing = 0; }};
		0000000000000000000000E3 /* Resources */ = {{isa = PBXResourcesBuildPhase; buildActionMask = 2147483647; files = ({res_files}); runOnlyForDeploymentPostprocessing = 0; }};
		0000000000000000000000A1 /* Shell */ = {{isa = PBXGroup; children = (0000000000000000000000F1, 0000000000000000000000F2, 0000000000000000000000F3, 0000000000000000000000F7, 0000000000000000000000F8, 0000000000000000000000F4{res_child}{swift_child}); path = Shell; sourceTree = "<group>"; }};
		0000000000000000000000A2 /* Products */ = {{isa = PBXGroup; children = (0000000000000000000000F6); name = Products; sourceTree = "<group>"; }};
		0000000000000000000000A3 = {{isa = PBXGroup; children = (0000000000000000000000A1, 0000000000000000000000F5, 0000000000000000000000A2); sourceTree = "<group>"; }};
		0000000000000000000000D1 /* {name} */ = {{isa = PBXNativeTarget; buildConfigurationList = 0000000000000000000000C3; buildPhases = (0000000000000000000000E2, 0000000000000000000000E1, 0000000000000000000000E3); buildRules = (); dependencies = (); name = "{name}"; productName = "{name}"; productReference = 0000000000000000000000F6; productType = "com.apple.product-type.application"; }};
		0000000000000000000000D2 /* Project */ = {{isa = PBXProject; attributes = {{ LastUpgradeCheck = 1500; }}; buildConfigurationList = 0000000000000000000000C4; compatibilityVersion = "Xcode 14.0"; developmentRegion = en; hasScannedForEncodings = 0; knownRegions = (en, Base); mainGroup = 0000000000000000000000A3; productRefGroup = 0000000000000000000000A2; projectDirPath = ""; projectRoot = ""; targets = (0000000000000000000000D1); }};
		0000000000000000000000C1 /* Debug */ = {{isa = XCBuildConfiguration; baseConfigurationReference = 0000000000000000000000F5; buildSettings = {{ ONLY_ACTIVE_ARCH = YES; DEBUG_INFORMATION_FORMAT = dwarf; }}; name = Debug; }};
		0000000000000000000000C2 /* Release */ = {{isa = XCBuildConfiguration; baseConfigurationReference = 0000000000000000000000F5; buildSettings = {{ }}; name = Release; }};
		0000000000000000000000C5 /* Debug */ = {{isa = XCBuildConfiguration; baseConfigurationReference = 0000000000000000000000F5; buildSettings = {{ PRODUCT_NAME = "$(TARGET_NAME)"; }}; name = Debug; }};
		0000000000000000000000C6 /* Release */ = {{isa = XCBuildConfiguration; baseConfigurationReference = 0000000000000000000000F5; buildSettings = {{ PRODUCT_NAME = "$(TARGET_NAME)"; }}; name = Release; }};
		0000000000000000000000C3 /* target configs */ = {{isa = XCConfigurationList; buildConfigurations = (0000000000000000000000C5, 0000000000000000000000C6); defaultConfigurationIsVisible = 0; defaultConfigurationName = Release; }};
		0000000000000000000000C4 /* project configs */ = {{isa = XCConfigurationList; buildConfigurations = (0000000000000000000000C1, 0000000000000000000000C2); defaultConfigurationIsVisible = 0; defaultConfigurationName = Release; }};
	}};
	rootObject = 0000000000000000000000D2 /* Project */;
}}
"##
    )
}

/// M316 (findings #91): el README lleva el NOMBRE de la app (antes decía literalmente `<Name>`).
fn readme(name: &str) -> String {
    format!(r#"# iOS app generated by `ray bundle --ios`

- `libs/` and `libs-sim/` hold the program's static library (device / simulator); the xcconfig
  picks one by SDK. **After changing the program or the frontend, rebuilding the library is
  enough**, without touching the Xcode project (or the signing):
  `ray build --native --lib --release --target aarch64-apple-ios -o {name}-ios/libs/libray_app.a`
  (and `--target aarch64-apple-ios-sim -o {name}-ios/libs-sim/libray_app.a` for the simulator).
  Run `ray bundle --ios` again only when `[app]` changes or raylang is updated — with
  `--ios-target device|sim` it builds one side only (the other `.a` is kept if it existed).
  Regenerating rewrites `project.pbxproj` but keeps `{name}.xcodeproj/xcshareddata` (shared
  schemes and their environment variables) and `xcuserdata`.
- Simulator (no signing):
  `xcodebuild -project {name}.xcodeproj -target {name} -sdk iphonesimulator -configuration Debug build CODE_SIGNING_ALLOWED=NO`
  then `xcrun simctl boot <device>` + `install` + `launch`.
- Device (signing): declare `[ios] development_team = "ABCDE12345"` in `ray.toml`, or add
  `DEVELOPMENT_TEAM = ABCDE12345` to `App.xcconfig`. Picking the team in Xcode (Signing &
  Capabilities) writes it to `project.pbxproj`; the next `ray bundle --ios` rescues it from there
  into the xcconfig, but the source of truth is the xcconfig or `ray.toml`.
- The raylang program runs INSIDE the app (staticlib) and `ui.open(title, url)` loads the URL
  in the webview: either `ray://app/…` served from the process (`ui.mount_embed`/`mount_dir`/
  `mount_bytes`, no port, same as the desktop shells) or `http://127.0.0.1:<port>` from its
  embedded webserver. Lifecycle events arrive through `ui.next_event()` as kind="lifecycle",
  tag="background"/"foreground".
- `[app] icon` in `ray.toml` becomes `Shell/Assets.xcassets/AppIcon.appiconset`, wired into the
  Resources phase and `ASSETCATALOG_COMPILER_APPICON_NAME` (regenerate after changing it).
- `std/audio` plays through AudioQueue (AudioToolbox) on iOS too. With `[ios] background_audio =
  true` the shell activates an `AVAudioSession` of category `playback` at launch and the
  Info.plist declares `UIBackgroundModes = ["audio"]`: the program keeps running and sounding
  when the app goes to the background (and with the silent switch on). Without it, iOS suspends
  the process a few seconds after `lifecycle`/`background`.
"#)
}

/// Genera el árbol del proyecto en `dir` (ya creado). Los `.a` los copia el llamador; la
/// `signing` resuelta (manifest > preservada) va al xcconfig.
#[cfg(test)]
mod devtools_tests {
    /// M231: `--devtools` deja `inspectable` en el shell; sin el flag la línea no existe.
    #[test]
    fn devtools_flag_toggles_inspectable_in_the_shell() {
        let base = std::env::temp_dir().join(format!("ray_ios_devtools_{}", std::process::id()));
        for (devtools, want) in [(true, true), (false, false)] {
            let _ = std::fs::remove_dir_all(&base);
            let opts = super::ShellOptions { devtools, ..Default::default() };
            super::write_project(&base, "App", "org.example.app", "1.0.0", &super::Signing::default(), opts, &[]).unwrap();
            let src = std::fs::read_to_string(base.join("Shell/SceneDelegate.m")).unwrap();
            assert_eq!(src.contains("rayWebView.inspectable = YES"), want, "devtools={devtools}");
            // M382: el selector de archivos del sistema siempre está en el shell.
            assert!(src.contains("ray_ui_set_pick_handler(ray_pick)") && src.contains("UIDocumentPickerViewController") && src.contains("asCopy:YES"), "picker en el shell");
            assert!(!src.contains("/*RAY_DEVTOOLS*/"), "el marcador no queda en el proyecto");
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

pub fn write_project(
    dir: &Path,
    name: &str,
    bundle_id: &str,
    version: &str,
    signing: &Signing,
    opts: ShellOptions,
    plist_extra: &[(String, crate::manifest::PlistValue)],
) -> Result<(), String> {
    let ShellOptions { devtools, icon, background_audio, launch_color, accent_color, ref audio_session, ref sounds, alarm, ref url_scheme, .. } = opts;
    let write = |rel: &str, content: &str| -> Result<(), String> {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, content).map_err(|e| format!("{}: {e}", p.display()))
    };
    write("Shell/main.m", MAIN_M)?;
    write("Shell/AppDelegate.h", APP_DELEGATE_H)?;
    // M324 (ray808 #18): con `[ios] background_audio`, la sesión de audio `playback` se activa al
    // arrancar — sin ella iOS corta el audio al pasar a segundo plano (categoría ambient por
    // defecto) y con el interruptor de silencio. El modo de fondo va en el Info.plist (el llamador
    // añade `UIBackgroundModes`).
    // M447 (pepa #336): `[ios] audio_session = "playback_mix"` añade MixWithOthers — abrir la app no
    // corta la música de otra; `"playback"` (o `background_audio` a secas) la interrumpe, como un
    // reproductor. Sin ninguna, la sesión queda en la categoría por defecto (ambient, silencio).
    // M463 (ray-daw #422): `"play_and_record"` es la categoría que deja grabar; suena por el
    // altavoz (no por el auricular) y acepta un micrófono Bluetooth.
    let mix = audio_session.as_deref() == Some("playback_mix");
    let record = audio_session.as_deref() == Some("play_and_record");
    let (audio_import, audio_session) = if background_audio || audio_session.is_some() {
        (
            "#import <AVFoundation/AVFoundation.h>",
            if record {
                "AVAudioSession *session = [AVAudioSession sharedInstance]; // [ios] audio_session = play_and_record\n    \
                 [session setCategory:AVAudioSessionCategoryPlayAndRecord withOptions:(AVAudioSessionCategoryOptionDefaultToSpeaker | AVAudioSessionCategoryOptionAllowBluetooth) error:nil];\n    \
                 [session setActive:YES error:nil];"
            } else if mix {
                "AVAudioSession *session = [AVAudioSession sharedInstance]; // [ios] audio_session = playback_mix\n    \
                 [session setCategory:AVAudioSessionCategoryPlayback withOptions:AVAudioSessionCategoryOptionMixWithOthers error:nil];\n    \
                 [session setActive:YES error:nil];"
            } else {
                "AVAudioSession *session = [AVAudioSession sharedInstance]; // [ios] background_audio / audio_session = playback\n    \
                 [session setCategory:AVAudioSessionCategoryPlayback error:nil];\n    \
                 [session setActive:YES error:nil];"
            },
        )
    } else {
        ("", "")
    };
    write(
        "Shell/AppDelegate.m",
        &APP_DELEGATE_M.replace("/*RAY_AUDIO_IMPORT*/\n", &format!("{audio_import}\n")).replace("/*RAY_AUDIO_SESSION*/", audio_session),
    )?;
    write("Shell/SceneDelegate.h", SCENE_DELEGATE_H)?;
    // M231: `--devtools` → `inspectable` (iOS 16.4+): el Web Inspector de Safari (menú Develop del
    // Mac) inspecciona la app en el dispositivo o el simulador. Nunca en un build sin el flag.
    let devtools_line = if devtools {
        "if (@available(iOS 16.4, *)) { rayWebView.inspectable = YES; } // ray bundle --devtools"
    } else {
        ""
    };
    // M448b (IDEAS §122): con std/alarm, el shell registra el atendedor de peticiones del runtime
    // (el canal genérico de M442) y las `alarm_*` van a `RayAlarm` (Swift); `ray_shell_started`
    // le dice a Swift si el programa ya corre (si no, la respuesta espera al siguiente arranque).
    let (alarm_shell, alarm_request, alarm_started) = if alarm {
        (
            "// M448b: std/alarm (AlarmKit, iOS 26) — RayAlarm.swift.\n#import \"RayShell-Swift.h\"\nstatic int rayStarted = 0;\nint ray_shell_started(void) { return rayStarted; }",
            "if ([o hasPrefix:@\"alarm_\"]) { [RayAlarm handle:id op:o arg:a]; return; } // M448b",
            "\n      rayStarted = 1;\n      [RayAlarm deliverPending]; // M448b: alarmas respondidas con la app cerrada",
        )
    } else {
        ("", "", "")
    };
    {
        let (dev_extern, dev_connect, dev_method) = match url_scheme {
            Some(_) => (
                "extern void ray_dev_link(const char *url); // Enlace por el esquema URL del shell de desarrollo",
                "for (UIOpenURLContext *ctx in connectionOptions.URLContexts) { ray_dev_link(ctx.URL.absoluteString.UTF8String); }",
                "// La app ya abierta recibe un enlace (QR escaneado con la cámara del sistema).\n- (void)scene:(UIScene *)scene openURLContexts:(NSSet<UIOpenURLContext *> *)URLContexts {\n    for (UIOpenURLContext *ctx in URLContexts) { ray_dev_link(ctx.URL.absoluteString.UTF8String); }\n}",
            ),
            None => ("", "", ""),
        };
        write("Shell/SceneDelegate.m", &SCENE_DELEGATE_M.replace("/*RAY_DEVTOOLS*/", devtools_line).replace("/*RAY_DEV_EXTERN*/", dev_extern).replace("/*RAY_DEV_LINK_CONNECT*/", dev_connect).replace("/*RAY_DEV_LINK_METHOD*/", dev_method).replace("/*RAY_ALARM_SHELL*/", alarm_shell).replace("/*RAY_ALARM_REQUEST*/", alarm_request).replace(" /*RAY_ALARM_STARTED*/", alarm_started))?;
    }
    // M447 (pepa #334): la pantalla de arranque usa el color `LaunchBackground` del catálogo (con
    // su variante oscura) en vez del blanco del sistema.
    let launch_screen = |p: String| {
        if launch_color {
            p.replace("<key>UILaunchScreen</key><dict/>", "<key>UILaunchScreen</key><dict><key>UIColorName</key><string>LaunchBackground</string></dict>")
        } else {
            p
        }
    };
    // M330 D5: el shell de desarrollo registra su esquema URL (CFBundleURLTypes).
    // M458 (pepa #414/#417): las orientaciones y los idiomas van ANTES que `[app.plist]`, que
    // manda si declara la misma clave (`plist_with` sustituye).
    let mut generated = orientation_keys(&opts.devices, &opts.orientations);
    if !opts.localizations.is_empty() {
        let langs = opts.localizations.iter().map(|(l, _)| l.clone()).collect();
        generated.push(("CFBundleLocalizations".to_string(), crate::manifest::PlistValue::Array(langs)));
    }
    let plist = match url_scheme {
        Some(scheme) => info_plist_with(&generated, plist_extra).replacen(
            "</dict>\n</plist>",
            &format!(
                "  <key>CFBundleURLTypes</key>\n  <array>\n    <dict>\n      <key>CFBundleURLName</key><string>{scheme}</string>\n      <key>CFBundleURLSchemes</key><array><string>{scheme}</string></array>\n    </dict>\n  </array>\n</dict>\n</plist>"
            ),
            1,
        ),
        None => info_plist_with(&generated, plist_extra),
    };
    let plist = launch_screen(plist);
    write("Shell/Info.plist", &plist)?;
    write("App.xcconfig", &xcconfig(name, bundle_id, version, signing, &opts))?;
    // M447 (pepa #331): los sonidos van a Shell/ y a la fase Resources (cada uno con su referencia).
    let mut sound_names = Vec::new();
    for src in sounds {
        let file = src.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        std::fs::copy(src, dir.join("Shell").join(&file)).map_err(|e| format!("could not copy the sound {}: {e}", src.display()))?;
        sound_names.push(file);
    }
    if alarm {
        write("Shell/RayAlarm.swift", RAY_ALARM_SWIFT)?;
    }
    // M458 (pepa #413): el manifiesto de privacidad — el del runtime o el del proyecto.
    let mut extra_resources: Vec<(String, &str)> = Vec::new();
    match &opts.privacy_manifest {
        Some(src) => {
            let text = std::fs::read_to_string(src).map_err(|e| format!("could not read the privacy manifest {}: {e}", src.display()))?;
            write("Shell/PrivacyInfo.xcprivacy", &text)?;
        }
        None => write("Shell/PrivacyInfo.xcprivacy", PRIVACY_MANIFEST)?,
    }
    extra_resources.push(("PrivacyInfo.xcprivacy".to_string(), "text.xml"));
    // M458 (pepa #417): un `<idioma>.lproj/InfoPlist.strings` por `[app.plist.<idioma>]`.
    for (lang, keys) in &opts.localizations {
        write(&format!("Shell/{lang}.lproj/InfoPlist.strings"), &info_plist_strings(keys))?;
        extra_resources.push((format!("{lang}.lproj"), "folder"));
    }
    write(&format!("{name}.xcodeproj/project.pbxproj"), &pbxproj(name, icon || launch_color || accent_color, &sound_names, alarm, &extra_resources))?;
    write("README.md", &readme(name))?;
    Ok(())
}

#[cfg(test)]
const OWN_ORIGIN_RULE: &str = r#"static BOOL rayLoopbackHost(NSString *host) {
    return [host isEqualToString:@"127.0.0.1"] || [host isEqualToString:@"localhost"]
        || [host isEqualToString:@"[::1]"] || [host isEqualToString:@"::1"];
}

// `ui.open` de una URL del servidor local del programa: su puerto pasa a ser propio.
static void rayNoteOwnPort(NSURL *url) {
    NSString *host = url.host.lowercaseString;
    if (host.length == 0 || ![url.scheme.lowercaseString isEqualToString:@"http"] || !rayLoopbackHost(host)) { return; }
    if (rayOwnPorts == nil) { rayOwnPorts = [NSMutableSet new]; }
    [rayOwnPorts addObject:@(url.port != nil ? url.port.integerValue : 80)];
}

static BOOL rayOwnOrigin(WKSecurityOrigin *origin) {
    NSString *scheme = origin.protocol.lowercaseString;
    NSString *host = origin.host.lowercaseString;
    if (scheme.length == 0 || host.length == 0) { return NO; }
    if ([scheme isEqualToString:@"ray"]) { return [host isEqualToString:@"app"]; }
    if (![scheme isEqualToString:@"http"] || !rayLoopbackHost(host)) { return NO; }
    return [rayOwnPorts containsObject:@(origin.port != 0 ? origin.port : 80)];
}

"#;

#[cfg(test)]
mod tests {
    use super::*;

    /// M309 (findings #51): las claves extra (`[app.plist]`, NSLocalNetworkUsageDescription) entran
    /// en el Info.plist del shell antes del cierre del diccionario; sin extras, el plist de siempre.
    #[test]
    fn info_plist_takes_extra_keys() {
        assert_eq!(info_plist(&[]), INFO_PLIST);
        let p = info_plist(&[
            ("NSLocalNetworkUsageDescription".to_string(), crate::manifest::PlistValue::Str("X <talks> & more".to_string())),
            ("UIFileSharingEnabled".to_string(), crate::manifest::PlistValue::Bool(true)),
        ]);
        assert!(p.contains("<key>NSLocalNetworkUsageDescription</key><string>X &lt;talks&gt; &amp; more</string>\n  <key>UIFileSharingEnabled</key><true/>\n</dict>\n</plist>"), "{p}");
        assert!(p.contains("NSAllowsLocalNetworking"), "ATS sigue: {p}");
    }

    #[test]
    fn signing_resolution_prefers_the_manifest_and_preserves_the_previous() {
        // M151 (raydesk #9): manifest manda; sin manifest, lo preservado; con team y sin
        // estilo, Automatic (lo que Xcode escribe al elegir equipo).
        let previous = Signing::from_xcconfig(
            "PRODUCT_NAME = X\nCODE_SIGN_STYLE = Automatic\nDEVELOPMENT_TEAM = OLDTEAM123\n",
        );
        assert_eq!(previous.team.as_deref(), Some("OLDTEAM123"));
        let from_manifest = Signing::resolve(Some("NEWTEAM456"), &previous);
        assert_eq!(from_manifest.team.as_deref(), Some("NEWTEAM456"));
        let preserved = Signing::resolve(None, &previous);
        assert_eq!(preserved.team.as_deref(), Some("OLDTEAM123"));
        assert_eq!(preserved.style.as_deref(), Some("Automatic"));
        let no_previous = Signing::resolve(Some("T1"), &Signing::default());
        assert_eq!(no_previous.style.as_deref(), Some("Automatic"));
        let empty = Signing::resolve(None, &Signing::default());
        assert!(empty.team.is_none() && empty.style.is_none());
    }

    #[test]
    fn the_message_handler_only_listens_to_the_main_frame() {
        // M159: la guarda de frames — un iframe no alcanza el puente ni a mano.
        assert!(SCENE_DELEGATE_M.contains("if (!message.frameInfo.isMainFrame)"), "isMainFrame guard");
        // ray-giftcard #559: sin esto el iPhone ignora `playsinline`.
        assert!(SCENE_DELEGATE_M.contains("cfg.allowsInlineMediaPlayback = YES;"));
        // ray-giftcard #567: el shell contesta la petición de cámara de su propia página.
        assert!(SCENE_DELEGATE_M.contains("rayWebView.UIDelegate = rayUIDelegate;") && SCENE_DELEGATE_M.contains("requestMediaCapturePermissionForOrigin:"));
        assert!(SCENE_DELEGATE_M.contains("decisionHandler(own ? WKPermissionDecisionGrant : WKPermissionDecisionPrompt);"));
        // Solo lo que el programa sirve desde el dispositivo: nunca «la URL que abrió». La regla
        // entera queda fijada: aflojarla (otro esquema, otro host, sin puerto) rompe este test.
        let own = &SCENE_DELEGATE_M[SCENE_DELEGATE_M.find("static BOOL rayLoopbackHost").unwrap()..SCENE_DELEGATE_M.find("@interface RayUIDelegate").unwrap()];
        assert_eq!(own, OWN_ORIGIN_RULE);
        assert!(SCENE_DELEGATE_M.contains("rayNoteOwnPort([NSURL URLWithString:u]);"));
        assert!(SCENE_DELEGATE_M.contains("rayOwnOrigin(origin) && frame != nil && rayOwnOrigin(frame.securityOrigin)"));
        // ray-giftcard #555: la hoja de compartir no se da por fallida tras presentarla.
        assert!(!SCENE_DELEGATE_M.contains("sheet.presentingViewController == nil"));
        // Y la guarda va ANTES de leer el body.
        let guard = SCENE_DELEGATE_M.find("isMainFrame").unwrap();
        let body = SCENE_DELEGATE_M.find("message.body").unwrap();
        assert!(guard < body, "the frame guard precedes the body read");
    }

    /// rayround #182: los errores de la página salen por stderr sin --devtools.
    #[test]
    fn the_shell_forwards_page_errors_to_stderr() {
        assert!(SCENE_DELEGATE_M.contains("messageHandlers.rayLog.postMessage(String(s))"));
        assert!(SCENE_DELEGATE_M.contains("addScriptMessageHandler:[RayLogHandler new] name:@\"rayLog\""));
        assert!(SCENE_DELEGATE_M.contains("initWithSource:rayLogShim"));
        assert!(SCENE_DELEGATE_M.contains("addEventListener('error'"));
        assert!(SCENE_DELEGATE_M.contains("addEventListener('unhandledrejection'"));
        assert!(SCENE_DELEGATE_M.contains("fprintf(stderr, \"%s\\n\""));
    }

    /// M322: el shell registra el WKURLSchemeHandler de `ray` ANTES de crear el webview y
    /// resuelve contra la ABI C del runtime (open/status/headers/read/close).
    #[test]
    fn the_shell_serves_the_ray_scheme_from_the_program() {
        assert!(SCENE_DELEGATE_M.contains("setURLSchemeHandler:[RaySchemeHandler new] forURLScheme:@\"ray\"]"));
        let register = SCENE_DELEGATE_M.find("setURLSchemeHandler:").unwrap();
        let create = SCENE_DELEGATE_M.find("[[WKWebView alloc] initWithFrame:").unwrap();
        assert!(register < create, "the scheme handler is registered before the webview exists");
        for sym in ["ray_ui_scheme_open", "ray_ui_scheme_status", "ray_ui_scheme_headers", "ray_ui_scheme_read", "ray_ui_scheme_close"] {
            assert!(SCENE_DELEGATE_M.contains(sym), "{sym} in the shell");
        }
        // Una tarea parada por WebKit no recibe más datos ni didFinish.
        assert!(SCENE_DELEGATE_M.contains("stopURLSchemeTask:"));
        // pepa #328: el viewport mide la pantalla entera; las zonas seguras son de la página.
        assert!(SCENE_DELEGATE_M.contains("rayWebView.scrollView.contentInsetAdjustmentBehavior = UIScrollViewContentInsetAdjustmentNever;"));
        assert!(SCENE_DELEGATE_M.contains("ray_ui_shell_capabilities(1023);\n      ray_start();"), "capabilities before ray_start");
        // ray-elements #519: la barra de pestañas del sistema — el atendedor se registra antes de
        // arrancar, el webview vive en su pantalla hija y la barra renace con la escena.
        for needle in [
            "ray_ui_set_request_handler(ray_request);\n      ray_ui_shell_capabilities(1023);",
            "rayWebView.window.overrideUserInterfaceStyle = rayAppearance;",
            "rayWebView.window.tintColor = rayAccent;",
            "self.window.tintColor = rayAccent;",
            // Revisión 1.27.120: API de iOS 16 tras su guarda (el destino es 15) y las alertas
            // que mueren con la escena contestan.
            "if (@available(iOS 16.0, *)) { // en iOS 15 ya va bajo el título",
            "rayAnswerOpenMessages(); // las alertas mueren con la escena: que el programa no las espere",
            "rayWhenSettled(0, ^{ rayMessage(id, a); });",
            "rayWatchMessage(id, alert, 0);",
            "dispatch_async(dispatch_get_main_queue(), ^{ rayWhenSettled(0, ^{\n      if (rayPickDelegate != nil) {",
            "rayLastTabs = [rayTabTags[i] stringByAppendingString:[rayLastTabs substringFromIndex:rest.location]];",
            "rayMenuAnchor = [RayMenuAnchor buttonWithType:UIButtonTypeCustom];",
            // La hoja de compartir (`ui.share`); en el iPad es un popover y necesita su ancla.
            "if ([o isEqualToString:@\"share\"]) {",
            "sheet.popoverPresentationController.sourceView = rayWebView;",
            // Los diálogos de mensaje del sistema (`ui.message`): contestan con el índice del botón.
            "if ([o isEqualToString:@\"message\"]) {",
            "UIAlertActionStyle style = (count > 1 && i == count - 1) ? UIAlertActionStyleCancel : UIAlertActionStyleDefault;",
            "[rayContent.view addSubview:rayWebView];",
            "if (rayLastTabs != nil) { rayApplyTabBar(rayLastTabs); }",
            "ray_ui_push_event(\"tab\", 0, rayTabTags[i].UTF8String);",
            "rayContent.additionalSafeAreaInsets = extra;",
            "if (hit == nil || hit == self || page == nil || [page isDescendantOfView:hit]) { return nil; }",
            "[page setContentScrollView:rayWebView.scrollView forEdge:NSDirectionalRectEdgeBottom];",
            "for (NSString *form in [icon componentsSeparatedByString:@\"|\"]) {",
            "page.tabBarItem = [[UITabBarItem alloc] initWithTitle:items[i][1] image:rayNativeIcon(items[i][2], @\"tab\") tag:(NSInteger)i];",
            // El menú contextual del sistema (`ui.popup_menu_at`).
            "[rayMenuAnchor performPrimaryAction];",
            "ray_ui_push_event(event, 0, tag.UTF8String);",
            // La barra de navegación (`ui.nav_bar`).
            "rayNavController = [[UINavigationController alloc] initWithRootViewController:rayNavPage];",
            "ray_ui_push_event(\"back\", 0, \"\");",
            "ray_ui_push_event(\"search\", 0, text.UTF8String);",
            "extra.top = MAX(extra.top, rayNavPage.view.safeAreaInsets.top - outer.top);",
            "if (rayLastNav != nil) { rayApplyNavBar(rayLastNav); }",
            "if ([o isEqualToString:@\"popup_menu\"]) {",
            "NSLog(@\"[ray] ui: no usable icon for a %@ in '%@'",
            "if (![look isEqualToString:rayTabLook]) {",
            "NSData *data = [form hasPrefix:@\"ray://\"] ? rayMountedBytes(form) : [NSData dataWithContentsOfFile:form];",
        ] {
            assert!(SCENE_DELEGATE_M.contains(needle), "{needle}");
        }
        assert!(SCENE_DELEGATE_M.contains("setenv(\"RAY_DEV_APP_NAME\""), "M343: the app label reaches the dev library");
        assert!(SCENE_DELEGATE_M.contains("if (![self->_stopped containsObject:key]) {\n            [task didFinish];"));
    }

    /// M324 (ray808 #15): con icono, el catálogo entra en el pbxproj (grupo + fase Resources) y el
    /// xcconfig nombra el AppIcon; sin icono, ni rastro (un catálogo referenciado y ausente rompe el build).
    #[test]
    fn the_icon_is_wired_into_the_project_only_when_present() {
        let with = pbxproj("Demo", true, &[], false, &[]);
        assert!(with.contains("PBXResourcesBuildPhase; buildActionMask = 2147483647; files = (0000000000000000000000B4)"), "{with}");
        assert!(with.contains("path = Assets.xcassets; sourceTree"), "{with}");
        assert!(with.contains("0000000000000000000000F4, 0000000000000000000000F9); path = Shell"), "{with}");
        assert!(with.contains("buildPhases = (0000000000000000000000E2, 0000000000000000000000E1, 0000000000000000000000E3)"), "{with}");
        let without = pbxproj("Demo", false, &[], false, &[]);
        assert!(!without.contains("Assets.xcassets"), "{without}");
        assert!(without.contains("PBXResourcesBuildPhase; buildActionMask = 2147483647; files = ()"), "{without}");
        let opts = ShellOptions { icon: true, ..Default::default() };
        assert!(xcconfig("Demo", "org.raylang.demo", "1.0.0", &Signing::default(), &opts).contains("ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon\n"));
        assert!(!xcconfig("Demo", "org.raylang.demo", "1.0.0", &Signing::default(), &ShellOptions::default()).contains("ASSETCATALOG"));
        // ray-remote #522: el shell atiende el portapapeles.
        assert!(SCENE_DELEGATE_M.contains("UIPasteboard.generalPasteboard.string = a;") && SCENE_DELEGATE_M.contains("isEqualToString:@\"clipboard_read\"]"));
        // pepa #525: `[app] accent` nombra el color de acento global del catálogo.
        let accent = ShellOptions { accent_color: true, ..Default::default() };
        assert!(xcconfig("Demo", "org.raylang.demo", "1.0.0", &Signing::default(), &accent).contains("ASSETCATALOG_COMPILER_GLOBAL_ACCENT_COLOR_NAME = AccentColor\n"));
    }

    /// M463: `audio_session = "play_and_record"` pone la categoría que permite grabar.
    #[test]
    fn the_record_session_sets_play_and_record() {
        let d = std::env::temp_dir().join(format!("ray_ios_record_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let opts = ShellOptions { audio_session: Some("play_and_record".to_string()), ..Default::default() };
        write_project(&d, "Rec", "org.example.rec", "1.0.0", &Signing::default(), opts, &[]).unwrap();
        let app = std::fs::read_to_string(d.join("Shell/AppDelegate.m")).unwrap();
        assert!(app.contains("setCategory:AVAudioSessionCategoryPlayAndRecord"), "{app}");
        assert!(app.contains("#import <AVFoundation/AVFoundation.h>"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// M447 (pepa #334/#336/#331): color de arranque en el plist y la escena, webview transparente
    /// y fondo leído de `ray_ui_open_background`; `audio_session = "playback_mix"` añade
    /// MixWithOthers; los sonidos entran en Shell/ y en la fase Resources.
    #[test]
    fn launch_color_audio_mix_and_sounds_reach_the_shell() {
        let base = std::env::temp_dir().join(format!("ray_ios_m447_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let snd = base.join("alarm.caf");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(&snd, b"caff").unwrap();
        let opts = ShellOptions { launch_color: true, audio_session: Some("playback_mix".to_string()), sounds: vec![snd.clone()], ..Default::default() };
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), opts, &[]).unwrap();
        let plist = std::fs::read_to_string(base.join("Shell/Info.plist")).unwrap();
        assert!(plist.contains("<key>UILaunchScreen</key><dict><key>UIColorName</key><string>LaunchBackground</string></dict>"), "{plist}");
        let app = std::fs::read_to_string(base.join("Shell/AppDelegate.m")).unwrap();
        assert!(app.contains("withOptions:AVAudioSessionCategoryOptionMixWithOthers error:nil]"), "{app}");
        assert!(!app.contains("[session setCategory:AVAudioSessionCategoryPlayback error:nil];"));
        let pbx = std::fs::read_to_string(base.join("App.xcodeproj/project.pbxproj")).unwrap();
        assert!(pbx.contains("/* alarm.caf */ = {isa = PBXFileReference; lastKnownFileType = audio; path = \"alarm.caf\""), "{pbx}");
        assert!(pbx.contains("/* alarm.caf in Resources */") && pbx.contains("/* Assets.xcassets in Resources */"), "{pbx}");
        assert!(base.join("Shell/alarm.caf").exists());
        // Sin color: el plist por defecto; con `playback`: la sesión sin mezcla.
        let _ = std::fs::remove_dir_all(&base);
        let opts = ShellOptions { audio_session: Some("playback".to_string()), ..Default::default() };
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), opts, &[]).unwrap();
        assert!(std::fs::read_to_string(base.join("Shell/Info.plist")).unwrap().contains("<key>UILaunchScreen</key><dict/>"));
        let app = std::fs::read_to_string(base.join("Shell/AppDelegate.m")).unwrap();
        assert!(app.contains("[session setCategory:AVAudioSessionCategoryPlayback error:nil];") && !app.contains("MixWithOthers"));
        assert!(!std::fs::read_to_string(base.join("App.xcodeproj/project.pbxproj")).unwrap().contains("Assets.xcassets"));
        let _ = std::fs::remove_dir_all(&base);
        // La escena: color de arranque, webview transparente y el fondo del programa al abrir.
        for s in ["[UIColor colorNamed:@\"LaunchBackground\"] ?: UIColor.systemBackgroundColor", "rayWebView.opaque = NO;", "rayColorFromHex(ray_ui_open_background())", "extern const char *ray_ui_open_background(void);", "rayLastBackground = bg;", "UIColor *launch = rayLastBackground ?:"] {
            assert!(SCENE_DELEGATE_M.contains(s), "{s}");
        }
    }

    /// M448b (IDEAS §122): `RayAlarm.swift` (AlarmKit) entra al proyecto SOLO con std/alarm: la
    /// fuente Swift en el pbxproj, los ajustes de Swift en el xcconfig y, en la escena, el
    /// atendedor de peticiones registrado antes de `ray_start` y las respuestas guardadas
    /// entregadas después. Sin alarma, ni rastro de Swift.
    #[test]
    fn the_alarm_swift_piece_is_wired_only_with_std_alarm() {
        let base = std::env::temp_dir().join(format!("ray_ios_alarm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let opts = ShellOptions { alarm: true, ..Default::default() };
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), opts, &[]).unwrap();
        let swift = std::fs::read_to_string(base.join("Shell/RayAlarm.swift")).unwrap();
        for needle in [
            "@objc(RayAlarm) public final class RayAlarm: NSObject",
            "#if canImport(AlarmKit)",
            "if #available(iOS 26.0, *) {",
            "try await AlarmManager.shared.requestAuthorization()",
            "try await AlarmManager.shared.schedule(id: uuid, configuration:",
            "stopIntent: RayAlarmStopIntent(alarmID: uuid.uuidString)",
            "struct RayAlarmSnoozeIntent: LiveActivityIntent",
            "@_silgen_name(\"ray_ui_request_result\")",
            "UserDefaults.standard.set(list, forKey: responsesKey)",
        ] {
            assert!(swift.contains(needle), "{needle}");
        }
        let pbx = std::fs::read_to_string(base.join("App.xcodeproj/project.pbxproj")).unwrap();
        assert!(pbx.contains("/* RayAlarm.swift */ = {isa = PBXFileReference; lastKnownFileType = sourcecode.swift;"), "{pbx}");
        assert!(pbx.contains("0000000000000000000000B3, 0000000000000000000000B5); runOnlyForDeploymentPostprocessing"), "{pbx}");
        let cfg = std::fs::read_to_string(base.join("App.xcconfig")).unwrap();
        assert!(cfg.contains("SWIFT_VERSION = 5.0") && cfg.contains("SWIFT_OBJC_INTERFACE_HEADER_NAME = RayShell-Swift.h"), "{cfg}");
        let scene = std::fs::read_to_string(base.join("Shell/SceneDelegate.m")).unwrap();
        assert!(scene.contains("#import \"RayShell-Swift.h\"") && scene.contains("int ray_shell_started(void) { return rayStarted; }"));
        let (register, start, deliver) = (scene.find("ray_ui_set_request_handler(ray_request);").unwrap(), scene.find("ray_start();").unwrap(), scene.find("[RayAlarm deliverPending];").unwrap());
        assert!(register < start && start < deliver, "registrar antes de arrancar, entregar después");
        assert!(!scene.contains("/*RAY_ALARM"), "sin marcadores");
        // #519: las `alarm_*` son una rama más del atendedor común, antes de la barra de pestañas.
        let (alarm_branch, tabs_branch) = (scene.find("if ([o hasPrefix:@\"alarm_\"]) { [RayAlarm handle:id op:o arg:a]; return; }").unwrap(), scene.find("if ([o isEqualToString:@\"tab_bar\"]").unwrap());
        assert!(alarm_branch < tabs_branch && scene.matches("static void ray_request(").count() == 1, "{scene}");
        // Sin std/alarm: el shell de siempre, en Objective-C.
        let _ = std::fs::remove_dir_all(&base);
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), ShellOptions::default(), &[]).unwrap();
        assert!(!base.join("Shell/RayAlarm.swift").exists());
        let scene = std::fs::read_to_string(base.join("Shell/SceneDelegate.m")).unwrap();
        assert!(!scene.contains("RayAlarm") && !scene.contains("/*RAY_ALARM") && scene.contains("ray_ui_shell_capabilities(1023);\n      ray_start();\n"), "{scene}");
        assert!(!std::fs::read_to_string(base.join("App.xcodeproj/project.pbxproj")).unwrap().contains("swift"));
        assert!(!std::fs::read_to_string(base.join("App.xcconfig")).unwrap().contains("SWIFT_"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// M324 (ray808 #18): `[ios] background_audio` activa la sesión `playback` en el AppDelegate y
    /// enlaza AVFoundation; AudioToolbox (std/audio) se enlaza siempre. El plist admite arrays.
    #[test]
    fn background_audio_configures_the_session_and_the_frameworks() {
        let base = std::env::temp_dir().join(format!("ray_ios_audio_{}", std::process::id()));
        for (bg, want) in [(true, true), (false, false)] {
            let _ = std::fs::remove_dir_all(&base);
            let opts = ShellOptions { background_audio: bg, ..Default::default() };
            write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), opts, &[]).unwrap();
            let src = std::fs::read_to_string(base.join("Shell/AppDelegate.m")).unwrap();
            assert_eq!(src.contains("[session setCategory:AVAudioSessionCategoryPlayback error:nil];"), want, "bg={bg}");
            assert_eq!(src.contains("#import <AVFoundation/AVFoundation.h>"), want, "bg={bg}");
            assert!(!src.contains("/*RAY_AUDIO"), "sin marcadores: {src}");
            let cfg = std::fs::read_to_string(base.join("App.xcconfig")).unwrap();
            assert_eq!(cfg.contains("-framework AVFoundation"), want, "bg={bg}");
            assert!(cfg.contains("-framework AudioToolbox"), "std/audio siempre enlazable");
        }
        let _ = std::fs::remove_dir_all(&base);
        let p = info_plist(&[("UIBackgroundModes".to_string(), crate::manifest::PlistValue::Array(vec!["audio".to_string()]))]);
        assert!(p.contains("<key>UIBackgroundModes</key><array><string>audio</string></array>"), "{p}");
    }

    /// M442 (IDEAS §121): el AppDelegate es el delegate del centro de notificaciones desde el
    /// arranque (pulsación que abre la app incluida), reenvía las pulsaciones como evento
    /// `"notification"` con el tag de `notify.event_tap`, y el xcconfig enlaza UserNotifications.
    #[test]
    fn the_shell_delegates_user_notifications_to_the_program() {
        assert!(APP_DELEGATE_M.contains("[UNUserNotificationCenter currentNotificationCenter].delegate = self;"));
        assert!(APP_DELEGATE_M.contains("didReceiveNotificationResponse:(UNNotificationResponse *)response"));
        assert!(APP_DELEGATE_M.contains("ray_ui_push_event(\"notification\", 0, tag.UTF8String);"));
        assert!(APP_DELEGATE_M.contains("UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList"));
        let cfg = xcconfig("App", "org.example.app", "1.0.0", &Signing::default(), &ShellOptions::default());
        assert!(cfg.contains("-framework UserNotifications"), "{cfg}");
        // ray-remote #504: std/keychain usa Keychain Services también en iOS.
        assert!(cfg.contains("-framework Security"), "{cfg}");
        // ray-giftcard #566: ui.authenticate.
        assert!(cfg.contains("-framework LocalAuthentication"), "{cfg}");
    }

    #[test]
    fn the_xcconfig_carries_the_resolved_signing() {
        let s = Signing { team: Some("ABC123".into()), style: Some("Automatic".into()) };
        let text = xcconfig("Demo", "org.raylang.demo", "1.0.0", &s, &ShellOptions::default());
        assert!(text.contains("DEVELOPMENT_TEAM = ABC123"), "{text}");
        assert!(text.contains("CODE_SIGN_STYLE = Automatic"), "{text}");
        // Y el round-trip: lo que el bundle escribe, la siguiente regeneración lo preserva.
        let back = Signing::from_xcconfig(&text);
        assert_eq!(back.team.as_deref(), Some("ABC123"));
        let bare = xcconfig("Demo", "org.raylang.demo", "1.0.0", &Signing::default(), &ShellOptions::default());
        assert!(!bare.contains("DEVELOPMENT_TEAM"), "{bare}");
    }

    /// M330 D5: el shell de desarrollo registra su bundle id como esquema URL y entrega a la
    /// librería (`ray_dev_link`) las URLs que llegan al conectar la escena o con la app abierta.
    #[test]
    fn the_dev_shell_registers_its_url_scheme_and_hands_links_to_the_library() {
        let base = std::env::temp_dir().join(format!("ray-ios-devlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let opts = ShellOptions { devtools: true, url_scheme: Some("org.example.app.dev".to_string()), ..Default::default() };
        write_project(&base, "App", "org.example.app.dev", "1.0.0", &Signing::default(), opts, &[]).unwrap();
        let plist = std::fs::read_to_string(base.join("Shell/Info.plist")).unwrap();
        assert!(plist.contains("<key>CFBundleURLSchemes</key><array><string>org.example.app.dev</string></array>"));
        let scene = std::fs::read_to_string(base.join("Shell/SceneDelegate.m")).unwrap();
        assert!(scene.contains("extern void ray_dev_link(const char *url);"));
        assert!(scene.contains("connectionOptions.URLContexts"));
        assert!(scene.contains("openURLContexts:(NSSet<UIOpenURLContext *> *)URLContexts"));
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), ShellOptions::default(), &[]).unwrap();
        let plist = std::fs::read_to_string(base.join("Shell/Info.plist")).unwrap();
        assert!(!plist.contains("CFBundleURLTypes"));
        let scene = std::fs::read_to_string(base.join("Shell/SceneDelegate.m")).unwrap();
        assert!(!scene.contains("ray_dev_link"));
        let _ = std::fs::remove_dir_all(&base);
    }
    /// M458 (pepa #412–#417): lo que App Store Connect exige al shell.
    #[test]
    fn the_shell_carries_what_the_store_validates() {
        use crate::manifest::PlistValue;
        let base = std::env::temp_dir().join(format!("ray_ios_m458_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let read = |rel: &str| std::fs::read_to_string(base.join(rel)).unwrap();

        // Por defecto: build 1, iPhone + iPad, las orientaciones que pasan la validación y el
        // manifiesto de privacidad del runtime.
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), ShellOptions::default(), &[]).unwrap();
        let (plist, cfg, pbx) = (read("Shell/Info.plist"), read("App.xcconfig"), read("App.xcodeproj/project.pbxproj"));
        assert!(plist.contains("<key>CFBundleVersion</key><string>$(CURRENT_PROJECT_VERSION)</string>"), "{plist}");
        assert!(cfg.contains("CURRENT_PROJECT_VERSION = 1\n") && cfg.contains("TARGETED_DEVICE_FAMILY = 1,2\n"), "{cfg}");
        assert!(plist.contains("<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>"), "{plist}");
        assert!(plist.contains("<key>UISupportedInterfaceOrientations~ipad</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationPortraitUpsideDown</string>"), "{plist}");
        assert!(!plist.contains("UIRequiresFullScreen") && !plist.contains("CFBundleLocalizations"), "{plist}");
        assert_eq!(read("Shell/PrivacyInfo.xcprivacy"), PRIVACY_MANIFEST);
        assert!(pbx.contains("/* PrivacyInfo.xcprivacy in Resources */"), "{pbx}");

        // Con las claves del ray.toml: solo iPhone y vertical, build 42, manifiesto propio, dos
        // idiomas, y una clave de `[app.plist]` que SUSTITUYE a la del shell (#415).
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let own = base.join("own.xcprivacy");
        std::fs::write(&own, "<plist>own</plist>").unwrap();
        let opts = ShellOptions {
            build: Some(42),
            devices: vec!["iphone".to_string()],
            orientations: vec!["portrait".to_string()],
            privacy_manifest: Some(own),
            localizations: vec![
                ("en".to_string(), vec![("NSCameraUsageDescription".to_string(), "Scan the \"box\"".to_string())]),
                ("es".to_string(), vec![("NSCameraUsageDescription".to_string(), "Escanear".to_string())]),
            ],
            ..Default::default()
        };
        let extra = vec![
            ("CFBundleDevelopmentRegion".to_string(), PlistValue::Str("es".to_string())),
            ("NSCameraUsageDescription".to_string(), PlistValue::Str("Escanear".to_string())),
        ];
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), opts, &extra).unwrap();
        let (plist, cfg, pbx) = (read("Shell/Info.plist"), read("App.xcconfig"), read("App.xcodeproj/project.pbxproj"));
        assert!(cfg.contains("CURRENT_PROJECT_VERSION = 42\n") && cfg.contains("TARGETED_DEVICE_FAMILY = 1\n"), "{cfg}");
        assert!(plist.contains("<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationPortrait</string></array>"), "{plist}");
        assert!(!plist.contains("~ipad") && !plist.contains("UIRequiresFullScreen"), "{plist}");
        assert_eq!(plist.matches("<key>CFBundleDevelopmentRegion</key>").count(), 1, "{plist}");
        assert!(plist.contains("<key>CFBundleDevelopmentRegion</key><string>es</string>"), "{plist}");
        assert!(plist.contains("<key>CFBundleLocalizations</key><array><string>en</string><string>es</string></array>"), "{plist}");
        assert_eq!(read("Shell/PrivacyInfo.xcprivacy"), "<plist>own</plist>");
        assert_eq!(read("Shell/en.lproj/InfoPlist.strings"), "\"NSCameraUsageDescription\" = \"Scan the \\\"box\\\"\";\n");
        assert_eq!(read("Shell/es.lproj/InfoPlist.strings"), "\"NSCameraUsageDescription\" = \"Escanear\";\n");
        assert!(pbx.contains("lastKnownFileType = folder; path = \"en.lproj\"") && pbx.contains("/* es.lproj in Resources */"), "{pbx}");

        // Un iPad con menos de las cuatro orientaciones pide pantalla completa.
        let _ = std::fs::remove_dir_all(&base);
        let opts = ShellOptions { devices: vec!["ipad".to_string()], orientations: vec!["landscape_left".to_string(), "landscape_right".to_string()], ..Default::default() };
        write_project(&base, "App", "org.example.app", "1.0.0", &Signing::default(), opts, &[]).unwrap();
        let (plist, cfg) = (read("Shell/Info.plist"), read("App.xcconfig"));
        assert!(cfg.contains("TARGETED_DEVICE_FAMILY = 2\n"), "{cfg}");
        assert!(plist.contains("<key>UIRequiresFullScreen</key><true/>") && !plist.contains("<key>UISupportedInterfaceOrientations</key>"), "{plist}");
        let _ = std::fs::remove_dir_all(&base);
    }

}
