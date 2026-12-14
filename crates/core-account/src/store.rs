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
    },
    Remove(&'a AccountId),
}
pub type CredentialWriter<'a> = dyn FnMut(CredentialChange<'_>) -> Result<(), ImportError> + 'a;

/// Single active account and at most one outstanding preview. A new preview
/// invalidates any older verification callback.
#[derive(Default)]
pub struct AccountStore {
    pending: Option<Pending>,
    active: Option<(AccountState, Option<String>)>,
}
impl AccountStore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn active_account(&self) -> Option<&AccountState> {
        self.active.as_ref().map(|(state, _)| state)
    }
    /// Native-only restore from an authenticated vault. No connection or
    /// registration is implied by a previously verified identity.
    pub fn restore_active(
        &mut self,
        state: AccountState,
        ext_guid: Option<String>,
    ) -> Result<(), ImportError> {
        if self.active.is_some()
            || self.pending.is_some()
            || state.account_id.0.len() != 32
            || !state
                .account_id
                .0
                .bytes()
                .all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
        {
            return Err(ImportError::CredentialStorage);
        }
        self.active = Some((state, ext_guid));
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
        let account_id = if let Some((state, old)) = &self.active {
            let same_host = state.preview.pbx_host == incoming.preview.pbx_host;
            let same = same_host
                && match (old, &incoming.ext_guid) {
                    (Some(a), Some(b)) => a == b,
                    _ if state.preview.extension != incoming.preview.extension => false,
                    _ if !options.confirm_extension_identity => return Err(ConfirmationRequired),
                    _ => true,
                };
            if same {
                if incoming.ext_guid.is_none() {
                    incoming.ext_guid.clone_from(old)
                }
                state.account_id.clone()
            } else if options.replace.as_ref() == Some(&state.account_id) {
                AccountId(random_id()?)
            } else {
                return Err(ReplaceRequired);
            }
        } else {
            AccountId(random_id()?)
        };
        let state = AccountState {
            account_id,
            preview: incoming.preview.clone(),
            capabilities: AccountCapabilities {
                dial: CapabilityStatus::Verified,
                push: CapabilityStatus::Pending,
                history: CapabilityStatus::Pending,
            },
        };
        write(CredentialChange::Store {
            previous: self.active_account().map(|a| &a.account_id),
            id: &state.account_id,
            secrets: incoming.secrets(),
            settings: incoming.settings(),
            state: &state,
            ext_guid: incoming.ext_guid(),
        })?;
        self.active = Some((state.clone(), incoming.ext_guid));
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
        if self.active_account().map(|s| &s.account_id) != Some(&id) {
            return Err(ImportError::AccountNotFound);
        }
        write(CredentialChange::Remove(&id))?;
        self.active = None;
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
