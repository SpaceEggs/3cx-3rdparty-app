use super::*;
use std::net::SocketAddr;
use MediaError::*;
use Protection::*;

fn local() -> SocketAddr {
    "192.0.2.10:4000".parse().unwrap()
}
fn base(policy: Protection) -> Negotiator {
    Negotiator::new(
        &[],
        Default::default(),
        Some(101),
        policy,
        Encapsulation::Tunnel,
    )
    .unwrap()
}

#[test]
fn config_filters_external_and_internal_lists_independently() {
    let config=core_account::parse_3cxconfig("<tconfig><ConfigVersion>1</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>999</Extension><AuthID>fixture</AuthID><AuthPass>fixture</AuthPass><PBXPublicAddr>example.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel><Codecs>Opus,PCMU,G.722,PCMA,G729,unrecognized</Codecs><ExtCodecs>G729,PCMU</ExtCodecs></tconfig>").unwrap();
    let offer = |external, caps| {
        Negotiator::from_settings(config.settings(), external, caps, AllowPlainRtp)
            .unwrap()
            .offer(local(), None)
            .unwrap()
    };
    let internal = offer(false, Default::default());
    assert!(internal.contains("RTP/AVP 8 0 101\r\n"));
    for codec in ["G722", "G729", "opus", "unrecognized"] {
        assert!(!internal.contains(codec))
    }
    let external = offer(true, Default::default());
    assert!(external.contains("RTP/AVP 0 101\r\n"));
    assert!(!external.contains("PCMA"));
    let enabled = offer(
        false,
        LocalMediaCapabilities {
            g722: true,
            opus: true,
            g729: true,
        },
    );
    for codec in ["G722/8000", "G729/8000", "opus/48000/2"] {
        assert!(enabled.contains(codec))
    }
}
#[test]
fn empty_intersection_and_invalid_static_remapping() {
    assert!(matches!(
        Negotiator::new(
            &["G729".into()],
            Default::default(),
            None,
            AllowPlainRtp,
            Encapsulation::Direct
        ),
        Err(NoCommonCodec)
    ));
    let n = base(AllowPlainRtp);
    for sdp in [
        "m=audio 9 RTP/AVP 9 18 111\na=rtpmap:111 opus/48000/2",
        "m=audio 9 RTP/AVP 8\na=rtpmap:8 G729/8000",
        "m=audio 9 RTP/AVP 99\nm=video 4 RTP/AVP 99\na=rtpmap:99 PCMA/8000",
    ] {
        assert!(matches!(n.answer(sdp, local(), None), Err(NoCommonCodec)));
    }
}
#[test]
fn preference_and_peer_telephone_event_payload() {
    let n = base(AllowPlainRtp);
    let peer = "m=audio 9000 RTP/AVP 0 8 117\r\na=rtpmap:117 telephone-event/8000\r\n";
    let (selected, sdp) = n.answer(peer, local(), None).unwrap();
    assert_eq!(selected.codec, Codec::PCMA);
    assert_eq!(selected.dtmf_pt, Some(117));
    assert!(sdp.contains("RTP/AVP 8 117\r\n"));
    assert_eq!(n.accept_answer(&sdp, None).unwrap().dtmf_pt, Some(117));
    let mut keys = DtmfSender::new(&selected);
    for (i, key) in "0123456789*#".chars().enumerate() {
        assert_eq!(
            keys.tap(i as u64, key),
            Some(TelephoneEvent {
                payload_type: 117,
                code: i as u8
            })
        );
        assert_eq!(keys.tap(i as u64, key), None);
    }
    assert_eq!(keys.tap(0, '0'), None);
    assert_eq!(keys.tap(12, 'A'), None);
    assert!(keys.tap(12, '#').is_some());
}
#[test]
fn no_event_without_negotiation_and_no_dynamic_collision() {
    let n = base(AllowPlainRtp);
    let selected = n.accept_answer("m=audio 9000 RTP/AVP 0", None).unwrap();
    assert_eq!(selected.codec, Codec::PCMU);
    assert_eq!(DtmfSender::new(&selected).tap(1, '5'), None);
    let opus = Negotiator::new(
        &["opus".into()],
        LocalMediaCapabilities {
            opus: true,
            ..Default::default()
        },
        Some(111),
        AllowPlainRtp,
        Encapsulation::Direct,
    )
    .unwrap();
    assert!(opus
        .offer(local(), None)
        .unwrap()
        .contains("RTP/AVP 112 111\r\n"));
}
#[test]
fn production_tunnel_does_not_replace_srtp() {
    let n = base(Protection::default());
    assert!(matches!(n.offer(local(), None), Err(ProtectionRequired)));
    let plain = "m=audio 9 RTP/AVP 8";
    assert!(matches!(
        n.answer(plain, local(), None),
        Err(ProtectionRequired)
    ));
    for crypto in ["","a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:bad","a=crypto:1 UNKNOWN inline:mock","a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA UNENCRYPTED_SRTP"]{
        assert!(matches!(n.answer(&format!("m=audio 9 RTP/SAVP 8\n{crypto}"),local(),None),Err(InvalidCrypto)));
    }
    let key = SdesKey::from_base64(&"A".repeat(40)).unwrap();
    assert!(matches!(
        base(AllowPlainRtp).accept_answer(plain, Some(&key)),
        Err(ProtectionRequired)
    ));
}
#[test]
fn secure_roundtrip_keeps_directional_keys_separate() {
    let n = base(RequireSrtp);
    let tx = SdesKey::from_base64(&"A".repeat(40)).unwrap();
    let rx = SdesKey::from_base64(&"B".repeat(40)).unwrap();
    let offer = n.offer(local(), Some(&tx)).unwrap();
    assert!(matches!(
        n.answer(&offer, local(), Some(&tx)),
        Err(InvalidCrypto)
    ));
    let (remote, answer) = n.answer(&offer, local(), Some(&rx)).unwrap();
    let session = n.accept_answer(&answer, Some(&tx)).unwrap();
    assert_eq!(remote.receive_key.unwrap().as_base64(), tx.as_base64());
    assert_eq!(session.receive_key.unwrap().as_base64(), rx.as_base64());
    assert_eq!(session.encapsulation, Encapsulation::Tunnel);
    assert!(!answer.contains(tx.as_base64()));
}
#[test]
fn duplex_routes_and_exclusive_aec_on_all_platforms() {
    for p in [
        Platform::Ios,
        Platform::Android,
        Platform::MacOs,
        Platform::Windows,
    ] {
        let mut manager = AudioDeviceManager::new(p);
        manager.set_aec(Aec::Software);
        manager.set_aec(Aec::System);
        assert_eq!(manager.aec(), Aec::System);
        manager.select_route(Route::Speaker);
        manager.select_route(Route::Bluetooth);
        assert_eq!(manager.input(), &Route::Bluetooth);
        assert_eq!(manager.output(), &Route::Bluetooth);
        let desktop = matches!(p, Platform::MacOs | Platform::Windows);
        if desktop {
            manager.select_route(Route::DesktopDevice("USB".into()));
        }
        assert_eq!(manager.headset_unplugged().is_some(), desktop);
        assert_eq!(manager.input(), manager.output());
        assert_eq!(
            *manager.output(),
            if desktop {
                Route::Default
            } else {
                Route::Earpiece
            }
        );
    }
}
#[test]
fn tx_rx_distinguish_silence_timeout_and_device_state() {
    let mut stats = MediaStatsTracker::default();
    stats.tx.packet(10, 2, 7, None);
    assert_eq!(stats.tx.status(10, 10), AudioStatus::Unverified);
    assert_eq!(stats.rx.status(10, 10), AudioStatus::NoPackets);
    stats.rx.packet(15, 0, 3, Some(false));
    assert_eq!(stats.rx.status(20, 10), AudioStatus::Silence);
    assert_eq!(stats.tx.status(20, 10), AudioStatus::NoPackets);
    stats.tx.packet(21, 3, 8, Some(true));
    assert_eq!(stats.tx.status(21, 10), AudioStatus::Audible);
    assert_eq!(
        (
            stats.tx.packets,
            stats.tx.lost,
            stats.tx.jitter_ms,
            stats.tx.last_packet_at_ms
        ),
        (2, 5, 8, Some(21))
    );
    assert_eq!((stats.rx.packets, stats.rx.lost), (1, 0));
    stats.tx.device_state = DeviceState::LocalMuted;
    stats.rx.device_state = DeviceState::RemoteHeld;
    assert_eq!(stats.tx.status(99, 10), AudioStatus::LocalMuted);
    assert_eq!(stats.rx.status(99, 10), AudioStatus::RemoteHeld);
    stats.rx.device_state = DeviceState::DeviceUnavailable;
    assert_eq!(stats.rx.status(99, 10), AudioStatus::DeviceUnavailable);
}

#[test]
fn rejects_ambiguous_payloads_and_crypto_on_plain_profile() {
    let n = base(AllowPlainRtp);
    for peer in [
        "m=audio 9 RTP/AVP 8 8",
        "m=audio 9 RTP/AVP 8 128",
        "m=audio 9 RTP/AVP 8\na=rtpmap:8 PCMA/8000\na=rtpmap:8 PCMU/8000",
        "m=audio 9 RTP/AVP 8\na=crypto:1 UNKNOWN inline:fixture",
        "m=audio 0 RTP/AVP 8",
    ] {
        assert!(n.answer(peer, local(), None).is_err());
    }
}
