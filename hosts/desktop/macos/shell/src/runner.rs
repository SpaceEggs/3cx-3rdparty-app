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

fn decode_qr_image(path: &Path) -> Result<Zeroizing<String>> {
    let jxa = r#"
ObjC.import("CoreImage");
ObjC.import("Foundation");
function run(argv) {
  if (!argv || argv.length === 0) return "";
  const url = $.NSURL.fileURLWithPath(argv[0]);
  const img = $.CIImage.imageWithContentsOfURL(url);
  if (!img || img.isNil()) return "";
  const opts = $.NSDictionary.dictionaryWithObjectForKey(
    $.CIDetectorAccuracyHigh,
    $.CIDetectorAccuracy
  );
  const det = $.CIDetector.detectorOfTypeContextOptions($.CIDetectorTypeQRCode, $(), opts);
  if (!det || det.isNil()) return "";
  const features = det.featuresInImage(img);
  if (!features || features.count === 0) return "";
  const msg = features.objectAtIndex(0).messageString;
  return msg && !msg.isNil() ? ObjC.unwrap(msg) : "";
}
"#;
    let out = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", jxa, "--"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ())?;
    if !out.status.success() {
        return Err(());
    }
    let payload = Zeroizing::new(
        std::str::from_utf8(&out.stdout)
            .map_err(|_| ())?
            .trim()
            .to_owned(),
    );
    if payload.is_empty() {
        return Err(());
    }
    Ok(payload)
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
            .trim()
            .to_owned(),
    );
    Ok((!text.is_empty()).then_some(text))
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
        "pickSource" if text()? == "image" => match panel_image()? {
            Some(path) => {
                let qr = decode_qr_image(&path)?;
                Ok(json!(rt.import_provisioning_url(&qr).map_err(|_| ())?))
            }
            None => Ok(Value::Null),
        },
        "pickSource" if text()? == "link" => match prompt_link()? {
            Some(url) => Ok(json!(rt.import_provisioning_url(&url).map_err(|_| ())?)),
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
        let request: Value = serde_json::from_slice(&line).map_err(|_| ())?;
        let id = request["id"].as_u64().ok_or(())?;
        let method = request["method"].as_str().ok_or(())?;
        let result = call(&rt, method, &request["args"]);
        let stopped = method == "quit" && result == Ok(Value::Bool(true));
        let reply = json!({"id":id,"ok":result.is_ok(),"value":result.unwrap_or(Value::Null)});
        // Serialize the entire line with notifications, never block them on stdin.
        let mut output = io::stdout().lock();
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
