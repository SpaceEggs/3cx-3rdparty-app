#![forbid(unsafe_code)]
//! One negotiated duplex stream. Drive TX and RX once per 20 ms on a media
//! worker. Device callbacks only exchange PCM with an AudioIo implementation.
pub mod codec;
#[cfg(feature = "device-audio")]
pub mod device;
pub mod dtmf;
pub mod engine;
pub mod jitter;
pub mod resample;
pub mod rtp;
pub mod udp;
#[cfg(feature = "device-audio")]
pub use device::{CpalAudioIo, DeviceInfo};
pub use engine::{AudioEngine, AudioIo, LoopbackAudioIo, Snapshot};
pub use udp::UdpMediaPump;

pub const RATE: u32 = 8000;
pub const FRAME_MS: u32 = 20;
pub const SAMPLES: usize = (RATE * FRAME_MS / 1000) as usize;
pub type Pcm = [i16; SAMPLES];

/// Errors exclude device identifiers, packet contents and telephone events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    UnsupportedCodec,
    InvalidFormat,
    InvalidFrame,
    InvalidRtp,
    InvalidPayload,
    WrongSource,
    WrongFraming,
    TunnelPing,
    TunnelChallenge,
    EncryptionRequired,
    DtmfDisabled,
    InvalidDigit,
    QueueFull,
    DeviceUnavailable,
    RandomUnavailable,
    Socket(std::io::ErrorKind),
}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Socket(value.kind())
    }
}
pub type Result<T> = std::result::Result<T, Error>;
