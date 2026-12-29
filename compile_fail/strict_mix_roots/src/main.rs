//! MUST NOT COMPILE: caps from two provide scopes have
//! different brands and cannot be mixed — a function needing
//! Fs+Clock cannot be fed Fs from one root and Clock from
//! another by smuggling one context into the other's scope.
use typedcaps::strict::{Clock, Fs, Needs, Root};

fn both<'b, C: Needs<Fs<'b>> + Needs<Clock<'b>>>(ctx: &C) -> u64 {
    let _fs: &Fs<'b> = ctx.cap();
    ctx.cap().unix_secs()
}

fn main() {
    let root = unsafe { Root::ambient() };
    root.builder().grant_fs("/tmp").provide(|ctx_fs| {
        let root2 = unsafe { Root::ambient() };
        root2.builder().grant_clock().provide(|_ctx_clock| {
            // ctx_fs is branded to the outer scope; `both` also
            // needs Clock, which this context was never granted.
            let _ = both(&ctx_fs);
        });
    });
}
