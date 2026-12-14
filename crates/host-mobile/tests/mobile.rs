#![forbid(unsafe_code)]
use core_account::{parse_3cxconfig, CredentialChange, ImportError, SecretString, StagedImport};
use core_call::{Effect, EndReason, Input};
use core_model::*;
use core_nshm_bridge::{AudioRoute, ImportOptions, UiCommand, UiResponse};
use host_mobile::{evidence::*, *};
use std::{cell::RefCell, rc::Rc, sync::Mutex};

static PROCESS: Mutex<()> = Mutex::new(());
const IOS: PushChannel = PushChannel::IosPushKit {
    env: ApnsEnvironment::Production,
};
const FCM: PushChannel = PushChannel::AndroidFcmGms;
const HMS: PushChannel = PushChannel::AndroidHuaweiHmsCn;
const SECRET: &str = "synthetic-private-token";
fn token() -> SecretString {
    SecretString::new(SECRET.into())
}
fn source(ext: u16) -> StagedImport {
    parse_3cxconfig(format!("<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>{ext}</Extension><EXTGUID>synthetic-{ext}</EXTGUID><AuthID>synthetic-id</AuthID><AuthPass>synthetic-password</AuthPass><ProvLink>synthetic-url</ProvLink><PBXPublicAddr>example.test</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>").as_bytes()).unwrap()
}
#[derive(Clone, Default)]
struct Adapter(
    Rc<RefCell<Vec<NativeAction>>>,
    Rc<RefCell<Option<BindingId>>>,
    Rc<RefCell<Vec<PushChannel>>>,
);
impl Adapter {
    fn drain(&self) -> Vec<NativeAction> {
        self.0.take()
    }
}
impl Native for Adapter {
    fn enqueue(&mut self, a: NativeAction) {
        self.0.borrow_mut().push(a)
    }
    fn load_registration(&self) -> Result<SavedRegistration> {
        Ok(SavedRegistration {
            source: source(900),
            id: self.1.borrow().ok_or(Error::Stale)?,
            token: token(),
        })
    }
    fn retire_binding(&mut self, id: BindingId) -> Result<()> {
        assert_eq!(self.1.take(), Some(id));
        Ok(())
    }
    fn unsupported_channels(&self) -> Result<Vec<PushChannel>> {
        Ok(self.2.borrow().clone())
    }
    fn mark_unsupported(&mut self, c: PushChannel) -> Result<()> {
        self.2.borrow_mut().push(c);
        Ok(())
    }
    fn credentials(
        &mut self,
        change: CredentialChange<'_>,
    ) -> std::result::Result<(), ImportError> {
        if !matches!(change,CredentialChange::Store{previous:Some(old),id,..} if old==id) {
            self.1.take();
        }
        Ok(())
    }
    fn save_binding(&mut self, b: &DeviceBinding) -> Result<()> {
        self.1.replace(Some(b.id));
        assert!(!b.token().expose_secret().is_empty());
        Ok(())
    }
}
type Host = MobileHost<Adapter>;
fn login(h: &mut Host, ext: u16) -> AccountId {
    let source_handle = h.stage_import(source(ext)).unwrap();
    let UiResponse::AccountPreview { import } = h
        .dispatch(UiCommand::PreviewImport {
            request_id: format!("preview-{ext}"),
            source_handle,
        })
        .unwrap()
    else {
        panic!()
    };
    h.verify(&import.preview_id, |s| {
        s.secrets().auth_id.expose_secret() == "synthetic-id"
    })
    .unwrap();
    let replace = h.snapshot().account.map(|s| s.account_id);
    let UiResponse::AccountState { account } = h
        .dispatch(UiCommand::CommitImport {
            request_id: format!("commit-{ext}"),
            preview_id: import.preview_id,
            options: ImportOptions {
                replace,
                ..Default::default()
            },
        })
        .unwrap()
    else {
        panic!()
    };
    account.account_id
}
fn ready(c: PushChannel) -> (Host, Adapter, AccountId, BindingId) {
    let n = Adapter::default();
    let mut h = Host::new(c.platform(), None, n.clone()).unwrap();
    let a = login(&mut h, 900);
    let id = h.bind(&a, None, c, token()).unwrap();
    (h, n, a, id)
}
fn key(k: &str) -> Correlation {
    Correlation::verified(k.into()).unwrap()
}
fn caller() -> Caller {
    Caller {
        name: Some("Test Caller".into()),
        number: Some("901".into()),
    }
}
fn ring(h: &mut Host, b: BindingId) -> CallId {
    h.push(b, key("call-a"), true, caller()).unwrap();
    h.snapshot().calls[0].summary.call_id.clone()
}
fn answer(h: &mut Host, id: &CallId) {
    assert!(matches!(
        h.dispatch(UiCommand::Answer {
            request_id: "answer".into(),
            call_id: id.clone()
        })
        .unwrap(),
        UiResponse::Ok {}
    ))
}
#[test]
fn p01_cold_locked_deferred_answer_and_view_recreation() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    for c in [IOS, FCM] {
        let (old, n, _, b) = ready(c);
        let installation = old.installation_id();
        assert!(matches!(
            Host::new(c.platform(), None, n.clone()),
            Err(Error::AlreadyRunning)
        ));
        drop(old);
        assert!(matches!(
            Host::cold_start(c.platform(), InstallationId::fresh().unwrap(), n.clone()),
            Err(Error::Stale)
        ));
        let mut h = Host::cold_start(c.platform(), installation, n.clone()).unwrap();
        let a = h.binding().unwrap().account.clone();
        let id = ring(&mut h, b);
        assert!(
            matches!(n.drain().as_slice(),[NativeAction::ReportIncoming{platform,id:i,caller:Caller{name:None,number:None}},NativeAction::RecoverTunnel(j)] if *platform==c.platform() && i==&id && j==i)
        );
        answer(&mut h, &id);
        answer(&mut h, &id);
        assert!(!n
            .drain()
            .iter()
            .any(|e| matches!(e, NativeAction::Call(Effect::Answer(_)))));
        for _ in 0..2 {
            h.invite(&a, key("call-a"), "dialog-a".into(), true, caller())
                .unwrap();
        }
        assert_eq!(
            n.drain()
                .iter()
                .filter(|e| matches!(e,NativeAction::Call(Effect::Answer(i)) if i==&id))
                .count(),
            1
        );
        assert_eq!(
            h.media_ready(&a, id.clone(), true, false),
            Err(Error::Rejected)
        );
        assert_eq!(h.snapshot().calls[0].summary.phase, CallPhase::Answering);
        h.media_ready(&a, id.clone(), true, true).unwrap();
        for _ in 0..2 {
            let json = h.dispatch_ui_json(r#"{"type":"getSnapshot"}"#).unwrap();
            assert!(json.contains("Connected") && json.contains(&id.0));
        }
        h.callback(&a, Input::RemoteEnd(id)).unwrap();
        assert!(h.snapshot().calls.is_empty());
        h.hide_locked_caller = false;
        n.drain();
        h.push(b, key("call-b"), true, caller()).unwrap();
        assert!(
            matches!(&n.drain()[0],NativeAction::ReportIncoming{caller:Caller{name:Some(name),number:Some(num)},..} if name=="Test Caller" && num=="901")
        );
    }
}
#[test]
fn p02_early_and_late_desktop_answer_and_same_number_distinct_dialogs() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, n, a, b) = ready(FCM);
    assert!(Correlation::verified("+123456".into()).is_err());
    h.callback(&a, Input::AnsweredElsewhere(a.clone(), "early".into()))
        .unwrap();
    h.push(b, key("early"), true, caller()).unwrap();
    assert!(n.drain().is_empty());
    let id = ring(&mut h, b);
    assert_eq!(ring(&mut h, b), id);
    h.invite(&a, key("call-a"), "dialog-a".into(), false, caller())
        .unwrap();
    h.invite(&a, key("call-b"), "dialog-b".into(), false, caller())
        .unwrap();
    h.push(b, key("call-b"), false, caller()).unwrap();
    assert_eq!(h.snapshot().calls.len(), 2);
    assert_eq!(
        n.drain()
            .iter()
            .filter(|v| matches!(v, NativeAction::ReportIncoming { .. }))
            .count(),
        2
    );
    for k in ["call-a", "call-b"] {
        for _ in 0..2 {
            h.callback(&a, Input::AnsweredElsewhere(a.clone(), k.into()))
                .unwrap();
            h.push(b, key(k), true, caller()).unwrap();
        }
    }
    let actions = n.drain();
    assert_eq!(
        actions
            .iter()
            .filter(|v| matches!(
                v,
                NativeAction::EndSystemCall(_, EndReason::AnsweredElsewhere)
            ))
            .count(),
        2
    );
    assert!(!actions
        .iter()
        .any(|v| matches!(v, NativeAction::ReportIncoming { .. })));
    assert_eq!(h.snapshot().missed_count, 0);
    assert!(h.snapshot().calls.is_empty());
}
#[test]
fn terminal_events_stop_once_and_block_late_invites() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    for reason in [
        EndReason::Cancelled,
        EndReason::InviteTimeout,
        EndReason::NetworkFailed,
    ] {
        let (mut h, n, a, b) = ready(IOS);
        let id = ring(&mut h, b);
        answer(&mut h, &id);
        n.drain();
        let event = match reason {
            EndReason::Cancelled => Input::CallerCancel(a.clone(), "call-a".into()),
            EndReason::InviteTimeout => Input::Expired(a.clone(), "call-a".into()),
            _ => Input::NetworkFailure(id.clone()),
        };
        h.callback(&a, event).unwrap();
        h.invite(&a, key("call-a"), "late".into(), true, caller())
            .unwrap();
        h.push(b, key("call-a"), true, caller()).unwrap();
        assert!(h.snapshot().calls.is_empty());
        let actions = n.drain();
        assert_eq!(
            actions
                .iter()
                .filter(|e| matches!(e,NativeAction::EndSystemCall(i,r) if *r==reason && i==&id))
                .count(),
            1
        );
        assert!(!actions.iter().any(|e| matches!(
            e,
            NativeAction::ReportIncoming { .. } | NativeAction::Call(Effect::Answer(_))
        )));
    }
}
#[test]
fn p03_generation_logout_switch_and_reinstall() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, n, a, b) = ready(IOS);
    let next = h
        .bind(
            &a,
            Some(b),
            IOS,
            SecretString::new("synthetic-rotated".into()),
        )
        .unwrap();
    assert_ne!(b, next);
    assert_eq!(h.bind(&a, Some(b), IOS, token()), Err(Error::Stale));
    assert!(matches!(n.drain().as_slice(),[NativeAction::Unbind(id)] if *id==b));
    assert_eq!(h.push(b, key("old"), true, caller()), Err(Error::Stale));
    ring(&mut h, next);
    h.callback(&a, Input::CallerCancel(a.clone(), "call-a".into()))
        .unwrap();
    n.drain();
    let other = login(&mut h, 902);
    assert!(matches!(n.drain().as_slice(),[NativeAction::Unbind(id)] if *id==next));
    let current = h.bind(&other, None, IOS, token()).unwrap();
    assert_eq!(h.push(next, key("old"), true, caller()), Err(Error::Stale));
    assert_eq!(
        h.invite(&a, key("old"), "d".into(), false, caller()),
        Err(Error::Rejected)
    );
    h.dispatch(UiCommand::RemoveAccount {
        request_id: "logout".into(),
        account_id: other,
    })
    .unwrap();
    assert!(matches!(n.drain().as_slice(),[NativeAction::Unbind(id)] if *id==current));
    assert_eq!(
        h.push(current, key("old"), true, caller()),
        Err(Error::Stale)
    );
    assert!(h.snapshot().account.is_none() && n.drain().is_empty());
    drop(h);
    let new = Host::new(Platform::Ios, None, n.clone()).unwrap();
    let install = new.installation_id();
    assert!(install != b.installation_id);
    drop(new);
    assert!(matches!(
        Host::cold_start(Platform::Ios, b.installation_id, n),
        Err(Error::Stale)
    ));
}
#[test]
fn duplex_routing_and_cellular_hold_require_manual_resume() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, n, a, b) = ready(FCM);
    let id = ring(&mut h, b);
    h.invite(&a, key("call-a"), "dialog".into(), false, caller())
        .unwrap();
    answer(&mut h, &id);
    h.media_ready(&a, id.clone(), true, true).unwrap();
    n.drain();
    for route in [AudioRoute::Bluetooth, AudioRoute::Default] {
        h.dispatch(UiCommand::SelectRoute {
            request_id: format!("route-{route:?}"),
            call_id: id.clone(),
            route: route.clone(),
        })
        .unwrap();
        h.unplugged();
        assert_eq!(h.snapshot().route, AudioRoute::Earpiece);
        assert!(
            matches!(n.drain().as_slice(),[NativeAction::DuplexRoute(r),NativeAction::DuplexRoute(AudioRoute::Earpiece)] if *r==route)
        );
    }
    h.dispatch(UiCommand::Mute {
        request_id: "mute".into(),
        call_id: id.clone(),
        muted: true,
    })
    .unwrap();
    h.callback(&a, Input::Interrupted).unwrap();
    for held in [true, false] {
        let actions = n.drain();
        assert!(!actions
            .iter()
            .any(|e| matches!(e, NativeAction::Call(Effect::Microphone(_, true)))));
        let seq = actions
            .iter()
            .find_map(|e| match e {
                NativeAction::Call(Effect::Renegotiate(_, v, seq)) if *v == held => Some(*seq),
                _ => None,
            })
            .unwrap();
        h.callback(&a, Input::HoldResponse(id.clone(), seq, 200))
            .unwrap();
        if held {
            h.callback(&a, Input::InterruptionEnded).unwrap();
            assert_eq!(h.snapshot().calls[0].summary.hold, HoldState::Held);
            h.dispatch(UiCommand::Hold {
                request_id: "resume".into(),
                call_id: id.clone(),
                held: false,
            })
            .unwrap();
        }
    }
    let summary = &h.snapshot().calls[0].summary;
    assert_eq!(summary.hold, HoldState::Active);
    assert!(summary.muted);
    assert!(!n
        .drain()
        .iter()
        .any(|e| matches!(e, NativeAction::Call(Effect::Microphone(_, true)))));
}
fn context(c: PushChannel) -> TestContext {
    TestContext {
        case_id: CaseId::P01,
        os_and_device: OsAndDevice {
            os: c.platform(),
            version: [15, 0, 0],
            lab_model: 1.try_into().unwrap(),
        },
        app_build: 42.try_into().unwrap(),
        pbx_version: [20, 0, 0, 1],
        official_baseline_version: [20, 0, 0, 2],
        network: NetworkKind::Wifi,
        push_channel: Some(c),
    }
}
fn fixture() -> Trial {
    Trial {
        verified: true,
        physical_device: true,
        own_signed_app: true,
        real_pbx_call: true,
        official_compared: true,
        evidence_id: 7.try_into().unwrap(),
        actual: Observation::LockedCall {
            idle_minutes: 30,
            system_reclaimed_tested: true,
            system_reported: true,
            answered: true,
            bidirectional: true,
            timestamps_recorded: true,
        },
        p95_metrics: None,
    }
}
#[test]
fn hms_and_mainland_channels_need_independent_real_device_evidence() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, n, a, b) = ready(HMS);
    let xiaomi = PushChannel::AndroidChinaNonGmsOther {
        vendor: Vendor::Xiaomi,
    };
    assert_eq!(h.verdict(HMS), Verdict::InsufficientEvidence);
    let mut health = h.snapshot().health;
    health.push = PushReachability::Reachable;
    h.health(&a, health).unwrap();
    assert_eq!(h.snapshot().health.push, PushReachability::Pending);
    let mut log = AcceptanceEvidenceRecorder::default();
    for trial in [
        Trial {
            verified: false,
            ..fixture()
        },
        Trial {
            physical_device: false,
            ..fixture()
        },
        Trial {
            real_pbx_call: false,
            ..fixture()
        },
        Trial {
            own_signed_app: false,
            ..fixture()
        },
    ] {
        let row = log.record(context(HMS), Some(b), Some(trial));
        assert_eq!(row.verdict(), ResultVerdict::Untested);
        h.assess(b, row).unwrap();
        assert_eq!(h.verdict(HMS), Verdict::InsufficientEvidence);
    }
    for (actual, expected) in [
        (
            Observation::OfficialBaselineBlocked,
            Verdict::EnvironmentBlocked,
        ),
        (
            Observation::UnsupportedBinding,
            Verdict::ConfirmedUnsupported,
        ),
    ] {
        let row = log.record(
            context(HMS),
            Some(b),
            Some(Trial {
                actual,
                ..fixture()
            }),
        );
        h.assess(b, row).unwrap();
        assert_eq!(h.verdict(HMS), expected);
        assert_eq!(row.verdict(), ResultVerdict::Blocked);
    }
    let passed = log.record(context(HMS), Some(b), Some(fixture()));
    assert_eq!(passed.verdict(), ResultVerdict::Blocked);
    drop(h);
    let mut h = Host::cold_start(Platform::Android, b.installation_id, n).unwrap();
    let a = h.binding().unwrap().account.clone();
    assert_eq!(h.assess(b, passed), Err(Error::Unsupported));
    assert_eq!(h.snapshot().health.push, PushReachability::ForegroundOnly);
    assert_eq!(
        h.push(b, key("call"), true, caller()),
        Err(Error::Unsupported)
    );
    let next = h.bind(&a, Some(b), xiaomi, token()).unwrap();
    assert_eq!(h.verdict(xiaomi), Verdict::InsufficientEvidence);
    assert_eq!(h.assess(next, passed), Err(Error::Invalid));
    let row = log.record(context(xiaomi), Some(next), Some(fixture()));
    h.assess(next, row).unwrap();
    assert_eq!(h.snapshot().health.push, PushReachability::Reachable);
    let rotated = h.bind(&a, Some(next), xiaomi, token()).unwrap();
    assert_eq!(h.assess(rotated, row), Err(Error::Invalid));
    h.invalidate(rotated).unwrap();
    assert_eq!(
        h.push(rotated, key("late"), true, caller()),
        Err(Error::Stale)
    );
    assert_eq!(h.snapshot().health.push, PushReachability::Pending);
}
#[test]
fn s01_no_raw_token_config_or_correlation_in_debug_ipc_or_evidence() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, _, _, b) = ready(IOS);
    let rev = h.snapshot().revision;
    h.push(b, key("synthetic-correlation"), true, caller())
        .unwrap();
    let mut log = AcceptanceEvidenceRecorder::default();
    log.record(context(IOS), Some(b), Some(fixture()));
    let snapshot = h.dispatch_ui_json(r#"{"type":"getSnapshot"}"#).unwrap();
    let diagnostics = h
        .dispatch_ui_json(r#"{"type":"exportDiagnostics"}"#)
        .unwrap();
    let output = format!(
        "{h:?} {:?} {:?} {log:?} {} {} {} {} {}",
        h.binding(),
        token(),
        log.export().unwrap(),
        serde_json::to_string(&h.snapshot()).unwrap(),
        serde_json::to_string(&h.events_since(rev).unwrap()).unwrap(),
        snapshot,
        diagnostics
    );
    for forbidden in [
        "synthetic-",
        SECRET,
        "<tconfig>",
        "Test Caller",
        "push_call_id",
        "generation_key",
    ] {
        assert!(!output.contains(forbidden))
    }
    assert!(h
        .dispatch_ui_json(r#"{"type":"registerPush","token":"synthetic-private-token"}"#)
        .is_err());
}
#[test]
fn deferred_answer_deadline_runs_without_a_view_or_signaling() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, n, a, b) = ready(IOS);
    let id = ring(&mut h, b);
    answer(&mut h, &id);
    std::thread::sleep(std::time::Duration::from_millis(10010));
    h.callback(&a, Input::Tick).unwrap();
    assert!(n
        .drain()
        .iter()
        .any(|e| matches!(e, NativeAction::EndSystemCall(_, EndReason::InviteTimeout))));
    assert!(h.snapshot().calls.is_empty());
}

#[test]
fn old_generation_cannot_cancel_current_call_or_leak_into_new_account() {
    let _guard = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, n, a, b) = ready(FCM);
    let next = h.bind(&a, Some(b), FCM, token()).unwrap();
    h.push(next, key("call-a"), false, caller()).unwrap();
    assert_eq!(
        h.end_push(b, key("call-a"), PushEnd::Cancelled),
        Err(Error::Stale)
    );
    let before = h.snapshot();
    assert_eq!(before.calls[0].peer_name.as_deref(), Some("Test Caller"));
    h.end_push(next, key("call-a"), PushEnd::AnsweredElsewhere)
        .unwrap();
    assert_eq!(h.snapshot().missed_count, 0);
    login(&mut h, 902);
    assert!(h.events_since(before.revision).is_err());
    let history = h
        .dispatch_ui_json(r#"{"type":"listHistory","filter":"All","query":null,"cursor":null}"#)
        .unwrap();
    assert!(!history.contains("Test Caller"));
    assert!(n.drain().iter().any(|e| matches!(
        e,
        NativeAction::EndSystemCall(_, EndReason::AnsweredElsewhere)
    )));
}
