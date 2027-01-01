//! The files of `deploy/monitoring` name metrics that `heptgond` has (FR-M06).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::Path;

/// Every `heptgon_…` word of `text`.
fn names(text: &str) -> BTreeSet<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| word.starts_with("heptgon_"))
        .collect()
}

#[test]
fn the_monitoring_files_name_only_metrics_that_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sources: Vec<String> = ["src/status.rs", "src/certs.rs"]
        .iter()
        .map(|file| std::fs::read_to_string(root.join(file)).unwrap())
        .collect();
    // The names are the string literals of the code that writes the page.
    let exported: BTreeSet<&str> = sources
        .iter()
        .flat_map(|source| source.split("#[cfg(test)]").next().unwrap().split('"'))
        .filter(|s| s.starts_with("heptgon_"))
        .collect();
    let dir = root.join("../../deploy/monitoring");
    for file in ["heptgon-alerts.yml", "heptgon-dashboard.json"] {
        let text = std::fs::read_to_string(dir.join(file)).expect(file);
        let used = names(&text);
        assert!(!used.is_empty(), "{file} names no metric");
        for name in used {
            let metric = ["_bucket", "_sum", "_count"]
                .iter()
                .find_map(|end| name.strip_suffix(end))
                .filter(|base| exported.contains(base))
                .unwrap_or(name);
            assert!(exported.contains(metric), "{file}: no metric {name}");
        }
    }
}
