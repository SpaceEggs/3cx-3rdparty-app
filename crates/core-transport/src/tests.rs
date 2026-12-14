use crate::{adapter::*, framing::*, md5, reconnect::*, sbc::*};
use core_account::SecretString;
use core_model::*;
use std::{net::Ipv4Addr, time::Duration};
use Duration as D;

const CONFIG: &str = "[General]
LocalSipPort=5061
ProvLink=https://pbx.invalid:5001/sbc/abc?secret=hidden
[Bridge/305419896]
ID=305419896
Password=sbc-test
TunnelAddr=pbx.invalid
TunnelPort=5090
SecurityMode=1
PbxSipIP=192.0.2.1
PbxSipPort=5060
# End of 3CX SBC config file
";
fn frame(p: &[u8]) -> Frame {
    Frame::encode(p).unwrap()
}
fn adapter() -> SbcReferenceAdapter {
    SbcReferenceAdapter::new(SbcConfig::parse(CONFIG).unwrap())
}
fn sec(n: u64) -> D {
    D::from_secs(n)
}
fn coordinator() -> ConnectionCoordinator {
    ConnectionCoordinator::with_jitter(NetworkKind::Wifi, |_| D::ZERO)
}

#[test]
fn streams() {
    let wire = b"\x04\x00\xfb\xffPING\x05\x00\xfa\xffSSA0\x01\x04\x00\xfb\xffSip0";
    for size in 1..=wire.len() {
        let mut d = FrameDecoder::new(5);
        let frames: Vec<_> = wire
            .chunks(size)
            .flat_map(|part| d.feed(part).unwrap())
            .collect();
        assert_eq!(
            frames.iter().map(Frame::tag).collect::<Vec<_>>(),
            [Tag::Ping, Tag::Ssa0, Tag::Sip0]
        );
        assert_eq!(frames[1].payload(), b"SSA0\x01");
    }
    let max = frame(&vec![b'A'; 65535]);
    assert_eq!(
        FrameDecoder::new(65535).feed(max.wire()).unwrap()[0].payload(),
        max.payload()
    );
}
#[test]
fn invalid_streams() {
    for (header, err) in [
        ([4, 0, 0, 0], FrameError::BadInverse),
        ([3, 0, 252, 255], FrameError::MissingTag),
        ([6, 0, 249, 255], FrameError::TooLarge),
    ] {
        let mut d = FrameDecoder::new(5);
        assert_eq!(d.feed(&header).unwrap_err(), err);
        assert_eq!(
            d.feed(frame(b"LAPK").wire()).unwrap_err(),
            FrameError::DecoderFailed
        );
    }
    assert_eq!(
        Frame::encode(&[b'X'; 65536]).unwrap_err(),
        FrameError::TooLarge
    );
    assert_eq!(Tag::parse(b"ba\x80d"), Err(FrameError::InvalidTag));
    assert_eq!(Tag::parse(b"ABCD"), Ok(Tag::Other(*b"ABCD")));
}
#[test]
fn provisioning() {
    let c = SbcConfig::parse(&CONFIG.replace('\n', "\r\n")).unwrap();
    assert_eq!(c.bridge_id(), 0x12345678);
    assert_eq!(c.password.expose_secret(), "sbc-test");
    assert_eq!(c.prov_token.expose_secret(), "abc");
    assert_eq!(c.security_mode(), 1);
    assert_eq!(c.pbx_sip_ip, "192.0.2.1");
    assert_eq!((c.pbx_sip_port, c.local_sip_port), (5060, 5061));
    assert_eq!(adapter().endpoint(), ("pbx.invalid", 5090));
    for line in CONFIG
        .lines()
        .filter(|l| l.contains('=') || l.starts_with("[Bridge"))
    {
        assert!(SbcConfig::parse(&CONFIG.replace(line, "")).is_err());
    }
    for (from, to) in [
        ("ID=305419896", "ID=205"),
        ("5090", "65536"),
        ("5061", "0"),
        ("https", "http"),
        ("Mode=1", "Mode=0"),
        ("sbc-test", ""),
        ("sbc-test", "a\nPassword=b"),
        ("/abc", "/"),
    ] {
        assert!(SbcConfig::parse(&CONFIG.replace(from, to)).is_err());
    }
    assert_eq!(
        SbcConfig::parse(CONFIG.split('#').next().unwrap()).unwrap_err(),
        Error::MissingEnd
    );
    assert_eq!(
        SbcConfig::parse(&format!("{CONFIG}x")).unwrap_err(),
        Error::MissingEnd
    );
}
#[test]
fn redacted() {
    let c = SbcConfig::parse(CONFIG).unwrap();
    let sip = wrap_sip(b"Authorization: hidden").unwrap();
    let output = format!(
        "{c:?} {:?} {:?} {sip:?} {:?}",
        c.password,
        c.prov_token,
        adapter()
    );
    for secret in ["sbc-test", "abc", "hidden", "pbx.invalid", "305419896"] {
        assert!(!output.contains(secret))
    }
    assert!(output.contains("REDACTED"));
}
#[test]
fn derivation() {
    for (pass, arg) in [
        ("sbc-test", 0xab2e069c),
        ("test-123456", 0x1c23f12b),
        ("0123456789", 0xfc1d25bd),
    ] {
        assert_eq!(ysma_arg(&SecretString::new(pass.into())), arg)
    }
    assert_eq!(&md5::hex(b""), b"d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(&md5::hex(&[b'a'; 80]), b"b15af9cdabbaea0516866a33d8fd0f98");
}
#[test]
fn ysma_layout() {
    let mut a = adapter();
    let (_, [first, csr]) = a.start(Ipv4Addr::new(192, 0, 2, 9), DEFAULT_BUILD).unwrap();
    assert_eq!(csr.wire(), b"\x05\0\xfa\xffCSR0\x01");
    assert_eq!(&first.wire()[..4], &[66, 0, 189, 255]);
    let p = first.payload();
    assert_eq!(p.len(), 66);
    assert_eq!(&p[..8], b"YSMA\x78\x56\x34\x12");
    assert_eq!(&p[20..24], &[192, 0, 2, 9]);
    assert_eq!(&p[24..32], &[100, 0, 0, 148, 0, 0, 0, 0]);
    assert_eq!(&p[32..], b" 900150983cd24fb0d6963f7d28e17f72\0");
    let mut y = Ysma::decode(p).unwrap();
    assert_eq!(y.encode().payload(), p);
    y.device_id = 0x12345678;
    y.random = [7; 8];
    assert_eq!(
        &y.encode().payload()[8..20],
        b"\x07\x07\x07\x07\x07\x07\x07\x07\x78\x56\x34\x12"
    );
    for i in [0, 32, 33, 65] {
        let mut bad = p.to_vec();
        bad[i] = b'Z';
        assert!(Ysma::decode(&bad).is_err())
    }
    assert!(Ysma::decode(&p[..65]).is_err());
    let (_, [second, _]) = a.start(Ipv4Addr::LOCALHOST, [8; 8]).unwrap();
    assert_ne!(&p[16..20], &second.payload()[16..20]);
    assert_eq!(&second.payload()[24..32], &[8; 8]);
}
#[test]
fn sip_bytes() {
    let message = b"REGISTER sip:pbx.invalid SIP/2.0\r\n\r\n\xff";
    let sip = wrap_sip(message).unwrap();
    assert_eq!(&sip.wire()[4..8], b"Sip0");
    assert_eq!(unwrap_sip(&sip).unwrap(), message);
    assert_eq!(unwrap_sip(&frame(b"PING")), Err(FrameError::WrongTag));
}
struct FakeTls(usize, Result<(), TlsError>);
impl MutualTls for FakeTls {
    fn poll_verified_tls13(&mut self, host: &str) -> Result<(), TlsError> {
        assert_eq!(host, "pbx.invalid");
        self.0 += 1;
        self.1.clone()
    }
}
fn prelude(a: &mut SbcReferenceAdapter) -> (Session<'_>, u32) {
    let (mut s, [y, _]) = a.start(Ipv4Addr::LOCALHOST, DEFAULT_BUILD).unwrap();
    s.prelude(&frame(b"LAPK")).unwrap();
    s.prelude(&frame(b"SSA0\x01")).unwrap();
    (s, Ysma::decode(y.payload()).unwrap().device_id)
}
#[test]
fn handshake_and_datagrams() {
    let mut a = adapter();
    let (mut s, id) = prelude(&mut a);
    let [lapk, auth] = s.handshake(&mut FakeTls(0, Ok(())), sec(0)).unwrap();
    assert_eq!(lapk.wire(), b"\x04\0\xfb\xffLAPK");
    assert_eq!(auth.wire(), b"\x0c\0\xf3\xffAUTH\0\0\0\0\0\0\0\0");
    s.control(frame(b"AUTH\x01\0\0\0\0\0\0\0"), sec(1)).unwrap();
    assert!(s.peer_srtp());
    let payload = format!("APDUsbc.{id:08x}$002\0");
    let challenge = frame(payload.as_bytes());
    assert_eq!(challenge.tag(), Tag::Apdu);
    s.control(challenge, sec(2)).unwrap();
    assert_eq!(s.pending_datagram().unwrap(), payload.as_bytes());
    assert_eq!(s.udp(b"wrong"), Err(Error::EchoMismatch));
    assert!(!s.udp_active());
    assert_eq!(s.phase(), Phase::Ready);
    s.udp(payload.as_bytes()).unwrap();
    assert!(s.udp_active());
    assert_eq!(s.udp(b"PING").unwrap().unwrap(), b"PONG");
    assert_eq!(
        s.control(frame(b"PING"), sec(3)).unwrap().unwrap().wire(),
        b"\x04\0\xfb\xffPONG"
    );
    assert!(s.keepalive(sec(7)).is_none());
    assert_eq!(s.keepalive(D::from_millis(7500)).unwrap().tag(), Tag::Lapk);
    assert!(s.keepalive(sec(8)).is_none());
}
#[test]
fn tls_and_prelude_fail_closed() {
    let mut a = adapter();
    let (mut s, _) = a.start(Ipv4Addr::LOCALHOST, DEFAULT_BUILD).unwrap();
    assert_eq!(s.prelude(&frame(b"SSA0\x01")), Err(Error::InvalidPrelude));
    assert_eq!(s.phase(), Phase::Closed);
    for (err, count, expected) in [
        (TlsError::CertificateInvalid, 1, Error::CertificateInvalid),
        (TlsError::Timeout, 5, Error::TlsFailed),
        (TlsError::Handshake, 1, Error::TlsFailed),
    ] {
        let (mut s, _) = prelude(&mut a);
        let mut tls = FakeTls(0, Err(err));
        assert_eq!(s.handshake(&mut tls, sec(0)).unwrap_err(), expected);
        assert_eq!(tls.0, count);
        assert_eq!(s.phase(), Phase::Closed);
        assert!(s.handshake(&mut FakeTls(0, Ok(())), sec(1)).is_err());
    }
}

#[test]
fn retry_schedule() {
    let mut c = coordinator();
    let mut now = sec(0);
    for delay in [5, 10, 20, 40, 60, 60] {
        let g = c.poll(now).unwrap();
        assert!(c.failed(g, Failure::Transient, now, D::ZERO));
        assert_eq!(c.next_retry(), Some(now + sec(delay)));
        now += sec(delay);
        assert!(c.poll(now - sec(1)).is_none());
    }
    let mut c =
        ConnectionCoordinator::with_jitter(NetworkKind::Cellular, |g| D::from_millis(g * 250));
    let g = c.poll(sec(0)).unwrap();
    c.failed(g, Failure::Transient, sec(0), D::ZERO);
    assert_eq!(c.next_retry(), Some(D::from_millis(5250)));
}
#[test]
fn cooldown_survives_route_changes() {
    for (reason, after, delay) in [
        (Failure::SbcPrelude, 0, 60),
        (Failure::SbcPrelude, 120, 120),
        (Failure::Transient, 90, 90),
    ] {
        let mut c = coordinator();
        let g = c.poll(sec(0)).unwrap();
        c.failed(g, reason, sec(1), sec(after));
        assert_eq!(c.next_retry(), Some(sec(1 + delay)));
        assert_eq!(c.network_changed(NetworkKind::Offline, sec(5)), None);
        assert_eq!(c.next_retry(), None);
        assert_eq!(c.network_changed(NetworkKind::Ethernet, sec(10)), None);
        assert_eq!(c.manual_retry(sec(delay)), None);
        assert_eq!(c.poll(sec(delay)), None);
        assert_eq!(c.manual_retry(sec(delay + 1)), Some(g + 1));
    }
}
#[test]
fn offline_and_stale_callbacks() {
    let mut c = coordinator();
    let g = c.poll(sec(0)).unwrap();
    assert_eq!(c.manual_retry(sec(1)), None);
    c.failed(g, Failure::Transient, sec(2), D::ZERO);
    assert!(!c.connected(g));
    c.network_changed(NetworkKind::Offline, sec(3));
    assert_eq!(c.poll(sec(100)), None);
    assert_eq!(c.manual_retry(sec(100)), None);
    let next = c.network_changed(NetworkKind::Cellular, sec(101)).unwrap();
    assert!(next > g);
    assert!(c.connected(next));
    assert!(!c.connected(g));
    assert!(!c.registered(g, sec(102), sec(20)));
    assert!(!c.failed(g, Failure::CertificateInvalid, sec(102), D::ZERO));
    assert!(!c.udp_available(g, true));
    assert_eq!(c.health().tunnel, TunnelState::Connected);
    assert_eq!(c.health().media, MediaState::Unknown);
    assert_eq!(c.health().registration, RegistrationState::Registering);
}
#[test]
fn blocked_media_and_renewals() {
    let mut c = coordinator();
    let g = c.poll(sec(0)).unwrap();
    c.connected(g);
    c.udp_available(g, false);
    c.registered(g, sec(0), sec(100));
    assert_eq!(c.health().media, MediaState::Unavailable);
    assert_eq!(
        derive_primary_status(Platform::MacOs, PresenceProfile::Available, c.health()).readiness,
        Readiness::MediaUnavailable
    );
    c.udp_available(g, true);
    for due in [80, 160] {
        assert_eq!(c.take_renewal(sec(due - 1)), None);
        assert_eq!(c.take_renewal(sec(due)), Some(g));
        assert_eq!(c.take_renewal(sec(due)), None);
        c.registered(g, sec(due), sec(100));
        assert_eq!(c.health().media, MediaState::Ready);
    }
    c.poll(sec(260));
    assert_eq!(c.health().registration, RegistrationState::Expired);
    c.logout();
    assert_eq!(c.health().tunnel, TunnelState::Disconnected);
    assert_eq!(c.network_changed(NetworkKind::Wifi, sec(261)), None);
}
#[test]
fn cert_error_blocks_all_retries() {
    let mut c = coordinator();
    let g = c.poll(sec(0)).unwrap();
    c.failed(g, Error::CertificateInvalid.into(), sec(1), D::ZERO);
    assert_eq!(c.poll(sec(100)), None);
    assert_eq!(c.manual_retry(sec(100)), None);
    assert_eq!(c.network_changed(NetworkKind::Wifi, sec(100)), None);
    assert_eq!(
        c.health().registration,
        RegistrationState::CertificateInvalid
    );
}
#[test]
fn evidence_boundary() {
    assert_eq!(
        AppTunnelAdapter::check(Policy::Release),
        Ok(Evidence::AppTunnelVerified)
    );
    assert_eq!(
        AppTunnelAdapter::check(Policy::Research),
        Ok(Evidence::AppTunnelVerified)
    );
    assert_eq!(SbcReferenceAdapter::EVIDENCE, Evidence::SbcReference);
    assert!(SbcConfig::parse(&CONFIG.replace(
        "ID=305419896",
        "Extension=305419896\nEXTGUID=305419896\nAuthID=305419896"
    ))
    .is_err());
}

#[test]
fn eof_after_lapk_triggers_cooldown() {
    let mut a = adapter();
    let mut c = coordinator();
    let g = c.poll(sec(0)).unwrap();
    let (mut s, _) = a.start(Ipv4Addr::LOCALHOST, DEFAULT_BUILD).unwrap();
    s.prelude(&frame(b"LAPK")).unwrap();
    c.failed(g, s.disconnected().into(), sec(2), D::ZERO);
    assert_eq!(c.next_retry(), Some(sec(62)));
    assert_eq!(c.manual_retry(sec(61)), None);
}

#[test]
fn late_udp_echo_and_wrong_device() {
    let mut a = adapter();
    let (mut s, id) = prelude(&mut a);
    s.handshake(&mut FakeTls(0, Ok(())), sec(0)).unwrap();
    s.control(frame(b"AUTH\0\0\0\0\0\0\0\0"), sec(1)).unwrap();
    let payload = format!("APDUsbc.{id:08x}$1\0");
    s.control(frame(payload.as_bytes()), sec(2)).unwrap();
    s.udp_blocked();
    assert_eq!(s.udp(payload.as_bytes()), Err(Error::EchoMismatch));
    assert!(!s.udp_active());
    assert_eq!(s.phase(), Phase::Ready);
    let other = format!("APDUsbc.{:08x}$1\0", !id);
    assert_eq!(
        s.control(frame(other.as_bytes()), sec(5)).unwrap_err(),
        Error::InvalidChallenge
    );
    assert_eq!(s.phase(), Phase::Closed);
}

#[test]
fn inline_comments() {
    let c = SbcConfig::parse(
        &CONFIG
            .replace("sbc-test", "sbc-test # pass")
            .replace("SecurityMode=1", "SecurityMode=1 # required")
            .replace("5090", "5090 # port"),
    )
    .unwrap();
    assert_eq!(c.password.expose_secret(), "sbc-test");
    assert_eq!((c.security_mode(), c.tunnel_port), (1, 5090));
}

fn app_adapter() -> AppTunnelAdapter {
    AppTunnelAdapter::new(AppTunnelConfig {
        tunnel_addr: "pbx.invalid".into(),
        tunnel_port: 5090,
        pbx_sip_ip: "pbx.invalid".into(),
        pbx_sip_port: 5060,
        tunnel_pass: SecretString::new("synthetic".into()),
        ext_guid: "01234567-89ab-cdef-0123-456789abcdef".into(),
    })
}

#[test]
fn client_hello_roundtrip() {
    let mut a = app_adapter();
    let (_, [frame, _]) = a.start(Ipv4Addr::LOCALHOST).unwrap();
    let p = frame.payload();
    assert_eq!(p.len(), 92);
    assert_eq!(&p[4..8], &123456u32.to_le_bytes());
    assert_eq!(&p[32..44], b"\x09localhost\0\x2f");
    assert_eq!(p[91], 0);
    let y = AppYsma::decode(p).unwrap();
    assert_eq!(y.local_ip, Ipv4Addr::LOCALHOST);
    assert_eq!(y.encode().wire(), frame.wire());
    assert!(y
        .client_id()
        .starts_with("0-01234567-89ab-cdef-0123-456789abcdef_"));
    for i in [4, 32, 42, 43, 91] {
        let mut bad = p.to_vec();
        bad[i] ^= 1;
        assert!(AppYsma::decode(&bad).is_err());
    }
}

#[test]
fn client_challenge_at_each_boundary() {
    for timing in [Phase::AwaitSsa, Phase::AwaitAuth, Phase::Ready] {
        let mut a = app_adapter();
        let (mut s, [y, _]) = a.start(Ipv4Addr::LOCALHOST).unwrap();
        let challenge = format!(
            "APDUclnt.{}$023\0",
            AppYsma::decode(y.payload()).unwrap().client_id()
        );
        let data = challenge.as_bytes();
        s.prelude(&frame(b"LAPK")).unwrap();
        if timing == Phase::AwaitSsa {
            s.prelude(&frame(data)).unwrap();
            assert_eq!(s.phase(), Phase::AwaitSsa);
            assert_eq!(s.udp(data), Err(Error::Closed));
        }
        s.prelude(&frame(b"SSA0\x01")).unwrap();
        s.handshake(&mut FakeTls(0, Ok(())), D::ZERO).unwrap();
        if timing == Phase::Ready {
            s.control(frame(b"AUTH\0\0\0\0\0\0\0\0"), sec(1)).unwrap();
        }
        if timing != Phase::AwaitSsa {
            s.control(frame(data), sec(1)).unwrap();
        }
        assert_eq!(s.pending_datagram(), Some(data));
        s.udp(data).unwrap();
        assert!(s.udp_active());
        if timing != Phase::Ready {
            assert_eq!(s.phase(), Phase::AwaitAuth);
        }
        assert_eq!(
            s.control(frame(b"APDUsbc.00000000$1\0"), sec(2))
                .unwrap_err(),
            Error::InvalidChallenge
        );
    }
}

#[test]
fn reject_malformed_or_repeated_plaintext_apdu() {
    for suffix in ["", "\0", "1\x002\0", "x\0", "1", "2\0"] {
        let mut a = app_adapter();
        let (mut session, [hello, _]) = a.start(Ipv4Addr::LOCALHOST).unwrap();
        session.prelude(&frame(b"LAPK")).unwrap();
        let y = AppYsma::decode(hello.payload()).unwrap();
        let apdu = frame(format!("APDUclnt.{}${suffix}", y.client_id()).as_bytes());
        if suffix == "2\0" {
            session.prelude(&apdu).unwrap();
        }
        assert!(session.prelude(&apdu).is_err());
        assert_eq!(session.phase(), Phase::Closed);
        assert!(session.pending_datagram().is_none());
    }
}

#[test]
fn tunnel_rtp0_mux_and_media_control_frames() {
    let dest = std::net::SocketAddrV4::new(Ipv4Addr::new(127, 1, 2, 3), 454);
    let rtp = vec![0x80, 0x08, 0x00, 0x01, 0, 0, 0, 160, 1, 2, 3, 4, 0xd5];
    let wrapped = wrap_tunnel_rtp0(dest, &rtp).unwrap();
    assert_eq!(wrapped.tag(), Tag::Rtp0);
    assert_eq!(wrapped.payload().len(), 4 + 8 + rtp.len());
    let (decoded_dest, decoded_rtp) = unwrap_tunnel_rtp0(wrapped.payload()).unwrap();
    assert_eq!(decoded_dest, dest);
    assert_eq!(decoded_rtp, rtp.as_slice());

    // Tampered declared length must fail closed.
    let mut bad = wrapped.payload().to_vec();
    bad[4] ^= 0x01;
    assert!(unwrap_tunnel_rtp0(&bad).is_err());

    // FWLP and MSC0 frames are accepted as control frames in Ready state.
    let mut a = adapter();
    let (mut s, _) = prelude(&mut a);
    s.handshake(&mut FakeTls(0, Ok(())), sec(0)).unwrap();
    s.control(frame(b"AUTH\0\0\0\0\0\0\0\0"), sec(1)).unwrap();
    assert!(s
        .control(frame(&[b'F', b'W', b'L', b'P', 0, 0, 0, 0]), sec(2))
        .unwrap()
        .is_none());
    assert!(s.control(frame(b"MSC0\0\0\0\0"), sec(3)).unwrap().is_none());
}
