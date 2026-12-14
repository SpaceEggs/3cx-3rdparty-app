use crate::{probe, probe_app_tunnel, Control, Datagram, Error, Event, Identity};
use core_account::parse_3cxconfig;
use core_sip::Message;
use core_transport::{
    framing::Frame,
    sbc::{AppYsma, SbcConfig, Ysma},
};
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
    AppEarly,
    AppAuth,
    Blocked,
    LegacyBadPin,
    LegacyBadSignature,
    LegacyWrongIssuer,
    LegacyWrongCa,
    LegacyWrongKey,
    LegacyExpired,
    LegacyExpiredCa,
    BadPin,
    BadName,
    BadTrust,
    NoClientAuth,
}

fn rsa_key() -> KeyPair {
    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        rsa::{KeyPair as Rsa, KeySize},
    };
    let bytes: Pkcs8V1Der<'_> = Rsa::generate(KeySize::Rsa2048).unwrap().as_der().unwrap();
    KeyPair::from_pkcs8_der_and_sign_algo(&bytes.as_ref().into(), &rcgen::PKCS_RSA_SHA256).unwrap()
}

// Build a genuine signed v1 certificate (no version field, no extensions).
fn legacy_server(case: Case, root: &rcgen::Certificate, key: &KeyPair, ca: &KeyPair) -> Vec<u8> {
    use rcgen::{PublicKeyData, SigningKey};
    use rustls::pki_types::alg_id;
    use x509_parser::parse_x509_certificate;
    let alg = if case == Case::AppEarly {
        alg_id::RSA_PKCS1_SHA256
    } else {
        alg_id::ECDSA_SHA256
    };
    let algorithm =
        yasna::construct_der(|w| w.write_sequence(|s| s.next().write_der(alg.as_ref())));
    let issuer = parse_x509_certificate(root.der()).unwrap().1;
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "3CX Phone System TLS SIP");
    let template = params.self_signed(key).unwrap();
    let subject = parse_x509_certificate(template.der()).unwrap().1;
    let tbs = yasna::construct_der(|w| {
        w.write_sequence(|s| {
            s.next().write_u8(42);
            s.next().write_der(&algorithm);
            if case == Case::LegacyWrongIssuer {
                s.next().write_der(subject.subject().as_raw());
            } else {
                s.next().write_der(issuer.subject().as_raw());
            }
            s.next().write_sequence(|seq| {
                seq.next().write_der(b"\x17\x0d200101000000Z");
                if case == Case::LegacyExpired {
                    seq.next().write_der(b"\x17\x0d210101000000Z")
                } else {
                    seq.next().write_der(b"\x18\x0f20600101000000Z")
                }
            });
            s.next().write_der(subject.subject().as_raw());
            s.next().write_der(&key.subject_public_key_info());
        })
    });
    let mut signature = ca.sign(&tbs).unwrap();
    if case == Case::LegacyBadSignature {
        signature[0] ^= 1;
    }
    yasna::construct_der(|w| {
        w.write_sequence(|s| {
            s.next().write_der(&tbs);
            s.next().write_der(&algorithm);
            s.next().write_bitvec_bytes(&signature, signature.len() * 8);
        })
    })
}

fn certificates(case: Case) -> (ServerConfig, Identity) {
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    if case == Case::LegacyExpiredCa {
        ca.not_after = rcgen::date_time_ymd(2021, 1, 1);
    }
    let generate = || {
        if case == Case::AppEarly {
            rsa_key()
        } else {
            KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap()
        }
    };
    let key = generate();
    let root = ca.self_signed(&key).unwrap();
    let issuer = Issuer::new(ca, key);
    let server_key = generate();
    let name = if case == Case::BadName {
        "other.invalid"
    } else {
        "127.0.0.1"
    };
    let server = if matches!(
        case,
        Case::AppEarly
            | Case::AppAuth
            | Case::LegacyBadPin
            | Case::LegacyBadSignature
            | Case::LegacyWrongIssuer
            | Case::LegacyWrongCa
            | Case::LegacyExpired
            | Case::LegacyExpiredCa
            | Case::LegacyWrongKey
    ) {
        legacy_server(case, &root, &server_key, issuer.key())
    } else {
        CertificateParams::new(vec![name.into()])
            .unwrap()
            .signed_by(&server_key, &issuer)
            .unwrap()
            .der()
            .to_vec()
    };
    let client_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let client = CertificateParams::default()
        .signed_by(&client_key, &issuer)
        .unwrap();
    let mut pin: [u8; 32] = Sha256::digest(&server).into();
    if matches!(case, Case::BadPin | Case::LegacyBadPin) {
        pin[0] ^= 1
    }
    let trust = if case == Case::LegacyWrongCa {
        let mut unrelated = CertificateParams::default();
        unrelated.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        unrelated.self_signed(&generate()).unwrap().pem()
    } else if case == Case::BadTrust {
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
    let server_key = if case == Case::LegacyWrongKey {
        generate()
    } else {
        server_key
    };
    let signer = provider
        .key_provider
        .load_private_key(
            rustls::pki_types::PrivatePkcs8KeyDer::from(server_key.serialize_der()).into(),
        )
        .unwrap();
    let key = rustls::sign::CertifiedKey::new(vec![server.into()], signer);
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(std::sync::Arc::new(rustls::sign::SingleCertAndKey::from(
            key,
        )));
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
#[cfg(unix)]
use std::os::unix::net::{UnixDatagram, UnixStream};
#[cfg(unix)]
impl Control for UnixStream {
    fn timeout(&self, limit: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(limit))
    }
}
#[cfg(unix)]
impl Datagram for UnixDatagram {
    fn send(&self, b: &[u8]) -> std::io::Result<usize> {
        UnixDatagram::send(self, b)
    }
    fn recv(&self, b: &mut [u8]) -> std::io::Result<usize> {
        UnixDatagram::recv(self, b)
    }
}

fn serve(case: Case, server: ServerConfig, mut socket: impl Control, udp: impl Datagram) {
    socket.timeout(Duration::from_secs(5)).unwrap();
    let hello = recv(&mut socket);
    let challenge = if matches!(case, Case::AppEarly | Case::AppAuth) {
        let ysma = AppYsma::decode(hello.payload()).unwrap();
        format!("APDUclnt.{}$1\0", ysma.client_id())
    } else {
        let ysma = Ysma::decode(hello.payload()).unwrap();
        assert_eq!(ysma.bridge_id, 42);
        format!("APDUsbc.{:08x}$1\0", ysma.device_id)
    };
    assert_eq!(recv(&mut socket).payload(), b"CSR0\x01");
    send(&mut socket, b"LAPK");
    if case == Case::AppEarly {
        send(&mut socket, challenge.as_bytes());
    }
    send(&mut socket, b"SSA0\x01");
    let mut s = StreamOwned::new(ServerConnection::new(server.into()).unwrap(), socket);
    if !matches!(
        case,
        Case::Valid | Case::Blocked | Case::AppEarly | Case::AppAuth
    ) {
        assert!(!matches!(s.read(&mut [0; 1]), Ok(1)));
        return;
    }
    assert_eq!(recv(&mut s).payload(), b"LAPK");
    assert_eq!(s.conn.peer_certificates().unwrap().len(), 2);
    assert_eq!(recv(&mut s).payload(), b"AUTH\0\0\0\0\0\0\0\0");
    let app = matches!(case, Case::AppEarly | Case::AppAuth);
    if !app {
        send(&mut s, b"AUTH\0\0\0\0\0\0\0\0");
    }
    if case != Case::AppEarly {
        send(&mut s, challenge.as_bytes());
    }
    let mut buf = [0; 128];
    let n = udp.recv(&mut buf).unwrap();
    assert_eq!(&buf[..n], challenge.as_bytes());
    udp.send(b"wrong").unwrap();
    send(&mut s, b"PING");
    assert_eq!(recv(&mut s).payload(), b"PONG");
    if case != Case::Blocked {
        udp.send(&buf[..n]).unwrap();
    }
    if app {
        send(&mut s, b"AUTH\0\0\0\0\0\0\0\0");
    }
    let mut last = Instant::now();
    let logout = if case == Case::Valid { 3 } else { 1 };
    for i in 0..=logout {
        let req = Message::from_frame(&recv(&mut s)).unwrap();
        if i > 0 && i < logout {
            assert!((799..1100).contains(&last.elapsed().as_millis()))
        }
        assert_eq!(req.method(), Some("REGISTER"));
        if app && i == logout {
            for verb in ["NOTIFY", "OPTIONS"] {
                let mut request = Message::request(verb, "sip:101@127.0.0.1").unwrap();
                for (name, value) in [
                    ("Via", "SIP/2.0/UDP pbx.invalid;branch=z9hG4bK-foo"),
                    ("Max-Forwards", "70"),
                    ("From", "<sip:101@pbx.invalid>;tag=a"),
                    ("To", "<sip:101@pbx.invalid>"),
                    ("Call-ID", "test"),
                    ("CSeq", &format!("1 {verb}")),
                ] {
                    request = request.header(name, value).unwrap();
                }
                if verb == "NOTIFY" {
                    request = request
                        .header("Event", "message-summary")
                        .unwrap()
                        .header("Subscription-State", "active")
                        .unwrap();
                }
                send(&mut s, request.frame().unwrap().payload());
                let reply = Message::from_frame(&recv(&mut s)).unwrap();
                assert_eq!(reply.status(), Some(200));
                assert_eq!(reply.get("CSeq"), request.get("CSeq"));
            }
        }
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
}

// The server learns the peer from the first datagram, then uses a connected socket.
struct ServerUdp(UdpSocket);
impl Datagram for ServerUdp {
    fn send(&self, b: &[u8]) -> std::io::Result<usize> {
        self.0.send(b)
    }
    fn recv(&self, b: &mut [u8]) -> std::io::Result<usize> {
        let (n, peer) = self.0.recv_from(b)?;
        self.0.connect(peer)?;
        Ok(n)
    }
}
fn exercise(case: Case) -> (Result<(), Error>, Vec<Event>) {
    let (server, id) = certificates(case);
    let limit = Some(Duration::from_secs(5));
    #[cfg(unix)]
    let mut pair = None;
    let (port, handle) = match TcpListener::bind("127.0.0.1:0") {
        Ok(tcp) => {
            let addr = tcp.local_addr().unwrap();
            let udp = UdpSocket::bind(addr).unwrap();
            udp.set_read_timeout(limit).unwrap();
            (
                addr.port(),
                std::thread::spawn(move || {
                    serve(case, server, tcp.accept().unwrap().0, ServerUdp(udp))
                }),
            )
        }
        // Some build sandboxes prohibit IP listeners. Still exercise every
        // frame, TLS flight and datagram using local kernel socket pairs.
        #[cfg(unix)]
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            let (client, stream) = UnixStream::pair().unwrap();
            let (out, udp) = UnixDatagram::pair().unwrap();
            udp.set_read_timeout(limit).unwrap();
            out.set_nonblocking(true).unwrap();
            client.set_read_timeout(limit).unwrap();
            pair = Some((client, out));
            (
                5090,
                std::thread::spawn(move || serve(case, server, stream, udp)),
            )
        }
        Err(e) => panic!("loopback: {e}"),
    };
    let app = matches!(case, Case::AppEarly | Case::AppAuth);

    let config=(!app).then(||SbcConfig::parse(&format!("LocalSipPort=5060\nProvLink=https://pbx.invalid/test\n[Bridge/42]\nID=42\nPassword=synthetic\nTunnelAddr=127.0.0.1\nTunnelPort={}\nSecurityMode=1\nPbxSipIP=pbx.invalid\nPbxSipPort=5060\n# End of 3CX SBC config file",port)).unwrap());
    let account=parse_3cxconfig(format!("<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>101</Extension><AuthID>test-id</AuthID><AuthPass>test-pass</AuthPass><PBXPublicAddr>127.0.0.1</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>1</UseTunnel><TunnelPort>{port}</TunnelPort><TunnelPass>synthetic</TunnelPass><EXTGUID>01234567-89ab-cdef-0123-456789abcdef</EXTGUID></tconfig>")).unwrap();
    let mut events = vec![];
    let stop = AtomicBool::new(false);
    let report = |e| {
        if case == Case::Blocked && e == Event::Registered {
            stop.store(true, std::sync::atomic::Ordering::Relaxed)
        }
        events.push(e)
    };
    let renewals = if app { 0 } else { 2 };
    let network = |config, id, report| match config {
        Some(config) => probe(&account, config, id, renewals, &stop, report),
        None => probe_app_tunnel(&account, id, renewals, &stop, report),
    };
    #[cfg(unix)]
    let result = if let Some((client, out)) = pair {
        crate::run_with(
            &account,
            config,
            id,
            renewals,
            None,
            &stop,
            report,
            |endpoint| {
                assert_eq!(endpoint, ("127.0.0.1", port));
                Ok((std::net::Ipv4Addr::LOCALHOST, client, Some(out)))
            },
        )
        .map(|_| ())
    } else {
        network(config, id, report)
    };
    #[cfg(not(unix))]
    let result = network(config, id, report);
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
        Case::LegacyBadPin,
        Case::LegacyBadSignature,
        Case::LegacyWrongIssuer,
        Case::LegacyWrongCa,
        Case::LegacyWrongKey,
        Case::LegacyExpired,
        Case::LegacyExpiredCa,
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

#[test]
fn app_early_activation_and_logout() {
    for case in [Case::AppEarly, Case::AppAuth] {
        let (result, events) = exercise(case);
        assert_eq!(result, Ok(()));
        assert!(events.contains(&Event::UdpActive));
        assert_eq!(events.last(), Some(&Event::Offline));
    }
}

#[test]
fn prelude_stops_at_tls_and_rejects_bad_headers() {
    use core_transport::adapter::AppTunnelAdapter;
    use core_transport::sbc::{AppTunnelConfig, Phase};
    let account = core_account::parse_with_tunnel_default(
        b"<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>101</Extension><AuthID>test-id</AuthID><AuthPass>test-pass</AuthPass><PBXLocalAddr>127.0.0.1</PBXLocalAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>1</UseTunnel><TunnelPass>synthetic</TunnelPass><EXTGUID>synthetic-guid</EXTGUID></tconfig>",
        std::num::NonZeroU16::new(core_transport::sbc::DEFAULT_TUNNEL_PORT)
    ).unwrap();
    let mut a = AppTunnelAdapter::new(AppTunnelConfig::try_from(&account).unwrap());
    assert_eq!(a.endpoint(), ("127.0.0.1", 5090));
    for header in [[4, 0, 0, 0], [1, 2, 254, 253], [3, 0, 252, 255]] {
        let (mut session, _) = a.start(std::net::Ipv4Addr::LOCALHOST).unwrap();
        let data = [&header[..], &[0; 513]].concat();
        let mut input = data.as_slice();
        assert_eq!(
            crate::read_prelude(&mut session, &mut input),
            Err(Error::Prelude)
        );
        assert_eq!(input.len(), 513);
    }
    let (mut session, [hello, _]) = a.start(std::net::Ipv4Addr::LOCALHOST).unwrap();
    let mut data = vec![];
    send(&mut data, b"LAPK");
    send(
        &mut data,
        format!(
            "APDUclnt.{}$7\0",
            AppYsma::decode(hello.payload()).unwrap().client_id()
        )
        .as_bytes(),
    );
    send(&mut data, b"SSA0\x01");
    data.extend_from_slice(b"\x16\x03\x03");
    let mut input = data.as_slice();
    crate::read_prelude(&mut session, &mut input).unwrap();
    assert_eq!(session.phase(), Phase::Tls);
    assert_eq!(input, b"\x16\x03\x03");
}
