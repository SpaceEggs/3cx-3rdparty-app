use crate::{
    codec::G711,
    dtmf::{DtmfReceiver, DtmfSender, TelephoneEvent},
    jitter::{BufferStats, Frame, JitterBuffer, Levels, Playout, Plc},
    resample::{Format, LinearResampler},
    rtp::{MediaTransportFraming, RtpPacket},
    Error, Pcm, Result, SAMPLES,
};
use core_media::{
    AudioDeviceManager, AudioStatus, DeviceFallbackNotice, DeviceState, DirectionStats,
    MediaStatsTracker, Negotiated, Route,
};
use core_model::Platform;

/// A fixed-format, interleaved duplex device. Implementations should exchange
/// complete 20 ms blocks via bounded queues, never run networking on a device
/// callback, and discard stale capture on mute or route changes.
pub trait AudioIo {
    fn format(&self) -> Format;
    fn available(&self) -> bool;
    /// Discard pre-transition capture so audio from a muted interval can
    /// never be transmitted when the gate reopens.
    fn discard_capture(&mut self) {}
    fn capture(&mut self, block: &mut [i16]) -> Result<()>;
    fn playout(&mut self, block: &[i16]) -> Result<()>;
    fn select_route(&mut self, _: &Route) -> Result<()> {
        Ok(())
    }
}

/// A repeatable capture block and the most recent playout, with no recording
/// history. Two endpoints can be connected without microphone access.
pub struct LoopbackAudioIo {
    format: Format,
    available: bool,
    input: Vec<i16>,
    output: Vec<i16>,
}
impl LoopbackAudioIo {
    pub fn new(format: Format) -> Result<Self> {
        let len = format.block_len()?;
        Ok(Self {
            format,
            available: true,
            input: vec![0; len],
            output: vec![0; len],
        })
    }
    pub fn input_mut(&mut self) -> &mut [i16] {
        &mut self.input
    }
    pub fn output(&self) -> &[i16] {
        &self.output
    }
    pub fn set_available(&mut self, value: bool) {
        self.available = value;
    }
}
impl AudioIo for LoopbackAudioIo {
    fn format(&self) -> Format {
        self.format
    }
    fn available(&self) -> bool {
        self.available
    }
    fn capture(&mut self, block: &mut [i16]) -> Result<()> {
        if block.len() != self.input.len() {
            return Err(Error::InvalidFrame);
        }
        block.copy_from_slice(&self.input);
        Ok(())
    }
    fn playout(&mut self, block: &[i16]) -> Result<()> {
        if block.len() != self.output.len() {
            return Err(Error::InvalidFrame);
        }
        self.output.copy_from_slice(block);
        Ok(())
    }
}

#[derive(Debug)]
pub struct DirectionSnapshot {
    pub status: AudioStatus,
    pub packets: u64,
    pub lost: u64,
    pub jitter_ms: u32,
    pub levels: Levels,
}
impl DirectionSnapshot {
    fn new(stats: &DirectionStats, levels: Levels, now_ms: u64) -> Self {
        Self {
            status: stats.status(now_ms, PACKET_TIMEOUT_MS),
            packets: stats.packets,
            lost: stats.lost,
            jitter_ms: stats.jitter_ms,
            levels,
        }
    }
}
#[derive(Debug)]
pub struct Snapshot {
    pub tx: DirectionSnapshot,
    pub rx: DirectionSnapshot,
    pub buffer: BufferStats,
}
pub const PACKET_TIMEOUT_MS: u64 = 1000;

/// Stack-owned packet. No Debug implementation for audio or event bytes.
pub struct Datagram {
    data: [u8; SAMPLES + 16],
    len: usize,
}
impl AsRef<[u8]> for Datagram {
    fn as_ref(&self) -> &[u8] {
        &self.data[..self.len]
    }
}
impl std::ops::Deref for Datagram {
    type Target = [u8];
    fn deref(&self) -> &Self::Target {
        self.as_ref()
    }
}

pub struct AudioEngine<I> {
    io: I,
    devices: AudioDeviceManager,
    negotiated: Negotiated,
    law: G711,
    framing: MediaTransportFraming,
    capture: LinearResampler,
    playout: LinearResampler,
    block: Vec<i16>,
    tx_levels: Levels,
    rx_levels: Levels,
    stats: MediaStatsTracker,
    muted: bool,
    held: bool,
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    peer: Option<u32>,
    marker: bool,
    jitter: JitterBuffer,
    plc: Plc,
    sender: DtmfSender,
    receiver: DtmfReceiver,
}
impl<I: AudioIo> AudioEngine<I> {
    pub fn new(platform: Platform, n: Negotiated, io: I) -> Result<Self> {
        let framing = MediaTransportFraming::negotiated(&n)?;
        Self::with_framing(platform, n, io, framing)
    }
    pub fn with_framing(
        platform: Platform,
        n: Negotiated,
        io: I,
        framing: MediaTransportFraming,
    ) -> Result<Self> {
        if framing == MediaTransportFraming::TunnelSrtp {
            return Err(Error::EncryptionRequired);
        }
        if MediaTransportFraming::negotiated(&n)? != framing {
            return Err(Error::WrongFraming);
        }
        let law = G711::try_from(n.codec)?;
        if n.payload_type > 127
            || (n.payload_type < 96 && n.payload_type != law.payload_type())
            || n.dtmf_pt
                .is_some_and(|p| !(96..=127).contains(&p) || p == n.payload_type)
        {
            return Err(Error::InvalidPayload);
        }
        let format = io.format();
        let mut seed = [0; 10];
        getrandom::fill(&mut seed).map_err(|_| Error::RandomUnavailable)?;
        let mut engine = Self {
            devices: AudioDeviceManager::new(platform),
            io,
            framing,
            law,
            capture: LinearResampler::new(format, Format::MONO_8K)?,
            playout: LinearResampler::new(Format::MONO_8K, format)?,
            block: vec![0; format.block_len()?],
            tx_levels: Levels::default(),
            rx_levels: Levels::default(),
            stats: MediaStatsTracker::default(),
            muted: false,
            held: false,
            seq: u16::from_be_bytes([seed[0], seed[1]]),
            timestamp: u32::from_be_bytes([seed[2], seed[3], seed[4], seed[5]]),
            ssrc: u32::from_be_bytes([seed[6], seed[7], seed[8], seed[9]]),
            peer: None,
            marker: true,
            jitter: JitterBuffer::default(),
            plc: Plc::default(),
            sender: DtmfSender::new(&n),
            receiver: DtmfReceiver::default(),
            negotiated: n,
        };
        engine.update_states();
        Ok(engine)
    }
    pub fn io(&self) -> &I {
        &self.io
    }
    pub fn io_mut(&mut self) -> &mut I {
        &mut self.io
    }
    pub fn devices(&self) -> &AudioDeviceManager {
        &self.devices
    }
    pub fn stats(&self) -> &MediaStatsTracker {
        &self.stats
    }
    pub fn snapshot(&self, now_ms: u64) -> Snapshot {
        Snapshot {
            tx: DirectionSnapshot::new(&self.stats.tx, self.tx_levels, now_ms),
            rx: DirectionSnapshot::new(&self.stats.rx, self.rx_levels, now_ms),
            buffer: self.jitter.stats(),
        }
    }
    fn update_states(&mut self) {
        let state = if !self.io.available() {
            DeviceState::DeviceUnavailable
        } else if self.held {
            DeviceState::RemoteHeld
        } else {
            DeviceState::Ready
        };
        self.stats.rx.device_state = state;
        self.stats.tx.device_state = if state == DeviceState::Ready && self.muted {
            DeviceState::LocalMuted
        } else {
            state
        };
    }
    pub fn set_local_mute(&mut self, mute: bool) {
        if self.muted != mute {
            self.capture.reset();
            self.io.discard_capture();
            self.muted = mute;
            self.update_states();
        }
    }
    pub fn set_remote_hold(&mut self, hold: bool) {
        if self.held == hold {
            return;
        }
        self.io.discard_capture();
        self.held = hold;
        self.jitter.flush();
        self.plc = Plc::default();
        self.capture.reset();
        self.playout.reset();
        self.sender.clear();
        self.update_states();
    }
    pub fn select_route(&mut self, route: Route) -> Result<()> {
        self.io.select_route(&route)?;
        self.devices.select_route(route);
        self.capture.reset();
        self.playout.reset();
        self.update_states();
        Ok(())
    }
    pub fn headset_unplugged(&mut self) -> Result<Option<DeviceFallbackNotice>> {
        let notice = self.devices.headset_unplugged();
        self.select_route(self.devices.output().clone())?;
        Ok(notice)
    }
    pub fn queue_dtmf(&mut self, digit: char) -> Result<()> {
        if self.held {
            return Err(Error::DtmfDisabled);
        }
        self.sender.queue(digit)
    }

    fn capture_frame(&mut self) -> Result<Pcm> {
        let mut pcm = [0; SAMPLES];
        if self.stats.tx.device_state == DeviceState::Ready {
            // A short capture must never transmit samples left by playout.
            self.block.fill(0);
            self.io.capture(&mut self.block)?;
            if self.capture.process(&self.block, &mut pcm)? != SAMPLES {
                return Err(Error::InvalidFrame);
            }
        } else {
            self.capture.reset();
        }
        Ok(pcm)
    }
    /// Generate exactly one datagram per tick. The media clock advances even
    /// while telephone events repeat their original start timestamp.
    pub fn tick_tx(&mut self, now_ms: u64) -> Result<Datagram> {
        self.update_states();
        let event = self.sender.tick(self.timestamp);
        let (pt, stamp, marker) = match &event {
            Some(event) => {
                self.marker = true;
                (event.payload_type, event.timestamp, event.marker)
            }
            None => (
                self.negotiated.payload_type,
                self.timestamp,
                std::mem::take(&mut self.marker),
            ),
        };
        // Reserve only the headers. Encode straight into the datagram so no
        // intermediate encoded frame or heap allocation is needed.
        let packet = RtpPacket {
            marker,
            payload_type: pt,
            seq: self.seq,
            timestamp: stamp,
            ssrc: self.ssrc,
            csrc: &[],
            extension: None,
            padding: 0,
            payload: &[],
        };
        let mut datagram = Datagram {
            data: [0; SAMPLES + 16],
            len: 0,
        };
        datagram.len = self.framing.write(&packet, &mut datagram.data)?;
        let body = &mut datagram.data[datagram.len..];
        if let Some(event) = event {
            body[..4].copy_from_slice(&event.payload);
            datagram.len += 4;
        } else {
            let mut pcm = self.capture_frame()?;
            for (sample, byte) in pcm.iter_mut().zip(body) {
                *byte = self.law.encode(*sample);
                *sample = self.law.decode(*byte);
            }
            datagram.len += SAMPLES;
            self.tx_levels = Levels::measure(&pcm);
            self.stats
                .tx
                .packet(now_ms, 0, 0, Some(self.tx_levels.audible()));
        }
        self.seq = self.seq.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(SAMPLES as u32);
        Ok(datagram)
    }

    /// Returns one digit on the first valid end packet. This stream is scoped
    /// to one peer SSRC; never mix another source into its playout queue.
    pub fn on_rx_datagram(&mut self, datagram: &[u8], now_ms: u64) -> Result<Option<char>> {
        let p = RtpPacket::parse(self.framing.unwrap(datagram)?)?;
        if self.peer.is_some_and(|id| id != p.ssrc) {
            return Err(Error::WrongSource);
        }
        let audio = p.payload_type == self.negotiated.payload_type;
        let frame = if audio {
            Frame::Audio(p.payload.try_into().map_err(|_| Error::InvalidPayload)?)
        } else if Some(p.payload_type) == self.negotiated.dtmf_pt {
            TelephoneEvent::parse(p.payload)?;
            Frame::Event
        } else {
            return Err(Error::InvalidPayload);
        };
        self.peer = Some(p.ssrc);
        if !self.jitter.push(p.seq, p.timestamp, now_ms, frame) || audio {
            return Ok(None);
        }
        self.receiver.receive(p.timestamp, p.payload)
    }

    pub fn tick_rx(&mut self, now_ms: u64) -> Result<()> {
        self.update_states();
        let mut pcm = match self.jitter.pop() {
            Playout::Received(Frame::Audio(data)) => {
                let decoded = data.map(|x| self.law.decode(x));
                self.rx_levels = Levels::measure(&decoded);
                self.stats.rx.packet(
                    now_ms,
                    self.jitter.take_loss(),
                    self.jitter.jitter_ms(),
                    Some(self.rx_levels.audible()),
                );
                self.plc.remember(decoded);
                decoded
            }
            Playout::Missing => self.plc.conceal(),
            Playout::Received(Frame::Event) | Playout::Waiting => {
                self.plc = Plc::default();
                [0; SAMPLES]
            }
        };
        if self.stats.rx.device_state != DeviceState::Ready {
            pcm.fill(0);
            self.playout.reset();
            self.plc = Plc::default();
            if !self.io.available() {
                return Ok(());
            }
        }
        if self.playout.process(&pcm, &mut self.block)? != self.block.len() {
            return Err(Error::InvalidFrame);
        }
        self.io.playout(&self.block)
    }
}
