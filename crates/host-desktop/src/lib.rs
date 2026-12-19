#![forbid(unsafe_code)]
//! One owner on the desktop control queue. Post native callbacks and AppView
//! requests to this queue. Never run these methods on the audio thread.
mod platform;
mod source;
pub mod vault;
use core_account::{ImportError, PreviewId, RemoveAccountOutcome, StagedImport};
use core_call::{Effect, Input};
use core_model::*;
use core_nshm_bridge::{AudioRoute, SoftphoneEngine, UiCommand, UiEvent, UiResponse, UiSnapshot};
use core_sip::{RegistrationEvent, RegistrationMachine};
pub use platform::*;
pub use source::*;
use std::{
    collections::HashSet,
    fmt,
    net::SocketAddr,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, MutexGuard,
    },
};
pub use vault::*;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum HostError {
    AlreadyRunning,
    Stopped,
    Suspended,
    Stale,
    Storage,
    TooLarge,
    Source,
    Expired,
    Rejected,
    Registration,
}
impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "desktop: {self:?}")
    }
}
impl std::error::Error for HostError {}
impl From<ImportError> for HostError {
    fn from(e: ImportError) -> Self {
        match e {
            ImportError::TooLarge => Self::TooLarge,
            ImportError::ExpiredQr => Self::Expired,
            _ => Self::Source,
        }
    }
}
impl From<EngineError> for HostError {
    fn from(_: EngineError) -> Self {
        Self::Rejected
    }
}
pub type Result<T> = std::result::Result<T, HostError>;
#[derive(Debug, PartialEq, Eq)]
pub enum Quit {
    ConfirmationRequired,
    Stopped,
}
#[derive(PartialEq, Eq)]
enum State {
    Running,
    Sleeping,
    Stopped,
}
static OWNED: AtomicBool = AtomicBool::new(false);

pub struct DesktopHost<
    V: SecureCredentialStore,
    N: DesktopAudioHost + IncomingPresenter + TrayAndLifecycleController,
> {
    engine: &'static Mutex<SoftphoneEngine>,
    desktop: Desktop,
    vault: V,
    native: N,
    state: State,
    generation: u64,
    registration: Option<RegistrationMachine>,
    explained: bool,
    requested: bool,
    ringing: HashSet<CallId>,
    removal: Option<RemoveAccountOutcome>,
}
impl<
        V: SecureCredentialStore,
        N: DesktopAudioHost + IncomingPresenter + TrayAndLifecycleController,
    > fmt::Debug for DesktopHost<V, N>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopHost")
            .field("desktop", &self.desktop)
            .finish_non_exhaustive()
    }
}
impl<
        V: SecureCredentialStore,
        N: DesktopAudioHost + IncomingPresenter + TrayAndLifecycleController,
    > DesktopHost<V, N>
{
    pub fn new(desktop: Desktop, vault: V, native: N) -> Result<Self> {
        if OWNED.swap(true, Ordering::AcqRel) {
            return Err(HostError::AlreadyRunning);
        }
        let engine = SoftphoneEngine::shared(desktop.platform());
        engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset(desktop.platform());
        Ok(Self {
            engine,
            desktop,
            vault,
            native,
            state: State::Running,
            generation: 0,
            registration: None,
            explained: false,
            requested: false,
            ringing: HashSet::new(),
            removal: None,
        })
    }
    fn lock(&self) -> MutexGuard<'static, SoftphoneEngine> {
        self.engine.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn running(&self) -> Result<()> {
        match self.state {
            State::Running => Ok(()),
            State::Sleeping => Err(HostError::Suspended),
            State::Stopped => Err(HostError::Stopped),
        }
    }
    fn current(&self, generation: u64) -> Result<()> {
        self.running()?;
        if self.generation != generation {
            return Err(HostError::Stale);
        }
        Ok(())
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn vault(&self) -> &V {
        &self.vault
    }
    pub fn native(&self) -> &N {
        &self.native
    }
    pub fn snapshot(&self) -> UiSnapshot {
        self.lock().snapshot()
    }
    pub fn subscribe_events(&self) -> std::sync::mpsc::Receiver<()> {
        self.lock().subscribe_events()
    }
    pub fn events_since(&self, revision: u64) -> Result<Vec<UiEvent>> {
        Ok(self.lock().events_since(revision)?)
    }
    pub fn stage(&self, generation: u64, prepared: PreparedSource) -> Result<String> {
        self.current(generation)?;
        Ok(self.lock().stage_import(prepared.0)?)
    }
    pub fn import_file(&self, path: &Path) -> Result<String> {
        self.running()?;
        self.stage(self.generation, PreparedSource::from_file(path)?)
    }
    pub fn import_qr(
        &self,
        source: &mut dyn ProvisioningSourceHost,
        scan: Scan,
        grant: Grant<'_>,
    ) -> Result<String> {
        self.running()?;
        self.stage(
            self.generation,
            PreparedSource::from_qr(source, scan, grant)?,
        )
    }
    /// Native-only. Copy only required fields into a verification job, then
    /// return the result by preview ID. Never block on the network here.
    pub fn verification_job<T>(
        &self,
        id: &PreviewId,
        prepare: impl FnOnce(&StagedImport) -> T,
    ) -> Result<T> {
        self.running()?;
        Ok(prepare(self.lock().for_verification(id)?))
    }
    pub fn verified(&self, generation: u64, id: &PreviewId, ok: bool) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().verify_preview_result(id, ok)?)
    }
    pub fn restore_desktop(
        &mut self,
        state: AccountState,
        guid: Option<String>,
        history: core_history::HistoryStore,
    ) -> Result<()> {
        let id = state.account_id.clone();
        self.restore_desktop_accounts(vec![(state, guid)], Some(id), history)
    }
    pub fn restore_desktop_accounts(
        &mut self,
        accounts: Vec<(AccountState, Option<String>)>,
        active: Option<AccountId>,
        history: core_history::HistoryStore,
    ) -> Result<()> {
        self.running()?;
        for (state, _) in &accounts {
            if self.vault.load(&state.account_id)?.is_none() {
                return Err(HostError::Storage);
            }
        }
        Ok(self
            .lock()
            .restore_desktop_accounts(accounts, active, history)?)
    }
    pub fn active_ext_guid(&self) -> Option<String> {
        self.lock().active_ext_guid()
    }
    pub fn restore_history_if_missing(
        &self,
        generation: u64,
        id: &AccountId,
        snapshot: core_history::AccountSnapshot,
    ) -> Result<bool> {
        self.current(generation)?;
        Ok(self.lock().restore_history_if_missing(id, snapshot)?)
    }
    pub fn export_history(&self, id: &AccountId) -> Result<core_history::AccountSnapshot> {
        self.running()?;
        Ok(self.lock().export_history(id)?)
    }
    pub fn sync_history_snapshot(
        &mut self,
        generation: u64,
        id: &AccountId,
        rows: Vec<CallHistoryItem>,
    ) -> Result<bool> {
        self.current(generation)?;
        Ok(self.lock().sync_history_snapshot(id, rows)?)
    }
    pub fn commit_history_page(
        &mut self,
        generation: u64,
        id: &AccountId,
        expected: Option<&str>,
        next: Option<String>,
        rows: Vec<CallHistoryItem>,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().commit_history_page(id, expected, next, rows)?)
    }
    pub fn take_removal_notice(&mut self) -> Option<RemoveAccountOutcome> {
        self.removal.take()
    }
    pub fn dispatch_ui_json(&mut self, json: &str) -> Result<String> {
        let cmd = serde_json::from_str(json).map_err(|_| HostError::Rejected)?;
        serde_json::to_string(&self.dispatch(cmd)?).map_err(|_| HostError::Rejected)
    }
    /// Native buttons and AppView writes share the bridge replay table.
    pub fn dispatch(&mut self, cmd: UiCommand) -> Result<UiResponse> {
        self.running()?;
        let had_account = self.snapshot().account.is_some();
        let mut changed = false;
        let mut engine = self.lock();
        let response = engine.dispatch_persisted(cmd, &mut |change| {
            self.removal = vault::persist(&mut self.vault, change)
                .map_err(|_| ImportError::CredentialStorage)?;
            changed = true;
            Ok(())
        });
        drop(engine);
        self.effects();
        if changed {
            if had_account {
                self.disconnect();
            }
            self.generation += 1;
            let snapshot = self.snapshot();
            if snapshot.account.is_some() {
                self.health(ConnectionHealth {
                    generation: self.generation,
                    ..snapshot.health
                })?;
                self.native.reconnect(self.generation)
            }
        }
        Ok(response)
    }
    fn effects(&mut self) {
        let effects = self.lock().take_effects();
        for effect in effects {
            match &effect {
                Effect::Ring(id) if self.ringing.insert(id.clone()) => self.native.show(id),
                Effect::Release(id, ..) | Effect::StopRing(id) | Effect::Answer(id)
                    if self.ringing.remove(id) =>
                {
                    self.native.dismiss(id)
                }
                _ => {}
            }
            self.native.effect(effect)
        }
    }
    fn account(&self) -> Result<AccountState> {
        self.snapshot().account.ok_or(HostError::Rejected)
    }
    pub fn caller_identity(
        &self,
        generation: u64,
        id: &CallId,
        name: Option<String>,
        number: Option<String>,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().caller_identity(id, name, number)?)
    }
    pub fn sync_presence(
        &self,
        generation: u64,
        profile: core_model::PresenceProfile,
        labels: core_model::ProfileLabels,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().sync_presence(profile, labels)?)
    }
    pub fn sync_avatars(
        &self,
        generation: u64,
        avatar: Option<String>,
        peer_avatars: std::collections::BTreeMap<String, String>,
        peer_names: std::collections::BTreeMap<String, String>,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().sync_avatars(avatar, peer_avatars, peer_names)?)
    }
    pub fn sync_contacts(
        &self,
        generation: u64,
        id: &AccountId,
        groups: Vec<ContactGroup>,
        contacts: Vec<ContactEntry>,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().sync_contacts(id, groups, contacts)?)
    }
    pub fn sync_voicemails(
        &self,
        generation: u64,
        id: &AccountId,
        items: Vec<VoicemailItem>,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().sync_voicemails(id, items)?)
    }
    pub fn restore_sidebar(
        &self,
        id: &AccountId,
        avatar: Option<String>,
        hint: bool,
    ) -> Result<()> {
        self.running()?;
        Ok(self.lock().restore_sidebar(id, avatar, hint)?)
    }
    pub fn sync_recordings(
        &self,
        generation: u64,
        id: &AccountId,
        permitted: bool,
        items: Vec<RecordingItem>,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().sync_recordings(id, permitted, items)?)
    }
    pub fn sync_recording_transcript(
        &self,
        generation: u64,
        id: &AccountId,
        recording_id: &str,
        transcript: String,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self
            .lock()
            .sync_recording_transcript(id, recording_id, transcript)?)
    }
    pub fn sync_quality_reports(
        &self,
        generation: u64,
        id: &AccountId,
        reports: std::collections::BTreeMap<String, QualityReport>,
    ) -> Result<()> {
        self.current(generation)?;
        Ok(self.lock().sync_quality_reports(id, reports)?)
    }
    pub fn action_failed(
        &self,
        generation: u64,
        code: &str,
        user_action: &str,
        retryable: bool,
    ) -> Result<()> {
        self.current(generation)?;
        self.lock().action_failed(code, user_action, retryable);
        Ok(())
    }
    pub fn update_refresh_token(
        &mut self,
        generation: u64,
        token: core_account::SecretString,
    ) -> Result<()> {
        self.current(generation)?;
        let account = self.account()?;
        let Some(existing) = self.vault.load(&account.account_id)? else {
            return Ok(());
        };
        let updated = existing.with_updated_refresh_token(token)?;
        self.vault.update_credential(&account.account_id, updated)?;
        Ok(())
    }
    pub fn callback(&mut self, generation: u64, input: Input) -> Result<()> {
        self.current(generation)?;
        let account = self.account()?.account_id;
        let result = self.lock().call_input(&account, input);
        self.effects();
        Ok(result?)
    }
    pub fn health(&self, health: ConnectionHealth) -> Result<()> {
        self.current(health.generation)?;
        let id = self.account()?.account_id;
        Ok(self.lock().apply_connection_health(&id, health)?)
    }
    /// Bind exactly the endpoint of this device's transport. All renewals
    /// and teardown use this same machine and its original Contact.
    pub fn register(
        &mut self,
        generation: u64,
        local: SocketAddr,
        seconds: u32,
    ) -> Result<RegistrationEvent> {
        self.current(generation)?;
        if self.registration.is_some() {
            return Err(HostError::Registration);
        }
        let a = self.account()?;
        let secret = self.vault.load(&a.account_id)?.ok_or(HostError::Storage)?;
        let mut machine = RegistrationMachine::new(
            &a.preview.pbx_host,
            &a.preview.extension,
            local,
            secret.sip()?,
        )
        .map_err(|_| HostError::Registration)?;
        let request = machine
            .register(seconds)
            .map_err(|_| HostError::Registration)?;
        self.registration = Some(machine);
        Ok(request)
    }
    pub fn sip_response(
        &mut self,
        generation: u64,
        message: &core_sip::Message,
        now_ms: u64,
    ) -> Result<RegistrationEvent> {
        self.current(generation)?;
        self.registration
            .as_mut()
            .ok_or(HostError::Registration)?
            .receive(message, now_ms)
            .map_err(|_| HostError::Registration)
    }
    pub fn tick(&mut self, generation: u64, now_ms: u64) -> Result<Option<RegistrationEvent>> {
        self.current(generation)?;
        if self.snapshot().account.is_some() {
            self.callback(generation, Input::Tick)?
        }
        self.registration
            .as_mut()
            .map(|m| m.tick(now_ms).map_err(|_| HostError::Registration))
            .transpose()
    }
    pub fn close_window(&mut self) -> Result<()> {
        self.running()?;
        self.native
            .visibility(self.desktop.tray(), false, !self.explained);
        self.explained = true;
        Ok(())
    }
    pub fn restore(&mut self) -> Result<()> {
        self.running()?;
        self.native.visibility(self.desktop.tray(), true, false);
        Ok(())
    }
    pub fn microphone(&mut self) -> Result<MicAction> {
        self.running()?;
        Ok(match self.native.microphone_status() {
            Permission::Granted => MicAction::Ready,
            Permission::Denied => MicAction::OpenSystemSettings,
            Permission::Undetermined if self.requested => MicAction::AwaitDecision,
            Permission::Undetermined => {
                self.requested = true;
                self.native.request_microphone();
                MicAction::RequestOnce
            }
        })
    }
    pub fn device(&mut self, event: DeviceEvent) -> Result<()> {
        self.running()?;
        if let DeviceEvent::Removed(
            route @ (AudioRoute::DesktopDevice(_) | AudioRoute::Bluetooth),
        ) = event
        {
            if self.snapshot().route == route {
                self.lock().on_headset_unplugged();
                self.native.select_default();
            }
        }
        Ok(())
    }
    pub fn sleep(&mut self) -> Result<()> {
        self.running()?;
        self.state = State::Sleeping;
        self.lock().pause_calls();
        self.native.pause_timers();
        Ok(())
    }
    pub fn wake(&mut self) -> Result<u64> {
        if self.state != State::Sleeping {
            return Err(HostError::Rejected);
        }
        self.lock().resume_calls();
        self.state = State::Running;
        self.reconnect()
    }
    /// Serialize network changes with wake and invalidate the old transport.
    pub fn reconnect(&mut self) -> Result<u64> {
        self.running()?;
        self.generation += 1;
        self.registration = None;
        self.native.release_network();
        let snapshot = self.snapshot();
        if snapshot.account.is_some() {
            self.health(ConnectionHealth {
                generation: self.generation,
                network: NetworkKind::Offline,
                registration: RegistrationState::Unregistered,
                media: MediaState::Unknown,
                tunnel: TunnelState::Disconnected,
                ..snapshot.health
            })?;
            self.callback(self.generation, Input::Handoff)?;
            self.native.reconnect(self.generation);
        }
        Ok(self.generation)
    }
    fn disconnect(&mut self) {
        if let Some(mut machine) = self.registration.take() {
            if let Ok(RegistrationEvent::Send(request)) = machine.deregister() {
                self.native.try_deregister(request)
            }
        }
        self.native.release_audio();
        self.native.release_network();
    }
    /// Finish call records before the persistence checkpoint on confirmed quit.
    pub fn finish_calls(&mut self) {
        let calls = self.snapshot().calls;
        for (index, call) in calls.into_iter().enumerate() {
            self.lock().dispatch(UiCommand::End {
                request_id: format!("quit-{index}-{:016x}", getrandom::u64().unwrap_or_default()),
                call_id: call.summary.call_id,
            });
        }
        self.effects();
    }
    pub fn quit(&mut self, confirmed: bool) -> Quit {
        if self.state == State::Stopped {
            return Quit::Stopped;
        }
        let calls = self.snapshot().calls;
        if !confirmed && !calls.is_empty() {
            return Quit::ConfirmationRequired;
        }
        self.finish_calls();
        self.state = State::Stopped;
        for id in self.ringing.drain() {
            self.native.dismiss(&id)
        }
        self.disconnect();
        self.lock().reset(self.desktop.platform());
        Quit::Stopped
    }
}
impl<
        V: SecureCredentialStore,
        N: DesktopAudioHost + IncomingPresenter + TrayAndLifecycleController,
    > Drop for DesktopHost<V, N>
{
    fn drop(&mut self) {
        if self.state != State::Stopped {
            self.disconnect();
            self.lock().reset(self.desktop.platform());
        }
        OWNED.store(false, Ordering::Release);
    }
}
