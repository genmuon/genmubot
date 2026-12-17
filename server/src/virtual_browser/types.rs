//! Core command, input, and reply types for the isolated virtual browser surface.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceButton {
    #[default]
    Left,
    Right,
    Middle,
}

pub use crate::computer::ScreenInput as SurfaceInput;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum SurfaceCmd {
    Navigate { url: String },
    Back,
    Forward,
    Reload,
    Screenshot { seen_mark: Option<String> },
    Input { input: SurfaceInput },
    AcquireTakeover,
    ReleaseTakeover,
    Close,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SurfaceReplyPayload {
    Ack {
        url: Option<String>,
        title: Option<String>,
    },
    Screenshot {
        mark: String,
        jpeg_base64: Option<String>,
    },
    TakeoverState {
        held: bool,
    },
    Error {
        message: String,
    },
}
