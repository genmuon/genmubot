//! Draft editor state, rich-text formatting marks, and attachment metadata.
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_COMPOSE_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_compose_revision() -> u64 {
    NEXT_COMPOSE_REVISION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DraftData {
    pub to: String,
    #[serde(default)]
    pub cc: String,
    pub subject: String,
    pub text: String,
    /// The same words with the owner's formatting, when there is any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    pub reply_to: Option<String>,
    /// Original reply headers (to, cc, subject); missing in drafts saved by older clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_headers: Option<[String; 3]>,
    pub draft: Option<String>,
    pub in_reply_to: Option<String>,
    pub folder: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub uncertain: bool,
    /// Files the owner attached, read only when the letter leaves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<OutFile>,
}
/// Store a reference in the device draft. Read the bytes only with the current user's transport.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum AttachmentPath {
    Device(std::path::PathBuf),
    Space { space: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OutFile {
    pub path: AttachmentPath,
    pub name: String,
    pub size: u64,
}
pub struct Compose {
    pub to: TextEdit,
    pub cc: TextEdit,
    pub subject: TextEdit,
    pub text: TextEdit,
    pub show_cc: bool,
    pub folder: String,
    pub reply_to: Option<String>,
    pub reply_headers: Option<[String; 3]>,
    pub draft: Option<String>,
    pub in_reply_to: Option<String>,
    pub account: Option<String>,
    pub revision: u64,
    pub uncertain: bool,
    pub checked_sent: bool,
    pub files: Vec<OutFile>,
}
fn body(data: &DraftData) -> TextEdit {
    match &data.html {
        Some(html) => rich_body(TextEdit::from_html(html)),
        None => TextEdit::new(&data.text),
    }
}
/// What the card's bar formats; anything else pasted in comes out as plain words.
fn rich_body(edit: TextEdit) -> TextEdit {
    edit.rich().allow_marks(marks()).allow_blocks(BLOCKS)
}
pub const BLOCKS: [rune::Block; 3] = [
    rune::Block::Bullet(0),
    rune::Block::Numbered(0),
    rune::Block::Quote,
];
pub fn marks() -> [rune::Mark; 5] {
    [
        rune::Mark::Bold,
        rune::Mark::Italic,
        rune::Mark::Underline,
        rune::Mark::Strike,
        rune::Mark::Link(String::new()),
    ]
}
impl Compose {
    pub fn new(data: DraftData) -> Self {
        Self {
            show_cc: !data.cc.is_empty(),
            to: TextEdit::new(&data.to),
            cc: TextEdit::new(&data.cc),
            subject: TextEdit::new(&data.subject),
            text: body(&data),
            folder: data.folder,
            reply_to: data.reply_to,
            reply_headers: data.reply_headers,
            draft: data.draft,
            in_reply_to: data.in_reply_to,
            account: data.account,
            revision: next_compose_revision(),
            uncertain: data.uncertain,
            checked_sent: false,
            files: data.files,
        }
    }
    pub fn data(&self) -> DraftData {
        DraftData {
            to: self.to.text.clone(),
            cc: self.cc.text.clone(),
            subject: self.subject.text.clone(),
            text: self.text.text.clone(),
            html: self.formatted().then(|| self.text.to_html()),
            reply_to: self.reply_to.clone(),
            reply_headers: self.reply_headers.clone(),
            draft: self.draft.clone(),
            in_reply_to: self.in_reply_to.clone(),
            folder: self.folder.clone(),
            account: self.account.clone(),
            uncertain: self.uncertain,
            files: self.files.clone(),
        }
    }
    pub fn formatted(&self) -> bool {
        !self.text.marks().is_empty()
            || self
                .text
                .blocks()
                .iter()
                .any(|b| *b != rune::Block::Paragraph)
    }
    pub(super) fn set_rich_text(&mut self, supported: bool) {
        if supported && !self.text.is_rich() {
            self.text = rich_body(std::mem::take(&mut self.text));
        } else if !supported && self.text.is_rich() && !self.formatted() {
            let mut plain = TextEdit::new(&self.text.text);
            plain.set_selection(self.text.anchor, self.text.focus);
            plain.focused = self.text.focused;
            self.text = plain;
        }
    }
    pub fn changed(&mut self) {
        self.revision = next_compose_revision();
        self.checked_sent = false;
    }
    /// Nothing in it that the owner wrote: an answer fills in who it goes to and what about by
    /// itself. One taken from the drafts folder is somebody's writing already, and one that may
    /// have been sent waits to be checked.
    pub fn untouched(&self) -> bool {
        let blank = |edit: &TextEdit| edit.text.trim().is_empty();
        !self.uncertain
            && self.draft.is_none()
            && self.files.is_empty()
            && blank(&self.text)
            && if self.reply_to.is_some() {
                self.reply_headers.as_ref().is_some_and(|original| {
                    [&self.to, &self.cc, &self.subject]
                        .into_iter()
                        .zip(original)
                        .all(|(edit, initial)| &edit.text == initial)
                })
            } else {
                [&self.to, &self.cc, &self.subject].into_iter().all(blank)
            }
    }
}
