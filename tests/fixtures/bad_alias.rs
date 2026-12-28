use std::fs as f;
use std::net::TcpStream as Sock;

fn sneaky_alias(path: &str) -> String {
    f::read_to_string(path).unwrap_or_default()
}

fn sneaky_sock() {
    let _ = Sock::connect("127.0.0.1:80");
}
