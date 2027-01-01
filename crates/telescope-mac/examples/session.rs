//! A whole session against the stand-in Mac on this computer: sign-in, picture, and what was
//! measured. It talks to 127.0.0.2 and nothing else.
//!
//! ```text
//! cargo build -p telescope-hevc -p telescope-mac --examples
//! unshare -rn sh -c 'ip link set lo up && target/debug/examples/session'
//! ```
//!
//! With `--input`, it also types, moves the pointer, copies text and resizes, and lists what the
//! stand-in heard.
//!
//! With `--serve`, only the stand-in runs, for the app or anything else to connect to, until it is
//! stopped.
//!
//! Options: `--size 2560x1440`, `--seconds 10`, `--picture FILE.ppm` to save the last picture.

#[path = "../tests/standin/mod.rs"]
mod standin;

use std::io::Write;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use telescope_session::{Ask, Button, Command, Copied, Desktop, Event, Input, Login};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let mut size = (1920, 1080);
    let mut seconds = 8;
    let mut picture = None;
    let mut input = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--serve" {
            let _standin = standin::start(standin::Options::default())?;
            loop {
                std::thread::park();
            }
        }
        if arg == "--input" {
            input = true;
            continue;
        }
        let value = args.next().unwrap_or_default();
        match arg.as_str() {
            "--size" => {
                let (w, h) = value.split_once('x').unwrap_or(("1920", "1080"));
                size = (w.parse()?, h.parse()?);
            }
            "--seconds" => seconds = value.parse()?,
            "--picture" => picture = Some(value),
            _ => anyhow::bail!("unknown option {arg}"),
        }
    }

    // Encoded first, so that the time of it is not part of the session.
    let clip = std::env::temp_dir().join(format!("telescope-standin-{}.hevc", std::process::id()));
    std::fs::write(&clip, standin::encode(standin::canvas(size), "testsrc2")?)?;
    let (heard_there, there) = mpsc::channel();
    let _standin = standin::start(standin::Options {
        clip: Some(clip.clone()),
        heard: Some(heard_there),
    })?;

    let (events, heard) = mpsc::channel();
    let began = Instant::now();
    let session = telescope_mac::start(
        telescope_mac::Target {
            host: standin::ADDRESS.to_string(),
            port: standin::PORT,
            sound: true,
        },
        Login {
            user: standin::USER.into(),
            password: standin::PASSWORD.into(),
            domain: None,
        },
        Desktop {
            width: size.0,
            height: size.1,
            scale_percent: 100,
        },
        Box::new(move |event| {
            let _ = events.send(event);
        }),
    );

    let mut connected = None;
    let mut until = began + Duration::from_secs(30);
    let mut ended = None;
    let mut frames_before = 0;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match heard.recv_timeout(left.min(Duration::from_millis(100))) {
            Ok(Event::Connected) => {
                println!("connected after {:.2} s", began.elapsed().as_secs_f64());
                connected = Some(Instant::now());
                until = Instant::now() + Duration::from_secs(seconds);
            }
            Ok(Event::Ask(Ask::Login { .. })) => anyhow::bail!("asked for a login"),
            Ok(Event::Ended(end)) => {
                ended = Some(end);
                break;
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        session.screen.lock().changed.clear();
        if connected.is_none() {
            frames_before = session.stats.lock().map_or(0, |s| s.frames);
        }
    }

    if input && connected.is_some() {
        for command in [
            Command::Input(Input::Move { x: 100, y: 50 }),
            Command::Input(Input::Button {
                button: Button::Left,
                down: true,
            }),
            Command::Input(Input::Wheel {
                x: 0.0,
                y: 1.0,
                smooth: false,
            }),
            Command::Input(Input::Key {
                code: 125,
                keysym: 0xffeb,
                down: true,
            }),
            Command::Input(Input::ReleaseAll),
            // Long enough to take two records.
            Command::Copied(Copied::Text((0..60_000).map(|i| format!("{i} ")).collect())),
            Command::Resize(Desktop {
                width: 1280,
                height: 800,
                scale_percent: 100,
            }),
        ] {
            let _ = session.commands.send(command);
        }
        std::thread::sleep(Duration::from_secs(2));
        let mut kinds = std::collections::BTreeMap::<u8, (usize, usize)>::new();
        while let Ok(message) = there.try_recv() {
            let kind = kinds
                .entry(message.first().copied().unwrap_or(0))
                .or_default();
            kind.0 += 1;
            kind.1 += message.len();
        }
        for (kind, (count, bytes)) in kinds {
            println!("heard there: type {kind:#04x}, {count} times, {bytes} bytes");
        }
    }

    {
        let screen = session.screen.lock();
        let stats = session.stats.lock().map(|s| s.clone()).unwrap_or_default();
        println!(
            "picture {}x{} in {} tiles",
            screen.width,
            screen.height,
            screen.tiles.len()
        );
        if let Some(at) = connected {
            let took = at.elapsed().as_secs_f64();
            println!(
                "{:.0} tiles a second, {:.2} MB/s, {}",
                (stats.frames - frames_before) as f64 / took,
                stats.bytes as f64 / took / 1e6,
                stats.codec
            );
        }
        if let Some(path) = picture.filter(|_| screen.has_pixels()) {
            let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
            write!(file, "P6\n{} {}\n255\n", screen.width, screen.height)?;
            for y in 0..screen.height {
                for x in 0..screen.width {
                    file.write_all(&screen.rgb(x, y))?;
                }
            }
        }
    }

    let _ = session.commands.send(Command::Disconnect);
    while ended.is_none() {
        match heard.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::Ended(end)) => ended = Some(end),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    println!("ended: {ended:?}");
    let _ = std::fs::remove_file(clip);
    anyhow::ensure!(connected.is_some(), "no picture");
    Ok(())
}
