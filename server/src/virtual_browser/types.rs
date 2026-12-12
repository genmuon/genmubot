//! Core command, input, and reply types for the isolated virtual browser surface.

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceButton {
    #[default]
    Left,
    Right,
    Middle,
}

fn default_click_count() -> u8 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SurfaceInput {
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        right: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        button: Option<SurfaceButton>,
        #[serde(default = "default_click_count")]
        count: u8,
    },
    Move {
        x: f64,
        y: f64,
    },
    MouseDown {
        x: f64,
        y: f64,
        #[serde(default)]
        button: SurfaceButton,
        #[serde(default = "default_click_count")]
        count: u8,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<String>,
    },
    MouseUp {
        x: f64,
        y: f64,
        #[serde(default)]
        button: SurfaceButton,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<String>,
    },
    Drag {
        x: f64,
        y: f64,
        to_x: f64,
        to_y: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        #[serde(default)]
        smooth: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<String>,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
    },
    KeyDown {
        key: String,
    },
    KeyUp {
        key: String,
    },
}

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
