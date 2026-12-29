// Compile-time reads are capability use too.
fn reads_at_compile_time() -> &'static str {
    include_str!("data.txt")
}
fn env_at_compile_time() -> &'static str {
    env!("HOME")
}
