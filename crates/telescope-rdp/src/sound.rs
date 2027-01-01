//! Plays the other computer's sound on the desktop's sound server.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ironrdp_rdpsnd::client::RdpsndClientHandler;
use ironrdp_rdpsnd::pdu::{AudioFormat, PitchPdu, VolumePdu, WaveFormat};

use crate::link::lock;

use telescope_sound::CHANNELS;
/// The most sound held back, in seconds. Older sound is dropped so it stays with the picture.
const HELD: f32 = 0.3;

struct Block {
    rate: u32,
    samples: Vec<i16>,
}

#[derive(Debug)]
pub struct Sound {
    formats: Vec<AudioFormat>,
    on: Arc<AtomicBool>,
    player: SyncSender<Block>,
}

impl Sound {
    pub fn new(on: Arc<AtomicBool>) -> Self {
        let pcm = |rate: u32| AudioFormat {
            format: WaveFormat::PCM,
            n_channels: CHANNELS,
            n_samples_per_sec: rate,
            n_avg_bytes_per_sec: rate * 4,
            n_block_align: 4,
            bits_per_sample: 16,
            data: None,
        };
        let (player, blocks) = mpsc::sync_channel::<Block>(32);
        let playing = Arc::clone(&on);
        // The device's stream stays on the thread that opened it.
        let _ = thread::Builder::new()
            .name("rdp-sound".into())
            .spawn(move || {
                let queue = Arc::new(Mutex::new(VecDeque::new()));
                let mut stream: Option<(u32, telescope_sound::Stream)> = None;
                loop {
                    let block = blocks.recv_timeout(Duration::from_millis(500));
                    if matches!(block, Err(mpsc::RecvTimeoutError::Disconnected)) {
                        return;
                    }
                    if !playing.load(Ordering::Relaxed) {
                        stream = None;
                        lock(&queue).clear();
                        continue;
                    }
                    let Ok(block) = block else { continue };
                    if stream.as_ref().map(|s| s.0) != Some(block.rate) {
                        lock(&queue).clear();
                        stream = match open(block.rate, &queue) {
                            Ok(s) => Some((block.rate, s)),
                            Err(error) => {
                                tracing::warn!(%error, "no sound output");
                                return;
                            }
                        };
                    }
                    let most = (block.rate as f32 * HELD) as usize * usize::from(CHANNELS);
                    let mut queue = lock(&queue);
                    queue.extend(block.samples);
                    let over = queue.len().saturating_sub(most);
                    queue.drain(..over - over % usize::from(CHANNELS));
                }
            });
        Self {
            formats: vec![pcm(48000), pcm(44100)],
            on,
            player,
        }
    }
}

fn open(rate: u32, queue: &Arc<Mutex<VecDeque<i16>>>) -> Result<telescope_sound::Stream, String> {
    let queue = Arc::clone(queue);
    telescope_sound::open(rate, move |out| {
        let mut queue = lock(&queue);
        out.fill_with(|| queue.pop_front().unwrap_or(0));
    })
}

impl RdpsndClientHandler for Sound {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.formats
    }

    fn wave(&mut self, format: &AudioFormat, _timestamp: u32, data: Cow<'_, [u8]>) {
        if !self.on.load(Ordering::Relaxed) {
            return;
        }
        let samples = data
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        // A full queue means the device is stuck; the sound is dropped, the session goes on.
        let _ = self.player.try_send(Block {
            rate: format.n_samples_per_sec,
            samples,
        });
    }

    fn set_volume(&mut self, _volume: VolumePdu) {}

    fn set_pitch(&mut self, _pitch: PitchPdu) {}

    fn close(&mut self) {}
}
