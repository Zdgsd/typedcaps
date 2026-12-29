//! Tier 0+1 race patterns (SIMD prefilters, bytecode
//! backtracker, required-literal anchoring / Seek) vs
//! fancy-regex, on the deterministic 10MiB synthetic log from
//! the track-B spike. Identical spans asserted for every
//! pattern; count timed interleaved, min/median reported.
//! Run: cargo run --release -p typedcaps-bench --bin bench_tier01
use std::hint::black_box;
use std::time::Instant;
use typedcaps::fast::Regex;

fn corpus(target: usize) -> Vec<u8> {
    let mut s: u64 = 0x1234_5678_9abc_def0;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let users = [
        "alice", "bob", "carol_x", "dave", "erin", "frank", "grace", "heidi",
    ];
    let actions = [
        "fetch", "store", "query", "update", "delete", "render", "search",
    ];
    let msgs = [
        "request completed ok",
        "cache miss for key",
        "retry scheduled soon",
        "connection pool healthy",
        "timeout timeout while waiting",
        "shard rebalance finished",
        "gc pause observed",
        "upstream latency rising",
    ];
    let mut out = Vec::with_capacity(target + 256);
    let mut line = 0u64;
    while out.len() < target {
        line += 1;
        let r = rnd();
        let level = match r % 100 {
            0..=1 => "ERROR",
            2..=6 => "WARN",
            _ => "INFO",
        };
        let status = [200, 200, 200, 201, 301, 404, 500][(r >> 8) as usize % 7];
        let text = format!(
            "2026-12-28T21:{:02}:{:02} {} worker-{} request id={:08x} user={} action={} status={} latency={}ms msg={}\n",
            (line / 60) % 60,
            line % 60,
            level,
            r % 8,
            (r >> 16) as u32,
            users[(r >> 24) as usize % users.len()],
            actions[(r >> 32) as usize % actions.len()],
            status,
            r % 900 + 3,
            msgs[(r >> 40) as usize % msgs.len()],
        );
        out.extend_from_slice(text.as_bytes());
    }
    out.truncate(target);
    out
}

fn main() {
    let data = corpus(10 * 1024 * 1024);
    let text = String::from_utf8(data.clone()).unwrap();
    println!(
        "bytes {} lines {}",
        data.len(),
        data.iter().filter(|&&b| b == b'\n').count()
    );
    let patterns: &[&str] = &[
        r"(\w+) \1",
        "ERROR|WARN",
        "worker",
        r"(?<=status=)\d+",
        r"(\w+) (\w+) \2",
        r"([a-z]+) \1",
        r"(\w+) .*timeout \1",
    ];
    for pat in patterns {
        let ours = Regex::new(pat).unwrap();
        let fancy = fancy_regex::Regex::new(pat).unwrap();
        let mut spans = Vec::new();
        let mut pos = 0usize;
        while let Some((a, b)) = ours.find_from(&data, pos) {
            spans.push((a, b));
            pos = if b > a { b } else { b + 1 };
            if pos > data.len() {
                break;
            }
        }
        let mut fspans = Vec::new();
        let mut fancy_err = None;
        for m in fancy.find_iter(&text) {
            match m {
                Ok(m) => fspans.push((m.start(), m.end())),
                Err(e) => {
                    fancy_err = Some(e.to_string());
                    break;
                }
            }
        }
        if let Some(e) = fancy_err {
            println!("{pat:<28} count={:<8} fancy ERROR {e}", spans.len());
            continue;
        }
        assert_eq!(spans, fspans, "span mismatch {pat}");
        assert_eq!(
            ours.count(&data),
            spans.len() as u64,
            "count mismatch {pat}"
        );
        let (mut o, mut f) = (Vec::new(), Vec::new());
        for _ in 0..9 {
            let t = Instant::now();
            black_box(ours.count(&data));
            o.push(t.elapsed().as_secs_f64() * 1e3);
            let t = Instant::now();
            black_box(fancy.find_iter(&text).count());
            f.push(t.elapsed().as_secs_f64() * 1e3);
        }
        o.sort_by(|a, b| a.partial_cmp(b).unwrap());
        f.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "{pat:<28} count={:<8} ours min {:8.3} med {:8.3} | fancy min {:8.3} med {:8.3} | ratio {:.2}x",
            spans.len(),
            o[0],
            o[4],
            f[0],
            f[4],
            f[0] / o[0]
        );
    }
}
