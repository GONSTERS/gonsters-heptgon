//! The store of named secrets (FR-U06): one file per secret in `<state_dir>/secrets`, to be named
//! in the config as `${file:<dir>/<name>}`. Values go in and are never read back here.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use heptgon_api::{ApiError, SecretList, valid_secret_name};
use heptgon_config::secret::Secret;

/// Longest value of a secret, in bytes.
const MAX_VALUE_BYTES: usize = 4096;
const MAX_SECRETS: usize = 256;

pub(crate) struct Store {
    dir: PathBuf,
    /// One write at a time: two would share the temporary file.
    write: Mutex<()>,
}

impl Store {
    pub(crate) fn new(state_dir: &Path) -> Self {
        let dir = state_dir.join("secrets");
        // A `${file:}` reference must be absolute. This fails only without a working directory.
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        let store = Self {
            dir,
            write: Mutex::new(()),
        };
        if let Err(e) = store.sweep() {
            tracing::warn!(error = %e.kind(), "cannot remove leftovers of the secret store");
        }
        store
    }

    /// Removes what a crash in `write` left behind: a value in a temporary file.
    fn sweep(&self) -> io::Result<()> {
        if !self.is_there()? {
            return Ok(());
        }
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let ours = name
                .to_str()
                .and_then(|n| n.strip_prefix('.')?.strip_suffix(".tmp"))
                .is_some_and(valid_secret_name);
            if ours && entry.file_type()?.is_file() {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// The names of the regular files with a valid name. A missing store is empty.
    pub(crate) fn list(&self) -> Result<SecretList, ApiError> {
        let names = self.names().map_err(|e| failed("list the secrets", &e))?;
        Ok(SecretList {
            dir: self.dir.display().to_string(),
            names,
        })
    }

    fn names(&self) -> io::Result<Vec<String>> {
        if !self.is_there()? {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            // `file_type` does not follow a link.
            if entry.file_type()?.is_file()
                && let Ok(name) = entry.file_name().into_string()
                && valid_secret_name(&name)
            {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// Whether the store exists. A link or a file in its place is an error.
    fn is_there(&self) -> io::Result<bool> {
        match std::fs::symlink_metadata(&self.dir) {
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(_) => Err(io::Error::from(io::ErrorKind::NotADirectory)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Creates or replaces the secret `name`.
    pub(crate) fn put(&self, name: &str, value: &Secret) -> Result<(), ApiError> {
        let invalid = |message| ApiError::new(400, "invalid_request", message);
        if !valid_secret_name(name) {
            return Err(invalid("a secret name is 1 to 64 of a-z, 0-9, _ and -"));
        }
        let value = value.expose();
        if value.is_empty() || value.len() > MAX_VALUE_BYTES || value.contains(['\n', '\r']) {
            return Err(invalid(
                "a secret value is 1 to 4096 bytes without line breaks",
            ));
        }
        let io = |e| failed("keep the secret", &e);
        let _one = self.write.lock().unwrap_or_else(PoisonError::into_inner);
        let names = self.names().map_err(io)?;
        if names.len() >= MAX_SECRETS && !names.iter().any(|kept| kept == name) {
            return Err(ApiError::new(
                409,
                "invalid_request",
                format!("the secret store is full: it keeps at most {MAX_SECRETS} secrets"),
            ));
        }
        self.write(name, value.as_bytes()).map_err(io)
    }

    fn write(&self, name: &str, value: &[u8]) -> io::Result<()> {
        if !self.is_there()? {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)?;
        }
        std::fs::set_permissions(&self.dir, Permissions::from_mode(0o700))?;
        // No secret name has a '.', so this is never another secret. `sweep` knows this pattern.
        let temp = self.dir.join(format!(".{name}.tmp"));
        match std::fs::remove_file(&temp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let written = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)?;
            // The umask narrows the mode given at creation; this sets it exactly.
            file.set_permissions(Permissions::from_mode(0o600))?;
            file.write_all(value)?;
            file.sync_all()?;
            // Replaces a link or a FIFO itself, never what it points to.
            std::fs::rename(&temp, self.dir.join(name))?;
            File::open(&self.dir)?.sync_all()
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }
}

/// A 500 that names the kind of failure only, and logs it.
fn failed(what: &str, e: &io::Error) -> ApiError {
    tracing::warn!(error = %e.kind(), "cannot {what}");
    ApiError::new(500, "internal", format!("cannot {what}: {}", e.kind()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::sync::{Arc, Mutex};

    use heptgon_config::Config;
    use heptgon_config::secret::{Secret, SecretRef};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("heptgon-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(store: &Store, name: &str, value: &str) -> Result<(), ApiError> {
        store.put(name, &Secret::new(value.into()))
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn resolve(store: &Store, name: &str) -> String {
        let reference = format!("${{file:{}/{name}}}", store.list().unwrap().dir);
        let secret = SecretRef::parse(&reference).unwrap().resolve().unwrap();
        secret.expose().to_owned()
    }

    #[test]
    fn a_secret_is_kept_private_and_a_reference_resolves_it() {
        let state = scratch("keep");
        let store = Store::new(&state);
        let dir = state.join("secrets");
        assert_eq!(store.list().unwrap().names, Vec::<String>::new());
        assert!(!dir.exists(), "a list creates nothing");

        put(&store, "broker-pw_1", "first value ").unwrap();
        assert_eq!(resolve(&store, "broker-pw_1"), "first value ");
        assert_eq!((mode(&dir), mode(&dir.join("broker-pw_1"))), (0o700, 0o600));

        // Loose modes of what is already there are tightened.
        set_mode(&dir, 0o755);
        set_mode(&dir.join("broker-pw_1"), 0o644);
        put(&store, "broker-pw_1", "second").unwrap();
        assert_eq!(resolve(&store, "broker-pw_1"), "second");
        assert_eq!((mode(&dir), mode(&dir.join("broker-pw_1"))), (0o700, 0o600));

        put(&store, "a", &"x".repeat(MAX_VALUE_BYTES)).unwrap();
        assert_eq!(store.list().unwrap().names, ["a", "broker-pw_1"]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temp left");
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn opening_the_store_removes_only_the_leftovers_of_a_write() {
        let state = scratch("leftover");
        let dir = state.join("secrets");
        put(&Store::new(&state), "pw", "v").unwrap();
        let kept = ["pw", ".A.tmp", ".a.b.tmp", "x.tmp", ".x", "..tmp", "note"];
        for name in kept.iter().skip(1).chain([&".pw.tmp", &".old-1.tmp"]) {
            std::fs::write(dir.join(name), "v").unwrap();
        }
        symlink(dir.join("pw"), dir.join(".link.tmp")).unwrap();
        Store::new(&state);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut want: Vec<&str> = kept.into_iter().chain([".link.tmp"]).collect();
        want.sort_unstable();
        assert_eq!(left, want);

        // A link in place of the store is not gone into.
        let other = scratch("leftover-link");
        std::fs::write(other.join(".pw.tmp"), "v").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        symlink(&other, &dir).unwrap();
        Store::new(&state);
        assert!(other.join(".pw.tmp").exists());
        std::fs::remove_dir_all(state).unwrap();
        std::fs::remove_dir_all(other).unwrap();
    }

    #[test]
    fn a_full_store_takes_no_new_name_but_replaces() {
        let state = scratch("full");
        let store = Store::new(&state);
        for i in 0..MAX_SECRETS {
            put(&store, &format!("s{i}"), "v").unwrap();
        }
        let e = put(&store, "one-more", "hunter2").unwrap_err();
        assert_eq!((e.status, e.code), (409, "invalid_request"));
        assert!(!e.message.contains("hunter2"));
        assert_eq!(store.list().unwrap().names.len(), MAX_SECRETS);
        put(&store, "s0", "again").unwrap();
        assert_eq!(resolve(&store, "s0"), "again");
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn a_relative_state_directory_still_gives_an_absolute_store() {
        let dir = Store::new(Path::new("heptgon-state")).list().unwrap().dir;
        assert!(Path::new(&dir).is_absolute(), "{dir}");
        assert!(dir.ends_with("/heptgon-state/secrets"), "{dir}");
    }

    #[test]
    fn bad_names_and_values_are_refused_and_nothing_is_written() {
        let state = scratch("bad");
        let store = Store::new(&state);
        let long = "a".repeat(65);
        for name in [
            "", ".", "..", "../x", "a/b", "A", "a.tmp", "a b", "é", "a\0", &long,
        ] {
            let e = put(&store, name, "hunter2").unwrap_err();
            assert_eq!((e.status, e.code), (400, "invalid_request"), "{name:?}");
            assert!(!e.message.contains("hunter2"));
        }
        let big = "hunter2".repeat(600);
        for value in ["", "hunter2\n", "hunter2\rx", &big] {
            let e = put(&store, "n", value).unwrap_err();
            assert_eq!((e.status, e.code), (400, "invalid_request"));
            assert!(!e.message.contains("hunter2"));
        }
        assert!(!state.join("secrets").exists());
        assert!(!state.join("x").exists());
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn links_and_non_files_are_never_followed_or_listed() {
        let state = scratch("links");
        let store = Store::new(&state);
        let dir = state.join("secrets");
        put(&store, "real", "v").unwrap();
        let outside = state.join("outside");
        std::fs::write(&outside, "untouched").unwrap();
        set_mode(&outside, 0o644);
        symlink(&outside, dir.join("link")).unwrap();
        symlink(&outside, dir.join(".link2.tmp")).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let fifo = dir.join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        assert_eq!(store.list().unwrap().names, ["real"]);

        for name in ["link", "link2", "fifo"] {
            put(&store, name, "new").unwrap();
            assert!(std::fs::symlink_metadata(dir.join(name)).unwrap().is_file());
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "untouched");
        assert_eq!(mode(&outside), 0o644);
        let e = put(&store, "sub", "hunter2").unwrap_err();
        assert_eq!((e.status, e.code), (500, "internal"));
        assert!(!e.message.contains("hunter2"));
        assert!(
            !dir.join(".sub.tmp").exists(),
            "a failed write leaves no value"
        );
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn a_link_or_file_in_place_of_the_store_is_refused() {
        let state = scratch("linkdir");
        let elsewhere = state.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("other"), "v").unwrap();
        set_mode(&elsewhere, 0o755);
        symlink(&elsewhere, state.join("secrets")).unwrap();
        let store = Store::new(&state);
        assert_eq!(put(&store, "n", "v").unwrap_err().status, 500);
        assert_eq!(store.list().unwrap_err().status, 500);
        assert_eq!(mode(&elsewhere), 0o755);
        assert!(!elsewhere.join("n").exists());

        std::fs::remove_file(state.join("secrets")).unwrap();
        std::fs::write(state.join("secrets"), "a file").unwrap();
        assert_eq!(put(&store, "n", "v").unwrap_err().status, 500);
        assert_eq!(store.list().unwrap_err().status, 500);
        std::fs::remove_dir_all(state).unwrap();
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Log {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    async fn call(
        addr: std::net::SocketAddr,
        request_line: &str,
        auth: &str,
        body: &str,
    ) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(
            format!(
                "{request_line} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{auth}Content-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn the_api_keeps_a_secret_and_never_shows_it() {
        let log = Log::default();
        let writer = log.clone();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(move || writer.clone())
                .finish(),
        );
        let state = scratch("api");
        let config = Config::parse(
            "node: { id: n, enterprise: e, site: s, hierarchy: [asset] }\n\
             sinks: [{ id: j, type: mqtt-json, url: 'mqtt://b:1883', queue: { overflow: drop_oldest } }]\n\
             connections: [{ id: c, connector: sim, asset: l1, points: [{ path: n, address: counter, type: int32 }] }]\n",
        )
        .unwrap();
        let plan = crate::pipeline::build_plan(&config).unwrap();
        let backend = Arc::new(crate::control::Backend::new(
            Arc::new(crate::status::DaemonStatus::new("n".into(), "ab".into())),
            Arc::new(config),
            tokio::sync::mpsc::channel(1).0,
            Arc::new(Mutex::new(crate::pipeline::Mapper::new(&plan).unwrap())),
            state.clone(),
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(heptgon_api::serve(
            listener,
            "tok".to_owned(),
            backend,
            std::future::pending(),
        ));
        let auth = "Authorization: Bearer tok\r\n";
        let body = r#"{"value":"hunter2-value"}"#;

        let mut answers = String::new();
        let denied = call(addr, "PUT /v1/secrets/pw", "", body).await;
        assert!(denied.starts_with("HTTP/1.1 401"), "{denied}");
        assert!(!state.join("secrets").exists());

        let ok = call(addr, "PUT /v1/secrets/pw", auth, body).await;
        assert!(ok.starts_with("HTTP/1.1 204"), "{ok}");
        answers += &ok;
        let list = call(addr, "GET /v1/secrets", auth, "").await;
        let dir = state.join("secrets").display().to_string();
        let expected = serde_json::json!({ "dir": dir, "names": ["pw"] }).to_string();
        assert!(list.ends_with(&expected), "{list}");
        answers += &list;
        for (line, body) in [
            ("PUT /v1/secrets/..", body),
            ("PUT /v1/secrets/..%2Fpw", body),
            ("PUT /v1/secrets/pw", r#"{"value":"hunter2-value\n"}"#),
            ("PUT /v1/secrets/pw", r#"{"value":["hunter2-value"]}"#),
            ("PUT /v1/secrets/pw", r#"{"value":"hunter2-value","x":1}"#),
            ("PUT /v1/secrets/pw", r#"{"hunter2-value":1}"#),
            ("PUT /v1/secrets/pw", r#""hunter2-value""#),
        ] {
            let refused = call(addr, line, auth, body).await;
            assert!(
                refused.starts_with("HTTP/1.1 400"),
                "{line} {body}: {refused}"
            );
            assert!(refused.contains("invalid_request"), "{refused}");
            answers += &refused;
        }
        assert_eq!(
            std::fs::read_to_string(state.join("secrets/pw")).unwrap(),
            "hunter2-value"
        );
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("secret-set"), "{log}");
        assert!(!answers.contains("hunter2"), "{answers}");
        assert!(!log.contains("hunter2"), "{log}");
        std::fs::remove_dir_all(state).unwrap();
    }

    #[tokio::test]
    async fn a_draft_test_through_the_api_is_audited_and_shows_no_secret() {
        let log = Log::default();
        let writer = log.clone();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(move || writer.clone())
                .finish(),
        );
        let state = scratch("draft");
        let store = Store::new(&state);
        put(&store, "pw", "hunter2-value").unwrap();
        let yaml = format!(
            "node: {{ id: n, enterprise: e, site: s }}\n\
             sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://b', queue: {{ overflow: drop_oldest }} }}]\n\
             connections: [{{ id: plc9, connector: mqtt, asset: a, mqtt: {{ url: 'mqtt://127.0.0.1:1', username: u, \
             password: '${{file:{}/pw}}' }}, points: [{{ path: p, address: t, type: int32 }}] }}]\n",
            store.list().unwrap().dir
        );
        let config = Config::parse(&yaml).unwrap();
        let plan = crate::pipeline::build_plan(&config).unwrap();
        let backend = Arc::new(crate::control::Backend::new(
            Arc::new(crate::status::DaemonStatus::new("n".into(), "ab".into())),
            Arc::new(config),
            tokio::sync::mpsc::channel(1).0,
            Arc::new(Mutex::new(crate::pipeline::Mapper::new(&plan).unwrap())),
            state.clone(),
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(heptgon_api::serve(
            listener,
            "tok".to_owned(),
            backend,
            std::future::pending(),
        ));
        let body = serde_json::json!({ "yaml": yaml, "connection": "plc9" }).to_string();
        let auth = "Authorization: Bearer tok\r\n";
        let answer = call(addr, "POST /v1/config/test-read", auth, &body).await;
        assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let audited = log.lines().find(|l| l.contains("draft-test-read"));
        let audited = audited.unwrap_or_else(|| panic!("{log}"));
        assert!(
            audited.contains("plc9") && audited.contains("failed"),
            "{audited}"
        );
        assert!(!answer.contains("hunter2"), "{answer}");
        assert!(!log.contains("hunter2"), "{log}");
        std::fs::remove_dir_all(state).unwrap();
    }
}
