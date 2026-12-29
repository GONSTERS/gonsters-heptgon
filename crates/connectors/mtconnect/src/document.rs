//! The `current` document of an MTConnect agent: data item id to value.

use std::collections::HashMap;

use roxmltree::{Document, Node, ParsingOptions};

/// What an agent writes when it has no value.
pub(crate) const UNAVAILABLE: &str = "UNAVAILABLE";
/// Longest value text kept.
const MAX_TEXT: usize = 4096;
// The XML parser copies inherited namespaces into every element that declares one, and compares
// the attributes of a tag in pairs. Both are bounded before it sees the text.
const MAX_NAMESPACES: usize = 64;
// shortcut: counts every '=' between two '<', text included; parse the tags if a real agent hits it.
const MAX_ATTRIBUTES: usize = 256;
/// Most elements, texts and comments of a document.
const MAX_NODES: u32 = 500_000;

fn bounded(text: &str) -> bool {
    text.matches("xmlns").count() <= MAX_NAMESPACES
        && text
            .split('<')
            .all(|tag| tag.matches('=').count() <= MAX_ATTRIBUTES)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) value: String,
    pub(crate) timestamp: String,
}

/// Severity of a condition element.
fn rank(name: &str) -> u8 {
    match name {
        "Fault" => 3,
        "Warning" => 2,
        "Normal" => 1,
        _ => 0,
    }
}

/// Parses a `MTConnectStreams` document; `None` for anything else. A document type definition is
/// refused by the parser, so no entities are expanded.
pub(crate) fn parse(text: &str) -> Option<HashMap<String, Item>> {
    if !bounded(text) {
        return None;
    }
    let options = ParsingOptions {
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(text, options).ok()?;
    if doc.root_element().tag_name().name() != "MTConnectStreams" {
        return None;
    }
    let mut out: HashMap<String, Item> = HashMap::new();
    for node in doc.descendants().filter(Node::is_element) {
        let Some(id) = node.attribute("dataItemId") else {
            continue;
        };
        let name = node.tag_name().name();
        let condition = node
            .parent_element()
            .is_some_and(|p| p.tag_name().name() == "Condition");
        // A condition's value is its element name; several may be active for one item.
        let value = match (condition, name) {
            (true, "Unavailable") => UNAVAILABLE,
            (true, _) => name,
            (false, _) => node.text().unwrap_or("").trim(),
        };
        if value.len() > MAX_TEXT {
            continue;
        }
        if condition && out.get(id).is_some_and(|i| rank(&i.value) >= rank(value)) {
            continue;
        }
        out.insert(
            id.to_owned(),
            Item {
                value: value.to_owned(),
                timestamp: node.attribute("timestamp").unwrap_or("").to_owned(),
            },
        );
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn items_and_the_most_severe_condition_are_taken() {
        let doc = parse(
            r#"<MTConnectStreams xmlns="urn:mtconnect.org:MTConnectStreams:2.0"><Streams><DeviceStream>
            <ComponentStream><Samples><Position dataItemId="x" timestamp="t"> 1.5 </Position></Samples>
            <Condition><Warning dataItemId="c"/><Fault dataItemId="c">hot</Fault><Normal dataItemId="c"/>
            <Unavailable dataItemId="d"/></Condition></ComponentStream></DeviceStream></Streams></MTConnectStreams>"#,
        )
        .unwrap_or_default();
        assert_eq!(doc["x"].value, "1.5");
        assert_eq!(doc["c"].value, "Fault");
        assert_eq!(doc["d"].value, UNAVAILABLE);
    }

    #[test]
    fn entity_bombs_and_other_documents_are_refused() {
        let bomb =
            r#"<!DOCTYPE a [<!ENTITY b "bbbbbbbbbb">]><MTConnectStreams>&b;</MTConnectStreams>"#;
        assert!(parse(bomb).is_none());
        assert!(parse("<MTConnectError/>").is_none());
    }

    #[test]
    fn documents_that_would_stall_or_exhaust_the_parser_are_refused() {
        let doc = |inside: String| format!("<MTConnectStreams{inside}</MTConnectStreams>");
        let spaces: String = (0..=MAX_NAMESPACES)
            .map(|i| format!(" xmlns:p{i}='u'"))
            .collect();
        assert!(parse(&doc(format!("{spaces}>"))).is_none());
        let attributes: String = (0..=MAX_ATTRIBUTES).map(|i| format!(" a{i}=''")).collect();
        assert!(parse(&doc(format!("><a{attributes}/>"))).is_none());
        // A '<' in a value must not split one tag into several that each pass.
        let split: String = (0..=MAX_ATTRIBUTES).map(|i| format!(" a{i}='<'")).collect();
        assert!(parse(&doc(format!("><a{split}/>"))).is_none());
        let most: String = (0..MAX_ATTRIBUTES).map(|i| format!(" a{i}=''")).collect();
        assert!(parse(&doc(format!("><a{most}/>"))).is_some());
    }

    /// The connector takes 8 MiB. Parsing cannot be stopped by a time limit.
    #[test]
    fn many_small_parts_are_parsed_in_time() {
        for part in [
            "<a/>",
            "<![CDATA[a]]>",
            "a<!---->",
            "a<?b?>",
            "&#97;",
            "a<![CDATA[]]>",
        ] {
            let begun = std::time::Instant::now();
            let _ = parse(&format!(
                "<MTConnectStreams><a dataItemId='x'>{}</a></MTConnectStreams>",
                part.repeat(8 * 1024 * 1024 / part.len())
            ));
            let took = begun.elapsed();
            assert!(took.as_secs() < 20, "{part}: {took:?}");
        }
    }

    proptest! {
        #[test]
        fn random_text_never_panics(text in "\\PC{0,200}") {
            let _ = parse(&text);
        }
    }
}
