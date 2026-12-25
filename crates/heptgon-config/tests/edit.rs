//! Changing one connection or sink in the text (FR-U04, ADR-0031).

#![allow(clippy::unwrap_used, clippy::panic)]

use heptgon_config::{Change, Config, EditError, ItemKind, change, items};
use serde_json::{Value, json};

const C: ItemKind = ItemKind::Connection;
const S: ItemKind = ItemKind::Sink;

const BASE: &str = "# head\n\
node: { id: e, enterprise: x, site: y, hierarchy: [line, asset] }\n\
sinks:\n\
\x20 - id: j\n\
\x20   type: mqtt-json\n\
\x20   url: mqtt://127.0.0.1:1883\n\
\x20   queue: { overflow: drop_oldest }\n\
\n\
connections:   # the PLCs\n\
\x20 # first one\n\
\x20 - id: a\n\
\x20   connector: sim\n\
\x20   asset: l/a # beside\n\
\x20   points:\n\
\x20     - { path: p, address: 'counter:step=1', type: int32 }\n\
\n\
\x20 # second one\n\
\x20 - id: b\n\
\x20   connector: sim\n\
\x20   asset: l/b\n\
\x20   points:\n\
\x20     - { path: p, address: 'counter:step=1', type: int32 }\n\
\x20 # third one\n\
\x20 - { id: c, connector: sim, asset: l/c, points: [{ path: p, address: 'counter:step=1', type: int32 }] }\n\
# tail\n";

fn replace(kind: ItemKind, id: &str, value: Value) -> Change {
    Change::Replace {
        kind,
        id: id.to_owned(),
        value,
    }
}

fn remove(kind: ItemKind, id: &str) -> Change {
    Change::Remove {
        kind,
        id: id.to_owned(),
    }
}

fn connection(text: &str, id: &str) -> Value {
    items(text)
        .unwrap()
        .0
        .into_iter()
        .find(|i| i.id == id)
        .unwrap()
        .value
}

/// The text before the item's first line and the text after its last line are unchanged.
fn assert_kept(before: &str, after: &str, first: &str, next: &str) {
    let start = before.find(first).unwrap();
    let end = before.find(next).unwrap_or(before.len());
    assert!(after.starts_with(&before[..start]), "{after}");
    assert!(after.ends_with(&before[end..]), "{after}");
}

#[test]
fn replace_first_middle_and_last_keeps_the_rest() {
    for (id, first, next) in [
        ("a", "  - id: a", "\n  # second one"),
        ("b", "  - id: b", "  # third one"),
        ("c", "  - { id: c", "# tail"),
    ] {
        let mut value = connection(BASE, id);
        value["asset"] = json!("l/new");
        let out = change(BASE, &replace(C, id, value.clone())).unwrap();
        assert_kept(BASE, &out, first, next);
        assert_eq!(connection(&out, id), value);
        Config::parse(&out).unwrap();
    }
}

#[test]
fn unchanged_replace_returns_the_input_and_key_order_stays() {
    for id in ["a", "b", "c"] {
        let value = connection(BASE, id);
        assert_eq!(change(BASE, &replace(C, id, value)).unwrap(), BASE);
    }
    let mut value = connection(BASE, "a");
    value["interval_ms"] = json!(500);
    let out = change(BASE, &replace(C, "a", value)).unwrap();
    let block = "  - id: a\n    connector: sim\n    asset: l/a\n    points:\n      \
                 - { path: p, address: 'counter:step=1', type: int32 }\n    interval_ms: 500\n";
    assert!(out.contains(block), "{out}");
}

#[test]
fn remove_and_add() {
    let out = change(BASE, &remove(C, "b")).unwrap();
    assert!(
        out.contains("# second one\n  # third one\n  - { id: c"),
        "{out}"
    );
    let value = json!({"points": [], "asset": "l/d", "connector": "sim", "id": "d"});
    let out = change(
        BASE,
        &Change::Add {
            kind: C,
            value: value.clone(),
        },
    )
    .unwrap();
    assert!(
        out.ends_with("  - id: d\n    connector: sim\n    asset: l/d\n    points: []\n# tail\n"),
        "{out}"
    );
    assert_eq!(connection(&out, "d"), value);
}

#[test]
fn add_to_a_missing_and_an_empty_list_and_remove_the_only_item() {
    let value = json!({"id": "m"});
    let add = Change::Add { kind: S, value };
    assert_eq!(change("", &add).unwrap(), "sinks:\n  - id: m\n");
    assert_eq!(change("a: 1\n", &add).unwrap(), "a: 1\nsinks:\n  - id: m\n");
    assert_eq!(change("a: 1", &add).unwrap(), "a: 1\nsinks:\n  - id: m");
    for empty in ["sinks: []", "sinks:", "sinks: ~"] {
        let text = format!("{empty} # c\nz: 1\n");
        assert_eq!(
            change(&text, &add).unwrap(),
            "sinks: # c\n  - id: m\nz: 1\n"
        );
    }
    let one = "sinks: # c\n# keep\n  - id: m\nz: 1\n";
    assert_eq!(
        change(one, &remove(S, "m")).unwrap(),
        "sinks: [] # c\n# keep\nz: 1\n"
    );
}

#[test]
fn line_ends_bom_and_final_newline_stay() {
    let crlf = format!("\u{feff}{}", BASE.replace('\n', "\r\n"));
    for text in [
        crlf.as_str(),
        crlf.trim_end_matches("\r\n# tail\r\n"),
        BASE.trim_end_matches("\n# tail\n"),
    ] {
        let mut value = connection(text, "c");
        assert_eq!(change(text, &replace(C, "c", value.clone())).unwrap(), text);
        value["asset"] = json!("l/new");
        let out = change(text, &replace(C, "c", value.clone())).unwrap();
        assert_eq!(out.ends_with('\n'), text.ends_with('\n'), "{out:?}");
        assert_eq!(out.contains("\r\n"), text.contains('\r'));
        if text.contains('\r') {
            assert_eq!(
                out.matches('\n').count(),
                out.matches("\r\n").count(),
                "{out:?}"
            );
        }
        assert!(out.starts_with(&text[..text.find("  - { id: c").unwrap()]));
        assert_eq!(connection(&out, "c"), value);
        let gone = change(text, &remove(C, "c")).unwrap();
        assert_eq!(gone.ends_with('\n'), text.ends_with('\n'), "{gone:?}");
        let added = change(
            text,
            &Change::Add {
                kind: C,
                value: json!({"id": "d"}),
            },
        )
        .unwrap();
        assert_eq!(added.ends_with('\n'), text.ends_with('\n'), "{added:?}");
    }
}

#[test]
fn awkward_strings_round_trip() {
    let words = [
        "yes",
        "no",
        "on",
        "off",
        "y",
        "n",
        "true",
        "False",
        "null",
        "Null",
        "~",
        "",
        " ",
        " a",
        "a ",
        "007",
        "1.0",
        "-0",
        "1e3",
        "0x1F",
        "1_000",
        ".5",
        ".nan",
        ".inf",
        "a: b",
        "a:",
        "a #b",
        "#a",
        "- a",
        "? a",
        "[a]",
        "{a}",
        "&a",
        "*a",
        "!a",
        "|",
        ">",
        "%a",
        "@a",
        "`a",
        "\"",
        "'",
        "it's \"q\"",
        "a\\b",
        "a\nb",
        "a\n",
        "\n",
        "a\r\nb",
        "a\tb",
        "${env:X}",
        "${file:/x}",
        "---",
        "...",
        "a,b",
        "é 日本 🙂",
        "a\u{0}b",
        "a\u{7f}b",
        "a\u{85}b",
        "a\u{2028}b",
        "a\u{feff}b",
        "<<",
        "12:30",
        "2026-01-01",
        "mqtt://h:1",
        "l/a",
    ];
    // And random ones from the characters that matter in YAML.
    let alphabet: Vec<char> = "a1 :#-?[]{},&*!|>'\"%@`~.\n\t\\$é".chars().collect();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let random: Vec<String> = (0..2000)
        .map(|_| {
            let len = next() % 8;
            (0..len)
                .map(|_| alphabet[next() as usize % alphabet.len()])
                .collect()
        })
        .collect();
    for word in words.iter().map(|w| (*w).to_owned()).chain(random) {
        let mut params = serde_json::Map::new();
        params.insert(word.clone(), json!(word));
        let value = json!({
            "id": "a", "asset": word, "params": params, "list": [word, [word], {"k": word}],
            "n": 7, "f": 1.5, "t": true, "z": null, "big": 18_446_744_073_709_551_615_u64,
        });
        let out = change(BASE, &replace(C, "a", value.clone()))
            .unwrap_or_else(|e| panic!("{word:?}: {e}"));
        assert_eq!(connection(&out, "a"), value, "{word:?}: {out}");
        assert_eq!(change(&out, &replace(C, "a", value)).unwrap(), out);
    }
}

#[test]
fn spelling_of_untouched_values_stays() {
    let text = "connections:\n  - id: a\n    asset: 007\n    d: yes\n    e: \"x\"\n    f: 1.50\n    g: ~\n    h: !!str 5\n";
    let mut value = connection(text, "a");
    assert_eq!(
        value,
        json!({"id": "a", "asset": "007", "d": "yes", "e": "x", "f": "1.50", "g": null, "h": "5"})
    );
    value["id"] = json!("b");
    let out = change(text, &replace(C, "a", value)).unwrap();
    // Only the tag cannot be kept.
    let expected = text.replace("id: a", "id: b").replace("!!str 5", "\"5\"");
    assert_eq!(out, expected);
}

#[test]
fn hand_written_yaml() {
    // `#` and blank lines inside a block scalar, also at its end.
    let text = "connections:\n  - id: a\n    d: |\n      # not a comment\n\n      # nor this\n  # b\n  - id: b\n";
    let mut value = connection(text, "a");
    assert_eq!(value["d"], json!("# not a comment\n\n# nor this\n"));
    value["id"] = json!("x");
    let out = change(text, &replace(C, "a", value.clone())).unwrap();
    assert!(out.ends_with("  # b\n  - id: b\n"), "{out}");
    assert_eq!(out.matches("nor this").count(), 1, "{out}");
    assert_eq!(connection(&out, "x"), value);

    // Dash at column 0, dash alone on its line, tab after the dash.
    let text = "connections:\n-\n  id: a\n-\tid: b\nz: 1\n";
    assert_eq!(
        change(text, &remove(C, "a")).unwrap(),
        "connections:\n-\tid: b\nz: 1\n"
    );

    // An alias to an anchor in another item is written out; a used anchor cannot be removed.
    let text = "connections:\n  - &base\n    id: a\n    n: 1\n  - <<: *base\n    id: b\n";
    assert_eq!(connection(text, "b"), json!({"id": "b", "n": 1}));
    assert_eq!(
        change(text, &remove(C, "a")),
        Err(EditError::WouldChangeMore)
    );
    let out = change(text, &replace(C, "b", json!({"id": "b", "n": 2}))).unwrap();
    assert_eq!(connection(&out, "a"), json!({"id": "a", "n": 1}));
}

#[test]
fn errors() {
    let dup = "connections:\n  - id: a\n  - id: a\n  - id: b\n";
    assert_eq!(change(dup, &remove(C, "a")), Err(EditError::Duplicate));
    assert_eq!(
        change(
            dup,
            &Change::Add {
                kind: C,
                value: json!({"id": "b"})
            }
        ),
        Err(EditError::Duplicate)
    );
    assert_eq!(
        change(dup, &replace(C, "b", json!({"id": "a"}))),
        Err(EditError::Duplicate)
    );
    assert_eq!(change(dup, &remove(C, "z")), Err(EditError::NotFound));
    assert_eq!(change(dup, &remove(S, "a")), Err(EditError::NotFound));
    for flow in [
        "connections: [{ id: a }]\n",
        "connections:\n  [{ id: a }]\n",
        "{ connections: [{ id: a }] }\n",
    ] {
        assert_eq!(
            change(flow, &remove(C, "a")),
            Err(EditError::FlowStyle),
            "{flow}"
        );
        assert!(!items(flow).unwrap().0[0].editable);
    }
    for bad in [
        "a:\n\tb: 1\n",
        "a: 1\na: 2\n",
        "- 1\n",
        "connections: 5\n",
        "a: *nope\n",
    ] {
        assert!(
            matches!(change(bad, &remove(C, "a")), Err(EditError::Unparsable(_))),
            "{bad}"
        );
        assert!(items(bad).is_err(), "{bad}");
    }
}

#[test]
fn items_lists_both_sections_and_templates() {
    let text = format!("{BASE}templates:\n  z: {{ points: [] }}\n  a: {{ points: [] }}\n");
    let (connections, sinks, templates) = items(&text).unwrap();
    assert_eq!(
        connections
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert!(connections.iter().chain(&sinks).all(|i| i.editable));
    assert_eq!(sinks[0].value["type"], json!("mqtt-json"));
    assert_eq!(templates, ["z", "a"]);
}

#[test]
fn one_line_entries_stay_one_line() {
    let mut text = String::from("connections:\n  - id: a\n    points:\n");
    for i in 0..20_000 {
        text += &format!("      - {{ path: p{i}, address: x, type: int32 }}\n");
    }
    let mut value = connection(&text, "a");
    value["points"][10_000]["type"] = json!("int16");
    value["points"][10_000]["address"] = json!("a,b}");
    if let Some(points) = value["points"].as_array_mut() {
        points.push(json!({"type": "bool", "address": "z", "path": "new"}));
    }
    let out = change(&text, &replace(C, "a", value.clone())).unwrap();
    assert_eq!(connection(&out, "a"), value);
    assert!(out.ends_with("      - { path: new, address: z, type: bool }\n"));
    assert_eq!(out.lines().count(), text.lines().count() + 1);

    value["points"][0]["description"] = json!("d".repeat(200_000));
    assert!(matches!(
        change(&out, &replace(C, "a", value)),
        Err(EditError::Unparsable(_))
    ));
}
