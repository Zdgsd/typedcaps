//! General regular expressions: Thompson NFA compiled to a Pike VM.
//!
//! Linear time in the haystack length for every pattern (no
//! backtracking, so no catastrophic cases), leftmost-first match
//! semantics, byte-oriented. Supported: literals, `.` (any byte
//! except `\n`), classes `[a-z]` / `[^...]` with ranges and escapes,
//! `\d \w \s \D \W \S`, anchors `^ $ \A \z \b \B` (`^`/`$` are text anchors; no multiline flag), quantifiers
//! `* + ? {n} {n,} {n,m}` greedy and lazy (`*?` etc.), alternation
//! `|`, groups `(...)` and `(?:...)`, and escapes of punctuation
//! plus `\n \r \t`. Not supported: backreferences, look-around,
//! Unicode classes/properties, flags, named groups, capture
//! extraction (groups structure the pattern only).
//!
//! When the pattern has a required literal prefix, search first
//! locates candidate starts with the crate's memchr-anchored literal
//! search and runs the VM only at those starts; a required inner
//! literal acts as an existence prefilter. Otherwise the VM scans
//! with start-thread injection, still linear.
//!
//! ```
//! let re = typedcaps::fast::Regex::new(r"status=\d+").unwrap();
//! assert!(re.is_match(b"GET /x status=200 ok"));
//! assert_eq!(re.find(b"a status=404 b"), Some((2, 12)));
//! assert_eq!(re.count(b"status=200 status=404"), 2);
//! ```

use std::fmt;

/// Compile error: message plus byte offset in the pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexError {
    pub message: &'static str,
    pub offset: usize,
}

impl fmt::Display for RegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "regex error at {}: {}", self.offset, self.message)
    }
}
impl std::error::Error for RegexError {}

type Class = [u64; 4];

fn class_set(c: &mut Class, b: u8) {
    c[(b >> 6) as usize] |= 1u64 << (b & 63);
}
fn class_has(c: &Class, b: u8) -> bool {
    c[(b >> 6) as usize] >> (b & 63) & 1 == 1
}
fn class_single(b: u8) -> Class {
    let mut c = [0; 4];
    class_set(&mut c, b);
    c
}
fn class_range(lo: u8, hi: u8) -> Class {
    let mut c = [0; 4];
    for b in lo..=hi {
        class_set(&mut c, b);
    }
    c
}
fn class_union(a: &mut Class, b: &Class) {
    for (x, y) in a.iter_mut().zip(b) {
        *x |= y;
    }
}
fn class_negate(c: &mut Class) {
    for x in c.iter_mut() {
        *x = !*x;
    }
}
fn class_is_single(c: &Class) -> Option<u8> {
    let mut found = None;
    for (i, &w) in c.iter().enumerate() {
        if w != 0 {
            if w & (w - 1) != 0 || found.is_some() {
                return None;
            }
            found = Some((i as u8) * 64 + w.trailing_zeros() as u8);
        }
    }
    found
}

fn digit_class() -> Class {
    class_range(b'0', b'9')
}
fn word_class() -> Class {
    let mut c = class_range(b'a', b'z');
    class_union(&mut c, &class_range(b'A', b'Z'));
    class_union(&mut c, &digit_class());
    class_set(&mut c, b'_');
    c
}
fn space_class() -> Class {
    let mut c = [0; 4];
    for b in [b' ', b'\t', b'\n', b'\r', 0x0b, 0x0c] {
        class_set(&mut c, b);
    }
    c
}
fn dot_class() -> Class {
    let mut c = [!0; 4];
    c[0] &= !(1u64 << (b'\n' & 63));
    c
}
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[derive(Debug, Clone)]
enum Ast {
    Empty,
    Class(Class),
    Assert(Assert),
    Concat(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        node: Box<Ast>,
        min: u32,
        max: Option<u32>,
        greedy: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Assert {
    StartText,
    EndText,
    StartLine, // ^ : start of haystack (no multiline flag)
    EndLine,   // $ : end, or before a final \n
    WordB,
    NotWordB,
}

struct Parser<'a> {
    pat: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn err(&self, message: &'static str) -> RegexError {
        RegexError {
            message,
            offset: self.pos,
        }
    }
    fn peek(&self) -> Option<u8> {
        self.pat.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn parse_alt(&mut self) -> Result<Ast, RegexError> {
        let mut alts = vec![self.parse_concat()?];
        while self.peek() == Some(b'|') {
            self.pos += 1;
            alts.push(self.parse_concat()?);
        }
        if alts.len() == 1 {
            Ok(alts.pop().unwrap())
        } else {
            Ok(Ast::Alt(alts))
        }
    }

    fn parse_concat(&mut self) -> Result<Ast, RegexError> {
        let mut items = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            items.push(self.parse_repeat()?);
        }
        match items.len() {
            0 => Ok(Ast::Empty),
            1 => Ok(items.pop().unwrap()),
            _ => Ok(Ast::Concat(items)),
        }
    }

    fn parse_repeat(&mut self) -> Result<Ast, RegexError> {
        let atom = self.parse_atom()?;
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
            Some(b'{') => match self.try_parse_braces()? {
                Some(mm) => mm,
                None => return Ok(atom), // literal '{' handled as atom next round? no: treat as literal below
            },
            _ => return Ok(atom),
        };
        if matches!(atom, Ast::Assert(_)) {
            return Err(self.err("quantifier cannot follow an assertion"));
        }
        let greedy = if self.peek() == Some(b'?') {
            self.pos += 1;
            false
        } else {
            true
        };
        // Reject stacked quantifiers like a** (regex crate errors too).
        if matches!(self.peek(), Some(b'*' | b'+' | b'?')) {
            return Err(self.err("quantifier cannot follow a quantifier"));
        }
        Ok(Ast::Repeat {
            node: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    /// `{n}`, `{n,}`, `{n,m}`; Ok(None) if not a valid brace form
    /// (then `{` is a literal, matching common regex behaviour).
    fn try_parse_braces(&mut self) -> Result<Option<(u32, Option<u32>)>, RegexError> {
        let save = self.pos;
        self.pos += 1; // {
        let read_num = |p: &mut Self| -> Option<u32> {
            let start = p.pos;
            let mut v: u64 = 0;
            while let Some(b) = p.peek() {
                if !b.is_ascii_digit() {
                    break;
                }
                v = v * 10 + (b - b'0') as u64;
                if v > 100_000 {
                    return None;
                }
                p.pos += 1;
            }
            if p.pos == start {
                None
            } else {
                Some(v as u32)
            }
        };
        let min = match read_num(self) {
            Some(v) => v,
            None => {
                self.pos = save;
                return Ok(None);
            }
        };
        let max = match self.bump() {
            Some(b'}') => Some(min),
            Some(b',') => {
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    None
                } else {
                    match read_num(self) {
                        Some(v) if self.bump() == Some(b'}') => Some(v),
                        _ => {
                            self.pos = save;
                            return Ok(None);
                        }
                    }
                }
            }
            _ => {
                self.pos = save;
                return Ok(None);
            }
        };
        if let Some(m) = max {
            if m < min {
                return Err(self.err("repetition range min exceeds max"));
            }
        }
        if min > 10_000 || max.is_some_and(|m| m > 10_000) {
            return Err(self.err("repetition count too large (max 10000)"));
        }
        Ok(Some((min, max)))
    }

    fn parse_atom(&mut self) -> Result<Ast, RegexError> {
        match self.bump() {
            None => Err(self.err("unexpected end of pattern")),
            Some(b'(') => {
                if self.peek() == Some(b'?') {
                    // Only (?:...) supported.
                    if self.pat.get(self.pos + 1) == Some(&b':') {
                        self.pos += 2;
                    } else {
                        return Err(self.err("unsupported group syntax (only (?:...) )"));
                    }
                }
                let inner = self.parse_alt()?;
                if self.bump() != Some(b')') {
                    return Err(self.err("unclosed group"));
                }
                Ok(inner)
            }
            Some(b'[') => Ok(Ast::Class(self.parse_class()?)),
            Some(b'.') => Ok(Ast::Class(dot_class())),
            Some(b'^') => Ok(Ast::Assert(Assert::StartLine)),
            Some(b'$') => Ok(Ast::Assert(Assert::EndLine)),
            Some(b'\\') => self.parse_escape(),
            Some(b'*' | b'+' | b'?') => Err(self.err("quantifier without a preceding atom")),
            Some(b) => Ok(Ast::Class(class_single(b))),
        }
    }

    fn parse_escape(&mut self) -> Result<Ast, RegexError> {
        match self.bump() {
            None => Err(self.err("trailing backslash")),
            Some(b'd') => Ok(Ast::Class(digit_class())),
            Some(b'D') => Ok(Ast::Class(neg(digit_class()))),
            Some(b'w') => Ok(Ast::Class(word_class())),
            Some(b'W') => Ok(Ast::Class(neg(word_class()))),
            Some(b's') => Ok(Ast::Class(space_class())),
            Some(b'S') => Ok(Ast::Class(neg(space_class()))),
            Some(b'A') => Ok(Ast::Assert(Assert::StartText)),
            Some(b'z') => Ok(Ast::Assert(Assert::EndText)),
            Some(b'b') => Ok(Ast::Assert(Assert::WordB)),
            Some(b'B') => Ok(Ast::Assert(Assert::NotWordB)),
            Some(b'n') => Ok(Ast::Class(class_single(b'\n'))),
            Some(b'r') => Ok(Ast::Class(class_single(b'\r'))),
            Some(b't') => Ok(Ast::Class(class_single(b'\t'))),
            Some(b) if b.is_ascii_punctuation() || b == b' ' => Ok(Ast::Class(class_single(b))),
            Some(_) => Err(self.err("unsupported escape")),
        }
    }

    fn parse_class(&mut self) -> Result<Class, RegexError> {
        let mut negated = false;
        if self.peek() == Some(b'^') {
            negated = true;
            self.pos += 1;
        }
        let mut c: Class = [0; 4];
        let mut first = true;
        loop {
            let b = match self.peek() {
                None => return Err(self.err("unclosed character class")),
                Some(b']') if !first => {
                    self.pos += 1;
                    break;
                }
                Some(b) => b,
            };
            first = false;
            // Class escapes that expand to sets.
            if b == b'\\' {
                match self.pat.get(self.pos + 1).copied() {
                    Some(b'd') => {
                        self.pos += 2;
                        class_union(&mut c, &digit_class());
                        continue;
                    }
                    Some(b'w') => {
                        self.pos += 2;
                        class_union(&mut c, &word_class());
                        continue;
                    }
                    Some(b's') => {
                        self.pos += 2;
                        class_union(&mut c, &space_class());
                        continue;
                    }
                    Some(b'D') => {
                        self.pos += 2;
                        class_union(&mut c, &neg(digit_class()));
                        continue;
                    }
                    Some(b'W') => {
                        self.pos += 2;
                        class_union(&mut c, &neg(word_class()));
                        continue;
                    }
                    Some(b'S') => {
                        self.pos += 2;
                        class_union(&mut c, &neg(space_class()));
                        continue;
                    }
                    _ => {}
                }
            }
            let lo = self.class_char()?;
            // Range, unless '-' is last before ']'.
            if self.peek() == Some(b'-') && self.pat.get(self.pos + 1).is_some_and(|&n| n != b']') {
                self.pos += 1; // '-'
                let hi = self.class_char()?;
                if hi < lo {
                    return Err(self.err("character class range is reversed"));
                }
                class_union(&mut c, &class_range(lo, hi));
            } else {
                class_set(&mut c, lo);
            }
        }
        if negated {
            class_negate(&mut c);
        }
        Ok(c)
    }

    fn class_char(&mut self) -> Result<u8, RegexError> {
        match self.bump() {
            None => Err(self.err("unclosed character class")),
            Some(b'\\') => match self.bump() {
                Some(b'n') => Ok(b'\n'),
                Some(b'r') => Ok(b'\r'),
                Some(b't') => Ok(b'\t'),
                Some(b) if b.is_ascii_punctuation() || b == b' ' => Ok(b),
                _ => Err(self.err("unsupported escape in character class")),
            },
            Some(b) => Ok(b),
        }
    }
}

fn neg(mut c: Class) -> Class {
    class_negate(&mut c);
    c
}

// ---- NFA compilation -------------------------------------------------

#[derive(Debug, Clone)]
enum Inst {
    Class(Class, usize), // consume byte in class, go to pc
    Split(usize, usize), // prefer first
    Jmp(usize),
    Assert(Assert, usize),
    Match,
}

struct Compiler {
    prog: Vec<Inst>,
}

impl Compiler {
    fn emit(&mut self, inst: Inst) -> usize {
        self.prog.push(inst);
        self.prog.len() - 1
    }
    fn patch(&mut self, at: usize, to: usize) {
        match &mut self.prog[at] {
            Inst::Class(_, n) | Inst::Jmp(n) | Inst::Assert(_, n) => *n = to,
            Inst::Split(a, b) => {
                if *a == usize::MAX {
                    *a = to;
                }
                if *b == usize::MAX {
                    *b = to;
                }
            }
            Inst::Match => {}
        }
    }
    /// Compile `ast`; returns (start pc, dangling outs to patch).
    fn compile(&mut self, ast: &Ast) -> Result<(usize, Vec<usize>), RegexError> {
        match ast {
            Ast::Empty => {
                let pc = self.emit(Inst::Jmp(usize::MAX));
                Ok((pc, vec![pc]))
            }
            Ast::Class(c) => {
                let pc = self.emit(Inst::Class(*c, usize::MAX));
                Ok((pc, vec![pc]))
            }
            Ast::Assert(a) => {
                let pc = self.emit(Inst::Assert(*a, usize::MAX));
                Ok((pc, vec![pc]))
            }
            Ast::Concat(items) => {
                let mut start = None;
                let mut outs: Vec<usize> = Vec::new();
                for item in items {
                    let (s, o) = self.compile(item)?;
                    if start.is_none() {
                        start = Some(s);
                    }
                    for p in outs {
                        self.patch(p, s);
                    }
                    outs = o;
                }
                Ok((start.unwrap(), outs))
            }
            Ast::Alt(alts) => {
                let mut outs = Vec::new();
                let mut start = None;
                let mut prev_split: Option<usize> = None;
                for (i, alt) in alts.iter().enumerate() {
                    let (s, o) = self.compile(alt)?;
                    outs.extend(o);
                    if i == 0 {
                        start = Some(s);
                    }
                    if let Some(ps) = prev_split {
                        // second branch of previous split -> this alt
                        // (for >2 alts chain through a new split below)
                        if i + 1 < alts.len() {
                            let sp = self.emit(Inst::Split(s, usize::MAX));
                            if let Inst::Split(_, b) = &mut self.prog[ps] {
                                *b = sp;
                            }
                            prev_split = Some(sp);
                            continue;
                        } else if let Inst::Split(_, b) = &mut self.prog[ps] {
                            *b = s;
                        }
                    }
                    if i + 1 < alts.len() && prev_split.is_none() {
                        let sp = self.emit(Inst::Split(s, usize::MAX));
                        start = Some(sp);
                        prev_split = Some(sp);
                    }
                }
                Ok((start.unwrap(), outs))
            }
            Ast::Repeat {
                node,
                min,
                max,
                greedy,
            } => self.compile_repeat(node, *min, *max, *greedy),
        }
    }

    fn compile_repeat(
        &mut self,
        node: &Ast,
        min: u32,
        max: Option<u32>,
        greedy: bool,
    ) -> Result<(usize, Vec<usize>), RegexError> {
        if self.prog.len() > 200_000 {
            return Err(RegexError {
                message: "compiled program too large",
                offset: 0,
            });
        }
        // Mandatory copies.
        let mut start: Option<usize> = None;
        let mut outs: Vec<usize> = Vec::new();
        for _ in 0..min {
            let (s, o) = self.compile(node)?;
            if start.is_none() {
                start = Some(s);
            }
            for p in outs {
                self.patch(p, s);
            }
            outs = o;
        }
        match max {
            None => {
                // Star over one more copy: split -> body -> split.
                let sp = self.emit(Inst::Split(usize::MAX, usize::MAX));
                let (s, o) = self.compile(node)?;
                for p in &o {
                    self.patch(*p, sp);
                }
                if greedy {
                    self.prog[sp] = Inst::Split(s, usize::MAX);
                } else {
                    self.prog[sp] = Inst::Split(usize::MAX, s);
                }
                match start {
                    None => Ok((sp, vec![sp])),
                    Some(st) => {
                        for p in outs {
                            self.patch(p, sp);
                        }
                        Ok((st, vec![sp]))
                    }
                }
            }
            Some(m) => {
                // (m-min) optional copies, each guarded by a split.
                // Outs accumulate: every split is also an exit.
                let mut exits: Vec<usize> = Vec::new();
                for _ in min..m {
                    let sp = self.emit(Inst::Split(usize::MAX, usize::MAX));
                    let (s, o) = self.compile(node)?;
                    if greedy {
                        self.prog[sp] = Inst::Split(s, usize::MAX);
                    } else {
                        self.prog[sp] = Inst::Split(usize::MAX, s);
                    }
                    exits.push(sp);
                    match start {
                        None => start = Some(sp),
                        Some(_) => {
                            for p in outs {
                                self.patch(p, sp);
                            }
                        }
                    }
                    outs = o;
                }
                exits.extend(outs);
                match start {
                    // min==max==0: matches empty.
                    None => {
                        let pc = self.emit(Inst::Jmp(usize::MAX));
                        Ok((pc, vec![pc]))
                    }
                    Some(st) => Ok((st, exits)),
                }
            }
        }
    }
}

fn patch_outs(prog: &mut [Inst], outs: &[usize], to: usize) {
    for &p in outs {
        match &mut prog[p] {
            Inst::Class(_, n) | Inst::Jmp(n) | Inst::Assert(_, n) => *n = to,
            Inst::Split(a, b) => {
                if *a == usize::MAX {
                    *a = to;
                }
                if *b == usize::MAX {
                    *b = to;
                }
            }
            Inst::Match => {}
        }
    }
}

// ---- Required-literal analysis ---------------------------------------

/// Longest literal run that must appear in every match, plus whether
/// a literal run is a prefix of every match (with its byte length).
fn required_literals(ast: &Ast) -> (Vec<u8>, Vec<u8>) {
    fn literal_run(ast: &Ast, out: &mut Vec<u8>) -> bool {
        // Append literal bytes if ast is exactly literal; false if not.
        match ast {
            Ast::Class(c) => match class_is_single(c) {
                Some(b) => {
                    out.push(b);
                    true
                }
                None => false,
            },
            Ast::Concat(items) => {
                let save = out.len();
                for it in items {
                    if !literal_run(it, out) {
                        out.truncate(save);
                        return false;
                    }
                }
                true
            }
            Ast::Repeat { node, min, max, .. } if *min >= 1 && *max == Some(*min) => {
                let mut one = Vec::new();
                if literal_run(node, &mut one) {
                    for _ in 0..*min {
                        out.extend_from_slice(&one);
                    }
                    true
                } else {
                    false
                }
            }
            Ast::Empty => true,
            _ => false,
        }
    }
    fn longest_required(ast: &Ast) -> Vec<u8> {
        match ast {
            Ast::Concat(items) => {
                let mut best: Vec<u8> = Vec::new();
                let mut run: Vec<u8> = Vec::new();
                for it in items {
                    let mut lit = Vec::new();
                    if let Ast::Repeat { node, min, max, .. } = it {
                        if *min >= 1 && *max != Some(*min) {
                            let mut one = Vec::new();
                            if literal_run(node, &mut one) {
                                for _ in 0..*min {
                                    run.extend_from_slice(&one);
                                }
                            }
                            if run.len() > best.len() {
                                best = std::mem::take(&mut run);
                            } else {
                                run.clear();
                            }
                            continue;
                        }
                    }
                    if literal_run(it, &mut lit) {
                        run.extend_from_slice(&lit);
                    } else {
                        if run.len() > best.len() {
                            best = std::mem::take(&mut run);
                        } else {
                            run.clear();
                        }
                        let inner = longest_required(it);
                        if inner.len() > best.len() {
                            best = inner;
                        }
                    }
                }
                if run.len() > best.len() {
                    best = run;
                }
                best
            }
            Ast::Repeat { node, min, .. } if *min >= 1 => longest_required(node),
            Ast::Class(c) => class_is_single(c).map(|b| vec![b]).unwrap_or_default(),
            _ => Vec::new(),
        }
    }
    fn prefix_literal(ast: &Ast) -> Vec<u8> {
        match ast {
            Ast::Concat(items) => {
                let mut out = Vec::new();
                for it in items {
                    match it {
                        Ast::Assert(_) => continue,
                        Ast::Repeat { node, min, .. } if *min >= 1 => {
                            let mut one = Vec::new();
                            if literal_run(node, &mut one) {
                                for _ in 0..*min {
                                    out.extend_from_slice(&one);
                                }
                            }
                            break;
                        }
                        _ => {
                            let mut lit = Vec::new();
                            if literal_run(it, &mut lit) {
                                out.extend_from_slice(&lit);
                            } else {
                                break;
                            }
                        }
                    }
                }
                out
            }
            _ => {
                let mut out = Vec::new();
                if literal_run(ast, &mut out) {
                    out
                } else {
                    Vec::new()
                }
            }
        }
    }
    (prefix_literal(ast), longest_required(ast))
}

fn anchored_at_start(ast: &Ast) -> bool {
    match ast {
        Ast::Assert(Assert::StartText | Assert::StartLine) => true,
        Ast::Concat(items) => items.first().is_some_and(anchored_at_start),
        _ => false,
    }
}

/// (min, max) consumed length; max None = unbounded.
fn ast_len(ast: &Ast) -> (usize, Option<usize>) {
    match ast {
        Ast::Empty | Ast::Assert(_) => (0, Some(0)),
        Ast::Class(_) => (1, Some(1)),
        Ast::Concat(items) => {
            let mut min = 0usize;
            let mut max = Some(0usize);
            for it in items {
                let (a, b) = ast_len(it);
                min += a;
                max = match (max, b) {
                    (Some(x), Some(y)) => Some(x + y),
                    _ => None,
                };
            }
            (min, max)
        }
        Ast::Alt(alts) => {
            let mut min = usize::MAX;
            let mut max = Some(0usize);
            for a in alts {
                let (x, y) = ast_len(a);
                min = min.min(x);
                max = match (max, y) {
                    (Some(m), Some(y)) => Some(m.max(y)),
                    _ => None,
                };
            }
            (min, max)
        }
        Ast::Repeat { node, min, max, .. } => {
            let (a, b) = ast_len(node);
            (
                a * (*min as usize),
                match (max, b) {
                    (Some(m), Some(b)) => Some(b * (*m as usize)),
                    (Some(0), _) => Some(0),
                    _ => None,
                },
            )
        }
    }
}

/// Possible first consumed bytes; None if the pattern can match
/// empty or the set is (nearly) all bytes.
fn first_set(ast: &Ast) -> Option<Class> {
    fn collect(ast: &Ast, out: &mut Class) -> bool {
        // Returns true if ast can match empty (continue past it).
        match ast {
            Ast::Empty | Ast::Assert(_) => true,
            Ast::Class(c) => {
                class_union(out, c);
                false
            }
            Ast::Concat(items) => {
                for it in items {
                    if !collect(it, out) {
                        return false;
                    }
                }
                true
            }
            Ast::Alt(alts) => {
                let mut empty = false;
                for a in alts {
                    if collect(a, out) {
                        empty = true;
                    }
                }
                empty
            }
            Ast::Repeat { node, min, .. } => {
                let inner_empty = collect(node, out);
                *min == 0 || inner_empty
            }
        }
    }
    let mut c: Class = [0; 4];
    if collect(ast, &mut c) {
        return None;
    }
    let bits: u32 = c.iter().map(|w| w.count_ones()).sum();
    if bits == 0 || bits > 200 {
        None
    } else {
        Some(c)
    }
}

/// Longest required literal with its (min, max) offset in a match;
/// max None = unbounded offset.
fn required_literal_offset(ast: &Ast) -> (Vec<u8>, usize, Option<usize>) {
    fn exact_literal(ast: &Ast, out: &mut Vec<u8>) -> bool {
        match ast {
            Ast::Class(c) => match class_is_single(c) {
                Some(b) => {
                    out.push(b);
                    true
                }
                None => false,
            },
            Ast::Concat(items) => {
                let save = out.len();
                for it in items {
                    if !exact_literal(it, out) {
                        out.truncate(save);
                        return false;
                    }
                }
                true
            }
            Ast::Repeat { node, min, max, .. } if *max == Some(*min) => {
                let mut one = Vec::new();
                if exact_literal(node, &mut one) {
                    for _ in 0..*min {
                        out.extend_from_slice(&one);
                    }
                    true
                } else {
                    false
                }
            }
            Ast::Empty => true,
            _ => false,
        }
    }
    fn walk(
        ast: &Ast,
        min_off: usize,
        max_off: Option<usize>,
        best: &mut (Vec<u8>, usize, Option<usize>),
    ) {
        match ast {
            Ast::Concat(items) => {
                let (mut mn, mut mx) = (min_off, max_off);
                let mut run: Vec<u8> = Vec::new();
                let mut run_off = (mn, mx);
                for it in items {
                    let mut lit = Vec::new();
                    if exact_literal(it, &mut lit) && !lit.is_empty() {
                        if run.is_empty() {
                            run_off = (mn, mx);
                        }
                        run.extend_from_slice(&lit);
                    } else {
                        if run.len() > best.0.len() {
                            *best = (std::mem::take(&mut run), run_off.0, run_off.1);
                        } else {
                            run.clear();
                        }
                        walk(it, mn, mx, best);
                    }
                    let (a, b) = ast_len(it);
                    mn += a;
                    mx = match (mx, b) {
                        (Some(x), Some(y)) => Some(x + y),
                        _ => None,
                    };
                }
                if run.len() > best.0.len() {
                    *best = (run, run_off.0, run_off.1);
                }
            }
            Ast::Repeat { node, min, .. } if *min >= 1 => {
                // First copy is required at this offset; a literal
                // node repeated min times is a required run.
                let mut lit = Vec::new();
                if exact_literal(node, &mut lit) && !lit.is_empty() {
                    let mut run = Vec::new();
                    for _ in 0..*min {
                        run.extend_from_slice(&lit);
                    }
                    if run.len() > best.0.len() {
                        *best = (run, min_off, max_off);
                    }
                } else {
                    walk(node, min_off, max_off, best);
                }
            }
            Ast::Class(c) => {
                if let Some(b) = class_is_single(c) {
                    if best.0.is_empty() {
                        *best = (vec![b], min_off, max_off);
                    }
                }
            }
            _ => {}
        }
    }
    let mut best = (Vec::new(), 0, Some(0));
    walk(ast, 0, Some(0), &mut best);
    best
}

// ---- Public API --------------------------------------------------------

/// A compiled regular expression. Compile once, search many times.
#[derive(Debug, Clone)]
pub struct Regex {
    prog: Vec<Inst>,
    start: usize,
    prefix: Vec<u8>,                 // literal every match starts with (may be empty)
    required: Vec<u8>,               // longest literal every match contains
    req_off: (usize, Option<usize>), // offset range of `required`
    first: Option<Class>,            // possible first bytes
    alt_literals: Vec<Vec<u8>>,      // set when pattern is literal alternation
    anchored: bool,
}

impl Regex {
    pub fn new(pattern: &str) -> Result<Regex, RegexError> {
        Self::from_bytes(pattern.as_bytes())
    }

    pub fn from_bytes(pattern: &[u8]) -> Result<Regex, RegexError> {
        let mut parser = Parser {
            pat: pattern,
            pos: 0,
        };
        let ast = parser.parse_alt()?;
        if parser.pos != pattern.len() {
            return Err(parser.err("unexpected trailing characters (unmatched ')')"));
        }
        let (prefix, _) = required_literals(&ast);
        let (required, req_min, req_max) = required_literal_offset(&ast);
        let first = first_set(&ast);
        let alt_literals = match &ast {
            Ast::Alt(alts) => {
                let mut lits = Vec::new();
                let mut ok = true;
                for a in alts {
                    let mut lit = Vec::new();
                    // exact literal via required-literal helper shape
                    fn exact(ast: &Ast, out: &mut Vec<u8>) -> bool {
                        match ast {
                            Ast::Class(c) => match class_is_single(c) {
                                Some(b) => {
                                    out.push(b);
                                    true
                                }
                                None => false,
                            },
                            Ast::Concat(items) => items.iter().all(|i| exact(i, out)),
                            Ast::Empty => true,
                            _ => false,
                        }
                    }
                    if exact(a, &mut lit) && !lit.is_empty() {
                        lits.push(lit);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    lits
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        let anchored = anchored_at_start(&ast);
        let mut compiler = Compiler { prog: Vec::new() };
        let (start, outs) = compiler.compile(&ast)?;
        let m = compiler.emit(Inst::Match);
        patch_outs(&mut compiler.prog, &outs, m);
        Ok(Regex {
            prog: compiler.prog,
            start,
            prefix,
            required,
            req_off: (req_min, req_max),
            first,
            alt_literals,
            anchored,
        })
    }

    pub fn is_match(&self, haystack: &[u8]) -> bool {
        self.find_from(haystack, 0).is_some()
    }

    /// Leftmost-first match span `(start, end)`, byte offsets.
    pub fn find(&self, haystack: &[u8]) -> Option<(usize, usize)> {
        self.find_from(haystack, 0)
    }

    /// Number of non-overlapping matches (empty matches advance by
    /// one byte, as in common regex engines).
    pub fn count(&self, haystack: &[u8]) -> u64 {
        let mut vm = Vm::new(&self.prog);
        if !self.alt_literals.is_empty() {
            // Single scan over first bytes; check literals in order.
            let mut firsts: Class = [0; 4];
            for lit in &self.alt_literals {
                class_set(&mut firsts, lit[0]);
            }
            let mut n = 0u64;
            let mut pos = 0usize;
            while pos < haystack.len() {
                match haystack[pos..].iter().position(|&b| class_has(&firsts, b)) {
                    Some(off) => {
                        let cand = pos + off;
                        let mut matched = None;
                        for lit in &self.alt_literals {
                            if haystack[cand..].starts_with(lit) {
                                matched = Some(lit.len());
                                break;
                            }
                        }
                        match matched {
                            Some(len) => {
                                n += 1;
                                pos = cand + len;
                            }
                            None => pos = cand + 1,
                        }
                    }
                    None => break,
                }
            }
            return n;
        }
        if !self.anchored && self.prefix.len() >= 2 {
            // Single candidate pass (no per-match search restart).
            let mut n = 0u64;
            let mut pos = 0usize;
            let mut next_allowed = 0usize;
            while let Some(i) = super::find_substring(haystack, &self.prefix, pos) {
                if i >= next_allowed {
                    if let Some(e) = self.run_anchored(haystack, i, &mut vm) {
                        n += 1;
                        next_allowed = if e > i { e } else { e + 1 };
                    }
                }
                pos = i + 1;
            }
            return n;
        }
        let mut n = 0u64;
        let mut pos = 0usize;
        while pos <= haystack.len() {
            match self.find_from_vm(haystack, pos, &mut vm) {
                Some((s, e)) => {
                    n += 1;
                    pos = if e > s { e } else { e + 1 };
                }
                None => break,
            }
        }
        n
    }

    pub fn find_from(&self, haystack: &[u8], from: usize) -> Option<(usize, usize)> {
        let mut vm = Vm::new(&self.prog);
        self.find_from_vm(haystack, from, &mut vm)
    }

    fn find_from_vm(
        &self,
        haystack: &[u8],
        from: usize,
        vm: &mut Vm<'_>,
    ) -> Option<(usize, usize)> {
        if from > haystack.len() {
            return None;
        }
        if self.anchored {
            if from > 0 {
                return None;
            }
            return self.run_anchored(haystack, 0, vm).map(|e| (0, e));
        }
        if !self.alt_literals.is_empty() {
            let mut best: Option<(usize, usize)> = None;
            for lit in &self.alt_literals {
                if let Some(i) = super::find_substring(haystack, lit, from) {
                    let cand = (i, i + lit.len());
                    if best.map_or(true, |(bs, _)| cand.0 < bs) {
                        best = Some(cand);
                    }
                }
            }
            return best;
        }
        if self.prefix.len() >= 2 {
            let mut pos = from;
            while let Some(i) = super::find_substring(haystack, &self.prefix, pos) {
                if let Some(e) = self.run_anchored(haystack, i, vm) {
                    return Some((i, e));
                }
                pos = i + 1;
            }
            return None;
        }
        // Required literal at a bounded offset: candidate starts are
        // literal occurrences shifted back by the offset range.
        if self.required.len() >= 2 {
            if let Some(max_off) = self.req_off.1 {
                if max_off - self.req_off.0 <= 16 {
                    let mut pos = from + self.req_off.0;
                    let mut tried_up_to: Option<usize> = None;
                    while let Some(i) = super::find_substring(haystack, &self.required, pos) {
                        let lo = i.saturating_sub(max_off).max(from);
                        let hi = i.saturating_sub(self.req_off.0);
                        for cand in lo..=hi {
                            if tried_up_to.is_some_and(|t| cand <= t) {
                                continue;
                            }
                            tried_up_to = Some(cand);
                            if let Some(e) = self.run_anchored(haystack, cand, vm) {
                                return Some((cand, e));
                            }
                        }
                        pos = i + 1;
                    }
                    return None;
                }
            }
            super::find_substring(haystack, &self.required, from)?;
        } else if !self.required.is_empty()
            && super::find_substring(haystack, &self.required, from).is_none()
        {
            return None;
        }
        // First-byte-set candidates.
        if let Some(first) = &self.first {
            let mut pos = from;
            while pos < haystack.len() {
                {
                    let off = haystack[pos..].iter().position(|&b| class_has(first, b))?;
                    let cand = pos + off;
                    if let Some(e) = self.run_anchored(haystack, cand, vm) {
                        return Some((cand, e));
                    }
                    pos = cand + 1;
                }
            }
            return None;
        }
        self.run_search(haystack, from, vm)
    }

    /// Pike VM anchored at `start`; returns match end if matched.
    fn run_anchored(&self, hay: &[u8], start: usize, vm: &mut Vm<'_>) -> Option<usize> {
        // Fast path: follow a single thread while the program is a
        // straight line of classes/assertions (no split). Most
        // literal/class-chain patterns never leave this path.
        let mut pc = self.start;
        let mut pos = start;
        'fast: loop {
            // Epsilon closure of a single pc.
            loop {
                match &self.prog[pc] {
                    Inst::Jmp(to) => pc = *to,
                    Inst::Assert(a, to) => {
                        if vm.assert_ok(*a, hay, pos) {
                            pc = *to;
                        } else {
                            return None;
                        }
                    }
                    Inst::Match => return Some(pos),
                    Inst::Class(..) => break,
                    Inst::Split(..) => break 'fast,
                }
            }
            if let Inst::Class(c, to) = &self.prog[pc] {
                if pos < hay.len() && class_has(c, hay[pos]) {
                    pc = *to;
                    pos += 1;
                } else {
                    return None;
                }
            }
        }
        vm.reset();
        vm.add_thread(pc, hay, pos);
        let mut matched: Option<usize> = None;
        loop {
            // Highest-priority Match thread cuts lower threads.
            if let Some(idx) = vm
                .clist
                .iter()
                .position(|&pc| matches!(self.prog[pc], Inst::Match))
            {
                matched = Some(pos);
                vm.clist.truncate(idx);
                if vm.clist.is_empty() {
                    break;
                }
            }
            if pos >= hay.len() || vm.clist.is_empty() {
                break;
            }
            vm.step(hay, pos);
            pos += 1;
        }
        matched
    }

    /// Unanchored Pike VM: inject a start thread at each position
    /// (lowest priority) until a match is found; then only
    /// higher-priority threads may extend it. Linear time.
    fn run_search(&self, hay: &[u8], from: usize, vm: &mut Vm<'_>) -> Option<(usize, usize)> {
        vm.reset();
        let mut matched: Option<(usize, usize)> = None;
        let mut pos = from;
        loop {
            if matched.is_none() {
                vm.add_thread_from(self.start, hay, pos, pos);
            }
            if let Some(idx) = vm
                .clist
                .iter()
                .position(|&pc| matches!(self.prog[pc], Inst::Match))
            {
                let s = vm.starts[idx];
                matched = Some((s, pos));
                vm.clist.truncate(idx);
                vm.starts.truncate(idx);
                if vm.clist.is_empty() {
                    break;
                }
            }
            if pos >= hay.len() {
                break;
            }
            if vm.clist.is_empty() && matched.is_some() {
                break;
            }
            vm.step(hay, pos);
            pos += 1;
        }
        matched
    }
}

struct Vm<'p> {
    prog: &'p [Inst],
    clist: Vec<usize>,
    starts: Vec<usize>,
    nlist: Vec<usize>,
    nstarts: Vec<usize>,
    seen: Vec<u32>,
    epoch: u32,
    stack: Vec<usize>,
}

impl<'p> Vm<'p> {
    fn new(prog: &'p [Inst]) -> Self {
        Vm {
            prog,
            clist: Vec::new(),
            starts: Vec::new(),
            nlist: Vec::new(),
            nstarts: Vec::new(),
            seen: vec![0; prog.len()],
            epoch: 1,
            stack: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.clist.clear();
        self.starts.clear();
        self.nlist.clear();
        self.nstarts.clear();
        self.stack.clear();
        self.epoch += 1;
        if self.epoch == u32::MAX {
            self.seen.iter_mut().for_each(|s| *s = 0);
            self.epoch = 1;
        }
    }

    fn assert_ok(&self, a: Assert, hay: &[u8], pos: usize) -> bool {
        match a {
            Assert::StartText | Assert::StartLine => pos == 0,
            Assert::EndText => pos == hay.len(),
            Assert::EndLine => pos == hay.len(),
            Assert::WordB | Assert::NotWordB => {
                let before = pos > 0 && is_word(hay[pos - 1]);
                let after = pos < hay.len() && is_word(hay[pos]);
                (before != after) == (a == Assert::WordB)
            }
        }
    }

    /// Epsilon closure: add pc and everything reachable without
    /// consuming input, in priority order, to clist.
    fn add_thread(&mut self, pc: usize, hay: &[u8], pos: usize) {
        self.add_thread_from(pc, hay, pos, pos);
    }

    fn add_thread_from(&mut self, pc: usize, hay: &[u8], pos: usize, start: usize) {
        // Iterative DFS preserving priority (push reversed).
        // Reused scratch stack: no allocation in the scan loop.
        let base = self.stack.len();
        self.stack.push(pc);
        while self.stack.len() > base {
            let pc = self.stack.pop().unwrap();
            if self.seen[pc] == self.epoch {
                continue;
            }
            self.seen[pc] = self.epoch;
            match &self.prog[pc] {
                Inst::Jmp(to) => self.stack.push(*to),
                Inst::Split(a, b) => {
                    self.stack.push(*b);
                    self.stack.push(*a);
                }
                Inst::Assert(a, to) => {
                    if self.assert_ok(*a, hay, pos) {
                        self.stack.push(*to);
                    }
                }
                Inst::Class(..) | Inst::Match => {
                    self.clist.push(pc);
                    self.starts.push(start);
                }
            }
        }
    }

    /// Consume hay[pos]: build nlist from clist, swap.
    fn step(&mut self, hay: &[u8], pos: usize) {
        self.epoch += 1;
        if self.epoch == u32::MAX {
            self.seen.iter_mut().for_each(|s| *s = 0);
            self.epoch = 1;
        }
        let byte = hay[pos];
        // Build into nlist via a temporary swap of targets: reuse
        // add_thread_from by swapping clist<->nlist first.
        std::mem::swap(&mut self.clist, &mut self.nlist);
        std::mem::swap(&mut self.starts, &mut self.nstarts);
        self.clist.clear();
        self.starts.clear();
        // Iterate the old list by index (capacities are retained).
        for i in 0..self.nlist.len() {
            let pc = self.nlist[i];
            if let Inst::Class(c, to) = &self.prog[pc] {
                if class_has(c, byte) {
                    let (to, s) = (*to, self.nstarts[i]);
                    self.add_thread_from(to, hay, pos + 1, s);
                }
            }
        }
        self.nlist.clear();
        self.nstarts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pat: &str, hay: &[u8]) -> Option<(usize, usize)> {
        Regex::new(pat).unwrap().find(hay)
    }

    #[test]
    fn literals_and_dot() {
        assert_eq!(m("ERROR", b"xxERRORyy"), Some((2, 7)));
        assert_eq!(m("a.c", b"abc"), Some((0, 3)));
        assert_eq!(m("a.c", b"a\nc"), None);
        assert_eq!(m("", b"abc"), Some((0, 0)));
    }

    #[test]
    fn classes_and_escapes() {
        assert_eq!(m("[a-z]+", b"123abc456"), Some((3, 6)));
        assert_eq!(m("[^a-z]+", b"abc123"), Some((3, 6)));
        assert_eq!(m(r"\d+", b"ab123cd"), Some((2, 5)));
        assert_eq!(m(r"\D+", b"123ab"), Some((3, 5)));
        assert_eq!(m(r"\w+", b"  hi_1 !"), Some((2, 6)));
        assert_eq!(m(r"\s+", b"a \t b"), Some((1, 4)));
        assert_eq!(m(r"[\d.]+", b"x1.5y"), Some((1, 4)));
        assert_eq!(m("[]a]+", b"b]a]c"), Some((1, 4)));
        assert_eq!(m("[a-]+", b"ba-a"), Some((1, 4)));
        assert_eq!(m(r"a\.b", b"a.b"), Some((0, 3)));
        assert_eq!(m(r"a\.b", b"axb"), None);
    }

    #[test]
    fn quantifiers_greedy_lazy() {
        assert_eq!(m("a*", b"aaa"), Some((0, 3)));
        assert_eq!(m("a*?", b"aaa"), Some((0, 0)));
        assert_eq!(m("a+?", b"aaa"), Some((0, 1)));
        assert_eq!(m("<.*>", b"<a><b>"), Some((0, 6)));
        assert_eq!(m("<.*?>", b"<a><b>"), Some((0, 3)));
        assert_eq!(m("ab?c", b"ac"), Some((0, 2)));
        assert_eq!(m("a{2,3}", b"aaaa"), Some((0, 3)));
        assert_eq!(m("a{2,3}?", b"aaaa"), Some((0, 2)));
        assert_eq!(m("a{2}", b"a"), None);
        assert_eq!(m("a{2,}", b"aaaa"), Some((0, 4)));
        assert_eq!(m("(ab){2}", b"xababy"), Some((1, 5)));
        assert_eq!(m("a{0}", b"a"), Some((0, 0)));
    }

    #[test]
    fn alternation_groups() {
        assert_eq!(m("cat|dog", b"hotdog"), Some((3, 6)));
        assert_eq!(m("(foo|foobar)", b"foobar"), Some((0, 3))); // leftmost-first
        assert_eq!(m("(?:ab)+c", b"ababc"), Some((0, 5)));
        assert_eq!(m("a(b|c)d", b"acd"), Some((0, 3)));
        assert_eq!(m("(a|b|c)*d", b"abcabd"), Some((0, 6)));
        assert_eq!(m("x|", b"y"), Some((0, 0)));
    }

    #[test]
    fn anchors_boundaries() {
        assert_eq!(m("^abc", b"abcdef"), Some((0, 3)));
        assert_eq!(m("^abc", b"xabc"), None);
        assert_eq!(m("abc$", b"xabc"), Some((1, 4)));
        assert_eq!(m("abc$", b"abc\n"), None);
        assert_eq!(m(r"abc\z", b"abc\n"), None);
        assert_eq!(m(r"\bword\b", b"a word here"), Some((2, 6)));
        assert_eq!(m(r"\bword\b", b"swordfish"), None);
        assert_eq!(m(r"\Bord", b"word"), Some((1, 4)));
    }

    #[test]
    fn count_and_empty() {
        assert_eq!(Regex::new(r"\d+").unwrap().count(b"a1 b22 c333"), 3);
        assert_eq!(Regex::new("a*").unwrap().count(b"baa"), 3); // "", "aa", ""
        assert_eq!(Regex::new("ERROR").unwrap().count(b"ERROR ERROR"), 2);
        assert_eq!(Regex::new("zz").unwrap().count(b"abc"), 0);
    }

    #[test]
    fn no_catastrophic_backtracking() {
        // Classic exponential case for backtrackers; Pike VM is linear.
        let hay = vec![b'a'; 5_000];
        let re = Regex::new("(a+)+$").unwrap();
        assert!(re.is_match(&hay));
        let mut hay2 = hay.clone();
        hay2.push(b'b');
        assert!(!re.is_match(&hay2));
        let re2 = Regex::new("(a|aa)+$").unwrap();
        assert!(!re2.is_match(&hay2));
    }

    #[test]
    fn errors() {
        for pat in [
            "(abc", "[abc", "a**", "*a", r"\y", "(?=a)", "a{3,2}", "[z-a]", "a\\",
        ] {
            assert!(Regex::new(pat).is_err(), "expected error: {pat}");
        }
        // Literal brace when not a valid repetition form.
        assert_eq!(m("a{", b"a{"), Some((0, 2)));
        assert_eq!(m("a{,3}", b"a{,3}"), Some((0, 5)));
    }

    #[test]
    fn realistic_patterns() {
        assert_eq!(m(r"status=\d{3}", b"GET / status=404 ms=3"), Some((6, 16)));
        assert_eq!(
            m(r"[A-Z][a-z]+ [A-Z][a-z]+", b"hi John Smith !"),
            Some((3, 13))
        );
        assert_eq!(m(r"\d{4}-\d{2}-\d{2}", b"on 2026-12-28 ok"), Some((3, 13)));
        assert_eq!(m(r"ERROR|WARN|FATAL", b"xx WARN yy"), Some((3, 7)));
        assert_eq!(m(r".*ERROR.*", b"a ERROR b"), Some((0, 9)));
    }
}
