//! `heptgon-ui`: the web UI service of Heptgon, separate from the daemon (ADR-0029, ADR-0032).

pub mod agents;
mod apply;
mod assets;
pub mod daemon;
mod files;
mod first_run;
pub mod fleet;
mod limiter;
mod mcp;
pub mod oidc;
mod proposals;
pub mod server;
mod sessions;
pub mod settings;
pub mod setup;
pub mod sso;
pub mod store;
mod stream;
pub mod tls;
mod update;
pub mod users;

/// How long the shutdown waits for an apply that runs: its worst case, which is a check, the
/// reload and the reload that puts the old file back. What agents have started is waited for in
/// the same time; it is cut after 120 s. `TimeoutStopSec` of the unit and
/// `stop_grace_period` of the container have to be longer; a test checks that.
pub const SETTLE_LIMIT: std::time::Duration = std::time::Duration::from_secs(
    3 * daemon::POST_LIMIT.as_secs() + 2 * apply::BUSY_WAIT.as_secs() + 10,
);
