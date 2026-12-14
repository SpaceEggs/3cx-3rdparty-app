use crate::{Control, Error, Result};
use core_transport::sbc::{MutualTls, TlsError};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        WebPkiServerVerifier,
    },
    crypto::{self, WebPkiSupportedAlgorithms},
    pki_types::{
        pem::PemObject, CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer,
        UnixTime,
    },
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error as TlsFailure,
    PeerIncompatible, RootCertStore, SignatureScheme, StreamOwned,
};
use sha2::{Digest, Sha256};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use x509_parser::{
    asn1_rs::{Any, FromDer},
    prelude::{X509Certificate, X509Version},
};

// The pin identifies this deployment even when the legacy tunnel has no DNS SAN.
// Never apply that exception to a modern certificate with a bad name or chain.
struct PinnedServerVerifier {
    pin: [u8; 32],
    standard: Arc<WebPkiServerVerifier>,
    roots: Vec<CertificateDer<'static>>,
    algorithms: WebPkiSupportedAlgorithms,
}
impl std::fmt::Debug for PinnedServerVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PinnedServerVerifier([REDACTED])")
    }
}

fn parse_cert(der: &[u8]) -> Option<X509Certificate<'_>> {
    let (rest, cert) = X509Certificate::from_der(der).ok()?;
    (rest.is_empty()
        && cert.signature_value.unused_bits == 0
        && cert.public_key().subject_public_key.unused_bits == 0
        && cert.signature_algorithm == cert.tbs_certificate.signature)
        .then_some(cert)
}

// Provider algorithm identifiers contain the DER sequence contents, including
// parameters (not just the OID). In a certificate the algorithm follows TBS;
// in SubjectPublicKeyInfo it is the first field.
fn algorithm(der: &[u8], skip_tbs: bool) -> Option<&[u8]> {
    let (_, outer) = Any::from_der(der).ok()?;
    let fields = if skip_tbs {
        Any::from_der(outer.data).ok()?.0
    } else {
        outer.data
    };
    Some(Any::from_der(fields).ok()?.1.data)
}
fn legacy_leaf(der: &[u8]) -> Option<X509Certificate<'_>> {
    let leaf = parse_cert(der)?;
    (leaf.version() == X509Version::V1
        && leaf.extensions().is_empty()
        && leaf.issuer_uid.is_none()
        && leaf.subject_uid.is_none()
        && leaf
            .tbs_certificate
            .as_ref()
            .ends_with(leaf.public_key().raw))
    .then_some(leaf)
}
fn valid_at(cert: &X509Certificate<'_>, now: UnixTime) -> bool {
    let Ok(t) = i64::try_from(now.as_secs()) else {
        return false;
    };
    cert.validity().not_before.timestamp() <= t && t <= cert.validity().not_after.timestamp()
}
impl PinnedServerVerifier {
    fn pinned(&self, cert: &CertificateDer<'_>) -> bool {
        bool::from(Sha256::digest(cert.as_ref())[..].ct_eq(&self.pin))
    }
    fn verify_legacy(&self, der: &[u8], now: UnixTime) -> bool {
        let Some(leaf) = legacy_leaf(der) else {
            return false;
        };
        let Some(sig_id) = algorithm(der, true) else {
            return false;
        };
        if !valid_at(&leaf, now) {
            return false;
        }
        self.roots.iter().any(|root| {
            let Some(ca) = parse_cert(root) else {
                return false;
            };
            if !valid_at(&ca, now)
                || ca.subject().as_raw() != leaf.issuer().as_raw()
                || (ca.version() != X509Version::V1 && !ca.is_ca())
                || !ca
                    .key_usage()
                    .is_ok_and(|v| v.is_none_or(|ku| ku.value.key_cert_sign()))
            {
                return false;
            }
            let key = ca.public_key();
            let Some(key_id) = algorithm(key.raw, false) else {
                return false;
            };
            self.algorithms.all.iter().any(|alg| {
                alg.signature_alg_id().as_ref() == sig_id
                    && alg.public_key_alg_id().as_ref() == key_id
                    && alg
                        .verify_signature(
                            &key.subject_public_key.data,
                            leaf.tbs_certificate.as_ref(),
                            &leaf.signature_value.data,
                        )
                        .is_ok()
            })
        })
    }
}
impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsFailure> {
        if !self.pinned(end_entity) {
            return Err(CertificateError::ApplicationVerificationFailure.into());
        }
        match self.standard.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Err(TlsFailure::InvalidCertificate(_)) if self.verify_legacy(end_entity, now) => {
                Ok(ServerCertVerified::assertion())
            }
            result => result,
        }
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsFailure> {
        Err(PeerIncompatible::ServerTlsVersionIsDisabledByOurConfig.into())
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsFailure> {
        match crypto::verify_tls13_signature(message, cert, dss, &self.algorithms) {
            // WebPKI cannot parse v1 even for CertificateVerify. Verify the
            // actual handshake signature with that same pinned leaf's SPKI.
            Err(TlsFailure::InvalidCertificate(_)) if self.pinned(cert) => {
                let leaf = legacy_leaf(cert).ok_or(CertificateError::BadSignature)?;
                crypto::verify_tls13_signature_with_raw_key(
                    message,
                    &SubjectPublicKeyInfoDer::from(leaf.public_key().raw),
                    dss,
                    &self.algorithms,
                )
            }
            result => result,
        }
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[derive(Debug)]
struct StaticClientCert(Arc<rustls::sign::CertifiedKey>);
impl rustls::client::ResolvesClientCert for StaticClientCert {
    fn has_certs(&self) -> bool {
        true
    }
    fn resolve(
        &self,
        _hints: &[&[u8]],
        schemes: &[rustls::SignatureScheme],
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        self.0.key.choose_scheme(schemes)?;
        Some(self.0.clone())
    }
}

// rustls normally permits the server to omit CertificateRequest.
#[derive(Debug)]
struct RequiredClientAuth {
    inner: Arc<dyn rustls::client::ResolvesClientCert>,
    selected: AtomicBool,
}
impl rustls::client::ResolvesClientCert for RequiredClientAuth {
    fn has_certs(&self) -> bool {
        self.inner.has_certs()
    }
    fn resolve(
        &self,
        hints: &[&[u8]],
        schemes: &[rustls::SignatureScheme],
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        let key = self.inner.resolve(hints, schemes)?;
        key.key.choose_scheme(schemes)?;
        self.selected.store(true, Ordering::Relaxed);
        Some(key)
    }
}

pub struct Identity {
    config: ClientConfig,
}

impl Identity {
    /// Server trust anchors and client chain are separate inputs. Pin is SHA-256 of server leaf DER.
    pub fn from_pem(roots: &[u8], chain: &[u8], key: &[u8], pin: [u8; 32]) -> Result<Self> {
        let mut trust = RootCertStore::empty();
        let roots = CertificateDer::pem_slice_iter(roots)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::Identity)?;
        for cert in &roots {
            trust.add(cert.clone()).map_err(|_| Error::Identity)?;
        }
        let certs = CertificateDer::pem_slice_iter(chain)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::Identity)?;
        if trust.is_empty() || certs.len() < 2 {
            return Err(Error::Identity);
        }
        let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| Error::Identity)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let signing_key = provider
            .key_provider
            .load_private_key(key)
            .map_err(|_| Error::Identity)?;
        let certified = Arc::new(rustls::sign::CertifiedKey::new(certs, signing_key));
        let standard = WebPkiServerVerifier::builder_with_provider(trust.into(), provider.clone())
            .build()
            .map_err(|_| Error::Identity)?;
        let verifier = Arc::new(PinnedServerVerifier {
            pin,
            standard,
            roots,
            algorithms: provider.signature_verification_algorithms,
        });
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|_| Error::Identity)?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_cert_resolver(Arc::new(StaticClientCert(certified)));
        Ok(Self { config })
    }
    pub(super) fn connect<C: Control>(mut self, host: &str, socket: C) -> Result<Handshake<C>> {
        let name = ServerName::try_from(host.to_owned()).map_err(|_| Error::Identity)?;
        let auth = Arc::new(RequiredClientAuth {
            inner: self.config.client_auth_cert_resolver.clone(),
            selected: AtomicBool::new(false),
        });
        self.config.client_auth_cert_resolver = auth.clone();
        let conn = ClientConnection::new(self.config.into(), name).map_err(|_| Error::Identity)?;
        Ok(Handshake {
            stream: StreamOwned::new(conn, socket),
            auth,
        })
    }
}

pub(super) type Stream<C> = StreamOwned<ClientConnection, C>;
pub(super) struct Handshake<C: Control> {
    pub stream: Stream<C>,
    auth: Arc<RequiredClientAuth>,
}

impl<C: Control> MutualTls for Handshake<C> {
    fn poll_verified_tls13(&mut self, _: &str) -> std::result::Result<(), TlsError> {
        let end = Instant::now() + Duration::from_secs(1);
        let StreamOwned { conn, sock } = &mut self.stream;
        loop {
            while conn.wants_write() {
                conn.write_tls(sock).map_err(|_| TlsError::Handshake)?;
            }
            if !conn.is_handshaking() {
                return Ok(());
            }
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(TlsError::Timeout);
            }
            sock.timeout(remaining).map_err(|_| TlsError::Handshake)?;
            match conn.read_tls(sock) {
                Ok(0) => return Err(TlsError::Handshake),
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    return Err(TlsError::Timeout)
                }
                Err(_) => return Err(TlsError::Handshake),
            }
            conn.process_new_packets().map_err(|e| match e {
                rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
                    TlsError::CertificateInvalid
                }
                _ => TlsError::Handshake,
            })?;
            // Check before flushing the queued TLS 1.3 client authentication flight.
            if !conn.is_handshaking() && !self.auth.selected.load(Ordering::Relaxed) {
                return Err(TlsError::CertificateInvalid);
            }
        }
    }
}
