//! The one way sessions open the sound output. What to hold back and what to drop is each
//! protocol's own, in the function that fills the output.

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};

pub use cpal::Stream;

pub const CHANNELS: u16 = 2;

/// Starts playing stereo at `rate` on the default output. `fill` writes each piece as the device
/// wants it. The stream plays until dropped and has to stay on the thread that opened it.
pub fn open(
    rate: u32,
    mut fill: impl FnMut(&mut [i16]) + Send + 'static,
) -> Result<Stream, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no output device")?;
    let config = cpal::StreamConfig {
        channels: CHANNELS,
        sample_rate: rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let stream = device
        .build_output_stream(
            &config,
            move |out: &mut [i16], _| fill(out),
            |error| tracing::warn!(%error, "sound output"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}
