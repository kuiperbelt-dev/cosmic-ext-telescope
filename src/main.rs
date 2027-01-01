#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

#[macro_use]
mod say;
#[macro_use]
mod fl;

mod app;
mod app_connect;
mod app_list;
mod clip;
mod connect;
#[cfg(debug_assertions)]
mod demo;
#[cfg(debug_assertions)]
mod demo_states;
mod dialogs;
mod drawer;
mod home;
mod layout;
mod log;
mod remote;
mod session;
mod session_view;
mod world;

pub const APP_ID: &str = "dev.kuiperbelt.Telescope";

const USAGE: &str = "usage: cosmic-ext-telescope [--version | --help]";

fn main() {
    cosmic_ext_log::start("cosmic-ext-telescope", env!("CARGO_PKG_VERSION"));
    log::relay();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    #[cfg_attr(not(debug_assertions), allow(unused_mut))]
    let mut demo: Option<&str> = None;
    for arg in &args {
        match arg.to_str() {
            Some("--version" | "-V") => {
                answer!("cosmic-ext-telescope {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            Some("--help" | "-h") => {
                answer!("{USAGE}");
                return;
            }
            // Made-up computers and a made-up session. `--demo=NAME` opens one state of the window.
            #[cfg(debug_assertions)]
            Some(a) if a == "--demo" || a.starts_with("--demo=") => {
                demo = Some(a.trim_start_matches("--demo").trim_start_matches('='));
            }
            _ => {
                say!("{USAGE}");
                std::process::exit(2);
            }
        }
    }
    fl::init();
    let world = match demo {
        #[cfg(debug_assertions)]
        Some(state) => world::World::demo(state),
        _ => world::World::real(),
    };
    let world = match world {
        Ok(world) => world,
        Err(e) => {
            cosmic_ext_log::error!(
                "no-app-folder",
                "No folder for the app's own files: {}",
                e.kind()
            );
            std::process::exit(1);
        }
    };
    let settings = cosmic::app::Settings::default()
        .size(cosmic::iced::Size::new(1080.0, 720.0))
        .size_limits(
            cosmic::iced::Limits::NONE
                .min_width(400.0)
                .min_height(360.0),
        )
        // Closing the list while a computer is connected minimizes it: see `App::close_main`.
        .exit_on_close(false);
    let run = if demo.is_some() {
        cosmic::app::run::<app::App>(settings, world)
    } else {
        cosmic::app::run_single_instance::<app::App>(settings, world)
    };
    if run.is_err() {
        cosmic_ext_log::error!("window-stopped", "The window stopped on a fault");
        std::process::exit(1);
    }
}
