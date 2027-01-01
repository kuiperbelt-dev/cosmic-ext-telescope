//! A session from the terminal, without the window.
//!
//! `cargo run -p telescope-vnc --example session -- HOST [--user NAME] [--port N] [--size 1920x1080]
//! [--seconds N] [--png FILE] [--latency X,Y] [--trust FINGERPRINT] [--unencrypted]
//! [--copy TEXT]`
//!
//! A password is asked for, hidden, when the server wants one. Lines `X Y` typed while it runs move
//! the pointer. `--latency X,Y` moves the pointer around that place and times how long until the
//! picture 40 pixels below it changes.

use std::io::{BufRead as _, IsTerminal as _};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use telescope_session::{Ask, Command, Copied, Desktop, End, Event, Input, Login, Screen};
use telescope_vnc::Target;

fn line() -> String {
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim_end_matches(['\r', '\n']).to_owned()
}

fn write_png(screen: &Screen, path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let picture = screen.lock();
    let mut rgba = picture.rgbx.clone();
    rgba.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut png = png::Encoder::new(file, picture.width, picture.height);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(&rgba)?;
    Ok(())
}

fn pixel(screen: &Screen, x: u32, y: u32) -> Option<[u8; 3]> {
    let picture = screen.lock();
    if x >= picture.width || y >= picture.height {
        return None;
    }
    let at = (y * picture.width + x) as usize * 4;
    picture.rgbx.get(at..at + 3)?.try_into().ok()
}

/// The channel that changed most, which a change of color moves far even through a video codec.
fn differs(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 100)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let mut args = std::env::args().skip(1);
    let usage = "session HOST [options]";
    let host = args.next().ok_or(usage)?;
    let (mut port, mut png_to, mut probe) = (5900, None, None);
    let (mut width, mut height, mut seconds) = (1920, 1080, 30);
    let (mut user, mut fingerprint, mut unencrypted, mut copy) = (String::new(), None, false, None);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(usage);
        match arg.as_str() {
            "--port" => port = value()?.parse()?,
            "--user" => user = value()?,
            "--seconds" => seconds = value()?.parse()?,
            "--png" => png_to = Some(value()?),
            "--trust" => fingerprint = Some(value()?),
            "--unencrypted" => unencrypted = true,
            "--copy" => copy = Some(value()?),
            "--size" => {
                let text = value()?;
                let (w, h) = text.split_once('x').ok_or(usage)?;
                (width, height) = (w.parse()?, h.parse()?);
            }
            "--latency" => {
                let text = value()?;
                let (x, y) = text.split_once(',').ok_or(usage)?;
                probe = Some((x.parse::<u32>()?, y.parse::<u32>()?));
            }
            _ => return Err(usage.into()),
        }
    }
    let terminal = std::io::stdin().is_terminal();

    let (to_main, events) = mpsc::channel();
    let session = telescope_vnc::start(
        Target {
            host,
            port,
            fingerprint,
            unencrypted_ok: unencrypted,
            unverified_ok: false,
            password_worked: false,
        },
        Login {
            user: user.clone(),
            domain: None,
            password: String::new(),
        },
        Desktop {
            width,
            height,
            scale_percent: 100,
        },
        Box::new(move |event| drop(to_main.send(event))),
    );

    let started = Instant::now();
    let mut until = None;
    let mut samples: Vec<f64> = Vec::new();
    // The probe's last move and the color there before it.
    let mut pending: Option<(Instant, [u8; 3])> = None;
    let (mut next_move, mut moves) = (Instant::now() + Duration::from_secs(3), 0u32);
    let mut pictures = 0u64;
    let end = loop {
        match events.recv_timeout(Duration::from_millis(1)) {
            Ok(Event::Ask(Ask::Trust {
                fingerprint,
                answer,
            })) => {
                eprintln!("Certificate {fingerprint}\nTrust it? [y/N]");
                let _ = answer.send(line() == "y");
            }
            Ok(Event::Ask(Ask::NotEncrypted { answer })) => {
                eprintln!("Not encrypted. Go on? [y/N]");
                let _ = answer.send(line() == "y");
            }
            Ok(Event::Ask(Ask::NotVerified { answer })) => {
                eprintln!("Encrypted, but the computer is not verified. Go on? [y/N]");
                let _ = answer.send(line() == "y");
            }
            Ok(Event::Ask(Ask::Login { name, answer })) => {
                let mut name_typed = user.clone();
                if name && name_typed.is_empty() {
                    eprintln!("Name:");
                    name_typed = line();
                }
                let password = if terminal {
                    rpassword::prompt_password("Password: ")?
                } else {
                    line()
                };
                let _ = answer.send(Login {
                    user: name_typed,
                    domain: None,
                    password,
                });
            }
            Ok(Event::Named(_)) => {}
            Ok(Event::Connected) => {
                eprintln!("Connected after {} ms", started.elapsed().as_millis());
                until = Some(Instant::now() + Duration::from_secs(seconds));
                if let Some(text) = copy.take() {
                    // After the server has had time to say what clipboard it has.
                    let commands = session.commands.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(2));
                        let _ = commands.send(Command::Copied(Copied::Text(text)));
                    });
                }
                if terminal {
                    let commands = session.commands.clone();
                    std::thread::spawn(move || {
                        loop {
                            let text = line();
                            let mut at = text.split_whitespace().map(str::parse);
                            if let (Some(Ok(x)), Some(Ok(y))) = (at.next(), at.next()) {
                                let _ = commands.send(Command::Input(Input::Move { x, y }));
                            }
                        }
                    });
                }
            }
            Ok(Event::Picture) => {
                pictures += 1;
                let changed = std::mem::take(&mut session.screen.lock().changed);
                drop(changed);
                if let (Some((x, y)), Some((sent, before))) = (probe, pending)
                    && pixel(&session.screen, x, y + 40).is_some_and(|now| differs(now, before))
                {
                    samples.push(sent.elapsed().as_secs_f64() * 1000.0);
                    pending = None;
                    next_move = Instant::now() + Duration::from_millis(150);
                }
            }
            Ok(Event::Pointer(_)) => {}
            Ok(Event::Copied(Copied::Text(text))) => eprintln!("Copied there: {text:?}"),
            Ok(Event::Copied(Copied::Picture(_))) => {}
            Ok(Event::Ended(end)) => break end,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break End::Lost,
        }
        if until.is_some_and(|at| Instant::now() > at) {
            session.commands.send(Command::Disconnect)?;
            until = None;
        }
        // A move that nothing answered in two seconds is given up.
        if pending.is_some_and(|(sent, _)| sent.elapsed() > Duration::from_secs(2)) {
            pending = None;
        }
        if let Some((x, y)) = probe
            && until.is_some()
            && pending.is_none()
            && Instant::now() > next_move
        {
            moves += 1;
            if let Some(before) = pixel(&session.screen, x, y + 40) {
                pending = Some((Instant::now(), before));
                let input = Input::Move {
                    x: x + moves % 2 * 20,
                    y,
                };
                session.commands.send(Command::Input(input))?;
            } else {
                next_move = Instant::now() + Duration::from_secs(1);
            }
        }
    };

    let stats = session
        .stats
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let ran = started.elapsed().as_secs_f64();
    println!("ended: {end:?}");
    println!(
        "{} frames ({:.1} a second), {pictures} pictures taken, {:.2} MB, {}",
        stats.frames,
        stats.frames as f64 / ran,
        stats.bytes as f64 / 1e6,
        stats.codec
    );
    if probe.is_some() {
        samples.sort_by(f64::total_cmp);
        let at = |p: usize| samples.get(samples.len() * p / 100).copied().unwrap_or(0.0);
        println!(
            "input to picture: {:.0} ms median, {:.0} ms 95th percentile, {} samples",
            at(50),
            at(95),
            samples.len()
        );
    }
    if let Some(path) = png_to {
        write_png(&session.screen, &path)?;
    }
    Ok(())
}
