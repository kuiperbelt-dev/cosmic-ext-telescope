// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! The Mac's sound. A packet is decoded as it arrives and played after a reserve that is as long as
//! the network's packets are late: short on a cable, so that sound stays with the picture (which is
//! shown at once), longer where packets come in bursts, so that there are no gaps.

pub mod aac;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::rtp::srtp::RtpPacket;
use crate::session::lock;
use aac::{CHANNELS, RATE};

/// The reserve on a steady network, and the most it grows to.
const LEAST: f64 = 0.040;
const MOST: f64 = 0.200;
/// Held beyond the lateness seen.
const SPARE: f64 = 0.015;
/// How fast a late packet is forgotten: a second of reserve in this many seconds.
const FORGET: f64 = 0.002;
/// How fast the two computers' clocks may drift apart.
const DRIFT: f64 = 0.000_2;
/// Sound beyond the reserve by this much is dropped, so that a stall is never played late.
const OVER: f64 = 0.080;
/// The output is closed after this long without sound.
const IDLE_CLOSE: Duration = Duration::from_secs(5);
/// Lost packets made up for, at most.
const MOST_CONCEALED: u16 = 3;
/// A packet this little behind the last one is late; further behind, the Mac started over.
const LATE: u16 = 50;

/// How late packets come, from each one's arrival and its time in the stream.
#[derive(Default)]
struct Lateness {
    /// Arrival minus stream time of the fastest packet lately, and when that was last looked at.
    fastest: Option<(f64, f64)>,
    peak: f64,
}

impl Lateness {
    /// Takes a packet that arrived at `now` and belongs at `at` in the stream, both in seconds, and
    /// returns the reserve to hold.
    fn reserve(&mut self, now: f64, at: f64) -> f64 {
        let transit = now - at;
        let (fastest, then) = self.fastest.unwrap_or((transit, now));
        let passed = (now - then).max(0.0);
        let mut fastest = transit.min(fastest + passed * DRIFT);
        // A jump of a second or more is another stream's clock.
        if (transit - fastest).abs() > 1.0 {
            fastest = transit;
            self.peak = 0.0;
        }
        self.fastest = Some((fastest, now));
        self.peak = (transit - fastest).max(self.peak - passed * FORGET);
        (self.peak + SPARE).clamp(LEAST, MOST)
    }
}

fn samples(seconds: f64) -> usize {
    (seconds * f64::from(RATE)) as usize * CHANNELS
}

/// Sound waiting to be played.
struct Waiting {
    queue: VecDeque<i16>,
    reserve: f64,
    /// Playing, rather than filling up again after running dry.
    playing: bool,
}

impl Waiting {
    fn push(&mut self, sound: &[i16]) {
        self.queue.extend(sound);
        if self.queue.len() > samples(self.reserve + OVER) {
            let over = self.queue.len() - samples(self.reserve);
            self.queue.drain(..over - over % CHANNELS);
        }
    }

    fn pull(&mut self, out: &mut [i16]) {
        self.playing |= self.queue.len() >= samples(self.reserve);
        let mut n = 0;
        if self.playing {
            n = out.len().min(self.queue.len());
            for (o, s) in out.iter_mut().zip(self.queue.drain(..n)) {
                *o = s;
            }
            self.playing = n == out.len();
        }
        out[n..].fill(0);
    }
}

/// The output, on a thread of its own: opened when something is heard, closed when nothing is.
struct Output {
    waiting: Arc<Mutex<Waiting>>,
    heard: SyncSender<()>,
}

impl Output {
    fn new() -> Option<Output> {
        let waiting = Arc::new(Mutex::new(Waiting {
            queue: VecDeque::new(),
            reserve: LEAST,
            playing: false,
        }));
        let (heard, woken) = mpsc::sync_channel::<()>(1);
        let queue = waiting.clone();
        thread::Builder::new()
            .name("mac-sound".into())
            .spawn(move || {
                let mut stream: Option<telescope_sound::Stream> = None;
                let mut failed = false;
                loop {
                    match woken.recv_timeout(IDLE_CLOSE) {
                        Ok(()) if stream.is_none() && !failed => {
                            let queue = queue.clone();
                            let fill = move |out: &mut [i16]| lock(&queue).pull(out);
                            match telescope_sound::open(RATE, fill) {
                                Ok(opened) => stream = Some(opened),
                                Err(error) => {
                                    tracing::warn!(%error, "no sound output");
                                    failed = true;
                                }
                            }
                        }
                        Ok(()) => {}
                        Err(RecvTimeoutError::Timeout) => {
                            stream = None;
                            lock(&queue).queue.clear();
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            })
            .ok()?;
        Some(Output { waiting, heard })
    }
}

/// Takes the sound packets of one session.
pub struct Receiver {
    decoder: aac::Decoder,
    output: Output,
    on: Arc<AtomicBool>,
    began: Instant,
    lateness: Lateness,
    last_seq: Option<u16>,
    failures: u64,
}

impl Receiver {
    pub fn new(on: Arc<AtomicBool>) -> Result<Receiver, &'static str> {
        let decoder = aac::Decoder::new()?;
        let output = Output::new().ok_or("no thread for sound")?;
        Ok(Receiver {
            decoder,
            output,
            on,
            began: Instant::now(),
            lateness: Lateness::default(),
            last_seq: None,
            failures: 0,
        })
    }

    pub fn packet(&mut self, rtp: &RtpPacket) {
        let mut lost = 0;
        if let Some(last) = self.last_seq {
            let ahead = rtp.seq.wrapping_sub(last);
            if ahead == 0 || last.wrapping_sub(rtp.seq) <= LATE {
                return;
            }
            // Behind by more, or far ahead, is the Mac starting its sound over: nothing is missing.
            if ahead < 0x8000 {
                lost = ahead - 1;
            }
        }
        self.last_seq = Some(rtp.seq);
        if !self.on.load(Ordering::Relaxed) {
            lock(&self.output.waiting).queue.clear();
            return;
        }
        let reserve = self.lateness.reserve(
            self.began.elapsed().as_secs_f64(),
            f64::from(rtp.ts) / f64::from(RATE),
        );
        for _ in 0..lost.min(MOST_CONCEALED) {
            if let Some(sound) = self.decoder.conceal() {
                lock(&self.output.waiting).push(sound);
            }
        }
        let Some(sound) = self.decoder.decode(&rtp.payload) else {
            self.failures += 1;
            if self.failures == 1 {
                tracing::warn!("a sound packet could not be decoded");
            }
            return;
        };
        let silent = sound.iter().all(|&s| s == 0);
        let mut waiting = lock(&self.output.waiting);
        waiting.reserve = reserve;
        // Silence with nothing waiting is not played: the Mac sends it all the time.
        if silent && waiting.queue.is_empty() {
            return;
        }
        waiting.push(sound);
        drop(waiting);
        if !silent {
            let _ = self.output.heard.try_send(());
        }
    }
}
