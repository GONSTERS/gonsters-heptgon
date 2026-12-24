//! The `current` document of an MTConnect agent: data item id to value.

use std::collections::HashMap;

use roxmltree::{Document, Node};

/// What an agent writes when it has no value.
pub(crate) const UNAVAILABLE: &str = "UNAVAILABLE";
/// Longest value text kept.
const MAX_TEXT: usize = 4096;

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
    let doc = Document::parse(text).ok()?;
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

    proptest! {
        #[test]
        fn random_text_never_panics(text in "\\PC{0,200}") {
            let _ = parse(&text);
        }
    }
}
