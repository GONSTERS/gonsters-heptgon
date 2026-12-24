//! Lists the built pages in `web/dist` for `src/assets.rs` (ADR-0030).

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const REQUIRE: &str = "HEPTGON_UI_REQUIRE_WEB";

fn files(dir: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            files(&path, found)?;
        } else {
            found.push(path);
        }
    }
    Ok(())
}

/// A Rust expression: the path in the address and the content of each file, or none without a
/// complete web build.
pub(crate) fn generate(dist: &Path, required: bool) -> Result<String, Box<dyn Error>> {
    if !dist.join("index.html").is_file() {
        if required {
            return Err(format!(
                "{REQUIRE}=1, but {}/index.html is missing. In crates/heptgon-ui/web run: \
                 npm ci --ignore-scripts && npm run build",
                dist.display()
            )
            .into());
        }
        return Ok("&[]".into());
    }
    let mut found = Vec::new();
    files(dist, &mut found)?;
    found.sort();
    let mut list = String::from("&[\n");
    for file in &found {
        let path = file.strip_prefix(dist)?.to_str().ok_or("not UTF-8")?;
        writeln!(
            list,
            "({:?}, include_bytes!({file:?})),",
            format!("/{path}")
        )?;
    }
    list.push(']');
    Ok(list)
}

fn main() -> Result<(), Box<dyn Error>> {
    let web = Path::new(&std::env::var("CARGO_MANIFEST_DIR")?).join("web");
    let dist = web.join("dist");
    // Cargo takes a missing path for a change each time, so without a build it watches the parent.
    let watched = if dist.exists() { &dist } else { &web };
    println!("cargo::rerun-if-changed={}", watched.display());
    println!("cargo::rerun-if-env-changed={REQUIRE}");
    let required = std::env::var(REQUIRE).is_ok_and(|value| value == "1");
    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("assets.rs");
    std::fs::write(out, generate(&dist, required)?)?;
    Ok(())
}
