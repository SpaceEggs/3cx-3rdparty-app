#![forbid(unsafe_code)]
mod sdp;
use core_model::Platform;
pub use sdp::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Earpiece,
    Speaker,
    Bluetooth,
    DesktopDevice(String),
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aec {
    Off,
    System,
    Software,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DeviceFallbackNotice;

/// Owned once by the call engine. One duplex route and one exclusive AEC choice.
pub struct AudioDeviceManager {
    platform: Platform,
    route: Route,
    aec: Aec,
}

impl AudioDeviceManager {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            route: Self::fallback(platform),
            aec: Aec::Off,
        }
    }
    fn fallback(platform: Platform) -> Route {
        match platform {
            Platform::Android | Platform::Ios => Route::Earpiece,
            Platform::MacOs | Platform::Windows => Route::Default,
        }
    }
    pub fn input(&self) -> &Route {
        &self.route
    }
    pub fn output(&self) -> &Route {
        &self.route
    }
    pub fn select_route(&mut self, route: Route) {
        self.route = route
    }
    pub fn aec(&self) -> Aec {
        self.aec
    }
    pub fn set_aec(&mut self, aec: Aec) {
        self.aec = aec
    }
    pub fn headset_unplugged(&mut self) -> Option<DeviceFallbackNotice> {
        self.route = Self::fallback(self.platform);
        (self.route == Route::Default).then_some(DeviceFallbackNotice)
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    #[default]
    Ready,
    LocalMuted,
    RemoteHeld,
    DeviceUnavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AudioStatus {
    NoPackets,
    LocalMuted,
    RemoteHeld,
    DeviceUnavailable,
    Silence,
    Audible,
    Unverified,
}

#[derive(Default, Debug)]
pub struct DirectionStats {
    pub packets: u64,
    pub lost: u64,
    pub jitter_ms: u32,
    pub last_packet_at_ms: Option<u64>,
    pub device_state: DeviceState,
    audible: Option<bool>,
}
impl DirectionStats {
    /// Audibility comes from decoded samples, never inferred from packet counts.
    pub fn packet(&mut self, now_ms: u64, lost_delta: u64, jitter_ms: u32, audible: Option<bool>) {
        self.packets = self.packets.saturating_add(1);
        self.lost = self.lost.saturating_add(lost_delta);
        self.last_packet_at_ms = Some(now_ms);
        self.jitter_ms = jitter_ms;
        self.audible = audible;
    }
    pub fn status(&self, now_ms: u64, timeout_ms: u64) -> AudioStatus {
        match self.device_state {
            DeviceState::LocalMuted => AudioStatus::LocalMuted,
            DeviceState::RemoteHeld => AudioStatus::RemoteHeld,
            DeviceState::DeviceUnavailable => AudioStatus::DeviceUnavailable,
            DeviceState::Ready
                if self
                    .last_packet_at_ms
                    .is_none_or(|t| now_ms.saturating_sub(t) >= timeout_ms) =>
            {
                AudioStatus::NoPackets
            }
            DeviceState::Ready => match self.audible {
                Some(true) => AudioStatus::Audible,
                Some(false) => AudioStatus::Silence,
                None => AudioStatus::Unverified,
            },
        }
    }
}
#[derive(Default, Debug)]
pub struct MediaStatsTracker {
    pub tx: DirectionStats,
    pub rx: DirectionStats,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TelephoneEvent {
    pub payload_type: u8,
    pub code: u8,
}

/// One sequencer per call. Retries of a tap must reuse its monotonic ID.
pub struct DtmfSender {
    pt: Option<u8>,
    last: Option<u64>,
}
impl DtmfSender {
    pub fn new(session: &Negotiated) -> Self {
        Self {
            pt: session.dtmf_pt,
            last: None,
        }
    }
    pub fn tap(&mut self, sequence: u64, digit: char) -> Option<TelephoneEvent> {
        if self.last.is_some_and(|last| last >= sequence) {
            return None;
        }
        let code = match digit {
            '0'..='9' => digit as u8 - b'0',
            '*' => 10,
            '#' => 11,
            _ => return None,
        };
        let payload_type = self.pt?;
        self.last = Some(sequence);
        Some(TelephoneEvent { payload_type, code })
    }
}
#[cfg(test)]
mod tests;
