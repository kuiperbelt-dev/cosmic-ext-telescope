//! Passwords against a stand-in Secret Service on a private bus that knows no other service.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use telescope_core::secrets::{Keyring, KeyringError, Password};
use telescope_core::{Id, Protocol};
use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant, interface};

struct Bus {
    daemon: Child,
    address: String,
    _dir: tempfile::TempDir,
}

impl Bus {
    fn start() -> Bus {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
                 <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .arg("--nofork")
            .arg("--print-address")
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon is needed for this test");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus {
            daemon,
            address: address.trim().to_owned(),
            _dir: dir,
        }
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// Attributes and value.
type Held = (HashMap<String, String>, Vec<u8>);

/// One item is all the keyring can hold.
#[derive(Clone, Default)]
struct State {
    item: Arc<Mutex<Option<Held>>>,
    /// Locked, and the person closes the question to unlock.
    locked: Arc<Mutex<bool>>,
}

/// A secret as it crosses the bus: session, parameters, value, content type.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";

fn path(p: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(p).unwrap()
}

struct Service(State);

#[interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    fn open_session(
        &self,
        _algorithm: &str,
        _input: Variant<'_>,
    ) -> (OwnedVariant, OwnedObjectPath) {
        (
            Variant::from("").try_to_owned().unwrap(),
            path("/org/freedesktop/secrets/session/1"),
        )
    }

    fn search_items(
        &self,
        wanted: HashMap<String, String>,
    ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let item = self.0.item.lock().unwrap();
        let matches = item
            .as_ref()
            .is_some_and(|(has, _)| wanted.iter().all(|(k, v)| has.get(k) == Some(v)));
        match (matches, *self.0.locked.lock().unwrap()) {
            (false, _) => (vec![], vec![]),
            (true, false) => (vec![path(ITEM)], vec![]),
            (true, true) => (vec![], vec![path(ITEM)]),
        }
    }

    fn unlock(&self, _objects: Vec<ObjectPath<'_>>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        (vec![], path(PROMPT))
    }

    fn read_alias(&self, _name: &str) -> OwnedObjectPath {
        path(COLLECTION)
    }
}

struct Collection(State);

#[interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property(emits_changed_signal = "false"))]
    fn locked(&self) -> bool {
        *self.0.locked.lock().unwrap()
    }

    fn create_item(
        &self,
        properties: HashMap<String, Variant<'_>>,
        secret: Secret,
        _replace: bool,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let attributes = properties["org.freedesktop.Secret.Item.Attributes"]
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        *self.0.item.lock().unwrap() = Some((attributes, secret.2));
        (path(ITEM), path("/"))
    }
}

struct Item(State);

#[interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    #[zbus(property(emits_changed_signal = "false"))]
    fn locked(&self) -> bool {
        *self.0.locked.lock().unwrap()
    }

    fn get_secret(&self, session: ObjectPath<'_>) -> (Secret,) {
        let value = self.0.item.lock().unwrap().clone().unwrap().1;
        ((session.into(), vec![], value, "text/plain".into()),)
    }

    fn delete(&self) -> OwnedObjectPath {
        *self.0.item.lock().unwrap() = None;
        path("/")
    }
}

struct Prompt;

#[interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(
        &self,
        _window: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        Prompt::completed(&emitter, true, Variant::from("")).await?;
        Ok(())
    }

    #[zbus(signal)]
    async fn completed(
        emitter: &SignalEmitter<'_>,
        dismissed: bool,
        result: Variant<'_>,
    ) -> zbus::Result<()>;
}

async fn serve(address: &str, state: &State) -> zbus::Connection {
    zbus::connection::Builder::address(address)
        .serve_at("/org/freedesktop/secrets", Service(state.clone()))
        .serve_at(COLLECTION, Collection(state.clone()))
        .serve_at(ITEM, Item(state.clone()))
        .serve_at(PROMPT, Prompt)
        .name("org.freedesktop.secrets")
        .build()
        .await
        .unwrap()
}

#[test]
fn a_password_is_saved_read_and_forgotten() {
    let bus = Bus::start();
    let state = State::default();
    let _service = zruntime::block_on(serve(&bus.address, &state));
    let keyring = Keyring::on_bus(&bus.address, true);
    let id = Id::new().unwrap();

    let password = Password::new("made-up pässword");
    assert_eq!(format!("{password:?}"), "Password");
    assert_eq!(keyring.read(&id, Some(Protocol::Rdp)), Ok(None));
    keyring
        .save(&id, Protocol::Rdp, "Office", &password)
        .unwrap();
    assert_eq!(keyring.read(&id, Some(Protocol::Rdp)), Ok(Some(password)));
    assert_eq!(keyring.read(&Id::new().unwrap(), None), Ok(None));

    // It never signs in to the same computer's VNC, which may show it to others.
    assert_eq!(keyring.read(&id, Some(Protocol::Vnc)), Ok(None));

    // A locked keyring is not one without a password.
    *state.locked.lock().unwrap() = true;
    assert_eq!(
        keyring.read(&id, Some(Protocol::Rdp)),
        Err(KeyringError::Dismissed)
    );
    *state.locked.lock().unwrap() = false;

    keyring.forget(&id, None).unwrap();
    assert_eq!(keyring.read(&id, Some(Protocol::Rdp)), Ok(None));
}
