//! Streaming linear interpolation. Integer phase is measured in units of
//! 1/output_rate of an input interval. No floating-point clock drift.
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: usize,
}
impl Format {
    pub const MONO_8K: Self = Self {
        rate: crate::RATE,
        channels: 1,
    };
    fn validate(self) -> Result<()> {
        if !(8000..=192000).contains(&self.rate) || !matches!(self.channels, 1 | 2) {
            return Err(Error::InvalidFormat);
        }
        Ok(())
    }
    /// Interleaved samples per device block. A device adapter should aggregate
    /// variable-size callbacks into these exact 20 ms blocks.
    pub fn block_len(self) -> Result<usize> {
        self.validate()?;
        if !self.rate.is_multiple_of(50) {
            return Err(Error::InvalidFormat);
        }
        Ok(self.rate as usize / 50 * self.channels)
    }
}
pub struct LinearResampler {
    input: Format,
    output: Format,
    phase: u32,
    previous: Option<i16>,
}
impl LinearResampler {
    pub fn new(input: Format, output: Format) -> Result<Self> {
        input.validate()?;
        output.validate()?;
        Ok(Self {
            input,
            output,
            phase: 0,
            previous: None,
        })
    }
    pub fn reset(&mut self) {
        self.phase = 0;
        self.previous = None;
    }
    /// Returns the number of interleaved output samples written. Insufficient
    /// capacity leaves the stream state and destination unchanged.
    pub fn process(&mut self, src: &[i16], dst: &mut [i16]) -> Result<usize> {
        if !src.len().is_multiple_of(self.input.channels) {
            return Err(Error::InvalidFrame);
        }
        let count = (self.phase as u128
            + (src.len() / self.input.channels) as u128 * self.output.rate as u128)
            / self.input.rate as u128;
        if count > (dst.len() / self.output.channels) as u128 {
            return Err(Error::InvalidFrame);
        }
        let mut written = 0;
        for frame in src.chunks_exact(self.input.channels) {
            let next = if frame.len() == 2 {
                ((i32::from(frame[0]) + i32::from(frame[1])) / 2) as i16
            } else {
                frame[0]
            };
            let prev = self.previous.replace(next).unwrap_or(next);
            self.phase += self.output.rate;
            while self.phase >= self.input.rate {
                self.phase -= self.input.rate;
                let weighted = i64::from(prev) * i64::from(self.phase)
                    + i64::from(next) * i64::from(self.output.rate - self.phase);
                let value = (weighted / i64::from(self.output.rate)) as i16;
                dst[written..written + self.output.channels].fill(value);
                written += self.output.channels;
            }
        }
        Ok(written)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_duplex_blocks_and_safe_stereo_downmix() {
        for rate in [8000, 16000, 44100, 48000] {
            let device = Format { rate, channels: 2 };
            let mut samples = [32000, 30000].repeat(device.block_len().unwrap() / 2);
            let mut mono = [0; 160];
            let mut down = LinearResampler::new(device, Format::MONO_8K).unwrap();
            let mut up = LinearResampler::new(Format::MONO_8K, device).unwrap();
            for _ in 0..20 {
                assert_eq!(down.process(&samples, &mut mono), Ok(160));
                assert_eq!(mono, [31000; 160]);
                assert_eq!(up.process(&mono, &mut samples), Ok(samples.len()));
                assert!(samples.iter().all(|&x| x == 31000));
            }
        }
    }
    #[test]
    fn splitting_inside_a_fractional_interval_preserves_samples() {
        let high = Format {
            rate: 44100,
            channels: 1,
        };
        for (a, b) in [(high, Format::MONO_8K), (Format::MONO_8K, high)] {
            let src: Vec<i16> = (0..a.rate / 10).map(|i| i as i16 * 4).collect();
            let mut full = vec![0; b.rate as usize / 10];
            let mut parts = full.clone();
            let mut r = LinearResampler::new(a, b).unwrap();
            assert_eq!(r.process(&src, &mut full), Ok(full.len()));
            r.reset();
            let mut offset = 0;
            for chunk in src.chunks(73) {
                offset += r.process(chunk, &mut parts[offset..]).unwrap();
            }
            assert_eq!(offset, full.len());
            assert_eq!(parts, full);
            assert!(parts.windows(2).all(|p| (0..=23).contains(&(p[1] - p[0]))));
        }
    }
}
