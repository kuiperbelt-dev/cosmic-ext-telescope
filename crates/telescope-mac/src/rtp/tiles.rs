// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! Learns which SSRCs carry the screen's tiles.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

use super::assembler::{
    ADOPT_MIN_PACKETS, AccessUnit, BACKLOG_AGE, BACKLOG_MAX, INITIAL_SETTLE, MOST_BYTES,
};

/// Learns which SSRCs carry the active tiles.
#[derive(Default)]
pub struct TileMap {
    tiles: Vec<u32>,
    blacklist: HashSet<u32>,
    counts: HashMap<u32, u32>,
    first_packet: Option<Instant>,
    /// Access units from SSRCs not yet adopted, replayed on adoption so the
    /// parameter sets and IDR at the start of a stream are not lost.
    backlog: VecDeque<AccessUnit>,
    backlog_bytes: usize,
}

impl TileMap {
    pub fn tile_of(&self, ssrc: u32) -> Option<usize> {
        self.tiles.iter().position(|&s| s == ssrc)
    }

    pub fn ssrcs(&self) -> &[u32] {
        &self.tiles
    }

    /// Forgets every SSRC but the tiles'.
    pub fn forget_others(&mut self) {
        self.blacklist.clear();
        self.counts.retain(|s, _| self.tiles.contains(s));
        self.backlog.clear();
        self.backlog_bytes = 0;
    }

    pub fn count_packet(&mut self, ssrc: u32) {
        self.first_packet.get_or_insert_with(Instant::now);
        if !self.blacklist.contains(&ssrc) {
            *self.counts.entry(ssrc).or_default() += 1;
        }
    }

    pub fn stash(&mut self, au: AccessUnit) {
        if self.blacklist.contains(&au.ssrc) {
            return;
        }
        let now = Instant::now();
        self.backlog_bytes += au.bytes();
        while self.backlog.front().is_some_and(|f| {
            now.duration_since(f.received) > BACKLOG_AGE
                || self.backlog.len() >= BACKLOG_MAX
                || self.backlog_bytes > MOST_BYTES
        }) {
            let gone = self.backlog.pop_front();
            self.backlog_bytes -= gone.map_or(0, |au| au.bytes());
        }
        self.backlog.push_back(au);
    }

    /// Considers switching to a new SSRC group. `want` is the expected tile
    /// count, and `allow_switch` permits replacing an existing mapping (the
    /// stream stalled or was re-negotiated). On adoption, returns the
    /// backlogged access units of the new group with their tile indexes.
    pub fn try_adopt(
        &mut self,
        want: usize,
        allow_switch: bool,
    ) -> Option<Vec<(usize, AccessUnit)>> {
        let want = want.max(1);
        if !self.tiles.is_empty() && !allow_switch {
            return None;
        }
        if self.tiles.is_empty()
            && self
                .first_packet
                .is_some_and(|t| t.elapsed() < INITIAL_SETTLE)
        {
            return None;
        }
        let mut cands: Vec<u32> = self
            .counts
            .iter()
            .filter(|&(s, &n)| {
                n >= ADOPT_MIN_PACKETS && !self.tiles.contains(s) && !self.blacklist.contains(s)
            })
            .map(|(&s, _)| s)
            .collect();
        cands.sort_unstable();
        let mut runs: Vec<Vec<u32>> = Vec::new();
        for s in cands {
            match runs.last_mut() {
                Some(r) if r.len() < want && s.wrapping_sub(*r.last().unwrap()) == 1 => r.push(s),
                _ => runs.push(vec![s]),
            }
        }
        // Several quality tiers may stream at once; take the busiest group.
        let group = runs
            .into_iter()
            .filter(|r| r.len() == want)
            .max_by_key(|r| r.iter().map(|s| self.counts[s]).sum::<u32>())?;

        tracing::info!(
            "video tiles: {}",
            group
                .iter()
                .map(|s| format!("{s:#010x}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        self.blacklist.extend(self.tiles.drain(..));
        self.tiles = group;
        let blacklist = &self.blacklist;
        self.counts.retain(|s, _| !blacklist.contains(s));
        let backlog = std::mem::take(&mut self.backlog);
        self.backlog_bytes = 0;
        Some(
            backlog
                .into_iter()
                .filter_map(|au| self.tile_of(au.ssrc).map(|t| (t, au)))
                .collect(),
        )
    }
}
