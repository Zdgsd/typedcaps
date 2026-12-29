//! rg-parity fast search: recursive parallel walk, gitignore/hidden/
//! binary handling, literal + own regex engine, context, count /
//! files-with-matches / only-matching, types/globs, mmap.
//!
//! Zero dependencies. Regex is a Thompson NFA (Pike VM): linear
//! time, no catastrophic backtracking. Supported: literals, `.`,
//! classes `[]`/`[^]`/ranges/POSIX `[:alpha:]`, `\d\w\s\D\W\S`,
//! `\b\B`, `^$` (line anchors), `* + ? {m,n}` (lazy forms accepted),
//! groups `(...)`, non-capturing `(?:...)`, alternation `|`, escapes.
//! Not supported (documented gaps vs ripgrep): lookaround,
//! backreferences, Unicode classes/case folding (ASCII folding only),
//! multiline matches, encodings/transcoding, PCRE2 features.
//!
//! ```
//! use typedcaps::search::{search_bytes, SearchMode, SearchOptions};
//! let mut o = SearchOptions::new("ERROR");
//! o.mode = SearchMode::CountMatches;
//! let r = search_bytes(b"ERROR x\nerror y\nERROR z\n", &o);
//! assert_eq!(r.matches, 2);
//! ```

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use crate::fast::{memchr, memchr2};

fn path_bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::borrow::Cow::Borrowed(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::borrow::Cow::Owned(path.to_string_lossy().into_owned().into_bytes())
    }
}

// ---------- byte classes ----------
type Class = [u64; 4];
fn class_empty() -> Class {
    [0; 4]
}
fn class_add(c: &mut Class, b: u8) {
    c[(b >> 6) as usize] |= 1u64 << (b & 63);
}
fn class_add_range(c: &mut Class, a: u8, b: u8) {
    for x in a..=b {
        class_add(c, x);
    }
}
fn class_has(c: &Class, b: u8) -> bool {
    c[(b >> 6) as usize] >> (b & 63) & 1 == 1
}
fn class_negate(c: &mut Class) {
    for w in c.iter_mut() {
        *w = !*w;
    }
}
fn class_union(a: &mut Class, b: &Class) {
    for i in 0..4 {
        a[i] |= b[i];
    }
}
fn class_fold_case(c: &mut Class) {
    for b in 0..=255u8 {
        if class_has(c, b) {
            if b.is_ascii_lowercase() {
                class_add(c, b.to_ascii_uppercase());
            } else if b.is_ascii_uppercase() {
                class_add(c, b.to_ascii_lowercase());
            }
        }
    }
}
fn class_digit() -> Class {
    let mut c = class_empty();
    class_add_range(&mut c, b'0', b'9');
    c
}
fn class_word() -> Class {
    let mut c = class_digit();
    class_add_range(&mut c, b'a', b'z');
    class_add_range(&mut c, b'A', b'Z');
    class_add(&mut c, b'_');
    c
}
fn class_space() -> Class {
    let mut c = class_empty();
    for b in [b' ', b'\t', b'\n', b'\r', 0x0b, 0x0c] {
        class_add(&mut c, b);
    }
    c
}
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// ---------- regex AST ----------
#[derive(Clone, Debug)]
enum Ast {
    Empty,
    Byte(u8),
    Class(Class),
    Any, // any byte except \n
    Concat(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat(Box<Ast>, u32, Option<u32>, bool), // min, max, greedy
    Assert(u8),                               // ^ $ b B
}

struct Parser<'a> {
    pat: &'a [u8],
    pos: usize,
    ci: bool,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.pat.get(self.pos).copied()
    }
    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }
    fn parse_alt(&mut self) -> Result<Ast, String> {
        let mut arms = vec![self.parse_concat()?];
        while self.peek() == Some(b'|') {
            self.pos += 1;
            arms.push(self.parse_concat()?);
        }
        if arms.len() == 1 {
            Ok(arms.pop().unwrap())
        } else {
            Ok(Ast::Alt(arms))
        }
    }
    fn parse_concat(&mut self) -> Result<Ast, String> {
        let mut items = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            let atom = self.parse_atom()?;
            items.push(self.parse_quant(atom)?);
        }
        match items.len() {
            0 => Ok(Ast::Empty),
            1 => Ok(items.pop().unwrap()),
            _ => Ok(Ast::Concat(items)),
        }
    }
    fn parse_quant(&mut self, atom: Ast) -> Result<Ast, String> {
        let (min, max) = match self.peek() {
            Some(b'*') => {
                self.pos += 1;
                (0, None)
            }
            Some(b'+') => {
                self.pos += 1;
                (1, None)
            }
            Some(b'?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some(b'{') => {
                // {m} {m,} {m,n}; malformed => literal '{' handled by caller path
                let save = self.pos;
                self.pos += 1;
                let m = self.parse_num();
                let r = match (m, self.peek()) {
                    (Some(m), Some(b'}')) => {
                        self.pos += 1;
                        Some((m, Some(m)))
                    }
                    (Some(m), Some(b',')) => {
                        self.pos += 1;
                        let n = self.parse_num();
                        if self.peek() == Some(b'}') {
                            self.pos += 1;
                            Some((m, n))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match r {
                    Some((m, n)) => {
                        if m > 1000 || n.map(|n| n > 1000 || n < m).unwrap_or(false) {
                            return Err("repetition count too large/invalid".into());
                        }
                        (m, n)
                    }
                    None => {
                        self.pos = save;
                        return Ok(atom);
                    }
                }
            }
            _ => return Ok(atom),
        };
        let greedy = if self.peek() == Some(b'?') {
            self.pos += 1;
            false
        } else {
            true
        };
        if matches!(atom, Ast::Assert(_)) {
            return Err("quantifier on assertion".into());
        }
        Ok(Ast::Repeat(Box::new(atom), min, max, greedy))
    }
    fn parse_num(&mut self) -> Option<u32> {
        let mut v: Option<u32> = None;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                v = Some(v.unwrap_or(0).saturating_mul(10) + (b - b'0') as u32);
                self.pos += 1;
            } else {
                break;
            }
        }
        v
    }
    fn parse_atom(&mut self) -> Result<Ast, String> {
        match self.next() {
            None => Err("unexpected end of pattern".into()),
            Some(b'(') => {
                if self.peek() == Some(b'?') {
                    self.pos += 1;
                    match self.next() {
                        Some(b':') => {}
                        Some(b'i') => {
                            // (?i) / (?i:...) scoped-ish: apply globally (documented)
                            if self.peek() == Some(b')') {
                                self.pos += 1;
                                self.ci = true;
                                return Ok(Ast::Empty);
                            }
                            if self.peek() == Some(b':') {
                                self.pos += 1;
                                let old = self.ci;
                                self.ci = true;
                                let inner = self.parse_alt()?;
                                self.ci = old;
                                if self.next() != Some(b')') {
                                    return Err("missing )".into());
                                }
                                return Ok(inner);
                            }
                            return Err("unsupported (?i form".into());
                        }
                        _ => return Err("unsupported group (?...) (no lookaround)".into()),
                    }
                }
                let inner = self.parse_alt()?;
                if self.next() != Some(b')') {
                    return Err("missing )".into());
                }
                Ok(inner)
            }
            Some(b'[') => self.parse_class(),
            Some(b'.') => Ok(Ast::Any),
            Some(b'^') => Ok(Ast::Assert(b'^')),
            Some(b'$') => Ok(Ast::Assert(b'$')),
            Some(b'\\') => self.parse_escape(false),
            Some(b) => Ok(self.byte_ast(b)),
        }
    }
    fn byte_ast(&self, b: u8) -> Ast {
        if self.ci && b.is_ascii_alphabetic() {
            let mut c = class_empty();
            class_add(&mut c, b.to_ascii_lowercase());
            class_add(&mut c, b.to_ascii_uppercase());
            Ast::Class(c)
        } else {
            Ast::Byte(b)
        }
    }
    fn parse_escape(&mut self, in_class: bool) -> Result<Ast, String> {
        match self.next() {
            None => Err("trailing \\".into()),
            Some(b'd') => Ok(Ast::Class(class_digit())),
            Some(b'w') => Ok(Ast::Class(class_word())),
            Some(b's') => Ok(Ast::Class(class_space())),
            Some(b'D') => {
                let mut c = class_digit();
                class_negate(&mut c);
                Ok(Ast::Class(c))
            }
            Some(b'W') => {
                let mut c = class_word();
                class_negate(&mut c);
                Ok(Ast::Class(c))
            }
            Some(b'S') => {
                let mut c = class_space();
                class_negate(&mut c);
                Ok(Ast::Class(c))
            }
            Some(b'b') if !in_class => Ok(Ast::Assert(b'b')),
            Some(b'B') if !in_class => Ok(Ast::Assert(b'B')),
            Some(b'n') => Ok(Ast::Byte(b'\n')),
            Some(b'r') => Ok(Ast::Byte(b'\r')),
            Some(b't') => Ok(Ast::Byte(b'\t')),
            Some(b'0') => Ok(Ast::Byte(0)),
            Some(b'x') => {
                let h = |p: &mut Self| -> Result<u8, String> {
                    let c = p.next().ok_or("bad \\x")?;
                    (c as char)
                        .to_digit(16)
                        .map(|v| v as u8)
                        .ok_or_else(|| "bad \\x".to_string())
                };
                Ok(Ast::Byte(h(self)? * 16 + h(self)?))
            }
            Some(b) if b.is_ascii_alphanumeric() => {
                Err(format!("unsupported escape \\{}", b as char))
            }
            Some(b) => Ok(self.byte_ast(b)),
        }
    }
    fn parse_class(&mut self) -> Result<Ast, String> {
        let mut c = class_empty();
        let neg = if self.peek() == Some(b'^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut first = true;
        loop {
            let b = self.next().ok_or("unterminated [")?;
            if b == b']' && !first {
                break;
            }
            first = false;
            // POSIX [:alpha:]
            if b == b'[' && self.peek() == Some(b':') {
                self.pos += 1;
                let start = self.pos;
                while self.peek().map(|x| x != b':').unwrap_or(false) {
                    self.pos += 1;
                }
                let name = &self.pat[start..self.pos];
                if self.next() != Some(b':') || self.next() != Some(b']') {
                    return Err("bad POSIX class".into());
                }
                let mut pc = class_empty();
                match name {
                    b"alpha" => {
                        class_add_range(&mut pc, b'a', b'z');
                        class_add_range(&mut pc, b'A', b'Z');
                    }
                    b"digit" => pc = class_digit(),
                    b"alnum" => {
                        pc = class_word();
                        // remove '_'
                        pc[(b'_' >> 6) as usize] &= !(1u64 << (b'_' & 63));
                    }
                    b"space" => pc = class_space(),
                    b"upper" => class_add_range(&mut pc, b'A', b'Z'),
                    b"lower" => class_add_range(&mut pc, b'a', b'z'),
                    b"punct" => {
                        for x in 0..=255u8 {
                            if x.is_ascii_punctuation() {
                                class_add(&mut pc, x);
                            }
                        }
                    }
                    b"xdigit" => {
                        class_add_range(&mut pc, b'0', b'9');
                        class_add_range(&mut pc, b'a', b'f');
                        class_add_range(&mut pc, b'A', b'F');
                    }
                    _ => return Err("unknown POSIX class".into()),
                }
                class_union(&mut c, &pc);
                continue;
            }
            let lo: u8 = if b == b'\\' {
                match self.parse_escape(true)? {
                    Ast::Byte(x) => x,
                    Ast::Class(cc) => {
                        class_union(&mut c, &cc);
                        continue;
                    }
                    _ => return Err("bad class escape".into()),
                }
            } else {
                b
            };
            if self.peek() == Some(b'-')
                && self
                    .pat
                    .get(self.pos + 1)
                    .map(|&x| x != b']')
                    .unwrap_or(false)
            {
                self.pos += 1; // '-'
                let hb = self.next().unwrap();
                let hi = if hb == b'\\' {
                    match self.parse_escape(true)? {
                        Ast::Byte(x) => x,
                        _ => return Err("bad class range".into()),
                    }
                } else {
                    hb
                };
                if hi < lo {
                    return Err("class range reversed".into());
                }
                class_add_range(&mut c, lo, hi);
            } else {
                class_add(&mut c, lo);
            }
        }
        if self.ci {
            class_fold_case(&mut c);
        }
        if neg {
            class_negate(&mut c);
            // rg: [^x] still matches \n only in multiline; line mode: exclude \n
            let nl = b'\n';
            c[(nl >> 6) as usize] &= !(1u64 << (nl & 63));
        }
        Ok(Ast::Class(c))
    }
}

// ---------- NFA ----------
#[derive(Clone)]
enum Inst {
    Class(Class),
    Any,
    Split(usize, usize),
    Jmp(usize),
    Assert(u8),
    Match,
}

fn emit(ast: &Ast, prog: &mut Vec<Inst>) {
    match ast {
        Ast::Empty => {}
        Ast::Byte(b) => {
            let mut c = class_empty();
            class_add(&mut c, *b);
            prog.push(Inst::Class(c));
        }
        Ast::Class(c) => prog.push(Inst::Class(*c)),
        Ast::Any => prog.push(Inst::Any),
        Ast::Assert(a) => prog.push(Inst::Assert(*a)),
        Ast::Concat(items) => {
            for it in items {
                emit(it, prog);
            }
        }
        Ast::Alt(arms) => {
            // chain: Split(body_i, next_arm) body_i Jmp(end) ...
            let mut jmp_fixups = Vec::new();
            for (i, arm) in arms.iter().enumerate() {
                if i + 1 < arms.len() {
                    let split_at = prog.len();
                    prog.push(Inst::Split(split_at + 1, usize::MAX));
                    emit(arm, prog);
                    jmp_fixups.push(prog.len());
                    prog.push(Inst::Jmp(usize::MAX));
                    let next_arm = prog.len();
                    if let Inst::Split(_, ref mut b) = prog[split_at] {
                        *b = next_arm;
                    }
                } else {
                    emit(arm, prog);
                }
            }
            let end = prog.len();
            for j in jmp_fixups {
                if let Inst::Jmp(ref mut t) = prog[j] {
                    *t = end;
                }
            }
        }
        Ast::Repeat(inner, min, max, greedy) => {
            for _ in 0..*min {
                emit(inner, prog);
            }
            match max {
                None => {
                    // star over inner (after min copies): L: Split(body,end) body Jmp L
                    let split_at = prog.len();
                    prog.push(Inst::Split(0, 0));
                    let body = prog.len();
                    emit(inner, prog);
                    prog.push(Inst::Jmp(split_at));
                    let end = prog.len();
                    prog[split_at] = if *greedy {
                        Inst::Split(body, end)
                    } else {
                        Inst::Split(end, body)
                    };
                }
                Some(m) => {
                    // (m-min) optional copies, nested: Split(body,end) body Split...
                    let mut splits = Vec::new();
                    for _ in *min..*m {
                        splits.push(prog.len());
                        prog.push(Inst::Split(0, 0));
                        emit(inner, prog);
                    }
                    let end = prog.len();
                    for s in splits {
                        prog[s] = if *greedy {
                            Inst::Split(s + 1, end)
                        } else {
                            Inst::Split(end, s + 1)
                        };
                    }
                }
            }
        }
    }
}

/// Longest literal byte string that must occur in any match, plus
/// alternation literal set fallback. Used as a prefilter only.
fn required_literal(ast: &Ast) -> Option<Vec<u8>> {
    match ast {
        Ast::Byte(b) => Some(vec![*b]),
        Ast::Concat(items) => {
            let mut best: Vec<u8> = Vec::new();
            let mut cur: Vec<u8> = Vec::new();
            for it in items {
                match it {
                    Ast::Byte(b) => cur.push(*b),
                    Ast::Repeat(inner, min, _, _) if *min >= 1 => {
                        if let Ast::Byte(b) = **inner {
                            cur.push(b);
                            if cur.len() > best.len() {
                                best = cur.clone();
                            }
                            cur.clear();
                            continue;
                        }
                        if cur.len() > best.len() {
                            best = cur.clone();
                        }
                        cur.clear();
                        if let Some(l) = required_literal(it) {
                            if l.len() > best.len() {
                                best = l;
                            }
                        }
                    }
                    Ast::Assert(_) => {}
                    _ => {
                        if cur.len() > best.len() {
                            best = cur.clone();
                        }
                        cur.clear();
                        if let Some(l) = required_literal(it) {
                            if l.len() > best.len() {
                                best = l;
                            }
                        }
                    }
                }
            }
            if cur.len() > best.len() {
                best = cur;
            }
            if best.is_empty() {
                None
            } else {
                Some(best)
            }
        }
        Ast::Alt(arms) => {
            // common required literal across all arms only
            let mut lits: Vec<Vec<u8>> = Vec::new();
            for a in arms {
                lits.push(required_literal(a)?);
            }
            // longest substring common to all (small inputs)
            let first = &lits[0];
            let mut best: Vec<u8> = Vec::new();
            for s in 0..first.len() {
                for e in s + 1..=first.len() {
                    let sub = &first[s..e];
                    if sub.len() > best.len()
                        && lits[1..]
                            .iter()
                            .all(|l| l.windows(sub.len()).any(|w| w == sub))
                    {
                        best = sub.to_vec();
                    }
                }
            }
            if best.is_empty() {
                None
            } else {
                Some(best)
            }
        }
        Ast::Repeat(inner, min, _, _) if *min >= 1 => required_literal(inner),
        _ => None,
    }
}

/// If the whole pattern is an alternation/concat of pure literals,
/// return the literal alternatives (for Teddy-style multi-literal scan).
fn literal_alternatives(ast: &Ast) -> Option<Vec<Vec<u8>>> {
    match ast {
        Ast::Alt(arms) => {
            let mut out = Vec::new();
            for a in arms {
                out.extend(literal_alternatives(a)?);
            }
            Some(out)
        }
        Ast::Byte(b) => Some(vec![vec![*b]]),
        Ast::Concat(items) => {
            let mut s = Vec::new();
            for it in items {
                match it {
                    Ast::Byte(b) => s.push(*b),
                    Ast::Assert(_) => return None,
                    _ => return None,
                }
            }
            Some(vec![s])
        }
        _ => None,
    }
}

/// Own regex engine (Thompson NFA / Pike VM, linear time).
pub struct Regex {
    prog: Vec<Inst>,
    pub required: Option<Vec<u8>>,
    pub alternatives: Option<Vec<Vec<u8>>>,
    first_set: Option<Class>, // bytes that can start a match; None = any/empty
    prefix: Option<Vec<u8>>,  // literal prefix every match starts with
    anchored_start: bool,     // pattern starts with ^
    line_contains: Option<Vec<u8>>, // ^.*LIT.*$ => whole lines containing LIT
    dfa_ok: bool,             // no alternation/lazy: longest == leftmost-first
    byte_class: [u8; 256],
    class_rep: Vec<u8>,
}

fn ast_flags(ast: &Ast, alt: &mut bool, lazy: &mut bool) {
    match ast {
        Ast::Alt(arms) => {
            *alt = true;
            for a in arms {
                ast_flags(a, alt, lazy);
            }
        }
        Ast::Concat(items) => {
            for it in items {
                ast_flags(it, alt, lazy);
            }
        }
        Ast::Repeat(inner, _, _, greedy) => {
            if !greedy {
                *lazy = true;
            }
            ast_flags(inner, alt, lazy);
        }
        _ => {}
    }
}

fn literal_prefix(ast: &Ast) -> Vec<u8> {
    match ast {
        Ast::Byte(b) => vec![*b],
        Ast::Concat(items) => {
            let mut out = Vec::new();
            for it in items {
                match it {
                    Ast::Byte(b) => out.push(*b),
                    Ast::Assert(_) => {}
                    Ast::Repeat(inner, min, _, _) if *min >= 1 => {
                        if let Ast::Byte(b) = **inner {
                            out.push(b);
                        }
                        break;
                    }
                    _ => break,
                }
            }
            out
        }
        Ast::Repeat(inner, min, _, _) if *min >= 1 => literal_prefix(inner),
        _ => Vec::new(),
    }
}

impl Regex {
    pub fn new(pattern: &str, case_insensitive: bool) -> Result<Regex, String> {
        let mut p = Parser {
            pat: pattern.as_bytes(),
            pos: 0,
            ci: case_insensitive,
        };
        let ast = p.parse_alt()?;
        if p.pos != pattern.len() {
            return Err(format!(
                "unexpected {:?} in pattern",
                pattern[p.pos..].chars().next()
            ));
        }
        let required = if case_insensitive {
            None
        } else {
            required_literal(&ast).filter(|l| !l.is_empty())
        };
        let alternatives = if case_insensitive {
            None
        } else {
            literal_alternatives(&ast).filter(|a| a.iter().all(|l| !l.is_empty()))
        };
        let mut prog = Vec::new();
        emit(&ast, &mut prog);
        prog.push(Inst::Match);
        // first-set via epsilon closure from pc 0
        let mut first = class_empty();
        let mut any = false;
        let mut stack = vec![0usize];
        let mut seen = vec![false; prog.len()];
        while let Some(pc) = stack.pop() {
            if seen[pc] {
                continue;
            }
            seen[pc] = true;
            match &prog[pc] {
                Inst::Class(c) => class_union(&mut first, c),
                Inst::Any => any = true,
                Inst::Split(a, b) => {
                    stack.push(*a);
                    stack.push(*b);
                }
                Inst::Jmp(t) => stack.push(*t),
                Inst::Assert(_) => stack.push(pc + 1),
                Inst::Match => any = true, // can match empty
            }
        }
        let (mut has_alt, mut has_lazy) = (false, false);
        ast_flags(&ast, &mut has_alt, &mut has_lazy);
        let prefix_bytes = literal_prefix(&ast);
        let anchored_start = matches!(&ast, Ast::Concat(items) if matches!(items.first(), Some(Ast::Assert(b'^'))))
            || matches!(&ast, Ast::Assert(b'^'));
        // byte equivalence classes from prog classes
        let mut distinct: Vec<Class> = Vec::new();
        for inst in &prog {
            match inst {
                Inst::Class(c) => {
                    if !distinct.contains(c) {
                        distinct.push(*c);
                    }
                }
                Inst::Any => {
                    let mut c = class_empty();
                    class_negate(&mut c);
                    let nl = b'\n';
                    c[(nl >> 6) as usize] &= !(1u64 << (nl & 63));
                    if !distinct.contains(&c) {
                        distinct.push(c);
                    }
                }
                _ => {}
            }
        }
        let dfa_ok = !has_alt && !has_lazy && distinct.len() <= 60;
        let mut byte_class = [0u8; 256];
        let mut class_rep: Vec<u8> = Vec::new();
        {
            let mut sig_ids: std::collections::HashMap<u64, u8> = std::collections::HashMap::new();
            for b in 0..=255u8 {
                let mut sig = 0u64;
                for (i, c) in distinct.iter().enumerate() {
                    if class_has(c, b) {
                        sig |= 1u64 << i;
                    }
                }
                let id = *sig_ids.entry(sig).or_insert_with(|| {
                    class_rep.push(b);
                    (class_rep.len() - 1) as u8
                });
                byte_class[b as usize] = id;
            }
        }
        let line_contains = {
            let items = match &ast {
                Ast::Concat(items) => Some(items),
                _ => None,
            };
            items.and_then(|items| {
                if items.len() >= 5
                    && matches!(items.first(), Some(Ast::Assert(b'^')))
                    && matches!(items.last(), Some(Ast::Assert(b'$')))
                    && matches!(&items[1], Ast::Repeat(inner, 0, None, true) if matches!(**inner, Ast::Any))
                    && matches!(&items[items.len() - 2], Ast::Repeat(inner, 0, None, true) if matches!(**inner, Ast::Any))
                    && items[2..items.len() - 2].iter().all(|i| matches!(i, Ast::Byte(_)))
                {
                    Some(items[2..items.len() - 2].iter().map(|i| match i {
                        Ast::Byte(b) => *b,
                        _ => unreachable!(),
                    }).collect::<Vec<u8>>())
                } else {
                    None
                }
            })
        };
        Ok(Regex {
            prog,
            required,
            alternatives,
            first_set: if any { None } else { Some(first) },
            prefix: if prefix_bytes.is_empty() || case_insensitive {
                None
            } else {
                Some(prefix_bytes)
            },
            anchored_start,
            line_contains: if case_insensitive {
                None
            } else {
                line_contains
            },
            dfa_ok,
            byte_class,
            class_rep,
        })
    }

    fn assert_ok(&self, kind: u8, data: &[u8], pos: usize) -> bool {
        match kind {
            b'^' => pos == 0 || data[pos - 1] == b'\n',
            b'$' => pos == data.len() || data[pos] == b'\n',
            b'b' | b'B' => {
                let l = pos > 0 && is_word_byte(data[pos - 1]);
                let r = pos < data.len() && is_word_byte(data[pos]);
                (l != r) == (kind == b'b')
            }
            _ => true,
        }
    }

    /// Leftmost-first match at/after `from`. Pike VM: thread list in
    /// priority order; a Match thread cuts lower-priority threads.
    pub fn find_from(&self, data: &[u8], from: usize) -> Option<(usize, usize)> {
        // thread = (pc, match_start)
        let mut clist: Vec<(usize, usize)> = Vec::new();
        let mut nlist: Vec<(usize, usize)> = Vec::new();
        let mut seen = vec![0u32; self.prog.len()];
        let mut gen = 1u32;
        let mut matched: Option<(usize, usize)> = None;
        let mut pos = from;
        loop {
            // inject start thread (lowest priority) if no match yet
            // and byte can start a match (or at end for empty/$).
            if matched.is_none() {
                let can_start = match &self.first_set {
                    None => true,
                    Some(fs) => pos < data.len() && class_has(fs, data[pos]),
                };
                if can_start || pos == data.len() {
                    self.add_thread(&mut clist, &mut seen, gen, 0, pos, data, pos);
                }
            }
            if clist.is_empty() {
                if matched.is_some() || pos >= data.len() {
                    break;
                }
                // skip ahead to next possible start byte
                pos = match &self.first_set {
                    Some(fs) => {
                        let mut p = pos + 1;
                        while p < data.len() && !class_has(fs, data[p]) {
                            p += 1;
                        }
                        p
                    }
                    None => pos + 1,
                };
                gen += 1;
                continue;
            }
            // check match in priority order
            let mut cut = false;
            for &(pc, start) in &clist {
                if matches!(self.prog[pc], Inst::Match) {
                    matched = Some((start, pos));
                    cut = true;
                    break;
                }
            }
            if pos >= data.len() {
                break;
            }
            let byte = data[pos];
            nlist.clear();
            gen += 1;
            for &(pc, start) in &clist {
                if cut && matches!(self.prog[pc], Inst::Match) {
                    break; // lower priority than match: dead
                }
                match &self.prog[pc] {
                    Inst::Class(c) => {
                        if class_has(c, byte) {
                            self.add_thread(
                                &mut nlist,
                                &mut seen,
                                gen,
                                pc + 1,
                                start,
                                data,
                                pos + 1,
                            );
                        }
                    }
                    Inst::Any if byte != b'\n' => {
                        self.add_thread(&mut nlist, &mut seen, gen, pc + 1, start, data, pos + 1);
                    }
                    _ => {}
                }
                if cut {
                    // threads above the match keep going; once we pass
                    // the match thread itself we stop (handled above)
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
            pos += 1;
            if clist.is_empty() && matched.is_some() {
                break;
            }
        }
        matched
    }

    #[allow(clippy::too_many_arguments)]
    fn add_thread(
        &self,
        list: &mut Vec<(usize, usize)>,
        seen: &mut [u32],
        gen: u32,
        pc: usize,
        start: usize,
        data: &[u8],
        pos: usize,
    ) {
        if seen[pc] == gen {
            return;
        }
        seen[pc] = gen;
        match &self.prog[pc] {
            Inst::Split(a, b) => {
                self.add_thread(list, seen, gen, *a, start, data, pos);
                self.add_thread(list, seen, gen, *b, start, data, pos);
            }
            Inst::Jmp(t) => self.add_thread(list, seen, gen, *t, start, data, pos),
            Inst::Assert(kind) => {
                if self.assert_ok(*kind, data, pos) {
                    self.add_thread(list, seen, gen, pc + 1, start, data, pos);
                }
            }
            _ => list.push((pc, start)),
        }
    }

    pub fn find_iter(&self, data: &[u8]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos <= data.len() {
            match self.find_from(data, pos) {
                Some((s, e)) => {
                    out.push((s, e));
                    pos = if e > s { e } else { e + 1 };
                }
                None => break,
            }
        }
        out
    }
    pub fn is_match(&self, data: &[u8]) -> bool {
        self.find_from(data, 0).is_some()
    }
}

/// Lazy DFA over the NFA (subset construction, cached transitions).
/// Only for patterns without alternation/lazy quantifiers, where
/// longest match == leftmost-first (greedy) match. Assertions
/// (^ $ \b \B) are context bits in the transition key.
struct DfaCache<'r> {
    re: &'r Regex,
    states: Vec<Vec<usize>>,
    state_ids: std::collections::HashMap<Vec<usize>, u32>,
    // flat table: state * stride + class*16 + ctx -> encoded
    // 0 = unknown, else ((next+1) << 1) | is_match; next==u32::MAX = dead
    table: Vec<u64>,
    stride: usize,
}

impl<'r> DfaCache<'r> {
    fn new(re: &'r Regex) -> Self {
        let stride = re.class_rep.len() * 16;
        let mut c = DfaCache {
            re,
            states: Vec::new(),
            state_ids: std::collections::HashMap::new(),
            table: Vec::new(),
            stride,
        };
        c.intern(vec![0]);
        c
    }
    fn intern(&mut self, pcs: Vec<usize>) -> u32 {
        if let Some(&id) = self.state_ids.get(&pcs) {
            return id;
        }
        let id = self.states.len() as u32;
        self.state_ids.insert(pcs.clone(), id);
        self.states.push(pcs);
        self.table.resize(self.states.len() * self.stride, 0);
        id
    }
    fn closure(&self, raw: &[usize], ctx: u8) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        let mut seen = vec![false; self.re.prog.len()];
        let mut stack: Vec<usize> = raw.to_vec();
        while let Some(pc) = stack.pop() {
            if seen[pc] {
                continue;
            }
            seen[pc] = true;
            match &self.re.prog[pc] {
                Inst::Split(a, b) => {
                    stack.push(*a);
                    stack.push(*b);
                }
                Inst::Jmp(t) => stack.push(*t),
                Inst::Assert(kind) => {
                    let ok = match kind {
                        b'^' => ctx & 1 != 0,
                        b'$' => ctx & 2 != 0,
                        b'b' => (ctx & 4 != 0) != (ctx & 8 != 0),
                        b'B' => (ctx & 4 != 0) == (ctx & 8 != 0),
                        _ => true,
                    };
                    if ok {
                        stack.push(pc + 1);
                    }
                }
                _ => out.push(pc),
            }
        }
        out.sort_unstable();
        out
    }
    /// (next_state or u32::MAX dead, is_match at current pos)
    fn transition(&mut self, state: u32, byte: Option<u8>, ctx: u8) -> (u32, bool) {
        let class = byte
            .map(|b| self.re.byte_class[b as usize] as usize)
            .unwrap_or(0);
        let idx = state as usize * self.stride + class * 16 + ctx as usize;
        let cached = self.table[idx];
        if cached != 0 && byte.is_some() {
            let v = cached - 1;
            return ((v >> 1) as u32, v & 1 == 1);
        }
        let raw = self.states[state as usize].clone();
        let closed = self.closure(&raw, ctx);
        let is_match = closed
            .iter()
            .any(|&pc| matches!(self.re.prog[pc], Inst::Match));
        let next = match byte {
            None => u32::MAX,
            Some(b) => {
                let mut moved: Vec<usize> = Vec::new();
                for &pc in &closed {
                    let hit = match &self.re.prog[pc] {
                        Inst::Class(c) => class_has(c, b),
                        Inst::Any => b != b'\n',
                        _ => false,
                    };
                    if hit {
                        moved.push(pc + 1);
                    }
                }
                if moved.is_empty() {
                    u32::MAX
                } else {
                    moved.sort_unstable();
                    moved.dedup();
                    self.intern(moved)
                }
            }
        };
        if byte.is_some() {
            let idx = state as usize * self.stride + class * 16 + ctx as usize;
            self.table[idx] = (((next as u64) << 1) | is_match as u64) + 1;
        }
        (next, is_match)
    }
    /// Longest match anchored at `start`, not crossing a newline.
    fn anchored(&mut self, data: &[u8], start: usize) -> Option<usize> {
        let mut state = 0u32;
        let mut pos = start;
        let mut last: Option<usize> = None;
        loop {
            let ctx = (if pos == 0 || data[pos - 1] == b'\n' {
                1
            } else {
                0
            }) | (if pos >= data.len() || data[pos] == b'\n' {
                2
            } else {
                0
            }) | (if pos > 0 && is_word_byte(data[pos - 1]) {
                4
            } else {
                0
            }) | (if pos < data.len() && is_word_byte(data[pos]) {
                8
            } else {
                0
            });
            let byte = data.get(pos).copied();
            let (next, is_match) = self.transition(state, byte, ctx);
            if is_match {
                last = Some(pos);
            }
            match byte {
                None => break,
                Some(b'\n') => break, // line-oriented: never consume newline
                Some(_) => {}
            }
            if next == u32::MAX {
                break;
            }
            state = next;
            pos += 1;
        }
        last
    }
}

/// Candidate start positions from a first-byte class: AVX2 range
/// scan when the class is one contiguous range, scalar otherwise.
fn first_set_positions(data: &[u8], fs: &Class, from: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < data.len() {
        if class_has(fs, data[pos]) {
            out.push(pos);
        }
        pos += 1;
    }
    out
}

// ---------- options / results ----------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchMode {
    Lines,
    CountLines,   // rg -c
    CountMatches, // rg --count-matches
    FilesWithMatches,
    OnlyMatching,
}

#[derive(Clone)]
pub struct SearchOptions {
    pub pattern: String,
    pub fixed_strings: bool,
    pub case_insensitive: bool,
    pub word: bool,
    pub mode: SearchMode,
    pub line_number: bool,
    pub before_context: usize,
    pub after_context: usize,
    pub hidden: bool,
    pub respect_ignore: bool, // .gitignore/.ignore
    pub binary_as_text: bool, // rg -a
    pub search_binary: bool,  // rg --binary / -uuu: report binary matches in trees
    pub globs: Vec<String>,   // include globs; leading ! excludes
    pub types: Vec<String>,
    pub max_depth: Option<usize>,
    pub threads: usize, // 0 = available parallelism
    pub mmap: bool,     // mmap large files (unix); small files always read
    pub follow_symlinks: bool,
}

impl SearchOptions {
    pub fn new(pattern: &str) -> Self {
        SearchOptions {
            pattern: pattern.to_string(),
            fixed_strings: false,
            case_insensitive: false,
            word: false,
            mode: SearchMode::Lines,
            line_number: false,
            before_context: 0,
            after_context: 0,
            hidden: false,
            respect_ignore: true,
            binary_as_text: false,
            search_binary: false,
            globs: Vec::new(),
            types: Vec::new(),
            max_depth: None,
            threads: 0,
            mmap: true,
            follow_symlinks: false,
        }
    }
}

pub struct FileResult {
    pub path: PathBuf,
    pub output: Vec<u8>,
    pub matches: u64, // match count (not lines)
    pub matched: bool,
    pub binary: bool,
}

enum Matcher {
    Literal(Vec<u8>),
    Regex(Box<Regex>),
}

fn build_matcher(opts: &SearchOptions) -> Result<Matcher, String> {
    if opts.fixed_strings {
        Ok(Matcher::Literal(opts.pattern.clone().into_bytes()))
    } else {
        // A pure-literal regex (no metachars) takes the literal fast
        // path incl. -i/-w — rg's literal extraction does the same.
        let meta = b"\\.^$|?*+()[]{}";
        if !opts.pattern.bytes().any(|b| meta.contains(&b)) && !opts.pattern.is_empty() {
            return Ok(Matcher::Literal(opts.pattern.clone().into_bytes()));
        }
        let pat = if opts.word {
            format!(r"\b(?:{})\b", opts.pattern)
        } else {
            opts.pattern.clone()
        };
        Ok(Matcher::Regex(Box::new(Regex::new(
            &pat,
            opts.case_insensitive,
        )?)))
    }
}

/// All non-overlapping match spans in `data`.
fn find_matches(
    data: &[u8],
    m: &Matcher,
    opts: &SearchOptions,
    first_only: bool,
) -> Vec<(usize, usize)> {
    match m {
        Matcher::Literal(pat) => {
            find_literal(data, pat, opts.case_insensitive, opts.word, first_only)
        }
        Matcher::Regex(re) => {
            if let Some(alts) = &re.alternatives {
                if alts.len() == 1 {
                    return find_literal(data, &alts[0], false, opts.word, first_only);
                }
                // multi-literal: one Teddy pass when available
                {
                    let refs: Vec<&[u8]> = alts.iter().map(|a| a.as_slice()).collect();
                    if let Some(spans) =
                        crate::fast::find_multi_literal_spans(data, &refs, opts.word, first_only)
                    {
                        return spans;
                    }
                }
                // fallback: scan each, merge leftmost-first
                // (alternation order breaks ties at same start)
                let mut all: Vec<(usize, usize, usize)> = Vec::new();
                for (ai, alt) in alts.iter().enumerate() {
                    for (s, e) in find_literal(data, alt, false, opts.word, false) {
                        all.push((s, ai, e));
                    }
                }
                all.sort();
                let mut out: Vec<(usize, usize)> = Vec::new();
                let mut pos = 0usize;
                for (s, _, e) in all {
                    if s >= pos {
                        out.push((s, e));
                        pos = e.max(s + 1);
                        if first_only {
                            break;
                        }
                    }
                }
                return out;
            }
            if let Some(lit) = &re.line_contains {
                let mut out: Vec<(usize, usize)> = Vec::new();
                let mut last_ls = usize::MAX;
                for (s, _) in find_literal(data, lit, false, false, false) {
                    let (ls, le) = line_bounds(data, s);
                    if ls != last_ls {
                        out.push((ls, le));
                        last_ls = ls;
                        if first_only {
                            break;
                        }
                    }
                }
                return out;
            }
            if re.dfa_ok {
                let mut cache = DfaCache::new(re);
                let mut out: Vec<(usize, usize)> = Vec::new();
                let mut pos = 0usize;
                let try_at = |cache: &mut DfaCache,
                              start: usize,
                              out: &mut Vec<(usize, usize)>,
                              pos: &mut usize|
                 -> bool {
                    if start < *pos {
                        return false;
                    }
                    if let Some(end) = cache.anchored(data, start) {
                        out.push((start, end));
                        *pos = if end > start { end } else { end + 1 };
                        return first_only;
                    }
                    false
                };
                if let Some(prefix) = &re.prefix {
                    for (s, _) in find_literal(data, prefix, false, false, false) {
                        if try_at(&mut cache, s, &mut out, &mut pos) {
                            return out;
                        }
                    }
                    return out;
                }
                if let Some(req) = &re.required {
                    if !req.is_empty() {
                        let mut seen_lines: HashSet<usize> = HashSet::new();
                        for (s, _) in find_literal(data, req, false, false, false) {
                            let (ls, le) = line_bounds(data, s);
                            if !seen_lines.insert(ls) {
                                continue;
                            }
                            if re.anchored_start {
                                if try_at(&mut cache, ls, &mut out, &mut pos) {
                                    return out;
                                }
                            } else {
                                let mut p = ls.max(pos);
                                while p < le {
                                    let can = match &re.first_set {
                                        None => true,
                                        Some(fs) => class_has(fs, data[p]),
                                    };
                                    if can && try_at(&mut cache, p, &mut out, &mut pos) {
                                        return out;
                                    }
                                    p = if pos > p { pos } else { p + 1 };
                                }
                            }
                        }
                        return out;
                    }
                }
                match &re.first_set {
                    Some(fs) => {
                        for s in first_set_positions(data, fs, 0) {
                            if try_at(&mut cache, s, &mut out, &mut pos) {
                                return out;
                            }
                        }
                        return out;
                    }
                    None => {
                        // can match anywhere/empty: Pike fallback below
                    }
                }
            }
            if let Some(req) = &re.required {
                if req.len() >= 2 {
                    // verify only lines containing the required literal
                    let mut out = Vec::new();
                    let mut seen_lines: HashSet<usize> = HashSet::new();
                    for (s, _) in find_literal(data, req, false, false, false) {
                        let (ls, le) = line_bounds(data, s);
                        if !seen_lines.insert(ls) {
                            continue;
                        }
                        for (ms, me) in re.find_iter(&data[ls..le]) {
                            out.push((ls + ms, ls + me));
                            if first_only {
                                return out;
                            }
                        }
                    }
                    out.sort();
                    return out;
                }
            }
            if first_only {
                return re.find_from(data, 0).into_iter().collect();
            }
            re.find_iter(data)
        }
    }
}

fn word_ok(data: &[u8], s: usize, e: usize) -> bool {
    (s == 0 || !is_word_byte(data[s - 1])) && (e >= data.len() || !is_word_byte(data[e]))
}

/// Literal scan: AVX2 candidate prefilter via fast::memchr on the
/// rarest byte (case-insensitive: both cases), verify in place.
fn find_literal(
    data: &[u8],
    pat: &[u8],
    ci: bool,
    word: bool,
    first_only: bool,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if pat.is_empty() {
        // rg: empty pattern matches every line start; approximate with
        // a match at each line start
        let mut pos = 0usize;
        loop {
            out.push((pos, pos));
            if first_only {
                break;
            }
            match memchr(b'\n', data, pos) {
                Some(nl) if nl + 1 < data.len() => pos = nl + 1,
                _ => break,
            }
        }
        return out;
    }
    if data.len() < pat.len() {
        return out;
    }
    // whole-buffer AVX2/Teddy mask scan (no per-candidate re-entry)
    if let Some(spans) = crate::fast::find_literal_spans(data, pat, ci, word, first_only) {
        return spans;
    }
    // anchor: rarest byte position (reuse rarity via uppercase/digit pref)
    let anchor = (0..pat.len())
        .max_by_key(|&i| {
            let b = pat[i];
            if b.is_ascii_uppercase() || b.is_ascii_digit() {
                3
            } else if !b.is_ascii_alphabetic() && b != b' ' {
                4
            } else if b"etaoinsr ".contains(&b.to_ascii_lowercase()) {
                0
            } else {
                1
            }
        })
        .unwrap_or(0);
    let ab = pat[anchor];
    // Teddy-lite triple prefilter (case-sensitive only)
    let triple: Option<usize> = if !ci && pat.len() >= 3 {
        let tri = (0..pat.len() - 2)
            .min_by_key(|&i| {
                crate::fast::byte_rarity(pat[i]) as u16
                    + crate::fast::byte_rarity(pat[i + 1]) as u16
                    + crate::fast::byte_rarity(pat[i + 2]) as u16
            })
            .unwrap_or(0);
        if crate::fast::byte_rarity(pat[anchor]) >= 40 {
            Some(tri)
        } else {
            None
        }
    } else {
        None
    };
    let mut pos = 0usize;
    let last = data.len() - pat.len();
    while pos <= last {
        if let Some(tri) = triple {
            let hit =
                crate::fast::memchr_triple(pat[tri], pat[tri + 1], pat[tri + 2], data, pos + tri);
            let Some(hit) = hit else { break };
            if hit < tri {
                break;
            }
            let cand = hit - tri;
            if cand > last {
                break;
            }
            if cand < pos {
                pos = cand + 1;
                continue;
            }
            if &data[cand..cand + pat.len()] == pat
                && (!word || word_ok(data, cand, cand + pat.len()))
            {
                out.push((cand, cand + pat.len()));
                if first_only {
                    break;
                }
                pos = cand + pat.len();
            } else {
                pos = cand + 1;
            }
            continue;
        }
        // next anchor hit (either case when ci)
        let hit = if ci && ab.is_ascii_alphabetic() {
            memchr2(
                ab.to_ascii_lowercase(),
                ab.to_ascii_uppercase(),
                data,
                pos + anchor,
            )
        } else {
            memchr(ab, data, pos + anchor)
        };
        let Some(hit) = hit else { break };
        if hit < anchor {
            break;
        }
        let cand = hit - anchor;
        if cand > last {
            break;
        }
        if cand < pos {
            pos = cand + 1;
            continue;
        }
        let slice = &data[cand..cand + pat.len()];
        let eq = if ci {
            slice.eq_ignore_ascii_case(pat)
        } else {
            slice == pat
        };
        if eq && (!word || word_ok(data, cand, cand + pat.len())) {
            out.push((cand, cand + pat.len()));
            if first_only {
                break;
            }
            pos = cand + pat.len();
        } else {
            pos = cand + 1;
        }
    }
    out
}

fn line_bounds(data: &[u8], at: usize) -> (usize, usize) {
    let mut s = at.min(data.len());
    while s > 0 && data[s - 1] != b'\n' {
        s -= 1;
    }
    let e = memchr(b'\n', data, at).unwrap_or(data.len());
    (s, e)
}

fn is_binary(data: &[u8]) -> Option<usize> {
    let n = data.len().min(8192);
    memchr(0, &data[..n], 0)
}

/// Search one in-memory buffer. `path`/`show_path` control output
/// prefixes (rg: single explicit file => no path prefix).
pub fn search_bytes(data: &[u8], opts: &SearchOptions) -> FileResult {
    search_bytes_named(data, opts, Path::new(""), false).unwrap_or_else(|_| FileResult {
        path: PathBuf::new(),
        output: Vec::new(),
        matches: 0,
        matched: false,
        binary: false,
    })
}

fn search_bytes_named(
    data: &[u8],
    opts: &SearchOptions,
    path: &Path,
    show_path: bool,
) -> Result<FileResult, String> {
    let matcher = build_matcher(opts)?;
    search_with_matcher(data, opts, &matcher, path, show_path)
}

fn search_with_matcher(
    data: &[u8],
    opts: &SearchOptions,
    matcher: &Matcher,
    path: &Path,
    show_path: bool,
) -> Result<FileResult, String> {
    search_with_matcher_offset(data, opts, matcher, path, show_path, 0, false)
}

#[allow(clippy::too_many_arguments)]
fn search_with_matcher_offset(
    data: &[u8],
    opts: &SearchOptions,
    matcher: &Matcher,
    path: &Path,
    show_path: bool,
    line_offset: u64,
    suppress_count_output: bool,
) -> Result<FileResult, String> {
    let binary_at = is_binary(data);
    // count modes with a literal matcher: count without storing spans
    if let Matcher::Literal(pat) = matcher {
        if matches!(opts.mode, SearchMode::CountMatches | SearchMode::CountLines) {
            let (count, matched) = if opts.mode == SearchMode::CountMatches
                && !opts.case_insensitive
                && !opts.word
            {
                let n = crate::fast::count_substring(data, pat);
                (n, n > 0)
            } else {
                if opts.mode == SearchMode::CountMatches {
                    let spans = find_literal(data, pat, opts.case_insensitive, opts.word, false);
                    (spans.len() as u64, !spans.is_empty())
                } else {
                    // count matching lines from one whole-buffer
                    // span scan; a span counts only if it starts
                    // past the previous counted line's end
                    let spans = find_literal(data, pat, opts.case_insensitive, opts.word, false);
                    let mut lines = 0u64;
                    let mut line_end = 0usize;
                    for &(st, _) in &spans {
                        if lines == 0 || st > line_end {
                            lines += 1;
                            line_end = memchr(b'\n', data, st).unwrap_or(data.len());
                        }
                    }
                    (lines, lines > 0)
                }
            };
            let mut out: Vec<u8> = Vec::new();
            if matched && !suppress_count_output {
                if show_path {
                    out.extend_from_slice(&path_bytes(path));
                    out.push(b':');
                }
                push_u64_bytes(&mut out, count);
                out.push(b'\n');
            }
            return Ok(FileResult {
                path: path.to_path_buf(),
                output: out,
                matches: count,
                matched,
                binary: binary_at.is_some(),
            });
        }
    }
    let first_only = opts.mode == SearchMode::FilesWithMatches
        || (binary_at.is_some()
            && !opts.binary_as_text
            && matches!(opts.mode, SearchMode::Lines | SearchMode::OnlyMatching));
    let matches = find_matches(data, matcher, opts, first_only);
    let matched = !matches.is_empty();
    let mut out: Vec<u8> = Vec::new();
    let path_bytes = path_bytes(path);
    let prefix = |out: &mut Vec<u8>, sep: u8| {
        if show_path {
            out.extend_from_slice(&path_bytes);
            out.push(sep);
        }
    };
    if matched {
        match opts.mode {
            SearchMode::FilesWithMatches => {
                out.extend_from_slice(&path_bytes);
                out.push(b'\n');
            }
            SearchMode::CountMatches => {
                if suppress_count_output {
                    return Ok(FileResult {
                        path: path.to_path_buf(),
                        output: out,
                        matches: matches.len() as u64,
                        matched,
                        binary: binary_at.is_some(),
                    });
                }
                prefix(&mut out, b':');
                out.extend_from_slice(matches.len().to_string().as_bytes());
                out.push(b'\n');
            }
            SearchMode::CountLines => {
                let mut lines = 0u64;
                let mut last: Option<(usize, usize)> = None;
                for &(s, _) in &matches {
                    if let Some((ls, le)) = last {
                        if s >= ls && s <= le {
                            continue;
                        }
                    }
                    let b = line_bounds(data, s);
                    last = Some(b);
                    lines += 1;
                }
                if suppress_count_output {
                    return Ok(FileResult {
                        path: path.to_path_buf(),
                        output: out,
                        matches: lines,
                        matched,
                        binary: binary_at.is_some(),
                    });
                }
                prefix(&mut out, b':');
                out.extend_from_slice(lines.to_string().as_bytes());
                out.push(b'\n');
            }
            SearchMode::OnlyMatching => {
                if binary_at.is_some() && !opts.binary_as_text {
                    binary_message(&mut out, path, show_path, binary_at.unwrap_or(0));
                } else {
                    let mut line_no = 1u64 + line_offset;
                    let mut scanned = 0usize;
                    for &(s, e) in &matches {
                        if opts.line_number {
                            line_no += count_newlines(data, scanned, s);
                            scanned = s;
                            prefix(&mut out, b':');
                            push_u64_bytes(&mut out, line_no);
                            out.push(b':');
                        } else {
                            prefix(&mut out, b':');
                        }
                        out.extend_from_slice(&data[s..e]);
                        out.push(b'\n');
                    }
                }
            }
            SearchMode::Lines => {
                if binary_at.is_some() && !opts.binary_as_text {
                    binary_message(&mut out, path, show_path, binary_at.unwrap_or(0));
                } else {
                    format_lines_offset(
                        data,
                        &matches,
                        opts,
                        path,
                        show_path,
                        &mut out,
                        line_offset,
                    );
                }
            }
        }
    }
    // rg -c/--count-matches prints nothing when there is no match.
    Ok(FileResult {
        path: path.to_path_buf(),
        output: out,
        matches: matches.len() as u64,
        matched,
        binary: binary_at.is_some(),
    })
}

fn binary_message(out: &mut Vec<u8>, path: &Path, show_path: bool, offset: usize) {
    if show_path {
        out.extend_from_slice(&path_bytes(path));
        out.extend_from_slice(b": ");
    }
    out.extend_from_slice(
        format!("binary file matches (found \"\\0\" byte around offset {offset})\n").as_bytes(),
    );
}

fn count_newlines(data: &[u8], from: usize, to: usize) -> u64 {
    if from >= to {
        return 0;
    }
    crate::fast::count_byte(&data[from..to], b'\n')
}

#[allow(clippy::too_many_arguments)]
fn format_lines_offset(
    data: &[u8],
    matches: &[(usize, usize)],
    opts: &SearchOptions,
    path: &Path,
    show_path: bool,
    out: &mut Vec<u8>,
    line_offset: u64,
) {
    // No-context fast path: emit matched lines directly, no
    // intermediate line table, output pre-reserved.
    if opts.before_context == 0 && opts.after_context == 0 {
        out.reserve(matches.len().saturating_mul(80).min(data.len()));
        let path_bytes = path_bytes(path);
        let mut scanned = 0usize;
        let mut line_no = 1u64 + line_offset;
        let mut last_le: Option<usize> = None;
        for &(s, _) in matches {
            if let Some(le) = last_le {
                if s <= le {
                    continue;
                }
            }
            let (ls, le) = line_bounds(data, s);
            if opts.line_number {
                line_no += count_newlines(data, scanned, ls);
                scanned = ls;
            }
            if show_path {
                out.extend_from_slice(&path_bytes);
                out.push(b':');
            }
            if opts.line_number {
                push_u64_bytes(out, line_no);
                out.push(b':');
            }
            out.extend_from_slice(&data[ls..le]);
            out.push(b'\n');
            last_le = Some(le);
        }
        return;
    }
    // matched lines: (start, end, lineno) deduped, incremental
    let mut lines: Vec<(usize, usize, u64)> = Vec::new();
    let mut scanned = 0usize;
    let mut line_no = 1u64 + line_offset;
    for &(s, _) in matches {
        if let Some(&(ls, le, _)) = lines.last() {
            if s >= ls && s <= le {
                continue;
            }
        }
        let (ls, le) = line_bounds(data, s);
        if opts.line_number || opts.before_context > 0 || opts.after_context > 0 {
            line_no += count_newlines(data, scanned, ls);
            scanned = ls;
        }
        lines.push((ls, le, line_no));
    }
    let path_bytes = path_bytes(path);
    let emit = |out: &mut Vec<u8>, ls: usize, le: usize, no: u64, is_match: bool| {
        let sep = if is_match { b':' } else { b'-' };
        if show_path {
            out.extend_from_slice(&path_bytes);
            out.push(sep);
        }
        if opts.line_number {
            push_u64_bytes(out, no);
            out.push(sep);
        }
        out.extend_from_slice(&data[ls..le]);
        out.push(b'\n');
    };
    if opts.before_context == 0 && opts.after_context == 0 {
        for &(ls, le, no) in &lines {
            emit(out, ls, le, no, true);
        }
        return;
    }
    // Context: merged ranges anchored at matched lines; emit
    // each range by walking back `before_context` lines from its
    // anchor and forward to its end. No full-file line pass and
    // no hash set — matched lines are sorted, so a pointer
    // identifies match lines in order.
    let mut ranges: Vec<(u64, u64, usize, u64)> = Vec::new(); // start,end,anchor_ls,anchor_no
    for &(ls, _, no) in &lines {
        let a = no
            .saturating_sub(opts.before_context as u64)
            .max(1 + line_offset);
        let b = no + opts.after_context as u64;
        if let Some(last) = ranges.last_mut() {
            if a <= last.1 + 1 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        ranges.push((a, b, ls, no));
    }
    out.reserve(lines.len().saturating_mul(80).min(data.len()));
    let mut mi = 0usize; // index into lines (matched)
    for (ri, &(start_no, end_no, anchor_ls, anchor_no)) in ranges.iter().enumerate() {
        if ri > 0 {
            out.extend_from_slice(b"--\n");
        }
        // walk back to range start line
        let mut ls = anchor_ls;
        let mut steps = anchor_no.saturating_sub(start_no);
        let mut walked = 0u64;
        while steps > 0 && ls > 0 {
            ls = line_bounds(data, ls - 1).0;
            steps -= 1;
            walked += 1;
        }
        let mut no = anchor_no - walked;
        while no <= end_no && ls <= data.len() {
            let le = memchr(b'\n', data, ls).unwrap_or(data.len());
            while mi < lines.len() && lines[mi].2 < no {
                mi += 1;
            }
            let is_match = mi < lines.len() && lines[mi].2 == no;
            emit(out, ls, le, no, is_match);
            if le >= data.len() {
                break;
            }
            ls = le + 1;
            no += 1;
            if ls == data.len() {
                break;
            }
        }
    }
}

fn push_u64_bytes(out: &mut Vec<u8>, mut v: u64) {
    if v == 0 {
        out.push(b'0');
        return;
    }
    let mut tmp = [0u8; 20];
    let mut i = 20;
    while v > 0 {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    out.extend_from_slice(&tmp[i..]);
}

// ---------- glob ----------
/// Glob match: `*` (no /), `**` (any), `?`, `[...]`/`[!...]`, `{a,b}`.
pub fn glob_match(pat: &str, text: &str) -> bool {
    // brace expansion (one level, recursive)
    if let Some(open) = pat.find('{') {
        if let Some(close_rel) = pat[open..].find('}') {
            let close = open + close_rel;
            for alt in pat[open + 1..close].split(',') {
                let expanded = format!("{}{}{}", &pat[..open], alt, &pat[close + 1..]);
                if glob_match(&expanded, text) {
                    return true;
                }
            }
            return false;
        }
    }
    glob_match_inner(pat.as_bytes(), text.as_bytes())
}

fn glob_match_inner(pat: &[u8], text: &[u8]) -> bool {
    if pat.is_empty() {
        return text.is_empty();
    }
    match pat[0] {
        b'*' => {
            if pat.get(1) == Some(&b'*') {
                // ** crosses /; also **/ matches zero dirs
                let rest = if pat.get(2) == Some(&b'/') {
                    &pat[3..]
                } else {
                    &pat[2..]
                };
                for i in 0..=text.len() {
                    if glob_match_inner(rest, &text[i..]) {
                        return true;
                    }
                }
                false
            } else {
                for i in 0..=text.len() {
                    if i > 0 && text[i - 1] == b'/' {
                        break;
                    }
                    if glob_match_inner(&pat[1..], &text[i..]) {
                        return true;
                    }
                }
                false
            }
        }
        b'?' => !text.is_empty() && text[0] != b'/' && glob_match_inner(&pat[1..], &text[1..]),
        b'[' => {
            if text.is_empty() {
                return false;
            }
            let mut i = 1usize;
            let neg = pat.get(i) == Some(&b'!') || pat.get(i) == Some(&b'^');
            if neg {
                i += 1;
            }
            let mut matched = false;
            let mut first = true;
            while i < pat.len() && (pat[i] != b']' || first) {
                first = false;
                if pat.get(i + 1) == Some(&b'-')
                    && pat.get(i + 2).map(|&c| c != b']').unwrap_or(false)
                {
                    if pat[i] <= text[0] && text[0] <= pat[i + 2] {
                        matched = true;
                    }
                    i += 3;
                } else {
                    if pat[i] == text[0] {
                        matched = true;
                    }
                    i += 1;
                }
            }
            if i >= pat.len() {
                // unterminated: literal '['
                return text[0] == b'[' && glob_match_inner(&pat[1..], &text[1..]);
            }
            matched != neg && glob_match_inner(&pat[i + 1..], &text[1..])
        }
        b'\\' if pat.len() > 1 => {
            !text.is_empty() && text[0] == pat[1] && glob_match_inner(&pat[2..], &text[1..])
        }
        c => !text.is_empty() && text[0] == c && glob_match_inner(&pat[1..], &text[1..]),
    }
}

fn type_extensions(t: &str) -> Option<&'static [&'static str]> {
    Some(match t {
        "rust" => &["rs"],
        "py" => &["py", "pyi"],
        "js" => &["js", "mjs", "cjs", "jsx"],
        "ts" => &["ts", "tsx", "mts", "cts"],
        "md" => &["md", "markdown"],
        "txt" => &["txt"],
        "c" => &["c", "h"],
        "cpp" => &["cpp", "cc", "cxx", "hpp", "hh"],
        "go" => &["go"],
        "java" => &["java"],
        "json" => &["json"],
        "toml" => &["toml"],
        "yaml" => &["yaml", "yml"],
        "html" => &["html", "htm"],
        "css" => &["css", "scss"],
        "sh" => &["sh", "bash", "zsh"],
        "rb" => &["rb"],
        "php" => &["php"],
        "xml" => &["xml"],
        "csv" => &["csv"],
        "log" => &["log"],
        _ => return None,
    })
}

fn file_passes_filters(path: &Path, opts: &SearchOptions) -> bool {
    if opts.types.is_empty() && opts.globs.is_empty() {
        return true;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !opts.types.is_empty() {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ok = opts.types.iter().any(|t| {
            type_extensions(t)
                .map(|exts| exts.contains(&ext.as_str()))
                .unwrap_or(false)
        });
        if !ok {
            return false;
        }
    }
    let mut has_include = false;
    let mut included = false;
    for g in &opts.globs {
        if let Some(excl) = g.strip_prefix('!') {
            if glob_matches_path(excl, path, &name) {
                return false;
            }
        } else {
            has_include = true;
            if glob_matches_path(g, path, &name) {
                included = true;
            }
        }
    }
    !has_include || included
}

fn glob_matches_path(glob: &str, path: &Path, name: &str) -> bool {
    if glob.contains('/') {
        let p = path.to_string_lossy();
        glob_match(glob, &p)
            || glob_match(glob.trim_start_matches('/'), &p)
            || p.split('/').collect::<Vec<_>>().windows(1).any(|_| false)
            || {
                // match any suffix of path components
                let parts: Vec<&str> = p.split('/').collect();
                (0..parts.len())
                    .any(|i| glob_match(glob.trim_start_matches('/'), &parts[i..].join("/")))
            }
    } else {
        glob_match(glob, name)
    }
}

// ---------- gitignore ----------
#[derive(Clone)]
struct IgnoreRule {
    neg: bool,
    dir_only: bool,
    anchored: bool,
    pat: String,
}
#[derive(Clone)]
struct IgnoreSet {
    base: PathBuf, // dir the rules are relative to
    rules: Vec<IgnoreRule>,
}

fn parse_ignore_file(path: &Path, base: &Path) -> Option<IgnoreSet> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut rules = Vec::new();
    for line in content.lines() {
        let mut line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let neg = line.starts_with('!');
        if neg {
            line = &line[1..];
        }
        let dir_only = line.ends_with('/');
        let trimmed = line.trim_end_matches('/');
        let anchored = trimmed.contains('/');
        let pat = trimmed.trim_start_matches('/').to_string();
        if pat.is_empty() {
            continue;
        }
        rules.push(IgnoreRule {
            neg,
            dir_only,
            anchored,
            pat,
        });
    }
    if rules.is_empty() {
        None
    } else {
        Some(IgnoreSet {
            base: base.to_path_buf(),
            rules,
        })
    }
}

fn is_ignored(sets: &[IgnoreSet], path: &Path, is_dir: bool) -> bool {
    if sets.is_empty() {
        return false;
    }
    let mut ignored = false;
    for set in sets {
        let Ok(rel) = path.strip_prefix(&set.base) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let name = rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for rule in &set.rules {
            if rule.dir_only && !is_dir {
                // dir pattern also ignores everything under it:
                // check ancestor components below
                let parts: Vec<&str> = rel_str.split('/').collect();
                let mut hit = false;
                for i in 1..parts.len() {
                    let sub = parts[..i].join("/");
                    if rule_matches(rule, &sub, parts[i - 1]) {
                        hit = true;
                    }
                }
                if hit {
                    ignored = !rule.neg;
                }
                continue;
            }
            if rule_matches(rule, &rel_str, &name) {
                ignored = !rule.neg;
            } else {
                // pattern matching a parent dir ignores children
                let parts: Vec<&str> = rel_str.split('/').collect();
                for i in 1..parts.len() {
                    let sub = parts[..i].join("/");
                    if rule_matches(rule, &sub, parts[i - 1]) {
                        ignored = !rule.neg;
                    }
                }
            }
        }
    }
    ignored
}

fn rule_matches(rule: &IgnoreRule, rel: &str, name: &str) -> bool {
    if rule.anchored {
        glob_match(&rule.pat, rel)
    } else {
        glob_match(&rule.pat, name)
    }
}

// ---------- file loading (mmap / read) ----------
enum FileData {
    Owned(Vec<u8>),
    #[cfg(unix)]
    Mapped(*mut u8, usize),
}
impl std::ops::Deref for FileData {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            FileData::Owned(v) => v,
            #[cfg(unix)]
            FileData::Mapped(ptr, len) => unsafe { std::slice::from_raw_parts(*ptr, *len) },
        }
    }
}
impl Drop for FileData {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let FileData::Mapped(ptr, len) = self {
            unsafe {
                libc_munmap(*ptr as *mut core::ffi::c_void, *len);
            }
        }
    }
}
// SAFETY: mapped region is read-only and owned exclusively.
unsafe impl Send for FileData {}
// SAFETY: mapped region is read-only; concurrent reads are safe.
unsafe impl Sync for FileData {}

#[cfg(unix)]
extern "C" {
    fn mmap(
        addr: *mut core::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        off: i64,
    ) -> *mut core::ffi::c_void;
    fn munmap(addr: *mut core::ffi::c_void, len: usize) -> i32;
    fn madvise(addr: *mut core::ffi::c_void, len: usize, advice: i32) -> i32;
}
#[cfg(unix)]
unsafe fn libc_munmap(addr: *mut core::ffi::c_void, len: usize) {
    munmap(addr, len);
}

fn load_file(path: &Path, use_mmap: bool) -> std::io::Result<FileData> {
    use std::io::Read;
    #[cfg(not(unix))]
    let _ = use_mmap; // mmap path is unix-only
    let mut file = std::fs::File::open(path)?;
    let md = file.metadata().ok();
    let len = md.as_ref().map(|m| m.len()).unwrap_or(0) as usize;
    let regular = md.as_ref().map(|m| m.is_file()).unwrap_or(false);
    #[cfg(unix)]
    {
        if use_mmap && regular && len >= 1 << 20 {
            use std::os::unix::io::AsRawFd;
            const PROT_READ: i32 = 1;
            const MAP_PRIVATE: i32 = 2;
            let ptr = unsafe {
                mmap(
                    std::ptr::null_mut(),
                    len,
                    PROT_READ,
                    MAP_PRIVATE,
                    file.as_raw_fd(),
                    0,
                )
            };
            if !ptr.is_null() && ptr as isize != -1 {
                // Sequential + will-need: kernel readahead tuned
                // for a single forward scan of a large file.
                // Advice is a hint; errors are ignored.
                const MADV_SEQUENTIAL: i32 = 2;
                const MADV_WILLNEED: i32 = 3;
                unsafe {
                    madvise(ptr, len, MADV_SEQUENTIAL);
                    madvise(ptr, len, MADV_WILLNEED);
                }
                return Ok(FileData::Mapped(ptr as *mut u8, len));
            }
        }
    }
    if regular && len > 0 {
        let mut buf = Vec::with_capacity(len);
        file.read_to_end(&mut buf)?;
        return Ok(FileData::Owned(buf));
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(FileData::Owned(buf))
}

// ---------- parallel tree search ----------
enum Work {
    Dir(PathBuf, Arc<Vec<IgnoreSet>>, usize, bool), // path, ignore sets, depth, in_git
    File(PathBuf, bool),                            // path, explicit
}

/// Search files/directories like ripgrep. Results sorted by path
/// (rg --sort path order) for deterministic output. Explicit file
/// paths bypass ignore/hidden/type/glob filters, as in rg.
pub fn search_paths(paths: &[PathBuf], opts: &SearchOptions) -> Result<Vec<FileResult>, String> {
    let matcher = Arc::new(build_matcher(opts)?);
    let opts = Arc::new(opts.clone());
    let show_path = paths.len() > 1 || paths.iter().any(|p| p.is_dir());
    let threads = if opts.threads == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    } else {
        opts.threads
    };

    let mut initial: Vec<Work> = Vec::new();
    for p in paths {
        let md = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
        if md.is_dir() {
            // ancestor ignore files (repo root upwards, stop at .git)
            let mut sets: Vec<IgnoreSet> = Vec::new();
            let mut in_git = p.join(".git").exists();
            if opts.respect_ignore {
                let mut anc: Vec<PathBuf> = Vec::new();
                let mut cur = p.parent().map(|x| x.to_path_buf());
                while let Some(d) = cur {
                    let has_git = d.join(".git").exists();
                    anc.push(d.clone());
                    if has_git {
                        break;
                    }
                    cur = d.parent().map(|x| x.to_path_buf());
                }
                if anc.iter().any(|d| d.join(".git").exists()) {
                    in_git = true;
                }
                if in_git {
                    for d in anc.iter().rev() {
                        if let Some(s) = parse_ignore_file(&d.join(".gitignore"), d) {
                            sets.push(s);
                        }
                    }
                }
            }
            initial.push(Work::Dir(p.clone(), Arc::new(sets), 0, in_git));
        } else {
            initial.push(Work::File(p.clone(), true));
        }
    }

    // single explicit file: no walker overhead, parallel count path
    // is handled by caller via fast::count_substring_file_parallel
    if initial.len() == 1 {
        if let Work::File(p, _) = &initial[0] {
            let data = load_file(p, opts.mmap).map_err(|e| format!("{}: {e}", p.display()))?;
            let binary = is_binary(&data).is_some();
            let parallel_ok = threads > 1
                && data.len() >= 4 << 20
                && opts.before_context == 0
                && opts.after_context == 0
                && !(binary
                    && !opts.binary_as_text
                    && matches!(opts.mode, SearchMode::Lines | SearchMode::OnlyMatching));
            if parallel_ok {
                // Split at newline boundaries into more chunks
                // than threads and let workers steal chunks, so a
                // slow region (dense matches, cold pages) cannot
                // strand one thread while others idle. Line
                // offsets are only computed when output actually
                // needs line numbers or context — counting
                // newlines over the whole file serially first
                // would erase the parallel win for count modes.
                let need_offsets =
                    opts.line_number || opts.before_context > 0 || opts.after_context > 0;
                let n_chunks = (threads * 4).min((data.len() / (1 << 20)).max(1));
                let chunk = data.len() / n_chunks.max(1);
                let mut bounds: Vec<usize> = vec![0];
                for t in 1..n_chunks {
                    let target = t * chunk;
                    let b = memchr(b'\n', &data, target)
                        .map(|n| n + 1)
                        .unwrap_or(data.len());
                    if b > *bounds.last().unwrap() && b < data.len() {
                        bounds.push(b);
                    }
                }
                bounds.push(data.len());
                let mut ranges: Vec<(usize, usize, u64)> = Vec::new();
                let mut off = 0u64;
                for w in bounds.windows(2) {
                    ranges.push((w[0], w[1], off));
                    if need_offsets {
                        off += count_newlines(&data, w[0], w[1]);
                    }
                }
                let count_mode =
                    matches!(opts.mode, SearchMode::CountLines | SearchMode::CountMatches);
                let next = std::sync::atomic::AtomicUsize::new(0);
                let per_worker: Vec<Vec<(usize, Result<FileResult, String>)>> =
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = (0..threads)
                            .map(|_| {
                                let data = &data;
                                let opts = &opts;
                                let matcher = &matcher;
                                let ranges = &ranges;
                                let next = &next;
                                scope.spawn(move || {
                                    let mut mine = Vec::new();
                                    loop {
                                        let idx =
                                            next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        if idx >= ranges.len() {
                                            break;
                                        }
                                        let (a, b, off) = ranges[idx];
                                        mine.push((
                                            idx,
                                            search_with_matcher_offset(
                                                &data[a..b],
                                                opts,
                                                matcher,
                                                p,
                                                show_path,
                                                off,
                                                count_mode,
                                            ),
                                        ));
                                    }
                                    mine
                                })
                            })
                            .collect();
                        handles.into_iter().map(|h| h.join().unwrap()).collect()
                    });
                let mut slots: Vec<Option<FileResult>> = (0..ranges.len()).map(|_| None).collect();
                for mine in per_worker {
                    for (idx, r) in mine {
                        slots[idx] = Some(r?);
                    }
                }
                let mut merged = FileResult {
                    path: p.clone(),
                    output: Vec::new(),
                    matches: 0,
                    matched: false,
                    binary,
                };
                for r in slots.into_iter().flatten() {
                    merged.matches += r.matches;
                    merged.matched |= r.matched;
                    merged.output.extend_from_slice(&r.output);
                }
                if count_mode && merged.matched {
                    // matches holds line count (CountLines) or match
                    // count (CountMatches) from chunk suppression path
                    if show_path {
                        merged.output.extend_from_slice(&path_bytes(p));
                        merged.output.push(b':');
                    }
                    push_u64_bytes(&mut merged.output, merged.matches);
                    merged.output.push(b'\n');
                }
                if opts.mode == SearchMode::FilesWithMatches {
                    merged.output.clear();
                    if merged.matched {
                        merged.output.extend_from_slice(&path_bytes(p));
                        merged.output.push(b'\n');
                    }
                }
                return Ok(vec![merged]);
            }
            let mut r = search_with_matcher(&data, &opts, &matcher, p, show_path)?;
            if !r.matched {
                r.output.clear();
            }
            return Ok(vec![r]);
        }
    }

    let state = Arc::new((Mutex::new((initial, 0usize)), Condvar::new()));
    let mut handles = Vec::new();
    for _ in 0..threads.max(1) {
        let state = Arc::clone(&state);
        let opts = Arc::clone(&opts);
        let matcher = Arc::clone(&matcher);
        handles.push(std::thread::spawn(move || {
            let mut local_results: Vec<FileResult> = Vec::new();
            loop {
                let batch: Vec<Work> = {
                    let (lock, cvar) = &*state;
                    let mut g = lock.lock().unwrap();
                    loop {
                        if !g.0.is_empty() {
                            let take = g.0.len().min(32);
                            let start = g.0.len() - take;
                            let batch: Vec<Work> = g.0.drain(start..).collect();
                            g.1 += batch.len();
                            break batch;
                        }
                        if g.1 == 0 {
                            cvar.notify_all();
                            return local_results;
                        }
                        g = cvar.wait(g).unwrap();
                    }
                };
                let batch_len = batch.len();
                let mut new_work: Vec<Work> = Vec::new();
                for work in batch {
                    match work {
                        Work::File(path, explicit) => {
                            if explicit || file_passes_filters(&path, &opts) {
                                if let Ok(data) = load_file(&path, opts.mmap) {
                                    if let Ok(mut r) = search_with_matcher(
                                        &data, &opts, &matcher, &path, show_path,
                                    ) {
                                        // tree mode: suppress non-matches and
                                        // binary files (unless -a/--binary)
                                        let suppress = (!r.matched && !explicit)
                                            || (r.binary
                                                && !explicit
                                                && !opts.binary_as_text
                                                && !opts.search_binary);
                                        if !suppress {
                                            if r.binary && !explicit && !opts.binary_as_text {
                                                // keep binary message
                                            }
                                            local_results.push(r);
                                        } else if r.matched && r.binary && !explicit {
                                            // rg default: binary in tree is
                                            // silently skipped entirely
                                            let _ = &mut r;
                                        }
                                    }
                                }
                            }
                        }
                        Work::Dir(dir, parent_sets, depth, in_git) => {
                            let entries: Vec<_> = match std::fs::read_dir(&dir) {
                                Ok(rd) => rd.flatten().collect(),
                                Err(_) => Vec::new(),
                            };
                            let has = |n: &str| entries.iter().any(|e| e.file_name() == n);
                            let in_git = in_git || has(".git");
                            let mut sets: Vec<IgnoreSet> = (*parent_sets).clone();
                            if opts.respect_ignore {
                                if in_git && has(".gitignore") {
                                    if let Some(s) =
                                        parse_ignore_file(&dir.join(".gitignore"), &dir)
                                    {
                                        sets.push(s);
                                    }
                                }
                                if has(".ignore") {
                                    if let Some(s) = parse_ignore_file(&dir.join(".ignore"), &dir) {
                                        sets.push(s);
                                    }
                                }
                            }
                            let sets = Arc::new(sets);
                            {
                                for entry in entries {
                                    let path = entry.path();
                                    let name = entry.file_name();
                                    let name_s = name.to_string_lossy();
                                    let ft = match entry.file_type() {
                                        Ok(f) => f,
                                        Err(_) => continue,
                                    };
                                    let is_symlink = ft.is_symlink();
                                    let (is_dir, is_file) = if is_symlink {
                                        if opts.follow_symlinks {
                                            match std::fs::metadata(&path) {
                                                Ok(m) => (m.is_dir(), m.is_file()),
                                                Err(_) => (false, false),
                                            }
                                        } else {
                                            // rg searches symlinked files given
                                            // explicitly; in trees it skips
                                            // symlinked dirs, follows file links? No:
                                            // default skip both in tree walk.
                                            (false, false)
                                        }
                                    } else {
                                        (ft.is_dir(), ft.is_file())
                                    };
                                    if !opts.hidden && name_s.starts_with('.') {
                                        // hidden skip (root itself may be .)
                                        if !(dir.as_os_str() == "." && name_s == ".") {
                                            continue;
                                        }
                                    }
                                    if opts.respect_ignore && is_ignored(&sets, &path, is_dir) {
                                        continue;
                                    }
                                    if is_dir {
                                        if opts.max_depth.map(|m| depth + 1 > m).unwrap_or(false) {
                                            continue;
                                        }
                                        new_work.push(Work::Dir(
                                            path,
                                            Arc::clone(&sets),
                                            depth + 1,
                                            in_git,
                                        ));
                                    } else if is_file {
                                        if opts.max_depth.map(|m| depth + 1 > m).unwrap_or(false) {
                                            continue;
                                        }
                                        new_work.push(Work::File(path, false));
                                    }
                                }
                            }
                        }
                    }
                }
                let (lock, cvar) = &*state;
                let mut g = lock.lock().unwrap();
                g.0.extend(new_work);
                g.1 -= batch_len;
                cvar.notify_all();
            }
        }));
    }
    let mut out: Vec<FileResult> = Vec::new();
    for h in handles {
        if let Ok(mut v) = h.join() {
            out.append(&mut v);
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(pat: &str, data: &[u8]) -> u64 {
        let mut o = SearchOptions::new(pat);
        o.mode = SearchMode::CountMatches;
        search_bytes(data, &o).matches
    }
    fn lines(pat: &str, data: &[u8]) -> String {
        let mut o = SearchOptions::new(pat);
        o.line_number = true;
        String::from_utf8(search_bytes(data, &o).output).unwrap()
    }

    #[test]
    fn literal_and_modes() {
        assert_eq!(count("ERROR", b"ERROR x ERROR\nerror\n"), 2);
        let mut o = SearchOptions::new("error");
        o.case_insensitive = true;
        o.fixed_strings = true;
        o.mode = SearchMode::CountMatches;
        assert_eq!(search_bytes(b"ERROR Error error errors", &o).matches, 4);
        o.word = true;
        assert_eq!(search_bytes(b"ERROR Error error errors", &o).matches, 3);
        assert_eq!(
            lines("WARN", b"a\nWARN x\nb WARN\n"),
            "2:WARN x\n3:b WARN\n"
        );
        let mut o = SearchOptions::new("ERROR");
        o.mode = SearchMode::OnlyMatching;
        o.line_number = true;
        assert_eq!(
            String::from_utf8(search_bytes(b"x ERROR y ERROR\nERROR\n", &o).output).unwrap(),
            "1:ERROR\n1:ERROR\n2:ERROR\n"
        );
        let mut o = SearchOptions::new("ERROR");
        o.mode = SearchMode::CountLines;
        assert_eq!(search_bytes(b"ERROR ERROR\nERROR\n", &o).output, b"2\n");
    }

    #[test]
    fn regex_features() {
        assert_eq!(count(r"ERR\w+", b"ERROR ERRx ER\n"), 2);
        assert_eq!(count(r"ERROR|WARN", b"ERROR WARN ERROR\n"), 3);
        assert_eq!(
            count(r"^\d{3}-\d{4}$", b"123-4567\n12-4567\n123-45678\n"),
            1
        );
        assert_eq!(count(r"[A-Z]+[0-9]?", b"ABC1 def G2 H\n"), 3);
        assert_eq!(count(r"colou?r", b"color colour colouur\n"), 2);
        assert_eq!(count(r"a.*?b", b"axxbxxb\n"), 1);
        assert_eq!(count(r"(ab)+c", b"ababc abc ab\n"), 2);
        assert_eq!(count(r"\bERROR\b", b"ERROR ERRORS xERROR ERROR.\n"), 2);
        assert_eq!(count(r"[^0-9]+", b"abc123def\n"), 2);
        assert_eq!(count(r"ERROR\s+\d+", b"ERROR 42 ERROR x ERROR 7\n"), 2);
        assert_eq!(count(r"(?:foo|bar)baz", b"foobaz barbaz quxbaz\n"), 2);
        assert!(Regex::new(r"(?=x)y", false).is_err());
        assert!(Regex::new(r"[a-", false).is_err());
        // leftmost-first alternation
        let re = Regex::new(r"a|ab", false).unwrap();
        assert_eq!(re.find_from(b"ab", 0), Some((0, 1)));
        let re = Regex::new(r"ab|a", false).unwrap();
        assert_eq!(re.find_from(b"ab", 0), Some((0, 2)));
        // no catastrophic backtracking
        let data = vec![b'a'; 100_000];
        let re = Regex::new(r"(a+)+b", false).unwrap();
        assert!(!re.is_match(&data));
    }

    #[test]
    fn context_and_binary() {
        let mut o = SearchOptions::new("WARN");
        o.before_context = 1;
        o.after_context = 1;
        o.line_number = true;
        assert_eq!(
            String::from_utf8(search_bytes(b"a\nb\nWARN\nc\nd\n", &o).output).unwrap(),
            "2-b\n3:WARN\n4-c\n"
        );
        let r = search_bytes(b"ERROR\0bin\n", &SearchOptions::new("ERROR"));
        assert!(String::from_utf8(r.output)
            .unwrap()
            .contains("binary file matches"));
        let mut o = SearchOptions::new("ERROR");
        o.binary_as_text = true;
        assert!(search_bytes(b"ERROR\0bin\n", &o)
            .output
            .starts_with(b"ERROR"));
    }

    #[test]
    fn glob_and_ignore() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "src/main.rs"));
        assert!(glob_match("**/*.rs", "src/main.rs"));
        assert!(glob_match("src/**", "src/a/b.rs"));
        assert!(glob_match("*.{rs,toml}", "Cargo.toml"));
        assert!(glob_match("[a-c]x", "bx"));
        assert!(!glob_match("[!a-c]x", "bx"));
    }

    #[test]
    #[allow(clippy::cloned_ref_to_slice_refs)]
    fn tree_search() {
        let root = std::env::temp_dir().join(format!("typedcaps-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join("ignored")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".gitignore"), "ignored/\n*.log\n!important.log\n").unwrap();
        std::fs::write(root.join("a.txt"), "ERROR a\n").unwrap();
        std::fs::write(root.join("sub/b.rs"), "ERROR b\n").unwrap();
        std::fs::write(root.join("ignored/c.txt"), "ERROR c\n").unwrap();
        std::fs::write(root.join("x.log"), "ERROR x\n").unwrap();
        std::fs::write(root.join("important.log"), "ERROR i\n").unwrap();
        std::fs::write(root.join(".hidden"), "ERROR h\n").unwrap();
        std::fs::write(root.join("bin.dat"), b"ERROR\0bin\n").unwrap();
        let mut o = SearchOptions::new("ERROR");
        o.line_number = true;
        let res = search_paths(&[root.clone()], &o).unwrap();
        let paths: Vec<String> = res
            .iter()
            .map(|r| {
                r.path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(paths, vec!["a.txt", "important.log", "sub/b.rs"]);
        // type filter
        o.types = vec!["rust".into()];
        let res = search_paths(&[root.clone()], &o).unwrap();
        assert_eq!(res.len(), 1);
        // hidden + no-ignore
        o.types.clear();
        o.hidden = true;
        o.respect_ignore = false;
        o.binary_as_text = true;
        let res = search_paths(&[root.clone()], &o).unwrap();
        assert_eq!(res.len(), 7);
        let _ = std::fs::remove_dir_all(&root);
    }
}
