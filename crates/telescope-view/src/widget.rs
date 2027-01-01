//! The element: drawing through a shader widget, and what the pointer and keys do over it.

use crate::geometry::{self, Area, Mode};
use crate::input::{self, KeyAction};
use crate::keysym;
use crate::wayland::Shape;
use crate::{Event, Shared, State, draw};
use cosmic::iced::keyboard;
use cosmic::iced::mouse::{self, Cursor};
use cosmic::iced::widget::shader::{self, Action};
use cosmic::iced::widget::{responsive, scrollable, stack};
use cosmic::iced::{ContentFit, Length, Point, Rectangle, Vector, window};
use cosmic::{Element, widget};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use telescope_session::{Button, Desktop, Input, Pointer};

pub(crate) fn view(shared: &Arc<Shared>) -> Element<'_, Event> {
    let (mode, software) = {
        let state = shared.state();
        (state.mode, state.software.clone())
    };
    let program = |width: Length, height: Length| {
        cosmic::iced::widget::shader(Program(shared.clone()))
            .width(width)
            .height(height)
    };
    let content: Element<'_, Event> = if let Some(image) = software {
        let mut layers = vec![];
        if let Some(handle) = image {
            layers.push(
                widget::image(handle)
                    .content_fit(ContentFit::Contain)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
            );
        }
        layers.push(program(Length::Fill, Length::Fill).into());
        stack(layers).into()
    } else if mode == Mode::Actual {
        responsive(move |room| {
            let (width, height) = {
                let screen = shared.screen.lock();
                (screen.width, screen.height)
            };
            let scale = shared.drawn().scale.max(1.0);
            let both = scrollable::Direction::Both {
                vertical: scrollable::Scrollbar::new(),
                horizontal: scrollable::Scrollbar::new(),
            };
            scrollable(program(
                Length::Fixed((width as f32 / scale).max(room.width)),
                Length::Fixed((height as f32 / scale).max(room.height)),
            ))
            .direction(both)
            .into()
        })
        .into()
    } else {
        program(Length::Fill, Length::Fill).into()
    };
    widget::container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::theme::Container::custom(|theme| {
            widget::container::Style {
                background: Some(
                    cosmic::iced::Color::from(theme.cosmic().palette.neutral_0).into(),
                ),
                ..Default::default()
            }
        }))
        .into()
}

struct Program(Arc<Shared>);

#[derive(Default)]
struct Track {
    /// From window positions to the widget's own, which differ inside a scrollable.
    offset: Vector,
    /// The pointer's last movement while over the window. A pointer that has only just
    /// arrived has none, and `cursor` says where it is.
    at: Option<Point>,
}

fn area(r: Rectangle) -> Area {
    Area {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

/// The picture's place, its pixel size and the display scale, as drawn now.
struct Placed {
    picture: Area,
    remote: (u32, u32),
    scale: f32,
}

impl Placed {
    fn new(shared: &Shared, state: &State, bounds: Rectangle) -> Self {
        let remote = {
            let screen = shared.screen.lock();
            (screen.width, screen.height)
        };
        // The slower way has no exact pixels to keep: it always fits, at any scale.
        let (mode, scale) = match state.software {
            Some(_) => (Mode::Fit, 1.0),
            None => (state.mode, shared.drawn().scale.max(1.0)),
        };
        Placed {
            picture: geometry::place(mode, area(bounds), scale, remote),
            remote,
            scale,
        }
    }

    fn holds(&self, point: Point) -> bool {
        geometry::on_picture(self.picture, self.scale, (point.x, point.y))
    }

    fn input_at(&self, point: Point) -> Input {
        let (x, y) =
            geometry::remote_pixel(self.picture, self.scale, self.remote, (point.x, point.y));
        Input::Move { x, y }
    }
}

/// Gives the pointer the other computer's shape while it is over the picture.
pub(crate) fn show_pointer(shared: &Shared, state: &mut State) {
    if !state.over {
        return;
    }
    let (factor, scale) = {
        let scale = shared.drawn().scale.max(1.0);
        let screen = shared.screen.lock();
        // How many screen pixels one remote pixel covers; only Fit changes it.
        let factor = match state.mode {
            Mode::Fit => state.room.map_or(1.0, |room| {
                (room.width as f32 / screen.width.max(1) as f32)
                    .min(room.height as f32 / screen.height.max(1) as f32)
            }),
            Mode::Match | Mode::Actual => 1.0,
        };
        (factor, scale)
    };
    let Some(link) = &mut state.link else {
        return;
    };
    match &state.pointer {
        Pointer::Normal => link.show_default(),
        Pointer::Hidden => link.show(None, factor, scale),
        Pointer::Image {
            width,
            height,
            hot_x,
            hot_y,
            rgba,
        } => link.show(
            Some(Shape {
                width: *width,
                height: *height,
                hot_x: *hot_x,
                hot_y: *hot_y,
                rgba,
                revision: state.pointer_revision,
            }),
            factor,
            scale,
        ),
    }
}

fn button(button: mouse::Button) -> Option<Button> {
    Some(match button {
        mouse::Button::Left => Button::Left,
        mouse::Button::Right => Button::Right,
        mouse::Button::Middle => Button::Middle,
        mouse::Button::Back => Button::Back,
        mouse::Button::Forward => Button::Forward,
        mouse::Button::Other(_) => return None,
    })
}

impl shader::Program<Event> for Program {
    type State = Track;
    type Primitive = draw::Frame;

    fn update(
        &self,
        track: &mut Track,
        event: &cosmic::iced::Event,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<Action<Event>> {
        use cosmic::iced::Event as E;
        let shared = &*self.0;
        let mut state = shared.state();
        let over = cursor.position_over(bounds).is_some();
        match event {
            E::Keyboard(
                key @ (keyboard::Event::KeyPressed { .. } | keyboard::Event::KeyReleased { .. }),
            ) => {
                let (symbol, physical, down, repeat, modifiers) = match key {
                    keyboard::Event::KeyPressed {
                        modified_key,
                        physical_key,
                        repeat,
                        modifiers,
                        ..
                    } => (modified_key, *physical_key, true, *repeat, *modifiers),
                    keyboard::Event::KeyReleased {
                        modified_key,
                        physical_key,
                        modifiers,
                        ..
                    } => (modified_key, *physical_key, false, false, *modifiers),
                    _ => return None,
                };
                let code = input::linux_code(physical)?;
                let typing = state.typing;
                let there = state.shortcuts.go_there(state.full_screen);
                let keysym = keysym::of(code, symbol);
                match state
                    .held
                    .key((code, keysym), down, repeat, modifiers, typing, there)
                {
                    KeyAction::Send(inputs) => {
                        shared.send(inputs);
                        typing.then(Action::capture)
                    }
                    KeyAction::Release(inputs) => {
                        shared.send(inputs);
                        Some(Action::publish(Event::Released).and_capture())
                    }
                    KeyAction::FullScreen(inputs) => {
                        shared.send(inputs);
                        Some(Action::publish(Event::FullScreen).and_capture())
                    }
                }
            }
            E::Mouse(mouse::Event::CursorMoved { position }) => {
                // Events that arrive together share one `cursor`, the last of them, so each
                // one's own position counts. Inside a scrollable the two differ by the scroll.
                if state.mode != Mode::Actual {
                    track.offset = Vector::ZERO;
                } else if let Some(local) = cursor.position() {
                    track.offset = local - *position;
                }
                let point = *position + track.offset;
                track.at = Some(point);
                let placed = Placed::new(shared, &state, bounds);
                // Not under a menu or dialog, and not beside the widget.
                let inside = !matches!(cursor, Cursor::Unavailable)
                    && bounds.contains(point)
                    && placed.holds(point);
                if inside || state.held.dragging() {
                    shared.send([placed.input_at(point)]);
                }
                let was = std::mem::replace(&mut state.over, inside);
                if inside {
                    show_pointer(shared, &mut state);
                } else if was && let Some(link) = &mut state.link {
                    link.show_default();
                }
                None
            }
            E::Mouse(mouse::Event::CursorLeft) => {
                track.at = None;
                state.over = false;
                None
            }
            E::Mouse(mouse::Event::ButtonPressed(pressed)) => {
                if !over {
                    let release = state.held.release_all();
                    shared.send(release);
                    return std::mem::replace(&mut state.typing, false)
                        .then(|| Action::publish(Event::Typing(false)));
                }
                let point = track.at.or_else(|| cursor.position())?;
                let placed = Placed::new(shared, &state, bounds);
                let had = std::mem::replace(&mut state.typing, true);
                if !had {
                    shared.send_locks(&mut state);
                }
                if placed.holds(point)
                    && let Some(input) = button(*pressed).and_then(|b| state.held.button(b, true))
                {
                    shared.send(state.held.held_back());
                    shared.send([placed.input_at(point), input]);
                }
                Some(if had {
                    Action::capture()
                } else {
                    Action::publish(Event::Typing(true)).and_capture()
                })
            }
            E::Mouse(mouse::Event::ButtonReleased(released)) => {
                let input = button(*released).and_then(|b| state.held.button(b, false))?;
                // Where it was let go, which for a drag may be beside the picture.
                if let Some(point) = track.at.or_else(|| cursor.position()) {
                    let placed = Placed::new(shared, &state, bounds);
                    shared.send([placed.input_at(point)]);
                }
                shared.send([input]);
                Some(Action::capture())
            }
            E::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let point = track.at.or_else(|| cursor.position())?;
                let placed = Placed::new(shared, &state, bounds);
                if !over || !placed.holds(point) {
                    return None;
                }
                let (x, y) = input::notches(*delta, placed.scale);
                let smooth = matches!(delta, mouse::ScrollDelta::Pixels { .. });
                shared.send(state.held.held_back());
                shared.send([placed.input_at(point), Input::Wheel { x, y, smooth }]);
                Some(Action::capture())
            }
            E::Window(window::Event::Unfocused) => {
                state.over = false;
                let release = state.held.release_all();
                shared.send(release);
                None
            }
            E::Window(window::Event::RedrawRequested(_)) => {
                if state.software.is_none() && shared.drawn().scale == 0.0 {
                    // Drawn twice and the graphics pipeline never ran: there is none.
                    return Some(if shared.draws.load(Ordering::Relaxed) > 1 {
                        Action::publish(Event::Software)
                    } else {
                        Action::request_redraw()
                    });
                }
                let scale = shared.drawn().scale;
                if state.mode == Mode::Actual || scale == 0.0 {
                    return None;
                }
                let pixels = |v: f32| (v * scale).round() as u32;
                let room = Desktop {
                    width: pixels(bounds.width),
                    height: pixels(bounds.height),
                    scale_percent: ((scale * 100.0).round() as u32).clamp(100, 500),
                };
                (state.room.replace(room) != Some(room)).then(|| Action::publish(Event::Room(room)))
            }
            _ => None,
        }
    }

    fn draw(&self, _track: &Track, _cursor: Cursor, _bounds: Rectangle) -> draw::Frame {
        self.0.draws.fetch_add(1, Ordering::Relaxed);
        draw::Frame {
            token: self.0.token.clone(),
            screen: self.0.screen.clone(),
            mode: self.0.state().mode,
            drawn: self.0.drawn.clone(),
        }
    }
}
