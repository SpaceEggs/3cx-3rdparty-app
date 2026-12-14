//! Adapter for the NSH 0.9 precompiled release runner. Never expose a
//! general command runner or arbitrary file access to the child protocol.
use super::{import, runtime, Result, SoftphoneDesktopRuntime};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

pub fn launch(contents: &Path, exe: &Path, dir: &Path) -> Result<()> {
    if std::env::args_os().nth(1).is_some_and(|a| a == "--service") {
        return serve(runtime(dir)?);
    }
    let bin = exe.parent().ok_or(())?;
    // Only the sibling named Softphone is launchable by this UI. Do not
    // inherit any development bundle, plugin or update directory override.
    let _ = Command::new(contents.join("MacOS/SoftphoneAppKit"))
        .env("PATH", std::env::join_paths([bin]).map_err(|_| ())?)
        .env_remove("NSH_APP_DIR")
        .env_remove("NSH_CHUNK_DIR")
        .env("RUST_LOG", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .exec();
    Err(())
}

// AppKit via the system's JavaScript for Automation bridge. All programs
// are constants. Paths go to the Rust owner only and never into argv.
fn panel(save: bool) -> Result<Option<PathBuf>> {
    let script = if save {
        r#"ObjC.import('AppKit'); $.NSApplication.sharedApplication.activateIgnoringOtherApps(true);
        var p=$.NSSavePanel.savePanel; p.nameFieldString='diagnostics.json'; p.allowedFileTypes=['json'];
        p.runModal==1 ? ObjC.unwrap(p.URL.path) : ''"#
    } else {
        r#"ObjC.import('AppKit'); $.NSApplication.sharedApplication.activateIgnoringOtherApps(true);
        var p=$.NSOpenPanel.openPanel; p.allowsMultipleSelection=false; p.canChooseDirectories=false; p.allowedFileTypes=['3cxconfig'];
        p.runModal==1 ? ObjC.unwrap(p.URL.path) : ''"#
    };
    let out = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ())?;
    if !out.status.success() {
        return Err(());
    }
    let path = std::str::from_utf8(&out.stdout)
        .map_err(|_| ())?
        .trim_end_matches('\n');
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}
fn call(rt: &SoftphoneDesktopRuntime, method: &str, arg: &Value) -> Result<Value> {
    let text = || arg.as_str().ok_or(());
    match method {
        "dispatch_ui_json" => Ok(json!(rt.dispatch_ui_json(text()?))),
        "events_since" => {
            serde_json::from_str(&rt.events_since(arg.as_u64().ok_or(())?).map_err(|_| ())?)
                .map_err(|_| ())
        }
        "pickSource" if matches!(text()?, "file" | "drop" | "share") => match panel(false)? {
            Some(path) => Ok(json!(import(rt, &path)?)),
            None => Ok(Value::Null),
        },
        "saveDiagnostics" => match panel(true)? {
            Some(path) => Ok(json!(rt
                .save_diagnostics(&path, text()?)
                .map_err(|_| ())?)),
            None => Ok(json!(false)),
        },
        "testMicrophone" => Ok(json!(rt.test_microphone())),
        "openSettings" => {
            let status = Command::new("/usr/bin/open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|_| ())?;
            if !status.success() {
                return Err(());
            }
            Ok(Value::Null)
        }
        "outputs" => Ok(Value::Array(
            audio_engine::device::list_output_devices()
                .into_iter()
                .map(|d| json!({"id":d.id,"label":d.label}))
                .collect(),
        )),
        "chooseOutput" => Ok(json!(
            rt.choose_output(serde_json::from_value(arg.clone()).map_err(|_| ())?)
        )),
        "quit" => Ok(json!(rt
            .quit(arg.as_bool().unwrap_or(false))
            .map_err(|_| ())?)),
        _ => Err(()),
    }
}
fn serve(rt: SoftphoneDesktopRuntime) -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut line = Zeroizing::new(Vec::new());
        let n = input
            .by_ref()
            .take(1_048_577)
            .read_until(b'\n', &mut line)
            .map_err(|_| ())?;
        if n == 0 {
            rt.quit(true).map_err(|_| ())?;
            return Ok(());
        }
        if n > 1_048_576 {
            return Err(());
        }
        let request: Value = serde_json::from_slice(&line).map_err(|_| ())?;
        let id = request["id"].as_u64().ok_or(())?;
        let method = request["method"].as_str().ok_or(())?;
        let result = call(&rt, method, &request["args"]);
        let stopped = method == "quit" && result == Ok(Value::Bool(true));
        let reply = json!({"id":id,"ok":result.is_ok(),"value":result.unwrap_or(Value::Null)});
        serde_json::to_writer(&mut output, &reply).map_err(|_| ())?;
        output
            .write_all(b"\n")
            .and_then(|_| output.flush())
            .map_err(|_| ())?;
        if stopped {
            return Ok(());
        }
    }
}
