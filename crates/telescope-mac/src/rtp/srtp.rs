// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! SRTP / SRTCP (RFC 3711) with AES-256-CM and HMAC-SHA1-80.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use aes::Aes256;
use aes::cipher::{BlockEncrypt, KeyInit, KeyIvInit, StreamCipher, generic_array::GenericArray};
use hmac::{Hmac, Mac};
use sha1::Sha1;

use crate::proto::offers::SRTP_BLOB_LEN;

const TAG_LEN: usize = 10;
const RTP_HEADER: usize = 12;

type Ctr = ctr::Ctr128BE<Aes256>;
type HmacSha1 = Hmac<Sha1>;

/// Session keys derived from a 46-byte master blob for one label set.
#[derive(Clone)]
struct SessionKeys {
    cipher: [u8; 32],
    auth: [u8; 20],
    salt: [u8; 14],
}

fn kdf(master: &[u8; 32], salt: &[u8], label: u8, out: &mut [u8]) {
    let aes = Aes256::new(GenericArray::from_slice(master));
    let mut iv = [0u8; 16];
    iv[..14].copy_from_slice(&salt[..14]);
    iv[7] ^= label;
    for (i, chunk) in out.chunks_mut(16).enumerate() {
        let mut block = iv;
        block[14..16].copy_from_slice(&(i as u16).to_be_bytes());
        let mut b = GenericArray::from(block);
        aes.encrypt_block(&mut b);
        chunk.copy_from_slice(&b[..chunk.len()]);
    }
}

impl SessionKeys {
    fn derive(blob: &[u8; SRTP_BLOB_LEN], rtcp: bool) -> Self {
        let master: [u8; 32] = blob[..32].try_into().unwrap();
        let salt = &blob[32..];
        let base = if rtcp { 3 } else { 0 };
        let mut k = Self {
            cipher: [0; 32],
            auth: [0; 20],
            salt: [0; 14],
        };
        kdf(&master, salt, base, &mut k.cipher);
        kdf(&master, salt, base + 1, &mut k.auth);
        kdf(&master, salt, base + 2, &mut k.salt);
        k
    }

    fn tag(&self, parts: &[&[u8]]) -> [u8; TAG_LEN] {
        let mut m = <HmacSha1 as Mac>::new_from_slice(&self.auth).expect("any key length");
        for p in parts {
            m.update(p);
        }
        m.finalize().into_bytes()[..TAG_LEN].try_into().unwrap()
    }

    fn rtp_iv(&self, ssrc: u32, index: u64) -> [u8; 16] {
        let mut iv = [0u8; 16];
        iv[..14].copy_from_slice(&self.salt);
        for (i, b) in ssrc.to_be_bytes().iter().enumerate() {
            iv[4 + i] ^= b;
        }
        for (i, b) in index.to_be_bytes()[2..].iter().enumerate() {
            iv[8 + i] ^= b;
        }
        iv
    }

    fn rtcp_iv(&self, ssrc: u32, index: u32) -> [u8; 16] {
        let mut iv = [0u8; 16];
        iv[..14].copy_from_slice(&self.salt);
        for (i, b) in ssrc.to_be_bytes().iter().enumerate() {
            iv[4 + i] ^= b;
        }
        for (i, b) in index.to_be_bytes().iter().enumerate() {
            iv[10 + i] ^= b;
        }
        iv
    }

    fn apply(&self, iv: [u8; 16], data: &mut [u8]) {
        Ctr::new(&self.cipher.into(), &iv.into()).apply_keystream(data);
    }
}

/// A decrypted RTP packet.
pub struct RtpPacket {
    pub ssrc: u32,
    pub seq: u16,
    pub ts: u32,
    pub marker: bool,
    pub pt: u8,
    pub payload: Vec<u8>,
}

/// Indexes remembered behind the highest one, to tell a late packet from a repeated one.
const WINDOW: u64 = 1024;
/// A sender that starts its numbers over is believed once its old ones have stopped for this long,
/// so that packets recorded earlier and sent again by somebody else are not.
const STARTED_OVER: Duration = Duration::from_millis(300);
/// Senders kept.
const MOST_SENDERS: usize = 512;

/// What has been received from one SSRC. An index is the rollover count and the sequence number.
struct Received {
    max: u64,
    /// A bit for each index in the window up to `max`.
    seen: [u64; WINDOW as usize / 64],
    /// The highest rollover count proven, also before the sender started over.
    top_roc: u32,
    /// When a packet was last taken.
    at: Instant,
}

impl Received {
    fn new(index: u64, top_roc: u32, now: Instant) -> Self {
        let mut new = Self {
            max: index,
            seen: [0; WINDOW as usize / 64],
            top_roc,
            at: now,
        };
        new.mark(index);
        new
    }

    /// Marks an index; false when it was marked before.
    fn mark(&mut self, index: u64) -> bool {
        let i = (index % WINDOW) as usize;
        let (word, bit) = (&mut self.seen[i / 64], 1 << (i % 64));
        let new = *word & bit == 0;
        *word |= bit;
        new
    }

    /// Rollover counts the packet with this sequence number may have, the likeliest first.
    fn rocs(&self, seq: u16) -> [u32; 6] {
        let (roc, max_seq) = ((self.max >> 16) as u32, self.max as u16);
        let ahead = i32::from(seq) - i32::from(max_seq);
        let guess = match ahead {
            0x8000.. => roc.saturating_sub(1),
            ..=-0x8000 => roc.saturating_add(1),
            _ => roc,
        };
        let top = self.top_roc;
        [
            guess,
            guess.saturating_add(1),
            guess.saturating_sub(1),
            // A sender that starts over counts from the beginning again.
            0,
            top,
            top.saturating_add(1),
        ]
    }

    /// Whether an authentic packet is new, rather than sent again.
    fn take(&mut self, index: u64, now: Instant) -> bool {
        if index > self.max {
            if index - self.max >= WINDOW {
                self.seen = [0; WINDOW as usize / 64];
            } else {
                for i in self.max + 1..=index {
                    let i = (i % WINDOW) as usize;
                    self.seen[i / 64] &= !(1 << (i % 64));
                }
            }
            self.max = index;
            self.top_roc = self.top_roc.max((index >> 16) as u32);
            self.mark(index);
        } else if self.max - index >= WINDOW || !self.mark(index) {
            if now.duration_since(self.at) < STARTED_OVER {
                return false;
            }
            *self = Self::new(index, self.top_roc, now);
        }
        self.at = now;
        true
    }
}

/// SRTP receiver with per-SSRC rollover tracking. Every packet is taken once.
pub struct SrtpReceiver {
    keys: SessionKeys,
    senders: HashMap<u32, Received>,
    /// SRTP index (ROC << 16 | seq) of the last packet unprotected.
    last_index: u64,
}

impl SrtpReceiver {
    pub fn new(blob: &[u8; SRTP_BLOB_LEN]) -> Self {
        Self {
            keys: SessionKeys::derive(blob, false),
            senders: HashMap::new(),
            last_index: 0,
        }
    }

    /// The packet index of the last successful `unprotect`: the extended
    /// sequence number, with the rollover count proven by the auth tag.
    pub fn last_index(&self) -> u64 {
        self.last_index
    }

    pub fn forget(&mut self, keep: impl Fn(u32) -> bool) {
        self.senders.retain(|s, _| keep(*s));
    }

    /// Notes an authentic packet; false when it was taken before.
    fn take(&mut self, ssrc: u32, index: u64, now: Instant) -> bool {
        if let Some(sender) = self.senders.get_mut(&ssrc) {
            return sender.take(index, now);
        }
        if self.senders.len() >= MOST_SENDERS
            && let Some(oldest) = self.senders.iter().min_by_key(|s| s.1.at).map(|s| *s.0)
        {
            self.senders.remove(&oldest);
        }
        let new = Received::new(index, (index >> 16) as u32, now);
        self.senders.insert(ssrc, new);
        true
    }

    pub fn unprotect(&mut self, pkt: &[u8]) -> Option<RtpPacket> {
        if pkt.len() < RTP_HEADER + TAG_LEN || pkt[0] >> 6 != 2 {
            return None;
        }
        let body_len = pkt.len() - TAG_LEN;
        let (body, tag) = pkt.split_at(body_len);
        let seq = u16::from_be_bytes([pkt[2], pkt[3]]);
        let ssrc = u32::from_be_bytes(pkt[8..12].try_into().unwrap());

        let rocs = self
            .senders
            .get(&ssrc)
            .map_or([0, 1, 0, 0, 0, 0], |s| s.rocs(seq));
        let roc = rocs
            .into_iter()
            .find(|r| self.keys.tag(&[body, &r.to_be_bytes()]) == tag)?;

        let cc = (pkt[0] & 0x0f) as usize;
        let mut hdr = RTP_HEADER + 4 * cc;
        if pkt[0] & 0x10 != 0 {
            if hdr + 4 > body_len {
                return None;
            }
            hdr += 4 + 4 * u16::from_be_bytes([pkt[hdr + 2], pkt[hdr + 3]]) as usize;
        }
        if hdr > body_len {
            return None;
        }
        let index = u64::from(roc) << 16 | u64::from(seq);
        if !self.take(ssrc, index, Instant::now()) {
            return None;
        }
        self.last_index = index;
        let mut payload = body[hdr..].to_vec();
        self.keys.apply(self.keys.rtp_iv(ssrc, index), &mut payload);

        Some(RtpPacket {
            ssrc,
            seq,
            ts: u32::from_be_bytes(pkt[4..8].try_into().unwrap()),
            marker: pkt[1] & 0x80 != 0,
            pt: pkt[1] & 0x7f,
            payload,
        })
    }
}

/// SRTP sender, for the audio keepalive the host expects.
pub struct SrtpSender {
    keys: SessionKeys,
    ssrc: u32,
    index: u64,
    ts: u32,
}

impl SrtpSender {
    pub fn new(blob: &[u8; SRTP_BLOB_LEN], ssrc: u32) -> Self {
        Self {
            keys: SessionKeys::derive(blob, false),
            ssrc,
            index: 0,
            ts: 0,
        }
    }

    pub fn protect(&mut self, pt: u8, payload: &[u8]) -> Vec<u8> {
        let packet = self.protect_at(pt, false, self.ts, payload);
        self.ts = self.ts.wrapping_add(480);
        packet
    }

    /// The same with a chosen marker and timestamp, for the tests' stand-in.
    #[doc(hidden)]
    pub fn protect_at(&mut self, pt: u8, marker: bool, ts: u32, payload: &[u8]) -> Vec<u8> {
        let seq = self.index as u16;
        let roc = (self.index >> 16) as u32;
        let mut out = Vec::with_capacity(RTP_HEADER + payload.len() + TAG_LEN);
        out.extend_from_slice(&[0x80, (pt & 0x7f) | (u8::from(marker) << 7)]);
        out.extend_from_slice(&seq.to_be_bytes());
        out.extend_from_slice(&ts.to_be_bytes());
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        out.extend_from_slice(payload);
        self.keys.apply(
            self.keys.rtp_iv(self.ssrc, self.index),
            &mut out[RTP_HEADER..],
        );
        let tag = self.keys.tag(&[&out, &roc.to_be_bytes()]);
        out.extend_from_slice(&tag);
        self.index += 1;
        out
    }
}

/// SRTCP sender.
pub struct SrtcpSender {
    keys: SessionKeys,
    index: u32,
}

impl SrtcpSender {
    pub fn new(blob: &[u8; SRTP_BLOB_LEN]) -> Self {
        Self {
            keys: SessionKeys::derive(blob, true),
            index: 0,
        }
    }

    pub fn protect(&mut self, rtcp: &[u8]) -> Vec<u8> {
        debug_assert!(rtcp.len() >= 8);
        let index = self.index & 0x7fff_ffff;
        self.index = self.index.wrapping_add(1);
        let ssrc = u32::from_be_bytes(rtcp[4..8].try_into().unwrap());
        let mut out = rtcp.to_vec();
        self.keys
            .apply(self.keys.rtcp_iv(ssrc, index), &mut out[8..]);
        out.extend_from_slice(&(0x8000_0000 | index).to_be_bytes());
        let tag = self.keys.tag(&[&out]);
        out.extend_from_slice(&tag);
        out
    }
}

/// SRTCP receiver.
pub struct SrtcpReceiver {
    keys: SessionKeys,
}

impl SrtcpReceiver {
    pub fn new(blob: &[u8; SRTP_BLOB_LEN]) -> Self {
        Self {
            keys: SessionKeys::derive(blob, true),
        }
    }

    pub fn unprotect(&self, pkt: &[u8]) -> Option<Vec<u8>> {
        if pkt.len() < 8 + 4 + TAG_LEN {
            return None;
        }
        let (body, tag) = pkt.split_at(pkt.len() - TAG_LEN);
        if self.keys.tag(&[body]) != tag {
            return None;
        }
        let e_index = u32::from_be_bytes(body[body.len() - 4..].try_into().unwrap());
        let mut out = body[..body.len() - 4].to_vec();
        if e_index & 0x8000_0000 != 0 {
            let ssrc = u32::from_be_bytes(out[4..8].try_into().unwrap());
            self.keys.apply(
                self.keys.rtcp_iv(ssrc, e_index & 0x7fff_ffff),
                &mut out[8..],
            );
        }
        Some(out)
    }
}
