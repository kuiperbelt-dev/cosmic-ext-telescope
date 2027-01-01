//! A stand-in for a Mac in its High Performance mode, for tests on this computer alone: the
//! sign-in, the encrypted control connection, the media answer and a test picture as HEVC in four
//! tiles, encoded by the system's `ffmpeg`. It does what the client expects of a Mac, which proves
//! the client against itself and the reference vectors, never against a Mac.
//!
//! It listens on 127.0.0.2, so that the client's media ports on 127.0.0.1 stay free.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use aes::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};
use num_bigint::BigUint;
use rand::RngCore;
use rand::rngs::OsRng;
use rsa::pkcs8::EncodePublicKey;
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256, Sha512};

use telescope_mac::proto::record::{Opened, RecordKeys, RecordOpener, RecordSealer};
use telescope_mac::rtp::srtp::SrtpSender;

pub const ADDRESS: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
pub const PORT: u16 = 5900;
pub const USER: &str = "tester";
pub const PASSWORD: &str = "stand-in";

/// A 4096-bit safe prime from OpenSSH's list, with its generator.
const PRIME: &str = "\
    D14DC7A20FAA787E8E505E1CCA5C3EC8C5344CE26B9E5E776858C7048EECCB2C\
    E278073BA42E21E4512A91D9A94F6460E86A914FC8D560A29DDC6B3E45CA1F9E\
    8C5C52057BAF6A992E0C04192CEDF05010493D9CED8F97D3891C7DB13865BCD4\
    BC19EA746AFB39E7AC2D60A32D9B77EECFFA53E7022137B7587E5D18E2B10084\
    5108104A79B878405B8900A0837BE74494F45DF726B88990607580414CEA1358\
    A78BF832447919460F37395E69BC30E81983D60BB71D4E86164317138B99B545\
    416467AA1F8592A16CEA1B050D2554487A749408A8339FFCA98A5F23D4EEF7A4\
    254C6E56BFD6B95AD3C822B83324BEC5DD85A7064C6233899F7C6D00749D9DED\
    BAD9ED72CCC9CF154EF3989752DF907B24E587CD6B29A22846CD1B9623A3AEF6\
    9D191E8C048046FBCA2BC2C2A0883C8738F72D612745419080B7D72D8EC2E696\
    CF5CB5EB6F23A9BBFF4BDD129970E881DBAA81E2F1A1445C773D4445ED516D1D\
    954C64593DF72B7B31810B7493B8334F57E79FB26554EE1B4E7B7BDAA2C707D8\
    E4798549DB60AE0A064CA8C6AA36021EB1657E72810E676D0F312325F2FAF956\
    DC336D6B8E1496553362292D98225D61A74827C43FD4B4E0242B19FECBA7C102\
    940C24AC56BB287C739608441EAA2EAA6DE0D1323E6D45204A1FF07BC3D3A48F\
    954597EE865531D8A32C1DC2A3A48C8A0D47BE16919C3DF9E0514CE61ABEADA7";
const GENERATOR: u32 = 5;
const ITERATIONS: u64 = 1000;
const TILES: usize = 4;
const VIDEO_PT: u8 = 100;
const PAYLOAD: usize = 1100;
/// Pictures of the whole canvas a second.
const RATE: u32 = 30;

/// The canvas the stand-in draws: what was asked for, cut to what the test picture can do.
pub fn canvas(asked: (u32, u32)) -> (u32, u32) {
    (asked.0.clamp(640, 3840) & !1, asked.1.clamp(360, 2160) & !7)
}

#[derive(Default)]
pub struct Options {
    /// A second of the test picture, as Annex B; encoded on first use when empty.
    pub clip: Option<std::path::PathBuf>,
    /// Told every message the client sends over the encrypted connection.
    pub heard: Option<Sender<Vec<u8>>>,
}

pub struct StandIn {
    stop: Arc<AtomicBool>,
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the listener.
        let _ = TcpStream::connect((ADDRESS, PORT));
    }
}

/// Starts listening; every connection is served as a Mac would.
pub fn start(options: Options) -> std::io::Result<StandIn> {
    let listener = TcpListener::bind((ADDRESS, PORT))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let options = Arc::new(Mutex::new(options));
    let identity = Arc::new(RsaPrivateKey::new(&mut OsRng, 2048).map_err(std::io::Error::other)?);
    thread::spawn(move || {
        for stream in listener.incoming() {
            if stopped.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = stream else { continue };
            let (options, identity, stopped) = (options.clone(), identity.clone(), stopped.clone());
            thread::spawn(move || {
                if let Err(e) = serve(stream, &identity, &options, &stopped) {
                    tracing::debug!("stand-in connection: {e}");
                }
            });
        }
    });
    Ok(StandIn { stop })
}

fn read<const N: usize>(s: &mut TcpStream) -> std::io::Result<[u8; N]> {
    let mut b = [0u8; N];
    s.read_exact(&mut b)?;
    Ok(b)
}

fn read_more(s: &mut TcpStream, n: usize) -> std::io::Result<Vec<u8>> {
    let mut b = vec![0u8; n.min(1 << 16)];
    s.read_exact(&mut b)?;
    Ok(b)
}

fn block(s: &mut TcpStream, body: &[u8]) -> std::io::Result<()> {
    s.write_all(&(body.len() as u32).to_be_bytes())?;
    s.write_all(body)
}

fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let mut h = Sha512::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

fn pad(v: &BigUint) -> Vec<u8> {
    let raw = v.to_bytes_be();
    let mut out = vec![0u8; 512 - raw.len()];
    out.extend_from_slice(&raw);
    out
}

/// The server's side of the sign-in. Returns the key the record keys are wrapped under, or `None`
/// after turning a wrong name or password away.
fn sign_in(s: &mut TcpStream, identity: &RsaPrivateKey) -> std::io::Result<Option<[u8; 16]>> {
    read::<15>(s)?;
    let der = RsaPublicKey::from(identity)
        .to_public_key_der()
        .map_err(std::io::Error::other)?;
    let mut reply = vec![0u8; 2];
    reply.extend_from_slice(&(der.as_bytes().len() as u32).to_be_bytes());
    reply.extend_from_slice(der.as_bytes());
    block(s, &reply)?;

    let hello = read_more(s, 654)?;
    let user = identity
        .decrypt(Pkcs1v15Encrypt, &hello[14..270])
        .map_err(std::io::Error::other)?;
    let known = user.get(8..user.len().saturating_sub(3)) == Some(USER.as_bytes());

    let n =
        BigUint::parse_bytes(PRIME.as_bytes(), 16).ok_or_else(|| std::io::Error::other("prime"))?;
    let g = BigUint::from(GENERATOR);
    let mut salt = [0u8; 32];
    OsRng.fill_bytes(&mut salt);
    let mut dk = [0u8; 128];
    pbkdf2::pbkdf2_hmac::<Sha512>(PASSWORD.as_bytes(), &salt, ITERATIONS as u32, &mut dk);
    let x = BigUint::from_bytes_be(&sha512(&[&salt, &sha512(&[b":", &dk])])) % &n;
    let v = g.modpow(&x, &n);
    let n_bytes = pad(&n);
    let g_pad = pad(&g);
    let k = BigUint::from_bytes_be(&sha512(&[&n_bytes, &g_pad]));
    let mut raw = [0u8; 64];
    OsRng.fill_bytes(&mut raw);
    let b = BigUint::from_bytes_be(&raw);
    let b_pub = pad(&((&k * &v + g.modpow(&b, &n)) % &n));

    let mut challenge = vec![0u8; 13];
    challenge.extend_from_slice(&n_bytes);
    challenge.extend_from_slice(&[0, 1, GENERATOR as u8, salt.len() as u8]);
    challenge.extend_from_slice(&salt);
    challenge.extend_from_slice(&512u16.to_be_bytes());
    challenge.extend_from_slice(&b_pub);
    challenge.extend_from_slice(&ITERATIONS.to_be_bytes());
    challenge.extend_from_slice(&0u16.to_be_bytes());
    block(s, &challenge)?;

    let proof = read_more(s, 4 + 1076)?;
    let a_pub = &proof[20..532];
    let m1 = &proof[533..597];
    let u = BigUint::from_bytes_be(&sha512(&[a_pub, &b_pub]));
    let a = BigUint::from_bytes_be(a_pub);
    let shared = sha512(&[&pad(&((a * v.modpow(&u, &n)) % &n).modpow(&b, &n))]);
    let xor: Vec<u8> = sha512(&[&n_bytes])
        .iter()
        .zip(sha512(&[&g_pad]).iter())
        .map(|(a, b)| a ^ b)
        .collect();
    let expected = sha512(&[&xor, &sha512(&[]), &salt, a_pub, &b_pub, &shared]);
    let good = known && expected[..] == *m1;
    block(s, &sha512(&[a_pub, m1, &shared]))?;
    s.write_all(&u32::from(!good).to_be_bytes())?;
    let key: [u8; 16] = Sha256::digest(shared)[..16]
        .try_into()
        .map_err(std::io::Error::other)?;
    Ok(good.then_some(key))
}

fn serve(
    mut s: TcpStream,
    identity: &RsaPrivateKey,
    options: &Arc<Mutex<Options>>,
    stop: &Arc<AtomicBool>,
) -> std::io::Result<()> {
    s.set_nodelay(true)?;
    s.write_all(b"RFB 003.889\n")?;
    read::<12>(&mut s)?;
    s.write_all(&[1, 33])?;
    let Some(auth_key) = sign_in(&mut s, identity)? else {
        return Ok(());
    };
    read::<1>(&mut s)?;
    let name = b"Stand-in";
    let mut server_init = vec![0u8; 24];
    server_init[20..24].copy_from_slice(&(name.len() as u32).to_be_bytes());
    server_init.extend_from_slice(name);
    s.write_all(&server_init)?;

    // Viewer info, the display asked for, the encodings.
    read_more(&mut s, 78)?;
    let head = read::<4>(&mut s)?;
    let display = read_more(&mut s, usize::from(u16::from_be_bytes([head[2], head[3]])))?;
    let asked = |at: usize| {
        display
            .get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_be_bytes)
    };
    let (width, height) = canvas((asked(8 + 0x9C).unwrap_or(0), asked(8 + 0xA0).unwrap_or(0)));
    let head = read::<4>(&mut s)?;
    read_more(
        &mut s,
        usize::from(u16::from_be_bytes([head[2], head[3]])) * 4,
    )?;

    let (mut key, mut iv) = ([0u8; 16], [0u8; 16]);
    OsRng.fill_bytes(&mut key);
    OsRng.fill_bytes(&mut iv);
    let ecb = aes::Aes128::new(GenericArray::from_slice(&auth_key));
    let mut keys = vec![0, 0, 0, 1];
    keys.extend_from_slice(&[0u8; 8]);
    keys.extend_from_slice(&1103i32.to_be_bytes());
    keys.extend_from_slice(&[0u8; 4]);
    for clear in [key, iv] {
        let mut wrapped = GenericArray::from(clear);
        ecb.encrypt_block(&mut wrapped);
        keys.extend_from_slice(&wrapped);
    }
    s.write_all(&keys)?;
    read::<8>(&mut s)?;

    let record = RecordKeys { key, iv };
    let mut sealer = RecordSealer::new(&record);
    let mut opener = RecordOpener::new(&record);
    let streaming = Arc::new(AtomicBool::new(false));
    let result = loop {
        let message = match opener.read(&mut s) {
            Ok(Opened::Message(m)) => m,
            Ok(Opened::BadMac) => continue,
            Err(e) => break Err(e),
        };
        if let Some(heard) = &options
            .lock()
            .map_err(|_| std::io::Error::other("lock"))?
            .heard
        {
            let _ = heard.send(message.clone());
        }
        if message.first() != Some(&0x1c) || streaming.swap(true, Ordering::SeqCst) {
            continue;
        }
        let answered = fbu(1010, &answer(width, height));
        s.write_all(&sealer.seal(&answered)?)?;
        let mut layout = vec![0u8, 0];
        for v in [width, height, width, height] {
            layout.extend_from_slice(&(v as u16).to_be_bytes());
        }
        s.write_all(&sealer.seal(&fbu(1105, &layout))?)?;

        let a = usize::from(u16::from_be_bytes([message[10], message[11]]));
        let blob = |at: usize| -> [u8; 46] {
            message
                .get(at..at + 46)
                .and_then(|b| b.try_into().ok())
                .unwrap_or([0; 46])
        };
        let media = Media {
            audio_key: blob(0x52),
            video_key: blob(0x80 + a + 46),
            size: (width, height),
            clip: options
                .lock()
                .map_err(|_| std::io::Error::other("lock"))?
                .clip
                .clone(),
        };
        let (streaming, stop) = (streaming.clone(), stop.clone());
        let client = s.peer_addr()?;
        thread::spawn(move || {
            if let Err(e) = stream_media(&media, client, &streaming, &stop) {
                tracing::error!("stand-in media: {e}");
            }
        });
    };
    streaming.store(false, Ordering::SeqCst);
    result
}

/// A framebuffer update with one rect of encoding `encoding`.
fn fbu(encoding: i32, data: &[u8]) -> Vec<u8> {
    let mut m = vec![0, 0, 0, 1];
    m.extend_from_slice(&[0u8; 8]);
    m.extend_from_slice(&encoding.to_be_bytes());
    m.extend_from_slice(&(data.len() as u16).to_be_bytes());
    m.extend_from_slice(data);
    m
}

fn answer(width: u32, height: u32) -> Vec<u8> {
    let varint = |out: &mut Vec<u8>, mut v: u32| {
        while v > 0x7f {
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    };
    let mut video = Vec::new();
    for (field, value) in [(4, width), (5, height), (6, TILES as u32)] {
        video.push(field << 3);
        varint(&mut video, value);
    }
    let mut outer = vec![(5 << 3) | 2, video.len() as u8];
    outer.extend_from_slice(&video);
    let mut zipped = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
    let _ = zipped.write_all(&outer);
    let mut dict = plist::Dictionary::new();
    dict.insert(
        "avcMediaStreamNegotiatorMediaBlob".into(),
        plist::Value::Data(zipped.finish().unwrap_or_default()),
    );
    let mut out = Vec::new();
    let _ = plist::to_writer_binary(&mut out, &plist::Value::Dictionary(dict));
    out
}

struct Media {
    audio_key: [u8; 46],
    video_key: [u8; 46],
    size: (u32, u32),
    clip: Option<std::path::PathBuf>,
}

/// Encodes a second of one of `ffmpeg`'s test pictures (`testsrc2`, `color=c=0x3060c0`): each
/// frame cut into four strips, one after the other, as one stream. BT.709 in full range, as a Mac
/// sends it.
pub fn encode(size: (u32, u32), picture: &str) -> std::io::Result<Vec<u8>> {
    let more = if picture.contains('=') { ':' } else { '=' };
    let source = format!(
        "{picture}{more}size={}x{}:rate={RATE}:duration=1",
        size.0, size.1
    );
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", &source])
        .args([
            "-vf",
            "scale=out_color_matrix=bt709:out_range=full,format=yuv444p,untile=1x4",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
        ])
        .args([
            "-x265-params",
            "aud=1:bframes=0:repeat-headers=1:keyint=-1:scenecut=0:log-level=none",
        ])
        .args(["-f", "hevc", "-"])
        .output()?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(std::io::Error::other(
            "ffmpeg could not encode the test picture",
        ));
    }
    Ok(out.stdout)
}

/// The NAL units of each access unit, split at the delimiters.
fn access_units(stream: &[u8]) -> Vec<Vec<&[u8]>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units: Vec<Vec<&[u8]>> = Vec::new();
    for (n, &from) in starts.iter().enumerate() {
        let mut to = starts.get(n + 1).map_or(stream.len(), |next| next - 3);
        while to > from && stream[to - 1] == 0 {
            to -= 1;
        }
        let nal = &stream[from..to];
        if nal.len() < 3 {
            continue;
        }
        if (nal[0] >> 1) & 0x3f == 35 {
            units.push(Vec::new());
        } else if let Some(unit) = units.last_mut() {
            unit.push(nal);
        }
    }
    units.retain(|u| !u.is_empty());
    units
}

/// The payloads of one NAL unit: whole, or in fragments. Each carries a decoding order number.
fn payloads(nal: &[u8], donl: u16) -> Vec<Vec<u8>> {
    let donl = donl.to_be_bytes();
    if nal.len() <= PAYLOAD {
        return vec![[&nal[..2], &donl, &nal[2..]].concat()];
    }
    let kind = (nal[0] >> 1) & 0x3f;
    let chunks: Vec<&[u8]> = nal[2..].chunks(PAYLOAD).collect();
    let last = chunks.len() - 1;
    chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let flags = (u8::from(i == 0) << 7) | (u8::from(i == last) << 6) | kind;
            [
                &[(nal[0] & 0x81) | (49 << 1), nal[1], flags][..],
                &donl,
                chunk,
            ]
            .concat()
        })
        .collect()
}

/// Sends the test picture round and round until the connection ends.
fn stream_media(
    media: &Media,
    client: SocketAddr,
    streaming: &AtomicBool,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let clip = match &media.clip {
        Some(path) => std::fs::read(path)?,
        None => encode(media.size, "testsrc2")?,
    };
    let units = access_units(&clip);
    let socket = |port| -> std::io::Result<UdpSocket> {
        use socket2::{Domain, Protocol, Socket, Type};
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // The client holds the same port on every address.
        s.set_reuse_port(true)?;
        s.bind(&SocketAddrV4::new(ADDRESS, port).into())?;
        Ok(s.into())
    };
    let video = socket(PORT + 1)?;
    // Silence on the other port, as a Mac sends when nothing plays.
    let audio = socket(PORT)?;
    let to_audio = SocketAddr::new(client.ip(), PORT);
    let mut silence = SrtpSender::new(&media.audio_key, OsRng.next_u32());
    let to = SocketAddr::new(client.ip(), PORT + 1);
    let base = OsRng.next_u32() & 0x7fff_fff0;
    let mut senders: Vec<SrtpSender> = (0..TILES as u32)
        .map(|t| SrtpSender::new(&media.video_key, base + t))
        .collect();
    let mut donl = [0u16; TILES];
    let step = Duration::from_secs(1) / (RATE * TILES as u32);
    let mut due = Instant::now();
    let mut ts = 0u32;
    for (n, unit) in units.iter().enumerate().cycle() {
        if !streaming.load(Ordering::SeqCst) || stop.load(Ordering::SeqCst) {
            break;
        }
        let tile = n % TILES;
        if tile == 0 {
            ts = ts.wrapping_add(90_000 / RATE);
        }
        let parts: Vec<Vec<u8>> = unit
            .iter()
            .flat_map(|nal| {
                donl[tile] = donl[tile].wrapping_add(1);
                payloads(nal, donl[tile])
            })
            .collect();
        let count = parts.len();
        for (i, part) in parts.into_iter().enumerate() {
            let packet = senders[tile].protect_at(VIDEO_PT, i + 1 == count, ts, &part);
            let _ = video.send_to(&packet, to);
            if i % 32 == 31 {
                thread::sleep(Duration::from_micros(200));
            }
        }
        if tile == 0 {
            // Three units of 10 ms for each picture of a 30th of a second.
            for _ in 0..3 {
                let _ = audio.send_to(&silence.protect(101, &[0; 4]), to_audio);
            }
        }
        due += step;
        thread::sleep(due.saturating_duration_since(Instant::now()));
    }
    Ok(())
}
