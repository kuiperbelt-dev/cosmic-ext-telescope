// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! RFC 3550 receiver statistics for one media source: loss (A.3) and
//! interarrival jitter (A.8), as reported in RR blocks.
//!
//! Packets are identified by their SRTP index (ROC << 16 | seq), which the
//! auth tag has already proven, so A.1's restart/dropout heuristics aren't
//! needed: a long outage is plain loss and the extended sequence number
//! never goes backwards.
//!
//! Unlike A.1, only unique packets count as received: duplicates and
//! retransmissions of packets already seen are recognized within a window
//! behind the highest index and ignored, and anything older than that (or
//! older than the first packet) is ignored too. Received therefore never
//! exceeds expected and cumulative loss is never negative. A retransmission
//! that fills a hole does count, so loss the NACKs repaired is not reported.

use std::time::Duration;

/// RTP clock of the video streams.
pub const VIDEO_CLOCK_HZ: u64 = 90_000;

/// Indexes remembered behind the highest one for duplicate detection.
const WINDOW: u64 = 1024;

/// Largest cumulative loss a report block can carry (24-bit signed).
const MAX_CUMULATIVE_LOST: i64 = 0x7f_ffff;

/// A transit-time change larger than this is a timestamp discontinuity
/// (encoder restart, long pause), not jitter; it only resets the baseline.
const MAX_TRANSIT_JUMP: u32 = 10 * VIDEO_CLOCK_HZ as u32;

/// Values for one RR report block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Report {
    /// Lost fraction since the previous report, as a fixed-point /256.
    pub fraction_lost: u8,
    /// Packets lost since the first one, clamped to 0..=0x7fffff.
    pub cumulative_lost: i32,
    pub extended_seq: u32,
    /// Interarrival jitter in RTP timestamp units.
    pub jitter: u32,
}

/// Statistics for one SSRC.
pub struct ReceiverStats {
    /// Highest SRTP index seen.
    max: u64,
    /// Index of the first packet.
    base: u64,
    received: u64,
    expected_prior: u64,
    received_prior: u64,
    /// Bit per index in the window behind `max`.
    seen: [u64; WINDOW as usize / 64],
    /// RTP timestamp of the last frame used for jitter.
    jitter_ts: Option<u32>,
    /// Previous relative transit time, in RTP units.
    transit: Option<u32>,
    /// Jitter ×16 in RTP units (A.8's integer form).
    jitter16: u32,
}

impl ReceiverStats {
    /// Starts tracking at the first packet received.
    pub fn new(index: u64, ts: u32, arrival: Duration) -> Self {
        let mut s = Self {
            max: index,
            base: index,
            received: 1,
            expected_prior: 0,
            received_prior: 0,
            seen: [0; WINDOW as usize / 64],
            jitter_ts: None,
            transit: None,
            jitter16: 0,
        };
        s.mark(index);
        s.update_jitter(ts, arrival);
        s
    }

    fn bit(index: u64) -> (usize, u64) {
        let i = (index % WINDOW) as usize;
        (i / 64, 1 << (i % 64))
    }

    fn mark(&mut self, index: u64) {
        let (w, b) = Self::bit(index);
        self.seen[w] |= b;
    }

    /// Records a packet's SRTP index, RTP timestamp and arrival time (from
    /// any fixed origin).
    pub fn record(&mut self, index: u64, ts: u32, arrival: Duration) {
        if index > self.max {
            // Forget the window slots the new range reuses.
            if index - self.max >= WINDOW {
                self.seen = [0; WINDOW as usize / 64];
            } else {
                for i in self.max + 1..index {
                    let (w, b) = Self::bit(i);
                    self.seen[w] &= !b;
                }
            }
            self.max = index;
            self.mark(index);
            self.received += 1;
            self.update_jitter(ts, arrival);
        } else if index >= self.base && self.max - index < WINDOW {
            // Late or duplicate. Not used for jitter: a retransmission's
            // transit time says nothing about the path.
            let (w, b) = Self::bit(index);
            if self.seen[w] & b == 0 {
                self.seen[w] |= b;
                self.received += 1;
            }
        }
    }

    /// A.8, once per frame. A tile's packets share the frame's timestamp but
    /// leave the host as a burst, so their spacing is pacing, not path
    /// jitter; only the first packet of each new timestamp counts (as in
    /// libwebrtc).
    fn update_jitter(&mut self, ts: u32, arrival: Duration) {
        if self.jitter_ts.replace(ts) == Some(ts) {
            return;
        }
        let arrival = (arrival.as_nanos() * VIDEO_CLOCK_HZ as u128 / 1_000_000_000) as u32;
        let transit = arrival.wrapping_sub(ts);
        if let Some(prev) = self.transit.replace(transit) {
            let d = (transit.wrapping_sub(prev) as i32).unsigned_abs();
            if d <= MAX_TRANSIT_JUMP {
                self.jitter16 = self
                    .jitter16
                    .wrapping_add(d)
                    .wrapping_sub(self.jitter16.wrapping_add(8) >> 4);
            }
        }
    }

    pub fn expected(&self) -> u64 {
        self.max - self.base + 1
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn extended_seq(&self) -> u32 {
        self.max as u32
    }

    /// Interarrival jitter in RTP units.
    pub fn jitter(&self) -> u32 {
        self.jitter16 >> 4
    }

    /// Builds a report block and starts the next fraction-lost interval
    /// (A.3).
    pub fn report(&mut self) -> Report {
        let expected = self.expected();
        let lost = expected as i64 - self.received as i64;
        let expected_interval = expected - self.expected_prior;
        let lost_interval = expected_interval as i64 - (self.received - self.received_prior) as i64;
        self.expected_prior = expected;
        self.received_prior = self.received;
        let fraction_lost = if expected_interval == 0 || lost_interval <= 0 {
            0
        } else {
            ((lost_interval << 8) / expected_interval as i64).min(255) as u8
        };
        Report {
            fraction_lost,
            cumulative_lost: lost.clamp(0, MAX_CUMULATIVE_LOST) as i32,
            extended_seq: self.extended_seq(),
            jitter: self.jitter(),
        }
    }
}
