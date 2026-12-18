// Mismo allocator que el binario nativo de raylang (mimalloc): el banco compara lenguajes, no el
// `malloc` del sistema.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::collections::HashMap;
fn main() {
    let t0 = std::time::Instant::now();
    let base = "the quick brown fox jumps over the lazy dog and runs away fast today";
    let mut m: HashMap<String, i64, ahash::RandomState> = HashMap::default();
    let mut ib = itoa::Buffer::new();
    let mut line = String::new();
    for r in 0..120_000i64 {
        line.clear();
        line.push_str(ib.format(r % 1000));
        line.push(' ');
        line.push_str(base);
        for w in line.split(' ') {
            if let Some(c) = m.get_mut(w) {
                *c += 1;
            } else {
                m.insert(w.to_string(), 1);
            }
        }
    }
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort_unstable();
    let mut acc: i64 = 0;
    for k in keys {
        acc = (acc * 31 + m[k]) % 1_000_000_007;
    }
    println!("{}", m.len());
    println!("{}", acc);
    eprintln!("bench_ns={}", t0.elapsed().as_nanos());
}
