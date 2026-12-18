//! `heptgonctl`: the Heptgon command-line management tool.
//!
//! **Status:** Phase 0 stub. Subcommands (`validate`, `status`, ...) arrive in Phase 1
//! (FR-M01, FR-M04).

use clap::Parser;

/// Heptgon command-line management tool.
#[derive(Debug, Parser)]
#[command(name = "heptgonctl", version, about)]
struct Cli {}

fn main() {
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
