//! Single-owner scheduler. Times are durations since a common monotonic origin.
//! Close the previous socket before acting on a new generation.
use crate::sbc;
use core_model::{
    ConnectionHealth, MediaState, NetworkKind, PushReachability, RegistrationState, TunnelState,
};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Transient,
    SbcPrelude,
    CertificateInvalid,
    Rejected,
}
impl From<sbc::Error> for Failure {
    fn from(error: sbc::Error) -> Self {
        match error {
            sbc::Error::InvalidPrelude => Self::SbcPrelude,
            sbc::Error::CertificateInvalid => Self::CertificateInvalid,
            _ => Self::Transient,
        }
    }
}

pub struct ConnectionCoordinator {
    health: ConnectionHealth,
    failures: usize,
    jitter: fn(u64) -> Duration,
    retry_at: Duration,
    mandatory_until: Duration,
    registration: Option<(Duration, Duration)>,
    stopped: bool,
}

fn random_jitter(_: u64) -> Duration {
    let mut bytes = [0; 2];
    if getrandom::fill(&mut bytes).is_err() {
        return Duration::ZERO;
    }
    Duration::from_millis(u64::from(u16::from_le_bytes(bytes) % 1000))
}

impl ConnectionCoordinator {
    pub fn new(network: NetworkKind) -> Self {
        Self::with_jitter(network, random_jitter)
    }
    pub fn with_jitter(network: NetworkKind, jitter: fn(u64) -> Duration) -> Self {
        Self {
            health: ConnectionHealth {
                network,
                tunnel: TunnelState::Disconnected,
                registration: RegistrationState::Unregistered,
                media: MediaState::Unknown,
                push: PushReachability::Pending,
                generation: 0,
            },
            failures: 0,
            jitter,
            retry_at: Duration::ZERO,
            mandatory_until: Duration::ZERO,
            registration: None,
            stopped: false,
        }
    }
    pub fn health(&self) -> &ConnectionHealth {
        &self.health
    }
    fn active(&self) -> bool {
        matches!(
            self.health.tunnel,
            TunnelState::Connecting | TunnelState::Connected
        )
    }
    fn current(&self, generation: u64) -> bool {
        self.active() && generation == self.health.generation
    }
    fn clear(&mut self) {
        self.health.tunnel = TunnelState::Disconnected;
        self.health.media = MediaState::Unknown;
        self.registration = None;
        if !self.stopped {
            self.health.registration = RegistrationState::Unregistered;
        }
    }
    pub fn next_retry(&self) -> Option<Duration> {
        (!self.stopped && !self.active() && self.health.network != NetworkKind::Offline)
            .then_some(self.retry_at.max(self.mandatory_until))
    }
    pub fn poll(&mut self, now: Duration) -> Option<u64> {
        if self.registration.is_some_and(|(_, expiry)| now >= expiry) {
            self.registration = None;
            self.health.registration = RegistrationState::Expired;
        }
        if now < self.next_retry()? {
            return None;
        }
        self.manual_retry(now)
    }
    pub fn manual_retry(&mut self, now: Duration) -> Option<u64> {
        self.next_retry()?;
        if now < self.mandatory_until {
            return None;
        }
        self.health.generation = self.health.generation.checked_add(1)?;
        self.health.tunnel = TunnelState::Connecting;
        Some(self.health.generation)
    }
    /// Also call on resume or a route change within the same network kind.
    /// Discard ordinary timers on restoration, retaining protocol deadlines.
    pub fn network_changed(&mut self, network: NetworkKind, now: Duration) -> Option<u64> {
        self.clear();
        self.health.network = network;
        self.retry_at = now;
        self.poll(now)
    }
    pub fn connected(&mut self, generation: u64) -> bool {
        if !self.current(generation) || self.health.tunnel != TunnelState::Connecting {
            return false;
        }
        self.health.tunnel = TunnelState::Connected;
        self.health.registration = RegistrationState::Registering;
        true
    }
    pub fn udp_available(&mut self, generation: u64, available: bool) -> bool {
        if !self.current(generation) || self.health.tunnel != TunnelState::Connected {
            return false;
        }
        self.health.media = if available {
            MediaState::Ready
        } else {
            MediaState::Unavailable
        };
        true
    }
    /// Pass the negotiated lifetime for this device's Contact only.
    pub fn registered(&mut self, generation: u64, now: Duration, lifetime: Duration) -> bool {
        if !self.current(generation)
            || self.health.tunnel != TunnelState::Connected
            || lifetime.is_zero()
        {
            return false;
        }
        self.health.registration = RegistrationState::Registered;
        self.failures = 0;
        self.registration = Some((
            now.saturating_add(lifetime - lifetime / 5),
            now.saturating_add(lifetime),
        ));
        true
    }
    /// Emit at most one renewal per confirmed Contact lifetime.
    pub fn take_renewal(&mut self, now: Duration) -> Option<u64> {
        let (due, expiry) = self.registration.as_mut()?;
        if now < *due || now >= *expiry {
            return None;
        }
        *due = *expiry;
        Some(self.health.generation)
    }
    pub fn failed(
        &mut self,
        generation: u64,
        reason: Failure,
        now: Duration,
        retry_after: Duration,
    ) -> bool {
        if !self.current(generation) {
            return false;
        }
        self.clear();
        self.health.tunnel = TunnelState::Failed;
        if matches!(reason, Failure::CertificateInvalid | Failure::Rejected) {
            self.stopped = true;
            self.health.registration = if reason == Failure::CertificateInvalid {
                RegistrationState::CertificateInvalid
            } else {
                RegistrationState::Rejected
            };
            return true;
        }
        const CAP: Duration = Duration::from_secs(60);
        let base = Duration::from_secs([5, 10, 20, 40, 60][self.failures]);
        self.failures = (self.failures + 1).min(4);
        let wait = base.saturating_add((self.jitter)(generation)).min(CAP);
        self.retry_at = now.saturating_add(wait);
        let minimum = if reason == Failure::SbcPrelude {
            CAP
        } else {
            Duration::ZERO
        };
        self.mandatory_until = now.saturating_add(minimum.max(retry_after));
        true
    }
    /// The caller handles local Contact deregistration and socket teardown.
    pub fn logout(&mut self) {
        self.clear();
        self.health.registration = RegistrationState::Unregistered;
        self.stopped = true;
    }
}
