//! The self-signed certificate of `cert create` (ADR-0032).

use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use sha2::{Digest as _, Sha256};
use time::{Duration, OffsetDateTime};

use crate::files::{Owner, sync_parent};
use crate::settings::{Settings, TlsFiles};

// Some browsers refuse a certificate that is valid for more than 825 days.
const VALID_DAYS: i64 = 820;

/// Why no certificate was created.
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
    let owner = Owner::of(&settings.state_dir).map_err(io_error(&settings.state_dir))?;
    let files = match &settings.tls {
        Some(files) => files.clone(),
        None => {
            let dir = settings.state_dir.join("tls");
            // The service user owns `state_dir`: a link there must not lead root elsewhere.
            if dir.is_symlink() {
                return Err(io_error(&dir)(io::ErrorKind::NotADirectory.into()));
            }
            TlsFiles {
                cert: dir.join("cert.pem"),
                key: dir.join("key.pem"),
            }
        }
    };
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
            owner.create_dir(dir).map_err(io_error(dir))?;
        }
    }
    write_new(owner, &files.key, 0o600, key.serialize_pem().as_bytes())?;
    if let Err(e) = write_new(owner, &files.cert, 0o644, cert.pem().as_bytes()) {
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

// A hard link, unlike a rename, fails when the name is taken.
fn write_new(owner: Owner, path: &Path, mode: u32, bytes: &[u8]) -> Result<(), TlsError> {
    let temp = owner
        .write_temp(path, mode, bytes)
        .map_err(io_error(path))?;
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
