// Same generic names in different scopes: only `dirty::new` touches
// Fs. Callers of the clean one must not inherit its caps.
mod clean {
    pub struct Thing;
    impl Thing {
        pub fn new() -> u64 { 1 }
        pub fn join(&self) -> u64 { 2 }
    }
}
mod dirty {
    pub struct Thing;
    impl Thing {
        pub fn new(_fs: typedcaps::Fs) -> String {
            std::fs::read_to_string("x").unwrap_or_default()
        }
    }
}
fn uses_clean() -> u64 {
    let t = clean::Thing::new();
    t + clean::Thing.join()
}
fn ambiguous_bare() -> u64 {
    // `new` is defined in two scopes; bare call must not resolve.
    let _ = new();
    0
}
fn new() -> u64 { 3 }
