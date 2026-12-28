mod dirty {
    pub fn load() -> String {
        std::fs::read_to_string("x").unwrap_or_default()
    }
}
mod clean {
    pub fn load() -> u64 { 1 }
}
fn uses_dirty() -> String { dirty::load() }
fn uses_clean() -> u64 { clean::load() }
