// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! Feeds access units to the decoder library and puts the pictures on the screen. All tiles share
//! one decoder, since they are parts of one coded stream.
//!
//! After a loss the picture stays as it was until the next keyframe.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use telescope_session::{Event, Tile};

use super::video::DecoderMsg;
use super::{Feedback, Shared, lock};
use crate::decoder::{BACKENDS, Backend, Decoder, Frame};
use crate::rtp::assembler::AccessUnit;
use crate::rtp::hevc;

/// Access units a hardware decoder may take without giving a picture before it counts as broken.
const HW_GRACE_AUS: u32 = 120;
/// Parameter sets kept; the stream has one or two.
const MOST_PPS: usize = 64;

#[derive(Default)]
struct ParamSets {
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: BTreeMap<u32, Vec<u8>>,
}

impl ParamSets {
    fn absorb(&mut self, nal: &[u8]) {
        match hevc::nal_type(nal) {
            hevc::NAL_VPS => self.vps = Some(nal.to_vec()),
            hevc::NAL_SPS => self.sps = Some(nal.to_vec()),
            hevc::NAL_PPS => {
                if let Some(id) = hevc::pps_id(nal)
                    && (self.pps.len() < MOST_PPS || self.pps.contains_key(&id))
                {
                    self.pps.insert(id, nal.to_vec());
                }
            }
            _ => {}
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        for nal in self.vps.iter().chain(&self.sps).chain(self.pps.values()) {
            push_annexb(out, nal);
        }
    }
}

fn push_annexb(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(nal);
}

struct DecodeLoop {
    shared: Arc<Shared>,
    fb: Sender<Feedback>,
    decoder: Decoder,
    params: ParamSets,
    active_sps: Option<Vec<u8>>,
    awaiting_idr: bool,
    pts: i64,
    /// Tile and DONL of each access unit fed, by its pts.
    origin: HashMap<i64, (usize, Option<u16>)>,
    /// Access units a hardware backend has taken without a picture yet.
    fed_without_output: Option<u32>,
    dead: bool,
}

impl DecodeLoop {
    /// Opens the decoder anew, the next backend if `next`.
    fn restart(&mut self, next: bool) {
        let at = BACKENDS
            .iter()
            .position(|&b| b == self.decoder.backend)
            .unwrap_or(0);
        let from = BACKENDS[(at + usize::from(next)).min(BACKENDS.len() - 1)];
        match Decoder::open_first(from) {
            Some(decoder) => {
                if decoder.backend != self.decoder.backend {
                    tracing::info!("video decoder: {:?}", decoder.backend);
                }
                self.decoder = decoder;
            }
            None => self.dead = true,
        }
        self.awaiting_idr = true;
        self.origin.clear();
        self.fed_without_output = (self.decoder.backend != Backend::Software).then_some(0);
    }

    fn access_unit(&mut self, tile: usize, au: AccessUnit) {
        for nal in au
            .nalus
            .iter()
            .filter(|n| n.len() > 2 && hevc::is_param_set(n))
        {
            self.params.absorb(nal);
        }
        if !au.complete {
            self.shared.counts.broken.fetch_add(1, Ordering::Relaxed);
            let _ = self.fb.send(Feedback::Keyframe(Some(tile)));
            self.awaiting_idr = true;
            return;
        }
        if !au.nalus.iter().any(|n| !n.is_empty() && hevc::is_slice(n)) {
            return;
        }
        let irap = au.nalus.iter().any(|n| !n.is_empty() && hevc::is_irap(n));
        if self.awaiting_idr && !irap {
            return;
        }
        let size = au.nalus.iter().map(|n| n.len() + 4).sum::<usize>();
        let mut annexb = Vec::with_capacity(size + 256);
        if irap {
            if self.params.sps.is_none() || self.params.pps.is_empty() {
                let _ = self.fb.send(Feedback::Keyframe(Some(tile)));
                return;
            }
            if self.active_sps.is_some() && self.active_sps != self.params.sps {
                self.restart(false);
            }
            self.active_sps = self.params.sps.clone();
            self.awaiting_idr = false;
            self.params.write(&mut annexb);
        }
        for nal in au
            .nalus
            .iter()
            .filter(|n| !n.is_empty() && (!irap || !hevc::is_param_set(n)))
        {
            push_annexb(&mut annexb, nal);
        }

        self.pts += 1;
        self.origin.insert(self.pts, (tile, au.donl));
        let (ok, broken) = self.decoder.feed(&annexb, self.pts, false);
        if !ok {
            self.awaiting_idr = true;
            let _ = self.fb.send(Feedback::Keyframe(Some(tile)));
        }
        let floor = self.pts - 256;
        self.origin.retain(|&p, _| p > floor);
        let mut pictures = 0;
        while let Some(frame) = self.decoder.take() {
            pictures += 1;
            self.publish(frame);
        }
        if let Some(n) = self.fed_without_output.as_mut() {
            if pictures > 0 {
                self.fed_without_output = None;
            } else {
                *n += 1;
            }
        }
        let silent = self.fed_without_output.is_some_and(|n| n >= HW_GRACE_AUS);
        if silent || broken {
            tracing::warn!(
                "the {:?} decoder cannot show this stream; using the next",
                self.decoder.backend
            );
            self.decoder.remember_broken();
            self.restart(true);
            let _ = self.fb.send(Feedback::Keyframe(None));
        }
    }

    fn publish(&mut self, frame: Frame) {
        let Some((tile, donl)) = self.origin.remove(&frame.pts()) else {
            return;
        };
        if frame.damaged() {
            let _ = self.fb.send(Feedback::Keyframe(Some(tile)));
        } else if let (0, Some(donl)) = (tile, donl) {
            let _ = self.fb.send(Feedback::LtrAck(donl));
        }
        if self.shared.is_connected() {
            let gap = self.shared.since_ms(&self.shared.last_frame);
            self.shared
                .counts
                .longest_gap
                .fetch_max(gap, Ordering::Relaxed);
        }
        self.shared.touch(&self.shared.last_frame);
        let (width, height) = frame.size();
        // The canvas is as tall as the Mac said, where that belongs to these tiles: around a resize
        // it speaks of the next ones. Otherwise it is as tall as the tiles together.
        let tiles = self.shared.tiles.load(Ordering::Relaxed).max(1);
        let whole = height.saturating_mul(tiles);
        let canvas = lock(&self.shared.canvas)
            .map(|c| c.1)
            .filter(|c| (whole.saturating_sub(height) + 1..=whole).contains(c))
            .unwrap_or(whole);
        let placed = Tile {
            y: height.saturating_mul(tile as u32),
            planes: Arc::new(frame),
        };
        let told = self
            .shared
            .screen
            .put_tiles(width, canvas, [(tile, placed)]);
        self.shared.frames.fetch_add(1, Ordering::Relaxed);
        // The first picture proves the other side: it could only be made with the keys that the
        // password's proof unwraps. The session counts as connected from here.
        if self.shared.connected() {
            self.shared.emit(Event::Connected);
            self.shared.emit(Event::Picture);
        } else if told {
            self.shared.emit(Event::Picture);
        }
    }
}

pub fn decode(shared: Arc<Shared>, rx: Receiver<DecoderMsg>, fb: Sender<Feedback>) {
    let Some(decoder) = Decoder::open_first(Backend::Cuda) else {
        shared.fail(telescope_session::End::Failed("no video decoder".into()));
        return;
    };
    tracing::info!("video decoder: {:?}", decoder.backend);
    let hardware = decoder.backend != Backend::Software;
    let mut state = DecodeLoop {
        shared: shared.clone(),
        fb,
        decoder,
        params: ParamSets::default(),
        active_sps: None,
        awaiting_idr: true,
        pts: 0,
        origin: HashMap::new(),
        fed_without_output: hardware.then_some(0),
        dead: false,
    };
    while !shared.stopped() && !state.dead {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(DecoderMsg::Au { tile, au }) => state.access_unit(tile, au),
            Ok(DecoderMsg::Reset { new_stream }) => {
                if new_stream {
                    state.params = ParamSets::default();
                    state.active_sps = None;
                }
                state.restart(false);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        shared
            .awaiting_idr
            .store(state.awaiting_idr, Ordering::Relaxed);
    }
    if state.dead {
        shared.fail(telescope_session::End::Failed(
            "the video decoder broke".into(),
        ));
    }
}
