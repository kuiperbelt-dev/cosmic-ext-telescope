//! Against servers this test starts on loopback.

use std::io::{Read, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use ironrdp_server::{
    Credentials, DesktopSize, DisplayContext, DisplayUpdate, KeyboardEvent, MouseEvent, RdpServer,
    RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, ServerResult,
};
use telescope_rdp::Target;
use telescope_session::{Ask, Command, Desktop, End, Event, Input, Login, Session};
use tokio_rustls::rustls;

const WAIT: Duration = Duration::from_secs(20);

fn connect(address: SocketAddr, password: &str) -> (Session, Receiver<Event>) {
    let (to_test, events) = mpsc::channel();
    let session = telescope_rdp::start(
        Target {
            host: address.ip().to_string(),
            port: address.port(),
            fingerprint: None,
            play_there: false,
            password_worked: false,
            keyboard_layout: 0x409,
        },
        Login {
            user: "someone".into(),
            domain: None,
            password: password.into(),
        },
        Desktop {
            width: 800,
            height: 600,
            scale_percent: 100,
        },
        Box::new(move |event| drop(to_test.send(event))),
    );
    (session, events)
}

/// Answers the certificate question and returns how the session ended, if it did before connecting.
fn outcome(events: &Receiver<Event>) -> Option<End> {
    loop {
        match events.recv_timeout(WAIT).expect("no event") {
            Event::Ask(Ask::Trust { answer, .. }) => answer.send(true).unwrap(),
            Event::Connected => return None,
            Event::Ended(end) => return Some(end),
            _ => {}
        }
    }
}

fn identity() -> (rustls::ServerConfig, Vec<u8>) {
    let made = rcgen::generate_simple_self_signed(vec!["test".to_owned()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let public = made.signing_key.public_key_raw().to_vec();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    (config, public)
}

struct Keys(Sender<(u8, bool)>);

impl RdpServerInputHandler for Keys {
    fn keyboard(&mut self, event: KeyboardEvent) {
        let key = match event {
            KeyboardEvent::Pressed { code, .. } => (code, true),
            KeyboardEvent::Released { code, .. } => (code, false),
            _ => return,
        };
        let _ = self.0.send(key);
    }

    fn mouse(&mut self, _: MouseEvent) {}
}

struct Display(u16);

struct Still;

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Still {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        std::future::pending().await
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize {
        DesktopSize {
            width: self.0,
            height: self.0,
        }
    }

    async fn updates(
        &mut self,
        _: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(Still))
    }
}

/// IronRDP's server, for one connection, with a square desktop of `side` pixels.
fn server(side: u16) -> SocketAddr {
    listening(side, mpsc::channel().0)
}

/// The same, and tells every key it gets: the scancode, and whether it went down.
fn listening(side: u16, keys: Sender<(u8, bool)>) -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let (config, public) = identity();
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
            let mut server = RdpServer::builder()
                .with_addr(address)
                .with_hybrid(acceptor, public)
                .with_input_handler(Keys(keys))
                .with_display_handler(Display(side))
                .build();
            server.set_credentials(Some(Credentials {
                username: "someone".into(),
                password: "right".into(),
                domain: None,
            }));
            let (stream, _) = listener.accept().await.unwrap();
            let _ = server.run_connection(stream).await;
        });
    });
    address
}

#[test]
fn a_wrong_password_is_told_as_one() {
    let (_session, events) = connect(server(800), "wrong");
    assert_eq!(outcome(&events), Some(End::WrongLogin));
}

#[test]
fn a_server_that_claims_an_enormous_desktop_is_refused() {
    let (_session, events) = connect(server(30000), "right");
    assert!(matches!(outcome(&events), Some(End::Failed(_))));
}

#[test]
fn nothing_typed_is_sent_before_the_certificate_is_trusted() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        let mut request = [0; 512];
        let n = socket.read(&mut request).unwrap();
        let mut seen = request[..n].to_vec();
        // The X.224 confirmation that chooses Network Level Authentication.
        socket
            .write_all(&[3, 0, 0, 19, 14, 0xD0, 0, 0, 0, 0, 0, 2, 0, 8, 0, 2, 0, 0, 0])
            .unwrap();
        let tls = rustls::ServerConnection::new(Arc::new(identity().0)).unwrap();
        let mut tls = rustls::StreamOwned::new(tls, socket);
        // Ends when the client leaves.
        let _ = tls.read_to_end(&mut seen);
        seen
    });

    let (_session, events) = connect(address, "a password");
    let Ok(Event::Ask(Ask::Trust { answer, .. })) = events.recv_timeout(WAIT) else {
        panic!("no certificate question");
    };
    // Nothing more may come while the question is open.
    assert!(matches!(
        events.recv_timeout(Duration::from_millis(500)),
        Err(RecvTimeoutError::Timeout)
    ));
    answer.send(false).unwrap();
    assert!(matches!(
        events.recv_timeout(WAIT),
        Ok(Event::Ended(End::NotTrusted))
    ));

    let seen = server.join().unwrap();
    let said = |word: &[u8]| seen.windows(word.len()).any(|w| w == word);
    assert!(!said(b"someone") && !said(b"a password"));
    // Only the first request: nothing came over TLS.
    assert_eq!(
        usize::from(u16::from_be_bytes([seen[2], seen[3]])),
        seen.len()
    );
}

#[test]
fn a_key_held_while_closing_is_let_go_there() {
    const A: u8 = 0x1E;
    let (keys, got) = mpsc::channel();
    let (session, events) = connect(listening(800, keys), "right");
    assert_eq!(outcome(&events), None);
    let send = |command| session.commands.send(command).unwrap();
    send(Command::Input(Input::Key {
        keysym: 0,
        code: 30,
        down: true,
    }));
    // Input is taken once the session is up; wait for the press to arrive.
    while got.recv_timeout(WAIT).expect("no key arrived") != (A, true) {}
    send(Command::Disconnect);
    while got.recv_timeout(WAIT).expect("the key stayed down") != (A, false) {}
}
