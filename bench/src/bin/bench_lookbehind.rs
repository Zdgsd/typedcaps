//! Lookbehind shapes (bounded width): fast::Regex vs fancy-regex (dev-dependency
//! only; the library itself stays zero-dependency). Same 10MB
//! synthetic log as bench_fancy; identical match spans asserted
//! for every pattern, count timed over 7 interleaved rounds.
//! Run: cargo run --release -p typedcaps-bench --bin bench_lookbehind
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
        r"(?<=status=)\d+",
        r"(?<=status=)\d{3}",
        r"(?<=ERROR )\w+",
        r"(?<=user=)\w+",
        r"(?<=worker-)\d+",
        r"(?<=ms=)\d+",
        r"(?<=status=(?:200|404) )\w+",
        r"(?<=WARN |ERROR )\w+",
        r"(?<=\d{2,3} )\w+",
        r"(?<!DEBUG )status=\d+",
        r"(?<!ERROR )\w+",
        r"\d+(?<=5)",
        r"(?<=T\d{2}:)\d{2}",
        r#"(?<=msg=")\w+"#,
        r"(?<=\$)\d+",
    ];
    for pat in patterns {
        let ours = Regex::new(pat).unwrap();
        let fancy = fancy_regex::Regex::new(pat).unwrap();
        // Identical spans, not just counts.
        let mut spans = Vec::new();
        let mut pos = 0usize;
        while let Some((a, b)) = ours.find_from(data.as_bytes(), pos) {
            spans.push((a, b));
            pos = if b > a { b } else { b + 1 };
            if pos > data.len() {
                break;
            }
        }
        // fancy-regex can hit its backtrack limit on some
        // shapes (absent-literal lookbehind over 10MB); report
        // that instead of panicking, and skip its timing.
        let mut fspans: Vec<(usize, usize)> = Vec::new();
        let mut fancy_err = None;
        for m in fancy.find_iter(&data) {
            match m {
                Ok(m) => fspans.push((m.start(), m.end())),
                Err(e) => {
                    fancy_err = Some(e.to_string());
                    break;
                }
            }
        }
        if let Some(e) = fancy_err {
            let c_ours = ours.count(data.as_bytes());
            assert_eq!(c_ours, spans.len() as u64, "count mismatch {pat}");
            let mut o = Vec::new();
            for _ in 0..7 {
                let t = Instant::now();
                black_box(ours.count(data.as_bytes()));
                o.push(t.elapsed().as_secs_f64() * 1e3);
            }
            o.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "{pat:<42} count={c_ours:<8} ours min {:7.2} med {:7.2} | fancy ERROR {e}",
                o[0], o[3]
            );
            continue;
        }
        assert_eq!(spans, fspans, "span mismatch {pat}");
        let c_ours = ours.count(data.as_bytes());
        assert_eq!(c_ours, spans.len() as u64, "count mismatch {pat}");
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
            "{pat:<42} count={c_ours:<8} ours min {:7.2} med {:7.2} | fancy min {:7.2} med {:7.2} | ratio {:.2}x",
            o[0],
            o[3],
            f[0],
            f[3],
            f[0] / o[0]
        );
    }
}
