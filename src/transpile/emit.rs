//! Emisión de funciones/bloques/sentencias/expresiones/match (movimiento puro; usar
//! `git log --follow`).
//!
//! El grueso del backend: bajar cada forma del AST a texto Rust. `emit_call`/`type_of`
//! (llamadas + inferencia de tipos para decidir codegen) y el envío entre hilos (`emit_send_*`,
//! H21-N5) viven en `calls.rs`; el runtime embebido en `runtime.rs`.

use crate::ast_uses::{split_consumed_only_by_for, split_uses_expr, split_uses_stmt};
use super::*;

impl Transpiler {
    /// Registra las celdas de `body` (var capturadas por closures) en `self.cells`, devolviendo las que
    /// AÑADIÓ (para quitarlas al salir del ámbito). Un nombre ya presente por un ámbito externo no se
    /// duplica ni se quita aquí.
    pub(super) fn enter_cells(&mut self, body: &Block) -> Vec<String> {
        let mut added = Vec::new();
        for n in cell_vars(body) {
            if self.cells.insert(n.clone()) {
                added.push(n);
            }
        }
        added
    }

    pub(super) fn exit_cells(&mut self, added: Vec<String>) {
        for n in added {
            self.cells.remove(&n);
        }
    }

    pub(super) fn emit_function(&mut self, out: &mut String, rust_name: &str, f: &Function) -> Result<(), String> {
        // Un cuerpo que NO transpila (p. ej. usa `try_join`) propaga `Err` con `?` sin haber popeado los
        // scopes ni deshecho las cells que ya declaró → sus locales (p. ej. un `Task t`) se FILTRABAN al
        // siguiente `emit_function`, cuyo `spawn` capturaba ese `t` fantasma (`in_scope_channels`) y emitía
        // `let t = t.clone()` con `t` inexistente en Rust. Se restaura el estado en TODOS los caminos.
        let base_scopes = self.scopes.len();
        let prev_tparams = std::mem::take(&mut self.tparams);
        let prev_cells = std::mem::take(&mut self.cells);
        let prev_marked = std::mem::take(&mut self.send_fn_params);
        let prev_dicts = std::mem::take(&mut self.dict_params);
        let prev_fn_lets = std::mem::take(&mut self.fn_lets);
        // Estado de emisión que es de UNA función: si esta falla a medias (y sale como stub), ni el
        // cast de closures ni los préstamos izados deben llegar a la siguiente.
        let prev_cast = std::mem::take(&mut self.cast_fn_literals);
        let prev_hoisted = std::mem::take(&mut self.hoisted_borrows);
        let prev_struct_guard = self.struct_guard.take();
        let prev_ret = self.current_ret.replace(f.return_type.clone());
        let prev_expected = self.expected_ty.take();
        let prev_body = std::mem::replace(&mut self.fn_body, &f.body as *const crate::ast::Block);
        let r = self.emit_function_inner(out, rust_name, f);
        self.fn_body = prev_body;
        self.scopes.truncate(base_scopes);
        self.tparams = prev_tparams;
        self.cells = prev_cells;
        self.send_fn_params = prev_marked;
        self.dict_params = prev_dicts;
        self.fn_lets = prev_fn_lets;
        self.cast_fn_literals = prev_cast;
        self.hoisted_borrows = prev_hoisted;
        self.struct_guard = prev_struct_guard;
        self.current_ret = prev_ret;
        self.expected_ty = prev_expected;
        r
    }

    /// H21-N5c: genéricos extra + tipos de param para los params fn MARCADOS de `f` (cruzan un
    /// spawn). Devuelve (declaración de genéricos combinada, tipo por param con los marcados como
    /// `__F{i}`) y deja los nombres marcados en `self.send_fn_params`.
    pub(super) fn fn_generics(&mut self, f: &Function) -> Result<(String, Vec<String>), String> {
        let marked = self.fn_marks.get(&f.name).cloned().unwrap_or_default();
        let dicts = self.dict_marks.get(&f.name).cloned().unwrap_or_default();
        let mut gens: Vec<String> = f
            .type_params
            .iter()
            .map(|t| format!("{}: {}", t, param_bound(t, &f.bounds)))
            .collect();
        let mut ptys = Vec::new();
        self.send_fn_params.clear();
        self.dict_params.clear();
        for (i, p) in f.params.iter().enumerate() {
            if dicts.contains(&i) {
                // Diccionario de un bound: genérico monomorfizado (sin Send: no cruza fibras).
                let Type::Fn(ats, rt) = normalize_type(&p.ty) else {
                    return Err(format!("dictionary param {} of '{}' is not a fn type", i, f.name));
                };
                let mut sig = Vec::new();
                for at in &ats {
                    sig.push(rust_ty(at, &self.enums, &self.tparams)?);
                }
                gens.push(format!("__D{i}: Fn({}) -> {} + Clone + 'static", sig.join(", "), rust_ty(&rt, &self.enums, &self.tparams)?));
                ptys.push(format!("__D{i}"));
                self.dict_params.insert(p.name.clone());
            } else if marked.contains(&i) {
                let Type::Fn(ats, rt) = normalize_type(&p.ty) else {
                    return Err(format!("marked param {} of '{}' is not a fn type", i, f.name));
                };
                let mut sig = Vec::new();
                for at in &ats {
                    sig.push(rust_ty(at, &self.enums, &self.tparams)?);
                }
                gens.push(format!(
                    "__F{i}: Fn({}) -> {} + Send + Sync + Clone + 'static",
                    sig.join(", "),
                    rust_ty(&rt, &self.enums, &self.tparams)?
                ));
                ptys.push(format!("__F{i}"));
                self.send_fn_params.insert(p.name.clone());
            } else {
                ptys.push(rust_ty(&p.ty, &self.enums, &self.tparams)?);
            }
        }
        let gdecl = if gens.is_empty() { String::new() } else { format!("<{}>", gens.join(", ")) };
        Ok((gdecl, ptys))
    }

    pub(super) fn emit_function_inner(&mut self, out: &mut String, rust_name: &str, f: &Function) -> Result<(), String> {
        // Params de tipo en ámbito (para `rust_ty` y la clasificación de `Struct(T)`→genérico).
        self.tparams = f.type_params.iter().cloned().collect();
        // Genéricos de Rust con bound `Clone` (todo valor genérico se clona al leer) + `RayShow` (por si
        // se imprime/`to_string`). rustc los monomorfiza → nativo. Los bounds de raylang (Eq/Ord/traits de
        // usuario) los realiza el **paso de diccionarios** del checker: sus params ocultos (`T#Trait#m`,
        // valores función) y el impl manglado (`Tipo#m`) se emiten tal cual (como funciones ordinarias).
        let (generics, ptys) = self.fn_generics(f)?;
        self.scopes.push(HashMap::new());
        let mut params = Vec::new();
        for (p, pty) in f.params.iter().zip(&ptys) {
            params.push(format!("{}: {}", param_binding(&p.name), pty));
            self.declare(&p.name, p.ty.clone());
        }
        // M295: `{ let _f = __ray_enter(); <cuerpo> }` — el prólogo de profundidad envuelve el
        // bloque del cuerpo (que es una expresión: su valor es el de la función).
        // Una cadena NO recursiva intermedia (main → helper → f recursiva) no se cuenta: el corte
        // puede llegar unos marcos más tarde que en la VM, nunca antes, y la profundidad sigue
        // acotada (sin ciclos no hay recursión ilimitada).
        let prologue = if self.depth_fns.contains(&f.name) { "let _f = __ray_enter(); " } else { "" };
        self.depth_active = !prologue.is_empty();
        self.tail_sites = if self.depth_active { super::analysis::tail_call_sites(&f.body) } else { Default::default() };
        write!(
            out,
            "fn {}{}({}) -> {} {{ {}",
            rust_name,
            generics,
            params.join(", "),
            rust_ty(&f.return_type, &self.enums, &self.tparams)?,
            prologue
        )
        .unwrap();
        // PERFORMANCE §35: el `sort_by` del PRELUDE (merge ascendente estable) se emite como una
        // llamada al mismo algoritmo escrito en Rust (`__ray_merge_sort_by`): las mismas
        // comparaciones en el mismo orden, sin un préstamo de `RefCell` y un `push` por elemento.
        // Una función de usuario que se llame igual vive fuera de la banda de líneas del prelude.
        if f.name == "sort_by" && f.line >= crate::prelude::LINE_BASE && f.type_params.len() == 1 && f.params.len() == 2 {
            write!(out, "{{ __ray_merge_sort_by(&{}, &{}) }} }}\n", mangle(&f.params[0].name), mangle(&f.params[1].name)).unwrap();
            self.scopes.pop();
            self.tparams.clear();
            return Ok(());
        }
        let added = self.enter_cells(&f.body);
        self.emit_block(out, &f.body)?;
        self.exit_cells(added);
        out.push_str(" }\n");
        self.scopes.pop();
        self.tparams.clear();
        Ok(())
    }

    /// Emite un STUB que panica, con la FIRMA declarada de `f`, cuando su CUERPO no transpila (usa algo
    /// fuera del subconjunto: un primitivo TLS, `for` sobre iterador, etc.). Motivo: antes esas funciones
    /// se OMITÍAN y sus llamadas quedaban colgantes → rustc fallaba **aunque el flujo real nunca las
    /// llamara** (p. ej. `http_demo` habla HTTP plano pero arrastra `tls_connect`). Con el stub el programa
    /// COMPILA; si nunca se alcanza, corre idéntico a la VM; si se alcanza, panica con un mensaje claro
    /// (mejor que un error críptico de rustc). El tipo de retorno `!` de `panic!` encaja con cualquier
    /// firma. Devuelve Err solo si ni la FIRMA es representable (raro) → el llamador vuelve a omitirla.
    /// `reason` (ray-sublime #584): el motivo por el que el cuerpo no transpila, con su posición; va
    /// en el mensaje de ejecución, que antes solo nombraba la función y obligaba a recompilar para
    /// leer el aviso del build.
    pub(super) fn emit_stub(&mut self, out: &mut String, rust_name: &str, f: &Function, reason: &str) -> Result<(), String> {
        self.tparams = f.type_params.iter().cloned().collect();
        let (generics, ptys) = self.fn_generics(f)?;
        self.send_fn_params.clear(); // el stub no emite cuerpo: no hay capturas que mirar
        self.dict_params.clear();
        let mut params = Vec::new();
        for (p, pty) in f.params.iter().zip(&ptys) {
            params.push(format!("{}: {}", param_binding(&p.name), pty));
        }
        let ret = rust_ty(&f.return_type, &self.enums, &self.tparams)?;
        let message = format!("'{}' is not supported in the native binary (Rust transpilation): {}", f.name, reason);
        writeln!(out, "fn {}{}({}) -> {} {{ __ray_rt_err({:?}) }}", rust_name, generics, params.join(", "), ret, message).unwrap();
        self.tparams.clear();
        Ok(())
    }

    /// Emite el FFI (M41): por cada `extern "lib" { fn name(...) -> ret; }`, (1) una declaración
    /// `extern "C"` del símbolo C (`__ffi_name` con `#[link_name = "name"]`, tipos de ABI) agrupada por
    /// librería con su `#[link(name = "lib")]` (libc va implícita), y (2) un WRAPPER `fn name(...)` con la
    /// firma raylang que **marshala** los argumentos (string→`CString`, bool→`c_int`, ptr→`*mut c_void`),
    /// llama al símbolo dentro de `unsafe`, y marshala el retorno (`c_int`→bool, `char*`→`Option<...>`
    /// copiando hasta el NUL, etc.). Espejo conductual de `src/ffi.rs`. Es la frontera insegura.
    pub(super) fn emit_externs(&self, out: &mut String, prog: &Program) -> Result<(), String> {
        // rayffi #215: el nativo enlaza con `-l<nombre>` al compilar; la VM acepta también `"libz"`,
        // `"libz.dylib"` o una ruta (dlopen). Se reduce al nombre que espera el enlazador (`z`).
        fn native_link_name(lib: &str) -> String {
            let base = lib.rsplit(['/', '\\']).next().unwrap_or(lib);
            let mut name = base;
            for ext in [".dylib", ".so", ".dll", ".lib", ".a"] {
                if let Some(i) = name.find(ext) {
                    name = &name[..i];
                }
            }
            // Versión de la biblioteca (`libz.1`, `libssl.so.3` ya cortado): fuera los `.N` finales.
            while let Some((head, tail)) = name.rsplit_once('.') {
                if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) { name = head } else { break }
            }
            let name = if name != base || lib.starts_with("lib") { name.strip_prefix("lib").unwrap_or(name) } else { name };
            name.to_string()
        }
        if prog.externs.is_empty() {
            // Sin externs no hay callbacks: la pregunta de los sitios de espera es constante.
            out.push_str("#[allow(dead_code)]\n#[inline(always)]\nfn __ray_in_ffi_callback() -> bool { false }\n");
            return Ok(());
        }
        // IDEAS §131: callbacks C→raylang. La reserva de trampolines es la MISMA fuente que usan la
        // VM y el intérprete (`ray-runtime/src/ffi_callback.rs`), pegada como módulo: vale también
        // en el `rustc` pelado. El error (panic) de un callback no puede desenrollar marcos de C:
        // se intercepta con `__ray_try_quiet` (el mismo silencio del hook que `try_call`), se
        // guarda ENTERO aquí —un `__RayErr` lleva su posición— y el wrapper de la `extern` lo
        // relanza al volver con `resume_unwind`, que no vuelve a pasar por el hook.
        let has_callbacks = prog.externs.iter().any(|e| e.params.iter().any(|p| matches!(normalize_type(&p.ty), Type::Fn(..))));
        // ¿Hay un callback de la FFI en curso? Solo puede haberlo si el programa declara alguno
        // (y solo se comprueba con fibras): los demás no pagan la lectura en `send`/`join`.
        if has_callbacks && self.fibers {
            out.push_str("#[allow(dead_code)]\nfn __ray_in_ffi_callback() -> bool { ray_runtime::fibers::in_ffi_callback() }\n");
        } else {
            out.push_str("#[allow(dead_code)]\n#[inline(always)]\nfn __ray_in_ffi_callback() -> bool { false }\n");
        }
        if has_callbacks {
            if self.fibers {
                // Con fibras el binario ya enlaza `ray-runtime`: la reserva es la suya.
                out.push_str("use ray_runtime::ffi_callback as __ray_cb;\n");
            } else {
                out.push_str("#[allow(dead_code)]\nmod __ray_cb {\n");
                out.push_str(include_str!("../../crates/ray-runtime/src/ffi_callback.rs"));
                out.push_str("}\n");
            }
            out.push_str("thread_local! { static __RAY_CB_ERR: std::cell::RefCell<Option<Box<dyn std::any::Any + Send>>> = const { std::cell::RefCell::new(None) }; }\n");
            out.push_str("fn __ray_cb_stash(e: Box<dyn std::any::Any + Send>) { __RAY_CB_ERR.with(|s| { s.borrow_mut().get_or_insert(e); }); }\n");
            // El pendiente es de UNA llamada `extern`: una anidada (dentro de un callback de otra
            // que ya falló) aparta el de fuera al empezar y lo repone al terminar.
            out.push_str("fn __ray_cb_failed() -> bool { __RAY_CB_ERR.with(|s| s.borrow().is_some()) }\n");
            out.push_str("fn __ray_cb_begin() -> Option<Box<dyn std::any::Any + Send>> { __RAY_CB_ERR.with(|s| s.borrow_mut().take()) }\n");
            out.push_str("fn __ray_cb_end(outer: Option<Box<dyn std::any::Any + Send>>) { if let Some(e) = __RAY_CB_ERR.with(|s| std::mem::replace(&mut *s.borrow_mut(), outer)) { std::panic::resume_unwind(e); } }\n");
        }
        // (1) Declaraciones `extern "C"`, agrupadas por librería (orden estable). M417: la clave
        // incluye los nombres por plataforma, que son parte de la identidad del bloque.
        let mut by_lib: std::collections::BTreeMap<String, Vec<&crate::ast::ExternFn>> =
            std::collections::BTreeMap::new();
        for e in &prog.externs {
            by_lib.entry(format!("{}\u{0}{:?}", e.lib, e.libs)).or_default().push(e);
        }
        for fns in by_lib.values() {
            let (lib, libs) = (fns[0].lib.as_str(), &fns[0].libs);
            // libc ya está enlazada (símbolos disponibles); otras librerías (`m`, …) llevan `#[link]`.
            // `{:?}` produce un literal de string Rust ESCAPADO: un nombre de librería con comillas no puede
            // inyectar ítems en el fuente generado (no es frontera de seguridad —el usuario compila su
            // propio código— pero evita que un `extern "..."` raro genere Rust arbitrario).
            // M417 (rayffi #215): con nombres por plataforma, un `cfg_attr(target_os = …)` por cada
            // uno y el general bajo `not(any(…))`; `rustc` elige al compilar para el target.
            let mut named: Vec<String> = Vec::new();
            for (os, name) in libs {
                named.push(format!("target_os = {:?}", os));
                writeln!(out, "#[cfg_attr(target_os = {:?}, link(name = {:?}))]", os, native_link_name(name)).unwrap();
            }
            if lib == "m" {
                // M182: en Windows no existe `m.lib` — la matemática vive en la CRT (ucrt), que ya
                // va enlazada (el espejo de M165, donde la VM resuelve "m" a ucrtbase.dll).
                if named.is_empty() {
                    out.push_str("#[cfg_attr(not(windows), link(name = \"m\"))]\n");
                } else {
                    writeln!(out, "#[cfg_attr(all(not(any({})), not(windows)), link(name = \"m\"))]", named.join(", ")).unwrap();
                }
            } else if lib != "c" {
                if named.is_empty() {
                    writeln!(out, "#[link(name = {:?})]", native_link_name(lib)).unwrap();
                } else {
                    writeln!(out, "#[cfg_attr(not(any({})), link(name = {:?}))]", named.join(", "), native_link_name(lib)).unwrap();
                }
            }
            out.push_str("unsafe extern \"C\" {\n");
            for e in fns {
                let cargs: Vec<String> = e
                    .params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| ffi_c_arg_ty(&p.ty).map(|c| format!("__a{}: {}", i, c)))
                    .collect::<Result<_, _>>()?;
                writeln!(out, "    #[link_name = {:?}]", e.symbol).unwrap(); // escapado (ver #[link] arriba)
                writeln!(
                    out,
                    "    fn __ffi_{}({}) -> {};",
                    mangle(&e.name),
                    cargs.join(", "),
                    ffi_c_ret_ty(&e.return_type)?
                )
                .unwrap();
            }
            out.push_str("}\n");
        }
        // (2) Wrappers con la firma raylang + marshalling. Una extern `blocking` bajo `--fibers` no
        // llama en el sitio: DESCARGA la llamada C a `ray_runtime::fibers::run_blocking` (un hilo del
        // pool bloqueante) y aparca la fibra — el worker M:N queda libre. El closure que cruza al pool
        // debe ser Send + 'static, así que los punteros de los argumentos (CString, buffers Rc) se
        // capturan como `usize` (los DUEÑOS quedan vivos en este marco, aparcado durante la llamada) y
        // los retornos-puntero se convierten a tipos Send DENTRO del closure (la copia hasta el NUL se
        // hace en el hilo del pool). Sin fibras, `blocking` no protege a nadie → llamada directa.
        for e in &prog.externs {
            let blocking = e.blocking && self.fibers;
            let params: Vec<String> = e
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| rust_ty(&p.ty, &self.enums, &self.tparams).map(|r| format!("mut __p{}: {}", i, r)))
                .collect::<Result<_, _>>()?;
            let ret = rust_ty(&e.return_type, &self.enums, &self.tparams)?;
            write!(out, "fn {}({}) -> {} {{\n", mangle(&e.name), params.join(", "), ret).unwrap();
            // Pre-marshalling de argumentos: los `string` necesitan un `CString` VIVO durante la llamada.
            let mut passes = Vec::new();
            for (i, p) in e.params.iter().enumerate() {
                match normalize_type(&p.ty) {
                    Type::Int | Type::Float | Type::UInt(64) => passes.push(format!("__p{}", i)),
                    Type::Bool => passes.push(format!("(__p{} as std::os::raw::c_int)", i)),
                    Type::String => {
                        // mismo texto que la VM (src/ffi.rs; allí es error de ejecución, aquí panic).
                        writeln!(out, "    let __rt_c{} = std::ffi::CString::new(&*__p{} as &str).expect(\"the string argument of '{}' contains an interior NUL\");", i, i, e.symbol).unwrap();
                        if blocking {
                            // Captura Send: la dirección como usize; el CString vive en este marco.
                            writeln!(out, "    let __rt_a{} = __rt_c{}.as_ptr() as usize;", i, i).unwrap();
                            passes.push(format!("(__rt_a{} as *const std::os::raw::c_char)", i));
                        } else {
                            passes.push(format!("__rt_c{}.as_ptr()", i));
                        }
                    }
                    Type::Bytes => {
                        if blocking {
                            // Captura Send: el Rc<[u8]> dueño queda vivo en este marco aparcado.
                            writeln!(out, "    let __rt_a{} = __p{}.as_ptr() as usize;", i, i).unwrap();
                            passes.push(format!("(__rt_a{} as *const u8)", i));
                        } else {
                            passes.push(format!("__p{}.as_ptr()", i));
                        }
                    }
                    Type::Ptr => passes.push(format!("(__p{} as *mut std::ffi::c_void)", i)),
                    // IDEAS §131: un argumento función se instala en un trampolín C mientras dura
                    // la llamada (`__rt_cb{i}` lo retiene; se suelta al volver).
                    Type::Fn(cb_params, cb_ret) => {
                        let sig = crate::ffi::callback_sig(&cb_params, &cb_ret)?;
                        writeln!(out, "    let __rt_cb{} = {};", i, self.callback_install(i, &sig)).unwrap();
                        passes.push(format!("(__rt_cb{}.ptr() as *mut std::ffi::c_void)", i));
                    }
                    // rayserial #394: `Option<ptr>` → la dirección, o NULL si es `None`.
                    Type::Enum(n, args) if n == "Option" && args.len() == 1 && normalize_type(&args[0]) == Type::Ptr => {
                        if blocking {
                            writeln!(out, "    let __rt_a{} = __p{}.unwrap_or(0);", i, i).unwrap();
                            passes.push(format!("(__rt_a{} as *mut std::ffi::c_void)", i));
                        } else {
                            passes.push(format!("(__p{}.unwrap_or(0) as *mut std::ffi::c_void)", i));
                        }
                    }
                    other => return Err(format!("FFI argument is not marshalable: {:?}", other)),
                }
            }
            let callbacks: Vec<usize> = e.params.iter().enumerate().filter(|(_, p)| matches!(normalize_type(&p.ty), Type::Fn(..))).map(|(i, _)| i).collect();
            if !callbacks.is_empty() {
                out.push_str("    let __rt_cb_outer = __ray_cb_begin();\n");
            }
            let raw_call = format!("unsafe {{ __ffi_{}({}) }}", mangle(&e.name), passes.join(", "));
            if blocking {
                // Conversión DENTRO del closure a un tipo Send (los punteros crudos no lo son).
                let inner = match normalize_type(&e.return_type) {
                    Type::Int | Type::Float | Type::Bool | Type::Unit | Type::UInt(64) => raw_call,
                    Type::Ptr => format!("({}) as i64", raw_call),
                    Type::Enum(n, args) if n == "Option" && args.len() == 1 => match normalize_type(&args[0]) {
                        // char* → Option<Vec<u8>>: la copia hasta el NUL se hace en el hilo del pool.
                        Type::Bytes | Type::String => format!("{{ let __rt_p = {}; if __rt_p.is_null() {{ None }} else {{ Some(unsafe {{ std::ffi::CStr::from_ptr(__rt_p) }}.to_bytes().to_vec()) }} }}", raw_call),
                        Type::Ptr => format!("{{ let __rt_p = {}; if __rt_p.is_null() {{ None }} else {{ Some(__rt_p as i64) }} }}", raw_call),
                        other => return Err(format!("FFI return type Option<{:?}> is not supported", other)),
                    },
                    other => return Err(format!("FFI return type is not marshalable: {:?}", other)),
                };
                writeln!(out, "    let __rt_r = ray_runtime::fibers::run_blocking(move || {});", inner).unwrap();
            } else {
                writeln!(out, "    let __rt_r = {};", raw_call).unwrap();
            }
            // IDEAS §131: suelta los trampolines y relanza el error que hubiera dentro de un callback.
            if !callbacks.is_empty() {
                for i in &callbacks {
                    writeln!(out, "    drop(__rt_cb{});", i).unwrap();
                }
                out.push_str("    __ray_cb_end(__rt_cb_outer);\n");
            }
            // Marshalling del retorno C → valor raylang. En modo blocking los retornos-puntero ya
            // llegaron convertidos a tipos Send (i64 / Option<Vec<u8>> / Option<i64>) por el closure.
            let ret_expr = match normalize_type(&e.return_type) {
                // `__rt_r` es `c_int` (i32) para Int → extiende el signo a i64 (como la VM).
                Type::Int => "__rt_r as i64".to_string(),
                // rayffi #209: `u64` ↔ `long`/`size_t` de 64 bits, sin conversión (como la VM).
                Type::Float | Type::UInt(64) => "__rt_r".to_string(),
                Type::Bool => "__rt_r != 0".to_string(),
                Type::Unit => "()".to_string(),
                Type::Ptr if blocking => "__rt_r".to_string(),
                Type::Ptr => "__rt_r as i64".to_string(),
                Type::Enum(n, args) if n == "Option" && args.len() == 1 => match (normalize_type(&args[0]), blocking) {
                    // char* → Option<bytes>: NULL→None; si no, copia los bytes hasta el NUL (nunca libera).
                    (Type::Bytes, false) => "if __rt_r.is_null() { None } else { Some(Rc::<[u8]>::from(unsafe { std::ffi::CStr::from_ptr(__rt_r) }.to_bytes())) }".to_string(),
                    (Type::Bytes, true) => "__rt_r.map(Rc::<[u8]>::from)".to_string(),
                    // char* → Option<string>: como bytes, validando UTF-8. Mismo texto que la VM
                    // (src/interpreter.rs, ffi_to_value; allí es error de ejecución, aquí panic).
                    (Type::String, false) => "if __rt_r.is_null() { None } else { Some(Rc::<str>::from(std::str::from_utf8(unsafe { std::ffi::CStr::from_ptr(__rt_r) }.to_bytes()).expect(\"the C function returned bytes that are not valid UTF-8 (declare Option<bytes> to receive them raw)\"))) }".to_string(),
                    (Type::String, true) => "__rt_r.map(|__rt_v| Rc::<str>::from(std::str::from_utf8(&__rt_v).expect(\"the C function returned bytes that are not valid UTF-8 (declare Option<bytes> to receive them raw)\")))".to_string(),
                    // ptr fallible → Option<ptr>: NULL→None; si no, la dirección opaca.
                    (Type::Ptr, false) => "if __rt_r.is_null() { None } else { Some(__rt_r as i64) }".to_string(),
                    (Type::Ptr, true) => "__rt_r".to_string(),
                    (other, _) => return Err(format!("FFI return type Option<{:?}> is not supported", other)),
                },
                other => return Err(format!("FFI return type is not marshalable: {:?}", other)),
            };
            writeln!(out, "    {}\n}}", ret_expr).unwrap();
        }
        Ok(())
    }

    /// IDEAS §131: la expresión Rust que instala el parámetro `i` (un `Rc<dyn Fn>`) como callback C
    /// con la firma `sig`. El manejador lee los registros según la firma (como `ffi::callback_args`
    /// en la VM), llama a la función y devuelve los bits del retorno; un error se guarda para el
    /// wrapper. Con fibras, marca la fibra para que no pueda aparcarse mientras C está en la pila.
    fn callback_install(&self, i: usize, sig: &crate::ffi::CallbackSig) -> String {
        use crate::ffi::CKind;
        let (mut ints, mut floats) = (0, 0);
        let args: Vec<String> = sig
            .params
            .iter()
            .map(|k| {
                if *k == CKind::Float {
                    floats += 1;
                    return format!("__r.floats[{}]", floats - 1);
                }
                ints += 1;
                let reg = format!("__r.ints[{}]", ints - 1);
                match k {
                    CKind::Int => format!("{reg} as i32 as i64"),
                    CKind::U64 => format!("{reg} as u64"),
                    CKind::Bool => format!("({reg} as u8) != 0"),
                    CKind::OptPtr => format!("if {reg} == 0 {{ None }} else {{ Some({reg}) }}"),
                    _ => reg,
                }
            })
            .collect();
        let encode = match sig.ret {
            CKind::Float => "__v.to_bits()",
            CKind::Unit => "{ let () = __v; 0u64 }",
            CKind::OptPtr => "__v.unwrap_or(0) as u64",
            _ => "__v as u64",
        };
        let guard = if self.fibers { "let __g = ray_runtime::fibers::enter_ffi_callback(); " } else { "" };
        // En Windows x64 los argumentos comparten posición entre bancos de registros: un callback
        // con `float` no es alcanzable (mismo texto que la VM, `ffi::install_callback`).
        let windows = if sig.params.contains(&CKind::Float) {
            format!("if cfg!(all(windows, target_arch = \"x86_64\")) {{ __ray_rt_err({:?}); }} ", crate::ffi::callback_pool::WINDOWS_FLOAT_MESSAGE)
        } else {
            String::new()
        };
        format!(
            "{{ {windows}let __f = __p{i}.clone(); match __ray_cb::install({float_ret}, Rc::new(move |__r: &__ray_cb::Regs| -> u64 {{ if __ray_cb_failed() {{ return 0; }} {guard}let mut __out = 0u64; if let Some(__e) = __ray_try_quiet(|| {{ let __v = __f({args}); __out = {encode}; }}) {{ __ray_cb_stash(__e); }} __out }})) {{ Ok(__c) => __c, Err(__m) => __ray_rt_err(&__m) }} }}",
            float_ret = sig.ret == CKind::Float,
            args = args.join(", "),
        )
    }

    /// Normaliza + reclasifica RECURSIVAMENTE los `Struct(n)` que son enums del usuario (el parser
    /// no distingue; `declare` solo reclasifica el nivel superior). Lo usan los conversores Send y
    /// `type_of` de join/try_join, donde el tipo anida (Task<Forma>, campos, payloads).
    pub(super) fn classify(&self, t: &Type) -> Type {
        match normalize_type(t) {
            Type::Struct(n, a) => {
                let a: Vec<Type> = a.iter().map(|x| self.classify(x)).collect();
                if self.enums.contains(&n) { Type::Enum(n, a) } else { Type::Struct(n, a) }
            }
            Type::Enum(n, a) => Type::Enum(n, a.iter().map(|x| self.classify(x)).collect()),
            Type::Array(e) => Type::Array(Box::new(self.classify(&e))),
            Type::Map(k, v) => Type::Map(Box::new(self.classify(&k)), Box::new(self.classify(&v))),
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|x| self.classify(x)).collect()),
            Type::Task(e) => Type::Task(Box::new(self.classify(&e))),
            Type::Channel(e) => Type::Channel(Box::new(self.classify(&e))),
            other => other,
        }
    }

    /// N6b: ¿un bucle es **puro-escalar**? Si lo es, devuelve los arreglos (de elemento escalar) que
    /// indexa — candidatos a izar su préstamo fuera del bucle, dejando el cuerpo en aritmética pura
    /// que LLVM vectoriza (medido: el loop interno de matrixmul 5.5×).
    ///
    /// El recorte es deliberadamente conservador, porque izar un préstamo por encima de otro
    /// incompatible convertiría código válido en pánico. Se acepta SOLO: `let`/`var` de tipo
    /// escalar, asignación a escalares, expresiones de literales/variables/aritmética/casts y
    /// lecturas `a[i]` con receptor variable-local-no-celda; y, desde el arco de rendimiento de
    /// nov 2026, control de flujo local (`if`/`else`, `while` y `for` de rango anidados,
    /// `break`/`continue`), la ESCRITURA `a[i] = v` sobre esos arreglos (préstamo izado como
    /// `borrow_mut`) y las FILAS `g[e][i]` de un arreglo de arreglos cuando `e` no cambia en el
    /// bucle. Cualquier otro nodo — llamadas, strings, closures, `return` — devuelve `None` y el
    /// bucle se emite como siempre.
    ///
    /// `loop_var`: la variable de un `for` de rango (cambia en cada vuelta). `cond`: la condición
    /// de un `while`. Con escrituras o filas el llamador comprueba EN EJECUCIÓN que lo izado son
    /// objetos distintos y que cada fila existe; si no, corre el bucle sin izar (`open_hoisted`).
    fn hoistable_arrays(&self, loop_var: Option<&str>, cond: Option<&Expr>, body: &crate::ast::Block) -> Option<Vec<Hoisted>> {
        fn is_scalar(t: &Type) -> bool {
            matches!(t, Type::Int | Type::Float | Type::Bool | Type::Char | Type::UInt(_))
        }
        struct Ctx<'a> {
            t: &'a Transpiler,
            /// Los `let` del cuerpo (solo escalares: no pueden introducir ni sombrear un arreglo).
            local: HashMap<String, Type>,
            /// Nombres cuyo valor cambia dentro del bucle (variable del bucle, `let`, asignados).
            mutated: std::collections::HashSet<String>,
            found: Vec<Hoisted>,
        }
        impl Ctx<'_> {
            fn note(&mut self, key: String, row: Option<(String, Expr)>, written: bool) {
                match self.found.iter_mut().find(|h| h.key == key) {
                    Some(h) => h.written |= written,
                    None => self.found.push(Hoisted { key, written, row }),
                }
            }
            /// `a` (arreglo local de escalares) o `g[e]` (fila invariante de un arreglo local de
            /// arreglos de escalares): su clave, o `None` si no es ninguna de las dos.
            fn target(&mut self, array: &Expr, written: bool) -> Option<Type> {
                match &array.kind {
                    ExprKind::Ident(name) => {
                        if self.local.contains_key(name) || self.t.is_cell(name) {
                            return None;
                        }
                        let Some(Type::Array(elem)) = self.t.lookup(name) else { return None };
                        if !is_scalar(elem) {
                            return None;
                        }
                        let elem = (**elem).clone();
                        self.note(name.clone(), None, written);
                        Some(elem)
                    }
                    ExprKind::Index { array: base, index } => {
                        let ExprKind::Ident(g) = &base.kind else { return None };
                        if self.local.contains_key(g) || self.t.is_cell(g) {
                            return None;
                        }
                        let Some(Type::Array(row)) = self.t.lookup(g) else { return None };
                        let Type::Array(elem) = &**row else { return None };
                        if !is_scalar(elem) || !self.invariant(index) {
                            return None;
                        }
                        let elem = (**elem).clone();
                        let key = row_key(g, index)?;
                        self.note(key, Some((g.clone(), (**index).clone())), written);
                        Some(elem)
                    }
                    _ => None,
                }
            }
            /// Sumas y restas de enteros sobre literales y variables que el bucle no cambia (lo
            /// que `row_index_text` sabe evaluar SIN poder fallar).
            fn invariant(&self, e: &Expr) -> bool {
                match &e.kind {
                    ExprKind::Int(..) => true,
                    ExprKind::Ident(n) => !self.mutated.contains(n) && !self.local.contains_key(n) && !self.t.is_cell(n) && matches!(self.t.lookup(n), Some(Type::Int)),
                    ExprKind::Binary { op: BinaryOp::Add | BinaryOp::Sub, left, right } => self.invariant(left) && self.invariant(right),
                    _ => false,
                }
            }
            fn expr(&mut self, e: &Expr) -> Option<Type> {
                match &e.kind {
                    ExprKind::Int(..) => Some(Type::Int),
                    ExprKind::Float(_) => Some(Type::Float),
                    ExprKind::Bool(_) => Some(Type::Bool),
                    ExprKind::Char(_) => Some(Type::Char),
                    ExprKind::Ident(n) => {
                        let ty = self.local.get(n).or_else(|| self.t.lookup(n))?.clone();
                        if is_scalar(&ty) { Some(ty) } else { None }
                    }
                    ExprKind::Unary { expr, .. } => self.expr(expr),
                    ExprKind::Binary { left, right, .. } => {
                        // el tipo del binario escalar es el del operando (o bool en comparaciones;
                        // para el análisis basta con que ambos lados sean escalares puros).
                        let lt = self.expr(left)?;
                        self.expr(right)?;
                        Some(lt)
                    }
                    ExprKind::Cast { expr, ty } => {
                        self.expr(expr)?;
                        if is_scalar(ty) { Some(ty.clone()) } else { None }
                    }
                    ExprKind::Index { array, index } => {
                        let elem = self.target(array, false)?;
                        self.expr(index)?;
                        Some(elem)
                    }
                    // `if` con VALOR escalar (`let best = if (a < b) { a } else { b };`).
                    ExprKind::If { cond, then_branch, else_branch: Some(eb) } => {
                        self.expr(cond)?;
                        let ty = self.value_block(then_branch)?;
                        self.expr(eb)?;
                        Some(ty)
                    }
                    ExprKind::Block(b) => self.value_block(b),
                    _ => None,
                }
            }
            /// Un bloque cuyo valor es su cola escalar, SIN sentencias: una asignación dentro de un
            /// bloque con valor (`let v = if (c) { k = k + 1; 1 } else { 0 };`, o en la condición
            /// de un `while`) cambiaría una variable que `mutated_in` — que solo recorre las
            /// sentencias del bucle — daría por invariante, y una fila `g[k]` se izaría con el `k`
            /// de antes del bucle (revisión previa a 1.27.96: resultado distinto al de la VM).
            fn value_block(&mut self, b: &crate::ast::Block) -> Option<Type> {
                if !b.statements.is_empty() {
                    return None;
                }
                self.expr(b.tail.as_ref()?)
            }
            fn block(&mut self, b: &crate::ast::Block) -> Option<()> {
                self.statements(b)?;
                match &b.tail {
                    Some(e) => self.stmt(e),
                    None => Some(()),
                }
            }
            fn statements(&mut self, b: &crate::ast::Block) -> Option<()> {
                for s in &b.statements {
                    match &s.kind {
                        StmtKind::Let { name, value, .. } => {
                            let ty = self.expr(value)?;
                            self.local.insert(name.clone(), ty);
                        }
                        StmtKind::Assign { target, value } => match &target.kind {
                            ExprKind::Ident(n) => {
                                let tty = self.local.get(n).or_else(|| self.t.lookup(n))?.clone();
                                if !is_scalar(&tty) {
                                    return None;
                                }
                                self.expr(value)?;
                            }
                            ExprKind::Index { array, index } => {
                                self.target(array, true)?;
                                self.expr(index)?;
                                self.expr(value)?;
                            }
                            _ => return None,
                        },
                        StmtKind::Expr(e) => self.stmt(e)?,
                        StmtKind::Break { .. } | StmtKind::Continue { .. } => {}
                        StmtKind::For { pat: ForPat::Single(var), iter: ForIter::Range { start, end }, body, .. } => {
                            self.expr(start)?;
                            self.expr(end)?;
                            self.local.insert(var.clone(), Type::Int);
                            self.block(body)?;
                        }
                        _ => return None,
                    }
                }
                Some(())
            }
            /// Una expresión en posición de sentencia: solo control de flujo de valor unit.
            fn stmt(&mut self, e: &Expr) -> Option<()> {
                match &e.kind {
                    ExprKind::If { cond, then_branch, else_branch } => {
                        self.expr(cond)?;
                        self.block(then_branch)?;
                        match else_branch {
                            Some(eb) => self.stmt(eb),
                            None => Some(()),
                        }
                    }
                    ExprKind::While { cond, body, .. } => {
                        self.expr(cond)?;
                        self.block(body)
                    }
                    ExprKind::Block(b) => self.block(b),
                    _ => None,
                }
            }
        }
        // Lo que el bucle cambia: su variable, los `let` y lo asignado, a cualquier profundidad.
        fn mutated_in(b: &crate::ast::Block, out: &mut std::collections::HashSet<String>) {
            fn in_expr(e: &Expr, out: &mut std::collections::HashSet<String>) {
                match &e.kind {
                    ExprKind::If { then_branch, else_branch, .. } => {
                        mutated_in(then_branch, out);
                        if let Some(eb) = else_branch {
                            in_expr(eb, out);
                        }
                    }
                    ExprKind::While { body, .. } => mutated_in(body, out),
                    ExprKind::Block(b) => mutated_in(b, out),
                    _ => {}
                }
            }
            for s in &b.statements {
                match &s.kind {
                    StmtKind::Let { name, .. } => {
                        out.insert(name.clone());
                    }
                    StmtKind::Assign { target, .. } => {
                        if let ExprKind::Ident(n) = &target.kind {
                            out.insert(n.clone());
                        }
                    }
                    StmtKind::Expr(e) => in_expr(e, out),
                    StmtKind::For { pat: ForPat::Single(var), body, .. } => {
                        out.insert(var.clone());
                        mutated_in(body, out);
                    }
                    _ => {}
                }
            }
            if let Some(t) = &b.tail {
                in_expr(t, out);
            }
        }

        let mut mutated = std::collections::HashSet::new();
        if let Some(v) = loop_var {
            mutated.insert(v.to_string());
        }
        mutated_in(body, &mut mutated);
        let mut cx = Ctx { t: self, local: HashMap::new(), mutated, found: Vec::new() };
        if let Some(c) = cond {
            cx.expr(c)?;
        }
        cx.block(body)?;
        if cx.found.is_empty() { None } else { Some(cx.found) }
    }

    /// Abre el camino IZADO de un bucle: las filas, la guarda (si hace falta), el bloque y los
    /// préstamos. Devuelve si emitió guarda (el llamador cierra con el camino sin izar).
    fn open_hoisted(&mut self, out: &mut String, arrays: &[Hoisted]) -> Result<bool, String> {
        // El `Rc` de cada cosa izada: la variable, o la fila (un `Option`: `None` si el índice no
        // existe — entonces no se iza y el bucle normal da el error donde lo daría la VM).
        let mut handle: Vec<String> = Vec::new();
        let mut checks: Vec<String> = Vec::new();
        for (i, h) in arrays.iter().enumerate() {
            match &h.row {
                Some((g, index)) => {
                    write!(out, "let __rt_row_{i} = __ray_row(&{}, {}); ", mangle(g), row_index_text(index)?).unwrap();
                    checks.push(format!("__rt_row_{i}.is_some()"));
                    handle.push(format!("__rt_row_{i}.as_ref().unwrap()"));
                }
                None => handle.push(format!("&{}", mangle(&h.key))),
            }
        }
        // Con una escritura, dos nombres del mismo objeto harían `borrow_mut` + `borrow` a la vez.
        for (i, a) in arrays.iter().enumerate() {
            for (j, b) in arrays.iter().enumerate().skip(i + 1) {
                if a.written || b.written {
                    checks.push(format!("Rc::as_ptr({}) as *const u8 != Rc::as_ptr({}) as *const u8", handle[i], handle[j]));
                }
            }
        }
        let guarded = !checks.is_empty();
        if guarded {
            write!(out, "if {} ", checks.join(" && ")).unwrap();
        }
        out.push_str("{\n");
        for (i, h) in arrays.iter().enumerate() {
            let guard = format!("__rt_bh_{i}");
            let hd = handle[i].trim_start_matches('&');
            if h.written {
                writeln!(out, "    let mut {guard} = {hd}.borrow_mut();").unwrap();
            } else {
                writeln!(out, "    let {guard} = {hd}.borrow();").unwrap();
            }
            self.hoisted_borrows.insert(h.key.clone(), guard);
        }
        Ok(guarded)
    }

    fn close_hoisted(&mut self, arrays: &[Hoisted]) {
        for h in arrays {
            self.hoisted_borrows.remove(&h.key);
        }
    }

    /// La guarda izada del receptor de un `x[i]`: `a` o la fila `g[e]` (ver `hoistable_arrays`).
    fn hoisted_guard(&self, array: &Expr) -> Option<String> {
        if self.hoisted_borrows.is_empty() {
            return None;
        }
        match &array.kind {
            ExprKind::Ident(name) => self.hoisted_borrows.get(name).cloned(),
            ExprKind::Index { array: base, index } => {
                let ExprKind::Ident(g) = &base.kind else { return None };
                self.hoisted_borrows.get(&row_key(g, index)?).cloned()
            }
            _ => None,
        }
    }

    pub(super) fn declare(&mut self, name: &str, ty: Type) {
        // rayhotel #496: `_` descarta, no nombra. Declarado, un `let _ = spawn(…)` dejaba en
        // ámbito una Task llamada `_` y el `spawn` siguiente la pre-clonaba como captura
        // (`let _ = _.clone();`, que Rust no admite).
        if name == "_" {
            return;
        }
        let t = normalize_type(&ty);
        // Un `Struct(n)` cuyo `n` es un enum del usuario → `Enum(n)` (el parser no distingue; el checker
        // lo hace en su tabla). Así el entorno lleva el tipo correcto para el dispatch de `match`/campos.
        let t = match &t {
            Type::Struct(n, a) if self.enums.contains(n) => Type::Enum(n.clone(), a.clone()),
            _ => t,
        };
        // ray-sublime #584: una declaración nueva de `name` en este ámbito deja sin valor lo
        // anotado de una clausura local con ese nombre (aquí o en un ámbito ya cerrado), y de las
        // que capturaban la variable de este ámbito que ahora queda sombreada.
        if !self.fn_lets.is_empty() {
            let depth = self.scopes.len();
            if let Some(own) = self.fn_lets.get_mut(name) {
                own.retain(|def| def.depth < depth);
            }
            for defs in self.fn_lets.values_mut() {
                defs.retain(|def| !def.free.iter().any(|(f, d)| f == name && *d == depth));
            }
        }
        self.scopes.last_mut().unwrap().insert(name.to_string(), t);
    }

    /// Profundidad (1 = el ámbito más externo) de la declaración más interna de `name`.
    fn decl_depth(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rposition(|s| s.contains_key(name)).map(|i| i + 1)
    }

    /// ray-sublime #584: anota `let name = fn(…) { … };` (inmutable) como clausura que un `spawn`
    /// puede reconstruir dentro de su fibra. Se llama justo tras declarar `name`.
    fn note_fn_let(&mut self, name: &str, value: &Expr, ty: &Type) {
        let ExprKind::Func(f) = &value.kind else { return };
        let mut ids = std::collections::HashSet::new();
        idents_of_block(&f.body, &mut ids);
        let mut free: Vec<(String, usize)> = ids
            .into_iter()
            .filter(|n| n != name && !f.params.iter().any(|p| &p.name == n))
            .filter_map(|n| self.decl_depth(&n).map(|d| (n, d)))
            .collect();
        free.sort();
        self.fn_let_seq += 1;
        let def = FnLet { value: value.clone(), ty: ty.clone(), free, depth: self.scopes.len(), seq: self.fn_let_seq };
        self.fn_lets.entry(name.to_string()).or_default().push(def);
    }

    /// ray-sublime #584: la definición de la clausura local `name`, si AQUÍ sigue nombrando a la
    /// que se anotó y a las mismas variables: la declaración más interna de `name` en ámbito es
    /// la de su `let`, y la de cada captura es la que la clausura vio (una homónima posterior del
    /// mismo ámbito borró la entrada en `declare`; una de un ámbito interior se ve aquí).
    pub(super) fn rebuildable_fn(&self, name: &str) -> Option<FnLet> {
        let depth = self.decl_depth(name)?;
        let def = self.fn_lets.get(name)?.iter().rev().find(|def| def.depth == depth)?;
        def.free.iter().all(|(f, d)| self.decl_depth(f) == Some(*d)).then(|| def.clone())
    }

    /// ray-sublime #584: dentro de una fibra, vuelve a definir las clausuras locales que su cuerpo
    /// usa (`let f = Rc::new(move |…| …);`), en el orden en que se definieron fuera. Sus capturas
    /// ya están reconstruidas en el bloque como locales del mismo nombre.
    pub(super) fn emit_fn_rebuilds(&mut self, out: &mut String, rebuilds: &[(String, FnLet)]) -> Result<(), String> {
        for (name, def) in rebuilds {
            write!(out, "let {} = ", mangle(name)).unwrap();
            self.emit_typed(out, &def.value, &def.ty)?;
            out.push_str("; ");
        }
        Ok(())
    }

    pub(super) fn lookup(&self, name: &str) -> Option<&Type> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    /// Declara una **var-celda** (B1): además del tipo deja la marca `cell_key(name)` en el ámbito,
    /// para que [`is_cell`] sepa que ESTA declaración (y no un homónimo de otro brazo/bloque) es la
    /// que vive en `Rc<RefCell<T>>`.
    pub(super) fn declare_cell(&mut self, name: &str, ty: Type) {
        self.declare(name, ty);
        self.scopes.last_mut().unwrap().insert(cell_key(name), Type::Unit);
    }

    /// ¿`name` se lee/escribe como celda AQUÍ? M298 (findings 1.27.11 #1): `self.cells` es el
    /// conjunto plano de candidatas por función (análisis por nombre), pero la decisión es LÉXICA:
    /// manda la declaración más interna en ámbito. Un `var addr` capturado en un brazo de `match` y
    /// un binding `addr` de patrón en otro brazo comparten nombre y antes el segundo se emitía con
    /// `.borrow()` sobre un `Rc<str>` (E0599). Sin declaración a la vista (captura por un `send`
    /// que redeclara sin `declare`) se conserva el veredicto del análisis.
    pub(super) fn is_cell(&self, name: &str) -> bool {
        if !self.cells.contains(name) {
            return false;
        }
        let key = cell_key(name);
        for scope in self.scopes.iter().rev() {
            if scope.contains_key(name) {
                return scope.contains_key(&key);
            }
        }
        true
    }

    pub(super) fn in_scope_channels(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut names = Vec::new();
        for scope in self.scopes.iter().rev() {
            for (name, ty) in scope {
                if matches!(ty, Type::Channel(_) | Type::Task(_)) && seen.insert(name.clone()) {
                    names.push(name.clone());
                }
            }
        }
        names
    }

    pub(super) fn emit_block(&mut self, out: &mut String, b: &Block) -> Result<(), String> {
        out.push_str("{\n");
        self.scopes.push(HashMap::new());
        let mut fused_here: Vec<String> = Vec::new();
        for (i, s) in b.statements.iter().enumerate() {
            // N-D4b: `let f = s.split(sep)` + solo `f[const]` en el resto del bloque → extracción
            // en una pasada, sin materializar el arreglo. Si no aplica, emisión normal.
            if let Some(name) = self.try_fuse_split_let(out, s, &b.statements[i + 1..], b.tail.as_deref())? {
                fused_here.push(name);
                continue;
            }
            self.emit_stmt(out, s).map_err(|e| with_position(e, s.line, s.col))?;
        }
        if let Some(tail) = &b.tail {
            out.push_str("    ");
            // Un literal de `Map` como valor de retorno de la FUNCIÓN toma su tipo del retorno
            // declarado (su clave puede necesitarlo: `[Option.None: 1]`).
            let fn_tail = std::ptr::eq(b, self.fn_body) && matches!(tail.kind, ExprKind::MapLit(_));
            match self.current_ret.clone().filter(|_| fn_tail) {
                Some(ret) => self.emit_typed(out, tail, &ret),
                None => self.emit_expr(out, tail),
            }
            .map_err(|e| with_position(e, tail.line, tail.col))?;
            out.push('\n');
        }
        for name in fused_here {
            self.fused_splits.remove(&name);
            self.split_for_fused.remove(&name);
        }
        self.scopes.pop();
        out.push('}');
        Ok(())
    }

    /// N-D4c: si `e` es la variable de un `let f = split(…)` fusionado con su `for`, sus temporales.
    /// PERFORMANCE §39 (wordcount 38,9 → 22,7 ms medido a mano): ¿puede la variable de un `for w in
    /// s.split(sep)` ser un trozo prestado del string, sin crear un `Rc<str>` por vuelta? Solo si
    /// TODAS sus apariciones en el cuerpo son la clave de un `m.add_to(w, d)` sobre un mapa de
    /// clave string, y nada puede volver a declarar el nombre ni capturarlo (sin closures, `match`,
    /// `for` anidados ni `let` homónimos). Estricto a propósito: cualquier otro uso pediría el
    /// `Rc<str>` y se queda en el camino de siempre.
    fn split_token_borrowed(&self, var: &str, body: &crate::ast::Block) -> bool {
        fn redeclares(var: &str, b: &crate::ast::Block) -> bool {
            b.statements.iter().any(|st| match &st.kind {
                StmtKind::Let { name, .. } => name == var,
                StmtKind::LetTuple { names, .. } => names.iter().any(|n| n.as_deref() == Some(var)),
                StmtKind::For { .. } => true,
                _ => false,
            })
        }
        if redeclares(var, body) {
            return false;
        }
        let (mut total, mut keys, mut bad) = (0usize, 0usize, false);
        super::analysis::visit_exprs_block(body, &mut |e: &Expr| match &e.kind {
            ExprKind::Ident(n) if n == var => total += 1,
            ExprKind::Func(_) | ExprKind::Match { .. } => bad = true,
            ExprKind::Block(b) => bad |= redeclares(var, b),
            ExprKind::If { then_branch, .. } => bad |= redeclares(var, then_branch),
            ExprKind::While { body, .. } => bad |= redeclares(var, body),
            ExprKind::Call { .. } => {
                if let Some(args) = self.as_builtin_call(e, "add_to")
                    && args.len() == 3
                    && matches!(&args[1].kind, ExprKind::Ident(n) if n == var)
                    && matches!(self.type_of(args[0]), Ok(Type::Map(k, _)) if matches!(*k, Type::String))
                {
                    let mut inner = std::collections::HashSet::new();
                    super::analysis::idents_of_expr(args[0], &mut inner);
                    super::analysis::idents_of_expr(args[2], &mut inner);
                    if inner.contains(var) { bad = true } else { keys += 1 }
                }
            }
            _ => {}
        });
        !bad && keys > 0 && total == keys
    }

    fn split_for_fused_of(&self, e: &Expr) -> Option<(String, String)> {
        match &e.kind {
            ExprKind::Ident(n) => self.split_for_fused.get(n).cloned(),
            _ => None,
        }
    }

    /// N-D4b: si `s` es `let f = <string>.split(sep);` y TODO uso posterior de `f` en el bloque es
    /// una lectura `f[entero literal ≥ 0]`, emite la extracción fusionada (una pasada del split que
    /// materializa solo los campos usados + la longitud) y registra `f` en `fused_splits` para que
    /// esas lecturas se emitan contra los temporales. Devuelve el nombre si fusionó.
    ///
    /// Fuera de banda (OOB): la lectura emite el MISMO pánico que el indexado de `Vec` ("index out
    /// of bounds: the len is L but the index is K"), con la longitud total real — el pánico ocurre
    /// en el punto de USO, como hoy (la extracción en sí nunca falla).
    fn try_fuse_split_let(
        &mut self,
        out: &mut String,
        s: &crate::ast::Stmt,
        rest: &[crate::ast::Stmt],
        tail: Option<&Expr>,
    ) -> Result<Option<String>, String> {
        let StmtKind::Let { name, value, mutable, .. } = &s.kind else { return Ok(None) };
        if *mutable {
            return Ok(None); // `var f = split(…)` podría reasignarse: fuera del recorte
        }
        let Some(sub) = self.as_builtin_call(value, "split") else { return Ok(None) };
        if sub.len() != 2 || !matches!(self.type_of(sub[0]), Ok(Type::String)) {
            return Ok(None);
        }
        // N-D4c (M433): el ÚNICO uso posterior es `for x in f { … }` (el cuerpo no menciona `f`, y nada
        // más en el bloque tampoco) → `f` no se materializa: el `let` deja `s` y `sep` en temporales y
        // el `for` itera el split directo (N-D4a). `var f` ya quedó fuera arriba (podría reasignarse).
        if split_consumed_only_by_for(name, rest, tail) {
            {
                let k = self.match_temp;
                self.match_temp += 1;
                let (src, sepv) = (format!("__rt_spsrc{k}"), format!("__rt_spsep{k}"));
                write!(out, "    let {src} = ").unwrap();
                self.emit_expr(out, sub[0])?;
                write!(out, "; let {sepv} = ").unwrap();
                self.emit_expr(out, sub[1])?;
                out.push_str(";\n");
                self.declare(name, Type::Array(Box::new(Type::String)));
                self.split_for_fused.insert(name.clone(), (src, sepv));
                return Ok(Some(name.clone()));
            }
        }
        let mut ks: Vec<i64> = Vec::new();
        for st in rest {
            if !split_uses_stmt(name, st, &mut ks) {
                return Ok(None);
            }
        }
        if tail.is_some_and(|t| !split_uses_expr(name, t, &mut ks)) {
            return Ok(None);
        }
        if ks.is_empty() {
            return Ok(None); // sin usos: nada que ganar (y hay que evaluar s/sep igualmente)
        }
        ks.sort_unstable();
        ks.dedup();

        let prefix = format!("__rt_sp{}", self.match_temp);
        self.match_temp += 1;
        // let (__rt_spN_len, __rt_spN_k…) = { una pasada del split, contando y extrayendo };
        write!(out, "let ({}_len", prefix).unwrap();
        for k in &ks {
            write!(out, ", {}_{}", prefix, k).unwrap();
        }
        out.push_str("): (i64");
        for _ in &ks {
            out.push_str(", Option<Rc<str>>");
        }
        out.push_str(") = { let __rt_sps = ");
        self.emit_expr(out, sub[0])?;
        out.push_str("; let __rt_spsep = ");
        self.emit_expr(out, sub[1])?;
        out.push_str("; let mut __rt_spl: i64 = 0;");
        for k in &ks {
            write!(out, " let mut __rt_spv{}: Option<Rc<str>> = None;", k).unwrap();
        }
        out.push_str(" for __rt_spt in __rt_sps.split(&*__rt_spsep) { match __rt_spl { ");
        for k in &ks {
            write!(out, "{} => __rt_spv{} = Some(Rc::<str>::from(__rt_spt)), ", k, k).unwrap();
        }
        out.push_str("_ => {} } __rt_spl += 1; } (__rt_spl");
        for k in &ks {
            write!(out, ", __rt_spv{}", k).unwrap();
        }
        out.push_str(") };\n");

        // La variable existe para el CHECKER de tipos del emisor (type_of de `f[k]`), aunque en el
        // Rust emitido no haya ningún `f`: toda lectura va contra los temporales.
        self.declare(name, Type::Array(Box::new(Type::String)));
        self.fused_splits.insert(name.clone(), prefix);
        Ok(Some(name.clone()))
    }

    pub(super) fn emit_stmt(&mut self, out: &mut String, s: &Stmt) -> Result<(), String> {
        out.push_str("    ");
        match &s.kind {
            StmtKind::Let { name, ty, value, mutable } => {
                // Tipo de la variable: la anotación si está, si no se infiere del inicializador. Si hay
                // anotación, se EMITE (`let x: T = …`) para pinar la inferencia de Rust — necesario para
                // colecciones vacías (`[:]`/`[]`/`Map.new()`), cuyos K/V no se deducen del literal.
                let vty = match ty {
                    Some(t) => normalize_type(t),
                    None => self.type_of(value)?,
                };
                let ann = match ty {
                    Some(t) => Some(rust_ty(t, &self.enums, &self.tparams)?),
                    None => None,
                };
                // Var-celda (B1): capturada+mutada por una closure → `let n = Rc::new(RefCell::new(init))`
                // (el Rc es inmutable; la mutación va por el RefCell). Las lecturas/escrituras la desenvuelven.
                if *mutable && self.cells.contains(name) {
                    // §101 #15: la anotación se emite también en la celda (`Rc<RefCell<T>>`): sin ella
                    // una colección vacía capturada y no usada antes (`var m: Map<string, int> =
                    // Map.new()`) dejaba a rustc sin inferir K/V (E0282).
                    match &ann {
                        Some(a) => write!(out, "let {}: Rc<std::cell::RefCell<{a}>> = Rc::new(std::cell::RefCell::new(", mangle(name)).unwrap(),
                        None => write!(out, "let {} = Rc::new(std::cell::RefCell::new(", mangle(name)).unwrap(),
                    }
                    self.emit_typed(out, value, &vty)?;
                    out.push_str("));\n");
                    self.declare_cell(name, vty);
                    return Ok(());
                }
                out.push_str(if *mutable { "let mut " } else { "let " });
                out.push_str(&mangle(name));
                if let Some(a) = ann {
                    write!(out, ": {}", a).unwrap();
                }
                out.push_str(" = ");
                self.emit_typed(out, value, &vty)?; // pina el tipo sized de un literal (`u8`/`u32`/`u64`)
                out.push_str(";\n");
                self.declare(name, vty.clone());
                if !*mutable {
                    self.note_fn_let(name, value, &vty);
                }
            }
            // Desestructuración de tupla: `let (a, b) = e;` → `let (a, b) = e;` (`_` descarta; `var`→mut).
            StmtKind::LetTuple { names, value, mutable } => {
                let elems = match self.type_of(value)? {
                    Type::Tuple(ts) => ts,
                    other => return Err(format!("tuple let over {:?} is not supported", other)),
                };
                out.push_str("let (");
                for (i, nm) in names.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    match nm {
                        Some(n) => {
                            if *mutable {
                                out.push_str("mut ");
                            }
                            out.push_str(&mangle(n));
                        }
                        None => out.push('_'),
                    }
                }
                out.push_str(") = ");
                self.emit_expr(out, value)?;
                out.push_str(";\n");
                for (nm, et) in names.iter().zip(&elems) {
                    if let Some(n) = nm {
                        self.declare(n, et.clone());
                    }
                }
            }
            StmtKind::Assign { target, value } => {
                // El TARGET es un lvalue: NO se clona (a diferencia de una lectura). Para `a[i]`/`p.x` el
                // RHS se evalúa a un temporal ANTES del `borrow_mut()` del target: si el RHS lee el MISMO
                // objeto (`p.x = p.x + 1`), evita el doble borrow del RefCell (leer + mutar a la vez).
                match &target.kind {
                    ExprKind::Ident(name) => {
                        let tty = self.type_of(target)?;
                        if self.is_cell(name) {
                            // Var-celda (B1): `n = e` → `*n.borrow_mut() = e`. El RHS va a un temp ANTES del
                            // borrow_mut: si lee la MISMA celda (`n = n + 1`), evita el doble borrow.
                            out.push_str("{ let __rt_v = ");
                            self.emit_typed(out, value, &tty)?;
                            write!(out, "; *{}.borrow_mut() = __rt_v; }}\n", mangle(name)).unwrap();
                        } else {
                            out.push_str(&mangle(name));
                            out.push_str(" = ");
                            self.emit_typed(out, value, &tty)?; // sized: pina el tipo del literal en el RHS
                            out.push_str(";\n");
                        }
                    }
                    ExprKind::Index { array, index } => {
                        // Orden de la VM (compiler.rs: SetIndex consume arreglo, índice, valor en ese
                        // orden): izquierda→derecha. Los TRES van a temporales ANTES del borrow_mut: el
                        // índice o el valor pueden leer el MISMO arreglo (`a[a.len()-1] = a[0]`) →
                        // izarlos evita el doble borrow del RefCell (leer + mutar a la vez = panic).
                        // Dentro de un bucle izado el arreglo ya está prestado (`borrow_mut`): se
                        // escribe por su guarda. Índice y valor, a temporales antes, como siempre.
                        // IDEAS §123: la posición del indexado, para el error fuera de rango (como la VM).
                        let at = crate::transpile::position_label(target.line, target.col);
                        if let Some(guard) = self.hoisted_guard(array) {
                            out.push_str("{ let __rt_idx = ");
                            self.emit_expr(out, index)?;
                            out.push_str("; let __rt_rhs = ");
                            self.emit_expr(out, value)?;
                            writeln!(out, "; let __rt_k = __ray_idx(__rt_idx, {guard}.len(), {at:?}); {guard}[__rt_k] = __rt_rhs; }}").unwrap();
                            return Ok(());
                        }
                        out.push_str("{ let __rt_arr = ");
                        self.emit_expr(out, array)?;
                        out.push_str("; let __rt_idx = ");
                        self.emit_expr(out, index)?;
                        out.push_str("; let __rt_rhs = ");
                        self.emit_expr(out, value)?;
                        writeln!(out, "; let mut __rt_b = __rt_arr.borrow_mut(); let __rt_k = __ray_idx(__rt_idx, __rt_b.len(), {at:?}); __rt_b[__rt_k] = __rt_rhs; }}").unwrap();
                    }
                    ExprKind::Field { object, name } => {
                        // Orden de la VM (SetField consume objeto, valor): objeto ANTES que el valor.
                        // Ambos a temporales antes del borrow_mut (el RHS puede leer el mismo campo,
                        // `p.x = p.x + 1`) → evita el doble borrow.
                        // Objeto = variable local (no celda) y un valor sin bloques dentro (nada que
                        // pueda reasignar esa variable entre medias): leerla no tiene efectos, así que
                        // se presta directamente, sin clonar el `Rc` (un sube-y-baja del contador por
                        // cada campo escrito).
                        // PERFORMANCE §37: el struct ya está prestado para todo el cuerpo del bucle.
                        if let ExprKind::Ident(obj) = &object.kind
                            && self.struct_guard.as_deref() == Some(obj.as_str())
                        {
                            out.push_str("{ let __rt_rhs = ");
                            self.emit_expr(out, value)?;
                            write!(out, "; __rt_sg.{} = __rt_rhs; }}\n", mangle(name)).unwrap();
                            return Ok(());
                        }
                        if let ExprKind::Ident(obj) = &object.kind
                            && !self.is_cell(obj)
                            && matches!(self.lookup(obj), Some(Type::Struct(..)))
                            && !has_inline_block(value)
                        {
                            out.push_str("{ let __rt_rhs = ");
                            self.emit_expr(out, value)?;
                            write!(out, "; {}.borrow_mut().{} = __rt_rhs; }}\n", mangle(obj), mangle(name)).unwrap();
                            return Ok(());
                        }
                        out.push_str("{ let __rt_obj = ");
                        self.emit_expr(out, object)?;
                        out.push_str("; let __rt_rhs = ");
                        self.emit_expr(out, value)?;
                        write!(out, "; __rt_obj.borrow_mut().{} = __rt_rhs; }}\n", mangle(name)).unwrap();
                    }
                    _ => return Err("unsupported lvalue".into()),
                }
            }
            // M191: los bucles se emiten como `while`/`for`/`loop` de Rust sin closures por medio,
            // así que `break`/`continue` van tal cual al bucle más interno.
            StmtKind::Break { label: None } => out.push_str("break;\n"),
            StmtKind::Continue { label: None } => out.push_str("continue;\n"),
            StmtKind::Break { label: Some(l) } => writeln!(out, "break 'ray_{};", l).unwrap(),
            StmtKind::Continue { label: Some(l) } => writeln!(out, "continue 'ray_{};", l).unwrap(),
            StmtKind::Return { value } => {
                out.push_str("return");
                if let Some(v) = value {
                    out.push(' ');
                    match self.current_ret.clone() {
                        Some(rt) => self.emit_typed(out, v, &rt)?,
                        None => self.emit_expr(out, v)?,
                    }
                }
                out.push_str(";\n");
            }
            StmtKind::Expr(e) => {
                self.emit_expr(out, e)?;
                out.push_str(";\n");
            }
            StmtKind::For { pat, iter, body, label } => {
                // M308: la etiqueta del bucle va delante del `loop`/`for`/`while` de Rust que lo
                // implementa (`'ray_outer: for …`); `break outer` → `break 'ray_outer`.
                let lbl = label.as_ref().map(|l| format!("'ray_{}: ", l)).unwrap_or_default();
                // `for (a, b) in <iterador que entrega tuplas>` (M40.2: `enumerate`/`zip`): el `next(it)`
                // devuelve `Option<(A, B)>` → se destructura en el `match Some((a, b))`. Mismo `loop` que el
                // caso simple pero ligando dos nombres.
                if let (ForPat::Tuple(names), ForIter::Iter { expr, next_fn }) = (pat, iter) {
                    let sig = self
                        .funcs
                        .get(next_fn)
                        .ok_or_else(|| format!("iterator without a next method '{}'", next_fn))?;
                    let it_ty = self.type_of(expr)?;
                    let mut subst = HashMap::new();
                    if let Some(p0) = sig.params.first() {
                        unify(p0, &it_ty, &sig.tparams, &mut subst);
                    }
                    let elems = match subst_type(&normalize_type(&sig.ret), &subst) {
                        Type::Enum(n, args) if n == "Option" && args.len() == 1 => match &args[0] {
                            Type::Tuple(ts) if ts.len() == names.len() => ts.clone(),
                            other => return Err(format!("tuple for over a next that yields {:?}", other)),
                        },
                        other => return Err(format!("next of '{}' does not yield Option<tuple> ({:?})", next_fn, other)),
                    };
                    let binder = |n: &Option<String>| n.clone().map(|x| mangle(&x)).unwrap_or_else(|| "_".into());
                    let binders: Vec<String> = names.iter().map(binder).collect();
                    out.push_str("{ let __rt_it = ");
                    self.emit_expr(out, expr)?;
                    write!(out, "; {}loop {{ match {}(__rt_it.clone()) {{ Some((", lbl, mangle(next_fn)).unwrap();
                    out.push_str(&binders.join(", "));
                    out.push_str(")) => ");
                    self.scopes.push(HashMap::new());
                    for (n, t) in names.iter().zip(&elems) {
                        if let Some(nm) = n { self.declare(nm, t.clone()); }
                    }
                    self.emit_block(out, body)?;
                    self.scopes.pop();
                    out.push_str(", None => break, } } }\n");
                    return Ok(());
                }
                // `for (k, v) in <Map>`: itera pares ordenados por clave (helper `__ray_pairs`).
                if let ForPat::Tuple(names) = pat {
                    let expr = match iter {
                        ForIter::In(e) => e,
                        _ => return Err("tuple for is only supported over a Map".into()),
                    };
                    let (kt, vt) = match self.type_of(expr)? {
                        Type::Map(k, v) => ((*k).clone(), (*v).clone()),
                        other => return Err(format!("for (k, v) over {:?} is not supported", other)),
                    };
                    let binder = |n: &Option<String>| n.clone().map(|x| mangle(&x)).unwrap_or_else(|| "_".into());
                    let (kn, vn) = (binder(&names[0]), binder(&names[1]));
                    write!(out, "{}for ({}, {}) in ", lbl, kn, vn).unwrap();
                    self.emit_map_listing(out, expr, "__ray_pairs", "__ray_pairs_of")?;
                    out.push(' ');
                    self.scopes.push(HashMap::new());
                    if let Some(n) = &names[0] {
                        self.declare(n, kt);
                    }
                    if let Some(n) = &names[1] {
                        self.declare(n, vt);
                    }
                    self.emit_block(out, body)?;
                    self.scopes.pop();
                    out.push('\n');
                    return Ok(());
                }
                // M269 (ray-sublime §98): el nombre se EMITE siempre por `mangle` — `for where in …` es un
                // identificador legal de raylang y palabra reservada de Rust (el uso ya salía `r#where`;
                // la declaración del for no, y el Rust generado no compilaba).
                let var = match pat {
                    ForPat::Single(n) => n.clone(),
                    ForPat::Tuple(_) => unreachable!("tupla ya manejada arriba"),
                };
                match iter {
                    ForIter::Range { start, end } => {
                        // N6b: si el cuerpo es puro-escalar, se IZAN los `borrow()` de los arreglos
                        // que indexa fuera del loop → el cuerpo queda en aritmética pura (vectoriza).
                        // Los extremos del rango se evalúan a temporales ANTES de crear los guards
                        // (si mutaran un arreglo, sería antes de tomar el préstamo, no durante).
                        // Dentro de un bucle ya izado no se vuelve a izar (sus préstamos siguen vivos).
                        let hoist = if self.hoisted_borrows.is_empty() {
                            self.scopes.push(HashMap::new());
                            self.declare(&var, Type::Int);
                            let h = self.hoistable_arrays(Some(&var), None, body);
                            self.scopes.pop();
                            h
                        } else {
                            None
                        };
                        // M388 (rayplay #156): los extremos se evalúan a temporales ANTES del `for`
                        // (y antes de los préstamos izados): en Rust los temporales de la expresión
                        // del iterador viven hasta el final del bucle, y `for i in 0..s.borrow().len()`
                        // retenía el `borrow()` de `s` durante todo el cuerpo.
                        out.push_str("{ let __rt_lo: i64 = ");
                        self.emit_expr(out, start)?;
                        out.push_str("; let __rt_hi: i64 = ");
                        self.emit_expr(out, end)?;
                        out.push_str("; ");
                        let guarded = match &hoist {
                            Some(arrays) => {
                                let g = self.open_hoisted(out, arrays)?;
                                write!(out, "    {}for {} in __rt_lo..__rt_hi ", lbl, mangle(&var)).unwrap();
                                self.scopes.push(HashMap::new());
                                self.declare(&var, Type::Int);
                                self.emit_block(out, body)?;
                                self.scopes.pop();
                                self.close_hoisted(arrays);
                                out.push_str("}\n");
                                g
                            }
                            None => true,
                        };
                        if guarded {
                            if hoist.is_some() {
                                out.push_str(" else { ");
                            }
                            write!(out, "{}for {} in __rt_lo..__rt_hi ", lbl, mangle(&var)).unwrap();
                            self.scopes.push(HashMap::new());
                            self.declare(&var, Type::Int);
                            self.emit_block(out, body)?;
                            self.scopes.pop();
                            if hoist.is_some() {
                                out.push_str(" }");
                            }
                        }
                        out.push_str("}\n");
                    }
                    // `for x in <arreglo>` → itera una copia del Vec (los elementos son Rc → bump barato)
                    // para NO retener el borrow durante el cuerpo (que podría mutar el arreglo).
                    // `for c in <string>` → `.chars()` (char por char).
                    ForIter::In(expr) => {
                        // El modo de iteración lo decide el tipo del CONTENEDOR, no el del
                        // elemento: `for c in s` (string) itera `.chars()`, pero `for c in
                        // s.chars()` ya es un `[char]` y va por la vía de arreglo.
                        let (is_string, ety) = match self.type_of(expr)? {
                            Type::Array(t) => (false, (*t).clone()),
                            Type::String => (true, Type::Char),
                            other => return Err(format!("for over {:?} is not supported", other)),
                        };
                        if is_string {
                            write!(out, "{}for {} in ", lbl, mangle(&var)).unwrap();
                            self.emit_expr(out, expr)?;
                            out.push_str(".chars() ");
                            self.scopes.push(HashMap::new());
                            self.declare(&var, ety);
                            self.emit_block(out, body)?;
                            self.scopes.pop();
                        } else if let Some(sub) = self.as_builtin_call(expr, "chars").filter(|sub| sub.len() == 1 && matches!(self.type_of(sub[0]), Ok(Type::String))) {
                            // PERFORMANCE §38: `for c in s.chars()` itera los caracteres DIRECTO,
                            // sin materializar el `[char]` (un `Vec<char>` en un `Rc<RefCell>` por
                            // bucle, y un préstamo por elemento). El arreglo era un temporal fresco
                            // que nadie más ve, así que es lo mismo: los caracteres del string tal
                            // como estaba al entrar (se liga a un temporal antes del bucle).
                            out.push_str("{ let __rt_cs = ");
                            self.emit_expr(out, sub[0])?;
                            write!(out, "; {}for {} in __rt_cs.chars() ", lbl, mangle(&var)).unwrap();
                            self.scopes.push(HashMap::new());
                            self.declare(&var, Type::Char);
                            self.emit_block(out, body)?;
                            self.scopes.pop();
                            out.push_str(" }");
                        } else if let Some((src, sepv)) = self.split_for_fused_of(expr) {
                            // N-D4c (M433): `for w in f` con `f = s.split(sep)` fusionado por el `let`:
                            // mismo bucle que N-D4a sobre los temporales que dejó el `let`.
                            write!(out, "{{ {}for __rt_spw in {}.split(&*{}) {{ let ", lbl, src, sepv).unwrap();
                            out.push_str(&mangle(&var));
                            let sliced = self.split_token_borrowed(&var, body);
                            out.push_str(if sliced { ": &str = __rt_spw; " } else { " = Rc::<str>::from(__rt_spw); " });
                            self.scopes.push(HashMap::new());
                            self.declare(&var, Type::String);
                            if sliced { self.str_slices.insert(var.clone()); }
                            let r = self.emit_block(out, body);
                            self.str_slices.remove(&var);
                            r?;
                            self.scopes.pop();
                            out.push_str(" } }");
                        } else if let Some(sub) = self.as_builtin_call(expr, "split") {
                            // N-D4a: `for w in s.split(sep)` itera el iterador de split DIRECTO, sin
                            // materializar el `Vec<Rc<str>>` intermedio (el resultado es un temporal
                            // fresco: nadie puede mutarlo, la equivalencia con SN2 es exacta —
                            // mismos tokens, mismo orden, `""` → un token vacío en ambos).
                            let (s, sep) = (sub[0], sub[1]);
                            out.push_str("{ let __rt_sps = ");
                            self.emit_expr(out, s)?;
                            out.push_str("; let __rt_spsep = ");
                            self.emit_expr(out, sep)?;
                            write!(out, "; {}for __rt_spw in __rt_sps.split(&*__rt_spsep) {{ let ", lbl).unwrap();
                            out.push_str(&mangle(&var));
                            let sliced = self.split_token_borrowed(&var, body);
                            out.push_str(if sliced { ": &str = __rt_spw; " } else { " = Rc::<str>::from(__rt_spw); " });
                            self.scopes.push(HashMap::new());
                            self.declare(&var, Type::String);
                            if sliced { self.str_slices.insert(var.clone()); }
                            let r = self.emit_block(out, body);
                            self.str_slices.remove(&var);
                            r?;
                            self.scopes.pop();
                            out.push_str(" } }");
                        } else {
                            // SN2 (bench sortnums): iterar POR ÍNDICE sobre el arreglo VIVO (longitud
                            // tomada al entrar), sin clonar el Vec entero (antes: `.borrow().clone()`
                            // — +8 MB en un arreglo de 1M). Es además la semántica de la VM
                            // (`emit_counted_loop`: len al entrar, elementos leídos del array vivo).
                            // El borrow por elemento se suelta antes del cuerpo (que puede mutar);
                            // el incremento va ANTES del cuerpo → `continue` avanza correctamente.
                            // PERFORMANCE §37: si el cuerpo solo toca los campos de este elemento
                            // (y escalares), no puede mutar el arreglo ni llegar al struct por otro
                            // camino: el arreglo se presta para todo el bucle y cada struct UNA vez
                            // para todo el cuerpo, en vez de clonar el `Rc` del elemento y pedir un
                            // préstamo por cada lectura o escritura de campo.
                            let guard = if self.struct_guard.is_none() && matches!(normalize_type(&ety), Type::Struct(..)) {
                                struct_guard_mode(&var, body)
                            } else {
                                None
                            };
                            self.scopes.push(HashMap::new());
                            self.declare(&var, ety);
                            let guard = guard.filter(|_| !self.is_cell(&var));
                            out.push_str("{ let __rt_it = ");
                            self.emit_expr(out, expr)?;
                            match guard {
                                Some(writes) => {
                                    let (kw, borrow) = if writes { ("mut ", "borrow_mut") } else { ("", "borrow") };
                                    write!(
                                        out,
                                        ".clone(); let __rt_ab = __rt_it.borrow(); let __rt_n = __rt_ab.len(); let mut __rt_i = 0usize; {}while __rt_i < __rt_n {{ let {kw}__rt_sg = __rt_ab[__rt_i].{borrow}(); __rt_i += 1; ",
                                        lbl
                                    )
                                    .unwrap();
                                    self.struct_guard = Some(var.clone());
                                    let r = self.emit_block(out, body);
                                    self.struct_guard = None;
                                    r?;
                                }
                                None => {
                                    write!(out, ".clone(); let __rt_n = __rt_it.borrow().len(); let mut __rt_i = 0usize; {}while __rt_i < __rt_n {{ let ", lbl).unwrap();
                                    out.push_str(&mangle(&var));
                                    out.push_str(" = __rt_it.borrow()[__rt_i].clone(); __rt_i += 1; ");
                                    self.emit_block(out, body)?;
                                }
                            }
                            self.scopes.pop();
                            out.push_str(" } }");
                        }
                        out.push('\n');
                    }
                    // `for x in <it>` sobre un Iterator<T> de usuario (M40.2): el checker guarda el método
                    // `next(self) -> Option<T>` manglado. Se baja a un `loop`: llamar `next(it)` hasta `None`,
                    // ligando cada `Some(x)`. El iterador se liga a `__rt_it` UNA vez; `next` recibe un clon del
                    // Rc → su estado (campos mutados por referencia) persiste entre iteraciones.
                    ForIter::Iter { expr, next_fn } => {
                        // T del elemento = el `T` de `Option<T>` de la firma de `next`, tras unificar el tipo
                        // real del iterador con su `self` (para adaptadores genéricos como `ArrayIter<int>`).
                        let sig = self
                            .funcs
                            .get(next_fn)
                            .ok_or_else(|| format!("iterator without a next method '{}'", next_fn))?;
                        let it_ty = self.type_of(expr)?;
                        let mut subst = HashMap::new();
                        if let Some(p0) = sig.params.first() {
                            unify(p0, &it_ty, &sig.tparams, &mut subst);
                        }
                        let elem = match subst_type(&normalize_type(&sig.ret), &subst) {
                            Type::Enum(n, args) if n == "Option" && args.len() == 1 => args[0].clone(),
                            other => return Err(format!("next of '{}' does not return Option<T> ({:?})", next_fn, other)),
                        };
                        out.push_str("{ let __rt_it = ");
                        self.emit_expr(out, expr)?;
                        write!(out, "; {}loop {{ match {}(__rt_it.clone()) {{ Some(", lbl, mangle(next_fn)).unwrap();
                        out.push_str(&mangle(&var));
                        out.push_str(") => ");
                        self.scopes.push(HashMap::new());
                        self.declare(&var, elem);
                        self.emit_block(out, body)?;
                        self.scopes.pop();
                        out.push_str(", None => break, } } }\n");
                    }
                }
            }
        }
        Ok(())
    }

    /// Emite `e` sabiendo el tipo ESPERADO. Solo cambia algo para enteros con tamaño (`u8`/`u32`/`u64`):
    /// Rust no coacciona `i64`→`u8`, así que un literal entero se emite con su sufijo (`200u8`), un arreglo
    /// propaga el tipo de elemento, y cualquier otra expr cuyo tipo real no case con el sized esperado se
    /// castea `(e) as uW`. La aritmética entre valores sized ya es del tipo correcto (`type_of` lo propaga),
    /// así que NO se castea de más. Para tipos no-sized delega en `emit_expr`.
    pub(super) fn emit_typed(&mut self, out: &mut String, e: &Expr, expected: &Type) -> Result<(), String> {
        let exp = normalize_type(expected);
        match (&e.kind, &exp) {
            // M192: un literal amplio llega como sus 64 bits en i64 → se imprime como u64.
            (ExprKind::Int(n, _), Type::UInt(w)) => write!(out, "{}u{}", *n as u64, w).unwrap(),
            (ExprKind::ArrayLit(elems), Type::Array(et)) => {
                // Mismo izado que el ArrayLit de emit_expr (clase RefCell-en-args, IDEAS §64),
                // preservando la emisión tipada de cada elemento. M396 (rayplay #164): los literales
                // puros no se izan (3000 `let` en un bloque tumbaban a rustc con SIGBUS).
                let hoist = needs_hoist(elems);
                if hoist {
                    out.push_str("{ ");
                    for (i, el) in elems.iter().enumerate().filter(|(_, el)| !is_pure_literal(el)) {
                        write!(out, "let __rt_a{} = ", i).unwrap();
                        self.emit_typed(out, el, et)?;
                        out.push_str("; ");
                    }
                }
                out.push_str("Rc::new(std::cell::RefCell::new(");
                if elems.is_empty() {
                    out.push_str("Vec::new()");
                } else {
                    out.push_str("vec![");
                    for (i, el) in elems.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        if hoist && !is_pure_literal(el) {
                            write!(out, "__rt_a{}", i).unwrap();
                        } else {
                            self.emit_typed(out, el, et)?;
                        }
                    }
                    out.push(']');
                }
                out.push_str("))");
                if hoist {
                    out.push_str(" }");
                }
            }
            (_, Type::UInt(w)) => {
                if self.type_of(e)? == exp {
                    self.emit_expr(out, e)?; // ya es del tipo sized (var/cast/aritmética entre sized)
                } else {
                    out.push('(');
                    self.emit_expr(out, e)?;
                    write!(out, ") as u{}", w).unwrap(); // p. ej. un producto de literales i64 → uW
                }
            }
            _ => {
                // M313: la expresión conoce su tipo esperado (turbofish de llamadas genéricas).
                let prev = self.expected_ty.replace(exp.clone());
                let r = self.emit_expr(out, e);
                self.expected_ty = prev;
                r?
            }
        }
        Ok(())
    }

    /// Emite un literal de función. `boxed` = envuelto en `Rc::new(...)` (la repr ordinaria de un
    /// valor-función); `false` (H21-N5c) = el closure PELADO, para un argumento a un param MARCADO
    /// (genérico `__F: Fn + Send + ...`) — si sus capturas no son Send, rustc lo rechaza (honesto).
    /// rayffi #213: `parse_int` (y demás funciones del prelude interceptadas) como valor — el mismo
    /// closure que el checker sintetiza para un builtin (M315): `fn($bv0: T) -> R { name($bv0) }`.
    fn emit_prelude_value(&mut self, out: &mut String, name: &str, params: Vec<crate::ast::Param>, ret: Type, line: usize, col: usize) -> Result<(), String> {
        let at = |kind: ExprKind| Expr { kind, line, col };
        let fparams: Vec<crate::ast::Param> = params
            .iter()
            .enumerate()
            .map(|(i, p)| crate::ast::Param { name: format!("__bv{i}"), ty: p.ty.clone(), line, col })
            .collect();
        let args: Vec<Expr> = fparams.iter().map(|p| at(ExprKind::Ident(p.name.clone()))).collect();
        let call = at(ExprKind::Call { callee: Box::new(at(ExprKind::Ident(name.to_string()))), args });
        let body = crate::ast::Block { statements: vec![], tail: Some(Box::new(call)), line, col, end_line: line };
        let fnexpr = crate::ast::FnExpr { id: usize::MAX, params: fparams, return_type: ret, body, line, col };
        self.emit_func_literal(out, &fnexpr, true)
    }

    pub(super) fn emit_func_literal(&mut self, out: &mut String, fnexpr: &crate::ast::FnExpr, boxed: bool) -> Result<(), String> {
        // Celdas que ESTA closure captura (var-celda en ámbito referenciadas en su cuerpo): se
        // PRE-CLONAN antes del `move` (`{ let c = c.clone(); Rc::new(move || …) }`), para que el
        // ámbito exterior pueda seguir usándolas y la mutación se comparta (M4).
        let mut refd = std::collections::HashSet::new();
        idents_of_block(&fnexpr.body, &mut refd);
        // ray-sublime #584: si el cuerpo lanza fibras, una clausura local de FUERA que use puede
        // reconstruirse dentro de ellas, y entonces lo que ESA captura también se usa aquí.
        if ["spawn", "spawn_local", "spawn_isolated"].iter().any(|s| refd.contains(*s)) {
            let mut pending: Vec<String> = refd.iter().cloned().collect();
            while let Some(n) = pending.pop() {
                if let Some(def) = self.rebuildable_fn(&n) {
                    for (f, _) in def.free {
                        if refd.insert(f.clone()) {
                            pending.push(f);
                        }
                    }
                }
            }
        }
        // M356 (raylb L12): `cells` va por NOMBRE en toda la función. Un parámetro de la closure
        // que se llame como una `var` declarada MÁS ABAJO (otro ámbito) no es una captura — el
        // parámetro la sombrea, y la celda ni siquiera existe aún (`let i = i.clone();` → E0425).
        let own_params: std::collections::HashSet<&str> = fnexpr.params.iter().map(|p| p.name.as_str()).collect();
        let mut captured: Vec<String> = self
            .cells
            .iter()
            .filter(|c| refd.contains(*c) && self.is_cell(c) && !own_params.contains(c.as_str()) && self.lookup(c).is_some())
            .cloned()
            .collect();
        // Toda captura de HEAP (no solo las celdas) se PRE-CLONA antes del `move`: dos closures
        // hermanos que capturan la misma local no-Copy (p. ej. los dos de `cors(origin)`) movían
        // la primera y el segundo veía E0382. Clonar un Rc comparte el valor inmutable — misma
        // semántica que el move (las capturas mutables ya son celdas).
        if boxed {
            let pnames: std::collections::HashSet<&str> =
                fnexpr.params.iter().map(|p| p.name.as_str()).collect();
            let mut extra: Vec<String> = refd
                .iter()
                .filter(|n| !pnames.contains(n.as_str()) && !captured.contains(n))
                .filter(|n| {
                    self.lookup(n).is_some_and(|ty| {
                        !matches!(
                            normalize_type(ty),
                            Type::Int | Type::Float | Type::Bool | Type::Char | Type::UInt(_) | Type::Unit
                        )
                    })
                })
                .cloned()
                .collect();
            extra.sort();
            captured.extend(extra);
        }
        // H21-N5c: una closure NO-boxed va a un param marcado (genérico Send) → cruzará hilos. Sus
        // capturas de heap se convierten a __RaySend FUERA y se reconstruyen DENTRO en cada llamada
        // (`.clone()` del árbol: la closure es Fn, no FnOnce) — deep copy, semántica M38. Los
        // canales/Tasks y los params fn marcados se pre-clonan (son Send de por sí).
        let mut send_caps: Vec<(String, Type, bool)> = Vec::new();
        let mut rebuilds: Vec<(String, FnLet)> = Vec::new();
        if !boxed {
            let (caps, clones, rebuilt) = self.spawn_captures(&fnexpr.body)?;
            send_caps = caps;
            rebuilds = rebuilt;
            // Lo que nombran las clausuras a reconstruir también se usa dentro.
            for (_, def) in &rebuilds {
                refd.extend(def.free.iter().map(|(f, _)| f.clone()));
            }
            out.push_str("{ ");
            for n in self.in_scope_channels() {
                if refd.contains(&n) {
                    write!(out, "let {n} = {n}.clone(); ", n = mangle(&n)).unwrap();
                }
            }
            for n in &clones {
                write!(out, "let {n} = {n}.clone(); ", n = mangle(n)).unwrap();
            }
            for (i, (name, ty, is_cell)) in send_caps.iter().enumerate() {
                let src = if *is_cell {
                    format!("{}.borrow().clone()", mangle(name))
                } else {
                    format!("{}.clone()", mangle(name))
                };
                let conv = self.to_send_expr(ty, &src)?;
                write!(out, "let __snd_{i} = {conv}; ").unwrap();
            }
        }
        let wrap = !captured.is_empty();
        if wrap {
            out.push_str("{ ");
            for c in &captured {
                write!(out, "let {} = {}.clone(); ", mangle(c), mangle(c)).unwrap();
            }
        }
        // El tipo `dyn` cerrado de la closure, si hay que unificarla con otra rama (ver
        // `cast_fn_literals`); dentro de su cuerpo vuelve a ser falso.
        let cast = if boxed && std::mem::take(&mut self.cast_fn_literals) {
            let fty = Type::Fn(fnexpr.params.iter().map(|p| p.ty.clone()).collect(), Box::new(fnexpr.return_type.clone()));
            rust_ty(&fty, &self.enums, &self.tparams).ok()
        } else {
            None
        };
        if cast.is_some() {
            out.push('(');
        }
        if boxed {
            out.push_str("Rc::new(");
        }
        out.push_str("move |");
        for (i, p) in fnexpr.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            // el param de la closure se mangla (igual que su uso en el cuerpo vía `mangle`): puede
            // ser palabra reservada de Rust.
            write!(out, "{}: {}", mangle(&p.name), rust_ty(&p.ty, &self.enums, &self.tparams)?).unwrap();
        }
        // M295: mismo prólogo de profundidad que una función con nombre (la VM cuenta la closure
        // como un marco más).
        let closure_counts = self.depth_closures.contains(&fnexpr.id);
        write!(out, "| -> {} {{ {}", rust_ty(&fnexpr.return_type, &self.enums, &self.tparams)?, if closure_counts { "let _f = __ray_enter(); " } else { "" }).unwrap();
        // El guard `_f` de la closure es el suyo: el estado de cola del cuerpo exterior se repone al salir.
        let saved_depth = (self.depth_active, std::mem::take(&mut self.tail_sites));
        self.depth_active = closure_counts;
        if self.depth_active {
            self.tail_sites = super::analysis::tail_call_sites(&fnexpr.body);
        }
        self.scopes.push(HashMap::new());
        for p in &fnexpr.params {
            self.declare(&p.name, p.ty.clone());
        }
        let inner_block = !send_caps.is_empty() || !rebuilds.is_empty();
        if inner_block {
            out.push_str("{ ");
            for (i, (name, ty, is_cell)) in send_caps.iter().enumerate() {
                let conv = self.from_send_expr(ty, &format!("__snd_{i}.clone()"))?;
                if *is_cell {
                    write!(out, "let {} = Rc::new(std::cell::RefCell::new({conv})); ", mangle(name)).unwrap();
                } else {
                    write!(out, "let {} = {conv}; ", mangle(name)).unwrap();
                }
            }
            self.emit_fn_rebuilds(out, &rebuilds)?;
        }
        // Las celdas propias de esta closure (una var suya capturada por una closure aún más interna).
        let added = self.enter_cells(&fnexpr.body);
        self.emit_block(out, &fnexpr.body)?;
        self.exit_cells(added);
        self.scopes.pop();
        self.depth_active = saved_depth.0;
        self.tail_sites = saved_depth.1;
        if inner_block {
            out.push_str(" }");
        }
        out.push_str(" }"); // M295: cierra el bloque del prólogo de profundidad
        if boxed {
            out.push(')');
        }
        if let Some(ty) = cast {
            write!(out, " as {ty})").unwrap();
            self.cast_fn_literals = true; // sigue valiendo para las ramas hermanas
        }
        if wrap {
            out.push_str(" }");
        }
        if !boxed {
            out.push_str(" }");
        }
        Ok(())
    }

    pub(super) fn emit_expr(&mut self, out: &mut String, e: &Expr) -> Result<(), String> {
        match &e.kind {
            ExprKind::Int(n, _) => write!(out, "{}i64", n).unwrap(),
            ExprKind::Float(x) => {
                // `{:?}` de un f64 no finito da `inf`/`-inf`/`NaN` → `inff64` es Rust INVÁLIDO. Un literal
                // como `1e999` parsea a infinito: se emite la constante de Rust correspondiente.
                if x.is_nan() {
                    out.push_str("f64::NAN");
                } else if x.is_infinite() {
                    out.push_str(if *x < 0.0 { "f64::NEG_INFINITY" } else { "f64::INFINITY" });
                } else {
                    write!(out, "{:?}f64", x).unwrap();
                }
            }
            ExprKind::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            ExprKind::Char(c) => write!(out, "{:?}", c).unwrap(), // `{:?}` de char → literal Rust escapado
            ExprKind::Str(s) => {
                let i = match self.str_lit_index.get(s) {
                    Some(&i) => i,
                    None => {
                        let i = self.str_lits.len();
                        self.str_lits.push(s.clone());
                        self.str_lit_index.insert(s.clone(), i);
                        i
                    }
                };
                write!(out, "__ray_lit({i})").unwrap();
            }
            // Literal de bytes `b"..."` → Rc<[u8]> desde un Vec de octetos.
            ExprKind::Bytes(b) => {
                out.push_str("Rc::<[u8]>::from(vec![");
                for (i, byte) in b.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write!(out, "{}u8", byte).unwrap();
                }
                out.push_str("])");
            }
            // Conversión `expr as T` (M27.4): int↔float, char↔int. Rust `as` cubre los numéricos;
            // char→int pasa por u32; int→char usa char::from_u32.
            ExprKind::Cast { expr, ty } => {
                let target = normalize_type(ty);
                let src = self.type_of(expr)?;
                match (&src, &target) {
                    (Type::Char, Type::Int) => {
                        out.push('(');
                        self.emit_expr(out, expr)?;
                        out.push_str(" as u32 as i64)");
                    }
                    (Type::Int, Type::Char) => {
                        out.push_str("char::from_u32((");
                        self.emit_expr(out, expr)?;
                        out.push_str(") as u32).unwrap()");
                    }
                    (_, Type::Int) => {
                        out.push('(');
                        self.emit_expr(out, expr)?;
                        out.push_str(" as i64)");
                    }
                    (_, Type::Float) => {
                        out.push('(');
                        self.emit_expr(out, expr)?;
                        out.push_str(" as f64)");
                    }
                    // A entero con tamaño (`x as u32`): el `as` de Rust trunca/envuelve a N bits (mismo
                    // resultado que la VM). Cubre int→uN, uN→uM, char→uN.
                    (_, Type::UInt(w)) => {
                        out.push('(');
                        self.emit_expr(out, expr)?;
                        write!(out, " as u{})", w).unwrap();
                    }
                    _ => return Err(format!("cast {:?} -> {:?} is not supported", src, target)),
                }
            }
            ExprKind::Ident(name) if name == "std::math::PI" => out.push_str("std::f64::consts::PI"),
            ExprKind::Ident(name) if name == "std::math::E" => out.push_str("std::f64::consts::E"),
            ExprKind::Ident(name) => {
                if self.is_cell(name) {
                    // Var-celda (B1): leer = desenvolver la celda con un clon del valor (`n.borrow().clone()`).
                    // clone() vale para todo tipo (para int es copia); mantiene la semántica de "leer clona".
                    // El bloque cierra el guard al salir (M439, misma clase que el `Field` de abajo).
                    write!(out, "({{ {}.borrow().clone() }})", mangle(name)).unwrap();
                } else if let Some(ty) = self.lookup(name) {
                    // M309 (findings #60): un param fn MARCADO (genérico `__F: Fn + Send…`, H21-N5c)
                    // usado como VALOR (guardado en un mapa, devuelto, pasado a un param no marcado)
                    // necesita la coerción al `Rc<dyn Fn>` que espera el tipo raylang — sin ella
                    // rustc daba E0308 «expected Rc<dyn Fn(...)>, found type parameter __F1».
                    let marked_fn = (self.send_fn_params.contains(name) || self.dict_params.contains(name))
                        && matches!(normalize_type(ty), Type::Fn(..))
                        && rust_ty(ty, &self.enums, &self.tparams).is_ok();
                    if marked_fn {
                        let dyn_ty = rust_ty(ty, &self.enums, &self.tparams)?;
                        write!(out, "(Rc::new({}.clone()) as {})", mangle(name), dyn_ty).unwrap();
                        return Ok(());
                    }
                    // Un closure local usado como VALOR: su `let` lo deja con el tipo CONCRETO del
                    // closure (`Rc<{closure}>`, para que la llamada directa `f(x)` se despache
                    // estática), y la coerción a `Rc<dyn Fn>` solo es implícita en un argumento o
                    // un campo. Dentro de un array, una tupla, un `Some(…)` o las ramas de un
                    // `if`/`match` no la hay: `[f, g]` daba E0308 (dos closures = dos tipos). El
                    // cast explícito vale en todas las posiciones (y es la identidad si ya es dyn).
                    if matches!(normalize_type(ty), Type::Fn(..)) {
                        if let Ok(dyn_ty) = rust_ty(ty, &self.enums, &self.tparams) {
                            write!(out, "({}.clone() as {})", mangle(name), dyn_ty).unwrap();
                            return Ok(());
                        }
                    }
                    // Variable local: clonar al leer los valores de heap (Rc → bump barato); escalares Copy.
                    let heap = is_heap(ty);
                    out.push_str(&mangle(name));
                    if heap {
                        out.push_str(".clone()");
                    }
                } else if self.consts.contains_key(name) {
                    write!(out, "{}()", mangle(name)).unwrap(); // constante → llamada NAME()
                } else if let Some(sig) = self.funcs.get(name) {
                    // Función usada como VALOR → `Rc::new(fn) as Rc<dyn Fn(…) -> …>`. El cast al tipo
                    // dyn es explícito (M213b, ray-sublime): dos funciones distintas en las ramas de un
                    // `if`/`match` tienen tipos de ítem distintos en Rust y sin la coerción explícita
                    // rustc no encontraba un tipo común (E0308 "different fn items have unique types").
                    // Con parámetros de tipo (genérica) no hay tipo dyn cerrado: se deja la forma
                    // desnuda, que coerciona por el contexto como antes.
                    let fty = Type::Fn(sig.params.clone(), Box::new(sig.ret.clone()));
                    match if sig.tparams.is_empty() { rust_ty(&fty, &self.enums, &self.tparams).ok() } else { None } {
                        Some(dyn_ty) => write!(out, "(Rc::new({}) as {})", mangle(name), dyn_ty).unwrap(),
                        None => write!(out, "Rc::new({})", mangle(name)).unwrap(),
                    }
                } else if let Some((params, ret)) = self.prelude_values.get(name).cloned() {
                    // rayffi #213: función del prelude interceptada por `emit_call` usada como VALOR →
                    // closure que la llama (su definición no se emite).
                    self.emit_prelude_value(out, name, params, ret, e.line, e.col)?;
                } else {
                    out.push_str(&mangle(name));
                }
            }
            ExprKind::Unary { op, expr } => {
                // H6: `-x` sobre int es checked (`-i64::MIN` desborda), como la VM.
                if matches!(op, UnaryOp::Neg) && matches!(self.type_of(expr)?, Type::Int) {
                    out.push_str("__ray_neg(");
                    self.emit_expr(out, expr)?;
                    out.push(')');
                } else {
                    out.push('(');
                    out.push_str(match op { UnaryOp::Neg => "-", UnaryOp::Not => "!", UnaryOp::BitNot => "!" });
                    self.emit_expr(out, expr)?;
                    out.push(')');
                }
            }
            ExprKind::Binary { op, left, right } => {
                // El tipo del operando que decide la forma del `+`: el izquierdo, salvo que sea un
                // `[]` (M384, ray-elements #133: `[] + xs`), que lo toma del derecho. Para los demás
                // operadores no se consulta (los `?` de abajo solo corren en los brazos de `Add`).
                let add_ty = if matches!(op, BinaryOp::Add) {
                    Some(match &left.kind {
                        ExprKind::ArrayLit(v) if v.is_empty() => self.type_of(right)?,
                        _ => self.type_of(left)?,
                    })
                } else {
                    None
                };
                // `string + string` → concatenación. Se APLANA toda la cadena `a + b + c + …` en un solo
                // `format!` (una alocación, no una anidada por `+`), e inlinea `to_string(x)` como `{}`
                // sobre `x` (evita el Rc intermedio). Clave para que el nativo bata a la VM en strings.
                if matches!(add_ty, Some(Type::String)) {
                    let mut operands = Vec::new();
                    self.flatten_concat(e, &mut operands)?;
                    self.emit_concat(out, &operands)?;
                } else if matches!(add_ty, Some(Type::Bytes)) {
                    // bytes: `a + b` concatena los dos slices en un Rc<[u8]> nuevo (como `Value::Bytes` +).
                    out.push_str("Rc::<[u8]>::from([&*");
                    self.emit_expr(out, left)?;
                    out.push_str(", &*");
                    self.emit_expr(out, right)?;
                    out.push_str("].concat())");
                } else if matches!(add_ty, Some(Type::Array(_))) {
                    // arreglos (M11.7b): `a + b` es un arreglo NUEVO con los elementos (clonados) de ambos.
                    // Dos `.borrow()` compartidos coexisten (incl. `a + a`); el `clone()` libera el primero.
                    // Con un operando `[]` el resultado es una copia del otro: sin `extend` no queda
                    // ningún `Vec::new()` suelto que rustc no sepa tipar (`xs + []` daba E0283).
                    let is_empty = |e: &Expr| matches!(&e.kind, ExprKind::ArrayLit(v) if v.is_empty());
                    if is_empty(left) || is_empty(right) {
                        out.push_str("{ let __rt_v = ");
                        self.emit_expr(out, if is_empty(left) { right } else { left })?;
                        out.push_str(".borrow().clone(); Rc::new(std::cell::RefCell::new(__rt_v)) }");
                        return Ok(());
                    }
                    out.push_str("{ let mut __rt_v = ");
                    self.emit_expr(out, left)?;
                    out.push_str(".borrow().clone(); __rt_v.extend(");
                    self.emit_expr(out, right)?;
                    out.push_str(".borrow().iter().cloned()); Rc::new(std::cell::RefCell::new(__rt_v)) }");
                } else if let Some((other, lit)) = str_literal_comparison(op, left, right) {
                    // `s == "lit"` / `"lit" != s`: se compara el TEXTO, sin crear el string del literal.
                    out.push_str("(&*");
                    match &other.kind {
                        ExprKind::Ident(n) if !self.is_cell(n) && matches!(self.lookup(n), Some(Type::String)) => out.push_str(&mangle(n)),
                        _ => self.emit_expr(out, other)?,
                    }
                    write!(out, " {} {:?})", if matches!(op, BinaryOp::Eq) { "==" } else { "!=" }, lit).unwrap();
                } else if matches!(op, BinaryOp::Shl | BinaryOp::Shr)
                    && matches!(self.type_of(left)?, Type::UInt(_))
                {
                    // M192 (B2): desplazamiento de un sized con cuenta `int` o sized: envolvente
                    // (la cuenta se toma módulo el ancho, como la VM) y sin exigir el mismo tipo.
                    let m = if matches!(op, BinaryOp::Shl) { "wrapping_shl" } else { "wrapping_shr" };
                    out.push('(');
                    self.emit_expr(out, left)?;
                    write!(out, ").{}((", m).unwrap();
                    self.emit_expr(out, right)?;
                    out.push_str(") as u32)");
                } else if matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul)
                    && matches!(self.type_of(left)?, Type::UInt(_))
                {
                    // Enteros con tamaño: aritmética ENVOLVENTE explícita — Rust deniega en compilación el
                    // overflow constante (`200u8 + 100u8`), y `wrapping_*` garantiza mod 2^N como la VM.
                    let m = match op {
                        BinaryOp::Add => "wrapping_add",
                        BinaryOp::Sub => "wrapping_sub",
                        _ => "wrapping_mul",
                    };
                    out.push('(');
                    self.emit_expr(out, left)?;
                    write!(out, ").{}(", m).unwrap();
                    self.emit_expr(out, right)?;
                    out.push(')');
                } else if matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem)
                    && matches!(self.type_of(left)?, Type::Int)
                {
                    // H6: aritmética de `int` CHECKED como la VM (overflow → runtime error + exit 70,
                    // no wrapping silencioso; div/mod por cero con el texto de la VM). Los helpers
                    // `__ray_*` van inline; el coste medido en release es ~0.
                    let f = match op {
                        BinaryOp::Add => "__ray_add",
                        BinaryOp::Sub => "__ray_sub",
                        BinaryOp::Mul => "__ray_mul",
                        BinaryOp::Div => "__ray_div",
                        _ => "__ray_mod",
                    };
                    write!(out, "{}(", f).unwrap();
                    self.emit_expr(out, left)?;
                    out.push_str(", ");
                    self.emit_expr(out, right)?;
                    out.push(')');
                } else {
                    out.push('(');
                    self.emit_expr(out, left)?;
                    write!(out, " {} ", binop(*op)).unwrap();
                    self.emit_expr(out, right)?;
                    out.push(')');
                }
            }
            ExprKind::Call { callee, args } => {
                // M295: llamada en cola de un cuerpo con guard → se suelta el guard ANTES (el marco
                // no cuenta, como el TailCall de la VM, y Rust puede hacer la llamada como salto).
                // Las llamadas anidadas en ella (callee/args, que en una cadena UFCS comparten
                // posición) se emiten con el estado de cola apagado.
                if self.depth_active && self.tail_sites.contains(&(e.line, e.col)) {
                    self.depth_active = false;
                    out.push_str("{ std::mem::drop(_f); "); // M356 (raylb L9): calificado — una local `drop` lo tapaba
                    let r = self.emit_call(out, callee, args);
                    self.depth_active = true;
                    r?;
                    out.push_str(" }");
                } else {
                    self.emit_call(out, callee, args)?
                }
            }
            ExprKind::If { cond, then_branch, else_branch } => {
                out.push_str("if ");
                self.emit_expr(out, cond)?;
                out.push(' ');
                let prev = self.cast_fn_literals;
                self.cast_fn_literals = prev || else_branch.is_some() && yields_fn_literal(e);
                let mut r = self.emit_block(out, then_branch);
                if let (Ok(()), Some(eb)) = (&r, else_branch) {
                    out.push_str(" else ");
                    r = self.emit_expr(out, eb);
                }
                self.cast_fn_literals = prev; // también si una rama no se pudo emitir
                r?;
            }
            ExprKind::While { cond, body, label } => {
                // M308: etiqueta → `'ray_l: loop`/`'ray_l: while` (va en `head`, pegada al bucle).
                // M301 (IDEAS §97 #3): `while (true)` sin `break` DIVERGE para el checker (una
                // función `-> Result` puede terminar en él); en Rust solo `loop` tiene tipo `!`
                // (`while true` es `()` y no compila como cola de esa función).
                let is_loop = matches!(cond.kind, ExprKind::Bool(true));
                // Arco de rendimiento: un `while` de cuerpo puro-escalar iza los préstamos de los
                // arreglos que indexa (como el `for` de rango; ver `hoistable_arrays`).
                let hoist = if self.hoisted_borrows.is_empty() && !is_loop { self.hoistable_arrays(None, Some(cond), body) } else { None };
                let head = match label {
                    Some(l) => format!("'ray_{l}: "),
                    None => String::new(),
                };
                // Un bloque propio: las filas izadas se ligan con `let` antes de la guarda.
                if hoist.is_some() {
                    out.push_str("{ ");
                }
                let guarded = match &hoist {
                    Some(arrays) => {
                        let g = self.open_hoisted(out, arrays)?;
                        write!(out, "    {head}while ").unwrap();
                        self.emit_expr(out, cond)?;
                        out.push(' ');
                        self.emit_block(out, body)?;
                        self.close_hoisted(arrays);
                        out.push_str("\n}");
                        g
                    }
                    None => true,
                };
                if guarded {
                    if hoist.is_some() {
                        out.push_str(" else { ");
                    }
                    out.push_str(&head);
                    if is_loop {
                        out.push_str("loop ");
                    } else {
                        out.push_str("while ");
                        self.emit_expr(out, cond)?;
                        out.push(' ');
                    }
                    self.emit_block(out, body)?;
                    if hoist.is_some() {
                        out.push_str(" }");
                    }
                }
                if hoist.is_some() {
                    out.push_str(" }");
                }
            }
            ExprKind::Block(b) => self.emit_block(out, b)?,
            // Literal de arreglo → Rc<RefCell<Vec>>. Vacío: Vec::new() (Rust infiere el elemento del uso).
            // Con 2+ elementos se izan a temporales (clase RefCell-en-args, IDEAS §64: el guard del
            // `borrow()` de un elemento vive hasta el final de la sentencia; un elemento posterior que
            // haga `borrow_mut` del mismo objeto panicaría).
            ExprKind::ArrayLit(elems) => {
                // raysolve #358: si algún elemento no se tipa solo (un `[]`, un `Option.None`), el
                // literal se emite contra el tipo que le dan sus hermanos.
                if elems.iter().any(|el| matches!(&el.kind, ExprKind::ArrayLit(_) | ExprKind::EnumLit { .. }) && self.type_of(el).is_err())
                    && let Ok(whole @ Type::Array(_)) = self.type_of(e)
                {
                    return self.emit_typed(out, e, &whole);
                }
                // M396 (rayplay #164): solo se izan los elementos que pueden tomar prestado; un literal
                // puro (`0`, `1.5`, `"a"`, `-3`) va en línea — 3000 `let` en un bloque tumbaban a rustc.
                let hoist = needs_hoist(elems);
                if hoist {
                    out.push_str("{ ");
                    for (i, el) in elems.iter().enumerate().filter(|(_, el)| !is_pure_literal(el)) {
                        write!(out, "let __rt_a{} = ", i).unwrap();
                        self.emit_expr(out, el)?;
                        out.push_str("; ");
                    }
                }
                out.push_str("Rc::new(std::cell::RefCell::new(");
                if elems.is_empty() {
                    out.push_str("Vec::new()");
                } else {
                    out.push_str("vec![");
                    for (i, el) in elems.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        if hoist && !is_pure_literal(el) {
                            write!(out, "__rt_a{}", i).unwrap();
                        } else {
                            self.emit_expr(out, el)?;
                        }
                    }
                    out.push(']');
                }
                out.push_str("))");
                if hoist {
                    out.push_str(" }");
                }
            }
            // Literal de tupla `(a, b, …)` → tupla nativa de Rust `(a, b,)`. Mismo izado que ArrayLit.
            ExprKind::TupleLit(elems) => {
                let hoist = elems.len() > 1;
                if hoist {
                    out.push_str("{ ");
                    for (i, e) in elems.iter().enumerate() {
                        write!(out, "let __rt_a{} = ", i).unwrap();
                        self.emit_expr(out, e)?;
                        out.push_str("; ");
                    }
                }
                out.push('(');
                for (i, e) in elems.iter().enumerate() {
                    if hoist {
                        write!(out, "__rt_a{}", i).unwrap();
                    } else {
                        self.emit_expr(out, e)?;
                    }
                    out.push_str(", ");
                }
                out.push(')');
                if hoist {
                    out.push_str(" }");
                }
            }
            // Indexación de LECTURA. Tupla: `t.0` → `t.0` (campo nativo). Arreglo: `a[i]` →
            // `a.borrow()[i].clone()`. String: `s[i]` → char por índice (`__ray_char_at`, M223; OOB → panic).
            ExprKind::Index { array, index } if matches!(self.type_of(array)?, Type::Tuple(_)) => {
                self.emit_expr(out, array)?;
                match &index.kind {
                    ExprKind::Int(n, _) => write!(out, ".{}", n).unwrap(),
                    _ => return Err("non-literal tuple index".into()),
                }
            }
            ExprKind::Index { array, index } => {
                // IDEAS §123: la posición del indexado, para el error fuera de rango (como la VM).
                let at = crate::transpile::position_label(e.line, e.col);
                match self.type_of(array)? {
                    // string: `s[i]` → el carácter en la posición i (por carácter, como la VM).
                    // M223: vía `__ray_char_at` (caché por cadena: O(1) amortizado, ver runtime.rs);
                    // fuera de rango → el mismo pánico del `unwrap` de antes.
                    Type::String => {
                        // §101 #14: fuera de rango → el error de la VM (la longitud en caracteres, que
                        // solo se cuenta en el camino frío).
                        out.push_str("{ let __rt_s = &(");
                        self.emit_expr(out, array)?;
                        out.push_str("); let __rt_i: i64 = ");
                        self.emit_expr(out, index)?;
                        write!(out, "; __ray_char_at(__rt_s, __rt_i).unwrap_or_else(|| __ray_index_err(__rt_i, __rt_s.chars().count(), {at:?})) }}").unwrap();
                    }
                    // bytes: `b[i]` → el octeto como int (Rc<[u8]>, sin borrow); OOB = pánico (~error de la VM).
                    // Paréntesis: el `as i64` no puede ir seguido de un método (p. ej. `.ray_show()`).
                    Type::Bytes => {
                        out.push_str("({ let __rt_a = ");
                        self.emit_expr(out, array)?;
                        out.push_str("; let __rt_i: i64 = ");
                        self.emit_expr(out, index)?;
                        write!(out, "; __rt_a[__ray_idx(__rt_i, __rt_a.len(), {at:?})] as i64 }})").unwrap();
                    }
                    // arreglo/Map: `a[i]` → el elemento (clon al leer; a través del RefCell).
                    _ => {
                        // N-D4b: lectura sobre un split FUSIONADO → el temporal extraído. El pánico
                        // OOB replica byte a byte el del indexado de Vec (con la longitud real).
                        if let (ExprKind::Ident(name), ExprKind::Int(k, _)) = (&array.kind, &index.kind)
                            && let Some(prefix) = self.fused_splits.get(name)
                        {
                            write!(
                                out,
                                "{p}_{k}.clone().unwrap_or_else(|| __ray_index_err({k}i64, {p}_len as usize, {at:?}))",
                                p = prefix,
                                k = k
                            )
                            .unwrap();
                            return Ok(());
                        }
                        // §101 #14: el índice se comprueba con `__ray_idx` (texto de la VM al fallar) y se
                        // evalúa ANTES del préstamo, por si lee o muta el mismo arreglo (`a[a.len()-1]`).
                        match &array.kind {
                            // N6b: dentro de un loop puro-escalar el préstamo está IZADO → se indexa el
                            // guard directamente (sin borrow por elemento; LLVM puede vectorizar).
                            _ if let Some(guard) = self.hoisted_guard(array) => {
                                write!(out, "{guard}[__ray_idx(").unwrap();
                                self.emit_expr(out, index)?;
                                write!(out, ", {guard}.len(), {at:?})].clone()").unwrap();
                            }
                            // N6a: receptor = variable local (no celda) → `x.borrow()` directo, sin el
                            // `Rc::clone` intermedio (`borrow` toma &self; el clon solo movía refcounts).
                            ExprKind::Ident(name)
                                if !self.is_cell(name) && self.lookup(name).is_some() =>
                            {
                                out.push_str("{ let __rt_i: i64 = ");
                                self.emit_expr(out, index)?;
                                write!(out, "; let __rt_b = {}.borrow(); __rt_b[__ray_idx(__rt_i, __rt_b.len(), {at:?})].clone() }}", mangle(name)).unwrap();
                            }
                            _ => {
                                // Orden de la VM: arreglo, luego índice. M391: un const arreglo de
                                // escalares se lee del compartido (`NAME__shared()`).
                                out.push_str("{ let __rt_a = ");
                                if !self.emit_shared_const(out, array) {
                                    self.emit_expr(out, array)?;
                                }
                                out.push_str("; let __rt_i: i64 = ");
                                self.emit_expr(out, index)?;
                                write!(out, "; let __rt_b = __rt_a.borrow(); __rt_b[__ray_idx(__rt_i, __rt_b.len(), {at:?})].clone() }}").unwrap();
                            }
                        }
                    }
                }
            }
            // Coerción concreto→`dyn Trait` (M9.3b): el checker la baja a `__dyn_T { data: <concreto>,
            // m: <método>, … }`. Aquí → un struct de closures que CAPTURAN el concreto: cada método
            // `m: { let __rt_c = <concreto>; move |args| m_concreto(__rt_c.clone(), args) }` (sin `data`).
            ExprKind::StructLit { name, fields } if name.starts_with("__dyn_") => {
                // fields[0] = ("data", <concreto>); el resto = (método, <valor-vtable>).
                let concrete = &fields[0].1;
                out.push_str("{ let __rt_c = ");
                self.emit_expr(out, concrete)?;
                write!(out, "; Rc::new(std::cell::RefCell::new({} {{ ", mangle(name)).unwrap();
                for (i, (mname, mval)) in fields.iter().enumerate().skip(1) {
                    if i > 1 {
                        out.push_str(", ");
                    }
                    let (args, _) = self
                        .trait_method_sigs
                        .get(mname)
                        .ok_or_else(|| format!("unknown dyn method '{}'", mname))?
                        .clone();
                    // params de la closure: __a0: T0, __a1: T1, …
                    let mut params = String::new();
                    for (j, aty) in args.iter().enumerate() {
                        if j > 0 {
                            params.push_str(", ");
                        }
                        write!(params, "__a{}: {}", j, rust_ty(aty, &self.enums, &self.tparams)?).unwrap();
                    }
                    // el NOMBRE del campo-vtable se mangla (mismo que la def 592 y el acceso 2476); la clave
                    // del mapa `trait_method_sigs` sigue siendo el nombre original de raylang (arriba).
                    write!(out, "{}: {{ let __rt_c = __rt_c.clone(); Rc::new(move |{}| ", mangle(mname), params).unwrap();
                    // llamada al método concreto: m_concreto(__rt_c.clone(), __a0, …).
                    match &mval.kind {
                        ExprKind::Ident(fname) => write!(out, "{}(", mangle(fname)).unwrap(),
                        _ => {
                            out.push('(');
                            self.emit_expr(out, mval)?;
                            out.push_str(")(");
                        }
                    }
                    out.push_str("__rt_c.clone()");
                    for j in 0..args.len() {
                        write!(out, ", __a{}", j).unwrap();
                    }
                    out.push_str(")) }");
                }
                out.push_str(" })) }");
            }
            // Literal de struct: Punto { x: 1, y: 2 } → Rc::new(RefCell::new(Punto { x: 1, y: 2 })).
            ExprKind::StructLit { name, fields } => {
                // Misma clase RefCell-en-args que EnumLit (IDEAS §64, ver arriba): con 2+ campos,
                // los valores se izan a temporales para que el guard del `borrow()` de un campo
                // muera antes de evaluar el siguiente (que puede hacer `borrow_mut` del mismo
                // objeto). Mismo orden de evaluación que la VM.
                let hoist = fields.len() > 1;
                // M313: el tipo de cada campo (struct no genérico) es el esperado de su valor.
                let field_tys: HashMap<String, Type> = if self.struct_tparams.get(name).is_some_and(|t| t.is_empty()) {
                    self.struct_fields.get(name).cloned().unwrap_or_default().into_iter().collect()
                } else if let Some(Type::Struct(en, eargs)) = self.expected_ty.clone().map(|t| self.classify(&t))
                    && &en == name
                {
                    // Struct genérico con tipo esperado (`let p: Pool<string> = Pool { … }`): los
                    // campos se tipan sustituyendo los parámetros por los args esperados.
                    let tps = self.struct_tparams.get(name).cloned().unwrap_or_default();
                    let subst: HashMap<String, Type> = tps.into_iter().zip(eargs).collect();
                    self.struct_fields.get(name).cloned().unwrap_or_default().into_iter().map(|(f, t)| (f, subst_type(&t, &subst))).collect()
                } else {
                    HashMap::new()
                };
                if hoist {
                    out.push_str("{ ");
                    for (i, (fname, val)) in fields.iter().enumerate() {
                        write!(out, "let __rt_a{} = ", i).unwrap();
                        match field_tys.get(fname) {
                            Some(ft) => self.emit_typed(out, val, &ft.clone())?,
                            None => self.emit_expr(out, val)?,
                        }
                        out.push_str("; ");
                    }
                }
                // M461: con un parámetro `MapKey`, los argumentos de tipo van explícitos (rustc no
                // deduce `K` de `Map<K, V>`: la clave es un tipo asociado).
                let targs = if self.keyed_structs.contains(name) {
                    let lit_ty = match self.expected_ty.clone().map(|t| self.classify(&t)) {
                        Some(Type::Struct(en, eargs)) if &en == name => Type::Struct(en, eargs),
                        _ => self.type_of(e)?,
                    };
                    match lit_ty {
                        Type::Struct(_, args) if !args.is_empty() => {
                            let rs: Vec<String> = args.iter().map(|a| rust_ty(a, &self.enums, &self.tparams)).collect::<Result<_, _>>()?;
                            format!("::<{}>", rs.join(", "))
                        }
                        _ => String::new(),
                    }
                } else {
                    String::new()
                };
                write!(out, "Rc::new(std::cell::RefCell::new({}{} {{ ", mangle(name), targs).unwrap();
                for (i, (fname, val)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write!(out, "{}: ", mangle(fname)).unwrap(); // el campo puede ser keyword de Rust
                    if hoist {
                        write!(out, "__rt_a{}", i).unwrap();
                    } else if let Some(ft) = field_tys.get(fname) {
                        self.emit_typed(out, val, &ft.clone())?;
                    } else {
                        self.emit_expr(out, val)?;
                    }
                }
                if self.phantom_structs.contains(name) {
                    out.push_str(", __ray_ph: std::marker::PhantomData"); // M313
                }
                out.push_str(" }))");
                if hoist {
                    out.push_str(" }");
                }
            }
            // Acceso a campo (lectura). Tupla: `t.0` → `t.0` (campo nativo, sin borrow). Struct: `p.x` →
            // `({ p.borrow().x.clone() })`. (El `Field` de un método/UFCS lo consume `emit_call`.)
            // ray-sublime #315 (M439): el BLOQUE es la corrección de raíz de la clase RefCell-en-args
            // (IDEAS §64). Sin él, el guard temporal del `borrow()` vive hasta el final de la
            // sentencia que lo contiene —durante la evaluación de los argumentos siguientes, de la
            // llamada entera, de un `+`…— y cualquier `borrow_mut` del mismo objeto en ese tramo
            // panica. En la edition 2024 del crate generado los temporales de la expresión final
            // de un bloque mueren al cerrar el bloque: el clon sale y el guard ya no existe. Los
            // paréntesis permiten encadenar (`({ … }).len()` también al inicio de una sentencia).
            ExprKind::Field { object, name } => {
                if matches!(self.type_of(object)?, Type::Tuple(_)) {
                    self.emit_expr(out, object)?;
                    write!(out, ".{}", name).unwrap(); // índice numérico de tupla: NO manglar
                } else if let ExprKind::Ident(obj) = &object.kind
                    && self.struct_guard.as_deref() == Some(obj.as_str())
                {
                    // PERFORMANCE §37: el struct ya está prestado para todo el cuerpo del bucle.
                    write!(out, "(__rt_sg.{}.clone())", mangle(name)).unwrap();
                } else {
                    out.push_str("({ ");
                    // Objeto = variable local (no celda): se presta directamente; clonar el `Rc`
                    // para leer un campo solo movía el contador (dos escrituras por lectura).
                    match &object.kind {
                        ExprKind::Ident(obj) if !self.is_cell(obj) && matches!(self.lookup(obj), Some(Type::Struct(..))) => out.push_str(&mangle(obj)),
                        _ => self.emit_expr(out, object)?,
                    }
                    write!(out, ".borrow().{}.clone() }})", mangle(name)).unwrap();
                }
            }
            // Construcción de variante de enum. Option/Result → Some/None/Ok/Err NATIVOS de Rust (sin Rc);
            // un enum de usuario → Rc::new(EnumName::Variant(args)).
            ExprKind::EnumLit { enum_name, variant, args } => {
                let native = enum_name == "Option" || enum_name == "Result";
                // IDEAS §64 — clase RefCell-en-args en el CONSTRUCTOR de variante: un arg `b.campo`
                // emite `b.borrow().campo.clone()` y ese guard vive hasta el final de la SENTENCIA;
                // si un arg POSTERIOR llama a una función que hace `borrow_mut` del mismo objeto,
                // panic "already borrowed" (la VM evalúa los args y ya). Con 2+ args se izan a
                // temporales como en `emit_user_call_hoisted`: cada `let` cierra sus guards antes
                // del siguiente arg, mismo orden de evaluación.
                let hoist = args.len() > 1;
                // Un literal de `Map` en el payload de un enum NO genérico toma su tipo de la
                // variante (su clave puede necesitarlo: `E.A([Option.None: 1])`).
                let payload: Vec<Type> = if !native && self.enum_tparams.get(enum_name).is_some_and(|t| t.is_empty()) {
                    self.enum_variants.get(enum_name).and_then(|vs| vs.get(variant)).cloned().unwrap_or_default()
                } else if native {
                    // `Some(…)`/`Ok(…)`/`Err(…)` contra un `Option<T>`/`Result<T, E>` esperado.
                    match (self.expected_ty.clone().map(|t| self.classify(&t)), variant.as_str()) {
                        (Some(Type::Enum(n, targs)), "Some") if n == "Option" && targs.len() == 1 => vec![targs[0].clone()],
                        (Some(Type::Enum(n, targs)), "Ok") if n == "Result" && targs.len() == 2 => vec![targs[0].clone()],
                        (Some(Type::Enum(n, targs)), "Err") if n == "Result" && targs.len() == 2 => vec![targs[1].clone()],
                        _ => Vec::new(),
                    }
                } else {
                    Vec::new()
                };
                let typed = |i: usize, a: &Expr| payload.get(i).filter(|_| matches!(a.kind, ExprKind::MapLit(_))).cloned();
                if hoist {
                    out.push_str("{ ");
                    for (i, a) in args.iter().enumerate() {
                        write!(out, "let __rt_a{} = ", i).unwrap();
                        match typed(i, a) {
                            Some(pt) => self.emit_typed(out, a, &pt)?,
                            None => self.emit_expr(out, a)?,
                        }
                        out.push_str("; ");
                    }
                }
                if native {
                    out.push_str(variant); // Some / None / Ok / Err
                } else {
                    write!(out, "{}::new({}::{}", enum_box(enum_name), mangle(enum_name), mangle(variant)).unwrap();
                }
                if !args.is_empty() {
                    out.push('(');
                    if hoist {
                        for i in 0..args.len() {
                            if i > 0 {
                                out.push_str(", ");
                            }
                            write!(out, "__rt_a{}", i).unwrap();
                        }
                    } else {
                        match typed(0, &args[0]) {
                            Some(pt) => self.emit_typed(out, &args[0], &pt)?,
                            None => self.emit_expr(out, &args[0])?,
                        }
                    }
                    out.push(')');
                }
                if !native {
                    out.push(')');
                }
                if hoist {
                    out.push_str(" }");
                }
            }
            // Función anónima → closure `move` de Rust envuelto en Rc (captura por valor: para los
            // `Rc<RefCell>` comparte el estado, como las celdas del intérprete; los escalares se copian —
            // la captura MUTABLE de un escalar diverge, diferida).
            ExprKind::Func(fnexpr) => self.emit_func_literal(out, fnexpr, true)?,
            ExprKind::Match { scrutinee, arms } => {
                let prev = self.cast_fn_literals;
                self.cast_fn_literals = prev || yields_fn_literal(e);
                let r = self.emit_match(out, scrutinee, arms);
                self.cast_fn_literals = prev;
                r?
            }
            // Operador `?`: sobre Option/Result nativos de Rust → el `?` de Rust (la fn envolvente
            // devuelve un Option/Result compatible, garantizado por el checker).
            ExprKind::Try(inner) => {
                self.emit_expr(out, inner)?;
                out.push('?');
            }
            // Literal de Map: [k1: v1, k2: v2] → __RayMap::from_iter([(k1,v1), …]); [:] vacío → default().
            // (`default()`/`from_iter` y no `new()`/`from`: valen para CUALQUIER hasher `S: Default` —
            // con aHash (N2) el `new()`/`from` de HashMap no existen, son solo del RandomState de std.)
            ExprKind::MapLit(pairs) => {
                // Mismo izado que ArrayLit (clase RefCell-en-args, IDEAS §64): claves y valores en
                // orden de evaluación (k0, v0, k1, v1, …) — un par cuenta como 2 exprs.
                let hoist = !pairs.is_empty(); // un par ya son 2 exprs (clave y valor)
                // El tipo de la clave: el esperado (la anotación del `let`, el campo…) o, sin
                // él, el del propio literal.
                // El esperado es de ESTE literal: se retira (`take`) para que no se cuele en un
                // literal anidado, y sus dos mitades se reparten — la clave a `emit_map_key`, el
                // valor como esperado del valor. Un tipo con un hueco (`Option<()>` de un `None`
                // suelto) no nombra nada: se deja a rustc.
                let (lit_key_ty, lit_val_ty) = match self.expected_ty.take().map(|t| self.classify(&t)) {
                    Some(Type::Map(k, v)) => (Some(*k), Some(*v)),
                    _ => match self.type_of(e) {
                        Ok(Type::Map(k, v)) => (Some(*k).filter(|t| !type_has_hole(t)), Some(*v).filter(|t| !type_has_hole(t))),
                        _ => (None, None),
                    },
                };
                if hoist {
                    out.push_str("{ ");
                    for (i, (k, v)) in pairs.iter().enumerate() {
                        write!(out, "let __rt_k{} = ", i).unwrap();
                        self.emit_map_key(out, k, lit_key_ty.as_ref())?;
                        out.push_str("; ");
                        write!(out, "let __rt_v{} = ", i).unwrap();
                        match &lit_val_ty {
                            Some(vt) => self.emit_typed(out, v, vt)?,
                            None => self.emit_expr(out, v)?,
                        }
                        out.push_str("; ");
                    }
                }
                out.push_str("Rc::new(std::cell::RefCell::new(");
                if pairs.is_empty() {
                    out.push_str("__RayMap::default()");
                } else {
                    out.push_str("__RayMap::from_iter([");
                    for (i, (k, v)) in pairs.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        out.push('(');
                        if hoist {
                            write!(out, "__rt_k{}, __rt_v{}", i, i).unwrap();
                        } else {
                            self.emit_expr(out, k)?;
                            out.push_str(", ");
                            self.emit_expr(out, v)?;
                        }
                        out.push(')');
                    }
                    out.push_str("])");
                }
                out.push_str("))");
                if hoist {
                    out.push_str(" }");
                }
            }
            // (Match exhaustivo sobre ExprKind: toda variante tiene su arm. Una variante nueva del AST
            // hará fallar la compilación aquí → obliga a decidir su bajada, mejor que un error en runtime.)
        }
        Ok(())
    }

    /// Emite `impl Display` para cada struct/enum (= el `Show` de raylang): struct → `Name { f: v, … }`,
    /// enum → `Name.Variant(payload)` / `Name.Variant`. Recursivo (un campo/payload struct se `borrow`ea).
    /// Genera `impl RayShow` para cada struct/enum de usuario (recursivo; genérico-consciente con
    /// `where` `A: RayShow`). struct → `Name { f: v, … }`; enum → `Name.Variant(payload)` / `Name.Variant`.
    /// M212 (ray-sublime #27): `impl Ord for T` de usuario → `PartialEq`/`Eq`/`PartialOrd`/`Ord` de
    /// Rust para el struct/enum manglado, con `cmp` construido sobre el `T#less` emitido (dos
    /// llamadas: `less(a, b)` → Less, `less(b, a)` → Greater, si no Equal). Así `__ray_sort`
    /// (`Vec::sort`, estable) ordena `[T]` igual que el merge estable del prelude en la VM, y el
    /// `<` en que se intercepta `.less()` también resuelve. El elemento del vector es
    /// `Rc<RefCell<T>>`, y `Rc`/`RefCell` ya propagan `Ord` desde `T`. Los tipos genéricos quedan
    /// fuera (su `less` es genérico y no hay monomorfización que seguir aquí). `derived_eq` son los
    /// tipos que ya derivan `PartialEq` (M270): para ellos se omite el `impl PartialEq` manual, que
    /// entraría en conflicto (E0119) y que además no es la igualdad estructural de la VM.
    pub(super) fn emit_ord_impls(&self, out: &mut String, prog: &Program, derived_eq: &std::collections::HashSet<String>) {
        let names: Vec<(String, bool)> = prog
            .structs
            .iter()
            .filter(|s| s.type_params.is_empty() && !s.name.starts_with("__dyn_"))
            .map(|s| (s.name.clone(), true))
            .chain(prog.enums.iter().filter(|e| e.type_params.is_empty()).map(|e| (e.name.clone(), false)))
            .collect();
        for (name, is_struct) in names {
            let less = format!("{name}#less");
            if !prog.functions.iter().any(|f| f.name == less) {
                continue;
            }
            let ty = mangle(&name);
            let less_fn = mangle(&less);
            // Un struct viaja como `Rc<RefCell<T>>` (semántica de referencia); un enum, como `Rc<T>`.
            let wrap = if is_struct { "Rc::new(std::cell::RefCell::new(" } else if is_value_enum(&name) { "__RayVal::new((" } else { "Rc::new((" };
            if !derived_eq.contains(&name) {
                writeln!(out, "impl PartialEq for {ty} {{ fn eq(&self, o: &Self) -> bool {{ self.cmp(o) == std::cmp::Ordering::Equal }} }}").unwrap();
            }
            writeln!(
                out,
                "impl Eq for {ty} {{}}\n\
                 impl PartialOrd for {ty} {{ fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {{ Some(self.cmp(o)) }} }}\n\
                 impl Ord for {ty} {{ fn cmp(&self, o: &Self) -> std::cmp::Ordering {{\n\
                 \x20   let a = {wrap}self.clone())); let b = {wrap}o.clone()));\n\
                 \x20   if {less_fn}(a.clone(), b.clone()) {{ std::cmp::Ordering::Less }} else if {less_fn}(b, a) {{ std::cmp::Ordering::Greater }} else {{ std::cmp::Ordering::Equal }}\n\
                 }} }}"
            )
            .unwrap();
        }
    }

    pub(super) fn emit_rayshow_impls(&self, out: &mut String, prog: &Program) -> Result<(), String> {
        // Un tipo-función usado como ELEMENTO de un contenedor (`[fn]`, `Map<_, fn>`, `(fn, …)`) de un campo
        // o payload necesita su `impl RayShow` (el impl genérico del contenedor exige `T: RayShow`). Un `fn`
        // se muestra `<fn>` (como el Display del runtime). Uno por firma concreta distinta (dedup).
        let mut fn_types: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for s in &prog.structs {
            let tps: std::collections::HashSet<String> = s.type_params.iter().cloned().collect();
            for (_, fty) in &s.fields {
                collect_fn_rayshow(fty, &self.enums, &tps, &mut fn_types);
            }
        }
        for e in &prog.enums {
            let tps: std::collections::HashSet<String> = e.type_params.iter().cloned().collect();
            for v in &e.variants {
                for pty in &v.payload {
                    collect_fn_rayshow(pty, &self.enums, &tps, &mut fn_types);
                }
            }
        }
        for ft in &fn_types {
            writeln!(out, "impl RayShow for {} {{ fn ray_show(&self) -> String {{ \"<fn>\".to_string() }} }}", ft).unwrap();
        }
        for s in &prog.structs {
            if s.name == "Iter" { continue; }
            // M310 (findings #52): un `dyn Trait` se muestra opaco (`<dyn T>`), como en la VM.
            if let Some(tr) = s.name.strip_prefix("__dyn_") {
                writeln!(out, "impl RayShow for Rc<std::cell::RefCell<{}>> {{ fn ray_show(&self) -> String {{ \"<dyn {}>\".to_string() }} }}", mangle(&s.name), tr.replace("__", " + ")).unwrap();
                continue;
            }
            let gens = generic_decl(&s.type_params, &s.bounds);
            let sfx = type_args(&s.type_params);
            // El nombre del TIPO en Rust va manglado (multi-módulo); en la cadena de Display, el nombre
            // COMPLETO namespacado (`geo::Punto`), como el render default de `print` en la VM.
            let sm = mangle(&s.name);
            let mut fmt = format!("{} {{{{ ", s.name);
            let mut args = String::new();
            for (i, (fname, fty)) in s.fields.iter().enumerate() {
                if i > 0 {
                    fmt.push_str(", ");
                }
                write!(fmt, "{}: {{}}", fname).unwrap(); // el NOMBRE mostrado es el original (`type`, no `r#type`)
                // Un campo de tipo función se muestra como `<fn>` (como el Display del runtime): los tipos
                // función tienen firmas variadas → no hay un `impl RayShow` único; se renderiza el literal.
                if matches!(normalize_type(fty), Type::Fn(_, _)) {
                    write!(args, ", \"<fn>\"").unwrap();
                } else {
                    write!(args, ", __rt_b.{}.ray_show()", mangle(fname)).unwrap(); // el ACCESO sí mangla
                }
            }
            fmt.push_str(" }}");
            writeln!(out, "impl{} RayShow for Rc<std::cell::RefCell<{}{}>> {{ fn ray_show(&self) -> String {{ let __rt_b = self.borrow(); format!(\"{}\"{}) }} }}", gens, sm, sfx, fmt, args).unwrap();
        }
        for e in &prog.enums {
            if e.name == "Option" || e.name == "Result" {
                continue;
            }
            let gens = generic_decl(&e.type_params, &e.bounds);
            let sfx = type_args(&e.type_params);
            // Rust manglado; Display con el nombre COMPLETO (como el render default de `print` en la VM).
            let em = mangle(&e.name);
            writeln!(out, "impl{} RayShow for {}<{}{}> {{ fn ray_show(&self) -> String {{ match &**self {{", gens, enum_box(&em), em, sfx).unwrap();
            for v in &e.variants {
                if v.payload.is_empty() {
                    // patrón Rust: variante manglada; display: nombre ORIGINAL (`E.loop`, no `E.r#loop`).
                    writeln!(out, "{}::{} => \"{}.{}\".to_string(),", em, mangle(&v.name), e.name, v.name).unwrap();
                } else {
                    let binds: Vec<String> = (0..v.payload.len()).map(|i| format!("__p{}", i)).collect();
                    let mut fmt = format!("{}.{}(", e.name, v.name);
                    let mut args = String::new();
                    for (i, pty) in v.payload.iter().enumerate() {
                        if i > 0 {
                            fmt.push_str(", ");
                        }
                        fmt.push_str("{}");
                        // Payload de tipo función → `<fn>` literal (como en los campos de struct).
                        if matches!(normalize_type(pty), Type::Fn(_, _)) {
                            write!(args, ", \"<fn>\"").unwrap();
                        } else {
                            write!(args, ", {}.ray_show()", binds[i]).unwrap();
                        }
                    }
                    fmt.push(')');
                    writeln!(out, "{}::{}({}) => format!(\"{}\"{}),", em, mangle(&v.name), binds.join(", "), fmt, args).unwrap();
                }
            }
            out.push_str("} } }\n");
        }
        Ok(())
    }

    /// Baja un `match` sobre un enum. El escrutinio (`Rc<E>`) se liga a un temporal y se matchea sobre
    /// `&*temp` (matchea `&E`). Los bindings del patrón quedan como `&campo`; al inicio de cada brazo se
    /// **clonan a valores propios** (`let b = b.clone();`) → el cuerpo los usa como cualquier variable.
    pub(super) fn emit_match(&mut self, out: &mut String, scrutinee: &Expr, arms: &[MatchArm]) -> Result<(), String> {
        // `classify` (no `normalize_type` pelado): el tipo puede llegar como Struct("E") sin resolver
        // cuando viene del RETORNO de una anotación de tipo función (`fn(..) -> E` de un param/campo).
        let scrut_ty = {
            let t = self.type_of(scrutinee)?;
            self.classify(&t)
        };
        // Option/Result son NATIVOS de Rust (no `Rc<E>`): se matchea sobre `&opt`, no `&*Rc`.
        // M310: una tupla se matchea por referencia (`&(a, b)`), un string por `&*Rc<str>` (los
        // literales `"x"` casan con `&str`) y un primitivo Copy por valor.
        let prefix = match &scrut_ty {
            Type::Enum(n, _) if n == "Option" || n == "Result" => "; match &",
            Type::Enum(..) | Type::String => "; match &*",
            Type::Tuple(_) | Type::Struct(..) => "; match &",
            Type::Int | Type::Char | Type::Bool | Type::UInt(_) => "; match ",
            other => return Err(format!("match over {:?} (an enum, tuple, struct or primitive was expected)", other)),
        };
        let temp = format!("__scrut{}", self.match_temp);
        self.match_temp += 1;
        out.push_str("{ let ");
        out.push_str(&temp);
        out.push_str(" = ");
        self.emit_expr(out, scrutinee)?;
        out.push_str(prefix);
        out.push_str(&temp);
        out.push_str(" {\n");
        // M310: si algún brazo lleva guarda de Rust (patrón diferido o literal de string), rustc no
        // ve la cobertura que el checker sí probó (`patterns_exhaust`) → brazo comodín inalcanzable.
        let mut any_guarded = false;
        for arm in arms {
            self.scopes.push(HashMap::new());
            let mut binds: Vec<(String, Type)> = Vec::new();
            // M287 (ray-sublime §102): un subpatrón de enum de USUARIO no puede destructurarse en un
            // patrón de Rust (el payload viaja como `Rc<E>`). `emit_pattern` lo sustituye por un
            // temporal (`__rt_pN`) y lo DIFIERE: aquí se comprueba con `matches!(&**__rt_pN, …)` en
            // la guarda de Rust del brazo, y al entrar al brazo se recuperan sus bindings con
            // `let PAT = &**__rt_pN else { unreachable!() }` (recursivo: un patrón diferido puede
            // diferir a su vez). Las guardas `if` de raylang (M40.1a) van por el mismo mecanismo:
            // un bloque en la guarda de Rust con los bindings ya clonados y la condición emitida.
            let mut deferred: Vec<(String, Type, Pattern)> = Vec::new();
            let mut pn = 0usize;
            // El binding de TODO el escrutinio (`x => …`) es un caso especial: liga el `Rc<E>` (temp),
            // no un `&campo`. Se emite `_` y se clona desde el temporal.
            let whole_binding = match &arm.pattern.kind {
                PatternKind::Binding(x) => Some(x.clone()),
                _ => None,
            };
            if let Some(x) = &whole_binding {
                out.push('_');
                self.declare(x, scrut_ty.clone());
            } else {
                self.emit_pattern(out, &arm.pattern, &scrut_ty, &mut binds, &mut deferred, &mut pn, true)?;
            }
            // Condiciones de la guarda de Rust: una prueba `matches!` por patrón diferido de PRIMER
            // nivel (las anidadas más adentro van dentro de esa misma prueba).
            let mut conds: Vec<String> = Vec::new();
            for (temp, ty, pat) in &deferred {
                conds.push(self.deferred_test(temp, pat, ty, &mut pn)?);
            }
            // Prólogo del brazo: recuperar los bindings diferidos (worklist) y clonar TODOS los
            // bindings a valores propios. Los bindings se emiten manglados (pueden ser temps `$…` del
            // checker); `declare` usa el nombre crudo (el que llevan los `Ident` del AST).
            let mut prologue = String::new();
            if let Some(x) = &whole_binding {
                writeln!(prologue, "let {} = {}.clone();", mangle(x), temp).unwrap();
            }
            let mut all_binds = binds.clone();
            let mut work = deferred.clone();
            while !work.is_empty() {
                let (dtemp, dty, dpat) = work.remove(0);
                if matches!(&dpat.kind, PatternKind::Literal(_)) {
                    continue; // M310: un literal diferido no liga nada (ya se probó en la guarda)
                }
                // rayhotel #489: los campos de un struct diferido. Un binding se clona del campo;
                // un sub-patrón refutable pasa a un temporal propio — una referencia, como los
                // que deja un patrón de Rust — y sigue por la misma lista de trabajo.
                if matches!(&dpat.kind, PatternKind::Struct { .. }) {
                    for (f, sub, fty) in self.struct_pattern_fields(&dpat, &dty)? {
                        let field = format!("{dtemp}.borrow().{}.clone()", mangle(&f));
                        match &sub.kind {
                            PatternKind::Wildcard | PatternKind::Literal(_) => {}
                            PatternKind::Binding(x) => {
                                writeln!(prologue, "let {} = &{field};", mangle(x)).unwrap();
                                all_binds.push((x.clone(), fty));
                            }
                            _ => {
                                let t = format!("__rt_p{pn}");
                                pn += 1;
                                writeln!(prologue, "let {t}_v = {field}; let {t} = &{t}_v;").unwrap();
                                let user_enum = matches!(&sub.kind, PatternKind::Variant { enum_name, .. } if enum_name != "Option" && enum_name != "Result");
                                if user_enum || matches!(&sub.kind, PatternKind::Struct { .. }) {
                                    work.push((t, fty, sub));
                                } else {
                                    // Option/Result o tupla: un patrón de Rust los destructura.
                                    let mut patstr = String::new();
                                    let mut inner_binds: Vec<(String, Type)> = Vec::new();
                                    let mut inner_def: Vec<(String, Type, Pattern)> = Vec::new();
                                    self.emit_pattern(&mut patstr, &sub, &fty, &mut inner_binds, &mut inner_def, &mut pn, true)?;
                                    writeln!(prologue, "let {patstr} = {t} else {{ unreachable!() }};").unwrap();
                                    all_binds.extend(inner_binds);
                                    work.extend(inner_def);
                                }
                            }
                        }
                    }
                    continue;
                }
                let mut patstr = String::new();
                let mut inner_binds: Vec<(String, Type)> = Vec::new();
                let mut inner_def: Vec<(String, Type, Pattern)> = Vec::new();
                self.emit_pattern(&mut patstr, &dpat, &dty, &mut inner_binds, &mut inner_def, &mut pn, true)?;
                writeln!(prologue, "let {patstr} = &**{dtemp} else {{ unreachable!() }};").unwrap();
                all_binds.extend(inner_binds);
                work.extend(inner_def);
            }
            for (b, bt) in &all_binds {
                writeln!(prologue, "let {} = {}.clone();", mangle(b), mangle(b)).unwrap();
                self.declare(b, bt.clone());
            }
            if let Some(g) = &arm.guard {
                let mut gs = String::new();
                self.emit_expr(&mut gs, g)?;
                conds.push(format!("{{ {prologue} {gs} }}"));
            }
            if !conds.is_empty() {
                any_guarded = true;
                out.push_str(" if ");
                out.push_str(&conds.join(" && "));
            }
            out.push_str(" => {\n");
            out.push_str(&prologue);
            self.emit_expr(out, &arm.body)?;
            out.push_str("\n}\n");
            self.scopes.pop();
        }
        if any_guarded {
            out.push_str("_ => unreachable!(\"match exhaustiveness proven by the checker\"),\n");
        }
        out.push_str("} }");
        Ok(())
    }

    /// Emite un patrón como patrón de Rust y recolecta sus bindings (nombre, tipo). `expected` es el tipo
    /// del valor que el patrón matchea (para el tipo de un `Binding`). Un nombre de binding se emite tal
    /// cual (Rust lo liga a `&campo`); `_` a comodín; una variante anidada recursivamente.
    pub(super) fn emit_pattern(
        &self,
        out: &mut String,
        pat: &Pattern,
        expected: &Type,
        binds: &mut Vec<(String, Type)>,
        deferred: &mut Vec<(String, Type, Pattern)>,
        pn: &mut usize,
        top: bool,
    ) -> Result<(), String> {
        match &pat.kind {
            PatternKind::Wildcard => out.push('_'),
            PatternKind::Binding(x) => {
                out.push_str(&mangle(x)); // el bind puede ser un temp `$…` del checker (`?` From-conv)
                binds.push((x.clone(), expected.clone()));
            }
            PatternKind::Variant { enum_name, variant, subpatterns } => {
                let native = enum_name == "Option" || enum_name == "Result";
                // M287: variante de enum de usuario ANIDADA (no en el nivel del escrutinio, que ya
                // llega desreferenciado): el valor es `Rc<E>` y Rust no destructura a través de él
                // → temporal + diferido (ver `emit_match`).
                if !native && !top {
                    let temp = format!("__rt_p{}", *pn);
                    *pn += 1;
                    out.push_str(&temp);
                    deferred.push((temp, expected.clone(), pat.clone()));
                    return Ok(());
                }
                if native {
                    out.push_str(variant); // Some / None / Ok / Err (nativos, sin `EnumName::`)
                } else {
                    write!(out, "{}::{}", mangle(enum_name), mangle(variant)).unwrap();
                }
                if !subpatterns.is_empty() {
                    // Payload: user enum → tabla de variantes; Option/Result → los args del tipo esperado
                    // (`Some(T)`/`Ok(T)` = args[0], `Err(E)` = args[1]).
                    let payload: Vec<Type> = if native {
                        match normalize_type(expected) {
                            Type::Enum(_, args) => match variant.as_str() {
                                "Some" | "Ok" => vec![args[0].clone()],
                                "Err" => vec![args[1].clone()],
                                _ => vec![],
                            },
                            _ => return Err("Option/Result pattern without an expected type".into()),
                        }
                    } else {
                        let raw = self
                            .enum_variants
                            .get(enum_name)
                            .and_then(|m| m.get(variant))
                            .ok_or_else(|| format!("unknown variant {}.{}", enum_name, variant))?
                            .clone();
                        // Sustituir los params de tipo del enum por los args del tipo esperado
                        // (`Caja<int>` → T=int), para el tipo de cada binding del payload.
                        let subst = enum_subst(&self.enum_tparams, enum_name, expected);
                        raw.iter().map(|p| subst_type(p, &subst)).collect()
                    };
                    out.push('(');
                    for (i, sp) in subpatterns.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        self.emit_pattern(out, sp, &payload[i], binds, deferred, pn, false)?;
                    }
                    out.push(')');
                }
            }
            // rayhotel #489: un struct viaja como `Rc<RefCell<S>>`, que un patrón de Rust no
            // destructura: temporal + diferido. La prueba de sus campos refutables va a la guarda
            // (`struct_test`) y sus bindings se recuperan en el prólogo del brazo.
            PatternKind::Struct { .. } => {
                let temp = format!("__rt_p{}", *pn);
                *pn += 1;
                out.push_str(&temp);
                deferred.push((temp, expected.clone(), pat.clone()));
            }
            // M310: tupla → patrón de tupla de Rust, con los tipos de cada posición.
            PatternKind::Tuple(subs) => {
                let elems = match normalize_type(expected) {
                    Type::Tuple(ts) => ts,
                    other => return Err(format!("tuple pattern over {:?}", other)),
                };
                out.push('(');
                for (i, sp) in subs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.emit_pattern(out, sp, &elems[i], binds, deferred, pn, false)?;
                }
                out.push(')');
            }
            // M310: literal — int/char/bool tal cual; un string ANIDADO (`Rc<str>` dentro de un
            // payload) va como temporal diferido con su prueba `== "lit"` en la guarda; en el
            // nivel del escrutinio el `match &*s` ya expone un `&str`.
            PatternKind::Literal(e) => {
                let is_str = matches!(e.kind, ExprKind::Str(_));
                if is_str && !top {
                    let temp = format!("__rt_p{}", *pn);
                    *pn += 1;
                    out.push_str(&temp);
                    deferred.push((temp, expected.clone(), pat.clone()));
                    return Ok(());
                }
                out.push_str(&rust_literal_pattern(e)?);
            }
        }
        Ok(())
    }

    /// M310: prueba de un patrón diferido que es un LITERAL de string (`&**temp == "lit"`); el
    /// resto sigue por `matches!`.
    fn deferred_test(&self, temp: &str, pat: &Pattern, ty: &Type, pn: &mut usize) -> Result<String, String> {
        if let PatternKind::Literal(e) = &pat.kind
            && matches!(e.kind, ExprKind::Str(_))
        {
            return Ok(format!("&**{temp} == {}", rust_literal_pattern(e)?));
        }
        if matches!(pat.kind, PatternKind::Struct { .. }) {
            return self.struct_test(temp, pat, ty, pn);
        }
        self.nested_test(&format!("&**{temp}"), pat, ty, pn)
    }

    /// rayhotel #489: los campos de un patrón de struct con el tipo de cada uno (los parámetros de
    /// tipo del struct, sustituidos por los argumentos del tipo esperado).
    fn struct_pattern_fields(&self, pat: &Pattern, expected: &Type) -> Result<Vec<(String, Pattern, Type)>, String> {
        let PatternKind::Struct { name, fields } = &pat.kind else { return Err("not a struct pattern".into()) };
        let declared = self.struct_fields.get(name).ok_or_else(|| format!("unknown struct '{name}' in a pattern"))?;
        let subst: HashMap<String, Type> = match normalize_type(expected) {
            Type::Struct(_, args) => self.struct_tparams.get(name).cloned().unwrap_or_default().into_iter().zip(args).collect(),
            _ => HashMap::new(),
        };
        fields
            .iter()
            .map(|(f, sub)| {
                let ty = declared.iter().find(|(n, _)| n == f).map(|(_, t)| subst_type(t, &subst)).ok_or_else(|| format!("struct '{name}' has no field '{f}'"))?;
                Ok((f.clone(), sub.clone(), ty))
            })
            .collect()
    }

    /// La PRUEBA de un patrón de struct sobre `value` (algo que desreferencia a `Rc<RefCell<S>>`):
    /// la conjunción de las pruebas de sus campos refutables; `true` si todos ligan o descartan.
    fn struct_test(&self, value: &str, pat: &Pattern, expected: &Type, pn: &mut usize) -> Result<String, String> {
        let mut conds: Vec<String> = Vec::new();
        for (f, sub, fty) in self.struct_pattern_fields(pat, expected)? {
            let test = self.value_test(&format!("{value}.borrow().{}", mangle(&f)), &sub, &fty, pn)?;
            if test != "true" {
                conds.push(test);
            }
        }
        Ok(if conds.is_empty() { "true".to_string() } else { format!("({})", conds.join(" && ")) })
    }

    /// La prueba de un patrón sobre un VALOR (la expresión de un campo), según su tipo: cómo se
    /// llega de él a lo que casa un patrón de Rust.
    fn value_test(&self, value: &str, pat: &Pattern, ty: &Type, pn: &mut usize) -> Result<String, String> {
        match &pat.kind {
            PatternKind::Wildcard | PatternKind::Binding(_) => Ok("true".to_string()),
            PatternKind::Struct { .. } => self.struct_test(value, pat, ty, pn),
            PatternKind::Literal(e) if matches!(e.kind, ExprKind::Str(_)) => Ok(format!("&*{value} == {}", rust_literal_pattern(e)?)),
            PatternKind::Literal(e) => Ok(format!("{value} == {}", rust_literal_pattern(e)?)),
            PatternKind::Variant { enum_name, .. } if enum_name != "Option" && enum_name != "Result" => {
                self.nested_test(&format!("&*{value}"), pat, ty, pn)
            }
            PatternKind::Variant { .. } | PatternKind::Tuple(_) => self.nested_test(&format!("&{value}"), pat, ty, pn),
        }
    }

    /// M287: los payloads de una variante (Option/Result → args del tipo esperado; enum de usuario →
    /// tabla de variantes con los params de tipo sustituidos). Compartido por `emit_pattern` y las
    /// pruebas `matches!` de los patrones diferidos.
    fn variant_payload(&self, enum_name: &str, variant: &str, expected: &Type) -> Result<Vec<Type>, String> {
        if enum_name == "Option" || enum_name == "Result" {
            return match normalize_type(expected) {
                Type::Enum(_, args) => Ok(match variant {
                    "Some" | "Ok" => vec![args[0].clone()],
                    "Err" => vec![args[1].clone()],
                    _ => vec![],
                }),
                _ => Err("Option/Result pattern without an expected type".into()),
            };
        }
        let raw = self
            .enum_variants
            .get(enum_name)
            .and_then(|m| m.get(variant))
            .ok_or_else(|| format!("unknown variant {}.{}", enum_name, variant))?
            .clone();
        let subst = enum_subst(&self.enum_tparams, enum_name, expected);
        Ok(raw.iter().map(|p| subst_type(p, &subst)).collect())
    }

    /// M287: la PRUEBA de un patrón diferido como expresión bool de Rust: `matches!(expr, PAT)` con
    /// los bindings como `_`, y las variantes de usuario anidadas más adentro como temporales con
    /// su propia prueba en la guarda del `matches!` (`PAT if matches!(&**__rt_qN, …)`), recursivo.
    fn nested_test(&self, expr: &str, pat: &Pattern, expected: &Type, pn: &mut usize) -> Result<String, String> {
        let mut conds: Vec<String> = Vec::new();
        let p = self.test_pattern(pat, expected, pn, &mut conds, true)?;
        if p == "_" {
            return Ok("true".to_string());
        }
        Ok(if conds.is_empty() {
            format!("matches!({expr}, {p})")
        } else {
            format!("matches!({expr}, {p} if {})", conds.join(" && "))
        })
    }

    fn test_pattern(
        &self,
        pat: &Pattern,
        expected: &Type,
        pn: &mut usize,
        conds: &mut Vec<String>,
        top: bool,
    ) -> Result<String, String> {
        match &pat.kind {
            PatternKind::Wildcard | PatternKind::Binding(_) => Ok("_".to_string()),
            PatternKind::Variant { enum_name, variant, subpatterns } => {
                let native = enum_name == "Option" || enum_name == "Result";
                if !native && !top {
                    let temp = format!("__rt_q{}", *pn);
                    *pn += 1;
                    conds.push(self.nested_test(&format!("&**{temp}"), pat, expected, pn)?);
                    return Ok(temp);
                }
                let mut out = if native {
                    variant.clone()
                } else {
                    format!("{}::{}", mangle(enum_name), mangle(variant))
                };
                if !subpatterns.is_empty() {
                    let payload = self.variant_payload(enum_name, variant, expected)?;
                    out.push('(');
                    for (i, sp) in subpatterns.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        out.push_str(&self.test_pattern(sp, &payload[i], pn, conds, false)?);
                    }
                    out.push(')');
                }
                Ok(out)
            }
            // Un struct dentro de un patrón de Rust: temporal con su prueba en la guarda.
            PatternKind::Struct { .. } => {
                let temp = format!("__rt_q{}", *pn);
                *pn += 1;
                let test = self.struct_test(&temp, pat, expected, pn)?;
                if test == "true" {
                    return Ok("_".to_string());
                }
                conds.push(test);
                Ok(temp)
            }
            // M310: tupla y literal en una prueba diferida (`matches!`).
            PatternKind::Tuple(subs) => {
                let elems = match normalize_type(expected) {
                    Type::Tuple(ts) => ts,
                    other => return Err(format!("tuple pattern over {:?}", other)),
                };
                let mut out = String::from("(");
                for (i, sp) in subs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&self.test_pattern(sp, &elems[i], pn, conds, false)?);
                }
                out.push(')');
                Ok(out)
            }
            PatternKind::Literal(e) => {
                if matches!(e.kind, ExprKind::Str(_)) {
                    // Un `Rc<str>` no casa con un literal en un patrón de Rust: prueba por igualdad.
                    let temp = format!("__rt_q{}", *pn);
                    *pn += 1;
                    conds.push(format!("&**{temp} == {}", rust_literal_pattern(e)?));
                    return Ok(temp);
                }
                rust_literal_pattern(e)
            }
        }
    }

    /// Aplana una cadena de concatenación de strings `a + b + c + …` en sus operandos (izq→der),
    /// descendiendo por los `+` cuyo operando izquierdo es string.
    pub(super) fn flatten_concat<'a>(&self, e: &'a Expr, out: &mut Vec<&'a Expr>) -> Result<(), String> {
        if let ExprKind::Binary { op: BinaryOp::Add, left, right } = &e.kind {
            if matches!(self.type_of(left)?, Type::String) {
                self.flatten_concat(left, out)?;
                out.push(right);
                return Ok(());
            }
        }
        out.push(e);
        Ok(())
    }

    /// Emite una concatenación aplanada como UN solo `write!` sobre un `String` **preasignado** →
    /// un `Rc<str>` (N4: antes `format!`, que crece por duplicación → reallocs). Un literal de
    /// string se incrusta en la plantilla; `to_string(x)` se inlinea como `{}` sobre `x` (sin Rc
    /// intermedio); el resto va como `{}` con el operando emitido. Cada operando no-literal se iza
    /// a un TEMP (`__rt_c<i>`) — una sola evaluación, mismo orden izquierda→derecha que la cadena
    /// de `+` — y la capacidad se suma de: bytes exactos de los literales, `.len()` de los temps
    /// string, y una cota fija para los primitivos inlineados (int 20, float 24, bool 5, char 4;
    /// sobrar unos bytes solo cuesta memoria transitoria, el `Rc` final copia lo exacto).
    pub(super) fn emit_concat(&mut self, out: &mut String, operands: &[&Expr]) -> Result<(), String> {
        let mut fmt = String::new();
        let mut args: Vec<&Expr> = Vec::new();
        let mut lit_len = 0usize;
        // PERFORMANCE §34: los mismos tramos, en orden — texto literal (ya escapado como literal
        // de string de Rust) u operando `i` —, para la forma sin `Formatter`.
        let mut segs: Vec<Result<String, usize>> = Vec::new();
        for op in operands {
            match &op.kind {
                // texto literal: escapado completo para un literal de plantilla `format!` de Rust
                // (`{`/`}` se duplican; `"`, `\`, saltos de línea… se escapan como en un string de Rust).
                ExprKind::Str(s) => {
                    lit_len += s.len();
                    push_fmt_literal(&mut fmt, s);
                    let mut lit = String::new();
                    push_str_literal(&mut lit, s);
                    match segs.last_mut() {
                        Some(Ok(prev)) => prev.push_str(&lit),
                        _ => segs.push(Ok(lit)),
                    }
                }
                // to_string(x) / x.to_string(): si `x` es un PRIMITIVO Display (int/float/bool/char/string)
                // se inlina como `{}` sobre `x` (sin Rc intermedio). Si no (bytes/struct/enum/array — no
                // son Display en Rust), se emite el `to_string(x)` entero → `Rc<str>` (que sí es Display).
                ExprKind::Call { callee, args: cargs } if is_to_string(callee) => {
                    fmt.push_str("{}");
                    let (_, recv) = resolve_callee(callee)?;
                    let arg = recv.unwrap_or(&cargs[0]);
                    segs.push(Err(args.len()));
                    if is_display_primitive(&self.type_of(arg)?) {
                        args.push(arg);
                    } else {
                        args.push(op);
                    }
                }
                _ => {
                    fmt.push_str("{}");
                    segs.push(Err(args.len()));
                    args.push(op);
                }
            }
        }
        out.push_str("{ ");
        let mut caps: Vec<String> = vec![lit_len.to_string()];
        let mut arg_types: Vec<Type> = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            out.push_str(&format!("let __rt_c{i} = "));
            self.emit_expr(out, a)?;
            out.push_str("; ");
            arg_types.push(self.type_of(a)?);
            caps.push(match self.type_of(a)? {
                Type::Int | Type::UInt(_) => "20".to_string(),
                Type::Float => "24".to_string(),
                Type::Bool => "5".to_string(),
                Type::Char => "4".to_string(),
                // string (incl. el to_string(x) no-primitivo, de tipo string): longitud exacta.
                _ => format!("__rt_c{i}.len()"),
            });
        }
        // M432: buffer por hilo reutilizado; `reserve` con la misma estimación que antes tenía `with_capacity`.
        out.push_str(&format!("__RAY_FMT.with(|__rt_b| {{ let mut __rt_s = __rt_b.borrow_mut(); __rt_s.clear(); __rt_s.reserve({}); ", caps.join(" + ")));
        if arg_types.iter().any(|t| matches!(t, Type::Int)) {
            // PERFORMANCE §34: con algún `int`, tramo a tramo sin pasar por `core::fmt` — el
            // texto y los strings con `push_str`, los enteros con `__ray_push_int`. Un `write!`
            // de `{}` sobre un `i64` entra en `Formatter::pad_integral` por cada operando.
            out.push_str("{ ");
            for seg in &segs {
                match seg {
                    Ok(lit) => out.push_str(&format!("__rt_s.push_str(\"{lit}\"); ")),
                    Err(i) => match &arg_types[*i] {
                        Type::Int => out.push_str(&format!("__ray_push_int(&mut __rt_s, __rt_c{i}); ")),
                        Type::String => out.push_str(&format!("__rt_s.push_str(&__rt_c{i}); ")),
                        _ => out.push_str(&format!("{{ use std::fmt::Write as _; let _ = write!(__rt_s, \"{{}}\", __rt_c{i}); }} ")),
                    },
                }
            }
        } else {
            out.push_str("{ use std::fmt::Write as _; let _ = write!(__rt_s, \"");
            out.push_str(&fmt);
            out.push('"');
            for i in 0..args.len() {
                out.push_str(&format!(", __rt_c{i}"));
            }
            out.push_str("); ");
        }
        // Tope: un template gigante no deja 50 MB de capacidad ociosa por hilo para siempre.
        out.push_str("} let __rt_r = Rc::<str>::from(&**__rt_s); if __rt_s.capacity() > (1 << 20) { __rt_s.clear(); __rt_s.shrink_to(1 << 16); } __rt_r }) }");
        Ok(())
    }

    /// El tipo que aporta un brazo de `match` al tipo del `match`, o `None` si diverge o no se resuelve.
    /// Resuelve un cuerpo que es un binding del patrón (`Ok(conn) => conn`) desde el tipo del escrutinio.
    pub(super) fn arm_type(&self, scrut_ty: Option<&Type>, arm: &MatchArm) -> Option<Type> {
        if expr_diverges(&arm.body) {
            return None;
        }
        let binds = self.pattern_binding_types(scrut_ty, &arm.pattern);
        if let ExprKind::Ident(n) = &arm.body.kind {
            if let Some(t) = binds.get(n) {
                return Some(t.clone());
            }
        }
        // Cuerpo compuesto que usa bindings del patrón (`Code(c) => "exit ${c}"`): se tipan con el
        // overlay `probe_binds` en pie (lo consulta el caso `Ident` de `type_of`), y se retira al
        // salir — matches anidados apilan overlays.
        if binds.is_empty() {
            return self.type_of(&arm.body).ok();
        }
        self.probe_binds.borrow_mut().push(binds);
        let r = self.type_of(&arm.body);
        self.probe_binds.borrow_mut().pop();
        if std::env::var_os("RAYLANG_TRANSPILE_DEBUG").is_some() {
            if let Err(ref e) = r { eprintln!("[armtype] body err: {e} (scrut_ty={scrut_ty:?})"); }
        }
        r.ok()
    }

    /// Los tipos de los bindings de un patrón, dado el tipo del escrutinio. Cubre el binding suelto (todo
    /// el escrutinio) y una variante con subpatrones-binding (payload sustituido con los args del tipo,
    /// como en `emit_pattern`). Los patrones más complejos (anidados) se omiten (no aportan al caso común).
    pub(super) fn pattern_binding_types(&self, scrut_ty: Option<&Type>, pat: &Pattern) -> HashMap<String, Type> {
        let mut out = HashMap::new();
        match &pat.kind {
            PatternKind::Binding(x) => {
                if let Some(t) = scrut_ty {
                    out.insert(x.clone(), t.clone());
                }
            }
            PatternKind::Variant { enum_name, variant, subpatterns } if !subpatterns.is_empty() => {
                // `classify`, no `normalize_type`: el tipo del escrutinio puede llegar CRUDO del AST
                // (`Type::Struct("Exit")` para un enum — p. ej. el retorno de un método de trait,
                // `p.wait()`) y solo `classify` conoce el registro de enums para re-etiquetarlo. Sin
                // esto los bindings del patrón quedaban sin tipo y el match entero caía a "could not
                // infer" → la función se emitía como stub (lo destapó raycode, ago 2026).
                let payload: Option<Vec<Type>> = match scrut_ty.map(|t| self.classify(t)) {
                    Some(Type::Enum(_, args)) if enum_name == "Option" || enum_name == "Result" => {
                        match variant.as_str() {
                            "Some" | "Ok" => args.first().map(|t| vec![t.clone()]),
                            "Err" => args.get(1).map(|t| vec![t.clone()]),
                            _ => None,
                        }
                    }
                    Some(expected @ Type::Enum(_, _)) => self
                        .enum_variants
                        .get(enum_name)
                        .and_then(|m| m.get(variant))
                        .map(|raw| {
                            let subst = enum_subst(&self.enum_tparams, enum_name, &expected);
                            // rayq #604: el payload llega CRUDO del AST (`Map<string, Json>` como
                            // `Struct("Map", …)`); sin normalizar, `m.keys()` sobre el binding no
                            // tipaba y el match entero quedaba sin tipo.
                            raw.iter().map(|p| subst_type(&normalize_type(p), &subst)).collect()
                        }),
                    _ => None,
                };
                if let Some(payload) = payload {
                    for (sp, ty) in subpatterns.iter().zip(payload) {
                        match &sp.kind {
                            PatternKind::Binding(x) => {
                                out.insert(x.clone(), ty);
                            }
                            // M287: un subpatrón de variante también liga (recursivo).
                            PatternKind::Variant { .. } | PatternKind::Tuple(_) => out.extend(self.pattern_binding_types(Some(&ty), sp)),
                            _ => {}
                        }
                    }
                }
            }
            // M310: tupla — cada posición con su tipo.
            PatternKind::Tuple(subs) => {
                if let Some(Type::Tuple(ts)) = scrut_ty.map(|t| self.classify(t)) {
                    for (sp, ty) in subs.iter().zip(ts) {
                        out.extend(self.pattern_binding_types(Some(&ty), sp));
                    }
                }
            }
            _ => {}
        }
        out
    }

}

/// El i-ésimo argumento EFECTIVO de una llamada (el receptor de UFCS va primero, luego los args).
pub(super) fn effargs<'a>(recv: Option<&'a Expr>, args: &'a [Expr], i: usize) -> Result<&'a Expr, String> {
    recv.into_iter().chain(args.iter()).nth(i).ok_or_else(|| "missing an argument".to_string())
}

/// `Option<t>` (usando el Option nativo de Rust).
pub(super) fn opt_of(t: Type) -> Type {
    Type::Enum("Option".to_string(), vec![t])
}

/// ¿Lleva `t` un hueco de inferencia? (M344) Los literales `Option.None` / `Result.Ok(x)` /
/// `Result.Err(e)` se tipan con `unit` en el argumento que no se conoce (placeholder que debe fijar el
/// contexto), así que un `unit` dentro de los args de un enum/array/tupla delata un tipo incompleto.
/// M373 (ray-sublime #147): cuelga al error del subconjunto nativo la posición de la sentencia (o
/// cola de bloque) que lo produjo, UNA vez — los bloques anidados pasan por aquí de dentro afuera
/// y la posición más interna es la útil («main is outside the supported subset: unknown return
/// type of '__concat' at 12:9» en vez de bisecar 2 400 líneas a mano).
pub(super) fn with_position(e: String, line: usize, col: usize) -> String {
    let already = e.rsplit_once(" at ").is_some_and(|(_, pos)| {
        pos.contains(':') && pos.split(':').all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    });
    if already { e } else { format!("{e} at {line}:{col}") }
}

pub(super) fn has_placeholder(t: &Type) -> bool {
    match t {
        Type::Enum(_, args) | Type::Struct(_, args) | Type::Tuple(args) => {
            args.iter().any(|a| matches!(a, Type::Unit) || has_placeholder(a))
        }
        Type::Array(inner) => matches!(**inner, Type::Unit) || has_placeholder(inner),
        _ => false,
    }
}

/// Desenvuelve `Option<T>`/`Result<T,E>` → `T` (para `unwrap_or`/`unwrap`/`?`); otro tipo se deja igual.
pub(super) fn unwrapped(t: &Type) -> Type {
    match normalize_type(t) {
        Type::Enum(n, args) if (n == "Option" || n == "Result") && !args.is_empty() => args[0].clone(),
        other => other,
    }
}

/// ¿Es un tipo de heap (semántica de referencia / no `Copy`) → hay que clonar al leer?
/// ¿La expresión DIVERGE (no produce valor: termina en `return` o `panic`)? Un brazo de `match` que
/// diverge no contribuye al tipo del `match` (su "tipo" sería `!`). Se usa para inferir el tipo de un
/// `match` cuyo brazo real lleva un binding del patrón y el otro solo aborta (`Err(e) => { …; return }`).
pub(super) fn expr_diverges(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Block(b) => match &b.tail {
            Some(t) => expr_diverges(t),
            None => matches!(b.statements.last().map(|s| &s.kind), Some(StmtKind::Return { .. })),
        },
        ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Ident(n) if n == "panic" || n == "exit"),
        _ => false,
    }
}

impl Transpiler {
    /// M391: si `name` es un const de tipo arreglo de escalares (compartible), su nombre; `None` si
    /// no es const o sus elementos no son escalares inmutables.
    pub(super) fn shared_const_name(&self, name: &str) -> Option<String> {
        match self.consts.get(name) {
            Some(Type::Array(elem)) if crate::compiler::is_shareable_scalar(elem) => Some(mangle(name)),
            _ => None,
        }
    }

    /// M391: emite el arreglo COMPARTIDO de `e` si es la lectura de un const arreglo de escalares no
    /// sombreado por una variable (`NAME__shared()`), y devuelve `true`; si no, no emite nada.
    pub(super) fn emit_shared_const(&mut self, out: &mut String, e: &Expr) -> bool {
        if let ExprKind::Ident(name) = &e.kind
            && self.lookup(name).is_none()
            && !self.hoisted_borrows.contains_key(name)
            && let Some(n) = self.shared_const_name(name)
        {
            write!(out, "{n}__shared()").unwrap();
            return true;
        }
        false
    }
}

pub(super) fn is_heap(t: &Type) -> bool {
    matches!(
        t,
        Type::String | Type::Bytes | Type::Array(_) | Type::Tuple(_) | Type::Map(_, _)
            | Type::Struct(_, _) | Type::Enum(_, _) | Type::Fn(_, _) | Type::Var(_) | Type::Dyn(_)
            | Type::Channel(_) | Type::Task(_) // semántica de referencia: clon = Arc bump
    )
}

/// Empuja `s` a un literal de plantilla `format!` de Rust, escapando lo necesario: `{`/`}` se duplican
/// (son metacaracteres de format!), y `"`/`\`/saltos se escapan como en cualquier string de Rust.
pub(super) fn push_fmt_literal(fmt: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '{' => fmt.push_str("{{"),
            '}' => fmt.push_str("}}"),
            '"' => fmt.push_str("\\\""),
            '\\' => fmt.push_str("\\\\"),
            '\n' => fmt.push_str("\\n"),
            '\t' => fmt.push_str("\\t"),
            '\r' => fmt.push_str("\\r"),
            _ => fmt.push(c),
        }
    }
}

/// Escapa `s` como el interior de un literal de string de Rust (sin duplicar llaves: no es una
/// plantilla de `format!`).
pub(super) fn push_str_literal(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
}

pub(super) fn binop(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitOr => "|",
        BinaryOp::BitXor => "^",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
    }
}



/// M310: el literal de un patrón como patrón de Rust (`5i64` no vale en un patrón: `5`; char/bool
/// tal cual; string como `"lit"` — casa con `&str`).
fn rust_literal_pattern(e: &Expr) -> Result<String, String> {
    Ok(match &e.kind {
        ExprKind::Int(v, _) => v.to_string(),
        ExprKind::Char(c) => format!("{c:?}"),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(t) => format!("{t:?}"),
        ExprKind::Unary { op: UnaryOp::Neg, expr } => format!("-{}", rust_literal_pattern(expr)?),
        other => return Err(format!("unsupported literal pattern {:?}", other)),
    })
}

/// M396 (rayplay #164): ¿es un literal escalar puro (sin préstamo posible)? Int/float/bool/char/
/// string/bytes, con o sin signo delante.
pub(super) fn is_pure_literal(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Char(_) | ExprKind::Bytes(_) => true,
        ExprKind::Unary { op: UnaryOp::Neg, expr } => matches!(expr.kind, ExprKind::Int(..) | ExprKind::Float(_)),
        _ => false,
    }
}

/// Un literal de arreglo iza sus elementos solo si hay 2+ y alguno NO es un literal puro.
pub(super) fn needs_hoist(elems: &[Expr]) -> bool {
    elems.len() > 1 && elems.iter().any(|e| !is_pure_literal(e))
}

/// `x == "lit"` / `x != "lit"` (en cualquier orden) con UN solo lado literal: el otro lado y el
/// texto. Un literal de string solo se compara con un string, así que el otro lado es `Rc<str>`.
fn str_literal_comparison<'a>(op: &BinaryOp, left: &'a Expr, right: &'a Expr) -> Option<(&'a Expr, &'a str)> {
    if !matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
        return None;
    }
    match (&left.kind, &right.kind) {
        (ExprKind::Str(_), ExprKind::Str(_)) => None,
        (_, ExprKind::Str(s)) => Some((left, s.as_str())),
        (ExprKind::Str(s), _) => Some((right, s.as_str())),
        _ => None,
    }
}

/// ¿Contiene `e` un bloque en línea (`{ … }`, `if`, `match`, `while`, una closure)? Solo ahí puede
/// haber una sentencia — p. ej. una asignación a una variable local — dentro de una expresión.
/// PERFORMANCE §37: ¿el cuerpo de un `for var in xs` puede correr con el struct `var` prestado
/// entero? Solo si no puede tocar ese struct por otro camino ni dejar escapar el `Rc`: nada de
/// llamadas, índices, closures, `match` ni bucles; `var` aparece únicamente como `var.campo`; y no
/// se lee ni escribe el campo de ningún otro objeto (podría ser el mismo struct con otro nombre).
/// `Some(true)` si además escribe algún campo (hace falta `borrow_mut`), `Some(false)` si solo lee.
pub(super) fn struct_guard_mode(var: &str, body: &crate::ast::Block) -> Option<bool> {
    fn expr(var: &str, e: &Expr, writes: &mut bool) -> bool {
        match &e.kind {
            ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Char(_) | ExprKind::Str(_) => true,
            ExprKind::Ident(n) => n != var,
            ExprKind::Field { object, .. } => matches!(&object.kind, ExprKind::Ident(o) if o == var),
            ExprKind::Unary { expr: inner, .. } => expr(var, inner, writes),
            ExprKind::Binary { left, right, .. } => expr(var, left, writes) && expr(var, right, writes),
            ExprKind::If { cond, then_branch, else_branch } => {
                expr(var, cond, writes) && block(var, then_branch, writes) && else_branch.as_ref().is_none_or(|e| expr(var, e, writes))
            }
            ExprKind::Block(b) => block(var, b, writes),
            _ => false,
        }
    }
    fn block(var: &str, b: &crate::ast::Block, writes: &mut bool) -> bool {
        b.statements.iter().all(|st| match &st.kind {
            StmtKind::Let { name, value, .. } => name != var && expr(var, value, writes),
            StmtKind::Assign { target, value } => {
                let target_ok = match &target.kind {
                    ExprKind::Ident(n) => n != var,
                    ExprKind::Field { object, .. } if matches!(&object.kind, ExprKind::Ident(o) if o == var) => {
                        *writes = true;
                        true
                    }
                    _ => false,
                };
                target_ok && expr(var, value, writes)
            }
            StmtKind::Expr(e) => expr(var, e, writes),
            StmtKind::Break { .. } | StmtKind::Continue { .. } => true,
            _ => false,
        }) && b.tail.as_ref().is_none_or(|t| expr(var, t, writes))
    }
    let mut writes = false;
    // Un cuerpo que no nombra ningún campo de `var` no gana nada con la guarda.
    let mut uses_field = false;
    super::analysis::visit_exprs_block(body, &mut |e: &Expr| {
        if let ExprKind::Field { object, .. } = &e.kind
            && matches!(&object.kind, ExprKind::Ident(o) if o == var)
        {
            uses_field = true;
        }
    });
    // (`visit_exprs_block` no visita el destino de una asignación: una escritura también cuenta.)
    if block(var, body, &mut writes) && (uses_field || writes) { Some(writes) } else { None }
}

/// El patrón de un parámetro de función en el Rust emitido. Los parámetros se emiten `mut`
/// (el cuerpo puede reasignar su copia local), pero uno llamado `_` no es una ligadura: `mut _`
/// no es Rust (ray-daw #636). Va tal cual, y puede repetirse (`fn f(_: int, _: string)`).
pub(super) fn param_binding(name: &str) -> String {
    if name == "_" { "_".to_string() } else { format!("mut {}", mangle(name)) }
}

pub(super) fn has_inline_block(e: &Expr) -> bool {
    let mut found = false;
    super::analysis::visit_exprs_expr(e, &mut |x: &Expr| {
        if matches!(x.kind, ExprKind::Block(_) | ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::While { .. } | ExprKind::Func(_)) {
            found = true;
        }
    });
    found
}

/// Un préstamo izado fuera de un bucle puro-escalar (`Transpiler::hoistable_arrays`): un arreglo
/// local (`key` = su nombre) o una fila `g[e]` (`key` = `row_key`; `row` = el arreglo y el índice).
#[derive(Clone)]
pub(super) struct Hoisted {
    pub(super) key: String,
    pub(super) written: bool,
    pub(super) row: Option<(String, Expr)>,
}

/// El índice de una fila izada como `Option<i64>` que NO puede fallar: evaluarlo antes del bucle
/// no debe adelantar un error de desbordamiento que el programa daría más tarde (o nunca, si el
/// bucle no llega a ese acceso). `None` → la fila no se iza y el bucle normal decide.
fn row_index_text(e: &Expr) -> Result<String, String> {
    match &e.kind {
        ExprKind::Int(n, _) => Ok(format!("Some({n}i64)")),
        ExprKind::Ident(n) => Ok(format!("Some({})", mangle(n))),
        ExprKind::Binary { op: op @ (BinaryOp::Add | BinaryOp::Sub), left, right } => Ok(format!(
            "{}.and_then(|__a: i64| {}.and_then(|__b: i64| __a.{}(__b)))",
            row_index_text(left)?,
            row_index_text(right)?,
            if matches!(op, BinaryOp::Add) { "checked_add" } else { "checked_sub" }
        )),
        _ => Err("row index outside the hoistable subset".into()),
    }
}

/// La clave de la fila `g[index]` entre los préstamos izados: el nombre y el texto canónico del
/// índice (dos apariciones del mismo índice dan la misma clave). `None` si el índice no es
/// aritmética de enteros sobre literales y variables.
pub(super) fn row_key(g: &str, index: &Expr) -> Option<String> {
    fn text(e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Int(..) => Some(format!("{:?}", e.kind)),
            ExprKind::Ident(n) => Some(n.clone()),
            ExprKind::Unary { op, expr } => Some(format!("({op:?} {})", text(expr)?)),
            ExprKind::Binary { op, left, right } => Some(format!("({} {op:?} {})", text(left)?, text(right)?)),
            _ => None,
        }
    }
    Some(format!("{g}[{}]", text(index)?))
}

/// ¿El VALOR de `e` puede ser una closure literal? (`fn(…) {…}` en la cola de una rama de `if`/
/// `else` o en un brazo de `match`, a cualquier profundidad de ramas anidadas.)
fn yields_fn_literal(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Func(_) => true,
        ExprKind::Block(b) => b.tail.as_deref().is_some_and(yields_fn_literal),
        ExprKind::If { then_branch, else_branch, .. } => {
            then_branch.tail.as_deref().is_some_and(yields_fn_literal) || else_branch.as_deref().is_some_and(yields_fn_literal)
        }
        ExprKind::Match { arms, .. } => arms.iter().any(|a| yields_fn_literal(&a.body)),
        _ => false,
    }
}
