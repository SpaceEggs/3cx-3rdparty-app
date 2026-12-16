use crate::{qr::now, ImportError, StagedImport};
use core_model::{AccountCapabilities, AccountId, AccountPreview, AccountState, CapabilityStatus};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewId(String);
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportPreview {
    pub preview_id: PreviewId,
    pub preview: AccountPreview,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveAccountOutcome {
    pub original_file_retained_by_user: bool,
}

fn random_id() -> Result<String, ImportError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| ImportError::RandomUnavailable)?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}

struct Pending {
    id: PreviewId,
    deadline: Instant,
    import: StagedImport,
}
impl Pending {
    fn valid(&self) -> Result<(), ImportError> {
        if Instant::now() >= self.deadline {
            return Err(ImportError::InvalidPreview);
        }
        if let Some(exp) = self.import.expires_at {
            if now()? >= exp {
                return Err(ImportError::ExpiredQr);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct CommitOptions {
    pub confirm_extension_identity: bool,
    /// Explicitly identify the account the user approved replacing.
    pub replace: Option<AccountId>,
    /// Add this extension alongside the active account and make it active.
    pub add_account: bool,
}

/// Run after all validation, before publishing a new account. Implementations
/// must leave the previous entry untouched on failure.
pub enum CredentialChange<'a> {
    Store {
        previous: Option<&'a AccountId>,
        id: &'a AccountId,
        secrets: &'a crate::SecretMaterial,
        settings: &'a crate::Settings,
        state: &'a AccountState,
        ext_guid: Option<&'a str>,
        accounts: &'a [(AccountState, Option<String>)],
        active: &'a AccountId,
    },
    Remove {
        id: &'a AccountId,
        accounts: &'a [(AccountState, Option<String>)],
        active: Option<&'a AccountId>,
    },
    Switch {
        accounts: &'a [(AccountState, Option<String>)],
        active: &'a AccountId,
    },
}
pub type CredentialWriter<'a> = dyn FnMut(CredentialChange<'_>) -> Result<(), ImportError> + 'a;

#[derive(Clone)]
struct AccountEntry {
    state: AccountState,
    ext_guid: Option<String>,
}

/// Multiple stored accounts with at most one active account and one
/// outstanding preview. A new preview invalidates older verification callbacks.
#[derive(Default)]
pub struct AccountStore {
    pending: Option<Pending>,
    entries: Vec<AccountEntry>,
    active: Option<AccountId>,
}
impl AccountStore {
    pub fn new() -> Self {
        Self::default()
    }
    fn valid_account_id(id: &AccountId) -> bool {
        id.0.len() == 32 && id.0.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }
    pub fn active_account(&self) -> Option<&AccountState> {
        let active = self.active.as_ref()?;
        self.entries
            .iter()
            .find(|entry| &entry.state.account_id == active)
            .map(|entry| &entry.state)
    }
    pub fn active_id(&self) -> Option<&AccountId> {
        self.active.as_ref()
    }
    pub fn active_ext_guid(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        self.entries
            .iter()
            .find(|entry| &entry.state.account_id == active)
            .and_then(|entry| entry.ext_guid.clone())
    }
    pub fn list_accounts(&self) -> impl Iterator<Item = &AccountState> {
        self.entries.iter().map(|entry| &entry.state)
    }
    pub fn roster(&self) -> Vec<(AccountState, Option<String>)> {
        self.entries
            .iter()
            .map(|entry| (entry.state.clone(), entry.ext_guid.clone()))
            .collect()
    }
    /// Native-only restore from an authenticated vault. No connection or
    /// registration is implied by a previously verified identity.
    pub fn restore_active(
        &mut self,
        state: AccountState,
        ext_guid: Option<String>,
    ) -> Result<(), ImportError> {
        if !self.entries.is_empty()
            || self.pending.is_some()
            || !Self::valid_account_id(&state.account_id)
        {
            return Err(ImportError::CredentialStorage);
        }
        let id = state.account_id.clone();
        self.entries.push(AccountEntry { state, ext_guid });
        self.active = Some(id);
        Ok(())
    }
    pub fn restore_roster(
        &mut self,
        accounts: Vec<(AccountState, Option<String>)>,
        active: Option<AccountId>,
    ) -> Result<(), ImportError> {
        if !self.entries.is_empty() || self.pending.is_some() {
            return Err(ImportError::CredentialStorage);
        }
        let mut seen = std::collections::HashSet::new();
        let mut entries = Vec::with_capacity(accounts.len());
        for (state, ext_guid) in accounts {
            if !Self::valid_account_id(&state.account_id) || !seen.insert(state.account_id.clone())
            {
                return Err(ImportError::CredentialStorage);
            }
            entries.push(AccountEntry { state, ext_guid });
        }
        match &active {
            Some(id) if seen.contains(id) => {}
            None if entries.is_empty() => {}
            _ => return Err(ImportError::CredentialStorage),
        }
        self.entries = entries;
        self.active = active;
        Ok(())
    }
    pub fn preview_import(&mut self, import: StagedImport) -> Result<ImportPreview, ImportError> {
        let id = PreviewId(random_id()?);
        let preview = import.preview.clone();
        let pending = Pending {
            id: id.clone(),
            deadline: Instant::now() + Duration::from_secs(120),
            import,
        };
        pending.valid()?;
        self.pending = Some(pending);
        Ok(ImportPreview {
            preview_id: id,
            preview,
        })
    }
    /// The host may also call this from its idle timer to drop expired material.
    pub fn purge_expired(&mut self) {
        if self.pending.as_ref().is_some_and(|p| p.valid().is_err()) {
            self.pending = None
        }
    }
    /// Native verification can borrow the staged configuration without
    /// exposing credentials to the IPC caller or cloning secret material.
    pub fn for_verification(&mut self, id: &PreviewId) -> Result<&StagedImport, ImportError> {
        self.purge_expired();
        self.pending
            .as_ref()
            .filter(|p| &p.id == id)
            .map(|p| &p.import)
            .ok_or(ImportError::InvalidPreview)
    }
    fn take(&mut self, id: PreviewId) -> Result<StagedImport, ImportError> {
        if self.pending.as_ref().map(|p| &p.id) != Some(&id) {
            return Err(ImportError::InvalidPreview);
        }
        let pending = self.pending.take().ok_or(ImportError::InvalidPreview)?;
        pending.valid()?;
        Ok(pending.import)
    }
    pub fn cancel_preview(&mut self, id: PreviewId) -> Result<(), ImportError> {
        self.take(id).map(drop)
    }
    /// verified_ok is the trusted engine's dial verification, never an IPC flag.
    pub fn commit_import(
        &mut self,
        id: PreviewId,
        verified_ok: bool,
    ) -> Result<AccountState, ImportError> {
        self.commit_with_options(id, verified_ok, CommitOptions::default())
    }
    pub fn commit_with_options(
        &mut self,
        id: PreviewId,
        verified_ok: bool,
        options: CommitOptions,
    ) -> Result<AccountState, ImportError> {
        self.commit_persisted(id, verified_ok, options, &mut |_| Ok(()))
    }
    pub fn commit_persisted(
        &mut self,
        id: PreviewId,
        verified_ok: bool,
        options: CommitOptions,
        write: &mut CredentialWriter<'_>,
    ) -> Result<AccountState, ImportError> {
        use ImportError::*;
        let mut incoming = self.take(id)?;
        if !verified_ok {
            return Err(VerificationFailed);
        }
        if incoming.ext_guid.is_none() && !options.confirm_extension_identity {
            return Err(ConfirmationRequired);
        }
        let active = self
            .active
            .as_ref()
            .and_then(|id| self.entries.iter().find(|e| &e.state.account_id == id));
        let (account_id, replacing) = if let Some(entry) = active {
            let state = &entry.state;
            let same_host = state.preview.pbx_host == incoming.preview.pbx_host;
            let same = same_host
                && match (&entry.ext_guid, &incoming.ext_guid) {
                    (Some(a), Some(b)) => a == b,
                    _ if state.preview.extension != incoming.preview.extension => false,
                    _ if !options.confirm_extension_identity => return Err(ConfirmationRequired),
                    _ => true,
                };
            if same {
                if incoming.ext_guid.is_none() {
                    incoming.ext_guid.clone_from(&entry.ext_guid)
                }
                (state.account_id.clone(), false)
            } else if options.add_account {
                (AccountId(random_id()?), false)
            } else if options.replace.as_ref() == Some(&state.account_id) {
                (AccountId(random_id()?), true)
            } else {
                return Err(ReplaceRequired);
            }
        } else {
            (AccountId(random_id()?), false)
        };
        let state = AccountState {
            account_id: account_id.clone(),
            preview: incoming.preview.clone(),
            capabilities: AccountCapabilities {
                dial: CapabilityStatus::Verified,
                push: CapabilityStatus::Pending,
                history: CapabilityStatus::Pending,
            },
        };
        let previous = self.active_id().cloned();
        let mut entries = self.entries.clone();
        let same_id = previous.as_ref() == Some(&account_id);
        if replacing || same_id {
            if let Some(prev) = previous.as_ref() {
                entries.retain(|entry| &entry.state.account_id != prev);
            }
        }
        entries.push(AccountEntry {
            state: state.clone(),
            ext_guid: incoming.ext_guid().map(str::to_owned),
        });
        let roster: Vec<_> = entries
            .iter()
            .map(|entry| (entry.state.clone(), entry.ext_guid.clone()))
            .collect();
        let write_previous = if replacing || same_id {
            previous.as_ref()
        } else {
            None
        };
        write(CredentialChange::Store {
            previous: write_previous,
            id: &state.account_id,
            secrets: incoming.secrets(),
            settings: incoming.settings(),
            state: &state,
            ext_guid: incoming.ext_guid(),
            accounts: &roster,
            active: &state.account_id,
        })?;
        self.entries = entries;
        self.active = Some(state.account_id.clone());
        Ok(state)
    }
    pub fn switch_account(&mut self, id: AccountId) -> Result<AccountState, ImportError> {
        self.switch_persisted(id, &mut |_| Ok(()))
    }
    pub fn switch_persisted(
        &mut self,
        id: AccountId,
        write: &mut CredentialWriter<'_>,
    ) -> Result<AccountState, ImportError> {
        let state = self
            .entries
            .iter()
            .find(|entry| entry.state.account_id == id)
            .map(|entry| entry.state.clone())
            .ok_or(ImportError::AccountNotFound)?;
        if self.active.as_ref() == Some(&id) {
            return Ok(state);
        }
        let roster = self.roster();
        write(CredentialChange::Switch {
            accounts: &roster,
            active: &id,
        })?;
        self.active = Some(id);
        Ok(state)
    }
    pub fn remove_account(&mut self, id: AccountId) -> Result<RemoveAccountOutcome, ImportError> {
        self.remove_persisted(id, &mut |_| Ok(()))
    }
    pub fn remove_persisted(
        &mut self,
        id: AccountId,
        write: &mut CredentialWriter<'_>,
    ) -> Result<RemoveAccountOutcome, ImportError> {
        if !self
            .entries
            .iter()
            .any(|entry| entry.state.account_id == id)
        {
            return Err(ImportError::AccountNotFound);
        }
        let entries: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| entry.state.account_id != id)
            .cloned()
            .collect();
        let next_active = if self.active.as_ref() == Some(&id) {
            entries.first().map(|entry| entry.state.account_id.clone())
        } else {
            self.active.clone()
        };
        let roster: Vec<_> = entries
            .iter()
            .map(|entry| (entry.state.clone(), entry.ext_guid.clone()))
            .collect();
        write(CredentialChange::Remove {
            id: &id,
            accounts: &roster,
            active: next_active.as_ref(),
        })?;
        self.entries = entries;
        self.active = next_active;
        self.pending = None;
        Ok(RemoveAccountOutcome {
            original_file_retained_by_user: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_handle_drops_material() {
        let mut store = AccountStore::new();
        let id = store
            .preview_import(crate::parse_3cxconfig(crate::tests::XML).unwrap())
            .unwrap()
            .preview_id;
        store.pending.as_mut().unwrap().deadline = Instant::now();
        assert_eq!(
            store.commit_import(id, true),
            Err(ImportError::InvalidPreview)
        );
        assert!(store.pending.is_none());
    }
}
