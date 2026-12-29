//! Strict typestate mode end-to-end: unforgeable scoped tokens,
//! typestate provide, `strict_needs!` sugar, attenuation,
//! revocation, and the async-inside-provide pattern.
//!
//! Run: `cargo run --offline --example strict_caps`

use typedcaps::strict::{block_on, Clock, Env, Fs, Needs, Root};
use typedcaps::strict_needs;

// Hand-written bounds: the real API. Requirements propagate
// transitively — any caller of `report` must itself declare
// Fs + Clock + Env, or rustc rejects the call (E0277).
fn load<'b, C: Needs<Fs<'b>>>(ctx: &C) -> std::io::Result<String> {
    ctx.cap().read_to_string("config.txt")
}

fn report<'b, C>(ctx: &C) -> String
where
    C: Needs<Fs<'b>> + Needs<Clock<'b>> + Needs<Env<'b>>,
{
    let cfg = load(ctx).unwrap_or_else(|_| "<missing>".into());
    let home = <C as Needs<Env<'b>>>::cap(ctx)
        .get("HOME")
        .unwrap_or_default();
    let secret = <C as Needs<Env<'b>>>::cap(ctx).get("AWS_SECRET_ACCESS_KEY");
    let clock: &Clock<'b> = ctx.cap();
    format!(
        "t={} cfg={:?} home_set={} secret_visible={}",
        clock.unix_secs(),
        cfg.trim(),
        !home.is_empty(),
        secret.is_some()
    )
}

// Sugar: same bounds, generated. Named caps bind in the body;
// the context is named after `as`.
strict_needs! {
    pub fn load_trimmed(path: &str) needs (fs: Fs) as ctx -> String {
        fs.read_to_string(path)
            .unwrap_or_default()
            .trim()
            .to_string()
    }
}

strict_needs! {
    async fn load_async(path: &str) needs (fs: Fs) as ctx -> String {
        // A real async fn would await IO here; the brand only
        // requires the future be driven inside `provide`.
        fs.read_to_string(path).unwrap_or_default()
    }
}

fn main() {
    let dir = std::env::temp_dir().join("typedcaps-strict-example");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.txt"), "hello caps\n").unwrap();

    // SAFETY: audited entry point of this binary; everything
    // below only receives scoped tokens. Consumer crates should
    // `#![forbid(unsafe_code)]` so they cannot mint their own.
    let root = unsafe { Root::ambient() };
    let builder = root
        .builder()
        .grant_fs(&dir)
        .grant_clock()
        .grant_env(&["HOME"]);
    let revoker = builder.revoker();
    let out = builder.provide(|ctx| {
        let line = report(&ctx);
        let trimmed = load_trimmed(&ctx, "config.txt");
        let async_text = block_on(load_async(&ctx, "config.txt"));
        assert_eq!(trimmed, "hello caps");
        assert_eq!(async_text.trim(), "hello caps");

        // Attenuation: read-only + subscope cannot widen.
        let fs: &Fs<'_> = ctx.cap();
        let ro = fs.read_only();
        assert!(ro.write("config.txt", b"nope").is_err());
        assert!(fs.read_to_string("../config.txt").is_err());
        assert!(fs.read_to_string("/etc/hostname").is_err());

        // Revocation kills the whole scope, attenuated included.
        revoker.revoke();
        assert!(fs.read_to_string("config.txt").is_err());
        assert!(ro.read_to_string("config.txt").is_err());
        line
    });
    println!("{out}");
    assert!(out.contains("hello caps"));
    assert!(out.contains("secret_visible=false"));
    println!("strict example ok (revoked scope denied further reads)");
}
