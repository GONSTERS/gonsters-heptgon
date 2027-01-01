//! `heptgon-ui`: command line of the Heptgon web UI service.
//!
//! Exit codes: 0 ok, 2 for an invalid settings file and for `serve` without users or without a
//! usable certificate, 1 otherwise.

use std::io::{self, BufRead as _, Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use heptgon_ui::server::{self, AppState};
use heptgon_ui::settings::{DEFAULT_PATH, Settings};
use heptgon_ui::setup;
use heptgon_ui::tls;
use heptgon_ui::users::{self, Role, UserStore};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const EXIT_CONFIG: u8 = 2;
const HEALTH_LIMIT: Duration = Duration::from_secs(4);
/// Set for the process that replaces a root one, so that it cannot happen twice.
const SWITCHED: &str = "HEPTGON_UI_SWITCHED";

/// Heptgon web UI service.
#[derive(Debug, Parser)]
#[command(name = "heptgon-ui", version, about)]
struct Cli {
    /// Settings file.
    #[arg(short, long, global = true, value_name = "FILE", default_value = DEFAULT_PATH)]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the web UI.
    Serve,
    /// Ask the running web UI whether it answers, for the health check of a container. Exit code 0:
    /// yes, 1: no, 2: the settings cannot be used.
    Health,
    /// Manage the local accounts.
    #[command(subcommand)]
    User(UserCommand),
    /// Manage the TLS certificate.
    #[command(subcommand)]
    Cert(CertCommand),
    /// Let the web UI change the daemon's config file (`config_file` in the settings). Run as root.
    Setup {
        /// Put the file back, with its original owner and mode.
        #[arg(long)]
        undo: bool,
    },
}

#[derive(Debug, Subcommand)]
enum UserCommand {
    /// Add a user. Asks for the password twice.
    Add {
        /// 1 to 32 characters of a-z, 0-9, `.`, `_` and `-`.
        name: String,
        /// What the user may do.
        #[arg(long)]
        role: RoleArg,
        /// Read the password from one line of standard input instead.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Remove a user.
    Remove {
        /// User name.
        name: String,
    },
    /// List the users and their roles.
    List,
}

#[derive(Debug, Subcommand)]
enum CertCommand {
    /// Create a self-signed certificate and print its SHA-256 fingerprint.
    Create {
        /// Name or IP address browsers use to reach the service. Repeat for more.
        #[arg(long = "host", required = true, value_name = "NAME")]
        hosts: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RoleArg {
    Viewer,
    Engineer,
}

/// The exit code and the message for standard error.
type Failure = (u8, String);

fn failed(e: impl std::fmt::Display) -> Failure {
    (1, e.to_string())
}

fn read_password(stdin: bool) -> Result<String, Failure> {
    if stdin {
        let mut line = String::new();
        // Longer than any allowed password, so a longer one is still refused.
        io::stdin()
            .lock()
            .take(4096)
            .read_line(&mut line)
            .map_err(|e| failed(format!("cannot read the password: {}", e.kind())))?;
        let line = line.strip_suffix('\n').unwrap_or(&line);
        return Ok(line.strip_suffix('\r').unwrap_or(line).to_owned());
    }
    let ask = |prompt| {
        rpassword::prompt_password(prompt)
            .map_err(|e| failed(format!("cannot read the password: {}", e.kind())))
    };
    let password = ask("Password: ")?;
    if ask("Password again: ")? != password {
        return Err(failed("the passwords differ"));
    }
    Ok(password)
}

fn effective_uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Root does not work in a directory that another user owns: that user could lead it elsewhere
/// with a link. A process that runs as the owner, without any groups of root, does the work. It
/// does not get root's terminal: it could type into it. Root reads what has to be typed and
/// hands it over, and prints what comes back. `Some`: the work was done there, with this code.
fn become_owner(state_dir: &Path, command: &Command) -> Result<Option<i32>, Failure> {
    let uid = effective_uid().ok_or_else(|| failed("cannot read /proc/self/status"))?;
    if uid != 0 {
        return Ok(None);
    }
    let owner = std::fs::metadata(state_dir)
        .map_err(|e| failed(format!("{}: {e}", state_dir.display())))?;
    if owner.uid() == 0 {
        return Ok(None);
    }
    let cannot = |e: &dyn std::fmt::Display| {
        failed(format!(
            "cannot switch to the owner of {} (uid {}): {e}",
            state_dir.display(),
            owner.uid()
        ))
    };
    if std::env::var_os(SWITCHED).is_some() {
        return Err(cannot(&"still root after the switch"));
    }
    let program = std::env::current_exe().map_err(|e| cannot(&e))?;
    let mut arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let typed = match command {
        Command::User(UserCommand::Add { password_stdin, .. }) => {
            if !password_stdin {
                arguments.push("--password-stdin".into());
            }
            Some(read_password(*password_stdin)?)
        }
        _ => None,
    };
    // A new session has no controlling terminal. The signal ends the process with this one.
    let mut child = std::process::Command::new("/usr/bin/setsid")
        .args(["/usr/bin/setpriv", "--pdeathsig", "TERM"])
        .arg(program)
        .args(arguments)
        .env(SWITCHED, "1")
        // Colours are escape sequences, which are not copied.
        .env("NO_COLOR", "1")
        .uid(owner.uid())
        .gid(owner.gid())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| cannot(&e))?;
    if let Some(mut input) = child.stdin.take()
        && let Some(password) = typed
    {
        // One that does not read has its own message.
        let _ = writeln!(input, "{password}");
    }
    let out = child.stdout.take().map(|from| relay(from, io::stdout()));
    let err = child.stderr.take().map(|from| relay(from, io::stderr()));
    let status = child.wait().map_err(|e| cannot(&e))?;
    for copy in [out, err].into_iter().flatten() {
        let _ = copy.join();
    }
    Ok(Some(status.code().unwrap_or(1)))
}

/// Copies what the other process says to root's terminal, without anything that steers it.
fn relay(
    mut from: impl io::Read + Send + 'static,
    mut to: impl io::Write + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        while let Ok(read @ 1..) = from.read(&mut buffer) {
            let plain = without_controls(&buffer[..read]);
            if to.write_all(&plain).and_then(|()| to.flush()).is_err() {
                break;
            }
        }
    })
}

/// The bytes without control characters, except line ends and tabs. Byte by byte, so C1 controls
/// in UTF-8 lose their lead byte's meaning too.
fn without_controls(bytes: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(bytes.len());
    let mut lead = false;
    for &byte in bytes {
        // 0xC2 0x80..0x9F are the C1 controls.
        if lead && (0x80..0xa0).contains(&byte) {
            plain.pop();
            lead = false;
            continue;
        }
        if byte == b'\n' || byte == b'\t' || !byte.is_ascii_control() {
            plain.push(byte);
        }
        lead = byte == 0xc2;
    }
    plain
}

fn user(settings: &Settings, command: UserCommand) -> Result<String, Failure> {
    let store = UserStore::open(&settings.state_dir).map_err(failed)?;
    match command {
        UserCommand::Add {
            name,
            role,
            password_stdin,
        } => {
            let role = match role {
                RoleArg::Viewer => Role::Viewer,
                RoleArg::Engineer => Role::Engineer,
            };
            users::check_name(&name).map_err(failed)?;
            let password = read_password(password_stdin)?;
            store.add(&name, role, &password).map_err(failed)?;
            Ok(String::new())
        }
        UserCommand::Remove { name } => {
            store.remove(&name).map_err(failed)?;
            Ok(String::new())
        }
        UserCommand::List => Ok(store
            .list()
            .map_err(failed)?
            .iter()
            .map(|(name, role)| format!("{name}\t{}\n", role.as_str()))
            .collect()),
    }
}

fn hand_over(config: &Path, undo: bool) -> Result<String, Failure> {
    if effective_uid() != Some(0) {
        return Err(failed(
            "setup changes owners of files: run it as root, with sudo",
        ));
    }
    // Root does what `config_file` says, so nobody else may be able to write it.
    let settings = Settings::load_trusted(config, 0).map_err(|e| (EXIT_CONFIG, e.to_string()))?;
    let ids = setup::Ids::of_the_packages().map_err(failed)?;
    let step = if undo { setup::undo } else { setup::setup };
    step(&settings.config_file, ids).map_err(failed)
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    // `rmcp` writes the id of a request into its lines as it is: `/mcp` logs its refusals itself.
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,rmcp=off"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .init();
}

async fn answers(settings: &Settings) -> io::Result<()> {
    let mut address = settings.listen;
    if address.ip().is_unspecified() {
        address.set_ip(match address.ip() {
            IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    let stream = TcpStream::connect(address).await?;
    let mut stream: Box<dyn Connection> = match &settings.tls {
        Some(files) => {
            let config = tls::client_config(files).map_err(io::Error::other)?;
            let name = address.ip().into();
            Box::new(TlsConnector::from(config).connect(name, stream).await?)
        }
        None => Box::new(stream),
    };
    let request = b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    stream.write_all(request).await?;
    stream.flush().await?;
    let mut answer = Vec::new();
    // Longer than the status line, shorter than any answer of the service.
    stream.take(64).read_to_end(&mut answer).await?;
    if answer.starts_with(b"HTTP/1.1 200 ") {
        return Ok(());
    }
    let line = String::from_utf8_lossy(&answer);
    let line = line.lines().next().unwrap_or_default();
    Err(io::Error::other(format!("unexpected answer {line:?}")))
}

trait Connection: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Connection for T {}

#[tokio::main(flavor = "current_thread")]
async fn health(settings: &Settings) -> Result<(), Failure> {
    let failed = |e: &dyn std::fmt::Display| failed(format!("{}: {e}", settings.listen));
    match tokio::time::timeout(HEALTH_LIMIT, answers(settings)).await {
        Ok(result) => result.map_err(|e| failed(&e)),
        Err(e) => Err(failed(&e)),
    }
}

/// A log line at start and once a day while the certificate of the pages is about to end.
async fn warn_of_expiry(cert: std::path::PathBuf) {
    loop {
        if let Some(days_left) = tls::expires_soon(&cert, time::OffsetDateTime::now_utc()) {
            tracing::warn!(
                path = %cert.display(),
                days_left,
                "the certificate of the pages expires soon or has expired"
            );
        }
        tokio::time::sleep(std::time::Duration::from_secs(86_400)).await;
    }
}

/// Runs the web server until SIGTERM or SIGINT.
#[tokio::main]
async fn serve(settings: &Settings, users: UserStore) -> Result<(), Failure> {
    use tokio::signal::unix::{SignalKind, signal};
    let tls = match &settings.tls {
        Some(files) => {
            let config = tls::server_config(files).map_err(|e| (EXIT_CONFIG, e.to_string()))?;
            Some(config.into())
        }
        None => None,
    };
    let state = AppState::new(settings, users).map_err(failed)?;
    let signals = signal(SignalKind::terminate())
        .and_then(|term| Ok((term, signal(SignalKind::interrupt())?)));
    let (mut term, mut int) =
        signals.map_err(|e| failed(format!("cannot install signal handlers: {e}")))?;
    let cannot_listen = |e: io::Error| failed(format!("cannot listen on {}: {e}", settings.listen));
    let listener = tokio::net::TcpListener::bind(settings.listen)
        .await
        .map_err(cannot_listen)?;
    let listen = listener.local_addr().map_err(cannot_listen)?;
    init_logging();
    if let Some(fleet) = &settings.fleet
        && fleet.password_file.is_some()
        && !fleet.tls
        && !heptgon_config::model::is_this_host(&fleet.host)
    {
        tracing::warn!(
            "`fleet`: the MQTT password goes over the network without TLS; use mqtts://"
        );
    }
    tracing::info!(%listen, tls = tls.is_some(), "web UI listening");
    if let Some(files) = &settings.tls {
        tokio::spawn(warn_of_expiry(files.cert.clone()));
    }
    let stop = async {
        tokio::select! {
            _ = term.recv() => tracing::info!("SIGTERM received"),
            _ = int.recv() => tracing::info!("SIGINT received"),
        }
    };
    let comparing = state.clone();
    tokio::spawn(async move { comparing.report_running().await });
    let watching = state.clone();
    tokio::spawn(async move { watching.watch_fleet().await });
    server::serve(listener, tls, server::app(state.clone()), stop).await;
    // Killed between writing and putting back, the file would differ from what runs.
    if tokio::time::timeout(heptgon_ui::SETTLE_LIMIT, state.settle())
        .await
        .is_err()
    {
        tracing::warn!("stopped while a config change, or a call of an agent, was not finished");
    }
    Ok(())
}

fn run(config: &Path, command: Command) -> Result<String, Failure> {
    // The one command that works as root.
    if let Command::Setup { undo } = command {
        return hand_over(config, undo);
    }
    let settings = Settings::load(config).map_err(|e| (EXIT_CONFIG, e.to_string()))?;
    if let Some(code) = become_owner(&settings.state_dir, &command)? {
        // It has said everything.
        std::process::exit(code);
    }
    match command {
        Command::Setup { .. } => Ok(String::new()),
        Command::Serve => {
            let store = UserStore::open(&settings.state_dir).map_err(failed)?;
            if store.list().map_err(failed)?.is_empty() {
                let option = if config == Path::new(DEFAULT_PATH) {
                    String::new()
                } else {
                    format!(" --config {}", config.display())
                };
                let note = if settings.state_dir_from_env {
                    format!(
                        "\nFirst set `state_dir` in the settings file (here: {}); \
                         the command does not know it otherwise.",
                        settings.state_dir.display()
                    )
                } else {
                    String::new()
                };
                return Err((
                    EXIT_CONFIG,
                    format!(
                        "there are no users; add one with: heptgon-ui user add <name> --role engineer{option}{note}"
                    ),
                ));
            }
            serve(&settings, store).map(|()| String::new())
        }
        Command::Health => health(&settings).map(|()| String::new()),
        Command::User(command) => user(&settings, command),
        Command::Cert(CertCommand::Create { hosts }) => {
            let created = tls::create(&settings, &hosts).map_err(failed)?;
            let (cert, key) = (created.files.cert.display(), created.files.key.display());
            let mut out = format!(
                "certificate: {cert}\nkey: {key}\nSHA-256 fingerprint: {}\n",
                created.fingerprint
            );
            if settings.tls.is_none() {
                // Debug form: a quoted string that YAML reads back.
                out += &format!(
                    "\nAdd to {}:\ntls:\n  cert: {:?}\n  key: {:?}\n",
                    config.display(),
                    created.files.cert,
                    created.files.key
                );
            }
            Ok(out)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli.config, cli.command) {
        Ok(out) => {
            // A closed pipe is not a failure of the command.
            let _ = io::stdout().write_all(out.as_bytes());
            ExitCode::SUCCESS
        }
        Err((code, message)) => {
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nothing_that_steers_a_terminal_is_copied() {
        let said = "a\x1b[2Jb\rc\u{9b}d\te\nä\u{a0}";
        let plain = super::without_controls(said.as_bytes());
        assert_eq!(String::from_utf8_lossy(&plain), "a[2Jbcd\te\nä\u{a0}");
    }
}
