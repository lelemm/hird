//! The session's thread: IronRDP's blocking connection sequence, then the active session.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use ironrdp_connector::sspi::NetworkRequest;
use ironrdp_connector::sspi::network_client::NetworkClient;
use ironrdp_connector::{BitmapConfig, ClientConnector, Config, Credentials as RdpCredentials, DesktopSize};
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::{Database, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
use ironrdp_pdu::rdp::capability_sets::{MajorPlatformType, RailSupportLevel, client_codecs_capabilities};
use ironrdp_pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStageBuilder, ActiveStageOutput};

use crate::{Auth, Button, Input, InputQueue, Options, Rect, Shared, Status, ToWorker, Wake, lock};

/// The stream under TLS: tunnel bytes in through a channel, bytes out through another.
pub(crate) struct Pipe {
    from_session: Mutex<Receiver<ToWorker>>,
    to_session: Sender<Vec<u8>>,
    shared: Arc<Shared>,
    wake: Wake,
    pending: Vec<u8>,
    pos: usize,
    eof: bool,
    /// Once connected, input arriving while a read waits interrupts it (`WouldBlock`), so the
    /// thread can send it. The framer keeps a partial PDU across the interruption.
    interruptible: bool,
    inputs: InputQueue,
}

impl Pipe {
    pub(crate) fn new(from_session: Receiver<ToWorker>, to_session: Sender<Vec<u8>>, shared: Arc<Shared>, wake: Wake) -> Self {
        Self { from_session: Mutex::new(from_session), to_session, shared, wake, pending: Vec::new(), pos: 0, eof: false, interruptible: false, inputs: InputQueue::new() }
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos < self.pending.len() {
                let n = buf.len().min(self.pending.len() - self.pos);
                buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
                self.pos += n;
                self.shared.consumed.fetch_add(n as u64, Ordering::AcqRel);
                return Ok(n);
            }
            if self.eof {
                return Ok(0);
            }
            if self.interruptible && !self.inputs.is_empty() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let next = self.from_session.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).recv();
            match next {
                Ok(ToWorker::Data(bytes)) => {
                    self.pending = bytes;
                    self.pos = 0;
                }
                Ok(ToWorker::Eof) | Err(_) => self.eof = true,
                Ok(ToWorker::Close) => return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "closed")),
                Ok(ToWorker::Input(input)) => self.inputs.push_back(input),
            }
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.to_session.send(buf.to_vec()).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "closed"))?;
        (self.wake)();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Kerberos would need its KDC reached from the window; this client signs in with NTLM.
#[derive(Debug)]
struct NoNetwork;

impl NetworkClient for NoNetwork {
    fn send(&self, _request: &NetworkRequest) -> ironrdp_connector::sspi::Result<Vec<u8>> {
        Err(ironrdp_connector::sspi::Error::new(
            ironrdp_connector::sspi::ErrorKind::NoAuthenticatingAuthority,
            "Kerberos is not available for the remote desktop",
        ))
    }
}

fn config(options: &Options, auth: &mut Auth) -> Config {
    let (username, password, domain) = match auth {
        Auth::Password(c) => {
            let (user, domain) = c.split();
            (user, std::mem::take(&mut c.password), domain)
        }
        Auth::Entra(_) => (String::new(), String::new(), None),
    };
    let platform = if cfg!(windows) {
        MajorPlatformType::WINDOWS
    } else if cfg!(target_os = "android") {
        MajorPlatformType::ANDROID
    } else if cfg!(target_os = "macos") {
        MajorPlatformType::MACINTOSH
    } else {
        MajorPlatformType::UNIX
    };
    Config {
        desktop_size: DesktopSize { width: options.width, height: options.height },
        monitor_layout: None,
        desktop_scale_factor: 0,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        enable_tls: false,
        enable_credssp: matches!(auth, Auth::Password(_)),
        enable_standard_rdp_security: false,
        credentials: RdpCredentials::UsernamePassword { username, password },
        domain,
        client_build: 0,
        client_name: options.client_name.clone(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: 0,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig { lossy_compression: true, color_depth: 32, codecs: client_codecs_capabilities(&[]).unwrap_or_default() }),
        dig_product_id: String::new(),
        client_dir: "C:\\Windows\\System32\\mstscax.dll".to_owned(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform,
        hardware_id: None,
        request_data: None,
        autologon: false,
        enable_audio_playback: false,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: true,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    }
}

/// Connects, then runs the session until it ends. `Ok(reason)`: the server ended it.
pub(crate) fn run(options: &Options, mut auth: Auth, pipe: Pipe, shared: &Arc<Shared>, wake: &Wake) -> Result<Option<String>, String> {
    let mut framed = ironrdp_blocking::Framed::new(pipe);
    // The connector only reports this address to the server; the stream is the tunnel's.
    let mut connector = ClientConnector::new(config(options, &mut auth), SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
    if matches!(auth, Auth::Entra(_)) {
        connector = connector.with_entra_auth();
    }
    let should_upgrade = ironrdp_blocking::connect_begin(&mut framed, &mut connector).map_err(|e| explain(&chain(&e)))?;
    let pipe = framed.into_inner_no_leftover();
    let (tls, public_key, certificate) = crate::tls::upgrade(pipe, &options.server_name)?;
    let upgraded = ironrdp_blocking::mark_as_upgraded(should_upgrade, &mut connector);
    let mut framed = ironrdp_blocking::Framed::new(tls);
    let connected = match &auth {
        Auth::Password(_) => ironrdp_blocking::connect_finalize(upgraded, connector, &mut framed, &mut NoNetwork, options.server_name.clone().into(), public_key, None)
            .and_then(ironrdp_connector::ConnectionOutcome::into_connected)
            .map_err(|e| explain(&chain(&e)))?,
        Auth::Entra(login) => finalize_entra(connector, &mut framed, login)?,
    };
    drop(auth);

    let (width, height) = (connected.desktop_size.width, connected.desktop_size.height);
    let mut image = DecodedImage::new(PixelFormat::RgbA32, width, height);
    lock(&shared.screen).reset(width, height);
    *lock(&shared.status) = Status::Connected { width, height, certificate };
    wake();

    let mut stage = ActiveStageBuilder {
        static_channels: connected.static_channels,
        user_channel_id: connected.user_channel_id,
        io_channel_id: connected.io_channel_id,
        message_channel_id: connected.message_channel_id,
        share_id: connected.share_id,
        compression_type: connected.compression_type,
        enable_server_pointer: connected.enable_server_pointer,
        pointer_software_rendering: connected.pointer_software_rendering,
    }
    .build();
    let mut keys = Database::new();
    framed.get_inner_mut().0.sock.interruptible = true;

    loop {
        match framed.read_pdu() {
            Ok((action, payload)) => {
                let outputs = stage.process(&mut image, action, &payload, framed.last_read_at()).map_err(|e| format!("The remote desktop sent something unreadable: {e}"))?;
                if let Some(end) = apply(&mut framed, &image, shared, wake, outputs)? {
                    return Ok(end);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Some("The remote desktop closed the connection.".into())),
            Err(e) => return Err(format!("The connection to the remote desktop failed: {e}")),
        }
        let inputs: Vec<Input> = framed.get_inner_mut().0.sock.inputs.drain(..).collect();
        if inputs.is_empty() {
            continue;
        }
        let events = encode(&mut keys, &inputs);
        let outputs = stage.process_fastpath_input(&mut image, &events).map_err(|e| format!("Input could not be sent: {e}"))?;
        if let Some(end) = apply(&mut framed, &image, shared, wake, outputs)? {
            return Ok(end);
        }
    }
}

/// The rest of the connection sequence for RDS AAD Auth: the connector asks for the assertion
/// when the server's nonce arrives; everything else is the usual sequence.
fn finalize_entra(mut connector: ClientConnector, framed: &mut TlsFramed, login: &crate::entra::EntraLogin) -> Result<ironrdp_connector::ConnectionResult, String> {
    let fail = |e: ironrdp_connector::ConnectorError| explain_entra(&chain(&e));
    let mut buf = ironrdp_core::WriteBuf::new();
    loop {
        if connector.should_perform_multitransport() {
            buf.clear();
            let written = connector.skip_multitransport(&mut buf).map_err(fail)?;
            if written.size().is_some() {
                framed.write_all(buf.filled()).map_err(|e| e.to_string())?;
            }
            continue;
        }
        if let Some(nonce) = connector.entra_server_nonce().map(str::to_owned) {
            let assertion = login.key.assertion(login, &nonce)?;
            buf.clear();
            let written = connector.submit_entra_assertion(&assertion, &mut buf).map_err(fail)?;
            if let Some(n) = written.size() {
                // The host expects the assertion in one TLS record.
                framed.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            }
            buf.clear();
            continue;
        }
        ironrdp_blocking::single_sequence_step(framed, &mut connector, &mut buf).map_err(fail)?;
        if let Some(outcome) = connector.state.take_outcome() {
            return outcome.into_connected().map_err(fail);
        }
    }
}

fn explain_entra(error: &str) -> String {
    format!("Signing in with Microsoft Entra ID failed: {error}")
}

type TlsFramed = ironrdp_blocking::Framed<rustls::StreamOwned<rustls::ClientConnection, Pipe>>;

/// Sends responses and copies decoded regions to the shared screen. `Some`: the session ended.
fn apply(framed: &mut TlsFramed, image: &DecodedImage, shared: &Shared, wake: &Wake, outputs: Vec<ActiveStageOutput>) -> Result<Option<Option<String>>, String> {
    let mut painted = false;
    for out in outputs {
        match out {
            ActiveStageOutput::ResponseFrame(frame) => {
                if !frame.is_empty() {
                    framed.write_all(&frame).map_err(|e| format!("The connection to the remote desktop failed: {e}"))?;
                }
            }
            ActiveStageOutput::GraphicsUpdate(region) => {
                copy(image, &region, &mut lock(&shared.screen));
                painted = true;
            }
            ActiveStageOutput::Terminate(reason) => return Ok(Some(Some(format!("The remote desktop ended the session: {reason}.")))),
            ActiveStageOutput::DeactivateAll => {
                return Ok(Some(Some("The remote desktop restarted its display (another sign-in took the session, or it changed size). Connect again.".into())));
            }
            _ => {}
        }
    }
    if painted {
        wake();
    }
    Ok(None)
}

/// Copies `region` of the decoded image into the screen, opaque.
fn copy(image: &DecodedImage, region: &InclusiveRectangle, screen: &mut crate::Screen) {
    if screen.width != image.width() || screen.height != image.height() {
        screen.reset(image.width(), image.height());
    }
    let right = region.right.min(image.width().saturating_sub(1));
    let bottom = region.bottom.min(image.height().saturating_sub(1));
    if region.left > right || region.top > bottom {
        return;
    }
    let stride = image.stride();
    let row = usize::from(screen.width) * 4;
    let (x0, x1) = (usize::from(region.left) * 4, (usize::from(right) + 1) * 4);
    let data = image.data();
    for y in usize::from(region.top)..=usize::from(bottom) {
        let src = &data[y * stride + x0..y * stride + x1];
        let dst = &mut screen.rgba[y * row + x0..y * row + x1];
        dst.copy_from_slice(src);
        for px in dst.as_chunks_mut::<4>().0 {
            px[3] = 0xff;
        }
    }
    screen.mark(Rect { left: region.left, top: region.top, right: right + 1, bottom: bottom + 1 });
}

fn encode(keys: &mut Database, inputs: &[Input]) -> Vec<ironrdp_pdu::input::fast_path::FastPathInputEvent> {
    let mut events = Vec::new();
    for input in inputs {
        let op = match *input {
            Input::Move { x, y } => Operation::MouseMove(MousePosition { x, y }),
            Input::Button { button, down } => {
                let b = match button {
                    Button::Left => ironrdp_input::MouseButton::Left,
                    Button::Middle => ironrdp_input::MouseButton::Middle,
                    Button::Right => ironrdp_input::MouseButton::Right,
                    Button::Back => ironrdp_input::MouseButton::X1,
                    Button::Forward => ironrdp_input::MouseButton::X2,
                };
                if down { Operation::MouseButtonPressed(b) } else { Operation::MouseButtonReleased(b) }
            }
            Input::Wheel { vertical, units } => Operation::WheelRotations(WheelRotations { is_vertical: vertical, rotation_units: units }),
            Input::Key { scancode, down } => {
                let code = Scancode::from_u16(scancode);
                if down { Operation::KeyPressed(code) } else { Operation::KeyReleased(code) }
            }
            Input::ReleaseAll => {
                events.extend(keys.release_all());
                continue;
            }
        };
        events.extend(keys.apply([op]));
    }
    events
}

/// An error and its causes, one after another.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(e) = source {
        let next = e.to_string();
        if !text.contains(&next) {
            text.push_str(": ");
            text.push_str(&next);
        }
        source = e.source();
    }
    text
}

/// The connector's errors, in words the user can act on.
fn explain(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("logon") || lower.contains("credential") || lower.contains("sec_e_") || lower.contains("credssp") || lower.contains("ntlm") {
        format!("Signing in to the remote desktop failed. Check the user name and password (an Entra ID account is AzureAD\\you@example.com). Details: {error}")
    } else {
        format!("The remote desktop refused the connection: {error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_is_copied_opaque_and_marked() {
        let mut image = DecodedImage::new(PixelFormat::RgbA32, 4, 3);
        let mut screen = crate::Screen::default();
        screen.reset(4, 3);
        screen.take_dirty();
        copy(&image, &InclusiveRectangle { left: 1, top: 1, right: 2, bottom: 9 }, &mut screen);
        assert_eq!(screen.take_dirty(), Some(Rect { left: 1, top: 1, right: 3, bottom: 3 }));
        assert!(screen.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 0xff));
        // A size change resets the screen.
        image = DecodedImage::new(PixelFormat::RgbA32, 8, 2);
        copy(&image, &InclusiveRectangle { left: 0, top: 0, right: 0, bottom: 0 }, &mut screen);
        assert_eq!((screen.width, screen.height, screen.rgba.len()), (8, 2, 64));
    }

    #[test]
    fn released_input_leaves_nothing_pressed() {
        let mut keys = Database::new();
        let pressed = encode(&mut keys, &[Input::Key { scancode: 0x1e, down: true }, Input::Button { button: Button::Left, down: true }]);
        assert_eq!(pressed.len(), 2);
        let released = encode(&mut keys, &[Input::ReleaseAll]);
        assert_eq!(released.len(), 2);
        assert!(encode(&mut keys, &[Input::ReleaseAll]).is_empty());
    }
}
