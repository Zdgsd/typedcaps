//! typedcaps — Typed capabilities for Rust: declare what a function
//! needs, prove what it does. Blood-inspired language features in
//! plain Rust, using only `macro_rules!` and types. Zero dependencies,
//! zero external crates, works offline in any Cargo project:
//!
//! ```toml
//! [dependencies]
//! typedcaps = "0.1"
//! ```
//!
//! Features:
//!
//! 1. **Effects / capabilities** — zero-sized token types ([`Fs`],
//!    [`Clock`], [`Host`], [`Net`], [`Env`]). A function declares what it
//!    needs with [`needs!`]; the caller must hold the tokens, which are
//!    only minted inside a [`provide!`] scope. Calling a `needs Fs`
//!    function without an `Fs` token is a compile error (missing
//!    argument), as is passing the wrong token (type mismatch). See
//!    `compile_fail/` + `check_compile_fail.sh` for the proof.
//! 2. **Refinement types** — [`refinement!`] generates a newtype whose
//!    only constructors check a predicate; [`refinement_const!`] adds
//!    compile-time (const) validation of literals.
//! 3. **Property tests** — [`prop_test!`] generates a `#[test]` that runs
//!    a property over deterministic seeds and, on failure, shrinks the
//!    input and reports the smallest failing seed and shrunk input.
//! 4. **Strict typestate mode** ([`strict`], opt-in) —
//!    unforgeable scoped tokens, `unsafe`-only minting,
//!    typestate `provide`, branded lifetimes, attenuation,
//!    revocation; undeclared use is E0277. Sugar:
//!    [`strict_needs!`]. Seatbelt tooling (`typedcaps-check
//!    --seatbelt` + `seatbelt/clippy.toml`) closes the ambient
//!    `std` gap for cooperative code. Not a sandbox.
//! 5. **View aliases** — [`View`], [`ViewStr`], [`ViewSlice`] etc. are
//!    plain type aliases for references, so call sites write no
//!    lifetimes (signatures still name `'a` once — see [`longer`]).
//!
//! # Honest limits vs. real Blood
//!
//! This is an emulation, not the language. In particular:
//!
//! * **No transitive effect inference.** If `f` calls a `needs Fs`
//!   function, nothing forces `f` to declare `needs Fs` itself — it only
//!   needs to *hold* an `Fs` token somehow, and `provide!` can mint one
//!   anywhere. Effects are explicit parameters, not an inferred,
//!   checked effect row.
//! * **Macros cannot police function bodies.** A function with no
//!   declared needs can still call `std::fs::read` directly. The token
//!   is a convention the compiler enforces at the *call boundary* only.
//! * **Crate-root tokens are copyable and escapable.** They are
//!   `Copy` ZSTs; once granted inside `provide!`, a token can be
//!   duplicated, stored, or returned out of the scope. The opt-in
//!   [`strict`] mode is the answer where that matters:
//!   unforgeable, branded, scoped, attenuable, revocable — still
//!   not a sandbox (ambient safe `std` bypasses any token; the
//!   seatbelt + `forbid(unsafe_code)` + dep/build audit are
//!   load-bearing premises, stated in [`strict`]).
//! * **Verification is bounded.** [`verify!`] model-checks finite
//!   declared-action models and [`prop_test!`] samples seeds; neither
//!   proves arbitrary program properties. Refinements are runtime
//!   checks at construction (plus const-eval for literals via
//!   [`refinement_const!`]); the compiler does not prove predicates,
//!   discharge proof obligations, or check that e.g. `Month::get() + 1`
//!   stays in range. Property tests sample seeds; they do not prove.
//! * **Overflow is not trapped by default.** Arithmetic on the inner
//!   value follows normal Rust semantics (debug panic / release wrap);
//!   nothing here changes that.
//! * **Macro syntax limits.** `needs!` argument types containing
//!   top-level commas (e.g. `HashMap<K, V>` written inline) need a type
//!   alias; the return type comes after the needs list
//!   (`fn f() needs Fs -> String`) because `macro_rules!` fragment
//!   follow-sets forbid `-> Ret needs ...`.

// ---------------------------------------------------------------------
// 1. Capability tokens
// ---------------------------------------------------------------------

macro_rules! capability {
    ($(#[$meta:meta])* $name:ident, $provide:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name(());

        /// Minting point used by `provide!`. Public only because macro
        /// expansions in downstream crates must name it; calling it
        /// directly is equivalent to using `provide!` (granting is a
        /// deliberate, greppable act either way).
        #[doc(hidden)]
        pub fn $provide<R>(f: impl FnOnce($name) -> R) -> R {
            f($name(()))
        }
    };
}

capability!(
    /// Capability: filesystem access.
    Fs,
    __provide_fs
);
capability!(
    /// Capability: reading the wall clock / timers.
    Clock,
    __provide_clock
);
capability!(
    /// Capability: host/OS interaction (process, hostname, ...).
    Host,
    __provide_host
);
capability!(
    /// Capability: network access.
    Net,
    __provide_net
);
capability!(
    /// Capability: reading environment variables / arguments.
    Env,
    __provide_env
);
capability!(
    /// Capability: executing external processes.
    Exec,
    __provide_exec
);

// Tokens are zero-sized: passing them costs nothing at runtime.
const _: () = assert!(core::mem::size_of::<Fs>() == 0);
const _: () = assert!(core::mem::size_of::<Clock>() == 0);
const _: () = assert!(core::mem::size_of::<Host>() == 0);
const _: () = assert!(core::mem::size_of::<Net>() == 0);
const _: () = assert!(core::mem::size_of::<Env>() == 0);
const _: () = assert!(core::mem::size_of::<Exec>() == 0);

/// Grant capability tokens for the duration of an expression.
///
/// ```ignore
/// let label = provide!(fs: Fs, clock: Clock => {
///     read_label("config.toml", fs, clock)
/// });
/// ```
///
/// The bindings (`fs`, `clock`) exist only inside the expression —
/// though, being `Copy`, a token can be deliberately returned out of
/// the scope (see crate-level limits).
#[macro_export]
macro_rules! provide {
    ($name:ident : Fs => $body:expr) => {
        $crate::__provide_fs(|$name| $body)
    };
    ($name:ident : Clock => $body:expr) => {
        $crate::__provide_clock(|$name| $body)
    };
    ($name:ident : Host => $body:expr) => {
        $crate::__provide_host(|$name| $body)
    };
    ($name:ident : Net => $body:expr) => {
        $crate::__provide_net(|$name| $body)
    };
    ($name:ident : Env => $body:expr) => {
        $crate::__provide_env(|$name| $body)
    };
    ($name:ident : Exec => $body:expr) => {
        $crate::__provide_exec(|$name| $body)
    };
    ($name:ident : Fs, $($rest:tt)+) => {
        $crate::__provide_fs(|$name| $crate::provide!($($rest)+))
    };
    ($name:ident : Clock, $($rest:tt)+) => {
        $crate::__provide_clock(|$name| $crate::provide!($($rest)+))
    };
    ($name:ident : Host, $($rest:tt)+) => {
        $crate::__provide_host(|$name| $crate::provide!($($rest)+))
    };
    ($name:ident : Net, $($rest:tt)+) => {
        $crate::__provide_net(|$name| $crate::provide!($($rest)+))
    };
    ($name:ident : Env, $($rest:tt)+) => {
        $crate::__provide_env(|$name| $crate::provide!($($rest)+))
    };
    ($name:ident : Exec, $($rest:tt)+) => {
        $crate::__provide_exec(|$name| $crate::provide!($($rest)+))
    };
}

/// Declare a function with capability requirements. The capabilities
/// become extra zero-sized parameters, in the order written, after the
/// ordinary arguments:
///
/// ```ignore
/// needs! {
///     fn read_label(path: &str) needs Fs -> String {
///         std::fs::read_to_string(path).unwrap_or_default()
///     }
/// }
/// // expands to: fn read_label(path: &str, _: Fs) -> String { ... }
/// ```
///
/// Callers must pass the tokens, so forgetting one — or passing
/// `Clock` where `Fs` is required — fails to compile. Inside the body
/// the tokens are unnamed (`_`): the declaration is the contract.
/// To forward a token to another `needs` function, name it:
/// `needs fs: Fs` binds `fs` in the body (added in 0.1.1).
#[macro_export]
macro_rules! needs {
    // named tokens: needs fs: Fs, net: Net [fails [E]] [-> Ret]
    ($(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($bind:ident : $cap:ident),+ fails [$err:ty] -> $ret:ty $body:block) => {
        $(#[$attr])* $vis fn $name($($arg : $ty,)* $($bind : $crate::$cap),*) -> Result<$ret, $err> $body
    };
    ($(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($bind:ident : $cap:ident),+ -> $ret:ty $body:block) => {
        $(#[$attr])* $vis fn $name($($arg : $ty,)* $($bind : $crate::$cap),*) -> $ret $body
    };
    ($(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($bind:ident : $cap:ident),+ $body:block) => {
        $(#[$attr])* $vis fn $name($($arg : $ty,)* $($bind : $crate::$cap),*) $body
    };
    ($(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:ident),+ -> $ret:ty $body:block) => {
        $(#[$attr])* $vis fn $name($($arg : $ty,)* $(_ : $crate::$cap),*) -> $ret $body
    };
    ($(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:ident),+ $body:block) => {
        $(#[$attr])* $vis fn $name($($arg : $ty,)* $(_ : $crate::$cap),*) $body
    };
    // fails clause: body must evaluate to Result<$ret, $err>
    ($(#[$attr:meta])* $vis:vis fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:ident),+ fails [$err:ty] -> $ret:ty $body:block) => {
        $(#[$attr])* $vis fn $name($($arg : $ty,)* $(_ : $crate::$cap),*) -> Result<$ret, $err> $body
    };
}

// ---------------------------------------------------------------------
// 2. Refinement types
// ---------------------------------------------------------------------

/// Generate a refinement newtype:
///
/// ```ignore
/// refinement!(Month, u8, |v| (1..=12).contains(v));
/// ```
///
/// The predicate receives `&Inner`. Generated API:
///
/// * `Month::check(v) -> Option<Month>` — checked constructor.
/// * `Month::new(v) -> Month` — trapping constructor (panics on
///   violation; the "trap" is a normal Rust panic).
/// * `month.get() -> u8`, `month.get_ref() -> &u8`,
///   `month.into_inner() -> u8`.
/// * `TryFrom<u8>` (error is the rejected value), `From<Month> for u8`,
///   `Display` forwarding, and derived `Clone/Copy/Debug/Eq/Ord/Hash`
///   (so `Inner` should be a `Copy` scalar).
///
/// The field is private, so `check`/`new` are the only ways in —
/// within safe Rust. For compile-time literal validation use
/// [`refinement_const!`].
#[macro_export]
macro_rules! refinement {
    ($vis:vis $name:ident, $inner:ty, $pred:expr) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $vis struct $name($inner);

        impl $name {
            /// Checked constructor: `None` if the predicate rejects `v`.
            #[inline]
            pub fn check(v: $inner) -> Option<Self> {
                let pred = $pred;
                if pred(&v) { Some(Self(v)) } else { None }
            }

            /// Trapping constructor: panics if the predicate rejects `v`.
            pub fn new(v: $inner) -> Self {
                Self::check(v).unwrap_or_else(|| {
                    panic!(concat!(stringify!($name), " refinement violated"))
                })
            }

            /// The underlying value.
            #[inline]
            pub fn get(self) -> $inner {
                self.0
            }

            /// Borrow the underlying value.
            pub fn get_ref(&self) -> &$inner {
                &self.0
            }

            /// Consume and return the underlying value.
            pub fn into_inner(self) -> $inner {
                self.0
            }
        }

        impl core::convert::TryFrom<$inner> for $name {
            type Error = $inner;
            fn try_from(v: $inner) -> Result<Self, Self::Error> {
                Self::check(v).ok_or(v)
            }
        }

        impl From<$name> for $inner {
            fn from(v: $name) -> Self {
                v.0
            }
        }

        impl core::fmt::Display for $name {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

/// Like [`refinement!`], but the predicate is a `const fn` path, which
/// additionally enables compile-time validation:
///
/// ```ignore
/// const fn percent_ok(v: &u8) -> bool { *v <= 100 }
/// refinement_const!(Percent, u8, percent_ok);
/// const FULL: Percent = Percent::new_const(100); // ok
/// const BAD: Percent = Percent::new_const(101);  // compile error
/// ```
///
/// `check_const` / `new_const` are usable in const contexts; an
/// invalid literal in a `const` is rejected by const evaluation
/// (proven in `compile_fail/bad_literal`). At runtime `new_const`
/// panics on violation, like `new`.
#[macro_export]
macro_rules! refinement_const {
    ($vis:vis $name:ident, $inner:ty, $pred:path) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $vis struct $name($inner);

        impl $name {
            /// Checked constructor: `None` if the predicate rejects `v`.
            #[inline]
            pub fn check(v: $inner) -> Option<Self> {
                Self::check_const(v)
            }

            /// Const checked constructor (literal validation).
            pub const fn check_const(v: $inner) -> Option<Self> {
                if $pred(&v) { Some(Self(v)) } else { None }
            }

            /// Trapping constructor: panics if the predicate rejects `v`.
            pub fn new(v: $inner) -> Self {
                Self::new_const(v)
            }

            /// Const trapping constructor: an invalid literal used in a
            /// `const` context is a compile error.
            pub const fn new_const(v: $inner) -> Self {
                match Self::check_const(v) {
                    Some(x) => x,
                    None => panic!(concat!(
                        stringify!($name),
                        " refinement violated (const)"
                    )),
                }
            }

            /// The underlying value.
            #[inline]
            pub fn get(self) -> $inner {
                self.0
            }

            /// Borrow the underlying value.
            pub fn get_ref(&self) -> &$inner {
                &self.0
            }

            /// Consume and return the underlying value.
            pub fn into_inner(self) -> $inner {
                self.0
            }
        }

        impl core::convert::TryFrom<$inner> for $name {
            type Error = $inner;
            fn try_from(v: $inner) -> Result<Self, Self::Error> {
                Self::check(v).ok_or(v)
            }
        }

        impl From<$name> for $inner {
            fn from(v: $name) -> Self {
                v.0
            }
        }

        impl core::fmt::Display for $name {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

// ---------------------------------------------------------------------
// 3. Property tests: deterministic seeds + shrinking
// ---------------------------------------------------------------------

/// Deterministic PRNG (wyrand). Same seed ⇒ same input, on every
/// platform and run, so a reported failing seed reproduces exactly.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    #[inline]
    pub fn new(seed: u64) -> Self {
        // Avoid the degenerate all-zero state; seed 0 is still valid.
        Rng(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        // wyrand: one mum per output (vs splitmix64's two serial
        // multiplies); deterministic per seed within a release.
        self.0 = self.0.wrapping_add(0xa0761d6478bd642f);
        let r = (self.0 as u128).wrapping_mul((self.0 ^ 0xe7037ed1a0b428db) as u128);
        (r as u64) ^ ((r >> 64) as u64)
    }

    /// Uniform-ish value in `0..n` (n must be > 0). Modulo bias is
    /// acceptable for a test-input generator.
    #[inline]
    pub fn below(&mut self, n: u64) -> u64 {
        debug_assert!(n > 0);
        // Lemire multiply-high: no division, near-uniform.
        // (Sequence differs from the old modulo version; seeds still
        // reproduce exactly within a release.)
        ((self.next_u64() as u128 * n as u128) >> 64) as u64
    }
}

/// Types that can be generated from a seed.
pub trait Gen: Sized {
    fn gen(rng: &mut Rng) -> Self;
}

/// Types that can propose smaller variants of themselves for shrinking.
/// Candidates should be "simpler" than `self` (closer to zero / shorter)
/// and must not include `self`.
pub trait Shrink: Sized {
    fn shrink_candidates(&self) -> Vec<Self>;
}

macro_rules! gen_shrink_int {
    ($($t:ty),+) => {$(
        impl Gen for $t {
            fn gen(rng: &mut Rng) -> Self {
                rng.next_u64() as $t
            }
        }
        impl Shrink for $t {
            fn shrink_candidates(&self) -> Vec<Self> {
                let v = *self;
                if v == 0 {
                    return Vec::new();
                }
                let mut out: Vec<Self> = Vec::new();
                for cand in [0, v / 2, v - v.signum()] {
                    // Only strictly-smaller magnitudes: guarantees the
                    // shrink loop terminates.
                    if cand != v
                        && (cand as i128).abs() < (v as i128).abs()
                        && !out.contains(&cand)
                    {
                        out.push(cand);
                    }
                }
                out
            }
        }
    )+};
}
gen_shrink_int!(i8, i16, i32, i64, isize);

macro_rules! gen_shrink_uint {
    ($($t:ty),+) => {$(
        impl Gen for $t {
            fn gen(rng: &mut Rng) -> Self {
                rng.next_u64() as $t
            }
        }
        impl Shrink for $t {
            fn shrink_candidates(&self) -> Vec<Self> {
                let v = *self;
                if v == 0 {
                    return Vec::new();
                }
                let mut out: Vec<Self> = Vec::new();
                for cand in [0, v / 2, v - 1] {
                    if cand < v && !out.contains(&cand) {
                        out.push(cand);
                    }
                }
                out
            }
        }
    )+};
}
gen_shrink_uint!(u8, u16, u32, u64, usize);

impl Gen for bool {
    fn gen(rng: &mut Rng) -> Self {
        rng.next_u64() & 1 == 1
    }
}
impl Shrink for bool {
    fn shrink_candidates(&self) -> Vec<Self> {
        if *self {
            vec![false]
        } else {
            Vec::new()
        }
    }
}

impl Gen for char {
    fn gen(rng: &mut Rng) -> Self {
        // Printable ASCII keeps failure reports readable.
        (0x20 + rng.below(0x5F) as u8) as char
    }
}
impl Shrink for char {
    fn shrink_candidates(&self) -> Vec<Self> {
        if *self == 'a' {
            Vec::new()
        } else {
            vec!['a']
        }
    }
}

impl<T: Gen> Gen for Vec<T> {
    fn gen(rng: &mut Rng) -> Self {
        let len = rng.below(17) as usize;
        (0..len).map(|_| T::gen(rng)).collect()
    }
}
impl<T: Shrink + Clone> Shrink for Vec<T> {
    fn shrink_candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        if !self.is_empty() {
            out.push(Vec::new());
            out.push(self[..self.len() / 2].to_vec());
            out.push(self[..self.len() - 1].to_vec());
            // Also try shrinking the first element in place.
            for cand in self[0].shrink_candidates() {
                let mut v = self.clone();
                v[0] = cand;
                out.push(v);
            }
        }
        // Candidates are shorter than self by construction, except the
        // first-element variants, whose element candidates exclude the
        // original element by the Shrink contract. (Duplicates are
        // possible for tiny vecs; harmless extra evaluations.)
        out
    }
}

impl<T: Gen> Gen for Option<T> {
    fn gen(rng: &mut Rng) -> Self {
        if rng.next_u64() & 1 == 1 {
            Some(T::gen(rng))
        } else {
            None
        }
    }
}
impl<T: Shrink + Clone> Shrink for Option<T> {
    fn shrink_candidates(&self) -> Vec<Self> {
        match self {
            None => Vec::new(),
            Some(v) => {
                let mut out = vec![None];
                out.extend(v.shrink_candidates().into_iter().map(Some));
                out
            }
        }
    }
}

macro_rules! gen_shrink_tuple {
    ($($t:ident),+) => {
        impl<$($t: Gen),+> Gen for ($($t,)+) {
            fn gen(rng: &mut Rng) -> Self {
                ($($t::gen(rng),)+)
            }
        }
    };
}
gen_shrink_tuple!(A);
gen_shrink_tuple!(A, B);
gen_shrink_tuple!(A, B, C);
gen_shrink_tuple!(A, B, C, D);

// Tuple shrinking: vary one component at a time. Written out for the
// arities the macros generate (1–3 args cover the demo; the runner
// itself is generic over any Gen+Shrink input type).
impl<A: Shrink + Clone> Shrink for (A,) {
    fn shrink_candidates(&self) -> Vec<Self> {
        self.0
            .shrink_candidates()
            .into_iter()
            .map(|a| (a,))
            .collect()
    }
}
impl<A: Shrink + Clone, B: Shrink + Clone> Shrink for (A, B) {
    fn shrink_candidates(&self) -> Vec<Self> {
        let mut out: Vec<Self> = self
            .0
            .shrink_candidates()
            .into_iter()
            .map(|a| (a, self.1.clone()))
            .collect();
        out.extend(
            self.1
                .shrink_candidates()
                .into_iter()
                .map(|b| (self.0.clone(), b)),
        );
        out
    }
}
impl<A: Shrink + Clone, B: Shrink + Clone, C: Shrink + Clone> Shrink for (A, B, C) {
    fn shrink_candidates(&self) -> Vec<Self> {
        let mut out: Vec<Self> = self
            .0
            .shrink_candidates()
            .into_iter()
            .map(|a| (a, self.1.clone(), self.2.clone()))
            .collect();
        out.extend(
            self.1
                .shrink_candidates()
                .into_iter()
                .map(|b| (self.0.clone(), b, self.2.clone())),
        );
        out.extend(
            self.2
                .shrink_candidates()
                .into_iter()
                .map(|c| (self.0.clone(), self.1.clone(), c)),
        );
        out
    }
}

/// A property failure after shrinking.
#[derive(Clone, Debug)]
pub struct PropertyFailure<I> {
    /// Smallest failing seed (seeds run in ascending order, so the
    /// first failure found is the smallest).
    pub seed: u64,
    /// Input generated from `seed`, before shrinking.
    pub original: I,
    /// Smallest input the shrinker could reach that still fails.
    pub shrunk: I,
    /// Number of accepted shrink steps.
    pub shrink_steps: usize,
}

impl<I: core::fmt::Debug> core::fmt::Display for PropertyFailure<I> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "property failed at seed {} (smallest failing seed)\n  \
             original input: {:?}\n  \
             shrunk input:   {:?} ({} shrink steps)",
            self.seed, self.original, self.shrunk, self.shrink_steps
        )
    }
}

/// Run `prop` over seeds `0..seeds`, generating a fresh input per seed.
/// The property returns `true` for pass; returning `false` **or
/// panicking** (e.g. a failed `assert!`) counts as failure. On the
/// first (smallest) failing seed, greedily shrink: repeatedly accept
/// the first candidate that still fails, until none does.
///
/// Note: a panicking property still prints its panic message via the
/// default hook before being caught — noisy but harmless.
pub fn run_property<I, F>(seeds: u64, mut prop: F) -> Result<(), PropertyFailure<I>>
where
    I: Gen + Shrink + Clone + core::fmt::Debug,
    F: FnMut(I) -> bool,
{
    fn fails<I, F>(prop: &mut F, input: I) -> bool
    where
        F: FnMut(I) -> bool,
    {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prop(input))) {
            Ok(passed) => !passed,
            Err(_) => true,
        }
    }

    for seed in 0..seeds {
        let mut rng = Rng::new(seed);
        let input = I::gen(&mut rng);
        if fails(&mut prop, input.clone()) {
            let original = input.clone();
            let mut current = input;
            let mut steps = 0usize;
            // Greedy shrink; candidate magnitudes strictly decrease
            // for the built-in impls, and the step cap bounds any
            // user impl that misbehaves.
            'outer: while steps < 10_000 {
                for cand in current.shrink_candidates() {
                    if fails(&mut prop, cand.clone()) {
                        current = cand;
                        steps += 1;
                        continue 'outer;
                    }
                }
                break;
            }
            return Err(PropertyFailure {
                seed,
                original,
                shrunk: current,
                shrink_steps: steps,
            });
        }
    }
    Ok(())
}

/// Generate a `#[test]` property test:
///
/// ```ignore
/// prop_test!(addition_commutes, 1000, |a: u16, b: u16| {
///     (a as u32 + b as u32) == (b as u32 + a as u32)
/// });
/// ```
///
/// The body must evaluate to `bool` (asserts inside also work — a
/// panic is a failure). On failure the test panics with the smallest
/// failing seed and the shrunk input. Omit the seed count for a
/// default of 256.
#[macro_export]
macro_rules! prop_test {
    ($name:ident, $seeds:expr, |$($arg:ident : $ty:ty),+| $body:block) => {
        #[test]
        fn $name() {
            let result = $crate::run_property::<($($ty,)+), _>(
                $seeds,
                |($($arg,)+)| $body,
            );
            if let Err(failure) = result {
                panic!("{}", failure);
            }
        }
    };
    ($name:ident, |$($arg:ident : $ty:ty),+| $body:block) => {
        $crate::prop_test!($name, 256, |$($arg : $ty),+| $body);
    };
}

/// Like [`prop_test!`] but as an expression returning
/// `Result<(), PropertyFailure<...>>`, for use in `main` or when a
/// failure is expected (e.g. demonstrating the shrinker).
#[macro_export]
macro_rules! prop_check {
    ($seeds:expr, |$($arg:ident : $ty:ty),+| $body:block) => {
        $crate::run_property::<($($ty,)+), _>($seeds, |($($arg,)+)| $body)
    };
}

// ---------------------------------------------------------------------
// 4. View aliases
// ---------------------------------------------------------------------

/// A borrowed view of a `T`. Alias for `&'a T`.
pub type View<'a, T> = &'a T;
/// A mutable borrowed view of a `T`. Alias for `&'a mut T`.
pub type ViewMut<'a, T> = &'a mut T;
/// A borrowed string view. Alias for `&'a str`.
pub type ViewStr<'a> = &'a str;
/// A borrowed slice view. Alias for `&'a [T]`.
pub type ViewSlice<'a, T> = &'a [T];
/// A borrowed byte-slice view. Alias for `&'a [u8]`.
pub type ViewBytes<'a> = &'a [u8];

/// Example: the longer of two string views.
///
/// Honest note: the alias hides the `&`, but the signature still has
/// to name the lifetime `'a` once — Rust has no lifetime-free way to
/// say "the result borrows from one of the inputs". What the alias
/// buys is at the call site, where no lifetimes are written at all:
///
/// ```ignore
/// let s = longer("hi", "hello"); // no 'a anywhere
/// ```
#[inline]
pub fn longer<'a>(a: ViewStr<'a>, b: ViewStr<'a>) -> ViewStr<'a> {
    if a.len() >= b.len() {
        a
    } else {
        b
    }
}

/// Example: first element of a slice view, if any.
#[inline]
pub fn first<'a, T>(xs: ViewSlice<'a, T>) -> Option<View<'a, T>> {
    xs.first()
}

pub mod fast;
pub mod search;
pub mod strict;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_zero_sized() {
        assert_eq!(core::mem::size_of::<Fs>(), 0);
        assert_eq!(core::mem::size_of::<Clock>(), 0);
        assert_eq!(core::mem::size_of::<Host>(), 0);
        assert_eq!(core::mem::size_of::<Net>(), 0);
        assert_eq!(core::mem::size_of::<Env>(), 0);
    }

    // pub variants of the macros must also expand.
    refinement!(pub TestMonth, u8, |v| (1..=12).contains(v));
    const fn test_percent_ok(v: &u8) -> bool {
        *v <= 100
    }
    refinement_const!(pub TestPercent, u8, test_percent_ok);
    needs! {
        pub fn test_needs_pub(x: u8) needs Fs, Clock -> u8 { x }
    }

    needs! {
        fn inner_named(x: u8) needs fs: Fs -> u8 { let _ = fs; x + 1 }
    }
    needs! {
        fn outer_named(x: u8) needs fs: Fs -> u8 { inner_named(x, fs) }
    }

    #[test]
    fn named_tokens_forward() {
        assert_eq!(provide!(fs: Fs => outer_named(41, fs)), 42);
    }

    #[test]
    fn pub_macro_variants() {
        assert_eq!(TestMonth::new(6).get(), 6);
        assert_eq!(TestPercent::new_const(100).get(), 100);
        let v = provide!(fs: Fs, clock: Clock => test_needs_pub(7, fs, clock));
        assert_eq!(v, 7);
    }

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn shrinker_finds_threshold() {
        // x < 10 fails for x >= 10; smallest failing input is 10.
        let failure =
            run_property::<(u64,), _>(100, |(x,)| x < 10).expect_err("property should fail");
        assert_eq!(failure.shrunk, (10,));
    }
}

// ---------------------------------------------------------------------
// 5. Verify blocks: explicit-state model checking
// ---------------------------------------------------------------------

/// Outcome of a model check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Invariant holds on every reachable state (within bound).
    Proved { states: usize },
    /// Shortest action path to a violating state.
    Counterexample { path: Vec<String>, states: usize },
    /// Bound exceeded before exploration finished: no claim either way.
    Unknown { states: usize },
}

impl core::fmt::Display for Verdict {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Verdict::Proved { states } => {
                write!(f, "PROVED invariant holds on all {states} reachable states")
            }
            Verdict::Counterexample { path, states } => write!(
                f,
                "COUNTEREXAMPLE shortest path ({} actions) init{} ({states} states explored)",
                path.len(),
                path.iter()
                    .map(|a| format!(" --{a}-->"))
                    .collect::<String>()
            ),
            Verdict::Unknown { states } => {
                write!(f, "UNKNOWN bound exceeded after {states} states")
            }
        }
    }
}

/// One named transition: returns the next state, or `None` if the
/// action is not enabled in the given state.
pub struct Action<S> {
    pub name: &'static str,
    pub apply: fn(&S) -> Option<S>,
}

/// Explicit-state BFS model checker. Explores every state reachable
/// from `init` via `actions` (atomic transitions), checking
/// `invariant` on each. BFS guarantees a shortest counterexample path.
///
/// Proves: invariant on all reachable states, if exploration completes
/// within `bound`. Does not prove: undeclared actions, interleavings
/// inside an action, liveness, or model/program fidelity. State must
/// be `Eq + Hash + Clone`; data-heavy state explodes combinatorially.
pub fn verify_model<S, I>(init: S, actions: &[Action<S>], invariant: I, bound: usize) -> Verdict
where
    S: Clone + Eq + core::hash::Hash,
    I: Fn(&S) -> bool,
{
    use std::collections::{HashMap, VecDeque};
    // Fast non-cryptographic hasher (fast_hash-based): std SipHash
    // dominates BFS on small states. States stored once in a Vec;
    // parent links are indices, not cloned states in a second map.
    #[derive(Default)]
    struct FastHasher(u64);
    impl core::hash::Hasher for FastHasher {
        #[inline]
        fn finish(&self) -> u64 {
            self.0
        }
        #[inline]
        fn write(&mut self, bytes: &[u8]) {
            self.0 = crate::fast::fast_hash(bytes, self.0);
        }
        #[inline]
        fn write_u64(&mut self, n: u64) {
            // FxHash-style rotate-multiply for integer states.
            self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517cc1b727220a95);
        }
        #[inline]
        fn write_u32(&mut self, n: u32) {
            self.write_u64(n as u64);
        }
        #[inline]
        fn write_usize(&mut self, n: usize) {
            self.write_u64(n as u64);
        }
    }
    type FastBuild = core::hash::BuildHasherDefault<FastHasher>;
    if !invariant(&init) {
        return Verdict::Counterexample {
            path: Vec::new(),
            states: 1,
        };
    }
    let mut index: HashMap<S, u32, FastBuild> =
        HashMap::with_capacity_and_hasher(bound.min(1 << 20), FastBuild::default());
    let mut states: Vec<S> = Vec::new();
    let mut parent: Vec<(u32, &'static str)> = Vec::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    index.insert(init.clone(), 0);
    states.push(init);
    parent.push((0, ""));
    queue.push_back(0);
    while let Some(idx) = queue.pop_front() {
        let state = states[idx as usize].clone();
        for action in actions {
            if let Some(next) = (action.apply)(&state) {
                if index.contains_key(&next) {
                    continue;
                }
                if states.len() >= bound {
                    return Verdict::Unknown {
                        states: states.len(),
                    };
                }
                if !invariant(&next) {
                    let mut path = vec![action.name.to_string()];
                    let mut cur = idx;
                    while cur != 0 {
                        let (prev, name) = parent[cur as usize];
                        path.push(name.to_string());
                        cur = prev;
                    }
                    path.reverse();
                    return Verdict::Counterexample {
                        path,
                        states: states.len() + 1,
                    };
                }
                let nidx = states.len() as u32;
                index.insert(next.clone(), nidx);
                states.push(next);
                parent.push((idx, action.name));
                queue.push_back(nidx);
            }
        }
    }
    Verdict::Proved {
        states: states.len(),
    }
}

/// Declarative verify block:
///
/// ```ignore
/// let verdict = verify! {
///     init: Airlock { inner: false, outer: false, interlock: true },
///     actions: [
///         "open_inner" => |s: &Airlock| (!s.inner && !s.outer)
///             .then_some(Airlock { inner: true, ..*s }),
///         "open_outer" => |s: &Airlock| (!s.outer && !s.inner)
///             .then_some(Airlock { outer: true, ..*s }),
///     ],
///     invariant: |s: &Airlock| !(s.inner && s.outer),
///     bound: 100_000,
/// };
/// assert!(matches!(verdict, Verdict::Proved { .. }), "{verdict}");
/// ```
#[macro_export]
macro_rules! verify {
    (
        init: $init:expr,
        actions: [ $( $name:literal => $apply:expr ),* $(,)? ],
        invariant: $invariant:expr,
        bound: $bound:expr $(,)?
    ) => {
        $crate::verify_model(
            $init,
            &[ $( $crate::Action { name: $name, apply: $apply } ),* ],
            $invariant,
            $bound,
        )
    };
}

/// Verify block as a `#[test]` expecting proof.
#[macro_export]
macro_rules! verify_test {
    ($test_name:ident, $($body:tt)+) => {
        #[test]
        fn $test_name() {
            let verdict = $crate::verify! { $($body)+ };
            assert!(
                matches!(verdict, $crate::Verdict::Proved { .. }),
                "{verdict}"
            );
        }
    };
}

// ---------------------------------------------------------------------
// 6. Confirmation tokens (agent-API pattern)
// ---------------------------------------------------------------------

/// One-shot confirmation token: deliberately **not** `Copy`/`Clone`.
/// A destructive operation consumes it, so one user confirmation
/// authorizes exactly one action. Mint only after explicit user
/// approval; the checker flags `Confirm::grant` outside allowlisted
/// approval code.
#[derive(Debug)]
pub struct Confirm(());
impl Confirm {
    #[inline]
    pub fn grant() -> Self {
        Confirm(())
    }
    /// Consume the token (proof it was spent once).
    #[inline]
    pub fn spend(self) {}
}

#[cfg(test)]
mod verify_tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
    struct Airlock {
        inner: bool,
        outer: bool,
        interlock: bool,
    }

    fn airlock(interlock: bool) -> Verdict {
        verify! {
            init: Airlock { inner: false, outer: false, interlock },
            actions: [
                "open_inner" => |s: &Airlock| (!s.inner && (!s.interlock || !s.outer))
                    .then_some(Airlock { inner: true, ..*s }),
                "open_outer" => |s: &Airlock| (!s.outer && (!s.interlock || !s.inner))
                    .then_some(Airlock { outer: true, ..*s }),
                "close_inner" => |s: &Airlock| s.inner
                    .then_some(Airlock { inner: false, ..*s }),
                "close_outer" => |s: &Airlock| s.outer
                    .then_some(Airlock { outer: false, ..*s }),
            ],
            invariant: |s: &Airlock| !(s.inner && s.outer),
            bound: 100_000,
        }
    }

    #[test]
    fn airlock_interlocked_proved() {
        assert_eq!(airlock(true), Verdict::Proved { states: 3 });
    }

    #[test]
    fn airlock_open_counterexample_shortest() {
        match airlock(false) {
            Verdict::Counterexample { path, .. } => {
                assert_eq!(path.len(), 2, "shortest path: {path:?}");
            }
            other => panic!("expected counterexample, got {other}"),
        }
    }

    #[test]
    fn counter_bound_unknown() {
        let v = verify! {
            init: 0u64,
            actions: ["inc" => |s: &u64| Some(s + 1)],
            invariant: |s: &u64| *s <= 1_000_000,
            bound: 10,
        };
        assert!(matches!(v, Verdict::Unknown { .. }), "{v}");
    }

    #[test]
    fn confirm_is_consumed_once() {
        let c = Confirm::grant();
        c.spend();
        // c.spend(); // would not compile: use of moved value
    }

    #[test]
    fn exec_token_zero_sized_and_fails_clause() {
        assert_eq!(core::mem::size_of::<Exec>(), 0);
        needs! {
            fn try_read(path: &str) needs Fs fails [std::io::Error] -> String {
                std::fs::read_to_string(path)
            }
        }
        let r = provide!(fs: Fs => try_read("/nonexistent-typedcaps", fs));
        assert!(r.is_err());
    }
}
