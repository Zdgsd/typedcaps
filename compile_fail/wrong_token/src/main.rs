//! MUST NOT COMPILE: passing a `Clock` token where `Fs` is required.

use typedcaps::{needs, provide};

needs! {
    fn read_label(path: &str) needs Fs -> String {
        format!("would read {path}")
    }
}

fn main() {
    let label = provide!(clock: Clock => read_label("config.toml", clock));
    println!("{label}");
}
