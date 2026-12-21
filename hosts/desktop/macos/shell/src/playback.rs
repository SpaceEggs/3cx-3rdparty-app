use super::{Result, SoftphoneDesktopRuntime};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    sync::Arc,
    thread,
};

enum Source {
    Download {
        rx: Receiver<Vec<u8>>,
        _owner: Arc<()>,
    },
    Player(Player),
}

struct Player {
    child: Child,
    commands: mpsc::Sender<u8>,
    updates: Receiver<Value>,
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Player {
    fn start(bytes: Vec<u8>) -> Result<Self> {
        let path = std::env::current_exe()
            .map_err(|_| ())?
            .with_file_name("SoftphoneMedia");
        let mut child = Command::new(path)
            .arg(bytes.len().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ())?;
        let stdin = child.stdin.take().ok_or(())?;
        let stdout = child.stdout.take().ok_or(())?;
        let (commands, rx) = mpsc::channel();
        let (tx, updates) = mpsc::channel();
        let player = Self {
            child,
            commands,
            updates,
        };
        // Do not block the call-control IPC loop on a large pipe write.
        thread::Builder::new()
            .spawn(move || {
                let _ = Self::feed(stdin, bytes, rx);
            })
            .map_err(|_| ())?;
        thread::Builder::new()
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(|line| line.ok()) {
                    let Ok(info) = serde_json::from_str(&line) else {
                        break;
                    };
                    if tx.send(info).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| ())?;
        Ok(player)
    }

    fn feed(mut stdin: ChildStdin, bytes: Vec<u8>, rx: Receiver<u8>) -> std::io::Result<()> {
        stdin.write_all(&bytes)?;
        drop(bytes);
        for command in rx {
            stdin.write_all(&[command])?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Playback {
    session: u64,
    source: Option<Source>,
    latest: Value,
}

impl Playback {
    pub fn handle(&mut self, rt: &SoftphoneDesktopRuntime, arg: &Value) -> Result<Value> {
        let session = arg["session"].as_u64().ok_or(())?;
        let action = arg["action"].as_str().ok_or(())?;
        if action == "start" {
            self.source = None;
            let owner = Arc::new(());
            let rx = rt
                .request_media(
                    arg["account"].as_str().ok_or(())?,
                    arg["item"].as_str().ok_or(())?,
                    Arc::downgrade(&owner),
                )
                .map_err(|_| ())?;
            self.session = session;
            self.source = Some(Source::Download { rx, _owner: owner });
            self.latest = json!({"state":"loading"});
        } else if session != self.session {
            return Err(());
        }
        if action == "stop" {
            self.source = None;
            return Ok(Value::Null);
        }
        let result = self.update(action);
        if result.is_err() || self.latest["state"] == "ended" {
            self.source = None;
        }
        result
    }

    fn update(&mut self, action: &str) -> Result<Value> {
        if let Some(Source::Download { rx, .. }) = &self.source {
            match rx.try_recv() {
                Ok(bytes) => self.source = Some(Source::Player(Player::start(bytes)?)),
                Err(TryRecvError::Disconnected) => return Err(()),
                Err(TryRecvError::Empty) => return Ok(self.latest.clone()),
            }
        }
        let Some(Source::Player(player)) = &self.source else {
            return Err(());
        };
        loop {
            match player.updates.try_recv() {
                Ok(info) => self.latest = info,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) if self.latest["state"] == "ended" => break,
                Err(TryRecvError::Disconnected) => return Err(()),
            }
        }
        match action {
            "pause" | "resume" => player
                .commands
                .send(u8::from(action == "resume"))
                .map_err(|_| ())?,
            "start" | "status" => (),
            _ => return Err(()),
        }
        Ok(self.latest.clone())
    }
}
