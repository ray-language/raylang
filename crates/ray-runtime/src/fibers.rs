//! F1 del arco de concurrencia nativa (`docs/diseno-concurrencia-nativa.md` §5): scheduler M:N de
//! **fibras** para el binario transpilado, sustituto del hilo-por-conexión (medido: 1002 hilos y
//! ~265 KB/conexión a `-c 1000`, contra los 13 hilos y 23 KB del mismo modelo en la VM).
//!
//! Piezas:
//! - **Corrutinas con pila propia** (`corosensei`): el código generado sigue pareciendo bloqueante
//!   (cero coloreado); la pila es `mmap` con página de guarda, así que la RESERVA (128 KiB por
//!   defecto) es virtual y solo cuestan las páginas tocadas (medido: 4-12 KiB en `net/webserver`).
//! - **Workers**: N hilos (= cores, o `RAYLANG_THREADS`), cada uno con SU cola. Una fibra queda
//!   FIJADA al worker que le toca al nacer y siempre reanuda en ÉL. No es una
//!   preferencia: es CORRECCIÓN. Con opt3+LTO, LLVM cachea la dirección de un thread-local a
//!   través del cambio de contexto (el asm de corosensei no le dice que el hilo puede cambiar);
//!   una fibra que migrara escribiría en los TLS del hilo ANTIGUO — UB real, cazado por el test
//!   de estrés del reactor SOLO en release (yielder nulo, RefCell double-borrow, SIGBUS). Fijar
//!   la fibra hace válida para siempre cualquier dirección TLS que su código cachee. (Es el
//!   hazard clásico de las corrutinas stackful compiladas; Go lo evita porque SU compilador
//!   conoce los puntos de cesión — nosotros no controlamos LLVM.) Robar trabajo entre workers
//!   queda PROHIBIDO por lo mismo, no "pendiente".
//!   El worker de origen se elige al nacer como el que MENOS fibras vivas tiene fijadas (empate:
//!   round-robin). M254 (ray-sublime IDEAS §88): con round-robin puro, la fibra nº k y la nº k+N
//!   compartían worker aunque las de en medio hubieran terminado; si una de las dos computa sin
//!   ceder, la otra no reanuda —su despertar del reactor llega a tiempo, pero a una cola que nadie
//!   atiende— y sus `sleep`/`select_timeout` vencen tarde (medido: 1500 ms para un plazo de 50).
//!   Repartir por fibras VIVAS hace que dos fibras concurrentes solo compartan worker cuando hay
//!   más fibras vivas que workers; ahí la fijación sigue mandando: una fibra ocupada en CPU
//!   retrasa a sus vecinas de worker hasta que cede (documentado en SPEC §concurrencia).
//! - **Reactor**: un hilo con kqueue/epoll **persistente** (a diferencia de `src/poll.rs` de la VM,
//!   que crea y destruye el poller en cada llamada) + una tubería de despertar (CLOEXEC, como la
//!   auditoría de IDEAS §53.4) + temporizadores para `sleep`.
//!
//! La cesión "profunda" (aparcar desde dentro de `__ray_socket_read`, a N marcos del arranque de la
//! fibra) usa un TLS con el yielder de la fibra en ejecución, repuesto tras cada reanudación
//! (ver `suspend`).
//!
//! **Seguridad del movimiento entre workers**: el binario transpilado usa `Rc` en sus valores; mover
//! una fibra suspendida a otro hilo es correcto por el MISMO argumento que en la VM (M38): los
//! valores de una fibra no se comparten con otras (aislamiento del modelo de actores), así que sus
//! contadores `Rc` solo los toca la fibra dueña, esté en el hilo que esté.

use corosensei::stack::DefaultStack;
use corosensei::{Coroutine, CoroutineResult, Yielder};
use std::cell::Cell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Motivo por el que una fibra devuelve el control al scheduler. Los parks de E/S llevan un
/// deadline OPCIONAL (M56.4 del lado nativo: el timeout de lectura de un socket no-bloqueante no
/// puede ser SO_RCVTIMEO — vive en el park, como el `read_deadline` de la VM); al reanudar, la
/// fibra recibe un `bool`: ¿despertó por VENCIMIENTO (true) o por readiness (false)?
enum Park {
    /// Aparca hasta que el fd esté listo para leer (o venza el deadline).
    Read(i32, Option<Instant>),
    /// Aparca hasta que el fd esté listo para escribir (o venza el deadline).
    Write(i32, Option<Instant>),
    /// Aparca hasta el instante dado (`sleep`).
    SleepUntil(Instant),
    /// F3: aparca en una LISTA DE ESPERAS (canales/tareas/actividad del binario transpilado). El
    /// u64 es la generación vista al decidir esperar: si al registrar ya cambió, hubo un despertar
    /// entre soltar el lock de la condición y suspender → re-encolar (anti despertar-perdido).
    WaitOn(WaitList, u64),
    /// M319: espera de lista con PLAZO (select_timeout): al vencer, la fibra despierta aunque
    /// no haya actividad. Es el único uso que queda del temporizador de espera del reactor.
    WaitOnTimeout(WaitList, u64, Instant),
    /// Cede el turno y vuelve al final de la cola de listas.
    Yield,
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    Read,
    Write,
}

type FiberCo = Coroutine<bool, Park, ()>;

/// Una fibra en vuelo: la corrutina + la celda donde se publica su resultado.
struct Task {
    /// PERFORMANCE §40: `None` hasta la PRIMERA vez que la fibra corre. Una fibra lanzada y aún no
    /// arrancada es solo su clausura (`start`): no ocupa pila, así que mil `spawn` seguidos no
    /// piden mil pilas a la vez (cada una se toma al arrancar y se recicla al terminar).
    co: Option<FiberCo>,
    /// La clausura de una fibra que aún no ha arrancado (ver `co`).
    start: Option<Box<dyn FnOnce() + Send>>,
    /// M363: bytes de RESERVA de la pila de `co` — solo las del tamaño por defecto se
    /// reciclan en `STACK_CACHE` al terminar (ver `recycle_stack`).
    stack_bytes: usize,
    done: Arc<DoneCell>,
    /// Almacén FIBER-LOCAL genérico (viaja con la fibra entre workers): el binario transpilado
    /// guarda aquí su contexto (token de cancelación, pila de scopes, profundidad de try_call),
    /// que en el modelo de hilos eran thread-locals. Ver `with_local`.
    local: Option<Box<dyn std::any::Any>>,
    /// Con qué valor reanudar: ¿el último park despertó por VENCIMIENTO del deadline?
    timed_out: bool,
    /// Worker al que esta fibra está FIJADA (ver el doc del módulo: no migra jamás).
    home: usize,
    /// M295: profundidad de llamadas raylang de ESTA fibra (marcos vivos), guardada al aparcar y
    /// repuesta en `DEPTH` al reanudar. El binario transpilado la incrementa en cada prólogo de
    /// función y corta en `max_call_depth()` con el mismo error que la VM.
    depth: u32,
    /// M296: dominio de handles de la fibra (0 = principal; `spawn` hereda, `spawn_isolated`
    /// estrena). Como `depth`, se intercambia con `DOMAIN` alrededor de cada `resume`.
    domain: u64,
}

thread_local! {
    /// M365: índice del worker que corre en ESTE hilo (-1 fuera de un worker).
    pub static WORKER: std::cell::Cell<isize> = const { std::cell::Cell::new(-1) };
    /// M295: marcos raylang vivos en la fibra (o hilo) que corre en ESTE worker. Es un `Cell`
    /// thread-local y no un campo del contexto por fibra porque se toca en CADA llamada: el
    /// scheduler la intercambia con `Task::depth` alrededor de cada `resume`.
    pub static DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// M296: dominio de handles del actor que corre en ESTE worker (ver `Task::domain`).
    pub static DOMAIN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// M296: un dominio de handles nuevo, nunca visto (para `spawn_isolated`).
pub fn fresh_domain() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// M295: el límite de marcos raylang por fibra/hilo — `RAYLANG_MAX_DEPTH=N` (mínimo 16; por
/// defecto 1024), el MISMO mando y default que la VM (`runtime::max_call_depth`). Se lee una vez.
pub fn max_call_depth() -> u32 {
    static LIMIT: OnceLock<u32> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("RAYLANG_MAX_DEPTH").ok().and_then(|v| v.parse::<u32>().ok()).map(|n| n.max(16)).unwrap_or(1024)
    })
}

// SAFETY: corosensei NO marca `Coroutine` como Send a propósito — una pila suspendida puede contener
// valores no-Send (aquí: los `Rc` del binario transpilado) y el sistema de tipos ya no los ve. Este
// impl es la decisión consciente que habilita el modelo M:N, y su corrección se apoya en dos cosas:
// (1) EXCLUSIÓN: una Task es propiedad de exactamente un dueño a la vez (un worker mientras corre,
//     la cola/el reactor mientras espera); el movimiento entre hilos pasa por Mutex → hay
//     happens-before entre el último toque en un hilo y el primero en el siguiente.
// (2) AISLAMIENTO (el argumento de M38 en la VM): los valores de una fibra no se comparten con otras
//     fibras — los contadores `Rc` de su pila solo los toca la fibra dueña, esté en el worker que
//     esté. Lo que cruza fibras cruza por canales (F3), que imponen su propia sincronización.
// El slot `local` (Box<dyn Any>, sin cota Send) viaja bajo el MISMO argumento: es estado privado
// de la fibra, solo accesible mientras ELLA corre (puntero TLS publicado alrededor de resume).
// (3) FIJACIÓN: la Task cruza hilos solo como DATO (worker→reactor→worker); su código EJECUTA
//     siempre en su worker de origen (`home`), lo que además hace válidas las direcciones TLS
//     que LLVM cachee a través de una suspensión (ver el doc del módulo).
unsafe impl Send for Task {}

/// Celda de terminación de una fibra: `None` mientras corre; `Ok`/`Err(mensaje del panic)` al
/// acabar. `wl` (F3): los joins desde OTRA fibra esperan aquí aparcados de verdad.
struct DoneCell {
    /// El resultado, escrito una vez al terminar la fibra. `OnceLock` y no `Mutex`: la mayoría de
    /// las fibras terminan sin que nadie use su `JoinHandle` (el binario emitido observa por su
    /// propia tarea), y un `Mutex` + `Condvar` por fibra eran dos objetos del sistema creados y
    /// destruidos por `spawn` en macOS.
    state: OnceLock<Result<(), String>>,
    /// Alguien espera (o va a esperar) por `cv` o `wl`: solo entonces `finish` despierta.
    watched: std::sync::atomic::AtomicBool,
    cv_lock: Mutex<()>,
    cv: Condvar,
    wl: WaitList,
    /// PERFORMANCE §40: worker en cuya cola espera la fibra mientras no ha arrancado (`pull_home`).
    home: std::sync::atomic::AtomicUsize,
    /// La fibra ya arrancó (tiene pila y worker para siempre) o nació fijada (`spawn_local`, el
    /// `main`): nadie puede traérsela.
    settled: std::sync::atomic::AtomicBool,
}

/// PERFORMANCE §40: referencia a una fibra para quien va a ESPERARLA. Ver `pull_home`.
#[derive(Clone)]
pub struct FiberRef(Arc<DoneCell>);

/// Cuántas entradas de la cola ajena se miran, como mucho, buscando la fibra esperada.
const PULL_SCAN: usize = 32;

impl FiberRef {
    /// Quien va a esperar a esta fibra se la TRAE a su worker si aún no ha arrancado (el relevo de
    /// `join` de Cilk y de ForkJoin). Una fibra sin arrancar es solo su clausura, así que cambiarla
    /// de cola es legal; arrancada, queda fijada como siempre. Sin esto, `spawn` + `join` son dos
    /// despertares entre hilos (ida y vuelta); con esto la hija corre en el worker de la madre en
    /// cuanto esta aparca, y la despierta sin salir del hilo. Llamar desde una fibra, justo antes
    /// de aparcar a esperarla. Si la fibra ya arrancó (o la saca su worker en la carrera), no hace nada.
    pub fn pull_home(&self) {
        use std::sync::atomic::Ordering::{Relaxed, SeqCst};
        let d = &self.0;
        if d.settled.load(Relaxed) {
            return;
        }
        let me = WORKER.with(|w| w.get());
        if me < 0 || CURRENT.with(|c| c.get()).is_null() {
            return;
        }
        let me = me as usize;
        let home = d.home.load(Relaxed);
        if home == me {
            return;
        }
        let s = sched();
        // Solo si este worker se va a quedar SIN NADA al aparcar la madre: con otra fibra en su
        // cola, traerse esta la pondría en fila detrás (o delante) de aquella y dejaría ocioso al
        // worker que ya la tenía (medido en Linux: `parallel` 33 → 63 ms sin esta condición).
        if s.queues[me].pending.load(SeqCst) > 0 {
            return;
        }
        let taken = {
            let mut q = s.queues[home].q.lock().unwrap();
            let pos = q.iter().take(PULL_SCAN).position(|t| Arc::ptr_eq(&t.done, d) && t.co.is_none());
            pos.and_then(|i| q.remove(i))
        };
        let Some(mut t) = taken else { return };
        s.queues[home].pending.fetch_sub(1, SeqCst);
        s.alive[home].fetch_sub(1, Relaxed);
        s.alive[me].fetch_add(1, Relaxed);
        t.home = me;
        d.home.store(me, Relaxed);
        // Al FRENTE de la cola propia: es lo que la madre espera. Sin despertar a nadie: este
        // worker está despierto (corre a la madre) y mira su cola en cuanto ella aparque.
        let wq = &s.queues[me];
        wq.q.lock().unwrap().push_front(t);
        wq.pending.fetch_add(1, SeqCst);
    }
}

/// Asa de espera de una fibra. Desde un hilo plano (`main`, tests) bloquea en la condvar; desde
/// una FIBRA cede el turno entre comprobaciones — con fibras FIJADAS a su worker, bloquear el
/// hilo dentro de una fibra interbloquearía a las hermanas del mismo worker (la esperada podría
/// no correr nunca). El despertar por lista de esperas (sin ceder en bucle) es de F3.
pub struct JoinHandle {
    done: Arc<DoneCell>,
}

impl JoinHandle {
    /// La referencia para quien vaya a esperar a la fibra (`FiberRef::pull_home`).
    pub fn fiber(&self) -> FiberRef {
        FiberRef(self.done.clone())
    }

    pub fn join(self) -> Result<(), String> {
        let d = &self.done;
        // `watched` ANTES de mirar el resultado: `finish` escribe el resultado y luego lee
        // `watched`, así que o él nos ve y despierta, o nosotros vemos ya el resultado.
        d.watched.store(true, std::sync::atomic::Ordering::SeqCst);
        if in_fiber() {
            // F3: espera de lista (aparcada de verdad), no ceder-en-bucle. `prepare` ANTES de
            // mirar el resultado: el protocolo anti despertar-perdido de WaitList.
            loop {
                let seen = d.wl.prepare();
                if let Some(r) = d.state.get() {
                    return r.clone();
                }
                block_on(&d.wl, seen);
            }
        }
        let mut g = d.cv_lock.lock().unwrap();
        loop {
            if let Some(r) = d.state.get() {
                return r.clone();
            }
            g = d.cv.wait(g).unwrap();
        }
    }
}

/// F3 — LISTA DE ESPERAS: la primitiva de bloqueo de condición para fibras (canales, tareas,
/// actividad). Sustituye al interino de F2 (ceder-en-bucle, que quemaba CPU con esperas ociosas).
///
/// Protocolo anti despertar-perdido (el clásico de las condvars, en versión fibras):
/// el esperador lee la GENERACIÓN con el lock de su condición aún tomado (`prepare`), lo suelta y
/// suspende con `block_on`; el worker, al registrar la fibra, re-lee la generación — si cambió
/// entre el prepare y el registro, hubo un `wake_all` en la ventana y la fibra se re-encola en vez
/// de dormirse (el llamador rechequea su condición en bucle, como con una condvar).
///
/// CANCELACIÓN (H21-N3, rehecha en M319): la fibra cancelada la despierta su CANCELADOR — el
/// binario emitido guarda, por tarea, la lista en la que está aparcada (`parked`), y `cancel_task`
/// hace `wake_all` sobre ella tras poner el flag; el llamador rechequea condición y cancelación al
/// despertar. Antes cada espera armaba un pulso de 10 ms en el reactor (un op + un byte por la
/// tubería en cada park) solo para notar la cancelación; ahora la nota de inmediato y una espera
/// no cuesta nada al reactor. Solo `block_on_timeout` (select_timeout) arma un temporizador.
#[derive(Clone)]
pub struct WaitList(Arc<WlInner>);

struct WlInner {
    generation: std::sync::atomic::AtomicU64,
    waiters: Mutex<Vec<(u64, Task)>>,
    /// Esperadores registrados (o registrándose). `wake_all` no toma el cerrojo si es cero: casi
    /// todos los despertares caen sobre una lista vacía (una tarea que termina sin que nadie la
    /// espere todavía), y en macOS el primer `lock` de un `Mutex` de std además lo crea. Protocolo
    /// de Dekker con `generation`: el que registra sube esto y LUEGO relee la generación; el que
    /// despierta avanza la generación y LUEGO lee esto. Al menos uno ve al otro.
    registered: std::sync::atomic::AtomicUsize,
}

impl Default for WaitList {
    fn default() -> Self {
        Self::new()
    }
}

impl WaitList {
    pub fn new() -> WaitList {
        WaitList(Arc::new(WlInner { generation: std::sync::atomic::AtomicU64::new(0), waiters: Mutex::new(Vec::new()), registered: std::sync::atomic::AtomicUsize::new(0) }))
    }

    /// Lee la generación actual. Llamar CON el lock de la condición tomado, antes de soltarlo.
    pub fn prepare(&self) -> u64 {
        self.0.generation.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Despierta a TODOS los esperadores (y avanza la generación, cerrando la ventana del
    /// despertar perdido). Un temporizador de espera con plazo ya vencido no encuentra su id y se
    /// descarta solo.
    pub fn wake_all(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        self.0.generation.fetch_add(1, SeqCst);
        if self.0.registered.load(SeqCst) == 0 {
            return;
        }
        let woken: Vec<(u64, Task)> = std::mem::take(&mut *self.0.waiters.lock().unwrap());
        if woken.is_empty() {
            return;
        }
        self.0.registered.fetch_sub(woken.len(), SeqCst);
        let s = sched();
        for (_, t) in woken {
            s.enqueue(t);
        }
    }

    /// Saca un esperador por id (lo usa el pulso de cancelación del reactor). `None` = ya despertó.
    fn remove(&self, id: u64) -> Option<Task> {
        let mut w = self.0.waiters.lock().unwrap();
        w.iter().position(|(wid, _)| *wid == id).map(|pos| {
            self.0.registered.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            w.swap_remove(pos).1
        })
    }
}

/// Suspende la fibra actual hasta el próximo `wake_all` de `wl` (o el pulso de 10 ms). `seen` es
/// la generación devuelta por `prepare` ANTES de soltar el lock de la condición. Solo en fibra
/// (el hilo `main` espera por la condvar de siempre; el runtime emitido elige la vía).
pub fn block_on(wl: &WaitList, seen: u64) {
    suspend(Park::WaitOn(wl.clone(), seen));
}

/// Como `block_on`, con plazo: despierta al próximo `wake_all` o cuando pasen `ms` milisegundos,
/// lo que llegue antes (M319: lo usa `select_timeout`, que re-escanea y rechequea su deadline).
pub fn block_on_timeout(wl: &WaitList, seen: u64, ms: i64) {
    block_on_timeout_for(wl, seen, Duration::from_millis(ms.max(0) as u64));
}

/// `block_on_timeout` con el plazo como `Duration` (sub-milisegundo: el resto exacto de un
/// `select_timeout`, raylb L21).
pub fn block_on_timeout_for(wl: &WaitList, seen: u64, d: Duration) {
    suspend(Park::WaitOnTimeout(wl.clone(), seen, Instant::now() + d));
}

/// Operaciones que los workers encargan al reactor (via buzón + tubería de despertar).
enum Op {
    Wait(i32, Dir, Option<Instant>, Task),
    Timer(Instant, Task),
    /// Pulso de cancelación de una espera de lista (F3): al vencer, si el id sigue en la lista,
    /// se despierta esa fibra (rechequeará condición y cancelación y re-esperará).
    WaitPoll(Instant, WaitList, u64),
}

/// La cola de UN worker: solo su dueño saca; cualquiera (spawn, reactor) mete.
#[repr(align(128))]
struct WorkerQueue {
    q: Mutex<VecDeque<Task>>,
    cv: Condvar,
    /// M372: ¿cesión cooperativa activa? (`RAYLANG_COOP=0` la apaga). Copia por worker: el camino
    /// caliente no lee ningún estático compartido con otros hilos.
    coop_enabled: bool,
    /// M319: tareas encoladas y aún no sacadas — el spin-then-park del worker mira esto sin tomar el lock.
    pending: std::sync::atomic::AtomicUsize,
    /// M363: el dueño está DORMIDO en `cv` (se pone bajo el lock de `q`, justo
    /// antes de `wait`, y se quita al salir). Quien encola solo notifica si está a `true`: en Linux
    /// `Condvar::notify_one` de std es un `futex_wake` INCONDICIONAL (una syscall por encolado aunque
    /// el worker esté corriendo o girando); en macOS `pthread_cond_signal` toma su lock interno.
    sleeping: std::sync::atomic::AtomicBool,
    /// M364: el dueño está en su spin-then-park: despierto Y libre (sin fibra en ejecución).
    /// `pick_home` prefiere estos workers entre los de carga mínima: la fibra nueva corre de
    /// inmediato y sin despertar a nadie.
    spinning: std::sync::atomic::AtomicBool,
}

struct Scheduler {
    /// Una cola POR WORKER (fijación de fibras, ver el doc del módulo). El sharding además evita
    /// la contención de una cola global.
    queues: Vec<WorkerQueue>,
    /// Desempate round-robin del reparto de fibras nuevas entre workers.
    next_home: std::sync::atomic::AtomicUsize,
    /// Fibras VIVAS fijadas a cada worker (M254): sube en `spawn`, baja al terminar la fibra. Es la
    /// carga que decide el `home` de una fibra nueva (el mínimo; ver el doc del módulo).
    alive: Vec<std::sync::atomic::AtomicUsize>,
    /// Buzón del reactor: los workers dejan aquí los aparcados y tocan la tubería.
    inbox: Mutex<Vec<Op>>,
    /// Extremo de escritura de la tubería de despertar del reactor.
    wake_wr: i32,
    /// M358: ¿reactor POR WORKER? Cada worker tiene su propio poller y sus temporizadores; un
    /// aparcado de E/S no cruza de hilo (ni buzón, ni tubería, ni condvar). Se elige al arrancar
    /// (`RAYLANG_REACTOR=local|shared`); con `false` el modelo es el de siempre (un hilo reactor).
    local_reactor: bool,
    /// M358: la tubería de despertar de CADA worker (modo local): quien encola en una cola cuyo
    /// dueño está dormido en su poller le escribe un byte.
    worker_wake_wr: Vec<i32>,
    /// M358: ¿está el worker dormido (o a punto) en su poller? Protocolo Dekker con `pending`:
    /// el worker publica `polling = true` y relee `pending`; el que encola incrementa `pending`
    /// y relee `polling`. Al menos uno de los dos ve al otro.
    polling: Vec<std::sync::atomic::AtomicBool>,
}

impl Scheduler {
    /// M254: elige el worker de origen de una fibra nueva — el de MENOS fibras vivas fijadas; el
    /// empate lo rompe un cursor round-robin (así, con todos a cero, el reparto sigue siendo
    /// circular). Lectura relajada de N contadores: una carrera solo puede dar un reparto
    /// ligeramente peor, nunca incorrecto (la fijación es al valor devuelto, no al mínimo).
    fn pick_home(&self) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        let n = self.queues.len();
        let start = self.next_home.fetch_add(1, Relaxed) % n;
        let mut min_load = usize::MAX;
        for w in 0..n {
            min_load = min_load.min(self.alive[w].load(Relaxed));
        }
        // M364: entre los workers de carga MÍNIMA, preferir uno que esté en su spin (despierto Y
        // libre): la fibra nueva corre de inmediato sin despertar a nadie. Con el desempate
        // round-robin puro, cada spawn de corta vida caía en un worker distinto que ya se había
        // dormido y pagaba un despertar por futex (medido en una VM Linux de 4 vCPU: spawn +
        // respuesta 42 µs con 4 workers, 1,8 con esta preferencia). Un worker despierto pero
        // OCUPADO no se prefiere: la nueva esperaría detrás de la que corre (M254). El reparto
        // por fibras vivas sigue mandando: la preferencia solo rompe empates.
        let mut best: Option<usize> = None;
        let mut fallback = start;
        let mut have_fallback = false;
        for k in 0..n {
            let w = (start + k) % n;
            if self.alive[w].load(Relaxed) != min_load {
                continue;
            }
            if !have_fallback {
                fallback = w;
                have_fallback = true;
            }
            if self.queues[w].spinning.load(Relaxed) {
                best = Some(w);
                break;
            }
        }
        let best = best.unwrap_or(fallback);
        self.alive[best].fetch_add(1, Relaxed);
        best
    }

    /// Encola una fibra LISTA en la cola de su worker de origen (nunca en otra).
    fn enqueue(&self, t: Task) {
        let home = t.home;
        let wq = &self.queues[home];
        wq.q.lock().unwrap().push_back(t);
        wq.pending.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.local_reactor {
            // M358: el dueño duerme en su poller, no en la condvar.
            if self.polling[home].load(std::sync::atomic::Ordering::SeqCst) {
                sys::wake(self.worker_wake_wr[home], 1);
            }
        } else if wq.sleeping.load(std::sync::atomic::Ordering::SeqCst) {
            // Sin carrera: el push va bajo el lock de `q` y el worker pone `sleeping` bajo ese
            // mismo lock antes de dormir, así que o ve la tarea al tomar el lock o nosotros vemos
            // `sleeping` tras soltarlo.
            wq.cv.notify_one();
        }
    }

    fn to_reactor(&self, op: Op) {
        let was_empty = {
            let mut q = self.inbox.lock().unwrap();
            let e = q.is_empty();
            q.push(op);
            e
        };
        // F5: un byte por LOTE, no por op — si el buzón no estaba vacío, ya hay un byte pendiente
        // en la tubería (persiste hasta el drain del reactor): escribir otro solo cuesta syscall.
        if was_empty {
            sys::wake(self.wake_wr, 1);
        }
    }
}

/// Default PROGRAMÁTICO de la pila de fibra en KiB (0 = no fijado). Lo fija el binario emitido
/// ANTES de la primera fibra — p. ej. 1 MiB cuando el programa declara externs (FFI): el código C
/// asume pilas de hilo grandes y los 128 KiB de una fibra pueden quedarse cortos (la página de
/// guarda convierte el desborde en SIGSEGV limpio, pero mudo). Reserva virtual: solo cuestan las
/// páginas tocadas.
static DEFAULT_STACK_KIB: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Fija el default de pila de fibra (KiB). Llamar ANTES de la primera fibra (el tamaño se decide
/// una sola vez); después es inerte. `RAY_FIBER_STACK_KIB` (el mando del usuario) siempre gana.
pub fn set_default_fiber_stack_kib(kib: usize) {
    DEFAULT_STACK_KIB.store(kib, std::sync::atomic::Ordering::Relaxed);
}

/// Tamaño de RESERVA de la pila de cada fibra. Reserva virtual: con página de guarda, solo cuestan
/// las páginas tocadas. Precedencia: `RAY_FIBER_STACK_KIB` (usuario) > default programático
/// (`set_default_fiber_stack_kib`, p. ej. FFI) > 128 KiB. Mínimo 32 KiB, por seguridad.
fn fiber_stack_size() -> usize {
    static SIZE: OnceLock<usize> = OnceLock::new();
    *SIZE.get_or_init(|| {
        std::env::var("RAY_FIBER_STACK_KIB")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .map(|k| k.max(32) * 1024)
            .unwrap_or_else(|| {
                // M295: el default sube de 128 KiB a 1 MiB, escalando con `RAYLANG_MAX_DEPTH` (1 KiB
                // por marco): el contador de profundidad debe saltar ANTES que la página de guarda
                // —medido: con 128 KiB una recursión de ~750 marcos moría por SIGBUS mudo, por
                // debajo de los 1024 que la VM permite—. Reserva virtual: solo cuestan las páginas
                // tocadas, así que una fibra corta sigue costando lo mismo.
                match DEFAULT_STACK_KIB.load(std::sync::atomic::Ordering::Relaxed) {
                    0 => (max_call_depth() as usize).max(1024) * 1024,
                    kib => kib.max(32) * 1024,
                }
            })
    })
}

fn sched() -> &'static Scheduler {
    static S: OnceLock<&'static Scheduler> = OnceLock::new();
    S.get_or_init(|| {
        let (wake_rd, wake_wr) = sys::wake_pipe();
        // Mismo mando que la VM: RAYLANG_THREADS acota los workers (1 = ejecución M:1).
        let workers = std::env::var("RAYLANG_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n >= 1)
            .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));
        // M358: reactor por worker (unix). Prototipo en M358 (PERFORMANCE.md §10: +5–8 % de
        // req/s con 2–4 workers) y DEFAULT desde M399 (§19, raykv #163): un aparcado de E/S en el
        // modo compartido costaba buzón + tubería + condvar (7,8 µs de CPU por petición frente a
        // 4,3), y el servidor mínimo pasa del 73 % al 93 % de Redis. `RAYLANG_REACTOR=shared`
        // recupera el hilo reactor único; Windows (WSAPoll) conserva siempre ese modelo.
        let local_reactor = cfg!(unix) && !matches!(std::env::var("RAYLANG_REACTOR").as_deref(), Ok("shared"));
        // M372: cesión cooperativa (RAYLANG_COOP=0 la apaga), copiada en cada cola.
        let coop_enabled = coop_enabled_from_env();
        let mut worker_wake_rd: Vec<i32> = Vec::new();
        let mut worker_wake_wr: Vec<i32> = Vec::new();
        if local_reactor {
            for _ in 0..workers {
                let (rd, wr) = sys::wake_pipe();
                worker_wake_rd.push(rd);
                worker_wake_wr.push(wr);
            }
        }
        let s: &'static Scheduler = Box::leak(Box::new(Scheduler {
            queues: (0..workers).map(|_| WorkerQueue { q: Mutex::new(VecDeque::new()), cv: Condvar::new(), coop_enabled, pending: std::sync::atomic::AtomicUsize::new(0), sleeping: std::sync::atomic::AtomicBool::new(false), spinning: std::sync::atomic::AtomicBool::new(false) }).collect(),
            next_home: std::sync::atomic::AtomicUsize::new(0),
            alive: (0..workers).map(|_| std::sync::atomic::AtomicUsize::new(0)).collect(),
            inbox: Mutex::new(Vec::new()),
            wake_wr,
            local_reactor,
            worker_wake_wr,
            polling: (0..workers).map(|_| std::sync::atomic::AtomicBool::new(false)).collect(),
        }));
        for i in 0..workers {
            let rd = worker_wake_rd.get(i).copied();
            std::thread::Builder::new()
                .name(format!("ray-fiber-worker-{i}"))
                .spawn(move || match rd {
                    Some(rd) => worker_loop_local(s, i, rd),
                    None => worker_loop(s, i),
                })
                .expect("could not start a fiber worker");
        }
        if !local_reactor {
            std::thread::Builder::new()
                .name("ray-fiber-reactor".into())
                .spawn(move || reactor_loop(s, wake_rd))
                .expect("could not start the fiber reactor");
        }
        s
    })
}

/// Ventana del spin-then-park del worker, en microsegundos (M319, medido).
const DEFAULT_SPIN_US: u64 = 10;

/// Ids de espera de lista (F3), globales y monótonos: casan el pulso de cancelación con su fibra.
static NEXT_WAIT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    /// Yielder de la fibra actualmente en ejecución en ESTE worker (nulo fuera de fibra). Puntero
    /// crudo porque el tipo lleva lifetime; ver los SAFETY de `suspend`.
    static CURRENT: Cell<*const ()> = const { Cell::new(std::ptr::null()) };
    /// Puntero al slot `local` de la Task en resume en ESTE worker (nulo fuera de fibra). Lo
    /// publica el worker alrededor de cada resume; lo consume `with_local`.
    static CURRENT_LOCAL: Cell<*mut Option<Box<dyn std::any::Any>>> = const { Cell::new(std::ptr::null_mut()) };
}

// M363 (coste de `spawn`): caché GLOBAL de pilas de fibra del tamaño por defecto. Cada
// `spawn` hacía `mmap` + `mprotect` (guarda) y cada fin `munmap` —tres syscalls— y la fibra nueva
// pagaba los fallos de página de una pila fría (raylb medía 8,5 µs por spawn + canal). Una pila
// reciclada llega mapeada y con sus páginas calientes (Go y BEAM reciclan pilas igual). La
// residencia queda acotada: `RAYLANG_STACK_CACHE` pilas como máximo (default 256; `0` apaga la
// caché) × las páginas que cada una tocó (4–12 KiB medidos en net/webserver).
static STACK_CACHE: Mutex<Vec<DefaultStack>> = Mutex::new(Vec::new());

fn stack_cache_cap() -> usize {
    static CAP: OnceLock<usize> = OnceLock::new();
    *CAP.get_or_init(|| std::env::var("RAYLANG_STACK_CACHE").ok().and_then(|v| v.parse().ok()).unwrap_or(256))
}

// PERFORMANCE §36: delante de la caché global, una caché POR HILO. La global sola era el punto de
// contención de `spawn` + `join` con varios workers: el que lanza saca una pila por fibra y cada
// worker que termina una devuelve la suya, todos por el mismo `Mutex` (en el perfil de 2 M de
// `spawn` + `join`, todo el tiempo en `__psynch_mutexwait` venía de aquí). Cada hilo toma y deja
// en su caché sin cerrojo y solo va a la global por lotes: cuando la suya se vacía, o cuando
// supera `2 × STACK_BATCH`. La residencia sube como mucho `2 × STACK_BATCH` pilas por worker.
const STACK_BATCH: usize = 8;

thread_local! {
    static LOCAL_STACKS: std::cell::RefCell<Vec<DefaultStack>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Pila para una fibra nueva: de la caché del hilo, o un lote de la global, si es del tamaño por
/// defecto; si no hay, mapeada.
fn take_stack(stack_bytes: usize) -> DefaultStack {
    if stack_bytes == fiber_stack_size() && stack_cache_cap() > 0 {
        let cached = LOCAL_STACKS.try_with(|l| {
            let mut local = l.borrow_mut();
            if local.is_empty() {
                let mut global = STACK_CACHE.lock().unwrap();
                let keep = global.len().saturating_sub(STACK_BATCH);
                local.extend(global.drain(keep..));
            }
            local.pop()
        });
        if let Ok(Some(st)) = cached {
            return st;
        }
    }
    DefaultStack::new(stack_bytes.max(32 * 1024)).expect("could not map a fiber stack")
}

/// Recicla la pila de una fibra TERMINADA (del tamaño por defecto): a la caché del hilo, y de ahí
/// a la global por lotes mientras tenga hueco.
fn recycle_stack(task: Task) {
    let Some(co) = task.co else { return };
    if task.stack_bytes != fiber_stack_size() || stack_cache_cap() == 0 || !co.done() {
        return;
    }
    let stack = co.into_stack();
    // Si el hilo ya está cerrando (su caché local destruida), la pila se libera sin más.
    let _ = LOCAL_STACKS.try_with(|l| {
        let mut local = l.borrow_mut();
        local.push(stack);
        if local.len() > 2 * STACK_BATCH {
            let mut global = STACK_CACHE.lock().unwrap();
            let room = stack_cache_cap().saturating_sub(global.len());
            let from = local.len() - STACK_BATCH;
            let mut batch = local.drain(from..);
            global.extend(batch.by_ref().take(room));
            // Lo que no cabe en la global se libera, ya sin el cerrojo (el `Drain` suelta el resto).
            drop(global);
        }
    });
}

/// La corrutina de `task`, creándola (pila incluida) si es su primera vez: corre en el worker
/// que va a reanudarla, así que la pila sale de la caché de ESE hilo.
fn start_or_get(task: &mut Task) -> &mut FiberCo {
    if task.co.is_none() {
        task.done.settled.store(true, std::sync::atomic::Ordering::Relaxed);
        let f = task.start.take().expect("an unstarted fiber keeps its closure");
        let stack = take_stack(task.stack_bytes);
        task.co = Some(Coroutine::with_stack(stack, move |y: &Yielder<bool, Park>, _timed_out: bool| {
            // Prólogo: deja el yielder a mano para la cesión profunda (park desde N marcos más abajo).
            CURRENT.with(|c| c.set(y as *const Yielder<bool, Park> as *const ()));
            f();
        }));
    }
    task.co.as_mut().expect("just created")
}

/// Lanza `f` como fibra. Llamable desde cualquier hilo (incluida otra fibra).
pub fn spawn(f: impl FnOnce() + Send + 'static) -> JoinHandle {
    spawn_with_stack_on(fiber_stack_size(), None, f)
}

/// M365 (estilo Seastar): como `spawn`, pero la fibra queda FIJADA al worker que la
/// lanza (fuera de un worker, reparto normal). Sin migración ni despertar entre hilos: la hija
/// corre cuando la madre cede. Para estado por worker (actor por worker) y ayudantes de vida corta.
pub fn spawn_local(f: impl FnOnce() + Send + 'static) -> JoinHandle {
    let me = WORKER.with(|w| w.get());
    spawn_with_stack_on(fiber_stack_size(), if me >= 0 { Some(me as usize) } else { None }, f)
}

/// Índice del worker actual (`None` fuera de un worker, p. ej. en el hilo `main` de `--lib`).
pub fn current_worker() -> Option<usize> {
    let me = WORKER.with(|w| w.get());
    if me >= 0 { Some(me as usize) } else { None }
}

/// Número de workers del scheduler (lo arranca si hace falta).
pub fn worker_count() -> usize {
    sched().queues.len()
}

/// M329 (findings #107): como `spawn`, con una RESERVA de pila explícita en bytes — para el `main`
/// del binario transpilado, que corre como fibra con los 8 MiB que tenía como hilo (reserva
/// virtual: solo cuestan las páginas tocadas). Antes `main` era el único hilo del SO del modelo:
/// cada `recv` lo dormía en una condvar y cada respuesta de un actor era una syscall de despertar
/// (~3 µs por ida y vuelta, y `RAYLANG_THREADS=1` no cambiaba nada); como fibra paga lo mismo
/// que cualquier otra (~1 µs entre workers, ~0,2 µs en el mismo).
pub fn spawn_with_stack(stack_bytes: usize, f: impl FnOnce() + Send + 'static) -> JoinHandle {
    spawn_with_stack_on(stack_bytes, None, f)
}

fn spawn_with_stack_on(stack_bytes: usize, on: Option<usize>, f: impl FnOnce() + Send + 'static) -> JoinHandle {
    let done = Arc::new(DoneCell {
        state: OnceLock::new(),
        watched: std::sync::atomic::AtomicBool::new(false),
        cv_lock: Mutex::new(()),
        cv: Condvar::new(),
        wl: WaitList::new(),
        home: std::sync::atomic::AtomicUsize::new(0),
        settled: std::sync::atomic::AtomicBool::new(on.is_some() || stack_bytes != fiber_stack_size()),
    });
    let s = sched();
    let home = match on {
        Some(w) if w < s.queues.len() => {
            s.alive[w].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            w
        }
        _ => s.pick_home(),
    };
    // M296: la fibra nace en el dominio del que la lanza (el `spawn_isolated` lo cambia dentro).
    done.home.store(home, std::sync::atomic::Ordering::Relaxed);
    let task = Task { co: None, start: Some(Box::new(f)), stack_bytes, done: done.clone(), local: None, timed_out: false, home, depth: 0, domain: DOMAIN.with(|d| d.get()) };
    s.enqueue(task);
    JoinHandle { done }
}

/// ¿Está este hilo ejecutando una fibra ahora mismo? (El runtime lo usa para decidir aparcar-fibra
/// contra bloquear-hilo, p. ej. en el hilo `main`, que no es una fibra.)
pub fn in_fiber() -> bool {
    CURRENT.with(|c| !c.get().is_null())
}

// IDEAS §131: la marca «hay un callback de la FFI en curso» viaja en el bit bajo de `CURRENT` (el
// `Yielder` está alineado, así que el bit queda libre). No es un thread-local nuevo: uno leído
// desde la fibra costó un 20 % en actor_shard (ver `coop`), y `suspend` ya lee `CURRENT`.
const IN_FFI_CALLBACK: usize = 1;

/// El error de intentar esperar dentro de un callback de la FFI (el texto de la VM).
pub const FFI_CALLBACK_WAIT: &str = crate::ffi_callback::WAIT_MESSAGE;

/// ¿Corre esta fibra dentro de un callback de la FFI? Quien vaya a esperar y tenga algo que
/// deshacer (un contador, un trabajo ya encargado) lo pregunta ANTES de empezar: `suspend` falla
/// igual, pero para entonces el rastro ya está puesto.
pub fn in_ffi_callback() -> bool {
    CURRENT.with(|c| c.get() as usize & IN_FFI_CALLBACK != 0)
}

/// Marca la fibra en curso como «dentro de un callback de la FFI» hasta que se suelte el valor
/// devuelto: mientras tanto `suspend` falla en vez de ceder. Anida (un callback dentro de otro).
/// Fuera de una fibra no hace nada.
pub fn enter_ffi_callback() -> FfiCallbackGuard {
    let before = CURRENT.with(|c| {
        let y = c.get();
        if !y.is_null() {
            c.set((y as usize | IN_FFI_CALLBACK) as *const ());
        }
        y
    });
    FfiCallbackGuard(before)
}

pub struct FfiCallbackGuard(*const ());

impl Drop for FfiCallbackGuard {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.0));
    }
}

/// Cede el control del worker con el motivo dado. Solo dentro de una fibra. Devuelve `true` si el
/// despertar fue por VENCIMIENTO del deadline del park (solo posible en parks de E/S con plazo).
fn suspend(park: Park) -> bool {
    let y = CURRENT.with(|c| c.get());
    assert!(!y.is_null(), "fiber park outside of a fiber");
    // IDEAS §131: dentro de un callback de la FFI hay marcos de C en la pila de la fibra: no se
    // puede ceder (mismo texto que la VM, `ffi::BLOCKING_IN_CALLBACK`).
    if y as usize & IN_FFI_CALLBACK != 0 {
        panic!("{FFI_CALLBACK_WAIT}");
    }
    // SAFETY: `y` apunta al `Yielder` de la corrutina EN EJECUCIÓN en este hilo: vive en la pila de
    // la corrutina (viva hasta que retorna) y solo lo usa la propia fibra. `suspend` devuelve el
    // control al `resume` del worker; cuando la fibra despierte, la ejecución sigue aquí.
    let timed_out = unsafe { (*(y as *const Yielder<bool, Park>)).suspend(park) };
    // Reponer el TLS al reanudar (el prólogo solo corre una vez). La fibra reanuda SIEMPRE en su
    // worker de origen (fijación) → esta escritura toca el TLS del hilo correcto aunque LLVM
    // hubiera cacheado la dirección a través de la suspensión.
    CURRENT.with(|c| c.set(y));
    timed_out
}

/// Aparca la fibra hasta que `fd` esté listo para **leer**.
pub fn park_readable(fd: i32) {
    suspend(Park::Read(fd, None));
}

/// Aparca la fibra hasta que `fd` esté listo para **escribir**.
pub fn park_writable(fd: i32) {
    suspend(Park::Write(fd, None));
}

/// Espera a que `fd` esté listo para **leer**, desde CUALQUIER contexto: en fibra aparca (park);
/// fuera de fibra (p. ej. el hilo `main` del binario transpilado) hace un `poll(2)` bloqueante.
/// Es el helper que usa el runtime emitido con `--fibers` (los sockets son no-bloqueantes SIEMPRE,
/// también cuando los toca `main`).
pub fn wait_readable(fd: i32) {
    if in_fiber() { park_readable(fd) } else { sys_common::poll_block(fd, false, -1); }
}

/// Como [`wait_readable`], para **escritura**.
pub fn wait_writable(fd: i32) {
    if in_fiber() { park_writable(fd) } else { sys_common::poll_block(fd, true, -1); }
}

/// Como [`wait_readable`], con PLAZO: devuelve `true` si venció sin readiness (`timeout_ms <= 0`
/// = sin plazo). Es el timeout de lectura de sockets (M56.4) del lado fibras: en un socket
/// no-bloqueante SO_RCVTIMEO es inerte, así que el plazo vive en el park (como el `read_deadline`
/// de la VM).
pub fn wait_readable_timeout(fd: i32, timeout_ms: i64) -> bool {
    if timeout_ms <= 0 {
        wait_readable(fd);
        return false;
    }
    if in_fiber() {
        suspend(Park::Read(fd, Some(Instant::now() + Duration::from_millis(timeout_ms as u64))))
    } else {
        let clamped = timeout_ms.min(i32::MAX as i64) as i32;
        sys_common::poll_block(fd, false, clamped)
    }
}

/// Como [`wait_readable_timeout`], para **escritura** (raysec #234, `net.set_write_timeout`):
/// `true` si venció sin que el fd fuera escribible.
pub fn wait_writable_timeout(fd: i32, timeout_ms: i64) -> bool {
    if timeout_ms <= 0 {
        wait_writable(fd);
        return false;
    }
    if in_fiber() {
        suspend(Park::Write(fd, Some(Instant::now() + Duration::from_millis(timeout_ms as u64))))
    } else {
        let clamped = timeout_ms.min(i32::MAX as i64) as i32;
        sys_common::poll_block(fd, true, clamped)
    }
}

/// Despierta el reactor para que RE-REGISTRE sus intereses. Lo llama el `close` del runtime
/// emitido: el fd cerrado se re-registra en el siguiente ciclo y kqueue/epoll lo devuelven como
/// error/listo → la fibra aparcada en él despierta y su syscall reporta el error real (el mismo
/// papel que cumple el re-poll por ronda del scheduler de la VM).
pub fn poke() {
    let s = sched();
    if s.local_reactor {
        // M358: cada worker re-arma sus intereses en su siguiente vuelta por el poller.
        for &wr in &s.worker_wake_wr {
            sys::wake(wr, 2);
        }
    } else {
        sys::wake(s.wake_wr, 2);
    }
}

/// M401 (raygate #175): fds con fibras aparcadas → máscara de los reactores que las tienen (bit i =
/// worker i en modo local; bit 0 = el hilo reactor en modo compartido; `FD_ALL` = «algún reactor
/// sin bit propio», más de 63 workers). La pone y la quita SOLO el reactor dueño de la fibra (en su
/// `ReactorState`), así que basta un `fetch_or`/`fetch_and`; `poke_fd` la lee. Tabla fija de 64 Ki
/// entradas (512 KiB de páginas que solo se tocan si se usan); un fd mayor cae al poke global.
const FD_TABLE: usize = 1 << 16;
const FD_ALL: u64 = 1 << 63;
static FD_WAITERS: OnceLock<Vec<std::sync::atomic::AtomicU64>> = OnceLock::new();
fn fd_waiters() -> &'static [std::sync::atomic::AtomicU64] {
    FD_WAITERS.get_or_init(|| (0..FD_TABLE).map(|_| std::sync::atomic::AtomicU64::new(0)).collect())
}

/// Bits que tiene puestos un fd (0 = ninguna fibra aparcada en él). Para tests y diagnóstico.
pub fn fd_waiter_mask(fd: i32) -> u64 {
    if fd < 0 || fd as usize >= FD_TABLE {
        return FD_ALL;
    }
    fd_waiters()[fd as usize].load(std::sync::atomic::Ordering::SeqCst)
}

/// M401: el `poke` de un `close` DIRIGIDO. El knote/registro de un fd cerrado muere en silencio, así
/// que quien cierra avisa a los reactores con fibras aparcadas en ESE fd para que lo re-armen y la
/// fibra despierte al error real. Hasta M399 `poke()` despertaba a TODOS los workers en cada
/// `close` y cada uno re-armaba todos sus fds: con una conexión al upstream por petición, un
/// proxy pagaba N despertares + N re-armados por petición (raygate #175: 3× la CPU con 6 workers,
/// PERFORMANCE.md §20). El caso normal —cerrar un fd en el que nadie espera— ahora no despierta a
/// nadie. Un fd fuera de la tabla (o `-1`, handle sin fd conocido) conserva el poke global.
pub fn poke_fd(fd: i32) {
    let mask = fd_waiter_mask(fd);
    if mask == 0 {
        return;
    }
    let s = sched();
    if mask & FD_ALL != 0 || !s.local_reactor {
        return poke();
    }
    for (i, &wr) in s.worker_wake_wr.iter().enumerate() {
        if i < 63 && mask & (1u64 << i) != 0 {
            sys::wake(wr, 2);
        }
    }
}

/// Acceso al almacén FIBER-LOCAL de la fibra en ejecución: `None` si este hilo no está ejecutando
/// una fibra ahora mismo (el llamador cae a su thread-local de siempre). El slot es un
/// `Box<dyn Any>` que el binario transpilado puebla con su contexto (cancelación/scopes/try).
/// CONTRATO: `f` no debe aparcar la fibra ni llamar a `with_local` anidado (el préstamo exclusivo
/// del slot vive durante `f`).
pub fn with_local<R>(f: impl FnOnce(&mut Option<Box<dyn std::any::Any>>) -> R) -> Option<R> {
    let p = CURRENT_LOCAL.with(|c| c.get());
    if p.is_null() {
        return None;
    }
    // SAFETY: el puntero lo publicó ESTE worker alrededor del resume de la fibra actual (ver
    // worker_loop) y apunta al slot de esa Task, viva en el marco del worker durante todo el
    // resume. El contrato de arriba (sin parks ni anidación dentro de `f`) garantiza exclusividad.
    Some(f(unsafe { &mut *p }))
}

/// Duerme la fibra (no el worker) `ms` milisegundos.
pub fn fiber_sleep(ms: i64) {
    // IDEAS §131: un `sleep(0)` es una cesión de turno, no una espera; dentro de un callback de
    // la FFI no se cede y no hay nada que esperar (la VM solo aparca con `ms > 0`).
    if ms <= 0 && in_ffi_callback() {
        return;
    }
    suspend(Park::SleepUntil(Instant::now() + Duration::from_millis(ms.max(0) as u64)));
}

/// Duerme `ms` desde CUALQUIER contexto: la FIBRA si este hilo ejecuta una (timer del reactor,
/// el worker queda libre), o el hilo si no (el `main` del binario transpilado).
pub fn sleep_ms(ms: i64) {
    if in_fiber() {
        fiber_sleep(ms);
    } else if ms > 0 {
        // M119: fuera de fibra (el `main` del binario transpilado sin `spawn`) dormíamos con
        // `thread::sleep`, que en macOS se pasa varios ms y descuadra el pacing (§72). `poll(2)` con
        // cero descriptores es la misma espera precisa que ya usa el reactor.
        sys_common::poll_sleep(ms as u64);
    }
}

/// Cede el turno: la fibra vuelve al final de la cola de listas.
pub fn yield_now() {
    suspend(Park::Yield);
}

fn coop_enabled_from_env() -> bool {
    !matches!(std::env::var("RAYLANG_COOP").as_deref(), Ok("0"))
}

/// M372 (raykv #144): punto de cesión COOPERATIVO. Lo llaman —amortizado, cada 64 operaciones— las
/// operaciones que completan sin aparcar (recibir de un canal con dato, enviar con hueco): si en
/// ESTE worker hay otras fibras listas, la fibra cede el turno (vuelve al final de la cola) y la
/// siguiente corre. Sin vecinos listos no hace nada más. Es lo que impide que un actor cuyo buzón
/// nunca se vacía —y que bloquea el hilo en cada `fsync`— deje sin arrancar a las fibras que
/// nacieron en su worker: con las fibras fijadas a su worker (sin migración) la equidad solo puede
/// venir de la fibra que corre.
///
/// Solo usa thread-locals que YA existen (`WORKER`, `CURRENT`): un thread-local nuevo leído desde la
/// fibra costaba un 20 % en actor_shard aunque se leyera 1 de cada 64 operaciones (medido; la
/// lectura de `CURRENT` en el mismo sitio no cuesta nada). Fuera de línea para que el llamador
/// no ice nada a su camino caliente.
#[inline(never)]
pub fn coop() {
    let me = WORKER.with(|w| w.get());
    // Dentro de un callback de la FFI no se cede el turno (hay marcos de C en la pila): la
    // operación que llamó aquí ya terminó sin esperar, y así debe quedar.
    let y = CURRENT.with(|c| c.get());
    if me < 0 || y.is_null() || y as usize & IN_FFI_CALLBACK != 0 {
        return;
    }
    let wq = &sched().queues[me as usize];
    if wq.coop_enabled && wq.pending.load(std::sync::atomic::Ordering::Relaxed) > 0 {
        yield_now();
    }
}

/// PERFORMANCE §40: ¿merece la pena que la fibra GIRE un instante antes de aparcar en un canal? Solo
/// si quien puede desbloquearla corre en OTRO worker: hay más de un worker y en la cola de este
/// no espera nadie (una vecina lista necesita que esta fibra suelte el hilo, no que gire). Solo
/// lee thread-locals que ya existen (ver `coop`); se llama en el camino lento, antes de aparcar.
#[inline(never)]
pub fn spin_worthwhile() -> bool {
    let me = WORKER.with(|w| w.get());
    let y = CURRENT.with(|c| c.get());
    if me < 0 || y.is_null() {
        return false;
    }
    // `RAYLANG_CHAN_SPIN=0` lo apaga (medición A/B en el mismo binario).
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| !matches!(std::env::var("RAYLANG_CHAN_SPIN").as_deref(), Ok("0"))) {
        return false;
    }
    let s = sched();
    s.queues.len() > 1 && s.queues[me as usize].pending.load(std::sync::atomic::Ordering::Relaxed) == 0
}

// ============================================================================
// Pool bloqueante (extern fn blocking, FFI): descarga llamadas C bloqueantes
// ============================================================================
//
// Con las fibras FIJADAS a su worker (sin work-stealing), una llamada C bloqueante dentro de una
// fibra bloquearía el worker entero y VARARÍA a todas sus fibras hermanas aunque haya otros workers
// ociosos. `run_blocking` es la válvula: ejecuta el closure en un hilo de un pool aparte y APARCA la
// fibra (WaitList) hasta el resultado — el worker queda libre. Fuera de fibra (hilo `main`) llama
// directo: bloquear un hilo plano es el statu quo y no vara a nadie.
//
// El pool cachea hilos ociosos (un despacho caliente es un lock+condvar, sin `thread::spawn`) y
// crece bajo demanda sin tope: cada trabajo pendiente representa una fibra ya aparcada, así que el
// número de hilos queda acotado por la concurrencia real de llamadas bloqueantes en vuelo (el mismo
// compromiso que el hilo-por-tarea que las fibras sustituyen). Un hilo ocioso muere tras 10 s.

/// Un trabajo encargado al pool bloqueante.
type BlockingJob = Box<dyn FnOnce() + Send>;

struct BlockingPool {
    state: Mutex<BlockingState>,
    cv: Condvar,
}

struct BlockingState {
    jobs: VecDeque<BlockingJob>,
    /// Hilos esperando trabajo en la condvar (para decidir spawn vs notify).
    idle: usize,
}

fn blocking_pool() -> &'static BlockingPool {
    static P: OnceLock<BlockingPool> = OnceLock::new();
    P.get_or_init(|| BlockingPool { state: Mutex::new(BlockingState { jobs: VecDeque::new(), idle: 0 }), cv: Condvar::new() })
}

/// Encola un trabajo: lo toma un hilo ocioso, o se levanta uno nuevo si no lo hay.
fn blocking_submit(job: BlockingJob) {
    let p = blocking_pool();
    let needs_thread = {
        let mut st = p.state.lock().unwrap();
        st.jobs.push_back(job);
        if st.idle > 0 {
            p.cv.notify_one();
            false
        } else {
            true
        }
    };
    if needs_thread {
        std::thread::Builder::new()
            .name("ray-blocking".into())
            .spawn(blocking_worker_loop)
            .expect("could not start a blocking pool thread");
    }
}

fn blocking_worker_loop() {
    let p = blocking_pool();
    loop {
        let job = {
            let mut st = p.state.lock().unwrap();
            loop {
                if let Some(j) = st.jobs.pop_front() {
                    break j;
                }
                st.idle += 1;
                let (next, timeout) = p.cv.wait_timeout(st, Duration::from_secs(10)).unwrap();
                st = next;
                st.idle -= 1;
                // Venció ocioso y sin trabajo pendiente → el hilo muere (el pool se encoge solo).
                if timeout.timed_out() && st.jobs.is_empty() {
                    return;
                }
            }
        };
        job();
    }
}

// El puntero al `errno` del hilo actual (para transportarlo a través del pool bloqueante). Mismo
// trío de plataformas que process.rs; viven en la libc, siempre enlazada. M156: Android es
// unix pero NO "linux" — bionic usa __errno_location; el brazo not(linux) con __error (Darwin)
// era un error de link latente.
#[cfg(target_os = "linux")]
unsafe extern "C" {
    #[link_name = "__errno_location"]
    fn blocking_errno_ptr() -> *mut i32;
}
// M156: bionic usa __errno — cazado en el emulador (dlopen no resolvía __errno_location).
#[cfg(target_os = "android")]
unsafe extern "C" {
    #[link_name = "__errno"]
    fn blocking_errno_ptr() -> *mut i32;
}
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
unsafe extern "C" {
    #[link_name = "__error"]
    fn blocking_errno_ptr() -> *mut i32;
}
#[cfg(windows)]
unsafe extern "C" {
    #[link_name = "_errno"]
    fn blocking_errno_ptr() -> *mut i32;
}

/// Ejecuta `f` (presumiblemente bloqueante: una extern fn C marcada `blocking`) sin bloquear el
/// worker de fibras: en fibra, `f` corre en un hilo del pool bloqueante y la fibra queda APARCADA
/// (cero CPU) hasta el resultado; fuera de fibra, llama directo. Un panic dentro de `f` se
/// re-propaga en el llamador (mismo comportamiento que la llamada directa).
///
/// El `errno` VIAJA con el resultado: una extern C estilo POSIX deja su motivo en el errno del
/// hilo del POOL — se captura allí tras `f` y se repone en el hilo del llamador al despertar, de
/// modo que `std/ffi.errno()` tras una extern `blocking` lee lo que dejó ESA llamada (misma
/// semántica que la llamada directa).
pub fn run_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    // IDEAS §131: dentro de un callback de la FFI la fibra no puede aparcarse a esperar al pool
    // (hay marcos de C en su pila), así que el trabajo corre aquí mismo y bloquea al worker lo
    // que dure. Es lo que hace la VM, donde estas operaciones no descargan a ningún pool.
    if !in_fiber() || in_ffi_callback() {
        return f();
    }
    // El slot del resultado (+ el errno del hilo del pool) + su lista de esperas (el protocolo
    // anti despertar-perdido de F3).
    struct Slot<T> {
        state: Mutex<Option<(std::thread::Result<T>, i32)>>,
        wl: WaitList,
    }
    let slot = Arc::new(Slot::<T> { state: Mutex::new(None), wl: WaitList::new() });
    let s2 = slot.clone();
    blocking_submit(Box::new(move || {
        // AssertUnwindSafe: el resultado (o el panic) se transporta entero al llamador; nadie
        // observa estado a medias.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        // SAFETY: puntero al errno de ESTE hilo del pool, siempre válido.
        let e = unsafe { *blocking_errno_ptr() };
        *s2.state.lock().unwrap() = Some((r, e));
        s2.wl.wake_all();
    }));
    loop {
        let seen = {
            let mut st = slot.state.lock().unwrap();
            if let Some((r, e)) = st.take() {
                // SAFETY: puntero al errno del hilo del llamador, siempre válido. Reponerlo ANTES
                // de devolver: el llamador puede leerlo justo después (std/ffi.errno()).
                unsafe { *blocking_errno_ptr() = e };
                match r {
                    Ok(v) => return v,
                    Err(p) => std::panic::resume_unwind(p),
                }
            }
            slot.wl.prepare()
        };
        block_on(&slot.wl, seen);
    }
}

fn finish(done: &DoneCell, result: Result<(), String>) {
    let _ = done.state.set(result);
    if done.watched.load(std::sync::atomic::Ordering::SeqCst) {
        // Tomar y soltar `cv_lock` cierra la ventana entre el chequeo del esperador y su `wait`.
        drop(done.cv_lock.lock().unwrap());
        done.cv.notify_all();
        done.wl.wake_all();
    }
}

fn panic_msg(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}

fn worker_loop(s: &'static Scheduler, me: usize) {
    WORKER.with(|w| w.set(me as isize));
    let wq = &s.queues[me];
    // M319 (findings #75): spin-then-park. Un worker sin trabajo mira su cola durante `spin_us`
    // microsegundos CEDIENDO el hilo al SO entre miradas (`yield_now`) antes de dormir en la
    // condvar: el despertar por futex de un hilo dormido cuesta 6-30 µs (medido), y en el patrón
    // pedir/responder entre fibras de workers distintos la respuesta llega en ese margen. Ceder
    // (y no girar en seco) es lo que lo hace inocuo con los cores saturados: un girador puro
    // robaba CPU a quien trabajaba (−36 % en envíos masivos); cediendo, el mismo caso mejora
    // (medido en `benchmarks/actor_ask.ray`, PERFORMANCE.md §M319). `RAYLANG_SPIN_US=0` lo apaga.
    let spin_us: u64 = std::env::var("RAYLANG_SPIN_US").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_SPIN_US);
    loop {
        let mut task = {
            // Spin-then-park (ver arriba).
            if spin_us > 0 && wq.pending.load(std::sync::atomic::Ordering::Acquire) == 0 {
                wq.spinning.store(true, std::sync::atomic::Ordering::SeqCst);
                let until = Instant::now() + Duration::from_micros(spin_us);
                while wq.pending.load(std::sync::atomic::Ordering::Acquire) == 0 && Instant::now() < until {
                    std::thread::yield_now();
                }
                wq.spinning.store(false, std::sync::atomic::Ordering::SeqCst);
            }
            let mut q = wq.q.lock().unwrap();
            loop {
                if let Some(t) = q.pop_front() {
                    wq.sleeping.store(false, std::sync::atomic::Ordering::SeqCst);
                    wq.pending.fetch_sub(1, std::sync::atomic::Ordering::Release);
                    break t;
                }
                wq.sleeping.store(true, std::sync::atomic::Ordering::SeqCst);
                q = wq.cv.wait(q).unwrap();
            }
        };
        debug_assert_eq!(task.home, me, "una fibra solo reanuda en su worker de origen");
        // Publica el slot fiber-local de ESTA task mientras corre (puntero crudo: la Task vive en
        // este marco durante todo el resume; se retira ANTES de ceder la Task a nadie).
        CURRENT_LOCAL.with(|c| c.set(&mut task.local as *mut _));
        let timed_out = std::mem::replace(&mut task.timed_out, false);
        // M295: la profundidad de llamadas viaja con la fibra: se repone antes de reanudar y se
        // guarda al aparcar (el worker, fuera de una fibra, está a 0).
        DEPTH.with(|d| d.set(task.depth));
        DOMAIN.with(|d| d.set(task.domain));
        // El catch_unwind delimita el panic de LA FIBRA (corosensei lo propaga a través de resume):
        // se publica como Err en su celda y el worker sigue con la siguiente.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| start_or_get(&mut task).resume(timed_out)));
        task.depth = DEPTH.with(|d| d.replace(0));
        task.domain = DOMAIN.with(|d| d.replace(0));
        CURRENT.with(|c| c.set(std::ptr::null()));
        CURRENT_LOCAL.with(|c| c.set(std::ptr::null_mut()));
        match r {
            Ok(CoroutineResult::Yield(park)) => match park {
                Park::Read(fd, dl) => s.to_reactor(Op::Wait(fd, Dir::Read, dl, task)),
                Park::Write(fd, dl) => s.to_reactor(Op::Wait(fd, Dir::Write, dl, task)),
                Park::SleepUntil(at) => s.to_reactor(Op::Timer(at, task)),
                // F3: registrar en la lista de esperas — releyendo la generación BAJO el lock de
                // la lista: si cambió desde el prepare del esperador, un wake_all ganó la carrera
                // → re-encolar ya (el llamador rechequea su condición). Si no, queda registrado y
                // se arma su pulso de cancelación (10 ms, cadencia del modelo de hilos).
                // M319: sin pulso de cancelación — la CANCELACIÓN despierta a la fibra cancelada
                // por su lista (el binario emitido recuerda en qué lista aparca cada tarea), así
                // que una espera sin plazo no manda nada al reactor (antes: un op + un byte por la
                // tubería en cada park). Solo la espera CON plazo arma su temporizador.
                Park::WaitOn(wl, seen) => {
                    let mut waiters = wl.0.waiters.lock().unwrap();
                    wl.0.registered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if wl.0.generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
                        wl.0.registered.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        drop(waiters);
                        s.enqueue(task);
                    } else {
                        let id = NEXT_WAIT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        waiters.push((id, task));
                    }
                }
                Park::WaitOnTimeout(wl, seen, at) => {
                    let mut waiters = wl.0.waiters.lock().unwrap();
                    wl.0.registered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if wl.0.generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
                        wl.0.registered.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        drop(waiters);
                        s.enqueue(task);
                    } else {
                        let id = NEXT_WAIT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        waiters.push((id, task));
                        drop(waiters);
                        s.to_reactor(Op::WaitPoll(at, wl.clone(), id));
                    }
                }
                Park::Yield => s.enqueue(task),
            },
            Ok(CoroutineResult::Return(())) => {
                s.alive[me].fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                finish(&task.done, Ok(()));
                recycle_stack(task);
            }
            Err(p) => {
                s.alive[me].fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                finish(&task.done, Err(panic_msg(&*p)));
                recycle_stack(task);
            }
        }
    }
}

/// Esperas registradas sobre un fd: fibras aparcadas por lectura y por escritura, cada una con
/// `(id, tiene_deadline, fibra)` — el bool evita apuntar cancelaciones de ids sin temporizador.
#[derive(Default)]
struct FdWaiters {
    read: Vec<(u64, bool, Task)>,
    write: Vec<(u64, bool, Task)>,
}

/// Entrada del heap de deadlines de E/S (orden por instante; `Reverse` para min-heap).
#[derive(PartialEq, Eq)]
struct IoDeadline {
    at: Instant,
    fd: i32,
    dir_write: bool,
    id: u64,
}
impl Ord for IoDeadline {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Min-heap vía Reverse en el llamador: aquí orden natural por instante (id desempata).
        (self.at, self.id).cmp(&(other.at, other.id))
    }
}
impl PartialOrd for IoDeadline {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// M358: el ESTADO de un reactor —poller, esperas por fd, sueños, pulsos de lista y plazos de
/// E/S—, separado del hilo que lo conduce. Lo usan dos conductores: el hilo reactor único
/// (`reactor_loop`, modo `shared`) y cada worker con reactor propio (`worker_loop_local`). Las
/// fibras despertadas salen por `out`; quien conduce decide a qué cola van.
struct ReactorState {
    poller: sys::Poller,
    wake_rd: i32,
    /// Esperas por fd. F5: las entradas NO se borran al vaciarse — conservan la capacidad de sus
    /// Vec (cero asignaciones por park en régimen). El mapa queda acotado por el pico de fds
    /// concurrentes (los números de fd se REUTILIZAN), no por el total histórico.
    fds: HashMap<i32, FdWaiters>,
    /// M399: fibras aparcadas en algún fd (suma de las listas de `fds`). El worker local consulta
    /// `is_idle` en cada entrada ociosa y recorrer el mapa sería O(fds) por vuelta.
    armed: usize,
    /// Sleeps: pocos y de vida legítima → Vec con barrido lineal basta.
    sleeps: Vec<(Instant, Task)>,
    /// Pulsos de cancelación de las esperas de lista (F3): barrido lineal, acotado por el número
    /// de fibras esperando condiciones (no por el caudal).
    wait_polls: Vec<(Instant, WaitList, u64)>,
    /// Deadlines de E/S: min-heap + cancelación explícita + compactación (ver F2: los huérfanos
    /// del read-timeout llegaban a ~1M de entradas a 100k rps con barrido O(n)).
    io_deadlines: std::collections::BinaryHeap<std::cmp::Reverse<IoDeadline>>,
    cancelled: std::collections::HashSet<u64>,
    /// Los fds cuyo re-armado falló (cerrados): sus fibras despiertan en la siguiente espera.
    dead: Vec<(i32, Dir)>,
    next_id: u64,
    /// M401: el bit de ESTE reactor en `FD_WAITERS` (ver `poke_fd`).
    home_bit: u64,
}

/// M401: publica en `FD_WAITERS` si el reactor con bit `home_bit` tiene (o deja de tener) fibras
/// aparcadas en `fd`. Solo ese reactor toca su bit.
fn sync_fd_bit(home_bit: u64, fd: i32, w: &FdWaiters) {
    if fd < 0 || fd as usize >= FD_TABLE {
        return;
    }
    let cell = &fd_waiters()[fd as usize];
    if w.read.is_empty() && w.write.is_empty() {
        cell.fetch_and(!home_bit, std::sync::atomic::Ordering::SeqCst);
    } else {
        cell.fetch_or(home_bit, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ReactorState {
    fn new(wake_rd: i32, home: Option<usize>) -> ReactorState {
        let home_bit = match home {
            Some(i) if i < 63 => 1u64 << i,
            Some(_) => FD_ALL,
            None => 1, // el hilo reactor único (modo compartido)
        };
        ReactorState {
            poller: sys::Poller::new(wake_rd),
            wake_rd,
            home_bit,
            fds: HashMap::new(),
            armed: 0,
            sleeps: Vec::new(),
            wait_polls: Vec::new(),
            io_deadlines: std::collections::BinaryHeap::new(),
            cancelled: std::collections::HashSet::new(),
            dead: Vec::new(),
            next_id: 0,
        }
    }

    /// ¿Hay algo que esperar (fibras aparcadas en fds o temporizadores vivos)?
    fn is_idle(&self) -> bool {
        self.armed == 0 && self.sleeps.is_empty() && self.wait_polls.is_empty() && self.io_deadlines.is_empty()
    }

    /// Registra una operación. Un fd que no se puede armar (ya cerrado en carrera) despierta YA
    /// a su fibra por `out`: su syscall verá el error real.
    fn apply(&mut self, op: Op, out: &mut Vec<Task>) {
        use std::cmp::Reverse;
        match op {
            Op::Wait(fd, dir, deadline, t) => {
                self.next_id += 1;
                let id = self.next_id;
                let w = self.fds.entry(fd).or_default();
                let has_dl = deadline.is_some();
                match dir {
                    Dir::Read => w.read.push((id, has_dl, t)),
                    Dir::Write => w.write.push((id, has_dl, t)),
                }
                self.armed += 1;
                if let Some(at) = deadline {
                    self.io_deadlines.push(Reverse(IoDeadline { at, fd, dir_write: dir == Dir::Write, id }));
                }
                // F5: armado INCREMENTAL — solo el interés nuevo (kqueue lo presenta con el
                // siguiente kevent; epoll hace el ctl aquí).
                if !self.poller.arm(fd, dir) {
                    let w = self.fds.get_mut(&fd).unwrap();
                    let v = match dir {
                        Dir::Read => &mut w.read,
                        Dir::Write => &mut w.write,
                    };
                    if let Some((id, had_dl, t)) = v.pop() {
                        self.armed -= 1;
                        if had_dl {
                            self.cancelled.insert(id);
                        }
                        out.push(t);
                    }
                }
                sync_fd_bit(self.home_bit, fd, &self.fds[&fd]);
            }
            Op::Timer(at, t) => self.sleeps.push((at, t)),
            Op::WaitPoll(at, wl, id) => self.wait_polls.push((at, wl, id)),
        }
    }

    /// Despierta los plazos vencidos (sueños, pulsos de lista, deadlines de E/S).
    fn expire(&mut self, now: Instant, out: &mut Vec<Task>) {
        use std::cmp::Reverse;
        let mut i = 0;
        while i < self.sleeps.len() {
            if self.sleeps[i].0 <= now {
                let (_, t) = self.sleeps.swap_remove(i);
                out.push(t);
            } else {
                i += 1;
            }
        }
        let mut j = 0;
        while j < self.wait_polls.len() {
            if self.wait_polls[j].0 <= now {
                let (_, wl, id) = self.wait_polls.swap_remove(j);
                if let Some(t) = wl.remove(id) {
                    out.push(t); // pulso: rechequea condición/cancelación y re-espera
                }
            } else {
                j += 1;
            }
        }
        while let Some(Reverse(dl)) = self.io_deadlines.peek() {
            if dl.at > now {
                break;
            }
            let Reverse(dl) = self.io_deadlines.pop().unwrap();
            if self.cancelled.remove(&dl.id) {
                continue; // el readiness ganó la carrera: temporizador ya cancelado
            }
            if let Some(w) = self.fds.get_mut(&dl.fd) {
                let v = if dl.dir_write { &mut w.write } else { &mut w.read };
                if let Some(pos) = v.iter().position(|(wid, _, _)| *wid == dl.id) {
                    let (_, _, mut t) = v.swap_remove(pos);
                    self.armed -= 1;
                    t.timed_out = true;
                    out.push(t);
                }
                sync_fd_bit(self.home_bit, dl.fd, &self.fds[&dl.fd]);
            }
        }
        if self.cancelled.len() > 8192 {
            let cancelled = &self.cancelled;
            self.io_deadlines.retain(|Reverse(dl)| !cancelled.contains(&dl.id));
            self.cancelled.clear();
        }
    }

    /// Milisegundos hasta el plazo más próximo (`-1` = sin plazos: espera infinita).
    ///
    /// M402 (raygate #175): REDONDEA HACIA ARRIBA. Truncar daba `0` con un plazo a menos de 1 ms, y
    /// `0` es «no esperes»: el worker sondeaba el poller, volvía, recalculaba `0` y así hasta que el
    /// plazo vencía — hasta 1 ms de CPU al 100 % por plazo. Con plazos de lectura por petición
    /// (`http` arma uno de 5 s en cada lectura) a miles por segundo, SIEMPRE hay uno a menos de
    /// 1 ms: el worker ocioso no dormía nunca (43 % de CPU frente a 15 % en un proxy con upstream
    /// lento, PERFORMANCE §21). Y los plazos CANCELADOS (el readiness ganó) se saltan: no deben
    /// acortar la espera de nadie.
    fn next_timeout_ms(&mut self, now: Instant) -> i32 {
        use std::cmp::Reverse;
        self.drop_cancelled_deadlines();
        let next_sleep = self.sleeps.iter().map(|(at, _)| *at).min();
        let next_io = self.io_deadlines.peek().map(|Reverse(dl)| dl.at);
        let next_poll = self.wait_polls.iter().map(|(at, _, _)| *at).min();
        match [next_sleep, next_io, next_poll].into_iter().flatten().min() {
            None => -1,
            Some(at) => {
                let ns = at.saturating_duration_since(now).as_nanos();
                ns.div_ceil(1_000_000).min(i32::MAX as u128) as i32
            }
        }
    }

    /// M402: saca del heap los plazos de E/S cancelados que estén en la cima (borrado perezoso:
    /// `cancelled` los marca cuando el readiness gana; aquí se retiran en cuanto son el próximo).
    fn drop_cancelled_deadlines(&mut self) {
        use std::cmp::Reverse;
        while let Some(Reverse(dl)) = self.io_deadlines.peek() {
            if self.cancelled.remove(&dl.id) {
                self.io_deadlines.pop();
            } else {
                break;
            }
        }
    }

    /// M401: vacía la tubería de despertar sin esperar (y re-arma todo si traía un POKE). Lo usa el
    /// worker local cuando NO va a dormir porque ya tiene trabajo visible: un encolador que vio
    /// `polling` a true pudo dejar un byte que, de quedarse, haría volver vacío al siguiente
    /// `kevent` bloqueante (una vuelta entera de más por despertar; medido en el 70 % de ellos).
    fn drain_wake(&mut self) {
        if sys::drain(self.wake_rd) {
            self.rearm_all();
        }
    }

    /// Re-arma el interés de todos los fds con fibras aparcadas (tras un POKE: el knote/registro
    /// de un fd cerrado muere en silencio; re-armado, el fd muerto vuelve como error/listo).
    /// En kqueue el fd muerto vuelve como evento de error; epoll RECHAZA el re-armado (`EBADF`)
    /// y no habrá evento: esos fds se apuntan en `dead` y `wait` despierta a sus fibras, que
    /// verán el error real en su syscall. Sin esto, un pipe cerrado por otra fibra dejaba a su
    /// lector aparcado para siempre en Linux.
    fn rearm_all(&mut self) {
        for (&fd, w) in self.fds.iter() {
            if !w.read.is_empty() && !self.poller.arm(fd, Dir::Read) {
                self.dead.push((fd, Dir::Read));
            }
            if !w.write.is_empty() && !self.poller.arm(fd, Dir::Write) {
                self.dead.push((fd, Dir::Write));
            }
        }
    }

    /// Despierta por `out` a las fibras aparcadas en `fd` para `dir`.
    fn wake_fd(&mut self, fd: i32, dir: Dir, out: &mut Vec<Task>) {
        let home_bit = self.home_bit;
        if let Some(w) = self.fds.get_mut(&fd) {
            let v = match dir {
                Dir::Read => &mut w.read,
                Dir::Write => &mut w.write,
            };
            // Drena los waiters SIN liberar la capacidad del Vec (entrada persistente).
            self.armed -= v.len();
            for (id, had_dl, t) in v.drain(..) {
                if had_dl {
                    self.cancelled.insert(id); // su temporizador ya no debe despertar a nadie
                }
                out.push(t);
            }
            sync_fd_bit(home_bit, fd, &self.fds[&fd]);
        }
    }

    /// Despierta a las fibras de los fds que `rearm_all` encontró cerrados. `true` si había alguno.
    fn wake_dead(&mut self, out: &mut Vec<Task>) -> bool {
        if self.dead.is_empty() {
            return false;
        }
        for (fd, dir) in std::mem::take(&mut self.dead) {
            self.wake_fd(fd, dir, out);
        }
        true
    }

    /// Espera readiness hasta `timeout_ms` y despierta por `out` a las fibras de los fds listos.
    /// Devuelve `true` si la tubería trajo un POKE (un `close`): ya re-armó todos los intereses
    /// vivos (el knote/registro de un fd cerrado muere en silencio; re-armado, el fd muerto
    /// vuelve como error/listo y su fibra despierta al error real).
    fn wait(&mut self, timeout_ms: i32, out: &mut Vec<Task>) -> bool {
        let mut rearm_all = false;
        // Si un re-armado anterior (`drain_wake`) dejó fds muertos, sus fibras ya tienen trabajo:
        // no se duerme.
        let timeout_ms = if self.wake_dead(out) { 0 } else { timeout_ms };
        let home_bit = self.home_bit;
        for &(fd, dir) in self.poller.wait(timeout_ms) {
            if fd == self.wake_rd {
                if sys::drain(self.wake_rd) {
                    rearm_all = true;
                }
                continue;
            }
            // (El cuerpo de `wake_fd`, en línea: el préstamo de `poller` impide llamarlo aquí.)
            if let Some(w) = self.fds.get_mut(&fd) {
                let v = match dir {
                    Dir::Read => &mut w.read,
                    Dir::Write => &mut w.write,
                };
                // Drena los waiters SIN liberar la capacidad del Vec (entrada persistente).
                self.armed -= v.len();
                for (id, had_dl, t) in v.drain(..) {
                    if had_dl {
                        self.cancelled.insert(id); // su temporizador ya no debe despertar a nadie
                    }
                    out.push(t);
                }
                sync_fd_bit(home_bit, fd, &self.fds[&fd]);
            }
        }
        if rearm_all {
            self.rearm_all();
            self.wake_dead(out);
        }
        rearm_all
    }
}

/// El hilo reactor único (modo `shared`): drena el buzón de los workers, conduce el estado del
/// reactor y devuelve las fibras despertadas a la cola de su worker de origen, agrupadas por
/// worker (una toma de lock por cola y por ciclo).
fn reactor_loop(s: &'static Scheduler, wake_rd: i32) {
    let mut rs = ReactorState::new(wake_rd, None);
    // Buffers reutilizados (F5): el buzón se intercambia por swap (el buffer hace ping-pong y no
    // se libera nunca → sin churn cruzado de hilos).
    let mut ops: Vec<Op> = Vec::new();
    let mut woken: Vec<Task> = Vec::new();
    let mut batches: Vec<Vec<Task>> = (0..s.queues.len()).map(|_| Vec::new()).collect();
    loop {
        // 1) Drena el buzón de los workers (swap: sin asignar ni liberar buffers).
        std::mem::swap(&mut *s.inbox.lock().unwrap(), &mut ops);
        for op in ops.drain(..) {
            rs.apply(op, &mut woken);
        }
        // 2) Despierta los vencidos y calcula el timeout hasta el siguiente plazo vivo.
        let now = Instant::now();
        rs.expire(now, &mut woken);
        // 3) Entrega los despertares acumulados hasta aquí, agrupados por worker, y espera readiness.
        for t in woken.drain(..) {
            batches[t.home].push(t);
        }
        flush_batches(s, &mut batches);
        let timeout_ms = rs.next_timeout_ms(now);
        rs.wait(timeout_ms, &mut woken);
        for t in woken.drain(..) {
            batches[t.home].push(t);
        }
        flush_batches(s, &mut batches);
    }
}

/// M358: el worker con REACTOR PROPIO. La fibra está fijada a su worker, así que el poller del
/// worker es el único que necesita conocer sus fds: un aparcado de E/S es un `kevent`/`epoll_ctl`
/// local y el despertar llega al mismo hilo que lo va a reanudar — sin buzón, sin tubería y sin
/// condvar por aparcado (en el modelo `shared` eran 4 syscalls y 2 cambios de hilo por E/S; medido
/// en PERFORMANCE.md §M358). Lo que sí cruza hilos —`spawn` hacia otro worker, el despertar de un
/// canal, el pool bloqueante— sigue entrando por la cola del worker; si el dueño duerme en su
/// poller, el que encola le toca su tubería (`Scheduler::enqueue`).
///
/// Equidad: entre tarea y tarea se sondea el poller con timeout 0 cada ~1 ms, para que los
/// temporizadores y la E/S no esperen a que la cola de listas se vacíe (una cola que no se vacía
/// nunca es el caso de un servidor saturado: justo cuando los `select_timeout` importan).
fn worker_loop_local(s: &'static Scheduler, me: usize, wake_rd: i32) {
    WORKER.with(|w| w.set(me as isize));
    let wq = &s.queues[me];
    let spin_us: u64 = std::env::var("RAYLANG_SPIN_US").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_SPIN_US);
    let mut rs = ReactorState::new(wake_rd, Some(me));
    // Fibras despertadas por el reactor local, listas para correr (FIFO).
    let mut ready: VecDeque<Task> = VecDeque::new();
    let mut woken: Vec<Task> = Vec::new();
    let mut last_poll = Instant::now();
    loop {
        // Sondeo de equidad: con trabajo en la cola, una vuelta de timeout 0 cada ~1 ms.
        if last_poll.elapsed() >= Duration::from_millis(1) {
            let now = Instant::now();
            rs.expire(now, &mut woken);
            if !rs.is_idle() {
                rs.wait(0, &mut woken);
            } else {
                // Sin fds ni plazos: solo drenar la tubería si alguien la tocó.
                sys::drain(wake_rd);
            }
            ready.extend(woken.drain(..));
            last_poll = now;
        }
        // 1) Una tarea: las despertadas por el reactor local primero, luego la cola compartida.
        let mut task = match ready.pop_front() {
            Some(t) => t,
            None => {
                let from_queue = if wq.pending.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                    let mut q = wq.q.lock().unwrap();
                    let t = q.pop_front();
                    if t.is_some() {
                        wq.pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    t
                } else {
                    None
                };
                match from_queue {
                    Some(t) => t,
                    None => {
                        // 2) Ocioso: spin breve mirando la cola (M319) y luego dormir en el poller.
                        //
                        // M399 (raykv #163) — dos reglas medidas en macOS (PERFORMANCE.md §19):
                        // · El giro solo tiene sentido si NO hay E/S armada en este worker. La
                        //   cola solo la ve el giro; la E/S lista solo la ve el poller, así que
                        //   un worker de red que gira retrasa su propia E/S 10 µs por vuelta y
                        //   quema CPU (−5 % de peticiones/s, +15 % de CPU con un worker; con 11
                        //   workers 480 % de CPU para rendir menos que con 1). Un worker sin fds
                        //   ni plazos (actores puros) gira como siempre: ahí el giro es lo que
                        //   convierte el despertar entre workers de 3 µs en 0,5.
                        // · Un poller con timeout 0 y nada listo cuesta ~12 µs en macOS (XNU pasa
                        //   por el planificador aunque no espere; con algo listo, 0,2 µs; en Linux
                        //   epoll es barato en ambos casos). Tras un acierto del giro NO se sondea:
                        //   la tarea ya está en la cola y la E/S la recoge el sondeo de equidad o
                        //   el próximo ocioso. Ese sondeo era el 40 % del tiempo del worker en el
                        //   ping-pong de actores (17 µs/op frente a 1 en el modo compartido).
                        let io_armed = !rs.is_idle();
                        if spin_us > 0 && !io_armed {
                            wq.spinning.store(true, std::sync::atomic::Ordering::SeqCst);
                            let until = Instant::now() + Duration::from_micros(spin_us);
                            while wq.pending.load(std::sync::atomic::Ordering::SeqCst) == 0 && Instant::now() < until {
                                std::thread::yield_now();
                            }
                            wq.spinning.store(false, std::sync::atomic::Ordering::SeqCst);
                            if wq.pending.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                                last_poll = Instant::now();
                                continue; // acierto: a la cola sin pasar por el poller
                            }
                        }
                        s.polling[me].store(true, std::sync::atomic::Ordering::SeqCst);
                        let now = Instant::now();
                        rs.expire(now, &mut woken);
                        // Con trabajo ya visible (cola o vencidos) no se duerme NI se sondea a
                        // cero (ver arriba): la E/S armada la recoge el sondeo de equidad (≤ 1 ms
                        // si la cola no se vacía) o el próximo ocioso real. Un byte que un
                        // encolador haya dejado en la tubería mientras `polling` estaba a true
                        // solo adelanta el siguiente despertar: el poller lo drena.
                        if wq.pending.load(std::sync::atomic::Ordering::SeqCst) == 0 && woken.is_empty() {
                            let timeout_ms = rs.next_timeout_ms(now);
                            rs.wait(timeout_ms, &mut woken);
                        } else {
                            rs.drain_wake();
                        }
                        s.polling[me].store(false, std::sync::atomic::Ordering::SeqCst);
                        ready.extend(woken.drain(..));
                        last_poll = Instant::now();
                        continue;
                    }
                }
            }
        };
        debug_assert_eq!(task.home, me, "una fibra solo reanuda en su worker de origen");
        CURRENT_LOCAL.with(|c| c.set(&mut task.local as *mut _));
        let timed_out = std::mem::replace(&mut task.timed_out, false);
        DEPTH.with(|d| d.set(task.depth));
        DOMAIN.with(|d| d.set(task.domain));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| start_or_get(&mut task).resume(timed_out)));
        task.depth = DEPTH.with(|d| d.replace(0));
        task.domain = DOMAIN.with(|d| d.replace(0));
        CURRENT.with(|c| c.set(std::ptr::null()));
        CURRENT_LOCAL.with(|c| c.set(std::ptr::null_mut()));
        match r {
            Ok(CoroutineResult::Yield(park)) => match park {
                Park::Read(fd, dl) => rs.apply(Op::Wait(fd, Dir::Read, dl, task), &mut woken),
                Park::Write(fd, dl) => rs.apply(Op::Wait(fd, Dir::Write, dl, task), &mut woken),
                Park::SleepUntil(at) => rs.apply(Op::Timer(at, task), &mut woken),
                Park::WaitOn(wl, seen) => {
                    let mut waiters = wl.0.waiters.lock().unwrap();
                    wl.0.registered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if wl.0.generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
                        wl.0.registered.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        drop(waiters);
                        ready.push_back(task);
                    } else {
                        let id = NEXT_WAIT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        waiters.push((id, task));
                    }
                }
                Park::WaitOnTimeout(wl, seen, at) => {
                    let mut waiters = wl.0.waiters.lock().unwrap();
                    wl.0.registered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if wl.0.generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
                        wl.0.registered.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        drop(waiters);
                        ready.push_back(task);
                    } else {
                        let id = NEXT_WAIT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        waiters.push((id, task));
                        drop(waiters);
                        rs.apply(Op::WaitPoll(at, wl.clone(), id), &mut woken);
                    }
                }
                // M399: una fibra que CEDE va al final de la cola compartida, detrás de las que
                // ya esperaban allí (`spawn_local`, despertares de canal). Volvía a `ready`, que
                // se sirve antes que la cola, y una madre que cedía en bucle (`coop`) nunca
                // dejaba correr a su hija del mismo worker.
                Park::Yield => s.enqueue(task),
            },
            Ok(CoroutineResult::Return(())) => {
                s.alive[me].fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                finish(&task.done, Ok(()));
                recycle_stack(task);
            }
            Err(p) => {
                s.alive[me].fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                finish(&task.done, Err(panic_msg(&*p)));
                recycle_stack(task);
            }
        }
        // Un fd imposible de armar despierta de inmediato (sale por `woken`).
        ready.extend(woken.drain(..));
    }
}

/// Encola cada lote en la cola de su worker con UNA toma de lock por cola (los buffers de lote se
/// reutilizan entre ciclos).
fn flush_batches(s: &'static Scheduler, batches: &mut [Vec<Task>]) {
    for (home, batch) in batches.iter_mut().enumerate() {
        if batch.is_empty() {
            continue;
        }
        let wq = &s.queues[home];
        let n = batch.len();
        {
            let mut q = wq.q.lock().unwrap();
            for t in batch.drain(..) {
                q.push_back(t);
            }
        }
        // M363: `pending` también cuenta los despertares del reactor. Antes no se sumaban
        // y el pop del worker los RESTABA: `pending` desbordaba en el primer despertar de E/S y el
        // spin-then-park de M319 (que mira `pending == 0`) quedaba apagado en ese worker para
        // siempre; además un spinner no veía llegar la E/S y agotaba su ventana en vano.
        wq.pending.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
        if wq.sleeping.load(std::sync::atomic::Ordering::SeqCst) {
            wq.cv.notify_one();
        }
    }
}

// ─── poll(2) bloqueante para hilos NO-fibra (el `main` del binario transpilado) ─────────────────
//
// Con `--fibers` los sockets son no-bloqueantes SIEMPRE; cuando los toca un hilo que no es fibra
// (main), la espera es un poll(2) clásico de un solo fd. Común a macOS y Linux (mismos valores de
// POLLIN/POLLOUT; solo difiere el tipo de `nfds`).
#[cfg(unix)]
mod sys_common {
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    const POLLIN: i16 = 0x0001;
    const POLLOUT: i16 = 0x0004;
    const EINTR: i32 = 4;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    type Nfds = u64;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    type Nfds = u32;

    unsafe extern "C" {
        fn poll(fds: *mut PollFd, n: Nfds, timeout: i32) -> i32;
    }

    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        #[link_name = "__errno_location"]
        fn errno_ptr() -> *mut i32;
    }
    // M156: bionic usa __errno — este brazo llevaba __errno_location desde M38 (jamás
    // ejercitado en Android hasta ahora; el dlopen del emulador lo cazó).
    #[cfg(target_os = "android")]
    unsafe extern "C" {
        #[link_name = "__errno"]
        fn errno_ptr() -> *mut i32;
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    unsafe extern "C" {
        #[link_name = "__error"]
        fn errno_ptr() -> *mut i32;
    }

    /// Espera bloqueante a que `fd` esté listo (lectura o escritura). Devuelve `true` si VENCIÓ el
    /// timeout sin readiness (`timeout_ms < 0` = sin plazo, siempre `false`). EINTR reintenta; otro
    /// error devuelve `false` de inmediato: el llamador hará su syscall y verá el error real.
    pub(super) fn poll_block(fd: i32, want_write: bool, timeout_ms: i32) -> bool {
        let mut p = PollFd { fd, events: if want_write { POLLOUT } else { POLLIN }, revents: 0 };
        loop {
            // SAFETY: `poll` de libc sobre un array local de 1 entrada, vivo durante la llamada;
            // errno_ptr es el errno del hilo (__error/__errno_location, siempre válido).
            let n = unsafe { poll(&mut p as *mut PollFd, 1, timeout_ms) };
            if n > 0 {
                return false; // listo (o error del fd: la syscall del llamador lo reporta)
            }
            if n == 0 {
                return true; // venció el plazo
            }
            if unsafe { *errno_ptr() } != EINTR {
                return false; // error no transitorio: que la syscall del llamador lo vea
            }
        }
    }

    /// Duerme el HILO `ms` milisegundos con precisión (M119): `poll(NULL, 0, ms)` en vez de
    /// `thread::sleep`. En macOS el `nanosleep` de éste se pasa varios ms por *timer coalescing*
    /// (medido: `sleep(33)` → ~37 ms) y descuadra el pacing (§72); `poll(2)` con cero descriptores
    /// honra el plazo por la vía de eventos del kernel (~34 ms). Reintenta ante EINTR hasta cubrir el
    /// plazo → duerme al menos lo pedido. Lo usa el camino FUERA de fibra (el `main` del binario);
    /// dentro de una fibra el reactor ya duerme preciso vía kqueue/epoll.
    pub(super) fn poll_sleep(ms: u64) {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_millis(ms);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            // +1: redondeo hacia arriba para no despertar un pelo antes del plazo.
            let timeout_ms = (remaining.as_millis().min(i32::MAX as u128 - 1) as i32) + 1;
            // SAFETY: `poll` de libc con lista nula y n=0 → espera pura por timeout; errno del hilo.
            let n = unsafe { poll(core::ptr::null_mut(), 0, timeout_ms) };
            if n >= 0 {
                return; // n == 0: venció el plazo (con 0 fds no hay otro retorno posible)
            }
            if unsafe { *errno_ptr() } != EINTR {
                return; // error inesperado: no insistir
            }
        }
    }
}

// ─── Plataforma: poller persistente + tubería de despertar ─────────────────────────────────────
//
// Mismo principio que `src/poll.rs` de la VM (FFI directo a libSystem/libc, sin crate `libc`),
// con dos diferencias: la instancia es PERSISTENTE (un kqueue/epoll para toda la vida del reactor,
// no uno por llamada) y los intereses de fd son ONESHOT (se auto-limpian al dispararse, que es
// exactamente la semántica de "aparcar hasta que esté listo una vez").

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod sys {
    use super::Dir;

    const EVFILT_READ: i16 = -1;
    const EVFILT_WRITE: i16 = -2;
    const EV_ADD: u16 = 0x0001;
    const EV_ONESHOT: u16 = 0x0010;

    /// `struct kevent` de Darwin/BSD (64-bit): 32 bytes, alineación 8 (ver `src/poll.rs`).
    #[repr(C)]
    #[allow(dead_code)]
    struct Kevent {
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
        data: isize,
        udata: *mut core::ffi::c_void,
    }

    #[repr(C)]
    struct Timespec {
        tv_sec: isize,
        tv_nsec: isize,
    }

    unsafe extern "C" {
        fn kqueue() -> i32;
        fn kevent(
            kq: i32,
            changelist: *const Kevent,
            nchanges: i32,
            eventlist: *mut Kevent,
            nevents: i32,
            timeout: *const Timespec,
        ) -> i32;
        fn pipe(fds: *mut i32) -> i32;
        // OJO: fcntl es VARIÁDICA — declararla con aridad fija es UB en arm64 (los varargs van
        // por la pila en la convención de Apple; la lección ya está aprendida en builtins.rs).
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
        fn write(fd: i32, buf: *const u8, n: usize) -> isize;
    }

    pub struct Poller {
        kq: i32,
        /// Cambios PENDIENTES de registrar (se acumulan en `arm` y los presenta el siguiente
        /// `wait` en su mismo syscall). Buffer persistente: capacidad reutilizada entre ciclos.
        changes: Vec<Kevent>,
        /// Buffer de eventos de salida, persistente. Si un ciclo devuelve el buffer LLENO, el
        /// resto sigue pendiente en el kqueue y sale en el ciclo siguiente (kevent no los pierde).
        events: Vec<Kevent>,
        /// Pares (fd, dir) listos del último `wait` (buffer reutilizado).
        ready: Vec<(i32, Dir)>,
    }

    impl Poller {
        pub fn new(wake_rd: i32) -> Poller {
            // SAFETY: syscall sin argumentos; kqueue(2) NO se hereda por fork (no necesita CLOEXEC).
            let kq = unsafe { kqueue() };
            assert!(kq >= 0, "could not create the fiber reactor (kqueue)");
            let mut p = Poller {
                kq,
                changes: Vec::with_capacity(64),
                events: (0..1024).map(|_| Poller::ev(0, 0, 0)).collect(),
                ready: Vec::with_capacity(64),
            };
            // La tubería de despertar, registrada UNA vez y sin oneshot (permanente).
            p.changes.push(Poller::ev(wake_rd, EVFILT_READ, EV_ADD));
            p
        }

        fn ev(fd: i32, filter: i16, flags: u16) -> Kevent {
            Kevent { ident: fd as usize, filter, flags, fflags: 0, data: 0, udata: core::ptr::null_mut() }
        }

        /// Registra (o re-registra) el interés ONESHOT de un fd. F5: INCREMENTAL — antes se
        /// re-registraban TODOS los fds aparcados en cada ciclo (a -c 1000, un changelist de ~1000
        /// entradas por evento); ahora solo entran los intereses NUEVOS, y los no disparados
        /// siguen armados en el kqueue. Un fd CERRADO pierde su knote en silencio: de eso se
        /// encarga el re-armado global que dispara `poke` (ver el reactor).
        pub fn arm(&mut self, fd: i32, dir: Dir) -> bool {
            let filter = if dir == Dir::Write { EVFILT_WRITE } else { EVFILT_READ };
            self.changes.push(Poller::ev(fd, filter, EV_ADD | EV_ONESHOT));
            true // el fallo real (EBADF…) llega como evento EV_ERROR en banda → despierta igual
        }

        /// Presenta los cambios acumulados y espera. Devuelve los (fd, dir) listos en un buffer
        /// interno reutilizado (cero asignaciones en régimen).
        pub fn wait(&mut self, timeout_ms: i32) -> &[(i32, Dir)] {
            let ts = Timespec {
                tv_sec: (timeout_ms as isize) / 1000,
                tv_nsec: ((timeout_ms as isize) % 1000) * 1_000_000,
            };
            let tsp = if timeout_ms < 0 { core::ptr::null() } else { &ts as *const Timespec };
            // SAFETY: buffers propios vivos durante la llamada, del tamaño declarado; fds de
            // sockets del programa (uno cerrado en carrera produce EV_ERROR en banda, no UB).
            let n = unsafe {
                kevent(self.kq, self.changes.as_ptr(), self.changes.len() as i32, self.events.as_mut_ptr(), self.events.len() as i32, tsp)
            };
            self.changes.clear();
            self.ready.clear();
            if n < 0 {
                return &self.ready; // EINTR u otro transitorio: el bucle del reactor reintenta
            }
            for e in &self.events[..n as usize] {
                self.ready.push((e.ident as i32, if e.filter == EVFILT_WRITE { Dir::Write } else { Dir::Read }));
            }
            &self.ready
        }
    }

    /// Crea la tubería de despertar: no-bloqueante y CLOEXEC en ambos extremos (IDEAS §53.4:
    /// `pipe(2)` nace sin CLOEXEC y `F_SETFL` toca los flags de estado, no los del descriptor).
    pub fn wake_pipe() -> (i32, i32) {
        const F_SETFD: i32 = 2;
        const FD_CLOEXEC: i32 = 1;
        const F_SETFL: i32 = 4;
        const O_NONBLOCK: i32 = 0x0004;
        let mut fds = [0i32; 2];
        // SAFETY: `pipe`/`fcntl` sobre un array local; fds recién creados, propiedad de este módulo.
        unsafe {
            assert!(pipe(fds.as_mut_ptr()) == 0, "could not create the reactor wake pipe");
            for fd in fds {
                let _ = fcntl(fd, F_SETFL, O_NONBLOCK);
                let _ = fcntl(fd, F_SETFD, FD_CLOEXEC);
            }
        }
        (fds[0], fds[1])
    }

    /// Toca la tubería (si está llena, el reactor ya tiene un despertar pendiente). El byte
    /// distingue el motivo: 1 = trabajo en el buzón; 2 = POKE de un close (re-armar intereses).
    pub fn wake(wake_wr: i32, tag: u8) {
        // SAFETY: escribe 1 byte de un buffer local a un fd propio no-bloqueante.
        unsafe {
            let _ = write(wake_wr, &tag as *const u8, 1);
        }
    }

    /// Vacía la tubería tras un despertar. Devuelve `true` si algún byte era un POKE (un `close`
    /// del programa, byte 2): el reactor debe RE-ARMAR todos los intereses, porque el knote de un
    /// fd cerrado muere en silencio y su fibra quedaría aparcada para siempre.
    pub fn drain(wake_rd: i32) -> bool {
        let mut poked = false;
        // SAFETY: lee a un buffer local desde un fd propio no-bloqueante.
        unsafe {
            let mut buf = [0u8; 256];
            loop {
                let n = read(wake_rd, buf.as_mut_ptr(), buf.len());
                if n <= 0 {
                    break;
                }
                if buf[..n as usize].contains(&2u8) {
                    poked = true;
                }
            }
        }
        poked
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod sys {
    use super::Dir;
    use std::collections::HashSet;

    const EPOLL_CTL_ADD: i32 = 1;
    const EPOLL_CTL_MOD: i32 = 3;
    const EPOLL_CLOEXEC: i32 = 0o2000000;
    const EPOLLIN: u32 = 0x001;
    const EPOLLOUT: u32 = 0x004;
    const EPOLLERR: u32 = 0x008;
    const EPOLLHUP: u32 = 0x010;
    const EPOLLONESHOT: u32 = 1 << 30;

    // Empaquetado solo en x86_64, como en `src/poll.rs`.
    #[cfg(target_arch = "x86_64")]
    #[repr(C, packed)]
    #[allow(dead_code)]
    struct EpollEvent {
        events: u32,
        data: u64,
    }
    #[cfg(not(target_arch = "x86_64"))]
    #[repr(C)]
    #[allow(dead_code)]
    struct EpollEvent {
        events: u32,
        data: u64,
    }

    unsafe extern "C" {
        fn epoll_create1(flags: i32) -> i32;
        fn epoll_ctl(epfd: i32, op: i32, fd: i32, event: *mut EpollEvent) -> i32;
        fn epoll_wait(epfd: i32, events: *mut EpollEvent, maxevents: i32, timeout: i32) -> i32;
        fn pipe(fds: *mut i32) -> i32;
        // OJO: fcntl es VARIÁDICA — declararla con aridad fija es UB en arm64 (los varargs van
        // por la pila en la convención de Apple; la lección ya está aprendida en builtins.rs).
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
        fn write(fd: i32, buf: *const u8, n: usize) -> isize;
    }

    pub struct Poller {
        ep: i32,
        /// fds que este epoll ya conoce (re-ADD da EEXIST: hay que alternar con MOD). Un ONESHOT
        /// disparado sigue "conocido" pero desarmado; se re-arma con MOD.
        known: HashSet<i32>,
        /// Interés pendiente combinado por fd (un fd puede tener esperas de lectura Y escritura);
        /// se arma en `arm` directamente (epoll_ctl es por-fd, no hay changelist que amortizar).
        interest: std::collections::HashMap<i32, u32>,
        events: Vec<EpollEvent>,
        ready: Vec<(i32, Dir)>,
    }

    impl Poller {
        pub fn new(wake_rd: i32) -> Poller {
            // SAFETY: syscall directa; CLOEXEC como en el epoll de la VM (auditoría IDEAS §53.4).
            let ep = unsafe { epoll_create1(EPOLL_CLOEXEC) };
            assert!(ep >= 0, "could not create the fiber reactor (epoll)");
            let mut p = Poller {
                ep,
                known: HashSet::new(),
                interest: std::collections::HashMap::new(),
                events: (0..1024).map(|_| EpollEvent { events: 0, data: 0 }).collect(),
                ready: Vec::with_capacity(64),
            };
            p.ctl(wake_rd, EPOLLIN); // la tubería, permanente (sin ONESHOT)
            p
        }

        /// Arma (o re-arma) el interés de un fd vía epoll_ctl. Ante cualquier fallo devuelve
        /// `false`: el llamador despierta la fibra YA (nunca se pierde; como mucho, de más).
        fn ctl(&mut self, fd: i32, events: u32) -> bool {
            let mut ev = EpollEvent { events, data: fd as u64 };
            let (first, second) = if self.known.contains(&fd) {
                (EPOLL_CTL_MOD, EPOLL_CTL_ADD)
            } else {
                (EPOLL_CTL_ADD, EPOLL_CTL_MOD)
            };
            // SAFETY: `ev` vive durante la llamada; el fd viene de un socket del programa.
            unsafe {
                if epoll_ctl(self.ep, first, fd, &mut ev as *mut EpollEvent) == 0
                    || epoll_ctl(self.ep, second, fd, &mut ev as *mut EpollEvent) == 0
                {
                    self.known.insert(fd);
                    return true;
                }
            }
            // El fd ya no vale (cerrado): su máscara tampoco. Si se quedara, el próximo archivo
            // que reutilizara ese número heredaría un interés que nadie pidió.
            self.known.remove(&fd);
            self.interest.remove(&fd);
            false
        }

        /// F5: INCREMENTAL, como en kqueue. Combina lectura+escritura del mismo fd re-armando con
        /// la unión (el mapa `interest` recuerda la máscara viva de cada fd armado).
        pub fn arm(&mut self, fd: i32, dir: Dir) -> bool {
            let bit = if dir == Dir::Write { EPOLLOUT } else { EPOLLIN };
            let evs = { let e = self.interest.entry(fd).or_insert(0); *e |= bit; *e };
            self.ctl(fd, evs | EPOLLONESHOT)
        }

        pub fn wait(&mut self, timeout_ms: i32) -> &[(i32, Dir)] {
            let cap = self.events.len() as i32;
            // SAFETY: buffer propio del tamaño declarado; contrato normal de epoll_wait.
            let n = unsafe { epoll_wait(self.ep, self.events.as_mut_ptr(), cap, timeout_ms) };
            self.ready.clear();
            if n < 0 {
                return &self.ready; // EINTR: el bucle del reactor reintenta
            }
            for e in &self.events[..n as usize] {
                let evs = e.events;
                let fd = { e.data } as i32; // copia (struct empaquetado en x86_64)
                self.interest.remove(&fd); // el oneshot quedó desarmado: la máscara viva expira
                // ERR/HUP despiertan AMBAS direcciones: la fibra hará la syscall y verá el error.
                if evs & (EPOLLIN | EPOLLERR | EPOLLHUP) != 0 {
                    self.ready.push((fd, Dir::Read));
                }
                if evs & (EPOLLOUT | EPOLLERR | EPOLLHUP) != 0 {
                    self.ready.push((fd, Dir::Write));
                }
            }
            &self.ready
        }
    }

    pub fn wake_pipe() -> (i32, i32) {
        const F_SETFD: i32 = 2;
        const FD_CLOEXEC: i32 = 1;
        const F_SETFL: i32 = 4;
        const O_NONBLOCK: i32 = 0o4000;
        let mut fds = [0i32; 2];
        // SAFETY: `pipe`/`fcntl` sobre un array local; fds recién creados, propiedad de este módulo.
        unsafe {
            assert!(pipe(fds.as_mut_ptr()) == 0, "could not create the reactor wake pipe");
            for fd in fds {
                let _ = fcntl(fd, F_SETFL, O_NONBLOCK);
                let _ = fcntl(fd, F_SETFD, FD_CLOEXEC);
            }
        }
        (fds[0], fds[1])
    }

    /// Ver la variante kqueue: 1 = trabajo en el buzón; 2 = POKE de un close.
    pub fn wake(wake_wr: i32, tag: u8) {
        // SAFETY: escribe 1 byte de un buffer local a un fd propio no-bloqueante.
        unsafe {
            let _ = write(wake_wr, &tag as *const u8, 1);
        }
    }

    /// Ver la variante kqueue: devuelve `true` si hubo POKE (re-armar todos los intereses).
    pub fn drain(wake_rd: i32) -> bool {
        let mut poked = false;
        // SAFETY: lee a un buffer local desde un fd propio no-bloqueante.
        unsafe {
            let mut buf = [0u8; 256];
            loop {
                let n = read(wake_rd, buf.as_mut_ptr(), buf.len());
                if n <= 0 {
                    break;
                }
                if buf[..n as usize].contains(&2u8) {
                    poked = true;
                }
            }
        }
        poked
    }
}

// M182 (W7f): el reactor de Windows. No hay kqueue/epoll ni pipes sondeables: el poller es
// `WSAPoll` PERSISTENTE sobre la lista de intereses armados (la forma exacta de `poll(2)`, la
// misma decisión sin-crates de `src/poll.rs` en M174) y la tubería de despertar es un socket
// UDP conectado a sí mismo (un datagrama de un octeto = un despertar). Los intereses son
// ONESHOT como en kqueue: se retiran al dispararse. Diferencia a favor: un socket CERRADO no
// muere en silencio — WSAPoll lo marca `POLLNVAL` y su fibra despierta (la syscall del
// llamador reporta el error), así que el re-armado global del `poke` es solo redundante aquí.
//
// Solo x86_64: corosensei no tiene backend para AArch64-Windows, y `ray build` deja las fibras
// apagadas en ese target (hilo-por-tarea). Los pipes (procesos, watch, stdin) no son sockets:
// con fibras, el código emitido los lee en el pool bloqueante (`run_blocking`), no en el reactor.
#[cfg(windows)]
mod sys_common {
    use std::ffi::c_void;

    #[repr(C)]
    struct WsaPollFd {
        fd: usize,
        events: i16,
        revents: i16,
    }
    const POLLRDNORM: i16 = 0x0100;
    const POLLWRNORM: i16 = 0x0010;

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAPoll(fds: *mut WsaPollFd, nfds: u32, timeout: i32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateWaitableTimerExW(attrs: *const c_void, name: *const u16, flags: u32, access: u32) -> usize;
        fn SetWaitableTimer(timer: usize, due: *const i64, period: i32, routine: *const c_void, arg: *const c_void, resume: i32) -> i32;
        fn WaitForSingleObject(handle: usize, ms: u32) -> u32;
        fn CloseHandle(handle: usize) -> i32;
    }

    /// ¿Listo `fd` (un SOCKET) para leer/escribir dentro de `timeout_ms`? `true` = VENCIÓ.
    pub(super) fn poll_block(fd: i32, want_write: bool, timeout_ms: i32) -> bool {
        let mut p = WsaPollFd { fd: fd as u32 as usize, events: if want_write { POLLWRNORM } else { POLLRDNORM }, revents: 0 };
        // SAFETY: un solo WSAPOLLFD bien formado; WSAPoll no retiene el puntero tras volver.
        let n = unsafe { WSAPoll(&mut p, 1, timeout_ms) };
        n == 0 // > 0 listo (o error en banda: la syscall del llamador lo ve); < 0 = que lo vea también
    }

    /// Sueño fino (como M174 en la VM): *waitable timer* de alta resolución (Windows 10 1803+;
    /// sin él, `thread::sleep` con el tick de 15,6 ms).
    pub(super) fn poll_sleep(ms: u64) {
        const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
        const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
        // SAFETY: handles propios creados y cerrados aquí; `due` vive durante la llamada.
        unsafe {
            let t = CreateWaitableTimerExW(core::ptr::null(), core::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
            if t == 0 {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                return;
            }
            let due: i64 = -((ms as i64) * 10_000); // relativo, en unidades de 100 ns
            if SetWaitableTimer(t, &due, 0, core::ptr::null(), core::ptr::null(), 0) != 0 {
                WaitForSingleObject(t, u32::MAX);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
            CloseHandle(t);
        }
    }
}

#[cfg(windows)]
mod sys {
    use super::Dir;
    use std::os::windows::io::AsRawSocket;

    #[repr(C)]
    struct WsaPollFd {
        fd: usize,
        events: i16,
        revents: i16,
    }
    const POLLRDNORM: i16 = 0x0100;
    const POLLWRNORM: i16 = 0x0010;
    const POLLERR: i16 = 0x0001;
    const POLLHUP: i16 = 0x0002;
    const POLLNVAL: i16 = 0x0004;

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAPoll(fds: *mut WsaPollFd, nfds: u32, timeout: i32) -> i32;
        fn send(s: usize, buf: *const u8, len: i32, flags: i32) -> i32;
        fn recv(s: usize, buf: *mut u8, len: i32, flags: i32) -> i32;
    }

    pub struct Poller {
        /// Los intereses armados, con la tubería de despertar SIEMPRE en la posición 0.
        /// Persistente: un `arm` añade (o amplía) una entrada y `wait` retira las disparadas.
        fds: Vec<WsaPollFd>,
        /// Pares (fd, dir) listos del último `wait` (buffer reutilizado).
        ready: Vec<(i32, Dir)>,
    }

    impl Poller {
        pub fn new(wake_rd: i32) -> Poller {
            let mut fds = Vec::with_capacity(64);
            fds.push(WsaPollFd { fd: wake_rd as u32 as usize, events: POLLRDNORM, revents: 0 });
            Poller { fds, ready: Vec::with_capacity(64) }
        }

        /// Registra el interés ONESHOT de un socket. Incremental: solo entran los nuevos y los
        /// ya armados siguen en la lista hasta dispararse.
        pub fn arm(&mut self, fd: i32, dir: Dir) -> bool {
            let want = if dir == Dir::Write { POLLWRNORM } else { POLLRDNORM };
            let key = fd as u32 as usize;
            match self.fds.iter_mut().skip(1).find(|p| p.fd == key) {
                Some(p) => p.events |= want,
                None => self.fds.push(WsaPollFd { fd: key, events: want, revents: 0 }),
            }
            true
        }

        /// Espera y devuelve los (fd, dir) listos. Un socket en error/cerrado (`POLLERR`/
        /// `POLLHUP`/`POLLNVAL`) despierta a TODOS sus esperadores: la syscall les dirá qué pasó.
        pub fn wait(&mut self, timeout_ms: i32) -> &[(i32, Dir)] {
            self.ready.clear();
            // SAFETY: buffer propio vivo durante la llamada, del tamaño declarado.
            let n = unsafe { WSAPoll(self.fds.as_mut_ptr(), self.fds.len() as u32, timeout_ms) };
            if n <= 0 {
                return &self.ready; // 0 = plazo; < 0 = transitorio: el bucle del reactor reintenta
            }
            let wake = self.fds[0].fd;
            let mut i = 0;
            while i < self.fds.len() {
                let p = &mut self.fds[i];
                if p.revents == 0 {
                    i += 1;
                    continue;
                }
                let bad = p.revents & (POLLERR | POLLHUP | POLLNVAL) != 0;
                let fd = p.fd as i32;
                if p.fd == wake {
                    self.ready.push((fd, Dir::Read));
                    p.revents = 0;
                    i += 1;
                    continue;
                }
                if p.revents & POLLRDNORM != 0 || (bad && p.events & POLLRDNORM != 0) {
                    self.ready.push((fd, Dir::Read));
                    p.events &= !POLLRDNORM;
                }
                if p.revents & POLLWRNORM != 0 || (bad && p.events & POLLWRNORM != 0) {
                    self.ready.push((fd, Dir::Write));
                    p.events &= !POLLWRNORM;
                }
                p.revents = 0;
                if p.events == 0 {
                    self.fds.swap_remove(i); // oneshot: fuera de la lista
                } else {
                    i += 1;
                }
            }
            &self.ready
        }
    }

    /// La "tubería" de despertar: un socket UDP no-bloqueante conectado a sí mismo. Un solo
    /// descriptor hace de ambos extremos (el reactor lo sondea; los workers le envían). Vive
    /// para siempre (el reactor también).
    pub fn wake_pipe() -> (i32, i32) {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").expect("could not create the reactor wake socket");
        let addr = s.local_addr().expect("wake socket address");
        s.connect(addr).expect("could not connect the reactor wake socket to itself");
        s.set_nonblocking(true).expect("wake socket non-blocking");
        let raw = s.as_raw_socket() as i32;
        std::mem::forget(s);
        (raw, raw)
    }

    /// Manda un datagrama de un octeto (1 = trabajo en el buzón; 2 = POKE de un close). Si el
    /// búfer está lleno, el reactor ya tiene despertares de sobra.
    pub fn wake(wake_wr: i32, tag: u8) {
        // SAFETY: envía 1 byte de un buffer local por un socket propio no-bloqueante.
        unsafe {
            let _ = send(wake_wr as u32 as usize, &tag as *const u8, 1, 0);
        }
    }

    /// Vacía los datagramas pendientes. `true` si alguno era un POKE.
    pub fn drain(wake_rd: i32) -> bool {
        let mut poked = false;
        // SAFETY: recibe a un buffer local desde un socket propio no-bloqueante.
        unsafe {
            let mut buf = [0u8; 64];
            loop {
                let n = recv(wake_rd as u32 as usize, buf.as_mut_ptr(), buf.len() as i32, 0);
                if n <= 0 {
                    break;
                }
                if buf[..n as usize].contains(&2u8) {
                    poked = true;
                }
            }
        }
        poked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    #[cfg(unix)]
    use std::os::fd::AsRawFd;
    // M182: en Windows el "fd" de las pruebas es el SOCKET (misma firma que el runtime emitido).
    #[cfg(windows)]
    trait AsRawFd {
        fn as_raw_fd(&self) -> i32;
    }
    #[cfg(windows)]
    impl<T: std::os::windows::io::AsRawSocket> AsRawFd for T {
        fn as_raw_fd(&self) -> i32 {
            self.as_raw_socket() as i32
        }
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Lee aparcando la fibra en WouldBlock (el patrón que usará el runtime transpilado en F2).
    fn read_parked(s: &mut TcpStream, buf: &mut [u8]) -> usize {
        loop {
            match s.read(buf) {
                Ok(n) => return n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => park_readable(s.as_raw_fd()),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => panic!("read: {e}"),
            }
        }
    }

    fn write_parked(s: &mut TcpStream, mut buf: &[u8]) {
        while !buf.is_empty() {
            match s.write(buf) {
                Ok(0) => panic!("write: connection closed"),
                Ok(n) => buf = &buf[n..],
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => park_writable(s.as_raw_fd()),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => panic!("write: {e}"),
            }
        }
    }

    #[test]
    fn run_blocking_returns_the_value_from_a_fiber() {
        let h = spawn(|| {
            let v = run_blocking(|| 40 + 2);
            assert_eq!(v, 42);
        });
        h.join().expect("la fibra termina sin panic");
    }

    #[test]
    fn run_blocking_outside_a_fiber_calls_directly() {
        assert_eq!(run_blocking(|| 7), 7);
    }

    #[test]
    fn run_blocking_carries_the_pool_thread_errno_back_to_the_caller() {
        // Una extern C estilo POSIX deja su motivo en el errno del hilo del POOL; run_blocking lo
        // repone en el hilo del llamador al despertar. Aquí se escribe un valor centinela directo.
        let h = spawn(|| {
            // SAFETY: errno del hilo actual, siempre válido (escritura previa para distinguir).
            unsafe { *blocking_errno_ptr() = 0 };
            run_blocking(|| unsafe { *blocking_errno_ptr() = 4242 });
            assert_eq!(unsafe { *blocking_errno_ptr() }, 4242, "el errno del pool viaja al llamador");
        });
        h.join().expect("la fibra termina sin panic");
    }

    #[test]
    fn run_blocking_propagates_the_panic_to_the_caller() {
        let h = spawn(|| {
            run_blocking(|| panic!("boom del pool"));
        });
        let err = h.join().expect_err("el panic del closure llega a la fibra");
        assert!(err.contains("boom del pool"), "mensaje: {err}");
    }

    #[test]
    fn run_blocking_does_not_stall_sibling_fibers_on_the_same_worker() {
        // El closure bloqueante (en un hilo del pool) espera a que TODAS las hermanas hayan
        // corrido. Si `run_blocking` bloqueara el worker en vez de aparcar la fibra, las hermanas
        // fijadas a ese mismo worker no correrían jamás y el test COLGARÍA (64 fibras > nº de
        // workers garantiza que varias cohabitan con la bloqueante). Determinista, sin tiempos.
        static RAN: AtomicUsize = AtomicUsize::new(0);
        let blocker = spawn(|| {
            run_blocking(|| {
                while RAN.load(Ordering::SeqCst) < 64 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
        });
        let handles: Vec<_> = (0..64)
            .map(|_| {
                spawn(|| {
                    RAN.fetch_add(1, Ordering::SeqCst);
                })
            })
            .collect();
        for h in handles {
            h.join().expect("la fibra hermana termina");
        }
        blocker.join().expect("la fibra bloqueante termina");
    }

    #[test]
    fn thousands_of_fibers_run_to_completion_on_few_workers() {
        static DONE: AtomicUsize = AtomicUsize::new(0);
        let handles: Vec<_> = (0..2000)
            .map(|_| {
                spawn(|| {
                    yield_now(); // fuerza al menos una vuelta por el scheduler
                    DONE.fetch_add(1, Ordering::Relaxed);
                })
            })
            .collect();
        for h in handles {
            h.join().expect("la fibra termina sin panic");
        }
        assert_eq!(DONE.load(Ordering::Relaxed), 2000);
    }

    #[test]
    fn parked_io_echoes_across_two_hundred_concurrent_connections() {
        const N: usize = 200;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking listener");

        // Servidor: una fibra acepta (aparcada en el listener) y lanza una fibra de eco por conexión.
        let server = spawn(move || {
            let mut echoes = Vec::new();
            for _ in 0..N {
                let mut conn = loop {
                    match listener.accept() {
                        Ok((c, _)) => break c,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            park_readable(listener.as_raw_fd())
                        }
                        Err(e) => panic!("accept: {e}"),
                    }
                };
                echoes.push(spawn(move || {
                    conn.set_nonblocking(true).expect("nonblocking conn");
                    let mut buf = [0u8; 32];
                    let n = read_parked(&mut conn, &mut buf);
                    write_parked(&mut conn, &buf[..n]);
                }));
            }
            for e in echoes {
                e.join().expect("la fibra de eco termina");
            }
        });

        // Clientes: N fibras concurrentes; cada una escribe su marca y verifica el eco.
        //
        // ⚠️ Lección de este mismo test: el `connect` BLOQUEANTE aquí construye un livelock real.
        // Con N > backlog del listener (128), los SYN sobrantes se retransmiten DENTRO del worker;
        // si los N workers acaban clavados en `connect`, el servidor — listo en la cola — no tiene
        // dónde correr, nadie acepta, y todo muere por timeout. Es la propiedad documentada del
        // modelo ("una syscall bloqueante retiene al worker"): las syscalls bloqueantes dentro de
        // una fibra deben ser ACOTADAS. De ahí el connect con timeout corto + reintento con cesión
        // (el connect real del runtime irá no-bloqueante con `park_writable` en F2).
        let clients: Vec<_> = (0..N)
            .map(|i| {
                spawn(move || {
                    let mut s = loop {
                        match TcpStream::connect_timeout(&addr, Duration::from_millis(50)) {
                            Ok(s) => break s,
                            Err(_) => yield_now(), // backlog lleno: cede y deja correr al servidor
                        }
                    };
                    s.set_nonblocking(true).expect("nonblocking client");
                    let msg = format!("fiber-{i}");
                    write_parked(&mut s, msg.as_bytes());
                    let mut buf = [0u8; 32];
                    let mut got = Vec::new();
                    while got.len() < msg.len() {
                        let n = read_parked(&mut s, &mut buf);
                        assert!(n > 0, "el servidor cerró antes del eco completo");
                        got.extend_from_slice(&buf[..n]);
                    }
                    assert_eq!(got, msg.as_bytes());
                })
            })
            .collect();
        for c in clients {
            c.join().expect("la fibra cliente termina");
        }
        server.join().expect("la fibra servidora termina");
    }

    /// M364: fibras de vida corta lanzadas una tras otra caen en el worker que acaba de correr la
    /// anterior (está en su spin: despierto y libre), no en el siguiente del round-robin (dormido:
    /// un futex). Se mide cuántas veces el siguiente spawn repite worker: con round-robin puro y
    /// N workers sería ~1/N; con la preferencia, la mayoría (otros tests en paralelo mueven las
    /// cargas, así que el umbral es laxo).
    #[test]
    fn sequential_short_spawns_prefer_an_awake_worker() {
        let n = sched().queues.len();
        if n < 3 {
            return;
        }
        let mut prev: Option<std::thread::ThreadId> = None;
        let mut same = 0;
        let rounds = 40;
        for _ in 0..rounds {
            let slot = Arc::new(Mutex::new(None));
            let s2 = slot.clone();
            spawn(move || {
                *s2.lock().unwrap() = Some(std::thread::current().id());
            })
            .join()
            .expect("termina");
            let id = slot.lock().unwrap().expect("corrió");
            if prev == Some(id) {
                same += 1;
            }
            prev = Some(id);
        }
        assert!(same * 100 / rounds >= 40, "solo {same}/{rounds} spawns repitieron worker (N = {n})");
    }

    /// M372 (raykv #144): una fibra que encadena operaciones listas cede a las fibras que esperan
    /// en SU worker en cuanto agota el presupuesto de `coop`; sin la cesión, la hija (`spawn_local`,
    /// mismo worker) solo correría cuando la madre terminara.
    #[test]
    fn a_busy_fiber_yields_to_its_worker_siblings_at_coop_points() {
        let seen_at = Arc::new(Mutex::new(None::<u32>));
        let seen2 = seen_at.clone();
        spawn(move || {
            let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let f2 = flag.clone();
            let child = spawn_local(move || {
                f2.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            for i in 0..1000u32 {
                coop();
                if flag.load(std::sync::atomic::Ordering::SeqCst) {
                    *seen2.lock().unwrap() = Some(i);
                    break;
                }
            }
            child.join().expect("la hija termina");
        })
        .join()
        .expect("termina");
        let at = seen_at.lock().unwrap().expect("la hija corrió ANTES de que la madre agotara su bucle");
        assert!(at <= 1, "la madre cedió tarde: iteración {at}");
    }

    /// M363: una fibra terminada devuelve su pila a la caché y una fibra posterior la reutiliza.
    /// Desde que la pila se toma al ARRANCAR (en el worker que corre la fibra), la reutilización
    /// pasa por la caché de ese hilo, que desde fuera no se ve: se observa por la dirección de una
    /// local de la fibra. Con más fibras seguidas que workers, alguno corre dos, y la segunda
    /// estrena la pila que dejó la primera.
    #[test]
    fn finished_fibers_recycle_their_stacks() {
        if stack_cache_cap() == 0 {
            return;
        }
        let seen = Arc::new(Mutex::new(Vec::<usize>::new()));
        for _ in 0..(2 * worker_count() + 1) {
            let seen2 = seen.clone();
            spawn(move || {
                let probe = 0u8;
                seen2.lock().unwrap().push(std::hint::black_box(&probe) as *const u8 as usize);
            })
            .join()
            .expect("termina");
        }
        let mut addrs = seen.lock().unwrap().clone();
        let total = addrs.len();
        addrs.sort_unstable();
        addrs.dedup();
        assert!(addrs.len() < total, "ninguna pila se reutilizó en {total} fibras seguidas");
        assert!(STACK_CACHE.lock().unwrap().len() <= stack_cache_cap(), "la caché global no supera su tope");
    }

    /// M363: los despertares que entrega el reactor (sueños) cuentan en `pending` como los de
    /// `enqueue`. Antes no se sumaban y el pop los restaba: `pending` desbordaba y el spin de M319
    /// quedaba apagado para siempre en ese worker. Tras muchos sueños, `pending` vuelve a 0.
    #[test]
    fn reactor_wakeups_keep_pending_balanced() {
        let handles: Vec<_> = (0..16).map(|_| spawn(|| fiber_sleep(1))).collect();
        for h in handles {
            h.join().expect("la fibra durmiente termina");
        }
        // Deja que los workers saquen todo lo encolado (las fibras ya terminaron).
        std::thread::sleep(Duration::from_millis(20));
        for (i, wq) in sched().queues.iter().enumerate() {
            let p = wq.pending.load(Ordering::SeqCst);
            assert!(p < 1024, "pending del worker {i} desbordado: {p}");
        }
    }

    #[test]
    fn sleeping_fibers_wake_after_their_deadline() {
        // El contrato de sleep es "duerme AL MENOS ms". La latencia despertar→correr es mejor-
        // esfuerzo y NO se asevera: con fibras FIJADAS, una vecina que bloquee su worker retrasa
        // la reanudación sin límite teórico (los tests de eco de esta MISMA suite, corriendo en
        // paralelo, encadenan connect_timeout de 50 ms; con RAYLANG_THREADS=2 se midieron
        // retrasos > 400 ms). Cualquier aserción de orden entre fibras dormidas es flaky por
        // construcción — se aprendió dos veces antes de rendirse.
        let handles: Vec<_> = [400u64, 10, 120]
            .into_iter()
            .map(|ms| {
                spawn(move || {
                    let t0 = Instant::now();
                    fiber_sleep(ms as i64);
                    assert!(t0.elapsed() >= Duration::from_millis(ms), "duerme al menos {ms} ms");
                })
            })
            .collect();
        for h in handles {
            h.join().expect("la fibra durmiente termina");
        }
    }

    /// M254 (ray-sublime IDEAS §88): una fibra ocupada en CPU no debe retrasar los timers de las
    /// demás. Con round-robin puro, la fibra nº k y la nº k+N caían en el mismo worker aunque las
    /// de en medio hubieran terminado, y la durmiente no reanudaba hasta que la ocupada cedía
    /// (1500 ms para un plazo de 50). Con el reparto por fibras VIVAS, la ocupada va a otro worker.
    /// Con un solo worker (RAYLANG_THREADS=1) la fijación hace inevitable la espera: se omite.
    #[test]
    fn a_cpu_bound_fiber_does_not_delay_the_sleeps_of_others() {
        if sched().queues.len() < 2 {
            return;
        }
        let worst = Arc::new(Mutex::new(Duration::ZERO));
        let w = worst.clone();
        let sleeper = spawn(move || {
            for _ in 0..10 {
                let t0 = Instant::now();
                fiber_sleep(20);
                let waited = t0.elapsed();
                let mut g = w.lock().unwrap();
                if waited > *g {
                    *g = waited;
                }
            }
        });
        // Relleno de vida corta: con round-robin ciego devolvía el cursor al worker de la durmiente.
        let pads: Vec<_> = (0..(sched().queues.len() * 2)).map(|_| spawn(|| {})).collect();
        for p in pads {
            p.join().expect("el relleno termina");
        }
        let busy = spawn(|| {
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_millis(600) {
                std::hint::spin_loop();
            }
        });
        sleeper.join().expect("la durmiente termina");
        busy.join().expect("la ocupada termina");
        let worst = *worst.lock().unwrap();
        assert!(worst < Duration::from_millis(400), "un sleep de 20 ms esperó {worst:?} junto a una fibra ocupada 600 ms");
    }

    #[test]
    fn the_fiber_local_slot_survives_reactor_parks_under_load() {
        // Estrés de la VÍA DEL REACTOR (inbox → fds → runq), que el test de slots con `yield` no
        // recorre: N clientes de eco concurrentes que marcan su slot, aparcan en E/S real muchas
        // veces, y verifican su identidad tras CADA park. Caza corrupción del puntero fiber-local
        // en migraciones entre workers.
        const N: usize = 100;
        const ROUNDS: usize = 20;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking listener");
        let server = spawn(move || {
            let mut echoes = Vec::new();
            for _ in 0..N {
                let mut conn = loop {
                    match listener.accept() {
                        Ok((c, _)) => break c,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            park_readable(listener.as_raw_fd())
                        }
                        Err(e) => panic!("accept: {e}"),
                    }
                };
                echoes.push(spawn(move || {
                    conn.set_nonblocking(true).expect("nonblocking conn");
                    let mut buf = [0u8; 8];
                    for _ in 0..ROUNDS {
                        let n = read_parked(&mut conn, &mut buf);
                        if n == 0 {
                            break;
                        }
                        write_parked(&mut conn, &buf[..n]);
                    }
                }));
            }
            for e in echoes {
                e.join().expect("la fibra de eco termina");
            }
        });
        let clients: Vec<_> = (0..N as u64)
            .map(|i| {
                spawn(move || {
                    with_local(|slot| *slot = Some(Box::new(i))).expect("en fibra");
                    let mut s = loop {
                        match TcpStream::connect_timeout(&addr, Duration::from_millis(50)) {
                            Ok(s) => break s,
                            Err(_) => yield_now(),
                        }
                    };
                    s.set_nonblocking(true).expect("nonblocking client");
                    let msg = i.to_be_bytes();
                    let mut buf = [0u8; 8];
                    for _ in 0..ROUNDS {
                        write_parked(&mut s, &msg);
                        let mut got = 0;
                        while got < 8 {
                            let n = read_parked(&mut s, &mut buf[got..]);
                            assert!(n > 0, "eco cortado");
                            got += n;
                        }
                        assert_eq!(buf, msg, "el eco es el mío");
                        // La identidad del slot tras varios parks (pudo migrar de worker N veces).
                        let mine = with_local(|slot| {
                            *slot.as_ref().expect("poblado").downcast_ref::<u64>().expect("u64")
                        })
                        .expect("en fibra");
                        assert_eq!(mine, i, "el slot fiber-local es de ESTA fibra");
                    }
                })
            })
            .collect();
        for c in clients {
            c.join().expect("la fibra cliente termina");
        }
        server.join().expect("la fibra servidora termina");
    }

    #[test]
    fn a_read_park_with_deadline_times_out_on_a_silent_socket() {
        // Un socket sin datos + plazo de 30 ms → despierta con timed_out=true (el "read timeout"
        // de M56.4 del lado fibras). Después llegan datos con plazo holgado → false y lee.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let h = spawn(move || {
            let (mut server_side, _) = listener.accept().expect("accept"); // bloqueante: test corto
            let client_started = Instant::now();
            server_side.set_nonblocking(true).expect("nonblocking");
            let fd = server_side.as_raw_fd();
            assert!(wait_readable_timeout(fd, 30), "sin datos: vence el plazo");
            assert!(client_started.elapsed() >= Duration::from_millis(25), "no antes de tiempo");
            // El cliente escribe a los ~60 ms (ver abajo): ahora el plazo holgado NO vence.
            assert!(!wait_readable_timeout(fd, 5_000), "con datos en camino: readiness gana");
            let mut buf = [0u8; 4];
            let n = server_side.read(&mut buf).expect("lee tras readiness");
            assert_eq!(&buf[..n], b"ping");
        });
        let mut client = TcpStream::connect(addr).expect("connect");
        std::thread::sleep(Duration::from_millis(60));
        client.write_all(b"ping").expect("write");
        h.join().expect("la fibra del test termina");
    }

    #[test]
    fn the_fiber_local_slot_travels_with_the_fiber_across_parks() {
        // El slot fiber-local sobrevive a parks (que pueden reanudar en OTRO worker) y es privado
        // por fibra: N fibras escriben su marca, ceden varias veces, y cada una relee LA SUYA.
        let handles: Vec<_> = (0..50)
            .map(|i: usize| {
                spawn(move || {
                    with_local(|slot| *slot = Some(Box::new(i))).expect("en fibra hay slot");
                    for _ in 0..5 {
                        yield_now();
                        let got = with_local(|slot| {
                            *slot.as_ref().expect("sigue poblado").downcast_ref::<usize>().expect("mi tipo")
                        })
                        .expect("en fibra hay slot");
                        assert_eq!(got, i, "el slot es de ESTA fibra");
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("la fibra termina");
        }
        // Fuera de fibra no hay slot: el llamador cae a su thread-local.
        assert!(with_local(|_| ()).is_none());
    }

    /// M402 (raygate #175): el timeout del poller nunca es `0` por un plazo a menos de 1 ms (se
    /// redondea hacia arriba: `0` significa «no esperes» y hacía girar al worker hasta el plazo), y
    /// un plazo de E/S CANCELADO —el readiness ganó— no acorta la espera: se retira del heap.
    #[test]
    fn the_poller_timeout_rounds_up_and_ignores_cancelled_deadlines() {
        use std::cmp::Reverse;
        let (rd, _wr) = sys::wake_pipe();
        let mut rs = ReactorState::new(rd, Some(0));
        let now = Instant::now();
        assert_eq!(rs.next_timeout_ms(now), -1, "sin plazos: espera infinita");
        // Un plazo vivo a 5 s, y otro ya cancelado (el readiness ganó) a 300 µs en la cima del heap.
        rs.io_deadlines.push(Reverse(IoDeadline { at: now + Duration::from_secs(5), fd: 3, dir_write: false, id: 8 }));
        rs.io_deadlines.push(Reverse(IoDeadline { at: now + Duration::from_micros(300), fd: 4, dir_write: false, id: 7 }));
        rs.cancelled.insert(7);
        assert_eq!(rs.next_timeout_ms(now), 5_000, "el cancelado no acorta la espera");
        assert_eq!(rs.io_deadlines.len(), 1, "y se retira del heap");
        assert!(rs.cancelled.is_empty());
        // A 300 µs del plazo vivo: 1 ms, nunca 0 (0 = «no esperes» = girar hasta el plazo).
        assert_eq!(rs.next_timeout_ms(now + Duration::from_millis(4_999) + Duration::from_micros(700)), 1);
        assert_eq!(rs.next_timeout_ms(now + Duration::from_millis(4_999)), 1);
        assert_eq!(rs.next_timeout_ms(now + Duration::from_millis(4_998)), 2);
        // Vencido: 0 está bien (expire lo va a atender).
        assert_eq!(rs.next_timeout_ms(now + Duration::from_secs(6)), 0);
    }

    /// M401 (raygate #175): una fibra aparcada en un fd deja su worker anotado en `FD_WAITERS`
    /// (así `close` solo despierta a quien espera en ESE fd) y la anotación se borra al despertar;
    /// un fd en el que nadie espera tiene la máscara a cero (su `close` no despierta a nadie).
    #[test]
    fn a_parked_fiber_marks_its_fd_and_the_mark_clears_on_wake() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().unwrap();
        let mut client = std::net::TcpStream::connect(addr).expect("connect");
        let (server_side, _) = listener.accept().expect("accept");
        server_side.set_nonblocking(true).expect("nonblocking");
        let fd = server_side.as_raw_fd();
        assert_eq!(fd_waiter_mask(fd), 0, "nadie espera todavía");
        let got = Arc::new(Mutex::new(0u8));
        let got2 = got.clone();
        let reader = spawn(move || {
            let mut s = server_side;
            let mut b = [0u8; 1];
            loop {
                match s.read(&mut b) {
                    Ok(_) => {
                        *got2.lock().unwrap() = b[0];
                        return;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => park_readable(s.as_raw_fd()),
                    Err(e) => panic!("{e}"),
                }
            }
        });
        let t0 = Instant::now();
        while fd_waiter_mask(fd) == 0 && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mask = fd_waiter_mask(fd);
        assert!(mask != 0 && mask.count_ones() == 1, "un reactor anotado: {mask:#x}");
        client.write_all(&[7]).unwrap();
        reader.join().expect("termina");
        assert_eq!(*got.lock().unwrap(), 7);
        assert_eq!(fd_waiter_mask(fd), 0, "al despertar, la anotación se borra");
        assert_eq!(fd_waiter_mask(listener.as_raw_fd()), 0, "el listener nunca se armó");
        assert_eq!(fd_waiter_mask(-1), FD_ALL, "sin fd conocido: poke global");
    }

    #[test]
    fn wait_readable_blocks_a_plain_thread_until_data_arrives() {
        // La vía NO-fibra de wait_readable (poll(2) bloqueante): el hilo del test espera datos de
        // una fibra sin estar él mismo en el scheduler.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let _writer = spawn(move || {
            let mut s = TcpStream::connect(addr).expect("connect");
            fiber_sleep(40);
            s.write_all(b"late").expect("write");
            // mantiene el socket vivo hasta que el lector termine
            fiber_sleep(200);
        });
        let (mut conn, _) = listener.accept().expect("accept");
        conn.set_nonblocking(true).expect("nonblocking");
        let t0 = Instant::now();
        wait_readable(conn.as_raw_fd());
        assert!(t0.elapsed() >= Duration::from_millis(20), "esperó de verdad");
        let mut buf = [0u8; 4];
        assert_eq!(conn.read(&mut buf).expect("lee"), 4);
        // timeout vencido en la vía no-fibra:
        assert!(wait_readable_timeout(conn.as_raw_fd(), 30), "sin más datos: vence");
    }

    #[test]
    fn a_panicking_fiber_reports_the_message_and_the_scheduler_survives() {
        let bad = spawn(|| panic!("boom in fiber"));
        assert_eq!(bad.join(), Err("boom in fiber".to_string()));
        // El scheduler sigue vivo: una fibra posterior corre con normalidad.
        let ok = spawn(|| {});
        assert_eq!(ok.join(), Ok(()));
    }

    #[test]
    fn a_fiber_can_spawn_other_fibers() {
        static DONE: AtomicUsize = AtomicUsize::new(0);
        let h = spawn(|| {
            let inner: Vec<_> = (0..50)
                .map(|_| {
                    spawn(|| {
                        DONE.fetch_add(1, Ordering::Relaxed);
                    })
                })
                .collect();
            // join desde una fibra CEDE entre comprobaciones (ver JoinHandle::join): correcto
            // incluso con RAYLANG_THREADS=1 y con las hijas fijadas a este mismo worker.
            for i in inner {
                i.join().expect("la fibra interior termina");
            }
        });
        h.join().expect("la fibra exterior termina");
        assert_eq!(DONE.load(Ordering::Relaxed), 50);
    }
}
