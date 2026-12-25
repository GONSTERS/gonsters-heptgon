//! Memory of an edit of a hostile text. Alone in its binary: it reads the peak of the process.

#![allow(clippy::unwrap_used)]

/// Peak resident memory in KiB.
fn peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn aliases_do_not_copy_the_source_of_a_scalar() {
    // A scalar of 900 KB of source that reads as "ab", used 4000 more times.
    let gap = format!("{}\\\n", " ".repeat(99)).repeat(9000);
    // The parser wants one anchor for every ten aliases.
    let anchors: Vec<String> = (0..500).map(|i| format!("&y{i} 1")).collect();
    let text = format!(
        "a: &x \"a\\\n{gap}b\"\nd: [{}]\nc: [{}]\nsinks:\n  - id: j\n    type: mqtt-json\n",
        anchors.join(", "),
        vec!["*x"; 4000].join(", ")
    );
    assert!(text.len() < 1 << 20);
    let (_, sinks, _) = heptgon_config::items(&text).unwrap();
    assert_eq!(sinks.len(), 1);
    assert!(peak_kib() < 300 << 10, "{} KiB", peak_kib());
}
