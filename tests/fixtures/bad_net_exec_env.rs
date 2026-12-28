fn fetch() { let _ = std::net::TcpStream::connect("127.0.0.1:80"); }
fn run() { let _ = std::process::Command::new("ls"); }
fn cfg() -> String { std::env::var("HOME").unwrap_or_default() }
fn now() { let _ = std::time::SystemTime::now(); }
