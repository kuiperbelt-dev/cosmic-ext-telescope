//! Version, the choice of security, the questions that come before anything typed is sent, and the
//! sign-in (RFC 6143 7.1 to 7.3; VeNCrypt and Apple's type as the community document has them).

use std::io::{self, Read as _};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use openssl::hash::{MessageDigest, hash};
use openssl::ssl::{Ssl, SslContext, SslMethod, SslOptions, SslVerifyMode, SslVersion};
use telescope_session::net::{self, io_end};
use telescope_session::{Ask, End, Event, Login};

use crate::decode;
use crate::link::{Link, Reader, lock};
use crate::wire::{Wire as _, broken};
use crate::{Shared, Target, auth};

const CONNECT: Duration = Duration::from_secs(10);
const REPLY: Duration = Duration::from_secs(20);
/// After a slower answer to a question the connection is made anew: the other computer may have
/// given up on the old one.
const SLOW_ANSWER: Duration = Duration::from_secs(5);
/// The widest and highest desktop accepted.
pub const LARGEST: u32 = 8192;
const REASON: usize = 4096;

const NONE: u8 = 1;
const VNC_PASSWORD: u8 = 2;
const VENCRYPT: u8 = 19;
const APPLE: u8 = 30;

const TLS_NONE: u32 = 257;
const TLS_VNC: u32 = 258;
const TLS_PLAIN: u32 = 259;
const X509_NONE: u32 = 260;
const X509_VNC: u32 = 261;
const X509_PLAIN: u32 = 262;

/// The VeNCrypt kinds, best first. Its kind without TLS would send the password readable.
const SUBTYPES: [u32; 6] = [
    X509_PLAIN, X509_VNC, X509_NONE, TLS_PLAIN, TLS_VNC, TLS_NONE,
];

pub struct Connected {
    pub link: Arc<Link>,
    pub reader: Reader,
    pub width: u32,
    pub height: u32,
    /// The server is Apple's, which takes other keys for Command and Option.
    pub apple: bool,
    pub encrypted: bool,
    /// Encrypted, but the server showed no certificate.
    pub unverified: bool,
}

/// What the person said during a try that had to be given up and made again.
#[derive(Default)]
struct Said {
    fingerprint: Option<String>,
    unencrypted: bool,
    unverified: bool,
    login: Option<Login>,
}

fn io(error: io::Error) -> End {
    tracing::info!(%error, "connection");
    match error.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::Other => End::Failed(error.to_string()),
        _ => io_end(&error),
    }
}

fn reason(reader: &mut Reader) -> io::Result<String> {
    let length = reader.u32()? as usize;
    let text = reader.limited(length, REASON)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// Why the server turned the connection away, from what it says about it.
fn refused(reason: &str, otherwise: End) -> End {
    tracing::info!("the server refused");
    if reason.to_ascii_lowercase().contains("too many") {
        End::TooManyTries
    } else {
        otherwise
    }
}

/// Waits for an answer. A dropped question is `dropped`.
fn wait<T>(shared: &Shared, answered: &Receiver<T>, dropped: End) -> Result<T, End> {
    loop {
        match answered.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => return Ok(answer),
            Err(RecvTimeoutError::Disconnected) => return Err(dropped),
            Err(RecvTimeoutError::Timeout) if shared.canceled() => return Err(End::Here),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Asks, and ends with `no` unless the answer is yes.
fn yes(
    shared: &Shared,
    no: End,
    question: impl FnOnce(mpsc::Sender<bool>) -> Ask,
) -> Result<(), End> {
    let (answer, answered) = mpsc::channel();
    shared.emit(Event::Ask(question(answer)));
    if wait(shared, &answered, no.clone())? {
        Ok(())
    } else {
        Err(no)
    }
}

pub fn fingerprint(certificate: &[u8]) -> Result<String, End> {
    let digest =
        hash(MessageDigest::sha256(), certificate).map_err(|e| End::Failed(e.to_string()))?;
    let hex: Vec<String> = digest.iter().map(|b| format!("{b:02X}")).collect();
    Ok(hex.join(":"))
}

/// TLS as VeNCrypt wants it: with a certificate, or with none at all. Any certificate passes the
/// handshake, which still proves that the other computer holds its key; whether to trust it is
/// asked afterwards, before anything is sent.
fn tls(host: &str, certificate: bool) -> Result<Ssl, openssl::error::ErrorStack> {
    let mut context = SslContext::builder(SslMethod::tls_client())?;
    context.set_verify(SslVerifyMode::NONE);
    context.set_options(SslOptions::NO_COMPRESSION | SslOptions::NO_RENEGOTIATION);
    if certificate {
        context.set_min_proto_version(Some(SslVersion::TLS1_2))?;
    } else {
        // Ciphers without a certificate end at TLS 1.2 and need the lowest security level.
        context.set_max_proto_version(Some(SslVersion::TLS1_2))?;
        context.set_cipher_list("aNULL:!eNULL:@SECLEVEL=0")?;
    }
    let mut ssl = Ssl::new(&context.build())?;
    if certificate && host.parse::<std::net::IpAddr>().is_err() {
        ssl.set_hostname(host)?;
    }
    Ok(ssl)
}

/// What one try at connecting came to.
enum Tried {
    Connected(Box<Connected>),
    /// A question took long: try again with the answer.
    Again,
}

pub fn connect(shared: &Shared, target: &Target, login: &Login) -> Result<Connected, End> {
    let mut said = Said::default();
    loop {
        match attempt(shared, target, login, &mut said)? {
            Tried::Connected(connected) => return Ok(*connected),
            Tried::Again => {}
        }
    }
}

fn attempt(shared: &Shared, target: &Target, login: &Login, said: &mut Said) -> Result<Tried, End> {
    let stream: TcpStream = net::open(&target.host, target.port, CONNECT, &|| shared.canceled())?;
    stream.set_read_timeout(Some(REPLY)).map_err(io)?;
    stream.set_write_timeout(Some(REPLY)).map_err(io)?;
    stream.set_nodelay(true).map_err(io)?;
    *lock(&shared.connecting) = Some(stream.try_clone().map_err(io)?);
    shared.cut.keep(&stream);
    if shared.canceled() {
        return Err(End::Here);
    }
    let watched = stream.try_clone().map_err(io)?;
    let (link, mut reader) = Link::new(stream).map_err(io)?;

    let greeting: [u8; 12] = reader.array().map_err(io)?;
    let number = |at: usize| {
        let text = std::str::from_utf8(&greeting[at..at + 3]).ok()?;
        text.parse::<u32>().ok()
    };
    let (Some(major @ 3..), Some(minor)) = (
        greeting.starts_with(b"RFB ").then(|| number(4)).flatten(),
        number(8),
    ) else {
        return Err(End::Failed("not a VNC server".into()));
    };
    // Apple says 3.889 and RealVNC 4 or 5; both speak 3.8. Anything else below 3.7 speaks 3.3.
    let apple = minor == 889;
    let version = match (major, minor) {
        (4.., _) | (_, 8..) => 8,
        (_, 7) => 7,
        _ => 3,
    };
    let reply = format!("RFB 003.00{version}\n");
    link.send(reply.as_bytes()).map_err(io)?;

    let offered = if version == 3 {
        match reader.u32().map_err(io)? {
            0 => Vec::new(),
            kind => vec![u8::try_from(kind).map_err(|_| End::Security)?],
        }
    } else {
        let count = reader.u8().map_err(io)?;
        reader.limited(count.into(), 255).map_err(io)?
    };
    if offered.is_empty() {
        let why = reason(&mut reader).map_err(io)?;
        return Err(refused(&why, End::Failed("the server refused".into())));
    }
    let choose = |kind: u8| -> Result<(), End> {
        // A 3.3 server has chosen by itself.
        if version == 3 {
            return Ok(());
        }
        link.send(&[kind]).map_err(io)
    };

    let apple = apple || offered.contains(&APPLE);
    let kind = [VENCRYPT, APPLE, VNC_PASSWORD, NONE]
        .into_iter()
        .find(|k| offered.contains(k))
        .ok_or(End::Security)?;
    choose(kind)?;

    // A computer that showed a certificate before must show one now.
    let trusted = said.fingerprint.clone().or(target.fingerprint.clone());
    // What the sign-in is, whether it is encrypted, and whether the server showed a certificate.
    let (sign_in, encrypted, certificate) = if kind == VENCRYPT {
        let subtype = vencrypt(&mut reader, &link)?;
        let certificate = subtype >= X509_NONE;
        if trusted.is_some() && !certificate {
            return Err(End::Security);
        }
        let ssl = tls(&target.host, certificate).map_err(|e| End::Failed(e.to_string()))?;
        link.secure(&mut reader, ssl).map_err(|e| {
            tracing::info!(%e, "TLS");
            match e.kind() {
                io::ErrorKind::InvalidData | io::ErrorKind::Other => End::Security,
                _ => io_end(&e),
            }
        })?;
        let sign_in = match subtype {
            TLS_PLAIN | X509_PLAIN => subtype,
            TLS_VNC | X509_VNC => u32::from(VNC_PASSWORD),
            _ => u32::from(NONE),
        };
        (sign_in, true, certificate)
    } else {
        if trusted.is_some() {
            return Err(End::Security);
        }
        (u32::from(kind), false, false)
    };

    let asked = Instant::now();
    if certificate {
        let shown = link.certificate().ok_or(End::Security)?;
        let seen = fingerprint(&shown)?;
        if trusted.as_ref() != Some(&seen) {
            yes(shared, End::NotTrusted, |answer| Ask::Trust {
                fingerprint: seen.clone(),
                answer,
            })?;
            said.fingerprint = Some(seen);
        }
    }
    if !encrypted && !target.unencrypted_ok && !said.unencrypted {
        yes(shared, End::Security, |answer| Ask::NotEncrypted { answer })?;
        said.unencrypted = true;
    }
    // Encrypted, but anybody between could be the other end. A yes to no encryption at all
    // covers this too, never the other way round.
    let unverified_ok = target.unverified_ok || target.unencrypted_ok;
    if encrypted && !certificate && !unverified_ok && !said.unverified && !said.unencrypted {
        yes(shared, End::Security, |answer| Ask::NotVerified { answer })?;
        said.unverified = true;
    }

    let plain = sign_in == TLS_PLAIN || sign_in == X509_PLAIN;
    let name = plain || sign_in == u32::from(APPLE);
    let needs_password = name || sign_in == u32::from(VNC_PASSWORD);
    let mut login = said.login.clone().unwrap_or_else(|| login.clone());
    if needs_password && (login.password.is_empty() || (name && login.user.is_empty())) {
        let (answer, answered) = mpsc::channel();
        shared.emit(Event::Ask(Ask::Login { name, answer }));
        login = wait(shared, &answered, End::WrongLogin)?;
        said.login = Some(login.clone());
    }
    if asked.elapsed() > SLOW_ANSWER {
        let _ = watched.shutdown(Shutdown::Both);
        return Ok(Tried::Again);
    }

    // From here what the person typed goes out. A server that hangs up on it instead of
    // answering has refused it, unless the same sign-in worked before.
    let hung_up = |error: io::Error| match io(error) {
        End::Lost if needs_password && !target.password_worked => End::WrongLogin,
        end => end,
    };
    if plain {
        // VeNCrypt's plain sign-in: the two lengths, then name and password.
        let mut message = Vec::new();
        for length in [login.user.len(), login.password.len()] {
            message.extend(u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes());
        }
        message.extend(login.user.bytes());
        message.extend(login.password.bytes());
        link.send(&message).map_err(io)?;
    } else if sign_in == u32::from(VNC_PASSWORD) {
        let challenge = reader.array().map_err(io)?;
        let response = auth::vnc_response(&login.password, challenge);
        link.send(&response).map_err(io)?;
    } else if sign_in == u32::from(APPLE) {
        let response = apple_sign_in(&mut reader, &login)?;
        link.send(&response).map_err(io)?;
    }
    // Before 3.8 nothing is answered when nothing was asked.
    if version == 8 || needs_password {
        let result = reader.u32().map_err(hung_up)?;
        if result != 0 {
            let why = if version == 8 {
                reason(&mut reader).unwrap_or_default()
            } else {
                String::new()
            };
            return Err(match result {
                2 => End::TooManyTries,
                _ => refused(&why, End::WrongLogin),
            });
        }
    }

    // Others stay connected.
    link.send(&[1]).map_err(io)?;
    let width = u32::from(reader.u16().map_err(hung_up)?);
    let height = u32::from(reader.u16().map_err(io)?);
    let _pixel_format: [u8; 16] = reader.array().map_err(io)?;
    let length = reader.u32().map_err(io)?;
    if length > 1 << 20 {
        return Err(io(broken("a name past its limit")));
    }
    reader.skip(length.into()).map_err(io)?;
    checked_size(width, height).map_err(io)?;

    link.send(&setup(width, height)).map_err(io)?;
    net::watch(&watched).map_err(io)?;
    Ok(Tried::Connected(Box::new(Connected {
        link,
        reader,
        width,
        height,
        apple,
        encrypted,
        unverified: encrypted && !certificate,
    })))
}

pub fn checked_size(width: u32, height: u32) -> io::Result<()> {
    let fits = |v| (1..=LARGEST).contains(&v);
    if fits(width) && fits(height) {
        Ok(())
    } else {
        Err(broken("a desktop size past its limit"))
    }
}

/// Agrees on VeNCrypt 0.2 and one of its kinds.
fn vencrypt(reader: &mut Reader, link: &Link) -> Result<u32, End> {
    let version: [u8; 2] = reader.array().map_err(io)?;
    if version < [0, 2] {
        return Err(End::Security);
    }
    link.send(&[0, 2]).map_err(io)?;
    if reader.u8().map_err(io)? != 0 {
        return Err(End::Security);
    }
    let count = reader.u8().map_err(io)?;
    let mut offered = Vec::new();
    for _ in 0..count {
        offered.push(reader.u32().map_err(io)?);
    }
    let subtype = SUBTYPES
        .into_iter()
        .find(|s| offered.contains(s))
        .ok_or(End::Security)?;
    link.send(&subtype.to_be_bytes()).map_err(io)?;
    // One byte says whether the server goes on to TLS.
    let mut ready = [0];
    reader.read_exact(&mut ready).map_err(io)?;
    if ready[0] != 1 {
        return Err(End::Security);
    }
    Ok(subtype)
}

fn apple_sign_in(reader: &mut Reader, login: &Login) -> Result<Vec<u8>, End> {
    let generator = reader.u16().map_err(io)?;
    let length = usize::from(reader.u16().map_err(io)?);
    // Apple uses 128 bytes and more; a huge one would keep us calculating.
    if !(64..=1024).contains(&length) {
        return Err(End::Security);
    }
    let modulus = reader.limited(length, 1024).map_err(io)?;
    let server_public = reader.limited(length, 1024).map_err(io)?;
    let mut random = vec![0; length];
    let mut filler = [0; 128];
    getrandom::fill(&mut random)
        .and_then(|()| getrandom::fill(&mut filler))
        .map_err(|e| End::Failed(e.to_string()))?;
    auth::apple_response(
        generator,
        &modulus,
        &server_public,
        &random,
        filler,
        &login.user,
        &login.password,
    )
    .map_err(|_| End::Security)
}

/// The pixel format we read, the encodings we take, and the first request for the whole picture.
fn setup(width: u32, height: u32) -> Vec<u8> {
    // 32 bits a pixel, 24 of color, little-endian, true color, red in the first byte.
    let mut message = vec![
        0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0,
    ];
    let encodings = [
        decode::TIGHT,
        decode::ZRLE,
        decode::HEXTILE,
        decode::COPY_RECT,
        decode::RAW,
        // JPEG quality 8 of 0 to 9, and compression level 2.
        -24,
        -254,
        crate::session::CURSOR,
        crate::session::CURSOR_POSITION,
        crate::session::DESKTOP_SIZE,
        crate::session::EXTENDED_DESKTOP_SIZE,
        crate::session::LAST_RECT,
        crate::session::QEMU_KEY,
        crate::session::LED_STATE,
        crate::session::FENCE,
        crate::session::CONTINUOUS_UPDATES,
        crate::session::EXTENDED_MOUSE,
        crate::clipboard::EXTENDED,
    ];
    message.extend([2, 0]);
    message.extend((encodings.len() as u16).to_be_bytes());
    message.extend(encodings.iter().flat_map(|e| e.to_be_bytes()));
    message.extend(crate::session::update_request(false, width, height));
    message
}
