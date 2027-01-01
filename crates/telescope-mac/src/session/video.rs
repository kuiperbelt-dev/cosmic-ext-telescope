// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! Receives the video packets, asks again for missing ones, and hands whole access units to the
//! decoder.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Sender, SyncSender};
use std::time::{Duration, Instant};

use super::{Feedback, Shared, lock};
use crate::proto::offers::SRTP_BLOB_LEN;
use crate::rtp::assembler::{AccessUnit, Assembler, POLL_EVERY};
use crate::rtp::rtcp;
use crate::rtp::srtp::{SrtcpReceiver, SrtpReceiver};
use crate::rtp::stats::ReceiverStats;
use crate::rtp::tiles::TileMap;

const NACK_MAX_GAP: u16 = 32;
/// Cap on NACKed packets tracked for a retry.
const NACK_PENDING_MAX: usize = 512;
/// Weight of a new round-trip sample in the smoothed estimate.
const RTT_GAIN: f64 = 0.125;
/// Socket read timeout while nothing is pending.
const IDLE_POLL: Duration = Duration::from_millis(100);
const ADOPT_EVERY: Duration = Duration::from_millis(50);
/// No decoded picture for this long allows switching to another SSRC group.
const SWITCH_AFTER_STALL_MS: u64 = 2000;
/// A new offer allows switching to a new SSRC group for this long.
const SWITCH_AFTER_REOFFER_MS: u64 = 5000;
/// More SSRCs than this are not tracked.
const MOST_STREAMS: usize = 256;

pub enum DecoderMsg {
    Au {
        tile: usize,
        au: AccessUnit,
    },
    /// Start over from the next keyframe; `new_stream` after another SSRC group was adopted.
    Reset {
        new_stream: bool,
    },
}

/// Keeps the host's sender reports (for our receiver reports) and folds any report blocks echoing
/// our own reports into the round-trip estimate.
pub fn record_sender_reports(shared: &Shared, rtcp: &[u8]) {
    let now = Instant::now();
    {
        let mut reports = lock(&shared.sender_reports);
        for (ssrc, mid32) in rtcp::sender_reports(rtcp) {
            if reports.len() >= MOST_STREAMS {
                reports.clear();
            }
            reports.insert(ssrc, (mid32, now));
        }
    }
    let Some(ours) = shared.control.get().map(|c| c.video_ssrc) else {
        return;
    };
    let samples = rtcp::round_trips(rtcp, ours, rtcp::ntp_middle_now());
    let mut rtt = lock(&shared.rtt);
    for s in samples {
        *rtt = Some(rtt.map_or(s, |r| r.mul_f64(1.0 - RTT_GAIN) + s.mul_f64(RTT_GAIN)));
    }
}

/// Sends access units to the decoder, or stashes those of SSRCs not yet adopted. False once the
/// decoder is gone.
fn route(tiles: &mut TileMap, dec: &SyncSender<DecoderMsg>, aus: Vec<AccessUnit>) -> bool {
    for au in aus {
        match tiles.tile_of(au.ssrc) {
            Some(tile) => {
                if dec.send(DecoderMsg::Au { tile, au }).is_err() {
                    return false;
                }
            }
            None => tiles.stash(au),
        }
    }
    true
}

/// NACKs each still-missing packet once more `retry` after the first request, and forgets packets
/// once the assembler (holding for `wait`) will have given up on them.
fn retry_nacks(
    nacked: &mut HashMap<(u32, u16), (Instant, bool)>,
    retry: Duration,
    wait: Duration,
    now: Instant,
    fb: &Sender<Feedback>,
) {
    let mut again: HashMap<u32, Vec<u16>> = HashMap::new();
    nacked.retain(|&(ssrc, seq), (at, retried)| {
        let age = now.duration_since(*at);
        if age >= wait {
            return false;
        }
        if !*retried && age >= retry {
            *retried = true;
            again.entry(ssrc).or_default().push(seq);
        }
        true
    });
    for (ssrc, lost) in again {
        let _ = fb.send(Feedback::Nack(ssrc, lost));
    }
}

pub fn video_rx(
    shared: Arc<Shared>,
    sock: UdpSocket,
    key: [u8; SRTP_BLOB_LEN],
    dec: SyncSender<DecoderMsg>,
    fb: Sender<Feedback>,
) {
    let mut srtp = SrtpReceiver::new(&key);
    let srtcp = SrtcpReceiver::new(&key);
    let mut asm = Assembler::default();
    let mut tiles = TileMap::default();
    let mut next_seq: HashMap<u32, u16> = HashMap::new();
    let mut nacked: HashMap<(u32, u16), (Instant, bool)> = HashMap::new();
    let mut seen = HashSet::new();
    let mut buf = vec![0u8; 65536];
    let mut last_evict = Instant::now();
    let mut last_adopt = Instant::now();
    let mut polling = false;
    let mut bad = 0u64;

    while !shared.stopped() {
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => {
                let pkt = &buf[..n];
                if rtcp::is_rtcp(pkt) {
                    if let Some(data) = srtcp.unprotect(pkt) {
                        record_sender_reports(&shared, &data);
                    }
                } else if let Some(p) = srtp.unprotect(pkt) {
                    let now = Instant::now();
                    shared.touch(&shared.last_video_packet);
                    shared.bytes.fetch_add(n as u64, Ordering::Relaxed);
                    if !seen.contains(&p.ssrc) {
                        // Every resize brings new ones. The tiles on the screen stay.
                        if seen.len() >= MOST_STREAMS {
                            seen = tiles.ssrcs().iter().copied().collect();
                            srtp.forget(|s| seen.contains(&s) || s == p.ssrc);
                            tiles.forget_others();
                            asm.forget_others();
                        }
                        seen.insert(p.ssrc);
                    }
                    tiles.count_packet(p.ssrc);
                    if tiles.tile_of(p.ssrc).is_some() {
                        if nacked.remove(&(p.ssrc, p.seq)).is_some() {
                            asm.nacked_arrived();
                            shared.counts.came_late.fetch_add(1, Ordering::Relaxed);
                        }
                        let expected = *next_seq.entry(p.ssrc).or_insert(p.seq);
                        let gap = p.seq.wrapping_sub(expected);
                        if gap < 0x8000 {
                            if gap > 0 && gap < NACK_MAX_GAP {
                                let lost: Vec<u16> =
                                    (0..gap).map(|i| expected.wrapping_add(i)).collect();
                                if nacked.len() < NACK_PENDING_MAX {
                                    nacked
                                        .extend(lost.iter().map(|&s| ((p.ssrc, s), (now, false))));
                                }
                                shared
                                    .counts
                                    .asked_again
                                    .fetch_add(lost.len() as u64, Ordering::Relaxed);
                                let _ = fb.send(Feedback::Nack(p.ssrc, lost));
                            }
                            next_seq.insert(p.ssrc, p.seq.wrapping_add(1));
                        }
                        let (index, at) = (srtp.last_index(), shared.since_start());
                        match lock(&shared.rx_stats).entry(p.ssrc) {
                            Entry::Occupied(mut e) => e.get_mut().record(index, p.ts, at),
                            Entry::Vacant(e) => {
                                e.insert(ReceiverStats::new(index, p.ts, at));
                            }
                        }
                    }
                    let aus = asm.push(p, now);
                    if !route(&mut tiles, &dec, aus) {
                        return;
                    }
                } else if n > 1 {
                    bad += 1;
                    if bad.is_power_of_two() {
                        tracing::debug!("{bad} undecryptable video packets");
                    }
                }
            }
            Err(e) if super::timed_out(&e) => {}
            Err(e) => {
                tracing::debug!("video socket: {e}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        let now = Instant::now();
        if now.duration_since(last_evict) >= POLL_EVERY {
            last_evict = now;
            if let Some(rtt) = *lock(&shared.rtt) {
                asm.set_rtt(rtt);
            }
            if !route(&mut tiles, &dec, asm.evict(now)) {
                return;
            }
            retry_nacks(&mut nacked, asm.retry_after(), asm.wait(), now, &fb);
            asm.take_stats();
            let busy = asm.pending() || !nacked.is_empty();
            if busy != polling {
                polling = busy;
                let _ = sock.set_read_timeout(Some(if busy { POLL_EVERY } else { IDLE_POLL }));
            }
        }
        if now.duration_since(last_adopt) >= ADOPT_EVERY {
            last_adopt = now;
            let want = shared.tiles.load(Ordering::Relaxed) as usize;
            let reneg = shared.renegotiated.load(Ordering::Relaxed);
            let allow_switch = tiles.ssrcs().len() != want
                || shared.since_ms(&shared.last_frame) > SWITCH_AFTER_STALL_MS
                || (reneg != 0 && shared.since_ms(&shared.renegotiated) < SWITCH_AFTER_REOFFER_MS);
            if let Some(backlog) = tiles.try_adopt(want, allow_switch) {
                let ssrcs = tiles.ssrcs().to_vec();
                asm.link(&ssrcs);
                srtp.forget(|s| ssrcs.contains(&s));
                next_seq.clear();
                nacked.clear();
                *lock(&shared.tile_ssrcs) = ssrcs;
                lock(&shared.rx_stats).clear();
                shared.renegotiated.store(0, Ordering::Relaxed);
                shared.touch(&shared.last_frame);
                let _ = dec.send(DecoderMsg::Reset { new_stream: true });
                for (tile, au) in backlog {
                    let _ = dec.send(DecoderMsg::Au { tile, au });
                }
                let _ = fb.send(Feedback::Keyframe(None));
            }
        }
    }
}
