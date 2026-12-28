//! typedcaps standard benchmark framework — reproducible
//! with/without comparison anyone can run and report.
//!
//! One command:
//!   cargo run --release --example bench
//! Quick smoke run:
//!   cargo run --release --example bench -- --quick
//! Settings matrix + report files:
//!   cargo run --release --example bench -- --matrix \
//!       --threads 1,2,4 --chunks 64KiB,1MiB --size-mb 50 \
//!       --json bench.json --md bench.md
//!
//! Methodology (see BENCHMARKING.md): deterministic datasets,
//! identical-output verification for every variant, interleaved
//! rotating order across rounds to cancel drift/thermal bias,
//! min/median/p95 reported. Variants per workload:
//!   plain     — idiomatic std-only Rust, no typedcaps
//!   typedcaps — same body gated by capability tokens (zero-sized)
//!   fast      — typedcaps::fast helpers, where applicable
//!
//! Workloads: search, walk, JSON, hash, startup, binary size.

use std::collections::BTreeMap;
use std::hint::black_box;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;
use typedcaps::{fast, needs, provide};

type Variant<'a> = (&'a str, Box<dyn FnMut() -> String>);

struct Config {
    rounds: usize,
    size_mb: usize,
    files: usize,
    threads: Vec<usize>,
    chunks: Vec<usize>,
    matrix: bool,
    json: Option<PathBuf>,
    md: Option<PathBuf>,
    profile: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            rounds: 9,
            size_mb: 50,
            files: 10_000,
            threads: vec![0],
            chunks: vec![1 << 20],
            matrix: false,
            json: None,
            md: None,
            profile: if cfg!(debug_assertions) {
                "debug (NOT comparable - use --release)".into()
            } else {
                "release".into()
            },
        }
    }
}

fn parse_size(s: &str) -> usize {
    let (num, mult) = if let Some(n) = s.strip_suffix("KiB") {
        (n, 1usize << 10)
    } else if let Some(n) = s.strip_suffix("MiB") {
        (n, 1usize << 20)
    } else if let Some(n) = s.strip_suffix('K') {
        (n, 1usize << 10)
    } else if let Some(n) = s.strip_suffix('M') {
        (n, 1usize << 20)
    } else {
        (s, 1usize)
    };
    num.parse::<usize>().unwrap_or(0) * mult
}

fn parse_args() -> Config {
    let mut cfg = Config::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        macro_rules! next {
            () => {{
                i += 1;
                args.get(i).cloned().unwrap_or_default()
            }};
        }
        match args[i].as_str() {
            "--quick" => {
                cfg.rounds = 5;
                cfg.size_mb = 5;
                cfg.files = 2_000;
            }
            "--matrix" => cfg.matrix = true,
            "--rounds" => cfg.rounds = next!().parse().unwrap_or(9).max(1),
            "--size-mb" => cfg.size_mb = next!().parse().unwrap_or(50).max(1),
            "--files" => cfg.files = next!().parse().unwrap_or(10_000).max(1),
            "--threads" => {
                cfg.threads = next!().split(',').filter_map(|s| s.parse().ok()).collect()
            }
            "--chunks" => cfg.chunks = next!().split(',').map(parse_size).collect(),
            "--json" => cfg.json = Some(PathBuf::from(next!())),
            "--md" => cfg.md = Some(PathBuf::from(next!())),
            "--profile" => cfg.profile = next!(),
            "--help" | "-h" => {
                println!(
                    "usage: bench [--quick] [--matrix] [--rounds N] \
                     [--size-mb N] [--files N] [--threads 1,2,4] \
                     [--chunks 64KiB,1MiB] [--profile LABEL] \
                     [--json PATH] [--md PATH]"
                );
                std::process::exit(0);
            }
            other => eprintln!("unknown arg: {other} (see --help)"),
        }
        i += 1;
    }
    if cfg.threads.is_empty() {
        cfg.threads = vec![0];
    }
    if cfg.chunks.is_empty() {
        cfg.chunks = vec![1 << 20];
    }
    cfg
}

#[derive(Clone)]
struct Stats {
    min: f64,
    median: f64,
    p95: f64,
}

fn stats(mut xs: Vec<f64>) -> Stats {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = xs.len();
    Stats {
        min: xs[0],
        median: xs[n / 2],
        p95: xs[((n as f64 * 0.95).ceil() as usize).min(n) - 1],
    }
}

struct Row {
    workload: String,
    variant: String,
    settings: String,
    output: String,
    stats: Option<Stats>,
    size_bytes: Option<u64>,
}

/// Race variants interleaved with rotating order; verify outputs.
fn race(
    workload: &str,
    settings: &str,
    rounds: usize,
    variants: Vec<Variant>,
    rows: &mut Vec<Row>,
) {
    let mut variants = variants;
    let mut expected: Option<String> = None;
    for (name, f) in variants.iter_mut() {
        let out = f();
        match &expected {
            None => expected = Some(out),
            Some(e) => assert_eq!(&out, e, "OUTPUT MISMATCH {workload}/{name}"),
        }
    }
    let expected = expected.unwrap();
    let mut times: Vec<Vec<f64>> = vec![Vec::new(); variants.len()];
    for round in 0..rounds {
        for k in 0..variants.len() {
            let idx = (k + round) % variants.len();
            let t = Instant::now();
            let out = (variants[idx].1)();
            times[idx].push(t.elapsed().as_secs_f64() * 1e3);
            assert_eq!(out, expected, "output drift in {workload}");
            black_box(out);
        }
    }
    for (i, (name, _)) in variants.iter().enumerate() {
        rows.push(Row {
            workload: workload.into(),
            variant: (*name).into(),
            settings: settings.into(),
            output: expected.clone(),
            stats: Some(stats(times[i].clone())),
            size_bytes: None,
        });
    }
}

fn search_plain(path: &Path) -> u64 {
    let data = std::fs::read(path).unwrap();
    data.windows(5).filter(|w| *w == b"ERROR").count() as u64
}
needs! {
    fn search_caps(path: &Path) needs Fs -> u64 {
        let data = std::fs::read(path).unwrap();
        data.windows(5).filter(|w| *w == b"ERROR").count() as u64
    }
}

fn walk_plain(root: &Path) -> (u64, u64) {
    fn rec(dir: &Path, acc: &mut (u64, u64)) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let md = e.metadata().unwrap();
            if md.is_dir() {
                rec(&e.path(), acc);
            } else {
                acc.0 += 1;
                acc.1 += md.len();
            }
        }
    }
    let mut acc = (0, 0);
    rec(root, &mut acc);
    acc
}
needs! {
    fn walk_caps(root: &Path) needs Fs -> (u64, u64) { walk_plain(root) }
}

fn json_plain(n: u64) -> u64 {
    let mut sum = 0u64;
    for id in 0..n {
        let s = format!(
            "{{\"id\":{id},\"name\":\"item{id}\",\"price\":{}}}",
            id * 7 % 1000
        );
        let start = s.find("\"id\":").unwrap() + 5;
        let v: u64 = s[start..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap();
        sum = sum.wrapping_add(v);
    }
    sum
}
needs! {
    fn json_caps(n: u64) needs Host -> u64 { json_plain(n) }
}
fn json_fast(n: u64) -> u64 {
    let mut buf = String::with_capacity(64);
    let mut sum = 0u64;
    for id in 0..n {
        fast::write_item_json(&mut buf, id, id * 7 % 1000);
        sum = sum.wrapping_add(fast::parse_item_id(&buf).unwrap());
    }
    sum
}

fn hash_plain(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}
needs! {
    fn hash_caps(data: &[u8]) needs Host -> u64 { hash_plain(data) }
}

fn make_log(path: &Path, size_mb: usize) {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let target = size_mb * 1024 * 1024;
    let mut written = 0usize;
    let mut i = 0u64;
    while written < target {
        let level = if i % 17 == 0 { "ERROR" } else { "INFO " };
        let line = format!(
            "2026-01-01T00:00:00 {level} worker-{} request {} completed in {}ms path=/api/v1/items/{}\n",
            i % 8,
            i,
            i % 997,
            i % 100_000
        );
        written += line.len();
        f.write_all(line.as_bytes()).unwrap();
        i += 1;
    }
}

fn make_tree(root: &Path, files: usize) {
    let dirs = (files / 100).max(1);
    for d in 0..dirs {
        let dir = root.join(format!("dir{d:04}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..(files / dirs) {
            let n = d * (files / dirs) + f;
            std::fs::write(
                dir.join(format!("file{f:04}.txt")),
                vec![b'x'; (n % 512) + 1],
            )
            .unwrap();
        }
    }
}

fn machine_info() -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    m.insert("os".into(), std::env::consts::OS.into());
    m.insert("arch".into(), std::env::consts::ARCH.into());
    m.insert(
        "cpus".into(),
        std::thread::available_parallelism()
            .map(|n| n.get().to_string())
            .unwrap_or_else(|_| "unknown".into()),
    );
    if let Ok(cpu) = std::fs::read_to_string("/proc/cpuinfo") {
        if let Some(model) = cpu.lines().find(|l| l.starts_with("model name")) {
            m.insert(
                "cpu".into(),
                model.split(':').nth(1).unwrap_or("").trim().into(),
            );
        }
    }
    if let Ok(mem) = std::fs::read_to_string("/proc/meminfo") {
        if let Some(total) = mem.lines().next() {
            m.insert("mem".into(), total.trim().into());
        }
    }
    m
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn main() {
    if std::env::args().any(|a| a == "--noop" || a == "--noop-caps") {
        return;
    }
    let cfg = parse_args();
    let tmp = std::env::temp_dir().join(format!("typedcaps-bench-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let log = tmp.join("bench.log");
    let tree = tmp.join("tree");
    eprintln!(
        "generating datasets: {}MB log, {} files...",
        cfg.size_mb, cfg.files
    );
    make_log(&log, cfg.size_mb);
    make_tree(&tree, cfg.files);
    let hash_data = std::fs::read(&log).unwrap();

    let mut rows: Vec<Row> = Vec::new();
    let chunk_sets: Vec<usize> = if cfg.matrix {
        cfg.chunks.clone()
    } else {
        vec![cfg.chunks[0]]
    };
    let thread_sets: Vec<usize> = if cfg.matrix {
        cfg.threads.clone()
    } else {
        vec![cfg.threads[0]]
    };

    for &chunk in &chunk_sets {
        let (l1, l2, l3) = (log.clone(), log.clone(), log.clone());
        race(
            "search",
            &format!("size={}MB chunk={}KiB", cfg.size_mb, chunk / 1024),
            cfg.rounds,
            vec![
                ("plain", Box::new(move || search_plain(&l1).to_string())),
                (
                    "typedcaps",
                    Box::new(move || provide!(fs: Fs => search_caps(&l2, fs)).to_string()),
                ),
                (
                    "fast-streaming",
                    Box::new(move || {
                        let f = std::fs::File::open(&l3).unwrap();
                        fast::count_substring_reader(
                            std::io::BufReader::with_capacity(chunk, f),
                            b"ERROR",
                            chunk,
                        )
                        .unwrap()
                        .to_string()
                    }),
                ),
            ],
            &mut rows,
        );
    }

    for &threads in &thread_sets {
        let (t1, t2, t3) = (tree.clone(), tree.clone(), tree.clone());
        race(
            "walk",
            &format!("files={} threads={}", cfg.files, threads),
            cfg.rounds,
            vec![
                ("plain", Box::new(move || format!("{:?}", walk_plain(&t1)))),
                (
                    "typedcaps",
                    Box::new(move || format!("{:?}", provide!(fs: Fs => walk_caps(&t2, fs)))),
                ),
                (
                    "fast-parallel",
                    Box::new(move || {
                        format!(
                            "{:?}",
                            fast::walk_count_size_parallel(&t3, threads).unwrap()
                        )
                    }),
                ),
            ],
            &mut rows,
        );
    }

    let n = 100_000u64;
    race(
        "json",
        &format!("items={n}"),
        cfg.rounds,
        vec![
            ("plain", Box::new(move || json_plain(n).to_string())),
            (
                "typedcaps",
                Box::new(move || provide!(h: Host => json_caps(n, h)).to_string()),
            ),
            ("fast", Box::new(move || json_fast(n).to_string())),
        ],
        &mut rows,
    );

    let (d1, d2, d3) = (hash_data.clone(), hash_data.clone(), hash_data);
    race(
        "hash-fnv1a",
        &format!("size={}MB", cfg.size_mb),
        cfg.rounds,
        vec![
            ("plain", Box::new(move || hash_plain(&d1).to_string())),
            (
                "typedcaps",
                Box::new(move || provide!(h: Host => hash_caps(&d2, h)).to_string()),
            ),
            (
                "fast",
                Box::new(move || fast::fnv1a(&d3, 0xcbf2_9ce4_8422_2325).to_string()),
            ),
        ],
        &mut rows,
    );

    let exe = std::env::current_exe().unwrap();
    let (e1, e2) = (exe.clone(), exe.clone());
    race(
        "startup",
        "spawn self --noop",
        cfg.rounds.max(15),
        vec![
            (
                "plain",
                Box::new(move || {
                    std::process::Command::new(&e1)
                        .arg("--noop")
                        .status()
                        .unwrap()
                        .success()
                        .to_string()
                }),
            ),
            (
                "typedcaps",
                Box::new(move || {
                    std::process::Command::new(&e2)
                        .arg("--noop-caps")
                        .status()
                        .unwrap()
                        .success()
                        .to_string()
                }),
            ),
        ],
        &mut rows,
    );

    let size = std::fs::metadata(&exe).map(|m| m.len()).unwrap_or(0);
    rows.push(Row {
        workload: "binary".into(),
        variant: "bench-example".into(),
        settings: format!("profile={}", cfg.profile),
        output: size.to_string(),
        stats: None,
        size_bytes: Some(size),
    });

    let info = machine_info();
    let mut md = String::new();
    md.push_str("# typedcaps benchmark report\n\n");
    md.push_str(&format!(
        "Rounds: {} (interleaved, rotating order) - profile: {} - \
         outputs verified identical across variants\n\n",
        cfg.rounds, cfg.profile
    ));
    md.push_str("Machine: ");
    md.push_str(
        &info
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" - "),
    );
    md.push_str(
        "\n\n| workload | variant | settings | min ms | median ms | p95 ms | vs plain (median) | output |\n",
    );
    md.push_str("|---|---|---|---|---|---|---|---|\n");
    let plain_median = |w: &str, settings: &str| -> Option<f64> {
        rows.iter()
            .find(|r| r.workload == w && r.variant == "plain" && r.settings == settings)
            .and_then(|r| r.stats.as_ref().map(|s| s.median))
    };
    for r in &rows {
        match (&r.stats, r.size_bytes) {
            (Some(s), _) => {
                let ratio = plain_median(&r.workload, &r.settings)
                    .map(|p| format!("{:.3}x", s.median / p))
                    .unwrap_or_else(|| "-".into());
                md.push_str(&format!(
                    "| {} | {} | {} | {:.3} | {:.3} | {:.3} | {} | {} |\n",
                    r.workload, r.variant, r.settings, s.min, s.median, s.p95, ratio, r.output
                ));
            }
            (None, Some(bytes)) => {
                md.push_str(&format!(
                    "| {} | {} | {} | {} bytes | | | | {} |\n",
                    r.workload, r.variant, r.settings, bytes, r.output
                ));
            }
            _ => {}
        }
    }
    print!("{md}");
    if let Some(p) = &cfg.md {
        std::fs::write(p, &md).unwrap();
        eprintln!("wrote {}", p.display());
    }
    if let Some(p) = &cfg.json {
        let mut j = String::from("{\n  \"machine\": {");
        j.push_str(
            &info
                .iter()
                .map(|(k, v)| format!("\"{}\": \"{}\"", esc(k), esc(v)))
                .collect::<Vec<_>>()
                .join(", "),
        );
        j.push_str(&format!(
            "}},\n  \"rounds\": {}, \"profile\": \"{}\",\n  \"rows\": [\n",
            cfg.rounds,
            esc(&cfg.profile)
        ));
        let lines: Vec<String> = rows
            .iter()
            .map(|r| match &r.stats {
                Some(s) => format!(
                    "    {{\"workload\": \"{}\", \"variant\": \"{}\", \
                     \"settings\": \"{}\", \"output\": \"{}\", \
                     \"min_ms\": {:.3}, \"median_ms\": {:.3}, \"p95_ms\": {:.3}}}",
                    esc(&r.workload),
                    esc(&r.variant),
                    esc(&r.settings),
                    esc(&r.output),
                    s.min,
                    s.median,
                    s.p95
                ),
                None => format!(
                    "    {{\"workload\": \"{}\", \"variant\": \"{}\", \
                     \"settings\": \"{}\", \"output\": \"{}\", \
                     \"size_bytes\": {}}}",
                    esc(&r.workload),
                    esc(&r.variant),
                    esc(&r.settings),
                    esc(&r.output),
                    r.size_bytes.unwrap_or(0)
                ),
            })
            .collect();
        j.push_str(&lines.join(",\n"));
        j.push_str("\n  ]\n}\n");
        std::fs::write(p, j).unwrap();
        eprintln!("wrote {}", p.display());
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
