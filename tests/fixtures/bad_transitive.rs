use typedcaps::{needs, Fs};
needs! {
    fn read_it(path: &str) needs Fs -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }
}
fn middle(path: &str, fs: Fs) -> String { read_it(path, fs) }
fn top(path: &str, fs: Fs) -> String { middle(path, fs) }
fn undeclared_caller(path: &str) -> String {
    // holds no Fs, declares nothing, but reaches Fs through middle
    middle(path, todo!())
}
