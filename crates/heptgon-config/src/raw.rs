//! The YAML shape, as written by operators. Converted and checked by [`crate::load`].

use serde::Deserialize;
use serde_saphyr::Spanned;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawConfig {
    pub(crate) node: RawNode,
    #[serde(default)]
    pub(crate) sinks: Vec<RawSink>,
    #[serde(default)]
    pub(crate) connections: Vec<RawConnection>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawNode {
    pub(crate) id: Spanned<String>,
    pub(crate) enterprise: Spanned<String>,
    pub(crate) site: Spanned<String>,
    #[serde(default)]
    pub(crate) hierarchy: Option<Spanned<Vec<String>>>,
    #[serde(default)]
    pub(crate) api: Option<RawApi>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawApi {
    #[serde(default)]
    pub(crate) bind: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) token_file: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSink {
    pub(crate) id: Spanned<String>,
    #[serde(rename = "type")]
    pub(crate) kind: Spanned<String>,
    pub(crate) url: Spanned<String>,
    #[serde(default)]
    pub(crate) mqtt_version: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) qos: Option<Spanned<u8>>,
    #[serde(default)]
    pub(crate) client_id: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    pub(crate) password: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) ca_file: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawConnection {
    pub(crate) id: Spanned<String>,
    pub(crate) connector: Spanned<String>,
    pub(crate) asset: Spanned<String>,
    #[serde(default)]
    pub(crate) interval_ms: Option<Spanned<u32>>,
    #[serde(default)]
    pub(crate) points: Vec<RawPoint>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPoint {
    pub(crate) path: Spanned<String>,
    pub(crate) address: Spanned<String>,
    #[serde(rename = "type")]
    pub(crate) data_type: Spanned<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    pub(crate) interval_ms: Option<Spanned<u32>>,
}
