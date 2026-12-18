// Mismo allocator que el binario nativo de raylang (mimalloc): el banco compara lenguajes, no el
// `malloc` del sistema.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let t0 = std::time::Instant::now();
    let mut parts: Vec<String> = Vec::with_capacity(400_000);
    let mut ib = itoa::Buffer::new();
    for i in 0..400_000i64 {
        let mut s = String::with_capacity(48);
        s.push_str("{\"id\":");
        s.push_str(ib.format(i));
        s.push_str(",\"name\":\"user");
        s.push_str(ib.format(i));
        s.push_str("\",\"score\":");
        s.push_str(ib.format(i % 100));
        s.push('}');
        parts.push(s);
    }
    let out = parts.join("\n");
    println!("{}", out.len());
    println!("{}", parts.len());
    eprintln!("bench_ns={}", t0.elapsed().as_nanos());
}
