//! RFC 4733 telephone events share the audio sequence number space.
use crate::{Error, Result, SAMPLES};
use core_media::Negotiated;
use std::collections::VecDeque;

const DIGITS: &[u8; 16] = b"0123456789*#ABCD";
const MAX_QUEUE: usize = 32;
const TONE_TICKS: u8 = 5;
const END_COPIES: u8 = 3;

pub struct DtmfPacket {
    pub payload_type: u8,
    pub marker: bool,
    pub timestamp: u32,
    pub payload: [u8; 4],
}
struct Sending {
    code: u8,
    start: u32,
    ticks: u8,
}
pub struct DtmfSender {
    pt: Option<u8>,
    queue: VecDeque<u8>,
    active: Option<Sending>,
}
impl DtmfSender {
    pub fn new(n: &Negotiated) -> Self {
        Self {
            pt: n.dtmf_pt,
            queue: VecDeque::with_capacity(MAX_QUEUE),
            active: None,
        }
    }
    pub fn clear(&mut self) {
        self.queue.clear();
        self.active = None;
    }
    pub fn queue(&mut self, digit: char) -> Result<()> {
        if self.pt.is_none() {
            return Err(Error::DtmfDisabled);
        }
        let code = DIGITS
            .iter()
            .position(|&b| char::from(b) == digit)
            .ok_or(Error::InvalidDigit)?;
        if self.queue.len() >= MAX_QUEUE {
            return Err(Error::QueueFull);
        }
        self.queue.push_back(code as u8);
        Ok(())
    }
    pub fn tick(&mut self, timestamp: u32) -> Option<DtmfPacket> {
        let payload_type = self.pt?;
        if self.active.is_none() {
            self.active = Some(Sending {
                code: self.queue.pop_front()?,
                start: timestamp,
                ticks: 0,
            });
        }
        let s = self.active.as_mut()?;
        s.ticks += 1;
        let [hi, lo] = (u16::from(s.ticks.min(TONE_TICKS)) * SAMPLES as u16).to_be_bytes();
        let end = s.ticks >= TONE_TICKS;
        let packet = DtmfPacket {
            payload_type,
            marker: s.ticks == 1,
            timestamp: s.start,
            payload: [s.code, 10 | (u8::from(end) << 7), hi, lo],
        };
        if s.ticks == TONE_TICKS + END_COPIES - 1 {
            self.active = None;
        }
        Some(packet)
    }
}

#[derive(Clone, Copy)]
pub struct TelephoneEvent {
    pub code: u8,
    pub end: bool,
    pub volume: u8,
    pub duration: u16,
}
impl TelephoneEvent {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let &[code, flags, hi, lo] = data else {
            return Err(Error::InvalidPayload);
        };
        let duration = u16::from_be_bytes([hi, lo]);
        if code >= 16 || duration == 0 {
            return Err(Error::InvalidPayload);
        }
        Ok(Self {
            code,
            end: flags & 128 != 0,
            volume: flags & 63,
            duration,
        })
    }
}

/// Bounded recent completion history tolerates reordered redundant final packets.
pub struct DtmfReceiver {
    completed: VecDeque<(u32, u8)>,
}
impl Default for DtmfReceiver {
    fn default() -> Self {
        Self {
            completed: VecDeque::with_capacity(64),
        }
    }
}
impl DtmfReceiver {
    pub fn receive(&mut self, timestamp: u32, data: &[u8]) -> Result<Option<char>> {
        let e = TelephoneEvent::parse(data)?;
        let id = (timestamp, e.code);
        if !e.end || self.completed.contains(&id) {
            return Ok(None);
        }
        if self.completed.len() == 64 {
            self.completed.pop_front();
        }
        self.completed.push_back(id);
        Ok(Some(char::from(DIGITS[e.code as usize])))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deduplicates_even_after_another_digit() {
        let mut r = DtmfReceiver::default();
        for (code, digit) in DIGITS.iter().enumerate() {
            let mut p = [code as u8, 10, 0, 160];
            assert_eq!(r.receive(1, &p), Ok(None));
            p[1] |= 128;
            assert_eq!(r.receive(1, &p), Ok(Some(char::from(*digit))));
        }
        assert_eq!(r.receive(1, &[0, 138, 0, 160]), Ok(None));
        assert_eq!(r.receive(2, &[0, 138, 0, 160]), Ok(Some('0')));
        for p in [&[0, 128, 0][..], &[16, 128, 0, 160], &[0, 128, 0, 0]] {
            assert_eq!(r.receive(3, p), Err(Error::InvalidPayload));
        }
    }
}
