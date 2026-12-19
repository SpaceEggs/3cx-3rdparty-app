use super::*;
use std::net::SocketAddr;

#[derive(Debug, PartialEq, Eq)]
pub enum RegistrationEvent {
    Send(Message),
    Online { renew_ms: u64, expires_ms: u64 },
    Expired,
    Offline,
    Reconfigure,
    Failed(u16),
    Ignored,
}

struct Attempt {
    via: String,
    challenge: Option<Message>,
    interval_retry: bool,
}

/// Drive with monotonic milliseconds. Use a new instance for a new connection generation.
pub struct RegistrationMachine {
    credentials: Credentials,
    uri: String,
    aor: String,
    contact: String,
    local: SocketAddr,
    id: String,
    tag: String,
    seq: u32,
    requested: u32,
    renew: Option<u64>,
    expires: Option<u64>,
    pending: Option<Attempt>,
}
impl RegistrationMachine {
    pub fn new(
        domain: &str,
        extension: &str,
        local: SocketAddr,
        credentials: Credentials,
    ) -> Result<Self> {
        if domain.is_empty()
            || !domain
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            || !token(extension)
            || local.port() == 0
        {
            return Err(Error::Syntax);
        }
        Ok(Self {
            credentials,
            uri: format!("sip:{domain}"),
            aor: format!("<sip:{extension}@{domain}>"),
            contact: format!("sip:{extension}@{local}"),
            local,
            id: random()?,
            tag: random()?,
            seq: 0,
            requested: 0,
            renew: None,
            expires: None,
            pending: None,
        })
    }
    pub fn online(&self, now_ms: u64) -> bool {
        self.expires.is_some_and(|t| now_ms < t)
    }
    pub fn register(&mut self, seconds: u32) -> Result<RegistrationEvent> {
        if seconds == 0 {
            return Err(Error::Expiry);
        }
        self.send(seconds, None, false)
    }
    pub fn deregister(&mut self) -> Result<RegistrationEvent> {
        self.clear();
        self.send(0, None, false)
    }
    fn clear(&mut self) {
        self.pending = None;
        self.renew = None;
        self.expires = None;
    }
    fn send(
        &mut self,
        seconds: u32,
        challenge: Option<Message>,
        interval_retry: bool,
    ) -> Result<RegistrationEvent> {
        let seq = self.seq + 1;
        let via = format!("SIP/2.0/UDP {};branch=z9hG4bK-{}", self.local, random()?);
        let mut req = Message::request("REGISTER", &self.uri)?
            .header("Via", &via)?
            .header("Max-Forwards", "70")?
            .header("From", format!("{};tag={}", self.aor, self.tag))?
            .header("To", &self.aor)?
            .header("Call-ID", &self.id)?
            .header("CSeq", format!("{seq} REGISTER"))?
            .header("Contact", format!("<{}>;expires={seconds}", self.contact))?
            .header("Expires", seconds.to_string())?
            .header("User-Agent", crate::USER_AGENT)?;
        if let Some(res) = &challenge {
            let (name, value) =
                self.credentials
                    .authorization(res, "REGISTER", &self.uri, &random()?, 1)?;
            req = req.header(name, value)?;
        }
        req.validate()?;
        self.seq = seq;
        self.requested = seconds;
        self.renew = None;
        self.pending = Some(Attempt {
            via,
            challenge,
            interval_retry,
        });
        Ok(RegistrationEvent::Send(req))
    }
    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.renew.into_iter().chain(self.expires).min()
    }
    pub fn tick(&mut self, now_ms: u64) -> Result<RegistrationEvent> {
        if self.expires.is_some_and(|t| now_ms >= t) {
            self.expires = None;
            self.renew = None;
            return Ok(RegistrationEvent::Expired);
        }
        if self.renew.is_some_and(|t| now_ms >= t) {
            return self.register(self.requested);
        }
        Ok(RegistrationEvent::Ignored)
    }
    pub fn receive(&mut self, res: &Message, now_ms: u64) -> Result<RegistrationEvent> {
        use RegistrationEvent::*;
        let (Some(attempt), Some(code)) = (&self.pending, res.status()) else {
            return Ok(Ignored);
        };
        res.validate()?;
        if code < 200
            || res.get("Call-ID") != Some(&self.id)
            || res.cseq()? != (self.seq, "REGISTER")
            || !attempt
                .via
                .split_once("branch=")
                .is_some_and(|(_, b)| matches_branch(res, b))
        {
            return Ok(Ignored);
        }
        let attempt = self.pending.take().unwrap();
        match code {
            401 | 407 if attempt.challenge.is_none() => {
                self.send(self.requested, Some(res.clone()), attempt.interval_retry)
            }
            401 | 407 | 403 => {
                self.clear();
                Ok(Reconfigure)
            }
            423 if self.requested > 0 && !attempt.interval_retry => {
                let min = number(res.get("Min-Expires").ok_or(Error::Expiry)?)?;
                if min <= self.requested {
                    return Err(Error::Expiry);
                }
                self.send(min, attempt.challenge, true)
            }
            200 if self.requested == 0 => {
                self.clear();
                Ok(Offline)
            }
            200 => {
                let seconds = local_expiry(res, &self.contact)?;
                if seconds == 0 {
                    self.clear();
                    return Ok(Expired);
                }
                let renew_ms = now_ms.saturating_add(u64::from(seconds) * 800);
                let expires_ms = now_ms.saturating_add(u64::from(seconds) * 1000);
                self.renew = Some(renew_ms);
                self.expires = Some(expires_ms);
                Ok(Online {
                    renew_ms,
                    expires_ms,
                })
            }
            _ => Ok(Failed(code)),
        }
    }
}
fn hop_branch(hop: &str) -> Option<&str> {
    hop.split(';')
        .filter_map(|s| s.trim().split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case("branch"))
        .map(|(_, v)| v)
}
fn hop_is_tunnel(hop: &str) -> bool {
    hop.split(';')
        .filter_map(|s| s.trim().split_once('='))
        .any(|(k, _)| k.eq_ignore_ascii_case("tnlid"))
}
pub(crate) fn matches_branch(msg: &Message, expected: &str) -> bool {
    let mut hops = msg.values("Via").flat_map(|v| v.split(','));
    let Some(first) = hops.next() else {
        return false;
    };
    if hop_branch(first) == Some(expected) {
        return true;
    }
    hop_is_tunnel(first) && hops.next().and_then(hop_branch) == Some(expected)
}
fn local_expiry(msg: &Message, local: &str) -> Result<u32> {
    let fallback = || number(msg.get("Expires").ok_or(Error::Expiry)?);
    if msg.get("Contact").is_none() {
        return fallback();
    }
    for line in msg.values("Contact") {
        let (mut quoted, mut escaped) = (false, false);
        for contact in line.split(|c| {
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            }
            c == ',' && !quoted
        }) {
            let (uri, params) = if let Some((_, tail)) = contact.split_once('<') {
                tail.split_once('>').ok_or(Error::Expiry)?
            } else {
                contact.split_once(';').unwrap_or((contact, ""))
            };
            if uri.trim().split(';').next() != Some(local) {
                continue;
            }
            for (name, value) in params.split(';').filter_map(|p| p.trim().split_once('=')) {
                if name.eq_ignore_ascii_case("expires") {
                    return number(value);
                }
            }
            return fallback();
        }
    }
    Err(Error::Expiry)
}
