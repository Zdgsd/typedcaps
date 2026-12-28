//! Count pattern occurrences in a file: `count <file> <pattern> [threads]`
//! threads omitted/1 = streaming sequential, >1 = parallel pread.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (path, pattern) = (&args[1], args[2].as_bytes());
    let threads: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
    let n = if threads == 1 {
        typedcaps::fast::count_substring_file(std::path::Path::new(path), pattern)
    } else {
        typedcaps::fast::count_substring_file_parallel(std::path::Path::new(path), pattern, threads)
    }
    .unwrap();
    println!("{n}");
}
