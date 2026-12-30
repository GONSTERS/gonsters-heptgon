//! The settings file of the UI service.

use std::ffi::OsString;
use std::fs::File;
use std::io::Read as _;
use std::net::SocketAddr;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::fleet::FleetSettings;
use crate::oidc::{CALLBACK_PATH, OidcSettings};
use crate::sso::LdapSettings;

/// Where the settings are read from without `--config`.
pub const DEFAULT_PATH: &str = "/etc/heptgon-ui/heptgon-ui.yaml";

const MAX_BYTES: u64 = 64 * 1024;

/// Validated settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Address the UI is served on.
    pub listen: SocketAddr,
    /// Accepted `Host` header values, without port.
    pub hosts: Vec<String>,
    /// Certificate and key. Always present when `listen` is not loopback.
    pub tls: Option<TlsFiles>,
    /// Loopback address of the daemon's API.
    pub api: SocketAddr,
    /// File that holds the API token.
    pub token_file: PathBuf,
    /// Directory of the users file and the generated certificate.
    pub state_dir: PathBuf,
    /// `state_dir` is not in the file but came from `$STATE_DIRECTORY`.
    pub state_dir_from_env: bool,
    /// Config file of the daemon, the one `setup` hands to this service.
    pub config_file: PathBuf,
    /// `mcp.enabled`: AI agents may use `/mcp`. Off unless the file says so.
    pub mcp_enabled: bool,
    /// Where `update.check` asks for the latest release. `None`, the default: nothing is asked.
    pub update_url: Option<String>,
    /// `fleet`: the broker whose gateway status topics are read. `None`: off.
    pub fleet: Option<FleetSettings>,
    /// `sso.ldap`: the accounts of a directory may sign in too. `None`: local accounts only.
    pub ldap: Option<LdapSettings>,
    /// `sso.oidc`: sign-in through an `OpenID` provider. `None`: not offered.
    pub oidc: Option<OidcSettings>,
}

/// Paths of the certificate and its key, both PEM.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsFiles {
    /// Certificate file.
    pub cert: PathBuf,
    /// Private key file.
    pub key: PathBuf,
}

/// The settings file cannot be used.
#[derive(Debug, thiserror::Error)]
#[error("{}: {message}", file.display())]
pub struct SettingsError {
    file: PathBuf,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: Option<String>,
    hosts: Option<Vec<String>>,
    tls: Option<TlsFiles>,
    api: Option<String>,
    token_file: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    config_file: Option<PathBuf>,
    mcp: Option<Mcp>,
    update: Option<Update>,
    fleet: Option<Fleet>,
    sso: Option<Sso>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sso {
    ldap: Option<Ldap>,
    oidc: Option<OidcRaw>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OidcRaw {
    issuer: String,
    client_id: String,
    client_secret_file: Option<PathBuf>,
    redirect_url: String,
    ca_file: Option<PathBuf>,
    scopes: Option<Vec<String>>,
    user_claim: Option<String>,
    role_claim: Option<String>,
    #[serde(default)]
    engineers: Vec<String>,
    #[serde(default)]
    viewers: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ldap {
    url: String,
    #[serde(default)]
    starttls: bool,
    ca_file: Option<PathBuf>,
    user_dn: String,
    search_base: String,
    user_filter: String,
    group_attribute: Option<String>,
    #[serde(default)]
    engineers: Vec<String>,
    #[serde(default)]
    viewers: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fleet {
    url: String,
    username: Option<String>,
    password_file: Option<PathBuf>,
    ca_file: Option<PathBuf>,
    topic_roots: Option<Vec<String>>,
    allow_password_without_tls: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    #[serde(default)]
    check: bool,
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mcp {
    #[serde(default)]
    enabled: bool,
}

impl Settings {
    /// Reads and checks a settings file. The TLS files need not exist yet.
    ///
    /// # Errors
    /// The file cannot be read, is not valid, or asks for something unsafe.
    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        Self::from_file(path, |_| Ok(()))
    }

    /// As [`Self::load`], for a caller that acts as root on what the file says: only `root` may
    /// own it and nobody else may write it. The same open file is checked and read.
    ///
    /// # Errors
    /// As [`Self::load`], or somebody else can change the file.
    pub fn load_trusted(path: &Path, root: u32) -> Result<Self, SettingsError> {
        Self::from_file(path, |file| {
            let meta = file.metadata().map_err(|e| format!("cannot read: {e}"))?;
            if meta.uid() != root || meta.mode() & 0o022 != 0 {
                return Err("only root may own and write the settings for setup; run: \
                     sudo chown root:heptgon-ui <file> && sudo chmod 0640 <file>"
                    .into());
            }
            Ok(())
        })
    }

    fn from_file(
        path: &Path,
        check: impl FnOnce(&File) -> Result<(), String>,
    ) -> Result<Self, SettingsError> {
        File::open(path)
            .map_err(|e| format!("cannot read: {e}"))
            .and_then(|file| {
                check(&file)?;
                read(file)
            })
            .and_then(|text| parse(&text, std::env::var_os("STATE_DIRECTORY")))
            .map_err(|message| SettingsError {
                file: path.to_owned(),
                message,
            })
    }
}

fn read(file: File) -> Result<String, String> {
    let mut text = String::new();
    file.take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("cannot read: {e}"))?;
    if text.len() as u64 > MAX_BYTES {
        return Err(format!("file is larger than {MAX_BYTES} bytes"));
    }
    Ok(text)
}

fn address(key: &str, value: Option<&str>, default: u16) -> Result<SocketAddr, String> {
    value.map_or(Ok(SocketAddr::from(([127, 0, 0, 1], default))), |v| {
        v.parse().map_err(|_| {
            format!("`{key}`: expected an IP address and port, like 127.0.0.1:{default}")
        })
    })
}

fn absolute(key: &str, path: PathBuf) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("`{key}`: expected an absolute path"))
    }
}

fn ldap(raw: Ldap) -> Result<LdapSettings, String> {
    let bad = "`sso.ldap.url`: expected `ldaps://host[:port]` or `ldap://host[:port]`";
    let url: axum::http::Uri = raw.url.parse().map_err(|_| bad)?;
    let authority = url.authority().ok_or(bad)?;
    if authority.as_str().contains('@') || !matches!(url.path(), "" | "/") || url.query().is_some()
    {
        return Err(bad.into());
    }
    let loopback = matches!(authority.host(), "localhost" | "127.0.0.1" | "[::1]");
    match url.scheme_str() {
        Some("ldaps") if !raw.starttls => {}
        Some("ldaps") => return Err("`sso.ldap.starttls` belongs to an `ldap://` URL".into()),
        Some("ldap") if raw.starttls || loopback => {}
        Some("ldap") => {
            return Err(
                "`sso.ldap`: a password goes over the network only with TLS: use `ldaps://` or \
                 `starttls: true`"
                    .into(),
            );
        }
        _ => return Err(bad.into()),
    }
    for (key, value) in [("user_dn", &raw.user_dn), ("user_filter", &raw.user_filter)] {
        if !value.contains("{user}") {
            return Err(format!("`sso.ldap.{key}` must hold {{user}}"));
        }
    }
    if raw.search_base.is_empty() {
        return Err("`sso.ldap.search_base` is empty".into());
    }
    if raw.engineers.is_empty() && raw.viewers.is_empty() {
        return Err("`sso.ldap`: list the groups under `engineers` or `viewers`".into());
    }
    Ok(LdapSettings {
        url: raw.url,
        starttls: raw.starttls,
        ca_file: raw
            .ca_file
            .map(|p| absolute("sso.ldap.ca_file", p))
            .transpose()?,
        user_dn: raw.user_dn,
        search_base: raw.search_base,
        user_filter: raw.user_filter,
        group_attribute: raw.group_attribute.unwrap_or_else(|| "memberOf".into()),
        engineers: raw.engineers,
        viewers: raw.viewers,
    })
}

fn oidc(raw: OidcRaw, hosts: &[String]) -> Result<OidcSettings, String> {
    for (key, value) in [("issuer", &raw.issuer), ("redirect_url", &raw.redirect_url)] {
        if !crate::update::usable(value) || value.contains(['@', '#', '?']) {
            return Err(format!(
                "`sso.oidc.{key}`: expected `https://...`, or `http://` on this machine"
            ));
        }
    }
    let redirect: axum::http::Uri = raw
        .redirect_url
        .parse()
        .map_err(|_| "`sso.oidc.redirect_url`: not an address")?;
    let host = redirect.host().unwrap_or_default();
    if redirect.path() != CALLBACK_PATH || !hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        return Err(format!(
            "`sso.oidc.redirect_url`: a name of `hosts`, then `{CALLBACK_PATH}`"
        ));
    }
    if raw.client_id.is_empty() {
        return Err("`sso.oidc.client_id` is empty".into());
    }
    if raw.engineers.is_empty() && raw.viewers.is_empty() {
        return Err("`sso.oidc`: list the values under `engineers` or `viewers`".into());
    }
    let scopes = raw
        .scopes
        .unwrap_or_else(|| vec!["openid".into(), "profile".into()]);
    if !scopes.iter().any(|s| s == "openid") {
        return Err("`sso.oidc.scopes` must list `openid`".into());
    }
    let file = |key: &str, path: Option<PathBuf>| path.map(|p| absolute(key, p)).transpose();
    Ok(OidcSettings {
        client_secret_file: file("sso.oidc.client_secret_file", raw.client_secret_file)?,
        ca_file: file("sso.oidc.ca_file", raw.ca_file)?,
        issuer: raw.issuer,
        client_id: raw.client_id,
        redirect_url: raw.redirect_url,
        scopes,
        user_claim: raw
            .user_claim
            .unwrap_or_else(|| "preferred_username".into()),
        role_claim: raw.role_claim.unwrap_or_else(|| "groups".into()),
        engineers: raw.engineers,
        viewers: raw.viewers,
    })
}

fn fleet(raw: Fleet) -> Result<FleetSettings, String> {
    let bad = "`fleet.url`: expected `mqtt://host[:port]` or `mqtts://host[:port]`";
    let url: axum::http::Uri = raw.url.parse().map_err(|_| bad)?;
    let tls = match url.scheme_str() {
        Some("mqtt") => false,
        Some("mqtts") => true,
        _ => return Err(bad.into()),
    };
    // A password in the address would be in this file and in messages about it.
    let authority = url.authority().ok_or(bad)?;
    if authority.as_str().contains('@') || !matches!(url.path(), "" | "/") {
        return Err(bad.into());
    }
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let file = |key, path: Option<PathBuf>| path.map(|p| absolute(key, p)).transpose();
    let roots = raw.topic_roots.unwrap_or_else(|| vec!["+/+".into()]);
    let two_levels = |root: &String| {
        let levels: Vec<&str> = root.split('/').collect();
        levels.len() == 2
            && levels
                .iter()
                .all(|l| *l == "+" || !l.is_empty() && !l.contains(['+', '#']))
    };
    if roots.is_empty() || !roots.iter().all(two_levels) {
        return Err("`fleet.topic_roots`: each is `enterprise/site`; `+` stands for any".into());
    }
    if raw.password_file.is_some() && raw.username.is_none() {
        return Err("`fleet.password_file` needs `fleet.username`".into());
    }
    if raw.password_file.is_some()
        && !tls
        && !heptgon_config::model::is_this_host(host)
        && raw.allow_password_without_tls != Some(true)
    {
        return Err(
            "`fleet.url`: the MQTT password would go over the network without TLS; use \
                    mqtts://, or set `fleet.allow_password_without_tls: true`"
                .into(),
        );
    }
    Ok(FleetSettings {
        host: host.to_owned(),
        port: authority
            .port_u16()
            .unwrap_or(if tls { 8883 } else { 1883 }),
        tls,
        ca_file: file("fleet.ca_file", raw.ca_file)?,
        username: raw.username,
        password_file: file("fleet.password_file", raw.password_file)?,
        roots,
    })
}

fn parse(text: &str, state_env: Option<OsString>) -> Result<Settings, String> {
    let raw: Raw = serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
    let listen = address("listen", raw.listen.as_deref(), 8443)?;
    let api = address("api", raw.api.as_deref(), 8080)?;
    if !api.ip().is_loopback() {
        return Err("`api`: the daemon's API is reached on a loopback address only".into());
    }
    let tls = match raw.tls {
        Some(t) => Some(TlsFiles {
            cert: absolute("tls.cert", t.cert)?,
            key: absolute("tls.key", t.key)?,
        }),
        None => None,
    };
    let loopback = listen.ip().is_loopback();
    if !loopback && tls.is_none() {
        return Err(
            "`listen` is not a loopback address, so `tls` is required: set `tls.cert` and \
             `tls.key`, then run `heptgon-ui cert create`"
                .into(),
        );
    }
    let hosts = match raw.hosts {
        Some(h) if !h.is_empty() => h,
        None if loopback => ["localhost", "127.0.0.1", "[::1]"].map(String::from).into(),
        _ => return Err("`hosts`: list the names browsers use to reach this service".into()),
    };
    let state_dir_from_env = raw.state_dir.is_none();
    let state_dir = match raw.state_dir {
        Some(dir) => absolute("state_dir", dir)?,
        // systemd separates several directories with colons.
        None => match state_env
            .as_ref()
            .and_then(|v| v.to_str())
            .and_then(|v| v.split(':').next())
            .filter(|v| !v.is_empty())
        {
            Some(dir) => absolute("state_dir", dir.into())?,
            None => return Err("`state_dir` is not set and $STATE_DIRECTORY is empty".into()),
        },
    };
    let token_file = raw
        .token_file
        .unwrap_or_else(|| "/run/heptgon/ui-token".into());
    let config_file = raw
        .config_file
        .unwrap_or_else(|| "/etc/heptgon/heptgon.yaml".into());
    let update_url = match raw.update {
        Some(update) if update.check => {
            let url = update
                .url
                .unwrap_or_else(|| crate::update::DEFAULT_URL.into());
            if !crate::update::usable(&url) {
                return Err("`update.url`: an `https` address is required".into());
            }
            Some(url)
        }
        _ => None,
    };
    let (ldap, openid) = match raw.sso {
        None => (None, None),
        Some(Sso {
            ldap: None,
            oidc: None,
        }) => return Err("`sso`: expected `ldap` or `oidc`".into()),
        Some(sso) => (
            sso.ldap.map(ldap).transpose()?,
            sso.oidc.map(|raw| oidc(raw, &hosts)).transpose()?,
        ),
    };
    Ok(Settings {
        listen,
        hosts,
        tls,
        api,
        token_file: absolute("token_file", token_file)?,
        state_dir,
        state_dir_from_env,
        config_file: absolute("config_file", config_file)?,
        mcp_enabled: raw.mcp.is_some_and(|mcp| mcp.enabled),
        update_url,
        fleet: raw.fleet.map(fleet).transpose()?,
        ldap,
        oidc: openid,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let s = parse("state_dir: /s\n", Some("/other".into())).unwrap();
        assert_eq!(s.listen, "127.0.0.1:8443".parse().unwrap());
        assert_eq!(s.api, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(s.hosts, ["localhost", "127.0.0.1", "[::1]"]);
        assert_eq!(s.token_file, Path::new("/run/heptgon/ui-token"));
        assert_eq!(s.state_dir, Path::new("/s"));
        assert!(!s.state_dir_from_env);
        assert_eq!(s.tls, None);
        assert_eq!(s.config_file, Path::new("/etc/heptgon/heptgon.yaml"));
    }

    #[test]
    fn mcp_is_off_unless_it_is_turned_on() {
        let enabled = |more: &str| {
            let text = format!("state_dir: /s\n{more}");
            parse(&text, None).map(|s| s.mcp_enabled)
        };
        for off in ["", "mcp: {}\n", "mcp: { enabled: false }\n"] {
            assert_eq!(enabled(off), Ok(false), "{off}");
        }
        assert_eq!(enabled("mcp: { enabled: true }\n"), Ok(true));
        assert!(enabled("mcp: { enable: true }\n").is_err());
    }

    #[test]
    fn the_update_check_is_off_unless_it_is_turned_on() {
        let url = |more: &str| {
            let text = format!("state_dir: /s\n{more}");
            parse(&text, None).map(|s| s.update_url)
        };
        for off in ["", "update: {}\n", "update: { url: 'https://h/x' }\n"] {
            assert_eq!(url(off), Ok(None), "{off}");
        }
        assert!(url("update: { check: true }\n").is_ok_and(|u| u.is_some()));
        assert!(url("update: { check: true, url: 'http://h/x' }\n").is_err());
    }

    #[test]
    fn the_broker_of_the_fleet_is_checked() {
        let read = |more: &str| {
            let text = format!("state_dir: /s\nfleet: {more}\n");
            parse(&text, None).map(|s| s.fleet.unwrap())
        };
        let found = read("{ url: 'mqtts://broker' }").unwrap();
        assert_eq!(
            (found.host.as_str(), found.port, found.tls),
            ("broker", 8883, true)
        );
        assert_eq!(found.roots, ["+/+"]);
        for bad in [
            "{ url: 'http://broker' }",
            "{ url: 'mqtt://user:pw@broker' }",
            "{ url: 'mqtt://broker', topic_roots: ['a'] }",
            "{ url: 'mqtt://broker', topic_roots: ['a/#'] }",
            "{ url: 'mqtt://broker', password_file: /p }",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        let password = "username: u, password_file: /p";
        let refused = read(&format!("{{ url: 'mqtt://broker', {password} }}")).unwrap_err();
        assert!(refused.contains("allow_password_without_tls"), "{refused}");
        for good in [
            format!("{{ url: 'mqtt://127.0.0.1', {password} }}"),
            format!("{{ url: 'mqtts://broker', {password} }}"),
            format!("{{ url: 'mqtt://broker', {password}, allow_password_without_tls: true }}"),
        ] {
            assert!(read(&good).is_ok(), "{good}");
        }
    }

    #[test]
    fn state_dir_falls_back_to_the_first_systemd_directory() {
        let text = "listen: '[::1]:9'\n";
        let s = parse(text, Some("/var/lib/a:/var/lib/b".into())).unwrap();
        assert_eq!(s.state_dir, Path::new("/var/lib/a"));
        for env in [None, Some("".into()), Some("relative".into())] {
            assert!(parse(text, env).unwrap_err().contains("`state_dir`"));
        }
        let e = parse("state_dir: s\n", None).unwrap_err();
        assert!(e.contains("`state_dir`"), "{e}");
    }

    #[test]
    fn only_a_file_that_nobody_else_can_change_is_trusted() {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ui.yaml");
        std::fs::write(&file, "state_dir: /s\n").unwrap();
        let owner = std::fs::metadata(&file).unwrap().uid();
        let mode = |m| std::fs::set_permissions(&file, Permissions::from_mode(m)).unwrap();
        mode(0o640);
        Settings::load_trusted(&file, owner).unwrap();
        let refused = |owner| {
            let e = Settings::load_trusted(&file, owner)
                .unwrap_err()
                .to_string();
            assert!(e.contains("only root"), "{e}");
        };
        refused(owner + 1);
        for writable in [0o660, 0o602] {
            mode(writable);
            refused(owner);
        }
    }

    #[test]
    fn a_directory_is_only_asked_over_tls_and_needs_groups() {
        let read = |url: &str, more: &str, dn: &str, groups: &str| {
            let text = format!(
                "state_dir: /s\nsso: {{ ldap: {{ url: '{url}', {more} user_dn: '{dn}', \
                 search_base: 'dc=x', user_filter: '(uid={{user}})', {groups} }} }}\n"
            );
            parse(&text, None).map(|s| s.ldap)
        };
        let dn = "uid={user},dc=x";
        let groups = "viewers: ['cn=v,dc=x']";
        for (url, more) in [
            ("ldaps://dc.example", ""),
            ("ldap://dc.example", "starttls: true,"),
            ("ldap://127.0.0.1:389", ""),
        ] {
            let ldap = read(url, more, dn, groups).unwrap().unwrap();
            assert_eq!(ldap.group_attribute, "memberOf");
        }
        for (url, more, dn, groups) in [
            ("ldap://dc.example", "", dn, groups),
            ("ldaps://dc.example", "starttls: true,", dn, groups),
            ("ldaps://who:pw@dc.example", "", dn, groups),
            ("ldaps://dc.example/dc=x", "", dn, groups),
            ("https://dc.example", "", dn, groups),
            ("ldaps://dc.example", "", "uid=jane,dc=x", groups),
            ("ldaps://dc.example", "", dn, "viewers: []"),
            ("ldaps://dc.example", "ca_file: ca.pem,", dn, groups),
        ] {
            assert!(read(url, more, dn, groups).is_err(), "{url} {more} {dn}");
        }
        assert_eq!(parse("state_dir: /s\n", None).unwrap().ldap, None);
    }

    #[test]
    fn the_provider_is_checked_and_sends_the_browser_back_to_this_server() {
        let read = |issuer: &str, redirect: &str, more: &str| {
            let text = format!(
                "state_dir: /s\nsso: {{ oidc: {{ issuer: '{issuer}', client_id: h, \
                 redirect_url: '{redirect}', {more} }} }}\n"
            );
            parse(&text, None).map(|s| s.oidc)
        };
        let back = "http://localhost:8443/api/oidc/callback";
        let groups = "engineers: [e]";
        let oidc = read("https://id.example/x", back, groups).unwrap().unwrap();
        assert_eq!((oidc.role_claim.as_str(), oidc.scopes.len()), ("groups", 2));
        for (issuer, redirect, more) in [
            ("http://id.example", back, groups),
            ("https://u@id.example", back, groups),
            (
                "https://id.example",
                "https://other.example/api/oidc/callback",
                groups,
            ),
            ("https://id.example", "http://localhost:8443/", groups),
            ("https://id.example", back, "viewers: []"),
            (
                "https://id.example",
                back,
                "engineers: [e], scopes: [email]",
            ),
            (
                "https://id.example",
                back,
                "engineers: [e], client_secret_file: s",
            ),
        ] {
            assert!(
                read(issuer, redirect, more).is_err(),
                "{issuer} {redirect} {more}"
            );
        }
        assert!(parse("state_dir: /s\nsso: {}\n", None).is_err());
    }
}
