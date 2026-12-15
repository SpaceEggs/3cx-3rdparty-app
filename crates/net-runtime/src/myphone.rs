//! Pure-Rust 3CX V20 MyPhone HTTPS + Protobuf client for extension profile sync.
//! Uses strict TLS certificate verification against system roots (never skips verify)
//! and never prints or logs tokens, cookies, or session keys.

use core_account::SecretString;
use core_model::PresenceProfile;
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, ServerName},
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
};
use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const MAX_HTTP_BODY: usize = 1_048_576;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const IO_TIMEOUT: Duration = Duration::from_secs(10);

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
    pub custom_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyInfo {
    pub current_profile: i32,
    pub has_override: bool,
    pub override_profile: i32,
    pub profiles: Vec<ProfileEntry>,
}

impl MyInfo {
    pub fn active_profile_id(&self) -> i32 {
        if self.has_override {
            self.override_profile
        } else {
            self.current_profile
        }
    }
}

pub struct MyPhoneClient {
    host: String,
    port: u16,
    tls: Arc<ClientConfig>,
    refresh_token: SecretString,
    access_token: Option<(SecretString, Instant)>,
    session_key: Option<SecretString>,
    profiles: Vec<ProfileEntry>,
}

impl std::fmt::Debug for MyPhoneClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MyPhoneClient")
            .field("host", &self.host)
            .field("port", &self.port)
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
            session_key: None,
            profiles: Vec::new(),
        })
    }

    /// Fetch current MyInfo from 3CX and return the active presence profile plus
    /// any rotated refresh token that should be persisted to the OS vault.
    pub fn fetch_presence(
        &mut self,
    ) -> Result<(PresenceProfile, Option<SecretString>), MyPhoneError> {
        let payload = encode_get_my_info();
        let (raw, rotated) = self.mp_call(&payload)?;
        let info = decode_my_info(&raw)?;
        if !info.profiles.is_empty() {
            self.profiles = info.profiles.clone();
        }
        let active_id = info.active_profile_id();
        let profile = self
            .profiles
            .iter()
            .find(|p| p.id == active_id)
            .and_then(profile_from_entry)
            .unwrap_or(PresenceProfile::Available);
        Ok((profile, rotated))
    }

    /// Switch the extension's active forwarding profile on 3CX PBX.
    pub fn set_presence(
        &mut self,
        profile: PresenceProfile,
    ) -> Result<Option<SecretString>, MyPhoneError> {
        let mut rotated = None;
        if self.profiles.is_empty() {
            let (_, r) = self.fetch_presence()?;
            rotated = r;
        }
        let profile_id =
            find_profile_id(&self.profiles, profile).ok_or(MyPhoneError::ProfileNotFound)?;
        let payload = encode_change_status(profile_id);
        let (raw, r2) = self.mp_call(&payload)?;
        if r2.is_some() {
            rotated = r2;
        }
        if !decode_ack_ok(&raw)? {
            return Err(MyPhoneError::Protocol);
        }
        Ok(rotated)
    }

    fn mp_call(&mut self, payload: &[u8]) -> Result<(Vec<u8>, Option<SecretString>), MyPhoneError> {
        let mut rotated = None;
        for attempt in 0..2 {
            if self.session_key.is_none() {
                if let Some(r) = self.open_session()? {
                    rotated = Some(r);
                }
            }
            let key = self
                .session_key
                .as_ref()
                .ok_or(MyPhoneError::Auth)?
                .expose_secret()
                .to_owned();
            let headers = [
                ("Accept", "application/octet-stream"),
                ("Content-Type", "application/octet-stream"),
                ("MyPhoneSession", key.as_str()),
                ("ngsw-bypass", "bypass"),
            ];
            let (status, body) =
                self.https_post("/MyPhone/MPWebService.asmx", &headers, payload)?;
            if status == 200 {
                return Ok((body, rotated));
            }
            if matches!(status, 401 | 403) && attempt == 0 {
                self.session_key = None;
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
                self.session_key = Some(SecretString::new(sk.to_owned()));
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
        let addrs: Vec<_> = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|_| MyPhoneError::Network)?
            .collect();
        let tcp = addrs
            .into_iter()
            .find_map(|addr| TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok())
            .ok_or(MyPhoneError::Network)?;
        let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
        let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));
        let server_name =
            ServerName::try_from(self.host.clone()).map_err(|_| MyPhoneError::Network)?;
        let conn = ClientConnection::new(Arc::clone(&self.tls), server_name)
            .map_err(|_| MyPhoneError::Network)?;
        let mut tls = StreamOwned::new(conn, tcp);

        let host_header = if self.port == 443 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        };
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
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(_) => return Err(MyPhoneError::Network),
            }
        }
        parse_http_response(&raw)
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
            if !store.is_empty() {
                return Ok(store);
            }
        }
    }
    Err(MyPhoneError::Network)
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
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            } else if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            }
        }
    }
    let body_raw = &raw[sep + 4..];
    let body = if chunked {
        decode_chunked(body_raw)?
    } else if let Some(len) = content_length {
        if len > MAX_HTTP_BODY || body_raw.len() < len {
            return Err(MyPhoneError::Protocol);
        }
        body_raw[..len].to_vec()
    } else {
        if body_raw.len() > MAX_HTTP_BODY {
            return Err(MyPhoneError::Protocol);
        }
        body_raw.to_vec()
    };
    Ok((status, body))
}

fn decode_chunked(mut src: &[u8]) -> Result<Vec<u8>, MyPhoneError> {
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
        if out.len() + len > MAX_HTTP_BODY || src.len() < len + 2 {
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
                pos += 4;
                FieldVal::Other
            }
            _ => return Err(MyPhoneError::Protocol),
        };
        out.push((field, val));
    }
    Ok(out)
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

pub fn decode_my_info(raw: &[u8]) -> Result<MyInfo, MyPhoneError> {
    for (field, val) in read_fields(raw)? {
        if field == 201 {
            if let FieldVal::Bytes(info_bytes) = val {
                let mut current_profile = 0i32;
                let mut has_override = false;
                let mut override_profile = 0i32;
                let mut profiles = Vec::new();
                for (f2, v2) in read_fields(info_bytes)? {
                    match (f2, v2) {
                        (10, FieldVal::Varint(v)) => current_profile = v as i32,
                        (27, FieldVal::Varint(v)) => has_override = v != 0,
                        (28, FieldVal::Varint(v)) => override_profile = v as i32,
                        (13, FieldVal::Bytes(fp_bytes)) => {
                            for (f3, v3) in read_fields(fp_bytes)? {
                                if f3 == 2 {
                                    if let FieldVal::Bytes(item) = v3 {
                                        let mut id = 0i32;
                                        let mut name = String::new();
                                        let mut custom_name = String::new();
                                        for (f4, v4) in read_fields(item)? {
                                            match (f4, v4) {
                                                (2, FieldVal::Varint(v)) => id = v as i32,
                                                (3, FieldVal::Bytes(b)) => {
                                                    name = String::from_utf8_lossy(b).into_owned()
                                                }
                                                (5, FieldVal::Bytes(b)) => {
                                                    custom_name =
                                                        String::from_utf8_lossy(b).into_owned()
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
                                }
                            }
                        }
                        _ => {}
                    }
                }
                return Ok(MyInfo {
                    current_profile,
                    has_override,
                    override_profile,
                    profiles,
                });
            }
        }
    }
    Err(MyPhoneError::Protocol)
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

pub fn profile_from_entry(entry: &ProfileEntry) -> Option<PresenceProfile> {
    let n = entry.name.trim().to_ascii_lowercase();
    let c = entry.custom_name.trim().to_ascii_lowercase();
    if n == "available" {
        Some(PresenceProfile::Available)
    } else if n == "away" {
        Some(PresenceProfile::Away)
    } else if n == "out of office" || n == "dnd" || n == "do not disturb" {
        Some(PresenceProfile::Dnd)
    } else if n == "custom 1"
        || n == "lunch"
        || c.contains("lunch")
        || c.contains("外出")
        || n == "custom 2"
        || n.contains("business")
        || n.contains("bussiness")
    {
        Some(PresenceProfile::Lunch)
    } else {
        None
    }
}

pub fn find_profile_id(entries: &[ProfileEntry], target: PresenceProfile) -> Option<i32> {
    let match_name = |pred: fn(&str, &str) -> bool| {
        entries
            .iter()
            .find(|e| {
                pred(
                    &e.name.trim().to_ascii_lowercase(),
                    &e.custom_name.trim().to_ascii_lowercase(),
                )
            })
            .map(|e| e.id)
    };
    match target {
        PresenceProfile::Available => match_name(|n, _| n == "available"),
        PresenceProfile::Away => match_name(|n, _| n == "away"),
        PresenceProfile::Dnd => {
            match_name(|n, _| n == "out of office" || n == "dnd" || n == "do not disturb")
        }
        PresenceProfile::Lunch => {
            match_name(|n, c| n == "custom 1" || n == "lunch" || c.contains("lunch"))
                .or_else(|| {
                    match_name(|n, c| {
                        n == "custom 2"
                            || n.contains("business")
                            || n.contains("bussiness")
                            || c.contains("外出")
                    })
                })
                .or_else(|| {
                    entries
                        .iter()
                        .find(|e| {
                            !matches!(
                                e.name.trim().to_ascii_lowercase().as_str(),
                                "available" | "away" | "out of office" | "dnd" | "do not disturb"
                            )
                        })
                        .map(|e| e.id)
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        // Build synthetic GenericMessage { MessageId: 201, MyInfo: { CurrentProfile: 10, MyProfiles: [Available(10), Away(11), Out of office(12), Custom 1/Lunch 22(13)] } }
        let mut items = Vec::new();
        for (id, name, custom) in [
            (10, "Available", ""),
            (11, "Away", ""),
            (12, "Out of office", ""),
            (13, "Custom 1", "Lunch 22"),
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

        let decoded = decode_my_info(&msg).unwrap();
        assert_eq!(decoded.active_profile_id(), 12);
        assert_eq!(
            find_profile_id(&decoded.profiles, PresenceProfile::Available),
            Some(10)
        );
        assert_eq!(
            find_profile_id(&decoded.profiles, PresenceProfile::Away),
            Some(11)
        );
        assert_eq!(
            find_profile_id(&decoded.profiles, PresenceProfile::Dnd),
            Some(12)
        );
        assert_eq!(
            find_profile_id(&decoded.profiles, PresenceProfile::Lunch),
            Some(13)
        );
    }

    #[test]
    fn ack_decoding_and_chunked_http() {
        let mut ack = Vec::new();
        push_tag(&mut ack, 1, 0);
        push_varint(&mut ack, 1);
        let mut msg = Vec::new();
        push_tag(&mut msg, 1, 0);
        push_varint(&mut msg, 207);
        push_bytes(&mut msg, 207, &ack);
        assert!(decode_ack_ok(&msg).unwrap());

        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"Wikipedia");
    }

    #[test]
    fn loopback_tls_token_session_and_profile_sync() {
        use rustls::{
            pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
            ServerConfig, ServerConnection,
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
        let handle = std::thread::spawn(move || {
            let mut active_profile = 10i32;
            for _ in 0..4 {
                let (tcp, _) = listener.accept().unwrap();
                let mut stream =
                    StreamOwned::new(ServerConnection::new(Arc::clone(&server_cfg)).unwrap(), tcp);
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).unwrap();
                let req = &buf[..n];
                let sep = req.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                let head = std::str::from_utf8(&req[..sep]).unwrap();
                let body = &req[sep + 4..];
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
                        br#"{"sessionKey":"sk-1","pass":"p"}"#.to_vec(),
                    )
                } else if head.starts_with("POST /MyPhone/MPWebService.asmx ") {
                    assert!(head.contains("MyPhoneSession: sk-1"));
                    let top = read_fields(body).unwrap();
                    let msg_id = match top[0] {
                        (1, FieldVal::Varint(v)) => v,
                        _ => 0,
                    };
                    if msg_id == 102 {
                        let mut items = Vec::new();
                        for (id, name) in [(10, "Available"), (11, "Away"), (12, "Out of office")] {
                            let mut p = Vec::new();
                            push_tag(&mut p, 2, 0);
                            push_varint(&mut p, id);
                            push_bytes(&mut p, 3, name.as_bytes());
                            push_bytes(&mut items, 2, &p);
                        }
                        let mut info = Vec::new();
                        push_tag(&mut info, 10, 0);
                        push_varint(&mut info, active_profile as u64);
                        push_bytes(&mut info, 13, &items);
                        let mut msg = Vec::new();
                        push_tag(&mut msg, 1, 0);
                        push_varint(&mut msg, 201);
                        push_bytes(&mut msg, 201, &info);
                        ("application/x-protobuf", msg)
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
                        let mut ack = Vec::new();
                        push_tag(&mut ack, 1, 0);
                        push_varint(&mut ack, 1);
                        let mut msg = Vec::new();
                        push_tag(&mut msg, 1, 0);
                        push_varint(&mut msg, 207);
                        push_bytes(&mut msg, 207, &ack);
                        ("application/x-protobuf", msg)
                    }
                } else {
                    panic!("unexpected request: {head}");
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_body.len()
                );
                stream.write_all(reply.as_bytes()).unwrap();
                stream.write_all(&resp_body).unwrap();
                stream.flush().unwrap();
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
        let (initial, rotated) = client.fetch_presence().unwrap();
        assert_eq!(initial, PresenceProfile::Available);
        assert_eq!(rotated.unwrap().expose_secret(), "rt-2");
        assert!(client.set_presence(PresenceProfile::Dnd).unwrap().is_none());
        assert_eq!(handle.join().unwrap(), 12);
    }
}
