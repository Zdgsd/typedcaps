//! MUST NOT COMPILE in a seatbelted consumer crate: minting the
//! root requires `unsafe`, and consumer crates forbid it.
#![forbid(unsafe_code)]

use typedcaps::strict::Root;

fn main() {
    let _root = unsafe { Root::ambient() };
}
