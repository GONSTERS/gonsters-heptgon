//! Memory of an edit of a hostile text. Alone in its binary: it reads the peak of the process.

#![allow(clippy::unwrap_used)]

/// Peak resident memory in KiB.
fn peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// `anchor` as the scalar `&x`, used 4000 more times in the item `j`.
fn aliased(anchor: &str) -> String {
    // The parser wants one anchor for every ten aliases.
    let anchors: Vec<String> = (0..500).map(|i| format!("&y{i} 1")).collect();
    let text = format!(
        "a: &x {anchor}\nd: [{}]\nsinks:\n  - id: j\n    type: mqtt-json\n    c: [{}]\n",
        anchors.join(", "),
        vec!["*x"; 4000].join(", ")
    );
    assert!(text.len() < 1 << 20, "{}", text.len());
    text
}

#[track_caller]
fn assert_small(case: &str) {
    assert!(peak_kib() < 300 << 10, "{case}: {} KiB", peak_kib());
}

#[test]
fn aliases_do_not_copy_the_source_of_a_scalar() {
    // Much source for a short value: line continuations, and block scalars with a tag.
    let gap = format!("{}\\\n", " ".repeat(99)).repeat(9000);
    let lines = "\n".repeat(900_000);
    for (case, anchor) in [
        ("quoted", format!("\"a\\\n{gap}b\"")),
        ("int", format!("!!int |-\n  5\n{lines}")),
        ("folded int", format!("!!int >-\n  5\n{lines}")),
        ("bool", format!("!!bool |-\n  true\n{lines}")),
    ] {
        let (_, sinks, _) = heptgon_config::items(&aliased(&anchor)).unwrap();
        assert_eq!(sinks.len(), 1);
        assert_small(case);
    }
}
