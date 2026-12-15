//! The session's thread: IronRDP's blocking connection sequence, then the active session.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_connector::connection_activation::{ConnectionActivationFactory, ConnectionActivationState};
use ironrdp_connector::sspi::NetworkRequest;
use ironrdp_connector::sspi::network_client::NetworkClient;
use ironrdp_connector::{BitmapConfig, ClientConnector, Config, ConnectorError, ConnectorErrorKind, Credentials as RdpCredentials, DesktopSize, Sequence as _};
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_displaycontrol::pdu::{DisplayControlCapabilities, DisplayControlMonitorLayout, MonitorLayoutEntry};
use ironrdp_dvc::DrdynvcClient;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::{Database, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType, MultiTransportFlags};
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::rdp::capability_sets::{MajorPlatformType, RailSupportLevel, client_codecs_capabilities};
use ironrdp_pdu::rdp::client_info::PerformanceFlags;
use ironrdp_pdu::rdp::headers::ShareDataPdu;
use ironrdp_pdu::rdp::suppress_output::SuppressOutputPdu;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};

use crate::relay::{RelayEndpoint, ReassemblyGuard};
use crate::touch::Touch;
use crate::{Button, Control, ControlQueue, Failure, Input, Method, Options, Rect, Shared, Status, ToWorker, Wake, lock};

// A text commit can arrive all at once, unlike physical typing. Bound the input bursts
// delivered to the remote application. Each scalar, even a surrogate pair, fits within one PDU.
const TEXT_BATCH_CHARS: usize = 12;
const TEXT_BATCH_GAP: Duration = Duration::from_millis(16);

/// The stream under TLS: tunnel bytes in through a channel, bytes out through another.
pub(crate) struct Pipe {
    from_session: Mutex<Receiver<ToWorker>>,
    to_session: Sender<Vec<u8>>,
    shared: Arc<Shared>,
    wake: Wake,
    pending: Vec<u8>,
    pos: usize,
    eof: bool,
    /// Once connected, a control (input, resize, visibility) arriving while a read waits
    /// interrupts it (`WouldBlock`), so the thread can act on it. The framer keeps a partial PDU
    /// across the interruption. Off while a sequence (reactivation) must read whole PDUs.
    interruptible: bool,
    controls: ControlQueue,
    resize_at: Option<Instant>,
    text_at: Instant,
}

impl Pipe {
    pub(crate) fn new(from_session: Receiver<ToWorker>, to_session: Sender<Vec<u8>>, shared: Arc<Shared>, wake: Wake) -> Self {
        Self { from_session: Mutex::new(from_session), to_session, shared, wake, pending: Vec::new(), pos: 0, eof: false, interruptible: false, controls: ControlQueue::new(), resize_at: None, text_at: Instant::now() }
    }

    fn text_deadline(&self) -> Option<Instant> {
        matches!(self.controls.front(), Some(Control::Text { .. })).then_some(self.text_at)
    }

    fn control_ready(&self) -> bool {
        !self.controls.is_empty() && self.text_deadline().is_none_or(|at| at <= Instant::now())
    }

    fn control(&mut self) -> Option<Control> {
        if self.control_ready() {
            self.controls.pop_front()
        } else {
            None
        }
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
                if self.pos == self.pending.len() {
                    // The caller grants credit back from `take_consumed`: tell it, even when the
                    // bytes are only part of a PDU, or a sender out of credit would stall.
                    (self.wake)();
                }
                return Ok(n);
            }
            if self.eof {
                return Ok(0);
            }
            if self.interruptible && self.control_ready() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            // Wake for the next text batch or an unanswered layout even on a quiet desktop.
            let wake_at = self.text_deadline().into_iter().chain(self.resize_at).min();
            let rx = self.from_session.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = if self.interruptible && let Some(at) = wake_at {
                match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err(io::ErrorKind::WouldBlock.into()),
                    other => other.ok(),
                }
            } else {
                rx.recv().ok()
            };
            match next {
                Some(ToWorker::Data(bytes)) => {
                    self.pending = bytes;
                    self.pos = 0;
                }
                Some(ToWorker::Eof) | None => self.eof = true,
                Some(ToWorker::Close) => return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "closed")),
                Some(ToWorker::Control(c)) => self.controls.push_back(c),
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

/// Kerberos would need its KDC reached through the target (P699); for now NLA signs in with NTLM.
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

fn config(options: &Options, method: &mut Method) -> Config {
    let (username, password, domain) = match method {
        Method::Password(c) => {
            let (user, domain) = c.split();
            (user, std::mem::take(&mut c.password), domain)
        }
        Method::Entra(_) | Method::RemoteScreen | Method::Inspect(_) => (String::new(), String::new(), None),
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
        desktop_scale_factor: options.scale.filter(|s| (100..=500).contains(s)).unwrap_or(0),
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        // Exactly one method is offered (P691): the probe said which the server accepts.
        enable_tls: matches!(method, Method::RemoteScreen | Method::Inspect(crate::SecurityProtocol::Tls)),
        enable_credssp: matches!(method, Method::Password(_) | Method::Inspect(crate::SecurityProtocol::Nla)),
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
        timezone_info: crate::time_zone::rdp_time_zone(options.time_zone.as_ref(), chrono::Utc::now()),
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: false,
        // Advertise UDP multitransport as mstsc and FreeRDP do, then decline the server's
        // Initiate Multitransport Request (both sign-in paths call `skip_multitransport`), so
        // the session stays on TCP and no UDP socket is opened. Without this block Windows
        // fails, instead of queueing, a dynamic-channel write that falls inside a
        // Deactivation-Reactivation and closes that channel for the rest of the session.
        multitransport_flags: Some(MultiTransportFlags::TRANSPORT_TYPE_UDP_FECR),
        support_dyn_vc_gfx_protocol: false,
    }
}

/// What the active stage needs to know to send and to reactivate.
struct Activation {
    factory: ConnectionActivationFactory,
    io_channel_id: u16,
    user_channel_id: u16,
    width: u16,
    height: u16,
    refresh_rect: bool,
    suppress_output: bool,
}

/// Connects, then runs the session until it ends. `Ok(reason)`: it ended; `None` when closed.
pub(crate) fn run(options: &Options, mut method: Method, pipe: Pipe, shared: &Arc<Shared>, wake: &Wake, relay: Option<RelayEndpoint>) -> Result<Option<Failure>, Failure> {
    let mut framed = ironrdp_blocking::Framed::new(pipe);
    let relay = relay.map(Arc::new);
    let mut channels = DrdynvcClient::new()
        // A reused processor retains the previous channel's capabilities across Close.
        .with_dynamic_channel_factory(ironrdp_displaycontrol::CHANNEL_NAME, || DisplayControlClient::new(|_| Ok(Vec::new())))
        .with_dynamic_channel(Touch::client());
    if let Some(endpoint) = &relay {
        channels = endpoint.register(channels, wake.clone());
    }
    // The connector only reports this address to the server; the stream is the tunnel's.
    let mut connector = ClientConnector::new(config(options, &mut method), SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .with_static_channel(channels);
    if matches!(method, Method::Entra(_) | Method::Inspect(crate::SecurityProtocol::Entra)) {
        connector = connector.with_entra_auth();
    }
    let should_upgrade = ironrdp_blocking::connect_begin(&mut framed, &mut connector).map_err(|e| failure(&e))?;
    let pipe = framed.into_inner_no_leftover();
    let (tls, public_key, certificate) = crate::tls::upgrade(pipe, &options.server_name, options.certificate.as_deref())?;
    if matches!(method, Method::Inspect(_)) {
        let name = tls.conn.peer_certificates().and_then(|chain| chain.first()).and_then(|cert| crate::tls::common_name(cert.as_ref()));
        *lock(&shared.status) = Status::Inspected { sha256: certificate, name };
        return Ok(None);
    }
    let upgraded = ironrdp_blocking::mark_as_upgraded(should_upgrade, &mut connector);
    let mut framed = ironrdp_blocking::Framed::new(tls);
    let connected = match &method {
        Method::Inspect(_) => unreachable!("inspection stops after TLS"),
        Method::Entra(login) => finalize_entra(connector, &mut framed, login)?,
        Method::Password(_) | Method::RemoteScreen => ironrdp_blocking::connect_finalize(upgraded, connector, &mut framed, &mut NoNetwork, options.server_name.clone().into(), public_key, None)
            .and_then(ironrdp_connector::ConnectionOutcome::into_connected)
            .map_err(|e| failure(&e))?,
    };
    drop(method);

    let mut activation = Activation {
        factory: connected.activation_factory.clone(),
        io_channel_id: connected.io_channel_id,
        user_channel_id: connected.user_channel_id,
        width: connected.desktop_size.width,
        height: connected.desktop_size.height,
        refresh_rect: connected.refresh_rect_support,
        suppress_output: connected.suppress_output_support,
    };
    let mut image = DecodedImage::new(PixelFormat::RgbA32, activation.width, activation.height);
    lock(&shared.screen).reset(activation.width, activation.height);
    let mut guard = relay.as_ref().and_then(|endpoint| {
        let id = connected.static_channels.get_channel_id_by_type::<DrdynvcClient>()?;
        Some(ReassemblyGuard::new(id, endpoint.clone()))
    });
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
    let mut signed_in = false;
    let mut fingers = Touch::new();
    let mut resize = Resize::default();
    let mut resizable = stage.display_control_ready().unwrap_or(false);
    let mut touch = fingers.available();
    let publish = |a: &Activation, signed_in, resizable, touch| {
        *lock(&shared.status) = Status::Connected { width: a.width, height: a.height, certificate: certificate.clone(), resizable, touch, signed_in };
        wake();
    };
    publish(&activation, signed_in, resizable, touch);
    let mut keys = Database::new();
    framed.get_inner_mut().0.sock.interruptible = true;

    loop {
        let mut changed = false;
        match framed.read_pdu() {
            Ok((action, payload)) => {
                if let Some(guard) = &mut guard && guard.check(&stage, action, &payload)? {
                    send_relay(&mut framed, &mut stage, &guard.endpoint)?;
                }
                let outputs = stage.process(&mut image, action, &payload, framed.last_read_at()).map_err(|e| Failure::Other(format!("The remote desktop sent something unreadable: {e}")))?;
                match apply(&mut framed, &image, shared, wake, outputs)? {
                    Step::Continue { logon } => {
                        if logon && !signed_in {
                            signed_in = true;
                            changed = true;
                        }
                    }
                    Step::End(reason) => return Ok(Some(reason)),
                    Step::Reactivate => {
                        reactivate(&mut framed, &mut stage, &mut activation)?;
                        if image.width() != activation.width || image.height() != activation.height {
                            image = DecodedImage::new(PixelFormat::RgbA32, activation.width, activation.height);
                            lock(&shared.screen).reset(activation.width, activation.height);
                        }
                        changed = true;
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Some(Failure::ConnectionLost)),
            Err(e) => return Err(Failure::Other(format!("The connection to the remote desktop failed: {e}"))),
        }
        // Dynamic channels can open after the first frames, or go away again.
        let caps = stage.display_control_capabilities();
        let can_resize = caps.is_some();
        let pending = fingers.channel(stage.rdpei_input_state());
        let can_touch = fingers.available();
        if changed || resizable != can_resize || touch != can_touch {
            resizable = can_resize;
            touch = can_touch;
            publish(&activation, signed_in, resizable, touch);
        }
        if let Some(event) = pending {
            send_touch(&mut framed, &mut stage, event)?;
        }
        // Keep frames in order with keys, mouse events and Release All.
        while let Some(control) = framed.get_inner_mut().0.sock.control() {
            let text_batch = matches!(&control, Control::Text { .. });
            let events = match control {
                Control::Input(input, source) => {
                    let position = match &input {
                        Input::Move { x, y } => Some([*x, *y]),
                        Input::Touch { contacts } => contacts.last().map(|c| [c.x, c.y]),
                        _ => None,
                    };
                    if let Some(point) = position {
                        lock(&shared.screen).pointer.local(source, point, std::time::Instant::now());
                        wake();
                    }
                    if let Some(event) = fingers.input(&input) {
                        send_touch(&mut framed, &mut stage, event)?;
                    }
                    encode(&mut keys, &[input])
                }
                Control::Text { text, offset } => {
                    let (size, events) = encode_text(&mut keys, &text[offset..]);
                    let pipe = &mut framed.get_inner_mut().0.sock;
                    let offset = offset + size;
                    if offset < text.len() {
                        pipe.controls.push_front(Control::Text { text, offset });
                    }
                    events
                }
                Control::Resize { width, height, scale } => {
                    resize.request(width, height, scale)?;
                    continue;
                }
                Control::Relay => {
                    if let Some(endpoint) = &relay {
                        send_relay(&mut framed, &mut stage, endpoint)?;
                    }
                    continue;
                }
                Control::Visible(visible) => {
                    show(&mut framed, &stage, &activation, visible)?;
                    continue;
                }
            };
            let outputs = stage.process_fastpath_input(&mut image, &events).map_err(|e| Failure::Other(format!("Input could not be sent: {e}")))?;
            if let Step::End(reason) = apply(&mut framed, &image, shared, wake, outputs)? {
                return Ok(Some(reason));
            }
            if text_batch {
                framed.get_inner_mut().0.sock.text_at = Instant::now() + TEXT_BATCH_GAP;
            }
        }
        let current = (u32::from(activation.width), u32::from(activation.height));
        if let Some(layout) = resize.poll(Instant::now(), current, caps.as_ref())?
            && let Some(frame) = stage.encode_monitor_layout(&layout)
        {
            let frame = frame.map_err(|e| Failure::Other(format!("The resize could not be sent: {e}")))?;
            framed.write_all(&frame).map_err(|e| Failure::Other(format!("The connection to the remote desktop failed: {e}")))?;
        }
        framed.get_inner_mut().0.sock.resize_at = resize.deadline.filter(|_| resizable);
    }
}

fn send_relay(framed: &mut TlsFramed, stage: &mut ActiveStage, endpoint: &RelayEndpoint) -> Result<(), Failure> {
    endpoint.drain(stage, |frame| framed.write_all(frame).map_err(|_| Failure::ConnectionLost))
}

fn send_touch(framed: &mut TlsFramed, stage: &mut ActiveStage, event: ironrdp_rdpei::pdu::TouchEventPdu) -> Result<(), Failure> {
    if let Some(frame) = stage.encode_rdpei_touch(event) {
        let frame = frame.map_err(|e| Failure::Other(format!("Touch could not be sent: {e}")))?;
        framed.write_all(&frame).map_err(|e| Failure::Other(format!("The connection to the remote desktop failed: {e}")))?;
    }
    Ok(())
}

/// Windows can advertise Display Control but ignore a layout during reconnect.
/// This is idempotent desired display state (invariant 10). Only resend if the actual
/// activation still disagrees at the deadline, and only for the latest request.
#[derive(Default)]
struct Resize {
    requested: Option<DisplayControlMonitorLayout>,
    deadline: Option<Instant>,
    sent: usize,
}

impl Resize {
    fn request(&mut self, width: u16, height: u16, scale: Option<u32>) -> Result<(), Failure> {
        let (w, h) = MonitorLayoutEntry::adjust_display_size(u32::from(width), u32::from(height));
        let layout = DisplayControlMonitorLayout::new_single_primary_monitor(w, h, scale.filter(|s| (100..=500).contains(s)), None)
            .map_err(|e| Failure::Other(format!("The resize could not be sent: {e}")))?;
        *self = Self { requested: Some(layout), ..Self::default() };
        Ok(())
    }

    fn poll(&mut self, now: Instant, current: (u32, u32), caps: Option<&DisplayControlCapabilities>) -> Result<Option<DisplayControlMonitorLayout>, Failure> {
        let (Some(layout), Some(caps)) = (&self.requested, caps) else { return Ok(None) };
        if self.deadline.is_some_and(|at| now < at) {
            return Ok(None);
        }
        // Compare with the dimensions going on the wire, including the server's area limit.
        let layout = layout.fit_to_capabilities(caps).map_err(|e| Failure::Other(format!("The resize could not be sent: {e}")))?;
        // Always send once, even for a scale-only change.
        if self.sent > 0 && layout.desktop_size() == current {
            *self = Self::default();
            return Ok(None);
        }
        self.deadline = [500, 1000, 2000].get(self.sent).map(|ms| now + Duration::from_millis(*ms));
        self.sent += 1;
        if self.deadline.is_none() {
            self.requested = None;
        }
        Ok(Some(layout))
    }
}

/// Suppress Output while nobody looks; on return, a full redraw.
fn show(framed: &mut TlsFramed, stage: &ActiveStage, a: &Activation, visible: bool) -> Result<(), Failure> {
    let io = |e: io::Error| Failure::Other(format!("The connection to the remote desktop failed: {e}"));
    if visible {
        let frames = stage.request_full_redraw(a.width.max(1), a.height.max(1), a.refresh_rect, a.suppress_output).map_err(|e| Failure::Other(e.to_string()))?;
        for f in frames {
            framed.write_all(&f).map_err(io)?;
        }
    } else if a.suppress_output {
        let mut buf = ironrdp_core::WriteBuf::new();
        stage.encode_static(&mut buf, ShareDataPdu::SuppressOutput(SuppressOutputPdu { desktop_rect: None })).map_err(|e| Failure::Other(e.to_string()))?;
        framed.write_all(buf.filled()).map_err(io)?;
    }
    Ok(())
}

/// The Deactivation–Reactivation sequence (MS-RDPBCGR 1.3.1.3): the server resent its
/// capabilities (after the logon screen, a resize, a session switch); the session continues.
fn reactivate(framed: &mut TlsFramed, stage: &mut ActiveStage, a: &mut Activation) -> Result<(), Failure> {
    framed.get_inner_mut().0.sock.interruptible = false;
    let mut sequence = a.factory.create();
    let mut buf = ironrdp_core::WriteBuf::new();
    let finalized = loop {
        if let ConnectionActivationState::Finalized { desktop_size, share_id, static_channel_chunk_size, enable_server_pointer, pointer_software_rendering, refresh_rect_support, suppress_output_support, .. } =
            sequence.connection_activation_state()
        {
            break (desktop_size, share_id, static_channel_chunk_size, enable_server_pointer, pointer_software_rendering, refresh_rect_support, suppress_output_support);
        }
        if matches!(sequence.connection_activation_state(), ConnectionActivationState::Redirected { .. }) {
            return Err(Failure::Other("The remote desktop redirected the connection to another server, which HIRD does not follow yet.".into()));
        }
        buf.clear();
        let written = match sequence.next_pdu_hint() {
            Some(hint) => {
                let pdu = framed.read_by_hint(hint).map_err(|e| if e.kind() == io::ErrorKind::UnexpectedEof { Failure::ConnectionLost } else { Failure::Other(format!("Reactivating the remote desktop failed: {e}")) })?;
                sequence.step(&pdu, framed.last_read_at(), &mut buf).map_err(|e| failure(&e))?
            }
            None => sequence.step_no_input(&mut buf).map_err(|e| failure(&e))?,
        };
        if let Some(n) = written.size() {
            framed.write_all(&buf[..n]).map_err(|e| Failure::Other(format!("The connection to the remote desktop failed: {e}")))?;
        }
    };
    let (size, share_id, chunk, pointer, software, refresh, suppress) = finalized;
    if !stage.reactivate(a.io_channel_id, a.user_channel_id, share_id, pointer, software, chunk) {
        return Err(Failure::Other("The remote desktop reactivated with an invalid channel size.".into()));
    }
    a.width = size.width;
    a.height = size.height;
    a.refresh_rect = refresh;
    a.suppress_output = suppress;
    framed.get_inner_mut().0.sock.interruptible = true;
    Ok(())
}

/// The rest of the connection sequence for RDS AAD Auth: the connector asks for the assertion
/// when the server's nonce arrives; everything else is the usual sequence.
fn finalize_entra(mut connector: ClientConnector, framed: &mut TlsFramed, login: &crate::entra::EntraLogin) -> Result<ironrdp_connector::ConnectionResult, Failure> {
    let io = |e: io::Error| Failure::Other(format!("The connection to the remote desktop failed: {e}"));
    let mut buf = ironrdp_core::WriteBuf::new();
    loop {
        if connector.should_perform_multitransport() {
            buf.clear();
            let written = connector.skip_multitransport(&mut buf).map_err(|e| failure(&e))?;
            if written.size().is_some() {
                framed.write_all(buf.filled()).map_err(io)?;
            }
            continue;
        }
        if let Some(nonce) = connector.entra_server_nonce().map(str::to_owned) {
            let assertion = login.key.assertion(login, &nonce).map_err(Failure::Other)?;
            buf.clear();
            let written = connector.submit_entra_assertion(&assertion, &mut buf).map_err(|e| failure(&e))?;
            if let Some(n) = written.size() {
                // The host expects the assertion in one TLS record.
                framed.write_all(&buf[..n]).map_err(io)?;
            }
            buf.clear();
            continue;
        }
        ironrdp_blocking::single_sequence_step(framed, &mut connector, &mut buf).map_err(|e| failure(&e))?;
        if let Some(outcome) = connector.state.take_outcome() {
            return outcome.into_connected().map_err(|e| failure(&e));
        }
    }
}

type TlsFramed = ironrdp_blocking::Framed<rustls::StreamOwned<rustls::ClientConnection, Pipe>>;

enum Step {
    Continue { logon: bool },
    Reactivate,
    End(Failure),
}

/// Sends responses and copies decoded regions to the shared screen.
fn apply(framed: &mut TlsFramed, image: &DecodedImage, shared: &Shared, wake: &Wake, outputs: Vec<ActiveStageOutput>) -> Result<Step, Failure> {
    let mut painted = false;
    // On a cache hit IronRDP emits Hidden immediately followed by Bitmap.
    // Publish just the final shape, even if the hub reads during this batch.
    let mut shape = None;
    let mut logon = false;
    let mut step = None;
    for out in outputs {
        match out {
            ActiveStageOutput::ResponseFrame(frame) => {
                if !frame.is_empty() {
                    framed.write_all(&frame).map_err(|e| Failure::Other(format!("The connection to the remote desktop failed: {e}")))?;
                }
            }
            ActiveStageOutput::GraphicsUpdate(region) => {
                copy(image, &region, &mut lock(&shared.screen));
                painted = true;
            }
            ActiveStageOutput::PointerPosition { x, y } => {
                lock(&shared.screen).pointer.server([x, y], std::time::Instant::now());
                painted = true;
            }
            ActiveStageOutput::PointerBitmap(b) => shape = Some(crate::Shape::Bitmap(b)),
            ActiveStageOutput::PointerDefault => shape = Some(crate::Shape::Arrow),
            ActiveStageOutput::PointerHidden => shape = Some(crate::Shape::Hidden),
            ActiveStageOutput::SaveSessionInfo { logon_complete, .. } => logon |= logon_complete,
            ActiveStageOutput::Terminate(reason) => step = Some(Step::End(Failure::Ended { reason: reason.description() })),
            ActiveStageOutput::DeactivateAll => step = step.or(Some(Step::Reactivate)),
            _ => {}
        }
    }
    if let Some(shape) = shape {
        let mut screen = lock(&shared.screen);
        match shape {
            crate::Shape::Bitmap(b) => screen.pointer.bitmap(b),
            other => screen.pointer.cursor.shape = other,
        }
        painted = true;
    }
    if painted {
        wake();
    }
    Ok(step.unwrap_or(Step::Continue { logon }))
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

fn encode_text(keys: &mut Database, text: &str) -> (usize, Vec<FastPathInputEvent>) {
    let end = text.char_indices().nth(TEXT_BATCH_CHARS).map_or(text.len(), |(i, _)| i);
    let ops = text[..end].chars().flat_map(|c| {
        [Operation::UnicodeKeyPressed(c), Operation::UnicodeKeyReleased(c)]
    });
    (end, keys.apply(ops).into_vec())
}

fn encode(keys: &mut Database, inputs: &[Input]) -> Vec<FastPathInputEvent> {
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
            Input::Unicode { character, down } => {
                if down { Operation::UnicodeKeyPressed(character) } else { Operation::UnicodeKeyReleased(character) }
            }
            Input::Touch { .. } | Input::Text(_) => continue,
            Input::ReleaseAll => {
                events.extend(keys.release_all());
                continue;
            }
        };
        events.extend(keys.apply([op]));
    }
    events
}

/// The connector's typed errors as [`Failure`] values (P694); text only for the rest.
pub(crate) fn failure(error: &ConnectorError) -> Failure {
    match error.kind() {
        ConnectorErrorKind::Negotiation(n) => Failure::Negotiation { code: u32::from((*n).code()) },
        ConnectorErrorKind::AccessDenied => Failure::SignInRefused,
        ConnectorErrorKind::Credssp(e) => credssp_failure(e),
        ConnectorErrorKind::EntraAuth(hresult) => Failure::Entra { hresult: *hresult },
        _ => Failure::Other(chain(error)),
    }
}

/// CredSSP's SSPI error and the server's NTSTATUS (MS-CSSP `errorCode`), as a [`Failure`].
fn credssp_failure(e: &ironrdp_connector::sspi::Error) -> Failure {
    const LOGON_FAILURE: u32 = 0xC000_006D;
    const WRONG_PASSWORD: u32 = 0xC000_006A;
    const NO_SUCH_USER: u32 = 0xC000_0064;
    const PASSWORD_EXPIRED: u32 = 0xC000_0071;
    const PASSWORD_MUST_CHANGE: u32 = 0xC000_0224;
    const ACCOUNT_RESTRICTION: u32 = 0xC000_006E;
    const ACCOUNT_DISABLED: u32 = 0xC000_0072;
    const LOGON_TYPE_NOT_GRANTED: u32 = 0xC000_015B;
    const ACCOUNT_LOCKED_OUT: u32 = 0xC000_0234;
    let nstatus = e.nstatus.map(|n| n.0);
    match nstatus {
        Some(LOGON_FAILURE | WRONG_PASSWORD | NO_SUCH_USER) => Failure::SignInRefused,
        Some(PASSWORD_EXPIRED | PASSWORD_MUST_CHANGE) => Failure::PasswordExpired,
        Some(n @ (ACCOUNT_RESTRICTION | ACCOUNT_DISABLED | LOGON_TYPE_NOT_GRANTED | ACCOUNT_LOCKED_OUT)) => Failure::AccountRestricted { nstatus: n },
        _ if e.error_type == ironrdp_connector::sspi::ErrorKind::LogonDenied => Failure::SignInRefused,
        _ => Failure::Credssp { status: e.error_type as u32, nstatus, message: e.description.clone() },
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_waits_for_caps_and_checks_the_reactivated_size() {
        let mut resize = Resize::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let old = (1280, 800);
        let caps = DisplayControlCapabilities::single_monitor();
        let ready = Some(&caps);
        resize.request(1025, 768, None).unwrap();
        assert!(resize.poll(at(0), old, None).unwrap().is_none());
        assert_eq!(resize.poll(at(10), old, ready).unwrap().unwrap().desktop_size(), (1024, 768));
        // The server stays at the old size and closes the channel before the check.
        assert!(resize.poll(at(509), old, ready).unwrap().is_none());
        assert!(resize.poll(at(510), old, None).unwrap().is_none());
        assert!(resize.poll(at(600), old, ready).unwrap().is_some());
        assert!(resize.poll(at(1599), old, ready).unwrap().is_none());
        assert!(resize.poll(at(1600), (1024, 768), ready).unwrap().is_none());
        assert!(resize.deadline.is_none());
        assert!(resize.poll(at(5000), old, ready).unwrap().is_none());
    }

    #[test]
    fn a_layout_fitted_to_the_server_area_is_already_applied() {
        let caps = DisplayControlCapabilities::single_monitor();
        let mut resize = Resize::default();
        let now = Instant::now();
        resize.request(7680, 4800, None).unwrap();
        let actual = resize.poll(now, (1280, 800), Some(&caps)).unwrap().unwrap().desktop_size();
        assert_ne!(actual, (7680, 4800));
        assert!(resize.poll(now + Duration::from_secs(1), actual, Some(&caps)).unwrap().is_none());
        assert!(resize.deadline.is_none());
    }

    #[test]
    fn latest_resize_wins_and_a_silent_server_gets_a_bounded_number_of_layouts() {
        let mut resize = Resize::default();
        let start = Instant::now();
        let caps = DisplayControlCapabilities::single_monitor();
        let poll = |r: &mut Resize, ms| r.poll(start + Duration::from_millis(ms), (1280, 800), Some(&caps)).unwrap();
        resize.request(1024, 768, None).unwrap();
        assert!(poll(&mut resize, 0).is_some());
        resize.request(1280, 800, Some(200)).unwrap();
        let scale = poll(&mut resize, 10).unwrap();
        assert_eq!(scale.monitors()[0].desktop_scale_factor(), Some(200));
        assert!(poll(&mut resize, 510).is_none());
        resize.request(1152, 864, None).unwrap();
        for ms in [600, 1100, 2100, 4100] {
            assert_eq!(poll(&mut resize, ms).unwrap().desktop_size(), (1152, 864));
        }
        assert!(resize.deadline.is_none());
        assert!(poll(&mut resize, 10000).is_none());
    }

    #[test]
    fn inspection_reads_the_selected_protocols_certificate_before_authentication() {
        use crate::{SecurityProtocol, Session};
        use ironrdp_pdu::{nego, x224::X224};
        use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
        use std::net::{TcpListener, TcpStream};

        for (method, offered, selected, name) in [
            (SecurityProtocol::Nla, nego::SecurityProtocol::HYBRID | nego::SecurityProtocol::HYBRID_EX, nego::SecurityProtocol::HYBRID_EX, "computer.test"),
            (SecurityProtocol::Entra, nego::SecurityProtocol::RDSAAD, nego::SecurityProtocol::RDSAAD, "device.test"),
            (SecurityProtocol::Tls, nego::SecurityProtocol::SSL, nego::SecurityProtocol::SSL, "screen.test"),
        ] {
            let cert = rcgen::generate_simple_self_signed([name.to_owned()]).unwrap();
            let sha256 = crate::tls::fingerprint(cert.cert.der().as_ref());
            let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions().unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.cert.der().clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der())))
                .unwrap();
            // The inspection closes as soon as TLS finishes. Avoid unread post-handshake
            // tickets producing a TCP reset when the test bridge is dropped.
            config.send_tls13_tickets = 0;

            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let mut socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            socket.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
            let server = std::thread::spawn(move || {
                let mut framed = ironrdp_blocking::Framed::new(peer);
                let (_, request) = framed.read_pdu().unwrap();
                let X224(request) = ironrdp_core::decode::<X224<nego::ConnectionRequest>>(&request).unwrap();
                assert_eq!(request.protocol, offered);
                let confirm = X224(nego::ConnectionConfirm::Response {
                    flags: nego::ResponseFlags::EXTENDED_CLIENT_DATA_SUPPORTED, protocol: selected,
                });
                framed.write_all(&ironrdp_core::encode_vec(&confirm).unwrap()).unwrap();
                let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(Arc::new(config)).unwrap(), framed.into_inner_no_leftover());
                while tls.conn.is_handshaking() {
                    tls.conn.complete_io(&mut tls.sock).unwrap();
                }
                // Dropping the bridge closes TCP without a TLS close-notify. No auth or GCC
                // application bytes are expected after the inspection handshake.
                match tls.read(&mut [0; 1]) {
                    Ok(0) => {}
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {}
                    result => panic!("unexpected application data after certificate inspection: {result:?}"),
                }
            });

            let options = Options { server_name: name.into(), width: 800, height: 600, client_name: "test".into(), certificate: None, scale: None, time_zone: None };
            let session = Session::start(options, Method::Inspect(method), Arc::new(|| {}));
            let started = Instant::now();
            let mut buf = [0; 4096];
            let status = loop {
                for bytes in session.take_outgoing() {
                    socket.write_all(&bytes).unwrap();
                }
                let status = session.status();
                if !matches!(status, Status::Connecting) {
                    break status;
                }
                assert!(started.elapsed() < Duration::from_secs(5), "inspection did not finish");
                match socket.read(&mut buf) {
                    Ok(0) => session.end_of_stream(),
                    Ok(n) => session.feed(buf[..n].to_vec()),
                    Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
                    Err(e) => panic!("loopback TLS: {e}"),
                }
            };
            for bytes in session.take_outgoing() {
                socket.write_all(&bytes).unwrap();
            }
            drop(socket);
            server.join().unwrap();
            assert!(matches!(status, Status::Inspected { sha256: seen, .. } if seen == sha256));
        }
    }

    #[test]
    fn advertises_udp_multitransport_in_the_gcc_request() {
        use ironrdp_connector::Sequence as _;
        use ironrdp_pdu::{mcs::ConnectInitial, nego, x224::{X224, X224Data}};
        let options = Options { server_name: "test".into(), width: 800, height: 600, client_name: "test".into(), certificate: None, scale: None, time_zone: None };
        let cfg = config(&options, &mut Method::RemoteScreen);
        assert_eq!(cfg.multitransport_flags, Some(MultiTransportFlags::TRANSPORT_TYPE_UDP_FECR));
        let mut connector = ClientConnector::new(cfg, SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
        let mut buf = ironrdp_core::WriteBuf::new();
        connector.step_no_input(&mut buf).unwrap();
        buf.clear();
        let confirm = ironrdp_core::encode_vec(&X224(nego::ConnectionConfirm::Response {
            flags: nego::ResponseFlags::EXTENDED_CLIENT_DATA_SUPPORTED,
            protocol: nego::SecurityProtocol::SSL,
        }))
        .unwrap();
        connector.step(&confirm, None, &mut buf).unwrap();
        connector.mark_security_upgrade_as_done();
        buf.clear();
        let written = connector.step_no_input(&mut buf).unwrap();
        let n = written.size().unwrap();
        let X224(data) = ironrdp_core::decode::<X224<X224Data<'_>>>(&buf[..n]).unwrap();
        let gcc = ironrdp_core::decode::<ConnectInitial>(&data.data).unwrap().conference_create_request.into_gcc_blocks();
        assert_eq!(gcc.multi_transport_channel.map(|m| m.flags), Some(MultiTransportFlags::TRANSPORT_TYPE_UDP_FECR));
        assert!(gcc.message_channel.is_some());
    }

    #[test]
    fn declines_the_servers_multitransport_request() {
        use ironrdp_connector::ClientConnectorState;
        use ironrdp_pdu::rdp::headers::{BasicSecurityHeader, BasicSecurityHeaderFlags};
        use ironrdp_pdu::rdp::multitransport::{MultitransportRequestPdu, MultitransportResponsePdu, RequestedProtocol};
        use ironrdp_pdu::{mcs::SendDataRequest, x224::X224};
        let options = Options { server_name: "test".into(), width: 800, height: 600, client_name: "test".into(), certificate: None, scale: None, time_zone: None };
        let mut connector = ClientConnector::new(config(&options, &mut Method::RemoteScreen), SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
        connector.state = ClientConnectorState::MultitransportPending {
            io_channel_id: 1003,
            user_channel_id: 1007,
            message_channel_id: Some(1008),
            request: MultitransportRequestPdu {
                security_header: BasicSecurityHeader { flags: BasicSecurityHeaderFlags::TRANSPORT_REQ },
                request_id: 7,
                requested_protocol: RequestedProtocol::UdpFecR,
                security_cookie: [0; 16],
            },
            requests_seen: 1,
            soft_sync: false,
        };
        // Both sign-in paths (connect_finalize and finalize_entra) take this branch.
        assert!(connector.should_perform_multitransport());
        let mut buf = ironrdp_core::WriteBuf::new();
        let n = connector.skip_multitransport(&mut buf).unwrap().size().unwrap();
        let X224(request) = ironrdp_core::decode::<X224<SendDataRequest<'_>>>(&buf[..n]).unwrap();
        assert_eq!(request.channel_id, 1008);
        let response = ironrdp_core::decode::<MultitransportResponsePdu>(&request.user_data).unwrap();
        assert_eq!(response.request_id, 7);
        assert_eq!(response.hr_response, MultitransportResponsePdu::E_ABORT);
        assert!(!connector.should_perform_multitransport());
    }

    #[test]
    fn client_info_contains_the_viewer_time_zone() {
        use ironrdp_connector::{ClientConnectorState, Sequence as _};
        use ironrdp_pdu::{mcs::SendDataRequest, rdp::ClientInfoPdu, x224::X224};

        let mut options = Options {
            server_name: "test".into(), width: 800, height: 600, client_name: "test".into(),
            certificate: None, scale: None, time_zone: None,
        };
        for (zone, bias) in [(None, 0), (Some(-180), 180), (Some(345), -345)] {
            options.time_zone = zone.map(|offset_minutes| crate::ViewerTimeZone { iana: None, offset_minutes });
            let cfg = config(&options, &mut Method::RemoteScreen);
            let mut connector = ClientConnector::new(cfg, SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
            connector.state = ClientConnectorState::SecureSettingsExchange {
                io_channel_id: 1003,
                user_channel_id: 1007,
            };
            let mut buf = ironrdp_core::WriteBuf::new();
            let n = connector.step_no_input(&mut buf).unwrap().size().unwrap();
            let X224(request) = ironrdp_core::decode::<X224<SendDataRequest<'_>>>(&buf[..n]).unwrap();
            let pdu = ironrdp_core::decode::<ClientInfoPdu>(&request.user_data).unwrap();
            let tz = pdu.client_info.extra_info.optional_data.timezone().unwrap();
            assert_eq!(tz.bias, bias);
            assert!(tz.standard_date.0.is_none());
            assert!(tz.daylight_date.0.is_none());
        }
    }

    #[test]
    fn desktop_asks_for_separate_cursor_updates() {
        let options = Options { server_name: "test".into(), width: 800, height: 600, client_name: "test".into(), certificate: None, scale: None, time_zone: None };
        let cfg = config(&options, &mut Method::RemoteScreen);
        assert!(cfg.enable_server_pointer);
        assert!(!cfg.pointer_software_rendering);
    }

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
    fn text_wait_leaves_the_wire_readable_and_keeps_later_input_in_order() {
        let (inbound, from_session) = std::sync::mpsc::channel();
        let (to_session, _outbound) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared {
            screen: Mutex::new(crate::Screen::default()),
            status: Mutex::new(Status::Connecting),
            consumed: 0.into(),
            closing: false.into(),
        });
        let mut pipe = Pipe::new(from_session, to_session, shared, Arc::new(|| {}));
        pipe.interruptible = true;
        pipe.text_at = Instant::now() + Duration::from_secs(60);
        let text = Control::Text { text: "続き".into(), offset: 0 };
        let release = Control::Input(Input::ReleaseAll, None);
        pipe.controls.push_back(text.clone());
        pipe.controls.push_back(release.clone());
        assert_eq!(pipe.control(), None);
        inbound.send(ToWorker::Data(vec![42])).unwrap();
        let mut byte = [0];
        pipe.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [42]);

        pipe.text_at = Instant::now();
        assert_eq!(pipe.read(&mut byte).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(pipe.control(), Some(text));
        assert_eq!(pipe.control(), Some(release));
    }

    #[test]
    fn long_text_batches_keep_make_break_pairs_and_utf16_in_order() {
        use ironrdp_pdu::input::fast_path::KeyboardFlags;

        let text = format!("{}😀😀e\u{301}漢ç", "a".repeat(TEXT_BATCH_CHARS - 1));
        let mut remaining = text.as_str();
        let mut keys = Database::new();
        let mut received = Vec::new();
        let mut batch_lengths = Vec::new();
        while !remaining.is_empty() {
            let (end, events) = encode_text(&mut keys, remaining);
            batch_lengths.push(remaining[..end].chars().count());
            for event in events {
                let FastPathInputEvent::UnicodeKeyboardEvent(flags, unit) = event else {
                    panic!("expected a Unicode event");
                };
                received.push((flags, unit));
            }
            remaining = &remaining[end..];
        }
        let expected: Vec<_> = text.chars().flat_map(|c| {
            let mut buffer = [0; 2];
            let units = c.encode_utf16(&mut buffer);
            units.iter().map(|&unit| (KeyboardFlags::empty(), unit))
                .chain(units.iter().map(|&unit| (KeyboardFlags::RELEASE, unit)))
                .collect::<Vec<_>>()
        }).collect();
        assert_eq!(batch_lengths, [TEXT_BATCH_CHARS, 5]);
        assert_eq!(received, expected);
        assert!(keys.release_all().is_empty());
    }

    #[test]
    fn text_goes_as_unicode_key_events() {
        let mut keys = Database::new();
        let events = encode(&mut keys, &[Input::Unicode { character: 'ç', down: true }, Input::Unicode { character: 'ç', down: false }]);
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| matches!(e, ironrdp_pdu::input::fast_path::FastPathInputEvent::UnicodeKeyboardEvent(_, 0xE7))));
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

    #[test]
    fn typed_connector_errors_stay_typed() {
        let denied = ConnectorError::new("CredSSP", ConnectorErrorKind::AccessDenied);
        assert_eq!(failure(&denied), Failure::SignInRefused);
        let entra = ConnectorError::new("EntraAuth", ConnectorErrorKind::EntraAuth(0x8007_0005));
        assert_eq!(failure(&entra), Failure::Entra { hresult: 0x8007_0005 });
        let logon = ironrdp_connector::sspi::Error::new(ironrdp_connector::sspi::ErrorKind::LogonDenied, "bad");
        assert_eq!(failure(&ConnectorError::new("CredSSP", ConnectorErrorKind::Credssp(logon))), Failure::SignInRefused);
        let ntlm = ironrdp_connector::sspi::Error::new(ironrdp_connector::sspi::ErrorKind::UnsupportedFunction, "no NTLM");
        assert!(matches!(failure(&ConnectorError::new("CredSSP", ConnectorErrorKind::Credssp(ntlm))), Failure::Credssp { status: 0x8009_0302, nstatus: None, .. }));
        // As a Windows 11 server answered a wrong password on 2026-12-12: SEC_E_INVALID_TOKEN
        // carrying the server's STATUS_LOGON_FAILURE.
        let status = |n: u32| ironrdp_connector::sspi::Error::new_with_nstatus(ironrdp_connector::sspi::ErrorKind::InvalidToken, "CredSSP server returned an error status", ironrdp_connector::sspi::credssp::NStatusCode(n));
        assert_eq!(credssp_failure(&status(0xC000_006D)), Failure::SignInRefused);
        assert_eq!(credssp_failure(&status(0xC000_0224)), Failure::PasswordExpired);
        assert_eq!(credssp_failure(&status(0xC000_015B)), Failure::AccountRestricted { nstatus: 0xC000_015B });
    }
}
