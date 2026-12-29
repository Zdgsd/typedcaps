//! Round 9: fast::Regex vs fancy-regex (bench-crate only; the
//! library itself stays zero-dependency). Same 12 patterns as the
//! round 7/8 races against the regex crate, plus shapes outside
//! the anchored tail plan. Identical match counts asserted.
//! Run: cargo run --release -p typedcaps-bench --bin bench_fancy
use std::hint::black_box;
use std::time::Instant;
use typedcaps::fast::Regex;

fn log_data() -> String {
    let mut s = String::with_capacity(11_000_000);
    let mut x: u64 = 0x9e3779b97f4a7c15;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let users = ["alice", "bob42", "carol_x", "dave99", "erin", "frank_z"];
    let msgs = ["request ok", "cache miss", "retry scheduled", "slow query"];
    while s.len() < 10_000_000 {
        let r = rnd();
        let level = if r % 97 == 0 {
            "ERROR"
        } else if r % 31 == 0 {
            "WARN"
        } else if r % 997 == 0 {
            "FATAL"
        } else {
            "INFO"
        };
        s.push_str(&format!(
            "2026-12-{:02}T{:02}:{:02}:{:02} {} user={} worker-{} status={} ms={} msg=\"{}\"\n",
            1 + r % 28,
            r % 24,
            r % 60,
            (r >> 8) % 60,
            level,
            users[(r >> 16) as usize % users.len()],
            r % 64,
            [200, 201, 301, 404, 500, 503][(r >> 24) as usize % 6],
            1 + r % 900,
            msgs[(r >> 32) as usize % msgs.len()],
        ));
    }
    s
}

fn main() {
    let data = log_data();
    println!("bytes {} lines {}", data.len(), data.matches('\n').count());
    let patterns: &[&str] = &[
        // round 7/8 set
        r"\d+",
        r"worker-\d+",
        r"status=\d+",
        r"status=(200|404|500)",
        r"ms=\d{2,3}\b",
        r"\d{4}-\d{2}-\d{2}",
        r"ERROR|WARN|FATAL",
        r".*ERROR.*",
        r"[A-Z]{4,}",
        r"user=\w+",
        r"\bERROR\b",
        r"zzqqx\d+",
        // outside the anchored tail plan shape
        r"(\w+)=(\d+)",
        r"(\d{4})-(\d{2})-(\d{2})",
        r"[A-Z]+|[a-z]+",
        r"\w+\s\w+",
        r".*status=\d+.*",
        r"(ERROR|WARN|INFO|FATAL)+",
        r"(\d+-?)+",
        r#""[^"]*""#,
        r#".*?""#,
        r"[^\s]+@[^\s]+",
        r"(foo|bar|baz)+qux",
        r"status=[0-9]{3}\s+ms=[0-9]+",
    ];
    for pat in patterns {
        let ours = Regex::new(pat).unwrap();
        let fancy = fancy_regex::Regex::new(pat).unwrap();
        let c_ours = ours.count(data.as_bytes());
        let c_fancy = fancy.find_iter(&data).count() as u64;
        assert_eq!(c_ours, c_fancy, "count mismatch {pat}");
        let (mut o, mut f) = (Vec::new(), Vec::new());
        for _ in 0..7 {
            let t = Instant::now();
            black_box(ours.count(data.as_bytes()));
            o.push(t.elapsed().as_secs_f64() * 1e3);
            let t = Instant::now();
            black_box(fancy.find_iter(&data).count());
            f.push(t.elapsed().as_secs_f64() * 1e3);
        }
        o.sort_by(|a, b| a.partial_cmp(b).unwrap());
        f.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "{pat:<28} count={c_ours:<8} ours min {:7.2} med {:7.2} | fancy min {:7.2} med {:7.2} | ratio {:.2}x",
            o[0],
            o[3],
            f[0],
            f[3],
            f[0] / o[0]
        );
    }
    // compile race
    for pat in [r"status=\d+", r"(\w+)=(\d+)", r".*ERROR.*"] {
        let (mut o, mut f) = (f64::MAX, f64::MAX);
        for _ in 0..2000 {
            let t = Instant::now();
            black_box(Regex::new(pat).unwrap());
            o = o.min(t.elapsed().as_secs_f64() * 1e6);
            let t = Instant::now();
            black_box(fancy_regex::Regex::new(pat).unwrap());
            f = f.min(t.elapsed().as_secs_f64() * 1e6);
        }
        println!("compile {pat:<16} ours {o:.1}us fancy {f:.1}us");
    }
}
