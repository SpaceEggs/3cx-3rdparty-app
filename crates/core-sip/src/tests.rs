use super::*;
use core_account::SecretString;
use RegistrationEvent::*;
fn credentials(user: &str, pass: &str) -> Credentials {
    Credentials {
        auth_id: SecretString::new(user.into()),
        auth_pass: SecretString::new(pass.into()),
    }
}
fn machine() -> RegistrationMachine {
    RegistrationMachine::new(
        "pbx.invalid",
        "101",
        "192.0.2.1:5060".parse().unwrap(),
        credentials("test-user", "synthetic-pass"),
    )
    .unwrap()
}
fn sent(e: Result<RegistrationEvent>) -> Message {
    let Send(m) = e.unwrap() else { panic!() };
    assert_eq!(Message::from_frame(&m.frame().unwrap()).unwrap(), m);
    m
}
fn challenge(r: &Message, status: u16) -> Message {
    r.reply(status, "Challenge")
        .unwrap()
        .header(
            if status == 401 {
                "WWW-Authenticate"
            } else {
                "Proxy-Authenticate"
            },
            r#"Digest realm="pbx.invalid", nonce="xyz", algorithm=MD5"#,
        )
        .unwrap()
}
#[test]
fn rfc2617_vector_and_rejected_algorithms() {
    let c = credentials("Mufasa", "Circle Of Life");
    let r=Message::response(401,"Unauthorized").unwrap().header("WWW-Authenticate",r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="a,b""#).unwrap();
    let (_, v) = c
        .authorization(&r, "GET", "/dir/index.html", "0a4f113b", 1)
        .unwrap();
    assert!(v.contains("6629fae49393a05397450978507c4ef1"));
    assert!(v.contains("nc=00000001") && v.contains("opaque=\"a,b\""));
    for bad in [
        "algorithm=SHA-256",
        "qop=auth-int",
        "nonce=duplicate",
        "qop=\"auth",
    ] {
        let r = Message::response(407, "Challenge")
            .unwrap()
            .header(
                "Proxy-Authenticate",
                format!("Digest realm=r,nonce=n,{bad}"),
            )
            .unwrap();
        assert_eq!(
            c.authorization(&r, "REGISTER", "sip:x", "c", 1),
            Err(Error::Challenge)
        )
    }
}
#[test]
fn challenge_retry_identity_and_rejection() {
    for status in [401, 407] {
        let mut m = machine();
        let a = sent(m.register(300));
        assert_eq!(a.values("User-Agent").next(), Some(crate::USER_AGENT));
        let ch = challenge(&a, status);
        let b = sent(m.receive(&ch, 0));
        assert_ne!(a.get("Via"), b.get("Via"));
        assert_eq!(b.get("Call-ID"), a.get("Call-ID"));
        assert_eq!(b.cseq(), Ok((2, "REGISTER")));
        assert!(b.get("From").unwrap().contains("sip:101@pbx.invalid"));
        let h = if status == 401 {
            "Authorization"
        } else {
            "Proxy-Authorization"
        };
        let digest = b.get(h).unwrap();
        assert!(digest.contains("username=\"test-user\""));
        assert!(!digest.contains("synthetic-pass"));
        assert!(digest.contains("93b9cf8eae5d23d4b42804a792ef3416"));
        assert!(!format!("{b:?}").contains("test-user"));
        assert_eq!(m.receive(&ch, 1), Ok(Ignored));
        assert_eq!(m.receive(&challenge(&b, status), 2), Ok(Reconfigure));
        assert_eq!(m.receive(&b.reply(200, "OK").unwrap(), 3), Ok(Ignored));
    }
    let mut m = machine();
    let a = sent(m.register(10));
    assert_eq!(
        m.receive(&a.reply(403, "Forbidden").unwrap(), 0),
        Ok(Reconfigure)
    );
}
#[test]
fn min_expires_renewal_expiry_and_local_only_logout() {
    let mut m = machine();
    let r = sent(m.register(10));
    let r = sent(
        m.receive(
            &r.reply(423, "Interval Too Brief")
                .unwrap()
                .header("Min-Expires", "120")
                .unwrap(),
            0,
        ),
    );
    assert_eq!(r.get("Expires"), Some("120"));
    let ok=r.reply(200,"OK").unwrap().header("Contact",r#""Other, Device" <sip:101@192.0.2.2:5060>;expires=12, <sip:101@192.0.2.1:5060>;expires=100"#).unwrap().header("Expires","999").unwrap();
    assert_eq!(
        m.receive(&ok, 10),
        Ok(Online {
            renew_ms: 80010,
            expires_ms: 100010
        })
    );
    assert_eq!(m.tick(80009), Ok(Ignored));
    let renewal = sent(m.tick(80010));
    assert!(m.online(100009));
    assert_eq!(m.tick(100010), Ok(Expired));
    assert!(!m.online(100010));
    let ok = renewal
        .reply(200, "OK")
        .unwrap()
        .header("Expires", "60")
        .unwrap();
    assert_eq!(
        m.receive(&ok, 100020),
        Ok(Online {
            renew_ms: 148020,
            expires_ms: 160020
        })
    );
    let logout = sent(m.deregister());
    let retry = sent(m.receive(&challenge(&logout, 407), 100030));
    assert_eq!(
        retry.get("Contact"),
        Some("<sip:101@192.0.2.1:5060>;expires=0")
    );
    assert_eq!(retry.get("Expires"), Some("0"));
    assert_eq!(
        m.receive(&retry.reply(200, "OK").unwrap(), 100040),
        Ok(Offline)
    );
    assert!(!m.online(100041));
}
#[test]
fn another_binding_cannot_put_us_online() {
    let mut m = machine();
    let r = sent(m.register(10));
    let other = r
        .reply(200, "OK")
        .unwrap()
        .header("Contact", "<sip:101@192.0.2.11:5060>;expires=99")
        .unwrap()
        .header("Expires", "10")
        .unwrap();
    assert_eq!(m.receive(&other, 0), Err(Error::Expiry));
    assert!(!m.online(1))
}
fn request(verb: &str) -> Message {
    Message::request(verb, "sip:102@pbx.invalid")
        .unwrap()
        .header("Via", "SIP/2.0/UDP 192.0.2.1;branch=z9hG4bK-1")
        .unwrap()
        .header("From", "<sip:101@pbx.invalid>;tag=a")
        .unwrap()
        .header("To", "<sip:102@pbx.invalid>;tag=b")
        .unwrap()
        .header("Call-ID", "test")
        .unwrap()
        .header("Max-Forwards", "70")
        .unwrap()
        .header("CSeq", format!("2 {verb}"))
        .unwrap()
}
#[test]
fn round_trip_sip0_and_keepalive() {
    for verb in [
        "INVITE", "ACK", "CANCEL", "BYE", "REFER", "NOTIFY", "OPTIONS",
    ] {
        let mut m = request(verb);
        match verb {
            "REFER" => {
                m = m
                    .header("Refer-To", "<sip:103@pbx.invalid>")
                    .unwrap()
                    .header("Replaces", "test;to-tag=b;from-tag=a")
                    .unwrap()
            }
            "NOTIFY" => {
                m = m
                    .header("Event", "message-summary")
                    .unwrap()
                    .header("Subscription-State", "active")
                    .unwrap()
            }
            "INVITE" => m = m.with_body("application/sdp", b"v=0\r\n").unwrap(),
            _ => (),
        }
        let frame = m.frame().unwrap();
        assert!(frame.payload().starts_with(b"Sip0"));
        assert_eq!(Message::from_frame(&frame), Ok(m.clone()));
        assert_eq!(
            m.keepalive_reply().unwrap().and_then(|r| r.status()),
            matches!(verb, "NOTIFY" | "OPTIONS").then_some(200)
        );
    }
    for code in [100, 180, 183, 200, 401, 403, 407, 423, 486, 487, 603] {
        let r = request("INVITE").reply(code, "Test").unwrap();
        assert_eq!(Message::parse(&r.encode().unwrap()), Ok(r))
    }
}
#[test]
fn rejects_smuggling_and_missing_mandatory_fields() {
    assert!(Message::request("INVITE", "sip:x\r\nTo: y").is_err());
    assert!(request("INVITE").header("X-Test", "x\r\nTo: y").is_err());
    let raw = String::from_utf8(request("INVITE").encode().unwrap()).unwrap();
    for bad in [
        raw.replace("Content-Length", "l: 0\r\nContent-Length"),
        raw.replace("2 INVITE", "2 ACK"),
        raw.replace("Call-ID:", "i: duplicate\r\nCall-ID:"),
        raw.replace("\r\n", "\n"),
        raw + "tail",
    ] {
        assert!(Message::parse(bad.as_bytes()).is_err())
    }
}

#[test]
fn repeated_renewal_uses_last_confirmation_and_ignores_old_replies() {
    let mut m = machine();
    let mut req = sent(m.register(60));
    for now in [0, 48000, 96000] {
        let success = req
            .reply(200, "OK")
            .unwrap()
            .header("Expires", "60")
            .unwrap();
        assert_eq!(
            m.receive(&success, now),
            Ok(Online {
                renew_ms: now + 48000,
                expires_ms: now + 60000
            })
        );
        req = sent(m.tick(now + 48000));
        assert_eq!(m.receive(&success, now + 48001), Ok(Ignored));
        assert!(m.online(now + 48002))
    }
    assert_eq!(m.tick(156000), Ok(Expired))
}
#[test]
fn dialog_tags_stay_stable_and_malformed_addresses_fail_closed() {
    let raw = String::from_utf8(request("INVITE").encode().unwrap())
        .unwrap()
        .replace(";tag=b", "");
    let invite = Message::parse(raw.as_bytes()).unwrap();
    let ring = invite.reply_with_tag(180, "Ringing", "local").unwrap();
    let answer = invite.reply_with_tag(200, "OK", "local").unwrap();
    assert_eq!(ring.get("To"), answer.get("To"));
    assert!(ring.get("To").unwrap().ends_with(";tag=local"));
    assert!(Message::parse(raw.replace("SIP/2.0/UDP", "SIP/2.0/").as_bytes()).is_err());
    assert!(Message::parse(raw.replace("<sip:101@pbx.invalid>", "bad").as_bytes()).is_err());
}

#[test]
fn tunnel_prepended_via_and_unsolicited_mwi_notify_interop() {
    let mut m = machine();
    let req = sent(m.register(120));
    let raw_407 = format!(
        "SIP/2.0 407 Proxy Authentication Required\r\n\
         Via: SIP/2.0/UDP 198.51.100.1:55347;branch=z9hG4bK-tunnel;rport;tnlid=clnt.0-test_12345678\r\n\
         Via: {}\r\n\
         Proxy-Authenticate: Digest realm=\"3CXPhoneSystem\", nonce=\"abc123\", algorithm=MD5\r\n\
         From: {}\r\n\
         To: {};tag=srv1\r\n\
         Call-ID: {}\r\n\
         CSeq: 1 REGISTER\r\n\
         Content-Length: 0\r\n\r\n",
        req.get("Via").unwrap(),
        req.get("From").unwrap(),
        req.get("To").unwrap(),
        req.get("Call-ID").unwrap(),
    );
    let challenge = Message::parse(raw_407.as_bytes()).unwrap();
    let authed = sent(m.receive(&challenge, 100));
    assert!(authed.get("Proxy-Authorization").is_some());

    // Non-tunnel prepended Via with wrong branch must still be ignored.
    let bad_via = raw_407.replace(";tnlid=clnt.0-test_12345678", "");
    assert_eq!(
        m.receive(&Message::parse(bad_via.as_bytes()).unwrap(), 101),
        Ok(Ignored)
    );

    // Unsolicited MWI NOTIFY (no Subscription-State) is accepted and replied 200 OK.
    let mwi = request("NOTIFY")
        .header("Event", "message-summary")
        .unwrap()
        .with_body(
            "application/simple-message-summary",
            b"Messages-Waiting: no\r\n",
        )
        .unwrap();
    let parsed_mwi = Message::parse(&mwi.encode().unwrap()).unwrap();
    assert_eq!(
        parsed_mwi
            .keepalive_reply()
            .unwrap()
            .and_then(|r| r.status()),
        Some(200)
    );

    // Non-MWI NOTIFY (e.g. refer) without Subscription-State is still rejected.
    let bad_refer_notify = request("NOTIFY").header("Event", "refer").unwrap();
    assert!(bad_refer_notify.validate().is_err());

    // Prepending a local tunnel hop Via places it above the PBX Via on the wire.
    let reply = parsed_mwi
        .keepalive_reply()
        .unwrap()
        .unwrap()
        .prepend_via("SIP/2.0/UDP 192.0.2.10:5060;branch=z9hG4bK-tunnel;rport")
        .unwrap();
    let vias: Vec<&str> = reply.values("Via").collect();
    assert_eq!(vias.len(), 2);
    assert!(vias[0].contains("branch=z9hG4bK-tunnel"));
    assert_eq!(vias[1], parsed_mwi.get("Via").unwrap());
    assert!(reply.clone().prepend_via("bad").is_err());
}
