//! The self-signed certificate of `cert create`, and loading the one to serve with (ADR-0032).

use std::fs::{self, DirBuilder, File};
use std::io::{self, Read as _};
use std::net::IpAddr;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use sha2::{Digest as _, Sha256};
use time::{Duration, OffsetDateTime};
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{
    CryptoProvider, verify_tls12_signature, verify_tls13_signature,
};
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use tokio_rustls::rustls::version::{TLS12, TLS13};
use tokio_rustls::rustls::{
    self, CertificateError, ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
};

use crate::files::{sync_parent, write_temp};
use crate::settings::{Settings, TlsFiles};

// Some browsers refuse a certificate that is valid for more than 825 days.
const VALID_DAYS: i64 = 820;

/// Why a certificate was not created or cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// A name that cannot go into a certificate.
    #[error("`{0}` is not a host name or IP address (give it without a port)")]
    Host(String),
    /// Nothing is overwritten.
    #[error("{} exists already; remove it first to replace the certificate", .0.display())]
    Exists(PathBuf),
    /// A file operation failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The certificate could not be made.
    #[error("cannot create the certificate: {0}")]
    Generate(#[from] rcgen::Error),
    /// The key is not secret.
    #[error("{}: other users can access this key; run: chmod o= on it", .0.display())]
    KeyMode(PathBuf),
    /// Not the PEM file it should be.
    #[error("{}: no valid {what} in this PEM file", path.display())]
    Pem {
        /// The file.
        path: PathBuf,
        /// What was looked for.
        what: &'static str,
    },
    /// Certificate and key cannot be used together.
    #[error("{} cannot be used with the key {}: {source}", files.cert.display(), files.key.display())]
    Pair {
        /// The files.
        files: TlsFiles,
        /// The cause.
        source: rustls::Error,
    },
}

/// What `create` wrote.
#[derive(Debug)]
pub struct Created {
    /// Where the files are.
    pub files: TlsFiles,
    /// SHA-256 of the certificate, as browsers show it.
    pub fingerprint: String,
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> TlsError {
    |source| TlsError::Io {
        path: path.to_owned(),
        source,
    }
}

fn params(hosts: &[String], now: OffsetDateTime) -> Result<CertificateParams, TlsError> {
    let names = hosts
        .iter()
        .map(|host| {
            let name = host
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .unwrap_or(host);
            let dns = (1..=253).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
            if dns || name.parse::<IpAddr>().is_ok() {
                Ok(name.to_owned())
            } else {
                Err(TlsError::Host(host.clone()))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut params = CertificateParams::new(names)?;
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "heptgon-ui");
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    // A day back, for a browser whose clock is behind.
    params.not_before = now - Duration::days(1);
    params.not_after = params.not_before + Duration::days(VALID_DAYS);
    Ok(params)
}

/// Creates key and certificate at the paths of the settings, or under `<state_dir>/tls`.
///
/// # Errors
/// A host is not valid, a file exists already (then nothing is written), or writing fails.
pub fn create(settings: &Settings, hosts: &[String]) -> Result<Created, TlsError> {
    let params = params(hosts, OffsetDateTime::now_utc())?;
    let files = settings.tls.clone().unwrap_or_else(|| {
        let dir = settings.state_dir.join("tls");
        TlsFiles {
            cert: dir.join("cert.pem"),
            key: dir.join("key.pem"),
        }
    });
    for path in [&files.key, &files.cert] {
        match fs::symlink_metadata(path) {
            Ok(_) => return Err(TlsError::Exists(path.clone())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(path)(e)),
        }
    }
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let cert = params.self_signed(&key)?;
    for path in [&files.key, &files.cert] {
        if let Some(dir) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o750)
                .create(dir)
                .map_err(io_error(dir))?;
        }
    }
    write_new(&files.key, 0o600, key.serialize_pem().as_bytes())?;
    if let Err(e) = write_new(&files.cert, 0o644, cert.pem().as_bytes()) {
        let _ = fs::remove_file(&files.key);
        return Err(e);
    }
    let fingerprint = Sha256::digest(cert.der())
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    Ok(Created { files, fingerprint })
}

/// A warning from this many days before the certificate ends, as the gateway does for the others.
const WARN_DAYS: i64 = 30;

/// The whole days left of the certificate to serve with, when a warning is due (NFR-06). `None`
/// when there is time, or the file holds no certificate.
#[must_use]
pub fn expires_soon(cert: &Path, now: OffsetDateTime) -> Option<i64> {
    let ends = CertificateDer::pem_file_iter(cert)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|der| {
            let (_, parsed) = x509_parser::parse_x509_certificate(&der).ok()?;
            Some(parsed.validity().not_after.timestamp())
        })
        .min()?;
    let days = (ends - now.unix_timestamp()).div_euclid(86_400);
    (days < WARN_DAYS).then_some(days)
}

fn pem_error<E>(path: &Path, what: &'static str) -> impl FnOnce(E) -> TlsError {
    let path = path.to_owned();
    move |_| TlsError::Pem { path, what }
}

pub(crate) fn provider() -> Arc<CryptoProvider> {
    // Deliberate: ring needs no C build (ADR-0004). rustls marks it deprecated only because it
    // lacks post-quantum key exchange.
    #[allow(deprecated)]
    Arc::new(rustls::crypto::ring::default_provider())
}

/// For a connection to another server: the certificates of `ca_file`, else those of the system.
/// `None` if they cannot be used.
pub(crate) fn verifying(
    ca_file: Option<&std::path::Path>,
) -> Option<Arc<tokio_rustls::rustls::ClientConfig>> {
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    match ca_file {
        Some(path) => {
            for cert in CertificateDer::pem_file_iter(path).ok()? {
                roots.add(cert.ok()?).ok()?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    let config = tokio_rustls::rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Some(Arc::new(config))
}

fn read_chain(cert: &Path) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let text = fs::read(cert).map_err(io_error(cert))?;
    CertificateDer::pem_slice_iter(&text)
        .collect::<Result<_, _>>()
        .map_err(pem_error(cert, "certificate"))
}

/// Accepts exactly one certificate: the service of these settings, and no other.
#[derive(Debug)]
struct Only(CertificateDer<'static>, Arc<CryptoProvider>);

impl ServerCertVerifier for Only {
    fn verify_server_cert(
        &self,
        shown: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if *shown == self.0 {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.1.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.1.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}

/// For a client that accepts only the certificate of these files.
///
/// # Errors
/// The certificate file is missing or not valid.
pub fn client_config(files: &TlsFiles) -> Result<Arc<ClientConfig>, TlsError> {
    let own = read_chain(&files.cert)?.into_iter().next();
    let own = own.ok_or_else(|| pem_error(&files.cert, "certificate")(()))?;
    let provider = provider();
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&TLS13])
        .map_err(|source| TlsError::Pair {
            files: files.clone(),
            source,
        })?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Only(own, provider)))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Loads certificate and key for serving HTTP/1.1 over TLS 1.2 or 1.3.
///
/// # Errors
/// A file is missing or not valid, others can access the key, or the two do not belong together.
pub fn server_config(files: &TlsFiles) -> Result<Arc<ServerConfig>, TlsError> {
    let chain = read_chain(&files.cert)?;
    let mut file = File::open(&files.key).map_err(io_error(&files.key))?;
    if file.metadata().map_err(io_error(&files.key))?.mode() & 0o007 != 0 {
        return Err(TlsError::KeyMode(files.key.clone()));
    }
    let mut text = Vec::new();
    file.read_to_end(&mut text).map_err(io_error(&files.key))?;
    let key = PrivateKeyDer::from_pem_slice(&text).map_err(pem_error(&files.key, "private key"))?;

    let mut config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&TLS13, &TLS12])
        .and_then(|builder| builder.with_no_client_auth().with_single_cert(chain, key))
        .map_err(|source| TlsError::Pair {
            files: files.clone(),
            source,
        })?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

// A hard link, unlike a rename, fails when the name is taken.
fn write_new(path: &Path, mode: u32, bytes: &[u8]) -> Result<(), TlsError> {
    let temp = write_temp(path, mode, bytes).map_err(io_error(path))?;
    let linked = fs::hard_link(&temp, path);
    let _ = fs::remove_file(&temp);
    match linked {
        Ok(()) => sync_parent(path).map_err(io_error(path)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Err(TlsError::Exists(path.to_owned()))
        }
        Err(e) => Err(io_error(path)(e)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rcgen::SanType;

    #[test]
    fn a_warning_is_due_30_days_before_the_end() {
        let dir = std::env::temp_dir().join(format!("heptgon-ui-expiry-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let cert = dir.join("cert.pem");
        let now = OffsetDateTime::now_utc();
        let params = params(&["gw.example".to_owned()], now).unwrap();
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        fs::write(&cert, params.self_signed(&key).unwrap().pem()).unwrap();
        let ends = params.not_after;
        assert_eq!(expires_soon(&cert, now), None);
        assert_eq!(expires_soon(&cert, ends - Duration::days(31)), None);
        let soon = ends - Duration::days(10) - Duration::hours(1);
        assert_eq!(expires_soon(&cert, soon), Some(10));
        assert_eq!(expires_soon(&cert, ends + Duration::days(2)), Some(-2));
        assert_eq!(expires_soon(&dir.join("none.pem"), now), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_server_certificate_for_the_hosts_valid_820_days() {
        let now = OffsetDateTime::now_utc();
        let hosts = ["gw.example", "10.0.0.5", "[::1]"].map(String::from);
        let p = params(&hosts, now).unwrap();
        assert_eq!(
            p.subject_alt_names,
            [
                SanType::DnsName("gw.example".try_into().unwrap()),
                SanType::IpAddress("10.0.0.5".parse().unwrap()),
                SanType::IpAddress("::1".parse().unwrap()),
            ]
        );
        assert_eq!(p.is_ca, IsCa::ExplicitNoCa);
        assert_eq!(p.extended_key_usages, [ExtendedKeyUsagePurpose::ServerAuth]);
        assert_eq!(p.not_after - p.not_before, Duration::days(820));
        assert!(p.not_before < now && now < p.not_after);
    }
}
