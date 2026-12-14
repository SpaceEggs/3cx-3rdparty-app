use crate::{host, parse_3cxconfig, ImportError, StagedImport, MAX_SIZE};
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub(crate) fn now() -> Result<u64, ImportError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| ImportError::ExpiredQr)
}

/// Supplied independently by the trusted host after origin, certificate and
/// issuance checks. Never construct this grant from the untrusted scan itself.
/// The host enforces any server-side single-use policy. No network I/O here.
pub struct VerifiedProvisioning<'a> {
    pub url: &'a str,
    pub expires_at_utc: u64,
    pub config: &'a [u8],
}

/// Normalized host JSON envelope, not a claim about a PBX wire schema.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<'a> {
    url: &'a str,
    expires_at: u64,
}

/// Accept an exact verified provisioning URI or its normalized JSON envelope.
/// All expiry values are Unix seconds. Never send the QR through IPC.
pub fn parse_official_qr(
    scan: &str,
    grant: VerifiedProvisioning<'_>,
) -> Result<StagedImport, ImportError> {
    use ImportError::*;
    let (url, expiry) = validate_provisioning_url(scan, grant.url, grant.expires_at_utc)?;
    let mut staged = parse_3cxconfig(grant.config)?;
    if host(url.host_str().ok_or(UnknownQr)?)? != staged.preview.pbx_host {
        return Err(IdentityMismatch);
    }
    staged.expires_at = Some(expiry);
    Ok(staged)
}

/// Validate before making any request. The expected URL and deadline must
/// come from independent trusted issuance metadata.
pub fn validate_provisioning_url(
    scan: &str,
    expected: &str,
    deadline: u64,
) -> Result<(Url, u64), ImportError> {
    use ImportError::*;
    if scan.len() > MAX_SIZE {
        return Err(TooLarge);
    }
    let mut expiry = deadline;
    let raw = if scan.trim_start().starts_with('{') {
        let envelope: Envelope = serde_json::from_str(scan).map_err(|_| UnknownQr)?;
        expiry = expiry.min(envelope.expires_at);
        envelope.url
    } else {
        scan
    };
    if raw != expected
        || raw.contains(['\\', '#'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(UnknownQr);
    }
    let url = Url::parse(raw).map_err(|_| UnknownQr)?;
    if url.scheme() != "https"
        || url.as_str() != raw
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
    {
        return Err(UnknownQr);
    }
    let path = url.path().strip_prefix("/provisioning/").ok_or(UnknownQr)?;
    if !path.ends_with(".3cxconfig")
        || path.split('/').count() < 2
        || path.split('/').any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return Err(UnknownQr);
    }
    let mut timestamp = false;
    for (key, value) in url.query_pairs() {
        if matches!(key.as_ref(), "exp" | "expires" | "expires_at") {
            if timestamp {
                return Err(UnknownQr);
            }
            timestamp = true;
            expiry = expiry.min(value.parse().map_err(|_| UnknownQr)?);
        } else {
            return Err(UnknownQr);
        }
    }
    if expiry <= now()? {
        return Err(ExpiredQr);
    }
    Ok((url, expiry))
}
