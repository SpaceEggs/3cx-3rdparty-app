use crate::vault::Shared;
mod live;
use audio_engine::AudioIo;
use core_account::{
    parse_official_qr, parse_with_tunnel_default, PreviewId, SecretString, StagedImport,
    VerifiedProvisioning, MAX_SIZE,
};
use core_media::{AudioDeviceManager, Route};
use core_model::{AccountId, CallHistoryItem, Platform};
use core_nshm_bridge::{AudioRoute, UiCommand, UiResponse};
use host_desktop::SecureCredentialStore;
use host_desktop::{
    Backend, Desktop, DesktopHost, HostError, NativeAdapter, PreparedSource, Quit, SystemVault,
};
pub use live::LiveTransportConfig;
use live::{Connection, Link, PresenceLink};
use secure_store::{write_private_atomic, PersistentDesktop};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    time::Duration,
};
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProvisioningLinkError {
    InvalidUrl,
    Network,
    Redirect,
    HttpStatus(u16),
    InvalidPayload,
    InvalidConfig,
    HostMismatch,
    Unavailable,
    Stage,
}
impl ProvisioningLinkError {
    pub fn code(&self) -> String {
        match self {
            Self::InvalidUrl => "link.invalid_url".to_owned(),
            Self::Network => "link.network".to_owned(),
            Self::Redirect => "link.redirect".to_owned(),
            Self::HttpStatus(code) => format!("link.http.{code}"),
            Self::InvalidPayload => "link.invalid_payload".to_owned(),
            Self::InvalidConfig => "link.invalid_config".to_owned(),
            Self::HostMismatch => "link.host_mismatch".to_owned(),
            Self::Unavailable => "host.unavailable".to_owned(),
            Self::Stage => "link.stage".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleError {
    InvalidRequest,
    RevisionGap,
    Unavailable,
    Storage,
    Source,
    AlreadyRunning,
    Stopped,
    Verification,
}
impl std::fmt::Display for ModuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ModuleError {}
impl From<HostError> for ModuleError {
    fn from(e: HostError) -> Self {
        match e {
            HostError::AlreadyRunning => Self::AlreadyRunning,
            HostError::Storage => Self::Storage,
            HostError::Stopped => Self::Stopped,
            HostError::Source | HostError::TooLarge | HostError::Expired => Self::Source,
            _ => Self::Unavailable,
        }
    }
}
type Result<T> = std::result::Result<T, ModuleError>;
use ModuleError::*;

/// Issuance metadata must be obtained independently of the untrusted scan.
pub struct QrGrant {
    pub expected: SecretString,
    pub expires_at_utc: u64,
    pub config: Zeroizing<Vec<u8>>,
}
/// Trusted native callbacks only. Verification must check identity and the
/// deployment's authenticated transport. No JSON flag can approve a preview.
pub trait NativeServices: Send + Sync + 'static {
    fn verify(&self, _: &StagedImport) -> bool {
        false
    }
    fn qr_grant(&self, _: &str) -> Option<QrGrant> {
        None
    }
    fn microphone(&self) -> Option<Box<dyn AudioIo>> {
        None
    }
}

type Host = DesktopHost<PersistentDesktop<Shared>, NativeAdapter>;
struct Control {
    host: Host,
    devices: AudioDeviceManager,
    report: Option<String>,
    stopped: bool,
    _lease: File,
    effects: mpsc::Receiver<core_call::Effect>,
    live: Option<Link>,
    presence: Option<PresenceLink>,
    reconnecting: bool,
    reconnect_attempts: u32,
    reconnect_wake: Option<mpsc::Sender<()>>,
    certificate_invalid: bool,
}
impl Control {
    fn persist(&self) -> Result<()> {
        let ui = self.host.snapshot();
        if let Some(account) = ui.account {
            let id = account.account_id;
            let snapshot = self.host.export_history(&id)?;
            let sidebar = (ui.avatar, ui.recordings_permitted || ui.recordings_hint);
            self.host
                .vault()
                .checkpoint_workspace(&id, &snapshot, &sidebar)?;
        }
        Ok(())
    }
}
pub struct SoftphoneDesktopRuntime {
    control: Arc<Mutex<Control>>,
    config: Option<Arc<LiveTransportConfig>>,
    services: Arc<dyn NativeServices>,
    testing: Arc<AtomicBool>,
    dir: PathBuf,
}
impl SoftphoneDesktopRuntime {
    pub fn new(
        dir: &Path,
        desktop: Desktop,
        vault: impl SystemVault + Send + 'static,
        native: NativeAdapter,
        services: Arc<dyn NativeServices>,
    ) -> Result<Self> {
        Self::new_with_transport(dir, desktop, vault, native, services, None)
    }
    pub fn new_with_transport(
        dir: &Path,
        desktop: Desktop,
        vault: impl SystemVault + Send + 'static,
        native: NativeAdapter,
        services: Arc<dyn NativeServices>,
        config: Option<LiveTransportConfig>,
    ) -> Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir).map_err(|_| Storage)?;
        let dir = dir.canonicalize().map_err(|_| Storage)?;
        let mut open = OpenOptions::new();
        open.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        let lease = open.open(dir.join(".control.lock")).map_err(|_| Storage)?;
        lease.try_lock().map_err(|_| AlreadyRunning)?;
        let (platform, backend) = match desktop {
            Desktop::MacOs => (Platform::MacOs, Backend::Keychain),
            Desktop::Windows => (Platform::Windows, Backend::CredentialManager),
        };
        let digest = Sha256::digest(dir.as_os_str().as_encoded_bytes());
        let namespace = format!(
            "{:032x}{:032x}",
            u128::from_be_bytes(digest[..16].try_into().unwrap()),
            u128::from_be_bytes(digest[16..].try_into().unwrap())
        );
        let persistent = PersistentDesktop::new(
            &dir,
            &namespace,
            Shared(Arc::new(Mutex::new(Box::new(vault)))),
            backend,
        )?;
        let (tx, effects) = mpsc::channel();
        let native = if config.is_some() {
            native.observe_calls(tx)
        } else {
            native
        };
        let host = DesktopHost::new(desktop, persistent, native)?;
        let runtime = Self {
            control: Arc::new(Mutex::new(Control {
                host,
                devices: AudioDeviceManager::new(platform),
                report: None,
                stopped: false,
                _lease: lease,
                effects,
                live: None,
                presence: None,
                reconnecting: false,
                reconnect_attempts: 0,
                reconnect_wake: None,
                certificate_invalid: false,
            })),
            config: config.map(Arc::new),
            services,
            testing: Arc::default(),
            dir,
        };
        runtime.hydrate_active_account()?;
        Ok(runtime)
    }
    fn lock(&self) -> Result<MutexGuard<'_, Control>> {
        let control = self.control.lock().map_err(|_| Unavailable)?;
        if control.stopped {
            return Err(Stopped);
        }
        Ok(control)
    }
    pub fn hydrate_active_account(&self) -> Result<bool> {
        let mut c = self.lock()?;
        if c.host.snapshot().account.is_some() {
            return Ok(true);
        }
        if let Some(hydrated) = c.host.vault().hydrate_all()? {
            let active = hydrated.active.or_else(|| {
                hydrated
                    .accounts
                    .first()
                    .map(|(state, _)| state.account_id.clone())
            });
            let active_entry = active.as_ref().and_then(|id| {
                hydrated
                    .accounts
                    .iter()
                    .find(|(state, _)| &state.account_id == id)
                    .cloned()
            });
            let resumed = if let (Some(config), Some((state, guid))) = (&self.config, active_entry)
            {
                let credential = c.host.vault().load(&state.account_id)?.ok_or(Storage)?;
                credential
                    .transport_account(state.preview.clone(), guid)?
                    .map(|account| Connection::start(config, account))
                    .transpose()?
            } else {
                None
            };
            c.host
                .restore_desktop_accounts(hydrated.accounts, active.clone(), hydrated.history)?;
            if let Some(id) = active {
                c.host
                    .restore_sidebar(&id, hydrated.sidebar.0, hydrated.sidebar.1)?;
            }
            if let Some(conn) = resumed {
                self.attach(&mut c, conn)?;
            }
            return Ok(true);
        }
        Ok(false)
    }
    fn start_active_connection(&self, c: &mut Control) -> Result<()> {
        let Some(config) = &self.config else {
            return Ok(());
        };
        let Some(active) = c.host.snapshot().account else {
            return Ok(());
        };
        let credential = c.host.vault().load(&active.account_id)?.ok_or(Storage)?;
        let Some(account) =
            credential.transport_account(active.preview.clone(), c.host.active_ext_guid())?
        else {
            return Ok(());
        };
        let conn = Connection::start(config, account)?;
        self.attach(c, conn)
    }
    pub fn persist_active_history(&self) -> Result<()> {
        self.lock()?.persist()
    }

    /// Called only by the authenticated native history worker, never by NSH.
    pub fn commit_history_page(
        &self,
        id: &AccountId,
        expected: Option<&str>,
        next: Option<String>,
        rows: Vec<CallHistoryItem>,
    ) -> Result<()> {
        let mut c = self.lock()?;
        let generation = c.host.generation();
        c.host
            .commit_history_page(generation, id, expected, next, rows)?;
        c.persist()
    }
    pub fn import_file_handle(&self, bytes: Vec<u8>) -> Result<String> {
        let bytes = Zeroizing::new(bytes);
        if bytes.len() > MAX_SIZE {
            return Err(Source);
        }
        let generation = self.lock()?.host.generation();
        let staged = parse_with_tunnel_default(&bytes, std::num::NonZeroU16::new(5090))
            .map_err(|_| Source)?;
        self.stage(generation, staged)
    }
    pub fn import_provisioning_url(&self, raw_url: &str) -> Result<String> {
        self.import_provisioning_url_detailed(raw_url)
            .map_err(|e| match e {
                ProvisioningLinkError::Unavailable => Unavailable,
                _ => Source,
            })
    }
    pub fn import_provisioning_url_detailed(
        &self,
        raw_url: &str,
    ) -> std::result::Result<String, ProvisioningLinkError> {
        use ProvisioningLinkError::*;
        let generation = self.lock().map_err(|_| Unavailable)?.host.generation();
        let (url_host, bytes) = net_runtime::myphone::fetch_provisioning_config_detailed(raw_url)
            .map_err(|e| {
            use net_runtime::myphone::ProvisioningFetchError as F;
            match e {
                F::InvalidUrl => InvalidUrl,
                F::Network => Network,
                F::Redirect => Redirect,
                F::Status(code) => HttpStatus(code),
                F::InvalidPayload => InvalidPayload,
            }
        })?;
        let staged = parse_with_tunnel_default(&bytes, std::num::NonZeroU16::new(5090))
            .map_err(|_| InvalidConfig)?;
        let host_matches = staged.preview().pbx_host.eq_ignore_ascii_case(&url_host)
            || staged
                .settings()
                .local_addr
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&url_host))
            || staged
                .settings()
                .myphone_server
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&url_host));
        if !host_matches {
            return Err(HostMismatch);
        }
        self.stage(generation, staged).map_err(|_| Stage)
    }
    pub fn import_qr_handle(&self, qr: &str) -> Result<String> {
        if qr.len() > MAX_SIZE {
            return Err(Source);
        }
        let generation = self.lock()?.host.generation();
        let grant = self.services.qr_grant(qr).ok_or(Source)?;
        if grant.config.len() > MAX_SIZE {
            return Err(Source);
        }
        let staged = parse_official_qr(
            qr,
            VerifiedProvisioning {
                url: grant.expected.expose_secret(),
                expires_at_utc: grant.expires_at_utc,
                config: &grant.config,
            },
        )
        .map_err(|_| Source)?;
        self.stage(generation, staged)
    }
    fn stage(&self, generation: u64, staged: StagedImport) -> Result<String> {
        self.lock()?
            .host
            .stage(generation, PreparedSource::from_staged(staged))
            .map_err(Into::into)
    }
    // Never hold the existing call's control lock while registering a candidate.
    // Revalidate the preview and account generation after the network round trip.
    fn verify<'a>(&'a self, c: MutexGuard<'a, Control>, id: &PreviewId)
        -> Result<(MutexGuard<'a, Control>, Option<Connection>)> {
        let snapshot = c.host.snapshot();
        if !snapshot.preview.is_some_and(|p| &p.preview_id == id) {
            return Ok((c, None)); // replay of a previously completed request
        }
        if !snapshot.calls.is_empty() { return Err(Verification); }
        let generation = c.host.generation();
        let account = c.host.verification_job(id, StagedImport::transport_copy)?;
        drop(c);
        let mut pending = None;
        let verified = if let Some(config) = &self.config {
            let conn = Connection::start(config, account)?;
            conn.wait_registered()?;
            pending = Some(conn);
            true
        } else {
            self.services.verify(&account)
        };
        let c = self.lock()?;
        if !c.host.snapshot().calls.is_empty() { return Err(Verification); }
        c.host.verified(generation, id, verified).map_err(|_| Verification)?;
        Ok((c, pending))
    }
    pub fn verify_preview_and_commit(&self, command: UiCommand) -> Result<UiResponse> {
        if !matches!(command, UiCommand::CommitImport { .. }) {
            return Err(InvalidRequest);
        }
        self.dispatch(command)
    }
    fn dispatch(&self, command: UiCommand) -> Result<UiResponse> {
        let c = self.lock()?;
        if let UiCommand::GetRecordingTranscript { recording_id, .. } = &command {
            let numeric = recording_id
                .trim()
                .strip_prefix("rec-")
                .unwrap_or(recording_id.trim())
                .parse::<i32>()
                .ok();
            if let (Some(id), Some(presence)) = (numeric, &c.presence) {
                presence.fetch_transcription(id);
            }
            return Ok(UiResponse::Ok {});
        }
        let (mut c, pending) = if let UiCommand::CommitImport { preview_id, .. } = &command {
            self.verify(c, preview_id)?
        } else {
            (c, None)
        };
        let presence_cmd = match &command {
            UiCommand::SetPresence { profile, .. } => Some(*profile),
            _ => None,
        };
        let sync_history_cmd = matches!(
            &command,
            UiCommand::ListHistory {
                cursor: None,
                query: None,
                ..
            }
        );
        let wake_snapshot = matches!(&command, UiCommand::GetSnapshot {});
        if matches!(
            &command,
            UiCommand::SwitchAccount { .. }
                | UiCommand::RemoveAccount { .. }
                | UiCommand::CommitImport { .. }
        ) {
            let _ = c.persist();
        }
        let generation = c.host.generation();
        let response = c.host.dispatch(command)?;
        if wake_snapshot
            && c.live.is_none()
            && !c.certificate_invalid
            && !c.stopped
            && c.host.snapshot().account.is_some()
        {
            if let Some(tx) = &c.reconnect_wake {
                let _ = tx.send(());
            } else if let Some(cfg) = self.config.clone() {
                live::schedule_reconnect(self.control.clone(), cfg, generation, &mut c);
            }
        }
        if sync_history_cmd {
            if let Some(p) = &c.presence {
                p.sync_history();
            }
        }
        if let Some(profile) = presence_cmd {
            if matches!(response, UiResponse::Ok {}) {
                if let Some(p) = &c.presence {
                    p.set(profile);
                } else if self.config.is_some() {
                    let _ = c.host.action_failed(
                        generation,
                        "PresenceTokenMissing",
                        "请重新导入最新的 .3cxconfig 配置文件以启用 3CX 后台状态同步",
                        false,
                    );
                }
            }
        }
        if generation != c.host.generation() {
            c.report = None;
            c.devices.select_route(Route::Default);
            c.reconnecting = false;
            c.reconnect_attempts = 0;
            c.reconnect_wake = None;
            c.certificate_invalid = false;
            if let Some(p) = c.presence.take() {
                p.shutdown();
            }
            if let Some(link) = c.live.take() {
                let _ = link.session.shutdown();
            }
            if let Some(conn) = pending {
                self.attach(&mut c, conn)?;
                c.apply_update(net_runtime::SessionUpdate::Registered)?;
            } else if let Some(active) = c.host.snapshot().account {
                if let Ok(Some((history, sidebar))) =
                    c.host.vault().load_workspace(&active.account_id)
                {
                    c.host
                        .restore_sidebar(&active.account_id, sidebar.0, sidebar.1)?;
                    if let Some(snapshot) = history.export_account(&active.account_id) {
                        let _ = c.host.restore_history_if_missing(
                            c.host.generation(),
                            &active.account_id,
                            snapshot,
                        );
                    }
                }
                self.start_active_connection(&mut c)?;
            }
        }
        c.forward()?;
        match &response {
            UiResponse::Diagnostics { json } => c.report = Some(json.clone()),
            UiResponse::DiagnosticScopePreview { .. } => c.report = None,
            _ => {}
        }
        Ok(response)
    }
    pub fn dispatch_ui_json(&self, json: &str) -> String {
        let run = || {
            if json.len() > MAX_SIZE {
                return Err(InvalidRequest);
            }
            let cmd = serde_json::from_str(json).map_err(|_| InvalidRequest)?;
            let response = self.dispatch(cmd)?;
            serde_json::to_string(&response).map_err(|_| Unavailable)
        };
        run().unwrap_or_else(|e|serde_json::json!({"type":"error","error":{"code":e.to_string(),"user_action":"Check the local service","diag_id":"host","retryable":false}}).to_string())
    }
    pub fn subscribe_events(&self) -> Result<mpsc::Receiver<()>> {
        Ok(self.lock()?.host.subscribe_events())
    }
    pub fn events_since(&self, revision: u64) -> Result<String> {
        let events = self
            .lock()?
            .host
            .events_since(revision)
            .map_err(|_| RevisionGap)?;
        serde_json::to_string(&events).map_err(|_| Unavailable)
    }
    /// Only resolve IDs from the active account's visible mailbox or recordings.
    pub fn request_media(
        &self,
        account: &str,
        item: &str,
        owner: std::sync::Weak<()>,
    ) -> Result<mpsc::Receiver<Vec<u8>>> {
        let c = self.lock()?;
        let snapshot = c.host.snapshot();
        if snapshot.account.as_ref().map(|a| a.account_id.0.as_str()) != Some(account)
            || !snapshot.calls.is_empty()
        {
            return Err(InvalidRequest);
        }
        let recording = item.starts_with("rec-");
        let allowed = if recording {
            snapshot.recordings_permitted && snapshot.recordings.iter().any(|r| r.id == item)
        } else {
            snapshot.voicemails.iter().any(|v| v.id == item)
        };
        if !allowed {
            return Err(InvalidRequest);
        }
        let id = item
            .strip_prefix("rec-")
            .unwrap_or(item)
            .parse::<i32>()
            .map_err(|_| InvalidRequest)?;
        Ok(c.presence
            .as_ref()
            .ok_or(Unavailable)?
            .media(recording, id, owner))
    }

    pub fn test_microphone(&self) -> bool {
        if self.lock().is_err() || self.testing.swap(true, Ordering::AcqRel) {
            return false;
        }
        let services = self.services.clone();
        let flag = self.testing.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let work = move || {
            let test = || {
                let mut io = services.microphone()?;
                let mut samples = Zeroizing::new(vec![0; io.format().block_len().ok()?]);
                if !io.available() {
                    return None;
                }
                io.capture(&mut samples).ok()?;
                Some(())
            };
            let ok = test().is_some();
            flag.store(false, Ordering::Release);
            let _ = tx.send(ok);
        };
        if std::thread::Builder::new().spawn(work).is_err() {
            self.testing.store(false, Ordering::Release);
            return false;
        }
        rx.recv_timeout(Duration::from_millis(500)).unwrap_or(false)
    }
    pub fn choose_output(&self, route: Option<AudioRoute>) -> Option<AudioRoute> {
        let route = route?;
        let local = match &route {
            AudioRoute::Default => Route::Default,
            AudioRoute::Speaker => Route::Speaker,
            AudioRoute::Bluetooth => Route::Bluetooth,
            AudioRoute::Earpiece => Route::Earpiece,
            AudioRoute::DesktopDevice(id)
                if id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()) =>
            {
                Route::DesktopDevice(id.clone())
            }
            _ => return None,
        };
        let mut c = self.lock().ok()?;
        if let Some(link) = &c.live {
            link.session
                .send(net_runtime::SessionCommand::SelectRoute(local.clone()))
                .ok()?;
        }
        c.devices.select_route(local);
        Some(route)
    }
    pub fn save_diagnostics(&self, target: &Path, json: &str) -> Result<bool> {
        let mut c = self.lock()?;
        if json.len() > MAX_SIZE || c.report.as_deref() != Some(json) {
            return Err(InvalidRequest);
        }
        let value: serde_json::Value = serde_json::from_str(json).map_err(|_| InvalidRequest)?;
        let lower = json.to_ascii_lowercase();
        if !value.is_object()
            || [
                "authpass",
                "tunnelpass",
                "authid",
                "<tconfig",
                "private key",
                "bearer ",
                "provlink",
                "refreshtoken",
            ]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            return Err(InvalidRequest);
        }
        let parent = target
            .parent()
            .ok_or(Storage)?
            .canonicalize()
            .map_err(|_| Storage)?;
        if parent.starts_with(&self.dir) || target.extension().is_none_or(|e| e != "json") {
            return Err(InvalidRequest);
        }
        write_private_atomic(target, json.as_bytes()).map_err(|_| Storage)?;
        c.report = None;
        Ok(true)
    }
    pub fn quit(&self, force: bool) -> Result<bool> {
        let mut c = self.control.lock().map_err(|_| Unavailable)?;
        if c.stopped {
            return Ok(true);
        }
        if !force && !c.host.snapshot().calls.is_empty() {
            return Ok(false);
        }
        c.host.finish_calls();
        c.forward()?;
        c.reconnecting = false;
        c.reconnect_wake = None;
        if let Some(p) = c.presence.take() {
            p.shutdown();
        }
        if let Some(link) = c.live.take() {
            link.session.shutdown().map_err(|_| Unavailable)?;
        }
        c.persist()?;
        c.stopped = c.host.quit(force) == Quit::Stopped;
        c.report = None;
        Ok(c.stopped)
    }
}

#[cfg(test)]
static TEST_HOST: Mutex<()> = Mutex::new(());
#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySystemVault;
    use audio_engine::{resample::Format, LoopbackAudioIo};
    use host_desktop::Permission;
    use std::sync::atomic::AtomicU64;

    static NEXT_DIR: AtomicU64 = AtomicU64::new(1);
    fn temp_dir(label: &str) -> PathBuf {
        let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "softphone-rt-test-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    struct TestServices {
        mic_ok: Arc<AtomicBool>,
    }
    impl NativeServices for TestServices {
        fn microphone(&self) -> Option<Box<dyn AudioIo>> {
            let mut io = LoopbackAudioIo::new(Format::MONO_8K).ok()?;
            io.set_available(self.mic_ok.load(Ordering::Relaxed));
            Some(Box::new(io))
        }
    }

    fn adapter() -> NativeAdapter {
        NativeAdapter::new(|| Permission::Granted, |_| {})
    }

    #[test]
    fn single_instance_lock_mic_output_and_diagnostics_guard() {
        let _guard = TEST_HOST.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("guard");
        let export_dir = temp_dir("export");
        fs::create_dir_all(&export_dir).unwrap();
        let mic_ok = Arc::new(AtomicBool::new(true));
        let rt = SoftphoneDesktopRuntime::new(
            &dir,
            Desktop::MacOs,
            MemorySystemVault::default(),
            adapter(),
            Arc::new(TestServices {
                mic_ok: mic_ok.clone(),
            }),
        )
        .unwrap();

        // Second runtime on same data directory must fail with AlreadyRunning.
        assert!(matches!(
            SoftphoneDesktopRuntime::new(
                &dir,
                Desktop::MacOs,
                MemorySystemVault::default(),
                adapter(),
                Arc::new(TestServices {
                    mic_ok: mic_ok.clone(),
                }),
            ),
            Err(ModuleError::AlreadyRunning)
        ));

        // Snapshot dispatch + events_since revision check.
        let snap_raw = rt.dispatch_ui_json(r#"{"type":"getSnapshot"}"#);
        let snap: UiResponse = serde_json::from_str(&snap_raw).unwrap();
        assert!(matches!(snap, UiResponse::Snapshot { .. }));
        assert_eq!(rt.events_since(0).unwrap(), "[]");

        // Microphone check succeeds with available device and fails when unavailable.
        assert!(rt.test_microphone());
        mic_ok.store(false, Ordering::Relaxed);
        assert!(!rt.test_microphone());
        mic_ok.store(true, Ordering::Relaxed);

        // Output route validation accepts standard and 32-hex IDs, rejects bad IDs.
        assert_eq!(
            rt.choose_output(Some(AudioRoute::Speaker)),
            Some(AudioRoute::Speaker)
        );
        assert_eq!(
            rt.choose_output(Some(AudioRoute::DesktopDevice("a".repeat(32)))),
            Some(AudioRoute::DesktopDevice("a".repeat(32)))
        );
        assert_eq!(
            rt.choose_output(Some(AudioRoute::DesktopDevice("../bad".into()))),
            None
        );

        // Forged diagnostics JSON (not issued by engine) must be rejected.
        let out_file = export_dir.join("diag.json");
        assert_eq!(
            rt.save_diagnostics(&out_file, r#"{"forged":true}"#),
            Err(ModuleError::InvalidRequest)
        );

        // Genuine engine diagnostics: preview -> export -> save outside data dir succeeds once.
        let preview_raw = rt.dispatch_ui_json(r#"{"type":"previewDiagnostics"}"#);
        let preview: UiResponse = serde_json::from_str(&preview_raw).unwrap();
        assert!(matches!(preview, UiResponse::DiagnosticScopePreview { .. }));

        let export_raw = rt.dispatch_ui_json(r#"{"type":"exportDiagnostics"}"#);
        let UiResponse::Diagnostics { json } = serde_json::from_str(&export_raw).unwrap() else {
            panic!("expected diagnostics response");
        };

        // Saving inside the private app data dir or non-.json extension is rejected.
        assert_eq!(
            rt.save_diagnostics(&dir.join("leak.json"), &json),
            Err(ModuleError::InvalidRequest)
        );
        assert_eq!(
            rt.save_diagnostics(&export_dir.join("diag.txt"), &json),
            Err(ModuleError::InvalidRequest)
        );
        assert_eq!(rt.save_diagnostics(&out_file, &json), Ok(true));
        // Second save of consumed report must fail until re-exported.
        assert_eq!(
            rt.save_diagnostics(&out_file, &json),
            Err(ModuleError::InvalidRequest)
        );

        assert_eq!(rt.quit(false), Ok(true));
        assert_eq!(rt.events_since(0), Err(ModuleError::Stopped));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&export_dir);
    }

    #[test]
    fn pending_registration_allows_control_and_honors_cancellation() {
        let _guard = TEST_HOST.lock().unwrap_or_else(|e| e.into_inner());
        struct Delayed(mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>);
        impl NativeServices for Delayed {
            fn verify(&self, _: &StagedImport) -> bool {
                self.0.send(()).unwrap();
                self.1.lock().unwrap().recv_timeout(Duration::from_secs(5)).is_ok()
            }
        }
        let (started, waiting) = mpsc::channel();
        let (resume, pause) = mpsc::channel();
        let dir = temp_dir("cancel-registration");
        let rt = Arc::new(SoftphoneDesktopRuntime::new(
            &dir,
            Desktop::MacOs,
            MemorySystemVault::default(),
            adapter(),
            Arc::new(Delayed(started, Mutex::new(pause))),
        ).unwrap());
        let xml = b"<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>333</Extension><EXTGUID>guid-333</EXTGUID><AuthID>fixture-id</AuthID><AuthPass>fixture-pass</AuthPass><PBXPublicAddr>pbx.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>";
        let handle = rt.import_file_handle(xml.to_vec()).unwrap();
        let preview = rt.dispatch_ui_json(&serde_json::json!({
            "type":"previewImport","request_id":"preview","source_handle":handle
        }).to_string());
        let UiResponse::AccountPreview { import } = serde_json::from_str(&preview).unwrap() else {
            panic!("missing preview");
        };
        let commit = serde_json::json!({
            "type":"commitImport","request_id":"commit","preview_id":import.preview_id,
            "options":{"confirm_extension_identity":false,"replace":null}
        }).to_string();
        let worker = rt.clone();
        let job = std::thread::spawn(move || worker.dispatch_ui_json(&commit));
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(rt.control.try_lock().is_ok(), "call-control lock held during verification");
        rt.dispatch_ui_json(&serde_json::json!({
            "type":"cancelPreview","request_id":"cancel","preview_id":import.preview_id
        }).to_string());
        resume.send(()).unwrap();
        let result: UiResponse = serde_json::from_str(&job.join().unwrap()).unwrap();
        assert!(matches!(result, UiResponse::Error { .. }));
        let snapshot = rt.lock().unwrap().host.snapshot();
        assert!(snapshot.preview.is_none() && snapshot.account.is_none());
        rt.quit(false).unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn multi_account_add_switch_and_remove_runtime() {
        let _guard = TEST_HOST.lock().unwrap_or_else(|e| e.into_inner());
        struct Verify;
        impl NativeServices for Verify {
            fn verify(&self, _: &StagedImport) -> bool {
                true
            }
        }
        let dir = temp_dir("multi-account");
        let vault = Shared(Arc::new(Mutex::new(Box::new(MemorySystemVault::default()))));
        let open = || {
            SoftphoneDesktopRuntime::new(
                &dir,
                Desktop::MacOs,
                vault.clone(),
                adapter(),
                Arc::new(Verify),
            )
            .unwrap()
        };
        let rt = open();
        let xml = |ext: u16| {
            format!("<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>{ext}</Extension><EXTGUID>guid-{ext}</EXTGUID><AuthID>fixture-id</AuthID><AuthPass>fixture-pass</AuthPass><PBXPublicAddr>pbx.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>")
        };
        let add = |ext: u16, add_account: bool, tag: &str| -> String {
            let handle = rt.import_file_handle(xml(ext).into_bytes()).unwrap();
            let preview_raw = rt.dispatch_ui_json(
                &serde_json::json!({"type":"previewImport","request_id":format!("preview-{tag}"),"source_handle":handle}).to_string(),
            );
            let preview: UiResponse = serde_json::from_str(&preview_raw).unwrap();
            let UiResponse::AccountPreview { import } = preview else {
                panic!("preview rejected: {preview_raw}");
            };
            let commit_raw = rt.dispatch_ui_json(
                &serde_json::json!({"type":"commitImport","request_id":format!("commit-{tag}"),"preview_id":import.preview_id,"options":{"confirm_extension_identity":false,"replace":null,"add_account":add_account}}).to_string(),
            );
            let commit: UiResponse = serde_json::from_str(&commit_raw).unwrap();
            let UiResponse::AccountState { account } = commit else {
                panic!("commit rejected: {commit_raw}");
            };
            assert_eq!(account.preview.extension, ext.to_string());
            account.account_id.0
        };
        let first = add(205, false, "one");
        {
            let c = rt.lock().unwrap();
            let id = AccountId(first.clone());
            c.host
                .restore_sidebar(&id, Some("cached-avatar".into()), false)
                .unwrap();
            c.host
                .sync_recordings(c.host.generation(), &id, true, vec![])
                .unwrap();
        }
        let second = add(206, true, "two");
        assert_ne!(first, second);
        let raw = rt.dispatch_ui_json(r#"{"type":"getSnapshot"}"#);
        let UiResponse::Snapshot { snapshot } = serde_json::from_str(&raw).unwrap() else {
            panic!();
        };
        assert_eq!(snapshot.accounts.len(), 2);
        assert!(snapshot.avatar.is_none() && !snapshot.recordings_hint);
        assert_eq!(snapshot.account.unwrap().account_id.0, second);
        assert_eq!(snapshot.accounts.iter().filter(|a| a.active).count(), 1);
        let switched = rt.dispatch_ui_json(
            &serde_json::json!({"type":"switchAccount","request_id":"switch-one","account_id":first}).to_string(),
        );
        let UiResponse::AccountState { account } = serde_json::from_str(&switched).unwrap() else {
            panic!("switch rejected: {switched}");
        };
        assert_eq!(account.account_id.0, first);
        let raw = rt.dispatch_ui_json(r#"{"type":"getSnapshot"}"#);
        let UiResponse::Snapshot { snapshot } = serde_json::from_str(&raw).unwrap() else {
            panic!();
        };
        assert_eq!(snapshot.accounts.len(), 2);
        assert_eq!(snapshot.account.unwrap().account_id.0, first);
        assert_eq!(snapshot.accounts.iter().filter(|a| a.active).count(), 1);
        assert_eq!(snapshot.avatar.as_deref(), Some("cached-avatar"));
        assert!(snapshot.recordings_hint && !snapshot.recordings_permitted);
        assert_eq!(rt.quit(true), Ok(true));
        drop(rt);
        let rt = open();
        let raw = rt.dispatch_ui_json(r#"{"type":"getSnapshot"}"#);
        let UiResponse::Snapshot { snapshot } = serde_json::from_str(&raw).unwrap() else {
            panic!()
        };
        assert_eq!(snapshot.avatar.as_deref(), Some("cached-avatar"));
        assert!(snapshot.recordings_hint && !snapshot.recordings_permitted);
        assert!(snapshot.recordings.is_empty());
        {
            let c = rt.lock().unwrap();
            c.host
                .sync_recordings(
                    c.host.generation(),
                    &AccountId(first.clone()),
                    false,
                    vec![],
                )
                .unwrap();
            assert!(!c.host.snapshot().recordings_hint);
        }
        let removed = rt.dispatch_ui_json(
            &serde_json::json!({"type":"removeAccount","request_id":"remove-one","account_id":first}).to_string(),
        );
        let removed: UiResponse = serde_json::from_str(&removed).unwrap();
        assert!(matches!(removed, UiResponse::Ok {}));
        let raw = rt.dispatch_ui_json(r#"{"type":"getSnapshot"}"#);
        let UiResponse::Snapshot { snapshot } = serde_json::from_str(&raw).unwrap() else {
            panic!();
        };
        assert_eq!(snapshot.accounts.len(), 1);
        assert_eq!(snapshot.account.unwrap().account_id.0, second);
        assert_eq!(rt.quit(true), Ok(true));
        let _ = fs::remove_dir_all(&dir);
    }
}
