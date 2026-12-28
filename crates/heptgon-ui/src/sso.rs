//! Sign-in with the accounts of a directory (ADR-0051).
//!
//! A person the users file does not name signs in by an LDAP bind as that person. The groups of
//! their entry decide the role; someone in none of the listed groups is refused. No service
//! account is used and no directory password is stored.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, Scope, SearchEntry, dn_escape, ldap_escape};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;

use crate::users::Role;

const WAIT: Duration = Duration::from_secs(10);
/// The sign-in name in `user_dn` and `user_filter`.
const PLACE: &str = "{user}";

/// `sso.ldap` of the settings file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LdapSettings {
    /// `ldaps://host[:port]`, or `ldap://host[:port]` with `starttls` or on this machine.
    pub url: String,
    /// Upgrade an `ldap://` connection to TLS before anything is sent.
    pub starttls: bool,
    /// PEM certificates that verify the server; `None` for the system's.
    pub ca_file: Option<PathBuf>,
    /// The name to bind with, for example `uid={user},ou=people,dc=example` or `{user}@example`.
    pub user_dn: String,
    /// Where the entry of the person is searched. With `{user}` it can be that entry itself, for a
    /// server that lets people read only their own.
    pub search_base: String,
    /// The filter that finds it, for example `(uid={user})`.
    pub user_filter: String,
    /// The attribute of the entry that names its groups.
    pub group_attribute: String,
    /// Groups whose members are Engineers.
    pub engineers: Vec<String>,
    /// Groups whose members are Viewers.
    pub viewers: Vec<String>,
}

/// Why nobody was signed in. Never holds a password.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SsoError {
    /// The directory does not accept the name and password.
    #[error("the directory refuses the name and password")]
    Refused,
    /// The person is in none of the groups that give a role.
    #[error("the person is in no group that may sign in")]
    NoRole,
    /// The directory cannot be asked.
    #[error("the directory cannot be used: {0}")]
    Unavailable(String),
}

/// The name of a directory account as it is used in sessions and the audit, or `None` if the
/// text cannot be a sign-in name. The prefix keeps it apart from every local name, which cannot
/// hold a `:`.
#[must_use]
pub fn account_name(typed: &str) -> Option<String> {
    let ok = (1..=64).contains(&typed.len())
        && typed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'));
    ok.then(|| format!("ldap:{}", typed.to_ascii_lowercase()))
}

/// `true` for a name that [`account_name`] made.
#[must_use]
pub fn is_directory(user: &str) -> bool {
    user.starts_with("ldap:")
}

fn role_of(settings: &LdapSettings, groups: &[String]) -> Option<Role> {
    // Distinguished names compare without case.
    let member = |listed: &[String]| {
        listed
            .iter()
            .any(|l| groups.iter().any(|g| g.eq_ignore_ascii_case(l)))
    };
    if member(&settings.engineers) {
        Some(Role::Engineer)
    } else {
        member(&settings.viewers).then_some(Role::Viewer)
    }
}

fn tls_config(settings: &LdapSettings) -> Result<Option<Arc<rustls::ClientConfig>>, SsoError> {
    let Some(path) = &settings.ca_file else {
        return Ok(None);
    };
    let bad = || SsoError::Unavailable("ca_file is not a readable PEM certificate file".into());
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(path).map_err(|_| bad())? {
        roots.add(cert.map_err(|_| bad())?).map_err(|_| bad())?;
    }
    let config = rustls::ClientConfig::builder_with_provider(crate::tls::provider())
        .with_safe_default_protocol_versions()
        .map_err(|_| bad())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Some(Arc::new(config)))
}

fn unavailable(e: &ldap3::LdapError) -> SsoError {
    SsoError::Unavailable(e.to_string())
}

async fn groups(
    ldap: &mut Ldap,
    settings: &LdapSettings,
    user: &str,
) -> Result<Vec<String>, SsoError> {
    let filter = settings.user_filter.replace(PLACE, &ldap_escape(user));
    let base = settings.search_base.replace(PLACE, &dn_escape(user));
    let (mut entries, _) = ldap
        .with_timeout(WAIT)
        .search(
            &base,
            Scope::Subtree,
            &filter,
            vec![settings.group_attribute.as_str()],
        )
        .await
        .and_then(ldap3::SearchResult::success)
        .map_err(|e| unavailable(&e))?;
    // Two entries for one name would let the groups of another person count.
    let (Some(entry), true) = (entries.pop(), entries.is_empty()) else {
        return Err(SsoError::Unavailable(
            "user_filter must find exactly one entry".into(),
        ));
    };
    let entry = SearchEntry::construct(entry);
    Ok(entry
        .attrs
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&settings.group_attribute))
        .map(|(_, values)| values)
        .unwrap_or_default())
}

/// Binds as the person and reads their role.
///
/// # Errors
/// Why nobody may be signed in.
pub async fn sign_in(
    settings: &LdapSettings,
    user: &str,
    password: &str,
) -> Result<Role, SsoError> {
    // A bind with a name and no password succeeds on many servers without proving anything.
    if password.is_empty() || account_name(user).is_none() {
        return Err(SsoError::Refused);
    }
    let mut conn = LdapConnSettings::new()
        .set_conn_timeout(WAIT)
        .set_starttls(settings.starttls);
    if let Some(config) = tls_config(settings)? {
        conn = conn.set_config(config);
    }
    let (driver, mut ldap) = LdapConnAsync::with_settings(conn, &settings.url)
        .await
        .map_err(|e| unavailable(&e))?;
    tokio::spawn(async move {
        if let Err(e) = driver.drive().await {
            tracing::debug!("LDAP connection ended: {e}");
        }
    });
    let name = settings.user_dn.replace(PLACE, &dn_escape(user));
    let bound = ldap
        .with_timeout(WAIT)
        .simple_bind(&name, password)
        .await
        .map_err(|e| unavailable(&e))?;
    // 49 is invalidCredentials.
    if bound.rc == 49 {
        return Err(SsoError::Refused);
    }
    bound.success().map_err(|e| unavailable(&e))?;
    let found = groups(&mut ldap, settings, user).await;
    // The answer is already there; a failed goodbye changes nothing.
    let _ = ldap.unbind().await;
    role_of(settings, &found?).ok_or(SsoError::NoRole)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn settings() -> LdapSettings {
        LdapSettings {
            url: "ldap://127.0.0.1:1".into(),
            starttls: false,
            ca_file: None,
            user_dn: "uid={user},dc=x".into(),
            search_base: "dc=x".into(),
            user_filter: "(uid={user})".into(),
            group_attribute: "memberOf".into(),
            engineers: vec!["cn=eng,dc=x".into()],
            viewers: vec!["cn=view,dc=x".into()],
        }
    }

    #[test]
    fn engineer_wins_and_no_listed_group_means_no_role() {
        let role = |groups: &[&str]| {
            role_of(
                &settings(),
                &groups.iter().map(|g| (*g).to_owned()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(role(&["CN=Eng,DC=x", "cn=view,dc=x"]), Some(Role::Engineer));
        assert_eq!(role(&["cn=view,dc=x"]), Some(Role::Viewer));
        assert_eq!(role(&["cn=other,dc=x"]), None);
        assert_eq!(role(&[]), None);
    }

    #[test]
    fn an_account_name_cannot_be_a_local_name_or_reach_the_filter_as_syntax() {
        assert_eq!(
            account_name("Jane@Plant.example").unwrap(),
            "ldap:jane@plant.example"
        );
        for bad in [
            "",
            "a b",
            "a*",
            "a)(uid=*",
            "a,dc=x",
            "a\\b",
            &"a".repeat(65),
        ] {
            assert!(account_name(bad).is_none(), "{bad}");
        }
        assert!(crate::users::check_name("ldap:jane").is_err());
    }

    #[tokio::test]
    async fn an_empty_password_is_refused_without_asking() {
        assert_eq!(
            sign_in(&settings(), "jane", "").await,
            Err(SsoError::Refused)
        );
    }
}
