//! Prints the computers nearby for some seconds, each time the list changes. It asks every address of
//! the home network for Remote Desktop: `cargo run --example nearby -- 10`

use std::time::{Duration, Instant};

use telescope_core::nearby::Browser;

fn main() {
    let seconds = std::env::args().nth(1).and_then(|s| s.parse().ok());
    let start = Instant::now();
    let browser = Browser::start(move |found| {
        println!(
            "{:.1} s, searching: {}",
            start.elapsed().as_secs_f32(),
            found.searching
        );
        for near in found.computers {
            println!("  {near:?}");
        }
    });
    std::thread::sleep(Duration::from_secs(seconds.unwrap_or(10)));
    drop(browser);
}
