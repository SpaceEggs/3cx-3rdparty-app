use host_desktop::{Backend, Credential, HostError, Result, SystemVault};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;
use HostError::Storage;

#[derive(Clone)]
pub(crate) struct Shared(pub Arc<Mutex<Box<dyn SystemVault + Send>>>);
impl SystemVault for Shared {
    fn replace(&mut self, b: Backend, old: Option<&str>, key: &str, v: Credential) -> Result<()> {
        self.0.lock().map_err(|_| Storage)?.replace(b, old, key, v)
    }
    fn load(&self, b: Backend, key: &str) -> Result<Option<Credential>> {
        self.0.lock().map_err(|_| Storage)?.load(b, key)
    }
    fn purge(&mut self, b: Backend, key: &str) -> Result<()> {
        self.0.lock().map_err(|_| Storage)?.purge(b, key)
    }
}

#[derive(Default)]
pub struct MemorySystemVault(BTreeMap<String, Zeroizing<Vec<u8>>>);
impl SystemVault for MemorySystemVault {
    fn replace(&mut self, _: Backend, old: Option<&str>, key: &str, v: Credential) -> Result<()> {
        self.0
            .insert(key.into(), Zeroizing::new(v.bytes().to_vec()));
        if let Some(old) = old.filter(|p| *p != key) {
            self.0.remove(old);
        }
        Ok(())
    }
    fn load(&self, _: Backend, key: &str) -> Result<Option<Credential>> {
        Ok(self.0.get(key).cloned().map(Credential::from_bytes))
    }
    fn purge(&mut self, _: Backend, key: &str) -> Result<()> {
        self.0.remove(key);
        Ok(())
    }
}

// CI only. Its key is deliberately local to the disposable test directory.
// Never ship this adapter or use it to protect real account credentials.
#[cfg(debug_assertions)]
pub use fixture::TestFileVault;
#[cfg(debug_assertions)]
mod fixture {
    use super::*;
    use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
    use secure_store::write_private_atomic;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    pub struct TestFileVault {
        path: PathBuf,
        key: LessSafeKey,
        values: MemorySystemVault,
    }
    impl TestFileVault {
        pub fn open(dir: &Path, keyfile: &Path) -> Result<Self> {
            if keyfile.parent().and_then(|p| p.canonicalize().ok())
                != Some(dir.canonicalize().map_err(|_| Storage)?)
                || keyfile
                    .file_name()
                    .and_then(|v| v.to_str())
                    .is_none_or(|s| {
                        s.starts_with('.') || s.ends_with(".enc") || s.contains(".tmp.")
                    })
            {
                return Err(Storage);
            }
            let path = dir.join(".test-vault");
            let mut secret = Zeroizing::new([0u8; 32]);
            if keyfile.try_exists().map_err(|_| Storage)? {
                if !fs::symlink_metadata(keyfile)
                    .map_err(|_| Storage)?
                    .is_file()
                {
                    return Err(Storage);
                }
                let bytes = Zeroizing::new(fs::read(keyfile).map_err(|_| Storage)?);
                if bytes.len() != 32 {
                    return Err(Storage);
                }
                secret.copy_from_slice(&bytes);
            } else {
                if path.try_exists().map_err(|_| Storage)? {
                    return Err(Storage);
                }
                getrandom::fill(&mut *secret).map_err(|_| Storage)?;
                write_private_atomic(keyfile, &*secret).map_err(|_| Storage)?;
            }
            let key =
                LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &*secret).map_err(|_| Storage)?);
            let mut values = MemorySystemVault::default();
            if path.try_exists().map_err(|_| Storage)? {
                let mut wire = Zeroizing::new(fs::read(&path).map_err(|_| Storage)?);
                let nonce = Nonce::try_assume_unique_for_key(wire.get(..12).ok_or(Storage)?)
                    .map_err(|_| Storage)?;
                let clear = key
                    .open_in_place(nonce, Aad::from(b"fixture-v1"), &mut wire[12..])
                    .map_err(|_| Storage)?;
                let items: BTreeMap<String, Vec<u8>> =
                    serde_json::from_slice(clear).map_err(|_| Storage)?;
                values.0 = items
                    .into_iter()
                    .map(|(k, v)| (k, Zeroizing::new(v)))
                    .collect();
            }
            Ok(Self { values, key, path })
        }
        fn change(
            &mut self,
            mutate: impl FnOnce(&mut MemorySystemVault) -> Result<()>,
        ) -> Result<()> {
            let mut next = MemorySystemVault(self.values.0.clone());
            mutate(&mut next)?;
            let view: BTreeMap<_, _> = next.0.iter().map(|(k, v)| (k, v.as_slice())).collect();
            let mut nonce = [0u8; 12];
            getrandom::fill(&mut nonce).map_err(|_| Storage)?;
            let mut bytes = Zeroizing::new(nonce.to_vec());
            serde_json::to_writer(&mut *bytes, &view).map_err(|_| Storage)?;
            let tag = self
                .key
                .seal_in_place_separate_tag(
                    Nonce::assume_unique_for_key(nonce),
                    Aad::from(b"fixture-v1"),
                    &mut bytes[12..],
                )
                .map_err(|_| Storage)?;
            bytes.extend_from_slice(tag.as_ref());
            write_private_atomic(&self.path, &bytes).map_err(|_| Storage)?;
            self.values = next;
            Ok(())
        }
    }
    impl SystemVault for TestFileVault {
        fn replace(
            &mut self,
            b: Backend,
            old: Option<&str>,
            key: &str,
            v: Credential,
        ) -> Result<()> {
            self.change(|m| m.replace(b, old, key, v))
        }
        fn load(&self, b: Backend, k: &str) -> Result<Option<Credential>> {
            self.values.load(b, k)
        }
        fn purge(&mut self, b: Backend, k: &str) -> Result<()> {
            self.change(|m| m.purge(b, k))
        }
    }
}
