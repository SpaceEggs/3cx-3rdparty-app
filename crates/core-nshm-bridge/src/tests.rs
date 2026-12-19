use super::*;
use core_call::{ExternalId, Incoming};
use core_diag::{ErrorCategory, FailureStep, Stage, EXCLUDED_CATEGORIES};
use serde_json::{json, Value};

const XML:&[u8]=br#"<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion>
<CryptoVersion>0</CryptoVersion><Extension>900</Extension><EXTGUID>fixture-guid</EXTGUID>
<AuthID>fixture-id</AuthID><AuthPass>fixture-password</AuthPass><ProvLink>fixture-url</ProvLink>
<PBXPublicAddr>example.test</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>"#;
fn clean(s: &str) {
    for secret in [
        "fixture-",
        "<tconfig>",
        "auth_pass",
        "verified_ok",
        "push_call_id",
        "dialog_id",
    ] {
        assert!(!s.contains(secret));
    }
}
fn rpc(e: &mut SoftphoneEngine, v: Value) -> Value {
    let wire = e.dispatch_ui_json(&v.to_string());
    clean(&wire);
    serde_json::from_str(&wire).unwrap()
}
fn write(e: &mut SoftphoneEngine, v: Value) {
    assert_eq!(rpc(e, v.clone()), json!({"type":"ok"}));
    let rev = e.revision;
    let n = e.effects.len();
    assert_eq!(rpc(e, v), json!({"type":"ok"}));
    assert_eq!((rev, n), (e.revision, e.effects.len()));
}
fn preview(e: &mut SoftphoneEngine) -> PreviewId {
    let handle = e.stage_config(XML).unwrap();
    let cmd = json!({"type":"previewImport","request_id":"preview","source_handle":handle});
    let r = rpc(e, cmd.clone());
    assert_eq!(r, rpc(e, cmd));
    assert_eq!(r["import"]["preview"]["extension"], "900");
    serde_json::from_value(r["import"]["preview_id"].clone()).unwrap()
}
fn commit(p: &PreviewId) -> Value {
    json!({"type":"commitImport","request_id":"commit","preview_id":p,"options":{}})
}
fn ready() -> (SoftphoneEngine, AccountId) {
    let mut e = SoftphoneEngine::new(Platform::Ios);
    let p = preview(&mut e);
    assert_eq!(
        e.for_verification(&p)
            .unwrap()
            .secrets()
            .auth_id
            .expose_secret(),
        "fixture-id"
    );
    e.verify_preview_result(&p, true).unwrap();
    let r = rpc(&mut e, commit(&p));
    assert_eq!(r["type"], "accountState");
    let a = serde_json::from_value(r["account"]["account_id"].clone()).unwrap();
    e.apply_connection_health(
        &a,
        ConnectionHealth {
            network: NetworkKind::Wifi,
            registration: RegistrationState::Registered,
            media: MediaState::Ready,
            generation: 1,
            ..offline()
        },
    )
    .unwrap();
    (e, a)
}
fn push(e: &mut SoftphoneEngine, a: &AccountId) -> CallId {
    let before = e.revision;
    for _ in 0..2 {
        e.receive_incoming_push(Incoming {
            account: a.clone(),
            key: "fixture-key".into(),
            push_call_id: Some("fixture-push".into()),
            dialog_id: None,
            system_call_id: Some("fixture-system".into()),
        })
        .unwrap();
    }
    clean(&serde_json::to_string(&e.events_since(before).unwrap()).unwrap());
    let calls = e.snapshot().calls;
    assert_eq!(calls.len(), 1);
    assert_eq!(
        e.take_effects()
            .iter()
            .filter(|x| matches!(x, Effect::Ring(_)))
            .count(),
        1
    );
    calls[0].summary.call_id.clone()
}
fn history(e: &mut SoftphoneEngine) -> Vec<CallHistoryItem> {
    let r = rpc(
        e,
        json!({"type":"listHistory","filter":"All","query":null,"cursor":null}),
    );
    serde_json::from_value(r["items"].clone()).unwrap()
}
#[test]
fn hero_push_before_invite_consult_verify_and_reconcile() {
    let (mut e, a) = ready();
    e.register_push(&a, SecretString::new("fixture-token".into()))
        .unwrap();
    let b = push(&mut e, &a);
    e.caller_identity(&b, Some("Test Caller".into()), Some("101".into()))
        .unwrap();
    write(
        &mut e,
        json!({"type":"answer","call_id":b,"request_id":"answer"}),
    );
    assert!(!e
        .take_effects()
        .iter()
        .any(|x| matches!(x, Effect::Answer(_))));
    e.call_input(
        &a,
        Input::Bind(b.clone(), ExternalId::Dialog("fixture-dialog".into())),
    )
    .unwrap();
    assert_eq!(
        e.take_effects()
            .iter()
            .filter(|x| matches!(x, Effect::Answer(_)))
            .count(),
        1
    );
    e.call_input(&a, Input::Confirmed(b.clone())).unwrap();
    write(
        &mut e,
        json!({"type":"startConsult","call_id":b,"target":"102","request_id":"consult"}),
    );
    assert_eq!(e.snapshot().calls[0].summary.hold, HoldState::Holding);
    let seq = e
        .take_effects()
        .into_iter()
        .find_map(|x| match x {
            Effect::Renegotiate(_, true, n) => Some(n),
            _ => None,
        })
        .unwrap();
    e.call_input(&a, Input::HoldResponse(b.clone(), seq, 200))
        .unwrap();
    let c = e
        .take_effects()
        .into_iter()
        .find_map(|x| match x {
            Effect::Invite(id, _) => Some(id),
            _ => None,
        })
        .unwrap();
    e.call_input(&a, Input::InviteResponse(c.clone(), 200, false))
        .unwrap();
    write(
        &mut e,
        json!({"type":"completeTransfer","orig_call_id":b,"consult_call_id":c,"request_id":"transfer"}),
    );
    let seq = e
        .take_effects()
        .into_iter()
        .find_map(|x| match x {
            Effect::Replace(_, _, n) => Some(n),
            _ => None,
        })
        .unwrap();
    e.call_input(&a, Input::TransferResult(b.clone(), seq, true))
        .unwrap();
    assert_eq!(e.snapshot().calls.len(), 2);
    assert!(history(&mut e).is_empty());
    e.call_input(&a, Input::BridgeVerified(b.clone(), c.clone(), seq, true))
        .unwrap();
    assert!(e.snapshot().calls.is_empty());
    assert!(e.events.iter().any(|ev|matches!(&ev.payload,EngineEvent::TransferChanged{orig_call_id,consult_call_id:Some(other),state:TransferState::Completed} if orig_call_id==&b && other==&c)));
    let rows = history(&mut e);
    assert_eq!(rows.len(), 2);
    let mut row = rows
        .into_iter()
        .find(|r| r.call_id.as_ref() == Some(&b))
        .unwrap();
    assert_eq!(row.result, CallResult::Answered);
    assert_eq!(row.sync_status, SyncStatus::Pending);
    row.server_id = Some("remote-1".into());
    row.duration_sec = 42;
    e.commit_history_page(&a, None, Some("fixture-cursor".into()), vec![row])
        .unwrap();
    let rows = history(&mut e);
    assert_eq!(rows.len(), 2);
    let r = rows.iter().find(|r| r.peer_number == "101").unwrap();
    assert_eq!(
        (r.sync_status, r.source, r.duration_sec),
        (SyncStatus::Synced, HistorySource::Server, 42)
    );
}
#[test]
fn dial_route_dtmf_blind_and_replay() {
    let (mut e, a) = ready();
    let cmd = json!({"type":"dial","account_id":a,"target":"(123) 456-7890","request_id":"d"});
    write(&mut e, cmd.clone());
    let id = e.snapshot().calls[0].summary.call_id.clone();
    assert_eq!(
        e.take_effects(),
        [Effect::Invite(id.clone(), "1234567890".into())]
    );
    e.call_input(&a, Input::InviteResponse(id.clone(), 200, false))
        .unwrap();
    for v in [
        json!({"type":"mute","request_id":"m","call_id":id,"muted":true}),
        json!({"type":"selectRoute","request_id":"r","call_id":id,"route":"Bluetooth"}),
        json!({"type":"sendDtmf","request_id":"digit","call_id":id,"digit":"#"}),
    ] {
        write(&mut e, v)
    }
    assert!(e.snapshot().calls[0].summary.muted);
    assert_eq!(e.route(), AudioRoute::Bluetooth);
    e.on_headset_unplugged();
    assert_eq!(e.route(), AudioRoute::Earpiece);
    write(
        &mut e,
        json!({"type":"transferBlind","call_id":id,"target":"104","request_id":"blind"}),
    );
    let seq = e
        .take_effects()
        .into_iter()
        .find_map(|x| match x {
            Effect::Refer(_, _, n) => Some(n),
            _ => None,
        })
        .unwrap();
    e.call_input(&a, Input::TransferResult(id, seq, true))
        .unwrap();
    write(&mut e, cmd);
    assert!(e.snapshot().calls.is_empty());
    assert_eq!(history(&mut e).len(), 1);
    assert_eq!(
        rpc(
            &mut e,
            json!({"type":"dial","account_id":a,"target":"999","request_id":"d"})
        )["error"]["code"],
        "request_conflict"
    );
}
#[test]
fn host_boundary_and_handle_lifetime() {
    let mut e = SoftphoneEngine::new(Platform::Android);
    let handle = e.stage_config(XML).unwrap();
    e.source.as_mut().unwrap().expires = Instant::now();
    assert_eq!(
        rpc(
            &mut e,
            json!({"type":"previewImport","source_handle":handle,"request_id":"old"})
        )["type"],
        "error"
    );
    let p = preview(&mut e);
    let mut ids = std::collections::HashSet::new();
    for v in [
        json!({"type":"registerPush","token":"fixture-token"}),
        json!({"type":"verifyPreviewResult","preview_id":p,"verified_ok":true}),
        json!({"type":"previewImport","source_handle":"<tconfig>fixture-xml","request_id":"x"}),
        json!({"type":"previewImport","source_handle":"foo","xml":"fixture-xml","request_id":"y"}),
        json!({"type":"commitImport","preview_id":p,"options":{},"verified_ok":true,"request_id":"a"}),
        json!({"type":"commitImport","preview_id":p,"options":{"verified_ok":true},"request_id":"b"}),
        json!({"type":"getSnapshot","push_token":"fixture-token"}),
        json!({"type":"setPresence","profile":"Dnd"}),
        commit(&p),
    ] {
        let r = rpc(&mut e, v);
        assert_eq!(r["type"], "error");
        let err: EngineError = serde_json::from_value(r["error"].clone()).unwrap();
        assert_eq!(err.diag_id.len(), 16);
        assert!(ids.insert(err.diag_id));
    }
    assert!(e.active().is_err());
    e.verify_preview_result(&p, true).unwrap();
    write(
        &mut e,
        json!({"type":"cancelPreview","preview_id":p,"request_id":"cancel"}),
    );
    assert!(e.verify_preview_result(&p, true).is_err());
    assert!(e.snapshot().preview.is_none());
    assert_eq!(
        rpc(
            &mut e,
            json!({"type":"commitImport","preview_id":p,"options":{},"request_id":"late"})
        )["type"],
        "error"
    );
    clean(&e.dispatch_ui_json("fixture-malformed"));
}
#[test]
fn presence_label_only_changes_and_account_reset() {
    let (mut e, a) = ready();
    let labels = ProfileLabels {
        custom1: Some("Lunch 22".into()),
        custom2: Some("Trip".into()),
    };
    let before = e.revision;
    for _ in 0..2 {
        e.sync_presence(PresenceProfile::Available, labels.clone())
            .unwrap();
    }
    let events = e.events_since(before).unwrap();
    assert_eq!(events.len(), 1);
    assert!(
        matches!(&events[0].payload, EngineEvent::ReachabilityChanged { profile_labels, .. } if profile_labels == &labels)
    );
    assert_eq!(e.snapshot().profile_labels, labels);
    e.apply_connection_health(
        &a,
        ConnectionHealth {
            generation: 2,
            tunnel: TunnelState::Disconnected,
            ..offline()
        },
    )
    .unwrap();
    e.sync_presence(PresenceProfile::Available, labels.clone())
        .unwrap();
    assert_eq!(e.snapshot().profile_labels, ProfileLabels::default());
    e.apply_connection_health(
        &a,
        ConnectionHealth {
            generation: 3,
            network: NetworkKind::Wifi,
            tunnel: TunnelState::Connected,
            ..offline()
        },
    )
    .unwrap();
    e.sync_presence(PresenceProfile::Available, labels.clone())
        .unwrap();
    assert_eq!(e.snapshot().profile_labels, labels);
    write(
        &mut e,
        json!({"type":"removeAccount","account_id":a,"request_id":"remove"}),
    );
    assert_eq!(e.snapshot().profile_labels, ProfileLabels::default());
}
#[test]
fn presence_offline_and_gap_recovery() {
    let (mut e, a) = ready();
    let before = e.revision;
    for profile in ["Available", "Away", "Dnd", "Custom1", "Custom2"] {
        write(
            &mut e,
            json!({"type":"setPresence","profile":profile,"request_id":profile}),
        );
        let s = rpc(&mut e, json!({"type":"getSnapshot"}));
        assert_eq!(s["snapshot"]["status"]["indicator"], profile);
        assert_eq!(s["snapshot"]["status"]["readiness"], "ReadyToCall");
    }
    for (i, event) in e.events_since(before).unwrap().iter().enumerate() {
        assert_eq!(event.revision, before + i as u64 + 1);
    }
    e.sync_presence(
        PresenceProfile::Custom2,
        ProfileLabels {
            custom1: None,
            custom2: Some("Trip".into()),
        },
    )
    .unwrap();
    for generation in 2..CAPACITY as u64 + 3 {
        e.apply_connection_health(
            &a,
            ConnectionHealth {
                generation,
                ..offline()
            },
        )
        .unwrap();
    }
    assert_eq!(e.events_since(before).unwrap_err().code, "revision_gap");
    let r = rpc(&mut e, json!({"type":"getSnapshot"}));
    let s: UiSnapshot = serde_json::from_value(r["snapshot"].clone()).unwrap();
    assert_eq!(s.profile, PresenceProfile::Custom2);
    assert_eq!(s.profile_labels, ProfileLabels::default());
    assert_eq!(s.status.indicator, StatusIndicator::Offline);
    assert_eq!(s.status.readiness, Readiness::Offline);
    assert!(e.events_since(s.revision).unwrap().is_empty());
    assert!(e.apply_connection_health(&a, offline()).is_err());
    e.invalidate_device(&a).unwrap();
    assert_eq!(
        e.events_since(s.revision).unwrap()[0].revision,
        s.revision + 1
    );
}
#[test]
fn report_scope_is_one_shot_and_redacted() {
    let (mut e, a) = ready();
    e.register_push(&a, SecretString::new("fixture-token".into()))
        .unwrap();
    write(
        &mut e,
        json!({"type":"dial","account_id":a,"target":"5550123456","request_id":"d"}),
    );
    e.record_failure(
        Stage::Register,
        FailureStep::Authenticate,
        ErrorCategory::Authentication,
    );
    e.record_timing(Stage::PushReceive, 87);
    e.record_media(
        core_media::Codec::PCMA,
        core_media::MediaStatsTracker::default(),
    );
    let export = json!({"type":"exportDiagnostics"});
    assert_eq!(rpc(&mut e, export.clone())["type"], "error");
    let scope = rpc(&mut e, json!({"type":"previewDiagnostics"}));
    assert_eq!(scope["scope"]["excluded"], json!(EXCLUDED_CATEGORIES));
    let r = rpc(&mut e, export.clone());
    let raw = r["json"].as_str().unwrap();
    for s in [&a.0[..], "5550123456", "example.test"] {
        assert!(!raw.contains(s))
    }
    let report: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(report["network_kind"], "Wifi");
    assert_eq!(report["last_failure_stage"]["register"], "authenticate");
    assert_eq!(report["stage_timings_ms"]["push_receive"], 87);
    assert_eq!(report["negotiated_codec"], "PCMA");
    assert_eq!(rpc(&mut e, export)["type"], "error");
}
#[test]
fn removal_isolates_events_history_and_cached_responses() {
    let (mut e, a) = ready();
    let b = push(&mut e, &a);
    write(
        &mut e,
        json!({"type":"decline","request_id":"decline","call_id":b}),
    );
    assert_eq!(history(&mut e)[0].result, CallResult::Declined);
    let old = e.revision - 1;
    write(
        &mut e,
        json!({"type":"removeAccount","account_id":a,"request_id":"remove"}),
    );
    assert!(e.events_since(old).is_err());
    assert!(e.snapshot().account.is_none());
    assert!(e
        .receive_incoming_push(Incoming {
            account: a,
            key: "k".into(),
            dialog_id: None,
            system_call_id: None,
            push_call_id: Some("p".into())
        })
        .is_err());
    assert!(e.receipts["commit"].response.is_none());
}
#[test]
fn singleton_survives_ui_reattach() {
    let a = SoftphoneEngine::shared(Platform::MacOs);
    let b = std::thread::spawn(|| SoftphoneEngine::shared(Platform::MacOs))
        .join()
        .unwrap();
    assert!(std::ptr::eq(a, b));
}
#[test]
fn strict_typescript_examples_round_trip_exactly() {
    fn check<T: serde::de::DeserializeOwned + serde::Serialize>(rows: &Value, n: usize) {
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), n);
        for v in rows {
            let decoded: T = serde_json::from_value(v.clone()).unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), *v);
        }
    }
    let ts = include_str!("../../../app/src/bridge/contracts.test.ts");
    let json = ts
        .split_once("const examples = ")
        .unwrap()
        .1
        .split_once(" satisfies")
        .unwrap()
        .0;
    let examples: Value = serde_json::from_str(json).unwrap();
    check::<UiCommand>(&examples["commands"], 24);
    check::<UiResponse>(&examples["responses"], 8);
    check::<UiEvent>(&examples["events"], 15);
}

#[test]
fn server_pagination_filter_and_offline_cache_are_account_scoped() {
    let (mut e, a) = ready();
    let b = push(&mut e, &a);
    e.call_input(
        &a,
        Input::AnsweredElsewhere(a.clone(), "fixture-key".into()),
    )
    .unwrap();
    let mut item = history(&mut e).pop().unwrap();
    assert_eq!(item.call_id, Some(b));
    assert_eq!(item.result, CallResult::Answered);
    item.call_id = None;
    item.anonymous = false;
    item.peer_name = Some("Synthetic User".into());
    item.peer_number = "123".into();
    item.result = CallResult::Missed;
    let rows: Vec<_> = (0..51)
        .map(|i| CallHistoryItem {
            server_id: Some(format!("row-{i}")),
            ..item.clone()
        })
        .collect();
    assert!(e
        .commit_history_page(&AccountId("other".into()), None, None, rows.clone())
        .is_err());
    e.commit_history_page(&a, None, Some("fixture-server-cursor".into()), rows)
        .unwrap();
    e.apply_connection_health(
        &a,
        ConnectionHealth {
            generation: 2,
            ..offline()
        },
    )
    .unwrap();
    assert_eq!(e.snapshot().missed_count, 51);
    let mut cmd = json!({"type":"listHistory","cursor":null,"filter":"Missed","query":"synthetic"});
    let first = rpc(&mut e, cmd.clone());
    assert_eq!(first["items"].as_array().unwrap().len(), 50);
    assert!(first["next"].is_string());
    cmd["cursor"] = first["next"].clone();
    let last = rpc(&mut e, cmd);
    assert_eq!(last["items"].as_array().unwrap().len(), 1);
    assert!(last["next"].is_null());
    assert!(!first["items"]
        .as_array()
        .unwrap()
        .contains(&last["items"][0]));
}

#[test]
fn invalidation_blocks_late_push_until_reregistered() {
    let (mut e, a) = ready();
    e.dispatch_host(HostCommand::InvalidateDevice(a.clone()))
        .unwrap();
    let late = Incoming {
        account: a.clone(),
        key: "fixture-key".into(),
        push_call_id: Some("fixture-push".into()),
        dialog_id: None,
        system_call_id: None,
    };
    assert_eq!(
        e.dispatch_host(HostCommand::ReceiveIncomingPush(late))
            .unwrap_err()
            .code,
        "device_invalidated"
    );
    assert!(e.snapshot().calls.is_empty());
    e.dispatch_host(HostCommand::RegisterPush {
        account_id: a.clone(),
        token: SecretString::new("fixture-token".into()),
    })
    .unwrap();
    push(&mut e, &a);
    assert_eq!(e.snapshot().health.push, PushReachability::Reachable);
}

#[test]
fn team_contacts_groups_external_and_voicemail_recording_quality_state() {
    let (mut e, a) = ready();
    let groups = vec![ContactGroup {
        id: "g1".into(),
        name: "销售".into(),
    }];
    let contacts = vec![ContactEntry {
        id: "team:101".into(),
        external: false,
        display_name: "Alice".into(),
        extension: Some("101".into()),
        number: None,
        group_ids: vec!["g1".into()],
        presence: None,
        avatar: None,
    }];
    e.sync_contacts(&a, groups.clone(), contacts.clone())
        .unwrap();
    let s = e.snapshot();
    assert_eq!(s.contact_groups, groups);
    assert_eq!(s.contacts, contacts);
    assert_eq!(s.accounts.len(), 1);
    assert!(s.accounts[0].active);
    assert_eq!(s.accounts[0].account_id, a);
    let internal = CallHistoryItem {
        account_id: a.clone(),
        server_id: Some("srv-1".into()),
        call_id: None,
        direction: CallDirection::Incoming,
        peer_name: Some("Alice".into()),
        peer_number: "101".into(),
        anonymous: false,
        result: CallResult::Answered,
        started_at_utc: 10,
        answered_at_utc: Some(11),
        ended_at_utc: Some(20),
        duration_sec: 9,
        source: HistorySource::Server,
        sync_status: SyncStatus::Synced,
    };
    let mut external = internal.clone();
    external.server_id = Some("srv-2".into());
    external.peer_name = Some("外部客户".into());
    external.peer_number = "+8613900001111".into();
    e.commit_history_page(&a, None, None, vec![internal, external])
        .unwrap();
    let s = e.snapshot();
    assert_eq!(s.contacts.len(), 2);
    let ext = s.contacts.iter().find(|c| c.external).unwrap();
    assert_eq!(ext.display_name, "外部客户");
    assert_eq!(ext.number.as_deref(), Some("+8613900001111"));

    e.sync_voicemails(
        &a,
        vec![VoicemailItem {
            id: "vm-1".into(),
            from_name: Some("Alice".into()),
            from_number: "101".into(),
            received_at_utc: 100,
            duration_sec: 12,
            unread: true,
            transcript: Some("请回电".into()),
        }],
    )
    .unwrap();
    assert!(e.snapshot().voicemails[0].unread);
    write(
        &mut e,
        json!({"type":"markVoicemailRead","voicemail_id":"vm-1","request_id":"read-vm"}),
    );
    assert!(!e.snapshot().voicemails[0].unread);
    assert_eq!(
        rpc(
            &mut e,
            json!({"type":"markVoicemailRead","voicemail_id":"missing","request_id":"read-missing"})
        )["type"],
        "error"
    );

    let recording = RecordingItem {
        id: "rec-1".into(),
        peer_name: Some("Alice".into()),
        peer_number: "101".into(),
        direction: CallDirection::Incoming,
        started_at_utc: 10,
        duration_sec: 9,
        summary: None,
        has_transcription: false,
        transcript: None,
    };
    e.sync_recordings(&a, false, vec![recording.clone()])
        .unwrap();
    assert!(!e.snapshot().recordings_permitted);
    assert!(e.snapshot().recordings.is_empty());
    e.sync_recordings(&a, true, vec![recording.clone()])
        .unwrap();
    assert!(e.snapshot().recordings_permitted);
    assert_eq!(e.snapshot().recordings, vec![recording]);

    let mut reports = BTreeMap::new();
    reports.insert(
        "srv-1".into(),
        QualityReport {
            call_key: "srv-1".into(),
            grade: Some("Good".into()),
            mos: Some(4.2),
            jitter_ms: Some(5.0),
            packet_loss_pct: Some(0.1),
            latency_ms: Some(32.0),
            codec: Some("PCMA".into()),
        },
    );
    e.sync_quality_reports(&a, reports.clone()).unwrap();
    assert_eq!(e.snapshot().quality_reports, reports);
}

#[test]
fn multi_account_add_switch_is_single_active_and_preserves_history() {
    let (mut e, first) = ready();
    e.commit_history_page(
        &first,
        None,
        None,
        vec![CallHistoryItem {
            account_id: first.clone(),
            server_id: Some("a-row".into()),
            call_id: None,
            direction: CallDirection::Incoming,
            peer_name: None,
            peer_number: "111".into(),
            anonymous: false,
            result: CallResult::Missed,
            started_at_utc: 1,
            answered_at_utc: None,
            ended_at_utc: None,
            duration_sec: 0,
            source: HistorySource::Server,
            sync_status: SyncStatus::Synced,
        }],
    )
    .unwrap();
    let xml2 = String::from_utf8(XML.to_vec())
        .unwrap()
        .replace("<Extension>900</Extension>", "<Extension>901</Extension>")
        .replace("fixture-guid", "fixture-guid-2");
    let handle = e.stage_config(xml2.as_bytes()).unwrap();
    let p = serde_json::from_value::<PreviewId>(
        rpc(
            &mut e,
            json!({"type":"previewImport","request_id":"p2","source_handle":handle}),
        )["import"]["preview_id"]
            .clone(),
    )
    .unwrap();
    e.verify_preview_result(&p, true).unwrap();
    let r = rpc(
        &mut e,
        json!({"type":"commitImport","request_id":"c2","preview_id":p,"options":{"add_account":true}}),
    );
    assert_eq!(r["type"], "accountState");
    let second: AccountId = serde_json::from_value(r["account"]["account_id"].clone()).unwrap();
    assert_ne!(first, second);
    let s = e.snapshot();
    assert_eq!(s.accounts.len(), 2);
    assert_eq!(s.account.as_ref().map(|a| &a.account_id), Some(&second));
    assert_eq!(s.accounts.iter().filter(|a| a.active).count(), 1);
    let switched = rpc(
        &mut e,
        json!({"type":"switchAccount","request_id":"sw","account_id":first}),
    );
    assert_eq!(switched["type"], "accountState");
    assert_eq!(
        e.snapshot().account.as_ref().map(|a| &a.account_id),
        Some(&first)
    );
    assert_eq!(
        rpc(
            &mut e,
            json!({"type":"switchAccount","request_id":"sw2","account_id":second})
        )["type"],
        "accountState"
    );
    assert_eq!(
        e.snapshot().account.as_ref().map(|a| &a.account_id),
        Some(&second)
    );
    assert!(history(&mut e).is_empty());
    rpc(
        &mut e,
        json!({"type":"switchAccount","request_id":"sw3","account_id":first}),
    );
    assert_eq!(history(&mut e).len(), 1);
}
