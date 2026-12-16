//! La máquina virtual (VM) de raylang (M2, con GC en M4.3).
//!
//! Ejecuta bytecode sobre una **pila de operandos** y una **pila de marcos de
//! llamada** explícita (no la pila de Rust). Reificar los marcos así es lo que
//! mantiene abierta la puerta a la concurrencia (ver IDEAS.md §1) y, ahora, lo que
//! hace **enumerables las raíces** del recolector de basura.
//!
//! ## Memoria (M4.3)
//!
//! Los datos compuestos (arreglos, structs, closures y celdas) viven en un **heap
//! propio** (`gc::Heap`) y se referencian por *handle*. Un recolector
//! **mark-and-sweep** los libera —incluidos los ciclos, que el `Rc` del intérprete
//! no puede—. El intérprete se queda con `Rc` y hace de oráculo.
//!
//! El GC se dispara solo en **puntos seguros**: al inicio del bucle de
//! instrucciones, cuando todos los valores vivos están en la pila o los marcos (no
//! hay temporales a medio ensamblar en variables de Rust). Así marcar desde la pila
//! y los marcos es correcto sin más cuidado.

use std::cell::RefCell;
use std::rc::Rc;

use crate::bytecode::{CastTarget, Chunk, CmpOp, CompiledEnum, CompiledFn, CompiledProgram, OpCode, UpvalueSource};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::gc::{Handle, Heap, HeapValue, Obj, TaskState, VmChannel, VmClosure, VmEnum, VmStruct, VmTask};
use crate::runtime::{EnumInstance, MapKey, RuntimeError, StructInstance, Value};

mod values;
mod transfer;
mod sched;
pub mod stop;
use values::*;
use transfer::*;
use sched::*;

/// Límite de marcos para detectar recursión infinita en vez de colgarse. Es el
/// **mismo** que el del intérprete (`runtime::MAX_CALL_DEPTH`, M13.3a) para que
/// ambos motores coincidan en la frontera: un programa que recurre justo al límite
/// da el mismo veredicto en los dos.
/// M217: el límite de marcos, configurable con `RAYLANG_MAX_DEPTH` (ver `runtime::max_call_depth`).
fn max_frames() -> usize {
    crate::runtime::max_call_depth()
}

/// M38.3b paso 3: cuando un worker no encuentra fibra lista pero otro sigue ejecutando (`running > 0`),
/// espera con un *busy-poll* de baja frecuencia (en vez de una `Condvar`, que exigiría pasar el guard del
/// `Mutex` por valor y es más propensa a *lost-wakeups*). Este es el intervalo entre reintentos: corto para
/// baja latencia al despertar, pero no cero para no quemar un núcleo. Sólo se alcanza cuando un worker está
/// ocioso con trabajo pendiente en otro hilo (raro en cargas bien paralelizadas). Con N=1 nunca se usa.
const SPIN_SLEEP_US: u64 = 50;

/// M38.4: bandera global de **modo determinista** (`--deterministic`). La fija la CLI (proceso-local, como
/// `set_program_args`) antes de ejecutar; fuerza el scheduler **M:1 reproducible** (un hilo, orden FIFO) para
/// tests y para el oráculo, aunque el default sea multicore. `Relaxed` basta: se escribe una vez al arranque,
/// antes de lanzar hilos worker.
static FORCE_DETERMINISTIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// M38.4: activa/desactiva el modo determinista (`--deterministic`). La CLI la llama al parsear el flag.
pub fn set_deterministic(v: bool) {
    FORCE_DETERMINISTIC.store(v, std::sync::atomic::Ordering::Relaxed);
}

thread_local! {
    /// M365: índice del worker de la VM que corre en este hilo (0 en single-thread).
    static VM_WORKER: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}
/// M365: workers lanzados por `run` (1 en single-thread).
static VM_WORKER_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// M38.4: nº de hilos worker del scheduler M:N. **El multicore es el default** (§46.4); lo determinista es
/// opt-in. Reglas, en orden:
/// 1. `--deterministic` (o el default de los tests) → **1** (M:1 reproducible; el oráculo/M12 lo exige).
/// 2. `RAYLANG_THREADS=N` explícito → **N** (override; `=1` = forzar determinista).
/// 3. El programa **no usa `spawn`** → **1**: sólo existe la fibra `main`, el multicore no aporta nada y
///    evitamos el coste de lanzar hilos (la inmensa mayoría de programas, incluidos todos los del oráculo).
/// 4. Concurrente y sin override → **`available_parallelism()`** (multicore por defecto).
///
/// El resultado se clampa al rango 1..=256.
fn num_workers(program: &CompiledProgram) -> usize {
    // M44a: en `wasm32` (el playground web) no hay hilos del SO → siempre 1 (nunca se invoca `thread::
    // scope`). `available_parallelism()` ya daría `Err`→1 allí, pero lo forzamos por robustez.
    #[cfg(target_arch = "wasm32")]
    {
        let _ = program;
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if FORCE_DETERMINISTIC.load(std::sync::atomic::Ordering::Relaxed) {
            return 1;
        }
        if let Ok(s) = std::env::var("RAYLANG_THREADS") {
            return s.trim().parse::<usize>().unwrap_or(1).clamp(1, 256);
        }
        if !program_uses_spawn(program) {
            return 1;
        }
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 256)
    }
}

/// M38.4: ¿el programa contiene el opcode `Spawn`? Si no, sólo hay la fibra `main` → el scheduler M:N no
/// aporta nada y `num_workers` devuelve 1 (sin lanzar hilos). Un escaneo único y barato del bytecode.
/// M44a: solo lo usa la rama no-wasm de `num_workers` (en wasm siempre es 1).
#[cfg(not(target_arch = "wasm32"))]
fn program_uses_spawn(program: &CompiledProgram) -> bool {
    program.functions.iter().any(|f| f.chunk.code.iter().any(|op| matches!(op, OpCode::Spawn | OpCode::SpawnDiscard | OpCode::SpawnIsolated | OpCode::SpawnLocal)))
}

/// M38.3b paso 3: una referencia al programa compilado **compartible entre hilos worker**. `CompiledProgram`
/// contiene `Value` (las constantes del chunk) que usa `Rc` → es `!Send`/`!Sync` **por tipo**. Pero durante
/// la ejecución el programa es **inmutable** y sus constantes se leen por la tabla `CompiledFn::consts`
/// (M233: `HeapValue` ya convertidos — los strings son `Arc<str>`, cuyo refcount SÍ es atómico) o por
/// `const_int`, que solo lee un escalar; nunca se clona ni dropea un `Rc` de `Value` desde un worker →
/// compartir esta referencia inmutable entre hilos es sano. El wrapper lo
/// afirma con `unsafe impl`; sólo cruza el borde del `thread::spawn` (dentro del worker se usa como `&`).
/// M330 D1: saltos hacia atrás entre consultas de la parada cooperativa (ver `Vm::backedges`).
const STOP_CHECK_BACKEDGES: u32 = 4096;

/// Llamadas que el núcleo caliente (`Vm::run_hot`) encadena antes de volver a la cabecera del
/// bucle general, que es donde se ve la parada pedida por otro worker.
const HOT_CALL_BUDGET: u32 = 4096;

#[derive(Clone, Copy)]
struct ProgRef<'a>(&'a CompiledProgram);
// SAFETY: el programa es inmutable durante la ejecución y sus constantes sólo se leen (sin tocar refcounts
// de `Rc`), luego el `!Sync` de `Value` no puede provocar carreras. Ver la doc de `ProgRef`.
unsafe impl Send for ProgRef<'_> {}
unsafe impl Sync for ProgRef<'_> {}

/// Ejecuta un programa compilado (empezando por `main`) y devuelve su resultado.
pub fn run_program(program: &CompiledProgram) -> Result<Value, RuntimeError> {
    stop::ensure();
    stop::clear(); // una parada pedida ANTES de arrancar no es para este programa
    let mut vm = Vm::new(program);
    let result = vm.run();
    profile::report_if_enabled(); // M240 (también tras un error en tiempo de ejecución)
    let result = result?;
    vm.print_gc_stats_if_requested(); // M37.1
    Ok(to_value(&vm.cur.heap, &program.structs, &program.enums, &result))
}

/// Como [`run_program`], pero con **límites de recursos** para embeber raylang confinado (un bucle
/// infinito o una entrada maliciosa no cuelgan ni agotan la memoria del anfitrión):
/// - `fuel` (M42.1): presupuesto de **instrucciones**; al superarlo, aborta en vez de correr sin fin.
/// - `heap_cap` (M42.2): tope de **objetos vivos**; al rebasarlo (tras un GC), aborta.
///
/// `None` en ambos = sin límite (idéntico a `run_program`).
pub fn run_program_with_limit(
    program: &CompiledProgram,
    fuel: Option<u64>,
    heap_cap: Option<usize>,
) -> Result<Value, RuntimeError> {
    stop::ensure();
    stop::clear();
    let mut vm = Vm::new(program);
    if let Some(f) = fuel {
        vm.fuel = f;
    }
    if let Some(n) = heap_cap {
        vm.cur.heap.set_max_live(n);
    }
    let result = vm.run();
    profile::report_if_enabled(); // M240
    let result = result?;
    vm.print_gc_stats_if_requested(); // M37.1
    Ok(to_value(&vm.cur.heap, &program.structs, &program.enums, &result))
}

/// Ejecuta un `Chunk` suelto (una expresión compilada). Lo envuelve como una
/// función sin parámetros ni locales. Se usa en los tests de expresiones.
pub fn run(chunk: &Chunk) -> Result<Value, RuntimeError> {
    let program = CompiledProgram {
        functions: vec![CompiledFn {
            name: "<expr>".to_string(),
            arity: 0,
            num_locals: 0,
            captured: Vec::new(),
            has_captured: false,
            upvalues: Vec::new(),
            consts: CompiledFn::consts_of(chunk),
            chunk: chunk.clone(),
        }],
        structs: Vec::new(),
        enums: Vec::new(),
        main: 0,
        shared_consts: Vec::new(),
        externs: Vec::new(),
        field_names: Vec::new(),
        field_same: Vec::new(),
        field_pos: Vec::new(),
    };
    run_program(&program)
}

/// El conjunto caliente del núcleo (`Vm::run_hot`): las instrucciones que mueven valores entre
/// locales y pila, la aritmética y las guardas. Ninguna reserva en el heap del GC, llama ni
/// conmuta de fibra.
#[inline(always)]
fn is_hot(i: &OpCode) -> bool {
    matches!(i, OpCode::Constant(_) | OpCode::True | OpCode::False | OpCode::Unit | OpCode::Pop
        | OpCode::GetLocal(_) | OpCode::GetLocalLocal(..) | OpCode::GetLocalConst(..) | OpCode::SetLocal(_)
        | OpCode::InitLocal(_) | OpCode::CopyLocal(..)
        | OpCode::Add | OpCode::Sub | OpCode::Mul | OpCode::Div | OpCode::Rem
        | OpCode::Arith(..) | OpCode::ArithSet(..) | OpCode::ArithStack(..)
        | OpCode::AddLocalConst(..) | OpCode::SubLocalConst(..) | OpCode::IncLocalConst(..) | OpCode::IncJump(..)
        | OpCode::Jump(_) | OpCode::JumpIfFalse(_) | OpCode::CmpJump(..) | OpCode::CmpJumpSrc(..)
        | OpCode::GetLocalConstCmpJump(..) | OpCode::LocalLocalCmpJump(..)
        | OpCode::Call(..) | OpCode::Return | OpCode::ReturnLocal(_)
        | OpCode::LocalTagJump(..) | OpCode::LocalField(..) | OpCode::EnumFieldToLocal(..) | OpCode::GetEnumField(_)
        | OpCode::IndexLL(..) | OpCode::IndexLocal(_) | OpCode::Index | OpCode::MakeStruct(_) | OpCode::MakeEnum(..))
}

/// Copia de un valor para el núcleo caliente: los escalares frecuentes, sin pasar por el
/// `clone` general (que despacha por tabla sobre la etiqueta).
#[inline(always)]
fn hot_dup(v: &HeapValue) -> HeapValue {
    match v {
        HeapValue::Int(n) => HeapValue::Int(*n),
        HeapValue::Float(x) => HeapValue::Float(*x),
        HeapValue::Bool(b) => HeapValue::Bool(*b),
        HeapValue::Obj(h) => HeapValue::Obj(*h),
        other => other.clone(),
    }
}

/// El elemento `i` de un arreglo para el núcleo caliente: `None` si no es un arreglo o el
/// índice cae fuera (el camino general arma el error, e indexa strings y bytes).
#[inline(always)]
fn hot_element(obj: &Obj, i: i64) -> Option<HeapValue> {
    let i = usize::try_from(i).ok()?;
    match obj {
        Obj::IntArray(v) => v.get(i).map(|n| HeapValue::Int(*n)),
        Obj::FloatArray(v) => v.get(i).map(|x| HeapValue::Float(*x)),
        Obj::Array(v) => v.get(i).cloned(),
        _ => None,
    }
}

/// El caso común de una comparación: dos `int` o dos `float` (IEEE, como el camino general).
#[inline(always)]
fn cmp_fast(op: CmpOp, l: &HeapValue, r: &HeapValue) -> Option<bool> {
    macro_rules! cmp {
        ($a:expr, $b:expr) => {
            match op {
                CmpOp::Less => $a < $b,
                CmpOp::LessEqual => $a <= $b,
                CmpOp::Greater => $a > $b,
                CmpOp::GreaterEqual => $a >= $b,
                CmpOp::Equal => $a == $b,
                CmpOp::NotEqual => $a != $b,
            }
        };
    }
    match (l, r) {
        (HeapValue::Int(a), HeapValue::Int(b)) => Some(cmp!(a, b)),
        (HeapValue::Float(a), HeapValue::Float(b)) => Some(cmp!(a, b)),
        _ => None,
    }
}

/// El opcode genérico de un comparador fundido (para `apply_binary`).
fn cmp_generic(op: CmpOp) -> OpCode {
    match op {
        CmpOp::Less => OpCode::Less,
        CmpOp::LessEqual => OpCode::LessEqual,
        CmpOp::Greater => OpCode::Greater,
        CmpOp::GreaterEqual => OpCode::GreaterEqual,
        CmpOp::Equal => OpCode::Equal,
        CmpOp::NotEqual => OpCode::NotEqual,
    }
}

/// M454: el caso común de una `Arith*` sobre operandos prestados — dos `int` o dos `float`.
/// `None` = no es ese caso; `Some(Err(()))` = es de enteros pero desborda o divide por cero (el
/// camino lento arma el error con su posición).
#[inline(always)]
fn arith_fast(op: crate::bytecode::ArithOp, l: &HeapValue, r: &HeapValue) -> Option<Result<HeapValue, ()>> {
    use crate::bytecode::ArithOp;
    match (l, r) {
        (HeapValue::Int(a), HeapValue::Int(b)) => {
            let (a, b) = (*a, *b);
            let v = match op {
                ArithOp::Add => a.checked_add(b),
                ArithOp::Sub => a.checked_sub(b),
                ArithOp::Mul => a.checked_mul(b),
                ArithOp::Div => a.checked_div(b),
                ArithOp::Rem => a.checked_rem(b),
            };
            Some(v.map(HeapValue::Int).ok_or(()))
        }
        (HeapValue::Float(a), HeapValue::Float(b)) => {
            let (a, b) = (*a, *b);
            Some(Ok(HeapValue::Float(match op {
                ArithOp::Add => a + b,
                ArithOp::Sub => a - b,
                ArithOp::Mul => a * b,
                ArithOp::Div => a / b,
                ArithOp::Rem => a % b,
            })))
        }
        _ => None,
    }
}

/// Un slot local. Normalmente guarda el valor directamente (`Plain`); si la variable
/// es capturada por una closure, vive **boxeada** en una celda del heap (`Boxed`),
/// referenciada por handle, para que la closure y el dueño la compartan (M4.2/M4.3).
enum Local {
    Plain(HeapValue),
    Boxed(Handle),
}

struct CallFrame {
    function: usize,
    ip: usize,
    /// V12: base de la ventana de locales de este marco dentro del register file de la fibra
    /// (`Fiber.locals`). Los slots del marco son `locals[base .. base + num_locals]`.
    locals_base: usize,
    /// Upvalues de la closure en ejecución (handles a celdas); vacío si no lo es.
    upvalues: Vec<Handle>,
    /// Profundidad de la pila de operandos de la fibra al entrar (tras sacar los argumentos).
    /// `Return` trunca a esta base: un `Return` emitido por `?` en mitad de una expresión deja
    /// operandos pendientes por encima, y sin truncar corrompen la pila del llamador (M64.1).
    stack_base: usize,
}

struct Vm<'a> {
    program: &'a CompiledProgram,
    /// M461 (#356): formas de los tipos usados como clave compuesta de `Map` (caché por VM).
    key_shapes: KeyShapes,
    /// M38.3b: la **fibra en curso** (su ejecución: marcos, pila, heap, scopes, task, is_main). Es
    /// thread-local (en M:N cada worker tiene la suya); al conmutar se salva en `Shared` y se carga la
    /// siguiente. Antes eran campos sueltos del `Vm`; unificarlos en un `Fiber` hace la conmutación un
    /// simple swap y prepara el split exec/shared que exige el lock de M38.3.
    cur: Fiber,
    /// M38.3a: el **estado compartido del scheduler** (colas de fibras + almacenes de canales/tareas),
    /// agrupado para el paso a M:N (M38.3b lo envolverá en `Arc<Mutex<Shared>>` — con los heaps ya aislados
    /// en M38.1, es lo ÚNICO que N hilos compartirían; el GC no, cada heap es thread-local). Aquí sigue
    /// siendo propiedad directa del `Vm` (single-thread, sin lock) → comportamiento idéntico.
    /// M38.3b paso 2: el estado compartido del scheduler tras un `Mutex` (envuelto en `Arc` para que en el
    /// paso 3 lo compartan N hilos). Aquí (single-thread) el lock nunca tiene contención. Cada operación del
    /// scheduler bloquea UNA vez (`self.sched()`) y pasa el guard a la cadena de helpers (que ya toman
    /// `&mut Shared`), evitando la reentrancia (el `Mutex` no es reentrante).
    shared: Arc<Mutex<Shared>>,
    /// M42.1: **fuel** — presupuesto de instrucciones restante (límite de recursos para embeber raylang
    /// como lenguaje de scripts confinado). Decrece una por instrucción; al llegar a 0 se aborta con un
    /// error limpio. `u64::MAX` = **sin límite** (el default): con él NO se descuenta (M453: una
    /// comparación por instrucción, sin escritura) — el campo no sirve entonces para contar
    /// instrucciones ejecutadas.
    fuel: u64,
    /// M330 D1: cuenta atrás de **saltos hacia atrás** (bucles) hasta la próxima consulta de la parada
    /// cooperativa (`stop::requested`). Se toca SOLO en el brazo de `Jump` cuando salta hacia atrás — el
    /// despacho por instrucción queda intacto: tocarlo ahí (máscara sobre el fuel, o fuel por trozos
    /// con recarga fuera de línea) costaba un 4–5 % en un bucle denso, medido. Un bucle que nunca
    /// conmuta de fibra ve la parada cada `STOP_CHECK_BACKEDGES` iteraciones (microsegundos).
    backedges: u32,
    /// M37.1: **instrumentación de pausas del GC**. Cuenta de recolecciones y la pausa máxima (ns) de una
    /// sola recolección stop-the-world. Sirve para MEDIR el objetivo de M37 (pausas acotadas, <1 ms) antes
    /// de decidir si el barrido/marcado incremental compensan. Coste: un `Instant` por recolección (raro).
    /// Se imprimen a stderr al terminar si `RAYLANG_GC_STATS` está en el entorno.
    gc_count: u64,
    gc_max_pause_ns: u128,
    gc_total_pause_ns: u128,
    /// M38.3b paso 3: señal **local al worker** de que debe detenerse porque el programa ya terminó (otro
    /// worker fijó `Shared.outcome`). El lazo la comprueba en su cima y retorna. Con N=1 nunca se activa.
    stop: bool,
}

impl<'a> Vm<'a> {
    fn new(program: &'a CompiledProgram) -> Self {
        if profile::enabled() {
            profile::register_program(program.functions.iter().map(|f| f.name.clone()));
        }
        Vm {
            program,
            key_shapes: Default::default(),
            cur: Fiber {
                floor: 0,
                frames: Vec::new(),
                stack: Vec::new(),
                locals: Vec::new(),
                heap: Heap::new(),
                is_main: true,
                task: None,
                scopes: Vec::new(),
                unit_enums: Default::default(),
                const_cache: Vec::new(),
                try_markers: Vec::new(),
                domain: 0,
                pending_error: None,
                prof: Default::default(),
                select_deadline: None,
                select_timed_out: false,
                tls_wait: None,
            },
            shared: Arc::new(Mutex::new(Shared::default())),
            fuel: u64::MAX, // sin límite por defecto
            backedges: STOP_CHECK_BACKEDGES,
            gc_count: 0,
            gc_max_pause_ns: 0,
            gc_total_pause_ns: 0,
            stop: false,
        }
    }

    /// M38.3b paso 3: un **contexto de ejecución worker** para el scheduler M:N. Comparte `program`
    /// (inmutable) y `shared` (`Arc<Mutex<Shared>>`, el estado del scheduler) con los demás workers, pero su
    /// estado de ejecución (`cur`/`locals_pool`/`fuel`/stats-GC) es **thread-local**: cada worker recolecta
    /// sólo su heap y no comparte marcos/pila. Arranca sin fibra en curso (`cur` vacío); la toma de `ready`.
    fn worker(program: &'a CompiledProgram, shared: Arc<Mutex<Shared>>) -> Self {
        Vm {
            program,
            key_shapes: Default::default(),
            cur: Fiber::default(), // sin fibra aún; `poll_next` cargará la primera de `ready`
            shared,
            fuel: u64::MAX,
            backedges: STOP_CHECK_BACKEDGES,
            gc_count: 0,
            gc_max_pause_ns: 0,
            gc_total_pause_ns: 0,
            stop: false,
        }
    }

    /// M38.3b paso 2: bloquea el estado compartido del scheduler. Una operación del scheduler llama esto
    /// UNA vez y usa el guard (`&mut *sh`) para toda su cadena de helpers → sin reentrancia ni deadlock.
    fn sched(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().expect("the scheduler Mutex should not be poisoned") // ice-ok: invariante
    }

    /// M38.3b paso 3: **orquestador** del scheduler M:N. Arma la fibra de `main`, la encola en `ready` y
    /// lanza `num_workers(program)` hilos worker (o corre single-thread si es 1 → scheduler determinista).
    /// Cada worker ejecuta fibras de la cola compartida hasta que `main` retorna (semántica Go) o hay un
    /// error fatal; el primero en terminar fija `Shared.outcome`, que los demás ven y se detienen. El
    /// resultado del programa es ese `outcome`.
    fn run(&mut self) -> Result<HeapValue, RuntimeError> {
        // Marco inicial: main, con su arreglo de locales (sin argumentos). Se encola como una fibra más en
        // `ready`; un worker la tomará (con N=1, este mismo Vm). La fibra de main **reutiliza el heap de
        // `self.cur`** (no un `Heap::new()`): `run_program_with_limit` fija ahí el tope de heap (M42.2) antes
        // de `run()`, y hay que conservarlo.
        let main = self.program.main;
        let mut main_fiber = std::mem::take(&mut self.cur); // is_main: true, heap con el tope preconfigurado
        build_locals(self.program, &mut main_fiber.heap, &mut main_fiber.locals, main);
        main_fiber.frames.push(CallFrame { function: main, ip: 0, locals_base: 0, upvalues: Vec::new(), stack_base: 0 });
        if profile::enabled() {
            // M240: main no entra por `Call`; se abre aquí y cuenta como la primera fibra.
            main_fiber.prof.enter(main, 1);
            profile::note_fiber();
        }
        self.sched().ready.push_back(main_fiber);

        let n = num_workers(self.program);
        VM_WORKER_COUNT.store(n, std::sync::atomic::Ordering::Relaxed);
        if n == 1 {
            // Single-thread determinista (default): este Vm ES el único worker. `poll_next` toma main de
            // `ready`; comportamiento idéntico a antes de M38.3b (con N=1 el `running` oscila 1↔0 y nunca se
            // espera en el busy-poll).
            self.run_worker();
        } else {
            // M:N: N hilos worker comparten `program` (inmutable, vía `ProgRef`) y `shared`. Cada uno con su
            // estado de ejecución (heap/marcos) thread-local. `thread::scope` garantiza que se unen antes de
            // salir → los préstamos de `self`/`program` viven lo suficiente (sin `'static`).
            let prog = ProgRef(self.program);
            let shared = Arc::clone(&self.shared);
            std::thread::scope(|s| {
                for wi in 0..n {
                    let shared = Arc::clone(&shared);
                    // Pila grande por worker (paridad con `with_big_stack`): la VM es iterativa, pero
                    // `format_value`/`collect`/`transfer_value` recurren sobre la pila de Rust en estructuras
                    // profundas. 256 MiB como el hilo principal del binario.
                    std::thread::Builder::new()
                        .stack_size(256 * 1024 * 1024)
                        .spawn_scoped(s, move || {
                            // Rebind del `ProgRef` ENTERO (no `prog.0`): fuerza la captura de la struct
                            // `Send`, no del `&CompiledProgram` disjunto (captura disjunta de la ed. 2021).
                            let prog = prog;
                            VM_WORKER.with(|w| w.set(wi as i64));
                            let mut w = Vm::worker(prog.0, shared);
                            w.run_worker();
                        })
                        .expect("could not launch the worker thread"); // ice-ok: fallo del SO al crear hilo
                }
            });
        }
        // Todos los workers unidos: `outcome` debe estar fijado (main terminó o hubo un fatal). Si por algún
        // camino quedó vacío, el programa no produjo nada → unit.
        self.sched().outcome.take().unwrap_or(Ok(HeapValue::Unit))
    }

    /// M330 D1: contabiliza un salto hacia atrás (`Jump` atrás, `IncJump`); cada
    /// `STOP_CHECK_BACKEDGES` vueltas consulta la parada cooperativa y devuelve `true` si se pidió.
    #[inline(always)]
    fn backedge(&mut self) -> bool {
        self.backedges -= 1;
        if self.backedges == 0 {
            self.backedges = STOP_CHECK_BACKEDGES;
            stop::requested()
        } else {
            false
        }
    }

    /// M38.3b paso 3: el bucle de ejecución de fibras (antes el cuerpo de `run`). Ejecuta la fibra en
    /// `self.cur`; al bloquear/terminar una fibra `poll_next` carga la siguiente y el bucle sigue. Retorna
    /// cuando `main` termina (su valor), hay un fatal (Err) o `self.stop` (otro worker apagó → Unit ignorado).
    fn run_loop(&mut self) -> Result<HeapValue, RuntimeError> {
        // El programa es inmutable y vive tanto como la VM; copiamos su referencia a un local (Opt.1). Así
        // el `match` de cada instrucción la toma **prestada** del programa (no de `self`), y el cuerpo puede
        // mutar `self` sin que el préstamo choque — eliminando el clon de la instrucción por iteración.
        let program = self.program;

        loop {
            // M38.3b: si otro worker apagó el programa, deténte (el valor Unit se ignora: `outcome` ya está).
            if self.stop {
                return Ok(HeapValue::Unit);
            }
            // --- Punto seguro del GC ---
            // M190: la fibra despertó con un error pendiente (su `send` bloqueado vio cerrarse el
            // canal): se lanza en la instrucción que la aparcó (el `ip` ya apunta tras ella) y sigue
            // el camino normal de errores (try_call, fallo de la fibra, o fin del programa si es main).
            // (`is_some` antes de `take`: `take` ESCRIBE el campo en cada instrucción.)
            if self.cur.pending_error.is_some() {
                let msg = self.cur.pending_error.take().unwrap_or_default();
                let fi = self.cur.frames.len().saturating_sub(1);
                let (l, c) = self.cur.frames.get(fi).map(|f| {
                    let ip = f.ip.saturating_sub(1);
                    program.functions[f.function].chunk.lines.get(ip).copied().unwrap_or((0, 0))
                }).unwrap_or((0, 0));
                self.dispatch_error(runtime_error(l, c, &msg))?;
                continue;
            }
            if self.cur.heap.should_collect() {
                self.collect();
                // M42.2: tope de heap. Si tras recolectar siguen vivos más objetos de los permitidos,
                // el programa realmente necesita más memoria de la presupuestada → aborta limpio.
                if self.cur.heap.over_cap() {
                    let fi = self.cur.frames.len() - 1;
                    let func = self.cur.frames[fi].function;
                    let ip = self.cur.frames[fi].ip;
                    let (l, c) = program.functions[func].chunk.lines.get(ip).copied().unwrap_or((0, 0));
                    return Err(RuntimeError { fatal: true, ..runtime_error(l, c, "memory limit exhausted (heap cap)") });
                }
            }

            // El marco en curso se lee UNA vez (una sola comprobación de límites para sus tres campos).
            let fi = self.cur.frames.len() - 1;
            let (func, ip, base) = {
                let fr = &self.cur.frames[fi];
                (fr.function, fr.ip, fr.locals_base) // V12: base del marco, UNA vez por instrucción
            };

            // M42.1: fuel. Sin límite (`u64::MAX`) nunca dispara; con límite, aborta al agotarse. La
            // posición es la de la instrucción en curso (para el diagnóstico).
            // Sin límite no se descuenta (una escritura menos por instrucción).
            if self.fuel != u64::MAX {
                if self.fuel == 0 {
                    let (l, c) = program.functions[func].chunk.lines.get(ip).copied().unwrap_or((0, 0));
                    return Err(RuntimeError { fatal: true, ..runtime_error(l, c, "instruction limit exhausted (fuel)") });
                }
                self.fuel -= 1;
            }

            // El código de la función, UNA vez: el fin de chunk y la lectura de la instrucción
            // comparten la comprobación de límites.
            let code = &program.functions[func].chunk.code;
            // Robustez: si se acabó el chunk sin Return (no debería), retorna unit.
            if ip >= code.len() {
                if let Some(frame) = self.cur.frames.pop() {
                    self.cur.stack.truncate(frame.stack_base);
                    self.cur.locals.truncate(frame.locals_base); // V12
                }
                if self.cur.frames.len() == self.cur.floor {
                    if self.cur.floor != 0 {
                        return Ok(HeapValue::Unit); // el callback de la FFI terminó sin `Return`
                    }
                    match self.on_fiber_done(HeapValue::Unit)? {
                        Some(v) => return Ok(v),
                        None => continue, // era una fibra spawn: el scheduler ya cargó la siguiente (o `stop`)
                    }
                }
                self.cur.stack.push(HeapValue::Unit);
                continue;
            }

            // La instrucción se toma PRESTADA del programa (Opt.1: sin clonar). `instr` vive lo que
            // `program` (toda la VM), así que no estorba a las mutaciones de `self` del cuerpo.
            let instr = &code[ip];
            // Núcleo caliente (PERFORMANCE §32): una instrucción del conjunto caliente entra al
            // bucle rápido, que sigue mientras el caso sea el común. Si no avanzó, la ejecuta el
            // camino general. Con fuel o con el GC en modo estrés no se entra: ambos cuentan
            // instrucción a instrucción.
            if is_hot(instr) && self.fuel == u64::MAX && !self.cur.heap.stress && self.run_hot(fi, base, func, ip) {
                continue;
            }
            self.cur.frames[fi].ip = ip + 1; // avance por defecto; los saltos lo cambian

            // M12.3: ejecutamos la instrucción dentro de un cierre que devuelve `Ok(Some(v))` (fin del
            // programa), `Ok(None)` (seguir) o `Err` (fallo). Así el bucle puede CAPTURAR el error de una
            // fibra hija (propagación structured concurrency) en vez de abortar siempre.
            // V10: el cuerpo del despacho vive en `exec_instr` (#[inline(always)], un solo
            // call-site). Antes era una closure inmediatamente invocada que LLVM NO inlineaba:
            // cada instrucción pagaba un `bl` + el armado del entorno en la pila (el ~23% del
            // perfil en top-of-stack de run_worker). Semántica idéntica (M12.3): Ok(Some(v)) =
            // fin del programa, Ok(None) = seguir, Err = fallo de la instrucción (capturable).
            let outcome = self.exec_instr(instr, fi, base, func, ip);

            match outcome {
                Ok(Some(v)) => return Ok(v),
                Ok(None) => {}
                // Un error fatal (tope de memoria, fuel) relanzado por una llamada `extern` cuyo
                // callback lo sufrió: sale del bucle sin pasar por `try_call` ni por el fallo de
                // la fibra, igual que cuando ocurre fuera de un callback.
                Err(e) if e.fatal => return Err(e),
                Err(e) => self.dispatch_error(e)?,
            }
        }
    }

    /// Encamina un error de ejecución de la fibra en curso (M190: compartido con el error pendiente
    /// de una fibra reanudada). `Ok(())` = el bucle continúa con lo que el scheduler haya cargado.
    fn dispatch_error(&mut self, mut e: RuntimeError) -> Result<(), RuntimeError> {
        let program = self.program;
        // M79: la traza de llamadas se compone AQUÍ, donde los marcos siguen intactos (el `Err` no
        // los desenrolla) — coste cero en el camino caliente. `is_empty` respeta una traza ya adjunta.
        if e.trace.is_empty() {
            e.trace = Self::build_trace(&self.cur.frames, program, e.line, e.col);
        }
        // M97.2: si hay un `try_call` en vuelo, el fallo NO tumba la fibra — se desenrolla hasta su
        // marcador y se entrega `[msg]` como valor. Va ANTES del reparto main/hija a propósito: un
        // `try_call` en `main` también recupera, y para eso tiene que ganarle al `return Err(e)`.
        // IDEAS §131: dentro de un callback de la FFI solo recupera un `try_call` abierto DENTRO
        // del callback; si no, el error sale del bucle anidado (`run_callback` desenrolla) y lo
        // relanza la llamada `extern` exterior, donde sigue este mismo camino.
        if self.cur.floor != 0 && !self.cur.try_markers.last().is_some_and(|m| m.frames_len >= self.cur.floor) {
            return Err(e);
        }
        if !self.cur.try_markers.is_empty() {
            self.unwind_to_try_marker(e);
            return Ok(());
        }
        // Propagación de fallos (M12.3): el error de la fibra HIJA en curso no aborta el programa; se
        // captura en su `Task` (`Failed`) y se planifica la siguiente. Abortan los de `main` y los del
        // scheduler (frames vacíos = la fibra ya se aparcó/terminó → deadlock, no fallo de la fibra).
        if self.cur.frames.is_empty() || self.cur.is_main {
            return Err(e);
        }
        self.fail_current_fiber(e)
    }

    /// IDEAS §131: instala `f` como callback C con la firma `sig`. El trampolín vuelve a entrar
    /// en ESTA VM (`run_callback`) desde los marcos de C de la llamada `extern` en curso; un error
    /// de ejecución se guarda para esa llamada y C recibe cero.
    fn install_callback(&mut self, sig: &crate::ffi::CallbackSig, f: HeapValue, line: usize, col: usize) -> Result<crate::ffi::callback_pool::Callback, String> {
        use crate::ffi::{CKind, CallbackArg, CallbackRet};
        let ret = sig.ret;
        crate::ffi::install_callback(sig, move |args| {
            // SAFETY: `ffi::engine()` es la dirección que esta VM publicó justo antes de la
            // llamada a C en curso (`set_engine`), y desde entonces no usa su `&mut self`: el
            // trampolín solo corre en este hilo y dentro de esa llamada, así que este `&mut` es
            // el único en uso hasta que el callback retorna.
            let vm = unsafe { &mut *(crate::ffi::engine() as *mut Self) };
            let zero = if ret == CKind::Float { CallbackRet::Float(0.0) } else { CallbackRet::Int(0) };
            // Los argumentos van directos a la pila de operandos (sin `Vec` por invocación):
            // `run_callback` los pasa de ahí a los locales del marco. Un `Option<ptr>` aloja su
            // enum; el handle ya está en la pila —raíz— cuando llega el siguiente.
            let stack_len = vm.cur.stack.len();
            for a in args {
                let v = match *a {
                    CallbackArg::Int(n) => HeapValue::Int(n),
                    CallbackArg::U64(n) => HeapValue::UInt(n, 64),
                    CallbackArg::Float(x) => HeapValue::Float(x),
                    CallbackArg::Bool(b) => HeapValue::Bool(b),
                    CallbackArg::Ptr(p) => HeapValue::Ptr(p),
                    CallbackArg::OptPtr(opt) => {
                        let (variant, payload) = match opt {
                            None => ("None", vec![]),
                            Some(p) => ("Some", vec![HeapValue::Ptr(p)]),
                        };
                        let Some((eid, tag)) = option_variant(&vm.program.enums, variant) else {
                            vm.cur.stack.truncate(stack_len);
                            crate::ffi::set_callback_error(runtime_error(line, col, "the prelude Option enum is not available for the FFI callback"));
                            return zero;
                        };
                        HeapValue::Obj(vm.cur.heap.allocate(Obj::Enum(VmEnum { enum_id: eid as u32, tag: tag as u32, payload })))
                    }
                };
                vm.cur.stack.push(v);
            }
            match vm.run_callback(&f, args.len(), line, col) {
                Ok(HeapValue::Int(n)) => CallbackRet::Int(n),
                Ok(HeapValue::UInt(n, _)) => CallbackRet::Int(n as i64),
                Ok(HeapValue::Float(x)) => CallbackRet::Float(x),
                Ok(HeapValue::Bool(b)) => CallbackRet::Int(b as i64),
                Ok(HeapValue::Ptr(p)) => CallbackRet::Int(p),
                // `Option<ptr>`: la dirección, o NULL si es `None`.
                Ok(HeapValue::Obj(h)) => match vm.cur.heap.get(h) {
                    Obj::Enum(e) => match e.payload.first() {
                        Some(HeapValue::Ptr(p)) => CallbackRet::Int(*p),
                        _ => CallbackRet::Int(0),
                    },
                    _ => CallbackRet::Unit,
                },
                Ok(_) => CallbackRet::Unit,
                Err(e) => {
                    crate::ffi::set_callback_error(e);
                    zero
                }
            }
        })
    }

    /// IDEAS §131: ejecuta `f` (una función o un closure) con sus `argc` argumentos, que el
    /// trampolín ya dejó en la pila de operandos, desde un trampolín de la FFI,
    /// es decir, con marcos de C entre este punto y el `run_loop` que hizo la llamada `extern`.
    /// Abre el marco y entra en un bucle ANIDADO que termina cuando ese marco retorna (`floor`).
    /// La fibra no puede aparcarse mientras tanto (`take_current_fiber`). Con error, la fibra
    /// queda como estaba antes de entrar.
    fn run_callback(&mut self, f: &HeapValue, argc: usize, line: usize, col: usize) -> Result<HeapValue, RuntimeError> {
        if self.cur.frames.len() >= max_frames() {
            let at = self.cur.stack.len() - argc;
            self.cur.stack.truncate(at);
            // La posición es la de la llamada `extern` que pasó el callback.
            return Err(runtime_error(line, col, &crate::runtime::stack_overflow_message()));
        }
        let (fn_idx, upvalues) = match f {
            HeapValue::Function(i) => (*i, Vec::new()),
            HeapValue::Obj(h) => match self.cur.heap.get(*h) {
                Obj::Closure(c) => (c.index, c.upvalues.clone()),
                _ => unreachable!("the checker guarantees a function"),
            },
            _ => unreachable!("the checker guarantees a function"),
        };
        let saved_floor = self.cur.floor;
        let (frames_len, scopes_len, stack_len) = (self.cur.frames.len(), self.cur.scopes.len(), self.cur.stack.len() - argc);
        let markers_len = self.cur.try_markers.len();
        let base = self.open_frame_locals(fn_idx, argc);
        self.cur.frames.push(CallFrame { function: fn_idx, ip: 0, locals_base: base, upvalues, stack_base: self.cur.stack.len() });
        if profile::enabled() {
            self.cur.prof.enter(fn_idx, self.cur.frames.len());
        }
        self.cur.floor = frames_len;
        let out = self.run_loop();
        self.cur.floor = saved_floor;
        // Con error (o con el programa apagándose) los marcos del callback siguen ahí.
        if self.cur.frames.len() > frames_len {
            if profile::enabled() {
                for depth in (frames_len + 1..=self.cur.frames.len()).rev() {
                    self.cur.prof.leave(depth);
                }
            }
            self.cur.try_markers.truncate(markers_len);
            self.unwind_to(frames_len, scopes_len, stack_len);
        }
        out
    }

    /// V10: ejecuta UNA instrucción del bytecode. Es el antiguo cuerpo de la closure de
    /// `run_loop` (M12.3: el `?` de los brazos produce el `outcome` sin abortar el bucle,
    /// para poder capturar el fallo de una fibra hija). Método con `#[inline(always)]` y un
    /// único call-site: el inliner lo funde en el bucle y desaparecen la llamada por
    /// instrucción y los spills del entorno que el perfil señaló.
    #[inline(always)]
    fn exec_instr(&mut self, instr: &OpCode, fi: usize, base: usize, func: usize, ip: usize) -> Result<Option<HeapValue>, RuntimeError> {
        let program = self.program;
        // Opt.7: la posición `(línea, col)` NO se lee por instrucción —el camino caliente
        // (locales/constantes/aritmética/saltos) nunca la usa, solo los sitios de error o de
        // cesión—. Se resuelve **bajo demanda** con `pos!()`, leyendo `lines[ip]` solo donde
        // hace falta.
        macro_rules! pos { () => {{ let p = program.functions[func].chunk.lines[ip]; (p.0, p.1) }} }
            match instr {
                OpCode::Constant(idx) => {
                    let v = match &self.program.functions[func].consts[*idx] {
                        // rayffi #211: cada evaluación de un literal `b"…"` es un búfer propio (como en
                        // nativo): una extern que escribe en él (parámetro de salida) no cambia el
                        // literal para las evaluaciones siguientes.
                        HeapValue::Bytes(b) => HeapValue::Bytes(std::sync::Arc::from(&b[..])),
                        v => v.clone(),
                    };
                    self.push(v);
                }
                // M391: el arreglo compartido de un const de escalares — se materializa UNA vez por
                // fibra (en su heap, como raíz) y después es un handle. Solo lo leen `Index`/`Len`/
                // `Contains`, que no retienen ni mutan.
                OpCode::SharedConst(k) => {
                    let h = match self.cur.const_cache.get(*k).copied().flatten() {
                        Some(h) => h,
                        None => {
                            let elems: Vec<HeapValue> = self.program.shared_consts[*k].iter().map(|v| match v {
                                Value::Int(n) => HeapValue::Int(*n),
                                Value::Float(f) => HeapValue::Float(*f),
                                Value::Bool(b) => HeapValue::Bool(*b),
                                Value::Char(c) => HeapValue::Char(*c),
                                Value::Str(s) => HeapValue::Str(std::sync::Arc::from(s.as_str())),
                                Value::Bytes(b) => HeapValue::Bytes(std::sync::Arc::from(b.as_slice())),
                                _ => crate::ice!("shared const elements are scalars (the compiler folded them)"),
                            }).collect();
                            let h = self.cur.heap.allocate(specialize_array(elems));
                            if self.cur.const_cache.len() <= *k {
                                self.cur.const_cache.resize(*k + 1, None);
                            }
                            self.cur.const_cache[*k] = Some(h);
                            h
                        }
                    };
                    self.push(HeapValue::Obj(h));
                }
                OpCode::True => self.push(HeapValue::Bool(true)),
                OpCode::False => self.push(HeapValue::Bool(false)),
                OpCode::Unit => self.push(HeapValue::Unit),
                OpCode::Pop => {
                    self.pop();
                }

                OpCode::Negate => {
                    let v = self.pop();
                    self.push(match v {
                        // -i64::MIN desborda (M34, SPEC §8): error, como la aritmética binaria.
                        HeapValue::Int(n) => HeapValue::Int(n.checked_neg().ok_or_else(|| {
                            let (l, c) = pos!();
                            runtime_error(l, c, "arithmetic overflow on int")
                        })?),
                        HeapValue::Float(x) => HeapValue::Float(-x),
                        _ => unreachable!("the checker guarantees a number"),
                    });
                }
                OpCode::Not => {
                    let v = self.pop();
                    self.push(match v {
                        HeapValue::Bool(b) => HeapValue::Bool(!b),
                        _ => unreachable!("the checker guarantees a bool"),
                    });
                }
                OpCode::BitNot => {
                    let v = self.pop();
                    self.push(match v {
                        HeapValue::Int(n) => HeapValue::Int(!n), // M19.3a: complemento a uno
                        HeapValue::UInt(n, w) => uint_heap(!n, w), // M28.3: NOT sobre uint (enmascarado)
                        _ => unreachable!("the checker guarantees an int"),
                    });
                }

                bin @ (OpCode::Add
                | OpCode::Sub
                | OpCode::Mul
                | OpCode::Div
                | OpCode::Rem
                | OpCode::Equal
                | OpCode::NotEqual
                | OpCode::Less
                | OpCode::LessEqual
                | OpCode::Greater
                | OpCode::GreaterEqual
                | OpCode::BitAnd
                | OpCode::BitOr
                | OpCode::BitXor
                | OpCode::Shl
                | OpCode::Shr) => {
                    let right = self.pop();
                    let left = self.pop();
                    // Opt.4: fast-path entero. En la inmensa mayoría de programas (bucles, recursión
                    // aritmética) ambos operandos son `Int`; resolverlo aquí evita el doble match y la
                    // llamada a `apply_binary` (que rematchea opcode + ~30 combinaciones de tipos).
                    // Medido (mejor de 5, release): fib(35) -5%, bucle aritmético 10M -6%. Semántica
                    // idéntica al camino general — incluido el desbordamiento como error (M34, SPEC §8).
                    // (Opt.1/Opt.2 ya aplicadas; Opt.3 = `Rc<str>`, evaluada y descartada → por eso esto es Opt.4.)
                    if let (HeapValue::Int(a), HeapValue::Int(b)) = (&left, &right) {
                        let (a, b) = (*a, *b);
                        let ovf = || {
                            let (l, c) = pos!();
                            runtime_error(l, c, "arithmetic overflow on int")
                        };
                        let r = match bin {
                            OpCode::Add => HeapValue::Int(a.checked_add(b).ok_or_else(ovf)?),
                            OpCode::Sub => HeapValue::Int(a.checked_sub(b).ok_or_else(ovf)?),
                            OpCode::Mul => HeapValue::Int(a.checked_mul(b).ok_or_else(ovf)?),
                            OpCode::Div => {
                                if b == 0 {
                                    return Err(runtime_error(pos!().0, pos!().1, "integer division by zero"));
                                }
                                HeapValue::Int(a.checked_div(b).ok_or_else(ovf)?)
                            }
                            OpCode::Rem => {
                                if b == 0 {
                                    return Err(runtime_error(pos!().0, pos!().1, "modulo by zero"));
                                }
                                HeapValue::Int(a.checked_rem(b).ok_or_else(ovf)?)
                            }
                            OpCode::Less => HeapValue::Bool(a < b),
                            OpCode::LessEqual => HeapValue::Bool(a <= b),
                            OpCode::Greater => HeapValue::Bool(a > b),
                            OpCode::GreaterEqual => HeapValue::Bool(a >= b),
                            OpCode::Equal => HeapValue::Bool(a == b),
                            OpCode::NotEqual => HeapValue::Bool(a != b),
                            // Bit a bit (M19.3a): mismos `wrapping_*` que el intérprete.
                            OpCode::BitAnd => HeapValue::Int(a & b),
                            OpCode::BitOr => HeapValue::Int(a | b),
                            OpCode::BitXor => HeapValue::Int(a ^ b),
                            OpCode::Shl => HeapValue::Int(a.wrapping_shl(b as u32)),
                            OpCode::Shr => HeapValue::Int(a.wrapping_shr(b as u32)),
                            _ => unreachable!("the `bin` group only holds binary operators"),
                        };
                        self.push(r);
                    }
                    // MM1 (bench matrixmul, 22 jul 2026): fast-path FLOTANTE, gemelo del entero de
                    // arriba. La aritmética de float caía SIEMPRE a `apply_binary` (doble match +
                    // ~30 combinaciones): en un bucle numérico de floats son 2+ caídas por iteración.
                    // Semántica idéntica al camino general (IEEE: div/rem por cero → inf/NaN, sin error).
                    else if let (HeapValue::Float(a), HeapValue::Float(b)) = (&left, &right) {
                        let (a, b) = (*a, *b);
                        let r = match bin {
                            OpCode::Add => HeapValue::Float(a + b),
                            OpCode::Sub => HeapValue::Float(a - b),
                            OpCode::Mul => HeapValue::Float(a * b),
                            OpCode::Div => HeapValue::Float(a / b),
                            OpCode::Rem => HeapValue::Float(a % b),
                            OpCode::Less => HeapValue::Bool(a < b),
                            OpCode::LessEqual => HeapValue::Bool(a <= b),
                            OpCode::Greater => HeapValue::Bool(a > b),
                            OpCode::GreaterEqual => HeapValue::Bool(a >= b),
                            OpCode::Equal => HeapValue::Bool(a == b),
                            OpCode::NotEqual => HeapValue::Bool(a != b),
                            // Bit a bit / shifts no aplican a float (el checker los rechaza).
                            _ => unreachable!("the checker rejects bitwise operators on float"),
                        };
                        self.push(r);
                    }
                    // M11.7b: `+` sobre dos arreglos (objetos del heap) los concatena en uno nuevo.
                    // El checker garantiza que dos `Obj` con `Add` son arreglos (strings son inline).
                    else if let (OpCode::Add, HeapValue::Obj(l), HeapValue::Obj(r)) = (bin, &left, &right) {
                        let (l, r) = (*l, *r);
                        let mut elems = self.as_array(l).clone();
                        elems.extend(self.as_array(r).iter().cloned());
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else {
                        let result = self.apply_binary(bin, left, right, pos!().0, pos!().1)?;
                        self.push(result);
                    }
                }

                // M454: aritmética con operandos direccionados — se leen en su sitio; el caso
                // común (dos int o dos float) no clona, no toca la pila y no pasa por `apply_binary`.
                OpCode::Arith(op, a, b) => {
                    let v = self.arith_addressed(*op, *a, *b, base, func, ip)?;
                    self.push(v);
                }
                OpCode::ArithSet(op, a, b, dst) => {
                    let v = self.arith_addressed(*op, *a, *b, base, func, ip)?;
                    self.set_local(base, *dst, v);
                }
                OpCode::ArithStack(op, b) => {
                    let fast = match (self.cur.stack.last(), self.src_ref(base, func, *b)) {
                        (Some(l), Some(r)) => arith_fast(*op, l, r),
                        _ => None,
                    };
                    match fast {
                        Some(Ok(v)) => {
                            // La cima era un escalar (int/float): se reemplaza en su sitio.
                            *self.cur.stack.last_mut().expect("empty stack: malformed bytecode") = v;
                        }
                        _ => {
                            let r = self.src_value(base, func, *b);
                            let l = self.pop();
                            let v = self.arith_slow(*op, l, r, pos!().0, pos!().1)?;
                            self.push(v);
                        }
                    }
                }

                OpCode::Jump(target) => {
                    // M330 D1: un salto hacia atrás es una vuelta de bucle — cada
                    // STOP_CHECK_BACKEDGES vueltas, la parada cooperativa (ver `backedges`).
                    if *target < ip && self.backedge() {
                        let (l, c) = pos!();
                        return Err(runtime_error(l, c, stop::STOP_MSG));
                    }
                    self.cur.frames[fi].ip = *target;
                }
                OpCode::JumpIfFalse(target) => {
                    if matches!(self.peek(), HeapValue::Bool(false)) {
                        self.cur.frames[fi].ip = *target;
                    }
                }

                // V11: en los tres opcodes de CARGA, el caso común (slot Plain) va inline —
                // el clone + push sin cruzar la llamada a get_local; la celda boxeada, por
                // el camino de siempre.
                OpCode::GetLocal(slot) => {
                    let v = match &self.cur.locals[base + *slot] {
                        Local::Plain(v) => v.clone(),
                        Local::Boxed(_) => self.get_local(base, *slot),
                    };
                    self.push(v);
                }
                // M36.1: superinstrucciones — dos empujes en una iteración del lazo.
                OpCode::GetLocalLocal(s, t) => {
                    let a = match &self.cur.locals[base + *s] {
                        Local::Plain(v) => v.clone(),
                        Local::Boxed(_) => self.get_local(base, *s),
                    };
                    let b = match &self.cur.locals[base + *t] {
                        Local::Plain(v) => v.clone(),
                        Local::Boxed(_) => self.get_local(base, *t),
                    };
                    self.push(a);
                    self.push(b);
                }
                OpCode::GetLocalConst(s, c) => {
                    let a = match &self.cur.locals[base + *s] {
                        Local::Plain(v) => v.clone(),
                        Local::Boxed(_) => self.get_local(base, *s),
                    };
                    let b = self.program.functions[func].consts[*c].clone();
                    self.push(a);
                    self.push(b);
                }
                OpCode::SetLocal(slot) => {
                    let v = self.pop();
                    self.set_local(base, *slot, v);
                }
                // P0.6 (ronda 3): la guarda entera `local op const` de if/while en UNA instrucción.
                // Semántica idéntica a [GetLocalConst(s,c), CmpJump(op,t)]: compara local[s] con
                // const[c] y, si es falso, salta a t — sin apilar/sacar los operandos.
                OpCode::GetLocalConstCmpJump(s, c, op, target) => {
                    // V11 + M454: por REFERENCIA, sin clonar — dos `int` o dos `float`. El resto
                    // (local capturado, strings, uint…) materializa los valores y va a `apply_binary`.
                    let fast = match (self.src_ref(base, func, crate::bytecode::Src::Local(*s)), self.src_ref(base, func, crate::bytecode::Src::Const(*c))) {
                        (Some(l), Some(r)) => cmp_fast(*op, l, r),
                        _ => None,
                    };
                    let res = match fast {
                        Some(res) => res,
                        None => {
                            let left = self.src_value(base, func, crate::bytecode::Src::Local(*s));
                            let right = self.src_value(base, func, crate::bytecode::Src::Const(*c));
                            match self.apply_binary(&cmp_generic(*op), left, right, pos!().0, pos!().1)? {
                                HeapValue::Bool(b) => b,
                                _ => unreachable!("a comparison produces bool"),
                            }
                        }
                    };
                    if !res {
                        self.cur.frames[fi].ip = *target;
                    }
                }
                // V9 (ronda 5): la guarda `local op local` (`i < n` con tope en variable) sin
                // tocar la pila. Mismo fast-path entero y mismo fallback que CmpJump.
                OpCode::LocalLocalCmpJump(a, b, op, target) => {
                    // V11 + M454: por REFERENCIA, sin clonar — dos `int` o dos `float`. El resto
                    // (local capturado, strings, uint…) materializa los valores y va a `apply_binary`.
                    let fast = match (self.src_ref(base, func, crate::bytecode::Src::Local(*a)), self.src_ref(base, func, crate::bytecode::Src::Local(*b))) {
                        (Some(l), Some(r)) => cmp_fast(*op, l, r),
                        _ => None,
                    };
                    let res = match fast {
                        Some(res) => res,
                        None => {
                            let left = self.src_value(base, func, crate::bytecode::Src::Local(*a));
                            let right = self.src_value(base, func, crate::bytecode::Src::Local(*b));
                            match self.apply_binary(&cmp_generic(*op), left, right, pos!().0, pos!().1)? {
                                HeapValue::Bool(b) => b,
                                _ => unreachable!("a comparison produces bool"),
                            }
                        }
                    };
                    if !res {
                        self.cur.frames[fi].ip = *target;
                    }
                }
                // A4 (ronda 2): la guarda de if/while en UNA instrucción. Semántica idéntica a
                // [Cmp, JumpIfFalse(t), Pop]: saca ambos operandos, compara, y si es falso salta
                // (el destino ya viene ajustado tras el Pop del lado else). El bool nunca se apila.
                OpCode::CmpJump(op, target) => {
                    let right = self.pop();
                    let left = self.pop();
                    let res = match cmp_fast(*op, &left, &right) {
                        Some(b) => b,
                        None => match self.apply_binary(&cmp_generic(*op), left, right, pos!().0, pos!().1)? {
                            HeapValue::Bool(b) => b,
                            _ => unreachable!("a comparison produces bool"),
                        },
                    };
                    if !res {
                        self.cur.frames[fi].ip = *target;
                    }
                }
                // M454: la guarda con el operando derecho leído en su sitio.
                OpCode::CmpJumpSrc(op, b, target) => {
                    let fast = match (self.cur.stack.last(), self.src_ref(base, func, *b)) {
                        (Some(l), Some(r)) => cmp_fast(*op, l, r),
                        _ => None,
                    };
                    let res = match fast {
                        Some(res) => {
                            self.pop();
                            res
                        }
                        None => {
                            let right = self.src_value(base, func, *b);
                            let left = self.pop();
                            match self.apply_binary(&cmp_generic(*op), left, right, pos!().0, pos!().1)? {
                                HeapValue::Bool(b) => b,
                                _ => unreachable!("a comparison produces bool"),
                            }
                        }
                    };
                    if !res {
                        self.cur.frames[fi].ip = *target;
                    }
                }
                OpCode::LocalField(slot, id) => {
                    let h = self.local_obj(base, *slot);
                    let s = self.as_struct(h);
                    let pos = self.program.field_at(*id, s.struct_idx);
                    let v = s.fields[pos].clone();
                    self.push(v);
                }
                // A4 (ronda 2): local[s] + const / local[s] - const, en una instrucción.
                // V9 (ronda 5): `local[s] = local[s] + const` sin pasar por la pila — el
                // incremento del bucle contado. Misma aritmética (checked / apply_binary) que
                // AddLocalConst y el mismo destino (respetando boxing) que SetLocal.
                OpCode::IncLocalConst(s, c) => {
                    // V11: fast-path por referencia, con escritura directa (Plain sigue Plain).
                    if let (Some(a), Some(b)) = (self.local_int(base, *s), self.const_int(func, *c)) {
                        let r = a.checked_add(b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?;
                        self.cur.locals[base + *s] = Local::Plain(HeapValue::Int(r));
                        return Ok(None);
                    }
                    let left = self.get_local(base, *s);
                    let right = self.program.functions[func].consts[*c].clone();
                    let r = if let (HeapValue::Int(a), HeapValue::Int(b)) = (&left, &right) {
                        HeapValue::Int(a.checked_add(*b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?)
                    } else {
                        self.apply_binary(&OpCode::Add, left, right, pos!().0, pos!().1)?
                    };
                    self.set_local(base, *s, r);
                }
                // V9 (ronda 5): el cierre completo del bucle — incrementa y salta a la guarda.
                OpCode::IncJump(s, c, target) => {
                    // M330 D1: el cierre fusionado de un bucle contado es SIEMPRE un salto atrás.
                    if self.backedge() {
                        let (l, c2) = pos!();
                        return Err(runtime_error(l, c2, stop::STOP_MSG));
                    }
                    // V11: fast-path por referencia + escritura directa + salto.
                    if let (Some(a), Some(b)) = (self.local_int(base, *s), self.const_int(func, *c)) {
                        let r = a.checked_add(b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?;
                        self.cur.locals[base + *s] = Local::Plain(HeapValue::Int(r));
                        self.cur.frames[fi].ip = *target;
                        return Ok(None);
                    }
                    let left = self.get_local(base, *s);
                    let right = self.program.functions[func].consts[*c].clone();
                    let r = if let (HeapValue::Int(a), HeapValue::Int(b)) = (&left, &right) {
                        HeapValue::Int(a.checked_add(*b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?)
                    } else {
                        self.apply_binary(&OpCode::Add, left, right, pos!().0, pos!().1)?
                    };
                    self.set_local(base, *s, r);
                    self.cur.frames[fi].ip = *target;
                }
                OpCode::AddLocalConst(s, c) => {
                    // V11: fast-path por referencia (slot Plain(Int) + constante Int).
                    if let (Some(a), Some(b)) = (self.local_int(base, *s), self.const_int(func, *c)) {
                        let r = a.checked_add(b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?;
                        self.push(HeapValue::Int(r));
                        return Ok(None);
                    }
                    let left = self.get_local(base, *s);
                    let right = self.program.functions[func].consts[*c].clone();
                    let r = if let (HeapValue::Int(a), HeapValue::Int(b)) = (&left, &right) {
                        HeapValue::Int(a.checked_add(*b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?)
                    } else {
                        self.apply_binary(&OpCode::Add, left, right, pos!().0, pos!().1)?
                    };
                    self.push(r);
                }
                OpCode::SubLocalConst(s, c) => {
                    // V11: fast-path por referencia (slot Plain(Int) + constante Int).
                    if let (Some(a), Some(b)) = (self.local_int(base, *s), self.const_int(func, *c)) {
                        let r = a.checked_sub(b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?;
                        self.push(HeapValue::Int(r));
                        return Ok(None);
                    }
                    let left = self.get_local(base, *s);
                    let right = self.program.functions[func].consts[*c].clone();
                    let r = if let (HeapValue::Int(a), HeapValue::Int(b)) = (&left, &right) {
                        HeapValue::Int(a.checked_sub(*b).ok_or_else(|| {
                            let (l, c2) = pos!();
                            runtime_error(l, c2, "arithmetic overflow on int")
                        })?)
                    } else {
                        self.apply_binary(&OpCode::Sub, left, right, pos!().0, pos!().1)?
                    };
                    self.push(r);
                }
                OpCode::InitLocal(slot) => {
                    let v = self.pop();
                    self.init_local(func, base, *slot, v);
                }
                // M454: ligaduras y pruebas de variante leyendo el local en su sitio.
                OpCode::CopyLocal(src, dst) => {
                    let v = match &self.cur.locals[base + *src] {
                        Local::Plain(v) => v.clone(),
                        Local::Boxed(_) => self.get_local(base, *src),
                    };
                    self.init_local(func, base, *dst, v);
                }
                OpCode::EnumFieldToLocal(src, i, dst) => {
                    let h = self.local_obj(base, *src);
                    let v = self.as_enum(h).payload[*i].clone();
                    self.init_local(func, base, *dst, v);
                }
                OpCode::LocalTagJump(slot, tag, target) => {
                    let h = self.local_obj(base, *slot);
                    if self.as_enum(h).tag as usize != *tag {
                        self.cur.frames[fi].ip = *target;
                    }
                }
                OpCode::GetUpvalue(i) => {
                    let h = self.cur.frames[fi].upvalues[*i];
                    let v = self.cell_get(h);
                    self.push(v);
                }
                OpCode::SetUpvalue(i) => {
                    let v = self.pop();
                    let h = self.cur.frames[fi].upvalues[*i];
                    self.cell_set(h, v);
                }

                OpCode::Print => {
                    let v = self.pop();
                    crate::host_print(&format_value(&self.cur.heap, &self.program.structs, &self.program.enums, &v));
                    self.push(HeapValue::Unit);
                }

                // --- FFI (M41): llamada a una función C ---
                OpCode::CallExtern(idx, argc) => {
                    // Fuera de línea: el cuerpo (marshaling, callbacks, retorno) es frío frente al
                    // despacho, y dentro de `exec_instr` cambia cómo el compilador ordena el bucle.
                    self.call_extern(*idx, *argc, func, ip)?;
                }

                // --- Arreglos (M3) ---
                OpCode::MakeArray(n) => {
                    let mut elems = Vec::with_capacity(*n);
                    for _ in 0..*n {
                        elems.push(self.pop());
                    }
                    elems.reverse(); // se sacaron en orden inverso
                    // M98.5: un literal con TODOS los elementos int nace especializado (8 B/elem).
                    let h = self.cur.heap.allocate(specialize_array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Index => {
                    let i = self.pop_int();
                    let base = self.pop();
                    let (l, c) = pos!();
                    self.do_index(base, i, l, c)?;
                }
                // MM2 (ronda 4, bench matrixmul): las formas fusionadas de la indexación. Misma
                // semántica que Index (comparten `do_index`); solo cambia de dónde salen base/índice.
                OpCode::IndexLL(s, t) => {
                    let arr = self.get_local(base, *s);
                    let HeapValue::Int(i) = self.get_local(base, *t) else {
                        unreachable!("the checker guarantees an int index");
                    };
                    let (l, c) = pos!();
                    self.do_index(arr, i, l, c)?;
                }
                OpCode::IndexLocal(t) => {
                    let arr = self.pop();
                    let HeapValue::Int(i) = self.get_local(base, *t) else {
                        unreachable!("the checker guarantees an int index");
                    };
                    let (l, c) = pos!();
                    self.do_index(arr, i, l, c)?;
                }
                OpCode::SetIndex => {
                    let v = self.pop();
                    let i = self.pop_int();
                    let h = self.pop_obj();
                    // M98.5: camino nativo del IntArray si el valor es Int (el checker lo garantiza
                    // para [int]; cualquier otra cosa degrada y sigue por el genérico).
                    if let (Obj::IntArray(xs), HeapValue::Int(n)) = (self.cur.heap.get_mut(h), &v) {
                        let idx = bounds_check(i, xs.len(), pos!().0, pos!().1)?;
                        xs[idx] = *n;
                    } else if let (Obj::FloatArray(xs), HeapValue::Float(f)) = (self.cur.heap.get_mut(h), &v) {
                        let idx = bounds_check(i, xs.len(), pos!().0, pos!().1)?;
                        xs[idx] = *f;
                    } else {
                        let idx = bounds_check(i, self.as_array(h).len(), pos!().0, pos!().1)?;
                        self.as_array_mut(h)[idx] = v;
                    }
                }
                OpCode::Len => {
                    // M11.1a: len de arreglo o string; M13.1: len de Map (nº de entradas).
                    let len = match self.pop() {
                        // M90.6: ASCII → nº de chars == nº de bytes (O(1) tras el is_ascii vectorizado).
                        HeapValue::Str(s) => {
                            str_cache::char_len(&s) as i64 // M213: len por caracteres, cacheado
                        }
                        // M16.1a: len de bytes = nº de octetos.
                        HeapValue::Bytes(b) => b.len() as i64,
                        HeapValue::Obj(h) => match self.cur.heap.get(h) {
                            Obj::Array(v) => v.len() as i64,
                            Obj::IntArray(v) => v.len() as i64, // M98.5
                            Obj::FloatArray(v) => v.len() as i64, // MM3
                            Obj::Map(m) => m.len() as i64,
                            _ => unreachable!("the checker guarantees an array or Map"),
                        },
                        _ => unreachable!("the checker guarantees an array, string, Map or bytes"),
                    };
                    self.push(HeapValue::Int(len));
                }
                // M27.4: conversión numérica `as` (según el valor en runtime + destino).
                OpCode::Cast(target) => {
                    let v = self.pop();
                    let out = match (&v, target) {
                        (HeapValue::Int(n), CastTarget::Float) => HeapValue::Float(*n as f64),
                        (HeapValue::Float(f), CastTarget::Int) => HeapValue::Int(*f as i64),
                        (HeapValue::Char(c), CastTarget::Int) => HeapValue::Int(*c as i64),
                        (HeapValue::Int(n), CastTarget::Char) => {
                            match u32::try_from(*n).ok().and_then(char::from_u32) {
                                Some(c) => HeapValue::Char(c),
                                None => {
                                    return Err(runtime_error(pos!().0, pos!().1,
                                        &format!("{} is not a valid Unicode character for 'as char'", n)));
                                }
                            }
                        }
                        // M28.3: conversiones de/hacia enteros sin signo con tamaño (enmascaran al ancho).
                        (HeapValue::Int(n), CastTarget::UInt(w)) => uint_heap(*n as u64, *w),
                        (HeapValue::UInt(n, _), CastTarget::Int) => HeapValue::Int(*n as i64),
                        (HeapValue::UInt(n, _), CastTarget::UInt(w)) => uint_heap(*n, *w),
                        (HeapValue::UInt(n, _), CastTarget::Float) => HeapValue::Float(*n as f64),
                        (HeapValue::Float(f), CastTarget::UInt(w)) => uint_heap(*f as i64 as u64, *w),
                        (HeapValue::Char(c), CastTarget::UInt(w)) => uint_heap(*c as u64, *w),
                        _ => v, // identidad
                    };
                    self.push(out);
                }
                // --- Mapas Map<K,V> (M13.1) ---
                OpCode::MapNew => {
                    let h = self.cur.heap.allocate(Obj::Map(Default::default()));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::MapInsert => {
                    let v = self.pop();
                    let k = self.pop_key();
                    let h = self.pop_obj();
                    match self.cur.heap.get_mut(h) {
                        Obj::Map(m) => { m.insert(k, v); }
                        _ => unreachable!("the checker guarantees a Map"),
                    }
                    self.push(HeapValue::Unit);
                }
                OpCode::MapContainsKey => {
                    let k = self.pop_key();
                    let h = self.pop_obj();
                    let present = match self.cur.heap.get(h) {
                        Obj::Map(m) => m.contains_key(&k),
                        _ => unreachable!("the checker guarantees a Map"),
                    };
                    self.push(HeapValue::Bool(present));
                }
                OpCode::MapGet => {
                    // Primitivo: [] o [v]; el prelude lo envuelve en Option<V>.
                    let k = self.pop_key();
                    let h = self.pop_obj();
                    let elems = match self.cur.heap.get(h) {
                        Obj::Map(m) => match m.get(&k) {
                            Some(v) => vec![v.clone()],
                            None => vec![],
                        },
                        _ => unreachable!("the checker guarantees a Map"),
                    };
                    let arr = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(arr));
                }
                OpCode::MapGetOr => {
                    // P0.2: get-or-default SIN alocar. Args apilados (map, key, default) → cima = default.
                    let d = self.pop();
                    let k = self.pop_key();
                    let h = self.pop_obj();
                    let v = match self.cur.heap.get(h) {
                        Obj::Map(m) => m.get(&k).cloned().unwrap_or(d),
                        _ => unreachable!("the checker guarantees a Map"),
                    };
                    self.push(v);
                }
                OpCode::MapAdd => {
                    // P0.3: upsert acumulativo en UN lookup (entry-API). Args (map, key, delta) → cima = delta.
                    use std::collections::hash_map::Entry;
                    let delta = self.pop();
                    let k = self.pop_key();
                    let h = self.pop_obj();
                    let (l, c) = pos!();
                    let ovf = || runtime_error(l, c, "arithmetic overflow on int");
                    match self.cur.heap.get_mut(h) {
                        Obj::Map(m) => match m.entry(k) {
                            Entry::Occupied(mut e) => {
                                let nv = match (e.get(), &delta) {
                                    (HeapValue::Int(a), HeapValue::Int(b)) => HeapValue::Int(a.checked_add(*b).ok_or_else(ovf)?),
                                    (HeapValue::Float(a), HeapValue::Float(b)) => HeapValue::Float(a + b),
                                    _ => unreachable!("the checker guarantees int/float map value + matching delta"),
                                };
                                e.insert(nv);
                            }
                            // Ausente: m[k] = delta (0 + delta).
                            Entry::Vacant(e) => { e.insert(delta); }
                        },
                        _ => unreachable!("the checker guarantees a Map"),
                    }
                    self.push(HeapValue::Unit);
                }
                OpCode::MapRemove => {
                    // M13.1b: quita la clave; [] o [v]. El prelude → Option<V>.
                    let k = self.pop_key();
                    let h = self.pop_obj();
                    let elems = match self.cur.heap.get_mut(h) {
                        Obj::Map(m) => match m.remove(&k) {
                            Some(v) => vec![v],
                            None => vec![],
                        },
                        _ => unreachable!("the checker guarantees a Map"),
                    };
                    let arr = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(arr));
                }
                OpCode::MapKeys => {
                    // M13.1b: claves ordenadas (determinista).
                    let h = self.pop_obj();
                    let mut ks: Vec<MapKey> = match self.cur.heap.get(h) {
                        Obj::Map(m) => m.keys().cloned().collect(),
                        _ => unreachable!("the checker guarantees a Map"),
                    };
                    ks.sort();
                    let elems: Vec<HeapValue> = ks.iter().map(|k| key_to_heap(&mut self.cur.heap, k)).collect();
                    let arr = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(arr));
                }
                OpCode::MapValues => {
                    // M13.1b: valores en orden de clave ordenada (casa con keys).
                    let h = self.pop_obj();
                    let elems: Vec<HeapValue> = match self.cur.heap.get(h) {
                        Obj::Map(m) => {
                            let mut pairs: Vec<(&MapKey, &HeapValue)> = m.iter().collect();
                            pairs.sort_by(|a, b| a.0.cmp(b.0));
                            pairs.iter().map(|(_, v)| (*v).clone()).collect()
                        }
                        _ => unreachable!("the checker guarantees a Map"),
                    };
                    let arr = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(arr));
                }
                OpCode::Push => {
                    let v = self.pop();
                    let h = self.pop_obj();
                    // M98.5: caminos nativos — push de Int sobre IntArray, y PROMOCIÓN del arreglo
                    // genérico VACÍO al recibir su primer Int (el patrón `var xs = []; … push`).
                    // Cualquier otra combinación degrada (si hace falta) y sigue por el genérico.
                    match (self.cur.heap.get_mut(h), &v) {
                        (Obj::IntArray(xs), HeapValue::Int(n)) => xs.push(*n),
                        (Obj::Array(xs), HeapValue::Int(n)) if xs.is_empty() => {
                            *self.cur.heap.get_mut(h) = Obj::IntArray(vec![*n]);
                        }
                        // MM3: gemelo de floats (push nativo + promoción del vacío).
                        (Obj::FloatArray(xs), HeapValue::Float(f)) => xs.push(*f),
                        (Obj::Array(xs), HeapValue::Float(f)) if xs.is_empty() => {
                            *self.cur.heap.get_mut(h) = Obj::FloatArray(vec![*f]);
                        }
                        _ => self.as_array_mut(h).push(v),
                    }
                    self.push(HeapValue::Unit);
                }

                // --- Concurrencia: CSP sobre la VM (M12.1) ---
                OpCode::Spawn | OpCode::SpawnDiscard | OpCode::SpawnIsolated | OpCode::SpawnLocal => {
                    // Saca el valor-función; crea una fibra nueva que lo ejecuta (0 args), le asigna una
                    // Task<T> (M12.3) y la encola. Si hay un scope activo, adscribe la tarea a él.
                    // M98.1: `SpawnDiscard` (fire-and-forget fuera de scope) NO aloja Task — no hay
                    // quién la consuma y la entrada quedaría retenida para siempre (la fuga de M98).
                    let discard = matches!(instr, OpCode::SpawnDiscard);
                    // M296: la hija hereda el dominio de handles del padre, o estrena uno.
                    let domain = if matches!(instr, OpCode::SpawnIsolated) { crate::builtins::fresh_domain() } else { self.cur.domain };
                    let (fn_idx, upvalues) = match self.pop() {
                        HeapValue::Function(i) => (i, Vec::new()),
                        HeapValue::Obj(h) => match self.cur.heap.get(h) {
                            Obj::Closure(c) => (c.index, c.upvalues.clone()),
                            _ => unreachable!("the checker guarantees a function"),
                        },
                        _ => unreachable!("the checker guarantees a function"),
                    };
                    // M38.1b-2: la fibra hija tiene su PROPIO heap; las capturas (upvalues) del closure
                    // viven en el heap del spawner → se transfieren al heap nuevo (aislamiento por actores).
                    // Esto es thread-local (usa `self.cur.heap`/`self.locals_pool`) → sin lock.
                    let mut new_heap = Heap::new();
                    let mut remap = HashMap::new();
                    let upvalues: Vec<Handle> = upvalues.iter()
                        .map(|&up| transfer_obj(&self.cur.heap, &mut new_heap, up, &mut remap))
                        .collect();
                    let mut child_locals: Vec<Local> = Vec::new();
                    // Las celdas de los locales CAPTURADOS de la hija se alojan en el heap de la HIJA
                    // (`new_heap`), no en el del spawner: son raíces de la fibra hija desde su primer
                    // punto seguro y hasta que el `InitLocal` del slot estrene celda propia. Con el heap
                    // del spawner, ese handle cruzaba heaps y el `mark` de la hija lo resolvía contra su
                    // propia tabla de slots — objeto ajeno si el índice cabía, `index out of bounds` si no.
                    build_locals(self.program, &mut new_heap, &mut child_locals, fn_idx);
                    let frame = CallFrame { function: fn_idx, ip: 0, locals_base: 0, upvalues, stack_base: 0 };
                    // M38.3b paso 3: alojar la Task y encolar la fibra hija en UN solo lock (bajo M:N real,
                    // dos `self.sched()` —len y push— tendrían un TOCTOU en el id de la tarea).
                    // M98.1: fire-and-forget fuera de scope → fibra sin Task (nada que retener).
                    // Dentro de un scope, SpawnDiscard aloja igual (el scope la rastrea y consume).
                    let needs_task = !discard || !self.cur.scopes.is_empty();
                    let task = {
                        let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                        let task = if needs_task {
                            Some(sh.alloc_task()) // M98.1: slot con generación (reusa libres)
                        } else {
                            None
                        };
                        sh.ready.push_back(Fiber {
                            floor: 0,
                            frames: vec![frame], stack: Vec::new(), locals: child_locals, heap: new_heap, is_main: false,
                            task, scopes: Vec::new(), unit_enums: Default::default(), const_cache: Vec::new(),
                            try_markers: Vec::new(), pending_error: None, prof: Default::default(), domain,
                            select_deadline: None, select_timed_out: false, tls_wait: None,
                        });
                        if profile::enabled() {
                            profile::note_fiber();
                        }
                        task
                    };
                    if let (Some(task), Some(scope)) = (task, self.cur.scopes.last_mut()) {
                        scope.children.push(task); // M12.3: adscribe la tarea al scope activo
                    }
                    if discard {
                        self.push(HeapValue::Unit); // el Pop que sigue lo descarta
                    } else {
                        self.push(HeapValue::Task(task.expect("Spawn always allocates")));
                    }
                }
                OpCode::WorkerId => {
                    let id = VM_WORKER.with(|w| w.get());
                    self.push(HeapValue::Int(id));
                }
                OpCode::WorkerCount => {
                    let n = VM_WORKER_COUNT.load(std::sync::atomic::Ordering::Relaxed).max(1) as i64;
                    self.push(HeapValue::Int(n));
                }
                OpCode::Signals => {
                    // M88.1: el canal de señales del SO — SINGLETON del proceso (la primera
                    // llamada crea el canal + instala el self-pipe y los handlers; las demás
                    // devuelven el mismo canal). El fd entra al poller vía io_wait.
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    if sh.signal_chan.is_none() {
                        let fd = match crate::builtins::signals_install() {
                            Ok(fd) => fd,
                            Err(e) => return Err(runtime_error(pos!().0, pos!().1, &e)),
                        };
                        let id = sh.alloc_channel(None); // M98.3: slot con generación
                        sh.signal_chan = Some(id);
                        sh.signal_fd = fd;
                    }
                    let id = sh.signal_chan.expect("just created");
                    drop(sh);
                    self.push(HeapValue::Channel(id));
                }
                OpCode::ChannelNew => {
                    // channel() sin argumentos → canal NO acotado (cap = None). M38.1b: en el host.
                    // M38.3b paso 3: id + push en UN solo lock (TOCTOU bajo M:N real).
                    let id = {
                        let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                        let id = sh.alloc_channel(None); // M98.3: slot con generación
                        id
                    };
                    self.push(HeapValue::Channel(id));
                }
                OpCode::ChannelNewBounded => {
                    // channel(n) → canal acotado a la capacidad n ≥ 0 (n = 0 rendezvous), M12.2.
                    let n = match self.pop() {
                        HeapValue::Int(n) => n,
                        _ => unreachable!("the checker guarantees an int"),
                    };
                    if n < 0 {
                        return Err(runtime_error(pos!().0, pos!().1, "a channel capacity cannot be negative"));
                    }
                    let id = {
                        let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                        let id = sh.alloc_channel(Some(n as usize)); // M98.3
                        id
                    };
                    self.push(HeapValue::Channel(id));
                }
                OpCode::ChanSend => {
                    let v = self.pop();
                    let h = self.pop_channel();
                    // M38.3b paso 2: un ÚNICO lock por handler (lock-once). Se bloquea `self.shared`
                    // DIRECTAMENTE (no vía `self.sched()`, que tomaría `&self` entero) para que el guard
                    // preste solo el campo `self.shared`; así `self.cur.*` (campo disjunto) sigue accesible
                    // bajo el guard sostenido.
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    // M98.3: un handle stale (canal liberado = cerrado y drenado) responde como cerrado.
                    let (closed, len, cap) = match sh.chan(h) {
                        Some(c) => (c.closed, c.queue.len(), c.cap),
                        None => (true, 0, None),
                    };
                    if closed {
                        return Err(runtime_error(pos!().0, pos!().1, "send on a closed channel"));
                    }
                    // IDEAS §131: un envío a un canal sin búfer es una cita con el receptor, y
                    // dentro de un callback de la FFI no se puede esperar a nadie. Es error
                    // aunque haya un receptor aparcado: el nativo no puede entregarle el valor
                    // sin ceder, y los dos motores deben decir lo mismo.
                    if cap == Some(0) && self.cur.floor != 0 {
                        return Err(runtime_error(pos!().0, pos!().1, crate::ffi::BLOCKING_IN_CALLBACK));
                    }
                    // (1) ¿Hay un receptor bloqueado en este canal? Entrégaselo directo (rendezvous) y
                    // despiértalo (el primero, FIFO → determinista).
                    if let Some(pos) = sh.parked.iter().position(
                        |p| p.on == h && matches!(p.waiting, Waiting::Recv))
                    {
                        let parked = sh.parked.remove(pos);
                        Self::wake_recv(&self.cur, &mut sh, parked.fiber, vec![v]);
                        self.cur.stack.push(HeapValue::Unit);
                    } else if cap.is_none() || len < cap.unwrap() {
                        // (2) Hay hueco (no acotado, o len < cap) → encola y sigue. M38.1b-2: el valor se
                        // transfiere del heap de la fibra al heap del canal (en tránsito). (El canal está
                        // vivo: si fuera stale habríamos errado arriba como cerrado.)
                        let ch = sh.chan_mut(h).expect("live: stale handles error above as closed");
                        let mut ch_heap = std::mem::take(&mut ch.heap);
                        let v2 = transfer_value(&self.cur.heap, &mut ch_heap, &v, &mut HashMap::new());
                        let ch = sh.chan_mut(h).expect("live: stale handles error above as closed");
                        ch.heap = ch_heap;
                        ch.queue.push_back(v2);
                        Self::wake_select_waiters(&mut sh, h); // M12.4: el canal ya tiene valor → listo para un select
                        self.cur.stack.push(HeapValue::Unit);
                    } else {
                        // (3) Cola llena (acotado) → BLOQUEAR al emisor (backpressure, M12.2). Guarda la
                        // fibra con el valor pendiente; al despertarla, `wake_sender` le deja unit (el
                        // resultado de `send`) en la pila y continúa tras el ChanSend.
                        let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                        sh.parked.push(Parked { on: h, fiber, waiting: Waiting::Send(v) });
                        // M12.4: un emisor bloqueado vuelve al canal "listo" para un select (un recv lo
                        // tomaría); despierta a los selectores que lo esperan.
                        Self::wake_select_waiters(&mut sh, h);
                        sh.running -= 1; // este emisor se bloqueó → worker ocioso
                        drop(sh);
                        let (l, c2) = pos!();
                        if !self.poll_next(l, c2)? { self.stop = true; }
                    }
                }
                OpCode::ChanRecv => {
                    let h = self.pop_channel();
                    // M38.3b paso 2: lock-once (ver ChanSend).
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    // M98.3: un handle stale (canal liberado = cerrado y drenado) responde como
                    // cerrado y vacío → None ([]).
                    if sh.chan(h).is_none() {
                        drop(sh);
                        let arr = self.cur.heap.allocate(Obj::Array(Vec::new()));
                        self.cur.stack.push(HeapValue::Obj(arr));
                        return Ok(None);
                    }
                    // (1) ¿Valor en la cola? Sácalo; al liberar un hueco, si hay un emisor bloqueado en este
                    // canal, su valor entra a la cola (ya hay sitio) y se le despierta.
                    let from_queue = sh.chan_mut(h).expect("just checked live").queue.pop_front();
                    if let Some(v) = from_queue {
                        // M38.1b-2: el valor viene del heap del canal → se transfiere al heap del receptor.
                        // Si la cola queda vacía, el heap del canal se limpia (nadie referencia sus objetos).
                        let ch = sh.chan_mut(h).expect("just checked live");
                        let ch_heap = std::mem::take(&mut ch.heap);
                        let v2 = transfer_value(&ch_heap, &mut self.cur.heap, &v, &mut HashMap::new());
                        let ch = sh.chan_mut(h).expect("just checked live");
                        if !ch.queue.is_empty() {
                            ch.heap = ch_heap; // aún hay valores en tránsito → conserva el heap
                        } // si no, `ch_heap` se descarta (limpieza)
                        // M98.3: este recv acaba de DRENAR un canal ya cerrado → libéralo (nadie puede
                        // volver a encolar: send sobre cerrado es error; los recv futuros ven el handle
                        // stale y devuelven None, indistinguible de cerrado+vacío).
                        if ch.closed && ch.queue.is_empty() {
                            sh.free_channel(h);
                        } else {
                            Self::wake_blocked_sender(&mut sh, h);
                        }
                        let arr = self.cur.heap.allocate(Obj::Array(vec![v2]));
                        self.cur.stack.push(HeapValue::Obj(arr));
                        return Ok(None);
                    }
                    // (2) Cola vacía: ¿hay un emisor bloqueado? (canal lleno con cap > 0, o rendezvous
                    // cap = 0). Toma su valor directo y despiértalo.
                    if let Some(pos) = sh.parked.iter().position(
                        |p| p.on == h && matches!(p.waiting, Waiting::Send(_)))
                    {
                        let parked = sh.parked.remove(pos);
                        let sv = match parked.waiting {
                            Waiting::Send(sv) => sv,
                            _ => unreachable!(),
                        };
                        // M38.1b-2: el valor del emisor bloqueado vive en el heap de SU fibra (aparcada) →
                        // se transfiere al heap del receptor antes de despertar al emisor.
                        let sv2 = transfer_value(&parked.fiber.heap, &mut self.cur.heap, &sv, &mut HashMap::new());
                        Self::wake_sender(&mut sh, parked.fiber);
                        let arr = self.cur.heap.allocate(Obj::Array(vec![sv2]));
                        self.cur.stack.push(HeapValue::Obj(arr));
                        return Ok(None);
                    }
                    // (3) Cola vacía y sin emisores: cerrado → None ([]); abierto → bloquear (Recv).
                    let closed = sh.chan(h).expect("just checked live").closed;
                    if closed {
                        // M98.3: cerrado y vacío → liberable (los recv futuros ven stale → mismo None).
                        sh.free_channel(h);
                        let arr = self.cur.heap.allocate(Obj::Array(Vec::new()));
                        self.cur.stack.push(HeapValue::Obj(arr));
                    } else {
                        // Bloquear: guardar la fibra actual (ip ya apunta tras el ChanRecv → al
                        // despertarla, el `wake_recv` le deja el `[T]` en la pila y continúa) y conmutar.
                        let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                        sh.parked.push(Parked { on: h, fiber, waiting: Waiting::Recv });
                        sh.running -= 1; // este receptor se bloqueó → worker ocioso
                        drop(sh);
                        let (l, c2) = pos!();
                        if !self.poll_next(l, c2)? { self.stop = true; }
                    }
                }
                OpCode::ChanTrySend => {
                    // M190: envío NO bloqueante. Réplica de ChanSend salvo que cerrado/liberado y cola
                    // llena devuelven `false` en vez de fallar o aparcar; entregado o encolado → `true`.
                    let v = self.pop();
                    let h = self.pop_channel();
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    let (closed, len, cap) = match sh.chan(h) {
                        Some(c) => (c.closed, c.queue.len(), c.cap),
                        None => (true, 0, None),
                    };
                    if closed {
                        drop(sh);
                        self.cur.stack.push(HeapValue::Bool(false));
                        return Ok(None);
                    }
                    if let Some(pos) = sh.parked.iter().position(
                        |p| p.on == h && matches!(p.waiting, Waiting::Recv))
                    {
                        let parked = sh.parked.remove(pos);
                        Self::wake_recv(&self.cur, &mut sh, parked.fiber, vec![v]);
                        drop(sh);
                        self.cur.stack.push(HeapValue::Bool(true));
                    } else if cap.is_none() || len < cap.unwrap() {
                        let ch = sh.chan_mut(h).expect("live: closed handled above");
                        let mut ch_heap = std::mem::take(&mut ch.heap);
                        let v2 = transfer_value(&self.cur.heap, &mut ch_heap, &v, &mut HashMap::new());
                        let ch = sh.chan_mut(h).expect("live: closed handled above");
                        ch.heap = ch_heap;
                        ch.queue.push_back(v2);
                        Self::wake_select_waiters(&mut sh, h);
                        drop(sh);
                        self.cur.stack.push(HeapValue::Bool(true));
                    } else {
                        drop(sh);
                        self.cur.stack.push(HeapValue::Bool(false));
                    }
                }
                OpCode::ChanTryRecv => {
                    // M116: recepción NO bloqueante. Réplica de ChanRecv salvo el paso (3): en vez de
                    // bloquear, un canal abierto y vacío devuelve `Received.Empty`. Cerrado → `Closed`;
                    // valor en cola o emisor bloqueado → `Got(v)` (drena y despierta al emisor, igual).
                    let h = self.pop_channel();
                    let (l, c2) = pos!();
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    Self::deliver_pending_signals(&mut sh); // #392
                    // Handle stale (canal liberado = cerrado y drenado) → Closed, como recv da None.
                    if sh.chan(h).is_none() {
                        drop(sh);
                        self.push_received_unit("Closed", l, c2)?;
                        return Ok(None);
                    }
                    // (1) Valor en la cola.
                    let from_queue = sh.chan_mut(h).expect("just checked live").queue.pop_front();
                    if let Some(v) = from_queue {
                        let ch = sh.chan_mut(h).expect("just checked live");
                        let ch_heap = std::mem::take(&mut ch.heap);
                        let v2 = transfer_value(&ch_heap, &mut self.cur.heap, &v, &mut HashMap::new());
                        let ch = sh.chan_mut(h).expect("just checked live");
                        if !ch.queue.is_empty() {
                            ch.heap = ch_heap;
                        }
                        if ch.closed && ch.queue.is_empty() {
                            sh.free_channel(h);
                        } else {
                            Self::wake_blocked_sender(&mut sh, h);
                        }
                        drop(sh);
                        self.push_received_got(v2, l, c2)?;
                        return Ok(None);
                    }
                    // (2) Cola vacía: ¿emisor bloqueado? (canal lleno cap > 0, o rendezvous cap = 0).
                    if let Some(pos) = sh.parked.iter().position(
                        |p| p.on == h && matches!(p.waiting, Waiting::Send(_)))
                    {
                        let parked = sh.parked.remove(pos);
                        let sv = match parked.waiting {
                            Waiting::Send(sv) => sv,
                            _ => unreachable!(),
                        };
                        let sv2 = transfer_value(&parked.fiber.heap, &mut self.cur.heap, &sv, &mut HashMap::new());
                        Self::wake_sender(&mut sh, parked.fiber);
                        drop(sh);
                        self.push_received_got(sv2, l, c2)?;
                        return Ok(None);
                    }
                    // (3) Vacío y sin emisores: cerrado → Closed (liberable); abierto → Empty (NO bloquea).
                    let closed = sh.chan(h).expect("just checked live").closed;
                    if closed {
                        sh.free_channel(h);
                        drop(sh);
                        self.push_received_unit("Closed", l, c2)?;
                    } else {
                        drop(sh);
                        self.push_received_unit("Empty", l, c2)?;
                    }
                }
                OpCode::TaskJoin => {
                    // Une una tarea (M12.3): si terminó, su valor; si falló, re-lanza; si pendiente, bloquea.
                    // M38.3b paso 3: UN solo guard a través de leer-estado + aparcar (bajo M:N real, leer
                    // Pending y luego aparcar en dos locks separados perdería el wake si la tarea completa en
                    // medio → cuelgue).
                    let t = self.pop_task();
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    // M98.1: `join` CONSUME la tarea (libera su slot y el heap del resultado). Un handle
                    // stale (ya consumida por otro join/try_join, o por el cierre de su scope) → error.
                    let outcome = match sh.task(t) {
                        None => {
                            drop(sh);
                            return Err(runtime_error(pos!().0, pos!().1, TASK_CONSUMED));
                        }
                        Some(vt) => match &vt.state {
                            TaskState::Done(v) => Some(Ok(v.clone())),
                            TaskState::Failed(msg) => Some(Err(msg.clone())),
                            TaskState::Pending => None,
                        },
                    };
                    match outcome {
                        Some(Ok(v)) => {
                            // M38.1b-2: el valor de Done vive en el heap de la tarea → al heap del que
                            // la une. M98.1: se consume el slot; su heap se suelta al salir del bloque.
                            let vt = sh.take_task(t).expect("just read as Done");
                            let v2 = transfer_value(&vt.heap, &mut self.cur.heap, &v, &mut HashMap::new());
                            drop(sh);
                            self.push(v2);
                        }
                        Some(Err(msg)) => {
                            sh.take_task(t); // consumida también al re-lanzar
                            drop(sh);
                            return Err(runtime_error(pos!().0, pos!().1, &msg));
                        }
                        None => {
                            // Bloquear: re-empuja el id (lo sacamos arriba) y rebobina el ip al
                            // TaskJoin, para que al despertar (con la tarea ya Done/Failed) lo re-ejecute.
                            self.cur.stack.push(HeapValue::Task(t)); // no `self.push` (guard sostenido)
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            sh.parked.push(Parked { on: t, fiber, waiting: Waiting::Join });
                            sh.running -= 1;
                            drop(sh);
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                OpCode::TaskFailed => {
                    // __task_failed (M56.5): espera a que la tarea termine y empuja `[]` (bien) o
                    // `[msg]` (falló) — el fallo como VALOR, sin re-lanzar. Es la base de `try_join`
                    // del prelude (que reusa `join` para el valor, ya sin bloquear). Mismo esquema de
                    // guard único + park que TaskJoin.
                    let t = self.pop_task();
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    let outcome = match sh.task(t) {
                        None => {
                            drop(sh);
                            return Err(runtime_error(pos!().0, pos!().1, TASK_CONSUMED));
                        }
                        Some(vt) => match &vt.state {
                            TaskState::Done(_) => Some(None),
                            TaskState::Failed(msg) => Some(Some(msg.clone())),
                            TaskState::Pending => None,
                        },
                    };
                    match outcome {
                        Some(failed) => {
                            // M97.1/M98.1: observar un fallo lo CONSUME (libera el slot) → queda
                            // manejado: el ScopeEnd del scope dueño lo salta (handle stale), ni
                            // cancela hermanas ni re-lanza. En Done NO se consume: el envoltorio
                            // `try_join` del prelude hace `join(t)` a continuación para el valor.
                            if failed.is_some() {
                                sh.take_task(t);
                            }
                            drop(sh);
                            let elems = match failed {
                                None => Vec::new(),
                                Some(msg) => vec![HeapValue::Str(msg.into())],
                            };
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        None => {
                            // Bloquear hasta que termine, como TaskJoin (re-empuja el handle y rebobina).
                            self.cur.stack.push(HeapValue::Task(t)); // no `self.push` (guard sostenido)
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            sh.parked.push(Parked { on: t, fiber, waiting: Waiting::Join });
                            sh.running -= 1;
                            drop(sh);
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                OpCode::ScopeBegin => {
                    // Abre un scope (M12.3): las tareas spawneadas mientras esté activo se le adscriben.
                    self.cur.scopes.push(ScopeFrame { children: Vec::new(), procs: Vec::new() });
                }
                OpCode::ScopeEnd => {
                    // Cierra el scope: el valor del cuerpo (R) ya está en la pila.
                    // M38.3b paso 3: UN solo guard a través de comprobar-fallo/pendiente + aparcar (como
                    // TaskJoin: evita perder el wake si una hija completa entre el chequeo y el park).
                    let children: Vec<usize> =
                        self.cur.scopes.last().expect("ScopeEnd without ScopeBegin").children.clone();
                    // M357 (raylb L15): un scope cuyo cuerpo devuelve `Result.Err` es un scope FALLIDO
                    // para sus procesos del SO — se matan y cosechan ANTES de unir las fibras. Sin esto
                    // el scope esperaba a la bomba de salida del hijo, que no acaba hasta que el hijo
                    // muere: un error temprano colgaba el scope lo que viviera el proceso (para siempre,
                    // si era un servidor). Las fibras no se cancelan: ven el EOF y terminan solas.
                    // Idempotente en la re-ejecución tras aparcar (la lista se vacía).
                    if self.scope_result_is_err()
                        && let Some(scope) = self.cur.scopes.last_mut()
                    {
                        for h in std::mem::take(&mut scope.procs) { crate::builtins::proc_kill_and_reap(h); }
                    }
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    // (1) ¿Alguna hija FALLÓ? Cancela a las hermanas que sigan pendientes y propaga el fallo
                    // ORIGINAL de inmediato, sin esperar a las demás (M12.5: cancelación de hermanas).
                    // M97.1/M98.1: un fallo ya OBSERVADO con `try_join` fue CONSUMIDO (slot liberado) →
                    // el handle es stale y `sh.task` da None → se salta (manejado, ni cancela ni re-lanza).
                    let failure = children.iter().find_map(|&c| match sh.task(c).map(|vt| &vt.state) {
                        Some(TaskState::Failed(msg)) => Some(msg.clone()),
                        _ => None,
                    });
                    if let Some(msg) = failure {
                        for &c in &children {
                            Self::cancel_task(&mut sh, c); // ignora las no-pendientes (la que falló, las Done)
                        }
                        // M98.1: el scope CONSUME a sus hijas al cerrar (también en el camino de fallo;
                        // las canceladas-aún-corriendo escriben luego sobre un handle stale y se ignora).
                        for &c in &children {
                            sh.take_task(c);
                        }
                        // 2e: el fallo del scope arrastra también a sus procesos del SO (KILL al
                        // grupo + cosecha; no-op sobre los ya esperados).
                        if let Some(scope) = self.cur.scopes.last() {
                            for &h in &scope.procs { crate::builtins::proc_kill_and_reap(h); }
                        }
                        drop(sh);
                        self.cur.scopes.pop();
                        return Err(runtime_error(pos!().0, pos!().1, &msg));
                    }
                    // (2) ¿Alguna pendiente? Rebobina a ScopeEnd y bloquéate (al despertar re-escanea).
                    let pending = children.iter().copied().find(|&c|
                        matches!(sh.task(c).map(|vt| &vt.state), Some(TaskState::Pending)));
                    if let Some(c) = pending {
                        self.cur.frames.last_mut().unwrap().ip -= 1;
                        let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                        sh.parked.push(Parked { on: c, fiber, waiting: Waiting::Join });
                        sh.running -= 1;
                        drop(sh);
                        let (l, c2) = pos!();
                        if !self.poll_next(l, c2)? { self.stop = true; }
                    } else {
                        // (3) Todas terminaron con éxito: desapila el scope. M98.1: el scope es el DUEÑO
                        // de sus hijas → consume las que nadie unió (fire-and-forget), liberando su slot
                        // y el heap del resultado descartado. Un `join` posterior sobre un handle que
                        // escapó del scope da el error TASK_CONSUMED (las hijas no sobreviven al scope).
                        for &c in &children {
                            sh.take_task(c);
                        }
                        // 2e: como con las tareas, los procesos del SO no sobreviven al scope: uno
                        // sin `wait()` (p. ej. demonizado, con sus pipes ya cerrados) se mata y
                        // cosecha aquí. El camino normal (wait() dentro del scope) es no-op.
                        if let Some(scope) = self.cur.scopes.last() {
                            for &h in &scope.procs { crate::builtins::proc_kill_and_reap(h); }
                        }
                        drop(sh);
                        self.cur.scopes.pop();
                    }
                }
                OpCode::Select => {
                    // Espera a que algún canal de la lista esté listo para recibir; devuelve su índice
                    // (el menor, determinista). Si ninguno lo está, bloquea esperando al conjunto (M12.4).
                    let arr = self.pop_obj();
                    let chans: Vec<usize> = match self.cur.heap.get(arr) {
                        Obj::Array(elems) => elems.iter().filter_map(|v| match v {
                            HeapValue::Channel(id) => Some(*id),
                            _ => None,
                        }).collect(),
                        _ => unreachable!("the checker guarantees an array of channels"),
                    };
                    // M38.3b paso 3: un ÚNICO guard sostenido a través del escaneo Y el park. Es reentrante-
                    // seguro (un solo lock, sin re-entrar `self.sched()`) y —clave bajo M:N real— atómico:
                    // escanear "ninguno listo" y aparcar deben ser indivisibles, o un canal que se vuelve
                    // listo entre medias dispararía `wake_select_waiters` antes de que estemos aparcados →
                    // wake perdido → cuelgue.
                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                    Self::deliver_pending_signals(&mut sh); // #392
                    let mut ready_idx = None;
                    for (i, &c) in chans.iter().enumerate() {
                        // M98.3: un handle stale (canal liberado) responde como cerrado → listo,
                        // igual que el canal cerrado de siempre (gotcha documentado de select).
                        let buffered_or_closed = match sh.chan(c) {
                            Some(ch) => !ch.queue.is_empty() || ch.closed,
                            None => true,
                        };
                        let has_sender = sh.parked.iter()
                            .any(|p| p.on == c && matches!(p.waiting, Waiting::Send(_)));
                        if buffered_or_closed || has_sender {
                            ready_idx = Some(i);
                            break;
                        }
                    }
                    match ready_idx {
                        Some(i) => {
                            drop(sh);
                            self.push(HeapValue::Int(i as i64));
                        }
                        None => {
                            // Ninguno listo: re-empuja el arreglo (lo sacamos arriba), rebobina el ip al
                            // Select y aparca esperando al conjunto (el handle del arreglo va en `on`).
                            self.cur.stack.push(HeapValue::Obj(arr)); // no `self.push` (guard sostenido)
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            sh.parked.push(Parked { on: arr, fiber, waiting: Waiting::Select });
                            sh.running -= 1;
                            drop(sh);
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                OpCode::SelectTimeout => {
                    // M116.1: select con PLAZO. Empuja `[i]` (índice listo) o `[]` (plazo vencido);
                    // el prelude lo envuelve en `Option<int>`. `ms <= 0` = poll no bloqueante. El
                    // deadline absoluto vive en la fibra (`select_deadline`, M357; persistente entre re-parks:
                    // un wake espurio no reinicia el plazo); `io_wait` lo expira marcando el timeout.
                    let ms = match self.pop() { HeapValue::Int(m) => m, _ => unreachable!("the checker guarantees an int") };
                    let arr = self.pop_obj();
                    let (l, c2) = pos!();
                    // ¿Marca de timeout de un aparcado anterior? (io_wait la puso al vencer el deadline.)
                    if std::mem::take(&mut self.cur.select_timed_out) {
                        let h = self.cur.heap.allocate(Obj::Array(Vec::new()));
                        self.push(HeapValue::Obj(h));
                    } else {
                        let chans: Vec<usize> = match self.cur.heap.get(arr) {
                            Obj::Array(elems) => elems.iter().filter_map(|v| match v {
                                HeapValue::Channel(id) => Some(*id),
                                _ => None,
                            }).collect(),
                            _ => unreachable!("the checker guarantees an array of channels"),
                        };
                        // Guard único a través del escaneo Y el park (atómico, como Select).
                        let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                        Self::deliver_pending_signals(&mut sh); // #392
                        let mut ready_idx = None;
                        for (i, &c) in chans.iter().enumerate() {
                            let buffered_or_closed = match sh.chan(c) {
                                Some(ch) => !ch.queue.is_empty() || ch.closed,
                                None => true,
                            };
                            let has_sender = sh.parked.iter()
                                .any(|p| p.on == c && matches!(p.waiting, Waiting::Send(_)));
                            if buffered_or_closed || has_sender {
                                ready_idx = Some(i);
                                break;
                            }
                        }
                        match ready_idx {
                            Some(i) => {
                                drop(sh);
                                self.cur.select_deadline = None; // resuelto por canal listo
                                let h = self.cur.heap.allocate(Obj::Array(vec![HeapValue::Int(i as i64)]));
                                self.push(HeapValue::Obj(h));
                            }
                            None => {
                                // El deadline absoluto: el guardado (re-park) o uno nuevo (primer aparcado).
                                if self.cur.select_deadline.is_none() {
                                    if ms <= 0 {
                                        // Poll puro: plazo inmediato, sin aparcar.
                                        drop(sh);
                                        let h = self.cur.heap.allocate(Obj::Array(Vec::new()));
                                        self.push(HeapValue::Obj(h));
                                        return Ok(None);
                                    }
                                    // Dentro de un callback de la FFI el aparcado de abajo falla:
                                    // el plazo no se guarda, o lo heredaría el siguiente select.
                                    if self.cur.floor == 0 {
                                        let d = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
                                        self.cur.select_deadline = Some(d);
                                    }
                                }
                                // Aparca: re-empuja arr y ms, rebobina el ip al SelectTimeout.
                                self.cur.stack.push(HeapValue::Obj(arr));
                                self.cur.stack.push(HeapValue::Int(ms));
                                self.cur.frames.last_mut().unwrap().ip -= 1;
                                let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                                sh.parked.push(Parked { on: arr, fiber, waiting: Waiting::Select });
                                sh.running -= 1;
                                drop(sh);
                                if !self.poll_next(l, c2)? { self.stop = true; }
                            }
                        }
                    }
                }

                // --- Stdlib de string (M11.1) ---
                OpCode::ToString => {
                    // Representación textual (la misma que `print`): coincide con el `Display`
                    // que usa el intérprete en `to_string`.
                    let v = self.pop();
                    // M233: primitivos sin `String` intermedio (un string ya es su propia
                    // representación: se comparte el Arc, cero asignaciones).
                    let s = match &v {
                        HeapValue::Str(s) => s.clone(),
                        HeapValue::Int(i) => int_to_str(*i),
                        _ => {
                            let s = format_value(&self.cur.heap, &self.program.structs, &self.program.enums, &v);
                            s.into()
                        }
                    };
                    self.push(HeapValue::Str(s));
                }
                OpCode::ConcatN(n) => {
                    // V2 (bench políglota): concatenación n-aria — un solo String con la capacidad
                    // EXACTA (frente a n−1 intermedios de la cadena de `Add`). Se opera sobre el
                    // tramo superior de la pila sin sacar los valores (cero Vec temporal).
                    let n = *n;
                    let start = self.cur.stack.len() - n;
                    let total: usize = self.cur.stack[start..].iter().map(|v| match v {
                        HeapValue::Str(s) => s.len(),
                        _ => unreachable!("the checker guarantees strings"),
                    }).sum();
                    // M233: una sola asignación (el Arc); el buffer por hilo evita el String.
                    let out = build_str(|b| {
                        b.reserve(total);
                        for v in &self.cur.stack[start..] {
                            if let HeapValue::Str(s) = v { b.push_str(s); }
                        }
                    });
                    self.cur.stack.truncate(start);
                    self.push(HeapValue::Str(out));
                }
                OpCode::SortPrim => {
                    // V5 (bench políglota): sort nativo de [int]/[string]/[char]. Devuelve un
                    // arreglo NUEVO (como el sort del prelude). Empates de primitivos son valores
                    // idénticos → sort_unstable es observacionalmente igual al merge sort estable.
                    let HeapValue::Obj(h) = self.pop() else {
                        unreachable!("the checker guarantees an array");
                    };
                    let sorted = match self.cur.heap.get(h) {
                        Obj::IntArray(v) => {
                            let mut s = v.clone();
                            s.sort_unstable();
                            Obj::IntArray(s)
                        }
                        Obj::Array(v) => {
                            let mut s = v.clone();
                            s.sort_unstable_by(|a, b| match (a, b) {
                                (HeapValue::Str(x), HeapValue::Str(y)) => x.cmp(y),
                                (HeapValue::Int(x), HeapValue::Int(y)) => x.cmp(y),
                                (HeapValue::Char(x), HeapValue::Char(y)) => x.cmp(y),
                                _ => unreachable!("the checker guarantees primitive elements"),
                            });
                            Obj::Array(s)
                        }
                        _ => unreachable!("the checker guarantees an array"),
                    };
                    let nh = self.cur.heap.allocate(sorted);
                    self.push(HeapValue::Obj(nh));
                }
                OpCode::Trim => match self.pop() {
                    HeapValue::Str(s) => self.push(HeapValue::Str(s.trim().into())),
                    _ => unreachable!("the checker guarantees a string"),
                },
                OpCode::Split => {
                    // El separador está encima del string (orden de los argumentos).
                    let sep = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Str(sep)) = (s, sep) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    // V3 (bench políglota) EVALUADA y DESCARTADA (22 jul, medido): ni el fast-path
                    // de patrón `char` para separador de 1 carácter (+9% MÁS LENTO: el `StrSearcher`
                    // de std ya acelera con memchr sobre el primer byte, mientras `CharSearcher`
                    // decodifica UTF-8 carácter a carácter) ni el preconteo para preasignar el Vec
                    // (+4%: el barrido extra cuesta más que los reallocs amortizados) ganan. El
                    // camino genérico de `str::split` es el rápido; no reabrir sin re-medir.
                    let parts: Vec<HeapValue> =
                        s.split(&*sep).map(|p| HeapValue::Str(p.into())).collect();
                    // El arreglo es un objeto del heap; los Str son inline, sin handles que rootear.
                    let h = self.cur.heap.allocate(Obj::Array(parts));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Chars => {
                    let s = match self.pop() {
                        HeapValue::Str(s) => s,
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let cs: Vec<HeapValue> = s.chars().map(HeapValue::Char).collect();
                    // El arreglo es un objeto del heap; los Char son inline, sin handles que rootear.
                    let h = self.cur.heap.allocate(Obj::Array(cs));
                    self.push(HeapValue::Obj(h));
                }
                // M40.3a: el code point Unicode de un char → int.
                OpCode::CharCode => {
                    let c = match self.pop() {
                        HeapValue::Char(c) => c,
                        _ => unreachable!("the checker guarantees a char"),
                    };
                    self.push(HeapValue::Int(c as i64));
                }
                // ray-surf #532: la clase Unicode del carácter.
                OpCode::CharIs => {
                    let kind = self.pop();
                    let c = self.pop();
                    let (HeapValue::Char(c), HeapValue::Str(kind)) = (c, kind) else {
                        unreachable!("the checker guarantees a char and a string");
                    };
                    self.push(HeapValue::Bool(crate::builtins::char_is(c, &kind)));
                }
                // M16.1b: los octetos UTF-8 del string → bytes (inline, no objeto del heap).
                OpCode::ToBytes => match self.pop() {
                    HeapValue::Str(s) => self.push(HeapValue::bytes(s.as_bytes().to_vec())),
                    _ => unreachable!("the checker guarantees a string"),
                },
                // M89.2: guardia — la cripto de ring en un binario sin la feature 'net-tls'
                // ABORTA con un error claro (nunca un hash vacío ni una firma que falla en
                // silencio). El TLS no va aquí: ya es falible (Result) y degrada como Err-valor
                // desde su stub (el programa puede hacer fallback, como con sqlite). Con la
                // feature activa el guard es false constante y el compilador elimina el brazo.
                OpCode::CryptoRandomBytes | OpCode::Sha256 | OpCode::Sha512 | OpCode::Sha1
                | OpCode::HasherNew | OpCode::HasherUpdate | OpCode::HasherFinal | OpCode::HasherClone
                | OpCode::HmacSha256 | OpCode::Hmac | OpCode::PkOp | OpCode::Ed25519PublicKey | OpCode::Ed25519Sign
                | OpCode::Ed25519Verify | OpCode::ChaChaPolySeal | OpCode::ChaChaPolyOpen
                | OpCode::X25519PublicKey | OpCode::X25519SharedSecret | OpCode::HkdfSha256
                | OpCode::Pbkdf2HmacSha256 | OpCode::ConstantTimeEq
                    if !crate::builtins::net_tls_available() =>
                {
                    let (l, c) = pos!();
                    return Err(runtime_error(l, c, crate::builtins::NET_TLS_UNAVAILABLE));
                }
                // M43: hashes de producción vía `ring` (helpers compartidos con el intérprete).
                // M68.2: aleatoriedad criptográfica (CSPRNG del SO).
                OpCode::CryptoRandomBytes => match self.pop() {
                    HeapValue::Int(n) => self.push(HeapValue::Bytes(crate::builtins::crypto_random_bytes(n).into())),
                    _ => unreachable!("the checker guarantees an int"),
                },
                OpCode::Sha256 => match self.pop() {
                    HeapValue::Bytes(b) => self.push(HeapValue::bytes(crate::builtins::sha256(&b))),
                    _ => unreachable!("the checker guarantees bytes"),
                },
                // rayblob #282: MD5 en Rust (antes raylang puro con una copia a `[int]`).
                OpCode::Md5 => match self.pop() {
                    HeapValue::Bytes(b) => self.push(HeapValue::bytes(crate::builtins::md5(&b))),
                    _ => unreachable!("the checker guarantees bytes"),
                },
                // raysql #299: formateo de float con modo; un modo desconocido es error de ejecución.
                OpCode::FormatFloat => {
                    let prec = self.pop_int();
                    let mode = self.pop();
                    let f = self.pop();
                    let (HeapValue::Float(f), HeapValue::Str(mode)) = (f, mode) else {
                        unreachable!("the checker guarantees (float, string)")
                    };
                    match crate::builtins::format_float(f, &mode, prec) {
                        Ok(s) => self.push(HeapValue::Str(s.into())),
                        Err(e) => {
                            let (l, c) = pos!();
                            return Err(runtime_error(l, c, &e));
                        }
                    }
                }
                // M126: hasher incremental — el estado vive en ray_runtime::crypto (compartido con
                // el nativo). Arreglos etiquetados; std/crypto los envuelve en Result.
                OpCode::PkOp => {
                    // M347: pop en orden inverso (c, b, a, op), misma etiqueta que bigint.
                    let c = self.pop();
                    let b = self.pop();
                    let a = self.pop();
                    let op = self.pop();
                    let elems = match (&op, &a, &b, &c) {
                        (HeapValue::Str(op), HeapValue::Bytes(a), HeapValue::Bytes(b), HeapValue::Bytes(c)) => {
                            match crate::builtins::pk_op(op, a, b, c) {
                                Ok(r) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(r)],
                                Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                            }
                        }
                        _ => unreachable!("the checker guarantees (string, bytes, bytes, bytes)"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::MidiOp => {
                    // M464: pop en orden inverso (id, name, op).
                    let id = self.pop();
                    let name = self.pop();
                    let op = self.pop();
                    let elems = match (&op, &name, &id) {
                        (HeapValue::Str(op), HeapValue::Str(name), HeapValue::Int(id)) => match crate::builtins::midi_op(op, name, *id) {
                            Ok(r) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(r)],
                            Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                        },
                        _ => unreachable!("the checker guarantees (string, string, int)"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::CharsetOp => {
                    // M446: pop en orden inverso (data, label, op).
                    let data = self.pop();
                    let label = self.pop();
                    let op = self.pop();
                    let elems = match (&op, &label, &data) {
                        (HeapValue::Str(op), HeapValue::Str(label), HeapValue::Bytes(data)) => match crate::builtins::charset_op(op, label, data) {
                            Ok(r) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(r)],
                            Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                        },
                        _ => unreachable!("the checker guarantees (string, string, bytes)"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::BigIntOp => {
                    // M195: pop en orden inverso (c, b, a, op).
                    let c = self.pop();
                    let b = self.pop();
                    let a = self.pop();
                    let op = self.pop();
                    let elems = match (&op, &a, &b, &c) {
                        (HeapValue::Str(op), HeapValue::Bytes(a), HeapValue::Bytes(b), HeapValue::Bytes(c)) => {
                            match crate::builtins::bigint_op(op, a, b, c) {
                                Ok(r) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(r)],
                                Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                            }
                        }
                        _ => unreachable!("the checker guarantees (string, bytes, bytes, bytes)"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Keychain => {
                    // M266: pop en orden inverso (secret, account, service, op).
                    let secret = self.pop();
                    let account = self.pop();
                    let service = self.pop();
                    let op = self.pop();
                    let (HeapValue::Str(op), HeapValue::Str(service), HeapValue::Str(account), HeapValue::Str(secret)) =
                        (op, service, account, secret)
                    else {
                        unreachable!("the checker guarantees four strings");
                    };
                    let elems = crate::builtins::keychain_op(&op, &service, &account, &secret)
                        .into_iter().map(|x| HeapValue::Str(x.into())).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::DeflateOp => {
                    // M253: pop en orden inverso (n, data, op). `[]` = sin runtime → el módulo raylang sigue solo.
                    let n = self.pop();
                    let data = self.pop();
                    let op = self.pop();
                    let elems = match (&op, &data, &n) {
                        (HeapValue::Str(op), HeapValue::Bytes(data), HeapValue::Int(n)) => match crate::builtins::deflate_op(op, data, *n) {
                            Some(r) => vec![HeapValue::bytes(r)],
                            None => vec![],
                        },
                        _ => unreachable!("the checker guarantees (string, bytes, int)"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::QrMatrix => {
                    // M347: pop en orden inverso (ecl, text). `[]` = no cabe / sin runtime.
                    let ecl = self.pop();
                    let text = self.pop();
                    let elems = match (&text, &ecl) {
                        (HeapValue::Str(text), HeapValue::Str(ecl)) => match crate::builtins::qr_matrix(text, ecl) {
                            Some(rows) => rows.into_iter().map(|r| HeapValue::Str(r.into())).collect(),
                            None => vec![],
                        },
                        _ => unreachable!("the checker guarantees (string, string)"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::HasherNew => match self.pop() {
                    HeapValue::Str(alg) => {
                        let elems = match crate::builtins::hasher_new(&alg) {
                            Ok(id) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(id.to_string().into())],
                            Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                        };
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    }
                    _ => unreachable!("the checker guarantees a string"),
                },
                OpCode::HasherUpdate => {
                    let chunk = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Bytes(chunk)) = (handle, chunk) else {
                        unreachable!("the checker guarantees int, bytes");
                    };
                    let elems = match crate::builtins::hasher_update(handle, &chunk) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::HasherFinal => match self.pop() {
                    HeapValue::Int(handle) => {
                        let elems = match crate::builtins::hasher_final(handle) {
                            Ok(d) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(d)],
                            Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                        };
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    }
                    _ => unreachable!("the checker guarantees an int"),
                },
                OpCode::HasherClone => match self.pop() {
                    HeapValue::Int(handle) => {
                        let elems = match crate::builtins::hasher_clone(handle) {
                            Ok(id) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(id.to_string().into())],
                            Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                        };
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    }
                    _ => unreachable!("the checker guarantees an int"),
                },
                OpCode::Sha512 => match self.pop() {
                    HeapValue::Bytes(b) => self.push(HeapValue::bytes(crate::builtins::sha512(&b))),
                    _ => unreachable!("the checker guarantees bytes"),
                },
                OpCode::Sha1 => match self.pop() {
                    HeapValue::Bytes(b) => self.push(HeapValue::bytes(crate::builtins::sha1(&b))),
                    _ => unreachable!("the checker guarantees bytes"),
                },
                OpCode::HmacSha256 => {
                    let m = self.pop();
                    let k = self.pop();
                    let (HeapValue::Bytes(k), HeapValue::Bytes(m)) = (k, m) else {
                        unreachable!("the checker guarantees bytes, bytes");
                    };
                    self.push(HeapValue::bytes(crate::builtins::hmac_sha256(&k, &m)));
                }
                // M347 (rayauth R3): HMAC por nombre de hash → `[bytes]` etiquetado.
                OpCode::Hmac => {
                    let m = self.pop();
                    let k = self.pop();
                    let alg = self.pop();
                    let (HeapValue::Str(alg), HeapValue::Bytes(k), HeapValue::Bytes(m)) = (alg, k, m) else {
                        unreachable!("the checker guarantees string, bytes, bytes");
                    };
                    let elems = match crate::builtins::hmac(&alg, &k, &m) {
                        Some(mac) => vec![HeapValue::bytes(mac)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M43.3: Ed25519. Los fallibles empujan `[bytes]` etiquetado; `verify` empuja un bool.
                OpCode::Ed25519PublicKey => {
                    let seed = match self.pop() {
                        HeapValue::Bytes(b) => b,
                        _ => unreachable!("the checker guarantees bytes"),
                    };
                    let elems = match crate::builtins::ed25519_public_key(&seed) {
                        Some(pk) => vec![HeapValue::bytes(pk)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Ed25519Sign => {
                    let msg = self.pop();
                    let seed = self.pop();
                    let (HeapValue::Bytes(seed), HeapValue::Bytes(msg)) = (seed, msg) else {
                        unreachable!("the checker guarantees bytes, bytes");
                    };
                    let elems = match crate::builtins::ed25519_sign(&seed, &msg) {
                        Some(sig) => vec![HeapValue::bytes(sig)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Ed25519Verify => {
                    let sig = self.pop();
                    let msg = self.pop();
                    let pk = self.pop();
                    let (HeapValue::Bytes(pk), HeapValue::Bytes(msg), HeapValue::Bytes(sig)) = (pk, msg, sig) else {
                        unreachable!("the checker guarantees bytes, bytes, bytes");
                    };
                    self.push(HeapValue::Bool(crate::builtins::ed25519_verify(&pk, &msg, &sig)));
                }
                // M43.4: ChaCha20-Poly1305 AEAD. Pop en orden inverso (dato, aad, nonce, clave).
                op @ (OpCode::ChaChaPolySeal | OpCode::ChaChaPolyOpen) => {
                    let data = self.pop();
                    let aad = self.pop();
                    let nonce = self.pop();
                    let key = self.pop();
                    let (HeapValue::Bytes(key), HeapValue::Bytes(nonce), HeapValue::Bytes(aad), HeapValue::Bytes(data)) =
                        (key, nonce, aad, data)
                    else {
                        unreachable!("the checker guarantees four bytes");
                    };
                    let res = if matches!(op, OpCode::ChaChaPolySeal) {
                        crate::builtins::chacha20poly1305_seal(&key, &nonce, &aad, &data)
                    } else {
                        crate::builtins::chacha20poly1305_open(&key, &nonce, &aad, &data)
                    };
                    let elems = match res {
                        Some(out) => vec![HeapValue::bytes(out)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M114: X25519 + HKDF. Los tres fallibles empujan `[bytes]` etiquetado; `constant_time_eq`
                // empuja un bool. Pop en orden inverso al de los argumentos.
                op @ (OpCode::X25519PublicKey | OpCode::X25519SharedSecret) => {
                    let peer = if matches!(op, OpCode::X25519SharedSecret) { Some(self.pop()) } else { None };
                    let HeapValue::Bytes(sk) = self.pop() else {
                        unreachable!("the checker guarantees bytes");
                    };
                    let res = match peer {
                        Some(HeapValue::Bytes(peer)) => crate::builtins::x25519_shared_secret(&sk, &peer),
                        Some(_) => unreachable!("the checker guarantees bytes"),
                        None => crate::builtins::x25519_public_key(&sk),
                    };
                    let elems = match res {
                        Some(out) => vec![HeapValue::bytes(out)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::HkdfSha256 => {
                    let len = self.pop();
                    let info = self.pop();
                    let ikm = self.pop();
                    let salt = self.pop();
                    let (HeapValue::Bytes(salt), HeapValue::Bytes(ikm), HeapValue::Bytes(info), HeapValue::Int(len)) =
                        (salt, ikm, info, len)
                    else {
                        unreachable!("the checker guarantees bytes, bytes, bytes, int");
                    };
                    let elems = match crate::builtins::hkdf_sha256(&salt, &ikm, &info, len) {
                        Some(okm) => vec![HeapValue::bytes(okm)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M290: PBKDF2-HMAC-SHA256. Pop en orden inverso: len, iterations, salt, password.
                OpCode::Pbkdf2HmacSha256 => {
                    let len = self.pop();
                    let iterations = self.pop();
                    let salt = self.pop();
                    let password = self.pop();
                    let (HeapValue::Bytes(password), HeapValue::Bytes(salt), HeapValue::Int(iterations), HeapValue::Int(len)) =
                        (password, salt, iterations, len)
                    else {
                        unreachable!("the checker guarantees bytes, bytes, int, int");
                    };
                    let elems = match crate::builtins::pbkdf2_hmac_sha256(&password, &salt, iterations, len) {
                        Some(dk) => vec![HeapValue::bytes(dk)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ConstantTimeEq => {
                    let b = self.pop();
                    let a = self.pop();
                    let (HeapValue::Bytes(a), HeapValue::Bytes(b)) = (a, b) else {
                        unreachable!("the checker guarantees bytes, bytes");
                    };
                    self.push(HeapValue::Bool(crate::builtins::constant_time_eq(&a, &b)));
                }
                // M16.1b: decodifica bytes como UTF-8 → arreglo etiquetado; el prelude → Result.
                OpCode::FromUtf8 => {
                    let b = match self.pop() {
                        HeapValue::Bytes(b) => b,
                        _ => unreachable!("the checker guarantees bytes"),
                    };
                    let elems = match std::str::from_utf8(&b) {
                        Ok(s) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(s.into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }

                // --- I/O binaria (M16.1c) ---
                // Lecturas → [bytes] etiquetado (tag en bytes para que el arreglo sea homogéneo).
                OpCode::ReadFileBytes => {
                    let path = match self.pop() {
                        HeapValue::Str(s) => s,
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let elems = match crate::builtins::read_file_bytes(&path) {
                        Ok(data) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(data)],
                        Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.to_string().into_bytes())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M380 (rayplay #151): base64 en Rust — [b"ok", datos] o [b"err", msg].
                OpCode::Base64Decode => {
                    let url = match self.pop() {
                        HeapValue::Bool(b) => b,
                        _ => unreachable!("the checker guarantees a bool"),
                    };
                    let text = match self.pop() {
                        HeapValue::Str(s) => s,
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let elems = match crate::builtins::b64::decode(&text, url) {
                        Ok(data) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(data)],
                        Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M395 (rayplay #161): base64 sobre el tramo `[from, to)` de unos bytes. Pila: b, from, to, url.
                OpCode::Base64DecodeBytes => {
                    let url = match self.pop() {
                        HeapValue::Bool(b) => b,
                        _ => unreachable!("the checker guarantees a bool"),
                    };
                    let to = self.pop();
                    let from = self.pop();
                    let data = self.pop();
                    let (HeapValue::Bytes(data), HeapValue::Int(from), HeapValue::Int(to)) = (data, from, to) else {
                        unreachable!("the checker guarantees bytes, int, int");
                    };
                    let elems: Vec<HeapValue> = crate::builtins::base64_decode_range_tagged(&data, from, to, url)
                        .into_iter()
                        .map(HeapValue::bytes)
                        .collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Base64Encode => {
                    let url = match self.pop() {
                        HeapValue::Bool(b) => b,
                        _ => unreachable!("the checker guarantees a bool"),
                    };
                    let data = match self.pop() {
                        HeapValue::Bytes(b) => b,
                        _ => unreachable!("the checker guarantees bytes"),
                    };
                    self.push(HeapValue::Str(crate::builtins::b64::encode(&data, url).into()));
                }
                // M147: un asset del espacio embed → [b"ok", datos] o [b"err", msg].
                OpCode::EmbedRead => {
                    let HeapValue::Str(path) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = match crate::builtins::embed_read(&path) {
                        Ok(data) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(data)],
                        Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M147: las claves del espacio embed → ["ok", clave…] o ["err", msg].
                OpCode::EmbedRoot => {
                    let HeapValue::Str(prefix) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    self.push(HeapValue::Str(crate::builtins::embed_root(&prefix).into()));
                }
                OpCode::EmbedList => {
                    let elems = match crate::builtins::embed_list() {
                        Ok(keys) => {
                            let mut v = vec![HeapValue::Str("ok".to_string().into())];
                            v.extend(keys.into_iter().map(|k| HeapValue::Str(k.into())));
                            v
                        }
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::WriteFileBytes => {
                    let data = self.pop();
                    let path = self.pop();
                    let (HeapValue::Str(path), HeapValue::Bytes(data)) = (path, data) else {
                        unreachable!("the checker guarantees string, bytes");
                    };
                    let elems = match crate::builtins::write_file_bytes(&path, &data) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M16.1c: lectura binaria del socket; cede al scheduler en WouldBlock (como SocketRead, M15.5).
                OpCode::SocketReadBytes => {
                    let handle = match self.pop() {
                        HeapValue::Int(h) => h,
                        _ => unreachable!("the checker guarantees an int"),
                    };
                    // M19.4b: una conexión TLS se lee con su bomba no bloqueante (conduce el handshake/
                    // descifrado); si bloquearía leyendo del peer, se aparca la fibra en el fd subyacente,
                    // igual que un socket normal. El intérprete usa el camino bloqueante (no llega aquí).
                    if crate::builtins::is_tls_handle(handle) {
                        match crate::builtins::tls_read_nb(handle) {
                            Ok(Some(data)) => {
                                let elems = vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(data)];
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            Err(e) => {
                                let elems = vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())];
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            Ok(None) => {
                                self.push(HeapValue::Int(handle));
                                self.cur.frames.last_mut().unwrap().ip -= 1;
                                let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                                let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
                                {
                                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                    sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline: crate::builtins::read_deadline(handle) });
                                    sh.running -= 1; // aparcada por E/S → worker ocioso
                                }
                                let (l, c2) = pos!();
                                if !self.poll_next(l, c2)? { self.stop = true; }
                            }
                        }
                        return Ok(None);
                    }
                    match crate::builtins::socket_read_bytes_nb(handle) {
                        Ok(Some(data)) => {
                            let elems = vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(data)];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Err(e) => {
                            let elems = vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Ok(None) => {
                            self.push(HeapValue::Int(handle));
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            // M17: guarda el fd del socket para que el scheduler lo registre en el poller.
                            let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
                            {
                                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline: crate::builtins::read_deadline(handle) });
                                sh.running -= 1; // aparcada por E/S → worker ocioso
                            }
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                OpCode::SocketWriteBytes => {
                    let data = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Bytes(data)) = (handle, data) else {
                        unreachable!("the checker guarantees int, bytes");
                    };
                    if crate::builtins::is_tls_handle(handle) {
                        // M19.4b: las escrituras TLS cifran por su propia bomba (busy-spin en el raro
                        // bloqueo). §535: si la sesión aún negocia, antes se completa el handshake.
                        let Some(written) = self.tls_aware_write(handle, &data, true) else {
                            let (line, col) = pos!();
                            self.park_tls_handshake(handle, HeapValue::Bytes(data), line, col)?;
                            return Ok(None);
                        };
                        let elems = match written {
                            Ok(_) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(String::new().into())],
                            Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                        };
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else {
                        // TCP plano: escritura parcial; si el buffer se llena, CEDE la fibra hasta que el
                        // socket sea escribible (en vez de girar) → no acapara el hilo del scheduler.
                        match crate::builtins::socket_write_nb(handle, &data) {
                            Ok(n) if n == data.len() => {
                                let elems = vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(String::new().into())];
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            Ok(n) => {
                                let (line, col) = pos!();
                                self.park_write(handle, data[n..].to_vec(), line, col)?;
                                return Ok(None);
                            }
                            Err(e) => {
                                let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                        }
                    }
                }
                OpCode::Contains => {
                    // El valor buscado está encima del contenedor (orden de los argumentos).
                    let x = self.pop();
                    let cont = self.pop();
                    let res = match (&cont, &x) {
                        (HeapValue::Str(s), HeapValue::Str(sub)) => s.contains(&**sub),
                        // M11.7b: arreglo → pertenencia por igualdad estructural.
                        (HeapValue::Obj(h), _) => {
                            self.cur.heap.degrade_int_array(*h); // M98.5 (préstamo inmutable después)
                            match self.cur.heap.get(*h) {
                                Obj::Array(v) => v.iter().any(|e| values_equal(&self.cur.heap, e, &x)),
                                _ => unreachable!("the checker guarantees an array"),
                            }
                        }
                        _ => unreachable!("the checker guarantees string+string or array+element"),
                    };
                    self.push(HeapValue::Bool(res));
                }
                OpCode::Replace => {
                    // Orden de los argumentos en la pila: s, from, a → se sacan en orden inverso.
                    let a = self.pop();
                    let from = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Str(from), HeapValue::Str(a)) = (s, from, a) else {
                        unreachable!("the checker guarantees three strings");
                    };
                    self.push(HeapValue::Str(s.replace(&*from, &*a).into()));
                }

                // --- Más string (M11.7a) ---
                OpCode::StartsWith => {
                    let p = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Str(p)) = (s, p) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    self.push(HeapValue::Bool(s.starts_with(&*p)));
                }
                OpCode::EndsWith => {
                    let p = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Str(p)) = (s, p) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    self.push(HeapValue::Bool(s.ends_with(&*p)));
                }
                OpCode::ToUpper => match self.pop() {
                    HeapValue::Str(s) => self.push(HeapValue::Str(s.to_uppercase().into())),
                    _ => unreachable!("the checker guarantees a string"),
                },
                OpCode::ToLower => match self.pop() {
                    HeapValue::Str(s) => self.push(HeapValue::Str(s.to_lowercase().into())),
                    _ => unreachable!("the checker guarantees a string"),
                },
                OpCode::Substring => {
                    // Orden en la pila: s, i, j → se sacan en inverso.
                    let j = self.pop();
                    let i = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Int(i), HeapValue::Int(j)) = (s, i, j) else {
                        unreachable!("the checker guarantees string, int, int");
                    };
                    // M233: ASCII → tramo prestado, un solo Arc; M394 (rayplay #160): también el no-ASCII
                    // (antes materializaba el string entero por caracteres).
                    // rayreq #261: el tramo por la caché de la cadena (ASCII O(1), no-ASCII
                    // amortizado), como `s[i]`.
                    let (lo, hi) = str_cache::byte_range(&s, i, j);
                    let out: Arc<str> = s[lo..hi].into();
                    self.push(HeapValue::Str(out));
                }
                // M19.2: sub-secuencia de bytes por octeto (con clamp). Orden en la pila: b, i, j.
                OpCode::SubBytes => {
                    let j = self.pop();
                    let i = self.pop();
                    let b = self.pop();
                    let (HeapValue::Bytes(b), HeapValue::Int(i), HeapValue::Int(j)) = (b, i, j) else {
                        unreachable!("the checker guarantees bytes, int, int");
                    };
                    self.push(HeapValue::bytes(crate::builtins::sub_bytes_octets(&b, i, j)));
                }
                // M245: búsqueda de subsecuencia / prefijo en bytes (sin asignar).
                OpCode::BytesIndexOf => {
                    let needle = self.pop();
                    let b = self.pop();
                    let (HeapValue::Bytes(b), HeapValue::Bytes(needle)) = (b, needle) else {
                        unreachable!("the checker guarantees bytes, bytes");
                    };
                    let elems = match crate::builtins::bytes_index_of(&b, &needle) {
                        Some(i) => vec![HeapValue::Int(i as i64)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::BytesStartsWith => {
                    let prefix = self.pop();
                    let b = self.pop();
                    let (HeapValue::Bytes(b), HeapValue::Bytes(prefix)) = (b, prefix) else {
                        unreachable!("the checker guarantees bytes, bytes");
                    };
                    self.push(HeapValue::Bool(b.starts_with(&prefix)));
                }
                // M19.3c: construye bytes a partir de un [int] (objeto del heap), truncando a octeto.
                OpCode::BytesOf => {
                    let HeapValue::Obj(h) = self.pop() else {
                        unreachable!("the checker guarantees an array");
                    };
                    let octets: Vec<u8> = self.as_array(h).iter().map(|v| match v {
                        HeapValue::Int(n) => (*n & 0xff) as u8,
                        _ => unreachable!("the checker guarantees [int]"),
                    }).collect();
                    self.push(HeapValue::bytes(octets));
                }
                // M395 (raykv #162): un [bytes] → bytes en una reserva del total.
                OpCode::BytesConcat => {
                    let HeapValue::Obj(h) = self.pop() else {
                        unreachable!("the checker guarantees an array");
                    };
                    let out = crate::builtins::concat_bytes(self.as_array(h).iter().map(|v| match v {
                        HeapValue::Bytes(b) => &b[..],
                        _ => unreachable!("the checker guarantees [bytes]"),
                    }));
                    self.push(HeapValue::bytes(out));
                }
                // rayreq #261: el tramo [i, j) de un [char] como string, en O(j − i).
                OpCode::CharsToString => {
                    let j = self.pop();
                    let i = self.pop();
                    let a = self.pop();
                    let (HeapValue::Obj(h), HeapValue::Int(i), HeapValue::Int(j)) = (a, i, j) else {
                        unreachable!("the checker guarantees [char], int, int");
                    };
                    let cs = self.as_array(h);
                    let (lo, hi) = crate::builtins::clamp_char_range(cs.len(), i, j);
                    let out: String = cs[lo..hi].iter().map(|v| match v {
                        HeapValue::Char(c) => *c,
                        _ => unreachable!("the checker guarantees [char]"),
                    }).collect();
                    self.push(HeapValue::Str(out.into()));
                }
                OpCode::Repeat => {
                    let n = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Int(n)) = (s, n) else {
                        unreachable!("the checker guarantees string, int");
                    };
                    self.push(HeapValue::Str(crate::builtins::repeat_str(&s, n).into()));
                }
                OpCode::IndexOf => {
                    // Primitivo: [] o [i] (índice de carácter). El prelude → Option<int>.
                    let sub = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Str(sub)) = (s, sub) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let elems = match crate::builtins::char_index_of(&s, &sub) {
                        Some(i) => vec![HeapValue::Int(i as i64)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::SplitNext { text, sep, pos, target } => {
                    // M433: un paso del iterador de split sobre los locales (sin clonar los Arc en el
                    // camino normal). Los tres slots son temporales del compilador (`$sptext`/`$spsep`/
                    // `$sppos`) que ninguna closure captura, pero `captured` se marca por SLOT y un
                    // ámbito hermano anterior pudo dejar ese slot marcado (`end_scope` recicla los
                    // slots, no las marcas): entonces `InitLocal` los boxea y hay que leerlos por la
                    // celda, como hace `GetLocal`.
                    let (text, sep, pos, target) = (*text, *sep, *pos, *target);
                    let cur = match &self.cur.locals[base + pos] {
                        Local::Plain(HeapValue::Int(n)) => *n as usize,
                        Local::Boxed(h) => match self.cell_get(*h) {
                            HeapValue::Int(n) => n as usize,
                            _ => unreachable!("the split cursor is an int local"),
                        },
                        _ => unreachable!("the split cursor is an int local"),
                    };
                    let step = match (&self.cur.locals[base + text], &self.cur.locals[base + sep]) {
                        (Local::Plain(HeapValue::Str(s)), Local::Plain(HeapValue::Str(sp))) => {
                            crate::builtins::split_step(s, sp, cur).map(|(a, b, next)| (HeapValue::Str(s[a..b].into()), next))
                        }
                        _ => {
                            let (HeapValue::Str(s), HeapValue::Str(sp)) = (self.get_local(base, text), self.get_local(base, sep)) else {
                                unreachable!("the split operands are string locals")
                            };
                            crate::builtins::split_step(&s, &sp, cur).map(|(a, b, next)| (HeapValue::Str(s[a..b].into()), next))
                        }
                    };
                    match step {
                        Some((piece, next)) => {
                            let next = HeapValue::Int(next as i64);
                            match &self.cur.locals[base + pos] {
                                Local::Boxed(h) => {
                                    let h = *h;
                                    self.cell_set(h, next);
                                }
                                _ => self.cur.locals[base + pos] = Local::Plain(next),
                            }
                            self.push(piece);
                        }
                        None => self.cur.frames[fi].ip = target,
                    }
                }
                OpCode::LastIndexOf => {
                    // M431: la ÚLTIMA ocurrencia → [] o [i] (índice de carácter). El prelude → Option<int>.
                    let sub = self.pop();
                    let s = self.pop();
                    let (HeapValue::Str(s), HeapValue::Str(sub)) = (s, sub) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let elems = match crate::builtins::char_last_index_of(&s, &sub) {
                        Some(i) => vec![HeapValue::Int(i as i64)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Join => {
                    // Orden en la pila: arr, sep → se saca sep primero.
                    let sep = self.pop();
                    let arr = self.pop();
                    let (HeapValue::Obj(h), HeapValue::Str(sep)) = (arr, sep) else {
                        unreachable!("the checker guarantees [string], string");
                    };
                    // V1 (bench políglota): unir SIN clonar cada elemento. Antes: `Vec<String>` intermedio
                    // (un clon por elemento, con el arreglo aún vivo → en jsonserialize ~27 MB de pico
                    // transitorio) + `join`. Ahora: suma de longitudes → un `String` preasignado exacto →
                    // escribir los `&str` directo del heap. Mismo resultado, N clones menos y −14% de pico
                    // medido en jsonserialize (88→76 MB).
                    let out = {
                        let elems = self.as_array(h);
                        let total: usize = elems.iter().map(|v| match v {
                            HeapValue::Str(s) => s.len(),
                            _ => unreachable!("the checker guarantees [string]"),
                        }).sum::<usize>() + sep.len() * elems.len().saturating_sub(1);
                        // M233: una sola asignación (el Arc) vía el buffer por hilo.
                        build_str(|b| {
                            b.reserve(total);
                            for (i, v) in elems.iter().enumerate() {
                                if i > 0 { b.push_str(&*sep); }
                                if let HeapValue::Str(s) = v { b.push_str(s); }
                            }
                        })
                    };
                    self.push(HeapValue::Str(out));
                }

                // --- Más arreglos (M11.7b) ---
                OpCode::Reverse => {
                    let h = self.pop_obj();
                    let mut elems = self.as_array(h).clone();
                    elems.reverse();
                    let nh = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(nh));
                }
                // raysql #303: quitar/insertar por índice, con bounds como la indexación. Caminos nativos
                // de IntArray/FloatArray como `Push`/`ArrayPop`; lo demás degrada al arreglo genérico.
                OpCode::ArrayRemoveAt => {
                    let i = self.pop_int();
                    let h = self.pop_obj();
                    let len = match self.cur.heap.get_mut(h) {
                        Obj::IntArray(xs) => xs.len(),
                        Obj::FloatArray(xs) => xs.len(),
                        Obj::Array(xs) => xs.len(),
                        _ => unreachable!("the checker guarantees an array"),
                    };
                    if i < 0 || i as usize >= len {
                        let (l, c) = pos!();
                        return Err(runtime_error(l, c, &format!("index {} out of range (length {})", i, len)));
                    }
                    let v = match self.cur.heap.get_mut(h) {
                        Obj::IntArray(xs) => HeapValue::Int(xs.remove(i as usize)),
                        Obj::FloatArray(xs) => HeapValue::Float(xs.remove(i as usize)),
                        _ => self.as_array_mut(h).remove(i as usize),
                    };
                    self.push(v);
                }
                OpCode::ArrayInsertAt => {
                    let v = self.pop();
                    let i = self.pop_int();
                    let h = self.pop_obj();
                    let len = match self.cur.heap.get_mut(h) {
                        Obj::IntArray(xs) => xs.len(),
                        Obj::FloatArray(xs) => xs.len(),
                        Obj::Array(xs) => xs.len(),
                        _ => unreachable!("the checker guarantees an array"),
                    };
                    if i < 0 || i as usize > len {
                        let (l, c) = pos!();
                        return Err(runtime_error(l, c, &format!("index {} out of range (length {})", i, len)));
                    }
                    let i = i as usize;
                    match (self.cur.heap.get_mut(h), &v) {
                        (Obj::IntArray(xs), HeapValue::Int(n)) => xs.insert(i, *n),
                        (Obj::Array(xs), HeapValue::Int(n)) if xs.is_empty() => {
                            *self.cur.heap.get_mut(h) = Obj::IntArray(vec![*n]);
                        }
                        (Obj::FloatArray(xs), HeapValue::Float(f)) => xs.insert(i, *f),
                        (Obj::Array(xs), HeapValue::Float(f)) if xs.is_empty() => {
                            *self.cur.heap.get_mut(h) = Obj::FloatArray(vec![*f]);
                        }
                        _ => self.as_array_mut(h).insert(i, v),
                    }
                    self.push(HeapValue::Unit);
                }
                OpCode::ArrayPop => {
                    // Muta el arreglo quitando el último; devuelve [] o [x]. Prelude → Option<T>.
                    let h = self.pop_obj();
                    // M98.5: camino nativo del IntArray.
                    let popped = if let Obj::FloatArray(xs) = self.cur.heap.get_mut(h) {
                        xs.pop().map(HeapValue::Float) // MM3
                    } else if let Obj::IntArray(xs) = self.cur.heap.get_mut(h) {
                        xs.pop().map(HeapValue::Int)
                    } else {
                        self.as_array_mut(h).pop()
                    };
                    let elems = popped.map(|v| vec![v]).unwrap_or_default();
                    let nh = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(nh));
                }
                OpCode::Position => {
                    let x = self.pop();
                    let h = self.pop_obj();
                    self.cur.heap.degrade_int_array(h); // M98.5 (préstamo inmutable después)
                    let idx = match self.cur.heap.get(h) {
                        Obj::Array(v) => v.iter().position(|e| values_equal(&self.cur.heap, e, &x)),
                        _ => unreachable!("the checker guarantees an array"),
                    };
                    let elems = idx.map(|i| vec![HeapValue::Int(i as i64)]).unwrap_or_default();
                    let nh = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(nh));
                }

                // --- I/O y API de runtime (M11.2) ---
                // M13.2a: aborta con el mensaje en la posición de la llamada (igual que el
                // intérprete, que lo intercepta en `eval_call`). El mensaje es el string en la cima.
                OpCode::Panic => {
                    let msg = match self.pop() {
                        HeapValue::Str(s) => s,
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    return Err(runtime_error(pos!().0, pos!().1, &msg));
                }
                // M130: exit(code) — termina el PROCESO desde cualquier fibra (multicore incluido).
                OpCode::Exit => {
                    let code = match self.pop() {
                        HeapValue::Int(n) => n,
                        _ => unreachable!("the checker guarantees an int"),
                    };
                    crate::builtins::process_exit(code);
                }
                OpCode::EPrint => {
                    let v = self.pop();
                    crate::host_eprint(&format_value(&self.cur.heap, &self.program.structs, &self.program.enums, &v));
                    self.push(HeapValue::Unit);
                }
                OpCode::IndexOfOr => {
                    // D3: `index_of(s, sub).unwrap_or(d)` fusionado — sin arreglo etiquetado, sin
                    // Option, sin marcos de wrapper. Mismo `char_index_of` (fast-path ASCII D1).
                    let d = self.pop_int();
                    let (sub, s) = (self.pop(), self.pop());
                    let (HeapValue::Str(s), HeapValue::Str(sub)) = (s, sub) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let r = crate::builtins::char_index_of(&s, &sub).map(|i| i as i64).unwrap_or(d);
                    self.push(HeapValue::Int(r));
                }
                OpCode::LastIndexOfOr => {
                    // M431: `last_index_of(s, sub).unwrap_or(d)` fusionado — espejo de IndexOfOr.
                    let d = self.pop_int();
                    let (sub, s) = (self.pop(), self.pop());
                    let (HeapValue::Str(s), HeapValue::Str(sub)) = (s, sub) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let r = crate::builtins::char_last_index_of(&s, &sub).map(|i| i as i64).unwrap_or(d);
                    self.push(HeapValue::Int(r));
                }
                OpCode::ParseIntOr => {
                    // D3: `parse_int(s).unwrap_or(d)` fusionado. Misma semántica que el primitivo
                    // `__parse_int` (`trim().parse::<i64>()`).
                    let d = self.pop_int();
                    let HeapValue::Str(s) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    self.push(HeapValue::Int(s.trim().parse::<i64>().unwrap_or(d)));
                }
                OpCode::ParseInt => {
                    // Primitivo: [] o [n]; el prelude lo envuelve en Option<int>.
                    let elems = match self.pop() {
                        HeapValue::Str(s) => match s.trim().parse::<i64>() {
                            Ok(n) => vec![HeapValue::Int(n)],
                            Err(_) => vec![],
                        },
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ParseFloat => {
                    // M14: [] o [f]; el prelude lo envuelve en Option<float>.
                    let elems = match self.pop() {
                        HeapValue::Str(s) => match s.trim().parse::<f64>() {
                            Ok(f) => vec![HeapValue::Float(f)],
                            Err(_) => vec![],
                        },
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ReadLine => {
                    // Primitivo: [] en EOF, [linea] si no (sin el '\n'). El prelude → Option<string>.
                    let mut line = String::new();
                    let elems = match std::io::stdin().read_line(&mut line) {
                        Ok(0) | Err(_) => vec![],
                        Ok(_) => vec![HeapValue::Str(line.trim_end_matches(['\n', '\r']).to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Env => {
                    // Primitivo: [] si no existe, [valor] si sí. El prelude → Option<string>.
                    let elems = match self.pop() {
                        HeapValue::Str(name) => match std::env::var(&*name) {
                            Ok(v) => vec![HeapValue::Str(v.into())],
                            Err(_) => vec![],
                        },
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Args => {
                    // Argumentos del programa (del almacén de proceso); arreglo de strings.
                    let items: Vec<HeapValue> = crate::runtime::program_args()
                        .iter()
                        .map(|a| HeapValue::Str(a.clone().into()))
                        .collect();
                    let h = self.cur.heap.allocate(Obj::Array(items));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ReadFile => {
                    // Arreglo etiquetado ["ok", contenido] o ["err", msg]. El prelude → Result.
                    let elems = match self.pop() {
                        // M433: un solo buffer del tamaño del archivo (antes String + copia al Rc).
                        HeapValue::Str(path) => match crate::builtins::read_file_arc_str(&path) {
                            Ok(c) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(c)],
                            Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                        },
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::WriteFile => {
                    // El contenido está encima de la ruta (orden de los argumentos).
                    let contents = self.pop();
                    let path = self.pop();
                    let (HeapValue::Str(path), HeapValue::Str(contents)) = (path, contents) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let elems = match std::fs::write(&*path, &*contents) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Exists => match self.pop() {
                    HeapValue::Str(path) => self.push(HeapValue::Bool(std::path::Path::new(&*path).exists())),
                    _ => unreachable!("the checker guarantees a string"),
                },
                OpCode::AppendFile => {
                    // El contenido está encima de la ruta (orden de los argumentos).
                    let contents = self.pop();
                    let path = self.pop();
                    let (HeapValue::Str(path), HeapValue::Str(contents)) = (path, contents) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let elems = match crate::builtins::append_to_file(&*path, &*contents) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::RemoveFile => {
                    let path = match self.pop() {
                        HeapValue::Str(p) => p,
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let elems = match std::fs::remove_file(&*path) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M67: operaciones de fs etiquetadas — un solo brazo parametrizado (como MathF);
                // saca op.argc() strings y delega en el helper compartido con el intérprete.
                OpCode::FsTagged(op) => {
                    let mut args = vec![String::new(); op.argc()];
                    for i in (0..op.argc()).rev() {
                        args[i] = match self.pop() {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees strings"),
                        };
                    }
                    let elems = crate::builtins::fs_tagged(*op, &args).into_iter().map(|x| HeapValue::Str(x.into())).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M67: tests totales de fs → bool (como Exists).
                OpCode::FsTest(t) => {
                    let path = match self.pop() {
                        HeapValue::Str(p) => p,
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    self.push(HeapValue::Bool(crate::builtins::fs_test(*t, &path)));
                }
                // M67: append binario → ["ok"]/["err", msg].
                OpCode::AppendFileBytes => {
                    let data = self.pop();
                    let path = self.pop();
                    let (HeapValue::Str(path), HeapValue::Bytes(data)) = (path, data) else {
                        unreachable!("the checker guarantees string, bytes");
                    };
                    let elems = match crate::builtins::append_bytes_to_file(&path, &data) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ListDir => {
                    let path = match self.pop() {
                        HeapValue::Str(p) => p,
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let elems = match crate::builtins::list_dir(&path) {
                        Ok(names) => {
                            let mut v = vec![HeapValue::Str("ok".to_string().into())];
                            v.extend(names.into_iter().map(|n| HeapValue::Str(n.into())));
                            v
                        }
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.to_string().into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }

                // Diferido JSON-1: code point → [char] de 0/1 (vacío si inválido).
                OpCode::CharFromCode => {
                    let HeapValue::Int(n) = self.pop() else { unreachable!("the checker guarantees an int") };
                    // El guard de rango evita que un int enorme haga wrap al castear a u32.
                    let elems = if (0..=0x10FFFF).contains(&n) {
                        char::from_u32(n as u32).map(|c| vec![HeapValue::Char(c)]).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }

                // --- Bits de float (M54.1): totales, sin heap. ---
                OpCode::FloatBits => {
                    let HeapValue::Float(f) = self.pop() else { unreachable!("the checker guarantees a float") };
                    self.push(HeapValue::Int(f.to_bits() as i64));
                }
                OpCode::FloatFromBits => {
                    let HeapValue::Int(n) = self.pop() else { unreachable!("the checker guarantees an int") };
                    self.push(HeapValue::Float(f64::from_bits(n as u64)));
                }

                OpCode::Float32Bits => {
                    let HeapValue::Float(f) = self.pop() else { unreachable!("the checker guarantees a float") };
                    self.push(HeapValue::Int((f as f32).to_bits() as i64));
                }
                OpCode::Float32FromBits => {
                    let HeapValue::Int(n) = self.pop() else { unreachable!("the checker guarantees an int") };
                    self.push(HeapValue::Float(f32::from_bits(n as u32) as f64));
                }
                OpCode::SelfPid => self.push(HeapValue::Int(crate::builtins::self_pid())),

                // --- SQLite embebido (M53.3): arreglo etiquetado, como los primitivos de I/O. ---
                OpCode::SqliteOpen => {
                    let path = self.pop();
                    let HeapValue::Str(path) = path else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = match crate::builtins::sqlite_open(&path) {
                        Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // rayreq #248: exec con parámetros NULL (máscara n/v).
                OpCode::SqliteExecOpt => {
                    let nulls = self.pop();
                    let ps = self.pop();
                    let sql = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(sql), HeapValue::Obj(ph), HeapValue::Str(nulls)) = (handle, sql, ps, nulls) else {
                        unreachable!("the checker guarantees int, string, [string], string");
                    };
                    let params: Vec<String> = self.as_array(ph).iter().map(|v| match v {
                        HeapValue::Str(s) => s.to_string(),
                        _ => unreachable!("the checker guarantees [string]"),
                    }).collect();
                    let elems: Vec<HeapValue> = crate::builtins::sqlite_exec_opt_tagged(handle, &sql, &params, &nulls)
                        .into_iter()
                        .map(|f| HeapValue::Str(f.into()))
                        .collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::SqliteExec | OpCode::SqliteQuery | OpCode::SqliteQueryNulls | OpCode::SqliteQueryColumns => {
                    // Orden en la pila: handle, sql, params → se saca params primero.
                    let ps = self.pop();
                    let sql = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(sql), HeapValue::Obj(ph)) = (handle, sql, ps) else {
                        unreachable!("the checker guarantees int, string, [string]");
                    };
                    let params: Vec<String> = self.as_array(ph).iter().map(|v| match v {
                        HeapValue::Str(s) => s.to_string(),
                        _ => unreachable!("the checker guarantees [string]"),
                    }).collect();
                    // La respuesta etiquetada llega hecha (la compone el runtime para todos los
                    // motores): aquí solo se envuelve cada campo.
                    let fields = match instr {
                        OpCode::SqliteExec => crate::builtins::sqlite_exec_tagged(handle, &sql, &params),
                        OpCode::SqliteQueryNulls => crate::builtins::sqlite_query_nulls_tagged(handle, &sql, &params),
                        OpCode::SqliteQueryColumns => crate::builtins::sqlite_query_columns_tagged(handle, &sql, &params),
                        _ => crate::builtins::sqlite_query_tagged(handle, &sql, &params),
                    };
                    let elems: Vec<HeapValue> = fields.into_iter().map(|f| HeapValue::Str(f.into())).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }

                // M100 (IDEAS §53.8): ejecuta un proceso del SO. Interinamente BLOQUEA el hilo del
                // worker entero (el precedente es SQLite, arriba); el aparcado de la fibra sobre los
                // fds de los pipes es una fase posterior de M100 (no hay park multi-fd todavía).
                OpCode::Run => {
                    // Orden en la pila: el inverso al de la firma de `__run`.
                    let merge_output = self.pop();
                    let max_output = self.pop();
                    let timeout_ms = self.pop();
                    let has_stdin = self.pop();
                    let stdin = self.pop();
                    let env_clear = self.pop();
                    let env = self.pop();
                    let dir = self.pop();
                    let args = self.pop();
                    let program = self.pop();
                    let (HeapValue::Str(program), HeapValue::Obj(ah), HeapValue::Str(dir),
                        HeapValue::Obj(eh), HeapValue::Bool(env_clear), HeapValue::Bytes(stdin),
                        HeapValue::Bool(has_stdin), HeapValue::Int(timeout_ms),
                        HeapValue::Int(max_output), HeapValue::Bool(merge_output)) =
                        (program, args, dir, env, env_clear, stdin, has_stdin, timeout_ms,
                         max_output, merge_output)
                    else { unreachable!("the checker guarantees the __run signature") };
                    let as_strings = |vm: &mut Self, h| -> Vec<String> {
                        vm.as_array(h).iter().map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        }).collect()
                    };
                    let opts = crate::builtins::run_opts_from_flat(
                        &dir, as_strings(self, eh), env_clear, &stdin, has_stdin, false,
                        timeout_ms, max_output, merge_output,
                    );
                    let elems = crate::builtins::run_encoded(&program, &as_strings(self, ah), &opts)
                        .into_iter().map(HeapValue::bytes).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }

                // M100 v2 (IDEAS §53.9): los primitivos del streaming. Los tres son NO-bloqueantes
                // (spawn lanza y vuelve; try_wait es WNOHANG; kill es una señal) — el aparcado de
                // verdad ocurre en las bombas de std/process, que leen los handles Pipe con
                // __socket_read_bytes (camino ya existente).
                OpCode::ProcSpawn => {
                    let merge_output = self.pop();
                    let stdin_open = self.pop();
                    let has_stdin = self.pop();
                    let stdin = self.pop();
                    let env_clear = self.pop();
                    let env = self.pop();
                    let dir = self.pop();
                    let args = self.pop();
                    let program = self.pop();
                    let (HeapValue::Str(program), HeapValue::Obj(ah), HeapValue::Str(dir),
                        HeapValue::Obj(eh), HeapValue::Bool(env_clear), HeapValue::Bytes(stdin),
                        HeapValue::Bool(has_stdin), HeapValue::Bool(stdin_open), HeapValue::Bool(merge_output)) =
                        (program, args, dir, env, env_clear, stdin, has_stdin, stdin_open, merge_output)
                    else { unreachable!("the checker guarantees the __proc_spawn signature") };
                    let as_strings = |vm: &mut Self, h| -> Vec<String> {
                        vm.as_array(h).iter().map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        }).collect()
                    };
                    let opts = crate::builtins::run_opts_from_flat(
                        &dir, as_strings(self, eh), env_clear, &stdin, has_stdin, stdin_open, 0, 0, merge_output,
                    );
                    let spawned = crate::builtins::proc_spawn_handles(&program, &as_strings(self, ah), &opts);
                    // 2e: el hijo se ATA al scope activo (como Spawn ata las tareas): si el scope
                    // falla o se cierra sin `wait()`, el gancho lo mata y cosecha. Sin scope activo
                    // (nivel superior de main) no hay atadura — como un spawn de nivel superior.
                    if let (Ok((h_child, _, _, _)), Some(scope)) = (&spawned, self.cur.scopes.last_mut()) {
                        scope.procs.push(*h_child);
                    }
                    let elems = crate::builtins::proc_spawn_encode(spawned)
                        .into_iter().map(HeapValue::bytes).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M246: lanzamiento desacoplado — sin handles ni atadura al scope.
                OpCode::ProcSpawnDetached => {
                    let env_clear = self.pop();
                    let env = self.pop();
                    let dir = self.pop();
                    let args = self.pop();
                    let program = self.pop();
                    let (HeapValue::Str(program), HeapValue::Obj(ah), HeapValue::Str(dir), HeapValue::Obj(eh), HeapValue::Bool(env_clear)) =
                        (program, args, dir, env, env_clear)
                    else { unreachable!("the checker guarantees the __proc_spawn_detached signature") };
                    let as_strings = |vm: &mut Self, h| -> Vec<String> {
                        vm.as_array(h).iter().map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        }).collect()
                    };
                    let opts = crate::builtins::run_opts_from_flat(&dir, as_strings(self, eh), env_clear, &[], false, false, 0, 0, false);
                    let elems: Vec<HeapValue> = crate::builtins::proc_spawn_detached_encoded(&program, &as_strings(self, ah), &opts)
                        .into_iter().map(HeapValue::bytes).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::SelfCommand => {
                    let items: Vec<HeapValue> = crate::runtime::self_command().into_iter().map(|a| HeapValue::Str(a.into())).collect();
                    let h = self.cur.heap.allocate(Obj::Array(items));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::PreferredLanguages => {
                    let items: Vec<HeapValue> = crate::builtins::preferred_languages().into_iter().map(|a| HeapValue::Str(a.into())).collect();
                    let h = self.cur.heap.allocate(Obj::Array(items));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ProcSpawnPty => {
                    let rows = self.pop();
                    let cols = self.pop();
                    let env_clear = self.pop();
                    let env = self.pop();
                    let dir = self.pop();
                    let args = self.pop();
                    let program = self.pop();
                    let (HeapValue::Str(program), HeapValue::Obj(ah), HeapValue::Str(dir),
                        HeapValue::Obj(eh), HeapValue::Bool(env_clear), HeapValue::Int(cols), HeapValue::Int(rows)) =
                        (program, args, dir, env, env_clear, cols, rows)
                    else { unreachable!("the checker guarantees the __proc_spawn_pty signature") };
                    let as_strings = |vm: &mut Self, h| -> Vec<String> {
                        vm.as_array(h).iter().map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        }).collect()
                    };
                    let opts = crate::builtins::run_opts_from_flat(&dir, as_strings(self, eh), env_clear, &[], false, false, 0, 0, false);
                    let spawned = crate::builtins::proc_spawn_pty_handles(&program, &as_strings(self, ah), &opts, cols, rows);
                    // Mismo atado al scope que __proc_spawn (2e).
                    if let (Ok((h_child, _, _, _)), Some(scope)) = (&spawned, self.cur.scopes.last_mut()) {
                        scope.procs.push(*h_child);
                    }
                    let elems = crate::builtins::proc_spawn_encode(spawned)
                        .into_iter().map(HeapValue::bytes).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ProcResize => {
                    let rows = self.pop();
                    let cols = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Int(cols), HeapValue::Int(rows)) = (handle, cols, rows) else {
                        unreachable!("the checker guarantees ints");
                    };
                    let elems = match crate::builtins::proc_resize(handle, cols, rows) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ProcTryWait => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = crate::builtins::proc_try_wait_encoded(handle)
                        .into_iter().map(HeapValue::bytes).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ProcKill => {
                    let force = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Bool(force)) = (handle, force) else {
                        unreachable!("the checker guarantees int, bool");
                    };
                    crate::builtins::proc_kill(handle, force);
                    self.push(HeapValue::Unit);
                }
                OpCode::ProcPid => {
                    let HeapValue::Int(handle) = self.pop() else { unreachable!("the checker guarantees int") };
                    self.push(HeapValue::Int(crate::builtins::proc_pid(handle)));
                }
                OpCode::ProcHangup => {
                    let h_pty = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Int(h_pty)) = (handle, h_pty) else {
                        unreachable!("the checker guarantees int, int");
                    };
                    crate::builtins::proc_hangup(handle, h_pty);
                    self.push(HeapValue::Unit);
                }

                // --- I/O con buffering: handles de archivo (M11.8) ---
                OpCode::Open => {
                    let mode = self.pop();
                    let path = self.pop();
                    let (HeapValue::Str(path), HeapValue::Str(mode)) = (path, mode) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let elems = match crate::builtins::open_file(&path, &mode) {
                        Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ReadLineHandle => {
                    let handle = match self.pop() {
                        HeapValue::Int(h) => h,
                        _ => unreachable!("the checker guarantees an int"),
                    };
                    let elems = crate::builtins::read_line_handle(handle).map(|l| vec![HeapValue::Str(l.into())]).unwrap_or_default();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::ReadBytesHandle => {
                    let (max, handle) = match (self.pop(), self.pop()) {
                        (HeapValue::Int(m), HeapValue::Int(h)) => (m, h),
                        _ => unreachable!("the checker guarantees two ints"),
                    };
                    let elems = match crate::builtins::read_bytes_handle(handle, max) {
                        Ok(Some(data)) => vec![HeapValue::bytes(b"ok".to_vec()), HeapValue::bytes(data)],
                        Ok(None) => vec![HeapValue::bytes(b"eof".to_vec())],
                        Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::SeekHandle => {
                    let (pos, handle) = match (self.pop(), self.pop()) {
                        (HeapValue::Int(p), HeapValue::Int(h)) => (p, h),
                        _ => unreachable!("the checker guarantees two ints"),
                    };
                    let elems = match crate::builtins::seek_handle(handle, pos) {
                        Ok(p) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(p.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::WriteHandle => {
                    let s = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(s)) = (handle, s) else {
                        unreachable!("the checker guarantees int, string");
                    };
                    let elems = match crate::builtins::write_handle(handle, &s) {
                        Ok(_) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M115.1: escritura binaria en el handle → ["ok"] o ["err", msg].
                OpCode::WriteBytesHandle => {
                    let data = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Bytes(data)) = (handle, data) else {
                        unreachable!("the checker guarantees int, bytes");
                    };
                    let elems = match crate::builtins::write_bytes_handle(handle, &data) {
                        Ok(_) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M115.1: fsync del handle → ["ok"] o ["err", msg].
                OpCode::SyncDataHandle => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::sync_data_handle(handle) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::SyncHandle => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::sync_handle(handle) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M115.2: candado consultivo del archivo → ["ok","1"/"0"] / ["ok"] / ["err", msg].
                OpCode::TryLockHandle => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::try_lock_handle(handle) {
                        Ok(got) => vec![
                            HeapValue::Str("ok".to_string().into()),
                            HeapValue::Str(if got { "1" } else { "0" }.to_string().into()),
                        ],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UnlockHandle => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::unlock_handle(handle) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M115.4: abre un watch de fs → ["ok", handle] o ["err", msg].
                OpCode::WatchOpen => {
                    let HeapValue::Str(path) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = match crate::builtins::watch_open(&path) {
                        Ok(id) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(id.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M115.4: siguiente evento del watch — sondea la cola; si está vacía APARCA la
                // fibra en el fd del self-pipe del watcher y rebobina (patrón StdinRead: al
                // despertar re-ejecuta y re-consulta; un close concurrente la despierta con el
                // handle ausente → error, no un aparcado eterno).
                OpCode::WatchNext => {
                    let HeapValue::Int(ms) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    // ¿Venció el plazo de un aparcado anterior? (io_wait marcó el handle.)
                    if crate::builtins::take_read_timeout(handle) {
                        let elems = vec![HeapValue::Str("timeout".to_string().into())];
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else {
                        match crate::builtins::watch_try_next(handle) {
                            Ok(Some((kind, path))) => {
                                let elems = vec![
                                    HeapValue::Str("ok".to_string().into()),
                                    HeapValue::Str(kind.into()),
                                    HeapValue::Str(path.into()),
                                ];
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            Err(e) => {
                                let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            Ok(None) => match crate::builtins::watch_fd(handle) {
                                // Sin evento aún: aparca en el fd del watcher (con plazo si ms > 0).
                                Err(e) => {
                                    let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                                    let h = self.cur.heap.allocate(Obj::Array(elems));
                                    self.push(HeapValue::Obj(h));
                                }
                                Ok(fd) => {
                                self.push(HeapValue::Int(handle));
                                self.push(HeapValue::Int(ms));
                                self.cur.frames.last_mut().unwrap().ip -= 1;
                                let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                                let deadline = if ms > 0 {
                                    Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64))
                                } else {
                                    None
                                };
                                {
                                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                    sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline });
                                    sh.running -= 1;
                                }
                                let (l, c2) = pos!();
                                if !self.poll_next(l, c2)? { self.stop = true; }
                                }
                            },
                        }
                    }
                }
                // M115.3: chmod → ["ok"] o ["err", msg].
                OpCode::Chmod => {
                    let mode = self.pop();
                    let path = self.pop();
                    let (HeapValue::Str(path), HeapValue::Int(mode)) = (path, mode) else {
                        unreachable!("the checker guarantees string, int");
                    };
                    let elems = match crate::builtins::chmod_path(&path, mode) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // --- std/io (M107.1): stdout/stderr sin salto + flush; arreglo etiquetado. ---
                OpCode::StdoutWrite | OpCode::StderrWrite => {
                    let HeapValue::Str(s) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let r = if matches!(instr, OpCode::StdoutWrite) {
                        crate::builtins::stdout_write(&s)
                    } else {
                        crate::builtins::stderr_write(&s)
                    };
                    let elems = match r {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::StdoutWriteBytes => {
                    let HeapValue::Bytes(b) = self.pop() else {
                        unreachable!("the checker guarantees bytes");
                    };
                    let elems = match crate::builtins::stdout_write_bytes(&b) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::StdoutFlush => {
                    let elems = match crate::builtins::stdout_flush() {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // --- std/io (M107.2): lectura de stdin por bytes, aparcando la fibra. ---
                OpCode::StdinRead => {
                    let HeapValue::Int(max) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    // ¿Hay algo que leer YA (datos o EOF)? Si no, aparca en el poller (fd 0) y
                    // rebobina: al despertar re-ejecuta este opcode y re-consulta — si otra fibra
                    // consumió los datos entre medias, se re-aparca (nunca bloquea en M:1).
                    if crate::builtins::stdin_ready(0) {
                        // Un error de lectura (stdin cerrado/EBADF) se reporta como EOF: el fin
                        // de la entrada, sin tumbar el programa — misma politica en el interprete.
                        let elems = match crate::builtins::stdin_read(max) {
                            Ok(b) if !b.is_empty() => vec![HeapValue::bytes(b)],
                            _ => vec![], // EOF (o error de lectura)
                        };
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else {
                        self.push(HeapValue::Int(max));
                        self.cur.frames.last_mut().unwrap().ip -= 1;
                        let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                        {
                            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                            sh.io_parked.push(IoParked { fd: 0, fiber, pending_write: None, handle: crate::builtins::STDIN_PSEUDO_HANDLE, deadline: None });
                            sh.running -= 1;
                        }
                        let (l, c2) = pos!();
                        if !self.poll_next(l, c2)? { self.stop = true; }
                    }
                }
                OpCode::StdinReadTimeout => {
                    let HeapValue::Int(ms) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let HeapValue::Int(max) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    // ¿Venció el plazo de un aparcado anterior? (io_wait marcó el pseudo-handle 0
                    // y despertó la fibra; este re-ejecutado lo consume.)
                    if crate::builtins::take_read_timeout(crate::builtins::STDIN_PSEUDO_HANDLE) {
                        let elems = vec![HeapValue::bytes(b"timeout".to_vec())];
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else if crate::builtins::stdin_ready(0) {
                        let elems = match crate::builtins::stdin_read(max) {
                            Ok(b) if !b.is_empty() => vec![HeapValue::bytes(b"data".to_vec()), HeapValue::bytes(b)],
                            _ => vec![HeapValue::bytes(b"eof".to_vec())], // EOF (o error)
                        };
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else if ms <= 0 {
                        // Plazo agotado de entrada: sondeo puro.
                        let elems = vec![HeapValue::bytes(b"timeout".to_vec())];
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else {
                        self.push(HeapValue::Int(max));
                        self.push(HeapValue::Int(ms));
                        self.cur.frames.last_mut().unwrap().ip -= 1;
                        let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                        let deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64));
                        {
                            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                            sh.io_parked.push(IoParked { fd: 0, fiber, pending_write: None, handle: crate::builtins::STDIN_PSEUDO_HANDLE, deadline });
                            sh.running -= 1;
                        }
                        let (l, c2) = pos!();
                        if !self.poll_next(l, c2)? { self.stop = true; }
                    }
                }
                // M357 (raylb L1): una señal extra por el canal de `signals()`. El handler escribe en
                // el self-pipe, así que solo tiene efecto con `signals()` ya instalado (el envoltorio
                // de `std/process` lo llama antes).
                OpCode::SignalListen => {
                    let HeapValue::Int(sig) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    self.push(HeapValue::Bool(crate::builtins::signal_listen(sig)));
                }
                // --- std/term (M107.3): isatty / tamaño / modo crudo. ---
                OpCode::TermIsTty => {
                    let HeapValue::Int(fd) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    self.push(HeapValue::Bool(crate::builtins::term_is_tty(fd)));
                }
                OpCode::TermSize => {
                    let elems = match crate::builtins::term_size() {
                        Some((c, r)) => vec![HeapValue::Int(c), HeapValue::Int(r)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::AudioOpen => {
                    let format = self.pop();
                    let latency = self.pop();
                    let channels = self.pop();
                    let rate = self.pop();
                    let (HeapValue::Int(rate), HeapValue::Int(channels), HeapValue::Int(latency), HeapValue::Str(format)) =
                        (rate, channels, latency, format)
                    else {
                        unreachable!("the checker guarantees three ints and a string");
                    };
                    let elems = match crate::builtins::audio_open(rate, channels, latency, &format) {
                        Ok(id) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(id.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::AudioDrain => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::audio_drain(handle) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(String::new().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M398: descartar lo encolado sin cerrar.
                OpCode::AudioFlush => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::audio_flush(handle) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(String::new().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M158: la posición real de reproducción en ms.
                OpCode::AudioPlayed => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::audio_played(handle) {
                        Ok(ms) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(ms.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::TermSizePx => {
                    let elems = match crate::builtins::term_size_px() {
                        Some((w, hp)) => vec![HeapValue::Int(w), HeapValue::Int(hp)],
                        None => vec![],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M146: abre una ventana con webview. BLOQUEA el hilo del worker mientras el
                // hilo principal la crea (~ms; el precedente de bloquear el worker es sqlite).
                OpCode::UiOpen => {
                    let height = self.pop();
                    let width = self.pop();
                    let url = self.pop();
                    let title = self.pop();
                    let (HeapValue::Int(width), HeapValue::Int(height)) = (width, height) else {
                        unreachable!("the checker guarantees two ints");
                    };
                    let (HeapValue::Str(title), HeapValue::Str(url)) = (title, url) else {
                        unreachable!("the checker guarantees two strings");
                    };
                    let elems = match crate::builtins::ui_open(&title, &url, width, height) {
                        Ok(id) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(id.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M210/M224/M230: la ventana con opciones (11 argumentos; se sacan en orden inverso).
                OpCode::UiOpenWith => {
                    let placement = self.pop(); // #245
                    let HeapValue::Str(placement) = placement else {
                        unreachable!("the checker guarantees a string");
                    };
                    let background = self.pop(); // M327
                    let parent = self.pop();
                    let always_on_top = self.pop();
                    let kind = self.pop();
                    let minimizable = self.pop();
                    let titlebar_color = self.pop();
                    let autosave = self.pop();
                    let center = self.pop();
                    let resizable = self.pop();
                    let min_h = self.pop();
                    let min_w = self.pop();
                    let height = self.pop();
                    let width = self.pop();
                    let url = self.pop();
                    let title = self.pop();
                    let (HeapValue::Str(title), HeapValue::Str(url), HeapValue::Str(autosave), HeapValue::Str(titlebar_color)) = (title, url, autosave, titlebar_color) else {
                        unreachable!("the checker guarantees four strings");
                    };
                    let (HeapValue::Int(width), HeapValue::Int(height), HeapValue::Int(min_w), HeapValue::Int(min_h)) = (width, height, min_w, min_h) else {
                        unreachable!("the checker guarantees four ints");
                    };
                    let (HeapValue::Bool(resizable), HeapValue::Bool(center), HeapValue::Bool(minimizable)) = (resizable, center, minimizable) else {
                        unreachable!("the checker guarantees three bools");
                    };
                    // M260: tipo, siempre encima y ventana dueña.
                    let (HeapValue::Str(kind), HeapValue::Bool(always_on_top), HeapValue::Int(parent), HeapValue::Str(background)) = (kind, always_on_top, parent, background) else {
                        unreachable!("the checker guarantees (string, bool, int, string)");
                    };
                    let elems = match crate::builtins::ui_open_with_args(&title, &url, width, height, min_w, min_h, resizable, center, &autosave, &titlebar_color, minimizable, &kind, always_on_top, parent, &background, &placement) {
                        Ok(id) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(id.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M146: JS a la página, fire-and-forget (el despacho al hilo principal es async).
                OpCode::UiEvalJs => {
                    let HeapValue::Str(js) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::ui_eval_js(handle, &js) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M229: foco a una ventana abierta.
                // M232: regex.onig — el motor vive en ray_runtime; aquí solo se materializa el array.
                OpCode::OnigCompile => {
                    let HeapValue::Str(pat) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = crate::builtins::onig_compile(&pat).into_iter().map(|s| HeapValue::Str(s.into())).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::OnigSearch => {
                    let HeapValue::Bool(anchored) = self.pop() else {
                        unreachable!("the checker guarantees a bool");
                    };
                    let HeapValue::Int(from) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let HeapValue::Str(text) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Int(id) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = crate::builtins::onig_search(id, &text, from, anchored).into_iter().map(HeapValue::Int).collect();
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::Platform => {
                    self.push(HeapValue::Str(crate::builtins::platform_name().into()));
                }
                OpCode::Arch => {
                    self.push(HeapValue::Str(crate::builtins::arch_name().into()));
                }
                OpCode::AppInfo => {
                    let items: Vec<HeapValue> = crate::builtins::app_info().into_iter().map(|a| HeapValue::Str(a.into())).collect();
                    let h = self.cur.heap.allocate(Obj::Array(items));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiFrontendUrl => {
                    self.push(HeapValue::Str(crate::builtins::ui_frontend_url().into()));
                }
                OpCode::UiDesktop => {
                    let HeapValue::Str(path) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Str(kind) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = match crate::builtins::ui_desktop(&kind, &path) {
                        Ok(text) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(text.into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiClipboard => {
                    let HeapValue::Str(text) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Str(op) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = match crate::builtins::ui_clipboard(&op, &text) {
                        Ok(s) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(s.into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiSetBackground => {
                    let HeapValue::Str(color) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::ui_set_background(handle, &color) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiSetTitlebar => {
                    let HeapValue::Str(color) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::ui_set_titlebar(handle, &color) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiWindow => {
                    let HeapValue::Str(arg) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Str(op) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::ui_window_value(handle, &op, &arg) {
                        Ok(v) if v.is_empty() => vec![HeapValue::Str("ok".to_string().into())],
                        Ok(v) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(v.into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiFocus => {
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::ui_focus(handle) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M225: reply/reply_json — el escape del literal JS es nativo (lineal).
                OpCode::UiReply => {
                    let HeapValue::Bool(as_json) = self.pop() else {
                        unreachable!("the checker guarantees a bool");
                    };
                    let HeapValue::Str(value) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Int(id) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let HeapValue::Int(handle) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let elems = match crate::builtins::ui_reply(handle, id, &value, as_json) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M226: montajes del esquema ray://.
                OpCode::UiMount => {
                    let (HeapValue::Str(source), HeapValue::Str(prefix), HeapValue::Str(kind)) = (self.pop(), self.pop(), self.pop()) else {
                        unreachable!("the checker guarantees three strings");
                    };
                    let elems = match crate::builtins::ui_mount(&kind, &prefix, &source) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiMountBytes => {
                    let (HeapValue::Bytes(data), HeapValue::Str(path)) = (self.pop(), self.pop()) else {
                        unreachable!("the checker guarantees (string, bytes)");
                    };
                    let elems = match crate::builtins::ui_mount_bytes(&path, data.to_vec()) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M148: menú custom (la decodificación vive en ray_runtime::ui, compartida).
                OpCode::UiMenuAt => {
                    let items = self.pop();
                    let HeapValue::Str(title) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Int(position) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    let HeapValue::Obj(ih) = items else {
                        unreachable!("the checker guarantees a [string]");
                    };
                    let items: Vec<String> = self
                        .as_array(ih)
                        .iter()
                        .map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        })
                        .collect();
                    let elems = match crate::builtins::ui_menu_at(position, &title, &items) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiReplaceMenu => {
                    let items = self.pop();
                    let HeapValue::Str(title) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Obj(ih) = items else {
                        unreachable!("the checker guarantees a [string]");
                    };
                    let items: Vec<String> = self
                        .as_array(ih)
                        .iter()
                        .map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        })
                        .collect();
                    let elems = match crate::builtins::ui_replace_menu(&title, &items) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiSetMenuItem => {
                    let HeapValue::Bool(checked) = self.pop() else {
                        unreachable!("the checker guarantees a bool");
                    };
                    let HeapValue::Bool(enabled) = self.pop() else {
                        unreachable!("the checker guarantees a bool");
                    };
                    let HeapValue::Str(tag) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = match crate::builtins::ui_set_menu_item(&tag, enabled, checked) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiMenu => {
                    let items = self.pop();
                    let HeapValue::Str(title) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Obj(ih) = items else {
                        unreachable!("the checker guarantees a [string]");
                    };
                    let items: Vec<String> = self
                        .as_array(ih)
                        .iter()
                        .map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        })
                        .collect();
                    let elems = match crate::builtins::ui_menu(&title, &items) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M151: menú de APLICACIÓN — mismo cableado que UiMenu.
                OpCode::UiAppMenu => {
                    let items = self.pop();
                    let HeapValue::Str(name) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Obj(ih) = items else {
                        unreachable!("the checker guarantees a [string]");
                    };
                    let items: Vec<String> = self
                        .as_array(ih)
                        .iter()
                        .map(|v| match v {
                            HeapValue::Str(s) => s.to_string(),
                            _ => unreachable!("the checker guarantees [string]"),
                        })
                        .collect();
                    let elems = match crate::builtins::ui_app_menu(&name, &items) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M155: contenido del panel About — 4 strings de la pila (orden inverso).
                OpCode::UiSetAbout => {
                    let mut args = Vec::with_capacity(4);
                    for _ in 0..4 {
                        let HeapValue::Str(s) = self.pop() else {
                            unreachable!("the checker guarantees strings");
                        };
                        args.push(s);
                    }
                    args.reverse();
                    let elems = match crate::builtins::ui_set_about(&args[0], &args[1], &args[2], &args[3]) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M148: diálogo de archivo — MODAL: bloquea el hilo del worker lo que el
                // usuario tarde (clase sqlite/run, documentado).
                OpCode::UiDialogWith => {
                    let HeapValue::Bool(multiple) = self.pop() else { unreachable!("the checker guarantees a bool") };
                    let HeapValue::Obj(fh) = self.pop() else { unreachable!("the checker guarantees a [string]") };
                    let filters: Vec<String> = self.as_array(fh).iter().map(|v| match v { HeapValue::Str(s) => s.to_string(), _ => unreachable!("the checker guarantees [string]") }).collect();
                    let HeapValue::Str(suggested) = self.pop() else { unreachable!("the checker guarantees a string") };
                    let HeapValue::Str(dir) = self.pop() else { unreachable!("the checker guarantees a string") };
                    let HeapValue::Str(title) = self.pop() else { unreachable!("the checker guarantees a string") };
                    let HeapValue::Str(kind) = self.pop() else { unreachable!("the checker guarantees a string") };
                    let elems = match crate::builtins::ui_dialog_with(&kind, &title, &dir, &suggested, &filters, multiple) {
                        Ok(paths) if paths.is_empty() => vec![HeapValue::Str("none".to_string().into())],
                        Ok(paths) => std::iter::once(HeapValue::Str("ok".to_string().into())).chain(paths.into_iter().map(|p| HeapValue::Str(p.into()))).collect(),
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiPopupMenu => {
                    let HeapValue::Obj(ih) = self.pop() else { unreachable!("the checker guarantees a [string]") };
                    let items: Vec<String> = self.as_array(ih).iter().map(|v| match v { HeapValue::Str(s) => s.to_string(), _ => unreachable!("the checker guarantees [string]") }).collect();
                    let HeapValue::Int(handle) = self.pop() else { unreachable!("the checker guarantees an int") };
                    let elems = match crate::builtins::ui_popup_menu(handle, &items) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiMessage => {
                    let HeapValue::Obj(bh) = self.pop() else { unreachable!("the checker guarantees a [string]") };
                    let buttons: Vec<String> = self.as_array(bh).iter().map(|v| match v { HeapValue::Str(s) => s.to_string(), _ => unreachable!("the checker guarantees [string]") }).collect();
                    let HeapValue::Str(style) = self.pop() else { unreachable!("the checker guarantees a string") };
                    let HeapValue::Str(text) = self.pop() else { unreachable!("the checker guarantees a string") };
                    let HeapValue::Str(title) = self.pop() else { unreachable!("the checker guarantees a string") };
                    let elems = match crate::builtins::ui_message(&title, &text, &style, &buttons) {
                        Ok(i) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(i.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UiDialog => {
                    let HeapValue::Str(arg) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let HeapValue::Str(kind) = self.pop() else {
                        unreachable!("the checker guarantees a string");
                    };
                    let elems = match crate::builtins::ui_dialog(&kind, &arg) {
                        Ok(Some(path)) => {
                            vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(path.into())]
                        }
                        Ok(None) => vec![HeapValue::Str("none".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M146: siguiente evento de UI — sondea la cola global; vacía → APARCA la fibra
                // en el fd del self-pipe y rebobina (patrón WatchNext; la cola es del proceso,
                // así que el pseudo-handle del timeout es una constante reservada).
                OpCode::UiNext => {
                    let HeapValue::Int(ms) = self.pop() else {
                        unreachable!("the checker guarantees an int");
                    };
                    if crate::builtins::take_read_timeout(crate::builtins::UI_EVENTS_PSEUDO_HANDLE) {
                        let elems = vec![HeapValue::Str("timeout".to_string().into())];
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else if let Some((kind, window, tag)) = crate::builtins::ui_try_next() {
                        let elems = vec![
                            HeapValue::Str("ok".to_string().into()),
                            HeapValue::Str(kind.into()),
                            HeapValue::Str(window.to_string().into()),
                            HeapValue::Str(tag.into()),
                        ];
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else if ms == 0 {
                        // pepa #342: 0 = sin esperar — la cola está vacía, «timeout» ya.
                        let elems = vec![HeapValue::Str("timeout".to_string().into())];
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    } else {
                        match crate::builtins::ui_event_fd() {
                            Err(e) => {
                                let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            Ok(fd) => {
                                self.push(HeapValue::Int(ms));
                                self.cur.frames.last_mut().unwrap().ip -= 1;
                                let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                                let deadline = if ms > 0 {
                                    Some(std::time::Instant::now() + std::time::Duration::from_millis(ms as u64))
                                } else {
                                    None
                                };
                                {
                                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                    sh.io_parked.push(IoParked {
                                        fd,
                                        fiber,
                                        pending_write: None,
                                        handle: crate::builtins::UI_EVENTS_PSEUDO_HANDLE,
                                        deadline,
                                    });
                                    sh.running -= 1;
                                }
                                let (l, c2) = pos!();
                                if !self.poll_next(l, c2)? { self.stop = true; }
                            }
                        }
                    }
                }
                OpCode::TermRawOn | OpCode::TermRawOff => {
                    let r = if matches!(instr, OpCode::TermRawOn) {
                        crate::builtins::term_raw_on()
                    } else {
                        crate::builtins::term_raw_off()
                    };
                    let elems = match r {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // --- Cliente TCP (M15.2): arreglo etiquetado en el heap; el prelude → Result. ---
                // M355 (raylb L19/L14): el connect SIN plazo también corre en un hilo auxiliar y la fibra
                // aparca sobre el waker (la misma maquinaria que `tcp_connect_timeout`, M306). Antes
                // bloqueaba al worker entero hasta que el SO se rendía (75 s contra un host que descarta
                // los SYN): una malla de fibras se congelaba y el proceso no podía ni salir.
                OpCode::TcpConnect => {
                    let port = match self.pop() { HeapValue::Int(p) => p, _ => unreachable!("the checker guarantees an int") };
                    let host = self.pop();
                    let pending: Result<i64, String> = match host {
                        HeapValue::Int(wh) => Ok(wh), // re-ejecución tras el aparcado
                        HeapValue::Str(host) => crate::builtins::tcp_connect_begin(&host, port, 0),
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    match pending {
                        Err(e) => {
                            let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Ok(wh) => match crate::builtins::tcp_connect_finish(wh) {
                            Some(r) => {
                                let elems = match r {
                                    Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                                    Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                                };
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            None => {
                                // Sigue en curso: aparcar sobre el waker y re-ejecutar al despertar.
                                self.push(HeapValue::Int(wh));
                                self.push(HeapValue::Int(port));
                                self.cur.frames.last_mut().unwrap().ip -= 1;
                                let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                                let fd = crate::builtins::raw_fd(wh).unwrap_or(-1);
                                {
                                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                    sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle: wh, deadline: None });
                                    sh.running -= 1;
                                }
                                let (l, c2) = pos!();
                                if !self.poll_next(l, c2)? { self.stop = true; }
                            }
                        },
                    }
                }
                // M122: connect con PLAZO — espera acotada pero bloqueante (connect_timeout del std);
                // el intento vencido devuelve el error estable "connect timeout".
                // M306 (IDEAS §97 #15): con plazo, el connect corre en un hilo auxiliar y la fibra
                // APARCA sobre el waker (`tcp_connect_begin`); al despertar, el opcode re-ejecutado
                // encuentra el handle del waker donde iba el host y recoge el resultado. Antes la
                // espera acotada retenía al worker entero (una malla de fibras se congelaba).
                OpCode::TcpConnectTimeout => {
                    let ms = match self.pop() { HeapValue::Int(m) => m, _ => unreachable!("the checker guarantees an int") };
                    let port = match self.pop() { HeapValue::Int(p) => p, _ => unreachable!("the checker guarantees an int") };
                    let host = self.pop();
                    // `Ok(Some(wh))` = connect en curso sobre el waker `wh`; `Ok(None)` = resuelto ya
                    // (resultado empujado); `Err` = fallo al arrancar.
                    let pending: Result<Option<i64>, String> = match host {
                        HeapValue::Int(wh) => Ok(Some(wh)), // re-ejecución tras el aparcado
                        // M355: también sin plazo (`ms <= 0`) va por el hilo auxiliar — `tcp_connect_begin`
                        // hace entonces un connect normal, acotado solo por el SO, sin retener al worker.
                        HeapValue::Str(host) => crate::builtins::tcp_connect_begin(&host, port, ms).map(Some),
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    match pending {
                        Ok(None) => {}
                        Err(e) => {
                            let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Ok(Some(wh)) => match crate::builtins::tcp_connect_finish(wh) {
                            Some(r) => {
                                let elems = match r {
                                    Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                                    Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                                };
                                let h = self.cur.heap.allocate(Obj::Array(elems));
                                self.push(HeapValue::Obj(h));
                            }
                            None => {
                                // Sigue en curso: aparcar sobre el waker y re-ejecutar al despertar.
                                self.push(HeapValue::Int(wh));
                                self.push(HeapValue::Int(port));
                                self.push(HeapValue::Int(ms));
                                self.cur.frames.last_mut().unwrap().ip -= 1;
                                let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                                let fd = crate::builtins::raw_fd(wh).unwrap_or(-1);
                                {
                                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                    sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle: wh, deadline: None });
                                    sh.running -= 1;
                                }
                                let (l, c2) = pos!();
                                if !self.poll_next(l, c2)? { self.stop = true; }
                            }
                        },
                    }
                }
                // M124: el resumen del certificado del peer TLS → ["ok", subject, issuer, nb_ms,
                // na_ms, san...] / ["err", msg]. El wrapper de std/net construye el struct PeerCert.
                OpCode::TlsPeerChain => {
                    let handle = match self.pop() { HeapValue::Int(h) => h, _ => unreachable!("the checker guarantees an int") };
                    let elems = match crate::builtins::tls_peer_chain(handle) {
                        Ok(chain) => std::iter::once(HeapValue::bytes(b"ok".to_vec())).chain(chain.into_iter().map(HeapValue::bytes)).collect(),
                        Err(e) => vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::TlsPeerCert => {
                    let handle = match self.pop() { HeapValue::Int(h) => h, _ => unreachable!("the checker guarantees an int") };
                    let elems = match crate::builtins::tls_peer_cert(handle) {
                        Ok(s) => {
                            let mut v = vec![
                                HeapValue::Str("ok".to_string().into()),
                                HeapValue::Str(s.subject.into()),
                                HeapValue::Str(s.issuer.into()),
                                HeapValue::Str(s.not_before_ms.to_string().into()),
                                HeapValue::Str(s.not_after_ms.to_string().into()),
                            ];
                            v.extend(s.san.into_iter().map(|x| HeapValue::Str(x.into())));
                            v
                        }
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M123: la dirección del peer de una conexión TCP/TLS → ["ok", "ip:puerto"] / ["err", msg].
                // M131: normalización Unicode (delegada en ray-runtime; slim = error claro).
                OpCode::UnicodeNormalize => {
                    let form = match self.pop() { HeapValue::Str(f) => f, _ => unreachable!("the checker guarantees a string") };
                    let s = match self.pop() { HeapValue::Str(s) => s, _ => unreachable!("the checker guarantees a string") };
                    match crate::builtins::unicode_normalize(&s, &form) {
                        Ok(out) => self.push(HeapValue::Str(out.into())),
                        Err(e) => return Err(runtime_error(pos!().0, pos!().1, &e)),
                    }
                }
                // M130: half-close — shutdown(SHUT_WR); el peer ve EOF, este lado sigue leyendo.
                OpCode::SocketShutdownWrite => {
                    let handle = match self.pop() { HeapValue::Int(h) => h, _ => unreachable!("the checker guarantees an int") };
                    let elems = match crate::builtins::shutdown_write(handle) {
                        Ok(()) => vec![HeapValue::Str("ok".to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::PeerAddr => {
                    let handle = match self.pop() { HeapValue::Int(h) => h, _ => unreachable!("the checker guarantees an int") };
                    let elems = match crate::builtins::peer_addr(handle) {
                        Ok(a) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(a.into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M20.8: UDP (M20.11: recv cede la fibra; M121: honra el timeout de lectura por handle).
                OpCode::UdpBind => {
                    let port = self.pop();
                    let host = self.pop();
                    let (HeapValue::Str(host), HeapValue::Int(port)) = (host, port) else {
                        unreachable!("the checker guarantees string, int");
                    };
                    let elems = match crate::builtins::udp_bind(&host, port) {
                        Ok(h) => {
                            // M20.11: la VM usa el socket NO bloqueante → udp_recv_from cede al scheduler.
                            let _ = crate::builtins::set_nonblocking(h);
                            vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())]
                        }
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::UdpSendTo => {
                    let data = self.pop();
                    let port = self.pop();
                    let host = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(host), HeapValue::Int(port), HeapValue::Bytes(data)) =
                        (handle, host, port, data)
                    else {
                        unreachable!("the checker guarantees int, string, int, bytes");
                    };
                    let elems = match crate::builtins::udp_send_to(handle, &host, port, &data) {
                        Ok(n) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(n.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M20.11: recv UDP no bloqueante; cede la fibra al scheduler en WouldBlock (como SocketReadBytes).
                OpCode::UdpRecvFrom => {
                    let handle = match self.pop() {
                        HeapValue::Int(h) => h,
                        _ => unreachable!("the checker guarantees an int"),
                    };
                    match crate::builtins::udp_recv_from_nb(handle) {
                        Ok(Some((host, port, data))) => {
                            let elems = vec![
                                HeapValue::bytes(b"ok".to_vec()),
                                HeapValue::bytes(host.into_bytes()),
                                HeapValue::bytes(port.to_string().into_bytes()),
                                HeapValue::bytes(data),
                            ];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Err(e) => {
                            let elems = vec![HeapValue::bytes(b"err".to_vec()), HeapValue::bytes(e.into_bytes())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Ok(None) => {
                            // No hay datagrama: re-ejecuta el opcode al despertar (re-empuja el handle).
                            self.push(HeapValue::Int(handle));
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
                            {
                                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline: crate::builtins::read_deadline(handle) });
                                sh.running -= 1; // aparcada por E/S → worker ocioso
                            }
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                // M19.4b: conexión TLS de cliente. La VM pone el socket en no bloqueante para que el I/O
                // TLS (SocketReadBytes) pueda ceder la fibra, como con un socket plano.
                // M355: el dial TLS aparca como `TcpConnect` — el nombre se valida primero (sin red), el
                // TCP corre en el hilo auxiliar y, al despertar, la sesión se sube sobre ese socket (el
                // handshake de rustls ya era perezoso: ocurre en la primera lectura/escritura, que ceden).
                OpCode::TlsConnect => {
                    let port = match self.pop() { HeapValue::Int(p) => p, _ => unreachable!("the checker guarantees an int") };
                    let host = self.pop();
                    let pending: Result<i64, String> = match host {
                        HeapValue::Int(wh) => Ok(wh), // re-ejecución tras el aparcado
                        HeapValue::Str(host) => crate::builtins::tls_check_server_name(&host)
                            .and_then(|_| crate::builtins::tcp_connect_begin(&host, port, 0))
                            .inspect(|wh| crate::builtins::set_pending_tls_host(*wh, &host)),
                        _ => unreachable!("the checker guarantees a string"),
                    };
                    let done: Option<Result<i64, String>> = match pending {
                        Err(e) => Some(Err(e)),
                        Ok(wh) => match crate::builtins::tcp_connect_finish(wh) {
                            Some(r) => {
                                let host = crate::builtins::take_pending_tls_host(wh).unwrap_or_default();
                                Some(r.and_then(|h| crate::builtins::tls_upgrade(h, &host).inspect_err(|_| crate::builtins::close_handle(h))))
                            }
                            None => {
                                self.push(HeapValue::Int(wh));
                                self.push(HeapValue::Int(port));
                                self.cur.frames.last_mut().unwrap().ip -= 1;
                                let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                                let fd = crate::builtins::raw_fd(wh).unwrap_or(-1);
                                {
                                    let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                    sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle: wh, deadline: None });
                                    sh.running -= 1;
                                }
                                let (l, c2) = pos!();
                                if !self.poll_next(l, c2)? { self.stop = true; }
                                None
                            }
                        },
                    };
                    if let Some(r) = done {
                        let elems = match r {
                            Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                            Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                        };
                        let h = self.cur.heap.allocate(Obj::Array(elems));
                        self.push(HeapValue::Obj(h));
                    }
                }
                // M31.2a: conexión TLS con ALPN h2 (el handshake ya se completó de forma bloqueante en el
                // builtin; tras él se pone no bloqueante para el framing con cesión de fibras).
                OpCode::TlsConnectH2 => {
                    let port = self.pop();
                    let host = self.pop();
                    let (HeapValue::Str(host), HeapValue::Int(port)) = (host, port) else {
                        unreachable!("the checker guarantees string, int");
                    };
                    let elems = match crate::builtins::tls_connect_h2(&host, port) {
                        Ok(h) => {
                            let _ = crate::builtins::tls_set_nonblocking(h);
                            vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())]
                        }
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // raygrpc #387: TLS de cliente con opciones por conexión; como `TlsConnectH2`, el
                // handshake se completa bloqueante y el socket queda no bloqueante.
                OpCode::TlsConnectOpts => {
                    let insecure = self.pop();
                    let ca_pem = self.pop();
                    let protocols = self.pop();
                    let port = self.pop();
                    let host = self.pop();
                    let (HeapValue::Str(host), HeapValue::Int(port), HeapValue::Str(protocols), HeapValue::Str(ca_pem), HeapValue::Bool(insecure)) =
                        (host, port, protocols, ca_pem, insecure)
                    else {
                        unreachable!("the checker guarantees string, int, string, string, bool");
                    };
                    let elems = match crate::builtins::tls_connect_opts(&host, port, &protocols, &ca_pem, insecure) {
                        Ok(h) => {
                            let _ = crate::builtins::tls_set_nonblocking(h);
                            vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())]
                        }
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // M19.4b: envuelve un socket aceptado (ya no bloqueante) en una sesión TLS de servidor.
                // El handshake lo conduce el primer SocketReadBytes, cediendo la fibra si bloquea.
                OpCode::TlsAccept => {
                    let key = self.pop();
                    let cert = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(cert), HeapValue::Str(key)) = (handle, cert, key) else {
                        unreachable!("the checker guarantees int, string, string");
                    };
                    let elems = match crate::builtins::tls_accept(handle, &cert, &key) {
                        Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // Diferido TLS: STARTTLS de cliente — envuelve un TCP plano (ya no bloqueante en la
                // VM) en una sesión TLS de cliente; el handshake lo conduce el primer I/O, cediendo.
                OpCode::TlsUpgrade => {
                    let host = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(host)) = (handle, host) else {
                        unreachable!("the checker guarantees int, string");
                    };
                    let elems = match crate::builtins::tls_upgrade(handle, &host) {
                        Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // raygrpc #384: TlsAccept anunciando protocolos ALPN.
                OpCode::TlsAcceptAlpn => {
                    let protocols = self.pop();
                    let key = self.pop();
                    let cert = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(cert), HeapValue::Str(key), HeapValue::Str(protocols)) = (handle, cert, key, protocols) else {
                        unreachable!("the checker guarantees int, string, string, string");
                    };
                    let elems = match crate::builtins::tls_accept_alpn(handle, &cert, &key, &protocols) {
                        Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                // raygrpc #384: el protocolo ALPN negociado (conduce el handshake pendiente).
                OpCode::TlsAlpn => {
                    let handle = match self.pop() { HeapValue::Int(h) => h, _ => unreachable!("the checker guarantees an int") };
                    // El handshake pendiente no se espera con el hilo: la fibra aparca en el socket
                    // (como `SocketRead`) y el opcode se re-ejecuta cuando el peer habla.
                    let elems = match crate::builtins::tls_alpn_nb(handle) {
                        Ok(Some(p)) => Some(vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(p.into())]),
                        Err(e) => Some(vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())]),
                        Ok(None) => None,
                    };
                    match elems {
                        Some(elems) => {
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        None => {
                            self.push(HeapValue::Int(handle));
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
                            {
                                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline: crate::builtins::read_deadline(handle) });
                                sh.running -= 1;
                            }
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                // rayreq #250: STARTTLS de cliente sin verificar el certificado.
                OpCode::TlsUpgradeInsecure => {
                    let host = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(host)) = (handle, host) else {
                        unreachable!("the checker guarantees int, string");
                    };
                    let elems = match crate::builtins::tls_upgrade_insecure(handle, &host) {
                        Ok(h) => vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())],
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::SocketRead => {
                    let handle = match self.pop() {
                        HeapValue::Int(h) => h,
                        _ => unreachable!("the checker guarantees an int"),
                    };
                    // M15.5: lectura no bloqueante. WouldBlock (Ok(None)) → aparcar la fibra y reintentar.
                    match crate::builtins::socket_read_nb(handle) {
                        Ok(Some(s)) => {
                            let elems = vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(s.into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Err(e) => {
                            let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Ok(None) => {
                            // Re-empuja el handle y rebobina al SocketRead: al despertar lo re-ejecuta.
                            self.push(HeapValue::Int(handle));
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            // M17: guarda el fd del socket para que el scheduler lo registre en el poller.
                            let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
                            {
                                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline: crate::builtins::read_deadline(handle) });
                                sh.running -= 1; // aparcada por E/S → worker ocioso
                            }
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                OpCode::SocketWrite => {
                    let s = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Str(s)) = (handle, s) else {
                        unreachable!("the checker guarantees int, string");
                    };
                    // Cesión en `socket_write` (como SocketWriteBytes): escritura parcial de los octetos
                    // UTF-8; si el buffer se llena, cede la fibra (el resto pendiente vive en bytes, lo que
                    // evita reconstruir un string roto a mitad de carácter multibyte).
                    // §535: sobre una sesión TLS que aún negocia, antes se completa el handshake.
                    let bytes = s.as_bytes().to_vec();
                    let Some(written) = self.tls_aware_write(handle, &bytes, false) else {
                        let (line, col) = pos!();
                        self.park_tls_handshake(handle, HeapValue::Str(s), line, col)?;
                        return Ok(None);
                    };
                    match written {
                        Ok(n) if n == bytes.len() => {
                            let elems = vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(String::new().into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Ok(n) => {
                            let (line, col) = pos!();
                            self.park_write(handle, bytes[n..].to_vec(), line, col)?;
                            return Ok(None);
                        }
                        Err(e) => {
                            let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                    }
                }
                // --- Servidor TCP (M15.3) ---
                OpCode::TcpListen => {
                    let port = self.pop();
                    let host = self.pop();
                    let (HeapValue::Str(host), HeapValue::Int(port)) = (host, port) else {
                        unreachable!("the checker guarantees string, int");
                    };
                    let elems = match crate::builtins::tcp_listen(&host, port) {
                        Ok(h) => {
                            // M15.5: escucha NO bloqueante → tcp_accept cede al scheduler.
                            let _ = crate::builtins::set_nonblocking(h);
                            vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(h.to_string().into())]
                        }
                        Err(e) => vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())],
                    };
                    let h = self.cur.heap.allocate(Obj::Array(elems));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::TcpAccept => {
                    let handle = match self.pop() {
                        HeapValue::Int(h) => h,
                        _ => unreachable!("the checker guarantees an int"),
                    };
                    // M306 (IDEAS §97 #14): `set_read_timeout(listener, ms)` aplica también al
                    // accept — el aparcado ya llevaba el deadline, pero al vencer la fibra
                    // despertaba, reintentaba y volvía a aparcar (para siempre). La marca del
                    // scheduler se consume aquí, como en las lecturas: "read timeout".
                    let accepted = if crate::builtins::take_read_timeout(handle) {
                        Err("read timeout".to_string())
                    } else {
                        crate::builtins::tcp_accept_nb(handle)
                    };
                    // M15.5: accept no bloqueante. WouldBlock (Ok(None)) → aparcar y reintentar.
                    match accepted {
                        Ok(Some(c)) => {
                            let elems = vec![HeapValue::Str("ok".to_string().into()), HeapValue::Str(c.to_string().into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Err(e) => {
                            let elems = vec![HeapValue::Str("err".to_string().into()), HeapValue::Str(e.into())];
                            let h = self.cur.heap.allocate(Obj::Array(elems));
                            self.push(HeapValue::Obj(h));
                        }
                        Ok(None) => {
                            self.push(HeapValue::Int(handle));
                            self.cur.frames.last_mut().unwrap().ip -= 1;
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            // M17: guarda el fd del socket para que el scheduler lo registre en el poller.
                            let fd = crate::builtins::raw_fd(handle).unwrap_or(-1);
                            {
                                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                sh.io_parked.push(IoParked { fd, fiber, pending_write: None, handle, deadline: crate::builtins::read_deadline(handle) });
                                sh.running -= 1; // aparcada por E/S → worker ocioso
                            }
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                }
                OpCode::LocalPort => match self.pop() {
                    HeapValue::Int(h) => self.push(HeapValue::Int(crate::builtins::local_port(h))),
                    _ => unreachable!("the checker guarantees an int"),
                },
                // M56.4: timeout de lectura del socket. En la VM el efecto real lo aplica el
                // scheduler (deadline al aparcar la fibra); aquí solo se registra.
                OpCode::SocketSetReadTimeout => {
                    let ms = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Int(ms)) = (handle, ms) else {
                        unreachable!("the checker guarantees int, int");
                    };
                    crate::builtins::socket_set_read_timeout(handle, ms);
                    self.push(HeapValue::Unit);
                }
                // raysec #234: timeout de escritura (total).
                OpCode::SocketSetWriteTimeout => {
                    let ms = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Int(ms)) = (handle, ms) else {
                        unreachable!("the checker guarantees int, int");
                    };
                    crate::builtins::socket_set_write_timeout(handle, ms);
                    self.push(HeapValue::Unit);
                }
                // M203: TCP_NODELAY del socket (total).
                OpCode::SocketSetNodelay => {
                    let on = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Bool(on)) = (handle, on) else {
                        unreachable!("the checker guarantees int, bool");
                    };
                    crate::builtins::socket_set_nodelay(handle, on);
                    self.push(HeapValue::Unit);
                }
                // raystat #208: SO_SNDBUF/SO_RCVBUF del socket.
                OpCode::SocketSetBuffer => {
                    let bytes = self.pop();
                    let send = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Bool(send), HeapValue::Int(bytes)) = (handle, send, bytes) else {
                        unreachable!("the checker guarantees int, bool, int");
                    };
                    self.push(HeapValue::Int(crate::builtins::socket_set_buffer(handle, send, bytes)));
                }
                // M207: SO_KEEPALIVE del socket (total).
                OpCode::SocketSetKeepalive => {
                    let on = self.pop();
                    let handle = self.pop();
                    let (HeapValue::Int(handle), HeapValue::Bool(on)) = (handle, on) else {
                        unreachable!("the checker guarantees int, bool");
                    };
                    crate::builtins::socket_set_keepalive(handle, on);
                    self.push(HeapValue::Unit);
                }
                OpCode::Close => {
                    // Ad-hoc polimórfico: un handle de archivo (int, M11.8) o un canal (M12.1).
                    match self.pop() {
                        HeapValue::Int(h) => {
                            crate::builtins::close_handle(h);
                            self.push(HeapValue::Int(0));
                        }
                        // Cerrar un canal: marcarlo cerrado y despertar a TODOS sus receptores bloqueados
                        // (recibirán [] → None). Devuelve unit. M12.2: cerrar un canal con un EMISOR
                        // bloqueado es un error de programa (alguien todavía esperaba enviar) → error de
                        // ejecución en el sitio del `close` (determinista, a diferencia de "panic en otra
                        // fibra").
                        HeapValue::Channel(ch) => {
                            // M38.3b paso 2: un ÚNICO lock para todo el cierre. El `if ... && matches!(...)`
                            // hacía dos `self.sched()` en la misma condición con guards solapados → doble-lock
                            // del Mutex no reentrante = DEADLOCK cuando el canal tenía un receptor aparcado.
                            let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                            // M98.3: close sobre un handle stale (canal liberado = ya cerrado y drenado)
                            // es no-op, igual que el doble close de siempre (idempotente).
                            if sh.chan(ch).is_none() {
                                drop(sh);
                                self.cur.stack.push(HeapValue::Unit);
                                return Ok(None);
                            }
                            sh.chan_mut(ch).expect("just checked live").closed = true;
                            let mut i = 0;
                            while i < sh.parked.len() {
                                if sh.parked[i].on == ch && matches!(sh.parked[i].waiting, Waiting::Recv) {
                                    let parked = sh.parked.remove(i);
                                    Self::wake_recv(&self.cur, &mut sh, parked.fiber, Vec::new());
                                } else if sh.parked[i].on == ch && matches!(sh.parked[i].waiting, Waiting::Send(_)) {
                                    // M190: un emisor bloqueado (cola llena o rendezvous) despierta con
                                    // su `send` fallando — su valor pendiente se descarta con la fibra
                                    // aparcada. Antes: "close on a channel with a blocked sender" aquí.
                                    let mut parked = sh.parked.remove(i);
                                    parked.fiber.pending_error = Some("send on a closed channel".to_string());
                                    Self::wake_sender(&mut sh, parked.fiber);
                                } else {
                                    i += 1;
                                }
                            }
                            Self::wake_select_waiters(&mut sh, ch); // M12.4: un canal cerrado está "listo" para un select
                            // M98.3: cerrado y ya drenado (cola vacía) → liberable de inmediato; si aún
                            // hay valores en tránsito, lo libera el recv que lo vacíe.
                            if sh.chan(ch).expect("just checked live").queue.is_empty() {
                                sh.free_channel(ch);
                            }
                            self.cur.stack.push(HeapValue::Unit);
                        }
                        _ => unreachable!("the checker guarantees a handle (int) or a Channel"),
                    }
                }

                // --- Matemáticas (M15.1a) ---
                // Una sola rama para las 10 funciones float -> float; delega en el helper compartido
                // con el intérprete (mismo cálculo → oráculo cuadra, incl. NaN/inf).
                OpCode::MathF(f) => match self.pop() {
                    HeapValue::Float(x) => self.push(HeapValue::Float(crate::builtins::apply_mathf(*f, x))),
                    _ => unreachable!("the checker guarantees a float"),
                },
                OpCode::Pow => {
                    let exp = self.pop();
                    let base = self.pop();
                    let (HeapValue::Float(base), HeapValue::Float(exp)) = (base, exp) else {
                        unreachable!("the checker guarantees two floats");
                    };
                    self.push(HeapValue::Float(base.powf(exp)));
                }
                // M65.2: atan2(y, x) — mismo f64::atan2 que el intérprete → el oráculo cuadra.
                OpCode::Atan2 => {
                    let x = self.pop();
                    let y = self.pop();
                    let (HeapValue::Float(y), HeapValue::Float(x)) = (y, x) else {
                        unreachable!("the checker guarantees two floats");
                    };
                    self.push(HeapValue::Float(y.atan2(x)));
                }
                // M49.1b: abs/min/max/pi/e ya no tienen opcode (funciones puras en `std/math`).

                // --- Reloj y aleatoriedad (M15.1b): delegan en los helpers compartidos. ---
                OpCode::Now => self.push(HeapValue::Int(crate::builtins::now_millis())),
                // errno del hilo actual (std/ffi.errno): las fibras de la VM no se mueven de hilo
                // dentro de una secuencia sin cesión → leído justo tras la extern, es el suyo.
                OpCode::FfiErrno => self.push(HeapValue::Int(crate::ffi::errno())),
                OpCode::FfiLibAvailable => match self.pop() {
                    HeapValue::Str(lib) => self.push(HeapValue::Bool(crate::ffi::library_available(&lib))),
                    _ => unreachable!("the checker guarantees a string"),
                },
                OpCode::FfiNull => self.push(HeapValue::Ptr(0)),
                OpCode::FfiOffset => {
                    let n = match self.pop() { HeapValue::Int(n) => n, _ => unreachable!("the checker guarantees an int") };
                    let p = match self.pop() { HeapValue::Ptr(p) => p, _ => unreachable!("the checker guarantees a ptr") };
                    let q = crate::ffi::offset_ptr(p, n).map_err(|m| runtime_error(pos!().0, pos!().1, &m))?;
                    self.push(HeapValue::Ptr(q));
                }
                OpCode::FfiAddr => match self.pop() {
                    HeapValue::Ptr(p) => self.push(HeapValue::Int(p)),
                    _ => unreachable!("the checker guarantees a ptr"),
                },
                OpCode::FfiRead => {
                    let n = match self.pop() { HeapValue::Int(n) => n, _ => unreachable!("the checker guarantees an int") };
                    let p = match self.pop() { HeapValue::Ptr(p) => p, _ => unreachable!("the checker guarantees a ptr") };
                    let data = crate::ffi::read_ptr(p, n).map_err(|m| runtime_error(pos!().0, pos!().1, &m))?;
                    self.push(HeapValue::bytes(data));
                }
                OpCode::Monotonic => self.push(HeapValue::Int(crate::builtins::monotonic_millis())),
                OpCode::MonotonicNanos => self.push(HeapValue::Int(crate::builtins::monotonic_nanos())),
                OpCode::LocalOffset => match self.pop() {
                    HeapValue::Int(ms) => self.push(HeapValue::Int(crate::builtins::local_offset_ms(ms))),
                    _ => unreachable!("the checker guarantees an int"),
                },
                OpCode::Sleep => match self.pop() {
                    HeapValue::Int(ms) => {
                        // M57.2: dormir es COOPERATIVO — la fibra se aparca con un deadline sin fd
                        // (la maquinaria de M56.4) y las demás siguen corriendo. Antes:
                        // `thread::sleep` bloqueaba el worker entero (en M:1, todas las fibras).
                        // El resultado (unit) se empuja ANTES de aparcar y el ip NO se rebobina:
                        // al despertar, la fibra continúa tras el sleep (no lo re-ejecuta).
                        self.push(HeapValue::Unit);
                        if ms > 0 {
                            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
                            let fiber = { Self::ensure_parkable(&self.cur).map_err(|m| runtime_error(pos!().0, pos!().1, m))?; Self::take_current_fiber(&mut self.cur) };
                            {
                                let mut sh = self.shared.lock().expect("the scheduler Mutex should not be poisoned");
                                sh.io_parked.push(IoParked { fd: -1, fiber, pending_write: None, handle: -1, deadline: Some(deadline) });
                                sh.running -= 1; // aparcada durmiendo → worker ocioso
                            }
                            let (l, c2) = pos!();
                            if !self.poll_next(l, c2)? { self.stop = true; }
                        }
                    }
                    _ => unreachable!("the checker guarantees an int"),
                },
                OpCode::Random => self.push(HeapValue::Float(crate::builtins::random_f64())),
                OpCode::RandomInt => match self.pop() {
                    HeapValue::Int(n) => self.push(HeapValue::Int(crate::builtins::random_int(n))),
                    _ => unreachable!("the checker guarantees an int"),
                },
                // M68.1: fija la semilla del PRNG (reproducibilidad).
                OpCode::RandomSeed => match self.pop() {
                    HeapValue::Int(n) => {
                        crate::builtins::random_seed(n);
                        self.push(HeapValue::Unit);
                    }
                    _ => unreachable!("the checker guarantees an int"),
                },

                // --- Structs (M3.2) ---
                OpCode::MakeStruct(idx) => {
                    // TA1: la instancia lleva solo el índice de su def + los valores en orden de
                    // declaración — cero clones de nombres (antes: nombre + N nombres de campo,
                    // Strings, POR instancia).
                    let arity = self.program.structs[*idx].fields.len();
                    let mut fields = Vec::with_capacity(arity);
                    for _ in 0..arity {
                        fields.push(self.pop());
                    }
                    fields.reverse(); // orden de declaración
                    let h = self.cur.heap.allocate(Obj::Struct(VmStruct { struct_idx: *idx, fields }));
                    self.push(HeapValue::Obj(h));
                }
                OpCode::MakeEnum(enum_id, tag) => {
                    // La aridad la da la tabla; sacamos ese tanto de payload.
                    let arity = self.program.enums[*enum_id].variants[*tag].arity;
                    // TA4: una variante SIN payload es inmutable y sin identidad observable → un solo
                    // objeto canónico por fibra, reusado en cada construcción (raíz del GC en collect).
                    if arity == 0 {
                        let h = self.unit_enum(*enum_id, *tag);
                        self.push(HeapValue::Obj(h));
                    } else {
                        let mut payload = Vec::with_capacity(arity);
                        for _ in 0..arity {
                            payload.push(self.pop());
                        }
                        payload.reverse(); // orden de declaración
                        let h = self.cur.heap.allocate(Obj::Enum(VmEnum { enum_id: *enum_id as u32, tag: *tag as u32, payload }));
                        self.push(HeapValue::Obj(h));
                    }
                }
                OpCode::EnumTagEq(tag) => {
                    let h = self.pop_obj();
                    let matches = self.as_enum(h).tag as usize == *tag;
                    self.push(HeapValue::Bool(matches));
                }
                OpCode::GetEnumField(i) => {
                    let h = self.pop_obj();
                    let v = self.as_enum(h).payload[*i].clone();
                    self.push(v);
                }
                OpCode::MatchFail => {
                    return Err(runtime_error(pos!().0, pos!().1, "no match branch matched (should not happen)"));
                }
                // MM4: kernel del producto punto (`for k in lo..hi { s = s + a[k]*b[k]; }`).
                // Si los locales tienen la forma rápida, el bucle ENTERO corre en dot_range_fast
                // (misma secuencia mul→add, mismo orden → resultado bit a bit idéntico) y se
                // salta el bytecode del bucle. Si no, NO hace nada y cae al bucle interpretado
                // de detrás: deopt — la semántica de errores es la del bytecode normal, no una
                // segunda implementación.
                OpCode::DotRange { acc, a, b, k, end, exit } => {
                    if let Some(target) = self.dot_range_fast(*acc, *a, *b, *k, *end, *exit) {
                        self.cur.frames[fi].ip = target;
                    }
                }
                // R7: el cuerpo completo de una `run_*` interna de std/regex — despacha al crate
                // `regex` de ray-runtime (la MISMA traducción de dialecto y caché por hilo que el
                // binario nativo, R5). Los argumentos se leen de los locales del marco SIN clonar
                // los strings (el texto puede ser largo): préstamos directos, el resultado se
                // materializa en datos Rust planos, y los préstamos terminan antes de tocar el heap.
                #[cfg(all(feature = "regex", not(target_arch = "wasm32")))]
                OpCode::RegexNative { f, opt } => {
                    use crate::bytecode::RegexNativeFn as R;
                    use ray_runtime::regex as rx;
                    // Resultado intermedio plano: separa el préstamo de los argumentos (marco +
                    // heap, inmutable) de la construcción del valor de retorno (heap, mutable).
                    enum Out {
                        Bool(bool),
                        Str(String),
                        Strs(Vec<String>),
                        Span(Option<(i64, i64)>),
                        Caps(Option<Vec<Option<(i64, i64)>>>),
                        CapsStr(Option<Vec<Option<String>>>),
                    }
                    let out = {
                        let base = self.cur.frames.last().expect("hay un marco activo").locals_base;
                        // El cuerpo sintético no captura nada → los params son siempre Plain.
                        let plain = |slot: usize| match &self.cur.locals[base + slot] {
                            Local::Plain(v) => v,
                            Local::Boxed(_) => unreachable!("the synthetic body captures nothing"),
                        };
                        let HeapValue::Obj(ph) = plain(0) else {
                            unreachable!("the checker guarantees the Prog struct")
                        };
                        let Obj::Struct(s) = self.cur.heap.get(*ph) else {
                            unreachable!("the checker guarantees a struct")
                        };
                        // El campo `pat` del Prog retiene el patrón FUENTE, ya validado por el
                        // parser raylang de std/regex (R5): al crate solo llegan patrones válidos.
                        let pat_pos = self.program.structs[s.struct_idx]
                            .fields
                            .iter()
                            .position(|n| n == "pat")
                            .expect("Prog retiene el patrón fuente (campo `pat`, R5)");
                        let HeapValue::Str(pat) = &s.fields[pat_pos] else {
                            unreachable!("the checker guarantees `pat` is a string")
                        };
                        let HeapValue::Str(text) = plain(1) else {
                            unreachable!("the checker guarantees the text string")
                        };
                        match f {
                            R::Full => Out::Bool(rx::full_match(pat, text)),
                            R::Search => Out::Bool(rx::search(pat, text)),
                            R::Find => Out::Span(rx::find(pat, text)),
                            R::FindAll => Out::Strs(rx::find_all(pat, text)),
                            R::ReplaceAll => {
                                let HeapValue::Str(repl) = plain(2) else {
                                    unreachable!("the checker guarantees the replacement string")
                                };
                                Out::Str(rx::replace_all(pat, text, repl))
                            }
                            R::Captures => Out::Caps(rx::captures(pat, text)),
                            R::CapturesStr => Out::CapsStr(rx::captures_str(pat, text)),
                        }
                    };
                    let v = match out {
                        Out::Bool(b) => HeapValue::Bool(b),
                        Out::Str(s) => HeapValue::Str(s.into()),
                        Out::Strs(xs) => {
                            let elems: Vec<HeapValue> = xs.into_iter().map(|x| HeapValue::Str(x.into())).collect();
                            HeapValue::Obj(self.cur.heap.allocate(Obj::Array(elems)))
                        }
                        Out::Span(sp) => {
                            let payload = sp.map(|ab| self.regex_span(ab));
                            self.regex_option(*opt, payload)
                        }
                        Out::Caps(c) => {
                            let payload = c.map(|groups| {
                                let elems: Vec<HeapValue> = groups
                                    .into_iter()
                                    .map(|g| {
                                        let p = g.map(|ab| self.regex_span(ab));
                                        self.regex_option(*opt, p)
                                    })
                                    .collect();
                                HeapValue::Obj(self.cur.heap.allocate(Obj::Array(elems)))
                            });
                            self.regex_option(*opt, payload)
                        }
                        Out::CapsStr(c) => {
                            let payload = c.map(|groups| {
                                let elems: Vec<HeapValue> = groups
                                    .into_iter()
                                    .map(|g| self.regex_option(*opt, g.map(|x| HeapValue::Str(x.into()))))
                                    .collect();
                                HeapValue::Obj(self.cur.heap.allocate(Obj::Array(elems)))
                            });
                            self.regex_option(*opt, payload)
                        }
                    };
                    self.push(v);
                }
                // Sin la feature `regex` el compilador nunca emite este opcode (la Pike VM
                // raylang se compila y ejecuta tal cual — el fallback es la implementación real).
                #[cfg(not(all(feature = "regex", not(target_arch = "wasm32"))))]
                OpCode::RegexNative { .. } => {
                    unreachable!("RegexNative is only emitted with the `regex` feature")
                }
                OpCode::GetField(id) => {
                    // M454: la posición sale de la tabla `[campo][struct]` del programa (la instancia
                    // no lleva nombres, TA1).
                    let h = self.pop_obj();
                    let s = self.as_struct(h);
                    let pos = self.program.field_at(*id, s.struct_idx);
                    let v = s.fields[pos].clone();
                    self.push(v);
                }
                OpCode::SetField(id) => {
                    let v = self.pop();
                    let h = self.pop_obj();
                    let pos = self.program.field_at(*id, self.as_struct(h).struct_idx);
                    self.as_struct_mut(h).fields[pos] = v;
                }

                OpCode::Call(idx, argc) => {
                    if self.cur.frames.len() >= max_frames() {
                        return Err(runtime_error(pos!().0, pos!().1, &crate::runtime::stack_overflow_message()));
                    }
                    let base = self.open_frame_locals(*idx, *argc);
                    self.cur.frames.push(CallFrame {
                        function: *idx, ip: 0, locals_base: base, upvalues: Vec::new(), stack_base: self.cur.stack.len(),
                    });
                    if profile::enabled() {
                        self.cur.prof.enter(*idx, self.cur.frames.len());
                    }
                }
                // M13.3b: llamada en cola — REUTILIZA el marco actual (no crece la pila de marcos).
                // En posición de cola, el valor de esta llamada es el de la función actual, así que
                // el resultado caerá en la misma posición de la pila. No hay límite que comprobar:
                // ese es justo el punto (recursión de cola en O(1) marcos).
                OpCode::TailCall(idx, argc) => {
                    // V12: el marco actual es el TOPE del register file → su ventana se trunca y
                    // la de la nueva función se abre en el mismo sitio (los argumentos viven en
                    // la pila de OPERANDOS, aparte, así que sobreviven al truncado).
                    self.cur.locals.truncate(self.cur.frames[fi].locals_base);
                    let nbase = self.push_locals(*idx);
                    for i in (0..*argc).rev() {
                        let v = self.pop();
                        self.put_arg_at(nbase + i, v);
                    }
                    if profile::enabled() {
                        self.cur.prof.leave(self.cur.frames.len());
                        self.cur.prof.enter(*idx, self.cur.frames.len());
                    }
                    self.cur.frames[fi].function = *idx;
                    self.cur.frames[fi].ip = 0;
                    self.cur.frames[fi].locals_base = nbase;
                    self.cur.frames[fi].upvalues = Vec::new();
                }

                // --- Funciones de primera clase (M4.1) ---
                OpCode::Function(idx) => self.push(HeapValue::Function(*idx)),
                OpCode::CallValue(argc) => {
                    if self.cur.frames.len() >= max_frames() {
                        return Err(runtime_error(pos!().0, pos!().1, &crate::runtime::stack_overflow_message()));
                    }
                    // M454: el llamado está BAJO sus argumentos; se lee ahí y los argumentos pasan
                    // de la pila a los locales sin un `Vec` intermedio por llamada.
                    let callee_at = self.cur.stack.len() - *argc - 1;
                    let (fn_idx, upvalues) = match &self.cur.stack[callee_at] {
                        HeapValue::Function(i) => (*i, Vec::new()),
                        HeapValue::Obj(h) => match self.cur.heap.get(*h) {
                            Obj::Closure(c) => (c.index, c.upvalues.clone()),
                            _ => unreachable!("the checker guarantees a function"),
                        },
                        _ => unreachable!("the checker guarantees a function"),
                    };
                    let base = self.open_frame_locals(fn_idx, *argc);
                    self.pop(); // el llamado
                    self.cur.frames.push(CallFrame {
                        function: fn_idx, ip: 0, locals_base: base, upvalues, stack_base: self.cur.stack.len(),
                    });
                    if profile::enabled() {
                        self.cur.prof.enter(fn_idx, self.cur.frames.len());
                    }
                }
                // M97.2: `__try_call(f)` — llama a `f` en ESTA fibra dejando un marcador de
                // recuperación. La llamada en sí es la de `CallValue` con 0 argumentos; lo único
                // propio es el marcador. El resultado (`[]` o `[msg]`) lo empuja el `Return` que
                // cierra el marcador (camino bueno) o el manejador de errores del bucle (camino
                // malo), no este opcode.
                OpCode::TryCall => {
                    if self.cur.frames.len() >= max_frames() {
                        return Err(runtime_error(pos!().0, pos!().1, &crate::runtime::stack_overflow_message()));
                    }
                    let (fn_idx, upvalues) = match self.pop() {
                        HeapValue::Function(i) => (i, Vec::new()),
                        HeapValue::Obj(h) => match self.cur.heap.get(h) {
                            Obj::Closure(c) => (c.index, c.upvalues.clone()),
                            _ => unreachable!("the checker guarantees a function"),
                        },
                        _ => unreachable!("the checker guarantees a function"),
                    };
                    // El marcador se toma TRAS sacar la closure: `stack_len` es la altura sobre la
                    // que irá el resultado, igual que la vería un `Return` normal.
                    self.cur.try_markers.push(crate::vm::sched::TryMarker {
                        frames_len: self.cur.frames.len(),
                        stack_len: self.cur.stack.len(),
                        scopes_len: self.cur.scopes.len(),
                    });
                    let base = self.push_locals(fn_idx);
                    self.cur.frames.push(CallFrame {
                        function: fn_idx, ip: 0, locals_base: base, upvalues, stack_base: self.cur.stack.len(),
                    });
                    if profile::enabled() {
                        self.cur.prof.enter(fn_idx, self.cur.frames.len());
                    }
                }
                // M13.3b: llamada indirecta en cola — reutiliza el marco actual.
                OpCode::TailCallValue(argc) => {
                    let mut args_rev = Vec::with_capacity(*argc);
                    for _ in 0..*argc {
                        args_rev.push(self.pop());
                    }
                    let (fn_idx, upvalues) = match self.pop() {
                        HeapValue::Function(i) => (i, Vec::new()),
                        HeapValue::Obj(h) => match self.cur.heap.get(h) {
                            Obj::Closure(c) => (c.index, c.upvalues.clone()),
                            _ => unreachable!("the checker guarantees a function"),
                        },
                        _ => unreachable!("the checker guarantees a function"),
                    };
                    self.cur.locals.truncate(self.cur.frames[fi].locals_base); // V12: ver TailCall
                    let nbase = self.push_locals(fn_idx);
                    for (j, val) in args_rev.into_iter().enumerate() {
                        self.put_arg_at(nbase + *argc - 1 - j, val);
                    }
                    if profile::enabled() {
                        self.cur.prof.leave(self.cur.frames.len());
                        self.cur.prof.enter(fn_idx, self.cur.frames.len());
                    }
                    self.cur.frames[fi].function = fn_idx;
                    self.cur.frames[fi].ip = 0;
                    self.cur.frames[fi].locals_base = nbase;
                    self.cur.frames[fi].upvalues = upvalues;
                }

                // --- Closures (M4.2) ---
                OpCode::Closure(idx) => {
                    // Armamos el arreglo de upvalues tomando las celdas que indica la
                    // función, del marco actual (un local boxeado, o un upvalue propio
                    // para la captura transitiva).
                    let descs = self.program.functions[*idx].upvalues.clone();
                    let mut upvalues = Vec::with_capacity(descs.len());
                    for d in &descs {
                        let cell = match d.source {
                            UpvalueSource::Local(slot) => match &self.cur.locals[base + slot] {
                                Local::Boxed(h) => *h,
                                Local::Plain(_) => unreachable!("a captured local must be boxed"),
                            },
                            UpvalueSource::Upvalue(u) => self.cur.frames[fi].upvalues[u],
                        };
                        upvalues.push(cell);
                    }
                    let h = self.cur.heap.allocate(Obj::Closure(VmClosure { index: *idx, upvalues }));
                    self.push(HeapValue::Obj(h));
                }

                OpCode::Return => {
                    let result = self.pop();
                    return self.do_return(result);
                }
                OpCode::ReturnLocal(slot) => {
                    // El marco muere aquí: el valor sale del slot (un `Boxed` se lee de su celda).
                    let result = match &mut self.cur.locals[base + *slot] {
                        Local::Plain(v) => std::mem::replace(v, HeapValue::Unit),
                        Local::Boxed(_) => self.get_local(base, *slot),
                    };
                    return self.do_return(result);
                }
            }
            Ok(None)
    }
    /// FFI (M41): la llamada a una función C, con sus callbacks (IDEAS §131). Vive fuera de
    /// `exec_instr` a propósito: es código frío y grande, y dentro del despacho empeoraba el
    /// bucle caliente de todos los programas (PERFORMANCE §31).
    /// Núcleo caliente: ejecuta instrucciones del conjunto caliente desde `ip` mientras el caso
    /// sea el común (locales sin boxear, int/float) y devuelve el `ip` donde se rinde. Una
    /// instrucción que se rinde NO ha tocado nada: el camino general la ejecuta entera (y arma
    /// el error con su posición si lo hay).
    #[inline(never)]
    fn run_hot(&mut self, mut fi: usize, base: usize, mut func: usize, mut ip: usize) -> bool {
        use crate::bytecode::Src;
        let program = self.program;
        let entry_ip = ip;
        // ¿Cambió el marco en curso (llamada o retorno)? Entonces lo que el bucle general leyó
        // antes de entrar ya no vale, aunque el `ip` coincida.
        let mut switched = false;
        // Llamadas que quedan antes de volver a la cabecera del bucle general (parada entre
        // workers, GC): una recursión sin saltos atrás no pasa por `backedges`.
        let mut calls = HOT_CALL_BUDGET;
        let cur = &mut self.cur;
        let mut next_base = base;
        // Un giro del bucle exterior por marco: lo que depende de la función en curso queda
        // fijo dentro del interior (que es el caliente), y `Call`/`Return` vuelven aquí.
        'frame: loop {
            let f = &program.functions[func];
            let code = &f.chunk.code[..];
            let consts = &f.consts[..];
            let no_boxing = !f.has_captured;
            let base = next_base;
        macro_rules! plain {
            ($slot:expr) => {
                match &cur.locals[base + $slot] {
                    Local::Plain(v) => v,
                    Local::Boxed(_) => break,
                }
            };
        }
        macro_rules! src {
            ($s:expr) => {
                match $s {
                    Src::Local(slot) => plain!(*slot),
                    Src::Const(c) => &consts[*c],
                }
            };
        }
        macro_rules! back {
            () => {
                // El salto atrás que toca consultar la parada lo hace el camino general.
                if self.backedges == 1 {
                    break;
                }
                self.backedges -= 1;
            };
        }
        loop {
            let Some(instr) = code.get(ip) else { break };
            match instr {
                OpCode::Constant(idx) => match &consts[*idx] {
                    HeapValue::Bytes(_) => break,
                    v => cur.stack.push(hot_dup(v)),
                },
                OpCode::True => cur.stack.push(HeapValue::Bool(true)),
                OpCode::False => cur.stack.push(HeapValue::Bool(false)),
                OpCode::Unit => cur.stack.push(HeapValue::Unit),
                OpCode::Pop => {
                    if cur.stack.pop().is_none() {
                        break;
                    }
                }
                OpCode::GetLocal(s) => {
                    let v = hot_dup(plain!(*s));
                    cur.stack.push(v);
                }
                OpCode::GetLocalLocal(s, t) => {
                    let a = hot_dup(plain!(*s));
                    let b = hot_dup(plain!(*t));
                    cur.stack.push(a);
                    cur.stack.push(b);
                }
                OpCode::GetLocalConst(s, c) => {
                    let a = hot_dup(plain!(*s));
                    cur.stack.push(a);
                    cur.stack.push(hot_dup(&consts[*c]));
                }
                OpCode::SetLocal(s) => {
                    let _ = plain!(*s);
                    let Some(v) = cur.stack.pop() else { break };
                    cur.locals[base + *s] = Local::Plain(v);
                }
                OpCode::InitLocal(s) => {
                    if !no_boxing {
                        break;
                    }
                    let Some(v) = cur.stack.pop() else { break };
                    cur.locals[base + *s] = Local::Plain(v);
                }
                OpCode::CopyLocal(s, d) => {
                    if !no_boxing {
                        break;
                    }
                    let v = hot_dup(plain!(*s));
                    cur.locals[base + *d] = Local::Plain(v);
                }
                OpCode::Add | OpCode::Sub | OpCode::Mul | OpCode::Div | OpCode::Rem => {
                    let op = match instr {
                        OpCode::Add => crate::bytecode::ArithOp::Add,
                        OpCode::Sub => crate::bytecode::ArithOp::Sub,
                        OpCode::Mul => crate::bytecode::ArithOp::Mul,
                        OpCode::Div => crate::bytecode::ArithOp::Div,
                        _ => crate::bytecode::ArithOp::Rem,
                    };
                    let n = cur.stack.len();
                    if n < 2 {
                        break;
                    }
                    match arith_fast(op, &cur.stack[n - 2], &cur.stack[n - 1]) {
                        Some(Ok(v)) => {
                            cur.stack.truncate(n - 1);
                            cur.stack[n - 2] = v;
                        }
                        _ => break,
                    }
                }
                OpCode::Arith(op, a, b) => match arith_fast(*op, src!(a), src!(b)) {
                    Some(Ok(v)) => cur.stack.push(v),
                    _ => break,
                },
                OpCode::ArithSet(op, a, b, dst) => {
                    let _ = plain!(*dst);
                    match arith_fast(*op, src!(a), src!(b)) {
                        Some(Ok(v)) => cur.locals[base + *dst] = Local::Plain(v),
                        _ => break,
                    }
                }
                OpCode::ArithStack(op, b) => {
                    let r = src!(b);
                    let Some(l) = cur.stack.last_mut() else { break };
                    match arith_fast(*op, l, r) {
                        Some(Ok(v)) => *l = v,
                        _ => break,
                    }
                }
                OpCode::AddLocalConst(s, c) => match (plain!(*s), &consts[*c]) {
                    (HeapValue::Int(a), HeapValue::Int(b)) => match a.checked_add(*b) {
                        Some(r) => cur.stack.push(HeapValue::Int(r)),
                        None => break,
                    },
                    _ => break,
                },
                OpCode::SubLocalConst(s, c) => match (plain!(*s), &consts[*c]) {
                    (HeapValue::Int(a), HeapValue::Int(b)) => match a.checked_sub(*b) {
                        Some(r) => cur.stack.push(HeapValue::Int(r)),
                        None => break,
                    },
                    _ => break,
                },
                OpCode::IncLocalConst(s, c) => match (plain!(*s), &consts[*c]) {
                    (HeapValue::Int(a), HeapValue::Int(b)) => match a.checked_add(*b) {
                        Some(r) => cur.locals[base + *s] = Local::Plain(HeapValue::Int(r)),
                        None => break,
                    },
                    _ => break,
                },
                OpCode::IncJump(s, c, target) => match (plain!(*s), &consts[*c]) {
                    (HeapValue::Int(a), HeapValue::Int(b)) => match a.checked_add(*b) {
                        Some(r) => {
                            back!();
                            cur.locals[base + *s] = Local::Plain(HeapValue::Int(r));
                            ip = *target;
                            continue;
                        }
                        None => break,
                    },
                    _ => break,
                },
                OpCode::Jump(target) => {
                    if *target < ip {
                        back!();
                    }
                    ip = *target;
                    continue;
                }
                OpCode::JumpIfFalse(target) => match cur.stack.last() {
                    Some(HeapValue::Bool(false)) => {
                        ip = *target;
                        continue;
                    }
                    Some(_) => {}
                    None => break,
                },
                OpCode::CmpJump(op, target) => {
                    let n = cur.stack.len();
                    if n < 2 {
                        break;
                    }
                    match cmp_fast(*op, &cur.stack[n - 2], &cur.stack[n - 1]) {
                        Some(res) => {
                            cur.stack.truncate(n - 2);
                            if !res {
                                ip = *target;
                                continue;
                            }
                        }
                        None => break,
                    }
                }
                OpCode::CmpJumpSrc(op, b, target) => {
                    let r = src!(b);
                    let Some(l) = cur.stack.last() else { break };
                    match cmp_fast(*op, l, r) {
                        Some(res) => {
                            cur.stack.pop();
                            if !res {
                                ip = *target;
                                continue;
                            }
                        }
                        None => break,
                    }
                }
                OpCode::GetLocalConstCmpJump(s, c, op, target) => match cmp_fast(*op, plain!(*s), &consts[*c]) {
                    Some(true) => {}
                    Some(false) => {
                        ip = *target;
                        continue;
                    }
                    None => break,
                },
                OpCode::LocalLocalCmpJump(a, b, op, target) => match cmp_fast(*op, plain!(*a), plain!(*b)) {
                    Some(true) => {}
                    Some(false) => {
                        ip = *target;
                        continue;
                    }
                    None => break,
                },
                // Lecturas del heap del GC (no reservan): la variante de un enum, un campo de
                // struct, el payload de una variante y el elemento de un arreglo dentro de rango.
                OpCode::LocalTagJump(slot, tag, target) => match plain!(*slot) {
                    HeapValue::Obj(h) => match cur.heap.get(*h) {
                        Obj::Enum(e) => {
                            if e.tag as usize != *tag {
                                ip = *target;
                                continue;
                            }
                        }
                        _ => break,
                    },
                    _ => break,
                },
                OpCode::LocalField(slot, id) => match plain!(*slot) {
                    HeapValue::Obj(h) => match cur.heap.get(*h) {
                        Obj::Struct(st) => {
                            let v = st.fields[program.field_at(*id, st.struct_idx)].clone();
                            cur.stack.push(v);
                        }
                        _ => break,
                    },
                    _ => break,
                },
                OpCode::EnumFieldToLocal(src, i, dst) => {
                    if !no_boxing {
                        break;
                    }
                    let v = match plain!(*src) {
                        HeapValue::Obj(h) => match cur.heap.get(*h) {
                            Obj::Enum(e) => e.payload[*i].clone(),
                            _ => break,
                        },
                        _ => break,
                    };
                    cur.locals[base + *dst] = Local::Plain(v);
                }
                OpCode::GetEnumField(i) => {
                    let v = match cur.stack.last() {
                        Some(HeapValue::Obj(h)) => match cur.heap.get(*h) {
                            Obj::Enum(e) => e.payload[*i].clone(),
                            _ => break,
                        },
                        _ => break,
                    };
                    let n = cur.stack.len();
                    cur.stack[n - 1] = v;
                }
                OpCode::IndexLL(s, t) => {
                    let (HeapValue::Obj(h), HeapValue::Int(i)) = (plain!(*s), plain!(*t)) else { break };
                    let Some(v) = hot_element(cur.heap.get(*h), *i) else { break };
                    cur.stack.push(v);
                }
                OpCode::IndexLocal(t) => {
                    let (Some(HeapValue::Obj(h)), HeapValue::Int(i)) = (cur.stack.last(), plain!(*t)) else { break };
                    let Some(v) = hot_element(cur.heap.get(*h), *i) else { break };
                    let n = cur.stack.len();
                    cur.stack[n - 1] = v;
                }
                OpCode::Index => {
                    let n = cur.stack.len();
                    if n < 2 {
                        break;
                    }
                    let (HeapValue::Obj(h), HeapValue::Int(i)) = (&cur.stack[n - 2], &cur.stack[n - 1]) else { break };
                    let Some(v) = hot_element(cur.heap.get(*h), *i) else { break };
                    cur.stack.truncate(n - 1);
                    cur.stack[n - 2] = v;
                }
                // Construcción de struct y de variante con payload: reservan, así que al terminar
                // se consulta el disparo del GC y, si toca, se vuelve a la cabecera (el punto seguro).
                OpCode::MakeStruct(idx) => {
                    let arity = program.structs[*idx].fields.len();
                    let n = cur.stack.len();
                    if n < arity {
                        break;
                    }
                    let fields: Vec<HeapValue> = cur.stack.drain(n - arity..).collect();
                    let h = cur.heap.allocate(Obj::Struct(VmStruct { struct_idx: *idx, fields }));
                    cur.stack.push(HeapValue::Obj(h));
                    if cur.heap.should_collect() {
                        ip += 1;
                        switched = true;
                        break;
                    }
                }
                OpCode::MakeEnum(enum_id, tag) => {
                    let arity = program.enums[*enum_id].variants[*tag].arity;
                    let n = cur.stack.len();
                    if n < arity {
                        break;
                    }
                    if arity == 0 {
                        // TA4: la variante sin payload es un objeto canónico por fibra; crearlo
                        // la primera vez es del camino general.
                        let Some(&h) = cur.unit_enums.get(&(*enum_id as u32, *tag as u32)) else { break };
                        cur.stack.push(HeapValue::Obj(h));
                    } else {
                        let payload: Vec<HeapValue> = cur.stack.drain(n - arity..).collect();
                        let h = cur.heap.allocate(Obj::Enum(VmEnum { enum_id: *enum_id as u32, tag: *tag as u32, payload }));
                        cur.stack.push(HeapValue::Obj(h));
                        if cur.heap.should_collect() {
                            ip += 1;
                            switched = true;
                            break;
                        }
                    }
                }
                // Llamada directa a una función sin locales capturados: abre el marco y sigue
                // en ella sin salir del núcleo.
                OpCode::Call(idx, argc) => {
                    let callee = &program.functions[*idx];
                    let n = cur.stack.len();
                    if callee.has_captured || calls == 0 || n < *argc || cur.frames.len() >= max_frames() || profile::enabled() {
                        break;
                    }
                    calls -= 1;
                    let nbase = cur.locals.len();
                    cur.locals.resize_with(nbase + callee.num_locals, || Local::Plain(HeapValue::Unit));
                    for i in (0..*argc).rev() {
                        if let Some(v) = cur.stack.pop() {
                            cur.locals[nbase + i] = Local::Plain(v);
                        }
                    }
                    cur.frames[fi].ip = ip + 1;
                    cur.frames.push(CallFrame { function: *idx, ip: 0, locals_base: nbase, upvalues: Vec::new(), stack_base: n - *argc });
                    fi += 1;
                    func = *idx;
                    next_base = nbase;
                    ip = 0;
                    switched = true;
                    continue 'frame;
                }
                // Retorno a un llamador de la misma fibra, sin `try_call` en vuelo: cierra el
                // marco y sigue en el llamador. El fin de la fibra, el de un callback de la FFI
                // y el cierre de un `try_call` son del camino general.
                OpCode::Return | OpCode::ReturnLocal(_) => {
                    if fi == 0 || fi <= cur.floor || !cur.try_markers.is_empty() || profile::enabled() {
                        break;
                    }
                    let result = match instr {
                        OpCode::ReturnLocal(slot) => match &mut cur.locals[base + *slot] {
                            Local::Plain(v) => std::mem::replace(v, HeapValue::Unit),
                            Local::Boxed(_) => break,
                        },
                        _ => match cur.stack.pop() {
                            Some(v) => v,
                            None => break,
                        },
                    };
                    let Some(frame) = cur.frames.pop() else { break };
                    cur.stack.truncate(frame.stack_base);
                    cur.locals.truncate(frame.locals_base);
                    cur.stack.push(result);
                    fi -= 1;
                    let caller = &cur.frames[fi];
                    ip = caller.ip;
                    next_base = caller.locals_base;
                    func = caller.function;
                    switched = true;
                    continue 'frame;
                }
                _ => break,
            }
            ip += 1;
        }
        break;
        }
        cur.frames[fi].ip = ip;
        switched || ip != entry_ip
    }

    #[inline(never)]
    fn call_extern(&mut self, idx: usize, argc: usize, func: usize, ip: usize) -> Result<(), RuntimeError> {
        let program = self.program;
        macro_rules! pos { () => {{ let p = program.functions[func].chunk.lines[ip]; (p.0, p.1) }} }
        let (idx, argc) = (&idx, &argc);
            let desc = &program.externs[*idx];
            let mut fargs = Vec::with_capacity(*argc);
            for _ in 0..*argc {
                fargs.push(self.pop());
            }
            fargs.reverse(); // se sacaron en orden inverso
            // Los `HeapValue` retenidos en `fargs` viven durante la llamada; los `FfiVal` de
            // string/bytes toman prestado su buffer inline (M41.2).
            // IDEAS §131: cada argumento función se instala en un trampolín C mientras
            // dura la llamada. Su valor queda además en la pila de operandos: es la raíz
            // que lo mantiene vivo si el GC corre dentro del callback.
            // Una `extern` sin callbacks (casi todas) no paga nada de esto.
            let root_base = self.cur.stack.len();
            let has_callbacks = desc.has_callbacks();
            let mut live: Vec<Option<crate::ffi::callback_pool::Callback>> = Vec::new();
            if has_callbacks {
                for (i, v) in fargs.iter().enumerate() {
                    live.push(match desc.callbacks.get(i).and_then(|c| c.as_ref()) {
                        Some(sig) => {
                            self.cur.stack.push(v.clone());
                            match self.install_callback(sig, v.clone(), pos!().0, pos!().1) {
                                Ok(cb) => Some(cb),
                                Err(m) => {
                                    self.cur.stack.truncate(root_base);
                                    return Err(runtime_error(pos!().0, pos!().1, &m));
                                }
                            }
                        }
                        None => None,
                    });
                }
            }
            let mut cargs = Vec::with_capacity(*argc);
            for (i, v) in fargs.iter().enumerate() {
                if let Some(Some(cb)) = live.get(i) {
                    cargs.push(crate::ffi::FfiVal::Int(cb.ptr()));
                    continue;
                }
                cargs.push(match v {
                    HeapValue::Int(n) => crate::ffi::FfiVal::Int(*n),
                    HeapValue::UInt(v, _) => crate::ffi::FfiVal::Int(*v as i64), // M41.4: u64 → 64 bits
                    HeapValue::Float(f) => crate::ffi::FfiVal::Float(*f),
                    HeapValue::Bool(b) => crate::ffi::FfiVal::Int(*b as i64),
                    HeapValue::Str(s) => crate::ffi::FfiVal::Str(s),
                    HeapValue::Bytes(b) => crate::ffi::FfiVal::Bytes(&b[..]),
                    HeapValue::Ptr(p) => crate::ffi::FfiVal::Int(*p), // M41.4b
                    // rayserial #394: `Option<ptr>` → la dirección, o NULL si es `None`.
                    HeapValue::Obj(h) => match self.cur.heap.get(*h) {
                        Obj::Enum(e) => match e.payload.first() {
                            Some(HeapValue::Ptr(p)) => crate::ffi::FfiVal::Int(*p),
                            _ => crate::ffi::FfiVal::Int(0),
                        },
                        _ => return Err(runtime_error(pos!().0, pos!().1,
                            "non-marshalable argument at the FFI boundary")),
                    },
                    _ => return Err(runtime_error(pos!().0, pos!().1,
                        "non-marshalable argument at the FFI boundary")),
                });
            }
            let outer = if has_callbacks { crate::ffi::begin_callback_errors() } else { None };
            // Desde aquí y hasta que C retorne no se usa `self`: lo usa el trampolín.
            let prev_engine = if has_callbacks { crate::ffi::set_engine(self as *mut Self as usize) } else { 0 };
            let r = crate::ffi::call(desc, &cargs);
            if has_callbacks {
                crate::ffi::set_engine(prev_engine);
            }
            drop(live);
            self.cur.stack.truncate(root_base);
            // Un error dentro de un callback no cruzó los marcos de C: se relanza aquí.
            // Conserva su posición y su traza (compuesta con los marcos del callback aún
            // vivos): el usuario ve dónde falló, no solo qué `extern` lo recibió.
            if has_callbacks && let Some(e) = crate::ffi::end_callback_errors(outer) {
                return Err(e);
            }
            let r = r.map_err(|m| runtime_error(pos!().0, pos!().1, &m))?;
            let val = match r {
                crate::ffi::FfiRet::Int(n) if desc.ret_kind == crate::ffi::CKind::Bool => HeapValue::Bool(n != 0),
                crate::ffi::FfiRet::Int(n) if desc.ret_kind == crate::ffi::CKind::U64 => HeapValue::UInt(n as u64, 64),
                crate::ffi::FfiRet::Int(n) => HeapValue::Int(n),
                crate::ffi::FfiRet::Float(f) => HeapValue::Float(f),
                crate::ffi::FfiRet::Unit => HeapValue::Unit,
                // M41.3: char* → Option<bytes>/Option<string> (construido como el enum del prelude).
                crate::ffi::FfiRet::OptBytes(opt) => {
                    let (variant, payload): (&str, Vec<HeapValue>) = match opt {
                        None => ("None", vec![]),
                        Some(bytes) => {
                            let inner = if desc.ret_kind == crate::ffi::CKind::OptStr {
                                match String::from_utf8(bytes) {
                                    Ok(s) => HeapValue::Str(s.into()),
                                    Err(_) => return Err(runtime_error(pos!().0, pos!().1,
                                        "the C function returned bytes that are not valid UTF-8 (declare Option<bytes> to receive them raw)")),
                                }
                            } else {
                                HeapValue::bytes(bytes)
                            };
                            ("Some", vec![inner])
                        }
                    };
                    let (eid, tag) = option_variant(&program.enums, variant).ok_or_else(||
                        runtime_error(pos!().0, pos!().1, "the prelude Option enum is not available for the FFI return_val"))?;
                    let h = self.cur.heap.allocate(Obj::Enum(VmEnum { enum_id: eid as u32, tag: tag as u32, payload }));
                    HeapValue::Obj(h)
                }
                // M41.4b: puntero opaco.
                crate::ffi::FfiRet::Ptr(p) => HeapValue::Ptr(p),
                crate::ffi::FfiRet::OptPtr(opt) => {
                    let (variant, payload): (&str, Vec<HeapValue>) = match opt {
                        None => ("None", vec![]),
                        Some(p) => ("Some", vec![HeapValue::Ptr(p)]),
                    };
                    let (eid, tag) = option_variant(&program.enums, variant).ok_or_else(||
                        runtime_error(pos!().0, pos!().1, "the prelude Option enum is not available for the FFI return_val"))?;
                    let h = self.cur.heap.allocate(Obj::Enum(VmEnum { enum_id: eid as u32, tag: tag as u32, payload }));
                    HeapValue::Obj(h)
                }
            };
            self.push(val);
        Ok(())
    }
    /// El cierre de un marco con su valor ya en mano (`Return`, `ReturnLocal`).
    #[inline(always)]
    fn do_return(&mut self, mut result: HeapValue) -> Result<Option<HeapValue>, RuntimeError> {
        if profile::enabled() {
            self.cur.prof.leave(self.cur.frames.len());
        }
        if let Some(frame) = self.cur.frames.pop() {
            // El `Return` que baja `?` ocurre en mitad de una expresión: los operandos
            // pendientes de este marco quedan por encima de su base y hay que descartarlos,
            // o desalinean los argumentos de la siguiente llamada del llamador (M64.1).
            self.cur.stack.truncate(frame.stack_base);
            self.cur.locals.truncate(frame.locals_base); // V12: cierra la ventana del marco
        }
        // M97.2: ¿este `Return` cierra un `try_call`? El marcador guardó la altura de
        // marcos ANTES de la llamada, así que coincide justo tras sacar el marco del
        // cuerpo protegido. Entonces el valor que se entrega no es el del cuerpo (el
        // prelude ya lo guardó en su array capturado) sino `[]` = "no falló".
        // Una sola comparación sobre un `Vec` casi siempre vacío: el camino caliente
        // paga un `last()` y nada más.
        if self
            .cur
            .try_markers
            .last()
            .is_some_and(|m| m.frames_len == self.cur.frames.len())
        {
            self.cur.try_markers.pop();
            let h = self.cur.heap.allocate(Obj::Array(Vec::new()));
            result = HeapValue::Obj(h);
        }
        if self.cur.frames.len() == self.cur.floor {
            // IDEAS §131: el marco que acaba de cerrarse era el de un callback de la FFI: el
            // bucle anidado termina y entrega el valor al trampolín.
            if self.cur.floor != 0 {
                return Ok(Some(result));
            }
            // La fibra terminó: si es main → fin del programa; si es spawn → siguiente fibra.
            match self.on_fiber_done(result)? {
                Some(v) => return Ok(Some(v)),
                None => return Ok(None),
            }
        }
        self.push(result); // entregamos el valor al llamador
        Ok(None)
    }

    /// M79: compone la traza de llamadas a partir de los marcos vivos de la fibra en
    /// curso. La entrada 0 es el marco más interno (su nombre + la posición del error);
    /// cada llamador aporta su nombre + la posición de su llamada en vuelo: su `ip`
    /// guardado ya apunta TRAS el `Call` (el avance por defecto ocurre antes de
    /// ejecutar), así que la llamada es `lines[ip - 1]`. Solo se llama al capturar un
    /// error — cero coste en el camino caliente.
    fn build_trace(
        frames: &[CallFrame],
        program: &CompiledProgram,
        err_line: usize,
        err_col: usize,
    ) -> Vec<crate::runtime::TraceFrame> {
        let n = frames.len();
        let mut trace = Vec::with_capacity(n);
        if n == 0 {
            return trace;
        }
        trace.push(crate::runtime::TraceFrame {
            name: program.functions[frames[n - 1].function].name.clone(),
            line: err_line,
            col: err_col,
        });
        for f in frames[..n - 1].iter().rev() {
            let (line, col) = f
                .ip
                .checked_sub(1)
                .and_then(|i| program.functions[f.function].chunk.lines.get(i).copied())
                .unwrap_or((0, 0));
            trace.push(crate::runtime::TraceFrame {
                name: program.functions[f.function].name.clone(),
                line,
                col,
            });
        }
        trace
    }

    // ----- Recolección de basura (mark-and-sweep) -----

    /// Recolecta: marca desde las raíces (pila + locales + upvalues de los marcos),
    /// propaga y barre. Solo se llama en puntos seguros del bucle.
    fn collect(&mut self) {
        // M37.1: cronometramos la pausa stop-the-world para medir el objetivo de M37 (pausas acotadas).
        // M44a: `Instant::now()` PANIQUEA en `wasm32-unknown-unknown` (sin reloj) → en wasm no se cronometra
        // (las stats del GC solo se imprimen con `RAYLANG_GC_STATS`, que no aplica en el playground).
        #[cfg(not(target_arch = "wasm32"))]
        let start = std::time::Instant::now();
        // Reunimos las raíces (handles) primero, para no tomar prestado `self.cur.stack`
        // y `self.cur.heap` a la vez. M12.1: además de la fibra en ejecución, rooteamos TODAS las fibras
        // (listas y bloqueadas) y los canales que esperan.
        // M38.1b-2: **heap-por-fibra**. Este `collect` recolecta SOLO el heap de la fibra en curso, cuyas
        // únicas raíces son sus propios marcos y pila (invariante de aislamiento: ningún objeto de este
        // heap lo alcanza otra fibra ni un canal/tarea — los valores que cruzan se TRANSFIEREN). Las demás
        // fibras tienen su propio heap (se recolecta cuando cada una corre); los valores en tránsito viven
        // en el heap del canal/tarea. Así la pausa la acota el tamaño del heap de una sola fibra.
        let mut roots: Vec<Handle> = Vec::new();
        gather_roots(&self.cur.frames, &self.cur.locals, &self.cur.stack, &mut roots);
        // TA4: los handles canónicos de variantes sin payload son raíces (viven toda la fibra).
        roots.extend(self.cur.unit_enums.values().copied());
        // M391: los arreglos compartidos de los const viven toda la fibra.
        roots.extend(self.cur.const_cache.iter().flatten().copied());

        for h in roots {
            self.cur.heap.mark(h);
        }
        self.cur.heap.trace();
        self.cur.heap.sweep();
        self.gc_count += 1;
        // M37.1: registra la pausa (una sola recolección stop-the-world). Solo fuera de wasm (ver arriba).
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dt = start.elapsed().as_nanos();
            self.gc_total_pause_ns += dt;
            if dt > self.gc_max_pause_ns {
                self.gc_max_pause_ns = dt;
            }
        }
    }

    /// M37.1: imprime las estadísticas de pausas del GC a stderr si `RAYLANG_GC_STATS` está en el entorno.
    /// Instrumentación de medición (arco B / M37): cuántas recolecciones y la pausa máxima/media.
    fn print_gc_stats_if_requested(&self) {
        if std::env::var_os("RAYLANG_GC_STATS").is_none() {
            return;
        }
        let media = if self.gc_count > 0 { self.gc_total_pause_ns / self.gc_count as u128 } else { 0 };
        eprintln!(
            "[gc] recolecciones={} pausa_max={:.3}ms pausa_media={:.3}ms total={:.3}ms",
            self.gc_count,
            self.gc_max_pause_ns as f64 / 1e6,
            media as f64 / 1e6,
            self.gc_total_pause_ns as f64 / 1e6,
        );
    }

    // ----- Locales (con boxing) -----

    /// Crea el arreglo de locales de un marco nuevo: cada slot capturado nace
    /// **boxeado** (su celda en el heap), los demás como `Plain(Unit)`.
    /// V12: abre la ventana de locales de una llamada en el register file de la fibra
    /// (`Fiber.locals`) y devuelve su base. Lo común (sin capturas): un `resize_with` plano.
    #[inline(always)]
    fn push_locals(&mut self, fn_idx: usize) -> usize {
        let program = self.program;
        let base = self.cur.locals.len();
        let f = &program.functions[fn_idx];
        if !f.has_captured {
            self.cur.locals.resize_with(base + f.num_locals, || Local::Plain(HeapValue::Unit));
        } else {
            for st in 0..f.num_locals {
                if f.captured.get(st).copied().unwrap_or(false) {
                    let cell = self.cur.heap.allocate(Obj::Cell(HeapValue::Unit));
                    self.cur.locals.push(Local::Boxed(cell));
                } else {
                    self.cur.locals.push(Local::Plain(HeapValue::Unit));
                }
            }
        }
        base
    }

    /// Abre la ventana de locales de `fn_idx` y mueve a ella los `argc` argumentos que están en
    /// la cima de la pila (en orden). Devuelve la base del marco.
    #[inline(always)]
    fn open_frame_locals(&mut self, fn_idx: usize, argc: usize) -> usize {
        let base = self.push_locals(fn_idx);
        for i in (0..argc).rev() {
            let v = self.pop();
            self.put_arg_at(base + i, v);
        }
        base
    }

    /// V12: coloca un argumento en el slot ABSOLUTO `idx` del register file (respeta el boxing).
    #[inline(always)]
    fn put_arg_at(&mut self, idx: usize, v: HeapValue) {
        match &self.cur.locals[idx] {
            Local::Boxed(h) => {
                let h = *h;
                self.cell_set(h, v);
            }
            Local::Plain(_) => self.cur.locals[idx] = Local::Plain(v),
        }
    }

    /// V11: el int de un local SIN clonar ni pasar por `get_local` (None si el slot está
    /// boxeado o no es Int). Cuerpo mínimo → `inline(always)` no infla: es el fast-path de
    /// los opcodes fusionados (guardas, incrementos, aritmética local-const).
    /// V12: `base` es la base del marco en el register file (`Fiber.locals`).
    #[inline(always)]
    fn local_int(&self, base: usize, slot: usize) -> Option<i64> {
        match &self.cur.locals[base + slot] {
            Local::Plain(HeapValue::Int(n)) => Some(*n),
            _ => None,
        }
    }

    /// M454: un operando direccionado, PRESTADO (None si el local está boxeado: va por el camino lento).
    #[inline(always)]
    fn src_ref(&self, base: usize, func: usize, s: crate::bytecode::Src) -> Option<&HeapValue> {
        match s {
            crate::bytecode::Src::Local(slot) => match &self.cur.locals[base + slot] {
                Local::Plain(v) => Some(v),
                Local::Boxed(_) => None,
            },
            crate::bytecode::Src::Const(c) => Some(&self.program.functions[func].consts[c]),
        }
    }

    /// M454: el valor de un operando direccionado, como lo dejarían `GetLocal`/`Constant` en la pila.
    fn src_value(&self, base: usize, func: usize, s: crate::bytecode::Src) -> HeapValue {
        match s {
            crate::bytecode::Src::Local(slot) => self.get_local(base, slot),
            crate::bytecode::Src::Const(c) => match &self.program.functions[func].consts[c] {
                // Como `Constant`: cada evaluación de un literal de bytes es un búfer propio (rayffi #211).
                HeapValue::Bytes(b) => HeapValue::Bytes(std::sync::Arc::from(&b[..])),
                v => v.clone(),
            },
        }
    }

    /// M454: `a op b` con los dos operandos direccionados (`Arith`, `ArithSet`).
    #[inline(always)]
    fn arith_addressed(&mut self, op: crate::bytecode::ArithOp, a: crate::bytecode::Src, b: crate::bytecode::Src, base: usize, func: usize, ip: usize) -> Result<HeapValue, RuntimeError> {
        if let (Some(l), Some(r)) = (self.src_ref(base, func, a), self.src_ref(base, func, b)) {
            if let Some(Ok(v)) = arith_fast(op, l, r) {
                return Ok(v);
            }
        }
        let (l, r) = (self.src_value(base, func, a), self.src_value(base, func, b));
        let (line, col) = self.program.functions[func].chunk.lines[ip];
        self.arith_slow(op, l, r, line, col)
    }

    /// M454: el camino general de una `Arith*` con los dos valores ya en mano — el del opcode
    /// binario genérico: `+` de dos arreglos concatena y todo lo demás (desbordamiento y
    /// división por cero incluidos) es `apply_binary`, la única fuente de esos mensajes.
    #[inline(never)]
    fn arith_slow(&mut self, op: crate::bytecode::ArithOp, left: HeapValue, right: HeapValue, line: usize, col: usize) -> Result<HeapValue, RuntimeError> {
        // M11.7b: `+` sobre dos arreglos los concatena en uno nuevo.
        if let (crate::bytecode::ArithOp::Add, HeapValue::Obj(l), HeapValue::Obj(r)) = (op, &left, &right) {
            let (l, r) = (*l, *r);
            let mut elems = self.as_array(l).clone();
            elems.extend(self.as_array(r).iter().cloned());
            let h = self.cur.heap.allocate(Obj::Array(elems));
            return Ok(HeapValue::Obj(h));
        }
        self.apply_binary(&op.generic(), left, right, line, col)
    }

    /// Declaración de un local: si el slot está boxeado, estrena celda (shadowing seguro); si
    /// no, guarda el valor directamente.
    #[inline(always)]
    fn init_local(&mut self, func: usize, base: usize, slot: usize, v: HeapValue) {
        let f = &self.program.functions[func];
        let boxed = f.has_captured && f.captured.get(slot).copied().unwrap_or(false);
        self.cur.locals[base + slot] = if boxed {
            Local::Boxed(self.cur.heap.allocate(Obj::Cell(v)))
        } else {
            Local::Plain(v)
        };
    }

    /// M454: el handle del objeto que guarda un local (el checker garantiza que lo es).
    #[inline(always)]
    fn local_obj(&self, base: usize, slot: usize) -> Handle {
        match &self.cur.locals[base + slot] {
            Local::Plain(HeapValue::Obj(h)) => *h,
            Local::Plain(_) => unreachable!("the checker guarantees an object"),
            Local::Boxed(_) => match self.get_local(base, slot) {
                HeapValue::Obj(h) => h,
                _ => unreachable!("the checker guarantees an object"),
            },
        }
    }

    /// V11: la constante int del chunk sin materializarla (ni pasar por la tabla `consts`).
    #[inline(always)]
    fn const_int(&self, func: usize, c: usize) -> Option<i64> {
        match &self.program.functions[func].chunk.constants[c] {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    #[inline(always)]
    fn get_local(&self, base: usize, slot: usize) -> HeapValue {
        match &self.cur.locals[base + slot] {
            Local::Plain(v) => v.clone(),
            Local::Boxed(h) => self.cell_get(*h),
        }
    }

    #[inline(always)]
    fn set_local(&mut self, base: usize, slot: usize, v: HeapValue) {
        match &self.cur.locals[base + slot] {
            Local::Boxed(h) => {
                let h = *h;
                self.cell_set(h, v);
            }
            Local::Plain(_) => self.cur.locals[base + slot] = Local::Plain(v),
        }
    }

    fn cell_get(&self, h: Handle) -> HeapValue {
        match self.cur.heap.get(h) {
            Obj::Cell(v) => v.clone(),
            _ => unreachable!("expected a cell"),
        }
    }

    fn cell_set(&mut self, h: Handle, v: HeapValue) {
        match self.cur.heap.get_mut(h) {
            Obj::Cell(slot) => *slot = v,
            _ => unreachable!("expected a cell"),
        }
    }

    // ----- Acceso a objetos del heap -----

    // M98.5: los dos embudos DEGRADAN un `IntArray` a genérico antes de prestarlo — así toda
    // operación no especializada (contains/reverse/concat/…) sigue funcionando sin tocarla.
    // Las calientes (push/index/set/len/pop) manejan `IntArray` nativo y no pasan por aquí.
    fn as_array(&mut self, h: Handle) -> &Vec<HeapValue> {
        self.cur.heap.degrade_int_array(h);
        match self.cur.heap.get(h) {
            Obj::Array(v) => v,
            _ => unreachable!("the checker guarantees an array"),
        }
    }

    fn as_array_mut(&mut self, h: Handle) -> &mut Vec<HeapValue> {
        self.cur.heap.degrade_int_array(h);
        match self.cur.heap.get_mut(h) {
            Obj::Array(v) => v,
            _ => unreachable!("the checker guarantees an array"),
        }
    }


    /// MM2: la semántica COMPLETA de la indexación (`Index`/`IndexLL`/`IndexLocal` la comparten):
    /// arrays (con camino nativo de IntArray), string (char, fast-path ASCII) y bytes, con bounds.
    fn do_index(&mut self, base: HeapValue, i: i64, line: usize, col: usize) -> Result<(), RuntimeError> {
        match base {
            HeapValue::Obj(h) => {
                // M98.5/MM3: caminos nativos de IntArray/FloatArray (sin degradar).
                if let Obj::IntArray(v) = self.cur.heap.get(h) {
                    let idx = bounds_check(i, v.len(), line, col)?;
                    let n = v[idx];
                    self.push(HeapValue::Int(n));
                } else if let Obj::FloatArray(v) = self.cur.heap.get(h) {
                    let idx = bounds_check(i, v.len(), line, col)?;
                    let f = v[idx];
                    self.push(HeapValue::Float(f));
                } else {
                    let idx = {
                        let arr = self.as_array(h);
                        bounds_check(i, arr.len(), line, col)?
                    };
                    let v = self.as_array(h)[idx].clone();
                    self.push(v);
                }
            }
            // M11.4c-2: indexar un string → el carácter en esa posición.
            // M90.6 (superset de Opt.16): sin materializar los chars (antes un `Vec<char>` COMPLETO
            // por acceso): un string ASCII indexa el byte en O(1); uno no-ASCII escanea hasta `i`
            // sin asignar. El conteo total solo se paga al errar.
            HeapValue::Str(s) => {
                // M213 (ray-sublime #12): `s[i]` amortizado O(1) — la caché por cadena (identidad
                // del `Arc`) recuerda si es ASCII y la última posición (carácter, byte) para
                // seguir desde ahí; un bucle sobre el texto deja de ser cuadrático.
                let c = match str_cache::char_at(&s, i) {
                    Some(c) => c,
                    None => {
                        bounds_check(i, str_cache::char_len(&s), line, col)?;
                        unreachable!("char_at failed ⇒ index out of range")
                    }
                };
                self.push(HeapValue::Char(c));
            }
            // M16.1a: indexar bytes → el octeto como int.
            HeapValue::Bytes(b) => {
                let idx = bounds_check(i, b.len(), line, col)?;
                self.push(HeapValue::Int(b[idx] as i64));
            }
            _ => unreachable!("the checker guarantees an array, string or bytes"),
        }
        Ok(())
    }

    /// MM4: el camino rápido de `DotRange`. Devuelve `Some(exit)` si pudo ejecutar el bucle
    /// entero (dejando `acc` y `k` exactamente como los dejaría el bytecode), o `None` para
    /// caer al bucle interpretado que viene detrás. Condiciones: locales sin boxear, `acc`
    /// Float, `k`/`end` Int, `a`/`b` FloatArray y el rango dentro de AMBOS arreglos — con eso,
    /// dentro del kernel no puede nacer ningún error (los floats no desbordan).
    fn dot_range_fast(&mut self, acc: usize, a: usize, b: usize, k: usize, end: usize, exit: usize) -> Option<usize> {
        let (s, hi) = {
            let base = self.cur.frames.last().expect("hay un marco activo").locals_base;
            let Local::Plain(HeapValue::Int(k0)) = &self.cur.locals[base + k] else { return None };
            let Local::Plain(HeapValue::Int(hi)) = &self.cur.locals[base + end] else { return None };
            let (k0, hi) = (*k0, *hi);
            if k0 >= hi {
                return Some(exit); // rango vacío: el bucle no correría ni una vez; k queda como está
            }
            let Local::Plain(HeapValue::Float(s0)) = &self.cur.locals[base + acc] else { return None };
            let Local::Plain(HeapValue::Obj(ha)) = &self.cur.locals[base + a] else { return None };
            let Local::Plain(HeapValue::Obj(hb)) = &self.cur.locals[base + b] else { return None };
            let Obj::FloatArray(xa) = self.cur.heap.get(*ha) else { return None };
            let Obj::FloatArray(xb) = self.cur.heap.get(*hb) else { return None };
            if k0 < 0 || hi as usize > xa.len() || hi as usize > xb.len() {
                return None; // el bucle normal produce su error de índice con la posición exacta
            }
            let mut s = *s0;
            for i in k0 as usize..hi as usize {
                s = s + xa[i] * xb[i]; // mismo orden mul→add que el bytecode (sin FMA)
            }
            (s, hi)
        };
        let base = self.cur.frames.last().expect("hay un marco activo").locals_base;
        self.set_local(base, acc, HeapValue::Float(s));
        self.set_local(base, k, HeapValue::Int(hi));
        Some(exit)
    }

    /// TA4 (factorizado en R7): la variante SIN payload como objeto canónico por fibra — uno solo,
    /// reusado en cada construcción (raíz del GC en `collect`). Lo usan `MakeEnum` y `RegexNative`.
    /// M357: ¿el valor en la cima de la pila (el resultado del cuerpo de un `scope`) es un `Result.Err`?
    fn scope_result_is_err(&self) -> bool {
        let Some(HeapValue::Obj(h)) = self.cur.stack.last() else { return false };
        match self.cur.heap.get(*h) {
            Obj::Enum(e) => self.program.enums.get(e.enum_id as usize).is_some_and(|en| {
                en.name == "Result" && en.variants.get(e.tag as usize).is_some_and(|v| v.name == "Err")
            }),
            _ => false,
        }
    }

    fn unit_enum(&mut self, enum_id: usize, tag: usize) -> Handle {
        let key = (enum_id as u32, tag as u32);
        match self.cur.unit_enums.get(&key) {
            Some(&h) => h,
            None => {
                let h = self.cur.heap.allocate(Obj::Enum(VmEnum {
                    enum_id: key.0, tag: key.1, payload: Vec::new(),
                }));
                self.cur.unit_enums.insert(key, h);
                h
            }
        }
    }

    /// M116: empuja `Received.Got(v)` (el enum del prelude construido directo, como el FFI con Option).
    fn push_received_got(&mut self, v: HeapValue, l: usize, c: usize) -> Result<(), RuntimeError> {
        let (eid, tag) = enum_variant(&self.program.enums, "Received", "Got")
            .ok_or_else(|| runtime_error(l, c, "the prelude Received enum is not available for try_recv"))?;
        let h = self.cur.heap.allocate(Obj::Enum(VmEnum { enum_id: eid as u32, tag: tag as u32, payload: vec![v] }));
        self.cur.stack.push(HeapValue::Obj(h));
        Ok(())
    }

    /// M116: empuja `Received.Empty` o `Received.Closed` (variantes sin payload → objeto canónico).
    fn push_received_unit(&mut self, variant: &str, l: usize, c: usize) -> Result<(), RuntimeError> {
        let (eid, tag) = enum_variant(&self.program.enums, "Received", variant)
            .ok_or_else(|| runtime_error(l, c, "the prelude Received enum is not available for try_recv"))?;
        let h = self.unit_enum(eid, tag);
        self.cur.stack.push(HeapValue::Obj(h));
        Ok(())
    }

    /// R7: `(a, b)` como tupla de la VM — un `IntArray` de 2, la misma representación que
    /// construiría `MakeArray` especializado para un literal de tupla de ints.
    #[cfg(all(feature = "regex", not(target_arch = "wasm32")))]
    fn regex_span(&mut self, ab: (i64, i64)) -> HeapValue {
        HeapValue::Obj(self.cur.heap.allocate(Obj::IntArray(vec![ab.0, ab.1])))
    }

    /// R7: envuelve un payload ya construido en `Option.Some(..)`, o la variante canónica
    /// `Option.None` si no lo hay. `opt` son los índices `(enum_id, tag_some, tag_none)`
    /// resueltos al compilar.
    #[cfg(all(feature = "regex", not(target_arch = "wasm32")))]
    fn regex_option(&mut self, opt: (usize, usize, usize), payload: Option<HeapValue>) -> HeapValue {
        let (enum_id, some, none) = opt;
        match payload {
            Some(v) => HeapValue::Obj(self.cur.heap.allocate(Obj::Enum(VmEnum {
                enum_id: enum_id as u32, tag: some as u32, payload: vec![v],
            }))),
            None => HeapValue::Obj(self.unit_enum(enum_id, none)),
        }
    }

    fn as_struct(&self, h: Handle) -> &VmStruct {
        match self.cur.heap.get(h) {
            Obj::Struct(s) => s,
            _ => unreachable!("the checker guarantees a struct"),
        }
    }

    fn as_struct_mut(&mut self, h: Handle) -> &mut VmStruct {
        match self.cur.heap.get_mut(h) {
            Obj::Struct(s) => s,
            _ => unreachable!("the checker guarantees a struct"),
        }
    }

    fn as_enum(&self, h: Handle) -> &VmEnum {
        match self.cur.heap.get(h) {
            Obj::Enum(e) => e,
            _ => unreachable!("the checker guarantees an enum"),
        }
    }

    // ----- Pila de operandos -----

    #[inline(always)]
    fn push(&mut self, v: HeapValue) {
        self.cur.stack.push(v);
    }

    #[inline(always)]
    fn pop(&mut self) -> HeapValue {
        self.cur.stack.pop().expect("empty stack: malformed bytecode")
    }

    #[inline(always)]
    fn peek(&self) -> &HeapValue {
        self.cur.stack.last().expect("empty stack: malformed bytecode")
    }

    #[inline(always)]
    fn pop_int(&mut self) -> i64 {
        match self.pop() {
            HeapValue::Int(n) => n,
            _ => unreachable!("the checker guarantees an int"),
        }
    }

    /// Saca la clave de un `Map`. Un primitivo se MUEVE a la clave (el camino de siempre); un
    /// struct o enum (M461) se copia en una clave compuesta.
    #[inline(always)]
    fn pop_key(&mut self) -> MapKey {
        match self.pop() {
            HeapValue::Obj(h) => composite_key(&self.cur.heap, &self.program.structs, &self.program.enums, &mut self.key_shapes, h),
            v => heap_to_key(v),
        }
    }

    #[inline(always)]
    fn pop_obj(&mut self) -> Handle {
        match self.pop() {
            HeapValue::Obj(h) => h,
            _ => unreachable!("the checker guarantees an object"),
        }
    }

    /// M38.1b: saca un id de canal (el checker garantiza un `Channel<T>`).
    fn pop_channel(&mut self) -> usize {
        match self.pop() {
            HeapValue::Channel(id) => id,
            _ => unreachable!("the checker guarantees a channel"),
        }
    }

    /// M38.1b: saca un id de tarea (el checker garantiza un `Task<T>`).
    fn pop_task(&mut self) -> usize {
        match self.pop() {
            HeapValue::Task(id) => id,
            _ => unreachable!("the checker guarantees a task"),
        }
    }

    /// Aplica un operador binario. Misma semántica que el intérprete de M1 (esa es la
    /// idea del oráculo: deben coincidir). La igualdad es **estructural** para los
    /// compuestos, por lo que necesita el heap.
    fn apply_binary(&self, op: &OpCode, left: HeapValue, right: HeapValue, line: usize, col: usize) -> Result<HeapValue, RuntimeError> {
        use HeapValue::*;
        use OpCode::*;
        // Igualdad: estructural, mirando el heap.
        match op {
            Equal => return Ok(Bool(values_equal(&self.cur.heap, &left, &right))),
            NotEqual => return Ok(Bool(!values_equal(&self.cur.heap, &left, &right))),
            _ => {}
        }
        Ok(match (op, left, right) {
            // M11.1a: `+` concatena dos strings.
            (Add, Str(a), Str(b)) => Str(build_str(|o| { o.reserve(a.len() + b.len()); o.push_str(&a); o.push_str(&b); })),
            // M16.1b: `+` concatena dos bytes (inline, no son objetos del heap → van por aquí).
            (Add, Bytes(a), Bytes(b)) => {
                let mut v = Vec::with_capacity(a.len() + b.len());
                v.extend_from_slice(&a);
                v.extend_from_slice(&b);
                Bytes(v.into())
            }
            // Desbordamiento de int = error de ejecución (M34, SPEC §8), como en el intérprete.
            (Add, Int(a), Int(b)) => Int(a.checked_add(b).ok_or_else(|| runtime_error(line, col, "arithmetic overflow on int"))?),
            (Sub, Int(a), Int(b)) => Int(a.checked_sub(b).ok_or_else(|| runtime_error(line, col, "arithmetic overflow on int"))?),
            (Mul, Int(a), Int(b)) => Int(a.checked_mul(b).ok_or_else(|| runtime_error(line, col, "arithmetic overflow on int"))?),
            (Div, Int(a), Int(b)) => {
                if b == 0 {
                    return Err(runtime_error(line, col, "integer division by zero"));
                }
                Int(a.checked_div(b).ok_or_else(|| runtime_error(line, col, "arithmetic overflow on int"))?)
            }
            (Rem, Int(a), Int(b)) => {
                if b == 0 {
                    return Err(runtime_error(line, col, "modulo by zero"));
                }
                Int(a.checked_rem(b).ok_or_else(|| runtime_error(line, col, "arithmetic overflow on int"))?)
            }
            (Add, Float(a), Float(b)) => Float(a + b),
            (Sub, Float(a), Float(b)) => Float(a - b),
            (Mul, Float(a), Float(b)) => Float(a * b),
            (Div, Float(a), Float(b)) => Float(a / b),
            (Rem, Float(a), Float(b)) => Float(a % b),
            (Less, Int(a), Int(b)) => Bool(a < b),
            (LessEqual, Int(a), Int(b)) => Bool(a <= b),
            (Greater, Int(a), Int(b)) => Bool(a > b),
            (GreaterEqual, Int(a), Int(b)) => Bool(a >= b),
            (Less, Float(a), Float(b)) => Bool(a < b),
            (LessEqual, Float(a), Float(b)) => Bool(a <= b),
            (Greater, Float(a), Float(b)) => Bool(a > b),
            (GreaterEqual, Float(a), Float(b)) => Bool(a >= b),
            // M11.7d: orden de strings (lexicográfico) y char (por code point).
            (Less, Str(a), Str(b)) => Bool(a < b),
            (LessEqual, Str(a), Str(b)) => Bool(a <= b),
            (Greater, Str(a), Str(b)) => Bool(a > b),
            (GreaterEqual, Str(a), Str(b)) => Bool(a >= b),
            (Less, Char(a), Char(b)) => Bool(a < b),
            (LessEqual, Char(a), Char(b)) => Bool(a <= b),
            (Greater, Char(a), Char(b)) => Bool(a > b),
            (GreaterEqual, Char(a), Char(b)) => Bool(a >= b),
            // M28.3: enteros sin signo con tamaño. Mismo ancho garantizado por el checker; wrapping
            // dentro del ancho (`crate::runtime::uint_mask`), idéntico al intérprete.
            (Add, UInt(a, w), UInt(b, _)) => uint_heap(a.wrapping_add(b), w),
            (Sub, UInt(a, w), UInt(b, _)) => uint_heap(a.wrapping_sub(b), w),
            (Mul, UInt(a, w), UInt(b, _)) => uint_heap(a.wrapping_mul(b), w),
            (Div, UInt(a, w), UInt(b, _)) => {
                if b == 0 { return Err(runtime_error(line, col, "integer division by zero")); }
                uint_heap(a / b, w)
            }
            (Rem, UInt(a, w), UInt(b, _)) => {
                if b == 0 { return Err(runtime_error(line, col, "modulo by zero")); }
                uint_heap(a % b, w)
            }
            (Less, UInt(a, _), UInt(b, _)) => Bool(a < b),
            (LessEqual, UInt(a, _), UInt(b, _)) => Bool(a <= b),
            (Greater, UInt(a, _), UInt(b, _)) => Bool(a > b),
            (GreaterEqual, UInt(a, _), UInt(b, _)) => Bool(a >= b),
            (BitAnd, UInt(a, w), UInt(b, _)) => uint_heap(a & b, w),
            (BitOr, UInt(a, w), UInt(b, _)) => uint_heap(a | b, w),
            (BitXor, UInt(a, w), UInt(b, _)) => uint_heap(a ^ b, w),
            (Shl, UInt(a, w), UInt(b, _)) => uint_heap(a.wrapping_shl(b as u32), w),
            (Shr, UInt(a, w), UInt(b, _)) => uint_heap(a.wrapping_shr(b as u32), w),
            // M192 (B2): la cuenta puede ser `int`.
            (Shl, UInt(a, w), Int(b)) => uint_heap(a.wrapping_shl(b as u32), w),
            (Shr, UInt(a, w), Int(b)) => uint_heap(a.wrapping_shr(b as u32), w),
            _ => unreachable!("operator/operand combination that the checker should have rejected"),
        })
    }
}

fn runtime_error(line: usize, col: usize, msg: &str) -> RuntimeError {
    RuntimeError { msg: msg.to_string(), line, col, trace: Vec::new(), fatal: false }
}

/// Localiza la variante `variant` del enum `Option` del prelude en la tabla compilada, devolviendo
/// `(enum_id, tag)` para armar un `VmEnum`. Lo usa el retorno FFI `char*` → `Option` (M41.3).
fn option_variant(enums: &[crate::bytecode::CompiledEnum], variant: &str) -> Option<(usize, usize)> {
    enum_variant(enums, "Option", variant)
}

/// M116: localiza `(enum_id, tag)` de una variante de un enum del prelude por nombre — el gemelo
/// de `option_variant` para `Received` (`try_recv`). El runtime construye estos enums directo
/// (como el FFI construye `Option`), sin pasar por un wrapper raylang.
fn enum_variant(enums: &[crate::bytecode::CompiledEnum], name: &str, variant: &str) -> Option<(usize, usize)> {
    let ei = enums.iter().position(|e| e.name == name)?;
    let tag = enums[ei].variants.iter().position(|v| v.name == variant)?;
    Some((ei, tag))
}

/// V12: construye la ventana de locales inicial de una FIBRA nueva (main o spawn) sobre su
/// register file, con las celdas en el heap dado — el gemelo de `push_locals` fuera de `self`.
fn build_locals(program: &CompiledProgram, heap: &mut Heap, locals: &mut Vec<Local>, fn_idx: usize) {
    let f = &program.functions[fn_idx];
    let base = locals.len();
    if !f.has_captured {
        locals.resize_with(base + f.num_locals, || Local::Plain(HeapValue::Unit));
    } else {
        for st in 0..f.num_locals {
            if f.captured.get(st).copied().unwrap_or(false) {
                let cell = heap.allocate(Obj::Cell(HeapValue::Unit));
                locals.push(Local::Boxed(cell));
            } else {
                locals.push(Local::Plain(HeapValue::Unit));
            }
        }
    }
}

/// Reúne las raíces del GC (handles) de una fibra: los valores en su pila de operandos y, por cada marco,
/// sus locales (los `Boxed` son celdas del heap) y sus upvalues. Compartida por la fibra en ejecución y
/// las suspendidas (M12.1). Función libre para no tomar prestado `self` entero durante la recolección.
fn gather_roots(frames: &[CallFrame], locals: &[Local], stack: &[HeapValue], roots: &mut Vec<Handle>) {
    for v in stack {
        if let Some(h) = v.handle() {
            roots.push(h);
        }
    }
    // V12: los locales de TODOS los marcos viven contiguos en el register file — un solo
    // recorrido lineal (antes: un Vec por marco).
    for slot in locals {
        match slot {
            Local::Plain(v) => {
                if let Some(h) = v.handle() {
                    roots.push(h);
                }
            }
            Local::Boxed(h) => roots.push(*h),
        }
    }
    for frame in frames {
        roots.extend(frame.upvalues.iter().copied());
    }
}

/// Reúne las raíces de una fibra suspendida o lista (M12.3): su pila/marcos, su `Task` y los hijos de sus
/// scopes activos (las tareas que aún no ha unido).
// M38.1b-2: `gather_fiber_roots` se eliminó — con heap-por-fibra, `collect` solo rootea el heap de la
// fibra en curso (sus marcos/pila); las demás fibras recolectan su propio heap cuando corren.

/// Comprueba que `i` es un índice válido en `0..len`; si no, error de ejecución.
fn bounds_check(i: i64, len: usize, line: usize, col: usize) -> Result<usize, RuntimeError> {
    if i < 0 || (i as usize) >= len {
        return Err(runtime_error(line, col, &format!("index {} out of range (length {})", i, len)));
    }
    Ok(i as usize)
}

#[cfg(test)]
mod tests;

/// M213 (ray-sublime #12): indexación y longitud de strings amortizadas. `HeapValue::Str` es un
/// `Arc<str>` compartido (antes un `String` que se copiaba en cada carga y se recorría entero para
/// saber si era ASCII en cada `s[i]`: un bucle sobre 40 000 caracteres tardaba 370 ms). La caché
/// es de UNA entrada por hilo —la última cadena indexada, retenida por su `Arc` para que la
/// dirección no pueda reutilizarse— con: si es ASCII (byte = carácter, O(1) directo), su longitud
/// en caracteres, y la última pareja (índice de carácter, offset de byte) para que el acceso
/// secuencial hacia delante o hacia atrás sea O(1) amortizado en texto no-ASCII. El acceso
/// aleatorio en no-ASCII sigue siendo O(distancia).
pub mod profile;

mod str_cache {
    use std::cell::RefCell;
    use std::sync::Arc;

    struct Entry {
        s: Arc<str>,
        ascii: bool,
        chars: usize,
        last_char: usize,
        last_byte: usize,
    }

    // rayreq #261: DOS entradas (la más reciente primero). Un lexer alterna el texto con el token
    // que acaba de cortar (`let t = text.substring(a, b); t[0]`): con una sola, cada token
    // expulsaba al texto y el siguiente `substring` volvía a recorrerlo entero.
    thread_local! {
        static LAST: RefCell<[Option<Entry>; 2]> = const { RefCell::new([None, None]) };
    }

    fn with_entry<R>(s: &Arc<str>, f: impl FnOnce(&mut Entry) -> R) -> R {
        LAST.with(|cell| {
            let mut slots = cell.borrow_mut();
            let hit = |e: &Option<Entry>| matches!(e, Some(e) if Arc::ptr_eq(&e.s, s));
            if hit(&slots[1]) {
                slots.swap(0, 1);
            } else if !hit(&slots[0]) {
                let ascii = s.is_ascii();
                let chars = if ascii { s.len() } else { s.chars().count() };
                slots[1] = slots[0].take();
                slots[0] = Some(Entry { s: Arc::clone(s), ascii, chars, last_char: 0, last_byte: 0 });
            }
            f(slots[0].as_mut().expect("entry just set"))
        })
    }

    /// Longitud en caracteres (O(1) tras la primera vez para cada cadena).
    pub(super) fn char_len(s: &Arc<str>) -> usize {
        with_entry(s, |e| e.chars)
    }

    /// rayreq #261: mueve el cursor de la entrada al carácter `i` (`i <= chars`) y devuelve su
    /// offset de byte — hacia delante o hacia atrás desde la última posición, o desde el
    /// principio si queda más cerca. En ASCII, el propio `i`.
    fn seek(e: &mut Entry, i: usize) -> usize {
        if e.ascii {
            return i;
        }
        let bytes = e.s.as_bytes();
        let (mut ci, mut bi) = if i >= e.last_char || e.last_char - i < i {
            (e.last_char, e.last_byte)
        } else {
            (0, 0)
        };
        while ci < i {
            let b = bytes[bi];
            bi += if b < 0x80 { 1 } else if b < 0xE0 { 2 } else if b < 0xF0 { 3 } else { 4 };
            ci += 1;
        }
        while ci > i {
            bi -= 1;
            while bi > 0 && (bytes[bi] & 0xC0) == 0x80 {
                bi -= 1;
            }
            ci -= 1;
        }
        e.last_char = ci;
        e.last_byte = bi;
        bi
    }

    /// El carácter en la posición `i` (por carácter), o `None` fuera de rango.
    pub(super) fn char_at(s: &Arc<str>, i: i64) -> Option<char> {
        let Ok(i) = usize::try_from(i) else { return None };
        with_entry(s, |e| {
            if i >= e.chars {
                return None;
            }
            if e.ascii {
                return Some(e.s.as_bytes()[i] as char);
            }
            let bi = seek(e, i);
            e.s[bi..].chars().next()
        })
    }

    /// rayreq #261: los offsets de byte del tramo `[i, j)` por carácter, con el clamp de
    /// `substring`: O(1) en ASCII tras la primera vez, amortizado en un recorrido secuencial.
    /// Antes `substring` comprobaba en cada llamada si el string ENTERO era ASCII.
    pub(super) fn byte_range(s: &Arc<str>, i: i64, j: i64) -> (usize, usize) {
        with_entry(s, |e| {
            let n = e.chars as i64;
            let lo = i.clamp(0, n) as usize;
            let hi = j.clamp(lo as i64, n) as usize;
            let blo = seek(e, lo);
            let bhi = seek(e, hi);
            (blo, bhi)
        })
    }
}
