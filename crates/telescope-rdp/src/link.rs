//! The encrypted connection once signed in, read and written from different threads, so input never waits
//! behind the picture.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use telescope_session::Command;
use tokio_rustls::rustls::ClientConnection;

/// How much received data may wait to be decoded before the socket is left unread.
const BACKLOG: usize = 8 * 1024 * 1024;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What wakes the session thread.
pub enum Wake {
    Data(Vec<u8>),
    Command(Command),
    Closed,
}

pub struct Link {
    tls: Mutex<ClientConnection>,
    /// Held from encrypting to sending, so records leave in the order they were made.
    socket: Mutex<TcpStream>,
    /// Input kept back while the server starts its session over, when it takes none.
    held: Mutex<Option<Vec<Vec<u8>>>>,
    /// Bytes received and not decoded yet, and the signal that some were.
    waiting: (Mutex<usize>, Condvar),
    pub received: AtomicU64,
}

impl Link {
    pub fn new(mut tls: ClientConnection, socket: TcpStream) -> io::Result<Self> {
        tls.set_buffer_limit(None);
        telescope_session::net::watch(&socket)?;
        Ok(Self {
            tls: Mutex::new(tls),
            socket: Mutex::new(socket),
            held: Mutex::default(),
            waiting: Default::default(),
            received: AtomicU64::new(0),
        })
    }

    /// Encrypts and sends. Nothing to send still flushes what TLS wants to say.
    pub fn send(&self, data: &[u8]) -> io::Result<()> {
        let mut socket = lock(&self.socket);
        let mut out = Vec::new();
        {
            let mut tls = lock(&self.tls);
            tls.writer().write_all(data)?;
            while tls.wants_write() {
                tls.write_tls(&mut out)?;
            }
        }
        socket.write_all(&out)
    }

    /// Sends input, or keeps it until [`Link::release_input`].
    pub fn send_input(&self, frame: Vec<u8>) -> io::Result<()> {
        let mut held = lock(&self.held);
        match held.as_mut() {
            Some(held) => {
                held.push(frame);
                Ok(())
            }
            None => self.send(&frame),
        }
    }

    pub fn hold_input(&self) {
        lock(&self.held).get_or_insert_default();
    }

    pub fn release_input(&self) -> io::Result<()> {
        // Kept until everything is out, so that newer input stays behind it.
        let mut held = lock(&self.held);
        for frame in held.take().unwrap_or_default() {
            self.send(&frame)?;
        }
        Ok(())
    }

    pub fn close(&self) {
        // Without the lock, which a send stuck on a dead connection may hold.
        if let Ok(socket) = self.socket.try_lock() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        // Lets a reader that waits for room go on, and find that nobody listens.
        let (waiting, room) = &self.waiting;
        *lock(waiting) = 0;
        room.notify_one();
    }

    fn decrypt(&self, mut raw: &[u8]) -> io::Result<Vec<u8>> {
        let mut plain = Vec::new();
        let mut tls = lock(&self.tls);
        loop {
            if !raw.is_empty() {
                tls.read_tls(&mut raw)?;
                tls.process_new_packets().map_err(io::Error::other)?;
            }
            let mut chunk = [0; 16 * 1024];
            loop {
                match tls.reader().read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => plain.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            if raw.is_empty() {
                return Ok(plain);
            }
        }
    }

    /// Reads the socket on a thread of its own until it closes.
    pub fn read_in_background(self: &Arc<Self>, to: Sender<Wake>) -> io::Result<()> {
        let mut socket = lock(&self.socket).try_clone()?;
        let link = Arc::clone(self);
        thread::Builder::new()
            .name("rdp-read".into())
            .spawn(move || {
                let mut raw = vec![0; 64 * 1024];
                // What arrived with the end of the sign-in.
                let mut read = 0;
                while let Ok(plain) = link.decrypt(&raw[..read]) {
                    if lock(&link.tls).wants_write() && link.send(&[]).is_err() {
                        break;
                    }
                    if !plain.is_empty() {
                        let (waiting, room) = &link.waiting;
                        let mut waiting = room
                            .wait_while(lock(waiting), |n| *n > BACKLOG)
                            .unwrap_or_else(PoisonError::into_inner);
                        *waiting += plain.len();
                        drop(waiting);
                        if to.send(Wake::Data(plain)).is_err() {
                            return;
                        }
                    }
                    read = match socket.read(&mut raw) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    link.received.fetch_add(read as u64, Ordering::Relaxed);
                }
                let _ = to.send(Wake::Closed);
            })?;
        Ok(())
    }

    fn took(&self, bytes: usize) {
        let (waiting, room) = &self.waiting;
        let mut waiting = lock(waiting);
        *waiting = waiting.saturating_sub(bytes);
        room.notify_one();
    }
}

/// The session thread's side of the [`Link`]: reading gives received data, and stops with
/// [`io::ErrorKind::Interrupted`] when a command came or [`io::ErrorKind::TimedOut`] at the deadline.
pub struct Inbox {
    pub link: Arc<Link>,
    wake: Receiver<Wake>,
    data: Vec<u8>,
    taken: usize,
    pub commands: VecDeque<Command>,
    pub deadline: Option<Instant>,
}

impl Inbox {
    /// `data` is what already arrived during the sign-in.
    pub fn new(link: Arc<Link>, wake: Receiver<Wake>, data: Vec<u8>) -> Self {
        Self {
            link,
            wake,
            data,
            taken: 0,
            commands: VecDeque::new(),
            deadline: None,
        }
    }
}

impl Read for Inbox {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.taken == self.data.len() {
            let wake = match self.deadline {
                Some(at) => self
                    .wake
                    .recv_timeout(at.saturating_duration_since(Instant::now())),
                None => self.wake.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match wake {
                Ok(Wake::Data(data)) => {
                    self.link.took(data.len());
                    self.data = data;
                    self.taken = 0;
                }
                Ok(Wake::Command(command)) => {
                    self.commands.push_back(command);
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Ok(Wake::Closed) | Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = buf.len().min(self.data.len() - self.taken);
        buf[..n].copy_from_slice(&self.data[self.taken..self.taken + n]);
        self.taken += n;
        Ok(n)
    }
}

impl Write for Inbox {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.link.send(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
