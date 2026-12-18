// Mismo allocator que el binario nativo de raylang (mimalloc): el banco compara lenguajes, no el
// `malloc` del sistema.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::collections::HashMap;
fn bump(m: &mut HashMap<String, i64, ahash::RandomState>, k: &str, d: i64) {
    if let Some(c) = m.get_mut(k) {
        *c += d;
    } else {
        m.insert(k.to_string(), d);
    }
}
fn main() {
    let t0 = std::time::Instant::now();
    let statuses = ["200", "200", "200", "404", "500"];
    let mut cnt: HashMap<String, i64, ahash::RandomState> = HashMap::default();
    let mut lat: HashMap<String, i64, ahash::RandomState> = HashMap::default();
    let mut ib = itoa::Buffer::new();
    let mut line = String::new();
    for i in 0..150_000usize {
        line.clear();
        line.push_str("GET /api/");
        line.push_str(ib.format(i % 50));
        line.push(' ');
        line.push_str(statuses[i % 5]);
        line.push(' ');
        line.push_str(ib.format(i % 250));
        let mut f = line.split(' ');
        f.next();
        let path = f.next().unwrap();
        let status = f.next().unwrap();
        let n: i64 = f.next().unwrap().parse().unwrap_or(0);
        bump(&mut cnt, status, 1);
        bump(&mut lat, path, n);
    }
    let mut keys: Vec<&String> = cnt.keys().collect();
    keys.sort_unstable();
    for k in keys {
        println!("{} {}", k, cnt[k]);
    }
    let total: i64 = lat.values().sum();
    println!("{}", total);
    eprintln!("bench_ns={}", t0.elapsed().as_nanos());
}
