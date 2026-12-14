#![forbid(unsafe_code)]
//! Local account persistence for one serialized desktop control queue.
pub mod crypto;
pub mod history;
mod lifecycle;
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
