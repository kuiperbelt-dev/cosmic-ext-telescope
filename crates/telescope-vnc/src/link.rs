//! The connection, plain or in TLS, written from any thread and read from one, so input never waits
//! behind the picture.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use openssl::ssl::{ErrorCode, Ssl, SslStream};

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What TLS reads from and writes to: bytes in memory, which the threads move to and from the socket.
#[derive(Default)]
pub struct Pipe {
    incoming: Vec<u8>,
    taken: usize,
    outgoing: Vec<u8>,
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let rest = &self.incoming[self.taken..];
        if rest.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = buf.len().min(rest.len());
        buf[..n].copy_from_slice(&rest[..n]);
        self.taken += n;
        Ok(n)
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outgoing.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Link {
    tls: OnceLock<Mutex<SslStream<Pipe>>>,
    /// Held from encrypting to sending, so records leave in the order they were made.
    socket: Mutex<TcpStream>,
    pub received: AtomicU64,
}

impl Link {
    /// The link, and the one reader of it.
    pub fn new(socket: TcpStream) -> io::Result<(Arc<Link>, Reader)> {
        let reading = socket.try_clone()?;
        let link = Arc::new(Link {
            tls: OnceLock::new(),
            socket: Mutex::new(socket),
            received: AtomicU64::new(0),
        });
        let reader = Reader {
            link: Arc::clone(&link),
            socket: reading,
            data: vec![0; 64 * 1024],
            at: 0,
            end: 0,
            raw: vec![0; 64 * 1024],
        };
        Ok((link, reader))
    }

    pub fn send(&self, data: &[u8]) -> io::Result<()> {
        let mut socket = lock(&self.socket);
        let Some(tls) = self.tls.get() else {
            return socket.write_all(data);
        };
        let out = {
            let mut tls = lock(tls);
            if !data.is_empty() {
                tls.ssl_write(data).map_err(io::Error::other)?;
            }
            std::mem::take(&mut tls.get_mut().outgoing)
        };
        socket.write_all(&out)
    }

    pub fn close(&self) {
        // Without the lock, which a send stuck on a dead connection may hold.
        if let Ok(socket) = self.socket.try_lock() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    /// Starts TLS on the connection. Nothing may be waiting to be read.
    pub fn secure(&self, reader: &mut Reader, ssl: Ssl) -> io::Result<()> {
        if reader.at != reader.end {
            return Err(crate::wire::broken("data ahead of the handshake"));
        }
        let mut tls = SslStream::new(ssl, Pipe::default()).map_err(io::Error::other)?;
        loop {
            let done = tls.connect();
            let out = std::mem::take(&mut tls.get_mut().outgoing);
            lock(&self.socket).write_all(&out)?;
            match done {
                Ok(()) => break,
                Err(e) if e.code() == ErrorCode::WANT_READ => {
                    let n = reader.receive()?;
                    tls.get_mut().incoming.extend_from_slice(&reader.raw[..n]);
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
        self.tls
            .set(Mutex::new(tls))
            .map_err(|_| io::Error::other("TLS twice"))
    }

    /// The certificate the server showed, in DER.
    pub fn certificate(&self) -> Option<Vec<u8>> {
        let tls = lock(self.tls.get()?);
        tls.ssl().peer_certificate()?.to_der().ok()
    }
}

pub struct Reader {
    link: Arc<Link>,
    socket: TcpStream,
    data: Vec<u8>,
    at: usize,
    end: usize,
    raw: Vec<u8>,
}

impl Reader {
    /// Reads from the socket into `raw`.
    fn receive(&mut self) -> io::Result<usize> {
        let n = self.socket.read(&mut self.raw)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.link.received.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn fill(&mut self) -> io::Result<usize> {
        let link = Arc::clone(&self.link);
        loop {
            let Some(tls) = link.tls.get() else {
                let n = self.receive()?;
                self.data[..n].copy_from_slice(&self.raw[..n]);
                return Ok(n);
            };
            let answer = {
                let mut tls = lock(tls);
                let read = tls.ssl_read(&mut self.data);
                let answer = !tls.get_ref().outgoing.is_empty();
                match read {
                    Ok(n) if n > 0 => return Ok(n),
                    Ok(_) => return Ok(0),
                    Err(e) if e.code() == ErrorCode::WANT_READ => {}
                    Err(e) if e.code() == ErrorCode::ZERO_RETURN => return Ok(0),
                    Err(e) => return Err(io::Error::other(e)),
                }
                answer
            };
            if answer {
                link.send(&[])?;
            }
            let n = self.receive()?;
            let mut tls = lock(tls);
            let pipe = tls.get_mut();
            pipe.incoming.drain(..pipe.taken);
            pipe.taken = 0;
            pipe.incoming.extend_from_slice(&self.raw[..n]);
        }
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.end {
            self.end = self.fill()?;
            self.at = 0;
        }
        let n = buf.len().min(self.end - self.at);
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
