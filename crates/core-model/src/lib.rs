#![forbid(unsafe_code)]
//! Public IPC contracts. No raw provisioning or authentication data belongs here.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLabels {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom2: Option<String>,
}

macro_rules! states {
    ($($name:ident { $($value:ident),+ })+) => {$(
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name { $($value),+ }
    )+};
}

states! {
    CapabilityStatus { Verified, Pending, Unsupported, Failed }
    PresenceProfile { Available, Away, Dnd, Custom1, Custom2 }
    Platform { Windows, MacOs, Ios, Android }
    NetworkKind { Offline, Wifi, Cellular, Ethernet, Other }
    TunnelState { Disabled, Connecting, Connected, Failed, Disconnected }
    RegistrationState { Unregistered, Registering, Registered, Expired, Rejected, CertificateInvalid }
    MediaState { Unknown, Ready, Active, Unavailable }
    PushReachability { Pending, Reachable, ForegroundOnly, Unsupported, Failed }
    StatusIndicator { Offline, Available, Away, Dnd, Custom1, Custom2 }
    Readiness { Offline, Reconfigure, CheckCertificate, MediaUnavailable, Checking, ReadyToCall, InCall }
    CallDirection { Incoming, Outgoing }
    CallPhase { Dialing, Ringing, EarlyMedia, Answering, Connected, Recovering, Ending, Ended }
    HoldState { Active, Holding, Held, Resuming, RemoteHeld, BothHeld }
    TransferMode { Blind, Consultative }
    TransferState { Idle, Pending, Consulting, Completing, Completed, Cancelled, Failed }
    SyncStatus { Pending, Synced, NeedsReview, Unavailable }
    HistorySource { Local, Server }
}

// These types also occur nested in IPC records. Debug output must never
// turn a storage or synchronization failure into a disclosure of caller data.
macro_rules! redacted_debug {
    ($($name:ident),+) => {$(
        impl std::fmt::Debug for $name {
            fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
                f.write_str(concat!(stringify!($name),"([REDACTED])"))
            }
        }
    )+};
}
redacted_debug!(AccountId, CallId, AccountPreview, CallHistoryItem);

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AccountId(pub String);
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CallId(pub String);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountPreview {
    pub pbx_host: String,
    pub extension: String,
    pub account_name: Option<String>,
    pub requires_identity_confirmation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCapabilities {
    pub dial: CapabilityStatus,
    pub push: CapabilityStatus,
    pub history: CapabilityStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountState {
    pub account_id: AccountId,
    pub preview: AccountPreview,
    pub capabilities: AccountCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionHealth {
    pub network: NetworkKind,
    pub tunnel: TunnelState,
    pub registration: RegistrationState,
    pub media: MediaState,
    pub push: PushReachability,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryStatus {
    /// Offline is grey regardless of the user's saved profile.
    pub indicator: StatusIndicator,
    pub readiness: Readiness,
    pub foreground_only: bool,
}

pub fn derive_primary_status(
    platform: Platform,
    presence: PresenceProfile,
    health: &ConnectionHealth,
) -> PrimaryStatus {
    let online = health.network != NetworkKind::Offline
        && matches!(
            health.tunnel,
            TunnelState::Disabled | TunnelState::Connected
        )
        && health.registration == RegistrationState::Registered;
    let indicator = if !online {
        StatusIndicator::Offline
    } else {
        match presence {
            PresenceProfile::Available => StatusIndicator::Available,
            PresenceProfile::Away => StatusIndicator::Away,
            PresenceProfile::Dnd => StatusIndicator::Dnd,
            PresenceProfile::Custom1 => StatusIndicator::Custom1,
            PresenceProfile::Custom2 => StatusIndicator::Custom2,
        }
    };
    let readiness = match health.registration {
        RegistrationState::CertificateInvalid => Readiness::CheckCertificate,
        RegistrationState::Rejected => Readiness::Reconfigure,
        _ if !online => Readiness::Offline,
        _ => match health.media {
            MediaState::Unavailable => Readiness::MediaUnavailable,
            MediaState::Unknown => Readiness::Checking,
            MediaState::Ready => Readiness::ReadyToCall,
            MediaState::Active => Readiness::InCall,
        },
    };
    PrimaryStatus {
        indicator,
        readiness,
        foreground_only: online
            && matches!(platform, Platform::Android | Platform::Ios)
            && health.push != PushReachability::Reachable,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSummary {
    pub account_id: AccountId,
    pub call_id: CallId,
    pub direction: CallDirection,
    pub phase: CallPhase,
    pub hold: HoldState,
    pub muted: bool,
    pub transfer_mode: Option<TransferMode>,
    pub transfer_state: TransferState,
    pub consult_call_id: Option<CallId>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallResult {
    Answered,
    Missed,
    Declined,
    Busy,
    NoAnswer,
    Cancelled,
    Failed,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallHistoryItem {
    pub account_id: AccountId,
    pub server_id: Option<String>,
    pub call_id: Option<CallId>,
    pub direction: CallDirection,
    pub peer_name: Option<String>,
    pub peer_number: String,
    pub anonymous: bool,
    #[serde(default)]
    pub result: CallResult,
    /// UTC Unix timestamps in seconds.
    pub started_at_utc: i64,
    pub answered_at_utc: Option<i64>,
    pub ended_at_utc: Option<i64>,
    pub duration_sec: u64,
    pub source: HistorySource,
    pub sync_status: SyncStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSummary {
    pub account_id: AccountId,
    pub preview: AccountPreview,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactGroup {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionPresence {
    pub registered: Option<bool>,
    pub busy: bool,
    pub ringing: bool,
    pub dnd: bool,
    pub profile: String,
    pub name: String,
    pub status: String,
}

/// Directory entry from the PBX team/contacts view. External contacts are
/// discovered from PBX call history rather than the internal extension list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactEntry {
    pub id: String,
    pub external: bool,
    pub display_name: String,
    pub extension: Option<String>,
    pub number: Option<String>,
    #[serde(default)]
    pub group_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence: Option<ExtensionPresence>,
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoicemailItem {
    pub id: String,
    pub from_name: Option<String>,
    pub from_number: String,
    pub received_at_utc: i64,
    pub duration_sec: u64,
    pub unread: bool,
    pub transcript: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingItem {
    pub id: String,
    pub peer_name: Option<String>,
    pub peer_number: String,
    pub direction: CallDirection,
    pub started_at_utc: i64,
    pub duration_sec: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_transcription: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QualityReport {
    /// Matches either a history row server_id or call_id.
    pub call_key: String,
    pub grade: Option<String>,
    pub mos: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub packet_loss_pct: Option<f64>,
    pub latency_ms: Option<f64>,
    pub codec: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineError {
    pub code: String,
    pub retryable: bool,
    pub user_action: String,
    pub diag_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope<T> {
    pub revision: u64,
    pub request_id: Option<String>,
    pub payload: T,
}

#[cfg(test)]
mod tests;
