#![forbid(unsafe_code)]
//! One complete SIP message per Sip0 payload. Bodies are opaque media-layer bytes.
mod digest;
mod registration;
use core_transport::framing::Frame;
pub use digest::*;
pub use registration::*;

#[cfg(target_os = "macos")]
pub const USER_AGENT: &str = "Softphone macOS/1.0.0";
#[cfg(not(target_os = "macos"))]
pub const USER_AGENT: &str = "CoreSIP/1";

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Syntax,
    Length,
    Challenge,
    Entropy,
    Expiry,
}
type Result<T> = std::result::Result<T, Error>;
fn random() -> Result<String> {
    getrandom::u64()
        .map(|n| format!("{n:016x}"))
        .map_err(|_| Error::Entropy)
}
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.!%*_+\x60'~".contains(&b))
}
fn clean(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(char::is_control)
}
fn number(s: &str) -> Result<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::Syntax);
    }
    s.parse().map_err(|_| Error::Syntax)
}
fn method(s: &str) -> bool {
    matches!(
        s,
        "REGISTER" | "INVITE" | "ACK" | "CANCEL" | "BYE" | "REFER" | "NOTIFY" | "OPTIONS"
    )
}
fn sip_uri(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "sip" | "sips")
        || !rest.bytes().all(|b| b.is_ascii_graphic())
        || rest.contains(['<', '>', '"'])
    {
        return false;
    }
    let target = rest.split([';', '?']).next().unwrap();
    let host = match target.split_once('@') {
        Some(("", _)) => return false,
        Some((_, host)) => host,
        None => target,
    };
    !host.is_empty() && !host.contains('@') && !host.starts_with(':')
}
fn address(value: &str) -> bool {
    if let Some((_, rest)) = value.rsplit_once('<') {
        rest.split_once('>').is_some_and(|(uri, params)| {
            sip_uri(uri) && (params.trim().is_empty() || params.trim().starts_with(';'))
        })
    } else {
        sip_uri(value)
    }
}
fn via(value: &str) -> bool {
    value.split(',').all(|hop| {
        let Some((transport, rest)) = hop
            .trim()
            .strip_prefix("SIP/2.0/")
            .and_then(|v| v.split_once(' '))
        else {
            return false;
        };
        let sent_by = rest.trim_start().split(';').next().unwrap();
        token(transport) && !sent_by.is_empty() && !sent_by.contains(' ')
    })
}
fn canonical(name: &str) -> String {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "v" => "via",
        "f" => "from",
        "t" => "to",
        "i" => "call-id",
        "m" => "contact",
        "l" => "content-length",
        "c" => "content-type",
        "o" => "event",
        "r" => "refer-to",
        _ => return n,
    }
    .into()
}
/// Header values, URIs and bodies deliberately stay out of diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    start: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Message")
            .field("method", &self.method())
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}
impl Message {
    fn new(start: String) -> Self {
        Self {
            start,
            headers: vec![],
            body: vec![],
        }
    }
    pub fn request(verb: &str, uri: &str) -> Result<Self> {
        if !method(verb) || !sip_uri(uri) {
            return Err(Error::Syntax);
        }
        Ok(Self::new(format!("{verb} {uri} SIP/2.0")))
    }
    pub fn response(code: u16, reason: &str) -> Result<Self> {
        if !(100..=699).contains(&code) || reason.chars().any(char::is_control) {
            return Err(Error::Syntax);
        }
        Ok(Self::new(format!("SIP/2.0 {code} {reason}")))
    }
    pub fn reply(&self, code: u16, reason: &str) -> Result<Self> {
        self.reply_with_tag(code, reason, &random()?)
    }
    /// Reuse a single local tag across responses to the same initial INVITE.
    pub fn reply_with_tag(&self, code: u16, reason: &str, tag: &str) -> Result<Self> {
        self.validate()?;
        if self.method().is_none() || !token(tag) {
            return Err(Error::Syntax);
        }
        let mut reply = Self::response(code, reason)?;
        for name in ["Via", "From", "To", "Call-ID", "CSeq"] {
            for value in self.values(name) {
                let mut v = value.to_owned();
                if name == "To" && code > 100 && !value.to_ascii_lowercase().contains(";tag=") {
                    v.push_str(&format!(";tag={tag}"))
                }
                reply = reply.header(name, v)?;
            }
        }
        Ok(reply)
    }
    pub fn keepalive_reply(&self) -> Result<Option<Self>> {
        match self.method() {
            Some("OPTIONS") => self.reply(200, "OK").map(Some),
            Some("NOTIFY") => match self.event() {
                Some("refer" | "message-summary") => self.reply(200, "OK").map(Some),
                _ => self.reply(489, "Bad Event").map(Some),
            },
            _ => Ok(None),
        }
    }
    pub fn method(&self) -> Option<&str> {
        self.status()
            .is_none()
            .then(|| self.start.split(' ').next().unwrap())
    }
    pub fn status(&self) -> Option<u16> {
        self.start
            .strip_prefix("SIP/2.0 ")?
            .split(' ')
            .next()?
            .parse()
            .ok()
    }
    pub fn start_line(&self) -> &str {
        &self.start
    }
    pub fn event(&self) -> Option<&str> {
        self.get("Event")?.split(';').next()
    }
    pub fn matches_via_branch(&self, expected: &str) -> bool {
        registration::matches_branch(self, expected)
    }
    pub fn body(&self) -> &[u8] {
        &self.body
    }
    pub fn with_body(mut self, content_type: &str, data: &[u8]) -> Result<Self> {
        self = self.header("Content-Type", content_type)?;
        self.body = data.to_vec();
        Ok(self)
    }
    pub fn values(&self, name: &str) -> impl Iterator<Item = &str> {
        let key = canonical(name);
        self.headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(&key))
            .map(|(_, v)| v.as_str())
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values(name).next()
    }
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if !token(name) || !clean(&value) || value.trim() != value {
            return Err(Error::Syntax);
        }
        let key = canonical(name);
        match key.as_str() {
            "content-length" => return Err(Error::Length),
            "via" if !via(&value) => return Err(Error::Syntax),
            "from" | "to" if !address(&value) => return Err(Error::Syntax),
            "via" | "contact" | "route" | "record-route" => (),
            _ if self.get(name).is_some() => return Err(Error::Syntax),
            "expires" | "min-expires" => {
                number(&value)?;
            }
            "max-forwards" if number(&value)? > 255 => return Err(Error::Syntax),
            _ => (),
        }
        self.headers
            .push((if name.len() == 1 { key } else { name.into() }, value));
        Ok(self)
    }
    /// Prepend a top Via header (e.g. local tunnel hop for 3CX Bridge responses).
    pub fn prepend_via(mut self, value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if !clean(&value) || value.trim() != value || !via(&value) {
            return Err(Error::Syntax);
        }
        self.headers.insert(0, ("Via".into(), value));
        Ok(self)
    }
    pub fn cseq(&self) -> Result<(u32, &str)> {
        let (n, m) = self
            .get("CSeq")
            .and_then(|v| v.split_once(' '))
            .ok_or(Error::Syntax)?;
        let n = number(n)?;
        if n >= 1 << 31 || !method(m) || self.method().is_some_and(|x| x != m) {
            return Err(Error::Syntax);
        }
        Ok((n, m))
    }
    pub fn validate(&self) -> Result<()> {
        self.cseq()?;
        for name in ["Via", "From", "To", "Call-ID"] {
            self.get(name).ok_or(Error::Syntax)?;
        }
        if self.get("Call-ID").unwrap().contains(' ')
            || self.method().is_some() && self.get("Max-Forwards").is_none()
            || !self.body.is_empty() && self.get("Content-Type").is_none()
        {
            return Err(Error::Syntax);
        }
        match self.method() {
            Some("REFER") if self.get("Refer-To").is_none() => Err(Error::Syntax),
            Some("NOTIFY")
                if self.event().is_none()
                    || (self.event() != Some("message-summary")
                        && self.get("Subscription-State").is_none()) =>
            {
                Err(Error::Syntax)
            }
            _ => Ok(()),
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut s = self.start.clone();
        for (k, v) in &self.headers {
            s.push_str(&format!("\r\n{k}: {v}"))
        }
        s.push_str(&format!("\r\nContent-Length: {}\r\n\r\n", self.body.len()));
        if s.len() > 65540 || self.headers.len() >= 256 {
            return Err(Error::Length);
        }
        let mut b = s.into_bytes();
        b.extend(&self.body);
        Ok(b)
    }
    pub fn frame(&self) -> Result<Frame> {
        let mut data = b"Sip0".to_vec();
        data.extend(self.encode()?);
        Frame::encode(&data).map_err(|_| Error::Length)
    }
    pub fn from_frame(frame: &Frame) -> Result<Self> {
        Self::parse(frame.payload().strip_prefix(b"Sip0").ok_or(Error::Syntax)?)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let i = bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or(Error::Syntax)?;
        if i > 65536 {
            return Err(Error::Length);
        }
        let mut lines = std::str::from_utf8(&bytes[..i])
            .map_err(|_| Error::Syntax)?
            .split("\r\n");
        let mut fields = lines.next().unwrap().splitn(3, ' ');
        let (Some(a), Some(b), Some(c)) = (fields.next(), fields.next(), fields.next()) else {
            return Err(Error::Syntax);
        };
        let mut msg = match (a, c) {
            ("SIP/2.0", _) if b.len() == 3 => {
                Self::response(b.parse().map_err(|_| Error::Syntax)?, c)?
            }
            (_, "SIP/2.0") => Self::request(a, b)?,
            _ => return Err(Error::Syntax),
        };
        let mut length = None;
        for (index, line) in lines.enumerate() {
            if index >= 256 || line.contains(['\r', '\n']) {
                return Err(Error::Syntax);
            }
            let (k, v) = line.split_once(':').ok_or(Error::Syntax)?;
            let v = v.trim_matches([' ', '\t']);
            if canonical(k) == "content-length" {
                if length.replace(number(v)? as usize).is_some() {
                    return Err(Error::Length);
                }
            } else {
                msg = msg.header(k, v)?;
            }
        }
        if length != Some(bytes.len() - i - 4) {
            return Err(Error::Length);
        }
        msg.body = bytes[i + 4..].to_vec();
        msg.validate()?;
        Ok(msg)
    }
}

#[cfg(test)]
mod tests;
