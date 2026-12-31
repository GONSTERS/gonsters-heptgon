//! `heptgond`: the Heptgon edge connectivity daemon.
//!
//! Exit codes: 0 clean stop, 2 configuration or connector error, 1 any other failure, for example an
//! API address in use.

mod alarms;
mod certs;
mod clock;
mod connectors;
mod control;
mod derived;
mod events;
mod limits;
mod log_noise;
mod notify;
mod pipeline;
mod problems;
mod processors;
mod reload;
mod runtime;
mod secrets;
mod settings;
mod shared;
mod smtp;
mod sparkplug_feed;
mod standby;
mod status;
mod transform;

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use clap::{Parser, ValueEnum};
use heptgon_api::Tokens;
use heptgon_config::Config;
use heptgon_connector_sdk::Settings;
use tokio::sync::watch;

/// Heptgon edge connectivity daemon.
#[derive(Debug, Parser)]
#[command(name = "heptgond", version, about)]
struct Cli {
    /// Path to the YAML config file.
    #[arg(short, long, value_name = "FILE")]
    config: PathBuf,
    /// Log format on stderr.
    #[arg(long, value_enum, default_value_t = LogFormat::Pretty)]
    log_format: LogFormat,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum LogFormat {
    Pretty,
    Json,
}

fn init_logging(format: LogFormat) {
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    // The Kafka library logs every retry; the daemon logs the state of the sink itself.
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,rskafka=error"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    match format {
        LogFormat::Pretty => builder.finish().with(log_noise::LibraryNoise).init(),
        LogFormat::Json => builder.json().finish().with(log_noise::LibraryNoise).init(),
    }
}

/// Turns SIGINT and SIGTERM into a `true` on the returned channel.
fn stop_signal() -> std::io::Result<watch::Receiver<bool>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => tracing::info!("SIGTERM received"),
            _ = int.recv() => tracing::info!("SIGINT received"),
        }
        let _ = tx.send(true);
    });
    Ok(rx)
}

/// Turns SIGHUP into a reload request. The answer is logged by the runtime (audit event).
fn reload_on_sighup(
    requests: tokio::sync::mpsc::Sender<reload::ReloadRequest>,
) -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hup = signal(SignalKind::hangup())?;
    tokio::spawn(async move {
        while hup.recv().await.is_some() {
            tracing::info!("SIGHUP received, reloading");
            let (reply, answer) = tokio::sync::oneshot::channel();
            let request = reload::ReloadRequest {
                actor: "signal".to_owned(),
                reply,
            };
            if requests.send(request).await.is_err() {
                return;
            }
            match answer.await {
                Ok(Ok(r)) => tracing::info!(result = %r.result, "reload finished"),
                Ok(Err(e)) => tracing::error!(code = e.code, "reload failed: {}", e.message),
                Err(_) => return,
            }
        }
    });
    Ok(())
}

/// Names a second, group-readable copy of the API token, for a service that runs as another user.
const SHARED_TOKEN_VAR: &str = "HEPTGON_SHARED_TOKEN_FILE";

/// The path of the shared token copy. An empty value counts as not set.
fn shared_token_path(value: Option<&OsStr>) -> io::Result<Option<PathBuf>> {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match value.to_str().map(Path::new).filter(|p| p.is_absolute()) {
        Some(path) => Ok(Some(path.to_owned())),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{SHARED_TOKEN_VAR} must be an absolute path in UTF-8"),
        )),
    }
}

/// Writes the token file (`0600`) and, if asked for, the shared copy (`0640`).
fn write_token_files(path: &Path, shared: Option<&Path>, token: &str) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    heptgon_api::write_token_file(path, token, 0o600)?;
    let Some(shared) = shared else {
        return Ok(());
    };
    let failed = |e: io::Error| {
        let shared = shared.display();
        io::Error::new(e.kind(), format!("{SHARED_TOKEN_VAR} ({shared}): {e}"))
    };
    // Compared as files, not as text: another spelling of the path would make the main file 0640.
    let main = std::fs::metadata(path)?;
    if std::fs::symlink_metadata(shared)
        .is_ok_and(|m| (m.dev(), m.ino()) == (main.dev(), main.ino()))
    {
        return Err(failed(io::Error::other("is the main token file")));
    }
    heptgon_api::write_token_file(shared, token, 0o640).map_err(failed)
}

/// The token of `api.metrics_token_file`, which the administrator writes. The error never
/// holds the content.
fn read_metrics_token(path: &Path) -> io::Result<String> {
    let failed = |kind, why: String| {
        let path = path.display();
        io::Error::new(kind, format!("api.metrics_token_file ({path}): {why}"))
    };
    let bytes =
        heptgon_config::read_small_file(path).map_err(|e| failed(e.kind(), e.to_string()))?;
    let token = std::str::from_utf8(&bytes)
        .map(str::trim)
        .unwrap_or_default();
    if token.len() < MIN_METRICS_TOKEN || !token.bytes().all(|b| b.is_ascii_graphic()) {
        let why = format!("expected one token of at least {MIN_METRICS_TOKEN} characters");
        return Err(failed(io::ErrorKind::InvalidData, why));
    }
    Ok(token.to_owned())
}

/// Shorter than this, a token can be guessed.
const MIN_METRICS_TOKEN: usize = 32;

/// Time between two tries to take the port of the management API.
const API_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

/// Writes a new token for the clients of `listener` and returns it.
fn announce(config: &Config) -> std::io::Result<Tokens> {
    let metrics = config.node.api.metrics_token_file.as_deref();
    let metrics = metrics.map(read_metrics_token).transpose()?;
    let token = heptgon_api::generate_token()?;
    let path = config.node.api.token_path();
    let shared = shared_token_path(std::env::var_os(SHARED_TOKEN_VAR).as_deref())?;
    write_token_files(&path, shared.as_deref(), &token)?;
    tracing::info!(
        bind = %config.node.api.bind,
        token_file = %path.display(),
        shared_token_file = shared.as_ref().map(|p| tracing::field::display(p.display())),
        "management API listening"
    );
    Ok(Tokens {
        api: token,
        metrics,
    })
}

async fn serve_api(
    listener: tokio::net::TcpListener,
    tokens: Tokens,
    backend: Arc<control::Backend>,
    mut stop: watch::Receiver<bool>,
) {
    let shutdown = async move {
        let _ = stop.wait_for(|s| *s).await;
    };
    if let Err(e) = heptgon_api::serve(listener, tokens, backend, shutdown).await {
        tracing::error!(error = %e, "management API stopped");
    }
}

/// Starts the management API. A port that another program has does not keep the gateway from
/// running: it is tried again until it is free.
async fn start_api(
    config: &Config,
    backend: Arc<control::Backend>,
    stop: watch::Receiver<bool>,
) -> std::io::Result<tokio::task::JoinHandle<()>> {
    // Before the token is made: if another program has the port, no reader of the file sends it a valid token.
    let bind = config.node.api.bind;
    match tokio::net::TcpListener::bind(bind).await {
        Ok(listener) => {
            let token = announce(config)?;
            Ok(tokio::spawn(serve_api(listener, token, backend, stop)))
        }
        Err(e) => {
            tracing::error!(error = %e, %bind, "cannot start the management API; trying again");
            let config = config.clone();
            Ok(tokio::spawn(async move {
                let listener = loop {
                    tokio::time::sleep(API_RETRY).await;
                    if let Ok(listener) = tokio::net::TcpListener::bind(bind).await {
                        break listener;
                    }
                };
                match announce(&config) {
                    Ok(token) => serve_api(listener, token, backend, stop).await,
                    Err(e) => tracing::error!(error = %e, "cannot start the management API"),
                }
            }))
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.log_format);

    let config = match Config::load(&cli.config) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("invalid configuration\n{e}");
            return ExitCode::from(2);
        }
    };
    let warnings = config.replay_warnings().into_iter();
    for warning in warnings.chain(config.plaintext_password_warnings()) {
        tracing::warn!("{warning}");
    }
    let (mapper, plan) = match runtime::prepare(&config) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::from(e.exit_code());
        }
    };
    let shutdown = match stop_signal() {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "cannot install signal handlers");
            return ExitCode::from(1);
        }
    };
    let status = Arc::new(status::DaemonStatus::new(
        config.node.id.to_string(),
        mapper.sequencer().epoch().to_string(),
    ));
    let initial_hash = match std::fs::read(&cli.config) {
        Ok(bytes) => control::sha256_hex(&bytes),
        Err(_) => String::new(),
    };
    let mapper = Arc::new(Mutex::new(mapper));
    let (reload_tx, reload_rx) = tokio::sync::mpsc::channel(4);
    let backend = Arc::new(control::Backend::new(
        Arc::clone(&status),
        Arc::new(config.clone()),
        reload_tx.clone(),
        Arc::clone(&mapper),
        settings::state_dir(),
    ));
    if let Err(e) = reload_on_sighup(reload_tx) {
        tracing::error!(error = %e, "cannot install the SIGHUP handler");
        return ExitCode::from(1);
    }
    let api = match start_api(&config, Arc::clone(&backend), shutdown.clone()).await {
        Ok(handle) => handle,
        Err(e) => {
            tracing::error!(error = %e, "cannot start the management API");
            return ExitCode::from(1);
        }
    };
    // At start and once a day, for the config that runs then.
    let certificates = tokio::spawn({
        let backend = Arc::clone(&backend);
        async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(86_400));
            loop {
                every.tick().await;
                if let Some(config) = backend.running() {
                    certs::warn_due(&config);
                }
            }
        }
    });
    let problems = tokio::spawn(problems::watch(Arc::clone(&backend)));
    let applied = {
        let backend = Arc::clone(&backend);
        Box::new(move |c: Arc<Config>| backend.set_config(c))
    };
    let result = runtime::run(
        runtime::RunInput {
            config,
            shutdown,
            status,
            supervisor: Settings::default(),
            mapper,
            plan,
            state_dir: settings::state_dir(),
            control: Some(runtime::Control {
                requests: reload_rx,
                config_path: cli.config.clone(),
                initial_hash,
                applied,
            }),
        },
        heptgon_sink_json::client::connect,
    )
    .await;
    api.abort();
    certificates.abort();
    problems.abort();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::from(e.exit_code())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_metrics_token_file_holds_one_long_token() {
        let dir = std::env::temp_dir().join(format!("heptgond-metrics-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token");
        let good = "a".repeat(32);
        std::fs::write(&path, format!("{good}\n")).unwrap();
        assert_eq!(read_metrics_token(&path).unwrap(), good);
        for bad in [String::new(), "a".repeat(31), format!("{good} {good}")] {
            std::fs::write(&path, &bad).unwrap();
            let error = read_metrics_token(&path).unwrap_err().to_string();
            assert!(error.contains("metrics_token_file"), "{error}");
            assert!(bad.is_empty() || !error.contains(&bad), "{error}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(read_metrics_token(&path).is_err());
    }

    #[test]
    fn the_shared_token_path_must_be_absolute_utf8_or_empty() {
        use std::os::unix::ffi::OsStrExt as _;
        let parse = |v: &[u8]| shared_token_path(Some(OsStr::from_bytes(v)));
        assert_eq!(shared_token_path(None).unwrap(), None);
        assert_eq!(parse(b"").unwrap(), None);
        assert_eq!(
            parse(b"/run/x/token").unwrap(),
            Some(PathBuf::from("/run/x/token"))
        );
        for bad in [&b"token"[..], b"./token", b"/run/\xff"] {
            let error = parse(bad).unwrap_err().to_string();
            assert!(error.contains("HEPTGON_SHARED_TOKEN_FILE"), "{error}");
        }
    }
}
