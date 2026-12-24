use super::*;
use core_call::{Effect, Incoming, Input};
use core_model::{
    CallDirection, CallId, MediaState, NetworkKind, PresenceProfile, RegistrationState, TunnelState,
};
use net_runtime::{
    myphone::{BootstrapResult, MyPhoneClient, MyPhoneError},
    session::EndReason,
    Identity, LiveSession, SessionCommand as Command, SessionUpdate as Update,
};
use std::collections::HashMap;

/// Native deployment material. Never serialized or exposed to the UI.
pub struct LiveTransportConfig {
    pub ca_pem: Vec<u8>,
    pub chain_pem: Vec<u8>,
    pub key_pem: Zeroizing<Vec<u8>>,
    pub server_pin: Option<[u8; 32]>,
    pub live_audio: bool,
}
pub(super) struct Connection {
    session: LiveSession,
    updates: mpsc::Receiver<Update>,
    myphone: Option<(String, u16, SecretString)>,
}
impl Connection {
    pub(super) fn start(config: &LiveTransportConfig, account: StagedImport) -> Result<Self> {
        let myphone = account.secrets().refresh_token.as_ref().map(|rt| {
            let host = account
                .settings()
                .myphone_server
                .clone()
                .unwrap_or_else(|| account.preview().pbx_host.clone());
            let port = account.settings().myphone_port.map_or(443, |p| p.get());
            (host, port, SecretString::new(rt.expose_secret().to_owned()))
        });
        let identity = Identity::from_pem(
            &config.ca_pem,
            &config.chain_pem,
            &config.key_pem,
            config.server_pin,
        )
        .map_err(|_| Verification)?;
        let (send, updates) = mpsc::channel();
        let session = LiveSession::start(account, identity, config.live_audio, move |update| {
            let _ = send.send(update);
        })
        .map_err(|_| Unavailable)?;
        Ok(Self {
            session,
            updates,
            myphone,
        })
    }
    pub(super) fn wait_registered(&self) -> Result<()> {
        loop {
            match self.updates.recv_timeout(Duration::from_secs(30)) {
                Ok(Update::Connecting) => {}
                Ok(Update::Registered) => return Ok(()),
                _ => return Err(Verification),
            }
        }
    }
}

pub(super) enum Worker {
    Network(LiveSession),
    #[cfg(test)]
    Capture(mpsc::Sender<Command>),
}
impl Worker {
    pub(super) fn send(&self, cmd: Command) -> Result<()> {
        match self {
            Self::Network(session) => session.send(cmd).map_err(|_| Unavailable),
            #[cfg(test)]
            Self::Capture(capture) => capture.send(cmd).map_err(|_| Unavailable),
        }
    }
    pub(super) fn shutdown(self) -> Result<()> {
        match self {
            Self::Network(session) => session.shutdown().map_err(|_| Unavailable),
            #[cfg(test)]
            Self::Capture(_) => Ok(()),
        }
    }
}
pub(super) struct Link {
    pub(super) session: Worker,
    incoming: HashMap<CallId, String>,
    hold: HashMap<CallId, (u64, bool)>,
    refer: HashMap<CallId, u64>,
}
impl Link {
    fn wire(&self, id: &CallId) -> String {
        self.incoming
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.0.clone())
    }
    fn local(&self, id: String) -> CallId {
        self.incoming
            .iter()
            .find(|(_, wire)| **wire == id)
            .map(|(local, _)| local.clone())
            .unwrap_or(CallId(id))
    }
    fn send(&mut self, e: Effect) -> Result<()> {
        let command = match e {
            Effect::Invite(id, target) => Command::Dial {
                call_id: id.0,
                target,
            },
            Effect::Answer(id) => Command::Answer {
                call_id: self.wire(&id),
            },
            Effect::Reject(id, code) => Command::Reject {
                call_id: self.wire(&id),
                code,
            },
            Effect::Busy(call_id, code) => Command::Reject { call_id, code },
            Effect::Cancel(id) | Effect::Bye(id) => Command::Hangup {
                call_id: self.wire(&id),
            },
            Effect::Microphone(id, enabled) => Command::SetMute {
                call_id: self.wire(&id),
                muted: !enabled,
            },
            Effect::Renegotiate(id, held, seq) => {
                let call_id = self.wire(&id);
                self.hold.insert(id, (seq, held));
                Command::SetHold { call_id, held }
            }
            Effect::Refer(id, target, seq) => {
                let call_id = self.wire(&id);
                self.refer.insert(id, seq);
                Command::BlindTransfer { call_id, target }
            }
            Effect::Replace(orig, consult, seq) => {
                let call_id = self.wire(&orig);
                let consult_call_id = self.wire(&consult);
                self.refer.insert(orig, seq);
                Command::AttendedTransfer {
                    call_id,
                    consult_call_id,
                }
            }
            Effect::Dtmf(id, digit) => Command::SendDtmf {
                call_id: self.wire(&id),
                digit,
            },
            Effect::Route(_, value) => {
                let r: AudioRoute = serde_json::from_str(&value).map_err(|_| InvalidRequest)?;
                Command::SelectRoute(match r {
                    AudioRoute::DesktopDevice(s) => Route::DesktopDevice(s),
                    AudioRoute::Speaker => Route::Speaker,
                    AudioRoute::Bluetooth => Route::Bluetooth,
                    AudioRoute::Earpiece => Route::Earpiece,
                    AudioRoute::Default => Route::Default,
                })
            }
            _ => return Ok(()),
        };
        self.session.send(command)
    }
}
pub(super) enum PresenceCmd {
    Set(PresenceProfile),
    SyncHistory,
    FetchTranscription(i32),
    Media(bool, i32, mpsc::Sender<Vec<u8>>, std::sync::Weak<()>),
    Shutdown,
}
pub(super) struct PresenceLink {
    tx: mpsc::Sender<PresenceCmd>,
    #[cfg(unix)]
    wake: net_runtime::wake::Wake,
}
impl PresenceLink {
    fn send(&self, cmd: PresenceCmd) {
        if self.tx.send(cmd).is_ok() {
            #[cfg(unix)]
            self.wake.notify();
        }
    }
    pub(super) fn set(&self, profile: PresenceProfile) {
        self.send(PresenceCmd::Set(profile));
    }
    pub(super) fn sync_history(&self) {
        self.send(PresenceCmd::SyncHistory);
    }
    pub(super) fn media(
        &self,
        recording: bool,
        id: i32,
        owner: std::sync::Weak<()>,
    ) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        self.send(PresenceCmd::Media(recording, id, tx, owner));
        rx
    }
    pub(super) fn fetch_transcription(&self, id: i32) {
        self.send(PresenceCmd::FetchTranscription(id));
    }
    pub(super) fn shutdown(&self) {
        self.send(PresenceCmd::Shutdown);
    }
}
const RECONNECT_BACKOFF_SECS: [u64; 5] = [5, 10, 20, 40, 60];

fn reconnect_delay(attempt: u32) -> Duration {
    let base = RECONNECT_BACKOFF_SECS[(attempt as usize).min(RECONNECT_BACKOFF_SECS.len() - 1)];
    let jitter_ms = getrandom::u32().unwrap_or(0) as u64 % (base * 200 + 1);
    Duration::from_secs(base) + Duration::from_millis(jitter_ms)
}

pub(super) fn schedule_reconnect(
    control: Arc<Mutex<Control>>,
    config: Arc<LiveTransportConfig>,
    generation: u64,
    c: &mut Control,
) {
    if c.reconnecting || c.stopped || c.certificate_invalid || c.live.is_some() {
        return;
    }
    if c.host.snapshot().account.is_none() {
        return;
    }
    let attempt = c.reconnect_attempts;
    c.reconnect_attempts = c.reconnect_attempts.saturating_add(1);
    let delay = reconnect_delay(attempt);
    let (wake_tx, wake_rx) = mpsc::channel();
    c.reconnecting = true;
    c.reconnect_wake = Some(wake_tx);
    let weak = Arc::downgrade(&control);
    let spawn = std::thread::Builder::new()
        .name("softphone-reconnect".into())
        .spawn(move || {
            let started = std::time::Instant::now();
            match wake_rx.recv_timeout(delay) {
                Ok(()) => {
                    // Enforce a short floor when woken early by foreground refresh.
                    let min_wait = Duration::from_secs(2);
                    if let Some(rem) = min_wait.checked_sub(started.elapsed()) {
                        let _ = wake_rx.recv_timeout(rem);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let Some(control) = weak.upgrade() else {
                return;
            };
            let Ok(mut c) = control.lock() else { return };
            c.reconnecting = false;
            c.reconnect_wake = None;
            if c.stopped
                || c.host.generation() != generation
                || c.live.is_some()
                || c.certificate_invalid
            {
                return;
            }
            let Some(active) = c.host.snapshot().account else {
                return;
            };
            let hydrated = c
                .host
                .vault()
                .hydrate()
                .ok()
                .flatten()
                .and_then(|(state, guid, _)| {
                    if state.account_id != active.account_id {
                        return None;
                    }
                    let cred = c.host.vault().load(&state.account_id).ok().flatten()?;
                    cred.transport_account(state.preview, guid).ok().flatten()
                });
            let Some(account) = hydrated else {
                return;
            };
            match Connection::start(&config, account) {
                Ok(conn) => {
                    if attach_connection(control.clone(), Some(config.clone()), &mut c, conn)
                        .is_err()
                    {
                        schedule_reconnect(control.clone(), config, generation, &mut c);
                    }
                }
                Err(_) => {
                    schedule_reconnect(control.clone(), config, generation, &mut c);
                }
            }
        });
    if spawn.is_err() {
        c.reconnecting = false;
        c.reconnect_wake = None;
    }
}

fn attach_connection(
    control: Arc<Mutex<Control>>,
    config: Option<Arc<LiveTransportConfig>>,
    c: &mut Control,
    connection: Connection,
) -> Result<()> {
    let generation = c.host.generation();
    let Connection {
        session,
        updates,
        myphone,
    } = connection;
    session
        .send(Command::SelectRoute(c.devices.output().clone()))
        .map_err(|_| Unavailable)?;
    c.reconnecting = false;
    c.reconnect_wake = None;
    c.live = Some(Link {
        session: Worker::Network(session),
        incoming: HashMap::new(),
        hold: HashMap::new(),
        refer: HashMap::new(),
    });
    if let Some(old) = c.presence.take() {
        old.shutdown();
    }
    if let Some((host, port, rt)) = myphone {
        let account_meta = c
            .host
            .snapshot()
            .account
            .map(|a| (a.account_id, a.preview.extension));
        let (ptx, prx) = mpsc::channel();
        #[cfg(unix)]
        let (wake, waiter) = net_runtime::wake::pair().map_err(|_| Unavailable)?;
        c.presence = Some(PresenceLink {
            tx: ptx,
            #[cfg(unix)]
            wake,
        });
        let weak = Arc::downgrade(&control);
        let _ = std::thread::Builder::new()
            .name("softphone-presence".into())
            .spawn(move || {
                // Loading macOS system roots invokes security(1). Keep it off the host lock.
                let Ok(client) = MyPhoneClient::new(host, port, rt) else {
                    return;
                };
                run_presence_worker(
                    client,
                    prx,
                    #[cfg(unix)]
                    waiter,
                    weak,
                    generation,
                    account_meta,
                );
            });
    }
    let weak = Arc::downgrade(&control);
    std::thread::Builder::new()
        .name("softphone-updates".into())
        .spawn(move || {
            let mut saw_offline = false;
            for event in updates {
                let is_offline = matches!(event, Update::Offline { .. });
                let Some(control) = weak.upgrade() else { break };
                let Ok(mut c) = control.lock() else { break };
                if c.stopped || c.host.generation() != generation || c.live.is_none() {
                    break;
                }
                if c.apply_update(event).is_err() {
                    let _ = c.offline(false);
                    saw_offline = true;
                    if let Some(cfg) = config.clone() {
                        schedule_reconnect(control.clone(), cfg, generation, &mut c);
                    }
                    break;
                }
                if is_offline {
                    saw_offline = true;
                    if !c.certificate_invalid {
                        if let Some(cfg) = config.clone() {
                            schedule_reconnect(control.clone(), cfg, generation, &mut c);
                        }
                    }
                    break;
                }
            }
            if !saw_offline {
                if let Some(control) = weak.upgrade() {
                    if let Ok(mut c) = control.lock() {
                        if !c.stopped && c.host.generation() == generation && c.live.is_some() {
                            let _ = c.offline(false);
                            if let Some(cfg) = config {
                                schedule_reconnect(control.clone(), cfg, generation, &mut c);
                            }
                        }
                    }
                }
            }
        })
        .map_err(|_| Unavailable)?;
    Ok(())
}

impl SoftphoneDesktopRuntime {
    pub(super) fn attach(&self, c: &mut Control, connection: Connection) -> Result<()> {
        attach_connection(self.control.clone(), self.config.clone(), c, connection)
    }
}
impl Control {
    pub(super) fn forward(&mut self) -> Result<()> {
        let mut checkpoint = false;
        while let Ok(effect) = self.effects.try_recv() {
            if matches!(effect, Effect::Release(..)) {
                checkpoint = true;
            }
            if let Effect::VerifyBridge(orig, consult, seq) = effect {
                self.host.callback(
                    self.host.generation(),
                    Input::BridgeVerified(orig, consult, seq, true),
                )?;
                continue;
            }
            if let Some(link) = &mut self.live {
                link.send(effect)?
            }
        }
        if checkpoint {
            self.persist()?
        }
        Ok(())
    }
    fn offline(&mut self, certificate: bool) -> Result<()> {
        self.live.take();
        self.certificate_invalid = certificate;
        let snapshot = self.host.snapshot();
        for call in snapshot.calls {
            self.host.callback(
                self.host.generation(),
                Input::NetworkFailure(call.summary.call_id),
            )?;
        }
        let mut h = snapshot.health;
        h.generation = self.host.generation();
        h.network = NetworkKind::Offline;
        h.tunnel = TunnelState::Disconnected;
        h.media = MediaState::Unavailable;
        h.registration = if certificate {
            RegistrationState::CertificateInvalid
        } else {
            RegistrationState::Unregistered
        };
        self.host.health(h)?;
        self.forward()
    }
    pub(super) fn apply_update(&mut self, update: Update) -> Result<()> {
        let generation = self.host.generation();
        let link = self.live.as_mut().ok_or(Unavailable)?;
        let snapshot = self.host.snapshot();
        let mut health = snapshot.health;
        health.generation = generation;
        match update {
            Update::Connecting => {
                health.tunnel = TunnelState::Connecting;
                health.registration = RegistrationState::Registering;
                self.host.health(health)?;
            }
            Update::Registered => {
                self.reconnect_attempts = 0;
                self.certificate_invalid = false;
                health.network = NetworkKind::Other;
                health.tunnel = TunnelState::Connected;
                health.registration = RegistrationState::Registered;
                health.media = MediaState::Ready;
                self.host.health(health)?;
            }
            Update::Offline { reason } => {
                return self.offline(matches!(reason, Some(net_runtime::Error::Certificate)))
            }
            Update::IncomingCall {
                call_id,
                remote_uri,
                display,
            } => {
                let account = snapshot.account.ok_or(Unavailable)?.account_id;
                self.host.callback(
                    generation,
                    Input::Incoming(Incoming {
                        account,
                        key: call_id.clone(),
                        dialog_id: Some(call_id.clone()),
                        system_call_id: None,
                        push_call_id: None,
                    }),
                )?;
                if let Some(c) = self.host.snapshot().calls.into_iter().find(|c| {
                    c.summary.direction == CallDirection::Incoming
                        && !snapshot
                            .calls
                            .iter()
                            .any(|old| old.summary.call_id == c.summary.call_id)
                }) {
                    let id = c.summary.call_id;
                    let number = remote_uri
                        .split_once(':')
                        .filter(|(scheme, _)| {
                            scheme.eq_ignore_ascii_case("sip")
                                || scheme.eq_ignore_ascii_case("sips")
                        })
                        .and_then(|(_, rest)| rest.split_once('@'))
                        .and_then(|(n, _)| {
                            core_call::sanitize_target(n.split(';').next().unwrap_or(n)).ok()
                        });
                    let resolved_display = display
                        .filter(|d| {
                            let t = d.trim();
                            !t.is_empty() && number.as_deref() != Some(t)
                        })
                        .or_else(|| {
                            number
                                .as_deref()
                                .and_then(|n| snapshot.peer_names.get(n).cloned())
                        });
                    self.host
                        .caller_identity(generation, &id, resolved_display, number)?;
                    link.incoming.insert(id, call_id);
                }
            }
            Update::CallRinging { call_id } => self.host.callback(
                generation,
                Input::InviteResponse(link.local(call_id), 180, false),
            )?,
            Update::CallConnected { call_id, .. } => {
                let id = link.local(call_id);
                if let Some(c) = snapshot.calls.iter().find(|c| c.summary.call_id == id) {
                    self.host.callback(
                        generation,
                        if c.summary.direction == CallDirection::Incoming {
                            Input::Confirmed(id)
                        } else {
                            Input::InviteResponse(id, 200, false)
                        },
                    )?;
                    health.media = MediaState::Active;
                    self.host.health(health)?;
                }
            }
            Update::CallHeld { call_id, held } => {
                let id = link.local(call_id);
                if let Some((seq, expected)) = link.hold.remove(&id) {
                    self.host.callback(
                        generation,
                        Input::HoldResponse(id, seq, if held == expected { 200 } else { 488 }),
                    )?;
                }
            }
            Update::CallEnded { call_id, reason } => {
                let id = link.local(call_id);
                if let Some(c) = snapshot.calls.iter().find(|c| c.summary.call_id == id) {
                    let input = match reason {
                        EndReason::Rejected(code)
                            if c.summary.direction == CallDirection::Outgoing =>
                        {
                            Input::InviteResponse(id.clone(), code, false)
                        }
                        EndReason::AnsweredElsewhere
                            if c.summary.direction == CallDirection::Incoming
                                && c.summary.phase == core_model::CallPhase::Ringing =>
                        {
                            Input::AnsweredElsewhere(c.summary.account_id.clone(), link.wire(&id))
                        }
                        EndReason::Remote
                            if c.summary.direction == CallDirection::Incoming
                                && c.summary.phase == core_model::CallPhase::Ringing =>
                        {
                            Input::CallerCancel(c.summary.account_id.clone(), link.wire(&id))
                        }
                        EndReason::Timeout
                            if c.summary.direction == CallDirection::Incoming
                                && c.summary.phase == core_model::CallPhase::Ringing =>
                        {
                            Input::Expired(c.summary.account_id.clone(), link.wire(&id))
                        }
                        EndReason::Timeout
                            if c.summary.direction == CallDirection::Outgoing
                                && matches!(
                                    c.summary.phase,
                                    core_model::CallPhase::Dialing | core_model::CallPhase::Ringing
                                ) =>
                        {
                            Input::InviteResponse(id.clone(), 408, false)
                        }
                        EndReason::Timeout | EndReason::Network => {
                            Input::NetworkFailure(id.clone())
                        }
                        _ => Input::RemoteEnd(id.clone()),
                    };
                    self.host.callback(generation, input)?;
                }
                link.incoming.remove(&id);
                link.hold.remove(&id);
                link.refer.remove(&id);
                if let Some(p) = &self.presence {
                    p.sync_history();
                }
                if self.host.snapshot().calls.is_empty() {
                    health.media = MediaState::Ready;
                    self.host.health(health)?;
                }
            }
            Update::TransferProgress { call_id, code } => {
                let id = link.local(call_id);
                if let Some(&seq) = link.refer.get(&id) {
                    let input = if code < 200 || code == 202 {
                        Input::ReferResponse(id, seq, code)
                    } else {
                        link.refer.remove(&id);
                        Input::TransferResult(id, seq, code < 300)
                    };
                    self.host.callback(generation, input)?;
                }
            }
            Update::CallMedia { status, .. } => {
                health.media = if status == core_media::AudioStatus::DeviceUnavailable {
                    MediaState::Unavailable
                } else {
                    MediaState::Active
                };
                self.host.health(health)?;
            }
        }
        self.forward()
    }
}

fn run_presence_worker(
    mut client: MyPhoneClient,
    prx: mpsc::Receiver<PresenceCmd>,
    #[cfg(unix)] waiter: net_runtime::wake::Waiter,
    weak: std::sync::Weak<Mutex<Control>>,
    generation: u64,
    account_meta: Option<(AccountId, String)>,
) {
    let mut last_synced: Option<PresenceProfile> = None;
    let mut next_reconnect = std::time::Instant::now();
    let mut auth_failed = false;
    let mut pending_history_at: Option<std::time::Instant> = None;
    let mut pending_workspace_at: Option<std::time::Instant> = None;
    let mut pending_avatars_at: Option<std::time::Instant> = None;
    let mut pending_transcription: Option<i32> = None;
    let mut last_history_sync: Option<std::time::Instant> = None;
    let mut avatars_dirty = false;
    let avatar_running = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let avatar_cache = Arc::new(Mutex::new((
        None::<String>,
        std::collections::BTreeMap::<String, String>::new(),
    )));

    loop {
        let mut pending_set: Option<PresenceProfile> = None;
        let mut should_exit = false;
        loop {
            match prx.try_recv() {
                Ok(PresenceCmd::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => {
                    should_exit = true;
                    break;
                }
                Ok(PresenceCmd::Set(target)) => {
                    pending_set = Some(target);
                }
                Ok(PresenceCmd::SyncHistory) => {
                    // Rendering a history snapshot itself requests the first page.
                    // Do not schedule another full workspace fetch for that echo.
                    if last_history_sync.is_some_and(|last| last.elapsed() < Duration::from_secs(3))
                    {
                        continue;
                    }
                    let target = std::time::Instant::now() + Duration::from_millis(800);
                    pending_history_at = Some(match pending_history_at {
                        Some(prev) => prev.min(target),
                        None => target,
                    });
                }
                Ok(PresenceCmd::Media(recording, id, tx, owner)) => {
                    if let Ok((download, rotated)) = client.prepare_media(recording, id) {
                        push_rotated_token(&weak, generation, rotated);
                        let _ =
                            std::thread::Builder::new()
                                .name("pbx-media".into())
                                .spawn(move || {
                                    if let Ok(bytes) = download.fetch(|| owner.strong_count() == 0)
                                    {
                                        let _ = tx.send(bytes);
                                    }
                                });
                    }
                }
                Ok(PresenceCmd::FetchTranscription(id)) => {
                    pending_transcription = Some(id);
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if should_exit {
            client.close();
            break;
        }
        if let Some(target) = pending_set {
            if !handle_presence_set(
                &mut client,
                target,
                &weak,
                generation,
                &mut last_synced,
                &mut auth_failed,
                &mut next_reconnect,
            ) {
                client.close();
                break;
            }
            continue;
        }
        if let Some(recording_id) = pending_transcription.take() {
            if let Some((ref account_id, _)) = account_meta {
                match client.fetch_transcription(recording_id) {
                    Ok((text, rotated)) => {
                        push_rotated_token(&weak, generation, rotated);
                        if let Some(control) = weak.upgrade() {
                            if let Ok(c) = control.lock() {
                                if !c.stopped && c.host.generation() == generation {
                                    let _ = c.host.sync_recording_transcript(
                                        generation,
                                        account_id,
                                        &format!("rec-{recording_id}"),
                                        text.unwrap_or_default(),
                                    );
                                }
                            }
                        }
                    }
                    Err(_) => {}
                }
            }
        }

        let active = weak
            .upgrade()
            .and_then(|ctl| {
                ctl.lock()
                    .ok()
                    .map(|c| !c.stopped && c.host.generation() == generation)
            })
            .unwrap_or(false);
        if !active {
            client.close();
            break;
        }

        if client.is_connected() {
            if let Some(due) = pending_history_at {
                if std::time::Instant::now() >= due {
                    pending_history_at = None;
                    if let Some((ref acct_id, ref ext)) = account_meta {
                        last_history_sync = Some(std::time::Instant::now());
                        sync_history_and_avatars(&mut client, acct_id, ext, &weak, generation);
                        avatars_dirty = true;
                        if pending_avatars_at.is_none() {
                            pending_avatars_at =
                                Some(std::time::Instant::now() + Duration::from_millis(250));
                        }
                    }
                }
            }
            if let Some(due) = pending_avatars_at {
                if std::time::Instant::now() >= due {
                    pending_avatars_at = None;
                    if avatars_dirty {
                        if avatar_running.load(std::sync::atomic::Ordering::Acquire) {
                            pending_avatars_at =
                                Some(std::time::Instant::now() + Duration::from_millis(400));
                        } else {
                            avatars_dirty = false;
                            spawn_avatar_job(
                                &client,
                                &weak,
                                generation,
                                avatar_running.clone(),
                                avatar_cache.clone(),
                            );
                        }
                    }
                }
            }
            if let Some(due) = pending_workspace_at {
                if std::time::Instant::now() >= due {
                    pending_workspace_at = None;
                    if let Some((ref acct_id, _)) = account_meta {
                        sync_workspace(&mut client, acct_id, &weak, generation);
                    }
                }
            }
            let wait_due = pending_history_at
                .into_iter()
                .chain(pending_workspace_at)
                .chain(pending_avatars_at)
                .min();
            #[cfg(unix)]
            let update = client.wait_remote_update(&waiter, wait_due);
            #[cfg(not(unix))]
            let update = client.poll_remote_update(Duration::from_millis(150));
            match update {
                Ok(Some(upd)) => {
                    // The bridge deduplicates both profile and label-only changes.
                    last_synced = Some(upd.presence);
                    if let Some(control) = weak.upgrade() {
                        if let Ok(c) = control.lock() {
                            if !c.stopped && c.host.generation() == generation {
                                let _ = c.host.sync_presence(generation, upd.presence, upd.labels);
                            }
                        }
                    }
                    if upd.avatars_changed {
                        if let Some((ref acct_id, _)) = account_meta {
                            sync_directory(&mut client, acct_id, &weak, generation);
                            avatars_dirty = true;
                            pending_avatars_at =
                                Some(std::time::Instant::now() + Duration::from_millis(450));
                        }
                    }
                    if upd.history_hint {
                        let due = last_history_sync
                            .map(|t| t + Duration::from_secs(3))
                            .unwrap_or_else(std::time::Instant::now)
                            .max(std::time::Instant::now() + Duration::from_millis(1500));
                        pending_history_at = Some(match pending_history_at {
                            Some(prev) => prev.min(due),
                            None => due,
                        });
                    }
                    if upd.workspace_hint {
                        let due = std::time::Instant::now() + Duration::from_millis(500);
                        pending_workspace_at = Some(match pending_workspace_at {
                            Some(prev) => prev.min(due),
                            None => due,
                        });
                    }
                }
                Ok(None) => {}
                Err(MyPhoneError::Auth) => {
                    auth_failed = true;
                    next_reconnect = std::time::Instant::now() + Duration::from_secs(60);
                }
                Err(_) => {
                    next_reconnect = std::time::Instant::now() + Duration::from_secs(5);
                }
            }
        } else if !auth_failed && std::time::Instant::now() >= next_reconnect {
            let bootstrap = if let Some((ref acct_id, ref ext)) = account_meta {
                client.fetch_bootstrap(acct_id, ext, |client| {
                    if let Some(control) = weak.upgrade() {
                        if let Ok(c) = control.lock() {
                            if c.stopped || c.host.generation() != generation {
                                return;
                            }
                            let snapshot = c.host.snapshot();
                            let permitted = client.recordings_permitted();
                            if snapshot.recordings_permitted != permitted
                                || snapshot.recordings_hint
                            {
                                let _ = c.host.sync_recordings(
                                    generation,
                                    acct_id,
                                    permitted,
                                    Vec::new(),
                                );
                            }
                        }
                    }
                    spawn_avatar_job(
                        client,
                        &weak,
                        generation,
                        avatar_running.clone(),
                        avatar_cache.clone(),
                    );
                })
            } else {
                client
                    .fetch_presence()
                    .map(|(presence, labels, rotated)| BootstrapResult {
                        presence,
                        labels,
                        rotated,
                        voicemails: None,
                        recordings: Vec::new(),
                        recordings_permitted: false,
                        history: None,
                    })
            };
            match bootstrap {
                Ok(result) => {
                    last_synced = Some(result.presence);
                    if result.history.is_some() {
                        pending_history_at = None;
                        last_history_sync = Some(std::time::Instant::now());
                    }
                    if let Some(control) = weak.upgrade() {
                        if let Ok(mut c) = control.lock() {
                            if !c.stopped && c.host.generation() == generation {
                                if let Some(tok) = result.rotated {
                                    let _ = c.host.update_refresh_token(generation, tok);
                                }
                                let _ = c.host.sync_presence(
                                    generation,
                                    result.presence,
                                    result.labels,
                                );
                                if let Some((ref acct_id, _)) = account_meta {
                                    let (groups, contacts) = client.directory();
                                    let _ =
                                        c.host.sync_contacts(generation, acct_id, groups, contacts);
                                    if let Some((rows, reports)) = result.history {
                                        if let Ok(true) =
                                            c.host.sync_history_snapshot(generation, acct_id, rows)
                                        {
                                            let _ = c.persist();
                                        }
                                        let _ = c
                                            .host
                                            .sync_quality_reports(generation, acct_id, reports);
                                    }
                                    if let Some(items) = result.voicemails {
                                        let _ = c.host.sync_voicemails(generation, acct_id, items);
                                    }
                                    let _ = c.host.sync_recordings(
                                        generation,
                                        acct_id,
                                        result.recordings_permitted,
                                        result.recordings,
                                    );
                                }
                            }
                        }
                    }
                    if account_meta.is_some() {
                        avatars_dirty = true;
                        pending_avatars_at = Some(std::time::Instant::now());
                    }
                }
                Err(MyPhoneError::Auth) => {
                    auth_failed = true;
                    next_reconnect = std::time::Instant::now() + Duration::from_secs(60);
                }
                Err(_) => {
                    next_reconnect = std::time::Instant::now() + Duration::from_secs(10);
                }
            }
        } else {
            let command = if auth_failed {
                prx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            } else {
                prx.recv_timeout(
                    next_reconnect.saturating_duration_since(std::time::Instant::now()),
                )
            };
            match command {
                Ok(PresenceCmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    client.close();
                    break;
                }
                Ok(PresenceCmd::Set(target)) => {
                    if !handle_presence_set(
                        &mut client,
                        target,
                        &weak,
                        generation,
                        &mut last_synced,
                        &mut auth_failed,
                        &mut next_reconnect,
                    ) {
                        client.close();
                        break;
                    }
                }
                Ok(PresenceCmd::SyncHistory) => {
                    pending_history_at = Some(std::time::Instant::now());
                }
                Ok(PresenceCmd::FetchTranscription(_) | PresenceCmd::Media(..)) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn sync_history_and_avatars(
    client: &mut MyPhoneClient,
    account_id: &AccountId,
    extension: &str,
    weak: &std::sync::Weak<Mutex<Control>>,
    generation: u64,
) {
    if let Ok((rows, _avatars_changed, rotated, reports)) =
        client.fetch_call_history(account_id, extension, 200)
    {
        if let Some(control) = weak.upgrade() {
            if let Ok(mut c) = control.lock() {
                if !c.stopped && c.host.generation() == generation {
                    if let Some(tok) = rotated {
                        let _ = c.host.update_refresh_token(generation, tok);
                    }
                    if let Ok(true) = c.host.sync_history_snapshot(generation, account_id, rows) {
                        let _ = c.persist();
                    }
                    let _ = c.host.sync_quality_reports(generation, account_id, reports);
                }
            }
        }
    }
    sync_directory(client, account_id, weak, generation);
    sync_workspace(client, account_id, weak, generation);
}

fn push_rotated_token(
    weak: &std::sync::Weak<Mutex<Control>>,
    generation: u64,
    token: Option<SecretString>,
) {
    if let Some(tok) = token {
        if let Some(control) = weak.upgrade() {
            if let Ok(mut c) = control.lock() {
                if !c.stopped && c.host.generation() == generation {
                    let _ = c.host.update_refresh_token(generation, tok);
                }
            }
        }
    }
}

fn sync_workspace(
    client: &mut MyPhoneClient,
    account_id: &AccountId,
    weak: &std::sync::Weak<Mutex<Control>>,
    generation: u64,
) {
    if let Ok((_snapshot, rotated)) = client.fetch_group_infos() {
        push_rotated_token(weak, generation, rotated);
    }
    sync_directory(client, account_id, weak, generation);
    if let Ok((items, rotated)) = client.fetch_voice_mails(100) {
        push_rotated_token(weak, generation, rotated);
        if let Some(control) = weak.upgrade() {
            if let Ok(c) = control.lock() {
                if !c.stopped && c.host.generation() == generation {
                    let _ = c.host.sync_voicemails(generation, account_id, items);
                }
            }
        }
    }
    let permitted = client.recordings_permitted();
    let mut recordings = Vec::new();
    if permitted {
        if let Ok((items, rotated)) = client.fetch_recordings(100) {
            push_rotated_token(weak, generation, rotated);
            recordings = items;
        }
    }
    if let Some(control) = weak.upgrade() {
        if let Ok(c) = control.lock() {
            if !c.stopped && c.host.generation() == generation {
                let _ = c
                    .host
                    .sync_recordings(generation, account_id, permitted, recordings);
            }
        }
    }
}

/// Push directory changes immediately without waiting for avatar downloads.
fn sync_directory(
    client: &mut MyPhoneClient,
    account_id: &AccountId,
    weak: &std::sync::Weak<Mutex<Control>>,
    generation: u64,
) {
    let (groups, contacts) = client.directory();
    if let Some(control) = weak.upgrade() {
        if let Ok(c) = control.lock() {
            if !c.stopped && c.host.generation() == generation {
                let _ = c
                    .host
                    .sync_contacts(generation, account_id, groups, contacts);
            }
        }
    }
}

/// Resolve contact images on a helper thread so network stalls never delay
/// department updates, presence changes, or transcript requests.
fn spawn_avatar_job(
    client: &MyPhoneClient,
    weak: &std::sync::Weak<Mutex<Control>>,
    generation: u64,
    running: Arc<std::sync::atomic::AtomicBool>,
    cache: Arc<Mutex<(Option<String>, std::collections::BTreeMap<String, String>)>>,
) {
    if running
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    let (own, existing) = cache
        .lock()
        .map(|v| (v.0.clone(), v.1.clone()))
        .unwrap_or((None, std::collections::BTreeMap::new()));
    let resolver = client.avatar_resolver(&existing, own.as_deref());
    let weak = weak.clone();
    let thread_running = running.clone();
    let result = std::thread::Builder::new()
        .name("softphone-avatars".into())
        .spawn(move || {
            let (avatar, peers) = resolver.resolve(|avatar| {
                if let Some(control) = weak.upgrade() {
                    if let Ok(c) = control.lock() {
                        if !c.stopped && c.host.generation() == generation {
                            let s = c.host.snapshot();
                            let _ = c.host.sync_avatars(
                                generation,
                                Some(avatar.to_owned()),
                                s.peer_avatars,
                                s.peer_names,
                            );
                        }
                    }
                }
            });
            if let Ok(mut c) = cache.lock() {
                *c = (avatar.clone(), peers.clone());
            }
            if let Some(control) = weak.upgrade() {
                if let Ok(c) = control.lock() {
                    if !c.stopped && c.host.generation() == generation {
                        let names = c.host.snapshot().peer_names;
                        let _ = c.host.sync_avatars(generation, avatar, peers, names);
                    }
                }
            }
            thread_running.store(false, std::sync::atomic::Ordering::Release);
        });
    if result.is_err() {
        running.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn handle_presence_set(
    client: &mut MyPhoneClient,
    target: PresenceProfile,
    weak: &std::sync::Weak<Mutex<Control>>,
    generation: u64,
    last_synced: &mut Option<PresenceProfile>,
    auth_failed: &mut bool,
    next_reconnect: &mut std::time::Instant,
) -> bool {
    let res = client.set_presence(target);
    let Some(control) = weak.upgrade() else {
        return false;
    };
    let Ok(mut c) = control.lock() else {
        return false;
    };
    if c.stopped || c.host.generation() != generation {
        return false;
    }
    if res.is_err() {
        if let Some(prev) = *last_synced {
            let _ = c
                .host
                .sync_presence(generation, prev, client.profile_labels());
        }
    }
    match res {
        Ok(rotated) => {
            *last_synced = Some(target);
            let _ = c
                .host
                .sync_presence(generation, target, client.profile_labels());
            *auth_failed = false;
            if let Some(tok) = rotated {
                let _ = c.host.update_refresh_token(generation, tok);
            }
        }
        Err(MyPhoneError::Auth) => {
            *auth_failed = true;
            *next_reconnect = std::time::Instant::now() + Duration::from_secs(60);
            let _ = c.host.action_failed(
                generation,
                "PresenceAuthExpired",
                "状态同步令牌已失效，请从 3CX 重新导出并导入最新配置文件",
                false,
            );
        }
        Err(MyPhoneError::ProfileNotFound) => {
            let _ = c.host.action_failed(
                generation,
                "PresenceProfileMissing",
                "3CX 服务端未找到对应的分机状态配置",
                false,
            );
        }
        Err(MyPhoneError::Protocol) => {
            let _ = c.host.action_failed(
                generation,
                "PresenceProtocolError",
                "3CX 状态同步协议响应异常，请稍后重试",
                true,
            );
        }
        Err(MyPhoneError::Network) => {
            let _ = c.host.action_failed(
                generation,
                "PresenceSyncFailed",
                "状态同步到 3CX 失败，请检查网络连接",
                true,
            );
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySystemVault;
    use core_model::{CallPhase, HoldState};
    use core_nshm_bridge::ImportOptions;
    use host_desktop::Permission;
    struct Synthetic;
    impl NativeServices for Synthetic {
        fn verify(&self, _: &StagedImport) -> bool {
            true
        }
    }
    #[test]
    fn bridge_effects_are_single_shot_and_updates_checkpoint_both_directions() {
        let _guard = TEST_HOST.lock().unwrap_or_else(|e| e.into_inner());
        let dir =
            std::env::temp_dir().join(format!("session-fixture-{:x}", getrandom::u64().unwrap()));
        let (tx, rx) = mpsc::channel();
        let rt = SoftphoneDesktopRuntime::new(
            &dir,
            Desktop::MacOs,
            MemorySystemVault::default(),
            NativeAdapter::new(|| Permission::Granted, |_| {}).observe_calls(tx),
            Arc::new(Synthetic),
        )
        .unwrap();
        let handle=rt.import_file_handle(b"<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>101</Extension><EXTGUID>fixture</EXTGUID><AuthID>fixture-id</AuthID><AuthPass>fixture-key</AuthPass><PBXPublicAddr>pbx.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>1</UseTunnel><TunnelPort>5090</TunnelPort><TunnelPass>fixture-tunnel</TunnelPass></tconfig>".to_vec()).unwrap();
        let UiResponse::AccountPreview { import } = rt
            .dispatch(UiCommand::PreviewImport {
                source_handle: handle,
                request_id: "preview".into(),
            })
            .unwrap()
        else {
            panic!()
        };
        let UiResponse::AccountState { account } = rt
            .dispatch(UiCommand::CommitImport {
                request_id: "commit".into(),
                preview_id: import.preview_id,
                options: ImportOptions::default(),
            })
            .unwrap()
        else {
            panic!()
        };
        let (commands, received) = mpsc::channel();
        {
            let mut c = rt.lock().unwrap();
            c.effects = rx;
            let stored = c
                .host
                .vault()
                .load(&account.account_id)
                .unwrap()
                .unwrap()
                .transport_account(account.preview.clone(), Some("fixture".into()))
                .unwrap()
                .unwrap();
            assert_eq!(stored.settings().tunnel_port.unwrap().get(), 5090);
            c.live = Some(Link {
                session: Worker::Capture(commands),
                incoming: HashMap::new(),
                hold: HashMap::new(),
                refer: HashMap::new(),
            });
        }
        let update = |e| rt.lock().unwrap().apply_update(e).unwrap();
        update(Update::Registered);
        let dial = UiCommand::Dial {
            account_id: account.account_id.clone(),
            target: "202".into(),
            request_id: "dial".into(),
        };
        rt.dispatch(dial.clone()).unwrap();
        rt.dispatch(dial).unwrap();
        let id = received
            .try_iter()
            .find_map(|e| match e {
                Command::Dial { call_id, .. } => Some(call_id),
                _ => None,
            })
            .unwrap();
        assert!(!received
            .try_iter()
            .any(|e| matches!(e, Command::Dial { .. })));
        let snapshot = || rt.lock().unwrap().host.snapshot();
        update(Update::CallRinging {
            call_id: id.clone(),
        });
        assert_eq!(snapshot().calls[0].summary.phase, CallPhase::Ringing);
        update(Update::CallConnected {
            call_id: id.clone(),
            codec: core_media::Codec::PCMA,
        });
        assert_eq!(snapshot().calls[0].summary.phase, CallPhase::Connected);
        for held in [true, false] {
            rt.dispatch(UiCommand::Hold {
                request_id: format!("hold-{held}"),
                call_id: CallId(id.clone()),
                held,
            })
            .unwrap();
            assert!(received
                .try_iter()
                .any(|e| matches!(e,Command::SetHold{held:h,..} if held==h)));
            update(Update::CallHeld {
                call_id: id.clone(),
                held,
            });
            assert_eq!(
                snapshot().calls[0].summary.hold,
                if held {
                    HoldState::Held
                } else {
                    HoldState::Active
                }
            );
        }
        update(Update::CallEnded {
            call_id: id,
            reason: EndReason::Remote,
        });
        assert!(snapshot().calls.is_empty());
        let wakes = rt.subscribe_events().unwrap();
        let before = snapshot().revision;
        update(Update::IncomingCall {
            call_id: "incoming".into(),
            remote_uri: "sip:303@pbx.invalid".into(),
            display: Some("Synthetic".into()),
        });
        // The entire burst is recoverable after one nonblocking notification.
        wakes.try_recv().unwrap();
        assert!(wakes.try_recv().is_err());
        let events: Vec<serde_json::Value> =
            serde_json::from_str(&rt.events_since(before).unwrap()).unwrap();
        assert!(events.iter().any(|e| e["payload"]["type"] == "callChanged"
            && e["payload"]["call"]["summary"]["direction"] == "Incoming"));
        let incoming = snapshot().calls.remove(0);
        assert!(incoming.peer_number.as_deref() == Some("303"));
        rt.dispatch(UiCommand::Answer {
            request_id: "answer".into(),
            call_id: incoming.summary.call_id,
        })
        .unwrap();
        assert!(received
            .try_iter()
            .any(|e| matches!(e,Command::Answer{call_id} if call_id=="incoming")));
        update(Update::CallConnected {
            call_id: "incoming".into(),
            codec: core_media::Codec::PCMU,
        });
        update(Update::CallEnded {
            call_id: "incoming".into(),
            reason: EndReason::Remote,
        });
        let (_, _, history) = rt.lock().unwrap().host.vault().hydrate().unwrap().unwrap();
        let rows = history.export_account(&account.account_id).unwrap().records;
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|row| row.result == core_model::CallResult::Answered));

        // Answered elsewhere must not increment missed_count and records AnsweredElsewhere.
        update(Update::IncomingCall {
            call_id: "elsewhere".into(),
            remote_uri: "sip:404@pbx.invalid".into(),
            display: Some("Colleague".into()),
        });
        update(Update::CallEnded {
            call_id: "elsewhere".into(),
            reason: EndReason::AnsweredElsewhere,
        });
        assert!(snapshot().calls.is_empty());
        assert_eq!(snapshot().missed_count, 0);

        // Two-call consultative transfer: hold original -> dial consult -> AttendedTransfer -> VerifyBridge -> Transferred.
        rt.dispatch(UiCommand::Dial {
            account_id: account.account_id.clone(),
            target: "501".into(),
            request_id: "consult-orig-dial".into(),
        })
        .unwrap();
        let orig_id = received
            .try_iter()
            .find_map(|e| match e {
                Command::Dial { call_id, .. } => Some(call_id),
                _ => None,
            })
            .unwrap();
        update(Update::CallConnected {
            call_id: orig_id.clone(),
            codec: core_media::Codec::PCMA,
        });
        rt.dispatch(UiCommand::StartConsult {
            request_id: "start-consult".into(),
            call_id: CallId(orig_id.clone()),
            target: "502".into(),
        })
        .unwrap();
        assert!(received.try_iter().any(
            |e| matches!(e, Command::SetHold { ref call_id, held: true } if call_id == &orig_id)
        ));
        update(Update::CallHeld {
            call_id: orig_id.clone(),
            held: true,
        });
        let consult_id = received
            .try_iter()
            .find_map(|e| match e {
                Command::Dial { call_id, target } if target == "502" => Some(call_id),
                _ => None,
            })
            .unwrap();
        update(Update::CallConnected {
            call_id: consult_id.clone(),
            codec: core_media::Codec::PCMA,
        });
        assert_eq!(snapshot().calls.len(), 2);
        rt.dispatch(UiCommand::CompleteTransfer {
            request_id: "complete-consult".into(),
            orig_call_id: CallId(orig_id.clone()),
            consult_call_id: CallId(consult_id.clone()),
        })
        .unwrap();
        assert!(received.try_iter().any(|e| matches!(
            e,
            Command::AttendedTransfer {
                ref call_id,
                ref consult_call_id,
            } if call_id == &orig_id && consult_call_id == &consult_id
        )));
        update(Update::TransferProgress {
            call_id: orig_id.clone(),
            code: 202,
        });
        update(Update::TransferProgress {
            call_id: orig_id.clone(),
            code: 200,
        });
        assert!(snapshot().calls.is_empty());

        // Certificate failure marks certificate_invalid and stops auto-reconnect.
        update(Update::Offline {
            reason: Some(net_runtime::Error::Certificate),
        });
        assert!(rt.lock().unwrap().certificate_invalid);
        assert_eq!(
            snapshot().health.registration,
            RegistrationState::CertificateInvalid
        );

        // Verify backoff bounds: 5s..6s for attempt 0, capped at 60s..72s for high attempts.
        let d0 = reconnect_delay(0);
        assert!(d0 >= Duration::from_secs(5) && d0 <= Duration::from_secs(6));
        let d9 = reconnect_delay(9);
        assert!(d9 >= Duration::from_secs(60) && d9 <= Duration::from_secs(72));

        rt.quit(true).unwrap();
        drop(rt);
        fs::remove_dir_all(dir).unwrap();
    }
}
