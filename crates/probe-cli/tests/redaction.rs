use std::{fs, process::Command};

#[test]
fn account_only_is_offline_and_never_echoes_inputs() {
    let path = std::env::temp_dir().join(format!("probe-private-{}.xml", std::process::id()));
    let fixture="<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>901</Extension><AuthID>secret-id</AuthID><AuthPass>secret-pass</AuthPass><PBXPublicAddr>private.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>1</UseTunnel><TunnelPort>5090</TunnelPort><TunnelPass>secret-tunnel</TunnelPass></tconfig>";
    fs::write(&path, fixture).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_3cx-probe"))
            .arg(&path)
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&[]);
    let bad = run(&["--insecure", "secret-value"]);
    let configured = fixture.replace(
        "<TunnelPort>5090</TunnelPort>",
        "<EXTGUID>synthetic-secret-guid</EXTGUID>",
    );
    fs::write(&path, &configured).unwrap();
    let dry = run(&[]);
    // Use the XML as deliberately invalid local PEM input. No network is opened.
    let file = path.to_str().unwrap();
    let args = ["--ca", file, "--chain", file, "--key", file];
    let no_pin = run(&args);
    assert_eq!(no_pin.stderr, b"error=identity\n");
    let malformed = run(&[&args[..], &["--pin-file", file]].concat());
    assert_eq!(malformed.stderr, b"error=pin\n");
    let missing = path.with_extension("missing-pin");
    let absent = run(&[&args[..], &["--pin-file", missing.to_str().unwrap()]].concat());
    assert_eq!(absent.stderr, b"error=file_read\n");
    assert!(dry.status.success());
    assert_eq!(
        dry.stdout,
        b"mode=app_tunnel extra_sbc=false independent=verified configured=true network=false\n"
    );
    assert!(dry.stderr.is_empty());
    fs::write(
        &path,
        configured.replace("</tconfig>", "<TunnelPort>0</TunnelPort></tconfig>"),
    )
    .unwrap();
    let invalid = run(&[]);
    assert!(!invalid.status.success());
    assert_eq!(invalid.stderr, b"error=account\n");
    fs::remove_file(path).unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        out.stdout,
        b"mode=app_tunnel extra_sbc=false independent=verified configured=false network=false\n"
    );
    assert!(out.stderr.is_empty());
    assert!(!bad.status.success());
    assert!(bad.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&bad.stderr).contains("secret"));
}
