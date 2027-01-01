//! Name lookup, TCP, TLS, the certificate question and Network Level Authentication.

use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use ironrdp_blocking::Framed;
use ironrdp_connector::{
    ClientConnector, ConnectionResult, ConnectorError, ConnectorErrorKind, Credentials,
};
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
use ironrdp_pdu::nego::NegoRequestData;
use ironrdp_pdu::rdp::capability_sets::{MajorPlatformType, RailSupportLevel};
use ironrdp_pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use sha2::{Digest as _, Sha256};
use sspi::network_client::reqwest_network_client::ReqwestNetworkClient;
use telescope_session::net::{self, io_end};
use telescope_session::{Ask, Desktop, End, Event, Login};
use tokio_rustls::rustls;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{self, CryptoProvider};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use x509_cert::der::Decode as _;

use crate::link::lock;
use crate::{Shared, Target};

const CONNECT: Duration = Duration::from_secs(10);
const REPLY: Duration = Duration::from_secs(20);
/// After a slower answer to the certificate question the connection is made anew: the other computer
/// may have given up on the old one.
const SLOW_ANSWER: Duration = Duration::from_secs(5);
/// The widest and highest desktop asked for, and accepted: a server may claim up to 32766, which
/// would be four gigabytes of picture.
const LARGEST: u16 = 8192;

pub struct Connected {
    pub tls: rustls::ClientConnection,
    pub socket: TcpStream,
    /// Received with the end of the sign-in.
    pub leftover: Vec<u8>,
    pub result: ConnectionResult,
}

/// The desktop's size, if it is one to take memory for.
pub fn checked_size(width: u16, height: u16) -> Result<(u16, u16), End> {
    let fits = |v| (1..=LARGEST).contains(&v);
    if fits(width) && fits(height) {
        Ok((width, height))
    } else {
        Err(End::Failed(format!("desktop size {width}x{height}")))
    }
}

pub fn fingerprint(certificate: &[u8]) -> String {
    let hex: Vec<String> = Sha256::digest(certificate)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    hex.join(":")
}

/// The computer's name in a certificate, without its domain. Linux desktops put the same one into all of theirs, which
/// tells nothing.
fn named(certificate: &x509_cert::Certificate) -> Option<String> {
    let name = certificate
        .tbs_certificate()
        .subject()
        .common_name()
        .ok()??;
    let name = name.value();
    if matches!(&*name, "localhost" | "gnome.org") || name.parse::<IpAddr>().is_ok() {
        return None;
    }
    let first = name.split('.').next()?;
    let clean: String = first.chars().filter(|c| !c.is_control()).take(80).collect();
    (!clean.trim().is_empty()).then_some(clean)
}

/// What the other computer's status code (NTSTATUS) for a refused sign-in means. An unknown name
/// is answered like a wrong password.
fn sign_in_end(status: u32) -> End {
    match status {
        0xC000_0234 => End::AccountLocked,
        // Expired, must change.
        0xC000_0071 | 0xC000_0224 => End::PasswordExpired,
        // Account restriction, hours, workstation, disabled, not granted, type not granted,
        // account expired.
        0xC000_006E | 0xC000_006F | 0xC000_0070 | 0xC000_0072 | 0xC000_0155 | 0xC000_015B
        | 0xC000_0193 => End::NotAllowed,
        _ => End::WrongLogin,
    }
}

fn connector_end(error: &ConnectorError) -> End {
    match error.kind() {
        ConnectorErrorKind::Negotiation(_) => End::Security,
        ConnectorErrorKind::AccessDenied => End::WrongLogin,
        ConnectorErrorKind::Credssp(error) => error
            .nstatus
            .map_or(End::WrongLogin, |status| sign_in_end(status.0)),
        _ => {
            let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
            while let Some(e) = source {
                if let Some(io) = e.downcast_ref::<io::Error>() {
                    return io_end(io);
                }
                source = e.source();
            }
            End::Failed(error.report().to_string())
        }
    }
}

#[allow(deprecated)] // the field must still be given
fn config(login: &Login, desktop: Desktop, target: &Target) -> ironrdp_connector::Config {
    let play_there = target.play_there;
    use ironrdp_connector::AudioPlaybackMode as Audio;
    let (width, height) = ironrdp_displaycontrol::pdu::MonitorLayoutEntry::adjust_display_size(
        desktop.width,
        desktop.height,
    );
    ironrdp_connector::Config {
        credentials: Credentials::UsernamePassword {
            username: login.user.clone(),
            password: login.password.clone(),
        },
        domain: login.domain.clone(),
        enable_tls: false,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_layout: target.keyboard_layout,
        keyboard_functional_keys_count: 12,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        dig_product_id: String::new(),
        desktop_size: ironrdp_connector::DesktopSize {
            width: width.try_into().unwrap_or(LARGEST),
            height: height.try_into().unwrap_or(LARGEST),
        },
        monitor_layout: None,
        bitmap: None,
        client_build: 0,
        client_name: "telescope".to_owned(),
        client_dir: "C:\\Windows\\System32\\mstscax.dll".to_owned(),
        platform: MajorPlatformType::UNIX,
        enable_server_pointer: true,
        // Sent unencrypted before the certificate is seen; without it the user name would be.
        request_data: Some(NegoRequestData::cookie("telescope".to_owned())),
        autologon: false,
        enable_audio_playback: !play_there,
        enable_audio_capture: false,
        redirect_multiple_audio_devices: false,
        audio_playback_mode: Some(if play_there {
            Audio::Server
        } else {
            Audio::Client
        }),
        // A server that starts over to resize sends a compressed reply the connector cannot read.
        compression_type: None,
        pointer_software_rendering: false,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: true,
        rdp_version: ironrdp_pdu::gcc::RdpVersion::V5_PLUS,
        performance_flags: PerformanceFlags::default(),
        desktop_scale_factor: desktop.scale_percent.clamp(100, 500),
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        hardware_id: None,
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        dynamic_time_zone: None,
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
    }
}

/// Lets any certificate through the handshake, which still proves that the other computer holds its
/// key. Whether to trust it is asked afterwards, before anything is sent.
#[derive(Debug)]
struct AskLater(Arc<CryptoProvider>);

impl ServerCertVerifier for AskLater {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        crypto::verify_tls12_signature(message, cert, signed, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        crypto::verify_tls13_signature(message, cert, signed, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn handshake(
    host: &str,
    mut socket: TcpStream,
) -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>, End> {
    let failed = |e: rustls::Error| End::Failed(e.to_string());
    let provider = Arc::new(crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(failed)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AskLater(provider)))
        .with_no_client_auth();
    // CredSSP binds to the certificate of a full handshake.
    config.resumption = rustls::client::Resumption::disabled();
    let name = ServerName::try_from(host.to_owned()).map_err(|_| End::NotFound)?;
    let mut tls = rustls::ClientConnection::new(Arc::new(config), name).map_err(failed)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut socket).map_err(|e| io_end(&e))?;
    }
    Ok(rustls::StreamOwned::new(tls, socket))
}

/// Counts what is sent while signing in.
struct Counted {
    tls: rustls::StreamOwned<rustls::ClientConnection, TcpStream>,
    sent: Arc<std::sync::atomic::AtomicUsize>,
}

impl Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tls.read(buf)
    }
}

impl Write for Counted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.tls.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tls.flush()
    }
}

/// Asks whether to trust the certificate. A dropped answer is a no.
fn ask(shared: &Shared, fingerprint: String) -> Result<(), End> {
    let (answer, answered) = mpsc::channel();
    shared.emit(Event::Ask(Ask::Trust {
        fingerprint,
        answer,
    }));
    loop {
        match answered.recv_timeout(Duration::from_millis(100)) {
            Ok(true) => return Ok(()),
            Ok(false) | Err(RecvTimeoutError::Disconnected) => return Err(End::NotTrusted),
            Err(RecvTimeoutError::Timeout) if shared.canceled() => return Err(End::Here),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

pub fn connect(
    shared: &Shared,
    target: &Target,
    login: &Login,
    desktop: Desktop,
    attach: &dyn Fn(&mut ClientConnector),
) -> Result<Connected, End> {
    let mut trusted = target.fingerprint.clone();
    loop {
        let stream = net::open(&target.host, target.port, CONNECT, &|| shared.canceled())?;
        let failed = |e: io::Error| io_end(&e);
        stream.set_read_timeout(Some(REPLY)).map_err(failed)?;
        stream.set_write_timeout(Some(REPLY)).map_err(failed)?;
        stream.set_nodelay(true).map_err(failed)?;
        *lock(&shared.connecting) = Some(stream.try_clone().map_err(failed)?);
        shared.cut.keep(&stream);
        if shared.canceled() {
            return Err(End::Here);
        }
        let local = stream.local_addr().map_err(failed)?;

        let mut connector = ClientConnector::new(config(login, desktop, target), local);
        attach(&mut connector);
        let mut framed = Framed::new(stream);
        let upgrade = ironrdp_blocking::connect_begin(&mut framed, &mut connector)
            .map_err(|e| connector_end(&e))?;
        let mut tls = handshake(&target.host, framed.into_inner_no_leftover())?;
        let certificate = tls
            .conn
            .peer_certificates()
            .and_then(|c| c.first())
            .ok_or(End::Security)?
            .to_vec();

        let seen = fingerprint(&certificate);
        if trusted.as_deref() != Some(seen.as_str()) {
            let asked = Instant::now();
            ask(shared, seen.clone())?;
            if asked.elapsed() > SLOW_ANSWER {
                trusted = Some(seen);
                continue;
            }
        }
        // Only now does anything the person typed go out.
        tls.flush().map_err(failed)?;

        let certificate =
            x509_cert::Certificate::from_der(&certificate).map_err(|_| End::Security)?;
        if let Some(name) = named(&certificate) {
            shared.emit(Event::Named(name));
        }
        let public_key = certificate
            .tbs_certificate()
            .subject_public_key_info()
            .subject_public_key
            .as_bytes()
            .map(<[u8]>::to_vec)
            .ok_or(End::Security)?;
        let upgraded = ironrdp_blocking::mark_as_upgraded(upgrade, &mut connector);
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut framed = Framed::new(Counted {
            tls,
            sent: Arc::clone(&sent),
        });
        let result = ironrdp_blocking::connect_finalize(
            upgraded,
            connector,
            &mut framed,
            &mut ReqwestNetworkClient,
            target.host.clone().into(),
            public_key,
            None,
        )
        .and_then(ironrdp_connector::ConnectionOutcome::into_connected)
        .map_err(|error| {
            let end = connector_end(&error);
            // Some servers hang up on a wrong password instead of saying so: after the second
            // message of the sign-in, which carries the proof of the password.
            if end == End::Lost
                && !target.password_worked
                && sent.load(std::sync::atomic::Ordering::Relaxed) == 2
            {
                End::WrongLogin
            } else {
                end
            }
        })?;

        checked_size(result.desktop_size.width, result.desktop_size.height)?;

        let (counted, leftover) = framed.into_inner();
        let (tls, socket) = counted.tls.into_parts();
        return Ok(Connected {
            tls,
            socket,
            leftover: leftover.to_vec(),
            result,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_refused_sign_in_is_told_apart() {
        let refused = |status| {
            let error = sspi::Error::new_with_nstatus(
                sspi::ErrorKind::LogonDenied,
                "refused",
                sspi::credssp::NStatusCode(status),
            );
            connector_end(&ConnectorError::new(
                "test",
                ConnectorErrorKind::Credssp(error),
            ))
        };
        // Values as Microsoft lists them for NTSTATUS.
        assert_eq!(refused(0xC000_006D), End::WrongLogin);
        assert_eq!(refused(0xC000_0234), End::AccountLocked);
        assert_eq!(refused(0xC000_0224), End::PasswordExpired);
        assert_eq!(refused(0xC000_015B), End::NotAllowed);
    }
}
