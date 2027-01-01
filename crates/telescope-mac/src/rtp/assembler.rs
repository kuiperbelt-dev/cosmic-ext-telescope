// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! Groups RTP packets into access units and maps SSRCs to screen tiles.
//!
//! The host splits each frame into N horizontal tiles, each its own SSRC
//! with consecutive SSRC values; the lowest SSRC is the top tile. After a
//! re-negotiation (e.g. a resize) a fresh group of SSRCs appears and the old
//! one goes quiet, so the mapping is re-learned from traffic.
//!
//! An access unit whose marker arrived with packets missing is held for a
//! short wait so NACK retransmissions and reordered packets can fill it,
//! instead of being given up at once (which costs a keyframe). A host that
//! never retransmits makes every hold pure delay, so [`HoldPolicy`] stops
//! holding when holds keep failing.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::hevc;
use super::srtp::RtpPacket;

/// How often the receiver should call [`Assembler::evict`] (and retry
/// NACKs) while anything is pending.
pub const POLL_EVERY: Duration = Duration::from_millis(5);
/// A group whose marker hasn't arrived, with nothing after it in decode
/// order, is given up after this long without a packet.
const GROUP_TTL: Duration = Duration::from_millis(200);
const FLUSHED_TTL: Duration = Duration::from_secs(2);
/// Round trip assumed until the host reports one.
const DEFAULT_RTT: Duration = Duration::from_millis(25);
/// Host turnaround for a retransmission, plus jitter and reordering.
const TURNAROUND: Duration = Duration::from_millis(10);
/// Upper bound on the hold, whatever the round-trip estimate says. (The
/// floor is two turnarounds plus a poll, 25 ms.)
const MAX_WAIT: Duration = Duration::from_millis(300);
/// A group without its marker, with later traffic in its decode order, that
/// has had no packet for this long lost its tail rather than still arriving.
const QUIET: Duration = Duration::from_millis(10);
/// This many packets in a row behind an SSRC's last marker means its
/// sequence numbers restarted rather than stragglers arriving.
const STALE_RESET: u32 = 256;
pub(super) const ADOPT_MIN_PACKETS: u32 = 5;
pub(super) const INITIAL_SETTLE: Duration = Duration::from_millis(300);
pub(super) const BACKLOG_AGE: Duration = Duration::from_secs(3);
pub(super) const BACKLOG_MAX: usize = 4096;

/// One frame's worth of NAL units for one tile.
pub struct AccessUnit {
    pub ssrc: u32,
    pub nalus: Vec<Vec<u8>>,
    pub donl: Option<u16>,
    /// False if packets were lost; the NAL units that arrived whole are
    /// kept, for parameter sets and for concealment.
    pub complete: bool,
    /// Complete only because a hold let retransmissions or late packets in.
    pub recovered: bool,
    pub received: Instant,
}

impl AccessUnit {
    pub(super) fn bytes(&self) -> usize {
        self.nalus.iter().map(Vec::len).sum()
    }
}

/// Bounds on what is kept while packets are missing.
const MOST_GROUPS: usize = 512;
const MOST_PACKETS: usize = 8192;
/// Bytes kept of access units still arriving, and of those whose stream is not adopted yet. A
/// keyframe of the largest picture is a few megabytes.
pub(super) const MOST_BYTES: usize = 64 << 20;
/// Holds given up in a row, none filled, before auto mode stops holding.
pub const AUTO_GIVE_UP_HOLDS: u32 = 20;

/// Decides whether to hold. Holding stops after [`AUTO_GIVE_UP_HOLDS`] holds are given up without
/// one being filled (the host isn't answering NACKs, so each hold only adds latency before the
/// keyframe request), and resumes when a NACKed packet arrives after all. That packet may also
/// have been merely reordered, which costs at most another run of failed holds.
#[derive(Debug, Default)]
pub struct HoldPolicy {
    suspended: bool,
    unfilled: u32,
}

impl HoldPolicy {
    pub fn holding(&self) -> bool {
        !self.suspended
    }

    fn resolved(&mut self, filled: bool) {
        if filled {
            self.unfilled = 0;
            return;
        }
        self.unfilled = self.unfilled.saturating_add(1);
        if !self.suspended && self.unfilled >= AUTO_GIVE_UP_HOLDS {
            self.suspended = true;
            tracing::info!(
                "no retransmissions from the host; gaps now go straight to a keyframe request"
            );
        }
    }

    fn nacked_arrived(&mut self) {
        if self.suspended {
            *self = Self::default();
        }
    }
}

/// Hold outcomes since the last [`Assembler::take_stats`].
#[derive(Default, Clone, Copy)]
pub struct HoldStats {
    pub started: u32,
    pub filled: u32,
    pub given_up: u32,
    /// Complete linked access units whose DONL was behind the previous one
    /// emitted: nonzero means DONL is not one counter across the tiles.
    pub donl_backwards: u32,
}

struct Group {
    packets: Vec<(u16, bool, Vec<u8>)>,
    started: Instant,
    last_at: Instant,
    /// Earliest and latest sequence numbers, in wrapping order.
    first: u16,
    last: u16,
    /// Sequence number and arrival of the marker packet.
    marker: Option<(u16, Instant)>,
    /// DONL of the earliest packet: the host's decode order across SSRCs.
    donl: Option<u16>,
    /// Was waited on for missing packets.
    held: bool,
}

impl Group {
    fn new(now: Instant) -> Self {
        Self {
            packets: Vec::new(),
            started: now,
            last_at: now,
            first: 0,
            last: 0,
            marker: None,
            donl: None,
            held: false,
        }
    }

    fn insert(&mut self, seq: u16, marker: bool, payload: Vec<u8>, now: Instant) {
        let earliest = self.packets.is_empty() || seq.wrapping_sub(self.first) >= 0x8000;
        if self.packets.is_empty() || (!earliest && seq.wrapping_sub(self.last) < 0x8000) {
            self.last = seq;
        }
        if earliest {
            self.first = seq;
            self.donl = hevc::first_donl(&[(seq, payload.as_slice())]);
        }
        if marker {
            self.marker = Some((seq, now));
        }
        self.last_at = now;
        self.packets.push((seq, marker, payload));
    }

    fn bytes(&self) -> usize {
        self.packets.iter().map(|p| p.2.len()).sum()
    }

    /// Payloads in sequence order.
    fn payloads(&self) -> Vec<(u16, &[u8])> {
        let mut refs: Vec<(u16, &[u8])> =
            self.packets.iter().map(|p| (p.0, p.2.as_slice())).collect();
        refs.sort_by_key(|r| r.0.wrapping_sub(self.first));
        refs
    }
}

/// Whether group `a` (of SSRC `sa`) comes before `b` in decode order.
///
/// Within an SSRC that is sequence order. Across SSRCs it is DONL order:
/// Apple numbers access units across all tiles of the coded sequence, and
/// unlike arrival order that survives network reordering and a lost first
/// packet (every packet, FU fragments included, carries the DONL). Equal
/// DONLs fall back to tile order, missing ones to arrival.
fn before(sa: u32, a: &Group, sb: u32, b: &Group) -> bool {
    if sa == sb {
        return a.first.wrapping_sub(b.first) >= 0x8000;
    }
    match (a.donl, b.donl) {
        (Some(x), Some(y)) if x != y => x.wrapping_sub(y) >= 0x8000,
        (Some(_), Some(_)) => sa < sb,
        _ => a.started < b.started,
    }
}

/// Whether contiguous payloads that may lack whatever came before them make
/// a decodable IRAP access unit: the first packet starts a NAL, and the
/// first slice is an IRAP slice that begins its picture. Parameter sets
/// before it are kept if present; if they were lost the decoder uses the
/// ones it has, which mid-stream on one SSRC are current (a parameter
/// change comes with a new SSRC group, where nothing precedes the IRAP).
fn whole_irap(payloads: &[(u16, &[u8])]) -> bool {
    let Some((_, p)) = payloads.first() else {
        return false;
    };
    if p.len() >= 3 && hevc::nal_type(p) == hevc::NAL_FU && p[2] & 0x80 == 0 {
        return false;
    }
    hevc::depayload(payloads)
        .iter()
        .find(|n| hevc::is_slice(n))
        .is_some_and(|n| hevc::is_irap(n) && n.len() > 2 && n[2] & 0x80 != 0)
}

/// What to do with the first pending group in decode order.
enum Verdict {
    /// Not ready; `holding` if that is for missing packets rather than the
    /// rest of the access unit still arriving.
    Wait {
        holding: bool,
    },
    Emit {
        complete: bool,
    },
}

/// Access units leave in decode order: per SSRC, and across the adopted
/// tiles, which share one decoder and reference each other's pictures. When
/// the first one is held for missing packets, later ones (even complete)
/// wait behind it: decoding them first would decode against a missing
/// reference, and giving up on it to release them sooner would cost a
/// keyframe anyway. Their extra latency is bounded by the hold. SSRCs not
/// adopted are ordered on their own and never block the tiles.
pub struct Assembler {
    groups: HashMap<(u32, u32), Group>,
    /// Payload bytes in `groups`.
    bytes: usize,
    flushed: HashMap<(u32, u32), Instant>,
    last_marker: HashMap<u32, u16>,
    /// Packets dropped in a row per SSRC for being behind its last marker.
    stale: HashMap<u32, u32>,
    /// The adopted tile SSRCs, ordered together.
    linked: HashSet<u32>,
    rtt: Duration,
    stats: HoldStats,
    /// DONL of the last complete linked access unit emitted.
    last_linked_donl: Option<u16>,
    hold: HoldPolicy,
}

impl Default for Assembler {
    fn default() -> Self {
        Self {
            groups: HashMap::new(),
            bytes: 0,
            flushed: HashMap::new(),
            last_marker: HashMap::new(),
            stale: HashMap::new(),
            linked: HashSet::new(),
            rtt: DEFAULT_RTT,
            stats: HoldStats::default(),
            last_linked_donl: None,
            hold: HoldPolicy::default(),
        }
    }
}

impl Assembler {
    /// Orders these SSRCs' access units together (the adopted tiles).
    pub fn link(&mut self, ssrcs: &[u32]) {
        self.linked = ssrcs.iter().copied().collect();
        self.last_linked_donl = None;
    }

    /// Forgets every SSRC but the adopted ones.
    pub fn forget_others(&mut self) {
        let linked = &self.linked;
        self.groups.retain(|k, _| linked.contains(&k.0));
        self.bytes = self.groups.values().map(Group::bytes).sum();
        self.flushed.retain(|k, _| linked.contains(&k.0));
        self.last_marker.retain(|s, _| linked.contains(s));
        self.stale.retain(|s, _| linked.contains(s));
    }

    pub fn set_rtt(&mut self, rtt: Duration) {
        self.rtt = rtt;
    }

    /// When a NACK still unanswered should be sent again: about a round
    /// trip after the first.
    pub fn retry_after(&self) -> Duration {
        self.rtt + TURNAROUND
    }

    /// How long an access unit with missing packets is held after its
    /// marker: room for the NACK, one retry and its answer, plus a poll.
    pub fn wait(&self) -> Duration {
        (self.retry_after() * 2 + POLL_EVERY).min(MAX_WAIT)
    }

    /// Something is in progress, so [`evict`](Self::evict) has work to do.
    pub fn pending(&self) -> bool {
        !self.groups.is_empty()
    }

    pub fn take_stats(&mut self) -> HoldStats {
        std::mem::take(&mut self.stats)
    }

    pub fn nacked_arrived(&mut self) {
        self.hold.nacked_arrived();
    }

    /// Adds a packet; returns the access units it releases, in decode order.
    pub fn push(&mut self, pkt: RtpPacket, now: Instant) -> Vec<AccessUnit> {
        let key = (pkt.ssrc, pkt.ts);
        if self.flushed.contains_key(&key) {
            return Vec::new();
        }
        if let Some(&m) = self.last_marker.get(&pkt.ssrc)
            && pkt.seq.wrapping_sub(m.wrapping_add(1)) >= 0x8000
        {
            // Behind the last emitted access unit: a straggler for one
            // already emitted or given up.
            let n = self.stale.entry(pkt.ssrc).or_default();
            *n += 1;
            if *n < STALE_RESET {
                return Vec::new();
            }
            self.last_marker.remove(&pkt.ssrc);
        }
        self.stale.remove(&pkt.ssrc);
        if !self.groups.contains_key(&key) && self.groups.len() >= MOST_GROUPS {
            return Vec::new();
        }
        let size = pkt.payload.len();
        if self.bytes + size > MOST_BYTES {
            return Vec::new();
        }
        let g = self.groups.entry(key).or_insert_with(|| Group::new(now));
        if g.packets.len() >= MOST_PACKETS || g.packets.iter().any(|p| p.0 == pkt.seq) {
            return Vec::new();
        }
        g.insert(pkt.seq, pkt.marker, pkt.payload, now);
        self.bytes += size;
        let mut out = Vec::new();
        // Only a group with its marker can complete; time-based give-ups
        // happen in evict().
        if g.marker.is_some() {
            self.release(pkt.ssrc, now, &mut out);
        }
        out
    }

    /// Gives up on groups that waited too long: their access units come out
    /// incomplete (so the decoder asks for a keyframe), followed by any
    /// that were queued behind them.
    pub fn evict(&mut self, now: Instant) -> Vec<AccessUnit> {
        let mut ssrcs: HashSet<u32> = self.groups.keys().map(|k| k.0).collect();
        if let Some(&any) = ssrcs.iter().find(|s| self.linked.contains(s)) {
            ssrcs.retain(|s| *s == any || !self.linked.contains(s));
        }
        let mut out = Vec::new();
        for ssrc in ssrcs {
            self.release(ssrc, now, &mut out);
        }
        self.flushed
            .retain(|_, t| now.duration_since(*t) < FLUSHED_TTL);
        out
    }

    fn same_order(&self, a: u32, b: u32) -> bool {
        a == b || (self.linked.contains(&a) && self.linked.contains(&b))
    }

    /// The pending group ordered with `ssrc` that comes first.
    fn head(&self, ssrc: u32) -> Option<(u32, u32)> {
        self.groups
            .iter()
            .filter(|(k, _)| self.same_order(k.0, ssrc))
            .reduce(|a, b| if before(b.0.0, b.1, a.0.0, a.1) { b } else { a })
            .map(|(k, _)| *k)
    }

    fn verdict(&self, key: (u32, u32), now: Instant) -> Verdict {
        let g = &self.groups[&key];
        let Some((mseq, marker_at)) = g.marker else {
            // The marker is missing. Once later traffic shows the group's
            // tail was lost, allow the same wait for a retransmission.
            let later = self
                .groups
                .iter()
                .filter(|(k, _)| **k != key && self.same_order(k.0, key.0))
                .map(|(_, o)| o.started)
                .min();
            let deadline = match later {
                Some(t) => t.max(g.last_at) + self.wait(),
                None => g.last_at + GROUP_TTL,
            };
            if now >= deadline {
                return Verdict::Emit { complete: false };
            }
            // Only a detected gap, or a group gone quiet while later ones
            // arrive, is a hold; otherwise it is still arriving.
            let gap = g.packets.len() != g.last.wrapping_sub(g.first) as usize + 1
                || self
                    .last_marker
                    .get(&key.0)
                    .is_some_and(|&m| g.first != m.wrapping_add(1));
            let holding = later.is_some() && (gap || now >= g.last_at + QUIET);
            if holding && !self.hold.holding() {
                return Verdict::Emit { complete: false };
            }
            return Verdict::Wait { holding };
        };
        if g.last != mseq {
            // A packet after the marker in the same group: no retransmission
            // will make this whole.
            return Verdict::Emit { complete: false };
        }
        let contiguous = g.packets.len() == mseq.wrapping_sub(g.first) as usize + 1;
        let starts_after_prev = self
            .last_marker
            .get(&key.0)
            .is_none_or(|&m| g.first == m.wrapping_add(1));
        // An IRAP resets the shared DPB, so whatever came before it no
        // longer matters, as long as the access unit itself is whole from
        // its first slice.
        if contiguous && (starts_after_prev || whole_irap(&g.payloads())) {
            Verdict::Emit { complete: true }
        } else if !self.hold.holding() || now >= marker_at + self.wait() {
            Verdict::Emit { complete: false }
        } else {
            Verdict::Wait { holding: true }
        }
    }

    /// Emits groups in decode order for as long as the first is ready.
    fn release(&mut self, ssrc: u32, now: Instant, out: &mut Vec<AccessUnit>) {
        while let Some(key) = self.head(ssrc) {
            match self.verdict(key, now) {
                Verdict::Wait { holding } => {
                    if let Some(g) = self.groups.get_mut(&key)
                        && holding
                        && !g.held
                    {
                        g.held = true;
                        self.stats.started += 1;
                    }
                    break;
                }
                Verdict::Emit { complete } => out.push(self.emit(key, complete, now)),
            }
        }
    }

    fn emit(&mut self, key: (u32, u32), complete: bool, now: Instant) -> AccessUnit {
        let g = self.groups.remove(&key).expect("emitted group exists");
        self.bytes -= g.bytes();
        self.flushed.insert(key, now);
        if g.held {
            if complete {
                self.stats.filled += 1;
            } else {
                self.stats.given_up += 1;
            }
            self.hold.resolved(complete);
        }
        // Without a marker the end is unknown; the next group must start
        // after everything seen so far to count as contiguous. Never move
        // backwards.
        let end = g.marker.map_or(g.last, |m| m.0);
        match self.last_marker.get(&key.0) {
            Some(&m) if end.wrapping_sub(m) >= 0x8000 => {}
            _ => {
                self.last_marker.insert(key.0, end);
            }
        }
        let refs = g.payloads();
        let nalus = hevc::depayload(&refs);
        let donl = hevc::first_donl(&refs);
        if complete
            && self.linked.contains(&key.0)
            && let Some(d) = donl
        {
            if self
                .last_linked_donl
                .is_some_and(|p| d.wrapping_sub(p) >= 0x8000)
            {
                self.stats.donl_backwards += 1;
            }
            self.last_linked_donl = Some(d);
        }
        AccessUnit {
            ssrc: key.0,
            nalus,
            donl,
            complete,
            recovered: complete && g.held,
            received: g.started,
        }
    }
}
