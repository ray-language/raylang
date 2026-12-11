//! El scheduler de fibras de la VM (M12/M38; movimiento puro, usar `git log --follow`).
//!
//! Estado compartido (`Shared`, `Fiber`, `Parked`/`IoParked`, `TaskSlot`/`ChanSlot`) y los
//! métodos de scheduling del `impl Vm` (arranque de workers M38, `poll_next`, aparcamiento/
//! despertar de fibras, cancelación M12.5). El bucle de despacho (`run_loop`) sigue en `mod.rs`.

use super::*;

/// Una **fibra** (green thread, M12.1): el estado suspendido de una tarea — su pila de marcos y su pila de
/// operandos. M38.3b: la fibra EN CURSO vive en `Vm.cur` (un `Fiber`); las demás esperan en `Shared`.
#[derive(Default)]
pub(super) struct Fiber {
    pub(super) frames: Vec<CallFrame>,
    pub(super) stack: Vec<HeapValue>,
    /// V12: el **register file** de la fibra — los locales de TODOS sus marcos, contiguos en
    /// una sola pila (cada `CallFrame` guarda solo su `locals_base`). Entrar a una función =
    /// extender; salir = truncar a la base del marco. Sin `Vec` por marco ni pool: el camino
    /// de llamada no aloca, y los locales de la cadena viva comparten líneas de caché.
    pub(super) locals: Vec<Local>,
    /// M38.1b-2: el **heap propio** de la fibra (aislamiento por actores, §46.2). `Vm.heap` es el de la
    /// fibra en curso; al conmutar se salva aquí y se restaura el de la siguiente. Un objeto de este heap
    /// solo lo alcanzan los marcos/pila de esta fibra (invariante: sin handles cruzados entre heaps).
    pub(super) heap: Heap,
    pub(super) is_main: bool,
    /// M12.3: la `Task` que esta fibra debe rellenar al terminar (`None` para `main`).
    pub(super) task: Option<Handle>,
    /// M12.3: pila de scopes activos en esta fibra (structured concurrency); las tareas que lance
    /// mientras un scope esté activo quedan adscritas al más interno.
    pub(super) scopes: Vec<ScopeFrame>,
    /// TA4 (bench treealloc, 22 jul 2026): handle CANÓNICO por variante de enum SIN payload
    /// (`Option.None`, etc.). Un enum es inmutable y sin identidad observable → todas las
    /// construcciones de la misma variante vacía comparten un solo objeto del heap (antes:
    /// una asignación POR construcción — en binary-trees, 2 `None` por hoja). Raíz del GC.
    pub(super) unit_enums: crate::gc::MapStore2,
    /// M391: el arreglo compartido de cada `const` de escalares (`SharedConst(k)`), materializado
    /// en el heap de ESTA fibra la primera vez que se lee. Raíz del GC.
    pub(super) const_cache: Vec<Option<Handle>>,
    /// M97.2: pila de marcadores de `try_call` activos en esta fibra. Cada `TryCall` empuja uno con
    /// la altura de marcos y de pila de operandos ANTES de la llamada; al fallar, el error se
    /// desenrolla hasta el más interno en vez de tumbar la fibra. Anidan (un `try_call` dentro de
    /// otro) porque es una pila, y son POR FIBRA: un `spawn` dentro de un `try_call` no hereda el
    /// marcador (su fallo lo captura su `Task`, como siempre).
    pub(super) try_markers: Vec<TryMarker>,
    /// IDEAS §131: el «suelo» del callback de la FFI en curso — la altura de marcos a la que el
    /// bucle anidado termina y devuelve el valor a C. 0 = no hay callback (la fibra termina al
    /// vaciarse sus marcos, como siempre).
    pub(super) floor: usize,
    /// M240: pila de marcos perfilados (vacía y sin coste con el perfil apagado).
    pub(super) prof: super::profile::FiberProfile,
    /// M190: un error que la fibra debe LANZAR al reanudarse, en la posición de la instrucción que la
    /// aparcó. Lo deja `close` en cada emisor bloqueado en un canal acotado: antes `close` con emisor
    /// bloqueado era error en el sitio del close (y "acotado" y "se cierra para terminar" eran
    /// incompatibles); ahora el emisor despierta y su `send` falla con "send on a closed channel",
    /// simétrico de los receptores, que reciben `None`.
    pub(super) pending_error: Option<String>,
    /// M296: dominio de handles de la fibra (0 = el principal; `spawn` hereda, `spawn_isolated`
    /// estrena). El worker lo publica en el thread-local de `builtins` al conmutar a esta fibra.
    pub(super) domain: u64,
    /// M116.1/M357 (`select_timeout`): el deadline ABSOLUTO del select con plazo que esta fibra tiene
    /// en curso. Persiste entre re-aparcados (un wake espurio de `wake_select_waiters` no reinicia el
    /// plazo); lo pone el opcode en su primer aparcado y lo borra al resolver. Vive EN LA FIBRA: antes
    /// iba en un mapa por handle del arreglo de canales, y como cada fibra tiene su propio heap dos
    /// fibras compartían clave — una pisaba el plazo de la otra y solo despertaba la última (raylb L8).
    pub(super) select_deadline: Option<std::time::Instant>,
    /// M357: el plazo de ese select venció mientras la fibra estaba aparcada (lo marca
    /// `expire_deadlines`); el opcode re-ejecutado lo consume y devuelve `None`. Antes era una marca
    /// global por handle del arreglo, en el MISMO espacio de números que los sockets.
    pub(super) select_timed_out: bool,
    /// La espera del handshake TLS que conduce la escritura en curso de esta fibra (DESIGN §535):
    /// sus instantes son absolutos y sobreviven a los re-aparcados. `Some` solo mientras la fibra
    /// está aparcada por eso; al vencer, el scheduler NO marca el handle (la marca es de las
    /// lecturas): la escritura re-ejecutada ve su propio plazo vencido.
    pub(super) tls_wait: Option<Box<crate::builtins::HandshakeWait>>,
}

/// Un `try_call` en vuelo (M97.2): a dónde volver si su cuerpo falla.
pub(super) struct TryMarker {
    /// `frames.len()` en el momento del `TryCall`. Al volver bien, el `Return` que devuelve los
    /// marcos a esta altura es el del cuerpo protegido; al fallar, se truncan hasta aquí.
    pub(super) frames_len: usize,
    /// Altura de la pila de operandos tras sacar la closure. El resultado (`[]` o `[msg]`) se
    /// empuja sobre esta altura, así el llamador ve exactamente un valor, falle o no.
    pub(super) stack_len: usize,
    /// Nº de scopes activos al entrar. Un `scope` abierto dentro del cuerpo que falla no puede
    /// quedar huérfano en la pila de la fibra: se cierran hasta esta altura al desenrollar.
    pub(super) scopes_len: usize,
}

/// Un scope activo (M12.3): la lista de tareas lanzadas mientras estuvo en la cima de la pila de la
/// fibra. Al cerrarse (`ScopeEnd`), el scope une a todas (las espera) y propaga el primer fallo.
pub(super) struct ScopeFrame {
    pub(super) children: Vec<Handle>,
    /// M100 fase 2e: los procesos del SO lanzados con `stream()` bajo este scope (handles `Child`
    /// del registro). Al cancelarse la fibra o cerrarse el scope, los que sigan sin cosechar se
    /// matan (KILL al grupo) y cosechan — la eliminación del registro en `__proc_try_wait` es el
    /// desatado natural (un handle ya esperado convierte el gancho en no-op).
    pub(super) procs: Vec<i64>,
}

/// Qué espera una fibra **bloqueada** (el handle por el que espera va en `Parked.on`):
/// - `Recv`: bloqueada en `recv` (canal vacío y abierto) → despierta cuando alguien envía o lo cierra.
/// - `Send(v)`: bloqueada en `send` (canal acotado y lleno) → despierta cuando un `recv` libera un hueco;
///   sostiene el valor `v` que aún no ha podido entregar (es una raíz del GC).
/// - `Join`: bloqueada en `join`/`ScopeEnd` esperando a una **tarea** (M12.3); al completarse la tarea se
///   la despierta y re-ejecuta el opcode (que rebobinó su `ip`).
/// - `Select`: bloqueada en `select` esperando a que CUALQUIERA de un conjunto de canales esté listo
///   (M12.4); `Parked.on` es el handle del **arreglo** de canales. Al despertar re-ejecuta el `select`.
pub(super) enum Waiting {
    Recv,
    Send(HeapValue),
    Join,
    Select,
}

/// Una fibra **bloqueada**, con el handle por el que espera (`on`: un canal para Recv/Send, una tarea para
/// Join) y qué espera.
pub(super) struct Parked {
    pub(super) on: Handle,
    pub(super) fiber: Fiber,
    pub(super) waiting: Waiting,
}

/// M15.5/M17: una fibra aparcada esperando **E/S de red**, junto al descriptor (`fd`) del socket por el
/// que espera. El `fd` permite que el scheduler lo registre en el poller del SO (`kqueue`/`epoll`, M17)
/// y despierte **solo** las fibras de los sockets que quedaron listos, en vez de re-encolarlas todas.
pub(super) struct IoParked {
    pub(super) fd: i32,
    pub(super) fiber: Fiber,
    /// `None` = aparcada esperando **lectura** (el caso de M15.5/M17). `Some` = esperando que el socket
    /// sea **escribible** para terminar una escritura parcial (cesión en `socket_write`, post-M19.4): el
    /// poller registra `fd` con interés de escritura y, al despertar, el scheduler drena lo que falta.
    pub(super) pending_write: Option<PendingWrite>,
    /// M56.4: el handle del socket por el que espera (para marcar su timeout al vencer el deadline).
    pub(super) handle: i64,
    /// M56.4: instante en que la espera de LECTURA vence (`net.set_read_timeout`): `io_wait` espera
    /// como mucho hasta el deadline más próximo y, al vencer, marca el handle y despierta la fibra
    /// (la lectura re-ejecutada devuelve el error de timeout). `None` = espera indefinida (default).
    pub(super) deadline: Option<std::time::Instant>,
}

/// Una escritura que bloqueó a medias: el handle del socket y los octetos que aún faltan por enviar.
pub(super) struct PendingWrite {
    pub(super) handle: i64,
    pub(super) remaining: Vec<u8>,
    /// raysec #234: el plazo de la escritura ENTERA (`net.set_write_timeout`), fijado al aparcar por
    /// primera vez y conservado en cada re-aparcado parcial (gotear octetos no lo renueva).
    pub(super) deadline: Option<std::time::Instant>,
}

/// M98.1: un slot del almacén de tareas. `task: None` = libre (en `free_tasks`); `gen` se incrementa
/// al liberar, así un handle viejo (`gen<<32 | idx`) sobre un slot reusado NO colisiona (ABA).
#[derive(Default)]
pub(super) struct TaskSlot {
    pub(super) generation: u32,
    pub(super) task: Option<VmTask>,
}

/// M98.1: mensaje del doble-join (una tarea es de un solo consumidor: `join`/`try_join` la consumen,
/// y el `scope` consume a sus hijas al cerrar). Byte-idéntico en el runtime nativo.
pub(super) const TASK_CONSUMED: &str = "task already consumed (join/try_join takes the task)";

/// M98.3: un slot del almacén de canales. `chan: None` = libre (en `free_channels`); `generation`
/// se incrementa al liberar → un handle viejo sobre un slot reusado NO colisiona (ABA), y las
/// operaciones sobre él responden como sobre un canal cerrado y vacío (indistinguible).
#[derive(Default)]
pub(super) struct ChanSlot {
    pub(super) generation: u32,
    pub(super) chan: Option<VmChannel>,
}

/// La cola de fibras LISTAS, que además sabe qué workers están ociosos (ray-daw #480): encolar
/// una fibra despierta a uno. Así un worker sin trabajo puede dormir de verdad —y no despertar
/// 20 000 veces por segundo mientras otro está dentro de una llamada larga— sin que recoger el
/// trabajo recién producido tarde más. `park`/`unpark` llevan un testigo: un `unpark` que llega
/// antes del `park` no se pierde.
#[derive(Default)]
pub(super) struct ReadyQueue {
    queue: VecDeque<Fiber>,
    idle: Vec<std::thread::Thread>,
}

impl ReadyQueue {
    pub(super) fn push_back(&mut self, fiber: Fiber) {
        self.queue.push_back(fiber);
        if let Some(worker) = self.idle.pop() {
            worker.unpark();
        }
    }
    pub(super) fn pop_front(&mut self) -> Option<Fiber> {
        self.queue.pop_front()
    }
    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
    pub(super) fn iter(&self) -> std::collections::vec_deque::Iter<'_, Fiber> {
        self.queue.iter()
    }
    pub(super) fn remove(&mut self, index: usize) -> Option<Fiber> {
        self.queue.remove(index)
    }
    /// Apunta al worker actual como ocioso (una vez): el próximo `push_back` lo despierta.
    fn wait_for_work(&mut self) {
        let me = std::thread::current();
        if !self.idle.iter().any(|t| t.id() == me.id()) {
            self.idle.push(me);
        }
    }
    /// Despierta a TODOS los workers dormidos: el programa termina (o se detiene) y deben verlo
    /// ya, no al vencer su plazo.
    pub(super) fn wake_all(&mut self) {
        for worker in self.idle.drain(..) {
            worker.unpark();
        }
    }
    /// El worker actual deja de estar ocioso (encontró trabajo o termina).
    fn stop_waiting(&mut self) {
        let me = std::thread::current().id();
        self.idle.retain(|t| t.id() != me);
    }
}

/// M38.3a: el estado del scheduler que N hilos compartirían (M38.3b: tras `Arc<Mutex<Shared>>`). Con los
/// heaps aislados por fibra (M38.1), es lo ÚNICO compartido: las colas de fibras listas/aparcadas y los
/// almacenes del host de canales/tareas. La ejecución de cada fibra (frames/stack/heap/…) es thread-local.
#[derive(Default)]
pub(super) struct Shared {
    /// Fibras listas para ejecutar, en orden FIFO (scheduler determinista).
    pub(super) ready: ReadyQueue,
    /// Fibras bloqueadas en `recv`/`send`/`join`, con el handle (canal o tarea) que esperan.
    pub(super) parked: Vec<Parked>,
    /// M15.5/M17: fibras aparcadas esperando **E/S de red** (`accept`/`read` que dieron `WouldBlock`),
    /// cada una con el `fd` de su socket. El scheduler espera readiness real en el poller del SO (M17).
    pub(super) io_parked: Vec<IoParked>,
    /// M88.1: el canal de `signals()` (singleton) y el fd de LECTURA de su self-pipe.
    /// `signal_chan.is_some()` = fontanería instalada (es la FUENTE DE VERDAD; `signal_fd`
    /// solo es válido entonces — `Shared` deriva `Default`, y el default de `signal_fd`
    /// sería 0, que NO debe interpretarse como "fd válido"). Instalada, el fd entra al
    /// poller de `io_wait` y las fibras aparcadas en el canal NO son deadlock (esperan fuera).
    pub(super) signal_chan: Option<usize>,
    pub(super) signal_fd: i32,
    /// Canales `Channel<T>` (M12.1): sincronización COMPARTIDA entre actores, fuera del GC de las fibras
    /// (§46.2). Se referencian por id vía `HeapValue::Channel(id)`. El GC rootea sus valores en tránsito.
    /// M98.3: slots con generación + free-list, como las tareas (M98.1) — un canal se LIBERA al quedar
    /// **cerrado y drenado** (en el `close` si la cola está vacía; si no, en el `recv` que la vacía).
    /// Es seguro porque un canal liberado se comporta IDÉNTICO a uno cerrado y vacío: `recv` → None,
    /// `send` → "send on a closed channel", `close` → no-op (ya era idempotente), `select` → listo.
    pub(super) channels: Vec<ChanSlot>,
    /// M98.3: índices de slots libres de `channels`, para reuso.
    pub(super) free_channels: Vec<usize>,
    /// Tareas `Task<T>` (M12.3): compartidas entre la fibra hija y quien la une, fuera del GC. Se
    /// referencian por id vía `HeapValue::Task(id)`. El GC rootea el valor de `Done`.
    /// M98.1: almacén de **slots con generación** + free-list — las entradas se LIBERAN (antes solo
    /// crecía: el webserver fugaba ~1 KB/request). El handle codifica `gen << 32 | idx`; un handle
    /// stale (slot liberado/reusado) no colisiona: la generación no casa. Libera: `join`/`try_join`
    /// (consumen la tarea, semántica M98.1) y el `ScopeEnd` (consume a sus hijas al cerrar).
    pub(super) tasks: Vec<TaskSlot>,
    /// M98.1: índices de slots libres de `tasks`, para reuso.
    pub(super) free_tasks: Vec<usize>,
    /// M38.3b paso 3: nº de workers que **están ejecutando** una fibra ahora mismo (no ociosos). Invariante
    /// clave del scheduler M:N: un worker que toma una fibra de `ready` hace `running += 1`; cuando la aparca
    /// o termina, `running -= 1`. Un worker ocioso sólo puede declarar **deadlock** cuando `running == 0` (si
    /// alguien ejecuta, aún puede producir trabajo listo vía un canal). Con N=1 oscila 1↔0 trivialmente.
    pub(super) running: usize,
    /// M254: instante del último sondeo no bloqueante de plazos/E/S hecho por un worker OCIOSO
    /// mientras otro ejecuta (`io_poll_once`). Acota ese sondeo a ~1 por ms en TOTAL (no por
    /// worker): los timers de las fibras aparcadas vencen con precisión de ~1 ms sin que N-1
    /// workers ociosos disparen `poll(2)` cada 50 µs.
    pub(super) last_io_poll: Option<std::time::Instant>,
    /// M38.3b paso 3: el **resultado del programa**, fijado UNA vez (semántica Go: cuando `main` retorna, todo
    /// el programa termina; o un error fatal / deadlock). Su presencia es la **señal de apagado**: los demás
    /// workers, al verla, se detienen. El orquestador lo lee tras unir a los hilos.
    pub(super) outcome: Option<Result<HeapValue, RuntimeError>>,
}

// El reparto de bits del handle empaquetado `gen | idx` (tareas y canales; viaja como `usize` en
// `HeapValue::Task`/`Channel`). En 64 bits, 32/32 — el esquema original de M98.1. En wasm32
// (playground, `usize` de 32 bits, donde `<< 32` desbordaría): 12 bits de generación | 20 de
// índice — hasta ~1M slots y detección de stale módulo 4096 reusos, de sobra bajo el fuel del
// sandbox. La generación se enmascara igual al empaquetar y al comparar, así ambos lados coinciden.
#[cfg(target_pointer_width = "64")]
const HANDLE_IDX_BITS: u32 = 32;
#[cfg(not(target_pointer_width = "64"))]
const HANDLE_IDX_BITS: u32 = 20;
const HANDLE_IDX_MASK: usize = (1usize << HANDLE_IDX_BITS) - 1;

/// Empaqueta `(generación, índice)` en un handle.
fn pack_handle(generation: u32, idx: usize) -> usize {
    (generation as usize & (usize::MAX >> HANDLE_IDX_BITS)) << HANDLE_IDX_BITS | idx
}

/// ¿El handle `h` lleva la generación `generation`? (misma máscara que `pack_handle`).
fn handle_generation_matches(h: usize, generation: u32) -> bool {
    h >> HANDLE_IDX_BITS == generation as usize & (usize::MAX >> HANDLE_IDX_BITS)
}

/// El índice de slot de un handle.
fn handle_idx(h: usize) -> usize {
    h & HANDLE_IDX_MASK
}

impl Shared {
    /// M98.1: aloja una tarea nueva (reusa un slot libre si hay) y devuelve su handle
    /// (`gen | idx`, ver `pack_handle`). El `HeapValue::Task(usize)` transporta el handle tal cual.
    pub(super) fn alloc_task(&mut self) -> usize {
        let vt = VmTask { state: TaskState::Pending, heap: Heap::new() };
        if let Some(idx) = self.free_tasks.pop() {
            let slot = &mut self.tasks[idx];
            slot.task = Some(vt);
            pack_handle(slot.generation, idx)
        } else {
            self.tasks.push(TaskSlot { generation: 0, task: Some(vt) });
            self.tasks.len() - 1
        }
    }

    /// La tarea viva de un handle, o `None` si el handle es stale (slot liberado o reusado).
    pub(super) fn task(&self, h: usize) -> Option<&VmTask> {
        let slot = self.tasks.get(handle_idx(h))?;
        if !handle_generation_matches(h, slot.generation) {
            return None;
        }
        slot.task.as_ref()
    }

    /// Versión mutable de `task`.
    pub(super) fn task_mut(&mut self, h: usize) -> Option<&mut VmTask> {
        let slot = self.tasks.get_mut(handle_idx(h))?;
        if !handle_generation_matches(h, slot.generation) {
            return None;
        }
        slot.task.as_mut()
    }

    /// M98.1: **consume** la tarea — saca el `VmTask` (con su heap: al soltarlo se libera la memoria
    /// del resultado), incrementa la generación (mata handles viejos) y encola el slot como libre.
    pub(super) fn take_task(&mut self, h: usize) -> Option<VmTask> {
        let idx = handle_idx(h);
        let slot = self.tasks.get_mut(idx)?;
        if !handle_generation_matches(h, slot.generation) || slot.task.is_none() {
            return None;
        }
        slot.generation = slot.generation.wrapping_add(1);
        self.free_tasks.push(idx);
        slot.task.take()
    }

    // --- M98.3: el almacén de canales, misma anatomía que el de tareas ---

    /// Aloja un canal nuevo (reusa un slot libre si hay) y devuelve su handle (`gen | idx`).
    pub(super) fn alloc_channel(&mut self, cap: Option<usize>) -> usize {
        let vc = VmChannel { queue: VecDeque::new(), closed: false, cap, heap: Heap::new() };
        if let Some(idx) = self.free_channels.pop() {
            let slot = &mut self.channels[idx];
            slot.chan = Some(vc);
            pack_handle(slot.generation, idx)
        } else {
            self.channels.push(ChanSlot { generation: 0, chan: Some(vc) });
            self.channels.len() - 1
        }
    }

    /// El canal vivo de un handle, o `None` si es stale (liberado: se comporta como cerrado y vacío).
    pub(super) fn chan(&self, h: usize) -> Option<&VmChannel> {
        let slot = self.channels.get(handle_idx(h))?;
        if !handle_generation_matches(h, slot.generation) {
            return None;
        }
        slot.chan.as_ref()
    }

    /// Versión mutable de `chan`.
    pub(super) fn chan_mut(&mut self, h: usize) -> Option<&mut VmChannel> {
        let slot = self.channels.get_mut(handle_idx(h))?;
        if !handle_generation_matches(h, slot.generation) {
            return None;
        }
        slot.chan.as_mut()
    }

    /// M98.3: libera el canal (cerrado y drenado): suelta su heap, incrementa la generación y
    /// encola el slot como libre. Idempotente sobre handles stale.
    pub(super) fn free_channel(&mut self, h: usize) {
        let idx = handle_idx(h);
        if let Some(slot) = self.channels.get_mut(idx) {
            if handle_generation_matches(h, slot.generation) && slot.chan.is_some() {
                slot.chan = None;
                slot.generation = slot.generation.wrapping_add(1);
                self.free_channels.push(idx);
            }
        }
    }
}


impl<'a> Vm<'a> {
    /// M38.3b paso 3: el bucle de un **worker**. Toma su primera fibra de `ready` (`poll_next`), la ejecuta
    /// (`run_loop`, que entre fibras vuelve a `poll_next`) hasta que `main` termina / hay un fatal / otro
    /// worker apagó el programa. Fija `Shared.outcome` con lo que ESTE worker determinó (si aún no lo fijó
    /// otro). No devuelve nada: el resultado viaja por `outcome`.
    pub(super) fn run_worker(&mut self) {
        // M211: inyección de un pánico en un worker, SOLO para el test que asevera que un ICE en un
        // hilo del scheduler termina el proceso en vez de colgarlo (`tests/ice_policy.rs`).
        if std::env::var_os("RAYLANG_DEBUG_PANIC_WORKER").is_some() {
            panic!("debug: injected panic in a scheduler worker");
        }
        match self.poll_next(0, 0) {
            Ok(true) => {}          // fibra cargada en `self.cur`
            Ok(false) => return,    // el programa ya terminó (outcome fijado por otro)
            Err(e) => {
                // Sin fibras ejecutables desde el arranque (no debería con main en cola): registra el fatal.
                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                if sh.outcome.is_none() { sh.outcome = Some(Err(e)); }
                sh.ready.wake_all();
                return;
            }
        }
        let res = self.run_loop();
        self.cur.heap.dump_probe(); // RAY_HEAP_STATS=1: picos exactos del heap de este worker
        // Si nos detuvimos porque otro worker ya fijó el outcome (`stop`), no lo pisamos.
        if !self.stop {
            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
            if sh.outcome.is_none() { sh.outcome = Some(res); }
            sh.ready.wake_all();
        }
    }

    /// M38.3b paso 3: carga la siguiente fibra lista en `self.cur`. Devuelve `Ok(true)` si cargó una,
    /// `Ok(false)` si el programa ya terminó (apagado), `Err` si es un deadlock/no-ejecutable fatal. El
    /// llamador YA aparcó/descartó su fibra y decrementó `running` (este worker está ocioso al entrar).
    ///
    /// Multicore (N>1): si no hay fibra lista pero **otro worker ejecuta** (`running > 0`), puede aún
    /// producir trabajo (un `send`) → espera con un *busy-poll* (`SPIN_SLEEP_US`) y reintenta. Sólo declara
    /// deadlock cuando `running == 0` (nadie ejecuta) y hay fibras aparcadas. Con N=1, `running` es 0 al
    /// entrar → nunca se espera; el camino es idéntico al viejo `schedule_next`.
    pub(super) fn poll_next(&mut self, line: usize, col: usize) -> Result<bool, RuntimeError> {
        // ray-daw #480: cuántas vueltas seguidas lleva este worker sin trabajo (ver el final).
        let mut idle_spins: u32 = 0;
        loop {
            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
            if idle_spins > 0 {
                sh.ready.stop_waiting();
            }
            if sh.outcome.is_some() {
                return Ok(false); // otro worker apagó el programa
            }
            // D1 (hot reload móvil): parada pedida desde fuera → fija el outcome (apaga a los demás
            // workers) y este worker se detiene como si otro lo hubiera apagado.
            if super::stop::requested() {
                sh.outcome = Some(Err(runtime_error(line, col, super::stop::STOP_MSG)));
                sh.ready.wake_all();
                return Ok(false);
            }
            // M88.1: entrega de señales pendientes en cada conmutación (bandera atómica barata).
            if crate::builtins::signals_pending() {
                Self::deliver_signals(&mut sh);
            }
            if let Some(next) = sh.ready.pop_front() {
                sh.running += 1;
                drop(sh);
                crate::builtins::set_current_domain(next.domain); // M296
                self.cur = next;
                return Ok(true);
            }
            // Nadie listo.
            if sh.running == 0 {
                // Nadie ejecuta → nadie puede producir trabajo listo. Si hay E/S pendiente, espera readiness
                // (un solo worker llega aquí, por `running == 0`); si no, es deadlock o fin.
                if !sh.io_parked.is_empty() || sh.signal_chan.is_some() || sh.parked.iter().any(|p| p.fiber.select_deadline.is_some()) {
                    // M88.1: con la fontanería de señales instalada, "todo aparcado" no es
                    // deadlock — el exterior puede despertar el programa por el self-pipe.
                    // M116.1: un `select_timeout` pendiente tampoco es deadlock — su plazo lo
                    // despertará (io_wait duerme hasta el deadline más próximo y lo expira).
                    Self::io_wait(&mut sh);
                    continue; // io_wait dejó fibras en `ready`; reintenta el pop
                }
                let msg = if !sh.parked.is_empty() {
                    "deadlock: all fibers are blocked waiting on a channel or a task"
                } else {
                    "no runnable fibers"
                };
                let e = runtime_error(line, col, msg);
                sh.outcome = Some(Err(e.clone())); // apaga a los demás workers
                sh.ready.wake_all();
                return Err(e);
            }
            // Otro worker ejecuta y podría desbloquearnos trabajo: espera un poco y reintenta.
            // M254 (ray-sublime IDEAS §88): ANTES de esperar, atiende los plazos vencidos y la E/S
            // ya lista de las fibras aparcadas. Hasta aquí eso solo lo hacía `io_wait`, que exige
            // `running == 0`: una sola fibra ocupada en CPU congelaba los `sleep`/`select_timeout`/
            // `next_event_timeout` y los sockets de TODAS las demás hasta que ella misma cediera
            // (medido: `select_timeout(50)` esperando 1500 ms junto a una fibra ocupada 1,5 s).
            let now = std::time::Instant::now();
            let due = sh.last_io_poll.is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_millis(1));
            if due {
                sh.last_io_poll = Some(now);
                if Self::io_poll_once(&mut sh) {
                    continue; // dejó fibras en `ready`; reintenta el pop
                }
            }
            // ray-daw #480: dos fases. Los primeros ~5 ms de ocio el worker gira cada 50 µs, como
            // siempre: recoge sin coste lo que otro acaba de producir (un ping-pong entre fibras no
            // paga ninguna llamada al sistema por mensaje). Si el ocio dura, se apunta en la cola
            // y DUERME hasta que alguien encole una fibra (`ReadyQueue::push_back` lo despierta)
            // o venza un plazo de 1 ms — la resolución que ya tenían los temporizadores y la E/S de
            // las fibras aparcadas (M254), que nadie más atiende mientras otro worker ejecuta. Antes giraba sin fin: con otro worker dentro de una
            // llamada larga (`process.run` esperando a un hijo) eran 20 000 despertares por
            // segundo y worker, ~40 % de un núcleo en tiempo de sistema.
            idle_spins = idle_spins.saturating_add(1);
            if idle_spins <= 100 {
                drop(sh);
                std::thread::sleep(std::time::Duration::from_micros(SPIN_SLEEP_US));
            } else if cfg!(windows) {
                // En Windows `park_timeout` redondea al tic del sistema (~15 ms) y retrasaría los
                // temporizadores de las fibras aparcadas; `sleep` usa el temporizador de alta
                // resolución. Sin despertar por encolado: 1 ms de espera como mucho.
                drop(sh);
                std::thread::sleep(std::time::Duration::from_millis(1));
            } else {
                sh.ready.wait_for_work();
                drop(sh);
                std::thread::park_timeout(std::time::Duration::from_millis(1));
            }
        }
    }

    // ----- Scheduler de fibras (M12.1 / M12.3) -----

    /// Empaqueta la fibra en ejecución (vaciando los campos de la VM) para aparcarla o descartarla. M12.3:
    /// además de `frames`/`stack`/`is_main`, lleva su `Task` y su pila de scopes.
    /// M38.3b: la fibra en curso ES `cur` → conmutar es un swap (deja una `Fiber` vacía).
    /// IDEAS §131: dentro de un callback de la FFI (`floor != 0`) la fibra NO se puede aparcar —
    /// hay marcos de C en la pila del hilo, y el bucle anidado no puede ceder—: es un error de
    /// ejecución, que desenrolla el callback y relanza la llamada `extern` que lo recibió.
    pub(super) fn take_current_fiber(cur: &mut Fiber) -> Fiber {
        std::mem::take(cur)
    }

    /// La comprobación previa a `take_current_fiber`, aparte: devolver la fibra dentro de un
    /// `Result` obligaba a moverla una vez más en cada cambio de fibra (ver PERFORMANCE).
    #[inline(always)]
    pub(super) fn ensure_parkable(cur: &Fiber) -> Result<(), &'static str> {
        if cur.floor != 0 {
            return Err(crate::ffi::BLOCKING_IN_CALLBACK);
        }
        Ok(())
    }

    /// Un paso de escritura sobre un handle que puede ser TLS (`SocketWrite`/`SocketWriteBytes`).
    /// `None` = la sesión aún negocia y falta que el peer hable: quien llama repone los operandos
    /// y aparca con [`Self::park_tls_handshake`]. La espera (plazos absolutos) vive en la fibra.
    /// En un contexto que no puede aparcar (un callback de la FFI) el handshake se conduce en el
    /// sitio (antes de §535 el texto se dejaba en cola): no es un error fatal.
    /// `known_tls`: quien llama ya comprobó que el handle es TLS (ahorra ese paso por el registro).
    pub(super) fn tls_aware_write(&mut self, handle: i64, bytes: &[u8], known_tls: bool) -> Option<Result<usize, String>> {
        let wait = self.cur.tls_wait.as_deref();
        let step = if known_tls {
            crate::builtins::tls_write_step(handle, bytes, wait)
        } else {
            crate::builtins::socket_write_vm(handle, bytes, wait)
        };
        let outcome = match step {
            Ok(Some(n)) => Ok(n),
            Err(e) => Err(e),
            Ok(None) if Self::ensure_parkable(&self.cur).is_err() => crate::builtins::tls_write_nb(handle, bytes),
            Ok(None) => {
                let wait = self.cur.tls_wait.get_or_insert_with(|| Box::new(crate::builtins::HandshakeWait::start(handle)));
                match wait.expired() {
                    Some(e) => Err(e),
                    None => return None,
                }
            }
        };
        self.cur.tls_wait = None;
        Some(outcome)
    }

    /// Aparca la fibra actual hasta que el socket de `handle` sea legible, para repetir el opcode
    /// de escritura (`operand` es su segundo operando, que se repone en la pila).
    pub(super) fn park_tls_handshake(&mut self, handle: i64, operand: HeapValue, line: usize, col: usize) -> Result<(), RuntimeError> {
        let deadline = self.cur.tls_wait.as_ref().and_then(|w| w.until);
        self.push(HeapValue::Int(handle));
        self.push(operand);
        self.cur.frames.last_mut().unwrap().ip -= 1;
        let fiber = Self::take_current_fiber(&mut self.cur);
        let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
        {
            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
            sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline });
            sh.running -= 1; // aparcada por E/S → worker ocioso
        }
        if !self.poll_next(line, col)? {
            self.stop = true;
        }
        Ok(())
    }

    /// Cesión en `socket_write` (post-M19.4): la escritura llenó el buffer de envío y `remaining` no
    /// cupo. Aparca la fibra actual esperando que `handle` sea **escribible** (el `ip` ya apunta tras el
    /// opcode de escritura; el resultado se empuja al terminar, en `finish_parked_write`).
    /// M38.3b paso 3: método `&mut self`. Aparca la fibra bajo el guard (con `running -= 1`), suelta el
    /// lock y carga la siguiente con `poll_next` (que, en M:N, puede esperar a otro worker).
    pub(super) fn park_write(&mut self, handle: i64, remaining: Vec<u8>, line: usize, col: usize) -> Result<(), RuntimeError> {
        let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
        {
            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(line, col, m))?; Self::take_current_fiber(&mut self.cur) };
            let deadline = crate::builtins::write_deadline(handle);
            sh.io_parked.push(IoParked { fd, fiber, pending_write: Some(PendingWrite { handle, remaining, deadline }), handle, deadline });
            sh.running -= 1; // esta fibra se aparcó → este worker queda ocioso
        }
        if !self.poll_next(line, col)? { self.stop = true; }
        Ok(())
    }

    /// Una fibra aparcada por escritura despertó (su socket es escribible): drena lo que falta. Si lo
    /// completa (o falla), empuja el resultado etiquetado (`["ok",""]`/`["err",msg]`) en su pila y la pone
    /// lista; si aún bloquea, la re-aparca con el resto. (`allocate` no colecta aquí → sin riesgo de GC.)
    pub(super) fn finish_parked_write(shared: &mut Shared, fd: i32, mut fiber: Fiber, mut pw: PendingWrite) {
        let result = match crate::builtins::socket_write_nb(pw.handle, &pw.remaining) {
            Ok(n) if n == pw.remaining.len() => Ok(()),
            Ok(n) => {
                pw.remaining.drain(..n); // descarta lo ya enviado y re-aparca el resto
                let handle = pw.handle;
                let deadline = pw.deadline;
                shared.io_parked.push(IoParked { fd, fiber, pending_write: Some(pw), handle, deadline });
                return;
            }
            Err(e) => Err(e),
        };
        let elems = match result {
            Ok(()) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(String::new().into())],
            Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
        };
        // M38.1b-2: el resultado se aloja en el heap de la fibra que se despierta (no el de la actual).
        let h = fiber.heap.allocate(Obj::Array(elems));
        fiber.stack.push(HeapValue::Obj(h));
        shared.ready.push_back(fiber);
    }

    /// Una fibra terminó **con éxito**. Si es `main` → fin del programa (su valor; semántica Go). Si es una
    /// fibra `spawn` → escribe el resultado en su `Task` (M12.3), despierta a los que la unen y planifica la
    /// siguiente. Devuelve `Some(v)` si el programa termina, `None` si ya cargó otra fibra.
    /// M38.3b paso 3: método `&mut self`. `main` → `Some(v)` (fin del programa). Fibra hija → escribe su
    /// `Task` (Done), despierta a los que la unen (bajo el guard, ANTES de decrementar `running` → cuando
    /// otro worker vea `running`, la fibra despertada ya está en `ready`), suelta el lock y carga la siguiente.
    pub(super) fn on_fiber_done(&mut self, result: HeapValue) -> Result<Option<HeapValue>, RuntimeError> {
        if self.cur.is_main {
            return Ok(Some(result));
        }
        {
            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
            if let Some(task) = self.cur.task.take() {
                // M38.1b-2: el resultado vive en el heap de ESTA fibra (que se descarta al terminar) → se
                // transfiere al heap de la tarea, donde `join` lo recogerá. M98.1: si el slot ya fue
                // consumido (el scope cerró en su camino de fallo con esta hija aún corriendo tras ser
                // cancelada), el handle es stale → el resultado se descarta (semántica de cancelación).
                if let Some(vt) = sh.task_mut(task) {
                    let mut t_heap = std::mem::take(&mut vt.heap);
                    let r2 = transfer_value(&self.cur.heap, &mut t_heap, &result, &mut HashMap::new());
                    let vt = sh.task_mut(task).expect("just seen live");
                    vt.heap = t_heap;
                    vt.state = TaskState::Done(r2);
                    Self::wake_task_waiters(&mut sh, task);
                }
            }
            sh.running -= 1; // esta fibra terminó → este worker queda ocioso
        }
        self.cur.scopes.clear();
        if !self.poll_next(0, 0)? { self.stop = true; }
        Ok(None)
    }

    /// Una fibra hija **falló** (M12.3): guarda el fallo en su `Task` como `Failed`, despierta a los que la
    /// unen (que lo re-lanzarán) y planifica la siguiente. El error solo se pierde si la tarea no la une
    /// nadie ni la posee un `scope`. M38.3b paso 3: método `&mut self` (park bajo guard + `poll_next`).
    /// M97.2: desenrolla el fallo `e` hasta el `try_call` más interno y deja `[msg]` en la pila de
    /// operandos, en vez de tumbar la fibra. El llamador reanuda justo tras el `TryCall` (el `ip`
    /// del marco que lo ejecutó ya apunta después, porque el avance ocurre antes de ejecutar).
    ///
    /// Es el hermano de `fail_current_fiber` para un tramo acotado: misma disciplina con las tareas
    /// huérfanas (un `scope` abierto dentro del cuerpo que falló cancela sus hijas) y mismo trato
    /// del mensaje (viaja SIN traza ni posición; quien lo observe pone la suya).
    pub(super) fn unwind_to_try_marker(&mut self, e: RuntimeError) {
        let m = self
            .cur
            .try_markers
            .pop()
            .expect("the caller checks there is a marker");
        self.unwind_to(m.frames_len, m.scopes_len, m.stack_len);
        let arr = self
            .cur
            .heap
            .allocate(crate::gc::Obj::Array(vec![HeapValue::Str(e.msg.into())]));
        self.push(HeapValue::Obj(arr));
    }

    /// Desenrolla la fibra en curso hasta las alturas dadas (de un marcador de `try_call`, o de la
    /// entrada a un callback de la FFI): descarta marcos, cierra scopes y recorta la pila.
    pub(super) fn unwind_to(&mut self, frames_len: usize, scopes_len: usize, stack_len: usize) {
        // Los marcos del tramo abortado se descartan truncando sus ventanas de locales,
        // como hace `Return` (V12: el register file vuelve a la base del marcador).
        while self.cur.frames.len() > frames_len {
            if let Some(f) = self.cur.frames.pop() {
                self.cur.locals.truncate(f.locals_base); // V12: descarta la ventana del marco
            }
        }
        // Scopes abiertos dentro del cuerpo que falló: sus hijas no pueden quedar huérfanas.
        if self.cur.scopes.len() > scopes_len {
            let orphans: Vec<usize> = self.cur.scopes[scopes_len..]
                .iter()
                .flat_map(|s| s.children.iter().copied())
                .collect();
            // 2e: los procesos del SO de los scopes descartados se matan y cosechan aquí mismo.
            for s in &self.cur.scopes[scopes_len..] {
                for &h in &s.procs { crate::builtins::proc_kill_and_reap(h); }
            }
            self.cur.scopes.truncate(scopes_len);
            if !orphans.is_empty() {
                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                for c in orphans {
                    Self::cancel_task(&mut sh, c);
                }
            }
        }
        self.cur.stack.truncate(stack_len);
    }

    pub(super) fn fail_current_fiber(&mut self, e: RuntimeError) -> Result<(), RuntimeError> {
        {
            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
            if let Some(task) = self.cur.task.take() {
                let msg = e.msg.clone(); // solo el mensaje; el join que lo observe le pone su propia posición
                // M98.1: slot ya consumido (scope cerrado con esta hija cancelada) → fallo descartado.
                if let Some(vt) = sh.task_mut(task) {
                    vt.state = TaskState::Failed(msg);
                }
                Self::wake_task_waiters(&mut sh, task);
                // M12.5: un `ScopeEnd` puede estar aparcado sobre OTRA hija pendiente (aparca sobre la
                // primera que encuentra); si no se le despierta, nunca re-escanea y no ve este fallo →
                // deadlock en vez de propagar. Despertar a TODOS los Join-waiters es seguro: re-ejecutan
                // su opcode (ip rebobinado) y se re-aparcan si su tarea sigue pendiente (despertar
                // espurio, como en select). Solo pasa al fallar una tarea (raro).
                Self::wake_all_join_waiters(&mut sh);
            }
            // M12.5: si esta fibra poseía tareas (scopes activos cuyo cuerpo hizo panic), cancélalas en vez de
            // dejarlas huérfanas. (En `main` el programa aborta, así que esto importa para fibras hijas.)
            let orphans: Vec<usize> = self.cur.scopes.iter().flat_map(|s| s.children.iter().copied()).collect();
            for c in orphans {
                Self::cancel_task(&mut sh, c);
            }
            // 2e: ídem con los procesos del SO de los scopes de la fibra que falló.
            for s in &self.cur.scopes {
                for &h in &s.procs { crate::builtins::proc_kill_and_reap(h); }
            }
            sh.running -= 1; // esta fibra terminó (con fallo) → este worker queda ocioso
        }
        self.cur.frames.clear();
        self.cur.locals.clear(); // V12: el register file muere con los marcos
        self.cur.stack.clear();
        self.cur.scopes.clear();
        if !self.poll_next(e.line, e.col)? { self.stop = true; }
        Ok(())
    }

    /// M17: cuando nadie está listo pero hay fibras esperando E/S de red, espera **readiness real** del SO
    /// (`kqueue`/`epoll`): se bloquea hasta que algún socket esté listo para leer y despierta **solo** las
    /// fibras de esos descriptores. Si la plataforma no tiene poller (`Unsupported`) o la espera se
    /// interrumpe (`Ready` vacío por EINTR), cae al **busy-poll cooperativo** de M15.5 (duerme ~1 ms y
    /// re-encola todas) → siempre hay progreso. Garantiza dejar al menos una fibra en `ready`.
    ///
    /// M56.4 (timeouts): una fibra aparcada puede llevar un `deadline` (`net.set_read_timeout`). El
    /// poller espera como mucho hasta el más próximo; al vencer, se **marca el handle**
    /// (`mark_read_timeout`) y se despierta la fibra: su lectura re-ejecutada consume la marca y
    /// devuelve el error de timeout. Sin deadlines, la espera sigue siendo infinita (idéntico a M17).
    /// Paso 0 de `io_wait` (M254: también lo usa `io_poll_once`): expira los deadlines vencidos y
    /// despierta sus fibras. Una espera de LECTURA (handle >= 0) se marca (su lectura re-ejecutada
    /// devuelve el timeout); un SLEEP (M57.2: fd/handle = -1, sin re-ejecución) simplemente continúa
    /// tras dormir. M116.1: expira también los `select_timeout` vencidos — un select aparcado
    /// (`Waiting::Select`) cuyo deadline (por `on`, el handle del arreglo) ya pasó → marca el timeout
    /// (su opcode re-ejecutado lo consume y devuelve None) y despierta la fibra. El deadline se BORRA
    /// de la fibra aquí (ya no está pendiente); si el opcode re-escaneara y re-aparcara,
    /// pondría uno nuevo — pero al haber vencido devuelve None, no re-aparca.
    /// Devuelve si dejó alguna fibra en `ready`.
    fn expire_deadlines(shared: &mut Shared, now: std::time::Instant) -> bool {
        let mut woke = false;
        let mut i = 0;
        while i < shared.io_parked.len() {
            if shared.io_parked[i].deadline.is_some_and(|d| d <= now) {
                let p = shared.io_parked.remove(i);
                if p.pending_write.is_some() {
                    // raysec #234: una ESCRITURA vencida no se re-ejecuta (su `ip` ya avanzó): se le
                    // empuja el resultado de error, como hace `finish_parked_write` al terminar.
                    let mut fiber = p.fiber;
                    let elems = vec![
                        HeapValue::Str("err".to_string().into()),
                        HeapValue::Str(crate::builtins::WRITE_TIMEOUT_MSG.to_string().into()),
                    ];
                    let h = fiber.heap.allocate(Obj::Array(elems));
                    fiber.stack.push(HeapValue::Obj(h));
                    shared.ready.push_back(fiber);
                    woke = true;
                    continue;
                }
                if p.handle >= 0 && p.fiber.tls_wait.is_none() {
                    crate::builtins::mark_read_timeout(p.handle);
                }
                shared.ready.push_back(p.fiber);
                woke = true;
            } else {
                i += 1;
            }
        }
        let mut i = 0;
        while i < shared.parked.len() {
            let due = matches!(shared.parked[i].waiting, Waiting::Select)
                && shared.parked[i].fiber.select_deadline.is_some_and(|d| d <= now);
            if due {
                let mut p = shared.parked.remove(i);
                p.fiber.select_deadline = None;
                p.fiber.select_timed_out = true;
                shared.ready.push_back(p.fiber);
                woke = true;
            } else {
                i += 1;
            }
        }
        woke
    }

    /// M254: sondeo **no bloqueante** de plazos y E/S, para el worker OCIOSO mientras otro ejecuta
    /// (`poll_next`, rama `running > 0`). Es `io_wait` sin esperar: expira los deadlines vencidos,
    /// pregunta al poller con timeout 0 por los sockets aparcados (y el self-pipe de señales) y
    /// despierta las esperas sin fd cuya fuente ya tiene algo (cola de eventos de UI, watch). Sin
    /// poller (`Unsupported`) cae al mismo respaldo cooperativo de `io_wait` (re-encolar las fibras
    /// con fd, con las guardas de stdin/UI/watch) — el llamador lo acota a ~1 vez por ms, la misma
    /// cadencia del respaldo. Devuelve si dejó alguna fibra en `ready`.
    pub(super) fn io_poll_once(shared: &mut Shared) -> bool {
        let now = std::time::Instant::now();
        let mut woke = Self::expire_deadlines(shared, now);
        if crate::builtins::signals_pending() {
            Self::deliver_signals(shared);
        }
        let mut read_fds: Vec<i32> = shared.io_parked.iter().filter(|p| p.fd >= 0 && p.pending_write.is_none()).map(|p| p.fd).collect();
        if shared.signal_chan.is_some() && shared.signal_fd >= 0 {
            read_fds.push(shared.signal_fd);
        }
        let write_fds: Vec<i32> = shared.io_parked.iter().filter(|p| p.fd >= 0 && p.pending_write.is_some()).map(|p| p.fd).collect();
        if !read_fds.is_empty() || !write_fds.is_empty() {
            match crate::poll::wait(&read_fds, &write_fds, 0) {
                crate::poll::PollResult::Ready(ready) if !ready.is_empty() => {
                    if shared.signal_chan.is_some() && ready.contains(&shared.signal_fd) {
                        Self::deliver_signals(shared);
                    }
                    let mut woken: Vec<IoParked> = Vec::new();
                    let mut i = 0;
                    while i < shared.io_parked.len() {
                        if shared.io_parked[i].fd >= 0 && ready.contains(&shared.io_parked[i].fd) {
                            woken.push(shared.io_parked.remove(i));
                        } else {
                            i += 1;
                        }
                    }
                    woke |= !woken.is_empty();
                    Self::wake_parked(shared, woken);
                }
                crate::poll::PollResult::Ready(_) => {}
                crate::poll::PollResult::Unsupported => {
                    woke |= Self::wake_io_fallback(shared);
                }
            }
        }
        woke |= Self::wake_ready_without_fd(shared);
        woke || !shared.ready.is_empty()
    }

    /// Respaldo cooperativo de M15.5 (sin poller, o EINTR sin deadlines): despierta solo las fibras
    /// CON fd (retry); las durmientes esperan su deadline (las expira `expire_deadlines`). Nota: sin
    /// poller los deadlines de LECTURA no vencen (cada re-aparcado los renueva); macOS/Linux no caen
    /// aquí. Devuelve si despertó a alguna. (M254: compartido por `io_wait` e `io_poll_once`.)
    fn wake_io_fallback(shared: &mut Shared) -> bool {
        let mut woken: Vec<IoParked> = Vec::new();
        let mut i = 0;
        while i < shared.io_parked.len() {
            // E/S con fd (unix sin poller / EINTR) o sin fd (M170, no-unix); los sleeps (handle -1) no.
            // M173 (Windows): stdin (pseudo-handle 0) se despierta SOLO si hay algo que leer —
            // el respaldo puede consultarlo (`stdin_ready(0)` es real ahí). Si se despertara a
            // ciegas, su opcode re-aparcaría con un plazo NUEVO cada 1 ms y `read_timeout` no
            // vencería jamás; aparcada, el paso 0 expira su deadline como corresponde.
            let p = &shared.io_parked[i];
            let is_stdin = p.handle == crate::builtins::STDIN_PSEUDO_HANDLE && p.pending_write.is_none();
            let is_ui = p.handle == crate::builtins::UI_EVENTS_PSEUDO_HANDLE; // M177: ídem para la UI
            // M181: un watch de fs sin fd (Windows) solo despierta con evento en cola.
            let watch_idle = p.fd < 0 && crate::builtins::watch_has_pending(p.handle) == Some(false);
            if (p.fd >= 0 || p.handle >= 0)
                && (!is_stdin || crate::builtins::stdin_ready(0))
                && (!is_ui || crate::builtins::ui_has_event())
                && !watch_idle
            {
                woken.push(shared.io_parked.remove(i));
            } else {
                i += 1;
            }
        }
        if woken.is_empty() {
            return false;
        }
        Self::wake_parked(shared, woken);
        true
    }

    pub(super) fn io_wait(shared: &mut Shared) {
        loop {
            // D1 (hot reload móvil): con una parada pedida no hay nada que esperar — `poll_next`
            // la ve en cuanto volvemos (también aquí en las plataformas sin fd, tras un cuanto).
            if super::stop::requested() {
                return;
            }
            // 0) Expira los deadlines vencidos (E/S con plazo, sleeps y select_timeout) y despierta
            //    sus fibras. Si expiró alguna, ya hay una fibra lista → volver.
            let now = std::time::Instant::now();
            if Self::expire_deadlines(shared, now) {
                return;
            }

            // 1) Espera del poller, acotada por el deadline más próximo (o infinita si no hay).
            //    M116.1: el mínimo incluye los deadlines de los `select_timeout` aparcados.
            let next_deadline = shared
                .io_parked
                .iter()
                .filter_map(|p| p.deadline)
                .chain(shared.parked.iter().filter_map(|p| p.fiber.select_deadline))
                .min();
            let timeout_ms: i32 = match next_deadline {
                // +1: redondeo hacia arriba para no despertar un pelo antes del deadline (y girar).
                Some(d) => d.saturating_duration_since(now).as_millis().min(i32::MAX as u128 - 1) as i32 + 1,
                None => -1,
            };
            // M183 (A1 de RayDesk): las esperas SIN fd que el poller no ve — la cola de eventos de
            // `std/ui` y, en Windows, un `fs.watch` — se acotan a 10 ms y se re-evalúan tras cada
            // vuelta. Antes, con un socket aparcado a la vez (el webserver de la app), WSAPoll
            // esperaba SIN plazo y `ui.next_event()` no volvía jamás (solo el `_timeout` "veía" el
            // evento, al vencer).
            let fdless_wait = shared.io_parked.iter().any(|p| p.fd < 0 && p.handle >= 0);
            let timeout_ms = if fdless_wait && (timeout_ms < 0 || timeout_ms > 10) { 10 } else { timeout_ms };
            // Cada fibra espera **lectura** (pending_write None) o **escritura** (Some) de su
            // socket. Las durmientes (fd < 0) no entran al poller: solo cuenta su deadline.
            let mut read_fds: Vec<i32> = shared.io_parked.iter().filter(|p| p.fd >= 0 && p.pending_write.is_none()).map(|p| p.fd).collect();
            // M88.1: el self-pipe de señales siempre en el conjunto de lectura (M168: en Windows no
            // hay fd — `signal_fd < 0` — y la fuente se sondea por bandera, abajo).
            if shared.signal_chan.is_some() && shared.signal_fd >= 0 {
                read_fds.push(shared.signal_fd);
            }
            // D1: el self-pipe de parada, siempre (con él, la espera "solo durmientes" también pasa
            // por el poller con plazo — que lo honra al haber un fd — y despierta en cuanto se pide).
            let stop_fd = super::stop::fd();
            if stop_fd >= 0 {
                read_fds.push(stop_fd);
            }
            let write_fds: Vec<i32> = shared.io_parked.iter().filter(|p| p.fd >= 0 && p.pending_write.is_some()).map(|p| p.fd).collect();
            // Solo durmientes (sin fds): el poller con listas vacías retorna al instante (no honra
            // el timeout) → duerme el hilo hasta el deadline más próximo y expira en la vuelta.
            // (Un solo worker llega aquí — `running == 0` — así que dormir el hilo es correcto.)
            if read_fds.is_empty() && write_fds.is_empty() {
                // (Desde M174 Windows tiene poller — WSAPoll — y `raw_fd` devuelve el SOCKET: este brazo
                // queda para plataformas sin poller y para un SOCKET que no quepa en i32.)
                // M170 (Windows, docs/windows.md 3.6): E/S aparcada SIN fd — `raw_fd` es `None` en
                // no-unix, así que accept/read/write llegan aquí con `fd = -1` pero `handle >= 0`, y
                // este brazo las tomaba por DURMIENTES: sin deadline, `sleep(0)` y a girar para
                // siempre (P2 del censo: el par local imprimía el puerto y no despertaba jamás). Sin
                // poller, la única espera posible es el busy-poll cooperativo de M15.5: 1 ms y reintento.
                let io_without_fd = shared.io_parked.iter().any(|p| p.fd < 0 && p.handle >= 0);
                if io_without_fd {
                    crate::builtins::sleep_millis(1);
                    let mut woken: Vec<IoParked> = Vec::new();
                    let mut i = 0;
                    while i < shared.io_parked.len() {
                        let p = &shared.io_parked[i];
                        // M177: la espera de eventos de UI (pseudo-handle) se despierta SOLO con un
                        // evento en cola; a ciegas, `next_event_timeout` renovaba su plazo cada 1 ms.
                        let is_ui = p.handle == crate::builtins::UI_EVENTS_PSEUDO_HANDLE;
                        // M181: ídem para un watch de fs sin fd (Windows): solo con evento en cola.
                        let watch_idle = crate::builtins::watch_has_pending(p.handle) == Some(false);
                        if p.fd < 0 && p.handle >= 0 && (!is_ui || crate::builtins::ui_has_event()) && !watch_idle {
                            woken.push(shared.io_parked.remove(i));
                        } else {
                            i += 1;
                        }
                    }
                    Self::wake_parked(shared, woken);
                    return;
                }
                // M168 (Windows): la fuente de señales no tiene fd (handler de consola + bandera):
                // dormir a cuantos de 10 ms, entregar lo pendiente y salir si despertó a alguien.
                if shared.signal_chan.is_some() && shared.signal_fd < 0 {
                    let quantum = if timeout_ms < 0 { 10 } else { timeout_ms.clamp(0, 10) };
                    crate::builtins::sleep_millis(quantum as i64);
                    if crate::builtins::signals_pending() {
                        Self::deliver_signals(shared);
                        if !shared.ready.is_empty() {
                            return;
                        }
                    }
                    continue;
                }
                crate::builtins::sleep_millis(timeout_ms.max(0) as i64);
                continue;
            }
            // (con solo el fd de señales y sin deadlines, el poller espera indefinido: correcto —
            // el programa está aparcado esperando al exterior.)
            if let crate::poll::PollResult::Ready(ready) = crate::poll::wait(&read_fds, &write_fds, timeout_ms) {
                if !ready.is_empty() {
                    // M88.1: ¿despertó el self-pipe de señales? Drénalo y entrega al canal
                    // (readya receptores); el pipe no está en io_parked, así que no entra
                    // al barrido de abajo.
                    if shared.signal_chan.is_some() && ready.contains(&shared.signal_fd) {
                        Self::deliver_signals(shared);
                    }
                    // D1: despertó el self-pipe de parada → drénalo y vuelve; `poll_next` decide.
                    if stop_fd >= 0 && ready.contains(&stop_fd) {
                        super::stop::drain();
                        return;
                    }
                    // Saca las fibras cuyo socket quedó listo; las demás siguen aparcadas.
                    let mut woken: Vec<IoParked> = Vec::new();
                    let mut i = 0;
                    while i < shared.io_parked.len() {
                        if shared.io_parked[i].fd >= 0 && ready.contains(&shared.io_parked[i].fd) {
                            woken.push(shared.io_parked.remove(i));
                        } else {
                            i += 1;
                        }
                    }
                    Self::wake_parked(shared, woken);
                    return;
                }
                // Despertar vacío CON deadlines pendientes: fue el timeout del poller (o EINTR) →
                // la próxima vuelta del bucle expira los vencidos. Sin deadlines: EINTR → respaldo.
                if timeout_ms >= 0 {
                    // M183: ¿alguna espera sin fd ya tiene su evento? Despiértala (ver arriba).
                    if fdless_wait && Self::wake_ready_without_fd(shared) {
                        return;
                    }
                    continue;
                }
            }
            // Respaldo (sin poller, o EINTR sin deadlines): busy-poll cooperativo de M15.5 (ver
            // `wake_io_fallback`): duerme 1 ms y re-encola las fibras con fd. Si no despertó a
            // nadie (todo stdin/UI/watch sin datos), la vuelta siguiente expira plazos y reintenta.
            crate::builtins::sleep_millis(1);
            Self::wake_io_fallback(shared);
            return; // (aunque no despertara a nadie: `poll_next` reevalúa apagado/señales y vuelve)
        }
    }

    /// Pone listas las fibras despertadas: las de lectura re-ejecutan su opcode (re-pushearon su handle);
    /// las de escritura terminan lo que faltaba (`finish_parked_write`).
    /// M183: despierta las fibras aparcadas SIN fd cuya fuente ya tiene algo — la cola de eventos
    /// de UI (`ui_has_event`) o un watch de fs sin fd (`watch_has_pending`). Devuelve si despertó
    /// a alguna. Lo llama el bucle del poller tras un plazo vencido (las fuentes sin fd no lo
    /// despiertan solas).
    fn wake_ready_without_fd(shared: &mut Shared) -> bool {
        let mut woken: Vec<IoParked> = Vec::new();
        let mut i = 0;
        while i < shared.io_parked.len() {
            let p = &shared.io_parked[i];
            // raystat #222: también la tubería de un proceso hijo (Windows: sin fd, fuera del
            // poller) con datos o cerrada — con un socket aparcado a la vez, `mcp.connect` no
            // recibía nunca la respuesta del hijo.
            let ready = p.fd < 0
                && p.handle >= 0
                && ((p.handle == crate::builtins::UI_EVENTS_PSEUDO_HANDLE && crate::builtins::ui_has_event())
                    || crate::builtins::watch_has_pending(p.handle) == Some(true)
                    || crate::builtins::pipe_has_pending(p.handle) == Some(true)
                    // ray-daw #441: otra fibra cerró el handle (Windows: un pipe sin fd). Sin
                    // esto la lectura aparcada no despertaba nunca; ahora reintenta y recibe
                    // `invalid handle`.
                    || (cfg!(windows) && p.handle != crate::builtins::UI_EVENTS_PSEUDO_HANDLE && !crate::builtins::handle_is_open(p.handle)));
            if ready {
                woken.push(shared.io_parked.remove(i));
            } else {
                i += 1;
            }
        }
        if woken.is_empty() {
            return false;
        }
        Self::wake_parked(shared, woken);
        true
    }

    pub(super) fn wake_parked(shared: &mut Shared, woken: Vec<IoParked>) {
        for p in woken {
            match p.pending_write {
                None => shared.ready.push_back(p.fiber),
                Some(pw) => Self::finish_parked_write(shared, p.fd, p.fiber, pw),
            }
        }
    }

    /// Despierta a todas las fibras aparcadas en `join` sobre `task` (M12.3): al re-ejecutar su `Join`/
    /// `ScopeEnd` verán la tarea ya terminada (Done/Failed). No empuja nada (el opcode rebobinó su `ip`).
    pub(super) fn wake_task_waiters(shared: &mut Shared, task: Handle) {
        let mut i = 0;
        while i < shared.parked.len() {
            if shared.parked[i].on == task && matches!(shared.parked[i].waiting, Waiting::Join) {
                let parked = shared.parked.remove(i);
                shared.ready.push_back(parked.fiber);
            } else {
                i += 1;
            }
        }
    }

    /// Despierta a TODAS las fibras aparcadas en `join`/`ScopeEnd`, sobre cualquier tarea (M12.5): se usa
    /// al FALLAR una tarea, porque un `ScopeEnd` aparcado sobre una hermana pendiente también debe
    /// observar el fallo (re-escanea al re-ejecutarse; las que no les toque se re-aparcan).
    pub(super) fn wake_all_join_waiters(shared: &mut Shared) {
        let mut i = 0;
        while i < shared.parked.len() {
            if matches!(shared.parked[i].waiting, Waiting::Join) {
                let parked = shared.parked.remove(i);
                shared.ready.push_back(parked.fiber);
            } else {
                i += 1;
            }
        }
    }

    /// Despierta a los `select` aparcados cuyo arreglo de canales contiene `chan`, porque acaba de pasar a
    /// estar listo para recibir (M12.4). Re-ejecutarán el `select` y verán el canal listo (o, si otro lo
    /// consumió antes, se volverán a bloquear). No empuja nada (el opcode rebobinó su `ip`).
    pub(super) fn wake_select_waiters(shared: &mut Shared, chan: usize) {
        let mut i = 0;
        while i < shared.parked.len() {
            let on = shared.parked[i].on;
            let is_select = matches!(shared.parked[i].waiting, Waiting::Select);
            // M38.1b-2: el `on` de un Select es el handle del arreglo de canales, que vive en el heap de LA
            // FIBRA APARCADA (no en el de la fibra actual que dispara el wake). Sus elementos son
            // `HeapValue::Channel(id)`.
            let contains = is_select && match shared.parked[i].fiber.heap.get(on) {
                Obj::Array(elems) => elems.iter().any(|v| matches!(v, HeapValue::Channel(id) if *id == chan)),
                _ => false,
            };
            if contains {
                let parked = shared.parked.remove(i);
                shared.ready.push_back(parked.fiber);
            } else {
                i += 1;
            }
        }
    }

    /// Cancela una tarea **pendiente** (M12.5, structured concurrency): la marca `Failed`, **saca** su fibra
    /// de `ready`/`parked` (no se reanudará nunca; sus marcos/locales los reclama el GC) y cancela
    /// **recursivamente** los hijos de los scopes de esa fibra (cancelación transitiva: una hermana
    /// cancelada que era dueña de un scope no deja nietos huérfanos). Si la tarea ya terminó, no hace nada.
    /// Es trivial porque el scheduler es cooperativo M:1: una fibra solo corre en los puntos de yield, así
    /// que "cancelar" = "retirar de las colas". No es preemptiva: no interrumpe código que corra sin ceder.
    pub(super) fn cancel_task(shared: &mut Shared, task: usize) {
        match shared.task_mut(task).map(|vt| &mut vt.state) {
            Some(estado @ TaskState::Pending) => {
                *estado = TaskState::Failed("task cancelled (a sibling failed)".to_string());
            }
            _ => return, // ya terminó (Done/Failed) o fue consumida (M98.1) → nada que cancelar
        }
        // Un joiner de la tarea cancelada (aparcado en `join` sobre ella) debe despertar y observar el
        // `Failed` — si es hija del mismo scope ya la retira el bucle de cancelación, pero un joiner
        // externo (handle cruzado por canal) quedaría aparcado para siempre.
        Self::wake_task_waiters(shared, task);
        let mut grandchildren: Vec<usize> = Vec::new();
        if let Some(pos) = shared.ready.iter().position(|f| f.task == Some(task)) {
            let f = shared.ready.remove(pos).unwrap();
            for s in &f.scopes {
                grandchildren.extend(s.children.iter().copied());
                // 2e: la fibra muere sin ejecutar nada más → sus procesos del SO no pueden quedar
                // vivos sin dueño (el registro es hoja: el lock de Shared nunca reentra por aquí).
                for &h in &s.procs { crate::builtins::proc_kill_and_reap(h); }
            }
        } else if let Some(pos) = shared.parked.iter().position(|p| p.fiber.task == Some(task)) {
            let p = shared.parked.remove(pos);
            for s in &p.fiber.scopes {
                grandchildren.extend(s.children.iter().copied());
                for &h in &s.procs { crate::builtins::proc_kill_and_reap(h); }
            }
        } else if let Some(pos) = shared.io_parked.iter().position(|p| p.fiber.task == Some(task)) {
            // M15.5: la fibra cancelada podría estar esperando E/S de red.
            let p = shared.io_parked.remove(pos);
            for s in &p.fiber.scopes {
                grandchildren.extend(s.children.iter().copied());
                for &h in &s.procs { crate::builtins::proc_kill_and_reap(h); }
            }
        }
        for g in grandchildren {
            Self::cancel_task(shared, g);
        }
    }

    /// Despierta una fibra bloqueada en `recv`: le deja `values` (envuelto en el `[T]` que devuelve el
    /// primitivo `__recv`) en su pila de operandos y la encola como lista. `[v]` la entrega un `send`; `[]`
    /// (vacío → `None`) la entrega un `close`.
    /// M88.1: despierta un receptor con un valor PRIMITIVO (una señal, int inline) — no
    /// hay fibra emisora de la que transferir heap; el `[T]` se aloja directo en el
    /// heap del receptor.
    pub(super) fn wake_recv_primitive(shared: &mut Shared, mut fiber: Fiber, v: HeapValue) {
        let arr = fiber.heap.allocate(Obj::Array(vec![v]));
        fiber.stack.push(HeapValue::Obj(arr));
        shared.ready.push_back(fiber);
    }

    /// M88.1: drena el self-pipe y entrega cada señal al canal de `signals()`: receptor
    /// bloqueado → directo (FIFO); si no, a la cola (+ despierta a los `select` que lo
    /// esperan). Se llama en cada conmutación de fibra (bandera atómica barata) y desde
    /// `io_wait` cuando el fd del pipe despierta al poller.
    pub(super) fn deliver_signals(shared: &mut Shared) {
        let Some(chan) = shared.signal_chan else { return };
        let fd = shared.signal_fd;
        while let Some(sign) = crate::builtins::signals_read_one(fd) {
            let v = HeapValue::Int(sign as i64);
            if let Some(pos) = shared
                .parked
                .iter()
                .position(|p| p.on == chan && matches!(p.waiting, Waiting::Recv))
            {
                let parked = shared.parked.remove(pos);
                Self::wake_recv_primitive(shared, parked.fiber, v);
            } else if let Some(ch) = shared.chan_mut(chan) {
                // M98.3: acceso tolerante (el canal de señales nunca se cierra → siempre vivo).
                ch.queue.push_back(v);
                Self::wake_select_waiters(shared, chan);
            }
        }
    }

    /// Entrega las señales pendientes ANTES de mirar un canal sin aparcar (`try_recv`, `select`,
    /// `select_timeout`). Sin esto solo se entregaban al conmutar de fibra o en `io_wait`: un bucle
    /// cuya única espera es una llamada FFI no conmuta nunca y `try_recv(signals())` daba `Empty`
    /// para siempre (rayserial #392). Sin `signals()` instalado cuesta una comparación.
    pub(super) fn deliver_pending_signals(shared: &mut Shared) {
        if shared.signal_chan.is_some() && crate::builtins::signals_pending() {
            Self::deliver_signals(shared);
        }
    }

    pub(super) fn wake_recv(cur: &Fiber, shared: &mut Shared, mut fiber: Fiber, values: Vec<HeapValue>) {
        // M38.1b-2: los `values` vienen del heap de la fibra ACTUAL (el emisor en un rendezvous); se
        // transfieren al heap de la fibra que se despierta (el receptor) antes de alojar el `[T]` ahí.
        let mut remap = HashMap::new();
        let mut vals2 = Vec::with_capacity(values.len());
        for v in &values {
            vals2.push(transfer_value(&cur.heap, &mut fiber.heap, v, &mut remap));
        }
        let arr = fiber.heap.allocate(Obj::Array(vals2));
        fiber.stack.push(HeapValue::Obj(arr));
        shared.ready.push_back(fiber);
    }

    /// Despierta una fibra bloqueada en `send` (M12.2): su `send` ya quedó atrás (el `ip` apunta tras el
    /// ChanSend), así que solo le deja **unit** (el resultado de `send`) en la pila y la encola.
    pub(super) fn wake_sender(shared: &mut Shared, mut fiber: Fiber) {
        fiber.stack.push(HeapValue::Unit);
        shared.ready.push_back(fiber);
    }

    /// Tras un `recv` que liberó un hueco: si hay un **emisor bloqueado** en `chan` (cola llena, M12.2),
    /// mete su valor pendiente en la cola (ahora hay sitio) y lo despierta. FIFO → el primero que se
    /// bloqueó despierta antes.
    pub(super) fn wake_blocked_sender(shared: &mut Shared, chan: usize) {
        if let Some(pos) = shared.parked.iter().position(
            |p| p.on == chan && matches!(p.waiting, Waiting::Send(_)))
        {
            let parked = shared.parked.remove(pos);
            let sv = match parked.waiting {
                Waiting::Send(sv) => sv,
                _ => unreachable!(),
            };
            // M38.1b-2: el valor del emisor (heap de su fibra) entra a la cola → al heap del canal.
            // M98.3: solo hay emisores bloqueados en canales VIVOS y abiertos (M190: `close` los
            // desaparca con error antes de liberar; un canal liberado estaba cerrado) → nunca stale.
            let ch = shared.chan_mut(chan).expect("blocked senders imply a live open channel");
            let mut ch_heap = std::mem::take(&mut ch.heap);
            let sv2 = transfer_value(&parked.fiber.heap, &mut ch_heap, &sv, &mut HashMap::new());
            let ch = shared.chan_mut(chan).expect("blocked senders imply a live open channel");
            ch.heap = ch_heap;
            ch.queue.push_back(sv2);
            Self::wake_sender(shared, parked.fiber);
        }
    }
}
