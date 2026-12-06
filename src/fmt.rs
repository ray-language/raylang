//! Formateador canónico (`rayfmt`, M29.2): reescribe un `.ray` en un estilo único e **idempotente**,
//! sin configuración (estilo `gofmt`). **Cliente externo**: reusa `lexer`+`parser` y hace *pretty-print*
//! del AST; no toca el núcleo (checker/motores). `ray fmt <archivo>` imprime la versión formateada.
//!
//! Como trabaja sobre el **AST**, el formateador **normaliza** el estilo, pero **preserva las features
//! de superficie** que el parser desazucara: la **interpolación** `"…${x}…"` y los **pipelines** `x |>
//! f()`. El parser las baja al AST (concatenación / llamada) para el checker y los motores, pero guarda
//! la forma original en `Program::interp_sites`/`pipe_sites` (indexada por posición); aquí se reemiten
//! desde ahí (`fmt_expr` → `fmt_interp`/`fmt_pipe`). El resultado siempre es válido y `fmt(fmt(x)) == fmt(x)`.
//!
//! **Comentarios.** El lexer los descarta, así que se recolectan aparte (`collect_comments`, respetando
//! cadenas/chars) y se **re-insertan** durante la emisión (`Cur`): antes de cada ítem/sentencia/miembro
//! se vuelcan los comentarios de las líneas anteriores (con su sangría), y un comentario al final de una
//! línea de código (*trailing*) se re-pega a esa línea. Un comentario tras la última sentencia, antes del
//! `}`, se acota al bloque usando `Block.end_line` (la línea del cierre). Invariante fuerte: **ningún
//! comentario se pierde** y cada uno queda en su sitio.
//!
//! También se **preserva la separación en blanco** entre sentencias de un bloque (una línea en blanco
//! entre grupos se mantiene; 2+ se colapsan a una; ninguna al abrir el bloque) — es agrupación visual
//! intencional. Los ítems de nivel superior siempre van separados por un blanco (canónico).

use crate::ast::*;

const INDENT: &str = "    "; // 4 espacios

/// Ancho máximo de una línea emitida. Hoy solo lo consulta `from … import` (M104): el resto del
/// formateador es de **una construcción, una línea** y no reparte expresiones por el margen. 100 es el
/// ancho de facto del código raylang del repo (p95 = 99 columnas) y el `max_width` de rustfmt.
const MAX_WIDTH: usize = 100;

/// Formatea el código fuente con la indentación **canónica** (4 espacios, estilo gofmt). Es lo que usa
/// `ray fmt`. Devuelve el texto formateado, o un error de lexer/parser (ya formateado).
pub fn format_source(src: &str) -> Result<String, String> {
    let tokens = crate::lexer::lex(src).map_err(|e| e.to_string())?;
    let program = crate::parser::parse(tokens).map_err(|e| e.to_string())?;
    let mut cur = Cur::new(src, &program);
    let out = format_program(&program, &mut cur);
    // M345 (rayauth R21): la salida tiene que parsear. Un formateador que escribe código inválido es
    // peor que uno que se niega; aquí se niega, con el error del parser sobre SU salida.
    let reparsed = crate::lexer::lex(&out)
        .map_err(|e| e.to_string())
        .and_then(|t| crate::parser::parse(t).map(|_| ()).map_err(|e| e.to_string()));
    if let Err(e) = reparsed {
        return Err(format!(
            "internal error: the formatted output does not parse ({e}); the source was left untouched — please report it"
        ));
    }
    Ok(out)
}

/// Como [`format_source`], pero con la **unidad de indentación** dada (`"  "` para 2 espacios, `"\t"`
/// para tabuladores, etc.). Lo usa el **LSP** para honrar la preferencia del editor (`tabSize`/
/// `insertSpaces` del request de formateo). Se formatea canónico (4 espacios) y luego se **reajusta**
/// la sangría: como el canónico indenta en múltiplos de 4, cada nivel se reescribe con `unit`.
pub fn format_source_with_indent(src: &str, unit: &str) -> Result<String, String> {
    let canonical = format_source(src)?;
    Ok(reindent(&canonical, unit))
}

/// Reescribe la sangría de `text` (canónico: múltiplos de 4 espacios) con la unidad `unit` por nivel.
/// Solo toca los espacios **iniciales** de cada línea (que en el canónico son sangría pura); el resto
/// de la línea —código, comentarios, literales— no se toca. Idempotente para `unit == "    "`.
fn reindent(text: &str, unit: &str) -> String {
    if unit == INDENT {
        return text.to_string();
    }
    let mut out = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let n_spaces = line.chars().take_while(|&c| c == ' ').count();
        let rest = &line[n_spaces..];
        if rest.is_empty() {
            continue; // línea en blanco: sin sangría
        }
        out.push_str(&unit.repeat(n_spaces / 4));
        for _ in 0..(n_spaces % 4) {
            out.push(' '); // resto defensivo (el canónico nunca lo produce)
        }
        out.push_str(rest);
    }
    out
}

// ---------------------------------------------------------------------------
// Comentarios: recolección y re-inserción
// ---------------------------------------------------------------------------

/// Un comentario `//…` del fuente: su línea (1-basada), su texto (desde `//`, sin espacios al final) y
/// si es **trailing** (había código antes en la misma línea) o **suelto** (línea solo de comentario).
struct Comment {
    line: usize,
    text: String,
    trailing: bool,
}

/// Recolecta los comentarios `//` del fuente, respetando cadenas `"…"` y chars `'…'` (un `//` dentro de
/// un literal no es comentario). raylang no tiene comentarios de bloque, así que cada uno llega al fin de
/// línea. Como los literales de cadena no cruzan líneas, el estado se reinicia en cada `\n` (defensivo).
///
/// M280 (raystream [22]): una interpolación `${…}` dentro de la cadena se salta como hace el LEXER
/// (`lex_string`): contando llaves hasta la que cierra, sin interpretar comillas ni `//` dentro. Antes
/// una comilla dentro de la interpolación (`"${tag("http://${origin}/api")}"`) "cerraba" la cadena,
/// el `//` de `http://` pasaba por comentario y fmt DUPLICABA el resto de la línea en cada pasada.
fn collect_comments(src: &str) -> Vec<Comment> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1usize;
    let mut line_has_code = false;
    let (mut in_str, mut in_char, mut in_template) = (false, false, false);
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            // Un template (backtick, M95) es MULTILÍNEA: su estado sobrevive al salto — un
            // `https://…` en la línea siguiente sigue siendo texto, no un comentario. (El bug que
            // esto arregla DUPLICABA el resto del template como comentario trailing en cada
            // pasada de fmt.) Sus líneas interiores cuentan como código (contenido del string).
            line_has_code = in_template;
            in_str = false;
            in_char = false;
            i += 1;
            continue;
        }
        if in_str || in_char || in_template {
            if c == '\\' {
                i += 2; // salta el carácter escapado
                continue;
            }
            if (in_str || in_template) && c == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
                // `${expr}`: como el lexer, solo cuentan las llaves (una interpolación no cruza líneas).
                let mut depth = 0usize;
                let mut j = i + 1;
                while j < chars.len() && chars[j] != '\n' {
                    match chars[j] {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                i = if j < chars.len() && chars[j] == '}' { j + 1 } else { j };
                continue;
            }
            if (in_str && c == '"') || (in_char && c == '\'') || (in_template && c == '`') {
                in_str = false;
                in_char = false;
                in_template = false;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                line_has_code = true;
                i += 1;
            }
            '`' => {
                in_template = true;
                line_has_code = true;
                i += 1;
            }
            '\'' => {
                in_char = true;
                line_has_code = true;
                i += 1;
            }
            '/' if i + 1 < chars.len() && chars[i + 1] == '/' => {
                let mut j = i;
                while j < chars.len() && chars[j] != '\n' {
                    j += 1;
                }
                let text: String = chars[i..j].iter().collect::<String>().trim_end().to_string();
                out.push(Comment { line, text, trailing: line_has_code });
                i = j; // al `\n` (o EOF)
            }
            _ => {
                if !c.is_whitespace() {
                    line_has_code = true;
                }
                i += 1;
            }
        }
    }
    out
}

/// Cursor sobre los comentarios recolectados, consumidos **en orden de fuente** conforme el formateador
/// emite los constructos (que se recorren en ese mismo orden). Ver el `//!` del módulo. También conoce
/// las **líneas en blanco** de la fuente, para preservar la separación visual entre sentencias.
/// rayreq #258 / IDEAS §117: la ortografía de cada carácter de un literal, en el orden del valor.
/// `Some(esc)` = se escribió `\u{…}`/`\xNN`; `None` = la del lexer. Se consume por posición
/// (`take`): la n-ésima aparición de un carácter en el valor es su n-ésima aparición en el fuente.
#[derive(Default)]
struct Spellings(std::collections::HashMap<char, std::collections::VecDeque<Option<String>>>);

impl Spellings {
    fn push(&mut self, c: char, spelling: Option<String>) {
        self.0.entry(c).or_default().push_back(spelling);
    }

    /// La ortografía de la SIGUIENTE aparición de `c` (None = por defecto, también si la tabla
    /// está vacía o se desincronizó).
    fn take(&mut self, c: char) -> Option<String> {
        self.0.get_mut(&c).and_then(|q| q.pop_front()).flatten()
    }
}

struct Cur {
    items: Vec<Comment>,
    /// Las líneas del fuente como chars (M95): para saber si un literal de string era un
    /// BACKTICK (el token no guarda el delimitador; se mira el carácter en su posición).
    srclines: Vec<Vec<char>>,
    i: usize,
    /// Líneas (1-basadas) que en la fuente están **en blanco** (vacías o solo espacios). Una línea que
    /// es solo un comentario NO cuenta como blanco (tiene contenido).
    blanks: std::collections::HashSet<usize>,
    /// Azúcar preservado (M29.3): la forma de superficie de interpolación/pipelines por posición del
    /// nodo desazucarado raíz. El formateador la consulta en `fmt_expr` para reemitir `"…${e}…"` / `x |> f`.
    interp: std::collections::HashMap<(usize, usize), Vec<InterpSeg>>,
    pipe: std::collections::HashMap<(usize, usize), (Expr, Expr)>,
    /// M345 (rayauth R21): la forma con bloque (if/match/while/bloque) que ARRANCA la sentencia o el
    /// tail que se está emitiendo y no es toda la sentencia (`(if (c) { a } else { b }) + "x"`). En
    /// posición de sentencia el parser la leería como sentencia y el `+` quedaría suelto, así que sus
    /// paréntesis son obligatorios aunque su precedencia diga lo contrario. Identidad por puntero: la
    /// posición no sirve (el `+` exterior hereda la del operando izquierdo y el `(` reposiciona).
    paren_leaf: Option<*const Expr>,
    /// Paréntesis de agrupación escritos por el usuario (M189, `Program::paren_sites`): se conservan.
    parens: std::collections::HashSet<(usize, usize)>,
    /// `if let` del usuario (M201, `Program::if_let_sites`): el `match` desazucarado se reemite como `if let`.
    if_lets: std::collections::HashSet<(usize, usize)>,
    /// `return e` en posición de expresión (M220, `Program::return_expr_sites`): el bloque
    /// `{ return e; }` desazucarado se reemite como `return e`.
    return_exprs: std::collections::HashSet<(usize, usize)>,
    /// Fin `(línea, col)` de cada expresión por su inicio (`Program::expr_spans`): para saber en qué
    /// LÍNEA termina un operando o un elemento y re-pegarle su comentario trailing (M189).
    spans: std::collections::HashMap<(usize, usize), (usize, usize)>,
    /// Dónde está escrito cada nombre tras un `.` (`Program::field_name_pos`): la línea de cada
    /// eslabón de una cadena, para devolverle sus comentarios (ray-webos #554).
    field_pos: std::collections::HashMap<(usize, usize, String), Vec<(usize, usize)>>,
    /// Indentación (nivel, no columnas) del contexto en curso. `fmt_expr`/`fmt_expr_raw` no llevan la
    /// indentación como parámetro (son muchísimos sitios de llamada); en su lugar, las funciones que sí la
    /// conocen (`fmt_stmt`/`fmt_value`/`fmt_expr_indented`) la depositan aquí y la rama block-form de
    /// `fmt_expr_raw` la lee, para que un `match`/bloque **como sub-expresión** (argumento de llamada,
    /// operando, elemento de arreglo…) se indente relativo a su línea y no a la columna 0. Se guarda y
    /// restaura en cada mutación para no contaminar el formateo de expresiones hermanas.
    base: usize,
    /// ¿Segunda pasada, con envuelto activo? La primera emite todo en una línea; si la sentencia no
    /// cabe en [`MAX_WIDTH`] se reemite con esto puesto (M105/M106).
    wrap: bool,
    /// La PRIMERA expresión repartible de esa segunda pasada se reparte sí o sí, sin medir. Una
    /// expresión no sabe cuántas columnas le comió el prefijo de la sentencia (`let arr: [int] = `),
    /// así que medirla sola la daría por cabida aunque la línea entera no quepa. Lo consume la primera
    /// que lo ve; de ahí para dentro se decide por anchura.
    force: bool,
    /// Un `if let` que continúa una cadena `if … else if let …` que se está expandiendo entera
    /// (M189): sus ramas se expanden también. Lo pone `fmt_if_expr` y lo consume el `if let`.
    expand_chain: bool,
    /// Fuerza que el PRÓXIMO bloque se emita expandido, aunque en la fuente cupiera en una línea. Lo
    /// pone una firma cuyos parámetros se repartieron: `) -> string { rail }` tras seis líneas de
    /// parámetros se lee mal. Lo consume el propio `fmt_block`.
    expand_block: bool,
    /// M298 (findings 1.27.11 #9): el PRÓXIMO `if` es una SUB-expresión compacta (operando de `+`,
    /// valor de un campo de struct, argumento…) — se emite en una línea `if (c) { a } else { b }`
    /// aunque la sentencia esté en la pasada de envuelto; el reparto lo decide el contenedor (la
    /// cadena de `+`, la lista de campos). Antes sus ramas se expandían y quedaban `} else {` en
    /// medio de la concatenación o de los campos del struct. Lo consume la emisión del `if`.
    compact_if: bool,
    /// M298: el PRÓXIMO bloque es una rama de un `if` compacto → se emite inline `{ expr }` aunque
    /// en la fuente ocupara varias líneas (si no encierra comentarios). Lo consume `fmt_block`.
    inline_block: bool,
    /// M316 (findings #88): los nombres locales de los módulos importados (`import std/json;` →
    /// `json`). `json.obj()` es una llamada de MÓDULO, no un eslabón de cadena: al repartir una
    /// cadena se queda pegada al receptor (`json.obj()` / `.field(…)`), no `json` / `.obj()`.
    modules: std::collections::HashSet<String>,
}

impl Cur {
    fn new(src: &str, program: &Program) -> Self {
        let blanks = src.lines().enumerate()
            .filter(|(_, l)| l.trim().is_empty())
            .map(|(i, _)| i + 1)
            .collect();
        Cur {
            items: collect_comments(src),
            srclines: src.lines().map(|l| l.chars().collect()).collect(),
            i: 0,
            blanks,
            interp: program.interp_sites.clone(),
            pipe: program.pipe_sites.clone(),
            paren_leaf: None,
            parens: program.paren_sites.clone(),
            if_lets: program.if_let_sites.clone(),
            return_exprs: program.return_expr_sites.clone(),
            spans: program.expr_spans.clone(),
            field_pos: program.field_name_pos.clone(),
            base: 0,
            wrap: false,
            force: false,
            expand_chain: false,
            expand_block: false,
            compact_if: false,
            inline_block: false,
            modules: program.imports.iter().map(|i| i.leaf().to_string()).collect(),
        }
    }

    /// ¿Hay algún comentario en las líneas `[first, last)`? (M298: un bloque con comentarios dentro
    /// no puede colapsarse a `{ expr }` sin perderlos.)
    fn has_comments_in(&self, first: usize, last: usize) -> bool {
        self.items[self.i..].iter().take_while(|c| c.line < last).any(|c| c.line >= first)
    }

    /// ¿Era un BACKTICK el literal que empieza en `(line, col)`? (M95: se mira el fuente.)
    fn is_template(&self, line: usize, col: usize) -> bool {
        matches!(self.literal_delim(line, col), Some(('`', _)))
    }

    /// El delimitador del literal cuya hoja izquierda está en `(line, col)` y el índice (en la
    /// línea) desde el que recorrer su cuerpo. Normalmente la comilla está en `col - 1`; una
    /// interpolación que EMPIEZA por `${…}` tiene como hoja izquierda la expresión de dentro, así
    /// que se retrocede sobre `"${` (con espacios opcionales) y se arranca en el `$`. Lo comparten
    /// `is_template` y `source_escapes` para que nunca discrepen (IDEAS §117).
    fn literal_delim(&self, line: usize, col: usize) -> Option<(char, usize)> {
        let is_delim = |d: char| d == '"' || d == '`' || d == '\'';
        let l = self.srclines.get(line.wrapping_sub(1))?;
        if let Some(&d) = l.get(col.wrapping_sub(1)).filter(|d| is_delim(**d)) {
            return Some((d, col));
        }
        let mut k = col.wrapping_sub(2);
        while k < l.len() && l[k].is_whitespace() {
            k = k.wrapping_sub(1);
        }
        if k < l.len() && k >= 2 && l[k] == '{' && l[k - 1] == '$' && is_delim(l[k - 2]) && l[k - 2] != '\'' {
            Some((l[k - 2], k - 1))
        } else {
            None
        }
    }

    /// ¿Hay algún `\u{…}`/`\xNN` en el literal que arranca en `(li, ci)`? Pre-escaneo barato (sin
    /// reservar nada) para que `source_escapes` solo construya la tabla cuando hace falta. Se mira
    /// la línea entera (y, en un template, las siguientes hasta la primera con un backtick):
    /// pasarse de largo solo cuesta construir una tabla que no se usará.
    fn has_hex_escape(&self, li: usize, ci: usize, template: bool) -> bool {
        let mut li = li;
        let mut from = ci;
        while let Some(l) = self.srclines.get(li) {
            let mut k = from;
            while k + 1 < l.len() {
                if l[k] == '\\' && (l[k + 1] == 'x' || (l[k + 1] == 'u' && l.get(k + 2) == Some(&'{'))) {
                    return true;
                }
                k += 1;
            }
            if !template || l[from..].contains(&'`') {
                return false;
            }
            li += 1;
            from = 0;
        }
        false
    }

    /// rayreq #258: los escapes `\u{…}`/`\xNN` tal como se escribieron en el literal que abre en
    /// `(line, col)`. El literal se reemite desde su VALOR, así que sin esto `"\u{a0}"` salía como
    /// un espacio duro literal, indistinguible de un espacio (y `\u{FEFF}`, `\u{2028}`,
    /// `'\u{FFFD}'`, igual): el escape era la documentación de qué carácter hay ahí. Se recoge la
    /// ortografía de CADA carácter del valor, en orden (IDEAS §117: por carácter, `"A\u{41}"`
    /// salía `"\u{41}\u{41}"`); lo que hay dentro de un `${…}` no forma parte del valor y se
    /// salta. Recorre hasta el delimitador de cierre (varias líneas en un template).
    fn source_escapes(&self, line: usize, col: usize) -> Spellings {
        let mut out = Spellings::default();
        let Some((delim, start)) = self.literal_delim(line, col) else { return out };
        let (mut li, mut ci) = (line.wrapping_sub(1), start);
        if !self.has_hex_escape(li, ci, delim == '`') {
            return out; // camino rápido: nada que conservar
        }
        let mut depth = 0usize; // `${` abiertos
        while let Some(l) = self.srclines.get(li) {
            if ci >= l.len() {
                if delim != '`' && depth == 0 {
                    break; // un "…" o '…' no cruza líneas
                }
                if depth == 0 {
                    out.push('\n', None); // el salto de línea literal de un template
                }
                li += 1;
                ci = 0;
                continue;
            }
            let c = l[ci];
            if c == '\\' {
                if l.get(ci + 1) == Some(&'u') && l.get(ci + 2) == Some(&'{') {
                    if let Some(end) = l[ci + 3..].iter().position(|&x| x == '}') {
                        let hex: String = l[ci + 3..ci + 3 + end].iter().collect();
                        if let Some(ch) = u32::from_str_radix(&hex.replace('_', ""), 16).ok().and_then(char::from_u32) {
                            if depth == 0 {
                                out.push(ch, Some(l[ci..ci + 4 + end].iter().collect()));
                            }
                        }
                        ci += 4 + end;
                        continue;
                    }
                }
                if l.get(ci + 1) == Some(&'x') && ci + 3 < l.len() {
                    let hex: String = l[ci + 2..ci + 4].iter().collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        if depth == 0 {
                            out.push(ch, Some(l[ci..ci + 4].iter().collect()));
                        }
                        ci += 4;
                        continue;
                    }
                }
                // Un escape simple produce un carácter con su ortografía por defecto (la del lexer).
                if depth == 0 {
                    let produced = match l.get(ci + 1) {
                        Some('n') => Some('\n'),
                        Some('t') => Some('\t'),
                        Some('r') => Some('\r'),
                        Some('0') => Some('\0'),
                        Some(&other) => Some(other), // `\\`, `\"`, `\``, `\$`, `\'`
                        None => None,
                    };
                    if let Some(p) = produced {
                        out.push(p, None);
                    }
                }
                ci += 2;
                continue;
            }
            if delim != '\'' && c == '$' && l.get(ci + 1) == Some(&'{') {
                depth += 1;
                ci += 2;
                continue;
            }
            if depth > 0 && c == '{' {
                depth += 1;
            } else if depth > 0 && c == '}' {
                depth -= 1;
            } else if depth == 0 && c == delim {
                break;
            } else if depth == 0 {
                out.push(c, None);
            }
            ci += 1;
        }
        out
    }

    /// ¿Emitir una línea en blanco antes del constructo que empieza en `line` (con sus comentarios
    /// previos)? Sí si la línea de fuente **justo encima** del grupo (los comentarios sueltos que van a
    /// volcarse + la propia línea) está en blanco. Colapsa 2+ blancos a uno (se emite a lo sumo uno).
    fn blank_before(&self, line: usize) -> bool {
        let group_start = match self.items.get(self.i) {
            Some(c) if c.line < line => c.line, // el primer comentario suelto de encima
            _ => line,
        };
        group_start > 1 && self.blanks.contains(&(group_start - 1))
    }

    /// Vuelca los comentarios **sueltos** de las líneas anteriores a `line` (los aún no emitidos), cada
    /// uno en su propia línea con la sangría `pad`. Es lo que va **encima** de un constructo. (Un
    /// *trailing* no consumido de un constructo multilínea también cae aquí, en su propia línea → nunca
    /// se pierde.)
    fn flush_before(&mut self, line: usize, pad: &str) -> String {
        let mut s = String::new();
        let mut prev: Option<usize> = None;
        while self.i < self.items.len() && self.items[self.i].line < line {
            let at = self.items[self.i].line;
            // Los blancos DENTRO del grupo se conservan (dos bloques de comentario separados no son
            // uno solo). El blanco de ENCIMA del grupo lo pone el llamador vía `blank_before`.
            if prev.map(|p| self.blank_between(p, at)).unwrap_or(false) {
                s.push('\n');
            }
            s.push_str(pad);
            s.push_str(&self.items[self.i].text);
            s.push('\n');
            prev = Some(at);
            self.i += 1;
        }
        // …y el blanco que separaba el último comentario del constructo: un banner de sección seguido
        // de una línea en blanco es una separación deliberada, no un doc-comment del ítem de abajo.
        if prev.map(|p| self.blank_between(p, line)).unwrap_or(false) {
            s.push('\n');
        }
        s
    }

    /// ¿Hay alguna línea en blanco estrictamente entre `from` y `to`?
    fn blank_between(&self, from: usize, to: usize) -> bool {
        (from + 1..to).any(|l| self.blanks.contains(&l))
    }

    /// Un comentario **trailing** en la línea `line` (código antes en esa línea). Se consume y se
    /// devuelve como `  // …` (dos espacios), para re-pegarlo al final de la línea de código emitida.
    fn trailing_on(&mut self, line: usize) -> String {
        if self.i < self.items.len() && self.items[self.i].line == line && self.items[self.i].trailing {
            let t = format!("  {}", self.items[self.i].text);
            self.i += 1;
            t
        } else {
            String::new()
        }
    }

    /// El comentario **trailing** pendiente si está en una línea de `from..to`: el de fin de línea
    /// de algo que empieza en `from` y cuyo cierre (un `)` en una línea posterior) no consta.
    fn trailing_within(&mut self, from: usize, to: usize) -> String {
        match self.items.get(self.i) {
            Some(c) if c.trailing && (from..to).contains(&c.line) => self.trailing_on(c.line),
            _ => String::new(),
        }
    }

    /// ¿Hay, antes de la línea `to`, algún comentario pendiente en línea propia que NO esté
    /// encima de un eslabón? Lo está si la primera línea con código que le sigue empieza por
    /// `.`; si empieza por otra cosa (un argumento, el `)` de la llamada) el comentario va
    /// dentro de unos paréntesis.
    fn own_line_not_above_a_link(&self, to: usize) -> bool {
        self.items[self.i..].iter().take_while(|c| c.line < to).filter(|c| !c.trailing).any(|c| {
            let next = self.srclines.iter().skip(c.line).map(|l| l.iter().collect::<String>()).find(|l| {
                let t = l.trim_start();
                !t.is_empty() && !t.starts_with("//")
            });
            !next.is_some_and(|l| l.trim_start().starts_with('.'))
        })
    }

    /// Cuántos comentarios de fin de línea pendientes hay en las líneas `from..to`.
    fn trailing_count_within(&self, from: usize, to: usize) -> usize {
        self.items[self.i..].iter().take_while(|c| c.line < to).filter(|c| c.trailing && c.line >= from).count()
    }

    /// ¿Hay algún comentario pendiente en una línea de `from..to`?
    fn pending_within(&self, from: usize, to: usize) -> bool {
        self.items[self.i..].iter().take_while(|c| c.line < to).any(|c| c.line >= from)
    }

    /// La línea en que TERMINA la expresión `e` (por `expr_spans`; su propia línea si no consta).
    fn end_line(&self, e: &Expr) -> usize {
        match self.spans.get(&(e.line, e.col)) {
            // El fin es exclusivo: una expresión que acaba justo al final de su línea sigue en ella.
            Some(&(l, c)) if c > 1 || l == e.line => l,
            Some(&(l, _)) => l.saturating_sub(1).max(e.line),
            None => e.line,
        }
    }

    /// ¿Queda algún comentario **trailing** sin consumir en las líneas `(first, last]`? Es la señal
    /// de que un constructo emitido en una sola línea dejó atrás comentarios que anotaban sus
    /// operandos o elementos línea a línea (M189): hay que repartirlo para re-pegarlos.
    fn has_inner_trailing(&self, first: usize, last: usize) -> bool {
        // Estrictamente interiores: el de la primera línea lo pega la sentencia plana, y el de la
        // última lo pega la sentencia repartida (tras su `;`), así que ninguno de los dos cuenta.
        // M316 (findings #88): en una sentencia multilínea, el de la PRIMERA línea también es interior
        // (`[1, // c` + `2]`): la forma plana ya no lo consume (pega el de la última línea).
        // M324 (ray808 #10): un comentario en LÍNEA PROPIA dentro de la sentencia (`[1, 2,` +
        // `// c` + `3]`) también cuenta — la forma plana lo dejaría atrás (caería tras el `;`); la
        // repartida lo vuelca encima de su elemento.
        self.items[self.i..]
            .iter()
            .take_while(|c| c.line < last)
            .any(|c| if c.trailing { c.line > first || last > first } else { c.line > first })
    }

    /// Vuelca **todos** los comentarios restantes (fin de archivo), cada uno en su línea con sangría `pad`.
    fn flush_rest(&mut self, pad: &str) -> String {
        let mut s = String::new();
        while self.i < self.items.len() {
            s.push_str(pad);
            s.push_str(&self.items[self.i].text);
            s.push('\n');
            self.i += 1;
        }
        s
    }
}

// ---------------------------------------------------------------------------
// Programa (ítems de nivel superior)
// ---------------------------------------------------------------------------

/// Una referencia a un ítem de nivel superior, con su línea de origen, para emitirlos en orden de
/// archivo **y** avanzar el cursor de comentarios monótonamente (por eso se ordena ANTES de emitir).
enum Top<'a> {
    Import(&'a ImportDecl),
    FromImport(&'a FromImport),
    Const(&'a ConstDef),
    Struct(&'a StructDef),
    TypeAlias(&'a TypeAliasDef),
    Enum(&'a EnumDef),
    Trait(&'a TraitDef),
    Impl(&'a ImplBlock),
    Fn(&'a Function),
    Extern(String, bool), // librería + blocking (bloque `extern "lib" [blocking] { … }`)
}

fn format_program(p: &Program, cur: &mut Cur) -> String {
    // 1. Recolectar (línea, ítem) SIN formatear todavía, para ordenarlos por línea.
    let mut tops: Vec<(usize, Top)> = Vec::new();
    for it in &p.imports {
        tops.push((it.line, Top::Import(it)));
    }
    for it in &p.from_imports {
        tops.push((it.line, Top::FromImport(it)));
    }
    for it in &p.consts {
        tops.push((it.line, Top::Const(it)));
    }
    for it in &p.structs {
        tops.push((it.line, Top::Struct(it)));
    }
    for it in &p.type_aliases {
        tops.push((it.line, Top::TypeAlias(it)));
    }
    for it in &p.enums {
        tops.push((it.line, Top::Enum(it)));
    }
    for it in &p.traits {
        tops.push((it.line, Top::Trait(it)));
    }
    for it in &p.impls {
        tops.push((it.line, Top::Impl(it)));
    }
    for it in &p.functions {
        tops.push((it.line, Top::Fn(it)));
    }
    // M41: los `extern "lib" { … }` se reagrupan por (librería, blocking) en orden de primera
    // aparición (un bloque `blocking` no se fusiona con uno normal de la misma librería).
    for (lib, blocking, line) in extern_libs_in_order(&p.externs) {
        tops.push((line, Top::Extern(lib, blocking)));
    }
    tops.sort_by_key(|(line, _)| *line);

    // 2. Emitir en orden de fuente, volcando los comentarios de encima de cada ítem (y el trailing si el
    //    ítem cabe en una línea). El cursor avanza monótonamente porque recorremos por línea creciente.
    let is_import = |t: &Top| matches!(t, Top::Import(_) | Top::FromImport(_));
    let mut out = String::new();
    for (idx, (line, top)) in tops.iter().enumerate() {
        let comments = cur.flush_before(*line, "");
        if idx > 0 {
            // Línea en blanco entre ítems de nivel superior, EXCEPTO entre dos imports consecutivos
            // (se agrupan sin separación, como gofmt/rustfmt).
            let between_imports = is_import(&tops[idx - 1].1) && is_import(top);
            if !between_imports {
                out.push('\n');
            }
        }
        out.push_str(&comments);
        // El trailing de la PRIMERA línea del ítem se consume ANTES de emitirlo: si no, un ítem
        // multilínea (una `fn`) lo deja para el `flush_before` de la primera sentencia de su cuerpo,
        // que lo baja al interior del bloque en línea propia. Además de leerse mal, eso MUEVE la
        // línea del comentario — y hay marcas que dependen de su línea, como el `// es-ok` de la
        // política de nombres, que exime la línea en la que está.
        // M323 (ray808 #10): una `const` se exceptúa — el trailing de su primera línea puede ser el
        // de un elemento de su valor repartido (`= [0, 10, // c`), y lo consume `fmt_const`; lo que
        // deje (const plana, o un comentario tras el `[` de apertura) se recoge después.
        let is_const = matches!(top, Top::Const(_));
        let trail = if is_const { String::new() } else { cur.trailing_on(*line) };
        let text = match top {
            Top::Import(it) => fmt_import(it),
            Top::FromImport(it) => fmt_from_import(it),
            Top::Const(it) => fmt_const(cur, it),
            Top::Struct(it) => fmt_struct(cur, it),
            Top::TypeAlias(it) => format!(
                "{}type {}{} = {};",
                if it.is_pub { "pub " } else { "" },
                it.name,
                fmt_generics(&it.type_params, &[], &Vec::new()),
                fmt_type(&it.target)
            ),
            Top::Enum(it) => fmt_enum(cur, it),
            Top::Trait(it) => fmt_trait(cur, it),
            Top::Impl(it) => fmt_impl(cur, it),
            Top::Fn(it) => fmt_function(cur, it),
            Top::Extern(lib, blocking) => fmt_extern_block(lib, *blocking, &p.externs),
        };
        let trail = if is_const {
            // Plana: el de su única línea; repartida: el que quedara en la primera línea, o el de
            // la última (tras el `;`, como una sentencia).
            let t = cur.trailing_on(*line);
            if t.is_empty() && let Top::Const(it) = top { cur.trailing_on(last_line_of(&it.value)) } else { t }
        } else {
            trail
        };
        // Va siempre en la PRIMERA línea de lo emitido (también cuando el ítem se ENVUELVE, M104):
        // así al re-formatear sigue siendo el trailing de `it.line` y el formateador es idempotente
        // (al final de una lista repartida no lo sería).
        match text.split_once('\n') {
            Some((head, rest)) if !trail.is_empty() => {
                out.push_str(head);
                out.push_str(&trail);
                out.push('\n');
                out.push_str(rest);
            }
            _ => {
                out.push_str(&text);
                out.push_str(&trail);
            }
        }
        out.push('\n');
    }
    // 3. Comentarios sueltos al final del archivo (tras el último ítem).
    if tops.is_empty() {
        out.push_str(&cur.flush_rest(""));
    } else {
        let tail = cur.flush_rest("");
        if !tail.is_empty() {
            out.push('\n');
            out.push_str(&tail);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Imports / const
// ---------------------------------------------------------------------------

fn fmt_import(it: &ImportDecl) -> String {
    match &it.alias {
        Some(a) => format!("import {} as {};", it.module, a),
        None => format!("import {};", it.module),
    }
}

/// `from M import a, b, c;` en UNA línea si cabe en [`MAX_WIDTH`]; si no, **un nombre por línea**
/// (M104). Envolver es todo-o-nada, nunca relleno hasta el margen: así añadir o quitar un nombre es
/// una línea del diff. La lista envuelta NO lleva coma final —sin llaves que cierren, el `;` quedaría
/// colgando en su propia línea— aunque el parser sí la tolera para quien la escriba a mano.
fn fmt_from_import(it: &FromImport) -> String {
    let names: Vec<String> = it.names.iter().map(|n| {
        let opaque = if n.opaque { "opaque " } else { "" };
        match &n.alias {
            Some(a) => format!("{opaque}{} as {}", n.name, a),
            None => format!("{opaque}{}", n.name),
        }
    }).collect();
    let pref = if it.is_pub { "pub " } else { "" };
    let one_line = format!("{}from {} import {};", pref, it.module, names.join(", "));
    // Se mide la línea RENDERIDA completa (`pub`, módulo, alias y `;`), no el nº de nombres: lo que
    // molesta es el ancho. Con un solo nombre no hay nada que repartir, así que nunca se envuelve.
    if names.len() < 2 || one_line.chars().count() <= MAX_WIDTH {
        return one_line;
    }
    let mut s = format!("{}from {} import\n", pref, it.module);
    for (i, n) in names.iter().enumerate() {
        let sep = if i + 1 == names.len() { ";" } else { "," };
        s.push_str(&format!("{}{}{}", INDENT, n, sep));
        if i + 1 < names.len() {
            s.push('\n');
        }
    }
    s
}

fn fmt_const(cur: &mut Cur, it: &ConstDef) -> String {
    let pref = if it.is_pub { "pub " } else { "" };
    // M309 (findings #43): como una sentencia — si no cabe en el ancho, el arreglo se reparte
    // (un `const VOICES: [string] = [… 16 strings …]` quedaba en 122 columnas). M323 (ray808
    // #10): con su rango de líneas, como una sentencia, para que un comentario trailing interior
    // (`[0, 10, // c` + `25]`) fuerce el reparto y vuelva a su elemento en vez de caer tras el `;`.
    let last = last_line_of(&it.value).max(it.line);
    retry_wrapped(cur, 0, Some((it.line, last)), |c| format!("{}const {}: {} = {};", pref, it.name, fmt_type(&it.ty), fmt_value(c, &it.value, 0)))
}

/// Los pares (librería, blocking) de los bloques `extern` en orden de primera aparición, con la
/// línea de esa primera firma (para ordenar el bloque entre los ítems de nivel superior). (M41)
fn extern_libs_in_order(externs: &[ExternFn]) -> Vec<(String, bool, usize)> {
    let mut seen: Vec<(String, bool, usize)> = Vec::new();
    for e in externs {
        let key = extern_key(e);
        if !seen.iter().any(|(l, b, _)| *l == key && *b == e.blocking) {
            seen.push((key, e.blocking, e.line));
        }
    }
    seen
}

/// La identidad de un bloque `extern` (M417): el nombre general más sus nombres por plataforma,
/// tal como se escriben tras `extern`: `"z" windows "zlib1"`.
fn extern_key(e: &ExternFn) -> String {
    let mut k = format!("{:?}", e.lib);
    for (os, name) in &e.libs {
        k.push_str(&format!(" {} {:?}", os, name));
    }
    k
}

/// Formatea un bloque `extern "lib" [os "lib"…] [blocking] { fn …; … }` con todas las firmas de
/// esa librería y esa marca. (M41; `lib` es la clave de `extern_key`)
fn fmt_extern_block(lib: &str, blocking: bool, externs: &[ExternFn]) -> String {
    let mut s = format!("extern {}{} {{\n", lib, if blocking { " blocking" } else { "" });
    for e in externs.iter().filter(|e| extern_key(e) == lib && e.blocking == blocking) {
        s.push_str(&format!(
            "{}fn {}({}){};\n",
            INDENT, e.name, fmt_params(&e.params), fmt_return(&e.return_type)
        ));
    }
    s.push('}');
    s
}

// ---------------------------------------------------------------------------
// Tipos, genéricos, anotaciones
// ---------------------------------------------------------------------------

/// Renderiza un tipo en sintaxis de fuente. Casi todo coincide con el `Display` de `Type`, salvo un
/// caso: un tipo **función que retorna unit** — su `Display` es `fn(...) -> unit`, pero `unit` **no es
/// escribible** en raylang (el retorno unit se OMITE, como en las firmas). Por eso se recorre a mano:
/// en un `Type::Fn` el retorno se emite con `fmt_return` (que omite `-> unit`), y se recursa en los
/// contenedores (`[T]`, `(T,…)`, `Map`/`Channel`/`Task`, args genéricos) para arreglar tipos función
/// **anidados** (p. ej. `[fn(Ctx, Res)]`). Los tipos hoja delegan en su `Display`.
fn fmt_type(t: &Type) -> String {
    match t {
        Type::Fn(params, ret) => {
            let ps: Vec<String> = params.iter().map(fmt_type).collect();
            format!("fn({}){}", ps.join(", "), fmt_return(ret))
        }
        Type::Array(elem) => format!("[{}]", fmt_type(elem)),
        Type::Tuple(ts) => format!("({})", ts.iter().map(fmt_type).collect::<Vec<_>>().join(", ")),
        Type::Map(k, v) => format!("Map<{}, {}>", fmt_type(k), fmt_type(v)),
        Type::Channel(inner) => format!("Channel<{}>", fmt_type(inner)),
        Type::Task(inner) => format!("Task<{}>", fmt_type(inner)),
        Type::Struct(name, args) | Type::Enum(name, args) if !args.is_empty() => {
            format!("{}<{}>", name, args.iter().map(fmt_type).collect::<Vec<_>>().join(", "))
        }
        // Hojas (primitivos, Var, Self, Dyn, struct/enum sin args): su Display ya es sintaxis válida.
        _ => t.to_string(),
    }
}

/// `<T, U>` o `<T: A + B, U>` a partir de los parámetros de tipo y sus bounds.
fn fmt_generics(type_params: &[String], bounds: &[(String, String)], bound_args: &BoundArgs) -> String {
    if type_params.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = type_params.iter().map(|tp| {
        let bs = bound_texts(tp, bounds, bound_args, &fmt_type);
        if bs.is_empty() {
            tp.clone()
        } else {
            format!("{}: {}", tp, bs.join(" + "))
        }
    }).collect();
    format!("<{}>", parts.join(", "))
}

fn fmt_annotations(anns: &[Annotation]) -> String {
    let mut s = String::new();
    for a in anns {
        if a.args.is_empty() {
            s.push_str(&format!("@{}\n", a.name));
        } else {
            s.push_str(&format!("@{}({})\n", a.name, a.args.join(", ")));
        }
    }
    s
}

/// La lista de parámetros de una firma, repartida si la **cabecera entera** no cabe en [`MAX_WIDTH`]
/// (M106): `prefix` es lo que va antes del `(` (`fn handler` + genéricos, ya con su sangría) y `suffix`
/// lo que va después del `)` (`-> T {`). Un parámetro por línea a `base + 1`, con el `)` en línea
/// propia a `base` — el mismo criterio que las demás listas delimitadas. Sin coma final: el parser no
/// la admite en parámetros, y así la forma es idéntica a la de los argumentos.
fn fmt_params_at(params: &[Param], base: usize, prefix: &str, suffix: &str) -> String {
    let flat = format!("{}({}){}", prefix, fmt_params(params), suffix);
    // M201: se mide la LÍNEA que saldrá — con la sangría de `base` y el ` {` (o `;`) que el emisor
    // añade después —, no solo la cabecera pelada: una firma de 99 columnas salía a 101.
    let width = INDENT.chars().count() * base + flat.chars().count() + 2;
    if params.len() < 2 || width <= MAX_WIDTH {
        return flat;
    }
    let inner = INDENT.repeat(base + 1);
    let mut s = format!("{}(\n", prefix);
    for (i, p) in params.iter().enumerate() {
        s.push_str(&inner);
        s.push_str(&fmt_param(p));
        if i + 1 < params.len() {
            s.push(',');
        }
        s.push('\n');
    }
    s.push_str(&INDENT.repeat(base));
    s.push(')');
    s.push_str(suffix);
    s
}

/// M345 (rayauth R26): la lista de parámetros cuando hay COMENTARIOS dentro de ella (entre la línea
/// de la cabecera y la del `{`/`;` que la cierra, en `(head_line, end_line]`). Antes el reflujo a una
/// línea no tenía dónde dejarlos y caían como primera línea del cuerpo, lejos del parámetro que
/// documentaban. Se emite un parámetro por línea, cada comentario suelto encima del suyo (con la
/// sangría de la lista) y el trailing de un parámetro pegado a su línea. `None` si no hay comentarios
/// dentro: entonces decide `fmt_params_at` como siempre.
fn fmt_params_commented(cur: &mut Cur, params: &[Param], base: usize, prefix: &str, suffix: &str, head_line: usize, end_line: usize) -> Option<String> {
    let first = params.first()?;
    let last_param_line = params.last().map(|p| p.line).unwrap_or(head_line);
    // Comentarios aún no emitidos que caen dentro de la lista: tras la cabecera y antes del cierre
    // (o en la línea del último parámetro, como trailing).
    let inside = cur.items[cur.i..].iter().any(|c| {
        c.line > head_line && (c.line < end_line || (c.line == last_param_line && c.trailing && c.line > first.line.min(head_line)))
    });
    if !inside {
        return None;
    }
    let inner = INDENT.repeat(base + 1);
    let mut s = format!("{}(\n", prefix);
    for (i, p) in params.iter().enumerate() {
        s.push_str(&cur.flush_before(p.line, &inner));
        s.push_str(&inner);
        s.push_str(&fmt_param(p));
        if i + 1 < params.len() {
            s.push(',');
        }
        s.push_str(&cur.trailing_on(p.line));
        s.push('\n');
    }
    // Comentarios entre el último parámetro y el `)`: se quedan dentro de la lista.
    s.push_str(&cur.flush_before(end_line, &inner));
    s.push_str(&INDENT.repeat(base));
    s.push(')');
    s.push_str(suffix);
    Some(s)
}

/// Un parámetro: `nombre: tipo`, o `self` pelado si es el receptor de un método.
fn fmt_param(p: &Param) -> String {
    if p.name == "self" && matches!(p.ty, Type::SelfType) {
        "self".to_string()
    } else {
        format!("{}: {}", p.name, fmt_type(&p.ty))
    }
}

fn fmt_params(params: &[Param]) -> String {
    // El receptor `self` de un método se imprime sin tipo (lo resuelve `fmt_param`).
    params.iter().map(fmt_param).collect::<Vec<_>>().join(", ")
}

/// `-> T` salvo que el retorno sea unit (se omite, canónico).
fn fmt_return(ret: &Type) -> String {
    if matches!(ret, Type::Unit) {
        String::new()
    } else {
        format!(" -> {}", fmt_type(ret))
    }
}

// ---------------------------------------------------------------------------
// struct / enum / trait / impl / función
// ---------------------------------------------------------------------------

fn fmt_struct(cur: &mut Cur, it: &StructDef) -> String {
    // Los comentarios se acotan a su campo con `field_lines` (igual que las variantes de un enum). Sin
    // eso, el trailing de un campo lo volcaba el contexto TRAS el `}`, donde se lee como el
    // doc-comment del ítem siguiente. Un struct sintético (sin `field_lines`) no tiene comentarios.
    let mut s = fmt_annotations(&it.annotations);
    let pref = if it.is_pub { "pub " } else { "" };
    let gens = fmt_generics(&it.type_params, &it.bounds, &it.bound_args);
    if it.fields.is_empty() {
        s.push_str(&format!("{}struct {}{} {{ }}", pref, it.name, gens));
        return s;
    }
    s.push_str(&format!("{}struct {}{} {{\n", pref, it.name, gens));
    for (i, (n, ty)) in it.fields.iter().enumerate() {
        let at = it.field_lines.get(i).copied();
        if let Some(at) = at {
            s.push_str(&cur.flush_before(at, INDENT)); // comentarios encima del campo
        }
        s.push_str(&format!("{}{}: {},", INDENT, n, fmt_type(ty)));
        if let Some(at) = at {
            s.push_str(&cur.trailing_on(at)); // comentario al final de la línea del campo
        }
        s.push('\n');
    }
    s.push('}');
    s
}

fn fmt_enum(cur: &mut Cur, it: &EnumDef) -> String {
    let mut s = fmt_annotations(&it.annotations);
    let pref = if it.is_pub { "pub " } else { "" };
    let gens = fmt_generics(&it.type_params, &it.bounds, &it.bound_args);
    if it.variants.is_empty() {
        s.push_str(&format!("{}enum {}{} {{ }}", pref, it.name, gens));
        return s;
    }
    s.push_str(&format!("{}enum {}{} {{\n", pref, it.name, gens));
    for v in &it.variants {
        s.push_str(&cur.flush_before(v.line, INDENT)); // comentarios encima de la variante
        if v.payload.is_empty() {
            s.push_str(&format!("{}{},", INDENT, v.name));
        } else {
            let tys: Vec<String> = v.payload.iter().map(fmt_type).collect();
            s.push_str(&format!("{}{}({}),", INDENT, v.name, tys.join(", ")));
        }
        s.push_str(&cur.trailing_on(v.line)); // comentario al final de la línea de la variante
        s.push('\n');
    }
    s.push('}');
    s
}

fn fmt_trait(cur: &mut Cur, it: &TraitDef) -> String {
    let pref = if it.is_pub { "pub " } else { "" };
    let mut gens = fmt_generics(&it.type_params, &[], &Vec::new());
    if !it.supertraits.is_empty() {
        gens.push_str(": ");
        gens.push_str(&it.supertraits.join(" + "));
    }
    if it.methods.is_empty() {
        return format!("{}trait {}{} {{ }}", pref, it.name, gens);
    }
    let mut s = format!("{}trait {}{} {{\n", pref, it.name, gens);
    for m in &it.methods {
        s.push_str(&cur.flush_before(m.line, INDENT)); // comentarios encima de la firma
        s.push_str(INDENT);
        let sig = fmt_method_sig(cur, m);
        s.push_str(&sig);
        if !sig.contains('\n') {
            s.push_str(&cur.trailing_on(m.line));
        }
        s.push('\n');
    }
    s.push('}');
    s
}

fn fmt_method_sig(cur: &mut Cur, m: &MethodSig) -> String {
    // M40.2c: métodos genéricos — renderizar los parámetros de tipo propios (`fn map<U>`).
    let gens = fmt_generics(&m.type_params, &m.bounds, &m.bound_args);
    // La firma vive dentro del `trait`/`impl` → base 1: la sangría de la cabecera la antepone el
    // emisor del bloque, pero los parámetros repartidos y su `)` sí la llevan.
    let prefix = format!("fn {}{}", m.name, gens);
    let suffix = fmt_return(&m.return_type);
    let end_line = m.default_body.as_ref().map(|b| b.line).unwrap_or(m.line);
    let head = fmt_params_commented(cur, &m.params, 1, &prefix, &suffix, m.line, end_line)
        .unwrap_or_else(|| fmt_params_at(&m.params, 1, &prefix, &suffix));
    match &m.default_body {
        Some(body) => {
            cur.expand_block = head.contains('\n');
            format!("{} {}", head, fmt_block(cur, body, 1))
        }
        None => format!("{};", head),
    }
}

fn fmt_impl(cur: &mut Cur, it: &ImplBlock) -> String {
    let gens = fmt_generics(&it.type_params, &it.bounds, &it.bound_args);
    let trait_args = if it.trait_args.is_empty() {
        String::new()
    } else {
        let a: Vec<String> = it.trait_args.iter().map(fmt_type).collect();
        format!("<{}>", a.join(", "))
    };
    let head = format!("impl{} {}{} for {}", gens, it.trait_name, trait_args, fmt_type(&it.target));
    if it.methods.is_empty() {
        return format!("{} {{ }}", head);
    }
    let mut s = format!("{} {{\n", head);
    for (i, m) in it.methods.iter().enumerate() {
        let comments = cur.flush_before(m.line, INDENT); // comentarios encima del método (1 nivel)
        if i > 0 {
            s.push('\n');
        }
        s.push_str(&comments);
        s.push_str(&indent_lines(&fmt_function(cur, m), 1));
        s.push('\n');
    }
    s.push('}');
    s
}

fn fmt_function(cur: &mut Cur, f: &Function) -> String {
    let mut s = fmt_annotations(&f.annotations);
    let pref = if f.is_pub { "pub " } else { "" };
    let gens = fmt_generics(&f.type_params, &f.bounds, &f.bound_args);
    let prefix = format!("{}fn {}{}", pref, f.name, gens);
    let suffix = fmt_return(&f.return_type);
    let head = fmt_params_commented(cur, &f.params, 0, &prefix, &suffix, f.line, f.body.line)
        .unwrap_or_else(|| fmt_params_at(&f.params, 0, &prefix, &suffix));
    cur.expand_block = head.contains('\n'); // firma repartida → cuerpo expandido
    s.push_str(&format!("{} {}", head, fmt_block(cur, &f.body, 0)));
    s
}

// ---------------------------------------------------------------------------
// Bloques y sentencias
// ---------------------------------------------------------------------------

/// Formatea un bloque. `base` es el nivel de indentación de la línea que abre el `{`; el contenido
/// va a `base + 1`, y el `}` de cierre vuelve a `base`. Vuelca los comentarios que van **encima** de
/// cada sentencia (con la sangría del cuerpo) y re-pega los *trailing* de sentencias de una línea.
fn fmt_block(cur: &mut Cur, b: &Block, base: usize) -> String {
    let expand = std::mem::take(&mut cur.expand_block); // solo afecta a ESTE bloque, no a los de dentro
    let inline = std::mem::take(&mut cur.inline_block); // M298: rama de un `if` compacto
    // Un bloque ABRE líneas nuevas: lo que va dentro ya no comparte la línea de la sentencia que lo
    // contiene, así que el "repártete sí o sí" del padre no le aplica. Sin esto, el primer
    // `Option.Some(x)` de un `if … { … } else if … { … }` de una línea se repartía —y en la siguiente
    // pasada el segundo, y así: el formateador no convergía.
    cur.force = false;
    let inner = INDENT.repeat(base + 1);
    if b.statements.is_empty() && b.tail.is_none() {
        // Bloque vacío. Si es MULTILÍNEA y encierra comentarios (línea < `}`), se preservan; si no, `{ }`.
        if b.end_line > b.line {
            let tail_comments = cur.flush_before(b.end_line, &inner);
            if !tail_comments.is_empty() {
                return format!("{{\n{}{}}}", tail_comments, INDENT.repeat(base));
            }
        }
        return "{ }".to_string();
    }
    // Preserva un bloque **inline**: un cuerpo de solo un tail (sin sentencias) que en la FUENTE cabía
    // ENTERO en una línea (`{`, tail y `}` en `b.line`) y no es una forma con bloque se mantiene inline
    // (`{ expr }`). raylang tiene muchas funciones de una línea (`fn square(n) { n * n }`); expandirlas
    // todas sería anti-idiomático. Al ser de una sola línea, no hay comentarios dentro.
    if !expand
        && b.statements.is_empty()
        && let Some(tail) = &b.tail
        && ((tail.line == b.line && b.end_line == b.line)
            || (inline && !cur.has_comments_in(b.line, b.end_line)))
        && !is_block_form(tail)
    {
        // El tail puede REPARTIRSE (M106: un literal o una llamada larga). Si sale multilínea, el
        // bloque no puede quedarse inline: al re-formatear ya no cabría en una línea de la fuente y
        // se expandiría — es decir, no sería idempotente. Se descarta y se sigue por la vía expandida
        // (restaurando el cursor: renderizar consume comentarios).
        let save = cur.i;
        let inline = fmt_value(cur, tail, base);
        if !inline.contains('\n') {
            return format!("{{ {} }}", inline);
        }
        cur.i = save;
    }
    let mut s = String::from("{\n");
    for (idx, st) in b.statements.iter().enumerate() {
        // Preserva una línea en blanco entre sentencias (agrupación visual), salvo antes de la primera.
        // M345: solo si la sentencia empieza en OTRA línea que la anterior — en un cuerpo de una sola
        // línea (`{ a(); b(); 0 }`) el blanco de encima del `fn` no separa sus sentencias.
        if idx > 0 && st.line > b.statements[idx - 1].line && cur.blank_before(st.line) {
            s.push('\n');
        }
        s.push_str(&cur.flush_before(st.line, &inner));
        let text = fmt_stmt(cur, st, base + 1);
        s.push_str(&inner);
        s.push_str(&text);
        // Una forma con bloque (if/while/match/bloque) como sentencia-expresión normalmente NO lleva `;`.
        // PERO si es la ÚLTIMA sentencia y el bloque no tiene tail, omitir el `;` la promovería, al
        // re-parsear, a **tail** del bloque (un block-form final sin `;` es el tail) — cambiando el valor
        // del bloque de `unit` al del block-form. Ahí el `;` es semánticamente necesario: se preserva.
        if idx + 1 == b.statements.len()
            && b.tail.is_none()
            && matches!(&st.kind, StmtKind::Expr(e) if is_block_form(e))
        {
            s.push(';');
        }
        // El trailing de la línea en que TERMINA la sentencia: la propia si es de una línea; si se
        // repartió (M189), la última de la fuente — el comentario del último operando/elemento queda
        // tras el `;`, y un `}  // fin` se queda en su `}`.
        // M316 (findings #88): si la fuente ocupaba varias líneas y el resultado es UNA, el trailing
        // de la sentencia sigue siendo el de su ÚLTIMA línea — el de la primera anotaba un elemento
        // interior (`[1, // c` + `2]`) y pegarlo tras el `;` lo cambiaba de sitio; queda para que
        // `retry_wrapped` reparta la lista y lo devuelva a su elemento.
        let last = stmt_last_line(cur, st);
        let end = if text.contains('\n') || last > st.line { last } else { st.line };
        s.push_str(&cur.trailing_on(end));
        s.push('\n');
    }
    if let Some(tail) = &b.tail {
        if let Some(prev) = b.statements.last()
            && tail.line > prev.line
            && cur.blank_before(tail.line)
        {
            s.push('\n');
        }
        s.push_str(&cur.flush_before(tail.line, &inner));
        // El tail no pasa por `fmt_stmt`, así que su reintento va aquí (es el único otro punto de
        // entrada de una expresión a nivel de línea).
        let last = cur.end_line(tail);
        let text = retry_wrapped(cur, base + 1, Some((tail.line, last)), |c| {
            c.mark_statement_leaf(tail); // M345 (R21): el tail también se parsea en posición de sentencia
            fmt_value(c, tail, base + 1)
        });
        s.push_str(&inner);
        s.push_str(&text);
        let end = if text.contains('\n') || last > tail.line { last } else { tail.line };
        s.push_str(&cur.trailing_on(end));
        s.push('\n');
    }
    // Comentarios que quedan DENTRO del bloque, tras la última sentencia/tail y antes del `}` (línea <
    // `end_line`). Antes se reubicaban tras el `}` (el AST no tenía la posición de cierre); ahora se
    // acotan al bloque. Se respeta también un blanco de separación previo.
    let blank_tail = cur.blank_before(b.end_line);
    let tail_comments = cur.flush_before(b.end_line, &inner);
    if !tail_comments.is_empty() {
        if blank_tail {
            s.push('\n');
        }
        s.push_str(&tail_comments);
    }
    s.push_str(&INDENT.repeat(base));
    s.push('}');
    s
}

fn fmt_stmt(cur: &mut Cur, st: &Stmt, indent: usize) -> String {
    // La sentencia vive en `indent`: cualquier forma con bloque anidada en una sub-expresión no-valor
    // (p. ej. `print(match …)`) debe indentarse relativa a aquí. `fmt_value` refina el valor por caso.
    let saved = cur.base;
    cur.base = indent;
    let last = stmt_last_line(cur, st);
    let r = retry_wrapped(cur, indent, Some((st.line, last)), |c| fmt_stmt_inner(c, st, indent));
    cur.base = saved;
    r
}

/// La última línea de fuente que ocupa la sentencia (para `has_inner_trailing`, M189).
fn stmt_last_line(cur: &Cur, st: &Stmt) -> usize {
    match &st.kind {
        StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } | StmtKind::Assign { value, .. } => {
            cur.end_line(value)
        }
        StmtKind::Return { value: Some(e) } | StmtKind::Expr(e) => cur.end_line(e),
        StmtKind::Return { value: None } | StmtKind::Break { .. } | StmtKind::Continue { .. } => st.line,
        StmtKind::For { body, .. } => body.end_line,
    }
}

/// Emite `render` y, si alguna línea del resultado **no cabe** en [`MAX_WIDTH`], lo reemite con el
/// envuelto de cadenas activo (M105). El cursor de comentarios se restaura entre pasadas: renderizar
/// los CONSUME, y sin restaurarlo la segunda pasada los perdería.
fn retry_wrapped(
    cur: &mut Cur,
    indent: usize,
    span: Option<(usize, usize)>,
    render: impl Fn(&mut Cur) -> String,
) -> String {
    // El envuelto se decide POR SENTENCIA, con su propio par de pasadas: una sentencia anidada (el
    // cuerpo de una closure que es argumento, p. ej.) empieza plana y se mide sola. Si `wrap`/`force`
    // heredaran los del padre, la sentencia interior se repartiría sin necesidad — y al re-formatear
    // volvería a medirse ya repartida, oscilando (no idempotente).
    let (saved_wrap, saved_force) = (cur.wrap, cur.force);
    let restore = |c: &mut Cur| {
        c.wrap = saved_wrap;
        c.force = saved_force;
    };
    let save = cur.i;
    cur.wrap = false;
    cur.force = false;
    let first = render(cur);
    // M189: aunque quepa, si la forma plana dejó atrás comentarios trailing de sus líneas interiores
    // (anotaban operandos/elementos uno a uno), se reparte para re-pegarlos… siempre que el reparto
    // de verdad los recoja; si no, se prefiere la plana (los comentarios caen aparte, como antes).
    let inner_comments = span.map(|(f, l)| cur.has_inner_trailing(f, l)).unwrap_or(false);
    if fits_width(&first, indent) && !inner_comments {
        restore(cur);
        return first;
    }
    let after_flat = cur.i;
    cur.i = save;
    cur.wrap = true;
    cur.force = true;
    let wrapped = render(cur);
    if let Some((f, l)) = span
        && inner_comments
        && fits_width(&first, indent)
        && cur.has_inner_trailing(f, l)
    {
        // El reparto tampoco los alcanzó: no vale la pena cambiar la forma.
        cur.i = after_flat;
        restore(cur);
        return first;
    }
    restore(cur);
    wrapped
}

/// ¿Cabe el texto emitido? La primera línea lleva la sangría de la sentencia (el bloque la antepone);
/// las siguientes ya la traen incorporada.
fn fits_width(text: &str, indent: usize) -> bool {
    let pad = INDENT.chars().count() * indent;
    text.split('\n').enumerate().all(|(i, l)| {
        let w = if i == 0 { pad + l.chars().count() } else { l.chars().count() };
        w <= MAX_WIDTH
    })
}

fn fmt_stmt_inner(cur: &mut Cur, st: &Stmt, indent: usize) -> String {
    match &st.kind {
        StmtKind::Let { name, ty, value, mutable } => {
            let kw = if *mutable { "var" } else { "let" };
            let anno = match ty {
                Some(t) => format!(": {}", fmt_type(t)),
                None => String::new(),
            };
            format!("{} {}{} = {};", kw, name, anno, fmt_value(cur, value, indent))
        }
        StmtKind::LetTuple { names, value, mutable } => {
            let kw = if *mutable { "var" } else { "let" };
            let ns: Vec<String> = names.iter().map(|n| n.clone().unwrap_or_else(|| "_".to_string())).collect();
            format!("{} ({}) = {};", kw, ns.join(", "), fmt_value(cur, value, indent))
        }
        StmtKind::For { pat, iter, body, label } => {
            let p = match pat {
                ForPat::Single(n) => n.clone(),
                ForPat::Tuple(names) => {
                    let ns: Vec<String> = names.iter().map(|n| n.clone().unwrap_or_else(|| "_".to_string())).collect();
                    format!("({})", ns.join(", "))
                }
            };
            let render = |cur: &mut Cur| match iter {
                ForIter::Range { start, end } => format!("{}..{}", fmt_expr(cur, start, 0), fmt_expr(cur, end, 0)),
                ForIter::In(e) => fmt_expr(cur, e, 0),
                ForIter::Iter { expr, .. } => fmt_expr(cur, expr, 0),
            };
            let head = format!("{}for {} in ", label_prefix(label), p);
            // raynative #520: en la pasada de envuelto la cabecera se MIDE sola (como la condición
            // de un `if`/`while`, `fmt_cond`): si cabe, se queda plana. Quien no cabía era una línea
            // del cuerpo, y partir `drain(app)` no la arreglaba.
            let it = if cur.wrap {
                let save = cur.i;
                cur.force = false;
                let flat = render(cur);
                let width = INDENT.chars().count() * indent + head.chars().count() + flat.chars().count() + " {".len();
                if flat.contains('\n') || width <= MAX_WIDTH {
                    flat
                } else {
                    cur.i = save;
                    cur.force = true;
                    let split = render(cur);
                    cur.force = false;
                    split
                }
            } else {
                render(cur)
            };
            format!("{}{} {}", head, it, fmt_block(cur, body, indent))
        }
        StmtKind::Assign { target, value } => {
            format!("{} = {};", fmt_expr(cur, target, 0), fmt_value(cur, value, indent))
        }
        StmtKind::Return { value } => match value {
            Some(e) => format!("return {};", fmt_value(cur, e, indent)),
            None => "return;".to_string(),
        },
        StmtKind::Break { label } => format!("break{};", label_suffix(label)),
        StmtKind::Continue { label } => format!("continue{};", label_suffix(label)),
        StmtKind::Expr(e) => {
            // Las formas con bloque (if/while/match/bloque) como sentencia no llevan `;`.
            if is_block_form(e) {
                fmt_expr_indented(cur, e, indent)
            } else {
                // Deja la indentación del contexto en `cur.base` para las formas con bloque anidadas en
                // la expresión (una función anónima con cuerpo `spawn(fn() { … })`, o un `match` dentro
                // de un argumento), igual que `fmt_value`.
                let saved = cur.base;
                cur.base = indent;
                cur.mark_statement_leaf(e);
                let s = format!("{};", fmt_expr(cur, e, 0));
                cur.base = saved;
                s
            }
        }
    }
}

/// M220: `return [e]` en posición de expresión — el parser lo dejó como bloque `{ return e; }` y
/// anotó el sitio; se reemite como `return e` (no como bloque). M300: ídem `break`/`continue`.
fn fmt_return_expr(cur: &mut Cur, e: &Expr) -> Option<String> {
    let ExprKind::Block(b) = &e.kind else { return None };
    if !cur.return_exprs.contains(&(e.line, e.col)) || b.statements.len() != 1 || b.tail.is_some() {
        return None;
    }
    Some(match &b.statements[0].kind {
        StmtKind::Return { value: Some(v) } => format!("return {}", fmt_expr(cur, v, 0)),
        StmtKind::Return { value: None } => "return".to_string(),
        // M300: el mismo azúcar para `break`/`continue` en posición de expresión.
        StmtKind::Break { label } => format!("break{}", label_suffix(label)),
        StmtKind::Continue { label } => format!("continue{}", label_suffix(label)),
        _ => return None,
    })
}

/// M308: `outer: ` delante de un bucle etiquetado; nada sin etiqueta.
fn label_prefix(label: &Option<String>) -> String {
    label.as_ref().map(|l| format!("{l}: ")).unwrap_or_default()
}

/// M308: ` outer` tras `break`/`continue` etiquetados.
fn label_suffix(label: &Option<String>) -> String {
    label.as_ref().map(|l| format!(" {l}")).unwrap_or_default()
}

fn is_block_form(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::If { .. } | ExprKind::While { .. } | ExprKind::Match { .. } | ExprKind::Block(_))
}

/// La hoja más a la izquierda de `e` siguiendo lo que el parser lee como CONTINUACIÓN de un operando
/// (operando izquierdo de una binaria, callee, objeto de campo/índice, operando de `as`/`?`). Si esa
/// hoja es una forma con bloque y no es `e` entero, en posición de sentencia necesita paréntesis (M345).
fn leftmost_leaf(e: &Expr) -> &Expr {
    match &e.kind {
        ExprKind::Binary { left, .. } => leftmost_leaf(left),
        ExprKind::Call { callee, .. } => leftmost_leaf(callee),
        ExprKind::Field { object, .. } => leftmost_leaf(object),
        ExprKind::Index { array, .. } => leftmost_leaf(array),
        ExprKind::Cast { expr, .. } | ExprKind::Try(expr) => leftmost_leaf(expr),
        _ => e,
    }
}

impl Cur {
    /// Anota la forma con bloque que arranca la sentencia/tail `e` (si la hay y no es `e` entero) para
    /// que `fmt_expr` la emita entre paréntesis (M345, rayauth R21).
    fn mark_statement_leaf(&mut self, e: &Expr) {
        let leaf = leftmost_leaf(e);
        self.paren_leaf = (!std::ptr::eq(leaf, e) && is_block_form(leaf)).then_some(leaf as *const Expr);
    }
}

/// Formatea una expresión en **posición de valor** (tail de bloque, inicializador de `let`, valor de
/// asignación/`return`, brazo de `match`): si es una forma con bloque se indenta a `ind`; si no, se
/// imprime en línea.
fn fmt_value(cur: &mut Cur, e: &Expr, ind: usize) -> String {
    if is_block_form(e) {
        fmt_expr_indented(cur, e, ind)
    } else {
        // No es una forma con bloque en la raíz, pero puede contenerla anidada (`print(match …)`): deja la
        // indentación del contexto en `cur.base` para que la rama block-form de `fmt_expr_raw` la use.
        let saved = cur.base;
        cur.base = ind;
        let s = fmt_expr(cur, e, 0);
        cur.base = saved;
        s
    }
}

// ---------------------------------------------------------------------------
// Expresiones (con precedencia para insertar el mínimo de paréntesis)
// ---------------------------------------------------------------------------

/// Precedencia de un operador binario (mayor = liga más fuerte). Espeja la jerarquía del parser.
fn bin_prec(op: BinaryOp) -> u8 {
    use BinaryOp::*;
    match op {
        Or => 1,
        And => 2,
        BitOr => 3,
        BitXor => 4,
        BitAnd => 5,
        Eq | Ne => 6,
        Lt | Le | Gt | Ge => 7,
        Shl | Shr => 8,
        Add | Sub => 9,
        Mul | Div | Rem => 10,
    }
}

/// La precedencia "propia" de una expresión (para decidir paréntesis en el padre).
fn expr_prec(e: &Expr) -> u8 {
    match &e.kind {
        ExprKind::Binary { op, .. } => bin_prec(*op),
        ExprKind::Cast { .. } => 11,
        ExprKind::Unary { .. } => 12,
        ExprKind::Call { .. } | ExprKind::Index { .. } | ExprKind::Field { .. }
        | ExprKind::Try(_) | ExprKind::EnumLit { .. } => 13,
        _ => 100, // primarias (literales, ident, array, tupla, struct lit, func, if/while/match/block)
    }
}

/// Formatea `e`; si su precedencia es menor que `min_prec`, lo envuelve en paréntesis.
fn fmt_expr(cur: &mut Cur, e: &Expr, min_prec: u8) -> String {
    // M345 (R21): la forma con bloque que arranca la sentencia va entre paréntesis, sin excepción.
    if cur.paren_leaf.is_some_and(|p| std::ptr::eq(p, e)) {
        cur.paren_leaf = None;
        let s = fmt_expr_raw(cur, e);
        return format!("({})", s);
    }
    // M29.3: azúcar preservado. Si esta posición es la raíz de una interpolación o un pipeline
    // desazucarado, se reemite la forma de superficie. Se **quita** la entrada de la tabla mientras se
    // formatea y se restaura: el nodo raíz desazucarado y una de sus sub-expresiones comparten posición
    // (p. ej. `"${x}"` → `to_string(x)`, ambos en la misma `(línea, col)`), así que sin quitarla la
    // recursión reentraría infinitamente; quitándola solo LA raíz, el azúcar anidado (en otras
    // posiciones) se sigue preservando.
    // COLISIÓN DE POSICIÓN (la familia de ConcatN, ago 2026): la posición de un nodo NO lo
    // identifica — un `+` exterior hereda la (línea, col) de su operando izquierdo (borraba
    // `"x ${n}" + " tail"` entero al resurfacear en el nodo equivocado) y un paréntesis
    // RE-POSICIONA la raíz al `(` (perdía o duplicaba el azúcar). El ancla estable son las
    // HOJAS: la interpolación se clava a su PRIMERA pieza — se busca por la hoja izquierda del
    // spine de `+` y se verifica por CONTEO de piezas (el `+` exterior suma una de más; un
    // sub-spine se queda corto) —; el pipeline, al `callee` de su `Call` desazucarado (que
    // conserva su posición bajo paréntesis), verificando que el receptor guardado sea el
    // primer argumento (`Expr` es `PartialEq`).
    let leaf = interp_leaf_key(e);
    if let Some(segs) = cur.interp.remove(&leaf) {
        if is_interp_root(e, &segs) {
            let template = cur.is_template(leaf.0, leaf.1);
            let mut keep = cur.source_escapes(leaf.0, leaf.1);
            let s = fmt_interp(cur, &segs, template, &mut keep); // una cadena interpolada es primaria → sin paréntesis
            cur.interp.insert(leaf, segs);
            return s;
        }
        cur.interp.insert(leaf, segs); // no es la raíz real: la recursión hallará al dueño
    }
    if let ExprKind::Call { callee, args } = &e.kind {
        let key = (callee.line, callee.col);
        if let Some((recv, rhs)) = cur.pipe.remove(&key) {
            if args.first() == Some(&recv) {
                let s = fmt_pipe(cur, &recv, &rhs);
                cur.pipe.insert(key, (recv, rhs));
                // El pipeline `|>` tiene la precedencia MÍNIMA: se parentiza en cualquier operando más fuerte.
                return if min_prec > PIPE_PREC { format!("({})", s) } else { s };
            }
            cur.pipe.insert(key, (recv, rhs));
        }
    }
    // M105/M106: en la pasada de envuelto, lo que no cabe se reparte — una cadena de 2+ eslabones, o
    // una lista delimitada (argumentos, arreglo, tupla, struct, Map). El aplanado se renderiza igual
    // para medirlo, restaurando el cursor de comentarios (renderizar los consume).
    if cur.wrap && (chain_links(e).is_some() || could_wrap_list(e) || bin_chain(cur, e).is_some()) {
        // Se consume ANTES de renderizar: si no, la medición del aplanado repartiría ya a un hijo.
        let force = std::mem::take(&mut cur.force);
        let save = cur.i;
        let flat = fmt_expr_raw(cur, e);
        let s = if !force && indent_width(cur) + flat.chars().count() <= MAX_WIDTH {
            flat
        } else {
            cur.i = save;
            if let Some((op, operands)) = bin_chain(cur, e) {
                fmt_bin_chain_wrapped(cur, op, &operands)
            } else if let Some((recv, links)) = chain_links(e) {
                fmt_chain_wrapped(cur, recv, &links)
            } else if let Some((head, open, items, close)) = delimited_list(cur, e) {
                fmt_wrapped_list(cur, &head, open, e.line, &items, close)
            } else {
                // No repartible después de todo (`could_wrap_list` ya lo filtró, así que no debería
                // pasar). Se emite plano: degradar a la línea larga es correcto — que el formateador
                // ABORTE por una decisión de reparto no lo sería.
                cur.i = save;
                fmt_expr_raw(cur, e)
            }
        };
        return if expr_prec(e) < min_prec || user_parens(cur, e) { format!("({})", s) } else { s };
    }
    let s = fmt_expr_raw(cur, e);
    if expr_prec(e) < min_prec || user_parens(cur, e) {
        format!("({})", s)
    } else {
        s
    }
}

/// La condición de un `if`/`while` en la pasada de envuelto (M189): se MIDE con su prefijo (`if (`)
/// y el `) {` de cierre, en vez de forzarla; solo si así no cabe se reparte. Fuera del envuelto es
/// un `fmt_expr` normal.
fn fmt_cond(cur: &mut Cur, cond: &Expr, prefix: &str, wrapping: bool) -> String {
    if !wrapping {
        return fmt_expr(cur, cond, 0);
    }
    let save = cur.i;
    cur.force = false;
    let flat = fmt_expr(cur, cond, 0);
    let width = indent_width(cur) + prefix.chars().count() + flat.chars().count() + ") {".len();
    if flat.contains('\n') || width <= MAX_WIDTH {
        return flat;
    }
    cur.i = save;
    cur.force = true;
    let split = fmt_expr(cur, cond, 0);
    cur.force = false;
    split
}

/// ¿Escribió el usuario `e` entre paréntesis de agrupación? (M189). Solo cuenta para las formas
/// cuyos paréntesis pueden ser redundantes por precedencia (binaria, unaria, `as`): son los que el
/// formateador quitaba, y en `(n0 * x) % base()` documentan la intención. Como el parser re-posiciona
/// al `(` tanto la expresión agrupada como cualquier binaria exterior que la tenga de operando
/// izquierdo (`(a + b) * c`: el `*` hereda la posición del `(`), la agrupación pertenece al nodo
/// MÁS INTERIOR que empieza ahí: si el operando izquierdo comparte la posición, los paréntesis son
/// suyos, no de `e`.
fn user_parens(cur: &Cur, e: &Expr) -> bool {
    if !cur.parens.contains(&(e.line, e.col)) {
        return false;
    }
    let leftmost: &Expr = match &e.kind {
        ExprKind::Binary { left, .. } => left,
        ExprKind::Unary { expr, .. } | ExprKind::Cast { expr, .. } => expr,
        _ => return false,
    };
    !(leftmost.line == e.line && leftmost.col == e.col)
}

/// Una **cadena** de un mismo operador asociativo a la izquierda que se reparte un operando por línea
/// (M189): `&&`, `||` y `+` (concatenaciones largas). Devuelve `(op, operandos en orden)`; `None` con
/// menos de dos operandos o si algún operando es ya multilínea por su cuenta. Solo el spine izquierdo:
/// `a && b && c` es `And(And(a, b), c)`; un `&&` a la derecha (`a && (b && c)`) es un operando.
fn bin_chain<'a>(cur: &Cur, e: &'a Expr) -> Option<(BinaryOp, Vec<&'a Expr>)> {
    let ExprKind::Binary { op, .. } = &e.kind else { return None };
    if !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Add) {
        return None;
    }
    let mut operands: Vec<&Expr> = Vec::new();
    let mut node = e;
    while let ExprKind::Binary { op: o, left, right } = &node.kind {
        if o != op {
            break;
        }
        // M316 (findings #82): una interpolación desazucarada (`"a ${x} b"` = `"a " + to_string(x)
        // + " b"`) es UN operando: aplanarla la reescribía como sus piezas (`+ to_string(x)`).
        if cur.interp.get(&interp_leaf_key(node)).is_some_and(|segs| is_interp_root(node, segs)) {
            break;
        }
        operands.push(right);
        node = left;
    }
    operands.push(node);
    operands.reverse();
    if operands.len() < 2 || operands.iter().any(|o| is_multiline_form(o)) {
        return None;
    }
    // Un `+` solo es cadena si CONSTRUYE TEXTO (algún operando literal de string) o es larga de verdad:
    // el forzado del envuelto parte "la primera expresión repartible" sin medir, y `i + 1` dentro de un
    // índice o `a + b` en una fórmula no son eso.
    let is_text = |o: &Expr| {
        matches!(o.kind, ExprKind::Str(_))
            || cur.interp.get(&interp_leaf_key(o)).is_some_and(|segs| is_interp_root(o, segs))
    };
    if *op == BinaryOp::Add && operands.len() < 4 && !operands.iter().any(|o| is_text(o)) {
        return None;
    }
    Some((*op, operands))
}

/// Emite la cadena repartida: el primer operando en su sitio y **cada operador abre una línea** un
/// nivel por debajo (`&& is_rgb(…)`). Cada operando que termina en una línea de la fuente con un
/// comentario trailing lo recupera: es lo que hace que un test que anota qué comprueba cada `&&`
/// conserve sus anotaciones (antes caían todas juntas al final de la sentencia).
fn fmt_bin_chain_wrapped(cur: &mut Cur, op: BinaryOp, operands: &[&Expr]) -> String {
    let pad = INDENT.repeat(cur.base + 1);
    let p = bin_prec(op);
    let mut s = String::new();
    for (i, operand) in operands.iter().enumerate() {
        if i > 0 {
            s.push('\n');
            s.push_str(&pad);
            s.push_str(bin_op_str(op));
            s.push(' ');
            // Los operandos de continuación viven un nivel más adentro: lo que se reparta DENTRO de
            // ellos (un `&&` largo como operando de un `||`) se mide desde ahí.
            cur.base += 1;
        }
        // El primero admite igual precedencia (asociativo a la izquierda); los demás, mayor.
        let text = fmt_expr(cur, operand, if i == 0 { p } else { p + 1 });
        if i > 0 {
            cur.base -= 1;
        }
        let end = last_line_of(operand);
        s.push_str(&text);
        if i + 1 < operands.len() {
            // El trailing del último operando lo pega la sentencia (o queda para el bloque).
            s.push_str(&cur.trailing_on(end));
        }
    }
    s
}

/// La línea de fuente en que TERMINA `e`, por su hoja más a la derecha (M189). Es donde está su
/// comentario trailing. No usa `expr_spans`: esa tabla va por posición de INICIO con política
/// max-end, y un operando comparte inicio con la expresión que lo contiene (`a && b` empieza donde
/// `a`), así que le atribuiría el fin de la sentencia entera.
fn last_line_of(e: &Expr) -> usize {
    match &e.kind {
        ExprKind::Binary { right, .. } => last_line_of(right),
        ExprKind::Unary { expr, .. } | ExprKind::Cast { expr, .. } | ExprKind::Try(expr) => last_line_of(expr),
        ExprKind::Call { callee, args } => args.last().map(last_line_of).unwrap_or_else(|| last_line_of(callee)),
        ExprKind::Index { index, .. } => last_line_of(index),
        ExprKind::Field { object, .. } => last_line_of(object),
        ExprKind::ArrayLit(xs) | ExprKind::TupleLit(xs) => xs.last().map(last_line_of).unwrap_or(e.line),
        ExprKind::MapLit(ps) => ps.last().map(|(_, v)| last_line_of(v)).unwrap_or(e.line),
        ExprKind::StructLit { fields, .. } => fields.last().map(|(_, v)| last_line_of(v)).unwrap_or(e.line),
        ExprKind::EnumLit { args, .. } => args.last().map(last_line_of).unwrap_or(e.line),
        ExprKind::Func(fe) => fe.body.end_line,
        ExprKind::Block(b) => b.end_line,
        ExprKind::While { body, .. } => body.end_line,
        ExprKind::If { then_branch, else_branch, .. } => match else_branch {
            Some(eb) => last_line_of(eb),
            None => then_branch.end_line,
        },
        ExprKind::Match { arms, scrutinee } => arms.last().map(|a| last_line_of(&a.body)).unwrap_or_else(|| last_line_of(scrutinee)),
        _ => e.line,
    }
}

/// Precedencia del pipeline `|>` (la más baja del lenguaje; menor que cualquier binario).
const PIPE_PREC: u8 = 0;

/// La HOJA IZQUIERDA del spine de `+` de `e` (el propio `e` si no es un `+`): la clave del sitio
/// de una interpolación (su primera pieza), estable bajo paréntesis y operadores exteriores.
fn interp_leaf_key(e: &Expr) -> (usize, usize) {
    let mut node = e;
    while let ExprKind::Binary { op: BinaryOp::Add, left, .. } = &node.kind {
        node = left;
    }
    // Una interpolación que es UNA sola pieza `${e}` entre paréntesis: el paréntesis re-posiciona
    // el `to_string(e)` raíz al `(`, pero su callee conserva la posición del sitio (#372).
    if let ExprKind::Call { callee, .. } = &node.kind {
        if matches!(&callee.kind, ExprKind::Ident(n) if n == "to_string") {
            return (callee.line, callee.col);
        }
    }
    (node.line, node.col)
}

/// ¿Es `e` EXACTAMENTE el desazucarado de `segs`? El conteo de piezas no basta (#372): una
/// llamada o un índice sobre la cadena (`"${x}".len()`, `"id-${n}".to_upper() + "!"`) comparte
/// posición con la primera pieza y puede sumar las mismas hojas, y al tomarlo por la raíz se
/// borraba el sufijo. Se compara pieza a pieza con lo que emite `Parser::build_interp`.
fn is_interp_root(e: &Expr, segs: &[InterpSeg]) -> bool {
    fn piece_matches(piece: &Expr, seg: &InterpSeg) -> bool {
        match (seg, &piece.kind) {
            (InterpSeg::Lit(s), ExprKind::Str(t)) => s == t,
            (InterpSeg::Expr(inner), ExprKind::Call { callee, args }) => {
                matches!(&callee.kind, ExprKind::Ident(n) if n == "to_string") && args.len() == 1 && &args[0] == inner
            }
            _ => false,
        }
    }
    let mut node = e;
    for (i, seg) in segs.iter().enumerate().rev() {
        if i == 0 {
            return piece_matches(node, seg);
        }
        match &node.kind {
            ExprKind::Binary { op: BinaryOp::Add, left, right } if piece_matches(right, seg) => node = left,
            _ => return false,
        }
    }
    false
}

/// Reemite una cadena interpolada desde sus segmentos de superficie (M29.3): `"a${x}b"`. Las partes
/// literales se re-escapan como un string; cada `${e}` formatea su expresión (recursivo → interpolación
/// anidada funciona). Un `${` literal en el texto se re-escapa como `\${`.
fn fmt_interp(cur: &mut Cur, segs: &[InterpSeg], template: bool, keep: &mut Spellings) -> String {
    let delim = if template { '`' } else { '"' };
    let mut out = String::from(delim);
    for seg in segs {
        match seg {
            InterpSeg::Lit(s) => {
                // Igual que `fmt_string_lit`, salvo que un `$` seguido de `{` en el TEXTO literal se
                // escapa `\${` para que no reabra una interpolación al re-lexar (`"\${x}"` es un `${x}`
                // literal). Un `$` que no precede a `{` es literal por sí solo → no se escapa.
                // M95 (backticks): la `"` es literal, el `` ` `` se escapa y los saltos de línea
                // se reemiten LITERALES (multilínea).
                let chars: Vec<char> = s.chars().collect();
                for (i, &c) in chars.iter().enumerate() {
                    if let Some(esc) = keep.take(c) {
                        out.push_str(&esc); // rayreq #258: el escape tal como se escribió
                        continue;
                    }
                    match c {
                        '\\' => out.push_str("\\\\"),
                        '\n' if template => out.push('\n'),
                        '\n' => out.push_str("\\n"),
                        '\t' => out.push_str("\\t"),
                        '\r' => out.push_str("\\r"),
                        '"' if !template => out.push_str("\\\""),
                        '`' if template => out.push_str("\\`"),
                        '$' if chars.get(i + 1) == Some(&'{') => out.push_str("\\$"),
                        // M282 (ray-sublime §99): como en `escape_char`, un carácter de control se
                        // reemite escapado (`\0`, `\u{H…H}`) — nunca un byte crudo en la fuente: el
                        // archivo dejaba de ser texto (`file` → data, `grep` lo omitía en silencio).
                        '\0' => out.push_str("\\0"),
                        other if other.is_control() => out.push_str(&format!("\\u{{{:X}}}", other as u32)),
                        other => out.push(other),
                    }
                }
            }
            InterpSeg::Expr(e) => {
                // El envuelto se APAGA dentro de `${…}`: lo que se emita aquí va DENTRO del literal, y
                // un salto de línea con su sangría no es formato sino TEXTO — cambiaría la cadena que el
                // programa produce (y en un `"…"` de una línea, ni siquiera relexaría). Un template
                // multilínea siempre rebasa el umbral, así que la segunda pasada llegaba aquí con
                // `force` puesto y repartía la PRIMERA llamada interpolada del documento.
                let (wrap, force) = (cur.wrap, cur.force);
                cur.wrap = false;
                cur.force = false;
                out.push_str("${");
                out.push_str(&fmt_expr(cur, e, 0));
                out.push('}');
                cur.wrap = wrap;
                cur.force = force;
            }
        }
    }
    out.push(delim);
    out
}

/// Reemite un pipeline desde su forma de superficie (M29.3): `recv |> rhs`. El receptor puede ser a su
/// vez un pipeline (encadenado `a |> b |> c`, asociativo a la izquierda → sin paréntesis).
fn fmt_pipe(cur: &mut Cur, recv: &Expr, rhs: &Expr) -> String {
    // El receptor liga a nivel `logic_or` (más fuerte que `|>`) o es otro pipe (izq-asociativo): en
    // ambos casos no necesita paréntesis. El rhs es un objetivo de llamada (`f`, `f(a)`, `m.f(a)`).
    format!("{} |> {}", fmt_expr(cur, recv, PIPE_PREC), fmt_expr(cur, rhs, 13))
}

/// Los eslabones de una **cadena de métodos** `recv.a(…).b(…)`: el receptor y los `(nombre, args)` en
/// orden de escritura. `None` si no hay al menos DOS eslabones (con uno no hay nada que repartir).
/// UFCS llega como `Call(Field(obj, m), args)`, así que la espina se recorre hacia el receptor.
fn chain_links<'a>(e: &'a Expr) -> Option<(&'a Expr, Vec<(&'a str, &'a [Expr])>)> {
    let mut links: Vec<(&str, &[Expr])> = Vec::new();
    let mut node = e;
    while let ExprKind::Call { callee, args } = &node.kind {
        let ExprKind::Field { object, name } = &callee.kind else { break };
        links.push((name.as_str(), args.as_slice()));
        node = object;
    }
    if links.len() >= 2 {
        links.reverse();
        Some((node, links))
    } else {
        None
    }
}

/// Emite una cadena repartida: el receptor se queda donde está y **cada eslabón baja una línea**, a un
/// nivel de sangría por debajo de la sentencia. El cierre de lo que envuelva la cadena se pega al
/// último eslabón (forma canónica elegida: la más compacta).
fn fmt_chain_wrapped(cur: &mut Cur, recv: &Expr, links: &[(&str, &[Expr])]) -> String {
    let pad = INDENT.repeat(cur.base + 1);
    let all_links = links;
    // M316 (findings #88): `json.obj()` — receptor = módulo importado → la primera llamada es una
    // función del módulo y se queda en la línea del receptor.
    let (mut s, links) = match (&recv.kind, links.split_first()) {
        (ExprKind::Ident(n), Some(((name, args), rest))) if cur.modules.contains(n) => {
            let a: Vec<String> = args.iter().map(|x| fmt_expr(cur, x, 0)).collect();
            (format!("{}.{}({})", n, name, a.join(", ")), rest)
        }
        _ => (fmt_expr(cur, recv, 13), links), // el receptor liga a nivel de llamada/campo
    };
    // ray-webos #554: la línea en que está escrito cada eslabón. El parser las guarda por el
    // inicio de la expresión (que toda la cadena comparte) y el nombre, en orden de aparición:
    // a cada eslabón le toca la suya contando los `.nombre` iguales que van antes, también los
    // del receptor.
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut node = recv;
    // Hasta qué línea llega el receptor: la de sus argumentos e índices, y (más abajo) la de
    // sus campos. `last_line_of` no basta: de una cadena sin argumentos da la línea del inicio.
    let mut head_end = last_line_of(recv).max(recv.line);
    loop {
        node = match &node.kind {
            ExprKind::Field { object, name } => {
                *seen.entry(name.as_str()).or_default() += 1;
                object
            }
            ExprKind::Call { callee, args } => {
                head_end = head_end.max(args_end(cur, args, head_end));
                callee
            }
            ExprKind::Index { array, index } => {
                head_end = head_end.max(cur.end_line(index));
                array
            }
            ExprKind::Try(inner) => inner,
            _ => break,
        };
        if (node.line, node.col) != (recv.line, recv.col) {
            break;
        }
    }
    let skipped = all_links.len() - links.len(); // el eslabón que se quedó con su módulo
    for (name, args) in &all_links[..skipped] {
        *seen.entry(*name).or_default() += 1;
        head_end = head_end.max(args_end(cur, args, head_end));
    }
    for (name, count) in &seen {
        if let Some(positions) = cur.field_pos.get(&(recv.line, recv.col, name.to_string())) {
            head_end = positions.iter().take(*count).map(|p| p.0).fold(head_end, usize::max);
        }
    }
    let lines: Vec<Option<usize>> = links
        .iter()
        .map(|(name, _)| {
            let nth = seen.entry(*name).or_default();
            let at = cur.field_pos.get(&(recv.line, recv.col, name.to_string())).and_then(|v| v.get(*nth)).map(|p| p.0);
            *nth += 1;
            at
        })
        .collect();
    // Dónde termina lo ya emitido: ahí está su comentario de fin de línea.
    let mut end = head_end;
    // Los comentarios solo se recolocan en una cadena «limpia». No lo es la que lleva una forma
    // de varias líneas (una closure con cuerpo, un bloque) en el receptor o en un argumento: el
    // reparto por eslabones la sangra mal, y un comentario no debe forzarlo. Tampoco la que
    // tiene un comentario DENTRO de los argumentos del receptor o de un eslabón: es de ese
    // argumento, y volcarlo encima del eslabón siguiente lo cambiaría de dueño. Sin recolocar,
    // el reparto no consume los comentarios y la sentencia se queda en su forma plana.
    let multiline = std::iter::once(recv).chain(all_links.iter().flat_map(|(_, args)| args.iter())).any(|a| is_multiline_form(a) && !is_compact_fn(a));
    // Tampoco la que no va a salir a un eslabón por línea: si el receptor ocupa varias, o si
    // algún eslabón no cabe y sus argumentos se van a repartir, la lista repartida se queda
    // con el comentario de fin de línea del eslabón, y la segunda pasada (que ya lo ve dentro
    // de los argumentos) colocaría el resto de otra manera. Se mide como en el reparto por
    // ancho: plano, y devolviendo el cursor de comentarios.
    // Solo se mide si hay comentarios que recolocar y nada lo ha descartado ya: sin ellos el
    // resultado no cambia, y medir vuelve a formatear cada argumento (una closure anidada, su
    // cuerpo entero).
    let has_comments = lines.last().copied().flatten().is_some_and(|last| cur.pending_within(0, last));
    let one_line_each = !multiline && has_comments && !s.contains('\n') && {
        let (save, wrap, force) = (cur.i, cur.wrap, cur.force);
        cur.wrap = false;
        cur.force = false;
        let fits = links.iter().all(|(name, args)| {
            let rendered: Vec<String> = args.iter().map(|a| fmt_expr(cur, a, 0)).collect();
            let line = format!("{pad}.{name}({})", rendered.join(", "));
            !line.contains('\n') && line.chars().count() <= MAX_WIDTH
        });
        cur.i = save;
        cur.wrap = wrap;
        cur.force = force;
        fits
    };
    let inside_arguments = cur.pending_within(0, end)
        || links.iter().zip(&lines).any(|((_, args), l)| match l {
            Some(l) => cur.pending_within(*l, args_end(cur, args, *l)),
            None => true,
        });
    // El `)` de una llamada no consta: un comentario en línea propia tras el último argumento
    // (o entre unos paréntesis vacíos) solo se reconoce mirando qué línea le sigue.
    let inside_parens = lines.last().copied().flatten().is_some_and(|last| cur.own_line_not_above_a_link(last));
    // Entre el fin de un eslabón y el siguiente cabe UN comentario de fin de línea (el de
    // después de su `)`). Con dos, el primero es del último argumento y no se sabe repartirlos.
    let mut crowded = false;
    let mut from = end;
    for ((_, args), l) in links.iter().zip(&lines) {
        if let Some(l) = l {
            crowded = crowded || cur.trailing_count_within(from, *l) > 1;
            from = args_end(cur, args, *l);
        }
    }
    let tidy = !multiline && one_line_each && !inside_arguments && !inside_parens && !crowded;
    for (k, (name, args)) in links.iter().enumerate() {
        // El comentario de fin de línea de lo anterior vuelve con ello, salvo que este eslabón
        // esté en esa misma línea (entonces es del último que haya en ella).
        // Lo anterior acaba en `end` o, si su `)` va en una línea posterior, antes de este
        // eslabón: el comentario está en ese tramo.
        if let Some(l) = lines[k].filter(|l| tidy && *l > end) {
            s.push_str(&cur.trailing_within(end, l));
        }
        s.push('\n');
        // Los comentarios en línea propia de encima del eslabón se quedan encima de él.
        if let Some(l) = lines[k].filter(|_| tidy) {
            // Sin la línea en blanco que hubiera entre el comentario y su eslabón: dentro de una
            // expresión lo separaría de lo que anota.
            let above = cur.flush_before(l, &pad);
            s.push_str(above.strip_suffix("\n\n").map(|a| &above[..a.len() + 1]).unwrap_or(&above));
            end = args_end(cur, args, l);
        }
        s.push_str(&pad);
        s.push('.');
        s.push_str(name);
        s.push('(');
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            let a = fmt_expr(cur, a, 0);
            s.push_str(&a);
        }
        s.push(')');
    }
    s
}

/// La línea en que termina el último argumento de una llamada (`from` si no tiene). Por
/// `expr_spans`, que para un argumento es fiable (nada de fuera empieza donde él), y no solo por
/// su hoja derecha: una cadena sin argumentos (`t.trim()` + `.to_upper()` en la línea siguiente)
/// acaba más abajo de donde empieza.
fn args_end(cur: &Cur, args: &[Expr], from: usize) -> usize {
    args.last().map(|a| cur.end_line(a).max(last_line_of(a))).unwrap_or(from).max(from)
}

/// ¿La expresión produce por sí misma varias líneas (una forma con bloque o una función anónima)?
/// Una lista con un elemento así NO se reparte: su forma multilínea ya la dan `fmt_expr_indented`/
/// `fmt_block` relativas a `cur.base`, y repartir la lista además desplazaría `spawn(fn() { … })`
/// a una forma que nadie escribe.
/// rayreq #256: una closure cuyo cuerpo es una sola expresión sin bloque (anidada o no):
/// `fn(x: int) -> int { x }`, `fn() -> fn(R) -> S { handle }`.
fn is_compact_fn(e: &Expr) -> bool {
    let ExprKind::Func(fe) = &e.kind else { return false };
    fe.body.statements.is_empty()
        && fe.body.tail.as_ref().is_some_and(|t| is_compact_fn(t) || !is_multiline_form(t))
}

fn is_multiline_form(e: &Expr) -> bool {
    !is_compact_if(e) && (is_block_form(e) || matches!(e.kind, ExprKind::Func(_)))
}

/// M298 (findings 1.27.11 #9): un `if` de VALOR simple — `if (c) { a } else { b }` con ambas ramas
/// de un solo tail que no es forma con bloque, sin `else if` — cabe en una línea como
/// sub-expresión, y así se emite (el contenedor decide el reparto).
fn is_compact_if(e: &Expr) -> bool {
    let ExprKind::If { then_branch, else_branch: Some(eb), .. } = &e.kind else { return false };
    let ExprKind::Block(else_block) = &eb.kind else { return false };
    is_simple_branch(then_branch) && is_simple_branch(else_block)
}

/// Emite una **lista delimitada** repartida (M106): `head` + apertura, un elemento por línea a un
/// nivel más, y el **cierre en LÍNEA PROPIA** al nivel de la sentencia. Sin coma final: el lenguaje la
/// acepta en literales pero no en argumentos, y la forma sin coma es la misma para las cinco.
///
/// El cierre va en su línea porque la lista **tiene delimitador propio** — el mismo criterio que ya
/// siguen `struct`/`enum`/`match` y los bloques. Las dos formas que cierran PEGADO (M104 `from …
/// import`, M105 la cadena de métodos) son justo las que no tienen delimitador propio: allí el `;` es
/// un terminador y el `)` pertenece a la llamada que envuelve.
fn fmt_wrapped_list(cur: &mut Cur, head: &str, open: &str, open_line: usize, items: &[ListItem], close: &str) -> String {
    let outer = INDENT.repeat(cur.base);
    let inner = INDENT.repeat(cur.base + 1);
    let start_of = |it: &ListItem| match it {
        ListItem::Value(v) | ListItem::Named(_, v) => v.line,
        ListItem::Pair(k, _) => k.line,
    };
    let mut s = String::from(head);
    s.push_str(open);
    // M324 (ray808 #10): un comentario tras la apertura (`[  // c`) con el primer elemento en la
    // línea siguiente anota la lista: se queda pegado a la apertura. Si el primer elemento comparte
    // línea, el comentario es suyo (lo pega el bucle).
    if items.first().is_some_and(|it| start_of(it) > open_line) {
        s.push_str(&cur.trailing_on(open_line));
    }
    s.push('\n');
    cur.base += 1; // los elementos (y lo que se reparta DENTRO de ellos) viven un nivel más adentro
    for (i, item) in items.iter().enumerate() {
        // M324 (ray808 #10): los comentarios en línea propia ENCIMA del elemento van encima de él.
        s.push_str(&cur.flush_before(start_of(item), &inner));
        s.push_str(&inner);
        match item {
            ListItem::Value(v) => s.push_str(&fmt_expr(cur, v, 0)),
            ListItem::Named(n, v) => {
                s.push_str(n);
                s.push_str(": ");
                let v = fmt_expr(cur, v, 0);
                s.push_str(&v);
            }
            ListItem::Pair(k, v) => {
                let k = fmt_expr(cur, k, 0);
                s.push_str(&k);
                s.push_str(": ");
                let v = fmt_expr(cur, v, 0);
                s.push_str(&v);
            }
        }
        if i + 1 < items.len() {
            s.push(',');
        }
        // M189: el comentario trailing de la línea en que termina el elemento vuelve a su elemento.
        // M323 (ray808 #10): si el SIGUIENTE elemento termina en esa misma línea (`[1, 2, // c`), el
        // comentario es del último de ellos, no del primero — se deja para él.
        let end_of = |it: &ListItem| match it {
            ListItem::Value(v) | ListItem::Named(_, v) | ListItem::Pair(_, v) => last_line_of(v),
        };
        let end = end_of(item);
        let shared = items.get(i + 1).is_some_and(|next| end_of(next) == end);
        if !shared {
            s.push_str(&cur.trailing_on(end));
        }
        s.push('\n');
    }
    cur.base -= 1;
    s.push_str(&outer);
    s.push_str(close);
    s
}

/// Un elemento de una lista delimitada: un valor suelto, un campo de struct (`x: 1`) o un par de Map
/// (cuya clave es una EXPRESIÓN, no un nombre).
enum ListItem<'a> {
    Value(&'a Expr),
    Named(&'a str, &'a Expr),
    Pair(&'a Expr, &'a Expr),
}

/// La lista delimitada de `e`, si es una de las cinco formas que se reparten: llamada, literal de
/// arreglo, de tupla, de struct y de Map. Devuelve (cabecera, apertura, elementos, cierre).
fn delimited_list<'a>(
    cur: &mut Cur,
    e: &'a Expr,
) -> Option<(String, &'static str, Vec<ListItem<'a>>, &'static str)> {
    let plain = |xs: &'a [Expr]| xs.iter().map(ListItem::Value).collect::<Vec<_>>();
    match &e.kind {
        ExprKind::Call { callee, args } if !args.is_empty() => {
            // Un ÚNICO argumento que es una cadena de métodos mantiene la forma compacta de M105
            // (`render(obj().field(…)…)`): repartir además la lista añadiría dos líneas sin ganar nada.
            if args.len() == 1 && chain_links(&args[0]).is_some() {
                return None;
            }
            let head = fmt_expr(cur, callee, 13);
            Some((head, "(", plain(args), ")"))
        }
        ExprKind::ArrayLit(xs) if !xs.is_empty() => Some((String::new(), "[", plain(xs), "]")),
        ExprKind::TupleLit(xs) if !xs.is_empty() => Some((String::new(), "(", plain(xs), ")")),
        ExprKind::MapLit(ps) if !ps.is_empty() => Some((
            String::new(),
            "[",
            ps.iter().map(|(k, v)| ListItem::Pair(k, v)).collect(),
            "]",
        )),
        ExprKind::StructLit { name, fields } if !fields.is_empty() => Some((
            format!("{} ", name),
            "{",
            fields.iter().map(|(n, v)| ListItem::Named(n.as_str(), v)).collect(),
            "}",
        )),
        _ => None,
    }
}

/// ¿Sale `e` multilínea SIEMPRE, se reparta o no su contenedor? Una forma con bloque lo es por sí
/// misma; un literal de struct lo es si alguno de sus campos lo es (M309 lo emite un campo por
/// línea). M414 (IDEAS §113 #8): `could_wrap_list` miraba solo la forma del elemento, así que
/// `xs.push(Item { risk: if … { } else if … { } })` se repartía como lista en la pasada que venía
/// de una fuente de una línea (el `if` aún cabía) y se pegaba a la llamada en la siguiente (el `if`
/// ya venía expandido): dos pasadas hasta converger. Mirando a través del struct, la llamada nunca
/// es repartible y el literal se pega a ella desde la primera.
fn forces_multiline(e: &Expr) -> bool {
    is_multiline_form(e)
        || matches!(&e.kind, ExprKind::StructLit { fields, .. }
            if fields.iter().any(|(_, v)| forces_multiline(v) && !matches!(v.kind, ExprKind::Func(_))))
}

/// ¿Es `e` una lista delimitada repartible? Se descarta si algún elemento es ya multilínea por su
/// cuenta (`spawn(fn() { … })`, `print(match … )`): repartir la lista además desplazaría una forma que
/// el formateador ya sabe indentar y que nadie escribe de otra manera.
fn could_wrap_list(e: &Expr) -> bool {
    let elems: &[Expr] = match &e.kind {
        ExprKind::Call { args, .. } => args,
        ExprKind::ArrayLit(xs) | ExprKind::TupleLit(xs) => xs,
        ExprKind::MapLit(ps) => return !ps.is_empty()
            && !ps.iter().any(|(k, v)| forces_multiline(k) || forces_multiline(v)),
        // M309 (findings #43): un campo con un CLOSURE no impide repartir el literal — un campo por
        // línea, y el cuerpo del closure indentado bajo su campo (antes salía todo en una línea con
        // los cuerpos abiertos en medio). Las formas con bloque (if/match/while) siguen fuera.
        ExprKind::StructLit { fields, .. } => {
            return !fields.is_empty() && !fields.iter().any(|(_, v)| forces_multiline(v) && !matches!(v.kind, ExprKind::Func(_)))
        }
        _ => return false,
    };
    // rayreq #256: una closure de UNA expresión (`fn() -> T { echo }`), que se escribe en una sola
    // línea, no impide repartir los argumentos. Antes sí lo impedía, y el reparto forzado de la
    // sentencia caía en el primer hijo repartible: una cadena `a.b().c()` partida en mitad de un
    // argumento, con `.c()` a la izquierda de su receptor. Las closures con sentencias siguen
    // fuera (`spawn(fn() { … })` conserva su forma).
    if elems.is_empty() || elems.iter().any(|x| forces_multiline(x) && !is_compact_fn(x)) {
        return false;
    }
    // …pero una closure como ÚNICO elemento (`map(fn(x: int) -> int { x * x })`, la etapa de un
    // pipeline) no se reparte sola en su línea: se queda compacta, como `spawn(fn() { … })`.
    if elems.len() == 1 && is_compact_fn(&elems[0]) {
        return false;
    }
    // La excepción de M105: un único argumento que es cadena mantiene la forma compacta.
    !matches!(&e.kind, ExprKind::Call { args, .. } if args.len() == 1 && chain_links(&args[0]).is_some())
}

/// La anchura que ya consume la sangría de la sentencia en curso.
fn indent_width(cur: &Cur) -> usize {
    INDENT.chars().count() * cur.base
}

fn bin_op_str(op: BinaryOp) -> &'static str {
    use BinaryOp::*;
    match op {
        Add => "+", Sub => "-", Mul => "*", Div => "/", Rem => "%",
        Eq => "==", Ne => "!=", Lt => "<", Le => "<=", Gt => ">", Ge => ">=",
        And => "&&", Or => "||",
        BitAnd => "&", BitOr => "|", BitXor => "^", Shl => "<<", Shr => ">>",
    }
}

fn unary_op_str(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Neg => "-",
        UnaryOp::Not => "!",
        UnaryOp::BitNot => "~",
    }
}

fn fmt_expr_raw(cur: &mut Cur, e: &Expr) -> String {
    if let Some(s) = fmt_return_expr(cur, e) {
        return s;
    }
    match &e.kind {
        // M118: reimprimir el literal en la base en que se escribió (0xFF/0o755/0b1010), no
        // canonizar a decimal — la base carga intención (máscaras de bits, permisos octales).
        ExprKind::Int(n, radix) => fmt_int(*n, *radix),
        ExprKind::Float(f) => fmt_float(*f),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(s) => {
            let mut keep = cur.source_escapes(e.line, e.col);
            if cur.is_template(e.line, e.col) { fmt_template_lit(s, &mut keep) } else { fmt_string_lit(s, &mut keep) }
        }
        ExprKind::Char(c) => fmt_char_lit(*c, &mut cur.source_escapes(e.line, e.col)),
        ExprKind::Bytes(b) => fmt_bytes_lit(b),
        ExprKind::Ident(n) => n.clone(),
        ExprKind::Unary { op, expr } => {
            format!("{}{}", unary_op_str(*op), fmt_expr(cur, expr, 12))
        }
        ExprKind::Binary { op, left, right } => {
            let p = bin_prec(*op);
            // Asociativo a la izquierda: la izquierda admite igual precedencia; la derecha, mayor.
            let l = fmt_expr(cur, left, p);
            let r = fmt_expr(cur, right, p + 1);
            format!("{} {} {}", l, bin_op_str(*op), r)
        }
        ExprKind::Call { callee, args } => {
            let c = fmt_expr(cur, callee, 13);
            let a: Vec<String> = args.iter().map(|x| fmt_expr(cur, x, 0)).collect();
            format!("{}({})", c, a.join(", "))
        }
        ExprKind::ArrayLit(elems) => {
            let a: Vec<String> = elems.iter().map(|x| fmt_expr(cur, x, 0)).collect();
            format!("[{}]", a.join(", "))
        }
        // M48.2: literal de Map. `[:]` vacío; `[k: v, …]` poblado.
        ExprKind::MapLit(pairs) => {
            if pairs.is_empty() {
                "[:]".to_string()
            } else {
                let a: Vec<String> = pairs.iter()
                    .map(|(k, v)| format!("{}: {}", fmt_expr(cur, k, 0), fmt_expr(cur, v, 0)))
                    .collect();
                format!("[{}]", a.join(", "))
            }
        }
        ExprKind::TupleLit(elems) => {
            let a: Vec<String> = elems.iter().map(|x| fmt_expr(cur, x, 0)).collect();
            format!("({})", a.join(", "))
        }
        ExprKind::Index { array, index } => {
            let arr = fmt_expr(cur, array, 13);
            let idx = fmt_expr(cur, index, 0);
            format!("{}[{}]", arr, idx)
        }
        ExprKind::Cast { expr, ty } => {
            format!("{} as {}", fmt_expr(cur, expr, 12), fmt_type(ty))
        }
        ExprKind::StructLit { name, fields } => {
            if fields.is_empty() {
                format!("{} {{ }}", name)
            } else {
                // M309 (findings #43): un campo cuyo valor sale MULTILÍNEA (un closure con cuerpo) no
                // puede compartir línea con los demás campos — el literal va un campo por línea,
                // siempre (no solo cuando no cabe): es la forma canónica, y así es idempotente.
                let save = cur.i;
                let fs: Vec<String> = fields.iter().map(|(n, v)| format!("{}: {}", n, fmt_expr(cur, v, 0))).collect();
                if fields.len() > 1 && fs.iter().any(|f| f.contains('\n')) {
                    cur.i = save;
                    let items: Vec<ListItem> = fields.iter().map(|(n, v)| ListItem::Named(n.as_str(), v)).collect();
                    return fmt_wrapped_list(cur, &format!("{} ", name), "{", e.line, &items, "}");
                }
                format!("{} {{ {} }}", name, fs.join(", "))
            }
        }
        ExprKind::Field { object, name } => {
            format!("{}.{}", fmt_expr(cur, object, 13), name)
        }
        ExprKind::EnumLit { enum_name, variant, args } => {
            if args.is_empty() {
                format!("{}.{}", enum_name, variant)
            } else {
                let a: Vec<String> = args.iter().map(|x| fmt_expr(cur, x, 0)).collect();
                format!("{}.{}({})", enum_name, variant, a.join(", "))
            }
        }
        ExprKind::Func(fe) => {
            // El cuerpo se indenta relativo a la línea donde aparece el `fn(...)` (`cur.base`), no a 0:
            // una función anónima como argumento de llamada (`spawn(fn() { … })`) o inicializador vive
            // dentro de un contexto ya indentado. `cur.base` lo dejan `fmt_value`/`fmt_stmt`.
            format!("fn({}){} {}", fmt_params(&fe.params), fmt_return(&fe.return_type), fmt_block(cur, &fe.body, cur.base))
        }
        ExprKind::Try(inner) => format!("{}?", fmt_expr(cur, inner, 13)),
        ExprKind::Match { .. } | ExprKind::If { .. } | ExprKind::While { .. } | ExprKind::Block(_) => {
            // Forma multilínea como SUB-expresión (argumento de llamada, operando, elemento…): se indenta
            // relativa a la línea del contexto, que `fmt_stmt`/`fmt_value` dejaron en `cur.base`.
            // M298: un `if` de valor simple se queda en UNA línea aquí (ver `is_compact_if`).
            cur.compact_if = is_compact_if(e);
            fmt_expr_indented(cur, e, cur.base)
        }
    }
}

/// El `if` de `fmt_expr_indented_inner`: `if (c) { … } [else if … | else { … }]`. Con `compact`
/// (M298) las ramas se emiten inline (`{ expr }`) y la condición no se reparte.
fn fmt_if_expr(cur: &mut Cur, cond: &Expr, then_branch: &Block, else_branch: Option<&Expr>, base: usize, compact: bool) -> String {
    // M189: si la sentencia no cabe (pasada de envuelto), la cadena `if … { a } else if … { b }
    // …` se expande ENTERA — antes quedaba en una línea de 300 columnas, porque el reparto solo
    // conocía listas y cadenas de métodos y el forzado partía la CONDICIÓN (`if (f(\n a,\n b\n))`,
    // que además no convergía). La condición se mide, no se fuerza; las ramas se expanden.
    let expand = cur.wrap && !compact;
    let c = fmt_cond(cur, cond, "if (", expand);
    cur.expand_block = expand;
    cur.inline_block = compact;
    let mut s = format!("if ({}) {}", c, fmt_block(cur, then_branch, base));
    if let Some(eb) = else_branch {
        match &eb.kind {
            // `else if ...`: se encadena sin bloque intermedio.
            ExprKind::If { .. } => {
                s.push_str(" else ");
                s.push_str(&fmt_expr_indented(cur, eb, base));
            }
            // `else if let …`: el parser lo deja como el `match` desazucarado de un `if let`, y
            // se encadena igual. Antes caía al caso general, que lo metía en un bloque con la
            // sangría de fuera: el cuerpo quedaba un nivel a la izquierda y la segunda pasada
            // (que ya veía un bloque) daba otra cosa.
            ExprKind::Match { .. } if is_if_let(cur, eb) => {
                s.push_str(" else ");
                cur.expand_chain = expand;
                s.push_str(&fmt_expr_indented(cur, eb, base));
            }
            ExprKind::Block(b) => {
                s.push_str(" else ");
                cur.expand_block = expand;
                cur.inline_block = compact;
                s.push_str(&fmt_block(cur, b, base));
            }
            _ => {
                // Un else con una expresión no-bloque: envolver en bloque canónico.
                s.push_str(&format!(" else {{\n{}{}\n{}}}",
                    INDENT.repeat(base + 1), fmt_expr(cur, eb, 0), INDENT.repeat(base)));
            }
        }
    }
    s
}

/// ¿Es `e` un `if let` del usuario? (El parser lo deja como un `match` de dos brazos y anota su
/// posición.) Un solo sitio: quien pone la marca `expand_chain` y quien la consume tienen que
/// reconocer lo mismo.
fn is_if_let(cur: &Cur, e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Match { arms, .. } if arms.len() == 2) && cur.if_lets.contains(&(e.line, e.col))
}

/// Una rama de un solo valor que no es una forma con bloque: la de un `if` o `if let` compacto.
fn is_simple_branch(b: &Block) -> bool {
    b.statements.is_empty() && b.tail.as_ref().is_some_and(|t| !is_block_form(t))
}

/// El `if let` de `fmt_expr_indented_inner`. Con `expand` sus ramas se expanden, y el eslabón
/// `if let` que le siga también.
fn fmt_if_let(cur: &mut Cur, e: &Expr, scrutinee: &Expr, arms: &[MatchArm], base: usize, expand: bool) -> String {
    let scrut = fmt_cond(cur, scrutinee, "if let  = ", cur.wrap);
    let mut s = format!("if let {} = {} ", fmt_pattern(cur, &arms[0].pattern), scrut);
    match &arms[0].body.kind {
        ExprKind::Block(b) => {
            cur.expand_block = expand;
            s.push_str(&fmt_block(cur, b, base));
        }
        _ => s.push_str(&fmt_expr(cur, &arms[0].body, 0)),
    }
    match &arms[1].body.kind {
        // Sin `else`: el parser dejó un bloque vacío sintético en la posición del `if`.
        ExprKind::Block(b) if b.statements.is_empty() && b.tail.is_none() && b.line == e.line && b.col == e.col => {}
        ExprKind::Block(b) => {
            s.push_str(" else ");
            cur.expand_block = expand;
            s.push_str(&fmt_block(cur, b, base));
        }
        // `else if …` / `else if let …`: la expresión `if` va tal cual, encadenada.
        _ => {
            s.push_str(" else ");
            // Solo si lo que sigue es otro `if let` (quien consume la marca al entrar): un `if`
            // normal decide por sí mismo, y con la marca puesta se la quedaría el primer
            // `if let` que hubiera DENTRO de su rama.
            let next = &arms[1].body;
            cur.expand_chain = expand && is_if_let(cur, next);
            s.push_str(&fmt_expr_indented(cur, next, base));
        }
    }
    s
}

/// Formatea una forma con bloque (if/while/match/block) con la indentación `base` (la de su línea).
fn fmt_expr_indented(cur: &mut Cur, e: &Expr, base: usize) -> String {
    // La condición/escrutinio se reparte relativo a ESTA línea (M189): `cur.base` debe ser `base`
    // también en posición de tail, donde nadie lo había fijado.
    let saved = cur.base;
    cur.base = base;
    let s = fmt_expr_indented_inner(cur, e, base);
    cur.base = saved;
    s
}

fn fmt_expr_indented_inner(cur: &mut Cur, e: &Expr, base: usize) -> String {
    if let Some(s) = fmt_return_expr(cur, e) {
        return s; // M220: `return e` en posición de expresión, no un bloque
    }
    match &e.kind {
        ExprKind::If { cond, then_branch, else_branch } => {
            // M298 (findings 1.27.11 #9): como sub-expresión compacta se intenta primero en UNA
            // línea; si no cabe en el ancho (medida desde la sangría del contexto: el contenedor ya
            // repartió y el operando/campo vive en su propia línea) se expande como siempre.
            let compact = std::mem::take(&mut cur.compact_if);
            if compact {
                let save = cur.i;
                let s = fmt_if_expr(cur, cond, then_branch, else_branch.as_deref(), base, true);
                if !cur.wrap || (!s.contains('\n') && indent_width(cur) + s.chars().count() <= MAX_WIDTH) {
                    return s;
                }
                cur.i = save;
            }
            fmt_if_expr(cur, cond, then_branch, else_branch.as_deref(), base, false)
        }
        // raysolve #357: un `while let` del usuario (el parser lo deja como `while (true)` con un
        // `match` de dos brazos, todo en la posición del `let`) se reemite como lo escribió.
        ExprKind::While { cond, body, label }
            if matches!(cond.kind, ExprKind::Bool(true))
                && cur.if_lets.contains(&(cond.line, cond.col))
                && body.tail.is_none()
                && matches!(body.statements.as_slice(), [Stmt { kind: StmtKind::Expr(Expr { kind: ExprKind::Match { arms, .. }, line, col }), .. }]
                    if (*line, *col) == (cond.line, cond.col) && (arms.len() == 1 || arms.len() == 2)) =>
        {
            let [Stmt { kind: StmtKind::Expr(Expr { kind: ExprKind::Match { scrutinee, arms }, .. }), .. }] = body.statements.as_slice() else {
                crate::ice!("the guard matched this shape")
            };
            let scrut = fmt_cond(cur, scrutinee, "while let  = ", cur.wrap);
            let mut s = format!("{}while let {} = {} ", label_prefix(label), fmt_pattern(cur, &arms[0].pattern), scrut);
            match &arms[0].body.kind {
                ExprKind::Block(b) => s.push_str(&fmt_block(cur, b, base)),
                _ => s.push_str(&fmt_expr(cur, &arms[0].body, 0)),
            }
            s
        }
        ExprKind::While { cond, body, label } => {
            let c = fmt_cond(cur, cond, "while (", cur.wrap);
            format!("{}while ({}) {}", label_prefix(label), c, fmt_block(cur, body, base))
        }
        ExprKind::Block(b) => fmt_block(cur, b, base),
        ExprKind::Match { scrutinee, arms } if is_if_let(cur, e) => {
            // M201: un `if let` del usuario (desazucarado por el parser a `match` de dos brazos) se
            // reemite como `if let`: `if let <patrón> = <expr> { … } [else { … } | else if …]`.
            // Como el `if` (M189, M298): uno de valor simple y suelto (`if let P = e { a } else
            // { b }`) se intenta en UNA línea y, si en la pasada de envuelto no cabe, se
            // expande; los demás, y el que es eslabón de una cadena que se expande
            // (`expand_chain`), se expanden en esa pasada con la cadena ENTERA.
            let chained = std::mem::take(&mut cur.expand_chain);
            let compact = !chained
                && matches!((&arms[0].body.kind, &arms[1].body.kind), (ExprKind::Block(a), ExprKind::Block(b)) if is_simple_branch(a) && is_simple_branch(b));
            if compact {
                let save = cur.i;
                let s = fmt_if_let(cur, e, scrutinee, arms, base, false);
                if !cur.wrap || (!s.contains('\n') && indent_width(cur) + s.chars().count() <= MAX_WIDTH) {
                    return s;
                }
                cur.i = save;
            }
            let expand = cur.wrap;
            fmt_if_let(cur, e, scrutinee, arms, base, expand)
        }
        ExprKind::Match { scrutinee, arms } => {
            let inner = INDENT.repeat(base + 1);
            let scrutinee = fmt_cond(cur, scrutinee, "match (", cur.wrap);
            let mut s = format!("match ({}) {{\n", scrutinee);
            for arm in arms {
                s.push_str(&cur.flush_before(arm.body.line, &inner)); // comentarios encima del brazo
                // El cuerpo del brazo vive en `base + 1`: una forma con bloque anidada en una sub-expresión
                // no-valor del cuerpo (`A => print(match …)`) debe indentarse desde aquí.
                let saved = cur.base;
                cur.base = base + 1;
                let body = if let Some((target, value)) = assign_arm_sugar(&arm.body) {
                    // M344: `patrón => lugar = valor,` se reemite como la escribió el usuario.
                    format!("{} = {}", fmt_expr(cur, target, 0), fmt_expr(cur, value, 0))
                } else if is_block_form(&arm.body) {
                    fmt_expr_indented(cur, &arm.body, base + 1)
                } else {
                    fmt_expr(cur, &arm.body, 0)
                };
                cur.base = saved;
                // Guarda opcional (M40.1a): `patrón if <cond> => …`.
                let guard = match &arm.guard {
                    Some(g) => format!(" if {}", fmt_expr(cur, g, 0)),
                    None => String::new(),
                };
                let line = format!("{}{}{} => {},", inner, fmt_pattern(cur, &arm.pattern), guard, body);
                s.push_str(&line);
                if !body.contains('\n') {
                    s.push_str(&cur.trailing_on(arm.body.line));
                }
                s.push('\n');
            }
            s.push_str(&INDENT.repeat(base));
            s.push('}');
            s
        }
        _ => fmt_expr(cur, e, 0),
    }
}

/// El cuerpo de un brazo `patrón => lugar = valor` (M344): el parser lo baja a un bloque con una
/// sola asignación, sin cola y con la POSICIÓN del lugar (un `{` escrito por el usuario nunca
/// comparte columna con su primera sentencia). Devuelve `(lugar, valor)` si es ese azúcar.
fn assign_arm_sugar(body: &Expr) -> Option<(&Expr, &Expr)> {
    let ExprKind::Block(b) = &body.kind else { return None };
    if b.tail.is_some() || b.statements.len() != 1 {
        return None;
    }
    let st = &b.statements[0];
    let StmtKind::Assign { target, value } = &st.kind else { return None };
    (st.line == b.line && st.col == b.col && target.line == b.line && target.col == b.col)
        .then_some((target, value))
}

fn fmt_pattern(cur: &Cur, p: &Pattern) -> String {
    match &p.kind {
        PatternKind::Wildcard => "_".to_string(),
        PatternKind::Binding(n) => n.clone(),
        PatternKind::Variant { enum_name, variant, subpatterns } => {
            if subpatterns.is_empty() {
                format!("{}.{}", enum_name, variant)
            } else {
                let bs: Vec<String> = subpatterns.iter().map(|q| fmt_pattern(cur, q)).collect(); // recursivo (M40.1c)
                format!("{}.{}({})", enum_name, variant, bs.join(", "))
            }
        }
        PatternKind::Struct { name, fields } => {
            // M40.1d: `Nombre { campo: sub, … }` (la forma corta `campo` = `campo: campo` se reimprime
            // larga, sin ambigüedad).
            let fs: Vec<String> = fields.iter()
                .map(|(f, p)| format!("{}: {}", f, fmt_pattern(cur, p)))
                .collect();
            format!("{} {{ {} }}", name, fs.join(", "))
        }
        // M310: tupla y literal.
        PatternKind::Tuple(subs) => {
            let ps: Vec<String> = subs.iter().map(|q| fmt_pattern(cur, q)).collect();
            format!("({})", ps.join(", "))
        }
        PatternKind::Literal(e) => fmt_literal_pattern(cur, e),
    }
}

/// M310: el texto de un literal en posición de patrón (sin comentarios; el `Cur` solo aporta el
/// fuente para conservar los escapes `\u{…}` también aquí, IDEAS §117).
fn fmt_literal_pattern(cur: &Cur, e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(v, r) => fmt_int(*v, *r),
        ExprKind::Float(f) => fmt_float(*f),
        ExprKind::Str(t) => fmt_string_lit(t, &mut cur.source_escapes(e.line, e.col)),
        ExprKind::Char(c) => fmt_char_lit(*c, &mut cur.source_escapes(e.line, e.col)),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Unary { op: UnaryOp::Neg, expr } => format!("-{}", fmt_literal_pattern(cur, expr)),
        _ => "_".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Literales y utilidades
// ---------------------------------------------------------------------------

/// Reproduce un flotante de forma que el lexer lo relea como flotante (siempre con `.`).
fn fmt_float(f: f64) -> String {
    let s = format!("{:?}", f); // el Debug de f64 conserva el punto decimal (3.0, no "3")
    s
}

/// Reimprime un literal entero en su base (M118). Forma canónica: prefijo en minúscula, dígitos
/// hex en mayúscula (`0xFF`, `0o755`, `0b1010`). El valor ya cabe en i64 y es no negativo (el
/// signo es un `Unary` aparte), así que `{:X}`/`{:o}`/`{:b}` bastan.
fn fmt_int(n: i64, radix: crate::token::Radix) -> String {
    use crate::token::Base;
    // M192: un literal con sufijo (o amplio: suffix 64 y sus bits en `i64`) se imprime SIN signo y
    // con su sufijo; sin sufijo, el valor es no negativo y `{}` basta.
    let body = match radix.base {
        Base::Dec => if radix.suffix.is_some() || radix.wide { (n as u64).to_string() } else { n.to_string() },
        // M273 (raystream [14]): se conservan los ceros a la izquierda escritos (`0x0D`, `0x00010000`):
        // en código de formatos el ancho fijo ES la información. `digits` = 0 (p. ej. un literal
        // sintetizado) → sin relleno.
        Base::Hex => format!("0x{:0w$X}", n as u64, w = radix.digits as usize),
        Base::Oct => format!("0o{:0w$o}", n as u64, w = radix.digits as usize),
        Base::Bin => format!("0b{:0w$b}", n as u64, w = radix.digits as usize),
    };
    // M421: los separadores `_` escritos se reemiten reagrupando desde la derecha con el tamaño del
    // último grupo (`1_000_000`, `0xFFFF_FFFF`); un agrupado irregular (`1_00_000`) se normaliza.
    let body = if radix.group > 0 { group_digits(&body, radix.group as usize) } else { body };
    match radix.suffix {
        Some(w) => format!("{}u{}", body, w),
        None => body,
    }
}

/// Inserta `_` cada `size` dígitos desde la derecha, respetando el prefijo de base (`0x`…).
fn group_digits(body: &str, size: usize) -> String {
    let (prefix, digits) = if body.len() > 2 && body.starts_with('0') && matches!(&body[1..2], "x" | "o" | "b") {
        body.split_at(2)
    } else {
        ("", body)
    };
    let chars: Vec<char> = digits.chars().collect();
    let mut out = String::from(prefix);
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && (chars.len() - i) % size == 0 {
            out.push('_');
        }
        out.push(*c);
    }
    out
}

fn escape_char(c: char, out: &mut String, in_double_quotes: bool, keep: &mut Spellings) {
    if let Some(esc) = keep.take(c) {
        out.push_str(&esc); // rayreq #258: el escape `\u{…}` tal como se escribió
        return;
    }
    match c {
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\t' => out.push_str("\\t"),
        '\r' => out.push_str("\\r"),
        '\0' => out.push_str("\\0"), // M118: NUL
        '"' if in_double_quotes => out.push_str("\\\""),
        '\'' if !in_double_quotes => out.push_str("\\'"),
        // M118: cualquier otro carácter de control se reemite como `\u{H…H}` para que el
        // literal roundtripee (nunca escupir un byte de control crudo en la fuente).
        other if other.is_control() => out.push_str(&format!("\\u{{{:X}}}", other as u32)),
        other => out.push(other),
    }
}

fn fmt_string_lit(s: &str, keep: &mut Spellings) -> String {
    let mut out = String::from("\"");
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        // Un `$` seguido de `{` en el VALOR debe re-escaparse `\$` — si no, el roundtrip del
        // formateador convertiría un `\${x}` literal en una interpolación real (fix M95).
        if c == '$' && chars.get(i + 1) == Some(&'{') {
            let _ = keep.take(c); // consume su turno: la tabla va por posición
            out.push_str("\\$");
        } else {
            escape_char(c, &mut out, true, keep);
        }
    }
    out.push('"');
    out
}

/// Reemite un string cuyo literal original era un BACKTICK (M95): la `"` es literal, el
/// `` ` `` se escapa y los saltos de línea se conservan literales (multilínea).
fn fmt_template_lit(s: &str, keep: &mut Spellings) -> String {
    let mut out = String::from("`");
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if let Some(esc) = keep.take(c) {
            out.push_str(&esc); // rayreq #258
            continue;
        }
        match c {
            '\\' => out.push_str("\\\\"),
            '`' => out.push_str("\\`"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push('\n'),
            '$' if chars.get(i + 1) == Some(&'{') => out.push_str("\\$"),
            other => out.push(other),
        }
    }
    out.push('`');
    out
}

fn fmt_char_lit(c: char, keep: &mut Spellings) -> String {
    let mut out = String::from("'");
    escape_char(c, &mut out, false, keep);
    out.push('\'');
    out
}

/// Un literal de bytes `b"…"`. Los bytes altos/no imprimibles se emiten como **`\xNN`** (el lexer los
/// acepta, M16.1a) en vez de `byte as char` —que producía un carácter Latin-1 multibyte en UTF-8 y
/// **rompía el round-trip** (el re-lexado leía otros bytes)—.
fn fmt_bytes_lit(b: &[u8]) -> String {
    let mut out = String::from("b\"");
    for &byte in b {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            b'\r' => out.push_str("\\r"),
            0x20..=0x7e => out.push(byte as char), // ASCII imprimible → tal cual
            _ => out.push_str(&format!("\\x{:02x}", byte)), // resto → escape hex
        }
    }
    out.push('"');
    out
}

/// Reindenta cada línea no vacía de `text` añadiendo `levels` niveles de sangría. Se usa para meter el
/// cuerpo de un método dentro de un `impl`.
fn indent_lines(text: &str, levels: usize) -> String {
    let pad = INDENT.repeat(levels);
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.is_empty() {
            // deja las líneas en blanco sin sangría
        } else {
            out.push_str(&pad);
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(src: &str) -> String {
        format_source(src).expect("formatea")
    }

    /// M316 (findings #82): al repartir una concatenación larga, una interpolación es UN operando —
    /// antes se reescribía como sus piezas (`+ to_string(mark)`, `+ to_string(to_string(n))`).
    #[test]
    fn a_struct_literal_with_an_if_chain_field_hugs_its_call_in_one_pass() {
        // M414 (IDEAS §113 #8): antes tardaba dos pasadas (lista repartida → literal pegado).
        let src = "struct Item {\n    name: string,\n    risk: string,\n}\n\nfn classify(xs: List<Item>, n: int, label: string) {\n    xs.push(Item { name: label, risk: if (n > 10) { \"high\" } else if (n > 5) { \"medium\" } else { \"low\" } })\n}\n";
        let once = fmt(src);
        assert!(once.contains("    xs.push(Item {\n        name: label,\n        risk: if (n > 10) {\n"), "{once}");
        assert!(once.contains("        }\n    })\n"), "{once}");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn a_wrapped_concat_keeps_its_interpolation() {
        let src = "fn main() -> int {\n    let mark = \"x\";\n    let n = 3;\n    let cached = 1;\n    print(\"  input   ${mark}${to_string(n)} tokens with a long enough tail\" + if (cached > 0) { \" (${to_string(cached)} from cache)\" } else { \"\" });\n    0\n}\n";
        let out = fmt(src);
        assert!(out.contains("        \"  input   ${mark}${to_string(n)} tokens with a long enough tail\"\n            + if (cached > 0)"), "{out}");
        assert!(!out.contains("to_string(to_string"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// M316 (findings #88): `json.obj()` es una llamada de módulo importado: al repartir la cadena se
    /// queda en la línea del receptor; y un comentario tras un elemento interior de un arreglo lo
    /// reparte (antes el comentario saltaba detrás del `;`).
    #[test]
    fn module_calls_stay_with_their_receiver_and_interior_comments_split_the_list() {
        let src = "import std/json;\nfn main() -> int {\n    let xs = [1, // sobre el uno\n        2];\n    let o = json.obj().field(\"k\", 1).field(\"longer_name_here\", \"value\").field(\"third\", true).render();\n    print(o);\n    0\n}\n";
        let out = fmt(src);
        assert!(out.contains("    let xs = [\n        1,  // sobre el uno\n        2\n    ];\n"), "{out}");
        assert!(out.contains("    let o = json.obj()\n        .field(\"k\", 1)\n"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Un receptor que NO es módulo sigue partiendo en el primer eslabón.
        let src2 = "fn main() -> int {\n    let o = builder.obj().field(\"k\", 1).field(\"longer_name_here\", \"value\").field(\"third\", true).render();\n    0\n}\n";
        assert!(fmt(src2).contains("    let o = builder\n        .obj()\n"), "{}", fmt(src2));
    }

    /// M311: los alias de tipo son estables (con `pub`, genéricos y doc-comment).
    #[test]
    fn type_alias_roundtrip() {
        let src = "/// A pair.\npub type Pair<T> = (T, T);\n\ntype Handler = fn(int) -> string;\n\nfn main() { }\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt("type   Id=int ;\nfn main() {}\n"), "type Id = int;\n\nfn main() { }\n");
    }

    /// M310: los patrones de tupla y literales (incluido el negativo y el string) son estables.
    #[test]
    fn tuple_and_literal_patterns_roundtrip() {
        let src = "fn f(t: (int, string), n: int) -> int {\n    match (t) {\n        (0, \"a\") => 1,\n        (-1, s) => 2,\n        (n, _) => n,\n    }\n}\n";
        assert_eq!(fmt(src), src);
        let src2 = "fn g(c: char, b: bool) -> int {\n    match ((c, b)) {\n        ('a', true) => 1,\n        (_, false) => 0,\n        _ => 2,\n    }\n}\n";
        assert_eq!(fmt(src2), src2);
    }

    #[test]
    fn extern_platform_names_roundtrip_and_keep_their_own_block() {
        // M417: los nombres por plataforma son parte de la identidad del bloque y se reemiten en orden.
        let src = "extern \"z\" windows \"zlib1\" linux \"z\" {\n    fn zlibVersion() -> Option<string>;\n}\n\nextern \"z\" {\n    fn crc32(c: u64, b: bytes, n: int) -> u64;\n}\n\nfn main() -> int {\n    0\n}\n";
        assert_eq!(fmt(src), src);
    }

    #[test]
    fn extern_blocking_roundtrips_and_does_not_merge_with_plain_blocks() {
        // Un bloque `extern "c" blocking { … }` conserva su marca al reformatear, y NO se fusiona
        // con un bloque normal de la MISMA librería (la reagrupación es por (lib, blocking)).
        let src = "extern \"c\" blocking {\n    fn sleep(s: int) -> int;\n}\n\nextern \"c\" {\n    fn abs(x: int) -> int;\n}\n\nfn main() -> int {\n    0\n}\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
    }

    /// M280 (raystream [22]): una comilla dentro de una interpolación no "cierra" la cadena, así que el
    /// `//` de una URL anidada no es un comentario: antes fmt duplicaba el resto de la línea como
    /// comentario trailing en CADA pasada (corrompía el fuente en silencio).
    #[test]
    fn nested_interpolation_with_a_url_is_not_a_comment() {
        let src = "fn tag(s: string) -> string {\n    s\n}\n\nfn main() -> int {\n    let origin: string = \"127.0.0.1:8080\";\n    print(\"latencia: ${tag(\"http://${origin}/api\")} ms\");\n    print(`t: ${tag(\"http://${origin}/x\")}`);  // real\n    0\n}\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
    }

    /// M282 (ray-sublime §99): un escape de control dentro de una cadena INTERPOLADA (o un template)
    /// se reemite como escape, no como el byte crudo — antes `"${a}\u{1}${b}"` salía con un 0x01 en
    /// la fuente y el archivo dejaba de ser texto (`grep` lo omitía en silencio). La cadena simple ya
    /// lo hacía bien (`escape_char`); el camino de `fmt_interp` no.
    #[test]
    fn control_escapes_survive_inside_interpolations() {
        let src = "fn main() -> int {\n    let a: string = \"x\";\n    let k: string = \"${a}\\u{1}${a}\\0\\u{7F}\";\n    let t: string = `${a}\\u{1B}[0m\nq`;\n    print(k.len() + t.len());\n    0\n}\n";
        let out = fmt(src);
        assert!(out.contains("\"${a}\\u{1}${a}\\0\\u{7F}\""), "{out}");
        assert!(out.contains("${a}\\u{1B}[0m"), "{out}");
        assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "sin bytes de control crudos:\n{out:?}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    #[test]
    fn digit_separators_are_preserved_and_regrouped() {
        // M421: el agrupado escrito se conserva (reagrupando desde la derecha con el último grupo).
        let src = "fn main() -> int {\n    let a = 1_000_000;\n    let b = 0xFFFF_FFFF;\n    let c = 0b1010_0101;\n    let d = 2_000u32;\n    a\n}\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt("fn main() -> int {\n    1_00_000\n}\n"), "fn main() -> int {\n    100_000\n}\n");
    }

    #[test]
    fn base_prefixed_literals_are_preserved() {
        // M118: el fmt NO canoniza a decimal — reemite la base en que se escribió el literal.
        let src = "fn main() -> int {\n    let mask = 0xFF;\n    let mode = 0o755;\n    let bits = 0b1010;\n    let dec = 42;\n    mask + mode + bits + dec\n}\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
    }

    #[test]
    fn control_char_escapes_roundtrip() {
        // M118: `\0` y otros controles se reemiten escapados (nunca un byte crudo en la fuente).
        let src = "fn main() -> int {\n    let z = '\\0';\n    let s = \"a\\0b\";\n    print(s);\n    z as int\n}\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
    }

    #[test]
    fn backticks_are_preserved() {
        // M95: el fmt reemite un backtick como backtick (comillas literales, multilínea, `${}`).
        let src = "fn main() -> int {\n    print(`{\"id\": ${1 + 2}}`);\n    let d = `a\nb`;\n    print(d);\n    0\n}\n";
        assert_eq!(fmt(src), src);
        // Y un `\${` literal en un string PLANO sobrevive al roundtrip (fix M95).
        let plain = "fn main() -> int {\n    print(\"precio \\${USD}\");\n    0\n}\n";
        assert_eq!(fmt(plain), plain);
    }

    #[test]
    fn interpolation_is_never_wrapped() {
        // Lo de dentro de `${…}` es TEXTO del literal: repartirlo mete saltos de línea y sangría en la
        // cadena que el programa produce. Un template multilínea rebasa siempre el umbral, así que la
        // segunda pasada llegaba aquí con `force` puesto y partía la primera llamada interpolada.
        let src = "fn hsl(h: int, s: int, l: int) -> string {\n    to_string(h) + to_string(s) + to_string(l)\n}\n\nfn svg(key: string) -> string {\n    let hue = 10;\n    `<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\" preserveAspectRatio=\"xMidYMid slice\">\n  <stop id=\"bg-${key}\" stop-color=\"${hsl(hue, 62, 76)}\"/>\n</svg>`\n}\n";
        assert_eq!(fmt(src), src, "el `${{…}}` se reemite intacto");
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
        // Igual en un string PLANO de una línea, donde un salto ni siquiera relexaría. Aquí el
        // `print(…)` SÍ reparte su argumento (eso es formato legítimo, fuera del literal); lo que no
        // puede es tocar el interior del `${…}`.
        let plain = "fn f(a: int, b: int, c: int) -> int {\n    a + b + c\n}\n\nfn main() -> int {\n    print(\"un texto largo de relleno para rebasar holgadamente el umbral de cien columnas: ${f(1, 2, 3)} fin\");\n    0\n}\n";
        let out = fmt(plain);
        assert!(out.contains("${f(1, 2, 3)}"), "la interpolación queda intacta: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    #[test]
    fn comments_keep_their_place() {
        // Tres formas en que un comentario se movía de sitio (destapadas al dejar el repo fmt-clean):
        // (1) el blanco que separa un banner de sección del ítem de abajo se comía, y el banner pasaba
        // a leerse como su doc; (2) el trailing de un CAMPO de struct se volcaba tras el `}` —donde
        // queda como doc del ítem siguiente—, porque los campos no llevaban línea en el AST; (3) el
        // trailing de la FIRMA de una `fn` bajaba al interior del cuerpo, lo que además mueve su línea
        // (y hay marcas que dependen de ella, como el `// es-ok` de la política de nombres).
        let src = "// Banner de sección.\n\nstruct P {\n    name: string,\n    owner: string,  // vacío si no está reclamado\n}\n\nfn f(x: int) -> int {  // es-ok\n    x\n}\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
        // Y el blanco ENTRE dos bloques de comentario sueltos tampoco los fusiona.
        let two = "// Uno.\n\n// Dos.\nfn main() -> int {\n    0\n}\n";
        assert_eq!(fmt(two), two);
    }

    #[test]
    fn preserves_doc_trailing_and_standalone() {
        let src = "/// Documenta.\nfn f(x: int) -> int {\n  let y = x * 2;   // el double\n  // resultado\n  y\n}\n";
        let out = fmt(src);
        assert!(out.contains("/// Documenta."), "doc comment: {out}");
        assert!(out.contains("let y = x * 2;  // el double"), "trailing: {out}");
        assert!(out.contains("    // resultado"), "suelto en el body: {out}");
    }

    #[test]
    fn fn_anonymous_as_argument_indents_body() {
        // Regresión: `spawn(fn() { … })` como sentencia — el cuerpo va un nivel más adentro que la
        // llamada y el `});` alinea con ella (antes el cuerpo se quedaba al nivel de la llamada y el
        // cierre en la columna 0).
        let src = "fn main() -> int {\n    spawn(fn() {\n        work(1);\n    });\n    0\n}\n";
        let out = fmt(src);
        assert!(out.contains("    spawn(fn() {\n        work(1);\n    });"), "body a +1, cierre alineado: {out:?}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Anidado: `scope(fn() { spawn(fn() { … }) })`.
        let nested = "fn main() -> int {\n    scope(fn() {\n        spawn(fn() {\n            send(ch, 7);\n        });\n    });\n    0\n}\n";
        assert_eq!(fmt(nested), nested, "función anónima anidada, idempotente: {:?}", fmt(nested));
    }

    /// M220: `return e` en posición de expresión se conserva (no se reescribe como bloque), y como
    /// cola de un bloque queda canónico con `;`.
    #[test]
    fn keeps_return_as_an_expression() {
        let src = "fn f(o: Option<int>) -> int {\n    let v = match (o) {\n        Option.Some(x) => x,\n        Option.None => return 0 - 1,\n    };\n    v\n}\n\nfn g(b: bool) -> int {\n    let s = if (b) { 1 } else { return 99 };\n    s\n}\n";
        let out = fmt(src);
        assert!(out.contains("        Option.None => return 0 - 1,\n"), "{out}");
        assert!(out.contains("else { return 99; }") || out.contains("else {\n        return 99;\n    }"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// M300 (IDEAS §97 #2): `break`/`continue` en posición de expresión se conservan como se
    /// escribieron (no se reescriben como `{ break; }`).
    #[test]
    fn keeps_break_and_continue_as_expressions() {
        let src = "fn f(xs: [Result<int, string>]) -> int {\n    var total = 0;\n    for r in xs {\n        let v = match (r) {\n            Result.Ok(v) => v,\n            Result.Err(_) => break,\n        };\n        if (v < 0) { continue; }\n        total = total + v;\n    }\n    total\n}\n";
        let out = fmt(src);
        assert!(out.contains("            Result.Err(_) => break,\n"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        let src2 = "fn main() {\n    var i = 0;\n    while (i < 5) {\n        i = i + 1;\n        let _ = if (i == 2) { continue } else { i };\n    }\n}\n";
        // Como cola de un bloque queda canónico con `;` (igual que `return e`, M220).
        let out2 = fmt(src2);
        assert!(out2.contains("if (i == 2) {\n            continue;\n        } else {"), "{out2}");
        assert_eq!(fmt(&out2), out2, "idempotente");
    }

    /// M308: las etiquetas de bucle y de `break`/`continue` se conservan.
    #[test]
    fn keeps_loop_labels() {
        let src = "fn main() {\n    var n = 0;\n    rows: for i in 0..3 {\n        inner: while (n < 10) {\n            n = n + 1;\n            if (n == 2) {\n                continue rows;\n            }\n            let _ = if (n == 5) {\n                break rows;\n            } else { n };\n            break inner;\n        }\n    }\n}\n";
        let out = fmt(src);
        assert_eq!(out, src, "etiquetas intactas: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// M309 (findings #43): un `const` arreglo que no cabe se reparte como una sentencia, y un
    /// literal de struct con campos-closure se reparte un campo por línea (los cuerpos bajo su campo).
    #[test]
    fn long_const_arrays_and_struct_literals_with_closures_wrap() {
        let src = "const VOICES: [string] = [\"alpha\", \"bravo\", \"charlie\", \"delta\", \"echo\", \"foxtrot\", \"golf\", \"hotel\", \"india\", \"juliett\", \"kilo\", \"lima\"];\n";
        let out = fmt(src);
        assert!(out.starts_with("const VOICES: [string] = [\n    \"alpha\",\n"), "{out}");
        for l in out.lines() {
            assert!(l.chars().count() <= MAX_WIDTH, "linea de {} cols: {l:?}", l.chars().count());
        }
        assert_eq!(fmt(&out), out, "idempotente");
        let src2 = "struct Dialogs {\n    available: bool,\n    save: fn(string) -> bool,\n    open: fn(string) -> bool,\n}\n\nfn main() {\n    let d = Dialogs { available: true, save: fn(p: string) -> bool { print(p); print(p.len()); true }, open: fn(p: string) -> bool { print(p); print(p.len()); false } };\n    print(d.available);\n}\n";
        let out2 = fmt(src2);
        assert!(out2.contains("    let d = Dialogs {\n        available: true,\n        save: fn(p: string) -> bool {\n            print(p);\n"), "{out2}");
        assert_eq!(fmt(&out2), out2, "idempotente");
    }

    /// M298 (findings 1.27.11 #9): un `if` de valor como OPERANDO de una concatenación larga o como
    /// VALOR de un campo de struct se queda en una línea; el reparto lo hace la cadena de `+` (un
    /// operando por línea) o la lista de campos (uno por línea). Antes las ramas se expandían y
    /// quedaban `} else {` en medio de la cadena / de los campos.
    #[test]
    fn a_compact_if_inside_a_long_concatenation_or_struct_literal_stays_on_one_line() {
        let src = "struct Link {\n    name: string,\n    send_dir: int,\n    recv_dir: int,\n}\n\nfn main() {\n    let n = 3;\n    let x = \"zzz\";\n    let c = true;\n    let s = to_string(n) + \" \" + if (n == 1) { \"elemento seleccionado\" } else { \"elementos seleccionados\" } + \" · \" + x + \" · \" + x;\n    let l = Link { name: \"n\", send_dir: if (c) { 1 } else { 2 }, recv_dir: if (c) { 3 } else { 4 }, extra: 0 };\n    print(s);\n    print(l.send_dir);\n}\n";
        let out = fmt(src);
        for l in out.lines() {
            assert!(l.chars().count() <= MAX_WIDTH, "linea de {} cols: {l:?}", l.chars().count());
        }
        assert!(out.contains("        + if (n == 1) { \"elemento seleccionado\" } else { \"elementos seleccionados\" }\n        + \" · \"\n"), "operando en una linea: {out}");
        assert!(out.contains("        send_dir: if (c) { 1 } else { 2 },\n        recv_dir: if (c) { 3 } else { 4 },\n"), "campo en una linea: {out}");
        assert!(!out.contains("} else {\n"), "sin ramas expandidas: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // La forma YA estropeada (ramas expandidas en medio de la cadena) converge a la compacta.
        let messy = "fn main() {\n    let n = 3;\n    let x = \"zzz\";\n    let s = to_string(n)\n        + \" \" + if (n == 1) {\n        \"elemento seleccionado\"\n    } else {\n        \"elementos seleccionados\"\n    } + \" · \" + x + \" · \" + x;\n    print(s);\n}\n";
        let out2 = fmt(messy);
        assert!(out2.contains("        + if (n == 1) { \"elemento seleccionado\" } else { \"elementos seleccionados\" }\n"), "{out2}");
        assert_eq!(fmt(&out2), out2, "idempotente");
        // Un `if` de valor en posición de SENTENCIA (`let x = if …`) no cambia: sigue expandiéndose.
        let stmt = "fn main() {\n    let c = true;\n    let v = if (c) {\n        1\n    } else {\n        2\n    };\n    print(v);\n}\n";
        assert_eq!(fmt(stmt), stmt);
    }

    /// M201 (feedback 22 de ray-remote): `if let` se conserva — con `else`, con `else if` encadenado,
    /// sin `else`, y como valor de un `let`. Un `match` escrito por el usuario sigue siendo `match`.
    #[test]
    fn keeps_if_let_instead_of_rewriting_it_as_match() {
        let src = "fn f() -> Result<int, string> {\n    Result.Ok(1)\n}\n\nfn main() -> int {\n    if let Result.Err(e) = f() {\n        print(e);\n    }\n    if let Result.Ok(v) = f() {\n        print(v);\n    } else {\n        print(\"no\");\n    }\n    if let Result.Ok(v) = f() {\n        print(v);\n    } else if let Result.Err(e) = f() {\n        print(e);\n    } else {\n        print(\"?\");\n    }\n    let n = if let Result.Ok(v) = f() { v } else { 0 };\n    match (f()) {\n        Result.Ok(v) => print(v),\n        _ => print(\"err\"),\n    }\n    n\n}\n";
        let out = fmt(src);
        assert_eq!(out, src, "if let intacto: {out}");
        assert!(!out.contains("match (f()) {\n        Result.Err"), "no reescribe if let como match: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// M201: la firma se mide como la LÍNEA que sale (sangría + ` {`), no como la cabecera pelada —
    /// una de 99 columnas salía a 101, una más que el propio límite.
    #[test]
    fn a_signature_that_would_reach_101_columns_is_split() {
        let src = "fn build_response_for_client(connection_identifier_number: int, negotiated_encodings: [int]) -> int {\n    0\n}\n";
        let flat = src.lines().next().unwrap();
        assert!(flat.chars().count() > MAX_WIDTH, "el caso mide {} columnas", flat.chars().count());
        let out = fmt(src);
        for l in out.lines() {
            assert!(l.chars().count() <= MAX_WIDTH, "linea de {} cols: {l:?}", l.chars().count());
        }
        assert!(out.starts_with("fn build_response_for_client(\n    connection_identifier_number: int,\n"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// M104 — un `from … import` que pasa de MAX_WIDTH se envuelve a un nombre por línea; el que cabe
    /// se queda en una. Se mide la línea renderizada completa, no el nº de nombres.
    #[test]
    fn wraps_a_long_from_import_one_name_per_line() {
        let long = "from web/framework import new_app, GET, POST, listen_graceful, static_files_cached, \
                    not_found, log_requests, after, cors, html;\nfn main() -> int { 0 }\n";
        let out = fmt(long);
        assert!(out.starts_with("from web/framework import\n    new_app,\n    GET,\n"), "envuelto: {out:?}");
        assert!(out.contains("    html;\n"), "el ultimo nombre cierra con ';' y SIN coma final: {out:?}");
        assert!(!out.contains(",\n;"), "sin coma final colgando el ';': {out:?}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Ninguna línea del resultado pasa del ancho máximo.
        for l in out.lines() {
            assert!(l.chars().count() <= MAX_WIDTH, "linea de {} cols: {l:?}", l.chars().count());
        }
    }

    /// La vía del LSP (`format_source_with_indent`) reajusta la sangría del envuelto a la unidad del
    /// editor: el canónico indenta con 4 espacios, así que el reindent lo reescribe con `unit`.
    #[test]
    fn reindents_a_wrapped_import_for_the_editor_unit() {
        let src = "from web/framework import new_app, GET, POST, listen_graceful, static_files_cached, \
                   not_found, log_requests, after, cors, html;\nfn main() -> int { 0 }\n";
        let out = super::format_source_with_indent(src, "  ").expect("formatea");
        assert!(out.contains("from web/framework import\n  new_app,\n  GET,\n"), "sangria de 2: {out:?}");
    }

    /// M105 — una cadena de métodos que no cabe en MAX_WIDTH se reparte a un eslabón por línea, un nivel
    /// por debajo de la sentencia; el receptor se queda donde está y el cierre se pega al último eslabón.
    #[test]
    fn wraps_a_long_method_chain_one_link_per_line() {
        let src = "fn f(o: string, k: string, v: string) -> string { o }\n\
                   fn main() {\n\
                   \x20   let x = \"\".f(\"aaaaaaaaaaaa\", \"bbbbbbbbbbbb\").f(\"cccccccccccc\", \"dddddddddddd\").f(\"eeeeeeeeeeee\", \"ffffffff\");\n\
                   \x20   print(x);\n\
                   }\n";
        let out = fmt(src);
        assert!(out.contains("let x = \"\"\n        .f(\"aaaaaaaaaaaa\""), "receptor + eslabon a +1: {out}");
        assert!(out.contains(".f(\"eeeeeeeeeeee\", \"ffffffff\");"), "el cierre se pega al ultimo: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
        for l in out.lines() {
            assert!(l.chars().count() <= MAX_WIDTH, "linea de {} cols: {l:?}", l.chars().count());
        }
    }

    /// M106 — una **lista delimitada** que no cabe se reparte a un elemento por línea y cierra su
    /// delimitador en LÍNEA PROPIA (a diferencia del import y de la cadena, que no tienen delimitador
    /// propio). Sin coma final. Las listas anidadas se reparten cada una un nivel más adentro.
    #[test]
    fn wraps_call_arguments_with_the_closer_on_its_own_line() {
        let src = "fn g(a: int) -> int { a }\n\
                   fn h(a: int) -> int { a }\n\
                   fn r(a: int, b: int, c: int, d: int, e: int, f: int, g: int, h: int, i: int) -> int { a }\n\
                   fn main() {\n\
                   \x20   print(g(h(r(1111111111, 2222222222, 3333333333, 4444444444, 5555555555, 6666666666, 7777777777, 8888888888, 9999999999))));\n\
                   }\n";
        let out = fmt(src);
        assert!(out.contains("            r(\n"), "la lista anidada se reparte un nivel mas adentro: {out}");
        assert!(out.contains("                    1111111111,\n"), "un elemento por linea: {out}");
        assert!(out.contains("9999999999\n                )"), "sin coma final: {out}");
        assert!(out.contains("\n                )\n"), "el cierre en linea propia: {out}");
        assert!(out.contains("    print(\n"), "se reparte de fuera adentro: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// M323 (ray808 #10): un comentario trailing antes del ÚLTIMO elemento de un arreglo (varios
    /// elementos en esa línea) vuelve a ese elemento, también en una `const`; y es idempotente.
    #[test]
    fn a_trailing_comment_before_the_last_element_stays_with_it() {
        let src = "const A: [int] = [0, 10, // the last one\n    25];\n\nfn main() {\n    let b = [1, 2, // last\n        3];\n    print(A.len() + b.len());\n}\n";
        let want = "const A: [int] = [\n    0,\n    10,  // the last one\n    25\n];\n\nfn main() {\n    let b = [\n        1,\n        2,  // last\n        3\n    ];\n    print(A.len() + b.len());\n}\n";
        let out = format_source(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format_source(&out).unwrap(), want, "idempotente");
        // Una const plana con su comentario, como antes; y un comentario tras el `[` de apertura de
        // una que cabe en una línea no es de ningún elemento: se aplana y el comentario sigue al `;`.
        let flat = "const B: [int] = [1, 2];  // pair\n";
        assert_eq!(format_source(flat).unwrap(), flat);
        // M324: …y con el primer elemento en la línea siguiente, el comentario anota la lista y se
        // queda pegado a la apertura (la lista sigue repartida, como estaba).
        let open = "const C: [int] = [  // opening\n    1,\n    2\n];\n";
        assert_eq!(format_source(open).unwrap(), open);
        assert_eq!(format_source("const C: [int] = [1,  // one\n    2];\n").unwrap(), "const C: [int] = [\n    1,  // one\n    2\n];\n");
    }

    /// M324 (ray808 #10, segunda pasada): un comentario en LÍNEA PROPIA dentro de un literal que
    /// cabría en una línea se quedaba fuera (tras el `;`); ahora la lista se reparte y el
    /// comentario va encima de su elemento — también en argumentos y campos de struct.
    #[test]
    fn an_own_line_comment_inside_a_list_stays_above_its_element() {
        let src = "struct P { x: int, y: int }\nfn main() {\n    let c = [1, 2,\n        // last\n        3];\n    let p = P {\n        // first\n        x: 1,\n        y: 2 };\n    print(c.len() + p.x);\n}\n";
        let want = "struct P {\n    x: int,\n    y: int,\n}\n\nfn main() {\n    let c = [\n        1,\n        2,\n        // last\n        3\n    ];\n    let p = P {\n        // first\n        x: 1,\n        y: 2\n    };\n    print(c.len() + p.x);\n}\n";
        let out = format_source(src).unwrap();
        assert_eq!(out, want);
        assert_eq!(format_source(&out).unwrap(), want, "idempotente");
        // Sin comentarios dentro, una lista que cabe sigue plana.
        let flat = "fn main() {\n    let c = [1, 2, 3];\n    print(c.len());\n}\n";
        assert_eq!(format_source(flat).unwrap(), flat);
    }

    #[test]
    fn wraps_array_and_struct_literals() {
        let arr = "fn main() { let a = [111111111, 222222222, 333333333, 444444444, 555555555, 666666666, 777777777, 888888888]; print(a.len()); }\n";
        let out = fmt(arr);
        assert!(out.contains("let a = [\n        111111111,"), "arreglo repartido: {out}");
        assert!(out.contains("\n    ];"), "el ']' cierra en linea propia: {out}");
        assert_eq!(fmt(&out), out, "idempotente");

        let st = "struct C { host: string, port: int, timeout_ms: int, retries: int }\n\
                  fn main() { let c = C { host: \"un-host-bastante-largo.example.com\", port: 8080, timeout_ms: 30000, retries: 5 }; print(c.port); }\n";
        let out = fmt(st);
        assert!(out.contains("let c = C {\n        host: "), "literal de struct repartido: {out}");
        assert!(out.contains("\n    };"), "el '}}' cierra en linea propia: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// Los parámetros de una firma larga se reparten igual, y el cuerpo se EXPANDE: `) -> T { x }`
    /// tras seis líneas de parámetros se lee mal.
    #[test]
    fn wraps_long_parameter_lists_and_expands_the_body() {
        let src = "fn handle(conn: int, frame: string, featured: [string], rail: string, limit: int, offset: int) -> string { rail }\n\
                   fn main() { print(handle(1, \"a\", [\"b\"], \"c\", 1, 2)); }\n";
        let out = fmt(src);
        assert!(out.starts_with("fn handle(\n    conn: int,\n"), "parametros repartidos: {out}");
        assert!(out.contains("\n) -> string {\n    rail\n}"), "cierre en linea propia y cuerpo expandido: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// La excepción de M105 sigue viva: una llamada con UN argumento que es cadena mantiene la forma
    /// compacta en vez de repartir además la lista de argumentos.
    #[test]
    fn a_sole_chain_argument_keeps_the_compact_form() {
        let src = "fn o() -> string { \"\" }\n\
                   fn f(o: string, k: string, v: string) -> string { o }\n\
                   fn r(o: string) -> string { o }\n\
                   fn main() { print(r(o().f(\"aaaaaaaaaaaa\", \"bbbbbbbbbbbb\").f(\"cccccccccccc\", \"dddddddddddd\").f(\"eeeeeeee\", \"ffffffff\"))); }\n";
        let out = fmt(src);
        assert!(out.contains("r(o()\n"), "el receptor se queda pegado a la llamada: {out}");
        assert!(!out.contains("r(\n"), "no se reparte tambien la lista de argumentos: {out}");
    }

    /// raynative #520: una línea del cuerpo que no cabe (y no se puede partir) no parte la
    /// cabecera del `for`, que sí cabe; una cabecera que no cabe se sigue partiendo.
    #[test]
    fn an_overflowing_body_does_not_split_a_for_header_that_fits() {
        let src = "import std/ui;\n\nstruct App {\n    window: int,\n}\n\nfn drain(app: App) -> [string] { [] }\n\nfn flush(app: App) {\n    for ev in drain(app) {\n        if let Result.Err(err) = ui.eval_js(app.window, \"window.onNative && window.onNative(\" + ev + \")\") {\n            eprint(\"x\");\n        }\n    }\n}\n";
        let out = fmt(src);
        assert_eq!(out, src);
        let long = "fn pick(first_argument: int, second_argument: int, third_argument: int) -> [int] { [] }\n\nfn main() {\n    for value in pick(100000000000000, 200000000000000, 300000000000000, 400000000000000, 500000000000000) {\n        print(value);\n    }\n}\n";
        let out = fmt(long);
        assert!(out.contains("for value in pick(\n"), "{out}");
        for l in out.lines() {
            assert!(l.chars().count() <= MAX_WIDTH, "linea de {} cols: {l:?}", l.chars().count());
        }
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// Un argumento que YA es multilínea por su cuenta (una closure) no dispara el reparto de la
    /// lista: `spawn(fn() { … })` se sigue emitiendo como siempre.
    #[test]
    fn a_closure_argument_does_not_wrap_the_argument_list() {
        let src = "fn main() -> int {\n    spawn(fn() {\n        work(1);\n    });\n    0\n}\n";
        let out = fmt(src);
        assert!(out.contains("spawn(fn() {"), "la closure sigue pegada al parentesis: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// El reparto se decide POR SENTENCIA: una sentencia dentro del cuerpo de una closure-argumento se
    /// mide sola. Heredar el estado del padre la repartía sin necesidad y el formateador oscilaba.
    #[test]
    fn a_statement_inside_a_closure_argument_is_measured_on_its_own() {
        let src = "fn serve(host: string, port: int, drain: int, on_open: fn(int) -> int, on_data: fn(int)) -> int { port }\n\
                   fn main() -> int {\n\
                   \x20   serve(\"un-host-bastante-largo.example.com\", 8080, 30000, fn(c: int) -> int {\n\
                   \x20       c\n\
                   \x20   }, fn(c: int) {\n\
                   \x20       print(c);\n\
                   \x20   })\n\
                   }\n";
        let out = fmt(src);
        assert!(!out.contains("        c\n        )"), "la sentencia interior no se reparte: {out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// Una cadena `if … else if …` de una sola línea que pasa de MAX_WIDTH **converge**: el
    /// formateador no puede repartirla (es una forma con bloque, no una lista), así que la deja como
    /// está. El bug que esto guarda: el "repártete sí o sí" de la sentencia se colaba dentro de los
    /// bloques y expandía el `Option.Some(x)` de la primera rama — y en la pasada siguiente el de la
    /// segunda, y así sucesivamente.
    #[test]
    fn a_long_one_line_if_chain_converges() {
        let src = "fn un(e: char) -> Option<string> {\n\
                   \x20   if (e == 'a') { Option.Some(\"a\") } else if (e == 'b') { Option.Some(\"b\") } else if (e == 'c') { Option.Some(\"c\") } else { Option.None }\n\
                   }\n";
        let out = fmt(src);
        assert_eq!(fmt(&out), out, "idempotente");
        // M189: una cadena que no cabe se expande ENTERA (antes se conservaban las ramas inline y la
        // línea quedaba de 150 columnas). Ver `if_chain_that_does_not_fit_expands_all_branches`.
        assert!(out.contains("} else if (e == 'b') {\n        Option.Some(\"b\")\n    }"), "{out}");
    }

    /// Una cadena que CABE se queda en una línea, y una de un solo eslabón nunca se reparte (no hay nada
    /// que repartir) aunque la línea sea larga.
    #[test]
    fn keeps_a_short_chain_inline() {
        let src = "fn main() { let s = \"  x  \"; print(s.trim().to_lower()); }\n";
        assert!(fmt(src).contains("print(s.trim().to_lower());"), "{:?}", fmt(src));
    }

    /// El envuelto NO toca el azúcar: un pipeline `|>` se reemite como pipeline, no como cadena repartida
    /// (se comprueba antes, en `fmt_expr`).
    #[test]
    fn does_not_wrap_a_pipeline_as_a_chain() {
        let src = "fn a(x: int) -> int { x }\nfn b(x: int) -> int { x }\n\
                   fn main() { let averyveryverylongname = 1; print(averyveryverylongname |> a |> b |> a |> b |> a |> b |> a); }\n";
        let out = fmt(src);
        assert!(out.contains("|>"), "el pipeline se preserva: {out}");
        assert!(!out.contains("\n        .a("), "no se reparte como cadena: {out}");
    }

    #[test]
    fn keeps_a_short_from_import_on_one_line() {
        let src = "from std/json import obj, field, list;\nfn main() -> int { 0 }\n";
        assert!(fmt(src).starts_with("from std/json import obj, field, list;\n"), "{:?}", fmt(src));
        // También se colapsa el que el autor escribió en varias líneas pero cabe en una (canónico).
        let multi = "from std/json import\n    obj,\n    field,\n    list;\nfn main() -> int { 0 }\n";
        assert!(fmt(multi).starts_with("from std/json import obj, field, list;\n"), "{:?}", fmt(multi));
    }

    /// La coma final la ACEPTA el parser (para quien la escriba a mano), pero el formateador no la
    /// emite: sin llaves que cierren, el `;` quedaría colgando en su propia línea.
    #[test]
    fn accepts_but_does_not_emit_a_trailing_comma() {
        let src = "from std/json import\n    obj,\n    field,\n;\nfn main() -> int { 0 }\n";
        assert!(fmt(src).starts_with("from std/json import obj, field;\n"), "{:?}", fmt(src));
    }

    /// El comentario trailing de un import ENVUELTO va tras `import`, en la primera línea: al
    /// re-formatear vuelve a ser el trailing de esa misma línea (si fuera al final, se relocalizaría).
    #[test]
    fn keeps_the_trailing_comment_of_a_wrapped_import() {
        let src = "from web/framework import new_app, GET, POST, listen_graceful, static_files_cached, \
                   not_found, log_requests, after, cors, html;  // el router\nfn main() -> int { 0 }\n";
        let out = fmt(src);
        assert!(out.starts_with("from web/framework import  // el router\n"), "trailing en la cabeza: {out:?}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    #[test]
    fn preserves_comments_between_variantes() {
        let src = "enum Color {\n  Rojo,   // primario\n  // el ultimo\n  Azul,\n}\nfn main() -> int { 0 }\n";
        let out = fmt(src);
        assert!(out.contains("Rojo,  // primario"), "trailing de variant: {out}");
        assert!(out.contains("    // el ultimo"), "suelto between variantes: {out}");
    }

    #[test]
    fn preserves_comment_in_match_branch() {
        let src = "enum E { A, B }\nfn f(e: E) -> int {\n  match (e) {\n    E.A => 1,   // case A\n    E.B => 2,\n  }\n}\nfn main() -> int { 0 }\n";
        let out = fmt(src);
        assert!(out.contains("case A"), "comment en branch: {out}");
    }

    #[test]
    fn no_comment_is_lost() {
        // Cuenta las líneas de comentario de entrada y de salida: no debe faltar ninguna.
        let src = "// a\n// b\nfn f() -> int {\n  // c\n  let x = 1;  // d\n  x\n}\n// e\n";
        let out = fmt(src);
        let count = |s: &str| s.lines().filter(|l| l.trim_start().starts_with("//")).count();
        // 'd' es trailing (no cuenta como línea de solo comentario en la salida) → se cuenta aparte.
        assert!(out.contains("// d"), "trailing preservado");
        assert_eq!(count(src), count(&out) + /* d es trailing en ambos */ 0 + 1 - 1,
            "in={} out={}\n{out}", count(src), count(&out));
    }

    #[test]
    fn idempotent_with_comments() {
        let src = "// header\n\n/// doc\nfn f(x: int) -> int {\n  let y = x;  // t\n  // suelto\n  y\n}\n";
        let a = fmt(src);
        assert_eq!(a, fmt(&a), "fmt(fmt(x)) == fmt(x)");
    }

    #[test]
    fn consecutive_imports_without_blank_line() {
        let src = "import a/b;\nimport c/d as x;\nfrom e import f;\nfn main() -> int { 0 }\n";
        let out = fmt(src);
        // Los tres imports quedan agrupados (sin blancos entre ellos)…
        assert!(out.contains("import a/b;\nimport c/d as x;\nfrom e import f;"), "{out:?}");
        // …pero sí hay un blanco antes de la función.
        assert!(out.contains("from e import f;\n\nfn main"), "blanco antes de fn: {out:?}");
    }

    #[test]
    fn comment_before_close_stays_inside() {
        // Un comentario tras la última sentencia, antes del `}`, se acota al bloque (ya no se reubica
        // tras el `}`). Con blanco previo, se conserva. Y un bloque vacío con solo un comentario lo mantiene.
        let src = "fn g() -> int {\n  let z = 1;\n  z\n\n  // final\n}\nfn empty() {\n  // solo comment\n}\nfn main() -> int { 0 }\n";
        let out = fmt(src);
        assert!(out.contains("    z\n\n    // final\n}"), "comment final inside, con blanco: {out:?}");
        assert!(out.contains("fn empty() {\n    // solo comment\n}"), "block vacío conserva su comment: {out:?}");
        assert_eq!(out, fmt(&out), "idempotente");
    }

    #[test]
    fn preserves_blank_lines_between_statements() {
        // Un blanco entre grupos de sentencias se conserva; 2+ se colapsan a uno; sin blanco al inicio.
        let src = "fn main() -> int {\n  let a = 1;\n  let b = 2;\n\n\n  // grupo 2\n  let c = 3;\n  c\n}\n";
        let out = fmt(src);
        assert!(out.contains("let b = 2;\n\n    // grupo 2"), "un blanco antes del grupo 2: {out:?}");
        assert!(!out.contains("\n\n\n"), "2+ blancos colapsados a one: {out:?}");
        assert!(out.starts_with("fn main() -> int {\n    let a = 1;"), "sin blanco after el {{: {out:?}");
        assert_eq!(out, fmt(&out), "idempotente");
    }

    #[test]
    fn inline_function_is_preserved() {
        // Cuerpo de una línea en la fuente → se mantiene inline; multilínea → se mantiene multilínea.
        let src = "fn square(n: int) -> int { n * n }\nfn largo(x: int) -> int {\n  let y = x;\n  y\n}\n";
        let out = fmt(src);
        assert!(out.contains("fn square(n: int) -> int { n * n }"), "inline conservado: {out:?}");
        assert!(out.contains("fn largo(x: int) -> int {\n    let y = x;"), "multilínea conservado: {out:?}");
        // Un cuerpo multilínea con un solo tail NO se colapsa a inline (respeta la fuente).
        let ml = "fn f() -> int {\n  1 + 2\n}\n";
        assert!(fmt(ml).contains("fn f() -> int {\n    1 + 2\n}"), "no colapsa: {}", fmt(ml));
        // Idempotente en ambos.
        assert_eq!(out, fmt(&out));
    }

    #[test]
    fn configurable_and_canonical_indent() {
        let src = "fn f(x: int) -> int {\n  if (x > 0) {\n    x\n  } else {\n    0\n  }\n}\n";
        // Canónico = 4 espacios.
        assert!(fmt(src).contains("\n    if ("), "canónico 4 espacios");
        // 2 espacios.
        let two_spaces = format_source_with_indent(src, "  ").unwrap();
        assert!(two_spaces.contains("\n  if ("), "2 espacios: {two_spaces:?}");
        assert!(two_spaces.contains("\n    x"), "nivel 2 = 4 espacios en 2-espacios: {two_spaces:?}");
        assert_eq!(two_spaces, format_source_with_indent(&two_spaces, "  ").unwrap(), "idempotente en 2 espacios");
        // Tabuladores.
        let tabs = format_source_with_indent(src, "\t").unwrap();
        assert!(tabs.contains("\n\tif ("), "1 tab por nivel: {tabs:?}");
        assert!(tabs.contains("\n\t\tx"), "nivel 2 = 2 tabs: {tabs:?}");
        // Unidad = 4 espacios ⇒ idéntico al canónico.
        assert_eq!(format_source_with_indent(src, "    ").unwrap(), fmt(src));
    }

    #[test]
    fn preserves_interpolation() {
        // M29.3: `ray fmt` ya NO desazucara la interpolación a `+ to_string(...)`.
        let src = "fn main() -> int {\n  let x = 7;\n  print(\"${x} al square es ${x * x}.\");\n  print(\"lit \\${no} y ${x}\");\n  0\n}\n";
        let out = fmt(src);
        assert!(out.contains("\"${x} al square es ${x * x}.\""), "interpolación conservada: {out:?}");
        assert!(!out.contains("to_string"), "no must aparecer to_string: {out:?}");
        // Un `${` literal (`\${no}`) se conserva escapado (no reabre interpolación).
        assert!(out.contains("\\${no}"), "'${{' literal escapado: {out:?}");
        assert_eq!(out, fmt(&out), "idempotente");
    }

    #[test]
    fn a_suffix_after_an_interpolation_survives() {
        // #372: una llamada, un índice o un `+` tras la cadena comparten posición con su primera
        // pieza; el formateador los tomaba por la raíz de la interpolación y borraba el sufijo.
        let lines = [
            "let a = \"${x}\".len();",
            "let d = \"${x}\"[0];",
            "let s = \"id-${x}\".to_upper() + \"!\";",
            "let t = \"BEGIN ${x}\\r\\n\".to_bytes() + bytes_of([1]) + b\"END\";",
            "let u = \"a ${x}\" + \" tail\";",
            "let v = (\"x${x}y\" + \"${x}\").len();",
            "let w = \"${\"${x}\".len()}\";",
        ];
        let src = format!("fn main() -> int {{\n    let x = 1;\n    {}\n    0\n}}\n", lines.join("\n    "));
        let out = fmt(&src);
        assert_eq!(out, src, "nada se pierde ni se reescribe");
        // Entre paréntesis, la interpolación de una sola pieza conserva su azúcar y su sufijo.
        let paren = fmt("fn main() -> int {\n    let x = 1;\n    (\"${x}\").len()\n}\n");
        assert!(paren.contains("\"${x}\".len()"), "{paren:?}");
        assert_eq!(paren, fmt(&paren), "idempotente");
    }

    #[test]
    fn form_with_block_as_subexpression_indents() {
        // Regresión: un `match`/bloque como ARGUMENTO de llamada (u otra sub-expresión no-valor) se
        // indentaba desde la columna 0 (`fmt_expr` no llevaba la indentación). Debe indentarse relativo
        // a su línea: brazos a base+1, cierre a base.
        let src = "fn main() {\n  print(match (x) {\n    A => 1,\n    B => 2,\n  });\n}\n";
        let out = fmt(src);
        assert!(out.contains("    print(match (x) {\n        A => 1,\n        B => 2,\n    });"),
            "match en call bien indentado: {out:?}");
        // Hermanas independientes: `f(match) + g(match)` no se contaminan (base guardada/restaurada).
        let bin = "fn main() {\n  let y = f(match (x) { A => 1 }) + g(match (z) { C => 3 });\n}\n";
        let ob = fmt(bin);
        assert!(ob.contains("    let y = f(match (x) {\n        A => 1,\n    }) + g(match (z) {\n        C => 3,\n    });"),
            "ambos matches en base 1: {ob:?}");
        assert_eq!(out, fmt(&out), "idempotente");
        assert_eq!(ob, fmt(&ob), "idempotente");
    }

    #[test]
    fn preserves_semicolon_in_final_block_form() {
        // Regresión (grave: cambiaba semántica): un `match`/`if`/bloque como sentencia-expresión ÚLTIMA de
        // un bloque sin tail se emitía SIN `;`; al re-parsear, un block-form final sin `;` es el **tail**,
        // así que el bloque pasaba de producir `unit` a producir el valor del block-form. El `;` debe
        // preservarse ahí.
        let src = "enum Op { A, B }\nfn emit(o: Op) -> int { 5 }\nfn f(o: Op) {\n  emit(o);\n  match (o) { Op.A => emit(o), Op.B => emit(o) };\n}\nfn main() -> int { f(Op.A); 0 }\n";
        let out = fmt(src);
        assert!(out.contains("    };\n}"), "match final conserva `;`: {out:?}");
        // En cambio, un block-form seguido de TAIL no lleva `;` (el tail lo mantiene como sentencia).
        let con_tail = "enum Op { A, B }\nfn emit(o: Op) -> int { 5 }\nfn f(o: Op) -> int {\n  match (o) { Op.A => emit(o), Op.B => emit(o) }\n  7\n}\nfn main() -> int { f(Op.A) }\n";
        let ot = fmt(con_tail);
        assert!(ot.contains("    }\n    7\n"), "block-form con tail NO lleva `;`: {ot:?}");
        assert_eq!(out, fmt(&out), "idempotente");
        assert_eq!(ot, fmt(&ot), "idempotente");
    }

    #[test]
    fn preserves_pipelines() {
        let src = "fn dob(n: int) -> int { n + n }\nfn inc(n: int) -> int { n + 1 }\nfn main() -> int {\n  5 |> dob() |> inc()\n}\n";
        let out = fmt(src);
        assert!(out.contains("5 |> dob() |> inc()"), "pipeline conservado (chained): {out:?}");
        assert_eq!(out, fmt(&out), "idempotente");
    }

    #[test]
    fn fn_type_returning_unit_omits_return_val() {
        // Un tipo `fn(...) -> unit` (retorno implícito) NO debe emitirse con `-> unit` (no es escribible).
        // Antes se emitía por el `Display` de Type, corrompiendo el archivo.
        let src = "struct R { h: fn(int, string) }\nfn f(cb: fn(int)) -> int { 0 }\nfn g(xs: [fn(int)]) -> int { 0 }\nfn main() -> int { 0 }\n";
        let out = fmt(src);
        assert!(!out.contains("-> unit"), "no must aparecer '-> unit': {out:?}");
        assert!(out.contains("h: fn(int, string)"), "campo función sin return_val: {out:?}");
        assert!(out.contains("cb: fn(int)"), "param función sin return_val: {out:?}");
        assert!(out.contains("xs: [fn(int)]"), "función anidada en array: {out:?}");
        // Un retorno NO-unit sí se conserva.
        assert!(fmt("fn f(cb: fn(int) -> bool) -> int { 0 }\nfn main() -> int { 0 }\n").contains("fn(int) -> bool"));
        assert_eq!(out, fmt(&out), "idempotente");
    }

    #[test]
    fn bytes_literal_alto_round_trip() {
        // Un byte alto se emite como \xNN y round-trippea (idempotente).
        let src = "fn main() -> int {\n  let b = b\"\\x8b\\xff\\x00A\";\n  b.len()\n}\n";
        let a = fmt(src);
        assert!(a.contains("\\x8b") && a.contains("\\xff") && a.contains("\\x00"), "{a}");
        assert!(a.contains('A'), "ASCII imprimible tal which: {a}");
        assert_eq!(a, fmt(&a), "idempotente");
    }

    // ─── Codemod M48.4e-2 (uso único): builtins de contenedor prefijos → `.metodo()` ───────────────────
    //
    // Reescribe `Call(Ident(builtin), [recv, ...resto])` → `Call(Field(recv, builtin), [...resto])` para
    // los 20 builtins traitificados (M48.4a–d) en todo el AST de cada `.ray` del corpus, y reemite con el
    // formateador. Como el corpus ya es **canónico** (fmt idempotente) y NO hay builtins retirados en el
    // azúcar (pipes/interpolación) ni **shadowing** por locales/params del mismo nombre —ambos verificados
    // antes de correrlo—, el diff resultante toca **solo** los sitios migrados. En e-2 los builtins siguen
    // vivos: `recv.metodo()` resuelve por el trait (coexistencia), así que el corpus corre igual.
    //
    //   cargo test --lib fmt::tests::migrate_prefix_builtins -- --ignored --nocapture

    const RETIRED: &[&str] = &[
        "len", "push", "reverse", "contains", "insert", "contains_key", "keys", "values", "trim", "split",
        "replace", "chars", "starts_with", "ends_with", "to_upper", "to_lower", "substring", "repeat",
        "to_bytes", "sub_bytes",
    ];

    fn cm_expr(e: &mut Expr, n: &mut usize) {
        // Post-orden: transformar los hijos antes que el nodo (así `len(push(a, x))` → `a.push(x).len()`).
        match &mut e.kind {
            ExprKind::Unary { expr, .. } => cm_expr(expr, n),
            ExprKind::Binary { left, right, .. } => {
                cm_expr(left, n);
                cm_expr(right, n);
            }
            ExprKind::Call { callee, args } => {
                cm_expr(callee, n);
                for a in args.iter_mut() {
                    cm_expr(a, n);
                }
            }
            ExprKind::ArrayLit(xs) | ExprKind::TupleLit(xs) => {
                for x in xs {
                    cm_expr(x, n);
                }
            }
            ExprKind::MapLit(ps) => {
                for (k, v) in ps {
                    cm_expr(k, n);
                    cm_expr(v, n);
                }
            }
            ExprKind::Index { array, index } => {
                cm_expr(array, n);
                cm_expr(index, n);
            }
            ExprKind::Cast { expr, .. } => cm_expr(expr, n),
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    cm_expr(v, n);
                }
            }
            ExprKind::Field { object, .. } => cm_expr(object, n),
            ExprKind::EnumLit { args, .. } => {
                for a in args {
                    cm_expr(a, n);
                }
            }
            ExprKind::Func(fe) => cm_block(&mut fe.body, n),
            ExprKind::Match { scrutinee, arms } => {
                cm_expr(scrutinee, n);
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        cm_expr(g, n);
                    }
                    cm_expr(&mut arm.body, n);
                }
            }
            ExprKind::Try(inner) => cm_expr(inner, n),
            ExprKind::If { cond, then_branch, else_branch } => {
                cm_expr(cond, n);
                cm_block(then_branch, n);
                if let Some(eb) = else_branch {
                    cm_expr(eb, n);
                }
            }
            ExprKind::While { cond, body, .. } => {
                cm_expr(cond, n);
                cm_block(body, n);
            }
            ExprKind::Block(b) => cm_block(b, n),
            ExprKind::Int(..) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_)
            | ExprKind::Char(_) | ExprKind::Bytes(_) | ExprKind::Ident(_) => {}
        }
        // ¿Este nodo es una llamada prefija a un builtin retirado? → `recv.builtin(resto)`.
        let migrate = matches!(&e.kind, ExprKind::Call { callee, args }
            if !args.is_empty()
                && matches!(&callee.kind, ExprKind::Ident(nm) if RETIRED.contains(&nm.as_str())));
        if migrate {
            if let ExprKind::Call { callee, args } = std::mem::replace(&mut e.kind, ExprKind::Bool(false)) {
                let (name, cl, cc) = match callee.kind {
                    ExprKind::Ident(nm) => (nm, callee.line, callee.col),
                    _ => unreachable!(),
                };
                let mut it = args.into_iter();
                let recv = it.next().expect("args no vacío");
                let rest: Vec<Expr> = it.collect();
                let field = Expr { kind: ExprKind::Field { object: Box::new(recv), name }, line: cl, col: cc };
                e.kind = ExprKind::Call { callee: Box::new(field), args: rest };
                *n += 1;
            }
        }
    }

    fn cm_block(b: &mut Block, n: &mut usize) {
        for st in &mut b.statements {
            cm_stmt(st, n);
        }
        if let Some(t) = &mut b.tail {
            cm_expr(t, n);
        }
    }

    fn cm_stmt(st: &mut Stmt, n: &mut usize) {
        match &mut st.kind {
            StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => cm_expr(value, n),
            StmtKind::For { iter, body, .. } => {
                match iter {
                    ForIter::Range { start, end } => {
                        cm_expr(start, n);
                        cm_expr(end, n);
                    }
                    ForIter::In(e) => cm_expr(e, n),
                    ForIter::Iter { expr, .. } => cm_expr(expr, n),
                }
                cm_block(body, n);
            }
            StmtKind::Assign { target, value } => {
                cm_expr(target, n);
                cm_expr(value, n);
            }
            StmtKind::Break { .. } | StmtKind::Continue { .. } => {}
            StmtKind::Return { value } => {
                if let Some(e) = value {
                    cm_expr(e, n);
                }
            }
            StmtKind::Expr(e) => cm_expr(e, n),
        }
    }

    fn cm_program(p: &mut Program, n: &mut usize) {
        for f in &mut p.functions {
            cm_block(&mut f.body, n);
        }
        for im in &mut p.impls {
            for m in &mut im.methods {
                cm_block(&mut m.body, n);
            }
        }
        for tr in &mut p.traits {
            for m in &mut tr.methods {
                if let Some(b) = &mut m.default_body {
                    cm_block(b, n);
                }
            }
        }
        for c in &mut p.consts {
            cm_expr(&mut c.value, n);
        }
        // Azúcar (pipes/interpolación): verificado 0 casos de builtin retirado; se dejan intactos (el
        // `rhs` de un pipe es parcial —sin receptor— y transformarlo sería incorrecto).
    }

    fn collect_ray(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_ray(&p, out);
            } else if p.extension().map(|x| x == "ray").unwrap_or(false) {
                out.push(p);
            }
        }
    }

    #[test]
    #[ignore = "codemod auxiliar (M48.4e-3): migra el file en RAY_MIGRATE_FILE (p. ej. el prelude extraído)"]
    fn migrar_file_env() {
        let path = std::env::var("RAY_MIGRATE_FILE").expect("RAY_MIGRATE_FILE");
        let src = std::fs::read_to_string(&path).expect("lee");
        let tokens = crate::lexer::lex(&src).unwrap_or_else(|e| panic!("lex: {e}"));
        let mut program = crate::parser::parse(tokens).unwrap_or_else(|e| panic!("parse: {e}"));
        let mut n = 0;
        cm_program(&mut program, &mut n);
        let mut cur = Cur::new(&src, &program);
        let out = format_program(&program, &mut cur);
        std::fs::write(&path, &out).expect("escribe");
        println!("{n} sitios migrados en {path}");
    }

    #[test]
    #[ignore = "codemod de un solo use (M48.4e-2); runs con --ignored"]
    fn migrate_prefix_builtins() {
        let root = env!("CARGO_MANIFEST_DIR");
        let mut files = Vec::new();
        for d in ["examples", "std", "packages", "selfhost", "benchmarks"] {
            collect_ray(&std::path::Path::new(root).join(d), &mut files);
        }
        files.sort();
        let (mut sites, mut changed) = (0usize, 0usize);
        for f in &files {
            let src = std::fs::read_to_string(f).expect("lee");
            let tokens = crate::lexer::lex(&src).unwrap_or_else(|e| panic!("lex {f:?}: {e}"));
            let mut program = crate::parser::parse(tokens).unwrap_or_else(|e| panic!("parse {f:?}: {e}"));
            let mut n = 0;
            cm_program(&mut program, &mut n);
            if n == 0 {
                continue;
            }
            let mut cur = Cur::new(&src, &program);
            let out = format_program(&program, &mut cur);
            std::fs::write(f, &out).expect("escribe");
            sites += n;
            changed += 1;
            println!("{sites:>5}  (+{n:>3})  {}", f.strip_prefix(root).unwrap().display());
        }
        println!("TOTAL: {sites} sitios migrados en {changed} files");
    }

    // ── M189: comentarios pegados a su operando/elemento, cadenas de operadores, ramas de `if`,
    //    paréntesis del usuario (feedback de ray-remote, docs/plan-ray-remote.md A2) ─────────────

    #[test]
    fn trailing_comments_stay_with_their_operand_in_a_wrapped_chain() {
        // El caso del feedback: tres `&&` anotados uno a uno. Antes el formateador aplanaba la cadena
        // y los tres comentarios caían juntos al final, sin dueño.
        let src = "fn main() -> int {\n    let a = is_rgb(1)       // dentro del primer tile\n        && is_rgb(2)   // esquina del primer tile\n        && is_rgb(3);   // segundo tile\n    if (a) { 0 } else { 1 }\n}\n\nfn is_rgb(n: int) -> bool { n > 0 }\n";
        let want = "fn main() -> int {\n    let a = is_rgb(1)  // dentro del primer tile\n        && is_rgb(2)  // esquina del primer tile\n        && is_rgb(3);  // segundo tile\n    if (a) { 0 } else { 1 }\n}\n\nfn is_rgb(n: int) -> bool { n > 0 }\n";
        assert_eq!(fmt(src), want);
        assert_eq!(fmt(want), want, "idempotente");
    }

    /// ray-webos #554: un comentario entre los eslabones de una cadena de métodos se queda
    /// encima de su eslabón (antes la cadena se juntaba y el comentario caía tras la expresión).
    #[test]
    fn comments_between_the_links_of_a_method_chain_stay_above_their_link() {
        let tail = "fn f() -> string {\n    \"a\"\n        .to_upper()\n        // why the next call\n        .to_lower()\n}\n";
        assert_eq!(fmt(tail), tail);
        // Con comentarios de fin de línea, dos eslabones del mismo nombre y un módulo delante.
        let src = "import std/json as json;\n\nfn g() -> string {\n    let s = \"a\"\n        .to_upper()  // shout\n        // then calm down\n        // (two lines)\n        .to_lower()\n        .trim();  // done\n    s\n}\n\nfn h() -> string {\n    \"a\".to_upper().to_upper()\n        // same name twice\n        .to_upper()\n}\n\nfn j() -> string {\n    json.obj()\n        // the window\n        .field(\"window\", json.num(1))\n        .field(\"other\", json.num(2))  // last\n        .to_string()\n}\n";
        let want = src.replace("    \"a\".to_upper().to_upper()\n", "    \"a\"\n        .to_upper()\n        .to_upper()\n");
        assert_eq!(fmt(src), want);
        assert_eq!(fmt(&want), want, "idempotente");
    }

    /// El comentario de fin de línea de un eslabón cuyo `)` cierra en una línea posterior a su
    /// último argumento sigue siendo suyo, no del eslabón de debajo.
    #[test]
    fn a_trailing_comment_after_a_multi_line_link_stays_with_it() {
        let src = "import std/json as json;\n\nfn f() -> string {\n    \"a\"\n        .replace(\n            \"x\",\n            \"y\"\n        )  // after replace\n        .to_lower()\n        .trim()\n}\n\nfn j() -> string {\n    json.arr(\n        1,\n        2\n    )  // the list\n        .push(3)\n        .to_string()\n}\n";
        let want = "import std/json as json;\n\nfn f() -> string {\n    \"a\"\n        .replace(\"x\", \"y\")  // after replace\n        .to_lower()\n        .trim()\n}\n\nfn j() -> string {\n    json.arr(1, 2)  // the list\n        .push(3)\n        .to_string()\n}\n";
        assert_eq!(fmt(src), want);
        assert_eq!(fmt(want), want, "idempotente");
    }

    /// Un comentario no fuerza el reparto de una cadena con closures de varias líneas (las
    /// sangraría mal), ni cambia de dueño el comentario de un argumento del receptor.
    #[test]
    fn a_comment_does_not_split_a_chain_it_cannot_lay_out() {
        let closures = "fn f(xs: [int]) -> [int] {\n    xs.map(fn(x: int) -> int {\n        let y = x + 1;\n        y\n    })\n        // above filter\n        .filter(fn(x: int) -> bool { x > 1 })\n}\n";
        let out = fmt(closures);
        assert!(out.contains("    xs.map(fn(x: int) -> int {\n        let y = x + 1;\n        y\n    }).filter("), "{out}");
        assert!(out.contains("// above filter"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        let parens = "fn p() -> string {\n    \"a\"\n        .replace(\n            \"x\",\n            \"y\"\n            // about y\n        )\n        .to_lower()\n        .trim()\n}\n";
        let out = fmt(parens);
        assert!(!out.contains("// about y\n        .to_lower()"), "{out}");
        assert!(out.contains("// about y"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Un comentario encima de un eslabón de una cadena ANIDADA en un argumento, o encima
        // de un campo del receptor, no es de ningún eslabón de esta cadena.
        let nested = "fn n(s: string, t: string) -> string {\n    s\n        .replace(\"a\", t.trim()\n            // about upper\n            .to_upper())\n        .to_lower()\n        .trim()\n}\n";
        let out = fmt(nested);
        assert!(!out.contains("// about upper\n        .to_lower()"), "{out}");
        assert!(out.contains("// about upper"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        let field = "struct P { a: Q }\nstruct Q { b: string }\n\nfn q(p: P) -> string {\n    p\n        // about a\n        .a\n        .b\n        .trim()\n        .to_upper()\n}\n";
        let out = fmt(field);
        assert!(!out.contains("// about a\n        .trim()"), "{out}");
        assert!(out.contains("// about a"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Dos comentarios de fin de línea entre un eslabón y el siguiente: no se reparten.
        let two = "fn t(s: string) -> string {\n    s\n        .replace(\n            \"a\",\n            \"b\"  // about b\n        )  // after replace\n        .trim()\n        .to_upper()\n}\n";
        let out = fmt(two);
        assert!(!out.contains("// after replace\n        .trim()"), "{out}");
        assert!(out.contains("// about b") && out.contains("// after replace"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Una línea en blanco entre el comentario y su eslabón no los separa.
        let blank = "fn b(s: string) -> string {\n    s\n        .trim()\n\n        // spaced\n\n        .to_upper()\n}\n";
        let out = fmt(blank);
        assert!(out.contains("        // spaced\n        .to_upper()"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Un eslabón que no cabe en su línea reparte sus argumentos, y esa lista se queda con
        // el comentario de fin de línea: la cadena no recoloca nada, y formatear es punto fijo.
        let wide = "fn w(s: string) -> string {\n    s\n        .trim()  // t1\n        // o1\n        .replace(\"a\", foo(1111111111111111, 2222222222222222, 3333333333333333, 4444444444444444, 5555555555555555, 6666666666666666))  // t2\n        // o2\n        .to_upper()\n}\n\nfn foo(a: int, b: int, c: int, d: int, e: int, f: int) -> string { \"x\" }\n";
        let once = fmt(wide);
        for c in ["// t1", "// o1", "// t2", "// o2"] {
            assert!(once.contains(c), "{once}");
        }
        assert_eq!(fmt(&once), once, "idempotente");
        let argument = "fn g() -> string {\n    foo(\n        1,  // one\n        2\n    ).to_upper().to_lower()\n}\n\nfn foo(a: int, b: int) -> string { \"x\" }\n";
        let out = fmt(argument);
        assert!(!out.contains("// one\n        .to_upper()"), "{out}");
        assert!(out.contains("// one"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    /// ray-daw: `else if let …` se encadena como `else if`, y formatear es punto fijo.
    #[test]
    fn else_if_let_chains_like_else_if() {
        let src = "fn put(o: Option<int>, n: int) -> int {\n    if (n == 0) {\n        1\n    } else if let Option.Some(v) = o {\n        v\n    } else if (n == 2) {\n        2\n    } else if let Option.Some(w) = o {\n        w + 1\n    } else {\n        0\n    }\n}\n\nfn set(o: Option<int>, n: int) {\n    if (n == 0) {\n        print(1);\n    } else if let Option.Some(v) = o {\n        print(v);\n    }\n}\n";
        assert_eq!(fmt(src), src);
        // Una cadena que no cabe se expande ENTERA, también su eslabón `else if let`.
        let wide = "fn pick(o: Option<int>, nnnnnnnnnnnnnnnn: int) -> int {\n    let yyyyyyyyyyyyyyyy = if (nnnnnnnnnnnnnnnn == 1111111111) { 1111111111111111 } else if let Option.Some(vvvvvvvvvvvvvvvv) = o { vvvvvvvvvvvvvvvv + 100000000000 } else { 0 };\n    yyyyyyyyyyyyyyyy\n}\n";
        let want = "fn pick(o: Option<int>, nnnnnnnnnnnnnnnn: int) -> int {\n    let yyyyyyyyyyyyyyyy = if (nnnnnnnnnnnnnnnn == 1111111111) {\n        1111111111111111\n    } else if let Option.Some(vvvvvvvvvvvvvvvv) = o {\n        vvvvvvvvvvvvvvvv + 100000000000\n    } else {\n        0\n    };\n    yyyyyyyyyyyyyyyy\n}\n";
        assert_eq!(fmt(wide), want);
        assert_eq!(fmt(want), want, "idempotente");
        // También si la cadena EMPIEZA por `if let`, y si es toda de `if let`.
        let head = "fn head(o: Option<int>, nnnnnnnnnnnnnnnn: int) -> int {\n    let yyyyyyyyyyyyyyyy = if let Option.Some(vvvvvvvvvvvvvvvv) = o { vvvvvvvvvvvvvvvv + 100000000000 } else if (nnnnnnnnnnnnnnnn == 1111111111) { 1111111111111111 } else { 0 };\n    yyyyyyyyyyyyyyyy\n}\n";
        let want = "fn head(o: Option<int>, nnnnnnnnnnnnnnnn: int) -> int {\n    let yyyyyyyyyyyyyyyy = if let Option.Some(vvvvvvvvvvvvvvvv) = o {\n        vvvvvvvvvvvvvvvv + 100000000000\n    } else if (nnnnnnnnnnnnnnnn == 1111111111) {\n        1111111111111111\n    } else {\n        0\n    };\n    yyyyyyyyyyyyyyyy\n}\n";
        assert_eq!(fmt(head), want);
        assert_eq!(fmt(want), want, "idempotente");
        let all = "fn all(o: Option<int>, pppppppppppppppp: Option<int>) -> int {\n    let yyyyyyyyyyyyyyyy = if let Option.Some(vvvvvvvvvvvvvvvv) = o { vvvvvvvvvvvvvvvv + 100000000000 } else if let Option.Some(wwwwwwwwwwwwwwww) = pppppppppppppppp { wwwwwwwwwwwwwwww } else { 0 };\n    yyyyyyyyyyyyyyyy\n}\n";
        let want = "fn all(o: Option<int>, pppppppppppppppp: Option<int>) -> int {\n    let yyyyyyyyyyyyyyyy = if let Option.Some(vvvvvvvvvvvvvvvv) = o {\n        vvvvvvvvvvvvvvvv + 100000000000\n    } else if let Option.Some(wwwwwwwwwwwwwwww) = pppppppppppppppp {\n        wwwwwwwwwwwwwwww\n    } else {\n        0\n    };\n    yyyyyyyyyyyyyyyy\n}\n";
        assert_eq!(fmt(all), want);
        assert_eq!(fmt(want), want, "idempotente");
        // La marca de la cadena no se cuela en un `if let` anidado DENTRO de una rama: uno
        // simple se queda en su línea, igual que tras un eslabón `else if` normal.
        let nested = "fn nest(o: Option<int>, nnnnnnnnnnnnnnnn: int) -> int {\n    let yyyyyyyyyyyyyyyy = if (nnnnnnnnnnnnnnnn == 1) { 1 } else if let Option.Some(v) = o { v + 1 } else if (nnnnnnnnnnnnnnnn == 2) { if let Option.Some(q) = o { q } else { 2 } } else { 0 };\n    yyyyyyyyyyyyyyyy\n}\n";
        let out = fmt(nested);
        assert!(out.contains("        if let Option.Some(q) = o { q } else { 2 }\n"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Un `if let` de valor simple como argumento sigue en su línea (y la llamada, como antes).
        let value = "fn val(o: Option<int>) -> int {\n    call(1111111111111111, 2222222222222222, 3333333333333333, 4444444444444444, 5555555555555555, if let Option.Some(v) = o { v } else { 0 })\n}\n\nfn call(a: int, b: int, c: int, d: int, e: int, f: int) -> int { a + b + c + d + e + f }\n";
        let out = fmt(value);
        assert!(out.contains("if let Option.Some(v) = o { v } else { 0 })\n"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Uno simple y suelto que NO cabe se expande, como el `if`.
        let lone = "fn lone(o: Option<int>, nnnnnnnnnnnnnnnn: int) -> int {\n    let yyyyyyyyyyyyyyyy = if let Option.Some(vvvvvvvvvvvvvvvv) = o { vvvvvvvvvvvvvvvv + 100000000000 } else { 1000000000000000000 + nnnnnnnnnnnnnnnn };\n    yyyyyyyyyyyyyyyy\n}\n";
        let want = "fn lone(o: Option<int>, nnnnnnnnnnnnnnnn: int) -> int {\n    let yyyyyyyyyyyyyyyy = if let Option.Some(vvvvvvvvvvvvvvvv) = o {\n        vvvvvvvvvvvvvvvv + 100000000000\n    } else {\n        1000000000000000000 + nnnnnnnnnnnnnnnn\n    };\n    yyyyyyyyyyyyyyyy\n}\n";
        assert_eq!(fmt(lone), want);
        assert_eq!(fmt(want), want, "idempotente");
    }

    #[test]
    fn a_chain_that_fits_and_has_no_inner_comments_stays_flat() {
        let src = "fn main() -> int {\n    let a = f(1)\n        && f(2)\n        && f(3);\n    if (a) { 0 } else { 1 }\n}\n\nfn f(n: int) -> bool { n > 0 }\n";
        assert!(fmt(src).contains("let a = f(1) && f(2) && f(3);"), "{}", fmt(src));
    }

    #[test]
    fn trailing_comments_stay_with_their_argument_in_a_wrapped_list() {
        let src = "fn main() -> int {\n    call(\n        1,  // primero\n        2,  // segundo\n        3\n    )\n}\n\nfn call(a: int, b: int, c: int) -> int { a + b + c }\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
    }

    #[test]
    fn if_chain_that_does_not_fit_expands_all_branches() {
        // El otro caso del feedback: una tabla de ocho casos en una línea de 300 columnas.
        let src = "fn name(t: int) -> string {\n    if (t == 1) { \"none (no password)\" } else if (t == 2) { \"VNC password (legacy)\" } else if (t == 30) { \"Apple DH\" } else { \"unknown\" }\n}\n";
        let want = "fn name(t: int) -> string {\n    if (t == 1) {\n        \"none (no password)\"\n    } else if (t == 2) {\n        \"VNC password (legacy)\"\n    } else if (t == 30) {\n        \"Apple DH\"\n    } else {\n        \"unknown\"\n    }\n}\n";
        assert_eq!(fmt(src), want);
        assert_eq!(fmt(want), want, "idempotente");
    }

    #[test]
    fn a_long_condition_is_split_instead_of_the_branches_only() {
        // La condición se MIDE con su `if (`; si no cabe, se reparte ella (antes se partía la primera
        // llamada de la condición por el forzado, `if (f(\n a,\n b\n))`, y no convergía).
        let src = "fn main() -> int {\n    if (!is_lower_hex(version_string) || !is_lower_hex(trace_identifier) || !is_lower_hex(span_id) || !is_lower_hex(flags_x)) { 1 } else { 0 }\n}\n";
        let out = fmt(src);
        assert!(out.contains("    if (!is_lower_hex(version_string)\n        || !is_lower_hex(trace_identifier)\n"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    #[test]
    fn user_parentheses_are_preserved() {
        // `(n0 * x) % base()` documenta la intención en código criptográfico: no se quitan.
        let src = "fn t(n0: int, x: int) -> int { (n0 * x) % 7 + (n0 + x) * 2 }\n\nfn u(a: int, b: int) -> int { ((a + b) * 2) - (-a) }\n\nfn v(a: int) -> int { (a) + 1 }\n";
        let want = "fn t(n0: int, x: int) -> int { (n0 * x) % 7 + (n0 + x) * 2 }\n\nfn u(a: int, b: int) -> int { ((a + b) * 2) - (-a) }\n\nfn v(a: int) -> int { a + 1 }\n";
        assert_eq!(fmt(src), want);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
    }

    #[test]
    fn a_long_string_concatenation_wraps_one_piece_per_line() {
        let src = "fn main() -> int {\n    let s = \"uno\" + \"dos\" + \"tres\" + \"cuatro\" + \"cinco\" + \"seis\" + \"siete\" + \"ocho\" + \"nueve\" + \"diez\";\n    s.len()\n}\n";
        let out = fmt(src);
        assert!(out.contains("    let s = \"uno\"\n        + \"dos\"\n"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    #[test]
    fn unicode_escapes_are_kept_as_written() {
        // rayreq #258: el literal se reemite desde su valor; un escape `\u{…}` / `\xNN` del fuente
        // se conserva (un espacio duro, la BOM o U+2028 no se distinguirían del carácter literal).
        let src = "fn main() {\n    let a = \"x\\u{a0}y \u{e9}\";\n    let h = \"\\xA0\";\n    let b = '\\u{FFFD}';\n    let c = \"\\u{FEFF}%YAML ${a} \\u{2028}\";\n    let d = `l\\u{2029}\nn ${b}`;\n    print(a + h + b.to_string() + c + d);\n}\n";
        let out = fmt(src);
        assert_eq!(out, src, "fmt no toca los escapes");
        // Un carácter escrito tal cual se queda tal cual.
        assert!(out.contains("y \u{e9}\""), "{out}");
    }

    #[test]
    fn escapes_are_kept_by_position_and_inside_patterns() {
        // IDEAS §117: la tabla va por POSICIÓN — `"A\u{41}"` conserva la `A` literal y el escape
        // (por carácter salía `"\u{41}\u{41}"`); y en un literal en posición de patrón el escape
        // también sobrevive (antes `match (s) { "\u{a0}" => …` perdía el escape).
        let src = "fn main() {\n    let a = \"A\\u{41}A\";\n    let n = match (a) {\n        \"\\u{a0}\" => 1,\n        \"x\\xA0\" => 2,\n        _ => 0,\n    };\n    let c = match ('\\u{FFFD}') {\n        '\\u{FFFD}' => n,\n        _ => 0,\n    };\n    print(\"${a}\\u{a0}${c} \\u{a0}\");\n    print(`${a}\nsecond \\u{2028}`);\n}\n";
        let out = fmt(src);
        assert_eq!(out, src, "fmt conserva cada ortografía en su sitio");
    }

    #[test]
    fn a_chain_inside_arguments_is_not_split_when_a_compact_closure_is_there() {
        // rayreq #256: con una closure de una expresión entre los argumentos, se reparte por
        // argumentos; antes se partía la cadena `options().quiet()` en mitad del argumento.
        let src = "fn main() {\n    let _ = webserver.serve_options_on(listener, webserver.options().quiet(), fn() -> fn(webserver.Request) -> webserver.Response { echo });\n}\n";
        let out = fmt(src);
        assert!(out.contains("    let _ = webserver.serve_options_on(\n        listener,\n        webserver.options().quiet(),\n"), "{out}");
        assert!(!out.contains("\n        .quiet()"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
        // Una closure como único argumento sigue compacta (la etapa de un pipeline).
        let one = "fn main() -> int {\n    let c: int = xs |> map(fn(x: int) -> int { x * x }) |> filter(fn(x: int) -> bool { x > 10 }) |> fold(0, suma);\n    c\n}\n";
        assert!(!fmt(one).contains("map(\n"), "{}", fmt(one));
    }

    #[test]
    fn a_small_integer_sum_is_not_a_chain() {
        // `i + 1` dentro de un índice no se reparte aunque la sentencia no quepa.
        let src = "fn main() -> int {\n    let b = [1, 2, 3, 4, 5, 6, 7, 8];\n    let i = 0;\n    let x = b[i + 1] as u64 << 48 | b[i + 2] as u64 << 40 | b[i + 3] as u64 << 32 | b[i + 4] as u64 << 24 | b[i + 5] as u64;\n    x as int\n}\n";
        let out = fmt(src);
        assert!(!out.contains("\n        + 1]"), "{out}");
        assert_eq!(fmt(&out), out, "idempotente");
    }

    #[test]
    fn integer_suffixes_and_wide_literals_roundtrip() {
        // M192: el sufijo y el literal amplio (impreso sin signo) se reemiten tal cual.
        let src = "fn main() -> int {\n    let a = 255u8;\n    let b = 0xFFu32;\n    let c = 0xFFFFFFFFFFFFFFFF;\n    let d = 18446744073709551615;\n    let e: u64 = 7u64;\n    0\n}\n";
        assert_eq!(fmt(src), src);
        assert_eq!(fmt(&fmt(src)), fmt(src), "idempotente");
    }
}
