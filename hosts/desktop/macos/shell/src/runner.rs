//! Adapter for the NSH 0.9 precompiled release runner. Never expose a
//! general command runner or arbitrary file access to the child protocol.
use super::{import, runtime, Result, SoftphoneDesktopRuntime};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread,
};
use zeroize::Zeroizing;

pub fn launch(contents: &Path, exe: &Path, dir: &Path) -> Result<()> {
    if std::env::args_os().nth(1).is_some_and(|a| a == "--service") {
        return serve(contents, runtime(dir)?);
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

struct Notifier {
    stdin: Mutex<Option<ChildStdin>>,
}

impl Notifier {
    fn start(contents: &Path, rt: Arc<SoftphoneDesktopRuntime>) -> Self {
        let helper = contents.join("Helpers/SoftphoneNotify.app/Contents/MacOS/SoftphoneNotify");
        if !helper.is_file() {
            return Self {
                stdin: Mutex::new(None),
            };
        }
        let Ok(mut child) = Command::new(helper)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return Self {
                stdin: Mutex::new(None),
            };
        };
        let stdin = child.stdin.take();
        if let Some(stdout) = child.stdout.take() {
            let _ = thread::Builder::new()
                .name("softphone-notify".into())
                .spawn(move || {
                    let seq = AtomicU64::new(1);
                    let mut reader = BufReader::new(stdout);
                    let mut line = String::new();
                    while reader.read_line(&mut line).ok().is_some_and(|n| n > 0) {
                        if let Ok(v) = serde_json::from_str::<Value>(&line) {
                            let action = v["action"].as_str();
                            let call_id = v["call_id"].as_str();
                            if let (Some(action), Some(call_id)) = (action, call_id) {
                                let n = seq.fetch_add(1, Ordering::Relaxed);
                                let cmd = match action {
                                    "answer" => Some(json!({
                                        "type": "answer",
                                        "request_id": format!("notif-answer-{n}"),
                                        "call_id": call_id,
                                    })),
                                    "decline" => Some(json!({
                                        "type": "decline",
                                        "request_id": format!("notif-decline-{n}"),
                                        "call_id": call_id,
                                    })),
                                    _ => None,
                                };
                                if let Some(cmd) = cmd {
                                    let _ = rt.dispatch_ui_json(&cmd.to_string());
                                }
                            }
                        }
                        line.clear();
                    }
                    let _ = child.wait();
                });
        }
        Self {
            stdin: Mutex::new(stdin),
        }
    }

    fn send(&self, payload: Value) -> bool {
        let Ok(mut guard) = self.stdin.lock() else {
            return false;
        };
        let Some(stdin) = guard.as_mut() else {
            return false;
        };
        let ok = serde_json::to_writer(&mut *stdin, &payload).is_ok()
            && stdin.write_all(b"\n").is_ok()
            && stdin.flush().is_ok();
        if !ok {
            *guard = None;
        }
        ok
    }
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
fn call(
    rt: &SoftphoneDesktopRuntime,
    notifier: &Notifier,
    method: &str,
    arg: &Value,
) -> Result<Value> {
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
        "requestNotifications" => Ok(json!(notifier.send(json!({"cmd": "request"})))),
        "notifyIncoming" => {
            let id = arg["id"].as_str().ok_or(())?;
            let title = arg["title"].as_str().ok_or(())?;
            let subtitle = arg["subtitle"].as_str().unwrap_or("");
            let body = arg["body"].as_str().unwrap_or("");
            Ok(json!(notifier.send(json!({
                "cmd": "show",
                "id": id,
                "title": title,
                "subtitle": subtitle,
                "body": body,
            }))))
        }
        "closeIncomingNotification" => {
            let id = text()?;
            let _ = notifier.send(json!({"cmd": "close", "id": id}));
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
fn serve(contents: &Path, rt: SoftphoneDesktopRuntime) -> Result<()> {
    let rt = Arc::new(rt);
    let notifier = Notifier::start(contents, Arc::clone(&rt));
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
        let result = call(&rt, &notifier, method, &request["args"]);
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
