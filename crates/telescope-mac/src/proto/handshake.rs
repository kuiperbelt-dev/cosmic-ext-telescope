// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! Drives a control connection from TCP connect to a negotiated media session: banner, sign-in,
//! ClientInit, the request to share when somebody else is at the screen, the plaintext prelude,
//! the switch to the encrypted record layer, and the media offer.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use thiserror::Error;

use super::auth;
use super::messages::{self, DisplayRequest, ENC_RECORD_KEYS};
use super::offers::{CanvasInfo, MediaOffer, OfferOptions, parse_answer};
use super::record::{Opened, RecordKeys, RecordOpener, RecordSealer};
use super::wire::{be16, be32, read_block, read_vec};

const IO_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the Mac takes to note a viewer that has only said hello.
const WARMUP: Duration = Duration::from_millis(1400);
const SESSION_SELECT_MAGIC: [u8; 4] = [0x00, 0x4a, 0x00, 0x01];
/// How long to look for the question about sharing: at least, and at most on a slow network.
const SESSION_SELECT_LEAST: Duration = Duration::from_millis(700);
const SESSION_SELECT_MOST: Duration = Duration::from_millis(1500);
/// How long the person at the other screen has to say yes.
const SESSION_SELECT_WAIT: Duration = Duration::from_secs(60);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
const DEGENERATE_RETRIES: u32 = 16;
/// Messages kept while waiting for the answer to the offer.
const MOST_PENDING: usize = 64;

/// What a connection ends with besides io and sign-in errors.
#[derive(Debug, Error)]
pub enum Failure {
    #[error("the server refused the connection")]
    ServerRefused,
    #[error("the server does not offer Apple's sign-in")]
    NoAppleAuth,
    #[error("the person at the screen declined, or did not answer, the request to share")]
    ShareDeclined,
    #[error("canceled")]
    Canceled,
}

pub struct ConnectParams<'a> {
    pub addr: SocketAddr,
    pub user: &'a str,
    pub password: &'a str,
    pub display: DisplayRequest,
    pub audio: bool,
    /// Shown each control connection as soon as it is open, so that it can be shut down to end a
    /// handshake that waits on the host.
    pub on_open: &'a (dyn Fn(&TcpStream) + Sync),
    pub canceled: &'a (dyn Fn() -> bool + Sync),
}

/// An authenticated, encrypted control connection with media negotiated.
pub struct Negotiated {
    pub stream: TcpStream,
    pub sealer: RecordSealer,
    pub opener: RecordOpener,
    pub record_key: [u8; 16],
    pub offer: MediaOffer,
    pub canvas: Option<CanvasInfo>,
    /// Messages decrypted while waiting for the answer; to be handled before reading on.
    pub pending: Vec<Vec<u8>>,
}

/// A connection that only reads the banner registers the viewer first, so that the real session
/// survives the Mac going from the login window to the desktop.
pub fn warmup(p: &ConnectParams) -> Result<()> {
    let mut s = TcpStream::connect_timeout(&p.addr, Duration::from_secs(10))?;
    (p.on_open)(&s);
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    banner(&mut s)?;
    let _ = s.shutdown(Shutdown::Both);
    let until = Instant::now() + WARMUP;
    while Instant::now() < until && !(p.canceled)() {
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn banner(s: &mut TcpStream) -> Result<Vec<u8>> {
    let server = read_vec(s, 12)?;
    if !server.starts_with(b"RFB ") {
        bail!("not an RFB server");
    }
    s.write_all(messages::PROTOCOL_VERSION)?;
    let mut n = [0u8; 1];
    s.read_exact(&mut n)?;
    if n[0] == 0 {
        // The reason is the server's own text and stays out of the log.
        let _ = read_block(s, 4096);
        return Err(Failure::ServerRefused.into());
    }
    Ok(read_vec(s, usize::from(n[0]))?)
}

fn open(p: &ConnectParams) -> Result<TcpStream> {
    if (p.canceled)() {
        return Err(Failure::Canceled.into());
    }
    let mut s = TcpStream::connect_timeout(&p.addr, IO_TIMEOUT)?;
    (p.on_open)(&s);
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    // Only SRP is used. A server without it is left to the plain way, which asks before it sends
    // anything that can be read.
    if !banner(&mut s)?.contains(&33) {
        return Err(Failure::NoAppleAuth.into());
    }
    Ok(s)
}

/// Returns how long the Mac took to answer.
fn client_init(s: &mut TcpStream) -> Result<Duration> {
    let asked = Instant::now();
    s.write_all(&[0xC1])?;
    let head = read_vec(s, 24)?;
    let took = asked.elapsed();
    // The computer's name, which is read and not kept.
    read_vec(s, be32(&head, 20) as usize)?;
    Ok(took)
}

/// Whether the host appended a question about sharing after ServerInit, as it does when another
/// user is at its screen. It comes right behind ServerInit, so `wait` covers the network's delays.
fn session_select_pending(s: &TcpStream, wait: Duration) -> Result<bool> {
    s.set_read_timeout(Some(wait))?;
    let deadline = Instant::now() + wait;
    let mut peek = [0u8; 4];
    let result = loop {
        match s.peek(&mut peek) {
            Ok(4) => break Ok(peek == SESSION_SELECT_MAGIC),
            Ok(0) => {
                break Err(anyhow::Error::from(std::io::Error::from(
                    std::io::ErrorKind::UnexpectedEof,
                )));
            }
            Ok(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(_) => break Ok(false),
            Err(e) if timed_out(&e) => break Ok(false),
            Err(e) => break Err(e.into()),
        }
    };
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    result
}

fn timed_out(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Asks the person at the Mac's screen to share it.
/// The question's first four bytes have been read.
fn session_select(s: &mut TcpStream) -> Result<()> {
    let prompt = read_vec(s, 72)?;
    let console_user = prompt[8..].split(|&b| b == 0).next().unwrap_or_default();
    let mut body = vec![0u8; 72];
    body[0..2].copy_from_slice(&2u16.to_be_bytes());
    let n = console_user.len().min(72 - 9);
    body[8..8 + n].copy_from_slice(&console_user[..n]);
    tracing::info!("another user is at the screen; asking them to share it");
    let mut msg = (body.len() as u16).to_be_bytes().to_vec();
    msg.extend_from_slice(&body);
    s.write_all(&msg)?;

    // What the answer says is not known; whatever arrives is taken.
    s.set_read_timeout(Some(SESSION_SELECT_WAIT))?;
    let mut ack = [0u8; 4096];
    let n = match s.read(&mut ack) {
        Ok(n) => n,
        Err(e) if timed_out(&e) => return Err(Failure::ShareDeclined.into()),
        Err(e) => return Err(e.into()),
    };
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    if n == 0 {
        return Err(Failure::ShareDeclined.into());
    }
    Ok(())
}

/// Reads plaintext server messages until the one with the record-layer keys. Everything after it
/// is encrypted. A question about sharing that comes only now is answered, and `asked` set.
fn read_record_keys(
    s: &mut TcpStream,
    auth_key: &[u8; 16],
    asked: &mut bool,
) -> Result<RecordKeys> {
    for _ in 0..64 {
        let mut t = [0u8; 1];
        s.read_exact(&mut t)?;
        match t[0] {
            0x14 => {
                read_vec(s, 7)?;
            }
            0x00 => {
                let hdr = read_vec(s, 3)?;
                if hdr == SESSION_SELECT_MAGIC[1..] && !*asked {
                    *asked = true;
                    session_select(s)?;
                    continue;
                }
                let n = be16(&hdr, 1).min(64);
                let mut keys = None;
                for _ in 0..n {
                    let rect = read_vec(s, 12)?;
                    match be32(&rect, 8) as i32 {
                        ENC_RECORD_KEYS => {
                            let blob = read_vec(s, 36)?;
                            keys = RecordKeys::unwrap(&blob, auth_key);
                        }
                        1010 | 1011 => {
                            let mut len = [0u8; 2];
                            s.read_exact(&mut len)?;
                            read_vec(s, usize::from(u16::from_be_bytes(len)))?;
                        }
                        other => bail!("unexpected plaintext encoding {other} before record keys"),
                    }
                }
                if let Some(k) = keys {
                    return Ok(k);
                }
            }
            other => bail!("unexpected plaintext message {other:#x} before record keys"),
        }
    }
    bail!("no record keys")
}

/// Waits up to `timeout` for at least one byte to be readable.
fn wait_readable(s: &TcpStream, timeout: Duration) -> Result<bool> {
    s.set_read_timeout(Some(timeout.max(Duration::from_millis(1))))?;
    let mut b = [0u8; 1];
    let r = match s.peek(&mut b) {
        Ok(0) => Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into()),
        Ok(_) => Ok(true),
        Err(e) if timed_out(&e) => Ok(false),
        Err(e) => Err(e.into()),
    };
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    r
}

pub fn connect(p: &ConnectParams) -> Result<Negotiated> {
    let mut s = open(p)?;
    let auth_key = auth::srp_auth(&mut s, p.user, p.password)?;
    tracing::info!("signed in (SRP)");
    let took = client_init(&mut s)?;

    let wait = (SESSION_SELECT_LEAST + took * 4).min(SESSION_SELECT_MOST);
    let mut shared_console = session_select_pending(&s, wait)?;
    if shared_console {
        read_vec(&mut s, SESSION_SELECT_MAGIC.len())?;
        session_select(&mut s)?;
    }

    s.write_all(&messages::viewer_info())?;
    thread::sleep(Duration::from_millis(100));
    s.write_all(&messages::set_display_configuration(&p.display))?;
    s.write_all(&messages::set_encodings())?;

    let keys = read_record_keys(&mut s, &auth_key, &mut shared_console);
    let keys = keys.map_err(|e| {
        // Somebody at the screen who refuses the request just drops the connection.
        let eof = e
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::UnexpectedEof);
        if shared_console && eof {
            e.context(Failure::ShareDeclined)
        } else {
            e
        }
    })?;
    let mut sealer = RecordSealer::new(&keys);
    let mut opener = RecordOpener::new(&keys);
    s.write_all(&messages::post_encryption_toggle())?;
    thread::sleep(Duration::from_millis(200));

    let offer = MediaOffer::generate(p.audio, false, OfferOptions::default());
    let offer_msg = offer.message();
    for m in [
        messages::set_encodings(),
        offer_msg.clone(),
        messages::fbu_request(false, 0, 0, 0xffff, 0xffff),
    ] {
        s.write_all(&sealer.seal(&m)?)?;
    }

    let mut pending = Vec::new();
    let mut canvas = None;
    let mut retries = 0;
    let mut deadline = Instant::now() + ANSWER_TIMEOUT;
    loop {
        if (p.canceled)() {
            return Err(Failure::Canceled.into());
        }
        let now = Instant::now();
        if now >= deadline || !wait_readable(&s, deadline - now)? {
            if canvas.is_some() && retries < DEGENERATE_RETRIES {
                retries += 1;
                s.write_all(&sealer.seal(&offer_msg)?)?;
                deadline = Instant::now() + ANSWER_TIMEOUT;
                continue;
            }
            tracing::warn!("no usable media answer; waiting for video");
            canvas = None;
            break;
        }
        let msg = match opener.read(&mut s)? {
            Opened::Message(m) => m,
            Opened::BadMac => continue,
        };
        match (msg.first(), parse_answer(&msg)) {
            (Some(0x00), Some(c)) if !c.is_degenerate() => {
                canvas = Some(c);
                break;
            }
            (Some(0x00), Some(c)) => {
                canvas = Some(c);
                if retries >= DEGENERATE_RETRIES {
                    canvas = None;
                    break;
                }
                retries += 1;
                thread::sleep(Duration::from_millis(200));
                s.write_all(&sealer.seal(&offer_msg)?)?;
                deadline = Instant::now() + ANSWER_TIMEOUT;
            }
            _ if pending.len() < MOST_PENDING => pending.push(msg),
            _ => {}
        }
    }

    Ok(Negotiated {
        stream: s,
        sealer,
        opener,
        record_key: keys.key,
        offer,
        canvas,
        pending,
    })
}
