use std::fmt;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    BadInverse,
    TooLarge,
    MissingTag,
    InvalidTag,
    WrongTag,
    DecoderFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    Ysma,
    Csr0,
    Ssa0,
    Auth,
    Lapk,
    Apdu,
    Ping,
    Pong,
    Sip0,
    Rtp0,
    Srtp,
    Salt,
    Conf,
    Updt,
    Fwlp,
    Msc0,
    Other([u8; 4]),
}

impl Tag {
    pub fn parse(payload: &[u8]) -> Result<Self, FrameError> {
        Ok(
            match payload.first_chunk::<4>().ok_or(FrameError::MissingTag)? {
                b"YSMA" => Self::Ysma,
                b"CSR0" => Self::Csr0,
                b"SSA0" => Self::Ssa0,
                b"AUTH" => Self::Auth,
                b"LAPK" => Self::Lapk,
                b"APDU" => Self::Apdu,
                b"PING" => Self::Ping,
                b"PONG" => Self::Pong,
                b"Sip0" => Self::Sip0,
                b"RTP0" => Self::Rtp0,
                b"SRTP" => Self::Srtp,
                b"SALT" => Self::Salt,
                b"CONF" => Self::Conf,
                b"UPDT" => Self::Updt,
                b"FWLP" => Self::Fwlp,
                b"MSC0" => Self::Msc0,
                bytes if bytes.iter().all(u8::is_ascii_graphic) => Self::Other(*bytes),
                _ => return Err(FrameError::InvalidTag),
            },
        )
    }
}

/// A complete TCP frame. UDP uses only the payload.
pub struct Frame(Zeroizing<Vec<u8>>);
impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Frame([REDACTED])")
    }
}
impl Frame {
    pub fn encode(payload: &[u8]) -> Result<Self, FrameError> {
        Self::from_parts(payload, &[])
    }
    pub(crate) fn from_parts(prefix: &[u8], body: &[u8]) -> Result<Self, FrameError> {
        Tag::parse(prefix)?;
        let n = u16::try_from(prefix.len().saturating_add(body.len()))
            .map_err(|_| FrameError::TooLarge)?;
        let mut data = Zeroizing::new(Vec::with_capacity(n as usize + 4));
        data.extend(n.to_le_bytes());
        data.extend((!n).to_le_bytes());
        data.extend_from_slice(prefix);
        data.extend_from_slice(body);
        Ok(Self(data))
    }
    pub fn wire(&self) -> &[u8] {
        &self.0
    }
    pub fn payload(&self) -> &[u8] {
        &self.0[4..]
    }
    pub fn tag(&self) -> Tag {
        Tag::parse(self.payload()).expect("validated frame")
    }
}

/// One decoder per connection. A malformed header permanently fails this stream.
pub struct FrameDecoder {
    max: usize,
    pending: Zeroizing<Vec<u8>>,
    failed: bool,
}
impl FrameDecoder {
    pub fn new(max_payload: usize) -> Self {
        Self {
            max: max_payload,
            pending: Default::default(),
            failed: false,
        }
    }
    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<Frame>, FrameError> {
        if self.failed {
            return Err(FrameError::DecoderFailed);
        }
        let result = self.decode(input);
        self.failed = result.is_err();
        result
    }
    fn decode(&mut self, mut input: &[u8]) -> Result<Vec<Frame>, FrameError> {
        let mut frames = Vec::new();
        while !input.is_empty() {
            self.take(&mut input, 4);
            let Some(&[a, b, c, d]) = self.pending.first_chunk() else {
                break;
            };
            let n = u16::from_le_bytes([a, b]);
            if u16::from_le_bytes([c, d]) != !n {
                return Err(FrameError::BadInverse);
            }
            let n = n as usize;
            if n < 4 {
                return Err(FrameError::MissingTag);
            }
            if n > self.max {
                return Err(FrameError::TooLarge);
            }
            self.take(&mut input, n + 4);
            if self.pending.len() == n + 4 {
                Tag::parse(&self.pending[4..])?;
                frames.push(Frame(std::mem::take(&mut self.pending)));
            }
        }
        Ok(frames)
    }
    fn take(&mut self, input: &mut &[u8], target: usize) {
        let count = target.saturating_sub(self.pending.len()).min(input.len());
        self.pending.extend_from_slice(&input[..count]);
        *input = &input[count..];
    }
}
