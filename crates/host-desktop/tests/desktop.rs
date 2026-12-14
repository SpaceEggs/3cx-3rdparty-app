#![forbid(unsafe_code)]
use core_account::{PreviewId, MAX_SIZE};
use core_call::{Effect, Incoming, Input};
use core_model::*;
use core_nshm_bridge::{AudioRoute, EngineEvent, UiCommand};
use core_sip::{Message, RegistrationEvent};
use host_desktop::*;
use serde_json::{json, Value};
use std::{cell::Cell, fs, path::PathBuf, sync::Mutex};

static SERIAL: Mutex<()> = Mutex::new(());
const XML:&str="<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>900</Extension><EXTGUID>private-guid</EXTGUID><AuthID>private-id</AuthID><AuthPass>private-password</AuthPass><ProvLink>private-link</ProvLink><PBXPublicAddr>example.test</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>";
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("private-{}.3cxconfig", getrandom::u64().unwrap()));
        fs::write(&path, XML).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
#[derive(Default)]
struct Shell {
    windows: Vec<(Tray, bool, bool)>,
    popup: Option<CallId>,
    dismissed: usize,
    defaults: usize,
    released: usize,
    network_closed: usize,
    paused: bool,
    permission: Cell<Option<Permission>>,
    prompts: usize,
    logout: Vec<Message>,
    verify: Option<u64>,
    invites: usize,
    byes: usize,
}
impl DesktopAudioHost for Shell {
    fn microphone_status(&self) -> Permission {
        self.permission.get().unwrap_or(Permission::Undetermined)
    }
    fn request_microphone(&mut self) {
        self.prompts += 1
    }
    fn select_default(&mut self) {
        self.defaults += 1
    }
    fn release_audio(&mut self) {
        self.released += 1
    }
}
impl IncomingPresenter for Shell {
    fn show(&mut self, id: &CallId) {
        assert!(self.popup.replace(id.clone()).is_none())
    }
    fn dismiss(&mut self, id: &CallId) {
        assert_eq!(self.popup.take().as_ref(), Some(id));
        self.dismissed += 1
    }
}
impl TrayAndLifecycleController for Shell {
    fn visibility(&mut self, t: Tray, v: bool, e: bool) {
        self.windows.push((t, v, e))
    }
    fn pause_timers(&mut self) {
        self.paused = true
    }
    fn reconnect(&mut self, _: u64) {
        self.paused = false
    }
    fn effect(&mut self, e: Effect) {
        match e {
            Effect::VerifyDialogMedia(_, seq) => self.verify = Some(seq),
            Effect::Invite(..) => self.invites += 1,
            Effect::Bye(_) => self.byes += 1,
            _ => (),
        }
    }
    fn try_deregister(&mut self, m: Message) {
        self.logout.push(m)
    }
    fn release_network(&mut self) {
        self.network_closed += 1
    }
}
type Host = DesktopHost<MemoryVault, Shell>;
fn clean(text: &str) {
    assert!(!text.contains("private-") && !text.contains("tconfig") && !text.contains("AuthPass"))
}
fn rpc<V: SecureCredentialStore>(host: &mut DesktopHost<V, Shell>, cmd: Value) -> Value {
    let response = host.dispatch_ui_json(&cmd.to_string()).unwrap();
    clean(&response);
    serde_json::from_str(&response).unwrap()
}
fn import<V: SecureCredentialStore>(
    h: &mut DesktopHost<V, Shell>,
    file: &Fixture,
    tag: &str,
) -> Value {
    let handle = h.import_file(&file.0).unwrap();
    clean(&handle);
    assert_eq!(handle.len(), 32);
    let preview = rpc(
        h,
        json!({"type":"previewImport","request_id":format!("preview{tag}"),"source_handle":handle}),
    );
    let id: PreviewId = serde_json::from_value(preview["import"]["preview_id"].clone()).unwrap();
    h.verification_job(&id, |s| {
        clean(&format!("{s:?}"));
        assert!(s
            .secrets()
            .auth_pass
            .expose_secret()
            .starts_with("private-"))
    })
    .unwrap();
    let command = json!({"type":"commitImport","request_id":format!("commit{tag}"),"preview_id":id,"options":{}});
    let mut early = command.clone();
    early["request_id"] = json!(format!("early{tag}"));
    assert_eq!(rpc(h, early)["error"]["code"], "verification_failed");
    h.verified(h.generation(), &id, true).unwrap();
    let response = rpc(h, command.clone());
    assert_eq!(rpc(h, command), response);
    response
}
fn ready(platform: Desktop) -> (Host, AccountId) {
    let mut h = DesktopHost::new(platform, MemoryVault::default(), Shell::default()).unwrap();
    let result = import(&mut h, &Fixture::new(), "one");
    let id: AccountId = serde_json::from_value(result["account"]["account_id"].clone()).unwrap();
    let secret = h.vault().load(&id).unwrap().unwrap();
    clean(&format!("{h:?} {:?} {secret:?}", h.vault()));
    assert!(h
        .vault()
        .load(&AccountId("other".into()))
        .unwrap()
        .is_none());
    let g = h.generation();
    let mut event = h
        .register(g, "192.0.2.1:5060".parse().unwrap(), 100)
        .unwrap();
    for now in [0, 80000, 160000] {
        let RegistrationEvent::Send(req) = event else {
            panic!()
        };
        let response = req
            .reply(200, "OK")
            .unwrap()
            .header(
                "Contact",
                "<sip:900@192.0.2.2:5060>;expires=5, <sip:900@192.0.2.1:5060>;expires=100",
            )
            .unwrap();
        assert!(matches!(
            h.sip_response(g, &response, now).unwrap(),
            RegistrationEvent::Online { .. }
        ));
        if now == 160000 {
            break;
        }
        event = h.tick(g, now + 80000).unwrap().unwrap();
    }
    h.health(ConnectionHealth {
        generation: g,
        network: NetworkKind::Ethernet,
        registration: RegistrationState::Registered,
        media: MediaState::Ready,
        ..h.snapshot().health
    })
    .unwrap();
    (h, id)
}
fn ring(h: &mut Host, id: &AccountId, key: &str) -> CallId {
    h.callback(
        h.generation(),
        Input::Incoming(Incoming {
            account: id.clone(),
            key: key.into(),
            dialog_id: Some(format!("private-dialog-{key}")),
            system_call_id: None,
            push_call_id: None,
        }),
    )
    .unwrap();
    h.native().popup.clone().unwrap()
}
fn connect(h: &mut Host, id: &AccountId) -> CallId {
    let call = ring(h, id, "one");
    h.dispatch(UiCommand::Answer {
        request_id: "answer".into(),
        call_id: call.clone(),
    })
    .unwrap();
    assert!(h.native().popup.is_none());
    assert_eq!(
        rpc(
            h,
            json!({"type":"answer","request_id":"answer","call_id":call})
        )["type"],
        "ok"
    );
    h.callback(h.generation(), Input::Confirmed(call.clone()))
        .unwrap();
    assert_eq!(h.snapshot().calls[0].summary.phase, CallPhase::Connected);
    call
}
#[test]
fn desktop_flow() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (platform, tray) in [
        (Desktop::MacOs, Tray::MenuBar),
        (Desktop::Windows, Tray::SystemTray),
    ] {
        let (mut h, id) = ready(platform);
        assert!(matches!(
            Host::new(platform, MemoryVault::default(), Shell::default()),
            Err(HostError::AlreadyRunning)
        ));
        h.close_window().unwrap();
        h.restore().unwrap();
        h.close_window().unwrap();
        assert_eq!(
            h.native().windows,
            [
                (tray, false, true),
                (tray, true, false),
                (tray, false, false)
            ]
        );
        let call = connect(&mut h, &id);
        assert_eq!(h.quit(false), Quit::ConfirmationRequired);
        assert!(h.native().logout.is_empty());
        let route = AudioRoute::DesktopDevice("usb".into());
        h.device(DeviceEvent::Attached(route.clone())).unwrap();
        h.dispatch(UiCommand::SelectRoute {
            request_id: "route".into(),
            call_id: call.clone(),
            route: route.clone(),
        })
        .unwrap();
        let rev = h.snapshot().revision;
        h.device(DeviceEvent::Removed(AudioRoute::Bluetooth))
            .unwrap();
        assert_eq!(h.snapshot().route, route);
        h.device(DeviceEvent::Removed(route)).unwrap();
        assert_eq!(h.native().defaults, 1);
        assert!(matches!(
            h.events_since(rev).unwrap()[0].payload,
            EngineEvent::MediaChanged {
                route: AudioRoute::Default,
                fallback_notice: true,
                ..
            }
        ));
        assert_eq!(
            rpc(
                &mut h,
                json!({"type":"end","call_id":call,"request_id":"end"})
            )["type"],
            "ok"
        );
        assert!(h.snapshot().calls.is_empty());
        let before = h.native().released;
        assert_eq!(h.quit(false), Quit::Stopped);
        assert_eq!(h.native().released, before + 1);
        assert_eq!(h.native().logout.len(), 1);
        assert_eq!(
            h.native().logout[0].get("Contact"),
            Some("<sip:900@192.0.2.1:5060>;expires=0")
        );
        assert!(h.vault().load(&id).unwrap().is_some());
        assert_eq!(h.dispatch_ui_json("{}"), Err(HostError::Rejected));
        assert_eq!(
            h.callback(h.generation(), Input::Tick),
            Err(HostError::Stopped)
        );
    }
}
#[test]
fn wake_needs_fresh_dialog_and_media() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, id) = ready(Desktop::MacOs);
    let call = connect(&mut h, &id);
    let old = h.generation();
    let health = h.snapshot().health;
    h.sleep().unwrap();
    assert!(h.native().paused);
    assert_eq!(h.tick(old, 999999), Err(HostError::Suspended));
    let g = h.wake().unwrap();
    assert!(g > old);
    assert_eq!(h.health(health), Err(HostError::Stale));
    assert_eq!(
        h.callback(old, Input::RemoteEnd(call.clone())),
        Err(HostError::Stale)
    );
    let seq = h.native().verify.unwrap();
    h.callback(g, Input::Registered(id)).unwrap();
    h.callback(g, Input::Verified(call.clone(), seq, true, false))
        .unwrap();
    assert_eq!(h.snapshot().calls[0].summary.phase, CallPhase::Recovering);
    h.callback(g, Input::Verified(call, seq, true, true))
        .unwrap();
    assert_eq!(h.snapshot().calls[0].summary.phase, CallPhase::Connected);
    assert_eq!(h.native().invites, 0);
}
#[test]
fn offline_quit_and_permission() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, id) = ready(Desktop::Windows);
    assert_eq!(h.microphone(), Ok(MicAction::RequestOnce));
    assert_eq!(h.microphone(), Ok(MicAction::AwaitDecision));
    h.native().permission.set(Some(Permission::Denied));
    for _ in 0..5 {
        assert_eq!(h.microphone(), Ok(MicAction::OpenSystemSettings))
    }
    assert_eq!(h.native().prompts, 1);
    h.native().permission.set(Some(Permission::Granted));
    connect(&mut h, &id);
    h.health(ConnectionHealth {
        network: NetworkKind::Offline,
        ..h.snapshot().health
    })
    .unwrap();
    let closed = h.native().network_closed;
    assert_eq!(h.quit(true), Quit::Stopped);
    assert_eq!(h.quit(true), Quit::Stopped);
    assert_eq!(h.native().network_closed, closed + 1);
    assert_eq!(h.native().byes, 1);
    assert!(h.snapshot().account.is_none() && h.snapshot().calls.is_empty());
}
#[test]
fn dismiss_all_paths_and_purge() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, id) = ready(Desktop::Windows);
    ring(&mut h, &id, "a");
    h.callback(
        h.generation(),
        Input::AnsweredElsewhere(id.clone(), "a".into()),
    )
    .unwrap();
    ring(&mut h, &id, "b");
    h.callback(h.generation(), Input::CallerCancel(id.clone(), "b".into()))
        .unwrap();
    let call = ring(&mut h, &id, "c");
    h.dispatch(UiCommand::Decline {
        request_id: "decline".into(),
        call_id: call,
    })
    .unwrap();
    assert_eq!(h.native().dismissed, 3);
    clean(&serde_json::to_string(&h.events_since(h.snapshot().revision - 2).unwrap()).unwrap());
    assert_eq!(
        rpc(
            &mut h,
            json!({"type":"removeAccount","account_id":id,"request_id":"remove"})
        )["type"],
        "ok"
    );
    assert!(
        h.take_removal_notice()
            .unwrap()
            .original_file_retained_by_user
    );
    assert!(h.vault().load(&id).unwrap().is_none());
    assert!(h.snapshot().account.is_none());
}
#[test]
fn size_boundary_and_redaction() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let h = Host::new(Desktop::MacOs, MemoryVault::default(), Shell::default()).unwrap();
    let f = Fixture::new();
    let mut xml = XML.as_bytes().to_vec();
    xml.resize(MAX_SIZE, b' ');
    fs::write(&f.0, xml).unwrap();
    assert!(h.import_file(&f.0).is_ok());
    fs::File::options()
        .write(true)
        .open(&f.0)
        .unwrap()
        .set_len(MAX_SIZE as u64 + 1)
        .unwrap();
    assert_eq!(h.import_file(&f.0), Err(HostError::TooLarge));
    fs::write(&f.0, "<private-password>").unwrap();
    let e = h.import_file(&f.0).unwrap_err();
    clean(&format!("{e} {e:?}"));
}

#[derive(Default)]
struct FailingVault(MemoryVault, Cell<bool>);
impl SecureCredentialStore for FailingVault {
    fn load(&self, id: &AccountId) -> Result<Option<Credential>> {
        self.0.load(id)
    }
    fn replace(
        &mut self,
        old: Option<&AccountId>,
        id: &AccountId,
        value: Credential,
    ) -> Result<()> {
        if self.1.get() {
            return Err(HostError::Storage);
        }
        self.0.replace(old, id, value)
    }
    fn purge(&mut self, id: &AccountId) -> Result<()> {
        if self.1.get() {
            return Err(HostError::Storage);
        }
        self.0.purge(id)
    }
}
#[test]
fn vault_failure_preserves_previous_account() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h =
        DesktopHost::new(Desktop::MacOs, FailingVault::default(), Shell::default()).unwrap();
    let f = Fixture::new();
    import(&mut h, &f, "a");
    let a = h.snapshot().account.unwrap();
    let generation = h.generation();
    h.vault().1.set(true);
    fs::write(&f.0, XML.replace("private-password", "private-new")).unwrap();
    assert_eq!(
        import(&mut h, &f, "b")["error"]["code"],
        "credential_storage"
    );
    assert_eq!(
        rpc(
            &mut h,
            json!({"type":"removeAccount","account_id":a.account_id,"request_id":"purge"})
        )["error"]["code"],
        "credential_storage"
    );
    assert_eq!(h.generation(), generation);
    assert!(h.take_removal_notice().is_none());
    assert!(
        std::str::from_utf8(h.vault().load(&a.account_id).unwrap().unwrap().bytes())
            .unwrap()
            .contains("private-password")
    );
    assert_eq!(h.snapshot().account, Some(a));
    assert!(f.0.is_file());
}

#[test]
fn silent_network_expires_recovery_without_redial() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, id) = ready(Desktop::Windows);
    connect(&mut h, &id);
    h.sleep().unwrap();
    let g = h.wake().unwrap();
    assert_eq!(h.snapshot().calls[0].summary.phase, CallPhase::Recovering);
    std::thread::sleep(std::time::Duration::from_secs(10));
    h.tick(g, 10000).unwrap();
    assert!(h.snapshot().calls.is_empty());
    assert_eq!(h.native().invites, 0);
}

#[test]
fn outgoing_and_history_share_the_native_session() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, id) = ready(Desktop::MacOs);
    let dial = json!({"type":"dial","account_id":id,"request_id":"dial","target":"901"});
    assert_eq!(rpc(&mut h, dial.clone())["type"], "ok");
    assert_eq!(rpc(&mut h, dial)["type"], "ok");
    assert_eq!(h.native().invites, 1);
    let call = h.snapshot().calls[0].summary.call_id.clone();
    h.callback(
        h.generation(),
        Input::InviteResponse(call.clone(), 200, false),
    )
    .unwrap();
    assert_eq!(h.snapshot().calls[0].summary.phase, CallPhase::Connected);
    h.callback(h.generation(), Input::RemoteEnd(call)).unwrap();
    let page = rpc(
        &mut h,
        json!({"type":"listHistory","filter":"All","query":null,"cursor":null}),
    );
    assert_eq!(page["items"][0]["direction"], "Outgoing");
}
