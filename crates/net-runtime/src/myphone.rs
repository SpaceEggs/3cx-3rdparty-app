//! Pure-Rust 3CX V20 MyPhone HTTPS + WebSocket + Protobuf client for extension profile sync.
//! Uses strict TLS certificate verification against system roots (never skips verify)
//! and never prints or logs tokens, cookies, or session keys.

use core_account::SecretString;
use core_model::{
    AccountId, CallDirection, CallHistoryItem, CallResult, ContactEntry, ContactGroup,
    ExtensionPresence, HistorySource, PresenceProfile, ProfileLabels, QualityReport, RecordingItem,
    SyncStatus, VoicemailItem,
};
use std::collections::BTreeMap;

use rustls::{
    pki_types::{pem::PemObject, CertificateDer, ServerName},
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
};
use std::{
    collections::HashMap,
    io::{ErrorKind, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const MAX_HTTP_BODY: usize = 2 * 1024 * 1024;
const MAX_WS_MESSAGE: usize = 2 * 1024 * 1024;
const MAX_AVATAR_BYTES: usize = 256 * 1024;
const MAX_PEER_AVATARS: usize = 32;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MyPhoneError {
    Auth,
    Network,
    Protocol,
    ProfileNotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEntry {
    pub id: i32,
    pub name: String,
    pub custom_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemParameters {
    pub custom1_name: Option<String>,
    pub custom2_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyGroupEntry {
    pub id: i32,
    pub name: Option<String>,
    pub can_see_recordings: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyInfoUpdate {
    pub action: Option<i32>,
    pub number: Option<String>,
    pub current_profile: Option<i32>,
    pub has_override: Option<bool>,
    pub override_profile: Option<i32>,
    pub missed_calls_count: Option<i32>,
    pub contact_image: Option<String>,
    pub has_connections: bool,
    pub voice_mail_hint: bool,
    pub profiles_action: Option<i32>,
    pub profiles: Vec<ProfileEntry>,
    pub groups: Vec<MyGroupEntry>,
}

#[derive(Clone, Default)]
struct GroupMemberState {
    extension: String,
    first_name: String,
    last_name: String,
    contact_image: String,
}

impl GroupMemberState {
    fn display_name(&self) -> Option<String> {
        let first = self.first_name.trim();
        let last = self.last_name.trim();
        let combined = match (first.is_empty(), last.is_empty()) {
            (true, true) => String::new(),
            (false, true) => first.to_owned(),
            (true, false) => last.to_owned(),
            (false, false) => format!("{first} {last}"),
        };
        (!combined.is_empty()).then_some(combined)
    }
}

#[derive(Clone, Default)]
struct GroupState {
    id: String,
    name: String,
    members: BTreeMap<i32, GroupMemberState>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupDirectorySnapshot {
    pub groups: Vec<ContactGroup>,
    pub recordings_permitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteUpdate {
    pub presence: PresenceProfile,
    pub labels: ProfileLabels,
    pub history_hint: bool,
    pub workspace_hint: bool,
    pub avatars_changed: bool,
}

struct MyPhoneSession {
    key: SecretString,
    pass: SecretString,
}

enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
}

struct WsStream {
    tls: StreamOwned<ClientConnection, TcpStream>,
    buf: Vec<u8>,
}

impl WsStream {
    fn connect(
        host: &str,
        port: u16,
        tls_cfg: &Arc<ClientConfig>,
        path_with_query: &str,
    ) -> Result<Self, MyPhoneError> {
        let mut tls = connect_tls(host, port, tls_cfg)?;
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| MyPhoneError::Network)?;
        let ws_key = base64_encode(&nonce);
        let host_header = format_host_header(host, port);
        let mut req = Zeroizing::new(Vec::with_capacity(256 + path_with_query.len()));
        let _ = write!(
            req,
            "GET {path_with_query} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        tls.write_all(&req).map_err(|_| MyPhoneError::Network)?;
        tls.flush().map_err(|_| MyPhoneError::Network)?;

        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let sep = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if buf.len() > 16_384 {
                return Err(MyPhoneError::Protocol);
            }
            let n = tls.read(&mut chunk).map_err(|_| MyPhoneError::Network)?;
            if n == 0 {
                return Err(MyPhoneError::Network);
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head = std::str::from_utf8(&buf[..sep]).map_err(|_| MyPhoneError::Protocol)?;
        let status = head
            .split("\r\n")
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or(MyPhoneError::Protocol)?;
        if matches!(status, 401 | 403) {
            return Err(MyPhoneError::Auth);
        }
        if status != 101 {
            return Err(MyPhoneError::Protocol);
        }
        buf.drain(..sep + 4);
        Ok(Self { tls, buf })
    }

    fn read_message(&mut self, timeout: Duration) -> Result<Option<WsMessage>, MyPhoneError> {
        let mut acc = Vec::new();
        let mut msg_opcode: Option<u8> = None;

        loop {
            let idle = self.buf.is_empty() && acc.is_empty() && msg_opcode.is_none();
            let step_timeout = if idle { timeout } else { IO_TIMEOUT };
            let _ = self.tls.get_ref().set_read_timeout(Some(step_timeout));

            let Some((fin, opcode, payload)) = self.try_take_frame()? else {
                let mut chunk = [0u8; 4096];
                match self.tls.read(&mut chunk) {
                    Ok(0) => return Err(MyPhoneError::Network),
                    Ok(n) => {
                        if self.buf.len() + n > MAX_WS_MESSAGE + 16_384 {
                            return Err(MyPhoneError::Protocol);
                        }
                        self.buf.extend_from_slice(&chunk[..n]);
                        continue;
                    }
                    Err(e)
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                            && idle =>
                    {
                        return Ok(None);
                    }
                    Err(_) => return Err(MyPhoneError::Network),
                }
            };

            match opcode {
                // Ping -> reply with masked Pong
                0x9 => {
                    let _ = self.send_client_frame(0xA, &payload);
                    continue;
                }
                // Pong -> ignore
                0xA => continue,
                // Close -> echo close and report disconnect
                0x8 => {
                    let _ = self.send_client_frame(0x8, &[]);
                    return Err(MyPhoneError::Network);
                }
                // Text or Binary start frame
                0x1 | 0x2 => {
                    if msg_opcode.is_some() {
                        return Err(MyPhoneError::Protocol);
                    }
                    if fin {
                        return Ok(Some(if opcode == 0x1 {
                            WsMessage::Text(String::from_utf8_lossy(&payload).into_owned())
                        } else {
                            WsMessage::Binary(payload)
                        }));
                    }
                    msg_opcode = Some(opcode);
                    acc.extend_from_slice(&payload);
                }
                // Continuation frame
                0x0 => {
                    let Some(op) = msg_opcode else {
                        return Err(MyPhoneError::Protocol);
                    };
                    if acc.len() + payload.len() > MAX_WS_MESSAGE {
                        return Err(MyPhoneError::Protocol);
                    }
                    acc.extend_from_slice(&payload);
                    if fin {
                        return Ok(Some(if op == 0x1 {
                            WsMessage::Text(String::from_utf8_lossy(&acc).into_owned())
                        } else {
                            WsMessage::Binary(acc)
                        }));
                    }
                }
                _ => return Err(MyPhoneError::Protocol),
            }
        }
    }

    fn try_take_frame(&mut self) -> Result<Option<(bool, u8, Vec<u8>)>, MyPhoneError> {
        if self.buf.len() < 2 {
            return Ok(None);
        }
        let b0 = self.buf[0];
        let b1 = self.buf[1];
        let fin = (b0 & 0x80) != 0;
        let opcode = b0 & 0x0f;
        let masked = (b1 & 0x80) != 0;
        let len7 = (b1 & 0x7f) as usize;
        let mut hdr_len = 2usize;
        let payload_len = match len7 {
            0..=125 => len7,
            126 => {
                if self.buf.len() < 4 {
                    return Ok(None);
                }
                hdr_len = 4;
                u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize
            }
            127 => {
                if self.buf.len() < 10 {
                    return Ok(None);
                }
                hdr_len = 10;
                let raw = u64::from_be_bytes([
                    self.buf[2],
                    self.buf[3],
                    self.buf[4],
                    self.buf[5],
                    self.buf[6],
                    self.buf[7],
                    self.buf[8],
                    self.buf[9],
                ]);
                usize::try_from(raw).map_err(|_| MyPhoneError::Protocol)?
            }
            _ => return Err(MyPhoneError::Protocol),
        };
        if payload_len > MAX_WS_MESSAGE {
            return Err(MyPhoneError::Protocol);
        }
        let mask_len = if masked { 4 } else { 0 };
        let total = hdr_len
            .checked_add(mask_len)
            .and_then(|v| v.checked_add(payload_len))
            .ok_or(MyPhoneError::Protocol)?;
        if self.buf.len() < total {
            return Ok(None);
        }
        let mut payload = self.buf[hdr_len + mask_len..total].to_vec();
        if masked {
            let mask = [
                self.buf[hdr_len],
                self.buf[hdr_len + 1],
                self.buf[hdr_len + 2],
                self.buf[hdr_len + 3],
            ];
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
        }
        self.buf.drain(..total);
        Ok(Some((fin, opcode, payload)))
    }

    fn send_client_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), MyPhoneError> {
        let mut mask = [0u8; 4];
        getrandom::fill(&mut mask).map_err(|_| MyPhoneError::Network)?;
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0f));
        if payload.len() < 126 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(*b ^ mask[i & 3]);
        }
        let _ = self.tls.get_ref().set_write_timeout(Some(IO_TIMEOUT));
        self.tls
            .write_all(&frame)
            .map_err(|_| MyPhoneError::Network)?;
        self.tls.flush().map_err(|_| MyPhoneError::Network)?;
        Ok(())
    }

    fn close(mut self) {
        let _ = self.send_client_frame(0x8, &[]);
    }
}

pub struct MyPhoneClient {
    host: String,
    port: u16,
    tls: Arc<ClientConfig>,
    refresh_token: SecretString,
    access_token: Option<(SecretString, Instant)>,
    session: Option<MyPhoneSession>,
    ws: Option<WsStream>,
    params: SystemParameters,
    profiles: Vec<ProfileEntry>,
    current_profile: Option<i32>,
    has_override: bool,
    override_profile: Option<i32>,
    extension_number: Option<String>,
    missed_calls_count: Option<i32>,
    own_contact_image: Option<String>,
    peer_contact_images: BTreeMap<String, String>,
    image_cache: HashMap<String, Option<String>>,
    avatar: Option<String>,
    peer_avatars: BTreeMap<String, String>,
    peer_names: BTreeMap<String, String>,
    groups: BTreeMap<String, GroupState>,
    member_presence: BTreeMap<String, MemberPresence>,
    group_catalog: Vec<ContactGroup>,
    my_groups: Vec<MyGroupEntry>,
    can_see_recordings: bool,
    last_ws_activity: Instant,
}

impl std::fmt::Debug for MyPhoneClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MyPhoneClient")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("connected", &self.ws.is_some())
            .field("profiles", &self.profiles.len())
            .finish_non_exhaustive()
    }
}

impl MyPhoneClient {
    pub fn new(host: String, port: u16, refresh_token: SecretString) -> Result<Self, MyPhoneError> {
        let roots = system_roots()?;
        Self::with_roots(host, port, refresh_token, roots)
    }

    pub fn with_roots(
        host: String,
        port: u16,
        refresh_token: SecretString,
        roots: RootCertStore,
    ) -> Result<Self, MyPhoneError> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| MyPhoneError::Network)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            host,
            port,
            tls: Arc::new(tls),
            refresh_token,
            access_token: None,
            session: None,
            ws: None,
            params: SystemParameters::default(),
            profiles: Vec::new(),
            current_profile: None,
            has_override: false,
            override_profile: None,
            extension_number: None,
            missed_calls_count: None,
            own_contact_image: None,
            peer_contact_images: BTreeMap::new(),
            image_cache: HashMap::new(),
            avatar: None,
            peer_avatars: BTreeMap::new(),
            peer_names: BTreeMap::new(),
            groups: BTreeMap::new(),
            member_presence: BTreeMap::new(),
            group_catalog: Vec::new(),
            my_groups: Vec::new(),
            can_see_recordings: false,
            last_ws_activity: Instant::now(),
        })
    }

    pub fn is_connected(&self) -> bool {
        self.ws.is_some() && self.session.is_some()
    }

    pub fn close(&mut self) {
        if let Some(ws) = self.ws.take() {
            ws.close();
        }
        self.session = None;
    }

    /// Open a 3CX V20 MyPhone session + `/ws/webclient` notification stream, trigger
    /// optional `122 RequestGetSystemParameters` and `102 RequestMyInfo`, and wait for the pushed `201 MyInfo` (`MyExtensionInfo`).
    /// Keeps the notification WebSocket open for instant remote presence updates.
    pub fn fetch_presence(
        &mut self,
    ) -> Result<(PresenceProfile, ProfileLabels, Option<SecretString>), MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            self.close();
            if let Some(r) = self.open_session()? {
                rotated = Some(r);
            }
            let ws_path = {
                let sess = self.session.as_ref().ok_or(MyPhoneError::Auth)?;
                Zeroizing::new(format!(
                    "/ws/webclient?sessionId={}&pass={}",
                    percent_encode(sess.key.expose_secret()),
                    percent_encode(sess.pass.expose_secret()),
                ))
            };
            let mut ws = match WsStream::connect(&self.host, self.port, &self.tls, &ws_path) {
                Ok(ws) => ws,
                Err(MyPhoneError::Auth) if attempt == 0 => {
                    self.session = None;
                    continue;
                }
                Err(e) => return Err(e),
            };

            // Wait for 3CX WebSocket "START" banner before issuing RequestMyInfo.
            match wait_for_ws_start(&mut ws, IO_TIMEOUT) {
                Ok(()) => {}
                Err(MyPhoneError::Auth) if attempt == 0 => {
                    ws.close();
                    self.session = None;
                    continue;
                }
                Err(e) => {
                    ws.close();
                    return Err(e);
                }
            }

            self.params = SystemParameters::default();
            self.profiles.clear();
            self.groups.clear();
            self.member_presence.clear();
            self.group_catalog.clear();
            self.my_groups.clear();
            self.can_see_recordings = false;
            self.current_profile = None;
            self.override_profile = None;
            self.has_override = false;
            if let Ok((body, token)) = self.mp_post_once(&encode_get_system_parameters()) {
                rotated = token.or(rotated);
                self.apply_parameters(&body);
            }
            let payload = encode_get_my_info();
            let (raw, r2) = match self.mp_post_once(&payload) {
                Ok(ok) => ok,
                Err(MyPhoneError::Auth) if attempt == 0 => {
                    ws.close();
                    self.session = None;
                    continue;
                }
                Err(e) => {
                    ws.close();
                    return Err(e);
                }
            };
            if r2.is_some() {
                rotated = r2;
            }

            // If the HTTP response itself carries 201 MyInfo, apply it directly; otherwise
            // verify 207 Acknowledge and read the pushed 201 MyInfo frame from /ws/webclient.
            self.apply_parameters(&raw);
            if let Some(update) = decode_my_info_update(&raw)? {
                self.apply_my_info_update(update);
                self.ws = Some(ws);
                self.last_ws_activity = Instant::now();
                let active = self.active_presence().unwrap_or(PresenceProfile::Available);
                return Ok((active, self.profile_labels(), rotated));
            }
            if !decode_ack_ok(&raw)? {
                ws.close();
                return Err(MyPhoneError::Protocol);
            }

            let deadline = Instant::now() + IO_TIMEOUT;
            let mut got_info = false;
            let mut retry_auth = false;
            while Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let slice = remaining.min(Duration::from_millis(500));
                match ws.read_message(slice) {
                    Ok(None) => continue,
                    Ok(Some(WsMessage::Text(t))) => {
                        if t == "NOT AUTH" || t == "STOP" {
                            self.session = None;
                            if attempt == 0 {
                                retry_auth = true;
                                break;
                            }
                            ws.close();
                            return Err(MyPhoneError::Auth);
                        }
                    }
                    Ok(Some(WsMessage::Binary(bytes))) => {
                        self.apply_parameters(&bytes);
                        self.apply_group_updates(&bytes);
                        if let Some(update) = decode_my_info_update(&bytes)? {
                            self.apply_my_info_update(update);
                            if !self.profiles.is_empty() || self.current_profile.is_some() {
                                got_info = true;
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        ws.close();
                        return Err(e);
                    }
                }
            }

            if got_info {
                self.ws = Some(ws);
                self.last_ws_activity = Instant::now();
                let active = self.active_presence().unwrap_or(PresenceProfile::Available);
                return Ok((active, self.profile_labels(), rotated));
            }
            ws.close();
            if !retry_auth {
                return Err(MyPhoneError::Protocol);
            }
        }
        Err(MyPhoneError::Auth)
    }

    /// Publish account metadata before the slower mailbox and history requests finish.
    pub fn fetch_bootstrap(
        &mut self,
        account_id: &AccountId,
        extension_fallback: &str,
        mut account_ready: impl FnMut(&Self),
    ) -> Result<BootstrapResult, MyPhoneError> {
        let mut rotated = None;
        'attempt: for attempt in 0..2 {
            self.close();
            if let Some(r) = self.open_session()? {
                rotated = Some(r);
            }
            self.params = SystemParameters::default();
            self.profiles.clear();
            self.groups.clear();
            self.member_presence.clear();
            self.group_catalog.clear();
            self.my_groups.clear();
            self.can_see_recordings = false;
            self.current_profile = None;
            self.override_profile = None;
            self.has_override = false;
            let session = self.session.as_ref().ok_or(MyPhoneError::Auth)?;
            let key = session.key.expose_secret().to_owned();
            let pass = session.pass.expose_secret().to_owned();
            let host = self.host.clone();
            let port = self.port;
            let tls = self.tls.clone();
            let ws_path = format!(
                "/ws/webclient?sessionId={}&pass={}",
                percent_encode(&key),
                percent_encode(&pass)
            );
            let dn_owner = self
                .extension_number
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    let t = extension_fallback.trim();
                    (!t.is_empty()).then_some(t)
                })
                .map(str::to_owned);
            let post = PostContext {
                host: host.clone(),
                port,
                tls: tls.clone(),
                session_key: key,
            };
            // Start the socket first: some PBXs deliver MyInfo only by WebSocket.
            let socket = std::thread::spawn(move || {
                let mut ws = WsStream::connect(&host, port, &tls, &ws_path)?;
                wait_for_ws_start(&mut ws, IO_TIMEOUT)?;
                Ok(ws)
            });
            // The six HTTP requests still overlap. Only the identity requests
            // and WebSocket gate the first sidebar update.
            let [params, info, groups, voice, rec, hist] = [
                encode_get_system_parameters(),
                encode_get_my_info(),
                encode_get_group_infos(),
                encode_get_voice_mails(0, 100),
                encode_get_recordings(0, 100),
                encode_get_call_history(dn_owner.as_deref(), 200, 0),
            ]
            .map(|payload| {
                let ctx = post.clone();
                std::thread::spawn(move || ctx.post_mp(&payload))
            });
            let ws_res = socket.join().unwrap_or(Err(MyPhoneError::Protocol));
            let join = |handle: std::thread::JoinHandle<Result<Vec<u8>, MyPhoneError>>| {
                handle.join().unwrap_or(Err(MyPhoneError::Protocol))
            };
            let mut ws = match ws_res {
                Ok(ws) => ws,
                Err(MyPhoneError::Auth) if attempt == 0 => {
                    self.session = None;
                    continue 'attempt;
                }
                Err(e) => return Err(e),
            };
            let (params_res, info_res, groups_res) = (join(params), join(info), join(groups));
            if [&params_res, &info_res, &groups_res]
                .iter()
                .any(|r| matches!(r, Err(MyPhoneError::Auth)))
                && attempt == 0
            {
                ws.close();
                self.session = None;
                continue 'attempt;
            }
            let params_body = match params_res {
                Ok(b) => b,
                Err(e) => {
                    ws.close();
                    return Err(e);
                }
            };
            let info_body = match info_res {
                Ok(b) => b,
                Err(e) => {
                    ws.close();
                    return Err(e);
                }
            };
            self.apply_parameters(&params_body);
            let mut got_info = false;
            if let Some(update) = decode_my_info_update(&info_body)? {
                self.apply_my_info_update(update);
                got_info = true;
            }
            if !got_info {
                if !decode_ack_ok(&info_body)? {
                    ws.close();
                    return Err(MyPhoneError::Protocol);
                }
                let deadline = Instant::now() + IO_TIMEOUT;
                let mut retry_auth = false;
                while Instant::now() < deadline {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    match ws.read_message(remaining.min(Duration::from_millis(500))) {
                        Ok(None) => continue,
                        Ok(Some(WsMessage::Text(t))) => {
                            if t == "NOT AUTH" || t == "STOP" {
                                retry_auth = true;
                                break;
                            }
                        }
                        Ok(Some(WsMessage::Binary(bytes))) => {
                            self.apply_parameters(&bytes);
                            self.apply_group_updates(&bytes);
                            if let Some(update) = decode_my_info_update(&bytes)? {
                                self.apply_my_info_update(update);
                                if !self.profiles.is_empty() || self.current_profile.is_some() {
                                    got_info = true;
                                    break;
                                }
                            }
                        }
                        Err(MyPhoneError::Auth) => {
                            retry_auth = true;
                            break;
                        }
                        Err(e) => {
                            ws.close();
                            if attempt == 0 {
                                self.session = None;
                                continue 'attempt;
                            }
                            return Err(e);
                        }
                    }
                }
                if retry_auth {
                    ws.close();
                    if attempt == 0 {
                        self.session = None;
                        continue 'attempt;
                    }
                    return Err(MyPhoneError::Auth);
                }
                if !got_info {
                    ws.close();
                    return Err(MyPhoneError::Protocol);
                }
            }
            if let Ok(groups_body) = groups_res {
                if let Some(mut snapshot) = decode_group_infos(&groups_body)? {
                    snapshot.recordings_permitted |= self.can_see_recordings;
                    self.can_see_recordings = snapshot.recordings_permitted;
                    self.group_catalog = snapshot.groups;
                }
            }
            account_ready(self);
            let (voice_res, rec_res, hist_res) = (join(voice), join(rec), join(hist));
            if [&voice_res, &rec_res, &hist_res]
                .iter()
                .any(|r| matches!(r, Err(MyPhoneError::Auth)))
                && attempt == 0
            {
                ws.close();
                self.session = None;
                continue 'attempt;
            }
            let voicemails = voice_res
                .ok()
                .and_then(|body| decode_voice_mails(&body).ok().flatten());
            let recordings = if self.can_see_recordings {
                rec_res
                    .ok()
                    .and_then(|body| {
                        decode_recordings(&body, self.extension_number.as_deref())
                            .ok()
                            .flatten()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let history = hist_res.ok().and_then(|body| {
                let decoded = decode_call_history_full(&body, account_id).ok().flatten()?;
                Some(decoded)
            });
            let history_data = if let Some(decoded) = history {
                for (peer, img) in decoded.images {
                    self.record_peer_image(&peer, &img);
                }
                for row in &decoded.items {
                    if !row.anonymous && !row.peer_number.is_empty() {
                        if let Some(name) = row.peer_name.as_deref() {
                            if !self.peer_names.contains_key(&row.peer_number) {
                                self.record_peer_name(&row.peer_number, name);
                            }
                        }
                    }
                }
                Some((decoded.items, decoded.quality_reports))
            } else {
                None
            };
            self.ws = Some(ws);
            self.last_ws_activity = Instant::now();
            let presence = self.active_presence().unwrap_or(PresenceProfile::Available);
            let labels = self.profile_labels();
            return Ok(BootstrapResult {
                presence,
                labels,
                rotated,
                voicemails,
                recordings,
                recordings_permitted: self.can_see_recordings,
                history: history_data,
            });
        }
        Err(MyPhoneError::Auth)
    }

    /// Sleep until a server push, a local command, history debounce or idle expiry.
    #[cfg(unix)]
    pub fn wait_remote_update(
        &mut self,
        waiter: &crate::wake::Waiter,
        history_due: Option<Instant>,
    ) -> Result<Option<RemoteUpdate>, MyPhoneError> {
        use std::os::fd::AsFd;
        let ws = self.ws.as_ref().ok_or(MyPhoneError::Network)?;
        if ws.buf.is_empty() && ws.tls.conn.wants_read() {
            let idle = self.last_ws_activity + WS_IDLE_TIMEOUT;
            let deadline = history_due.map_or(idle, |due| due.min(idle));
            match waiter.readable(
                ws.tls.sock.as_fd(),
                None,
                deadline.saturating_duration_since(Instant::now()),
            ) {
                Ok(true) => {}
                Ok(false) if Instant::now() < idle => return Ok(None),
                _ => {
                    self.close();
                    return Err(MyPhoneError::Network);
                }
            }
        }
        // Only bound a partial TLS read or a control frame, never probe an idle socket.
        self.poll_remote_update(Duration::from_millis(10))
    }

    /// Non-blocking (bounded by `timeout`) poll of the live `/ws/webclient` stream for
    /// server-pushed MyInfo, GroupsInfo, or SystemParameters changes.
    pub fn poll_remote_update(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<RemoteUpdate>, MyPhoneError> {
        let Some(ws) = self.ws.as_mut() else {
            return Err(MyPhoneError::Network);
        };
        match ws.read_message(timeout) {
            Ok(None) => {
                if self.last_ws_activity.elapsed() > WS_IDLE_TIMEOUT {
                    self.close();
                    return Err(MyPhoneError::Network);
                }
                Ok(None)
            }
            Ok(Some(WsMessage::Text(t))) => {
                self.last_ws_activity = Instant::now();
                if t == "NOT AUTH" || t == "STOP" {
                    self.close();
                    return Err(MyPhoneError::Auth);
                }
                Ok(None)
            }
            Ok(Some(WsMessage::Binary(bytes))) => {
                self.last_ws_activity = Instant::now();
                let params_changed = self.apply_parameters(&bytes);
                let mut avatars_changed = self.apply_group_updates(&bytes);
                let mut history_hint = false;
                let mut workspace_hint = false;
                let mut presence_changed = false;
                if let Some(update) = decode_my_info_update(&bytes)? {
                    workspace_hint = update.voice_mail_hint;
                    let (hist, av) = self.apply_my_info_update(update);
                    history_hint = hist;
                    avatars_changed |= av;
                    presence_changed = true;
                }
                if !presence_changed && !params_changed && !avatars_changed {
                    return Ok(None);
                }
                Ok(Some(RemoteUpdate {
                    presence: self.active_presence().unwrap_or(PresenceProfile::Available),
                    labels: self.profile_labels(),
                    history_hint,
                    workspace_hint,
                    avatars_changed,
                }))
            }
            Err(e) => {
                self.close();
                Err(e)
            }
        }
    }

    /// Fetch call history records from 3CX PBX (`106 RequestCallHistory` -> `204 CallHistory`).
    pub fn fetch_call_history(
        &mut self,
        account_id: &AccountId,
        extension_fallback: &str,
        limit: i32,
    ) -> Result<
        (
            Vec<CallHistoryItem>,
            bool,
            Option<SecretString>,
            BTreeMap<String, QualityReport>,
        ),
        MyPhoneError,
    > {
        let mut rotated = None;
        for attempt in 0..2 {
            if !self.is_connected() {
                let (_, _, r) = self.fetch_presence()?;
                if r.is_some() {
                    rotated = r;
                }
            }
            let dn_owner = self
                .extension_number
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    let t = extension_fallback.trim();
                    (!t.is_empty()).then_some(t)
                });
            let payload = encode_get_call_history(dn_owner, limit.clamp(1, 200), 0);
            match self.mp_post_once(&payload) {
                Ok((raw, r2)) => {
                    if r2.is_some() {
                        rotated = r2;
                    }
                    let Some(decoded) = decode_call_history_full(&raw, account_id)? else {
                        return Err(MyPhoneError::Protocol);
                    };
                    let mut avatars_changed = false;
                    for (peer, img) in decoded.images {
                        if self.record_peer_image(&peer, &img) {
                            avatars_changed = true;
                        }
                    }
                    for row in &decoded.items {
                        if !row.anonymous && !row.peer_number.is_empty() {
                            if let Some(name) = row.peer_name.as_deref() {
                                if !self.peer_names.contains_key(&row.peer_number)
                                    && self.record_peer_name(&row.peer_number, name)
                                {
                                    avatars_changed = true;
                                }
                            }
                        }
                    }
                    return Ok((
                        decoded.items,
                        avatars_changed,
                        rotated,
                        decoded.quality_reports,
                    ));
                }
                Err(MyPhoneError::Auth | MyPhoneError::Network) if attempt == 0 => {
                    self.close();
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Err(MyPhoneError::Auth)
    }

    pub fn fetch_group_infos(
        &mut self,
    ) -> Result<(GroupDirectorySnapshot, Option<SecretString>), MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            if !self.is_connected() {
                let (_, _, r) = self.fetch_presence()?;
                if r.is_some() {
                    rotated = r;
                }
            }
            match self.mp_post_once(&encode_get_group_infos()) {
                Ok((raw, r2)) => {
                    if r2.is_some() {
                        rotated = r2;
                    }
                    let Some(mut snapshot) = decode_group_infos(&raw)? else {
                        return Err(MyPhoneError::Protocol);
                    };
                    self.group_catalog = snapshot.groups.clone();
                    snapshot.recordings_permitted |= self.can_see_recordings;
                    self.can_see_recordings = snapshot.recordings_permitted;
                    return Ok((snapshot, rotated));
                }
                Err(MyPhoneError::Auth | MyPhoneError::Network) if attempt == 0 => {
                    self.close();
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Err(MyPhoneError::Auth)
    }

    pub fn fetch_voice_mails(
        &mut self,
        limit: i32,
    ) -> Result<(Vec<VoicemailItem>, Option<SecretString>), MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            if !self.is_connected() {
                let (_, _, r) = self.fetch_presence()?;
                if r.is_some() {
                    rotated = r;
                }
            }
            match self.mp_post_once(&encode_get_voice_mails(0, limit)) {
                Ok((raw, r2)) => {
                    if r2.is_some() {
                        rotated = r2;
                    }
                    let Some(items) = decode_voice_mails(&raw)? else {
                        return Err(MyPhoneError::Protocol);
                    };
                    return Ok((items, rotated));
                }
                Err(MyPhoneError::Auth | MyPhoneError::Network) if attempt == 0 => {
                    self.close();
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Err(MyPhoneError::Auth)
    }

    pub fn fetch_recordings(
        &mut self,
        limit: i32,
    ) -> Result<(Vec<RecordingItem>, Option<SecretString>), MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            if !self.is_connected() {
                let (_, _, r) = self.fetch_presence()?;
                if r.is_some() {
                    rotated = r;
                }
            }
            match self.mp_post_once(&encode_get_recordings(0, limit)) {
                Ok((raw, r2)) => {
                    if r2.is_some() {
                        rotated = r2;
                    }
                    let items = decode_recordings(&raw, self.extension_number.as_deref())?
                        .unwrap_or_default();
                    return Ok((items, rotated));
                }
                Err(MyPhoneError::Auth | MyPhoneError::Network) if attempt == 0 => {
                    self.close();
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Err(MyPhoneError::Auth)
    }

    pub fn fetch_transcription(
        &mut self,
        id: i32,
    ) -> Result<(Option<String>, Option<SecretString>), MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            if !self.is_connected() {
                let (_, _, r) = self.fetch_presence()?;
                if r.is_some() {
                    rotated = r;
                }
            }
            match self.mp_post_once(&encode_get_transcription(id)) {
                Ok((raw, r2)) => {
                    if r2.is_some() {
                        rotated = r2;
                    }
                    return Ok((decode_transcription(&raw)?, rotated));
                }
                Err(MyPhoneError::Auth | MyPhoneError::Network) if attempt == 0 => {
                    self.close();
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Err(MyPhoneError::Auth)
    }

    /// Resolve own and discovered peer `ContactImage` URLs into validated `data:image/...` URIs.
    pub fn resolve_avatars(&mut self) -> (Option<String>, BTreeMap<String, String>) {
        if let Some(raw) = self.own_contact_image.clone() {
            self.avatar = self.fetch_cached_image(&raw);
        } else {
            self.avatar = None;
        }
        let mut peers = BTreeMap::new();
        let entries: Vec<(String, String)> = self
            .peer_contact_images
            .iter()
            .take(MAX_PEER_AVATARS)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (peer, raw) in entries {
            if let Some(data_url) = self.fetch_cached_image(&raw) {
                peers.insert(peer, data_url);
            }
        }
        self.peer_avatars = peers;
        (self.avatar.clone(), self.peer_avatars.clone())
    }

    /// Return already-resolved avatar maps without triggering downloads.
    pub fn cached_avatars(&self) -> (Option<String>, BTreeMap<String, String>) {
        (self.avatar.clone(), self.peer_avatars.clone())
    }

    /// Return known colleague/contact display names keyed by extension or number.
    pub fn peer_names(&self) -> BTreeMap<String, String> {
        self.peer_names.clone()
    }

    /// Switch the extension's active forwarding profile on 3CX PBX.
    pub fn set_presence(
        &mut self,
        profile: PresenceProfile,
    ) -> Result<Option<SecretString>, MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            if self.profiles.is_empty() || !self.is_connected() {
                let (_, _, r) = self.fetch_presence()?;
                if r.is_some() {
                    rotated = r;
                }
            }
            let profile_id = find_profile_id(&self.profiles, profile, &self.params)
                .ok_or(MyPhoneError::ProfileNotFound)?;
            let payload = encode_change_status(profile_id);
            match self.mp_post_once(&payload) {
                Ok((raw, r2)) => {
                    if r2.is_some() {
                        rotated = r2;
                    }
                    if !decode_ack_ok(&raw)? {
                        return Err(MyPhoneError::Protocol);
                    }
                    self.current_profile = Some(profile_id);
                    self.has_override = false;
                    return Ok(rotated);
                }
                Err(MyPhoneError::Auth | MyPhoneError::Network) if attempt == 0 => {
                    self.close();
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Err(MyPhoneError::Auth)
    }

    fn apply_my_info_update(&mut self, update: MyInfoUpdate) -> (bool, bool) {
        if !update.groups.is_empty() {
            self.my_groups = update.groups.clone();
            self.can_see_recordings = self.my_groups.iter().any(|group| group.can_see_recordings);
        }
        if !update.profiles.is_empty() {
            if update.profiles_action == Some(1)
                || update.action == Some(1)
                || self.profiles.is_empty()
            {
                self.profiles = update.profiles;
            } else {
                for incoming in update.profiles {
                    if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == incoming.id) {
                        if !incoming.name.is_empty() {
                            existing.name = incoming.name;
                        }
                        if incoming.custom_name.is_some() {
                            existing.custom_name = incoming.custom_name;
                        }
                    } else {
                        self.profiles.push(incoming);
                    }
                }
            }
        }
        if let Some(num) = update.number.filter(|s| !s.trim().is_empty()) {
            self.extension_number = Some(num);
        }
        if let Some(cp) = update.current_profile {
            self.current_profile = Some(cp);
        }
        if let Some(ho) = update.has_override {
            self.has_override = ho;
        }
        if let Some(op) = update.override_profile {
            self.override_profile = Some(op);
        }
        let mut history_hint = update.has_connections || update.voice_mail_hint;
        if let Some(missed) = update.missed_calls_count {
            if self.missed_calls_count.is_some() && self.missed_calls_count != Some(missed) {
                history_hint = true;
            }
            self.missed_calls_count = Some(missed);
        }
        let mut avatar_changed = false;
        if let Some(img) = update.contact_image {
            let trimmed = img.trim();
            let next = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            if self.own_contact_image != next {
                self.own_contact_image = next;
                avatar_changed = true;
            }
        }
        (history_hint, avatar_changed)
    }

    fn apply_group_updates(&mut self, raw: &[u8]) -> bool {
        let Ok(Some(message)) = decode_groups(raw) else {
            return false;
        };
        let mut changed = false;
        let mut pending_names: Vec<(String, String)> = Vec::new();
        let mut pending_images: Vec<(String, String)> = Vec::new();
        for update in message.items {
            let key = update.id.to_string();
            if update.action == 4 {
                if self.groups.remove(&key).is_some() {
                    changed = true;
                }
                continue;
            }
            let state = self
                .groups
                .entry(key.clone())
                .or_insert_with(|| GroupState {
                    id: key,
                    ..Default::default()
                });
            if let Some(name) = update
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
            {
                if state.name != name {
                    state.name = name.to_owned();
                    changed = true;
                }
            }
            if let Some(members) = update.members {
                if members.action == 1 {
                    if !state.members.is_empty() {
                        changed = true;
                    }
                    state.members.clear();
                }
                for member in members.items {
                    if member.action == 4 {
                        if state.members.remove(&member.id).is_some() {
                            changed = true;
                        }
                        continue;
                    }
                    let existing = state.members.get(&member.id).cloned().unwrap_or_default();
                    let mut next = existing.clone();
                    if let Some(ext) = member
                        .extension
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        next.extension = ext.to_owned();
                    }
                    if let Some(first) = member.first_name.as_deref() {
                        next.first_name = first.trim().to_owned();
                    }
                    if let Some(last) = member.last_name.as_deref() {
                        next.last_name = last.trim().to_owned();
                    }
                    if let Some(img) = member.contact_image.as_deref() {
                        let img = img.trim();
                        if !img.is_empty() {
                            next.contact_image = img.to_owned();
                        }
                    }
                    if !next.extension.is_empty() {
                        // An extension may appear in multiple departments.
                        changed |= self
                            .member_presence
                            .entry(next.extension.clone())
                            .or_default()
                            .merge(member.presence);
                        if let Some(name) = next.display_name() {
                            pending_names.push((next.extension.clone(), name));
                        }
                        if !next.contact_image.is_empty() {
                            pending_images
                                .push((next.extension.clone(), next.contact_image.clone()));
                        }
                    }
                    let different = existing.extension != next.extension
                        || existing.first_name != next.first_name
                        || existing.last_name != next.last_name
                        || existing.contact_image != next.contact_image;
                    if !state.members.contains_key(&member.id) || different {
                        changed = true;
                    }
                    state.members.insert(member.id, next);
                }
            }
        }
        for (ext, name) in pending_names {
            if self.record_peer_name(&ext, &name) {
                changed = true;
            }
        }
        for (ext, image) in pending_images {
            if self.record_peer_image(&ext, &image) {
                changed = true;
            }
        }
        changed
    }

    pub fn recordings_permitted(&self) -> bool {
        self.can_see_recordings
    }

    /// Team contact groups and members for the current PBX directory snapshot.
    pub fn directory(&self) -> (Vec<ContactGroup>, Vec<ContactEntry>) {
        let mut groups = self.group_catalog.clone();
        for group in self.groups.values() {
            if !groups.iter().any(|g| g.id == group.id) {
                groups.push(ContactGroup {
                    id: group.id.clone(),
                    name: if group.name.trim().is_empty() {
                        format!("群组 {}", group.id)
                    } else {
                        group.name.clone()
                    },
                });
            }
        }
        for group in &mut groups {
            if let Some(state) = self.groups.get(&group.id) {
                if !state.name.trim().is_empty() {
                    group.name = state.name.clone();
                }
            }
        }
        let mut by_extension: BTreeMap<String, ContactEntry> = BTreeMap::new();
        for group in self.groups.values() {
            for member in group.members.values() {
                let ext = member.extension.trim();
                if ext.is_empty() {
                    continue;
                }
                let entry = by_extension
                    .entry(ext.to_owned())
                    .or_insert_with(|| ContactEntry {
                        id: format!("team:{ext}"),
                        presence: self.member_presence.get(ext).map(MemberPresence::effective),
                        external: false,
                        display_name: member.display_name().unwrap_or_else(|| ext.to_owned()),
                        extension: Some(ext.to_owned()),
                        number: None,
                        group_ids: Vec::new(),
                        avatar: None,
                    });
                if let Some(name) = member.display_name() {
                    entry.display_name = name;
                }
                if !entry.group_ids.contains(&group.id) {
                    entry.group_ids.push(group.id.clone());
                }
            }
        }
        let contacts = by_extension
            .into_values()
            .map(|mut contact| {
                if let Some(ext) = &contact.extension {
                    contact.avatar = self.peer_avatars.get(ext).cloned();
                }
                contact
            })
            .collect();
        (groups, contacts)
    }

    fn record_peer_name(&mut self, peer: &str, raw_name: &str) -> bool {
        let peer = peer.trim();
        let name = raw_name.trim();
        if peer.is_empty() || name.is_empty() || name == peer {
            return false;
        }
        if self.peer_names.get(peer).map(String::as_str) == Some(name) {
            return false;
        }
        if self.peer_names.len() >= MAX_PEER_AVATARS * 4 && !self.peer_names.contains_key(peer) {
            return false;
        }
        self.peer_names.insert(peer.to_owned(), name.to_owned());
        true
    }

    fn record_peer_image(&mut self, peer: &str, raw_image: &str) -> bool {
        let peer = peer.trim();
        let img = raw_image.trim();
        if peer.is_empty() || img.is_empty() {
            return false;
        }
        if self.peer_contact_images.get(peer).map(String::as_str) == Some(img) {
            return false;
        }
        if self.peer_contact_images.len() >= MAX_PEER_AVATARS
            && !self.peer_contact_images.contains_key(peer)
        {
            return false;
        }
        self.peer_contact_images
            .insert(peer.to_owned(), img.to_owned());
        true
    }

    fn fetch_cached_image(&mut self, raw: &str) -> Option<String> {
        let key = raw.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.image_cache.get(key) {
            return cached.clone();
        }
        let fetched = self.download_image_data_url(key);
        if self.image_cache.len() >= MAX_PEER_AVATARS * 2 {
            self.image_cache.clear();
        }
        self.image_cache.insert(key.to_owned(), fetched.clone());
        fetched
    }

    /// Refresh credentials on the session owner, then move the potentially
    /// long audio transfer off the presence and call notification thread.
    pub fn prepare_media(
        &mut self,
        recording: bool,
        id: i32,
    ) -> Result<(MediaDownload, Option<SecretString>), MyPhoneError> {
        if id <= 0 || !self.is_connected() || (recording && !self.can_see_recordings) {
            return Err(MyPhoneError::Auth);
        }
        let rotated = if self
            .access_token
            .as_ref()
            .is_none_or(|(_, exp)| Instant::now() >= *exp)
        {
            self.refresh_access_token()?
        } else {
            None
        };
        let resource = if recording {
            "downloadRecording"
        } else {
            "downloadVoiceMail"
        };
        Ok((
            MediaDownload {
                tls: self.tls.clone(),
                host: self.host.clone(),
                port: self.port,
                path: format!("/MyPhone/{resource}/{id}"),
                bearer: Zeroizing::new(format!(
                    "Bearer {}",
                    self.access_token
                        .as_ref()
                        .ok_or(MyPhoneError::Auth)?
                        .0
                        .expose_secret()
                )),
            },
            rotated,
        ))
    }

    fn image_context(&self) -> ImageContext {
        ImageContext {
            host: self.host.clone(),
            port: self.port,
            tls: self.tls.clone(),
            access_token: self
                .access_token
                .as_ref()
                .map(|(t, _)| t.expose_secret().to_owned()),
            session_key: self
                .session
                .as_ref()
                .map(|s| s.key.expose_secret().to_owned()),
        }
    }

    fn download_image_data_url(&self, raw: &str) -> Option<String> {
        self.image_context().fetch(raw)
    }

    /// Snapshot everything needed to resolve avatars on a background thread.
    pub fn avatar_resolver(
        &self,
        existing: &BTreeMap<String, String>,
        own_existing: Option<&str>,
    ) -> AvatarResolver {
        let own_raw = if own_existing.is_some() {
            None
        } else {
            self.own_contact_image.clone()
        };
        let peers = self
            .peer_contact_images
            .iter()
            .take(MAX_PEER_AVATARS)
            .filter(|(peer, _)| !existing.contains_key(*peer))
            .map(|(peer, raw)| (peer.clone(), raw.clone()))
            .collect();
        AvatarResolver {
            ctx: self.image_context(),
            own_raw,
            own_existing: own_existing.map(str::to_owned),
            peers,
            existing: existing.clone(),
        }
    }

    fn active_profile_id(&self) -> Option<i32> {
        if self.has_override {
            self.override_profile.or(self.current_profile)
        } else {
            self.current_profile
        }
    }

    fn active_presence(&self) -> Option<PresenceProfile> {
        let active_id = self.active_profile_id()?;
        let entry = self.profiles.iter().find(|p| p.id == active_id)?;
        profile_from_entry(entry).or_else(|| {
            let [first, second] = custom_slots(&self.profiles, &self.params);
            if first == Some(entry) {
                Some(PresenceProfile::Custom1)
            } else if second == Some(entry) {
                Some(PresenceProfile::Custom2)
            } else {
                None
            }
        })
    }

    fn apply_parameters(&mut self, raw: &[u8]) -> bool {
        let Ok(Some(params)) = decode_system_parameters(raw) else {
            return false;
        };
        let mut changed = false;
        if let Some(name) = params.custom1_name {
            if self.params.custom1_name.as_deref() != Some(name.as_str()) {
                self.params.custom1_name = Some(name);
                changed = true;
            }
        }
        if let Some(name) = params.custom2_name {
            if self.params.custom2_name.as_deref() != Some(name.as_str()) {
                self.params.custom2_name = Some(name);
                changed = true;
            }
        }
        changed
    }

    pub fn profile_labels(&self) -> ProfileLabels {
        let [first, second] = custom_slots(&self.profiles, &self.params);
        ProfileLabels {
            custom1: custom_label(first, self.params.custom1_name.as_deref()),
            custom2: custom_label(second, self.params.custom2_name.as_deref()),
        }
    }

    fn mp_post_once(
        &mut self,
        payload: &[u8],
    ) -> Result<(Vec<u8>, Option<SecretString>), MyPhoneError> {
        let key = Zeroizing::new(
            self.session
                .as_ref()
                .ok_or(MyPhoneError::Auth)?
                .key
                .expose_secret()
                .to_owned(),
        );
        let headers = [
            ("Accept", "application/octet-stream"),
            ("Content-Type", "application/octet-stream"),
            ("MyPhoneSession", key.as_str()),
            ("ngsw-bypass", "bypass"),
        ];
        let (status, body) = self.https_post("/MyPhone/MPWebService.asmx", &headers, payload)?;
        if matches!(status, 401 | 403) {
            return Err(MyPhoneError::Auth);
        }
        if status != 200 {
            return Err(MyPhoneError::Protocol);
        }
        if is_session_expired_response(&body)? {
            return Err(MyPhoneError::Auth);
        }
        Ok((body, None))
    }

    fn open_session(&mut self) -> Result<Option<SecretString>, MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            let need_token = self
                .access_token
                .as_ref()
                .is_none_or(|(_, exp)| Instant::now() >= *exp);
            if need_token {
                if let Some(r) = self.refresh_access_token()? {
                    rotated = Some(r);
                }
            }
            let auth_header = Zeroizing::new(format!(
                "Bearer {}",
                self.access_token
                    .as_ref()
                    .ok_or(MyPhoneError::Auth)?
                    .0
                    .expose_secret()
            ));
            let body = br#"{"name":"Webclient","version":"20.0.10.0","isHuman":true}"#;
            let headers = [
                ("Authorization", auth_header.as_str()),
                ("Content-Type", "application/json"),
                ("Accept", "application/json"),
            ];
            let (status, resp) =
                self.https_post("/webclient/api/MyPhone/session", &headers, body)?;
            if status == 200 {
                let v: serde_json::Value =
                    serde_json::from_slice(&resp).map_err(|_| MyPhoneError::Protocol)?;
                let sk = v["sessionKey"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(MyPhoneError::Protocol)?;
                let pass = v["pass"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(MyPhoneError::Protocol)?;
                self.session = Some(MyPhoneSession {
                    key: SecretString::new(sk.to_owned()),
                    pass: SecretString::new(pass.to_owned()),
                });
                return Ok(rotated);
            }
            if matches!(status, 401 | 403) && attempt == 0 {
                self.access_token = None;
                continue;
            }
            return Err(if matches!(status, 401 | 403) {
                MyPhoneError::Auth
            } else {
                MyPhoneError::Protocol
            });
        }
        Err(MyPhoneError::Auth)
    }

    fn refresh_access_token(&mut self) -> Result<Option<SecretString>, MyPhoneError> {
        let form = Zeroizing::new(format!(
            "grant_type=refresh_token&client_id=Webclient&refresh_token={}",
            percent_encode(self.refresh_token.expose_secret().trim())
        ));
        let headers = [
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Accept", "application/json"),
        ];
        let (status, resp) = self.https_post("/connect/token", &headers, form.as_bytes())?;
        if matches!(status, 400 | 401 | 403) {
            return Err(MyPhoneError::Auth);
        }
        if status != 200 {
            return Err(MyPhoneError::Protocol);
        }
        let v: serde_json::Value =
            serde_json::from_slice(&resp).map_err(|_| MyPhoneError::Protocol)?;
        let at = v["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(MyPhoneError::Protocol)?;
        let expires_in = v["expires_in"].as_u64().unwrap_or(60).clamp(30, 86_400);
        let ttl = Duration::from_secs(expires_in.saturating_sub(15).max(15));
        self.access_token = Some((SecretString::new(at.to_owned()), Instant::now() + ttl));
        let rotated = v["refresh_token"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != self.refresh_token.expose_secret().trim())
            .map(|s| {
                self.refresh_token = SecretString::new(s.to_owned());
                SecretString::new(s.to_owned())
            });
        Ok(rotated)
    }

    fn https_post(
        &self,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), MyPhoneError> {
        let mut tls = connect_tls(&self.host, self.port, &self.tls)?;
        let host_header = format_host_header(&self.host, self.port);
        let mut req = Zeroizing::new(Vec::with_capacity(256 + body.len()));
        let _ = write!(
            req,
            "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in headers {
            let _ = write!(req, "{k}: {v}\r\n");
        }
        req.extend_from_slice(b"\r\n");
        req.extend_from_slice(body);
        tls.write_all(&req).map_err(|_| MyPhoneError::Network)?;
        tls.flush().map_err(|_| MyPhoneError::Network)?;

        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match tls.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if raw.len() + n > MAX_HTTP_BODY + 16_384 {
                        return Err(MyPhoneError::Protocol);
                    }
                    raw.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
                Err(_) => return Err(MyPhoneError::Network),
            }
        }
        parse_http_response(&raw)
    }
}

fn https_get_tls(
    tls_cfg: &Arc<ClientConfig>,
    host: &str,
    port: u16,
    path: &str,
    headers: &[(&str, &str)],
    max_body: usize,
) -> Result<(u16, Option<String>, Vec<u8>), MyPhoneError> {
    https_get_until(tls_cfg, host, port, path, headers, max_body, || false)
}

fn https_get_until(
    tls_cfg: &Arc<ClientConfig>,
    host: &str,
    port: u16,
    path: &str,
    headers: &[(&str, &str)],
    max_body: usize,
    cancelled: impl Fn() -> bool,
) -> Result<(u16, Option<String>, Vec<u8>), MyPhoneError> {
    let mut tls = connect_tls(host, port, tls_cfg)?;
    let host_header = format_host_header(host, port);
    let mut req = Zeroizing::new(Vec::with_capacity(256 + path.len()));
    let _ = write!(
        req,
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n"
    );
    for (k, v) in headers {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    req.extend_from_slice(b"\r\n");
    tls.write_all(&req).map_err(|_| MyPhoneError::Network)?;
    tls.flush().map_err(|_| MyPhoneError::Network)?;

    let mut raw = Zeroizing::new(Vec::new());
    let mut chunk = [0u8; 4096];
    loop {
        if cancelled() {
            return Err(MyPhoneError::Network);
        }
        match tls.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > max_body + 16_384 {
                    return Err(MyPhoneError::Protocol);
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(_) => return Err(MyPhoneError::Network),
        }
    }
    parse_http_response_full(&raw, max_body)
}

/// Validate a 3CX provisioning URL (or JSON envelope containing `"url"`) and return `(host, port, path_and_query)`.
pub fn parse_provisioning_target(raw: &str) -> Result<(String, u16, String), MyPhoneError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > core_account::MAX_SIZE {
        return Err(MyPhoneError::Protocol);
    }
    let extracted: Zeroizing<String> = if trimmed.starts_with('{') {
        let v: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|_| MyPhoneError::Protocol)?;
        let u = v
            .get("url")
            .and_then(|s| s.as_str())
            .ok_or(MyPhoneError::Protocol)?;
        Zeroizing::new(u.trim().to_owned())
    } else {
        Zeroizing::new(trimmed.to_owned())
    };
    if extracted.contains(['\\', '#'])
        || extracted
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(MyPhoneError::Protocol);
    }
    let (scheme, rest) = extracted.split_once("://").ok_or(MyPhoneError::Protocol)?;
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(MyPhoneError::Protocol);
    }
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => return Err(MyPhoneError::Protocol),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(MyPhoneError::Protocol);
    }
    let (host, port) = if let Some(h) = authority.strip_prefix('[') {
        let end = h.find(']').ok_or(MyPhoneError::Protocol)?;
        let host = &h[..end];
        let after = &h[end + 1..];
        let port = if after.is_empty() {
            443
        } else {
            after
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .ok_or(MyPhoneError::Protocol)?
        };
        (host, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, p.parse::<u16>().map_err(|_| MyPhoneError::Protocol)?)
    } else {
        (authority, 443)
    };
    if host.is_empty()
        || port == 0
        || host
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':')))
    {
        return Err(MyPhoneError::Protocol);
    }
    let path_only = path_and_query.split('?').next().unwrap_or(path_and_query);
    let lower_path = path_only.to_ascii_lowercase();
    let allowed_path = lower_path.starts_with("/provisioning/")
        || lower_path.starts_with("/p/")
        || lower_path.starts_with("/p1/")
        || lower_path.ends_with(".3cxconfig");
    if !allowed_path || path_only.split('/').any(|seg| seg == "..") {
        return Err(MyPhoneError::Protocol);
    }
    Ok((host.to_owned(), port, path_and_query.to_owned()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProvisioningFetchError {
    InvalidUrl,
    Network,
    Redirect,
    Status(u16),
    InvalidPayload,
}

/// Download a 3CX provisioning config over strict system-CA HTTPS (same-origin redirects only).
pub fn fetch_provisioning_config(raw: &str) -> Result<(String, Zeroizing<Vec<u8>>), MyPhoneError> {
    let roots = system_roots()?;
    fetch_provisioning_config_detailed_with_roots(raw, roots).map_err(|e| match e {
        ProvisioningFetchError::Network => MyPhoneError::Network,
        _ => MyPhoneError::Protocol,
    })
}

pub fn fetch_provisioning_config_detailed(
    raw: &str,
) -> std::result::Result<(String, Zeroizing<Vec<u8>>), ProvisioningFetchError> {
    let roots = system_roots().map_err(|_| ProvisioningFetchError::Network)?;
    fetch_provisioning_config_detailed_with_roots(raw, roots)
}

fn fetch_provisioning_config_detailed_with_roots(
    raw: &str,
    roots: RootCertStore,
) -> std::result::Result<(String, Zeroizing<Vec<u8>>), ProvisioningFetchError> {
    use ProvisioningFetchError::*;
    let (orig_host, orig_port, mut path) =
        parse_provisioning_target(raw).map_err(|_| InvalidUrl)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls_cfg = Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| Network)?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    let headers = [("Accept", "application/xml, text/xml, */*")];
    for _ in 0..=3 {
        let (status, location, body) = https_get_tls(
            &tls_cfg,
            &orig_host,
            orig_port,
            &path,
            &headers,
            core_account::MAX_SIZE,
        )
        .map_err(|e| match e {
            MyPhoneError::Network => Network,
            _ => InvalidPayload,
        })?;
        if matches!(status, 301 | 302 | 307 | 308) {
            let loc = location.ok_or(Redirect)?;
            let next = if loc.starts_with('/') {
                format!(
                    "https://{}{}",
                    format_host_header(&orig_host, orig_port),
                    loc
                )
            } else {
                loc
            };
            let (next_host, next_port, next_path) =
                parse_provisioning_target(&next).map_err(|_| Redirect)?;
            if !next_host.eq_ignore_ascii_case(&orig_host) || next_port != orig_port {
                return Err(Redirect);
            }
            path = next_path;
            continue;
        }
        if status != 200 {
            return Err(Status(status));
        }
        if body.is_empty() || body.len() > core_account::MAX_SIZE {
            return Err(InvalidPayload);
        }
        return Ok((orig_host, Zeroizing::new(body)));
    }
    Err(Redirect)
}

fn wait_for_ws_start(ws: &mut WsStream, timeout: Duration) -> Result<(), MyPhoneError> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let slice = remaining.min(Duration::from_millis(500));
        match ws.read_message(slice)? {
            None => continue,
            Some(WsMessage::Text(t)) if t == "START" => return Ok(()),
            Some(WsMessage::Text(t)) if t == "NOT AUTH" || t == "STOP" => {
                return Err(MyPhoneError::Auth);
            }
            Some(WsMessage::Text(_)) | Some(WsMessage::Binary(_)) => continue,
        }
    }
    Err(MyPhoneError::Network)
}

fn connect_tls(
    host: &str,
    port: u16,
    tls_cfg: &Arc<ClientConfig>,
) -> Result<StreamOwned<ClientConnection, TcpStream>, MyPhoneError> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|_| MyPhoneError::Network)?
        .collect();
    let tcp = addrs
        .into_iter()
        .find_map(|addr| TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok())
        .ok_or(MyPhoneError::Network)?;
    let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
    let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));
    let server_name = ServerName::try_from(host.to_owned()).map_err(|_| MyPhoneError::Network)?;
    let conn = ClientConnection::new(Arc::clone(tls_cfg), server_name)
        .map_err(|_| MyPhoneError::Network)?;
    Ok(StreamOwned::new(conn, tcp))
}

fn format_host_header(host: &str, port: u16) -> String {
    if port == 443 {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    }
}

fn system_roots() -> Result<RootCertStore, MyPhoneError> {
    let mut store = RootCertStore::empty();
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(path) = std::env::var("SSL_CERT_FILE") {
        if !path.is_empty() {
            candidates.push(path);
        }
    }
    candidates.extend(
        [
            "/etc/ssl/cert.pem",
            "/etc/ssl/certs/ca-certificates.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
        ]
        .into_iter()
        .map(String::from),
    );
    for path in candidates {
        if let Ok(iter) = CertificateDer::pem_file_iter(&path) {
            for cert in iter.flatten() {
                let _ = store.add(cert);
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/bin/security")
        .args([
            "find-certificate",
            "-a",
            "-p",
            "/System/Library/Keychains/SystemRootCertificates.keychain",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    {
        if out.status.success() {
            for cert in CertificateDer::pem_slice_iter(&out.stdout).flatten() {
                let _ = store.add(cert);
            }
        }
    }
    if store.is_empty() {
        return Err(MyPhoneError::Network);
    }
    Ok(store)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{b:02X}"));
            }
        }
    }
    out
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), MyPhoneError> {
    let (status, _, body) = parse_http_response_full(raw, MAX_HTTP_BODY)?;
    Ok((status, body))
}

fn parse_http_response_full(
    raw: &[u8],
    max_body: usize,
) -> Result<(u16, Option<String>, Vec<u8>), MyPhoneError> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(MyPhoneError::Protocol)?;
    let head = std::str::from_utf8(&raw[..sep]).map_err(|_| MyPhoneError::Protocol)?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or(MyPhoneError::Protocol)?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(MyPhoneError::Protocol)?;
    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    let mut location: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            } else if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("location") {
                let loc = v.trim();
                if !loc.is_empty() {
                    location = Some(loc.to_owned());
                }
            }
        }
    }
    let body_raw = &raw[sep + 4..];
    let body = if chunked {
        let decoded = decode_chunked(body_raw, max_body)?;
        if decoded.len() > max_body {
            return Err(MyPhoneError::Protocol);
        }
        decoded
    } else if let Some(len) = content_length {
        if len > max_body || body_raw.len() < len {
            return Err(MyPhoneError::Protocol);
        }
        body_raw[..len].to_vec()
    } else {
        if body_raw.len() > max_body {
            return Err(MyPhoneError::Protocol);
        }
        body_raw.to_vec()
    };
    Ok((status, location, body))
}

fn sanitize_inline_image_data_url(raw: &str) -> Option<String> {
    if raw.len() > MAX_AVATAR_BYTES * 4 / 3 + 64 {
        return None;
    }
    let lower = raw.get(..32).unwrap_or(raw).to_ascii_lowercase();
    if [
        "data:image/png;base64,",
        "data:image/jpeg;base64,",
        "data:image/jpg;base64,",
        "data:image/gif;base64,",
        "data:image/webp;base64,",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
    {
        return Some(raw.to_owned());
    }
    None
}

fn resolve_https_image_target(
    base_host: &str,
    base_port: u16,
    raw: &str,
) -> Option<(String, u16, String)> {
    let raw = raw.trim();
    if raw.is_empty() || raw.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if raw.starts_with('/') && !raw.starts_with("//") {
        return Some((base_host.to_owned(), base_port, raw.to_owned()));
    }
    let rest = raw.strip_prefix("https://")?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = if let Some(h) = authority.strip_prefix('[') {
        let end = h.find(']')?;
        let host = &h[..end];
        let after = &h[end + 1..];
        let port = if after.is_empty() {
            443
        } else {
            after.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (host, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, p.parse::<u16>().ok()?)
    } else {
        (authority, 443)
    };
    if host.is_empty() || port == 0 {
        return None;
    }
    Some((host.to_owned(), port, path.to_owned()))
}

fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn decode_chunked(mut src: &[u8], max_body: usize) -> Result<Vec<u8>, MyPhoneError> {
    let mut out = Vec::new();
    loop {
        let crlf = src
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or(MyPhoneError::Protocol)?;
        let size_str = std::str::from_utf8(&src[..crlf])
            .map_err(|_| MyPhoneError::Protocol)?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len = usize::from_str_radix(size_str, 16).map_err(|_| MyPhoneError::Protocol)?;
        src = &src[crlf + 2..];
        if len == 0 {
            return Ok(out);
        }
        if len > max_body.saturating_sub(out.len()) || len > src.len().saturating_sub(2) {
            return Err(MyPhoneError::Protocol);
        }
        out.extend_from_slice(&src[..len]);
        if &src[len..len + 2] != b"\r\n" {
            return Err(MyPhoneError::Protocol);
        }
        src = &src[len + 2..];
    }
}

// --- Minimal pure-Rust Protobuf wire codec for 3CX MyPhone GenericMessage ---

fn push_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn push_tag(out: &mut Vec<u8>, field: u32, wire_type: u8) {
    push_varint(out, ((field as u64) << 3) | (wire_type as u64));
}

fn push_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    push_tag(out, field, 2);
    push_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64, MyPhoneError> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        let b = *buf.get(*pos).ok_or(MyPhoneError::Protocol)?;
        *pos += 1;
        val |= ((b & 0x7f) as u64)
            .checked_shl(shift)
            .ok_or(MyPhoneError::Protocol)?;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err(MyPhoneError::Protocol);
        }
    }
}

enum FieldVal<'a> {
    Varint(u64),
    Fixed32(u32),
    Bytes(&'a [u8]),
    Other,
}

fn read_fields(buf: &[u8]) -> Result<Vec<(u32, FieldVal<'_>)>, MyPhoneError> {
    let mut pos = 0;
    let mut out = Vec::new();
    while pos < buf.len() {
        let tag = read_varint(buf, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wt = (tag & 7) as u8;
        let val = match wt {
            0 => FieldVal::Varint(read_varint(buf, &mut pos)?),
            1 => {
                if pos + 8 > buf.len() {
                    return Err(MyPhoneError::Protocol);
                }
                pos += 8;
                FieldVal::Other
            }
            2 => {
                let len = read_varint(buf, &mut pos)? as usize;
                if pos + len > buf.len() {
                    return Err(MyPhoneError::Protocol);
                }
                let slice = &buf[pos..pos + len];
                pos += len;
                FieldVal::Bytes(slice)
            }
            5 => {
                if pos + 4 > buf.len() {
                    return Err(MyPhoneError::Protocol);
                }
                let raw = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
                pos += 4;
                FieldVal::Fixed32(raw)
            }
            _ => return Err(MyPhoneError::Protocol),
        };
        out.push((field, val));
    }
    Ok(out)
}

pub fn encode_get_system_parameters() -> Vec<u8> {
    let mut msg = Vec::new();
    push_tag(&mut msg, 1, 0);
    push_varint(&mut msg, 122);
    push_bytes(&mut msg, 122, &[]);
    msg
}

pub fn decode_system_parameters(raw: &[u8]) -> Result<Option<SystemParameters>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if let (210, FieldVal::Bytes(body)) = (field, val) {
            let mut params = SystemParameters::default();
            for (key, value) in read_fields(body)? {
                if let FieldVal::Bytes(bytes) = value {
                    match key {
                        3 => {
                            params.custom1_name = Some(String::from_utf8_lossy(bytes).into_owned())
                        }
                        4 => {
                            params.custom2_name = Some(String::from_utf8_lossy(bytes).into_owned())
                        }
                        _ => {}
                    }
                }
            }
            return Ok(Some(params));
        }
    }
    Ok(None)
}

/// GenericMessage { MessageId: 102, GetMyInfo: RequestMyInfo { DontSendVM: true } }
pub fn encode_get_my_info() -> Vec<u8> {
    let mut inner = Vec::new();
    push_tag(&mut inner, 1, 0);
    push_varint(&mut inner, 1);
    let mut msg = Vec::new();
    push_tag(&mut msg, 1, 0);
    push_varint(&mut msg, 102);
    push_bytes(&mut msg, 102, &inner);
    msg
}

/// GenericMessage { MessageId: 106, GetCallHistory: RequestCallHistory { CallType: 0, DnOwner?, RecordLimit, RecordOffset } }
pub fn encode_get_call_history(dn_owner: Option<&str>, limit: i32, offset: i32) -> Vec<u8> {
    let mut inner = Vec::new();
    // Field 1: CallType = 0 (AllCalls)
    push_tag(&mut inner, 1, 0);
    push_varint(&mut inner, 0);
    if let Some(dn) = dn_owner.map(str::trim).filter(|s| !s.is_empty()) {
        push_bytes(&mut inner, 2, dn.as_bytes());
    }
    push_tag(&mut inner, 3, 0);
    push_varint(&mut inner, limit.max(1) as u64);
    push_tag(&mut inner, 4, 0);
    push_varint(&mut inner, offset.max(0) as u64);
    let mut msg = Vec::new();
    push_tag(&mut msg, 1, 0);
    push_varint(&mut msg, 106);
    push_bytes(&mut msg, 106, &inner);
    msg
}

/// GenericMessage { MessageId: 103, ChangeStatus: RequestChangeStatus { ProfileId, OverrideProfileAction: 1 } }
pub fn encode_change_status(profile_id: i32) -> Vec<u8> {
    let mut inner = Vec::new();
    push_tag(&mut inner, 1, 0);
    push_varint(&mut inner, profile_id as i64 as u64);
    // Field 12: OverrideProfileAction = 1 (FPOverride_ResetOverrideProfile)
    push_tag(&mut inner, 12, 0);
    push_varint(&mut inner, 1);
    let mut msg = Vec::new();
    push_tag(&mut msg, 1, 0);
    push_varint(&mut msg, 103);
    push_bytes(&mut msg, 103, &inner);
    msg
}

fn encode_generic(message_id: u32, inner: &[u8]) -> Vec<u8> {
    let mut msg = Vec::new();
    push_tag(&mut msg, 1, 0);
    push_varint(&mut msg, message_id as u64);
    push_bytes(&mut msg, message_id, inner);
    msg
}

pub fn encode_get_group_infos() -> Vec<u8> {
    encode_generic(566, &[])
}

pub fn encode_get_voice_mails(offset: i32, limit: i32) -> Vec<u8> {
    let mut inner = Vec::new();
    push_tag(&mut inner, 3, 0);
    push_varint(&mut inner, offset.max(0) as u64);
    push_tag(&mut inner, 4, 0);
    push_varint(&mut inner, limit.clamp(1, 200) as u64);
    encode_generic(565, &inner)
}

pub fn encode_get_recordings(offset: i32, limit: i32) -> Vec<u8> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let timestamp = |seconds: i64| {
        let mut ts = Vec::new();
        push_tag(&mut ts, 1, 0);
        push_varint(&mut ts, seconds.max(0) as u64);
        ts
    };
    let mut inner = Vec::new();
    push_bytes(&mut inner, 1, &timestamp(now.saturating_sub(365 * 86_400)));
    push_bytes(&mut inner, 2, &timestamp(now.saturating_add(86_400)));
    push_tag(&mut inner, 3, 0);
    push_varint(&mut inner, 0);
    push_tag(&mut inner, 4, 0);
    push_varint(&mut inner, 0);
    push_tag(&mut inner, 5, 0);
    push_varint(&mut inner, offset.max(0) as u64);
    push_tag(&mut inner, 6, 0);
    push_varint(&mut inner, limit.clamp(1, 200) as u64);
    push_tag(&mut inner, 10, 0);
    push_varint(&mut inner, 0);
    let mut participant_filter = Vec::new();
    push_bytes(&mut participant_filter, 1, b"");
    push_bytes(&mut participant_filter, 2, b"");
    push_bytes(&mut participant_filter, 3, b"");
    push_bytes(&mut inner, 7, &participant_filter);
    push_bytes(&mut inner, 8, &participant_filter);
    push_bytes(&mut inner, 9, &participant_filter);
    push_bytes(&mut inner, 11, b"");
    encode_generic(184, &inner)
}

pub fn encode_get_transcription(id: i32) -> Vec<u8> {
    let mut inner = Vec::new();
    push_tag(&mut inner, 1, 0);
    push_varint(&mut inner, id as i64 as u64);
    encode_generic(564, &inner)
}

pub fn encode_set_voice_mail_heard(id: i32, heard: bool) -> Vec<u8> {
    let mut inner = Vec::new();
    push_tag(&mut inner, 1, 0);
    push_varint(&mut inner, id as i64 as u64);
    push_tag(&mut inner, 2, 0);
    push_varint(&mut inner, if heard { 1 } else { 0 });
    encode_generic(114, &inner)
}

/// Returns `true` when `GenericMessage` carries `200 LoginResponse` with `IsAuthenticated == false`.
fn is_session_expired_response(raw: &[u8]) -> Result<bool, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if field == 200 {
            if let FieldVal::Bytes(login_bytes) = val {
                let mut is_auth = false;
                for (f2, v2) in read_fields(login_bytes)? {
                    if f2 == 2 {
                        if let FieldVal::Varint(v) = v2 {
                            is_auth = v != 0;
                        }
                    }
                }
                return Ok(!is_auth);
            }
        }
    }
    Ok(false)
}

pub fn decode_my_info_update(raw: &[u8]) -> Result<Option<MyInfoUpdate>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if field == 201 {
            if let FieldVal::Bytes(info_bytes) = val {
                let mut action = None;
                let mut number = None;
                let mut current_profile = None;
                let mut has_override = None;
                let mut override_profile = None;
                let mut missed_calls_count = None;
                let mut contact_image = None;
                let mut has_connections = false;
                let mut voice_mail_hint = false;
                let mut profiles_action = None;
                let mut profiles = Vec::new();
                let mut groups = Vec::new();
                for (f2, v2) in read_fields(info_bytes)? {
                    match (f2, v2) {
                        (1, FieldVal::Varint(v)) => action = Some(v as i32),
                        (3, FieldVal::Bytes(b)) => {
                            number = Some(String::from_utf8_lossy(b).into_owned())
                        }
                        (10, FieldVal::Varint(v)) => current_profile = Some(v as i32),
                        (11, FieldVal::Bytes(_)) => voice_mail_hint = true,
                        (12, FieldVal::Bytes(group_ids_bytes)) => {
                            for (f3, v3) in read_fields(group_ids_bytes)? {
                                if let (2, FieldVal::Bytes(group_bytes)) = (f3, v3) {
                                    let mut group_id = 0i32;
                                    let mut group_name = None;
                                    let mut can_see_recordings = false;
                                    for (f4, v4) in read_fields(group_bytes)? {
                                        match (f4, v4) {
                                            (2, FieldVal::Varint(v)) => group_id = v as i32,
                                            (3, FieldVal::Bytes(b)) => {
                                                group_name =
                                                    Some(String::from_utf8_lossy(b).into_owned())
                                            }
                                            (15, FieldVal::Varint(v)) => {
                                                can_see_recordings = v != 0
                                            }
                                            _ => {}
                                        }
                                    }
                                    if group_id != 0 || group_name.is_some() {
                                        groups.push(MyGroupEntry {
                                            id: group_id,
                                            name: group_name,
                                            can_see_recordings,
                                        });
                                    }
                                }
                            }
                        }
                        (18, FieldVal::Bytes(_)) => has_connections = true,
                        (24, FieldVal::Varint(v)) => missed_calls_count = Some(v as i32),
                        (27, FieldVal::Varint(v)) => has_override = Some(v != 0),
                        (28, FieldVal::Varint(v)) => override_profile = Some(v as i32),
                        (38, FieldVal::Bytes(b)) => {
                            contact_image = Some(String::from_utf8_lossy(b).into_owned())
                        }
                        (13, FieldVal::Bytes(fp_bytes)) => {
                            for (f3, v3) in read_fields(fp_bytes)? {
                                match (f3, v3) {
                                    (1, FieldVal::Varint(v)) => profiles_action = Some(v as i32),
                                    (2, FieldVal::Bytes(item)) => {
                                        let mut id = 0i32;
                                        let mut name = String::new();
                                        let mut custom_name = None;
                                        for (f4, v4) in read_fields(item)? {
                                            match (f4, v4) {
                                                (2, FieldVal::Varint(v)) => id = v as i32,
                                                (3, FieldVal::Bytes(b)) => {
                                                    name = String::from_utf8_lossy(b).into_owned()
                                                }
                                                (5, FieldVal::Bytes(b)) => {
                                                    custom_name = Some(
                                                        String::from_utf8_lossy(b).into_owned(),
                                                    )
                                                }
                                                _ => {}
                                            }
                                        }
                                        if id != 0 || !name.is_empty() {
                                            profiles.push(ProfileEntry {
                                                id,
                                                name,
                                                custom_name,
                                            });
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                return Ok(Some(MyInfoUpdate {
                    action,
                    number,
                    current_profile,
                    has_override,
                    override_profile,
                    missed_calls_count,
                    contact_image,
                    has_connections,
                    voice_mail_hint,
                    profiles_action,
                    profiles,
                    groups,
                }));
            }
        }
    }
    Ok(None)
}

// GroupMember notifications are sparse. A missing field keeps its prior value,
// while an explicit false or empty string clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberPresence {
    registered: Option<bool>,
    dnd: Option<bool>,
    name: Option<String>,
    status: Option<String>,
    busy: Option<bool>,
    profile: Option<String>,
    temporary: Option<bool>,
    override_name: Option<String>,
    override_status: Option<String>,
    override_profile: Option<String>,
    ringing: Option<bool>,
}

impl MemberPresence {
    fn merge(&mut self, update: Self) -> bool {
        fn replace<T: PartialEq>(current: &mut Option<T>, value: Option<T>) -> bool {
            if value.is_none() || *current == value {
                return false;
            }
            *current = value;
            true
        }
        let mut changed = false;
        changed |= replace(&mut self.registered, update.registered);
        changed |= replace(&mut self.dnd, update.dnd);
        changed |= replace(&mut self.name, update.name);
        changed |= replace(&mut self.status, update.status);
        changed |= replace(&mut self.busy, update.busy);
        changed |= replace(&mut self.profile, update.profile);
        changed |= replace(&mut self.temporary, update.temporary);
        changed |= replace(&mut self.override_name, update.override_name);
        changed |= replace(&mut self.override_status, update.override_status);
        changed |= replace(&mut self.override_profile, update.override_profile);
        changed |= replace(&mut self.ringing, update.ringing);
        changed
    }

    fn effective(&self) -> ExtensionPresence {
        let temporary = self.temporary == Some(true);
        ExtensionPresence {
            registered: self.registered,
            busy: self.busy.unwrap_or_default(),
            ringing: self.ringing.unwrap_or_default(),
            dnd: self.dnd.unwrap_or_default(),
            profile: (if temporary {
                &self.override_profile
            } else {
                &self.profile
            })
            .clone()
            .unwrap_or_default(),
            name: (if temporary {
                &self.override_name
            } else {
                &self.name
            })
            .clone()
            .unwrap_or_default(),
            status: (if temporary {
                &self.override_status
            } else {
                &self.status
            })
            .clone()
            .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMemberEntry {
    pub presence: MemberPresence,
    pub action: i32,
    pub id: i32,
    pub extension: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub contact_image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMembersUpdate {
    pub action: i32,
    pub items: Vec<GroupMemberEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupUpdate {
    pub action: i32,
    pub id: i32,
    pub name: Option<String>,
    pub members: Option<GroupMembersUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedGroups {
    pub action: i32,
    pub items: Vec<GroupUpdate>,
}

fn decode_group_member(member_bytes: &[u8]) -> Result<GroupMemberEntry, MyPhoneError> {
    let mut entry = GroupMemberEntry {
        presence: MemberPresence::default(),
        action: 0,
        id: 0,
        extension: None,
        first_name: None,
        last_name: None,
        contact_image: None,
    };
    for (f5, v5) in read_fields(member_bytes)? {
        match (f5, v5) {
            (1, FieldVal::Varint(v)) => entry.action = v as i32,
            (2, FieldVal::Varint(v)) => entry.id = v as i32,
            (3, FieldVal::Bytes(b)) => {
                entry.extension = Some(String::from_utf8_lossy(b).into_owned())
            }
            (4, FieldVal::Bytes(b)) => {
                entry.first_name = Some(String::from_utf8_lossy(b).into_owned())
            }
            (5, FieldVal::Bytes(b)) => {
                entry.last_name = Some(String::from_utf8_lossy(b).into_owned())
            }
            (6, FieldVal::Varint(v)) => entry.presence.registered = Some(v != 0),
            (7, FieldVal::Varint(v)) => entry.presence.dnd = Some(v != 0),
            (8, FieldVal::Bytes(b)) => {
                entry.presence.name = Some(String::from_utf8_lossy(b).into_owned())
            }
            (9, FieldVal::Bytes(b)) => {
                entry.presence.status = Some(String::from_utf8_lossy(b).into_owned())
            }
            (11, FieldVal::Varint(v)) => entry.presence.busy = Some(v != 0),
            (14, FieldVal::Bytes(b)) => {
                entry.presence.profile = Some(String::from_utf8_lossy(b).into_owned())
            }
            (19, FieldVal::Varint(v)) => entry.presence.temporary = Some(v != 0),
            (20, FieldVal::Bytes(b)) => {
                entry.presence.override_name = Some(String::from_utf8_lossy(b).into_owned())
            }
            (21, FieldVal::Bytes(b)) => {
                entry.presence.override_status = Some(String::from_utf8_lossy(b).into_owned())
            }
            (23, FieldVal::Bytes(b)) => {
                entry.presence.override_profile = Some(String::from_utf8_lossy(b).into_owned())
            }
            (27, FieldVal::Varint(v)) => entry.presence.ringing = Some(v != 0),
            (28, FieldVal::Bytes(b)) => {
                entry.contact_image = Some(String::from_utf8_lossy(b).into_owned())
            }
            _ => {}
        }
    }
    Ok(entry)
}

fn decode_group_members(raw: &[u8]) -> Result<GroupMembersUpdate, MyPhoneError> {
    let mut update = GroupMembersUpdate {
        action: 0,
        items: Vec::new(),
    };
    for (f, v) in read_fields(raw)? {
        match (f, v) {
            (1, FieldVal::Varint(v)) => update.action = v as i32,
            (2, FieldVal::Bytes(member_bytes)) => {
                update.items.push(decode_group_member(member_bytes)?)
            }
            _ => {}
        }
    }
    Ok(update)
}

/// Decode `208 GroupsInfo`: per-group full/partial member updates streamed by the PBX.
pub fn decode_groups(raw: &[u8]) -> Result<Option<DecodedGroups>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if let (208, FieldVal::Bytes(groups_bytes)) = (field, val) {
            let mut message = DecodedGroups {
                action: 0,
                items: Vec::new(),
            };
            for (f2, v2) in read_fields(groups_bytes)? {
                match (f2, v2) {
                    (1, FieldVal::Varint(v)) => message.action = v as i32,
                    (2, FieldVal::Bytes(group_bytes)) => {
                        let mut update = GroupUpdate {
                            action: 0,
                            id: 0,
                            name: None,
                            members: None,
                        };
                        for (f3, v3) in read_fields(group_bytes)? {
                            match (f3, v3) {
                                (1, FieldVal::Varint(v)) => update.action = v as i32,
                                (2, FieldVal::Varint(v)) => update.id = v as i32,
                                (3, FieldVal::Bytes(b)) => {
                                    update.name = Some(String::from_utf8_lossy(b).into_owned())
                                }
                                (5, FieldVal::Bytes(members_bytes)) => {
                                    update.members = Some(decode_group_members(members_bytes)?)
                                }
                                _ => {}
                            }
                        }
                        if update.id != 0 {
                            message.items.push(update);
                        }
                    }
                    _ => {}
                }
            }
            return Ok(Some(message));
        }
    }
    Ok(None)
}

pub fn decode_group_infos(raw: &[u8]) -> Result<Option<GroupDirectorySnapshot>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if let (269, FieldVal::Bytes(payload)) = (field, val) {
            let mut snapshot = GroupDirectorySnapshot::default();
            for (f2, v2) in read_fields(payload)? {
                if let (1, FieldVal::Bytes(group_bytes)) = (f2, v2) {
                    let mut id = 0i32;
                    let mut name = String::new();
                    let mut can_see_recordings = false;
                    for (f3, v3) in read_fields(group_bytes)? {
                        match (f3, v3) {
                            (2, FieldVal::Varint(v)) => id = v as i32,
                            (3, FieldVal::Bytes(b)) => {
                                name = String::from_utf8_lossy(b).into_owned()
                            }
                            (15, FieldVal::Varint(v)) => can_see_recordings = v != 0,
                            _ => {}
                        }
                    }
                    let name = name.trim();
                    if id != 0 && !name.is_empty() {
                        snapshot.groups.push(ContactGroup {
                            id: id.to_string(),
                            name: name.to_owned(),
                        });
                        snapshot.recordings_permitted |= can_see_recordings;
                    }
                }
            }
            return Ok(Some(snapshot));
        }
    }
    Ok(None)
}

fn decode_voice_mails(raw: &[u8]) -> Result<Option<Vec<VoicemailItem>>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if let (268, FieldVal::Bytes(payload)) = (field, val) {
            let mut items = Vec::new();
            for (f2, v2) in read_fields(payload)? {
                if let (2, FieldVal::Bytes(item_bytes)) = (f2, v2) {
                    let mut id = 0i32;
                    let mut caller_id = String::new();
                    let mut caller_name = String::new();
                    let mut received = None;
                    let mut duration_ms = 0i32;
                    let mut unread = false;
                    let mut transcript = String::new();
                    let mut contact_name = None;
                    for (f3, v3) in read_fields(item_bytes)? {
                        match (f3, v3) {
                            (2, FieldVal::Varint(v)) => id = v as i32,
                            (5, FieldVal::Bytes(b)) => {
                                caller_id = String::from_utf8_lossy(b).into_owned()
                            }
                            (6, FieldVal::Bytes(b)) => {
                                caller_name = String::from_utf8_lossy(b).into_owned()
                            }
                            (7, FieldVal::Bytes(b)) => received = decode_datetime_utc(b)?,
                            (8, FieldVal::Varint(v)) => duration_ms = v as i32,
                            (9, FieldVal::Varint(v)) => unread = v != 0,
                            (10, FieldVal::Bytes(b)) => {
                                transcript = String::from_utf8_lossy(b).into_owned()
                            }
                            (11, FieldVal::Bytes(b)) => {
                                contact_name = decode_contact(b)?.full_name()
                            }
                            _ => {}
                        }
                    }
                    let from_name = [
                        caller_name.trim(),
                        contact_name.as_deref().unwrap_or("").trim(),
                    ]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .map(str::to_owned);
                    let transcript = transcript.trim();
                    items.push(VoicemailItem {
                        id: id.to_string(),
                        from_name,
                        from_number: caller_id.trim().to_owned(),
                        received_at_utc: received.unwrap_or(0),
                        duration_sec: ((duration_ms.max(0) as u64) + 500) / 1000,
                        unread,
                        transcript: (!transcript.is_empty()).then(|| transcript.to_owned()),
                    });
                }
            }
            return Ok(Some(items));
        }
    }
    Ok(None)
}

fn decode_timestamp_value(raw: &[u8]) -> Result<Option<i64>, MyPhoneError> {
    let mut seconds = None;
    for (f, v) in read_fields(raw)? {
        if let (1, FieldVal::Varint(v)) = (f, v) {
            let mut s = v as i64;
            if s > 100_000_000_000 {
                s /= 1000;
            }
            seconds = Some(s);
        }
    }
    Ok(seconds)
}

fn decode_recordings(
    raw: &[u8],
    own_extension: Option<&str>,
) -> Result<Option<Vec<RecordingItem>>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if field == 207 {
            return Ok(Some(Vec::new()));
        }
        if let (234, FieldVal::Bytes(payload)) = (field, val) {
            let mut out = Vec::new();
            for (f2, v2) in read_fields(payload)? {
                if let (1, FieldVal::Bytes(rec_bytes)) = (f2, v2) {
                    let mut id = 0i32;
                    let mut started = None;
                    let mut ended = None;
                    let mut summary = None;
                    let mut has_transcription = false;
                    let mut participants = Vec::new();
                    for (f3, v3) in read_fields(rec_bytes)? {
                        match (f3, v3) {
                            (1, FieldVal::Varint(v)) => id = v as i32,
                            (3, FieldVal::Bytes(b)) => started = decode_timestamp_value(b)?,
                            (4, FieldVal::Bytes(b)) => ended = decode_timestamp_value(b)?,
                            (6, FieldVal::Bytes(b)) => {
                                let text = String::from_utf8_lossy(b).trim().to_owned();
                                if !text.is_empty() {
                                    summary = Some(text);
                                }
                            }
                            (10, FieldVal::Varint(v)) => has_transcription = v != 0,
                            (5, FieldVal::Bytes(b)) => {
                                let mut dn_type = 0i32;
                                let mut dn = String::new();
                                let mut caller_id = String::new();
                                let mut dn_name = String::new();
                                let mut did = String::new();
                                let mut contact_name = None;
                                for (f4, v4) in read_fields(b)? {
                                    match (f4, v4) {
                                        (2, FieldVal::Varint(v)) => dn_type = v as i32,
                                        (3, FieldVal::Bytes(b)) => {
                                            dn = String::from_utf8_lossy(b).into_owned()
                                        }
                                        (4, FieldVal::Bytes(b)) => {
                                            caller_id = String::from_utf8_lossy(b).into_owned()
                                        }
                                        (5, FieldVal::Bytes(b)) => {
                                            dn_name = String::from_utf8_lossy(b).into_owned()
                                        }
                                        (6, FieldVal::Bytes(b)) => {
                                            did = String::from_utf8_lossy(b).into_owned()
                                        }
                                        (7, FieldVal::Bytes(b)) => {
                                            contact_name = decode_contact(b)?.full_name()
                                        }
                                        _ => {}
                                    }
                                }
                                participants.push((
                                    dn_type,
                                    dn,
                                    caller_id,
                                    dn_name,
                                    did,
                                    contact_name,
                                ));
                            }
                            _ => {}
                        }
                    }
                    if id == 0 {
                        continue;
                    }
                    let own = own_extension.unwrap_or("").trim();
                    let chosen = participants
                        .iter()
                        .find(|p| !own.is_empty() && p.1.trim() != own && !p.1.trim().is_empty())
                        .or_else(|| participants.first());
                    let Some((dn_type, dn, caller_id, dn_name, did, contact_name)) = chosen else {
                        continue;
                    };
                    let peer_name = [
                        contact_name.as_deref().unwrap_or("").trim(),
                        dn_name.trim(),
                        caller_id.trim(),
                        dn.trim(),
                        did.trim(),
                    ]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .map(str::to_owned);
                    let peer_number = [caller_id.trim(), dn.trim(), did.trim()]
                        .into_iter()
                        .find(|s| !s.is_empty())
                        .unwrap_or("")
                        .to_owned();
                    let started_at_utc = started.unwrap_or(0);
                    let duration_sec = match (started, ended) {
                        (Some(a), Some(b)) if b >= a => (b - a) as u64,
                        _ => 0,
                    };
                    let direction = if own.is_empty() || dn.trim() == own {
                        CallDirection::Incoming
                    } else if *dn_type == 1 {
                        CallDirection::Incoming
                    } else {
                        CallDirection::Outgoing
                    };
                    out.push(RecordingItem {
                        id: format!("rec-{id}"),
                        peer_name,
                        peer_number,
                        direction,
                        started_at_utc,
                        duration_sec,
                        summary,
                        has_transcription,
                        transcript: None,
                    });
                }
            }
            return Ok(Some(out));
        }
    }
    Ok(None)
}

fn decode_transcription(raw: &[u8]) -> Result<Option<String>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if let (267, FieldVal::Bytes(payload)) = (field, val) {
            for (f2, v2) in read_fields(payload)? {
                if let (2, FieldVal::Bytes(b)) = (f2, v2) {
                    return Ok(Some(String::from_utf8_lossy(b).into_owned()));
                }
            }
            return Ok(Some(String::new()));
        }
    }
    Ok(None)
}

#[derive(Default, Debug, Clone)]
struct DecodedLegQuality {
    codec: Option<String>,
    mos_from_pbx: Option<f32>,
    mos_to_pbx: Option<f32>,
    rtt: Option<f32>,
    rx_jitter: Option<f32>,
    rx_lost: Option<f32>,
    rx_packets: Option<i32>,
    tx_jitter: Option<f32>,
    tx_lost: Option<f32>,
    tx_packets: Option<i32>,
}

fn decode_leg_quality(raw: &[u8]) -> Result<DecodedLegQuality, MyPhoneError> {
    let mut leg = DecodedLegQuality::default();
    for (f, v) in read_fields(raw)? {
        match (f, v) {
            (5, FieldVal::Bytes(b)) => {
                let s = String::from_utf8_lossy(b).trim().to_owned();
                if !s.is_empty() {
                    leg.codec = Some(s);
                }
            }
            (6, FieldVal::Fixed32(bits)) => leg.mos_from_pbx = Some(f32::from_bits(bits)),
            (7, FieldVal::Fixed32(bits)) => leg.rtt = Some(f32::from_bits(bits)),
            (8, FieldVal::Fixed32(bits)) => leg.rx_jitter = Some(f32::from_bits(bits)),
            (9, FieldVal::Fixed32(bits)) => leg.rx_lost = Some(f32::from_bits(bits)),
            (10, FieldVal::Varint(v)) => leg.rx_packets = Some(v as i32),
            (11, FieldVal::Fixed32(bits)) => leg.mos_to_pbx = Some(f32::from_bits(bits)),
            (12, FieldVal::Fixed32(bits)) => leg.tx_jitter = Some(f32::from_bits(bits)),
            (13, FieldVal::Fixed32(bits)) => leg.tx_lost = Some(f32::from_bits(bits)),
            (14, FieldVal::Varint(v)) => leg.tx_packets = Some(v as i32),
            _ => {}
        }
    }
    Ok(leg)
}

fn decode_quality_report(raw: &[u8], call_key: &str) -> Result<QualityReport, MyPhoneError> {
    let mut summary = 0i32;
    let mut mos = None;
    let mut legs = Vec::new();
    for (f, v) in read_fields(raw)? {
        match (f, v) {
            (2, FieldVal::Varint(v)) => summary = v as i32,
            (3, FieldVal::Bytes(b)) => legs.push(decode_leg_quality(b)?),
            (4, FieldVal::Bytes(b)) => legs.push(decode_leg_quality(b)?),
            (6, FieldVal::Fixed32(bits)) => mos = Some(f32::from_bits(bits)),
            _ => {}
        }
    }
    let positive = |v: Option<f32>| v.filter(|x| x.is_finite() && *x > 0.0);
    let mos = mos
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| {
            legs.iter()
                .flat_map(|l| [l.mos_from_pbx, l.mos_to_pbx])
                .filter_map(positive)
                .reduce(f32::max)
        })
        .map(f64::from);
    let jitter_ms = legs
        .iter()
        .flat_map(|l| [l.rx_jitter, l.tx_jitter])
        .filter_map(positive)
        .reduce(f32::max)
        .map(f64::from);
    let latency_ms = legs
        .iter()
        .filter_map(|l| positive(l.rtt))
        .reduce(f32::max)
        .map(f64::from);
    let total_packets: i64 = legs
        .iter()
        .map(|l| l.rx_packets.unwrap_or(0).max(0) as i64 + l.tx_packets.unwrap_or(0).max(0) as i64)
        .sum();
    let total_lost: f64 = legs
        .iter()
        .map(|l| {
            l.rx_lost.filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0) as f64
                + l.tx_lost.filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0) as f64
        })
        .sum();
    let has_lost = legs
        .iter()
        .any(|l| l.rx_lost.is_some() || l.tx_lost.is_some());
    let packet_loss_pct = if has_lost {
        if total_packets > 0 {
            Some((total_lost / total_packets as f64) * 100.0)
        } else {
            Some(total_lost)
        }
    } else {
        None
    };
    let codec = legs.iter().find_map(|l| l.codec.clone());
    let grade = match summary {
        1 => Some("良好".to_owned()),
        2..=7 => Some("网络质量".to_owned()),
        8..=10 => Some("PBX 侧".to_owned()),
        _ => None,
    };
    Ok(QualityReport {
        call_key: call_key.to_owned(),
        grade,
        mos,
        jitter_ms,
        packet_loss_pct,
        latency_ms,
        codec,
    })
}

#[derive(Clone)]
struct PostContext {
    host: String,
    port: u16,
    tls: Arc<ClientConfig>,
    session_key: String,
}

impl PostContext {
    fn post_mp(&self, body: &[u8]) -> Result<Vec<u8>, MyPhoneError> {
        let headers = [
            ("Accept", "application/octet-stream"),
            ("Content-Type", "application/octet-stream"),
            ("MyPhoneSession", self.session_key.as_str()),
            ("ngsw-bypass", "bypass"),
        ];
        let mut tls = connect_tls(&self.host, self.port, &self.tls)?;
        let host_header = format_host_header(&self.host, self.port);
        let mut req = Zeroizing::new(Vec::with_capacity(256 + body.len()));
        let _ = write!(
            req,
            "POST /MyPhone/MPWebService.asmx HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in headers {
            let _ = write!(req, "{k}: {v}\r\n");
        }
        req.extend_from_slice(b"\r\n");
        req.extend_from_slice(body);
        tls.write_all(&req).map_err(|_| MyPhoneError::Network)?;
        tls.flush().map_err(|_| MyPhoneError::Network)?;
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match tls.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if raw.len() + n > MAX_HTTP_BODY + 16_384 {
                        return Err(MyPhoneError::Protocol);
                    }
                    raw.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
                Err(_) => return Err(MyPhoneError::Network),
            }
        }
        let (status, body) = parse_http_response(&raw)?;
        if matches!(status, 401 | 403) {
            return Err(MyPhoneError::Auth);
        }
        if status != 200 {
            return Err(MyPhoneError::Protocol);
        }
        if is_session_expired_response(&body)? {
            return Err(MyPhoneError::Auth);
        }
        Ok(body)
    }
}

pub struct BootstrapResult {
    pub presence: PresenceProfile,
    pub labels: ProfileLabels,
    pub rotated: Option<SecretString>,
    pub voicemails: Option<Vec<VoicemailItem>>,
    pub recordings: Vec<RecordingItem>,
    pub recordings_permitted: bool,
    pub history: Option<(Vec<CallHistoryItem>, BTreeMap<String, QualityReport>)>,
}

pub struct MediaDownload {
    tls: Arc<ClientConfig>,
    host: String,
    port: u16,
    path: String,
    bearer: Zeroizing<String>,
}

impl MediaDownload {
    pub fn fetch(self, cancelled: impl Fn() -> bool) -> Result<Vec<u8>, MyPhoneError> {
        // Never follow redirects with the PBX bearer token.
        let (status, _, body) = https_get_until(
            &self.tls,
            &self.host,
            self.port,
            &self.path,
            &[
                ("Accept", "audio/wav"),
                ("Authorization", self.bearer.as_str()),
            ],
            128 * 1024 * 1024,
            cancelled,
        )?;
        match status {
            200 if !body.is_empty() => Ok(body),
            401 | 403 => Err(MyPhoneError::Auth),
            _ => Err(MyPhoneError::Protocol),
        }
    }
}

struct ImageContext {
    host: String,
    port: u16,
    tls: Arc<ClientConfig>,
    access_token: Option<String>,
    session_key: Option<String>,
}

impl ImageContext {
    fn fetch(&self, raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(data) = sanitize_inline_image_data_url(trimmed) {
            return Some(data);
        }
        let mut target = resolve_https_image_target(&self.host, self.port, trimmed)?;
        for _ in 0..3 {
            let same_origin = target.0.eq_ignore_ascii_case(&self.host) && target.1 == self.port;
            let mut headers: Vec<(&str, &str)> = vec![("Accept", "image/*")];
            if same_origin {
                headers.push(("ngsw-bypass", "bypass"));
            }
            let fetch_once = |extra_auth: bool| {
                let mut hs = headers.clone();
                let auth_val = if extra_auth {
                    self.access_token
                        .as_ref()
                        .map(|t| Zeroizing::new(format!("Bearer {t}")))
                } else {
                    None
                };
                let sess_val = if extra_auth {
                    self.session_key.as_ref().map(|k| Zeroizing::new(k.clone()))
                } else {
                    None
                };
                if let Some(a) = &auth_val {
                    hs.push(("Authorization", a.as_str()));
                }
                if let Some(s) = &sess_val {
                    hs.push(("MyPhoneSession", s.as_str()));
                }
                https_get_tls(
                    &self.tls,
                    &target.0,
                    target.1,
                    &target.2,
                    &hs,
                    MAX_AVATAR_BYTES,
                )
            };
            let Ok((status, location, body)) = fetch_once(false) else {
                return None;
            };
            let (status, location, body) = if same_origin && matches!(status, 401 | 403) {
                match fetch_once(true) {
                    Ok(res) => res,
                    Err(_) => return None,
                }
            } else {
                (status, location, body)
            };
            if matches!(status, 301 | 302 | 307 | 308) {
                let loc = location?;
                target = resolve_https_image_target(&target.0, target.1, &loc)?;
                continue;
            }
            if status != 200 || body.is_empty() || body.len() > MAX_AVATAR_BYTES {
                return None;
            }
            let mime = detect_image_mime(&body)?;
            return Some(format!("data:{mime};base64,{}", base64_encode(&body)));
        }
        None
    }
}

pub struct AvatarResolver {
    ctx: ImageContext,
    own_raw: Option<String>,
    own_existing: Option<String>,
    peers: Vec<(String, String)>,
    existing: BTreeMap<String, String>,
}

impl AvatarResolver {
    pub fn resolve(
        &self,
        own_ready: impl FnOnce(&str),
    ) -> (Option<String>, BTreeMap<String, String>) {
        let own = self.own_existing.clone().or_else(|| {
            let avatar = self.ctx.fetch(self.own_raw.as_deref()?)?;
            own_ready(&avatar);
            Some(avatar)
        });
        if self.peers.is_empty() {
            return (own, self.existing.clone());
        }
        let mut jobs: std::collections::VecDeque<(String, String)> =
            std::collections::VecDeque::new();
        for (peer, raw) in &self.peers {
            jobs.push_back((peer.clone(), raw.clone()));
        }
        let queue = std::sync::Mutex::new(jobs);
        let (tx, rx) = std::sync::mpsc::channel::<(String, Option<String>)>();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let ctx = &self.ctx;
                let queue = &queue;
                let tx = tx.clone();
                scope.spawn(move || loop {
                    let job = queue.lock().ok().and_then(|mut q| q.pop_front());
                    let Some((peer, raw)) = job else {
                        break;
                    };
                    let value = ctx.fetch(&raw);
                    let _ = tx.send((peer, value));
                });
            }
        });
        drop(tx);
        let mut peers = self.existing.clone();
        for (peer, value) in rx {
            if let Some(value) = value {
                peers.insert(peer, value);
            }
        }
        (own, peers)
    }
}

#[derive(Default)]
struct DecodedContact {
    first_name: String,
    last_name: String,
    number: String,
    extension_number: String,
    contact_image: String,
}

impl DecodedContact {
    fn full_name(&self) -> Option<String> {
        let first = self.first_name.trim();
        let last = self.last_name.trim();
        let combined = match (first.is_empty(), last.is_empty()) {
            (true, true) => String::new(),
            (false, true) => first.to_owned(),
            (true, false) => last.to_owned(),
            (false, false) => format!("{first} {last}"),
        };
        (!combined.is_empty()).then_some(combined)
    }
}

fn decode_contact(raw: &[u8]) -> Result<DecodedContact, MyPhoneError> {
    let mut c = DecodedContact::default();
    for (f, v) in read_fields(raw)? {
        if let FieldVal::Bytes(b) = v {
            match f {
                2 => c.first_name = String::from_utf8_lossy(b).into_owned(),
                3 => c.last_name = String::from_utf8_lossy(b).into_owned(),
                4 => c.number = String::from_utf8_lossy(b).into_owned(),
                5 => c.extension_number = String::from_utf8_lossy(b).into_owned(),
                19 => c.contact_image = String::from_utf8_lossy(b).into_owned(),
                _ => {}
            }
        }
    }
    Ok(c)
}

fn decode_datetime_utc(raw: &[u8]) -> Result<Option<i64>, MyPhoneError> {
    let (mut y, mut m, mut d, mut hh, mut mm, mut ss) = (0i32, 0i32, 0i32, 0i32, 0i32, 0i32);
    for (f, v) in read_fields(raw)? {
        if let FieldVal::Varint(n) = v {
            match f {
                1 => y = n as i32,
                2 => m = n as i32,
                3 => d = n as i32,
                4 => hh = n as i32,
                5 => mm = n as i32,
                6 => ss = n as i32,
                _ => {}
            }
        }
    }
    if y < 1970 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Ok(None);
    }
    let days = days_from_civil(y as i64, m as u32, d as u32);
    let secs = days * 86_400
        + (hh.clamp(0, 23) as i64) * 3600
        + (mm.clamp(0, 59) as i64) * 60
        + (ss.clamp(0, 59) as i64);
    Ok(Some(secs))
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn is_anonymous_number(s: &str) -> bool {
    let t = s.trim().to_ascii_lowercase();
    t.is_empty()
        || matches!(
            t.as_str(),
            "anonymous" | "unknown" | "private" | "restricted" | "unavailable" | "withheld"
        )
}

pub type DecodedCallHistory = (Vec<CallHistoryItem>, Vec<(String, String)>);

pub struct DecodedCallHistoryFull {
    pub items: Vec<CallHistoryItem>,
    pub images: Vec<(String, String)>,
    pub quality_reports: BTreeMap<String, QualityReport>,
}

/// Decode `204 CallHistory` (`ResponseCallHistory`) into normalized `CallHistoryItem`s and
/// any `(peer_number, contact_image)` hints discovered on `PartyContact`.
pub fn decode_call_history(
    raw: &[u8],
    account_id: &AccountId,
) -> Result<Option<DecodedCallHistory>, MyPhoneError> {
    Ok(decode_call_history_full(raw, account_id)?.map(|decoded| (decoded.items, decoded.images)))
}

pub fn decode_call_history_full(
    raw: &[u8],
    account_id: &AccountId,
) -> Result<Option<DecodedCallHistoryFull>, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if let (204, FieldVal::Bytes(resp_bytes)) = (field, val) {
            let mut items = Vec::new();
            let mut images = Vec::new();
            let mut quality_reports = BTreeMap::new();
            for (f2, v2) in read_fields(resp_bytes)? {
                if let (1, FieldVal::Bytes(rec_bytes)) = (f2, v2) {
                    let mut rec_id = 0i32;
                    let mut conn_bytes: Option<&[u8]> = None;
                    let mut quality_bytes: Vec<&[u8]> = Vec::new();
                    for (f3, v3) in read_fields(rec_bytes)? {
                        match (f3, v3) {
                            (2, FieldVal::Varint(v)) => rec_id = v as i32,
                            (3, FieldVal::Bytes(b)) => conn_bytes = Some(b),
                            (4, FieldVal::Bytes(b)) => quality_bytes.push(b),
                            _ => {}
                        }
                    }
                    let Some(cb) = conn_bytes else {
                        continue;
                    };
                    for (f4, v4) in read_fields(cb)? {
                        if let (1, FieldVal::Bytes(party_bytes)) = (f4, v4) {
                            let mut party_id = 0i32;
                            let mut started = None;
                            let mut connected = None;
                            let mut ended = None;
                            let mut party_dn = String::new();
                            let mut party_dn_type = 0i32;
                            let mut party_dn_name = String::new();
                            let mut party_caller_id = String::new();
                            let mut call_type = 0i32;
                            let mut contact: Option<DecodedContact> = None;

                            for (f5, v5) in read_fields(party_bytes)? {
                                match (f5, v5) {
                                    (1, FieldVal::Varint(v)) => party_id = v as i32,
                                    (2, FieldVal::Bytes(b)) => started = decode_datetime_utc(b)?,
                                    (3, FieldVal::Bytes(b)) => connected = decode_datetime_utc(b)?,
                                    (4, FieldVal::Bytes(b)) => ended = decode_datetime_utc(b)?,
                                    (5, FieldVal::Bytes(b)) => {
                                        party_dn = String::from_utf8_lossy(b).into_owned()
                                    }
                                    (6, FieldVal::Varint(v)) => party_dn_type = v as i32,
                                    (7, FieldVal::Bytes(b)) => {
                                        party_dn_name = String::from_utf8_lossy(b).into_owned()
                                    }
                                    (8, FieldVal::Bytes(b)) => {
                                        party_caller_id = String::from_utf8_lossy(b).into_owned()
                                    }
                                    (14, FieldVal::Varint(v)) => call_type = v as i32,
                                    (15, FieldVal::Bytes(b)) => {
                                        contact = Some(decode_contact(b)?);
                                    }
                                    _ => {}
                                }
                            }
                            let Some(started_at_utc) = started else {
                                continue;
                            };
                            let (direction, result) = match call_type {
                                1 => (CallDirection::Incoming, CallResult::Missed),
                                2 => (
                                    CallDirection::Incoming,
                                    if connected.is_some() {
                                        CallResult::Answered
                                    } else {
                                        CallResult::Missed
                                    },
                                ),
                                3 => (
                                    CallDirection::Outgoing,
                                    if connected.is_some() {
                                        CallResult::Answered
                                    } else {
                                        CallResult::NoAnswer
                                    },
                                ),
                                _ => (
                                    CallDirection::Incoming,
                                    if connected.is_some() {
                                        CallResult::Answered
                                    } else {
                                        CallResult::Missed
                                    },
                                ),
                            };
                            let raw_number = if party_dn_type == 128 {
                                [
                                    party_caller_id.trim(),
                                    contact.as_ref().map_or("", |c| c.number.trim()),
                                    party_dn.trim(),
                                ]
                                .into_iter()
                                .find(|s| !s.is_empty())
                                .unwrap_or("")
                                .to_owned()
                            } else {
                                [
                                    party_dn.trim(),
                                    party_caller_id.trim(),
                                    contact.as_ref().map_or("", |c| c.extension_number.trim()),
                                    contact.as_ref().map_or("", |c| c.number.trim()),
                                ]
                                .into_iter()
                                .find(|s| !s.is_empty())
                                .unwrap_or("")
                                .to_owned()
                            };
                            let anonymous = is_anonymous_number(&raw_number);
                            let peer_number = if anonymous { String::new() } else { raw_number };
                            let peer_name = if anonymous {
                                None
                            } else {
                                contact
                                    .as_ref()
                                    .and_then(DecodedContact::full_name)
                                    .or_else(|| {
                                        let n = party_dn_name.trim();
                                        (!n.is_empty() && n != peer_number).then(|| n.to_owned())
                                    })
                            };
                            if !peer_number.is_empty() {
                                if let Some(img) = contact
                                    .as_ref()
                                    .map(|c| c.contact_image.trim())
                                    .filter(|s| !s.is_empty())
                                {
                                    images.push((peer_number.clone(), img.to_owned()));
                                }
                            }
                            let duration_sec = match (connected, ended) {
                                (Some(a), Some(e)) if e >= a => (e - a) as u64,
                                _ => 0,
                            };
                            let server_id = format!("3cx:{rec_id}:{party_id}");
                            items.push(CallHistoryItem {
                                account_id: account_id.clone(),
                                server_id: Some(server_id.clone()),
                                call_id: None,
                                direction,
                                peer_name,
                                peer_number,
                                anonymous,
                                result,
                                started_at_utc,
                                answered_at_utc: connected,
                                ended_at_utc: ended,
                                duration_sec,
                                source: HistorySource::Server,
                                sync_status: SyncStatus::Synced,
                            });
                            if !quality_bytes.is_empty() {
                                if let Ok(report) =
                                    decode_quality_report(quality_bytes[0], &server_id)
                                {
                                    quality_reports.insert(server_id, report);
                                }
                            }
                        }
                    }
                }
            }
            return Ok(Some(DecodedCallHistoryFull {
                items,
                images,
                quality_reports,
            }));
        }
    }
    Ok(None)
}

pub fn decode_ack_ok(raw: &[u8]) -> Result<bool, MyPhoneError> {
    let mut saw_ack = false;
    let mut success = false;
    for (field, val) in read_fields(raw)? {
        if field == 207 {
            if let FieldVal::Bytes(ack) = val {
                saw_ack = true;
                for (f2, v2) in read_fields(ack)? {
                    if f2 == 1 {
                        if let FieldVal::Varint(v) = v2 {
                            success = v != 0;
                        }
                    }
                }
            }
        } else if field == 201 {
            return Ok(true);
        }
    }
    if saw_ack {
        Ok(success)
    } else {
        Err(MyPhoneError::Protocol)
    }
}

fn profile_from_entry(entry: &ProfileEntry) -> Option<PresenceProfile> {
    use PresenceProfile::*;
    match entry.name.trim().to_ascii_lowercase().as_str() {
        "available" => Some(Available),
        "away" => Some(Away),
        "out of office" | "dnd" | "do not disturb" => Some(Dnd),
        "custom 1" | "custom1" => Some(Custom1),
        "custom 2" | "custom2" => Some(Custom2),
        _ => None,
    }
}

// Reserve canonical slots first, then PBX names, then assign remaining entries in wire order.
fn custom_slots<'a>(
    entries: &'a [ProfileEntry],
    params: &SystemParameters,
) -> [Option<&'a ProfileEntry>; 2] {
    let mut slots = [PresenceProfile::Custom1, PresenceProfile::Custom2]
        .map(|key| entries.iter().find(|e| profile_from_entry(e) == Some(key)));
    let mut remaining = entries.iter().filter(|e| profile_from_entry(e).is_none());
    for (i, name) in [&params.custom1_name, &params.custom2_name]
        .into_iter()
        .enumerate()
    {
        if let (None, Some(name)) = (slots[i], name) {
            let name = name.trim().to_lowercase();
            if !name.is_empty() {
                slots[i] = remaining.clone().find(|e| {
                    e.name.trim().to_lowercase() == name
                        && !slots.iter().flatten().any(|taken| taken.id == e.id)
                });
            }
        }
    }
    for i in 0..2 {
        if slots[i].is_none() {
            slots[i] = remaining.find(|e| !slots.iter().flatten().any(|taken| taken.id == e.id));
        }
    }
    slots
}

fn is_generic_custom_name(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "custom 1" | "custom1" | "custom 2" | "custom2"
    )
}

fn custom_label(entry: Option<&ProfileEntry>, system: Option<&str>) -> Option<String> {
    [
        entry.and_then(|e| e.custom_name.as_deref()),
        system,
        entry
            .filter(|e| profile_from_entry(e).is_none())
            .map(|e| e.name.as_str()),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|s| !s.is_empty() && !is_generic_custom_name(s))
    .map(str::to_owned)
}

fn find_profile_id(
    entries: &[ProfileEntry],
    target: PresenceProfile,
    params: &SystemParameters,
) -> Option<i32> {
    match target {
        PresenceProfile::Custom1 => custom_slots(entries, params)[0],
        PresenceProfile::Custom2 => custom_slots(entries, params)[1],
        _ => entries
            .iter()
            .find(|e| profile_from_entry(e) == Some(target)),
    }
    .map(|e| e.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_server_ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(10 + payload.len());
        out.push(0x80 | (opcode & 0x0f));
        if payload.len() < 126 {
            out.push(payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            out.push(126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    fn encode_ack(ok: bool, msg_text: &str) -> Vec<u8> {
        let mut ack = Vec::new();
        push_tag(&mut ack, 1, 0);
        push_varint(&mut ack, u64::from(ok));
        if !msg_text.is_empty() {
            push_bytes(&mut ack, 3, msg_text.as_bytes());
        }
        let mut msg = Vec::new();
        push_tag(&mut msg, 1, 0);
        push_varint(&mut msg, 207);
        push_bytes(&mut msg, 207, &ack);
        msg
    }

    #[test]
    fn protobuf_my_info_and_change_status_roundtrip() {
        assert_eq!(
            encode_get_my_info(),
            vec![0x08, 0x66, 0xb2, 0x06, 0x02, 0x08, 0x01]
        );
        let change = encode_change_status(1502);
        let top = read_fields(&change).unwrap();
        assert!(matches!(top[0], (1, FieldVal::Varint(103))));
        let (103, FieldVal::Bytes(inner)) = top[1] else {
            panic!("expected ChangeStatus payload");
        };
        let inner_fields = read_fields(inner).unwrap();
        assert!(matches!(inner_fields[0], (1, FieldVal::Varint(1502))));
        assert!(matches!(inner_fields[1], (12, FieldVal::Varint(1))));

        // FullUpdate MyExtensionInfo with override active
        let mut items = Vec::new();
        push_tag(&mut items, 1, 0);
        push_varint(&mut items, 1);
        for (id, name, custom) in [
            (10, "Available", ""),
            (11, "Away", ""),
            (12, "Out of office", ""),
            (13, "Custom 1", " Extension "),
            (14, "Custom2", " "),
        ] {
            let mut p = Vec::new();
            push_tag(&mut p, 2, 0);
            push_varint(&mut p, id);
            push_bytes(&mut p, 3, name.as_bytes());
            if !custom.is_empty() {
                push_bytes(&mut p, 5, custom.as_bytes());
            }
            push_bytes(&mut items, 2, &p);
        }
        let mut info = Vec::new();
        push_tag(&mut info, 1, 0);
        push_varint(&mut info, 1);
        push_tag(&mut info, 10, 0);
        push_varint(&mut info, 10);
        push_bytes(&mut info, 13, &items);
        push_tag(&mut info, 27, 0);
        push_varint(&mut info, 1);
        push_tag(&mut info, 28, 0);
        push_varint(&mut info, 12);
        let mut msg = Vec::new();
        push_tag(&mut msg, 1, 0);
        push_varint(&mut msg, 201);
        push_bytes(&mut msg, 201, &info);

        let decoded = decode_my_info_update(&msg).unwrap().unwrap();
        assert_eq!(decoded.current_profile, Some(10));
        assert_eq!(decoded.has_override, Some(true));
        assert_eq!(decoded.override_profile, Some(12));
        let params = SystemParameters {
            custom1_name: Some("Lunch 22".into()),
            custom2_name: Some(" Bussiness Trip ".into()),
        };
        for (i, key) in ALL_PROFILES.into_iter().enumerate() {
            assert_eq!(
                find_profile_id(&decoded.profiles, key, &params),
                Some(10 + i as i32)
            );
        }
        let [one, two] = custom_slots(&decoded.profiles, &params);
        assert_eq!(
            custom_label(one, params.custom1_name.as_deref()).as_deref(),
            Some("Extension")
        );
        assert_eq!(
            custom_label(two, params.custom2_name.as_deref()).as_deref(),
            Some("Bussiness Trip")
        );
        assert_eq!(custom_label(two, None), None);
    }

    const ALL_PROFILES: [PresenceProfile; 5] = [
        PresenceProfile::Available,
        PresenceProfile::Away,
        PresenceProfile::Dnd,
        PresenceProfile::Custom1,
        PresenceProfile::Custom2,
    ];

    #[test]
    fn renamed_slots_reserve_explicit_and_system_matches_before_fallback() {
        let mut entries = [" Trip ", "Break", "Do Not Disturb"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| ProfileEntry {
                id: i as i32,
                name: name.into(),
                custom_name: None,
            })
            .collect::<Vec<_>>();
        let params = SystemParameters {
            custom1_name: None,
            custom2_name: Some("TRIP".into()),
        };
        let ids = |entries: &[ProfileEntry], params: &SystemParameters| {
            custom_slots(entries, params).map(|p| p.map(|e| e.id))
        };
        assert_eq!(ids(&entries, &Default::default()), [Some(0), Some(1)]);
        assert_eq!(
            custom_label(Some(&entries[0]), None).as_deref(),
            Some("Trip")
        );
        assert_eq!(ids(&entries, &params), [Some(1), Some(0)]);
        assert_eq!(ids(&entries[..1], &params), [None, Some(0)]);
        entries[1].name = "CUSTOM 2".into();
        assert_eq!(ids(&entries, &params), [Some(0), Some(1)]);
        assert_eq!(ids(&entries[1..], &params), [None, Some(1)]);

        // Placeholder "Custom 2" in per-extension CustomName must not shadow real PBX name,
        // and falls back to None (UI localized default) when PBX also has no custom label.
        let placeholder = ProfileEntry {
            id: 14,
            name: "Custom 2".into(),
            custom_name: Some("Custom 2".into()),
        };
        assert_eq!(
            custom_label(Some(&placeholder), Some("Bussiness Trip")).as_deref(),
            Some("Bussiness Trip")
        );
        assert_eq!(custom_label(Some(&placeholder), Some("Custom 2")), None);
    }

    fn system_message(first: Option<&str>, second: Option<&str>) -> Vec<u8> {
        let mut body = Vec::new();
        if let Some(v) = first {
            push_bytes(&mut body, 3, v.as_bytes());
        }
        if let Some(v) = second {
            push_bytes(&mut body, 4, v.as_bytes());
        }
        let mut msg = Vec::new();
        push_tag(&mut msg, 1, 0);
        push_varint(&mut msg, 210);
        push_bytes(&mut msg, 210, &body);
        msg
    }

    #[test]
    fn ack_decoding_chunked_http_and_base64() {
        let ack = encode_ack(true, "Request has been processed successfully");
        assert!(decode_ack_ok(&ack).unwrap());
        assert!(decode_my_info_update(&ack).unwrap().is_none());

        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"fo"), "Zm8=");

        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"Wikipedia");
    }

    #[test]
    fn loopback_tls_ws_myinfo_change_status_and_remote_push() {
        for delivery in ["http", "ws", "omitted"] {
            loopback_presence(delivery);
        }
    }

    fn test_server() -> (
        RootCertStore,
        Arc<rustls::ServerConfig>,
        std::net::TcpListener,
        u16,
    ) {
        use rustls::{
            pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
            ServerConfig,
        };
        use std::net::TcpListener;

        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert_der = cert.cert.der().clone();
        let key_der =
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
        let mut roots = RootCertStore::empty();
        roots.add(cert_der.clone()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_cfg = Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert_der], key_der)
                .unwrap(),
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        (roots, server_cfg, listener, port)
    }

    #[test]
    fn sidebar_ready_while_history_is_still_pending() {
        let (roots, config, listener, port) = test_server();
        let (release, gate) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut history = None;
            // OAuth, session, WebSocket and six parallel data requests.
            for _ in 0..9 {
                let (tcp, _) = listener.accept().unwrap();
                let mut stream =
                    StreamOwned::new(rustls::ServerConnection::new(config.clone()).unwrap(), tcp);
                let mut buf = [0; 8192];
                let n = stream.read(&mut buf).unwrap();
                let request = &buf[..n];
                let body = if request.starts_with(b"GET /ws/") {
                    stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n").unwrap();
                    stream
                        .write_all(&encode_server_ws_frame(1, b"START"))
                        .unwrap();
                    stream.flush().unwrap();
                    continue;
                } else if request.starts_with(b"POST /connect/token") {
                    br#"{"access_token":"at","expires_in":300}"#.to_vec()
                } else if request.starts_with(b"POST /webclient/api/MyPhone/session") {
                    br#"{"sessionKey":"key","pass":"pass"}"#.to_vec()
                } else {
                    let pos = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                    match read_fields(&request[pos + 4..]).unwrap()[0] {
                        (1, FieldVal::Varint(106)) => {
                            history = Some(stream);
                            continue;
                        }
                        (1, FieldVal::Varint(102)) => {
                            let mut info = Vec::new();
                            push_bytes(&mut info, 38, b"data:image/png;base64,iVBORw0KGgo=");
                            encode_generic(201, &info)
                        }
                        (1, FieldVal::Varint(566)) => {
                            let mut groups = Vec::new();
                            push_bytes(&mut groups, 1, &[16, 1, 26, 1, b'A', 120, 1]);
                            encode_generic(269, &groups)
                        }
                        _ => encode_ack(true, "ok"),
                    }
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
                stream.flush().unwrap();
            }
            // Only the sidebar callback can unblock this request.
            gate.recv_timeout(Duration::from_secs(2)).unwrap();
            let mut history = history.unwrap();
            history
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
            history.flush().unwrap();
        });
        let mut client = MyPhoneClient::with_roots(
            "localhost".into(),
            port,
            SecretString::new("rt".into()),
            roots,
        )
        .unwrap();
        client
            .fetch_bootstrap(&AccountId("test".into()), "101", |c| {
                assert!(c.recordings_permitted());
                let resolver = c.avatar_resolver(&BTreeMap::new(), None);
                resolver.resolve(|avatar| {
                    assert!(avatar.starts_with("data:image/png;"));
                    release.send(()).unwrap();
                });
            })
            .unwrap();
        server.join().unwrap();
    }

    fn loopback_presence(delivery: &'static str) {
        use rustls::ServerConnection;
        use std::sync::mpsc;
        let (roots, server_cfg, listener, port) = test_server();
        let (ws_push_tx, ws_push_rx) = mpsc::channel::<Vec<u8>>();
        let handle = std::thread::spawn(move || {
            let mut active_profile = 10i32;
            let mut ws_thread = None;
            // Token, session, WebSocket.
            for _ in 0..3 {
                let (tcp, _) = listener.accept().unwrap();
                let mut stream =
                    StreamOwned::new(ServerConnection::new(Arc::clone(&server_cfg)).unwrap(), tcp);
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).unwrap();
                let req = &buf[..n];
                let sep = req.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                let head = std::str::from_utf8(&req[..sep]).unwrap();
                let body = &req[sep + 4..];

                if head.starts_with("GET /ws/webclient?sessionId=sk-1&pass=p-1 ") {
                    let upgrade = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: dummy\r\n\r\n";
                    stream.write_all(upgrade.as_bytes()).unwrap();
                    stream
                        .write_all(&encode_server_ws_frame(0x1, b"START"))
                        .unwrap();
                    stream.flush().unwrap();
                    let rx = ws_push_rx;
                    ws_thread = Some(std::thread::spawn(move || {
                        while let Ok(frame) = rx.recv() {
                            if stream.write_all(&frame).is_err() || stream.flush().is_err() {
                                break;
                            }
                        }
                    }));
                    break;
                }

                let (ct, resp_body): (&str, Vec<u8>) = if head.starts_with("POST /connect/token ") {
                    let body_str = std::str::from_utf8(body).unwrap();
                    assert!(body_str.contains("grant_type=refresh_token"));
                    assert!(body_str.contains("client_id=Webclient"));
                    (
                        "application/json",
                        br#"{"access_token":"at-1","refresh_token":"rt-2","expires_in":300}"#
                            .to_vec(),
                    )
                } else if head.starts_with("POST /webclient/api/MyPhone/session ") {
                    assert!(head.contains("Authorization: Bearer at-1"));
                    (
                        "application/json",
                        br#"{"sessionKey":"sk-1","pass":"p-1"}"#.to_vec(),
                    )
                } else {
                    panic!("unexpected early request");
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_body.len()
                );
                stream.write_all(reply.as_bytes()).unwrap();
                stream.write_all(&resp_body).unwrap();
                stream.flush().unwrap();
            }

            // Parameters, MyInfo and one change per slot.
            for step in 0..7 {
                let (tcp, _) = listener.accept().unwrap();
                let mut stream =
                    StreamOwned::new(ServerConnection::new(Arc::clone(&server_cfg)).unwrap(), tcp);
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).unwrap();
                let req = &buf[..n];
                let sep = req.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                let head = std::str::from_utf8(&req[..sep]).unwrap();
                let body = &req[sep + 4..];
                assert!(head.starts_with("POST /MyPhone/MPWebService.asmx "));
                assert!(head.contains("MyPhoneSession: sk-1"));
                let top = read_fields(body).unwrap();
                let msg_id = match top[0] {
                    (1, FieldVal::Varint(v)) => v,
                    _ => 0,
                };
                let mut ack = encode_ack(true, "Request has been processed successfully");
                if step == 0 {
                    assert_eq!(body, &[8, 122, 0xd2, 7, 0]);
                    let params = system_message(Some("Lunch 22"), Some("Bussiness Trip"));
                    match delivery {
                        "http" => ack = params,
                        "ws" => ws_push_tx.send(encode_server_ws_frame(2, &params)).unwrap(),
                        _ => ack = encode_ack(false, "unsupported"),
                    }
                } else if step == 1 {
                    assert_eq!(msg_id, 102);
                    // Push unrelated GroupsInfo (208), ADDP keepalive, then 201 MyInfo over WS!
                    let mut grp = Vec::new();
                    push_tag(&mut grp, 1, 0);
                    push_varint(&mut grp, 208);
                    push_bytes(&mut grp, 208, &[0x08, 0x01]);
                    ws_push_tx.send(encode_server_ws_frame(0x2, &grp)).unwrap();
                    ws_push_tx
                        .send(encode_server_ws_frame(0x1, b"ADDP"))
                        .unwrap();

                    let mut items = Vec::new();
                    push_tag(&mut items, 1, 0);
                    push_varint(&mut items, 1);
                    for (id, name) in [
                        (10, "Available"),
                        (11, "Away"),
                        (12, "Out of office"),
                        (13, "Custom 1"),
                        (14, "Custom 2"),
                    ] {
                        let mut p = Vec::new();
                        push_tag(&mut p, 2, 0);
                        push_varint(&mut p, id);
                        push_bytes(&mut p, 3, name.as_bytes());
                        push_bytes(&mut items, 2, &p);
                    }
                    let mut info = Vec::new();
                    push_tag(&mut info, 1, 0);
                    push_varint(&mut info, 1);
                    push_tag(&mut info, 10, 0);
                    push_varint(&mut info, active_profile as u64);
                    push_bytes(&mut info, 13, &items);
                    let mut msg = Vec::new();
                    push_tag(&mut msg, 1, 0);
                    push_varint(&mut msg, 201);
                    push_bytes(&mut msg, 201, &info);
                    ws_push_tx.send(encode_server_ws_frame(0x2, &msg)).unwrap();
                } else {
                    assert_eq!(msg_id, 103);
                    if let (103, FieldVal::Bytes(ch)) = top[1] {
                        for (f, v) in read_fields(ch).unwrap() {
                            if f == 1 {
                                if let FieldVal::Varint(id) = v {
                                    active_profile = id as i32;
                                }
                            }
                        }
                    }
                    assert_eq!(active_profile, 16 - step);
                    if step == 6 {
                        // Partial 210 SystemParameters delta: only Custom1Name changed;
                        // Custom2Name is omitted and must remain preserved from initial sync.
                        ws_push_tx
                            .send(encode_server_ws_frame(
                                2,
                                &system_message(Some("Lunch 23"), None),
                            ))
                            .unwrap();
                        for id in [14, 11] {
                            let mut delta = Vec::new();
                            push_tag(&mut delta, 1, 0);
                            push_varint(&mut delta, 3);
                            push_tag(&mut delta, 10, 0);
                            push_varint(&mut delta, id);
                            let mut msg = Vec::new();
                            push_tag(&mut msg, 1, 0);
                            push_varint(&mut msg, 201);
                            push_bytes(&mut msg, 201, &delta);
                            ws_push_tx.send(encode_server_ws_frame(2, &msg)).unwrap();
                        }
                    }
                }

                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-protobuf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    ack.len()
                );
                stream.write_all(reply.as_bytes()).unwrap();
                stream.write_all(&ack).unwrap();
                stream.flush().unwrap();
            }

            for resource in ["downloadVoiceMail", "downloadRecording"] {
                let (tcp, _) = listener.accept().unwrap();
                let mut stream =
                    StreamOwned::new(ServerConnection::new(Arc::clone(&server_cfg)).unwrap(), tcp);
                let mut buf = [0; 4096];
                let n = stream.read(&mut buf).unwrap();
                let request = std::str::from_utf8(&buf[..n]).unwrap();
                assert!(request.starts_with(&format!("GET /MyPhone/{resource}/42 HTTP/1.1")));
                assert!(request.contains("Authorization: Bearer at-1"));
                assert!(request.contains("Accept: audio/wav"));
                stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nRIFF\r\n0\r\n\r\n").unwrap();
                stream.flush().unwrap();
            }

            drop(ws_push_tx);
            if let Some(t) = ws_thread {
                let _ = t.join();
            }
            active_profile
        });

        let mut client = MyPhoneClient::with_roots(
            "localhost".into(),
            port,
            SecretString::new("rt-1".into()),
            roots,
        )
        .unwrap();
        let (initial, labels, rotated) = client.fetch_presence().unwrap();
        assert_eq!(initial, PresenceProfile::Available);
        if delivery == "omitted" {
            assert_eq!(labels, ProfileLabels::default());
        } else {
            assert_eq!(labels.custom1.as_deref(), Some("Lunch 22"));
            assert_eq!(labels.custom2.as_deref(), Some("Bussiness Trip"));
        }
        assert!(rotated.unwrap().expose_secret() == "rt-2");
        assert!(client.is_connected());
        for key in ALL_PROFILES.into_iter().rev() {
            assert!(client.set_presence(key).unwrap().is_none());
            assert_eq!(client.active_presence(), Some(key));
        }
        for expected in [
            PresenceProfile::Available,
            PresenceProfile::Custom2,
            PresenceProfile::Away,
        ] {
            let upd = client
                .poll_remote_update(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            assert_eq!(upd.presence, expected);
            assert_eq!(upd.labels.custom1.as_deref(), Some("Lunch 23"));
            if delivery == "omitted" {
                assert_eq!(upd.labels.custom2, None);
            } else {
                assert_eq!(upd.labels.custom2.as_deref(), Some("Bussiness Trip"));
            }
        }
        client.can_see_recordings = false;
        assert!(client.prepare_media(true, 42).is_err());
        assert!(client.prepare_media(false, 0).is_err());
        for recording in [false, true] {
            client.can_see_recordings = recording;
            let (download, rotated) = client.prepare_media(recording, 42).unwrap();
            assert!(rotated.is_none());
            assert_eq!(download.fetch(|| false).unwrap(), b"RIFF");
        }
        client.close();
        assert_eq!(handle.join().unwrap(), 10);
    }

    fn encode_dt(y: u64, m: u64, d: u64, hh: u64, mm: u64, ss: u64) -> Vec<u8> {
        let mut out = Vec::new();
        for (f, v) in [(1, y), (2, m), (3, d), (4, hh), (5, mm), (6, ss)] {
            push_tag(&mut out, f, 0);
            push_varint(&mut out, v);
        }
        out
    }

    #[test]
    fn call_history_decoding_and_avatar_fetching() {
        use rustls::{
            pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
            ServerConfig, ServerConnection,
        };
        use std::net::TcpListener;

        let account = AccountId("acct-105".into());
        // Build 204 CallHistory with 3 parties:
        // 1) Internal answered incoming call from 805 (with PartyContact + ContactImage)
        // 2) External outgoing missed/unanswered call (PartyDNType=128 -> use PartyCallerId)
        // 3) Anonymous missed incoming call
        let mut contact = Vec::new();
        push_bytes(&mut contact, 2, b"Lin");
        push_bytes(&mut contact, 3, b"Tony");
        push_bytes(&mut contact, 5, b"805");
        push_bytes(&mut contact, 19, b"/images/805.png");

        let mut p1 = Vec::new();
        push_tag(&mut p1, 1, 0);
        push_varint(&mut p1, 101);
        push_bytes(&mut p1, 2, &encode_dt(2026, 12, 15, 10, 0, 0));
        push_bytes(&mut p1, 3, &encode_dt(2026, 12, 15, 10, 0, 5));
        push_bytes(&mut p1, 4, &encode_dt(2026, 12, 15, 10, 1, 20));
        push_bytes(&mut p1, 5, b"805");
        push_tag(&mut p1, 6, 0);
        push_varint(&mut p1, 1);
        push_tag(&mut p1, 14, 0);
        push_varint(&mut p1, 2); // Received
        push_bytes(&mut p1, 15, &contact);

        let mut p2 = Vec::new();
        push_tag(&mut p2, 1, 0);
        push_varint(&mut p2, 102);
        push_bytes(&mut p2, 2, &encode_dt(2026, 12, 15, 9, 0, 0));
        push_bytes(&mut p2, 3, &encode_dt(1, 1, 1, 0, 0, 0)); // unset ConnectedAt
        push_bytes(&mut p2, 4, &encode_dt(2026, 12, 15, 9, 0, 18));
        push_bytes(&mut p2, 5, b"10000"); // trunk DN
        push_tag(&mut p2, 6, 0);
        push_varint(&mut p2, 128); // ExternalLine
        push_bytes(&mut p2, 8, b"+8613800138000");
        push_tag(&mut p2, 14, 0);
        push_varint(&mut p2, 3); // Outgoing

        let mut p3 = Vec::new();
        push_tag(&mut p3, 1, 0);
        push_varint(&mut p3, 103);
        push_bytes(&mut p3, 2, &encode_dt(2026, 12, 15, 8, 30, 0));
        push_bytes(&mut p3, 5, b"Anonymous");
        push_tag(&mut p3, 14, 0);
        push_varint(&mut p3, 1); // Missed

        let mut conns = Vec::new();
        for p in [&p1, &p2, &p3] {
            push_bytes(&mut conns, 1, p);
        }
        let mut rec = Vec::new();
        push_tag(&mut rec, 2, 0);
        push_varint(&mut rec, 77);
        push_bytes(&mut rec, 3, &conns);
        let mut hist = Vec::new();
        push_bytes(&mut hist, 1, &rec);
        let mut msg204 = Vec::new();
        push_tag(&mut msg204, 1, 0);
        push_varint(&mut msg204, 204);
        push_bytes(&mut msg204, 204, &hist);

        let (rows, imgs) = decode_call_history(&msg204, &account).unwrap().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].server_id.as_deref(), Some("3cx:77:101"));
        assert_eq!(rows[0].direction, CallDirection::Incoming);
        assert_eq!(rows[0].result, CallResult::Answered);
        assert_eq!(rows[0].peer_number, "805");
        assert_eq!(rows[0].peer_name.as_deref(), Some("Lin Tony"));
        assert_eq!(rows[0].duration_sec, 75);
        assert_eq!(imgs, vec![("805".into(), "/images/805.png".into())]);

        assert_eq!(rows[1].direction, CallDirection::Outgoing);
        assert_eq!(rows[1].result, CallResult::NoAnswer);
        assert_eq!(rows[1].peer_number, "+8613800138000");
        assert_eq!(rows[1].answered_at_utc, None);
        assert_eq!(rows[1].duration_sec, 0);

        assert!(rows[2].anonymous);
        assert_eq!(rows[2].peer_number, "");
        assert_eq!(rows[2].result, CallResult::Missed);

        // Verify loopback HTTPS image fetch with 401 -> Bearer retry + PNG sniffing.
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert_der = cert.cert.der().clone();
        let key_der =
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
        let mut roots = RootCertStore::empty();
        roots.add(cert_der.clone()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_cfg = Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert_der], key_der)
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake_png: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 1, 2, 3];
        let png_clone = fake_png.clone();
        let handle = std::thread::spawn(move || {
            for attempt in 0..2 {
                let (tcp, _) = listener.accept().unwrap();
                let mut stream =
                    StreamOwned::new(ServerConnection::new(Arc::clone(&server_cfg)).unwrap(), tcp);
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let head = std::str::from_utf8(&buf[..n]).unwrap();
                assert!(head.starts_with("GET /images/me.png "));
                if attempt == 0 {
                    stream
                        .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                } else {
                    assert!(head.contains("Authorization: Bearer at-99"));
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png_clone.len()
                    );
                    stream.write_all(hdr.as_bytes()).unwrap();
                    stream.write_all(&png_clone).unwrap();
                }
                stream.flush().unwrap();
            }
        });

        let mut client = MyPhoneClient::with_roots(
            "localhost".into(),
            port,
            SecretString::new("rt".into()),
            roots,
        )
        .unwrap();
        client.access_token = Some((
            SecretString::new("at-99".into()),
            Instant::now() + Duration::from_secs(60),
        ));
        client.own_contact_image = Some("/images/me.png".into());
        client.record_peer_image("805", "data:image/png;base64,iVBORw0KGgo=");
        let (me, peers) = client.resolve_avatars();
        assert_eq!(
            me.as_deref(),
            Some(format!("data:image/png;base64,{}", base64_encode(&fake_png)).as_str())
        );
        assert_eq!(
            peers.get("805").map(String::as_str),
            Some("data:image/png;base64,iVBORw0KGgo=")
        );
        handle.join().unwrap();
    }

    #[test]
    fn directory_merges_partial_presence_and_clears_override() {
        fn packet(member: &[u8]) -> Vec<u8> {
            let mut members = Vec::new();
            push_bytes(&mut members, 2, member);
            let mut group = vec![16, 7]; // group id 7
            push_bytes(&mut group, 5, &members);
            let mut groups = Vec::new();
            push_bytes(&mut groups, 2, &group);
            let mut envelope = Vec::new();
            push_bytes(&mut envelope, 208, &groups);
            envelope
        }
        let mut client = MyPhoneClient::with_roots(
            "example.test".into(),
            443,
            SecretString::new("rt".into()),
            RootCertStore::empty(),
        )
        .unwrap();
        let mut member = vec![16, 1, 48, 1]; // member id 1, registered
        push_bytes(&mut member, 3, b"105");
        push_bytes(&mut member, 14, b"Available");
        push_bytes(&mut member, 9, b"workingtime");
        assert!(client.apply_group_updates(&packet(&member)));
        let mut update = vec![16, 1];
        push_tag(&mut update, 19, 0);
        push_varint(&mut update, 1);
        push_bytes(&mut update, 23, b"Away");
        assert!(client.apply_group_updates(&packet(&update)));
        assert!(!client.apply_group_updates(&packet(&update)));
        let presence = || client.directory().1[0].presence.clone().unwrap();
        assert_eq!(presence().registered, Some(true));
        assert_eq!(presence().profile, "Away");
        assert!(presence().status.is_empty());

        let mut reset = vec![16, 1, 48, 0];
        push_tag(&mut reset, 19, 0);
        push_varint(&mut reset, 0);
        assert!(client.apply_group_updates(&packet(&reset)));
        let result = client.directory().1[0].presence.clone().unwrap();
        assert_eq!(result.registered, Some(false));
        assert_eq!(result.profile, "Available");
        assert_eq!(result.status, "workingtime");
    }

    #[test]
    fn group_directory_and_provisioning_url_validation() {
        // 208 GroupsInfo payload: field1 action, field2 group{1 action,2 id,3 name,5 members{1 action,2 member}}.
        let mut member = Vec::new();
        push_bytes(&mut member, 3, b"105");
        push_bytes(&mut member, 4, b"Alice");
        push_bytes(&mut member, 5, b"Chen");
        push_bytes(&mut member, 28, b"/a.png");
        let mut members = Vec::new();
        push_tag(&mut members, 1, 0);
        push_varint(&mut members, 1);
        push_bytes(&mut members, 2, &member);
        let mut group = Vec::new();
        push_tag(&mut group, 1, 0);
        push_varint(&mut group, 1);
        push_tag(&mut group, 2, 0);
        push_varint(&mut group, 7);
        push_bytes(&mut group, 3, "销售".as_bytes());
        push_bytes(&mut group, 5, &members);
        let mut groups = Vec::new();
        push_tag(&mut groups, 1, 0);
        push_varint(&mut groups, 1);
        push_bytes(&mut groups, 2, &group);
        let mut envelope = Vec::new();
        push_bytes(&mut envelope, 208, &groups);

        let decoded = decode_groups(&envelope).unwrap().unwrap();
        assert_eq!(decoded.items.len(), 1);
        assert_eq!(decoded.items[0].id, 7);
        assert_eq!(decoded.items[0].name.as_deref(), Some("销售"));
        let members = decoded.items[0].members.as_ref().unwrap();
        assert_eq!(members.items.len(), 1);
        assert_eq!(members.items[0].extension.as_deref(), Some("105"));
        assert_eq!(members.items[0].first_name.as_deref(), Some("Alice"));
        assert_eq!(members.items[0].last_name.as_deref(), Some("Chen"));
        assert_eq!(members.items[0].contact_image.as_deref(), Some("/a.png"));

        // 269 ResponseGroupInfos: field1 repeated GroupId{2 id,3 name}.
        let mut group_id = Vec::new();
        push_tag(&mut group_id, 2, 0);
        push_varint(&mut group_id, 28);
        push_bytes(&mut group_id, 3, "3CX China".as_bytes());
        let mut info_payload = Vec::new();
        push_bytes(&mut info_payload, 1, &group_id);
        let mut info = Vec::new();
        push_bytes(&mut info, 269, &info_payload);
        let info = decode_group_infos(&info).unwrap().unwrap();
        assert_eq!(
            info.groups,
            vec![ContactGroup {
                id: "28".to_owned(),
                name: "3CX China".to_owned()
            }]
        );

        // Provisioning URL validation: accept HTTPS provisioning/p1/config paths & JSON envelope.
        assert_eq!(
            parse_provisioning_target("https://pbx.example/provisioning/abc/105.3cxconfig")
                .unwrap(),
            (
                "pbx.example".to_owned(),
                443,
                "/provisioning/abc/105.3cxconfig".to_owned()
            )
        );
        assert_eq!(
            parse_provisioning_target(r#"{"url":"https://pbx.example:8443/p1/token123"}"#).unwrap(),
            ("pbx.example".to_owned(), 8443, "/p1/token123".to_owned())
        );
        assert_eq!(
            parse_provisioning_target("HTTPS://pbx.example:5001/P/token123/456").unwrap(),
            ("pbx.example".to_owned(), 5001, "/P/token123/456".to_owned())
        );
        // Reject cleartext HTTP, userinfo, traversal, and unrelated paths.
        assert!(
            parse_provisioning_target("http://pbx.example/provisioning/a/b.3cxconfig").is_err()
        );
        assert!(parse_provisioning_target("https://user@pbx.example/p1/tok").is_err());
        assert!(
            parse_provisioning_target("https://pbx.example/provisioning/../etc/passwd").is_err()
        );
        assert!(parse_provisioning_target("https://pbx.example/index.html").is_err());
    }

    #[test]
    fn voicemail_and_quality_reports_decode() {
        let mut dt = Vec::new();
        push_tag(&mut dt, 1, 0);
        push_varint(&mut dt, 2026);
        push_tag(&mut dt, 2, 0);
        push_varint(&mut dt, 3);
        push_tag(&mut dt, 3, 0);
        push_varint(&mut dt, 31);
        push_tag(&mut dt, 4, 0);
        push_varint(&mut dt, 11);
        push_tag(&mut dt, 5, 0);
        push_varint(&mut dt, 16);
        push_tag(&mut dt, 6, 0);
        push_varint(&mut dt, 35);
        let mut vm = Vec::new();
        push_tag(&mut vm, 2, 0);
        push_varint(&mut vm, 602);
        push_bytes(&mut vm, 5, b"808");
        push_bytes(&mut vm, 6, b"Shawn Shen");
        push_bytes(&mut vm, 7, &dt);
        push_tag(&mut vm, 8, 0);
        push_varint(&mut vm, 46400);
        push_tag(&mut vm, 9, 0);
        push_varint(&mut vm, 1);
        push_bytes(&mut vm, 10, "请回电".as_bytes());
        let mut payload = Vec::new();
        push_bytes(&mut payload, 2, &vm);
        let mut raw = Vec::new();
        push_bytes(&mut raw, 268, &payload);
        let items = decode_voice_mails(&raw).unwrap().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "602");
        assert_eq!(items[0].from_name.as_deref(), Some("Shawn Shen"));
        assert_eq!(items[0].from_number, "808");
        assert_eq!(items[0].duration_sec, 46);
        assert!(items[0].unread);
        assert_eq!(items[0].transcript.as_deref(), Some("请回电"));
        assert_eq!(items[0].received_at_utc, 1774955795);

        // QualityReport: Summary=AllGood, Party1 Codec=PCMA, RTT=32.0, RxJitter=5.0, MOS=4.2.
        let mut leg = Vec::new();
        push_bytes(&mut leg, 5, b"PCMA");
        push_tag(&mut leg, 7, 5);
        leg.extend_from_slice(&32.0f32.to_le_bytes());
        push_tag(&mut leg, 8, 5);
        leg.extend_from_slice(&5.0f32.to_le_bytes());
        let mut quality = Vec::new();
        push_tag(&mut quality, 2, 0);
        push_varint(&mut quality, 1);
        push_bytes(&mut quality, 3, &leg);
        push_tag(&mut quality, 6, 5);
        quality.extend_from_slice(&4.2f32.to_le_bytes());
        let report = decode_quality_report(&quality, "key").unwrap();
        assert_eq!(report.call_key, "key");
        assert_eq!(report.grade.as_deref(), Some("良好"));
        assert_eq!(report.codec.as_deref(), Some("PCMA"));
        assert!((report.mos.unwrap() - 4.2).abs() < 0.001);
        assert_eq!(report.latency_ms, Some(32.0));
        assert_eq!(report.jitter_ms, Some(5.0));
    }
}
