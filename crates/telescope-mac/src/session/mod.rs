// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! A running session: the threads and what they share.
//!
//! * the session thread connects, then reads the control connection;
//! * `mac-video` receives video, puts access units together and hands them to `mac-decode`;
//! * `mac-reports` reads the other media port: the Mac's reports and its sound;
//! * `mac-feedback` sends reports, keyframe requests and the keepalive every half second.

pub mod clipboard;
mod control;
mod decode;
mod feedback;
mod video;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use telescope_session::net::Cut;
use telescope_session::{End, Event, Screen, Stats};

pub use control::Control;
use feedback::AUDIO_PT;
pub use feedback::Feedback;

use crate::proto::auth::AuthError;
use crate::proto::handshake::{self, ConnectParams, Failure};
use crate::proto::messages::DisplayRequest;
use crate::proto::offers::{CanvasInfo, TILES_PER_FRAME};
use crate::rtp::rtcp;
use crate::rtp::srtp::{SrtcpReceiver, SrtpReceiver};
use crate::rtp::stats::ReceiverStats;

/// How long to wait for the first picture.
const FIRST_PICTURE: Duration = Duration::from_secs(15);
/// How long to wait for the first video packet.
const FIRST_PACKET: Duration = Duration::from_secs(8);
/// How long to wait for an earlier session with the same Mac to end.
const EARLIER_SESSION: Duration = Duration::from_secs(5);
/// How long sent control data may go unacknowledged before the connection counts as dead.
const CONTROL_ACK_TIMEOUT: Duration = Duration::from_secs(25);
/// Access units waiting for the decoder.
const WAITING_UNITS: usize = 256;

pub type Callback = Box<dyn FnMut(Event) + Send>;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn timed_out(e: &std::io::Error) -> bool {
    use std::io::ErrorKind as Kind;
    matches!(
        e.kind(),
        Kind::WouldBlock | Kind::TimedOut | Kind::Interrupted
    )
}

/// State shared by the session's threads.
/// What the log line about a running session counts, each since the last line.
#[derive(Default)]
pub struct Counts {
    pub moves: AtomicU64,
    pub clicks: AtomicU64,
    pub keys: AtomicU64,
    /// Pictures that could not be used, for which the Mac was asked to start over.
    pub broken: AtomicU64,
    /// Packets asked for again, and those that then came.
    pub asked_again: AtomicU64,
    pub came_late: AtomicU64,
    /// The longest time without a new picture, in milliseconds.
    pub longest_gap: AtomicU64,
}

pub struct Shared {
    pub counts: Counts,
    start: Instant,
    /// Gone once the end was told: nothing comes after it.
    events: Mutex<Option<Callback>>,
    stop: AtomicBool,
    connected: AtomicBool,
    /// The Mac took the connection for the sign-in.
    answered: AtomicBool,
    /// Why a thread stopped the session.
    failed: Mutex<Option<End>>,
    pub control: OnceLock<Arc<Control>>,
    /// The connection while the handshake runs, to interrupt it.
    connecting: Mutex<Option<TcpStream>>,
    pub cut: Cut,
    /// The window wants to hear the Mac.
    pub sound: Arc<AtomicBool>,
    pub screen: Screen,
    pub stats: Arc<Mutex<Stats>>,
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    /// Tile count from the latest media answer.
    pub tiles: AtomicU32,
    pub last_video_packet: AtomicU64,
    pub last_frame: AtomicU64,
    /// When media was last offered again (resize).
    pub renegotiated: AtomicU64,
    pub awaiting_idr: AtomicBool,
    pub tile_ssrcs: Mutex<Vec<u32>>,
    /// Receiver statistics per tile SSRC, for receiver reports.
    pub rx_stats: Mutex<HashMap<u32, ReceiverStats>>,
    pub sender_reports: Mutex<HashMap<u32, (u32, Instant)>>,
    /// Smoothed round trip from host report blocks echoing our reports.
    pub rtt: Mutex<Option<Duration>>,
    pub canvas: Mutex<Option<(u32, u32)>>,
    /// A fingerprint of what was last copied either way, so that nothing is sent back.
    pub copied: Mutex<Option<u64>>,
}

impl Shared {
    pub fn new(events: Callback) -> Arc<Shared> {
        Arc::new(Shared {
            start: Instant::now(),
            events: Mutex::new(Some(events)),
            stop: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            answered: AtomicBool::new(false),
            failed: Mutex::default(),
            counts: Counts::default(),
            control: OnceLock::new(),
            connecting: Mutex::default(),
            cut: Cut::default(),
            sound: Arc::new(AtomicBool::new(true)),
            screen: Screen::default(),
            stats: Arc::default(),
            frames: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            tiles: AtomicU32::new(TILES_PER_FRAME as u32),
            last_video_packet: AtomicU64::new(0),
            last_frame: AtomicU64::new(0),
            renegotiated: AtomicU64::new(0),
            awaiting_idr: AtomicBool::new(true),
            tile_ssrcs: Mutex::default(),
            rx_stats: Mutex::default(),
            sender_reports: Mutex::default(),
            rtt: Mutex::default(),
            canvas: Mutex::default(),
            copied: Mutex::default(),
        })
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn since_start(&self) -> Duration {
        self.start.elapsed()
    }

    /// Milliseconds since the start, never 0.
    fn now_ms(&self) -> u64 {
        (self.start.elapsed().as_millis() as u64).max(1)
    }

    pub fn since_ms(&self, stamp: &AtomicU64) -> u64 {
        self.now_ms().saturating_sub(stamp.load(Ordering::Relaxed))
    }

    pub fn touch(&self, stamp: &AtomicU64) {
        stamp.store(self.now_ms(), Ordering::Relaxed);
    }

    /// Notes the session as connected; true the first time.
    pub fn connected(&self) -> bool {
        !self.connected.swap(true, Ordering::SeqCst)
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn emit(&self, event: Event) {
        if let Some(events) = lock(&self.events).as_mut() {
            events(event);
        }
    }

    /// Tells the end, once.
    pub fn end(&self, end: End) {
        let events = lock(&self.events).take();
        if let Some(mut events) = events {
            tracing::info!(?end, "session ended");
            events(Event::Ended(end));
        }
    }

    /// Stops the session and closes the control connection, which wakes its reader.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(socket) = lock(&self.connecting).take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
        if let Some(control) = self.control.get() {
            control.close();
        }
    }

    /// Stops the session for a reason of its own.
    pub fn fail(&self, end: End) {
        lock(&self.failed).get_or_insert(end);
        self.stop();
    }

    pub fn set_answer(&self, answer: CanvasInfo) {
        tracing::info!(
            "encoder canvas {}x{} in {} tiles",
            answer.width,
            answer.height,
            answer.tiles
        );
        if (1..=telescope_session::MOST_TILES as u32).contains(&answer.tiles) {
            self.tiles.store(answer.tiles, Ordering::Relaxed);
        }
        self.set_canvas(answer.width, answer.height);
    }

    pub fn set_canvas(&self, width: u32, height: u32) {
        if (1..=8192).contains(&width) && (1..=8192).contains(&height) {
            *lock(&self.canvas) = Some((width, height));
        }
    }
}

/// The Macs a session of this process talks to. Media arrives on fixed ports, told apart by where
/// it comes from, so two sessions to one Mac would take each other's packets.
static HOSTS: Mutex<Option<HashSet<IpAddr>>> = Mutex::new(None);

struct Host(IpAddr);

impl Host {
    /// Waits for an earlier session with this Mac that is still ending.
    fn claim(shared: &Shared, ip: IpAddr) -> Option<Host> {
        let deadline = Instant::now() + EARLIER_SESSION;
        loop {
            if lock(&HOSTS).get_or_insert_default().insert(ip) {
                return Some(Host(ip));
            }
            if shared.stopped() || Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(hosts) = lock(&HOSTS).as_mut() {
            hosts.remove(&self.0);
        }
    }
}

/// Binds a media port. The Mac sends media to fixed ports whatever port we send from, so sessions
/// with two Macs need the same ones: each socket is connected to its own Mac and Linux gives it
/// that Mac's packets only.
fn bind_udp(port: u16, host: Ipv4Addr) -> Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // No SO_REUSEADDR: on Linux it would let any second socket take the video.
    s.set_reuse_port(true)?;
    let _ = s.set_recv_buffer_size(8 << 20);
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())
        .with_context(|| format!("UDP port {port} is taken by another program"))?;
    s.connect(&SocketAddrV4::new(host, 0).into())?;
    let s: UdpSocket = s.into();
    s.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(s)
}

/// What the session is started with.
pub struct Config {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub display: DisplayRequest,
    pub audio: bool,
}

/// What a failed connection means for the window.
fn end_of(shared: &Shared, error: &anyhow::Error) -> End {
    if let Some(auth) = error.downcast_ref::<AuthError>() {
        return match auth {
            AuthError::Rejected(_) => End::WrongLogin,
            AuthError::SrpUnavailable(_) => End::Security,
            // Somebody else may be answering there, so the plain way must not follow.
            AuthError::Unproven(_) => End::NotTrusted,
        };
    }
    if let Some(failure) = error.downcast_ref::<Failure>() {
        return match failure {
            Failure::NoAppleAuth => End::Security,
            Failure::ShareDeclined => End::NotAllowed,
            Failure::Canceled => End::Here,
            Failure::ServerRefused => End::Failed(failure.to_string()),
        };
    }
    match error.downcast_ref::<std::io::Error>() {
        // Once the Mac has answered, its silence is a lost connection.
        Some(io) => match telescope_session::net::io_end(io) {
            End::NoAnswer | End::Refused if shared.answered.load(Ordering::SeqCst) => End::Lost,
            end => end,
        },
        None => End::Failed(format!("{error:#}")),
    }
}

/// Runs a session to its end on this thread.
pub fn run(shared: Arc<Shared>, config: Config) {
    let mut threads = Vec::new();
    let mut claimed = None;
    let result = serve(&shared, &config, &mut threads, &mut claimed);
    let stopped_from_here = shared.stopped();
    shared.stop();
    for thread in threads {
        let _ = thread.join();
    }
    // The ports are free: the next session with this Mac may start.
    drop(claimed);
    let broken = shared.control.get().is_some_and(|c| c.is_broken());
    let end = match (lock(&shared.failed).take(), result) {
        (Some(end), _) => end,
        (None, _) if stopped_from_here => End::Here,
        (None, _) if broken => End::Lost,
        // The reader ends only with an error. A connection the host closed cleanly after
        // pictures arrived was ended there.
        (None, Ok(())) => End::There,
        (None, Err(error)) => {
            let closed = error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof);
            if closed && shared.is_connected() {
                End::There
            } else {
                end_of(&shared, &error)
            }
        }
    };
    shared.cut.release();
    shared.end(end);
}

fn spawn(
    threads: &mut Vec<JoinHandle<()>>,
    name: &str,
    f: impl FnOnce() + Send + 'static,
) -> Result<()> {
    threads.push(thread::Builder::new().name(name.into()).spawn(f)?);
    Ok(())
}

fn serve(
    shared: &Arc<Shared>,
    config: &Config,
    threads: &mut Vec<JoinHandle<()>>,
    claimed: &mut Option<Host>,
) -> Result<()> {
    crate::decoder::available().map_err(anyhow::Error::msg)?;
    let addresses = telescope_session::net::addresses(&config.host, config.port);
    let Ok(mut addresses) = addresses else {
        shared.fail(End::NotFound);
        return Ok(());
    };
    let Some(host) = addresses.find_map(|a| match a {
        SocketAddr::V4(a) => Some(*a.ip()),
        SocketAddr::V6(_) => None,
    }) else {
        anyhow::bail!("the fast mode needs an IPv4 address, and this Mac has none");
    };
    *claimed = Host::claim(shared, host.into());
    if claimed.is_none() {
        anyhow::bail!("this Mac is already in a session");
    }
    let addr = SocketAddr::from((host, config.port));
    // Opening a graphics card's decoder takes a moment, so it starts while the Mac is asked.
    let (fb_tx, fb_rx) = mpsc::channel();
    let (dec_tx, dec_rx) = mpsc::sync_channel(WAITING_UNITS);
    {
        let (shared, fb) = (shared.clone(), fb_tx.clone());
        spawn(threads, "mac-decode", move || {
            decode::decode(shared, dec_rx, fb)
        })?;
    }
    let sound = match config.audio {
        true => crate::sound::Receiver::new(shared.sound.clone())
            .inspect_err(|why| tracing::warn!("no sound: {why}"))
            .ok(),
        false => None,
    };
    let video_port = config.port.checked_add(1).context("no port for video")?;

    // The media burst starts right after the answer, so the sockets exist before the handshake.
    let ctrl_sock = bind_udp(config.port, host)?;
    let video_sock = bind_udp(video_port, host)?;
    let video_dest = SocketAddr::from((host, video_port));

    // Keeps the local firewall's way back open for the media while negotiating; the Mac may
    // start sending at any moment.
    let (stop_punching, punching) = mpsc::channel::<()>();
    let punch = {
        let (ctrl, video) = (ctrl_sock.try_clone()?, video_sock.try_clone()?);
        thread::Builder::new().spawn(move || {
            loop {
                let _ = ctrl.send_to(&[0], addr);
                let _ = video.send_to(&[0], video_dest);
                if punching.recv_timeout(Duration::from_millis(100))
                    != Err(mpsc::RecvTimeoutError::Timeout)
                {
                    break;
                }
            }
        })?
    };
    let params = ConnectParams {
        addr,
        user: &config.user,
        password: &config.password,
        display: config.display,
        audio: config.audio && sound.is_some(),
        on_open: &|s| {
            shared.answered.store(true, Ordering::SeqCst);
            *lock(&shared.connecting) = s.try_clone().ok();
            shared.cut.keep(s);
            if shared.stopped() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        },
        canceled: &|| shared.stopped(),
    };
    if let Err(e) = handshake::warmup(&params) {
        // A Mac that cannot be reached is not tried a second time.
        if !shared.answered.load(Ordering::SeqCst) {
            drop(stop_punching);
            return Err(e);
        }
        tracing::debug!("the first, short connection failed: {e:#}");
    }
    let negotiated = handshake::connect(&params);
    drop(stop_punching);
    let _ = punch.join();
    lock(&shared.connecting).take();
    let neg = negotiated?;
    if shared.stopped() {
        return Ok(());
    }

    if let Some(canvas) = neg.canvas {
        shared.set_answer(canvas);
    }
    // We write to the host every tick, so a host that went to sleep or a network that vanished
    // shows up as unacknowledged data.
    let _ = socket2::SockRef::from(&neg.stream).set_tcp_user_timeout(Some(CONTROL_ACK_TIMEOUT));
    let mut reader = neg.stream.try_clone()?;
    reader.set_read_timeout(None)?;
    let control = Arc::new(Control::new(
        neg.stream,
        neg.sealer,
        neg.record_key,
        neg.offer.clone(),
    )?);
    let _ = shared.control.set(control.clone());
    if shared.stopped() {
        return Ok(());
    }

    {
        let (shared, fb, sock) = (shared.clone(), fb_tx.clone(), video_sock.try_clone()?);
        let (key, dec_tx) = (neg.offer.video_key_s, dec_tx.clone());
        spawn(threads, "mac-video", move || {
            video::video_rx(shared, sock, key, dec_tx, fb)
        })?;
    }
    {
        let (shared, sock) = (shared.clone(), ctrl_sock.try_clone()?);
        let video = neg.offer.video_key_s;
        let audio = sound.map(|s| (SrtpReceiver::new(&neg.offer.audio_key_s), s));
        spawn(threads, "mac-reports", move || {
            reports(shared, sock, video, audio)
        })?;
    }
    {
        let shared = shared.clone();
        let sockets = feedback::Sockets {
            ctrl: ctrl_sock,
            video: video_sock,
            ctrl_dest: addr,
            video_dest,
        };
        let offer = neg.offer.clone();
        spawn(threads, "mac-feedback", move || {
            feedback::feedback(shared, sockets, offer, fb_rx, dec_tx)
        })?;
    }
    {
        let shared = shared.clone();
        spawn(threads, "mac-watch", move || watch_first_picture(&shared))?;
    }

    {
        let mut stats = lock(&shared.stats);
        stats.codec = "HEVC".into();
    }
    // Told of what is copied there from now on; what was copied before the session stays there.
    control.send(&crate::proto::clipboard::enable_auto_pasteboard());
    let mut rx = control::ControlReader::new(shared.clone(), control, fb_tx);
    for message in neg.pending {
        rx.dispatch(&message);
    }
    rx.run(&mut reader, neg.opener)?;
    Ok(())
}

/// Ends a session that shows nothing, so that another way can be tried.
fn watch_first_picture(shared: &Shared) {
    let started = Instant::now();
    while started.elapsed() < FIRST_PICTURE {
        if shared.stopped() || shared.is_connected() {
            return;
        }
        let packets = shared.last_video_packet.load(Ordering::Relaxed) != 0;
        if !packets && started.elapsed() >= FIRST_PACKET {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let why = if shared.last_video_packet.load(Ordering::Relaxed) == 0 {
        "no video arrived: a firewall may block UDP ports 5900 and 5901"
    } else {
        "video arrived and gave no picture"
    };
    shared.fail(End::Failed(why.into()));
}

/// The other media port: the Mac's reports, and its sound.
fn reports(
    shared: Arc<Shared>,
    sock: UdpSocket,
    key: [u8; crate::proto::offers::SRTP_BLOB_LEN],
    mut sound: Option<(SrtpReceiver, crate::sound::Receiver)>,
) {
    let srtcp = SrtcpReceiver::new(&key);
    let mut buf = vec![0u8; 65536];
    while !shared.stopped() {
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => {
                let pkt = &buf[..n];
                if rtcp::is_rtcp(pkt) {
                    if let Some(data) = srtcp.unprotect(pkt) {
                        video::record_sender_reports(&shared, &data);
                    }
                } else if let Some((srtp, receiver)) = sound.as_mut()
                    && let Some(packet) = srtp.unprotect(pkt)
                    && packet.pt == AUDIO_PT
                {
                    receiver.packet(&packet);
                }
            }
            Err(e) if timed_out(&e) => {}
            Err(e) => {
                tracing::debug!("reports socket: {e}");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}
