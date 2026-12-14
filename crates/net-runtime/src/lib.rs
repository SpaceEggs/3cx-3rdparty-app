#![forbid(unsafe_code)]
//! One SBC reference connection. No automatic reconnect or application-tunnel fallback.
mod tls;
pub use tls::Identity;

use core_account::{SecretString, StagedImport};
use core_sip::{Credentials, Message, RegistrationEvent as Action, RegistrationMachine};
use core_transport::{
    adapter::SbcReferenceAdapter,
    framing::{Frame, FrameDecoder, Tag},
    sbc::{self, Phase, SbcConfig, Session, DEFAULT_BUILD},
};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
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

fn prelude(session: &mut Session<'_>, socket: &mut TcpStream, frames: [Frame; 2]) -> Result<()> {
    for frame in frames {
        send(socket, frame)?
    }
    // Never consume bytes from the next protocol when switching to TLS.
    let mut decoder = FrameDecoder::new(5);
    for size in [8, 9] {
        let mut buf = [0; 9];
        socket.read_exact(&mut buf[..size])?;
        let frame = decoder
            .feed(&buf[..size])
            .ok()
            .and_then(|mut v| v.pop())
            .ok_or(Error::Prelude)?;
        session.prelude(&frame).map_err(|_| Error::Prelude)?;
    }
    Ok(())
}

/// The stop flag requests a Contact-specific deregistration, including during renewal.
pub fn probe(
    account: &StagedImport,
    config: SbcConfig,
    identity: Identity,
    renewals: u32,
    stop: &AtomicBool,
    mut report: impl FnMut(Event),
) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let domain = config.pbx_sip_ip.clone();
    let port = config.local_sip_port;
    let mut adapter = SbcReferenceAdapter::new(config);
    let peer = adapter
        .endpoint()
        .to_socket_addrs()
        .map_err(|_| Error::Endpoint)?
        .find(SocketAddr::is_ipv4)
        .ok_or(Error::Endpoint)?;
    let mut tcp = TcpStream::connect_timeout(&peer, LIMIT).map_err(|_| Error::Connect)?;
    report(Event::Connected);
    tcp.set_read_timeout(Some(LIMIT))?;
    tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
    tcp.set_nodelay(true)?;
    let SocketAddr::V4(local) = tcp.local_addr()? else {
        return Err(Error::Endpoint);
    };
    let secrets = account.secrets();
    let mut sip = RegistrationMachine::new(
        &domain,
        &account.preview().extension,
        SocketAddr::new((*local.ip()).into(), port),
        Credentials {
            auth_id: SecretString::new(secrets.auth_id.expose_secret().into()),
            auth_pass: SecretString::new(secrets.auth_pass.expose_secret().into()),
        },
    )?;
    let host = adapter.endpoint().0.to_owned();
    let (mut session, frames) = adapter
        .start(*local.ip(), DEFAULT_BUILD)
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
    let mut stream = tls.stream;
    stream
        .sock
        .set_read_timeout(Some(Duration::from_millis(50)))?;
    for frame in frames {
        send(&mut stream, frame)?
    }
    let udp = UdpSocket::bind((*local.ip(), 0))
        .and_then(|u| {
            u.connect(peer)?;
            u.set_nonblocking(true)?;
            Ok(u)
        })
        .ok();
    let mut tunnel = Tunnel {
        session,
        stream,
        udp,
        challenge_until: None,
        udp_blocked: false,
        decoder: FrameDecoder::new(u16::MAX.into()),
        start: Instant::now(),
        report,
    };
    let seconds = account
        .settings()
        .registration_time
        .map_or(120, |s| s.get());
    tunnel.run(&mut sip, seconds, renewals, stop)
}

struct Tunnel<'a, F> {
    session: Session<'a>,
    stream: tls::Stream,
    udp: Option<UdpSocket>,
    challenge_until: Option<Duration>,
    udp_blocked: bool,
    decoder: FrameDecoder,
    start: Instant,
    report: F,
}
impl<F: FnMut(Event)> Tunnel<'_, F> {
    fn write(&mut self, frame: Frame) -> Result<()> {
        send(&mut self.stream, frame)?;
        self.session.note_activity(self.start.elapsed());
        Ok(())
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
        if frame.tag() == Tag::Sip0 && self.session.phase() == Phase::Ready {
            self.session.note_activity(now);
            let msg = Message::from_frame(&frame)?;
            if let Some(reply) = msg.keepalive_reply()? {
                self.write(reply.frame()?)?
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
            let bytes = self.session.pending_datagram().ok_or(Error::Control)?;
            if self
                .udp
                .as_ref()
                .is_some_and(|s| s.send(bytes).ok() == Some(bytes.len()))
            {
                self.challenge_until = Some(now + Duration::from_secs(3));
            } else {
                self.blocked()
            }
        }
        Ok(Action::Ignored)
    }
    fn run(
        &mut self,
        sip: &mut RegistrationMachine,
        seconds: u32,
        mut remaining: u32,
        stop: &AtomicBool,
    ) -> Result<()> {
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
            let action = match stage {
                Stage::Auth | Stage::Activation(_) if stopping => return Err(Error::Cancelled),
                Stage::Register | Stage::Online
                    if stopping
                        || timeout
                        || (remaining == 0 && matches!(stage, Stage::Online)) =>
                {
                    if timeout {
                        failure = Some(Error::Timeout)
                    }
                    stage = Stage::Logout;
                    (self.report)(Event::Deregistering);
                    sip.deregister()?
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
                    self.write(msg.frame()?)?;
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
                    return failure.map_or(Ok(()), Err);
                }
                Action::Reconfigure => return Err(Error::Reconfigure),
                Action::Failed(code) => return Err(Error::Rejected(code)),
                Action::Expired => return Err(Error::Expired),
                Action::Ignored => {}
            }
        }
    }
}
