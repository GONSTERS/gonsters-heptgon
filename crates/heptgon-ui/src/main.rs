//! `heptgon-ui`: command line of the Heptgon web UI service.
//!
//! Exit codes: 0 ok, 2 for an invalid settings file and for `serve` without users, without a usable
//! certificate or without its address, 1 otherwise.

use std::io::{BufRead as _, Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use heptgon_ui::server::{self, AppState};
use heptgon_ui::settings::{DEFAULT_PATH, Settings};
use heptgon_ui::tls;
use heptgon_ui::users::{self, Role, UserStore};

const EXIT_CONFIG: u8 = 2;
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
    /// Manage the local accounts.
    #[command(subcommand)]
    User(UserCommand),
    /// Manage the TLS certificate.
    #[command(subcommand)]
    Cert(CertCommand),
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
        std::io::stdin()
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
/// with a link. The process is replaced by one that runs as the owner, without any groups of root.
fn become_owner(state_dir: &Path) -> Result<(), Failure> {
    let uid = effective_uid().ok_or_else(|| failed("cannot read /proc/self/status"))?;
    if uid != 0 {
        return Ok(());
    }
    let owner = std::fs::metadata(state_dir)
        .map_err(|e| failed(format!("{}: {e}", state_dir.display())))?;
    if owner.uid() == 0 {
        return Ok(());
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
    // Returns only if it failed.
    let error = std::process::Command::new(program)
        .args(std::env::args_os().skip(1))
        .env(SWITCHED, "1")
        .uid(owner.uid())
        .gid(owner.gid())
        .exec();
    Err(cannot(&error))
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

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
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
    let signals = signal(SignalKind::terminate())
        .and_then(|term| Ok((term, signal(SignalKind::interrupt())?)));
    let (mut term, mut int) =
        signals.map_err(|e| failed(format!("cannot install signal handlers: {e}")))?;
    let cannot_listen = |e| {
        let message = format!("cannot listen on {}: {e}", settings.listen);
        (EXIT_CONFIG, message)
    };
    let listener = tokio::net::TcpListener::bind(settings.listen)
        .await
        .map_err(cannot_listen)?;
    let listen = listener.local_addr().map_err(cannot_listen)?;
    init_logging();
    tracing::info!(%listen, tls = tls.is_some(), "web UI listening");
    let stop = async {
        tokio::select! {
            _ = term.recv() => tracing::info!("SIGTERM received"),
            _ = int.recv() => tracing::info!("SIGINT received"),
        }
    };
    server::serve(
        listener,
        tls,
        server::app(AppState::new(settings, users)),
        stop,
    )
    .await;
    Ok(())
}

fn run(config: &Path, command: Command) -> Result<String, Failure> {
    let settings = Settings::load(config).map_err(|e| (EXIT_CONFIG, e.to_string()))?;
    become_owner(&settings.state_dir)?;
    match command {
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
            let _ = std::io::stdout().write_all(out.as_bytes());
            ExitCode::SUCCESS
        }
        Err((code, message)) => {
            let _ = writeln!(std::io::stderr(), "{message}");
            ExitCode::from(code)
        }
    }
}
