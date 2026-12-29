//! Release identity. These commands never open user data or services.
use serde_json::{json, Value};

pub fn info() -> Value {
    json!({"version":env!("CARGO_PKG_VERSION"),"revision":env!("GENMUBOT_REVISION"),
        "dirty":env!("GENMUBOT_DIRTY")=="true","target":env!("GENMUBOT_TARGET"),
        // The run protocols this program takes back after a restart (`TEAM_RUN_READS`).
        "reads":crate::hooks::TEAM_RUN_READS})
}

pub fn version() -> String {
    format!(
        "genmubot {} ({}{}, {})",
        env!("CARGO_PKG_VERSION"),
        env!("GENMUBOT_REVISION"),
        if env!("GENMUBOT_DIRTY") == "true" {
            "-dirty"
        } else {
            ""
        },
        env!("GENMUBOT_TARGET")
    )
}
