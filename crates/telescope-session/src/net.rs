//! What every protocol does with its socket.

use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs as _};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crate::End;

/// What an error on the connection means.
pub fn io_end(error: &io::Error) -> End {
    use io::ErrorKind as Kind;
    match error.kind() {
        Kind::ConnectionRefused => End::Refused,
        Kind::TimedOut | Kind::WouldBlock | Kind::HostUnreachable | Kind::NetworkUnreachable => {
            End::NoAnswer
        }
        Kind::UnexpectedEof
        | Kind::ConnectionReset
        | Kind::ConnectionAborted
        | Kind::BrokenPipe => End::Lost,
        _ => End::Failed(error.to_string()),
    }
}

/// The addresses of a name. A plain name the network's name server does not know, as for most Macs, is looked for
/// among the computers that announce themselves.
pub fn addresses(host: &str, port: u16) -> io::Result<std::vec::IntoIter<SocketAddr>> {
    (host, port).to_socket_addrs().or_else(|error| {
        if host.contains(['.', ':']) {
            return Err(error);
        }
        (format!("{host}.local"), port).to_socket_addrs()
    })
}

/// Looks the name up and connects to the first of its addresses that answers within `wait`.
pub fn open(
    host: &str,
    port: u16,
    wait: Duration,
    canceled: &dyn Fn() -> bool,
) -> Result<TcpStream, End> {
    let addresses = addresses(host, port).map_err(|_| End::NotFound)?;
    let mut end = End::NotFound;
    for address in addresses {
        if canceled() {
            return Err(End::Here);
        }
        match TcpStream::connect_timeout(&address, wait) {
            Ok(stream) => return Ok(stream),
            // A refusal says more than another address that stays silent.
            Err(error) if end != End::Refused => end = io_end(&error),
            Err(_) => {}
        }
    }
    Err(end)
}

/// A computer that sleeps or drops off the network says nothing. Probes go out after five quiet
/// seconds, and the connection is given up once nothing has answered for [`SILENT`].
const QUIET: Duration = Duration::from_secs(5);
const PROBE_EVERY: Duration = Duration::from_secs(3);
const PROBES: u32 = 3;
const SILENT: Duration = Duration::from_secs(14);

/// For a signed-in connection: reads wait for ever, sends give up, and a silent computer is noticed.
pub fn watch(socket: &TcpStream) -> io::Result<()> {
    socket.set_read_timeout(None)?;
    socket.set_write_timeout(Some(Duration::from_secs(20)))?;
    let options = socket2::SockRef::from(socket);
    options.set_tcp_keepalive(
        &socket2::TcpKeepalive::new()
            .with_time(QUIET)
            .with_interval(PROBE_EVERY)
            .with_retries(PROBES),
    )?;
    options.set_tcp_user_timeout(Some(SILENT))
}

/// How long a session that was let go of has for its goodbyes.
const GOODBYE: Duration = Duration::from_millis(1500);

/// A second hold on a session's socket, to end it from outside. A computer that stops reading leaves every send
/// waiting, and with it the thread that would close the connection.
#[derive(Clone, Default)]
pub struct Cut(Arc<Mutex<Option<TcpStream>>>);

impl Cut {
    /// The socket in use from now on.
    pub fn keep(&self, socket: &TcpStream) {
        *self.held() = socket.try_clone().ok();
    }

    /// The session ended by itself: the hold would keep its connection open.
    pub fn release(&self) {
        self.held().take();
    }

    /// Shuts the socket down once the goodbyes had their time, which wakes whoever waits on it.
    pub(crate) fn later(&self) {
        let cut = self.clone();
        // Without a thread the send's own time limit ends it.
        let _ = thread::Builder::new().name("cut".into()).spawn(move || {
            thread::sleep(GOODBYE);
            if let Some(socket) = cut.held().take() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        });
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<TcpStream>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
