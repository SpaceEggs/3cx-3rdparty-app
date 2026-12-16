use crate::{HostError, Result};
use core_account::{CredentialChange, RemoveAccountOutcome, SecretMaterial, SecretString};
use core_model::AccountId;
use std::{collections::HashMap, fmt};
use zeroize::Zeroizing;

/// Version 1 record. Only native credential adapters may access its bytes.
pub struct Credential(Zeroizing<Vec<u8>>);
impl Credential {
    pub fn from_bytes(bytes: Zeroizing<Vec<u8>>) -> Self {
        Self(bytes)
    }
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
    fn encode(s: &SecretMaterial, settings: &core_account::Settings) -> Result<Self> {
        let fields = [
            Some(&s.auth_id),
            Some(&s.auth_pass),
            s.tunnel_pass.as_ref(),
            s.prov_link.as_ref(),
            s.prov_link_external.as_ref(),
            s.refresh_token.as_ref(),
        ]
        .map(|v| v.map(SecretString::expose_secret));
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *bytes, &(fields, settings)).map_err(|_| HostError::Storage)?;
        Ok(Self(bytes))
    }
    fn decode(&self) -> Result<([Option<String>; 6], Option<core_account::Settings>)> {
        // v2: six-field records including RefreshToken + Settings.
        if let Ok((fields, settings)) =
            serde_json::from_slice::<([Option<String>; 6], core_account::Settings)>(self.bytes())
        {
            return Ok((fields, Some(settings)));
        }
        // v1: five-field records + Settings (no RefreshToken yet).
        if let Ok(([a, b, c, d, e], settings)) =
            serde_json::from_slice::<([Option<String>; 5], core_account::Settings)>(self.bytes())
        {
            return Ok(([a, b, c, d, e, None], Some(settings)));
        }
        // Legacy bare five-field records remain usable for SIP, but lack enough
        // routing information to resume an AppTunnel without reprovisioning.
        let [a, b, c, d, e]: [Option<String>; 5] =
            serde_json::from_slice(self.bytes()).map_err(|_| HostError::Storage)?;
        Ok(([a, b, c, d, e, None], None))
    }
    pub fn with_updated_refresh_token(&self, token: SecretString) -> Result<Self> {
        let (mut fields, settings) = self.decode()?;
        let settings = settings.ok_or(HostError::Storage)?;
        fields[5] = Some(token.expose_secret().to_owned());
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *bytes, &(fields, settings)).map_err(|_| HostError::Storage)?;
        Ok(Self(bytes))
    }
    pub fn transport_account(
        &self,
        preview: core_model::AccountPreview,
        guid: Option<String>,
    ) -> Result<Option<core_account::StagedImport>> {
        let (fields, settings) = self.decode()?;
        let [id, pass, tunnel, _, _, refresh] = fields.map(|s| s.map(SecretString::new));
        let Some(settings) = settings else {
            return Ok(None);
        };
        Ok(Some(
            core_account::StagedImport::from_vault(
                preview,
                guid,
                settings,
                id.ok_or(HostError::Storage)?,
                pass.ok_or(HostError::Storage)?,
                tunnel,
            )
            .with_refresh_token(refresh),
        ))
    }
    pub(crate) fn sip(&self) -> Result<core_sip::Credentials> {
        let fields = self.decode()?.0;
        let [id, pass, ..] = fields.map(|s| s.map(SecretString::new));
        Ok(core_sip::Credentials {
            auth_id: id.ok_or(HostError::Storage)?,
            auth_pass: pass.ok_or(HostError::Storage)?,
        })
    }
}
impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential([REDACTED])")
    }
}
/// A replacement is one transaction. On failure retain the previous value.
/// Never include a key, credential or platform error text in an error.
pub trait SecureCredentialStore {
    fn replace_account(
        &mut self,
        previous: Option<&AccountId>,
        state: &core_model::AccountState,
        _guid: Option<&str>,
        value: Credential,
    ) -> Result<()> {
        self.replace(previous, &state.account_id, value)
    }
    /// Persist the non-secret account roster and active selection. Stores
    /// without an index (memory test vaults) may keep the default no-op.
    fn persist_accounts(
        &mut self,
        _accounts: &[(core_model::AccountState, Option<String>)],
        _active: Option<&AccountId>,
    ) -> Result<()> {
        Ok(())
    }
    fn replace_account_with_roster(
        &mut self,
        previous: Option<&AccountId>,
        state: &core_model::AccountState,
        guid: Option<&str>,
        value: Credential,
        accounts: &[(core_model::AccountState, Option<String>)],
        active: &AccountId,
    ) -> Result<()> {
        self.replace_account(previous, state, guid, value)?;
        self.persist_accounts(accounts, Some(active))
    }
    fn remove_account_with_roster(
        &mut self,
        id: &AccountId,
        accounts: &[(core_model::AccountState, Option<String>)],
        active: Option<&AccountId>,
    ) -> Result<()> {
        self.purge(id)?;
        self.persist_accounts(accounts, active)
    }
    fn update_credential(&mut self, id: &AccountId, value: Credential) -> Result<()> {
        self.replace(None, id, value)
    }
    fn replace(
        &mut self,
        previous: Option<&AccountId>,
        id: &AccountId,
        value: Credential,
    ) -> Result<()>;
    fn load(&self, id: &AccountId) -> Result<Option<Credential>>;
    fn purge(&mut self, id: &AccountId) -> Result<()>;
}

pub(crate) fn persist(
    store: &mut dyn SecureCredentialStore,
    change: CredentialChange<'_>,
) -> Result<Option<RemoveAccountOutcome>> {
    match change {
        CredentialChange::Store {
            previous,
            state,
            ext_guid,
            secrets,
            settings,
            accounts,
            active,
            ..
        } => {
            store.replace_account_with_roster(
                previous,
                state,
                ext_guid,
                Credential::encode(secrets, settings)?,
                accounts,
                active,
            )?;
            Ok(None)
        }
        CredentialChange::Remove {
            id,
            accounts,
            active,
        } => {
            store.remove_account_with_roster(id, accounts, active)?;
            Ok(Some(RemoveAccountOutcome {
                original_file_retained_by_user: true,
            }))
        }
        CredentialChange::Switch { accounts, active } => {
            store.persist_accounts(accounts, Some(active))?;
            Ok(None)
        }
    }
}

#[derive(Default)]
pub struct MemoryVault(HashMap<AccountId, Credential>);
impl fmt::Debug for MemoryVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MemoryVault([REDACTED])")
    }
}
impl SecureCredentialStore for MemoryVault {
    fn replace(
        &mut self,
        previous: Option<&AccountId>,
        id: &AccountId,
        value: Credential,
    ) -> Result<()> {
        if let Some(old) = previous {
            self.0.remove(old);
        }
        self.0.insert(id.clone(), value);
        Ok(())
    }
    fn load(&self, id: &AccountId) -> Result<Option<Credential>> {
        Ok(self.0.get(id).map(|v| Credential(v.0.clone())))
    }
    fn purge(&mut self, id: &AccountId) -> Result<()> {
        self.0.remove(id);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Keychain,
    CredentialManager,
}
/// Implement in the signed shell. Scope operations to the current OS user.
pub trait SystemVault {
    fn replace(
        &mut self,
        backend: Backend,
        old: Option<&str>,
        key: &str,
        value: Credential,
    ) -> Result<()>;
    fn load(&self, backend: Backend, key: &str) -> Result<Option<Credential>>;
    fn purge(&mut self, backend: Backend, key: &str) -> Result<()>;
}
pub struct NativeVault<T> {
    backend: Backend,
    system: T,
}
pub fn keychain_macos<T: SystemVault>(system: T) -> NativeVault<T> {
    NativeVault {
        backend: Backend::Keychain,
        system,
    }
}
pub fn credman_windows<T: SystemVault>(system: T) -> NativeVault<T> {
    NativeVault {
        backend: Backend::CredentialManager,
        system,
    }
}
fn key(id: &AccountId) -> Result<String> {
    if id.0.len() != 32
        || !id
            .0
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(HostError::Storage);
    }
    Ok(format!("softphone/v1/{}", id.0))
}
impl<T: SystemVault> SecureCredentialStore for NativeVault<T> {
    fn replace(
        &mut self,
        previous: Option<&AccountId>,
        id: &AccountId,
        value: Credential,
    ) -> Result<()> {
        self.system.replace(
            self.backend,
            previous.map(key).transpose()?.as_deref(),
            &key(id)?,
            value,
        )
    }
    fn load(&self, id: &AccountId) -> Result<Option<Credential>> {
        self.system.load(self.backend, &key(id)?)
    }
    fn purge(&mut self, id: &AccountId) -> Result<()> {
        self.system.purge(self.backend, &key(id)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct System(Backend, HashMap<String, Credential>);
    impl SystemVault for System {
        fn replace(
            &mut self,
            backend: Backend,
            old: Option<&str>,
            key: &str,
            value: Credential,
        ) -> Result<()> {
            assert_eq!(backend, self.0);
            if let Some(old) = old {
                self.1.remove(old);
            }
            self.1.insert(key.into(), value);
            Ok(())
        }
        fn load(&self, backend: Backend, key: &str) -> Result<Option<Credential>> {
            assert_eq!(backend, self.0);
            Ok(self.1.get(key).map(|v| Credential(v.0.clone())))
        }
        fn purge(&mut self, backend: Backend, key: &str) -> Result<()> {
            assert_eq!(backend, self.0);
            self.1.remove(key);
            Ok(())
        }
    }
    #[test]
    fn native_namespaces_and_replacement() {
        for mut vault in [
            keychain_macos(System(Backend::Keychain, HashMap::new())),
            credman_windows(System(Backend::CredentialManager, HashMap::new())),
        ] {
            let a = AccountId("a".repeat(32));
            let b = AccountId("b".repeat(32));
            let c = AccountId("c".repeat(32));
            let record = |v| Credential::from_bytes(Zeroizing::new(vec![v]));
            vault.replace(None, &a, record(1)).unwrap();
            vault.replace(None, &b, record(2)).unwrap();
            vault.replace(Some(&a), &c, record(3)).unwrap();
            assert!(vault.load(&a).unwrap().is_none());
            assert!(vault.load(&AccountId("../b".into())).is_err());
            vault.purge(&c).unwrap();
            assert!(vault.load(&c).unwrap().is_none());
            assert_eq!(vault.load(&b).unwrap().unwrap().bytes(), [2]);
        }
    }
}
