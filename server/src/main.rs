//! Pure OSS Genmubot binary entry point.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    genmubot_server::run_cli("Usage: genmubot [--desktop | check | mcp-proxy --lease PATH]")
}
