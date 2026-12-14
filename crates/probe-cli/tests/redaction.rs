use std::{fs, process::Command};

#[test]
fn account_only_is_offline_and_never_echoes_inputs() {
    let path = std::env::temp_dir().join(format!("probe-private-{}.xml", std::process::id()));
    fs::write(&path,"<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>901</Extension><AuthID>secret-id</AuthID><AuthPass>secret-pass</AuthPass><PBXPublicAddr>private.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>1</UseTunnel><TunnelPort>5090</TunnelPort><TunnelPass>secret-tunnel</TunnelPass></tconfig>").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_3cx-probe"))
            .arg(&path)
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&[]);
    let bad = run(&["--insecure", "secret-value"]);
    fs::remove_file(path).unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        out.stdout,
        b"extra_sbc=false independent=unverified bridge_id=unavailable network=false\n"
    );
    assert!(out.stderr.is_empty());
    assert!(!bad.status.success());
    assert!(bad.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&bad.stderr).contains("secret"));
}
