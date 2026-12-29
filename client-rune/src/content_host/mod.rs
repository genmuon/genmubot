//! Untrusted content inside a Rune window. The workbench itself stays in Rune.
//!
//! This module has no desktop command bridge: a letter can only offer a link for a native
//! confirmation. Widgets are native (view/widget.rs) and never come here.
//! All methods touching `ContentHost` run on Rune's UI thread. Fetches run on workers.

mod bridge;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;
mod policy;

pub use bridge::ContentEvent;
#[cfg(target_os = "linux")]
pub use linux::ContentHost;
#[cfg(target_os = "windows")]
pub use native::paint_behind;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub use native::{ChildWebView, ChildWebViewOptions, ContentHost};
pub use policy::{ContentPolicy, ContentSpec, Document, Rect};

/// Offline code-block preview kind rendered inside the isolated content host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodePreviewKind {
    Html,
    Svg,
    Mermaid,
    Latex,
}

/// A workbench content slot awaiting a platform host.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    File {
        bot: String,
        id: String,
        name: String,
    },
    WorkspaceFile {
        bot: String,
        path: String,
        name: String,
    },
    SpaceFile {
        path: String,
        name: String,
    },
    /// A file attached to a claim, by its route on the entry.
    Receipt {
        route: String,
        name: String,
    },
    /// A file the company keeps, by its route on the entry; previewed, never saved.
    CompanyFile {
        route: String,
        name: String,
    },
    Page(ContentSpec),
    CodePreview {
        kind: CodePreviewKind,
        source: String,
        title: String,
    },
}

#[cfg(test)]
mod tests;
