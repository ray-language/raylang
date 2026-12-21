//! Hallazgos de rayq sobre 1.27.134, cada uno con su repro mínimo.
use std::path::PathBuf;
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("raylang_test_rayq134_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Corre `src` en la VM, el intérprete y (si hay `rustc`) el nativo sin stubs; las tres salidas
/// deben ser `expected`.
fn same_on_all_engines(dir: &PathBuf, src: &str, expected: &str) {
    std::fs::write(dir.join("prog.ray"), src).unwrap();
    for args in [&["run", "prog.ray"][..], &["run", "--interp", "prog.ray"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ray")).args(args).current_dir(dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    if Command::new("rustc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let bin = dir.join(format!("prog_bin{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(env!("CARGO_BIN_EXE_ray"))
            .args(["build", "prog.ray", "--native", "--no-stubs", "-o", bin.to_str().unwrap()])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(st.status.success(), "build --native --no-stubs: {}", String::from_utf8_lossy(&st.stderr));
        let out = Command::new(&bin).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "nativo ≡ VM");
    }
}

/// rayq #604: en nativo, un `match` cuya primera rama usa un binding de payload `Map` y la otra
/// es `[]` se quedaba sin tipo y la función salía como stub.
#[test]
fn a_match_over_a_map_payload_types_in_native() {
    let src = "import std/json;\nfrom std/json import Json;\n\nfn names(j: Json) -> [string] {\n    let out = match (j) {\n        Json.JObject(m) => m.keys(),\n        _ => [],\n    };\n    out\n}\n\nfn main() -> int {\n    var found = names(json.parse(`{\"b\":1,\"a\":2}`).unwrap());\n    found.sort();\n    print(join(found, \",\"));\n    print(names(json.parse(`[1]`).unwrap()).len());\n    0\n}\n";
    same_on_all_engines(&tmp("match_map_payload"), src, "a,b\n0\n");
}

/// rayq #605: `d.get(i)` sobre un `Deque` va a `deque.get`, no al `get` de `Map` del prelude
/// (que no admite al receptor); sobre un `Map`, `get` sigue siendo el del prelude.
#[test]
fn a_method_call_prefers_the_type_module_over_a_prelude_fn_that_rejects_the_receiver() {
    let src = "import std/collections/deque;\n\nfn main() -> int {\n    var d: deque.Deque<int> = deque.new();\n    d.push_back(7);\n    d.push_back(9);\n    print(d.get(1));\n    print(d.get(5));\n    var m: Map<string, int> = Map.new();\n    m.insert(\"k\", 3);\n    print(m.get(\"k\"));\n    0\n}\n";
    same_on_all_engines(&tmp("deque_get"), src, "Option.Some(9)\nOption.None\nOption.Some(3)\n");
}
