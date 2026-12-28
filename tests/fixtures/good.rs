use typedcaps::{needs, Fs};
needs! {
    fn read_it(path: &str) needs Fs -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }
}
fn caller(path: &str, fs: Fs) -> String { read_it(path, fs) }
fn pure(x: u64) -> u64 { x + 1 }
