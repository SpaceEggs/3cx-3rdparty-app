//! Capture attached displays and decode QR payloads locally. Never log or
//! persist screen contents; QR payloads are zeroized after staging.

use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

static ACCESS_REQUESTED: AtomicBool = AtomicBool::new(false);

fn jxa_bool(call: &str) -> Option<bool> {
    let script = format!(
        r#"ObjC.import("Foundation");
ObjC.bindFunction("{}", ["bool", []]);
$.{}();"#,
        call.strip_suffix("()").unwrap_or(call),
        call.strip_suffix("()").unwrap_or(call)
    );
    let out = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    match std::str::from_utf8(&out.stdout).ok()?.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Check whether this process may capture the screen. When permission has not
/// been granted yet, trigger the system request once per host process and
/// report false so the UI can ask the user to restart after enabling it.
pub fn prepare_screen_access() -> bool {
    match jxa_bool("CGPreflightScreenCaptureAccess()") {
        Some(true) => true,
        Some(false) => {
            if !ACCESS_REQUESTED.swap(true, Ordering::AcqRel) {
                let _ = jxa_bool("CGRequestScreenCaptureAccess()");
            }
            false
        }
        // If preflight cannot be checked, let screencapture try as a fallback.
        None => true,
    }
}

fn decode_qr_image(path: &Path) -> Result<Vec<Zeroizing<String>>, ()> {
    let jxa = r#"
ObjC.import("CoreImage");
ObjC.import("Foundation");
function run(argv) {
  if (!argv || argv.length === 0) return "[]";
  const url = $.NSURL.fileURLWithPath(argv[0]);
  const img = $.CIImage.imageWithContentsOfURL(url);
  if (!img || img.isNil()) return "[]";
  const opts = $.NSDictionary.dictionaryWithObjectForKey(
    $.CIDetectorAccuracyHigh,
    $.CIDetectorAccuracy
  );
  const det = $.CIDetector.detectorOfTypeContextOptions($.CIDetectorTypeQRCode, $(), opts);
  if (!det || det.isNil()) return "[]";
  const features = det.featuresInImage(img);
  if (!features || features.count === 0) return "[]";
  const out = [];
  for (let i = 0; i < features.count; i++) {
    const msg = features.objectAtIndex(i).messageString;
    if (!msg || msg.isNil()) continue;
    const text = ObjC.unwrap(msg);
    if (typeof text === "string" && text.length > 0) out.push(text);
  }
  return JSON.stringify(out);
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
    let payload: Vec<String> = serde_json::from_slice(&out.stdout).map_err(|_| ())?;
    Ok(payload
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(Zeroizing::new)
        .collect())
}

fn temporary_dir() -> Result<PathBuf, ()> {
    let base = std::env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ())?
        .as_nanos();
    for attempt in 0..8 {
        let dir = base.join(format!(
            "softphone-screen-qr-{}-{nanos}-{attempt}",
            std::process::id()
        ));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(()),
        }
    }
    Err(())
}

/// Capture the current displays and return any QR payloads found. Returns an
/// empty list when no QR is visible or screen capture is unavailable.
pub fn scan_screen() -> Result<Vec<Zeroizing<String>>, ()> {
    if !prepare_screen_access() {
        return Ok(Vec::new());
    }
    let dir = temporary_dir()?;
    let result = scan_in(&dir);
    let _ = fs::remove_dir_all(&dir);
    result
}

fn scan_in(dir: &Path) -> Result<Vec<Zeroizing<String>>, ()> {
    let mut found = Vec::new();
    for display in 1..=8 {
        let path = dir.join(format!("display-{display}.png"));
        let status = Command::new("/usr/sbin/screencapture")
            .args(["-x", "-D", &display.to_string()])
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| ())?;
        if !status.success() {
            if display == 1 {
                return Ok(Vec::new());
            }
            break;
        }
        if let Ok(values) = decode_qr_image(&path) {
            found.extend(values);
        }
        let _ = fs::remove_file(&path);
    }
    Ok(found)
}
