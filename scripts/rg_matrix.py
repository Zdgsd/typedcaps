#!/usr/bin/env python3
"""rg vs tgrep matrix: identical-output verified, interleaved timing.
Usage: rg_matrix.py [rounds] [data_dir]  (generates data if absent)"""
import os, random, statistics, subprocess, sys, time
from pathlib import Path

ROUNDS = int(sys.argv[1]) if len(sys.argv) > 1 else 11
DATA = Path(sys.argv[2]) if len(sys.argv) > 2 else Path.home() / "workspace/typedcaps-rg-bench-data"
TGREP = Path(__file__).resolve().parent.parent / "target/release/tgrep"

def gen():
    if (DATA / ".done").exists():
        return
    DATA.mkdir(parents=True, exist_ok=True)
    rng = random.Random(42)
    words = "the quick brown fox jumps over lazy dog path=/var/log/app request handled status ok latency".split()
    def logline(i):
        r = rng.random()
        lvl = "ERROR" if r < 0.15 else ("WARN" if r < 0.25 else "INFO")
        return (f"2026-12-28T10:{i%60:02d}:{i%60:02d} {lvl} worker-{i%8} "
                f"{' '.join(rng.choices(words, k=6))} id={100+i%900}-{1000+i%9000} code={i%500}\n")
    for name, mb in [("log5", 5), ("log50", 50), ("log200", 200)]:
        target = mb * 1024 * 1024
        with open(DATA / f"{name}.log", "w") as f:
            n = 0; i = 0
            while n < target:
                chunk = "".join(logline(i + j) for j in range(2000))
                f.write(chunk); n += len(chunk); i += 2000
    # case variants
    with open(DATA / "case50.log", "w") as f:
        n = 0; i = 0
        variants = ["ERROR", "Error", "error", "eRrOr", "INFO"]
        while n < 50 * 1024 * 1024:
            chunk = "".join(f"{variants[(i+j)%5]} the request path=/x id={100+j%900}-{1000+j%9000} handled ok\n" for j in range(2000))
            f.write(chunk); n += len(chunk); i += 2000
    # many small files: 100 dirs x 100 files, ~2KB each, ERROR in 20%
    for d in range(100):
        p = DATA / "many" / f"d{d:03d}"; p.mkdir(parents=True, exist_ok=True)
        for fi in range(100):
            ext = "rs" if fi % 3 == 0 else "txt"
            lines = []
            for ln in range(30):
                lvl = "ERROR" if (fi % 5 == 0 and ln == 7) else "INFO"
                lines.append(f"{lvl} the file {fi} line {ln} path=/srv/app handled request ok status\n")
            (p / f"f{fi:03d}.{ext}").write_text("".join(lines))
    # deep tree: 50 chains x depth 40, file at each level
    for c in range(50):
        p = DATA / "deep" / f"c{c:02d}"
        for depth in range(40):
            p = p / f"level{depth:02d}"
            p.mkdir(parents=True, exist_ok=True)
            (p / "f.txt").write_text("INFO the deep file\n" + ("ERROR deep hit\n" if depth % 10 == 0 else ""))
    # gitignore tree: 5000 ignored big-ish files + 1000 visible
    gi = DATA / "gitignore"; gi.mkdir(exist_ok=True)
    (gi / ".git").mkdir(exist_ok=True)
    (gi / ".git" / "HEAD").write_text("ref: refs/heads/main\n")
    (gi / ".gitignore").write_text("ignored/\n*.log\n!important.log\n")
    (gi / "ignored").mkdir(exist_ok=True)
    big = ("ERROR ignored the request handled\n" * 200)
    for i in range(5000):
        (gi / "ignored" / f"i{i:04d}.txt").write_text(big)
    for d in range(10):
        p = gi / f"src{d}"; p.mkdir(exist_ok=True)
        for fi in range(100):
            (p / f"s{fi:03d}.txt").write_text("INFO the visible\n" + ("ERROR visible hit\n" if fi % 4 == 0 else ""))
    for i in range(200):
        (gi / f"x{i}.log").write_text("ERROR log\n")
    (gi / "important.log").write_text("ERROR important\n")
    (gi / ".hidden").write_text("ERROR hidden\n")
    # binary: 50MB with early NUL, ERROR throughout
    with open(DATA / "bin50.dat", "wb") as f:
        f.write(b"ERROR\x00binary header\n")
        block = b"ERROR the binary payload request handled ok\n" * 1000
        n = 0
        while n < 50 * 1024 * 1024:
            f.write(block); n += len(block)
    (DATA / ".done").write_text("ok")

CASES = [
    ("literal count-matches 50MB", ["--count-matches", "ERROR", "log50.log"]),
    ("literal count-matches 5MB", ["--count-matches", "ERROR", "log5.log"]),
    ("literal count-matches 200MB", ["--count-matches", "ERROR", "log200.log"]),
    ("literal lines -n 50MB", ["-n", "ERROR", "log50.log"]),
    ("literal -c lines 50MB", ["-c", "ERROR", "log50.log"]),
    ("no-match -c 50MB", ["-c", "ZZQQXNOTPRESENT", "log50.log"]),
    ("common 'the' count-matches 50MB", ["--count-matches", "the", "log50.log"]),
    ("regex ERROR|WARN count-matches", ["--count-matches", "ERROR|WARN", "log50.log"]),
    ("regex ERROR\\s+\\w+ count", ["--count-matches", r"ERROR\s+\w+", "log50.log"]),
    ("regex \\d{3}-\\d{4} count (no literal)", ["--count-matches", r"\d{3}-\d{4}", "log50.log"]),
    ("regex ERR\\w+ count", ["--count-matches", r"ERR\w+", "log50.log"]),
    ("regex ^.*ERROR.*$ lines -c", ["-c", r"^.*ERROR.*$", "log50.log"]),
    ("case-insensitive -i error count", ["-i", "--count-matches", "error", "case50.log"]),
    ("whole-word -w ERROR count", ["-w", "--count-matches", "ERROR", "log50.log"]),
    ("only-matching -o 5MB", ["-o", "ERROR", "log5.log"]),
    ("context -C2 WARN 5MB", ["-C2", "-n", "WARN", "log5.log"]),
    ("many-small tree -n ERROR", ["-n", "ERROR", "many"]),
    ("many-small tree -l ERROR", ["-l", "ERROR", "many"]),
    ("many-small tree -c ERROR", ["-c", "ERROR", "many"]),
    ("many-small no-match -n", ["-n", "ZZQQX", "many"]),
    ("deep tree -n ERROR", ["-n", "ERROR", "deep"]),
    ("gitignore tree -n ERROR", ["-n", "ERROR", "gitignore"]),
    ("gitignore tree --no-ignore -l", ["--no-ignore", "-l", "ERROR", "gitignore"]),
    ("binary explicit -c 50MB", ["-c", "ERROR", "bin50.dat"]),
    ("binary explicit lines msg", ["-n", "ERROR", "bin50.dat"]),
    ("type rust many tree", ["-t", "rust", "-n", "ERROR", "many"]),
    ("glob *.txt many tree", ["-g", "*.txt", "-n", "ERROR", "many"]),
    ("regex tree ERROR|WARN many", ["-n", "ERROR|WARN", "many"]),
]

def run(cmd):
    t0 = time.perf_counter()
    r = subprocess.run(cmd, cwd=DATA, capture_output=True)
    return (time.perf_counter() - t0) * 1000, r.stdout, r.returncode

def main():
    gen()
    print(f"data={DATA} rounds={ROUNDS} tgrep={TGREP}")
    print(subprocess.run(["rg", "--version"], capture_output=True, text=True).stdout.splitlines()[0])
    print(f"| case | rg min/med | tgrep min/med | ratio min | identical |")
    print(f"|---|---|---|---|---|")
    wins = losses = 0
    filt = os.environ.get("FILTER", "")
    cases = [(n, a) for n, a in CASES if filt in n]
    for name, args in cases:
        rg_cmd = ["rg"] + args
        tg_cmd = [str(TGREP)] + args
        # warmup + identity (sorted lines: rg parallel order differs)
        _, rg_out, rg_rc = run(rg_cmd)
        _, tg_out, tg_rc = run(tg_cmd)
        identical = sorted(rg_out.splitlines()) == sorted(tg_out.splitlines()) and rg_rc == tg_rc
        rg_t, tg_t = [], []
        for rnd in range(ROUNDS):
            order = [(rg_cmd, rg_t), (tg_cmd, tg_t)] if rnd % 2 == 0 else [(tg_cmd, tg_t), (rg_cmd, rg_t)]
            for cmd, acc in order:
                ms, _, _ = run(cmd)
                acc.append(ms)
        rg_min, tg_min = min(rg_t), min(tg_t)
        ratio = rg_min / tg_min if tg_min else 0
        if identical and tg_min < rg_min: wins += 1
        elif identical: losses += 1
        print(f"| {name} | {rg_min:.1f}/{statistics.median(rg_t):.1f} | {tg_min:.1f}/{statistics.median(tg_t):.1f} | {ratio:.2f}x | {'YES' if identical else 'NO rc='+str(rg_rc)+'/'+str(tg_rc)+' bytes='+str(len(rg_out))+'/'+str(len(tg_out))} |", flush=True)
    print(f"wins={wins} losses={losses} of {len(cases)}")

if __name__ == "__main__":
    main()
