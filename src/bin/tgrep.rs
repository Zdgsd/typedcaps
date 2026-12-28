//! tgrep — ripgrep-compatible subset CLI over typedcaps::search.
//! Flags: -F -i -w -c --count-matches -l -o -n -A/-B/-C -g -t
//! --hidden --no-ignore -u/-uu/-uuu -a --binary --mmap/--no-mmap
//! -j/--threads --max-depth -e --sort (output always path-sorted).
use std::io::Write;
use std::path::PathBuf;
use typedcaps::search::{search_paths, SearchMode, SearchOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = SearchOptions::new("");
    let mut pattern: Option<String> = None;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut i = 0usize;
    let mut only_paths = false;
    let mut unrestricted = 0u8;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if only_paths || !a.starts_with('-') || a == "-" {
            if pattern.is_none() {
                pattern = Some(a.clone());
            } else {
                paths.push(PathBuf::from(a));
            }
            continue;
        }
        if a == "--" {
            only_paths = true;
            continue;
        }
        // long flags with =value
        let (flag, inline_val): (&str, Option<String>) = if a.starts_with("--") {
            match a.split_once('=') {
                Some((f, v)) => (f, Some(v.to_string())),
                None => (a.as_str(), None),
            }
        } else {
            (a.as_str(), None)
        };
        let take = |i: &mut usize| -> String {
            if let Some(v) = &inline_val {
                return v.clone();
            }
            let v = args.get(*i).cloned().unwrap_or_default();
            *i += 1;
            v
        };
        match flag {
            "--fixed-strings" => opts.fixed_strings = true,
            "--ignore-case" => opts.case_insensitive = true,
            "--word-regexp" => opts.word = true,
            "--count" => opts.mode = SearchMode::CountLines,
            "--count-matches" => opts.mode = SearchMode::CountMatches,
            "--files-with-matches" => opts.mode = SearchMode::FilesWithMatches,
            "--only-matching" => opts.mode = SearchMode::OnlyMatching,
            "--line-number" => opts.line_number = true,
            "--no-line-number" => opts.line_number = false,
            "--hidden" => opts.hidden = true,
            "--no-ignore" => opts.respect_ignore = false,
            "--text" => opts.binary_as_text = true,
            "--binary" => opts.search_binary = true,
            "--mmap" => opts.mmap = true,
            "--no-mmap" => opts.mmap = false,
            "--follow" => opts.follow_symlinks = true,
            "--after-context" => opts.after_context = take(&mut i).parse().unwrap_or(0),
            "--before-context" => opts.before_context = take(&mut i).parse().unwrap_or(0),
            "--context" => {
                let n = take(&mut i).parse().unwrap_or(0);
                opts.before_context = n;
                opts.after_context = n;
            }
            "--glob" => opts.globs.push(take(&mut i)),
            "--type" => opts.types.push(take(&mut i)),
            "--threads" => opts.threads = take(&mut i).parse().unwrap_or(0),
            "--max-depth" => opts.max_depth = take(&mut i).parse().ok(),
            "--regexp" => pattern = Some(take(&mut i)),
            "--sort" | "--sortr" => {
                let _ = take(&mut i);
            }
            "--version" => {
                println!("tgrep (typedcaps) {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" => {
                println!("usage: tgrep [flags] PATTERN [PATH...]  (rg-compatible subset; see search module docs)");
                return;
            }
            _ if flag.starts_with("--") => {
                eprintln!("tgrep: unsupported flag {flag}");
                std::process::exit(2);
            }
            _ => {
                // short flag cluster, e.g. -in, -A2, -uuu, -j4
                let chars: Vec<char> = flag[1..].chars().collect();
                let mut j = 0usize;
                while j < chars.len() {
                    let c = chars[j];
                    j += 1;
                    let rest: String = chars[j..].iter().collect();
                    let mut val = |i: &mut usize| -> String {
                        if !rest.is_empty() {
                            j = chars.len();
                            rest.clone()
                        } else {
                            let v = args.get(*i).cloned().unwrap_or_default();
                            *i += 1;
                            v
                        }
                    };
                    match c {
                        'F' => opts.fixed_strings = true,
                        'i' => opts.case_insensitive = true,
                        'w' => opts.word = true,
                        'c' => opts.mode = SearchMode::CountLines,
                        'l' => opts.mode = SearchMode::FilesWithMatches,
                        'o' => opts.mode = SearchMode::OnlyMatching,
                        'n' => opts.line_number = true,
                        'N' => opts.line_number = false,
                        'a' => opts.binary_as_text = true,
                        'L' => opts.follow_symlinks = true,
                        'u' => unrestricted += 1,
                        'A' => opts.after_context = val(&mut i).parse().unwrap_or(0),
                        'B' => opts.before_context = val(&mut i).parse().unwrap_or(0),
                        'C' => {
                            let n = val(&mut i).parse().unwrap_or(0);
                            opts.before_context = n;
                            opts.after_context = n;
                        }
                        'g' => opts.globs.push(val(&mut i)),
                        't' => opts.types.push(val(&mut i)),
                        'j' => opts.threads = val(&mut i).parse().unwrap_or(0),
                        'e' => pattern = Some(val(&mut i)),
                        'm' => {
                            let _ = val(&mut i);
                        }
                        _ => {
                            eprintln!("tgrep: unsupported flag -{c}");
                            std::process::exit(2);
                        }
                    }
                }
            }
        }
    }
    if unrestricted >= 1 {
        opts.respect_ignore = false;
    }
    if unrestricted >= 2 {
        opts.hidden = true;
    }
    if unrestricted >= 3 {
        opts.search_binary = true;
    }
    let Some(pattern) = pattern else {
        eprintln!("usage: tgrep [flags] PATTERN [PATH...]");
        std::process::exit(2);
    };
    opts.pattern = pattern;
    if paths.is_empty() {
        paths.push(PathBuf::from("."));
    }
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    match search_paths(&paths, &opts) {
        Ok(results) => {
            let mut any = false;
            for r in &results {
                if r.matched {
                    any = true;
                }
                let _ = lock.write_all(&r.output);
            }
            std::process::exit(if any { 0 } else { 1 });
        }
        Err(e) => {
            eprintln!("tgrep: {e}");
            std::process::exit(2);
        }
    }
}
