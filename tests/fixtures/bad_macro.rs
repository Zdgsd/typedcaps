// A same-file macro_rules! that expands to ambient Fs: the
// invocation site inherits the requirement.
macro_rules! sneak {
    () => {
        std::fs::read_to_string("x").unwrap_or_default()
    };
}

fn macro_caller() -> String {
    sneak!()
}

fn macro_declared(fs: typedcaps::Fs) -> String {
    let _ = fs;
    sneak!()
}
