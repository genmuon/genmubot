//! Draft editor state, rich-text formatting marks, and attachment metadata.
use super::Part;
use crate::attachments::{MAX_DRAFT_FILES, MAX_FILE_BYTES};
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
    /// The to, cc and subject a reply or forward opened with; missing in drafts saved by older
    /// clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_headers: Option<[String; 3]>,
    /// The quote and the files a reply to all or a forward opened with. Not saved: older clients
    /// refuse a draft with a field they do not know, and one nobody wrote in is not saved at all.
    #[serde(skip)]
    pub reply_body: String,
    #[serde(skip)]
    pub reply_files: Vec<OutFile>,
    pub draft: Option<String>,
    pub in_reply_to: Option<String>,
    /// Only for a letter whose words were cut short here. Any other is quoted in `text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<Forward>,
    pub folder: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub uncertain: bool,
    /// Files the owner attached, read only when the letter leaves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<OutFile>,
}
/// The letter being forwarded: the server adds all its words and files when this one leaves.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Forward {
    pub id: String,
    pub files: Vec<Part>,
}
/// Store a reference in the device draft. Read the bytes only with the current user's transport.
/// `Letter` is file `part` of a letter in the draft's own account and folder.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum AttachmentPath {
    Device(std::path::PathBuf),
    Space { space: String },
    Letter { letter: String, part: usize },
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
    pub reply_body: String,
    pub reply_files: Vec<OutFile>,
    pub draft: Option<String>,
    pub in_reply_to: Option<String>,
    pub forward: Option<Forward>,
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
            reply_body: data.reply_body,
            reply_files: data.reply_files,
            draft: data.draft,
            in_reply_to: data.in_reply_to,
            forward: data.forward,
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
            reply_body: self.reply_body.clone(),
            reply_files: self.reply_files.clone(),
            draft: self.draft.clone(),
            in_reply_to: self.in_reply_to.clone(),
            forward: self.forward.clone(),
            folder: self.folder.clone(),
            account: self.account.clone(),
            uncertain: self.uncertain,
            files: self.files.clone(),
        }
    }
    /// The letter as it is left when the app quits, a word still being composed as it stands.
    /// `None` for a form nobody wrote in.
    pub fn kept(&self) -> Option<DraftData> {
        let fields = [&self.to, &self.cc, &self.subject, &self.text];
        if !fields.iter().any(|edit| edit.is_composing()) {
            return (!self.untouched()).then(|| self.data());
        }
        let [to, cc, subject, _] = fields.map(|edit| crate::composition::whole(edit).into_owned());
        let mut text = self.text.clone();
        text.finish_composition();
        Some(DraftData {
            to,
            cc,
            subject,
            html: self.formatted().then(|| text.to_html()),
            text: std::mem::take(&mut text.text),
            ..self.data()
        })
    }
    /// The name and size of every file that goes along: the forwarded letter's, then `files`.
    pub fn attached(&self) -> impl Iterator<Item = (&str, u64)> {
        self.forward
            .iter()
            .flat_map(|original| &original.files)
            .map(|part| (part.name.as_str(), part.size))
            .chain(self.files.iter().map(|f| (f.name.as_str(), f.size)))
    }
    /// Why its files cannot leave in one letter: the server refuses more than this.
    pub fn over_limit(&self) -> Option<&'static str> {
        if self.attached().count() > MAX_DRAFT_FILES {
            return Some("附件最多 10 个。");
        }
        let total = self
            .attached()
            .fold(0u64, |total, (_, size)| total.saturating_add(size));
        (total > MAX_FILE_BYTES as u64).then_some("附件加起来不能超过 25 MB。")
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
    /// Nothing in it that the owner wrote: an answer fills in who it goes to, what about and what
    /// it quotes by itself. One taken from the drafts folder is somebody's writing already, and one
    /// that may have been sent waits to be checked.
    pub fn untouched(&self) -> bool {
        let blank = |edit: &TextEdit| edit.text.trim().is_empty();
        let headers = [&self.to, &self.cc, &self.subject];
        !self.uncertain
            && self.draft.is_none()
            && self.files == self.reply_files
            && (blank(&self.text) || (self.text.text == self.reply_body && !self.formatted()))
            && match &self.reply_headers {
                Some(original) => headers
                    .into_iter()
                    .zip(original)
                    .all(|(edit, initial)| &edit.text == initial),
                None => self.reply_to.is_none() && headers.into_iter().all(blank),
            }
    }
}
