//! MUST NOT COMPILE: calling a `needs Fs` function without holding
//! (and passing) an `Fs` token.

use typedcaps::needs;

needs! {
    fn read_label(path: &str) needs Fs -> String {
        format!("would read {path}")
    }
}

fn main() {
    // No provide!(fs: Fs => ...) scope, no token: compile error.
    let label = read_label("config.toml");
    println!("{label}");
}
