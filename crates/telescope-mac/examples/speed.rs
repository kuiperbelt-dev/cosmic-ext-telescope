//! How fast the decoder library decodes a raw HEVC (Annex B) file here:
//! `cargo run -p telescope-mac --example speed -- FILE`, after `cargo build -p telescope-hevc`.

use std::time::Instant;

use telescope_mac::decoder::{BACKENDS, Decoder};
use telescope_session::Planes;

/// Splits an Annex B stream into access units, one picture each.
fn access_units(data: &[u8]) -> Vec<Vec<u8>> {
    let starts: Vec<usize> = (0..data.len().saturating_sub(3))
        .filter(|&i| data[i..i + 3] == [0, 0, 1])
        .map(|i| i + 3)
        .collect();
    let (mut units, mut unit, mut has_slice) = (Vec::new(), Vec::new(), false);
    for (k, &start) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |&n| n - 3);
        while end > start && data[end - 1] == 0 {
            end -= 1;
        }
        let nal = &data[start..end];
        let kind = (nal[0] >> 1) & 0x3f;
        let first_slice = kind <= 31 && nal.len() > 2 && nal[2] & 0x80 != 0;
        if has_slice && (first_slice || (32..=40).contains(&kind)) {
            units.push(std::mem::take(&mut unit));
            has_slice = false;
        }
        unit.extend_from_slice(&[0, 0, 0, 1]);
        unit.extend_from_slice(nal);
        has_slice |= kind <= 31;
    }
    units.push(unit);
    units
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("an HEVC file")?;
    let units = access_units(&std::fs::read(path)?);
    telescope_mac::decoder::available()?;
    for backend in BACKENDS {
        let Some(mut decoder) = Decoder::open(backend) else {
            println!("{backend:?}: not here");
            continue;
        };
        let started = Instant::now();
        let (mut pictures, mut size, mut layout) = (0, (0, 0), None);
        for (i, unit) in units.iter().enumerate() {
            let (_, broken) = decoder.feed(unit, i as i64, false);
            if broken {
                break;
            }
            while let Some(frame) = decoder.take() {
                pictures += 1;
                size = frame.size();
                layout = Some(frame.layout());
            }
        }
        let took = started.elapsed().as_secs_f64();
        println!(
            "{backend:?}: {pictures} pictures of {}x{} {layout:?} in {took:.2} s: {:.0} a second",
            size.0,
            size.1,
            pictures as f64 / took
        );
    }
    Ok(())
}
