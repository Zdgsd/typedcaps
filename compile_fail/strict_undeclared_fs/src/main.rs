//! MUST NOT COMPILE: only Clock is granted, but `load` needs Fs.
//! Headline strict property: undeclared Fs is E0277, transitively
//! through an ordinary helper signature, with the custom
//! diagnostic naming the fix.
use typedcaps::strict::{Clock, Fs, Needs, Root};

fn load<'b, C: Needs<Fs<'b>>>(ctx: &C) -> std::io::Result<String> {
    ctx.cap().read_to_string("config.txt")
}
fn stamp<'b, C: Needs<Clock<'b>>>(ctx: &C) -> u64 {
    ctx.cap().unix_secs()
}

fn main() {
    // SAFETY: entry point; the failure below is the point.
    let root = unsafe { Root::ambient() };
    root.builder().grant_clock().provide(|ctx| {
        let _ = stamp(&ctx); // declared: fine
        let _ = load(&ctx); // UNDECLARED Fs: compile error
    });
}
