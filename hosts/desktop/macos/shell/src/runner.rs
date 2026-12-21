//! Adapter for the NSH precompiled release runner. Never expose a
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

// Native macOS Finder file/save sheets via AppleScript (never greys out
// unregistered `.3cxconfig` extensions and cleanly returns "" on Cancel -128).
fn panel(save: bool) -> Result<Option<PathBuf>> {
    let script = if save {
        r#"try
            POSIX path of (choose file name with prompt "保存诊断报告" default name "diagnostics.json")
        on error number -128
            ""
        end try"#
    } else {
        r#"try
            POSIX path of (choose file with prompt "选择 3CX 配置文件 (.3cxconfig)")
        on error number -128
            ""
        end try"#
    };
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", script])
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

fn panel_image() -> Result<Option<PathBuf>> {
    let script = r#"try
        POSIX path of (choose file with prompt "选择包含 3CX 二维码的图片" of type {"public.image"})
    on error number -128
        ""
    end try"#;
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", script])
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

fn prompt_link() -> Result<Option<Zeroizing<String>>> {
    let script = r#"try
        text returned of (display dialog "粘贴 3CX 配置链接 (https://...)" default answer "" with title "通过链接导入" buttons {"取消", "导入"} default button "导入")
    on error number -128
        ""
    end try"#;
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", script])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ())?;
    if !out.status.success() {
        return Err(());
    }
    let text = Zeroizing::new(
        std::str::from_utf8(&out.stdout)
            .map_err(|_| ())?
            .split_whitespace()
            .collect::<String>()
            .trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>'))
            .to_owned(),
    );
    Ok((!text.is_empty()).then_some(text))
}
fn host_error() -> String {
    "host.unavailable".to_owned()
}

fn call(
    rt: &SoftphoneDesktopRuntime,
    method: &str,
    arg: &Value,
) -> std::result::Result<Value, String> {
    let text = || {
        arg.as_str()
            .ok_or_else(|| "host.invalid_request".to_owned())
    };
    let parse_error = || "host.invalid_request".to_owned();
    match method {
        "dispatch_ui_json" => Ok(json!(rt.dispatch_ui_json(text()?))),
        "events_since" => serde_json::from_str(
            &rt.events_since(arg.as_u64().ok_or_else(parse_error)?)
                .map_err(|_| host_error())?,
        )
        .map_err(|_| host_error()),
        "pickSource" if matches!(text()?, "file" | "drop" | "share") => {
            match panel(false).map_err(|_| host_error())? {
                Some(path) => Ok(json!(import(rt, &path).map_err(|_| host_error())?)),
                None => Ok(Value::Null),
            }
        }
        "pickSource" if text()? == "image" => match panel_image().map_err(|_| host_error())? {
            Some(path) => {
                let candidates = crate::qr_image::decode_qr_image(&path)
                    .map_err(|_| "image.no_qr".to_owned())?;
                if candidates.is_empty() {
                    return Err("image.no_qr".to_owned());
                }
                let mut last_error = "link.invalid_payload".to_owned();
                for qr in candidates {
                    match rt.import_provisioning_url_detailed(&qr) {
                        Ok(handle) => return Ok(json!(handle)),
                        Err(e) => last_error = e.code(),
                    }
                }
                Err(last_error)
            }
            None => Ok(Value::Null),
        },
        "pickSource" if text()? == "link" => {
            match prompt_link().map_err(|_| "link.dialog_failed".to_owned())? {
                Some(url) => match rt.import_provisioning_url_detailed(&url) {
                    Ok(handle) => Ok(json!(handle)),
                    Err(e) => Err(e.code()),
                },
                None => Ok(Value::Null),
            }
        }
        "saveDiagnostics" => match panel(true).map_err(|_| host_error())? {
            Some(path) => Ok(json!(rt
                .save_diagnostics(&path, text()?)
                .map_err(|_| host_error())?)),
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
                .map_err(|_| host_error())?;
            if !status.success() {
                return Err(host_error());
            }
            Ok(Value::Null)
        }
        "outputs" => Ok(Value::Array(
            audio_engine::device::list_output_devices()
                .into_iter()
                .map(|d| json!({"id":d.id,"label":d.label}))
                .collect(),
        )),
        "chooseOutput" => Ok(json!(rt.choose_output(
            serde_json::from_value(arg.clone()).map_err(|_| parse_error())?
        ))),
        "quit" => Ok(json!(rt
            .quit(arg.as_bool().unwrap_or(false))
            .map_err(|_| host_error())?)),
        _ => Err("host.invalid_request".to_owned()),
    }
}
fn serve(rt: SoftphoneDesktopRuntime) -> Result<()> {
    let rt = std::sync::Arc::new(rt);
    let mut login = super::login::Login::default();
    let mut playback = super::playback::Playback::default();
    let mut input = io::stdin().lock();
    let events = rt.subscribe_events().map_err(|_| ())?;
    std::thread::Builder::new()
        .name("softphone-ui-wake".into())
        .spawn(move || {
            while events.recv().is_ok() {
                let mut out = io::stdout().lock();
                if out
                    .write_all(b"{\"event\":\"changed\"}\n")
                    .and_then(|_| out.flush())
                    .is_err()
                {
                    break;
                }
            }
        })
        .map_err(|_| ())?;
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
        let mut request: Value = serde_json::from_slice(&line).map_err(|_| ())?;
        let id = request["id"].as_u64().ok_or(())?;
        let method = request["method"].as_str().ok_or(())?;
        // A login may take multiple round trips. Replies are correlated by id,
        // so the service can keep handling call events and cancellation.
        if method == "loginCredentials" {
            drop(line);
            let args = request["args"].take();
            if args["action"] == "cancel" {
                login.cancel();
                reply(id, Ok(Value::Null))?;
            } else if let Err(error) = login.submit(rt.clone(), id, args) {
                reply(id, Err(error))?;
            }
            continue;
        }
        let commit = method == "dispatch_ui_json" && request["args"].as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .is_some_and(|v| v["type"] == "commitImport");
        let picking = method == "pickSource";
        if commit || picking {
            let runtime = rt.clone();
            let work = if commit { "dispatch_ui_json" } else { "pickSource" };
            if std::thread::Builder::new().name("softphone-import".into()).spawn(move || {
                let _ = reply(id, call(&runtime, work, &request["args"]));
            }).is_err() {
                reply(id, Err(host_error()))?;
            }
            continue;
        }
        let result = if method == "media" {
            playback.handle(&rt, &request["args"]).map_err(|_| host_error())
        } else {
            call(&rt, method, &request["args"])
        };
        let stopped = method == "quit"
            && result
                .as_ref()
                .map_or(false, |value| value == &Value::Bool(true));
        reply(id, result)?;
        if stopped {
            return Ok(());
        }
    }
}

pub(super) fn reply(id: u64, result: std::result::Result<Value, String>) -> Result<()> {
    let message = match result {
        Ok(value) => json!({"id":id,"ok":true,"value":value}),
        Err(error) => json!({"id":id,"ok":false,"value":Value::Null,"error":error}),
    };
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, &message).map_err(|_| ())?;
    output.write_all(b"\n").and_then(|_| output.flush()).map_err(|_| ())
}
