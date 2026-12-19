use super::*;
use core_model::AccountId;
use core_model::CapabilityStatus::*;
use ImportError::*;

pub const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<tconfig>
<ConfigVersion>2</ConfigVersion><PbxVersion>20.0.10.1785</PbxVersion><CryptoVersion>0</CryptoVersion>
<Extension>0205</Extension><EXTGUID>guid-a</EXTGUID><AccountName>A &amp; B</AccountName>
<AuthID>synthetic-id</AuthID><AuthPass>synthetic-pass</AuthPass>
<PBXPublicAddr>pbx.acme.test</PBXPublicAddr><PBXLocalAddr>192.0.2.1</PBXLocalAddr>
<PBXSipPort>5060</PBXSipPort><UseTunnel>1</UseTunnel><TunnelPort>5090</TunnelPort><TunnelPass>synthetic-tunnel</TunnelPass>
<ProvLink>synthetic-link</ProvLink><ProvLinkExternal>synthetic-external</ProvLinkExternal>
<RefreshToken>synthetic-refresh</RefreshToken><VMAILPIN>synthetic-pin</VMAILPIN>
<Codecs><Codec>PCMA</Codec><Codec>PCMU</Codec></Codecs>
<ExtCodecs>PCMA,G729</ExtCodecs><DtmfPayload>101</DtmfPayload><DtmfRFC2833>1</DtmfRFC2833>
<SIPTransport>2</SIPTransport><RTPTransport>1</RTPTransport><RegistrationTime/>
</tconfig>"#;
const URI: &str = "https://pbx.acme.test/provisioning/synthetic-token/0205.3cxconfig";
fn grant() -> VerifiedProvisioning<'static> {
    VerifiedProvisioning {
        url: URI,
        config: XML.as_bytes(),
        expires_at_utc: qr::now().unwrap() + 300,
    }
}
fn stage(store: &mut AccountStore, xml: &str) -> PreviewId {
    store
        .preview_import(parse_3cxconfig(xml).unwrap())
        .unwrap()
        .preview_id
}

#[test]
fn parses_separate_versions_preferences_and_negotiated_expiry() {
    let import = parse_3cxconfig(XML).unwrap();
    let s = import.settings();
    assert_eq!(
        (&*s.config_version, &*s.pbx_version, &*s.crypto_version),
        ("2", "20.0.10.1785", "0")
    );
    assert_eq!(import.preview().extension, "0205");
    assert_eq!(import.preview().account_name.as_deref(), Some("A & B"));
    assert_eq!(s.codecs, ["PCMA", "PCMU"]);
    assert_eq!(s.ext_codecs, ["PCMA", "G729"]);
    assert_eq!(s.dtmf_payload_type, Some(101));
    assert_eq!(s.dtmf_rfc2833, Some(true));
    assert_eq!(s.sip_transport.as_deref(), Some("2"));
    assert_eq!(s.rtp_transport.as_deref(), Some("1"));
    assert_eq!(s.registration_time, None);
    assert_eq!(
        parse_3cxconfig(XML.replace(
            "<RegistrationTime/>",
            "<RegistrationTime>180</RegistrationTime>"
        ))
        .unwrap()
        .settings()
        .registration_time
        .unwrap()
        .get(),
        180
    );
}

#[test]
fn rejects_malformed_oversized_and_entity_input() {
    for input in [
        XML.replace("tconfig", "config"),
        XML.replace("</Extension>", "</Other>"),
        XML.replace("A &amp; B", "&unknown;"),
        XML.replace(
            "<tconfig>",
            "<!DOCTYPE tconfig SYSTEM 'https://invalid.test/'><tconfig>",
        ),
        XML.replace(
            "<tconfig>",
            "<!DOCTYPE tconfig [<!ENTITY x SYSTEM 'file:///synthetic'>]><tconfig>",
        ),
        XML.replace("0205", "<!ENTITY x 'test'>"),
        format!("{XML}<other/>"),
        format!("{XML}\0"),
        format!("{XML}<"),
        String::new(),
    ] {
        assert_eq!(parse_3cxconfig(input).unwrap_err(), MalformedXml);
    }
    let mut input = XML.as_bytes().to_vec();
    input.resize(MAX_SIZE, b' ');
    assert!(parse_3cxconfig(&input).is_ok());
    input.push(b' ');
    assert_eq!(parse_3cxconfig(input).unwrap_err(), TooLarge);
}

#[test]
fn rejects_all_duplicate_critical_tags_across_sections() {
    for tag in [
        "Extension",
        "EXTGUID",
        "AuthID",
        "AuthPass",
        "PBXPublicAddr",
        "PBXLocalAddr",
        "PBXSipPort",
        "UseTunnel",
        "TunnelPort",
        "TunnelPass",
        "CryptoVersion",
    ] {
        assert_eq!(
            parse_3cxconfig(XML.replace(
                "</tconfig>",
                &format!("<nested><{tag}/></nested></tconfig>")
            ))
            .unwrap_err(),
            DuplicateField
        );
    }
}

#[test]
fn never_downgrades_or_deregisters() {
    for (old, new, error) in [
        (
            "<CryptoVersion>0",
            "<CryptoVersion>99",
            UnknownCryptoVersion,
        ),
        ("synthetic-pass", "", MissingCredentials),
        ("synthetic-id", " ", MissingCredentials),
        (
            "<TunnelPass>synthetic-tunnel</TunnelPass>",
            "",
            InvalidField("TunnelPass"),
        ),
        (
            "<TunnelPort>5090</TunnelPort>",
            "",
            InvalidField("TunnelPort"),
        ),
        ("5090", "65536", InvalidField("TunnelPort")),
        ("5060", "0", InvalidField("PBXSipPort")),
        ("<UseTunnel>1", "<UseTunnel>true", InvalidField("UseTunnel")),
        (
            "<RegistrationTime/>",
            "<RegistrationTime>0</RegistrationTime>",
            InvalidField("RegistrationTime"),
        ),
        (
            "pbx.acme.test",
            "user@pbx.acme.test",
            InvalidField("PBX address"),
        ),
    ] {
        assert_eq!(parse_3cxconfig(XML.replace(old, new)).unwrap_err(), error);
    }
    let direct = XML
        .replace("<UseTunnel>1", "<UseTunnel>0")
        .replace("synthetic-tunnel", "");
    assert!(!parse_3cxconfig(direct).unwrap().settings().use_tunnel);
}

#[test]
fn a01_qr_file_and_update_have_one_identity() {
    let mut store = AccountStore::new();
    let qr = parse_official_qr(URI, grant()).unwrap();
    assert_eq!(qr.preview(), parse_3cxconfig(XML).unwrap().preview());
    let id = store.preview_import(qr).unwrap().preview_id;
    let first = store.commit_import(id, true).unwrap();
    assert_eq!(
        (
            first.capabilities.dial,
            first.capabilities.push,
            first.capabilities.history
        ),
        (Verified, Pending, Pending)
    );
    for name in ["Alice", "Bob"] {
        let id = stage(
            &mut store,
            &XML.replace("A &amp; B", name)
                .replace("pbx.acme.test", "PBX.ACME.TEST"),
        );
        let updated = store.commit_import(id, true).unwrap();
        assert_eq!(first.account_id, updated.account_id);
        assert_eq!(updated.preview.account_name.as_deref(), Some(name));
    }
}

#[test]
fn a02_qr_expiry_origin_and_format() {
    let json = format!(
        r#"{{"url":"{URI}","expires_at":{}}}"#,
        grant().expires_at_utc
    );
    assert!(parse_official_qr(&json, grant()).is_ok());
    assert_eq!(
        parse_official_qr(&format!(r#"{{"url":"{URI}","expires_at":1}}"#), grant()).unwrap_err(),
        ExpiredQr
    );
    assert_eq!(
        parse_official_qr(
            URI,
            VerifiedProvisioning {
                expires_at_utc: 0,
                ..grant()
            }
        )
        .unwrap_err(),
        ExpiredQr
    );
    let expired = format!("{URI}?exp=1");
    assert_eq!(
        parse_official_qr(
            &expired,
            VerifiedProvisioning {
                url: &expired,
                ..grant()
            }
        )
        .unwrap_err(),
        ExpiredQr
    );
    for url in [
        "https://unknown.test/file",
        "http://pbx.acme.test/provisioning/x/y",
        "https://user@pbx.acme.test/provisioning/x/y",
        "https://pbx.acme.test/provisioning/../other",
        "{}",
    ] {
        assert_eq!(
            parse_official_qr(url, VerifiedProvisioning { url, ..grant() }).unwrap_err(),
            UnknownQr
        );
    }
    let changed = URI.replace("pbx.acme.test", "other.test");
    assert_eq!(parse_official_qr(&changed, grant()).unwrap_err(), UnknownQr);
    assert_eq!(
        parse_official_qr(
            &changed,
            VerifiedProvisioning {
                url: &changed,
                ..grant()
            }
        )
        .unwrap_err(),
        IdentityMismatch
    );
}

#[test]
fn a02_failures_cancellation_and_removal_are_atomic() {
    let mut store = AccountStore::new();
    let id = stage(&mut store, XML);
    let first = store.commit_import(id.clone(), true).unwrap();
    assert_eq!(store.commit_import(id, true), Err(InvalidPreview));
    let id = stage(
        &mut store,
        &XML.replace("A &amp; B", "Changed")
            .replace("synthetic-pass", "revoked"),
    );
    assert_eq!(store.commit_import(id, false), Err(VerificationFailed));
    let id = stage(&mut store, XML);
    store.cancel_preview(id.clone()).unwrap();
    assert_eq!(store.commit_import(id, true), Err(InvalidPreview));
    for other in [
        XML.replace("guid-a", "guid-b"),
        XML.replace("pbx.acme.test", "other.test"),
    ] {
        let id = stage(&mut store, &other);
        assert_eq!(store.commit_import(id, true), Err(ReplaceRequired));
    }
    assert_eq!(store.active_account(), Some(&first));
    let id = stage(&mut store, &XML.replace("guid-a", "guid-b"));
    let second = store
        .commit_with_options(
            id,
            true,
            CommitOptions {
                replace: Some(first.account_id.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_ne!(second.account_id, first.account_id);
    assert!(store.remove_account(first.account_id).is_err());
    let id = stage(&mut store, XML);
    assert!(
        store
            .remove_account(second.account_id)
            .unwrap()
            .original_file_retained_by_user
    );
    assert!(store.active_account().is_none());
    assert_eq!(store.commit_import(id, true), Err(InvalidPreview));
}

#[test]
fn guid_fallback_requires_explicit_confirmation() {
    let mut store = AccountStore::new();
    let xml = XML.replace("guid-a", "");
    let id = stage(&mut store, &xml);
    assert_eq!(store.commit_import(id, true), Err(ConfirmationRequired));
    let id = stage(&mut store, &xml);
    assert!(store
        .commit_with_options(
            id,
            true,
            CommitOptions {
                confirm_extension_identity: true,
                ..Default::default()
            }
        )
        .is_ok());
}

#[test]
fn s01_debug_and_json_only_expose_public_projection() {
    let mut store = AccountStore::new();
    let staged = parse_official_qr(URI, grant()).unwrap();
    assert_eq!(format!("{:?}", staged.secrets().auth_pass), "[REDACTED]");
    assert_eq!(format!("{:#?}", staged.secrets()), "[REDACTED]");
    assert_eq!(format!("{staged:?}"), "[REDACTED]");
    let preview = store.preview_import(staged).unwrap();
    let state = store
        .commit_import(preview.preview_id.clone(), true)
        .unwrap();
    let output = format!(
        "{preview:?}{state:?}{}{}",
        serde_json::to_string(&preview).unwrap(),
        serde_json::to_string(&state).unwrap()
    );
    for forbidden in [
        "synthetic",
        "AuthID",
        "AuthPass",
        "TunnelPass",
        "ProvLink",
        "RefreshToken",
        "VMAILPIN",
        "guid-a",
        "<tconfig>",
    ] {
        assert!(!output.contains(forbidden));
    }
}

#[test]
fn superseded_preview_cannot_verify_or_commit() {
    let mut store = AccountStore::new();
    let old = stage(&mut store, XML);
    let current = stage(&mut store, &XML.replace("guid-a", "guid-b"));
    assert_eq!(store.for_verification(&old).unwrap_err(), InvalidPreview);
    assert_eq!(store.commit_import(old, true), Err(InvalidPreview));
    assert_eq!(
        store.for_verification(&current).unwrap().ext_guid(),
        Some("guid-b")
    );
    assert!(store.commit_import(current, true).is_ok());
}

#[test]
fn rejects_hidden_credentials_and_unrecognized_qr_routes() {
    let xml = XML.replace(
        "<AuthPass>synthetic-pass</AuthPass>",
        "<metadata><AuthPass>hidden</AuthPass></metadata>",
    );
    assert_eq!(parse_3cxconfig(xml).unwrap_err(), MalformedXml);
    for url in [
        "https://pbx.acme.test/provisioning/a/unknown.html",
        "https://pbx.acme.test/provisioning/a/x.3cxconfig?redirect=other",
    ] {
        assert_eq!(
            parse_official_qr(url, VerifiedProvisioning { url, ..grant() }).unwrap_err(),
            UnknownQr
        );
    }
}

#[test]
fn parses_and_redacts_refresh_token_and_myphone_server() {
    let xml = XML.replace(
        "</tconfig>",
        "<MyPhoneServer>mp.acme.test</MyPhoneServer><MyPhoneServerPort>5001</MyPhoneServerPort></tconfig>",
    );
    let staged = parse_3cxconfig(xml).unwrap();
    assert_eq!(
        staged
            .secrets()
            .refresh_token
            .as_ref()
            .map(SecretString::expose_secret),
        Some("synthetic-refresh")
    );
    assert_eq!(
        staged.settings().myphone_server.as_deref(),
        Some("mp.acme.test")
    );
    assert_eq!(
        staged.settings().myphone_port.map(NonZeroU16::get),
        Some(5001)
    );
    assert!(!format!("{staged:?}").contains("synthetic-refresh"));
    assert_eq!(
        staged
            .transport_copy()
            .secrets()
            .refresh_token
            .as_ref()
            .map(SecretString::expose_secret),
        Some("synthetic-refresh")
    );
}

#[test]
fn multi_account_add_switch_and_remove_keep_one_active() {
    let mut store = AccountStore::new();
    let id = stage(&mut store, XML);
    let first = store.commit_import(id, true).unwrap();
    let other = XML
        .replace("0205", "0206")
        .replace("guid-a", "guid-b")
        .replace("A &amp; B", "Second");
    let id = stage(&mut store, &other);
    assert_eq!(store.commit_import(id, true), Err(ReplaceRequired));
    let id = stage(&mut store, &other);
    let second = store
        .commit_with_options(
            id,
            true,
            CommitOptions {
                add_account: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_ne!(first.account_id, second.account_id);
    assert_eq!(store.list_accounts().count(), 2);
    assert_eq!(store.active_account(), Some(&second));
    assert_eq!(store.active_id(), Some(&second.account_id));
    assert_eq!(store.active_ext_guid().as_deref(), Some("guid-b"));
    let switched = store.switch_account(first.account_id.clone()).unwrap();
    assert_eq!(switched, first);
    assert_eq!(store.active_account(), Some(&first));
    assert_eq!(store.active_id(), Some(&first.account_id));
    assert_eq!(store.active_ext_guid().as_deref(), Some("guid-a"));
    assert_eq!(
        store.switch_account(AccountId("f".repeat(32))),
        Err(AccountNotFound)
    );
    // Removing the active account promotes the remaining account.
    store.remove_account(first.account_id.clone()).unwrap();
    assert_eq!(store.list_accounts().count(), 1);
    assert_eq!(store.active_account(), Some(&second));
    store.remove_account(second.account_id.clone()).unwrap();
    assert!(store.active_account().is_none());
    assert_eq!(store.list_accounts().count(), 0);
}
