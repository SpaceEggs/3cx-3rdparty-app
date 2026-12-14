//! G.711, using arithmetic shifts before taking the magnitude so the negative
//! quantizer thresholds follow the signed 13-bit (A) / 14-bit (µ) input.
use crate::{Error, Result};
use core_media::Codec;

pub fn encode_alaw(sample: i16) -> u8 {
    let x = i32::from(sample) >> 3;
    let (m, mask) = if x < 0 { (!x, 0x55) } else { (x, 0xd5) };
    let segment = m.max(1).ilog2().saturating_sub(4);
    let mantissa = (m >> segment.max(1)) as u8 & 15;
    mask ^ ((segment as u8) << 4 | mantissa)
}

pub fn decode_alaw(byte: u8) -> i16 {
    let a = byte ^ 0x55;
    let segment = (a >> 4) & 7;
    let mut m = i32::from(a & 15) * 16 + 8;
    if segment > 0 {
        m = (m + 256) << (segment - 1);
    }
    if a & 128 == 0 {
        -m as i16
    } else {
        m as i16
    }
}

pub fn encode_mulaw(sample: i16) -> u8 {
    let x = i32::from(sample) >> 2;
    let m = (x.abs() + 33).min(8191);
    let segment = m.ilog2() - 5;
    let mantissa = (m >> (segment + 1)) as u8 & 15;
    let mask = if x < 0 { 0x7f } else { 0xff };
    mask ^ ((segment as u8) << 4 | mantissa)
}

pub fn decode_mulaw(byte: u8) -> i16 {
    let u = !byte;
    let m = ((i32::from(u & 15) * 8 + 132) << ((u >> 4) & 7)) - 132;
    if u & 128 != 0 {
        -m as i16
    } else {
        m as i16
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum G711 {
    Pcma,
    Pcmu,
}
impl TryFrom<Codec> for G711 {
    type Error = Error;
    fn try_from(codec: Codec) -> Result<Self> {
        match codec {
            Codec::PCMA => Ok(Self::Pcma),
            Codec::PCMU => Ok(Self::Pcmu),
            _ => Err(Error::UnsupportedCodec),
        }
    }
}
impl G711 {
    pub fn payload_type(self) -> u8 {
        match self {
            Self::Pcma => 8,
            Self::Pcmu => 0,
        }
    }
    pub fn encode(self, x: i16) -> u8 {
        match self {
            Self::Pcma => encode_alaw(x),
            Self::Pcmu => encode_mulaw(x),
        }
    }
    pub fn decode(self, b: u8) -> i16 {
        match self {
            Self::Pcma => decode_alaw(b),
            Self::Pcmu => decode_mulaw(b),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vectors() {
        for (x, a, u) in [
            (0, 0xd5, 0xff),
            (-1, 0x55, 0x7e),
            (4, 0xd5, 0xfe),
            (-132, 0x5d, 0x6f),
            (1000, 0xfa, 0xce),
            (-1000, 0x7a, 0x4e),
            (32767, 0xaa, 0x80),
            (-32768, 0x2a, 0),
        ] {
            assert_eq!(encode_alaw(x), a);
            assert_eq!(encode_mulaw(x), u);
        }
        assert_eq!(
            [0xd5, 0x55, 0xaa, 0x2a].map(decode_alaw),
            [8, -8, 32256, -32256]
        );
        assert_eq!(
            [0xff, 0x7f, 0x80, 0].map(decode_mulaw),
            [0, 0, 32124, -32124]
        );
    }
    #[test]
    fn monotonic_and_all_codes_round_trip() {
        for law in [G711::Pcma, G711::Pcmu] {
            let mut last = i16::MIN;
            for x in i16::MIN..=i16::MAX {
                let decoded = law.decode(law.encode(x));
                assert!(decoded >= last);
                last = decoded;
            }
            for b in 0..=255 {
                let canonical = if law == G711::Pcmu && b == 127 {
                    255
                } else {
                    b
                };
                assert_eq!(law.encode(law.decode(b)), canonical);
            }
        }
    }
    #[test]
    fn sine_fidelity() {
        for law in [G711::Pcma, G711::Pcmu] {
            let (mut signal, mut noise) = (0., 0.);
            for n in 0..crate::SAMPLES {
                let x = (20000. * (std::f64::consts::TAU * n as f64 / 8.).sin()).round();
                let y = f64::from(law.decode(law.encode(x as i16)));
                signal += x * x;
                noise += (x - y).powi(2);
            }
            assert!(10. * (signal / noise).log10() > 35.);
        }
    }
}
