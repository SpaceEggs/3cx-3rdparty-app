use crate::{account_name, EncryptedHistoryStore, Error, KeyRing, Result};
use core_history::HistoryStore;
use core_model::AccountId;
use host_desktop::{Credential, HostError, SecureCredentialStore};
use std::cell::RefCell;

/// Install as DesktopHost's SecureCredentialStore. Checkpoints run explicitly
/// on the serialized native queue after a history transaction. Same-account
/// reprovisioning keeps history. Switching or removing an account purges it.
pub struct DesktopStorage<C, K> {
    credentials: C,
    pub(crate) history: RefCell<EncryptedHistoryStore<K>>,
}
impl<C: SecureCredentialStore, K: KeyRing> DesktopStorage<C, K> {
    pub fn new(credentials: C, history: EncryptedHistoryStore<K>) -> Self {
        Self {
            credentials,
            history: RefCell::new(history),
        }
    }
    pub fn checkpoint(&self, id: &AccountId, cache: &HistoryStore) -> Result<()> {
        account_name(id)?;
        self.credentials
            .load(id)
            .map_err(|_| Error::Storage)?
            .ok_or(Error::MissingKey)?;
        let snapshot = cache.export_account(id).ok_or(Error::InvalidSnapshot)?;
        self.save_snapshot(id, &snapshot)
    }
    pub(crate) fn save_snapshot(
        &self,
        id: &AccountId,
        snapshot: &core_history::AccountSnapshot,
    ) -> Result<()> {
        self.history
            .try_borrow_mut()
            .map_err(|_| Error::Storage)?
            .save(id, snapshot)
    }
    pub fn restore(&self, id: &AccountId, cache: &mut HistoryStore) -> Result<bool> {
        account_name(id)?;
        if self
            .credentials
            .load(id)
            .map_err(|_| Error::Storage)?
            .is_none()
        {
            return Ok(false);
        }
        self.history
            .try_borrow()
            .map_err(|_| Error::Storage)?
            .restore(id, cache)
    }
}
impl<C: SecureCredentialStore, K: KeyRing> SecureCredentialStore for DesktopStorage<C, K> {
    fn replace(
        &mut self,
        previous: Option<&AccountId>,
        id: &AccountId,
        value: Credential,
    ) -> host_desktop::Result<()> {
        account_name(id).map_err(|_| HostError::Storage)?;
        let Some(old) = previous.filter(|old| *old != id) else {
            return self.credentials.replace(previous, id, value);
        };
        account_name(old).map_err(|_| HostError::Storage)?;
        let backup = self.credentials.load(old)?.ok_or(HostError::Storage)?;
        let destination = self.credentials.load(id)?;
        self.credentials.replace(Some(old), id, value)?;
        if self.history.get_mut().purge(old).is_err() {
            self.credentials.replace(Some(id), old, backup)?;
            if let Some(prior) = destination {
                self.credentials.replace(None, id, prior)?;
            }
            return Err(HostError::Storage);
        }
        Ok(())
    }
    fn load(&self, id: &AccountId) -> host_desktop::Result<Option<Credential>> {
        self.credentials.load(id)
    }
    fn purge(&mut self, id: &AccountId) -> host_desktop::Result<()> {
        account_name(id).map_err(|_| HostError::Storage)?;
        let backup = self.credentials.load(id)?;
        self.credentials.purge(id)?;
        if self.history.get_mut().purge(id).is_err() {
            if let Some(prior) = backup {
                self.credentials.replace(None, id, prior)?;
            }
            return Err(HostError::Storage);
        }
        Ok(())
    }
}
