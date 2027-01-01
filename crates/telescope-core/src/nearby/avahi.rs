//! Asking Avahi over the system bus.

use std::net::IpAddr;
use std::num::NonZeroUsize;
use std::thread;

use futures_util::StreamExt;
use zbus::{Connection, MatchRule, MessageStream, message::Type};

use super::{DEVICE, SERVICES, Shared, Sighting, found, gone, service};

const AVAHI: &str = "org.freedesktop.Avahi";
const SERVER: &str = "org.freedesktop.Avahi.Server";
const BROWSER: &str = "org.freedesktop.Avahi.ServiceBrowser";
/// Avahi's word for any interface and either protocol.
const ANY: i32 = -1;
const IPV4: i32 = 0;

type Resolved = (
    i32,
    i32,
    String,
    String,
    String,
    String,
    i32,
    String,
    u16,
    Vec<Vec<u8>>,
    u32,
);

pub struct Browser {
    connection: Connection,
}

/// Closing the connection ends the thread and Avahi's browsers for it.
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = zruntime::block_on(self.connection.clone().close());
    }
}

impl Browser {
    pub fn start(shared: Shared) -> Option<Browser> {
        let (connection, signals) = zruntime::block_on(open()).ok()?;
        let theirs = connection.clone();
        thread::spawn(move || zruntime::block_on(follow(theirs, signals, shared)));
        Some(Browser { connection })
    }
}

async fn open() -> zbus::Result<(Connection, MessageStream)> {
    let connection = Connection::system().await?;
    // Listening starts before the first browser, so that nothing it reports is missed.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(AVAHI)
        .interface(BROWSER)
        .build()?;
    let signals = MessageStream::for_match_rule(rule, &connection, NonZeroUsize::new(1024)).await?;
    for kind in SERVICES {
        connection
            .call_method(
                Some(AVAHI),
                "/",
                Some(SERVER),
                "ServiceBrowserNew",
                &(ANY, ANY, kind, "", 0u32),
            )
            .await?;
    }
    Ok((connection, signals))
}

async fn follow(connection: Connection, mut signals: MessageStream, shared: Shared) {
    while let Some(Ok(signal)) = signals.next().await {
        let header = signal.header();
        let Some(member) = header.member() else {
            continue;
        };
        let member = member.as_str();
        if member != "ItemNew" && member != "ItemRemove" {
            continue;
        }
        let body = signal.body();
        let Ok((interface, protocol, name, kind, domain, _flags)) =
            body.deserialize::<(i32, i32, String, String, String, u32)>()
        else {
            continue;
        };
        let Some(known) = service(&kind) else {
            continue;
        };
        let key = (known, name.clone(), interface, protocol);
        if member == "ItemRemove" {
            gone(&shared, &key);
            continue;
        }
        let ask = async |address_protocol: i32| -> zbus::Result<Resolved> {
            connection
                .call_method(
                    Some(AVAHI),
                    "/",
                    Some(SERVER),
                    "ResolveService",
                    &(
                        interface,
                        protocol,
                        name.as_str(),
                        kind.as_str(),
                        domain.as_str(),
                        address_protocol,
                        0u32,
                    ),
                )
                .await?
                .body()
                .deserialize()
        };
        // An IPv4 address is what a person recognizes.
        let resolved = match ask(IPV4).await {
            Ok(resolved) => resolved,
            Err(_) => match ask(ANY).await {
                Ok(resolved) => resolved,
                Err(_) => continue,
            },
        };
        let (_, _, _, _, _, host, _, address, port, txt, _) = resolved;
        let model = (known == DEVICE)
            .then(|| {
                txt.iter()
                    .find_map(|t| std::str::from_utf8(t).ok()?.strip_prefix("model="))
                    .map(str::to_owned)
            })
            .flatten();
        let sighting = Sighting {
            service: known,
            name: name.clone(),
            host,
            address: address.parse::<IpAddr>().into_iter().collect(),
            port,
            model,
        };
        found(&shared, key, sighting);
    }
}
