//! How fast pictures reach the graphics card, for measuring.

use std::time::{Duration, Instant};

/// Since the last [`Numbers::take`].
#[derive(Clone, Debug, Default)]
pub struct Numbers {
    /// Frames with something new in them.
    pub uploads: u32,
    pub bytes: u64,
    pub upload_total: Duration,
    pub upload_worst: Duration,
    /// Longest time between two frames with something new.
    pub longest_gap: Duration,
    /// When the last one was; kept across takes.
    pub last: Option<Instant>,
    /// When each of the first few hundred uploads began.
    pub at: Vec<Instant>,
}

impl Numbers {
    pub(crate) fn upload(&mut self, started: Instant, bytes: u64) {
        let took = started.elapsed();
        self.uploads += 1;
        self.bytes += bytes;
        self.upload_total += took;
        self.upload_worst = self.upload_worst.max(took);
        if let Some(last) = self.last {
            self.longest_gap = self.longest_gap.max(started - last);
        }
        self.last = Some(started);
        if self.at.len() < 1000 {
            self.at.push(started);
        }
    }

    pub(crate) fn take(&mut self) -> Numbers {
        let taken = self.clone();
        *self = Numbers {
            last: self.last,
            ..Default::default()
        };
        taken
    }
}
