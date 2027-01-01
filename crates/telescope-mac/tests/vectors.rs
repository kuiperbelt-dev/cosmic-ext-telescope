// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! Byte-for-byte vectors from the iShareScreen reference (its encryptors and message builders) with
//! fixed inputs. They pin the wire format to an implementation known to work against real Macs.

use std::io::Cursor;

use telescope_mac::proto::messages::{self, DisplayRequest};
use telescope_mac::proto::record::{Opened, RecordKeys, RecordOpener, RecordSealer};
use telescope_mac::proto::{clipboard, offers, wire};
use telescope_mac::rtp::rtcp;
use telescope_mac::rtp::srtp::{SrtcpReceiver, SrtcpSender, SrtpReceiver, SrtpSender};

const SRTP0: &str = "806500000000000011223344e61ff78171622103f46bf9f375ef";
const SRTP1: &str = "80650001000001e0112233442472631bdd1dc1bd4d9cf1d365d5";
const KEYFRAME: &str = "80c90001aabbccdd84ce0004aabbccdd00000000010203040700000081ce0002aabbccdd0102030480c0000101020304";
const KEYFRAME_SRTCP0: &str = "80c90001aabbccddf102c7a6d44d18b02b9e3ac6e4b100a82a0168497c4928ae84bfc52534aae5a266442f1eb3e99331800000006d09dc31795b00fa968e";
const NACK: &str = "80c90001aabbccdd81cd0005aabbccdd010203040064000500750000008c0000";
const LTR: &str = "80cc0003aabbccdd0000000500001234";
const LTR_SRTCP1: &str = "80cc0003aabbccdd73321f1bfe80620d80000001fac37922258b4f79bafb";
const BLOB1103: &str = "00000001f39ebcb1c9015b786c0d98dccd780bd82903f3e55692697a3b10bbaeaab20ac1";
const REC0: &str = "0020b9240a240eb5b5e0533f37f46b64c974776d981fda19bff1e3e47a46836f8a17";
const REC1: &str = "0040a4a57000855917519acce2d6c5af24776e85c012b42cffa32c4b73e3c6285fe202c9d74dd4309368957046c26e34e31a698f6d0db2b49bd8c9a3f8123f470d6d";
const VD: &str = "1d0001300001000100000000012870697070696e205669727475616c20446973706c61790000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000010000000443b8ba2f434fd17400000f00000008700000000000000007000500000c80000007080000064000000384404e0000000000000000000000000960000005dc000004b0000002ee404e0000000000000000000000000c80000007080000064000000384404e000000000000000000000000096000000546000004b0000002a3404e000000000000000000000000088a0000058600000445000002c3404e00000000000000000000";
const KEY: &str = "040100000000ffe3";
const PTR: &str = "10005a8e07a1cd34c75988f2edfd55ccc3b4";
const CLIP: &str = "1f000000000000000000003600000036789c62606060646060102b284dcac94cd62b2d49b3d02dc849ccccd32d49ad286140009e8cc32b7372f2b9caf38b725200000000ffff";
const AUTO: &str = "1500000100000000";
const REQ: &str = "0b00000000000000";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

const OURS: u32 = 0xAABBCCDD;
const MEDIA: u32 = 0x01020304;

#[test]
fn media_packets_match_the_reference() {
    let key: [u8; 46] = std::array::from_fn(|i| i as u8);
    let mut tx = SrtpSender::new(&key, 0x11223344);
    assert_eq!(tx.protect(101, &[0x00, 0x68, 0x34, 0x00]), hex(SRTP0));
    assert_eq!(tx.protect(101, &[0x00, 0x68, 0x34, 0x00]), hex(SRTP1));
    let p = SrtpReceiver::new(&key).unprotect(&hex(SRTP1)).unwrap();
    assert_eq!((p.ssrc, p.seq, p.pt), (0x11223344, 1, 101));
    assert_eq!(p.payload, [0x00, 0x68, 0x34, 0x00]);

    assert_eq!(rtcp::keyframe_request(OURS, MEDIA, 7), hex(KEYFRAME));
    assert_eq!(
        rtcp::nack(OURS, MEDIA, &[100, 101, 103, 117, 140]).unwrap(),
        hex(NACK)
    );
    assert_eq!(rtcp::ltr_ack(OURS, 0x1234), hex(LTR));
    // Reports from the Mac are told apart from its media.
    assert!(rtcp::is_rtcp(&hex(KEYFRAME)) && !rtcp::is_rtcp(&hex(SRTP1)));

    let key: [u8; 46] = std::array::from_fn(|i| (i * 7 + 3) as u8);
    let mut tx = SrtcpSender::new(&key);
    assert_eq!(tx.protect(&hex(KEYFRAME)), hex(KEYFRAME_SRTCP0));
    assert_eq!(tx.protect(&hex(LTR)), hex(LTR_SRTCP1));
    assert_eq!(
        SrtcpReceiver::new(&key)
            .unprotect(&hex(LTR_SRTCP1))
            .unwrap(),
        hex(LTR)
    );
}

#[test]
fn the_control_connection_matches_the_reference() {
    let auth: [u8; 16] = std::array::from_fn(|i| 16 + i as u8);
    let keys = RecordKeys::unwrap(&hex(BLOB1103), &auth).unwrap();
    assert_eq!(
        keys.key,
        std::array::from_fn::<u8, 16, _>(|i| 100 + i as u8)
    );
    let mut sealer = RecordSealer::new(&keys);
    assert_eq!(sealer.seal(&hex("0400000100000061")).unwrap(), hex(REC0));
    assert_eq!(sealer.seal(&[b'x'; 40]).unwrap(), hex(REC1));
    let mut opener = RecordOpener::new(&keys);
    let mut bytes = Cursor::new([hex(REC0), hex(REC1)].concat());
    assert!(
        matches!(opener.read(&mut bytes).unwrap(), Opened::Message(m) if m == hex("0400000100000061"))
    );
    assert!(matches!(opener.read(&mut bytes).unwrap(), Opened::Message(m) if m == [b'x'; 40]));

    let req = DisplayRequest {
        width: 1600,
        height: 900,
        scale: 2.0,
    };
    assert_eq!(
        messages::display_configuration(&req, b"pippin Virtual Display"),
        hex(VD)
    );
    assert_eq!(messages::key_event(true, 0xffe3), hex(KEY));
    let k: [u8; 16] = std::array::from_fn(|i| 100 + i as u8);
    assert_eq!(
        messages::encrypted_pointer_event(&k, 1, 1234, 567),
        hex(PTR)
    );
    // Deflate output differs between zlib versions: the header and what inflates are compared.
    let (ours, theirs) = (clipboard::send_text("h\u{e9}llo\nworld"), hex(CLIP));
    assert_eq!(ours[..12], theirs[..12]);
    let inflate = |m: &[u8]| {
        let mut out = Vec::new();
        let _ = std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&m[16..]), &mut out);
        out
    };
    assert_eq!(inflate(&ours), inflate(&theirs));
    assert_eq!(
        clipboard::content_from_message(&theirs),
        Some(clipboard::Content::Text("h\u{e9}llo\nworld".into()))
    );
    assert_eq!(clipboard::enable_auto_pasteboard(), hex(AUTO));
    assert_eq!(clipboard::request_pasteboard(), hex(REQ));
}

/// The video description of iShareScreen's default offer, written out by hand from its offers.py.
#[test]
fn the_video_offer_matches_the_reference() {
    fn field(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![tag, body.len() as u8];
        v.extend_from_slice(body);
        v
    }
    let res = field(0x12, &[0x08, 1, 0x10, 1, 0x18, 0xc3, 0x87, 3, 0x20, 0]);
    let res_alt = field(0x12, &[0x08, 1, 0x10, 2, 0x18, 0xc3, 0x87, 3, 0x20, 0]);
    let mut bank_123 = vec![0x08, 123];
    for r in [&res, &res_alt, &res, &res_alt] {
        bank_123.extend_from_slice(r);
    }
    bank_123.extend(field(
        0x1a,
        b"FLS;MS:-1;LF:-1;LTR;CABAC;POS:0;EOD:1;HTS:2;RR:3;AR:16/9,5/8;XR:16/9,5/8;",
    ));
    bank_123.extend_from_slice(&[0x20, 1]);
    let mut bank_100 = vec![0x08, 100];
    bank_100.extend(res.iter().chain(&res_alt));
    bank_100.extend(field(
        0x1a,
        b"FLS;LF:-1;POS:5;EOD:1;HTS:2;RR:3;POSE:4;AR:16/9,5/8;XR:16/9,5/8;",
    ));
    bank_100.extend_from_slice(&[0x20, 14]);
    let mut want = vec![0x08, 5, 0x10, 1];
    want.extend(field(0x1a, &bank_123));
    want.extend(field(0x1a, &bank_100));
    want.extend_from_slice(&[0x30, 4, 0x38, 1, 0x40, 63, 0x48, 1, 0x60, 1]);

    let blob = offers::media_blob(7, 5, false, true, "test");
    assert!(blob.windows(want.len()).any(|w| w == want));
}

#[test]
fn a_length_from_the_network_takes_no_memory_before_it_is_checked() {
    let mut huge = Cursor::new([0xffu8; 8]);
    assert!(wire::read_block(&mut huge, 1024).is_err());
    // A pasteboard that claims 4 GiB is not gathered, and a message too long to send is refused.
    let mut claim = vec![
        0x1f, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff,
    ];
    claim.push(0);
    let mut parts = clipboard::Reassembler::default();
    assert!(parts.feed(&claim).is_none() && !parts.in_progress());
    let keys = RecordKeys {
        key: [1; 16],
        iv: [2; 16],
    };
    assert!(RecordSealer::new(&keys).seal(&vec![0; 70_000]).is_err());
    // Lists that each name the next one eight times, 40 deep: 8^40 values when written out.
    let mut plist = b"bplist00\xd1\x01\x02\x5f\x10\x20avcMediaStreamNegotiatorMediaBlob".to_vec();
    let mut places = vec![8, 11];
    for next in 3..43 {
        places.push(plist.len());
        plist.push(0xa8);
        plist.extend([next; 8]);
    }
    places.push(plist.len());
    plist.push(0x09);
    let table = plist.len();
    plist.extend(places.iter().flat_map(|&at| (at as u16).to_be_bytes()));
    plist.extend([0, 0, 0, 0, 0, 0, 2, 1]);
    for number in [places.len(), 0, table] {
        plist.extend((number as u64).to_be_bytes());
    }
    assert!(offers::parse_answer(&plist).is_none());
}
