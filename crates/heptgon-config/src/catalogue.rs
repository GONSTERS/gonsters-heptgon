//! The list of what a gateway publishes, from its configuration: as CSV and as AsyncAPI 3.0.
//!
//! For the people who consume the data. It names topics, types and units, never a device address
//! or a secret.

use heptgon_core::topic::Branch;
use serde_json::{Map, Value as Json, json};

use crate::model::{Config, ConnectionConfig, PointConfig};

/// The JSON UNS schema of a `data` payload.
const DATA_SCHEMA: &str = include_str!("../../../schemas/json-uns/v1/data.schema.json");
/// The JSON UNS schema of a `meta` payload.
const META_SCHEMA: &str = include_str!("../../../schemas/json-uns/v1/meta.schema.json");

struct Entry<'a> {
    connection: &'a ConnectionConfig,
    point: &'a PointConfig,
    data: String,
    meta: String,
}

impl Entry<'_> {
    fn kind(&self) -> String {
        match self.point.data_type.item() {
            Some(item) => format!("{} of {}", self.point.data_type.name(), item.name()),
            None => self.point.data_type.name().to_owned(),
        }
    }
}

fn entries(config: &Config) -> impl Iterator<Item = Entry<'_>> {
    let namespace = config.namespace();
    config.connections.iter().flat_map(move |connection| {
        let namespace = namespace.clone();
        connection.points.iter().filter_map(move |point| {
            let id = connection.point_id(point);
            // The loader has refused a config whose topics cannot be built.
            Some(Entry {
                connection,
                point,
                data: namespace.point_topic(Branch::Data, &id).ok()?,
                meta: namespace.point_topic(Branch::Meta, &id).ok()?,
            })
        })
    })
}

/// One cell of a CSV file. A cell a spreadsheet would run as a formula gets a `'` first: much
/// of what Heptgon exports is text from a config file or a device.
#[must_use]
pub fn csv_field(text: &str) -> String {
    let inert = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if inert.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", inert.replace('"', "\"\""))
    } else {
        inert
    }
}

/// One line for each point: where it is published and what it is.
#[must_use]
pub fn csv(config: &Config) -> String {
    let mut out = String::from(
        "data_topic,meta_topic,type,unit,description,connection,connector,interval_ms,computed\n",
    );
    for e in entries(config) {
        let cells = [
            csv_field(&e.data),
            csv_field(&e.meta),
            csv_field(&e.kind()),
            csv_field(e.point.unit.as_deref().unwrap_or_default()),
            csv_field(e.point.description.as_deref().unwrap_or_default()),
            csv_field(e.connection.id.as_str()),
            csv_field(e.connection.connector.as_str()),
            e.point.interval.as_millis().to_string(),
            e.point.derived.is_some().to_string(),
        ];
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out
}

fn payload(schema: &str) -> Json {
    let mut schema: Json = serde_json::from_str(schema).unwrap_or(Json::Null);
    // The names of a file of its own mean nothing inside another document.
    if let Some(object) = schema.as_object_mut() {
        object.remove("$id");
        object.remove("$schema");
    }
    schema
}

/// An AsyncAPI 3.0 document: one channel for each topic of each point.
#[must_use]
pub fn asyncapi(config: &Config) -> String {
    let mut channels = Map::new();
    for (i, e) in entries(config).enumerate() {
        for (branch, topic) in [("data", &e.data), ("meta", &e.meta)] {
            let mut channel = json!({
                "address": topic,
                "messages": { branch: { "$ref": format!("#/components/messages/{branch}") } },
                "x-type": e.kind(),
            });
            if let Some(object) = channel.as_object_mut() {
                if let Some(unit) = &e.point.unit {
                    object.insert("x-unit".into(), json!(unit));
                }
                if let Some(description) = &e.point.description {
                    object.insert("description".into(), json!(description));
                }
            }
            channels.insert(format!("{branch}{i}"), channel);
        }
    }
    let message = |schema| json!({ "contentType": "application/json", "payload": payload(schema) });
    let document = json!({
        "asyncapi": "3.0.0",
        "info": {
            "title": format!(
                "UNS of {}/{} (gateway {})",
                config.node.enterprise, config.node.site, config.node.id
            ),
            "version": "1.0.0",
            "description": "Topics that this gateway publishes on its JSON UNS outputs.",
        },
        "channels": channels,
        "components": {
            "messages": { "data": message(DATA_SCHEMA), "meta": message(META_SCHEMA) },
        },
    });
    format!("{document:#}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "
node: { id: gw1, enterprise: acme, site: plant, hierarchy: [line, asset] }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]
connections:
  - id: press
    connector: sim
    asset: l1/press
    points:
      - { path: temp/c, address: counter, type: float32, unit: degC, description: '=sum, \"hot\"' }
      - { path: double, type: float64, expression: '[temp/c] * 2' }
";

    fn config() -> Config {
        Config::parse(YAML).unwrap_or_else(|e| unreachable!("{e}"))
    }

    #[test]
    fn a_line_for_each_point() {
        assert_eq!(
            csv(&config()),
            "data_topic,meta_topic,type,unit,description,connection,connector,interval_ms,computed\n\
             acme/plant/l1/press/data/temp/c,acme/plant/l1/press/meta/temp/c,float32,degC,\
             \"'=sum, \"\"hot\"\"\",press,sim,1000,false\n\
             acme/plant/l1/press/data/double,acme/plant/l1/press/meta/double,float64,,,press,sim,1000,true\n"
        );
    }

    #[test]
    fn asyncapi_has_a_channel_for_data_and_meta_of_each_point() {
        let document: Json =
            serde_json::from_str(&asyncapi(&config())).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(document["asyncapi"], "3.0.0");
        let channels = &document["channels"];
        assert_eq!(channels.as_object().map(Map::len), Some(4));
        assert_eq!(
            channels["data0"]["address"],
            "acme/plant/l1/press/data/temp/c"
        );
        assert_eq!(channels["data0"]["x-unit"], "degC");
        assert_eq!(
            channels["meta1"]["address"],
            "acme/plant/l1/press/meta/double"
        );
        for message in ["data", "meta"] {
            let payload = &document["components"]["messages"][message]["payload"];
            assert_eq!(payload["type"], "object", "{payload}");
        }
        // Neither the device address nor the broker is in it.
        let text = asyncapi(&config());
        assert!(!text.contains("counter") && !text.contains("127.0.0.1"));
    }
}
