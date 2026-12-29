//! The daemon's API (ADR-0029): `GET`, `POST`s about a config (check, reload, test read, browse)
//! and the `PUT` of a secret. Southbound stays read-only: the daemon has no write method.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderValue, Method, Request, Response, StatusCode, header};
use heptgon_config::api_proof;
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::de::IgnoredAny;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, watch};
use tokio::time::{Instant, sleep, timeout};

use crate::server::lock;

/// For a whole call: waiting for a turn, connecting, reading the token again, and the body.
const CALL_LIMIT: Duration = Duration::from_secs(5);
const MAX_CALLS: usize = 8;
/// A check reads the files the config names, and a reload restarts connections and sinks.
pub(crate) const POST_LIMIT: Duration = Duration::from_secs(60);
/// A browse alone may take 60 seconds there, after a connect.
const DRAFT_LIMIT: Duration = Duration::from_secs(90);
const _: () = assert!(DRAFT_LIMIT.as_secs() > 60);
const MAX_ANSWER: usize = 16 * 1024 * 1024;
const MAX_TOKEN_FILE: usize = 4 * 1024;
/// How long an answer is given to equal requests.
const SHARED_FOR: Duration = Duration::from_secs(1);
const MAX_SHARED: usize = 64;
/// The daemon works again when nothing failed for this long. Without it, one route that always
/// fails between others that work would fill the log.
const CALM: Duration = Duration::from_secs(10);

/// What the daemon answered: status 200, or a 4xx that is about the request itself. To a `POST` or
/// `PUT` also a 5xx, which says why it was not done, and a 204.
#[derive(Debug, Clone)]
pub struct Answer {
    /// HTTP status.
    pub status: StatusCode,
    /// Valid JSON, empty for a 204.
    pub body: Bytes,
}

/// Why there is no answer. The cause is in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DaemonError {
    /// It does not run, is just starting, or takes too long.
    #[error("the daemon cannot be reached")]
    Unreachable,
    /// It does not accept the token, the token file cannot be used, or it failed itself.
    #[error("the daemon refused the request")]
    Refused,
    /// What it sent is not HTTP or JSON, or is too large.
    #[error("the daemon sent an invalid answer")]
    Invalid,
}

/// A failure and its reason for the log. The reason never contains the token or text from the
/// daemon.
type Trouble = (DaemonError, String);
type Outcome = Result<Answer, DaemonError>;

/// A `POST` or `PUT`.
struct Sent {
    method: Method,
    content_type: &'static str,
    body: Bytes,
    limit: Duration,
}

/// Reads from the daemon's API with the token from its file.
pub struct DaemonClient(Arc<Inner>);

struct Inner {
    api: SocketAddr,
    token_file: PathBuf,
    /// The `Authorization` header.
    token: Mutex<Option<Arc<HeaderValue>>>,
    turns: Semaphore,
    /// Calls that run or have just ended, by path and query.
    shared: Mutex<HashMap<String, watch::Receiver<Option<Outcome>>>>,
    /// About a daemon that cannot be reached, and about everything else. Apart, so that a route
    /// that always fails does not hide the end of an outage.
    logged: Mutex<[Logged; 2]>,
}

/// What the log says about the daemon since it last worked.
#[derive(Default)]
struct Logged {
    reasons: Vec<String>,
    last_failure: Option<Instant>,
}

impl DaemonClient {
    /// A client that reads the token file when it first needs it.
    #[must_use]
    pub fn new(api: SocketAddr, token_file: PathBuf) -> Self {
        Self(Arc::new(Inner {
            api,
            token_file,
            token: Mutex::default(),
            turns: Semaphore::new(MAX_CALLS),
            shared: Mutex::default(),
            logged: Mutex::default(),
        }))
    }

    /// Sends a `GET`. Equal requests share the call that runs, and its answer for one second if
    /// it is a 200.
    ///
    /// # Errors
    /// There is no usable answer within 5 seconds.
    pub async fn get(&self, path_and_query: &str) -> Result<Answer, DaemonError> {
        let call = {
            let mut shared = lock(&self.0.shared);
            if let Some(call) = shared.get(path_and_query) {
                Some(call.clone())
            } else if shared.len() < MAX_SHARED {
                let (done, call) = watch::channel(None);
                shared.insert(path_and_query.to_owned(), call.clone());
                // A task, because the browser that asked first may leave before the others.
                let inner = Arc::clone(&self.0);
                tokio::spawn(inner.share(path_and_query.to_owned(), done));
                Some(call)
            } else {
                None
            }
        };
        let Some(mut call) = call else {
            return self.0.call(path_and_query, None).await;
        };
        let outcome = call.wait_for(Option::is_some).await;
        // There is none only if the runtime stops.
        outcome
            .ok()
            .and_then(|outcome| outcome.clone())
            .unwrap_or(Err(DaemonError::Unreachable))
    }

    /// Sends a `POST`: never shared, and never sent twice unless the token was refused.
    ///
    /// # Errors
    /// There is no usable answer within 60 seconds.
    pub(crate) async fn post(
        &self,
        path: &'static str,
        content_type: &'static str,
        body: Bytes,
    ) -> Result<Answer, DaemonError> {
        let sent = Sent {
            method: Method::POST,
            content_type,
            body,
            limit: POST_LIMIT,
        };
        self.0.call(path, Some(sent)).await
    }

    /// A `POST` of a test read or browse, which may take longer.
    pub(crate) async fn post_draft(&self, path: &str, body: Bytes) -> Result<Answer, DaemonError> {
        let sent = Sent {
            method: Method::POST,
            content_type: "application/json",
            body,
            limit: DRAFT_LIMIT,
        };
        self.0.call(path, Some(sent)).await
    }

    /// Sends a `PUT` with a JSON body.
    pub(crate) async fn put(&self, path: &str, body: Bytes) -> Result<Answer, DaemonError> {
        let sent = Sent {
            method: Method::PUT,
            content_type: "application/json",
            body,
            limit: POST_LIMIT,
        };
        self.0.call(path, Some(sent)).await
    }

    /// A `GET` that browses a source: it may take as long as a `post_draft`, is never shared,
    /// and a 5xx says why it was not done.
    pub(crate) async fn browse(&self, path: &str) -> Result<Answer, DaemonError> {
        let sent = Sent {
            method: Method::GET,
            content_type: "application/json",
            body: Bytes::new(),
            limit: DRAFT_LIMIT,
        };
        self.0.call(path, Some(sent)).await
    }

    /// A `GET` that is never answered from an earlier one.
    pub(crate) async fn fresh(&self, path: &str) -> Result<Answer, DaemonError> {
        self.0.call(path, None).await
    }
}

/// Removes a shared call at its end, also when the task panics: nobody would ask again.
struct Shared {
    inner: Arc<Inner>,
    path: String,
}

impl Drop for Shared {
    fn drop(&mut self) {
        lock(&self.inner.shared).remove(&self.path);
    }
}

impl Inner {
    /// Runs a call for everybody who waits for it, and removes it from the shared ones.
    async fn share(self: Arc<Self>, path: String, done: watch::Sender<Option<Outcome>>) {
        let shared = Shared { inner: self, path };
        let outcome = shared.inner.call(&shared.path, None).await;
        if matches!(&outcome, Ok(answer) if answer.status == StatusCode::OK) {
            done.send_replace(Some(outcome));
            sleep(SHARED_FOR).await;
        } else {
            drop(shared);
            done.send_replace(Some(outcome));
        }
    }

    async fn call(&self, path: &str, sent: Option<Sent>) -> Outcome {
        let limit = sent.as_ref().map_or(CALL_LIMIT, |sent| sent.limit);
        let fetched = timeout(limit, self.fetch(path, sent.as_ref())).await;
        let fetched = fetched.unwrap_or_else(|_| {
            let reason = format!("no answer within {} seconds", limit.as_secs());
            Err((DaemonError::Unreachable, reason))
        });
        self.log(path, fetched.as_ref().err());
        // It may start again, with a new token, and it writes an audit line for each wrong one.
        if matches!(&fetched, Err((DaemonError::Unreachable, _))) {
            *lock(&self.token) = None;
        }
        fetched.map_err(|(error, _)| error)
    }

    async fn fetch(&self, path: &str, sent: Option<&Sent>) -> Result<Answer, Trouble> {
        let _turn = self.turns.acquire().await;
        let token = self.token(None)?;
        if let Some(answer) = self.ask(path, sent, &token).await? {
            return Ok(answer);
        }
        // The daemon makes a new token at each start.
        let token = self.token(Some(&token))?;
        self.ask(path, sent, &token).await?.ok_or_else(|| {
            let file = self.token_file.display();
            let reason = format!("it does not accept the token in {file}");
            (DaemonError::Refused, reason)
        })
    }

    /// The token in memory, or the one in the file if there is none or it is the `refused` one.
    /// Parallel requests may each read the file, without waiting for each other, and then use the
    /// token that was read first.
    fn token(&self, refused: Option<&Arc<HeaderValue>>) -> Result<Arc<HeaderValue>, Trouble> {
        let usable =
            |known: &&Arc<HeaderValue>| refused.is_none_or(|refused| !Arc::ptr_eq(known, refused));
        {
            let mut token = lock(&self.token);
            if let Some(known) = token.as_ref().filter(usable) {
                return Ok(Arc::clone(known));
            }
            *token = None;
        }
        let read = Arc::new(read_token(&self.token_file)?);
        let mut token = lock(&self.token);
        if let Some(known) = token.as_ref().filter(usable) {
            return Ok(Arc::clone(known));
        }
        *token = Some(Arc::clone(&read));
        Ok(read)
    }

    /// One request on its own connection. `None` if the daemon does not accept the token.
    async fn ask(
        &self,
        path: &str,
        sent: Option<&Sent>,
        token: &HeaderValue,
    ) -> Result<Option<Answer>, Trouble> {
        let request = match sent {
            None => Request::get(path),
            Some(sent) => Request::builder()
                .method(sent.method.clone())
                .uri(path)
                .header(header::CONTENT_TYPE, sent.content_type),
        };
        let body = sent.map_or_else(Body::empty, |sent| Body::from(sent.body.clone()));
        let request = request
            .header(header::HOST, self.api.to_string())
            .header(header::AUTHORIZATION, token)
            .body(body)
            .map_err(|e| (DaemonError::Invalid, format!("cannot ask for this: {e}")))?;
        let stream = TcpStream::connect(self.api).await.map_err(|e| {
            let reason = format!("cannot connect to {}: {e}", self.api);
            (DaemonError::Unreachable, reason)
        })?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| no_answer(&e))?;
        let mut answer = pin!(async {
            // Nothing that is secret is sent before the other side has shown that it holds the
            // token: whatever took the port while the daemon was down cannot.
            if !self.proves(&mut sender, token).await? {
                return Ok(None);
            }
            sender.ready().await.map_err(|e| no_answer(&e))?;
            let response = sender.send_request(request).await;
            receive(response.map_err(|e| no_answer(&e))?, sent.is_some()).await
        });
        tokio::select! {
            biased;
            answer = &mut answer => answer,
            // It has ended or failed; the answer knows more.
            _ = connection => answer.await,
        }
    }

    /// Asks the other side of `sender` to show that it holds `token`. `false`: it holds
    /// another one.
    async fn proves(
        &self,
        sender: &mut http1::SendRequest<Body>,
        token: &HeaderValue,
    ) -> Result<bool, Trouble> {
        let mut random = [0_u8; api_proof::NONCE_HEX / 2];
        getrandom::fill(&mut random)
            .map_err(|e| (DaemonError::Invalid, format!("no random numbers: {e}")))?;
        let nonce: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let token = token.to_str().ok().and_then(|t| t.strip_prefix("Bearer "));
        let expected = token.and_then(|token| api_proof::proof(token, &nonce));
        let request = Request::get(format!("/v1/proof?nonce={nonce}"))
            .header(header::HOST, self.api.to_string())
            .body(Body::empty())
            .map_err(|e| (DaemonError::Invalid, format!("cannot ask for this: {e}")))?;
        let response = sender.send_request(request).await;
        let response = response.map_err(|e| no_answer(&e))?;
        if response.status() != StatusCode::OK {
            let status = response.status();
            let reason = format!("it cannot show that it is heptgond: it answered {status}");
            return Err((DaemonError::Refused, reason));
        }
        let body = to_bytes(Body::new(response.into_body()), MAX_TOKEN_FILE)
            .await
            .map_err(|_| {
                (
                    DaemonError::Invalid,
                    "the proof is cut short or too large".into(),
                )
            })?;
        let answer: Option<String> = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("proof")?.as_str().map(str::to_owned));
        Ok(expected.is_some() && answer == expected)
    }

    /// Writes one line for each new reason, and one when the daemon works again.
    fn log(&self, path: &str, trouble: Option<&Trouble>) {
        let mut logged = lock(&self.logged);
        let now = Instant::now();
        if let Some((error, reason)) = trouble {
            let logged = &mut logged[usize::from(*error != DaemonError::Unreachable)];
            logged.last_failure = Some(now);
            if !logged.reasons.contains(reason) {
                // The query may hold a search text.
                let path = path.split('?').next();
                tracing::warn!(path, "{error}: {reason}");
                logged.reasons.push(reason.clone());
            }
            return;
        }
        let mut again = false;
        for logged in logged.iter_mut() {
            if logged.last_failure.is_some_and(|last| now >= last + CALM) {
                *logged = Logged::default();
                again = true;
            }
        }
        if again {
            tracing::info!("the daemon answers again");
        }
    }
}

/// The `Authorization` header for the token in the file.
fn read_token(path: &Path) -> Result<HeaderValue, Trouble> {
    let unreachable = |what| {
        let reason = format!("the token file {} {what}", path.display());
        (DaemonError::Unreachable, reason)
    };
    let refused = |why: &dyn std::fmt::Display| {
        let reason = format!("cannot use the token file {}: {why}", path.display());
        (DaemonError::Refused, reason)
    };
    let mut text = Vec::new();
    // Before it is opened: opening a pipe waits for somebody who writes.
    fs::metadata(path)
        .and_then(|m| match m.is_file() {
            true => File::open(path),
            false => Err(io::Error::other("not a regular file")),
        })
        .and_then(|f| f.take(MAX_TOKEN_FILE as u64 + 1).read_to_end(&mut text))
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => unreachable("does not exist"),
            _ => refused(&e),
        })?;
    if text.len() > MAX_TOKEN_FILE {
        return Err(refused(&format!("larger than {MAX_TOKEN_FILE} bytes")));
    }
    let token = text.trim_ascii();
    if token.is_empty() {
        return Err(unreachable("is empty"));
    }
    let mut value = HeaderValue::from_bytes(&[b"Bearer ", token].concat())
        .map_err(|_| refused(&"not a token"))?;
    value.set_sensitive(true);
    Ok(value)
}

fn no_answer(e: &hyper::Error) -> Trouble {
    if e.is_parse() {
        (DaemonError::Invalid, "it does not speak HTTP".into())
    } else {
        let reason = "the connection ended without an answer";
        (DaemonError::Unreachable, reason.into())
    }
}

/// Reads the body if the browser may see it. `None` for a 401. With `failures`, a 5xx too.
async fn receive(response: Response<Incoming>, failures: bool) -> Result<Option<Answer>, Trouble> {
    let status = response.status();
    if status == StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    if status == StatusCode::NO_CONTENT && failures {
        let body = Bytes::new();
        return Ok(Some(Answer { status, body }));
    }
    let failure = status.is_server_error();
    if status == StatusCode::FORBIDDEN || failure && !failures {
        return Err((DaemonError::Refused, format!("it answered {status}")));
    }
    if status != StatusCode::OK && !status.is_client_error() && !failure {
        return Err((DaemonError::Invalid, format!("it answered {status}")));
    }
    let body = Body::new(response.into_body());
    let body = to_bytes(body, MAX_ANSWER).await.map_err(|_| {
        let reason = "the answer is cut short or larger than 16 MiB";
        (DaemonError::Invalid, reason.into())
    })?;
    let json = std::str::from_utf8(&body)
        .is_ok_and(|text| serde_json::from_str::<IgnoredAny>(text).is_ok());
    if !json {
        return Err((DaemonError::Invalid, "the answer is not JSON".into()));
    }
    Ok(Some(Answer { status, body }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use tokio::net::TcpListener;
    use tokio::task::JoinSet;

    use super::*;

    #[test]
    fn requests_with_the_same_refused_token_get_the_same_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token");
        std::fs::write(&file, "one\n").unwrap();
        let client = DaemonClient::new(([127, 0, 0, 1], 1).into(), file.clone());
        let old = client.0.token(None).unwrap();
        assert_eq!(*old, "Bearer one");
        assert!(old.is_sensitive());
        // Also when the file still has the same text.
        let first = client.0.token(Some(&old)).unwrap();
        assert!(!Arc::ptr_eq(&first, &old));
        std::fs::remove_file(&file).unwrap();
        assert!(client.0.token(Some(&first)).is_err());
        assert!(
            client.0.token(None).is_err(),
            "a refused token is forgotten"
        );
        std::fs::write(&file, "one").unwrap();
        let first = client.0.token(None).unwrap();
        std::fs::write(&file, "two\n").unwrap();
        let second = client.0.token(Some(&old)).unwrap();
        assert!(Arc::ptr_eq(&second, &first));
        assert_eq!(*client.0.token(Some(&first)).unwrap(), "Bearer two");
    }

    #[tokio::test]
    async fn a_call_that_breaks_off_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token");
        std::fs::write(&file, "one").unwrap();
        // Accepts and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = DaemonClient::new(listener.local_addr().unwrap(), file);
        let (done, call) = watch::channel(None);
        lock(&client.0.shared).insert("/a".into(), call);
        // Dropped while it waits, as after a panic.
        let share = Arc::clone(&client.0).share("/a".into(), done);
        assert!(timeout(Duration::from_millis(50), share).await.is_err());
        assert!(lock(&client.0.shared).is_empty());
    }

    #[tokio::test]
    async fn at_most_64_calls_are_kept_and_none_stays() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token");
        std::fs::write(&file, "one").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let proof = axum::routing::get(async |axum::extract::RawQuery(query)| {
            let nonce = query.unwrap_or_default().replace("nonce=", "");
            let proof = api_proof::proof("one", &nonce).unwrap_or_default();
            format!("{{\"proof\":\"{proof}\"}}")
        });
        let ok = axum::Router::new()
            .route("/v1/proof", proof)
            .fallback(async || "{}");
        tokio::spawn(async { axum::serve(listener, ok).await });
        let client = Arc::new(DaemonClient::new(address, file.clone()));
        let kept = || lock(&client.0.shared).len();
        let ask_70 = || {
            let mut all = JoinSet::new();
            for n in 0..70 {
                let client = Arc::clone(&client);
                all.spawn(async move { client.get(&format!("/{n}")).await.is_ok() });
            }
            all
        };
        let all = ask_70();
        let mut most = 0;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            most = most.max(kept());
        }
        assert_eq!(most, MAX_SHARED);
        assert_eq!(all.join_all().await, [true; 70]);
        // Without another request.
        sleep(SHARED_FOR + Duration::from_millis(100)).await;
        assert_eq!(kept(), 0);

        // Errors go at once.
        std::fs::remove_file(&file).unwrap();
        *lock(&client.0.token) = None;
        assert_eq!(ask_70().join_all().await, [false; 70]);
        assert_eq!(kept(), 0);
    }
}
