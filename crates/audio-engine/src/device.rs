//! Real hardware duplex audio via `cpal` (CoreAudio on macOS, WASAPI on Windows).
//!
//! Callbacks only exchange bounded PCM ring buffers via non-blocking `try_lock`
//! and never perform networking, allocation spikes, or raw device-ID logging.
use crate::{
    engine::AudioIo,
    resample::{Format, LinearResampler},
    Error, Result,
};
use core_media::Route;
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, Sample, SampleFormat, Stream, StreamConfig, SupportedStreamConfig,
};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fmt,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

/// Opaque device descriptor safe to display in UI without exposing OS internals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// 32-char lowercase hex hash compatible with `AudioRoute::DesktopDevice`.
    pub id: String,
    pub label: String,
    pub is_default: bool,
}

fn opaque_device_id(kind: &str, name: &str) -> String {
    let digest = Sha256::digest(format!("softphone-audio/{kind}/{name}").as_bytes());
    let mut out = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Enumerate current OS output devices with opaque 32-hex IDs.
pub fn list_output_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|d| {
            let name = d.name().ok()?;
            Some(DeviceInfo {
                id: opaque_device_id("out", &name),
                is_default: !default_name.is_empty() && name == default_name,
                label: name,
            })
        })
        .collect()
}

/// Enumerate current OS input devices with opaque 32-hex IDs.
pub fn list_input_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|d| {
            let name = d.name().ok()?;
            Some(DeviceInfo {
                id: opaque_device_id("in", &name),
                is_default: !default_name.is_empty() && name == default_name,
                label: name,
            })
        })
        .collect()
}

/// Bounded PCM ring buffer (capacity in mono samples). Drops oldest on overflow.
struct Ring {
    buf: VecDeque<i16>,
    cap: usize,
}
impl Ring {
    fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap),
            cap,
        }
    }
    fn push_slice(&mut self, samples: &[i16]) {
        let total = self.buf.len().saturating_add(samples.len());
        if total > self.cap {
            let drop = (total - self.cap).min(self.buf.len());
            self.buf.drain(..drop);
        }
        let take_start = samples.len().saturating_sub(self.cap);
        self.buf.extend(&samples[take_start..]);
    }
    fn pop_into(&mut self, out: &mut [i16]) -> usize {
        let n = out.len().min(self.buf.len());
        for slot in &mut out[..n] {
            *slot = self.buf.pop_front().unwrap_or(0);
        }
        out[n..].fill(0);
        n
    }
    fn clear(&mut self) {
        self.buf.clear();
    }
}

fn clamp_i16_f32(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
}
fn i16_to_f32(v: i16) -> f32 {
    f32::from(v) / 32768.0
}

fn choose_canonical_rate(cfg: &SupportedStreamConfig) -> u32 {
    let r = cfg.sample_rate().0;
    if (8000..=192000).contains(&r) && r.is_multiple_of(50) {
        r
    } else {
        48_000
    }
}

fn build_input_stream(
    device: &Device,
    canonical: Format,
    ring: Arc<Mutex<Ring>>,
    available: Arc<AtomicBool>,
) -> Result<Stream> {
    let supported = device
        .default_input_config()
        .map_err(|_| Error::DeviceUnavailable)?;
    let sample_format = supported.sample_format();
    let cfg: StreamConfig = supported.into();
    let in_channels = usize::from(cfg.channels).max(1);
    let in_rate = cfg.sample_rate.0;
    let needs_resample = in_rate != canonical.rate;
    let resampler = if needs_resample && (8000..=192000).contains(&in_rate) {
        LinearResampler::new(
            Format {
                rate: in_rate,
                channels: 1,
            },
            canonical,
        )
        .ok()
    } else {
        None
    };
    let resampler = Arc::new(Mutex::new(resampler));
    let err_avail = Arc::clone(&available);
    let err_fn = move |_| {
        err_avail.store(false, Ordering::Release);
    };

    macro_rules! build_in {
        ($T:ty, $to_i16:expr) => {{
            let ring = Arc::clone(&ring);
            let resampler = Arc::clone(&resampler);
            device.build_input_stream(
                &cfg,
                move |data: &[$T], _| {
                    let mut mono = Vec::with_capacity(data.len() / in_channels + 1);
                    for frame in data.chunks_exact(in_channels) {
                        let sum: i32 = frame.iter().map(|s| i32::from(($to_i16)(*s))).sum();
                        mono.push((sum / in_channels as i32).clamp(-32768, 32767) as i16);
                    }
                    let converted = if let Ok(mut guard) = resampler.try_lock() {
                        if let Some(rs) = guard.as_mut() {
                            let est = (mono.len() as u64 * u64::from(canonical.rate)
                                / u64::from(in_rate.max(1)))
                                as usize
                                + 4;
                            let mut out = vec![0i16; est];
                            let n = rs.process(&mono, &mut out).unwrap_or(0);
                            out.truncate(n);
                            out
                        } else {
                            mono
                        }
                    } else {
                        return;
                    };
                    if let Ok(mut guard) = ring.try_lock() {
                        guard.push_slice(&converted);
                    }
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match sample_format {
        SampleFormat::F32 => build_in!(f32, clamp_i16_f32),
        SampleFormat::I16 => build_in!(i16, |s: i16| s),
        SampleFormat::U16 => build_in!(u16, |s: u16| s.to_sample::<i16>()),
        _ => return Err(Error::DeviceUnavailable),
    }
    .map_err(|_| Error::DeviceUnavailable)?;

    stream.play().map_err(|_| Error::DeviceUnavailable)?;
    Ok(stream)
}

fn build_output_stream(
    device: &Device,
    canonical: Format,
    ring: Arc<Mutex<Ring>>,
    available: Arc<AtomicBool>,
) -> Result<Stream> {
    let supported = device
        .default_output_config()
        .map_err(|_| Error::DeviceUnavailable)?;
    let sample_format = supported.sample_format();
    let cfg: StreamConfig = supported.into();
    let out_channels = usize::from(cfg.channels).max(1);
    let out_rate = cfg.sample_rate.0;
    let needs_resample = out_rate != canonical.rate;
    let resampler = if needs_resample && (8000..=192000).contains(&out_rate) {
        LinearResampler::new(
            canonical,
            Format {
                rate: out_rate,
                channels: 1,
            },
        )
        .ok()
    } else {
        None
    };
    let resampler = Arc::new(Mutex::new(resampler));
    let err_avail = Arc::clone(&available);
    let err_fn = move |_| {
        err_avail.store(false, Ordering::Release);
    };

    macro_rules! build_out {
        ($T:ty, $from_i16:expr) => {{
            let ring = Arc::clone(&ring);
            let resampler = Arc::clone(&resampler);
            device.build_output_stream(
                &cfg,
                move |data: &mut [$T], _| {
                    let frames = data.len() / out_channels;
                    let mut mono = vec![0i16; frames];
                    let has_rs = resampler.try_lock().ok().is_some_and(|g| g.is_some());
                    if has_rs {
                        let need_in = ((frames as u64 * u64::from(canonical.rate))
                            / u64::from(out_rate.max(1)))
                            as usize
                            + 2;
                        let mut src = vec![0i16; need_in];
                        let got = ring
                            .try_lock()
                            .map(|mut g| g.pop_into(&mut src))
                            .unwrap_or(0);
                        if got > 0 {
                            if let Ok(mut guard) = resampler.try_lock() {
                                if let Some(rs) = guard.as_mut() {
                                    let est = (got as u64 * u64::from(out_rate)
                                        / u64::from(canonical.rate.max(1)))
                                        as usize
                                        + 4;
                                    let mut tmp = vec![0i16; est.max(frames)];
                                    let n = rs.process(&src[..got], &mut tmp).unwrap_or(0);
                                    let copy = n.min(frames);
                                    mono[..copy].copy_from_slice(&tmp[..copy]);
                                    mono[copy..].fill(0);
                                }
                            }
                        }
                    } else if let Ok(mut guard) = ring.try_lock() {
                        guard.pop_into(&mut mono);
                    }
                    for (frame, sample) in data.chunks_exact_mut(out_channels).zip(mono) {
                        let converted = ($from_i16)(sample);
                        frame.fill(converted);
                    }
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match sample_format {
        SampleFormat::F32 => build_out!(f32, i16_to_f32),
        SampleFormat::I16 => build_out!(i16, |s: i16| s),
        SampleFormat::U16 => build_out!(u16, |s: i16| s.to_sample::<u16>()),
        _ => return Err(Error::DeviceUnavailable),
    }
    .map_err(|_| Error::DeviceUnavailable)?;

    stream.play().map_err(|_| Error::DeviceUnavailable)?;
    Ok(stream)
}

/// Live CoreAudio / WASAPI duplex `AudioIo` backed by bounded ring buffers.
pub struct CpalAudioIo {
    format: Format,
    available: Arc<AtomicBool>,
    capture_ring: Arc<Mutex<Ring>>,
    playout_ring: Arc<Mutex<Ring>>,
    _input: Option<Stream>,
    output: Option<Stream>,
}

impl fmt::Debug for CpalAudioIo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CpalAudioIo")
            .field("rate", &self.format.rate)
            .field("channels", &self.format.channels)
            .field("available", &self.available.load(Ordering::Acquire))
            .finish()
    }
}

impl CpalAudioIo {
    /// Open the default OS input and output devices for full-duplex voice.
    pub fn open_default() -> Result<Self> {
        let host = cpal::default_host();
        let out_dev = host
            .default_output_device()
            .ok_or(Error::DeviceUnavailable)?;
        let out_cfg = out_dev
            .default_output_config()
            .map_err(|_| Error::DeviceUnavailable)?;
        let format = Format {
            rate: choose_canonical_rate(&out_cfg),
            channels: 1,
        };
        let block = format.block_len()?;
        // 6 × 20 ms = 120 ms bounded buffer keeps latency low while absorbing OS bursts.
        let cap = block * 6;
        let capture_ring = Arc::new(Mutex::new(Ring::new(cap)));
        let playout_ring = Arc::new(Mutex::new(Ring::new(cap)));
        let available = Arc::new(AtomicBool::new(true));

        let output = build_output_stream(
            &out_dev,
            format,
            Arc::clone(&playout_ring),
            Arc::clone(&available),
        )?;
        let input = host.default_input_device().and_then(|in_dev| {
            build_input_stream(
                &in_dev,
                format,
                Arc::clone(&capture_ring),
                Arc::clone(&available),
            )
            .ok()
        });

        Ok(Self {
            format,
            available,
            capture_ring,
            playout_ring,
            _input: input,
            output: Some(output),
        })
    }

    /// Open input-only stream for local microphone capture sanity test.
    pub fn open_input_test() -> Result<Self> {
        let host = cpal::default_host();
        let in_dev = host
            .default_input_device()
            .ok_or(Error::DeviceUnavailable)?;
        let in_cfg = in_dev
            .default_input_config()
            .map_err(|_| Error::DeviceUnavailable)?;
        let format = Format {
            rate: choose_canonical_rate(&in_cfg),
            channels: 1,
        };
        let block = format.block_len()?;
        let cap = block * 6;
        let capture_ring = Arc::new(Mutex::new(Ring::new(cap)));
        let playout_ring = Arc::new(Mutex::new(Ring::new(cap)));
        let available = Arc::new(AtomicBool::new(true));
        let input = build_input_stream(
            &in_dev,
            format,
            Arc::clone(&capture_ring),
            Arc::clone(&available),
        )?;
        Ok(Self {
            format,
            available,
            capture_ring,
            playout_ring,
            _input: Some(input),
            output: None,
        })
    }
}

impl AudioIo for CpalAudioIo {
    fn format(&self) -> Format {
        self.format
    }
    fn available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }
    fn discard_capture(&mut self) {
        self.capture_ring
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    fn capture(&mut self, block: &mut [i16]) -> Result<()> {
        if !self.available() {
            return Err(Error::DeviceUnavailable);
        }
        if block.len() != self.format.block_len()? {
            return Err(Error::InvalidFrame);
        }
        if let Ok(mut guard) = self.capture_ring.lock() {
            guard.pop_into(block);
            Ok(())
        } else {
            Err(Error::DeviceUnavailable)
        }
    }
    fn playout(&mut self, block: &[i16]) -> Result<()> {
        if !self.available() {
            return Err(Error::DeviceUnavailable);
        }
        if block.len() != self.format.block_len()? {
            return Err(Error::InvalidFrame);
        }
        if let Ok(mut guard) = self.playout_ring.lock() {
            guard.push_slice(block);
            Ok(())
        } else {
            Err(Error::DeviceUnavailable)
        }
    }
    fn select_route(&mut self, route: &Route) -> Result<()> {
        let host = cpal::default_host();
        let device = match route {
            Route::Default | Route::Speaker | Route::Earpiece | Route::Bluetooth => host
                .default_output_device()
                .ok_or(Error::DeviceUnavailable)?,
            Route::DesktopDevice(target_id) => host
                .output_devices()
                .map_err(|_| Error::DeviceUnavailable)?
                .find(|d| {
                    d.name()
                        .ok()
                        .is_some_and(|n| opaque_device_id("out", &n) == *target_id)
                })
                .ok_or(Error::DeviceUnavailable)?,
        };
        if let Ok(mut guard) = self.playout_ring.lock() {
            guard.clear();
        }
        let next = build_output_stream(
            &device,
            self.format,
            Arc::clone(&self.playout_ring),
            Arc::clone(&self.available),
        )?;
        self.output = Some(next);
        self.available.store(true, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_drops_oldest_on_overflow_and_pads_silence_on_underrun() {
        let mut r = Ring::new(4);
        r.push_slice(&[1, 2, 3, 4, 5, 6]);
        let mut out = [99i16; 6];
        let popped = r.pop_into(&mut out);
        assert_eq!(popped, 4);
        assert_eq!(out, [3, 4, 5, 6, 0, 0]);
    }

    #[test]
    fn opaque_device_ids_are_32_lowercase_hex_and_scoped() {
        let out_id = opaque_device_id("out", "MacBook Pro Speakers");
        let in_id = opaque_device_id("in", "MacBook Pro Speakers");
        assert_eq!(out_id.len(), 32);
        assert!(out_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_ne!(out_id, in_id);
    }
}
