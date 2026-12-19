use core_account::{ImportPreview, PreviewId};
use core_model::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportOptions {
    #[serde(default)]
    pub confirm_extension_identity: bool,
    pub replace: Option<AccountId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub add_account: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum HistoryFilter {
    All,
    Missed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AudioRoute {
    Default,
    Earpiece,
    Speaker,
    Bluetooth,
    DesktopDevice(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum UiCommand {
    PreviewImport {
        request_id: String,
        source_handle: String,
    },
    CancelPreview {
        request_id: String,
        preview_id: PreviewId,
    },
    CommitImport {
        request_id: String,
        preview_id: PreviewId,
        options: ImportOptions,
    },
    RemoveAccount {
        request_id: String,
        account_id: AccountId,
    },
    SwitchAccount {
        request_id: String,
        account_id: AccountId,
    },
    MarkVoicemailRead {
        request_id: String,
        voicemail_id: String,
    },
    GetRecordingTranscript {
        request_id: String,
        recording_id: String,
    },
    SetPresence {
        request_id: String,
        profile: PresenceProfile,
    },
    Dial {
        request_id: String,
        account_id: AccountId,
        target: String,
    },
    Answer {
        request_id: String,
        call_id: CallId,
    },
    Decline {
        request_id: String,
        call_id: CallId,
    },
    End {
        request_id: String,
        call_id: CallId,
    },
    Mute {
        request_id: String,
        call_id: CallId,
        muted: bool,
    },
    Hold {
        request_id: String,
        call_id: CallId,
        held: bool,
    },
    SendDtmf {
        request_id: String,
        call_id: CallId,
        digit: char,
    },
    SelectRoute {
        request_id: String,
        call_id: CallId,
        route: AudioRoute,
    },
    TransferBlind {
        request_id: String,
        call_id: CallId,
        target: String,
    },
    StartConsult {
        request_id: String,
        call_id: CallId,
        target: String,
    },
    CompleteTransfer {
        request_id: String,
        orig_call_id: CallId,
        consult_call_id: CallId,
    },
    CancelConsult {
        request_id: String,
        orig_call_id: CallId,
        consult_call_id: CallId,
    },

    ListHistory {
        cursor: Option<String>,
        filter: HistoryFilter,
        query: Option<String>,
    },
    GetSnapshot {},
    PreviewDiagnostics {},
    ExportDiagnostics {},
}
impl UiCommand {
    pub(crate) fn request_id(&self) -> Option<&str> {
        match self {
            Self::PreviewImport { request_id, .. }
            | Self::CancelPreview { request_id, .. }
            | Self::CommitImport { request_id, .. }
            | Self::RemoveAccount { request_id, .. }
            | Self::SwitchAccount { request_id, .. }
            | Self::MarkVoicemailRead { request_id, .. }
            | Self::GetRecordingTranscript { request_id, .. }
            | Self::SetPresence { request_id, .. }
            | Self::Dial { request_id, .. }
            | Self::Answer { request_id, .. }
            | Self::Decline { request_id, .. }
            | Self::End { request_id, .. }
            | Self::Mute { request_id, .. }
            | Self::Hold { request_id, .. }
            | Self::SendDtmf { request_id, .. }
            | Self::SelectRoute { request_id, .. }
            | Self::TransferBlind { request_id, .. }
            | Self::StartConsult { request_id, .. }
            | Self::CompleteTransfer { request_id, .. }
            | Self::CancelConsult { request_id, .. } => Some(request_id),
            Self::ListHistory { .. }
            | Self::GetSnapshot {}
            | Self::PreviewDiagnostics {}
            | Self::ExportDiagnostics {} => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveCall {
    pub summary: CallSummary,
    pub peer_name: Option<String>,
    pub peer_number: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub revision: u64,
    pub account: Option<AccountState>,
    pub profile: PresenceProfile,
    #[serde(default)]
    pub profile_labels: ProfileLabels,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub peer_avatars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub peer_names: BTreeMap<String, String>,
    pub health: ConnectionHealth,
    pub status: PrimaryStatus,
    pub calls: Vec<LiveCall>,
    pub route: AudioRoute,
    pub missed_count: usize,
    pub preview: Option<ImportPreview>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<AccountSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<ContactEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contact_groups: Vec<ContactGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voicemails: Vec<VoicemailItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recordings: Vec<RecordingItem>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recordings_permitted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recordings_hint: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quality_reports: BTreeMap<String, QualityReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticScopePreview {
    pub included: Vec<String>,
    pub excluded: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UiResponse {
    Ok {},
    AccountPreview {
        import: ImportPreview,
    },
    AccountState {
        account: AccountState,
    },
    HistoryPage {
        items: Vec<CallHistoryItem>,
        next: Option<String>,
    },
    Snapshot {
        snapshot: Box<UiSnapshot>,
    },
    DiagnosticScopePreview {
        scope: DiagnosticScopePreview,
    },
    Diagnostics {
        json: String,
    },
    Error {
        error: EngineError,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum EngineEvent {
    AccountChanged {
        account: Option<AccountState>,
    },
    AccountsChanged {
        accounts: Vec<AccountSummary>,
    },
    ContactsChanged {
        contacts: Vec<ContactEntry>,
        groups: Vec<ContactGroup>,
    },
    VoicemailsChanged {
        items: Vec<VoicemailItem>,
    },
    RecordingsChanged {
        items: Vec<RecordingItem>,
        permitted: bool,
    },
    QualityReportsChanged {
        reports: BTreeMap<String, QualityReport>,
    },
    PreviewChanged {
        preview: Option<ImportPreview>,
    },
    ReachabilityChanged {
        #[serde(default)]
        profile_labels: ProfileLabels,
        health: ConnectionHealth,
        profile: PresenceProfile,
        status: PrimaryStatus,
    },
    CallChanged {
        call: LiveCall,
    },
    CallEnded {
        call_id: CallId,
    },
    MediaChanged {
        call_id: Option<CallId>,
        route: AudioRoute,
        fallback_notice: bool,
    },
    TransferChanged {
        orig_call_id: CallId,
        consult_call_id: Option<CallId>,
        state: TransferState,
    },
    HistoryChanged {
        missed_count: usize,
    },
    AvatarsChanged {
        #[serde(default)]
        avatar: Option<String>,
        #[serde(default)]
        peer_avatars: BTreeMap<String, String>,
        #[serde(default)]
        peer_names: BTreeMap<String, String>,
    },
    ActionFailed {
        error: EngineError,
    },
}
pub type UiEvent = EventEnvelope<EngineEvent>;
