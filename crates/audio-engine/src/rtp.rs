//! RFC 3550 packet views and 3CX UDP encapsulation. No TCP length header.
use crate::{Error, Result};
use core_media::{Encapsulation, Negotiated};
use core_transport::framing::Tag;

#[derive(Clone, Copy)]
pub struct Extension<'a> {
    pub profile: u16,
    pub data: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct RtpPacket<'a> {
    pub marker: bool,
    pub payload_type: u8,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    /// Network-order CSRC words, borrowed from the original packet.
    pub csrc: &'a [u8],
    pub extension: Option<Extension<'a>>,
    pub padding: u8,
    pub payload: &'a [u8],
}

impl<'a> RtpPacket<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let h = bytes.first_chunk::<12>().ok_or(Error::InvalidRtp)?;
        if h[0] >> 6 != 2 {
            return Err(Error::InvalidRtp);
        }
        let cc = usize::from(h[0] & 15) * 4;
        let csrc = bytes.get(12..12 + cc).ok_or(Error::InvalidRtp)?;
        let mut body = &bytes[12 + cc..];
        let extension = if h[0] & 0x10 != 0 {
            let ext = body.first_chunk::<4>().ok_or(Error::InvalidRtp)?;
            let len = usize::from(u16::from_be_bytes([ext[2], ext[3]])) * 4;
            let data = body.get(4..4 + len).ok_or(Error::InvalidRtp)?;
            body = &body[4 + len..];
            Some(Extension {
                profile: u16::from_be_bytes([ext[0], ext[1]]),
                data,
            })
        } else {
            None
        };
        let padding = if h[0] & 0x20 != 0 {
            let &n = body.last().ok_or(Error::InvalidRtp)?;
            if n == 0 || usize::from(n) > body.len() {
                return Err(Error::InvalidRtp);
            }
            body = &body[..body.len() - usize::from(n)];
            n
        } else {
            0
        };
        Ok(Self {
            marker: h[1] & 128 != 0,
            payload_type: h[1] & 127,
            seq: u16::from_be_bytes([h[2], h[3]]),
            timestamp: u32::from_be_bytes([h[4], h[5], h[6], h[7]]),
            ssrc: u32::from_be_bytes([h[8], h[9], h[10], h[11]]),
            csrc,
            extension,
            padding,
            payload: body,
        })
    }
    pub fn csrc_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.csrc
            .chunks_exact(4)
            .map(|w| u32::from_be_bytes([w[0], w[1], w[2], w[3]]))
    }
    /// Writes directly into caller storage. All lengths are checked before writing.
    pub fn write_into(&self, out: &mut [u8]) -> Result<usize> {
        if self.payload_type > 127 || self.csrc.len() > 60 || !self.csrc.len().is_multiple_of(4) {
            return Err(Error::InvalidRtp);
        }
        let mut offset = 12 + self.csrc.len();
        if let Some(ext) = self.extension {
            if !ext.data.len().is_multiple_of(4) || ext.data.len() / 4 > u16::MAX as usize {
                return Err(Error::InvalidRtp);
            }
            offset += 4 + ext.data.len();
        }
        let len = offset + self.payload.len() + usize::from(self.padding);
        let buf = out.get_mut(..len).ok_or(Error::InvalidFrame)?;
        buf[0] = 0x80
            | (u8::from(self.padding != 0) << 5)
            | (u8::from(self.extension.is_some()) << 4)
            | (self.csrc.len() / 4) as u8;
        buf[1] = (u8::from(self.marker) << 7) | self.payload_type;
        buf[2..4].copy_from_slice(&self.seq.to_be_bytes());
        buf[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
        buf[8..12].copy_from_slice(&self.ssrc.to_be_bytes());
        let start = 12 + self.csrc.len();
        buf[12..start].copy_from_slice(self.csrc);
        if let Some(ext) = self.extension {
            buf[start..start + 2].copy_from_slice(&ext.profile.to_be_bytes());
            buf[start + 2..start + 4].copy_from_slice(&((ext.data.len() / 4) as u16).to_be_bytes());
            buf[start + 4..offset].copy_from_slice(ext.data);
        }
        let end = offset + self.payload.len();
        buf[offset..end].copy_from_slice(self.payload);
        if self.padding != 0 {
            buf[end..].fill(0);
            buf[len - 1] = self.padding;
        }
        Ok(len)
    }
}

pub fn wrap_tunnel_rtp0(rtp_bytes: &[u8]) -> Vec<u8> {
    [b"RTP0".as_slice(), rtp_bytes].concat()
}
pub fn unwrap_tunnel_rtp0(datagram: &[u8]) -> Result<&[u8]> {
    match Tag::parse(datagram) {
        Ok(Tag::Rtp0) => Ok(&datagram[4..]),
        Ok(Tag::Ping) => Err(Error::TunnelPing),
        Ok(Tag::Apdu) => Err(Error::TunnelChallenge),
        Ok(Tag::Srtp) => Err(Error::EncryptionRequired),
        _ => Err(Error::WrongFraming),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaTransportFraming {
    DirectRtp,
    TunnelRtp0,
    TunnelSrtp,
}
impl MediaTransportFraming {
    pub fn negotiated(n: &Negotiated) -> Result<Self> {
        // SDES and tunnel exporter material are distinct. Neither can be
        // downgraded or substituted for the other.
        if n.receive_key.is_some() {
            return Err(Error::EncryptionRequired);
        }
        Ok(match n.encapsulation {
            Encapsulation::Direct => Self::DirectRtp,
            Encapsulation::Tunnel => Self::TunnelRtp0,
        })
    }
    pub fn unwrap(self, d: &[u8]) -> Result<&[u8]> {
        match self {
            Self::DirectRtp => Ok(d),
            Self::TunnelRtp0 => unwrap_tunnel_rtp0(d),
            Self::TunnelSrtp => Err(Error::EncryptionRequired),
        }
    }
    pub fn write(self, p: &RtpPacket<'_>, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::TunnelSrtp => Err(Error::EncryptionRequired),
            Self::DirectRtp => p.write_into(buf),
            Self::TunnelRtp0 => {
                let n = p.write_into(buf.get_mut(4..).ok_or(Error::InvalidFrame)?)?;
                buf[..4].copy_from_slice(b"RTP0");
                Ok(n + 4)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn borrowed_extended_padded_packet() {
        let bytes = [
            0xb1, 0x88, 0xff, 0xff, 0, 0, 0, 9, 0, 0, 0, 7, 0, 0, 0, 4, 0xbe, 0xde, 0, 1, 1, 2, 3,
            4, 9, 8, 7, 0, 2,
        ];
        let p = RtpPacket::parse(&bytes).unwrap();
        assert_eq!(
            (p.seq, p.timestamp, p.ssrc, p.marker, p.payload_type),
            (65535, 9, 7, true, 8)
        );
        assert_eq!(p.csrc_ids().collect::<Vec<_>>(), [4]);
        assert_eq!(p.extension.unwrap().profile, 0xbede);
        assert!(std::ptr::eq(p.payload, &bytes[24..27]));
        let mut out = [0; 29];
        assert_eq!(p.write_into(&mut out[..28]), Err(Error::InvalidFrame));
        assert_eq!(p.write_into(&mut out), Ok(bytes.len()));
        assert_eq!(bytes, out);
        for n in 0..=24 {
            assert!(RtpPacket::parse(&bytes[..n]).is_err());
        }
        for (i, v) in [(0, 0x71), (0, 0xbf), (18, 255), (28, 0), (28, 6)] {
            let mut bad = bytes;
            bad[i] = v;
            assert!(RtpPacket::parse(&bad).is_err());
        }
    }
    #[test]
    fn controls_are_not_media() {
        assert_eq!(wrap_tunnel_rtp0(&[0x80, 8]), b"RTP0\x80\x08");
        assert_eq!(unwrap_tunnel_rtp0(b"RTP0xyz"), Ok(&b"xyz"[..]));
        assert_eq!(unwrap_tunnel_rtp0(b"PING"), Err(Error::TunnelPing));
        assert_eq!(
            unwrap_tunnel_rtp0(b"APDUclnt."),
            Err(Error::TunnelChallenge)
        );
        assert_eq!(unwrap_tunnel_rtp0(b"SRTP"), Err(Error::EncryptionRequired));
        assert_eq!(
            MediaTransportFraming::TunnelSrtp.unwrap(b"RTP0"),
            Err(Error::EncryptionRequired)
        );
    }
}
