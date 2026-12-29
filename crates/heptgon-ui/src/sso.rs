//! Sign-in with the accounts of a directory (ADR-0051).
//!
//! A person the users file does not name signs in by an LDAP bind as that person. The groups of
//! their entry decide the role; someone in none of the listed groups is refused. No service
//! account is used and no directory password is stored.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use crate::users::Role;
use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, Scope, SearchEntry, dn_escape, ldap_escape};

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

/// `true` for a name of the directory or of the `OpenID` provider, which no local account can have.
#[must_use]
pub fn is_external(user: &str) -> bool {
    user.starts_with("ldap:") || user.starts_with("oidc:")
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

fn unavailable(e: &ldap3::LdapError) -> SsoError {
    SsoError::Unavailable(e.to_string())
}

/// `true` if the entry is the one of the account that bound as `bound`: otherwise the filter
/// could give the groups of another person to whoever knows the own password.
fn same_account(bound: &str, user: &str, dn: &str, attrs: &HashMap<String, Vec<String>>) -> bool {
    // A distinguished name: the entry itself. `user` holds no character that is escaped in one.
    if bound.contains('=') {
        let plain = |dn: &str| {
            let parts = dn.split(',').map(|part| {
                let (name, value) = part.split_once('=').unwrap_or((part, ""));
                format!("{}={}", name.trim(), value.trim())
            });
            parts.collect::<Vec<_>>().join(",").to_lowercase()
        };
        return plain(bound) == plain(dn);
    }
    let holds = |wanted: &str, value: &str| {
        attrs
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .any(|(_, values)| values.iter().any(|v| v.eq_ignore_ascii_case(value)))
    };
    // Active Directory: `name@domain` or `DOMAIN\name`.
    let account = user.split('@').next().unwrap_or(user);
    holds("userPrincipalName", bound) || holds("sAMAccountName", account)
}

async fn groups(
    ldap: &mut Ldap,
    settings: &LdapSettings,
    user: &str,
    bound: &str,
) -> Result<Vec<String>, SsoError> {
    let filter = settings.user_filter.replace(PLACE, &ldap_escape(user));
    let base = settings.search_base.replace(PLACE, &dn_escape(user));
    let (mut entries, _) = ldap
        .with_timeout(WAIT)
        .search(
            &base,
            Scope::Subtree,
            &filter,
            vec![
                settings.group_attribute.as_str(),
                "userPrincipalName",
                "sAMAccountName",
            ],
        )
        .await
        .and_then(ldap3::SearchResult::success)
        .map_err(|e| unavailable(&e))?;
    // Two entries for one name would let the groups of another person count.
    let (Some(entry), true) = (entries.pop(), entries.is_empty()) else {
        // Said to the operator only: the answer would tell that the password was right.
        tracing::warn!("user_filter must find exactly one entry");
        return Err(SsoError::NoRole);
    };
    let entry = SearchEntry::construct(entry);
    if !same_account(bound, user, &entry.dn, &entry.attrs) {
        tracing::warn!("user_filter found another entry than the account that signed in");
        return Err(SsoError::NoRole);
    }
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
    if let Some(path) = &settings.ca_file {
        let config = crate::tls::verifying(Some(path)).ok_or_else(|| {
            SsoError::Unavailable("ca_file is not a readable PEM certificate file".into())
        })?;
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
    // operationsError, busy, unavailable and other are about the server. Every other refusal is
    // about the account and counts as a failed attempt, whatever the directory says about it.
    if matches!(bound.rc, 1 | 51 | 52 | 80) {
        bound.success().map_err(|e| unavailable(&e))?;
    } else if bound.rc != 0 {
        return Err(SsoError::Refused);
    }
    let found = groups(&mut ldap, settings, user, &name).await;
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

    #[test]
    fn only_the_entry_of_the_account_that_signed_in_gives_a_role() {
        let attrs =
            |name: &str, value: &str| HashMap::from([(name.to_owned(), vec![value.to_owned()])]);
        let none = HashMap::new();
        let same = |bound, dn, attrs: &HashMap<_, _>| same_account(bound, "jane", dn, attrs);
        assert!(same("uid=jane,dc=x", "UID=jane, DC=x", &none));
        assert!(!same("uid=jane,dc=x", "uid=boss,dc=x", &none));
        let upn = attrs("userPrincipalName", "Jane@Plant.example");
        assert!(same("jane@plant.example", "cn=J,dc=x", &upn));
        let sam = attrs("sAMAccountName", "Jane");
        assert!(same("jane@other.example", "cn=J,dc=x", &sam));
        assert!(same("PLANT\\jane", "cn=J,dc=x", &sam));
        for bound in ["jane@plant.example", "PLANT\\jane", "jane"] {
            assert!(!same(
                bound,
                "cn=Boss,dc=x",
                &attrs("sAMAccountName", "boss")
            ));
            assert!(!same(bound, "cn=Boss,dc=x", &none));
        }
    }

    #[tokio::test]
    async fn an_empty_password_is_refused_without_asking() {
        assert_eq!(
            sign_in(&settings(), "jane", "").await,
            Err(SsoError::Refused)
        );
    }
}
