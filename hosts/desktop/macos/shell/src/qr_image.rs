//! Decode QR payloads from a user-selected image locally. Never log or persist
//! image contents; QR payloads are zeroized after staging.

use std::{
    path::Path,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

pub fn decode_qr_image(path: &Path) -> Result<Vec<Zeroizing<String>>, ()> {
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
