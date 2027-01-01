//! The keyboard layout in use here: COSMIC's setting says which layouts there are, the compositor which of them is on.

use cosmic::cctk::cosmic_protocols::keyboard_layout::v1::client::{
    zcosmic_keyboard_layout_manager_v1::ZcosmicKeyboardLayoutManagerV1 as Manager,
    zcosmic_keyboard_layout_v1::{self as cosmic_layout, ZcosmicKeyboardLayoutV1},
};
use cosmic::cctk::wayland_client::globals::{GlobalListContents, registry_queue_init};
use cosmic::cctk::wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use cosmic::cctk::wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use cosmic::cosmic_config::{Config, ConfigGet};

/// The parts of COSMIC's `xkb_config` read here: lists with commas, in step with each other.
#[derive(Default, serde::Deserialize)]
struct Setting {
    layout: String,
    variant: String,
}

/// The xkb layout and variant that keys are read with right now, `""` where nothing is set.
pub fn in_use() -> (String, String) {
    let setting = Config::new("com.system76.CosmicComp", 1)
        .and_then(|c| c.get::<Setting>("xkb_config"))
        .unwrap_or_default();
    // With one layout there is nothing to ask the compositor.
    let group = if setting.layout.contains(',') {
        active_group().unwrap_or(0)
    } else {
        0
    };
    let nth = |list: &str| list.split(',').nth(group).unwrap_or("").trim().to_owned();
    (nth(&setting.layout), nth(&setting.variant))
}

/// The number of the layout that is on, on a connection of its own: it is told without the window having the keyboard.
fn active_group() -> Option<usize> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<Group>(&connection).ok()?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).ok()?;
    let manager: Manager = globals.bind(&qh, 1..=1, ()).ok()?;
    let keyboard = seat.get_keyboard(&qh, ());
    manager.get_keyboard_layout(&keyboard, &qh, ());
    let mut group = Group(None);
    queue.roundtrip(&mut group).ok()?;
    group.0
}

struct Group(Option<usize>);

impl Dispatch<ZcosmicKeyboardLayoutV1, ()> for Group {
    fn event(
        state: &mut Self,
        _: &ZcosmicKeyboardLayoutV1,
        event: cosmic_layout::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let cosmic_layout::Event::Group { group } = event {
            state.0 = usize::try_from(group).ok();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Group {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Group: ignore wl_seat::WlSeat);
delegate_noop!(Group: ignore wl_keyboard::WlKeyboard);
delegate_noop!(Group: ignore Manager);
