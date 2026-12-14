use crate::{Error, Result};
use core_account::SecretString;
use core_model::{Platform, PushReachability};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize)]
pub enum ApnsEnvironment {
    Sandbox,
    Production,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize)]
pub enum Vendor {
    Xiaomi,
    Oppo,
    Vivo,
    Other(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize)]
pub enum PushChannel {
    IosPushKit { env: ApnsEnvironment },
    AndroidFcmGms,
    AndroidHuaweiHmsCn,
    AndroidChinaNonGmsOther { vendor: Vendor },
}
impl PushChannel {
    pub fn platform(self) -> Platform {
        match self {
            Self::IosPushKit { .. } => Platform::Ios,
            _ => Platform::Android,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Verdict {
    Passed,
    EnvironmentBlocked,
    InsufficientEvidence,
    ConfirmedUnsupported,
}

impl Verdict {
    pub fn reachability(self) -> PushReachability {
        match self {
            Self::Passed => PushReachability::Reachable,
            Self::ConfirmedUnsupported => PushReachability::ForegroundOnly,
            Self::EnvironmentBlocked | Self::InsufficientEvidence => PushReachability::Pending,
        }
    }
}

/// Keep in app-private, non-backed-up storage. Never restore from Keychain alone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct InstallationId(pub [u8; 16]);
impl InstallationId {
    pub fn fresh() -> Result<Self> {
        Ok(Self(random_bytes()?))
    }
}
pub(crate) fn random_bytes() -> Result<[u8; 16]> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Entropy)?;
    Ok(bytes)
}

/// Native-only handle to one authenticated account/installation/token registration.
/// Resolve from verified delivery metadata, never stamp a delayed event with the
/// latest handle. A new generation is allocated even on same-account re-login.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BindingId {
    pub installation_id: InstallationId,
    pub channel: PushChannel,
    pub generation: [u8; 16],
}

pub struct DeviceBinding {
    pub account: core_model::AccountId,
    pub id: BindingId,
    pub(crate) token: SecretString,
}
impl std::fmt::Debug for DeviceBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceBinding")
            .field("channel", &self.id.channel)
            .finish_non_exhaustive()
    }
}
impl DeviceBinding {
    /// Only for the secure store and authorized native registration adapter.
    pub fn token(&self) -> &SecretString {
        &self.token
    }
}
impl std::fmt::Debug for BindingId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BindingId")
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}
