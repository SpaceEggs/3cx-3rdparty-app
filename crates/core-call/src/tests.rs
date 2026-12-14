use super::*;
use Command::*;
use EndReason::*;
fn account() -> AccountId {
    AccountId("test".into())
}
fn ready() -> CallManager {
    let mut m = CallManager::default();
    m.set_preflight(account(), true, true);
    m
}
fn run(m: &mut CallManager, input: Input) -> Vec<Effect> {
    let last = m.revision;
    let events = m.handle(m.now, input);
    for (n, e) in events.iter().enumerate() {
        assert_eq!(e.revision, last + n as u64 + 1)
    }
    assert!(m.calls.values().filter(|c| c.mic_enabled()).count() <= 1);
    assert!(m.count() <= 2);
    events.into_iter().map(|e| e.payload).collect()
}
fn cmd(m: &mut CallManager, c: Command) -> Vec<Effect> {
    run(m, Input::Command(format!("req-{}", m.revision), c))
}
fn dial(m: &mut CallManager) -> CallId {
    cmd(m, Dial(account(), "001-23".into()))
        .into_iter()
        .find_map(|e| match e {
            Effect::Invite(i, t) if t == "00123" => Some(i),
            _ => None,
        })
        .unwrap()
}
fn connected() -> (CallManager, CallId) {
    let mut m = ready();
    let i = dial(&mut m);
    m.handle(100, Input::InviteResponse(i.clone(), 200, false));
    (m, i)
}
fn incoming(k: &str, sip: bool) -> Input {
    Input::Incoming(Incoming {
        account: account(),
        key: k.into(),
        dialog_id: sip.then(|| format!("dialog-{k}")),
        system_call_id: Some(format!("system-{k}")),
        push_call_id: (!sip).then(|| format!("push-{k}")),
    })
}
fn ring(m: &mut CallManager, k: &str, sip: bool) -> CallId {
    run(m, incoming(k, sip))
        .into_iter()
        .find_map(|e| {
            if let Effect::Ring(i) = e {
                Some(i)
            } else {
                None
            }
        })
        .unwrap()
}
fn negotiation(e: &[Effect], hold: bool) -> u64 {
    e.iter()
        .find_map(|e| match e {
            Effect::Renegotiate(_, h, s) if *h == hold => Some(*s),
            _ => None,
        })
        .unwrap()
}
#[test]
fn targets_preserve_prefix_and_reject_pastes() {
    for (input, expected) in [
        (" 0(20) 1234-5678 ", "02012345678"),
        ("+1 (212) 555-0199", "+12125550199"),
        (" *09# ", "*09#"),
        ("001-02", "00102"),
        ("020 123 4567", "0201234567"),
    ] {
        assert_eq!(sanitize_target(input).unwrap(), expected)
    }
    for t in [
        "",
        " + ",
        "one",
        "12+3",
        "101,102",
        "101;102",
        "101\n102",
        "101\t102",
        "101 102",
        "12345 67890",
        "1234567890 1234567890",
        "101\u{2028}102",
        "(101) (102)",
        "101\0",
    ] {
        assert!(sanitize_target(t).is_err(), "{t:?}")
    }
}
#[test]
fn preflight_idempotency_early_media_and_termination() {
    let mut m = CallManager::default();
    for (registered, audio) in [(false, true), (true, false)] {
        m.set_preflight(account(), registered, audio);
        assert!(matches!(
            cmd(&mut m, Dial(account(), "123".into())).as_slice(),
            [Effect::Failed(_)]
        ))
    }
    m.set_preflight(account(), true, true);
    let i = dial(&mut m);
    run(
        &mut m,
        Input::Bind(i.clone(), ExternalId::Dialog("d".into())),
    );
    assert_eq!(
        m.lookup(&account(), &ExternalId::Dialog("d".into())),
        Some(i.clone())
    );
    let response = |s, media| Input::InviteResponse(i.clone(), s, media);
    assert_eq!(
        run(&mut m, response(180, false)),
        [Effect::Ringback(i.clone(), true)]
    );
    run(&mut m, response(183, false));
    assert!(m.calls[&i].ringback);
    assert!(run(&mut m, response(183, true)).contains(&Effect::Ringback(i.clone(), false)));
    assert_eq!(m.calls[&i].summary.phase, EarlyMedia);
    assert!(run(&mut m, response(180, false)).is_empty());
    m.handle(500, response(200, false));
    assert_eq!(m.calls[&i].duration_ms(1500), 1000);
    let dtmf = || Input::Command("tone".into(), Dtmf(i.clone(), '#'));
    assert_eq!(run(&mut m, dtmf()), [Effect::Dtmf(i.clone(), '#')]);
    assert!(run(&mut m, dtmf()).is_empty());
    assert_eq!(
        cmd(&mut m, Route(i.clone(), "bluetooth".into())),
        [Effect::Route(i.clone(), "bluetooth".into())]
    );
    let end = m.handle(2000, Input::Command("end".into(), End(i.clone())));
    assert_eq!(
        end.iter()
            .filter(|e| e.payload == Effect::Release(i.clone(), Hangup, 1500))
            .count(),
        1
    );
    assert!(run(&mut m, Input::RemoteEnd(i.clone())).is_empty());
    assert_eq!(m.calls[&i].duration_ms(5000), 1500);
}
#[test]
fn cancel_crosses_success_and_replayed_dial() {
    let mut m = ready();
    let i = dial(&mut m);
    assert!(cmd(&mut m, End(i.clone())).contains(&Effect::Cancel(i.clone())));
    assert_eq!(
        run(&mut m, Input::InviteResponse(i.clone(), 200, false)),
        [Effect::Ack(i.clone()), Effect::Bye(i.clone())]
    );
    assert_eq!(
        run(&mut m, Input::InviteResponse(i.clone(), 200, false)),
        [Effect::Ack(i.clone())]
    );
    assert_eq!(m.calls[&i].result, Some(Cancelled));
    assert!(run(
        &mut m,
        Input::Command("req-0".into(), Dial(account(), "123".into()))
    )
    .is_empty());
}
#[test]
fn outgoing_failure_reasons() {
    for (code, reason) in [
        (486, Busy),
        (603, Declined),
        (408, NoAnswer),
        (503, NetworkFailed),
        (487, Cancelled),
    ] {
        let mut m = ready();
        let i = dial(&mut m);
        run(&mut m, Input::InviteResponse(i.clone(), code, false));
        assert_eq!(m.calls[&i].result, Some(reason))
    }
}
#[test]
fn push_and_invite_both_orders_deferred_and_cancelled() {
    for sip in [false, true] {
        let mut m = ready();
        let id = ring(&mut m, "a", sip);
        assert!(run(&mut m, incoming("a", sip)).is_empty());
        let first = cmd(&mut m, Answer(id.clone()));
        let second = run(&mut m, incoming("a", !sip));
        assert_eq!(first.contains(&Effect::Answer(id.clone())), sip);
        assert_eq!(second.contains(&Effect::Answer(id.clone())), !sip);
        assert!(!second.contains(&Effect::Ring(id.clone())));
        assert_eq!(m.calls[&id].summary.phase, Answering);
        for ext in [
            ExternalId::Dialog("dialog-a".into()),
            ExternalId::System("system-a".into()),
            ExternalId::Push("push-a".into()),
        ] {
            assert_eq!(m.lookup(&account(), &ext), Some(id.clone()))
        }
        run(&mut m, Input::CallerCancel(account(), "a".into()));
        run(&mut m, Input::Confirmed(id.clone()));
        cmd(&mut m, Answer(id.clone()));
        assert!(run(&mut m, incoming("a", false)).is_empty());
        assert_eq!(m.calls[&id].result, Some(Cancelled))
    }
}
#[test]
fn other_device_and_expired_intent_cannot_resurrect() {
    let mut m = ready();
    let id = ring(&mut m, "a", false);
    run(&mut m, Input::AnsweredElsewhere(account(), "a".into()));
    assert_eq!(m.calls[&id].result, Some(AnsweredElsewhere));
    assert!(run(&mut m, incoming("a", true)).is_empty());
    run(&mut m, Input::CallerCancel(account(), "early".into()));
    assert!(run(&mut m, incoming("early", false)).is_empty());
    let b = ring(&mut m, "b", false);
    cmd(&mut m, Answer(b.clone()));
    m.handle(10000, incoming("b", true));
    assert_eq!(m.calls[&b].result, Some(InviteTimeout));
    assert_eq!(m.count(), 0)
}
#[test]
fn hold_rollback_interruption_and_remote_hold() {
    let (mut m, i) = connected();
    let seq = negotiation(&cmd(&mut m, Hold(i.clone(), true)), true);
    assert_eq!(m.calls[&i].summary.hold, Holding);
    assert!(!m.calls[&i].mic_enabled());
    run(&mut m, Input::HoldResponse(i.clone(), seq, 488));
    assert!(m.calls[&i].mic_enabled());
    run(&mut m, Input::RemoteHold(i.clone(), true));
    assert_eq!(m.calls[&i].summary.hold, RemoteHeld);
    assert!(!m.calls[&i].summary.muted);
    run(&mut m, Input::RemoteHold(i.clone(), false));
    cmd(&mut m, Mute(i.clone(), true));
    let next = negotiation(&run(&mut m, Input::Interrupted), true);
    run(&mut m, Input::HoldResponse(i.clone(), seq, 200));
    assert_eq!(m.calls[&i].summary.hold, Holding);
    run(&mut m, Input::HoldResponse(i.clone(), next, 200));
    run(&mut m, Input::InterruptionEnded);
    assert_eq!(m.calls[&i].summary.hold, Held);
    assert_eq!(m.calls[&i].duration_ms(3100), 3000);
    for status in [488, 200] {
        let s = negotiation(&cmd(&mut m, Hold(i.clone(), false)), false);
        run(&mut m, Input::HoldResponse(i.clone(), s, status));
        assert_eq!(
            m.calls[&i].summary.hold,
            if status == 488 { Held } else { Active }
        );
        assert!(m.calls[&i].summary.muted);
        assert!(!m.calls[&i].mic_enabled());
    }
}
#[test]
fn answer_second_after_first_hold_and_busy_third() {
    let (mut m, i) = connected();
    let b = ring(&mut m, "b", true);
    for code in [488, 200] {
        let e = cmd(&mut m, Answer(b.clone()));
        assert!(!e.contains(&Effect::Answer(b.clone())));
        let seq = negotiation(&e, true);
        let e = run(&mut m, Input::HoldResponse(i.clone(), seq, code));
        assert_eq!(e.contains(&Effect::Answer(b.clone())), code == 200);
        assert_eq!(m.calls[&i].mic_enabled(), code != 200)
    }
    run(&mut m, Input::Confirmed(b.clone()));
    assert!(m.calls[&b].mic_enabled());
    assert!(!m.calls[&i].mic_enabled());
    assert_eq!(
        run(&mut m, incoming("c", true)),
        [Effect::Busy("dialog-c".into(), 486)]
    )
}
#[test]
fn recovery_needs_both_and_cannot_extend_deadline() {
    for success in [true, false] {
        let (mut m, i) = connected();
        let events = m.handle(200, Input::Handoff);
        let s = events
            .iter()
            .find_map(|e| {
                if let Effect::VerifyDialogMedia(_, s) = e.payload {
                    Some(s)
                } else {
                    None
                }
            })
            .unwrap();
        run(&mut m, Input::Registered(account()));
        run(&mut m, Input::Verified(i.clone(), s, true, false));
        assert_eq!(m.calls[&i].summary.phase, Recovering);
        m.handle(10000, Input::Handoff);
        let events = m.handle(
            if success { 10199 } else { 10200 },
            Input::Verified(i.clone(), s, true, true),
        );
        assert!(!events
            .iter()
            .any(|e| matches!(e.payload, Effect::Invite(..))));
        assert_eq!(
            m.calls[&i].summary.phase,
            if success { Connected } else { Ended }
        );
        if !success {
            assert_eq!(m.calls[&i].result, Some(NetworkFailed))
        }
    }
}

fn notify(i: &CallId, seq: u64, status: u16) -> Option<Input> {
    let body = format!("SIP/2.0 {status} Transfer\r\n");
    let wire=format!("NOTIFY sip:a@pbx.invalid SIP/2.0\r\nVia: SIP/2.0/UDP pbx.invalid;branch=z9hG4bK-1\r\nFrom: <sip:b@pbx.invalid>;tag=b\r\nTo: <sip:a@pbx.invalid>;tag=a\r\nCall-ID: synthetic\r\nCSeq: 4 NOTIFY\r\nMax-Forwards: 70\r\nEvent: refer;id=3\r\nSubscription-State: terminated;reason=noresource\r\nContent-Type: message/sipfrag;version=2.0\r\nContent-Length: {}\r\n\r\n{body}",body.len());
    transfer_notify(
        i.clone(),
        seq,
        &core_sip::Message::parse(wire.as_bytes()).unwrap(),
    )
}
#[test]
fn blind_acceptance_waits_for_notify_and_never_resurrects() {
    for status in [200, 486, 603] {
        let (mut m, b) = connected();
        cmd(&mut m, Blind(b.clone(), "102".into()));
        let seq = m.calls[&b].transfer.unwrap();
        run(&mut m, Input::ReferResponse(b.clone(), seq, 202));
        assert!(notify(&b, seq, 180).is_none());
        assert_eq!(m.calls[&b].summary.transfer_state, TransferState::Pending);
        let timeout = m.handle(30100, Input::Tick);
        assert_eq!(timeout[0].payload, Effect::QueryTransfer(b.clone(), seq));
        if status == 603 {
            run(&mut m, Input::RemoteEnd(b.clone()));
        }
        run(&mut m, notify(&b, seq, status).unwrap());
        match status {
            200 => assert_eq!(m.calls[&b].result, Some(Transferred)),
            486 => {
                assert!(m.calls[&b].mic_enabled());
                assert_eq!(m.calls[&b].summary.transfer_state, TransferState::Failed)
            }
            _ => assert_eq!(m.calls[&b].result, Some(TransferFailed)),
        }
    }
}
fn consult() -> (CallManager, CallId, CallId) {
    let (mut m, b) = connected();
    let bad = cmd(
        &mut m,
        Consult(b.clone(), AccountId("other".into()), "103".into()),
    );
    assert!(matches!(bad.as_slice(), [Effect::Failed(_)]));
    let e = cmd(&mut m, Consult(b.clone(), account(), "103".into()));
    assert!(!e.iter().any(|e| matches!(e, Effect::Invite(..))));
    let seq = negotiation(&e, true);
    run(&mut m, Input::HoldResponse(b.clone(), seq, 200));
    let c = m.calls[&b].summary.consult_call_id.clone().unwrap();
    assert_eq!(m.calls[&b].summary.hold, Held);
    assert!(!m.can_complete(&b, &c));
    assert_eq!(
        run(&mut m, incoming("third", true)),
        [Effect::Busy("dialog-third".into(), 486)]
    );
    (m, b, c)
}
#[test]
fn consult_failed_or_cancelled_resumes_original() {
    for status in [486, 603, 408, 0] {
        let (mut m, b, c) = consult();
        let e = if status == 0 {
            cmd(&mut m, CancelConsult(b.clone(), c.clone()))
        } else {
            run(&mut m, Input::InviteResponse(c.clone(), status, false))
        };
        let seq = negotiation(&e, false);
        assert!(!m.calls[&b].mic_enabled());
        run(&mut m, Input::HoldResponse(b.clone(), seq, 200));
        assert!(m.calls[&b].mic_enabled());
        assert_eq!(m.count(), 1);
    }
}
#[test]
fn consult_requires_bridge_and_original() {
    for original_alive in [true, false] {
        let (mut m, b, c) = consult();
        run(&mut m, Input::InviteResponse(c.clone(), 200, false));
        assert!(m.can_complete(&b, &c));
        if !original_alive {
            run(&mut m, Input::RemoteEnd(b.clone()));
            assert!(!m.can_complete(&b, &c));
            assert!(m.calls[&c].mic_enabled());
            assert!(matches!(
                cmd(&mut m, Complete(b, c)).as_slice(),
                [Effect::Failed(_)]
            ));
            continue;
        }
        let seq = m.calls[&b].transfer.unwrap();
        assert!(
            cmd(&mut m, Complete(b.clone(), c.clone())).contains(&Effect::Replace(
                b.clone(),
                c.clone(),
                seq
            ))
        );
        run(&mut m, Input::ReferResponse(b.clone(), seq, 202));
        run(
            &mut m,
            Input::BridgeVerified(b.clone(), c.clone(), seq, true),
        );
        assert_eq!(m.count(), 2);
        let e = run(&mut m, notify(&b, seq, 200).unwrap());
        assert_eq!(e, [Effect::VerifyBridge(b.clone(), c.clone(), seq)]);
        assert_eq!(m.count(), 2);
        run(
            &mut m,
            Input::BridgeVerified(b.clone(), c.clone(), seq, true),
        );
        assert_eq!(m.count(), 0);
        assert_eq!(m.calls[&b].result, Some(Transferred));
        assert_eq!(m.calls[&c].result, Some(Transferred))
    }
}

#[test]
fn renewal_does_not_restart_audio_or_duration() {
    let (mut m, b) = connected();
    let before = m.snapshot();
    m.set_preflight(account(), true, true);
    assert!(m.handle(80100, Input::Registered(account())).is_empty());
    assert_eq!(m.snapshot(), before);
    assert!(m.calls[&b].mic_enabled());
    assert_eq!(m.calls[&b].duration_ms(80100), 80000);
    m.set_preflight(account(), false, true);
    assert_eq!(m.snapshot(), before);
}
#[test]
fn cancelled_invite_final_ack_and_remote_first_hangup() {
    let mut m = ready();
    let a = dial(&mut m);
    cmd(&mut m, End(a.clone()));
    assert_eq!(
        run(&mut m, Input::InviteResponse(a.clone(), 487, false)),
        [Effect::Ack(a.clone())]
    );
    let b = ring(&mut m, "b", true);
    cmd(&mut m, Answer(b.clone()));
    run(&mut m, Input::Confirmed(b.clone()));
    let released = run(&mut m, Input::RemoteEnd(b.clone()));
    assert!(released.contains(&Effect::Release(b.clone(), Hangup, 0)));
    assert!(cmd(&mut m, End(b)).is_empty());
}
#[test]
fn failed_bridge_restores_original_and_ignores_stale_success() {
    let (mut m, b, c) = consult();
    run(&mut m, Input::InviteResponse(c.clone(), 200, false));
    cmd(&mut m, Complete(b.clone(), c.clone()));
    let seq = m.calls[&b].transfer.unwrap();
    assert!(notify(&b, seq, 202).is_none());
    run(&mut m, notify(&b, seq, 200).unwrap());
    let released = run(
        &mut m,
        Input::BridgeVerified(b.clone(), c.clone(), seq, false),
    );
    let resume = negotiation(&released, false);
    run(&mut m, Input::HoldResponse(b.clone(), resume, 200));
    assert!(run(&mut m, Input::BridgeVerified(b.clone(), c, seq, true)).is_empty());
    assert!(m.calls[&b].mic_enabled());
    assert_eq!(m.calls[&b].summary.transfer_state, TransferState::Failed);
}
#[test]
fn cancelled_second_during_hold_restores_first_without_answering() {
    let (mut m, a) = connected();
    let b = ring(&mut m, "b", true);
    let seq = negotiation(&cmd(&mut m, Answer(b.clone())), true);
    run(&mut m, Input::CallerCancel(account(), "b".into()));
    let e = run(&mut m, Input::HoldResponse(a.clone(), seq, 200));
    assert!(!e.contains(&Effect::Answer(b)));
    let resume = negotiation(&e, false);
    run(&mut m, Input::HoldResponse(a.clone(), resume, 200));
    assert!(m.calls[&a].mic_enabled());
}
