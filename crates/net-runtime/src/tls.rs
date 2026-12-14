use crate::{Error, Result};
use core_transport::sbc::{MutualTls, TlsError};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer, ServerName},
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
};
use sha2::{Digest, Sha256};
use std::{
    io,
    net::TcpStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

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
    pin: [u8; 32],
}

impl Identity {
    /// Server trust anchors and client chain are separate inputs. Pin is SHA-256 of server leaf DER.
    pub fn from_pem(roots: &[u8], chain: &[u8], key: &[u8], pin: [u8; 32]) -> Result<Self> {
        let mut trust = RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(roots) {
            trust
                .add(cert.map_err(|_| Error::Identity)?)
                .map_err(|_| Error::Identity)?;
        }
        let certs = CertificateDer::pem_slice_iter(chain)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::Identity)?;
        if trust.is_empty() || certs.len() < 2 {
            return Err(Error::Identity);
        }
        let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| Error::Identity)?;
        let config = ClientConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| Error::Identity)?
        .with_root_certificates(trust)
        .with_client_auth_cert(certs, key)
        .map_err(|_| Error::Identity)?;
        Ok(Self { config, pin })
    }
    pub(super) fn connect(mut self, host: &str, socket: TcpStream) -> Result<Handshake> {
        let name = ServerName::try_from(host.to_owned()).map_err(|_| Error::Identity)?;
        let auth = Arc::new(RequiredClientAuth {
            inner: self.config.client_auth_cert_resolver.clone(),
            selected: AtomicBool::new(false),
        });
        self.config.client_auth_cert_resolver = auth.clone();
        let conn = ClientConnection::new(self.config.into(), name).map_err(|_| Error::Identity)?;
        Ok(Handshake {
            stream: StreamOwned::new(conn, socket),
            pin: self.pin,
            auth,
        })
    }
}

pub(super) type Stream = StreamOwned<ClientConnection, TcpStream>;
pub(super) struct Handshake {
    pub stream: Stream,
    auth: Arc<RequiredClientAuth>,
    pin: [u8; 32],
}

impl MutualTls for Handshake {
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
            sock.set_read_timeout(Some(remaining))
                .map_err(|_| TlsError::Handshake)?;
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
            if !conn.is_handshaking() {
                let leaf = conn
                    .peer_certificates()
                    .and_then(|c| c.first())
                    .ok_or(TlsError::CertificateInvalid)?;
                if Sha256::digest(leaf.as_ref())[..] != self.pin
                    || !self.auth.selected.load(Ordering::Relaxed)
                {
                    return Err(TlsError::CertificateInvalid);
                }
            }
        }
    }
}
