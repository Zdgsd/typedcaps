fn sneaky(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}
