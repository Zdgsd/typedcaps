//! Three-way bench counterpart: same modes/work as plain Rust
//! bench.rs and Blood main.blood, with typedcaps capability tokens.
//! Usage: bench_three_way <search|walk|json|hash|hello> [path]

use std::path::Path;
use typedcaps::{needs, provide};

needs! {
    fn walk(p: &Path, c: &mut u64, s: &mut u64) needs _fs: Fs -> () {
        for e in std::fs::read_dir(p).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            if m.is_dir() { walk(&e.path(), c, s, _fs) } else { *c += 1; *s += m.len() }
        }
    }
}

needs! {
    fn run(mode: &str, arg: &str) needs fs: Fs, _host: Host -> () {
        match mode {
            "search" => {
                let d = std::fs::read(arg).unwrap();
                let pat = b"ERROR";
                let mut n = 0u64;
                let mut i = 0;
                while i + 5 <= d.len() {
                    if &d[i..i + 5] == pat { n += 1; i += 5 } else { i += 1 }
                }
                println!("{n}")
            }
            "walk" => {
                let (mut c, mut s) = (0, 0);
                walk(Path::new(arg), &mut c, &mut s, fs);
                println!("{c} {s}")
            }
            "json" => {
                let mut total = 0u64;
                for i in 0..100000u64 {
                    let s = format!("{{\"id\":{},\"name\":\"item{}\",\"price\":{}}}", i, i, i * 3);
                    total += s.len() as u64;
                    let id: u64 = s.split("\"id\":").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
                    total += id
                }
                println!("{total}")
            }
            "hash" => {
                let d = std::fs::read(arg).unwrap();
                let mut h: u64 = 0xcbf29ce484222325;
                for b in d { h ^= b as u64; h = h.wrapping_mul(0x100000001b3) }
                println!("{h}")
            }
            "search_fast" => {
                let d = std::fs::read(arg).unwrap();
                println!("{}", typedcaps::fast::count_substring(&d, b"ERROR"))
            }
            "search_stream" => {
                println!("{}", typedcaps::fast::count_substring_file(Path::new(arg), b"ERROR").unwrap())
            }
            "walk_fast" => {
                let (c, s) = typedcaps::fast::walk_count_size(Path::new(arg)).unwrap();
                println!("{c} {s}")
            }
            "walk_par" => {
                let (c, s) = typedcaps::fast::walk_count_size_parallel(Path::new(arg), 0).unwrap();
                println!("{c} {s}")
            }
            "hash_fast" => {
                // Different hash than FNV (see fast::fast_hash):
                // output intentionally not comparable to hash mode.
                let d = std::fs::read(arg).unwrap();
                println!("{}", typedcaps::fast::fast_hash(&d, 0))
            }
            "json_fast" => {
                let mut total = 0u64;
                let mut buf = String::with_capacity(64);
                for i in 0..100000u64 {
                    total += typedcaps::fast::write_item_json(&mut buf, i, i * 3) as u64;
                    total += typedcaps::fast::parse_item_id(&buf).unwrap();
                }
                println!("{total}")
            }
            _ => println!("hello from rust2"),
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mode = a.get(1).map(|s| s.as_str()).unwrap_or("hello");
    let arg = a.get(2).map(|s| s.as_str()).unwrap_or("");
    provide!(fs: Fs, host: Host => run(mode, arg, fs, host));
}
