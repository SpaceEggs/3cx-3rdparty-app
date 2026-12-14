use core_account::parse_3cxconfig;
use core_sip::Message;
use core_transport::{
    framing::Frame,
    sbc::{SbcConfig, Ysma},
};
use net_runtime::{probe, Error, Event, Identity};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::{
    server::WebPkiClientVerifier, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Valid,
    Blocked,
    BadPin,
    BadName,
    BadTrust,
    NoClientAuth,
}

fn certificates(case: Case) -> (ServerConfig, Identity) {
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let root = ca.self_signed(&key).unwrap();
    let issuer = Issuer::new(ca, key);
    let server_key = KeyPair::generate().unwrap();
    let name = if case == Case::BadName {
        "other.invalid"
    } else {
        "127.0.0.1"
    };
    let server = CertificateParams::new(vec![name.into()])
        .unwrap()
        .signed_by(&server_key, &issuer)
        .unwrap();
    let client_key = KeyPair::generate().unwrap();
    let client = CertificateParams::default()
        .signed_by(&client_key, &issuer)
        .unwrap();
    let mut pin: [u8; 32] = Sha256::digest(server.der()).into();
    if case == Case::BadPin {
        pin[0] ^= 1
    }
    let trust = if case == Case::BadTrust {
        client.pem()
    } else {
        root.pem()
    };
    let identity = Identity::from_pem(
        trust.as_bytes(),
        (client.pem() + &root.pem()).as_bytes(),
        client_key.serialize_pem().as_bytes(),
        pin,
    )
    .unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(root.der().clone()).unwrap();
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(roots.into(), provider.clone())
        .build()
        .unwrap();
    let verifier = if case == Case::NoClientAuth {
        WebPkiClientVerifier::no_client_auth()
    } else {
        verifier
    };
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![server.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(server_key.serialize_der()).into(),
        )
        .unwrap();
    (config, identity)
}

fn recv(s: &mut impl Read) -> Frame {
    let mut h = [0; 4];
    s.read_exact(&mut h).unwrap();
    let n = u16::from_le_bytes([h[0], h[1]]);
    assert_eq!(u16::from_le_bytes([h[2], h[3]]), !n);
    let mut b = vec![0; n as usize];
    s.read_exact(&mut b).unwrap();
    Frame::encode(&b).unwrap()
}
fn send(s: &mut impl Write, b: &[u8]) {
    s.write_all(Frame::encode(b).unwrap().wire()).unwrap();
    s.flush().unwrap()
}
fn exercise(case: Case) -> (Result<(), Error>, Vec<Event>) {
    let (server, id) = certificates(case);
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = tcp.local_addr().unwrap();
    let udp = UdpSocket::bind(addr).unwrap();
    let limit = Some(Duration::from_secs(5));
    udp.set_read_timeout(limit).unwrap();
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = tcp.accept().unwrap();
        socket.set_read_timeout(limit).unwrap();
        let ysma = Ysma::decode(recv(&mut socket).payload()).unwrap();
        assert_eq!(ysma.bridge_id, 42);
        assert_eq!(recv(&mut socket).payload(), b"CSR0\x01");
        send(&mut socket, b"LAPK");
        send(&mut socket, b"SSA0\x01");
        let mut s = StreamOwned::new(ServerConnection::new(server.into()).unwrap(), socket);
        if !matches!(case, Case::Valid | Case::Blocked) {
            assert!(!matches!(s.read(&mut [0; 1]), Ok(1)));
            return;
        }
        assert_eq!(recv(&mut s).payload(), b"LAPK");
        assert_eq!(s.conn.peer_certificates().unwrap().len(), 2);
        assert_eq!(recv(&mut s).payload(), b"AUTH\0\0\0\0\0\0\0\0");
        send(&mut s, b"AUTH\0\0\0\0\0\0\0\0");
        let challenge = format!("APDUsbc.{:08x}$1\0", ysma.device_id);
        send(&mut s, challenge.as_bytes());
        let mut buf = [0; 128];
        let (n, peer) = udp.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], challenge.as_bytes());
        udp.send_to(b"wrong", peer).unwrap();
        send(&mut s, b"PING");
        assert_eq!(recv(&mut s).payload(), b"PONG");
        if case == Case::Valid {
            udp.send_to(&buf[..n], peer).unwrap();
        }
        let mut last = Instant::now();
        let logout = if case == Case::Blocked { 1 } else { 3 };
        for i in 0..=logout {
            let req = Message::from_frame(&recv(&mut s)).unwrap();
            if i > 0 && i < logout {
                assert!((799..1100).contains(&last.elapsed().as_millis()))
            }
            assert_eq!(req.method(), Some("REGISTER"));
            let challenge = req
                .reply(407, "Challenge")
                .unwrap()
                .header(
                    "Proxy-Authenticate",
                    r#"Digest realm="pbx.invalid", nonce="xyz", algorithm=MD5"#,
                )
                .unwrap();
            send(&mut s, challenge.frame().unwrap().payload());
            let req = Message::from_frame(&recv(&mut s)).unwrap();
            assert!(req
                .get("Proxy-Authorization")
                .unwrap()
                .contains("username=\"test-id\""));
            let expiry = if i == logout { "0" } else { "120" };
            assert_eq!(req.get("Expires"), Some(expiry));
            assert_eq!(
                req.values("Contact").collect::<Vec<_>>(),
                [format!("<sip:101@127.0.0.1:5060>;expires={expiry}")]
            );
            let mut ok = req.reply(200, "OK").unwrap();
            if i < logout {
                ok = ok
                    .header(
                        "Contact",
                        "<sip:101@192.0.2.1:5060>;expires=600, <sip:101@127.0.0.1:5060>;expires=1",
                    )
                    .unwrap()
            }
            last = Instant::now();
            send(&mut s, ok.frame().unwrap().payload());
        }
    });
    let config=SbcConfig::parse(&format!("LocalSipPort=5060\nProvLink=https://pbx.invalid/test\n[Bridge/42]\nID=42\nPassword=synthetic\nTunnelAddr=127.0.0.1\nTunnelPort={}\nSecurityMode=1\nPbxSipIP=pbx.invalid\nPbxSipPort=5060\n# End of 3CX SBC config file",addr.port())).unwrap();
    let account=parse_3cxconfig("<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>101</Extension><AuthID>test-id</AuthID><AuthPass>test-pass</AuthPass><PBXPublicAddr>pbx.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>").unwrap();
    let mut events = vec![];
    let stop = AtomicBool::new(false);
    let result = probe(&account, config, id, 2, &stop, |e| {
        if case == Case::Blocked && e == Event::Registered {
            stop.store(true, std::sync::atomic::Ordering::Relaxed)
        }
        events.push(e)
    });
    handle.join().unwrap();
    (result, events)
}
#[test]
fn mutual_tls_udp_digest_two_renewals_and_local_logout() {
    use Event::*;
    let (result, events) = exercise(Case::Valid);
    assert_eq!(result, Ok(()));
    assert_eq!(
        events,
        [
            Connected,
            PreludeAccepted,
            TlsVerified,
            Ready,
            UdpActive,
            Registering,
            Registered,
            Renewed,
            Renewed,
            Deregistering,
            Offline
        ]
    );
}
#[test]
fn rejects_certificate_errors_before_control() {
    for case in [
        Case::BadPin,
        Case::BadName,
        Case::BadTrust,
        Case::NoClientAuth,
    ] {
        let (result, events) = exercise(case);
        assert_eq!(result, Err(Error::Certificate));
        assert_eq!(events, [Event::Connected, Event::PreludeAccepted]);
    }
}

#[test]
fn invalid_udp_echo_preserves_control_and_stop_logs_out() {
    use Event::*;
    let (result, events) = exercise(Case::Blocked);
    assert_eq!(result, Ok(()));
    assert_eq!(
        events,
        [
            Connected,
            PreludeAccepted,
            TlsVerified,
            Ready,
            UdpBlocked,
            Registering,
            Registered,
            Deregistering,
            Offline
        ]
    );
}
