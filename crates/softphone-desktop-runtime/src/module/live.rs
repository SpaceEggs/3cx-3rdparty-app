use super::*;
use core_call::{Effect, Incoming, Input};
use core_model::{
    CallDirection, CallId, MediaState, NetworkKind, PresenceProfile, RegistrationState, TunnelState,
};
use net_runtime::{
    myphone::{MyPhoneClient, MyPhoneError},
    session::EndReason,
    Identity, LiveSession, SessionCommand as Command, SessionUpdate as Update,
};

/// Native deployment material. Never serialized or exposed to the UI.
pub struct LiveTransportConfig {
    pub ca_pem: Vec<u8>,
    pub chain_pem: Vec<u8>,
    pub key_pem: Zeroizing<Vec<u8>>,
    pub server_pin: [u8; 32],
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
    incoming: Option<(CallId, String)>,
    hold: Option<(CallId, u64, bool)>,
    refer: Option<(CallId, u64)>,
}
impl Link {
    fn wire(&self, id: &CallId) -> String {
        self.incoming
            .as_ref()
            .filter(|(local, _)| local == id)
            .map_or_else(|| id.0.clone(), |(_, wire)| wire.clone())
    }
    fn local(&self, id: String) -> CallId {
        match &self.incoming {
            Some((local, wire)) if *wire == id => local.clone(),
            _ => CallId(id),
        }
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
                self.hold = Some((id, seq, held));
                Command::SetHold { call_id, held }
            }
            Effect::Refer(id, target, seq) => {
                let call_id = self.wire(&id);
                self.refer = Some((id, seq));
                Command::BlindTransfer { call_id, target }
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
    Shutdown,
}
pub(super) struct PresenceLink {
    tx: mpsc::Sender<PresenceCmd>,
}
impl PresenceLink {
    pub(super) fn set(&self, profile: PresenceProfile) {
        let _ = self.tx.send(PresenceCmd::Set(profile));
    }
    pub(super) fn sync_history(&self) {
        let _ = self.tx.send(PresenceCmd::SyncHistory);
    }
    pub(super) fn shutdown(&self) {
        let _ = self.tx.send(PresenceCmd::Shutdown);
    }
}
impl SoftphoneDesktopRuntime {
    pub(super) fn attach(&self, c: &mut Control, connection: Connection) -> Result<()> {
        let generation = c.host.generation();
        let Connection {
            session,
            updates,
            myphone,
        } = connection;
        session
            .send(Command::SelectRoute(c.devices.output().clone()))
            .map_err(|_| Unavailable)?;
        c.live = Some(Link {
            session: Worker::Network(session),
            incoming: None,
            hold: None,
            refer: None,
        });
        if let Some(old) = c.presence.take() {
            old.shutdown();
        }
        if let Some((host, port, rt)) = myphone {
            if let Ok(client) = MyPhoneClient::new(host, port, rt) {
                let account_meta = c
                    .host
                    .snapshot()
                    .account
                    .map(|a| (a.account_id, a.preview.extension));
                let (ptx, prx) = mpsc::channel();
                c.presence = Some(PresenceLink { tx: ptx });
                let weak = Arc::downgrade(&self.control);
                let _ = std::thread::Builder::new()
                    .name("softphone-presence".into())
                    .spawn(move || {
                        run_presence_worker(client, prx, weak, generation, account_meta);
                    });
            }
        }
        let weak = Arc::downgrade(&self.control);
        std::thread::Builder::new()
            .name("softphone-updates".into())
            .spawn(move || {
                for event in updates {
                    let Some(control) = weak.upgrade() else { break };
                    let Ok(mut c) = control.lock() else { break };
                    if c.stopped || c.host.generation() != generation || c.live.is_none() {
                        break;
                    }
                    if c.apply_update(event).is_err() {
                        let _ = c.offline(false);
                        break;
                    }
                }
            })
            .map_err(|_| Unavailable)?;
        Ok(())
    }
}
impl Control {
    pub(super) fn forward(&mut self) -> Result<()> {
        let mut checkpoint = false;
        while let Ok(effect) = self.effects.try_recv() {
            if matches!(effect, Effect::Release(..)) {
                checkpoint = true;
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
                    self.host
                        .caller_identity(generation, &id, display, number)?;
                    link.incoming = Some((id, call_id));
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
                if let Some((_, seq, expected)) = link.hold.take().filter(|(i, _, _)| i == &id) {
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
                            Input::InviteResponse(id, code, false)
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
                            Input::InviteResponse(id, 408, false)
                        }
                        EndReason::Timeout | EndReason::Network => Input::NetworkFailure(id),
                        _ => Input::RemoteEnd(id),
                    };
                    self.host.callback(generation, input)?;
                }
                link.incoming = None;
                link.hold = None;
                link.refer = None;
                if let Some(p) = &self.presence {
                    p.sync_history();
                }
                health.media = MediaState::Ready;
                self.host.health(health)?;
            }
            Update::TransferProgress { call_id, code } => {
                let id = link.local(call_id);
                if let Some((_, seq)) = link.refer.as_ref().filter(|(i, _)| i == &id) {
                    let input = if code < 200 || code == 202 {
                        Input::ReferResponse(id, *seq, code)
                    } else {
                        Input::TransferResult(id, *seq, code < 300)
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
    weak: std::sync::Weak<Mutex<Control>>,
    generation: u64,
    account_meta: Option<(AccountId, String)>,
) {
    let mut last_synced: Option<PresenceProfile> = None;
    let mut next_reconnect = std::time::Instant::now();
    let mut auth_failed = false;
    let mut pending_history_at: Option<std::time::Instant> = None;
    let mut last_history_sync: Option<std::time::Instant> = None;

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
                    let earliest = last_history_sync
                        .map(|t| t + Duration::from_secs(3))
                        .unwrap_or_else(std::time::Instant::now);
                    let target =
                        earliest.max(std::time::Instant::now() + Duration::from_millis(800));
                    pending_history_at = Some(match pending_history_at {
                        Some(prev) => prev.min(target),
                        None => target,
                    });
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
                    }
                }
            }
            match client.poll_remote_update(Duration::from_millis(150)) {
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
                        let (avatar, peers) = client.resolve_avatars();
                        if let Some(control) = weak.upgrade() {
                            if let Ok(c) = control.lock() {
                                if !c.stopped && c.host.generation() == generation {
                                    let _ = c.host.sync_avatars(generation, avatar, peers);
                                }
                            }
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
            match client.fetch_presence() {
                Ok((remote, labels, rotated)) => {
                    last_synced = Some(remote);
                    if let Some(control) = weak.upgrade() {
                        if let Ok(mut c) = control.lock() {
                            if !c.stopped && c.host.generation() == generation {
                                if let Some(tok) = rotated {
                                    let _ = c.host.update_refresh_token(generation, tok);
                                }
                                let _ = c.host.sync_presence(generation, remote, labels);
                            }
                        }
                    }
                    if let Some((ref acct_id, ref ext)) = account_meta {
                        last_history_sync = Some(std::time::Instant::now());
                        sync_history_and_avatars(&mut client, acct_id, ext, &weak, generation);
                    } else {
                        let (avatar, peers) = client.resolve_avatars();
                        if let Some(control) = weak.upgrade() {
                            if let Ok(c) = control.lock() {
                                if !c.stopped && c.host.generation() == generation {
                                    let _ = c.host.sync_avatars(generation, avatar, peers);
                                }
                            }
                        }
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
            match prx.recv_timeout(Duration::from_millis(200)) {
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
    if let Ok((rows, _avatars_changed, rotated)) =
        client.fetch_call_history(account_id, extension, 100)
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
                }
            }
        }
    }
    let (avatar, peers) = client.resolve_avatars();
    if let Some(control) = weak.upgrade() {
        if let Ok(c) = control.lock() {
            if !c.stopped && c.host.generation() == generation {
                let _ = c.host.sync_avatars(generation, avatar, peers);
            }
        }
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
                incoming: None,
                hold: None,
                refer: None,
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
        update(Update::IncomingCall {
            call_id: "incoming".into(),
            remote_uri: "sip:303@pbx.invalid".into(),
            display: Some("Synthetic".into()),
        });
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
        rt.quit(true).unwrap();
        drop(rt);
        fs::remove_dir_all(dir).unwrap();
    }
}
