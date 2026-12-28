//! Zero-runtime-cost check: FNV-1a hash loop, plain vs. capability-
//! token version. Rounds are interleaved and the order alternates
//! each round (AB, BA, AB, ...) to cancel drift/thermal bias.
//!
//! Run: cargo run --release --offline --example bench

use std::hint::black_box;
use std::time::Instant;
use typedcaps::{needs, provide, Host};

const ITERS: u64 = 200_000;
const ROUNDS: usize = 9;

#[inline(never)]
fn hash_plain(data: &[u8], iters: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for _ in 0..iters {
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

needs! {
    // Same body, plus a Host token parameter (zero-sized).
    #[inline(never)]
    fn hash_caps(data: &[u8], iters: u64) needs Host -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for _ in 0..iters {
            for &b in data {
                h ^= b as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h
    }
}

fn median(mut xs: Vec<f64>) -> f64 {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    xs[xs.len() / 2]
}

fn main() {
    assert_eq!(core::mem::size_of::<Host>(), 0);
    let data: Vec<u8> = (0..64u8).collect();
    let data = black_box(&data[..]);

    // Warm up both paths.
    black_box(hash_plain(data, 10_000));
    provide!(host: Host => black_box(hash_caps(data, 10_000, host)));

    let mut plain_ms = Vec::new();
    let mut caps_ms = Vec::new();
    let mut checksum: u64 = 0;

    println!("| round | order | plain (ms) | with caps (ms) |");
    println!("|---|---|---|---|");
    for round in 0..ROUNDS {
        let (p, c, order);
        if round % 2 == 0 {
            order = "plain→caps";
            let t = Instant::now();
            checksum = checksum.wrapping_add(black_box(hash_plain(data, black_box(ITERS))));
            p = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            checksum = checksum.wrapping_add(provide!(host: Host => {
                black_box(hash_caps(data, black_box(ITERS), host))
            }));
            c = t.elapsed().as_secs_f64() * 1e3;
        } else {
            order = "caps→plain";
            let t = Instant::now();
            checksum = checksum.wrapping_add(provide!(host: Host => {
                black_box(hash_caps(data, black_box(ITERS), host))
            }));
            c = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            checksum = checksum.wrapping_add(black_box(hash_plain(data, black_box(ITERS))));
            p = t.elapsed().as_secs_f64() * 1e3;
        }
        plain_ms.push(p);
        caps_ms.push(c);
        println!("| {round} | {order} | {p:.3} | {c:.3} |");
    }

    let (pm, cm) = (median(plain_ms.clone()), median(caps_ms.clone()));
    let pmin = plain_ms.iter().cloned().fold(f64::INFINITY, f64::min);
    let cmin = caps_ms.iter().cloned().fold(f64::INFINITY, f64::min);
    println!();
    println!("workload: FNV-1a over 64 bytes x {ITERS} iterations per timing");
    println!("plain:     median {pm:.3} ms, min {pmin:.3} ms");
    println!("with caps: median {cm:.3} ms, min {cmin:.3} ms");
    println!("median ratio caps/plain: {:.4}", cm / pm);
    println!("checksum (both paths must agree per call): {checksum:#018x}");
    // Sanity: identical results with and without the token.
    let a = hash_plain(data, 1_000);
    let b = provide!(host: Host => hash_caps(data, 1_000, host));
    assert_eq!(a, b);
    println!("hash_plain == hash_caps for same input: yes");
}
