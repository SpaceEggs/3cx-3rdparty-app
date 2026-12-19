#![forbid(unsafe_code)]
//! Initialize once from the native host. Bind only dispatch_ui_json and events_since
//! to NSH. Drain native effects under the same lock, execute them after unlocking.
mod calls;
mod contracts;
mod diagnostics;
mod host;
pub use contracts::*;
use core_account::{
    AccountStore, CommitOptions, CredentialWriter, ImportError, ImportPreview, PreviewId,
    SecretString, StagedImport,
};
use core_call::{CallManager, Command, Effect, Input};
use core_diag::DiagnosticReport;
use core_history::{Filter, HistoryStore, PageCursor};
use core_media::{AudioDeviceManager, Route};
use core_model::*;
use diagnostics::Diagnostics;
pub use host::HostCommand;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    hash::{BuildHasher, RandomState},
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const CAPACITY: usize = 128;
type Outcome<T> = Result<T, EngineError>;
fn error(code: &str, retryable: bool, action: &str) -> EngineError {
    // RandomState provides independent per-instance keys even if OS entropy fails.
    let nonce = getrandom::u64().unwrap_or_else(|_| RandomState::new().hash_one(Instant::now()));
    EngineError {
        code: code.into(),
        retryable,
        user_action: action.into(),
        diag_id: format!("{nonce:016x}"),
    }
}
fn invalid() -> EngineError {
    error("invalid_request", false, "Check the command and its fields")
}
fn unavailable() -> EngineError {
    error("unavailable", true, "Try again")
}
fn opaque() -> Outcome<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}
fn import_error(e: ImportError) -> EngineError {
    use ImportError::*;
    match e {
        InvalidPreview | ExpiredQr => error("invalid_preview", false, "Restart import"),
        ConfirmationRequired | IdentityMismatch => error(
            "identity",
            false,
            "Check the extension identity and import again",
        ),
        ReplaceRequired => error("replace_required", false, "Confirm the account to replace"),
        VerificationFailed => error(
            "verification_failed",
            true,
            "Check connectivity and registration",
        ),
        AccountNotFound => error("account_not_found", false, "Refresh the account"),
        CredentialStorage => error(
            "credential_storage",
            true,
            "Check system credential storage",
        ),
        RandomUnavailable => unavailable(),
        _ => error("invalid_config", false, "Select a valid configuration"),
    }
}
fn utc() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn offline() -> ConnectionHealth {
    ConnectionHealth {
        network: NetworkKind::Offline,
        tunnel: TunnelState::Disabled,
        registration: RegistrationState::Unregistered,
        media: MediaState::Unknown,
        push: PushReachability::Pending,
        generation: 0,
    }
}
fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

struct Source {
    handle: String,
    expires: Instant,
    import: StagedImport,
}
struct Pending {
    view: ImportPreview,
    verified: bool,
}
struct Receipt {
    fingerprint: u64,
    response: Option<Box<UiResponse>>,
}
pub struct SoftphoneEngine {
    platform: Platform,
    start: Instant,
    paused: Option<Instant>,
    accounts: AccountStore,
    source: Option<Source>,
    pending: Option<Pending>,
    token: Option<SecretString>,
    invalidated: bool,
    health: ConnectionHealth,
    profile: PresenceProfile,
    profile_labels: ProfileLabels,
    avatar: Option<String>,
    peer_avatars: std::collections::BTreeMap<String, String>,
    peer_names: std::collections::BTreeMap<String, String>,
    calls: CallManager,
    live: HashMap<CallId, CallHistoryItem>,
    transfers: HashMap<CallId, (TransferState, Option<CallId>)>,
    effects: Vec<Effect>,
    audio: AudioDeviceManager,
    history: HistoryStore,
    contacts: Vec<ContactEntry>,
    external_contacts: Vec<ContactEntry>,
    contact_groups: Vec<ContactGroup>,
    voicemails: Vec<VoicemailItem>,
    recordings: Vec<RecordingItem>,
    recordings_permitted: bool,
    recordings_hint: bool,
    quality_reports: BTreeMap<String, QualityReport>,
    cursors: VecDeque<(String, PageCursor)>,
    diagnostics: Diagnostics,
    revision: u64,
    events: VecDeque<UiEvent>,
    event_wake: Option<std::sync::mpsc::SyncSender<()>>,
    receipts: HashMap<String, Receipt>,
    hasher: RandomState,
}

impl SoftphoneEngine {
    pub fn shared(platform: Platform) -> &'static Mutex<Self> {
        static INSTANCE: OnceLock<Mutex<SoftphoneEngine>> = OnceLock::new();
        INSTANCE.get_or_init(|| Mutex::new(Self::new(platform)))
    }
    fn new(platform: Platform) -> Self {
        Self {
            platform,
            start: Instant::now(),
            paused: None,
            accounts: AccountStore::new(),
            source: None,
            pending: None,
            token: None,
            invalidated: false,
            health: offline(),
            profile: PresenceProfile::Available,
            profile_labels: ProfileLabels::default(),
            avatar: None,
            peer_avatars: std::collections::BTreeMap::new(),
            peer_names: std::collections::BTreeMap::new(),
            calls: CallManager::default(),
            live: HashMap::new(),
            transfers: HashMap::new(),
            effects: vec![],
            audio: AudioDeviceManager::new(platform),
            history: HistoryStore::default(),
            contacts: Vec::new(),
            external_contacts: Vec::new(),
            contact_groups: Vec::new(),
            voicemails: Vec::new(),
            recordings: Vec::new(),
            recordings_permitted: false,
            recordings_hint: false,
            quality_reports: BTreeMap::new(),
            cursors: VecDeque::new(),
            diagnostics: Diagnostics::default(),
            revision: 0,
            events: VecDeque::new(),
            event_wake: None,
            receipts: HashMap::new(),
            hasher: RandomState::new(),
        }
    }
    fn active(&self) -> Outcome<&AccountId> {
        self.accounts
            .active_account()
            .map(|a| &a.account_id)
            .ok_or_else(|| import_error(ImportError::AccountNotFound))
    }
    fn check(&self, id: &AccountId) -> Outcome<()> {
        if self.active()? != id {
            return Err(import_error(ImportError::AccountNotFound));
        }
        Ok(())
    }
    fn status(&self) -> PrimaryStatus {
        derive_primary_status(self.platform, self.profile, &self.health)
    }
    fn reachability(&mut self, req: Option<&str>) {
        let status = self.status();
        if let Ok(id) = self.active().cloned() {
            let ready = matches!(status.readiness, Readiness::ReadyToCall | Readiness::InCall);
            self.calls.set_preflight(id, ready, ready);
        }
        self.emit(
            req,
            EngineEvent::ReachabilityChanged {
                health: self.health.clone(),
                profile: self.profile,
                profile_labels: self.profile_labels.clone(),
                status,
            },
        )
    }
    /// One desktop owner. Coalesce wakeups; the revision log holds the actual data.
    pub fn subscribe_events(&mut self) -> std::sync::mpsc::Receiver<()> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.event_wake = Some(tx);
        rx
    }
    fn emit(&mut self, request: Option<&str>, payload: EngineEvent) {
        self.revision += 1;
        if self.events.len() == CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(UiEvent {
            revision: self.revision,
            request_id: request.map(str::to_owned),
            payload,
        });
        if let Some(tx) = &self.event_wake {
            let _ = tx.try_send(());
        }
    }
    /// A missing revision (including an account boundary) requires getSnapshot.
    pub fn events_since(&self, revision: u64) -> Outcome<Vec<UiEvent>> {
        if revision > self.revision || self.revision - revision > self.events.len() as u64 {
            return Err(error("revision_gap", true, "Request a fresh snapshot"));
        }
        Ok(self
            .events
            .iter()
            .filter(|e| e.revision > revision)
            .cloned()
            .collect())
    }
    fn missed(&self) -> usize {
        self.active().map_or(0, |id| self.history.missed_count(id))
    }
    fn account_view(&self) -> Option<AccountState> {
        let mut acct = self.accounts.active_account()?.clone();
        let progress = self.history.progress(&acct.account_id);
        if progress.last_success_utc.is_some() {
            acct.capabilities.history = CapabilityStatus::Verified;
        } else if progress.unavailable {
            acct.capabilities.history = CapabilityStatus::Failed;
        }
        Some(acct)
    }
    fn account_summaries(&self) -> Vec<AccountSummary> {
        self.accounts
            .list_accounts()
            .map(|account| AccountSummary {
                account_id: account.account_id.clone(),
                preview: account.preview.clone(),
                active: self.accounts.active_id() == Some(&account.account_id),
            })
            .collect()
    }
    fn contact_list(&self) -> Vec<ContactEntry> {
        let mut all = self.contacts.clone();
        all.extend(self.external_contacts.iter().cloned());
        all
    }
    /// External contacts come from PBX call history peers that are not part of
    /// the internal extension directory.
    pub(crate) fn refresh_external_contacts(&mut self) -> bool {
        let Some(active) = self.accounts.active_account().cloned() else {
            if self.external_contacts.is_empty() {
                return false;
            }
            self.external_contacts.clear();
            return true;
        };
        let mut known = std::collections::HashSet::new();
        known.insert(active.preview.extension.trim().to_owned());
        for contact in &self.contacts {
            if let Some(ext) = &contact.extension {
                known.insert(ext.trim().to_owned());
            }
            if let Some(number) = &contact.number {
                known.insert(number.trim().to_owned());
            }
        }
        let rows = self
            .history
            .export_account(&active.account_id)
            .map(|snapshot| snapshot.records)
            .unwrap_or_default();
        let mut external = BTreeMap::new();
        for row in rows {
            if row.anonymous {
                continue;
            }
            let number = row.peer_number.trim();
            if number.is_empty() || known.contains(number) {
                continue;
            }
            let display_name = row
                .peer_name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(number)
                .to_owned();
            external.insert(
                number.to_owned(),
                ContactEntry {
                    id: format!("external:{number}"),
                    external: true,
                    display_name,
                    extension: None,
                    number: Some(number.to_owned()),
                    group_ids: Vec::new(),
                    presence: None,
                    avatar: self.peer_avatars.get(number).cloned(),
                },
            );
        }
        let next: Vec<ContactEntry> = external.into_values().collect();
        if next == self.external_contacts {
            return false;
        }
        self.external_contacts = next;
        true
    }
    pub fn sync_contacts(
        &mut self,
        id: &AccountId,
        groups: Vec<ContactGroup>,
        contacts: Vec<ContactEntry>,
    ) -> Outcome<()> {
        self.check(id)?;
        self.request_contacts(groups, contacts)
    }
    pub(crate) fn request_contacts(
        &mut self,
        groups: Vec<ContactGroup>,
        contacts: Vec<ContactEntry>,
    ) -> Outcome<()> {
        let mut changed = self.contact_groups != groups || self.contacts != contacts;
        self.contact_groups = groups;
        self.contacts = contacts;
        changed |= self.refresh_external_contacts();
        if changed {
            self.emit(
                None,
                EngineEvent::ContactsChanged {
                    contacts: self.contact_list(),
                    groups: self.contact_groups.clone(),
                },
            );
        }
        Ok(())
    }
    pub fn sync_voicemails(&mut self, id: &AccountId, items: Vec<VoicemailItem>) -> Outcome<()> {
        self.check(id)?;
        if self.voicemails != items {
            self.voicemails = items;
            self.emit(
                None,
                EngineEvent::VoicemailsChanged {
                    items: self.voicemails.clone(),
                },
            );
        }
        Ok(())
    }
    /// Startup presentation only. Cached visibility never grants recording access.
    pub fn restore_sidebar(
        &mut self,
        id: &AccountId,
        avatar: Option<String>,
        hint: bool,
    ) -> Outcome<()> {
        self.check(id)?;
        self.avatar = avatar;
        self.recordings_hint = hint && !self.recordings_permitted;
        Ok(())
    }

    pub fn sync_recordings(
        &mut self,
        id: &AccountId,
        permitted: bool,
        mut items: Vec<RecordingItem>,
    ) -> Outcome<()> {
        self.check(id)?;
        if !permitted {
            items.clear();
        }
        for item in &mut items {
            if item.transcript.is_none() {
                if let Some(old) = self.recordings.iter().find(|r| r.id == item.id) {
                    item.transcript = old.transcript.clone();
                }
            }
        }
        if self.recordings_hint
            || self.recordings_permitted != permitted
            || self.recordings != items
        {
            self.recordings_hint = false;
            self.recordings_permitted = permitted;
            self.recordings = items;
            self.emit(
                None,
                EngineEvent::RecordingsChanged {
                    items: self.recordings.clone(),
                    permitted,
                },
            );
        }
        Ok(())
    }
    pub fn sync_recording_transcript(
        &mut self,
        id: &AccountId,
        recording_id: &str,
        transcript: String,
    ) -> Outcome<()> {
        self.check(id)?;
        let Some(item) = self.recordings.iter_mut().find(|r| r.id == recording_id) else {
            return Ok(());
        };
        let next = (!transcript.trim().is_empty()).then_some(transcript);
        if item.transcript != next {
            item.transcript = next;
            self.emit(
                None,
                EngineEvent::RecordingsChanged {
                    items: self.recordings.clone(),
                    permitted: self.recordings_permitted,
                },
            );
        }
        Ok(())
    }
    pub fn sync_quality_reports(
        &mut self,
        id: &AccountId,
        reports: BTreeMap<String, QualityReport>,
    ) -> Outcome<()> {
        self.check(id)?;
        if self.quality_reports != reports {
            self.quality_reports = reports;
            self.emit(
                None,
                EngineEvent::QualityReportsChanged {
                    reports: self.quality_reports.clone(),
                },
            );
        }
        Ok(())
    }
    pub fn snapshot(&mut self) -> UiSnapshot {
        self.purge_expired();
        let contacts = if self.accounts.active_account().is_some() {
            self.contact_list()
        } else {
            Vec::new()
        };
        UiSnapshot {
            revision: self.revision,
            account: self.account_view(),
            profile: self.profile,
            profile_labels: self.profile_labels.clone(),
            avatar: self.avatar.clone(),
            peer_avatars: self.peer_avatars.clone(),
            peer_names: self.peer_names.clone(),
            health: self.health.clone(),
            status: self.status(),
            calls: self
                .calls
                .snapshot()
                .1
                .into_iter()
                .map(|s| self.live_call(s))
                .collect(),
            route: self.route(),
            missed_count: self.missed(),
            preview: self.pending.as_ref().map(|p| p.view.clone()),
            accounts: self.account_summaries(),
            contacts,
            contact_groups: self.contact_groups.clone(),
            voicemails: self.voicemails.clone(),
            recordings: self.recordings.clone(),
            recordings_permitted: self.recordings_permitted,
            recordings_hint: self.recordings_hint,
            quality_reports: self.quality_reports.clone(),
        }
    }
    fn clear_preview(&mut self, req: Option<&str>) {
        if self.pending.take().is_some() {
            for receipt in self.receipts.values_mut() {
                if matches!(
                    receipt.response.as_deref(),
                    Some(UiResponse::AccountPreview { .. })
                ) {
                    receipt.response = None;
                }
            }
            self.emit(req, EngineEvent::PreviewChanged { preview: None });
        }
    }
    pub fn purge_expired(&mut self) {
        if self
            .source
            .as_ref()
            .is_some_and(|s| s.expires <= Instant::now())
        {
            self.source = None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| self.accounts.for_verification(&p.view.preview_id).is_err())
        {
            self.clear_preview(None);
        }
    }
    fn account_changed(&mut self, req: &str, previous: Option<AccountId>) {
        self.source = None;
        self.pending = None;
        self.events.clear();
        for receipt in self.receipts.values_mut() {
            receipt.response = None;
        }
        self.cursors.clear();
        let boundary = previous.as_ref() != self.active().ok();
        if boundary {
            self.calls = CallManager::default();
            self.profile = PresenceProfile::Available;
            self.token = None;
            self.invalidated = false;
            self.diagnostics = Diagnostics::default();
            self.contacts.clear();
            self.external_contacts.clear();
            self.contact_groups.clear();
            self.voicemails.clear();
            self.recordings.clear();
            self.recordings_permitted = false;
            self.quality_reports.clear();
        }
        self.profile_labels = ProfileLabels::default();
        self.recordings_hint = false;
        self.avatar = None;
        self.peer_avatars.clear();
        self.peer_names.clear();
        self.health = offline();
        self.emit(
            Some(req),
            EngineEvent::AccountsChanged {
                accounts: self.account_summaries(),
            },
        );
        self.emit(
            Some(req),
            EngineEvent::AccountChanged {
                account: self.account_view(),
            },
        );
        self.reachability(Some(req));
    }
    pub fn dispatch_ui_json(&mut self, json: &str) -> String {
        let response = match serde_json::from_str(json) {
            Ok(cmd) => self.dispatch(cmd),
            Err(_) => UiResponse::Error { error: invalid() },
        };
        serde_json::to_string(&response).unwrap_or_else(|_| {
            serde_json::json!({"type":"error","error":unavailable()}).to_string()
        })
    }
    pub fn dispatch(&mut self, cmd: UiCommand) -> UiResponse {
        self.dispatch_persisted(cmd, &mut |_| Ok(()))
    }
    /// The writer runs once per accepted mutation, including across IPC retries.
    pub fn dispatch_persisted(
        &mut self,
        cmd: UiCommand,
        write: &mut CredentialWriter<'_>,
    ) -> UiResponse {
        self.purge_expired();
        let Some(id) = cmd.request_id().map(str::to_owned) else {
            return self
                .execute(cmd, write)
                .unwrap_or_else(|error| UiResponse::Error { error });
        };
        if !valid_id(&id) {
            return UiResponse::Error { error: invalid() };
        }
        // Fingerprint instead of retaining dial targets and DTMF in the replay table.
        let Ok(bytes) = serde_json::to_vec(&cmd) else {
            return UiResponse::Error { error: invalid() };
        };
        let fingerprint = self.hasher.hash_one(bytes);
        if let Some(old) = self.receipts.get(&id) {
            if old.fingerprint == fingerprint {
                if let Some(response) = old.response.as_deref() {
                    return response.clone();
                }
            }
            return UiResponse::Error {
                error: error("request_conflict", false, "Use a new request ID"),
            };
        }
        let response = self.execute(cmd, write).unwrap_or_else(|error| {
            self.emit(
                Some(&id),
                EngineEvent::ActionFailed {
                    error: error.clone(),
                },
            );
            UiResponse::Error { error }
        });
        self.receipts.insert(
            id,
            Receipt {
                fingerprint,
                response: Some(Box::new(response.clone())),
            },
        );
        response
    }
    fn execute(&mut self, cmd: UiCommand, write: &mut CredentialWriter<'_>) -> Outcome<UiResponse> {
        use UiCommand::*;
        match cmd {
            GetSnapshot {} => {
                return Ok(UiResponse::Snapshot {
                    snapshot: Box::new(self.snapshot()),
                })
            }
            PreviewImport {
                source_handle,
                request_id,
            } => {
                if self
                    .source
                    .as_ref()
                    .is_none_or(|s| s.handle != source_handle)
                {
                    return Err(import_error(ImportError::InvalidPreview));
                }
                let source = self.source.take().ok_or_else(invalid)?;
                let import = self
                    .accounts
                    .preview_import(source.import)
                    .map_err(import_error)?;
                self.clear_preview(Some(&request_id));
                self.pending = Some(Pending {
                    view: import.clone(),
                    verified: false,
                });
                self.emit(
                    Some(&request_id),
                    EngineEvent::PreviewChanged {
                        preview: Some(import.clone()),
                    },
                );
                return Ok(UiResponse::AccountPreview { import });
            }
            CancelPreview {
                preview_id,
                request_id,
            } => {
                self.accounts
                    .cancel_preview(preview_id)
                    .map_err(import_error)?;
                self.clear_preview(Some(&request_id));
            }
            CommitImport {
                preview_id,
                options,
                request_id,
            } => {
                self.ensure_idle()?;
                let p = self
                    .pending
                    .as_ref()
                    .filter(|p| p.view.preview_id == preview_id)
                    .ok_or_else(|| import_error(ImportError::InvalidPreview))?;
                if !p.verified {
                    return Err(import_error(ImportError::VerificationFailed));
                }
                let previous = self.active().ok().cloned();
                let verified = p.verified;
                let add_account = options.add_account;
                let result = self.accounts.commit_persisted(
                    preview_id,
                    verified,
                    CommitOptions {
                        confirm_extension_identity: options.confirm_extension_identity,
                        replace: options.replace,
                        add_account,
                    },
                    write,
                );
                self.clear_preview(Some(&request_id));
                let account = result.map_err(import_error)?;
                if previous.as_ref() != Some(&account.account_id) {
                    if !add_account {
                        if let Some(old) = &previous {
                            self.history.clear_local_cache(old);
                        }
                    }
                }
                if previous.as_ref() != Some(&account.account_id) {
                    self.account_changed(&request_id, previous);
                }
                return Ok(UiResponse::AccountState { account });
            }
            RemoveAccount {
                account_id,
                request_id,
            } => {
                self.ensure_idle()?;
                let previous = self.active().ok().cloned();
                self.accounts
                    .remove_persisted(account_id.clone(), write)
                    .map_err(import_error)?;
                self.history.clear_local_cache(&account_id);
                self.account_changed(&request_id, previous);
            }
            SwitchAccount {
                account_id,
                request_id,
            } => {
                self.ensure_idle()?;
                let previous = self.active().ok().cloned();
                if previous.as_ref() == Some(&account_id) {
                    let account = self
                        .accounts
                        .active_account()
                        .cloned()
                        .ok_or_else(|| import_error(ImportError::AccountNotFound))?;
                    return Ok(UiResponse::AccountState { account });
                }
                let account = self
                    .accounts
                    .switch_persisted(account_id, write)
                    .map_err(import_error)?;
                self.account_changed(&request_id, previous);
                return Ok(UiResponse::AccountState { account });
            }
            MarkVoicemailRead {
                voicemail_id,
                request_id,
            } => {
                self.active()?;
                let mut changed = false;
                if let Some(item) = self.voicemails.iter_mut().find(|v| v.id == voicemail_id) {
                    if item.unread {
                        item.unread = false;
                        changed = true;
                    }
                } else {
                    return Err(invalid());
                }
                if changed {
                    self.emit(
                        Some(&request_id),
                        EngineEvent::VoicemailsChanged {
                            items: self.voicemails.clone(),
                        },
                    );
                }
            }
            SetPresence {
                profile,
                request_id,
            } => {
                self.active()?;
                self.profile = profile;
                self.reachability(Some(&request_id));
            }
            ListHistory {
                filter,
                cursor,
                query,
            } => {
                let after = cursor
                    .map(|key| {
                        self.cursors
                            .iter()
                            .find(|(k, _)| *k == key)
                            .map(|(_, c)| c)
                            .ok_or_else(invalid)
                    })
                    .transpose()?;
                let filter = match filter {
                    HistoryFilter::All => Filter::All,
                    HistoryFilter::Missed => Filter::Missed,
                };
                let page = self
                    .history
                    .list(
                        self.active()?,
                        filter,
                        query.as_deref().unwrap_or_default(),
                        after,
                        None,
                    )
                    .map_err(|_| invalid())?;
                let items = page.items.into_iter().cloned().collect();
                let next = if let Some(cursor) = page.next {
                    let key = opaque()?;
                    if self.cursors.len() == CAPACITY {
                        self.cursors.pop_front();
                    }
                    self.cursors.push_back((key.clone(), cursor));
                    Some(key)
                } else {
                    None
                };
                return Ok(UiResponse::HistoryPage { items, next });
            }
            PreviewDiagnostics {} => return self.preview_diagnostics(),
            ExportDiagnostics {} => return self.export_diagnostics(),
            call => self.call_command(call)?,
        }
        Ok(UiResponse::Ok {})
    }
    fn ensure_idle(&self) -> Outcome<()> {
        if !self.live.is_empty() {
            return Err(error("busy", true, "End active calls first"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
