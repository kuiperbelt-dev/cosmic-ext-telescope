// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! What goes back to the Mac about the media: receiver reports, keyframe requests,
//! retransmission requests, the audio keepalive and the cursor poll.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use super::video::DecoderMsg;
use super::{Shared, lock};
use crate::proto::messages;
use crate::proto::offers::MediaOffer;
use crate::rtp::rtcp;
use crate::rtp::srtp::{SrtcpSender, SrtpSender};

const TICK: Duration = Duration::from_millis(500);
const SR_EVERY_TICKS: u64 = 10;
const KEYFRAME_MIN_INTERVAL: Duration = Duration::from_millis(500);
const HEARTBEAT_PAYLOAD: [u8; 4] = [0x00, 0x68, 0x34, 0x00];
pub const AUDIO_PT: u8 = 101;
const IDLE_AFTER_MS: u64 = 1500;
const STALL_KEYFRAME_MS: u64 = 3000;
const AWAIT_KEYFRAME_RETRY_MS: u64 = 400;
const STALL_KEYFRAME_EVERY: Duration = Duration::from_millis(1500);
const STALL_RESET_MS: u64 = 8000;

/// Requests from the media threads to the feedback sender.
pub enum Feedback {
    /// Ask for a keyframe on one tile, or on every tile.
    Keyframe(Option<usize>),
    /// Retransmission request: media SSRC and lost sequence numbers.
    Nack(u32, Vec<u16>),
    /// The top tile decoded cleanly up to this DONL.
    LtrAck(u16),
}

pub struct Sockets {
    pub ctrl: UdpSocket,
    pub video: UdpSocket,
    pub ctrl_dest: SocketAddr,
    pub video_dest: SocketAddr,
}

struct Sender {
    shared: Arc<Shared>,
    s: Sockets,
    srtcp: SrtcpSender,
    audio: SrtpSender,
    our_ssrc: u32,
    fir_seq: u8,
    last_keyframe: HashMap<usize, Instant>,
    last_ltr: Option<u16>,
    last_stall_keyframe: Option<Instant>,
    stall_reset_done: bool,
    /// Tiles and kilobytes at the last log line.
    summed: (u64, u64),
}

impl Sender {
    fn ctrl(&mut self, rtcp: &[u8]) {
        let pkt = self.srtcp.protect(rtcp);
        if let Err(e) = self.s.ctrl.send_to(&pkt, self.s.ctrl_dest) {
            tracing::debug!("RTCP send: {e}");
        }
    }

    fn keyframe(&mut self, tile: Option<usize>) {
        let ssrcs = lock(&self.shared.tile_ssrcs).clone();
        if self.shared.since_ms(&self.shared.last_video_packet) > IDLE_AFTER_MS {
            return;
        }
        let targets = match tile {
            Some(t) => t..t + 1,
            None => 0..ssrcs.len(),
        };
        let now = Instant::now();
        for t in targets {
            let Some(&target) = ssrcs.get(t) else {
                continue;
            };
            if self
                .last_keyframe
                .get(&t)
                .is_some_and(|l| now.duration_since(*l) < KEYFRAME_MIN_INTERVAL)
            {
                continue;
            }
            self.last_keyframe.insert(t, now);
            self.fir_seq = self.fir_seq.wrapping_add(1);
            let pkt = rtcp::keyframe_request(self.our_ssrc, target, self.fir_seq);
            self.ctrl(&pkt);
        }
    }

    fn handle(&mut self, msg: Feedback) {
        match msg {
            Feedback::Keyframe(t) => self.keyframe(t),
            Feedback::Nack(ssrc, lost) => {
                if let Some(pkt) = rtcp::nack(self.our_ssrc, ssrc, &lost) {
                    self.ctrl(&pkt);
                }
            }
            Feedback::LtrAck(donl) => {
                if self.last_ltr != Some(donl) {
                    self.last_ltr = Some(donl);
                    let pkt = self.srtcp.protect(&rtcp::ltr_ack(self.our_ssrc, donl));
                    let _ = self.s.video.send_to(&pkt, self.s.video_dest);
                }
            }
        }
    }

    fn tick(&mut self, n: u64, dec: &SyncSender<DecoderMsg>) {
        let heartbeat = self.audio.protect(AUDIO_PT, &HEARTBEAT_PAYLOAD);
        let _ = self.s.ctrl.send_to(&heartbeat, self.s.ctrl_dest);

        let ssrcs = lock(&self.shared.tile_ssrcs).clone();
        let sources: Vec<rtcp::ReportSource> = {
            let mut stats = lock(&self.shared.rx_stats);
            let reports = lock(&self.shared.sender_reports);
            ssrcs
                .iter()
                .map(|&ssrc| {
                    let r = stats.get_mut(&ssrc).map(|s| s.report()).unwrap_or_default();
                    rtcp::ReportSource {
                        ssrc,
                        fraction_lost: r.fraction_lost,
                        cumulative_lost: r.cumulative_lost,
                        extended_seq: r.extended_seq,
                        jitter: r.jitter,
                        last_sr: reports
                            .get(&ssrc)
                            .map(|&(mid, at)| (mid, at.elapsed().as_secs_f64())),
                    }
                })
                .collect()
        };
        let mut report = Vec::new();
        if n.is_multiple_of(SR_EVERY_TICKS) {
            report.extend(rtcp::empty_sender_report(self.our_ssrc));
        }
        report.extend(rtcp::receiver_report(self.our_ssrc, &sources));
        self.ctrl(&report);

        self.check_stall(dec);
        // Every second at the start, where the stream settles, then once a minute.
        if n.is_multiple_of(2) && (n <= 40 || n.is_multiple_of(120)) && self.shared.is_connected() {
            self.sum_up(n / 2);
        }

        {
            let mut stats = lock(&self.shared.stats);
            stats.frames = self.shared.frames.load(Ordering::Relaxed);
            stats.bytes = self.shared.bytes.load(Ordering::Relaxed);
        }

        // The host sends cursor shapes only when asked; a 1x1 region keeps video off TCP.
        if let Some(c) = self.shared.control.get() {
            c.send(&messages::fbu_request(true, 0, 0, 1, 1));
        }
    }

    fn sum_up(&mut self, second: u64) {
        let c = &self.shared.counts;
        let take = |count: &std::sync::atomic::AtomicU64| count.swap(0, Ordering::Relaxed);
        let (tiles, kbytes) = (
            self.shared.frames.load(Ordering::Relaxed),
            self.shared.bytes.load(Ordering::Relaxed) / 1024,
        );
        let before = std::mem::replace(&mut self.summed, (tiles, kbytes));
        let rtt = lock(&self.shared.rtt).map_or(0, |r| r.as_millis());
        tracing::info!(
            "second {second}: {} tiles, {} KB, longest gap {} ms, {} broken, {} packets asked again, {} came, \
             round trip {rtt} ms, {} moves, {} clicks, {} keys",
            tiles - before.0,
            kbytes - before.1,
            take(&c.longest_gap),
            take(&c.broken),
            take(&c.asked_again),
            take(&c.came_late),
            take(&c.moves),
            take(&c.clicks),
            take(&c.keys),
        );
    }

    fn check_stall(&mut self, dec: &SyncSender<DecoderMsg>) {
        let flowing = self.shared.since_ms(&self.shared.last_video_packet) < IDLE_AFTER_MS;
        let stalled = self.shared.since_ms(&self.shared.last_frame);
        if flowing
            && (AWAIT_KEYFRAME_RETRY_MS..STALL_KEYFRAME_MS).contains(&stalled)
            && self.shared.awaiting_idr.load(Ordering::Relaxed)
        {
            self.keyframe(None);
        }
        if !flowing || stalled < STALL_KEYFRAME_MS || lock(&self.shared.tile_ssrcs).is_empty() {
            self.stall_reset_done = false;
            return;
        }
        if self
            .last_stall_keyframe
            .is_none_or(|t| t.elapsed() >= STALL_KEYFRAME_EVERY)
        {
            tracing::debug!("no picture for {stalled} ms; requesting keyframes");
            self.last_stall_keyframe = Some(Instant::now());
            self.keyframe(None);
        }
        if stalled > STALL_RESET_MS && !self.stall_reset_done {
            tracing::warn!(
                "video stalled for {} s; resetting the decoder",
                stalled / 1000
            );
            self.stall_reset_done = true;
            let _ = dec.send(DecoderMsg::Reset { new_stream: false });
        }
    }
}

pub fn feedback(
    shared: Arc<Shared>,
    sockets: Sockets,
    offer: MediaOffer,
    rx: Receiver<Feedback>,
    dec: SyncSender<DecoderMsg>,
) {
    let mut sender = Sender {
        shared: shared.clone(),
        s: sockets,
        srtcp: SrtcpSender::new(&offer.video_key_v),
        audio: SrtpSender::new(&offer.audio_key_v, offer.audio_ssrc),
        our_ssrc: offer.video_ssrc,
        fir_seq: 0,
        last_keyframe: HashMap::new(),
        last_ltr: None,
        last_stall_keyframe: None,
        stall_reset_done: false,
        summed: (0, 0),
    };
    let mut next_tick = Instant::now();
    let mut n = 0u64;
    while !shared.stopped() {
        if Instant::now() >= next_tick {
            n += 1;
            sender.tick(n, &dec);
            next_tick = Instant::now() + TICK;
        }
        match rx.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
            Ok(msg) => sender.handle(msg),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
