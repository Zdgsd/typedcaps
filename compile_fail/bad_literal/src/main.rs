//! MUST NOT COMPILE: refinement literal 101 for Percent (<= 100),
//! rejected at compile time by const evaluation.

use typedcaps::refinement_const;

const fn percent_ok(v: &u8) -> bool {
    *v <= 100
}
refinement_const!(Percent, u8, percent_ok);

const BAD: Percent = Percent::new_const(101);

fn main() {
    println!("{}", BAD.get());
}
