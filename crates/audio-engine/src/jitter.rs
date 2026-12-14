//! Bounded playout for one SSRC. Audio and event packets consume one slot
//! each. The jitter estimator only compares consecutive audio arrivals.
use crate::{Pcm, SAMPLES};

pub const CAPACITY: usize = 32;
const MAX_UNDERRUN: u32 = 50;
pub type Encoded = [u8; SAMPLES];

pub enum Frame {
    Audio(Encoded),
    Event,
}
pub enum Playout {
    Waiting,
    Received(Frame),
    Missing,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferStats {
    pub duplicates: u64,
    pub late: u64,
    pub overflow: u64,
}
#[derive(Default)]
struct Interarrival {
    previous: Option<(u64, u32)>,
    samples: f64,
}
impl Interarrival {
    fn observe(&mut self, ms: u64, ts: u32) {
        if let Some((last, stamp)) = self.previous.replace((ms, ts)) {
            let elapsed = ms.saturating_sub(last) as f64 * 8.;
            let delta = f64::from(ts.wrapping_sub(stamp) as i32);
            self.samples += ((elapsed - delta).abs() - self.samples) / 16.;
        }
    }
}

#[derive(Default)]
pub struct JitterBuffer {
    slots: [Option<Frame>; CAPACITY],
    next: Option<u16>,
    started: bool,
    prebuffer: bool,
    underruns: u32,
    loss: u64,
    jitter: Interarrival,
    stats: BufferStats,
}
impl JitterBuffer {
    pub fn jitter_ms(&self) -> u32 {
        (self.jitter.samples / 8.).round() as u32
    }
    pub fn stats(&self) -> BufferStats {
        self.stats
    }
    pub fn take_loss(&mut self) -> u64 {
        std::mem::take(&mut self.loss)
    }
    fn index(seq: u16) -> usize {
        seq as usize % CAPACITY
    }

    /// Returns false for a duplicate or late packet. Sequence comparisons
    /// are valid within the signed half of the 16-bit sequence space.
    pub fn push(&mut self, seq: u16, ts: u32, now_ms: u64, frame: Frame) -> bool {
        let first = *self.next.get_or_insert(seq);
        let offset = seq.wrapping_sub(first) as i16;
        if offset < 0 {
            let back = usize::from(offset.unsigned_abs());
            // Reorder at startup only if the previous tail will still fit.
            if self.started
                || back >= CAPACITY
                || (0..back).any(|i| self.slots[Self::index(seq.wrapping_add(i as u16))].is_some())
            {
                self.stats.late += 1;
                return false;
            }
            self.next = Some(seq);
        } else if offset as usize >= CAPACITY {
            // Bound work even for a jump of thousands of sequence numbers.
            let shift = offset as usize + 1 - CAPACITY;
            for i in 0..shift.min(CAPACITY) {
                let index = Self::index(first.wrapping_add(i as u16));
                if self.slots[index].take().is_some() {
                    self.stats.overflow += 1;
                } else {
                    self.loss += 1;
                }
            }
            self.loss += shift.saturating_sub(CAPACITY) as u64;
            self.next = Some(first.wrapping_add(shift as u16));
        }
        let index = Self::index(seq);
        if self.slots[index].is_some() {
            self.stats.duplicates += 1;
            return false;
        }
        if matches!(frame, Frame::Audio(_)) {
            self.jitter.observe(now_ms, ts);
        }
        self.slots[index] = Some(frame);
        true
    }

    /// One tick of startup delay permits adjacent packets to change order.
    /// A trailing outage is only counted as packet loss once traffic resumes.
    pub fn pop(&mut self) -> Playout {
        let Some(seq) = self.next else {
            return Playout::Waiting;
        };
        if !self.prebuffer {
            self.prebuffer = true;
            return Playout::Waiting;
        }
        self.started = true;
        self.next = Some(seq.wrapping_add(1));
        if let Some(frame) = self.slots[Self::index(seq)].take() {
            self.loss += u64::from(self.underruns);
            self.underruns = 0;
            Playout::Received(frame)
        } else {
            self.underruns += 1;
            if self.underruns >= MAX_UNDERRUN {
                self.flush();
            }
            Playout::Missing
        }
    }
    pub fn flush(&mut self) {
        self.slots = std::array::from_fn(|_| None);
        self.next = None;
        self.started = false;
        self.prebuffer = false;
        self.underruns = 0;
        self.jitter = Interarrival::default();
    }
}

/// Repeat the last decoded frame with a linear 60 ms decay to silence.
/// Concealed samples are never counted as a received packet.
pub struct Plc {
    last: Pcm,
    remaining: usize,
}
impl Default for Plc {
    fn default() -> Self {
        Self {
            last: [0; SAMPLES],
            remaining: 0,
        }
    }
}
impl Plc {
    const FADE: usize = SAMPLES * 3;
    pub fn remember(&mut self, pcm: Pcm) {
        self.last = pcm;
        self.remaining = Self::FADE;
    }
    pub fn conceal(&mut self) -> Pcm {
        std::array::from_fn(|i| {
            self.remaining = self.remaining.saturating_sub(1);
            (i32::from(self.last[i]) * self.remaining as i32 / Self::FADE as i32) as i16
        })
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    pub rms: f64,
    pub peak: u16,
}
impl Levels {
    pub fn measure(pcm: &Pcm) -> Self {
        let mut energy = 0i64;
        let mut peak = 0;
        for &x in pcm {
            peak = peak.max(x.unsigned_abs());
            energy += i64::from(x) * i64::from(x);
        }
        Self {
            rms: (energy as f64 / SAMPLES as f64).sqrt(),
            peak,
        }
    }
    /// About -50 dBFS, comfortably above the A-law silence floor (±8).
    pub fn audible(self) -> bool {
        self.rms >= 104.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn audio(n: u8) -> Frame {
        Frame::Audio([n; SAMPLES])
    }
    fn check(buffer: &mut JitterBuffer, value: u8) {
        assert!(matches!(buffer.pop(),Playout::Received(Frame::Audio(a)) if a[0]==value));
    }
    #[test]
    fn reorder_duplicates_loss_and_wrap() {
        let mut j = JitterBuffer::default();
        j.push(0, 0, 0, audio(2));
        assert!(matches!(j.pop(), Playout::Waiting));
        assert!(j.push(65535, u32::MAX - 159, 1, audio(1)));
        assert!(!j.push(0, 0, 2, audio(8)));
        check(&mut j, 1);
        assert!(!j.push(65535, 0, 4, audio(9)));
        check(&mut j, 2);
        j.push(2, 320, 40, audio(4));
        assert!(matches!(j.pop(), Playout::Missing));
        check(&mut j, 4);
        assert_eq!(j.take_loss(), 1);
        assert_eq!(
            j.stats(),
            BufferStats {
                duplicates: 1,
                late: 1,
                overflow: 0
            }
        );
    }
    #[test]
    fn overflow_and_timestamp_wrap() {
        let mut j = JitterBuffer::default();
        j.push(0, u32::MAX - 159, 0, audio(0));
        j.push(1, 0, 20, audio(1));
        assert_eq!(j.jitter_ms(), 0);
        j.push(2, 160, 56, audio(2));
        assert_eq!(j.jitter_ms(), 1);
        j.push(3200, 320, 80, audio(5));
        assert_eq!(j.stats().overflow, 3);
        assert!(matches!(j.pop(), Playout::Waiting));
        for _ in 1..CAPACITY {
            assert!(matches!(j.pop(), Playout::Missing));
        }
        check(&mut j, 5);
        assert_eq!(j.take_loss(), 3197);
    }
    #[test]
    fn concealment_decays_and_meter_handles_extremes() {
        let mut p = Plc::default();
        assert_eq!(p.conceal(), [0; SAMPLES]);
        p.remember([i16::MIN; SAMPLES]);
        let mut peak = Levels::measure(&[i16::MIN; SAMPLES]).peak;
        assert_eq!(peak, 32768);
        for _ in 0..4 {
            let next = Levels::measure(&p.conceal()).peak;
            assert!(next < peak);
            peak = next;
        }
        assert_eq!(peak, 0);
        assert!(!Levels::measure(&[8; SAMPLES]).audible());
    }
}
