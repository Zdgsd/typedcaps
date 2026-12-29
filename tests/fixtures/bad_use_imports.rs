// Grouped rename, plain leaf import, and glob import: all three
// hide the ambient path from a naive substring scan.
use std::env::*;
use std::fs::{read_to_string as rd, write};

fn grouped_rename() -> String {
    rd("x").unwrap_or_default()
}
fn plain_leaf() {
    let _ = write("x", "y");
}
fn glob_env() -> String {
    var("HOME").unwrap_or_default()
}
fn method_lookalike() -> u64 {
    // `.var(` is a method call, not the glob-imported env::var,
    // and must not be flagged on its own line's account.
    let v = Thing;
    v.var()
}
struct Thing;
impl Thing {
    fn var(&self) -> u64 { 1 }
}
