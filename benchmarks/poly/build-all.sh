#!/usr/bin/env sh

# Compila todos los .ray (nativo) y .go de los subdirectorios, en paralelo (un job por core:
# compilar no es medir, acá el multicore es gratis), y después las variantes de Rust con Cargo.

set -eu

if ! command -v ray >/dev/null 2>&1; then
    echo "Error: no se encontró el comando 'ray' en PATH." >&2
    exit 127
fi

if ! command -v go >/dev/null 2>&1; then
    echo "Error: no se encontró el comando 'go' en PATH." >&2
    exit 127
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "Error: no se encontró el comando 'cargo' en PATH." >&2
    exit 127
fi

NPROC=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)

compile_one() {
    file=$1
    dir=$(dirname "$file")
    name=$(basename "$file")
    name=${name%.*}
    echo "Compilando ${file#./}..."
    case $file in
        *.ray) ray build --native --release "$file" -o "$dir/$name" ;;
        *.go)  go build -o "$dir/${name}-go" "$file" ;;
    esac
}

# xargs -P corre hasta NPROC compilaciones a la vez; sh -c re-entra a este
# mismo script con el modo interno "__one" para reusar compile_one.
if [ "${1:-}" = "__one" ]; then
    compile_one "$2"
    exit 0
fi

found=false
for pattern in './*/*.ray' './*/*.go' './*/*.rs'; do
    # shellcheck disable=SC2086
    set -- $pattern
    [ -f "$1" ] && found=true
done

if [ "$found" = false ]; then
    echo "No se encontraron archivos .ray/.go/.rs en los subdirectorios."
    exit 0
fi

ls ./*/*.ray ./*/*.go 2>/dev/null | xargs -n1 -P "$NPROC" "$0" __one

# Rust: las 14 variantes salen de un solo proyecto Cargo (Cargo.toml de este directorio), con el
# perfil, el allocator y el hasher del binario nativo. El target va a un directorio oculto para
# que el arnés no lo confunda con un programa.
echo "Compilando las variantes de Rust (cargo)..."
cargo build --release --quiet --target-dir .rust-target
for file in ./*/*.rs; do
    dir=$(dirname "$file")
    name=$(basename "$file" .rs)
    cp ".rust-target/release/$name" "$dir/${name}-rs"
done

echo "Listo (${NPROC} jobs en paralelo)."
