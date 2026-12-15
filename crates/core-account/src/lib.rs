#![forbid(unsafe_code)]
//! In-memory provisioning boundary. Only public projections cross IPC.
mod qr;
mod store;
mod xml;
use core_model::AccountPreview;
pub use qr::*;
use std::{
    fmt,
    num::{NonZeroU16, NonZeroU32},
};
pub use store::*;
use zeroize::Zeroizing;
pub const MAX_SIZE: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    CredentialStorage,
    TooLarge,
    MalformedXml,
    DuplicateField,
    UnknownCryptoVersion,
    MissingCredentials,
    InvalidField(&'static str),
    UnknownQr,
    ExpiredQr,
    IdentityMismatch,
    InvalidPreview,
    VerificationFailed,
    ConfirmationRequired,
    ReplaceRequired,
    AccountNotFound,
    RandomUnavailable,
}

/// ```compile_fail
/// fn ipc<T: serde::Serialize>() {}
/// ipc::<core_account::SecretString>();
/// ```
pub struct SecretString(Zeroizing<String>);
impl SecretString {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

/// ```compile_fail
/// fn ipc<T: serde::Serialize>() {}
/// ipc::<core_account::SecretMaterial>();
/// ```
pub struct SecretMaterial {
    pub auth_id: SecretString,
    pub auth_pass: SecretString,
    pub tunnel_pass: Option<SecretString>,
    pub prov_link: Option<SecretString>,
    pub prov_link_external: Option<SecretString>,
    pub refresh_token: Option<SecretString>,
}

macro_rules! redact {
 ($($ty:ty),*)=>{$(impl fmt::Debug for $ty{
 fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result{f.write_str("[REDACTED]")}
 })*};
}
redact!(SecretString, SecretMaterial, StagedImport);

pub struct StagedImport {
    preview: AccountPreview,
    ext_guid: Option<String>,
    secrets: SecretMaterial,
    settings: Settings,
    expires_at: Option<u64>,
}
impl StagedImport {
    /// Copy just the connection material. Do not retain provisioning URLs in
    /// the live worker or in its command queue.
    pub fn transport_copy(&self) -> Self {
        let copy = |s: &SecretString| SecretString::new(s.expose_secret().to_owned());
        Self::from_vault(
            self.preview.clone(),
            self.ext_guid.clone(),
            self.settings.clone(),
            copy(&self.secrets.auth_id),
            copy(&self.secrets.auth_pass),
            self.secrets.tunnel_pass.as_ref().map(copy),
        )
        .with_refresh_token(self.secrets.refresh_token.as_ref().map(copy))
    }
    pub fn with_refresh_token(mut self, refresh_token: Option<SecretString>) -> Self {
        self.secrets.refresh_token = refresh_token;
        self
    }
    /// Native-only reconstruction from an authenticated credential record.
    pub fn from_vault(
        preview: AccountPreview,
        ext_guid: Option<String>,
        settings: Settings,
        auth_id: SecretString,
        auth_pass: SecretString,
        tunnel_pass: Option<SecretString>,
    ) -> Self {
        Self {
            preview,
            ext_guid,
            settings,
            secrets: SecretMaterial {
                auth_id,
                auth_pass,
                tunnel_pass,
                prov_link: None,
                prov_link_external: None,
                refresh_token: None,
            },
            expires_at: None,
        }
    }

    pub fn preview(&self) -> &AccountPreview {
        &self.preview
    }
    pub fn settings(&self) -> &Settings {
        &self.settings
    }
    pub fn secrets(&self) -> &SecretMaterial {
        &self.secrets
    }
    pub fn ext_guid(&self) -> Option<&str> {
        self.ext_guid.as_deref()
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub config_version: String,
    pub pbx_version: String,
    pub crypto_version: String,
    pub local_addr: Option<String>,
    pub public_addr: Option<String>,
    pub sip_port: NonZeroU16,
    pub use_tunnel: bool,
    pub tunnel_port: Option<NonZeroU16>,
    pub codecs: Vec<String>,
    pub ext_codecs: Vec<String>,
    pub dtmf_payload_type: Option<u8>,
    pub dtmf_rfc2833: Option<bool>,
    pub dtmf_inband: Option<bool>,
    pub dtmf_sip_info: Option<bool>,
    pub sip_transport: Option<String>,
    pub rtp_transport: Option<String>,
    pub registration_time: Option<NonZeroU32>,
    pub reprovision_on_startup: bool,
    #[serde(default)]
    pub myphone_server: Option<String>,
    #[serde(default)]
    pub myphone_port: Option<NonZeroU16>,
}

fn host(value: &str) -> Result<String, ImportError> {
    let value = value.strip_suffix('.').unwrap_or(value);
    if let Ok(ip) = value.parse::<std::net::IpAddr>() {
        return Ok(ip.to_string());
    }
    if value.len() > 253
        || value.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(ImportError::InvalidField("PBX address"));
    }
    Ok(value.to_ascii_lowercase())
}

fn codecs(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split([',', ';', ' ', '\n', '\t', '\r'])
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

pub fn parse_3cxconfig(input: impl AsRef<[u8]>) -> Result<StagedImport, ImportError> {
    parse_with_tunnel_default(input.as_ref(), None)
}

/// Explicit opt-in for hosts that know a deployment's default tunnel port.
/// An invalid or empty port must never be treated as an omitted one.
pub fn parse_with_tunnel_default(
    input: &[u8],
    default: Option<NonZeroU16>,
) -> Result<StagedImport, ImportError> {
    use ImportError::*;
    let mut fields = xml::read(input)?;
    let get = |key: &str| {
        fields
            .get(key)
            .map(|s| s.expose_secret().trim())
            .filter(|s| !s.is_empty())
    };
    let required = |key: &'static str| get(key).ok_or(InvalidField(key));
    let flag = |key: &'static str| match get(key) {
        Some("1") => Ok(Some(true)),
        Some("0") => Ok(Some(false)),
        None => Ok(None),
        _ => Err(InvalidField(key)),
    };
    let port = |key: &'static str| {
        get(key)
            .map(|s| s.parse::<NonZeroU16>().map_err(|_| InvalidField(key)))
            .transpose()
    };
    // Only the unencrypted configuration profile is supported.
    let crypto_version = required("CryptoVersion")?;
    if crypto_version != "0" {
        return Err(UnknownCryptoVersion);
    }
    let extension = required("Extension")?;
    if !extension.bytes().all(|b| b.is_ascii_digit())
        || fields["Extension"].expose_secret() != extension
    {
        return Err(InvalidField("Extension"));
    }
    if get("AuthID").is_none() || get("AuthPass").is_none() {
        return Err(MissingCredentials);
    }
    let local_addr = get("PBXLocalAddr").map(host).transpose()?;
    let public_addr = get("PBXPublicAddr").map(host).transpose()?;
    let pbx_host = public_addr
        .as_ref()
        .or(local_addr.as_ref())
        .ok_or(InvalidField("PBX address"))?
        .clone();
    let use_tunnel = flag("UseTunnel")?.ok_or(InvalidField("UseTunnel"))?;
    let tunnel_port = if use_tunnel && !fields.contains_key("TunnelPort") {
        default
    } else {
        port("TunnelPort")?
    };
    if use_tunnel {
        tunnel_port.ok_or(InvalidField("TunnelPort"))?;
        required("TunnelPass")?;
    }
    if fields.contains_key("DtmfPayload") && fields.contains_key("DtmfPayloadType") {
        return Err(DuplicateField);
    }
    let dtmf_payload_type = get("DtmfPayload")
        .or_else(|| get("DtmfPayloadType"))
        .map(|s| {
            s.parse::<u8>()
                .ok()
                .filter(|v| *v <= 127)
                .ok_or(InvalidField("DtmfPayload"))
        })
        .transpose()?;
    let settings = Settings {
        config_version: required("ConfigVersion")?.into(),
        pbx_version: required("PbxVersion")?.into(),
        crypto_version: crypto_version.into(),
        local_addr,
        public_addr,
        sip_port: port("PBXSipPort")?.ok_or(InvalidField("PBXSipPort"))?,
        use_tunnel,
        tunnel_port,
        codecs: codecs(get("Codecs")),
        ext_codecs: codecs(get("ExtCodecs")),
        dtmf_payload_type,
        dtmf_rfc2833: flag("DtmfRFC2833")?,
        dtmf_inband: flag("DtmfInband")?,
        dtmf_sip_info: flag("DtmfSipinfo")?,
        sip_transport: get("SIPTransport").map(String::from),
        rtp_transport: get("RTPTransport").map(String::from),
        registration_time: get("RegistrationTime")
            .map(|s| s.parse().map_err(|_| InvalidField("RegistrationTime")))
            .transpose()?,
        reprovision_on_startup: flag("ReprovisionOnStartup")?.unwrap_or(false),
        myphone_server: get("MyPhoneServer").map(host).transpose()?,
        myphone_port: port("MyPhoneServerPort")?,
    };
    let ext_guid = get("EXTGUID").map(String::from);
    let preview = AccountPreview {
        pbx_host,
        extension: extension.into(),
        account_name: get("AccountName").map(String::from),
        requires_identity_confirmation: ext_guid.is_none(),
    };
    let secrets = SecretMaterial {
        auth_id: fields.remove("AuthID").ok_or(MissingCredentials)?,
        auth_pass: fields.remove("AuthPass").ok_or(MissingCredentials)?,
        tunnel_pass: fields.remove("TunnelPass").filter(|_| use_tunnel),
        prov_link: fields.remove("ProvLink"),
        prov_link_external: fields.remove("ProvLinkExternal"),
        refresh_token: fields
            .remove("RefreshToken")
            .filter(|s| !s.expose_secret().trim().is_empty()),
    };
    Ok(StagedImport {
        preview,
        ext_guid,
        secrets,
        settings,
        expires_at: None,
    })
}

#[cfg(test)]
mod tests;
