# El servidor MCP de raylang (`ray mcp`)

Español · [English](mcp.en.md)

"El LSP para agentes": un servidor [MCP](https://modelcontextprotocol.io)
embebido en el binario `ray` que da a un LLM el bucle **escribir → verificar → corregir**. La
alucinación se convierte en iteración: el modelo escribe raylang, `ray_check` le devuelve los
diagnósticos exactos (posicionados, hasta 20), y `ray_run` verifica el comportamiento.

## Conectarlo

Claude Code:

```sh
claude mcp add raylang -- ray mcp
```

Cualquier cliente MCP (Claude Desktop, etc.), en su config de servidores:

```json
{ "mcpServers": { "raylang": { "command": "ray", "args": ["mcp"] } } }
```

No hay nada más que configurar: el servidor habla JSON-RPC 2.0 por stdio (mensajes delimitados
por línea), sin dependencias ni estado.

## Las tools

| Tool | Argumentos | Qué devuelve |
|---|---|---|
| `ray_check` | `code` \| `path` | `ok` o los diagnósticos exactos del compilador (posición + línea + `^`) |
| `ray_run` | `code` \| `path`, `stdin?` | `exit` (el `int` de `main`) + stdout + stderr |
| `ray_test` | `code` \| `path` | el reporte del runner `@test`; `exit` 0 = verde, 1 = fallos |
| `ray_fmt` | `code` \| `path` | el fuente canónico (`ray fmt`) |
| `ray_doc` | `symbol`, `path?` | firma + doc de un builtin, una función o un **tipo** de `std/*` (`len`, `json.parse`, `ui.MenuItem` con sus campos, `process.Exit` con sus variantes…); con `path`, también los módulos del proyecto y sus dependencias (`http.stream_with` de `net`) |

`code` es un programa autocontenido (experimento rápido en un directorio temporal aislado: ni los
archivos del proyecto ni los paquetes resuelven). **`path`** es un `.ray` o un directorio de proyecto
**en disco**: la tool corre con el `ray.toml` más cercano como contexto, así que los imports
multi-archivo y las `[dependencies]` resuelven exactamente como en `ray run`. Para cualquier cosa
más allá de un experimento de un archivo, el modelo debe usar `path` — las *instructions* del
servidor se lo dicen.

Y dos *resources*: **`raylang://llms.txt`** — el contexto destilado de la pieza A (delta contra
Rust, formas canónicas, mensajes de error exactos) — y **`raylang://reference.md`** — el catálogo
completo de firmas módulo a módulo. Además, las **instructions** del `initialize` (el "system
prompt" del servidor, que los clientes incorporan) dirigen al modelo a leerlos ANTES de asumir
que una feature falta: la stdlib va embebida en el toolchain y una búsqueda de archivos no la
encuentra — el antídoto del patrón "propuse lo que ya existía" (visto tres veces seguidas desde
un proyecto real: `std/inflate`, `stdin_pipe` y la FFI).

Lo que cada tool le declara al cliente (`annotations`):

| tool | pista | por qué |
|---|---|---|
| `ray_fmt`, `ray_doc` | `readOnlyHint: true` | solo devuelven texto: un cliente puede ejecutarlas sin pedir permiso |
| `ray_check` | `destructiveHint: false`, `idempotentHint: true` | no ejecuta el programa, pero con una ruta puede descargar las dependencias del proyecto a `.ray-deps/`: un cambio que se deshace y se repite sin efecto |
| `ray_run`, `ray_test` | ninguna | ejecutan código con el disco, la red y los procesos del usuario; los límites de abajo acotan CPU, memoria y tiempo, no lo que el programa toca |

## Modo nativo

`ray_run` y `ray_test` aceptan **`native: true`**: en vez de la VM, compilan el programa a un
binario nativo (`ray build --native` / `ray test --native`) y corren ese binario, que es lo que
se distribuye. Sirve para lo que solo se ve ahí: una función que el backend nativo no soporta, o
un comportamiento que difiere del de la VM.

- Necesita el toolchain de Rust (`ray toolchain install`); sin él, la tool devuelve el error del
  build.
- **No hay fuel ni tope de heap** (son de la VM). Lo que acota al programa es el plazo de pared:
  300 s para compilar y 10 s para correr en `ray_run`; 300 s en total en `ray_test`. Al vencer se
  para el proceso y todos los que haya lanzado.
- Un programa que no compila devuelve `native build failed` con los diagnósticos.
- Quien lanza el servidor puede negarlo: con `RAYLANG_MCP_NATIVE=0` en el entorno de `ray mcp`,
  una llamada con `native: true` devuelve un error.

## Confinamiento

`ray_run`/`ray_test` ejecutan código arbitrario del modelo → corren **en un subproceso** del
propio binario (aislamiento por proceso; el stdout del invitado nunca toca el canal MCP) con
los límites de embebido:

- **fuel**: 100 M de instrucciones de la VM (un bucle infinito muere por fuel, con error claro;
  `RAYLANG_MCP_FUEL` lo ajusta — lo usan los tests para que el corte por fuel gane siempre al
  plazo de pared, también en builds debug lentos);
- **heap**: 1 M de objetos vivos;
- **plazo de pared**: 10 s con `kill` (para lo que no consume fuel: red, stdin bloqueado);
- salida truncada a 64 KiB por flujo;
- `--deterministic` (M:1): la misma entrada produce la misma salida — el agente puede comparar.

Un diagnóstico del compilador **no** es un error de la tool (`isError: false`): es el feedback
que el modelo necesita. `isError: true` queda para fallos del envoltorio (timeout, E/S).

## Implementación

`src/mcp.rs` (~1.200 líneas), cliente 100% externo como el LSP/REPL/runner: cero cambios en el
core, cero dependencias (el JSON es el del LSP, `lsp::json`). Tests: unitarios en memoria
(`serve` es genérico sobre los flujos) + `tests/mcp_cli.rs` (el servidor real por stdio,
las cinco tools de punta a punta, incluida la bomba de bucle cortada por fuel).

## Tras actualizar `ray`

El servidor MCP es un proceso de larga vida: **Claude Code lo arranca al abrir la sesión y
no lo reemplaza aunque reinstales el binario**. Tras un `make install` (o cualquier upgrade),
reinicia la sesión de Claude Code (o reconecta el servidor con `/mcp`) para que las
correcciones del lado MCP apliquen — un servidor viejo puede exhibir bugs ya corregidos
(p. ej. el del escaneo de templates en el /tmp compartido, arreglado en jul 2026).

`ray_doc` acepta, además de builtins y funciones del prelude, las funciones públicas de los
módulos `std/*` embebidos: `ray_doc("json.parse")`, `ray_doc("regex.find_all")` — o el nombre
a secas, que se busca en todos los módulos.

## Flujo con agentes: formatear al final

`ray fmt` es canónico y **reescribe** lo que no lo es: colapsa una llamada de varias líneas que cabe en
100 columnas, reparte una firma larga, mueve un comentario a su operando. Un agente que aplica cambios
por reemplazo de texto y formatea **entre** parches deja al siguiente parche sin ancla — y el fallo es
silencioso: compila, los tests pasan y el cambio no está (ray-sublime, entrada 31). Regla: formatea
al final de la tarea, nunca entre parches, y verifica con `grep` que cada parche entró.
