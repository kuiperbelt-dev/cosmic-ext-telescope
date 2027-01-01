//! Prints how an address is read and what the computer there offers:
//! `cargo run --example look -- 127.0.0.1:5900`

use telescope_core::Address;
use telescope_core::probe::{Offer, Timeouts, look};

fn main() {
    let Some(typed) = std::env::args().nth(1) else {
        eprintln!("usage: look ADDRESS");
        std::process::exit(2);
    };
    let address = match Address::parse(&typed) {
        Ok(address) => address,
        Err(error) => {
            println!("not an address: {error:?}");
            std::process::exit(1);
        }
    };
    println!("address: {address:?}");
    let offer = look(&address, Timeouts::default());
    println!("offer: {offer:?}");
    if matches!(offer, Offer::One { .. } | Offer::Two { .. }) {
        println!("kind: {:?}", offer.kind());
    }
}
