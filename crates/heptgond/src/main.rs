//! `heptgond`: the Heptgon edge connectivity daemon.
//!
//! **Status:** Phase 0 stub. It parses `--version`/`--help` and exits.

#[allow(
    dead_code,
    reason = "wired into the daemon runtime in the pipeline wiring task"
)]
mod pipeline;

use clap::Parser;

/// Heptgon edge connectivity daemon.
#[derive(Debug, Parser)]
#[command(name = "heptgond", version, about)]
struct Cli {}

#[tokio::main]
async fn main() {
    let _cli = Cli::parse();
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
