// Canonical serde JSON. IDs are opaque and scoped to this engine.
export type AccountId = string;
export type CallId = string;
export type PreviewId = string;
export type PresenceProfile = "Available" | "Away" | "Dnd" | "Custom1" | "Custom2";
export interface ProfileLabels {
  custom1?: string;
  custom2?: string;
}
export type CapabilityStatus = "Verified" | "Pending" | "Unsupported" | "Failed";
export type AudioRoute = "Default" | "Earpiece" | "Speaker" | "Bluetooth" | { DesktopDevice: string };
export type CallDirection = "Incoming" | "Outgoing";
export type TransferState = "Idle" | "Pending" | "Consulting" | "Completing" | "Completed" | "Cancelled" | "Failed";
export type Digit = "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "*" | "#" | "A" | "B" | "C" | "D";

export interface AccountPreview {
  pbx_host: string;
  extension: string;
  account_name: string | null;
  requires_identity_confirmation: boolean;
}
export interface ImportPreview {
  preview_id: PreviewId;
  preview: AccountPreview;
}
export interface ImportOptions {
  confirm_extension_identity: boolean;
  replace: AccountId | null;
  add_account?: boolean;
}
export interface AccountState {
  account_id: AccountId;
  preview: AccountPreview;
  capabilities: Record<"dial" | "push" | "history", CapabilityStatus>;
}
export interface ConnectionHealth {
  network: "Offline" | "Wifi" | "Cellular" | "Ethernet" | "Other";
  tunnel: "Disabled" | "Connecting" | "Connected" | "Failed" | "Disconnected";
  registration: "Unregistered" | "Registering" | "Registered" | "Expired" | "Rejected" | "CertificateInvalid";
  media: "Unknown" | "Ready" | "Active" | "Unavailable";
  push: "Pending" | "Reachable" | "ForegroundOnly" | "Unsupported" | "Failed";
  generation: number;
}
export interface PrimaryStatus {
  indicator: PresenceProfile | "Offline";
  readiness: "Offline" | "Reconfigure" | "CheckCertificate" | "MediaUnavailable" | "Checking" | "ReadyToCall" | "InCall";
  foreground_only: boolean;
}
export interface CallSummary {
  account_id: AccountId;
  call_id: CallId;
  direction: CallDirection;
  phase: "Dialing" | "Ringing" | "EarlyMedia" | "Answering" | "Connected" | "Recovering" | "Ending" | "Ended";
  hold: "Active" | "Holding" | "Held" | "Resuming" | "RemoteHeld" | "BothHeld";
  muted: boolean;
  transfer_mode: "Blind" | "Consultative" | null;
  transfer_state: TransferState;
  consult_call_id: CallId | null;
}
export interface LiveCall {
  summary: CallSummary;
  peer_name: string | null;
  peer_number: string | null;
  duration_ms: number;
}
export interface CallHistoryItem {
  account_id: AccountId;
  server_id: string | null;
  call_id: CallId | null;
  direction: CallDirection;
  peer_name: string | null;
  peer_number: string;
  anonymous: boolean;
  result: "Answered" | "Missed" | "Declined" | "Busy" | "NoAnswer" | "Cancelled" | "Failed" | "Unknown";
  started_at_utc: number;
  answered_at_utc: number | null;
  ended_at_utc: number | null;
  duration_sec: number;
  source: "Local" | "Server";
  sync_status: "Pending" | "Synced" | "NeedsReview" | "Unavailable";
}
export interface AccountSummary {
  account_id: AccountId;
  preview: AccountPreview;
  active: boolean;
}
export interface ContactGroup {
  id: string;
  name: string;
}
export interface ContactEntry {
  id: string;
  external: boolean;
  display_name: string;
  extension?: string | null;
  number?: string | null;
  group_ids?: string[];
  presence?: {
    registered: boolean | null;
    busy: boolean;
    ringing: boolean;
    dnd: boolean;
    profile: string;
    name: string;
    status: string;
  } | null;
  avatar?: string | null;
}
export interface VoicemailItem {
  id: string;
  from_name?: string | null;
  from_number: string;
  received_at_utc: number;
  duration_sec: number;
  unread: boolean;
  transcript?: string | null;
}
export interface RecordingItem {
  id: string;
  peer_name?: string | null;
  peer_number: string;
  direction: CallDirection;
  started_at_utc: number;
  duration_sec: number;
  summary?: string | null;
  has_transcription?: boolean;
  transcript?: string | null;
}
export interface QualityReport {
  call_key: string;
  grade?: string | null;
  mos?: number | null;
  jitter_ms?: number | null;
  packet_loss_pct?: number | null;
  latency_ms?: number | null;
  codec?: string | null;
}
export interface EngineError {
  code: string;
  retryable: boolean;
  user_action: string;
  diag_id: string;
}
export interface UiSnapshot {
  revision: number;
  account: AccountState | null;
  profile: PresenceProfile;
  profile_labels?: ProfileLabels;
  avatar?: string | null;
  peer_avatars?: Record<string, string>;
  peer_names?: Record<string, string>;
  health: ConnectionHealth;
  status: PrimaryStatus;
  calls: LiveCall[];
  route: AudioRoute;
  missed_count: number;
  preview: ImportPreview | null;
  accounts?: AccountSummary[];
  contacts?: ContactEntry[];
  contact_groups?: ContactGroup[];
  voicemails?: VoicemailItem[];
  recordings?: RecordingItem[];
  recordings_permitted?: boolean;
  recordings_hint?: boolean;
  quality_reports?: Record<string, QualityReport>;
}
export interface DiagnosticScopePreview {
  included: string[];
  excluded: string[];
}

type Write = { request_id: string } & (
  | { type: "previewImport"; source_handle: string }
  | { type: "cancelPreview"; preview_id: PreviewId }
  | { type: "commitImport"; preview_id: PreviewId; options: ImportOptions }
  | { type: "removeAccount"; account_id: AccountId }
  | { type: "switchAccount"; account_id: AccountId }
  | { type: "markVoicemailRead"; voicemail_id: string }
  | { type: "getRecordingTranscript"; recording_id: string }
  | { type: "setPresence"; profile: PresenceProfile }
  | { type: "dial"; account_id: AccountId; target: string }
  | { type: "answer"; call_id: CallId }
  | { type: "decline"; call_id: CallId }
  | { type: "end"; call_id: CallId }
  | { type: "mute"; call_id: CallId; muted: boolean }
  | { type: "hold"; call_id: CallId; held: boolean }
  | { type: "sendDtmf"; call_id: CallId; digit: Digit }
  | { type: "selectRoute"; call_id: CallId; route: AudioRoute }
  | { type: "transferBlind"; call_id: CallId; target: string }
  | { type: "startConsult"; call_id: CallId; target: string }
  | { type: "completeTransfer"; orig_call_id: CallId; consult_call_id: CallId }
  | { type: "cancelConsult"; orig_call_id: CallId; consult_call_id: CallId }
);
export type UiCommand =
  | Write
  | { type: "listHistory"; cursor: string | null; filter: "All" | "Missed"; query: string | null }
  | { type: "getSnapshot" }
  | { type: "previewDiagnostics" }
  | { type: "exportDiagnostics" };

export type UiResponse =
  | { type: "ok" }
  | { type: "accountPreview"; import: ImportPreview }
  | { type: "accountState"; account: AccountState }
  | { type: "historyPage"; items: CallHistoryItem[]; next: string | null }
  | { type: "snapshot"; snapshot: UiSnapshot }
  | { type: "diagnosticScopePreview"; scope: DiagnosticScopePreview }
  | { type: "diagnostics"; json: string }
  | { type: "error"; error: EngineError };

export type EngineEvent =
  | { type: "accountChanged"; account: AccountState | null }
  | { type: "accountsChanged"; accounts: AccountSummary[] }
  | { type: "contactsChanged"; contacts: ContactEntry[]; groups: ContactGroup[] }
  | { type: "voicemailsChanged"; items: VoicemailItem[] }
  | { type: "recordingsChanged"; items: RecordingItem[]; permitted: boolean }
  | { type: "qualityReportsChanged"; reports: Record<string, QualityReport> }
  | { type: "previewChanged"; preview: ImportPreview | null }
  | { type: "reachabilityChanged"; health: ConnectionHealth; profile: PresenceProfile; profile_labels?: ProfileLabels; status: PrimaryStatus }
  | { type: "callChanged"; call: LiveCall }
  | { type: "callEnded"; call_id: CallId }
  | { type: "mediaChanged"; call_id: CallId | null; route: AudioRoute; fallback_notice: boolean }
  | { type: "transferChanged"; orig_call_id: CallId; consult_call_id: CallId | null; state: TransferState }
  | { type: "historyChanged"; missed_count: number }
  | { type: "avatarsChanged"; avatar?: string | null; peer_avatars?: Record<string, string>; peer_names?: Record<string, string> }
  | { type: "actionFailed"; error: EngineError };

export interface EventEnvelope<T> {
  revision: number;
  request_id: string | null;
  payload: T;
}
export type UiEvent = EventEnvelope<EngineEvent>;
