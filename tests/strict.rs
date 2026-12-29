//! Strict typestate mode: scoped ops, runtime denials,
//! attenuation, revocation, macro sugar, async pattern.
//! Compile-time rejections live in compile_fail/strict_*.

use std::path::PathBuf;
use typedcaps::strict::{block_on, Clock, Env, Exec, Fs, Host, Needs, Net, Root};
use typedcaps::strict_needs;

fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "typedcaps-strict-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "A").unwrap();
    std::fs::write(dir.join("sub/b.txt"), "B").unwrap();
    dir
}

#[test]
fn scoped_ops_and_runtime_denials() {
    let dir = fixture("scoped");
    // SAFETY: test entry point; tokens below are scoped.
    let root = unsafe { Root::ambient() };
    root.builder()
        .grant_fs(&dir)
        .grant_clock()
        .grant_host()
        .grant_net(&["127.0.0.1:9"])
        .grant_env(&["HOME"])
        .grant_exec(&["true"])
        .provide(|ctx| {
            let fs: &Fs<'_> = ctx.cap();
            assert_eq!(fs.read_to_string("a.txt").unwrap(), "A");
            assert_eq!(fs.read("a.txt").unwrap(), b"A");
            // Runtime scope: escapes denied even with the token.
            assert!(fs.read_to_string("../a.txt").is_err());
            assert!(fs.read_to_string("/etc/hostname").is_err());
            assert!(fs.write("../evil.txt", b"x").is_err());

            // Attenuation narrows, never widens.
            let sub = fs.subscope("sub").unwrap();
            assert_eq!(sub.read_to_string("b.txt").unwrap(), "B");
            assert!(sub.read_to_string("a.txt").is_err());
            let ro = fs.read_only();
            assert!(ro.is_read_only());
            assert_eq!(ro.read_to_string("a.txt").unwrap(), "A");
            assert!(ro.write("a.txt", b"nope").is_err());
            assert!(ro.subscope("sub").unwrap().is_read_only());

            let env: &Env<'_> = ctx.cap();
            assert!(env.get("HOME").is_some());
            assert!(env.get("PATH").is_none(), "ungranted env var invisible");
            assert!(env.subset(&["PATH"]).get("PATH").is_none());
            assert!(env.subset(&["HOME"]).get("HOME").is_some());

            let net: &Net<'_> = ctx.cap();
            assert!(net.allows("127.0.0.1:9"));
            assert!(net.connect("example.com:80").is_err());
            assert!(!net.subset(&["example.com:80"]).allows("example.com:80"));
            assert!(net.subset(&["127.0.0.1:9"]).allows("127.0.0.1:9"));

            let exec: &Exec<'_> = ctx.cap();
            assert!(exec.run("true", &[]).unwrap().status.success());
            assert!(exec.run("sh", &["-c", "true"]).is_err());
            assert!(!exec.subset(&["sh"]).allows("sh"));

            let host: &Host<'_> = ctx.cap();
            assert!(!host.os().is_empty());
            assert!(!host.arch().is_empty());

            let clock: &Clock<'_> = ctx.cap();
            assert!(clock.unix_secs() > 0);
            let _ = clock.instant();
        });
}

#[cfg(unix)]
#[test]
fn symlink_escape_denied() {
    let dir = fixture("symlink");
    std::os::unix::fs::symlink("/etc/hostname", dir.join("link.txt")).unwrap();
    let root = unsafe { Root::ambient() };
    root.builder().grant_fs(&dir).provide(|ctx| {
        let fs: &Fs<'_> = ctx.cap();
        assert!(
            fs.read_to_string("link.txt").is_err(),
            "symlink out of the granted root must be denied"
        );
    });
}

#[test]
fn revocation_kills_scope_and_attenuated_tokens() {
    let dir = fixture("revoke");
    let root = unsafe { Root::ambient() };
    let builder = root
        .builder()
        .grant_fs(&dir)
        .grant_clock()
        .grant_env(&["HOME"]);
    let revoker = builder.revoker();
    assert!(!revoker.is_revoked());
    builder.provide(|ctx| {
        let fs: &Fs<'_> = ctx.cap();
        let ro = fs.read_only();
        assert!(fs.read_to_string("a.txt").is_ok());
        revoker.revoke();
        revoker.revoke(); // idempotent
        assert!(revoker.is_revoked());
        assert!(fs.is_revoked());
        assert!(fs.read_to_string("a.txt").is_err());
        assert!(ro.read_to_string("a.txt").is_err());
        assert!(fs.subscope("sub").is_err());
        let clock: &Clock<'_> = ctx.cap();
        assert!(clock.try_now().is_err());
        assert!(clock.try_unix_secs().is_err());
        let env: &Env<'_> = ctx.cap();
        assert!(env.get("HOME").is_none());
    });
}

#[test]
fn empty_grant_is_pure_and_rows_compose() {
    let root = unsafe { Root::ambient() };
    assert_eq!(root.builder().provide(|_ctx| 40 + 2), 42);

    fn needs_both<'b, C: Needs<Fs<'b>> + Needs<Clock<'b>>>(ctx: &C) -> u64 {
        let _fs: &Fs<'b> = ctx.cap();
        let clock: &Clock<'b> = ctx.cap();
        clock.unix_secs()
    }
    let dir = fixture("rows");
    let root = unsafe { Root::ambient() };
    let t = root
        .builder()
        .grant_clock()
        .grant_fs(&dir)
        .provide(|ctx| needs_both(&ctx));
    assert!(t > 0);
}

// Macro sugar: bound + unbound caps, pub, async, no-return.
strict_needs! {
    pub fn sugar_load(path: &str) needs (fs: Fs), Clock as ctx -> String {
        let clock: &Clock<'_> = ctx.cap();
        let _ = clock.unix_secs();
        fs.read_to_string(path).unwrap_or_default()
    }
}

strict_needs! {
    async fn sugar_async(path: &str) needs (fs: Fs) as _ctx -> String {
        fs.read_to_string(path).unwrap_or_default()
    }
}

strict_needs! {
    fn sugar_write(path: &str, data: &str) needs (fs: Fs) as _ctx {
        fs.write(path, data).unwrap();
    }
}

#[test]
fn macro_sugar_and_async_inside_provide() {
    let dir = fixture("sugar");
    let root = unsafe { Root::ambient() };
    root.builder().grant_fs(&dir).grant_clock().provide(|ctx| {
        assert_eq!(sugar_load(&ctx, "a.txt"), "A");
        sugar_write(&ctx, "c.txt", "C");
        assert_eq!(sugar_load(&ctx, "c.txt"), "C");
        // Async pattern: future driven inside provide, so
        // the brand never escapes.
        assert_eq!(block_on(sugar_async(&ctx, "a.txt")), "A");
    });
}

#[test]
fn block_on_wakes() {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    struct YieldOnce(bool);
    impl Future for YieldOnce {
        type Output = u32;
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u32> {
            if self.0 {
                Poll::Ready(7)
            } else {
                self.0 = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }
    assert_eq!(block_on(YieldOnce(false)), 7);
    assert_eq!(block_on(async { 1 + 2 }), 3);
}
