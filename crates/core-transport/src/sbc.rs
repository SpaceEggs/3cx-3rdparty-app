//! AppTunnel and SBC reference protocol. The caller owns TCP, verified TLS and connected UDP sockets.
use crate::{
    framing::{Frame, FrameError, Tag},
    md5,
    tables::*,
};
use core_account::{SecretString, StagedImport};
use std::{collections::BTreeMap, net::Ipv4Addr, time::Duration};
use url::Url;

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Error {
    InvalidConfig,
    MissingEnd,
    Missing(&'static str),
    Invalid(&'static str),
    RandomUnavailable,
    InvalidPrelude,
    UnexpectedMessage,
    CertificateInvalid,
    TlsFailed,
    InvalidChallenge,
    EchoMismatch,
    Closed,
}

pub const APP_TUNNEL_BRIDGE_ID: u32 = 123456;
pub const DEFAULT_TUNNEL_PORT: u16 = 5090;

pub struct AppTunnelConfig {
    pub tunnel_addr: String,
    pub tunnel_port: u16,
    pub pbx_sip_ip: String,
    pub pbx_sip_port: u16,
    pub tunnel_pass: SecretString,
    pub ext_guid: String,
}
impl std::fmt::Debug for AppTunnelConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppTunnelConfig([REDACTED])")
    }
}
impl TryFrom<&StagedImport> for AppTunnelConfig {
    type Error = Error;
    fn try_from(account: &StagedImport) -> Result<Self, Error> {
        let settings = account.settings();
        let host = settings
            .public_addr
            .as_ref()
            .or(settings.local_addr.as_ref())
            .ok_or(Error::Missing("PBX address"))?;
        let pass = account
            .secrets()
            .tunnel_pass
            .as_ref()
            .ok_or(Error::Missing("TunnelPass"))?;
        let guid = account.ext_guid().ok_or(Error::Missing("EXTGUID"))?;
        if !valid_guid(guid) {
            return Err(Error::Invalid("EXTGUID"));
        }
        Ok(Self {
            tunnel_addr: host.clone(),
            tunnel_port: settings
                .tunnel_port
                .map_or(DEFAULT_TUNNEL_PORT, |p| p.get()),
            pbx_sip_ip: host.clone(),
            pbx_sip_port: settings.sip_port.get(),
            tunnel_pass: SecretString::new(pass.expose_secret().into()),
            ext_guid: guid.into(),
        })
    }
}
fn valid_guid(guid: &str) -> bool {
    !guid.is_empty()
        && guid.len() <= 244
        && guid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub struct SbcConfig {
    bridge_id: u32,
    pub password: SecretString,
    pub tunnel_addr: String,
    pub tunnel_port: u16,
    security_mode: u8,
    pub pbx_sip_ip: String,
    pub pbx_sip_port: u16,
    pub local_sip_port: u16,
    pub prov_token: SecretString,
}
impl std::fmt::Debug for SbcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SbcConfig([REDACTED])")
    }
}
impl SbcConfig {
    pub fn bridge_id(&self) -> u32 {
        self.bridge_id
    }
    pub fn security_mode(&self) -> u8 {
        self.security_mode
    }
    pub fn parse(text: &str) -> Result<Self, Error> {
        const END: &str = "# End of 3CX SBC config file";
        if text.len() > 1_048_576 || text.contains('\0') {
            return Err(Error::InvalidConfig);
        }
        let mut lines = text.trim_end().lines().map(str::trim);
        if lines.next_back() != Some(END) {
            return Err(Error::MissingEnd);
        }
        let mut fields = BTreeMap::new();
        let mut bridge = None;
        let mut in_bridge = false;
        for line in lines {
            if line == END {
                return Err(Error::InvalidConfig);
            }
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if line.starts_with('[') {
                let section = line.strip_suffix(']').ok_or(Error::InvalidConfig)?;
                in_bridge = false;
                if let Some(id) = section.strip_prefix("[Bridge/") {
                    if bridge.is_some() {
                        return Err(Error::InvalidConfig);
                    }
                    bridge = Some(id.parse::<u32>().map_err(|_| Error::Invalid("Bridge"))?);
                    in_bridge = true;
                }
                continue;
            }
            let (key, raw_value) = line.split_once('=').ok_or(Error::InvalidConfig)?;
            let key = key.trim();
            if !in_bridge && !matches!(key, "LocalSipPort" | "ProvLink") {
                continue;
            }
            let value = raw_value.split('#').next().unwrap_or(raw_value).trim();
            if fields.insert(key, value).is_some() {
                return Err(Error::InvalidConfig);
            }
        }
        let bridge_id = bridge.ok_or(Error::Missing("Bridge"))?;
        let get = |key: &'static str| {
            fields
                .get(key)
                .copied()
                .filter(|v| !v.is_empty())
                .ok_or(Error::Missing(key))
        };
        let port = |key| {
            get(key)?
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or(Error::Invalid(key))
        };
        if get("ID")?.parse::<u32>() != Ok(bridge_id) {
            return Err(Error::Invalid("ID"));
        }
        if get("SecurityMode")? != "1" {
            return Err(Error::Invalid("SecurityMode"));
        }
        let link = Url::parse(get("ProvLink")?).map_err(|_| Error::Invalid("ProvLink"))?;
        if link.scheme() != "https" || !link.username().is_empty() || link.password().is_some() {
            return Err(Error::Invalid("ProvLink"));
        }
        let token = link
            .path_segments()
            .and_then(|mut s| s.next_back())
            .filter(|s| !s.is_empty())
            .ok_or(Error::Invalid("ProvLink"))?;
        Ok(Self {
            bridge_id,
            password: SecretString::new(get("Password")?.into()),
            tunnel_addr: get("TunnelAddr")?.into(),
            tunnel_port: port("TunnelPort")?,
            security_mode: 1,
            pbx_sip_ip: get("PbxSipIP")?.into(),
            pbx_sip_port: port("PbxSipPort")?,
            local_sip_port: port("LocalSipPort")?,
            prov_token: SecretString::new(token.into()),
        })
    }
}

pub fn ysma_arg(password: &SecretString) -> u32 {
    let mut state = [0xb8, 0x2e, 0x09, 0x2c];
    for byte in password.expose_secret().bytes() {
        for s in &mut state {
            *s = T[(*s ^ byte) as usize];
        }
    }
    u32::from_le_bytes(state)
}

fn random_field(rand1: u32, rand2: u32, arg: u32) -> [u8; 8] {
    let low = (rand1 >> 2) as u8;
    let mix = ((arg.count_ones() << 3) | (low.count_ones() & 7)) as u8;
    let mixed = u32::from_le_bytes([low, mix, !mix, !low]) ^ arg;
    let selector = ((rand2 >> 4) & 7) as usize;
    let mut bits = 0x00008040_00001001u64;
    let mut scatter = |value: u32, table: &[u8], width: usize| {
        for i in 0..width {
            if value & (1 << (width - 1 - i)) != 0 {
                bits |= 1u64 << table[selector * width + i];
            }
        }
    };
    scatter(mixed, &BIG, 32);
    scatter(mix.into(), &SMALL_B, 8);
    scatter(low.into(), &SMALL_A, 8);
    bits |= 1 << if selector & 1 != 0 { 20 } else { 39 };
    bits |= 1 << if selector & 2 != 0 { 45 } else { 52 };
    bits |= 1 << if selector & 4 != 0 { 10 } else { 16 };
    bits |= u64::from(selector.count_ones() & 1) << 63;
    bits.to_le_bytes()
}

pub const DEFAULT_BUILD: [u8; 8] = [0x64, 0, 0, 0x94, 0, 0, 0, 0];
pub struct AppYsma {
    pub random: [u8; 8],
    pub device_id: u32,
    pub local_ip: Ipv4Addr,
    client_id: String,
}
impl AppYsma {
    pub fn fresh(config: &AppTunnelConfig, local_ip: Ipv4Addr) -> Result<Self, Error> {
        if !valid_guid(&config.ext_guid) {
            return Err(Error::Invalid("EXTGUID"));
        }
        if config.tunnel_pass.expose_secret().is_empty() {
            return Err(Error::Missing("TunnelPass"));
        }
        let mut seed = [0; 16];
        getrandom::fill(&mut seed).map_err(|_| Error::RandomUnavailable)?;
        Ok(Self {
            device_id: word(&seed[..4]),
            random: random_field(
                word(&seed[4..8]),
                word(&seed[8..12]),
                ysma_arg(&config.tunnel_pass),
            ),
            local_ip,
            client_id: format!(
                "0-{}_{:08}",
                config.ext_guid,
                word(&seed[12..]) % 100_000_000
            ),
        })
    }
    pub fn client_id(&self) -> &str {
        &self.client_id
    }
    pub fn encode(&self) -> Frame {
        let mut p = zeroize::Zeroizing::new(Vec::with_capacity(45 + self.client_id.len()));
        p.extend_from_slice(b"YSMA");
        p.extend(APP_TUNNEL_BRIDGE_ID.to_le_bytes());
        p.extend(self.random);
        p.extend(self.device_id.to_le_bytes());
        p.extend(self.local_ip.octets());
        p.extend(DEFAULT_BUILD);
        p.extend_from_slice(b"\x09localhost\0");
        p.push(self.client_id.len() as u8);
        p.extend_from_slice(self.client_id.as_bytes());
        p.push(0);
        Frame::encode(&p).expect("bounded ClientTunnel YSMA")
    }
    pub fn decode(p: &[u8]) -> Result<Self, Error> {
        if p.len() < 45
            || &p[..4] != b"YSMA"
            || word(&p[4..8]) != APP_TUNNEL_BRIDGE_ID
            || p[24..32] != DEFAULT_BUILD
            || &p[32..43] != b"\x09localhost\0"
            || p.len() != 45 + usize::from(p[43])
            || p.last() != Some(&0)
        {
            return Err(Error::InvalidPrelude);
        }
        let id = std::str::from_utf8(&p[44..p.len() - 1]).map_err(|_| Error::InvalidPrelude)?;
        let (guid, suffix) = id
            .strip_prefix("0-")
            .and_then(|v| v.split_once('_'))
            .ok_or(Error::InvalidPrelude)?;
        if !valid_guid(guid) || suffix.len() != 8 || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::InvalidPrelude);
        }
        Ok(Self {
            device_id: word(&p[16..20]),
            random: p[8..16].try_into().unwrap(),
            local_ip: Ipv4Addr::new(p[20], p[21], p[22], p[23]),
            client_id: id.into(),
        })
    }
}

pub struct Ysma {
    pub bridge_id: u32,
    pub random: [u8; 8],
    pub device_id: u32,
    pub local_ip: Ipv4Addr,
    pub build: [u8; 8],
    token_hash: [u8; 32],
}
impl Ysma {
    pub fn fresh(config: &SbcConfig, local_ip: Ipv4Addr, build: [u8; 8]) -> Result<Self, Error> {
        let mut seed = [0; 12];
        getrandom::fill(&mut seed).map_err(|_| Error::RandomUnavailable)?;
        Ok(Self {
            bridge_id: config.bridge_id,
            device_id: word(&seed[..4]),
            random: random_field(
                word(&seed[4..8]),
                word(&seed[8..]),
                ysma_arg(&config.password),
            ),
            local_ip,
            build,
            token_hash: md5::hex(config.prov_token.expose_secret().as_bytes()),
        })
    }
    pub fn encode(&self) -> Frame {
        let mut p = [0; 66];
        p[..4].copy_from_slice(b"YSMA");
        p[4..8].copy_from_slice(&self.bridge_id.to_le_bytes());
        p[8..16].copy_from_slice(&self.random);
        p[16..20].copy_from_slice(&self.device_id.to_le_bytes());
        p[20..24].copy_from_slice(&self.local_ip.octets());
        p[24..32].copy_from_slice(&self.build);
        p[32] = 32;
        p[33..65].copy_from_slice(&self.token_hash);
        Frame::encode(&p).unwrap()
    }
    pub fn decode(p: &[u8]) -> Result<Self, Error> {
        if p.len() != 66
            || &p[..4] != b"YSMA"
            || p[32] != 32
            || p[65] != 0
            || !p[33..65]
                .iter()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::InvalidPrelude);
        }
        Ok(Self {
            bridge_id: word(&p[4..8]),
            random: p[8..16].try_into().unwrap(),
            device_id: word(&p[16..20]),
            local_ip: Ipv4Addr::new(p[20], p[21], p[22], p[23]),
            build: p[24..32].try_into().unwrap(),
            token_hash: p[33..65].try_into().unwrap(),
        })
    }
}
fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

pub fn wrap_sip(message: &[u8]) -> Result<Frame, FrameError> {
    Frame::from_parts(b"Sip0", message)
}
pub fn unwrap_sip(frame: &Frame) -> Result<&[u8], FrameError> {
    frame
        .payload()
        .strip_prefix(b"Sip0")
        .ok_or(FrameError::WrongTag)
}

/// 3CX tunnel RTP0 payload layout (verified on 3CX V20 ClientTunnel):
/// `"RTP0"` + `u16 LE (8 + rtp.len())` + `u16 BE dest_port` + `[u8; 4] dest_ipv4` + raw RTP v2 bytes.
pub fn wrap_tunnel_rtp0(dest: std::net::SocketAddrV4, rtp: &[u8]) -> Result<Frame, FrameError> {
    let body_len =
        u16::try_from(8usize.saturating_add(rtp.len())).map_err(|_| FrameError::TooLarge)?;
    let mut body = Vec::with_capacity(usize::from(body_len));
    body.extend_from_slice(&body_len.to_le_bytes());
    body.extend_from_slice(&dest.port().to_be_bytes());
    body.extend_from_slice(&dest.ip().octets());
    body.extend_from_slice(rtp);
    Frame::from_parts(b"RTP0", &body)
}

pub fn unwrap_tunnel_rtp0(payload: &[u8]) -> Result<(std::net::SocketAddrV4, &[u8]), FrameError> {
    let body = payload.strip_prefix(b"RTP0").ok_or(FrameError::WrongTag)?;
    if body.len() < 8 {
        return Err(FrameError::InvalidTag);
    }
    let declared = u16::from_le_bytes([body[0], body[1]]) as usize;
    if declared != body.len() {
        return Err(FrameError::InvalidTag);
    }
    let port = u16::from_be_bytes([body[2], body[3]]);
    let ip = Ipv4Addr::new(body[4], body[5], body[6], body[7]);
    Ok((std::net::SocketAddrV4::new(ip, port), &body[8..]))
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Phase {
    AwaitLapk,
    AwaitSsa,
    Tls,
    AwaitAuth,
    Ready,
    Closed,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum TlsError {
    CertificateInvalid,
    Timeout,
    Handshake,
}

/// Host boundary. Implementations must negotiate TLS 1.3 with the client leaf
/// followed by its CA chain. Require CA trust and enforce any configured pin.
/// Require hostname validation except for directly CA-signed v1 tunnel leaves.
/// Retain the verified stream for all subsequent control frames.
/// A timeout represents one second of polling the same handshake.
pub trait MutualTls {
    fn poll_verified_tls13(&mut self, host: &str) -> Result<(), TlsError>;
}

pub struct Session<'a> {
    host: &'a str,
    phase: Phase,
    challenge_prefix: String,
    peer_flags: u64,
    challenge: Option<Frame>,
    udp_active: bool,
    last_activity: Duration,
}
fn fixed(p: &'static [u8]) -> Frame {
    Frame::encode(p).expect("fixed protocol payload")
}
impl<'a> Session<'a> {
    pub(crate) fn start(
        config: &'a SbcConfig,
        ip: Ipv4Addr,
        build: [u8; 8],
    ) -> Result<(Self, [Frame; 2]), Error> {
        let ysma = Ysma::fresh(config, ip, build)?;
        Ok(Self::begin(
            &config.tunnel_addr,
            format!("APDUsbc.{:08x}$", ysma.device_id),
            ysma.encode(),
        ))
    }
    pub(crate) fn start_app(
        config: &'a AppTunnelConfig,
        ip: Ipv4Addr,
    ) -> Result<(Self, [Frame; 2]), Error> {
        let ysma = AppYsma::fresh(config, ip)?;
        Ok(Self::begin(
            &config.tunnel_addr,
            format!("APDUclnt.{}$", ysma.client_id()),
            ysma.encode(),
        ))
    }
    fn begin(host: &'a str, challenge_prefix: String, hello: Frame) -> (Self, [Frame; 2]) {
        (
            Self {
                host,
                phase: Phase::AwaitLapk,
                challenge_prefix,
                peer_flags: 0,
                challenge: None,
                udp_active: false,
                last_activity: Duration::ZERO,
            },
            [hello, fixed(b"CSR0\x01")],
        )
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    fn accept_challenge(&mut self, frame: Frame) -> Result<(), Error> {
        let valid = frame
            .payload()
            .strip_prefix(self.challenge_prefix.as_bytes())
            .and_then(|b| b.strip_suffix(&[0]))
            .is_some_and(|counter| !counter.is_empty() && counter.iter().all(u8::is_ascii_digit));
        if !valid {
            return self.stop(Error::InvalidChallenge);
        }
        self.udp_active = false;
        self.challenge = Some(frame);
        Ok(())
    }
    pub fn prelude(&mut self, frame: &Frame) -> Result<(), Error> {
        self.phase = match (self.phase, frame.payload()) {
            (Phase::AwaitLapk, b"LAPK") => Phase::AwaitSsa,
            (Phase::AwaitSsa, _) if frame.tag() == Tag::Apdu && self.challenge.is_none() => {
                self.accept_challenge(
                    Frame::encode(frame.payload()).map_err(|_| Error::InvalidPrelude)?,
                )?;
                Phase::AwaitSsa
            }
            (Phase::AwaitSsa, b"SSA0\x01") => Phase::Tls,
            _ => return self.stop(Error::InvalidPrelude),
        };
        Ok(())
    }
    /// Classify EOF, I/O errors or malformed framing before dropping this session.
    /// In particular, EOF immediately after LAPK requires the full cooldown.
    pub fn disconnected(self) -> Error {
        match self.phase {
            Phase::AwaitLapk | Phase::AwaitSsa => Error::InvalidPrelude,
            _ => Error::Closed,
        }
    }
    fn stop<T>(&mut self, error: Error) -> Result<T, Error> {
        self.phase = Phase::Closed;
        self.udp_active = false;
        self.challenge = None;
        Err(error)
    }
    /// On any failure discard the socket. Never fall back to cleartext.
    pub fn handshake(
        &mut self,
        tls: &mut impl MutualTls,
        now: Duration,
    ) -> Result<[Frame; 2], Error> {
        if self.phase != Phase::Tls {
            return self.stop(Error::UnexpectedMessage);
        }
        for _ in 0..5 {
            match tls.poll_verified_tls13(self.host) {
                Ok(()) => {
                    self.phase = Phase::AwaitAuth;
                    self.last_activity = now;
                    // §9: no SRTP implementation in this control-only adapter.
                    return Ok([fixed(b"LAPK"), fixed(b"AUTH\0\0\0\0\0\0\0\0")]);
                }
                Err(TlsError::Timeout) => continue,
                Err(TlsError::CertificateInvalid) => return self.stop(Error::CertificateInvalid),
                Err(TlsError::Handshake) => break,
            }
        }
        self.stop(Error::TlsFailed)
    }
    pub fn peer_srtp(&self) -> bool {
        self.peer_flags & 1 != 0
    }
    pub fn udp_active(&self) -> bool {
        self.udp_active
    }
    /// Process TLS control frames. Dispatch Sip0 separately once Ready.
    /// On APDU send pending_datagram() on UDP to the configured tunnel endpoint.
    pub fn control(&mut self, frame: Frame, now: Duration) -> Result<Option<Frame>, Error> {
        if !matches!(self.phase, Phase::AwaitAuth | Phase::Ready) {
            return self.stop(Error::UnexpectedMessage);
        }
        self.last_activity = now;
        match frame.tag() {
            Tag::Auth if frame.payload().len() == 12 => {
                self.peer_flags = u64::from_le_bytes(frame.payload()[4..].try_into().unwrap());
                self.phase = Phase::Ready;
            }
            Tag::Lapk if frame.payload().len() == 4 => {}
            Tag::Ping if frame.payload().len() == 4 => return Ok(Some(fixed(b"PONG"))),
            Tag::Apdu => self.accept_challenge(frame)?,
            Tag::Conf | Tag::Updt | Tag::Fwlp | Tag::Msc0 => {}
            _ => return self.stop(Error::UnexpectedMessage),
        }
        Ok(None)
    }
    pub fn pending_datagram(&self) -> Option<&[u8]> {
        self.challenge.as_ref().map(Frame::payload)
    }
    /// Invalidate a timed-out activation before reporting the media outage.
    pub fn udp_blocked(&mut self) {
        self.challenge = None;
        self.udp_active = false;
    }
    /// Datagram replies have no TCP header. A failed echo leaves control up.
    pub fn udp(&mut self, packet: &[u8]) -> Result<Option<&'static [u8]>, Error> {
        if self.phase != Phase::Ready
            && !(self.phase == Phase::AwaitAuth && self.challenge.is_some())
        {
            return Err(Error::Closed);
        }
        if packet == b"PING" {
            return Ok(Some(b"PONG"));
        }
        if self.pending_datagram() != Some(packet) {
            return Err(Error::EchoMismatch);
        }
        self.challenge = None;
        self.udp_active = true;
        Ok(None)
    }
    pub fn note_activity(&mut self, now: Duration) {
        self.last_activity = now
    }
    pub fn keepalive_deadline(&self) -> Duration {
        self.last_activity + Duration::from_millis(4500)
    }
    pub fn keepalive(&mut self, now: Duration) -> Option<Frame> {
        if matches!(self.phase, Phase::Ready | Phase::AwaitAuth)
            && now >= self.keepalive_deadline()
        {
            self.last_activity = now;
            Some(fixed(b"LAPK"))
        } else {
            None
        }
    }
}

#[cfg(test)]
#[test]
fn random_vectors() {
    assert_eq!(
        random_field(0x11223344, 0x55667788, 0x413693d6),
        [0x73, 0x3b, 0xc5, 0x0d, 0xdf, 0xd4, 0xd8, 0x6e]
    );
    assert_eq!(
        random_field(1, 2, 1),
        [0x59, 0x50, 0x85, 0x0d, 0xc2, 0xd1, 0x50, 0x2b]
    );
    assert_eq!(
        random_field(0xdeadbeef, 0x0badf00d, 0x9e6b75af),
        [0x13, 0xda, 0xe7, 0x98, 0xd3, 0x97, 0x5e, 0x45]
    );
}
