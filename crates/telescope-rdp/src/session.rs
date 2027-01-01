//! The session once signed in: what the server sends becomes the picture and events, and what the window
//! asks for is sent.

use std::io::{self, Write as _};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_blocking::Framed;
use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::connection_activation::{
    ConnectionActivationFactory, ConnectionActivationState,
};
use ironrdp_connector::{ClientConnector, Sequence as _};
use ironrdp_core::WriteBuf;
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_displaycontrol::pdu::MonitorLayoutEntry;
use ironrdp_dvc::DrdynvcClient;
use ironrdp_egfx::client::{GraphicsPipelineClient, GraphicsPipelineHandler, SurfaceCommand};
use ironrdp_egfx::pdu::CapabilitySet;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::rdp::server_error_info::ErrorInfo;
use ironrdp_rdpdr::{NoopRdpdrBackend, Rdpdr};
use ironrdp_rdpsnd::client::Rdpsnd;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use telescope_session::{Command, Desktop, End, Event, Login, Pointer};

use crate::clipboard::Clipboard;
use crate::link::{Inbox, Link, Wake, lock};
use crate::sound::Sound;
use crate::{Shared, Target, connect, h264, keys, picture};

/// A new size is asked for once it stopped changing for this long.
const SETTLE: Duration = Duration::from_millis(250);
const REACTIVATE: Duration = Duration::from_secs(10);

/// Counts for [`telescope_session::Stats`] what the graphics pipeline receives.
#[derive(Default)]
struct Seen {
    frames: u64,
    codec: &'static str,
}

struct Graphics(Arc<Mutex<Seen>>);

impl GraphicsPipelineHandler for Graphics {
    fn capabilities(&self) -> Vec<CapabilitySet> {
        h264::capabilities(h264::available())
    }

    fn on_surface_command(&mut self, command: &SurfaceCommand) {
        let name = format!("{:?}", command.codec);
        let name = [
            ("Avc", "H.264"),
            ("Progressive", "RemoteFX Progressive"),
            ("RemoteFx", "RemoteFX"),
            ("ClearCodec", "ClearCodec"),
            ("Planar", "Planar"),
        ]
        .into_iter()
        .find(|(part, _)| name.contains(part))
        .map(|(_, name)| name);
        let mut seen = lock(&self.0);
        // H.264 carries the moving parts; the others fill in beside it.
        if let Some(name) = name.filter(|_| seen.codec != "H.264") {
            seen.codec = name;
        }
    }

    fn on_frame_complete(&mut self, _frame: u32) {
        lock(&self.0).frames += 1;
    }
}

fn attach(
    connector: &mut ClientConnector,
    seen: &Arc<Mutex<Seen>>,
    clipboard: &Clipboard,
    shared: &Shared,
) {
    let graphics =
        GraphicsPipelineClient::new(Box::new(Graphics(Arc::clone(seen))), h264::decoder())
            .with_h264_decoder_factory(Box::new(h264::decoder));
    connector.attach_static_channel(
        DrdynvcClient::new()
            .with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())))
            .with_dynamic_channel(graphics),
    );
    // Windows sends sound only to a client that also has the device channel. No device is offered.
    let rdpdr = Rdpdr::new(Box::new(NoopRdpdrBackend), "telescope".to_owned());
    connector.attach_static_channel(rdpdr);
    let sound = Sound::new(Arc::clone(&shared.sound));
    connector.attach_static_channel(Rdpsnd::new(Box::new(sound)));
    connector.attach_static_channel(CliprdrClient::new(clipboard.backend()));
}

pub fn run(
    shared: &Shared,
    target: Target,
    login: Login,
    desktop: Desktop,
    wake: Sender<Wake>,
    woken: Receiver<Wake>,
) -> End {
    match serve(shared, &target, &login, desktop, wake, woken) {
        Ok(end) | Err(end) => end,
    }
}

struct Running<'a> {
    shared: &'a Shared,
    framed: Framed<Inbox>,
    stage: ActiveStage,
    image: DecodedImage,
    activation: ConnectionActivationFactory,
    seen: Arc<Mutex<Seen>>,
    clipboard: Clipboard,
    /// Picture updates outside the graphics pipeline.
    updates: u64,
    asked: Desktop,
    resize: Option<(Desktop, Instant)>,
}

fn serve(
    shared: &Shared,
    target: &Target,
    login: &Login,
    desktop: Desktop,
    wake: Sender<Wake>,
    woken: Receiver<Wake>,
) -> Result<End, End> {
    let seen = Arc::default();
    let clipboard = Clipboard::default();
    let connected = connect::connect(shared, target, login, desktop, &|connector| {
        attach(connector, &seen, &clipboard, shared);
    })?;
    let result = connected.result;
    let failed = |e: io::Error| End::Failed(e.to_string());
    let link = Arc::new(Link::new(connected.tls, connected.socket).map_err(failed)?);
    link.read_in_background(wake).map_err(failed)?;
    // From here the dispatcher sends input, and leaves disconnecting to this thread.
    // A session taken up again may still hold the modifiers of a connection that was lost.
    crate::send(&link, &keys::modifiers_up());
    *lock(&shared.link) = Some(Arc::clone(&link));
    lock(&shared.connecting).take();
    if shared.canceled() {
        return Ok(End::Here);
    }
    shared.emit(Event::Connected);

    let image = DecodedImage::new(
        PixelFormat::RgbA32,
        result.desktop_size.width,
        result.desktop_size.height,
    );
    let stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();
    let mut running = Running {
        shared,
        framed: Framed::new(Inbox::new(link, woken, connected.leftover)),
        stage,
        image,
        activation: result.activation_factory,
        seen,
        clipboard,
        updates: 0,
        asked: desktop,
        resize: None,
    };
    running.pump()
}

fn lost(error: &io::Error) -> End {
    tracing::info!(%error, "connection");
    End::Lost
}

impl Running<'_> {
    fn pump(&mut self) -> Result<End, End> {
        loop {
            while let Some(command) = self.framed.get_inner_mut().0.commands.pop_front() {
                match command {
                    Command::Disconnect => return Ok(self.leave()),
                    Command::Resize(desktop) => {
                        self.resize = Some((desktop, Instant::now() + SETTLE));
                    }
                    Command::Copied(copied) => self.clipboard.copied(copied),
                    Command::Uncopied => self.clipboard.uncopied(),
                    // Handled by the dispatcher.
                    Command::Input(_) | Command::Sound(_) => {}
                }
            }
            self.resize_when_due()?;
            let (frames, copied) = self.clipboard.work(&mut self.stage).map_err(session_end)?;
            for frame in frames {
                self.send(&frame)?;
            }
            if let Some(copied) = copied {
                self.shared.emit(Event::Copied(copied));
            }
            self.count();

            self.framed.get_inner_mut().0.deadline = self.resize.map(|(_, at)| at);
            let (action, frame) = match self.framed.read_pdu() {
                Ok(read) => read,
                Err(e) if waiting(&e) => continue,
                Err(e) => return Err(lost(&e)),
            };
            let at = self.framed.last_read_at();
            let outputs = self
                .stage
                .process(&mut self.image, action, &frame, at)
                .map_err(session_end)?;
            if let Some(end) = self.handle(outputs)? {
                return Ok(end);
            }
        }
    }

    fn send(&mut self, frame: &[u8]) -> Result<(), End> {
        self.framed
            .get_inner_mut()
            .0
            .write_all(frame)
            .map_err(|e| lost(&e))
    }

    fn handle(&mut self, outputs: Vec<ActiveStageOutput>) -> Result<Option<End>, End> {
        let mut drawn = false;
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(frame) => self.send(&frame)?,
                ActiveStageOutput::GraphicsUpdate(_) => drawn = true,
                ActiveStageOutput::PointerDefault => {
                    self.shared.emit(Event::Pointer(Pointer::Normal));
                }
                ActiveStageOutput::PointerHidden => {
                    self.shared.emit(Event::Pointer(Pointer::Hidden));
                }
                ActiveStageOutput::PointerBitmap(decoded) => {
                    let pointer = picture::pointer(&decoded);
                    self.shared.emit(Event::Pointer(pointer));
                }
                ActiveStageOutput::Terminate(reason) => {
                    let why = reason.description();
                    tracing::info!(%why, "the server ends the session");
                    let error = self.stage.take_server_error_info();
                    return Ok(Some(match error {
                        None | Some(ErrorInfo::ProtocolIndependentCode(_)) => End::There,
                        Some(_) => End::Failed(why),
                    }));
                }
                ActiveStageOutput::DeactivateAll => {
                    let link = Arc::clone(&self.framed.get_inner().0.link);
                    link.hold_input();
                    self.reactivate()?;
                    link.release_input().map_err(|e| lost(&e))?;
                }
                _ => {}
            }
        }
        if drawn {
            self.updates += 1;
            let damage = self.stage.take_damage_regions();
            if picture::update(&self.shared.screen, &self.image, &damage) {
                self.shared.emit(Event::Picture);
            }
        }
        Ok(None)
    }

    fn count(&mut self) {
        let received = self
            .framed
            .get_inner()
            .0
            .link
            .received
            .load(Ordering::Relaxed);
        let seen = lock(&self.seen);
        let mut stats = lock(&self.shared.stats);
        stats.bytes = received;
        stats.frames = if seen.frames > 0 {
            seen.frames
        } else {
            self.updates
        };
        let codec = if seen.codec.is_empty() && self.updates > 0 {
            "Bitmap"
        } else {
            seen.codec
        };
        if stats.codec != codec {
            stats.codec = codec.to_owned();
        }
    }

    fn resize_when_due(&mut self) -> Result<(), End> {
        let Some((desktop, at)) = self.resize else {
            return Ok(());
        };
        if Instant::now() < at {
            return Ok(());
        }
        match self.stage.display_control_ready() {
            Some(true) => {}
            // Not open yet.
            Some(false) => {
                self.resize = Some((desktop, Instant::now() + SETTLE));
                return Ok(());
            }
            None => {
                self.resize = None;
                return Ok(());
            }
        }
        self.resize = None;
        let (width, height) =
            MonitorLayoutEntry::adjust_display_size(desktop.width, desktop.height);
        let same = width == u32::from(self.image.width())
            && height == u32::from(self.image.height())
            && desktop.scale_percent == self.asked.scale_percent;
        if same || width.max(height) > 8192 {
            return Ok(());
        }
        self.asked = desktop;
        let scale = desktop.scale_percent.clamp(100, 500);
        if let Some(frame) = self.stage.encode_resize(width, height, Some(scale), None) {
            let frame = frame.map_err(session_end)?;
            self.send(&frame)?;
        }
        Ok(())
    }

    /// The server starts over with a new desktop, as some do to change its size.
    fn reactivate(&mut self) -> Result<(), End> {
        let mut sequence = self.activation.create();
        let mut buf = WriteBuf::new();
        let until = Instant::now() + REACTIVATE;
        let broken = |e: ironrdp_connector::ConnectorError| End::Failed(e.report().to_string());
        loop {
            buf.clear();
            let written = match sequence.next_pdu_hint() {
                Some(hint) => {
                    self.framed.get_inner_mut().0.deadline = Some(until);
                    let pdu = loop {
                        match self.framed.read_by_hint(hint) {
                            // Commands stay queued until the session is back.
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                            other => break other.map_err(|e| lost(&e))?,
                        }
                    };
                    let at = self.framed.last_read_at();
                    sequence.step(&pdu, at, &mut buf).map_err(broken)?
                }
                None => sequence.step_no_input(&mut buf).map_err(broken)?,
            };
            if let Some(n) = written.size() {
                self.send(&buf[..n])?;
            }
            if let ConnectionActivationState::Finalized {
                desktop_size,
                share_id,
                enable_server_pointer,
                pointer_software_rendering,
                static_channel_chunk_size,
                ..
            } = sequence.connection_activation_state()
            {
                let (width, height) =
                    connect::checked_size(desktop_size.width, desktop_size.height)?;
                self.image = DecodedImage::new(PixelFormat::RgbA32, width, height);
                self.stage.reactivate(
                    sequence.io_channel_id(),
                    sequence.user_channel_id(),
                    share_id,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                );
                return Ok(());
            }
        }
    }

    /// Says goodbye, which signs nobody out: the session there stays for next time.
    fn leave(&mut self) -> End {
        if let Ok(outputs) = self.stage.graceful_shutdown() {
            for output in outputs {
                if let ActiveStageOutput::ResponseFrame(frame) = output {
                    let _ = self.send(&frame);
                }
            }
        }
        self.shared.canceled.store(true, Ordering::SeqCst);
        End::Here
    }
}

fn waiting(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::TimedOut
    )
}

fn session_end(error: ironrdp_session::SessionError) -> End {
    End::Failed(error.report().to_string())
}
