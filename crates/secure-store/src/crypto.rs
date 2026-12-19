//! Versioned AES-256-GCM envelope. The namespace and the fixed-width ID
//! prevent substitution across storage purposes and accounts.
use crate::{account_name, Error, Result};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use core_history::SCHEMA_VERSION;
use core_model::AccountId;
use std::fmt;
use zeroize::Zeroizing;

const MAGIC: &[u8; 4] = b"3CXH";
const NAMESPACE: &[u8] = b"softphone/history/v1/";
const HEADER: usize = 4 + 2 + 12;
const TAG: usize = 16;

/// Account-scoped data encryption key. Only the key ring may extract bytes.
/// ```compile_fail
/// let key=secure_store::DataKey::generate().unwrap();
/// let _=serde_json::to_vec(&key);
/// ```
pub struct DataKey(pub(crate) Zeroizing<[u8; 32]>);
impl DataKey {
    pub fn generate() -> Result<Self> {
        let mut key = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *key).map_err(|_| Error::RandomUnavailable)?;
        Ok(Self(key))
    }
    fn cipher(&self) -> Result<LessSafeKey> {
        UnboundKey::new(&AES_256_GCM, self.0.as_ref())
            .map(LessSafeKey::new)
            .map_err(|_| Error::Storage)
    }
}
impl fmt::Debug for DataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DataKey([REDACTED])")
    }
}

fn aad(account: &AccountId, namespace: &[u8]) -> Result<Aad<Vec<u8>>> {
    Ok(Aad::from(
        [
            namespace,
            account_name(account)?.as_bytes(),
            &SCHEMA_VERSION.to_le_bytes(),
        ]
        .concat(),
    ))
}

pub fn encrypt(key: &DataKey, account: &AccountId, plaintext: &[u8]) -> Result<Vec<u8>> {
    seal(key, account, plaintext, NAMESPACE)
}

pub(crate) fn seal(
    key: &DataKey,
    account: &AccountId,
    plaintext: &[u8],
    namespace: &[u8],
) -> Result<Vec<u8>> {
    let aad = aad(account, namespace)?;
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|_| Error::RandomUnavailable)?;
    let mut out = Zeroizing::new(Vec::with_capacity(HEADER + plaintext.len() + TAG));
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&SCHEMA_VERSION.to_le_bytes());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(plaintext);
    let tag = key
        .cipher()?
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), aad, &mut out[HEADER..])
        .map_err(|_| Error::Storage)?;
    out.extend_from_slice(tag.as_ref());
    Ok(std::mem::take(&mut *out))
}

/// Authenticated cleartext. Expose bytes only to a decoder.
pub struct Plaintext(Zeroizing<Vec<u8>>);
impl Plaintext {
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}
impl fmt::Debug for Plaintext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Plaintext([REDACTED])")
    }
}
pub fn decrypt(key: &DataKey, account: &AccountId, wire: &[u8]) -> Result<Plaintext> {
    open(key, account, wire, NAMESPACE)
}

pub(crate) fn open(
    key: &DataKey,
    account: &AccountId,
    wire: &[u8],
    namespace: &[u8],
) -> Result<Plaintext> {
    let aad = aad(account, namespace)?;
    if wire.len() < HEADER + TAG
        || &wire[..4] != MAGIC
        || wire[4..6] != SCHEMA_VERSION.to_le_bytes()
    {
        return Err(Error::Corrupt);
    }
    let nonce = Nonce::try_assume_unique_for_key(&wire[6..HEADER]).map_err(|_| Error::Corrupt)?;
    let mut buf = Zeroizing::new(wire[HEADER..].to_vec());
    let len = key
        .cipher()?
        .open_in_place(nonce, aad, &mut buf)
        .map_err(|_| Error::Corrupt)?
        .len();
    buf.truncate(len);
    Ok(Plaintext(buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn envelope_and_authentication() {
        let key = DataKey::generate().unwrap();
        assert_eq!(format!("{key:?}"), "DataKey([REDACTED])");
        let a = AccountId("a".repeat(32));
        let b = AccountId("b".repeat(32));
        let input = b"synthetic record";
        let wire = encrypt(&key, &a, input).unwrap();
        assert_eq!(&wire[..6], b"3CXH\x01\0");
        assert_eq!(wire.len(), input.len() + 34);
        assert_ne!(wire, encrypt(&key, &a, input).unwrap());
        assert!(decrypt(&key, &a, &wire).unwrap().as_slice() == input);
        assert!(decrypt(&key, &b, &wire).is_err());
        assert!(decrypt(&DataKey::generate().unwrap(), &a, &wire).is_err());
        for i in 0..wire.len() {
            let mut bad = wire.clone();
            bad[i] ^= 1;
            assert!(decrypt(&key, &a, &bad).is_err());
            assert!(decrypt(&key, &a, &wire[..i]).is_err());
        }
    }
}
