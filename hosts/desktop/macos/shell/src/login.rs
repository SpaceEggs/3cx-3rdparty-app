//! Keep native credential entry outside the UI bridge. Poll the helper so a
//! password or 2FA prompt never blocks incoming calls or application quit.
use super::SoftphoneDesktopRuntime;
use serde_json::{json, Value};
use std::{
    io::Read,
    process::{Child, Command, Stdio},
};
use zeroize::Zeroizing;

#[derive(Default)]
pub struct Login(Option<Child>);

impl Drop for Login {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Login {
    pub fn handle(&mut self, rt: &SoftphoneDesktopRuntime, action: &str) -> Result<Value, String> {
        let failed = || "login.unavailable".to_owned();
        match action {
            "start" if self.0.is_none() => {
                let path = std::env::current_exe()
                    .map_err(|_| failed())?
                    .with_file_name("SoftphoneLogin");
                self.0 = Some(
                    Command::new(path)
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                        .map_err(|_| failed())?,
                );
                Ok(Value::Null)
            }
            "cancel" => {
                *self = Self::default();
                Ok(Value::Null)
            }
            "poll" => {
                let child = self.0.as_mut().ok_or_else(failed)?;
                let Some(status) = child.try_wait().map_err(|_| failed())? else {
                    return Ok(json!({"pending": true}));
                };
                let mut child = self.0.take().ok_or_else(failed)?;
                if !status.success() {
                    return Err(failed());
                }
                let mut payload = Zeroizing::new(String::new());
                child
                    .stdout
                    .take()
                    .ok_or_else(failed)?
                    .take(4097)
                    .read_to_string(&mut payload)
                    .map_err(|_| failed())?;
                if payload.is_empty() {
                    return Ok(Value::Null);
                }
                if payload.len() > 4096 {
                    return Err(failed());
                }
                rt.import_provisioning_url_detailed(&payload)
                    .map(Value::String)
                    .map_err(|e| e.code())
            }
            _ => Err(failed()),
        }
    }
}
