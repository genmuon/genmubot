//! Names of the SSH/SFTP tools and actions, which cards, channels and thread lists read.
use super::*;

pub const CONNECTOR: &str = "ssh-deploy";
pub const IMPORT_ROUTE: &str = "/ssh/import";
pub const TOOL: &str = "team_ssh";
pub const SETUP_TOOL: &str = "ssh_deployment_setup";
pub const IMPORT_TOOL: &str = "ssh_deployment_import";

pub fn is_import(connector: &str, path: &str) -> bool {
    connector == CONNECTOR && path == IMPORT_ROUTE
}

/// The named connection's saved policy is copied by the server into the approval body.
pub fn production(connector: &str, body: &Value) -> bool {
    connector == CONNECTOR && body["production"] == true
}
