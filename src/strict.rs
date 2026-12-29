//! Strict typestate capability mode (opt-in).
//!
//! The crate-root tokens ([`crate::Fs`] etc.) are zero-sized,
//! `Copy`, and escapable: a lightweight call-boundary convention.
//! This module is the strict mode for code that wants the type
//! system to carry the whole discipline:
//!
//! * **Unforgeable tokens.** [`Fs`], [`Clock`], [`Host`], [`Net`],
//!   [`Env`], [`Exec`] have private fields, no public constructor,
//!   and are not `Clone`/`Copy`. Safe code cannot fabricate one.
//! * **Minting is `unsafe`.** The only way in is
//!   [`Root::ambient`], mirroring cap-std's `ambient_authority()`.
//!   Consumer crates that `#![forbid(unsafe_code)]` therefore
//!   cannot mint; the trust root is one greppable call site.
//! * **Typestate `provide`.** Each `grant_*` on [`Builder`]
//!   changes the builder's type, and [`Builder::provide`] hands
//!   the closure a [`Caps`] whose type records exactly what was
//!   granted. Requirements are bounds: `C: Needs<Fs<'b>>` is an
//!   effect row of one, `Needs<Fs<'b>> + Needs<Clock<'b>>` a row
//!   of two. Calling a `Needs<Fs>` function from a context granted
//!   only `Clock` is a compile error (`E0277`), transitively
//!   through ordinary signatures — no macro required.
//!   [`strict_needs!`](crate::strict_needs) is optional sugar that
//!   generates those bounds.
//! * **Branded lifetimes.** `provide` introduces a fresh invariant
//!   brand `'b` (`for<'b>`), so caps cannot escape the provide
//!   scope, be stored, or mix with another root's caps
//!   (generativity, à la GhostCell; the second-class-value
//!   discipline of Effekt, via lifetimes).
//! * **Runtime scope + attenuation + revocation.** Compile time
//!   decides *whether*, runtime decides *how much*: [`Fs`] is
//!   confined to a root directory (absolute/`..`/symlink escapes
//!   rejected), [`Env`]/[`Net`]/[`Exec`] check allowlists on every
//!   call, `subscope`/`subset`/`read_only` derive strictly
//!   narrower tokens, and a [`Revoker`] obtained from the builder
//!   can invalidate every token minted by that provide scope.
//!
//! ```rust
//! use typedcaps::strict::{Fs, Needs, Root};
//!
//! fn load<'b, C: Needs<Fs<'b>>>(ctx: &C) -> std::io::Result<String> {
//!     ctx.cap().read_to_string("config.txt")
//! }
//!
//! let dir = std::env::temp_dir().join("typedcaps-strict-doctest");
//! std::fs::create_dir_all(&dir).unwrap();
//! std::fs::write(dir.join("config.txt"), "hello caps\n").unwrap();
//! // SAFETY: audited entry point; everything below only receives
//! // scoped tokens. Consumer crates forbid unsafe_code.
//! let root = unsafe { Root::ambient() };
//! let text = root
//!     .builder()
//!     .grant_fs(&dir)
//!     .provide(|ctx| load(&ctx))
//!     .unwrap();
//! assert_eq!(text, "hello caps\n");
//! ```
//!
//! # Honest limits — this is not a sandbox
//!
//! `std::fs::read` is *safe* Rust with ambient authority, so no
//! token system can stop in-process code that simply ignores it.
//! Strict mode is sound only inside a closed world:
//!
//! > If (a) every effectful operation is reachable only through a
//! > strict token, (b) consumer crates are
//! > `#![forbid(unsafe_code)]`, (c) ambient `std` entry points are
//! > banned there (the seatbelt: `typedcaps-check` + the clippy
//! > pack in `seatbelt/`), and (d) build scripts, proc-macros,
//! > and transitive dependencies are audited to the same standard,
//! > then a function whose bounds omit `Needs<Fs<'b>>` cannot
//! > perform filesystem access, and rustc checks that.
//!
//! Each premise is load-bearing and none is enforced by this
//! crate alone. For adversarial code use an OS/WASM/process
//! boundary, with strict caps as the interface. Delegation by
//! reference (`&Fs`) is unrestricted within the brand scope;
//! attenuation is voluntary; revocation cannot recall data
//! already read. [`Fs`] confinement is check-then-open, so a
//! hostile local process racing symlink swaps between check and
//! open is out of scope (cap-std's `openat` approach is the
//! stronger primitive). Unmodeled effects (allocation, panic,
//! timing side channels, stdout) are a policy choice, not a
//! completeness proof.

use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::net::TcpStream;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Invariant brand: prevents subtyping a token from one
/// provide-scope into another.
type Brand<'b> = PhantomData<fn(&'b ()) -> &'b ()>;

/// Shared revocation flag for one provide scope.
type Revoked = Arc<AtomicBool>;

fn revoked_err() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "typedcaps strict: capability scope has been revoked",
    )
}

fn check(flag: &Revoked) -> io::Result<()> {
    if flag.load(Ordering::SeqCst) {
        Err(revoked_err())
    } else {
        Ok(())
    }
}

/// Handle that invalidates every token minted by one
/// [`Builder::provide`] scope. Obtain it from
/// [`Builder::revoker`] *before* `provide` consumes the builder.
/// Revocation is checked on every operation; it cannot recall
/// data already read, and attenuated tokens share the flag.
#[derive(Clone, Debug)]
pub struct Revoker {
    flag: Revoked,
}

impl Revoker {
    /// Revoke the whole scope. Idempotent.
    pub fn revoke(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    /// Has this scope been revoked?
    pub fn is_revoked(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

/// The absent slot in a [`Caps`]/[`Builder`] type. Unconstructible
/// outside this crate, so users cannot fabricate a `Caps` either.
pub struct NoCap {
    _private: (),
}

// ---------------------------------------------------------------- tokens

/// Filesystem capability, scoped to a root directory. All paths
/// are relative to the root; absolute paths, `..`, and symlink
/// escapes are rejected at runtime on every call.
pub struct Fs<'b> {
    root: PathBuf,
    read_only: bool,
    flag: Revoked,
    _brand: Brand<'b>,
}

impl<'b> Fs<'b> {
    /// The granted root directory (as granted, not canonicalized).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Has the owning scope been revoked?
    pub fn is_revoked(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Is this token read-only (see [`Fs::read_only`])?
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn resolve(&self, rel: &Path) -> io::Result<PathBuf> {
        check(&self.flag)?;
        if rel.is_absolute() || rel.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "typedcaps strict Fs: path escapes granted root",
            ));
        }
        let root = self.root.canonicalize()?;
        let joined = root.join(rel);
        // Canonicalize the target if it exists (symlink check);
        // for a not-yet-existing target, canonicalize the parent.
        // Check-then-open: a racing symlink swap is out of scope
        // (see module docs).
        let probe = if joined.exists() {
            joined.canonicalize()?
        } else {
            let parent = joined.parent().unwrap_or(&root);
            parent
                .canonicalize()?
                .join(joined.file_name().unwrap_or_default())
        };
        if !probe.starts_with(&root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "typedcaps strict Fs: symlink escapes granted root",
            ));
        }
        Ok(probe)
    }

    /// Read a file under the root as bytes.
    pub fn read(&self, rel: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        std::fs::read(self.resolve(rel.as_ref())?)
    }

    /// Read a file under the root as a string.
    pub fn read_to_string(&self, rel: impl AsRef<Path>) -> io::Result<String> {
        std::fs::read_to_string(self.resolve(rel.as_ref())?)
    }

    /// Write a file under the root. Denied on a read-only token.
    pub fn write(&self, rel: impl AsRef<Path>, data: impl AsRef<[u8]>) -> io::Result<()> {
        if self.read_only {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "typedcaps strict Fs: token is read-only",
            ));
        }
        std::fs::write(self.resolve(rel.as_ref())?, data)
    }

    /// Attenuation: derive a token confined to a subdirectory.
    /// The parent is not consumed; delegation by `&Fs` reference
    /// is unrestricted within the brand scope.
    pub fn subscope(&self, sub: impl AsRef<Path>) -> io::Result<Fs<'b>> {
        Ok(Fs {
            root: self.resolve(sub.as_ref())?,
            read_only: self.read_only,
            flag: Arc::clone(&self.flag),
            _brand: PhantomData,
        })
    }

    /// Attenuation: derive a read-only token for the same root.
    /// There is no way back to read-write.
    pub fn read_only(&self) -> Fs<'b> {
        Fs {
            root: self.root.clone(),
            read_only: true,
            flag: Arc::clone(&self.flag),
            _brand: PhantomData,
        }
    }
}

/// Clock capability: wall/monotonic time are effects too
/// (determinism, replay, testability).
pub struct Clock<'b> {
    flag: Revoked,
    _brand: Brand<'b>,
}

impl Clock<'_> {
    /// Has the owning scope been revoked?
    pub fn is_revoked(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Wall-clock now, or `Err` if revoked.
    pub fn try_now(&self) -> io::Result<SystemTime> {
        check(&self.flag)?;
        Ok(SystemTime::now())
    }

    /// Wall-clock now. Panics if the scope has been revoked;
    /// use [`Clock::try_now`] to handle revocation as an error.
    pub fn now(&self) -> SystemTime {
        self.try_now().expect("typedcaps strict Clock revoked")
    }

    /// Seconds since the Unix epoch, or `Err` if revoked.
    pub fn try_unix_secs(&self) -> io::Result<u64> {
        Ok(self
            .try_now()?
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0))
    }

    /// Seconds since the Unix epoch. Panics if revoked.
    pub fn unix_secs(&self) -> u64 {
        self.try_unix_secs()
            .expect("typedcaps strict Clock revoked")
    }

    /// Monotonic instant, or `Err` if revoked.
    pub fn try_instant(&self) -> io::Result<Instant> {
        check(&self.flag)?;
        Ok(Instant::now())
    }

    /// Monotonic instant. Panics if revoked.
    pub fn instant(&self) -> Instant {
        self.try_instant().expect("typedcaps strict Clock revoked")
    }
}

/// Host identity capability (OS/arch-class information).
pub struct Host<'b> {
    flag: Revoked,
    _brand: Brand<'b>,
}

impl Host<'_> {
    /// Has the owning scope been revoked?
    pub fn is_revoked(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// `std::env::consts::OS`, or `Err` if revoked.
    pub fn try_os(&self) -> io::Result<&'static str> {
        check(&self.flag)?;
        Ok(std::env::consts::OS)
    }

    /// `std::env::consts::OS`. Panics if revoked.
    pub fn os(&self) -> &'static str {
        self.try_os().expect("typedcaps strict Host revoked")
    }

    /// `std::env::consts::ARCH`, or `Err` if revoked.
    pub fn try_arch(&self) -> io::Result<&'static str> {
        check(&self.flag)?;
        Ok(std::env::consts::ARCH)
    }

    /// `std::env::consts::ARCH`. Panics if revoked.
    pub fn arch(&self) -> &'static str {
        self.try_arch().expect("typedcaps strict Host revoked")
    }
}

/// Network capability, scoped to an allowlist of `host:port`.
pub struct Net<'b> {
    allow: Vec<String>,
    flag: Revoked,
    _brand: Brand<'b>,
}

impl<'b> Net<'b> {
    /// Has the owning scope been revoked?
    pub fn is_revoked(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Is `host_port` in the granted allowlist (and not revoked)?
    pub fn allows(&self, host_port: &str) -> bool {
        !self.is_revoked() && self.allow.iter().any(|a| a == host_port)
    }

    /// Connect to an allowlisted `host:port`; denied otherwise.
    pub fn connect(&self, host_port: &str) -> io::Result<TcpStream> {
        check(&self.flag)?;
        if !self.allow.iter().any(|a| a == host_port) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "typedcaps strict Net: host:port not in granted allowlist",
            ));
        }
        TcpStream::connect(host_port)
    }

    /// Attenuation: keep only the intersection with `allow`.
    /// Widening is impossible: ungranted entries are dropped.
    pub fn subset(&self, allow: &[&str]) -> Net<'b> {
        Net {
            allow: allow
                .iter()
                .filter(|a| self.allow.iter().any(|x| x == *a))
                .map(|s| s.to_string())
                .collect(),
            flag: Arc::clone(&self.flag),
            _brand: PhantomData,
        }
    }
}

/// Environment-variable capability, scoped to an allowlist of
/// names. Ungranted variables are invisible, not an error.
pub struct Env<'b> {
    allow: Vec<String>,
    flag: Revoked,
    _brand: Brand<'b>,
}

impl<'b> Env<'b> {
    /// Has the owning scope been revoked?
    pub fn is_revoked(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Value of an allowlisted variable; `None` if ungranted,
    /// unset, non-UTF8, or revoked.
    pub fn get(&self, key: &str) -> Option<String> {
        if self.is_revoked() || !self.allow.iter().any(|a| a == key) {
            None
        } else {
            std::env::var(key).ok()
        }
    }

    /// Attenuation: keep only the intersection with `allow`.
    pub fn subset(&self, allow: &[&str]) -> Env<'b> {
        Env {
            allow: allow
                .iter()
                .filter(|a| self.allow.iter().any(|x| x == *a))
                .map(|s| s.to_string())
                .collect(),
            flag: Arc::clone(&self.flag),
            _brand: PhantomData,
        }
    }
}

/// Process-execution capability, scoped to an allowlist of
/// program names (exact match, as passed to `Command::new`).
pub struct Exec<'b> {
    allow: Vec<String>,
    flag: Revoked,
    _brand: Brand<'b>,
}

impl<'b> Exec<'b> {
    /// Has the owning scope been revoked?
    pub fn is_revoked(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Is `program` in the granted allowlist (and not revoked)?
    pub fn allows(&self, program: &str) -> bool {
        !self.is_revoked() && self.allow.iter().any(|a| a == program)
    }

    /// Run an allowlisted program to completion; denied otherwise.
    pub fn run(&self, program: &str, args: &[&str]) -> io::Result<Output> {
        check(&self.flag)?;
        if !self.allow.iter().any(|a| a == program) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "typedcaps strict Exec: program not in granted allowlist",
            ));
        }
        Command::new(program).args(args).output()
    }

    /// Attenuation: keep only the intersection with `allow`.
    pub fn subset(&self, allow: &[&str]) -> Exec<'b> {
        Exec {
            allow: allow
                .iter()
                .filter(|a| self.allow.iter().any(|x| x == *a))
                .map(|s| s.to_string())
                .collect(),
            flag: Arc::clone(&self.flag),
            _brand: PhantomData,
        }
    }
}

// ------------------------------------------------------------ needs/provide

/// A context that provides capability `C`. Deliberately *open*:
/// implementing it requires returning `&C`, and a `C` cannot be
/// forged in safe code, so an impl is itself proof of possession.
/// The sealed part is token construction, not this trait.
///
/// The `#[diagnostic::on_unimplemented]` message is the M1
/// diagnostics surface: an undeclared capability fails with
/// E0277 plus a note naming the fix (grant at the provide site),
/// instead of a bare trait-bound dump.
#[diagnostic::on_unimplemented(
    message = "capability not granted: `{Self}` does not provide `{C}`",
    label = "this context was not granted this capability",
    note = "grant it at the provide site (e.g. `.grant_fs(dir)`, `.grant_clock()`) or drop the `Needs<...>` bound; strict mode never mints implicitly"
)]
pub trait Needs<C> {
    /// Borrow the granted token.
    fn cap(&self) -> &C;
}

/// The granted capability set. Slot types are either the token
/// type (granted) or [`NoCap`] (not granted); [`Needs`] is
/// implemented only for granted slots, which is what makes
/// undeclared use a compile error.
pub struct Caps<'b, F = NoCap, C = NoCap, H = NoCap, N = NoCap, E = NoCap, X = NoCap> {
    fs: F,
    clock: C,
    host: H,
    net: N,
    env: E,
    exec: X,
    _brand: Brand<'b>,
}

impl<'b, C, H, N, E, X> Needs<Fs<'b>> for Caps<'b, Fs<'b>, C, H, N, E, X> {
    fn cap(&self) -> &Fs<'b> {
        &self.fs
    }
}
impl<'b, F, H, N, E, X> Needs<Clock<'b>> for Caps<'b, F, Clock<'b>, H, N, E, X> {
    fn cap(&self) -> &Clock<'b> {
        &self.clock
    }
}
impl<'b, F, C, N, E, X> Needs<Host<'b>> for Caps<'b, F, C, Host<'b>, N, E, X> {
    fn cap(&self) -> &Host<'b> {
        &self.host
    }
}
impl<'b, F, C, H, E, X> Needs<Net<'b>> for Caps<'b, F, C, H, Net<'b>, E, X> {
    fn cap(&self) -> &Net<'b> {
        &self.net
    }
}
impl<'b, F, C, H, N, X> Needs<Env<'b>> for Caps<'b, F, C, H, N, Env<'b>, X> {
    fn cap(&self) -> &Env<'b> {
        &self.env
    }
}
impl<'b, F, C, H, N, E> Needs<Exec<'b>> for Caps<'b, F, C, H, N, E, Exec<'b>> {
    fn cap(&self) -> &Exec<'b> {
        &self.exec
    }
}

// ------------------------------------------------------------------ root

/// The root of trust. Obtaining one asserts "I am the audited
/// entry point and may convert ambient authority into scoped
/// capabilities".
pub struct Root {
    _private: (),
}

impl Root {
    /// Convert ambient process authority into a capability root.
    ///
    /// # Safety
    /// The caller asserts this is the program's entry point (or
    /// another audited seatbelt boundary), that consumer crates
    /// are `#![forbid(unsafe_code)]`, and that ambient `std`
    /// entry points are banned there. Without those, this is just
    /// a label: any dependency could call it, and safe `std::fs`
    /// bypasses tokens entirely. This is compile-time discipline
    /// for cooperative code, **not a sandbox**.
    pub unsafe fn ambient() -> Root {
        Root { _private: () }
    }

    /// Start granting capabilities. Each `grant_*` changes the
    /// builder type; [`Builder::provide`] runs the closure with
    /// exactly the granted set.
    pub fn builder(self) -> Builder {
        Builder {
            fs: NoCap { _private: () },
            clock: NoCap { _private: () },
            host: NoCap { _private: () },
            net: NoCap { _private: () },
            env: NoCap { _private: () },
            exec: NoCap { _private: () },
            flag: Arc::new(AtomicBool::new(false)),
        }
    }
}

// Grant specifications (unbranded); `provide` mints branded tokens.
pub struct FsSpec {
    root: PathBuf,
}
pub struct ClockSpec;
pub struct HostSpec;
pub struct NetSpec {
    allow: Vec<String>,
}
pub struct EnvSpec {
    allow: Vec<String>,
}
pub struct ExecSpec {
    allow: Vec<String>,
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::NoCap {}
    impl Sealed for super::FsSpec {}
    impl Sealed for super::HostSpec {}
    impl Sealed for super::ClockSpec {}
    impl Sealed for super::NetSpec {}
    impl Sealed for super::EnvSpec {}
    impl Sealed for super::ExecSpec {}
}

/// Sealed: only this crate can turn a grant spec into a branded
/// token. Named in `provide`'s bounds; not usable downstream.
pub trait Mint<'b>: sealed::Sealed {
    /// The branded token type for this spec.
    type Cap;
    /// Mint the token. Crate-internal in effect (sealed trait).
    fn mint(self, flag: &Revoked) -> Self::Cap;
}
impl<'b> Mint<'b> for NoCap {
    type Cap = NoCap;
    fn mint(self, _flag: &Revoked) -> NoCap {
        self
    }
}
impl<'b> Mint<'b> for FsSpec {
    type Cap = Fs<'b>;
    fn mint(self, flag: &Revoked) -> Fs<'b> {
        Fs {
            root: self.root,
            read_only: false,
            flag: Arc::clone(flag),
            _brand: PhantomData,
        }
    }
}
impl<'b> Mint<'b> for ClockSpec {
    type Cap = Clock<'b>;
    fn mint(self, flag: &Revoked) -> Clock<'b> {
        Clock {
            flag: Arc::clone(flag),
            _brand: PhantomData,
        }
    }
}
impl<'b> Mint<'b> for HostSpec {
    type Cap = Host<'b>;
    fn mint(self, flag: &Revoked) -> Host<'b> {
        Host {
            flag: Arc::clone(flag),
            _brand: PhantomData,
        }
    }
}
impl<'b> Mint<'b> for NetSpec {
    type Cap = Net<'b>;
    fn mint(self, flag: &Revoked) -> Net<'b> {
        Net {
            allow: self.allow,
            flag: Arc::clone(flag),
            _brand: PhantomData,
        }
    }
}
impl<'b> Mint<'b> for EnvSpec {
    type Cap = Env<'b>;
    fn mint(self, flag: &Revoked) -> Env<'b> {
        Env {
            allow: self.allow,
            flag: Arc::clone(flag),
            _brand: PhantomData,
        }
    }
}
impl<'b> Mint<'b> for ExecSpec {
    type Cap = Exec<'b>;
    fn mint(self, flag: &Revoked) -> Exec<'b> {
        Exec {
            allow: self.allow,
            flag: Arc::clone(flag),
            _brand: PhantomData,
        }
    }
}

/// Typestate builder: each `grant_*` changes the type, so the
/// granted set is known to the type checker at the `provide`
/// call site. Granting the same capability twice replaces the
/// earlier grant (last wins) — the type is unchanged.
pub struct Builder<F = NoCap, C = NoCap, H = NoCap, N = NoCap, E = NoCap, X = NoCap> {
    fs: F,
    clock: C,
    host: H,
    net: N,
    env: E,
    exec: X,
    flag: Revoked,
}

impl<F, C, H, N, E, X> Builder<F, C, H, N, E, X> {
    /// A [`Revoker`] for the scope this builder will provide.
    /// Take it before `provide` if the scope must be revocable
    /// while tokens are live (e.g. from another thread).
    pub fn revoker(&self) -> Revoker {
        Revoker {
            flag: Arc::clone(&self.flag),
        }
    }

    /// Grant filesystem access confined to `root`.
    pub fn grant_fs(self, root: impl Into<PathBuf>) -> Builder<FsSpec, C, H, N, E, X> {
        Builder {
            fs: FsSpec { root: root.into() },
            clock: self.clock,
            host: self.host,
            net: self.net,
            env: self.env,
            exec: self.exec,
            flag: self.flag,
        }
    }

    /// Grant clock access.
    pub fn grant_clock(self) -> Builder<F, ClockSpec, H, N, E, X> {
        Builder {
            fs: self.fs,
            clock: ClockSpec,
            host: self.host,
            net: self.net,
            env: self.env,
            exec: self.exec,
            flag: self.flag,
        }
    }

    /// Grant host-identity access.
    pub fn grant_host(self) -> Builder<F, C, HostSpec, N, E, X> {
        Builder {
            fs: self.fs,
            clock: self.clock,
            host: HostSpec,
            net: self.net,
            env: self.env,
            exec: self.exec,
            flag: self.flag,
        }
    }

    /// Grant network access to the given `host:port` allowlist.
    pub fn grant_net(self, allow: &[&str]) -> Builder<F, C, H, NetSpec, E, X> {
        Builder {
            fs: self.fs,
            clock: self.clock,
            host: self.host,
            net: NetSpec {
                allow: allow.iter().map(|s| s.to_string()).collect(),
            },
            env: self.env,
            exec: self.exec,
            flag: self.flag,
        }
    }

    /// Grant reading the named environment variables.
    pub fn grant_env(self, allow: &[&str]) -> Builder<F, C, H, N, EnvSpec, X> {
        Builder {
            fs: self.fs,
            clock: self.clock,
            host: self.host,
            net: self.net,
            env: EnvSpec {
                allow: allow.iter().map(|s| s.to_string()).collect(),
            },
            exec: self.exec,
            flag: self.flag,
        }
    }

    /// Grant executing the named programs (exact match).
    pub fn grant_exec(self, allow: &[&str]) -> Builder<F, C, H, N, E, ExecSpec> {
        Builder {
            fs: self.fs,
            clock: self.clock,
            host: self.host,
            net: self.net,
            env: self.env,
            exec: ExecSpec {
                allow: allow.iter().map(|s| s.to_string()).collect(),
            },
            flag: self.flag,
        }
    }

    /// Run `f` with exactly the granted capabilities. The
    /// `for<'b>` brand means `Caps<'b, …>` cannot escape `f`,
    /// be stored, or mix with another scope's caps.
    ///
    /// Async pattern: declare `async fn`s with `Needs` bounds
    /// and drive the future *inside* the provide scope, so the
    /// brand never has to outlive it:
    ///
    /// ```ignore
    /// builder.provide(|ctx| typedcaps::strict::block_on(load(&ctx)))
    /// ```
    ///
    /// (or your runtime's `block_on`). Returning a future that
    /// captures `ctx` out of `provide` does not compile — that
    /// is the brand doing its job.
    pub fn provide<R>(
        self,
        f: impl for<'b> FnOnce(
            Caps<
                'b,
                <F as Mint<'b>>::Cap,
                <C as Mint<'b>>::Cap,
                <H as Mint<'b>>::Cap,
                <N as Mint<'b>>::Cap,
                <E as Mint<'b>>::Cap,
                <X as Mint<'b>>::Cap,
            >,
        ) -> R,
    ) -> R
    where
        F: for<'b> Mint<'b>,
        C: for<'b> Mint<'b>,
        H: for<'b> Mint<'b>,
        N: for<'b> Mint<'b>,
        E: for<'b> Mint<'b>,
        X: for<'b> Mint<'b>,
    {
        f(Caps {
            fs: self.fs.mint(&self.flag),
            clock: self.clock.mint(&self.flag),
            host: self.host.mint(&self.flag),
            net: self.net.mint(&self.flag),
            env: self.env.mint(&self.flag),
            exec: self.exec.mint(&self.flag),
            _brand: PhantomData,
        })
    }
}

/// Minimal std-only `block_on` for the async-inside-provide
/// pattern: parks the current thread until the future wakes it.
/// Not a runtime — no timers, no IO reactor; futures that need
/// those belong on a real executor driven inside `provide`.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    use std::sync::Arc as StdArc;
    use std::task::{Context, Poll, Wake};

    struct Parker(std::thread::Thread);
    impl Wake for Parker {
        fn wake(self: StdArc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &StdArc<Self>) {
            self.0.unpark();
        }
    }

    let mut fut = std::pin::pin!(fut);
    let waker = StdArc::new(Parker(std::thread::current())).into();
    let mut cx = Context::from_waker(&waker);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            // Spurious wakeups are fine: just re-poll.
            Poll::Pending => std::thread::park(),
        }
    }
}

/// Marker bound emitted by [`strict_needs!`](crate::strict_needs)
/// to terminate the generated bound list. Blanket-implemented;
/// grants nothing by itself.
pub trait StrictCtx {}
impl<T> StrictCtx for T {}

/// `#[needs]`-style sugar for strict mode, as `macro_rules!`
/// (zero dependencies; an attribute proc-macro would need
/// syn/quote and would still only be sugar — enforcement is the
/// generated `Needs` bounds, checked by rustc).
///
/// ```ignore
/// strict_needs! {
///     pub fn load(path: &str) needs (fs: Fs), Clock as ctx -> String {
///         let text = fs.read_to_string(path).unwrap_or_default();
///         format!("{} @ {}", text.trim(), ctx.cap().unix_secs())
///     }
/// }
/// // expands to (approximately):
/// // pub fn load<'b, C>(ctx: &C, path: &str) -> String
/// // where C: Needs<Fs<'b>> + Needs<Clock<'b>> + StrictCtx {
/// //     let fs: &Fs<'b> = Needs::cap(ctx); ...
/// // }
/// ```
///
/// The context name after `as` (conventionally `ctx`) is
/// bound in the body; it must be written by the caller
/// because macro hygiene would otherwise hide it. A capability
/// may be bound (`needs (fs: Fs) as ctx`) to get `let fs: &Fs<'b>` for
/// free, or left unbound and reached via `ctx.cap()` /
/// `<C as Needs<Fs<'b>>>::cap(ctx)` when several caps are in
/// play. `async fn` is supported. Extra generic parameters and
/// `where` clauses are not: hand-write the bounds then (they
/// are the real API; this macro only spells them).
#[macro_export]
macro_rules! strict_needs {
    // public entry points: [pub] [async] fn name(args) needs caps [-> Ret] {..}
    // Each cap is one token tree: `Fs` or `(fs: Fs)`.
    ($(#[$attr:meta])* pub async fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident -> $ret:ty $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [pub async] $name ($($arg : $ty),*)
            [-> $ret] $ctx $body [] [] [$($cap),+]);
    };
    ($(#[$attr:meta])* pub async fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [pub async] $name ($($arg : $ty),*)
            [] $ctx $body [] [] [$($cap),+]);
    };
    ($(#[$attr:meta])* pub fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident -> $ret:ty $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [pub] $name ($($arg : $ty),*)
            [-> $ret] $ctx $body [] [] [$($cap),+]);
    };
    ($(#[$attr:meta])* pub fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [pub] $name ($($arg : $ty),*)
            [] $ctx $body [] [] [$($cap),+]);
    };
    ($(#[$attr:meta])* async fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident -> $ret:ty $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [async] $name ($($arg : $ty),*)
            [-> $ret] $ctx $body [] [] [$($cap),+]);
    };
    ($(#[$attr:meta])* async fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [async] $name ($($arg : $ty),*)
            [] $ctx $body [] [] [$($cap),+]);
    };
    ($(#[$attr:meta])* fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident -> $ret:ty $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [] $name ($($arg : $ty),*)
            [-> $ret] $ctx $body [] [] [$($cap),+]);
    };
    ($(#[$attr:meta])* fn $name:ident($($arg:ident : $ty:ty),* $(,)?)
        needs $($cap:tt),+ as $ctx:ident $body:block) => {
        $crate::strict_needs!(@build $(#[$attr])* [] $name ($($arg : $ty),*)
            [] $ctx $body [] [] [$($cap),+]);
    };
    // muncher: accumulate bounds (each followed by `+`) and
    // let-bindings, one cap at a time, then emit the fn once.
    // (A macro call cannot appear in bound position, hence this.)
    (@build $(#[$attr:meta])* [$($vis_async:tt)*] $name:ident ($($arg:ident : $ty:ty),*)
        [$($ret:tt)*] $ctx:ident $body:block [$($bounds:tt)*] [$($lets:tt)*]
        [($bind:ident : $cap:ident) $(, $rest:tt)*]) => {
        $crate::strict_needs!(@build $(#[$attr])* [$($vis_async)*] $name ($($arg : $ty),*)
            [$($ret)*] $ctx $body
            [$($bounds)* $crate::strict::Needs<$crate::strict::$cap<'b>> +]
            [$($lets)* let $bind: &$crate::strict::$cap<'b> =
                $crate::strict::Needs::cap($ctx);]
            [$($rest),*]);
    };
    (@build $(#[$attr:meta])* [$($vis_async:tt)*] $name:ident ($($arg:ident : $ty:ty),*)
        [$($ret:tt)*] $ctx:ident $body:block [$($bounds:tt)*] [$($lets:tt)*]
        [$cap:ident $(, $rest:tt)*]) => {
        $crate::strict_needs!(@build $(#[$attr])* [$($vis_async)*] $name ($($arg : $ty),*)
            [$($ret)*] $ctx $body
            [$($bounds)* $crate::strict::Needs<$crate::strict::$cap<'b>> +]
            [$($lets)*]
            [$($rest),*]);
    };
    (@build $(#[$attr:meta])* [$($vis_async:tt)*] $name:ident ($($arg:ident : $ty:ty),*)
        [$($ret:tt)*] $ctx:ident $body:block [$($bounds:tt)*] [$($lets:tt)*] []) => {
        $(#[$attr])*
        $($vis_async)* fn $name<'b, C>($ctx: &C $(, $arg : $ty)*) $($ret)*
        where
            C: $($bounds)* $crate::strict::StrictCtx,
        {
            $($lets)*
            $body
        }
    };
}
