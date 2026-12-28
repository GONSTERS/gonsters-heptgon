//! Sample processor (ADR-0046): the first output is the sum of the number and bool inputs, every
//! other output says whether that sum is above the setting `threshold`.
//!
//! Settings for tests: `fault` = `exit`, `hang`, `short` or `nan`.

use std::time::Duration;

use heptgon_connector_sdk::{ConnectorError, Reading};
use heptgon_core::time::UtcTime;
use heptgon_core::value::Value;
use heptgon_plugin_proto::{Process, serve_processor};

struct Sum {
    outputs: usize,
    threshold: f64,
    fault: Option<String>,
}

impl Process for Sum {
    async fn process(
        &self,
        inputs: Vec<Reading>,
        _: UtcTime,
    ) -> Result<Vec<Reading>, ConnectorError> {
        let mut sum: f64 = inputs
            .iter()
            .filter_map(|r| match r.value.as_ref()? {
                Value::Bool(b) => Some(f64::from(u8::from(*b))),
                other => other.to_f64(),
            })
            .sum();
        match self.fault.as_deref() {
            Some("exit") => std::process::exit(1),
            Some("hang") => tokio::time::sleep(Duration::from_secs(3600)).await,
            Some("short") => return Ok(Vec::new()),
            Some("nan") => sum = f64::NAN,
            _ => {}
        }
        Ok((0..self.outputs)
            .map(|i| {
                let value = if i == 0 {
                    Value::F64(sum)
                } else {
                    Value::Bool(sum > self.threshold)
                };
                Reading::good(value, None)
            })
            .collect())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    serve_processor("sample-processor", env!("CARGO_PKG_VERSION"), |setup| {
        let threshold = match setup.settings.get("threshold") {
            None => 0.0,
            Some(t) => t
                .parse()
                .map_err(|_| ConnectorError::Config("threshold must be a number".into()))?,
        };
        Ok(Sum {
            outputs: setup.points.len(),
            threshold,
            fault: setup.settings.get("fault").cloned(),
        })
    })
    .await
}
