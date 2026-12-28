// Braces in char/raw-string literals and lookalike identifiers must
// not confuse the checker or produce false positives.
fn tricky() -> usize {
    let a = '{';
    let b = '}';
    let c = '\n';
    let s = r#"std::fs::read { not code }"#;
    let t = "std::net::TcpStream::connect";
    a as usize + b as usize + c as usize + s.len() + t.len()
}

mod myfs {
    pub fn read() -> u64 {
        1
    }
}

fn lookalike() -> u64 {
    myfs::read()
}

fn with_lifetime<'a>(x: &'a str) -> &'a str {
    x
}
