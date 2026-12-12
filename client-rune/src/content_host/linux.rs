//! Linux has no embedded browser (Wry would need WebKitGTK): a letter reads as its words
//! (view/mail.rs) and a file says to download it, from the viewer's own download key.
use genmubot_client_core::Api;

use super::{ContentEvent, ContentSpec, Document, Rect};

pub enum ContentHost {}

const UNAVAILABLE: &str = "这台电脑还不能在应用里预览，请下载后打开。";

impl ContentHost {
    pub fn open(_: &rune::WindowHandle, _: Api, _: ContentSpec) -> Result<Self, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn open_local(
        _: &rune::WindowHandle,
        _: Api,
        _: String,
        _: Document,
        _: bool,
    ) -> Result<Self, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn open_code_preview(
        _: &rune::WindowHandle,
        _: Api,
        _: String,
        _: Document,
        _: bool,
    ) -> Result<Self, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn place(&mut self, _: Rect, _: bool) -> Result<(), String> {
        match *self {}
    }

    pub fn hide(&mut self) {
        match *self {}
    }

    pub fn is_visible(&self) -> bool {
        match *self {}
    }

    pub fn drain(&mut self, _: bool) -> Vec<ContentEvent> {
        match *self {}
    }

    pub fn invalidate(&mut self) {
        match *self {}
    }
}
