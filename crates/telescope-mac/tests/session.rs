//! A session with the stand-in Mac, from sign-in to picture. It runs itself again in a network
//! namespace of its own, so that the ports are free and nothing leaves this computer.
//!
//! Needs `ffmpeg` with libx265, and the decoder library (`cargo build -p telescope-hevc`).

mod standin;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use telescope_session::{Command, Desktop, Event, Login};

const INSIDE: &str = "TELESCOPE_STAND_IN_NETWORK";
const NAME: &str = "a_session_shows_the_stand_ins_picture";

#[test]
fn a_session_shows_the_stand_ins_picture() {
    if std::env::var_os(INSIDE).is_none() {
        let test = std::env::current_exe().expect("the test program");
        let status = std::process::Command::new("unshare")
            .args(["-rn", "sh", "-c"])
            .arg(format!(
                "ip link set lo up && exec \"$0\" --exact {NAME} --nocapture"
            ))
            .arg(test)
            .env(INSIDE, "1")
            .status()
            .expect("unshare");
        assert!(status.success(), "the session in its own network failed");
        return;
    }
    telescope_mac::available().expect("build the decoder first: cargo build -p telescope-hevc");

    let clip = std::env::temp_dir().join(format!("telescope-test-{}.hevc", std::process::id()));
    let encoded = standin::encode((1280, 720), "color=c=0x3060c0").expect("ffmpeg");
    std::fs::write(&clip, encoded).expect("the clip");
    let _standin = standin::start(standin::Options {
        clip: Some(clip.clone()),
        heard: None,
    })
    .expect("the stand-in");

    let (events, heard) = mpsc::channel();
    let session = telescope_mac::start(
        telescope_mac::Target {
            host: standin::ADDRESS.to_string(),
            port: standin::PORT,
            sound: true,
        },
        Login {
            user: standin::USER.into(),
            domain: None,
            password: standin::PASSWORD.into(),
        },
        Desktop {
            width: 1280,
            height: 720,
            scale_percent: 100,
        },
        Box::new(move |event| {
            let _ = events.send(event);
        }),
    );

    let next = || {
        heard
            .recv_timeout(Duration::from_secs(30))
            .expect("an event")
    };
    loop {
        match next() {
            Event::Connected => break,
            Event::Ended(end) => panic!("ended before a picture: {end:?}"),
            _ => {}
        }
    }
    // All four tiles, then each one's colour.
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.screen.lock().tiles.iter().flatten().count() < 4 {
        assert!(Instant::now() < deadline, "not all tiles came");
        std::thread::sleep(Duration::from_millis(20));
    }
    {
        let screen = session.screen.lock();
        assert_eq!((screen.width, screen.height), (1280, 720));
        for y in [0, 200, 400, 600, 719] {
            let found = screen.rgb(640, y);
            let close = found
                .iter()
                .zip([0x30u8, 0x60, 0xc0])
                .all(|(a, b)| a.abs_diff(b) <= 4);
            assert!(close, "at line {y}: {found:?}");
        }
    }
    let _ = session.commands.send(Command::Disconnect);
    while !matches!(next(), Event::Ended(_)) {}
    let _ = std::fs::remove_file(clip);
}
