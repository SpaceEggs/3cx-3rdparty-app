//! One helper and one private pipe per sign-in, including the 2FA challenge.
//! No HTTP request or pipe read runs on the call-control thread.
use super::{runner::reply, SoftphoneDesktopRuntime};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc},
    time::Duration,
};
use zeroize::{Zeroize, Zeroizing};

type Request = (u64, Zeroizing<Vec<u8>>);
type Response = Result<Value, String>;

#[derive(Default)]
pub struct Login(Option<Session>);

struct Session {
    child: Child,
    next: mpsc::SyncSender<Request>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn unavailable() -> String {
    "login.unavailable".into()
}

impl Login {
    pub fn cancel(&mut self) {
        self.0 = None;
    }

    pub fn submit(
        &mut self,
        rt: Arc<SoftphoneDesktopRuntime>,
        id: u64,
        mut args: Value,
    ) -> Result<(), String> {
        let action = args
            .as_object_mut()
            .and_then(|a| a.remove("action"))
            .ok_or_else(unavailable)?;
        let start = action == "start";
        let fields: &[&str] = match action.as_str() {
            Some("start") => &["server", "username", "password"],
            Some("verify") => &["code"],
            _ => return Err("login.invalid_request".into()),
        };
        if fields
            .iter()
            .any(|k| args[*k].as_str().is_none_or(str::is_empty))
        {
            return Err("login.invalid_request".into());
        }
        let mut line = Zeroizing::new(serde_json::to_vec(&args).map_err(|_| unavailable())?);
        for key in ["password", "code"] {
            if let Some(Value::String(s)) = args.get_mut(key) {
                s.zeroize();
            }
        }
        if line.len() >= 32768 {
            return Err("login.invalid_request".into());
        }
        line.push(b'\n');
        if start {
            self.cancel();
            self.0 = Some(Session::start(rt)?);
        }
        self.0
            .as_ref()
            .ok_or_else(unavailable)?
            .next
            .try_send((id, line))
            .map_err(|_| unavailable())
    }
}

impl Session {
    fn start(rt: Arc<SoftphoneDesktopRuntime>) -> Result<Self, String> {
        let path = std::env::current_exe()
            .map_err(|_| unavailable())?
            .with_file_name("SoftphoneLogin");
        let (next, requests) = mpsc::sync_channel::<Request>(1);
        let mut session = Self {
            child: Command::new(path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| unavailable())?,
            next,
        };
        let mut input = session.child.stdin.take().ok_or_else(unavailable)?;
        let mut output = BufReader::new(session.child.stdout.take().ok_or_else(unavailable)?);
        std::thread::Builder::new()
            .name("softphone-login".into())
            .spawn(move || {
                while let Ok((id, line)) = requests.recv_timeout(Duration::from_secs(180)) {
                    let result = exchange(&mut input, &mut output, line, |url| {
                        rt.import_provisioning_url_detailed(url)
                            .map_err(|e| e.code())
                    });
                    let again = matches!(&result, Ok(v) if v["challenge"] == true);
                    if reply(id, result).is_err() || !again {
                        break;
                    }
                }
            })
            .map_err(|_| unavailable())?;
        Ok(session)
    }
}

fn exchange(
    input: &mut impl Write,
    output: &mut impl BufRead,
    line: Zeroizing<Vec<u8>>,
    stage: impl FnOnce(&str) -> Result<String, String>,
) -> Response {
    input.write_all(&line).map_err(|_| unavailable())?;
    drop(line);
    let mut data = Zeroizing::new(Vec::new());
    output
        .take(8193)
        .read_until(b'\n', &mut data)
        .map_err(|_| unavailable())?;
    if data.len() > 8192 || data.last() != Some(&b'\n') {
        return Err(unavailable());
    }
    let mut response: Value = serde_json::from_slice(&data).map_err(|_| unavailable())?;
    match response["status"].as_str() {
        Some("configured") => {
            let Value::String(url) = response["url"].take() else {
                return Err(unavailable());
            };
            stage(&Zeroizing::new(url)).map(Value::String)
        }
        Some("challenge") => {
            Ok(json!({"challenge": true, "invalid":response["message"].is_string()}))
        }
        Some("error") => Err(response["message"]
            .as_str()
            .unwrap_or("login.unavailable")
            .to_owned()),
        _ => Err(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_and_retry_use_one_stream_and_only_return_the_handle() {
        let mut out = &b"{\"status\":\"challenge\"}\n{\"status\":\"challenge\",\"message\":\"invalid\"}\n{\"status\":\"configured\",\"url\":\"https://example.invalid/p/demo\"}\n"[..];
        let mut sent = vec![];
        for invalid in [false, true] {
            let result =
                exchange(&mut sent, &mut out, Zeroizing::new(vec![10]), |_| panic!()).unwrap();
            assert_eq!(result, json!({"challenge":true,"invalid":invalid}));
        }
        let result = exchange(&mut sent, &mut out, Zeroizing::new(vec![10]), |url| {
            assert_eq!(url, "https://example.invalid/p/demo");
            Ok("handle".into())
        })
        .unwrap();
        assert_eq!(result, "handle");
        assert!(exchange(&mut sent, &mut out, Zeroizing::new(vec![10]), |_| panic!()).is_err());
    }
}
