//! `heptgonctl`: the Heptgon command-line management tool.
//!
//! Phase 1: `validate` and `schema` (FR-M01). `status` follows with the API (FR-M04).

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use heptgon_config::Config;

/// Heptgon command-line management tool.
#[derive(Debug, Parser)]
#[command(name = "heptgonctl", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check a config file offline and list every problem. Exit 0 if valid, 2 if not.
    Validate {
        /// Path to the YAML config file.
        file: PathBuf,
        /// Also resolve secret references (environment variables, secret files).
        #[arg(long)]
        check_secrets: bool,
    },
    /// Print the JSON Schema of the config file.
    Schema,
}

/// Exit code for an invalid configuration.
const EXIT_CONFIG: u8 = 2;

fn run(cli: &Cli, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match &cli.command {
        Command::Schema => {
            let _ = out.write_all(heptgon_config::json_schema().as_bytes());
            0
        }
        Command::Validate {
            file,
            check_secrets,
        } => match Config::load(file) {
            Err(e) => {
                let _ = writeln!(err, "{e}");
                EXIT_CONFIG
            }
            Ok(config) => {
                let mut failed = false;
                if *check_secrets {
                    for sink in &config.sinks {
                        if let Some(Err(e)) = sink.password.as_ref().map(|p| p.resolve()) {
                            let _ = writeln!(err, "sink '{}': password: {e}", sink.id);
                            failed = true;
                        }
                    }
                }
                if failed {
                    return EXIT_CONFIG;
                }
                let points: usize = config.connections.iter().map(|c| c.points.len()).sum();
                let _ = writeln!(
                    out,
                    "{}: ok ({} sink(s), {} connection(s), {points} point(s))",
                    file.display(),
                    config.sinks.len(),
                    config.connections.len(),
                );
                0
            }
        },
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    ExitCode::from(run(&cli, &mut std::io::stdout(), &mut std::io::stderr()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn exec(args: &[&str]) -> (u8, String, String) {
        let cli = Cli::try_parse_from(args).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&cli, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn example() -> String {
        format!(
            "{}/../../examples/sim-demo.yaml",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn validates_the_example() {
        let (code, out, err) = exec(&["heptgonctl", "validate", &example()]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert!(
            out.contains(": ok (1 sink(s), 1 connection(s), 4 point(s))"),
            "{out}"
        );
    }

    #[test]
    fn invalid_file_exits_2_with_all_problems() {
        let dir = std::env::temp_dir().join(format!("heptgonctl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.yaml");
        let text = std::fs::read_to_string(example())
            .unwrap()
            .replace("qos: 1", "qos: 7")
            .replace("type: bool", "type: boolx");
        std::fs::write(&path, text).unwrap();
        let (code, out, err) = exec(&["heptgonctl", "validate", path.to_str().unwrap()]);
        assert_eq!(code, 2);
        assert_eq!(out, "");
        assert!(err.contains("2 problems"), "{err}");
        assert!(err.contains("sinks[0].qos"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_file_exits_2() {
        let (code, _, err) = exec(&["heptgonctl", "validate", "/nonexistent/x.yaml"]);
        assert_eq!(code, 2);
        assert!(err.contains("cannot open"), "{err}");
    }

    #[test]
    fn check_secrets_reports_unset_variable() {
        let dir = std::env::temp_dir().join(format!("heptgonctl-s-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.yaml");
        let text = std::fs::read_to_string(example()).unwrap().replace(
            "    qos: 1",
            "    qos: 1\n    username: u\n    password: ${env:HEPTGON_CTL_TEST_UNSET}",
        );
        std::fs::write(&path, text).unwrap();
        let p = path.to_str().unwrap();
        assert_eq!(exec(&["heptgonctl", "validate", p]).0, 0);
        let (code, _, err) = exec(&["heptgonctl", "validate", p, "--check-secrets"]);
        assert_eq!(code, 2);
        assert!(err.contains("HEPTGON_CTL_TEST_UNSET"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn schema_prints_json() {
        let (code, out, _) = exec(&["heptgonctl", "schema"]);
        assert_eq!(code, 0);
        assert!(out.starts_with('{') && out.ends_with("}\n"));
    }
}
