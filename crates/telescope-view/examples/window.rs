//! The view on a made-up session, for trying it and for measuring.
//!
//! `cargo run -p telescope-view --example window -- [--size 1920x1080] [--window 1100x720]
//! [--mode match|fit|actual] [--shortcuts here|there|full] [--whole] [--still] [--log-input]`
//!
//! `--whole` changes every pixel of every frame (the worst case) instead of a moving band,
//! `--still` changes nothing by itself. `--planes` makes the picture of video planes, 4:4:4 in four
//! tiles, all of them new in every frame, as a Mac's is. `--log-input` prints what would be sent.

use cosmic::app::{Core, Settings};
use cosmic::iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use cosmic::iced::{Size, Subscription, Task, window};
use cosmic::{Element, widget};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telescope_session::{
    Command, Input, Layout, Plane, Planes, Pointer, Rect, Screen, Session, Tile,
};
use telescope_view::{Event, Mode, Shortcuts, View};

#[derive(Clone)]
struct Args {
    size: (u32, u32),
    window: (f32, f32),
    mode: Mode,
    shortcuts: Shortcuts,
    whole: bool,
    still: bool,
    log_input: bool,
    planes: bool,
}

fn args() -> Args {
    let mut args = Args {
        size: (1280, 800),
        window: (1100.0, 720.0),
        mode: Mode::Match,
        shortcuts: Shortcuts::default(),
        whole: false,
        still: false,
        log_input: false,
        planes: false,
    };
    let mut given = std::env::args().skip(1);
    let pair = |s: Option<String>| {
        let s = s.unwrap_or_default();
        let (a, b) = s.split_once('x').expect("WxH");
        (a.parse().expect("width"), b.parse().expect("height"))
    };
    while let Some(arg) = given.next() {
        match arg.as_str() {
            "--size" => args.size = pair(given.next()),
            "--window" => {
                let (w, h): (u32, u32) = pair(given.next());
                args.window = (w as f32, h as f32);
            }
            "--mode" => {
                args.mode = match given.next().as_deref() {
                    Some("fit") => Mode::Fit,
                    Some("actual") => Mode::Actual,
                    _ => Mode::Match,
                }
            }
            "--shortcuts" => {
                args.shortcuts = match given.next().as_deref() {
                    Some("there") => Shortcuts::There,
                    Some("here") => Shortcuts::Here,
                    _ => Shortcuts::ThereInFullScreen,
                }
            }
            "--whole" => args.whole = true,
            "--still" => args.still = true,
            "--log-input" => args.log_input = true,
            "--planes" => args.planes = true,
            other => panic!("unknown argument {other}"),
        }
    }
    args
}

fn now() -> String {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let s = t.as_secs() % 86_400;
    format!(
        "{:02}:{:02}:{:02}.{:03}Z",
        s / 3600,
        s / 60 % 60,
        s % 60,
        t.subsec_millis()
    )
}

/// Inputs that changed the picture: when they came and when the picture was written.
type Answered = Arc<Mutex<Vec<(Instant, Instant)>>>;

struct Maker {
    screen: Screen,
    events: UnboundedSender<FromSession>,
    size: (u32, u32),
    pointer: (u32, u32),
    keys: Vec<String>,
    frame: u32,
}

#[derive(Clone, Copy, Debug)]
enum FromSession {
    Picture,
}

/// A tile of made-up 4:4:4 video.
struct Video {
    width: u32,
    height: u32,
    planes: [Vec<u8>; 3],
}

impl Video {
    fn new(width: u32, height: u32, shift: u32) -> Self {
        let plane = |value: &dyn Fn(u32) -> u32| {
            (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|(x, y)| value(x + y + shift) as u8)
                .collect()
        };
        Video {
            width,
            height,
            planes: [
                plane(&|v| v % 256),
                plane(&|v| 64 + v % 128),
                plane(&|_| 128),
            ],
        }
    }
}

impl Planes for Video {
    fn layout(&self) -> Layout {
        Layout::Planar
    }

    fn plane(&self, i: usize) -> Option<Plane<'_>> {
        self.planes.get(i).map(|data| Plane {
            data,
            stride: self.width,
            width: self.width,
            height: self.height,
        })
    }
}

/// Digits, `+` and `-`, three by five.
const GLYPHS: [(char, [u8; 5]); 12] = [
    ('0', [7, 5, 5, 5, 7]),
    ('1', [2, 6, 2, 2, 7]),
    ('2', [7, 1, 7, 4, 7]),
    ('3', [7, 1, 7, 1, 7]),
    ('4', [5, 5, 7, 1, 1]),
    ('5', [7, 4, 7, 1, 7]),
    ('6', [7, 4, 7, 5, 7]),
    ('7', [7, 1, 1, 1, 1]),
    ('8', [7, 5, 7, 5, 7]),
    ('9', [7, 5, 7, 1, 7]),
    ('+', [0, 2, 7, 2, 0]),
    ('-', [0, 0, 7, 0, 0]),
];

/// The still part: a grid, one-pixel stripes and a one-pixel checkerboard.
fn background(x: u32, y: u32) -> [u8; 4] {
    let white = [255, 255, 255, 0];
    let black = [0, 0, 0, 0];
    let stripes = (40..240).contains(&x) && (40..140).contains(&y);
    let checks = (260..460).contains(&x) && (40..140).contains(&y);
    if stripes {
        if x.is_multiple_of(2) { white } else { black }
    } else if checks {
        if (x + y).is_multiple_of(2) {
            white
        } else {
            black
        }
    } else if x.is_multiple_of(64) || y.is_multiple_of(64) {
        [120, 130, 150, 0]
    } else {
        [32, 40, 56, 0]
    }
}

impl Maker {
    fn fill(&self, rgbx: &mut [u8], r: Rect, color: impl Fn(u32, u32) -> [u8; 4]) {
        for y in r.y..(r.y + r.height).min(self.size.1) {
            let row = (y * self.size.0) as usize * 4;
            for x in r.x..(r.x + r.width).min(self.size.0) {
                let at = row + x as usize * 4;
                rgbx[at..at + 4].copy_from_slice(&color(x, y));
            }
        }
    }

    fn box_at(&self, (x, y): (u32, u32)) -> Rect {
        let x = x.saturating_sub(12);
        let y = y.saturating_sub(12);
        Rect {
            x,
            y,
            width: 25.min(self.size.0 - x),
            height: 25.min(self.size.1 - y),
        }
    }

    fn text_area(&self) -> Rect {
        Rect {
            x: 40,
            y: 160,
            width: 600.min(self.size.0 - 40),
            height: 40,
        }
    }

    fn draw_box(&self, rgbx: &mut [u8]) {
        let (px, py) = self.pointer;
        self.fill(rgbx, self.box_at(self.pointer), |x, y| {
            if x == px || y == py {
                [255, 255, 255, 0]
            } else {
                [230, 120, 20, 0]
            }
        });
    }

    fn draw_keys(&self, rgbx: &mut [u8]) {
        let area = self.text_area();
        self.fill(rgbx, area, |_, _| [0, 0, 0, 0]);
        let mut x = area.x + 6;
        for c in self.keys.join(" ").chars() {
            if let Some((_, rows)) = GLYPHS.iter().find(|(g, _)| *g == c) {
                for (row, bits) in rows.iter().enumerate() {
                    for col in 0..3 {
                        if bits & (4 >> col) != 0 {
                            let dot = Rect {
                                x: x + col * 4,
                                y: area.y + 10 + row as u32 * 4,
                                width: 4,
                                height: 4,
                            };
                            self.fill(rgbx, dot, |_, _| [120, 255, 120, 0]);
                        }
                    }
                }
            }
            x += 16;
        }
    }

    /// Adds to the picture and tells the window, once until it has looked.
    fn publish(&self, draw: impl FnOnce(&mut Vec<u8>) -> Vec<Rect>) {
        let mut picture = self.screen.lock();
        let was_taken = picture.changed.is_empty();
        let changed = draw(&mut picture.rgbx);
        picture.changed.extend(changed);
        if picture.changed.len() > 64 {
            // Nobody is looking: one rectangle of everything is enough.
            picture.changed = vec![Rect {
                x: 0,
                y: 0,
                width: self.size.0,
                height: self.size.1,
            }];
        }
        drop(picture);
        if was_taken {
            let _ = self.events.unbounded_send(FromSession::Picture);
        }
    }

    fn input(&mut self, input: Input) -> bool {
        match input {
            Input::Move { x, y } => {
                let old = self.box_at(self.pointer);
                self.pointer = (x, y);
                self.publish(|rgbx| {
                    self.fill(rgbx, old, background);
                    self.draw_box(rgbx);
                    vec![old, self.box_at(self.pointer)]
                });
            }
            Input::Key { code, down, .. } => {
                self.keys
                    .push(format!("{code}{}", if down { '+' } else { '-' }));
                if self.keys.len() > 6 {
                    self.keys.remove(0);
                }
                self.publish(|rgbx| {
                    self.draw_keys(rgbx);
                    vec![self.text_area()]
                });
            }
            _ => return false,
        }
        true
    }

    fn step(&mut self, whole: bool) {
        self.frame += 1;
        let shift = self.frame * 4;
        let band = Rect {
            x: 0,
            y: self.size.1 * 2 / 3,
            width: self.size.0,
            height: self.size.1 / 6,
        };
        // The colors repeat every 256 pixels, so each row is a piece of one long ramp. Making
        // frames must not be what is measured.
        let ramp: Vec<u8> = (0..self.size.0 + 256)
            .flat_map(|x| {
                let v = (x % 256) as u8;
                [v, v / 2, 255 - v, 0]
            })
            .collect();
        let rows = if whole {
            Rect {
                x: 0,
                y: 0,
                width: self.size.0,
                height: self.size.1,
            }
        } else {
            band
        };
        let width = self.size.0 as usize * 4;
        self.publish(|rgbx| {
            for y in rows.y..rows.y + rows.height {
                let from = ((y + shift) % 256) as usize * 4;
                let at = y as usize * width;
                rgbx[at..at + width].copy_from_slice(&ramp[from..from + width]);
            }
            vec![rows]
        });
    }

    fn run(
        mut self,
        commands: Receiver<Command>,
        args: Args,
        answered: Answered,
        cpu: Arc<AtomicU64>,
    ) {
        let tick = Duration::from_nanos(1_000_000_000 / 60);
        let mut next = Instant::now() + tick;
        // Made once, so that making them is not measured.
        let video: Vec<Vec<Arc<Video>>> = (0..2)
            .map(|n| {
                (0..4)
                    .map(|_| Arc::new(Video::new(self.size.0, self.size.1 / 4, n * 40)))
                    .collect()
            })
            .collect();
        loop {
            match commands.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(Command::Input(input)) => {
                    let came = Instant::now();
                    if args.log_input {
                        println!("{} send {input:?}", now());
                    }
                    if self.input(input)
                        && let Ok(mut answered) = answered.lock()
                    {
                        answered.push((came, Instant::now()));
                    }
                }
                Ok(Command::Disconnect) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    next += tick;
                    if next < Instant::now() {
                        next = Instant::now() + tick;
                    }
                    if args.planes {
                        self.frame += 1;
                        let tiles = video[self.frame as usize % 2].iter().enumerate();
                        let told = self.screen.put_tiles(
                            self.size.0,
                            self.size.1,
                            tiles.map(|(n, planes)| {
                                let tile = Tile {
                                    y: self.size.1 / 4 * n as u32,
                                    planes: planes.clone(),
                                };
                                (n, tile)
                            }),
                        );
                        if told {
                            let _ = self.events.unbounded_send(FromSession::Picture);
                        }
                    } else if !args.still {
                        self.step(args.whole);
                    }
                    cpu.store(ticks("/proc/thread-self/stat"), Ordering::Relaxed);
                }
            }
        }
    }
}

/// Processor time used, in hundredths of a second.
fn ticks(path: &str) -> u64 {
    let stat = std::fs::read_to_string(path).unwrap_or_default();
    let after = stat.rsplit_once(") ").map_or("", |(_, rest)| rest);
    after
        .split(' ')
        .skip(11)
        .take(2)
        .filter_map(|v| v.parse::<u64>().ok())
        .sum()
}

/// A pointer unlike the desktop's: a green ring with a dot where it points.
fn made_up_pointer() -> Pointer {
    let size = 25u32;
    let rgba = (0..size * size)
        .flat_map(|i| {
            let (x, y) = ((i % size) as i32 - 12, (i / size) as i32 - 12);
            let r = x * x + y * y;
            if (81..=144).contains(&r) || r <= 2 {
                [40, 220, 90, 255]
            } else {
                [0, 0, 0, 0]
            }
        })
        .collect();
    Pointer::Image {
        width: size,
        height: size,
        hot_x: 12,
        hot_y: 12,
        rgba,
    }
}

#[derive(Clone, Debug)]
enum Message {
    View(Event),
    Session(FromSession),
    Mode,
    Shortcuts,
    Measure,
}

struct App {
    core: Core,
    view: View,
    _session: Session,
    answered: Answered,
    maker_cpu: Arc<AtomicU64>,
    last: (Instant, u64, u64),
    full_screen: bool,
    attached: bool,
}

impl cosmic::Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Args;
    type Message = Message;
    const APP_ID: &'static str = "dev.kuiperbelt.Telescope.ViewExample";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, args: Args) -> (Self, cosmic::app::Task<Message>) {
        // The picture goes to the window's edges.
        core.window.content_container = false;
        let (commands, receiver) = channel();
        let (events, from_session) = unbounded();
        let screen = Screen::default();
        let maker = Maker {
            screen: screen.clone(),
            events,
            size: args.size,
            pointer: (args.size.0 / 2, args.size.1 / 2),
            keys: Vec::new(),
            frame: 0,
        };
        {
            let mut picture = screen.lock();
            (picture.width, picture.height) = args.size;
            picture.rgbx = vec![0; args.size.0 as usize * args.size.1 as usize * 4];
        }
        maker.publish(|rgbx| {
            let all = Rect {
                x: 0,
                y: 0,
                width: args.size.0,
                height: args.size.1,
            };
            maker.fill(rgbx, all, background);
            maker.draw_box(rgbx);
            maker.draw_keys(rgbx);
            vec![all]
        });
        let answered = Answered::default();
        let maker_cpu = Arc::new(AtomicU64::new(0));
        let session = Session {
            commands,
            screen,
            stats: Default::default(),
            cut: Default::default(),
        };
        let view = View::new(&session);
        view.set_mode(args.mode);
        view.set_shortcuts(args.shortcuts);
        view.set_pointer(made_up_pointer());
        std::thread::spawn({
            let (answered, cpu) = (answered.clone(), maker_cpu.clone());
            move || maker.run(receiver, args, answered, cpu)
        });
        let app = App {
            core,
            view,
            _session: session,
            answered,
            maker_cpu,
            last: (Instant::now(), ticks("/proc/self/stat"), 0),
            full_screen: false,
            attached: false,
        };
        let listen = Task::run(from_session, |e| cosmic::Action::App(Message::Session(e)));
        (app, listen)
    }

    fn header_start(&self) -> Vec<Element<'_, Message>> {
        let mode = match self.view.mode() {
            Mode::Match => "Match",
            Mode::Fit => "Fit",
            Mode::Actual => "Actual size",
        };
        let shortcuts = match self.view.shortcuts() {
            Shortcuts::Here => "Shortcuts: here",
            Shortcuts::There => "Shortcuts: there",
            Shortcuts::ThereInFullScreen => "Shortcuts: full screen",
        };
        vec![
            widget::button::standard(mode)
                .on_press(Message::Mode)
                .into(),
            widget::button::standard(shortcuts)
                .on_press(Message::Shortcuts)
                .into(),
        ]
    }

    fn view(&self) -> Element<'_, Message> {
        self.view.view().map(Message::View)
    }

    fn subscription(&self) -> Subscription<Message> {
        cosmic::iced::time::every(Duration::from_secs(5)).map(|_| Message::Measure)
    }

    fn update(&mut self, message: Message) -> cosmic::app::Task<Message> {
        match message {
            Message::Session(FromSession::Picture) => self.view.picture_changed(),
            Message::View(event) => {
                if !matches!(event, Event::Attached) || std::env::var_os("VIEW_LOG").is_some() {
                    println!("{} event {event:?}", now());
                }
                self.view.update(&event);
                // The first report of the room says that the window is there.
                if !self.attached
                    && matches!(event, Event::Room(_))
                    && let Some(id) = self.core.main_window_id()
                {
                    self.attached = true;
                    return self
                        .view
                        .attach(id)
                        .map(|e| cosmic::Action::App(Message::View(e)));
                }
                if event == Event::FullScreen
                    && let Some(id) = self.core.main_window_id()
                {
                    self.full_screen = !self.full_screen;
                    self.core.window.show_headerbar = !self.full_screen;
                    self.view.set_full_screen(self.full_screen);
                    let mode = if self.full_screen {
                        window::Mode::Fullscreen
                    } else {
                        window::Mode::Windowed
                    };
                    return window::set_mode(id, mode);
                }
            }
            Message::Mode => self.view.set_mode(match self.view.mode() {
                Mode::Match => Mode::Fit,
                Mode::Fit => Mode::Actual,
                Mode::Actual => Mode::Match,
            }),
            Message::Shortcuts => self.view.set_shortcuts(match self.view.shortcuts() {
                Shortcuts::Here => Shortcuts::There,
                Shortcuts::There => Shortcuts::ThereInFullScreen,
                Shortcuts::ThereInFullScreen => Shortcuts::Here,
            }),
            Message::Measure => self.measure(),
        }
        Task::none()
    }
}

impl App {
    fn measure(&mut self) {
        let numbers = self.view.numbers();
        let seconds = self.last.0.elapsed().as_secs_f64();
        let (cpu, maker) = (
            ticks("/proc/self/stat"),
            self.maker_cpu.load(Ordering::Relaxed),
        );
        let percent = |now: u64, then: u64| (now - then) as f64 / seconds;
        let mut latencies: Vec<f64> = self
            .answered
            .lock()
            .map(|mut a| std::mem::take(&mut *a))
            .unwrap_or_default()
            .iter()
            .filter_map(|&(came, written)| {
                let shown = numbers.at.iter().find(|&&at| at >= written)?;
                Some(shown.duration_since(came).as_secs_f64() * 1000.0)
            })
            .collect();
        latencies.sort_by(f64::total_cmp);
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        println!(
            "{} fps {:.1} gap {:.1} ms | upload mean {:.2} worst {:.2} ms, {:.0} MB/s | \
             input to upload n {} median {:.1} max {:.1} ms | cpu {:.0} % (made-up session {:.0} %) | \
             captured {} scale {}",
            now(),
            numbers.uploads as f64 / seconds,
            ms(numbers.longest_gap),
            ms(numbers.upload_total) / f64::from(numbers.uploads.max(1)),
            ms(numbers.upload_worst),
            numbers.bytes as f64 / seconds / 1e6,
            latencies.len(),
            latencies.get(latencies.len() / 2).copied().unwrap_or(0.0),
            latencies.last().copied().unwrap_or(0.0),
            percent(cpu, self.last.1),
            percent(maker, self.last.2),
            self.view.captured(),
            self.view.scale(),
        );
        self.last = (Instant::now(), cpu, maker);
    }
}

fn main() -> cosmic::iced::Result {
    let args = args();
    let settings = Settings::default().size(Size::new(args.window.0, args.window.1));
    cosmic::app::run::<App>(settings, args)
}
