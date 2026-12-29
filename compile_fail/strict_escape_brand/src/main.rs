//! MUST NOT COMPILE: branded Caps cannot escape the provide
//! scope (generativity). Without this, a callback could stash
//! capabilities and use them after revocation / outside the
//! audited region.
use typedcaps::strict::Root;

fn main() {
    let root = unsafe { Root::ambient() };
    let stolen = root.builder().grant_clock().provide(|ctx| ctx);
    let _ = stolen;
}
