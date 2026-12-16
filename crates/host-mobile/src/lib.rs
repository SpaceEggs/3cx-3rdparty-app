#![forbid(unsafe_code)]
//! One owner on the process control queue, independent of view lifetimes.
//! Native adapters authenticate callbacks. Only UI JSON and events cross NSH.
mod binding;
pub mod evidence;
pub use binding::*;
use core_account::{CredentialChange, ImportError, PreviewId, SecretString, StagedImport};
use core_call::{Effect, Incoming, Input};
use core_model::*;
use core_nshm_bridge::{
    AudioRoute, ImportOptions, SoftphoneEngine, UiCommand, UiEvent, UiResponse, UiSnapshot,
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, MutexGuard,
    },
};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    AlreadyRunning,
    Invalid,
    Stale,
    Entropy,
    Storage,
    Rejected,
    Unsupported,
}
pub type Result<T> = std::result::Result<T, Error>;
impl From<EngineError> for Error {
    fn from(_: EngineError) -> Self {
        Self::Rejected
    }
}

/// Derived by the trusted adapter from a verified platform/PBX call key.
/// Never derive from display data. Numeric telephone addresses are rejected.
#[derive(Clone, PartialEq, Eq)]
pub struct Correlation(String);
impl Correlation {
    pub fn verified(key: String) -> Result<Self> {
        if key.len() > 256
            || key.trim().is_empty()
            || key.chars().any(char::is_control)
            || key
                .chars()
                .all(|c| c.is_numeric() || c.is_whitespace() || "+-().*#".contains(c))
        {
            return Err(Error::Invalid);
        }
        Ok(Self(key))
    }
}
/// Only caller-ID display fields from the trusted adapter, never SIP headers.
#[derive(Clone, Default)]
pub struct Caller {
    pub name: Option<String>,
    pub number: Option<String>,
}

pub enum PushEnd {
    Cancelled,
    AnsweredElsewhere,
    Expired,
}

/// No Debug or serde for native data. Enqueue immediately on independent
/// OS and transport queues. Never wait for registration or reenter the host.
pub enum NativeAction {
    ReportIncoming {
        platform: Platform,
        id: CallId,
        caller: Caller,
    },
    RecoverTunnel(CallId),
    EndSystemCall(CallId, core_call::EndReason),
    DuplexRoute(AudioRoute),
    Call(Effect),
    Unbind(BindingId),
}
/// One authenticated vault read. Never reconstruct this from delivery data.
pub struct SavedRegistration {
    pub source: StagedImport,
    pub id: BindingId,
    pub token: SecretString,
}

pub trait Native {
    fn load_registration(&self) -> Result<SavedRegistration>;
    fn retire_binding(&mut self, id: BindingId) -> Result<()>;
    fn unsupported_channels(&self) -> Result<Vec<PushChannel>>;
    fn mark_unsupported(&mut self, channel: PushChannel) -> Result<()>;
    fn enqueue(&mut self, action: NativeAction);
    /// Atomically retire the stored binding on removal/replacement with the
    /// credentials. A failed write must leave the previous account intact.
    fn credentials(&mut self, change: CredentialChange<'_>)
        -> std::result::Result<(), ImportError>;
    /// Replace the secure registration record for this installation only.
    fn save_binding(&mut self, binding: &DeviceBinding) -> Result<()>;
}

static OWNED: AtomicBool = AtomicBool::new(false);
pub struct MobileHost<N: Native> {
    engine: &'static Mutex<SoftphoneEngine>,
    native: N,
    platform: Platform,
    installation_id: InstallationId,
    binding: Option<DeviceBinding>,
    verdicts: HashMap<PushChannel, Verdict>,
    pub hide_locked_caller: bool,
}
impl<N: Native> std::fmt::Debug for MobileHost<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileHost")
            .field("platform", &self.platform)
            .field("binding", &self.binding)
            .finish_non_exhaustive()
    }
}
impl<N: Native> Drop for MobileHost<N> {
    fn drop(&mut self) {
        self.lock().reset(self.platform);
        OWNED.store(false, Ordering::Release);
    }
}
impl<N: Native> MobileHost<N> {
    /// Pass None only for a fresh installation. Save the returned installation
    /// ID in non-migrating application storage before accepting a registration.
    pub fn new(platform: Platform, saved: Option<InstallationId>, native: N) -> Result<Self> {
        if !matches!(platform, Platform::Ios | Platform::Android) {
            return Err(Error::Invalid);
        }
        let installation_id = match saved {
            Some(id) => id,
            None => InstallationId::fresh()?,
        };
        let verdicts = native
            .unsupported_channels()?
            .into_iter()
            .map(|channel| (channel, Verdict::ConfirmedUnsupported))
            .collect();
        if OWNED.swap(true, Ordering::AcqRel) {
            return Err(Error::AlreadyRunning);
        }
        let host = Self {
            engine: SoftphoneEngine::shared(platform),
            native,
            platform,
            installation_id,
            binding: None,
            verdicts,
            hide_locked_caller: true,
        };
        host.lock().reset(platform);
        Ok(host)
    }
    fn lock(&self) -> MutexGuard<'static, SoftphoneEngine> {
        self.engine.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn installation_id(&self) -> InstallationId {
        self.installation_id
    }
    pub fn binding(&self) -> Option<&DeviceBinding> {
        self.binding.as_ref()
    }
    pub fn snapshot(&self) -> UiSnapshot {
        self.lock().snapshot()
    }
    pub fn events_since(&self, revision: u64) -> Result<Vec<UiEvent>> {
        Ok(self.lock().events_since(revision)?)
    }
    pub fn stage_import(&self, source: StagedImport) -> Result<String> {
        Ok(self.lock().stage_import(source)?)
    }
    pub fn verify(&self, id: &PreviewId, verify: impl FnOnce(&StagedImport) -> bool) -> Result<()> {
        let mut engine = self.lock();
        let ok = verify(engine.for_verification(id)?);
        Ok(engine.verify_preview_result(id, ok)?)
    }
    fn account(&self) -> Result<AccountId> {
        self.snapshot()
            .account
            .map(|s| s.account_id)
            .ok_or(Error::Stale)
    }
    pub fn dispatch_ui_json(&mut self, json: &str) -> Result<String> {
        let cmd = serde_json::from_str(json).map_err(|_| Error::Invalid)?;
        serde_json::to_string(&self.dispatch(cmd)?).map_err(|_| Error::Invalid)
    }
    /// System actions and UI writes share the bridge's request replay table.
    pub fn dispatch(&mut self, cmd: UiCommand) -> Result<UiResponse> {
        if matches!(
            cmd,
            UiCommand::SelectRoute {
                route: AudioRoute::DesktopDevice(_),
                ..
            }
        ) {
            return Err(Error::Invalid);
        }
        let before = self.account().ok();
        let response = self
            .lock()
            .dispatch_persisted(cmd, &mut |change| self.native.credentials(change));
        self.flush(Caller::default(), false);
        if before != self.account().ok() {
            if let Some(old) = self.binding.take() {
                self.native.enqueue(NativeAction::Unbind(old.id))
            }
            self.verdicts
                .retain(|_, v| *v == Verdict::ConfirmedUnsupported);
            self.hide_locked_caller = true;
        }
        Ok(response)
    }

    pub fn verdict(&self, channel: PushChannel) -> Verdict {
        self.verdicts
            .get(&channel)
            .copied()
            .unwrap_or(Verdict::InsufficientEvidence)
    }
    pub fn health(&self, id: &AccountId, mut state: ConnectionHealth) -> Result<()> {
        state.push = self
            .binding
            .as_ref()
            .map_or(PushReachability::Pending, |b| {
                self.verdict(b.id.channel).reachability()
            });
        Ok(self.lock().apply_connection_health(id, state)?)
    }
    fn current(&self, id: BindingId) -> Result<AccountId> {
        self.binding
            .as_ref()
            .filter(|b| b.id == id)
            .map(|b| b.account.clone())
            .ok_or(Error::Stale)
    }
    pub fn assess(&mut self, id: BindingId, record: &evidence::EvidenceRecord) -> Result<()> {
        let account = self.current(id)?;
        let (channel, verdict) = record.channel_result().ok_or(Error::Invalid)?;
        if id.channel != channel || !record.applies_to(id) {
            return Err(Error::Invalid);
        }
        if self.verdict(channel) == Verdict::ConfirmedUnsupported {
            return Err(Error::Unsupported);
        }
        if verdict == Verdict::ConfirmedUnsupported {
            self.native.mark_unsupported(channel)?;
        }
        self.verdicts.insert(channel, verdict);
        self.health(&account, self.snapshot().health)
    }
    pub fn invalidate(&mut self, id: BindingId) -> Result<()> {
        let account = self.current(id)?;
        self.native.retire_binding(id)?;
        self.binding = None;
        self.native.enqueue(NativeAction::Unbind(id));
        self.verdicts
            .retain(|_, v| *v == Verdict::ConfirmedUnsupported);
        self.health(&account, self.snapshot().health)
    }
    pub fn commit_history_page(
        &self,
        account: &AccountId,
        expected: Option<&str>,
        next: Option<String>,
        rows: Vec<CallHistoryItem>,
    ) -> Result<()> {
        Ok(self
            .lock()
            .commit_history_page(account, expected, next, rows)?)
    }
    /// A rotation must name the registration it replaces. Stale callbacks
    /// cannot overwrite a newer token, even in the same login session.
    pub fn bind(
        &mut self,
        account: &AccountId,
        previous: Option<BindingId>,
        channel: PushChannel,
        token: SecretString,
    ) -> Result<BindingId> {
        if previous != self.binding.as_ref().map(|b| b.id) {
            return Err(Error::Stale);
        }
        let id = BindingId {
            installation_id: self.installation_id,
            channel,
            generation: random_bytes()?,
        };
        self.install_binding(account, id, token)?;
        Ok(id)
    }
    /// Rehydrate a previously verified account and registration together from
    /// the device vault before admitting any callbacks. The vault must not
    /// return retired generations. No network verification on this path.
    pub fn cold_start(platform: Platform, installation: InstallationId, native: N) -> Result<Self> {
        let SavedRegistration { source, id, token } = native.load_registration()?;
        if id.installation_id != installation
            || id.channel.platform() != platform
            || token.expose_secret().trim().is_empty()
        {
            return Err(Error::Stale);
        }
        let host = Self::new(platform, Some(installation), native)?;
        let handle = host.stage_import(source)?;
        let mut engine = host.lock();
        let UiResponse::AccountPreview { import } = engine.dispatch(UiCommand::PreviewImport {
            request_id: "restore-preview".into(),
            source_handle: handle,
        }) else {
            return Err(Error::Storage);
        };
        engine.verify_preview_result(&import.preview_id, true)?;
        let UiResponse::AccountState { account } = engine.dispatch(UiCommand::CommitImport {
            request_id: "restore-commit".into(),
            preview_id: import.preview_id,
            options: ImportOptions {
                confirm_extension_identity: true,
                replace: None,
                add_account: false,
            },
        }) else {
            return Err(Error::Storage);
        };
        drop(engine);
        let mut host = host;
        host.binding = Some(DeviceBinding {
            account: account.account_id,
            id,
            token,
        });
        host.health(&host.account()?, host.snapshot().health)?;
        Ok(host)
    }
    fn install_binding(
        &mut self,
        account: &AccountId,
        id: BindingId,
        token: SecretString,
    ) -> Result<()> {
        if self.account()? != *account {
            return Err(Error::Stale);
        }
        if id.channel.platform() != self.platform || token.expose_secret().trim().is_empty() {
            return Err(Error::Invalid);
        }
        let binding = DeviceBinding {
            account: account.clone(),
            id,
            token,
        };
        self.native.save_binding(&binding)?;
        if let Some(old) = self.binding.replace(binding) {
            self.native.enqueue(NativeAction::Unbind(old.id))
        }
        self.verdicts
            .retain(|_, v| *v == Verdict::ConfirmedUnsupported);
        self.health(account, self.snapshot().health)
    }
    /// Adapter verifies account, delivery generation, correlation and TTL
    /// before entering the reducer. Never expose the provider token to IPC.
    pub fn push(
        &mut self,
        id: BindingId,
        key: Correlation,
        locked: bool,
        caller: Caller,
    ) -> Result<()> {
        let account = self.current(id)?;
        if self.verdict(id.channel) == Verdict::ConfirmedUnsupported {
            return Err(Error::Unsupported);
        }
        self.incoming(account, key, None, locked, caller)
    }
    /// A delayed terminal push must pass the same generation check as a wake.
    pub fn end_push(&mut self, id: BindingId, key: Correlation, reason: PushEnd) -> Result<()> {
        let account = self.current(id)?;
        let input = match reason {
            PushEnd::Cancelled => Input::CallerCancel(account.clone(), key.0),
            PushEnd::AnsweredElsewhere => Input::AnsweredElsewhere(account.clone(), key.0),
            PushEnd::Expired => Input::Expired(account.clone(), key.0),
        };
        self.input(&account, input)
    }
    pub fn invite(
        &mut self,
        account: &AccountId,
        key: Correlation,
        dialog: String,
        locked: bool,
        caller: Caller,
    ) -> Result<()> {
        self.incoming(account.clone(), key, Some(dialog), locked, caller)
    }
    fn incoming(
        &mut self,
        account: AccountId,
        key: Correlation,
        dialog_id: Option<String>,
        locked: bool,
        caller: Caller,
    ) -> Result<()> {
        let push = dialog_id.is_none();
        let msg = Incoming {
            account: account.clone(),
            push_call_id: push.then(|| key.0.clone()),
            key: key.0,
            dialog_id,
            system_call_id: None,
        };
        let result = if push {
            self.lock().receive_incoming_push(msg)
        } else {
            self.lock().call_input(&account, Input::Incoming(msg))
        };
        self.flush(
            if locked && self.hide_locked_caller {
                Caller::default()
            } else {
                caller
            },
            push,
        );
        Ok(result?)
    }
    /// Only acknowledge an answered dialog after SIP confirmation and
    /// independent input/output readiness. Registration alone is insufficient.
    pub fn media_ready(
        &mut self,
        account: &AccountId,
        id: CallId,
        capture: bool,
        playout: bool,
    ) -> Result<()> {
        if !capture || !playout {
            return Err(Error::Rejected);
        }
        self.input(account, Input::Confirmed(id))
    }
    /// Authenticated signaling, media and OS callbacks. Feed Tick on the
    /// native monotonic timer even when suspended views have no event loop.
    pub fn callback(&mut self, account: &AccountId, input: Input) -> Result<()> {
        if matches!(
            input,
            Input::Incoming(_) | Input::Command(..) | Input::Bind(..) | Input::Confirmed(_)
        ) {
            return Err(Error::Invalid);
        }
        self.input(account, input)
    }
    fn input(&mut self, account: &AccountId, input: Input) -> Result<()> {
        let result = self.lock().call_input(account, input);
        self.flush(Caller::default(), false);
        Ok(result?)
    }
    pub fn unplugged(&mut self) {
        self.lock().on_headset_unplugged();
        self.native
            .enqueue(NativeAction::DuplexRoute(self.snapshot().route));
    }
    fn flush(&mut self, caller: Caller, push: bool) {
        let effects = self.lock().take_effects();
        for effect in effects {
            match effect {
                Effect::Ring(id) => {
                    self.native.enqueue(NativeAction::ReportIncoming {
                        platform: self.platform,
                        id: id.clone(),
                        caller: caller.clone(),
                    });
                    if push {
                        self.native.enqueue(NativeAction::RecoverTunnel(id.clone()));
                    }
                    if caller.name.is_some() || caller.number.is_some() {
                        // A malformed display number must never delay ringing.
                        let number = caller
                            .number
                            .as_deref()
                            .and_then(|n| core_call::sanitize_target(n).ok());
                        let _ = self
                            .lock()
                            .caller_identity(&id, caller.name.clone(), number);
                    }
                }
                Effect::Release(ref id, reason, _) => {
                    self.native
                        .enqueue(NativeAction::EndSystemCall(id.clone(), reason));
                    self.native.enqueue(NativeAction::Call(effect));
                }
                Effect::Route(..) => self
                    .native
                    .enqueue(NativeAction::DuplexRoute(self.snapshot().route)),
                other => self.native.enqueue(NativeAction::Call(other)),
            }
        }
    }
}
