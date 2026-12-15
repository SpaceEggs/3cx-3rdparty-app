//! Active account metadata lives in a separate vault item, never in the app
//! directory. The credential writer is the sole commit point for switches.
use crate::{account_name, DesktopStorage, EncryptedHistoryStore, SystemVaultKeyRing};
use core_history::{AccountSnapshot, HistoryStore};
use core_model::{AccountId, AccountState};
use host_desktop::{
    credman_windows, keychain_macos, Backend, Credential, HostError, NativeVault, Result,
    SecureCredentialStore, SystemVault,
};
use std::path::Path;
use zeroize::Zeroizing;
use HostError::Storage;

pub struct PersistentDesktop<V> {
    data: DesktopStorage<NativeVault<V>, SystemVaultKeyRing<V>>,
    system: V,
    backend: Backend,
    index: String,
}
impl<V: SystemVault + Clone> PersistentDesktop<V> {
    pub fn new(dir: &Path, namespace: &str, system: V, backend: Backend) -> Result<Self> {
        if namespace.len() != 64 || !namespace.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Storage);
        }
        let credentials = match backend {
            Backend::Keychain => keychain_macos(system.clone()),
            Backend::CredentialManager => credman_windows(system.clone()),
        };
        let keys = SystemVaultKeyRing::new(system.clone(), backend);
        let history = EncryptedHistoryStore::new(dir, keys).map_err(|_| Storage)?;
        Ok(Self {
            data: DesktopStorage::new(credentials, history),
            system,
            backend,
            index: format!("softphone/active/v1/{namespace}"),
        })
    }
    pub fn hydrate(&self) -> Result<Option<(AccountState, Option<String>, HistoryStore)>> {
        let Some(record) = self.system.load(self.backend, &self.index)? else {
            return Ok(None);
        };
        let (state, guid): (AccountState, Option<String>) =
            serde_json::from_slice(record.bytes()).map_err(|_| Storage)?;
        account_name(&state.account_id).map_err(|_| Storage)?;
        let mut history = HistoryStore::default();
        self.data
            .restore(&state.account_id, &mut history)
            .map_err(|_| Storage)?;
        Ok(Some((state, guid, history)))
    }
    pub fn checkpoint(&self, id: &AccountId, snapshot: &AccountSnapshot) -> Result<()> {
        self.data.save_snapshot(id, snapshot).map_err(|_| Storage)
    }
    fn set_index(&mut self, record: Option<Credential>) -> Result<()> {
        match record {
            Some(value) => self.system.replace(self.backend, None, &self.index, value),
            None => self.system.purge(self.backend, &self.index),
        }
    }
    fn transaction(
        &mut self,
        record: Option<Credential>,
        change: impl FnOnce(&mut DesktopStorage<NativeVault<V>, SystemVaultKeyRing<V>>) -> Result<()>,
    ) -> Result<()> {
        let old = self.system.load(self.backend, &self.index)?;
        self.set_index(record)?;
        if let Err(e) = change(&mut self.data) {
            self.set_index(old)?;
            return Err(e);
        }
        Ok(())
    }
}
impl<V: SystemVault + Clone> SecureCredentialStore for PersistentDesktop<V> {
    fn replace_account(
        &mut self,
        previous: Option<&AccountId>,
        state: &AccountState,
        guid: Option<&str>,
        value: Credential,
    ) -> Result<()> {
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *bytes, &(state, guid)).map_err(|_| Storage)?;
        self.transaction(Some(Credential::from_bytes(bytes)), |data| {
            data.replace(previous, &state.account_id, value)
        })
    }
    fn replace(&mut self, _: Option<&AccountId>, _: &AccountId, _: Credential) -> Result<()> {
        Err(Storage)
    }
    fn update_credential(&mut self, id: &AccountId, value: Credential) -> Result<()> {
        self.data.replace(None, id, value)
    }
    fn load(&self, id: &AccountId) -> Result<Option<Credential>> {
        self.data.load(id)
    }
    fn purge(&mut self, id: &AccountId) -> Result<()> {
        self.transaction(None, |data| data.purge(id))
    }
}
