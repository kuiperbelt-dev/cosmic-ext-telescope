use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use telescope_core::address::AddressError;
use telescope_core::probe::{Offer, Timeouts, look};
use telescope_core::{Address, Computer, Protocol, Store, Trust};

#[test]
fn addresses_as_typed() {
    let read = |typed| Address::parse(typed).map(|a| (a.host, a.port, a.protocol));
    let ok = |host: &str, port, protocol| Ok((host.to_owned(), port, protocol));
    assert_eq!(read(" office.local "), ok("office.local", None, None));
    assert_eq!(read("office:5901"), ok("office", Some(5901), None));
    assert_eq!(read("192.0.2.7:3390"), ok("192.0.2.7", Some(3390), None));
    assert_eq!(read("2001:db8::7"), ok("2001:db8::7", None, None));
    assert_eq!(
        read("[fe80::1%eth0]:5900"),
        ok("fe80::1%eth0", Some(5900), None)
    );
    assert_eq!(
        read("RDP://office/"),
        ok("office", None, Some(Protocol::Rdp))
    );
    assert_eq!(
        read("vnc://[::1]:5902"),
        ok("::1", Some(5902), Some(Protocol::Vnc))
    );
    assert_eq!(read("http://office"), Err(AddressError::Scheme));
    assert_eq!(read("office:70000"), Err(AddressError::Port));
    assert_eq!(read("192.0.2.300"), Err(AddressError::Host));
    assert_eq!(read("my office"), Err(AddressError::Host));
    assert_eq!(read("  "), Err(AddressError::Empty));
}

fn store(dir: &std::path::Path) -> Store {
    Store::new(dir.join("config"), dir.join("cache"))
}

#[test]
fn a_file_that_cannot_be_read_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let file = dir.path().join("config/computers.ron");
    fs::create_dir_all(dir.path().join("config")).unwrap();

    fs::write(&file, "(version: 1, list: [half").unwrap();
    let loaded = store.update(|c| c.show_nearby = false).unwrap();
    let kept = loaded.set_aside.unwrap();
    assert_eq!(
        fs::read_to_string(kept).unwrap(),
        "(version: 1, list: [half"
    );

    fs::write(&file, "(version: 9, something: new)").unwrap();
    assert!(store.update(|c| c.show_nearby = true).is_err());
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "(version: 9, something: new)"
    );
}

#[test]
fn a_changed_certificate_needs_its_own_yes() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let address = Address::parse("office.local").unwrap();
    let computer = Computer::new("Office", &address).unwrap();
    let id = computer.id.clone();
    let stale = computer.clone();
    store.update(|c| c.add(computer)).unwrap();
    let trusted = |store: &Store, fp| {
        store
            .load()
            .unwrap()
            .get(&id)
            .unwrap()
            .check(Protocol::Rdp, fp)
    };

    assert_eq!(trusted(&store, "AA"), Trust::First);
    store
        .update(|c| assert!(c.trust(&id, Protocol::Rdp, "AA", None)))
        .unwrap();
    // Neither a second first connection nor a window with an old copy replaces it.
    store
        .update(|c| assert!(!c.trust(&id, Protocol::Rdp, "BB", None)))
        .unwrap();
    store
        .update(|c| assert!(c.edit(&id, |now| *now = stale)))
        .unwrap();
    let changed = Trust::Changed {
        old: "AA".into(),
        new: "BB".into(),
    };
    assert_eq!(trusted(&store, "BB"), changed);

    store
        .update(|c| assert!(c.trust(&id, Protocol::Rdp, "BB", Some("AA"))))
        .unwrap();
    assert_eq!(trusted(&store, "BB"), Trust::Same);
}

/// A port that answers `greeting` at once, or `reply` once something is sent.
fn server(greeting: &'static [u8], reply: &'static [u8]) -> Address {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(greeting).unwrap();
        let mut request = [0; 64];
        if stream.read(&mut request).unwrap_or(0) > 0 {
            stream.write_all(reply).unwrap();
        }
    });
    Address::parse(&format!("127.0.0.1:{port}")).unwrap()
}

#[test]
fn what_answers_is_told_apart() {
    let offer = |address: Address| match look(&address, Timeouts::default()) {
        Offer::One {
            protocol, apple, ..
        } => Ok((protocol, apple)),
        other => Err(other),
    };
    let rdp = server(
        b"",
        &[3, 0, 0, 19, 14, 0xD0, 0, 0, 0, 0, 0, 2, 0, 8, 0, 2, 0, 0, 0],
    );
    assert_eq!(offer(rdp), Ok((Protocol::Rdp, false)));
    assert_eq!(
        offer(server(b"RFB 003.008\n", b"")),
        Ok((Protocol::Vnc, false))
    );
    assert_eq!(
        offer(server(b"RFB 003.889\n", b"")),
        Ok((Protocol::Vnc, true))
    );
    assert_eq!(offer(server(b"SSH-2.0-x\r\n", b"")), Err(Offer::NoSharing));
}
