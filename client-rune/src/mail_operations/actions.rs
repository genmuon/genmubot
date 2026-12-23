//! Queued mail commands, worker outcomes, confirmations, and UI effects.
use super::{DraftData, Filter, Folder, Letter, LoginAttempt, MailStatus, Page, Scope, Summary};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailRef {
    pub island: String,
    pub folder: String,
    pub id: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatTarget {
    pub session: u32,
    pub bot: String,
    pub thread: Option<String>,
    pub key: String,
    pub room: usize,
}
#[derive(Clone)]
pub struct Transfer {
    pub reference: MailRef,
    pub target: ChatTarget,
    pub request_ids: Vec<String>,
    pub account: Option<String>,
}

impl Transfer {
    pub fn matches(&self, scope: &Scope, target: &ChatTarget) -> bool {
        scope.island == self.reference.island
            && scope.folder == self.reference.folder
            && scope.address == self.account
            && target.session == self.target.session
            && target.bot == self.target.bot
            && target.thread == self.target.thread
            && target.key == self.target.key
    }
}

pub struct DeleteIntent {
    pub(crate) scope: Scope,
    pub ids: Vec<String>,
    pub subjects: Vec<String>,
    pub permanent: bool,
    pub(crate) snapshots: Vec<Summary>,
    pub(crate) confirmed: bool,
}
pub enum Confirmation {
    Delete(DeleteIntent),
    Logout(Scope),
    DeleteMailbox(Scope),
    MakeBot(Scope),
    DiscardDraft(String),
}
/// Carried only by the read that was clicked. Never a recipient, a send instruction,
/// or a pending flag that could apply to an unrelated letter.
pub struct CardRead {
    pub owner: String,
    pub proposal: Option<String>,
}
pub enum MailAction {
    CreateMailbox {
        settings: bool,
    },
    ReadStatus(Scope),
    ReadAssistant(Scope),
    ReadApproval {
        scope: Scope,
        ids: Option<String>,
    },
    Refresh {
        scope: Scope,
        q: String,
        filter: Option<Filter>,
        loaded: usize,
    },
    List {
        scope: Scope,
        q: String,
        filter: Filter,
        skip: usize,
    },
    Letter {
        scope: Scope,
        id: String,
        /// From the drafts folder: its formatting comes along, to write on.
        draft: bool,
        card: Option<CardRead>,
    },
    Login {
        scope: Scope,
        attempt: LoginAttempt,
    },
    Google(Scope),
    /// Opens Microsoft's sign-in for this address in the browser.
    Microsoft {
        scope: Scope,
        address: String,
    },
    /// Asks whether the sign-in the browser is on has come back.
    MicrosoftWait {
        scope: Scope,
        state: String,
    },
    Mark {
        scope: Scope,
        ids: Vec<String>,
        seen: Option<bool>,
        flagged: Option<bool>,
    },
    Move {
        scope: Scope,
        ids: Vec<String>,
        to: String,
    },
    Delete(DeleteIntent),
    Send {
        scope: Scope,
        draft: DraftData,
        revision: u64,
    },
    SaveDraft {
        scope: Scope,
        draft: DraftData,
        revision: u64,
    },
    Settings {
        scope: Scope,
        settings: Value,
    },
    Logout(Scope),
    DeleteMailbox(Scope),
    MakeBot(Scope),
    Grant {
        scope: Scope,
        bot: String,
        on: bool,
    },
    SaveAttachment {
        scope: Scope,
        id: String,
        index: usize,
    },
    ToChat {
        scope: Scope,
        transfer: Transfer,
    },
}
impl MailAction {
    pub fn scope(&self) -> Option<&Scope> {
        match self {
            Self::CreateMailbox { .. } => None,
            Self::ReadStatus(s)
            | Self::ReadAssistant(s)
            | Self::Google(s)
            | Self::Logout(s)
            | Self::DeleteMailbox(s)
            | Self::MakeBot(s) => Some(s),
            Self::Delete(i) => Some(&i.scope),
            Self::ReadApproval { scope, .. }
            | Self::Refresh { scope, .. }
            | Self::List { scope, .. }
            | Self::Letter { scope, .. }
            | Self::Login { scope, .. }
            | Self::Microsoft { scope, .. }
            | Self::MicrosoftWait { scope, .. }
            | Self::Mark { scope, .. }
            | Self::Move { scope, .. }
            | Self::Send { scope, .. }
            | Self::SaveDraft { scope, .. }
            | Self::Settings { scope, .. }
            | Self::Grant { scope, .. }
            | Self::SaveAttachment { scope, .. }
            | Self::ToChat { scope, .. } => Some(scope),
        }
    }
    pub fn mutation(&self) -> bool {
        !matches!(
            self,
            Self::ReadStatus(_)
                | Self::ReadAssistant(_)
                | Self::ReadApproval { .. }
                | Self::Refresh { .. }
                | Self::List { .. }
                | Self::Letter { .. }
        )
    }
}
pub enum MailEffect {
    Islands(Vec<Value>),
    OpenMailbox(String),
    Bot(Value),
    /// Open this bot's chat, as the web's `onBot`.
    SelectBot(String),
    /// A new letter read finished in this mailbox.
    Opened(String),
    ChatAttachments {
        island: String,
        target: ChatTarget,
        files: Vec<Value>,
        warning: Option<String>,
    },
}
pub enum Outcome {
    Status(MailStatus),
    Approval {
        path: String,
        value: Value,
    },
    Refreshed {
        status: MailStatus,
        folders: Vec<Folder>,
        page: Option<Page>,
        folder: String,
        filter: Filter,
    },
    Listed {
        key: String,
        page: Page,
        skip: usize,
    },
    Read(Letter, Option<CardRead>),
    Islands(Vec<Value>),
    /// Microsoft's sign-in page for the owner's browser, and the attempt it belongs to.
    Authorization {
        url: url::Url,
        state: String,
        address: String,
    },
    /// The browser has not come back yet.
    Pending,
    Changed {
        ids: Vec<String>,
        seen: Option<bool>,
        flagged: Option<bool>,
        removed: bool,
    },
    Sent {
        revision: u64,
        warning: Option<String>,
    },
    DraftSaved {
        revision: u64,
        warning: Option<String>,
    },
    /// Attachment preparation failed before the outgoing request was made.
    DraftNotSubmitted {
        revision: u64,
        was_uncertain: bool,
        error: String,
    },
    DraftFormatUnavailable {
        revision: u64,
        was_uncertain: bool,
    },
    Settings(MailStatus),
    LoggedOut(Vec<Value>),
    Bot(Value),
    Grants {
        bot: String,
        boxes: Value,
    },
    SavedAttachment(String),
    Transferred {
        target: ChatTarget,
        files: Vec<Value>,
        warning: Option<String>,
        retry: bool,
    },
}
