#![forbid(unsafe_code)]
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn tool() -> PathBuf {
    if let Some(bin) = env::var_os("NSH_BIN") {
        return PathBuf::from(bin);
    }
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        let path = dir.join("nsh");
        if path.is_file() {
            return path;
        }
    }
    // Local standalone tool from the GlassPhone prototype, only if it
    // matches the inspected distribution. Else require an explicit install.
    let path = PathBuf::from("/tmp/nshproto/tool/bin/nsh");
    let sum = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        sum.stdout
            .starts_with(b"88c035e7c9a46fcd14d6c3bf03f4fda2e872c0ac51b5929893f3c3de9ee2f835 "),
        "Set NSH_BIN to nsh 0.9.0"
    );
    let runner = path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("runtime/macos/nsh-macos-app");
    let sum = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(&runner)
        .output()
        .unwrap();
    assert!(
        sum.stdout
            .starts_with(b"9f6df7c3c8fe9eb68643a88ae3859336e4536869d4a86183f20265b32cb29430 "),
        "Unexpected prototype runtime"
    );
    path
}
fn main() {
    println!("cargo:rustc-check-cfg=cfg(embedded)");
    println!("cargo:rerun-if-env-changed=NSH_BIN");
    let embedded = env!("CARGO_PKG_NAME") == "softphone-embedded";
    if embedded {
        println!("cargo:rustc-cfg=embedded");
    }
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let shell = if embedded {
        here.parent().unwrap()
    } else {
        here.as_path()
    };
    let app = shell.join("../../../../app").canonicalize().unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let stage = out.join("tsx");
    fs::create_dir_all(&stage).unwrap();
    println!(
        "cargo:rerun-if-changed={}",
        shell.join("service.ts").display()
    );
    // Do not hand the compiler repository roots, tests, credentials or fixtures.
    for file in [
        "App.tsx",
        "src/App.tsx",
        "src/bridge/contracts.ts",
        "src/bridge/client.ts",
        "src/state/models.ts",
        "src/state/store.ts",
        "src/theme/platformTheme.ts",
        "src/theme/trayIcons.ts",
        "src/components/CallPanel.tsx",
        "src/components/Common.tsx",
        "src/components/DiagnosticsModal.tsx",
        "src/components/DialpadPanel.tsx",
        "src/components/HistoryPanel.tsx",
        "src/components/OnboardingModal.tsx",
        "src/components/PresenceControl.tsx",
        "src/components/MediaPlayer.tsx",
        "src/components/RecordingsPanel.tsx",
        "src/components/SettingsPanel.tsx",
        "src/components/Sidebar.tsx",
        "src/components/TeamPanel.tsx",
        "src/components/TransferSheet.tsx",
        "src/components/VoicemailPanel.tsx",
    ] {
        let src = app.join(file);
        println!("cargo:rerun-if-changed={}", src.display());
        let target = stage.join(file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let mut code = fs::read_to_string(src).unwrap();
        if !embedded && file == "src/state/store.ts" {
            let original = "nativeModule<Host>(\"host/softphone\")";
            assert!(code.contains(original));
            code = format!(
                "import {{ service }} from '../../service';\n{}",
                code.replace(original, "service")
            );
        }
        fs::write(target, code).unwrap();
    }
    let metadata = if embedded {
        r#"{"name":"Softphone","id":"com.thirdparty.softphone","singleInstance":true}"#
    } else {
        fs::copy(shell.join("service.ts"), stage.join("service.ts")).unwrap();
        r#"{"name":"Softphone","id":"com.thirdparty.softphone","singleInstance":true,"capabilities":{"windows":true,"application":true,"statusBar":true,"clipboard":true,"notifications":true,"process":{"execute":["Softphone"]}}}"#
    };
    fs::write(stage.join("nsh.json"), metadata).unwrap();
    let bin = tool().canonicalize().unwrap();
    println!("cargo:rerun-if-changed={}", bin.display());
    let compiled = out.join("compiled");
    assert!(
        Command::new(&bin)
            .current_dir(&stage)
            .args(["build", "--release", "App.tsx", "-o"])
            .arg(&compiled)
            .status()
            .unwrap()
            .success(),
        "NSH build failed"
    );
    let profile = out.ancestors().nth(3).unwrap();
    let contents = profile.join("gui/Contents");
    let resources = contents.join("Resources");
    fs::create_dir_all(resources.join("nsh")).unwrap();
    fs::copy(compiled.join("bundle.js"), resources.join("app.bundle.js")).unwrap();
    if !embedded {
        let runner = bin
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("runtime/macos/nsh-macos-app");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        println!("cargo:rerun-if-changed={}", runner.display());
        let kit = runner.with_extension("link");
        println!("cargo:rerun-if-changed={}", kit.display());
        println!("cargo:rerun-if-changed=DockIcon.m");
        println!("cargo:rerun-if-changed=link-appkit.sh");
        assert!(
            Command::new("bash")
                .arg("link-appkit.sh")
                .arg(kit)
                .arg(contents.join("MacOS/SoftphoneAppKit"))
                .status()
                .unwrap()
                .success(),
            "AppKit link failed"
        );
        fs::copy(
            compiled.join("bundle.nshc"),
            resources.join("nsh/bundle.nshc"),
        )
        .unwrap();
        fs::copy(
            compiled.join("capabilities.json"),
            resources.join("nsh/capabilities.json"),
        )
        .unwrap();
        fs::write(
            resources.join("nsh/app.json"),
            r#"{"name":"Softphone","id":"com.thirdparty.softphone","version":"1.0.0"}"#,
        )
        .unwrap();
    }
}
