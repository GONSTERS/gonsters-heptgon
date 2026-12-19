//! The YAML shape, as written by operators. Converted and checked by [`crate::load`].

use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Spanned;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawConfig {
    pub(crate) node: RawNode,
    #[serde(default)]
    pub(crate) sinks: Vec<RawSink>,
    #[serde(default)]
    pub(crate) connections: Vec<RawConnection>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawNode {
    #[schemars(with = "String")]
    pub(crate) id: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) enterprise: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) site: Spanned<String>,
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub(crate) hierarchy: Option<Spanned<Vec<String>>>,
    #[serde(default)]
    pub(crate) api: Option<RawApi>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawApi {
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) bind: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) token_file: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSink {
    #[schemars(with = "String")]
    pub(crate) id: Spanned<String>,
    #[serde(rename = "type")]
    #[schemars(with = "String")]
    pub(crate) kind: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) url: Spanned<String>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) mqtt_version: Option<Spanned<String>>,
    #[serde(default)]
    #[schemars(with = "Option<u8>")]
    pub(crate) qos: Option<Spanned<u8>>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) client_id: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) password: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) ca_file: Option<String>,
    #[serde(default)]
    pub(crate) retain: Option<bool>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) heartbeat_s: Option<Spanned<u32>>,
    #[serde(default)]
    pub(crate) include_source_mapping: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawConnection {
    #[schemars(with = "String")]
    pub(crate) id: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) connector: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) asset: Spanned<String>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) interval_ms: Option<Spanned<u32>>,
    #[serde(default)]
    pub(crate) sim: Option<RawSim>,
    #[serde(default)]
    pub(crate) points: Vec<RawPoint>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSim {
    #[serde(default)]
    pub(crate) seed: Option<u64>,
    #[serde(default)]
    pub(crate) source_timestamps: Option<bool>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) disconnect_every_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) disconnect_for_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) read_timeout_every_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) read_timeout_for_s: Option<Spanned<u32>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPoint {
    #[schemars(with = "String")]
    pub(crate) path: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) address: Spanned<String>,
    #[serde(rename = "type")]
    #[schemars(with = "String")]
    pub(crate) data_type: Spanned<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) interval_ms: Option<Spanned<u32>>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) range: Option<RawRange>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawRange {
    #[serde(default)]
    pub(crate) min: Option<f64>,
    #[serde(default)]
    pub(crate) max: Option<f64>,
}
