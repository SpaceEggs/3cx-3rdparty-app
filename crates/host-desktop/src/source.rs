use crate::{HostError, Result};
use core_account::{
    parse_3cxconfig, parse_official_qr, validate_provisioning_url, SecretString, StagedImport,
    VerifiedProvisioning, MAX_SIZE,
};
use std::{fs::File, io::Read, path::Path};
use url::Url;
use zeroize::Zeroizing;

pub enum Scan {
    Image,
    Camera,
}
pub enum Reply {
    Redirect(SecretString),
    Config(Zeroizing<Vec<u8>>),
}
/// Decode locally, discard frames immediately. Fetch exactly one HTTPS hop
/// with certificate verification, automatic redirects disabled and a capped
/// response body. Never open a browser, log a URL or retry an expired grant.
pub trait ProvisioningSourceHost {
    fn decode(&mut self, source: Scan) -> Result<SecretString>;
    fn fetch_once(&mut self, url: &Url, limit: usize) -> Result<Reply>;
}
/// Issuance metadata obtained independently of the untrusted camera/image.
pub struct Grant<'a> {
    pub expected: &'a str,
    pub expires_at_utc: u64,
}

/// Prepare on a worker and move the result to the serialized host queue.
/// Contains credentials, so it has no Debug, Display or IPC representation.
pub struct PreparedSource(pub(crate) StagedImport);
impl PreparedSource {
    pub fn from_staged(import: StagedImport) -> Self {
        Self(import)
    }

    pub fn from_file(path: &Path) -> Result<Self> {
        file(path).map(Self)
    }
    pub fn from_qr(
        host: &mut dyn ProvisioningSourceHost,
        source: Scan,
        grant: Grant<'_>,
    ) -> Result<Self> {
        scan(host, source, grant).map(Self)
    }
}

fn scan(
    host: &mut dyn ProvisioningSourceHost,
    source: Scan,
    grant: Grant<'_>,
) -> Result<StagedImport> {
    let raw = host.decode(source)?;
    let (mut url, mut expiry) =
        validate_provisioning_url(raw.expose_secret(), grant.expected, grant.expires_at_utc)?;
    for _ in 0..=3 {
        match host.fetch_once(&url, MAX_SIZE)? {
            Reply::Redirect(next) => {
                let target = next.expose_secret();
                let (redirect, deadline) = validate_provisioning_url(target, target, expiry)?;
                if redirect.origin() != url.origin() {
                    return Err(HostError::Source);
                }
                url = redirect;
                expiry = deadline;
            }
            Reply::Config(config) => {
                return Ok(parse_official_qr(
                    raw.expose_secret(),
                    VerifiedProvisioning {
                        url: grant.expected,
                        expires_at_utc: expiry,
                        config: &config,
                    },
                )?)
            }
        }
    }
    Err(HostError::Source)
}
fn file(path: &Path) -> Result<StagedImport> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("3cxconfig"))
        || !path.is_file()
    {
        return Err(HostError::Source);
    }
    let file = File::open(path).map_err(|_| HostError::Source)?;
    let meta = file.metadata().map_err(|_| HostError::Source)?;
    if !meta.is_file() {
        return Err(HostError::Source);
    }
    if meta.len() > MAX_SIZE as u64 {
        return Err(HostError::TooLarge);
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(meta.len() as usize));
    // The file may grow between fstat and read. Bound the read independently.
    file.take(MAX_SIZE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| HostError::Source)?;
    Ok(parse_3cxconfig(&*bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    const URL: &str = "https://example.test/provisioning/private-token/test.3cxconfig";
    const XML:&[u8]=br#"<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>901</Extension><AuthID>synthetic</AuthID><AuthPass>synthetic-secret</AuthPass><PBXPublicAddr>example.test</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>0</UseTunnel></tconfig>"#;
    struct Scanner<'a> {
        raw: &'a str,
        redirect: Option<&'a str>,
        requests: usize,
    }
    impl ProvisioningSourceHost for Scanner<'_> {
        fn decode(&mut self, _: Scan) -> Result<SecretString> {
            Ok(SecretString::new(self.raw.into()))
        }
        fn fetch_once(&mut self, _: &Url, limit: usize) -> Result<Reply> {
            assert_eq!(limit, MAX_SIZE);
            self.requests += 1;
            Ok(match self.redirect.take() {
                Some(target) => Reply::Redirect(SecretString::new(target.into())),
                None => Reply::Config(Zeroizing::new(XML.to_vec())),
            })
        }
    }
    fn grant() -> Grant<'static> {
        Grant {
            expected: URL,
            expires_at_utc: u64::MAX,
        }
    }
    #[test]
    fn rejects_before_network() {
        for raw in [
            "https://unknown.test/",
            "http://example.test/provisioning/private-token/test.3cxconfig",
            "https://user@example.test/provisioning/private-token/test.3cxconfig",
            URL,
        ] {
            let mut reader = Scanner {
                raw,
                redirect: None,
                requests: 0,
            };
            let err = scan(
                &mut reader,
                Scan::Camera,
                Grant {
                    expected: raw,
                    expires_at_utc: if raw == URL { 0 } else { u64::MAX },
                },
            )
            .unwrap_err();
            assert!(!format!("{err:?} {err}").contains("private-token"));
            assert_eq!(reader.requests, 0);
        }
    }
    #[test]
    fn never_forwards_to_different_origin() {
        for target in [
            "https://other.test/provisioning/a/b.3cxconfig",
            "https://example.test:9443/provisioning/a/b.3cxconfig",
            "http://example.test/provisioning/a/b.3cxconfig",
        ] {
            let mut reader = Scanner {
                raw: URL,
                redirect: Some(target),
                requests: 0,
            };
            assert!(scan(&mut reader, Scan::Image, grant()).is_err());
            assert_eq!(reader.requests, 1);
        }
    }
    #[test]
    fn both_local_decoders_use_verified_config() {
        for method in [Scan::Image, Scan::Camera] {
            let mut reader = Scanner {
                raw: URL,
                redirect: Some("https://example.test/provisioning/a/b.3cxconfig"),
                requests: 0,
            };
            let staged = scan(&mut reader, method, grant()).unwrap();
            assert_eq!(staged.preview().extension, "901");
            assert_eq!(reader.requests, 2);
        }
    }
}
