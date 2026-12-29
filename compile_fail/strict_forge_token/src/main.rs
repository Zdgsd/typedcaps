//! MUST NOT COMPILE: strict tokens are unforgeable in safe code
//! (private fields, no public constructor, not Clone/Copy).
use typedcaps::strict::Fs;

fn main() {
    let _fs = Fs {
        root: "/etc".into(),
        read_only: false,
        flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        _brand: std::marker::PhantomData,
    };
}
