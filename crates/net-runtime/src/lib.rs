#![forbid(unsafe_code)]
//! One AppTunnel or SBC connection. Never switch modes on failure.
mod call;
pub mod myphone;
pub mod session;
#[cfg(unix)]
pub mod wake;
pub use session::{LiveSession, SessionCommand, SessionUpdate};
pub mod call_control;
#[cfg(test)]
mod loopback;
mod tls;
pub use call::{CallPlan, CallSummary};
pub use call_control::{IncomingAction, IncomingPlan};
pub use tls::{parse_server_pin, Identity};

use core_account::{SecretString, StagedImport};
use core_sip::{Credentials, Message, RegistrationEvent as Action, RegistrationMachine};
use core_transport::{
    adapter::{AppTunnelAdapter, SbcReferenceAdapter},
    framing::{Frame, FrameDecoder, Tag},
    sbc::{self, AppTunnelConfig, Phase, SbcConfig, Session, DEFAULT_BUILD},
};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Identity,
    Endpoint,
    Connect,
    Prelude,
    Certificate,
    Tls,
    Control,
    Timeout,
    Sip,
    Reconfigure,
    Rejected(u16),
    Expired,
    Cancelled,
}
type Result<T> = std::result::Result<T, Error>;
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Control
    }
}
impl From<core_sip::Error> for Error {
    fn from(_: core_sip::Error) -> Self {
        Self::Sip
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Event {
    Connected,
    PreludeAccepted,
    TlsVerified,
    Ready,
    UdpActive,
    UdpBlocked,
    Registering,
    Registered,
    Calling,
    Ringing,
    WaitingIncoming,
    IncomingRinging,
    Answered,
    MediaAudible,
    Held,
    Resumed,
    HangingUp,
    CallEnded,
    Renewed,
    Deregistering,
    Offline,
}

const LIMIT: Duration = Duration::from_secs(10);
fn send(stream: &mut impl Write, frame: Frame) -> Result<()> {
    stream.write_all(frame.wire())?;
    stream.flush()?;
    Ok(())
}

#[cfg(unix)]
use std::os::fd::AsFd as SocketHandle;
#[cfg(not(unix))]
trait SocketHandle {}
#[cfg(not(unix))]
impl<T> SocketHandle for T {}
trait Control: Read + Write + SocketHandle {
    fn timeout(&self, limit: Duration) -> io::Result<()>;
}
impl Control for TcpStream {
    fn timeout(&self, limit: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(limit))
    }
}
trait Datagram: SocketHandle {
    fn send(&self, data: &[u8]) -> io::Result<usize>;
    fn recv(&self, data: &mut [u8]) -> io::Result<usize>;
}
impl Datagram for UdpSocket {
    fn send(&self, data: &[u8]) -> io::Result<usize> {
        UdpSocket::send(self, data)
    }
    fn recv(&self, data: &mut [u8]) -> io::Result<usize> {
        UdpSocket::recv(self, data)
    }
}
fn prelude(session: &mut Session<'_>, socket: &mut impl Control, frames: [Frame; 2]) -> Result<()> {
    for frame in frames {
        send(socket, frame)?
    }
    // Never consume bytes from the next protocol when switching to TLS.
    read_prelude(session, socket)
}

fn read_prelude(session: &mut Session<'_>, socket: &mut impl Read) -> Result<()> {
    let mut payload = Zeroizing::new([0; 512]);
    for _ in 0..4 {
        let mut header = [0; 4];
        socket.read_exact(&mut header).map_err(|_| Error::Prelude)?;
        let len = u16::from_le_bytes([header[0], header[1]]);
        let inv = u16::from_le_bytes([header[2], header[3]]);
        if len ^ inv != u16::MAX || !(4..=512).contains(&len) {
            return Err(Error::Prelude);
        }
        let buf = &mut payload[..usize::from(len)];
        socket.read_exact(buf).map_err(|_| Error::Prelude)?;
        let frame = Frame::encode(buf).map_err(|_| Error::Prelude)?;
        session.prelude(&frame).map_err(|_| Error::Prelude)?;
        if session.phase() == Phase::Tls {
            return Ok(());
        }
    }
    Err(Error::Prelude)
}

enum Adapter {
    App(AppTunnelAdapter),
    Sbc(SbcReferenceAdapter),
}

/// Probe an independently provisioned SBC reference bridge.
pub fn probe(
    account: &StagedImport,
    config: SbcConfig,
    identity: Identity,
    renewals: u32,
    stop: &AtomicBool,
    report: impl FnMut(Event),
) -> Result<()> {
    run_with(
        account,
        Some(config),
        identity,
        renewals,
        None,
        stop,
        report,
        connect,
    )
    .map(|_| ())
}

/// Use only the staged extension's tunnel configuration and the deployment identity.
pub fn probe_app_tunnel(
    account: &StagedImport,
    identity: Identity,
    renewals: u32,
    stop: &AtomicBool,
    report: impl FnMut(Event),
) -> Result<()> {
    run_with(
        account, None, identity, renewals, None, stop, report, connect,
    )
    .map(|_| ())
}

/// Register via AppTunnel, place one outbound voice call over TLS RTP0, hang up, and deregister.
pub fn probe_call_app_tunnel(
    account: &StagedImport,
    identity: Identity,
    plan: &CallPlan,
    stop: &AtomicBool,
    report: impl FnMut(Event),
) -> Result<CallSummary> {
    run_with(
        account,
        None,
        identity,
        0,
        Some(plan),
        stop,
        report,
        connect,
    )?
    .ok_or(Error::Control)
}

/// Register via AppTunnel, wait for one incoming INVITE, answer/reject, and deregister.
pub fn probe_incoming_app_tunnel(
    account: &StagedImport,
    identity: Identity,
    plan: &IncomingPlan,
    stop: &AtomicBool,
    report: impl FnMut(Event),
) -> Result<Option<CallSummary>> {
    run_with_action(
        account,
        None,
        identity,
        0,
        SessionAction::Incoming(plan),
        stop,
        report,
        connect,
    )
}

enum SessionAction<'a> {
    Live(&'a mut session::Driver),
    None,
    Outbound(&'a CallPlan),
    Incoming(&'a IncomingPlan),
}
pub fn probe_call_sbc(
    account: &StagedImport,
    config: SbcConfig,
    identity: Identity,
    plan: &CallPlan,
    stop: &AtomicBool,
    report: impl FnMut(Event),
) -> Result<CallSummary> {
    run_with(
        account,
        Some(config),
        identity,
        0,
        Some(plan),
        stop,
        report,
        connect,
    )?
    .ok_or(Error::Control)
}

fn connect(endpoint: (&str, u16)) -> Result<(Ipv4Addr, TcpStream, Option<UdpSocket>)> {
    let peer = endpoint
        .to_socket_addrs()
        .map_err(|_| Error::Endpoint)?
        .find(SocketAddr::is_ipv4)
        .ok_or(Error::Endpoint)?;
    let tcp = TcpStream::connect_timeout(&peer, LIMIT).map_err(|_| Error::Connect)?;
    tcp.set_read_timeout(Some(LIMIT))?;
    tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
    tcp.set_nodelay(true)?;
    let SocketAddr::V4(local) = tcp.local_addr()? else {
        return Err(Error::Endpoint);
    };
    let udp = UdpSocket::bind((*local.ip(), 0))
        .and_then(|u| {
            u.connect(peer)?;
            u.set_nonblocking(true)?;
            Ok(u)
        })
        .ok();
    Ok((*local.ip(), tcp, udp))
}

/// The stop flag requests a Contact-specific deregistration, including during renewal.
#[allow(clippy::too_many_arguments)]
fn run_with<C: Control, U: Datagram>(
    account: &StagedImport,
    config: Option<SbcConfig>,
    identity: Identity,
    renewals: u32,
    call: Option<&CallPlan>,
    stop: &AtomicBool,
    report: impl FnMut(Event),
    open: impl FnOnce((&str, u16)) -> Result<(Ipv4Addr, C, Option<U>)>,
) -> Result<Option<CallSummary>> {
    let action = match call {
        Some(plan) => SessionAction::Outbound(plan),
        None => SessionAction::None,
    };
    run_with_action(
        account, config, identity, renewals, action, stop, report, open,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_with_action<C: Control, U: Datagram>(
    account: &StagedImport,
    config: Option<SbcConfig>,
    identity: Identity,
    renewals: u32,
    session_action: SessionAction<'_>,
    stop: &AtomicBool,
    mut report: impl FnMut(Event),
    open: impl FnOnce((&str, u16)) -> Result<(Ipv4Addr, C, Option<U>)>,
) -> Result<Option<CallSummary>> {
    if stop.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let (domain, port, mut adapter) = match config {
        Some(c) => (
            c.pbx_sip_ip.clone(),
            c.local_sip_port,
            Adapter::Sbc(SbcReferenceAdapter::new(c)),
        ),
        None => {
            let c = AppTunnelConfig::try_from(account).map_err(|_| Error::Reconfigure)?;
            (
                c.pbx_sip_ip.clone(),
                c.pbx_sip_port,
                Adapter::App(AppTunnelAdapter::new(c)),
            )
        }
    };
    let endpoint = match &adapter {
        Adapter::Sbc(a) => a.endpoint(),
        Adapter::App(a) => a.endpoint(),
    };
    let host = endpoint.0.to_owned();
    let (local, mut tcp, udp) = open(endpoint)?;
    report(Event::Connected);
    let secrets = account.secrets();
    let call_creds = Credentials {
        auth_id: SecretString::new(secrets.auth_id.expose_secret().into()),
        auth_pass: SecretString::new(secrets.auth_pass.expose_secret().into()),
    };
    let mut sip = RegistrationMachine::new(
        &domain,
        &account.preview().extension,
        SocketAddr::new(local.into(), port),
        Credentials {
            auth_id: SecretString::new(secrets.auth_id.expose_secret().into()),
            auth_pass: SecretString::new(secrets.auth_pass.expose_secret().into()),
        },
    )?;
    let (mut session, frames) = match &mut adapter {
        Adapter::App(a) => a.start(local),
        Adapter::Sbc(a) => a.start(local, DEFAULT_BUILD),
    }
    .map_err(|_| Error::Prelude)?;
    prelude(&mut session, &mut tcp, frames).map_err(|_| Error::Prelude)?;
    report(Event::PreludeAccepted);
    let mut tls = identity.connect(&host, tcp)?;
    let frames = session
        .handshake(&mut tls, Duration::ZERO)
        .map_err(|e| match e {
            sbc::Error::CertificateInvalid => Error::Certificate,
            _ => Error::Tls,
        })?;
    report(Event::TlsVerified);
    let stream = tls.stream;
    stream.sock.timeout(Duration::from_millis(50))?;
    let mut tunnel = Tunnel {
        session,
        stream,
        udp,
        local_ip: local,
        sip_port: port,
        challenge_until: None,
        udp_blocked: false,
        decoder: FrameDecoder::new(u16::MAX.into()),
        start: Instant::now(),
        report,
    };
    tunnel.send_pending();
    for frame in frames {
        tunnel.write(frame)?
    }
    let seconds = account
        .settings()
        .registration_time
        .map_or(120, |s| s.get());
    tunnel.run(
        &mut sip,
        seconds,
        renewals,
        (account, domain.as_str(), port, local, &call_creds),
        session_action,
        stop,
    )
}

struct Tunnel<'a, F, C: Control, U> {
    session: Session<'a>,
    stream: tls::Stream<C>,
    udp: Option<U>,
    local_ip: Ipv4Addr,
    sip_port: u16,
    challenge_until: Option<Duration>,
    udp_blocked: bool,
    decoder: FrameDecoder,
    start: Instant,
    report: F,
}
impl<F: FnMut(Event), C: Control, U: Datagram> Tunnel<'_, F, C, U> {
    fn write(&mut self, frame: Frame) -> Result<()> {
        send(&mut self.stream, frame)?;
        self.session.note_activity(self.start.elapsed());
        Ok(())
    }
    /// Send a SIP message over the 3CX tunnel.
    ///
    /// 3CX Bridge pops the top `Via` from every SIP response received from a
    /// tunnel (expecting the client-side tunnel proxy's own `Via` hop above the
    /// PBX's `Via`). Prepending our local tunnel hop on responses guarantees
    /// `Bridge.cpp` pops our hop and preserves the PBX's `Via` verbatim.
    fn write_sip(&mut self, msg: Message) -> Result<()> {
        let frame = if msg.status().is_some() {
            msg.prepend_via(format!(
                "SIP/2.0/UDP {}:{};branch=z9hG4bK-tunnel;rport",
                self.local_ip, self.sip_port
            ))?
            .frame()?
        } else {
            msg.frame()?
        };
        self.write(frame)
    }
    fn blocked(&mut self) {
        self.challenge_until = None;
        self.session.udp_blocked();
        if !self.udp_blocked {
            self.udp_blocked = true;
            (self.report)(Event::UdpBlocked);
        }
    }
    fn poll_udp(&mut self, buf: &mut [u8]) {
        if self
            .challenge_until
            .is_some_and(|t| self.start.elapsed() >= t)
        {
            self.blocked()
        }
        if self.challenge_until.is_none() && !self.session.udp_active() {
            return;
        }
        let Some(socket) = &self.udp else { return };
        for _ in 0..16 {
            let n = match socket.recv(buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => return self.blocked(),
            };
            match self.session.udp(&buf[..n]) {
                Ok(Some(reply)) => {
                    if socket.send(reply).is_err() {
                        return self.blocked();
                    }
                }
                Ok(None) => {
                    self.challenge_until = None;
                    self.udp_blocked = false;
                    (self.report)(Event::UdpActive)
                }
                Err(_) => continue,
            }
        }
    }
    fn dispatch(&mut self, frame: Frame, sip: &mut RegistrationMachine) -> Result<Action> {
        let now = self.start.elapsed();
        if frame.tag() == Tag::Rtp0 && self.session.phase() == Phase::Ready {
            self.session.note_activity(now);
            return Ok(Action::Ignored);
        }
        if frame.tag() == Tag::Sip0 && self.session.phase() == Phase::Ready {
            self.session.note_activity(now);
            let msg = Message::from_frame(&frame)?;
            if let Some(reply) = msg.keepalive_reply()? {
                self.write_sip(reply)?
            }
            return Ok(sip.receive(&msg, now.as_millis() as u64)?);
        }
        let challenge = frame.tag() == Tag::Apdu;
        if let Some(reply) = self
            .session
            .control(frame, now)
            .map_err(|_| Error::Control)?
        {
            self.write(reply)?
        }
        if challenge {
            self.send_pending();
        }
        Ok(Action::Ignored)
    }
    fn send_pending(&mut self) {
        let Some(bytes) = self.session.pending_datagram() else {
            return;
        };
        if self
            .udp
            .as_ref()
            .is_some_and(|s| s.send(bytes).ok() == Some(bytes.len()))
        {
            self.challenge_until = Some(self.start.elapsed() + Duration::from_secs(3));
        } else {
            self.blocked()
        }
    }
    #[allow(clippy::type_complexity)]
    fn run(
        &mut self,
        sip: &mut RegistrationMachine,
        seconds: u32,
        mut remaining: u32,
        ctx: (&StagedImport, &str, u16, Ipv4Addr, &Credentials),
        mut pending_action: SessionAction<'_>,
        stop: &AtomicBool,
    ) -> Result<Option<CallSummary>> {
        enum Stage {
            Auth,
            Activation(Duration),
            Register,
            Online,
            Logout,
        }
        let mut stage = Stage::Auth;
        let mut deadline = Some(LIMIT);
        let mut failure = None;
        let mut summary = None;
        let mut buf = Zeroizing::new(vec![0; 65536]);
        let mut queue = std::collections::VecDeque::new();
        loop {
            let now = self.start.elapsed();
            self.poll_udp(&mut buf);
            if let Some(frame) = self.session.keepalive(now) {
                self.write(frame)?
            }
            let stopping = stop.load(Ordering::Relaxed);
            let timeout = deadline.is_some_and(|t| now >= t);
            let has_action = !matches!(pending_action, SessionAction::None);
            let action = match stage {
                Stage::Auth | Stage::Activation(_) if stopping => return Err(Error::Cancelled),
                Stage::Register | Stage::Online
                    if stopping
                        || timeout
                        || (remaining == 0 && !has_action && matches!(stage, Stage::Online)) =>
                {
                    if timeout {
                        failure = Some(Error::Timeout)
                    }
                    stage = Stage::Logout;
                    (self.report)(Event::Deregistering);
                    sip.deregister()?
                }
                Stage::Online if has_action => {
                    let (account, domain, port, local, creds) = ctx;
                    match std::mem::replace(&mut pending_action, SessionAction::None) {
                        SessionAction::Outbound(plan) => {
                            match self.run_call(
                                account, domain, port, local, creds, plan, stop, &mut buf,
                                &mut queue,
                            ) {
                                Ok(s) => summary = Some(s),
                                Err(e) => failure = Some(e),
                            }
                        }
                        SessionAction::Incoming(plan) => {
                            match self.run_incoming(
                                account, port, local, plan, stop, &mut buf, &mut queue,
                            ) {
                                Ok(s) => summary = s,
                                Err(e) => failure = Some(e),
                            }
                        }
                        SessionAction::Live(driver) => {
                            driver.online(self, sip, ctx, &mut buf, &mut queue)?;
                        }
                        SessionAction::None => {}
                    }
                    continue;
                }
                _ if timeout => return Err(Error::Timeout),
                Stage::Auth if self.session.phase() == Phase::Ready => {
                    (self.report)(Event::Ready);
                    stage = Stage::Activation(now + Duration::from_secs(3));
                    deadline = None;
                    continue;
                }
                Stage::Activation(end) if self.session.udp_active() || now >= end => {
                    if !self.session.udp_active() {
                        self.blocked()
                    }
                    (self.report)(Event::Registering);
                    stage = Stage::Register;
                    sip.register(seconds)?
                }
                _ => {
                    let tick = sip.tick(now.as_millis() as u64)?;
                    if tick != Action::Ignored {
                        tick
                    } else if let Some(frame) = queue.pop_front() {
                        self.dispatch(frame, sip)?
                    } else {
                        match self.stream.read(&mut buf) {
                            Ok(0) => return Err(Error::Control),
                            Ok(n) => queue
                                .extend(self.decoder.feed(&buf[..n]).map_err(|_| Error::Control)?),
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                                ) => {}
                            Err(_) => return Err(Error::Control),
                        }
                        continue;
                    }
                }
            };
            match action {
                Action::Send(msg) => {
                    self.write_sip(msg)?;
                    deadline = Some(self.start.elapsed() + LIMIT);
                }
                Action::Online { .. } => {
                    deadline = None;
                    if matches!(stage, Stage::Register) {
                        (self.report)(Event::Registered)
                    } else {
                        remaining -= 1;
                        (self.report)(Event::Renewed)
                    }
                    stage = Stage::Online;
                }
                Action::Offline => {
                    (self.report)(Event::Offline);
                    self.stream.conn.send_close_notify();
                    let _ = self.stream.flush();
                    return failure.map_or(Ok(summary), Err);
                }
                Action::Reconfigure => return Err(Error::Reconfigure),
                Action::Failed(code) => return Err(Error::Rejected(code)),
                Action::Expired => return Err(Error::Expired),
                Action::Ignored => {}
            }
        }
    }
}
