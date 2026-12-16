//! Native vault adapters. The desktop host serializes replacements. A runner
//! must perform a single entry update atomically and distinguish not-found
//! from access denied. No platform diagnostics cross the vault boundary.
use host_desktop::{Backend, Credential, HostError, Result, SystemVault};
use std::{
    fmt,
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;
use HostError::Storage;

trait Entries {
    const BACKEND: Backend;
    fn read(&self, key: &str) -> Result<Option<Credential>>;
    fn write(&mut self, key: &str, value: &Credential) -> Result<()>;
    fn delete(&mut self, key: &str) -> Result<()>;
}
fn checked<E: Entries>(backend: Backend, key: &str) -> Result<()> {
    if backend != E::BACKEND
        || key.is_empty()
        || key.starts_with('-')
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-:".contains(&b))
    {
        return Err(Storage);
    }
    Ok(())
}
fn replace<E: Entries>(
    entries: &mut E,
    backend: Backend,
    old: Option<&str>,
    key: &str,
    value: Credential,
) -> Result<()> {
    checked::<E>(backend, key)?;
    let Some(previous) = old.filter(|p| *p != key) else {
        return entries.write(key, &value);
    };
    checked::<E>(backend, previous)?;
    let backup = entries.read(key)?;
    entries.write(key, &value)?;
    if entries.delete(previous).is_err() {
        match backup {
            Some(original) => entries.write(key, &original)?,
            None => entries.delete(key)?,
        }
        return Err(Storage);
    }
    Ok(())
}

type Reply = Option<Zeroizing<Vec<u8>>>;
trait SecurityRunner {
    fn run(&self, input: &[u8]) -> Result<Reply>;
}
struct SecurityTool;
const SECURITY_ARGS: [&str; 1] = ["-i"];
impl SecurityRunner for SecurityTool {
    fn run(&self, input: &[u8]) -> Result<Reply> {
        if !cfg!(target_os = "macos") {
            return Err(Storage);
        }
        // A single command, then EOF. Never pass a keychain path, account
        // name or credential through argv, environment variables or a shell.
        let mut child = Command::new("/usr/bin/security")
            .args(SECURITY_ARGS)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Storage)?;
        let output = (|| {
            child
                .stdin
                .take()
                .ok_or(Storage)?
                .write_all(input)
                .map_err(|_| Storage)?;
            let mut out = Zeroizing::new(Vec::with_capacity(4096));
            child
                .stdout
                .take()
                .ok_or(Storage)?
                .take(4096)
                .read_to_end(&mut out)
                .map_err(|_| Storage)?;
            if out.len() >= 4096 {
                return Err(Storage);
            }
            Ok(out)
        })();
        if output.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|_| Storage)?;
        let output = output?;
        match status.code() {
            Some(0) => Ok(Some(output)),
            Some(44) => Ok(None), // errSecItemNotFound (-25300) as a process exit code
            _ => Err(Storage),
        }
    }
}

pub struct MacOsKeychainVault {
    path: PathBuf,
    runner: Box<dyn SecurityRunner + Send>,
}
impl fmt::Debug for MacOsKeychainVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MacOsKeychainVault([REDACTED])")
    }
}
impl MacOsKeychainVault {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let name = path.to_str().ok_or(Storage)?;
        if !path.is_absolute()
            || name
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '\\'))
        {
            return Err(Storage);
        }
        Ok(Self {
            path,
            runner: Box::new(SecurityTool),
        })
    }
    pub fn login() -> Result<Self> {
        let home = std::env::var_os("HOME").ok_or(Storage)?;
        Self::new(PathBuf::from(home).join("Library/Keychains/login.keychain-db"))
    }
    fn command(&self, verb: &str, key: &str, value: Option<&Credential>) -> Result<Reply> {
        let path = self.path.to_str().ok_or(Storage)?;
        // Apple's interactive parser uses a 4096-byte line buffer. Reject
        // oversize commands before sending even the first byte.
        let mut line = Zeroizing::new(Vec::with_capacity(4096));
        write!(&mut *line, "{verb} -s 3cx-softphone -a {key}").map_err(|_| Storage)?;
        if let Some(record) = value {
            let bytes = record.bytes();
            if bytes.is_empty()
                || bytes.len() > 2048
                || line.len() + 4 + bytes.len() * 2 + path.len() + 4 >= 4096
            {
                return Err(Storage);
            }
            line.extend_from_slice(b" -w ");
            for b in bytes {
                write!(&mut *line, "{b:02x}").map_err(|_| Storage)?;
            }
        }
        writeln!(&mut *line, " \"{path}\"").map_err(|_| Storage)?;
        if line.len() >= 4096 {
            return Err(Storage);
        }
        self.runner.run(&line).map_err(|_| Storage)
    }
}
impl Entries for MacOsKeychainVault {
    const BACKEND: Backend = Backend::Keychain;
    fn read(&self, key: &str) -> Result<Option<Credential>> {
        let Some(raw) = self.command("find-generic-password -w", key, None)? else {
            return Ok(None);
        };
        let hex = raw.strip_suffix(b"\n").unwrap_or(&raw);
        if hex.is_empty() || !hex.len().is_multiple_of(2) || !hex.iter().all(u8::is_ascii_hexdigit)
        {
            return Err(Storage);
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(hex.len() / 2));
        for pair in hex.chunks_exact(2) {
            let text = std::str::from_utf8(pair).map_err(|_| Storage)?;
            bytes.push(u8::from_str_radix(text, 16).map_err(|_| Storage)?);
        }
        Ok(Some(Credential::from_bytes(bytes)))
    }
    fn write(&mut self, key: &str, value: &Credential) -> Result<()> {
        self.command("add-generic-password -U", key, Some(value))?
            .ok_or(Storage)?;
        Ok(())
    }
    fn delete(&mut self, key: &str) -> Result<()> {
        self.command("delete-generic-password", key, None)?;
        Ok(())
    }
}
impl SystemVault for MacOsKeychainVault {
    fn replace(
        &mut self,
        b: Backend,
        old: Option<&str>,
        key: &str,
        value: Credential,
    ) -> Result<()> {
        replace(self, b, old, key, value)
    }
    fn load(&self, b: Backend, key: &str) -> Result<Option<Credential>> {
        checked::<Self>(b, key)?;
        self.read(key)
    }
    fn purge(&mut self, b: Backend, key: &str) -> Result<()> {
        checked::<Self>(b, key)?;
        self.delete(key)
    }
}

pub const CRED_TYPE_GENERIC: u32 = 1;
pub const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
pub const CRED_MAX_CREDENTIAL_BLOB_SIZE: usize = 5 * 512;
const MAX_TARGET: usize = 32767;

/// Implement with the signed shell's CredReadW / CredWriteW / CredDeleteW.
/// Target is UTF-16 with one terminal NUL. The blob is binary, never a
/// command-line string. Use flags 0. Only ERROR_NOT_FOUND maps to Ok(None)
/// for reads or Ok(()) for deletes. All other failures must return Err.
pub trait CredManRunner {
    fn read(&self, target: &[u16], kind: u32) -> Result<Option<Credential>>;
    fn write(&mut self, target: &[u16], kind: u32, persist: u32, blob: &[u8]) -> Result<()>;
    fn delete(&mut self, target: &[u16], kind: u32) -> Result<()>;
}

#[derive(Clone)]
pub struct WindowsCredManVault<R> {
    runner: R,
}
impl<R> fmt::Debug for WindowsCredManVault<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WindowsCredManVault([REDACTED])")
    }
}
impl<R> WindowsCredManVault<R> {
    pub fn new(runner: R) -> Self {
        Self { runner }
    }
    fn target(key: &str) -> Result<Vec<u16>> {
        const PREFIX: &str = "3cx-softphone:";
        if key.len() + PREFIX.len() > MAX_TARGET {
            return Err(Storage);
        }
        Ok(PREFIX
            .encode_utf16()
            .chain(key.encode_utf16())
            .chain([0])
            .collect())
    }
    fn check_blob(bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() || bytes.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE {
            return Err(Storage);
        }
        Ok(())
    }
}
impl<R: CredManRunner> Entries for WindowsCredManVault<R> {
    const BACKEND: Backend = Backend::CredentialManager;
    fn read(&self, key: &str) -> Result<Option<Credential>> {
        let result = self
            .runner
            .read(&Self::target(key)?, CRED_TYPE_GENERIC)
            .map_err(|_| Storage)?;
        if let Some(ref v) = result {
            Self::check_blob(v.bytes())?
        }
        Ok(result)
    }
    fn write(&mut self, key: &str, value: &Credential) -> Result<()> {
        Self::check_blob(value.bytes())?;
        self.runner
            .write(
                &Self::target(key)?,
                CRED_TYPE_GENERIC,
                CRED_PERSIST_LOCAL_MACHINE,
                value.bytes(),
            )
            .map_err(|_| Storage)
    }
    fn delete(&mut self, key: &str) -> Result<()> {
        self.runner
            .delete(&Self::target(key)?, CRED_TYPE_GENERIC)
            .map_err(|_| Storage)
    }
}
impl<R: CredManRunner> SystemVault for WindowsCredManVault<R> {
    fn replace(
        &mut self,
        b: Backend,
        old: Option<&str>,
        key: &str,
        value: Credential,
    ) -> Result<()> {
        if let Some(previous) = old {
            if previous != key && previous.eq_ignore_ascii_case(key) {
                return Err(Storage);
            }
        }
        replace(self, b, old, key, value)
    }
    fn load(&self, b: Backend, key: &str) -> Result<Option<Credential>> {
        checked::<Self>(b, key)?;
        self.read(key)
    }
    fn purge(&mut self, b: Backend, key: &str) -> Result<()> {
        checked::<Self>(b, key)?;
        self.delete(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    fn credential(bytes: &[u8]) -> Credential {
        Credential::from_bytes(Zeroizing::new(bytes.to_vec()))
    }
    #[derive(Default)]
    struct Mock {
        entries: HashMap<String, Zeroizing<Vec<u8>>>,
        writes: Vec<&'static str>,
        fail_write: bool,
        fail_delete: bool,
    }
    #[derive(Clone, Default)]
    struct Runner(Arc<Mutex<Mock>>);
    impl Runner {
        fn write_value(&self, key: &str, value: &[u8]) -> Result<()> {
            let mut store = self.0.lock().unwrap();
            store.writes.push("write");
            if std::mem::take(&mut store.fail_write) {
                return Err(HostError::Rejected);
            }
            store
                .entries
                .insert(key.to_owned(), Zeroizing::new(value.to_vec()));
            Ok(())
        }
        fn delete_value(&self, key: &str) -> Result<()> {
            let mut store = self.0.lock().unwrap();
            store.writes.push("delete");
            if std::mem::take(&mut store.fail_delete) {
                return Err(HostError::Rejected);
            }
            store.entries.remove(key);
            Ok(())
        }
        fn take_ops(&self) -> Vec<&'static str> {
            std::mem::take(&mut self.0.lock().unwrap().writes)
        }
    }
    fn target_key(target: &[u16], kind: u32) -> String {
        assert_eq!(kind, 1);
        assert_eq!(target.last(), Some(&0));
        let target = String::from_utf16(&target[..target.len() - 1]).unwrap();
        assert!(!target.contains('\0'));
        target.strip_prefix("3cx-softphone:").unwrap().into()
    }
    impl CredManRunner for Runner {
        fn read(&self, target: &[u16], kind: u32) -> Result<Option<Credential>> {
            let key = target_key(target, kind);
            Ok(self
                .0
                .lock()
                .unwrap()
                .entries
                .get(&key)
                .map(|v| credential(v)))
        }
        fn write(&mut self, target: &[u16], kind: u32, persist: u32, blob: &[u8]) -> Result<()> {
            assert_eq!(persist, 2);
            self.write_value(&target_key(target, kind), blob)
        }
        fn delete(&mut self, target: &[u16], kind: u32) -> Result<()> {
            self.delete_value(&target_key(target, kind))
        }
    }

    impl SecurityRunner for Runner {
        fn run(&self, input: &[u8]) -> Result<Reply> {
            let line = std::str::from_utf8(input).unwrap();
            assert!(line.ends_with("\"/private/test vault.keychain-db\"\n"));
            assert_eq!(line.lines().count(), 1);
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            let at = |flag: &str| fields[fields.iter().position(|f| *f == flag).unwrap() + 1];
            assert_eq!(at("-s"), "3cx-softphone");
            let key = at("-a");
            match fields[0] {
                "add-generic-password" => {
                    assert!(fields.contains(&"-U"));
                    let hex = at("-w").as_bytes();
                    assert!(hex.iter().all(u8::is_ascii_hexdigit));
                    self.write_value(key, hex)?;
                }
                "find-generic-password" => {
                    assert!(fields.contains(&"-w"));
                    return Ok(self.0.lock().unwrap().entries.get(key).map(|v| {
                        let mut out = v.clone();
                        out.push(b'\n');
                        out
                    }));
                }
                "delete-generic-password" => self.delete_value(key)?,
                _ => panic!("unexpected command"),
            }
            Ok(Some(Zeroizing::new(Vec::new())))
        }
    }
    fn exercise(mut vault: impl SystemVault + fmt::Debug, backend: Backend, runner: Runner) {
        let other = if backend == Backend::Keychain {
            Backend::CredentialManager
        } else {
            Backend::Keychain
        };
        let secret = b"fixture\0\xff\n";
        let a = "private-old";
        let b = "private-new";
        assert!(vault.load(other, a).is_err());
        assert!(vault.load(backend, "a\nquit").is_err());
        vault.replace(backend, None, a, credential(secret)).unwrap();
        assert!(vault.load(backend, a).unwrap().unwrap().bytes() == secret);
        assert_eq!(runner.take_ops(), ["write"]);
        runner.0.lock().unwrap().fail_write = true;
        let err = vault
            .replace(backend, Some(a), b, credential(b"other"))
            .unwrap_err();
        assert_eq!(err, Storage);
        assert_eq!(runner.take_ops(), ["write"]);
        assert!(vault.load(backend, a).unwrap().unwrap().bytes() == secret);
        assert!(vault.load(backend, b).unwrap().is_none());
        let report = format!("{vault:?} {err} {err:?}");
        assert!(
            !report.contains("private")
                && !report.contains("fixture")
                && !report.contains("666978")
        );
        runner.0.lock().unwrap().fail_delete = true;
        assert_eq!(
            vault.replace(backend, Some(a), b, credential(b"next")),
            Err(Storage)
        );
        assert_eq!(runner.take_ops(), ["write", "delete", "delete"]);
        assert!(vault.load(backend, b).unwrap().is_none());
        vault
            .replace(backend, None, b, credential(b"backup"))
            .unwrap();
        runner.take_ops();
        runner.0.lock().unwrap().fail_delete = true;
        assert_eq!(
            vault.replace(backend, Some(a), b, credential(b"next")),
            Err(Storage)
        );
        assert_eq!(runner.take_ops(), ["write", "delete", "write"]);
        assert!(vault.load(backend, b).unwrap().unwrap().bytes() == b"backup");
        assert!(vault.load(backend, a).unwrap().unwrap().bytes() == secret);
        vault
            .replace(backend, Some(a), b, credential(b"next"))
            .unwrap();
        assert_eq!(runner.take_ops(), ["write", "delete"]);
        assert!(vault.load(backend, a).unwrap().is_none());
        vault
            .replace(backend, Some(b), b, credential(secret))
            .unwrap();
        assert_eq!(runner.take_ops(), ["write"]);
        assert!(vault.load(backend, b).unwrap().unwrap().bytes() == secret);
        vault.purge(backend, b).unwrap();
        vault.purge(backend, b).unwrap();
        assert!(vault.load(backend, b).unwrap().is_none());
    }
    #[test]
    fn mac_keychain_uses_stdin_only() {
        let runner = Runner::default();
        let mut vault = MacOsKeychainVault {
            path: "/private/test vault.keychain-db".into(),
            runner: Box::new(runner.clone()),
        };
        assert_eq!(SECURITY_ARGS, ["-i"]);
        assert_eq!(
            vault.replace(Backend::Keychain, None, "test", credential(&[1; 2048])),
            Err(Storage)
        );
        assert!(MacOsKeychainVault::new("/private/a\nquit").is_err());
        assert!(MacOsKeychainVault::new("/private/a\"").is_err());
        exercise(vault, Backend::Keychain, runner);
    }
    #[test]
    fn windows_credential_transactions() {
        let runner = Runner::default();
        exercise(
            WindowsCredManVault::new(runner.clone()),
            Backend::CredentialManager,
            runner,
        );
    }
    #[test]
    fn windows_limits_are_checked_before_writes() {
        let runner = Runner::default();
        let mut vault = WindowsCredManVault::new(runner.clone());
        let b = Backend::CredentialManager;
        vault
            .replace(b, None, "test", credential(&[0; 2560]))
            .unwrap();
        assert_eq!(runner.take_ops(), ["write"]);
        assert_eq!(
            vault.replace(b, Some("test"), "other", credential(&[0; 2561])),
            Err(Storage)
        );
        assert_eq!(
            vault.replace(b, None, &"a".repeat(32767), credential(b"x")),
            Err(Storage)
        );
        assert_eq!(
            vault.replace(b, Some("test"), "TEST", credential(b"x")),
            Err(Storage)
        );
        assert!(runner.take_ops().is_empty());
        assert_eq!(vault.load(b, "test").unwrap().unwrap().bytes().len(), 2560);
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "explicit opt-in only: creates an isolated temporary macOS keychain"]
fn isolated_macos_keychain() {
    struct Isolated(PathBuf);
    impl Drop for Isolated {
        fn drop(&mut self) {
            let command = format!("delete-keychain \"{}\"\n", self.0.display());
            let _ = SecurityTool.run(command.as_bytes());
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!(
        "3cx-fixture-{:016x}.keychain-db",
        getrandom::u64().unwrap()
    ));
    let mut vault = MacOsKeychainVault::new(&path).unwrap();
    let mut command = Zeroizing::new(Vec::with_capacity(4096));
    let mut pass = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *pass).unwrap();
    command.extend_from_slice(b"create-keychain -p ");
    for byte in pass.iter() {
        write!(&mut *command, "{byte:02x}").unwrap();
    }
    writeln!(&mut *command, " \"{}\"", path.display()).unwrap();
    assert!(command.len() < 4096);
    assert!(SecurityTool.run(&command).unwrap().is_some());
    let _guard = Isolated(path);
    let b = Backend::Keychain;
    let item = |v| Credential::from_bytes(Zeroizing::new(vec![v, 0, 255]));
    vault.replace(b, None, "test-a", item(1)).unwrap();
    vault.replace(b, Some("test-a"), "test-a", item(2)).unwrap();
    assert!(vault.load(b, "test-a").unwrap().unwrap().bytes() == [2, 0, 255]);
    vault.replace(b, Some("test-a"), "test-b", item(3)).unwrap();
    assert!(vault.load(b, "test-a").unwrap().is_none());
    assert!(vault.load(b, "test-b").unwrap().unwrap().bytes() == [3, 0, 255]);
    vault.purge(b, "test-b").unwrap();
    vault.purge(b, "test-b").unwrap();
}
