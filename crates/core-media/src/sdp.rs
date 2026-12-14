use core_account::Settings;
use std::{collections::BTreeMap, fmt::Write, net::SocketAddr};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Codec {
    PCMA,
    PCMU,
    G722,
    Opus,
    G729,
}
use Codec::*;
const CODECS: [Codec; 5] = [PCMA, PCMU, G722, Opus, G729];
impl Codec {
    fn mapping(self) -> (u8, &'static str) {
        match self {
            PCMA => (8, "PCMA/8000"),
            PCMU => (0, "PCMU/8000"),
            G722 => (9, "G722/8000"),
            Opus => (111, "opus/48000/2"),
            G729 => (18, "G729/8000"),
        }
    }
}

#[derive(Default)]
pub struct LocalMediaCapabilities {
    /// Set only after integration and release review.
    pub g722: bool,
    pub opus: bool,
    pub g729: bool,
}
impl LocalMediaCapabilities {
    fn enabled(&self, c: Codec) -> bool {
        match c {
            PCMA | PCMU => true,
            G722 => self.g722,
            Opus => self.opus,
            G729 => self.g729,
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Protection {
    #[default]
    RequireSrtp,
    AllowPlainRtp,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Encapsulation {
    #[default]
    Direct,
    Tunnel,
}
#[derive(Debug, PartialEq, Eq)]
pub enum MediaError {
    NoCommonCodec,
    MalformedSdp,
    ProtectionRequired,
    InvalidCrypto,
    InvalidPayload,
}
use MediaError::*;

// Single supported SDES suite. Its 30 bytes of key and salt encode to 40 characters.
const SUITE: &str = "AES_CM_128_HMAC_SHA1_80";
pub struct SdesKey(Zeroizing<String>);
impl SdesKey {
    pub fn from_base64(key: &str) -> Result<Self, MediaError> {
        if key.len() != 40
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        {
            return Err(InvalidCrypto);
        }
        Ok(Self(Zeroizing::new(key.to_owned())))
    }
    pub fn as_base64(&self) -> &str {
        &self.0
    }
}

/// Sensitive wire data. Deliberately excludes Debug and serialization.
pub struct LocalSdp(Zeroizing<String>);
impl std::ops::Deref for LocalSdp {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

pub struct Negotiator {
    codecs: Vec<Codec>,
    dtmf: Option<u8>,
    policy: Protection,
    encapsulation: Encapsulation,
}
pub struct Negotiated {
    pub codec: Codec,
    pub payload_type: u8,
    pub dtmf_pt: Option<u8>,
    pub encapsulation: Encapsulation,
    pub receive_key: Option<SdesKey>,
    crypto_tag: Option<u32>,
}

impl Negotiator {
    pub fn from_settings(
        settings: &Settings,
        external: bool,
        caps: LocalMediaCapabilities,
        policy: Protection,
    ) -> Result<Self, MediaError> {
        let names = if external && !settings.ext_codecs.is_empty() {
            &settings.ext_codecs
        } else {
            &settings.codecs
        };
        let dtmf = (settings.dtmf_rfc2833 != Some(false))
            .then_some(settings.dtmf_payload_type.unwrap_or(101));
        Self::new(
            names,
            caps,
            dtmf,
            policy,
            if settings.use_tunnel {
                Encapsulation::Tunnel
            } else {
                Encapsulation::Direct
            },
        )
    }
    pub fn new(
        names: &[String],
        caps: LocalMediaCapabilities,
        dtmf: Option<u8>,
        policy: Protection,
        encapsulation: Encapsulation,
    ) -> Result<Self, MediaError> {
        if dtmf.is_some_and(|pt| !(96..=127).contains(&pt)) {
            return Err(InvalidPayload);
        }
        let codecs: Vec<_> = CODECS
            .into_iter()
            .filter(|&c| {
                caps.enabled(c)
                    && (if names.is_empty() {
                        matches!(c, PCMA | PCMU)
                    } else {
                        names.iter().any(|name| {
                            name.replace('.', "")
                                .eq_ignore_ascii_case(c.mapping().1.split('/').next().unwrap())
                        })
                    })
            })
            .collect();
        if codecs.is_empty() {
            return Err(NoCommonCodec);
        }
        Ok(Self {
            codecs,
            dtmf,
            policy,
            encapsulation,
        })
    }
    fn offered(&self) -> impl Iterator<Item = (Codec, u8)> + '_ {
        self.codecs.iter().map(|&c| {
            let pt = c.mapping().0;
            (c, if self.dtmf == Some(pt) { 112 } else { pt })
        })
    }
    pub fn offer(&self, local: SocketAddr, key: Option<&SdesKey>) -> Result<LocalSdp, MediaError> {
        if key.is_none() && self.policy == Protection::RequireSrtp {
            return Err(ProtectionRequired);
        }
        render(
            local,
            &self.offered().collect::<Vec<_>>(),
            self.dtmf,
            key.map(|k| (1, k)),
        )
    }
    pub fn answer(
        &self,
        peer: &str,
        local: SocketAddr,
        key: Option<&SdesKey>,
    ) -> Result<(Negotiated, LocalSdp), MediaError> {
        let negotiated = self.negotiate(peer)?;
        let crypto = match (negotiated.crypto_tag, key) {
            (Some(tag), Some(k))
                if negotiated
                    .receive_key
                    .as_ref()
                    .is_some_and(|r| r.as_base64() != k.as_base64()) =>
            {
                Some((tag, k))
            }
            (None, None) => None,
            _ => return Err(InvalidCrypto),
        };
        let answer = render(
            local,
            &[(negotiated.codec, negotiated.payload_type)],
            negotiated.dtmf_pt,
            crypto,
        )?;
        Ok((negotiated, answer))
    }
    /// Pass the same transmit key used to create the local offer.
    pub fn accept_answer(
        &self,
        peer: &str,
        offered_key: Option<&SdesKey>,
    ) -> Result<Negotiated, MediaError> {
        let n = self.negotiate(peer)?;
        match (&n.receive_key, offered_key) {
            (Some(r), Some(k)) if n.crypto_tag == Some(1) && r.as_base64() != k.as_base64() => (),
            (None, None) => (),
            _ => return Err(ProtectionRequired),
        }
        if !self.offered().any(|pair| pair == (n.codec, n.payload_type)) {
            return Err(InvalidPayload);
        }
        Ok(n)
    }
    fn negotiate(&self, peer: &str) -> Result<Negotiated, MediaError> {
        let mut audio = Audio::parse(peer)?;
        if self.policy == Protection::RequireSrtp && !audio.secure {
            return Err(ProtectionRequired);
        }
        let (crypto_tag, receive_key) = match audio.crypto.take() {
            Some((tag, key)) if audio.secure => (Some(tag), Some(key)),
            None if !audio.secure => (None, None),
            _ => return Err(InvalidCrypto),
        };
        let (codec, payload_type) = self
            .codecs
            .iter()
            .find_map(|&c| {
                audio
                    .pts
                    .iter()
                    .find(|&&pt| audio.matches(pt, c))
                    .map(|&pt| (c, pt))
            })
            .ok_or(NoCommonCodec)?;
        let dtmf_pt = self.dtmf.and_then(|_| {
            audio.pts.iter().copied().find(|pt| {
                *pt >= 96
                    && audio
                        .maps
                        .get(pt)
                        .is_some_and(|m| m.eq_ignore_ascii_case("telephone-event/8000"))
            })
        });
        Ok(Negotiated {
            codec,
            payload_type,
            dtmf_pt,
            encapsulation: self.encapsulation,
            receive_key,
            crypto_tag,
        })
    }
}

struct Audio<'a> {
    secure: bool,
    pts: Vec<u8>,
    maps: BTreeMap<u8, &'a str>,
    crypto: Option<(u32, SdesKey)>,
}
impl<'a> Audio<'a> {
    fn matches(&self, pt: u8, c: Codec) -> bool {
        let (fixed, name) = c.mapping();
        if pt < 96 && pt != fixed {
            return false;
        }
        match self.maps.get(&pt) {
            Some(map) => {
                map.eq_ignore_ascii_case(name)
                    || (c != Opus
                        && map
                            .strip_suffix("/1")
                            .is_some_and(|m| m.eq_ignore_ascii_case(name)))
            }
            None => pt < 96 && pt == fixed,
        }
    }
    fn parse(peer: &'a str) -> Result<Self, MediaError> {
        let mut lines = peer.lines();
        let mut m = lines
            .find_map(|l| l.strip_prefix("m=audio "))
            .ok_or(MalformedSdp)?
            .split_ascii_whitespace();
        if m.next()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or_default()
            == 0
        {
            return Err(MalformedSdp);
        }
        let secure = match m.next() {
            Some("RTP/SAVP") => true,
            Some("RTP/AVP") => false,
            _ => return Err(MalformedSdp),
        };
        let mut pts = Vec::new();
        for word in m {
            let pt = word.parse::<u8>().map_err(|_| InvalidPayload)?;
            if pt > 127 || pts.contains(&pt) {
                return Err(InvalidPayload);
            }
            pts.push(pt);
        }
        if pts.is_empty() {
            return Err(MalformedSdp);
        }
        let mut maps = BTreeMap::new();
        let mut crypto = None;
        for line in lines.take_while(|l| !l.starts_with("m=")) {
            if let Some(value) = line.strip_prefix("a=rtpmap:") {
                let mut fields = value.split_ascii_whitespace();
                let pt = fields
                    .next()
                    .and_then(|v| v.parse::<u8>().ok())
                    .ok_or(InvalidPayload)?;
                let name = fields.next().ok_or(MalformedSdp)?;
                if fields.next().is_some() || maps.insert(pt, name).is_some() {
                    return Err(MalformedSdp);
                }
            } else if let Some(value) = line.strip_prefix("a=crypto:") {
                let mut fields = value.split_ascii_whitespace();
                if !secure {
                    return Err(InvalidCrypto);
                }
                let tag = fields
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|t| *t > 0)
                    .ok_or(InvalidCrypto)?;
                if fields.next() != Some(SUITE) {
                    continue;
                }
                let key = fields
                    .next()
                    .and_then(|s| s.strip_prefix("inline:"))
                    .ok_or(InvalidCrypto)?;
                if fields.next().is_some() {
                    return Err(InvalidCrypto);
                }
                if crypto.is_none() {
                    crypto = Some((tag, SdesKey::from_base64(key)?))
                }
            }
        }
        Ok(Self {
            secure,
            pts,
            maps,
            crypto,
        })
    }
}

fn render(
    local: SocketAddr,
    codecs: &[(Codec, u8)],
    dtmf: Option<u8>,
    crypto: Option<(u32, &SdesKey)>,
) -> Result<LocalSdp, MediaError> {
    if local.port() == 0 {
        return Err(MalformedSdp);
    }
    let addr = format!(
        "IN {} {}",
        if local.is_ipv4() { "IP4" } else { "IP6" },
        local.ip()
    );
    let profile = if crypto.is_some() {
        "RTP/SAVP"
    } else {
        "RTP/AVP"
    };
    let mut out = Zeroizing::new(format!(
        "v=0\r\no=- 1 1 {addr}\r\ns=-\r\nc={addr}\r\nt=0 0\r\nm=audio {} {profile}",
        local.port()
    ));
    for pt in codecs.iter().map(|c| c.1).chain(dtmf) {
        write!(out, " {pt}").unwrap()
    }
    out.push_str("\r\n");
    for &(codec, pt) in codecs {
        write!(out, "a=rtpmap:{pt} {}\r\n", codec.mapping().1).unwrap()
    }
    if let Some(pt) = dtmf {
        write!(
            out,
            "a=rtpmap:{pt} telephone-event/8000\r\na=fmtp:{pt} 0-15\r\n"
        )
        .unwrap()
    }
    if let Some((tag, key)) = crypto {
        write!(out, "a=crypto:{tag} {SUITE} inline:{}\r\n", key.as_base64()).unwrap()
    }
    Ok(LocalSdp(out))
}
