// Strict mode: declared via strict_needs! and Needs bounds;
// token method calls are not ambient use.
use typedcaps::strict::{Fs, Needs};
use typedcaps::strict_needs;

strict_needs! {
    fn load(path: &str) needs (fs: Fs) as _ctx -> String {
        fs.read_to_string(path).unwrap_or_default()
    }
}

fn caller<'b, C: Needs<Fs<'b>>>(ctx: &C) -> String {
    load(ctx, "config.txt")
}
