//! The PostgreSQL plugin program (`docs/connectors/sql.md`).

use heptgon_plugin_sql::{SqlConnector, SqlOptions};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    heptgon_plugin_proto::serve("sql", env!("CARGO_PKG_VERSION"), false, true, |setup| {
        let options = SqlOptions::from_maps(&setup.settings, &setup.secrets)?;
        Ok(SqlConnector::new(options, &setup.points))
    })
    .await
}
