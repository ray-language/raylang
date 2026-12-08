//! El grueso del checker: expresiones/sentencias/llamadas/ámbitos/divergencia (movimiento
//! puro; usar `git log --follow`).
//!
//! El `impl Checker` central — dos pasadas (firmas de funciones, luego cuerpos), pila de
//! ámbitos, y la resolución por punto `recv.f(args)` (campo → método de trait → UFCS,
//! M7.1/M9.1). `Checker` y sus structs asociados (`FnSig`/`VarInfo`/`GenImpl`) siguen en
//! `mod.rs`, junto con la API pública (`check`/`semantic_index`/`prepare_program`).

use super::*;

impl Checker {
    pub(super) fn new() -> Self {
        Checker {
            functions: HashMap::new(),
            consts: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            enum_names: HashSet::new(),
            enum_tparams: HashMap::new(),
            struct_tparams: HashMap::new(),
            struct_field_pos: HashMap::new(),
            aliases: HashMap::new(),
            struct_bounds: HashMap::new(),
            enum_bounds: HashMap::new(),
            struct_bound_args: HashMap::new(),
            enum_bound_args: HashMap::new(),
            current_bound_args: Vec::new(),
            impl_trait_args: HashMap::new(),
            scopes: Vec::new(),
            expr_spans: HashMap::new(),
            accumulate: false,
            errors: Vec::new(),
            current_return: Type::Unit,
            loop_depth: 0,
            loop_labels: Vec::new(),
            break_ok: false,
            type_params: HashSet::new(),
            ufcs_sites: HashMap::new(),
            local_callee_sites: HashSet::new(),
            pub_functions: HashSet::new(),
            for_iter_sites: HashMap::new(),
            for_iter_bounded: HashMap::new(),
            derived_fns: HashMap::new(),
            op_sites: HashMap::new(),
            concat_sites: HashSet::new(),
            trait_tparams: HashMap::new(),
            from_impls: HashMap::new(),
            try_conversions: HashMap::new(),
            uint_literal_sites: HashMap::new(),
            builtin_value_sites: HashMap::new(),
            print_show_sites: HashMap::new(),
            default_show_sites: HashMap::new(),
            default_show_fns: Default::default(),
            traits: HashMap::new(),
            methods: HashMap::new(),
            impl_fn_self: HashMap::new(),
            impl_traits: HashSet::new(),
            synthetic_impls: HashSet::new(),
            synthetic_methods: HashSet::new(),
            generic_impls: HashMap::new(),
            current_self: None,
            current_fn_bounds: Vec::new(),
            current_fn_is_root: true,
            key_params_allowed: false,
            derived_eq_hash: HashSet::new(),
            key_bounded_params: HashMap::new(),
            overridden_prelude: HashSet::new(),
            dict_calls: HashMap::new(),
            dyn_coercions: HashMap::new(),
            dyn_dispatch: HashSet::new(),
            dyn_upcasts: HashMap::new(),
            type_defs: HashMap::new(),
            const_defs: HashMap::new(),
            gather: false,
            field_name_pos: std::collections::HashMap::new(),
            type_name_sites: Vec::new(),
            index: SemanticIndex::default(),
            fn_defs: HashMap::new(),
            extern_fns: HashSet::new(),
            ufcs_aliases: HashMap::new(),
            module_bands: Vec::new(),
            capsule_surfaces: HashMap::new(),
            entry_module: String::new(),
            capsule_types: HashMap::new(),
            method_trait: HashMap::new(),
            opaque_types: HashMap::new(),
            current_fn_module: String::new(),
            current_fn_site: None,
            current_fn_is_default_clone: false,
            default_method_modules: HashMap::new(),
            shadowed_free_fns: HashSet::new(),
            root_user_fns: HashSet::new(),
            require_main: true,
            completing: false,
            member_hits: Vec::new(),
        }
    }

    pub(super) fn check_program(&mut self, program: &Program) -> Result<(), TypeError> {
        // El loader deja los alias UFCS de funciones importadas (M11.3b + UFCS cross-module). Se copian
        // aquí, una vez, para usarlos como fallback al resolver `recv.f(...)`.
        if self.ufcs_aliases.is_empty() && !program.ufcs_aliases.is_empty() {
            self.ufcs_aliases = program.ufcs_aliases.clone();
        }
        // Fix §52: las bandas de módulo del loader (inicio → prefijo), para resolver un sitio
        // UFCS contra las funciones PROPIAS de su módulo por posición.
        if self.capsule_surfaces.is_empty() && !program.capsule_surfaces.is_empty() {
            self.capsule_surfaces = program.capsule_surfaces.clone();
            self.capsule_types = program.capsule_types.clone();
            self.entry_module = program.entry_module.clone();
            self.opaque_types = program.opaque_types.clone();
        }
        if self.module_bands.is_empty() && !program.module_bands.is_empty() {
            self.module_bands = program.module_bands.clone();
        }
        // M33a-2: los spans de expresiones que dejó el parser, para que `err()` subraye la
        // expresión completa. (Las posiciones del prelude inyectado no están —se parsea
        // aparte— y degradan a extensión 1; un choque hipotético con ellas solo afectaría
        // al ancho del subrayado, nunca al veredicto.)
        if self.expr_spans.is_empty() && !program.expr_spans.is_empty() {
            self.expr_spans = program.expr_spans.clone();
        }
        // M311 (findings #54): registrar los alias de tipo ANTES de resolver cualquier tipo (las
        // constantes, los campos y las firmas pueden nombrarlos). Nombre único (ni struct/enum/trait),
        // parámetros únicos, y sin ciclos (`type A = [B]; type B = A`): la expansión no terminaría.
        for a in &program.type_aliases {
            let is_type = program.structs.iter().any(|s| s.name == a.name)
                || program.enums.iter().any(|e| e.name == a.name)
                || program.traits.iter().any(|t| t.name == a.name);
            if is_type {
                return Err(self.err(a.line, a.col, format!("'{}' is already a type; it cannot also be a type alias", a.name)));
            }
            self.check_unique_tparams(&a.type_params, &a.name, a.line, a.col)?;
            if self.aliases.insert(a.name.clone(), (a.type_params.clone(), a.target.clone())).is_some() {
                return Err(self.err(a.line, a.col, format!("type alias '{}' declared twice", a.name)));
            }
            if self.gather {
                self.type_defs.entry(a.name.clone()).or_insert((a.line, a.col));
            }
        }
        for a in &program.type_aliases {
            let mut path: Vec<String> = vec![a.name.clone()];
            if self.alias_cycle(&a.target, &mut path) {
                return Err(self.err(a.line, a.col, format!(
                    "type alias '{}' refers to itself (through {}); an alias cannot be recursive",
                    a.name, path.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(" -> ")
                )));
            }
        }
        // M27.5: registrar y validar las constantes de nivel superior. El valor debe ser un literal (o
        // un literal negado) del tipo declarado. Un duplicado o un valor no-literal es error.
        for c in &program.consts {
            self.ensure_type(&c.ty, c.line, c.col)?;
            let declared = self.resolve_type(&c.ty);
            if !is_const_literal(&c.value, &self.consts) {
                return Err(self.err(c.value.line, c.value.col,
                    format!("the value of constant '{}' must be a constant expression: a literal, arithmetic on literals and other constants, or an array/tuple of them", c.name)));
            }
            // M356 (raylb L2): el tipo declarado es el ESPERADO del valor, como en un `let` tipado —
            // `const A: u64 = 5;` coerciona el literal (y lo registra como sitio uint).
            let vt = self.check_expr_expected(&c.value, &declared)?;
            if vt != declared {
                return Err(self.err(c.value.line, c.value.col, format!(
                    "constant '{}' is declared as {} but its value is {}", c.name, declared, vt)));
            }
            if self.consts.insert(c.name.clone(), declared).is_some() {
                return Err(self.err(c.line, c.col, format!("constant '{}' declared twice", c.name)));
            }
            if self.gather {
                self.const_defs.entry(c.name.clone()).or_insert((c.line, c.col));
            }
        }
        // M10.2f: posición de declaración de cada tipo (struct/enum/trait), para hover/ir-a-definición
        // de nombres de tipo. Barato; solo se consulta si `gather`.
        if self.gather {
            for s in &program.structs {
                self.type_defs.entry(s.name.clone()).or_insert((s.line, s.col));
            }
            for e in &program.enums {
                self.type_defs.entry(e.name.clone()).or_insert((e.line, e.col));
            }
            for t in &program.traits {
                self.type_defs.entry(t.name.clone()).or_insert((t.line, t.col));
            }
        }
        // --- Pre-pasada: nombres de los tipos nominales (enum y struct) ---
        // Los nombres de enum se necesitan antes de normalizar cualquier tipo, para
        // reclasificar `Struct(nombre)`→`Enum(nombre)` (`resolve_type`).
        for e in &program.enums {
            if !self.enum_names.insert(e.name.clone()) {
                return Err(self.err(e.line, e.col, format!("enum '{}' declared twice", e.name)));
            }
        }
        for s in &program.structs {
            if self.enum_names.contains(&s.name) {
                return Err(self.err(s.line, s.col, format!("'{}' is already an enum; it cannot also be a struct", s.name)));
            }
        }

        // --- Pre-pasada: parámetros de tipo de cada enum/struct (aridad conocida
        // antes de resolver/validar cualquier tipo que los referencie) ---
        for e in &program.enums {
            self.check_unique_tparams(&e.type_params, &e.name, e.line, e.col)?;
            self.enum_tparams.insert(e.name.clone(), e.type_params.clone());
            self.enum_bounds.insert(e.name.clone(), e.bounds.clone());
        }
        for s in &program.structs {
            self.check_unique_tparams(&s.type_params, &s.name, s.line, s.col)?;
            self.struct_tparams.insert(s.name.clone(), s.type_params.clone());
            self.struct_field_pos.insert(s.name.clone(), s.field_lines.iter().copied().zip(s.field_cols.iter().copied()).collect());
            self.struct_bounds.insert(s.name.clone(), s.bounds.clone());
        }

        // --- Pre-pasada: registrar enums (payload normalizado con T en ámbito) ---
        for e in &program.enums {
            self.type_params = e.type_params.iter().cloned().collect();
            let mut seen = HashSet::new();
            let mut variants = Vec::new();
            for v in &e.variants {
                if !seen.insert(v.name.clone()) {
                    return Err(self.err(v.line, v.col, format!("variant '{}' repeated in enum '{}'", v.name, e.name)));
                }
                let payload: Vec<Type> = v.payload.iter().map(|t| self.resolve_type(t)).collect();
                variants.push((v.name.clone(), payload));
            }
            self.enums.insert(e.name.clone(), variants);
        }

        // --- Pre-pasada: registrar structs (campos con T en ámbito) ---
        for s in &program.structs {
            if self.structs.contains_key(&s.name) {
                return Err(self.err(s.line, s.col, format!("struct '{}' declared twice", s.name)));
            }
            self.type_params = s.type_params.iter().cloned().collect();
            let fields: Vec<(String, Type)> =
                s.fields.iter().map(|(n, t)| (n.clone(), self.resolve_type(t))).collect();
            self.structs.insert(s.name.clone(), fields);
        }

        // M309 (findings #52): un campo `dyn Trait` en un struct se valida ANTES de registrar los
        // traits (que necesitan los tipos) → «trait not declared». Se adelantan solo los NOMBRES
        // (con sus métodos, para la ambigüedad de `dyn A + B`); `register_traits_impls` los
        // registra de verdad después.
        for t in &program.traits {
            self.traits.entry(t.name.clone()).or_insert_with(|| t.methods.clone());
        }
        // M461 (#356): qué tipos de usuario son clave de `Map`, antes de validar los tipos (un
        // campo `Map<Pos, int>` ya lo necesita).
        self.grant_map_keys(program);
        // --- Validar los tipos referenciados (ahora que todos están registrados con
        // su aridad), con los parámetros de cada definición en ámbito ---
        // M396 (rayplay #165): el error de un tipo desconocido señala la VARIANTE o el CAMPO que lo
        // usa, no la cabecera del enum/struct (160 líneas más arriba en el caso real).
        for e in &program.enums {
            self.type_params = e.type_params.iter().cloned().collect();
            self.current_fn_bounds = e.bounds.clone();
            let variants = self.enums.get(&e.name).unwrap_or_else(|| crate::ice!("enum '{}' just registered is not in the table", e.name)).clone();
            for (i, (_, payload)) in variants.iter().enumerate() {
                let (line, col) = e.variants.get(i).map(|v| (v.line, v.col)).unwrap_or((e.line, e.col));
                for t in payload {
                    self.ensure_type(t, line, col)?;
                }
            }
        }
        for s in &program.structs {
            self.type_params = s.type_params.iter().cloned().collect();
            self.current_fn_bounds = s.bounds.clone();
            let fields = self.structs.get(&s.name).unwrap_or_else(|| crate::ice!("struct '{}' just registered is not in the table", s.name)).clone();
            for (i, (_, ty)) in fields.iter().enumerate() {
                let (line, col) = s.field_type_pos.get(i).copied().unwrap_or((s.line, s.col));
                self.ensure_type(ty, line, col)?;
            }
        }
        // M311: el destino de cada alias se valida con sus parámetros en ámbito (los usos solo
        // comprueban la aridad: `ensure_type`).
        self.current_fn_bounds = Vec::new();
        // Un alias no declara bounds: su parámetro puede ser clave y lo valida cada USO, que
        // se expande al `Map<…>` concreto (o al `P: MapKey` de quien lo usa).
        self.key_params_allowed = true;
        for a in &program.type_aliases {
            self.type_params = a.type_params.iter().cloned().collect();
            let checked = self.ensure_type(&a.target, a.line, a.col);
            if checked.is_err() {
                self.key_params_allowed = false;
            }
            checked?;
        }
        self.key_params_allowed = false;
        self.type_params.clear();

        // --- Pre-pasada (M9): registrar traits y validar impls ---
        // Debe ir tras registrar los tipos (para validar el objetivo del impl y comparar
        // firmas con `resolve_type`) y ANTES de registrar las firmas de funciones (los
        // métodos manglados ya están en `program.functions`) y de verificar cuerpos (que
        // pueden llamar métodos de trait vía la tabla `methods`).
        self.register_traits_impls(program)?;
        self.check_supertraits(program)?;

        // M9.4: validar los bounds de los parámetros de tipo de struct/enum (ya conocidos los
        // traits). Cada bound debe acotar un parámetro real con un trait existente.
        for s in &program.structs {
            self.check_type_def_bounds(&s.name, &s.type_params, &s.bounds, "struct", s.line, s.col)?;
            self.type_params = s.type_params.iter().cloned().collect();
            let ba = self.resolve_bound_args(&s.bounds, &s.bound_args, s.line, s.col)?;
            self.struct_bound_args.insert(s.name.clone(), ba);
        }
        for e in &program.enums {
            self.check_type_def_bounds(&e.name, &e.type_params, &e.bounds, "enum", e.line, e.col)?;
            self.type_params = e.type_params.iter().cloned().collect();
            let ba = self.resolve_bound_args(&e.bounds, &e.bound_args, e.line, e.col)?;
            self.enum_bound_args.insert(e.name.clone(), ba);
        }
        self.type_params.clear();

        // M288: hover/ir-a-definición de los nombres de tipo escritos en ANOTACIONES (params,
        // retornos, `let x: T`, campos, payloads, `dyn A`). El AST `Type` no lleva posición; los
        // sitios los deja el parser en `type_name_sites` y se vuelcan aquí, cuando ya se sabe si el
        // nombre es struct/enum/trait (y dónde se declara). Un nombre que no es ninguno (parámetro
        // de tipo, `Map`/`Channel`, un typo) no registra nada: el hover cae a su fallback.
        if self.gather {
            self.record_type_name_sites();
        }

        // --- Pre-pasada: registrar firmas (con tipos normalizados) ---
        for f in &program.functions {
            if self.functions.contains_key(&f.name) {
                return Err(self.err(f.line, f.col, format!("function '{}' declared twice", f.name)));
            }
            // Los parámetros de tipo de ESTA función están en ámbito al resolver su
            // firma: así `x: T` se normaliza a `Var("T")` en vez de `Struct("T")`.
            self.type_params = f.type_params.iter().cloned().collect();
            // M9.2: validar los bounds —cada uno acota un parámetro de tipo real con un
            // trait existente—. La firma guarda los bounds para verificar las llamadas.
            self.check_bounds(f)?;
            let bound_args = self.resolve_bound_args(&f.bounds, &f.bound_args, f.line, f.col)?;
            let sig = FnSig {
                type_params: f.type_params.clone(),
                params: f.params.iter().map(|p| self.resolve_type(&p.ty)).collect(),
                ret: self.resolve_type(&f.return_type),
                bounds: f.bounds.clone(),
                bound_args,
            };
            self.functions.insert(f.name.clone(), sig);
            if f.is_pub {
                self.pub_functions.insert(f.name.clone());
            }
            // M344 (R13): las funciones del usuario en el módulo de ENTRADA (peladas y antes de la
            // banda del prelude), para que no sean visibles por su nombre pelado desde otro módulo.
            if !f.name.contains("::") && !f.name.contains('#') && f.line < crate::prelude::LINE_BASE {
                self.root_user_fns.insert(f.name.clone());
            }
            // M10.2b: posición de declaración (para ir-a-definición). Solo al recolectar.
            if self.gather {
                self.fn_defs.insert(f.name.clone(), (f.line, f.col));
            }
        }
        self.type_params.clear();

        // M41: registrar las funciones externas (FFI) como llamables. Cada una es una firma sin cuerpo;
        // se valida que sus tipos sean marshalables (primitivos en M41.1) y se registra en la tabla de
        // firmas para que `nombre(args)` typee como una llamada ordinaria. Los motores despachan a `ffi`.
        for e in &program.externs {
            if self.functions.contains_key(&e.name) {
                return Err(self.err(e.line, e.col, format!(
                    "'{}' is already declared (collision between a function and an 'extern fn')", e.name)));
            }
            // Paridad de aridad entre motores: el catálogo de la VM llega hasta MAX_ARITY, y el
            // nativo (que emitiría cualquier aridad) se somete al MISMO límite aquí — un extern
            // fuera de rango no compila en ningún motor, en vez de fallar en runtime solo en la VM.
            if e.params.len() > crate::ffi::MAX_ARITY {
                return Err(self.err(e.line, e.col, format!(
                    "'extern fn {}' has {} parameters; the FFI supports arity 0..={}",
                    e.name, e.params.len(), crate::ffi::MAX_ARITY)));
            }
            for p in &e.params {
                self.ensure_type(&p.ty, p.line, p.col)?;
                let pt = self.resolve_type(&p.ty);
                // IDEAS §131: un parámetro de tipo función es un callback C→raylang.
                if let Type::Fn(cb_params, cb_ret) = &pt {
                    if let Err(reason) = crate::ffi::callback_sig(cb_params, cb_ret) {
                        return Err(self.err(p.line, p.col, format!(
                            "the callback parameter '{}' of 'extern fn {}': {}", p.name, e.name, reason)));
                    }
                    // Una `extern` de un bloque `blocking` corre en un hilo del pool: el callback
                    // se llamaría desde un hilo que no es el de la fibra.
                    if e.blocking {
                        return Err(self.err(p.line, p.col, format!(
                            "'extern fn {}' is declared in a 'blocking' block and cannot take a callback (it would be called from another thread)",
                            e.name)));
                    }
                    continue;
                }
                if crate::ffi::ckind(&pt).is_none() || matches!(pt, Type::Unit) {
                    return Err(self.err(p.line, p.col, format!(
                        "the type {} of parameter '{}' of 'extern fn {}' is not FFI-marshalable (int, u64, float, bool, string, bytes, ptr, Option<ptr>)",
                        pt, p.name, e.name)));
                }
            }
            let ret = self.resolve_type(&e.return_type);
            if crate::ffi::ret_ckind(&ret).is_none() {
                return Err(self.err(e.line, e.col, format!(
                    "the return type {} of 'extern fn {}' is not FFI-marshalable (int, float, bool, unit; a char* return is declared Option<bytes> or Option<string>)",
                    ret, e.name)));
            }
            let sig = FnSig {
                type_params: Vec::new(),
                params: e.params.iter().map(|p| self.resolve_type(&p.ty)).collect(),
                ret,
                bounds: Vec::new(),
                bound_args: Vec::new(),
            };
            self.functions.insert(e.name.clone(), sig);
            self.extern_fns.insert(e.name.clone());
        }

        // 'main' es obligatoria (DESIGN.md §11): sin parámetros y con retorno int o unit. El LSP
        // desactiva `require_main` al analizar un archivo de módulo (submódulo sin `main`).
        match self.functions.get("main") {
            None if self.require_main => {
                return Err(self.err(1, 1, "missing entry function 'main'".into()));
            }
            None => {}
            Some(sig) => {
                if !sig.params.is_empty() {
                    return Err(self.err(1, 1, "'main' must not take parameters".into()));
                }
                if sig.ret != Type::Int && sig.ret != Type::Unit {
                    return Err(self.err(1, 1, format!("'main' must return int or unit, not {}", sig.ret)));
                }
            }
        }

        // --- M10.1: validar las anotaciones (conjunto cerrado conocido) ---
        self.check_annotations(program)?;

        // --- Verificación de cada función ---
        // M270: qué funciones del prelude tienen alias (`x#prelude`) porque la raíz las redefinió.
        self.overridden_prelude = program.functions.iter()
            .filter_map(|f| f.name.strip_suffix("#prelude").map(str::to_string))
            .collect();
        for f in &program.functions {
            let depth = self.scopes.len();
            self.current_fn_is_root = !f.name.contains("::") && !f.name.contains('#') && f.line < crate::prelude::LINE_BASE;
            // El módulo de la función (rayhotel #486). Una función: el de su nombre global. Un
            // método de un `impl` ESCRITO A MANO: el módulo donde está el `impl`, por su
            // posición — no el del tipo: `impl Peek for shop.Invoice` en `main.ray` está fuera
            // de la cápsula aunque el método se llame `shop::model::Invoice#peek`. Un método de
            // `@derive` no tiene línea propia y es código del módulo del tipo: por su nombre.
            let owner = f.name.split('#').next().unwrap_or(&f.name);
            // Un método por defecto heredado: su cuerpo es código del módulo del TRAIT (su clon
            // tampoco tiene línea propia).
            self.current_fn_is_default_clone = self.default_method_modules.contains_key(&f.name);
            self.current_fn_module = if let Some(module) = self.default_method_modules.get(&f.name) {
                module.clone()
            } else if f.name.contains('#') && !self.synthetic_methods.contains(&f.name) {
                self.site_module(f.line).to_string()
            } else {
                owner.rsplit_once("::").map(|(m, _)| m.to_string()).unwrap_or_default()
            };
            self.current_fn_site = Some(if self.current_fn_module.is_empty() { self.entry_module.clone() } else { self.current_fn_module.clone() });
            if let Err(e) = self.check_function(f) {
                let e = self.derive_error(&f.name, e);
                if !self.accumulate {
                    return Err(e);
                }
                // M33c: un cuerpo fallido no contamina al siguiente — `check_function` ya
                // restaura type_params/current_self/bounds incluso en error; los ámbitos
                // que el cuerpo dejó a medias se truncan aquí.
                self.scopes.truncate(depth);
                self.errors.push(e);
                if self.errors.len() >= MAX_ERRORS {
                    break;
                }
            }
        }
        self.current_fn_site = None;
        self.current_fn_is_default_clone = false;
        Ok(())
    }

    /// Valida las anotaciones (M10.1): cada una debe ser **conocida** y estar bien
    /// colocada. `@test` solo en funciones `() -> bool` o `() -> unit` (M13.2b). (`@derive` en M10.1b.)
    pub(super) fn check_annotations(&self, program: &Program) -> Result<(), TypeError> {
        for f in &program.functions {
            for a in &f.annotations {
                match a.name.as_str() {
                    "test" => {
                        if !a.args.is_empty() {
                            return Err(self.err(a.line, a.col, "'@test' takes no arguments".into()));
                        }
                        if !f.params.is_empty() {
                            return Err(self.err(a.line, a.col, format!(
                                "the '@test' test function '{}' must not take parameters", f.name
                            )));
                        }
                        // M13.2b: una prueba puede devolver `bool` (pasa si es `true`) o `unit`
                        // (pasa si no dispara ningún `assert`/`panic`). El runner distingue ambos.
                        let ret = self.resolve_type(&f.return_type);
                        if ret != Type::Bool && ret != Type::Unit {
                            return Err(self.err(a.line, a.col, format!(
                                "an '@test' function must return bool or unit, not {}", f.return_type
                            )));
                        }
                    }
                    // `@derive` solo tiene sentido sobre tipos (genera su `impl`).
                    "derive" => return Err(self.err(a.line, a.col, "'@derive' is only allowed on a struct or enum".into())),
                    other => return Err(self.err(a.line, a.col, format!("unknown annotation: '@{}'", other))),
                }
            }
        }
        let type_items = program.structs.iter().map(|s| &s.annotations)
            .chain(program.enums.iter().map(|e| &e.annotations));
        for anns in type_items {
            for a in anns {
                match a.name.as_str() {
                    // `@derive` ya se validó y generó en `generate_eq_derives` (antes de
                    // `check_program`); aquí solo se acepta como conocida.
                    "derive" => {}
                    "test" => return Err(self.err(a.line, a.col, "'@test' is only allowed on functions".into())),
                    other => return Err(self.err(a.line, a.col, format!("unknown annotation: '@{}'", other))),
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_function(&mut self, f: &Function) -> Result<(), TypeError> {
        // Los parámetros de tipo de la función entran en ámbito mientras se verifica
        // su firma y su cuerpo (M6): `Var("T")` es un tipo válido y opaco aquí.
        let mut seen = HashSet::new();
        for tp in &f.type_params {
            if !seen.insert(tp.clone()) {
                return Err(self.err(f.line, f.col, format!("type parameter '{}' repeated in '{}'", tp, f.name)));
            }
        }
        self.type_params = seen;
        // M9: si es un método de impl (manglado), pon su tipo implementador como `Self`
        // en ámbito mientras se verifica el cuerpo (para anotaciones `Self` internas).
        self.current_self = self.impl_fn_self.get(&f.name).cloned();
        // M9.2: los bounds de esta función en ámbito, para resolver `x.metodo()` con
        // `x: T` acotado y para reenviar diccionarios.
        self.current_fn_bounds = f.bounds.clone();
        self.current_bound_args = self.functions.get(&f.name).map(|s| s.bound_args.clone()).unwrap_or_default();
        for p in &f.params {
            self.ensure_type(&p.ty, p.line, p.col)?;
        }
        self.ensure_type(&f.return_type, f.line, f.col)?;
        let r = self.check_fn_body(&f.params, &f.return_type, &f.body, f.line, f.col, &format!("'{}'", f.name));
        self.current_self = None;
        self.current_fn_bounds = Vec::new();
        self.current_bound_args = Vec::new();
        self.type_params.clear();
        r
    }

    /// Valida los bounds de una función (M9.2): cada `(parámetro, trait)` debe acotar un
    /// parámetro de tipo declarado por la función, con un trait existente.
    pub(super) fn check_bounds(&self, f: &Function) -> Result<(), TypeError> {
        for (tp, tr) in &f.bounds {
            if !f.type_params.contains(tp) {
                return Err(self.err(f.line, f.col, format!(
                    "the bound '{}: {}' does not constrain any type parameter of '{}'", tp, tr, f.name
                )));
            }
            if !self.traits.contains_key(tr) {
                return Err(self.err(f.line, f.col, format!(
                    "trait '{}' not declared (in the bound of '{}')", tr, f.name
                )));
            }
        }
        Ok(())
    }

    /// raysolve #357: valida y resuelve los argumentos de tipo de los bounds (`S: Source<V>`). Un
    /// bound sobre un trait genérico lleva exactamente sus argumentos; sobre uno sin parámetros,
    /// ninguno. Los parámetros de tipo del dueño deben estar ya en `self.type_params`.
    pub(super) fn resolve_bound_args(&self, bounds: &[(String, String)], bound_args: &BoundArgs, line: usize, col: usize)
        -> Result<BoundArgs, TypeError>
    {
        let mut out = Vec::new();
        for (tp, tr) in bounds {
            let want = self.trait_tparams.get(tr).map_or(0, |t| t.len());
            let args = bound_args_of(bound_args, tp, tr);
            if args.len() != want {
                return Err(self.err(line, col, if args.is_empty() {
                    format!("the trait '{tr}' takes {want} type parameter(s): write the bound as '{tp}: {tr}<…>'")
                } else {
                    format!("the trait '{tr}' takes {want} type parameter(s), but the bound '{tp}: {tr}<…>' passes {}", args.len())
                }));
            }
            if args.is_empty() {
                continue;
            }
            for a in args {
                self.ensure_type(a, line, col)?;
            }
            out.push((tp.clone(), tr.clone(), args.iter().map(|a| self.resolve_type(a)).collect()));
        }
        Ok(out)
    }

    /// raysolve #357: con qué argumentos implementa `concrete` el trait genérico `tr`. Un
    /// parámetro de tipo del llamador responde con su propio bound; un tipo concreto, con su
    /// impl (hay uno por tipo). `None` si el trait no es genérico o el tipo no lo implementa.
    pub(super) fn trait_args_for(&self, concrete: &Type, tr: &str) -> Option<Vec<Type>> {
        if let Type::Var(u) = concrete {
            let a = bound_args_of(&self.current_bound_args, u, tr);
            return if a.is_empty() { None } else { Some(a.to_vec()) };
        }
        let key = type_key_of(concrete)?;
        let (target, args) = self.impl_trait_args.get(&(key, tr.to_string()))?;
        let mut s = HashMap::new();
        unify(target, concrete, &mut s).ok()?;
        Some(args.iter().map(|a| subst(a, &s)).collect())
    }

    /// raysolve #357: casa los argumentos de cada bound genérico con los del impl del tipo al que
    /// resolvió su parámetro. Fija los parámetros de tipo que solo aparecen en el bound (`V` de
    /// `fn first<V, S: Source<V>>(s: S)`) y rechaza el que no casa. Un parámetro aún sin resolver
    /// se salta: se llama antes y después de los argumentos que esperan inferencia.
    pub(super) fn unify_bound_args(&self, bound_args: &BoundArgs, sigma: &mut HashMap<String, Type>, label: &str, line: usize, col: usize)
        -> Result<(), TypeError>
    {
        // Una vuelta por bound alcanza el punto fijo cuando uno alimenta a otro (`S: A<V>, V: B<W>`).
        for _ in 0..bound_args.len() {
            for (tp, tr, args) in bound_args {
                let Some(concrete) = sigma.get(tp).cloned() else { continue };
                let Some(have) = self.trait_args_for(&concrete, tr) else { continue };
                for (want, got) in args.iter().zip(&have) {
                    if unify(want, got, sigma).is_err() {
                        let show = |ts: &[Type]| ts.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", ");
                        let wanted: Vec<Type> = args.iter().map(|a| subst(a, sigma)).collect();
                        return Err(self.err(line, col, format!(
                            "{concrete} implements '{tr}<{}>', but {label} requires '{tp}: {tr}<{}>'", show(&have), show(&wanted)
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// Valida los bounds de un struct/enum (M9.4): cada `(parámetro, trait)` debe acotar un
    /// parámetro de tipo declarado por el tipo, con un trait existente. (Análogo a `check_bounds`.)
    pub(super) fn check_type_def_bounds(&self, name: &str, type_params: &[String], bounds: &[(String, String)],
        kind: &str, line: usize, col: usize) -> Result<(), TypeError>
    {
        for (tp, tr) in bounds {
            if !type_params.contains(tp) {
                return Err(self.err(line, col, format!(
                    "the bound '{}: {}' does not constrain any type parameter of the {} '{}'", tp, tr, kind, name
                )));
            }
            if !self.traits.contains_key(tr) {
                return Err(self.err(line, col, format!(
                    "trait '{}' not declared (in the bound of the {} '{}')", tr, kind, name
                )));
            }
        }
        Ok(())
    }

    /// ¿El tipo `concrete` satisface el bound `trait_name`? (M9.2/M9.4). Dos vías: un parámetro de
    /// tipo rígido del llamador que ya declara el mismo bound, o un tipo concreto con impl del trait.
    /// Es la misma lógica de satisfacción que usa `dict_for` para elegir el diccionario.
    pub(super) fn satisfies_bound(&self, concrete: &Type, trait_name: &str) -> bool {
        if let Type::Var(u) = concrete {
            return self.current_fn_bounds.iter().any(|(bp, tr)| bp == u && tr == trait_name);
        }
        // `MapKey` es estructural: una tupla o un `Option` de claves también lo cumplen.
        if trait_name == MAP_KEY_TRAIT {
            return match concrete {
                Type::Tuple(ts) => ts.iter().all(|t| self.satisfies_bound(t, trait_name)),
                Type::Enum(n, args) if n == "Option" && args.len() == 1 => self.satisfies_bound(&args[0], trait_name),
                Type::Struct(n, args) | Type::Enum(n, args) => {
                    args.is_empty() && self.impl_traits.contains(&(n.clone(), trait_name.to_string()))
                }
                other => is_primitive_key(other),
            };
        }
        match type_key_of(concrete) {
            Some(key) => self.impl_traits.contains(&(key, trait_name.to_string())),
            None => false,
        }
    }

    /// raysolve #357: cada supertrait debe existir, y quien implementa un trait con supertraits
    /// debe implementarlos también (para un impl genérico, con sus propios bounds en vista).
    pub(super) fn check_supertraits(&mut self, program: &Program) -> Result<(), TypeError> {
        for t in &program.traits {
            for sup in &t.supertraits {
                if !self.traits.contains_key(sup) {
                    return Err(self.err(t.line, t.col, format!("the supertrait '{}' of '{}' is not a declared trait", sup, t.name)));
                }
                if sup == &t.name {
                    return Err(self.err(t.line, t.col, format!("trait '{}' cannot be its own supertrait", t.name)));
                }
            }
        }
        for imp in &program.impls {
            let Some(def) = program.traits.iter().find(|t| t.name == imp.trait_name) else { continue };
            if def.supertraits.is_empty() {
                continue;
            }
            self.type_params = imp.type_params.iter().cloned().collect();
            let saved = std::mem::replace(&mut self.current_fn_bounds, imp.bounds.clone());
            let target = self.resolve_type(&imp.target);
            let missing = def.supertraits.iter().find(|sup| !self.satisfies_bound(&target, sup)).cloned();
            self.current_fn_bounds = saved;
            self.type_params.clear();
            if let Some(sup) = missing {
                return Err(self.err(imp.line, imp.col, format!(
                    "the impl of '{}' for {} requires an impl of its supertrait '{}'", imp.trait_name, target, sup
                )));
            }
        }
        Ok(())
    }

    /// Registra los traits y valida los impls (M9.1). Construye `self.traits` (firmas),
    /// `self.methods` (`(tipo, método)` → función manglada, para la resolución por punto)
    /// e `self.impl_fn_self` (función manglada → tipo implementador, para `current_self`).
    pub(super) fn register_traits_impls(&mut self, program: &Program) -> Result<(), TypeError> {
        // 1) Traits: nombres únicos (no chocan con tipos ni funciones) y métodos únicos. (Los
        // nombres ya pueden estar en `self.traits` por la pre-pasada de M310: la unicidad se
        // comprueba contra los vistos en ESTA pasada.)
        let mut seen_traits: HashSet<&str> = HashSet::new();
        for t in &program.traits {
            if self.structs.contains_key(&t.name) || self.enum_names.contains(&t.name) {
                return Err(self.err(t.line, t.col, format!("'{}' is already a type; it cannot also be a trait", t.name)));
            }
            if !seen_traits.insert(&t.name) {
                return Err(self.err(t.line, t.col, format!("trait '{}' declared twice", t.name)));
            }
            let mut seen = HashSet::new();
            for m in &t.methods {
                if !seen.insert(m.name.clone()) {
                    return Err(self.err(m.line, m.col, format!("method '{}' repeated in trait '{}'", m.name, t.name)));
                }
            }
            self.traits.insert(t.name.clone(), t.methods.clone());
            self.trait_tparams.insert(t.name.clone(), t.type_params.clone());
        }

        // 2) Impls: validar contra su trait y poblar las tablas de resolución.
        for imp in &program.impls {
            let trait_methods = match self.traits.get(&imp.trait_name) {
                Some(ms) => ms.clone(),
                // raydata #203: `ToJson` es el único derivable que no está en el preludio.
                None if imp.trait_name == "ToJson" => return Err(self.err(imp.line, imp.col,
                    "trait 'ToJson' not declared: it lives in std/json, import it with `from std/json import ToJson;`".to_string())),
                None => return Err(self.err(imp.line, imp.col, format!("trait '{}' not declared", imp.trait_name))),
            };
            // M9.2b: los parámetros de tipo del impl entran en ámbito mientras se resuelve el
            // objetivo y se comparan las firmas, para que `Caja<T>` y un parámetro `x: T`
            // normalicen `T` a `Var` (en vez de `Struct("T")`). Se limpia al terminar el bucle.
            self.type_params = imp.type_params.iter().cloned().collect();
            // M40.2: los parámetros de tipo del TRAIT también entran en ámbito, para que
            // `resolve_type` normalice `T` (en `Option<T>` del método del trait) a `Var` y la σ del
            // trait (`T`→`int`) lo sustituya al comparar las firmas de un `impl Iterator<int>`.
            let ttp = self.trait_tparams.get(&imp.trait_name).cloned().unwrap_or_default();
            self.type_params.extend(ttp);
            self.check_impl_bounds(imp)?;
            let target = self.resolve_type(&imp.target);
            self.ensure_impl_target(&target, &imp.type_params, imp.line, imp.col)?;
            let key = type_key_of(&target).unwrap_or_else(|| crate::ice!("the validated impl target has no type key"));

            // M28.2: impl de un trait con parámetros de tipo (`impl From<S> for E`). Se registra
            // como una **conversión** —no en la tabla de despacho por punto (el método `from` no
            // tiene `self`)—. La consume el operador `?` (`check_try`).
            if is_typed_trait_impl(imp) {
                self.register_typed_trait_impl(imp, &target, &key)?;
                continue;
            }

            // raysolve #357: con qué argumentos implementa este tipo el trait genérico.
            let want = self.trait_tparams.get(&imp.trait_name).map_or(0, |t| t.len());
            if imp.trait_args.len() != want {
                return Err(self.err(imp.line, imp.col, format!(
                    "the trait '{}' takes {} type parameter(s), but the impl passes {}",
                    imp.trait_name, want, imp.trait_args.len()
                )));
            }
            if want > 0 {
                let args: Vec<Type> = imp.trait_args.iter().map(|t| self.resolve_type(t)).collect();
                self.impl_trait_args.insert((key.clone(), imp.trait_name.clone()), (target.clone(), args));
            }

            // Registrar el impl genérico (para `dict_for`: diccionarios anidados).
            if !imp.type_params.is_empty() {
                self.generic_impls.insert(
                    (key.clone(), imp.trait_name.clone()),
                    GenImpl {
                        type_params: imp.type_params.clone(),
                        target: target.clone(),
                        bounds: imp.bounds.clone(),
                        bound_args: self.resolve_bound_args(&imp.bounds, &imp.bound_args, imp.line, imp.col)?,
                    },
                );
            }

            // Nombres del impl sin repetir.
            let mut impl_names = HashSet::new();
            for m in &imp.methods {
                if !impl_names.insert(m.name.clone()) {
                    return Err(self.err(m.line, m.col, format!("method '{}' implemented twice", m.name)));
                }
            }
            // Cobertura: no faltan métodos del trait... salvo los que tienen cuerpo por
            // defecto (M9.3a), que se heredan.
            for tm in &trait_methods {
                if !impl_names.contains(&tm.name) && tm.default_body.is_none() {
                    return Err(self.err(imp.line, imp.col, format!(
                        "the impl of '{}' for {} does not implement method '{}'", imp.trait_name, target, tm.name
                    )));
                }
            }
            // σ del trait (M40.2): sus parámetros de tipo → los argumentos del impl (`T`→`int` para
            // `impl Iterator<int>`). Vacío para un trait ordinario (M9) → sin efecto.
            let trait_tp = self.trait_tparams.get(&imp.trait_name).cloned().unwrap_or_default();
            let trait_sigma: HashMap<String, Type> = trait_tp
                .into_iter()
                .zip(imp.trait_args.iter().map(|t| self.resolve_type(t)))
                .collect();
            // ...ni sobran (cada método del impl pertenece al trait), y las firmas casan.
            for m in &imp.methods {
                let tm = match trait_methods.iter().find(|tm| tm.name == m.name) {
                    Some(tm) => tm,
                    None => return Err(self.err(m.line, m.col, format!(
                        "the trait '{}' does not declare a method '{}'", imp.trait_name, m.name
                    ))),
                };
                self.check_method_sig(tm, m, &target, &trait_sigma)?;
                let mangled = mangle(&key, &m.name);
                if self.methods.contains_key(&(key.clone(), m.name.clone())) {
                    return Err(self.err(m.line, m.col, format!(
                        "method '{}' ambiguous for {}: an impl already provides it", m.name, target
                    )));
                }
                self.methods.insert((key.clone(), m.name.clone()), mangled.clone());
                self.method_trait.insert(mangled.clone(), imp.trait_name.clone());
                // #360: los métodos de un `@derive` (sintético, fuera del prelude) recuerdan su
                // anotación para re-anclar un error de su cuerpo generado.
                if imp.synthetic && imp.line < crate::prelude::LINE_BASE {
                    self.derived_fns.insert(mangled.clone(), (imp.line, imp.col, imp.trait_name.clone(), target.clone()));
                }
                self.impl_fn_self.insert(mangled, target.clone());
            }
            // M9.3a: los métodos por defecto no redefinidos también van a la tabla de
            // resolución (su función sintetizada se inyectó en el paso 0c).
            for tm in &trait_methods {
                if tm.default_body.is_some() && !impl_names.contains(&tm.name) {
                    let mangled = mangle(&key, &tm.name);
                    if self.methods.contains_key(&(key.clone(), tm.name.clone())) {
                        return Err(self.err(imp.line, imp.col, format!(
                            "method '{}' ambiguous for {}: an impl already provides it", tm.name, target
                        )));
                    }
                    self.methods.insert((key.clone(), tm.name.clone()), mangled.clone());
                    self.method_trait.insert(mangled.clone(), imp.trait_name.clone());
                    let trait_module = imp.trait_name.rsplit_once("::").map(|(m, _)| m.to_string()).unwrap_or_default();
                    self.default_method_modules.insert(mangled.clone(), trait_module);
                    self.impl_fn_self.insert(mangled, target.clone());
                }
            }
            // #356: `MapKey` lo concede el lenguaje (el runtime compara las claves por
            // estructura); un impl a mano prometería una igualdad que el `Map` no usa.
            if imp.trait_name == MAP_KEY_TRAIT && imp.line < crate::prelude::LINE_BASE {
                return Err(self.err(imp.line, imp.col, format!(
                    "'{MAP_KEY_TRAIT}' cannot be implemented by hand: it is granted to int/string/char/bool/bytes, to tuples and Options of keys, and to types with @derive(Eq, Hash) whose fields are Map keys"
                )));
            }
            // Registrar que este tipo implementa este trait (M9.2: verificación de bounds).
            if imp.synthetic {
                self.synthetic_impls.insert((key.clone(), imp.trait_name.clone()));
                // Sus métodos, por nombre global: son código del módulo del TIPO (ver
                // `current_fn_module`).
                for m in &imp.methods {
                    self.synthetic_methods.insert(format!("{}#{}", key, m.name));
                }
            }
            self.impl_traits.insert((key, imp.trait_name.clone()));
        }
        self.type_params.clear();
        Ok(())
    }

    /// M28.2: registra un `impl` de un trait con parámetros de tipo. Hoy solo `From<S>` tiene
    /// semántica (la consume el operador `?`): valida la firma `fn convert(origen: S) -> Self` y
    /// guarda la conversión `(origen, destino) → función manglada`. Otros traits con parámetros
    /// de tipo se aceptan sintácticamente pero aún no hacen nada (diferido).
    pub(super) fn register_typed_trait_impl(&mut self, imp: &ImplBlock, target: &Type, key: &str) -> Result<(), TypeError> {
        let tparams = self.trait_tparams.get(&imp.trait_name).cloned().unwrap_or_default();
        if imp.trait_args.len() != tparams.len() {
            return Err(self.err(imp.line, imp.col, format!(
                "the trait '{}' takes {} type parameter(s), but the impl passes {}",
                imp.trait_name, tparams.len(), imp.trait_args.len()
            )));
        }
        if imp.trait_name != "From" {
            return Ok(()); // otros traits con parámetros de tipo: sin semántica todavía
        }
        // `From<S> for E` exige `fn convert(origen: S) -> E` (sin `self`).
        let src = self.resolve_type(&imp.trait_args[0]);
        let src_key = match type_key_of(&src) {
            Some(k) => k,
            None => return Err(self.err(imp.line, imp.col,
                "the source type of 'From' does not support conversion".into())),
        };
        let m = match imp.methods.iter().find(|m| m.name == "convert") {
            Some(m) => m,
            None => return Err(self.err(imp.line, imp.col, format!(
                "the impl of 'From' for {} does not implement method 'convert'", target))),
        };
        if m.params.len() != 1 {
            return Err(self.err(m.line, m.col,
                "'convert' takes exactly one parameter (the source value), without 'self'".into()));
        }
        let got_param = self.resolve_type(&m.params[0].ty);
        if got_param != src {
            return Err(self.err(m.params[0].line, m.params[0].col, format!(
                "the parameter of 'convert' is {}, but 'From<{}>' requires {}", got_param, src, src)));
        }
        let got_ret = self.resolve_type(&subst_self(&m.return_type, target));
        if &got_ret != target {
            return Err(self.err(m.line, m.col, format!(
                "'convert' must return {} (the target type), not {}", target, got_ret)));
        }
        self.from_impls.insert((src_key.clone(), key.to_string()), mangle_from(key, &src_key));
        Ok(())
    }

    /// Valida los bounds de un **impl genérico** (M9.2b): cada bound acota un parámetro de
    /// tipo declarado por el impl con un trait existente. (Reusa la idea de `check_bounds`
    /// para funciones, pero sobre los parámetros del impl.)
    pub(super) fn check_impl_bounds(&self, imp: &ImplBlock) -> Result<(), TypeError> {
        for (tp, trait_name) in &imp.bounds {
            if !imp.type_params.contains(tp) {
                return Err(self.err(imp.line, imp.col, format!(
                    "the bound '{}: {}' mentions a type parameter the impl does not declare", tp, trait_name
                )));
            }
            if !self.traits.contains_key(trait_name) {
                return Err(self.err(imp.line, imp.col, format!(
                    "the bound '{}: {}' uses an undeclared trait", tp, trait_name
                )));
            }
        }
        Ok(())
    }

    /// Valida el objetivo de un `impl` (`target` ya resuelto) según sus parámetros de tipo:
    /// - **concreto** (`type_params` vacío, M9.1): struct/enum/primitivo conocido **no
    ///   genérico** (las instancias especializadas como `Caja<int>` se difieren);
    /// - **genérico** (M9.2b): `Caja<T>` cuyos argumentos son **exactamente** los parámetros
    ///   de tipo del impl (cada uno un `Var` distinto), y cuya aridad casa con la del tipo.
    pub(super) fn ensure_impl_target(&self, target: &Type, type_params: &[String], line: usize, col: usize) -> Result<(), TypeError> {
        // Primitivos + bytes: solo como objetivo concreto (sin parámetros de tipo). M48.4 añade `bytes`.
        if matches!(target, Type::Int | Type::Float | Type::Bool | Type::String | Type::Char | Type::Bytes | Type::UInt(_)) {
            if type_params.is_empty() {
                return Ok(());
            }
            return Err(self.err(line, col, "a primitive type is not generic: it does not take type parameters in the impl".into()));
        }
        // M48.4: constructores incorporados `[T]` (aridad 1) y `Map<K,V>` (aridad 2). Siempre genéricos,
        // como `Caja<T>` (M9.2b): solo impls PLENAMENTE genéricos (`impl<T> ... for [T]`, no `[int]`),
        // con cada argumento un `Var` distinto de los propios parámetros del impl.
        let builtin_ctor: Option<(&str, Vec<&Type>)> = match target {
            Type::Array(e) => Some(("[]", vec![e.as_ref()])),
            Type::Map(k, v) => Some(("Map", vec![k.as_ref(), v.as_ref()])),
            _ => None,
        };
        if let Some((name, args)) = builtin_ctor {
            if type_params.len() != args.len() {
                return Err(self.err(line, col, format!(
                    "'{}' expects {} type parameter(s), the impl declares {}", name, args.len(), type_params.len())));
            }
            let mut seen = HashSet::new();
            let valid = args.iter().all(|a|
                matches!(a, Type::Var(n) if type_params.contains(n) && seen.insert(n.clone())));
            if !valid {
                return Err(self.err(line, col, format!(
                    "the impl of a built-in type must apply to its own distinct type parameters, e.g. 'impl<T> ... for [T]' or 'impl<K, V> ... for Map<K, V>'")));
            }
            return Ok(());
        }
        let (name, args) = match target {
            Type::Struct(n, a) | Type::Enum(n, a) => (n, a),
            _ => return Err(self.err(line, col, "a trait can only be implemented for a struct, enum or primitive".into())),
        };
        // Un struct desconocido sigue siendo `Struct` tras resolver (un enum conocido ya sería
        // `Enum`); rechazarlo aquí.
        if matches!(target, Type::Struct(_, _)) && !self.structs.contains_key(name) {
            return Err(self.err(line, col, format!("cannot implement for an unknown type: '{}'", name)));
        }
        let arity = self.struct_tparams.get(name).or_else(|| self.enum_tparams.get(name)).map_or(0, Vec::len);
        if type_params.is_empty() {
            // Impl concreto: el tipo objetivo no puede ser genérico.
            if arity != 0 {
                return Err(self.err(line, col, format!(
                    "'{name}' is generic: declare its parameters in the impl, e.g. 'impl<T> ... for {name}<T>' (M9.2b)"
                )));
            }
            return Ok(());
        }
        // Impl genérico (M9.2b): aridad y forma del objetivo.
        if arity != type_params.len() {
            return Err(self.err(line, col, format!(
                "'{}' expects {} type parameter(s), the impl declares {}", name, arity, type_params.len()
            )));
        }
        let mut seen = HashSet::new();
        let valid = args.len() == type_params.len()
            && args.iter().all(|a| matches!(a, Type::Var(n) if type_params.contains(n) && seen.insert(n.clone())));
        if !valid {
            return Err(self.err(line, col, format!(
                "the generic impl must apply to '{}<{}>' (its own distinct type parameters)",
                name, type_params.join(", ")
            )));
        }
        Ok(())
    }

    /// Comprueba que la firma de un método de impl coincide con la del trait, tras
    /// sustituir `Self` por el tipo implementador en ambas (M9.1).
    pub(super) fn check_method_sig(&self, tm: &MethodSig, m: &Function, target: &Type, trait_sigma: &HashMap<String, Type>) -> Result<(), TypeError> {
        if tm.params.len() != m.params.len() {
            return Err(self.err(m.line, m.col, format!(
                "the method '{}' takes {} parameter(s) (including self), but the trait requires {}",
                m.name, m.params.len(), tm.params.len()
            )));
        }
        // Los tipos del trait se sustituyen: los parámetros de tipo del trait por los argumentos del
        // impl (`T`→`int` para `impl Iterator<int>`, M40.2) y `Self`→target, EN ESE ORDEN: el target
        // menciona parámetros del impl, que pueden llamarse como los del trait sin ser ellos
        // (`trait Source<V>` + `impl<V: Show> Source<string> for Boxed<V>`).
        let expected = |ty: &Type| self.resolve_type(&subst_self(&subst_named(ty, trait_sigma), target));
        for (i, (tp, ip)) in tm.params.iter().zip(&m.params).enumerate() {
            let want = expected(&tp.ty);
            let got = self.resolve_type(&subst_self(&ip.ty, target));
            if want != got {
                return Err(self.err(ip.line, ip.col, format!(
                    "the parameter {} of method '{}' is {}, but the trait requires {}",
                    i + 1, m.name, got, want
                )));
            }
        }
        let want_ret = expected(&tm.return_type);
        let got_ret = self.resolve_type(&subst_self(&m.return_type, target));
        if want_ret != got_ret {
            return Err(self.err(m.line, m.col, format!(
                "the method '{}' returns {}, but the trait requires {}", m.name, got_ret, want_ret
            )));
        }
        Ok(())
    }

    /// Verifica el cuerpo de una función (nombrada o anónima): declara los
    /// parámetros en un ámbito nuevo, comprueba el bloque y exige que su tipo-valor
    /// (el retorno implícito) coincida con el declarado, salvo que el cuerpo
    /// diverja (retorne por todos los caminos). `label` se usa en los mensajes.
    pub(super) fn check_fn_body(
        &mut self,
        params: &[Param],
        return_type: &Type,
        body: &Block,
        line: usize,
        col: usize,
        label: &str,
    ) -> Result<(), TypeError> {
        // Normaliza el tipo de retorno (`: Figura` llega como `Struct`, puede ser
        // `Enum`) y úsalo en TODA esta función: tanto para validar los `return` como
        // para comparar con el tipo del cuerpo. Comparar contra el tipo crudo daría
        // un falso negativo `Enum` vs `Struct` con el mismo nombre.
        let return_type = self.resolve_type(return_type);
        self.current_return = return_type.clone();
        self.push_scope();
        // Los parámetros son inmutables (no hay 'var' para ellos).
        for p in params {
            let ty = self.resolve_type(&p.ty);
            self.declare(&p.name, ty, false, (p.line, p.col));
        }

        // El tipo de retorno es el tipo ESPERADO del valor del cuerpo (M6.2): se
        // propaga a la expresión final (y al `if`/`match` que sea) para fijar
        // construcciones como `Lista.Nil` o `None`.
        let body_ty = self.check_block_expected(body, &return_type)?;
        // ray-surf #565: una cola que no diverge tras un `exit(…);` (o un `return`, un `panic`)
        // se comprueba igual: `block_diverges` ya no da por divergente un bloque así.
        let diverges = block_diverges(body);

        // Posición para el posible error: la expresión final si existe, si no la fn.
        let (eline, ecol) = match &body.tail {
            Some(t) => (t.line, t.col),
            None => (line, col),
        };

        let result = if return_type == Type::Unit {
            // Una función unit no debe terminar produciendo un valor.
            if body_ty != Type::Unit && !diverges {
                Err(self.err(eline, ecol, format!(
                    "{} declares no return (unit), but its body produces {}",
                    label, body_ty
                )))
            } else {
                Ok(())
            }
        } else if body_ty == return_type || diverges {
            Ok(())
        } else {
            Err(self.err(eline, ecol, format!(
                "{} declares return type {}, but its body produces {}",
                label, return_type, body_ty
            )))
        };

        self.pop_scope();
        result
    }

    // ----- Sentencias -----

    pub(super) fn check_stmt(&mut self, stmt: &Stmt) -> Result<(), TypeError> {
        match &stmt.kind {
            StmtKind::Let { name, ty, value, mutable } => {
                let var_ty = match ty {
                    // Con anotación: el tipo declarado es el tipo ESPERADO del valor
                    // (chequeo bidireccional, M6.2): fija el `[]` vacío, `Caja.Vacia`,
                    // `None`, etc.
                    Some(ty) => {
                        self.ensure_type(ty, stmt.line, stmt.col)?;
                        // La anotación puede nombrar un enum (llega como `Struct`): normaliza.
                        let ty = self.resolve_type(ty);
                        let vt = self.check_expr_expected(value, &ty)?;
                        if vt != ty {
                            return Err(self.err(value.line, value.col, format!(
                                "'{}' is declared as {} but initialized with {}",
                                name, ty, vt
                            )));
                        }
                        ty
                    }
                    // Sin anotación (M8.1): se infiere del inicializador. Si el valor no
                    // determina su tipo por sí solo (`[]`, `None`, `Caja.Vacia`),
                    // `check_expr` ya falla pidiendo la anotación.
                    None => self.check_expr(value)?,
                };
                self.declare(name, var_ty, *mutable, (stmt.line, stmt.col));
                Ok(())
            }
            StmtKind::LetTuple { names, value, mutable } => {
                // Desestructuración `let (a, b) = e;` (M27.1): el valor debe ser una tupla de la misma
                // aridad; cada nombre se liga con el tipo de su posición (`_` no liga nada).
                let vt = self.check_expr(value)?;
                match vt {
                    Type::Tuple(elems) => {
                        if elems.len() != names.len() {
                            return Err(self.err(value.line, value.col, format!(
                                "the destructuring has {} names but the tuple has {} elements",
                                names.len(), elems.len()
                            )));
                        }
                        for (n, t) in names.iter().zip(elems) {
                            if let Some(name) = n {
                                self.declare(name, t, *mutable, (stmt.line, stmt.col));
                            }
                        }
                        Ok(())
                    }
                    other => Err(self.err(value.line, value.col, format!(
                        "cannot destructure a {} (expected a tuple)", other
                    ))),
                }
            }
            StmtKind::For { pat, iter, body, label } => {
                // M27.2: determina el/los tipo(s) de la(s) variable(s) según el iterable, los liga en un
                // ámbito nuevo y verifica el cuerpo.
                let bindings: Vec<(String, Type)> = match iter {
                    ForIter::Range { start, end } => {
                        let st = self.check_expr(start)?;
                        let et = self.check_expr(end)?;
                        if st != Type::Int || et != Type::Int {
                            return Err(self.err(stmt.line, stmt.col, format!(
                                "a for range must be int..int, not {}..{}", st, et)));
                        }
                        match pat {
                            ForPat::Single(n) => vec![(n.clone(), Type::Int)],
                            ForPat::Tuple(_) => return Err(self.err(stmt.line, stmt.col,
                                "a range binds a single variable (not a tuple)".into())),
                        }
                    }
                    ForIter::In(e) => {
                        let it = self.check_expr(e)?;
                        match (&it, pat) {
                            (Type::Array(elem), ForPat::Single(n)) => vec![(n.clone(), (**elem).clone())],
                            // M345 (rayauth R11): `for (a, b) in [(A, B)]` — cada nombre liga una posición
                            // del elemento-tupla. Baja a `for __ft in xs { let (a, b) = __ft; … }`
                            // (`lower_for_iters`, sitio marcado con FOR_TUPLE_ARRAY): los motores no cambian.
                            (Type::Array(elem), ForPat::Tuple(names)) => {
                                let comps = match &**elem {
                                    Type::Tuple(ts) if ts.len() == names.len() => ts.clone(),
                                    Type::Tuple(ts) => return Err(self.err(stmt.line, stmt.col, format!(
                                        "the {}-variable pattern does not match the element {} of the array ({} positions)",
                                        names.len(), elem, ts.len()))),
                                    _ => return Err(self.err(stmt.line, stmt.col, format!(
                                        "cannot destructure {} in a `for`: a tuple pattern needs an array of tuples (or a Map)", elem))),
                                };
                                self.for_iter_sites.insert((stmt.line, stmt.col), super::traits::FOR_TUPLE_ARRAY.to_string());
                                names.iter().zip(comps)
                                    .filter_map(|(name, ty)| name.as_ref().map(|n| (n.clone(), ty)))
                                    .collect()
                            }
                            (Type::String, ForPat::Single(n)) => vec![(n.clone(), Type::Char)],
                            // M356 (rayauth R34): `for b in bs` sobre `bytes` — cada octeto como `int`,
                            // igual que `bs[i]`. Baja a un `for` de rango con índice (`lower_for_iters`,
                            // sitio marcado con FOR_BYTES): los motores no cambian.
                            (Type::Bytes, ForPat::Single(n)) => {
                                self.for_iter_sites.insert((stmt.line, stmt.col), super::traits::FOR_BYTES.to_string());
                                vec![(n.clone(), Type::Int)]
                            }
                            (Type::Map(k, v), ForPat::Tuple(names)) => {
                                if names.len() != 2 {
                                    return Err(self.err(stmt.line, stmt.col,
                                        "iterating a Map binds exactly two variables (key, value)".into()));
                                }
                                let mut b = Vec::new();
                                if let Some(kn) = &names[0] { b.push((kn.clone(), (**k).clone())); }
                                if let Some(vn) = &names[1] { b.push((vn.clone(), (**v).clone())); }
                                b
                            }
                            (Type::Map(_, _), ForPat::Single(_)) => return Err(self.err(stmt.line, stmt.col,
                                "iterating a Map requires a `(key, value)` tuple".into())),
                            // M40.2: un tipo que implementa `Iterator<T>` → se itera llamando a `next`.
                            (other, ForPat::Single(n)) => match self.iterator_of(other) {
                                Some((elem, next_fn)) => {
                                    self.note_bounded_iterator(other, &elem, stmt.line, stmt.col)?;
                                    self.for_iter_sites.insert((stmt.line, stmt.col), next_fn);
                                    vec![(n.clone(), elem)]
                                }
                                None => return Err(self.err(stmt.line, stmt.col, format!(
                                    "cannot iterate over {} (expected an array, string, bytes, Map or an Iterator)", other))),
                            },
                            // M40.2e: `for (a, b) in it` sobre un iterador cuyo elemento es una tupla
                            // (p. ej. `enumerate()` → `(int, T)`). Cada nombre liga una posición.
                            (other, ForPat::Tuple(names)) => match self.iterator_of(other) {
                                Some((elem, next_fn)) => {
                                    let comps = match &elem {
                                        Type::Tuple(ts) if ts.len() == names.len() => ts.clone(),
                                        _ => return Err(self.err(stmt.line, stmt.col, format!(
                                            "the {}-variable pattern does not match the iterator element {}",
                                            names.len(), elem))),
                                    };
                                    self.note_bounded_iterator(other, &elem, stmt.line, stmt.col)?;
                                    self.for_iter_sites.insert((stmt.line, stmt.col), next_fn);
                                    names.iter().zip(comps)
                                        .filter_map(|(name, ty)| name.as_ref().map(|n| (n.clone(), ty)))
                                        .collect()
                                }
                                None => return Err(self.err(stmt.line, stmt.col, format!(
                                    "cannot iterate over {} (expected an array, string, bytes, Map or an Iterator)", other))),
                            },
                        }
                    }
                    // M40.2: `Iter` lo produce el lowering DESPUÉS del chequeo; aquí nunca aparece.
                    ForIter::Iter { .. } => crate::ice!("ForIter::Iter does not exist during checking"),
                };
                self.push_scope();
                for (n, t) in bindings {
                    self.declare(&n, t, false, (stmt.line, stmt.col));
                }
                self.check_loop_body(body, label.as_deref())?;
                self.pop_scope();
                Ok(())
            }
            StmtKind::Assign { target, value } => self.check_assign(target, value, stmt.line, stmt.col),
            StmtKind::Break { label } | StmtKind::Continue { label } => {
                // M191: solo dentro de un bucle de esta función, y solo en la espina de sentencias.
                let kw = if matches!(stmt.kind, StmtKind::Break { .. }) { "break" } else { "continue" };
                if self.loop_depth == 0 {
                    return Err(self.err(stmt.line, stmt.col, format!("'{}' outside a loop", kw)));
                }
                // M308: la etiqueta debe ser la de un bucle abierto de ESTA función.
                if let Some(l) = label
                    && !self.loop_labels.iter().any(|x| x.as_deref() == Some(l.as_str()))
                {
                    return Err(self.err(stmt.line, stmt.col, format!(
                        "unknown loop label '{}' for '{}' (label a loop with '{}: while' or '{}: for')", l, kw, l, l
                    )));
                }
                if !self.break_ok {
                    return Err(self.err(stmt.line, stmt.col, format!(
                        "'{}' must be a statement of the loop body (not inside a call argument, an operator, a literal or an index)",
                        kw
                    )));
                }
                Ok(())
            }
            StmtKind::Return { value } => {
                let vt = match value {
                    // El retorno declarado es el tipo esperado (propaga a `None`, etc.).
                    Some(e) => {
                        let expected = self.current_return.clone();
                        self.check_expr_expected(e, &expected)?
                    }
                    None => Type::Unit,
                };
                if vt != self.current_return {
                    return Err(self.err(stmt.line, stmt.col, format!(
                        "returning {} but the function declares return type {}",
                        vt, self.current_return
                    )));
                }
                Ok(())
            }
            StmtKind::Expr(e) => {
                // Una expresión-sentencia solo debe estar bien tipada; su valor se
                // descarta.
                self.check_expr(e)?;
                Ok(())
            }
        }
    }

    /// Verifica una asignación a un lvalue.
    pub(super) fn check_assign(&mut self, target: &Expr, value: &Expr, line: usize, col: usize) -> Result<(), TypeError> {
        match &target.kind {
            // x = e  — requiere que la variable exista y sea mutable ('var').
            ExprKind::Ident(name) => {
                let (var_ty, mutable) = match self.lookup(name) {
                    Some(v) => (v.ty.clone(), v.mutable),
                    None => return Err(self.err(target.line, target.col, format!("variable '{}' not declared", name))),
                };
                if !mutable {
                    return Err(self.err(line, col, format!(
                        "cannot assign to '{}': it is immutable (declared with 'let'; use 'var')",
                        name
                    )));
                }
                // M28.3b: con tipo esperado, un literal entero adopta el ancho uint (`x = 5` con x: u8),
                // igual que en un `let`; para el resto, `check_expr_expected` cae al chequeo normal.
                let vt = self.check_expr_expected(value, &var_ty)?;
                if vt != var_ty {
                    return Err(self.err(value.line, value.col, format!("'{}' is {} but is assigned {}", name, var_ty, vt)));
                }
                Ok(())
            }
            // a[i] = e  — mutar el contenido NO requiere 'var' (DESIGN §12.3): la
            // inmutabilidad de `let` ata la variable, no congela el objeto.
            ExprKind::Index { array, index } => {
                // M11.4c-2: los strings son inmutables; `s[i] = c` no se permite (sí se lee `s[i]`).
                let at = self.check_expr(array)?;
                if at == Type::String {
                    return Err(self.err(target.line, target.col,
                        "cannot assign to a character of a string (strings are immutable)".into()));
                }
                // rayffi #228: `bytes` también es un valor inmutable (SPEC §3); sin esto pasaba el
                // checker y la VM caía en un ICE y el nativo no compilaba (`Rc<[u8]>`).
                if at == Type::Bytes {
                    return Err(self.err(target.line, target.col,
                        "cannot assign to an octet of bytes (bytes are immutable; build them with bytes_of([…]) or a bytesbuilder)".into()));
                }
                let elem = self.check_index(array, index)?;
                let vt = self.check_expr_expected(value, &elem)?;
                if vt != elem {
                    return Err(self.err(value.line, value.col, format!("the element is {} but is assigned {}", elem, vt)));
                }
                Ok(())
            }
            // p.x = e  — mutar un campo (no requiere 'var', como el índice).
            ExprKind::Field { object, name } => {
                // M34 (SPEC §5): una posición de tupla NO es asignable — la tupla es un
                // agregado inmutable (para mutar, desestructura o usa un arreglo). Sin
                // esto, `t.0 = v` pasaba el checker sin bajarse y reventaba los motores.
                if name.chars().all(|c| c.is_ascii_digit()) {
                    let ot = self.check_expr(object)?;
                    if matches!(ot, Type::Tuple(_)) {
                        return Err(self.err(line, col, format!(
                            "a tuple position is not assignable ('.{name}'); destructure the tuple or use an array"
                        )));
                    }
                }
                let fty = self.check_field(object, name)?;
                let vt = self.check_expr_expected(value, &fty)?;
                if vt != fty {
                    return Err(self.err(value.line, value.col, format!("the field '{}' is {} but is assigned {}", name, fty, vt)));
                }
                Ok(())
            }
            _ => Err(self.err(target.line, target.col, "the left-hand side is not assignable".into())),
        }
    }

    /// Verifica `a[i]` y devuelve el tipo de elemento. Reusado por la indexación
    /// como expresión y como destino de asignación.
    pub(super) fn check_index(&mut self, array: &Expr, index: &Expr) -> Result<Type, TypeError> {
        let at = self.check_expr(array)?;
        let it = self.check_expr(index)?;
        if it != Type::Int {
            return Err(self.err(index.line, index.col, format!("the index must be int, not {}", it)));
        }
        match at {
            Type::Array(elem) => Ok(*elem),
            // M11.4c-2: indexar un string da el carácter en esa posición.
            Type::String => Ok(Type::Char),
            // M16.1a: indexar bytes da el octeto (0–255) como int.
            Type::Bytes => Ok(Type::Int),
            other => {
                let mut msg = format!("cannot index a {} (not an array, string or bytes)", other);
                if Self::block_like(array) {
                    msg.push_str(
                        "; note: a tail starting with '[' after an if/while/match/block parses as an indexing of its value — separate it with 'return' or 'let'",
                    );
                }
                Err(self.err(array.line, array.col, msg))
            }
        }
    }

    /// Comprueba que una lista de parámetros de tipo no tenga repetidos.
    pub(super) fn check_unique_tparams(&self, params: &[String], owner: &str, line: usize, col: usize) -> Result<(), TypeError> {
        let mut seen = HashSet::new();
        for tp in params {
            if !seen.insert(tp) {
                return Err(self.err(line, col, format!("type parameter '{}' repeated in '{}'", tp, owner)));
            }
        }
        Ok(())
    }

    /// M461 (#356): concede `MapKey` a los structs y enums NO genéricos con `@derive(Eq, Hash)`
    /// cuyos campos son a su vez claves. Solo cuentan los impls DERIVADOS: son estructurales
    /// por construcción, que es como el `Map` compara, hashea y ordena en el runtime. Un `Eq`
    /// o un `Hash` escritos a mano prometerían una igualdad que el `Map` no usa.
    /// Punto fijo por descarte: se parte de todos los candidatos y se quita el que tenga un
    /// campo que no es clave, hasta que nada cambie (así un enum recursivo se admite).
    fn grant_map_keys(&mut self, program: &Program) {
        let derives = |tr: &str| -> HashSet<String> {
            program.impls.iter()
                .filter(|i| i.synthetic && i.trait_name == tr && i.type_params.is_empty())
                .filter_map(|i| type_key_of(&i.target))
                .collect()
        };
        // Qué parámetros de cada tipo genérico llevan `MapKey` (ver `ensure_key_args`).
        let bounded = |tps: &[String], bounds: &[(String, String)]| -> Vec<usize> {
            tps.iter().enumerate()
                .filter(|(_, tp)| bounds.iter().any(|(p, tr)| p == *tp && tr == MAP_KEY_TRAIT))
                .map(|(i, _)| i)
                .collect()
        };
        self.key_bounded_params = program.structs.iter().map(|s| (s.name.clone(), bounded(&s.type_params, &s.bounds)))
            .chain(program.enums.iter().map(|e| (e.name.clone(), bounded(&e.type_params, &e.bounds))))
            .filter(|(_, positions)| !positions.is_empty())
            .collect();
        let (eq, hash) = (derives("Eq"), derives("Hash"));
        // Solo structs y enums del programa: los impls de `u8`/`u32`/`u64` del prelude también
        // van marcados como sintéticos y no son claves (el runtime no tiene esa variante).
        let mut keys: HashSet<String> = eq.intersection(&hash)
            .filter(|n| self.structs.contains_key(*n) || self.enums.contains_key(*n))
            .cloned()
            .collect();
        self.derived_eq_hash = keys.clone();
        loop {
            let dropped: Vec<String> = keys.iter()
                .filter(|name| !self.key_field_types(name).iter().all(|t| Self::is_key_field(t, &keys)))
                .cloned()
                .collect();
            if dropped.is_empty() {
                break;
            }
            for name in dropped {
                keys.remove(&name);
            }
        }
        for name in keys {
            self.impl_traits.insert((name, MAP_KEY_TRAIT.to_string()));
        }
    }

    /// Los tipos de los campos de un struct, o de los payloads de las variantes de un enum.
    fn key_field_types(&self, name: &str) -> Vec<Type> {
        match (self.structs.get(name), self.enums.get(name)) {
            (Some(fields), _) => fields.iter().map(|(_, t)| self.resolve_type(t)).collect(),
            (None, Some(variants)) => variants.iter().flat_map(|(_, p)| p.iter().map(|t| self.resolve_type(t))).collect(),
            (None, None) => Vec::new(),
        }
    }

    fn is_key_field(t: &Type, keys: &HashSet<String>) -> bool {
        match t {
            Type::Tuple(ts) => ts.iter().all(|t| Self::is_key_field(t, keys)),
            Type::Enum(n, args) if n == "Option" && args.len() == 1 => Self::is_key_field(&args[0], keys),
            Type::Struct(n, args) | Type::Enum(n, args) => args.is_empty() && keys.contains(n),
            other => is_primitive_key(other),
        }
    }

    /// Por qué un tipo de usuario no es clave de `Map`, para el final del mensaje de error.
    fn map_key_hint(&self, t: &Type) -> String {
        let Some(name) = type_key_of(t).filter(|n| self.structs.contains_key(n) || self.enums.contains_key(n)) else {
            return String::new();
        };
        if !self.derived_eq_hash.contains(&name) {
            // Solo se aconseja el derive donde sirve: un tipo del prelude no es del usuario, y
            // `@derive` no admite tipos genéricos.
            let generic = self.struct_tparams.get(&name).or_else(|| self.enum_tparams.get(&name)).is_some_and(|tp| !tp.is_empty());
            return if name == "Option" {
                " (an Option is a Map key when its content is)".to_string()
            } else if name == "Result" {
                String::new()
            } else if generic {
                format!(" (a generic type such as '{name}' cannot be a Map key)")
            } else {
                format!(" (add @derive(Eq, Hash) to '{name}'; an impl written by hand does not count)")
            };
        }
        let keys: HashSet<String> = self.impl_traits.iter()
            .filter(|(_, tr)| tr == MAP_KEY_TRAIT)
            .map(|(n, _)| n.clone())
            .collect();
        let field = match self.structs.get(&name) {
            Some(fields) => fields.iter()
                .map(|(f, ty)| (format!("field '{f}'"), self.resolve_type(ty)))
                .find(|(_, ty)| !Self::is_key_field(ty, &keys)),
            None => self.enums.get(&name).and_then(|variants| variants.iter()
                .flat_map(|(v, p)| p.iter().map(move |ty| (format!("variant '{v}'"), self.resolve_type(ty))))
                .find(|(_, ty)| !Self::is_key_field(ty, &keys))),
        };
        match field {
            Some((place, ty)) => format!(" ({place} of '{name}' has type {ty}, which is not a Map key)"),
            None => String::new(),
        }
    }

    /// Verifica que un tipo es válido: los nombres referenciados deben existir y, si
    /// son genéricos, llevar la **aridad** correcta de argumentos de tipo.
    pub(super) fn ensure_type(&self, ty: &Type, line: usize, col: usize) -> Result<(), TypeError> {
        match ty {
            Type::Array(elem) => self.ensure_type(elem, line, col),
            // `Map<K, V>` (M13.1): la clave debe ser hashable (int/string/char/bool, o un
            // parámetro de tipo genérico). Llega ya como `Type::Map` (resuelto) o como
            // `Struct("Map", args)` (sin resolver, p. ej. en un contexto que no pasó por
            // `resolve_type`); se cubren ambas formas.
            Type::Map(k, v) => {
                if !is_hashable_key(k) && !self.satisfies_bound(k, MAP_KEY_TRAIT) {
                    return Err(self.err(line, col, format!(
                        "a Map key must be int/string/char/bool/bytes, a tuple or Option of keys, or a type with @derive(Eq, Hash) whose fields are Map keys, not {}{}",
                        k, self.map_key_hint(k)
                    )));
                }
                // #356: un parámetro de tipo solo es clave si lleva el bound `MapKey`, que se
                // verifica en cada instanciación. Sin él, `Map<P, V>` pasaba el checker y el
                // programa moría en la VM (o no compilaba en nativo) al instanciar `P` con un
                // tipo que no es clave. El prelude (posiciones por encima de `LINE_BASE`) queda
                // fuera: sus operaciones de `Map` son genéricas sobre cualquier clave ya validada.
                if let Type::Var(tp) = &**k
                    && line < crate::prelude::LINE_BASE
                    && !self.key_params_allowed
                    && !self.current_fn_bounds.iter().any(|(bp, tr)| bp == tp && tr == MAP_KEY_TRAIT)
                {
                    return Err(self.err(line, col, format!(
                        "the type parameter '{tp}' is used as a Map key but is not bounded by '{MAP_KEY_TRAIT}' (declare it as '{tp}: {MAP_KEY_TRAIT}')"
                    )));
                }
                self.ensure_type(k, line, col)?;
                self.ensure_type(v, line, col)
            }
            Type::Struct(name, args) if name == "Map" => {
                if args.len() != 2 {
                    // Dogfood raydesk: si el usuario definió un struct con este nombre, el
                    // mensaje debe decir que el builtin GANA (la regla existente) y sugerir
                    // renombrar — "expects N type arguments" a secas no orienta.
                    if self.structs.contains_key("Map") {
                        return Err(self.err(line, col,
                            "'Map' is a builtin type (Map<K, V>) and shadows your struct of the same name; rename your type".to_string()
                        ));
                    }
                    return Err(self.err(line, col, format!(
                        "Map expects 2 type arguments (key and value), not {}", args.len()
                    )));
                }
                self.ensure_type(&Type::Map(Box::new(self.resolve_type(&args[0])), Box::new(self.resolve_type(&args[1]))), line, col)
            }
            // `Channel<T>` (M12.1): el elemento puede ser cualquier tipo (sin restricción, a diferencia de
            // la clave hashable de Map). Llega ya como `Type::Channel` o como `Struct("Channel", [T])`.
            Type::Channel(t) => self.ensure_type(t, line, col),
            Type::Struct(name, args) if name == "Channel" => {
                if args.len() != 1 {
                    // Dogfood raydesk: si el usuario definió un struct con este nombre, el
                    // mensaje debe decir que el builtin GANA (la regla existente) y sugerir
                    // renombrar — "expects N type arguments" a secas no orienta.
                    if self.structs.contains_key("Channel") {
                        return Err(self.err(line, col,
                            "'Channel' is a builtin type (Channel<T>) and shadows your struct of the same name; rename your type".to_string()
                        ));
                    }
                    return Err(self.err(line, col, format!(
                        "Channel expects 1 type argument, not {}", args.len()
                    )));
                }
                self.ensure_type(&Type::Channel(Box::new(self.resolve_type(&args[0]))), line, col)
            }
            // `Task<T>` (M12.3): como `Channel`, el elemento puede ser cualquier tipo.
            Type::Task(t) => self.ensure_type(t, line, col),
            Type::Struct(name, args) if name == "Task" => {
                if args.len() != 1 {
                    // Dogfood raydesk: si el usuario definió un struct con este nombre, el
                    // mensaje debe decir que el builtin GANA (la regla existente) y sugerir
                    // renombrar — "expects N type arguments" a secas no orienta.
                    if self.structs.contains_key("Task") {
                        return Err(self.err(line, col,
                            "'Task' is a builtin type (Task<T>) and shadows your struct of the same name; rename your type".to_string()
                        ));
                    }
                    return Err(self.err(line, col, format!(
                        "Task expects 1 type argument, not {}", args.len()
                    )));
                }
                self.ensure_type(&Type::Task(Box::new(self.resolve_type(&args[0]))), line, col)
            }
            // `Self` (M9) llega como `Struct("Self")` sin resolver; fuera de un impl no
            // tiene un tipo implementador al que referirse.
            Type::Struct(name, _) if name == "Self" => {
                Err(self.err(line, col, "'Self' is only valid inside a trait or impl".into()))
            }
            // `unit` escrito (SPEC §3): válido tal cual (resolve_type lo mapea a `Type::Unit`).
            // Con argumentos de tipo cae al arm general y falla como tipo desconocido.
            Type::Struct(name, args) if name == "unit" && args.is_empty() => Ok(()),
            // Un identificador en posición de tipo llega como `Struct(name, args)`
            // desde el parser; aquí puede ser un struct, un enum o un parámetro de
            // tipo en ámbito (M6).
            Type::Struct(name, args) => {
                if self.type_params.contains(name) {
                    if !args.is_empty() {
                        return Err(self.err(line, col, format!("the type parameter '{}' takes no arguments", name)));
                    }
                    return Ok(());
                }
                // M311: un alias solo comprueba la aridad aquí (su destino se validó al declararlo).
                if let Some((params, _)) = self.aliases.get(name) {
                    self.ensure_type_args(name, params.len(), args, line, col)?;
                    // #356: lo que el alias EXPANDE con estos argumentos sí se valida en el uso:
                    // `type M<K> = Map<K, int>` con `M<Pos>` (o con un `T` sin `MapKey`).
                    let expanded = self.resolve_type(ty);
                    return if expanded == *ty { Ok(()) } else { self.ensure_type(&expanded, line, col) };
                }
                let arity = self.struct_tparams.get(name)
                    .or_else(|| self.enum_tparams.get(name));
                match arity {
                    Some(tparams) => {
                        self.ensure_type_args(name, tparams.len(), args, line, col)?;
                        self.ensure_key_args(name, args, line, col)
                    }
                    None => Err(self.err(line, col, format!("unknown type: '{}' not declared", name))),
                }
            }
            Type::Enum(name, args) => match self.enum_tparams.get(name) {
                Some(tparams) => {
                    self.ensure_type_args(name, tparams.len(), args, line, col)?;
                    self.ensure_key_args(name, args, line, col)
                }
                None => Err(self.err(line, col, format!("unknown type: enum '{}' not declared", name))),
            },
            // Un parámetro de tipo (M6) es válido si está en ámbito.
            Type::Var(name) if !self.type_params.contains(name) => {
                Err(self.err(line, col, format!("type parameter '{}' out of scope", name)))
            }
            // `Self` solo tiene sentido dentro de un trait/impl; aquí ya se habría
            // reclasificado al tipo implementador. Si llega `SelfType`, es un uso fuera
            // de lugar (M9).
            Type::SelfType => Err(self.err(line, col, "'Self' is only valid inside a trait or impl".into())),
            // `dyn Trait` (M9.3b): el trait debe existir.
            Type::Dyn(traits) => {
                // Cada trait del conjunto debe existir, y ningún nombre de método puede repetirse
                // entre los traits (no se sabría a cuál despachar `obj.m()`).
                let mut methods: HashSet<String> = HashSet::new();
                for tr in traits {
                    let Some(ms) = self.traits.get(tr) else {
                        return Err(self.err(line, col, format!("trait '{}' not declared (in 'dyn {}')", tr, traits.join(" + "))));
                    };
                    for m in ms {
                        if !methods.insert(m.name.clone()) {
                            return Err(self.err(line, col, format!(
                                "the method '{}' appears in more than one trait of 'dyn {}': it is ambiguous", m.name, traits.join(" + ")
                            )));
                        }
                    }
                }
                Ok(())
            }
            Type::Fn(params, ret) => {
                for p in params {
                    self.ensure_type(p, line, col)?;
                }
                self.ensure_type(ret, line, col)
            }
            _ => Ok(()),
        }
    }

    /// Comprueba la aridad de los argumentos de tipo y valida cada uno.
    /// #356: al MENCIONAR un tipo genérico con un parámetro `MapKey` (`Idx<T>`), el argumento
    /// debe ser clave. Los demás bounds de un struct solo se verifican al construirlo, pero
    /// este decide el tipo de la clave del `Map` que lleva dentro: sin comprobarlo aquí,
    /// `fn size<T>(x: Idx<T>)` pasaba el checker y el nativo no compilaba.
    fn ensure_key_args(&self, name: &str, args: &[Type], line: usize, col: usize) -> Result<(), TypeError> {
        let Some(positions) = self.key_bounded_params.get(name) else { return Ok(()) };
        if line >= crate::prelude::LINE_BASE || self.key_params_allowed {
            return Ok(());
        }
        for &i in positions {
            let Some(arg) = args.get(i).map(|a| self.resolve_type(a)) else { continue };
            if is_primitive_key(&arg) || self.satisfies_bound(&arg, MAP_KEY_TRAIT) {
                continue;
            }
            return Err(self.err(line, col, match &arg {
                Type::Var(tp) => format!(
                    "the type parameter '{tp}' is used as a Map key (by '{name}') but is not bounded by '{MAP_KEY_TRAIT}' (declare it as '{tp}: {MAP_KEY_TRAIT}')"
                ),
                other => format!("{other} does not implement '{MAP_KEY_TRAIT}' (required by '{name}')"),
            }));
        }
        Ok(())
    }

    pub(super) fn ensure_type_args(&self, name: &str, arity: usize, args: &[Type], line: usize, col: usize) -> Result<(), TypeError> {
        if args.len() != arity {
            return Err(self.err(line, col, format!(
                "'{}' expects {} type argument(s), got {}", name, arity, args.len()
            )));
        }
        for a in args {
            self.ensure_type(a, line, col)?;
        }
        Ok(())
    }

    /// Normaliza un tipo proveniente de una anotación. El parser produce
    /// `Struct(name, args)` para cualquier identificador; aquí se reclasifica el
    /// nombre (y se resuelven los argumentos), recursivamente:
    ///   - un **parámetro de tipo** en ámbito → `Var` (M6; tapa a los nombres de tipo);
    ///   - un **enum** → `Enum` (M5); en otro caso, se queda como `Struct`.
    /// M311: ¿el tipo `ty` menciona (directa o transitivamente por otros alias) alguno de los alias
    /// de `path`? Deja en `path` la cadena hasta el alias repetido, para el mensaje.
    fn alias_cycle(&self, ty: &Type, path: &mut Vec<String>) -> bool {
        match ty {
            Type::Struct(n, args) | Type::Enum(n, args) => {
                if let Some((_, target)) = self.aliases.get(n) {
                    if path.contains(n) {
                        path.push(n.clone());
                        return true;
                    }
                    path.push(n.clone());
                    if self.alias_cycle(target, path) {
                        return true;
                    }
                    path.pop();
                }
                args.iter().any(|a| self.alias_cycle(a, path))
            }
            Type::Array(e) | Type::Channel(e) | Type::Task(e) => self.alias_cycle(e, path),
            Type::Map(k, v) => self.alias_cycle(k, path) || self.alias_cycle(v, path),
            Type::Tuple(ts) => ts.iter().any(|t| self.alias_cycle(t, path)),
            Type::Fn(ps, r) => ps.iter().any(|p| self.alias_cycle(p, path)) || self.alias_cycle(r, path),
            _ => false,
        }
    }

    pub(super) fn resolve_type(&self, ty: &Type) -> Type {
        match ty {
            // `Self` (M9): dentro de un `impl`, denota el tipo implementador
            // (`current_self`). El parser lo trae como `Struct("Self")` (en una
            // anotación) o ya como `SelfType` (el `self` receptor). Fuera de un impl
            // queda como `SelfType` y `ensure_type` lo rechaza.
            Type::SelfType => self.current_self.clone().unwrap_or(Type::SelfType),
            Type::Struct(name, args) if name == "Self" && args.is_empty() => {
                self.current_self.clone().unwrap_or(Type::SelfType)
            }
            // `unit` escrito en una anotación (SPEC §3): no hay token de tipo para él (un
            // identificador cualquiera llega como `Struct`), así que se resuelve aquí — igual que
            // `Map`/`Channel`/`Task`, sombreando cualquier tipo del usuario que se llame así.
            Type::Struct(name, args) if name == "unit" && args.is_empty() => Type::Unit,
            // `Map<K, V>` (M13.1) llega como `Struct("Map", [K, V])`; se reclasifica a `Type::Map`
            // (igual que `Enum`/`Var`). La validación de la clave hashable va en `ensure_type`.
            Type::Struct(name, args) if name == "Map" && args.len() == 2 => {
                Type::Map(Box::new(self.resolve_type(&args[0])), Box::new(self.resolve_type(&args[1])))
            }
            Type::Map(k, v) => {
                Type::Map(Box::new(self.resolve_type(k)), Box::new(self.resolve_type(v)))
            }
            // `Channel<T>` (M12.1) llega como `Struct("Channel", [T])`; se reclasifica a `Type::Channel`.
            Type::Struct(name, args) if name == "Channel" && args.len() == 1 => {
                Type::Channel(Box::new(self.resolve_type(&args[0])))
            }
            Type::Channel(t) => Type::Channel(Box::new(self.resolve_type(t))),
            // `Task<T>` (M12.3) llega como `Struct("Task", [T])`; se reclasifica a `Type::Task`.
            Type::Struct(name, args) if name == "Task" && args.len() == 1 => {
                Type::Task(Box::new(self.resolve_type(&args[0])))
            }
            Type::Task(t) => Type::Task(Box::new(self.resolve_type(t))),
            Type::Struct(name, args) => {
                if self.type_params.contains(name) {
                    Type::Var(name.clone())
                } else {
                    let rargs: Vec<Type> = args.iter().map(|a| self.resolve_type(a)).collect();
                    // M311: un alias se EXPANDE aquí (sustituyendo sus parámetros por los argumentos
                    // ya resueltos) y se resuelve el resultado — así puede encadenar otro alias. Con
                    // aridad equivocada se deja tal cual: `ensure_type` da el error con posición.
                    if let Some((params, target)) = self.aliases.get(name)
                        && params.len() == rargs.len()
                    {
                        let sigma: HashMap<String, Type> = params.iter().cloned().zip(rargs).collect();
                        return self.resolve_type(&super::traits::subst_named(target, &sigma));
                    }
                    if self.enum_names.contains(name) {
                        Type::Enum(name.clone(), rargs)
                    } else {
                        Type::Struct(name.clone(), rargs)
                    }
                }
            }
            Type::Enum(name, args) => {
                Type::Enum(name.clone(), args.iter().map(|a| self.resolve_type(a)).collect())
            }
            Type::Array(elem) => Type::Array(Box::new(self.resolve_type(elem))),
            // Tuplas (M27.1): resolver cada componente (antes se dejaban sin resolver → un `Struct("T")`
            // dentro de una tupla no se reclasificaba a `Var`/`Enum`, rompiendo la inferencia genérica).
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.resolve_type(t)).collect()),
            Type::Fn(params, ret) => Type::Fn(
                params.iter().map(|p| self.resolve_type(p)).collect(),
                Box::new(self.resolve_type(ret)),
            ),
            other => other.clone(),
        }
    }

    /// Verifica un literal de struct `Nombre { campo: valor, ... }`. Para structs
    /// **genéricos** infiere los argumentos de tipo de los valores de los campos (y
    /// del tipo esperado, si los valores no bastan). Devuelve `Struct(name, args)`.
    pub(super) fn check_struct_lit(&mut self, name: &str, fields: &[(String, Expr)], expected: Option<&Type>, line: usize, col: usize) -> Result<Type, TypeError> {
        let declared = match self.structs.get(name) {
            Some(d) => d.clone(), // clonamos para soltar el préstamo de self
            None => {
                // rayhotel #487: `billing.Invoice { … }` cuando `Invoice` es un ALIAS de la fachada
                // (`pub type Invoice = model.Invoice;`): un alias vale en firmas, no construye.
                let hint = self.facade_alias_hint(name);
                return Err(self.err(line, col, format!("struct '{}' not declared{hint}", name)));
            }
        };
        if let Some(capsule) = self.opaque_outside(name, line) {
            return Err(self.err(line, col, format!(
                "'{}' is opaque outside the capsule '{capsule}': it cannot be constructed here (use the functions the capsule exports)",
                name.rsplit("::").next().unwrap_or(name)
            )));
        }
        // M10.2f: hover/def del nombre de tipo en el literal `Nombre { … }`.
        if self.gather {
            let def = self.type_defs.get(name).copied();
            self.record_named(line, col, name.chars().count(), format!("struct {}", name), def);
        }
        let orig_tparams = self.struct_tparams.get(name).cloned().unwrap_or_default();
        // No debe haber campos desconocidos.
        for (fname, fexpr) in fields {
            if !declared.iter().any(|(dname, _)| dname == fname) {
                return Err(self.err(fexpr.line, fexpr.col, format!("'{}' has no field '{}'", name, fname)));
            }
        }
        // M40.2e: renombrar los params del struct a nombres frescos para la inferencia (higiene: que un
        // `T` del struct no colisione con un `T` del ámbito). Los bounds usan los nombres originales.
        let field_types: Vec<Type> = declared.iter().map(|(_, t)| t.clone()).collect();
        let (tparams, fresh_types) = freshen_ctor_params(&orig_tparams, &field_types, &self.type_params);
        let declared: Vec<(String, Type)> = declared.iter().map(|(n, _)| n.clone()).zip(fresh_types).collect();
        // σ: parámetro de tipo → tipo inferido. Se siembra del tipo esperado (resuelto, ver check_enum_lit).
        let expected_owned = expected.map(|e| self.resolve_type(e));
        let mut sigma = seed_sigma_from_expected(expected_owned.as_ref(), name, &tparams);
        // Cada campo declarado debe estar presente exactamente una vez; su valor
        // determina (unifica) los parámetros de tipo del struct.
        // raysolve #357: los bounds genéricos del struct, con sus parámetros renombrados igual que
        // los campos. `Solver { src: Seven { }, seen: [] }` con `S: Source<V>` saca `V` del impl
        // de `Seven`, y el campo que no podía tiparse solo (`[]`) espera a eso.
        let bound_args = self.struct_bound_args.get(name).cloned().unwrap_or_default();
        let rename: HashMap<String, Type> = orig_tparams.iter().cloned().zip(tparams.iter().map(|t| Type::Var(t.clone()))).collect();
        let fresh_bound_args: BoundArgs = bound_args.iter().map(|(tp, tr, args)| {
            let ftp = match rename.get(tp) { Some(Type::Var(f)) => f.clone(), _ => tp.clone() };
            (ftp, tr.clone(), args.iter().map(|a| subst(a, &rename)).collect())
        }).collect();
        let label = format!("'{name}'");
        let mut waiting: Vec<(&String, &Type, &Expr)> = Vec::new();
        for (dname, dty) in &declared {
            let matches: Vec<&(String, Expr)> = fields.iter().filter(|(fname, _)| fname == dname).collect();
            match matches.as_slice() {
                [] => return Err(self.err(line, col, format!("missing field '{}' in the literal of '{}'{}", dname, name, self.constructor_hint(name)))),
                [(_, value)] => {
                    let vt = match self.check_ctor_value_against(value, dty, &sigma) {
                        Ok(t) => t,
                        Err(e) if !fresh_bound_args.is_empty() && is_inference_error(&e) => {
                            waiting.push((dname, dty, value));
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    unify(dty, &vt, &mut sigma).map_err(|reason| self.err(value.line, value.col, format!(
                        "field '{}' of '{}': {}", dname, name, reason
                    )))?;
                }
                _ => return Err(self.err(line, col, format!("field '{}' of '{}' repeated", dname, name))),
            }
        }
        self.unify_bound_args(&fresh_bound_args, &mut sigma, &label, line, col)?;
        for (dname, dty, value) in waiting {
            let vt = self.check_ctor_value_against(value, dty, &sigma)?;
            unify(dty, &vt, &mut sigma).map_err(|reason| self.err(value.line, value.col, format!(
                "field '{}' of '{}': {}", dname, name, reason
            )))?;
        }
        let targs = self.finalize_type_args(&tparams, &sigma, &format!("the struct '{}'", name), line, col)?;
        // M9.4: cada parámetro acotado debe resolver a un tipo que satisfaga su bound.
        let bounds = self.struct_bounds.get(name).cloned().unwrap_or_default();
        self.check_construction_bounds(name, &orig_tparams, &targs, &bounds, &bound_args, line, col)?;
        Ok(Type::Struct(name.to_string(), targs))
    }

    /// M9.4: en la construcción de un struct/enum genérico acotado, verifica que cada parámetro de
    /// tipo acotado resolvió a un tipo que **satisface** su bound. `targs` está en el orden de
    /// `tparams`. Es solo una comprobación (no genera diccionarios: un valor de datos no llama métodos).
    pub(super) fn check_construction_bounds(&self, name: &str, tparams: &[String], targs: &[Type],
        bounds: &[(String, String)], bound_args: &BoundArgs, line: usize, col: usize) -> Result<(), TypeError>
    {
        for (tp, trait_name) in bounds {
            let Some(pos) = tparams.iter().position(|p| p == tp) else { continue };
            let concrete = &targs[pos];
            if !self.satisfies_bound(concrete, trait_name) {
                return Err(self.err(line, col, format!(
                    "'{}' requires that '{}' be '{}', but {} does not implement it", name, tp, trait_name, concrete
                )));
            }
        }
        // raysolve #357: un bound genérico (`S: Source<V>`) exige además ESOS argumentos.
        let mut sigma: HashMap<String, Type> = tparams.iter().cloned().zip(targs.iter().cloned()).collect();
        self.unify_bound_args(bound_args, &mut sigma, &format!("'{name}'"), line, col)?;
        Ok(())
    }

    /// Verifica la construcción de una variante de enum `Enum.Variante(args)`. Para
    /// enums **genéricos** infiere los argumentos de tipo del payload (y del tipo
    /// esperado, p. ej. para `Caja.Vacia`). Devuelve `Enum(enum_name, args)`.
    pub(super) fn check_enum_lit(&mut self, enum_name: &str, variant: &str, args: &[Expr], expected: Option<&Type>, line: usize, col: usize) -> Result<Type, TypeError> {
        let payload = match self.enums.get(enum_name) {
            Some(variants) => match variants.iter().find(|(vname, _)| vname == variant) {
                Some((_, payload)) => payload.clone(), // clonar para soltar el préstamo de self
                None => return Err(self.err(line, col, format!("the enum '{}' has no variant '{}'", enum_name, variant))),
            },
            None => return Err(self.err(line, col, format!("enum '{}' not declared", enum_name))),
        };
        // M10.2f: hover/def del nombre de enum en `Enum.Variante(...)`.
        if self.gather {
            let def = self.type_defs.get(enum_name).copied();
            self.record_named(line, col, enum_name.chars().count(), format!("enum {}", enum_name), def);
            // Y el hover de la **variante** (el identificador tras el `.`): su firma con el payload.
            // La posición asume `Enum.Variante` sin espacios (la grafía canónica); el `+1` es el punto.
            let vcol = col + enum_name.chars().count() + 1;
            let signature = if payload.is_empty() {
                format!("{}.{}", enum_name, variant)
            } else {
                let type_strs: Vec<String> = payload.iter().map(|t| format!("{}", t)).collect();
                format!("{}.{}({})", enum_name, variant, type_strs.join(", "))
            };
            self.record_named(line, vcol, variant.chars().count(), signature, def);
        }
        let orig_tparams = self.enum_tparams.get(enum_name).cloned().unwrap_or_default();
        if args.len() != payload.len() {
            return Err(self.err(line, col, format!(
                "the variant '{}.{}' expects {} argument(s), got {}",
                enum_name, variant, payload.len(), args.len()
            )));
        }
        // M40.2e: renombrar los params del enum a nombres frescos para la inferencia (higiene: que el
        // `T` de Option no colisione con un `T` del ámbito). Los bounds usan los nombres originales.
        let (tparams, payload) = freshen_ctor_params(&orig_tparams, &payload, &self.type_params);
        // El esperado se **resuelve** (Struct("T")→Var("T") según el ámbito) para que sus parámetros de
        // tipo casen con los del cuerpo (que ya vienen resueltos); si no, `T` de una anotación y `T`
        // inferido diferirían como Struct vs Var.
        let expected_owned = expected.map(|e| self.resolve_type(e));
        let mut sigma = seed_sigma_from_expected(expected_owned.as_ref(), enum_name, &tparams);
        for (arg, pty) in args.iter().zip(&payload) {
            let at = self.check_ctor_value_against(arg, pty, &sigma)?;
            unify(pty, &at, &mut sigma).map_err(|reason| self.err(arg.line, arg.col, format!(
                "'{}.{}': {}", enum_name, variant, reason
            )))?;
        }
        let targs = self.finalize_type_args(&tparams, &sigma, &format!("the variant '{}.{}'", enum_name, variant), line, col)?;
        // M9.4: cada parámetro acotado debe resolver a un tipo que satisfaga su bound.
        let bounds = self.enum_bounds.get(enum_name).cloned().unwrap_or_default();
        let bound_args = self.enum_bound_args.get(enum_name).cloned().unwrap_or_default();
        self.check_construction_bounds(enum_name, &orig_tparams, &targs, &bounds, &bound_args, line, col)?;
        Ok(Type::Enum(enum_name.to_string(), targs))
    }

    /// Verifica el valor de un campo/payload propagándole como **tipo esperado** el
    /// tipo declarado ya sustituido con lo inferido hasta ahora (`σ`) —pero solo si
    /// ese tipo es concreto (sin `Var`); si todavía tiene incógnitas, no aporta—.
    /// Como [`Self::check_value_against`], para el campo de un literal de struct o el payload de
    /// una variante (raysolve #358). Ahí las incógnitas son solo los parámetros del tipo que se
    /// construye (renombrados si chocan con el ámbito): un parámetro de tipo RÍGIDO del ámbito
    /// (`V` dentro de `fn c<V>`) no es una incógnita, y el tipo esperado que lo menciona sí sirve.
    /// Sin esto, `Seg { lo: Bound.Incl(v), hi: Bound.Unbounded }` dentro de una función genérica
    /// comprobaba `Bound.Unbounded` sin contexto y no podía inferir su parámetro.
    pub(super) fn check_ctor_value_against(&mut self, value: &Expr, declared: &Type, sigma: &HashMap<String, Type>) -> Result<Type, TypeError> {
        let exp = subst(declared, sigma);
        if type_has_var(&exp) && !type_has_var_outside(&exp, &self.type_params) {
            return self.check_expr_expected(value, &exp);
        }
        self.check_value_against(value, declared, sigma)
    }

    pub(super) fn check_value_against(&mut self, value: &Expr, declared: &Type, sigma: &HashMap<String, Type>) -> Result<Type, TypeError> {
        let exp = subst(declared, sigma);
        // raysolve #358: lo que falta por inferir son los parámetros de `declared` que `σ` aún no
        // liga. Uno ya ligado a un parámetro RÍGIDO del ámbito (`V` de `count` → `V` de `fn h<V>`)
        // está resuelto aunque el tipo sustituido siga mencionando un `Var`, y da contexto:
        // `count(a, empty())` con `a: [V]` tipa `empty()` contra `[V]`.
        if !type_vars_bound(declared, sigma) {
            // M315 (findings #70): `xs.map(to_string)` — el parámetro es `fn(T) -> U` con `T` ya
            // inferido y `U` libre: el builtin como valor fija `U` con su regla de tipado.
            if let Type::Fn(params, _) = &exp
                && self.builtin_as_value(value).is_some()
                && !params.iter().any(type_has_var)
            {
                return self.check_expr_expected(value, &exp);
            }
            self.check_expr(value)
        } else {
            self.check_expr_expected(value, &exp)
        }
    }

    /// M315: ¿`expr` es un identificador que solo puede ser un BUILTIN (no una variable, función,
    /// constante ni parámetro de tipo con ese nombre)? Devuelve el builtin.
    fn builtin_as_value(&self, expr: &Expr) -> Option<&'static crate::builtins::Builtin> {
        let ExprKind::Ident(name) = &expr.kind else { return None };
        if self.lookup(name).is_some() || self.functions.contains_key(name) || self.consts.contains_key(name) {
            return None;
        }
        crate::builtins::lookup(name)
    }

    /// Para cada parámetro de tipo, recupera lo inferido en `σ` (en orden), o error si
    /// quedó sin determinar (ni de los argumentos ni del tipo esperado).
    pub(super) fn finalize_type_args(&self, tparams: &[String], sigma: &HashMap<String, Type>, label: &str, line: usize, col: usize) -> Result<Vec<Type>, TypeError> {
        let mut targs = Vec::with_capacity(tparams.len());
        for tp in tparams {
            match sigma.get(tp) {
                Some(t) => targs.push(t.clone()),
                None => return Err(self.err(line, col, format!(
                    "could not infer the type parameter '{}' of {}; annotate the type", tp, label
                ))),
            }
        }
        Ok(targs)
    }

    /// Verifica un `match (escrutinio) { patrón => cuerpo, ... }` (M5.2):
    ///   - el escrutinio debe ser un enum;
    ///   - cada patrón debe pertenecer a ese enum y ligar el payload con la aridad
    ///     correcta; los brazos producen un tipo común (como las ramas de un `if`);
    ///   - debe ser **exhaustivo**: cubrir todas las variantes o tener un catch-all.
    pub(super) fn check_match(&mut self, scrutinee: &Expr, arms: &[MatchArm], expected: Option<&Type>, line: usize, col: usize) -> Result<Type, TypeError> {
        let scrut_ty = self.check_expr(scrutinee)?;
        // M310 (findings #44/#53): el escrutinio ya no tiene que ser un enum — una tupla (patrones
        // de tupla), un string/int/char/bool (patrones literales) o un struct también valen.
        let enum_name = match &scrut_ty {
            Type::Enum(n, _) => Some(n.clone()),
            Type::Tuple(_) | Type::Int | Type::String | Type::Char | Type::Bool | Type::UInt(_) => None,
            Type::Struct(n, _) if self.structs.contains_key(n) => None,
            other => return Err(self.err(scrutinee.line, scrutinee.col, format!(
                "match requires an enum, a tuple, a struct or a primitive value, but the scrutinee is {}", other
            ))),
        };
        if arms.is_empty() {
            return Err(self.err(line, col, "a match cannot be empty".into()));
        }
        // Variantes del enum (para el mensaje de exhaustividad). La σ de tipos ya no hace falta aquí:
        // `check_subpattern` la resuelve del tipo de cada sub-valor (M40.1c).
        let variants: Vec<(String, Vec<Type>)> = enum_name
            .as_ref()
            .and_then(|n| self.enums.get(n).cloned())
            .unwrap_or_default();

        let mut covered: HashSet<String> = HashSet::new();
        let mut catchall = false;
        let mut result_ty: Option<Type> = None;
        // M204 (feedback 18 de ray-remote): brazos que no pudieron inferir sus parámetros de tipo
        // (`Result.Err(e)` sin tipo esperado) se difieren y se re-chequean con el tipo que fijen
        // los demás brazos. Y a la inversa: un brazo ya tipado sirve de tipo esperado a los que siguen.
        let mut deferred: Vec<(&MatchArm, TypeError)> = Vec::new();

        for arm in arms {
            // Un brazo tras un catch-all nunca se alcanza.
            if catchall {
                return Err(self.err(arm.line, arm.col,
                    "unreachable arm: a previous arm already covers all cases".into()));
            }
            // Comprueba el patrón (recursivo, M40.1c) y obtiene las variables a ligar. La cobertura
            // (exhaustividad) se registra aparte y SOLO para brazos sin guarda: un brazo con **guarda**
            // (M40.1a) puede no casar aunque el patrón ligue → no cuenta para exhaustividad/alcance.
            let binds = self.check_subpattern(&arm.pattern, &scrut_ty)?;
            if arm.guard.is_none() {
                self.register_coverage(&arm.pattern, &mut covered, &mut catchall)?;
            }
            // Verifica la guarda (bool) y el cuerpo con esas variables en un ámbito propio,
            // propagando el tipo esperado del match a cada brazo (para construcciones como `None`).
            self.push_scope();
            for (name, ty) in binds {
                self.declare(&name, ty, false, (arm.line, arm.col));
            }
            let guard_ty = arm.guard.as_ref().map(|g| self.check_expr(g));
            let body_ty = match (expected, &result_ty) {
                (Some(exp), _) => self.check_expr_expected(&arm.body, exp),
                // M204: sin tipo esperado, el que fijaron los brazos anteriores (si es concreto).
                (None, Some(prev)) if !type_has_var_outside(prev, &self.type_params) => self.check_expr_expected(&arm.body, &prev.clone()),
                (None, _) => self.check_expr(&arm.body),
            };
            self.pop_scope();
            if let (Some(g), Some(gt)) = (arm.guard.as_ref(), guard_ty)
                && gt? != Type::Bool
            {
                return Err(self.err(g.line, g.col,
                    "a match arm guard must be of type bool".into()));
            }
            let body_ty = match body_ty {
                Ok(t) => t,
                // M204: aún sin tipo; se difiere hasta conocer el tipo del match.
                Err(e) if expected.is_none() && e.msg.starts_with("could not infer the type parameter") => {
                    deferred.push((arm, e));
                    continue;
                }
                Err(e) => return Err(e),
            };
            // M13.2b/M14: un brazo que diverge (termina en `panic`/`return`) no fija el tipo del
            // match; lo ceden los demás (igual que una rama de `if`). Así
            // `match (o) { Some(v) => v, None => panic("…") }` cuadra.
            if expr_diverges(&arm.body) {
                continue;
            }
            // Todos los brazos (no divergentes) convergen a un mismo tipo (el tipo del match).
            match &result_ty {
                None => result_ty = Some(body_ty),
                Some(prev) if *prev != body_ty => {
                    return Err(self.err(arm.body.line, arm.body.col, format!(
                        "the match arms produce different types: {} and {}", prev, body_ty
                    )));
                }
                _ => {}
            }
        }

        // M204: segunda pasada sobre los brazos diferidos, ya con el tipo del match como esperado.
        for (arm, first_err) in deferred {
            let Some(exp) = result_ty.clone().filter(|t| !type_has_var_outside(t, &self.type_params)) else { return Err(first_err) };
            let binds = self.check_subpattern(&arm.pattern, &scrut_ty)?;
            self.push_scope();
            for (name, ty) in binds {
                self.declare(&name, ty, false, (arm.line, arm.col));
            }
            let body_ty = self.check_expr_expected(&arm.body, &exp);
            self.pop_scope();
            let body_ty = body_ty?;
            if !expr_diverges(&arm.body) && exp != body_ty {
                return Err(self.err(arm.body.line, arm.body.col, format!(
                    "the match arms produce different types: {} and {}", exp, body_ty
                )));
            }
        }

        // Exhaustividad: sin catch-all, la matriz de patrones (brazos sin guarda) debe agotar el tipo
        // (M310: anidado de verdad — `Ok(Some(x)) / Ok(None) / Err(e)` ya no exige un `_`).
        if !catchall {
            let rows: Vec<Vec<Pattern>> = arms.iter().filter(|a| a.guard.is_none()).map(|a| vec![a.pattern.clone()]).collect();
            if !self.patterns_exhaust(&rows, std::slice::from_ref(&scrut_ty)) {
                let missing: Vec<&str> = variants
                    .iter()
                    .map(|(v, _)| v.as_str())
                    .filter(|v| !covered.contains(*v) && !arms.iter().any(|a| matches!(&a.pattern.kind, PatternKind::Variant { variant, .. } if variant == *v)))
                    .collect();
                if missing.is_empty() {
                    return Err(self.err(line, col, format!(
                        "non-exhaustive match on {}: some nested cases are not covered (add a '_' arm or cover every case)", scrut_ty
                    )));
                }
                return Err(self.err(line, col, format!(
                    "non-exhaustive match on '{}': missing variants: {}",
                    enum_name.as_deref().unwrap_or("?"), missing.join(", ")
                )));
            }
        }

        // Si NINGÚN brazo produjo valor (todos divergen: `return`/`panic`), el `match` diverge; le damos
        // tipo unit (antes esto hacía `panic` en el checker sobre código válido — p. ej. un `match` cuyos
        // dos brazos hacen `return`). Como statement es correcto; su valor no se alcanza nunca.
        Ok(result_ty.unwrap_or(Type::Unit))
    }

    /// Verifica el operador de propagación `expr?` (M6.3). El operando debe ser un
    /// `Result<T, E>` o un `Option<T>`; el resultado es el valor desempaquetado `T`.
    /// La función envolvente debe declarar un retorno **compatible** con lo que `?`
    /// propagaría: `Result<_, E>` con la misma `E`, o `Option<_>`.
    pub(super) fn check_try(&mut self, inner: &Expr, line: usize, col: usize) -> Result<Type, TypeError> {
        let it = self.check_expr(inner)?;
        match &it {
            Type::Enum(name, args) if name == "Result" && args.len() == 2 => {
                let (ok_ty, err_ty) = (args[0].clone(), args[1].clone());
                match &self.current_return {
                    // Mismo tipo de error → `?` propaga tal cual (M6.3).
                    Type::Enum(rn, rargs) if rn == "Result" && rargs.len() == 2 && rargs[1] == err_ty => Ok(ok_ty),
                    // M28.2: distinto tipo de error, pero hay `impl From<E1> for E2` → `?` convierte.
                    // (Solo el camino de ÉXITO diverge de M6.3; el error conserva el mismo texto para no
                    //  romper el oráculo del checker auto-alojado, que no conoce `From`.)
                    Type::Enum(rn, rargs) if rn == "Result" && rargs.len() == 2 => {
                        match (type_key_of(&err_ty), type_key_of(&rargs[1])) {
                            (Some(k1), Some(k2)) if self.from_impls.contains_key(&(k1.clone(), k2.clone())) => {
                                let mangled = self.from_impls[&(k1, k2)].clone();
                                self.try_conversions.insert((line, col), mangled);
                                Ok(ok_ty)
                            }
                            _ => Err(self.err(line, col, format!(
                                "'?' on {} requires the function to return Result<_, {}>, but it returns {}",
                                it, err_ty, self.current_return
                            ))),
                        }
                    }
                    other => Err(self.err(line, col, format!(
                        "'?' on {} requires the function to return Result<_, {}>, but it returns {}",
                        it, err_ty, other
                    ))),
                }
            }
            Type::Enum(name, args) if name == "Option" && args.len() == 1 => {
                let some_ty = args[0].clone();
                match &self.current_return {
                    Type::Enum(rn, rargs) if rn == "Option" && rargs.len() == 1 => Ok(some_ty),
                    other => Err(self.err(line, col, format!(
                        "'?' on {} requires the function to return Option<_>, but it returns {}",
                        it, other
                    ))),
                }
            }
            other => Err(self.err(inner.line, inner.col, format!(
                "'?' requires a Result or an Option, not {}", other
            ))),
        }
    }

    /// Comprueba un patrón contra el enum del escrutinio. Devuelve las variables que
    /// liga (nombre, tipo) para declararlas en el cuerpo del brazo. Actualiza el
    /// conjunto de variantes cubiertas y marca si el patrón es catch-all.
    /// Si `ty` implementa `Iterator<T>` (M40.2), devuelve `(T, next_manglado)`: el tipo de elemento
    /// (el argumento de `Option` en el retorno de `next`) y el nombre manglado de su método `next`,
    /// para que `for x in it` lo consuma. `None` si el tipo no es un iterador.
    /// #352: si el `impl Iterator` de `ty` es genérico y acotado, guarda para el `for` de
    /// `(line, col)` el valor función de su `next` con los diccionarios del bound rellenos.
    fn note_bounded_iterator(&mut self, ty: &Type, elem: &Type, line: usize, col: usize) -> Result<(), TypeError> {
        let Some(key) = type_key_of(ty) else { return Ok(()) };
        let bounded = self.generic_impls.get(&(key, "Iterator".to_string())).is_some_and(|gi| !gi.bounds.is_empty());
        if bounded {
            let mut next = self.dict_for(ty, "Iterator", "next", line, col)?;
            // El closure sale con el retorno del MÉTODO DEL TRAIT (`Option<T>`, con la `T` de
            // `Iterator<T>` sin fijar); el nativo necesita el elemento concreto para tipar el binding.
            if let ExprKind::Func(fe) = &mut next.kind {
                fe.return_type = Type::Enum("Option".to_string(), vec![elem.clone()]);
            }
            self.for_iter_bounded.insert((line, col), next);
        }
        Ok(())
    }

    /// #360/#432: un error en el cuerpo GENERADO por un `@derive` (un campo que no implementa
    /// el trait) se reporta en el `@derive`, nombrando el trait, el tipo y los campos de ese tipo.
    /// Antes salía en una posición sintética (`50999995:1`) y, entre módulos, atribuido a otro.
    fn derive_error(&self, fn_name: &str, e: TypeError) -> TypeError {
        let Some((line, col, trait_name, target)) = self.derived_fns.get(fn_name) else { return e };
        let leaf = trait_name.rsplit("::").next().unwrap_or(trait_name);
        // Los campos cuyo tipo menciona el mensaje: lo que hay que cambiar.
        let fields: Vec<String> = type_key_of(target)
            .and_then(|k| self.structs.get(&k))
            .map(|fs| {
                fs.iter()
                    .filter(|(_, ty)| !matches!(ty, Type::Int | Type::String | Type::Bool) && mentions_type(&e.msg, &ty.to_string()))
                    .map(|(n, _)| format!("'{n}'"))
                    .collect()
            })
            .unwrap_or_default();
        let hint = match fields.len() {
            0 => String::new(),
            1 => format!(" (field {})", fields[0]),
            _ => format!(" (fields {})", fields.join(", ")),
        };
        TypeError {
            msg: format!("cannot derive {leaf} for '{target}'{hint}: {}", e.msg),
            line: *line,
            col: *col,
            len: "@derive".len(),
        }
    }

    /// ¿Lleva `t` un `Show` que la forma por defecto de `print` no conoce? Un struct o enum con
    /// `impl Show` (en cualquier profundidad) o un parámetro de tipo (su bound decide en `dict_for`).
    fn has_user_show(&self, t: &Type, line: usize) -> bool {
        match t {
            Type::Var(_) => true,
            Type::Array(e) => self.has_user_show(e, line),
            Type::Struct(_, args) | Type::Enum(_, args) => {
                let own = !matches!(t, Type::Enum(n, _) if n == "Option" || n == "Result")
                    && type_key_of(t).is_some_and(|k| self.visible_method(&k, "show", line).is_some());
                own || args.iter().any(|a| self.has_user_show(a, line))
            }
            _ => false,
        }
    }

    // ----- IDEAS §129: la forma por defecto de un valor que lleva tuplas dentro -----
    //
    // En el runtime de la VM una tupla es un arreglo (erasure) y el formateador por defecto no
    // tiene el tipo: `H { t: (1, "z") }` salía `H { t: [1, z] }`, y en nativo `H { t: (1, z) }`.
    // Una tupla suelta ya pasaba por su diccionario `Show` sintetizado (M302/M316); un struct o
    // un enum SIN `Show` no tiene diccionario. Aquí se sintetiza, por tipo concreto, una función
    // `default_show#N(v: T) -> string` que da la forma por defecto con las tuplas como `(a, b)`: la
    // misma en los tres motores, porque los tres ejecutan el mismo AST. Solo donde hay una tupla
    // que alcanzar; lo demás sigue por el formateador del runtime.

    /// Los tipos de los campos (struct) o de los payloads (enum) de `t`, con sus argumentos de
    /// tipo ya sustituidos.
    fn member_types(&self, t: &Type) -> Vec<Type> {
        let (Type::Struct(n, args) | Type::Enum(n, args)) = t else { return Vec::new() };
        if let Some(fields) = self.structs.get(n) {
            let sigma: HashMap<String, Type> = self.struct_tparams.get(n).cloned().unwrap_or_default().into_iter().zip(args.iter().cloned()).collect();
            return fields.iter().map(|(_, ft)| subst(ft, &sigma)).collect();
        }
        if let Some(variants) = self.enums.get(n) {
            let sigma: HashMap<String, Type> = self.enum_tparams.get(n).cloned().unwrap_or_default().into_iter().zip(args.iter().cloned()).collect();
            return variants.iter().flat_map(|(_, payload)| payload.iter().map(|pt| subst(pt, &sigma))).collect();
        }
        Vec::new()
    }

    /// ¿Alcanza la forma por defecto de `t` una tupla? A través de arreglos, de `Option`/`Result`
    /// y de los campos de structs y enums. Un tipo con `show` propio ANIDADO en otro sin `Show`
    /// también se recorre: la forma por defecto del de fuera no usa el `show` de sus campos (ni
    /// en la VM ni en nativo), y quien imprime ese tipo directamente pasa antes por su `Show`.
    fn default_show_reaches_tuple(&self, t: &Type, line: usize, seen: &mut Vec<String>) -> bool {
        match t {
            Type::Tuple(_) => true,
            Type::Array(e) => self.default_show_reaches_tuple(e, line, seen),
            Type::Struct(_, _) | Type::Enum(_, _) => {
                let key = t.to_string();
                if seen.contains(&key) {
                    return false;
                }
                // `seen` son los tipos ya VISITADOS, no el camino: sin quitarlos al volver. Con
                // una familia de tipos que se referencian entre sí (un AST), recorrer cada
                // camino simple es factorial; la alcanzabilidad no lo necesita.
                seen.push(key);
                self.member_types(t).iter().any(|m| self.default_show_reaches_tuple(m, line, seen))
            }
            _ => false,
        }
    }

    /// ¿Sabe la síntesis mostrar `t` entero? Sus hojas tienen que ser lo que `to_string` acepta
    /// en los tres motores (primitivos, `bytes`, structs y enums); un campo función, un `Map` o
    /// un canal dejan el tipo entero en manos del formateador del runtime, como antes.
    fn default_show_supported(&self, t: &Type, line: usize, seen: &mut Vec<String>) -> bool {
        match t {
            Type::Int | Type::Float | Type::Bool | Type::String | Type::Char | Type::Bytes | Type::UInt(_) => true,
            Type::Tuple(ts) => ts.iter().all(|e| self.default_show_supported(e, line, seen)),
            Type::Array(e) => self.prelude_container_show(t).is_some() && self.default_show_supported(e, line, seen),
            Type::Struct(n, _) | Type::Enum(n, _) => {
                let key = t.to_string();
                if seen.contains(&key) {
                    return true;
                }
                if n == "Option" || n == "Result" {
                    if self.prelude_container_show(t).is_none() {
                        return false;
                    }
                } else if !self.structs.contains_key(n) && !self.enums.contains_key(n) {
                    return false;
                }
                // Visitados, como arriba: un tipo ya visto no vuelve a recorrerse.
                seen.push(key);
                self.member_types(t).iter().all(|m| self.default_show_supported(m, line, seen))
            }
            _ => false,
        }
    }

    /// El nombre de la función `fn(v: T) -> string` que da la forma por defecto de `at` con las
    /// tuplas como tuplas, como expresión. `None` si no hace falta (no hay tupla que alcanzar),
    /// si `at` no es concreto o si lleva algo que la síntesis no sabe mostrar.
    pub(super) fn default_show_dict(&self, at: &Type, line: usize, col: usize) -> Option<Expr> {
        if type_has_var(at)
            || !self.default_show_reaches_tuple(at, line, &mut Vec::new())
            || !self.default_show_supported(at, line, &mut Vec::new())
        {
            return None;
        }
        Some(ident_expr(&self.default_show_fn(at, line), line, col))
    }

    /// La función sintetizada para `t` (una por tipo concreto; se crea la primera vez). El
    /// nombre se reserva ANTES de componer el cuerpo: un tipo recursivo se llama a sí mismo.
    fn default_show_fn(&self, t: &Type, line: usize) -> String {
        let key = t.to_string();
        if let Some(name) = self.default_show_fns.borrow().0.get(&key) {
            return name.clone();
        }
        let name = {
            use std::sync::atomic::{AtomicUsize, Ordering};
            // Global, no por checker: el loader verifica por módulo y los nombres no deben chocar.
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            format!("default_show#{}", NEXT.fetch_add(1, Ordering::Relaxed))
        };
        self.default_show_fns.borrow_mut().0.insert(key, name.clone());
        let pos = default_show_fresh_line();
        let body = self.default_show_body(t, ident_expr("__v", pos, 1), line, pos);
        let function = Function {
            annotations: Vec::new(),
            is_pub: false,
            name: name.clone(),
            type_params: Vec::new(),
            bounds: Vec::new(),
            bound_args: Default::default(),
            params: vec![Param { name: "__v".into(), ty: t.clone(), line: pos, col: 1 }],
            return_type: Type::String,
            body: Block { statements: Vec::new(), tail: Some(Box::new(body)), line: pos, col: 1, end_line: pos },
            // La función se declara en la línea del sitio que la pidió (la de un usuario: el
            // nativo salta las del prelude por su línea); sus nodos, en posiciones propias.
            line,
            col: 1,
        };
        self.default_show_fns.borrow_mut().1.push(function);
        name
    }

    /// El cuerpo de la función de `t`: su forma, compuesta con la de sus partes.
    fn default_show_body(&self, t: &Type, value: Expr, line: usize, pos: usize) -> Expr {
        let at = |kind: ExprKind| Expr { kind, line: pos, col: 1 };
        let lit = |s: &str| at(ExprKind::Str(s.to_string()));
        let add = |l: Expr, r: Expr| at(ExprKind::Binary { op: BinaryOp::Add, left: Box::new(l), right: Box::new(r) });
        let joined = |parts: Vec<Expr>| {
            let mut acc: Option<Expr> = None;
            for p in parts {
                acc = Some(match acc {
                    None => p,
                    Some(prev) => add(add(prev, lit(", ")), p),
                });
            }
            acc
        };
        match t {
            Type::Tuple(ts) => {
                let parts = ts.iter().enumerate().map(|(i, et)| {
                    let elem = at(ExprKind::Field { object: Box::new(value.clone()), name: i.to_string() });
                    self.default_show_part(et, elem, line, pos)
                }).collect();
                add(add(lit("("), joined(parts).unwrap_or_else(|| lit(""))), lit(")"))
            }
            // Los contenedores del prelude (`[T]`, `Option<T>`, `Result<T, E>`) ya saben mostrarse
            // dado el `show` de sus elementos: se les pasa la función sintetizada de cada uno.
            Type::Array(_) | Type::Enum(_, _) if self.prelude_container_show(t).is_some() => {
                let (mangled, inner) = self.prelude_container_show(t).unwrap_or_else(|| crate::ice!("checked by the guard"));
                let mut args = vec![value];
                for it in &inner {
                    args.push(ident_expr(&self.default_show_fn(it, line), pos, 1));
                }
                at(ExprKind::Call { callee: Box::new(ident_expr(&mangled, pos, 1)), args })
            }
            Type::Struct(n, _) if self.structs.contains_key(n) => {
                let shown = n.rsplit("::").next().unwrap_or(n).to_string();
                let fields = self.structs.get(n).cloned().unwrap_or_default();
                let types = self.member_types(t);
                let parts: Vec<Expr> = fields.iter().zip(&types).map(|((fname, _), ft)| {
                    let fv = at(ExprKind::Field { object: Box::new(value.clone()), name: fname.clone() });
                    add(lit(&format!("{fname}: ")), self.default_show_part(ft, fv, line, pos))
                }).collect();
                add(add(lit(&format!("{shown} {{ ")), joined(parts).unwrap_or_else(|| lit(""))), lit(" }"))
            }
            Type::Enum(n, args) if self.enums.contains_key(n) => {
                let shown = n.rsplit("::").next().unwrap_or(n).to_string();
                let variants = self.enums.get(n).cloned().unwrap_or_default();
                let sigma: HashMap<String, Type> = self.enum_tparams.get(n).cloned().unwrap_or_default().into_iter().zip(args.iter().cloned()).collect();
                let mut arms = Vec::with_capacity(variants.len());
                for (vname, payload) in &variants {
                    let mut subpatterns = Vec::with_capacity(payload.len());
                    let mut parts = Vec::with_capacity(payload.len());
                    for (i, pt) in payload.iter().enumerate() {
                        let bound = format!("__p{i}");
                        subpatterns.push(Pattern { kind: PatternKind::Binding(bound.clone()), line: pos, col: 1 });
                        parts.push(self.default_show_part(&subst(pt, &sigma), ident_expr(&bound, pos, 1), line, pos));
                    }
                    let body = match joined(parts) {
                        None => lit(&format!("{shown}.{vname}")),
                        Some(inside) => add(add(lit(&format!("{shown}.{vname}(")), inside), lit(")")),
                    };
                    arms.push(MatchArm {
                        pattern: Pattern { kind: PatternKind::Variant { enum_name: n.clone(), variant: vname.clone(), subpatterns }, line: pos, col: 1 },
                        guard: None,
                        body,
                        line: pos,
                        col: 1,
                    });
                }
                at(ExprKind::Match { scrutinee: Box::new(value), arms })
            }
            _ => default_show_leaf(value),
        }
    }

    /// Una parte (un campo, un elemento, un payload) dentro del cuerpo de otra: lo que no
    /// alcanza una tupla va al formateador del runtime; lo demás, a su función sintetizada.
    fn default_show_part(&self, t: &Type, value: Expr, line: usize, pos: usize) -> Expr {
        if !self.default_show_reaches_tuple(t, line, &mut Vec::new()) {
            // Un arreglo sin tuplas no pasa por `to_string` (el nativo no lo acepta): por el
            // `show` del prelude, con la función de su elemento.
            if matches!(t, Type::Array(_)) {
                return self.default_show_body(t, value, line, pos);
            }
            return default_show_leaf(value);
        }
        let callee = ident_expr(&self.default_show_fn(t, line), pos, 1);
        Expr { kind: ExprKind::Call { callee: Box::new(callee), args: vec![value] }, line: pos, col: 1 }
    }

    /// Para `[T]`, `Option<T>` y `Result<T, E>`: el `show` manglado de su impl del prelude y los
    /// tipos cuyos diccionarios espera, en orden. `None` para cualquier otro tipo o si el impl
    /// no tiene la forma esperada (un bound que no sea `Show`).
    fn prelude_container_show(&self, t: &Type) -> Option<(String, Vec<Type>)> {
        let is_container = matches!(t, Type::Array(_)) || matches!(t, Type::Enum(n, _) if n == "Option" || n == "Result");
        if !is_container {
            return None;
        }
        let key = type_key_of(t)?;
        let gi = self.generic_impls.get(&(key.clone(), "Show".to_string()))?;
        let mut sigma: HashMap<String, Type> = HashMap::new();
        unify(&gi.target, t, &mut sigma).ok()?;
        let mut inner = Vec::with_capacity(gi.bounds.len());
        for (tp, bound) in &gi.bounds {
            if bound != "Show" {
                return None;
            }
            inner.push(sigma.get(tp)?.clone());
        }
        Some((mangle(&key, "show"), inner))
    }

    pub(super) fn iterator_of(&self, ty: &Type) -> Option<(Type, String)> {
        let key = type_key_of(ty)?;
        if !self.impl_traits.contains(&(key.clone(), "Iterator".to_string())) {
            return None;
        }
        let next_fn = self.methods.get(&(key, "next".to_string()))?.clone();
        let sig = self.functions.get(&next_fn)?;
        // Impl genérico (`impl<T> Iterator<T> for ArrayIter<T>`): el `next` manglado es una función
        // genérica; su retorno es `Option<T>` con `T` sin fijar. Unificamos el tipo del receptor
        // (`self`, params[0]) con el tipo REAL del iterable para obtener σ y sustituir el retorno →
        // el elemento sale concreto (`int` para `[int].iter()`). Para un impl concreto (Contador),
        // σ queda vacío y `Option<int>` pasa tal cual.
        let mut sigma = HashMap::new();
        if let Some(self_ty) = sig.params.first() {
            let _ = unify(self_ty, ty, &mut sigma);
        }
        // El elemento es el argumento de `Option` en el retorno de `next` (`Option<T>` → `T`).
        match subst(&sig.ret, &sigma) {
            Type::Enum(n, args) if n == "Option" && args.len() == 1 => {
                let elem = args.into_iter().next().unwrap_or_else(|| crate::ice!("Option with 1 arg but no element"));
                Some((elem, next_fn))
            }
            _ => None,
        }
    }

    /// Verifica que `pat` casa con un valor de tipo `ty` y recolecta sus bindings (nombre → tipo).
    /// Recursivo (M40.1c): un sub-patrón de variante puede ser otra variante anidada; su enum se
    /// resuelve del **tipo** del sub-valor (el payload sustituido), no de un parámetro externo.
    pub(super) fn check_subpattern(&mut self, pat: &Pattern, ty: &Type) -> Result<Vec<(String, Type)>, TypeError> {
        match &pat.kind {
            PatternKind::Wildcard => Ok(Vec::new()),
            PatternKind::Binding(name) => {
                // M10.2f: hover del binding del patrón (su declaración) → `nombre: Tipo`.
                if self.gather {
                    self.record_ident(pat.line, pat.col, name, ty, Some((pat.line, pat.col)));
                }
                Ok(vec![(name.clone(), ty.clone())])
            }
            PatternKind::Variant { enum_name: pat_enum, variant, subpatterns } => {
                let (ty_enum, targs) = match ty {
                    Type::Enum(n, args) => (n.clone(), args.clone()),
                    other => return Err(self.err(pat.line, pat.col, format!(
                        "the pattern is of enum '{}', but the value here is {}", pat_enum, other
                    ))),
                };
                if *pat_enum != ty_enum {
                    // Redacción idéntica a la original (el checker auto-alojado la espeja byte a byte).
                    return Err(self.err(pat.line, pat.col, format!(
                        "the pattern is of enum '{}', but the scrutinee is '{}'{}", pat_enum, ty_enum, self.facade_alias_hint(pat_enum)
                    )));
                }
                let variants = self.enums.get(&ty_enum)
                    .unwrap_or_else(|| crate::ice!("the enum '{}' is not in the checker table", ty_enum)).clone();
                let payload = match variants.iter().find(|(v, _)| v == variant) {
                    Some((_, p)) => p.clone(),
                    None => return Err(self.err(pat.line, pat.col, format!(
                        "the enum '{}' has no variant '{}'", ty_enum, variant
                    ))),
                };
                if subpatterns.len() != payload.len() {
                    return Err(self.err(pat.line, pat.col, format!(
                        "the pattern '{}.{}' binds {} value(s), but the variant has {}",
                        ty_enum, variant, subpatterns.len(), payload.len()
                    )));
                }
                // M10.2f: hover del enum y la variante en el patrón (como en la construcción). La
                // variante va tras `enum.` (grafía canónica sin espacios); el `+1` es el punto.
                if self.gather {
                    let def = self.type_defs.get(&ty_enum).copied();
                    self.record_named(pat.line, pat.col, ty_enum.chars().count(), format!("enum {}", ty_enum), def);
                    let vcol = pat.col + ty_enum.chars().count() + 1;
                    let signature = if payload.is_empty() {
                        format!("{}.{}", ty_enum, variant)
                    } else {
                        let type_strs: Vec<String> = payload.iter().map(|t| format!("{}", t)).collect();
                        format!("{}.{}({})", ty_enum, variant, type_strs.join(", "))
                    };
                    self.record_named(pat.line, vcol, variant.chars().count(), signature, def);
                }
                // σ del enum del sub-valor: liga sus parámetros de tipo con los argumentos del tipo.
                let tparams = self.enum_tparams.get(&ty_enum).cloned().unwrap_or_default();
                let sigma: HashMap<String, Type> = tparams.into_iter().zip(targs).collect();
                let mut binds = Vec::new();
                for (sub, pty) in subpatterns.iter().zip(&payload) {
                    binds.extend(self.check_subpattern(sub, &subst(pty, &sigma))?); // recursivo
                }
                Ok(binds)
            }
            PatternKind::Struct { name, fields } => {
                // El valor debe ser un struct con este nombre (M40.1d).
                let (sname, targs) = match ty {
                    Type::Struct(n, args) => (n.clone(), args.clone()),
                    other => return Err(self.err(pat.line, pat.col, format!(
                        "the struct pattern '{}' does not match: the value here is {}", name, other
                    ))),
                };
                if *name != sname {
                    return Err(self.err(pat.line, pat.col, format!(
                        "the pattern is of struct '{}', but the value here is of struct '{}'", name, sname
                    )));
                }
                if let Some(capsule) = self.opaque_outside(&sname, pat.line) {
                    return Err(self.err(pat.line, pat.col, format!(
                        "'{}' is opaque outside the capsule '{capsule}': it cannot be destructured here",
                        sname.rsplit("::").next().unwrap_or(&sname)
                    )));
                }
                // Fuzz (oct 2026): en `check_all` un tipo desconocido en una FIRMA se acumula y el
                // chequeo sigue, así que un valor de un struct que no existe puede llegar aquí; es
                // un error del usuario, no una ICE.
                let Some(struct_fields) = self.structs.get(&sname).cloned() else {
                    return Err(self.err(pat.line, pat.col, format!("unknown type: '{}' not declared", sname)));
                };
                // σ del struct: liga sus parámetros de tipo con los argumentos (`Par<int,bool>`).
                let tparams = self.struct_tparams.get(&sname).cloned().unwrap_or_default();
                let sigma: HashMap<String, Type> = tparams.into_iter().zip(targs).collect();
                let mut binds = Vec::new();
                for (fname, fpat) in fields {
                    let fty = match struct_fields.iter().find(|(f, _)| f == fname) {
                        Some((_, t)) => subst(t, &sigma),
                        None => return Err(self.err(fpat.line, fpat.col, format!(
                            "the struct '{}' has no field '{}'", sname, fname
                        ))),
                    };
                    binds.extend(self.check_subpattern(fpat, &fty)?); // recursivo
                }
                Ok(binds)
            }
            // M310 (findings #53): patrón de tupla — el valor debe ser una tupla de la misma aridad.
            PatternKind::Tuple(subs) => {
                let elems = match ty {
                    Type::Tuple(ts) => ts.clone(),
                    other => return Err(self.err(pat.line, pat.col, format!(
                        "the pattern is a tuple of {} element(s), but the value here is {}", subs.len(), other
                    ))),
                };
                if elems.len() != subs.len() {
                    return Err(self.err(pat.line, pat.col, format!(
                        "the pattern is a tuple of {} element(s), but the value here is a tuple of {}", subs.len(), elems.len()
                    )));
                }
                let mut binds = Vec::new();
                for (sub, ety) in subs.iter().zip(&elems) {
                    binds.extend(self.check_subpattern(sub, ety)?);
                }
                Ok(binds)
            }
            // M310 (findings #44): patrón literal — del mismo tipo que el valor; no liga nada.
            PatternKind::Literal(e) => {
                let lt = self.check_expr(e)?;
                if lt != *ty {
                    return Err(self.err(pat.line, pat.col, format!(
                        "the literal pattern is {}, but the value here is {}", lt, ty
                    )));
                }
                if matches!(lt, Type::Float) {
                    return Err(self.err(pat.line, pat.col, "a float cannot be a match pattern (compare with a guard)".into()));
                }
                Ok(Vec::new())
            }
        }
    }

    /// M310 (findings #53): exhaustividad REAL sobre patrones anidados (el algoritmo de la matriz
    /// de patrones): `rows` son los patrones de los brazos sin guarda, `tys` los tipos de las
    /// columnas. Una columna de enum se especializa por variante; una tupla se expande en sus
    /// posiciones; un struct en sus campos; un tipo "infinito" (int/string/char…) solo se agota con
    /// un comodín (los literales nunca lo agotan). Así `Ok(Some(x)) / Ok(None) / Err(e)` es
    /// exhaustivo sin catch-all, y `(Ok(a), Ok(b)) / (Err(e), _) / (_, Err(e))` también.
    fn patterns_exhaust(&self, rows: &[Vec<Pattern>], tys: &[Type]) -> bool {
        if tys.is_empty() {
            return !rows.is_empty();
        }
        let ty = self.resolve_type(&tys[0]);
        let rest: Vec<Type> = tys[1..].to_vec();
        let wild = |line: usize, col: usize| Pattern { kind: PatternKind::Wildcard, line, col };
        let is_wild = |p: &Pattern| matches!(p.kind, PatternKind::Wildcard | PatternKind::Binding(_));
        // Una fila toda de comodines casa con cualquier valor: agotado. Y si ninguna fila tiene un
        // constructor en la primera columna, no hay nada que expandir: se pasa a las siguientes.
        // (Sin este corte, un tipo RECURSIVO —`enum List { Cons(int, List), Nil }`— con un comodín
        // se expandiría sin fin.)
        if rows.iter().any(|r| r.iter().all(is_wild)) {
            return true;
        }
        if rows.iter().all(|r| is_wild(&r[0])) {
            let spec: Vec<Vec<Pattern>> = rows.iter().map(|r| r[1..].to_vec()).collect();
            return self.patterns_exhaust(&spec, &rest);
        }
        match &ty {
            Type::Enum(name, targs) => {
                let Some(variants) = self.enums.get(name).cloned() else { return false };
                let tparams = self.enum_tparams.get(name).cloned().unwrap_or_default();
                let sigma: HashMap<String, Type> = tparams.into_iter().zip(targs.iter().cloned()).collect();
                for (vname, payload) in &variants {
                    let payload: Vec<Type> = payload.iter().map(|t| subst(t, &sigma)).collect();
                    let mut spec: Vec<Vec<Pattern>> = Vec::new();
                    for row in rows {
                        let head = &row[0];
                        let mut new_row: Vec<Pattern> = match &head.kind {
                            PatternKind::Variant { variant, subpatterns, .. } if variant == vname => subpatterns.clone(),
                            PatternKind::Variant { .. } => continue,
                            _ if is_wild(head) => payload.iter().map(|_| wild(head.line, head.col)).collect(),
                            _ => continue,
                        };
                        new_row.extend(row[1..].iter().cloned());
                        spec.push(new_row);
                    }
                    let mut sub_tys = payload;
                    sub_tys.extend(rest.iter().cloned());
                    if !self.patterns_exhaust(&spec, &sub_tys) {
                        return false;
                    }
                }
                true
            }
            Type::Tuple(elems) => {
                let mut spec: Vec<Vec<Pattern>> = Vec::new();
                for row in rows {
                    let head = &row[0];
                    let mut new_row: Vec<Pattern> = match &head.kind {
                        PatternKind::Tuple(subs) => subs.clone(),
                        _ if is_wild(head) => elems.iter().map(|_| wild(head.line, head.col)).collect(),
                        _ => continue,
                    };
                    new_row.extend(row[1..].iter().cloned());
                    spec.push(new_row);
                }
                let mut sub_tys = elems.clone();
                sub_tys.extend(rest.iter().cloned());
                self.patterns_exhaust(&spec, &sub_tys)
            }
            Type::Struct(name, targs) if self.structs.contains_key(name) => {
                let fields = self.structs.get(name).cloned().unwrap_or_default();
                let tparams = self.struct_tparams.get(name).cloned().unwrap_or_default();
                let sigma: HashMap<String, Type> = tparams.into_iter().zip(targs.iter().cloned()).collect();
                let mut spec: Vec<Vec<Pattern>> = Vec::new();
                for row in rows {
                    let head = &row[0];
                    let mut new_row: Vec<Pattern> = match &head.kind {
                        PatternKind::Struct { fields: pf, .. } => fields
                            .iter()
                            .map(|(fname, _)| pf.iter().find(|(n, _)| n == fname).map(|(_, p)| p.clone()).unwrap_or_else(|| wild(head.line, head.col)))
                            .collect(),
                        _ if is_wild(head) => fields.iter().map(|_| wild(head.line, head.col)).collect(),
                        _ => continue,
                    };
                    new_row.extend(row[1..].iter().cloned());
                    spec.push(new_row);
                }
                let mut sub_tys: Vec<Type> = fields.iter().map(|(_, t)| subst(t, &sigma)).collect();
                sub_tys.extend(rest.iter().cloned());
                self.patterns_exhaust(&spec, &sub_tys)
            }
            Type::Bool => {
                // bool: `true` y `false` juntos agotan la columna (además del comodín).
                for want in [true, false] {
                    let spec: Vec<Vec<Pattern>> = rows
                        .iter()
                        .filter(|r| match &r[0].kind {
                            PatternKind::Literal(Expr { kind: ExprKind::Bool(b), .. }) => *b == want,
                            _ => is_wild(&r[0]),
                        })
                        .map(|r| r[1..].to_vec())
                        .collect();
                    if !self.patterns_exhaust(&spec, &rest) {
                        return false;
                    }
                }
                true
            }
            _ => {
                // int/string/char/…: solo un comodín agota la columna (los literales no).
                let spec: Vec<Vec<Pattern>> = rows.iter().filter(|r| is_wild(&r[0])).map(|r| r[1..].to_vec()).collect();
                self.patterns_exhaust(&spec, &rest)
            }
        }
    }

    /// Registra la cobertura del patrón de **primer nivel** para la exhaustividad (conservadora,
    /// M40.1c): una variante cuenta como cubierta solo si TODOS sus sub-patrones son catch-all
    /// (`_`/binding); si alguno es una variante anidada, NO se marca (hace falta un fallback). Un
    /// `_`/binding de primer nivel es catch-all total. Repetir una variante ya cubierta = inalcanzable.
    pub(super) fn register_coverage(
        &self,
        pat: &Pattern,
        covered: &mut HashSet<String>,
        catchall: &mut bool,
    ) -> Result<(), TypeError> {
        match &pat.kind {
            PatternKind::Wildcard | PatternKind::Binding(_) => *catchall = true,
            PatternKind::Variant { variant, subpatterns, .. } => {
                // Cubre la variante si todos sus sub-patrones son **irrefutables** (siempre casan):
                // `_`/binding o un struct de campos irrefutables (`Punto { x, y }`). Una variante
                // anidada es refutable → no cubre (conservador; hace falta un fallback).
                let covers_all = subpatterns.iter().all(is_irrefutable);
                if covers_all {
                    if !covered.insert(variant.clone()) {
                        return Err(self.err(pat.line, pat.col, format!(
                            "the variant '{}' is already covered by a previous arm", variant
                        )));
                    }
                }
                // Si no cubre todo (un sub-patrón anidado), no se marca: sigue haciendo falta un fallback.
            }
            // Un patrón de struct de primer nivel (escrutinio struct, M310) o una tupla irrefutable
            // cubren todo; un literal no cubre nada (la exhaustividad real la decide `patterns_exhaust`).
            PatternKind::Struct { .. } | PatternKind::Tuple(_) => {
                if is_irrefutable(pat) {
                    *catchall = true;
                }
            }
            PatternKind::Literal(_) => {}
        }
        Ok(())
    }

    /// Verifica `obj.name` y devuelve el tipo del campo. Para un struct genérico, el
    /// tipo del campo se **sustituye** con los argumentos de tipo del objeto: el campo
    /// `primero: A` de `Par<int, bool>` es un `int`.
    pub(super) fn check_field(&mut self, object: &Expr, name: &str) -> Result<Type, TypeError> {
        let ot = self.check_expr(object)?;
        // M45: completion de miembros. El LSP repara `recv.` como `recv.<centinela>`; aquí, con el
        // tipo del receptor ya calculado, enumeramos sus miembros en vez de dar error por miembro
        // inexistente. Devolvemos Unit para que el chequeo (best-effort) no aborte antes de recogerlo.
        if self.completing && name == COMPLETION_SENTINEL {
            self.member_hits = self.enumerate_members(&ot, object.line);
            return Ok(Type::Unit);
        }
        // Acceso a **tupla** `t.0` (M27.1): un nombre de campo numérico solo es válido sobre una tupla.
        if let Type::Tuple(elems) = &ot {
            let idx: usize = name.parse().map_err(|_| self.err(object.line, object.col,
                format!("cannot access '.{}' on a tuple (use an index like .0)", name)))?;
            if idx >= elems.len() {
                return Err(self.err(object.line, object.col, format!(
                    "the tuple has {} elements; index .{} is out of range", elems.len(), idx)));
            }
            return Ok(elems[idx].clone());
        }
        match ot {
            Type::Struct(sname, targs) => {
                // Fuzz (oct 2026): `fn f() -> ui.Opts` sin importar `ui` y luego `f().title` — en
                // `check_all` el tipo desconocido de la firma ya se acumuló y el chequeo sigue: error
                // normal, no ICE.
                let Some(fields) = self.structs.get(&sname) else {
                    return Err(self.err(object.line, object.col, format!("unknown type: '{}' not declared", sname)));
                };
                if let Some(capsule) = self.opaque_outside(&sname, object.line) {
                    return Err(self.err(object.line, object.col, format!(
                        "'{}' is opaque outside the capsule '{capsule}': its fields are not accessible here (field '{name}')",
                        sname.rsplit("::").next().unwrap_or(&sname)
                    )));
                }
                let (fi, fty) = match fields.iter().enumerate().find(|(_, (fname, _))| fname == name) {
                    Some((i, (_, fty))) => (i, fty.clone()),
                    None => return Err(self.err(object.line, object.col, format!("the struct '{}' has no field '{}'", sname, name))),
                };
                let tparams = self.struct_tparams.get(&sname).cloned().unwrap_or_default();
                let sigma: HashMap<String, Type> = tparams.into_iter().zip(targs).collect();
                let result = subst(&fty, &sigma);
                // M10.2g: hover del **campo** en su posición (nombre tras el `.`); un campo de datos
                // no tiene declaración de función → sin `def`.
                self.record_field_hover(object.line, object.col, name, &result, None);
                let def = self.struct_field_pos.get(&sname).and_then(|v| v.get(fi)).copied();
                self.record_field_def(object.line, object.col, name, def);
                Ok(result)
            }
            other => Err(self.err(object.line, object.col, format!("cannot access '.{}' on a {} (not a struct)", name, other))),
        }
    }

    // ----- Expresiones (devuelven su tipo) -----

    /// Verifica una expresión con un **tipo esperado** del contexto (chequeo
    /// bidireccional, M6.2). Solo unos pocos nodos lo aprovechan —la construcción de
    /// enums/structs, el arreglo vacío `[]`, y las formas "transparentes" que lo
    /// propagan (`if`/`match`/bloque)—; el resto delega en `check_expr` (que lo
    /// ignora). El llamador compara igualmente el resultado con lo que necesita.
    pub(super) fn check_expr_expected(&mut self, expr: &Expr, expected: &Type) -> Result<Type, TypeError> {
        let saved = self.break_ok;
        if !is_block_form(expr) {
            self.break_ok = false;
        }
        let r = self.check_expr_expected_inner(expr, expected);
        self.break_ok = saved;
        r
    }

    fn check_expr_expected_inner(&mut self, expr: &Expr, expected: &Type) -> Result<Type, TypeError> {
        // M9.3b: si se espera un `dyn Trait`, un valor **concreto** que implemente el trait
        // se **coerciona** al trait object. Las formas que propagan el tipo esperado
        // (`if`/`match`/`bloque`) NO se interceptan aquí: dejan que la coerción ocurra en
        // sus hojas (cada rama por separado), igual que el resto del chequeo bidireccional.
        if let Type::Dyn(traits) = expected {
            let propagates = matches!(expr.kind, ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_));
            if !propagates {
                return self.coerce_to_dyn(expr, &traits.clone(), expr.line, expr.col);
            }
        }
        // M315 (findings #70): un builtin en posición de VALOR con tipo función esperado
        // (`xs.map(to_string)`, `let f: fn(int) -> string = to_string`) — su regla de tipado, aplicada
        // a los params esperados, da el retorno; el lowering lo convierte en un closure que lo llama.
        if let Type::Fn(params, _) = expected
            && let Some(b) = self.builtin_as_value(expr)
            && !params.iter().any(type_has_var)
        {
            let params: Vec<Type> = params.iter().map(|p| self.resolve_type(p)).collect();
            // Revisión de 1.27.109: `to_string` como valor sobre un tipo con `Show` daría la forma
            // por defecto e ignoraría el `show` del usuario; se pide el método.
            if b.name == "to_string"
                && let [p] = params.as_slice()
                && matches!(p, Type::Struct(_, _) | Type::Enum(_, _))
                && type_key_of(p).is_some_and(|k| self.visible_method(&k, "show", expr.line).is_some())
            {
                return Err(self.err(expr.line, expr.col, format!(
                    "the builtin 'to_string' cannot be used as a value of type {expected}: {p} has its own 'show'; pass a function that calls it, e.g. 'fn(x: {p}) -> string {{ x.show() }}'"
                )));
            }
            return match (b.check)(&params) {
                Ok(ret) => {
                    let ret = self.resolve_type(&ret);
                    self.builtin_value_sites.insert((expr.line, expr.col), (b.name.to_string(), params.clone(), ret.clone()));
                    // IDEAS §129: `xs.map(to_string)` sobre un tipo con tuplas dentro. El closure
                    // que envuelve al builtin llama a `to_string($bv0)` en ESTA posición; con el
                    // sitio registrado, la bajada lo cambia por la forma compuesta.
                    if b.name == "to_string"
                        && let [p] = params.as_slice()
                        && matches!(p, Type::Struct(_, _) | Type::Enum(_, _))
                        && let Some(dict) = self.default_show_dict(p, expr.line, expr.col)
                    {
                        self.default_show_sites.insert((expr.line, expr.col), dict);
                    }
                    Ok(Type::Fn(params, Box::new(ret)))
                }
                Err((_, msg)) => Err(self.err(expr.line, expr.col, format!(
                    "the builtin '{}' cannot be used as a value of type {}: {}", b.name, expected, msg
                ))),
            };
        }
        // M28.3b: un literal entero adopta el ancho sin signo esperado (`let x: u8 = 5`).
        if let Type::UInt(w) = expected {
            if let Some(t) = self.coerce_uint_literal(expr, *w)? {
                return Ok(t);
            }
            // Un binario aritmético/bit a bit (mismo tipo que sus operandos) propaga el ancho a
            // ambos lados: `let z: u8 = 200 + 100` coerciona los dos literales. Solo si ambos
            // acaban siendo el uint esperado; si no, se cae al chequeo normal (que da el error).
            if let ExprKind::Binary { op, left, right } = &expr.kind {
                if is_width_preserving(*op) {
                    // M192: el intento se hace sobre una COPIA de los sitios de literal: si no cuaja
                    // (un lado no acaba siendo el uint esperado), los literales que sí se coercionaron
                    // quedaban registrados y el lowering los casteaba a un ancho que el chequeo normal
                    // nunca validó (ICE en runtime con `v >> (32 - n)`).
                    let saved_sites = self.uint_literal_sites.clone();
                    let lt = self.check_expr_expected(left, expected)?;
                    // La CUENTA de un desplazamiento es un conteo (`int`): no hereda el esperado.
                    let rt = if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
                        self.check_expr(right)?
                    } else {
                        self.check_expr_expected(right, expected)?
                    };
                    let count_ok = matches!(op, BinaryOp::Shl | BinaryOp::Shr) && rt == Type::Int;
                    if lt == *expected && (rt == *expected || count_ok) {
                        return Ok(expected.clone());
                    }
                    self.uint_literal_sites = saved_sites;
                }
            }
        }
        // M48.1: función asociada `Tipo.fn(args)` (`Map.new()`, `Channel.new()`, `Channel.bounded(n)`)
        // con tipo esperado → su resultado (Map/Channel) se fija desde el esperado (indeterminado, como
        // `[]`/`None`). Antes eran `map_new()`/`channel()` (builtins de función libre).
        if let ExprKind::Call { callee, args } = &expr.kind {
            if let Some(r) = self.try_assoc_call(callee, args, Some(expected), expr.line, expr.col) {
                return r;
            }
        }
        match &expr.kind {
            // M40.3b: llamada a una función **genérica** de usuario en contexto tipado. Se pasa el
            // esperado para rellenar los parámetros de tipo que los argumentos no determinen (p. ej.
            // un constructor vacío `set_new() -> Set<T>`). No afecta a builtins/variables-función ni a
            // funciones no genéricas (caen al chequeo normal).
            ExprKind::Call { callee, args }
                if matches!(&callee.kind, ExprKind::Ident(n)
                    if crate::builtins::lookup(n).is_none()
                       && self.lookup(n).is_none()
                       && self.functions.get(n).is_some_and(|s| !s.type_params.is_empty())) =>
            {
                let name = match &callee.kind { ExprKind::Ident(n) => n.clone(), _ => crate::ice!("callee guaranteed Ident by the match guard") };
                if let Some(sig) = self.functions.get(&name).filter(|_| self.gather) {
                    let ty = Type::Fn(sig.params.clone(), Box::new(sig.ret.clone()));
                    let def = self.fn_defs.get(&name).copied();
                    self.record_ident(callee.line, callee.col, &name, &ty, def);
                }
                self.check_named_call(&name, args, expr.line, expr.col, Some(expected))
            }
            ExprKind::StructLit { name, fields } => {
                self.check_struct_lit(name, fields, Some(expected), expr.line, expr.col)
            }
            ExprKind::EnumLit { enum_name, variant, args } => {
                self.check_enum_lit(enum_name, variant, args, Some(expected), expr.line, expr.col)
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_match(scrutinee, arms, Some(expected), expr.line, expr.col)
            }
            ExprKind::Block(b) => self.check_block_expected(b, expected),
            // M384 (ray-elements #137): una tupla con tipo esperado `(A, B, …)` de la misma aridad
            // pasa cada esperado a su elemento — así `("error", Option.None)` toma `Option<string>`
            // del otro brazo del `match` (o del retorno) igual que lo haría un `Option.None` suelto.
            // Otra aridad: chequeo normal (el error de tipos lo da quien pidió el esperado).
            ExprKind::TupleLit(elems) => match expected {
                Type::Tuple(exps) if exps.len() == elems.len() => {
                    let mut tys = Vec::with_capacity(elems.len());
                    for (e, exp) in elems.iter().zip(exps.iter()) {
                        tys.push(self.check_expr_expected(e, exp)?);
                    }
                    Ok(Type::Tuple(tys))
                }
                _ => self.check_expr(expr),
            },
            // Arreglo: con un tipo esperado `[T]`, el vacío adopta `[T]` (arregla la
            // aspereza histórica) y los elementos se chequean contra `T`.
            ExprKind::ArrayLit(elems) => match expected {
                Type::Array(elem_exp) => {
                    for e in elems {
                        let t = self.check_expr_expected(e, elem_exp)?;
                        if t != **elem_exp {
                            return Err(self.err(e.line, e.col, format!(
                                "the array elements must be {}, not {}", elem_exp, t
                            )));
                        }
                    }
                    Ok(Type::Array(elem_exp.clone()))
                }
                _ => self.check_expr(expr),
            },
            // M48.2: literal de Map `[k: v, …]` con tipo esperado `Map<K,V>` → cada clave contra K, cada
            // valor contra V. `[:]` vacío se fija aquí (indeterminado, como `[]`). Sin esperado-Map, cae
            // a `check_expr` (que infiere de los pares o exige anotar el vacío).
            ExprKind::MapLit(pares) => match expected {
                Type::Map(kexp, vexp) => {
                    // Clave hashable. Con incógnitas dentro (el literal es el campo de un struct
                    // genérico que se está construyendo: `Grid { m: [("a", 1): 2] }` contra
                    // `Map<(A, int), int>`) no hay nada que comprobar todavía: el bound del
                    // struct lo valida al resolver `A`.
                    if !type_has_var(expected) {
                        self.ensure_type(expected, expr.line, expr.col)?;
                    }
                    for (k, v) in pares {
                        let kt = self.check_expr_expected(k, kexp)?;
                        if kt != **kexp {
                            return Err(self.err(k.line, k.col, format!(
                                "the Map keys must be {}, not {}", kexp, kt)));
                        }
                        let vt = self.check_expr_expected(v, vexp)?;
                        if vt != **vexp {
                            return Err(self.err(v.line, v.col, format!(
                                "the Map values must be {}, not {}", vexp, vt)));
                        }
                    }
                    Ok(expected.clone())
                }
                _ => self.check_expr(expr),
            },
            ExprKind::If { cond, then_branch, else_branch } => {
                let ct = self.check_expr(cond)?;
                if ct != Type::Bool {
                    return Err(self.err(cond.line, cond.col, format!("the if condition must be bool, not {}", ct)));
                }
                let then_ty = self.check_block_expected(then_branch, expected)?;
                match else_branch {
                    None => {
                        if then_ty != Type::Unit {
                            return Err(self.err(expr.line, expr.col, format!(
                                "an if without else has type unit, but its branch produces {} (add an else)", then_ty
                            )));
                        }
                        Ok(Type::Unit)
                    }
                    Some(else_e) => {
                        let else_ty = self.check_expr_expected(else_e, expected)?;
                        // M13.2a: una rama divergente (p.ej. `panic`) cede el tipo a la otra.
                        if block_diverges(then_branch) {
                            return Ok(else_ty);
                        }
                        if expr_diverges(else_e) {
                            return Ok(then_ty);
                        }
                        if then_ty != else_ty {
                            return Err(self.err(expr.line, expr.col, format!(
                                "the if branches have different types: {} and {}", then_ty, else_ty
                            )));
                        }
                        Ok(then_ty)
                    }
                }
            }
            // El tipo esperado no aporta a las demás formas: chequeo normal.
            _ => self.check_expr(expr),
        }
    }

    /// Coerciona una expresión a `dyn Trait` (M9.3b): un valor concreto que implemente el
    /// trait se envuelve (en el lowering) en el struct sintetizado del trait object. Si ya
    /// es un `dyn Trait` del mismo trait, no hay coerción. Registra el sitio y devuelve
    /// `dyn Trait` como tipo.
    pub(super) fn coerce_to_dyn(&mut self, expr: &Expr, traits: &[String], line: usize, col: usize) -> Result<Type, TypeError> {
        let current = self.check_expr(expr)?;
        // El origen ya es un trait object: misma identidad (nada que hacer) o **upcasting** a un
        // subconjunto (M9.5b: olvidar traits, `dyn S1` → `dyn S2` con S2 ⊆ S1).
        if let Type::Dyn(source) = &current {
            if source.as_slice() == traits {
                return Ok(current);
            }
            if traits.iter().all(|t| source.contains(t)) {
                self.dyn_upcasts.entry((line, col)).or_default().push((dyn_chain_count(expr), traits.to_vec()));
                return Ok(Type::Dyn(traits.to_vec()));
            }
            return Err(self.err(line, col, format!(
                "cannot convert 'dyn {}' into 'dyn {}': can only upcast to a subset of traits",
                source.join(" + "), traits.join(" + ")
            )));
        }
        let key = type_key_of(&current).ok_or_else(|| self.err(line, col, format!(
            "cannot convert {} into 'dyn {}'", current, traits.join(" + ")
        )))?;
        // El tipo concreto debe implementar **todos** los traits del conjunto.
        for tr in traits {
            if !self.impl_traits.contains(&(key.clone(), tr.clone())) {
                return Err(self.err(line, col, format!(
                    "{} does not implement '{}': it cannot be used as 'dyn {}'", current, tr, traits.join(" + ")
                )));
            }
        }
        // La vtable: un valor función por método de la **unión** (orden canónico: traits del
        // conjunto, métodos en orden de declaración). `dict_for` elige el método manglado plano
        // (impl concreto/genérico sin bounds) o un closure anidado (impl genérico acotado, M9.4).
        let mut vtable = Vec::new();
        for tr in traits {
            let methods = self.traits.get(tr).cloned().unwrap_or_default();
            for m in &methods {
                vtable.push(self.dict_for(&current, tr, &m.name, line, col)?);
            }
        }
        self.dyn_coercions.entry((line, col)).or_default().push((dyn_chain_count(expr), (traits.to_vec(), vtable)));
        Ok(Type::Dyn(traits.to_vec()))
    }

    /// Como `check_block`, pero el valor final (la *tail*) se verifica con un tipo
    /// esperado, que se propaga al `match`/`if` que sea esa expresión final.
    pub(super) fn check_block_expected(&mut self, block: &Block, expected: &Type) -> Result<Type, TypeError> {
        self.push_scope();
        let mut err = None;
        for stmt in &block.statements {
            if let Err(e) = self.check_stmt(stmt) {
                err = Some(e);
                break;
            }
        }
        let result = match err {
            Some(e) => Err(e),
            None => match &block.tail {
                Some(e) => self.check_expr_expected(e, expected),
                None => Ok(Type::Unit),
            },
        };
        self.pop_scope();
        result
    }

    pub(super) fn check_expr(&mut self, expr: &Expr) -> Result<Type, TypeError> {
        // M191: la espina de sentencias solo atraviesa las formas-con-bloque; cualquier otra
        // expresión (llamada, operador, literal, índice…) la cierra para lo que tenga dentro.
        let saved = self.break_ok;
        if !is_block_form(expr) {
            self.break_ok = false;
        }
        let r = self.check_expr_inner(expr);
        self.break_ok = saved;
        r
    }

    fn check_expr_inner(&mut self, expr: &Expr) -> Result<Type, TypeError> {
        match &expr.kind {
            // M192: un literal con sufijo (`255u8`, `0xFFu32`) o amplio (`0xFFFFFFFFFFFFFFFF`, solo
            // cabe en u64) es directamente `uN`, sin contexto: se registra como sitio uint.
            ExprKind::Int(_, radix) => match radix.fixed_width() {
                Some(w) => {
                    self.uint_literal_sites.insert((expr.line, expr.col), w);
                    Ok(Type::UInt(w))
                }
                None => Ok(Type::Int),
            },
            ExprKind::Float(_) => Ok(Type::Float),
            ExprKind::Bool(_) => Ok(Type::Bool),
            ExprKind::Str(_) => Ok(Type::String),
            ExprKind::Char(_) => Ok(Type::Char),
            ExprKind::Bytes(_) => Ok(Type::Bytes),

            ExprKind::Ident(name) => {
                // Una variable tapa a una función con el mismo nombre.
                if let Some(v) = self.lookup(name) {
                    let ty = v.ty.clone();
                    let def = v.def;
                    self.record_ident(expr.line, expr.col, name, &ty, Some(def)); // M10.2b
                    return Ok(ty);
                }
                // Un nombre de función de nivel superior es un valor de primera
                // clase: su tipo es el tipo función correspondiente (M4.1). Una
                // función **genérica** no puede tomarse como valor (su tipo no es un
                // `fn(...)` concreto): hay que llamarla directamente (M6.1).
                // M27.5: una constante de nivel superior (global) resuelve a su tipo.
                if let Some(ty) = self.consts.get(name) {
                    let ty = ty.clone();
                    let def = self.const_defs.get(name).copied();
                    self.record_ident(expr.line, expr.col, name, &ty, def); // hover/def de la const
                    return Ok(ty);
                }
                if let Some(sig) = self.functions.get(name) {
                    if !sig.type_params.is_empty() {
                        return Err(self.err(expr.line, expr.col, format!(
                            "cannot use the generic function '{}' as a value; call it directly", name
                        )));
                    }
                    // Una `extern fn` no tiene cuerpo que los motores puedan tomar como valor
                    // (antes: ICE del compilador). Vale también para pasarla como callback.
                    if self.extern_fns.contains(name) {
                        // El nombre como lo escribe el usuario: `mod.f`, no el interno `mod::f`.
                        let shown = name.replace("::", ".");
                        return Err(self.err(expr.line, expr.col, format!(
                            "cannot use the extern function '{0}' as a value; wrap it in a function: fn(…) {{ {0}(…) }}", shown
                        )));
                    }
                    let ty = Type::Fn(sig.params.clone(), Box::new(sig.ret.clone()));
                    let def = self.fn_defs.get(name).copied();
                    self.record_ident(expr.line, expr.col, name, &ty, def); // M10.2b
                    return Ok(ty);
                }
                // M315: un builtin solo es valor donde se espera un tipo función (su firma depende
                // del tipo del argumento); sin esperado, se dice cómo.
                if crate::builtins::lookup(name).is_some() {
                    return Err(self.err(expr.line, expr.col, format!(
                        "name '{}' not declared (the builtin '{}' can be a value only where a function type is expected: annotate it, e.g. 'let f: fn(int) -> string = {}', or pass it to a function parameter)",
                        name, name, name
                    )));
                }
                let hint = self.facade_alias_hint(name);
                Err(self.err(expr.line, expr.col, format!("name '{}' not declared{hint}", name)))
            }

            ExprKind::Unary { op, expr: inner } => {
                let t = self.check_expr(inner)?;
                match op {
                    UnaryOp::Neg if t == Type::Int || t == Type::Float => Ok(t),
                    // M28.1: sobrecarga de `-` unario vía el trait `Neg`. Si el tipo lo implementa,
                    // `-x` baja a `x.neg()`.
                    UnaryOp::Neg => match type_key_of(&t) {
                        Some(key) if self.impl_traits.contains(&(key.clone(), "Neg".to_string())) => {
                            self.op_sites.insert((expr.line, expr.col, "Neg".to_string()), ident_expr(&mangle(&key, "neg"), expr.line, expr.col));
                            Ok(t)
                        }
                        _ => Err(self.err(expr.line, expr.col, format!("cannot negate (-) a {}", t))),
                    },
                    UnaryOp::Not if t == Type::Bool => Ok(Type::Bool),
                    // M188: sobre un entero, la pista que evita el rodeo `v ^ 0xFFFFFFFF` (ray-remote).
                    UnaryOp::Not if t == Type::Int || matches!(t, Type::UInt(_)) => Err(self.err(
                        expr.line,
                        expr.col,
                        format!("'!' requires bool, not {} (for a bitwise NOT use '~')", t),
                    )),
                    UnaryOp::Not => Err(self.err(expr.line, expr.col, format!("'!' requires bool, not {}", t))),
                    // M19.3a: NOT bit a bit, int → int. M28.3: también sobre uint (mismo ancho).
                    UnaryOp::BitNot if t == Type::Int => Ok(Type::Int),
                    UnaryOp::BitNot if matches!(t, Type::UInt(_)) => Ok(t),
                    UnaryOp::BitNot => Err(self.err(expr.line, expr.col, format!("'~' requires int, not {}", t))),
                }
            }

            ExprKind::Binary { op, left, right } => self.check_binary(*op, left, right, expr.line, expr.col),

            ExprKind::Call { callee, args } => self.check_call(callee, args, expr.line, expr.col),

            ExprKind::ArrayLit(elems) => {
                if elems.is_empty() {
                    return Err(self.err(expr.line, expr.col,
                        "cannot infer the type of [] here; annotate it (e.g. let xs: [int] = [];)".into()));
                }
                // raysolve #358: un elemento que solo no se puede tipar por falta de contexto (un
                // `[]`, un `Option.None`) toma el tipo de sus hermanos: `[[1, 2], []]` es `[[int]]`.
                // El tipo sale del primer elemento que se tipa solo, esté donde esté.
                let needs_context = |e: &TypeError| {
                    e.msg.starts_with("cannot infer the type of [] here") || e.msg.starts_with("could not infer the type parameter")
                };
                let mut first: Option<(usize, Type)> = None;
                let mut pending: Option<TypeError> = None;
                for (i, e) in elems.iter().enumerate() {
                    match self.check_expr(e) {
                        Ok(t) => {
                            first = Some((i, t));
                            break;
                        }
                        Err(err) if needs_context(&err) => {
                            pending.get_or_insert(err);
                        }
                        Err(err) => return Err(err),
                    }
                }
                let Some((at, first)) = first else {
                    return Err(pending.unwrap_or_else(|| crate::ice!("a non-empty array without a typed element has an error")));
                };
                for (i, e) in elems.iter().enumerate() {
                    if i == at {
                        continue;
                    }
                    let t = match if i < at { Err(None) } else { self.check_expr(e).map_err(Some) } {
                        Ok(t) => t,
                        Err(Some(err)) if !needs_context(&err) => return Err(err),
                        Err(_) => self.check_expr_expected(e, &first)?,
                    };
                    if t != first {
                        return Err(self.err(e.line, e.col, format!(
                            "the array elements must be of the same type: {} and {}", first, t
                        )));
                    }
                }
                Ok(Type::Array(Box::new(first)))
            }

            // M48.2: literal de Map sin tipo esperado. `[:]` vacío es indeterminado (como `[]`) → error de
            // "anota el tipo". `[k: v, …]` infiere `Map<K,V>` del primer par y exige que el resto coincida
            // (claves homogéneas, valores homogéneos); la clave debe ser hashable.
            ExprKind::MapLit(pares) => {
                if pares.is_empty() {
                    return Err(self.err(expr.line, expr.col,
                        "cannot infer the type of [:] here; annotate it (e.g. let m: Map<string, int> = [:];)".into()));
                }
                let kty = self.check_expr(&pares[0].0)?;
                let vty = self.check_expr(&pares[0].1)?;
                for (k, v) in &pares[1..] {
                    let kt = self.check_expr(k)?;
                    if kt != kty {
                        return Err(self.err(k.line, k.col, format!(
                            "the Map keys must be of the same type: {} and {}", kty, kt)));
                    }
                    let vt = self.check_expr(v)?;
                    if vt != vty {
                        return Err(self.err(v.line, v.col, format!(
                            "the Map values must be of the same type: {} and {}", vty, vt)));
                    }
                }
                let mty = Type::Map(Box::new(kty), Box::new(vty));
                self.ensure_type(&mty, expr.line, expr.col)?; // clave hashable
                Ok(mty)
            }

            ExprKind::TupleLit(elems) => {
                // Una tupla `(a, b, …)` (M27.1): tipos heterogéneos, aridad ≥ 2. En runtime es un arreglo.
                let mut tys = Vec::with_capacity(elems.len());
                for e in elems {
                    tys.push(self.check_expr(e)?);
                }
                Ok(Type::Tuple(tys))
            }

            ExprKind::Index { array, index } => self.check_index(array, index),

            ExprKind::Cast { expr: inner, ty } => {
                // M27.4: conversión numérica. Permitidas: int↔float, char↔int (e identidad).
                // M28.3: int↔uint, uint↔uint (cualquier ancho), float↔uint, char→uint.
                let from = self.check_expr(inner)?;
                self.ensure_type(ty, expr.line, expr.col)?;
                let to = self.resolve_type(ty);
                let ok = matches!(
                    (&from, &to),
                    (Type::Int, Type::Float) | (Type::Float, Type::Int)
                        | (Type::Char, Type::Int) | (Type::Int, Type::Char)
                        | (Type::Int, Type::Int) | (Type::Float, Type::Float) | (Type::Char, Type::Char)
                ) || matches!(
                    (&from, &to),
                    (Type::Int, Type::UInt(_)) | (Type::UInt(_), Type::Int)
                        | (Type::UInt(_), Type::UInt(_)) | (Type::UInt(_), Type::Float)
                        | (Type::Float, Type::UInt(_)) | (Type::Char, Type::UInt(_))
                );
                if !ok {
                    return Err(self.err(expr.line, expr.col, format!(
                        "cannot convert {} to {} with 'as' (only int↔float, char↔int and to/from u8/u32/u64)", from, to)));
                }
                Ok(to)
            }

            ExprKind::StructLit { name, fields } => self.check_struct_lit(name, fields, None, expr.line, expr.col),

            ExprKind::Field { object, name } => self.check_field(object, name),

            ExprKind::EnumLit { enum_name, variant, args } => {
                self.check_enum_lit(enum_name, variant, args, None, expr.line, expr.col)
            }

            ExprKind::Match { scrutinee, arms } => self.check_match(scrutinee, arms, None, expr.line, expr.col),

            ExprKind::Try(inner) => self.check_try(inner, expr.line, expr.col),

            ExprKind::Func(fe) => {
                for p in &fe.params {
                    self.ensure_type(&p.ty, p.line, p.col)?;
                }
                self.ensure_type(&fe.return_type, fe.line, fe.col)?;

                // M4.2: con captura. El cuerpo se verifica con los ámbitos
                // envolventes VISIBLES (los parámetros se apilan encima), así que
                // puede referenciar variables externas — una closure. La
                // mutabilidad se respeta (capturar no reata: asignar a un `let`
                // capturado sigue siendo error). Solo guardamos/restauramos el tipo
                // de retorno, que cambia al de esta función.
                let saved_ret = self.current_return.clone();
                let saved_loop = (self.loop_depth, self.break_ok, std::mem::take(&mut self.loop_labels));
                self.loop_depth = 0; // M191: un bucle exterior no es alcanzable desde aquí
                self.break_ok = false;
                let r = self.check_fn_body(&fe.params, &fe.return_type, &fe.body, fe.line, fe.col, "the anonymous function");
                self.current_return = saved_ret;
                (self.loop_depth, self.break_ok, self.loop_labels) = saved_loop;
                r?;

                Ok(Type::Fn(
                    fe.params.iter().map(|p| self.resolve_type(&p.ty)).collect(),
                    Box::new(self.resolve_type(&fe.return_type)),
                ))
            }

            ExprKind::If { cond, then_branch, else_branch } => {
                let ct = self.check_expr(cond)?;
                if ct != Type::Bool {
                    return Err(self.err(cond.line, cond.col, format!("the if condition must be bool, not {}", ct)));
                }
                // M303 (IDEAS §97 #6): sin tipo esperado, la OTRA rama fija los parámetros de
                // tipo de una construcción indeterminada (`if (c) { Option.Some(1) } else {
                // Option.None }` moría con «could not infer the type parameter 'T'»). Es el
                // M204 de los brazos de `match`, aplicado al `if`: la rama que sí tipa da el
                // esperado a la que no pudo. El ámbito que dejó a medias la pasada fallida se
                // recorta antes de repetirla.
                let depth = self.scopes.len();
                let then_first = self.check_block(then_branch);
                let (then_ty, else_ty) = match (then_first, else_branch) {
                    (Ok(then_ty), None) => (then_ty, None),
                    (Ok(then_ty), Some(else_e)) => {
                        let else_ty = if type_has_var_outside(&then_ty, &self.type_params) {
                            self.check_expr(else_e)?
                        } else {
                            self.check_expr_expected(else_e, &then_ty)?
                        };
                        (then_ty, Some(else_ty))
                    }
                    (Err(e), Some(else_e)) if e.msg.starts_with("could not infer the type parameter") || e.msg.starts_with("cannot infer the type of [] here") => {
                        self.scopes.truncate(depth);
                        let else_ty = self.check_expr(else_e)?;
                        if type_has_var_outside(&else_ty, &self.type_params) {
                            return Err(e);
                        }
                        let then_ty = self.check_block_expected(then_branch, &else_ty)?;
                        (then_ty, Some(else_ty))
                    }
                    (Err(e), _) => return Err(e),
                };
                match else_ty {
                    None => {
                        // Un if sin else tiene tipo unit; entonces la rama 'then'
                        // tampoco puede producir un valor útil.
                        if then_ty != Type::Unit {
                            return Err(self.err(expr.line, expr.col, format!(
                                "an if without else has type unit, but its branch produces {} (add an else)",
                                then_ty
                            )));
                        }
                        Ok(Type::Unit)
                    }
                    Some(else_ty) => {
                        let Some(else_e) = else_branch.as_ref() else { crate::ice!("an if with an else type has an else branch") };
                        // M13.2a: si una rama diverge (p.ej. termina en `panic`), el if toma el
                        // tipo de la otra; solo la rama que sí produce valor manda.
                        if block_diverges(then_branch) {
                            return Ok(else_ty);
                        }
                        if expr_diverges(else_e) {
                            return Ok(then_ty);
                        }
                        if then_ty != else_ty {
                            return Err(self.err(expr.line, expr.col, format!(
                                "the if branches have different types: {} and {}",
                                then_ty, else_ty
                            )));
                        }
                        Ok(then_ty)
                    }
                }
            }

            ExprKind::While { cond, body, label } => {
                let ct = self.check_expr(cond)?;
                if ct != Type::Bool {
                    return Err(self.err(cond.line, cond.col, format!("the while condition must be bool, not {}", ct)));
                }
                // El valor del cuerpo se descarta en cada iteración; el while es unit.
                self.check_loop_body(body, label.as_deref())?;
                Ok(Type::Unit)
            }

            ExprKind::Block(b) => self.check_block(b),
        }
    }

    /// Verifica un bloque en su propio ámbito y devuelve su tipo-valor (el de la
    /// expresión final, o unit si no hay).
    /// El cuerpo de un `while`/`for` (M191): un nivel más de bucle y la espina de sentencias abierta.
    pub(super) fn check_loop_body(&mut self, body: &Block, label: Option<&str>) -> Result<Type, TypeError> {
        let saved = self.break_ok;
        self.loop_depth += 1;
        self.loop_labels.push(label.map(str::to_string));
        self.break_ok = true;
        let r = self.check_block(body);
        self.loop_labels.pop();
        self.loop_depth -= 1;
        self.break_ok = saved;
        r
    }

    pub(super) fn check_block(&mut self, block: &Block) -> Result<Type, TypeError> {
        // El ámbito se cierra también si el bloque falla: quien reintenta tras un error de
        // inferencia (un brazo de `match`, un elemento de arreglo) seguiría con un ámbito de
        // más abierto, y los nombres de esta función se verían desde la siguiente.
        self.push_scope();
        let result = (|| {
            for stmt in &block.statements {
                self.check_stmt(stmt)?;
            }
            match &block.tail {
                Some(e) => self.check_expr(e),
                None => Ok(Type::Unit),
            }
        })();
        self.pop_scope();
        result
    }

    pub(super) fn check_binary(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        line: usize,
        col: usize,
    ) -> Result<Type, TypeError> {
        // M316 (findings #86): `f() == Option.None` — el operando cuyo genérico no se infiere solo
        // (`Option.None`, `Result.Err(e)`) lo toma del OTRO lado, en cualquier orden. Solo `==`/`!=`:
        // el resto de operadores no comparan enums. Se reintenta únicamente ante el error de
        // inferencia, así los demás mensajes (operandos incompatibles) no cambian.
        // M384 (ray-elements #133): lo mismo para `+` con un `[]` a un lado (`[] + xs` es la copia
        // idiomática de un arreglo): el vacío adopta el tipo del otro operando.
        let is_infer_err = |e: &TypeError| e.msg.starts_with("could not infer the type parameter");
        let is_empty_array_err = |e: &TypeError| e.msg.starts_with("cannot infer the type of [] here");
        let eq_op = matches!(op, BinaryOp::Eq | BinaryOp::Ne);
        let add_op = op == BinaryOp::Add;
        let retry = |e: &TypeError| (eq_op && is_infer_err(e)) || (add_op && is_empty_array_err(e));
        let (lt, rt) = match self.check_expr(left) {
            Ok(lt) => match self.check_expr(right) {
                Ok(rt) => (lt, rt),
                Err(e) if retry(&e) => {
                    let rt = self.check_expr_expected(right, &lt)?;
                    (lt, rt)
                }
                Err(e) => return Err(e),
            },
            Err(e) if retry(&e) => {
                let rt = self.check_expr(right)?;
                let lt = self.check_expr_expected(left, &rt)?;
                (lt, rt)
            }
            Err(e) => return Err(e),
        };
        // M28.3b: si un operando es uint y el otro un literal entero, el literal adopta el ancho
        // (`x + 100` con `x: u8` trata `100` como u8). No es promoción: solo cede el LITERAL.
        let (lt, rt) = self.coerce_uint_binop(left, right, lt, rt)?;
        use BinaryOp::*;
        // V2, colisión de posición: los paréntesis son TRANSPARENTES en posición (el parser devuelve
        // la expr interior tal cual), así que un `+` exterior NO-string puede heredar la (línea, col)
        // de un `+` de strings interior ya registrado — `("a" + "b").len() + 3` o
        // `(s + t).to_bytes() + b — y `lower_concat` aplanaría la cadena EQUIVOCADA (ConcatN sobre
        // no-strings reventaba la VM). Si este Add no es de strings y su posición está registrada,
        // se DES-registra: la cadena interior pierde su superinstrucción (queda la cadena de Add,
        // correcta) — corrección antes que optimización.
        if op == Add && !(lt == Type::String && rt == Type::String) {
            self.concat_sites.remove(&(line, col));
        }
        match op {
            // Aritméticos: ambos int → int, ambos float → float. Sin mezclas.
            // M11.1a: `+` también concatena dos strings → string.
            Add | Sub | Mul | Div | Rem => match (&lt, &rt) {
                (Type::Int, Type::Int) => Ok(Type::Int),
                (Type::Float, Type::Float) => Ok(Type::Float),
                (Type::String, Type::String) if op == Add => {
                    // V2: registrar el sitio para que `lower_concat` aplane la cadena a `__concat`.
                    self.concat_sites.insert((line, col));
                    Ok(Type::String)
                }
                // M16.1b: `+` concatena dos bytes → bytes.
                (Type::Bytes, Type::Bytes) if op == Add => Ok(Type::Bytes),
                // M11.7b: `+` concatena dos arreglos del mismo tipo de elemento → arreglo.
                (Type::Array(a), Type::Array(b)) if op == Add && a == b => Ok(Type::Array(a.clone())),
                // M28.3: enteros sin signo con tamaño — ambos del MISMO ancho → ese ancho (wrapping
                // en runtime). Sin promoción implícita: mezclar u8+u32 o u8+int es error (usa `as`).
                (Type::UInt(a), Type::UInt(b)) if a == b => Ok(Type::UInt(*a)),
                // M28.1: sobrecarga de operadores. Si ambos operandos son el mismo tipo de usuario
                // que implementa el trait del operador (`Add`/`Sub`/…), `a op b` baja a `a.metodo(b)`.
                _ => match self.try_operator_overload(op, &lt, &rt, line, col) {
                    Some(res) => res,
                    None => Err(self.err(line, col, format!(
                        "the operator '{}' requires both operands int or both float, not {} and {}",
                        bin_op_str(op), lt, rt
                    ))),
                },
            },
            // Orden: números, string o char, del mismo tipo → bool. M11.7d: string (lexicográfico)
            // y char (por code point) se ordenan, lo que habilita `sort` / el trait `Ord`.
            Lt | Le | Gt | Ge => match (&lt, &rt) {
                (Type::Int, Type::Int) | (Type::Float, Type::Float)
                | (Type::String, Type::String) | (Type::Char, Type::Char) => Ok(Type::Bool),
                // M28.3: enteros sin signo del mismo ancho se ordenan (comparación sin signo).
                (Type::UInt(a), Type::UInt(b)) if a == b => Ok(Type::Bool),
                _ => Err(self.err(line, col, format!(
                    "the operator '{}' compares int/float/string/char of the same type, not {} and {}",
                    bin_op_str(op), lt, rt
                ))),
            },
            // Igualdad: mismo tipo y comparable → bool. M418 (raydata #206): sobre un tipo con `impl Eq`
            // a mano, o un `T: Eq`, `==`/`!=` despachan a ese `eq` (sitio registrado; `lower_operators`
            // lo reescribe, `!=` con la negación). Lo demás sigue siendo la igualdad estructural.
            Eq | Ne => {
                if lt == rt {
                    if let Some(callee) = self.eq_dispatch(&lt, line, col)? {
                        self.op_sites.insert((line, col, "Eq".to_string()), callee);
                        return Ok(Type::Bool);
                    }
                    if is_comparable(&lt) {
                        return Ok(Type::Bool);
                    }
                }
                // Un parámetro de tipo sin bound `Eq` es opaco: no hay igualdad que aplicar.
                let hint = if lt == rt && matches!(lt, Type::Var(_)) { "; a type parameter compares with == only under an Eq bound (fn f<T: Eq>)" } else { "" };
                Err(self.err(line, col, format!(
                    "the operator '{}' requires both operands of the same comparable type, not {} and {}{}",
                    bin_op_str(op), lt, rt, hint
                )))
            }
            // Lógicos: ambos bool → bool.
            And | Or => {
                if lt == Type::Bool && rt == Type::Bool {
                    Ok(Type::Bool)
                } else {
                    Err(self.err(line, col, format!(
                        "the operator '{}' requires bool operands, not {} and {}",
                        bin_op_str(op), lt, rt
                    )))
                }
            }
            // Bit a bit (M19.3a): ambos operandos int → int. Sin float (los desplazamientos
            // y máscaras no tienen sentido sobre IEEE-754); el runtime opera sobre i64.
            BitAnd | BitOr | BitXor | Shl | Shr => match (&lt, &rt) {
                (Type::Int, Type::Int) => Ok(Type::Int),
                // M28.3: bit a bit sobre enteros sin signo del mismo ancho → ese ancho.
                (Type::UInt(a), Type::UInt(b)) if a == b => Ok(Type::UInt(*a)),
                // M192 (B2): la CUENTA de un desplazamiento es un conteo, no un valor del mismo
                // dominio — `v << n` con `v: u32, n: int` no necesita `as u32` (cuenta fuera de
                // rango: envolvente, como ya estaba definido).
                (Type::UInt(a), Type::Int) if matches!(op, Shl | Shr) => Ok(Type::UInt(*a)),
                _ => {
                    // M205 (feedback 24 de ray-remote): `(x >> b) & 1 == 1` se parsea como
                    // `(x >> b) & (1 == 1)` (precedencia estilo C: `==` liga más que `&`) y el
                    // error "int and bool" no dice por qué. Si el operando derecho es una
                    // comparación, el mensaje sugiere los paréntesis.
                    let hint = match (&rt, &right.kind) {
                        (Type::Bool, ExprKind::Binary { op: cmp, .. })
                            if matches!(cmp, Eq | Ne | Lt | Le | Gt | Ge) && matches!(op, BitAnd | BitOr | BitXor) =>
                        {
                            format!(" ('{}' binds tighter than '{}': did you mean `(a {} b) {} c`?)",
                                bin_op_str(*cmp), bin_op_str(op), bin_op_str(op), bin_op_str(*cmp))
                        }
                        _ => String::new(),
                    };
                    Err(self.err(line, col, format!(
                        "the operator '{}' requires int operands, not {} and {}{}",
                        bin_op_str(op), lt, rt, hint
                    )))
                }
            },
        }
    }

    /// M28.1: intenta resolver `a op b` como una sobrecarga de operador. Devuelve `Some(...)` si
    /// ambos operandos son el mismo tipo de usuario que implementa el trait del operador
    /// (`Add`/`Sub`/`Mul`/`Div`), registrando el sitio para bajar `a op b` a `a.metodo(b)`; `None`
    /// si el operador no es sobrecargable o el tipo no lo implementa (→ error built-in).
    pub(super) fn try_operator_overload(
        &mut self,
        op: BinaryOp,
        lt: &Type,
        rt: &Type,
        line: usize,
        col: usize,
    ) -> Option<Result<Type, TypeError>> {
        // El operador ha de tener un trait asociado y ambos operandos el mismo tipo.
        let (trait_name, method) = op_trait_method(op)?;
        if lt != rt {
            return None;
        }
        let key = type_key_of(lt)?;
        // Solo tipos de usuario (struct/enum); los primitivos ya los cubre el camino built-in.
        if !self.impl_traits.contains(&(key.clone(), trait_name.to_string())) {
            return None;
        }
        // El método está garantizado por la validación del impl; registra el sitio y el retorno = Self.
        let mangled = mangle(&key, method);
        self.op_sites.insert((line, col, trait_name.to_string()), ident_expr(&mangled, line, col));
        Some(Ok(lt.clone()))
    }

    /// M418 (raydata #206): el callee al que bajan `a == b`/`a != b` cuando la igualdad NO es la
    /// estructural: sobre un `T: Eq` el diccionario del bound (`T#Eq#eq`), y sobre un struct/enum
    /// con un `impl Eq` **escrito a mano** (no `@derive(Eq)`, no del prelude) su método — como
    /// `dict_for`, así un impl genérico acotado da el closure que rellena sus diccionarios. `None`
    /// cuando `==` sigue siendo estructural (primitivos, tuplas, arreglos, derives, Option/Result…).
    pub(super) fn eq_dispatch(&self, t: &Type, line: usize, col: usize) -> Result<Option<Expr>, TypeError> {
        match t {
            Type::Var(u) => {
                if self.current_fn_bounds.iter().any(|(bp, tr)| bp == u && tr == "Eq") {
                    return Ok(Some(ident_expr(&dict_param_name(u, "Eq", "eq"), line, col)));
                }
                Ok(None)
            }
            Type::Struct(_, _) | Type::Enum(_, _) => {
                let Some(key) = type_key_of(t) else { return Ok(None) };
                let pair = (key, "Eq".to_string());
                if self.impl_traits.contains(&pair) && !self.synthetic_impls.contains(&pair) {
                    return self.dict_for(t, "Eq", "eq", line, col).map(Some);
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// M28.3b: si `expr` es un literal entero que cabe en `u{w}`, lo registra para coercionarlo a
    /// ese ancho (en el lowering se envuelve en un `as u{w}`) y devuelve `Some(UInt(w))`. Si no es
    /// un literal, `None` (sin coerción). Si es un literal fuera de rango, error.
    pub(super) fn coerce_uint_literal(&mut self, expr: &Expr, w: u8) -> Result<Option<Type>, TypeError> {
        if let ExprKind::Int(n, radix) = &expr.kind {
            // M192: un literal con sufijo ya tiene ancho; solo coerciona a ese mismo ancho.
            if let Some(s) = radix.suffix
                && s != w
            {
                return Err(self.err(expr.line, expr.col, format!(
                    "the literal {} is u{} but u{} is expected", literal_text(*n, *radix), s, w)));
            }
            if (radix.wide && w < 64) || !uint_literal_fits(*n, w) {
                return Err(self.err(expr.line, expr.col, format!(
                    "the literal {} does not fit in u{}", literal_text(*n, *radix), w)));
            }
            self.uint_literal_sites.insert((expr.line, expr.col), w);
            return Ok(Some(Type::UInt(w)));
        }
        Ok(None)
    }

    /// M28.3b: coerción de un literal entero en un operador binario donde el otro operando es uint.
    /// Devuelve los tipos (posiblemente) ajustados. No hay promoción de valores no-literales.
    pub(super) fn coerce_uint_binop(&mut self, left: &Expr, right: &Expr, lt: Type, rt: Type) -> Result<(Type, Type), TypeError> {
        if let (Type::UInt(w), Type::Int) = (&lt, &rt) {
            let w = *w;
            if let Some(t) = self.coerce_uint_literal(right, w)? { return Ok((lt, t)); }
        } else if let (Type::Int, Type::UInt(w)) = (&lt, &rt) {
            let w = *w;
            if let Some(t) = self.coerce_uint_literal(left, w)? { return Ok((t, rt)); }
        }
        Ok((lt, rt))
    }

    /// M48.1: reconoce y tipa una llamada a una **función asociada** `Tipo.fn(args)` (`Map.new()`,
    /// `Channel.new()`, `Channel.bounded(n)`). Llega como `Call(Field(Ident(tipo), fn), args)`. Devuelve
    /// `Some(resultado)` si `(tipo, fn)` es una asociada registrada; `None` si no lo es (el llamador
    /// sigue su camino normal: campo/método/UFCS). El resultado es un tipo genérico **indeterminado**
    /// (Map/Channel) → se toma del `expected`; sin él, error pidiendo anotar (como `[]`/`None`).
    pub(super) fn try_assoc_call(&mut self, callee: &Expr, args: &[Expr], expected: Option<&Type>, line: usize, col: usize)
        -> Option<Result<Type, TypeError>>
    {
        let ExprKind::Field { object, name } = &callee.kind else { return None };
        let ExprKind::Ident(tn) = &object.kind else { return None };
        let assoc = crate::builtins::assoc_lookup(tn, name)?;
        // M48.1/LSP: hover del nombre asociado (`new`/`bounded`), tras `Tipo.` (grafía canónica sin
        // espacios; el `+1` es el punto). Muestra la firma legible del registro.
        if self.gather {
            let ncol = object.col + tn.chars().count() + 1;
            self.record_named(object.line, ncol, name.chars().count(), assoc.sig.to_string(), None);
        }
        Some((|| {
            if args.len() != assoc.arity {
                return Err(self.err(line, col, format!(
                    "'{}.{}' expects {} argument(s), got {}", tn, name, assoc.arity, args.len())));
            }
            // Todos los argumentos actuales de asociadas son una capacidad `int` (`Channel.bounded`).
            for a in args {
                let at = self.check_expr(a)?;
                if !matches!(at, Type::Int) {
                    return Err(self.err(a.line, a.col, format!(
                        "the argument of '{}.{}' must be int, not {}", tn, name, at)));
                }
            }
            // El tipo del resultado lo fija el contexto esperado (indeterminado, como `map_new()`).
            match expected {
                Some(e) if matches!((tn.as_str(), e),
                    ("Map", Type::Map(_, _)) | ("Channel", Type::Channel(_))) => Ok(e.clone()),
                Some(e) => Err(self.err(line, col, format!(
                    "'{}.{}' produces a {}, but the context expects {}", tn, name, tn, e))),
                None => {
                    let example = if tn == "Map" {
                        "let m: Map<string, int> = Map.new()"
                    } else {
                        "let c: Channel<int> = Channel.new()"
                    };
                    Err(self.err(line, col, format!(
                        "cannot infer the type of '{}.{}'; annotate it, e.g. '{}'", tn, name, example)))
                }
            }
        })())
    }

    pub(super) fn check_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        line: usize,
        col: usize,
    ) -> Result<Type, TypeError> {
        // M48.1: función asociada `Tipo.fn(args)` sin tipo esperado (contexto no tipado) → error de
        // "anota el tipo". Con tipo esperado, la intercepta `check_expr_expected` (devuelve el tipo).
        if let Some(r) = self.try_assoc_call(callee, args, None, line, col) {
            return r;
        }
        match &callee.kind {
            // Llamada directa por nombre: `f(a, b)`.
            ExprKind::Ident(n) => {
                let n = n.clone();
                if self.lookup(&n).is_some() {
                    self.local_callee_sites.insert((callee.line, callee.col));
                }
                // Completion tras `|>`: el LSP repara `x |> parc` como `x |> __raycomplete__`, que el
                // parser desazucara a `__raycomplete__(x)`. Como `x |> f` ≡ `f(x)`, enumeramos los
                // miembros del tipo del receptor (el primer argumento) —las mismas funciones que ofrece
                // `x.`— en vez de dar error por función desconocida (M7.2 + M45).
                if self.completing && n == COMPLETION_SENTINEL {
                    if let Some(recv) = args.first() {
                        let ty = self.check_expr(recv)?;
                        self.member_hits = self.enumerate_pipeable(&ty);
                    }
                    return Ok(Type::Unit);
                }
                // M10.2b: hover/def sobre el nombre llamado, si es una función conocida (no un
                // builtin ni una variable-función, que ya pasan por la rama de `check_expr`).
                let fn_ty = self.gather
                    .then(|| self.functions.get(&n))
                    .flatten()
                    .map(|sig| Type::Fn(sig.params.clone(), Box::new(sig.ret.clone())));
                if let Some(ty) = fn_ty {
                    let def = self.fn_defs.get(&n).copied();
                    self.record_ident(callee.line, callee.col, &n, &ty, def);
                }
                // `hover_directo = true`: `(line, col)` es la posición del nombre → registra el hover
                // del builtin ahí (`print`/`pow`/`abs`… muestran su firma con los tipos de la llamada).
                self.check_named_call_renamed(&n, args, line, col, None, true)
            }

            // UFCS (M7.1): `recv.f(args)`. Si `f` es un **campo** del struct receptor,
            // es una llamada al valor de ese campo (semántica de M3/M4); si **no**, se
            // reescribe a la función libre `f(recv, args)`. La decisión necesita el
            // tipo del receptor —por eso vive aquí y no en una pre-pasada—; el nodo se
            // baja a una llamada ordinaria tras verificar (`lower_ufcs`).
            ExprKind::Field { object, name } => {
                let recv_ty = self.check_expr(object)?;
                // M45: completion de miembros cuando el reparado dejó una llamada `recv.<centinela>(…)`.
                if self.completing && name == COMPLETION_SENTINEL {
                    self.member_hits = self.enumerate_members(&recv_ty, object.line);
                    return Ok(Type::Unit);
                }
                // M9.3b/M9.5: receptor `dyn A + B` → despacho dinámico por la vtable del objeto.
                if let Type::Dyn(traits) = &recv_ty {
                    let traits = traits.clone();
                    return self.dispatch_dyn_method(&traits, name, args, line, col);
                }
                if let Type::Struct(sname, targs) = &recv_ty
                    && self.opaque_outside(sname, line).is_none()
                {
                    if let Some(fty) = self.struct_field_type(sname, targs, name) {
                        // M10.2g: hover del campo-función invocado (un campo no tiene declaración de fn).
                        self.record_field_hover(object.line, object.col, name, &fty, None);
                        return self.call_type(fty, args, false, line, col);
                    }
                }
                // M9.1: ¿es un método de trait del tipo concreto del receptor? Tiene
                // prioridad sobre la función libre (UFCS), pero no sobre un campo del
                // struct. El sitio se registra apuntando a la función **manglada**.
                // Revisión de 1.27.109: `q.to_string()` sobre un tipo con `Show` es `q.show()`, como
                // `to_string(q)`; sin esto caía en el builtin y mostraba la forma por defecto.
                // rayhotel #481: un trait interno de una cápsula, que su fachada no exporta, no da
                // métodos fuera de ella. Se descarta ANTES del respaldo de `to_string`: un
                // `to_string` interno no debe tapar el `Show` del tipo.
                let trait_method = type_key_of(&recv_ty).and_then(|key| {
                    self.visible_method(&key, name, line).or_else(|| {
                        (name == "to_string" && args.is_empty() && matches!(recv_ty, Type::Struct(_, _) | Type::Enum(_, _)))
                            .then(|| self.visible_method(&key, "show", line))
                            .flatten()
                    })
                });
                if let Some(mangled) = trait_method {
                    let mut all = Vec::with_capacity(args.len() + 1);
                    all.push((**object).clone());
                    all.extend_from_slice(args);
                    let ty = self.check_named_call_recv(&mangled, &all, line, col, None, &recv_ty)?;
                    // M10.2g: hover del **método de trait** en su nombre (su firma incluye el receptor).
                    let mty = self.functions.get(&mangled)
                        .map(|s| Type::Fn(s.params.clone(), Box::new(s.ret.clone())));
                    if let Some(mty) = mty {
                        let def = self.fn_defs.get(&mangled).copied();
                        self.record_field_hover(object.line, object.col, name, &mty, def);
                    }
                    let depth = super::lowering::ufcs_chain_depth(object, name, line, col);
                    self.ufcs_sites.insert((line, col, name.clone(), depth), mangled);
                    return Ok(ty);
                }
                // M9.2: ¿es un método de un trait que **acota** al tipo del receptor?
                // (`x.metodo()` con `x: T` y `T: Trait` en ámbito). Se resuelve al
                // **parámetro-diccionario** y se baja como una llamada a ese valor función.
                if let Type::Var(tp) = &recv_ty {
                    let tp = tp.clone();
                    if let Some((dict_name, ret)) = self.resolve_bound_method(&tp, name, args, line, col)? {
                        let depth = super::lowering::ufcs_chain_depth(object, name, line, col);
                        self.ufcs_sites.insert((line, col, name.clone(), depth), dict_name);
                        return Ok(ret);
                    }
                }
                self.check_ufcs(name, &recv_ty, object, args, line, col)
            }

            // El callee es una expresión de tipo función (p. ej. `(fn(x: int) -> int
            // { x })(3)` o `dame_fn()(3)`). (M4.1)
            _ => {
                let ty = self.check_expr(callee)?;
                self.call_type(ty, args, Self::block_like(callee), line, col)
            }
        }
    }

    /// Enumera los miembros ofrecibles en `recv.` para un receptor de tipo `rt` (M45): campos del
    /// struct, métodos de trait/impl (incl. `@derive`), builtins-como-método de la categoría del
    /// tipo, y funciones libres UFCS cuyo primer parámetro acepta el receptor (esto cubre
    /// `map`/`filter`/`fold`/`sort` del prelude y las UFCS del usuario). Dedup por etiqueta.
    pub(super) fn enumerate_members(&self, rt: &Type, line: usize) -> Vec<MemberItem> {
        self.enumerate_members_impl(rt, false, line)
    }

    /// Los miembros ofrecibles tras un `|>` (pipeline, M7.2), que difieren de los de `recv.`: como
    /// `x |> f(a)` ≡ `f(x, a)` (desugaring puro del parser), lo pipeable son **funciones libres**
    /// (para CUALQUIER tipo, incluidos primitivos: `n |> duplicar`, `path |> read_file`) + los
    /// builtins invocables por nombre; NO los campos ni los **métodos de trait** (`n |> show` sería
    /// `show(n)`, y no existe una función libre `show` —solo `int#show`—).
    pub(super) fn enumerate_pipeable(&self, rt: &Type) -> Vec<MemberItem> {
        self.enumerate_members_impl(rt, true, 0)
    }

    /// Núcleo compartido por `enumerate_members` (para `recv.`) y `enumerate_pipeable` (para `x |>`).
    /// El flag `pipeable` cambia dos cosas: (a) omite campos y métodos de trait (no son pipeable), y
    /// (b) enumera funciones libres para todo tipo, no solo receptores compuestos.
    pub(super) fn enumerate_members_impl(&self, rt: &Type, pipeable: bool, line: usize) -> Vec<MemberItem> {
        let mut out: Vec<MemberItem> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let add = |out: &mut Vec<MemberItem>, seen: &mut std::collections::HashSet<String>,
                   label: String, kind: u8, detail: Option<String>, has_args: bool,
                   def: Option<(usize, usize)>| {
            if seen.insert(label.clone()) {
                out.push(MemberItem { label, kind, detail, has_args, def });
            }
        };

        // 1. Campos del struct (kind 5 = Field), con su tipo sustituido como detalle. No pipeable
        //    (`p |> x` sería `x(p)`; un campo no es una función libre).
        if !pipeable {
            if let Type::Struct(sname, targs) = rt {
                if let Some(fields) = self.structs.get(sname) {
                    let tparams = self.struct_tparams.get(sname).cloned().unwrap_or_default();
                    let sigma: HashMap<String, Type> = tparams.into_iter().zip(targs.iter().cloned()).collect();
                    let pos = self.struct_field_pos.get(sname);
                    for (i, (fname, fty)) in fields.iter().enumerate() {
                        let ty = subst(fty, &sigma);
                        // rayzip #199: la declaración del campo, para que la completion traiga su `///`.
                        let def = pos.and_then(|v| v.get(i)).copied();
                        add(&mut out, &mut seen, fname.clone(), 5, Some(format!("{}", ty)), false, def);
                    }
                }
            }
        }

        // 2. Métodos de trait/impl del tipo concreto (kind 2 = Method). La tabla `methods` va por
        //    constructor (`type_key_of`): `Caja<int>` y `Caja<bool>` comparten métodos. Del mangled
        //    sacamos la aridad (para el snippet) y la posición de declaración (para sus `///` docs).
        //    No pipeable: un método de trait no es una función libre invocable por su nombre pelado.
        if !pipeable {
            if let Some(key) = type_key_of(rt) {
                for ((k, m), mangled) in &self.methods {
                    // rayhotel #481: fuera de la cápsula no se ofrece el método de un trait interno.
                    if k == &key && !self.trait_hidden_by_capsule(mangled, line) {
                        let sig = self.functions.get(mangled);
                        let has_args = sig.map(|s| s.params.len() > 1).unwrap_or(false); // > self
                        let def = self.fn_defs.get(mangled).copied();
                        add(&mut out, &mut seen, m.clone(), 2, None, has_args, def);
                    }
                }
            }
        }

        // 3. Builtins invocables como método sobre la categoría del tipo (kind 2 = Method). Sí son
        //    pipeable (son globales invocables por nombre: `xs |> len`, `n |> to_string`).
        if let Some(cat) = member_category(rt) {
            for b in crate::builtins::methods_for(cat) {
                let has_args = crate::builtins::method_takes_args(b);
                add(&mut out, &mut seen, (*b).to_string(), 2, None, has_args, None);
            }
        }

        // 4. Funciones libres UFCS: primer parámetro que acepta el receptor (kind 3 = Function).
        //    Para `recv.` solo se enumeran con receptores **compuestos** (array/map/struct/enum/tupla):
        //    ahí la función opera SOBRE la estructura y `recv.f()` es idiomático (captura
        //    `map`/`filter`/`fold`/`sort` del prelude y las UFCS del usuario); para primitivos NO,
        //    porque una función que toma un `string` suele tratarlo como DATO (`read_file(path)`), no
        //    como método. Para `x |>` (pipeable) SÍ se enumeran para todo tipo: piping un primitivo a
        //    una función libre es justo el caso de uso del `|>`.
        //    Excluye sintéticos (`#`/`::`/`__`) y primer parámetro genérico pelado (`Var`, que
        //    unificaría con todo, p. ej. `assert_eq`).
        let composite_receiver = matches!(
            rt,
            Type::Array(_) | Type::Map(_, _) | Type::Struct(_, _) | Type::Enum(_, _) | Type::Tuple(_)
        );
        if pipeable || composite_receiver {
            for (fname, sig) in &self.functions {
                if fname.contains('#') || fname.contains("::") || fname.starts_with("__") {
                    continue;
                }
                if let Some(p0) = sig.params.first() {
                    if matches!(p0, Type::Var(_)) {
                        continue;
                    }
                    let mut sigma: HashMap<String, Type> = HashMap::new();
                    if unify(p0, rt, &mut sigma).is_ok() {
                        let has_args = sig.params.len() > 1; // > el receptor
                        let def = self.fn_defs.get(fname).copied();
                        add(&mut out, &mut seen, fname.clone(), 3, None, has_args, def);
                    }
                }
            }
        }

        out.sort_by(|a, b| a.label.cmp(&b.label));
        out
    }

    /// Tipo del campo `fname` de un struct `sname` con argumentos de tipo `targs`, ya
    /// sustituido (M6). `None` si el struct no tiene ese campo. Compartido por el acceso
    /// a campo en posición de llamada y la resolución UFCS (M7.1).
    pub(super) fn struct_field_type(&self, sname: &str, targs: &[Type], fname: &str) -> Option<Type> {
        let fields = self.structs.get(sname)?;
        let fty = fields.iter().find(|(n, _)| n == fname).map(|(_, t)| t.clone())?;
        let tparams = self.struct_tparams.get(sname).cloned().unwrap_or_default();
        let sigma: HashMap<String, Type> = tparams.into_iter().zip(targs.iter().cloned()).collect();
        Some(subst(&fty, &sigma))
    }

    /// Verifica una llamada UFCS `recv.f(args)` reescrita conceptualmente a
    /// `f(recv, args)` (M7.1): el receptor pasa a ser el **primer argumento**. Reusa la
    /// resolución de llamada por nombre (builtins, variable local, función libre,
    /// genéricos) y registra el sitio `(línea, columna, nombre)` para que `lower_ufcs`
    /// baje el nodo a una llamada ordinaria tras la verificación.
    pub(super) fn check_ufcs(&mut self, name: &str, recv_ty: &Type, object: &Expr, args: &[Expr], line: usize, col: usize) -> Result<Type, TypeError> {
        // El destino de la función libre, en orden (fix de IDEAS §52): (1) builtin o variable-función
        // local (un builtin no se tapa, como en la llamada directa); (2) función **propia del módulo**
        // del sitio (`prefijo::nombre` por la banda de la línea — el ámbito léxico del módulo, sin
        // depender de lo que importe la entrada), solo si el RECEPTOR encaja en su primer parámetro
        // (si no, cae al pelado: un homónimo propio incompatible no tapa al prelude — caso
        // `db/bson::get([Field],…)` vs `m.get(…)` sobre un Map); (3) el nombre pelado
        // (entrada/prelude); (4) el global de una función `from`-importada (UFCS cross-module,
        // M11.3b). Si no resuelve a nada, el error habla de UFCS (no es ni campo del receptor ni
        // función), mencionando el tipo.
        // M344 (rayauth R17): un local solo tapa al método si ES una función (`let f = fn…; r.f()`);
        // un parámetro `status: int` no convierte `r.status(n)` en "cannot call a value of type int".
        let local_is_fn = matches!(self.lookup(name), Some(VarInfo { ty: Type::Fn(..), .. }));
        // M344 (rayauth R13): fuera del módulo de entrada, una función de la RAÍZ no es visible por
        // su nombre pelado (el ámbito es léxico): `fn text(n: int)` en main.ray no debe capturar el
        // `r.text("x")` que otro módulo hace sobre un `fw::Res`. Solo el prelude (y sus alias
        // `#prelude`) resuelve pelado desde un módulo; lo demás sigue por alias/tipo del receptor.
        // (Si la raíz REDEFINIÓ una función del prelude, el nombre sigue visible desde los módulos:
        // resuelve al alias `nombre#prelude`, M298.)
        let bare_visible = self.functions.contains_key(name)
            && (self.current_fn_is_root || !self.is_root_user_fn(name) || self.overridden_prelude.contains(name));
        let target = if crate::builtins::is_builtin(name) || local_is_fn {
            name.to_string()
        } else if let Some(local) = self.module_local_fn(name, line, recv_ty) {
            local
        } else if bare_visible {
            // M298 (findings 1.27.11 #36): el override de la raíz es LÉXICO también aquí — un
            // `headers.get(k)` en un módulo/paquete va al alias `get#prelude`, como la llamada
            // directa en `check_named_call_renamed`. Antes solo el camino directo lo aplicaba y
            // `net/trace` moría con "'get' expects 3 argument(s)" por una `get` del usuario.
            if !self.current_fn_is_root && self.overridden_prelude.contains(name) {
                format!("{name}#prelude")
            } else {
                name.to_string()
            }
        } else if let Some(global) = self.ufcs_aliases.get(name).cloned() {
            global
        } else if let Some(by_type) = self.type_module_fn(name, recv_ty, line) {
            by_type
        } else {
            // M316 (findings #89): si es un método de un trait de la stdlib implementado para este
            // primitivo (`"a".to_json()` sin `import std/json;`), se dice qué importar.
            let hint = match crate::stdlib::primitive_trait_method(name, &recv_ty.to_string()) {
                Some((module, trait_name)) => format!(
                    " (the trait '{trait_name}' in {module} declares it; add `import {module};`)"
                ),
                None => String::new(),
            };
            // M344 (R17): si hay un local homónimo que no es función, se dice que no cuenta.
            let shadow = match self.lookup(name).map(|v| &v.ty) {
                Some(t) if !matches!(t, Type::Fn(..)) => format!(
                    " (the local '{name}' is of type {t}, not a function, so it does not take part in method calls)"
                ),
                _ => String::new(),
            };
            return Err(self.err(line, col, format!(
                "no field or function '{}' applicable to {}{}{}", name, recv_ty, hint, shadow
            )));
        };
        let mut all_args = Vec::with_capacity(args.len() + 1);
        all_args.push(object.clone());
        all_args.extend_from_slice(args);
        // IDEAS §129: `x.to_string()` sobre un struct o un enum sin `Show` con una tupla dentro:
        // la misma forma compuesta que `to_string(x)` (la bajada de sitios la aplica antes que
        // la de UFCS).
        if target == "to_string"
            && args.is_empty()
            && matches!(recv_ty, Type::Struct(_, _) | Type::Enum(_, _))
            && type_key_of(recv_ty).is_some_and(|k| self.visible_method(&k, "show", line).is_none())
            && let Some(dict) = self.default_show_dict(recv_ty, line, col)
        {
            self.default_show_sites.insert((line, col), dict);
        }
        let ty = self.check_named_call_recv(&target, &all_args, line, col, None, recv_ty)?;
        // M10.2g: hover del **método UFCS** en su nombre — la firma de la función libre resuelta
        // (map/filter/fold, funciones propias). Los builtins (len/trim/…) no tienen FnSig → se omiten.
        let mty = self.functions.get(&target)
            .map(|s| Type::Fn(s.params.clone(), Box::new(s.ret.clone())));
        if let Some(mty) = mty {
            let def = self.fn_defs.get(&target).copied();
            self.record_field_hover(object.line, object.col, name, &mty, def);
        }
        // El sitio se baja a `target(recv, args)`; para una función importada, `target` es el global.
        // M344 (R17): si un local homónimo que no es función tapa a la libre en los motores, el sitio
        // baja al alias `nombre#free` (clon inyectado por `inject_free_fn_aliases`).
        let lowered = if target == name && !local_is_fn && self.lookup(name).is_some() {
            self.shadowed_free_fns.insert(target.clone());
            format!("{target}#free")
        } else {
            target
        };
        let depth = super::lowering::ufcs_chain_depth(object, name, line, col);
        self.ufcs_sites.insert((line, col, name.to_string(), depth), lowered);
        Ok(ty)
    }

    /// M217 (ray-sublime #24): dentro de un módulo, `get(…)` resuelve a la `get` PROPIA del módulo
    /// (regla M196) aunque el llamador quisiera el builtin o la función del prelude; el error de
    /// tipos del argumento lo dice y señala la salida (`builtin.get(…)`).
    fn shadow_hint(&self, label: &str) -> String {
        let bare = label.trim_matches('\'').rsplit("::").next().unwrap_or("");
        let shadows = !bare.is_empty()
            && label.contains("::")
            && (crate::builtins::is_builtin(bare) || self.functions.contains_key(bare));
        if shadows {
            format!(" (the module's own '{bare}' shadows the builtin here; call builtin.{bare}(…) for the builtin)")
        } else {
            String::new()
        }
    }

    /// M299 (findings 1.27.11 #12): un literal de struct de un MÓDULO al que le falta un campo
    /// —típicamente porque el struct ganó campos en una versión nueva (`ui.MenuItem` con
    /// `icon/enabled/checked` en 1.15 rompió ray-remote y raydesk)— sugiere el **constructor
    /// público** del módulo que devuelve ese struct (`ui.item(string, string, string)`), que es el
    /// que rellena los campos nuevos con sus defaults. Solo structs con prefijo de módulo; el
    /// candidato es la primera función pública de `M::` cuyo retorno es el struct (orden por
    /// nombre, determinista). Espejo byte-idéntico en `selfhost/checker.ray`.
    fn constructor_hint(&self, struct_name: &str) -> String {
        let Some((prefix, _)) = struct_name.rsplit_once("::") else { return String::new() };
        let module = prefix.rsplit("::").next().unwrap_or(prefix);
        let mut candidates: Vec<&String> = self.functions.iter()
            .filter(|(fname, sig)| {
                fname.starts_with(prefix) && fname[prefix.len()..].starts_with("::")
                    && !fname[prefix.len() + 2..].contains("::")
                    && !fname.contains('#')
                    && self.pub_functions.contains(*fname)
                    && matches!(&sig.ret, Type::Struct(n, _) if n == struct_name)
            })
            .map(|(fname, _)| fname)
            .collect();
        candidates.sort();
        let Some(fname) = candidates.first() else { return String::new() };
        let sig = &self.functions[*fname];
        let params: Vec<String> = sig.params.iter().map(|t| t.to_string()).collect();
        let bare = &fname[prefix.len() + 2..];
        format!(" (use the constructor {module}.{bare}({}) — it fills the other fields with their defaults)", params.join(", "))
    }

    /// M206 — paso 5 de §6.3, UFCS **dirigido por el tipo del receptor**: si `recv_ty` es un struct
    /// o enum declarado en un módulo `M` (su nombre global lleva el prefijo `M::`) y `M::name` es
    /// una función **pública** cuyo primer parámetro admite el receptor, esa es la resolución.
    /// Es lo que hace que un builder (`json.obj().field(a).field(b)`, `conn.set_encodings(x)?`)
    /// encadene con solo `import M;`, como un método inherente. Los tipos del prelude y los
    /// primitivos no tienen prefijo → no aplica; las privadas de `M` no se alcanzan.
    /// ¿Es `name` una función que el usuario definió en el módulo de ENTRADA? (M344) Pelada (sin
    /// `::` ni `#`) y declarada antes de la banda del prelude. Las del prelude son pelada pero
    /// viven en `LINE_BASE+`; las de los módulos llevan prefijo.
    fn is_root_user_fn(&self, name: &str) -> bool {
        self.root_user_fns.contains(name)
    }

    /// El módulo (con `::`) del sitio de la línea `line`: el de su banda, o la identidad de la
    /// entrada (que no se namespaca) si cae en ella.
    fn site_module(&self, line: usize) -> &str {
        match self.module_bands.iter().rev().find(|(start, _)| *start <= line) {
            Some((_, p)) if !p.is_empty() => p.as_str(),
            _ => self.entry_module.as_str(),
        }
    }

    /// El módulo del código que hace la llamada de `line`: el de la función que se comprueba
    /// (`current_fn_site`), y fuera de una función el de la banda de la línea.
    fn call_site(&self, line: usize) -> &str {
        match &self.current_fn_site {
            Some(module) => module.as_str(),
            None => self.site_module(line),
        }
    }

    /// La cápsula más EXTERNA que contiene al módulo `prefix` y no al sitio de `line`: la
    /// frontera que una llamada desde ese sitio cruza para alcanzar algo de `prefix`.
    fn capsule_boundary(&self, prefix: &str, line: usize) -> Option<&String> {
        let within = |module: &str, capsule: &str| module == capsule || module.strip_prefix(capsule).is_some_and(|rest| rest.starts_with("::"));
        let site = self.call_site(line);
        self.capsule_surfaces.keys().filter(|c| within(prefix, c) && !within(site, c)).min_by_key(|c| c.len())
    }

    /// rayhotel #486: si `struct_name` es un tipo reexportado como `opaque` y el sitio de `line`
    /// está FUERA de su cápsula, el nombre de la cápsula (con `/`). Dentro, `None`: ahí el tipo es
    /// transparente — también para el código que un `@derive` genera en su módulo.
    fn opaque_outside(&self, struct_name: &str, line: usize) -> Option<String> {
        let capsule = self.opaque_types.get(struct_name)?;
        let site = self.call_site(line);
        let inside = site == capsule || site.strip_prefix(capsule.as_str()).is_some_and(|rest| rest.starts_with("::"));
        (!inside).then(|| capsule.replace("::", "/"))
    }

    /// rayhotel #487: `name` no existe como struct/enum, pero es `<cápsula>::X` y la fachada de
    /// esa cápsula declara un ALIAS `X`: lo que hace falta es reexportar el tipo.
    fn facade_alias_hint(&self, name: &str) -> String {
        let Some((prefix, leaf)) = name.rsplit_once("::") else { return String::new() };
        // Los alias ya vienen expandidos: basta con que `<cápsula>::X` no sea un tipo de verdad.
        if self.capsule_surfaces.contains_key(prefix) && !self.structs.contains_key(name) && !self.enums.contains_key(name) {
            return format!(
                " (the capsule '{}' has no struct or enum '{leaf}' to build or match: a `pub type` alias only names a type in signatures — re-export the type itself with `pub from … import {leaf};`)",
                prefix.replace("::", "/")
            );
        }
        String::new()
    }

    /// El método de trait `method` del tipo `key` (su función manglada), si se alcanza desde el
    /// sitio de `line`: el de un trait interno de una cápsula no se ve fuera de ella.
    fn visible_method(&self, key: &str, method: &str, line: usize) -> Option<String> {
        self.methods.get(&(key.to_string(), method.to_string())).filter(|mangled| !self.trait_hidden_by_capsule(mangled, line)).cloned()
    }

    /// rayhotel #481: ¿el método manglado es de un trait declarado DENTRO de una cápsula que no lo
    /// exporta, y el sitio está fuera de ella? Manda la cápsula más externa que contiene al trait
    /// y no al sitio, como en `type_module_fn`. Un trait de fuera de toda cápsula (el prelude, el
    /// del propio llamador) implementado para un tipo de la cápsula no se toca.
    fn trait_hidden_by_capsule(&self, mangled: &str, line: usize) -> bool {
        if self.capsule_surfaces.is_empty() {
            return false;
        }
        self.method_trait.get(mangled).is_some_and(|trait_name| self.trait_hidden_outside(trait_name, line))
    }

    /// ¿`trait_name` se declara dentro de una cápsula que no lo exporta, y el sitio de `line`
    /// está fuera de ella? Sus métodos no se alcanzan desde ahí por ninguna vía: ni por el tipo
    /// concreto, ni por un `dyn`, ni por un bound que lo traiga como supertrait.
    fn trait_hidden_outside(&self, trait_name: &str, line: usize) -> bool {
        if self.capsule_surfaces.is_empty() {
            return false;
        }
        let Some((prefix, _)) = trait_name.rsplit_once("::") else { return false };
        self.capsule_boundary(prefix, line).is_some_and(|capsule| !self.capsule_types.get(capsule).is_some_and(|t| t.contains(trait_name)))
    }

    fn type_module_fn(&self, name: &str, recv_ty: &Type, line: usize) -> Option<String> {
        let tname = match recv_ty {
            Type::Struct(n, _) | Type::Enum(n, _) => n,
            _ => return None,
        };
        let (prefix, _) = tname.rsplit_once("::")?;
        // rayhotel #481: desde FUERA de una cápsula el tipo solo tiene los métodos que su
        // fachada exporta (propios o por `pub from`), no los `pub` del módulo interno que lo
        // declara — que eran alcanzables por aquí y solo por aquí — y sí los que la fachada
        // declara sobre él. Manda la cápsula más EXTERNA que contiene al tipo y no al sitio.
        if !self.capsule_surfaces.is_empty() {
            if let Some(capsule) = self.capsule_boundary(prefix, line) {
                let global = self.capsule_surfaces[capsule].get(name)?;
                let sig = self.functions.get(global)?;
                let mut sigma: HashMap<String, Type> = HashMap::new();
                unify(sig.params.first()?, recv_ty, &mut sigma).ok()?;
                return Some(global.clone());
            }
        }
        let candidate = format!("{prefix}::{name}");
        if !self.pub_functions.contains(&candidate) {
            return None;
        }
        let sig = self.functions.get(&candidate)?;
        let first = sig.params.first()?;
        let mut sigma: HashMap<String, Type> = HashMap::new();
        unify(first, recv_ty, &mut sigma).ok()?;
        Some(candidate)
    }

    /// La función **propia del módulo** del sitio (fix de IDEAS §52): si la línea cae en la banda
    /// de un módulo namespacado y `prefijo::name` existe como función **cuyo primer parámetro
    /// admite el receptor** (sonda de unificación, como la del completion del LSP), esa es la
    /// resolución (el ámbito léxico del módulo; cubre también las privadas — la privacidad rige
    /// entre módulos). El guard de tipo evita que un homónimo propio incompatible tape al
    /// prelude: `db/bson` define `get([Field], string)` y aun así `m.get(k)` sobre un `Map`
    /// debe resolver al `get` del prelude. `None` en la entrada (prefijo `""`), fuera de banda
    /// (prelude) o sin bandas (archivo único).
    fn module_local_fn(&self, name: &str, line: usize, recv_ty: &Type) -> Option<String> {
        // La banda de la línea dice el módulo, salvo en el cuerpo clonado de un método por
        // defecto: lleva líneas sintéticas y caía en el último módulo cargado.
        let prefix = if self.current_fn_is_default_clone {
            self.current_fn_module.as_str()
        } else {
            self.module_bands.iter().rev().find(|(start, _)| *start <= line).map(|(_, p)| p.as_str())?
        };
        if prefix.is_empty() {
            return None;
        }
        let candidate = format!("{prefix}::{name}");
        let sig = self.functions.get(&candidate)?;
        let first = sig.params.first()?;
        let mut sigma: HashMap<String, Type> = HashMap::new();
        unify(first, recv_ty, &mut sigma).ok()?;
        Some(candidate)
    }

    /// Resolución de una llamada por **nombre** (`name(args)`): builtins conocidos,
    /// variable local que tape una función global, función de nivel superior (directa o
    /// genérica). Compartida por la llamada directa y por UFCS.
    pub(super) fn check_named_call(&mut self, name: &str, args: &[Expr], line: usize, col: usize, expected: Option<&Type>) -> Result<Type, TypeError> {
        self.check_named_call_renamed(name, args, line, col, expected, false)
    }

    /// M270: la llamada por nombre con las dos REESCRITURAS de sitio que se bajan renombrando el
    /// callee (`ufcs_sites` con profundidad `usize::MAX`): `to_string(x)` sobre un `Show` → `T#show`
    /// (raystream [12]) y, dentro de un módulo, una función del prelude que la raíz redefinió →
    /// `nombre#prelude` (raystream [1]). Lo usan tanto la llamada directa (`hover_direct`) como
    /// las reescrituras.
    pub(super) fn check_named_call_renamed(&mut self, name: &str, args: &[Expr], line: usize, col: usize, expected: Option<&Type>, hover_direct: bool) -> Result<Type, TypeError> {
        // [12]: `to_string(x)` con un `x` que implementa `Show` es `x.show()` — la referencia lo
        // prometía y solo `print` lo cumplía.
        // Solo para tipos de USUARIO (struct/enum): los primitivos siguen por el builtin — su
        // `int#show` del prelude se define como `to_string(self)` y redirigirlo sería recursión.
        if name == "to_string" && args.len() == 1 {
            let at = self.check_expr(&args[0])?;
            if matches!(at, Type::Struct(_, _) | Type::Enum(_, _))
                && let Some(key) = type_key_of(&at)
                && let Some(show) = self.visible_method(&key, "show", line)
            {
                let ty = self.check_named_call_recv(&show, args, line, col, expected, &at)?;
                self.ufcs_sites.insert((line, col, name.to_string(), super::lowering::rename_site_depth(args, name, line, col)), show);
                return Ok(ty);
            }
            // IDEAS §129: un struct o enum SIN `Show` que lleva una tupla dentro: la forma por
            // defecto compuesta (ver `default_show_dict`), como en `print`.
            if matches!(at, Type::Struct(_, _) | Type::Enum(_, _))
                && let Some(dict) = self.default_show_dict(&at, line, col)
            {
                self.default_show_sites.insert((line, col), dict);
                return Ok(Type::String);
            }
            // #359: `to_string(p)` (y `"${p}"`) con `p: P` y `P: Show` es `p.show()`: se llama al
            // parámetro-diccionario del bound, como hace el método escrito a mano.
            // Solo el bound `Show`: otro trait con un método `show` no es la conversión a texto.
            if let Type::Var(tp) = &at
                && self.current_fn_bounds.iter().any(|(bp, tr)| bp == tp && tr == "Show")
            {
                self.ufcs_sites.insert((line, col, name.to_string(), super::lowering::rename_site_depth(args, name, line, col)), dict_param_name(tp, "Show", "show"));
                return Ok(Type::String);
            }
        }
        // M316 (findings #79): `print([(1, "a")])` mostraba `[[1, a]]` (en el runtime una tupla es un
        // arreglo) mientras `to_string`/`assert_eq` daban `(1, a)` por el diccionario `Show` de M302.
        // Si el tipo CONTIENE una tupla y tiene diccionario, `print(x)` baja a
        // `print({ let __ps = dict; __ps(x) })` (`lower_print_shows`): la misma forma en los tres motores.
        if (name == "print" || name == "eprint") && args.len() == 1 {
            let at = self.check_expr(&args[0])?;
            // #359: lo mismo si el tipo lleva un `Show` del usuario (o es un `P: Show`): `print`
            // mostraba la forma por defecto (`Plain { n: 1 }`) e ignoraba el `impl Show`.
            if (type_contains_tuple(&at) || self.has_user_show(&at, line))
                && let Ok(dict) = self.dict_for(&at, "Show", "show", line, col)
            {
                self.print_show_sites.insert((line, col), dict);
            } else if let Some(dict) = self.default_show_dict(&at, line, col) {
                // IDEAS §129: sin `Show`, pero con una tupla dentro (un campo, un payload): la
                // forma por defecto se compone aquí, o la VM la mostraría como arreglo.
                self.print_show_sites.insert((line, col), dict);
            }
        }
        // [1]: el override de una función del prelude es LÉXICO a la raíz: un módulo (la stdlib, un
        // paquete, un submódulo) y el propio prelude siguen llamando a la del prelude, inyectada
        // como `nombre#prelude`. Antes la del usuario ganaba en todo el programa y `std/json` moría
        // con "argument 1 of 'get': expected Box, got Map<…>" por una función del usuario.
        if !self.current_fn_is_root && !name.contains("::") && self.overridden_prelude.contains(name) {
            let alias = format!("{name}#prelude");
            let ty = self.check_named_call_impl(&alias, args, line, col, expected, hover_direct, None)?;
            self.ufcs_sites.insert((line, col, name.to_string(), super::lowering::rename_site_depth(args, name, line, col)), alias);
            return Ok(ty);
        }
        self.check_named_call_impl(name, args, line, col, expected, hover_direct, None)
    }

    /// Como [`check_named_call`], con el TIPO del primer argumento (el receptor de una reescritura
    /// UFCS/método) ya calculado: NO se re-verifica su expresión. Sin esto, el receptor se
    /// chequeaba dos veces (una al resolver, otra como argumento) y sus registros de lowering por
    /// posición (diccionarios M9.2) se duplicaban — una cadena del mismo método acotado
    /// (`obj().field(a).field(b)`) desencolaba diccionarios corridos → despacho roto (M93.5).
    pub(super) fn check_named_call_recv(&mut self, name: &str, args: &[Expr], line: usize, col: usize, expected: Option<&Type>, recv: &Type) -> Result<Type, TypeError> {
        self.check_named_call_impl(name, args, line, col, expected, false, Some(recv))
    }

    /// Como [`check_named_call`], pero `hover_directo` indica que `(line, col)` es la posición del
    /// **nombre** llamado (llamada directa `f(...)`), no una reescritura (UFCS/método). Solo entonces
    /// se registra el hover del builtin ahí (M10.2i): así `print`/`pow`/`abs`… muestran su firma.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_named_call_impl(&mut self, name: &str, args: &[Expr], line: usize, col: usize, expected: Option<&Type>, hover_direct: bool, recv: Option<&Type>) -> Result<Type, TypeError> {
        // Builtins (DESIGN.md §7): su firma vive en el **registro único** (`src/builtins.rs`), no
        // dispersa aquí. Se comprueban antes que una local/función homónima (un builtin no se tapa).
        // Se tipan los argumentos por el camino normal y la regla del builtin valida y da el tipo.
        if let Some(b) = crate::builtins::lookup(name) {
            let mut arg_types: Vec<Type> = Vec::with_capacity(args.len());
            for (i, a) in args.iter().enumerate() {
                if i == 0 && let Some(r) = recv {
                    arg_types.push(r.clone()); // receptor ya tipado: no re-verificar
                    continue;
                }
                // M214 (ray-sublime #17): el contenedor del primer argumento fija el tipo ESPERADO
                // de los demás — `out.push(Option.None)` con `out: [Option<string>]` infiere `T`
                // del elemento, como ya hacía una función de usuario con `Option<int>` en la firma.
                // M345 (rayauth R12): y un builtin de parámetro FIJO (`bytes_of([int])`, `join([string],
                // string)`) da contexto a su primer argumento: `bytes_of([])` ya no pide anotación.
                let expected_arg = arg_types
                    .first()
                    .and_then(|t0| builtin_arg_expected(name, t0, i))
                    .or_else(|| builtin_fixed_param(name, i));
                let ty = match expected_arg {
                    Some(exp) if !type_has_var_outside(&exp, &self.type_params) => self.check_expr_expected(a, &exp)?,
                    _ => self.check_expr(a)?,
                };
                arg_types.push(ty);
            }
            return match (b.check)(&arg_types) {
                Ok(t) => {
                    // M10.2i: hover del builtin en su nombre — su firma con los tipos de ESTA llamada
                    // (`pow: fn(float, float) -> float`). Solo en llamada directa (posición correcta) y
                    // modo gather. Los builtins internos (`__…`) no se muestran (el usuario no los escribe).
                    // Se omite además un **wrapper sintético**: el `to_string(e)` que el parser inserta al
                    // desazucarar una interpolación `${e}` comparte la posición de su argumento (ambos en
                    // `(el, ec)`); su hover solaparía —y taparía por menor `len`— al del propio `e`. Una
                    // llamada escrita a mano nunca tiene el argumento en la misma columna que el callee.
                    let synthetic_wrapper = args.len() == 1 && args[0].line == line && args[0].col == col;
                    if hover_direct && self.gather && !name.starts_with("__") && !synthetic_wrapper {
                        let fn_ty = Type::Fn(arg_types.clone(), Box::new(t.clone()));
                        self.record_ident(line, col, name, &fn_ty, None);
                    }
                    Ok(t)
                }
                // El índice señala el argumento culpable (para el cursor); `None` → el sitio de llamada.
                Err((Some(i), msg)) => Err(self.err(args[i].line, args[i].col, msg)),
                Err((None, msg)) => Err(self.err(line, col, msg)),
            };
        }

        // Una variable local que guarda una función: llamada indirecta (M4.1).
        // (Tapa a una función global con el mismo nombre.) M344 (R17): en posición de MÉTODO
        // (`recv` presente) solo tapa si es una función; `r.status(status)` con `status: int` va
        // a la función libre `status(Res, int)`.
        if let Some(v) = self.lookup(name)
            && (recv.is_none() || matches!(v.ty, Type::Fn(..)))
        {
            let ty = v.ty.clone();
            return self.call_type_recv(ty, args, false, line, col, recv);
        }

        // Función de nivel superior: llamada directa.
        if let Some(sig) = self.functions.get(name) {
            let (type_params, params, ret, bounds, bound_args) =
                (sig.type_params.clone(), sig.params.clone(), sig.ret.clone(), sig.bounds.clone(), sig.bound_args.clone());
            let label = format!("'{}'", name);
            if type_params.is_empty() {
                // No genérica: aridad y tipos exactos.
                return self.check_args_recv(&params, ret, args, &label, line, col, recv);
            }
            // Genérica: inferir los argumentos de tipo unificando con los argumentos.
            let (ret_ty, sigma) =
                self.check_generic_call(&type_params, &params, &ret, args, &label, line, col, expected, recv, &bound_args)?;
            // M9.2: si la función tiene bounds, registrar los diccionarios a pasar en este
            // sitio (verificando que cada tipo inferido cumple su bound).
            if !bounds.is_empty() {
                self.record_dict_args(name, &bounds, &sigma, line, col)?;
            }
            return Ok(ret_ty);
        }

        Err(self.err(line, col, format!("function '{}' not declared", name)))
    }

    /// Verifica una llamada cuyo *callee* es un valor (no un nombre directo): su
    /// tipo debe ser una función, y los argumentos deben encajar con su firma.
    /// M87: `hint` = el callee es una expresión de BLOQUE (if/match/while/bloque) —
    /// casi siempre el gotcha §55 (la cola con '(' tras una sentencia) → el error lo dice.
    pub(super) fn call_type(&mut self, ty: Type, args: &[Expr], hint: bool, line: usize, col: usize) -> Result<Type, TypeError> {
        self.call_type_recv(ty, args, hint, line, col, None)
    }

    /// Como [`call_type`], con el tipo del primer argumento ya calculado (ver `check_named_call_recv`).
    pub(super) fn call_type_recv(&mut self, ty: Type, args: &[Expr], hint: bool, line: usize, col: usize, recv: Option<&Type>) -> Result<Type, TypeError> {
        match ty {
            Type::Fn(params, ret) => self.check_args_recv(&params, *ret, args, "the function", line, col, recv),
            other => {
                let mut msg = format!(
                    "cannot call a value of type {} (not a function)",
                    other
                );
                if hint {
                    msg.push_str(
                        "; note: a tail starting with '(' after an if/while/match/block parses as a call of its value — separate it with 'return' or 'let'",
                    );
                }
                Err(self.err(line, col, msg))
            }
        }
    }

    /// M87 (gotcha §55): ¿es una expresión "de bloque"? Una llamada/indexación cuyo
    /// callee es una de estas es casi siempre la cola mal parseada tras una sentencia.
    pub(super) fn block_like(e: &Expr) -> bool {
        matches!(
            e.kind,
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::While { .. } | ExprKind::Block(_)
        )
    }

    /// Comprueba aridad y tipos de los argumentos contra una firma `(params -> ret)`
    /// y devuelve `ret`. Compartido por las llamadas directas y las indirectas.
    /// Con `recv`, el tipo del primer argumento llega YA calculado y su expresión no se
    /// re-verifica (ver `check_named_call_recv`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_args_recv(&mut self, params: &[Type], ret: Type, args: &[Expr], label: &str, line: usize, col: usize, recv: Option<&Type>) -> Result<Type, TypeError> {
        if args.len() != params.len() {
            // raybus #296: si la función que ganó es la del módulo y tapa un builtin (`lib::join` de
            // 3 args frente al `join` del lenguaje), decirlo — el error de aridad solo no orienta.
            return Err(self.err(line, col, format!("{}{}", arity_message(label, params.len(), args.len()), self.shadow_hint(label))));
        }
        for (i, (arg, expected)) in args.iter().zip(params.iter()).enumerate() {
            // El tipo del parámetro es el esperado del argumento (propaga a `None`,
            // `[]`, `Caja.Vacia`...).
            let at = if i == 0 && let Some(r) = recv {
                r.clone() // receptor ya tipado: no re-verificar (ver check_named_call_recv)
            } else {
                self.check_expr_expected(arg, expected)?
            };
            if at != *expected {
                return Err(self.err(arg.line, arg.col, format!(
                    "argument {} of {}: expected {}, got {}{}",
                    i + 1, label, expected, at, self.shadow_hint(label)
                )));
            }
        }
        Ok(ret)
    }

    /// Verifica una llamada a una función **genérica** (M6.1): infiere sus argumentos
    /// de tipo unificando los tipos de los parámetros con los de los argumentos, y
    /// devuelve el tipo de retorno ya sustituido. Si algún parámetro de tipo no queda
    /// determinado por los argumentos, es error (M6.1 no usa el tipo esperado).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_generic_call(
        &mut self,
        type_params: &[String],
        params: &[Type],
        ret: &Type,
        args: &[Expr],
        label: &str,
        line: usize,
        col: usize,
        expected: Option<&Type>,
        recv: Option<&Type>,
        bound_args: &BoundArgs,
    ) -> Result<(Type, HashMap<String, Type>), TypeError> {
        if args.len() != params.len() {
            return Err(self.err(line, col, format!("{}{}", arity_message(label, params.len(), args.len()), self.shadow_hint(label))));
        }
        // σ: parámetro de tipo → tipo concreto inferido.
        let mut sigma: HashMap<String, Type> = HashMap::new();
        // raysolve #358: un argumento que no puede tiparse solo (`empty()`, `[]`, `Option.None`)
        // espera a que los DEMÁS fijen los parámetros de tipo — `count(empty(), a)` infiere `V` de
        // `a` igual que `count(a, empty())`. Se reintenta al final, con todo lo inferido.
        let mut waiting: Vec<usize> = Vec::new();
        for (i, (arg, param)) in args.iter().zip(params.iter()).enumerate() {
            let at = if i == 0 && let Some(r) = recv {
                r.clone() // receptor ya tipado: no re-verificar (ver check_named_call_recv)
            } else {
                // M214 (ray-sublime #17): el parámetro, sustituido con lo inferido HASTA AQUÍ, es
                // el tipo esperado del argumento si ya es concreto — `out.push(Option.None)` con
                // `out: [Option<string>]` fija `T` por el receptor y `None` lo toma de ahí (como
                // los payloads de un constructor de enum, `check_value_against`).
                match self.check_value_against(arg, param, &sigma) {
                    Ok(t) => t,
                    // (#357: también el último, si un bound genérico puede fijar lo que falta.)
                    Err(e) if (i + 1 < args.len() || !bound_args.is_empty()) && is_inference_error(&e) => {
                        waiting.push(i);
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            };
            unify(param, &at, &mut sigma).map_err(|reason| self.err(arg.line, arg.col, format!(
                "argument {} of {}: {}{}{}", i + 1, label, reason, self.shadow_hint(label), array_remove_hint(label, &at)
            )))?;
        }
        // raysolve #357: lo que fijan los bounds genéricos (`S: Source<V>` con `S` ya inferido da
        // `V`) vale también para los argumentos que esperaban, y se repasa cuando terminan.
        self.unify_bound_args(bound_args, &mut sigma, label, line, col)?;
        for i in waiting {
            let (arg, param) = (&args[i], &params[i]);
            let at = self.check_value_against(arg, param, &sigma)?;
            unify(param, &at, &mut sigma).map_err(|reason| self.err(arg.line, arg.col, format!(
                "argument {} of {}: {}{}{}", i + 1, label, reason, self.shadow_hint(label), array_remove_hint(label, &at)
            )))?;
        }
        self.unify_bound_args(bound_args, &mut sigma, label, line, col)?;
        // M40.3b: los argumentos mandan; si algún parámetro de tipo NO aparece en ellos (p. ej. un
        // constructor vacío `set_new() -> Set<T>`), se rellena desde el tipo ESPERADO unificando el
        // retorno con él. Best-effort en un σ aparte para no alterar lo ya inferido de los argumentos.
        if let Some(exp) = expected.filter(|_| type_params.iter().any(|tp| !sigma.contains_key(tp))) {
            let mut seed = HashMap::new();
            if unify(ret, exp, &mut seed).is_ok() {
                for tp in type_params {
                    if !sigma.contains_key(tp) {
                        if let Some(t) = seed.get(tp) { sigma.insert(tp.clone(), t.clone()); }
                    }
                }
            }
        }
        // Un parámetro acotado que salió del tipo esperado (`let f: fn(Seven) -> int = drain(…)`)
        // también debe casar con los argumentos de su bound.
        self.unify_bound_args(bound_args, &mut sigma, label, line, col)?;
        // Todos los parámetros de tipo deben haber quedado determinados.
        for tp in type_params {
            if !sigma.contains_key(tp) {
                return Err(self.err(line, col, format!(
                    "could not infer the type parameter '{}' of {} (it does not appear in the arguments)",
                    tp, label
                )));
            }
        }
        // M9.2 devuelve también σ: el sitio de llamada lo necesita para saber a qué tipo
        // resolvió cada parámetro acotado y así elegir el diccionario a pasar.
        Ok((subst(ret, &sigma), sigma))
    }

    /// Resuelve `x.metodo(args)` con `x: T` cuando `T` está **acotado** (M9.2). Devuelve
    /// el nombre del parámetro-diccionario al que baja la llamada y el tipo de retorno (con
    /// `Self → T`). `None` si ningún trait acotado de `T` declara ese método (deja que la
    /// resolución siga su curso). Error si varios lo declaran (ambiguo).
    pub(super) fn resolve_bound_method(&mut self, tp: &str, method: &str, args: &[Expr], line: usize, col: usize)
        -> Result<Option<(String, Type)>, TypeError>
    {
        let hits: Vec<String> = self.current_fn_bounds.iter()
            .filter(|(bp, _)| bp == tp)
            .filter(|(_, tr)| self.traits.get(tr).is_some_and(|ms| ms.iter().any(|m| m.name == method)))
            .filter(|(_, tr)| !self.trait_hidden_outside(tr, line))
            .map(|(_, tr)| tr.clone())
            .collect();
        if hits.is_empty() {
            return Ok(None);
        }
        if hits.len() > 1 {
            return Err(self.err(line, col, format!(
                "method '{}' ambiguous for '{}': several bounded traits declare it ({})",
                method, tp, hits.join(", ")
            )));
        }
        let trait_name = &hits[0];
        let sig = self
            .traits
            .get(trait_name)
            .unwrap_or_else(|| crate::ice!("the trait '{}' of the bound is not registered", trait_name))
            .iter()
            .find(|m| m.name == method)
            .unwrap_or_else(|| crate::ice!("the method '{}' is not in trait '{}'", method, trait_name))
            .clone();
        let self_ty = Type::Var(tp.to_string());
        // raysolve #357: los parámetros de tipo del trait valen los argumentos del bound
        // (`S: Source<W>` → el `V` de `fn get(self) -> V` es `W`).
        let tsigma: HashMap<String, Type> = self.trait_tparams.get(trait_name).cloned().unwrap_or_default()
            .into_iter()
            .zip(bound_args_of(&self.current_bound_args, tp, trait_name).iter().cloned())
            .collect();
        // El receptor ya casó con `self` (es `T`); comprobar los argumentos restantes.
        let expected: Vec<Type> = sig.params.iter().skip(1)
            .map(|p| self.resolve_type(&subst_named(&subst_self(&p.ty, &self_ty), &tsigma)))
            .collect();
        if args.len() != expected.len() {
            return Err(self.err(line, col, format!(
                "the method '{}' expects {} argument(s) (not counting the receiver), received {}",
                method, expected.len(), args.len()
            )));
        }
        for (i, (arg, exp)) in args.iter().zip(&expected).enumerate() {
            let at = self.check_expr_expected(arg, exp)?;
            if at != *exp {
                return Err(self.err(arg.line, arg.col, format!(
                    "argument {} of method '{}': expected {}, got {}", i + 1, method, exp, at
                )));
            }
        }
        let ret = self.resolve_type(&subst_named(&subst_self(&sig.return_type, &self_ty), &tsigma));
        Ok(Some((dict_param_name(tp, trait_name, method), ret)))
    }

    /// Despacha `obj.metodo(args)` con `obj: dyn Trait` (M9.3b): el método se resuelve en
    /// runtime por la vtable del objeto. Verifica que el trait declara el método, que es
    /// *object-safe* (no usa `Self` fuera del receptor) y que los argumentos casan. Registra
    /// el sitio para que `lower_dyn` lo baje al bloque `{ let r = obj; (r.m)(r.data, ...) }`.
    pub(super) fn dispatch_dyn_method(&mut self, traits: &[String], method: &str, args: &[Expr], line: usize, col: usize)
        -> Result<Type, TypeError>
    {
        // Busca el método entre **todos** los traits del conjunto (la unicidad ya la garantizó
        // `ensure_type`: ningún método se repite entre los traits de un `dyn A + B`).
        let sig = match traits.iter()
            .filter(|tr| !self.trait_hidden_outside(tr, line))
            .find_map(|tr| self.traits.get(tr).and_then(|ms| ms.iter().find(|m| m.name == method)))
        {
            Some(m) => m.clone(),
            None => return Err(self.err(line, col, format!(
                "'dyn {}' does not declare a method '{}'", traits.join(" + "), method
            ))),
        };
        // *Object safety*: la vtable no puede llevar métodos que dependan del tipo concreto
        // borrado. Si `Self` aparece fuera del receptor (en un parámetro o en el retorno),
        // el método no es invocable sobre un trait object.
        let uses_self = sig.params.iter().skip(1).any(|p| type_uses_self(&p.ty)) || type_uses_self(&sig.return_type);
        if uses_self {
            return Err(self.err(line, col, format!(
                "the method '{}' uses 'Self': it is not callable on 'dyn {}'", method, traits.join(" + ")
            )));
        }
        // Argumentos (sin el receptor, que es el propio objeto).
        let expected: Vec<Type> = sig.params.iter().skip(1).map(|p| self.resolve_type(&p.ty)).collect();
        if args.len() != expected.len() {
            return Err(self.err(line, col, format!(
                "the method '{}' expects {} argument(s) (not counting the receiver), received {}",
                method, expected.len(), args.len()
            )));
        }
        for (i, (arg, exp)) in args.iter().zip(&expected).enumerate() {
            let at = self.check_expr_expected(arg, exp)?;
            if at != *exp {
                return Err(self.err(arg.line, arg.col, format!(
                    "argument {} of method '{}': expected {}, got {}", i + 1, method, exp, at
                )));
            }
        }
        self.dyn_dispatch.insert((line, col, method.to_string()));
        Ok(self.resolve_type(&sig.return_type))
    }

    /// Registra los diccionarios a pasar en un sitio de llamada a una función con bounds
    /// (M9.2). Por cada `(parámetro, trait)` y cada método del trait, elige el diccionario
    /// según a qué tipo resolvió el parámetro (`σ`): el método manglado de un impl concreto,
    /// o el reenvío del diccionario propio si resolvió a un parámetro acotado del llamador.
    pub(super) fn record_dict_args(&mut self, callee: &str, bounds: &[(String, String)], sigma: &HashMap<String, Type>, line: usize, col: usize)
        -> Result<(), TypeError>
    {
        let mut dicts: Vec<Expr> = Vec::new();
        for (tp, trait_name) in bounds {
            let concrete = sigma.get(tp).cloned().unwrap_or_else(|| Type::Var(tp.clone()));
            let methods = self.traits.get(trait_name).cloned().unwrap_or_default();
            // Un trait marcador (`MapKey`) no tiene diccionarios que pasar, pero el bound se
            // verifica igual: sin esto solo lo comprobaba `dict_for`, método a método.
            if methods.is_empty() && !self.satisfies_bound(&concrete, trait_name) {
                return Err(self.err(line, col, match &concrete {
                    Type::Var(u) => format!("the type parameter '{u}' is not bounded by '{trait_name}' (required by the call)"),
                    _ => format!("{concrete} does not implement '{trait_name}' (required by the call)"),
                }));
            }
            for m in &methods {
                dicts.push(self.dict_for(&concrete, trait_name, &m.name, line, col)?);
            }
        }
        self.dict_calls.entry((line, col, callee.to_string())).or_default().push_back(dicts);
        Ok(())
    }

    /// Elige la **expresión-diccionario** a pasar para un método de un trait, según el tipo
    /// `concrete` al que resolvió el parámetro acotado (M9.2 / M9.2b). Tres casos:
    /// - `Var(U)` rígido del llamador con el mismo bound → **reenvía** su diccionario (`Ident`);
    /// - tipo concreto con impl **no genérico** (o genérico **sin** bounds) → el método manglado
    ///   como valor plano (`Ident`);
    /// - tipo concreto con impl **genérico acotado** (`Caja<int>`) → un **closure anidado**
    ///   (`synth_dict_closure`) que captura los diccionarios internos.
    pub(super) fn dict_for(&self, concrete: &Type, trait_name: &str, method: &str, line: usize, col: usize)
        -> Result<Expr, TypeError>
    {
        if let Type::Var(u) = concrete {
            // Resolvió a un parámetro de tipo rígido del llamador: debe tener el mismo
            // bound, y se **reenvía** su diccionario.
            if self.current_fn_bounds.iter().any(|(bp, tr)| bp == u && tr == trait_name) {
                return Ok(ident_expr(&dict_param_name(u, trait_name, method), line, col));
            }
            return Err(self.err(line, col, format!(
                "the type parameter '{}' is not bounded by '{}' (required by the call)", u, trait_name
            )));
        }
        // M302 (IDEAS §97 #5): una TUPLA implementa `Eq`/`Show` por composición de sus elementos
        // (como el impl genérico de `[T]` del prelude, pero sin impl: se sintetiza el closure).
        if let Type::Tuple(ts) = concrete
            && (trait_name == "Eq" || trait_name == "Show" || trait_name == "Hash")
        {
            return self.synth_tuple_dict(ts, trait_name, method, line, col);
        }
        // Tipo concreto: debe implementar el trait → usar el método manglado del impl.
        let key = type_key_of(concrete).ok_or_else(|| self.err(line, col, format!(
            "{} cannot implement the trait '{}'", concrete, trait_name
        )))?;
        if !self.impl_traits.contains(&(key.clone(), trait_name.to_string())) {
            return Err(self.err(line, col, format!(
                "{} does not implement '{}' (required by the call)", concrete, trait_name
            )));
        }
        // M9.2b: si el impl es **genérico y acotado**, su función manglada lleva sus propios
        // parámetros-diccionario, así que no se puede pasar plana: hay que envolverla en un
        // **closure** que rellene los diccionarios internos (anidados).
        let bounded_gi = self.generic_impls.get(&(key.clone(), trait_name.to_string()))
            .filter(|gi| !gi.bounds.is_empty())
            .cloned();
        if let Some(gi) = bounded_gi {
            let sig = self.traits.get(trait_name)
                .and_then(|ms| ms.iter().find(|m| m.name == method))
                .cloned()
                .unwrap_or_else(|| crate::ice!("the method does not belong to the trait (the impl was validated)"));
            // raysolve #357: en un trait genérico, la firma del closure lleva los argumentos con
            // los que ESTE tipo implementa el trait, no los parámetros del trait.
            let tsigma: HashMap<String, Type> = self.trait_tparams.get(trait_name).cloned().unwrap_or_default()
                .into_iter()
                .zip(self.trait_args_for(concrete, trait_name).unwrap_or_default())
                .collect();
            return self.synth_dict_closure(&gi, &key, &sig, concrete, &tsigma, line, col);
        }
        // Impl no genérico, o genérico **sin** bounds: la función manglada tiene la aridad
        // justa (solo el receptor + params), así que se pasa como valor plano.
        Ok(ident_expr(&mangle(&key, method), line, col))
    }

    /// Sintetiza el **diccionario anidado** (M9.2b) de un método de un impl genérico acotado:
    /// un closure que adapta la aridad. `Caja#mostrar` espera `(self, dicts_internos...)`, pero
    /// el llamador lo invocará con solo el receptor; el closure captura los diccionarios
    /// internos y los rellena:
    ///
    /// ```text
    /// fn(__d0: Caja<int>) -> string { Caja#mostrar(__d0, int#mostrar) }
    /// ```
    ///
    /// El `id` del fn-expr es provisional (0): `renumber_fn_exprs`, al final del lowering, le da
    /// uno denso. Reusa closures (M4): cero cambios de runtime.
    /// M302 (IDEAS §97 #5): el diccionario de `Eq`/`Show` para una tupla `(T0, …, Tn)`, sintetizado
    /// como closure sobre los diccionarios de sus elementos (recursivo: tuplas de tuplas, arreglos
    /// de tuplas…). `assert_eq(f(), ("h", 81))` moría con «(string, int) cannot implement the
    /// trait 'Eq'» aunque `==` ya comparaba tuplas. Sin impl en el prelude porque las tuplas no
    /// tienen clave de tipo (una por aridad) y el closure es exactamente lo que un impl genérico
    /// acotado produciría (`synth_dict_closure`). `Show` da `(a, b)`, la forma del nativo.
    ///   eq:   `fn(__d0: T, __d1: T) -> bool { d0(__d0.0, __d1.0) && d1(__d0.1, __d1.1) … }`
    ///   show: `fn(__d0: T) -> string { "(" + d0(__d0.0) + ", " + d1(__d0.1) + … + ")" }`
    fn synth_tuple_dict(&self, elems: &[Type], trait_name: &str, method: &str, line: usize, col: usize)
        -> Result<Expr, TypeError>
    {
        let tuple_ty = Type::Tuple(elems.to_vec());
        let field = |var: &str, i: usize| Expr {
            kind: ExprKind::Field { object: Box::new(ident_expr(var, line, col)), name: i.to_string() },
            line, col,
        };
        let call = |callee: Expr, args: Vec<Expr>| Expr { kind: ExprKind::Call { callee: Box::new(callee), args }, line, col };
        let bin = |op: BinaryOp, l: Expr, r: Expr| Expr { kind: ExprKind::Binary { op, left: Box::new(l), right: Box::new(r) }, line, col };
        let lit = |s: &str| Expr { kind: ExprKind::Str(s.to_string()), line, col };
        let mut dicts = Vec::with_capacity(elems.len());
        for t in elems {
            dicts.push(self.dict_for(t, trait_name, method, line, col)?);
        }
        let (params, ret, body) = if trait_name == "Hash" {
            // El mismo polinomio acotado a 32 bits que `@derive(Hash)`: `((acc * 31 + h) & M)`.
            let int = |n: i64| Expr { kind: ExprKind::Int(n, crate::token::Radix::DEC), line, col };
            let mask = |e: Expr| bin(BinaryOp::BitAnd, e, int(4294967295));
            let mut acc = int(17);
            for (i, d) in dicts.into_iter().enumerate() {
                let h = mask(call(d, vec![field("__d0", i)]));
                acc = mask(bin(BinaryOp::Add, bin(BinaryOp::Mul, acc, int(31)), h));
            }
            (vec![Param { name: "__d0".into(), ty: tuple_ty.clone(), line, col }], Type::Int, acc)
        } else if trait_name == "Eq" {
            let mut acc: Option<Expr> = None;
            for (i, d) in dicts.into_iter().enumerate() {
                let c = call(d, vec![field("__d0", i), field("__d1", i)]);
                acc = Some(match acc { None => c, Some(prev) => bin(BinaryOp::And, prev, c) });
            }
            (
                vec![
                    Param { name: "__d0".into(), ty: tuple_ty.clone(), line, col },
                    Param { name: "__d1".into(), ty: tuple_ty.clone(), line, col },
                ],
                Type::Bool,
                acc.unwrap_or_else(|| crate::ice!("a tuple type has at least two elements")),
            )
        } else {
            let mut acc = lit("(");
            for (i, d) in dicts.into_iter().enumerate() {
                if i > 0 {
                    acc = bin(BinaryOp::Add, acc, lit(", "));
                }
                acc = bin(BinaryOp::Add, acc, call(d, vec![field("__d0", i)]));
            }
            (
                vec![Param { name: "__d0".into(), ty: tuple_ty.clone(), line, col }],
                Type::String,
                bin(BinaryOp::Add, acc, lit(")")),
            )
        };
        let block = Block { statements: Vec::new(), tail: Some(Box::new(body)), line, col, end_line: line };
        let fe = FnExpr { id: 0, params, return_type: ret, body: block, line, col };
        Ok(Expr { kind: ExprKind::Func(Box::new(fe)), line, col })
    }

    pub(super) fn synth_dict_closure(&self, gi: &GenImpl, key: &str, sig: &MethodSig, concrete: &Type, tsigma: &HashMap<String, Type>, line: usize, col: usize)
        -> Result<Expr, TypeError>
    {
        // σ_impl: parámetros de tipo del impl → argumentos concretos (casar `Caja<T>` con
        // `Caja<int>` → T=int).
        let mut sigma_impl: HashMap<String, Type> = HashMap::new();
        let _ = unify(&gi.target, concrete, &mut sigma_impl);
        // Los bounds genéricos del impl (`S: Source<V>`) exigen ESOS argumentos al tipo concreto,
        // igual que en una llamada directa al método.
        self.unify_bound_args(&gi.bound_args, &mut sigma_impl, &format!("the impl for {concrete}"), line, col)?;
        // Parámetros del closure: `self: concrete`, luego el resto del método (Self→concrete).
        let mut params = Vec::new();
        let mut fwd_args = Vec::new();
        for (i, p) in sig.params.iter().enumerate() {
            let name = format!("__d{}", i);
            let ty = if i == 0 { concrete.clone() } else { subst_named(&subst_self(&p.ty, concrete), tsigma) };
            params.push(Param { name: name.clone(), ty, line, col });
            fwd_args.push(ident_expr(&name, line, col));
        }
        // Diccionarios internos: en el MISMO orden que `append_dict_params` los añadió a la
        // función manglada (bounds del impl en orden; por bound, los métodos del trait en orden).
        let mut inner = Vec::new();
        for (tp, bound_trait) in &gi.bounds {
            let inner_concrete = sigma_impl.get(tp).cloned().unwrap_or_else(|| Type::Var(tp.clone()));
            let bmethods = self.traits.get(bound_trait).cloned().unwrap_or_default();
            // Un bound marcador (`MapKey`) no tiene diccionario que pedir a `dict_for`, que es
            // quien verifica: se comprueba aquí, o un impl `impl<T: MapKey> Tr for Wrap<T>`
            // se elegiría para un `Wrap<float>` a través de un genérico acotado o de un `dyn`.
            if bmethods.is_empty() && !self.satisfies_bound(&inner_concrete, bound_trait) {
                return Err(self.err(line, col, format!(
                    "the impl for {concrete} requires that '{tp}' be '{bound_trait}', but {inner_concrete} does not implement it"
                )));
            }
            for bm in &bmethods {
                inner.push(self.dict_for(&inner_concrete, bound_trait, &bm.name, line, col)?);
            }
        }
        // Cuerpo: `Caja#metodo(self, params..., dicts_internos...)`.
        let mut call_args = fwd_args;
        call_args.extend(inner);
        let call = Expr {
            kind: ExprKind::Call {
                callee: Box::new(ident_expr(&mangle(key, &sig.name), line, col)),
                args: call_args,
            },
            line, col,
        };
        let body = Block { statements: Vec::new(), tail: Some(Box::new(call)), line, col, end_line: line };
        let fe = FnExpr { id: 0, params, return_type: subst_named(&subst_self(&sig.return_type, concrete), tsigma), body, line, col };
        Ok(Expr { kind: ExprKind::Func(Box::new(fe)), line, col })
    }

    // ----- Manejo de ámbitos -----

    pub(super) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub(super) fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    /// Declara una variable en el ámbito más interno (permite shadowing del exterior).
    /// `def` es la posición de su declaración (M10.2b: ir-a-definición).
    pub(super) fn declare(&mut self, name: &str, ty: Type, mutable: bool, def: (usize, usize)) {
        self.scopes
            .last_mut()
            .unwrap_or_else(|| crate::ice!("no active scope when declaring a variable"))
            .insert(name.to_string(), VarInfo { ty, mutable, def });
    }

    /// Registra el índice semántico de un uso de identificador (M10.2b): su tipo (hover) y, si
    /// se conoce, la posición de su declaración (ir-a-definición). No hace nada salvo en modo
    /// `gather`, así que la verificación normal no paga nada.
    pub(super) fn record_ident(&mut self, line: usize, col: usize, name: &str, ty: &Type, def: Option<(usize, usize)>) {
        if !self.gather {
            return;
        }
        let len = name.chars().count();
        self.index.hovers.push(HoverEntry { line, col, len, text: format!("{}: {}", name, ty) });
        if let Some((def_line, def_col)) = def {
            self.index.defs.push(DefEntry { line, col, len, def_line, def_col });
        }
    }

    /// Registra el índice semántico del uso de un **nombre de tipo o método** (M10.2f): el texto a
    /// mostrar en hover y, si se conoce, la posición de su declaración (ir-a-definición). Como
    /// `record_ident`, no hace nada salvo en modo `gather`.
    pub(super) fn record_named(&mut self, line: usize, col: usize, len: usize, text: String, def: Option<(usize, usize)>) {
        if !self.gather {
            return;
        }
        self.index.hovers.push(HoverEntry { line, col, len, text });
        if let Some((def_line, def_col)) = def {
            self.index.defs.push(DefEntry { line, col, len, def_line, def_col });
        }
    }

    /// M288: vuelca los sitios de nombres de tipo en posición de tipo al índice: `struct X` /
    /// `enum X` / `trait X` con su posición de declaración. Solo en modo `gather`.
    pub(super) fn record_type_name_sites(&mut self) {
        let sites = std::mem::take(&mut self.type_name_sites);
        for (line, col, name) in &sites {
            let kind = if self.structs.contains_key(name) {
                "struct"
            } else if self.enum_names.contains(name) {
                "enum"
            } else if self.traits.contains_key(name) {
                "trait"
            } else if let Some((params, target)) = self.aliases.get(name) {
                // M311: el hover de un alias enseña a qué expande.
                let gens = if params.is_empty() { String::new() } else { format!("<{}>", params.join(", ")) };
                let def = self.type_defs.get(name).copied();
                self.record_named(*line, *col, name.chars().count(), format!("type {name}{gens} = {target}"), def);
                continue;
            } else {
                continue;
            };
            let def = self.type_defs.get(name).copied();
            self.record_named(*line, *col, name.chars().count(), format!("{kind} {name}"), def);
        }
    }

    /// Registra el hover de un **campo o método** `name` accedido en `recv.name` (M10.2g). La
    /// posición del acceso es la del receptor `(recv_line, recv_col)`; el hover se coloca en la
    /// posición real del `name` tras el `.` (de `field_name_pos`, poblada por el parser). No hace
    /// nada sin `gather` ni si no se conoce la posición del nombre.
    pub(super) fn record_field_hover(&mut self, recv_line: usize, recv_col: usize, name: &str, ty: &Type, def: Option<(usize, usize)>) {
        if !self.gather {
            return;
        }
        // Todas las posiciones de este `(receptor, nombre)`: en una cadena (`v.doble().inc().doble()`)
        // dos `.doble()` comparten clave (misma posición de receptor) → se registra el hover en ambas.
        // Todas resuelven a la misma función (mismo `name` sobre el mismo receptor) → misma firma.
        if let Some(positions) = self.field_name_pos.get(&(recv_line, recv_col, name.to_string())).cloned() {
            let len = name.chars().count();
            for (nl, nc) in positions {
                self.index.hovers.push(HoverEntry { line: nl, col: nc, len, text: format!("{}: {}", name, ty) });
                // M10.2h: si el método resuelve a una función conocida (manglada de un impl, o libre en
                // UFCS), registramos su declaración → habilita ir-a-definición y documentación (`///`) del
                // método en el hover. Un campo-función del struct no tiene `fn_defs` → sin `def` (None).
                if let Some((def_line, def_col)) = def {
                    self.index.defs.push(DefEntry { line: nl, col: nc, len, def_line, def_col });
                }
            }
        }
    }

    /// Registra la declaración del campo `name` en cada posición de `recv.name` (rayzip #199), en
    /// `field_defs`: hover con su `///` e ir-a-definición, sin entrar en references/rename.
    pub(super) fn record_field_def(&mut self, recv_line: usize, recv_col: usize, name: &str, def: Option<(usize, usize)>) {
        let Some((def_line, def_col)) = def else { return };
        if !self.gather {
            return;
        }
        if let Some(positions) = self.field_name_pos.get(&(recv_line, recv_col, name.to_string())).cloned() {
            let len = name.chars().count();
            for (line, col) in positions {
                self.index.field_defs.push(DefEntry { line, col, len, def_line, def_col });
            }
        }
    }

    /// Busca una variable de dentro hacia afuera.
    pub(super) fn lookup(&self, name: &str) -> Option<&VarInfo> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    /// Construye un `TypeError`. La extensión (M33a-2) sale de la tabla de spans del
    /// parser: hit en la misma línea → la expresión completa; hit multilínea → el
    /// sentinela `usize::MAX` ("hasta el fin de línea"; los renderizadores acotan);
    /// miss (expresión sintetizada por el lowering, prelude) → 1.
    pub(super) fn err(&self, line: usize, col: usize, msg: String) -> TypeError {
        let len = match self.expr_spans.get(&(line, col)) {
            Some(&(el, ec)) if el == line && ec > col => ec - col,
            Some(_) => usize::MAX, // expresión multilínea
            None => 1,
        };
        TypeError { msg, line, col, len }
    }
}

/// M214: el tipo esperado del argumento `i` de un builtin de contenedor, dado el tipo del primer
/// argumento: `push`/`contains`/`position` sobre `[T]` esperan `T`; `insert` sobre `Map<K, V>`
/// espera `K` y `V`; `get`/`remove`/`contains_key` esperan `K`; `send` sobre `Channel<T>` espera
/// `T`. `None` para todo lo demás (el argumento se tipa sin expectativa, como siempre).
fn builtin_arg_expected(name: &str, first: &Type, i: usize) -> Option<Type> {
    match (name, first, i) {
        ("push" | "contains" | "position", Type::Array(elem), 1) => Some((**elem).clone()),
        ("insert", Type::Map(k, _), 1) => Some((**k).clone()),
        ("insert", Type::Map(_, v), 2) => Some((**v).clone()),
        ("get" | "remove" | "contains_key", Type::Map(k, _), 1) => Some((**k).clone()),
        ("send" | "try_send", Type::Channel(t), 1) => Some((**t).clone()),
        _ => None,
    }
}

/// M345 (rayauth R12): el tipo FIJO del parámetro `i` de un builtin cuya firma no depende de los
/// argumentos — el contexto que un literal `[]` necesita para tiparse (`bytes_of([])` → `[int]`).
fn builtin_fixed_param(name: &str, i: usize) -> Option<Type> {
    match (name, i) {
        ("bytes_of", 0) => Some(Type::Array(Box::new(Type::Int))),
        ("bytes_concat", 0) => Some(Type::Array(Box::new(Type::Bytes))), // M395
        ("chars_to_string", 0) => Some(Type::Array(Box::new(Type::Char))), // rayreq #261
        ("join", 0) => Some(Type::Array(Box::new(Type::String))),
        _ => None,
    }
}

/// raysql #303: `xs.remove(0)` sobre un ARREGLO cae en el `remove` de `Map` («expected Map<K, V>, got
/// [int]») sin decir qué usar: los arreglos quitan e insertan por índice con `remove_at`/`insert_at`.
fn array_remove_hint(label: &str, at: &Type) -> String {
    if label == "'remove'" && matches!(at, Type::Array(_)) {
        " (arrays have no remove(key): remove_at(xs, i) removes by index and insert_at(xs, i, x) inserts)".to_string()
    } else {
        String::new()
    }
}

/// IDEAS §129: una línea propia para cada nodo sintetizado de `default_show#N`. Las bajadas por
/// posición (UFCS, `to_string` de un sitio) no deben confundirlos con código del usuario.
fn default_show_fresh_line() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static FRESH: AtomicUsize = AtomicUsize::new(48_000_000);
    FRESH.fetch_add(1, Ordering::Relaxed)
}

/// IDEAS §129: una hoja de la forma por defecto — el formateador del runtime (`to_string`).
fn default_show_leaf(value: Expr) -> Expr {
    let l = default_show_fresh_line();
    Expr { kind: ExprKind::Call { callee: Box::new(ident_expr("to_string", l, 1)), args: vec![value] }, line: l, col: 1 }
}

/// M316 (findings #79): ¿el tipo lleva una tupla en alguna posición (elemento, valor de Map, argumento
/// de un genérico como `Option<(int, string)>`)?
fn type_contains_tuple(t: &Type) -> bool {
    match t {
        Type::Tuple(_) => true,
        Type::Array(e) => type_contains_tuple(e),
        Type::Map(k, v) => type_contains_tuple(k) || type_contains_tuple(v),
        Type::Struct(_, args) | Type::Enum(_, args) => args.iter().any(type_contains_tuple),
        _ => false,
    }
}

/// El mensaje de aridad de una llamada. `min(a, b)`/`max(a, b)` añaden la pista (takeit #178): el
/// `min` global es el terminal de iteradores y quien escribe dos argumentos busca `math.min`.
/// ⚠️ Espejo selfhost (`selfhost/checker.ray::arity_message`): mismo texto byte a byte.
pub(super) fn arity_message(label: &str, expected: usize, got: usize) -> String {
    let mut m = format!("{label} expects {expected} argument(s), received {got}");
    if got == 2 && (label == "'min'" || label == "'max'") {
        let name = label.trim_matches('\'');
        let which = if name == "min" { "smaller" } else { "larger" };
        m.push_str(&format!(" ({name} is the iterator terminal; for the {which} of two values use math.{name} after import std/math)"));
    }
    m
}

/// ¿Nombra `msg` el tipo `ty` como palabra completa? `In` no es `Inner`, ni `int` es `print`:
/// el nombre no puede ir pegado a otro carácter de identificador.
fn mentions_type(msg: &str, ty: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    msg.match_indices(ty).any(|(i, _)| {
        !msg[..i].chars().next_back().is_some_and(ident) && !msg[i + ty.len()..].chars().next().is_some_and(ident)
    })
}

/// ¿El error es de INFERENCIA (al valor le falta un tipo esperado: `empty()`, `[]`,
/// `Option.None`), y no un error de tipos de verdad? Quien lo recibe puede reintentar con más
/// contexto.
pub(super) fn is_inference_error(e: &TypeError) -> bool {
    e.msg.starts_with("could not infer the type parameter")
        || e.msg.starts_with("cannot infer the type of [] here")
        || e.msg.starts_with("cannot infer the type of [:] here")
}
