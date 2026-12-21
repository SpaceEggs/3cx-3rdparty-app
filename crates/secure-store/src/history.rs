use crate::{
    account_name,
    crypto::{decrypt, encrypt, DataKey},
    Error, Result,
};
use core_history::{AccountSnapshot, HistoryStore};
use core_model::AccountId;
use host_desktop::{Backend, Credential, SystemVault};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

// An optional, independently authenticated UI cache. Reuse the key already
// fetched for history so startup needs no extra Keychain subprocess.
const SIDEBAR: &[u8] = b"softphone/sidebar/v1/";
pub type SidebarCache = (Option<String>, bool);

pub trait KeyRing {
    fn get_key(&self, account: &AccountId) -> Result<Option<DataKey>>;
    fn get_or_create_key(&mut self, account: &AccountId) -> Result<DataKey>;
    fn purge_key(&mut self, account: &AccountId) -> Result<()>;
}

#[derive(Default)]
pub struct MemoryKeyRing(HashMap<AccountId, DataKey>);
impl KeyRing for MemoryKeyRing {
    fn get_key(&self, id: &AccountId) -> Result<Option<DataKey>> {
        account_name(id)?;
        Ok(self.0.get(id).map(|key| DataKey(key.0.clone())))
    }
    fn get_or_create_key(&mut self, id: &AccountId) -> Result<DataKey> {
        if let Some(key) = self.get_key(id)? {
            return Ok(key);
        }
        let key = DataKey::generate()?;
        self.0.insert(id.clone(), DataKey(key.0.clone()));
        Ok(key)
    }
    fn purge_key(&mut self, id: &AccountId) -> Result<()> {
        account_name(id)?;
        self.0.remove(id);
        Ok(())
    }
}

pub struct SystemVaultKeyRing<V> {
    vault: V,
    backend: Backend,
}
impl<V> SystemVaultKeyRing<V> {
    pub fn new(vault: V, backend: Backend) -> Self {
        Self { vault, backend }
    }
    fn name(id: &AccountId) -> Result<String> {
        Ok(format!("softphone/history-key/v1/{}", account_name(id)?))
    }
}
impl<V: SystemVault> KeyRing for SystemVaultKeyRing<V> {
    fn get_key(&self, id: &AccountId) -> Result<Option<DataKey>> {
        let Some(value) = self
            .vault
            .load(self.backend, &Self::name(id)?)
            .map_err(|_| Error::Storage)?
        else {
            return Ok(None);
        };
        if value.bytes().len() != 32 {
            return Err(Error::Corrupt);
        }
        let mut key = DataKey(Zeroizing::new([0; 32]));
        key.0.copy_from_slice(value.bytes());
        Ok(Some(key))
    }
    fn get_or_create_key(&mut self, id: &AccountId) -> Result<DataKey> {
        if let Some(key) = self.get_key(id)? {
            return Ok(key);
        }
        let key = DataKey::generate()?;
        let value = Credential::from_bytes(Zeroizing::new(key.0.to_vec()));
        self.vault
            .replace(self.backend, None, &Self::name(id)?, value)
            .map_err(|_| Error::Storage)?;
        Ok(key)
    }
    fn purge_key(&mut self, id: &AccountId) -> Result<()> {
        self.vault
            .purge(self.backend, &Self::name(id)?)
            .map_err(|_| Error::Storage)
    }
}

/// A dedicated private directory with one writer on the host control queue.
/// A snapshot always contains both the call rows and their sync watermark.
pub struct EncryptedHistoryStore<K> {
    dir: PathBuf,
    keys: K,
}
impl<K: KeyRing> EncryptedHistoryStore<K> {
    pub fn new(dir: impl Into<PathBuf>, keys: K) -> Result<Self> {
        let dir = dir.into();
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&dir)?;
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir() {
            return Err(Error::Storage);
        }
        // Never change permissions of a caller's potentially shared directory.
        #[cfg(unix)]
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(Error::Storage);
        }
        Ok(Self { dir, keys })
    }
    pub fn key_ring(&self) -> &K {
        &self.keys
    }
    fn path(&self, id: &AccountId) -> Result<PathBuf> {
        Ok(self.dir.join(format!("{}.h1.enc", account_name(id)?)))
    }
    fn temp(&self, id: &AccountId) -> Result<PathBuf> {
        let suffix = getrandom::u64().map_err(|_| Error::RandomUnavailable)?;
        Ok(self
            .dir
            .join(format!("{}.h1.tmp.{suffix:016x}", account_name(id)?)))
    }
    fn exists(path: &Path) -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(m) if m.is_file() => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            _ => Err(Error::Storage),
        }
    }
    pub fn save(&mut self, id: &AccountId, snapshot: &AccountSnapshot) -> Result<()> {
        self.save_with_sidebar(id, snapshot, None)
    }
    pub(crate) fn save_with_sidebar(
        &mut self,
        id: &AccountId,
        snapshot: &AccountSnapshot,
        sidebar: Option<&SidebarCache>,
    ) -> Result<()> {
        let path = self.path(id)?;
        snapshot.validate(id).map_err(|_| Error::InvalidSnapshot)?;
        let tmp = self.temp(id)?;
        let existing = Self::exists(&path)?;
        let key = self.keys.get_key(id)?;
        if existing && key.is_none() {
            return Err(Error::MissingKey);
        }
        let created = key.is_none();
        let key = match key {
            Some(k) => k,
            None => self.keys.get_or_create_key(id)?,
        };
        let result = atomic_replace(&path, &tmp, |file| {
            let plain = serialize(snapshot)?;
            let wire = encrypt(&key, id, &plain)?;
            file.write_all(&wire)?;
            Ok(())
        });
        if created && result.is_err() {
            self.keys.purge_key(id)?;
        }
        result?;
        if let Some(sidebar) = sidebar {
            let path = path.with_extension("sidebar.enc");
            if sidebar.0.is_none() && !sidebar.1 {
                let _ = fs::remove_file(path);
            } else if let Ok(plain) = serde_json::to_vec(sidebar) {
                if let Ok(wire) = crate::crypto::seal(&key, id, &Zeroizing::new(plain), SIDEBAR) {
                    let _ = crate::write_private_atomic(&path, &wire);
                }
            }
        }
        Ok(())
    }
    pub fn load(&self, id: &AccountId) -> Result<Option<AccountSnapshot>> {
        Ok(self.load_with_sidebar(id)?.map(|(snapshot, _)| snapshot))
    }
    pub(crate) fn load_with_sidebar(
        &self,
        id: &AccountId,
    ) -> Result<Option<(AccountSnapshot, SidebarCache)>> {
        let path = self.path(id)?;
        if !Self::exists(&path)? {
            return Ok(None);
        }
        let key = self.keys.get_key(id)?.ok_or(Error::MissingKey)?;
        let wire = fs::read(&path)?;
        let plaintext = decrypt(&key, id, &wire)?;
        let snapshot: AccountSnapshot =
            serde_json::from_slice(plaintext.as_slice()).map_err(|_| Error::Corrupt)?;
        snapshot.validate(id).map_err(|_| Error::InvalidSnapshot)?;
        let side = path.with_extension("sidebar.enc");
        let sidebar = fs::symlink_metadata(&side)
            .ok()
            .filter(|m| m.is_file() && m.len() <= 360_000)
            .and_then(|_| fs::read(side).ok())
            .and_then(|bytes| crate::crypto::open(&key, id, &bytes, SIDEBAR).ok())
            .and_then(|plain| serde_json::from_slice(plain.as_slice()).ok())
            .unwrap_or_default();
        Ok(Some((snapshot, sidebar)))
    }
    pub fn restore(&self, id: &AccountId, store: &mut HistoryStore) -> Result<bool> {
        let Some(snapshot) = self.load(id)? else {
            return Ok(false);
        };
        store
            .import_account(id, snapshot)
            .map_err(|_| Error::InvalidSnapshot)?;
        Ok(true)
    }
    pub fn purge(&mut self, id: &AccountId) -> Result<()> {
        let path = self.path(id)?;
        if !Self::exists(&path)? {
            self.keys.purge_key(id)?;
            let _ = fs::remove_file(path.with_extension("sidebar.enc"));
            return Ok(());
        }
        // Keep a reversible file move until the vault confirms deletion.
        let staged = self.temp(id)?;
        fs::rename(&path, &staged)?;
        if let Err(e) = self.keys.purge_key(id) {
            fs::rename(staged, path)?;
            return Err(e);
        }
        let _ = fs::remove_file(path.with_extension("sidebar.enc"));
        fs::remove_file(staged)?;
        Ok(())
    }
}

// Size first so a growing Vec cannot leave earlier copies of the plaintext
// behind when reallocating. Drop also wipes partially serialized snapshots.
fn serialize(snapshot: &AccountSnapshot) -> Result<Zeroizing<Vec<u8>>> {
    #[derive(Default)]
    struct Size(usize);
    impl Write for Size {
        fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_add(chunk.len())
                .ok_or(io::ErrorKind::InvalidData)?;
            Ok(chunk.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut size = Size::default();
    serde_json::to_writer(&mut size, snapshot).map_err(|_| Error::InvalidSnapshot)?;
    let mut plain = Zeroizing::new(Vec::with_capacity(size.0));
    serde_json::to_writer(&mut *plain, snapshot).map_err(|_| Error::InvalidSnapshot)?;
    Ok(plain)
}

pub(crate) fn atomic_replace(
    dest: &Path,
    tmp: &Path,
    write: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(tmp)?;
    let result = write(&mut file).and_then(|_| file.sync_all().map_err(Error::from));
    drop(file);
    let result = result.and_then(|_| fs::rename(tmp, dest).map_err(Error::from));
    if result.is_err() {
        fs::remove_file(tmp)?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_history::{SyncProgress, SCHEMA_VERSION};
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!(
                "history-fixture-{:016x}",
                getrandom::u64().unwrap()
            )))
        }
        fn count(&self) -> usize {
            fs::read_dir(&self.0).unwrap().count()
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn id() -> AccountId {
        AccountId("b".repeat(32))
    }
    fn snapshot(next: &str) -> AccountSnapshot {
        AccountSnapshot {
            schema_version: SCHEMA_VERSION,
            records: vec![],
            progress: SyncProgress {
                cursor: Some(next.into()),
                last_success_utc: Some(900),
                unavailable: false,
            },
        }
    }
    #[test]
    fn sidebar_cache_is_private_optional_and_account_scoped() {
        let dir = Directory::new();
        let mut store = EncryptedHistoryStore::new(&dir.0, MemoryKeyRing::default()).unwrap();
        let a = id();
        let b = AccountId("c".repeat(32));
        let cache = (
            Some("data:image/png;base64,private-avatar".to_owned()),
            true,
        );
        store
            .save_with_sidebar(&a, &snapshot("a"), Some(&cache))
            .unwrap();
        store.save(&b, &snapshot("b")).unwrap();
        let side = store.path(&a).unwrap().with_extension("sidebar.enc");
        let bytes = fs::read(&side).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("private-avatar"));
        assert_eq!(store.load_with_sidebar(&a).unwrap().unwrap().1, cache);
        assert!(decrypt(&store.keys.get_key(&a).unwrap().unwrap(), &a, &bytes).is_err());
        fs::copy(&side, store.path(&b).unwrap().with_extension("sidebar.enc")).unwrap();
        assert_eq!(
            store.load_with_sidebar(&b).unwrap().unwrap().1,
            (None, false)
        );
        fs::write(&side, b"broken").unwrap();
        assert_eq!(
            store.load_with_sidebar(&a).unwrap().unwrap(),
            (snapshot("a"), (None, false))
        );
        store.purge(&a).unwrap();
        store.purge(&b).unwrap();
        assert_eq!(dir.count(), 0);
    }

    #[test]
    fn persist_overwrite_permissions_and_purge() {
        let dir = Directory::new();
        let mut store = EncryptedHistoryStore::new(&dir.0, MemoryKeyRing::default()).unwrap();
        let a = id();
        assert!(store.load(&a).unwrap().is_none());
        store.save(&a, &snapshot("secret-one")).unwrap();
        let path = dir.0.join(format!("{}.h1.enc", a.0));
        #[cfg(unix)]
        {
            assert_eq!(
                fs::metadata(&dir.0).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let before = fs::read(&path).unwrap();
        assert!(!before.windows(6).any(|s| s == b"secret"));
        store.save(&a, &snapshot("secret-two")).unwrap();
        assert_ne!(before, fs::read(&path).unwrap());
        assert!(store.load(&a).unwrap().unwrap() == snapshot("secret-two"));
        assert_eq!(dir.count(), 1);
        assert!(store.key_ring().get_key(&a).unwrap().is_some());
        store.purge(&a).unwrap();
        store.purge(&a).unwrap();
        assert_eq!(dir.count(), 0);
        assert!(store.key_ring().get_key(&a).unwrap().is_none());
    }
    #[test]
    fn missing_key_never_regenerated_over_existing_data() {
        let dir = Directory::new();
        let mut store = EncryptedHistoryStore::new(&dir.0, MemoryKeyRing::default()).unwrap();
        let a = id();
        store.save(&a, &snapshot("a")).unwrap();
        let path = store.path(&a).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(matches!(store.load(&a), Err(Error::Corrupt)));
        fs::write(&path, &bytes).unwrap();
        store.keys.purge_key(&a).unwrap();
        assert!(matches!(store.load(&a), Err(Error::MissingKey)));
        assert_eq!(store.save(&a, &snapshot("b")), Err(Error::MissingKey));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        store.keys.get_or_create_key(&a).unwrap();
        assert!(matches!(store.load(&a), Err(Error::Corrupt)));
        store.keys.purge_key(&a).unwrap();
        store.purge(&a).unwrap();
        assert_eq!(dir.count(), 0);
        store.keys.get_or_create_key(&a).unwrap();
        store.purge(&a).unwrap();
        assert!(store.keys.get_key(&a).unwrap().is_none());
    }
    #[test]
    fn rejects_unsafe_paths_before_key_creation() {
        let dir = Directory::new();
        let mut store = EncryptedHistoryStore::new(&dir.0, MemoryKeyRing::default()).unwrap();
        for text in [
            "..".into(),
            "a".repeat(31),
            "a".repeat(33),
            "A".repeat(32),
            "g".repeat(32),
            format!("{}../", "a".repeat(29)),
            format!("{}\\", "a".repeat(31)),
        ] {
            let bad = AccountId(text);
            assert_eq!(
                store.save(&bad, &snapshot("ignored")),
                Err(Error::InvalidAccount)
            );
            assert!(matches!(store.load(&bad), Err(Error::InvalidAccount)));
            assert_eq!(store.purge(&bad), Err(Error::InvalidAccount));
        }
        assert!(store.keys.0.is_empty());
        assert_eq!(dir.count(), 0);
    }
    #[test]
    fn partial_write_rolls_back_and_never_removes_someone_elses_temp() {
        let dir = Directory::new();
        let mut store = EncryptedHistoryStore::new(&dir.0, MemoryKeyRing::default()).unwrap();
        let a = id();
        store.save(&a, &snapshot("old")).unwrap();
        let dest = store.path(&a).unwrap();
        let tmp = store.temp(&a).unwrap();
        let result = atomic_replace(&dest, &tmp, |f| {
            f.write_all(b"partial")?;
            Err(Error::Storage)
        });
        assert!(result.is_err());
        assert_eq!(dir.count(), 1);
        fs::write(&tmp, b"other").unwrap();
        assert!(atomic_replace(&dest, &tmp, |_| Ok(())).is_err());
        assert_eq!(fs::read(&tmp).unwrap(), b"other");
        assert!(store.load(&a).unwrap().unwrap() == snapshot("old"));
    }
    #[test]
    fn authenticated_invalid_schema_cannot_replace_cache() {
        let dir = Directory::new();
        let mut store = EncryptedHistoryStore::new(&dir.0, MemoryKeyRing::default()).unwrap();
        let a = id();
        let mut cache = HistoryStore::default();
        cache.import_account(&a, snapshot("old")).unwrap();
        let mut bad = snapshot("new");
        bad.schema_version = 2;
        let key = store.keys.get_or_create_key(&a).unwrap();
        let wire = encrypt(&key, &a, &serde_json::to_vec(&bad).unwrap()).unwrap();
        fs::write(store.path(&a).unwrap(), wire).unwrap();
        assert_eq!(store.restore(&a, &mut cache), Err(Error::InvalidSnapshot));
        assert!(cache.export_account(&a).unwrap() == snapshot("old"));
    }
}
