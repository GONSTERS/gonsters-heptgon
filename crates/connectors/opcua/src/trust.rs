//! Certificates and keys: loaded from bytes the daemon read at start, held in memory only.

use std::fmt;

use opcua::crypto::{CertificateValidationContext, CertificateValidator, PrivateKey, X509};
use opcua::types::{Error, StatusCode};

/// Secret bytes or text that never print.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Vec<u8>);

impl Secret {
    /// Wraps secret bytes.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(crate) fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// A certificate given as PEM or DER.
pub(crate) fn parse_certificate(bytes: &[u8]) -> Result<X509, String> {
    let pem = bytes.windows(10).any(|w| w == b"-----BEGIN");
    let parsed = if pem {
        X509::from_pem(bytes)
    } else {
        X509::from_der(bytes)
    };
    parsed.map_err(|_| "not a valid X.509 certificate (PEM or DER)".to_owned())
}

pub(crate) fn parse_private_key(bytes: &[u8]) -> Result<PrivateKey, String> {
    PrivateKey::from_pem(bytes)
        .map_err(|_| "not a valid unencrypted PEM RSA private key".to_owned())
}

/// Trusts exactly the certificates in the trust store, by SHA-256 fingerprint, and checks the
/// validity period, the host name and the application URI of the certificate it is shown. A
/// certificate that is not in the store is refused, so a wrong or unknown server fails closed.
pub(crate) struct Pinned {
    fingerprints: Vec<[u8; 32]>,
}

impl Pinned {
    pub(crate) fn new(trusted: &[X509]) -> Self {
        Self {
            fingerprints: trusted.iter().map(X509::sha256_fingerprint).collect(),
        }
    }
}

impl CertificateValidator for Pinned {
    fn validate(
        &self,
        certificate: &X509,
        context: &CertificateValidationContext<'_>,
    ) -> Result<(), Error> {
        if !self
            .fingerprints
            .contains(&certificate.sha256_fingerprint())
        {
            return Err(Error::new(
                StatusCode::BadCertificateUntrusted,
                "the certificate is not in the trust store",
            ));
        }
        certificate.is_time_valid(&opcua::types::DateTime::now().as_chrono())?;
        if let Some(host) = context.hostname {
            certificate.is_hostname_valid(host)?;
        }
        if let Some(uri) = context.application_uri {
            certificate.is_application_uri_valid(uri)?;
        }
        Ok(())
    }
}
