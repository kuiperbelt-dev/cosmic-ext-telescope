//! Signing in against stand-ins on loopback, written from the protocol document.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use openssl::bn::{BigNum, BigNumContext};
use openssl::hash::{MessageDigest, hash};
use openssl::ssl::{Ssl, SslContext, SslMethod, SslVersion};
use openssl::symm::{Cipher, Crypter, Mode};
use telescope_session::{Ask, Desktop, End, Event, Login};
use telescope_vnc::Target;

const WAIT: Duration = Duration::from_secs(10);

fn read<const N: usize>(from: &mut TcpStream) -> [u8; N] {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes).unwrap();
    bytes
}

/// A server that offers one security type and then does `serve`, and the session talking to it.
fn start<T: Send + 'static>(
    kind: u8,
    login: Login,
    serve: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (
    telescope_session::Session,
    Receiver<Event>,
    thread::JoinHandle<T>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut client, _) = listener.accept().unwrap();
        client.set_read_timeout(Some(WAIT)).unwrap();
        client.write_all(b"RFB 003.008\n").unwrap();
        assert_eq!(&read::<12>(&mut client), b"RFB 003.008\n");
        client.write_all(&[1, kind]).unwrap();
        assert_eq!(read::<1>(&mut client), [kind]);
        serve(client)
    });
    let (to_test, events) = mpsc::channel();
    let target = Target {
        host: "127.0.0.1".into(),
        port,
        fingerprint: None,
        unencrypted_ok: false,
        unverified_ok: false,
        password_worked: false,
    };
    let desktop = Desktop {
        width: 800,
        height: 600,
        scale_percent: 100,
    };
    let events_to = Box::new(move |event| drop(to_test.send(event)));
    let session = telescope_vnc::start(target, login, desktop, events_to);
    (session, events, server)
}

fn nobody() -> Login {
    Login {
        user: String::new(),
        domain: None,
        password: String::new(),
    }
}

fn ended(events: &Receiver<Event>) -> End {
    match events.recv_timeout(WAIT).unwrap() {
        Event::Ended(end) => end,
        _ => panic!("something else came first"),
    }
}

#[test]
fn a_no_to_an_unencrypted_connection_sends_nothing_typed() {
    let typed = Login {
        user: "ines".into(),
        domain: None,
        password: "open sesame".into(),
    };
    let (_session, events, server) = start(2, typed, |mut client| {
        client.write_all(&[7; 16]).unwrap();
        let mut rest = Vec::new();
        let _ = client.read_to_end(&mut rest);
        rest
    });
    let Ok(Event::Ask(Ask::NotEncrypted { answer })) = events.recv_timeout(WAIT) else {
        panic!("no question");
    };
    answer.send(false).unwrap();
    assert_eq!(ended(&events), End::Security);
    assert_eq!(server.join().unwrap(), Vec::<u8>::new());
}

#[test]
fn a_computer_that_cannot_prove_itself_gets_nothing_typed_without_a_yes() {
    let typed = Login {
        user: "ines".into(),
        domain: None,
        password: "open sesame".into(),
    };
    // VeNCrypt with name and password inside TLS that has no certificate (259).
    let (_session, events, server) = start(19, typed, |mut client| {
        client.write_all(&[0, 2]).unwrap();
        assert_eq!(read::<2>(&mut client), [0, 2]);
        client.write_all(&[0, 1, 0, 0, 1, 3]).unwrap();
        assert_eq!(read::<4>(&mut client), [0, 0, 1, 3]);
        client.write_all(&[1]).unwrap();
        let mut context = SslContext::builder(SslMethod::tls_server()).unwrap();
        context
            .set_max_proto_version(Some(SslVersion::TLS1_2))
            .unwrap();
        context.set_cipher_list("aNULL:@SECLEVEL=0").unwrap();
        let ssl = Ssl::new(&context.build()).unwrap();
        let mut tls = ssl.accept(client).unwrap();
        let mut rest = Vec::new();
        let _ = tls.read_to_end(&mut rest);
        rest
    });
    let Ok(Event::Ask(Ask::NotVerified { answer })) = events.recv_timeout(WAIT) else {
        panic!("no question");
    };
    answer.send(false).unwrap();
    assert_eq!(ended(&events), End::Security);
    assert_eq!(server.join().unwrap(), Vec::<u8>::new());
}

#[test]
fn apples_sign_in_carries_name_and_password_encrypted() {
    let (_session, events, server) = start(30, nobody(), |mut client| {
        let prime = BigNum::get_rfc2409_prime_1024().unwrap();
        let secret = BigNum::from_u32(0x1234_5679).unwrap();
        let mut context = BigNumContext::new().unwrap();
        let mut public = BigNum::new().unwrap();
        let two = BigNum::from_u32(2).unwrap();
        public.mod_exp(&two, &secret, &prime, &mut context).unwrap();
        client.write_all(&[0, 2, 0, 128]).unwrap();
        client.write_all(&prime.to_vec()).unwrap();
        client
            .write_all(&public.to_vec_padded(128).unwrap())
            .unwrap();

        let encrypted = read::<128>(&mut client);
        let theirs = BigNum::from_slice(&read::<128>(&mut client)).unwrap();
        let mut shared = BigNum::new().unwrap();
        shared
            .mod_exp(&theirs, &secret, &prime, &mut context)
            .unwrap();
        let key = hash(MessageDigest::md5(), &shared.to_vec_padded(128).unwrap()).unwrap();
        let mut aes = Crypter::new(Cipher::aes_128_ecb(), Mode::Decrypt, &key, None).unwrap();
        aes.pad(false);
        let mut plain = [0; 144];
        aes.update(&encrypted, &mut plain).unwrap();
        // The sign-in is refused, with a reason.
        client
            .write_all(&[0, 0, 0, 1, 0, 0, 0, 2, b'n', b'o'])
            .unwrap();
        plain
    });
    let Ok(Event::Ask(Ask::NotEncrypted { answer })) = events.recv_timeout(WAIT) else {
        panic!("no question");
    };
    answer.send(true).unwrap();
    let Ok(Event::Ask(Ask::Login { name: true, answer })) = events.recv_timeout(WAIT) else {
        panic!("no sign-in");
    };
    answer
        .send(Login {
            user: "ines".into(),
            domain: None,
            password: "open sesame".into(),
        })
        .unwrap();
    assert_eq!(ended(&events), End::WrongLogin);
    let plain = server.join().unwrap();
    assert!(plain[..64].starts_with(b"ines\0"));
    assert!(plain[64..128].starts_with(b"open sesame\0"));
}
