//! Sign-in through an `OpenID` Connect provider (ADR-0051): authorization code with PKCE.
//!
//! The ID token comes straight from the token endpoint over TLS, which proves who sent it, so its
//! signature is not checked again (`OpenID` Connect Core 3.1.3.7). Its issuer, audience, expiry and
//! nonce are.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, Uri, header};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;

use crate::sso::SsoError;
use crate::users::Role;

/// Where the provider sends the browser back.
pub const CALLBACK_PATH: &str = "/api/oidc/callback";
const LIMIT: Duration = Duration::from_secs(10);
/// How long a person has to sign in at the provider.
pub(crate) const PENDING_FOR: Duration = Duration::from_secs(600);
/// Sign-ins that have started and not come back. The oldest makes room.
const MAX_PENDING: usize = 1000;
const MAX_PENDING_PER_ADDRESS: usize = 20;
const MAX_ANSWER: usize = 1024 * 1024;
const PROVIDER_FOR: Duration = Duration::from_secs(3600);
/// Allowed difference between the clocks.
const SKEW: u64 = 60;

/// `sso.oidc` of the settings file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcSettings {
    /// The issuer, exactly as the provider names itself.
    pub issuer: String,
    /// The id of this application at the provider.
    pub client_id: String,
    /// File with the client secret; `None` for a public client.
    pub client_secret_file: Option<PathBuf>,
    /// The address of [`CALLBACK_PATH`] as browsers reach it.
    pub redirect_url: String,
    /// PEM certificates that verify the provider; `None` for the system's.
    pub ca_file: Option<PathBuf>,
    /// What is asked for, `openid` among them.
    pub scopes: Vec<String>,
    /// The claim that names the person.
    pub user_claim: String,
    /// The claim that lists their groups or roles.
    pub role_claim: String,
    /// Values that make an Engineer.
    pub engineers: Vec<String>,
    /// Values that make a Viewer.
    pub viewers: Vec<String>,
}

#[derive(Debug, Clone)]
struct Provider {
    authorization: String,
    token: String,
}

struct Pending {
    nonce: String,
    verifier: String,
    address: IpAddr,
    at: Instant,
}

/// The entry that makes room for one of `address`: its own oldest when it holds its share, else,
/// with the table full, the oldest of whoever holds the most.
fn to_evict(
    pending: &HashMap<String, Pending>,
    address: IpAddr,
    most: usize,
    share: usize,
) -> Option<String> {
    let mut held: HashMap<IpAddr, usize> = HashMap::new();
    for p in pending.values() {
        *held.entry(p.address).or_default() += 1;
    }
    let from = if held.get(&address).is_some_and(|n| *n >= share) {
        address
    } else if pending.len() >= most {
        held.into_iter().max_by_key(|(a, n)| (*n, *a))?.0
    } else {
        return None;
    };
    pending
        .iter()
        .filter(|(_, p)| p.address == from)
        .min_by_key(|(_, p)| p.at)
        .map(|(key, _)| key.clone())
}

/// The configured provider and the sign-ins that are on their way.
pub(crate) struct Oidc {
    settings: OidcSettings,
    pending: Mutex<HashMap<String, Pending>>,
    provider: tokio::sync::Mutex<Option<(Instant, Provider)>>,
}

fn unavailable(text: &str) -> SsoError {
    SsoError::Unavailable(text.to_owned())
}

/// Percent-encodes all but the unreserved characters.
fn encoded(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn form(fields: &[(&str, &str)]) -> String {
    let pairs: Vec<_> = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", encoded(v)))
        .collect();
    pairs.join("&")
}

fn random() -> Result<String, SsoError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| unavailable("no random numbers"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

async fn exchange<S>(stream: S, request: Request<Body>) -> Result<(StatusCode, Value), SsoError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let failed = || unavailable("the provider did not answer as expected");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| failed())?;
    let connection = tokio::spawn(connection);
    let answer = sender.send_request(request).await.map_err(|_| failed())?;
    let status = answer.status();
    let body = to_bytes(Body::new(answer.into_body()), MAX_ANSWER)
        .await
        .map_err(|_| failed())?;
    connection.abort();
    let body = serde_json::from_slice(&body).map_err(|_| failed())?;
    Ok((status, body))
}

impl Oidc {
    pub(crate) fn new(settings: OidcSettings) -> Self {
        Self {
            settings,
            pending: Mutex::default(),
            provider: tokio::sync::Mutex::default(),
        }
    }

    /// `GET url`, or `POST` of a form with the client's name and secret.
    async fn call(
        &self,
        url: &str,
        body: Option<(String, Option<String>)>,
    ) -> Result<(StatusCode, Value), SsoError> {
        if !crate::update::usable(url) {
            return Err(unavailable("the provider names an address without TLS"));
        }
        let url: Uri = url.parse().map_err(|_| unavailable("bad address"))?;
        let tls = url.scheme_str() == Some("https");
        let authority = url.authority().ok_or_else(|| unavailable("bad address"))?;
        let name = authority.host().trim_matches(['[', ']']).to_owned();
        let port = url.port_u16().unwrap_or(if tls { 443 } else { 80 });
        let path = url.path_and_query().map_or("/", |p| p.as_str());
        let mut request = match body {
            Some(_) => Request::post(path),
            None => Request::get(path),
        }
        .header(header::HOST, authority.as_str())
        .header(header::USER_AGENT, "heptgon-ui")
        .header(header::ACCEPT, "application/json");
        let mut content = Body::empty();
        if let Some((text, basic)) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::CONTENT_LENGTH, text.len());
            if let Some(basic) = basic {
                request = request.header(header::AUTHORIZATION, basic);
            }
            content = Body::from(text);
        }
        let request = request
            .body(content)
            .map_err(|_| unavailable("bad request"))?;
        let ask = async {
            let stream = TcpStream::connect((name.as_str(), port))
                .await
                .map_err(|e| {
                    SsoError::Unavailable(format!("no connection to the provider: {e}"))
                })?;
            if !tls {
                return exchange(stream, request).await;
            }
            let config =
                crate::tls::verifying(self.settings.ca_file.as_deref()).ok_or_else(|| {
                    unavailable("the certificates to verify the provider are not usable")
                })?;
            let name = ServerName::try_from(name.clone()).map_err(|_| unavailable("bad name"))?;
            let stream = TlsConnector::from(config)
                .connect(name, stream)
                .await
                .map_err(|e| SsoError::Unavailable(format!("TLS with the provider: {e}")))?;
            exchange(stream, request).await
        };
        timeout(LIMIT, ask)
            .await
            .map_err(|_| unavailable("the provider took too long"))?
    }

    async fn provider(&self) -> Result<Provider, SsoError> {
        let mut kept = self.provider.lock().await;
        if let Some((at, provider)) = kept.as_ref()
            && at.elapsed() < PROVIDER_FOR
        {
            return Ok(provider.clone());
        }
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.settings.issuer.trim_end_matches('/')
        );
        let (status, found) = self.call(&url, None).await?;
        let text = |key: &str| found.get(key).and_then(Value::as_str).map(str::to_owned);
        if status != StatusCode::OK || text("issuer").as_ref() != Some(&self.settings.issuer) {
            return Err(unavailable("the provider does not name itself as `issuer`"));
        }
        let (Some(authorization), Some(token)) =
            (text("authorization_endpoint"), text("token_endpoint"))
        else {
            return Err(unavailable("the provider lists no endpoints"));
        };
        if !crate::update::usable(&authorization) {
            return Err(unavailable("the provider names an address without TLS"));
        }
        let provider = Provider {
            authorization,
            token,
        };
        *kept = Some((Instant::now(), provider.clone()));
        Ok(provider)
    }

    /// The address of the provider to send the browser to, and the `state` it has to bring back.
    pub(crate) async fn start(&self, address: IpAddr) -> Result<(String, String), SsoError> {
        let provider = self.provider().await?;
        let (state, nonce, verifier) = (random()?, random()?, random()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let query = form(&[
            ("response_type", "code"),
            ("client_id", &self.settings.client_id),
            ("redirect_uri", &self.settings.redirect_url),
            ("scope", &self.settings.scopes.join(" ")),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let joint = if provider.authorization.contains('?') {
            '&'
        } else {
            '?'
        };
        let url = format!("{}{joint}{query}", provider.authorization);
        let entry = Pending {
            nonce,
            verifier,
            address,
            at: Instant::now(),
        };
        self.remember(state.clone(), entry);
        Ok((url, state))
    }

    fn remember(&self, state: String, mut entry: Pending) {
        entry.address = crate::limiter::client(entry.address);
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.retain(|_, p| p.at.elapsed() < PENDING_FOR);
        if let Some(gone) = to_evict(
            &pending,
            entry.address,
            MAX_PENDING,
            MAX_PENDING_PER_ADDRESS,
        ) {
            pending.remove(&gone);
        }
        pending.insert(state, entry);
    }

    fn take(&self, state: &str) -> Option<Pending> {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending
            .remove(state)
            .filter(|p| p.at.elapsed() < PENDING_FOR)
    }

    /// Trades the code for the ID token and reads who it is. A `state` works once.
    pub(crate) async fn finish(&self, state: &str, code: &str) -> Result<(String, Role), SsoError> {
        let pending = self.take(state).ok_or(SsoError::Refused)?;
        let provider = self.provider().await?;
        let mut fields = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", self.settings.redirect_url.as_str()),
            ("code_verifier", pending.verifier.as_str()),
        ];
        let basic = match &self.settings.client_secret_file {
            Some(file) => {
                let secret = tokio::fs::read_to_string(file)
                    .await
                    .map_err(|_| unavailable("client_secret_file cannot be read"))?;
                let pair = format!(
                    "{}:{}",
                    encoded(&self.settings.client_id),
                    encoded(secret.trim_end())
                );
                Some(format!("Basic {}", STANDARD.encode(pair)))
            }
            None => {
                fields.push(("client_id", self.settings.client_id.as_str()));
                None
            }
        };
        let (status, answer) = self
            .call(&provider.token, Some((form(&fields), basic)))
            .await?;
        if status != StatusCode::OK {
            // The text of the provider may repeat what was sent, so only its short code is kept.
            let code = answer.get("error").and_then(Value::as_str).unwrap_or("");
            let code: String = code.chars().filter(|c| !c.is_control()).take(40).collect();
            return Err(SsoError::Unavailable(format!(
                "the provider refused the code ({status}, {code:?})"
            )));
        }
        let token = answer.get("id_token").and_then(Value::as_str);
        let claims: Value = token
            .and_then(|t| t.split('.').nth(1))
            .and_then(|p| URL_SAFE_NO_PAD.decode(p).ok())
            .and_then(|p| serde_json::from_slice(&p).ok())
            .ok_or_else(|| unavailable("the provider sent no usable ID token"))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |d| d.as_secs());
        identity(&self.settings, &claims, &pending.nonce, now)
    }
}

/// Checks the claims of an ID token and gives the name and role.
fn identity(
    settings: &OidcSettings,
    claims: &Value,
    nonce: &str,
    now: u64,
) -> Result<(String, Role), SsoError> {
    let text = |key: &str| claims.get(key).and_then(Value::as_str);
    let list = |key: &str| -> Vec<&str> {
        match claims.get(key) {
            Some(Value::String(one)) => vec![one],
            Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        }
    };
    let audience = list("aud");
    let ours = audience.contains(&settings.client_id.as_str())
        && (audience.len() == 1 || text("azp") == Some(&settings.client_id));
    let expires = claims.get("exp").and_then(Value::as_f64);
    #[allow(clippy::cast_precision_loss)]
    let alive = expires.is_some_and(|exp| exp > now.saturating_sub(SKEW) as f64);
    if text("iss") != Some(&settings.issuer) || !ours || !alive || text("nonce") != Some(nonce) {
        return Err(SsoError::Refused);
    }
    let usable =
        |name: &&str| (1..=128).contains(&name.chars().count()) && crate::proposals::plain(name);
    // People can often change their name at the provider, never `sub`: the audit holds both.
    let subject = text("sub").filter(usable).ok_or(SsoError::Refused)?;
    let name = match text(&settings.user_claim).filter(usable) {
        Some(name) if name != subject => format!("{name} ({subject})"),
        _ => subject.to_owned(),
    };
    let held = list(&settings.role_claim);
    let member = |listed: &[String]| listed.iter().any(|l| held.contains(&l.as_str()));
    let role = if member(&settings.engineers) {
        Role::Engineer
    } else if member(&settings.viewers) {
        Role::Viewer
    } else {
        return Err(SsoError::NoRole);
    };
    Ok((format!("oidc:{name}"), role))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_full_table_gives_up_entries_of_who_holds_the_most() {
        let mut pending = HashMap::new();
        let entry = |last: u8, at: Instant| Pending {
            nonce: String::new(),
            verifier: String::new(),
            address: IpAddr::from([10, 0, 0, last]),
            at,
        };
        let old = Instant::now();
        pending.insert("one".to_owned(), entry(1, old));
        for n in 0..3 {
            pending.insert(format!("many{n}"), entry(2, Instant::now()));
        }
        let gone = to_evict(&pending, IpAddr::from([10, 0, 0, 3]), 4, 10).unwrap();
        assert!(gone.starts_with("many"), "{gone}");
    }

    fn settings() -> OidcSettings {
        OidcSettings {
            issuer: "https://id.example".into(),
            client_id: "heptgon".into(),
            client_secret_file: None,
            redirect_url: "https://gw.example/api/oidc/callback".into(),
            ca_file: None,
            scopes: vec!["openid".into()],
            user_claim: "preferred_username".into(),
            role_claim: "groups".into(),
            engineers: vec!["eng".into()],
            viewers: vec!["view".into()],
        }
    }

    /// One IPv6 client has many addresses. It must not push out the sign-ins of others.
    #[test]
    fn started_sign_ins_are_counted_by_client() {
        let provider = Oidc::new(settings());
        for n in 0..MAX_PENDING + 5 {
            let peer = std::net::Ipv6Addr::from_bits((0x2001_0db8 << 96) + n as u128);
            let entry = Pending {
                nonce: String::new(),
                verifier: String::new(),
                address: peer.into(),
                at: Instant::now(),
            };
            provider.remember(n.to_string(), entry);
        }
        let pending = provider.pending.lock().unwrap();
        assert_eq!(pending.len(), MAX_PENDING_PER_ADDRESS);
    }

    #[test]
    fn a_token_counts_only_from_this_issuer_for_this_client_now_and_with_the_nonce() {
        let good = json!({"iss": "https://id.example", "aud": "heptgon", "exp": 1000,
            "nonce": "n", "sub": "1", "preferred_username": "jane", "groups": ["x", "eng"]});
        let read = |change: Value| {
            let mut claims = good.clone();
            for (key, value) in change.as_object().unwrap() {
                claims[key] = value.clone();
            }
            identity(&settings(), &claims, "n", 1000)
        };
        assert_eq!(
            read(json!({})),
            Ok(("oidc:jane (1)".into(), Role::Engineer))
        );
        assert_eq!(
            read(json!({"groups": "view", "preferred_username": null})),
            Ok(("oidc:1".into(), Role::Viewer))
        );
        assert_eq!(read(json!({"groups": ["Eng"]})), Err(SsoError::NoRole));
        assert_eq!(
            read(json!({"aud": ["heptgon", "other"], "azp": "heptgon"})),
            Ok(("oidc:jane (1)".into(), Role::Engineer))
        );
        for bad in [
            json!({"iss": "https://other.example"}),
            json!({"aud": "other"}),
            json!({"aud": ["heptgon", "other"]}),
            json!({"exp": 900}),
            json!({"exp": "1000"}),
            json!({"nonce": "m"}),
            json!({"sub": "", "preferred_username": "a\nb"}),
        ] {
            assert_eq!(read(bad.clone()), Err(SsoError::Refused), "{bad}");
        }
    }

    #[test]
    fn what_goes_into_a_query_cannot_add_to_it() {
        assert_eq!(
            form(&[("a", "x y&b=1"), ("c", "~é")]),
            "a=x%20y%26b%3D1&c=~%C3%A9"
        );
    }
}
