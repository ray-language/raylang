// Mismo allocator que el binario nativo de raylang (mimalloc): el banco compara lenguajes, no el
// `malloc` del sistema.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

// El mismo patrón que las demás variantes, con el crate `regex` (el motor que usa también el
// binario nativo de raylang): motor contra motor.
use regex::Regex;

fn main() {
    let t0 = std::time::Instant::now();
    let n = 200000i64;
    let pattern = Regex::new(r"^user([0-9]+) GET /api/([0-9]+) ([0-9]+) ([0-9]+)ms$").unwrap();
    let mut checksum: i64 = 0;
    let mut match_count = 0;
    let mut ib = itoa::Buffer::new();
    let mut line = String::new();

    for i in 0..n {
        let status: i64 = if i % 5 != 4 { 200 } else { 404 };
        line.clear();
        line.push_str("user");
        line.push_str(ib.format(i));
        line.push_str(" GET /api/");
        line.push_str(ib.format(i % 50));
        line.push(' ');
        line.push_str(ib.format(status));
        line.push(' ');
        line.push_str(ib.format(i % 250));
        line.push_str("ms");

        if let Some(caps) = pattern.captures(&line) {
            match_count += 1;
            let uid: i64 = caps[1].parse().unwrap_or(0);
            let path: i64 = caps[2].parse().unwrap_or(0);
            let st: i64 = caps[3].parse().unwrap_or(0);
            let ms: i64 = caps[4].parse().unwrap_or(0);
            checksum = (checksum * 31 + uid + path + st + ms) % 1000000007;
        }
    }

    println!("{}", match_count);
    println!("{}", checksum);
    eprintln!("bench_ns={}", t0.elapsed().as_nanos());
}
