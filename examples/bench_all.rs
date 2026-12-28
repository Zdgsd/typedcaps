//! Comprehensive with-vs-without typedcaps benchmarks.
//! Run: cargo run --release --offline --example bench_all
//! Methodology: interleaved AB/BA rounds, median of 9, black_box on
//! inputs/results, identical work both sides, results asserted equal.

use std::hint::black_box;
use std::time::Instant;
use typedcaps::{needs, provide, refinement, verify, Fs, Host, Net, Verdict};

fn median(mut xs: Vec<f64>) -> f64 {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    xs[xs.len() / 2]
}

/// Time `a` and `b` interleaved; returns (median_a_ms, median_b_ms).
fn race<A: FnMut() -> u64, B: FnMut() -> u64>(mut a: A, mut b: B) -> (f64, f64) {
    black_box(a());
    black_box(b());
    let (mut ta, mut tb) = (Vec::new(), Vec::new());
    for round in 0..9 {
        if round % 2 == 0 {
            let t = Instant::now();
            black_box(a());
            ta.push(t.elapsed().as_secs_f64() * 1e3);
            let t = Instant::now();
            black_box(b());
            tb.push(t.elapsed().as_secs_f64() * 1e3);
        } else {
            let t = Instant::now();
            black_box(b());
            tb.push(t.elapsed().as_secs_f64() * 1e3);
            let t = Instant::now();
            black_box(a());
            ta.push(t.elapsed().as_secs_f64() * 1e3);
        }
    }
    (median(ta), median(tb))
}

fn report(name: &str, plain: f64, caps: f64, unit: &str) {
    println!(
        "| {name} | {plain:.3} {unit} | {caps:.3} {unit} | {:.3}x |",
        caps / plain
    );
}

// --- workload 1: hash loop (compute-bound) ---
#[inline(never)]
fn hash_plain(data: &[u8], iters: u64) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for _ in 0..iters {
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    h
}
needs! {
    #[inline(never)]
    fn hash_caps(data: &[u8], iters: u64) needs Host -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for _ in 0..iters { for &b in data { h ^= b as u64; h = h.wrapping_mul(0x100_0000_01b3); } }
        h
    }
}

// --- workload 2: many small calls (call-bound) ---
#[inline(never)]
fn small_plain(x: u64) -> u64 {
    x.wrapping_mul(31).wrapping_add(7)
}
needs! {
    #[inline(never)]
    fn small_caps(x: u64) needs Fs, Net -> u64 { x.wrapping_mul(31).wrapping_add(7) }
}

// --- workload 3: refinement vs manual check ---
refinement!(Month, u8, |v| (1..=12).contains(v));

fn main() {
    println!("| workload | plain Rust | with typedcaps | ratio |");
    println!("|---|---|---|---|");

    let data: Vec<u8> = (0..64u8).collect();
    let d = black_box(&data[..]);
    let (p, c) = race(
        || hash_plain(d, black_box(200_000)),
        || provide!(host: Host => hash_caps(d, black_box(200_000), host)),
    );
    report("FNV-1a 64B x200k (compute)", p, c, "ms");
    assert_eq!(
        hash_plain(d, 1000),
        provide!(h: Host => hash_caps(d, 1000, h))
    );

    let (p, c) = race(
        || {
            let mut s = 0u64;
            for i in 0..5_000_000u64 {
                s = small_plain(black_box(s ^ i));
            }
            s
        },
        || provide!(fs: Fs, net: Net => { let mut s = 0u64; for i in 0..5_000_000u64 { s = small_caps(black_box(s ^ i), fs, net); } s }),
    );
    report("5M small calls, 2 tokens (call-bound)", p, c, "ms");

    // provide! scope minted per call vs plain call
    let (p, c) = race(
        || {
            let mut s = 0u64;
            for i in 0..5_000_000u64 {
                s = small_plain(black_box(s ^ i));
            }
            s
        },
        || {
            let mut s = 0u64;
            for i in 0..5_000_000u64 {
                s = provide!(fs: Fs, net: Net => small_caps(black_box(s ^ i), fs, net));
            }
            s
        },
    );
    report("5M calls, provide! per call", p, c, "ms");

    // refinement check vs manual range check, same accept/reject mix
    let inputs: Vec<u8> = (0..=255u8).collect();
    let inp = black_box(&inputs[..]);
    let (p, c) = race(
        || {
            let mut s = 0u64;
            for _ in 0..200_000 {
                for &v in inp {
                    if (1..=12).contains(&v) {
                        s += v as u64;
                    }
                }
            }
            s
        },
        || {
            let mut s = 0u64;
            for _ in 0..200_000 {
                for &v in inp {
                    if let Some(m) = Month::check(v) {
                        s += m.get() as u64;
                    }
                }
            }
            s
        },
    );
    report("refinement check 51.2M vs manual if", p, c, "ms");

    // --- property test throughput + shrink demo ---
    let t = Instant::now();
    let r = typedcaps::run_property::<(u16, u16), _>(1_000_000, |(a, b)| {
        black_box(a as u32 + b as u32) == black_box(b as u32 + a as u32)
    });
    println!(
        "\nproperty: 1M seeds in {:.2} ms, result ok={}",
        t.elapsed().as_secs_f64() * 1e3,
        r.is_ok()
    );
    let fail = typedcaps::run_property::<u16, _>(10_000, |x| x < 10);
    match fail {
        Err(f) => println!(
            "property shrink demo: seed={} original={} shrunk={} steps={}",
            f.seed, f.original, f.shrunk, f.shrink_steps
        ),
        Ok(()) => println!("property shrink demo: unexpectedly passed"),
    }

    // --- verify model checking throughput ---
    #[derive(Clone, Copy, PartialEq, Eq, std::hash::Hash)]
    struct Counter {
        n: u32,
    }
    let t = Instant::now();
    let v = verify! {
        init: Counter { n: 0 },
        actions: [
            "inc" => |s: &Counter| (s.n < 100_000).then(|| Counter { n: s.n + 1 }),
            "reset" => |s: &Counter| (s.n > 0).then_some(Counter { n: 0 }),
        ],
        invariant: |s: &Counter| s.n <= 100_000,
        bound: 1_000_000,
    };
    let ms = t.elapsed().as_secs_f64() * 1e3;
    match v {
        Verdict::Proved { states } => println!(
            "verify: PROVED {states} states in {ms:.1} ms ({:.0} states/ms)",
            states as f64 / ms
        ),
        other => println!("verify: {other:?} in {ms:.1} ms"),
    }
    println!(
        "token sizes: Fs={} Host={} Net={} bytes",
        core::mem::size_of::<Fs>(),
        core::mem::size_of::<Host>(),
        core::mem::size_of::<Net>()
    );
}
