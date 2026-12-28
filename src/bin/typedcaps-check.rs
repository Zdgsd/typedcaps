//! typedcaps-check — pure-std effect checker closing the macro limit.
//!
//! Scans Rust source for capability use that a function did not declare:
//! direct forbidden paths (`std::fs`, `TcpStream`, `Command::new`,
//! `env::var`, `SystemTime::now`, ...) and transitive use through calls
//! to other scanned functions (required caps propagate to callers).
//!
//! Declared caps come from `needs! { fn f() needs Fs -> T }` and from
//! token parameters (`fn f(fs: Fs)`). Escape hatch, greppable:
//! `// typedcaps: allow Fs` on the line above a function.
//! `provide!` / `Confirm::grant` mint sites warn unless marked
//! `// typedcaps: allow-mint`; `--strict-mint` makes them errors.
//!
//! This is a lexical checker, not rustc: it cannot see through macros
//! that expand to forbidden paths, trait-method dispatch, or FFI.
//! It is a seatbelt for first-party code, not a sandbox. See README
//! for the syn/proc-macro tradeoff analysis.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const CAPS: [&str; 6] = ["Fs", "Clock", "Host", "Net", "Env", "Exec"];

/// Forbidden substrings (whitespace-normalized) per capability.
fn forbidden(cap: &str) -> &'static [&'static str] {
    match cap {
        "Fs" => &[
            "std::fs",
            "fs::read",
            "fs::write",
            "fs::remove",
            "fs::create",
            "fs::rename",
            "fs::copy",
            "fs::metadata",
            "fs::read_dir",
            "fs::canonicalize",
            "fs::hard_link",
            "fs::soft_link",
            "fs::set_permissions",
            "File::open",
            "File::create",
            "File::options",
            "OpenOptions::",
        ],
        "Net" => &[
            "std::net",
            "TcpStream::",
            "TcpListener::",
            "UdpSocket::",
            "ToSocketAddrs",
        ],
        "Exec" => &["std::process", "process::Command", "Command::new"],
        "Env" => &[
            "std::env",
            "env::var",
            "env::args",
            "env::set_var",
            "env::remove_var",
            "env::current_dir",
            "env::temp_dir",
            "var_os(",
        ],
        "Clock" => &["SystemTime::now", "Instant::now", "thread::sleep"],
        "Host" => &["std::process::id", "process::id("],
        _ => &[],
    }
}

#[derive(Debug, Clone)]
struct FnInfo {
    name: String,
    /// Enclosing `mod`/`impl`/`trait` scope segments, outermost first
    /// (e.g. ["printer", "Printer"]). Used to resolve qualified
    /// callees instead of matching bare names globally.
    scope: Vec<String>,
    file: PathBuf,
    line: usize,
    declared: BTreeSet<String>,
    allowed: BTreeSet<String>,
    body: String,     // comment/string-stripped, whitespace kept
    body_line: usize, // line where body starts
}

#[derive(Debug)]
struct Diag {
    file: PathBuf,
    line: usize,
    msg: String,
    error: bool,
}

/// Replace comments and string/char literal contents with spaces,
/// preserving newlines (so line numbers stay true).
fn strip(src: &str) -> String {
    let bytes: Vec<char> = src.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied().unwrap_or('\0');
        if c == '/' && next == '/' {
            while i < bytes.len() && bytes[i] != '\n' {
                out.push(' ');
                i += 1;
            }
        } else if c == '/' && next == '*' {
            let mut depth = 0usize;
            while i < bytes.len() {
                if bytes[i] == '/' && bytes.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else if bytes[i] == '*' && bytes.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(if bytes[i] == '\n' { '\n' } else { ' ' });
                    i += 1;
                }
            }
        } else if c == 'r' && (i == 0 || !is_ident(bytes[i - 1])) && {
            // raw string: r"..." or r#"..."# etc.
            let mut h = i + 1;
            while h < bytes.len() && bytes[h] == '#' {
                h += 1;
            }
            h < bytes.len() && bytes[h] == '"'
        } {
            let mut h = i + 1;
            while h < bytes.len() && bytes[h] == '#' {
                h += 1;
            }
            let hashes = h - (i + 1);
            // copy opener, blank contents until closing quote+hashes
            out.resize(out.len() + (h - i + 1), ' ');
            i = h + 1;
            while i < bytes.len() {
                if bytes[i] == '"' && (0..hashes).all(|k| bytes.get(i + 1 + k) == Some(&'#')) {
                    out.resize(out.len() + hashes + 1, ' ');
                    i += 1 + hashes;
                    break;
                }
                out.push(if bytes[i] == '\n' { '\n' } else { ' ' });
                i += 1;
            }
        } else if c == '\'' && {
            // char literal ('x', '{', '\n', '\u{1f600}') vs lifetime ('a)
            let n1 = bytes.get(i + 1).copied().unwrap_or('\0');
            let n2 = bytes.get(i + 2).copied().unwrap_or('\0');
            n2 == '\'' || (n1 == '\\' && n2 != '\0')
        } {
            // blank the whole char literal so '{' etc. cannot confuse
            // brace matching
            out.push(' ');
            i += 1;
            while i < bytes.len() && bytes[i] != '\'' {
                if bytes[i] == '\\' {
                    out.push(' ');
                    i += 1;
                    if i < bytes.len() && bytes[i] == 'u' {
                        // \u{...}
                        while i < bytes.len() && bytes[i] != '}' {
                            out.push(' ');
                            i += 1;
                        }
                    }
                }
                if i < bytes.len() {
                    out.push(' ');
                    i += 1;
                }
            }
            if i < bytes.len() {
                out.push(' ');
                i += 1;
            }
        } else if c == '"' {
            out.push('"');
            i += 1;
            while i < bytes.len() && bytes[i] != '"' {
                if bytes[i] == '\\' && i + 1 < bytes.len() {
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else {
                    out.push(if bytes[i] == '\n' { '\n' } else { ' ' });
                    i += 1;
                }
            }
            if i < bytes.len() {
                out.push('"');
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out.into_iter().collect()
}

/// Find matching close delimiter starting at `open_idx` (byte index of
/// the opening char in `chars` terms — we work on char vec for safety).
fn match_delim(chars: &[char], open_idx: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &c) in chars.iter().enumerate().skip(open_idx) {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Ranges of `mod name {..}`, `impl Type {..}`, `impl T for Type {..}`
/// and `trait Name {..}` blocks: (start_char, end_char, segment).
fn extract_scopes(chars: &[char]) -> Vec<(usize, usize, String)> {
    let mut scopes = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if !(is_ident(chars[i]) && (i == 0 || !is_ident(chars[i - 1]))) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && is_ident(chars[i]) {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        if word != "mod" && word != "impl" && word != "trait" {
            continue;
        }
        // header until '{' or ';'
        let mut j = i;
        let mut brace = None;
        while j < chars.len() && j < i + 400 {
            if chars[j] == '{' {
                brace = Some(j);
                break;
            }
            if chars[j] == ';' {
                break;
            }
            j += 1;
        }
        let Some(bs) = brace else { continue };
        let header: String = chars[i..bs].iter().collect();
        // segment: mod/trait name is first ident; impl type is the
        // ident after `for` if present, else first ident (skipping
        // generics by taking the last path segment before '<').
        let idents: Vec<String> = header
            .split(|c: char| !is_ident(c))
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .collect();
        let segment = if word == "impl" {
            if let Some(pos) = idents.iter().position(|t| t == "for") {
                idents.get(pos + 1).cloned()
            } else {
                idents
                    .iter()
                    .find(|t| t.chars().next().map(|c| c.is_uppercase()).unwrap_or(false))
                    .cloned()
                    .or_else(|| idents.first().cloned())
            }
        } else {
            idents.first().cloned()
        };
        if let (Some(seg), Some(end)) = (segment, match_delim(chars, bs, '{', '}')) {
            if seg != "where" {
                scopes.push((bs, end, seg));
            }
        }
    }
    scopes
}

/// Extract functions from stripped source. Handles plain fns, methods,
/// and `needs! { fn ... needs Fs, Net fails [E] -> T { ... } }`.
fn extract_fns(file: &Path, original: &str, stripped: &str) -> Vec<FnInfo> {
    let chars: Vec<char> = stripped.chars().collect();
    let scopes = extract_scopes(&chars);
    let orig_lines: Vec<&str> = original.lines().collect();
    let mut fns = Vec::new();
    let mut i = 0usize;
    while i + 2 < chars.len() {
        // word-boundary "fn"
        let is_fn = chars[i] == 'f'
            && chars[i + 1] == 'n'
            && (i == 0 || !is_ident(chars[i - 1]))
            && !is_ident(chars[i + 2]);
        if !is_fn {
            i += 1;
            continue;
        }
        let fn_line = stripped[..char_byte(stripped, i)].matches('\n').count() + 1;
        // name
        let mut j = i + 2;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let name_start = j;
        while j < chars.len() && is_ident(chars[j]) {
            j += 1;
        }
        if j == name_start {
            i += 2;
            continue;
        }
        let name: String = chars[name_start..j].iter().collect();
        // skip generics <...>
        let mut k = j;
        while k < chars.len() && chars[k].is_whitespace() {
            k += 1;
        }
        if k < chars.len() && chars[k] == '<' {
            if let Some(end) = match_delim(&chars, k, '<', '>') {
                k = end + 1;
            }
        }
        while k < chars.len() && chars[k].is_whitespace() {
            k += 1;
        }
        if k >= chars.len() || chars[k] != '(' {
            i = j;
            continue;
        }
        let Some(params_end) = match_delim(&chars, k, '(', ')') else {
            break;
        };
        let params: String = chars[k..=params_end].iter().collect();
        // signature tail until body '{' or ';' (trait decl: no body)
        let mut m = params_end + 1;
        let mut body_start = None;
        while m < chars.len() {
            if chars[m] == '{' {
                body_start = Some(m);
                break;
            }
            if chars[m] == ';' {
                break;
            }
            m += 1;
        }
        let Some(bs) = body_start else {
            i = params_end + 1;
            continue;
        };
        let tail: String = chars[params_end + 1..bs].iter().collect();
        let Some(body_end) = match_delim(&chars, bs, '{', '}') else {
            break;
        };
        let body: String = chars[bs..=body_end].iter().collect();
        let body_line = stripped[..char_byte(stripped, bs)].matches('\n').count() + 1;

        // declared caps: token params + needs list in tail
        let mut declared = BTreeSet::new();
        for cap in CAPS {
            if word_present(&params, cap) {
                declared.insert(cap.to_string());
            }
        }
        if let Some(pos) = tail.find("needs") {
            let rest = &tail[pos + 5..];
            for cap in CAPS {
                if word_present(rest, cap) {
                    declared.insert(cap.to_string());
                }
            }
        }
        // allow comment on preceding lines (original source)
        let mut allowed = BTreeSet::new();
        for back in 1..=3usize {
            if fn_line > back {
                if let Some(line) = orig_lines.get(fn_line - 1 - back) {
                    if let Some(pos) = line.find("typedcaps: allow ") {
                        for cap in CAPS {
                            if word_present(&line[pos..], cap) {
                                allowed.insert(cap.to_string());
                            }
                        }
                    }
                }
            }
        }
        let mut scope: Vec<(usize, String)> = scopes
            .iter()
            .filter(|(a, b, _)| *a < i && i < *b)
            .map(|(a, _, seg)| (*a, seg.clone()))
            .collect();
        scope.sort();
        fns.push(FnInfo {
            name,
            scope: scope.into_iter().map(|(_, seg)| seg).collect(),
            file: file.to_path_buf(),
            line: fn_line,
            declared,
            allowed,
            body,
            body_line,
        });
        i = bs + 1; // descend: nested fns also extracted
    }
    fns
}

fn char_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn word_present(hay: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = hay[start..].find(word) {
        let abs = start + pos;
        let before_ok = abs == 0 || !hay[..abs].chars().last().map(is_ident).unwrap_or(false);
        let after = abs + word.len();
        let after_ok =
            after >= hay.len() || !hay[after..].chars().next().map(is_ident).unwrap_or(false);
        if before_ok && after_ok {
            return true;
        }
        start = abs + word.len();
    }
    false
}

fn normalize(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// `use std::fs as f;` style aliases: alias name -> capability.
/// Catches the classic evasion `use std::fs as f; f::read(..)`.
fn extract_aliases(stripped: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in stripped.lines() {
        let norm = normalize(line);
        let Some(use_pos) = norm.find("use") else {
            continue;
        };
        let rest = &norm[use_pos + 3..];
        let Some(as_pos) = rest.find("as") else {
            continue;
        };
        let path = &rest[..as_pos];
        let alias: String = rest[as_pos + 2..]
            .chars()
            .take_while(|c| is_ident(*c))
            .collect();
        if alias.is_empty() {
            continue;
        }
        for cap in CAPS {
            if forbidden(cap)
                .iter()
                .any(|p| path.contains(p.trim_end_matches("::").trim_end_matches('(')))
            {
                out.push((alias.clone(), cap.to_string()));
            }
        }
    }
    out
}

/// Pattern present with an identifier boundary before it, so
/// `myfs::read` does not match `fs::read` and `xstd::fs` does not
/// match `std::fs`.
fn contains_bounded(norm: &str, pat: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = norm[start..].find(pat) {
        let abs = start + pos;
        if abs == 0 || !is_ident(norm[..abs].chars().last().unwrap_or(' ')) {
            return true;
        }
        start = abs + pat.len();
    }
    false
}

/// Direct forbidden use: cap -> (pattern, line offset within body)
fn direct_use(f: &FnInfo, aliases: &[(String, String)]) -> BTreeMap<String, (String, usize)> {
    let mut found = BTreeMap::new();
    for (off, line) in f.body.lines().enumerate() {
        let norm = normalize(line);
        for cap in CAPS {
            if found.contains_key(cap) {
                continue;
            }
            for pat in forbidden(cap) {
                if contains_bounded(&norm, pat) {
                    found.insert(cap.to_string(), (pat.to_string(), off));
                    break;
                }
            }
            if !found.contains_key(cap) {
                for (alias, acap) in aliases {
                    if acap == cap && contains_bounded(&norm, &format!("{alias}::")) {
                        found.insert(cap.to_string(), (format!("{alias}:: (alias)"), off));
                        break;
                    }
                }
            }
        }
    }
    found
}

/// Names so generic that a bare/method call must never resolve to a
/// same-named function in another scope (the ripgrep audit produced
/// thousands of false transitive findings through `new`/`join`/…).
const GENERIC: [&str; 24] = [
    "new",
    "default",
    "build",
    "join",
    "is_empty",
    "len",
    "clone",
    "from",
    "into",
    "to_string",
    "fmt",
    "drop",
    "next",
    "iter",
    "push",
    "pop",
    "get",
    "insert",
    "remove",
    "clear",
    "contains",
    "read",
    "write",
    "run",
];

/// One call site: qualifier path segments (possibly empty), callee
/// name, and whether it was a method call (`.name(`).
struct CallSite {
    qualifier: Vec<String>,
    name: String,
    method: bool,
}

/// Call sites in a body: `name(`, `a::b::name(`, `x.name(`,
/// `Self::name(`, turbofish `name::<T>(`.
fn call_sites(f: &FnInfo) -> Vec<CallSite> {
    let chars: Vec<char> = f.body.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !(is_ident(chars[i]) && (i == 0 || !is_ident(chars[i - 1]))) {
            i += 1;
            continue;
        }
        // parse a path: ident (:: ident)*
        let mut segments = Vec::new();
        let mut j = i;
        loop {
            let start = j;
            while j < chars.len() && is_ident(chars[j]) {
                j += 1;
            }
            segments.push(chars[start..j].iter().collect::<String>());
            let mut k = j;
            while k < chars.len() && chars[k].is_whitespace() {
                k += 1;
            }
            if k + 2 < chars.len()
                && chars[k] == ':'
                && chars[k + 1] == ':'
                && is_ident(chars[k + 2])
            {
                j = k + 2;
                continue;
            }
            j = k;
            break;
        }
        // called? '(' or turbofish '::<'
        let called = j < chars.len()
            && (chars[j] == '('
                || (j + 2 < chars.len()
                    && chars[j] == ':'
                    && chars[j + 1] == ':'
                    && chars[j + 2] == '<'));
        if called {
            let method = i > 0 && chars[i - 1] == '.';
            let name = segments.pop().unwrap();
            out.push(CallSite {
                qualifier: segments,
                name,
                method,
            });
        }
        i = j.max(i + 1);
    }
    out
}

/// File-path segments usable as module qualifiers, e.g.
/// `crates/printer/src/lib.rs` -> ["crates","printer","src","lib"].
fn file_segments(f: &FnInfo) -> Vec<String> {
    f.file
        .with_extension("")
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(|s| s.replace('-', "_")))
        .collect()
}

/// Resolve call sites to scanned function indices.
///
/// Rules (precision over recall — ambiguous means *no* edge, never a
/// guessed one):
/// - Qualified `a::b::name(`: candidates named `name` whose scope or
///   file path ends with the qualifier segments (`Self` = caller's
///   impl type). Resolve only if exactly one candidate remains.
/// - Bare `name(`: resolve only a unique same-file definition, or a
///   globally unique non-generic definition.
/// - Method `.name(`: resolve only a unique same-file definition
///   with that name in an impl/trait scope, non-generic.
fn callees(f: &FnInfo, all: &[FnInfo]) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for site in call_sites(f) {
        if site.name == f.name && site.qualifier.is_empty() {
            continue; // recursion / same-name shadow
        }
        let named: Vec<usize> = all
            .iter()
            .enumerate()
            .filter(|(_, g)| g.name == site.name)
            .map(|(idx, _)| idx)
            .collect();
        if named.is_empty() {
            continue;
        }
        let resolved: Vec<usize> = if !site.qualifier.is_empty() {
            let mut qual = site.qualifier.clone();
            if qual.first().map(|q| q == "Self").unwrap_or(false) {
                if let Some(ty) = f.scope.last() {
                    qual[0] = ty.clone();
                }
            }
            if qual
                .iter()
                .any(|q| q == "crate" || q == "super" || q == "self")
            {
                qual.retain(|q| q != "crate" && q != "super" && q != "self");
                if qual.is_empty() {
                    // crate::name( — same-crate bare call
                    named
                        .iter()
                        .copied()
                        .filter(|&idx| all[idx].file == f.file)
                        .collect()
                } else {
                    named
                        .iter()
                        .copied()
                        .filter(|&idx| qualifier_matches(&qual, &all[idx]))
                        .collect()
                }
            } else {
                named
                    .iter()
                    .copied()
                    .filter(|&idx| qualifier_matches(&qual, &all[idx]))
                    .collect()
            }
        } else if site.method {
            if GENERIC.contains(&site.name.as_str()) {
                Vec::new()
            } else {
                named
                    .iter()
                    .copied()
                    .filter(|&idx| all[idx].file == f.file && !all[idx].scope.is_empty())
                    .collect()
            }
        } else {
            let same_file: Vec<usize> = named
                .iter()
                .copied()
                .filter(|&idx| all[idx].file == f.file)
                .collect();
            if same_file.len() == 1 {
                same_file
            } else if named.len() == 1 && !GENERIC.contains(&site.name.as_str()) {
                named.clone()
            } else {
                Vec::new()
            }
        };
        if resolved.len() == 1 {
            out.insert(resolved[0]);
        }
    }
    out
}

/// Does `qual` match the tail of the candidate's scope or file path?
fn qualifier_matches(qual: &[String], g: &FnInfo) -> bool {
    let scope_tail =
        g.scope.len() >= qual.len() && g.scope[g.scope.len() - qual.len()..] == qual[..];
    if scope_tail {
        return true;
    }
    let segs = file_segments(g);
    // qualifier may name the module file, e.g. `printer::print(` for
    // crates/printer/src/lib.rs, or `walk::visit(` for src/walk.rs.
    segs.windows(qual.len()).any(|w| w == qual)
        || qual
            .last()
            .map(|last| segs.iter().any(|s| s == last))
            .unwrap_or(false)
            && qual.len() == 1
}

fn collect_rs(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for p in paths {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if name == "target" || name.starts_with('.') {
                    continue;
                }
                collect_rs(&p, out);
            }
        }
    } else if path.extension().map(|e| e == "rs").unwrap_or(false) {
        out.push(path.to_path_buf());
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let strict_mint = args.iter().any(|a| a == "--strict-mint");
    let paths: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .collect();
    if paths.is_empty() {
        eprintln!("usage: typedcaps-check [--strict-mint] <file-or-dir>...");
        return ExitCode::from(2);
    }
    let mut files = Vec::new();
    for p in &paths {
        collect_rs(p, &mut files);
    }
    if files.is_empty() {
        eprintln!("typedcaps-check: no .rs files found");
        return ExitCode::from(2);
    }

    let mut all_fns: Vec<FnInfo> = Vec::new();
    let mut aliases_by_file: HashMap<PathBuf, Vec<(String, String)>> = HashMap::new();
    let mut diags: Vec<Diag> = Vec::new();
    for file in &files {
        let Ok(src) = std::fs::read_to_string(file) else {
            eprintln!("typedcaps-check: cannot read {}", file.display());
            return ExitCode::from(2);
        };
        // mint sites (original lines, comments intact)
        for (idx, line) in src.lines().enumerate() {
            let mint = (line.contains("provide!(") && !line.contains("$crate::provide!"))
                || line.contains("Confirm::grant");
            if mint && !line.contains("typedcaps: allow-mint") {
                diags.push(Diag {
                    file: file.clone(),
                    line: idx + 1,
                    msg: "capability mint site (provide!/Confirm::grant) — \
                          mark `// typedcaps: allow-mint` if this is approval code"
                        .to_string(),
                    error: strict_mint,
                });
            }
        }
        let stripped = strip(&src);
        aliases_by_file.insert(file.clone(), extract_aliases(&stripped));
        all_fns.extend(extract_fns(file, &src, &stripped));
    }

    // required caps per function index: declared ∪ direct ∪
    // callees' required (fixpoint over resolved edges only)
    let mut required: Vec<BTreeSet<String>> = vec![BTreeSet::new(); all_fns.len()];
    for (idx, f) in all_fns.iter().enumerate() {
        let entry = &mut required[idx];
        entry.extend(f.declared.iter().cloned());
        entry.extend(
            direct_use(
                f,
                aliases_by_file.get(&f.file).map(|v| &v[..]).unwrap_or(&[]),
            )
            .into_keys(),
        );
    }
    let edges: Vec<BTreeSet<usize>> = all_fns.iter().map(|f| callees(f, &all_fns)).collect();
    loop {
        let mut changed = false;
        for idx in 0..all_fns.len() {
            let mut add = BTreeSet::new();
            for &callee in &edges[idx] {
                add.extend(required[callee].iter().cloned());
            }
            let before = required[idx].len();
            required[idx].extend(add);
            if required[idx].len() != before {
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for (idx, f) in all_fns.iter().enumerate() {
        let direct = direct_use(
            f,
            aliases_by_file.get(&f.file).map(|v| &v[..]).unwrap_or(&[]),
        );
        let req = required[idx].clone();
        for cap in &req {
            // Host functions that mint the cap via provide! in-scope
            // are the grant point, not a violation.
            let mints = f.body.contains(&format!(": {cap} =>"))
                || f.body.contains(&format!(":{cap}=>"))
                || f.body.contains(&format!(": {cap},"));
            if f.declared.contains(cap) || f.allowed.contains(cap) || mints {
                continue;
            }
            if let Some((pat, off)) = direct.get(cap) {
                diags.push(Diag {
                    file: f.file.clone(),
                    line: f.body_line + off,
                    msg: format!(
                        "fn `{}` uses {cap} (`{pat}`) but does not declare `needs {cap}`",
                        f.name
                    ),
                    error: true,
                });
            } else {
                // transitive: name a callee that requires it
                let via = edges[idx]
                    .iter()
                    .find(|&&c| required[c].contains(cap))
                    .map(|&c| {
                        let g = &all_fns[c];
                        if g.scope.is_empty() {
                            g.name.clone()
                        } else {
                            format!("{}::{}", g.scope.join("::"), g.name)
                        }
                    })
                    .unwrap_or_else(|| "?".to_string());
                diags.push(Diag {
                    file: f.file.clone(),
                    line: f.line,
                    msg: format!(
                        "fn `{}` transitively needs {cap} via `{via}` but does not declare `needs {cap}`",
                        f.name
                    ),
                    error: true,
                });
            }
        }
    }

    diags.sort_by_key(|a| (a.file.clone(), a.line));
    let mut errors = 0;
    for d in &diags {
        let level = if d.error { "error" } else { "warning" };
        if d.error {
            errors += 1;
        }
        println!("{}:{}: {level}: {}", d.file.display(), d.line, d.msg);
    }
    println!(
        "typedcaps-check: {} files, {} functions, {} errors, {} warnings",
        files.len(),
        all_fns.len(),
        errors,
        diags.len() - errors
    );
    if errors > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
