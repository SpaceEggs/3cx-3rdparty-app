#![forbid(unsafe_code)]
//! Local account persistence for one serialized desktop control queue.
pub mod crypto;
pub mod history;
mod lifecycle;
mod persistent;
pub use persistent::PersistentDesktop;
pub mod os_vault;
use core_model::AccountId;
pub use crypto::DataKey;
pub use history::{EncryptedHistoryStore, KeyRing, MemoryKeyRing, SystemVaultKeyRing};
pub use lifecycle::DesktopStorage;
pub use os_vault::{MacOsKeychainVault, WindowsCredManVault};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidAccount,
    InvalidSnapshot,
    Corrupt,
    Storage,
    MissingKey,
    RandomUnavailable,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "secure store: {self:?}")
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn account_name(id: &AccountId) -> Result<&str> {
    let s = &id.0;
    if s.len() == 32 && s.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')) {
        Ok(s)
    } else {
        Err(Error::InvalidAccount)
    }
}

/// Replace a user-selected file with private permissions. Never follow an
/// existing symlink or publish a partially written document.
pub fn write_private_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::{
        fs,
        io::{ErrorKind, Write},
    };
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_file() => return Err(Error::Storage),
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(Error::Storage),
        _ => {}
    }
    let tmp = path.with_file_name(format!(
        ".softphone-{:016x}.tmp",
        getrandom::u64().map_err(|_| Error::RandomUnavailable)?
    ));
    history::atomic_replace(path, &tmp, |f| {
        f.write_all(bytes)?;
        Ok(())
    })
}
