use super::*;
use serde_json::{from_value, json, to_value};

fn healthy() -> ConnectionHealth {
    ConnectionHealth {
        network: NetworkKind::Wifi,
        tunnel: TunnelState::Connected,
        registration: RegistrationState::Registered,
        media: MediaState::Ready,
        push: PushReachability::Pending,
        generation: 7,
    }
}

#[test]
fn profiles_and_mobile_reachability_are_independent() {
    for (profile, indicator) in [
        (PresenceProfile::Dnd, StatusIndicator::Dnd),
        (PresenceProfile::Available, StatusIndicator::Available),
        (PresenceProfile::Away, StatusIndicator::Away),
        (PresenceProfile::Custom1, StatusIndicator::Custom1),
        (PresenceProfile::Custom2, StatusIndicator::Custom2),
    ] {
        for platform in [
            Platform::Android,
            Platform::Ios,
            Platform::MacOs,
            Platform::Windows,
        ] {
            let mut health = healthy();
            let status = derive_primary_status(platform, profile, &health);
            assert_eq!(status.indicator, indicator);
            assert_eq!(status.readiness, Readiness::ReadyToCall);
            assert_eq!(
                status.foreground_only,
                matches!(platform, Platform::Android | Platform::Ios)
            );
            health.push = PushReachability::Reachable;
            assert!(!derive_primary_status(platform, profile, &health).foreground_only);
        }
    }
}

#[test]
fn stale_registration_cannot_mask_failures() {
    for h in [
        ConnectionHealth {
            network: NetworkKind::Offline,
            ..healthy()
        },
        ConnectionHealth {
            tunnel: TunnelState::Failed,
            ..healthy()
        },
        ConnectionHealth {
            registration: RegistrationState::Expired,
            ..healthy()
        },
    ] {
        let status = derive_primary_status(Platform::Ios, PresenceProfile::Available, &h);
        assert_eq!(status.indicator, StatusIndicator::Offline);
        assert_eq!(status.readiness, Readiness::Offline);
    }
    let mut h = healthy();
    let status = |h: &ConnectionHealth| {
        derive_primary_status(Platform::Android, PresenceProfile::Away, h).readiness
    };
    h.media = MediaState::Unavailable;
    assert_eq!(status(&h), Readiness::MediaUnavailable);
    h.registration = RegistrationState::Rejected;
    assert_eq!(status(&h), Readiness::Reconfigure);
    h.registration = RegistrationState::CertificateInvalid;
    assert_eq!(status(&h), Readiness::CheckCertificate);
}

#[test]
fn unknown_zero_duration_is_not_missed() {
    let mut value = json!({"account_id":"a","direction":"Incoming","peer_number":"","anonymous":true,"started_at_utc":42,"duration_sec":0,"sync_status":"Pending","source":"Local"});
    for expected in [CallResult::Unknown, CallResult::Unknown, CallResult::Missed] {
        let item: CallHistoryItem = from_value(value.clone()).unwrap();
        assert_eq!(item.result, expected);
        value["result"] = if value.get("result").is_none() {
            json!("NewServerResult")
        } else {
            json!("Missed")
        };
    }
}

#[test]
fn ipc_roundtrip_is_allowlisted() {
    let event = EventEnvelope {
        revision: u64::MAX,
        request_id: Some("req".into()),
        payload: AccountPreview {
            extension: "0205".into(),
            account_name: None,
            pbx_host: "pbx.acme.test".into(),
            requires_identity_confirmation: false,
        },
    };
    let mut value = to_value(&event).unwrap();
    assert_eq!(value["payload"].as_object().unwrap().len(), 4);
    assert_eq!(
        from_value::<EventEnvelope<AccountPreview>>(value.clone()).unwrap(),
        event
    );
    value["payload"]["AuthPass"] = json!("synthetic");
    assert!(from_value::<EventEnvelope<AccountPreview>>(value).is_err());
}
