//! Account metadata lives in a separate vault item, never in the app
//! directory. The credential writer is the sole commit point for switches.
use crate::history::SidebarCache;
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

pub struct HydratedDesktop {
    pub accounts: Vec<(AccountState, Option<String>)>,
    pub active: Option<AccountId>,
    pub history: HistoryStore,
    pub sidebar: SidebarCache,
}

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
    fn index_record(
        accounts: &[(AccountState, Option<String>)],
        active: Option<&AccountId>,
    ) -> Result<Option<Credential>> {
        if accounts.is_empty() {
            return Ok(None);
        }
        let active = active
            .cloned()
            .or_else(|| accounts.first().map(|(state, _)| state.account_id.clone()));
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *bytes, &(accounts.to_vec(), active)).map_err(|_| Storage)?;
        Ok(Some(Credential::from_bytes(bytes)))
    }
    pub fn hydrate_all(&self) -> Result<Option<HydratedDesktop>> {
        let Some(record) = self.system.load(self.backend, &self.index)? else {
            return Ok(None);
        };
        type IndexPayload = (Vec<(AccountState, Option<String>)>, Option<AccountId>);
        let (accounts, active) = if let Ok((accounts, active)) =
            serde_json::from_slice::<IndexPayload>(record.bytes())
        {
            (accounts, active)
        } else {
            let (state, guid): (AccountState, Option<String>) =
                serde_json::from_slice(record.bytes()).map_err(|_| Storage)?;
            let id = state.account_id.clone();
            (vec![(state, guid)], Some(id))
        };
        if accounts.is_empty() {
            return Ok(None);
        }
        for (state, _) in &accounts {
            account_name(&state.account_id).map_err(|_| Storage)?;
        }
        let active = active
            .filter(|id| accounts.iter().any(|(state, _)| &state.account_id == id))
            .or_else(|| accounts.first().map(|(state, _)| state.account_id.clone()));
        let (history, sidebar) = match &active {
            Some(id) => self.load_workspace(id)?.unwrap_or_default(),
            None => Default::default(),
        };
        Ok(Some(HydratedDesktop {
            accounts,
            active,
            history,
            sidebar,
        }))
    }
    pub fn hydrate(&self) -> Result<Option<(AccountState, Option<String>, HistoryStore)>> {
        let Some(hydrated) = self.hydrate_all()? else {
            return Ok(None);
        };
        let Some(active) = hydrated.active else {
            return Ok(None);
        };
        let Some((state, guid)) = hydrated
            .accounts
            .into_iter()
            .find(|(state, _)| state.account_id == active)
        else {
            return Ok(None);
        };
        Ok(Some((state, guid, hydrated.history)))
    }
    pub fn load_history(&self, id: &AccountId) -> Result<Option<HistoryStore>> {
        Ok(self.load_workspace(id)?.map(|(history, _)| history))
    }
    pub fn load_workspace(&self, id: &AccountId) -> Result<Option<(HistoryStore, SidebarCache)>> {
        account_name(id).map_err(|_| Storage)?;
        if self.data.load(id)?.is_none() {
            return Ok(None);
        }
        let store = self.data.history.try_borrow().map_err(|_| Storage)?;
        let Some((snapshot, sidebar)) = store.load_with_sidebar(id).map_err(|_| Storage)? else {
            return Ok(None);
        };
        let mut history = HistoryStore::default();
        history.import_account(id, snapshot).map_err(|_| Storage)?;
        Ok(Some((history, sidebar)))
    }
    pub fn checkpoint_workspace(
        &self,
        id: &AccountId,
        snapshot: &AccountSnapshot,
        sidebar: &SidebarCache,
    ) -> Result<()> {
        self.data
            .history
            .try_borrow_mut()
            .map_err(|_| Storage)?
            .save_with_sidebar(id, snapshot, Some(sidebar))
            .map_err(|_| Storage)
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
        let accounts = vec![(state.clone(), guid.map(str::to_owned))];
        self.replace_account_with_roster(previous, state, guid, value, &accounts, &state.account_id)
    }
    fn replace_account_with_roster(
        &mut self,
        previous: Option<&AccountId>,
        state: &AccountState,
        _guid: Option<&str>,
        value: Credential,
        accounts: &[(AccountState, Option<String>)],
        active: &AccountId,
    ) -> Result<()> {
        let record = Self::index_record(accounts, Some(active))?;
        self.transaction(record, |data| {
            data.replace(previous, &state.account_id, value)
        })
    }
    fn remove_account_with_roster(
        &mut self,
        id: &AccountId,
        accounts: &[(AccountState, Option<String>)],
        active: Option<&AccountId>,
    ) -> Result<()> {
        let record = Self::index_record(accounts, active)?;
        self.transaction(record, |data| data.purge(id))
    }
    fn persist_accounts(
        &mut self,
        accounts: &[(AccountState, Option<String>)],
        active: Option<&AccountId>,
    ) -> Result<()> {
        let record = Self::index_record(accounts, active)?;
        self.transaction(record, |_| Ok(()))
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
        self.remove_account_with_roster(id, &[], None)
    }
}
